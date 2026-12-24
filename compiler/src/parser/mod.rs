// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! The Sond parser: turns a token stream into an AST.
//!
//! Grown with strict TDD. Only the productions exercised by a test exist.

use crate::ast::{
    Arg, BinOp, Block, EnumDef, EnumVariant, Expr, Function, Global, LinearKind, MatchArm, Param,
    PortDef, ProviderDef, Signature, Stmt, StructDef, Type, UnOp, UseDecl, Visibility, WatchKind,
    Watcher,
};
use crate::token::Token;
use std::collections::{HashMap, HashSet};
use std::fmt;

/// The type of a parameter written with no annotation. It is a convenience default, not a recommendation: the
/// reference docs say which type to use for what. Named here so
/// the old prefix-array shim (which used to return the same type) is not mistaken for it.
const DEFAULT_PARAM_TYPE: &str = "i64";

/// Why the parser stopped, and WHERE. The line and column are positions in the text the parser
/// was given: a driver that spliced several files into that text is the one who knows which file
/// each position belongs to, so it translates them before printing (and prints the bare position
/// if it cannot). The message names tokens the way a person writes them (`` `{` ``), never by
/// their lexer-internal name.
#[derive(Debug)]
pub struct ParsePanic {
    /// 1-based line in the parsed text, or 0 when the parser has no line info at all.
    pub line: u32,
    /// 1-based character column in the parsed text, or 0 when unknown.
    pub col: u32,
    /// What was wrong, as a sentence.
    pub message: String,
}

impl fmt::Display for ParsePanic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.line == 0 {
            return write!(f, "{}", self.message);
        }
        if self.col == 0 {
            return write!(f, "{} at line {}", self.message, self.line);
        }
        write!(f, "{} at line {}:{}", self.message, self.line, self.col)
    }
}

/// A recursive-descent parser over a flat token stream.
pub struct Parser {
    tokens: Vec<Token>,
    /// The source line of each token (parallel to `tokens`), or empty when the parser was built
    /// from tokens alone. Used to stamp each statement with its line for the `--debug` checkpoint,
    /// and to say where a parse error sits in the text being parsed.
    lines: Vec<u32>,
    /// The source column of each token (parallel to `tokens`), or empty when unknown.
    cols: Vec<u32>,
    pos: usize,
    /// Module-level `let` bindings collected while parsing the program.
    globals: Vec<Global>,
    /// Top-level `struct` declarations collected while parsing the program.
    structs: Vec<StructDef>,
    /// RFC-0027: the compiler-made struct that carries the values of the function being parsed
    /// when it declares `-> (T1, T2)`; `return a, b` builds it.
    cur_tuple: Option<String>,
    /// Statements a multi-value `let q, r = f()` adds after its first one.
    pending_stmts: Vec<Stmt>,
    tuple_counter: usize,
    /// RFC-0030: the lambdas and function types read so far, lifted when the program ends.
    lambdas: Vec<crate::lambda::LambdaDef>,
    generic_fns: Vec<crate::generics::GenericFn>,
    tuple_rets: std::collections::HashMap<String, String>,
    /// RFC-0027: every `let a, b = f()` read so far, as (callee, number of targets, token
    /// position), checked against the callee's results once every signature is known (E2703).
    let_arities: Vec<(String, usize, usize)>,
    /// The `arena` blocks open around the statement being parsed, innermost last: a run-time `++`
    /// takes its memory from the innermost one (RFC-0001 section 4.16).
    open_arenas: Vec<String>,
    /// Whether a run-time `++` was read, so the generic pass runs to resolve it.
    runtime_concat: bool,
    generic_structs: Vec<crate::generics::GenericStruct>,
    generic_enums: Vec<crate::generics::GenericEnum>,
    generic_impls: Vec<crate::generics::GenericImpl>,
    last_enum_tparams: Vec<crate::generics::TParam>,
    last_struct_tparams: Vec<crate::generics::TParam>,
    /// A `const` read before the visibility (`const pub fn`) waiting for the declaration it marks.
    pending_const: bool,
    fn_types: Vec<crate::lambda::FnType>,
    /// Top-level `enum` (sum type) declarations collected while parsing the program.
    enums: Vec<EnumDef>,
    /// Top-level `port` (interface) declarations collected while parsing the program.
    ports: Vec<PortDef>,
    /// `extern fn` declarations collected while parsing the program.
    externs: Vec<Signature>,
    /// Top-level `provides` (per-target implementations) collected while parsing.
    providers: Vec<ProviderDef>,
    /// Top-level `use Port` directives collected while parsing.
    uses: Vec<UseDecl>,
    /// Top-level `on change` / `on write` blocks (RFC-0019) collected while parsing.
    watchers: Vec<Watcher>,
    /// Top-level `linear type` declarations collected while parsing the program (RFC-0013
    /// step 1): the names the use-count check treats as linear kinds.
    linear_kinds: Vec<LinearKind>,
    /// While true, `Name { ... }` is NOT parsed as a struct literal, set when
    /// parsing an `if`/`for` condition so `if x { }` stays condition + block.
    no_struct_lit: bool,
    /// Feature names active in this compile (`sondc --feature=NAME`). A top-level item gated with
    /// `#[feature(NAME)]` is kept only when `NAME` is in this set (negated: `#[feature(!NAME)]`
    /// is kept only when it is NOT). Empty for a build with no `--feature`, which is why a program
    /// with no gates compiles byte-for-byte as before.
    active_features: HashSet<String>,
    /// Every feature NAME the program declares with a top-level `feature NAME;`. A gate that names
    /// a feature absent from this set is a compile error (a typo cannot silently drop code), and so
    /// is a `--feature=NAME` for a name nothing declares (validated by the driver).
    declared_features: HashSet<String>,
    /// RFC-0025, per line of the parsed text (index = line - 1): `true` when the line comes from a
    /// file that declares itself `unsafe`. Handed in by the driver from the include resolver, which
    /// knows the file of every spliced line and has already taken the declaration lines out.
    unsafe_lines: Vec<bool>,
    /// RFC-0025: an `unsafe` declaration was parsed in the text itself (a source compiled without
    /// the include resolver, or text the compiler appends), so every function after it is unsafe.
    unsafe_text: bool,
    /// A top-level item has been parsed: an `unsafe` declaration after it is refused.
    seen_item: bool,
    /// RFC-0001 §4.8: every `type NAME = T where P` of the program, collected before parsing
    /// (so a use may come before the declaration): the type it stands for and the conjuncts of
    /// its predicate, written over `self`.
    aliases: HashMap<String, (Type, Vec<Expr>)>,
    /// While collecting the aliases, a name is not replaced by what it stands for.
    collecting_aliases: bool,
    /// How deep inside a type the parser is (1 = the outermost type of an annotation).
    type_depth: u32,
    /// A refined alias was just written as the outermost type of an annotation: where (token
    /// index), its name, and its predicate over `self`. The parameter, result or `let` it
    /// annotates takes it; one nobody takes is refused.
    alias_pred: Option<(usize, String, Vec<Expr>)>,
    /// The return type of the function whose body is being parsed: `e?` needs it to be a `Result`.
    cur_ret: Option<Type>,
    /// Numbers the names `e?` binds.
    question_counter: usize,
    /// The first line of the text the compiler appends after the person's files (its runtime);
    /// 0 when it appends none. Such text is unsafe by construction and needs no `unsafe { }` blocks.
    compiler_text_from: u32,
    /// The function being parsed is written in a file declared `unsafe`, so `unsafe { .. }` blocks
    /// may appear in it (RFC-0025 section 6).
    in_unsafe_file: bool,
    /// The `unsafe { .. }` blocks of the function being parsed: first and last line of each.
    unsafe_blocks: Vec<(u32, u32)>,
    /// The driver said which lines come from files declared `unsafe`. Only then can a block be
    /// judged out of place (E2517); a parser handed text without that knowledge (a rules check
    /// over an already resolved program) takes the block as the statements it holds.
    knows_unsafe_lines: bool,
    /// How many transaction bodies (RFC-0022) enclose the block being parsed: `savepoint`,
    /// `rollback` and `after commit` are statements only when it is above 0.
    tx_depth: usize,
}

/// The name a result gets when its type is a refined alias and the signature names none.
pub const ALIAS_RESULT: &str = "__result";

/// The most lines an `unsafe { .. }` block may hold between its braces (RFC-0025, RFC-0003 §5.2):
/// the escape hatch stays small enough to review.
pub const UNSAFE_BLOCK_MAX_LINES: u32 = 20;

/// The condition an `unsafe { .. }` that opens a scope carries from the parser until the lambdas
/// are lifted (see [`finish_unsafe_values`]). No source text can name it.
const UNSAFE_VALUE: &str = "__unsafe_value";

/// The scope an `unsafe { .. }` block opens: an `if` whose condition is a mark until the lambdas
/// are lifted; [`finish_unsafe_values`] then makes it `if true { block } else { block }`, an
/// expression every later pass already handles, with the arm that never runs shaped like the one
/// that does.
fn unsafe_scope(block: Block) -> Expr {
    Expr::If { cond: Box::new(Expr::Var(UNSAFE_VALUE.to_string())), then_branch: Box::new(block), else_branch: None }
}

/// Whether a statement of `b` itself (not one nested in a block of its own) binds a name that
/// would outlive `b` were its statements spliced into the enclosing block.
fn binds_a_name(b: &Block) -> bool {
    b.stmts.iter().any(|s| {
        matches!(s, Stmt::Let { .. } | Stmt::ParLet { .. } | Stmt::ParReduce { .. } | Stmt::GraphLet { .. })
    })
}

/// Completes every `unsafe { .. }` block of `f` that opens a scope: `if true { block } else { block }`. The
/// arm that never runs is built only now, after the lambdas are lifted, so a lambda written in
/// the block is one lifted function that both arms call, not a lambda used twice. A code
/// generator emits that arm as unreachable code.
pub(crate) fn finish_unsafe_values(f: &mut Function) {
    f.requires.iter_mut().for_each(finish_expr);
    f.ensures.iter_mut().for_each(finish_expr);
    finish_block(&mut f.body);
}

fn finish_block(b: &mut Block) {
    b.stmts.iter_mut().for_each(finish_stmt);
    if let Some(t) = &mut b.tail {
        finish_expr(t);
    }
}

fn finish_stmt(s: &mut Stmt) {
    match s {
        Stmt::Let { value, refinement, .. } => {
            finish_expr(value);
            refinement.iter_mut().for_each(finish_expr);
        }
        Stmt::Assign { target, value } => {
            finish_expr(target);
            finish_expr(value);
        }
        Stmt::Return(value) => value.iter_mut().for_each(finish_expr),
        Stmt::For { cond, invariant, body, .. } => {
            cond.iter_mut().for_each(finish_expr);
            invariant.iter_mut().for_each(finish_expr);
            finish_block(body);
        }
        Stmt::Break | Stmt::Continue => {}
        Stmt::Expr(e) | Stmt::Spawn(e) => finish_expr(e),
        Stmt::Par(peers) | Stmt::ParLet { peers, .. } | Stmt::ParReduce { peers, .. } => {
            peers.iter_mut().for_each(finish_expr)
        }
        Stmt::GraphLet { nodes, yield_expr, .. } => {
            nodes.iter_mut().for_each(|(_, e)| finish_expr(e));
            finish_expr(yield_expr);
        }
        Stmt::Lock { body, .. } | Stmt::Arena { body, .. } => finish_block(body),
        Stmt::Tx(t) => {
            let (es, bs) = t.parts_mut();
            es.into_iter().for_each(finish_expr);
            bs.into_iter().for_each(finish_block);
        }
    }
}

fn finish_expr(e: &mut Expr) {
    match e {
        Expr::If { cond, then_branch, else_branch } => {
            finish_expr(cond);
            finish_block(then_branch);
            if let Some(b) = else_branch {
                finish_block(b);
            }
            if matches!(cond.as_ref(), Expr::Var(n) if n == UNSAFE_VALUE) {
                **cond = Expr::Bool(true);
                *else_branch = Some(then_branch.clone());
            }
        }
        Expr::Int(_) | Expr::Decimal(_) | Expr::Str(_) | Expr::Bool(_) | Expr::Var(_) => {}
        Expr::Field(inner, _) | Expr::Unary(_, inner) | Expr::Cast(inner, _) => finish_expr(inner),
        Expr::Call(callee, args) => {
            finish_expr(callee);
            args.iter_mut().for_each(|a| finish_expr(&mut a.value));
        }
        Expr::List(items) => items.iter_mut().for_each(finish_expr),
        Expr::Index(a, b) | Expr::Binary(_, a, b) => {
            finish_expr(a);
            finish_expr(b);
        }
        Expr::SliceRange(base, lo, hi) => {
            finish_expr(base);
            lo.iter_mut().for_each(|e| finish_expr(e));
            hi.iter_mut().for_each(|e| finish_expr(e));
        }
        Expr::StructLit(_, fields) => fields.iter_mut().for_each(|(_, v)| finish_expr(v)),
        Expr::Match { scrutinee, arms } => {
            finish_expr(scrutinee);
            arms.iter_mut().for_each(|a| finish_block(&mut a.body));
        }
        Expr::Fork { body, .. } => finish_block(body),
        Expr::Tx(t) => {
            let (es, bs) = t.parts_mut();
            es.into_iter().for_each(finish_expr);
            bs.into_iter().for_each(finish_block);
        }
    }
}

/// Flattens a `&&` chain into its conjuncts, appending each to `out`; a non-`&&` expression
/// contributes itself. Lets a `where a && b` refinement enter `requires` as two single
/// comparisons, which is what the linear prover can reason about.
fn split_conjuncts(e: Expr, out: &mut Vec<Expr>) {
    if let Expr::Binary(BinOp::And, l, r) = e {
        split_conjuncts(*l, out);
        split_conjuncts(*r, out);
    } else {
        out.push(e);
    }
}

impl Parser {
    pub fn new(tokens: Vec<Token>) -> Self {
        Parser::with_positions(tokens, Vec::new(), Vec::new())
    }

    /// Builds a parser that also knows each token's source line (from `tokenize_located`), so the
    /// blocks it parses carry per-statement line info for the `--debug` checkpoint.
    pub fn with_lines(tokens: Vec<Token>, lines: Vec<u32>) -> Self {
        let cols = vec![0; lines.len()];
        Parser::with_positions(tokens, lines, cols)
    }

    /// Builds a parser that knows each token's source line AND column, so a rejected token can be
    /// pointed at exactly. Columns are 1-based character positions in the parsed text; they may
    /// all be 0, which reads as "the column is not known" and simply leaves it out of the message.
    pub fn with_positions(tokens: Vec<Token>, lines: Vec<u32>, cols: Vec<u32>) -> Self {
        Parser {
            tokens,
            lines,
            cols,
            pos: 0,
            globals: Vec::new(),
            structs: Vec::new(),
            cur_tuple: None,
            pending_stmts: Vec::new(),
            tuple_counter: 0,
            lambdas: Vec::new(),
            generic_fns: Vec::new(),
            tuple_rets: std::collections::HashMap::new(),
            let_arities: Vec::new(),
            open_arenas: Vec::new(),
            runtime_concat: false,
            generic_structs: Vec::new(),
            generic_enums: Vec::new(),
            generic_impls: Vec::new(),
            last_enum_tparams: Vec::new(),
            last_struct_tparams: Vec::new(),
            pending_const: false,
            fn_types: Vec::new(),
            enums: Vec::new(),
            ports: Vec::new(),
            externs: Vec::new(),
            providers: Vec::new(),
            uses: Vec::new(),
            watchers: Vec::new(),
            linear_kinds: Vec::new(),
            no_struct_lit: false,
            active_features: HashSet::new(),
            declared_features: HashSet::new(),
            unsafe_lines: Vec::new(),
            unsafe_text: false,
            seen_item: false,
            aliases: HashMap::new(),
            collecting_aliases: false,
            type_depth: 0,
            alias_pred: None,
            cur_ret: None,
            question_counter: 0,
            compiler_text_from: 0,
            in_unsafe_file: false,
            unsafe_blocks: Vec::new(),
            knows_unsafe_lines: false,
            tx_depth: 0,
        }
    }

