//! Which backtick symbols name a global: one that is assigned, amended or
//! applied, or is a query's table; and what else a call does with a literal.

use q_parser::ast::{self, Binary, Literal, Query, command_argument};
use q_parser::{COMMAND_BLANKS, SyntaxElement, SyntaxKind, SyntaxNode, TextRange};
use smol_str::SmolStr;

use super::Role;
use super::value::Value;
use crate::application::{Application, applied_list, items, least_rank, symbols};
use crate::builtins::is_builtin;
use crate::syntax::{code_range, first_token, word};

/// A change that no trap is known to handle.
const CHANGE: Role = Role::Change { trapped: false };

/// What the code around a literal or a lambda does with it.
pub(super) enum Mark {
    /// It is a symbol naming a global.
    Names(Named),
    /// It is a file, which defines the global of this name, in the root or
    /// the namespace current there.
    Loads { name: SmolStr, root: bool },
    /// It is a command that makes this namespace current, for `system`
    /// called there.
    Switches(TextRange, SmolStr),
    /// It is a lambda, called where it is written.
    Called,
}

/// What a symbol naming a global does with it.
pub(super) struct Named {
    pub(super) role: Role,
    /// What it is given, when the whole of it is replaced.
    pub(super) value: Option<Value>,
    /// The namespace it is in, when the code says (`` @[`.ns;`a;…] ``).
    pub(super) ns: Option<SmolStr>,
    /// Does q apply or evaluate it, so that it spells no column?
    pub(super) applied: bool,
}

impl Named {
    fn new(role: Role) -> Self {
        Self {
            role,
            value: None,
            ns: None,
            applied: false,
        }
    }
}

/// Give `mark` each literal and lambda that `node`, an application or a
/// query, does something with. Those in an outer application are its own, so
/// the first mark a node is given stands.
pub(super) fn marks(node: &SyntaxNode, mark: &mut impl FnMut(&SyntaxNode, Mark)) {
    let mark = &mut |node: &SyntaxNode, given| {
        if matches!(
            node.kind(),
            SyntaxKind::LiteralExpr | SyntaxKind::FileSymbolExpr | SyntaxKind::Lambda
        ) {
            mark(node, given);
        }
    };
    if let Some(table) = Query::cast(node.clone()).and_then(|q| q.from()) {
        let role = match node.kind() {
            SyntaxKind::UpdateExpr | SyntaxKind::DeleteExpr => CHANGE,
            _ => Role::Use,
        };
        mark(&ast::value_of(&table), Mark::Names(Named::new(role)));
    }
    let Some(call) = Application::written(node) else {
        return;
    };
    if ignores_names(call.word()) {
        return;
    }
    for call in call.calls().iter().filter(|call| call.runs) {
        // Brackets project a function given too few arguments
        // (`` set[`t] ``), where `` set`t `` is an error.
        let takes = match call.args.len() {
            1 if node.kind() == SyntaxKind::ApplyExpr => 1,
            given => given.max(least_rank(&call.function)),
        };
        if call.word() == "system" && takes == 1 {
            let command = call.arg(0).cloned().and_then(Literal::cast);
            if let Some(command) = command
                && let Some(ns) = command.chars().and_then(|text| namespace(&text))
            {
                mark(command.syntax(), Mark::Switches(code_range(node), ns));
            }
        }
        amended(call, mark);
        applied(call, mark);
        operands(call, takes, mark);
    }
}

/// Is `word` a function that takes no global by its name: one that isn't
/// q's, or a verb but these? Most code calls such a one, so this saves
/// reading the call.
fn ignores_names(word: &str) -> bool {
    match word.as_bytes() {
        [] => false, // it applies a lambda or a projection
        [verb] if verb.is_ascii_punctuation() => !b"@.$!?".contains(verb),
        _ => !is_builtin(word),
    }
}

