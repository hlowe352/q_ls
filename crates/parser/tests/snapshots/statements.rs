//! Statement boundaries: column-0 lines, comments and the terminator,
//! system commands and the lines q joins to them, brackets a column-0 line
//! cuts off, and `k)` lines.

use crate::tree;
use q_parser::SyntaxKind::{self, DslLine, Exit, SystemCmd};
use q_parser::parse;
use rowan::NodeOrToken;

/// Number of top-level statements in `src`, which must parse cleanly.
fn count_stmts(src: &str) -> usize {
    tree(src);
    parse(src).syntax().children().count()
}

/// Sources and how many top-level statements each holds: an indented line
/// continues a statement, a column-0 line starts a new one, whatever it
/// starts with (checked against q 4.1).
#[rustfmt::skip]
pub(crate) const STATEMENT_COUNTS: &[(&str, usize)] = &[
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
pub(crate) const COMMENTS: &[(&str, &[&str], &[&str])] = &[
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

/// A system command starts a new statement, so an open bracket can't take
/// one.
pub(crate) const COMMANDS_IN_BRACKETS: &[&str] = &["(\n\\l file.q)", "f[\n\\l file.q]"];

/// System commands where a statement can start.
pub(crate) const COMMANDS: &[&str] = &[
    "f\\",
    "\\l file.q",
    "x:1\n\\l file.q",
    "x:1\n\\d .\n y:2\nz:3",        // q joins ` y:2` to `\d .`
    "x:1\n\\d .\n/ c\n\n y:2\nz:3", // across comment and blank lines
    "x:1\n\\d .\n/ c\nz:3",         // but not before a column-0 line
];

#[test]
fn commands() {
    crate::clean(COMMANDS);
    for src in COMMANDS_IN_BRACKETS {
        let errors = parse(src).errors;
        assert!(
            errors
                .iter()
                .any(|e| e.message.contains("starts a new statement")),
            "{src:?}: {errors:?}"
        );
    }
}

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

/// `(source, the opener a column-0 line leaves unclosed)`, as q 4.1 signals
/// it, or `None` where q runs the source.
#[rustfmt::skip]
pub(crate) const UNCLOSED_BY_COLUMN0: &[(&str, Option<&str>)] = &[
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
