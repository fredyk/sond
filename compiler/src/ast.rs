// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! Abstract syntax tree for Sond.
//!
//! Node types grow ONLY when a parser test requires them (TDD). Contracts,
//! effects and function bodies will be added in later cycles.

/// A type reference, e.g. `Money` or `Percent`.
#[derive(Debug, Clone, PartialEq)]
pub enum Type {
    /// A named type, e.g. `Money`.
    Named(String),
    /// A pointer to a struct, written `*Point`: a MUTABLE, shareable handle,
    /// declared up front (Sond has no `&` address-of). Same runtime representation
    /// as the value form (a base address); it differs only in the STATIC
    /// mutability rules: a value struct received as a parameter cannot have its
    /// fields mutated, a `*Point` can. A struct type is value XOR pointer.
    Ptr(Box<Type>),
    /// `T[n]` is a fixed VIEW of `T` over memory the caller owns: the value is one word, the
    /// address of the first element. `n` is a literal, or the name of the parameter or local that
    /// carries the length. The name is what the bounds checker proves an index against, so an
    /// index into a view is checked against its own length, never another buffer's.
    ///
    /// `T[]` (no length written) is a SLICE: a pointer to the first element plus a length known
    /// only at run time. It is lowered to the built-in slice struct of `T` (`Slice` for i64,
    /// `Slice_<T>` otherwise), so indexing it is checked against `s.len` exactly like a slice
    /// parameter, and `b[lo:hi]` over a fixed view produces one over the same bytes.
    View(Box<Type>, Option<String>),
}

/// Declaration visibility. The default is `Priv` (private to the module): a
/// generated header exposes only the `Pub` items, and the module checker will
/// reject references to another module's `Priv` items (RFC-0001 §4.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Visibility {
    #[default]
    Priv,
    Pub,
}

/// Where a declaration was written, and whether its author closed it to other files (`const`,
/// RFC-0031). Every origin compares equal, so two declarations that differ only in where they sit
/// are the same declaration.
#[derive(Debug, Clone, Copy, Default)]
pub struct Origin {
    /// The line of the SPLICED buffer the declaration starts on; 0 for a generated one.
    pub line: u32,
    /// Written `const fn` / `const struct`: no other file may extend or replace it.
    pub is_const: bool,
    /// For a struct: how many of its first fields are parents (`struct C: A, B`), which are fields
    /// named after their own type and so cannot be told from an ordinary `fd: fd` by name.
    pub parents: u8,
}

impl PartialEq for Origin {
    fn eq(&self, _: &Origin) -> bool {
        true
    }
}

/// A function parameter, e.g. `tax_base: Money`.
#[derive(Debug, Clone, PartialEq)]
pub struct Param {
    pub name: String,
    pub ty: Type,
}

/// A call argument. `name` is `Some` for a keyword argument (`decimals=2`),
/// `None` for a positional one. Whether keyword arguments are ultimately
/// desugared to positional is RFC-0002 Open Question #5; the parser accepts both.
#[derive(Debug, Clone, PartialEq)]
pub struct Arg {
    pub name: Option<String>,
    pub value: Expr,
}

/// RFC-0028 section 7: the built-in type of the address `heap_alloc_ret_addr` hands back, a struct
/// of one field, `addr: i64`. It is a value, not a pointer: no `*`, no arithmetic.
pub const POINTER_TYPE: &str = "Pointer";

/// A top-level record type: `struct Name { field: Type, ... }`. Fields reuse
/// `Param` (a `name: Type` pair). Struct values give OS code real shape (a task
/// control block, a packet header, a socket) instead of flat arrays over globals.
#[derive(Debug, Clone, PartialEq)]
pub struct StructDef {
    pub vis: Visibility,
    pub name: String,
    pub fields: Vec<Param>,
    pub origin: Origin,
}

/// A `linear type Name` declaration (RFC-0013 step 1): `Name` is a linear KIND. A value of a
/// linear kind must be used exactly once: zero uses is a leak or an unreleased resource, two
/// uses is a use-after-close / double free. The check is a syntactic count of consuming uses
/// per variable over branches and loops (`check::check_linear_uses`), not a solver.
///
/// The representation is deliberately unchanged (the machine word, `i64`) because the use
/// count does not depend on it: a descriptor is a number, reads and writes borrow it by value,
/// and only the settle primitive (`close_fd`) consumes it. `linear` is a contextual keyword
/// (an ordinary identifier everywhere else), and the kind is the mechanism RFC-0011's
/// capabilities will ride on.
#[derive(Debug, Clone, PartialEq)]
pub struct LinearKind {
    pub vis: Visibility,
    pub name: String,
}