/// Mark what `call` applies: its function, a lambda or a symbol
/// (`` value(`f;x) ``), or what `value`, `get`, `eval` or `reval` evaluates:
/// the symbol (`` value `f ``), and for the last two each item of a list
/// (`` eval(`f;`x) ``), but one alone, which is data. Applying a symbol reads
/// the global it names; an unqualified one is the caller's namespace's.
fn applied(call: &Application, mark: &mut impl FnMut(&SyntaxNode, Mark)) {
    let mut apply = |node: &SyntaxNode| {
        let qualified = first_token(node).is_some_and(|t| t.text().starts_with("`."));
        let role = if qualified {
            Role::Use
        } else {
            Role::Unchecked
        };
        let named = Named {
            applied: true,
            ..Named::new(within(call, role))
        };
        mark(node, Mark::Names(named));
    };
    if let SyntaxElement::Node(function) = &call.function {
        if function.kind() != SyntaxKind::Lambda {
            apply(function);
        } else if call.fills(least_rank(&call.function)) {
            mark(function, Mark::Called);
        }
        return;
    }
    let evaluates = matches!(call.word(), "eval" | "reval");
    if !evaluates && !matches!(call.word(), "value" | "get") || call.args.len() != 1 {
        return;
    }
    let Some(x) = call.arg(0) else { return };
    // `` (:;`a;1) `` assigns `a`, as in a parse tree, though `` (#:;`a) ``
    // counts it.
    let assigns = |f: &SyntaxNode| {
        f.kind() == SyntaxKind::VerbExpr && first_token(f).is_some_and(|t| t.text().ends_with(':'))
    };
    match applied_list(x).filter(|_| evaluates) {
        Some(items) if items.len() == 3 && assigns(&items[0]) => {}
        Some(items) => items.iter().for_each(apply),
        None => apply(x),
    }
}

/// `role`, where `call` is in a trap if it says so.
fn within(call: &Application, role: Role) -> Role {
    let trapped = call.trapped;
    match role {
        Role::Use if trapped => Role::Trapped,
        Role::Change { .. } => Role::Change { trapped },
        role => role,
    }
}

/// Mark the globals that `call` changes, if it is a functional amend: its
/// target (`` @[`a;0;neg] ``), or, where that is a
/// [namespace](amended_namespace), each symbol of the index, which names an
/// entry of it (`` @[`.;`f;:;v] `` is root `f`, `` @[`.ns;`a`b;…] `` is
/// `.ns.a` and `.ns.b`); a symbol holding a `.` names an entry no name reads,
/// as q reads a dotted name as a path (`` @[`.ns;`.x;…] `` makes no `.x`,
/// `` @[`.;`c.d;…] `` no `c.d`). A namespace indexed by anything else is
/// itself the global changed (`` @[`.ns;k;:;v] ``): its entry can't be named.
/// The value is known where the amend assigns the whole of it:
/// `` .[`f;();:;v] ``, `` @[`.;`f;:;v] ``. Even an amend that selects no item
/// changes the global, defining it as `()` if it is undefined
/// (`` @[`p;();:;1] ``).
fn amended(call: &Application, mark: &mut impl FnMut(&SyntaxNode, Mark)) {
    let Some(target) = call.arg(0).filter(|_| call.is_amend()) else {
        return;
    };
    let assigns = call.args.len() == 4 && call.arg(2).is_some_and(|f| word(f, &[":"]));
    let mut amend = |node: &SyntaxNode, whole: bool, value: Option<&SyntaxNode>, ns| {
        let value = (whole && assigns).then(|| Value::of(value));
        let named = Named {
            value,
            ns,
            ..Named::new(Role::Amend)
        };
        mark(node, Mark::Names(named));
    };
    let ns = amended_namespace(call);
    let entries = call.arg(1).filter(|_| ns.is_some()).and_then(symbols);
    let Some(entries) = entries else {
        let all = call.word() == "." && call.arg(1).and_then(items).is_some_and(|i| i.is_empty());
        return amend(target, all, call.arg(3), None);
    };
    let index = call.arg(1).map(SyntaxNode::kind);
    let value = call
        .arg(3)
        .filter(|_| index == Some(SyntaxKind::LiteralExpr));
    for entry in entries {
        if entry.symbol().is_some_and(|s| !s.contains('.')) {
            amend(entry.syntax(), true, value, ns.clone());
        }
    }
}

/// The namespace whose entries the index of the amend `call` names, if
/// symbols: its target `` `. `` (the root) or a name starting with `.`, which
/// `@` indexes by symbols (`` @[`.ns;`a`b;…] ``). q rejects `` `.. `` there,
/// and `.` with a symbol index (`` .[`.ns;`a;…] ``).
fn amended_namespace(call: &Application) -> Option<SmolStr> {
    let target = call.arg(0).filter(|_| call.word() == "@")?;
    match Literal::cast(target.clone())?.symbol()?.as_str() {
        "." => Some(SmolStr::default()),
        ns if ns.starts_with('.') && ns != ".." => Some(SmolStr::new(ns)),
        _ => None,
    }
}

