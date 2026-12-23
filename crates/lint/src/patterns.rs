//! Rules a config writes as q patterns (`[[rule]]` in `.q-lint.toml`):
//!
//! ```toml
//! [[rule]]
//! id = "global-set-in-function"
//! message = "`$N` is set from inside a function"
//! level = "warning"            # the default
//! pattern = "$N"
//! inside = "lambda"            # or "query"; `not_inside` excludes one
//! where.N = { kind = "global", role = "assigned", not_name = '^\.z\.' }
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
//! `column`, `builtin`, `literal`, `lambda`) and its `role`, as the binder
//! reads them, and a regex its text must (`name`) or must not (`not_name`)
//! match. A name's role is `assigned` where any assignment sets it, whatever
//! its operator (`a:1`, `a::1`, `a+:1`, `a[0]:1`), and `declared` where it is
//! a parameter in its signature (not an implicit `x`). A symbol that names a
//! global, as in `` `a set 1 ``, is that name, its text without the backtick
//! to a regex; what changes one in place (`` delete from `t ``,
//! `` `a xasc`t ``) assigns it. `inside`
//! and `not_inside` take `lambda` or `query` (a query's columns, groups,
//! order or `where`; not a functional `?[…]`). The message names a
//! placeholder's text by `$X`, and so does `fix`, the code a match becomes
//! (`fix = "count'[$X]"`), which `q-lint --fix` applies: one q expression
//! its own pattern doesn't match, as it would be fixed again for ever. A
//! placeholder goes in with the parentheses the code has around it, and
//! only where the result reads as the template does: for `1=a+b`, `$Y=$X`
//! would give `a+b=1`, which q reads as `a+(b=1)`, so only `($Y)=$X` fixes it.

use std::collections::HashMap;
use std::sync::OnceLock;

use q_analysis::binder::{Name, Role, Symbol};
use q_analysis::builtins::is_builtin;
use q_analysis::syntax::{code_range, in_row_context};
use q_parser::ast::{is_literal, name_of, unparen};
use q_parser::{SyntaxElement, SyntaxKind, SyntaxNode};
use regex::Regex;
use serde::Deserialize;

use crate::{Fix, FixKind, Hit, Level, Source, apply, sound};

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
    fix: Option<String>,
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
    role: Option<NameRole>,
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

/// How a placeholder's name must occur.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum NameRole {
    Assigned,
    Declared,
}

/// A pattern rule, ready to match.
#[derive(Debug)]
pub struct Pattern {
    pub id: String,
    pub level: Level,
    message: String,
    /// The code a match becomes, once its placeholders are filled.
    fix: Option<SyntaxNode>,
    /// The pattern's expression, as q-parser reads it.
    tree: SyntaxNode,
    inside: Option<Scope>,
    not_inside: Option<Scope>,
    conditions: HashMap<String, Condition>,
}

#[derive(Debug)]
struct Condition {
    kind: Option<Kind>,
    role: Option<NameRole>,
    name: Option<Regex>,
    not_name: Option<Regex>,
}