/// A function signature without a body: the interface a `port` method declares
/// (RFC-0014). It is exactly the head of a `Function` (name, params, return,
/// contracts and effects) with no `body`, `is_interrupt` or `is_wrapping`, which
/// are implementation concerns a port does not fix.
#[derive(Debug, Clone, PartialEq)]
pub struct Signature {
    pub vis: Visibility,
    pub name: String,
    pub params: Vec<Param>,
    pub ret_name: Option<String>,
    pub ret: Option<Type>,
    pub requires: Vec<Expr>,
    pub ensures: Vec<Expr>,
    pub effects: Vec<String>,
    /// An `effects [..]` clause was written, even an empty one (`effects []` = declared pure).
    pub declares_effects: bool,
}

/// A `port Name { <signatures> }`: a named interface (RFC-0014). A caller depends
/// on the port; a per-target `provides Name for T { .. }` implements it, and the
/// compiler splices the one provider matching the active target. The port's
/// contracts are obligations on every provider and guarantees to every caller.
#[derive(Debug, Clone, PartialEq)]
pub struct PortDef {
    pub vis: Visibility,
    pub name: String,
    pub methods: Vec<Signature>,
}

/// A `provides Port for Target { <functions> }`: one target's implementation of a
/// port (RFC-0014). `target` is a target-profile name (`pic16`, `x86_64_linux`,
/// ...). Resolution picks the single provider whose target matches the build and
/// splices its `methods`; each must match a signature of `port`, honouring its
/// contracts. Whether every port method is implemented is checked, not assumed.
#[derive(Debug, Clone, PartialEq)]
pub struct ProviderDef {
    pub port: String,
    pub target: String,
    pub methods: Vec<Function>,
}

/// A `use Port` directive: the program depends on `port`'s interface (RFC-0014).
/// Resolution splices the one `provides Port for <active target>` in scope; a
/// missing, ambiguous, or signature-incomplete provider is a compile error.
#[derive(Debug, Clone, PartialEq)]
pub struct UseDecl {
    pub port: String,
}

/// A module-level global binding: `let (mut)? NAME = <const expr>` at the top
/// level. Lives in `.data`; the initializer must be a constant.
#[derive(Debug, Clone, PartialEq)]
pub struct Global {
    pub vis: Visibility,
    pub mutable: bool,
    pub name: String,
    /// `Some(N)` for a module-level array `let NAME[N] = [..]` (a constant table
    /// in `.data`); `None` for a scalar global.
    pub array_len: Option<i64>,
    /// The declared type, when there is one. `Some(Type::View(..))` is a module-level
    /// buffer (`let NAME: u8[32]`), which reserves its own storage in `.bss`.
    pub ty: Option<Type>,
    pub init: Expr,
    /// Written in a file that declares itself `unsafe` (RFC-0025): its initializer may use
    /// `ptr_from_int` and the other raw forms.
    pub is_unsafe: bool,
    /// RFC-0022 §7.3: `#[lock_rank(N)]` on a query constant. Rows of a lower rank are locked
    /// first; the lock-order check (E2229) refuses a transaction that takes them the other way.
    pub lock_rank: Option<i64>,
}

/// Which writes a reactive block fires on (RFC-0019 section 2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WatchKind {
    /// `on change`: only when the new value differs from the old one.
    Change,
    /// `on write`: on every write.
    Write,
}

/// A reactive block: `on change NAME(old, new) { .. }` or `on write NAME(old, new) { .. }`
/// (RFC-0019). A top-level item next to the declaration of `NAME`, a module-level `let mut`. It is
/// not a function of the program: `watch::lower_watchers` turns it into one, and into the calls the
/// writes to `NAME` make.
#[derive(Debug, Clone, PartialEq)]
pub struct Watcher {
    pub kind: WatchKind,
    /// The watched module-level variable.
    pub name: String,
    /// The name bound to the value before the write (read-only in the block).
    pub old: String,
    /// The name bound to the value after the write (read-only in the block).
    pub new: String,
    pub body: Block,
    /// The source line of the `on` keyword, for the errors the lowering reports.
    pub line: u32,
}

