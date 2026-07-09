// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! Expression parsing: Pratt/precedence-climbing over the token stream.
//! Split from mod.rs to keep each parser file under the source-size cap.

use super::*;

impl Parser {
    pub fn parse_expr(&mut self) -> Expr {
        self.parse_expr_bp(0)
    }

    /// Precedence-climbing expression parser. `min_bp` is the minimum binding
    /// power an infix operator must have to be consumed here (RFC-0001 §4.16).
    fn parse_expr_bp(&mut self, min_bp: u8) -> Expr {
        // Prefix / atom.
        let lhs = match self.peek() {
            Some(Token::Not) => {
                self.advance();
                Expr::Unary(UnOp::Not, Box::new(self.parse_expr_bp(NOT_BP)))
            }
            Some(Token::Ident(w))
                if w == "not"
                    && matches!(
                        self.peek_at(1),
                        Some(Token::Ident(_) | Token::LParen | Token::Not | Token::Bool(_) | Token::Int(_))
                    ) =>
            {
                self.fail_at(self.pos, "`not` is not a word of the language: negate with `!` (`!ready`, `!(a == b)`)".to_string())
            }
            Some(Token::Minus) => {
                self.advance();
                Expr::Unary(UnOp::Neg, Box::new(self.parse_expr_bp(NEG_BP)))
            }
            Some(Token::Star) => {
                self.advance();
                Expr::Unary(UnOp::Deref, Box::new(self.parse_expr_bp(DEREF_BP)))
            }
            Some(Token::Tilde) => {
                self.advance();
                Expr::Unary(UnOp::BitNot, Box::new(self.parse_expr_bp(NEG_BP)))
            }
            // RFC-0022: `transaction NAME in ..` and `for update CALL`.
            Some(_) if self.at_transaction() => self.parse_transaction(),
            Some(_) if self.at_for_update() => self.parse_for_update(),
            _ => self.parse_atom(),
        };
        self.climb(lhs, min_bp)
    }

    /// An expression in statement position. A block-like construct (`if`, `match`, a
    /// transaction) that starts the statement ends it at its closing brace when what follows can
    /// only start another expression: `*`, `-`, `&`, `!`, `(` or `[`. So `if c { return 1 } *p = v`
    /// is the `if` and then the store `*p = v`, on one line as on two, and not the product
    /// `(if ..) * p`. An operator that can only continue an expression (`+`, `==`, `.`, `as`, ..)
    /// still continues it, and so does anything after a block-like construct used as an operand.
    pub(crate) fn parse_statement_expr(&mut self) -> Expr {
        let block_like = matches!(self.peek(), Some(Token::If | Token::Match)) || self.at_transaction();
        if !block_like {
            return self.parse_expr();
        }
        let lhs = if self.at_transaction() { self.parse_transaction() } else { self.parse_atom() };
        if matches!(
            self.peek(),
            Some(Token::Star | Token::Minus | Token::Amp | Token::Not | Token::LParen | Token::LBracket)
        ) {
            return lhs;
        }
        self.climb(lhs, 0)
    }