    /// RFC-0025: which lines of the parsed text come from a file declared `unsafe` (index =
    /// line - 1). A function starting on such a line is marked `is_unsafe`.
    pub fn set_unsafe_lines(&mut self, lines: Vec<bool>) {
        self.unsafe_lines = lines;
        self.knows_unsafe_lines = true;
    }

    /// The lines from `line` on are text the compiler appended (its runtime), not a person's file.
    pub fn set_compiler_text_from(&mut self, line: u32) {
        self.compiler_text_from = line;
    }

    /// Whether the declaration starting at the current token is the compiler's own low-level text
    /// (unsafe as a whole) rather than a person's file declared `unsafe` (unsafe in blocks only).
    fn in_compiler_text(&self) -> bool {
        self.unsafe_text || (self.compiler_text_from > 0 && self.cur_line() >= self.compiler_text_from)
    }

    /// Starts a function body: whether `unsafe { }` blocks may appear in it. Returns what to hand
    /// back to [`Self::end_unsafe_scope`], so a nested declaration leaves the outer one intact.
    fn begin_unsafe_scope(&mut self, is_unsafe: bool) -> (bool, Vec<(u32, u32)>, bool) {
        let by_blocks = is_unsafe && !self.in_compiler_text();
        let saved = (self.in_unsafe_file, std::mem::take(&mut self.unsafe_blocks), by_blocks);
        self.in_unsafe_file = by_blocks;
        saved
    }

    /// Ends a function body: its `unsafe { }` lines, or `None` when the function needs none.
    fn end_unsafe_scope(&mut self, saved: (bool, Vec<(u32, u32)>, bool)) -> Option<Vec<(u32, u32)>> {
        let blocks = std::mem::replace(&mut self.unsafe_blocks, saved.1);
        self.in_unsafe_file = saved.0;
        if saved.2 { Some(blocks) } else { None }
    }

    /// RFC-0025 §6: the block of an `unsafe { .. }`, the token at `at` being the `unsafe` and the
    /// current one its `{`. Refuses it in a normal file (E2517) and over the line limit (E2516),
    /// and records its first and last line for the function being parsed.
    fn parse_unsafe_block(&mut self, at: usize) -> Block {
        let first_line = self.lines.get(at).copied().unwrap_or(0);
        let line_is_unsafe =
            first_line > 0 && self.unsafe_lines.get(first_line as usize - 1).copied().unwrap_or(false);
        if self.knows_unsafe_lines && !self.unsafe_text && !self.in_unsafe_file && !line_is_unsafe {
            self.fail_at(
                at,
                "an `unsafe { .. }` block is allowed only in a file declared `unsafe`: write \
                 the line `unsafe` as the file's first item, or use the typed form the \
                 standard library gives [E2517]"
                    .to_string(),
            );
        }
        // A struct literal is a value again inside the block, even when the block sits in the
        // condition of an `if` or a `for`.
        let saved = std::mem::replace(&mut self.no_struct_lit, false);
        let inner = self.parse_block();
        self.no_struct_lit = saved;
        let end_line = self.lines.get(self.pos.saturating_sub(1)).copied().unwrap_or(first_line);
        let held = if end_line > first_line + 1 {
            end_line - first_line - 1
        } else {
            end_line.saturating_sub(first_line) + 1
        };
        if held > UNSAFE_BLOCK_MAX_LINES {
            self.fail_at(
                at,
                format!(
                    "this `unsafe {{ .. }}` block holds {held} lines; at most \
                     {UNSAFE_BLOCK_MAX_LINES} are allowed. Keep only the raw operations \
                     inside it and move the rest out, or split it into several blocks \
                     [E2516]"
                ),
            );
        }
        self.unsafe_blocks.push((first_line, end_line));
        inner
    }

    /// RFC-0025 §6: `unsafe { .. }` where a value is expected (`let x = unsafe { .. }`, an
    /// argument, an operand, `return unsafe { .. }`). The `unsafe` has been consumed and the
    /// current token is its `{`. As in the statement form, the block is a scope of its own: its
    /// value is its tail (unit without one) and the names it binds end with it. A block of one
    /// expression binds nothing and is that expression, so `let v: u8[] = unsafe { .. }` takes
    /// the value as it would take the expression; any other block is [`unsafe_scope`].
    fn parse_unsafe_value(&mut self) -> Expr {
        let block = self.parse_unsafe_block(self.pos - 1);
        if block.stmts.is_empty()
            && let Some(t) = block.tail.as_deref()
        {
            return t.clone();
        }
        unsafe_scope(block)
    }

    /// `unsafe fn` (also after `pub`/`priv`): not Sond. The refusal says what to write instead.
    fn refuse_unsafe_fn(&self) {
        let at = self.pos;
        let mut k = at;
        if matches!(self.tokens.get(k), Some(Token::Pub | Token::Priv)) {
            k += 1;
        }
        if matches!(self.tokens.get(k), Some(Token::Ident(w)) if w == "unsafe")
            && matches!(self.tokens.get(k + 1), Some(Token::Fn))
        {
            self.fail_at(
                k,
                "`unsafe fn` is not Sond: a whole file is declared unsafe, not a function. Write the \
                 line `unsafe` as the file's first item, make this an ordinary `fn`, and put the raw \
                 lines of its body inside `unsafe { .. }` (at most 20 lines) [E2518]"
                    .to_string(),
            );
        }
    }

    /// Whether the function whose first token is the current one is written in unsafe code.
    /// `const` in front of a declaration (RFC-0031): `const struct S`, `const fn f`, `pub const fn f`.
    /// `const` is an ordinary identifier elsewhere, so it is a mark only when a declaration follows.
    fn take_const(&mut self) -> bool {
        let marks = matches!(self.peek(), Some(Token::Ident(w)) if w == "const")
            && matches!(
                self.tokens.get(self.pos + 1),
                Some(Token::Fn | Token::Struct | Token::Pub | Token::Priv | Token::Wrapping | Token::Interrupt)
            );
        if marks {
            self.advance();
        }
        marks
    }

    fn starts_unsafe(&self) -> bool {
        let line = self.cur_line() as usize;
        self.unsafe_text || (line > 0 && self.unsafe_lines.get(line - 1).copied().unwrap_or(false))
    }

    /// At a top-level `unsafe` declaration: the contextual keyword `unsafe` ending its line (or
    /// followed by `;`) and nothing else.
    fn at_unsafe_decl(&self) -> bool {
        matches!(self.peek(), Some(Token::Ident(w)) if w == "unsafe")
            && matches!(self.tokens.get(self.pos + 1), None | Some(Token::Semicolon))
    }

    /// Sets the feature sets used to gate top-level items: `active` is what `--feature=` turned on,
    /// `declared` is every feature the program may legally gate on or activate. Both are unioned
    /// with whatever the parser discovers for itself (declarations it sees while parsing), so a
    /// parser built straight from tokens still gates correctly in a unit test.
    pub fn set_features(&mut self, active: HashSet<String>, declared: HashSet<String>) {
        self.active_features.extend(active);
        self.declared_features.extend(declared);
    }

    /// The source line of the current token, or 0 if line info is absent.
    fn cur_line(&self) -> u32 {
        self.lines.get(self.pos).copied().unwrap_or(0)
    }

    /// The reported position of the token at index `n` (clamped into the stream so a refusal at
    /// end of input points at the LAST line of the text rather than a line past it).
    fn pos_at(&self, n: usize) -> (u32, u32) {
        let n = n.min(self.tokens.len().saturating_sub(1));
        (
            self.lines.get(n).copied().unwrap_or(0),
            self.cols.get(n).copied().unwrap_or(0),
        )
    }

    /// Refuses the program: panics with the parse error message and the position of the token at
    /// index `n`. Every rejection the parser issues goes through here, so no "expected X, got Y"
    /// can reach a person without saying where.
    pub(crate) fn fail_at(&self, n: usize, message: String) -> ! {
        let (line, col) = self.pos_at(n);
        std::panic::panic_any(ParsePanic {
            line,
            col,
            message,
        });
    }

