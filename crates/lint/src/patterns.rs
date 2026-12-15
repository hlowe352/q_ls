//! Rules a config writes as q patterns (`[[rule]]` in `.q-lint.toml`):
//!
//! ```toml
//! [[rule]]
//! id = "no-global-assign-in-lambda"
//! message = "`$N::` assigns a global from inside a function"
//! level = "warning"            # the default
//! pattern = "$N::$V"
//! inside = "lambda"            # or "query"; `not_inside` excludes one
//! where.N = { kind = "global", not_name = '^\.z\.' }
//! ```
//!
//! A pattern is one q expression. `$` and an uppercase letter starts a
//! placeholder (`$X`, `$ARG`; `$x` is q's cast), which matches any one
//! expression; a placeholder used twice matches the same tree twice. The
//! pattern matches code with the same tree, whatever its blanks and
//! comments, reading through parentheses around anything but a verb
//! (`(a):1` is `a:1`, but `(+) x` is not `+ x`, nor `(v)::1` the view
//! `v::1`; nor does `+[$A;$B]` match `(+)[1;2]`). `where` puts conditions
//! on a placeholder: its `kind` (`name`, `local`, `param`, `global`,
//! `column`, `builtin`, `literal`, `lambda`), as the binder reads it, and a
//! regex its text must (`name`) or must not (`not_name`) match. `inside`
//! and `not_inside` take `lambda` or `query` (a query's columns, groups,
//! order or `where`; not a functional `?[…]`). The message names a
//! placeholder's text by `$X`.

use std::collections::HashMap;
use std::sync::OnceLock;

use q_analysis::binder::{Role, Symbol};
use q_analysis::builtins::is_builtin;
use q_analysis::syntax::{code_range, first_token, in_row_context};
use q_parser::{SyntaxElement, SyntaxKind, SyntaxNode, TextRange};
use regex::Regex;
use serde::Deserialize;

use crate::{Level, Source};

/// The identifier a placeholder `$X` is parsed as.
const PREFIX: &str = "qlint_";

/// A placeholder in a pattern or a message: `$` and an uppercase letter.
fn placeholders() -> &'static Regex {
    static PLACEHOLDER: OnceLock<Regex> = OnceLock::new();
    PLACEHOLDER.get_or_init(|| Regex::new(r"\$([A-Z][A-Z0-9_]*)").expect("a valid regex"))
}

/// A `[[rule]]` as the config writes it.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawPattern {
    id: String,
    message: String,
    pattern: String,
    #[serde(default = "warning")]
    level: Level,
    inside: Option<Scope>,
    not_inside: Option<Scope>,
    #[serde(default, rename = "where")]
    conditions: HashMap<String, RawCondition>,
}

fn warning() -> Level {
    Level::Warning
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawCondition {
    kind: Option<Kind>,
    name: Option<String>,
    not_name: Option<String>,
}

/// Where a match must (or must not) be.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Scope {
    Lambda,
    Query,
}

/// What a placeholder's expression must be.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Kind {
    Name,
    Local,
    Param,
    Global,
    Column,
    Builtin,
    Literal,
    Lambda,
}

/// A pattern rule, ready to match.
#[derive(Debug)]
pub struct Pattern {
    pub id: String,
    pub level: Level,
    message: String,
    /// The pattern's expression, as q-parser reads it.
    tree: SyntaxNode,
    inside: Option<Scope>,
    not_inside: Option<Scope>,
    conditions: HashMap<String, Condition>,
}

#[derive(Debug)]
struct Condition {
    kind: Option<Kind>,
    name: Option<Regex>,
    not_name: Option<Regex>,
}

