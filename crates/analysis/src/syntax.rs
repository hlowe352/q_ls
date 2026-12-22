//! CST query helpers shared by the LSP features.

use q_parser::ast::Lambda;
use q_parser::{SyntaxElement, SyntaxKind, SyntaxNode, SyntaxToken, TextRange};

/// All tokens under `node`, in source order (trivia included).
pub fn tokens(node: &SyntaxNode) -> impl Iterator<Item = SyntaxToken> + use<> {
    node.descendants_with_tokens()
        .filter_map(SyntaxElement::into_token)
}

pub use q_parser::first_token;

/// The verbs that compare, each giving booleans.
pub const COMPARISONS: &[&str] = &["=", "<>", "<", ">", "<=", ">=", "~", "in", "within", "like"];

/// Is `node` one of `words` alone: a name or a verb, not `value[d]`?
#[must_use]
pub fn word(node: &SyntaxNode, words: &[&str]) -> bool {
    matches!(node.kind(), SyntaxKind::IdentExpr | SyntaxKind::VerbExpr)
        && first_token(node).is_some_and(|t| words.contains(&t.text()))
}

/// The text `node` covers, less the blanks and comments before it, which
/// rowan gives the node.
#[must_use]
pub fn code_range(node: &SyntaxNode) -> TextRange {
    let range = node.text_range();
    let start = first_token(node).map_or(range.start(), |t| t.text_range().start());
    TextRange::new(start, range.end())
}

/// Is `node` in qSQL row context, where a bare name reads the table's
/// column if it has one? True under a query's columns, groups, order or
/// `where` ([`is_query_clause`](q_parser::execution::is_query_clause)), at any
/// depth up to its lambda: q builds a parse tree from all of it, a query
/// nested there included (`where c in exec c from a` reads `a` like a
/// column). A query's own `from` and the count of `select[n]` are ordinary
/// code, and a lambda is compiled on its own, so in
/// `` select {a+x} each b from t `` its `a` is a global, not the column.
#[must_use]
pub fn in_row_context(node: &SyntaxNode) -> bool {
    node.ancestors()
        .take_while(|n| n.kind() != SyntaxKind::Lambda)
        .any(|n| q_parser::execution::is_query_clause(n.kind()))
}

/// The innermost lambda around the token starting at `offset` under
/// `root`.
pub fn lambda_at(root: &SyntaxNode, offset: u32) -> Option<Lambda> {
    let token = root.token_at_offset(offset.into()).right_biased()?;
    token.parent_ancestors().find_map(Lambda::cast)
}
