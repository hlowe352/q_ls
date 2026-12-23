//! Whether a name in a query may be a column of its table, as far as the
//! code in the workspace says.

use crate::binder::{Role, Symbol};
use crate::document::Document;
use crate::workspace_index::WorkspaceIndex;
use q_parser::ast::{self, Amend, Application, Assign, Binary, Query, Table};
use q_parser::execution::is_query_clause;
use q_parser::{SyntaxKind, SyntaxNode, TextSize};
use std::collections::HashSet;

/// Columns that q names itself: the row number, the fields a database on disk
/// is partitioned by, what `meta` gives, and one made by an unnamed
/// expression (`3+4`).
const BUILT_IN: &[&str] = &["i", "date", "month", "year", "int", "c", "t", "f", "a", "x"];

/// The most tables to follow one to the next before giving up.
const MAX_TABLES: usize = 100;

/// What the code says of a name in a query that it may read as a column.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Column {
    /// It may be one: the table is given it, or other code spells a column's
    /// name so ([`Bindings::columns`](crate::binder::Bindings::columns)),
    /// which any of the ways q has to add a column may add.
    Possible,
    /// Only data from outside the code could have one: the code doesn't say
    /// where the table comes from.
    Unseen,
    /// It isn't one: the code makes the whole table.
    Never,
}

/// Is `name`, read at `node` in a query's clause, a column of the table?
/// Only the innermost query's table counts: q reads no column of an outer
/// one.
pub fn column(
    doc: &Document,
    workspace: &WorkspaceIndex,
    node: &SyntaxNode,
    name: &str,
) -> Option<Column> {
    let clause = node.ancestors().find(|n| is_query_clause(n.kind()))?;
    let query = clause.ancestors().find_map(Query::cast)?;
    let table = query.from()?;
    // `update b:b[a] from t` reads `b` before it makes the column, though
    // after any made in its `from`.
    let (own, from) = (query.syntax().text_range(), table.text_range());
    let makes = |at: TextSize| own.contains(at) && !from.contains(at);
    let here = doc.bindings().columns(name).iter();
    let others = workspace.files().map(|(_, d)| d);
    let spelled = here.copied().any(|at| !makes(at.into()))
        || others
            .filter(|d| !std::ptr::eq(*d, doc))
            .any(|d| !d.bindings().columns(name).is_empty());
    if spelled || BUILT_IN.contains(&name) {
        return Some(Column::Possible);
    }
    made(doc, workspace, node, name)
}

/// [`column`], from only the code that makes the table, not from where else
/// code spells a column `name`.
pub fn made(
    doc: &Document,
    workspace: &WorkspaceIndex,
    node: &SyntaxNode,
    name: &str,
) -> Option<Column> {
    let clause = node.ancestors().find(|n| is_query_clause(n.kind()))?;
    let table = clause.ancestors().find_map(Query::cast)?.from()?;
    let mut origin = Origin {
        workspace,
        name,
        found: false,
        seen: HashSet::new(),
    };
    let made = origin.of(doc, &table);
    Some(match made {
        _ if origin.found => Column::Possible,
        Some(_) => Column::Never,
        None => Column::Unseen,
    })
}

/// Where a value's columns come from.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Made {
    /// The code names each.
    Whole,
    /// A table being read, whose other definitions say.
    FromItself,
}

/// The search for where a table comes from.
struct Origin<'a> {
    workspace: &'a WorkspaceIndex,
    name: &'a str,
    /// Whether a table or query read so far makes a column `name`.
    found: bool,
    /// The tables read, by name: a table may be made from itself
    /// (`t:update b:1 from t`).
    seen: HashSet<Symbol>,
}

