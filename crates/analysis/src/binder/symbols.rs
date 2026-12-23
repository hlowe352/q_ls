//! Which backtick symbols name a global: one that is assigned, amended or
//! applied, or is a query's table.

use q_parser::ast::{self, Amend, Application, Binary, Literal, Place, Projection, unparen};
use q_parser::{SyntaxElement, SyntaxKind, SyntaxNode, SyntaxToken};
use smol_str::SmolStr;

use super::Role;
use super::value::Value;
use crate::syntax::{first_token, word};

/// A change that no trap is known to handle.
const CHANGE: Role = Role::Change { trapped: false };

/// A backtick symbol that names a global ([`named_symbol`]).
pub(super) struct NamedSymbol {
    pub(super) token: SyntaxToken,
    pub(super) role: Role,
    /// What it is given, when the whole of it is replaced.
    pub(super) value: Option<Value>,
    /// The namespace it is in, when the code says (`` @[`.ns;`a;…] ``).
    pub(super) ns: Option<SmolStr>,
}

/// A backtick symbol naming a global, with its role: the table of a qSQL
/// `from` (a use, or a [change](Role::Change) for `update` and `delete`), one
/// a function [takes by name](Operand::names) (`` `t upsert x ``,
/// `` cols`t ``), one q [applies](applied), as `applied` says, or a global a
/// [functional amend](amended) changes. For `set`, which replaces the value
/// (`upsert` and `insert` add rows), and an amend that replaces it whole, also
/// the value. `` `. `` and `` `.. `` name no global. `application` is the one
/// `lit` is a part of.
pub(super) fn named_symbol(
    lit: &SyntaxNode,
    application: Option<&(Application, Place)>,
    applied: Option<Role>,
) -> Option<NamedSymbol> {
    let symbol = Literal::cast(lit.clone())?;
    let name = symbol
        .symbol()
        .filter(|s| !matches!(s.as_str(), "" | "." | ".."))?;
    let token = symbol.token()?;
    if let Some((a, place)) = application
        && let Some(named) = amended(a, *place, &token, &name)
    {
        return Some(named);
    }
    if let Some(operand) = Operand::of(lit, application)
        && let Some((role, root)) = operand.names(&name)
    {
        let set = operand.function.text() == "set";
        let trapped = application.is_some_and(|(a, _)| a.trapped);
        return Some(NamedSymbol {
            token,
            role: match role {
                Role::Use if trapped => Role::Trapped,
                Role::Change { .. } => Role::Change { trapped },
                role => role,
            },
            value: set.then(|| Value::of(operand.args.get(1).and_then(Option::as_ref))),
            ns: root.then(SmolStr::default),
        });
    }
    let role = if let Some(role) = applied {
        // The caller's namespace decides which global an unqualified one is.
        if name.starts_with('.') {
            role
        } else {
            Role::Unchecked
        }
    } else {
        let from = ast::outer(lit).filter(|o| o.kind() == SyntaxKind::FromClause)?;
        match from.parent()?.kind() {
            SyntaxKind::UpdateExpr | SyntaxKind::DeleteExpr => CHANGE,
            _ => Role::Use,
        }
    };
    Some(NamedSymbol {
        token,
        role,
        value: None,
        ns: None,
    })
}

/// What a symbol is an argument or an operand of: `upsert` of
/// `` `t upsert x ``, `` upsert[`t;x] `` or `` .[upsert;(`t;x)] ``, or of a
/// projection, which takes `t` once applied (`` (`t upsert) ``,
/// `` upsert[`t] ``).
struct Operand {
    function: SyntaxToken,
    /// Which argument the symbol is, or, if `item`, is in: an item of a
    /// list the function takes whole.
    at: usize,
    item: bool,
    /// `None` for one not written there.
    args: Vec<Option<SyntaxNode>>,
}