    /// Parses a whole program: top-level `fn` declarations, `let` globals and
    /// `struct` types in any order. Functions are returned; globals via
    /// `take_globals` and structs via `take_structs`.
    pub fn parse_program(&mut self) -> Vec<Function> {
        let mut funcs = Vec::new();
        // Collect every `feature NAME;` up front, so a gate may name a feature declared later in
        // the file, and so a parser built straight from tokens (a unit test) knows its own features
        // without the driver handing them in.
        self.prescan_feature_decls();
        self.prescan_type_aliases();
        self.skip_semicolons();
        while matches!(
            self.peek(),
            Some(
                Token::Fn
                    | Token::Interrupt
                    | Token::Wrapping
                    | Token::Let
                    | Token::Struct
                    | Token::Enum
                    | Token::Use
                    | Token::Pub
                    | Token::Priv
                    | Token::Impl
                    | Token::Test
                    | Token::Hash
            )
        ) || self.opens_extern()
            || self.opens_port()
            || self.opens_retired_iface()
            || self.opens_linear_type()
            || self.at_feature_decl()
            || self.at_watcher()
            || self.at_unsafe_decl()
            || self.alias_at(self.pos)
            || self.lemma_at()
            || {
                self.refuse_unsafe_fn();
                false
            }
        {
            // RFC-0025: `unsafe` as the first item declares the rest of the text unsafe. Through the
            // driver the resolver has already taken it out of every file (and refused a misplaced
            // one, naming the file); here it is a source parsed on its own.
            if self.at_unsafe_decl() {
                if self.seen_item || self.unsafe_text {
                    self.fail_at(
                        self.pos,
                        "`unsafe` declares the whole file and must be its first item, before any \
                         `include`, `fn` or `let`; only comments and blank lines may come before it \
                         [E2504]"
                            .to_string(),
                    );
                }
                let decl_pos = self.pos;
                let decl_line = self.cur_line();
                self.advance(); // `unsafe`
                self.skip_semicolons();
                // The declaration is a line of its own. The resolver takes such a line out of every
                // file it splices, so a declaration that still reaches the parser through it shares
                // its line with code, and would otherwise reach past the end of its file.
                let shares_its_line =
                    decl_line > 0 && self.peek().is_some() && self.cur_line() == decl_line;
                if shares_its_line || !self.unsafe_lines.is_empty() {
                    self.fail_at(
                        decl_pos,
                        "`unsafe` declares the whole file and stands alone on its own line, as the \
                         file's first item [E2504]"
                            .to_string(),
                    );
                }
                self.unsafe_text = true;
                continue;
            }
            self.seen_item = true;
            // A `feature NAME;` declaration carries no code: it only names a feature that gates may
            // reference. The name is already in `declared_features` from the prescan, so just skip it.
            if self.at_feature_decl() {
                self.advance(); // `feature`
                let _ = self.expect_ident(); // NAME
                self.skip_semicolons(); // the `;`
                continue;
            }
            // An optional `#[feature(NAME)]` / `#[feature(!NAME)]` gate on the next top-level
            // item. `keep` is false when the gate excludes it: the item is still parsed (to consume
            // its tokens) but never added to the program, so neither its symbol nor its string
            // literals reach codegen. With no gate, `keep` is true and nothing below changes.
            // A `#[target_feature(avx2)]` attribute (on its own line, before or after a feature
            // gate) marks the next `fn` as compiled for that CPU feature (see `crate::vector`).
            let mut keep = true;
            let mut target_features: Vec<String> = Vec::new();
            // RFC-0022 §7.1 and §7.3: `#[effect(reversible)]`, `#[idempotent]` on a function and
            // `#[lock_rank(N)]` on a query constant.
            let mut attrs: Vec<String> = Vec::new();
            let mut lock_rank: Option<(i64, usize)> = None;
            while self.peek() == Some(&Token::Hash) {
                if let Some(tf) = self.parse_optional_target_feature() {
                    target_features.push(tf);
                } else if let Some((attr, at)) = self.parse_optional_tx_attr() {
                    match attr.strip_prefix("lock_rank=") {
                        Some(n) => lock_rank = Some((n.parse().expect("digits"), at)),
                        None => attrs.push(attr),
                    }
                } else {
                    keep &= self.parse_optional_feature_gate();
                }
                // The attribute's `]` triggers the implicit `;` at end of line; drop it before the item.
                self.skip_semicolons();
            }
            if !target_features.is_empty()
                && !matches!(
                    if matches!(self.peek(), Some(Token::Pub | Token::Priv)) {
                        self.tokens.get(self.pos + 1)
                    } else {
                        self.peek()
                    },
                    Some(Token::Fn | Token::Wrapping | Token::Interrupt)
                )
            {
                self.fail_at(
                    self.pos,
                    "`#[target_feature(..)]` applies to a function: put it on the line before `fn`"
                        .to_string(),
                );
            }
            let item_kind = if matches!(self.peek(), Some(Token::Pub | Token::Priv)) {
                self.tokens.get(self.pos + 1)
            } else {
                self.peek()
            };
            if !attrs.is_empty() && !matches!(item_kind, Some(Token::Fn | Token::Wrapping | Token::Interrupt)) {
                self.fail_at(
                    self.pos,
                    format!("`#[{}]` applies to a function: put it on the line before `fn`", attrs[0]),
                );
            }
            if let Some((_, at)) = lock_rank
                && !matches!(item_kind, Some(Token::Let) | Some(Token::Ident(_)))
            {
                self.fail_at(
                    at,
                    "`#[lock_rank(N)]` applies to a module-level query constant: put it on the line \
                     before `let NAME: string = \"..\"`"
                        .to_string(),
                );
            }
            // `port Name {`: a port (RFC-0014). `port` is a contextual keyword, a plain name
            // anywhere else; `iface`, its old spelling, is refused naming it.
            if self.opens_retired_iface() {
                let at = if matches!(self.peek(), Some(Token::Pub | Token::Priv)) { self.pos + 1 } else { self.pos };
                let name = match self.tokens.get(at + 1) {
                    Some(Token::Ident(n)) => n.clone(),
                    _ => String::new(),
                };
                self.fail_at(
                    at,
                    format!("`iface` is not a word of the language: an interface is a port, write `port {name} {{` (RFC-0014)"),
                );
            }
            if self.opens_port() {
                let p = self.parse_port();
                if keep {
                    self.ports.push(p);
                }
                self.skip_semicolons();
                continue;
            }
            // `impl` opens one of two blocks, told apart by a `for` after the name:
            //   `impl Port for Target { fn .. }`   a per-target interface implementation
            //                                      (RFC-0014, the old `provides`), collected as
            //                                      a provider and resolved by the active target.
            //   `impl Type { fn m(self, ..) .. }`  inherent methods: each becomes a free function
            //                                      `Type_m` with `self` typed as the struct;
            //                                      `p.m(a)` lowers to `Type_m(p, a)` by desugar.
            // `(pub|priv)? extern fn name(params) -> T`: a function this program CALLS but does
            // not define, resolved by the linker. `extern` is a contextual keyword (a plain
            // identifier elsewhere), recognized only here, directly before `fn`. The visibility
            // goes in FRONT of it, like on every other declaration: a header is nothing but
            // public declarations without bodies, and without this it could not say `pub`.
            if self.at_watcher() {
                let w = self.parse_watcher();
                if keep {
                    self.watchers.push(w);
                }
                self.skip_semicolons();
                continue;
            }
            // `linear type Name` (RFC-0013 step 1): a linear kind. `linear` is a contextual
            // keyword (a plain identifier anywhere else), recognized only here, directly before
            // `type`; `opens_linear_type` is what makes it one, exactly like `opens_extern` below.
            if self.opens_linear_type() {
                let k = self.parse_linear_type();
                if keep {
                    self.linear_kinds.push(k);
                }
                self.skip_semicolons();
                continue;
            }
            if self.lemma_at() {
                let l = self.parse_lemma();
                if keep {
                    funcs.push(l);
                }
                self.skip_semicolons();
                continue;
            }
            if self.alias_at(self.pos) || (matches!(self.peek(), Some(Token::Pub | Token::Priv)) && self.alias_at(self.pos + 1)) {
                self.skip_type_alias();
                self.skip_semicolons();
                continue;
            }
            if self.opens_extern() {
                let vis = self.parse_visibility();
                self.advance(); // `extern`
                self.expect(Token::Fn);
                let name = self.expect_ident();
                let sig = self.parse_sig_tail(vis, name);
                if keep {
                    self.externs.push(sig);
                }
                self.skip_semicolons();
                continue;
            }
            if self.peek() == Some(&Token::Impl) {
                if self.tokens.get(self.pos + 2) == Some(&Token::For) {
                    let p = self.parse_provides();
                    if keep {
                        self.providers.push(p);
                    }
                } else if self.tokens.get(self.pos + 1) == Some(&Token::Lt) {
                    let gi = self.parse_generic_impl();
                    if keep {
                        self.generic_impls.push(gi);
                    }
                } else {
                    for method in self.parse_impl() {
                        if keep {
                            funcs.push(method);
                        }
                    }
                }
                self.skip_semicolons();
                continue;
            }
            if self.take_const() {
                self.pending_const = true;
            } else if matches!(self.peek(), Some(Token::Pub | Token::Priv))
                && matches!(self.tokens.get(self.pos + 1), Some(Token::Ident(w)) if w == "const")
                && matches!(
                    self.tokens.get(self.pos + 2),
                    Some(Token::Fn | Token::Struct | Token::Wrapping | Token::Interrupt)
                )
            {
                // `pub const fn`: lift the mark out from between the visibility and the keyword, so
                // the declaration kind below is read as it is everywhere else.
                self.tokens.remove(self.pos + 1);
                if self.lines.len() > self.pos + 1 {
                    self.lines.remove(self.pos + 1);
                }
                if self.cols.len() > self.pos + 1 {
                    self.cols.remove(self.pos + 1);
                }
                self.pending_const = true;
            }
            self.refuse_unsafe_fn();
            // Determine the declaration kind, looking past an optional `pub`/`priv`.
            let kind = if matches!(self.peek(), Some(Token::Pub | Token::Priv)) {
                self.tokens.get(self.pos + 1)
            } else {
                self.peek()
                //
                // NOTE: the loop below this one ends when the next token is not a known
                // declaration. Falling out of it with tokens still pending is a SYNTAX
                // ERROR and is reported after the loop: see the check at its end. It used
                // to end quietly, and everything after the offending line was never parsed.
            };
            match kind {
                // `fn` and `struct` consume their own leading visibility.
                Some(Token::Fn | Token::Interrupt | Token::Wrapping) => {
                    let mut f = self.parse_function();
                    f.target_features = target_features;
                    f.attrs = attrs;
                    if keep {
                        funcs.push(f);
                    }
                }
                Some(Token::Struct) => {
                    let s = self.parse_struct();
                    let tps = std::mem::take(&mut self.last_struct_tparams);
                    if keep && !tps.is_empty() {
                        self.generic_structs.push(crate::generics::GenericStruct { def: s, tparams: tps });
                    } else if keep {
                        self.structs.push(s);
                    }
                }
                Some(Token::Enum) => {
                    let e = self.parse_enum();
                    let tps = std::mem::take(&mut self.last_enum_tparams);
                    if keep && !tps.is_empty() {
                        self.generic_enums.push(crate::generics::GenericEnum { def: e, tparams: tps });
                    } else if keep {
                        self.enums.push(e);
                    }
                }
                Some(Token::Use) => {
                    let u = self.parse_use();
                    if keep {
                        self.uses.push(u);
                    }
                }
                Some(Token::Test) => {
                    let t = self.parse_test(funcs.len());
                    if keep {
                        funcs.push(t);
                    }
                }
                // A global `let`: consume the visibility here, then the binding.
                _ => {
                    let is_unsafe = self.starts_unsafe();
                    let vis = self.parse_visibility();
                    let Stmt::Let {
                        mutable,
                        name,
                        value,
                        array_len,
                        ty,
                        refinement,
                    } = self.parse_let()
                    else {
                        unreachable!("parse_let returns a Let")
                    };
                    if !refinement.is_empty() {
                        self.fail_at(
                            self.pos.saturating_sub(1),
                            format!("the module-level `{name}` carries a refinement (`where`, or a refined type): a module-level binding cannot prove one yet"),
                        );
                    }
                    if keep {
                        self.globals.push(Global {
                            vis,
                            mutable,
                            name,
                            array_len,
                            ty,
                            init: value,
                            is_unsafe,
                            lock_rank: lock_rank.map(|(n, _)| n),
                        });
                    }
                }
            }
            self.skip_semicolons();
        }
        self.refuse_untaken_alias_pred();
        // Falling out of the loop with tokens left means the next thing is not a
        // declaration this parser knows. That is a SYNTAX ERROR, and saying so is the whole
        // point: the loop used to end here quietly and EVERYTHING AFTER THIS POINT WAS
        // NEVER PARSED. A file with `const NAME = ...` (which is not Sond: a named constant
        // is `let NAME = ...`) silently lost every `test` block that followed it, and the
        // compiler then reported that the file had no tests at all. The message pointed
        // nowhere near the cause.
        //
        // Same failure as the `#[no_main]` case described in lexer.rs, on the other side of
        // the fence: that one was closed for characters that cannot be Sond, this one for
        // words made of ordinary letters that the lexer accepts and the parser cannot use.
        if let Some(tok) = self.peek() {
            self.fail_at(
                self.pos,
                format!(
                    "unrecognised top-level declaration {tok}. \
                     Expected one of: `fn`, `let`, `struct`, `enum`, `port`, `use`, `impl`, `test`, `on change`, `on write` \
                     (a named constant is `let NAME = ...`, Sond has no `const`).",
                    tok = tok.describe()
                ),
            );
        }
        if self.lambdas.is_empty() && self.fn_types.is_empty() {
            // No function type anywhere: only a name can be called.
            if let Err(msg) = crate::lambda::lift(&mut funcs, &mut self.structs, &mut self.globals, Vec::new(), Vec::new()) {
                self.fail_at(0, msg);
            }
        } else {
            let lambdas = std::mem::take(&mut self.lambdas);
            let fn_types = std::mem::take(&mut self.fn_types);
            // The methods of a provider are functions like any other for the lifter: they travel
            // with the program under a name of their own and go back to their provider afterwards.
            let mut tags: Vec<(usize, usize, String)> = Vec::new();
            for (pi, p) in self.providers.iter().enumerate() {
                for (mi, m) in p.methods.iter().enumerate() {
                    let mut c = m.clone();
                    let tag = format!("__prov{pi}_{mi}_{}", m.name);
                    c.name = tag.clone();
                    funcs.push(c);
                    tags.push((pi, mi, tag));
                }
            }
            if let Err(msg) = crate::lambda::lift(&mut funcs, &mut self.structs, &mut self.globals, lambdas, fn_types) {
                self.fail_at(0, msg);
            }
            for (pi, mi, tag) in tags {
                if let Some(at) = funcs.iter().position(|f| f.name == tag) {
                    let mut back = funcs.remove(at);
                    back.name = self.providers[pi].methods[mi].name.clone();
                    self.providers[pi].methods[mi] = back;
                }
            }
        }
        // RFC-0027 (E2703): a `let` names as many targets as its callee declares results. Checked
        // here, where a callee declared after its caller is known too.
        for (f, targets, at) in std::mem::take(&mut self.let_arities) {
            let Some(t) = self.tuple_rets.get(&f) else { continue };
            let Some(results) = self.structs.iter().find(|s| &s.name == t).map(|s| s.fields.len()) else {
                continue;
            };
            if results != targets {
                self.fail_at(
                    at,
                    format!("`{f}` returns {results} values and this `let` names {targets} targets: name one per value, `_` for a value it skips [E2703]"),
                );
            }
        }
        if self.runtime_concat || !self.generic_fns.is_empty() || !self.generic_structs.is_empty() || !self.generic_enums.is_empty() || !self.generic_impls.is_empty() {
            let gf = std::mem::take(&mut self.generic_fns);
            let gs = std::mem::take(&mut self.generic_structs);
            let ge = std::mem::take(&mut self.generic_enums);
            let gi = std::mem::take(&mut self.generic_impls);
            if let Err(msg) = crate::generics::instantiate(&mut funcs, &mut self.structs, gf, gs, ge, gi, &mut self.enums) {
                self.fail_at(0, msg);
            }
        }
        let mut all: Vec<&mut Function> = funcs.iter_mut().collect();
        for p in &mut self.providers {
            all.extend(p.methods.iter_mut());
        }
        for f in all.iter_mut() {
            finish_unsafe_values(f);
        }
        self.globals.iter_mut().for_each(|g| finish_expr(&mut g.init));
        self.watchers.iter_mut().for_each(|w| finish_block(&mut w.body));
        utf8::resolve_string_bytes(&self.globals, &mut all);
        funcs
    }

    /// Eats an optional `pub`/`priv` prefix and returns the visibility. Absent =
    /// `Priv` (private by default).
    /// `(pub|priv)? port Name {`: a port declaration (RFC-0014). `port` is a contextual keyword,
    /// recognized only here, at the start of a top-level declaration and directly before a name
    /// and a `{`; anywhere else it is a plain identifier, so a variable, a parameter or a field
    /// called `port` (a network port is a common name) keeps working.
    fn opens_port(&self) -> bool {
        self.at_word_then_name_brace("port")
    }

    /// The same shape with the retired word `iface`, so it can be refused naming `port`.
    fn opens_retired_iface(&self) -> bool {
        self.at_word_then_name_brace("iface")
    }

    fn at_word_then_name_brace(&self, word: &str) -> bool {
        let n = if matches!(self.peek(), Some(Token::Pub | Token::Priv)) { self.pos + 1 } else { self.pos };
        matches!(self.tokens.get(n), Some(Token::Ident(k)) if k == word)
            && matches!(self.tokens.get(n + 1), Some(Token::Ident(_)))
            && self.tokens.get(n + 2) == Some(&Token::LBrace)
    }

    /// Whether an `extern fn` declaration starts here, with or without the visibility every other
    /// declaration accepts. `extern` is a contextual keyword: a plain identifier anywhere else, so
    /// what makes it one is the `fn` right after it.
    fn opens_extern(&self) -> bool {
        let n = if matches!(self.peek(), Some(Token::Pub | Token::Priv)) {
            self.pos + 1
        } else {
            self.pos
        };
        matches!(self.tokens.get(n), Some(Token::Ident(k)) if k == "extern")
            && self.tokens.get(n + 1) == Some(&Token::Fn)
    }

    /// Whether a `linear type` declaration starts here, with or without the visibility every
    /// other declaration accepts. `linear` is a contextual keyword: a plain identifier anywhere
    /// else (a variable, a parameter, a function name), so what makes it one is the `type` right
    /// after it, at top level.
    fn opens_linear_type(&self) -> bool {
        let n = if matches!(self.peek(), Some(Token::Pub | Token::Priv)) {
            self.pos + 1
        } else {
            self.pos
        };
        matches!(self.tokens.get(n), Some(Token::Ident(k)) if k == "linear")
            && matches!(self.tokens.get(n + 1), Some(Token::Ident(s)) if s == "type")
    }

    /// Parses `linear type Name`: the declaration of a linear kind (RFC-0013 step 1). The
    /// representation is the machine word; what the declaration adds is the OBLIGATION the
    /// use-count check enforces.
    fn parse_linear_type(&mut self) -> LinearKind {
        let vis = self.parse_visibility();
        self.advance(); // `linear`
        self.advance(); // `type`
        let name = self.expect_ident();
        LinearKind { vis, name }
    }

    fn parse_visibility(&mut self) -> Visibility {
        if self.eat(Token::Pub) {
            Visibility::Pub
        } else {
            self.eat(Token::Priv);
            Visibility::Priv
        }
    }

    /// Whether a `feature NAME;` declaration starts at the cursor: the contextual keyword `feature`
    /// (an ordinary identifier everywhere else) followed by a single name and a `;`. A declaration
    /// names a feature so a gate may reference it and so `--feature=NAME` can be validated.
    fn at_feature_decl(&self) -> bool {
        matches!(self.peek(), Some(Token::Ident(k)) if k == "feature")
            && matches!(self.peek_at(1), Some(Token::Ident(_)))
            && matches!(self.peek_at(2), Some(Token::Semicolon))
    }

    /// Records every top-level `feature NAME;` into `declared_features` before the main parse. Only
    /// depth-0 occurrences (outside every brace) count, so a `feature` used as an ordinary name
    /// inside a body is never mistaken for a declaration.
    fn prescan_feature_decls(&mut self) {
        let mut depth: i32 = 0;
        let mut i = 0;
        while i < self.tokens.len() {
            match &self.tokens[i] {
                Token::LBrace => depth += 1,
                Token::RBrace => depth -= 1,
                Token::Ident(k) if depth == 0 && k == "feature" => {
                    if let (Some(Token::Ident(name)), Some(Token::Semicolon)) =
                        (self.tokens.get(i + 1), self.tokens.get(i + 2))
                    {
                        self.declared_features.insert(name.clone());
                        i += 3;
                        continue;
                    }
                }
                _ => {}
            }
            i += 1;
        }
    }

    /// Parses a `#[target_feature(NAME)]` attribute when one starts at the cursor and returns the
    /// feature; leaves the cursor alone (returning `None`) for any other attribute. The only
    /// feature is `avx2`: a function marked with it may use the 256-bit vector types and is called
    /// only where `cpu_has_avx2()` holds (`crate::vector::check_vector_types`).
    fn parse_optional_target_feature(&mut self) -> Option<String> {
        if self.peek() != Some(&Token::Hash)
            || self.peek_at(1) != Some(&Token::LBracket)
            || !matches!(self.peek_at(2), Some(Token::Ident(k)) if k == "target_feature")
        {
            return None;
        }
        self.advance(); // `#`
        self.advance(); // `[`
        self.advance(); // `target_feature`
        self.expect(Token::LParen);
        let name_pos = self.pos;
        let name = self.expect_ident();
        if !crate::vector::TARGET_FEATURES.contains(&name.as_str()) {
            self.fail_at(
                name_pos,
                format!(
                    "unknown target feature `{name}`; the target features are: {}",
                    crate::vector::TARGET_FEATURES.join(", ")
                ),
            );
        }
        self.expect(Token::RParen);
        self.expect(Token::RBracket);
        Some(name)
    }

    /// Parses `#[effect(reversible)]` or `#[idempotent]` (answered as `effect(reversible)` and
    /// `idempotent`) or `#[lock_rank(N)]` (answered as `lock_rank=N`), with the position of the
    /// `#`; `None`, consuming nothing, before any other attribute (RFC-0022 §7.1 and §7.3).
    fn parse_optional_tx_attr(&mut self) -> Option<(String, usize)> {
        if self.peek() != Some(&Token::Hash) || self.peek_at(1) != Some(&Token::LBracket) {
            return None;
        }
        let word = match self.peek_at(2) {
            Some(Token::Ident(k)) if ["effect", "idempotent", "lock_rank"].contains(&k.as_str()) => k.clone(),
            _ => return None,
        };
        let at = self.pos;
        self.advance(); // `#`
        self.advance(); // `[`
        self.advance(); // the word
        let attr = match word.as_str() {
            "idempotent" => word,
            "effect" => {
                self.expect(Token::LParen);
                let what_pos = self.pos;
                let what = self.expect_ident();
                if what != "reversible" {
                    self.fail_at(
                        what_pos,
                        format!(
                            "`#[effect({what})]`: the one effect an attribute declares is \
                             `reversible`, an effect that goes through the transaction's own \
                             connection and is undone with it"
                        ),
                    );
                }
                self.expect(Token::RParen);
                "effect(reversible)".to_string()
            }
            _ => {
                self.expect(Token::LParen);
                let n_pos = self.pos;
                let n = match self.advance() {
                    Token::Int(n) => n,
                    _ => self.fail_at(n_pos, "`#[lock_rank(N)]` takes a whole number: the rank".to_string()),
                };
                self.expect(Token::RParen);
                format!("lock_rank={n}")
            }
        };
        self.expect(Token::RBracket);
        Some((attr, at))
    }