/// A function declaration.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Function {
    pub vis: Visibility,
    pub name: String,
    pub params: Vec<Param>,
    /// Name of the return value, e.g. `vat_amount` in `-> (vat_amount: Money)`.
    pub ret_name: Option<String>,
    /// Return type. `None` when the function returns unit (`()`).
    pub ret: Option<Type>,
    /// Preconditions (`requires { ... }`), one `Expr` per proposition.
    pub requires: Vec<Expr>,
    /// Postconditions (`ensures { ... }`), one `Expr` per proposition.
    pub ensures: Vec<Expr>,
    /// Declared effects (`effects [DB, Net]`), by name.
    pub effects: Vec<String>,
    /// An `effects [..]` clause was written, even an empty one (`effects []` = declared pure).
    pub declares_effects: bool,
    /// `interrupt fn`: an interrupt handler, codegen saves every GP register on
    /// entry, restores them on exit, and returns with `iretq` instead of `ret`.
    pub is_interrupt: bool,
    /// `wrapping fn`: the body's integer arithmetic is DEFINED to wrap mod 2^N, the crypto
    /// substrate (ChaCha, Poly1305, SHA, Keccak, X25519…), where overflow is the specification,
    /// not a bug. Overflow-checking is suppressed for this function, so the checked-by-default
    /// discipline can hold everywhere else without drowning crypto in per-op annotations.
    pub is_wrapping: bool,
    /// `test "name" { .. }`: a test block, lowered to a niladic function. It is NOT
    /// compiled into an ordinary program (only `sond test` gathers and runs them).
    pub is_test: bool,
    /// The human-readable name of a `test` block (the string after `test`), for the
    /// runner's report. `None` for ordinary functions.
    pub test_name: Option<String>,
    /// True for a function the COMPILER synthesized (the `sond test` harness `main`),
    /// never for one the author wrote. The harness is the only code allowed to reference
    /// the four reserved `__cov_*` coverage symbols, which `check_undeclared_variables`
    /// predeclares for it alone; author code may neither read nor bind that prefix.
    pub is_harness: bool,
    /// Written in a file that declares itself `unsafe` (RFC-0025): its body may use `peek*` /
    /// `poke*`, pointer arithmetic, `ptr_from_int`, `asm` and `syscall`. Decided by the file the
    /// function is written in, never by the files that include it or that it includes.
    pub is_unsafe: bool,
    /// RFC-0025 section 6: the lines of the `unsafe { .. }` blocks of a function
    /// written in a file declared `unsafe` (first and last line of each block, in the spliced
    /// text). Its raw operations are allowed on those lines and nowhere else in it. `None` for a
    /// function the compiler wrote as low-level text of its own (the runtime it appends, a text
    /// parsed with `unsafe` on its own): when `is_unsafe`, its whole body is allowed.
    pub unsafe_blocks: Option<Vec<(u32, u32)>>,
    /// `#[target_feature(avx2)]`: the CPU features this function is compiled for, beyond the
    /// target's baseline. Such a function may use the 256-bit vector types and is called only
    /// where the feature is known to be present (`crate::vector`).
    pub target_features: Vec<String>,
    /// RFC-0022 §7.1: `#[effect(reversible)]` and `#[idempotent]`, spelled `effect(reversible)`
    /// and `idempotent`. Either one says calling the function inside a transaction is safe though
    /// it acts outside the program, so the irreversible-effect check (E2225) stops at it.
    pub attrs: Vec<String>,
    /// The function body.
    pub body: Block,
    /// Where it was written (RFC-0031).
    pub origin: Origin,
}

/// A unary operator.
#[derive(Debug, Clone, PartialEq)]
pub enum UnOp {
    /// `not`
    Not,
    /// `-` (negation)
    Neg,
    /// `~` (bitwise complement)
    BitNot,
    /// `*p`, the load through a pointer (RFC-0026), and the target of `*p = v`. Allowed only in an
    /// `unsafe` file. The pointer pass lowers it to a sized load or store before code generation.
    Deref,
}

/// A binary operator, with the precedence defined in RFC-0001 §4.16.
#[derive(Debug, Clone, PartialEq)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    BitAnd,
    BitOr,
    BitXor,
    Shl,
    Shr,
    LShr,
    Eq,
    Ne,
    Lt,
    Gt,
    Le,
    Ge,
    And,
    Or,
    Implies,
    In,
}