impl Pattern {
    /// `raw`, checked: its pattern one well-formed q expression, its
    /// regexes valid, and its conditions on placeholders it has.
    pub(crate) fn compile(raw: RawPattern) -> Result<Self, String> {
        let marks = placeholders();
        let text = marks.replace_all(&raw.pattern, format!("{PREFIX}$1"));
        let parse = q_parser::parse(&text);
        let fail = |why: String| format!("rule `{}`: {why}", raw.id);
        if let Some(e) = parse.errors.first() {
            return Err(fail(format!("pattern: {}", e.message)));
        }
        let root = parse.syntax();
        let exprs: Vec<SyntaxNode> = (root.children())
            .filter(|c| c.kind() == SyntaxKind::ExprStmt)
            .filter_map(|s| s.first_child())
            .collect();
        let [tree] = exprs.as_slice() else {
            return Err(fail("a pattern is one q expression".into()));
        };
        let tree = tree.clone();
        let names: Vec<String> = marks
            .captures_iter(&raw.pattern)
            .map(|c| c[1].to_string())
            .collect();
        // A placeholder joined to other text (`x$X`, `` `$X ``) is no name.
        let standing: Vec<String> = tree.descendants().filter_map(|n| placeholder(&n)).collect();
        if let Some(name) = names.iter().find(|n| !standing.contains(n)) {
            return Err(fail(format!("`${name}` must stand alone, as a name would")));
        }
        let regex = |r: Option<String>| {
            r.map(|r| Regex::new(&r).map_err(|e| fail(e.to_string())))
                .transpose()
        };
        let mut conditions = HashMap::new();
        for (name, c) in raw.conditions {
            if !names.contains(&name) {
                return Err(fail(format!(
                    "`where.{name}`: the pattern has no `${name}`"
                )));
            }
            let condition = Condition {
                kind: c.kind,
                name: regex(c.name)?,
                not_name: regex(c.not_name)?,
            };
            conditions.insert(name, condition);
        }
        Ok(Pattern {
            id: raw.id,
            level: raw.level,
            message: raw.message,
            tree,
            inside: raw.inside,
            not_inside: raw.not_inside,
            conditions,
        })
    }

    /// Each match in `source`: the text it covers, and the message with
    /// its placeholders' text.
    pub(crate) fn find(&self, source: &Source) -> Vec<(TextRange, String)> {
        // A placeholder matches anything; else only a node of the pattern's kind.
        let kind = placeholder(&noun(&self.tree))
            .is_none()
            .then(|| noun(&self.tree).kind());
        (source.root.descendants())
            // A node in parentheses is read from inside them.
            .filter(|node| {
                node.kind() != SyntaxKind::Root
                    && noun(node) == *node
                    && kind.is_none_or(|k| node.kind() == k)
            })
            .filter_map(|node| {
                let mut bound = HashMap::new();
                if !matches(&self.tree, &node, &mut bound) {
                    return None;
                }
                let within = |s: Scope| s.contains(&node);
                if self.inside.is_some_and(|s| !within(s)) || self.not_inside.is_some_and(within) {
                    return None;
                }
                let holds = self
                    .conditions
                    .iter()
                    .all(|(name, c)| bound.get(name.as_str()).is_some_and(|n| c.holds(n, source)));
                let message = placeholders().replace_all(&self.message, |c: &regex::Captures| {
                    bound
                        .get(&c[1])
                        .map_or(c[0].to_string(), |n| text(n, source.text).to_string())
                });
                holds.then(|| (code_range(&node), message.into_owned()))
            })
            .collect()
    }
}

impl Scope {
    /// Is `node` in this scope: in a lambda, or read as part of a query
    /// (a column, group, order or `where`, not a lambda in one)?
    fn contains(self, node: &SyntaxNode) -> bool {
        match self {
            Scope::Lambda => node
                .ancestors()
                .skip(1)
                .any(|a| a.kind() == SyntaxKind::Lambda),
            Scope::Query => in_row_context(node),
        }
    }
}

impl Condition {
    fn holds(&self, node: &SyntaxNode, source: &Source) -> bool {
        let text = text(node, source.text);
        self.name.as_ref().is_none_or(|r| r.is_match(text))
            && !self.not_name.as_ref().is_some_and(|r| r.is_match(text))
            && self.kind.is_none_or(|k| k.holds(node, text, source))
    }
}

impl Kind {
    fn holds(self, node: &SyntaxNode, text: &str, source: &Source) -> bool {
        let bindings = &source.bindings;
        let name = (node.kind() == SyntaxKind::IdentExpr)
            .then(|| first_token(node))
            .flatten()
            .and_then(|t| bindings.name_at(t.text_range().start().into()));
        match self {
            Kind::Literal => matches!(
                node.kind(),
                SyntaxKind::LiteralExpr | SyntaxKind::VectorExpr
            ),
            Kind::Lambda => node.kind() == SyntaxKind::Lambda,
            Kind::Builtin => {
                node.kind() == SyntaxKind::IdentExpr && name.is_none() && is_builtin(text)
            }
            Kind::Name => name.is_some(),
            Kind::Global => name.is_some_and(|n| matches!(n.symbol, Symbol::Global(_))),
            Kind::Local => name.is_some_and(|n| matches!(n.symbol, Symbol::Local { .. })),
            Kind::Column => name.is_some_and(|n| n.role == Role::Column),
            Kind::Param => name.is_some_and(|n| {
                bindings.implicit(&n.symbol).is_some() || source.params.contains(&n.symbol)
            }),
        }
    }
}

