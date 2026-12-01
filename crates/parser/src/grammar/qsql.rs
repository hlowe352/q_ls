use super::expressions::{at_separator, expr, with_qsql_flags};
use crate::ast::{Assign, Binary, Call, Dict, Select, Table, entry_value, slots, unparen};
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
/// `by` is valid everywhere but `delete`, and only `select` takes an empty
/// one. Every query needs `from` and a table, and `where`, if any, a
/// condition; q rejects a query cut short (`select a from`, `'from`), and
/// an empty item in any of its lists (`select a,`, `',`). Each gets an
/// error on the keyword or `,` it concerns.
pub fn parse_qsql(p: &mut Parser) -> CompletedMarker {
    let kind = match p.current_text() {
        Some("select") => SyntaxKind::SelectExpr,
        Some("exec") => SyntaxKind::ExecExpr,
        Some("update") => SyntaxKind::UpdateExpr,
        _ => SyntaxKind::DeleteExpr,
    };
    let m = p.start();
    if p.qsql_stop == QsqlStop::Columns {
        p.error_since(
            "a query in a column list needs parentheses",
            p.token_index(),
        );
    }
    let keyword = p.token_index();
    p.bump(); // keyword

    if kind == SyntaxKind::SelectExpr && p.at(SyntaxKind::LBracket) {
        let lm = p.start();
        p.bump(); // [
        p.enclose(SyntaxKind::RBracket, |p| {
            if at_order(p) {
                parse_order(p);
            } else {
                expr(p);
            }
            if p.eat(SyntaxKind::Semi) && at_order(p) {
                parse_order(p);
            }
        });
        p.expect(SyntaxKind::RBracket);
        lm.complete(p, SyntaxKind::LimitClause);
    }

    if matches!(kind, SyntaxKind::SelectExpr | SyntaxKind::ExecExpr) && at_kw(p, "distinct") {
        p.bump();
    }

    let at_clause_end = at_kw(p, "from") || at_kw(p, "by") || p.at_end() || p.at(SyntaxKind::Semi);
    if !at_clause_end {
        parse_column_list(p);
    }

    if at_kw(p, "by") {
        let by = p.token_index();
        let bm = p.start();
        p.bump();
        let columns = parse_column_list(p);
        bm.complete(p, SyntaxKind::ByClause);
        if kind == SyntaxKind::DeleteExpr {
            p.error_tokens("`delete` takes no `by`", by..by + 1);
        } else if !columns && kind != SyntaxKind::SelectExpr {
            p.error_tokens("only `select` takes an empty `by`", by..by + 1);
        }
    }

    // Table expression: stop juxtaposition at `where`.
    if at_kw(p, "from") {
        let from = p.token_index();
        let fm = p.start();
        p.bump();
        let comma = p.qsql_comma_stop;
        if !with_qsql_flags(p, QsqlStop::Keywords, comma, some_expr) {
            p.error_tokens("`from` needs a table", from..from + 1);
        }
        fm.complete(p, SyntaxKind::FromClause);
    } else {
        p.error_tokens("a query needs `from` and a table", keyword..keyword + 1);
    }

    if at_kw(p, "where") {
        let condition = p.token_index();
        let wm = p.start();
        p.bump();
        // Still stop at an enclosing query's keywords, but this is no
        // column list.
        let stop = if p.qsql_stop == QsqlStop::No {
            QsqlStop::No
        } else {
            QsqlStop::Keywords
        };
        if !with_qsql_flags(p, stop, true, |p| comma_separated(p, false)) {
            p.error_tokens("`where` needs a condition", condition..condition + 1);
        }
        wm.complete(p, SyntaxKind::WhereClause);
    }

    m.complete(p, kind)
}

/// Parse an expression: did it hold anything (`select a from` has no
/// table)?
fn some_expr(p: &mut Parser) -> bool {
    let start = p.token_index();
    expr(p);
    p.token_index() > start
}

/// Comma-separated column expressions, stopping at qSQL keywords. Does
/// it hold any?
fn parse_column_list(p: &mut Parser) -> bool {
    let m = p.start();
    let any = with_qsql_flags(p, QsqlStop::Columns, true, |p| comma_separated(p, true));
    m.complete(p, SyntaxKind::ColumnList);
    any
}

