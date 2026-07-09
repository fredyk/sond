// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
use super::*;

#[test]
fn tokenizes_an_integer() {
    assert_eq!(tokenize("42"), vec![Token::Int(42)]);
}

#[test]
fn tokenizes_string_escapes() {
    // `\n`, `\t` and `\"` become the real characters, not two-char literals.
    assert_eq!(tokenize("\"a\\nb\""), vec![Token::Str("a\nb".to_string())]);
    assert_eq!(tokenize("\"x\\ty\""), vec![Token::Str("x\ty".to_string())]);
}

#[test]
fn tokenizes_a_char_literal() {
    // 'A' == 65, '0' == 48, '\n' == 10, code points as integers.
    assert_eq!(tokenize("'A'"), vec![Token::Int(65)]);
    assert_eq!(tokenize("'0'"), vec![Token::Int(48)]);
    assert_eq!(tokenize("'\\n'"), vec![Token::Int(10)]);
}

#[test]
fn tokenizes_a_hex_literal() {
    // Systems code is full of hex (ports, addresses, masks): 0x3F8 == 1016.
    assert_eq!(tokenize("0x3F8"), vec![Token::Int(1016)]);
    assert_eq!(tokenize("0xff"), vec![Token::Int(255)]);
    assert_eq!(tokenize("0X10"), vec![Token::Int(16)]);
    // Full 64-bit masks keep their bit pattern (0xFFF...F -> -1).
    assert_eq!(tokenize("0xFFFFFFFFFFFFFFFF"), vec![Token::Int(-1)]);
    assert_eq!(
        tokenize("0x000FFFFFFFFFF000"),
        vec![Token::Int(0x000FFFFFFFFFF000)]
    );
}

#[test]
fn skips_whitespace() {
    // No newline here, so no implicit `;`: this test isolates whitespace.
    assert_eq!(tokenize("  42\t 7"), vec![Token::Int(42), Token::Int(7)]);
}

#[test]
fn tokenizes_an_identifier() {
    assert_eq!(
        tokenize("tax_base"),
        vec![Token::Ident("tax_base".to_string())]
    );
}

#[test]
fn identifier_with_accents() {
    // RFC-0001 §3.4: identifiers support Unicode (accents, n-with-tilde). Sond source
    // can be written in any language.
    assert_eq!(
        tokenize("tâche données"),
        vec![
            Token::Ident("tâche".to_string()),
            Token::Ident("données".to_string()),
        ]
    );
}

#[test]
fn distinguishes_keywords_from_identifiers() {
    assert_eq!(
        tokenize("let fn letter"),
        vec![
            Token::Let,
            Token::Fn,
            // `letter` is NOT the keyword `let`: it is an identifier.
            Token::Ident("letter".to_string()),
        ]
    );
}

#[test]
fn tokenizes_operators_and_delimiters() {
    assert_eq!(
        tokenize("= + ( ) { } , : ->"),
        vec![
            Token::Eq,
            Token::Plus,
            Token::LParen,
            Token::RParen,
            Token::LBrace,
            Token::RBrace,
            Token::Comma,
            Token::Colon,
            Token::Arrow,
        ]
    );
}

#[test]
fn skips_line_comments() {
    // RFC-0002 §3.2: `//` comments run to end of line. The comment content
    // is dropped, but the line still terminates its statement, so an
    // implicit `;` is inserted after `42` (Go semantics).
    assert_eq!(
        tokenize("42 // this is a comment\n7"),
        vec![Token::Int(42), Token::Semicolon, Token::Int(7)]
    );
}

#[test]
fn tokenizes_a_decimal() {
    // Stored as the raw lexeme to preserve exact precision (Money ≠ f64).
    assert_eq!(tokenize("0.00"), vec![Token::Decimal("0.00".to_string())]);
    assert_eq!(tokenize("3.14"), vec![Token::Decimal("3.14".to_string())]);
}

#[test]
fn integer_stays_integer_without_a_dot() {
    // `42` alone is an Int, not a Decimal.
    assert_eq!(tokenize("42"), vec![Token::Int(42)]);
}

#[test]
fn tokenizes_a_string() {
    assert_eq!(tokenize("\"hello\""), vec![Token::Str("hello".to_string())]);
}