/// Does `node` have the tree of `pattern`, each placeholder `bound` to one
/// expression (the same tree each time it recurs)?
fn matches(
    pattern: &SyntaxNode,
    node: &SyntaxNode,
    bound: &mut HashMap<String, SyntaxNode>,
) -> bool {
    let (pattern, node) = (noun(pattern), noun(node));
    if let Some(name) = placeholder(&pattern) {
        if let Some(earlier) = bound.get(name.as_str()).cloned() {
            return matches(&earlier, &node, &mut HashMap::new());
        }
        bound.insert(name, node);
        return true;
    }
    if pattern.kind() != node.kind() {
        return false;
    }
    let (mut want, mut got) = (significant(&pattern), significant(&node));
    loop {
        match (want.next(), got.next()) {
            (None, None) => return true,
            (Some(SyntaxElement::Node(p)), Some(SyntaxElement::Node(n))) => {
                if !matches(&p, &n, bound) {
                    return false;
                }
            }
            (Some(SyntaxElement::Token(p)), Some(SyntaxElement::Token(n)))
                if p.kind() == n.kind() && p.text() == n.text() => {}
            _ => return false,
        }
    }
}

/// `node` read through parentheses, unless they hold a verb (`(+) x` is
/// k's monadic `+`, not `+ x`) or a `::` target (`(v)::x` assigns once,
/// `v::x` is a view).
fn noun(node: &SyntaxNode) -> SyntaxNode {
    let inner = q_parser::ast::unparen(node);
    let mut after = std::iter::successors(
        node.next_sibling_or_token(),
        SyntaxElement::next_sibling_or_token,
    );
    let target = node.kind() == SyntaxKind::ParenExpr
        && after
            .find(|e| !e.kind().is_trivia())
            .is_some_and(|e| e.kind() == SyntaxKind::ColonColon);
    if inner.kind() == SyntaxKind::VerbExpr || target {
        node.clone()
    } else {
        inner
    }
}

/// The placeholder `node` is, by name (`X` of `$X`).
fn placeholder(node: &SyntaxNode) -> Option<String> {
    let token = first_token(node).filter(|_| node.kind() == SyntaxKind::IdentExpr)?;
    token.text().strip_prefix(PREFIX).map(String::from)
}

/// `node`'s children with no blanks or comments.
fn significant(node: &SyntaxNode) -> impl Iterator<Item = SyntaxElement> + use<> {
    (node.children_with_tokens()).filter(|e| !e.kind().is_trivia())
}

/// The text `node` covers in `source` ([`code_range`]): no comment or blank
/// before it.
fn text<'a>(node: &SyntaxNode, source: &'a str) -> &'a str {
    source[code_range(node)].trim_end()
}

#[cfg(test)]
mod tests {
    use crate::{Config, lint};

    /// The text and message of each finding of the one `[[rule]]` whose
    /// body is `rule`, on `src`.
    fn found(rule: &str, src: &str) -> Vec<(String, String)> {
        let config = Config::parse(&format!("[[rule]]\nid = \"r\"\n{rule}")).unwrap();
        let findings = lint(src, &config).into_iter().filter(|f| f.rule == "r");
        findings
            .map(|f| (src[f.range].to_string(), f.message))
            .collect()
    }

