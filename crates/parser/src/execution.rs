//! When q runs and compiles the parts of a tree: in what order, whether at
//! all, and which lines a view's body holds.

use crate::ast::{Assign, Call};
use crate::{SyntaxElement, SyntaxKind as K, SyntaxNode, SyntaxToken};

/// Whether q runs a node when it runs the statement holding it: always, or
/// only on a path it may not take ([`runs`]).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Runs {
    Always,
    Maybe,
}

/// Whether q runs `node` when it runs the statement holding it: always, or
/// maybe, on a path q may skip: in a lambda (run when called), past the
/// first argument of a [control word](Call::control_word) (`if[0b;x]`), or
/// in a view's body, a q line that starts with `name::` (`a::x` runs `x`
/// when `a` is read).
#[must_use]
pub fn runs(node: &SyntaxNode) -> Runs {
    let maybe = node.ancestors().any(|n| {
        n.kind() == K::Lambda
            || Call::of_arg(&n).is_some_and(|(call, i)| i > 0 && call.control_word().is_some())
            || (is_line_statement(&n) && in_view_line(&n))
    });
    if maybe { Runs::Maybe } else { Runs::Always }
}

/// Is `kind` a part of a qSQL query that q builds a parse tree from rather
/// than compiling it: its columns, groups, order or `where`
/// (`select[n;>c] a by b from t where d`; not its `from` or `n`)?
#[must_use]
pub fn is_query_clause(kind: K) -> bool {
    matches!(
        kind,
        K::ColumnList | K::ByClause | K::OrderClause | K::WhereClause
    )
}

/// `node`'s children in the order q runs them. The statements of a script,
/// a lambda or a block (`[a:1;a]`), the arguments of a
/// [control word](Call::control_word) and the conditions or columns of a
/// query run left to right; a query runs its count (`n` of `select[n;>c]`),
/// `from`, `where`, the order `>c`, `by`, then its columns; the parts of
/// anything else run right to left (`f[a;b]` and `(a;b)` run `b` first).
#[must_use]
pub fn run_order(node: &SyntaxNode) -> Vec<SyntaxNode> {
    if node.kind() == K::SelectExpr {
        return query_order(node);
    }
    let mut children: Vec<SyntaxNode> = node.children().collect();
    if !runs_forward(node) && !is_query_clause(node.kind()) {
        children.reverse();
    }
    children
}

/// The parts of a query, as [`run_order`] gives them.
fn query_order(query: &SyntaxNode) -> Vec<SyntaxNode> {
    let (limit, mut parts): (Vec<_>, Vec<_>) =
        (query.children()).partition(|c| c.kind() == K::LimitClause);
    parts.extend(limit.iter().flat_map(SyntaxNode::children));
    parts.sort_by_key(|part| match part.kind() {
        K::FromClause => 1,
        K::WhereClause => 2,
        K::OrderClause => 3,
        K::ByClause => 4,
        K::ColumnList => 5,
        _ => 0,
    });
    parts
}

/// Does q run `node`'s children left to right: the statements of a script,
/// a lambda or a block (`[a:1;a]`), and the arguments of a
/// [control word](Call::control_word)?
fn runs_forward(node: &SyntaxNode) -> bool {
    matches!(node.kind(), K::Root | K::KLine | K::Lambda | K::PrognExpr)
        || (node.kind() == K::ArgList
            && node
                .parent()
                .and_then(Call::cast)
                .is_some_and(|c| c.control_word().is_some()))
}

