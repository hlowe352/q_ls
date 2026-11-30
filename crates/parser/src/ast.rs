//! Typed views over the CST. Each view names one q construct and each
//! accessor answers one question about it, so rules combine them instead of
//! decoding node shapes. A view never panics: error recovery can leave any
//! part missing, so parts are `Option`s.

use crate::{SyntaxElement, SyntaxKind as K, SyntaxNode, SyntaxToken};

/// The expression inside `ExprStmt` and parenthesis wrappers: `((1))` is `1`.
#[must_use]
pub fn unparen(node: &SyntaxNode) -> SyntaxNode {
    let mut n = node.clone();
    while matches!(n.kind(), K::ExprStmt | K::ParenExpr) {
        let Some(inner) = n.first_child() else { break };
        n = inner;
    }
    n
}

/// The entries of `[a;b]` or `(a;b)`, each without its `ExprStmt`; `None`
/// where one is empty (`f[1;;2]`, `(1;)`). `f[]` has one empty entry. A
/// table's keys (`[k:1]` of `([k:1] v:2)`) are not one of its columns.
#[must_use]
pub fn slots(node: &SyntaxNode) -> Vec<Option<SyntaxNode>> {
    let (mut out, mut entry) = (Vec::new(), None);
    for e in node.children_with_tokens() {
        match e {
            SyntaxElement::Token(t) if t.kind() == K::Semi => out.push(entry.take()),
            SyntaxElement::Node(n) if n.kind() == K::TableKeys => {}
            SyntaxElement::Node(n) if n.kind() == K::ExprStmt => entry = n.first_child(),
            SyntaxElement::Node(n) => entry = Some(n),
            SyntaxElement::Token(_) => {}
        }
    }
    out.push(entry);
    out
}

/// The value of a table or dictionary entry, unparenthesised: `b` of
/// `a:(b)`, else the entry itself (`([] a; b)` names its columns after the variables).
#[must_use]
pub fn entry_value(entry: &SyntaxNode) -> SyntaxNode {
    let entry = unparen(entry);
    Assign::cast(entry.clone())
        .filter(|a| a.op() == K::Colon)
        .and_then(|a| a.value())
        .map_or(entry, |v| unparen(&v))
}

/// The names a target assigns: a name's or an item's (`x[i]`) first token,
/// or each of a pattern's entries' names.
fn names(target: &SyntaxNode) -> Vec<SyntaxToken> {
    let target = unparen(target);
    if target.kind() == K::ListExpr {
        return slots(&target).iter().flatten().flat_map(names).collect();
    }
    crate::first_token(&target)
        .filter(|t| matches!(t.kind(), K::Ident | K::DottedIdent))
        .into_iter()
        .collect()
}

/// The [`slots`] of `node`'s `[…]`, empty without one.
fn arg_list(node: &SyntaxNode) -> Vec<Option<SyntaxNode>> {
    let list = node.children().find(|c| c.kind() == K::ArgList);
    list.map_or_else(Vec::new, |l| slots(&l))
}