impl Operand {
    /// `application` is the one `node` is a part of.
    fn of(node: &SyntaxNode, application: Option<&(Application, Place)>) -> Option<Self> {
        // `enlist` only makes a list, which may be an operand.
        let Some((a, place)) = application.filter(|(a, _)| !a.applies_enlist()) else {
            return Self::of_infix(node);
        };
        let (at, item) = match *place {
            Place::Function => return None,
            Place::Arg(at) => (at, false),
            Place::ItemOf(at) => (at, true),
        };
        let args = a.args.iter().map(|arg| arg.as_ref()?.node().cloned());
        // `` (`a xasc)`t `` gives the verb its right operand.
        if let Some(projection) = Projection::cast(a.function.clone()) {
            let (function, iterator) = underived(projection.verb()?)?;
            let args = std::iter::once(projection.left()).chain(args).collect();
            return Some(Self {
                function,
                at: at + 1,
                item: item && !gives_each(iterator, at + 1),
                args,
            });
        }
        let mut args: Vec<_> = args.collect();
        // Brackets project a function given too few arguments (`` set[`t] ``),
        // where `` set`t `` is an error.
        if a.syntax.kind() == SyntaxKind::IndexExpr {
            args.resize(args.len().max(ast::least_rank(&a.function)), None);
        }
        Some(Self {
            function: ast::word_of(&a.function)?,
            at,
            item,
            args,
        })
    }

    /// The infix verb whose operand `node` is, or a list it is an item of.
    fn of_infix(node: &SyntaxNode) -> Option<Self> {
        let list = ast::list_of(node);
        let operand = list.as_ref().unwrap_or(node);
        let outer = ast::outer(operand)?;
        let (args, (function, iterator)) = if let Some(p) = Projection::cast(outer.clone()) {
            (vec![p.left(), None], underived(p.verb()?)?)
        } else {
            let binary = Binary::cast(outer)?;
            (
                vec![binary.left(), binary.right()],
                (binary.verb_token()?, None),
            )
        };
        let is_operand = |a: &Option<SyntaxNode>| a.as_ref().map(unparen).as_ref() == Some(operand);
        let at = args.iter().position(is_operand)?;
        Some(Self {
            function,
            at,
            item: list.is_some() && !gives_each(iterator, at),
            args,
        })
    }

    /// The role of the symbol `name` here, if the function takes the global
    /// by its name, and whether that is always one in the root:
    ///
    /// - `set`, `upsert` and `insert` assign it, and sorting, keying or a
    ///   functional update changes one there is (`` `a xasc`t ``, `` 1!`t ``,
    ///   `` ![`t;c;b;a] ``);
    /// - `` cols`t ``, `` ?[`t;c;b;a] `` and saving it read it, and
    ///   `` key`t `` too, if there is one: a namespace or a type has a `key`;
    /// - enumerating over it, a list in the root, adds to it or makes it
    ///   (`` `s?x ``), or reads it: `` `s$x ``, for each item of a list,
    ///   unless `name` is a [type's](TYPES), and `` `s!0 1 ``, though
    ///   `` `s!d `` of a dictionary doesn't.
    fn names(&self, name: &str) -> Option<(Role, bool)> {
        let function = self.function.text();
        let arg = |i: usize| self.args.get(i)?.as_ref().map(unparen);
        let counts = || {
            arg(0)
                .and_then(Literal::cast)
                .and_then(|n| n.integer())
                .is_some_and(|n| n >= 0)
        };
        let named = match (function, self.at, self.args.len()) {
            ("$", 0, 2) if !TYPES.contains(&name) => (Role::Unchecked, true),
            // Alone among them, these take a list of names too.
            ("save", 0, 1) | ("dsave", 1, 2) => (Role::Use, false),
            _ if self.item => return None,
            ("set" | "upsert" | "insert", 0, 2) => (Role::Amend, false),
            ("xasc" | "xdesc" | "xkey", 1, 2) | ("!", 0, 4) => (CHANGE, false),
            ("!", 1, 2) if counts() => (CHANGE, false),
            ("cols" | "meta" | "keys" | "fkeys" | "rsave" | ".Q.v" | ".Q.V", 0, 1)
            | ("?", 0, 4..=6) => (Role::Use, false),
            ("key", 0, 1) => (Role::Unchecked, false),
            (".Q.dpt", 2, 3) | (".Q.dpts", 2, 4) | (".Q.dpft", 3, 4) | (".Q.dpfts", 3, 5) => {
                (Role::Use, true)
            }
            ("?", 0, 2) | (".Q.ens", 2, 3) | (".Q.dpts", 3, 4) | (".Q.dpfts", 4, 5) => {
                (Role::Amend, true)
            }
            ("!", 0, 2) if !arg(1).is_some_and(|x| makes_dictionary(&x)) => (Role::Unchecked, true),
            _ => return None,
        };
        // `(;y)` is no list. Counting reads the whole of it, so it comes last.
        (!self.item || arg(self.at).as_ref().and_then(ast::count).is_some()).then_some(named)
    }
}

