//! Comments that excuse findings where they are:
//!
//! ```q
//! / q-lint: allow global-add (a callback has nowhere else to keep it)
//! .z.ts:{.feed.polls+:1}
//! a:1 / q-lint: allow missing-semicolon, layout
//! ```
//!
//! A comment names the rules it allows, built-in, pattern or `layout`, with
//! room for a reason in parentheses. After code, it is about its line; on a
//! line of its own, about those down to the next line of code. It excuses
//! the findings that start or end there, so one above a function or after
//! its closer is about the function. `--fix` leaves what it excuses alone.
//! The rule `allow-comment` reports each name that is no rule, or excuses
//! nothing.

use q_analysis::syntax::tokens;
use q_parser::{SyntaxKind, SyntaxNode, SyntaxToken, TextRange};

use crate::layout::size;
use crate::lines::Lines;
use crate::{Config, Finding, Hit, Source};

/// A rule a comment allows.
pub(crate) struct Allowed {
    pub(crate) rule: String,
    /// Where the comment names it.
    id: TextRange,
    /// The first and last line the comment is about.
    first: usize,
    last: usize,
}

impl Allowed {
    pub(crate) fn covers(&self, line: usize) -> bool {
        (self.first..=self.last).contains(&line)
    }
}

/// Drops from `findings` those a comment of `source` excuses, and gives a hit
/// for each name in one that is no rule of `config`, or excuses nothing.
pub(crate) fn excuse(source: &Source, config: &Config, findings: &mut Vec<Finding>) -> Vec<Hit> {
    let mut unused: Vec<&Allowed> = source.allowed.iter().collect();
    findings.retain(|f| {
        let ends = [f.range.start(), f.range.end()].map(|at| source.lines.of_offset(at));
        let excuses = |a: &Allowed| a.rule == f.rule && ends.iter().any(|&l| a.covers(l));
        unused.retain(|a| !excuses(a));
        !source.allowed.iter().any(excuses)
    });
    (unused.into_iter())
        .map(|a| {
            let id = &a.rule;
            let message = if config.has_rule(id) {
                format!("`{id}` finds nothing here to allow")
            } else {
                format!("no rule `{id}` to allow")
            };
            Hit::new(a.id, message)
        })
        .collect()
}

/// Each rule the comments under `root` allow, in source order.
pub(crate) fn allowed(root: &SyntaxNode, lines: &Lines) -> Vec<Allowed> {
    let mut allowed = Vec::new();
    for comment in tokens(root).filter(|t| t.kind() == SyntaxKind::LineComment) {
        let ids = ids(&comment);
        if ids.is_empty() {
            continue;
        }
        let first = lines.of(&comment);
        let mut after = std::iter::successors(comment.next_token(), SyntaxToken::next_token);
        let last = (after.find(|t| !t.kind().is_trivia()))
            .filter(|_| lines.starts_with(first, &comment))
            .map_or(first, |code| lines.of(&code));
        let start = comment.text_range().start();
        allowed.extend(ids.into_iter().map(|id| Allowed {
            rule: comment.text()[id].to_string(),
            id: id + start,
            first,
            last,
        }));
    }
    allowed
}

