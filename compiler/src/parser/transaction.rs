// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! RFC-0022 part B: the surface of transactions.
//!
//! ```text
//! tx_expr   ::= "transaction" IDENT "in" expr tx_clause* block
//! tx_clause ::= "isolation" ("read_committed" | "repeatable_read" | "serializable")
//!             | "retry" INT
//!             | "ensures" "{" expr "}"
//! stmt      ::= ... | "savepoint" IDENT block | "rollback" "to" IDENT | "rollback" [expr]
//!             | "after" "commit" block
//! lock_expr ::= "for" "update" call ["nowait" | "skip" "locked"]
//! ```
//!
//! Every word is contextual. `transaction` opens a transaction only when a name and `in` follow
//! it; `savepoint`, `rollback` and `after commit` are statements only inside a transaction body,
//! so a program that uses them as names elsewhere keeps its meaning; `for update` is a lock only
//! when a call follows `update`, which no loop condition can start with.

use super::*;
use crate::ast::{Isolation, LockMode, Transaction, TxExpr, TxStmt};

/// The three isolation levels, as written and as parsed.
const LEVELS: [(&str, Isolation); 3] = [
    ("read_committed", Isolation::ReadCommitted),
    ("repeatable_read", Isolation::RepeatableRead),
    ("serializable", Isolation::Serializable),
];

impl Parser {
    /// At `transaction NAME in`: the head of a transaction expression.
    pub(crate) fn at_transaction(&self) -> bool {
        matches!(self.peek(), Some(Token::Ident(w)) if w == "transaction")
            && matches!(self.peek_at(1), Some(Token::Ident(_)))
            && self.peek_at(2) == Some(&Token::In)
    }

    /// At `for update NAME(`: a row lock, not a loop.
    pub(crate) fn at_for_update(&self) -> bool {
        self.peek() == Some(&Token::For)
            && matches!(self.peek_at(1), Some(Token::Ident(w)) if w == "update")
            && matches!(self.peek_at(2), Some(Token::Ident(_)))
            && self.peek_at(3) == Some(&Token::LParen)
    }

    /// Parses `transaction NAME in CONN clauses { BODY }`, the current token being `transaction`.
    pub(crate) fn parse_transaction(&mut self) -> Expr {
        let line = self.cur_line();
        self.advance(); // `transaction`
        let name = self.expect_ident();
        self.expect(Token::In);
        // The connection is followed by the clauses or by the body: a `{` opens the body, never a
        // struct literal.
        let saved = self.no_struct_lit;
        self.no_struct_lit = true;
        let conn = self.parse_expr();
        self.no_struct_lit = saved;
        let mut isolation = Isolation::Default;
        let mut retry = 0u32;
        let mut ensures = Vec::new();
        loop {
            match self.peek() {
                Some(Token::Ident(w)) if w == "isolation" => {
                    self.advance();
                    let at = self.pos;
                    let word = match self.advance() {
                        Token::Ident(w) => w,
                        other => other.describe(),
                    };
                    match LEVELS.iter().find(|(w, _)| *w == word) {
                        Some((_, level)) => isolation = *level,
                        None => self.fail_at(
                            at,
                            format!(
                                "`isolation {word}` is not a level: write `read_committed`, \
                                 `repeatable_read` or `serializable`"
                            ),
                        ),
                    }
                }
                Some(Token::Ident(w)) if w == "retry" => {
                    self.advance();
                    let at = self.pos;
                    match self.advance() {
                        Token::Int(n) if (1..=u32::MAX as i64).contains(&n) => retry = n as u32,
                        Token::Int(n) => self.fail_at(
                            at,
                            format!("`retry {n}`: the bound is a literal of at least 1 [E2231]"),
                        ),
                        other => self.fail_at(
                            at,
                            format!(
                                "`retry` takes a literal bound, such as `retry 3`, not {}: the \
                                 number of attempts is fixed when the program is compiled [E2231]",
                                other.describe()
                            ),
                        ),
                    }
                }
                Some(Token::Ensures) => {
                    self.advance();
                    ensures.extend(self.parse_prop_block());
                }
                _ => break,
            }
        }
        self.tx_depth += 1;
        let body = self.parse_block();
        self.tx_depth -= 1;
        Expr::Tx(Box::new(TxExpr::Transaction(Transaction {
            name,
            conn,
            isolation,
            retry,
            ensures,
            body,
            line,
        })))
    }