impl Origin<'_> {
    /// How the code makes the columns of `table`'s value: `None` if it
    /// doesn't say. A table written out names them, as do a query's lists;
    /// a verb takes them from its operands.
    fn of(&mut self, doc: &Document, table: &SyntaxNode) -> Option<Made> {
        let table = ast::value_of(table);
        if let Some(t) = Table::cast(table.clone()) {
            self.make(&t.column_names());
            return Some(Made::Whole);
        }
        if let Some(query) = Query::cast(table.clone()) {
            self.make(&query.column_names());
            return match table.kind() {
                // It may give no table.
                SyntaxKind::ExecExpr => None,
                SyntaxKind::SelectExpr if query.columns().is_some() => Some(Made::Whole),
                _ => self.of(doc, &query.from()?),
            };
        }
        if let Some(binary) = Binary::cast(table.clone()) {
            return self.of_verb(doc, &binary);
        }
        // A symbol names a table of the namespace the query runs in, unless
        // it is qualified.
        let named = match table.kind() {
            SyntaxKind::LiteralExpr => table.to_string().trim_start().starts_with("`."),
            kind => matches!(kind, SyntaxKind::IdentExpr | SyntaxKind::Namespace),
        };
        named.then(|| self.of_name(doc, &table)).flatten()
    }

    fn make(&mut self, names: &[String]) {
        self.found |= names.iter().any(|n| n == self.name);
    }

    /// The columns of a verb's value: those of the table it orders, keys,
    /// takes rows of or adds rows to, or those of both it joins (`t,u` is `u`
    /// where `t` is empty).
    fn of_verb(&mut self, doc: &Document, binary: &Binary) -> Option<Made> {
        let verb = binary.verb_token()?;
        let (left, right) = (binary.left()?, binary.right()?);
        match verb.text() {
            "upsert" => self.of(doc, &left),
            "#" | "_" | "sublist" | "xasc" | "xdesc" | "xkey" => self.of(doc, &right),
            "!" if binary.key_count().is_some() => self.of(doc, &right),
            "," | "lj" | "ij" | "uj" | "pj" => {
                let right = self.of(doc, &right);
                self.of(doc, &left).filter(|_| right.is_some())
            }
            _ => None,
        }
    }

    /// The columns of the table that `node`, a name or a symbol, names: those
    /// that its definitions give it.
    fn of_name(&mut self, doc: &Document, node: &SyntaxNode) -> Option<Made> {
        // A symbol's name starts past its backtick.
        let name = doc.bindings().name_at(node.text_range().end().into())?;
        let (symbol, _) = self.workspace.target(doc, name);
        if name.role == Role::Column || symbol != name.symbol {
            return None;
        }
        if !self.seen.insert(symbol.clone()) {
            return Some(Made::FromItself);
        }
        if self.seen.len() > MAX_TABLES {
            return None;
        }
        // Read every definition and change: one may make the column where
        // another is unknown.
        let definitions = self.workspace.every_definition(doc, &symbol);
        let made: Vec<_> = definitions
            .chain(self.workspace.every_change(doc, &symbol))
            .map(|(d, at)| self.of_definition(d, at))
            .collect();
        (!made.contains(&None) && made.contains(&Some(Made::Whole))).then_some(Made::Whole)
    }

    /// The columns that the definition or change at `at` in `doc` gives its
    /// table: its value's, or where it changes part of the table
    /// (`` t[`b]:v ``, `` `t insert x ``), the table's own and any that it
    /// spells. A functional amend or update may give it any.
    fn of_definition(&mut self, doc: &Document, at: u32) -> Option<Made> {
        let name = doc.bindings().name_at(at as usize);
        let name = name.filter(|n| n.range.start() == at.into() && n.role != Role::Param)?;
        let node = name_node(doc, at)?;
        if !doc.bindings().assigns(name.range.start().into()) {
            let changed = Application::of(&node)
                .is_some_and(|(a, _)| Amend::of(&a).is_some() || a.is_functional_query());
            return (!changed).then_some(Made::FromItself);
        }
        let assign = node.ancestors().find_map(Assign::cast)?;
        let mut bound = assign.bound().into_iter();
        let (_, value) = bound.find(|(t, _)| t.name.text_range().start() == at.into())?;
        self.of(doc, &value?)
    }
}

/// The node of the name or symbol at `at` in `doc`.
pub fn name_node(doc: &Document, at: u32) -> Option<SyntaxNode> {
    doc.token_at(at as usize)?.parent()
}