    /// Parses an optional `#[feature(NAME)]` / `#[feature(!NAME)]` gate on the next top-level
    /// item and returns whether that item is KEPT: present when the feature is active, or, negated,
    /// present when it is not. A gate on a feature nothing declares is refused, so a typo can
    /// never silently drop code. Returns true (keep) when there is no gate at all.
    fn parse_optional_feature_gate(&mut self) -> bool {
        if self.peek() != Some(&Token::Hash) {
            return true;
        }
        self.advance(); // `#`
        self.expect(Token::LBracket);
        let kw_pos = self.pos;
        let kw = self.expect_ident();
        if kw != "feature" {
            self.fail_at(
                kw_pos,
                format!(
                    "unknown attribute `{kw}`; the attributes are `#[feature(NAME)]`, \
                     `#[target_feature(NAME)]`, `#[effect(reversible)]`, `#[idempotent]` and \
                     `#[lock_rank(N)]`"
                ),
            );
        }
        self.expect(Token::LParen);
        let negated = self.eat(Token::Not);
        let name_pos = self.pos;
        let name = self.expect_ident();
        self.expect(Token::RParen);
        self.expect(Token::RBracket);
        if !self.declared_features.contains(&name) {
            self.fail_at(
                name_pos,
                format!(
                    "feature `{name}` is not declared; add a top-level `feature {name};` \
                     before gating on it"
                ),
            );
        }
        let active = self.active_features.contains(&name);
        active ^ negated
    }

    /// The module-level globals collected during `parse_program`.
    pub fn take_globals(&mut self) -> Vec<Global> {
        std::mem::take(&mut self.globals)
    }

    /// The top-level struct declarations collected during `parse_program`.
    pub fn take_structs(&mut self) -> Vec<StructDef> {
        std::mem::take(&mut self.structs)
    }

    /// The top-level enum (sum type) declarations collected during `parse_program`.
    pub fn take_enums(&mut self) -> Vec<EnumDef> {
        std::mem::take(&mut self.enums)
    }

    /// The top-level `port` (interface) declarations collected during `parse_program`.
    /// The `extern fn` declarations collected while parsing: functions the program calls but
    /// does not define, whose calls follow the platform's C ABI rather than Sond's own.
    pub fn take_externs(&mut self) -> Vec<Signature> {
        std::mem::take(&mut self.externs)
    }

    pub fn take_ports(&mut self) -> Vec<PortDef> {
        std::mem::take(&mut self.ports)
    }

    /// The top-level `impl Port for Target` (per-target implementations) collected during
    /// `parse_program`.
    pub fn take_providers(&mut self) -> Vec<ProviderDef> {
        std::mem::take(&mut self.providers)
    }

    /// The top-level `use Port` directives collected during `parse_program`.
    pub fn take_uses(&mut self) -> Vec<UseDecl> {
        std::mem::take(&mut self.uses)
    }

    /// The top-level `on change` / `on write` blocks collected during `parse_program`.
    pub fn take_watchers(&mut self) -> Vec<Watcher> {
        std::mem::take(&mut self.watchers)
    }

    /// The top-level `linear type` declarations collected during `parse_program` (RFC-0013
    /// step 1): the linear kinds the use-count check enforces.
    pub fn take_linear_kinds(&mut self) -> Vec<LinearKind> {
        std::mem::take(&mut self.linear_kinds)
    }

    /// Whether an `on change` / `on write` block starts here: the contextual keyword `on`, then
    /// `change` or `write`, then a name. `on`, `change` and `write` are ordinary identifiers
    /// everywhere else, so they are recognized only at the start of a top-level item.
    fn at_watcher(&self) -> bool {
        matches!(self.peek(), Some(Token::Ident(k)) if k == "on")
            && matches!(self.peek_at(1), Some(Token::Ident(k)) if k == "change" || k == "write")
            && matches!(self.peek_at(2), Some(Token::Ident(_)))
    }

    /// Parses `on change NAME(old, new) { .. }` or `on write NAME(old, new) { .. }`.
    fn parse_watcher(&mut self) -> Watcher {
        let line = self.cur_line();
        self.advance(); // `on`
        let kind = match self.expect_ident().as_str() {
            "change" => WatchKind::Change,
            _ => WatchKind::Write,
        };
        let name = self.expect_ident();
        self.expect(Token::LParen);
        let old = self.expect_ident();
        self.expect(Token::Comma);
        let new = self.expect_ident();
        self.expect(Token::RParen);
        let body = self.parse_block();
        Watcher {
            kind,
            name,
            old,
            new,
            body,
            line,
        }
    }

    /// Eats what separates two members of a struct or enum body: a comma, a newline (the
    /// lexer's `;`), or a comma followed by a newline. Returns whether there was one.
    fn eat_member_separator(&mut self) -> bool {
        let comma = self.eat(Token::Comma);
        let mut newline = false;
        while self.eat(Token::Semicolon) {
            newline = true;
        }
        comma || newline
    }

    /// Parses `enum Name { A, B(T), C }`: a sum type; each variant is a bare tag or
    /// carries a single payload type in parentheses (`Some(i64)`). Trailing comma allowed;
    /// variants may also be separated by newlines.
    fn parse_enum(&mut self) -> EnumDef {
        let vis = self.parse_visibility();
        self.expect(Token::Enum);
        let name = self.expect_ident();
        self.last_enum_tparams = self.parse_type_params();
        self.expect(Token::LBrace);
        let mut variants = Vec::new();
        while self.peek() != Some(&Token::RBrace) {
            let vname = self.expect_ident();
            // Optional single payload: `Some(i64)`. A bare variant has none.
            let payload = if self.eat(Token::LParen) {
                let ty = self.parse_type();
                self.expect(Token::RParen);
                Some(ty)
            } else {
                None
            };
            variants.push(EnumVariant {
                name: vname,
                payload,
            });
            if !self.eat_member_separator() {
                break;
            }
        }
        self.expect(Token::RBrace);
        EnumDef {
            vis,
            name,
            variants,
        }
    }

    /// Parses `struct Name { field: Type, ... }`: a record type. Trailing comma
    /// allowed, fields may also be separated by newlines; fields reuse the `name: Type`
    /// shape of a parameter.
    fn parse_struct(&mut self) -> StructDef {
        let line = self.cur_line();
        let mut is_const = std::mem::take(&mut self.pending_const);
        let vis = self.parse_visibility();
        is_const |= self.take_const();
        self.expect(Token::Struct);
        let name = self.expect_ident();
        self.last_struct_tparams = self.parse_type_params();
        let mut fields = Vec::new();
        let mut parents: u8 = 0;
        // `struct Circle: Shape, Solid { .. }` (RFC-0031): each parent is a field stored inline and named
        // after its type; the first parent is first, so a child starts with the words of its first parent.
        if self.peek() == Some(&Token::Colon) {
            self.expect(Token::Colon);
            loop {
                let parent = self.expect_ident();
                fields.push(Param { name: parent.clone(), ty: Type::Named(parent) });
                parents = parents.saturating_add(1);
                if self.peek() != Some(&Token::Comma) {
                    break;
                }
                self.expect(Token::Comma);
            }
        }
        self.expect(Token::LBrace);
        while self.peek() != Some(&Token::RBrace) {
            let fname = self.expect_ident();
            self.expect(Token::Colon);
            let ty = self.parse_type();
            fields.push(Param { name: fname, ty });
            if !self.eat_member_separator() {
                break;
            }
        }
        self.expect(Token::RBrace);
        StructDef { vis, name, fields, origin: crate::ast::Origin { line, is_const, parents } }
    }

    /// Parses a single function declaration, including its optional named
    /// return, `requires`/`ensures` contracts and `effects` clause.
    /// Parses `impl TypeName { fn m(self, ..) { .. } .. }`. Each method becomes a
    /// free function named `TypeName_m`, with the `self` receiver typed as the
    /// struct (passed by reference). Method CALLS `p.m(a)` are lowered to
    /// `TypeName_m(p, a)` during struct desugaring, a minimal OOP over the flat
    /// namespace, with no new codegen.
    fn parse_impl(&mut self) -> Vec<Function> {
        self.expect(Token::Impl);
        let ty = self.expect_ident();
        self.expect(Token::LBrace);
        self.skip_semicolons();
        let mut methods = Vec::new();
        while self.peek() != Some(&Token::RBrace) {
            let mut f = self.parse_function();
            // The receiver `self` takes the impl struct's type. A bare `self` is a
            // VALUE receiver (self: Point); `self: *Point` is a POINTER receiver
            // (may mutate). Normalize the pointee to the impl type either way.
            if f.params.first().is_some_and(|r| r.name == "self") {
                f.params[0].ty = match &f.params[0].ty {
                    Type::Ptr(_) => Type::Ptr(Box::new(Type::Named(ty.clone()))),
                    _ => Type::Named(ty.clone()),
                };
            }
            f.name = format!("{ty}_{}", f.name); // mangle into the flat namespace
            methods.push(f);
            self.skip_semicolons();
        }
        self.expect(Token::RBrace);
        methods
    }

    /// `impl<T> Vec<T> { fn m(self: *Vec<T>, x: T) .. }` (RFC-0029): the methods wait for the
    /// struct instances that exist, see `generics.rs`.
    fn parse_generic_impl(&mut self) -> crate::generics::GenericImpl {
        self.expect(Token::Impl);
        let own = self.parse_type_params();
        let base = self.expect_ident();
        let mut header_args = Vec::new();
        if self.eat(Token::Lt) {
            loop {
                header_args.push(self.expect_ident());
                if !self.eat(Token::Comma) {
                    break;
                }
            }
            self.expect_close_angle();
        }
        self.expect(Token::LBrace);
        self.skip_semicolons();
        let mut methods = Vec::new();
        let header = format!("{base}<{}>", header_args.join(","));
        while self.peek() != Some(&Token::RBrace) {
            let mut f = self.parse_function();
            if f.params.first().is_some_and(|r| r.name == "self") {
                f.params[0].ty = match &f.params[0].ty {
                    Type::Ptr(_) => Type::Ptr(Box::new(Type::Named(header.clone()))),
                    _ => Type::Named(header.clone()),
                };
            }
            methods.push(f);
            self.skip_semicolons();
        }
        self.expect(Token::RBrace);
        crate::generics::GenericImpl { base, header_args, tparams: own, methods }
    }

    pub fn parse_function(&mut self) -> Function {
        self.refuse_unsafe_fn();
        let is_unsafe = self.starts_unsafe();
        let scope = self.begin_unsafe_scope(is_unsafe);
        let line = self.cur_line();
        let mut is_const = std::mem::take(&mut self.pending_const) | self.take_const();
        let vis = self.parse_visibility();
        is_const |= self.take_const();
        let is_wrapping = self.eat(Token::Wrapping);
        let is_interrupt = self.eat(Token::Interrupt);
        self.expect(Token::Fn);
        let name = self.expect_ident();
        let mut tparams = self.parse_type_params();
        let sig = self.parse_sig_tail(vis, name);
        // RFC-0029: `where T: Ordered, U: Number` between the signature and the body.
        if !tparams.is_empty() && self.eat(Token::Where) {
            loop {
                let tn = self.expect_ident();
                self.expect(Token::Colon);
                let bound = self.expect_ident();
                if let Some(t) = tparams.iter_mut().find(|t| t.name == tn) {
                    t.bounds.push(bound);
                }
                if !self.eat(Token::Comma) {
                    break;
                }
            }
        }
        self.cur_tuple = match &sig.ret {
            Some(Type::Named(n)) if n.starts_with("__tuple_") => Some(n.clone()),
            _ => None,
        };
        let outer_ret = std::mem::replace(&mut self.cur_ret, sig.ret.clone());
        let body = self.parse_block();
        self.cur_ret = outer_ret;
        self.cur_tuple = None;
        let unsafe_blocks = self.end_unsafe_scope(scope);

        if let Some(Type::Named(n)) = &sig.ret {
            if n.starts_with("__tuple_") {
                self.tuple_rets.insert(sig.name.clone(), n.clone());
            }
        }
        let func = Function {
            vis: sig.vis,
            name: sig.name,
            params: sig.params,
            ret_name: sig.ret_name,
            ret: sig.ret,
            requires: sig.requires,
            ensures: sig.ensures,
            effects: sig.effects,
            declares_effects: sig.declares_effects,
            is_interrupt,
            is_wrapping,
            is_test: false,
            test_name: None,
            is_harness: false,
            is_unsafe,
            unsafe_blocks,
            target_features: Vec::new(),
            attrs: Vec::new(),
            body,
            origin: crate::ast::Origin { line, is_const, parents: 0 },
        };
        if !tparams.is_empty() {
            self.generic_fns.push(crate::generics::GenericFn { func: func.clone(), tparams });
        }
        func
    }

    /// RFC-0029: `<T, U: Ordered>` after the name of a function or struct; empty when absent.
    fn parse_type_params(&mut self) -> Vec<crate::generics::TParam> {
        let mut out = Vec::new();
        if !self.eat(Token::Lt) {
            return out;
        }
        loop {
            let name = self.expect_ident();
            let mut bounds = Vec::new();
            if self.eat(Token::Colon) {
                bounds.push(self.expect_ident());
                while self.eat(Token::Plus) {
                    bounds.push(self.expect_ident());
                }
            }
            out.push(crate::generics::TParam { name, bounds });
            if !self.eat(Token::Comma) {
                break;
            }
        }
        self.expect_close_angle();
        out
    }

    /// Consumes one `>`, splitting a `>>` (as in `Vec<Vec<i64>>`) in two.
    pub(crate) fn expect_close_angle(&mut self) {
        if self.peek() == Some(&Token::Shr) {
            self.tokens[self.pos] = Token::Gt;
            return;
        }
        self.expect(Token::Gt);
    }