/// A brace-delimited block: a sequence of statements plus an optional tail
/// expression that is the block's value.
///
/// Design note (surfaced while implementing): Go-style implicit `;` insertion
/// (RFC-0002 §3.5) inserts a `;` before `}` even after the last expression, so
/// the Rust-style "trailing expression without `;` is the value" rule cannot be
/// used verbatim. The adopted rule is: **the last expression before `}` is the
/// tail value** (regardless of an implicit `;`). This interaction between §3.5
/// and tail expressions should become an RFC-0002 open question.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Block {
    pub stmts: Vec<Stmt>,
    pub tail: Option<Box<Expr>>,
    /// The 1-based source line of each statement in `stmts` (parallel to it), for the RFC-0016
    /// `--debug` checkpoint. Empty for synthesized blocks (which carry no statements). May be
    /// shorter than `stmts` for blocks built without line info; a consumer treats a missing entry
    /// as line 0.
    pub stmt_lines: Vec<u32>,
}

impl Block {
    /// Appends a statement together with the source line it came from.
    ///
    /// `stmts` and `stmt_lines` are parallel BY INDEX, and a plain `stmts.push` leaves the second
    /// short: `check.rs` then reads the line with `.get(i).unwrap_or(line)` and quietly falls back
    /// to the enclosing statement's line. That is how a synthetic statement inserted by the `for`
    /// desugaring pushed every later line off by one and the error pointed at the `for` instead of
    /// at the offending line. Go through here and the two cannot come apart.
    ///
    /// A block that still carries a `tail` has one line already parked for it, so `stmt_lines` may
    /// legitimately run one ahead; the fill below is what puts them back in step.
    pub fn push_stmt(&mut self, stmt: Stmt, line: u32) {
        self.stmts.push(stmt);
        while self.stmt_lines.len() < self.stmts.len() {
            self.stmt_lines.push(line);
        }
    }

    /// Inserts a statement at `i`, moving its line along with it.
    pub fn insert_stmt(&mut self, i: usize, stmt: Stmt, line: u32) {
        self.stmts.insert(i, stmt);
        self.stmt_lines.insert(i, line);
    }
}