    /// The postfix and infix operators after `lhs`, those that bind at least as tight as `min_bp`.
    fn climb(&mut self, mut lhs: Expr, min_bp: u8) -> Expr {
        loop {
            // Postfix (field access, call) binds tighter than any infix.
            match self.peek() {
                Some(Token::Dot) => {
                    self.advance();
                    let field = self.expect_ident();
                    // `s.utf8` on a `string` bound to a literal becomes that literal's bytes in
                    // `utf8::resolve_string_bytes`, once the whole program is parsed and each name
                    // can be resolved in its own function and scope.
                    lhs = Expr::Field(Box::new(lhs), field);
                    continue;
                }
                Some(Token::LParen) => {
                    self.advance();
                    // A call's target must be a function NAME (or a method on one,
                    // `p.m(..)`, which still names the `Type_method` it lowers to), or
                    // an element or a result that holds a function value (`ops[i](x)`,
                    // `pick(true)(x)`, RFC-0030), which the lambda pass checks has a
                    // function type. Anything else in that position is a parse error
                    // HERE: it used to build `Call(callee, ..)` and survive until codegen,
                    // whose `todo!` fired with no line number and no hint of the real
                    // mistake. `let b = 2 (a + b)` must die as "cannot call 2".
                    match &lhs {
                        // `Call` includes `(fn(x) => x + 1)(3)`, a lambda called where it is written.
                        Expr::Var(_) | Expr::Field(_, _) | Expr::Index(_, _) | Expr::Call(_, _) => {}
                        other => {
                            self.fail_at(
                                self.pos - 1,
                                format!(
                                    "a call can only target a function name, found {other:?}"
                                ),
                            )
                        }
                    }
                    lhs = Expr::Call(Box::new(lhs), self.parse_arg_list());
                    continue;
                }
                // Word-array indexing `base[index]`, or a slice range `base[lo:hi]`
                // (Python-style, bounds optional: `[:hi]`, `[lo:]`, `[:]`).
                Some(Token::LBracket) => {
                    self.advance();
                    let lo = if self.peek() == Some(&Token::Colon) {
                        None
                    } else {
                        Some(Box::new(self.parse_expr()))
                    };
                    if self.eat(Token::Colon) {
                        let hi = if self.peek() == Some(&Token::RBracket) {
                            None
                        } else {
                            Some(Box::new(self.parse_expr()))
                        };
                        self.expect(Token::RBracket);
                        lhs = Expr::SliceRange(Box::new(lhs), lo, hi);
                    } else {
                        self.expect(Token::RBracket);
                        // No colon → a plain index; `lo` is the index expression.
                        lhs = Expr::Index(Box::new(lhs), lo.expect("index expression"));
                    }
                    continue;
                }
                // RFC-0001 §4.17: `e?` is the `Ok` payload of `e`, or returns its `Err` from here.
                Some(Token::Question) => {
                    let at = self.pos;
                    self.advance();
                    lhs = self.question(lhs, at);
                    continue;
                }
                // `expr as Type`: an explicit conversion; binds tighter than infix.
                Some(Token::As) => {
                    self.advance();
                    let ty_at = self.pos;
                    let ty = self.parse_type();
                    // RFC-0022: an amount is made by a literal (`12.34 EUR`) or by the explicit
                    // bridge `money_from_minor(n)`, never by re-typing a number.
                    if let Type::Named(n) = &ty
                        && crate::money::currency_of(n).is_some()
                    {
                        self.fail_at(
                            ty_at,
                            format!(
                                "`as {n}` would turn a number into an amount: write a literal of                                  the currency, or `money_from_minor(n)` into a `{n}` binding,                                  parameter, field or return [E2206]"
                            ),
                        );
                    }
                    lhs = Expr::Cast(Box::new(lhs), ty);
                    continue;
                }
                _ => {}
            }

            // `narrow(..) else size_error { .. }` (RFC-0023): the call is the condition of a bodyless
            // `If`, which `fixed.rs` lowers; no other code builds this shape.
            if self.peek() == Some(&Token::Else)
                && matches!(self.peek_at(1), Some(Token::Ident(w)) if w == "size_error")
                && matches!(&lhs, Expr::Call(c, _) if matches!(c.as_ref(), Expr::Var(n) if matches!(n.as_str(), "narrow" | "rescale" | "div" | "mul")))
            {
                self.advance();
                self.advance();
                let handler = Box::new(self.parse_block());
                lhs = Expr::If { cond: Box::new(lhs), then_branch: handler, else_branch: None };
                continue;
            }

            // `a ++ b` (RFC-0001 §4.16), at the precedence of `+`: it joins two string literals
            // into one, or two list literals into one, while the program is read. Two slices known
            // only at run time are joined into new memory from the current arena: the innermost
            // open `arena` block, or the heap outside every arena. That join is a marker call here;
            // the generic pass, which knows the operand types, resolves it (`generics::CONCAT`).
            if self.peek() == Some(&Token::PlusPlus) && CONCAT_BP.0 >= min_bp {
                self.advance();
                let rhs = self.parse_expr_bp(CONCAT_BP.1);
                lhs = match (lhs, rhs) {
                    (Expr::Str(a), Expr::Str(b)) => Expr::Str(a + &b),
                    (Expr::List(mut a), Expr::List(b)) => {
                        a.extend(b);
                        Expr::List(a)
                    }
                    (l, r) => {
                        self.runtime_concat = true;
                        let arg = |value: Expr| Arg { name: None, value };
                        match self.open_arenas.last() {
                            Some(m) => Expr::Call(
                                Box::new(Expr::Var(crate::generics::CONCAT_IN_ARENA.to_string())),
                                vec![
                                    arg(Expr::Call(
                                        Box::new(Expr::Var(crate::check::ARENA_HANDLE.to_string())),
                                        vec![arg(Expr::Var(m.clone()))],
                                    )),
                                    arg(l),
                                    arg(r),
                                ],
                            ),
                            None => Expr::Call(
                                Box::new(Expr::Var(crate::generics::CONCAT.to_string())),
                                vec![arg(l), arg(r)],
                            ),
                        }
                    }
                };
                continue;
            }

            // Infix.
            let Some((lbp, rbp, op)) = self.peek().and_then(infix_bp) else {
                // `and` / `or` where an operator goes: an expression is never followed by a
                // name, so this is the retired word and nothing else.
                if let Some(Token::Ident(w)) = self.peek() {
                    let instead = match w.as_str() {
                        "and" => Some(("&&", "`a && b`, `x > 0 && x < 10`")),
                        "or" => Some(("||", "`a || b`, `x < 0 || x > 9`")),
                        _ => None,
                    };
                    if let Some((op, eg)) = instead {
                        let msg = format!("`{w}` is not a word of the language: combine conditions with `{op}` ({eg})");
                        self.fail_at(self.pos, msg)
                    }
                }
                break;
            };
            if lbp < min_bp {
                break;
            }
            self.advance(); // consume the operator
            let rhs = self.parse_expr_bp(rbp);
            lhs = Expr::Binary(op, Box::new(lhs), Box::new(rhs));
        }

        lhs
    }

