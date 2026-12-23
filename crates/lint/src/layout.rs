//! The `layout` rule, set by `[layout]` in `.q-lint.toml`:
//!
//! ```toml
//! [layout]
//! indent = 4               # a bracket's items and comments: this far past its opening line
//! closer_indent = 2        # a multi-line bracket's closer: this far past it
//! closer_own_line = true   # ...and first on its line
//! blank_lines = 1          # around a multi-line top-level definition
//! assign_space = true      # a blank after an assignment's `:`
//! level = "warning"        # the default
//! ```
//!
//! A multi-line bracket (`{}`, `[]` or `()` whose closer is on a later line
//! than its opener) sets the indent of the lines it holds, from the indent
//! of the line it opens on. A line starting one of its items (a statement,
//! an argument, a list item) sits `indent` past that; a line continuing
//! an item sits at least that far. A comment line sits where the code it is
//! above does, or with the items if that is the closer. Blank lines,
//! comment blocks and lines inside a string are left alone, as is code
//! outside any bracket, and `k)` lines: in k a newline in a bracket parts
//! its items. Each blank or tab counts as one column.
//!
//! `blank_lines` sets how many blank lines part a top-level definition
//! spanning several lines from the statements before and after it; the
//! comment lines right above a statement go with it. One-line statements
//! may sit together (`a:1` then `b:2`).
//!
//! `assign_space` asks for a blank or a line break after each `:`, `::` or
//! `op:` that gives a name a value (`a: 1`), a column's or a dictionary
//! entry's too (`([] c: 1 2)`), and after the `:` of a parameter's type
//! check (``{[a: `long] a}``). `k)` lines are left alone.

use serde::Deserialize;

use q_analysis::syntax::{code_range, first_token};
use q_parser::ast::Assign;
use q_parser::execution::in_k_line;
use q_parser::{
    SyntaxElement, SyntaxKind, SyntaxNode, SyntaxToken, TextRange, TextSize, WalkEvent,
};

use crate::{Fix, FixKind, Hit, Level, Source};

/// The `[layout]` table.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Layout {
    indent: Option<usize>,
    closer_indent: Option<usize>,
    #[serde(default)]
    closer_own_line: bool,
    blank_lines: Option<usize>,
    #[serde(default)]
    assign_space: bool,
    #[serde(default = "warning")]
    pub level: Level,
}

fn warning() -> Level {
    Level::Warning
}