/// The nodes under `node` that q compiles as code, in the order it compiles
/// them: the statements of a script, a lambda or a block (`[a:1;a]`), and
/// the arguments of a [control word](Call::control_word), left to right;
/// the parts of anything else right to left, as q runs them (`a+a:1`
/// assigns `a` before it reads it, and `f[a;b]` and `(a;b)` read `b`
/// first). A [query clause](is_query_clause) is left out (q builds a parse
/// tree from it), but not a lambda in one, which q
/// compiles; nor is a lambda q can't close, which it never compiles.
pub fn compile_order(node: &SyntaxNode) -> impl Iterator<Item = SyntaxNode> + use<> {
    // Each node with whether it is part of a query's parse tree.
    let mut work = vec![(node.clone(), false)];
    std::iter::from_fn(move || {
        loop {
            let (node, quoted) = work.pop()?;
            let lambda = node.kind() == K::Lambda;
            if lambda && node.last_token().is_none_or(|t| t.kind() != K::RBrace) {
                continue;
            }
            let quoted = !lambda && quoted || is_query_clause(node.kind());
            // The stack pops the last pushed first.
            if runs_forward(&node) {
                let last_first = std::iter::successors(node.last_child(), SyntaxNode::prev_sibling);
                work.extend(last_first.map(|c| (c, quoted)));
            } else {
                work.extend(node.children().map(|c| (c, quoted)));
            }
            if !quoted {
                return Some(node);
            }
        }
    })
}

/// Is the top-level statement `stmt` part of a view's body: on a q line
/// (with the indented lines that continue it) whose first thing is a
/// [view](Assign::is_view)? Its body runs to the line's end only when the
/// view is read (`a::1;:2` runs).
pub fn in_view_line(stmt: &SyntaxNode) -> bool {
    line_head(stmt)
        .and_then(SyntaxElement::into_node)
        .and_then(|h| h.first_child())
        .and_then(Assign::cast)
        .is_some_and(|a| a.is_view())
}

/// Is the top-level statement `stmt` the first on its q line, with at most
/// a `;` before it (`;a:1`)? It looks back only to the statement before, so
/// asking it of every statement of a long line stays linear.
#[must_use]
pub fn is_first_on_line(stmt: &SyntaxNode) -> bool {
    back_from(stmt)
        .enumerate()
        .take_while(|(i, e)| *i == 0 || e.as_node().is_none())
        .any(|(_, e)| opens_line(&e))
}

/// The first thing on the q line of the top-level statement `stmt`: the
/// nearest one at column 0, as indented lines continue the q line
/// (`a::(:1)` then ` ;:2`). It may be a `;`.
fn line_head(stmt: &SyntaxNode) -> Option<SyntaxElement> {
    let mut head = None;
    for e in back_from(stmt) {
        let opens = opens_line(&e);
        head = Some(e);
        if opens {
            break;
        }
    }
    head
}

/// `stmt` and the code before it among its siblings, nearest first.
fn back_from(stmt: &SyntaxNode) -> impl Iterator<Item = SyntaxElement> + use<> {
    std::iter::successors(Some(SyntaxElement::Node(stmt.clone())), |e| {
        e.prev_sibling_or_token()
    })
    .filter(|e| !e.kind().is_trivia() && e.kind() != K::Newline)
}

/// Does `e` start a q line: at column 0, or after blanks that a bare `\r`
/// starts, which don't indent it (`crate::lex::indents`)?
fn opens_line(e: &SyntaxElement) -> bool {
    let first = match e {
        SyntaxElement::Node(n) => crate::first_token(n),
        SyntaxElement::Token(t) => Some(t.clone()),
    };
    first.is_some_and(|t| {
        let blanks = std::iter::successors(t.prev_token(), SyntaxToken::prev_token)
            .take_while(|b| b.kind() == K::Whitespace);
        starts_line(&t)
            || (blanks.last()).is_some_and(|b| b.text().starts_with('\r') && starts_line(&b))
    })
}

/// Does `token` start a q line: at column 0, or first after a `k)`?
pub(crate) fn starts_line(token: &SyntaxToken) -> bool {
    token
        .prev_token()
        .is_none_or(|p| matches!(p.kind(), K::Newline | K::KPrefix))
}

/// Is `node` on a `k)` line?
#[must_use]
pub fn in_k_line(node: &SyntaxNode) -> bool {
    node.ancestors().any(|n| n.kind() == K::KLine)
}

/// Is `stmt` a statement of a q line's own, at the top level or in a
/// `k)` line, rather than in a lambda or a bracket?
#[must_use]
pub fn is_line_statement(stmt: &SyntaxNode) -> bool {
    stmt.parent()
        .is_some_and(|p| matches!(p.kind(), K::Root | K::KLine))
}
