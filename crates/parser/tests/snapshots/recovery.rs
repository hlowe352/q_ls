//! Recovery: what the parser makes of an unclosed bracket, and that it
//! goes on to the next statement.

use q_parser::parse;

/// Missing closers, with each error and the text it spans: the error sits
/// on the token after the gap, which isn't consumed when an open construct
/// expects it (`{f[a;b}`: the lambda keeps its `}`), or, at a column-0
/// line, on the opener (`x:(1` then `g:1`), so the next line stays top
/// level.
#[rustfmt::skip]
pub(crate) const RECOVERY: &[(&str, &[(&str, &str)])] = &[
    ("{f[a;b}\ng:1", &[("expected RBracket", "}")]),
    ("{f[1;2+}\ng:1", &[("expected RBracket", "}")]),
    ("{[a}\ng:1", &[("expected RBracket", "}")]),
    ("{(a;b}\ng:1", &[("expected RParen", "}")]),
    ("{(}\ng:1", &[("expected RParen", "}")]),
    ("{select[}\ng:1", &[("a query needs `from` and a table", "select"), ("expected RBracket", "}")]),
    ("{([a:1;b:2}\ng:1", &[("expected RBracket", "}"), ("expected RParen", "}")]),
    ("f:{[a;b\n  a}\ng:1", &[("expected RBracket", "}")]),
    ("f:{[a;b\n  a+b}\ng:1", &[("expected RBracket", "}")]),
    ("x:(1;2]\ng:1", &[("expected RParen", "]")]),          // a stray `]` is consumed
    // A column-0 line cuts off every open bracket: q signals at the innermost.
    ("x:(1\ng:1", &[("a column-0 line starts a new statement, so this `(` never closes", "(")]),
    ("{f[a;b\ng:1", &[("a column-0 line starts a new statement, so this `[` never closes", "[")]),
    ("f:{[x]\n x+1\n}\ng:1", &[("a column-0 line starts a new statement, so this `{` never closes", "{")]),
    ("x:(1;f[\n2])\ng:1", &[("a column-0 line starts a new statement, so this `[` never closes", "[")]),
    // ...a query too, and that line's closers close nothing.
    ("x:(select a\nfrom t)\ng:1", &[("a column-0 line starts a new statement, so this `(` never closes", "("), ("a query needs `from` and a table", "select")]),
];

#[test]
fn recovery() {
    for (src, want) in RECOVERY {
        let p = parse(src);
        let errors: Vec<_> = p
            .errors
            .iter()
            .map(|e| (e.message.as_str(), &src[e.offset..e.offset + e.len]))
            .collect();
        assert_eq!(errors, *want, "{src:?}");
        let last = p.syntax().children().last().map(|n| n.to_string());
        assert_eq!(last.as_deref(), Some("g:1"), "{src:?}");
    }
}

/// `"a" 32` must not loop forever trying to build a vector.
#[test]
fn strings_beside_numbers_terminate() {
    let _ = parse(r#"f["a" 32 "b"]"#);
}