impl Layout {
    /// Each line `source` lays out otherwise than this says.
    pub(crate) fn check(&self, source: &Source) -> Vec<Hit> {
        let lines = Lines::new(source.text);
        let mut found = Vec::new();
        // Each line's indent once laid out, so a bracket's lines follow
        // where its opening line goes, not where it is.
        let mut wanted: Vec<usize> = (0..lines.starts.len()).map(|l| lines.indent(l)).collect();
        // The comment lines above the next line of code, which go with it.
        let mut comments: Vec<SyntaxToken> = Vec::new();
        for code in line_starts(&source.root) {
            if code.kind() == SyntaxKind::LineComment {
                comments.push(code);
                continue;
            }
            if code.kind().is_trivia() {
                continue;
            }
            let above = std::mem::take(&mut comments);
            let Some((bracket, open)) = governing(&code, &lines) else {
                continue;
            };
            let base = wanted[lines.of(&open)];
            let closes = closer(&bracket).is_some_and(|c| c == code);
            // Does the line start one of the bracket's items?
            let child = code
                .parent_ancestors()
                .find(|a| a.parent().as_ref() == Some(&bracket));
            let item = child.is_some_and(|c| first_token(&c).as_ref() == Some(&code));
            let own = if closes {
                ("closer", self.closer_indent, true)
            } else if item {
                ("item", self.indent, true)
            } else {
                ("continued line", self.indent, false)
            };
            let comment = ("comment", self.indent, item || closes);
            let placed = above.iter().map(|c| (c, comment)).chain([(&code, own)]);
            for (token, (what, want, exact)) in placed {
                let Some(want) = want.map(|w| base + w) else {
                    continue;
                };
                let line = lines.of(token);
                let actual = lines.indent(line);
                if actual != want && (exact || actual < want) {
                    wanted[line] = want;
                    let least = if exact { "" } else { "at least " };
                    let range =
                        TextRange::new(size(lines.starts[line]), token.text_range().start());
                    let message = format!("{what} indented {actual}, not {least}{want}");
                    found.push(Hit::new(range, message).fixed_by(indent(range, want)));
                }
            }
        }
        if self.closer_own_line {
            for bracket in q_nodes(&source.root) {
                let (Some(open), Some(close)) = (opener(&bracket), closer(&bracket)) else {
                    continue;
                };
                let line = lines.of(&close);
                let first = lines.starts[line] + lines.indent(line);
                if line != lines.of(&open) && usize::from(close.text_range().start()) != first {
                    let message = "a multi-line bracket's closer goes on its own line".to_string();
                    // Onto a line of its own, without the blanks before it.
                    let at = close.text_range().start();
                    let blanks = source.text[..usize::from(at)]
                        .trim_end_matches([' ', '\t'])
                        .len();
                    let base = lines.indent(lines.of(&open));
                    let fix = (self.closer_indent)
                        .and_then(|i| indent(TextRange::new(size(blanks), at), base + i));
                    let fix = fix.map(|f| Fix {
                        text: format!("{}{}", eol(source.text), f.text),
                        ..f
                    });
                    found.push(Hit::new(close.text_range(), message).fixed_by(fix));
                }
            }
        }
        if let Some(want) = self.blank_lines {
            found.extend(blank_lines(source, &lines, want));
        }
        if self.assign_space {
            found.extend(tight_assignments(source));
        }
        found.sort_by_key(|h| h.range.start());
        found
    }
}

/// The fix that indents `range` (a line's blanks) to `want`, never to
/// column 0, where q starts a new statement.
fn indent(range: TextRange, want: usize) -> Option<Fix> {
    (want > 0).then(|| Fix {
        range,
        text: " ".repeat(want),
        kind: FixKind::Layout,
    })
}

/// Each gap between top-level statements, one of them a multi-line
/// definition, that doesn't hold `want` blank lines.
fn blank_lines(source: &Source, lines: &Lines, want: usize) -> Vec<Hit> {
    let statements: Vec<SyntaxNode> = source.root.children().collect();
    let multi_line_definition = |s: &SyntaxNode| {
        let first = first_token(s);
        let definition = s.first_child().and_then(Assign::cast).is_some();
        definition && first.is_some_and(|f| lines.of(&f) != lines.of_offset(s.text_range().end()))
    };
    statements
        .windows(2)
        .filter(|pair| pair.iter().any(multi_line_definition))
        .filter_map(|pair| {
            let start = code_range(&pair[1]).start();
            let from = pair[0].text_range().end();
            let gap = &source.text[TextRange::new(from, start)];
            if !gap.contains('\n') {
                return None; // on one line (`a:1;f:{`): nothing to part
            }
            // The whole lines between, less the comment lines right above.
            let mut between: Vec<&str> = gap.split('\n').collect();
            between.pop();
            while between.len() > 1 && between.last().is_some_and(|l| !l.trim().is_empty()) {
                between.pop();
            }
            let blanks = between
                .iter()
                .skip(1)
                .filter(|l| l.trim().is_empty())
                .count();
            let message =
                format!("{blanks} blank lines around a multi-line definition, not {want}");
            // The fix sets the blank lines, if all the lines between are blank.
            let fix = (between.iter().skip(1).all(|l| l.trim().is_empty()))
                .then(|| between.iter().map(|l| l.len() + 1).collect::<Vec<_>>())
                .map(|lens| Fix {
                    range: TextRange::new(from + size(lens[0]), from + size(lens.iter().sum())),
                    text: eol(source.text).repeat(want),
                    kind: FixKind::Layout,
                });
            (blanks != want).then(|| Hit::new(TextRange::empty(start), message).fixed_by(fix))
        })
        .collect()
}