    /// Parses `Name { field: value, field: value, ... }` after the name. The name
    /// is already consumed; the current token is `{`. Trailing comma allowed; the
    /// list may span lines (implicit `;` at end of line are skipped).
    fn parse_struct_literal(&mut self, name: String) -> Expr {
        self.expect(Token::LBrace);
        self.skip_semicolons();
        let mut fields = Vec::new();
        while self.peek() != Some(&Token::RBrace) {
            let field = self.expect_ident();
            self.expect(Token::Colon);
            let value = Box::new(self.parse_expr());
            fields.push((field, value));
            self.skip_semicolons();
            if !self.eat(Token::Comma) {
                break;
            }
            self.skip_semicolons();
        }
        self.expect(Token::RBrace);
        Expr::StructLit(name, fields)
    }

    /// RFC-0022: a number followed by an ISO 4217 code is an amount literal (`12.34 EUR`). A
    /// name that is not in the table keeps its old meaning, so no identifier is reserved.
    fn next_is_currency(&self) -> bool {
        matches!(self.peek(), Some(Token::Ident(c)) if crate::money::exponent(c).is_some())
    }

    /// Builds the amount literal whose digits were just consumed: the code is the next token. The
    /// value is the minor-unit integer, typed `money<C>` by a cast only the parser can write.
    fn money_literal(&mut self, digits: String) -> Expr {
        let num_at = self.pos - 1;
        let code = self.expect_ident();
        match crate::money::literal_minor(&digits, &code) {
            Ok(minor) => Expr::Cast(
                Box::new(Expr::Int(minor)),
                Type::Named(crate::money::type_name(&code)),
            ),
            Err(msg) => self.fail_at(num_at, msg),
        }
    }

    /// At a `<` after a name: are the tokens up to the matching `>` all type syntax, with a `(`
    /// right after it? Then it is `f<T>(..)` and not a comparison.
    fn generic_call_ahead(&self) -> bool {
        let mut depth = 0i32;
        let mut i = self.pos;
        while let Some(t) = self.tokens.get(i) {
            match t {
                Token::Lt => depth += 1,
                Token::Gt => depth -= 1,
                Token::Shr => depth -= 2,
                Token::Ident(_) | Token::Comma | Token::Star | Token::LBracket | Token::RBracket | Token::Int(_) => {}
                _ => return false,
            }
            i += 1;
            if depth <= 0 {
                return depth == 0 && self.tokens.get(i) == Some(&Token::LParen);
            }
        }
        false
    }

