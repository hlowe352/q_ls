//! CST shape tests. `SNAPSHOTS` pins the *exact* tree (non-trivia tokens
//! only) so grammar changes cannot silently alter adverb/vector structure;
//! `SHAPES` checks for the presence/absence of node kinds.

mod common;

use q_parser::SyntaxKind::{self, DslLine, Exit, SystemCmd};
use q_parser::{MAX_NESTING, SyntaxNode, parse};
use rowan::NodeOrToken;
use std::fmt::Write as _;

fn dump(node: &SyntaxNode) -> String {
    fn go(out: &mut String, node: &SyntaxNode, depth: usize) {
        writeln!(out, "{}{:?}", "  ".repeat(depth), node.kind()).unwrap();
        for child in node.children_with_tokens() {
            match child {
                NodeOrToken::Node(n) => go(out, &n, depth + 1),
                NodeOrToken::Token(t) if !t.kind().is_trivia() => {
                    let indent = "  ".repeat(depth + 1);
                    writeln!(out, "{indent}{:?} {:?}", t.kind(), t.text()).unwrap();
                }
                NodeOrToken::Token(_) => {}
            }
        }
    }
    let mut out = String::new();
    go(&mut out, node, 0);
    out.trim().to_string()
}

/// Parse `src`, asserting no parse errors, and return its tree dump.
fn tree(src: &str) -> String {
    let p = parse(src);
    assert!(p.errors.is_empty(), "errors for {src:?}: {:?}", p.errors);
    dump(&p.syntax())
}

/// Number of top-level statements in `src`, which must parse cleanly.
fn count_stmts(src: &str) -> usize {
    tree(src);
    parse(src).syntax().children().count()
}

#[test]
fn snapshots() {
    for (src, expected) in SNAPSHOTS {
        assert_eq!(tree(src), *expected, "snapshot mismatch for {src:?}");
    }
}

#[test]
fn shapes() {
    for (src, present, absent) in SHAPES {
        let dump = tree(src);
        for kind in *present {
            assert!(dump.contains(kind), "{src:?}: expected {kind}:\n{dump}");
        }
        for kind in *absent {
            assert!(!dump.contains(kind), "{src:?}: unexpected {kind}:\n{dump}");
        }
    }
}

/// Sources and how many top-level statements each holds: an indented line
/// continues a statement, a column-0 line starts a new one, whatever it
/// starts with (checked against q 4.1).
#[rustfmt::skip]
const STATEMENT_COUNTS: &[(&str, usize)] = &[
    ("f x\n    +y", 1), ("f x\ng y", 2), ("b:til 3\n[1]", 2), ("c:{x}\n'[f;g]", 2),
    ("d:1\n,[2;3]", 2), ("e:1\n -1", 1), ("x:1\n/\nblock\nstuff\n\\\ny:2\n", 2),
    ("x:1\nk)1\n -x\nz:1", 3),
    ("x:1\n\ry:2", 2), ("x:1\n\r y:2", 2),     // a bare `\r` indents no line
];

#[test]
fn statement_boundaries() {
    for (src, want) in STATEMENT_COUNTS {
        assert_eq!(count_stmts(src), *want, "{src:?}");
    }
    assert!(
        tree("select a from (select b from t)")
            .matches("SelectExpr")
            .count()
            >= 2
    );
}

/// Non-trivia source text: what the parser treats as code.
fn code(src: &str) -> String {
    let p = parse(src);
    let root = p.syntax();
    let toks = root
        .descendants_with_tokens()
        .filter_map(NodeOrToken::into_token);
    toks.filter(|t| !t.kind().is_trivia())
        .map(|t| t.text().to_string())
        .collect()
}

/// Sources, text that must be code and text that must not. Each checked
/// against q 4.1: a column-0 `\` line outside a block comment ends the
/// script; `/`…`\` blocks, indented `\`, and `\ foo` don't.
const COMMENTS: &[(&str, &[&str], &[&str])] = &[
    ("a:1\n\\\n/note\nb:2\n", &["a:1"], &["b:2", "note"]),
    (
        "a:1\n\\\nb:2\n/\nc:3\n\\\nd:4\n",
        &["a:1"],
        &["b:2", "c:3", "d:4"],
    ),
    ("a:1\n\\   \nb:2\n", &["a:1"], &["b:2"]),
    ("a:1\n/\nb:2\n\\\nc:3\n", &["a:1", "c:3"], &["b:2"]),
    ("a:1\n\t\\\nb:2\n", &["a:1", "b:2"], &[]),
    ("a:1\n\\ foo\nb:2\n", &["a:1", "b:2"], &[]),
    // q never reads past an exit.
    ("a:1\n\\\\\nb:(\n", &["a:1"], &["b:("]),
    ("a:1\nk)\\\\\nb:(\n", &["a:1"], &["b:("]),
    ("a:1\n\\\\ x\n 2\nc:)\n", &["a:1"], &["c:)"]),
    // `/` comments only at line start or after whitespace; a block opens
    // and closes only on column-0 `/` and `\\` lines.
    ("f:+/\ng:1", &["f:+/", "g:1"], &[]),
    ("x f/ y", &["xf/y"], &[]),
    ("e:1//c", &["//c"], &[]),
    ("d:\"a /b\"", &["/b"], &[]),
    ("b:1 2 3 / note", &["b:123"], &["note"]),
    ("/note\nx", &["x"], &["note"]),
    (" /\nx", &["x"], &[]),
    ("/\nnote\n \\\nmore\n\\\nx", &["x"], &["note", "more"]),
    ("/\t\nnote\n\\\t\nx", &["x"], &["note"]),
];

#[test]
fn comments_and_terminator() {
    for (src, live, dead) in COMMENTS {
        let code = code(src);
        for s in *live {
            assert!(
                code.contains(s),
                "{src:?}: {s} should be code, got {code:?}"
            );
        }
        for s in *dead {
            assert!(
                !code.contains(s),
                "{src:?}: {s} should be ignored, got {code:?}"
            );
        }
    }
}

#[test]
fn qsql_clause_lists() {
    use q_parser::SyntaxKind;
    let find = |src: &str, kind| {
        let p = parse(src);
        assert!(p.errors.is_empty(), "errors for {src:?}: {:?}", p.errors);
        p.syntax().descendants().find(|n| n.kind() == kind).unwrap()
    };
    // `from` must end the column list, not be juxtaposed into it.
    for src in ["select a from t", "update a:1 from t"] {
        let cols = find(src, SyntaxKind::ColumnList).text().to_string();
        assert!(
            !cols.contains("from"),
            "{src:?}: `from` leaked into {cols:?}"
        );
    }
    // Commas separate columns / conditions rather than acting as join.
    let cols = find("select a:b+c,d:e*f from t", SyntaxKind::ColumnList);
    assert_eq!(cols.children().count(), 2, "{cols:#?}");
    let conds = find("select a from t where d>0,e<1", SyntaxKind::WhereClause);
    assert_eq!(conds.children().count(), 2, "{conds:#?}");
}

/// Each input of the one-error tables has exactly one error, spanning its
/// listed text.
#[test]
fn error_spans() {
    for (src, item) in BAD_VECTORS
        .iter()
        .chain(BUILTIN_ASSIGNS)
        .chain(NESTED_QUERIES)
        .chain(COLON_OPERANDS)
        .chain(COLUMN_TARGETS)
        .chain(CUT_SHORT)
        .chain(DELETE_COLUMNS)
        .chain(PARAM_SLOTS)
        .chain(RETURNS)
        .chain(UNASSIGNABLE)
        .chain(READ_ONLY)
        .chain(ENTRY_NAMES)
        .chain(TOO_MANY_PARAMS)
        .chain(SIGNED_WORDS)
        .chain(DUPLICATE_NAMES)
    {
        let p = parse(src);
        let spans: Vec<_> = p
            .errors
            .iter()
            .map(|e| &src[e.offset..e.offset + e.len])
            .collect();
        assert_eq!(spans, [*item], "{src:?}: {:?}", p.errors);
    }
}

/// A system command starts a new statement, so an open bracket can't take
/// one.
const COMMANDS_IN_BRACKETS: &[&str] = &["(\n\\l file.q)", "f[\n\\l file.q]"];

