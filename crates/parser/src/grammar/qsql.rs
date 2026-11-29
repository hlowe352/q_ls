use super::expressions::{expr, with_qsql_flags};
use crate::parser::{CompletedMarker, ParseError, Parser};
use crate::syntax_kind::{SyntaxElement, SyntaxKind, SyntaxNode, SyntaxToken};

/// Is the current token a qSQL keyword (`select`/`exec`/`update`/`delete`)?
#[must_use]
pub fn at_qsql_keyword(p: &Parser) -> bool {
    p.at(SyntaxKind::Ident)
        && matches!(
            p.current_text(),
            Some("select" | "exec" | "update" | "delete")
        )
}

/// Parse a qSQL expression. Call only when [`at_qsql_keyword`] is true.
///
/// `select[n;>col]` limits are select-only, `distinct` is select/exec-only,
/// `by` is valid everywhere but `delete`; every form takes optional `from`
/// and `where`.
pub fn parse_qsql(p: &mut Parser) -> CompletedMarker {
    let kind = match p.current_text() {
        Some("select") => SyntaxKind::SelectExpr,
        Some("exec") => SyntaxKind::ExecExpr,
        Some("update") => SyntaxKind::UpdateExpr,
        _ => SyntaxKind::DeleteExpr,
    };
    let has_by = kind != SyntaxKind::DeleteExpr;
    let m = p.start();
    p.bump(); // keyword

    if kind == SyntaxKind::SelectExpr && p.at(SyntaxKind::LBracket) {
        let lm = p.start();
        p.bump(); // [
        if !p.at(SyntaxKind::RBracket) && !p.at(SyntaxKind::Semi) {
            if at_order(p) {
                parse_order(p);
            } else {
                expr(p);
            }
        }
        if p.eat(SyntaxKind::Semi) && at_order(p) {
            parse_order(p);
        }
        p.expect(SyntaxKind::RBracket);
        lm.complete(p, SyntaxKind::LimitClause);
    }

    if matches!(kind, SyntaxKind::SelectExpr | SyntaxKind::ExecExpr) && at_kw(p, "distinct") {
        p.bump();
    }

    let at_clause_end =
        at_kw(p, "from") || (has_by && at_kw(p, "by")) || p.at_end() || p.at(SyntaxKind::Semi);
    if !at_clause_end {
        parse_column_list(p);
    }

    if has_by && at_kw(p, "by") {
        let bm = p.start();
        p.bump();
        parse_column_list(p);
        bm.complete(p, SyntaxKind::ByClause);
    }

    // Table expression: stop juxtaposition at `where`.
    if at_kw(p, "from") {
        let fm = p.start();
        p.bump();
        let comma = p.qsql_comma_stop;
        with_qsql_flags(p, true, comma, expr);
        fm.complete(p, SyntaxKind::FromClause);
    }

    if at_kw(p, "where") {
        let wm = p.start();
        p.bump();
        let stop = p.qsql_stop;
        with_qsql_flags(p, stop, true, |p| comma_separated(p, false));
        wm.complete(p, SyntaxKind::WhereClause);
    }

    m.complete(p, kind)
}

/// Comma-separated column expressions, stopping at qSQL keywords.
fn parse_column_list(p: &mut Parser) {
    let m = p.start();
    with_qsql_flags(p, true, true, |p| comma_separated(p, true));
    m.complete(p, SyntaxKind::ColumnList);
}

/// Parse `expr, expr, ...` until a statement end (or, if `stop_at_kw`, a
/// `from`/`by`/`where` keyword).
fn comma_separated(p: &mut Parser, stop_at_kw: bool) {
    loop {
        let at_kw = stop_at_kw && (at_kw(p, "from") || at_kw(p, "by") || at_kw(p, "where"));
        if at_kw || p.at_end() || p.at(SyntaxKind::Semi) {
            break;
        }
        expr(p);
        if !p.eat(SyntaxKind::Comma) {
            break;
        }
    }
}

/// q rejects a `select` whose column and group share a name ("dup names
/// for cols/groups"). Each select in the tree under `root` with such a group
/// gives an error covering that group.
pub(crate) fn name_clashes(root: &SyntaxNode) -> Vec<ParseError> {
    let mut errors = Vec::new();
    for select in root
        .descendants()
        .filter(|n| n.kind() == SyntaxKind::SelectExpr)
    {
        let list = |n: &SyntaxNode| n.children().find(|c| c.kind() == SyntaxKind::ColumnList);
        let Some(groups) = select.children().find(|c| c.kind() == SyntaxKind::ByClause) else {
            continue;
        };
        let columns: Vec<String> = list(&select).map_or_else(Vec::new, |l| names(&l));
        let Some(groups) = list(&groups) else {
            continue;
        };
        for (group, name) in groups.children().zip(names(&groups)) {
            if columns.contains(&name) {
                let start = first_offset(&group);
                errors.push(ParseError {
                    message: format!("`{name}` names both a column and a group"),
                    offset: start,
                    len: usize::from(group.text_range().end()) - start,
                });
            }
        }
    }
    errors
}

/// The names q gives the items of a column list: each item's
/// [`column_name`], with the `n`th repeat of a name suffixed `n` (`a, a, a`
/// is `a a1 a2`; q does not avoid other names: `a, a1, a` is `a a1 a1`).
fn names(list: &SyntaxNode) -> Vec<String> {
    let mut seen: Vec<String> = Vec::new();
    list.children()
        .map(|item| {
            let name = column_name(&item);
            let repeats = seen.iter().filter(|n| **n == name).count();
            seen.push(name.clone());
            if repeats == 0 {
                name
            } else {
                format!("{name}{repeats}")
            }
        })
        .collect()
}

