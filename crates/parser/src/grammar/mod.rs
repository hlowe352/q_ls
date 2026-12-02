pub mod expressions;
pub mod keywords;
pub mod qsql;
mod vectors;

pub use vectors::joins_to_vector;

use crate::parser::{ParseError, Parser};
use crate::syntax_kind::{SyntaxKind, SyntaxNode};

/// Checks that need the built tree, in one walk: qSQL column and group
/// names, assignments to reserved names, and lambda parameter slots.
pub fn validate(root: &SyntaxNode, errors: &mut Vec<ParseError>) {
    for node in root.descendants() {
        match node.kind() {
            // q rejects a bad column name before it compares names.
            SyntaxKind::SelectExpr => {
                if qsql::column_targets(&node, errors) {
                    qsql::name_clash(&node, errors);
                }
            }
            SyntaxKind::ExecExpr | SyntaxKind::UpdateExpr => {
                qsql::column_targets(&node, errors);
            }
            SyntaxKind::BinExpr => errors.extend(expressions::reserved_assignment(&node)),
            SyntaxKind::Lambda => errors.extend(expressions::param_slot_errors(&node)),
            _ => {}
        }
    }
}

/// Parse the top-level file: a sequence of statements.
pub fn root(p: &mut Parser) {
    while !p.at_end() {
        statement(p);
        p.eat_trivia();
    }
}

/// Parse a single statement.
pub fn statement(p: &mut Parser) {
    // Skip semicolon separators (newlines are trivia).
    while p.eat(SyntaxKind::Semi) {}
    let single = match p.current() {
        None => return,
        Some(SyntaxKind::DslLine) => Some(SyntaxKind::DslStmt),
        Some(SyntaxKind::SystemCmd | SyntaxKind::Exit) => Some(SyntaxKind::SystemCmdStmt),
        Some(_) => None,
    };
    let m = p.start();
    if let Some(kind) = single {
        p.bump();
        m.complete(p, kind);
    } else {
        expressions::expr(p);
        m.complete(p, SyntaxKind::ExprStmt);
    }
}
