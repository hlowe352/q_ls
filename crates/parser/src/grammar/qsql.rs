use super::expressions::{at_qsql_stop, at_separator, expr, with_qsql_flags};
use crate::parser::{CompletedMarker, Parser, QsqlStop};
use crate::syntax_kind::SyntaxKind;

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

    if kind == SyntaxKind::SelectExpr && p.at(SyntaxKind::LBracket) && !p.has_preceding_newline() {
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

    if !at_columns_end(p) {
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

    // Table expression: only `where` ends it.
    if at_kw(p, "from") {
        let from = p.token_index();
        let fm = p.start();
        p.bump();
        let (comma, stop) = (p.qsql_comma_stop, clause_stop(p, QsqlStop::Where));
        if !with_qsql_flags(p, stop, comma, some_expr) {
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
        // `by` and `from` end it, even at top level: the query is then
        // applied to the rest.
        let stop = clause_stop(p, QsqlStop::FromBy);
        if !with_qsql_flags(p, stop, true, comma_separated) {
            p.error_tokens("`where` needs a condition", condition..condition + 1);
        }
        wm.complete(p, SyntaxKind::WhereClause);
    }

    m.complete(p, kind)
}

/// Where a clause of this query ends: at `stop`, but in a query in a
/// column list (an error), still at the list's end too.
fn clause_stop(p: &Parser, stop: QsqlStop) -> QsqlStop {
    match p.qsql_stop {
        QsqlStop::Columns | QsqlStop::Keywords => QsqlStop::Keywords,
        _ => stop,
    }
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
    let any = with_qsql_flags(p, QsqlStop::Columns, true, comma_separated);
    m.complete(p, SyntaxKind::ColumnList);
    any
}

/// Parse `expr, expr, ...` until a statement end or a word that ends the
/// clause ([`at_qsql_stop`]), with an error on a `,` with nothing on one
/// side (`a,`, `a,,b`, `,a`). Does it hold any item?
fn comma_separated(p: &mut Parser) -> bool {
    let (mut any, mut comma) = (false, None);
    loop {
        let end = at_statement_end(p) || at_qsql_stop(p);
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

/// At the end of a column or `by` list: `from`, `by` or a statement end.
/// Before `from`, `where` is the function (`select a where b from t`).
fn at_columns_end(p: &Parser) -> bool {
    at_kw(p, "from") || at_kw(p, "by") || at_statement_end(p)
}

/// At the end of the statement: the text's end, a `;`, or a column-0 line,
/// which starts a new statement even in a query (`select a` then `from t`
/// is `'from`).
fn at_statement_end(p: &Parser) -> bool {
    p.at_end() || p.at(SyntaxKind::Semi) || p.has_preceding_newline()
}

/// Is the current token the contextual keyword `kw` of this statement?
fn at_kw(p: &Parser, kw: &str) -> bool {
    p.at(SyntaxKind::Ident) && p.current_text() == Some(kw) && !p.has_preceding_newline()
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