#[test]
fn tokenizes_a_sond_fragment() {
    // `let base = 42`: a real end-to-end Sond fragment.
    assert_eq!(
        tokenize("let base = 42"),
        vec![
            Token::Let,
            Token::Ident("base".to_string()),
            Token::Eq,
            Token::Int(42),
        ]
    );
}

#[test]
fn inserts_implicit_semicolon_at_end_of_line() {
    // RFC-0002 §3.5: a `;` is inserted when a line ends in a token that can
    // terminate a statement (here, an integer literal).
    assert_eq!(
        tokenize("let x = 42\nlet y = 7\n"),
        vec![
            Token::Let,
            Token::Ident("x".to_string()),
            Token::Eq,
            Token::Int(42),
            Token::Semicolon,
            Token::Let,
            Token::Ident("y".to_string()),
            Token::Eq,
            Token::Int(7),
            Token::Semicolon,
        ]
    );
}

#[test]
fn no_semicolon_after_a_trailing_operator() {
    // A line ending in an operator is a continuation: no implicit `;`.
    assert_eq!(
        tokenize("let x = 1 +\n2"),
        vec![
            Token::Let,
            Token::Ident("x".to_string()),
            Token::Eq,
            Token::Int(1),
            Token::Plus,
            Token::Int(2),
        ]
    );
}

#[test]
fn tokenizes_comparison_operators() {
    assert_eq!(
        tokenize("== != < > <= >="),
        vec![
            Token::EqEq,
            Token::Ne,
            Token::Lt,
            Token::Gt,
            Token::Le,
            Token::Ge,
        ]
    );
}

#[test]
fn tokenizes_brackets_dot_and_arithmetic() {
    assert_eq!(
        tokenize("[ ] . - * /"),
        vec![
            Token::LBracket,
            Token::RBracket,
            Token::Dot,
            Token::Minus,
            Token::Star,
            Token::Slash,
        ]
    );
}

#[test]
fn tokenizes_contract_keywords() {
    assert_eq!(
        tokenize("requires ensures effects in implies and or ! return"),
        vec![
            Token::Requires,
            Token::Ensures,
            Token::Effects,
            Token::In,
            Token::Implies,
            Token::Ident("and".into()),
            Token::Ident("or".into()),
            Token::Not,
            Token::Return,
        ]
    );
}

#[test]
fn tokenizes_boolean_literals() {
    assert_eq!(
        tokenize("true false"),
        vec![Token::Bool(true), Token::Bool(false)]
    );
}

#[test]
fn tokenizes_a_contract_line() {
    // `tax_base >= 0.00`: a real requires clause line.
    assert_eq!(
        tokenize("tax_base >= 0.00"),
        vec![
            Token::Ident("tax_base".to_string()),
            Token::Ge,
            Token::Decimal("0.00".to_string()),
        ]
    );
}

#[test]
fn no_semicolon_after_open_brace_or_blank_lines() {
    // `{` at end of line does not terminate a statement; blank lines do not
    // stack semicolons.
    assert_eq!(
        tokenize("fn f() {\n\n42\n}"),
        vec![
            Token::Fn,
            Token::Ident("f".to_string()),
            Token::LParen,
            Token::RParen,
            Token::LBrace,
            Token::Int(42),
            Token::Semicolon,
            Token::RBrace,
        ]
    );
}

#[test]
fn rejects_a_character_it_does_not_know() {
    // A character with no meaning in Sond must stop the build, not vanish. Silently dropping it
    // is how a stray symbol became part of an expression that swallowed the declaration after it,
    // with the compiler reporting nothing at all.
    //
    // The refusal is a structured position, not a bare sentence: it is the only form a driver
    // can translate into the file and line the author actually wrote.
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    let err = std::panic::catch_unwind(|| tokenize("$"))
        .expect_err("a character with no meaning must stop the build");
    std::panic::set_hook(prev);
    let p = err
        .downcast_ref::<LexPanic>()
        .expect("the refusal must carry the character and its position");
    assert_eq!(p.ch, '$');
    assert_eq!((p.line, p.col), (1, 1), "first character of the first line");
    assert!(p.to_string().contains("unexpected character"));
}

