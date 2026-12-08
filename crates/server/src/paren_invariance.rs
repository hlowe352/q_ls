//! Parentheses around a name or a noun change nothing in q (`(a):1` is
//! `a:1`, `(set)[`t;1]` is `set[`t;1]`), so wrapping one must not change
//! what the binder or document symbols make of a statement. Only those are
//! wrapped ([`wrappable`]): parentheses make a verb a noun (`(+) x` is
//! flip), and change an item of vector notation and a view (`(a)::1`
//! assigns under `\d`). Checked by wrapping, one at a time, each
//! expression of every fixture statement and of [`CASES`].

use std::fmt::Write as _;

use q_parser::{SyntaxKind as K, SyntaxNode};
use tower_lsp_server::ls_types::DocumentSymbol;

use crate::binder::Symbol;
use crate::document::Document;

/// Forms the fixtures lack, each with an expression that parentheses must
/// see through.
const CASES: &[&str] = &[
    "(a;b):1 2",
    "((a;b);c):(1 2;3)",
    "(p[0];q):(10;3)",
    "x[0]:1",
    "`t set 1",
    "set[`t;([k:1] v:2)]",
    "`t upsert ([]c:1 2)",
    "d:([a:1;b:2]); d.a",
    "k:1!t; k.a",
    "k:select a by b from t; k.a",
    "t:([k:1 2] c:3 4); t.c",
    "f:g:{x+y}",
    "f:{[a] b:a; c::b}",
    "system \"d .ns\"\nu:1",
    "f:{select a by b from x}",
    "`a`:x/y set 1",
    "{[`a`b] x}",
    "\\d .ns\na::1",
];

/// Can `node` be wrapped in parentheses without changing q's reading of
/// it? Every expression, except a verb (`-x` is an error, `(-)x` applies
/// minus), a control word (`if[…]`), and an item of vector notation (`(1) 2`
/// applies `1`), and a view or its name.
fn wrappable(node: &SyntaxNode) -> bool {
    let view = |n: &SyntaxNode| q_parser::ast::Assign::cast(n.clone()).is_some_and(|a| a.is_view());
    if view(node)
        || node
            .parent()
            .is_some_and(|p| view(&p) && p.first_child().as_ref() == Some(node))
    {
        return false;
    }
    let control = || {
        q_parser::ast::Call::cast(node.clone())
            .and_then(|c| c.control_word())
            .is_some_and(|w| w.text() != "$")
    };
    match node.kind() {
        K::LiteralExpr | K::FileSymbolExpr => {
            node.parent().is_none_or(|p| p.kind() != K::VectorExpr)
        }
        K::IdentExpr
        | K::Namespace
        | K::VectorExpr
        | K::BinExpr
        | K::IndexExpr
        | K::ApplyExpr
        | K::ListExpr
        | K::DictExpr
        | K::TableExpr
        | K::Lambda
        | K::SelectExpr
        | K::ExecExpr
        | K::UpdateExpr
        | K::DeleteExpr
        | K::ParenExpr => !control(),
        _ => false,
    }
}

/// What the binder and document symbols make of `src`, without positions:
/// each name's role, symbol (a local by name and which lambda) and
/// dot-signal mark, then each symbol's name and kind.
fn meaning(src: &str) -> String {
    let doc = Document::new(src.to_string(), 0);
    let bindings = doc.bindings();
    let (mut out, mut lambdas) = (String::new(), Vec::new());
    for name in bindings.names() {
        let symbol = match &name.symbol {
            Symbol::Global(q) => q.to_string(),
            // A lambda is named by its offset, which wrapping moves: number
            // lambdas in order of first appearance instead.
            Symbol::Local { lambda, name } => {
                let n = lambdas.iter().position(|l| l == lambda).unwrap_or_else(|| {
                    lambdas.push(*lambda);
                    lambdas.len() - 1
                });
                format!("{name}@{n}")
            }
        };
        let dot = bindings.dot_signals(name.range.start().into());
        let _ = writeln!(out, "{:?} {symbol} {dot}", name.role);
    }
    tree(&mut out, &crate::symbols::document_symbols(&doc));
    out
}

/// `syms` as nested `name kind [children]`.
fn tree(out: &mut String, syms: &[DocumentSymbol]) {
    for s in syms {
        let _ = writeln!(out, "{} {:?} [", s.name, s.kind);
        tree(out, s.children.as_deref().unwrap_or_default());
        out.push_str("]\n");
    }
}

/// Each variant of `src` with one wrappable expression parenthesised.
fn variants(src: &str) -> Vec<String> {
    let root = q_parser::parse(src).syntax();
    root.descendants()
        .filter(wrappable)
        .filter_map(|n| {
            let start: usize = q_parser::first_token(&n)?.text_range().start().into();
            let end: usize = n.text_range().end().into();
            Some(format!(
                "{}({}){}",
                &src[..start],
                &src[start..end],
                &src[end..]
            ))
        })
        .collect()
}

/// The longest fixture statement checked, in bytes: each variant rebinds
/// its statement, so cost grows with the square of its length. A long
/// lambda is still covered through the statements of its body.
const MAX_LEN: usize = 120;

/// Every distinct statement of the fixtures, top-level or in a lambda body,
/// up to [`MAX_LEN`] bytes, that parses cleanly alone.
fn fixture_statements() -> Vec<String> {
    let mut out = std::collections::BTreeSet::new();
    for dir in ["real_q", "corpus"] {
        for (_, text) in q_test_support::fixtures(dir) {
            let root = q_parser::parse(&text).syntax();
            let statements = root.descendants().filter(|n| {
                n.kind() == K::ExprStmt
                    && n.parent()
                        .is_some_and(|p| matches!(p.kind(), K::Root | K::Lambda))
            });
            for stmt in statements {
                let first = q_parser::first_token(&stmt).map(|t| t.text_range());
                let start: usize = first.unwrap_or(stmt.text_range()).start().into();
                let src = &text[start..usize::from(stmt.text_range().end())];
                if src.len() <= MAX_LEN && q_parser::parse(src).errors.is_empty() {
                    out.insert(src.to_string());
                }
            }
        }
    }
    out.into_iter().collect()
}

#[test]
fn parentheses_are_transparent() {
    let (mut failures, mut checked) = (Vec::new(), 0);
    let sources = CASES
        .iter()
        .map(ToString::to_string)
        .chain(fixture_statements());
    for src in sources {
        let want = meaning(&src);
        for variant in variants(&src) {
            // A wrap q reads differently would parse differently: none may.
            assert!(
                q_parser::parse(&variant).errors.is_empty(),
                "{variant:?} doesn't parse"
            );
            checked += 1;
            failures.extend((meaning(&variant) != want).then_some(variant));
        }
    }
    assert!(
        checked > 40_000,
        "only {checked} variants: fixtures or `wrappable` shrank"
    );
    let shown: Vec<&String> = failures.iter().take(20).collect();
    assert!(
        failures.is_empty(),
        "{} variants differ, e.g.:\n{shown:#?}",
        failures.len()
    );
}
