//! Diagnostics: the parser's errors and warnings, and checks on names and
//! calls, some of which read the other files of the workspace.

use crate::application::{Application, Certainty, call_of, derived, paired};
use crate::binder::{Name, Role, Symbol, untaken_message};
use crate::builtins::{self, in_builtin_namespace};
use crate::columns::{self, Column, name_node};
use crate::config::Config;
use crate::document::Document;
use crate::syntax::{code_range, first_token, lambda_at};
use crate::workspace_index::WorkspaceIndex;
use q_parser::ast::{Binary, Call, Query, is_name, outer};
use q_parser::execution::{compile_order, in_k_line};
use q_parser::{SyntaxElement, SyntaxKind, SyntaxNode, is_reserved};
use std::collections::{HashMap, HashSet};
use std::ptr;
use tower_lsp_server::ls_types::{Diagnostic, DiagnosticSeverity, Range};

/// Every diagnostic on `doc`, reading the other files of `workspace`.
pub fn compute_diagnostics(
    doc: &Document,
    workspace: &WorkspaceIndex,
    config: &Config,
) -> Vec<Diagnostic> {
    syntax_diagnostics(doc)
        .chain(unresolved_reference_warnings(doc, workspace, config))
        .chain(dictionary_dot_warnings(doc, workspace))
        .chain(call_diagnostics(doc, workspace))
        .chain(clause_namespace_warnings(doc, workspace))
        .chain(clause_parameter_warnings(doc, workspace))
        .chain(unassigned_local_errors(doc))
        .collect()
}

/// The parser's errors and warnings on `doc`, which read no other file.
pub fn syntax_diagnostics(doc: &Document) -> impl Iterator<Item = Diagnostic> + '_ {
    let parse = doc.parse();
    let errors = parse.errors.iter().map(|e| (e, DiagnosticSeverity::ERROR));
    let warnings = parse
        .warnings
        .iter()
        .map(|e| (e, DiagnosticSeverity::WARNING));
    errors
        .chain(warnings)
        .map(|(e, severity)| diagnostic(doc, e.offset, e.len, severity, e.message.clone()))
}

fn diagnostic(
    doc: &Document,
    offset: usize,
    len: usize,
    severity: DiagnosticSeverity,
    message: String,
) -> Diagnostic {
    Diagnostic {
        range: Range::new(doc.position_of(offset), doc.position_of(offset + len)),
        severity: Some(severity),
        source: Some("q-ls".into()),
        message,
        ..Default::default()
    }
}

/// Warn on uses of a global whose target ([`Name::target`](crate::binder::Name::target): `t` of `t.c`)
/// is defined neither in this file nor in the workspace nor by the config's
/// `suppress_unresolved`, which names globals defined at run time (`.ns.a`
/// for a bare `a` under `\d .ns`). A name spelled in a built-in
/// namespace (`.z.s`) is q's, as is a word of q's that a `k)` line reads
/// under `\d .q`. A name is also defined when
/// it is a prefix of one at a dot (`.u` and `ab` are namespaces once `.u.x`
/// or `ab.b` exist). A name in a qSQL clause may be the table's column, and
/// a [trapped](Role::Trapped) symbol gives the trap's default, and an
/// [enumeration's](Role::Unchecked) list may be a database's, so none of
/// these is ever unresolved. A symbol names a global of the namespace current
/// where it runs, so one in a lambda may mean the root's, as the caller's.
fn unresolved_reference_warnings<'a>(
    doc: &'a Document,
    workspace: &'a WorkspaceIndex,
    config: &'a Config,
) -> impl Iterator<Item = Diagnostic> + 'a {
    let bindings = doc.bindings();
    bindings.names().iter().filter_map(move |name| {
        let Symbol::Global(qualified) = &name.symbol else {
            return None;
        };
        if name.role.may_fail() {
            return None;
        }
        let text = &doc.text()[name.range];
        let defined =
            |q: &str| workspace.is_defined(doc, q) || config.suppress_unresolved.contains(q);
        let start: u32 = name.range.start().into();
        let in_root = || {
            doc.text()[..start as usize].ends_with('`')
                && defined(text)
                && lambda_at(&doc.parse().syntax(), start).is_some()
        };
        let resolved = name.is_def()
            || in_builtin_namespace(text)
            || builtins::word_in_q(qualified).is_some()
            || matches!(name.target(defined).0, Symbol::Global(t) if defined(&t))
            || in_root()
            || {
                let member = format!("{qualified}.");
                let mut names = bindings
                    .globals()
                    .map(|(n, _)| n)
                    .chain(workspace.all_idents())
                    .chain(config.suppress_unresolved.iter().map(String::as_str));
                names.any(|n| n.starts_with(&member))
            };
        (!resolved).then(|| {
            // An implicit parameter's name, in a lambda that names its own.
            let signed = matches!(text.split('.').next(), Some("x" | "y" | "z"))
                && lambda_at(&doc.parse().syntax(), name.range.start().into())
                    .is_some_and(|l| l.param_slots().is_some());
            let why = if signed {
                ": a lambda with a signature takes only the parameters it names"
            } else {
                ""
            };
            diagnostic(
                doc,
                name.range.start().into(),
                text.len(),
                DiagnosticSeverity::WARNING,
                format!("unresolved reference `{text}`{why}"),
            )
        })
    })
}

/// Warn on `d.k` where every definition of the global `d` it reads holds a
/// value q's dot notation certainly signals on (see `binder::Dot`): it
/// reads only tables and namespaces (not `d:([a:1])`, `d:1!t`, `d:5`), and
/// assigns (`d.k:v`) only into namespaces (not `d:([]a:1 2)` either).
/// Every definition counts, wherever it is, so `d.k:1; d:5` warns though
/// `d` is still a namespace when `d.k:1` runs. In a qSQL clause `d` may be
/// a column (`s.name`, through a foreign key), and a trap handles the error
/// of a [trapped](Role::Trapped) symbol, so neither warns.
fn dictionary_dot_warnings<'a>(
    doc: &'a Document,
    workspace: &'a WorkspaceIndex,
) -> impl Iterator<Item = Diagnostic> + 'a {
    let bindings = doc.bindings();
    bindings.names().iter().filter_map(move |name| {
        if name.role.may_fail() {
            return None;
        }
        let assigning = name.is_def();
        let (target, spelled) = if assigning {
            workspace.head(doc, name)?
        } else {
            workspace.target(doc, name)
        };
        if !matches!(target, Symbol::Global(_)) || target == name.symbol {
            return None;
        }
        let signals = (workspace.every_definition(doc, &target))
            .all(|(d, off)| d.bindings().dot(off).signals(assigning))
            && !workspace.every_change(doc, &target).any(may_key);
        let shown = &doc.text()[spelled];
        signals.then(|| {
            let message = if assigning {
                format!("`{shown}` is not a namespace: dot notation assigns only into namespaces")
            } else {
                format!("`{shown}` is neither a table nor a namespace: dot notation reads only tables and namespaces")
            };
            diagnostic(
                doc,
                name.range.start().into(),
                name.range.len().into(),
                DiagnosticSeverity::WARNING,
                message,
            )
        })
    })
}

/// May the change at `at` in `doc` key a table or take its keys off
/// (`` 0!`d ``), which decides whether dot notation reads it? A query does
/// only by deleting columns; sorting doesn't, but isn't told apart.
fn may_key((doc, at): (&Document, u32)) -> bool {
    let place = name_node(doc, at).and_then(|n| outer(&n));
    let from = place.filter(|p| p.kind() == SyntaxKind::FromClause);
    from.and_then(|f| f.parent()).is_none_or(|q| {
        q.kind() == SyntaxKind::DeleteExpr && Query::cast(q).is_some_and(|q| q.columns().is_some())
    })
}

/// A lambda, by the document holding it and its start.
type LambdaAt<'a> = (&'a Document, u32);

/// The lambdas `function` may be: one written out, or those of a name every
/// definition of which (in the workspace, for a global) assigns a lambda. A
/// function from anything but a lambda is unknown, and see
/// [`is_replaced`]. Only definitions the binder sees count: one
/// that only running the code names (`value "f:…"`, `x set g`) goes unseen,
/// and a name in a qSQL clause may be the table's column.
fn lambdas_named<'a>(
    doc: &'a Document,
    workspace: &'a WorkspaceIndex,
    function: &SyntaxElement,
) -> Option<Vec<LambdaAt<'a>>> {
    if function.kind() == SyntaxKind::Lambda {
        return Some(vec![(doc, function.text_range().start().into())]);
    }
    let token = function.as_token()?;
    let name = (doc.bindings().name_at(token.text_range().start().into()))
        .filter(|n| n.range == token.text_range() && n.role == Role::Use)?;
    // `d.f` reading into a defined `d` calls a member, not `d`.
    let symbol = Some(workspace.target(doc, name).0).filter(|s| *s == name.symbol)?;
    (workspace.every_definition(doc, &symbol))
        .map(|(d, off)| Some((d, d.bindings().def_lambda(off)?)))
        .collect()
}

/// May code replace `function` with any other: is it a member of a namespace
/// that code defines or changes itself (`` .a[`f]:g ``, `.a,:d`,
/// `` update f:g from `.a ``), or a word of q's that code defines in `.q`,
/// where q reads it, or that is on a `k)` line, where most are plain names
/// (the few k reserves too: q-ls checks no k)?
/// It looks in every file, so ask it last.
fn is_replaced(doc: &Document, workspace: &WorkspaceIndex, function: &SyntaxElement) -> bool {
    let reserved = function.as_token().filter(|t| is_reserved(t.text()));
    let global = if let Some(word) = reserved {
        let global = format!(".q.{}", word.text());
        let in_k = word.parent().is_some_and(|n| in_k_line(&n));
        if in_k || workspace.is_defined(doc, &global) {
            return true;
        }
        global
    } else {
        let name = doc.bindings().name_at(function.text_range().start().into());
        let Some(Symbol::Global(global)) = name.map(|n| &n.symbol) else {
            return false;
        };
        global.to_string()
    };
    let mut namespaces = global.match_indices('.').map(|(dot, _)| &global[..dot]);
    namespaces.any(|ns| {
        let changes = |ns: &str| {
            let symbol = Symbol::Global(ns.into());
            workspace.every_change(doc, &symbol).next().is_some()
        };
        workspace.is_defined(doc, ns) || changes(ns)
    })
}

/// The most arguments that `function` takes, and the lambda it is, unless it
/// is [one of q's](builtins::rank), which code may define itself in `.Q`. Of
/// those it may be, the highest rank counts, and of equals, one that reads no
/// `y` or `z` only in a query, as that explains nothing of it.
fn rank_of<'a>(
    doc: &'a Document,
    workspace: &'a WorkspaceIndex,
    function: &SyntaxElement,
) -> Option<(usize, Option<LambdaAt<'a>>)> {
    let word = function.as_token().map_or("", |word| word.text());
    if let Some((_, most)) = builtins::rank(word)
        && !(word.starts_with(".Q.") && workspace.is_defined(doc, word))
    {
        return Some((most, None));
    }
    (lambdas_named(doc, workspace, function)?.into_iter())
        .filter_map(|(d, l)| {
            let bindings = d.bindings();
            Some((bindings.rank(l)?, bindings.untaken_in(l).is_none(), (d, l)))
        })
        .max_by_key(|&(rank, taken, _)| (rank, taken))
        .map(|(rank, _, lambda)| (rank, Some(lambda)))
}