#[test]
fn an_attribute_lexes_into_its_own_tokens() {
    // `#` opens a top-level attribute, `#[feature(NAME)]`. The lexer's job is to turn it into
    // tokens: never to silently drop it (the `#[no_main]`-copied-from-Rust bug) and no longer
    // to refuse it: whether the attribute is one Sond understands is the parser's call, which
    // rejects anything but `feature` with a message that names the offending attribute.
    assert_eq!(
        tokenize("#[no_main]"),
        vec![
            Token::Hash,
            Token::LBracket,
            Token::Ident("no_main".to_string()),
            Token::RBracket,
        ],
        "a `#[..]` attribute tokenizes rather than vanishing or refusing"
    );
}

#[test]
fn spawn_is_a_keyword() {
    // `spawn f()` starts a thread (RFC-0010 Layer B), so `spawn` is a keyword and
    // must not lex as an ordinary identifier.
    assert_eq!(tokenize("spawn"), vec![Token::Spawn]);
}

#[test]
fn tokenize_located_reports_the_line_of_each_token() {
    // Line tracking is the foundation of the --debug checkpoint and of source-pointing diagnostics.
    let (tokens, lines, _cols) = tokenize_located("let x = 1\nlet y = 2\n");
    assert_eq!(tokens.len(), lines.len(), "one line per token");
    // First `let` is on line 1, the second `let` is on line 2.
    let let_lines: Vec<u32> = tokens
        .iter()
        .zip(&lines)
        .filter(|(t, _)| matches!(t, Token::Let))
        .map(|(_, &l)| l)
        .collect();
    assert_eq!(let_lines, vec![1, 2], "the two `let`s are on lines 1 and 2");
}

#[test]
fn tokenize_located_reports_the_column_of_each_token() {
    // A parse error must say "column 26" of the line, not just the line: the whole file of a
    // `if` can fit on one line, and "go look at line 1" says nothing then.
    let src = "fn main() -> i64 { if a == 1; }";
    let (tokens, lines, cols) = tokenize_located(src);
    assert_eq!(
        tokens.len(),
        cols.len(),
        "one column per token, as per line"
    );
    assert!(lines.iter().all(|l| *l == 1), "every token is on line 1");
    let semi = tokens
        .iter()
        .position(|t| *t == Token::Semicolon)
        .expect("the explicit `;` is a token");
    assert_eq!(cols[semi] as usize, src.find(';').unwrap() + 1);
    assert_eq!(cols[0], 1, "the first token sits at column 1");
    assert_eq!(
        cols[tokens.len() - 1],
        src.find('}').unwrap() as u32 + 1,
        "the closing brace sits at its own column"
    );
    // Columns count CHARACTERS, not bytes: Sond identifiers may carry accents.
    let uni = tokenize_located("let donnée = 0x3F8 // àccented\nx = naïve");
    // `0x3F8` starts at character column 14 of line 1.
    let hex = uni
        .0
        .iter()
        .position(|t| matches!(t, Token::Int(v) if *v == 1016))
        .expect("the hex literal is there");
    assert_eq!((uni.1[hex], uni.2[hex]), (1, 14), "line and column of the hex token");
    // `naïve` sits at character column 5 of line 2.
    let naive = uni.0.iter().position(|t| matches!(t, Token::Ident(w) if w == "naïve")).unwrap();
    assert_eq!((uni.1[naive], uni.2[naive]), (2, 5), "column counts characters");
}

#[test]
fn an_implicit_semicolon_at_end_of_line_sits_where_the_line_ends() {
    // Statements are newline-terminated: the inserted `;` has no character under it, and its
    // honest position is the column the line ends at (one past the last character).
    let (tokens, lines, cols) = tokenize_located("let x = 1\n");
    let semi = tokens
        .iter()
        .position(|t| *t == Token::Semicolon)
        .expect("newline-terminated statement got its implicit `;`");
    assert_eq!((lines[semi], cols[semi]), (1, 10));
}

#[test]
fn par_is_a_keyword() {
    // `par a() ~~ b()` runs peers concurrently (RFC-0008 §5.1a), so `par` is a keyword.
    assert_eq!(tokenize("par"), vec![Token::Par]);
}