/// Each assignment whose value follows its `:` with no blank between.
fn tight_assignments(source: &Source) -> Vec<Hit> {
    q_nodes(&source.root)
        .filter_map(Assign::cast)
        .filter_map(|assign| {
            let op = assign.verb()?.text_range();
            if source.text[usize::from(op.end())..].starts_with(char::is_whitespace) {
                return None;
            }
            let fix = Fix {
                range: TextRange::empty(op.end()),
                text: " ".to_string(),
                kind: FixKind::Layout,
            };
            let message = format!("no blank after `{}`", &source.text[op]);
            Some(Hit::new(op, message).fixed_by(Some(fix)))
        })
        .collect()
}

/// The line break `text` uses: CRLF if it has one, else LF.
fn eol(text: &str) -> &'static str {
    if text.contains("\r\n") { "\r\n" } else { "\n" }
}

fn size(at: usize) -> TextSize {
    TextSize::try_from(at).expect("a q file under 4 GiB")
}

/// The token each line starts with, past its blanks: none for a blank line
/// or one inside a string, whose line breaks are the string's own.
fn line_starts(root: &SyntaxNode) -> impl Iterator<Item = SyntaxToken> {
    let mut fresh = true;
    (root.descendants_with_tokens())
        .filter_map(SyntaxElement::into_token)
        .filter(move |t| match t.kind() {
            SyntaxKind::Newline => {
                fresh = true;
                false
            }
            SyntaxKind::Whitespace => false,
            _ => std::mem::replace(&mut fresh, false),
        })
}

/// Each node under `root` but the `k)` lines and what they hold.
fn q_nodes(root: &SyntaxNode) -> impl Iterator<Item = SyntaxNode> + use<> {
    let mut walk = root.preorder();
    std::iter::from_fn(move || {
        loop {
            match walk.next()? {
                WalkEvent::Enter(n) if n.kind() == SyntaxKind::KLine => walk.skip_subtree(),
                WalkEvent::Enter(n) => return Some(n),
                WalkEvent::Leave(_) => {}
            }
        }
    })
}

/// The innermost bracket around `token` that opens on an earlier line, and
/// its opener; none on a `k)` line.
fn governing(token: &SyntaxToken, lines: &Lines) -> Option<(SyntaxNode, SyntaxToken)> {
    if token.parent().is_some_and(|p| in_k_line(&p)) {
        return None;
    }
    let line = lines.of(token);
    (token.parent_ancestors())
        .find_map(|b| opener(&b).filter(|o| lines.of(o) < line).map(|o| (b, o)))
}

/// `node`'s opener, if it is a bracket: its own first token `{`, `[` or `(`.
fn opener(node: &SyntaxNode) -> Option<SyntaxToken> {
    let first = node.children_with_tokens().find(|e| !e.kind().is_trivia());
    let token = first.and_then(SyntaxElement::into_token);
    token.filter(|t| {
        matches!(
            t.kind(),
            SyntaxKind::LBrace | SyntaxKind::LBracket | SyntaxKind::LParen
        )
    })
}

/// `node`'s closer, if it is a bracket the parser closed.
fn closer(node: &SyntaxNode) -> Option<SyntaxToken> {
    let closes = |t: &SyntaxToken| {
        matches!(
            t.kind(),
            SyntaxKind::RBrace | SyntaxKind::RBracket | SyntaxKind::RParen
        )
    };
    node.last_token()
        .filter(|t| closes(t) && t.parent().as_ref() == Some(node))
}

/// Where each line of a text starts.
struct Lines<'a> {
    text: &'a str,
    starts: Vec<usize>,
}

