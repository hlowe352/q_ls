//! qSQL: clause lists, and the queries q rejects.

use q_parser::parse;

#[test]
fn qsql_clause_lists() {
    use q_parser::SyntaxKind;
    let find = |src: &str, kind| {
        let p = parse(src);
        assert!(p.errors.is_empty(), "errors for {src:?}: {:?}", p.errors);
        p.syntax().descendants().find(|n| n.kind() == kind).unwrap()
    };
    // `from` must end the column list, not be juxtaposed into it.
    for src in ["select a from t", "update a:1 from t"] {
        let cols = find(src, SyntaxKind::ColumnList).text().to_string();
        assert!(
            !cols.contains("from"),
            "{src:?}: `from` leaked into {cols:?}"
        );
    }
    // Commas separate columns / conditions rather than acting as join.
    let cols = find("select a:b+c,d:e*f from t", SyntaxKind::ColumnList);
    assert_eq!(cols.children().count(), 2, "{cols:#?}");
    let conds = find("select a from t where d>0,e<1", SyntaxKind::WhereClause);
    assert_eq!(conds.children().count(), 2, "{conds:#?}");
}

/// Each input of the error tables has one error, spanning its listed text.
#[test]
fn error_spans() {
    for table in [
        NESTED_QUERIES,
        DELETE_COLUMNS,
        CUT_SHORT,
        COLUMN_TARGETS,
        DUPLICATE_NAMES,
    ] {
        crate::one_error_each(table);
    }
    crate::clean(CLEAN);
}

/// Queries q accepts that look like an error table's.
const CLEAN: &[&str] = &[
    "select a,a from t",
    "exec a by a from t",
    "select a by b:a from t",
];

/// A select column and a group can't share a name (q 4.1), with the item
/// the error spans.
#[rustfmt::skip]
pub(crate) const DUPLICATE_NAMES: &[(&str, &str)] = &[
    ("select a by a from t", "a"),
    ("select x:b by y,x:c from t", "x:c"),
    ("select sym, px:avg price by sym from trade", "sym"),
    ("select avg price by price from t", "price"), // a derived name
    ("select a by\n  / note\n  a from t", "a"),    // past a comment
    ("select a,:b by a from t", "a"),              // `,:` separates columns
    ("select (a):b by a from t", "a"),             // a parenthesised name
    ("select f[a] by a from t", "a"),              // a call's last argument
    ("select ([] c:a) by a from t", "a"),          // a table's last column
    ("select ([c:a]) by a from t", "a"),           // a dictionary's last entry
];

/// A query inside a column list needs parentheses: q ends the list at the
/// query's own `from` and signals `'from` (q 4.1).
#[rustfmt::skip]
pub(crate) const NESTED_QUERIES: &[(&str, &str)] = &[
    ("select a by select from t from t", "select"), ("select a,select from t from t", "select"),
    ("select a:exec b from u from t", "exec"), ("update a:select from u from t", "select"),
    ("select a+select b from u from t", "select"),
    ("select a,select from t where b in select from u from v", "select"), // reported once
];

/// `delete` columns that aren't names (q 4.1 signals `'type`), each with
/// the item the error spans.
#[rustfmt::skip]
pub(crate) const DELETE_COLUMNS: &[(&str, &str)] = &[
    ("delete a where b from t", "a where b"), ("delete a+1 from t", "a+1"), ("delete a b from t", "a b"),
    ("delete (a;b) from t", "(a;b)"), ("delete a:1 from t", "a:1"), ("delete `a from t", "`a"),
];

/// qSQL queries cut short, or with an empty item in a list (q 4.1 signals
/// `'from`, `',` or `'by`), with the keyword or `,` the error spans.
#[rustfmt::skip]
pub(crate) const CUT_SHORT: &[(&str, &str)] = &[
    ("select a from t where ,b", ","), ("select a by ,b from t", ","), ("select a by b,,c from t", ","),
    ("select", "select"), ("select a", "select"), ("select a by b", "select"),
    ("select a from", "from"), ("exec a from", "from"), ("{select a from}", "from"),
    ("select a, from t", ","), ("select a,,b from t", ","), ("select ,a from t", ","),
    ("select a by b, from t", ","), ("select from t where b,", ","),
    ("select from t where", "where"), ("delete a from t where", "where"),
    ("exec a by from t", "by"), ("update a by from t", "by"), ("delete a by b from t", "by"),
    // A column-0 line ends the query: `from` there starts a new statement.
    ("select a\nfrom t", "select"), ("update a:1\nfrom t", "update"), ("exec a\nfrom t", "exec"),
    ("delete a\nfrom t", "delete"), ("select a by b\nfrom t", "select"), ("select\n[1] from t", "select"),
    ("select a from t where b,\nc", ","), ("select from t where a,\n\\l file.q", ","),
];

/// qSQL columns and groups that name anything but a single column (q 4.1
/// signals `'parse`), with the target the error spans.
#[rustfmt::skip]
pub(crate) const COLUMN_TARGETS: &[(&str, &str)] = &[
    ("select a[0]:b by a from t", "a[0]"), ("select (a;c):b by a from t", "(a;c)"),
    ("select by a[0]:b from t", "a[0]"), ("select by (a;c):b from t", "(a;c)"),
    ("exec a[0]:b from t", "a[0]"), ("exec (a;c):b from t", "(a;c)"),
    ("update a[0]:b from t", "a[0]"), ("update (a;c):b from t", "(a;c)"),
    ("select (a:`j):b from t", "a:`j"), ("select (a b):c from t", "a b"),
    ("select (`a):b from t", "`a"), ("select \"a\":b from t", "\"a\""),
    ("select ([a;b]):c from t", "([a;b])"), ("select a::b from t", "a"),
];