#[test]
fn double_tilde_is_one_token_distinct_from_bitwise_not() {
    // `~~` is the `par` peer delimiter, a single two-character token, NOT two `~`. A lone
    // `~` stays bitwise-NOT, so the two never collide.
    assert_eq!(tokenize("~~"), vec![Token::TildeTilde]);
    assert_eq!(tokenize("~"), vec![Token::Tilde]);
    // Adjacent to operands: `a ~~ b` is [ident, ~~, ident], and `~a` stays a prefix `~`.
    assert_eq!(
        tokenize("a ~~ b"),
        vec![
            Token::Ident("a".to_string()),
            Token::TildeTilde,
            Token::Ident("b".to_string()),
        ]
    );
}

#[test]
fn a_block_comment_is_skipped() {
    // RFC-0001 §3.2: `/* .. */` sits anywhere a space may.
    assert_eq!(tokenize("1 /* one * two / three */ + 2"), vec![Token::Int(1), Token::Plus, Token::Int(2)]);
}

#[test]
fn a_block_comment_does_not_nest() {
    // The first `*/` closes it, as in C and Go: the `2` after it is code.
    assert_eq!(tokenize("/* a /* b */ 2"), vec![Token::Int(2)]);
}

#[test]
fn a_block_comment_over_several_lines_ends_the_line_it_started_on() {
    // Go's rule: a comment that contains a newline acts like one, so the statement before it ends.
    assert_eq!(tokenize("1 /* a\nb */ 2"), vec![Token::Int(1), Token::Semicolon, Token::Int(2)]);
    // On one line it is only a space.
    assert_eq!(tokenize("1 /* a */ 2"), vec![Token::Int(1), Token::Int(2)]);
}

#[test]
fn an_unterminated_block_comment_is_refused_where_it_opens() {
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    let err = std::panic::catch_unwind(|| tokenize("1\n  /* never closed\n2"))
        .expect_err("an unterminated block comment must stop the build");
    std::panic::set_hook(prev);
    let p = err.downcast_ref::<LexPanic>().expect("a positioned refusal");
    assert_eq!((p.line, p.col), (2, 3), "where the comment opens");
    assert!(p.message().contains("unterminated block comment"), "{}", p.message());
}

#[test]
fn a_triple_quoted_string_is_raw_and_may_span_lines() {
    // RFC-0001 §3.5: `"""..."""`, no escapes, a lone `"` is text, and its newlines insert no `;`.
    assert_eq!(
        tokenize("\"\"\"a \"b\"\n\\n c\"\"\" 7"),
        vec![Token::Str("a \"b\"\n\\n c".to_string()), Token::Int(7)]
    );
    assert_eq!(tokenize("\"\"\"\"\"\""), vec![Token::Str(String::new())]);
}

#[test]
fn an_unterminated_triple_quoted_string_is_refused() {
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    let err = std::panic::catch_unwind(|| tokenize("x \"\"\"abc\"\""))
        .expect_err("an unterminated triple-quoted string must stop the build");
    std::panic::set_hook(prev);
    let p = err.downcast_ref::<LexPanic>().expect("a positioned refusal");
    assert_eq!((p.line, p.col), (1, 3));
    assert!(p.message().contains("unterminated triple-quoted string"), "{}", p.message());
}

#[test]
fn plus_plus_is_one_token() {
    assert_eq!(
        tokenize("\"a\" ++ \"b\" + 1"),
        vec![Token::Str("a".into()), Token::PlusPlus, Token::Str("b".into()), Token::Plus, Token::Int(1)]
    );
}

#[test]
fn and_and_or_are_plain_words() {
    // `and`/`or` gave way to `&&`/`||`: the lexer reads them as names, and the parser refuses
    // them where an operator would go.
    assert_eq!(
        tokenize("and or"),
        vec![Token::Ident("and".into()), Token::Ident("or".into())]
    );
}

#[test]
fn iface_and_port_are_plain_words() {
    // `iface` gave way to `port`, and `port` is a keyword only where a declaration starts
    // (`port Name {`), which the parser decides: the lexer reads both as names.
    assert_eq!(
        tokenize("iface port"),
        vec![Token::Ident("iface".into()), Token::Ident("port".into())]
    );
}
