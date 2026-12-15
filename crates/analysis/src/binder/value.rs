//! What the tree says about a value a definition assigns: whether it is a
//! function made from a lambda, and what dot notation does with the value.

use q_parser::ast::{self, Binary, Dict, Lambda, Literal, Select, Table, unparen};
use q_parser::{SyntaxKind, SyntaxNode, TextRange};

/// What the tree says about a value a definition assigns.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Value {
    /// What dot notation certainly does with it ([`Dot::of`]).
    pub(super) dot: Dot,
    /// It is a lambda, starting here.
    pub(super) lambda: Option<u32>,
    /// It is a function made from a lambda, through iterators (`{x}/`):
    /// that lambda.
    pub(super) function: Option<TextRange>,
}

impl Value {
    /// What the tree says about `value`; nothing when it is unknown
    /// (`(a;b)::x`, `` @[`.;`a`b;:;v] ``).
    pub(super) fn of(value: Option<&SyntaxNode>) -> Self {
        let Some(value) = value.map(ast::value_of) else {
            return Self::default();
        };
        let function = ast::lambda_of(&value, ast::value_of).map(|l| l.text_range());
        Self {
            dot: Dot::of(value.clone()),
            lambda: function
                .filter(|_| value.kind() == SyntaxKind::Lambda)
                .map(|l| l.start().into()),
            function,
        }
    }
}

/// What q 4.1's dot notation certainly does with a value: `d.k` reads only
/// a table or a namespace (a dictionary of general lists), and `d.k:v`
/// assigns only into a namespace.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Dot {
    /// Unknown, or a namespace: no signal is certain.
    #[default]
    Unknown,
    /// An unkeyed table: `t.c` reads a column, `t.c:v` signals.
    Table,
    /// Neither a table nor a namespace: both signal.
    Neither,
}

impl Dot {
    /// What dot notation does with `value`, evaluated ([`ast::value_of`]).
    /// A table is `([] …)`, or `select` without `by`. Neither a table nor a
    /// namespace: a keyed table (`([k:1] v:2)`, `select … by …`, `1!t`), a
    /// dictionary of atoms of one type, which q joins into a simple vector
    /// (`([a:1;b:2])`, `` `a`b!1 2 ``; see [`q_parser::joins_to_vector`]),
    /// a literal or vector of them (`5`, `"ab"`, `` `a`b ``), or a lambda.
    /// Anything computed is unknown.
    fn of(value: SyntaxNode) -> Self {
        if let Some(table) = Table::cast(value.clone()) {
            return if table.is_keyed() {
                Self::Neither
            } else {
                Self::Table
            };
        }
        if let Some(select) = Select::cast(value.clone()) {
            return if select.is_grouped() {
                Self::Neither
            } else {
                Self::Table
            };
        }
        let neither = if Dict::cast(value.clone()).is_some() {
            q_parser::joins_to_vector(&value)
        } else {
            Literal::cast(value.clone()).is_some()
                || Lambda::cast(value.clone()).is_some()
                || value.kind() == SyntaxKind::VectorExpr
                || Binary::cast(value)
                    .filter(|b| b.verb().is_some_and(|v| v.kind() == SyntaxKind::Bang))
                    .is_some_and(|b| {
                        let left = b.left().map(|l| unparen(&l));
                        // `n!t` keys the first `n` columns; `0!t` unkeys.
                        match left.and_then(Literal::cast).and_then(|l| l.integer()) {
                            Some(n) => n > 0,
                            None => b.right().is_some_and(|r| q_parser::joins_to_vector(&r)),
                        }
                    })
        };
        if neither {
            Self::Neither
        } else {
            Self::Unknown
        }
    }

    /// Does dot notation certainly signal on this value when it reads
    /// (`d.k`), or when `assigning` (`d.k:v`)?
    #[must_use]
    pub fn signals(self, assigning: bool) -> bool {
        match self {
            Self::Unknown => false,
            Self::Table => assigning,
            Self::Neither => true,
        }
    }
}