/// System commands where a statement can start.
const COMMANDS: &[&str] = &[
    "f\\",
    "\\l file.q",
    "x:1\n\\l file.q",
    "x:1\n\\d .\n y:2\nz:3",        // q joins ` y:2` to `\d .`
    "x:1\n\\d .\n/ c\n\n y:2\nz:3", // across comment and blank lines
    "x:1\n\\d .\n/ c\nz:3",         // but not before a column-0 line
];

/// Each column-0 system command's or `k)` / `p)` line's kind and text,
/// with the lines q joins to it: the indented lines up to the next column-0
/// line of code, and any blank or comment lines between (`\c 20 80` then
/// ` 100` is `'domain`). q exits at `\\` alone with no line joined, or
/// before a blank and more text; `\\` with a line joined is a shell command.
#[rustfmt::skip]
const JOINED_LINES: &[(&str, SyntaxKind, &str)] = &[
    ("\\c 20 80\n 100\nx:1", SystemCmd, "\\c 20 80\n 100"),
    ("\\c 20 80\n\t100", SystemCmd, "\\c 20 80\n\t100"),
    ("\\c 20 80\n 100\n  200\nx", SystemCmd, "\\c 20 80\n 100\n  200"),
    ("\\a\n\n b", SystemCmd, "\\a\n\n b"),                   // a blank line
    ("\\a\n   \n b", SystemCmd, "\\a\n   \n b"),             // ...of blanks
    ("\\a\n\t\n b", SystemCmd, "\\a\n\t\n b"),
    ("\\a\n/ x\n b", SystemCmd, "\\a\n/ x\n b"),             // a comment line
    ("\\a\n / x", SystemCmd, "\\a\n / x"),                     // an indented one is text
    ("\\a\n/\nz\n\\\n b", SystemCmd, "\\a\n/\nz\n\\\n b"),     // a block comment
    ("\\a\n/\n b", SystemCmd, "\\a"),                         // ...never closed
    ("\\a\n/ x\nb", SystemCmd, "\\a"),                       // none after the last
    ("\\a\n  \nb", SystemCmd, "\\a"),
    ("\\a\n\\\n b", SystemCmd, "\\a"),                       // the terminator ends it
    ("\\a\n\\b\n c", SystemCmd, "\\a"),                      // as does a command
    ("\\a\nk)1\n c", SystemCmd, "\\a"),                       // ...or a `k)` line
    ("\\a\r\n b\r\nc", SystemCmd, "\\a\r\n b"),
    ("\\a /x\n b", SystemCmd, "\\a /x\n b"),                 // no comment in a command
    ("\\\\", Exit, "\\\\"),
    ("\\\\ ", Exit, "\\\\ "),
    ("\\\\\n 1", SystemCmd, "\\\\\n 1"),
    ("\\\\ \n 1", SystemCmd, "\\\\ \n 1"),                   // a trailing blank is none
    ("\\\\ x\n 1", Exit, "\\\\ x\n 1"),                    // `\\ x` exits, joined or not
    ("\\\\\t1\n 1", Exit, "\\\\\t1\n 1"),
    ("\\\\\recho\nx", Exit, "\\\\\recho"),                  // a bare `\r` is a blank
    ("\\\\\r\r\n", Exit, "\\\\"),
    ("\\a\r\r\nx", SystemCmd, "\\a"),
    ("p)1\n\n/ c\n x\nz", DslLine, "p)1\n\n/ c\n x"),
];

#[test]
fn joined_lines() {
    for (src, kind, text) in JOINED_LINES {
        let command = parse(src)
            .syntax()
            .descendants_with_tokens()
            .filter_map(NodeOrToken::into_token)
            .find(|t| matches!(t.kind(), SystemCmd | Exit | DslLine));
        let got = command.map(|t| (t.kind(), t.text().to_string()));
        assert_eq!(got, Some((*kind, (*text).to_string())), "{src:?}");
    }
}

/// A select column and a group can't share a name (q 4.1), with the item
/// the error spans.
#[rustfmt::skip]
const DUPLICATE_NAMES: &[(&str, &str)] = &[
    ("select a by a from t", "a"),
    ("select x:b by y,x:c from t", "x:c"),
    ("select sym, px:avg price by sym from trade", "sym"),
    ("select avg price by price from t", "price"), // a derived name
    ("select a by\n  / note\n  a from t", "a"),    // past a comment
    ("select a,:b by a from t", "a"),              // `,:` separates columns
    ("select (a):b by a from t", "a"),             // a parenthesised name
    ("select f[a] by a from t", "a"),              // a call's last argument
    ("select ([] c:a) by a from t", "a"),          // a table's last column
    ("select ([c:a]) by a from t", "a"),           // a dictionary's last entry
];