/// A call that gives a function more arguments than it takes.
struct Excess<'a> {
    call: Application,
    /// The function, unless it is one of q's.
    lambda: Option<LambdaAt<'a>>,
    /// The most it takes, called as it is.
    rank: usize,
}

/// The first call that `node`, written as `call`, makes that gives a function
/// more arguments than it takes, however it writes that (`f[1;2]`,
/// `f . (1;2)`, `1 f' 2`, `f/:[1;2]`), not in a trap, which handles the error,
/// nor by an accumulator, which may take a count of steps. Argument slots
/// count as q counts them (`f[]` is one, `f[1;]` two), but a projection waits
/// for them all: `f[1;][1;]` is one whatever `f` takes, as is `f/:[1;;]`.
fn excess<'a>(
    doc: &'a Document,
    workspace: &'a WorkspaceIndex,
    node: &SyntaxNode,
    call: Application,
) -> Option<Excess<'a>> {
    call.calls().into_iter().find_map(|call| {
        let given = call.args.len();
        let pairing = paired(&call.function);
        let own = || pairing.is_none() && own_call(&call).as_ref() == Some(node);
        if given < 2
            || call.trapped
            || call.certainty == Certainty::Accumulator
            || (call.args.iter().any(Option::is_none) && !own())
        {
            return None;
        }
        let function = pairing.as_ref().unwrap_or(&call.function);
        let (rank, lambda) = rank_of(doc, workspace, function)?;
        // `f/:` calls `f` on two, and projects given fewer than `f` takes.
        let (rank, projects) = match pairing {
            Some(_) => (2, given < rank),
            None => (rank, false),
        };
        (given > rank && !projects && !is_replaced(doc, workspace, function)).then_some(Excess {
            call,
            lambda,
            rank,
        })
    })
}

/// The call of `call`'s function by its own brackets: `f[1;]` for the `f`
/// of `f[1;]2`.
fn own_call(call: &Application) -> Option<SyntaxNode> {
    let function = match &call.function {
        SyntaxElement::Node(node) => node.clone(),
        SyntaxElement::Token(word) => word.parent()?,
    };
    outer(&function).filter(|call| call.kind() == SyntaxKind::IndexExpr)
}

/// Is `node` an operator between two arguments, which takes both? Most calls
/// are, and none of [`call_diagnostics`] is about them. `@` and `.` apply one
/// to the other, and a word may be an iterator.
fn is_operation(node: &SyntaxNode) -> bool {
    let verb = Binary::cast(node.clone()).and_then(|b| b.verb_token());
    verb.is_some_and(|v| !is_name(&v) && !matches!(v.text(), "@" | "."))
}

/// What is wrong with how each call uses its function: [`rank_error`] and
/// [`called_projection`], in one walk, as both read every application.
fn call_diagnostics<'a>(
    doc: &'a Document,
    workspace: &'a WorkspaceIndex,
) -> impl Iterator<Item = Diagnostic> + 'a {
    let mut called_projection = called_projection(doc, workspace);
    let root = doc.parse().syntax();
    let calls = root.descendants().filter(|node| !is_operation(node));
    calls.flat_map(move |node| {
        let call = Application::written(&node);
        let projection = iterated(&node, call.as_ref()).and_then(&mut called_projection);
        let rank = call.and_then(|call| rank_error(doc, workspace, &node, call));
        [rank, projection].into_iter().flatten()
    })
}

/// Report `node`, written as `call`, if it gives a function more arguments
/// than it takes ([`excess`]), where q signals `'rank`: an error, but a
/// warning under `'` where the lists may be empty, as it then calls nothing,
/// and for one of q's own with a slot empty (`in[1;2;]`), as q lets most of
/// them wait for it and signals once it is filled. Those it rejects at once
/// (`til[1;]`, `neg[1;]`) get the same warning.
/// The message names a `y` or `z` that its lambda reads only in a query, as
/// that is likely why.
fn rank_error(
    doc: &Document,
    workspace: &WorkspaceIndex,
    node: &SyntaxNode,
    call: Application,
) -> Option<Diagnostic> {
    let found = excess(doc, workspace, node, call)?;
    // `f[1;]2` and `@[f[1;];2]` are reported once, at `f[1;]`.
    let own = own_call(&found.call).filter(|own| own != node);
    let reported = |own| excess(doc, workspace, &own, Application::written(&own)?);
    if own.and_then(reported).is_some() {
        return None;
    }
    let range = Call::cast(node.clone())
        .and_then(|c| c.arg_list())
        .map_or_else(|| code_range(node), |list| list.text_range());
    let Excess { call, lambda, rank } = found;
    let given = call.args.len();
    let projects = lambda.is_none() && call.args.iter().any(Option::is_none);
    let (severity, when) = match call.certainty {
        _ if projects => (
            DiagnosticSeverity::WARNING,
            " when this projection is called",
        ),
        Certainty::UnlessEmpty => (DiagnosticSeverity::WARNING, " unless the lists are empty"),
        _ => (DiagnosticSeverity::ERROR, ""),
    };
    let s = if rank == 1 { "" } else { "s" };
    // Compiling `count[1;2]` signals 'nyi, but `count . 1 2` 'rank.
    let error = match lambda {
        None if rank == 1 => "'rank or 'nyi",
        _ => "'rank",
    };
    let untaken = lambda.and_then(|(of, l)| Some(&of.text()[of.bindings().untaken_in(l)?.range]));
    let why = untaken.map_or_else(String::new, |name| {
        format!(" (`{name}` is read only in a query, so it is no parameter)")
    });
    Some(diagnostic(
        doc,
        range.start().into(),
        range.len().into(),
        severity,
        format!("takes {rank} argument{s}, given {given}: q signals {error}{when}{why}"),
    ))
}

/// Warns on a function given all its arguments before `each`, `peach` or `'`
/// applies the result ([`iterated`]), where its lambda (each one it may be)
/// reads a `y` or `z` only in a query and nothing in the workspace says what
/// that is: it is meant as a projection, awaiting that argument, but q calls
/// it.
/// `` {exec d from x where s=y}[t] each `a`b `` signals `'y`.
fn called_projection<'a>(
    doc: &'a Document,
    workspace: &'a WorkspaceIndex,
) -> impl FnMut(SyntaxNode) -> Option<Diagnostic> + 'a {
    // Whether nothing says what each lambda's name is, by its document and
    // start: many calls may be of one lambda.
    let mut unknowns: HashMap<(*const Document, u32), bool> = HashMap::new();
    // Whether each name may be a column, as some file spells or selects one:
    // asked once, as many lambdas may read it. One that only the lambda's own
    // query makes (`update y:p from x where s=y`) counts too, as in q-lint's
    // `query-only-parameter`, though q reads `y` before making it.
    let mut columns: HashMap<&str, bool> = HashMap::new();
    let mut is_column = move |text: &'a str| {
        *columns.entry(text).or_insert_with(|| {
            let mut docs = workspace.files().map(|(_, d)| d).chain([doc]);
            docs.any(|d| d.bindings().selects(text) || !d.bindings().columns(text).is_empty())
        })
    };
    move |function| {
        let call = Application::of(&function).filter(|a| !a.trapped)?;
        let mut message = None;
        for (of, lambda) in lambdas_named(doc, workspace, &call.function)? {
            let rank = of.bindings().rank(lambda)?;
            if call.args.len() != rank || !call.fills(rank) {
                return None;
            }
            let name = of.bindings().untaken_in(lambda)?;
            let text = &of.text()[name.range];
            let unknown = *unknowns
                .entry((ptr::from_ref(of), lambda))
                .or_insert_with(|| {
                    let made = || {
                        let node = name_node(of, name.range.start().into())?;
                        columns::made(of, workspace, &node, text)
                    };
                    !is_column(text)
                        && !untaken_defined(of, workspace, name)
                        && made().is_some_and(|column| column != Column::Possible)
                });
            if !unknown {
                return None;
            }
            message.get_or_insert_with(|| untaken_message(text, rank));
        }
        let message = message?;
        if is_replaced(doc, workspace, &call.function) {
            return None;
        }
        let range = code_range(&function);
        Some(diagnostic(
            doc,
            range.start().into(),
            range.len().into(),
            DiagnosticSeverity::WARNING,
            format!("runs the function, rather than projecting it: {message}"),
        ))
    }
}

/// What `node`, written as `call` if an application, applies to each item:
/// `f` of `f each x`, `f peach x`, `each[f;x]` or `f'`.
fn iterated(node: &SyntaxNode, call: Option<&Application>) -> Option<SyntaxNode> {
    if let Some((f, iterator)) = derived(node) {
        return (iterator == SyntaxKind::Each).then_some(f);
    }
    let call = call.filter(|call| matches!(call.word(), "each" | "peach"))?;
    call.arg(0).cloned()
}

/// Warn on a bare name in a qSQL clause of a function under `\d .ns` that
/// means the global `.ns.b`: q builds the query when the function runs, so it
/// reads `b` in the namespace current then (root `b`, or `'b`, when called
/// from the root), where the rest of the function reads `.ns.b`. A lambda no
/// global is defined as runs under the `\d` it is written in; a function may
/// be called under it too, but then works nowhere else. The name may be the
/// table's [column](columns::column) instead. Where only data could have
/// that column, a name the clause applies is taken for the global if every
/// definition of it is a function.
fn clause_namespace_warnings<'a>(
    doc: &'a Document,
    workspace: &'a WorkspaceIndex,
) -> impl Iterator<Item = Diagnostic> + 'a {
    let bindings = doc.bindings();
    bindings.names().iter().filter_map(move |name| {
        let Symbol::Global(qualified) = &name.symbol else {
            return None;
        };
        let text = &doc.text()[name.range];
        let start = name.range.start();
        if name.role != Role::Column || qualified == text {
            return None;
        }
        bindings.caller(start.into())?;
        let (target, _) = workspace.target(doc, name);
        let mut definitions = workspace.every_definition(doc, &target).peekable();
        definitions.peek()?;
        let node = name_node(doc, start.into())?;
        let column = text.split('.').next()?;
        let mut applied = || {
            call_of(&node).is_some_and(|call| call.applies(&node))
                && definitions.all(|(d, off)| d.bindings().function(off).is_some())
        };
        let global = match columns::column(doc, workspace, &node, column)? {
            Column::Possible => false,
            Column::Unseen => applied(),
            Column::Never => true,
        };
        global.then(|| {
            diagnostic(
                doc,
                start.into(),
                text.len(),
                DiagnosticSeverity::WARNING,
                format!("a query reads `{text}` in the namespace it runs in: write `{qualified}`"),
            )
        })
    })
}

