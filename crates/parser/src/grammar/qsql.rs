use super::expressions::{at_separator, expr, with_qsql_flags};
use crate::first_token;
use crate::parser::{CompletedMarker, ParseError, Parser, QsqlStop};
use crate::syntax_kind::{SyntaxElement, SyntaxKind, SyntaxNode};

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
    if p.qsql_stop == QsqlStop::Columns {
        p.error_since(
            "a query in a column list needs parentheses",
            p.token_index(),
        );
    }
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
        with_qsql_flags(p, QsqlStop::Keywords, comma, expr);
        fm.complete(p, SyntaxKind::FromClause);
    }

    if at_kw(p, "where") {
        let wm = p.start();
        p.bump();
        // Still stop at an enclosing query's keywords, but this is no
        // column list.
        let stop = if p.qsql_stop == QsqlStop::No {
            QsqlStop::No
        } else {
            QsqlStop::Keywords
        };
        with_qsql_flags(p, stop, true, |p| comma_separated(p, false));
        wm.complete(p, SyntaxKind::WhereClause);
    }

    m.complete(p, kind)
}

/// Comma-separated column expressions, stopping at qSQL keywords.
fn parse_column_list(p: &mut Parser) {
    let m = p.start();
    with_qsql_flags(p, QsqlStop::Columns, true, |p| comma_separated(p, true));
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
        if !at_separator(p) {
            break;
        }
        p.bump();
    }
}

/// q rejects a `select` whose column and group share a name ("dup names
/// for cols/groups"): such a group gets an error covering it.
pub(crate) fn name_clash(select: &SyntaxNode, errors: &mut Vec<ParseError>) {
    let list = |n: &SyntaxNode| n.children().find(|c| c.kind() == SyntaxKind::ColumnList);
    let Some(groups) = select
        .children()
        .find(|c| c.kind() == SyntaxKind::ByClause)
        .as_ref()
        .and_then(list)
    else {
        return;
    };
    let columns: Vec<String> = list(select).map_or_else(Vec::new, |l| names(&l));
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
/// 4.1. An explicit `a:x` is `a`; a column its name (`a.b` is `b`), but
/// the virtual `i` and a builtin (`count`) are `x`; a table or dictionary is named by its last
/// column's value. An application is named by the last element of q's parse
/// list for it, or the one before when the head is the dyadic `+ - * % & |`
/// (`and`, `or`): `avg price`, `f[a;price]`, `price+1` and `price f/` are
/// `price`, while `+[a]` (`(+;a)`) and `a+` are `x`. Anything else, an
/// empty argument included, is `x`.
fn column_name(node: &SyntaxNode) -> String {
    use SyntaxKind as K;
    let by = |n: Option<SyntaxNode>| n.map_or_else(|| "x".to_string(), |n| column_name(&n));
    match node.kind() {
        K::IdentExpr | K::Namespace => {
            let text = first_token(node).map_or_else(String::new, |t| t.text().to_string());
            let name = text.rsplit('.').next().unwrap_or_default();
            // The virtual column, or a reserved name `parse` replaces by its value.
            let value = name == "i" || super::keywords::has_value(&text);
            if value { "x".into() } else { name.into() }
        }
        K::BinExpr if is_assign(node) => {
            first_token(node).map_or_else(|| "x".into(), |t| t.text().into())
        }
        K::ExprStmt | K::ParenExpr => by(node.first_child()),
        K::TableExpr => by(node
            .children()
            .filter(|k| k.kind() != K::TableKeys)
            .last()
            .map(|e| value(&e))),
        K::DictExpr => by(node
            .first_child()
            .and_then(|a| slots(&a).pop().flatten())
            .map(|e| value(&e))),
        _ => application(node).map_or_else(
            || "x".into(),
            |(list, by_first)| {
                // The head is a verb, named `x` however it is written
                // (`and[a]` is `(&;a)`).
                let at = list.len() - if by_first { 2 } else { 1 };
                match list.get(at).filter(|_| at > 0) {
                    Some(Some(SyntaxElement::Node(n))) => column_name(n),
                    _ => "x".into(),
                }
            },
        ),
    }
}

/// q's parse list for an application `node`, head first (`None` for an
/// empty argument), and whether the head is a dyadic verb that names its
/// application by its first argument. A verb juxtaposed with an argument,
/// `(+) b`, is monadic in q.
fn application(node: &SyntaxNode) -> Option<(Vec<Option<SyntaxElement>>, bool)> {
    use SyntaxKind as K;
    let elems: Vec<SyntaxElement> = node
        .children_with_tokens()
        .filter(|e| !e.kind().is_trivia())
        .collect();
    let some = |e: &SyntaxElement| Some(e.clone());
    Some(match (node.kind(), elems.as_slice()) {
        (K::BinExpr, [l, op, r]) => (vec![some(op), some(l), some(r)], names_by_first(op)),
        (K::InfixProjection, [l, op]) => (vec![some(op), some(l)], names_by_first(op)),
        (K::ApplyExpr | K::Composition, [..]) => (elems.iter().map(some).collect(), false),
        (K::AdverbExpr, [f, adverb @ ..]) => (vec![adverb.first().and_then(some), some(f)], false),
        (K::SignalExpr | K::ReturnExpr, [op, rest @ ..]) => {
            (vec![some(op), rest.last().and_then(some)], false)
        }
        (K::ListExpr, _) => {
            let mut list = vec![None];
            list.extend(slots(node).into_iter().map(|s| s.map(SyntaxElement::Node)));
            (list, false)
        }
        (K::IndexExpr, [callee, ..]) => {
            let callee = callee.as_node().map(unparen)?;
            let first = names_by_first(&SyntaxElement::Node(callee.clone()));
            let mut list = vec![Some(SyntaxElement::Node(callee))];
            let args = node.children().find(|c| c.kind() == K::ArgList);
            list.extend(
                args.iter()
                    .flat_map(slots)
                    .map(|s| s.map(SyntaxElement::Node)),
            );
            (list, first)
        }
        _ => return None,
    })
}

/// Is `node` an explicit name, `a:x`?
fn is_assign(node: &SyntaxNode) -> bool {
    node.children_with_tokens()
        .filter(|e| !e.kind().is_trivia())
        .nth(1)
        .is_some_and(|op| op.kind() == SyntaxKind::Colon)
}

/// Is `head` one of the dyadic verbs q names by their first argument: a
/// `+ - * % & |` token or verb, or `and`/`or`?
fn names_by_first(head: &SyntaxElement) -> bool {
    use SyntaxKind as K;
    let token = match head {
        SyntaxElement::Token(t) => Some(t.clone()),
        SyntaxElement::Node(n) if matches!(n.kind(), K::VerbExpr | K::IdentExpr) => first_token(n),
        SyntaxElement::Node(_) => None,
    };
    token.is_some_and(|t| {
        matches!(
            t.kind(),
            K::Plus | K::Minus | K::Star | K::Percent | K::Amp | K::Pipe
        ) || (t.kind() == K::Ident && matches!(t.text(), "and" | "or"))
    })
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
    if entry.kind() == SyntaxKind::BinExpr && is_assign(&entry) {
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
