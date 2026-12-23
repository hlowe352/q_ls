//! q-lint: opinions about q code that runs. q-ls reports only code q
//! errors on; a linter reports what a team would rather not write, by
//! rules it can turn off or raise ([`config`]). Each finding names its
//! rule, and some carry a [`Fix`] that [`fix`] applies. A comment can
//! excuse one where it is ([`allow`]).

pub mod allow;
pub mod config;
pub mod layout;
mod lines;
pub mod patterns;
mod rules;

use std::collections::HashSet;

use q_analysis::binder::{Bindings, Role, Symbol};
use q_analysis::syntax::{code_range, tokens};
use q_parser::{SyntaxElement, SyntaxKind, SyntaxNode, TextRange, TextSize, WalkEvent};

use allow::Allowed;
pub use config::{Config, Level};
use lines::Lines;
use rules::Check;
pub use rules::RULES;

/// A rule's finding: the text it covers, why, and how to fix it if a rule
/// knows.
#[derive(Debug, PartialEq, Eq)]
pub struct Finding {
    pub rule: String,
    pub level: Level,
    pub range: TextRange,
    pub message: String,
    pub fix: Option<Fix>,
}

/// What a rule finds, before the config gives it a level.
pub(crate) struct Hit {
    pub(crate) range: TextRange,
    pub(crate) message: String,
    pub(crate) fix: Option<Fix>,
}

impl Hit {
    pub(crate) fn new(range: TextRange, message: String) -> Self {
        Hit {
            range,
            message,
            fix: None,
        }
    }

    pub(crate) fn fixed_by(self, fix: Option<Fix>) -> Self {
        Hit { fix, ..self }
    }

    /// The finding it is of rule `rule`, which reports at `level`.
    fn under(self, rule: &str, level: Level) -> Finding {
        Finding {
            rule: rule.to_string(),
            level,
            range: self.range,
            message: self.message,
            fix: self.fix,
        }
    }
}

/// An edit that fixes a finding: `text` in place of `range`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fix {
    pub range: TextRange,
    pub text: String,
    pub kind: FixKind,
}

/// How far a fix changes the code, which decides how it is checked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FixKind {
    /// Only blanks and line breaks: the code's tokens stay the same.
    Layout,
    /// The code changes, but does what it did.
    Safe,
    /// The code may change what it does (deleting code that never runs can
    /// make a local a global): only on request.
    Unsafe,
}

/// A parsed q file, as the rules read it.
pub struct Source<'a> {
    pub(crate) text: &'a str,
    pub(crate) lines: Lines<'a>,
    /// What its comments allow.
    pub(crate) allowed: Vec<Allowed>,
    pub(crate) root: SyntaxNode,
    pub(crate) bindings: Bindings,
    /// The symbols a signature binds.
    pub(crate) params: HashSet<Symbol>,
}

impl<'a> Source<'a> {
    #[must_use]
    pub fn new(text: &'a str) -> Self {
        let root = q_parser::parse(text).syntax();
        let bindings = Bindings::build(&root);
        let lines = Lines::new(text);
        let params = (bindings.names().iter())
            .filter(|n| n.role == Role::Param)
            .map(|n| n.symbol.clone())
            .collect();
        Source {
            text,
            allowed: allow::allowed(&root, &lines),
            lines,
            root,
            bindings,
            params,
        }
    }
}

/// Every finding of the rules `config` leaves on, built-in and pattern, in
/// source order, but those a comment excuses ([`allow`]).
#[must_use]
pub fn lint(text: &str, config: &Config) -> Vec<Finding> {
    findings(&Source::new(text), config)
}