/// The word an infix `verb` is, and the iterator it is derived with, if any:
/// `$` and `'` of `$'`.
fn underived(verb: SyntaxElement) -> Option<(SyntaxToken, Option<SyntaxKind>)> {
    match verb {
        SyntaxElement::Token(token) => Some((token, None)),
        SyntaxElement::Node(node) => {
            let (function, iterator) = ast::derived(&node)?;
            Some((ast::word_of(&function)?, Some(iterator)))
        }
    }
}

/// Does `iterator` give a verb each item of its operand `at`?
fn gives_each(iterator: Option<SyntaxKind>, at: usize) -> bool {
    matches!(
        (iterator, at),
        (Some(SyntaxKind::Each), _)
            | (Some(SyntaxKind::EachLeft), 0)
            | (Some(SyntaxKind::EachRight), 1)
    )
}

/// Is `node` written as a dictionary, or a table: `([a:1])`, `([]a:x)`, or
/// `k!v`? What else `!` makes is no list of indices either.
fn makes_dictionary(node: &SyntaxNode) -> bool {
    let value = ast::value_of(node);
    matches!(value.kind(), SyntaxKind::DictExpr | SyntaxKind::TableExpr)
        || Binary::cast(value)
            .is_some_and(|b| b.verb().is_some_and(|v| v.kind() == SyntaxKind::Bang))
}

/// The types and parts of times that `$` casts to by name (`` `int$x ``,
/// `` `hh$t ``), whatever lists have those names.
#[rustfmt::skip]
const TYPES: &[&str] = &[
    "boolean", "guid", "byte", "short", "int", "long", "real", "float", "char", "symbol",
    "timestamp", "month", "date", "datetime", "timespan", "minute", "second", "time",
    "year", "mm", "dd", "hh", "uu", "ss", "week",
];

/// The functions that enumerate over the root's `sym`, which they don't
/// name.
const OVER_SYM: &[&str] = &[".Q.en", ".Q.dpt", ".Q.dpft", ".Q.hdpf"];

/// The global that `node` has q define without spelling its name alone, and
/// its namespace if that isn't the one current there: `sym`, for a function
/// that [enumerates](OVER_SYM) over it, and the last part of a file's path,
/// for the file `load` or `rload` reads (`` load`:db/s ``) or `?` enumerates
/// over (`` `:db/s?x ``). `application` is the one `node` is a part of.
pub(super) fn unspelled(
    node: &SyntaxNode,
    application: Option<&(Application, Place)>,
) -> Option<(SmolStr, Option<SmolStr>)> {
    let root = Some(SmolStr::default());
    let token = first_token(node)?;
    let Some(symbol) = token.text().strip_prefix('`') else {
        return word(node, OVER_SYM).then(|| ("sym".into(), root));
    };
    let loads = |a: &Application| word(&a.function, &["load", "rload"]);
    let loaded = application
        .is_some_and(|(a, place)| loads(a) && matches!(place, Place::Arg(0) | Place::ItemOf(0)));
    let ns = if loaded {
        None
    } else if symbol.starts_with(':')
        && Operand::of(node, application)?.names(symbol) == Some((Role::Amend, true))
    {
        root
    } else {
        return None;
    };
    // `load` rejects a dotted file; `?` makes a dictionary for one, unread.
    let name = symbol.trim_start_matches(':').rsplit('/').next()?;
    (!name.is_empty() && !name.contains('.')).then(|| (name.into(), ns))
}

