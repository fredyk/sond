// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! RFC-0001 §4.8 type aliases (`type NAME = T where P`) and §4.11 lemmas.
//! Split from mod.rs to keep each parser file under the source-size cap.

use super::*;
use std::collections::HashMap;

/// `e` with every `self` read as `name`: the predicate of a refined alias, stated for the value
/// it annotates.
pub(super) fn subst_self(e: Expr, name: &str) -> Expr {
    let s = |b: Box<Expr>| Box::new(subst_self(*b, name));
    match e {
        Expr::Var(v) if v == "self" => Expr::Var(name.to_string()),
        Expr::Field(b, f) => Expr::Field(s(b), f),
        Expr::Call(c, args) => Expr::Call(
            s(c),
            args.into_iter().map(|a| Arg { name: a.name, value: subst_self(a.value, name) }).collect(),
        ),
        Expr::List(xs) => Expr::List(xs.into_iter().map(|x| subst_self(x, name)).collect()),
        Expr::Index(b, i) => Expr::Index(s(b), s(i)),
        Expr::Unary(op, x) => Expr::Unary(op, s(x)),
        Expr::Binary(op, l, r) => Expr::Binary(op, s(l), s(r)),
        Expr::Cast(x, t) => Expr::Cast(s(x), t),
        other => other,
    }
}

impl Parser {
    /// Whether a type alias `(pub|priv)? type NAME =` starts at token `i`. `type` is a contextual
    /// keyword: it begins a declaration only at the start of a top-level item.
    pub(super) fn alias_at(&self, i: usize) -> bool {
        matches!(self.tokens.get(i), Some(Token::Ident(k)) if k == "type")
            && matches!(self.tokens.get(i + 1), Some(Token::Ident(_)))
            && matches!(self.tokens.get(i + 2), Some(Token::Eq | Token::Lt))
            && (i == 0 || matches!(self.tokens.get(i - 1), Some(Token::Semicolon | Token::RBrace | Token::Pub | Token::Priv)))
    }

    /// RFC-0001 §4.8: collects every `type NAME = T where P` before the program is parsed, so a
    /// name may be used above its declaration (and in another file of the include tree). An alias
    /// may name another; the chain is followed to its end, the predicates of every link apply, and
    /// a cycle is refused.
    pub(super) fn prescan_type_aliases(&mut self) {
        let mut depth: i32 = 0;
        let mut raw: Vec<(usize, String, Type, Vec<Expr>)> = Vec::new();
        let saved = self.pos;
        self.collecting_aliases = true;
        let mut i = 0;
        while i < self.tokens.len() {
            match &self.tokens[i] {
                Token::LBrace => depth += 1,
                Token::RBrace => depth -= 1,
                _ if depth == 0 && self.alias_at(i) => {
                    let Some(Token::Ident(name)) = self.tokens.get(i + 1).cloned() else { unreachable!() };
                    if self.tokens.get(i + 2) == Some(&Token::Lt) {
                        self.fail_at(i + 2, format!("`type {name}<..>`: an alias does not take type parameters; a generic shape is a `struct {name}<T>`"));
                    }
                    self.pos = i + 3;
                    let ty = self.parse_type();
                    let mut pred = Vec::new();
                    if self.eat(Token::Where) {
                        split_conjuncts(self.parse_expr(), &mut pred);
                    }
                    if raw.iter().any(|(_, n, _, _)| *n == name) {
                        self.fail_at(i + 1, format!("the type alias `{name}` is declared twice"));
                    }
                    raw.push((i + 1, name, ty, pred));
                    i = self.pos;
                    continue;
                }
                _ => {}
            }
            i += 1;
        }
        self.collecting_aliases = false;
        self.pos = saved;
        let names: HashMap<String, (usize, Type, Vec<Expr>)> =
            raw.iter().map(|(at, n, t, p)| (n.clone(), (*at, t.clone(), p.clone()))).collect();
        for (at, name, _, _) in &raw {
            let mut ty = Type::Named(name.clone());
            let mut pred: Vec<Expr> = Vec::new();
            let mut seen: Vec<String> = Vec::new();
            while let Type::Named(n) = &ty {
                let Some((_, next, p)) = names.get(n) else { break };
                if seen.contains(n) {
                    self.fail_at(*at, format!("the type alias `{name}` names itself through {}", seen.join(" -> ")));
                }
                seen.push(n.clone());
                pred.extend(p.iter().cloned());
                ty = next.clone();
            }
            let ty = self.resolve_nested_aliases(ty, &names, *at, name);
            self.aliases.insert(name.clone(), (ty, pred));
        }
    }