/// A statement inside a block.
#[derive(Debug, Clone, PartialEq)]
pub enum Stmt {
    /// `let (mut)? name (: Type)? = value`, or a fixed-size stack array
    /// `let name[N]` (then `array_len` is `Some(N)` and `name` holds the address
    /// of an N-word region reserved in the frame; `value` is ignored).
    Let {
        mutable: bool,
        name: String,
        ty: Option<Type>,
        value: Expr,
        array_len: Option<i64>,
        /// `let y: T where P = value`: refinement predicates the value must PROVABLY satisfy
        /// (a `&&` chain splits into one conjunct each). Verified at the binding, then carried as
        /// facts about `y` downstream (a value bound the bounds/overflow analysis can use). Empty
        /// for an ordinary `let`.
        refinement: Vec<Expr>,
    },
    /// `target = value`, e.g. `source.balance = source.balance - amount`.
    Assign { target: Expr, value: Expr },
    /// `return (expr)?`
    Return(Option<Expr>),
    /// The unified `for` loop: `for <cond> { .. }` (conditional, while-style) or
    /// `for { .. }` (infinite, when `cond` is `None`). An optional `invariant { .. }`
    /// clause (one `Expr` per proposition) states what holds before and after every
    /// iteration, the fact the prover uses to reason about the loop.
    For {
        cond: Option<Expr>,
        invariant: Vec<Expr>,
        body: Block,
        /// `for i in a..b` was parsed as `i = a; for i < b { ... }`.
        /// True for the desugared loop; false for ordinary conditionals and foreach.
        is_range_for: bool,
    },
    /// `break`
    Break,
    /// `continue`
    Continue,
    /// An expression used as a statement (its value is discarded).
    Expr(Expr),
    /// `spawn f(args)`: run the call on a new OS thread (RFC-0010 Layer B). The
    /// enclosing scope joins every thread it spawned before it returns, so the
    /// inner expression is always a call, never an arbitrary expression.
    Spawn(Expr),
    /// `par a() ~~ b() ~~ c()`: run the peers concurrently, each on its own OS
    /// thread, and JOIN THEM ALL before the next statement (RFC-0008 §5.1a, the
    /// inline `par` form over the RFC-0010 Layer B substrate). The `~~` is a flat,
    /// n-ary peer delimiter, not an infix operator: horizontal position carries no
    /// order. Each peer is a call, like `spawn`. Result binding and the independence
    /// proof are later slices; this form runs effectful peers in parallel and joins.
    Par(Vec<Expr>),
    /// `let a ~~ b ~~ c = par f() ~~ g() ~~ h()`: the POSITIONAL result binding of
    /// `par`. Each peer runs on its own thread; after the join, each result is bound
    /// to its name BY SOURCE POSITION (`a` is always `f`'s result, regardless of which
    /// thread finished first), so the binding is deterministic and the caller may then
    /// combine the results with any operator. `names.len()` must equal `peers.len()`.
    ParLet {
        mutable: bool,
        names: Vec<String>,
        peers: Vec<Expr>,
    },
    /// `let s = par(+) f() ~~ g() ~~ h()`: the parallel REDUCE. The peers run concurrently and
    /// their results are folded with `op` into a single value bound to `name`. Because the peers
    /// finish in an unspecified order, `op` MUST be commutative and associative (a commutative
    /// monoid: `+ * & | ^`), so the result is identical under every schedule (RFC-0008 §5.3).
    /// A non-commutative reducer (`-`, `/`) is a compile error.
    ParReduce {
        mutable: bool,
        name: String,
        op: BinOp,
        peers: Vec<Expr>,
    },
    /// `let r = graph { node a = e1  node b = e2  node c = merge(a, b)  yield c }` (RFC-0008 §5.1).
    /// A dependency graph: each `node` is a single-assignment binding whose only ordering is the
    /// data dependency on the other nodes it references. The block evaluates to `yield_expr`, bound
    /// to `name`. The nodes are executed in a topological order of their dependencies (a cycle is a
    /// compile error); independent nodes are free to run concurrently.
    GraphLet {
        mutable: bool,
        name: String,
        nodes: Vec<(String, Expr)>,
        yield_expr: Expr,
    },
    /// `lock (m) { .. }`: acquires a futex-based mutex at `m`, runs the body (as a lexical
    /// critical section), and releases the mutex unconditionally on any exit path (normal,
    /// return, break). `m` is an lvalue reference to a single 64-bit word used as the futex.
    Lock {
        name: String,
        body: Block,
    },
    /// `arena NAME { .. }` (RFC-0013 step 2): a named lexical arena. `alloc(NAME, n)` inside the
    /// body carves `n` bytes out of it, and every byte it handed out is released at the closing
    /// brace, on every exit path (fall-through, `return`, `break`, `continue`). Arenas nest LIFO.
    Arena {
        name: String,
        body: Block,
    },
    /// A statement of a transaction body (RFC-0022 part B): `savepoint`, `rollback`,
    /// `rollback to` or `after commit`. Parsed only inside a transaction body;
    /// `transaction::lower` rewrites every one of them before any other pass runs.
    Tx(TxStmt),
}

/// The isolation level a transaction asks the driver for (RFC-0022 §5). `Default` is a
/// transaction with no `isolation` clause: the driver opens it at its server's default level.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Isolation {
    Default,
    ReadCommitted,
    RepeatableRead,
    Serializable,
}

/// What `for update` does when another transaction holds the row (RFC-0022 §7.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockMode {
    /// Waits for the lock.
    Wait,
    /// `nowait`: fails at once instead of waiting.
    NoWait,
    /// `skip locked`: leaves out the rows another transaction holds.
    SkipLocked,
}

/// `transaction NAME in CONN [isolation L] [retry N] [ensures { .. }] { BODY }` (RFC-0022 §5): a
/// block that commits when it ends normally and rolls back on `rollback`. Its value is a
/// `TxOutcome`. `retry` is 0 when the clause is absent. A transaction opened on the name of an
/// enclosing transaction is a nested one, an anonymous savepoint of that transaction.
#[derive(Debug, Clone, PartialEq)]
pub struct Transaction {
    pub name: String,
    pub conn: Expr,
    pub isolation: Isolation,
    pub retry: u32,
    pub ensures: Vec<Expr>,
    pub body: Block,
    /// The source line of the `transaction` keyword, for the refusals of the lowering.
    pub line: u32,
}