impl Pattern {
    /// `raw`, checked: its pattern one well-formed q expression, its
    /// regexes valid, and its conditions on placeholders it has.
    pub(crate) fn compile(raw: RawPattern) -> Result<Self, String> {
        let fail = |why: String| format!("rule `{}`: {why}", raw.id);
        let (tree, names) = expression(&raw.pattern).map_err(|e| fail(format!("pattern: {e}")))?;
        let fix = (raw.fix.as_deref().map(expression).transpose())
            .map_err(|e| fail(format!("fix: {e}")))?;
        let unknown = (fix.iter())
            .flat_map(|(_, used)| used)
            .find(|n| !names.contains(n));
        if let Some(name) = unknown {
            return Err(fail(format!("the fix's `${name}`: the pattern has none")));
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
                role: c.role,
                name: regex(c.name)?,
                not_name: regex(c.not_name)?,
            };
            conditions.insert(name, condition);
        }
        let pattern = Pattern {
            id: raw.id,
            level: raw.level,
            message: raw.message,
            fix: fix.map(|(tree, _)| tree),
            tree,
            inside: raw.inside,
            not_inside: raw.not_inside,
            conditions,
        };
        // A condition holds in the fix on the placeholder it held on, and one
        // on the text alone may hold on any.
        let same = |bound: &Bound| {
            (pattern.conditions.iter())
                .all(|(n, c)| c.on_text_alone() || placeholder(&bound[n]).as_ref() == Some(n))
        };
        let again = (pattern.fix.iter()).any(|f| pattern.matched(f).any(|(_, b)| same(&b)));
        if again {
            return Err(format!(
                "rule `{}`: the pattern matches its own fix",
                pattern.id
            ));
        }
        Ok(pattern)
    }

    /// Each node under `tree` the pattern's tree matches, and what its
    /// placeholders are there, whatever the conditions say.
    fn matched(&self, tree: &SyntaxNode) -> impl Iterator<Item = (SyntaxNode, Bound)> {
        // A placeholder matches anything; else only a node of the pattern's kind.
        let kind = placeholder(&noun(&self.tree))
            .is_none()
            .then(|| noun(&self.tree).kind());
        (tree.descendants())
            // A node in parentheses is read from inside them.
            .filter(move |node| {
                node.kind() != SyntaxKind::Root
                    && noun(node) == *node
                    && kind.is_none_or(|k| node.kind() == k)
            })
            .filter_map(|node| {
                let mut bound = Bound::new();
                matches(&self.tree, &node, &mut bound).then_some((node, bound))
            })
    }

    /// Each match in `source`: the text it covers, and the message with
    /// its placeholders' text.
    pub(crate) fn find(&self, source: &Source) -> Vec<Hit> {
        self.matched(&source.root)
            .filter_map(|(node, bound)| {
                let within = |s: Scope| s.contains(&node);
                if self.inside.is_some_and(|s| !within(s)) || self.not_inside.is_some_and(within) {
                    return None;
                }
                let holds = self
                    .conditions
                    .iter()
                    .all(|(name, c)| bound.get(name.as_str()).is_some_and(|n| c.holds(n, source)));
                holds.then(|| {
                    let message =
                        placeholders().replace_all(&self.message, |c: &regex::Captures| {
                            let found = bound.get(&c[1]).map(|n| text(n, source.text));
                            found.unwrap_or(&c[0]).to_string()
                        });
                    let fix = self.fix.as_ref().and_then(|f| fill(f, &bound, source.text));
                    Hit::new(code_range(&node), message.into_owned()).fixed_by(fix.map(|text| {
                        Fix {
                            range: code_range(&node),
                            text,
                            kind: FixKind::Safe,
                        }
                    }))
                })
            })
            .collect()
    }
}

/// What each placeholder of a pattern is in a match, by name.
type Bound = HashMap<String, SyntaxNode>;

/// The tree of `text`, one well-formed q expression with placeholders, and
/// their names.
fn expression(text: &str) -> Result<(SyntaxNode, Vec<String>), String> {
    let marks = placeholders();
    let parse = q_parser::parse(&marks.replace_all(text, format!("{PREFIX}$1")));
    if let Some(e) = parse.errors.first() {
        return Err(e.message.clone());
    }
    let exprs: Vec<SyntaxNode> = (parse.syntax().children())
        .filter(|c| c.kind() == SyntaxKind::ExprStmt)
        .filter_map(|s| s.first_child())
        .collect();
    let [tree] = exprs.as_slice() else {
        return Err("not one q expression".into());
    };
    // A placeholder joined to other text (`x$X`, `` `$X ``) is no name.
    let standing: Vec<String> = tree.descendants().filter_map(|n| placeholder(&n)).collect();
    let mut names = marks.captures_iter(text).map(|c| c[1].to_string());
    match names.find(|n| !standing.contains(n)) {
        Some(name) => Err(format!("`${name}` must stand alone, as a name would")),
        None => Ok((tree.clone(), standing)),
    }
}

/// The text of `template` with each placeholder as the code in `source`
/// has it, if it reads as `template` does with that in its place and none
/// is a verb: `(+)[x]` applies `+`, but `(+) x` is k's monadic `+`.
fn fill(template: &SyntaxNode, bound: &Bound, source: &str) -> Option<String> {
    if bound
        .values()
        .any(|n| unparen(n).kind() == SyntaxKind::VerbExpr)
    {
        return None;
    }
    let blank = template.text().to_string();
    let origin = template.text_range().start();
    let mut fills: Vec<Fix> = (template.descendants())
        .filter_map(|n| {
            Some(Fix {
                range: code_range(&n) - origin,
                text: text(&parenthesised(&bound[&placeholder(&n)?]), source).to_string(),
                kind: FixKind::Safe,
            })
        })
        .collect();
    fills.reverse(); // back to front
    let filled = apply(&blank, &fills);
    sound(&blank, &filled, &fills).then_some(filled)
}