    /// `(rule, source, the text of each match)`.
    #[rustfmt::skip]
    const MATCHES: &[(&str, &str, &[&str])] = &[
        (r#"message = "m"
pattern = "count each $X""#, "a:count each b; count each (c;d); count b", &["count each b", "count each (c;d)"]),
        // Blanks and comments don't matter; parentheses around a noun don't either.
        (r#"message = "m"
pattern = "$A+1""#, "x:b +  1; (b)+1; b+2", &["b +  1", "(b)+1"]),
        // ...but they do around a verb: `(+) x` is not `+ x`.
        (r#"message = "m"
pattern = "f[$X]""#, "f[(+)]; f[1]", &["f[(+)]", "f[1]"]),
        (r#"message = "m"
pattern = "(+) $X""#, "(+) 1; + 1", &["(+) 1"]),
        // A placeholder used twice matches the same text.
        (r#"message = "m"
pattern = "$X~$X""#, "a~a; a~b; (1 2)~1 2; (a+b)~a + b", &["a~a", "(1 2)~1 2", "(a+b)~a + b"]),
        // Parentheses on a `::` target make an assignment, not a view.
        (r#"message = "m"
pattern = "v::$X""#, "v::1; (v)::2", &["v::1"]),
        (r#"message = "m"
pattern = "(v)::$X""#, "v::1; (v)::2", &["(v)::2"]),
        // `$x` is q's cast, not a placeholder.
        (r#"message = "m"
pattern = "\"j\"$x""#, "\"j\"$x; \"j\"$y", &["\"j\"$x"]),
        (r#"message = "m"
pattern = "$N::$V"
inside = "lambda""#, "a::1; f:{b::2; c:3}", &["b::2"]),
        (r#"message = "m"
pattern = "$N::$V"
not_inside = "lambda""#, "a::1; f:{b::2}", &["a::1"]),
        (r#"message = "m"
pattern = "$X=$Y"
inside = "query""#, "select from t where a=1; a=1", &["a=1"]),
        (r#"message = "m"
pattern = "$X=1"
inside = "query""#, "select from t where {[c] c=1}[d], e=1", &["e=1"]),  // a lambda in one is its own
        (r#"message = "m"
pattern = "$N:$V"
where.N = { kind = "local" }"#, "a:1; f:{b:2; .c.d:3}", &["b:2"]),
        (r#"message = "m"
pattern = "$N:$V"
where.N = { kind = "global", not_name = '^\.c\.' }"#, "a:1; {b:2; .c.d:3; e::4}[]", &["a:1"]),
        (r#"message = "m"
pattern = "$F $X"
where.F = { kind = "builtin" }
where.X = { kind = "param" }"#, "f:{[p] count p; g p; count q}; h:{count x}", &["count p", "count x"]),
        (r#"message = "m"
pattern = "$X+$Y"
where.X = { kind = "literal" }
where.Y = { kind = "name", name = "^a" }"#, "1+ab; 1+b; c+ab", &["1+ab"]),
        (r#"message = "m"
pattern = "$C $F"
where.C = { kind = "column" }
where.F = { kind = "lambda" }"#, "select from t where a {x}; b {x}", &["a {x}"]),
        (r#"message = "m"
pattern = "f[$X]"
level = "off""#, "f[1]", &[]),
        (r#"message = "m"
pattern = "f[;$X]""#, "f[1;]; f[;2]", &["f[;2]"]),
    ];

    #[test]
    fn matches() {
        for (rule, src, want) in MATCHES {
            let got: Vec<String> = found(rule, src).into_iter().map(|(t, _)| t).collect();
            assert_eq!(got, *want, "rule {rule:?} on {src:?}");
        }
    }

    #[test]
    fn message_names_placeholders() {
        let rule = "message = \"`$N` assigned $V\"\npattern = \"$N::$V\"";
        assert_eq!(
            found(rule, "f:{ab::1+2}"),
            [("ab::1+2".to_string(), "`ab` assigned 1+2".to_string())]
        );
        // `$N` is no part of `$NAME`, nor `$Z` a placeholder of the pattern.
        let names = "message = \"$N $NAME $Z\"\npattern = \"$N+$NAME\"";
        assert_eq!(found(names, "a+b")[0].1, "a b $Z");
        // A comment before the placeholder's text is no part of it.
        let found = found(rule, "f:{x;\n / why\n ab::1}");
        assert_eq!(found[0].1, "`ab` assigned 1");
    }

    #[test]
    fn rejects() {
        #[rustfmt::skip]
        let cases = [
            ("message = \"m\"\npattern = \"f[\"", "rule `r`: pattern: "),
            ("message = \"m\"\npattern = \"a; b\"", "rule `r`: a pattern is one q expression"),
            ("message = \"m\"\npattern = \"\"", "rule `r`: a pattern is one q expression"),
            ("message = \"m\"\npattern = \"$X\"\nwhere.Y = { kind = \"local\" }", "`where.Y`: the pattern has no `$Y`"),
            ("message = \"m\"\npattern = \"$X\"\nwhere.X = { name = \"(\" }", "rule `r`: regex parse error"),
            ("message = \"m\"\npattern = \"$X\"\nwhere.X = { kind = \"thing\" }", "unknown variant `thing`"),
            ("pattern = \"$X\"", "missing field `message`"),
            ("message = \"m\"\npattern = \"x$X\"", "`$X` must stand alone"),
            ("message = \"m\"\npattern = \"`$X\"", "`$X` must stand alone"),
            ("message = \"m\"\npattern = \"$X\"\nwhere.X = { not_name = \"(\" }", "rule `r`: regex parse error"),
        ];
        for (rule, error) in cases {
            let got = Config::parse(&format!("[[rule]]\nid = \"r\"\n{rule}")).unwrap_err();
            assert!(got.contains(error), "{rule}: {got}");
        }
        let twice = "[[rule]]\nid = \"unreachable\"\nmessage = \"m\"\npattern = \"1\"";
        assert_eq!(
            Config::parse(twice).unwrap_err(),
            "rule `unreachable` is defined twice"
        );
        let rule = "[[rule]]\nid = \"a\"\nmessage = \"m\"\npattern = \"1\"\n";
        let err = Config::parse(&format!("{rule}{rule}")).unwrap_err();
        assert_eq!(err, "rule `a` is defined twice");
    }
}