/// Where in `comment` it names each rule it allows: `/ q-lint: allow a, b (why)`.
/// Without its `allow`, what follows is read as a name, so it is reported.
fn ids(comment: &SyntaxToken) -> Vec<TextRange> {
    let text = comment.text();
    let Some(rest) = (text.trim_start_matches('/').trim_start()).strip_prefix("q-lint:") else {
        return Vec::new();
    };
    let names = rest.trim_start();
    let names = names.strip_prefix("allow ").unwrap_or(names);
    let mut at = text.len() - names.len();
    let names = names.split_once('(').map_or(names, |(names, _)| names);
    names
        .split(',')
        .map(|name| {
            let start = at + name.len() - name.trim_start().len();
            at += name.len() + 1;
            TextRange::at(size(start), size(name.trim().len()))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use crate::{Config, fix, lint};

    const CONFIG: &str = r#"
[rules]
missing-semicolon = "warning"
load-command = "warning"
[layout]
indent = 4
closer_indent = 2
[[rule]]
id = "global-set"
message = "m"
pattern = "$N"
inside = "lambda"
where.N = { kind = "global", role = "assigned" }
[[rule]]
id = "off"
message = "m"
pattern = "1"
level = "off"
"#;

    /// `(source, (rule, text) of each finding left)`.
    #[rustfmt::skip]
    const CASES: &[(&str, &[(&str, &str)])] = &[
        // The next line of code, past blank lines and other comments, or its own line.
        ("/ q-lint: allow global-set (why)\nf:{a+:1};\ng:{a+:1};", &[("global-set", "a")]),
        ("/ q-lint: allow global-set\n/ why\n\nf:{a+:1};", &[]),
        ("f:{a+:1}; / q-lint: allow global-set\ng:{a+:1};", &[("global-set", "a")]),
        ("f:{\n    / q-lint: allow global-set\n    a+:1;\n    b+:1};", &[("global-set", "b")]),
        // Only the rules it names, each of them; every finding of one.
        ("f:{a+:1; b+:1; c:1; 2} / q-lint: allow global-set, missing-semicolon", &[("unused-local", "c")]),
        ("/ q-lint: allow global-set\n/ q-lint: allow unused-local\nf:{a+:1; c:1; 2};", &[]),
        ("//q-lint:allow global-set(why)\nf:{a+:1};", &[]),
        ("f:{\n  1}; / q-lint: allow layout", &[]),
        ("/ q-lint: allow load-command\n\\l a.q", &[]),
        // One above a function or after its closer is about it, but not one within.
        ("/ q-lint: allow missing-semicolon\nf:{\n    x\n  }\ng:{\n    x\n  } / q-lint: allow missing-semicolon", &[]),
        ("a:\"x\ny\" / q-lint: allow missing-semicolon", &[]),
        ("a:{\n    x; / q-lint: allow missing-semicolon\n    x\n  }", &[("missing-semicolon", "a:{\n    x; / q-lint: allow missing-semicolon\n    x\n  }"), ("allow-comment", "missing-semicolon")]),
        // What an excused line holds is laid out from where that line is.
        ("f:{\n    / q-lint: allow layout\n  g:{\n      1\n    };\n    g 1\n  };", &[]),
        // A name that is no rule, or excuses nothing, a rule that is off included.
        ("/ q-lint: allow nope, global-set\nf:{a+:1};", &[("allow-comment", "nope")]),
        ("/ q-lint: allow global-set, off\na:1;", &[("allow-comment", "global-set"), ("allow-comment", "off")]),
        ("a:1; / q-lint: allow missing-semicolon\nb:1", &[("allow-comment", "missing-semicolon"), ("missing-semicolon", "b:1")]),
        ("a:1;\n/ q-lint: allow global-set", &[("allow-comment", "global-set")]),
        ("/ q-lint: global-set\nf:{a+:1};", &[]),
        ("/ q-lint: alow global-set\nf:{a+:1};", &[("allow-comment", "alow global-set"), ("global-set", "a")]),
        ("/ q-lint: allow\na:1;", &[("allow-comment", "allow")]),
        // No comment: a string, a block, or not a word to q-lint.
        ("a:\"/ q-lint: allow nope\";\n/ see q-lint: allow nope\n/\nq-lint: allow nope\n\\", &[]),
    ];

    #[test]
    fn excuses() {
        let config = Config::parse(CONFIG).unwrap();
        for (src, want) in CASES {
            let found = lint(src, &config);
            let found: Vec<(&str, &str)> = (found.iter())
                .map(|f| (f.rule.as_str(), &src[f.range]))
                .collect();
            assert_eq!(found, *want, "{src:?}");
        }
    }

    #[test]
    fn fix_leaves_excused_code() {
        let config = Config::parse(CONFIG).unwrap();
        let src = "a:1 / q-lint: allow missing-semicolon\nb:1\nf:{\n  / q-lint: allow layout\n  a;\n  b};";
        let want = "a:1 / q-lint: allow missing-semicolon\nb:1;\nf:{\n  / q-lint: allow layout\n  a;\n    b};";
        assert_eq!(fix(src, &config, true), want);
        // Moving a closer would part a comment from what it excuses.
        let config = Config::parse("[layout]\ncloser_indent = 2\ncloser_own_line = true").unwrap();
        let src = "f:{\n    a:1; 2} / q-lint: allow unused-local\ng:{\n    3}";
        let want = "f:{\n    a:1; 2} / q-lint: allow unused-local\ng:{\n    3\n  }";
        assert_eq!(fix(src, &config, true), want);
    }

    /// Turned off, `allow-comment` still leaves the others' findings excused.
    #[test]
    fn off() {
        let config = Config::parse("[rules]\nallow-comment = \"off\"").unwrap();
        let src = "/ q-lint: allow unused-local, nope\nf:{a:1; 2}";
        assert_eq!(lint(src, &config), []);
    }
}