#[test]
fn diagnostics() {
    let errors =
        |src: &str| -> Vec<String> { parse(src).errors.into_iter().map(|e| e.message).collect() };
    // An unclosed parameter list is one error per missing closer.
    for src in ["{[", "{[a;", "{[a:"] {
        assert_eq!(
            errors(src),
            ["expected RBracket", "expected RBrace"],
            "{src:?}"
        );
    }
    // `"a" 32` must not loop forever trying to build a VectorExpr; errors fine.
    let _ = parse(r#"f["a" 32 "b"]"#);
    for src in COMMANDS_IN_BRACKETS {
        let msgs = errors(src);
        assert!(
            msgs.iter().any(|m| m.contains("starts a new statement")),
            "{src:?}: {msgs:?}"
        );
    }
    for ok in COMMANDS {
        assert!(errors(ok).is_empty(), "{ok:?}: {:?}", errors(ok));
    } // q has no prefix verbs (q 4.1 `parse` rejects each); the error spans
    // the verb term.
    for (src, verb) in PREFIX_VERBS {
        let p = parse(src);
        let spans: Vec<_> = p
            .errors
            .iter()
            .map(|e| &src[e.offset..e.offset + e.len])
            .collect();
        assert_eq!(spans, [*verb], "{src:?}: {:?}", p.errors);
    }
    for ok in [
        "select a,a from t",
        "exec a by a from t",
        "select a by b:a from t",
        "(count):1", // assigns the value `count` names: fails only when run
    ] {
        assert!(errors(ok).is_empty(), "{ok:?}: {:?}", errors(ok));
    }
    for ok in [
        "1 2j",
        "0n 1",
        "0W 1",
        "1 0Ni",
        "1 2 3 0D",
        "12:00 12:00:00",
        "1.5 2",
    ] {
        assert!(errors(ok).is_empty(), "{ok:?}: {:?}", errors(ok));
    }
    for src in INVALID_LITERALS {
        let p = parse(src);
        let spans: Vec<_> = p
            .errors
            .iter()
            .map(|e| &src[e.offset..e.offset + e.len])
            .collect();
        assert_eq!(spans, [*src], "{src:?}: {:?}", p.errors);
    }
    // Bracketed, projected, applied or infix verbs are fine.
    for ok in [
        "(+/)x", "+/[x]", "x+/y", "x f/ y", "x f/ 1 2", "x y/ z", "f:+/", "x in y", "x each",
        "neg x", "x - -1", "'[f;g] x", "$[a;b;c]",
    ] {
        assert!(errors(ok).is_empty(), "{ok:?}: {:?}", errors(ok));
    }
}

/// Missing closers, with each error and the text it spans: the error sits
/// on the token after the gap, which isn't consumed when an open construct
/// expects it (`{f[a;b}`: the lambda keeps its `}`), or, at a column-0
/// line, on the opener (`x:(1` then `g:1`), so the next line stays top
/// level.
#[rustfmt::skip]
const RECOVERY: &[(&str, &[(&str, &str)])] = &[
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

/// `(source, the opener a column-0 line leaves unclosed)`, as q 4.1 signals
/// it, or `None` where q runs the source.
#[rustfmt::skip]
const UNCLOSED_BY_COLUMN0: &[(&str, Option<&str>)] = &[
    ("(1;\nx)", Some("(")),
    ("(1;\n\rx)", Some("(")),
    ("f[\n1]", Some("[")),
    ("f:{[x]\n    x+1\n}", Some("{")),           // a closer too
    ("x:(1;f[\n2])", Some("[")),                  // the innermost
    ("x:(1;\n 2;f[\n3])", Some("[")),
    ("f[1;\n2;\n3\n]", Some("[")),               // reported once
    ("(1;\n2;\n3\n)", Some("(")),
    ("x:`a`b!(1;\n2)", Some("(")),
    ("([]a:1 2;\nb:3 4)", Some("(")),
    ("s:\"a\nb\"", Some("\"a\nb\"")),           // a string's
    ("s:\"a\n\nb\"", Some("\"a\n\nb\"")),
    ("x:(1;\"a\nb\")", Some("(")),               // a string's bracket
    ("f[\"a\nb\"]", Some("[")),
    ("f:{\"a\nb\"}", Some("{")),
    ("f:{\"a\nb\"\n}", Some("{")),                // once
    ("s:\"\n\"", Some("\"\n\"")),               // a one-char string, at its quote
    ("f[\"\n\"]", Some("[")),
    ("x:(1;\"\n\")", Some("(")),
    ("f:{a\n/\n\\\n b}", None),                   // a block comment is no line
    ("f:{a\n/\n\\\nb}", Some("{")),               // ...but what follows it may be
    ("x:(1;\n/\nz\n\\\n 2)", None),
    ("s:\"a\n b\"", None),
    ("s:\"a\n\n b\"", None),
    ("f:{[x]\n    x+1\n  }", None),
    ("f:{a\n\tb}", None),
    ("f:{a\n/ c\n b}", None),                      // comment and blank lines
    ("f:{a\n\n b}", None),
    ("f:{a\n\r\n b}", None),
    ("f:{a /c\n b}", None),
    ("x:1\n(u:1)", None),                         // an opener at column 0
    ("{x+1}", None),
];

#[test]
fn unclosed_by_column0() {
    for (src, want) in UNCLOSED_BY_COLUMN0 {
        let got: Vec<_> = parse(src)
            .errors
            .iter()
            .filter(|e| e.message.starts_with("a column-0 line"))
            .map(|e| &src[e.offset..e.offset + e.len])
            .collect();
        assert_eq!(got, want.iter().copied().collect::<Vec<_>>(), "{src:?}");
    }
}

/// q skips each indented line before a script's first column-0 code,
/// having no statement to join it to, whatever comes between: q-ls reads
/// it as a comment. (Not in the script oracle, whose prelude is code.)
#[test]
fn leading_indented_lines_are_comments() {
    for src in [
        " f[\nb:1",
        " 1+`a\n\n/c\n x\n/\nblock\n\\\n\ty\nb:1",
        " #!x\nb:1",
        "#!x\n a:1\nb:1",
        " \ra:1\nb:1",
        " a:1\r\nb:1",
    ] {
        let p = parse(src);
        let code: Vec<_> = (p.syntax().descendants_with_tokens())
            .filter_map(NodeOrToken::into_token)
            .filter(|t| !t.kind().is_trivia())
            .map(|t| t.text().to_string())
            .collect();
        assert!(
            code == ["b", ":", "1"] && p.errors.is_empty(),
            "{src:?}: {code:?}"
        );
    }
}

/// A k line's statements hold no k line: an indented `k)` is opaque, so
/// however many follow, the parser doesn't recurse into them.
#[test]
fn k_lines_do_not_nest() {
    let src = format!("k){}", "\n k)".repeat(100_000));
    let k_stmts = parse(&src)
        .syntax()
        .descendants()
        .filter(|n| matches!(n.kind(), SyntaxKind::KLine | SyntaxKind::DslStmt))
        .count();
    assert_eq!(k_stmts, 100_001);
}

/// q-ls checks no k code: not even a bracket it leaves open, which q
/// signals on.
#[test]
fn k_lines_are_unchecked() {
    for src in [
        "k)a:-b",
        "k)a:(",
        "k)a:(\nx:1",
        "k)f:{[x\ny:1",
        "k)s:\"a\nb\"",
    ] {
        let errors = parse(src).errors;
        assert!(errors.is_empty(), "{src:?}: {errors:?}");
    }
}

/// q nests brackets at most 100 deep, counting every kind and an empty
/// `[]`, and signals at the 101st opener; the parser skips that bracket
/// rather than recursing into it, so nesting can't overflow its stack.
#[test]
fn nesting_depth() {
    let nest = |n: usize, inner: &str| format!("{}{inner}{}", "(".repeat(n), ")".repeat(n));
    let mixed = |n: usize| {
        let open: String = (0..n).map(|i| ["(", "[", "{"][i % 3]).collect();
        let close: String = (0..n).rev().map(|i| [")", "]", "}"][i % 3]).collect();
        format!("{open}1{close}")
    };
    // `(source, offset of the opener q signals at)`.
    let cases = [
        (nest(100, "1"), None),
        (nest(101, "1"), Some(100)),
        (mixed(100), None),
        (mixed(101), Some(100)),
        (
            format!("{}1{}", "f[".repeat(101), "]".repeat(101)),
            Some(201),
        ),
        (nest(99, "f[]"), None),
        (nest(99, "([]a:1)"), Some(100)),
        (nest(99, "{[x]x}"), Some(100)),
        (nest(5_000, "1"), Some(100)),
        (nest(100, "f[{(1)}]"), Some(101)), // brackets of every kind inside the skipped one
        // A column-0 line cutting off the skipped bracket: still q's one
        // signal, and the closers on that line close nothing.
        (
            format!("{}[1\n]{}", "(".repeat(100), ")".repeat(100)),
            Some(100),
        ),
        (
            format!("{}((1\n)){}", "(".repeat(100), ")".repeat(100)),
            Some(100),
        ),
    ];
    for (src, want) in cases {
        let errors: Vec<_> = parse(&src)
            .errors
            .iter()
            .map(|e| (e.offset, e.len))
            .collect();
        let want: Vec<_> = want.map(|at| (at, 1)).into_iter().collect();
        assert_eq!(errors, want, "{}", &src[..src.len().min(40)]);
    }
}

/// q-ls nests an expression about `MAX_NESTING` deep, whichever way it
/// grows: by recursion (`a+a+…`) or by a chain wrapping a term
/// (`f[1][1]…`). Past it, the rest of the statement is skipped under one
/// error, so a deep chain neither overflows a 2 MB thread nor takes
/// quadratic time.
#[test]
fn expression_depth() {
    let want = format!("q-ls nests an expression at most {MAX_NESTING} deep");
    // The tree's depth, its q-ls errors, and whether every other error is
    // absent; the statement after it must be left alone.
    let check = |src: &str| {
        let src = format!("{src};b");
        let parsed = parse(&src);
        assert_eq!(parsed.syntax().text().to_string(), src);
        let last = parsed.syntax().last_child().unwrap();
        assert_eq!(last.text().to_string(), "b", "{}", &src[src.len() - 30..]);
        let mut stack = vec![(parsed.syntax(), 1)];
        let mut depth = 0;
        while let Some((node, d)) = stack.pop() {
            depth = depth.max(d);
            stack.extend(node.children().map(|c| (c, d + 1)));
        }
        let ours = parsed.errors.iter().filter(|e| e.message == want).count();
        let others: Vec<_> = parsed.errors.iter().filter(|e| e.message != want).collect();
        assert!(others.is_empty(), "{others:?}: {}", &src[src.len() - 30..]);
        (depth, ours)
    };
    let shapes = [
        ("", "a+", "a"),
        ("", "a:", "1"),
        ("{", ": ", "1}"), // in a lambda, where q returns
        ("", "f ", "1"),
        ("f", "[1]", ""),
        ("f", "'", ""),
        ("", "select from ", "t"),
        ("", "-1_", "x"),
        ("g", "[1]", "+a+a"),
    ];
    for (head, link, tail) in shapes {
        let (depth, ours) = check(&format!("{head}{}{tail}", link.repeat(300)));
        assert!(depth > 300 && ours == 0, "{head}{link}…");
        let (depth, ours) = check(&format!("{head}{}{tail}", link.repeat(20_000)));
        assert!(depth <= MAX_NESTING + 1 && ours == 1, "{head}{link}…");
    }
    // Where an atom that opens several levels meets the bound: at most
    // four levels past it, and one error for the statement.
    let tails = [
        "1",
        "1 2",
        "`a`b",
        "(1 2)",
        "f[1 2][1 2]",
        "([k:x]v:x)",
        "([k:1 2]v:1 2)",
        "([k:x])",
        "([]k:x)",
        "select[>a] b from t",
        "select k:x from t",
        "select k:x by g:y from t",
        "exec k:x from t",
        "update k:x from t",
        "delete k from t",
        "a:b:c",
        "{[x]x}",
        "{[x;y]x}",
        "(b+c)+d",
    ];
    for tail in tails {
        for n in MAX_NESTING - 8..=MAX_NESTING + 2 {
            let (depth, ours) = check(&format!("{}{tail}", "a+".repeat(n)));
            assert!(depth <= MAX_NESTING + 4 && ours <= 1, "{n}: {tail}");
        }
    }
    // A cut inside brackets ends at their closer, and in a query at the
    // clause's end.
    for src in [
        format!("g[{}a]", "a+".repeat(3_000)),
        format!("({}a)", "a+".repeat(3_000)),
        format!("select {}a,b from t", "a+".repeat(3_000)),
    ] {
        assert_eq!(check(&src).1, 1);
    }
    // A column-0 line cutting off a skipped bracket: the one error stands
    // for it, and the closers on that line close nothing.
    let src = format!("{}(1\n);b", "a+".repeat(3_000));
    let errors: Vec<_> = parse(&src)
        .errors
        .iter()
        .map(|e| e.message.clone())
        .collect();
    assert_eq!(errors, [want]);
}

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

/// `(source, verb term the prefix-verb error spans)`.
#[rustfmt::skip]
const PREFIX_VERBS: &[(&str, &str)] = &[
    ("-x", "-"), ("+ 1", "+"), ("#x", "#"), ("::x", "::"), ("x - - y", "-"),
    ("x*-y", "-"), ("+/x", "+/"), ("+/1 2 3", "+/"), ("+\\'x", "+\\'"),
    ("f/:\\:x", "f/:\\:"), ("-':x", "-':"), ("f'x", "f'"), ("y/z", "y/"),
    ("set x", "set"), ("setenv 1", "setenv"), (">>x", ">>"), ("<>:x", "<>:"),
    ("0::1", "0::"), ("0:: x", "0::"), ("0::-1", "0::"), (".:x", ".:"), ("f/::x", "f/::"),
    ("'::x", "'::"), ("x'::y", "x'::"),
    ("raze select from each t", "each"), ("select +/price from trade", "+/"),
    ("1: \"hello\"", "1:"), ("{[a] +1}", "+"), ("+/ x", "+/"), ("+//x", "+//"),
    ("+/ -1 2 3", "+/"), ("{x}/ 1 2", "{x}/"),
    // `#!` is a shebang only first in the script; elsewhere `#` then `!`.
    ("3#!4", "!"), ("x#!y", "!"), ("a:1\n#!", "#"),
    // A symbol starts with `_` only touching a symbol: `` `__a `` is `` ` `` `_` `_a`.
    ("`__a", "_"),
];

/// A word that starts like a number but is no literal that takes a sign
/// (a boolean, a byte, a file verb, a bad word) takes the `-` where it
/// would be a sign, after a noun too (`x -1b`, `x -0:`, `x -1a`): q reads
/// the two as one word and rejects it. `INVALID_LITERALS` has some alone,
/// and `SHAPES` and `q_oracle.q` a `-` that subtracts.
#[rustfmt::skip]
const SIGNED_WORDS: &[(&str, &str)] = &[
    ("x -1b", "-1b"), ("1 -11b", "-11b"), ("b -0x01", "-0x01"), ("1 -0x0102", "-0x0102"),
    ("x*-1b", "-1b"), ("f[-0x01]", "-0x01"), ("(-1b)", "-1b"), ("x -01b", "-01b"),
    ("1 -0x", "-0x"), ("(x) -1b", "-1b"), ("\"ab\" -1b", "-1b"), ("`a -1b", "-1b"),
    ("x -0:", "-0:"), ("x -2:", "-2:"), ("x -0::", "-0::"), ("x -1::", "-1::"),
    ("x -0:/", "-0:"), ("f[-2:]", "-2:"), ("x*-0:", "-0:"), ("x -1: y", "-1:"),
    ("x -1a", "-1a"), ("x -9:", "-9:"), ("x -1.5:", "-1.5:"), ("x -1N", "-1N"),
    ("x -0Wg", "-0Wg"), ("x -.0a", "-.0a"), ("(-1.a)", "-1.a"),
];

/// Vectors q rejects, with the item the error spans.
#[rustfmt::skip]
const BAD_VECTORS: &[(&str, &str)] = &[
    ("1j 2", "1j"), ("0Ni 1", "0Ni"), ("1e 2", "1e"), ("1.5 2f 3", "2f"),
    ("1 -1 -344.11f 5999", "-344.11f"), ("2020.01m 1", "2020.01m"), ("5p 2020.01.02", "5p"),
    ("0Ng 1", "0Ng"), ("-0Wd 1", "-0Wd"), ("-0Wd 0Wd", "-0Wd"), ("1 -0Wd", "1"),
    ("12:v 12:00", "12:v"), ("12:30:45:u 12:00", "12:30:45:u"), ("12:30:45.6t 0N", "12:30:45.6t"),
    ("1 2c 3", "2c"), ("1c 0N", "1c"), ("2c 1", "2c"),
    ("1 2s 3", "2s"), ("1s 0N", "1s"), ("2s 1", "2s"),
    // The last item sets the type; an earlier item that doesn't fit it is the error.
    ("12:00 1", "12:00"), ("0D 1", "0D"), ("2000.01.01 1", "2000.01.01"), ("1 2020.01.02", "1"),
    ("1.5 12:00", "1.5"), ("1 2.5 12:00", "2.5"), ("0D10:23 2020.01.02", "0D10:23"),
    ("12:30u 12:00:00", "12:30u"), ("1e5 0D", "1e5"), ("2020.01.13 2020.01m", "2020.01.13"),
    // A word that is no literal fits only a char or symbol vector (#159).
    ("1a 1", "1a"), ("1 1a", "1a"), ("-.5be 2", "-.5be"), ("1a 0N", "1a"), ("1a 0n", "1a"),
    ("1 1a 0N", "1a"), ("1a 1.5: 1c", "1a"), ("2020.01.01 2020.02.30", "2020.02.30"),
];

/// A query inside a column list needs parentheses: q ends the list at the
/// query's own `from` and signals `'from` (q 4.1).
#[rustfmt::skip]
const NESTED_QUERIES: &[(&str, &str)] = &[
    ("select a by select from t from t", "select"), ("select a,select from t from t", "select"),
    ("select a:exec b from u from t", "exec"), ("update a:select from u from t", "select"),
    ("select a+select b from u from t", "select"),
    ("select a,select from t where b in select from u from v", "select"), // reported once
];

/// Lambdas with more than 8 parameter slots, empty ones included (q 4.1
/// signals `'params`), with the parameter list the error spans.
#[rustfmt::skip]
const TOO_MANY_PARAMS: &[(&str, &str)] = &[
    ("{[a;b;c;d;e;f;g;h;i]1}", "[a;b;c;d;e;f;g;h;i]"),
    ("{[a;b;c;d;e;f;g;h;]1}", "[a;b;c;d;e;f;g;h;]"),
    ("f:{[;;;;;;;;] x}", "[;;;;;;;;]"),
];

/// `delete` columns that aren't names (q 4.1 signals `'type`), each with
/// the item the error spans.
#[rustfmt::skip]
const DELETE_COLUMNS: &[(&str, &str)] = &[
    ("delete a where b from t", "a where b"), ("delete a+1 from t", "a+1"), ("delete a b from t", "a b"),
    ("delete (a;b) from t", "(a;b)"), ("delete a:1 from t", "a:1"), ("delete `a from t", "`a"),
];

/// qSQL queries cut short, or with an empty item in a list (q 4.1 signals
/// `'from`, `',` or `'by`), with the keyword or `,` the error spans.
#[rustfmt::skip]
const CUT_SHORT: &[(&str, &str)] = &[
    ("select a from t where ,b", ","), ("select a by ,b from t", ","), ("select a by b,,c from t", ","),
    ("select", "select"), ("select a", "select"), ("select a by b", "select"),
    ("select a from", "from"), ("exec a from", "from"), ("{select a from}", "from"),
    ("select a, from t", ","), ("select a,,b from t", ","), ("select ,a from t", ","),
    ("select a by b, from t", ","), ("select from t where b,", ","),
    ("select from t where", "where"), ("delete a from t where", "where"),
    ("exec a by from t", "by"), ("update a by from t", "by"), ("delete a by b from t", "by"),
    // A column-0 line ends the query: `from` there starts a new statement.
    ("select a\nfrom t", "select"), ("update a:1\nfrom t", "update"), ("exec a\nfrom t", "exec"),
    ("delete a\nfrom t", "delete"), ("select a by b\nfrom t", "select"), ("select\n[1] from t", "select"),
    ("select a from t where b,\nc", ","), ("select from t where a,\n\\l file.q", ","),
];

/// Dictionary and table literal entries named by anything but a name or a
/// bare symbol (q 4.1 signals `'parse`), with the name the error spans.
#[rustfmt::skip]
const ENTRY_NAMES: &[(&str, &str)] = &[
    ("([(a;b):1])", "(a;b)"), ("([a[0]:1])", "a[0]"), ("([a::1])", "a"), ("([]a[0]:1)", "a[0]"),
    ("([k[0]:1]v:2)", "k[0]"), ("([k:1](a;b):2)", "(a;b)"), ("([(`a):1])", "`a"),
    ("([\"a\":1])", "\"a\""), ("([{x}:1])", "{x}"), ("([(a:`j):1])", "a:`j"),
    ("{[([(a;b):`j])] a}", "(a;b)"), ("([a:([b[0]:1])])", "b[0]"), // one error, nested
];

/// Assignments to a lambda or an expression, where q is sure to run them
/// (`'nyi`), with the part the error spans. One q may skip is in
/// `corpus.rs`'s `CLEAN`, with constant targets, which q matches.
#[rustfmt::skip]
const UNASSIGNABLE: &[(&str, &str)] = &[
    ("{x} :1", "{x}"), ("(a+1):3", "a+1"), ("({x} 1):2", "{x} 1"),
    ("(1 2 3)[0]:5", "(1 2 3)[0]"), ("(a[0])[1]:9", "(a[0])[1]"), ("x:0;{x}+:1", "{x}"),
    ("(a;(b;{x})):(1;(2;3))", "{x}"), ("d:`k`j!1 2;(`k`j!(a;{x})):d", "{x}"),
    ("d:`k`j!1 2;({x}!b):d", "{x}"), ("t:([]a:1 2);(select from t):1", "select from t"),
    ("a:1;(a'):1", "a'"), ("a:1 2;(a 0;'`x):1 2", "'`x"), ("a:1;(neg a):1", "neg a"),
    ("count[1]:2", "count[1]"), ("(a;b)+:1", "(a;b)"), ("1+:1", "1"), ("(count)+:1", "count"),
];

/// Assignments to a single-letter member of `.z`, which q computes, where q
/// is sure to run them (`'domain`), with the name the error spans. One in
/// a lambda, and the members q assigns, are in `corpus.rs`'s `CLEAN`.
#[rustfmt::skip]
const READ_ONLY: &[(&str, &str)] = &[
    (".z.p:1", ".z.p"), (".z.K::1", ".z.K"), (".z.p+:1", ".z.p"), (".z.p[0]:1", ".z.p"),
    ("(.z.w):1", ".z.w"), ("a:0;(a;.z.s):1 2", ".z.s"), (".z.g:1", ".z.g"),
];

/// A return outside a lambda, where q is sure to run it (`'nyi`), with the
/// part the error spans. One q may skip (a branch, a view's body) is in
/// `corpus.rs`'s `CLEAN`, and gets a warning in the server.
#[rustfmt::skip]
const RETURNS: &[(&str, &str)] = &[
    (":1", ":1"), ("x:1;:1", ":1"), ("f[:1]", ":1"), ("{x}[:1]", ":1"), ("(:1;2)", ":1"),
    ("`a`b!(:1;2)", ":1"), ("@[{x};:1;{x}]", ":1"), (": : 1", ": : 1"),            // one error for both
    (";a::(:1)", ":1"), ("a ::(:1)", ":1"), (".a::(:1)", ":1"),
    ("x:1;a::(:1)", ":1"), ("(a)::(:1)", ":1"), ("b:a3::(:1)", ":1"), ("f[a4::(:1)]", ":1"), // no view
    ("x:1;\n a::(:1)", ":1"), ("x:1\n ;a::(:1)", ":1"),
    ("$[0b;:1]", ":1"),                                              // `$` with two casts
    ("if[:1b;2]", ":1b"), ("$[:1b;2;3]", ":1b"), ("while[:0b;2]", ":0b"), // a condition runs
    ("if'[0b;:3]", ":3"), ("do'[0;:3]", ":3"), ("while'[0b;:3]", ":3"), ("if/[0b;:3]", ":3"),
    ("$'[1b;2;:3]", ":3"), ("x:1\nif'[0b;\n :3]", ":3"),         // a derived verb runs every argument
    ("select a from t where :b", ":b"),                               // q signals `'type`
    ("x:1\n:1 2 3", ":1 2 3"), ("f[1;\n :2]", ":2"),
];

/// Lambda parameter slots q can't bind (`'nyi`), with the part the error
/// spans: an expression, a `::`, or an item of anything but a name.
#[rustfmt::skip]
const PARAM_SLOTS: &[(&str, &str)] = &[
    ("{[a b:] 1}", "a b:"), ("{[a/] 1}", "a/"), ("{[+/] 1}", "+/"), ("{[a b+] 1}", "a b+"), ("{['a] 1}", "'a"),
    ("{[$[a;b;c]] 1}", "$[a;b;c]"), ("{[select a from t] 1}", "select a from t"),
    ("{[a+1] a}", "a+1"), ("{[a,b] 1}", "a,b"), ("{[a::1] a}", "a::1"), ("{[a::] 1}", "a::"),
    ("{[a+] 1}", "a+"), ("{[(a+1):1] 1}", "a+1"), ("{[(a+1):] 1}", "a+1"),
    ("{[(a;b) c] 1}", "(a;b) c"), ("{[(a;b)[0]] 1}", "(a;b)[0]"), ("{[a[0] b] 1}", "a[0] b"),
    ("{[count a] 1}", "count a"), ("{[{x} a] 1}", "{x} a"), ("{[(a;b+1)] 1}", "b+1"),
    ("{[([a+1])] 1}", "a+1"), ("{[x;(a;neg b)] 1}", "neg b"),
];

/// qSQL columns and groups that name anything but a single column (q 4.1
/// signals `'parse`), with the target the error spans.
#[rustfmt::skip]
const COLUMN_TARGETS: &[(&str, &str)] = &[
    ("select a[0]:b by a from t", "a[0]"), ("select (a;c):b by a from t", "(a;c)"),
    ("select by a[0]:b from t", "a[0]"), ("select by (a;c):b from t", "(a;c)"),
    ("exec a[0]:b from t", "a[0]"), ("exec (a;c):b from t", "(a;c)"),
    ("update a[0]:b from t", "a[0]"), ("update (a;c):b from t", "(a;c)"),
    ("select (a:`j):b from t", "a:`j"), ("select (a b):c from t", "a b"),
    ("select (`a):b from t", "`a"), ("select \"a\":b from t", "\"a\""),
    ("select ([a;b]):c from t", "([a;b])"), ("select a::b from t", "a"),
];

/// A verb's right operand can't be a `:` return (q 4.1 signals `':`).
#[rustfmt::skip]
const COLON_OPERANDS: &[(&str, &str)] = &[
    ("x,\\ :y", ":"), ("x+ :y", ":"), ("x f/ :y", ":"), ("x in :y", ":"), ("a: :b", ":"),
];

/// Assignments q rejects with `'assign`: the target is a builtin (q 4.1).
#[rustfmt::skip]
const BUILTIN_ASSIGNS: &[(&str, &str)] = &[
    ("if:42", "if"), ("count:1", "count"), ("f:{sum:x}", "sum"), ("count::1", "count"),
    ("count+:1", "count"), ("\\d .ns\nsums:0+\\x", "sums"),
];

/// Number-like words q rejects as literals: each is one error token.
#[rustfmt::skip]
const INVALID_LITERALS: &[&str] = &[
    "1.22b", "1.22h", "1.22i", "1.22j", "1e22i", "1e2h", "12e12.33", "1.1.2.3.4",
    "3b", "2032.12.511", "12:42:62346.123", "32D12:3", "0Wg", "1E5", "12:60",
    "0D12:30:", "2000.01.01D12:30:", "0D12:30:45.5:", "1.5:", "2000.01.01:", "1b:", "3:",
    "-0N", "-0Ni", "-0Nd", "-0Ng", "-0nh", "-0nj", "-0nf", "-0np", "-0nd", "-0nt",
    "-2020.01.01", "2020.01.01t", "2020.01.01u", "2020.01.01e", "2020.01.13m", "2360t", "12345678n", "99999999t", "9999.n", "1234567p", "2020.02.30", "1900.02.29", "-2021.02.29d", "2021.02.29D12:00",
    "2021.02.29T12:00", "0000.01.01", "1708.01.01n", "2291.01.01n", "1708.12.31p", "2291.01.01D", "0001.01.01D", "1e-", "1.5e-", "1e-x", "1xc", "1cd", "1xs", "1sx", "0xs", "0Wcd", "3::", "00::", "11::", "12:30::",
    "-1b", "-0x01", "-11b", "-0x0102", "-0b", "-0x2A3", "-0:", "-1::", "-2:", "-1a", "-9:",
    r#""\a""#, r#""\400""#, r#""a\qb""#, "\"a\u{1}b\"",
];

/// `(source, node/token kinds that must appear, kinds that must not)`.
#[rustfmt::skip]
const SHAPES: &[(&str, &[&str], &[&str])] = &[
    // A vector continues across a continuation line (#351).
    ("x:1\n 2", &["VectorExpr"], &["ApplyExpr"]),
    ("x:1a\n 1c", &["VectorExpr"], &["ApplyExpr", "Error"]),
    ("x:(1\n 2 3)", &["VectorExpr"], &["ApplyExpr"]),
    // A symbol starts with `_` only touching a symbol before it; elsewhere
    // `` `_b `` is the null symbol, the verb `_` and `b`.
    ("`a`_b", &["VectorExpr"], &["Underscore"]),
    ("``_", &["VectorExpr"], &["Underscore"]),
    ("`:a`_b", &["VectorExpr"], &["Underscore"]),
    ("`a `_b", &["BinExpr", "Underscore"], &["VectorExpr"]),
    ("x`_a", &["BinExpr", "Underscore"], &["VectorExpr"]),
    ("1+", &["InfixProjection"], &[]),
    ("1+2", &["BinExpr"], &["InfixProjection"]),
    ("a +' b", &["BinExpr", "AdverbExpr"], &[]),
    ("a +/: b", &["BinExpr", "AdverbExpr"], &[]),
    ("x+/", &["InfixProjection", "AdverbExpr"], &["BinExpr"]),
    ("'[f;g]", &["IndexExpr", "VerbExpr"], &[]),
    ("x:'y", &["BinExpr", "AdverbExpr"], &["SignalExpr"]),
    ("'x+1", &["SignalExpr", "BinExpr"], &[]),
    // Brackets with nothing after are a dictionary; with columns, a table.
    ("([a:1;b:2])", &["DictExpr"], &["TableExpr", "TableKeys"]),
    ("([k:1 2] v:3 4)", &["TableExpr", "TableKeys"], &["DictExpr"]),
    ("([]a:1 2)", &["TableExpr"], &["DictExpr", "TableKeys"]),
    // An item ending in `:` only starts a vector, so `1` is not a vector.
    ("1 12:", &["ApplyExpr"], &["VectorExpr"]),
    // Before `from`, `where` is the function: no where clause.
    ("select a where b from t", &["FromClause"], &["WhereClause"]),
    // Only `where` ends a `from` clause: `by` there is a name.
    ("select from t by a", &["FromClause"], &["ByClause"]),
    // `by` ends a `where` clause, and the query applies to the rest.
    ("select from t where b by c", &["ApplyExpr", "WhereClause"], &["ByClause"]),
    // A column-0 `where` starts a new statement; an indented one continues.
    ("select a from t\nwhere b", &["FromClause"], &["WhereClause"]),
    ("select a from t\n where b", &["WhereClause"], &[]),
    ("select a\n by b from t", &["ByClause", "FromClause"], &[]),
    // `0::` is a verb word: infix, with an adverb, or alone.
    ("x 0::1", &["BinExpr"], &["Error"]),
    ("0::/", &["AdverbExpr"], &["Error"]),
    // A `-` after a noun with no space subtracts, from a boolean or byte too.
    ("x-1b", &["BinExpr"], &["Error"]),
    ("x - 1b", &["BinExpr"], &["Error"]),
    ("1 2-1b", &["BinExpr"], &["Error"]),
    ("(x)-0x01", &["BinExpr"], &["Error"]),
    // `':`, `/:`, `\:` and `.:` take any further `:`s as one word.
    ("x .: y", &["BinExpr"], &["Error"]),
    ("f/:::", &["AdverbExpr"], &["Error"]),
    ("f/:/::", &["AdverbExpr"], &["Error"]),
    // Any column-0 `\` line but `\` and exit is one system command
    // (`SystemCmd ` is the token, not its statement).
    ("\\:", &["SystemCmd "], &["Expr", "Error"]),
    ("\\::", &["SystemCmd "], &["Expr", "Error"]),
    ("\\+x", &["SystemCmd "], &["Expr", "Error"]),
    ("\\1 2", &["SystemCmd "], &["Expr", "Error"]),
    ("\\\"a\"", &["SystemCmd "], &["Expr", "Error"]),
    ("\\ ls", &["SystemCmd "], &["Expr", "Error"]),
    ("x:1\n\\_", &["SystemCmd "], &["Error"]),
    ("\\\\x", &["SystemCmd "], &["Expr", "Error"]),
    ("\\\\:", &["SystemCmd "], &["Expr", "Error"]),
    ("\\\\ x", &["Exit"], &["Expr", "Error"]),
    ("x f\\:y", &["EachLeft"], &["SystemCmd"]),
    ("(.:)", &["ParenExpr", "VerbExpr"], &["Error"]),
    ("x[1].:2", &["BinExpr", "IndexExpr"], &["Error"]),
    ("\"a\".::y", &["BinExpr"], &["Error"]),
    // A sign after `.:` makes a literal, as after any verb.
    ("x .:-1", &["BinExpr"], &["Error", "Minus"]),
    // After whitespace, or at a line start, `/::` starts a comment.
    ("x /:: y", &["ExprStmt"], &["EachRight", "\"y\""]),
    ("/:: y", &[], &["EachRight", "ExprStmt"]),
    ("select a by b where c from t", &["ByClause", "FromClause"], &["WhereClause"]),
    // `1e` then `+`: a projection of the real `1e`.
    ("1e+", &["InfixProjection"], &["Error"]),
    // A sign is part of a char's word.
    ("-1c", &["LiteralExpr"], &["ApplyExpr", "VerbExpr"]),
    ("-0Nc", &["LiteralExpr"], &["ApplyExpr", "VerbExpr"]),
    // A verb-valued argument or right operand composes (checked against q).
    ("g f+", &["Composition", "InfixProjection"], &["ApplyExpr"]),
    ("x+y+", &["Composition", "InfixProjection"], &["BinExpr"]),
    ("f g h+", &["Composition"], &["ApplyExpr"]),
    ("x,:+", &["Composition"], &["BinExpr"]),
    ("f x:y+", &["Composition", "BinExpr"], &[]),
    ("f:+/", &["BinExpr"], &["Composition"]),
    ("f::+", &["Composition"], &["BinExpr"]),
    ("g (x+)", &["ApplyExpr"], &["Composition"]),
    ("f[g+]", &["IndexExpr"], &["Composition"]),
    ("'`err", &["SignalExpr"], &[]),
    ("0Nm", &["Month"], &[]),
    ("0Ng", &["Guid"], &[]),
    ("0Nn", &["Timespan"], &[]),
    ("12:30", &["Minute"], &[]),
    ("12:30:45", &["Second"], &[]),
    ("0Nz", &["Datetime"], &[]),
    ("0xABCD", &["ByteList"], &[]),
    ("`:foo.csv", &["FileSymbolExpr"], &["LiteralExpr"]),
    ("([k:1 2] v:3 4)", &["TableExpr", "TableKeys"], &[]),
    ("([] v:3 4)", &["TableExpr"], &["TableKeys"]),
    (".q", &["Namespace"], &[]),
    (".q.func", &[], &["Namespace"]),
    ("{:42}", &["ReturnExpr"], &[]),
    ("x mmu y", &["BinExpr"], &[]),
    ("a in b", &["BinExpr"], &[]),
    ("1 within 2", &["BinExpr"], &[]),
    ("t lj u", &["BinExpr"], &[]),
    ("2 cut x", &["BinExpr"], &["ApplyExpr"]),
    ("f over x", &["BinExpr"], &["ApplyExpr"]),
    ("`t set x", &["BinExpr"], &["ApplyExpr"]),
    ("mmu", &["IdentExpr"], &[]),
    ("select[5] col from t", &["LimitClause"], &[]),
    ("select[5;>price] col from t", &["LimitClause", "OrderClause"], &[]),
    ("select[>price] col from t", &["OrderClause"], &[]),
    ("select a,b from t where c>0", &["WhereClause"], &[]),
    ("select sum a by b from t", &["ByClause"], &[]),
    ("delete from t where a>0", &["DeleteExpr", "FromClause", "WhereClause"], &[]),
    ("update s:sum v by g from t", &["UpdateExpr", "ByClause"], &[]),
    ("t:select a from t", &["SelectExpr", "BinExpr"], &[]),
    ("0!select a from t", &["SelectExpr"], &[]),
    ("select a:x, b:(x,y) from t", &["SelectExpr"], &[]),
    ("select (+/)price from t", &["SelectExpr", "AdverbExpr"], &[]),
    ("k)1+2", &["KLine"], &["DslStmt"]),
    ("p)select * from t", &["DslStmt"], &[]),
    // `p)` mid-expression closes a paren; it is not a DSL escape.
    ("(3#p),fn", &[], &["DslLine", "DslStmt"]),
    // Space on both sides, or none before: subtraction, not a negative literal.
    ("1 2 3 - 23", &["BinExpr"], &["Integer \"-"]),
    ("3-1", &["BinExpr"], &[]),
];

#[rustfmt::skip]
const SNAPSHOTS: &[(&str, &str)] = &[
    // A vector continues across a continuation line, past comments and a
    // sign; a column-0 line still ends the statement (#351).
    ("1 /c\n 2", r#"Root
  ExprStmt
    VectorExpr
      LiteralExpr
        Integer "1"
      LiteralExpr
        Integer "2""#),
    ("1 2\n -3", r#"Root
  ExprStmt
    VectorExpr
      LiteralExpr
        Integer "1"
      LiteralExpr
        Integer "2"
      LiteralExpr
        Integer "-3""#),
    ("(1\n/c\n 2)", r#"Root
  ExprStmt
    ParenExpr
      LParen "("
      ExprStmt
        VectorExpr
          LiteralExpr
            Integer "1"
          LiteralExpr
            Integer "2"
      RParen ")""#),
    ("x:1\n2", r#"Root
  ExprStmt
    BinExpr
      IdentExpr
        Ident "x"
      Colon ":"
      LiteralExpr
        Integer "1"
  ExprStmt
    LiteralExpr
      Integer "2""#),
    // adverb_over_on_ident: f/  →  AdverbExpr(IdentExpr(f), /)
    ("f/", r#"Root
  ExprStmt
    AdverbExpr
      IdentExpr
        Ident "f"
      Slash "/""#),
    // adverb_scan_on_ident: f\  →  AdverbExpr(IdentExpr(f), \)
    ("f\\", r#"Root
  ExprStmt
    AdverbExpr
      IdentExpr
        Ident "f"
      Backslash "\\""#),
    // adverb_each_on_ident: f'  →  AdverbExpr(IdentExpr(f), ')
    ("f'", r#"Root
  ExprStmt
    AdverbExpr
      IdentExpr
        Ident "f"
      Each "'""#),
    // adverb_each_prior_on_ident: f':  →  AdverbExpr(IdentExpr(f), ':)
    ("f':", r#"Root
  ExprStmt
    AdverbExpr
      IdentExpr
        Ident "f"
      EachPrior "':""#),
    // adverb_each_right_on_ident: f/:  →  AdverbExpr(IdentExpr(f), /:)
    ("f/:", r#"Root
  ExprStmt
    AdverbExpr
      IdentExpr
        Ident "f"
      EachRight "/:""#),
    // adverb_each_left_on_ident: f\:  →  AdverbExpr(IdentExpr(f), \:)
    ("f\\:", r#"Root
  ExprStmt
    AdverbExpr
      IdentExpr
        Ident "f"
      EachLeft "\\:""#),
    // adverb_over_on_builtin: +/  →  AdverbExpr(VerbExpr(+), /)
    ("+/", r#"Root
  ExprStmt
    AdverbExpr
      VerbExpr
        Plus "+"
      Slash "/""#),
    // adverb_scan_on_builtin: +\  →  AdverbExpr(VerbExpr(+), \)
    ("+\\", r#"Root
  ExprStmt
    AdverbExpr
      VerbExpr
        Plus "+"
      Backslash "\\""#),
    // over_applied_to_args: +/[x]  →  IndexExpr(AdverbExpr(VerbExpr(+), /), [x])
    ("+/[x]", r#"Root
  ExprStmt
    IndexExpr
      AdverbExpr
        VerbExpr
          Plus "+"
        Slash "/"
      ArgList
        LBracket "["
        ExprStmt
          IdentExpr
            Ident "x"
        RBracket "]""#),
    // derived_infix: x f'y  →  BinExpr(x, AdverbExpr(f, '), y)
    ("x f'y", r#"Root
  ExprStmt
    BinExpr
      IdentExpr
        Ident "x"
      AdverbExpr
        IdentExpr
          Ident "f"
        Each "'"
      IdentExpr
        Ident "y""#),
    // infix_over: 1+/2  →  BinExpr(1, AdverbExpr(VerbExpr(+), /), 2)
    ("1+/2", r#"Root
  ExprStmt
    BinExpr
      LiteralExpr
        Integer "1"
      AdverbExpr
        VerbExpr
          Plus "+"
        Slash "/"
      LiteralExpr
        Integer "2""#),
    // infix_each_right: x,/:y  →  BinExpr(x, AdverbExpr(VerbExpr(,), /:), y)
    ("x,/:y", r#"Root
  ExprStmt
    BinExpr
      IdentExpr
        Ident "x"
      AdverbExpr
        VerbExpr
          Comma ","
        EachRight "/:"
      IdentExpr
        Ident "y""#),
    // infix_each_left: x,\:y  →  BinExpr(x, AdverbExpr(VerbExpr(,), \:), y)
    ("x,\\:y", r#"Root
  ExprStmt
    BinExpr
      IdentExpr
        Ident "x"
      AdverbExpr
        VerbExpr
          Comma ","
        EachLeft "\\:"
      IdentExpr
        Ident "y""#),
    // infix_each_prior: x-':y  →  BinExpr(x, AdverbExpr(VerbExpr(-), ':), y)
    ("x-':y", r#"Root
  ExprStmt
    BinExpr
      IdentExpr
        Ident "x"
      AdverbExpr
        VerbExpr
          Minus "-"
        EachPrior "':"
      IdentExpr
        Ident "y""#),
    // chained_adverbs_over_each_left: f/\:  →  AdverbExpr(AdverbExpr(IdentExpr(f), /), \:)
    ("f/\\:", r#"Root
  ExprStmt
    AdverbExpr
      AdverbExpr
        IdentExpr
          Ident "f"
        Slash "/"
      EachLeft "\\:""#),
    // seeded_over_bracket: f/[10;x]  →  IndexExpr(AdverbExpr(IdentExpr(f), /), ArgList)
    ("f/[10;x]", r#"Root
  ExprStmt
    IndexExpr
      AdverbExpr
        IdentExpr
          Ident "f"
        Slash "/"
      ArgList
        LBracket "["
        ExprStmt
          LiteralExpr
            Integer "10"
        Semi ";"
        ExprStmt
          IdentExpr
            Ident "x"
        RBracket "]""#),
    // seeded_scan_bracket: f\[10;x]  →  IndexExpr(AdverbExpr(IdentExpr(f), \), ArgList)
    ("f\\[10;x]", r#"Root
  ExprStmt
    IndexExpr
      AdverbExpr
        IdentExpr
          Ident "f"
        Backslash "\\"
      ArgList
        LBracket "["
        ExprStmt
          LiteralExpr
            Integer "10"
        Semi ";"
        ExprStmt
          IdentExpr
            Ident "x"
        RBracket "]""#),
    // each_keyword_form: count each x  →  BinExpr(IdentExpr(count), Ident(each), IdentExpr(x))
    ("count each x", r#"Root
  ExprStmt
    BinExpr
      IdentExpr
        Ident "count"
      Ident "each"
      IdentExpr
        Ident "x""#),
    // peach_keyword_form: f peach x  →  BinExpr(IdentExpr(f), Ident(peach), IdentExpr(x))
    ("f peach x", r#"Root
  ExprStmt
    BinExpr
      IdentExpr
        Ident "f"
      Ident "peach"
      IdentExpr
        Ident "x""#),
    // adverb_on_indexed_call: f[x]'  →  AdverbExpr(IndexExpr(IdentExpr(f), ArgList(x)), ')
    ("f[x]'", r#"Root
  ExprStmt
    AdverbExpr
      IndexExpr
        IdentExpr
          Ident "f"
        ArgList
          LBracket "["
          ExprStmt
            IdentExpr
              Ident "x"
          RBracket "]"
      Each "'""#),
    // integer_vector
    ("1 2 3", r#"Root
  ExprStmt
    VectorExpr
      LiteralExpr
        Integer "1"
      LiteralExpr
        Integer "2"
      LiteralExpr
        Integer "3""#),
    // float_vector
    ("1.0 2.0 3.0", r#"Root
  ExprStmt
    VectorExpr
      LiteralExpr
        Float "1.0"
      LiteralExpr
        Float "2.0"
      LiteralExpr
        Float "3.0""#),
    // symbol_list: adjacent backtick symbols are one vector, an item each
    // signature_pattern: a slot is a pattern expression; `:` checks a type
    ("{[(a;b);c:`long] c}", r#"Root
  ExprStmt
    Lambda
      LBrace "{"
      ParamList
        LBracket "["
        ExprStmt
          ListExpr
            LParen "("
            ExprStmt
              IdentExpr
                Ident "a"
            Semi ";"
            ExprStmt
              IdentExpr
                Ident "b"
            RParen ")"
        Semi ";"
        ExprStmt
          BinExpr
            IdentExpr
              Ident "c"
            Colon ":"
            LiteralExpr
              Symbol "`long"
        RBracket "]"
      ExprStmt
        IdentExpr
          Ident "c"
      RBrace "}""#),
    ("`a`b`c", r#"Root
  ExprStmt
    VectorExpr
      LiteralExpr
        Symbol "`a"
      LiteralExpr
        Symbol "`b"
      LiteralExpr
        Symbol "`c""#),
    // symbol_list_items: a null item, and a file symbol item
    ("``a`:x/y", r#"Root
  ExprStmt
    VectorExpr
      LiteralExpr
        Symbol "`"
      LiteralExpr
        Symbol "`a"
      FileSymbolExpr
        FileSymbol "`:x/y""#),
    // symbol_list_applied: a space ends the vector
    ("`a`b `c", r#"Root
  ExprStmt
    ApplyExpr
      VectorExpr
        LiteralExpr
          Symbol "`a"
        LiteralExpr
          Symbol "`b"
      LiteralExpr
        Symbol "`c""#),
    // symbols_with_spaces: application, not a list (q: `` `a `b `` is 'type)
    ("`a `b", r#"Root
  ExprStmt
    ApplyExpr
      LiteralExpr
        Symbol "`a"
      LiteralExpr
        Symbol "`b""#),
    // booleans_juxtapose: 0b 1b 0b  →  application, as in q (vectors are `010b`)
    ("0b 1b 0b", r#"Root
  ExprStmt
    ApplyExpr
      LiteralExpr
        Boolean "0b"
      ApplyExpr
        LiteralExpr
          Boolean "1b"
        LiteralExpr
          Boolean "0b""#),
    // vector_in_assignment: t: 1 2 3 — the user's reported case
    ("t: 1 2 3", r#"Root
  ExprStmt
    BinExpr
      IdentExpr
        Ident "t"
      Colon ":"
      VectorExpr
        LiteralExpr
          Integer "1"
        LiteralExpr
          Integer "2"
        LiteralExpr
          Integer "3""#),
    // func_applied_to_vector: f 1 2 3 — f applied to the vector 1 2 3
    ("f 1 2 3", r#"Root
  ExprStmt
    ApplyExpr
      IdentExpr
        Ident "f"
      VectorExpr
        LiteralExpr
          Integer "1"
        LiteralExpr
          Integer "2"
        LiteralExpr
          Integer "3""#),
    // vector_then_binop: 1 2 3 + 1 — vector addition
    ("1 2 3 + 1", r#"Root
  ExprStmt
    BinExpr
      VectorExpr
        LiteralExpr
          Integer "1"
        LiteralExpr
          Integer "2"
        LiteralExpr
          Integer "3"
      Plus "+"
      LiteralExpr
        Integer "1""#),
    // vector_indexed: 1 2 3 4 f — vector indexed/applied with f
    ("1 2 3 4 f", r#"Root
  ExprStmt
    ApplyExpr
      VectorExpr
        LiteralExpr
          Integer "1"
        LiteralExpr
          Integer "2"
        LiteralExpr
          Integer "3"
        LiteralExpr
          Integer "4"
      IdentExpr
        Ident "f""#),
    // vector_with_negative_elements: 1 2 3 -23 — space before minus, no space after → -23 is a negative literal
    ("1 2 3 -23", r#"Root
  ExprStmt
    VectorExpr
      LiteralExpr
        Integer "1"
      LiteralExpr
        Integer "2"
      LiteralExpr
        Integer "3"
      LiteralExpr
        Integer "-23""#),
    // vector_negative_floats
    ("1.0 -2.5 3.0", r#"Root
  ExprStmt
    VectorExpr
      LiteralExpr
        Float "1.0"
      LiteralExpr
        Float "-2.5"
      LiteralExpr
        Float "3.0""#),
    // negative_literal_after_paren: (-23) — after LParen → merge into single Integer "-23" token
    ("(-23)", r#"Root
  ExprStmt
    ParenExpr
      LParen "("
      ExprStmt
        LiteralExpr
          Integer "-23"
      RParen ")""#),
    // func_applied_to_single_arg_not_vector: f x — still ApplyExpr, not VectorExpr
    ("f x", r#"Root
  ExprStmt
    ApplyExpr
      IdentExpr
        Ident "f"
      IdentExpr
        Ident "x""#),
];

/// q's verdict on every multi-line source in the tables above.
#[test]
fn script_oracle() {
    let one_error = [
        PREFIX_VERBS,
        SIGNED_WORDS,
        BAD_VECTORS,
        NESTED_QUERIES,
        TOO_MANY_PARAMS,
        DELETE_COLUMNS,
        CUT_SHORT,
        ENTRY_NAMES,
        DUPLICATE_NAMES,
        PARAM_SLOTS,
        RETURNS,
        UNASSIGNABLE,
        READ_ONLY,
        COLUMN_TARGETS,
        COLON_OPERANDS,
        BUILTIN_ASSIGNS,
        SNAPSHOTS,
    ];
    let sources = one_error
        .into_iter()
        .flatten()
        .map(|c| c.0)
        .chain(RECOVERY.iter().map(|c| c.0))
        .chain(UNCLOSED_BY_COLUMN0.iter().map(|c| c.0))
        .chain(SHAPES.iter().map(|c| c.0))
        .chain(STATEMENT_COUNTS.iter().map(|c| c.0))
        .chain(COMMENTS.iter().map(|c| c.0))
        .chain(INVALID_LITERALS.iter().copied())
        .chain(COMMANDS_IN_BRACKETS.iter().copied())
        .chain(COMMANDS.iter().copied());
    common::script_oracle(sources, &[]);
}