fn findings(source: &Source, config: &Config) -> Vec<Finding> {
    let mut findings = Vec::new();
    let mut node_rules = Vec::new();
    let mut comments = None;
    for rule in RULES {
        match (config.level(rule), rule.check) {
            (None, _) => {}
            (Some(level), Check::Node(check)) => node_rules.push((rule.id, level, check)),
            (Some(level), Check::File(check)) => {
                findings.extend(check(source).into_iter().map(|h| h.under(rule.id, level)));
            }
            (Some(level), Check::Allow) => comments = Some((rule.id, level)),
        }
    }
    for node in source.root.descendants() {
        for &(id, level, check) in &node_rules {
            findings.extend(check(source, &node).map(|h| h.under(id, level)));
        }
    }
    for p in config.patterns.iter().filter(|p| p.level != Level::Off) {
        findings.extend((p.find(source).into_iter()).map(|h| h.under(&p.id, p.level)));
    }
    if let Some(l) = &config.layout {
        findings.extend((l.check(source).into_iter()).map(|h| h.under("layout", l.level)));
    }
    let unneeded = allow::excuse(source, config, &mut findings);
    if let Some((id, level)) = comments {
        findings.extend(unneeded.into_iter().map(|h| h.under(id, level)));
    }
    findings.sort_by(|a, b| (a.range.start(), &a.rule).cmp(&(b.range.start(), &b.rule)));
    findings
}

/// `text` with the fixes of the findings `config` reports applied, and the
/// unsafe ones too if `risky`: layout fixes first, then the others, until
/// none is left. No fix but an unsafe one drops a comment. Each top-level
/// statement's fixes are kept if it parses with no more errors than before,
/// to the same tree but for what they replace, and go in halves if not.
#[must_use]
pub fn fix(text: &str, config: &Config, risky: bool) -> String {
    let mut text = text.to_string();
    // Each round applies what the last one's fixes left to fix.
    for _ in 0..8 {
        let start = text.clone();
        for layout in [true, false] {
            let source = Source::new(&text);
            let wanted = |f: &Fix| match f.kind {
                FixKind::Layout => layout,
                FixKind::Safe => !layout && keeps_comments(&source, f),
                FixKind::Unsafe => !layout && risky,
            };
            let mut fixes: Vec<Fix> = (findings(&source, config).into_iter())
                .filter_map(|f| f.fix.filter(wanted))
                .collect();
            // Back to front, so each edit leaves the earlier ranges where they were.
            fixes.sort_by_key(|f| std::cmp::Reverse(f.range.start()));
            fixes.dedup_by(|later, earlier| later.range.end() > earlier.range.start());
            text = fix_statements(&source, &fixes);
        }
        if text == start {
            break;
        }
    }
    text
}

/// Does `fix`'s text hold the comments of what it replaces?
fn keeps_comments(source: &Source, fix: &Fix) -> bool {
    let comments = |node: &SyntaxNode, within: TextRange| -> Vec<String> {
        tokens(node)
            .filter(|t| matches!(t.kind(), SyntaxKind::LineComment | SyntaxKind::CommentBlock))
            .filter(|t| within.contains_range(t.text_range()))
            .map(|t| t.text().to_string())
            .collect()
    };
    let replaced = source.root.covering_element(fix.range).into_node();
    let new = q_parser::parse(&fix.text).syntax();
    replaced.is_none_or(|r| comments(&r, fix.range) == comments(&new, new.text_range()))
}

/// `source`'s text with `fixes` (sorted back to front) applied as far as
/// they are sound, each statement line (one starting at column 0) on its
/// own: q reads it apart from the rest, so checking one costs its length,
/// not the file's.
fn fix_statements(source: &Source, mut fixes: &[Fix]) -> String {
    let mut out = source.text.to_string();
    let mut starts: Vec<TextSize> = (source.root.children())
        .map(|s| code_range(&s).start())
        .filter(|&at| source.text[..usize::from(at)].ends_with('\n'))
        .collect();
    starts.insert(0, TextSize::new(0));
    let mut end = out.len();
    for start in starts.into_iter().rev() {
        let (here, before) = fixes.split_at(fixes.partition_point(|f| f.range.start() >= start));
        let at = usize::from(start);
        if !here.is_empty() {
            let here: Vec<Fix> = (here.iter().cloned())
                .map(|f| Fix {
                    range: f.range - start,
                    ..f
                })
                .collect();
            out.replace_range(at..end, &apply_sound(&source.text[at..end], &here));
        }
        (fixes, end) = (before, at);
    }
    out
}

/// `text` with as many of `fixes` (sorted back to front) as keep it
/// sound: all of them if they do, else each half in turn.
fn apply_sound(text: &str, fixes: &[Fix]) -> String {
    let all = apply(text, fixes);
    if sound(text, &all, fixes) {
        all
    } else if let [_] = fixes {
        text.to_string()
    } else {
        // The back half first: its edits leave the front half's ranges be.
        let (back, front) = fixes.split_at(fixes.len() / 2);
        apply_sound(&apply_sound(text, back), front)
    }
}