    /// Parses `for update CALL [nowait | skip locked]`, the current token being `for`.
    pub(crate) fn parse_for_update(&mut self) -> Expr {
        let line = self.cur_line();
        self.advance(); // `for`
        self.advance(); // `update`
        let call = self.parse_expr_no_struct();
        let mut mode = LockMode::Wait;
        loop {
            let at = self.pos;
            let next = if matches!(self.peek(), Some(Token::Ident(w)) if w == "nowait") {
                self.advance();
                LockMode::NoWait
            } else if matches!(self.peek(), Some(Token::Ident(w)) if w == "skip")
                && matches!(self.peek_at(1), Some(Token::Ident(w)) if w == "locked")
            {
                self.advance();
                self.advance();
                LockMode::SkipLocked
            } else {
                break;
            };
            if mode != LockMode::Wait {
                self.fail_at(
                    at,
                    "a row lock either fails at once (`nowait`) or leaves the locked rows out \
                     (`skip locked`): write one of the two"
                        .to_string(),
                );
            }
            mode = next;
        }
        Expr::Tx(Box::new(TxExpr::ForUpdate { call, mode, line }))
    }

    fn parse_expr_no_struct(&mut self) -> Expr {
        let saved = self.no_struct_lit;
        self.no_struct_lit = true;
        let e = self.parse_expr();
        self.no_struct_lit = saved;
        e
    }

    /// Inside a transaction body, the statement starting here if it is one of part B's:
    /// `savepoint NAME {`, `rollback to NAME`, `rollback [CODE]` or `after commit {`. `None`
    /// leaves the tokens untouched.
    pub(crate) fn parse_tx_stmt(&mut self) -> Option<Stmt> {
        if self.tx_depth == 0 {
            return None;
        }
        let line = self.cur_line();
        let Some(Token::Ident(word)) = self.peek() else {
            return None;
        };
        match word.as_str() {
            "savepoint"
                if matches!(self.peek_at(1), Some(Token::Ident(_)))
                    && self.peek_at(2) == Some(&Token::LBrace) =>
            {
                self.advance();
                let name = self.expect_ident();
                let body = self.parse_block();
                Some(Stmt::Tx(TxStmt::Savepoint { name, body, line }))
            }
            "after"
                if matches!(self.peek_at(1), Some(Token::Ident(w)) if w == "commit")
                    && self.peek_at(2) == Some(&Token::LBrace) =>
            {
                self.advance();
                self.advance();
                let body = self.parse_block();
                Some(Stmt::Tx(TxStmt::AfterCommit(body, line)))
            }
            "rollback"
                if matches!(self.peek_at(1), Some(Token::Ident(w)) if w == "to")
                    && matches!(self.peek_at(2), Some(Token::Ident(_))) =>
            {
                self.advance();
                self.advance();
                let name = self.expect_ident();
                Some(Stmt::Tx(TxStmt::RollbackTo(name, line)))
            }
            // `rollback` ends the statement, or a code follows it. `rollback(..)`, `rollback = ..`
            // and `rollback + ..` keep their old meaning: a call, an assignment, an operand.
            "rollback" => match self.peek_at(1) {
                None | Some(Token::Semicolon | Token::RBrace) => {
                    self.advance();
                    Some(Stmt::Tx(TxStmt::Rollback(None, line)))
                }
                Some(Token::Int(_) | Token::Ident(_) | Token::Minus) => {
                    self.advance();
                    let code = self.parse_expr();
                    Some(Stmt::Tx(TxStmt::Rollback(Some(code), line)))
                }
                _ => None,
            },
            _ => None,
        }
    }
}