    fn parse_atom(&mut self) -> Expr {
        match self.advance() {
            Token::Int(n) if self.next_is_currency() => self.money_literal(n.to_string()),
            Token::Decimal(s) if self.next_is_currency() => self.money_literal(s),
            Token::Int(n) => Expr::Int(n),
            Token::Decimal(s) => Expr::Decimal(s),
            Token::Str(s) => Expr::Str(s),
            Token::Bool(b) => Expr::Bool(b),
            // RFC-0025 §6: `unsafe { .. }` where a value is expected. `unsafe` stays a contextual
            // keyword: only in front of a `{` is it the block.
            Token::Ident(name) if name == "unsafe" && self.peek() == Some(&Token::LBrace) => {
                self.parse_unsafe_value()
            }
            Token::Ident(name) => {
                // `Name { field: value, ... }` is a struct literal, unless we are
                // parsing a condition (where `{` opens the body block).
                if !self.no_struct_lit && self.peek() == Some(&Token::LBrace) {
                    self.parse_struct_literal(name)
                } else if self.peek() == Some(&Token::Lt) && self.generic_call_ahead() {
                    // RFC-0029: `f<i64>(x)`, a call that spells its type arguments.
                    self.advance();
                    let mut args = vec![crate::generics::type_text(&self.parse_type())];
                    while self.eat(Token::Comma) {
                        args.push(crate::generics::type_text(&self.parse_type()));
                    }
                    self.expect_close_angle();
                    Expr::Var(format!("{name}<{}>", args.join(",")))
                } else {
                    Expr::Var(name)
                }
            }
            Token::LParen => {
                if self.peek() == Some(&Token::RParen) {
                    self.fail_at(
                        self.pos - 1,
                        "`()` is the unit value: it holds nothing, so it can only stand alone as \
                         the last line of a block or after `return`"
                            .to_string(),
                    );
                }
                let e = self.parse_expr();
                self.expect(Token::RParen);
                e
            }
            Token::LBracket => {
                // A list may span many lines (a crypto constant table). Newlines
                // inside `[ ]` produce implicit `;` tokens, skip them so elements
                // separate by commas, and the last element needs no trailing comma.
                let mut items = Vec::new();
                self.skip_semicolons();
                while self.peek() != Some(&Token::RBracket) {
                    items.push(self.parse_expr());
                    self.skip_semicolons();
                    if !self.eat(Token::Comma) {
                        break;
                    }
                    self.skip_semicolons();
                }
                self.skip_semicolons();
                self.expect(Token::RBracket);
                Expr::List(items)
            }
            Token::Fn => {
                // RFC-0030: `fn(x: T, y) -> R => expr` or `fn(x) { block }`: a lambda. The pass in
                // `lambda.rs` lifts it to `lmbd_anon_<n>`; here it is a marker plus its definition.
                let line = self.cur_line();
                self.expect(Token::LParen);
                let mut params = Vec::new();
                while self.peek() != Some(&Token::RParen) {
                    let n = self.expect_ident();
                    let t = if self.eat(Token::Colon) { Some(self.parse_type()) } else { None };
                    params.push((n, t));
                    if !self.eat(Token::Comma) {
                        break;
                    }
                }
                self.expect(Token::RParen);
                let ret = if self.eat(Token::Arrow) { Some(self.parse_type()) } else { None };
                // A lambda becomes a function of its own: no arena around it is open in its body.
                let arenas = std::mem::take(&mut self.open_arenas);
                let (body, expr_body) = if self.eat(Token::FatArrow) {
                    let e = self.parse_expr();
                    (Block { stmts: Vec::new(), tail: Some(Box::new(e)), stmt_lines: Vec::new() }, true)
                } else {
                    (self.parse_block(), false)
                };
                self.open_arenas = arenas;
                self.lambdas.push(crate::lambda::LambdaDef { params, ret, body, expr_body, line, spawned: false });
                let n = self.lambdas.len() - 1;
                Expr::Call(Box::new(Expr::Var(format!("{}{n}", crate::lambda::LAMBDA_PREFIX))), Vec::new())
            }
            Token::Fork => {
                // `fork(caps) { body }`: the names in the parentheses are the only locals the child
                // keeps. The check that a fork is bound by a `let` is in `fork.rs`, not here.
                self.expect(Token::LParen);
                let mut captures = Vec::new();
                while self.peek() != Some(&Token::RParen) {
                    captures.push(self.expect_ident());
                    if !self.eat(Token::Comma) {
                        break;
                    }
                }
                self.expect(Token::RParen);
                let body = Box::new(self.parse_block());
                Expr::Fork {
                    captures,
                    body,
                    site: 0,
                }
            }
            Token::If => {
                let saved = self.no_struct_lit;
                self.no_struct_lit = true;
                let cond = Box::new(self.parse_expr());
                self.no_struct_lit = saved;
                let then_branch = Box::new(self.parse_block());
                // Allow an implicit `;` between `}` and `else` (`} \n else`), but do
                // NOT swallow it when there is no else, otherwise a following
                // statement that starts with `(` would be mis-parsed as a call of
                // the whole `if`. Backtrack if no `else` follows the semicolons.
                let before_semis = self.pos;
                self.skip_semicolons();
                let else_branch = if self.eat(Token::Else) {
                    if self.peek() == Some(&Token::If) {
                        // `else if ...`: the else branch is a block whose tail is
                        // the nested `if` expression (an else-if chain).
                        let nested = self.parse_expr();
                        Some(Box::new(Block {
                            stmts: Vec::new(),
                            tail: Some(Box::new(nested)),
                            stmt_lines: Vec::new(),
                        }))
                    } else {
                        Some(Box::new(self.parse_block()))
                    }
                } else {
                    self.pos = before_semis; // no else: keep the `;` to end the statement
                    None
                };
                Expr::If {
                    cond,
                    then_branch,
                    else_branch,
                }
            }
            // `match scrutinee { Variant => body, ... }`: each arm's body is a block
            // `{ .. }` or a bare expression. Exhaustiveness is checked after parsing.
            Token::Match => {
                let saved = self.no_struct_lit;
                self.no_struct_lit = true;
                let scrutinee = Box::new(self.parse_expr());
                self.no_struct_lit = saved;
                self.expect(Token::LBrace);
                self.skip_semicolons();
                let mut arms = Vec::new();
                while self.peek() != Some(&Token::RBrace) {
                    let variant = self.expect_ident();
                    // Optional payload binding: `Some(x) => ..` binds the variant's
                    // carried value to `x` inside the arm. A bare `None => ..` has none.
                    let binding = if self.eat(Token::LParen) {
                        let b = self.expect_ident();
                        self.expect(Token::RParen);
                        Some(b)
                    } else {
                        None
                    };
                    self.expect(Token::FatArrow);
                    let body = if self.peek() == Some(&Token::LBrace) {
                        self.parse_block()
                    } else {
                        let e = self.parse_expr();
                        Block {
                            stmts: Vec::new(),
                            tail: Some(Box::new(e)),
                            stmt_lines: Vec::new(),
                        }
                    };
                    arms.push(MatchArm {
                        variant,
                        binding,
                        body,
                    });
                    self.eat(Token::Comma);
                    self.skip_semicolons();
                }
                self.expect(Token::RBrace);
                Expr::Match { scrutinee, arms }
            }
            other => self.fail_at(self.pos - 1, format!("unexpected token in expression: {other}")),
        }
    }