/// `node` with every pair of parentheses around it.
pub(crate) fn parenthesised(node: &SyntaxNode) -> SyntaxNode {
    (node.ancestors().skip(1))
        .take_while(|a| matches!(a.kind(), SyntaxKind::ParenExpr | SyntaxKind::ExprStmt))
        .filter(|a| a.kind() == SyntaxKind::ParenExpr)
        .last()
        .unwrap_or_else(|| node.clone())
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
    /// Does it read only the text of what it is on, not what that means?
    fn on_text_alone(&self) -> bool {
        self.kind.is_none() && self.role.is_none()
    }

    fn holds(&self, node: &SyntaxNode, source: &Source) -> bool {
        let name = binding(node, source);
        let text = name.map_or_else(|| text(node, source.text), |n| &source.text[n.range]);
        self.name.as_ref().is_none_or(|r| r.is_match(text))
            && !self.not_name.as_ref().is_some_and(|r| r.is_match(text))
            && self.kind.is_none_or(|k| k.holds(node, name, source))
            && (self.role).is_none_or(|r| name.is_some_and(|n| r.holds(n.role)))
    }
}

impl Kind {
    fn holds(self, node: &SyntaxNode, name: Option<&Name>, source: &Source) -> bool {
        match self {
            Kind::Literal => is_literal(node),
            Kind::Lambda => node.kind() == SyntaxKind::Lambda,
            Kind::Builtin => name.is_none() && name_of(node).is_some_and(|t| is_builtin(t.text())),
            Kind::Name => name.is_some(),
            Kind::Global => name.is_some_and(|n| matches!(n.symbol, Symbol::Global(_))),
            Kind::Local => name.is_some_and(|n| matches!(n.symbol, Symbol::Local { .. })),
            Kind::Column => name.is_some_and(|n| n.role == Role::Column),
            Kind::Param => name.is_some_and(|n| {
                source.bindings.implicit(&n.symbol).is_some() || source.params.contains(&n.symbol)
            }),
        }
    }
}

impl NameRole {
    fn holds(self, role: Role) -> bool {
        match self {
            NameRole::Assigned => matches!(role, Role::Declare | Role::Amend | Role::Change { .. }),
            NameRole::Declared => role == Role::Param,
        }
    }
}

/// The name the binder records `node` as: a name, or a symbol naming a global.
fn binding<'a>(node: &SyntaxNode, source: &'a Source) -> Option<&'a Name> {
    matches!(node.kind(), SyntaxKind::IdentExpr | SyntaxKind::LiteralExpr)
        .then(|| source.bindings.name_at(node.text_range().end().into()))?
}