/// Does the workspace define the global of `name`, one
/// [untaken](crate::binder::Bindings::untaken), here or in the root (the
/// clause reads the namespace it runs in)?
fn untaken_defined(doc: &Document, workspace: &WorkspaceIndex, name: &Name) -> bool {
    let text = &doc.text()[name.range];
    let (Symbol::Global(symbol) | Symbol::Local { name: symbol, .. }) = &name.symbol;
    [symbol, text].iter().any(|g| workspace.is_defined(doc, g))
}

/// Warn on a `y` or `z` that a lambda with no signature reads only in qSQL
/// clauses: q takes no parameter from a clause, so the lambda takes fewer
/// arguments, and the clause reads a column or a global. Silent unless it
/// is surely neither ([`untaken_defined`], [`columns::column`]).
fn clause_parameter_warnings<'a>(
    doc: &'a Document,
    workspace: &'a WorkspaceIndex,
) -> impl Iterator<Item = Diagnostic> + 'a {
    let bindings = doc.bindings();
    bindings.names().iter().filter_map(move |name| {
        let start = name.range.start();
        let rank = bindings.untaken(start.into())?;
        if untaken_defined(doc, workspace, name) {
            return None;
        }
        let node = name_node(doc, start.into())?;
        let column = columns::column(doc, workspace, &node, &doc.text()[name.range])?;
        (column == Column::Never).then(|| {
            diagnostic(
                doc,
                start.into(),
                name.range.len().into(),
                DiagnosticSeverity::WARNING,
                untaken_message(&doc.text()[name.range], rank),
            )
        })
    })
}