/// `text` with `fixes`, sorted back to front, applied.
pub(crate) fn apply(text: &str, fixes: &[Fix]) -> String {
    let mut out = text.to_string();
    for fix in fixes {
        out.replace_range(std::ops::Range::<usize>::from(fix.range), &fix.text);
    }
    out
}

/// Does `new`, `old` with `fixes` (sorted back to front) applied, parse
/// with no more errors than `old`, to `old`'s tree with each fix's own in
/// place of what it replaces (nothing, for a layout fix)? So no edit joins
/// what is next to it: `x -a:1` to `x -1`, or `1 2 a:3` to the vector `1 2 3`.
pub(crate) fn sound(old: &str, new: &str, fixes: &[Fix]) -> bool {
    let (before, after) = (q_parser::parse(old), q_parser::parse(new));
    after.errors.len() <= before.errors.len()
        && shape(&before.syntax(), fixes) == shape(&after.syntax(), &[])
}

/// A step of a walk over a tree.
#[derive(Debug, PartialEq, Eq)]
enum Step {
    Enter(SyntaxKind),
    Token(SyntaxKind, String),
    Leave,
}

/// The walk over `root`, past blanks and comments, with the walk over each
/// of `fixes`' text (sorted back to front) in place of what it replaces. A
/// node that only wraps another is no step, so a fix may replace the one
/// expression of a statement or a list of columns; nor is a root, so a fix
/// may be a token alone. One that replaces nothing goes in after all that
/// ends where it is: a statement's `;` ends that statement.
fn shape(root: &SyntaxNode, fixes: &[Fix]) -> Vec<Step> {
    let wraps = |node: &SyntaxNode| {
        let mut parts = (node.children_with_tokens()).filter(|e| !e.kind().is_trivia());
        let first = parts.next();
        node.kind() == SyntaxKind::Root
            || first.is_none_or(|e| e.as_node().is_some()) && parts.next().is_none()
    };
    let written = |fix: &Fix| shape(&q_parser::parse(fix.text.trim_start()).syntax(), &[]);
    let mut fixes = fixes.iter().rev().peekable();
    let mut steps = Vec::new();
    let mut filled = None;
    let mut walk = root.preorder_with_tokens();
    while let Some(event) = walk.next() {
        let element = match event {
            WalkEvent::Enter(element) => element,
            WalkEvent::Leave(element) => {
                steps.extend(
                    element
                        .into_node()
                        .filter(|n| !wraps(n))
                        .map(|_| Step::Leave),
                );
                continue;
            }
        };
        if element.kind().is_trivia() {
            continue;
        }
        let range = element.as_node().map_or(element.text_range(), code_range);
        while let Some(passed) = fixes.next_if(|f| f.range.end() <= range.start()) {
            if passed.range.is_empty() {
                steps.extend(written(passed));
            }
        }
        if let Some(fix) = fixes.peek().filter(|f| f.range.contains_range(range)) {
            if filled.replace(fix.range) != Some(fix.range) {
                steps.extend(written(fix));
            }
            walk.skip_subtree();
            walk.next(); // its `Leave`
            continue;
        }
        match element {
            SyntaxElement::Node(n) if wraps(&n) => {}
            SyntaxElement::Node(n) => steps.push(Step::Enter(n.kind())),
            SyntaxElement::Token(t) => steps.push(Step::Token(t.kind(), t.text().to_string())),
        }
    }
    steps.extend(fixes.filter(|f| f.range.is_empty()).flat_map(written));
    steps
}

#[cfg(test)]
mod tests {
    use crate::{Config, fix};

    const LAYOUT: &str =
        "[layout]\nindent = 4\ncloser_indent = 2\ncloser_own_line = true\nblank_lines = 1";

    const SPACE: &str = "[layout]\nassign_space = true";
    const LOAD: &str = "[rules]\nload-command = \"warning\"";
    const SEMICOLON: &str = "[rules]\nmissing-semicolon = \"warning\"";

