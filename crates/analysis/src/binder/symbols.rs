//! Which backtick symbols name a global: one that is assigned, amended or
//! applied, or is a query's table.

use q_parser::ast::{self, Amend, Application, Arg, Binary, Literal, Place, unparen};
use q_parser::{SyntaxKind, SyntaxNode, SyntaxToken};
use smol_str::SmolStr;

use super::Role;
use super::value::Value;
use crate::syntax::{first_token, word};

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
/// `from` (a use), the first argument of `set`, `upsert` or `insert`, which
/// assign it (`` `t upsert x ``, `` set[`a;1] ``), or a global a
/// [functional amend](amended) changes. For `set`, which replaces the value
/// (`upsert` and `insert` add rows), and an amend that replaces it whole,
/// also the value. `` `. `` and `` `.. `` name no global. `application` is the
/// one `lit` is a part of, and `applied` its role if q [applies](applied) it.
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
    let named = |role, value| NamedSymbol {
        token: token.clone(),
        role,
        value,
        ns: None,
    };
    // Only a qualified symbol names one global wherever it runs.
    if name.starts_with('.')
        && let Some(role) = applied
    {
        return Some(named(role, None));
    }
    let outer = ast::outer(lit)?;
    if outer.kind() == SyntaxKind::FromClause {
        return Some(named(Role::Use, None));
    }
    // One name: `` `a`b set 3 4 `` defines neither `a` nor `b` in q, and
    // an item of a vector is no operand or argument, so neither match has it.
    let infix = Binary::cast(outer)
        .filter(|b| b.left().map(|l| unparen(&l)).as_ref() == Some(lit))
        .and_then(|b| Some((b.verb()?.into_token()?, b.right())));
    let (verb, value) = if let Some(infix) = infix {
        // `` `t verb x ``, `` (`t) verb x ``
        infix
    } else {
        // `` verb[`t;x] ``, `` .[verb;(`t;x)] ``, `` verb[;x]`t ``, or a
        // projection, which assigns `t` once applied (`` verb[`t]each x ``);
        // `` verb `t `` and `` verb@`t `` are errors, as `verb` is infix.
        let (call, Place::Arg(0)) = application? else {
            return None;
        };
        let bracket = call.syntax.kind() == SyntaxKind::IndexExpr;
        let name = Some(&call.function).filter(|f| f.kind() == SyntaxKind::IdentExpr)?;
        let value = match call.args.as_slice() {
            [_] if bracket => None,
            [_, value] => value.as_ref().and_then(Arg::node).cloned(),
            _ => return None,
        };
        (first_token(name)?, value)
    };
    let set = verb.text() == "set";
    (set || matches!(verb.text(), "upsert" | "insert"))
        .then(|| named(Role::Amend, set.then(|| Value::of(value.as_ref()))))
}

/// The role of the symbol `lit` if it is applied, which reads the global it
/// names. It is the function of an [`Application`], or what `value`, `get`,
/// `eval` or `reval` evaluates: the symbol (`` value `f ``) or the first item
/// of a list (`` value(`f;x) ``). A trap may do either
/// (`` @[value;`.a.b;0] ``, `` .Q.trp[`.a.b;1;e] ``), though
/// `` @[`.a.b;i;f] `` [amends](Amend). `application` is the one `lit` is a
/// part of.
pub(super) fn applied(
    lit: &SyntaxNode,
    application: Option<&(Application, Place)>,
) -> Option<Role> {
    let role = |a: &Application| if a.trapped { Role::Trapped } else { Role::Use };
    let evaluated = |a: &Application| {
        let evaluates = a.args.len() == 1 && word(&a.function, &["value", "get", "eval", "reval"]);
        evaluates.then(|| role(a))
    };
    // Only the first slot, as a list may hold many symbols.
    let first = |list: &SyntaxNode| {
        let mut parts = list.children_with_tokens();
        parts
            .find(|e| e.kind() == SyntaxKind::Semi || e.as_node().is_some())
            .and_then(|e| e.into_node()?.first_child())
            .is_some_and(|item| unparen(&item) == *lit)
    };
    match application {
        Some((a, Place::Function)) => Some(role(a)),
        Some((a, Place::Arg(_))) => evaluated(a),
        Some((_, Place::ItemOf(_))) => None,
        None => ast::outer(lit)
            .filter(|l| l.kind() == SyntaxKind::ListExpr && first(l))
            .and_then(|l| evaluated(&Application::of_arg(&l)?.0)),
    }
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
    // global's, not an item's of a vector the index names.
    let (whole, known, ns) = match (place, amended_namespace(&amend)) {
        (Place::Arg(0), None) => (amend.selects_all(), true, None),
        (Place::Arg(1), Some(ns)) if !name.contains('.') => (true, true, Some(ns)),
        (Place::ItemOf(1), Some(ns)) if !name.contains('.') => (true, false, Some(ns)),
        _ => return None,
    };
    Some(NamedSymbol {
        token: token.clone(),
        role: Role::Amend,
        value: (whole && amend.assigns()).then(|| Value::of(amend.value().filter(|_| known))),
        ns,
    })
}

/// The namespace whose entries `amend`'s index names: its target `` `. ``
/// (the root) or a name starting with `.`, which `@` indexes by symbols
/// (`` @[`.ns;`a`b;…] ``). q rejects `` `.. `` there, and `.` with a symbol
/// index (`` .[`.ns;`a;…] ``).
fn amended_namespace(amend: &Amend) -> Option<SmolStr> {
    if amend.is_deep() || amend.index().and_then(ast::symbols).is_none() {
        return None;
    }
    let target = Literal::cast(amend.target().clone())?.symbol()?;
    match target.as_str() {
        "." => Some(SmolStr::default()),
        ns if ns.starts_with('.') && ns != ".." => Some(SmolStr::new(ns)),
        _ => None,
    }
}