/// q compiles code in order ([`compile_order`]) and rejects a lambda
/// (`'a`, when the statement holding it runs) on reaching a use of a local
/// before any `a:`: a read (`{a:a+1}`, `{b:a; a:1}`) or an amend
/// (`{a+:1; a:2}`), even on a path that never runs (`{if[0b; b:a]; a:1}`).
/// Parameters, implicit ones included, are assigned from the start.
fn unassigned_local_errors(doc: &Document) -> impl Iterator<Item = Diagnostic> + '_ {
    let bindings = doc.bindings();
    let mut assigned = HashSet::new();
    compile_order(&doc.parse().syntax())
        .filter(|n| n.kind() == SyntaxKind::IdentExpr)
        .filter_map(move |n| {
            let name = bindings.name_at(first_token(&n)?.text_range().start().into())?;
            if !matches!(name.symbol, Symbol::Local { .. }) {
                return None;
            }
            if matches!(name.role, Role::Param | Role::Declare) {
                assigned.insert(&name.symbol);
                return None;
            }
            (!assigned.contains(&name.symbol) && bindings.implicit(&name.symbol).is_none()).then(
                || {
                    let text = &doc.text()[name.range];
                    diagnostic(
                        doc,
                        name.range.start().into(),
                        text.len(),
                        DiagnosticSeverity::ERROR,
                        format!("local `{text}` is used before it is assigned: q signals '{text}"),
                    )
                },
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Names flagged as unresolved in `src`, in source order.
    fn unresolved(src: &str) -> Vec<String> {
        unresolved_with(src, &Config::default())
    }

    /// Names flagged as unresolved in `src` under `config`, in source order.
    fn unresolved_with(src: &str, config: &Config) -> Vec<String> {
        let doc = Document::new(src.to_string(), 0);
        let diags = compute_diagnostics(&doc, &WorkspaceIndex::default(), config);
        diags
            .into_iter()
            .filter_map(|d| {
                let name = d.message.strip_prefix("unresolved reference `")?;
                Some(name.split('`').next()?.to_string())
            })
            .collect()
    }

    /// `(source, exact unresolved names)`. Cross-file resolution and
    /// loading the config are covered end-to-end in tests/lsp.rs.
    #[rustfmt::skip]
    const UNRESOLVED: &[(&str, &[&str])] = &[
        ("f:{[x] x+y}", &["y"]),
        ("f:{[a] x}", &["x"]), ("f:{z}", &[]),              // implicit only without a signature
        ("k)f:{count x}", &["count"]),                      // k reads most of q's words as names
        ("\\d .q\nk)f:{count nope}", &["nope"]),             // ...which `.q` defines
        ("k)max 1 2", &[]),
        ("`sym?`a; sym,e; .Q.ens[d;t;`e]; d:t:1", &[]),       // an enumeration's list
        ("value`nope; `nope 0; nope", &["nope"]), // the caller's namespace may have it
        ("value(`.nope.f;); eval(`.nope.f;); value enlist[`.nope.g;2]", &[".nope.g"]),
        ("@[cols;`t;0]; .[?;(`u;();0b;());0]; -8!`v; v", &["v"]),
        ("`a xasc`t; `a xdesc`u; `a xkey`v; 1!`w; ![`y;();0b;`a]; t", &["t", "u", "v", "w", "y", "t"]),
        ("@[xasc[`a];`t;0]; .[xasc;(`a;`u);0]; t", &["t"]), // a trap handles it
        (".n.a:1; ![`.n;();0b;enlist`a]; .n.b", &[".n.b"]),
        // A symbol means the global of the namespace its function is called from.
        ("t:1\n\\d .n\nf:{cols`t; `a xasc`t; update a:1 from `t; `u upsert 1; meta`v; t}", &["v", "t"]),
        ("t:1\n\\d .n\ncols`t", &["t"]),
        ("v::system\"d .n\"\nb:1; .n.b", &[".n.b"]),          // a view runs when it is read
        ("cols`t; meta u; key`v; ?[`w;();0b;()]", &["t", "u", "w"]),
        // A query changes a global there is, and defines none, nor a namespace it deletes from.
        ("update a:1 from `t; delete from `u; t", &["t", "u", "t"]),
        (".n.a:1; delete a from `.n; .n.b", &[".n.b"]),
        ("`sym$x:1; `.n.s!0 1; sym", &["sym"]),               // ...often a database's
        (".Q.dpft[`:h;1;`s;`t]; sym", &["t"]), ("`:a/s?`b; s", &[]),
        ("load`:db/s; s; load`:db/t/; t", &["t"]),             // a splayed table's path has no `/`
        ("`a`b?`a; b", &["b"]), ("`:a/s upsert 1; s", &["s"]),
        ("load[(;`a)]; a; peach[`.n.f;0;:;1]", &["a"]),      // q rejects the calls before reading a name
        ("t:([]a:1); select .nope.b from t", &[".nope.b"]),  // `.` starts no column
        ("`.nope.f[]; `.nope.f; `nope[]", &[".nope.f"]),        // only an applied qualified symbol
        ("err:{x}\n@[system;\"d .ns\";{err x}]\nerr", &["err"]),   // the handler is read in the root
        ("@[value;`.nope.f]", &[".nope.f"]),
        (".[value;enlist`.nope.f;0]", &[]),
        ("@[value;`.nope.f;0]", &[]),                           // trapped: q gives the default
        ("@[eval;(`.nope.f;2);{x}]", &[]),
        (".Q.trp[value;`.nope.f;{0}]; .[@;(value;`.nope.f;0)]", &[]),
        (".[@;(value;`.nope.f)]", &[".nope.f"]),
        ("@[value;(`.nope.f;.nope.x);0]", &[".nope.x"]),        // ...but reads the argument first
        ("f:{[x] count x}", &[]),                           // builtin
        ("f:{[t;q] aj0[`time;t;q]}", &[]),                  // reserved builtin
        ("f:{[x] x+1}", &[]),                               // param
        ("f:1; f", &[]),                                    // top-level def
        ("newName: 42", &[]),                               // assignment LHS is a def
        ("f:{t:1; g:{t+1}; g[]}", &["t"]),                  // no closures
        ("select sym, px from t", &["t"]),                  // a clause may read columns; `t` is a name
        ("f:{select from t where a<y}", &["t"]),             // ...a global or a column
        ("t:([]sym:`a;px:1); select sym, px from t", &[]),
        ("evict:{[r] select lastaccess,id,size from cache}", &["cache"]),
        (".q.id .Q.dd .z.s .q .z", &[]),                    // builtin namespaces
        ("\\d .z\nfoo", &["foo"]),                            // ...only spelled out
        (".u.x:1; show .u", &[]),                           // a namespace with members
        ("ab.b:1; show ab", &[]),
        (".qux", &[".qux"]),                                // not the builtin `.q`
        ("show .u", &[".u"]),
        ("t:([]age:1 2); t.age", &[]),                      // a column of global `t`
        ("\\d .ns\nu:([]c:3 4)\nu.c", &[]),
        ("missing.age", &["missing.age"]),
        (".ns:1\n\\d .ns\nr:u", &["u"]),                  // reads only a prefix it spells, not `.ns`
        ("([]zz+1)", &["zz"]),                              // a use inside a table
        ("x:1 2; ([]x+1)", &[]),
        (".ns.t:([]a:1 2); .ns.t.a", &[]),                   // fully qualified
        ("\\d .ns\nt:([]a:1 2)\n\\d .\n.ns.t.a", &[]),
        ("use:.app.cfg", &[".app.cfg"]),
        (".app.cfg:1; use:.app.cfg", &[]),
        ("system \"d .test\"\nval:42\nshow .test.val", &[]),
        ("\\d .cache\ncache:1\n\\d .\nshow .cache.cache", &[]),
        ("\\d .foo\nval:42\n\\d .\nshow val", &["val"]),    // back at root: `val` is `.foo.val`
        ("\\d .cache\ncache:([id:`u#`long$()] )\nfuncs:(`u#`long$())!()\n\\d .\nuse:.cache.cache", &[]),
        ("loadf:loadf0[0b]   /load a file if it hasn't been loaded", &["loadf0"]), // not comment words
    ];

    /// `(suppress_unresolved, source, exact unresolved names)`. An entry
    /// names a global: under `\d .ns` a bare `a` is `.ns.a`, never root `a`.
    #[rustfmt::skip]
    const SUPPRESSED: &[(&[&str], &str, &[&str])] = &[
        (&["a"], "a", &[]),
        (&[".ns.a"], ".ns.a", &[]),
        (&[".ns.a"], "\\d .ns\na", &[]),
        (&[".ns.a"], "\\d .ns\nf:{a}", &[]),
        (&["a"], "\\d .ns\na", &["a"]),                      // root `a` is another name
        (&[".ns.a"], "a", &["a"]),
        (&["t"], "t.c", &[]),                                // a suppressed global is defined
        (&[".ns.t"], "\\d .ns\nt.c", &[]),
        (&[".ns.x"], "key .ns", &[]),                        // ...and makes its namespace
        (&["t"], "u.c", &["u.c"]),
    ];

    /// Dot notation on a global defined only as a keyed table or a
    /// dictionary of atoms signals in q 4.1; on a table or namespace it reads.
    #[rustfmt::skip]
    const DICT_DOT: &[(&str, &[&str])] = &[
        ("d:([a:1;b:2]); d.a", &["d.a"]),
        ("k:([k:1 2] v:3 4); k.v", &["k.v"]),
        ("`d set ([a:1]); d.a", &["d.a"]),
        (".n.d:([a:1]); value`.n.d.a; @[value;`.n.d.a;0]", &[".n.d.a"]), // trapped: q gives the default
        ("\\d .ns\nd:([a:1])\nd.a", &["d.a"]),
        ("t:([]a:1 2); t.a", &[]),
        ("`d set/:(1;([]a:1 2)); d.a", &[]),                // the last row's value stays
        ("set[`d]each(1;([]a:1 2)); d.a", &[]),
        ("@[`.;`d;:;]each(1;([]a:1 2)); d.a", &[]),
        ("`d set/:(([]a:1 2);1); d.a", &["d.a"]),
        ("`d set/:x; d.a", &[]),
        // Keying a table or taking its keys off decides, as deleting them does.
        ("d:([k:1 2]a:3 4); 0!`d; d.a", &[]), ("d:([k:1 2]a:3 4); () xkey`d; d.a", &[]),
        ("d:([k:1 2]a:3 4); @[0!;`d;0]; d.a", &[]),
        ("d:([k:1 2]a:3 4); delete k from `d; d.a", &[]),
        ("d:([k:1 2]a:3 4); update b:1 from `d; delete from `d where a=3; d.a", &["d.a"]),
        ("d:([a:1]); d:([]a:1 2); d.a", &[]),               // not only a dictionary
        ("d:get`:f; d.a", &[]),                             // value unknown
        ("d:([a:1]); @[`.;`d;:;([]a:1 2)]; d.a", &[]),      // functional amend replaces it
        ("d:([a:1]); @[`d;`a;:;1 2]; d.a", &[]),            // ...or changes it
        ("@[`.;`d`e;:;([a:1;b:2])]; d.a", &[]),             // each entry gets an item of it
        ("d:([a:1]); @[`.;`d;:;([b:1])]; d.a", &["d.a"]),   // ...with another dictionary
        ("d.x:1; d.x", &[]),                                // namespace member
        ("([a:1;b:2])", &[]),                               // keys are not names
        ("d:([a:1 2;b:3 4]); d.a", &[]),                    // general list: q reads
        ("d:`a`b!1 2; d.a", &["d.a"]),
        ("d:`a`b!(1;0N); d.a", &["d.a"]),
        ("d:`a`b!(1;0n); d.a", &[]),                        // mixed types
        ("d:([a:1;b:2i]); d.a", &[]),
        ("d:([a:1;b:1+1]); d.a", &[]),                      // computed: unknown
        ("d:([a:1]); d.a", &["d.a"]),
        ("k:1!t; k.a", &["k.a"]),
        ("k:0!t; k.a", &[]),
        ("k:(1)!t; k.a", &["k.a"]),
        ("k:(1!t); k.a", &["k.a"]),
        ("d:(([x:1;y:2])); d.x", &["d.x"]),
        ("(b):([x:1;y:2]); b.x", &["b.x"]),
        ("k:`a xkey t; k.a", &[]),                          // xkey not tracked
        ("k:select a by b from t; k.a", &["k.a"]),
        ("e:exec a by b from t; e.a", &[]),                 // keys and values unknown
        ("d:5; select d.a from t", &[]),                    // in a clause `d` may be a column
        ("`d set `a`b!1 2; d.a", &["d.a"]),
        ("set[`d;`a`b!1 2]; d.a", &["d.a"]),
        ("`t upsert ([a:5;b:6]); t.a", &[]),                // a row, not t's value
        ("`t insert ([a:5;b:6]); t.a", &[]),
        ("t,:([a:5;b:6]); t.a", &[]),
        ("n[`k]:([a:5;b:6]); n.x", &[]),
        ("f:{d::([a:1])}; d.a", &["d.a"]),                  // `::` replaces the global
        ("d:e:([a:1;b:2]); d.a", &["d.a"]),                 // a chained assignment passes its value on
        ("d:(e:([a:1;b:2])); d.a", &["d.a"]),
        ("(d;e):(([a:1;b:2]);1); d.a", &["d.a"]),           // a pattern name gets its item
        ("b:5; b.c", &["b.c"]),                             // a literal is neither
        ("s:\"ab\"; s.x", &["s.x"]),
        ("n:`a`b; n.x", &["n.x"]),
        ("l:{x}; l.x", &["l.x"]),
        // Assigning reads the same way, but a table signals too.
        ("t:([]c:1 2); t.c:1", &["t.c"]),
        ("t:([]c:1 2); t.c+:1", &["t.c"]),
        ("t:([]c:1 2); `t.c set 1", &["t.c"]),
        ("b:5; `b.c set 1", &["b.c"]),
        ("t:([]c:1 2); {t.c:1}[]", &["t.c"]),
        ("\\d .ns\nt:([]c:1 2)\nt.c:1", &["t.c"]),
        (".a.b:5; .a.b.c:1", &[".a.b.c"]),                  // a dotted head
        ("d.a:1; d.a.b:2", &["d.a.b"]),
        ("{b:5; b.c:1}[]", &[]),                            // a local is no head
        ("b:5; b.c:1", &["b.c"]),
        ("d:([a:1;b:2]); d.a:5", &["d.a"]),
        ("k:([k:1 2]v:3 4); k.v:1", &["k.v"]),
        ("s:select from t; s.c:1", &["s.c"]),
        ("e:`a`b!(1;`x); e.c:1", &[]),                     // a namespace takes it
        ("h:`a`b!(1 2;3 4); h.a:5", &[]),
        ("x.y:1", &[]),                                     // no head: a new namespace
        ("t:get`:t; t.c:1", &[]),                           // unknown
    ];

    /// The text each diagnostic on `doc` whose message holds `message` covers.
    fn flagged<'a>(doc: &'a Document, workspace: &WorkspaceIndex, message: &str) -> Vec<&'a str> {
        compute_diagnostics(doc, workspace, &Config::default())
            .iter()
            .filter(|d| d.message.contains(message))
            .map(|d| &doc.text()[doc.offset_of(d.range.start)..doc.offset_of(d.range.end)])
            .collect()
    }

    /// The text of each dot-notation warning on `doc`.
    fn dot_warnings<'a>(doc: &'a Document, workspace: &WorkspaceIndex) -> Vec<&'a str> {
        flagged(doc, workspace, "dot notation ")
    }

    #[test]
    fn dictionary_dot() {
        for (src, warns) in DICT_DOT {
            let doc = Document::new((*src).to_string(), 0);
            let flagged = dot_warnings(&doc, &WorkspaceIndex::default());
            assert_eq!(flagged, *warns, "source {src:?}");
        }
    }

    /// Every definition counts, in any file: `d` warns only if the other
    /// file's definition signals too.
    #[test]
    fn dictionary_dot_across_files() {
        use crate::workspace_index::tests::{index, uri};
        for (other, here, warns) in [
            ("d:([a:1;b:2])", "d:([a:1]); d.a", &["d.a"][..]),
            ("d:([]a:1 2)", "d:([a:1]); d.a", &[]),
            ("d:([]a:1 2)", "d.a:1", &["d.a"]),
            ("0!`d", "d:([k:1 2]a:3 4); d.a", &[]),
        ] {
            let workspace = index(&[("a.q", other), ("b.q", here)]);
            let doc = workspace.get(&uri("b.q")).expect("b.q");
            assert_eq!(dot_warnings(doc, &workspace), warns, "other file {other:?}");
        }
    }

    /// `(source, exact argument lists flagged for too many arguments)`,
    /// each checked against q 4.1 (`'rank`).
    #[rustfmt::skip]
    const RANK: &[(&str, &[&str])] = &[
        ("f:{x}; f[1;2]", &["[1;2]"]),
        ("f:{x+y}; f[1;2]", &[]),
        ("set[`f]each({x};{x+y}); f[1;2]", &[]),            // the last row's value stays
        ("`g`f set'({x+y};{x}); f[1;2]", &["[1;2]"]),
        ("f:{x}; @[`.;`f;:;{x+y}]; f[1;2]", &[]),           // functional amend replaces it
        ("f:{x}; .[`f;();:;{x+y}]; f[1;2]", &[]),
        ("f:{x}; @[`f;0;:;1]; f[1;2]", &[]),                // ...or changes it
        ("f:{x}; .[`f;();:;{x}]; f[1;2]", &["[1;2]"]),     // ...with another of rank 1
        ("f:{x}; @[`.; `f; :; {x}]; f[1;2]", &["[1;2]"]),
        ("@[`.ns;`f;:;{x}]; .ns.f[1;2]", &["[1;2]"]),
        ("f:{x}; @[f;1;{x}]; f[1;2]", &["[1;2]"]),          // a trap changes nothing
        ("f:{z}; f[1;2;3;4]", &["[1;2;3;4]"]),              // implicit: the highest of x, y, z
        ("f:{[a;b]a}; f[1;;3]", &["[1;;3]"]),                // an empty slot is an argument
        ("f:{x}; f[1;]", &["[1;]"]),
        ("f:{[]1}; f[]", &[]),                               // `[]` is one slot either side
        ("f:{[]1}; f[1;2]", &["[1;2]"]),
        ("f:{[a;b;c]a}; f[1;2]", &[]),                       // fewer is a projection
        ("{x}[1;2]", &["[1;2]"]),                            // a lambda called directly
        ("({x})[1;2]", &["[1;2]"]),
        ("f:({x}); f[1;2]", &["[1;2]"]),
        ("f:{{y}x}; f[1;2]", &["[1;2]"]),                    // a nested lambda's y isn't f's
        ("f:{select from t where y>0}; f[1;2]", &["[1;2]"]), // nor is a column
        ("f:{z:1}; f[1;2;3]", &[]),                          // an assigned z is a parameter
        ("`f set {x}; f[1;2]", &["[1;2]"]),
        ("g:{f:{x}; f[1;2]}", &["[1;2]"]),                   // a local
        ("f:{x}; g:{f[1;2]}", &["[1;2]"]),
        ("\\d .ns\nf:{x}\n\\d .\n.ns.f[1;2]", &["[1;2]"]),
        (".a.f:{x}; .a[`f]:{x+y}; .a.f[1;2]", &[]),          // the namespace is changed itself
        (".a.f:{x}; .a,:enlist[`f]!enlist{x+y}; .a.f[1;2]", &[]),
        (".a.f:{x}; update f:{x+y} from `.a; .a.f[1;2]", &[]),
        (".a.f:{x}; ![`.a;();0b;(enlist`f)!enlist{x+y}]; .a.f[1;2]", &[]),
        ("\\d .a\nf:{x}\nupdate f:{x+y} from `.a;\nf[1;2]", &[]),
        (".a.b.f:{x}; update b:enlist[`f]!enlist{x+y} from `.a; .a.b.f[1;2]", &[]),
        (".a.b.f:{x}; .a:d; .a.b.f[1;2]", &[]), (".a.f:{x}; .b.g:1; .a.f[1;2]", &["[1;2]"]),
        ("f:{x}; f:1 2; f[1;2]", &[]),                       // every definition must be a lambda
        ("f:{x}[1]; f[1;2]", &[]),                           // a projection's rank is unknown
        ("f[1;2]", &[]),                                     // undefined
        ("d:{x}; d.f[1;2]", &[]),                            // a member of d, not d
        ("f:{x}; (f)[1;2]", &["[1;2]"]),
        ("f:g:{x}; f[1;2]", &["[1;2]"]),                     // a chained assignment passes its value on
        ("f:(g:{x}); f[1;2]", &["[1;2]"]),
        ("f:g+:{x}; f[1;2]", &[]),                           // ...a compound one computes
        ("{if[not 100h=type x; x:{x}]; x[1;2]}", &[]),      // x is also the parameter
        ("f:{select from y}; f[1;2]", &[]),                  // a table's name is no column
        ("f:{exec y from t}; f[1;2]", &["[1;2]"]),           // a column is no parameter
        ("f:{x}; select b:f[a;c] from t", &[]),              // a callee in a clause may be a column
        ("f:{[(a;b);c] a}; f[1;2;3]", &["[1;2;3]"]),         // a pattern is one slot
        ("f:{[(a;b);c] a}; f[1;2]", &[]),
        ("g:{[f:{x}] f[1;2]}", &[]),                         // f is the argument, {x} its check
        ("(f;g):({x};{y+z}); f[1;2]; g[1;2]", &["[1;2]"]),   // a pattern name gets its item
        ("((f;h);g):(({x};1);{y}); f[1;2]", &["[1;2]"]),
        ("(f:`j;g):(1;{x}); g[1;2]", &["[1;2]"]),
        // q reads its words in `.q`, and as plain names on most `k)` lines.
        ("til[1;2]", &["[1;2]"]), (".q.til:{x+y}; til[1;2]; neg[1;2]", &["[1;2]"]),
        (".q[`til]:{x+y}; til[1;2]", &[]), ("@[`.q;`neg;:;{x+y}]; neg[1;2]", &[]),
        (".Q.dpft[1;2;3;4;5]", &["[1;2;3;4;5]"]), (".Q.dpft:{x}; .Q.dpft[1;2]", &["[1;2]"]), ("`.Q.dpft set f; .Q.dpft[1;2;3;4;5]", &[]),
        ("`.q.asc set {x+y}; asc[1;2]", &[]), ("k)til:{x+y}\nk)til[1;2]", &[]),
        ("\\d .q\nk)aj:{[a;b;c;d]d}\n\\d .\naj[1;2;3;4]", &[]),
        ("(f;g):({x};{y};{z}); f[1;2]", &[]),                // another length: q signals 'length
    ];

    /// `(an application, of g:{x+1} mostly, the text flagged)`.
    #[rustfmt::skip]
    const RANK_FORMS: &[(&str, &[&str])] = &[
        ("g'[1;2 3]", &["[1;2 3]"]), ("1 2 g' 3 4", &["1 2 g' 3 4"]), ("(g')[1;2]", &["[1;2]"]),
        ("1 g/: 2 3", &["1 g/: 2 3"]), ("g\\:[1 2;3]", &["[1 2;3]"]), ("1 2 g': 3", &["1 2 g': 3"]),
        ("1 g/:\\: 2 3", &["1 g/:\\: 2 3"]), ("g'[1 2;]3 4", &["g'[1 2;]3 4"]),
        ("g . (1;2)", &["g . (1;2)"]), (".[g;1 2]", &["[g;1 2]"]), ("value(g;1;2)", &["value(g;1;2)"]),
        // `/:`, `\\:` and `':` give a function two arguments, and project one that awaits more.
        ("{x+y+z}/:[1;1 2;3]", &["[1;1 2;3]"]), ("{x+y}\\:[1 2;1;3]", &["[1 2;1;3]"]), ("{x+y}':[1;1 2;3]", &["[1;1 2;3]"]),
        ("{[a;b;c;d]a}/:[1;2;3]", &[]), ("{[a;b;c;d]a}/:[1;2;3;4]", &["[1;2;3;4]"]), ("{[a;b;c;d]a}'/:[1;2;3]", &[]),
        (".[g/:;(1;2;3)]", &["[g/:;(1;2;3)]"]), ("g/:[;1;][2;3]", &["[2;3]"]), ("g'\\:[1;2;3;4]", &["[1;2;3;4]"]),
        ("{x+y}/:'[1;2;3]", &["[1;2;3]"]), ("{x+y}/:[1;;3]", &[]), ("{x+y}/:[;1;]", &[]),
        ("{[a;b]a}[1][2;3]", &["[2;3]"]), ("g[1;]2", &["[1;]"]), ("g[;1]each 1 2", &["[;1]"]), // once each
        ("@[g[1;];1]", &["[1;]"]), (".[g[1;];1 2]", &["[1;]"]), ("value(g[1;];1;1)", &["[1;]"]),
        ("{[a;b]a}[1][2;]", &[]), ("{[a;b]a}[;1][2;]", &[]), ("{[a;b]a}[1][2;;3]", &[]), // still waiting
        ("{[a;b]a}[1;][1;]2", &["{[a;b]a}[1;][1;]2"]), ("{[a;b]a}[1;2;]", &["[1;2;]"]),
        ("g'[1;]", &[]), ("{[a;b]a}[1;]each 1 2", &[]),    // projections
        ("g'[1 2]", &[]), ("g each 1 2", &[]), ("g . enlist 1", &[]),
        ("g/[3;1]", &[]), ("3 g\\ 1", &[]), ("g'/[1;1]", &[]), // a count of steps
        ("g/:[1;()]", &["[1;()]"]), ("g'/:[();()]", &["[();()]"]), // the outer iterator signals, even so
        (".[g;1 2;{x}]", &[]), (".[g;(1;2);`bad]", &[]),    // a trap
        ("(g .)1 2", &["(g .)1 2"]),
        ("g\\:[()]1", &[]), ("(()g\\:)1", &[]),            // `g\\:` runs on one argument
        // One of q's own.
        ("til[1;2]", &["[1;2]"]), ("in[1;2;3]", &["[1;2;3]"]), ("+[1;2;3]", &["[1;2;3]"]),
        ("(neg)[1;2]", &["[1;2]"]), ("{count[1;2]}", &["[1;2]"]), ("count . 1 2", &["count . 1 2"]),
        ("count'[1 2;3 4]", &["[1 2;3 4]"]), ("(1 in)[1;2]", &["[1;2]"]),
        ("each[g;1;2]", &["[g;1;2]"]), ("over[g;1;2]", &["[g;1;2]"]), ("prior[g;1;2]", &["[g;1;2]"]), ("+/:[1;2;3]", &["[1;2;3]"]), ("![1;2;3;4;5]", &["[1;2;3;4;5]"]),
        ("ssr[\"a\";\"a\";\"b\"]", &[]), ("enlist[1;2;3]", &[]), ("?[1b;1;2]", &[]), ("raze[1;();()]", &[]),
        ("wj[1;2;3;4;5]", &["[1;2;3;4;5]"]), ("ww[1;2;3;4;5;6]", &["[1;2;3;4;5;6]"]), ("<=[1;2;3]", &["[1;2;3]"]),
        ("deltas[1;2;3]", &["[1;2;3]"]), ("(sums)[1;2 3]", &[]), (".[til;1 2;0]", &[]), ("in[1;2]", &[]), ("aj[`a;([]a:1 2)]", &[]),
    ];

    /// `(a projection of one of q's own on more slots than it takes, what
    /// fills it)`: each gets a warning, as q signals only once it is filled.
    #[rustfmt::skip]
    const OVERLONG_PROJECTIONS: &[(&str, &str)] = &[
        ("in[1;2;]", "[3]"), ("in[;1;]", "[2;3]"), ("+[1;;2]", "[3]"), ("abs[1;]", "[2]"), ("neg[1;2;]", "[3]"),
        ("{in[x;1;]}", "[2][3]"), ("![1;2;3;4;]", "[5]"),
    ];

    /// Applications of `g:{x+1}` that q runs, as `'` calls nothing on empty
    /// lists: each gets a warning, as it is wrong for any others.
    const EMPTY_LISTS: &[&str] = &[
        "g'[();()]",
        "() g' ()",
        "g'[0#0;0#0]",
        "g'[();1]",
        "(g/:)'[();()]",
        "g''[enlist();enlist()]",
    ];

    /// `(an application of g:{x+1} under an outer `'`, whether q surely
    /// signals `'rank`)`.
    #[rustfmt::skip]
    const EACH_SURE: &[(&str, bool)] = &[
        ("g'[1 2;3 4]", true), ("1 2 g' 3 4", true), ("g'[1 2;]3 4", true), ("g'[(1;2);enlist[3],4]", false),
        ("g'[1;1]", true), ("g'[(a;b);1 2]", true), ("g'[enlist 1;enlist 2]", true),
        ("g'[a;b]", false), ("g'[1 2;b]", false), ("g'[1 2;1 2 3]", false), // may be empty, or 'length
        ("g''[(();());(();())]", false), ("g'/:[();()]", true),
    ];

    #[test]
    fn each_sure() {
        for (form, sure) in EACH_SURE {
            let doc = Document::new(format!("g:{{x+1}}; a:b:1 2; {form}"), 0);
            let got: Vec<_> =
                compute_diagnostics(&doc, &WorkspaceIndex::default(), &Config::default())
                    .into_iter()
                    .map(|d| (d.message.contains("unless"), d.severity.unwrap()))
                    .collect();
            let severity = if *sure {
                DiagnosticSeverity::ERROR
            } else {
                DiagnosticSeverity::WARNING
            };
            assert_eq!(got, [(!sure, severity)], "{form}");
        }
    }

    #[test]
    fn rank_forms() {
        for (form, want) in RANK_FORMS {
            let doc = Document::new(format!("g:{{x+1}}; {form}"), 0);
            let got = rank_flagged(&doc, &WorkspaceIndex::default());
            assert_eq!(got, *want, "{form}");
        }
        for form in EMPTY_LISTS {
            let doc = Document::new(format!("g:{{x+1}}; {form}"), 0);
            let got: Vec<_> =
                compute_diagnostics(&doc, &WorkspaceIndex::default(), &Config::default())
                    .into_iter()
                    .map(|d| (d.message, d.severity.unwrap()))
                    .collect();
            let message = "takes 1 argument, given 2: q signals 'rank unless the lists are empty";
            assert_eq!(
                got,
                [(message.to_string(), DiagnosticSeverity::WARNING)],
                "{form}"
            );
        }
    }

    #[test]
    fn overlong_projections() {
        let severities = |code: &str| -> Vec<_> {
            let doc = Document::new(code.to_string(), 0);
            compute_diagnostics(&doc, &WorkspaceIndex::default(), &Config::default())
                .into_iter()
                .map(|d| (d.message.contains("when this projection"), d.severity))
                .collect()
        };
        let warning = [(true, Some(DiagnosticSeverity::WARNING))];
        for (form, filled_by) in OVERLONG_PROJECTIONS {
            assert_eq!(severities(form), warning, "{form}");
            let called = format!("({form}){filled_by}");
            assert_eq!(severities(&called), warning, "{called}"); // once
        }
        // q signals at once for these, one written in q and one of k's verbs.
        assert_eq!(severities("til[1;]"), warning);
        assert_eq!(severities("neg[1;]"), warning);
        // As for a lambda.
        let error = [(false, Some(DiagnosticSeverity::ERROR))];
        assert_eq!(severities("{x}[1;]"), error);
    }

    /// q signals `'rank`, or `'nyi` for some of its own, for the `RANK_FORMS`
    /// flagged, the sure ones of `EACH_SURE` and `OVERLONG_PROJECTIONS` once
    /// filled, and not for the `EMPTY_LISTS` or those projections before.
    #[test]
    fn rank_forms_match_q() {
        let Some(q) = q_test_support::q_bin() else {
            return;
        };
        let rows = || {
            let ranks = RANK_FORMS
                .iter()
                .map(|(form, want)| (*form, !want.is_empty()));
            let sure = EACH_SURE.iter().filter(|(_, sure)| *sure);
            let runs = OVERLONG_PROJECTIONS.iter().map(|(form, _)| form);
            let runs = runs.chain(EMPTY_LISTS).map(|form| (*form, false));
            let rows = ranks.chain(sure.copied()).chain(runs);
            let filled = OVERLONG_PROJECTIONS
                .iter()
                .map(|(form, filled_by)| (format!("({form}){filled_by}"), true));
            rows.map(|(form, signals)| (form.to_string(), signals))
                .chain(filled)
        };
        let forms: Vec<String> = rows()
            .map(|(form, _)| {
                let form = q_test_support::qstr(&form);
                format!("-1 string @[{{value x;0b}};{form};{{any x like/:(\"*rank*\";\"nyi\")}}];")
            })
            .collect();
        let script = format!("g:{{x+1}}; a:b:1 2;\n{}", forms.join("\n"));
        let out = q_test_support::run_q(&q, &script).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(out.lines().count(), rows().count());
        for ((form, signals), got) in rows().zip(out.lines()) {
            assert_eq!(got == "1", signals, "{form}");
        }
    }

    /// `(source, the text of each call meant as a projection)`, after
    /// `f:{exec p from x where s=y}`.
    #[rustfmt::skip]
    const CALLED: &[(&str, &[&str])] = &[
        ("f[t]each`a`b", &["f[t]"]), ("f[t]peach`a`b", &["f[t]"]), ("each[f[t];`a`b]", &["f[t]"]),
        ("f[t]'[`a`b]", &["f[t]"]), ("(f t)each`a`b", &["f t"]),
        ("{exec p from x where s=y}[t]each`a`b", &["{exec p from x where s=y}[t]"]),
        ("f each ts", &[]), ("f[t;]each`a`b", &[]), ("f[]each`a`b", &["f[]"]), // `f[t;]` is a rank error
        ("f[t]`a", &[]), ("t f/:`a`b", &[]), ("f[t]/[`a`b]", &[]),
        ("g:{y;exec p from x where s=y}; g[t]each`a`b", &[]), // a projection
        ("y:1; f[t]each`a`b", &[]), ("u:([]y:1 2); f[t]each`a`b", &[]), // a global, a column
        ("{exec y from x}[t]each 0 1", &[]), ("{exec p by y from x}[t]each 0 1", &[]),
        ("f:{exec p from x}; f[t]each 0 1", &[]), ("f:{y;x}; f[t]each 0 1", &[]), // may be another
        (".a.f:f:{exec p from x where s=y}; .a.f[t]each 0 1", &[".a.f[t]"]),
        (".a.f:{exec p from x where s=y}; .a[`f]:g; .a.f[t]each 0 1", &[]),
        ("h:{exec p from t where s=y}; t:select sum y from u; h[1]each 0 1", &[]), // t's column
        ("{update y:p from x where s=y}[t]each 0 1", &[]), // its own, so not surely an argument
        ("{[y]f[t]each y}", &["f[t]"]), ("@[f;t;0]each`a`b", &[]),
    ];

    #[test]
    fn called_projections() {
        use crate::workspace_index::tests::{index, uri};
        let f = "f:{exec p from x where s=y}";
        for (src, want) in CALLED {
            let doc = Document::new(format!("{f}; {src}"), 0);
            let got = flagged(&doc, &WorkspaceIndex::default(), "rather than projecting");
            assert_eq!(got, *want, "{src}");
        }
        // Another file may say that `y` is a column.
        let workspace = index(&[
            ("a.q", &format!("{f}; f[t]each 0 1")),
            ("b.q", "{select y from x}"),
        ]);
        let doc = workspace.get(&uri("a.q")).expect("a.q");
        assert_eq!(
            flagged(doc, &workspace, "rather than projecting"),
            [] as [&str; 0]
        );
        // The function may be in another file.
        let workspace = index(&[("a.q", f), ("b.q", "f[t]each`a`b; f[t;`a]")]);
        let doc = workspace.get(&uri("b.q")).expect("b.q");
        let got: Vec<_> = compute_diagnostics(doc, &workspace, &Config::default())
            .into_iter()
            .map(|d| (d.message, d.severity.unwrap()))
            .filter(|(m, _)| m.contains("read only in a query"))
            .collect();
        let why = "`y` is read only in a query, so it is no parameter";
        assert_eq!(
            got,
            [
                (
                    format!(
                        "runs the function, rather than projecting it: {why}: this lambda takes 1 argument"
                    ),
                    DiagnosticSeverity::WARNING
                ),
                (
                    format!("takes 1 argument, given 2: q signals 'rank ({why})"),
                    DiagnosticSeverity::ERROR
                ),
            ]
        );
    }

    /// `(source, the text of each return warning)`: a return outside a
    /// lambda on a path q may skip. One q always runs is a parse error
    /// (`RETURNS` in q-parser's `tests/snapshots/expressions.rs`).
    #[rustfmt::skip]
    const RETURN_WARNINGS: &[(&str, &[&str])] = &[
        ("if[0b;:2]", &[":2"]), ("$[0b;:2;3]", &[":2"]), ("$[1b;3;:2]", &[":2"]),
        ("do[0;:1]", &[":1"]), ("while[0b;:1]", &[":1"]),
        ("if[1b;if[0b;:1]]", &[":1"]),
        ("a::(:1)", &[":1"]), ("a::1+(:1)", &[":1"]),                 // a view's body
        ("a.b::(:1)", &[":1"]), ("a:: (:1)", &[":1"]),
        ("/ c\na::1;:2", &[":2"]), ("x:1 / c\na::1;:2", &[":2"]),      // past a comment
        ("a::1;:2", &[":2"]),
        ("a::(:1)\n ;:2", &[":1", ":2"]), ("a::1\n ;b::(:1)", &[":1"]),  // an indented line continues it
        ("a::(:1)\n  ;b:2;:3", &[":1", ":3"]), ("a::1;if[1b;:2]", &[":2"]),             // ...to the line's end
        ("x:1;a::(:1)", &[]), ("(a)::(:1)", &[]), ("b:a::(:1)", &[]),  // no view: an error
        ("\\d .ns\na::(:1)\n\\d .", &[":1"]),
        ("{[]if[0b;:1]}[]", &[]), ("{:1}[]", &[]), ("{d::(:1)}", &[]),  // in a lambda
        (":1", &[]), ("$[0b;:1]", &[]), (".ns.f::(:1)", &[]),          // always run: an error
        ("e[0]::(:1)", &[]),
        ("if[0b;x+ :y]", &[]),                                         // the parser's
    ];

    #[test]
    fn return_warnings() {
        for (src, want) in RETURN_WARNINGS {
            let doc = Document::new((*src).to_string(), 0);
            let got = flagged(
                &doc,
                &WorkspaceIndex::default(),
                "a return outside a lambda",
            );
            assert_eq!(got, *want, "source {src:?}");
        }
    }

    /// `(source, the text of each warning on a word with the type letter
    /// `s`)`: q runs the literal it ends as names, not a symbol.
    #[rustfmt::skip]
    const NAME_WORDS: &[(&str, &[&str])] = &[
        ("1s", &["1s"]), ("x -1s", &["-1s"]), ("x-1s", &["1s"]), ("1 2s", &["1 2s"]),
        ("(1s;2s)", &["1s", "2s"]), ("f[1h 2s]", &["1h 2s"]),
        ("1s 2c", &[]), ("1c", &[]), ("`1", &[]),                     // a char vector, a symbol
    ];

    #[test]
    fn name_word_warnings() {
        for (src, want) in NAME_WORDS {
            let doc = Document::new((*src).to_string(), 0);
            let got = flagged(&doc, &WorkspaceIndex::default(), "type letter `s`");
            assert_eq!(got, *want, "source {src:?}");
        }
    }

    /// What each row of `CLAUSE_PARAMETERS` follows.
    const PARAMETER_SETUP: &str = "t:([]s:`a`b;p:1 2); g:{([]s:`a`b;p:1 2)}\n";

    /// `(a lambda, its rank in q, the names warned on)`.
    #[rustfmt::skip]
    const CLAUSE_PARAMETERS: &[(&str, usize, &[&str])] = &[
        ("{exec p from t where s=y}", 1, &["y"]),            // the code makes the whole table
        ("{select from t where s=y,p>z}", 1, &["y", "z"]),
        ("{select from t where p within(y;z)}", 1, &["y", "z"]),
        ("{select s,p*y by z from t}", 1, &["y", "z"]),
        ("{update p:y from t}", 1, &["y"]),
        ("{exec p from x where s=y}", 1, &[]),               // data may have the column
        ("{select p*y by z from x}", 1, &[]),
        ("{select from x where s in exec s from t where p=y}", 1, &[]),  // `t` may be a column
        ("{y;exec p from t where s=z}", 2, &["z"]),
        ("{y;exec p from t where s=y}", 2, &[]),             // read outside the clause too
        ("{z;exec p from t where s=y}", 3, &[]),
        ("{select[z] from t where s=y}", 3, &[]),            // the row count is no clause
        ("{select from y where s=y}", 2, &[]),
        ("{[x]exec p from t where s=y}", 1, &[]),            // a signature says the rank
        ("{exec p from t where s={y}[1;2]}", 1, &[]),        // its own lambda's
    ];

    /// The names warned on as read only in a query, and the rank given.
    fn clause_parameters(src: &str) -> Vec<(String, String)> {
        let doc = Document::new(src.to_string(), 0);
        let diags = clause_parameter_warnings(&doc, &WorkspaceIndex::default()).collect::<Vec<_>>();
        diags
            .iter()
            .map(|d| {
                let words: Vec<&str> = d.message.split([' ', '`']).collect();
                let rank = words[words.len() - 2];
                (words[1].to_string(), rank.to_string())
            })
            .collect()
    }

    #[test]
    fn clause_parameter() {
        use crate::workspace_index::tests::{doc, index};
        for (lambda, rank, want) in CLAUSE_PARAMETERS {
            let want: Vec<(String, String)> = want
                .iter()
                .map(|n| (n.to_string(), rank.to_string()))
                .collect();
            assert_eq!(
                clause_parameters(&format!("{PARAMETER_SETUP}{lambda}")),
                want,
                "{lambda}"
            );
        }
        // A global or a column of that name may be what is meant.
        for src in [
            "y:1; {exec p from t where s=y}",
            "\\d .n\nt:([]s:`a`b;p:1 2); f:{exec p from t where s=y}\n\\d .\ny:1",
            "\\d .n\nt:([]s:`a`b;p:1 2); f:{exec p from t where s=y}; y:1",
            "f:{exec p from t where s=y}; u:([]y:1 2)",
            "exec p from t where s=y",
        ] {
            assert_eq!(
                clause_parameters(&format!("{PARAMETER_SETUP}{src}")),
                [],
                "{src}"
            );
        }
        let d = doc(&format!("{PARAMETER_SETUP}{{exec p from t where s=y}}"));
        for (other, want) in [("y:1", 0), ("update y:s+p from `t", 0), ("w:1", 1)] {
            let other = index(&[("o.q", other)]);
            assert_eq!(clause_parameter_warnings(&d, &other).count(), want);
        }
    }

    /// q gives each `CLAUSE_PARAMETERS` lambda its row's rank.
    #[test]
    fn clause_parameter_matches_q() {
        let rows = CLAUSE_PARAMETERS;
        let ranks: Vec<String> = (rows.iter())
            .map(|(lambda, ..)| format!("-1 string count(value {lambda})1;"))
            .collect();
        let Some(q) = q_test_support::q_bin() else {
            return;
        };
        let out = q_test_support::run_q(&q, &ranks.join("\n")).unwrap_or_else(|e| panic!("{e}"));
        let got: Vec<&str> = out.lines().collect();
        let want: Vec<String> = rows.iter().map(|(_, rank, _)| rank.to_string()).collect();
        assert_eq!(got, want);
    }

    /// What each row of `CLAUSE_READS` follows.
    const CLAUSE_SETUP: &str = "\\d .n\nk:5; c:6; i:7; date:8; fn:{x+1}; fa:{x+1}/; n.k:5; kt:([a:1 2]b:3 4)\nt:([]a:1 2;b:3 4); w:([]c:1 2); r:([]a:1 2;b:3 4)\n";

    /// `(source, the global each warning on a clause read names)`, under
    /// `\d .n` with the globals of `CLAUSE_SETUP`. Each was checked in q 4.1:
    /// `.n.f 1` called from the root signals the name (`'k`), or runs.
    #[rustfmt::skip]
    const CLAUSE_READS: &[(&str, &[&str])] = &[
        ("f:{select from t where a=k}", &["k"]),
        ("f:{select from t where a=.n.k}", &[]),              // qualified
        ("f:{select from t where a=b}", &[]), ("f:{select b from t}", &[]),
        ("f:{select z:k from t}", &["k"]), ("f:{exec k from t}", &["k"]),
        ("f:{update z:k from t}", &["k"]), ("f:{delete from t where a=k}", &["k"]),
        ("f:{select a by b+k from t}", &["k"]), ("f:{select[1;>k] from t}", &["k"]),
        ("f:{select from t where a=n.k}", &["n.k"]),
        ("f:{select z:(k) from (t)}", &["k"]),
        ("f:{select from[1;t] where a=k}", &["k"]),
        ("f:{select[k] from t}", &[]), ("f:{select from t where a in {x+k}each a}", &[]), // compiled
        ("f:{k:1; select from t where a=k}", &[]), ("f:{[k] select from t where a=k}", &[]), // a local
        ("f:{select i from t}", &[]),                          // the row number
        ("b:9; f:{select from t where a=b}", &[]),             // a column sharing its name
        ("{select from t where a=k}[]; f:{1}", &[]),           // runs under `\d .n`
        ("z:select from t where a=k; f:{1}", &[]),
        ("f:{g:{select from t where a=k}; g[]}", &["k"]),       // runs when `f` does
        ("f:{select from kt where a=k}", &["k"]), ("f:{select from kt where a=b}", &[]),
        // A query reads no column of the one around it, nor do its `from`'s columns count.
        ("f:{select from t where a in exec c from .n.w where c=k}", &["k"]),
        ("f:{select from t where a in exec a from r}", &["r"]),
        // A table computed from one the code makes.
        ("f:{select from (select z:a from t) where z=k}", &["k"]),
        ("f:{select from (select a+b,neg a from t) where b=k}", &["k"]),
        ("f:{select from (delete a from t) where b=k}", &["k"]),
        ("f:{select from (0!1!`a xasc 1#t) where a=k}", &["k"]),
        ("f:{select from (t upsert r) where a=k}", &["k"]), ("f:{select from (t,r) where a=k}", &["k"]),
        ("f:{select from (t lj kt) where a=k}", &["k"]),
        ("f:{u:t; u:select from u; select from u where a=k}", &["k"]),
        ("t:update z:1 from t; t[`z]:2; `t insert t; t,:t; f:{select from t where a=k}", &["k"]),
        // One that has the column, however it was added.
        ("f:{select from (select k:a from t) where k=1}", &[]), ("f:{select from (select by k:a from t) where k=1}", &[]),
        ("f:{k:a:1 2; u:([]k); select from u where k=1}", &[]),
        ("t:update k:1 from t; f:{select from t where k=1}", &[]),
        ("update k:1 from `t; f:{select from t where k=1}", &[]),
        ("t[`k]:1 2; f:{select from t where k=1}", &[]), ("t:t,'([]k:1 2); f:{select from t where k=1}", &[]),
        ("@[`t;;:;][`$\"k\";1 2]; f:{select from t where k=1}", &[]), // a projection given the rest
        ("@[`t;`k;:;1 2]; f:{select from t where k=1}", &[]), ("@[`.n.t;`k;:;1 2]; f:{select from t where k=1}", &[]),
        ("`a xasc`t; `b xdesc`t; f:{select from t where a=k}", &["k"]),
        ("![`t;();0b;(enlist`$\"k\")!enlist`a]; f:{select from t where a=k}", &[]), // ...by a computed name
        ("![;();0b;(enlist`$\"k\")!enlist`a]`t; f:{select from t where a=k}", &[]),
        (".[`.n;(`t;`k);:;3 4]; f:{select from t where k=1}", &[]), (".n[`t;`k]:1 2; f:{select from t where k=1}", &[]),
        (".n[`t]:([]a:1 2;k:1 2); f:{select from t where k=1}", &[]),
        ("t:([]a:();b:()); t:t,([]k:1 2); f:{select from t where k=1}", &[]),   // an empty table takes others
        ("t:([]a:();b:()); t:t,`a`b`k!1 2 3; f:{select from t where k=1}", &[]),
        ("g:{update k:1 from x}; g`.n.t; f:{select from t where k=1}", &[]),    // through a function
        ("g:{![x;();0b;enlist[`k]!enlist 1]}; g`.n.t; f:{select from t where k=1}", &[]),
        ("t:`a`k xcol t; f:{select from t where k=1}", &[]),
        ("\\d .\nt:([]a:1 2;k:1 2)\n\\d .n\nf:{select from `t where k=1}", &[]), // the root's `t`
        // A function's name applied, where the code doesn't say what the table has.
        ("f:{u:t,'w; update z:fn[a] from u}", &["fn"]), ("f:{u:t,'w; update z:fn each a from u}", &["fn"]),
        ("f:{u:t,'w; update z:fa[a;b] from u}", &["fa"]),
        ("f:{u:t,'w; update fn:fn a from u}", &["fn"]),          // reads it before making the column
        // ...but a column of that name is indexed, as one made in the `from` is.
        ("f:{exec fn iasc a from reverse update fn:a from .n.t}", &[]), ("f:{exec fn 0 from distinct ([]fn:1 2)}", &[]),
        ("f:{exec fn 0 from `a`fn xcol .n.t}", &[]), ("f:{exec fn 0 from {update fn:a from x}t}", &[]),
        ("f:{exec fn 0 from t,'select fn:a from t}", &[]), ("g:{[fn]([fn;a:1])}; f:{exec fn 0 from enlist g 3}", &[]),
        ("c:{x+1}; f:{exec c where t=\"j\" from meta t}", &[]),
        ("update 3+4 from `t; .n.x:5; f:{[p] select from t where a=x}", &[]),
        ("e:([]k:1 2); .[`.n.t;();{x,'y};e]; f:{select from .n.t where a=k}", &[]),
        ("b:{x+1}; f:{u:t lj kt; select z:b where a=1 from u}", &[]),
        ("fn:{x+1}; f:{u:t,'w; u:update fn:a from u; exec fn iasc a from u}", &[]),
        ("fn:{x+1}; f:{u:select fn from update fn:a from t,'w; exec fn@0 from u}", &[]),
        ("k:@[value;`k;5]; f:{select from t where a=k}", &["k"]), // the symbol names the global
    ];

    /// `(source, the names warned on)` for what `CLAUSE_READS`' q check can't
    /// show: reads that q may or may not signal on, as the code doesn't say
    /// what columns the table has.
    #[rustfmt::skip]
    const UNKNOWN_TABLES: &[(&str, &[&str])] = &[
        ("f:{[t] select from t where a=k}", &[]), ("f:{select from x where a=k}", &[]),
        ("f:{[t] update z:fn a from t}", &["fn"]), ("f:{[t] update z:k a from t}", &[]),
        ("f:{[t] select fn from t}", &[]), ("f:{[t] update z:a fn b from t}", &["fn"]),
        ("fn:1 2; f:{[t] update z:fn a from t}", &[]),          // not every definition
        ("f:{select from g t where a=k}", &[]), ("f:{select from missing where a=k}", &[]),
        ("f:{select from t.a where a=k}", &[]), ("f:{select from 5 where a=k}", &[]),
        ("f:{select from (exec a,b from t) where a=k}", &[]),
        ("f:{select from (`a`b!t) where a=k}", &[]), ("f:{select from (t lj g) where a=k}", &[]),
        ("f:{select from (t+1) where a=k}", &[]),
        ("u:select from u; f:{select from u where a=k}", &[]),  // only from itself
        ("t:update z:1 from u; u:select from u; f:{select from t where a=k}", &[]), // ...or through one
        ("u,:t; f:{select from u where a=k}", &[]),
        ("`u set t; f:{select from u where a=k}", &[]),
        ("t:get`:t; f:{select from t where a=k}", &[]),
        ("f:{select from `t where a=k}", &[]), ("f:{select from `.n.t where a=k}", &["k"]),
        (".[`t;();g;u]; f:{select from t where a=k}", &[]),     // an amend may give it any
        ("f:{select from t where a=k}\n\\d .\nk:1", &["k"]),    // q reads root `k`
        ("z:`k; f:{select from t where a=k}", &[]),             // any code may name a column so
        ("f:{select from t where a=date}", &[]),                // a partition's field
        ("f:{select from t where a=nope}", &[]),                // `.n.nope` isn't defined
        ("a::select from t where b=k", &[]),                    // a view reads the root
        ("\\d .\nk:5\nf:{select from .n.t where a=k}", &[]),     // so does the root's function
    ];

    /// The names warned on in a clause of `row`, after `CLAUSE_SETUP`.
    fn clause_reads(row: &str) -> Vec<String> {
        let doc = Document::new(format!("{CLAUSE_SETUP}{row}"), 0);
        let got = flagged(&doc, &WorkspaceIndex::default(), "a query reads ");
        got.into_iter().map(String::from).collect()
    }

    #[test]
    fn clause_namespace() {
        for (row, want) in CLAUSE_READS.iter().chain(UNKNOWN_TABLES) {
            assert_eq!(clause_reads(row), *want, "row {row:?}");
        }
    }

    /// A table followed through too many others is unknown.
    #[test]
    fn clause_namespace_through_many_tables() {
        for (tables, want) in [(50, &["k"][..]), (200, &[])] {
            let chain: Vec<_> = (1..tables).map(|i| format!("t{i}:t{}", i - 1)).collect();
            let last = tables - 1;
            let row = format!(
                "t0:t; {}; f:{{select from t{last} where a=k}}",
                chain.join("; ")
            );
            assert_eq!(clause_reads(&row), want, "{tables} tables");
        }
    }

    /// The table's definitions, and what changes it, may be in any file.
    #[test]
    fn clause_namespace_across_files() {
        use crate::workspace_index::tests::{index, uri};
        let here = "\\d .n\nk:5\nf:{select from .s.t where a=k}";
        for (other, warns) in [
            (".s.t:([]a:1 2)", &["k"][..]),
            (".s.t:([]k:1 2)", &[]),
            (".s.t:([]a:1 2); update k:1 from `.s.t", &[]),
            (".s.t:([]a:1 2); g:{update k:1 from x}", &[]),
            (".s.t:([]a:1 2); ![`.s.t;();0b;x]", &[]),
            ("", &[]),
        ] {
            let workspace = index(&[("a.q", other), ("b.q", here)]);
            let doc = workspace.get(&uri("b.q")).expect("b.q");
            let got = flagged(doc, &workspace, "write `.n.k`");
            assert_eq!(got, warns, "other file {other:?}");
        }
    }

    /// q 4.1 signals the name flagged in each `CLAUSE_READS` row when the root
    /// calls its function, or runs it if there is none.
    #[test]
    fn clause_namespace_matches_q() {
        let Some(q) = q_test_support::q_bin() else {
            eprintln!("skipping: no q binary (set Q_BIN)");
            return;
        };
        for (row, flagged) in CLAUSE_READS {
            let script =
                format!("{CLAUSE_SETUP}{row}\n\\d .\n-1 @[{{.n.f 1;\"ok\"}};0;{{\"'\",x}}];");
            let stdout = q_test_support::run_q(&q, &script).unwrap_or_else(|e| panic!("{e}"));
            let want = flagged.first().map_or("ok".into(), |n| format!("'{n}"));
            assert_eq!(stdout.trim(), want, "row {row:?}");
        }
    }

    /// `(source, the text of each local used before it is assigned)`, each
    /// checked against q 4.1: q signals `'a` defining the lambda, or not.
    #[rustfmt::skip]
    const UNASSIGNED: &[(&str, &[&str])] = &[
        ("a:10; {a:a+1}", &["a"]),                           // not the global
        ("{b:a;a:1;b}", &["a"]), ("{a+a:1}", &[]),              // right to left
        ("{f[a;a:1]}", &[]), ("{f[a:1;a]}", &["a"]),            // arguments too
        ("{(a;a:1)}", &[]), ("{(a:1;a)}", &["a"]),
        ("{`a`b!(a:1;a)}", &["a"]), ("{f[a:1][a]}", &["a"]), ("{(a:1)a}", &["a"]),
        ("{a:1 f/a}", &["a"]), ("{.[f;(a:1;a)]}", &["a"]),
        ("{if[1b;a:1;b:a]}", &[]), ("{if[1b;b:a;a:1]}", &["a"]), // a control word: left to right
        ("{if[a:1;a]}", &[]), ("{$[1b;b:a;a:1]}", &["a"]), ("{$[a:1;a;0]}", &[]),
        ("{do[2;b:a;a:1]}", &["a"]), ("{while[0b;a:1;b:a]}", &[]),
        ("{$[1b;[a:1;a];0]}", &[]), ("{$[1b;[b:a;a:1];0]}", &["a"]), // a block too
        ("{if[1b;[b:a;a:1]]}", &["a"]), ("{1+[a:1;a]}", &["a"]),   // ...not arguments
        ("{$[a:1;a]}", &["a"]),                                // two arguments: a cast
        ("{if'[a;a:1]}", &[]), ("{if'[a:1;a]}", &["a"]),        // ...and a derived one
        ("{if[x;b:a];a:1}", &["a"]), ("{if[x;a:1];a}", &[]),    // compiled, if never run
        ("{a:$[x;a;1]}", &["a"]),
        ("{i:0; while[i<2; s:$[i;s+1;0]; i+:1]; s}", &["s"]),
        ("{a+:1;a:2}", &["a"]), ("{a[0]:1;a:2}", &["a"]),       // an amend uses it
        ("{a::1;a:2}", &["a"]),
        ("{(a;b):(b;1); a}", &["b"]),                          // a pattern assigns each
        ("{([]c:a); a:1}", &["a"]), ("{select from a; a:t}", &["a"]),
        ("{select[a] from t; a:1}", &["a"]),
        ("{select from t where c=a; a:1}", &[]),               // a clause reads nothing yet
        ("{select c by a from t; a:1}", &[]), ("{exec a from t; a:1}", &[]),
        ("{select from t where c in exec c from a;a:1}", &[]), // ...even a query in one
        ("{select from t where c in select[a] from t;a:1}", &[]),
        ("{select from t where c in exec c from a:t;a}", &[]),   // ...nor declares
        ("{select[1;>a] from t; a:1}", &[]), ("{update c:a from t; a:1}", &[]),
        ("{exec c from select from a;a:1}", &["a"]), ("{update c:1 from a; a:1}", &["a"]),
        ("{select from t where {b:a;a:1} c}", &["a"]),         // a lambda in one compiles
        ("{select {b:a;a:1}c from t}", &["a"]),
        ("{y; y:1}", &[]), ("{z:z}", &[]), ("{[b] a:b}", &[]),  // parameters
        ("{f:{a}; a:1}", &[]), ("{a:1; {a}}", &[]),             // a nested lambda's own
        ("{a}", &[]), ("{a+:1}", &[]), ("{a::a}", &[]),         // globals
        ("{c:a.b; a:1}", &[]),
        ("{b:a;a:1}; {b:c;c:1}", &["a", "c"]),
    ];

    #[test]
    fn unassigned_locals() {
        for (src, want) in UNASSIGNED {
            let doc = Document::new((*src).to_string(), 0);
            let got = flagged(&doc, &WorkspaceIndex::default(), "before it is assigned");
            assert_eq!(got, *want, "source {src:?}");
        }
        // q signals only '{: a lambda it can't close never compiles.
        let doc = Document::new("f:{b:a;a:1".to_string(), 0);
        let got = flagged(&doc, &WorkspaceIndex::default(), "before it is assigned");
        assert_eq!(got, Vec::<&str>::new());
    }

    /// q 4.1 defines each `UNASSIGNED` source, or signals `'a` for the
    /// first local flagged in it.
    #[test]
    fn unassigned_locals_match_q() {
        let Some(q) = q_test_support::q_bin() else {
            eprintln!("skipping: no q binary (set Q_BIN)");
            return;
        };
        let defines = |(src, _): &(&str, &[&str])| {
            let s = q_test_support::qstr(src);
            format!("-1 @[{{value x;\"ok\"}};{s};{{\"'\",x}}];")
        };
        let lines: Vec<String> = UNASSIGNED.iter().map(defines).collect();
        let script = format!("a:10;t:([]c:1 2);f:{{x}};x:0b\n{}", lines.join("\n"));
        let stdout = q_test_support::run_q(&q, &script).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(stdout.lines().count(), UNASSIGNED.len(), "{stdout}");
        for ((src, flagged), got) in UNASSIGNED.iter().zip(stdout.lines()) {
            let want = flagged.first().map_or("ok".into(), |n| format!("'{n}"));
            assert_eq!(got, want, "source {src:?}");
        }
    }

    /// The text of each rank warning on `doc`.
    fn rank_flagged<'a>(doc: &'a Document, workspace: &WorkspaceIndex) -> Vec<&'a str> {
        flagged(doc, workspace, "'rank")
    }

    #[test]
    fn rank() {
        for (src, warns) in RANK {
            let doc = Document::new((*src).to_string(), 0);
            assert_eq!(
                rank_flagged(&doc, &WorkspaceIndex::default()),
                *warns,
                "source {src:?}"
            );
        }
        let doc = Document::new("f:{x+y}; f[1;2;3]".to_string(), 0);
        let messages: Vec<_> =
            compute_diagnostics(&doc, &WorkspaceIndex::default(), &Config::default())
                .into_iter()
                .map(|d| d.message)
                .filter(|m| m.contains("'rank"))
                .collect();
        assert_eq!(messages, ["takes 2 arguments, given 3: q signals 'rank"]);
    }

    /// Every definition counts, in any file: the highest rank decides.
    #[test]
    fn rank_across_files() {
        use crate::workspace_index::tests::{index, uri};
        for (other, warns) in [("f:{x+y}", &["[1;2;3]"][..]), ("f:{z}", &[]), ("f:1", &[])] {
            let workspace = index(&[("a.q", other), ("b.q", "f:{x}; f[1;2;3]")]);
            let doc = workspace.get(&uri("b.q")).expect("b.q");
            assert_eq!(rank_flagged(doc, &workspace), warns, "other file {other:?}");
        }
    }

    #[test]
    fn unresolved_references() {
        for (src, want) in UNRESOLVED {
            assert_eq!(unresolved(src), *want, "source {src:?}");
        }
    }

    /// An unresolved `x`, `y` or `z`, or a name under one, in a lambda with
    /// a signature says why: q signals `'x` for `{[a] x}[1]`.
    #[test]
    fn unresolved_implicit_in_a_signed_lambda() {
        let doc = Document::new("f:{[a] x}; g:{y}; h:{[a] y.b}".to_string(), 0);
        let messages: Vec<_> =
            compute_diagnostics(&doc, &WorkspaceIndex::default(), &Config::default())
                .into_iter()
                .map(|d| d.message)
                .collect();
        let why = ": a lambda with a signature takes only the parameters it names";
        assert_eq!(
            messages,
            [
                format!("unresolved reference `x`{why}"),
                format!("unresolved reference `y.b`{why}"),
            ]
        );
    }

    #[test]
    fn suppressed_unresolved() {
        for (names, src, want) in SUPPRESSED {
            let config = Config {
                suppress_unresolved: names.iter().map(ToString::to_string).collect(),
                ..Config::default()
            };
            assert_eq!(unresolved_with(src, &config), *want, "{names:?} on {src:?}");
        }
    }

    /// dbmaint.q is real q: it must produce no unresolved-name false
    /// positives. Wide stack: rowan's recursive `Drop` overflows the default
    /// 2 MB test thread on this file.
    #[test]
    fn unresolved_dbmaint_noise_floor() {
        std::thread::Builder::new()
            .stack_size(8 * 1024 * 1024)
            .spawn(|| {
                let src = include_str!("../../parser/tests/data/real_q/dbmaint.q");
                assert_eq!(unresolved(src), Vec::<String>::new());
            })
            .unwrap()
            .join()
            .unwrap();
    }
}