    /// Parses everything of a function head AFTER `fn NAME`: the parameter list,
    /// return type, `requires`/`ensures` contracts and `effects` clause, into a
    /// [`Signature`]. Shared by `parse_function` (which then parses a body) and
    /// `parse_signature` (a port method, which has none), so the head is defined once.
    fn parse_sig_tail(&mut self, vis: Visibility, name: String) -> Signature {
        self.expect(Token::LParen);
        let (params, param_refinements) = self.parse_params();
        self.expect(Token::RParen);

        // Return type: `-> Type` or named `-> (name: Type)`. A refined alias there adds its
        // predicate to the postconditions.
        let mut ret_refinement: Vec<Expr> = Vec::new();
        let (ret_name, ret) = if self.eat(Token::Arrow) {
            // `-> ()`: the unit type, written out. The same as no return type at all.
            if self.peek() == Some(&Token::LParen) && self.peek_at(1) == Some(&Token::RParen) {
                self.advance();
                self.advance();
                (None, None)
            } else if self.eat(Token::LParen) {
                let named = matches!(self.peek(), Some(Token::Ident(_)))
                    && self.tokens.get(self.pos + 1) == Some(&Token::Colon);
                if named {
                    let n = self.expect_ident();
                    self.expect(Token::Colon);
                    let t = self.parse_type();
                    ret_refinement = self.take_alias_pred(&n);
                    self.expect(Token::RParen);
                    (Some(n), Some(t))
                } else {
                    // RFC-0027: `-> (T1, T2, ...)` several values. They travel as one struct the
                    // compiler makes (`__tuple_N`, fields `f0`, `f1`, ...), so every later pass
                    // and both back ends see an ordinary struct return.
                    let at = self.pos;
                    let mut tys = vec![self.parse_type()];
                    while self.eat(Token::Comma) {
                        tys.push(self.parse_type());
                    }
                    self.expect(Token::RParen);
                    // RFC-0027 section 4: the calling convention carries at most 8 values.
                    if tys.len() > 8 {
                        self.fail_at(
                            at,
                            format!(
                                "a function returns at most 8 values, and this one declares {}: group some of them in a struct [E2704]",
                                tys.len()
                            ),
                        );
                    }
                    if tys.len() == 1 {
                        (None, tys.pop())
                    } else {
                        let name = self.tuple_struct_for(tys);
                        (None, Some(Type::Named(name)))
                    }
                }
            } else {
                let t = self.parse_type();
                // A refined alias as an unnamed result: the result gets a name of its own, so the
                // predicate can be stated as a postcondition over it.
                if self.alias_pred.is_some() {
                    ret_refinement = self.take_alias_pred(ALIAS_RESULT);
                    (Some(ALIAS_RESULT.to_string()), Some(t))
                } else {
                    (None, Some(t))
                }
            }
        } else {
            (None, None)
        };

        // Implicit `;` may follow the signature line; the contract clauses and
        // the effects clause may each be separated by them.
        self.skip_semicolons();
        let mut requires = if self.eat(Token::Requires) {
            self.parse_prop_block()
        } else {
            vec![]
        };
        // Parameter `where` refinements are preconditions too, fold them in so verification and
        // call-site checking treat them identically to a `requires` clause.
        requires.extend(param_refinements);

        self.skip_semicolons();
        let mut ensures = if self.eat(Token::Ensures) {
            self.parse_prop_block()
        } else {
            vec![]
        };
        ensures.extend(ret_refinement);

        self.skip_semicolons();
        let declares_effects = self.peek() == Some(&Token::Effects);
        let effects = if self.eat(Token::Effects) {
            self.parse_effect_list()
        } else {
            vec![]
        };

        Signature {
            vis,
            name,
            params,
            ret_name,
            ret,
            requires,
            ensures,
            effects,
            declares_effects,
        }
    }

    /// Parses a single port-method signature: `(pub)? fn NAME(params) -> ret
    /// requires.. ensures.. effects..`, with NO body. Reuses `parse_sig_tail`.
    fn parse_signature(&mut self) -> Signature {
        let vis = self.parse_visibility();
        self.expect(Token::Fn);
        let name = self.expect_ident();
        self.parse_sig_tail(vis, name)
    }

    /// Parses `(pub)? port Name { <signatures> }`: a named interface (RFC-0014). The
    /// body is a sequence of bodyless `fn` signatures; implicit `;` between them is
    /// skipped. Providers and `use` resolution are later slices.
    fn parse_port(&mut self) -> PortDef {
        let vis = self.parse_visibility();
        self.advance(); // `port`
        let name = self.expect_ident();
        self.expect(Token::LBrace);
        let mut methods = Vec::new();
        self.skip_semicolons();
        while self.peek() != Some(&Token::RBrace) {
            methods.push(self.parse_signature());
            self.skip_semicolons();
        }
        self.expect(Token::RBrace);
        PortDef { vis, name, methods }
    }

    /// Parses `impl Port for Target { <functions> }`: one target's implementation of an
    /// interface (RFC-0014). The body is ordinary functions (with bodies); `Target` is a
    /// target-profile identifier. Told apart from an inherent `impl Type { .. }` by the `for`.
    /// Matching methods to the interface and resolving `use` happen later; this only parses
    /// the block. (Internally still a `ProviderDef`: the concept is a port and its provider.)
    fn parse_provides(&mut self) -> ProviderDef {
        self.expect(Token::Impl);
        let port = self.expect_ident();
        self.expect(Token::For);
        let target = self.expect_ident();
        self.expect(Token::LBrace);
        let mut methods = Vec::new();
        self.skip_semicolons();
        while self.peek() != Some(&Token::RBrace) {
            methods.push(self.parse_function());
            self.skip_semicolons();
        }
        self.expect(Token::RBrace);
        ProviderDef {
            port,
            target,
            methods,
        }
    }

    /// Parses `use Port`: a dependency on a port's interface (RFC-0014). Resolution
    /// to the active target's provider is a later slice; this parses the directive.
    fn parse_use(&mut self) -> UseDecl {
        self.expect(Token::Use);
        let port = self.expect_ident();
        UseDecl { port }
    }

    /// Parses a `{ ... }` block: a sequence of statements plus an optional tail
    /// expression (the block's value). See the design note on `ast::Block`: the
    /// last bare expression before `}` is the tail, despite the implicit `;`.
    /// Parses `test "name" { .. }` into a niladic function marked `is_test`, keeping the
    /// readable name for the runner. `idx` makes the generated symbol unique across a file.
    fn parse_test(&mut self, idx: usize) -> Function {
        let is_unsafe = self.starts_unsafe();
        let scope = self.begin_unsafe_scope(is_unsafe);
        self.expect(Token::Test);
        let name_pos = self.pos;
        let name = match self.advance() {
            Token::Str(s) => s,
            other => self.fail_at(
                name_pos,
                format!("expected a test name string after `test`, got {other}"),
            ),
        };
        let body = self.parse_block();
        let unsafe_blocks = self.end_unsafe_scope(scope);
        Function {
            name: format!("__test_{idx}"),
            is_test: true,
            test_name: Some(name),
            is_unsafe,
            unsafe_blocks,
            body,
            ..Default::default()
        }
    }

    fn parse_block(&mut self) -> Block {
        self.expect(Token::LBrace);
        self.skip_semicolons();
        let mut stmts = Vec::new();
        let mut stmt_lines = Vec::new();
        let mut tail = None;

        while self.peek() != Some(&Token::RBrace) {
            // The line this statement starts on, stamped after it is pushed (an iteration parses at
            // most one statement, or the tail expression, which is not stamped).
            let stmt_line = self.cur_line();
            // RFC-0022: `savepoint`, `rollback` and `after commit`, inside a transaction body only.
            if let Some(s) = self.parse_tx_stmt() {
                stmts.push(s);
                self.skip_semicolons();
                while stmt_lines.len() < stmts.len() {
                    stmt_lines.push(stmt_line);
                }
                continue;
            }
            match self.peek() {
                Some(Token::Let) => {
                    stmts.push(self.parse_let());
                    stmts.append(&mut self.pending_stmts);
                    self.skip_semicolons();
                }
                Some(Token::Return) => {
                    stmts.push(self.parse_return());
                    self.skip_semicolons();
                }
                // `for update CALL` is a row lock (RFC-0022), an expression: the default arm reads it.
                Some(Token::For | Token::While) if !self.at_for_update() => {
                    // `while` is a synonym for the conditional `for`; bare `for {}` loops forever.
                    self.advance();
                    // Three-part form `for let mut i = 0; i < n; i++ { body }`: the shape every
                    // C-family writer reaches for. Sugar for what this parser already builds for
                    // the counting form (init before the loop, step at the end of the body) so
                    // it is the same loop by the time anything else sees it, bounds checker
                    // included.
                    if self.peek() == Some(&Token::Let) {
                        let init = self.parse_let();
                        self.expect(Token::Semicolon);
                        let saved = self.no_struct_lit;
                        self.no_struct_lit = true;
                        let cond = self.parse_expr();
                        self.no_struct_lit = saved;
                        self.expect(Token::Semicolon);
                        // The step: `i++` or any assignment, so `i = i + 2` reads the same way.
                        let step = if matches!(self.peek(), Some(Token::Ident(_)))
                            && self.tokens.get(self.pos + 1) == Some(&Token::PlusPlus)
                        {
                            let var = self.expect_ident();
                            self.advance();
                            assign_inc(&var)
                        } else {
                            // Any assignment, so `i = i + 2` reads the same way.
                            let target = self.parse_expr();
                            self.expect(Token::Eq);
                            let value = self.parse_expr();
                            Stmt::Assign { target, value }
                        };
                        let mut body = self.parse_block();
                        sink_tail(&mut body); // the step runs AFTER the body, not before
                        let for_line = stmt_line;
                        step_before_continues(&mut body, &step); // ...and before every `continue`
                        body.push_stmt(step, for_line);
                        stmts.push(init);
                        stmts.push(Stmt::For {
                            cond: Some(cond),
                            body,
                            invariant: Vec::new(),
                            is_range_for: false,
                        });
                        self.skip_semicolons();
                        continue;
                    }
                    // Counting form `for i in a..b { body }`: declare `i = a`, loop
                    // while `i < b`, auto-increment. Desugar to a `let mut i` plus a
                    // `for i < b` whose body ends with `i = i + 1`.
                    if matches!(self.peek(), Some(Token::Ident(_)))
                        && self.tokens.get(self.pos + 1) == Some(&Token::In)
                    {
                        let var = self.expect_ident();
                        self.expect(Token::In);
                        // The range start / collection: a following `{` is the loop body,
                        // not a struct literal.
                        let saved = self.no_struct_lit;
                        self.no_struct_lit = true;
                        let first = self.parse_expr();
                        if self.eat(Token::DotDot) {
                            // Counting form `for i in a..b`: i = a; while i < b; i += 1.
                            // The end needs the same restriction as the start: in `for i in
                            // 0..n { ... }` the `{` opens the loop body, so a bare `n` must not
                            // read as the name of a struct literal whose fields are the body.
                            // Every existing test bound the range with a LITERAL, which cannot
                            // start a struct literal, so the gap was invisible until a variable
                            // reached it, and a variable is the only bound anyone really uses.
                            //
                            // The flag is ALREADY suppressed here (set before the start was
                            // parsed) and is restored once, below, from the OUTER `saved`. An
                            // inner `let saved` here shadowed it, captured `true`, and restored
                            // `true`: leaving struct literals suppressed for the rest of the
                            // file.
                            let end = self.parse_expr();
                            self.no_struct_lit = saved;
                            let mut body = self.parse_block();
                            let for_line = stmt_line;
                            stmts.push(Stmt::Let {
                                mutable: true,
                                name: var.clone(),
                                ty: None,
                                value: first,
                                array_len: None,
                                refinement: Vec::new(),
                            });
                            sink_tail(&mut body); // increment must run AFTER the body, not before
                            // ...and before every `continue`, which jumps past the end of the
                            // body: without this the iteration that continues never advances `i`
                            // and the loop spins for ever.
                            let inc = assign_inc(&var);
                            step_before_continues(&mut body, &inc);
                            body.push_stmt(inc, for_line);
                            // The bound goes into the loop CONDITION, which is re-read every
                            // turn. That is wrong for a counting form: `for i in 0..limit()`
                            // called `limit()` four times to run three turns, and a body that
                            // raised its own bound never finished: compiling in silence, and
                            // walking off the end of a buffer while it spun. Unless the bound
                            // is stable, it is evaluated ONCE into a local.
                            let end = if end_is_stable(&end, &body) {
                                end
                            } else {
                                let name = format!("__end{}", self.pos);
                                stmts.push(Stmt::Let {
                                    mutable: false,
                                    name: name.clone(),
                                    ty: None,
                                    value: end,
                                    array_len: None,
                                    refinement: Vec::new(),
                                });
                                Expr::Var(name)
                            };
                            stmts.push(Stmt::For {
                                cond: Some(Expr::Binary(
                                    BinOp::Lt,
                                    Box::new(Expr::Var(var)),
                                    Box::new(end),
                                )),
                                invariant: Vec::new(),
                                body,
                                is_range_for: true,
                            });
                        } else {
                            // Foreach `for x in coll { body }`: iterate a slice/array's elements.
                            // `x` is bound to `coll[i]` each turn; `i` is a hidden counter,
                            // named by token position so nested loops never collide.
                            let idx = format!("__fe{}", self.pos);
                            self.no_struct_lit = saved;
                            let mut body = self.parse_block();
                            let for_line = stmt_line;
                            body.insert_stmt(
                                0,
                                Stmt::Let {
                                    mutable: false,
                                    name: var,
                                    ty: None,
                                    value: Expr::Index(
                                        Box::new(first.clone()),
                                        Box::new(Expr::Var(idx.clone())),
                                    ),
                                    array_len: None,
                                    refinement: Vec::new(),
                                },
                                for_line,
                            );
                            sink_tail(&mut body);
                            // ...and before every `continue`, which jumps past the end of the
                            // body: without this the iteration that continues never advances
                            // __feN and the loop spins for ever.
                            let idx_inc = assign_inc(&idx);
                            step_before_continues(&mut body, &idx_inc);
                            body.push_stmt(idx_inc, for_line);
                            stmts.push(Stmt::Let {
                                mutable: true,
                                name: idx.clone(),
                                ty: None,
                                value: Expr::Int(0),
                                array_len: None,
                                refinement: Vec::new(),
                            });
                            stmts.push(Stmt::For {
                                cond: Some(Expr::Binary(
                                    BinOp::Lt,
                                    Box::new(Expr::Var(idx)),
                                    Box::new(Expr::Field(Box::new(first), "len".to_string())),
                                )),
                                invariant: Vec::new(),
                                body,
                                is_range_for: false,
                            });
                        }
                        self.skip_semicolons();
                    } else {
                        // No condition when the body (`{`) or an `invariant` clause follows `for`
                        // directly, an infinite loop, optionally carrying an invariant.
                        let cond = if matches!(self.peek(), Some(Token::LBrace | Token::Invariant))
                        {
                            None
                        } else {
                            let saved = self.no_struct_lit;
                            self.no_struct_lit = true;
                            let c = self.parse_expr();
                            self.no_struct_lit = saved;
                            Some(c)
                        };
                        // Optional `invariant { p1; p2 }` before the loop body, what the
                        // prover assumes holds before and after every iteration.
                        let invariant = if self.eat(Token::Invariant) {
                            self.parse_prop_block()
                        } else {
                            Vec::new()
                        };
                        let body = self.parse_block();
                        stmts.push(Stmt::For {
                            cond,
                            invariant,
                            body,
                            is_range_for: false,
                        });
                        self.skip_semicolons();
                    }
                }
                Some(Token::Break) => {
                    self.advance();
                    stmts.push(Stmt::Break);
                    self.skip_semicolons();
                }
                Some(Token::Continue) => {
                    self.advance();
                    stmts.push(Stmt::Continue);
                    self.skip_semicolons();
                }
                // `lock (name) { ... }`: acquire a futex mutex at `name`, run the body as a
                // lexical critical section, release the mutex on any exit path. `lock` is a
                // contextual keyword: it only has this meaning when followed by `(` then an
                // identifier then `)` then `{` at statement position (the full pattern
                // `lock (IDENT) { ... }`), so `lock(x)` always parses as a call.
                // Note: we use `if name == "lock"` in a guard because tokens stores
                // `Ident(String)` and Rust doesn't allow matching a `String` against
                // a `&str` in patterns.
                Some(Token::Ident(name)) if name == "lock" && looks_like_lock_stmt(&self.tokens, self.pos) => {
                    self.advance(); // `lock`
                    self.expect(Token::LParen);
                    let name = self.expect_ident();
                    self.expect(Token::RParen);
                    let body = self.parse_block();
                    stmts.push(Stmt::Lock { name, body });
                    self.skip_semicolons();
                }
                // `arena NAME { .. }`: a named lexical arena (RFC-0013 step 2). Contextual like
                // `lock`: it is a statement only in `arena IDENT {` position, so `arena(x)` stays a call.
                Some(Token::Ident(name)) if name == "arena" && looks_like_arena_stmt(&self.tokens, self.pos) => {
                    self.advance(); // `arena`
                    let name = self.expect_ident();
                    self.open_arenas.push(name.clone());
                    let body = self.parse_block();
                    self.open_arenas.pop();
                    stmts.push(Stmt::Arena { name, body });
                    self.skip_semicolons();
                }
                // RFC-0025 section 6: `unsafe { .. }` marks the lines where a file declared `unsafe`
                // uses raw operations, and it is a scope of its own in every position: a name it
                // binds ends with it. This is the statement form, the block that starts a
                // statement; where a value is expected it is `parse_unsafe_value`. A block that
                // binds a name is lowered as the value form is, so its names stay inside it; one
                // that binds none has nothing to keep inside, and its statements are spliced into
                // the enclosing block. Either way a tail at the end of the enclosing block stays
                // that block's value.
                Some(Token::Ident(w)) if w == "unsafe" && self.peek_at(1) == Some(&Token::LBrace) => {
                    self.advance(); // `unsafe`
                    let inner = self.parse_unsafe_block(self.pos - 1);
                    self.skip_semicolons();
                    if binds_a_name(&inner) {
                        let has_tail = inner.tail.is_some();
                        let e = unsafe_scope(inner);
                        if has_tail && self.peek() == Some(&Token::RBrace) {
                            stmt_lines.push(stmt_line);
                            tail = Some(Box::new(e));
                        } else {
                            stmts.push(Stmt::Expr(e));
                            stmt_lines.push(stmt_line);
                        }
                        continue;
                    }
                    let Block { stmts: inner_stmts, tail: inner_tail, stmt_lines: inner_lines } = inner;
                    let n = inner_stmts.len();
                    for (k, s) in inner_stmts.into_iter().enumerate() {
                        stmt_lines.push(inner_lines.get(k).copied().unwrap_or(stmt_line));
                        stmts.push(s);
                    }
                    if let Some(t) = inner_tail {
                        stmt_lines.push(inner_lines.get(n).copied().unwrap_or(stmt_line));
                        if self.peek() == Some(&Token::RBrace) {
                            tail = Some(t);
                        } else {
                            stmts.push(Stmt::Expr(*t));
                        }
                    }
                    continue;
                }
                Some(Token::Spawn) => {
                    // `spawn f(args)`: run the call on a new thread. The inner expression is
                    // parsed as an ordinary expression, but it must be a call, nothing else
                    // is meaningful to run on a thread.
                    // `spawn { block }` (RFC-0010): the block is a lambda without parameters,
                    // called where it is written, so the lambda pass lifts it to a function whose
                    // parameters are the captures and the spawn becomes `spawn spawn_blk_N(caps)`:
                    // every later pass sees the call form.
                    let line = self.cur_line();
                    self.advance();
                    let call = if self.peek() == Some(&Token::LBrace) {
                        // The block runs on another thread, as a function of its own: no arena
                        // of this one is open in it.
                        let arenas = std::mem::take(&mut self.open_arenas);
                        let body = self.parse_block();
                        self.open_arenas = arenas;
                        self.lambdas.push(crate::lambda::LambdaDef {
                            params: Vec::new(),
                            ret: None,
                            body,
                            expr_body: false,
                            line,
                            spawned: true,
                        });
                        let n = self.lambdas.len() - 1;
                        let marker =
                            Expr::Call(Box::new(Expr::Var(format!("{}{n}", crate::lambda::LAMBDA_PREFIX))), Vec::new());
                        Expr::Call(Box::new(marker), Vec::new())
                    } else {
                        self.parse_expr()
                    };
                    stmts.push(Stmt::Spawn(call));
                    self.skip_semicolons();
                }
                Some(Token::Par) => {
                    // `par a() ~~ b() ~~ c()`: the peers, separated by the flat `~~` delimiter,
                    // run concurrently and join before the next statement. `~~` is not an
                    // expression operator, so `parse_expr` stops at it and we collect a flat list
                    // (no associativity, no left-before-right). Each peer must be a call.
                    self.advance();
                    let mut peers = vec![self.parse_expr()];
                    while self.eat(Token::TildeTilde) {
                        peers.push(self.parse_expr());
                    }
                    stmts.push(Stmt::Par(peers));
                    self.skip_semicolons();
                }
                // `()` alone, the unit value (RFC-0001 §3.5): it carries nothing, so as a statement
                // or as the last line of a block it adds nothing to the block.
                Some(Token::LParen) if self.unit_ends_here() => {
                    self.advance();
                    self.advance();
                    self.skip_semicolons();
                }
                _ => {
                    let e = self.parse_statement_expr();
                    if self.peek() == Some(&Token::Comma) {
                        // RFC-0027: `q, r = f()` assigns each value a function returns to a place
                        // that already exists. The call is bound once to a hidden name and each
                        // place takes its own field, as `let q, r = f()` binds them; `_` skips one.
                        let mut targets = vec![e];
                        while self.eat(Token::Comma) {
                            targets.push(self.parse_expr());
                        }
                        self.expect(Token::Eq);
                        let call = self.parse_expr();
                        self.tuple_counter += 1;
                        let hidden = format!("__mr_{}", self.tuple_counter);
                        stmts.push(Stmt::Let {
                            mutable: false,
                            name: hidden.clone(),
                            ty: None,
                            value: call,
                            array_len: None,
                            refinement: Vec::new(),
                        });
                        for (i, target) in targets.into_iter().enumerate() {
                            if matches!(&target, Expr::Var(n) if n == "_") {
                                continue;
                            }
                            stmts.push(Stmt::Assign {
                                target,
                                value: Expr::Field(Box::new(Expr::Var(hidden.clone())), format!("f{i}")),
                            });
                        }
                        self.skip_semicolons();
                    } else if self.eat(Token::Eq) {
                        // Assignment: `target = value`.
                        let value = self.parse_expr();
                        stmts.push(Stmt::Assign { target: e, value });
                        self.skip_semicolons();
                    } else {
                        self.skip_semicolons();
                        if self.peek() == Some(&Token::RBrace) {
                            // Last bare expression = the block's tail value.
                            stmt_lines.push(stmt_line);
                            tail = Some(Box::new(e));
                        } else {
                            stmts.push(Stmt::Expr(e));
                        }
                    }
                }
            }
            // An iteration parses at most one statement; attribute it to the line it began on.
            while stmt_lines.len() < stmts.len() {
                stmt_lines.push(stmt_line);
            }
        }

        self.expect(Token::RBrace);
        Block {
            stmts,
            tail,
            stmt_lines,
        }
    }