impl<'a> Lines<'a> {
    fn new(text: &'a str) -> Self {
        let breaks = text.match_indices('\n').map(|(i, _)| i + 1);
        Lines {
            text,
            starts: std::iter::once(0).chain(breaks).collect(),
        }
    }

    /// The line `token` starts on.
    fn of(&self, token: &SyntaxToken) -> usize {
        self.of_offset(token.text_range().start())
    }

    /// The line byte `at` is on.
    fn of_offset(&self, at: TextSize) -> usize {
        self.starts.partition_point(|&s| s <= usize::from(at)) - 1
    }

    /// How many blanks and tabs line `line` starts with.
    fn indent(&self, line: usize) -> usize {
        let rest = &self.text[self.starts[line]..];
        rest.len() - rest.trim_start_matches([' ', '\t']).len()
    }
}

#[cfg(test)]
mod tests {
    use crate::{Config, lint};

    /// The message of each layout finding on `src`, with the line it is on
    /// (from 1), under `[layout]` `table`.
    fn found(table: &str, src: &str) -> Vec<(usize, String)> {
        let config = Config::parse(&format!("[layout]\n{table}")).unwrap();
        let findings = lint(src, &config)
            .into_iter()
            .filter(|f| f.rule == "layout");
        let line =
            |f: &crate::Finding| src[..usize::from(f.range.start())].matches('\n').count() + 1;
        findings.map(|f| (line(&f), f.message)).collect()
    }

    const STYLE: &str = "indent = 4\ncloser_indent = 2\ncloser_own_line = true";

    /// `(source, (line, message) of each finding)` under [`STYLE`].
    #[rustfmt::skip]
    const CASES: &[(&str, &[(usize, &str)])] = &[
        ("f:{[x]\n    a:1;\n    b:2\n  }", &[]),
        ("f:{[x]\n  a:1;\n      b:2\n  }", &[(2, "item indented 2, not 4"), (3, "item indented 6, not 4")]),
        ("f:{[x]\n    a:1\n }", &[(3, "closer indented 1, not 2")]),
        ("f:{[x]\n    a:1}", &[(2, "a multi-line bracket's closer goes on its own line")]),
        ("f:{[x] a:1}", &[]),                                          // one line: nothing to lay out
        // Each bracket counts from the line it opens on.
        ("f:{[x]\n    g:{\n        1\n      };\n    if[x;\n        2\n      ]\n  }", &[]),
        ("f:{[x]\n    g:{\n      1\n    }\n  }", &[(3, "item indented 6, not 8"), (4, "closer indented 4, not 6")]),
        ("f:{[x]\n    a:1+\n        2;\n    b:(1;\n        2\n      )\n  }", &[]), // a continued line may sit deeper
        ("f:{[x]\n    a:1+\n   2\n  }", &[(3, "continued line indented 3, not at least 4")]),
        // A comment line sits with the code it is above, past blank lines and other comments.
        ("f:{[x]\n    / why\n  / so\n\n/ on\n    a:1\n  }", &[(3, "comment indented 2, not 4"), (5, "comment indented 0, not 4")]),
        ("f:{[x]\n    a:1\n  / so\n  }", &[(3, "comment indented 2, not 4")]), // above a closer, with the items
        ("f:{[x]\n    a:1+\n        / so\n        2+\n  / on\n        3\n  }", &[(5, "comment indented 2, not at least 4")]),
        ("f:{[x]\n    a:1\n/\nso\n\\\n  }", &[]),                        // a comment block opens at column 0
        ("  / why\na:1\n  / so\n +2\n  / end", &[]),                    // outside any bracket
        ("k)f:{x+\n  / why\n 1}", &[]),
        ("f:{[x]\n    s:\"a\nb\";\n    s\n  }", &[]),                     // ...and a string's
        ("a:1+\n 2", &[]),                                              // outside any bracket
        ("f:{[x]\n\ta:1\n  }", &[(2, "item indented 1, not 4")]),          // a tab is one column
        ("k)f:{x+\n 1}", &[]), ("k)l:(1;2\n )", &[]),                   // in k a newline parts items
        ("f:{[x]\n    s:\"a\nb\"}", &[(3, "a multi-line bracket's closer goes on its own line")]),
        ("f:{[x]\n    a:1 / c\n  }", &[]),                              // a comment after code
        ("f:{[x]\r\n    a:1\r\n  }", &[]),                             // CRLF
        // Nested brackets follow where their opening line goes.
        ("f:{\n  g:{\n    1\n    }\n  }", &[(2, "item indented 2, not 4"), (3, "item indented 4, not 8"), (4, "closer indented 4, not 6")]),
        ("f:{\n  g:{\n    / why\n        1\n      }\n  }", &[(2, "item indented 2, not 4"), (3, "comment indented 4, not 8")]),
    ];

