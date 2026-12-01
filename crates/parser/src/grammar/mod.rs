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
            SyntaxKind::DeleteExpr => qsql::deleted_columns(&node, errors),
            SyntaxKind::BinExpr => errors.extend(expressions::reserved_assignment(&node)),
            SyntaxKind::Lambda => errors.extend(expressions::param_slot_errors(&node)),
            SyntaxKind::DictExpr | SyntaxKind::TableExpr => entry_names(&node, errors),
            _ => {}
        }
    }
}

/// Each entry of a dictionary or table literal, its keys and columns, must
/// be [named by a name](misnamed_entry).
fn entry_names(node: &SyntaxNode, errors: &mut Vec<ParseError>) {
    use crate::ast::{Dict, Table};
    let entries = match Table::cast(node.clone()) {
        Some(table) => table.keys().into_iter().chain(table.columns()).collect(),
        None => Dict::cast(node.clone()).map_or_default(|d| d.entries()),
    };
    for entry in entries.into_iter().flatten() {
        errors.extend(misnamed_entry(&entry, "an entry"));
    }
}

/// q names a qSQL column, or a dictionary or table literal's entry, with
/// `name:value`, the name written as a name (`a`, `.a`, `(a)`). It rejects
/// anything else (`'parse`): a pattern (`(a;b):b`), an item (`a[0]:b`), a
/// check (`` (a:`j):b ``), a literal (`` (`a):b ``; `` `a:b `` is one
/// symbol, no name), or `::`. `kind` ("a column") names the entry in the
/// error, which covers its name. A compound `a+:b` isn't checked, and
/// `a b:c` is `a` applied to `b:c`.
fn misnamed_entry(entry: &SyntaxNode, kind: &str) -> Option<ParseError> {
    let assign =
        crate::ast::Assign::cast(entry.clone()).filter(|a| a.op() != SyntaxKind::CompoundAssign)?;
    let name = assign.target()?;
    let message = if assign.op() == SyntaxKind::ColonColon {
        format!("{kind} is named with `:`, not `::`")
    } else if matches!(name.kind(), SyntaxKind::IdentExpr | SyntaxKind::Namespace) {
        return None;
    } else {
        format!("{kind}'s name must be a name")
    };
    let start: usize = crate::first_token(&name)
        .map_or_else(|| name.text_range().start(), |t| t.text_range().start())
        .into();
    Some(ParseError {
        message,
        offset: start,
        len: usize::from(name.text_range().end()) - start,
    })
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