    /// `(config, source, fixed with safe fixes, fixed with unsafe ones too)`.
    #[rustfmt::skip]
    const FIXES: &[(&str, &str, &str, &str)] = &[
        (LAYOUT, "f:{[x]\n  g x;\n      h x}", "f:{[x]\n    g x;\n    h x\n  }", "f:{[x]\n    g x;\n    h x\n  }"),
        (LAYOUT, "f:{[x]\n/ a\n  /\n  g x;\n  / b\n  }", "f:{[x]\n    / a\n    /\n    g x;\n    / b\n  }", "f:{[x]\n    / a\n    /\n    g x;\n    / b\n  }"),
        (LAYOUT, "a:1\nf:{\n    1\n  }\n\n\nc:3", "a:1\n\nf:{\n    1\n  }\n\nc:3", "a:1\n\nf:{\n    1\n  }\n\nc:3"),
        (LAYOUT, "a:1\n/ why\nf:{\n    1\n  }", "a:1\n\n/ why\nf:{\n    1\n  }", "a:1\n\n/ why\nf:{\n    1\n  }"),
        (LAYOUT, "a:1\n\n/ x\n\n/ why\nf:{\n    1\n  }", "a:1\n\n/ x\n\n/ why\nf:{\n    1\n  }", "a:1\n\n/ x\n\n/ why\nf:{\n    1\n  }"), // two blank lines around a comment: no fix
        ("", "f:{a:g x; 2}", "f:{g x; 2}", "f:{g x; 2}"),                  // the value still runs
        ("", "f:{x:2; x -a:1}", "f:{x:2; x -a:1}", "f:{x:2; x -a:1}"),     // `x -1` would be a literal
        ("", "f:{1 2 a:3}", "f:{1 2 a:3}", "f:{1 2 a:3}"),                  // ...`1 2 3` a vector
        ("", "f:{1 a:2}", "f:{1 a:2}", "f:{1 a:2}"),
        ("", "f:{g a:3}", "f:{g 3}", "f:{g 3}"),                            // an application stays one
        ("", "f:{(a):1; 2}", "f:{1; 2}", "f:{1; 2}"),
        ("", "f:{a:b:c:1; 2}", "f:{1; 2}", "f:{1; 2}"),
        ("", "f:{a: / why\n 1; 2}", "f:{a: / why\n 1; 2}", "f:{a: / why\n 1; 2}"), // a comment stays
        ("", "f:{f[a:1]; x:a:2}", "f:{f[1]; x:2}", "f:{f[1]; x:2}"),
        ("", "f:{(a;b):1 2; a}", "f:{(a;b):1 2; a}", "f:{(a;b):1 2; a}"),  // a pattern stays
        ("", "f:{:1; 2; 3}", "f:{:1; 2; 3}", "f:{:1}"),                     // deleting code is unsafe
        ("", "f:{a:1; :2; a}", "f:{a:1; :2; a}", "f:{1; :2}"),             // ...and fixes what it leaves
        (LAYOUT, "f:{[x]\r\n  g x}", "f:{[x]\r\n    g x\r\n  }", "f:{[x]\r\n    g x\r\n  }"), // CRLF stays
        (LAYOUT, "k)f:{x+\n 1}", "k)f:{x+\n 1}", "k)f:{x+\n 1}"),          // a k line's newlines part items
        ("[[rule]]\nid = \"c\"\nmessage = \"m\"\npattern = \"count each $X\"\nfix = \"count'[$X]\"",
            "a:count each b", "a:count'[b]", "a:count'[b]"),
        // One argument needs no list.
        ("", ".[f;enlist x+1;{0}]", "@[f;x+1;{0}]", "@[f;x+1;{0}]"),
        ("", ".Q.trpd[f;enlist[x];g]", ".Q.trp[f;x;g]", ".Q.trp[f;x;g]"),
        ("", "(.)[d;(enlist`k);:;-1]", "(@)[d;`k;:;-1]", "(@)[d;`k;:;-1]"),
        ("", "f . enlist -1", "f @ -1", "f @ -1"),
        ("", "f . enlist (::)", "f @ (::)", "f @ (::)"),
        // A slot's expression may be no operand.
        ("", "f . enlist[::]", "f @ (::)", "f @ (::)"),
        ("", "f . enlist[+/]", "f @ (+/)", "f @ (+/)"),
        ("", "f . enlist[in]", "f @ (in)", "f @ (in)"),
        ("", "f .(enlist['[g;h]])", "f @('[g;h])", "f @('[g;h])"),
        ("", "f . enlist[b:+]", "f @ (b:+)", "f @ (b:+)"),
        ("", "f . enlist[[1;2]]", "f . enlist[[1;2]]", "f . enlist[[1;2]]"), // `([1;2])` is a dictionary
        ("", "f . enlist[x]", "f @ x", "f @ x"),
        ("", "f . @[;1+2]enlist", "f @ (1+2)", "f @ (1+2)"),
        ("", "f . enlist[1 2]", "f @ 1 2", "f @ 1 2"),
        ("", "f . enlist[{x}]", "f @ {x}", "f @ {x}"),
        ("", ".[f;enlist[+/]]", "@[f;+/]", "@[f;+/]"), // `f @ ::` is a projection
        ("", ".[.[f;enlist g;0];enlist .[h;enlist x];1]", "@[@[f;g;0];@[h;x];1]", "@[@[f;g;0];@[h;x];1]"),
        ("", ".[f;enlist / why\n x;0]", ".[f;enlist / why\n x;0]", ".[f;enlist / why\n x;0]"), // a comment stays
        ("", "f:{(a:+) x}", "f:{(a:+) x}", "f:{(a:+) x}"), // `(+) x` is k's monadic `+`
        ("", "f:{x (a:(+)) y}", "f:{x (a:(+)) y}", "f:{x (a:(+)) y}"),
        ("", "f:{a:1; a::2}", "f:{a:1; a::2}", "f:{a:1; a::2}"), // without `a:`, `a::` would assign the global
        ("", "f:{a:[1;2]; 3}", "f:{a:[1;2]; 3}", "f:{a:[1;2]; 3}"),
        ("", "f:{f a:[1;2]}", "f:{f a:[1;2]}", "f:{f a:[1;2]}"),
        ("", "f:{f[0]a:-1}", "f:{f[0]a:-1}", "f:{f[0]a:-1}"),
        // A call of four arguments may be a query, which reads locals by symbol.
        ("", "f:{a:5; $[x;?;!][t;w;0b;()]}", "f:{a:5; $[x;?;!][t;w;0b;()]}", "f:{5; $[x;?;!][t;w;0b;()]}"),
        ("", "f:{[q] a:5; q[t;w;0b;()]}", "f:{[q] a:5; q[t;w;0b;()]}", "f:{[q] 5; q[t;w;0b;()]}"),
        ("", "f:{a:5; if[x;1;2;3]; @[x;1;+;2]}", "f:{5; if[x;1;2;3]; @[x;1;+;2]}", "f:{5; if[x;1;2;3]; @[x;1;+;2]}"),
        // A pattern's fix must read as its template does, its placeholders whole.
        ("[[rule]]\nid = \"c\"\nmessage = \"m\"\npattern = \"not $X=$Y\"\nfix = \"$X<>$Y\"",
            "not (a+1)=b", "(a+1)<>b", "(a+1)<>b"), // the code's own parentheses
        ("[[rule]]\nid = \"c\"\nmessage = \"m\"\npattern = \"$X=$Y\"\nfix = \"$Y~$X\"",
            "1=a+b", "1=a+b", "1=a+b"), // `a+b~1` is `a+(b~1)`
        ("[[rule]]\nid = \"c\"\nmessage = \"m\"\npattern = \"$X=$Y\"\nfix = \"($Y)~$X\"",
            "1=a+b", "(a+b)~1", "(a+b)~1"),
        ("[[rule]]\nid = \"c\"\nmessage = \"m\"\npattern = \"count each $X\"\nfix = \"count'[$X]\"",
            "a:count / why\n each b", "a:count / why\n each b", "a:count / why\n each b"), // a comment stays
        ("[[rule]]\nid = \"c\"\nmessage = \"m\"\npattern = \"$X+$Y\"\nfix = \"$Y+$X\"\nwhere.X = { kind = \"literal\" }",
            "1+b", "b+1", "b+1"), // `$X` no longer holds
        ("[[rule]]\nid = \"c\"\nmessage = \"m\"\npattern = \"count each $X\"\nfix = \"count'[$X]\"",
            "a:count / n\n each (1; / n\n 2)", "a:count / n\n each (1; / n\n 2)", "a:count / n\n each (1; / n\n 2)"), // ...each of two alike
        ("[[rule]]\nid = \"c\"\nmessage = \"m\"\npattern = \"$F[$X]\"\nfix = \"$F $X\"",
            "(+)[x]", "(+)[x]", "(+)[x]"), // `(+) x` is monadic `+`
        ("", "f:{a: / b\n (1; / bb\n 2);3}", "f:{a: / b\n (1; / bb\n 2);3}", "f:{a: / b\n (1; / bb\n 2);3}"),
        // One refused fix leaves the others of its statement.
        ("", "f:{[x] a:g x; x -b:1; c:2; x}", "f:{[x] g x; x -b:1; 2; x}", "f:{[x] g x; x -b:1; 2; x}"),
        ("", "f:{a:1; 2}\ng:{x -a:1}\nh:{a:1; 2}", "f:{1; 2}\ng:{x -a:1}\nh:{1; 2}", "f:{1; 2}\ng:{x -a:1}\nh:{1; 2}"),
        ("[[rule]]\nid = \"c\"\nmessage = \"m\"\npattern = \"$X+0\"\nfix = \"$X\"",
            "select a+0 from t; 1 (2+0)", "select a from t; 1 (2)", "select a from t; 1 (2)"), // a lone column
        (SPACE, "f:{[x]a:-1;b::a;\"\",c+:1}", "f: {[x]a: -1;b:: a;\"\",c+: 1}", "f: {[x]a: -1;b:: a;\"\",c+: 1}"),
        (SPACE, "a:b:([k:1]v:2)\nv::a", "a: b: ([k: 1]v: 2)\nv:: a", "a: b: ([k: 1]v: 2)\nv:: a"),
        (LOAD, "\\l a.q\n\\l  db \na:1", "system \"l a.q\"\nsystem \"l db\"\na:1", "system \"l a.q\"\nsystem \"l db\"\na:1"),
        (LOAD, "k)\\l a.q", "k)\\l a.q", "k)\\l a.q"), // k has no `system`
        (LOAD, "\\l a.q\u{a0}", "\\l a.q\u{a0}", "\\l a.q\u{a0}"), // part of the name
        (LOAD, "\\l a.q / why", "\\l a.q / why", "\\l a.q / why"), // a comment stays
        // Only an assignment prints nothing without its `;`.
        (SEMICOLON, "a:1 / why\n(b;c):1 2\nl[0]+:1\n(d:2)\nf:{\n  / c\n  x}\nf a\na:", "a:1; / why\n(b;c):1 2;\nl[0]+:1;\n(d:2);\nf:{\n  / c\n  x};\nf a\na:", "a:1; / why\n(b;c):1 2;\nl[0]+:1;\n(d:2);\nf:{\n  / c\n  x};\nf a\na:"),
        // Never in an open bracket or string, which it would not end.
        (SEMICOLON, "f:{", "f:{", "f:{"), (SEMICOLON, "f:{\n", "f:{\n", "f:{\n"), (SEMICOLON, "f:{ / c\n", "f:{ / c\n", "f:{ / c\n"), (SEMICOLON, "f:g[1", "f:g[1", "f:g[1"), (SEMICOLON, "a:(1;2", "a:(1;2", "a:(1;2"),
        (SEMICOLON, "a:\"abc", "a:\"abc", "a:\"abc"),
        (SEMICOLON, "f:{x -a:1; x}", "f:{x -a:1; x};", "f:{x -a:1; x};"), // though a fix within is refused
        (SEMICOLON, "f:{a:1; 2}\nv::a\na:1;b:2", "f:{1; 2};\nv::a\na:1;b:2;", "f:{1; 2};\nv::a\na:1;b:2;"), // with the fixes within
        ("[layout]\nindent = 0", "f:{\n  1\n  }", "f:{\n  1\n  }", "f:{\n  1\n  }"), // never to column 0
        ("[layout]\nindent = 0", "f:{\n  /\n  1\n  }", "f:{\n  /\n  1\n  }", "f:{\n  /\n  1\n  }"), // ...where `/` opens a block
    ];

    #[test]
    fn fixes() {
        for (config, src, safe, risky) in FIXES {
            let config = Config::parse(config).unwrap();
            assert_eq!(fix(src, &config, false), *safe, "safe on {src:?}");
            assert_eq!(fix(src, &config, true), *risky, "unsafe on {src:?}");
        }
    }
}