    /// Parses a comma-separated argument list up to and including the `)`.
    /// Each argument is positional or keyword (`name = expr`).
    fn parse_arg_list(&mut self) -> Vec<Arg> {
        let mut args = Vec::new();
        while self.peek() != Some(&Token::RParen) {
            // Keyword argument: `ident = expr` (two-token lookahead to avoid
            // confusing it with a plain identifier expression).
            let name = if matches!(self.peek(), Some(Token::Ident(_)))
                && matches!(self.peek_at(1), Some(Token::Eq | Token::Colon))
            {
                // `name = expr`, or `name: expr` as the RFCs write it (`scale: 2`).
                let n = self.expect_ident();
                self.advance();
                Some(n)
            } else {
                None
            };
            let value = self.parse_expr();
            args.push(Arg { name, value });
            if !self.eat(Token::Comma) {
                break;
            }
        }
        self.expect(Token::RParen);
        args
    }

    // --- helpers ---

    pub(crate) fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.pos)
    }

    pub(crate) fn peek_at(&self, n: usize) -> Option<&Token> {
        self.tokens.get(self.pos + n)
    }

    pub(crate) fn advance(&mut self) -> Token {
        if self.pos >= self.tokens.len() {
            // End of input is a position too: the last line of the text, not one past it.
            self.fail_at(self.tokens.len().saturating_sub(1), "unexpected end of input".to_string());
        }
        let tok = self.tokens[self.pos].clone();
        self.pos += 1;
        tok
    }

    /// Consumes the next token, asserting it equals `expected`.
    pub(crate) fn expect(&mut self, expected: Token) {
        let got_pos = self.pos;
        let got = self.advance();
        if got != expected {
            // The text a person reads: the tokens as WRITTEN (`{`, `;`) and the place they were
            // written, not the lexer's internal variant names at nothing-in-particular.
            self.fail_at(
                got_pos,
                format!("expected {expected}, got {got}"),
            );
        }
    }

    /// If the next token equals `tok`, consumes it and returns true.
    pub(crate) fn eat(&mut self, tok: Token) -> bool {
        if self.peek() == Some(&tok) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    /// Consumes an identifier token and returns its name.
    pub(crate) fn expect_ident(&mut self) -> String {
        let got_pos = self.pos;
        match self.advance() {
            Token::Ident(name) => name,
            other => self.fail_at(got_pos, format!("expected identifier, got {other}")),
        }
    }
}