/// Parse `expr, expr, ...` until a statement end (or, if `stop_at_kw`, a
/// `from` or `by`: before `from`, `where` is the function), with an error
/// on a `,` with nothing on one side (`a,`, `a,,b`, `,a`). Does it hold any
/// item?
fn comma_separated(p: &mut Parser, stop_at_kw: bool) -> bool {
    let (mut any, mut comma) = (false, None);
    loop {
        let at_kw = stop_at_kw && (at_kw(p, "from") || at_kw(p, "by"));
        let end = at_kw || p.at_end() || p.at(SyntaxKind::Semi);
        // A `,` here is no item (`a,,b`), though it could start one.
        let item = !end && !at_separator(p) && some_expr(p);
        any |= item;
        let more = !end && at_separator(p);
        // An empty item's `,`: the one after it, or at the end the one before.
        let lone = if item {
            None
        } else if more {
            Some(p.token_index())
        } else {
            comma
        };
        if let Some(c) = lone {
            p.error_tokens("nothing on one side of `,`", c..c + 1);
        }
        if !more {
            return any;
        }
        comma = Some(p.token_index());
        p.bump();
    }
}

/// q rejects a column or group of `select`, `exec` or `update` that isn't
/// [named by a name](super::misnamed_entry), each with an error. Are they
/// all fine?
pub(crate) fn column_targets(stmt: &SyntaxNode, errors: &mut Vec<ParseError>) -> bool {
    use SyntaxKind as K;
    let before = errors.len();
    let by = stmt.children().filter(|c| c.kind() == K::ByClause);
    let lists = stmt
        .children()
        .chain(by.flat_map(|b| b.children().collect::<Vec<_>>()))
        .filter(|c| c.kind() == K::ColumnList);
    for item in lists.flat_map(|l| l.children().collect::<Vec<_>>()) {
        errors.extend(super::misnamed_entry(&item, "a column"));
    }
    errors.len() == before
}

/// q's `delete` takes columns only as names (`delete a,b from t`); any
/// other item gets an error (q signals `'type`): `a+1`, `a b`, `a:1`,
/// `` `a ``, or `a where b` (before `from`, `where` is the function).
pub(crate) fn deleted_columns(stmt: &SyntaxNode, errors: &mut Vec<ParseError>) {
    let lists = stmt
        .children()
        .filter(|c| c.kind() == SyntaxKind::ColumnList);
    for item in lists.flat_map(|l| l.children().collect::<Vec<_>>()) {
        if matches!(
            unparen(&item).kind(),
            SyntaxKind::IdentExpr | SyntaxKind::Namespace
        ) {
            continue;
        }
        let start = first_offset(&item);
        errors.push(ParseError {
            message: "`delete` takes columns only as names".into(),
            offset: start,
            len: usize::from(item.text_range().end()) - start,
        });
    }
}

/// q rejects a `select` whose column and group share a name ("dup names
/// for cols/groups"): such a group gets an error covering it.
pub(crate) fn name_clash(select: &SyntaxNode, errors: &mut Vec<ParseError>) {
    let Some(select) = Select::cast(select.clone()) else {
        return;
    };
    let Some(groups) = select.groups() else {
        return;
    };
    let columns: Vec<String> = select.columns().map_or_else(Vec::new, |l| names(&l));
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
    let node = &unparen(node);
    match node.kind() {
        K::IdentExpr | K::Namespace => {
            let text = first_token(node).map_or_else(String::new, |t| t.text().to_string());
            let name = text.rsplit('.').next().unwrap_or_default();
            // The virtual column, or a reserved name `parse` replaces by its value.
            let value = name == "i" || super::keywords::has_value(&text);
            if value { "x".into() } else { name.into() }
        }
        K::BinExpr if Assign::cast(node.clone()).is_some_and(|a| a.op() == K::Colon) => {
            let target = Assign::cast(node.clone()).and_then(|a| a.targets().into_iter().next());
            target.map_or_else(|| "x".into(), |t| t.name.text().into())
        }
        // The last column's or entry's value.
        K::TableExpr => by(Table::cast(node.clone())
            .and_then(|t| t.columns().pop().flatten())
            .map(|e| entry_value(&e))),
        K::DictExpr => by(Dict::cast(node.clone())
            .and_then(|d| d.entries().pop().flatten())
            .map(|e| entry_value(&e))),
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
        (K::BinExpr, _) => {
            let bin = Binary::cast(node.clone())?;
            let op = bin.verb()?;
            let list = vec![
                Some(op.clone()),
                bin.left().map(SyntaxElement::Node),
                bin.right().map(SyntaxElement::Node),
            ];
            (list, names_by_first(&op))
        }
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
        (K::IndexExpr, _) => {
            let call = Call::cast(node.clone())?;
            let callee = SyntaxElement::Node(call.callee()?);
            let first = names_by_first(&callee);
            let mut list = vec![Some(callee)];
            list.extend(call.args().into_iter().map(|s| s.map(SyntaxElement::Node)));
            (list, first)
        }
        _ => return None,
    })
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