    fn parse_let(&mut self) -> Stmt {
        self.expect(Token::Let);
        let mutable = self.eat(Token::Ident("mut".to_string()));
        let name = self.expect_ident();
        // RFC-0028: `let p: *T, at = heap_alloc_ret_addr(n)`, the first target typed by its
        // destination. Only a pointer type is looked for here, so a plain `let x: T = ..` is untouched.
        let mut first_ty: Option<Type> = None;
        if self.peek() == Some(&Token::Colon) && self.peek_at(1) == Some(&Token::Star) {
            let back = self.pos;
            self.advance();
            let t = self.parse_type();
            if self.peek() == Some(&Token::Comma) {
                first_ty = Some(t);
            } else {
                self.pos = back;
            }
        }
        // RFC-0027: `let q, r = f()` binds each value a function returns. The call is bound once
        // to a hidden name and each name reads its own field; `_` skips a value.
        if self.peek() == Some(&Token::Comma) {
            let mut names = vec![name];
            while self.eat(Token::Comma) {
                names.push(self.expect_ident());
            }
            self.expect(Token::Eq);
            let call_at = self.pos;
            let call = self.parse_expr();
            if let Expr::Call(c, _) = &call
                && let Expr::Var(f) = c.as_ref()
            {
                self.let_arities.push((f.clone(), names.len(), call_at));
            }
            self.tuple_counter += 1;
            let hidden = format!("__mr_{}", self.tuple_counter);
            let allocates = matches!(&call, Expr::Call(c, _) if matches!(c.as_ref(), Expr::Var(f) if f == "heap_alloc_ret_addr"));
            // The value types are known when the callee was declared earlier: each name then takes
            // its own, so a slice result is a slice and not a word. `heap_alloc_ret_addr` always
            // hands back the bytes and their address, a `Pointer` (RFC-0028 section 7).
            let tuple_fields: Option<Vec<Type>> = match &call {
                Expr::Call(c, _) => match c.as_ref() {
                    Expr::Var(f) => self.tuple_rets.get(f).and_then(|t| {
                        self.structs.iter().find(|s| &s.name == t).map(|s| s.fields.iter().map(|x| x.ty.clone()).collect())
                    }),
                    _ => None,
                },
                _ => None,
            };
            let tuple_fields = match tuple_fields {
                None if allocates => Some(vec![
                    Type::View(Box::new(Type::Named("u8".to_string())), None),
                    Type::Named(crate::ast::POINTER_TYPE.to_string()),
                ]),
                other => other,
            };
            for (i, n) in names.iter().enumerate() {
                if n == "_" {
                    continue;
                }
                let read = Expr::Field(Box::new(Expr::Var(hidden.clone())), format!("f{i}"));
                // The typed destination: the bytes `heap_alloc_ret_addr` hands back become the
                // pointer the first target declares.
                let (ty, value) = match (&first_ty, i) {
                    (Some(t), 0) if allocates => (Some(t.clone()), Expr::Cast(Box::new(read), t.clone())),
                    (Some(t), 0) => (Some(t.clone()), read),
                    _ => (tuple_fields.as_ref().and_then(|v| v.get(i).cloned()), read),
                };
                self.pending_stmts.push(Stmt::Let {
                    mutable,
                    name: n.clone(),
                    ty,
                    value,
                    array_len: None,
                    refinement: Vec::new(),
                });
            }
            return Stmt::Let {
                mutable: false,
                name: hidden,
                ty: None,
                value: call,
                array_len: None,
                refinement: Vec::new(),
            };
        }
        // `let a ~~ b ~~ c = par f() ~~ g() ~~ h()`: the positional parallel binding. The `~~`
        // after the first name is the tell; collect the names, then the `par` peers (also `~~`
        // separated). Each name binds its peer's result by source position after the join.
        if self.peek() == Some(&Token::TildeTilde) {
            let mut names = vec![name];
            while self.eat(Token::TildeTilde) {
                names.push(self.expect_ident());
            }
            self.expect(Token::Eq);
            self.expect(Token::Par);
            let mut peers = vec![self.parse_expr()];
            while self.eat(Token::TildeTilde) {
                peers.push(self.parse_expr());
            }
            return Stmt::ParLet {
                mutable,
                names,
                peers,
            };
        }
        // `let name[N]`: a fixed-size stack array of N words (N a literal).
        let array_len = if self.eat(Token::LBracket) {
            let n_pos = self.pos;
            let n = match self.advance() {
                Token::Int(n) => n,
                other => self.fail_at(n_pos, format!("array size must be an integer literal, got {other}")),
            };
            self.expect(Token::RBracket);
            Some(n)
        } else {
            None
        };
        let ty = if self.eat(Token::Colon) {
            Some(self.parse_type())
        } else {
            None
        };
        // A refined alias (`let p: Percent = ..`) refines the binding with its predicate.
        let alias_refinement = self.take_alias_pred(&name);
        // An array names its element type: `let w: i64[N]`. The untyped `let w[N]` leaves the
        // element to a default nobody wrote, so it is refused, and the message writes the form.
        if let (Some(n), None) = (array_len, &ty) {
            let prefix = if mutable { "mut " } else { "" };
            let contents = if self.peek() == Some(&Token::Eq) { " = {..}" } else { "" };
            let msg = format!(
                "an array is declared with its element type: write `let {prefix}{name}: i64[{n}]{contents}`"
            );
            self.fail_at(self.pos, msg);
        }
        // `let s = par(op) f() ~~ g() ~~ h()`: the parallel reduce. The peers run concurrently and
        // fold with `op` into `s`. Recognized before the general value parse because `par` is a
        // statement keyword, not an expression.
        if self.peek() == Some(&Token::Eq) && self.tokens.get(self.pos + 1) == Some(&Token::Par) {
            self.expect(Token::Eq);
            self.expect(Token::Par);
            self.expect(Token::LParen);
            let op_pos = self.pos;
            let op = match self.advance() {
                Token::Plus => BinOp::Add,
                Token::Star => BinOp::Mul,
                Token::Amp => BinOp::BitAnd,
                Token::Pipe => BinOp::BitOr,
                Token::Caret => BinOp::BitXor,
                // Parsed so the checker can reject it with a clear message; not in the monoid set.
                Token::Minus => BinOp::Sub,
                Token::Slash => BinOp::Div,
                other => self.fail_at(op_pos, format!("`par(op)` reducer must be an operator, got {other}")),
            };
            self.expect(Token::RParen);
            let mut peers = vec![self.parse_expr()];
            while self.eat(Token::TildeTilde) {
                peers.push(self.parse_expr());
            }
            return Stmt::ParReduce {
                mutable,
                name,
                op,
                peers,
            };
        }
        // `let r = graph { node a = e1  node b = e2  yield e3 }`: the dependency-graph block. Only
        // valid as a `let` initializer for now. `node` and `yield` are CONTEXTUAL keywords (plain
        // identifiers, recognized only here), so `node` stays a free identifier elsewhere.
        if self.peek() == Some(&Token::Eq) && self.tokens.get(self.pos + 1) == Some(&Token::Graph) {
            self.expect(Token::Eq);
            self.expect(Token::Graph);
            self.expect(Token::LBrace);
            let is_kw = |t: Option<&Token>, kw: &str| matches!(t, Some(Token::Ident(s)) if s == kw);
            let mut nodes = Vec::new();
            loop {
                self.skip_semicolons();
                if is_kw(self.peek(), "node") {
                    self.advance();
                    let nn = self.expect_ident();
                    self.expect(Token::Eq);
                    let e = self.parse_expr();
                    nodes.push((nn, e));
                } else if is_kw(self.peek(), "yield") {
                    self.advance();
                    let y = self.parse_expr();
                    self.skip_semicolons();
                    self.expect(Token::RBrace);
                    return Stmt::GraphLet {
                        mutable,
                        name,
                        nodes,
                        yield_expr: y,
                    };
                } else {
                    let got = match self.peek() {
                        Some(t) => t.describe(),
                        None => "end of input".to_string(),
                    };
                    self.fail_at(
                        self.pos,
                        format!("graph block: expected `node NAME = ..` or `yield ..`, got {got}"),
                    );
                }
            }
        }
        // `let y: T where P = value` refines the binding: `P` is a predicate the value has to
        // prove, and only then is it carried as a fact about `y`. A chain of `&&` contributes each
        // conjunct separately (a bare comparison, which is what the prover knows how to use).
        // It is consumed HERE, between the type and the `=`, which is where it is written: that
        // way the rest of parse_let still sees an `=` right in front of the value.
        let mut refinement = alias_refinement;
        if self.eat(Token::Where) {
            split_conjuncts(self.parse_expr(), &mut refinement);
        }
        // `let s: string = "..."`: `string` IS a type: a view of bytes whose length the
        // compiler counted when it emitted the literal, so it indexes with the same bounds check
        // as any other view and never has to be walked until a NUL turns up. Lowered here to
        // exactly that view, which is where all the checking already lives.
        let mut string_chars: Option<Vec<char>> = None;
        let ty = match (&ty, self.peek()) {
            (Some(Type::Named(n)), Some(Token::Eq)) if n == "string" => {
                if let Some(Token::Str(text)) = self.tokens.get(self.pos + 1) {
                    // A `string` is CHARACTERS, not bytes: the compiler reads the source as UTF-8,
                    // so it can count them exactly and hand over the code points themselves. That
                    // keeps `s.len` and `s[i]` talking about the same thing: with bytes, `.len`
                    // of "año" would be 4 while it plainly has 3 characters, and the obvious loop
                    // `for i in 0..s.len { s[i] }` would read half of the ñ.
                    let chars: Vec<char> = text.chars().collect();
                    let len = chars.len().to_string();
                    string_chars = Some(chars);
                    Some(Type::View(
                        Box::new(Type::Named("u32".to_string())),
                        Some(len),
                    ))
                } else {
                    ty
                }
            }
            _ => ty,
        };
        // `let x = value`, or `let mut x` / `let a[N]` with no initializer (0),
        // the C-style "declare now, assign later" that AI writers reach for.
        // The literal becomes its code points, so the existing brace-initializer path reserves
        // the storage and writes them: one mechanism, not a second one for text.
        if let Some(chars) = string_chars {
            self.expect(Token::Eq);
            let Token::Str(text) = self.advance() else {
                unreachable!("peeked above")
            };
            // The characters are what `s` holds; the original bytes stay reachable through
            // `s.utf8` (see `utf8.rs`), which is the only way to get them and says so at the
            // call site.
            // The value stays the LITERAL; the type says it is a view of code points. The codegen
            // interns those in `.rodata`: constant data emitted once, not rebuilt on every call
            // of the function it sits in.
            let _ = chars;
            return Stmt::Let {
                mutable,
                name,
                ty,
                value: Expr::Str(text),
                array_len,
                refinement,
            };
        }
        let value = if self.eat(Token::Eq) {
            // `let buf: T[n] = {a, b, c}`: a view declared WITH its contents. Braces rather than
            // brackets, which already mean an array literal for `let a[N] = [..]`, and read here
            // without ambiguity because only a view-typed binding accepts them in this position.
            // Brackets are the untyped array literal: a typed view that gets them would be
            // silently zeroed, so they are refused, and the message writes braces.
            if matches!(ty, Some(Type::View(..))) && self.peek() == Some(&Token::LBracket) {
                self.fail_at(
                    self.pos,
                    format!("a typed array takes its contents in braces: write `let {name}: .. = {{..}}`"),
                );
            }
            if matches!(ty, Some(Type::View(..))) && self.peek() == Some(&Token::LBrace) {
                // A table runs over lines: a newline is a statement end to the lexer, so the
                // separators are skipped here, inside the braces, where no statement can start.
                // `{..} ++ {..}` joins the parts of one table (RFC-0001 §4.16).
                let mut items = Vec::new();
                loop {
                    self.expect(Token::LBrace);
                    self.skip_semicolons();
                    while self.peek() != Some(&Token::RBrace) {
                        items.push(self.parse_expr());
                        self.skip_semicolons();
                        if !self.eat(Token::Comma) {
                            break;
                        }
                        self.skip_semicolons();
                    }
                    self.skip_semicolons();
                    self.expect(Token::RBrace);
                    if !self.eat(Token::PlusPlus) {
                        break;
                    }
                    self.skip_semicolons();
                }
                Expr::List(items)
            } else {
                self.parse_expr()
            }
        } else if let Some(Type::Ptr(inner)) = &ty {
            // RFC-0026 section 8: a pointer to a struct declared without a value holds a zeroed
            // heap allocation of it; `uninit_ptr.rs` decides (section 9) and writes it.
            match inner.as_ref() {
                Type::Named(n) if (n.chars().next().is_some_and(|c| c.is_uppercase()) || crate::uninit_ptr::scalar_size(n).is_some()) && !n.contains('<') => {
                    Expr::Call(
                        Box::new(Expr::Var("__uninit_ptr".to_string())),
                        vec![Arg { name: None, value: Expr::Var(n.clone()) }],
                    )
                }
                _ => Expr::Int(0),
            }
        } else {
            Expr::Int(0)
        };
        // `let w: i64[N]` is the array of N words that `let w[N]` was: the element is i64, so the
        // declaration takes the same route (the frame, or `.data` for a table) as the untyped
        // form did, and every pass downstream keeps reading `array_len`.
        let (ty, array_len) = match (ty, array_len) {
            (Some(Type::View(elem, Some(len))), None)
                if matches!(elem.as_ref(), Type::Named(n) if n == "i64") && len.parse::<i64>().is_ok() =>
            {
                (None, len.parse::<i64>().ok())
            }
            other => other,
        };
        // `let b = s.utf8` gets its byte length in `utf8.rs`, where `s` is resolved.
        Stmt::Let {
            mutable,
            name,
            ty,
            value,
            array_len,
            refinement,
        }
    }