/// Mark each literal that is an argument of `call`, whose function takes
/// `takes`, or, for a function that takes a list of names too, an item of
/// one, if the function [does something with it](operand).
fn operands(call: &Application, takes: usize, mark: &mut impl FnMut(&SyntaxNode, Mark)) {
    for i in 0..call.args.len() {
        let Some(arg) = call.arg(i) else { continue };
        let lists = matches!(
            (call.word(), i, takes),
            ("load" | "rload", ..) | ("$" | "save", 0, _) | ("dsave", 1, 2)
        );
        let listed = if lists { items(arg) } else { None };
        for node in listed.unwrap_or_else(|| vec![arg.clone()]) {
            if let Some(given) = operand(call, i, takes, &node) {
                mark(&node, given);
            }
        }
    }
}

/// What `call` does with the symbol `node`, its argument `i` or an item of
/// it: `load` and `rload` read a file, as enumerating over one does, and
/// others take a global [by name](named).
fn operand(call: &Application, i: usize, takes: usize, node: &SyntaxNode) -> Option<Mark> {
    let token = Literal::cast(node.clone())?.token()?;
    let name = token.text().strip_prefix('`')?;
    let loads = i == 0 && matches!(call.word(), "load" | "rload");
    let global = named(call, i, takes, name);
    if loads || (name.starts_with(':') && global == Some((Role::Amend, true))) {
        // `load` rejects a dotted file; `?` makes a dictionary for one,
        // unread.
        let file = name.trim_start_matches(':').rsplit('/').next()?;
        let (name, root) = (SmolStr::new(file), !loads);
        return (!file.is_empty() && !file.contains('.')).then_some(Mark::Loads { name, root });
    }
    let (role, root) = global?;
    Some(Mark::Names(Named {
        value: (call.word() == "set").then(|| Value::of(call.arg(1))),
        ns: root.then(SmolStr::default),
        ..Named::new(within(call, role))
    }))
}

/// The role of the symbol `name`, the argument `i` of `call` or an item of
/// it, if the function, which takes `takes` arguments, takes the global by
/// its name, and whether that is always one in the root:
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
fn named(call: &Application, i: usize, takes: usize, name: &str) -> Option<(Role, bool)> {
    let counts = || {
        let count = call.arg(0).cloned().and_then(Literal::cast);
        count.and_then(|n| n.integer()).is_some_and(|n| n >= 0)
    };
    Some(match (call.word(), i, takes) {
        ("$", 0, 2) if !TYPES.contains(&name) => (Role::Unchecked, true),
        ("set" | "upsert" | "insert", 0, 2) => (Role::Amend, false),
        ("xasc" | "xdesc" | "xkey", 1, 2) | ("!", 0, 4) => (CHANGE, false),
        ("!", 1, 2) if counts() => (CHANGE, false),
        ("cols" | "meta" | "keys" | "fkeys" | "rsave" | ".Q.v" | ".Q.V" | "save", 0, 1)
        | ("?", 0, 4..=6)
        | ("dsave", 1, 2) => (Role::Use, false),
        ("key", 0, 1) => (Role::Unchecked, false),
        (".Q.dpt", 2, 3) | (".Q.dpts", 2, 4) | (".Q.dpft", 3, 4) | (".Q.dpfts", 3, 5) => {
            (Role::Use, true)
        }
        ("?", 0, 2) | (".Q.ens", 2, 3) | (".Q.dpts", 3, 4) | (".Q.dpfts", 4, 5) => {
            (Role::Amend, true)
        }
        ("!", 0, 2) if !call.arg(1).is_some_and(makes_dictionary) => (Role::Unchecked, true),
        _ => return None,
    })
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
pub(super) const OVER_SYM: &[&str] = &[".Q.en", ".Q.dpt", ".Q.dpft", ".Q.hdpf"];

/// The namespace that the command `command` makes current, `\d .ns` or
/// `\d .` without its backslash. A bare `\d` only shows the current one, and
/// `\d.ns` is a shell command: `d` takes its namespace after a blank, and
/// only the first word (`\d .ns x` is `\d .ns`). A newline is no blank: with
/// ` x` on a line q joins to it, the namespace is `.ns` and a newline.
pub(super) fn namespace(command: &str) -> Option<SmolStr> {
    let argument = command_argument(command, 'd')?;
    match argument.split(COMMAND_BLANKS).next()? {
        "." => Some(SmolStr::default()),
        ns if ns.starts_with('.') => Some(SmolStr::new(ns)),
        _ => None,
    }
}