/// The statements that exist only inside a transaction body (RFC-0022 §5).
#[derive(Debug, Clone, PartialEq)]
pub enum TxStmt {
    /// `savepoint NAME { .. }`.
    Savepoint { name: String, body: Block, line: u32 },
    /// `rollback [CODE]`: ends the transaction with `RolledBack(CODE)` (0 when absent).
    Rollback(Option<Expr>, u32),
    /// `rollback to NAME`: back to the start of the enclosing savepoint `NAME`, then on after it.
    RollbackTo(String, u32),
    /// `after commit { .. }`: runs once, after a successful commit.
    AfterCommit(Block, u32),
}

/// An expression (used in bodies and in `requires`/`ensures` propositions).
#[derive(Debug, Clone, PartialEq)]
pub enum Expr {
    Int(i64),
    /// Decimal literal kept as its raw lexeme to preserve exact precision.
    Decimal(String),
    Str(String),
    Bool(bool),
    /// A variable reference (identifier).
    Var(String),
    /// Field access, e.g. `source.balance`.
    Field(Box<Expr>, String),
    /// Function/method call, e.g. `items.len()`, `f(a, b)` or
    /// `round(x, decimals=2)` (positional and/or keyword arguments).
    Call(Box<Expr>, Vec<Arg>),
    /// List literal, e.g. `[0.0, 4.0, 10.0, 21.0]`.
    List(Vec<Expr>),
    /// Word-array indexing `base[index]` (8-byte elements): base + index*8.
    Index(Box<Expr>, Box<Expr>),
    /// A slice range `base[lo:hi]` (Python-style): a sub-`Slice` VIEW over `base`, no copy.
    /// `lo`/`hi` are optional (`base[:hi]`, `base[lo:]`, `base[:]`); lowered by `desugar` to
    /// `Slice { ptr: base.ptr + lo*8, len: hi - lo }`.
    SliceRange(Box<Expr>, Option<Box<Expr>>, Option<Box<Expr>>),
    /// A struct literal `Name { field: value, ... }`. Lowered by `desugar` to a
    /// word array plus one assignment per field; only valid as a `let` initializer
    /// for now. Not parsed in condition position (avoids the `if x { }` ambiguity).
    StructLit(String, Vec<(String, Box<Expr>)>),
    /// Prefix unary operation, e.g. `not x`, `-x`.
    Unary(UnOp, Box<Expr>),
    /// Infix binary operation, e.g. `a >= b`, `a implies b`.
    Binary(BinOp, Box<Expr>, Box<Expr>),
    /// `if cond { .. } else { .. }`: an expression (its branches are blocks
    /// whose tail expression is the branch value).
    If {
        cond: Box<Expr>,
        then_branch: Box<Block>,
        else_branch: Option<Box<Block>>,
    },
    /// `match scrutinee { Variant => block, ... }`: a pattern match over a sum type.
    /// The compiler REQUIRES every variant of the enum to be covered (exhaustive);
    /// each arm is a block whose tail is that arm's value.
    Match {
        scrutinee: Box<Expr>,
        arms: Vec<MatchArm>,
    },
    /// `fork(caps) { body }`: a process fork. Legal only as the value of a `let`, which binds a
    /// `proc`. The child keeps only the names in `captures` (and, of those, the descriptors), runs
    /// `body`, and exits at its end. `site` numbers the fork within the program (set by the
    /// check). See `fork.rs`.
    Fork {
        captures: Vec<String>,
        body: Box<Block>,
        site: usize,
    },
    /// `expr as Type`: an explicit numeric conversion (integer truncate/extend, or
    /// `cvtsi2sd`/`cvttsd2si` between an integer and `f64`).
    Cast(Box<Expr>, Type),
    /// A transaction (`Transaction`) or a row lock (`ForUpdate`), RFC-0022 part B. Rewritten by
    /// `transaction::lower` before any other pass runs.
    Tx(Box<TxExpr>),
}

impl TxStmt {
    /// The expressions and blocks this statement holds, for a pass that walks the program before
    /// `transaction::lower` rewrites it.
    pub fn parts(&self) -> (Vec<&Expr>, Vec<&Block>) {
        match self {
            TxStmt::Savepoint { body, .. } | TxStmt::AfterCommit(body, _) => (Vec::new(), vec![body]),
            TxStmt::Rollback(code, _) => (code.iter().collect(), Vec::new()),
            TxStmt::RollbackTo(..) => (Vec::new(), Vec::new()),
        }
    }