    fn parse_return(&mut self) -> Stmt {
        self.expect(Token::Return);
        // A `return` with no value is followed by `;` or `}`; `return ()` returns the unit value,
        // which is the same nothing.
        if matches!(self.peek(), Some(Token::Semicolon | Token::RBrace)) {
            Stmt::Return(None)
        } else if self.peek() == Some(&Token::LParen) && self.unit_ends_here() {
            self.advance();
            self.advance();
            Stmt::Return(None)
        } else {
            let first = self.parse_expr();
            if self.peek() != Some(&Token::Comma) {
                return Stmt::Return(Some(first));
            }
            // RFC-0027: `return a, b` builds the struct that carries the values.
            let at = self.pos;
            let mut vals = vec![first];
            while self.eat(Token::Comma) {
                vals.push(self.parse_expr());
            }
            let Some(name) = self.cur_tuple.clone() else {
                self.fail_at(
                    at,
                    "`return a, b` in a function that does not declare several results: write `-> (T1, T2)` on the signature [E2701]".to_string(),
                );
            };
            let want = self.structs.iter().find(|d| d.name == name).map_or(0, |d| d.fields.len());
            if want != vals.len() {
                self.fail_at(
                    at,
                    format!("this function returns {want} values and the `return` gives {} [E2702]", vals.len()),
                );
            }
            let fields = vals
                .into_iter()
                .enumerate()
                .map(|(i, v)| (format!("f{i}"), Box::new(v)))
                .collect();
            Stmt::Return(Some(Expr::StructLit(name, fields)))
        }
    }

    /// The struct that carries `tys` as one result, made once per distinct list of types.
    fn tuple_struct_for(&mut self, tys: Vec<Type>) -> String {
        let key: String = format!("{tys:?}")
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
            .collect();
        if let Some(d) = self.structs.iter().find(|d| d.name.starts_with("__tuple_") && d.name.ends_with(&key)) {
            return d.name.clone();
        }
        self.tuple_counter += 1;
        let name = format!("__tuple_{}_{key}", self.tuple_counter);
        self.structs.push(StructDef {
            vis: Visibility::Priv,
            origin: crate::ast::Origin::default(),
            name: name.clone(),
            fields: tys
                .into_iter()
                .enumerate()
                .map(|(i, ty)| Param { name: format!("f{i}"), ty })
                .collect(),
        });
        name
    }

    /// Parses a `{ <prop>+ }` block of contract propositions, each an
    /// expression separated by implicit `;` (end of line) or newlines.
    fn parse_prop_block(&mut self) -> Vec<Expr> {
        self.expect(Token::LBrace);
        self.skip_semicolons();
        let mut props = Vec::new();
        while self.peek() != Some(&Token::RBrace) {
            props.push(self.parse_proposition());
            self.skip_semicolons();
        }
        self.expect(Token::RBrace);
        props
    }

    /// One proposition of a contract: an expression, or a quantifier (RFC-0001 §4.5)
    /// `forall(i in lo..hi): P` / `exists(i in lo..hi): P`. `forall` and `exists` are words of a
    /// contract only where `(NAME in` follows them, so a function called `exists` is still a call.
    /// The quantifier travels as a call of `crate::quantifiers::FORALL`/`EXISTS` with the binder,
    /// the bounds and the body, which `quantifiers::lower` expands.
    fn parse_proposition(&mut self) -> Expr {
        let quant = match self.peek() {
            Some(Token::Ident(w)) if w == "forall" => crate::quantifiers::FORALL,
            Some(Token::Ident(w)) if w == "exists" => crate::quantifiers::EXISTS,
            _ => return self.parse_expr(),
        };
        if self.peek_at(1) != Some(&Token::LParen)
            || !matches!(self.peek_at(2), Some(Token::Ident(_)))
            || self.peek_at(3) != Some(&Token::In)
        {
            return self.parse_expr();
        }
        self.advance();
        self.expect(Token::LParen);
        let binder = self.expect_ident();
        self.expect(Token::In);
        let lo = self.parse_expr();
        self.expect(Token::DotDot);
        let hi = self.parse_expr();
        self.expect(Token::RParen);
        self.expect(Token::Colon);
        let body = self.parse_expr();
        let arg = |value| Arg { name: None, value };
        Expr::Call(
            Box::new(Expr::Var(quant.to_string())),
            vec![arg(Expr::Var(binder)), arg(lo), arg(hi), arg(body)],
        )
    }

    /// Parses an `effects [A, B]` list (the effect names).
    fn parse_effect_list(&mut self) -> Vec<String> {
        self.expect(Token::LBracket);
        let mut effects = Vec::new();
        while self.peek() != Some(&Token::RBracket) {
            let mut name = self.expect_ident();
            // RFC-0011 step 6: `Class(resource)` names the resource the effect acts on.
            if self.eat(Token::LParen) {
                let mut resource = self.expect_ident();
                // `Db(users:ro)`: the read-only mode of the resource.
                if self.eat(Token::Colon) {
                    let mode = self.expect_ident();
                    resource = format!("{resource}:{mode}");
                }
                self.expect(Token::RParen);
                name = format!("{name}({resource})");
            }
            effects.push(name);
            if !self.eat(Token::Comma) {
                break;
            }
        }
        self.expect(Token::RBracket);
        effects
    }

    fn skip_semicolons(&mut self) {
        while self.eat(Token::Semicolon) {}
    }

    /// At a `(`: is it the unit value `()` standing alone, closed by the end of its statement or of
    /// its block?
    fn unit_ends_here(&self) -> bool {
        self.peek_at(1) == Some(&Token::RParen)
            && matches!(self.peek_at(2), None | Some(Token::Semicolon | Token::RBrace))
    }

    /// Parses a comma-separated parameter list, up to (but not consuming) the
    /// closing `)`. Allows a trailing comma (gofmt style).
    /// Parses the parameter list, returning the params and any refinement predicates written as
    /// `where` clauses on them. A `where` on a parameter (`i: i64 where 0 <= i && i < n`) is a
    /// precondition attached to the value; each is desugared into the function's `requires` so
    /// the prover uses it exactly like a hand-written precondition (and a caller must satisfy it).
    fn parse_params(&mut self) -> (Vec<Param>, Vec<Expr>) {
        let mut params = Vec::new();
        let mut refinements = Vec::new();
        while self.peek() != Some(&Token::RParen) {
            // Optional `mut`: params are already assignable locals, so just accept it.
            self.eat(Token::Ident("mut".to_string()));
            let name = self.expect_ident();
            // The type annotation is optional and defaults to i64, since every
            // value is i64, AI writers often omit it (`fn qr(a, b, c, d)`).
            let ty = if self.eat(Token::Colon) {
                self.parse_type()
            } else {
                Type::Named(DEFAULT_PARAM_TYPE.to_string())
            };
            // A refined alias (`p: Percent`) refines the parameter with its predicate.
            refinements.extend(self.take_alias_pred(&name));
            // A `where <predicate>` refines the parameter. A `&&` chain contributes each conjunct
            // separately (so each is a single comparison the linear prover can use).
            if self.eat(Token::Where) {
                split_conjuncts(self.parse_expr(), &mut refinements);
            }
            params.push(Param { name, ty });
            if !self.eat(Token::Comma) {
                break;
            }
        }
        (params, refinements)
    }

    /// Parses an expression (used in bodies and contract propositions).
    fn parse_type(&mut self) -> Type {
        if self.type_depth == 0 {
            self.refuse_untaken_alias_pred();
        }
        self.type_depth += 1;
        let t = self.parse_type_inner();
        self.type_depth -= 1;
        t
    }

    fn parse_type_inner(&mut self) -> Type {
        // RFC-0030: `fn(A, B) -> R` is a function type. It is a compile-time type: it is recorded
        // under a name of its own and the lambda pass removes every use of it.
        if self.peek() == Some(&Token::Fn) {
            self.advance();
            self.expect(Token::LParen);
            let mut params = Vec::new();
            while self.peek() != Some(&Token::RParen) {
                params.push(self.parse_type());
                if !self.eat(Token::Comma) {
                    break;
                }
            }
            self.expect(Token::RParen);
            let ret = if self.eat(Token::Arrow) { Some(self.parse_type()) } else { None };
            self.fn_types.push(crate::lambda::FnType { params, ret });
            return Type::Named(format!("{}{}", crate::lambda::FNTY_PREFIX, self.fn_types.len() - 1));
        }
        // `*T` is a pointer to a struct: a mutable, shareable handle declared up
        // front (Sond has no `&`). Same representation as the value form; the
        // difference is the static mutability rules checked later.
        if self.eat(Token::Star) {
            let at = self.pos;
            let inner = self.parse_type();
            // `*i64`, `*u8`... are pointers to a number: RFC-0026 allows them only in a file declared
            // `unsafe`, which the pointer pass enforces (the parser does not know the file).
            let _ = at;
            return Type::Ptr(Box::new(inner));
        }
        // `[]` / `[T]` used to annotate an array/pointer parameter and silently mean i64. It is
        // gone: the two memory forms are written POSTFIX (`T[]` is a slice, `*T` is a pointer to
        // one value), and a prefix bracket is a deliberate, positioned refusal that says so.
        if self.peek() == Some(&Token::LBracket) {
            let at = self.pos;
            self.fail_at(
                at,
                "[...] is not a type any more: a slice with a length is written POSTFIX, as `u8[]`; a pointer to one value is `*u8`"
                    .to_string(),
            );
        }
        // `T[]` is a VIEW of T: the element type carries, the length does not. Postfix so it
        // reads as the type it is a view of, matching `let px: u32[1024]` for the sized form.
        // `T[n]` additionally NAMES the parameter holding the view's length, which is what the
        // bounds checker proves indices against (`u32[]` alone cannot be indexed).
        let at = self.pos;
        let mut base = Type::Named(self.expect_ident());
        // RFC-0001 §4.8: an alias is the type it names. Its predicate goes to the annotation it
        // stands in (see `alias_pred`); inside another type it has no value to hold for.
        if !self.collecting_aliases
            && let Type::Named(n) = &base
            && let Some((ty, pred)) = self.aliases.get(n).cloned()
        {
            if !pred.is_empty() {
                if self.type_depth > 1 || self.peek() == Some(&Token::LBracket) {
                    self.fail_at(
                        at,
                        format!("the refined type `{n}` cannot be the element or pointee of another type: its `where` would have no value to hold for"),
                    );
                }
                self.alias_pred = Some((at, n.clone(), pred));
            }
            if self.peek() != Some(&Token::LBracket) {
                return ty;
            }
            base = ty;
        }
        // RFC-0022: `money<C>` is an amount of currency C. The currency is part of the type, so
        // it is checked against the ISO 4217 table here, where the author wrote it.
        if base == Type::Named("money".to_string()) && self.peek() == Some(&Token::Lt) {
            self.advance();
            let code_at = self.pos;
            let code = self.expect_ident();
            if crate::money::exponent(&code).is_none() {
                self.fail_at(code_at, crate::money::unknown_currency(&code));
            }
            if !self.eat(Token::Gt) {
                self.fail_at(at, format!("`money<{code}` needs its closing `>`"));
            }
            base = Type::Named(crate::money::type_name(&code));
        }
        // RFC-0029: `Vec<i64>`: a capitalised name applied to type arguments, kept as text until
        // the generics pass makes the struct.
        if self.peek() == Some(&Token::Lt) {
            if let Type::Named(n) = &base {
                if n.chars().next().is_some_and(|c| c.is_ascii_uppercase()) {
                    self.advance();
                    let mut args = vec![crate::generics::type_text(&self.parse_type())];
                    while self.eat(Token::Comma) {
                        args.push(crate::generics::type_text(&self.parse_type()));
                    }
                    self.expect_close_angle();
                    base = Type::Named(format!("{n}<{}>", args.join(",")));
                }
            }
        }
        // RFC-0023: `decimal<P,S>`, the exact fixed-point type; the precision is checked here.
        if base == Type::Named("decimal".to_string()) && self.peek() == Some(&Token::Lt) {
            self.advance();
            let p = match self.advance() {
                Token::Int(n) => n,
                other => self.fail_at(at, format!("`decimal<` needs a precision, got {other}")),
            };
            self.expect(Token::Comma);
            let sc = match self.advance() {
                Token::Int(n) => n,
                other => self.fail_at(at, format!("`decimal<{p},` needs a scale, got {other}")),
            };
            self.expect_close_angle();
            if p < 1 || p > crate::fixed::MAX_PRECISION as i64 {
                self.fail_at(
                    at,
                    format!("`decimal<{p},{sc}>`: the precision must be between 1 and {} in v1 [E2305]", crate::fixed::MAX_PRECISION),
                );
            }
            if sc < 0 || sc > p {
                self.fail_at(at, format!("`decimal<{p},{sc}>`: the scale must be between 0 and the precision {p} [E2305]"));
            }
            base = Type::Named(crate::fixed::type_name(p as u32, sc as u32));
        }
        if self.peek() == Some(&Token::LBracket) {
            match self.tokens.get(self.pos + 1) {
                Some(Token::RBracket) => {
                    self.expect(Token::LBracket);
                    self.expect(Token::RBracket);
                    return Type::View(Box::new(base), None);
                }
                // RFC-0011 step 6: `Cap[Db:users]` is the capability for one resource of the class
                // `Db`; it is a token of its own, `Cap__Db__users`.
                Some(Token::Ident(class))
                    if matches!(&base, Type::Named(n) if n == "Cap")
                        && self.tokens.get(self.pos + 2) == Some(&Token::Colon) =>
                {
                    let class = class.clone();
                    self.expect(Token::LBracket);
                    self.advance();
                    self.expect(Token::Colon);
                    let mut resource = self.expect_ident();
                    // `Cap[Db:users:ro]`: the read-only capability, `Cap__Db__users__ro`.
                    if self.eat(Token::Colon) {
                        let mode = self.expect_ident();
                        resource = format!("{resource}__{mode}");
                    }
                    self.expect(Token::RBracket);
                    let name = format!("Cap__{class}__{resource}");
                    if !self.structs.iter().any(|d| d.name == name) {
                        self.structs.push(StructDef {
                            vis: Visibility::Pub,
                            origin: crate::ast::Origin::default(),
                            name: name.clone(),
                            fields: vec![Param { name: "token".to_string(), ty: Type::Named("i64".to_string()) }],
                        });
                    }
                    return Type::Named(name);
                }
                // The length is either the NAME of the parameter/local carrying it, or a literal
                // for a view over a store whose size is written down at the declaration.
                Some(Token::Ident(len))
                    if self.tokens.get(self.pos + 2) == Some(&Token::RBracket) =>
                {
                    let len = len.clone();
                    self.expect(Token::LBracket);
                    self.advance();
                    self.expect(Token::RBracket);
                    // RFC-0011: `Cap[X]` is the capability to perform the effect X. It is a
                    // one-word token with a type of its own per effect, so a value of `Cap[FS]`
                    // cannot stand for a `Cap[Net]`; only an `unsafe` file may make one.
                    if matches!(&base, Type::Named(n) if n == "Cap") {
                        let name = format!("Cap__{len}");
                        if !self.structs.iter().any(|d| d.name == name) {
                            self.structs.push(StructDef {
                                vis: Visibility::Pub,
                                origin: crate::ast::Origin::default(),
                                name: name.clone(),
                                fields: vec![Param { name: "token".to_string(), ty: Type::Named("i64".to_string()) }],
                            });
                        }
                        return Type::Named(name);
                    }
                    return Type::View(Box::new(base), Some(len));
                }
                Some(Token::Int(len))
                    if self.tokens.get(self.pos + 2) == Some(&Token::RBracket) =>
                {
                    let len = len.to_string();
                    self.expect(Token::LBracket);
                    self.advance();
                    self.expect(Token::RBracket);
                    return Type::View(Box::new(base), Some(len));
                }
                _ => {}
            }
        }
        base
    }
}