/// The role of the symbol `lit` if it is applied, which reads the global it
/// names. It is the function of an [`Application`] (`` value(`f;x) ``), or
/// what `value`, `get`, `eval` or `reval` evaluates: the symbol
/// (`` value `f ``), and for the last two each item of a list
/// (`` eval(`f;`x) ``), but one alone, which is data. A trap may do either
/// (`` @[value;`.a.b;0] ``, `` .Q.trp[`.a.b;1;e] ``), though
/// `` @[`.a.b;i;f] `` [amends](Amend). `application` is the one `lit` is a
/// part of.
pub(super) fn applied(application: Option<&(Application, Place)>) -> Option<Role> {
    let (a, place) = application?;
    let applied = match (place, a.args.as_slice()) {
        (Place::Function, _) => true,
        (Place::Arg(_), [_]) => word(&a.function, &["value", "get", "eval", "reval"]),
        (Place::ItemOf(_), [Some(list)]) => {
            // `` (:;`a;1) `` assigns `a`, as in a parse tree, though
            // `` (#:;`a) `` counts it.
            let assigns = |f: &SyntaxNode| {
                f.kind() == SyntaxKind::VerbExpr
                    && first_token(f).is_some_and(|t| t.text().ends_with(':'))
            };
            // A longer one gives any function but `enlist` too many arguments.
            let short = |l: &&SyntaxNode| l.children().nth(ast::MAX_ARGS + 1).is_none();
            word(&a.function, &["eval", "reval"])
                && (list.node().filter(short).and_then(ast::items_of)).is_some_and(|items| {
                    items.len() > 1 && !(items.len() == 3 && assigns(&items[0]))
                })
        }
        _ => false,
    };
    applied.then_some(if a.trapped { Role::Trapped } else { Role::Use })
}

/// A global that a functional [`Amend`] changes, named by the symbol `name`
/// at `token`, which is at `place` in `application`: the amend's target
/// (`` @[`a;0;neg] ``), or, where that is a [namespace](amended_namespace),
/// each symbol of the index, which names an entry of it (`` @[`.;`f;:;v] ``
/// is root `f`, `` @[`.ns;`a`b;…] `` is `.ns.a` and `.ns.b`); a symbol
/// holding a `.` names an entry no name reads, as q reads a dotted name as a
/// path (`` @[`.ns;`.x;…] `` makes no `.x`, `` @[`.;`c.d;…] `` no `c.d`). A
/// namespace indexed by anything else is itself the global changed
/// (`` @[`.ns;k;:;v] ``): its entry can't be named. The value is known where
/// the amend assigns the whole of it: `` .[`f;();:;v] ``,
/// `` @[`.;`f;:;v] ``. Even an amend that selects no item changes the
/// global, defining it as `()` if it is undefined (`` @[`p;();:;1] ``).
fn amended(
    application: &Application,
    place: Place,
    token: &SyntaxToken,
    name: &str,
) -> Option<NamedSymbol> {
    let amend = Amend::of(application)?;
    // Whether it replaces the whole global, and whether the value is the
    // global's, not an item's of a list the index names.
    let ns = amended_namespace(&amend);
    let (whole, known, ns) = match place {
        Place::Arg(0) if ns.is_none() || amend.index().and_then(ast::symbols).is_none() => {
            (amend.selects_all(), true, None)
        }
        Place::Arg(1) if !name.contains('.') => (true, true, Some(ns?)),
        Place::ItemOf(1) if !name.contains('.') => (true, false, Some(ns?)),
        _ => return None,
    };
    Some(NamedSymbol {
        token: token.clone(),
        role: Role::Amend,
        value: (whole && amend.assigns()).then(|| Value::of(amend.value().filter(|_| known))),
        ns,
    })
}

/// The namespace whose entries `amend`'s index names, if symbols: its target
/// `` `. `` (the root) or a name starting with `.`, which `@` indexes by
/// symbols (`` @[`.ns;`a`b;…] ``). q rejects `` `.. `` there, and `.` with a
/// symbol index (`` .[`.ns;`a;…] ``).
fn amended_namespace(amend: &Amend) -> Option<SmolStr> {
    if amend.is_deep() {
        return None;
    }
    let target = Literal::cast(amend.target().clone())?.symbol()?;
    match target.as_str() {
        "." => Some(SmolStr::default()),
        ns if ns.starts_with('.') && ns != ".." => Some(SmolStr::new(ns)),
        _ => None,
    }
}