    /// `parts`, mutable.
    pub fn parts_mut(&mut self) -> (Vec<&mut Expr>, Vec<&mut Block>) {
        match self {
            TxStmt::Savepoint { body, .. } | TxStmt::AfterCommit(body, _) => (Vec::new(), vec![body]),
            TxStmt::Rollback(code, _) => (code.iter_mut().collect(), Vec::new()),
            TxStmt::RollbackTo(..) => (Vec::new(), Vec::new()),
        }
    }
}

impl TxExpr {
    /// The expressions and blocks this expression holds, in evaluation order of the expressions.
    pub fn parts(&self) -> (Vec<&Expr>, Vec<&Block>) {
        match self {
            TxExpr::Transaction(t) => {
                let mut es = vec![&t.conn];
                es.extend(t.ensures.iter());
                (es, vec![&t.body])
            }
            TxExpr::ForUpdate { call, .. } => (vec![call], Vec::new()),
        }
    }

    /// `parts`, mutable.
    pub fn parts_mut(&mut self) -> (Vec<&mut Expr>, Vec<&mut Block>) {
        match self {
            TxExpr::Transaction(t) => {
                let mut es = vec![&mut t.conn];
                es.extend(t.ensures.iter_mut());
                (es, vec![&mut t.body])
            }
            TxExpr::ForUpdate { call, .. } => (vec![call], Vec::new()),
        }
    }
}

/// The expressions of RFC-0022 part B.
#[derive(Debug, Clone, PartialEq)]
pub enum TxExpr {
    Transaction(Transaction),
    /// `for update CALL [nowait | skip locked]`: the row CALL reads, locked until the transaction
    /// ends.
    ForUpdate { call: Expr, mode: LockMode, line: u32 },
}

/// One arm of a `match`: a variant name, an optional payload binding, and the block
/// to run for it. `binding` is `Some(x)` for `Some(x) => ..` (the variant carries a
/// value bound to `x` inside the arm), `None` for a payload-free variant `None => ..`.
#[derive(Debug, Clone, PartialEq)]
pub struct MatchArm {
    pub variant: String,
    pub binding: Option<String>,
    pub body: Block,
}

/// One variant of a sum type: a name and an OPTIONAL payload type. `payload` is
/// `Some(ty)` for a data-carrying variant (`Some(i64)`), `None` for a bare tag
/// (`None`). A payloaded variant is the foundation of `Option`/`Result`: the
/// nil-safety mechanism that makes "forgot to check for absence" unrepresentable.
#[derive(Debug, Clone, PartialEq)]
pub struct EnumVariant {
    pub name: String,
    pub payload: Option<Type>,
}

/// A sum type: `enum Name { A, B(T), C }`: a value is exactly one of the variants,
/// each optionally carrying a payload.
#[derive(Debug, Clone, PartialEq)]
pub struct EnumDef {
    pub vis: Visibility,
    pub name: String,
    pub variants: Vec<EnumVariant>,
}

#[cfg(test)]
mod block_tests {
    use super::*;

    fn stmt() -> Stmt {
        Stmt::Continue
    }

    /// `push_stmt` takes a line because the caller knows it; it must be the line that lands in
    /// `stmt_lines`, not a placeholder. Written with a `0` there, the method compiled with an
    /// unused-parameter warning and got away with it: every caller happened to run on a block
    /// whose `stmt_lines` was already one ahead (blocks with a tail), so the fill never ran. On a
    /// block WITHOUT a tail it ran, and wrote a zero.
    #[test]
    fn push_stmt_records_the_line_it_was_given() {
        let mut b = Block::default();
        b.push_stmt(stmt(), 41);
        b.push_stmt(stmt(), 42);
        assert_eq!(
            b.stmt_lines,
            vec![41, 42],
            "the line passed in must be the line stored"
        );
    }

    /// The two vectors are parallel BY INDEX; every entry point must leave them the same length.
    #[test]
    fn both_entry_points_keep_the_two_vectors_in_step() {
        let mut b = Block::default();
        b.push_stmt(stmt(), 10);
        b.insert_stmt(0, stmt(), 9);
        b.push_stmt(stmt(), 11);
        assert_eq!(b.stmts.len(), b.stmt_lines.len());
        assert_eq!(b.stmt_lines, vec![9, 10, 11], "insert must place its line too");
    }
}