/// Does `node` have the tree of `pattern`, each placeholder `bound` to one
/// expression (the same tree each time it recurs)?
fn matches(pattern: &SyntaxNode, node: &SyntaxNode, bound: &mut Bound) -> bool {
    let (pattern, node) = (noun(pattern), noun(node));
    if let Some(name) = placeholder(&pattern) {
        if let Some(earlier) = bound.get(name.as_str()).cloned() {
            return matches(&earlier, &node, &mut Bound::new());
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
    let inner = unparen(node);
    let target = node.kind() == SyntaxKind::ParenExpr
        && next_significant(node).is_some_and(|e| e.kind() == SyntaxKind::ColonColon);
    if inner.kind() == SyntaxKind::VerbExpr || target {
        node.clone()
    } else {
        inner
    }
}

/// The placeholder `node` is, by name (`X` of `$X`).
fn placeholder(node: &SyntaxNode) -> Option<String> {
    let token = name_of(node)?;
    token.text().strip_prefix(PREFIX).map(String::from)
}

/// `node`'s children with no blanks or comments.
fn significant(node: &SyntaxNode) -> impl Iterator<Item = SyntaxElement> + use<> {
    (node.children_with_tokens()).filter(|e| !e.kind().is_trivia())
}

/// What follows `node` in its parent, past blanks and comments.
pub(crate) fn next_significant(node: &SyntaxNode) -> Option<SyntaxElement> {
    std::iter::successors(
        node.next_sibling_or_token(),
        SyntaxElement::next_sibling_or_token,
    )
    .find(|e| !e.kind().is_trivia())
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
        // Any assignment sets a name, whatever its operator, as does a symbol naming a global...
        (r#"message = "m"
pattern = "$N"
inside = "lambda"
where.N = { kind = "global", role = "assigned" }"#,
            "a:1; f:{[t] .a.b:1; a::2; a+:t; a*:2; a|:0; a,::3; a[0]:4; a[0;1]-:5; (.a.c;t):6 7; (a)::8; t:a; t+:.a.b}",
            &[".a.b", "a", "a", "a", "a", "a", "a", "a", ".a.c", "a"]),
        (r#"message = "m"
pattern = "$N"
inside = "lambda"
where.N = { kind = "global", role = "assigned" }"#,
            "{`a set 1; set[`b;2]; `t insert x; `t upsert x; @[`d;0;:;3]; .[`e;();:;4]; get`f; g `h; `:i set `j; `k`l}",
            &["`a", "`b", "`t", "`t", "`d", "`e"]),
        // ...one a query changes in place included, though not one it reads.
        (r#"message = "m"
pattern = "$N"
where.N = { kind = "global", role = "assigned" }"#,
            "{update a:1 from `t; delete from (`u); delete a from `.n.v; select from `w; exec a from `w; `a xasc`x; 0!`y; @[xkey[`a];`z;0]; cols`w; `a xasc w; update a:1 from w; delete from select from `w}",
            &["`t", "`u", "`.n.v", "`x", "`y", "`z"]),
        // ...but not a query's column, nor a table's, an entry's or an amend's of a value.
        (r#"message = "m"
pattern = "$N"
where.N = { role = "assigned" }"#, "update a:b from t; ([] c:1); ([d:1]); @[e;0;:;1]; f[a:1]", &["a"]),
        (r#"message = "m"
pattern = "$N"
where.N = { role = "assigned", not_name = '^\.a\.' }"#, "{.a.b:1; `.a.c set 2; .d.e:3; `.d.f set 4}", &[".d.e", "`.d.f"]),
        (r#"message = "m"
pattern = "$N"
where.N = { kind = "local", role = "assigned" }"#, "{a:1; a+:a; b::a}", &["a", "a"]),
        // A signature declares its parameters; an implicit one has none.
        (r#"message = "m"
pattern = "$N"
where.N = { role = "declared" }"#, "f:{[t;(u;v);w:`long] t+t*t; t:u; {[t] t}}; {x+y}", &["t", "u", "v", "w", "t"]),
        (r#"message = "m"
pattern = "$N"
where.N = { kind = "param", role = "assigned" }"#, "{[t] t+t; t:1; t+:2; u:3}; {x:1}", &["t", "t", "x"]),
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
            ("message = \"m\"\npattern = \"a; b\"", "rule `r`: pattern: not one q expression"),
            ("message = \"m\"\npattern = \"\"", "rule `r`: pattern: not one q expression"),
            ("message = \"m\"\npattern = \"$X\"\nwhere.Y = { kind = \"local\" }", "`where.Y`: the pattern has no `$Y`"),
            ("message = \"m\"\npattern = \"$X\"\nwhere.X = { name = \"(\" }", "rule `r`: regex parse error"),
            ("message = \"m\"\npattern = \"$X\"\nwhere.X = { kind = \"thing\" }", "unknown variant `thing`"),
            ("message = \"m\"\npattern = \"$X\"\nwhere.X = { role = \"thing\" }", "unknown variant `thing`"),
            ("pattern = \"$X\"", "missing field `message`"),
            ("message = \"m\"\npattern = \"x$X\"", "`$X` must stand alone"),
            ("message = \"m\"\npattern = \"$X\"\nfix = \"$Y\"", "the fix's `$Y`: the pattern has none"),
            ("message = \"m\"\npattern = \"f $X\"\nfix = \"f[$X\"", "rule `r`: fix: "),
            ("message = \"m\"\npattern = \"f $X\"\nfix = \"g; $X\"", "rule `r`: fix: not one q expression"),
            ("message = \"m\"\npattern = \"f $X\"\nfix = \"g f $X\"", "the pattern matches its own fix"),
            ("message = \"m\"\npattern = \"f $X\"\nfix = \"g f $X\"\nwhere.X = { kind = \"local\" }", "the pattern matches its own fix"),
            ("message = \"m\"\npattern = \"f $X\"\nfix = \"g f $X\"\nwhere.X = { role = \"assigned\" }", "the pattern matches its own fix"),
            ("message = \"m\"\npattern = \"f $X\"\nfix = \"f g $X\"\nwhere.X = { not_name = \"^z\" }", "the pattern matches its own fix"),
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
