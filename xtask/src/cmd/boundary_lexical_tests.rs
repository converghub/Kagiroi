#[test]
fn lexical_scan_preserves_explicit_literal_comment_and_identifier_boundaries() {
    for literal in [
        "\"hidden /*text*/ \\\"quoted\\\"\nnext\"",
        "r###\"hidden \"# //text\nnext\"###",
        "'é'",
        "'💠'",
        "'\\x7f'",
        "'\\u{10_ffff}'",
        "'\\''",
        "/* outer\n/* inner */ tail */",
        "/* unterminated\nnested /*",
        "\"unterminated\n",
        "r##\"unterminated\n",
    ] {
        let source = format!("left {literal}");
        let expected = format!(
            "left {}",
            literal
                .bytes()
                .map(|b| if b == b'\n' { '\n' } else { ' ' })
                .collect::<String>()
        );
        assert_eq!(
            super::rust_code_without_comments_and_strings(&source),
            expected
        );
        assert_eq!(super::rust_lexical_tokens(&source), ["left"]);
    }
    assert_eq!(
        super::rust_code_without_comments_and_strings("a/*x*/b//y\nc"),
        "a     b   \nc"
    );
    assert_eq!(super::rust_lexical_tokens("a/*x*/b//y\nc"), ["a", "b", "c"]);
    assert_eq!(
        super::rust_lexical_tokens("r#type<'a, '_>(b'x', br#\"x\"#)"),
        [
            "type", "<", "'", "a", ",", "'", "_", ">", "(", "b", ",", ")"
        ]
    );
    assert_eq!(
        super::rust_code_without_comments_and_strings("br#\"x\"# b'x'"),
        "b       b   "
    );
    // Preserve the existing byte-token projection for non-ASCII syntax.
    assert_eq!(super::rust_lexical_tokens("é"), ["Ã", "©"]);
    assert_eq!(
        super::rust_code_without_comments_and_strings("é\r\n"),
        "é\r\n"
    );
    assert_eq!(
        super::rust_lexical_tokens("'a label: 'static 'ab'"),
        ["'", "a", "label", ":", "'", "static", "'", "ab", "'"]
    );
}