    /// Replaces an alias written INSIDE another type (`*Percent`, `Percent[]`). Only one without a
    /// predicate may sit there: an element or a pointee has no name the predicate could be
    /// checked against.
    pub(super) fn resolve_nested_aliases(&self, ty: Type, names: &HashMap<String, (usize, Type, Vec<Expr>)>, at: usize, alias: &str) -> Type {
        let inner = |t: Box<Type>| Box::new(self.resolve_nested_aliases(*t, names, at, alias));
        match ty {
            Type::Ptr(t) => Type::Ptr(inner(t)),
            Type::View(t, n) => Type::View(inner(t), n),
            Type::Named(n) => match names.get(&n) {
                Some((_, t, p)) if p.is_empty() => self.resolve_nested_aliases(t.clone(), names, at, alias),
                Some(_) => self.fail_at(at, format!("the type alias `{alias}` contains the refined type `{n}` inside another type: its `where` would have no value to hold for")),
                None => Type::Named(n),
            },
        }
    }

    /// Whether a `(pub|priv)? lemma NAME(` declaration starts here. `lemma` is a contextual
    /// keyword: only at the start of a top-level item, followed by a name and `(`.
    pub(super) fn lemma_at(&self) -> bool {
        let n = if matches!(self.peek(), Some(Token::Pub | Token::Priv)) { self.pos + 1 } else { self.pos };
        matches!(self.tokens.get(n), Some(Token::Ident(k)) if k == "lemma")
            && matches!(self.tokens.get(n + 1), Some(Token::Ident(_)))
            && self.tokens.get(n + 2) == Some(&Token::LParen)
    }

    /// RFC-0001 §4.11: `lemma NAME(params) requires { .. } ensures { .. } { proof }`. A lemma is
    /// a statement about its parameters that the prover proves once, like the postcondition of a
    /// function; a body calls it (`NAME(args)`) to have its `ensures` as a fact about the
    /// arguments, owing its `requires` there. It returns nothing and does nothing the caller can
    /// see, so it is pure; the proof block may be left out when the `ensures` follows from the
    /// `requires` alone.
    pub(super) fn parse_lemma(&mut self) -> Function {
        let is_unsafe = self.starts_unsafe();
        let line = self.cur_line();
        let vis = self.parse_visibility();
        let at = self.pos;
        self.advance(); // `lemma`
        let name = self.expect_ident();
        let sig = self.parse_sig_tail(vis, name);
        if sig.ret.is_some() {
            self.fail_at(at, format!("lemma `{}` returns nothing: what it gives is its `ensures`", sig.name));
        }
        if sig.ensures.is_empty() {
            self.fail_at(at, format!("lemma `{}` states nothing: a lemma needs an `ensures`", sig.name));
        }
        if !sig.effects.is_empty() {
            self.fail_at(at, format!("lemma `{}` declares effects: a lemma is pure", sig.name));
        }
        self.skip_semicolons();
        let scope = self.begin_unsafe_scope(is_unsafe);
        let body = if self.peek() == Some(&Token::LBrace) { self.parse_block() } else { Block::default() };
        let unsafe_blocks = self.end_unsafe_scope(scope);
        Function {
            vis: sig.vis,
            name: sig.name,
            params: sig.params,
            ret_name: None,
            ret: None,
            requires: sig.requires,
            ensures: sig.ensures,
            effects: Vec::new(),
            declares_effects: true,
            is_interrupt: false,
            is_wrapping: false,
            is_test: false,
            test_name: None,
            is_harness: false,
            is_unsafe,
            unsafe_blocks,
            target_features: Vec::new(),
            attrs: Vec::new(),
            body,
            origin: crate::ast::Origin { line, is_const: false, parents: 0 },
        }
    }

    /// Skips a type alias declaration in the main pass: `prescan_type_aliases` read it.
    pub(super) fn skip_type_alias(&mut self) {
        self.parse_visibility();
        self.advance(); // `type`
        self.advance(); // NAME
        self.expect(Token::Eq);
        self.collecting_aliases = true;
        self.parse_type();
        if self.eat(Token::Where) {
            self.parse_expr();
        }
        self.collecting_aliases = false;
    }

    /// Takes the predicate of the refined alias that annotates `name`, with `self` read as `name`.
    pub(super) fn take_alias_pred(&mut self, name: &str) -> Vec<Expr> {
        match self.alias_pred.take() {
            Some((_, _, pred)) => pred.into_iter().map(|e| subst_self(e, name)).collect(),
            None => Vec::new(),
        }
    }

    /// Refuses a refined alias that no parameter, result or `let` took.
    pub(super) fn refuse_untaken_alias_pred(&mut self) {
        if let Some((at, name, _)) = self.alias_pred.take() {
            self.fail_at(
                at,
                format!(
                    "the refined type `{name}` annotates a parameter, a result or a `let`: there its \
                     `where` is proven; here it would not be"
                ),
            );
        }
    }

}
