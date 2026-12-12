# RFC-0019: Reactivity with `on change`

| Field   | Value                                                        |
|---------|--------------------------------------------------------------|
| RFC     | 0019                                                         |
| Status  | Sections 2 to 5 implemented (`compiler/src/watch.rs`); section 6 not implemented |
| Date    | 2026-12-11                                                   |
| Authors | Jhon Magdalena Vila                                          |
| Related | RFC-0010 (concurrency), RFC-0018 (replicated mode)           |

## 1. Goal

A program reacts to a variable changing, without polling, without a watcher thread and without
remembering to call a function after every assignment.

```sond
let mut stock = 10

on change stock(old, new) {
    if new < 5 { warn_low_stock(new) }
}

fn main() {
    stock = stock - 7    // the block runs here, with old = 10 and new = 3
}
```

## 2. Syntax

```
on change NAME(old, new) { BODY }    // only when the new value differs from the old one
on write  NAME(old, new) { BODY }    // on every write
```

- Top level, next to the declaration of `NAME`.
- `NAME` is a module-level `let mut` whose type is a primitive or a struct. Nothing else can be
  watched.
- `old` and `new` are read-only bindings with the type of `NAME`.
- Several blocks, of either kind, may watch the same variable. They run in source order.

## 3. Semantics

The compiler emits a call to the block right after every write to `NAME`. For `on change` the call
is guarded by `old != new`, so `stock = stock` notifies `on write` only.

- It runs synchronously, before the statement that follows the write.
- It runs on the thread that wrote.
- A variable that nobody watches costs nothing: no code is emitted for it.

### 3.1 Structs

A struct is watched as a whole: assigning it and assigning one of its fields are both writes, and
`old` is a copy taken before the write.

`on change` on a struct needs the struct to say what "changed" means, by defining `equals`:

```sond
struct Order { id: i64, status: i64, seen_at: i64 }

impl Order {
    fn equals(self, other: Order) -> bool {
        self.id == other.id && self.status == other.status    // seen_at does not count
    }
}

let mut order = Order { id: 1, status: 0, seen_at: 0 }

on change order(old, new) { notify_customer(new.status) }

fn main() {
    order.seen_at = 99    // equals says nothing changed: no notification
    order.status = 2      // notifies
}
```

`on change` on a struct without `equals` is a compile error. `on write` needs no `equals`.

## 4. Rules enforced by the compiler

They apply to `on change` and `on write` alike.

1. **No self-trigger.** A write to `NAME` reachable from its own `on change` block, directly or
   through calls, is a compile error. The same applies to cycles across variables (`a` writes `b`,
   `b` writes `a`).
2. **No hidden writes.** Taking a mutable pointer or slice of a watched variable is a compile
   error: a write through it would not notify. Read-only use is allowed.
3. **Threads.** A watched variable shared between threads is written under a `lock`, as the data
   race rule already requires. The block runs while that lock is held, so taking the same lock
   inside it is a compile error.
4. **Atomics.** `atomic_add64` and `atomic_cas64` on a watched variable are compile errors in the
   first version, because `old` and `new` could not be reported reliably.

## 5. Reacting on another thread

Reactivity composes with channels, so a slow reaction does not slow down the writer:

```sond
on change stock(old, new) {
    send(changes, new)
}
```

## 6. Replicated mode (RFC-0018)

Replicas receive the same inputs and execute the same program, so the write happens on each one
and **every replica fires its own `on change`**. Nothing has to be declared.

```sond
unreplicated let mut cache = 0

on change stock(old, new) {
    cache = recalculate(new)    // runs on every replica
    send_email(new)             // one email: only the leader's output leaves
}
```

- Local work inside the block runs on every replica.
- Output is suppressed on followers, as everywhere else.
- A replica replaying its log fires the blocks again, with output suppressed.
- Watching an `unreplicated` variable is allowed. The block is local to the replica and may only
  write `unreplicated` state, by the no-flow rule of RFC-0018.
- The limit of RFC-0018 on external effects applies: if the leader dies while sending, the effect
  may be lost or repeated.

## 7. Not in the first version

- Watching a single struct field (`on change order.status`). Watch the struct and use `equals`.
- Local variables.
- Registering or removing watchers at run time.
- Coalescing several writes into one notification.
