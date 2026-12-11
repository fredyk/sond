# lib/compiler: the Sond compiler written in Sond

Each file is a port of a subsystem of the Rust compiler (`compiler/src/`), held equal to it by a
canonical dump compared over the whole corpus. The plan, the order and the bootstrap protocol are
in `docs/rfc-0020-self-hosting.md`.

## Map

| File | Status | Description |
|------|--------|-------------|
| `token.snd` | done | Token kind constants, one per variant of the Rust `Token` enum |
| `lexer.snd` | done | The lexer: equal to `compiler/src/lexer.rs` on all 349 corpus files |
| `tokdump.snd` | done | Prints the RFC-0020 §6.1 token dump of stdin; compared with the Rust dump by `compiler/tests/selfhost_lexer.rs` |
| `*_test.snd` | done | Rule-by-rule tests of each file, run with `sond test` |

## Tokens

`tokenize(src: *Bytes) -> *Vec` returns four words per token:

- `tok_kind(t, i)`: one of the `TK_*` constants;
- `tok_val(t, i)`: the integer of `TK_INT` (character literals included), 1 or 0 for `TK_BOOL`,
  or, for `TK_IDENT`, `TK_STR` and `TK_DECIMAL`, a `*Bytes` read with `tok_text(t, i)` (the name,
  the unescaped bytes, the decimal lexeme);
- `tok_line(t, i)`, `tok_col(t, i)`: the 1-based position, columns counted in characters.

On an error the tokens read so far are returned. A caller that must know runs `lexer_new` and
`lexer_run` itself and reads the `Lexer`'s `err` (`LX_ERR_CHAR` with `err_line`/`err_col`, or
`LX_ERR_NUMBER` for an integer literal that does not fit).

## Running

```
sond test lib/compiler/lexer_test.snd
sh ci/selfhost.sh        # in a debian:trixie container: every self-hosting check
```
