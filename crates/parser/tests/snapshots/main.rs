//! Parser tables, one module per area: each table of inputs and what the
//! parser must make of them sits beside the test that reads it. `trees`
//! pins exact trees and node kinds; the others hold the error tables (with
//! the text each error spans) and the inputs that must parse cleanly.

#[path = "../common/mod.rs"]
mod common;
mod expressions;
mod lambdas;
mod literals;
mod qsql;
mod recovery;
mod statements;
mod trees;

use q_parser::{SyntaxNode, parse};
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
pub(crate) fn tree(src: &str) -> String {
    let p = parse(src);
    assert!(p.errors.is_empty(), "errors for {src:?}: {:?}", p.errors);
    dump(&p.syntax())
}

/// Each input of `table` has exactly one error, spanning its listed text.
fn one_error_each(table: &[(&str, &str)]) {
    for (src, item) in table {
        let p = parse(src);
        let spans: Vec<_> = p
            .errors
            .iter()
            .map(|e| &src[e.offset..e.offset + e.len])
            .collect();
        assert_eq!(spans, [*item], "{src:?}: {:?}", p.errors);
    }
}

/// Each input parses without an error.
fn clean(inputs: &[&str]) {
    for src in inputs {
        let errors = parse(src).errors;
        assert!(errors.is_empty(), "{src:?}: {errors:?}");
    }
}

/// q's verdict on every multi-line source in the tables.
#[test]
fn script_oracle() {
    let one_error = [
        expressions::PREFIX_VERBS,
        literals::SIGNED_WORDS,
        literals::BAD_VECTORS,
        qsql::NESTED_QUERIES,
        lambdas::TOO_MANY_PARAMS,
        qsql::DELETE_COLUMNS,
        qsql::CUT_SHORT,
        expressions::ENTRY_NAMES,
        qsql::DUPLICATE_NAMES,
        lambdas::PARAM_SLOTS,
        expressions::RETURNS,
        expressions::UNASSIGNABLE,
        expressions::READ_ONLY,
        qsql::COLUMN_TARGETS,
        expressions::COLON_OPERANDS,
        expressions::BUILTIN_ASSIGNS,
        trees::SNAPSHOTS,
    ];
    let sources = one_error
        .into_iter()
        .flatten()
        .map(|c| c.0)
        .chain(recovery::RECOVERY.iter().map(|c| c.0))
        .chain(statements::UNCLOSED_BY_COLUMN0.iter().map(|c| c.0))
        .chain(trees::SHAPES.iter().map(|c| c.0))
        .chain(statements::STATEMENT_COUNTS.iter().map(|c| c.0))
        .chain(statements::COMMENTS.iter().map(|c| c.0))
        .chain(literals::INVALID_LITERALS.iter().copied())
        .chain(statements::COMMANDS_IN_BRACKETS.iter().copied())
        .chain(statements::COMMANDS.iter().copied());
    common::script_oracle(sources, &[]);
}