    /// `(source, (line, message) of each finding)` under `blank_lines = 1`.
    #[rustfmt::skip]
    const BLANKS: &[(&str, &[(usize, &str)])] = &[
        ("a:1\nb:2\n\nf:{\n  1\n  }\n\nc:3", &[]),
        ("a:1\nf:{\n  1\n  }\nc:3", &[(2, "0 blank lines around a multi-line definition, not 1"), (5, "0 blank lines around a multi-line definition, not 1")]),
        ("a:1\n\n\nf:{\n  1\n  }", &[(4, "2 blank lines around a multi-line definition, not 1")]),
        ("a:1\n\n/ why\nf:{\n  1\n  }", &[]),             // its comment goes with it
        ("a:1\nb:2\nc:{x}", &[]),                             // one-liners sit together
        ("a:1;f:{\n  1\n  }", &[]),                           // on one line
        ("a:1\nf[\n  1]", &[]),                               // a call is no definition
    ];

    /// `(source, (line, message) of each finding)` under `assign_space = true`.
    #[rustfmt::skip]
    const ASSIGNS: &[(&str, &[(usize, &str)])] = &[
        ("a: 1\nb:: 2\nc+: 3\nd:  4\ne:\n 5", &[]),
        ("a:1", &[(1, "no blank after `:`")]), ("f:{b::x}", &[(1, "no blank after `:`"), (1, "no blank after `::`")]),
        ("a+:1\na[0],:2\n(b;c):3", &[(1, "no blank after `+:`"), (2, "no blank after `,:`"), (3, "no blank after `:`")]),
        ("([k:1] v: 2)", &[(1, "no blank after `:`")]), ("select c:d from t", &[(1, "no blank after `:`")]),
        ("{:x}", &[]), ("+:[x]", &[]), ("f:", &[]), ("@[a;0;:;1]", &[]), ("`:f 0:x", &[]), // no assignment
        ("k)a:1", &[]),
        ("{[a:`long;(b:`s;c)] a}", &[(1, "no blank after `:`"), (1, "no blank after `:`")]), // type checks
    ];

    #[test]
    fn findings() {
        let tables = [
            (STYLE, CASES),
            ("blank_lines = 1", BLANKS),
            ("assign_space = true", ASSIGNS),
        ];
        for (table, cases) in tables {
            for (src, want) in cases {
                let found = found(table, src);
                let found: Vec<(usize, &str)> =
                    found.iter().map(|(l, m)| (*l, m.as_str())).collect();
                assert_eq!(found, *want, "{table} on {src:?}");
            }
        }
    }

    /// Each setting checks only what it says.
    #[test]
    fn settings() {
        let src = "f:{[x]\n  a:1}";
        assert_eq!(found("indent = 2", src), []);
        assert_eq!(found("closer_indent = 2", src), []);
        assert_eq!(found("closer_own_line = true", src).len(), 1);
        assert_eq!(found("indent = 4\nlevel = \"off\"", src), []);
    }
}