macro_rules! views {
    ($($(#[$doc:meta])* $name:ident: $($kind:ident)|+;)*) => {$(
        $(#[$doc])*
        #[derive(Clone, Debug)]
        pub struct $name(SyntaxNode);

        impl $name {
            #[must_use]
            pub fn cast(node: SyntaxNode) -> Option<Self> {
                matches!(node.kind(), $(K::$kind)|+).then_some(Self(node))
            }

            #[must_use]
            pub fn syntax(&self) -> &SyntaxNode {
                &self.0
            }
        }
    )*};
}

views! {
    /// `left verb right`: `a+b`, `` `t set x ``, `a f/ b`, and assignments.
    Binary: BinExpr;
    /// `f[a;b]`: a function call, or indexing.
    Call: IndexExpr;
    /// `{[a;b] …}` or `{x+y}`.
    Lambda: Lambda;
    /// A literal: `1`, `2020.01.02`, `"x"`, `` `a`b ``, `` `:f ``.
    Literal: LiteralExpr | FileSymbolExpr;
    /// `([a:1;b:2])`.
    Dict: DictExpr;
    /// `([] a:1 2)` or keyed, `([k:1 2] v:3 4)`.
    Table: TableExpr;
}

impl Binary {
    /// The `i`th part: left, verb, right.
    fn part(&self, i: usize) -> Option<SyntaxElement> {
        self.0
            .children_with_tokens()
            .filter(|e| !e.kind().is_trivia())
            .nth(i)
    }

    #[must_use]
    pub fn left(&self) -> Option<SyntaxNode> {
        self.part(0)?.into_node()
    }

    /// The verb: a token (`+`, `!`, `:`, `+:`, the name `set`), or a node
    /// for a derived verb (`f/` in `a f/ b`).
    #[must_use]
    pub fn verb(&self) -> Option<SyntaxElement> {
        self.part(1)
    }

    #[must_use]
    pub fn right(&self) -> Option<SyntaxNode> {
        self.part(2)?.into_node()
    }
}

/// `target:value`, `target::value` or `target op: value`.
#[derive(Clone, Debug)]
pub struct Assign(Binary, K);

impl Assign {
    #[must_use]
    pub fn cast(node: SyntaxNode) -> Option<Self> {
        let bin = Binary::cast(node)?;
        let op = bin.verb()?.kind();
        matches!(op, K::Colon | K::ColonColon | K::CompoundAssign).then_some(Self(bin, op))
    }

    #[must_use]
    pub fn syntax(&self) -> &SyntaxNode {
        self.0.syntax()
    }

    /// A name, an item (`x[i]`) or a pattern (`(a;b)`); see [`Assign::targets`].
    #[must_use]
    pub fn target(&self) -> Option<SyntaxNode> {
        self.0.left()
    }

    /// `Colon`, `ColonColon` or `CompoundAssign`.
    #[must_use]
    pub fn op(&self) -> K {
        self.1
    }

    #[must_use]
    pub fn value(&self) -> Option<SyntaxNode> {
        self.0.right()
    }

    /// The names it assigns: its target's (`x` of `x:1` or `x[i]:1`), or
    /// each of a pattern's, through parentheses and nesting
    /// (`((a;b);c):(1 2;3)` assigns `a`, `b` and `c`).
    #[must_use]
    pub fn targets(&self) -> Vec<SyntaxToken> {
        self.target().map_or_else(Vec::new, |t| names(&t))
    }

    /// Is the target a pattern, `(a;b):…`, assigning each name an item?
    #[must_use]
    pub fn is_pattern(&self) -> bool {
        self.target()
            .is_some_and(|t| matches!(t.kind(), K::ListExpr | K::ParenExpr))
    }

    /// Does it give its target a whole new value: `:` or `::` to a name,
    /// not to an item (`x[i]:v`), a pattern, or with an operator (`x+:1`)?
    #[must_use]
    pub fn replaces(&self) -> bool {
        self.op() != K::CompoundAssign
            && !self.is_pattern()
            && self.target().is_some_and(|t| t.kind() != K::IndexExpr)
    }

    /// Is it a table's column or a dictionary's entry, `([k:1] v:2)`,
    /// `([a:1])`, rather than an assignment? Its name is not a variable.
    #[must_use]
    pub fn is_entry(&self) -> bool {
        if self.1 != K::Colon {
            return false;
        }
        // Up through wrappers, as `entry_value` reads down: `([(a:1)])`.
        let owner = self
            .syntax()
            .ancestors()
            .skip(1)
            .find(|a| !matches!(a.kind(), K::ExprStmt | K::ParenExpr));
        owner.is_some_and(|o| match o.kind() {
            K::TableExpr => true,
            K::ArgList => o
                .parent()
                .is_some_and(|p| matches!(p.kind(), K::TableKeys | K::DictExpr)),
            _ => false,
        })
    }
}

impl Call {
    /// What is called, without parentheses: `f` of `(f)[1]`.
    #[must_use]
    pub fn callee(&self) -> Option<SyntaxNode> {
        self.0.first_child().map(|c| unparen(&c))
    }

    /// The call `node` is an argument of, and its index: `(f[a;b], 1)` for
    /// `b`.
    #[must_use]
    pub fn of_arg(node: &SyntaxNode) -> Option<(Self, usize)> {
        let list = node
            .parent()
            .filter(|s| s.kind() == K::ExprStmt)?
            .parent()?;
        let call = Self::cast(list.parent()?).filter(|_| list.kind() == K::ArgList)?;
        let i = call.args().iter().position(|a| a.as_ref() == Some(node))?;
        Some((call, i))
    }

    /// The arguments ([`slots`]); empty with no argument list.
    #[must_use]
    pub fn args(&self) -> Vec<Option<SyntaxNode>> {
        arg_list(&self.0)
    }
}

impl Lambda {
    /// The names of its signature, or `None` without one (`{x+y}`).
    #[must_use]
    pub fn params(&self) -> Option<Vec<SyntaxToken>> {
        let list = self.0.children().find(|c| c.kind() == K::ParamList)?;
        Some(
            list.children_with_tokens()
                .filter_map(SyntaxElement::into_token)
                .filter(|t| t.kind() == K::Ident)
                .collect(),
        )
    }
}

impl Literal {
    #[must_use]
    pub fn token(&self) -> Option<SyntaxToken> {
        crate::first_token(&self.0)
    }

    /// The value of an integer literal: `2`, `-1`, `1j`.
    #[must_use]
    pub fn integer(&self) -> Option<i64> {
        let token = self.token().filter(|t| t.kind() == K::Integer)?;
        token.text().trim_end_matches(['h', 'i', 'j']).parse().ok()
    }
}

impl Dict {
    /// Its entries (`a:1`), `None` where one is empty.
    #[must_use]
    pub fn entries(&self) -> Vec<Option<SyntaxNode>> {
        arg_list(&self.0)
    }
}

impl Table {
    #[must_use]
    pub fn is_keyed(&self) -> bool {
        self.0.children().any(|c| c.kind() == K::TableKeys)
    }

    /// Its value columns ([`slots`]), after any keys.
    #[must_use]
    pub fn columns(&self) -> Vec<Option<SyntaxNode>> {
        slots(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The first node in `src` that `cast` accepts.
    fn first<T>(src: &str, cast: fn(SyntaxNode) -> Option<T>) -> T {
        crate::parse(src)
            .syntax()
            .descendants()
            .find_map(cast)
            .unwrap_or_else(|| panic!("no such node in {src:?}"))
    }

    fn text(node: Option<SyntaxNode>) -> String {
        node.map_or_else(|| "-".into(), |n| n.text().to_string().trim().into())
    }

    /// `(list, its slots)`: `-` marks an empty one.
    #[rustfmt::skip]
    const SLOTS: &[(&str, &[&str])] = &[
        ("f[1;;2]", &["1", "-", "2"]),
        ("f[]", &["-"]),
        ("f[;]", &["-", "-"]),
        ("(1;)", &["1", "-"]),
        ("(;1)", &["-", "1"]),
        ("([a:1;b:2])", &["a:1", "b:2"]),
    ];

    #[test]
    fn slots_of_lists() {
        for &(src, want) in SLOTS {
            let list = crate::parse(src)
                .syntax()
                .descendants()
                .find(|n| matches!(n.kind(), K::ArgList | K::ListExpr))
                .expect(src);
            let got: Vec<String> = slots(&list).into_iter().map(text).collect();
            assert_eq!(got, want, "{src}");
        }
    }

    #[test]
    fn unparen_and_entry_values() {
        let paren = first("x:((1))", Assign::cast).value().expect("value");
        assert_eq!(unparen(&paren).text(), "1");
        let dict = first("([a:(1 2);b])", Dict::cast);
        let values: Vec<String> = dict
            .entries()
            .iter()
            .flatten()
            .map(|e| entry_value(e).text().to_string())
            .collect();
        assert_eq!(values, ["1 2", "b"]);
    }

    /// `(source, left, verb, right)` of its first `BinExpr`.
    #[rustfmt::skip]
    const BINARY: &[(&str, &str, &str, &str)] = &[
        ("a mod b", "a", "mod", "b"),
        ("1!t", "1", "!", "t"),
        ("a +/ b", "a", "+/", "b"),                         // derived verb
        ("`t set x", "`t", "set", "x"),
    ];

    #[test]
    fn binary_parts() {
        for &(src, left, verb, right) in BINARY {
            let b = first(src, Binary::cast);
            let verb_text = b
                .verb()
                .map_or("-".into(), |v| v.to_string().trim().to_string());
            assert_eq!(
                (text(b.left()), verb_text.as_str(), text(b.right())),
                (left.into(), verb, right.into()),
                "{src}"
            );
        }
    }

    /// `(source, op, value, replaces, is_entry)` of its first assignment.
    #[rustfmt::skip]
    const ASSIGN: &[(&str, K, &str, bool, bool)] = &[
        ("x:1", K::Colon, "1", true, false),
        ("f::1", K::ColonColon, "1", true, false),
        ("x+:1", K::CompoundAssign, "1", false, false),
        ("x[1]:2", K::Colon, "2", false, false),
        ("(a;b):1 2", K::Colon, "1 2", false, false),
        ("([a:1])", K::Colon, "1", true, true),
        ("([k:1] v:2)", K::Colon, "1", true, true),
        ("([]c:1)", K::Colon, "1", true, true),
        ("f[a:1]", K::Colon, "1", true, false),
        ("([(a:1);b:2])", K::Colon, "1", true, true),
        ("([] (c:1))", K::Colon, "1", true, true),
        ("([] f (c:1))", K::Colon, "1", true, false),
    ];

    #[test]
    fn assignments() {
        for &(src, op, value, replaces, entry) in ASSIGN {
            let a = first(src, Assign::cast);
            assert_eq!(
                (a.op(), text(a.value()), a.replaces(), a.is_entry()),
                (op, value.into(), replaces, entry),
                "{src}"
            );
        }
        assert!(Assign::cast(first("a+b", Binary::cast).syntax().clone()).is_none());
        let targets = |src| {
            first(src, Assign::cast)
                .targets()
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
        };
        assert_eq!(targets("x:1"), ["x"]);
        assert_eq!(targets("x[1]:2"), ["x"]);
        assert_eq!(targets("(a;b):1 2"), ["a", "b"]);
        assert_eq!(targets("(a;;b):1 2 3"), ["a", "b"]);
        assert_eq!(targets(".ns.f:1"), [".ns.f"]);
        assert_eq!(targets("((a);b):1 2"), ["a", "b"]);
        assert_eq!(targets("((a;b);c):(1 2;3)"), ["a", "b", "c"]);
        assert_eq!(targets("(a[0];b):1 2"), ["a", "b"]);
    }

    #[test]
    fn calls_lambdas_literals_tables() {
        let call = first("(f)[1;2]", Call::cast);
        assert_eq!(text(call.callee()), "f");
        assert_eq!(call.args().len(), 2);
        let names = |src| {
            first(src, Lambda::cast)
                .params()
                .map(|p| p.iter().map(ToString::to_string).collect::<Vec<_>>())
        };
        assert_eq!(names("{[a;b] a}"), Some(vec!["a".into(), "b".into()]));
        assert_eq!(names("{[] 1}"), Some(vec![]));
        assert_eq!(names("{x}"), None);
        let int = |src| first(src, Literal::cast).integer();
        assert_eq!(
            (int("-2"), int("1j"), int("1.5"), int("`a")),
            (Some(-2), Some(1), None, None)
        );
        assert_eq!(first("([a:1;])", Dict::cast).entries().len(), 2);
        let columns = |src| {
            first(src, Table::cast)
                .columns()
                .into_iter()
                .map(text)
                .collect::<Vec<_>>()
        };
        assert_eq!(columns("([] a:1; b)"), ["a:1", "b"]);
        assert_eq!(columns("([k:1] v:2)"), ["v:2"]);
        assert_eq!(columns("([k:1] ;)"), ["-", "-"]);
        assert!(first("([k:1] v:2)", Table::cast).is_keyed());
        assert!(!first("([] v:2)", Table::cast).is_keyed());
        let b = first("f[a;b]", |n| {
            (n.kind() == K::IdentExpr && n.text() == "b").then_some(n)
        });
        let (call, i) = Call::of_arg(&b).expect("b is an argument");
        assert_eq!((text(call.callee()), i), ("f".into(), 1));
        assert!(
            Call::of_arg(&first("f[a] b", |n| (n.kind() == K::IdentExpr
                && n.text().to_string().trim() == "b")
                .then_some(n)))
            .is_none()
        );
    }
}
