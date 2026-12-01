//! CST query helpers shared by the LSP features.

use q_parser::{SyntaxElement, SyntaxKind, SyntaxNode, SyntaxToken};

/// All tokens under `node`, in source order (trivia included).
pub fn tokens(node: &SyntaxNode) -> impl Iterator<Item = SyntaxToken> + use<> {
    node.descendants_with_tokens()
        .filter_map(SyntaxElement::into_token)
}

pub use q_parser::first_token;

fn is_qsql_stmt(kind: SyntaxKind) -> bool {
    matches!(
        kind,
        SyntaxKind::SelectExpr
            | SyntaxKind::UpdateExpr
            | SyntaxKind::ExecExpr
            | SyntaxKind::DeleteExpr
    )
}

/// Is `node` in qSQL row context, where bare names are column names? True
/// when the nearest enclosing qSQL statement, `FromClause` or lambda is the
/// statement: `from f[x]` is ordinary code, a query nested inside that
/// `from` has its own columns, and a lambda is compiled on its own, so in
/// `` select {a+x} each b from t `` its `a` is a global, not the column.
pub fn in_row_context(node: &SyntaxNode) -> bool {
    node.ancestors()
        .find(|n| {
            matches!(n.kind(), SyntaxKind::FromClause | SyntaxKind::Lambda)
                || is_qsql_stmt(n.kind())
        })
        .is_some_and(|n| is_qsql_stmt(n.kind()))
}