/// The name q's `parse` gives a column or group expression, checked in q
/// 4.1: an explicit `a:x` is `a`; a column its name (`a.b` is `b`), except
/// the virtual `i`; a function applied is named by its last argument,
/// except `+ - * % & |` (with `and`, `or`), named by their first: `avg
/// price` and `f[a;price]` are `price`, `price+1` too. A table or
/// dictionary is named by its last column's value. Anything else, an empty
/// argument included, is `x`.
fn column_name(node: &SyntaxNode) -> String {
    use SyntaxKind as K;
    let kids: Vec<SyntaxNode> = node.children().collect();
    let by = |n: Option<&SyntaxNode>| n.map_or_else(|| "x".to_string(), column_name);
    match node.kind() {
        K::IdentExpr => {
            let text = node.text().to_string();
            let name = text.trim().rsplit('.').next().unwrap_or_default();
            if name == "i" { "x".into() } else { name.into() }
        }
        K::ExprStmt | K::ParenExpr => by(kids.first()),
        K::BinExpr => match operator(node) {
            Some(op) if names_by_first(&op) || op.kind() == K::Colon => by(kids.first()),
            _ => by(kids.last()),
        },
        K::ApplyExpr => by(kids.last()),
        K::IndexExpr => {
            let args = kids.get(1).map_or_else(Vec::new, slots);
            let callee = kids.first().map(unparen);
            let first = callee.is_some_and(|c| {
                c.kind() == K::VerbExpr
                    && first_token(&c).is_some_and(|t| names_by_first(&t.into()))
            });
            by(if first { args.first() } else { args.last() }.and_then(Option::as_ref))
        }
        K::ListExpr => by(slots(node).last().and_then(Option::as_ref)),
        K::TableExpr => by(kids
            .iter()
            .rfind(|k| k.kind() != K::TableKeys)
            .map(value)
            .as_ref()),
        K::DictExpr => by(kids
            .first()
            .map_or_else(Vec::new, slots)
            .last()
            .and_then(Option::as_ref)
            .map(value)
            .as_ref()),
        _ => "x".into(),
    }
}

/// The operator of a `BinExpr`: its middle element, token or node.
fn operator(bin: &SyntaxNode) -> Option<SyntaxElement> {
    bin.children_with_tokens()
        .filter(|e| !e.kind().is_trivia())
        .nth(1)
}

/// Is `op` one of the verbs whose applications q names by their first
/// argument?
fn names_by_first(op: &SyntaxElement) -> bool {
    use SyntaxKind as K;
    match op {
        SyntaxElement::Token(t) => {
            matches!(
                t.kind(),
                K::Plus | K::Minus | K::Star | K::Percent | K::Amp | K::Pipe
            ) || (t.kind() == K::Ident && matches!(t.text(), "and" | "or"))
        }
        SyntaxElement::Node(_) => false,
    }
}

/// The entries of `[a;b]` or `(a;b)`, `None` where one is empty.
fn slots(node: &SyntaxNode) -> Vec<Option<SyntaxNode>> {
    let mut out = vec![None];
    for e in node.children_with_tokens() {
        match e {
            SyntaxElement::Token(t) if t.kind() == SyntaxKind::Semi => out.push(None),
            SyntaxElement::Node(n) => *out.last_mut().unwrap() = Some(n),
            SyntaxElement::Token(_) => {}
        }
    }
    out
}

/// A table or dictionary entry's value: `b` of `a:b`.
fn value(entry: &SyntaxNode) -> SyntaxNode {
    let entry = unparen(entry);
    let assign = entry.kind() == SyntaxKind::BinExpr
        && operator(&entry).is_some_and(|op| op.kind() == SyntaxKind::Colon);
    if assign {
        entry.last_child().unwrap_or(entry)
    } else {
        entry
    }
}

/// `node` without the `ExprStmt`s and parentheses around it.
fn unparen(node: &SyntaxNode) -> SyntaxNode {
    let mut n = node.clone();
    while matches!(n.kind(), SyntaxKind::ExprStmt | SyntaxKind::ParenExpr) {
        let Some(inner) = n.first_child() else { break };
        n = inner;
    }
    n
}

/// `node`'s first non-trivia token (rowan attaches trivia to the next one).
fn first_token(node: &SyntaxNode) -> Option<SyntaxToken> {
    node.descendants_with_tokens()
        .filter_map(SyntaxElement::into_token)
        .find(|t| !t.kind().is_trivia())
}

/// Byte offset of `node`'s first non-trivia token.
fn first_offset(node: &SyntaxNode) -> usize {
    first_token(node)
        .map_or_else(|| node.text_range().start(), |t| t.text_range().start())
        .into()
}

/// Is the current token the contextual keyword `kw`?
fn at_kw(p: &Parser, kw: &str) -> bool {
    p.at(SyntaxKind::Ident) && p.current_text() == Some(kw)
}

fn at_order(p: &Parser) -> bool {
    p.at(SyntaxKind::Lt) || p.at(SyntaxKind::Gt)
}

/// `>col` / `<col` inside a `select[...]` limit.
fn parse_order(p: &mut Parser) {
    let om = p.start();
    p.bump(); // > or <
    expr(p);
    om.complete(p, SyntaxKind::OrderClause);
}