/// Binding power of prefix `!`: tighter than `&&`/`||`, looser than `in`
/// and comparisons (RFC-0001 §4.16: `!` sits between `&&` and `in`).
const NOT_BP: u8 = 8;
/// Binding powers `(left, right)` of `++`: those of `+`, left-associative.
const CONCAT_BP: (u8, u8) = (13, 14);

impl Parser {
    /// `e?`, written out as the `match` it stands for:
    /// `match e { Ok(v) => v, Err(x) => { return Err(x) } }`. The function it is written in must
    /// return a `Result`, which is what the `Err` it returns is made as.
    fn question(&mut self, e: Expr, at: usize) -> Expr {
        let returns_result = matches!(&self.cur_ret, Some(Type::Named(n)) if n.starts_with("Result<"));
        if !returns_result {
            self.fail_at(
                at,
                "`?` passes an error up to the caller, so the function it is written in must return a `Result<T, E>`"
                    .to_string(),
            );
        }
        self.question_counter += 1;
        let ok = format!("__q_ok_{}", self.question_counter);
        let err = format!("__q_err_{}", self.question_counter);
        let ret_err = Stmt::Return(Some(Expr::Call(
            Box::new(Expr::Var("Err".to_string())),
            vec![Arg { name: None, value: Expr::Var(err.clone()) }],
        )));
        Expr::Match {
            scrutinee: Box::new(e),
            arms: vec![
                MatchArm {
                    variant: "Ok".to_string(),
                    binding: Some(ok.clone()),
                    body: Block { stmts: Vec::new(), tail: Some(Box::new(Expr::Var(ok))), stmt_lines: Vec::new() },
                },
                MatchArm {
                    variant: "Err".to_string(),
                    binding: Some(err),
                    body: Block { stmts: vec![ret_err], tail: None, stmt_lines: Vec::new() },
                },
            ],
        }
    }
}
/// Binding power of prefix `-` (negation), tighter than `*`/`/`.
const NEG_BP: u8 = 17;
/// Binding power of prefix `*` (dereference): tighter than every infix operator, shifts and
/// bitwise ones included, so `*p << 8` is `(*p) << 8` and `*p | *q` is `(*p) | (*q)`.
const DEREF_BP: u8 = 25;

/// Infix binding powers `(left, right, op)` from the precedence table
/// (RFC-0001 §4.16). Left-associative ops have `left < right`; `implies` is
/// right-associative (`left > right`) and the loosest.
fn infix_bp(tok: &Token) -> Option<(u8, u8, BinOp)> {
    let (op, l, r) = match tok {
        Token::Implies => (BinOp::Implies, 2, 1), // right-assoc, loosest
        Token::PipePipe => (BinOp::Or, 3, 4),
        Token::AmpAmp => (BinOp::And, 5, 6),
        Token::In => (BinOp::In, 9, 10),
        Token::EqEq => (BinOp::Eq, 11, 12),
        Token::Ne => (BinOp::Ne, 11, 12),
        Token::Lt => (BinOp::Lt, 11, 12),
        Token::Gt => (BinOp::Gt, 11, 12),
        Token::Le => (BinOp::Le, 11, 12),
        Token::Ge => (BinOp::Ge, 11, 12),
        Token::Plus => (BinOp::Add, 13, 14),
        Token::Minus => (BinOp::Sub, 13, 14),
        Token::Star => (BinOp::Mul, 15, 16),
        Token::Slash => (BinOp::Div, 15, 16),
        Token::Percent => (BinOp::Mod, 15, 16),
        // Bitwise/shift bind TIGHTER than arithmetic so the common driver idiom
        // `reg & 0x20 == 0x20` groups as `(reg & 0x20) == 0x20` (no C footgun).
        // Relative order matches C: `|` loosest, then `^`, `&`, then shifts.
        Token::Pipe => (BinOp::BitOr, 17, 18),
        Token::Caret => (BinOp::BitXor, 19, 20),
        Token::Amp => (BinOp::BitAnd, 21, 22),
        Token::Shl => (BinOp::Shl, 23, 24),
        Token::Shr => (BinOp::Shr, 23, 24),
        Token::LShr => (BinOp::LShr, 23, 24),
        _ => return None,
    };
    Some((l, r, op))
}