/// `name = name + 1`: a loop-counter increment statement.
fn assign_inc(name: &str) -> Stmt {
    Stmt::Assign {
        target: Expr::Var(name.to_string()),
        value: Expr::Binary(
            BinOp::Add,
            Box::new(Expr::Var(name.to_string())),
            Box::new(Expr::Int(1)),
        ),
    }
}

/// Sinks a block's tail expression into its statement list (as a discarded expression), so a
/// loop-counter increment appended afterwards runs AFTER the body's last expression, not before
/// it (`for i in 0..3 { print(i) }` must print 0,1,2, the increment cannot precede the tail).
/// Inserts `step` before every `continue` that belongs to THIS loop.
///
/// The counting and three-part `for` forms both desugar to a `for <cond>` whose body ENDS with
/// the step (`i = i + 1`). That is right for a body that runs to its end, and wrong for one that
/// jumps: `continue` goes straight to the condition, past the step, so the iteration that took it
/// never advanced the counter and the loop spun for ever: compiling clean, printing nothing,
/// at 100% of a core.
///
/// The desugar owns the rule "the step runs on every path that leaves the body", so it has to
/// fix up the paths that leave early too. Nested loops are skipped: a `continue` inside one
/// belongs to that loop and stepping the outer counter as well would silently skip an iteration,
/// which is a wrong answer rather than a hang, and harder to notice.
fn step_before_continues(block: &mut Block, step: &Stmt) {
    // Collect continues at the *current* block level before any insertion (inserting shifts all
    // subsequent positions).  For each direct `continue` insert the increment right before it,
    // using the continue's source line so error reporting stays correct.
    let conts: Vec<(usize, u32)> = block
        .stmts
        .iter()
        .enumerate()
        .filter_map(|(i, s)| match s {
            Stmt::Continue => Some((i, block.stmt_lines[i])),
            _ => None,
        })
        .collect();
    // Insert from back to front so earlier positions don't shift.
    for (i, line) in conts.iter().rev() {
        block.insert_stmt(*i, step.clone(), *line);
    }
    // Process statements that may contain continues of THE CURRENT loop.
    // Nested `for` statements are SKIPPED: they own their own continues, which are processed
    // when the outer loop's body is itself passed to step_before_continues.
    let mut i = 0;
    while i < block.stmts.len() {
        match &mut block.stmts[i] {
            // Direct continues (handled above) and nested fors (own block is handled by caller).
            Stmt::Continue | Stmt::For { .. } => {}
            other => step_in_stmt(other, step),
        }
        i += 1;
    }
    if let Some(t) = block.tail.as_mut() {
        step_in_expr(t, step);
    }
}

/// Walks a statement's expressions looking for the blocks of an `if`/`match`, where a `continue`
/// of the enclosing loop can also sit.
fn step_in_stmt(s: &mut Stmt, step: &Stmt) {
    match s {
        Stmt::Let { value, .. } => step_in_expr(value, step),
        Stmt::Assign { target, value } => {
            step_in_expr(target, step);
            step_in_expr(value, step);
        }
        Stmt::Return(Some(e)) | Stmt::Expr(e) | Stmt::Spawn(e) => step_in_expr(e, step),
        Stmt::Par(peers) | Stmt::ParLet { peers, .. } | Stmt::ParReduce { peers, .. } => {
            for p in peers {
                step_in_expr(p, step);
            }
        }
        _ => {}
    }
}

/// The same, through an expression: `if` and `match` carry blocks, and any expression can hold
/// one deeper down (`f(if c { .. } else { .. })`).
fn step_in_expr(e: &mut Expr, step: &Stmt) {
    match e {
        Expr::Fork { .. } => {}
        Expr::If {
            cond,
            then_branch,
            else_branch,
        } => {
            step_in_expr(cond, step);
            step_before_continues(then_branch, step);
            if let Some(b) = else_branch.as_mut() {
                step_before_continues(b, step);
            }
        }
        Expr::Match { scrutinee, arms } => {
            step_in_expr(scrutinee, step);
            for a in arms {
                step_before_continues(&mut a.body, step);
            }
        }
        Expr::Binary(_, l, r) | Expr::Index(l, r) => {
            step_in_expr(l, step);
            step_in_expr(r, step);
        }
        Expr::Unary(_, x) | Expr::Field(x, _) | Expr::Cast(x, _) => step_in_expr(x, step),
        Expr::Call(c, args) => {
            step_in_expr(c, step);
            for a in args {
                step_in_expr(&mut a.value, step);
            }
        }
        _ => {}
    }
}

fn sink_tail(body: &mut Block) {
    let line = body.stmt_lines.last().copied().unwrap_or(0);
    if let Some(t) = body.tail.take() {
        body.push_stmt(Stmt::Expr(*t), line);
    }
}

/// Peeks ahead to see if the tokens starting from `pos` match `arena IDENT {`. Distinguishes the
/// contextual `arena` keyword from a call such as `arena(x)`.
fn looks_like_arena_stmt(tokens: &[Token], pos: usize) -> bool {
    matches!(tokens.get(pos), Some(Token::Ident(s)) if s == "arena")
        && matches!(tokens.get(pos + 1), Some(Token::Ident(_)))
        && matches!(tokens.get(pos + 2), Some(Token::LBrace))
}

/// Peeks ahead to see if the tokens starting from `pos` match `lock (IDENT) {`.
/// This distinguishes the contextual `lock` keyword from a function call like `lock(x)`.
fn looks_like_lock_stmt(tokens: &[Token], pos: usize) -> bool {
    // lock ( IDENT ) {
    matches!(tokens.get(pos), Some(Token::Ident(s)) if s == "lock")
        && matches!(tokens.get(pos + 1), Some(Token::LParen))
        && matches!(tokens.get(pos + 2), Some(Token::Ident(_)))
        && matches!(tokens.get(pos + 3), Some(Token::RParen))
        && matches!(tokens.get(pos + 4), Some(Token::LBrace))
}

// ---------------------------------------------------------------------------
// When a `for i in a..b` bound may stay in the condition
// ---------------------------------------------------------------------------

/// The dotted path a bound names, when it names one: `n`, `s.len`, `cfg.limits.max`. `None` for
/// anything computed (a call, arithmetic, an index) whose value the parser cannot assume is
/// the same on the next turn.
///
/// An index is deliberately NOT a path: `a[i]` reads through a name, and writing to it does not
/// change the name itself.
fn named_path(e: &Expr) -> Option<String> {
    match e {
        Expr::Var(n) => Some(n.clone()),
        Expr::Field(base, f) => Some(format!("{}.{}", named_path(base)?, f)),
        _ => None,
    }
}

/// Whether `end` may stay in the loop condition, where it is re-read on every turn, instead of
/// being evaluated once into a local.
///
/// Only two shapes qualify: an integer literal, and a path the body never assigns to.
///
/// The asymmetry is deliberate. Lifting costs the prover the NAME it reasons about: it clears an
/// index by matching `i < s.len` textually, so lifting a stable bound to `__end0` would start
/// rejecting programs that compile today, across the whole tree. Failing the other way is silent:
/// the loop re-reads a bound that moved, and never ends.
fn end_is_stable(end: &Expr, body: &Block) -> bool {
    match end {
        Expr::Int(_) => true,
        _ => match named_path(end) {
            Some(path) => !block_assigns_path(body, &path),
            None => false,
        },
    }
}

/// Whether `block` assigns to `path`, AT ANY DEPTH: inside an `if`, a nested loop, a match arm, a
/// `lock`. Looking only at the block's own top-level statements is not enough: moving the very
/// same assignment one line into an `if` brought the endless loop straight back, measured.
fn block_assigns_path(block: &Block, path: &str) -> bool {
    block.stmts.iter().any(|s| stmt_assigns_path(s, path))
        || block
            .tail
            .as_ref()
            .is_some_and(|t| expr_assigns_path(t, path))
}

/// Whether assigning to `target` disturbs the bound at `path`. A prefix counts: `s = t` carries
/// `s.len` with it. Writing through an index does not: `s[i] = 0` leaves both `s` and `s.len`.
fn assignment_disturbs(target: &Expr, path: &str) -> bool {
    match named_path(target) {
        Some(written) => path == written || path.starts_with(&format!("{written}.")),
        None => false,
    }
}

/// Every variant is named on purpose: no `_` arm. A statement added to the language must not be
/// able to hide an assignment from this walk by simply not being listed: adding one has to stop
/// the Rust compiler, which is the only reminder that never gets forgotten.
fn stmt_assigns_path(s: &Stmt, path: &str) -> bool {
    match s {
        Stmt::Assign { target, value } => {
            assignment_disturbs(target, path)
                || expr_assigns_path(target, path)
                || expr_assigns_path(value, path)
        }
        Stmt::Let { value, .. } => expr_assigns_path(value, path),
        Stmt::Return(e) => e.as_ref().is_some_and(|e| expr_assigns_path(e, path)),
        Stmt::Expr(e) | Stmt::Spawn(e) => expr_assigns_path(e, path),
        Stmt::For {
            cond,
            invariant: _,
            body,
            is_range_for: _,
        } => {
            cond.as_ref().is_some_and(|c| expr_assigns_path(c, path))
                || block_assigns_path(body, path)
        }
        Stmt::Break | Stmt::Continue => false,
        Stmt::Par(peers) | Stmt::ParLet { peers, .. } | Stmt::ParReduce { peers, .. } => {
            peers.iter().any(|p| expr_assigns_path(p, path))
        }
        Stmt::GraphLet {
            nodes, yield_expr, ..
        } => {
            nodes.iter().any(|(_, e)| expr_assigns_path(e, path))
                || expr_assigns_path(yield_expr, path)
        }
        Stmt::Lock { name: _, body } | Stmt::Arena { body, .. } => block_assigns_path(body, path),
        Stmt::Tx(tx) => {
            let (es, bs) = tx.parts();
            es.iter().any(|e| expr_assigns_path(e, path)) || bs.iter().any(|b| block_assigns_path(b, path))
        }
    }
}

/// An `if` and a `match` are EXPRESSIONS here, so a body's branches are reached through this one.
fn expr_assigns_path(e: &Expr, path: &str) -> bool {
    match e {
        Expr::If {
            cond,
            then_branch,
            else_branch,
        } => {
            expr_assigns_path(cond, path)
                || block_assigns_path(then_branch, path)
                || else_branch
                    .as_ref()
                    .is_some_and(|b| block_assigns_path(b, path))
        }
        Expr::Fork { body, .. } => block_assigns_path(body, path),
        Expr::Match { scrutinee, arms } => {
            expr_assigns_path(scrutinee, path)
                || arms.iter().any(|a| block_assigns_path(&a.body, path))
        }
        Expr::Binary(_, l, r) | Expr::Index(l, r) => {
            expr_assigns_path(l, path) || expr_assigns_path(r, path)
        }
        Expr::Unary(_, x) | Expr::Field(x, _) | Expr::Cast(x, _) => expr_assigns_path(x, path),
        Expr::Call(c, args) => {
            expr_assigns_path(c, path) || args.iter().any(|a| expr_assigns_path(&a.value, path))
        }
        Expr::List(items) => items.iter().any(|it| expr_assigns_path(it, path)),
        Expr::StructLit(_, fields) => fields.iter().any(|(_, v)| expr_assigns_path(v, path)),
        Expr::SliceRange(base, lo, hi) => {
            expr_assigns_path(base, path)
                || lo.as_ref().is_some_and(|l| expr_assigns_path(l, path))
                || hi.as_ref().is_some_and(|h| expr_assigns_path(h, path))
        }
        Expr::Int(_) | Expr::Decimal(_) | Expr::Str(_) | Expr::Bool(_) | Expr::Var(_) => false,
        Expr::Tx(tx) => {
            let (es, bs) = tx.parts();
            es.iter().any(|e| expr_assigns_path(e, path)) || bs.iter().any(|b| block_assigns_path(b, path))
        }
    }
}

mod aliases;
mod expr;
mod transaction;
mod utf8;
#[cfg(test)]
mod tests;
