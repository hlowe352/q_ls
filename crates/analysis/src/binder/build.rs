//! The walk that records every name, and resolves each once all lambdas'
//! locals are known.

use std::collections::{HashMap, HashSet};

use q_parser::ast::{self, Application, Assign, Dict, Lambda, Place, Table, Target};
use q_parser::execution;
use q_parser::{SyntaxKind, SyntaxNode, SyntaxToken, TextRange};
use smol_str::SmolStr;

use super::namespace::{namespace_change, qualify};
use super::symbols::{applied, named_symbol, unspelled};
use super::value::Value;
use super::{Bindings, Function, Name, Role, Symbol};
use crate::builtins::lookup_doc;
use crate::syntax::{code_range, first_token, in_row_context};

/// A lambda's local names, known once its whole body is walked.
#[derive(Default)]
struct Scope {
    start: u32,
    /// Its signature's slot count, `None` without one.
    slots: Option<usize>,
    locals: HashSet<SmolStr>,
}

impl Scope {
    /// An implicit parameter's position: `x` 1, `y` 2, `z` 3.
    fn implicit(&self, name: &str) -> Option<usize> {
        self.slots
            .is_none()
            .then(|| ["x", "y", "z"].iter().position(|&p| p == name))
            .flatten()
            .map(|i| i + 1)
    }
}

/// Is the name `token`, read in a clause, all of an item that a query
/// selects, groups by or orders by?
fn is_item(token: &SyntaxToken) -> bool {
    let around = token.parent().and_then(|name| ast::outer(&name));
    around.is_some_and(|a| matches!(a.kind(), SyntaxKind::ColumnList | SyntaxKind::OrderClause))
}

/// A name awaiting resolution: whether it is local depends on the rest of
/// its lambda.
struct Pending {
    token: SyntaxToken,
    /// A backtick symbol: always a global; its range skips the tick.
    symbol: bool,
    role: Role,
    lambda: Option<usize>,
    ns: SmolStr,
}

#[derive(Default)]
pub(super) struct Builder {
    lambdas: Vec<Scope>,
    pending: Vec<Pending>,
    /// Assignment targets, by token offset, with their role.
    targets: HashMap<u32, Role>,
    /// What each assignment target that gets a whole new value is given,
    /// by token offset.
    values: HashMap<u32, Value>,
    /// Where each name is spelled as a column's, for [`Bindings::columns`].
    columns: HashMap<SmolStr, Vec<u32>>,
    /// The globals defined where nothing spells them, and where.
    unspelled: Vec<(Symbol, u32)>,
}

impl Builder {
    pub(super) fn run(mut self, root: &SyntaxNode) -> Bindings {
        // Iterative DFS: real q files nest deeper than the default stack.
        enum Step {
            Visit(SyntaxNode),
            /// Leave a lambda, for this namespace unless it is called where
            /// it is written: only a call runs its body.
            Leave(Option<SmolStr>),
        }
        let mut work = vec![Step::Visit(root.clone())];
        let mut stack: Vec<usize> = Vec::new();
        let mut ns = SmolStr::default();
        // The q line the walk is in, by its first thing, whether it is a
        // view's, and the namespace q compiles its lambdas in.
        let (mut line, mut view, mut line_ns) = (None, false, SmolStr::default());
        while let Some(step) = work.pop() {
            let node = match step {
                Step::Leave(outside) => {
                    stack.pop();
                    ns = outside.unwrap_or(ns);
                    continue;
                }
                Step::Visit(node) => node,
            };
            if execution::is_line_statement(&node) {
                let head = execution::line_head(&node);
                if head != line {
                    line = head;
                    // A view's line binds in the root whatever `\d` says: its
                    // name, and its body, which runs when the view is read.
                    view = execution::in_view_line(&node);
                    line_ns = if view { SmolStr::default() } else { ns.clone() };
                }
            }
            if let Some((_, new_ns)) = namespace_change(&node).filter(|_| !view) {
                ns = new_ns;
            }
            let lambda = stack.last().copied();
            // A symbol names a global where it runs, but a lambda's names are
            // compiled before any of its line runs.
            let symbol_ns = if view { &line_ns } else { &ns };
            let name_ns = if lambda.is_some() {
                &line_ns
            } else {
                symbol_ns
            };
            match node.kind() {
                SyntaxKind::Lambda => {
                    let scope = self.lambda(&node);
                    stack.push(scope);
                    let called = Application::of(&node).is_some_and(|(a, place)| {
                        place == Place::Function && a.fills(self.lambdas[scope].slots.unwrap_or(1))
                    });
                    work.push(Step::Leave((!called).then(|| ns.clone())));
                }
                SyntaxKind::BinExpr => {
                    let entry = Assign::cast(node.clone()).filter(Assign::is_entry);
                    let name = entry.and_then(|a| first_token(&a.target()?));
                    self.column(&node, name.iter().map(SyntaxToken::text));
                    self.assignment(&node, lambda);
                }
                SyntaxKind::TableExpr | SyntaxKind::DictExpr => {
                    let names = (Table::cast(node.clone()).map(|t| t.column_names()))
                        .or_else(|| Dict::cast(node.clone()).map(|d| d.key_names()));
                    self.column(&node, names.iter().flatten().map(String::as_str));
                }
                SyntaxKind::IdentExpr | SyntaxKind::Namespace => {
                    self.unspelled(&node, None, symbol_ns);
                    if let Some(token) = first_token(&node).filter(|t| is_name(&node, t)) {
                        let off = token.text_range().start().into();
                        let role = self.targets.get(&off).copied().unwrap_or_else(|| {
                            if in_row_context(&node) && !token.text().starts_with('.') {
                                Role::Column
                            } else {
                                Role::Use
                            }
                        });
                        self.push(token, false, role, lambda, name_ns);
                    }
                }
                SyntaxKind::FileSymbolExpr => {
                    self.unspelled(&node, Application::of(&node).as_ref(), symbol_ns);
                }
                SyntaxKind::LiteralExpr => {
                    let token = first_token(&node).filter(|t| t.kind() == SyntaxKind::Symbol);
                    let symbol = token.as_ref().and_then(|t| t.text().strip_prefix('`'));
                    let application = token.as_ref().and_then(|_| Application::of(&node));
                    self.unspelled(&node, application.as_ref(), symbol_ns);
                    // One q applies or evaluates names a global.
                    let applied = applied(application.as_ref());
                    self.column(&node, symbol.filter(|_| applied.is_none()).into_iter());
                    if let Some(named) = named_symbol(&node, application.as_ref(), applied) {
                        if let Some(value) = named.value {
                            self.values
                                .insert(named.token.text_range().start().into(), value);
                        }
                        let ns = named.ns.unwrap_or_else(|| symbol_ns.clone());
                        self.push(named.token, true, named.role, lambda, &ns);
                    }
                }
                _ => {}
            }
            work.extend(
                execution::run_order(&node)
                    .into_iter()
                    .rev()
                    .map(Step::Visit),
            );
        }
        self.resolve()
    }

    /// Record the global [`unspelled`] finds `node` to define, in `ns` unless
    /// it says another.
    fn unspelled(
        &mut self,
        node: &SyntaxNode,
        application: Option<&(Application, Place)>,
        ns: &SmolStr,
    ) {
        if let Some((name, own)) = unspelled(node, application) {
            let global = Symbol::Global(qualify(&name, own.as_ref().unwrap_or(ns)));
            let at = code_range(node).start().into();
            self.unspelled.push((global, at));
        }
    }

    /// Record `names`, spelled in `node` as columns' may be.
    fn column<'a>(&mut self, node: &SyntaxNode, names: impl Iterator<Item = &'a str>) {
        for name in names {
            let sites = self.columns.entry(SmolStr::new(name)).or_default();
            sites.push(node.text_range().start().into());
        }
    }

    /// Open a lambda scope, recording its parameters' names, which the walk
    /// then records as parameters.
    fn lambda(&mut self, node: &SyntaxNode) -> usize {
        let idx = self.lambdas.len();
        let lambda = Lambda::cast(node.clone());
        let params = lambda.as_ref().and_then(Lambda::params);
        let mut scope = Scope {
            start: node.text_range().start().into(),
            slots: lambda.as_ref().and_then(Lambda::param_slots),
            ..Scope::default()
        };
        for (Target { name, item }, bare) in params.into_iter().flatten() {
            // As `slot:argument` would, unless the slot is the name alone.
            let role = if bare || !(item || name.text().contains('.')) {
                scope.locals.insert(SmolStr::new(name.text()));
                Role::Param
            } else if item {
                Role::Amend
            } else {
                // Given the checked argument: `{[.a.b:{x}] 1}` is `{x}[argument]`.
                self.values
                    .insert(name.text_range().start().into(), Value::default());
                Role::Declare
            };
            self.targets.insert(name.text_range().start().into(), role);
        }
        self.lambdas.push(scope);
        idx
    }

    /// Record the targets of an assignment `BinExpr`; plain `name:` in a
    /// lambda makes the name one of its locals.
    fn assignment(&mut self, bin: &SyntaxNode, lambda: Option<usize>) {
        // In a signature `:` applies a check to the argument (a type, or any
        // function): `{[f:{x}] f}` binds `f` to `{x}[argument]`, an unknown
        // value, not to the lambda. In qSQL row context it assigns nothing:
        // the outermost names a column, and q reads an inner `b:c` as `b`
        // (a column or global) and `c`.
        let Some(assign) = Assign::cast(bin.clone())
            .filter(|a| !a.is_entry() && !ast::in_signature(bin) && !in_row_context(bin))
        else {
            return;
        };
        let op = assign.op();
        // Outside a lambda `::` is `:`.
        let plain = op == SyntaxKind::Colon || (op == SyntaxKind::ColonColon && lambda.is_none());
        for (Target { name: t, item }, value) in assign.bound() {
            // Declaring decides scope (`a:` and `(a;b):` make locals in a
            // lambda; `a[i]:` changes an item of an existing `a`), a
            // different rule from the value it gets (`Assign::bound`).
            let declares = plain && !item;
            let role = if declares { Role::Declare } else { Role::Amend };
            let off = t.text_range().start().into();
            if let Some(idx) = lambda.filter(|_| declares && !t.text().contains('.')) {
                self.lambdas[idx].locals.insert(SmolStr::new(t.text()));
            }
            if op != SyntaxKind::CompoundAssign && !item {
                self.values.insert(off, Value::of(value.as_ref()));
            }
            self.targets.insert(off, role);
        }
    }

    fn push(
        &mut self,
        token: SyntaxToken,
        symbol: bool,
        role: Role,
        lambda: Option<usize>,
        ns: &SmolStr,
    ) {
        self.pending.push(Pending {
            token,
            symbol,
            role,
            lambda,
            ns: ns.clone(),
        });
    }

    /// Resolve every pending name now that all lambdas' locals are known.
    fn resolve(self) -> Bindings {
        let mut out = Bindings {
            columns: self.columns,
            ..Bindings::default()
        };
        for scope in &self.lambdas {
            out.ranks.insert(scope.start, scope.slots.unwrap_or(1));
        }
        // A clause reads an implicit parameter only if the rest of its
        // lambda takes it, so clauses resolve once the rest has set ranks.
        let mut pending = self.pending;
        pending.sort_by_key(|p| p.role == Role::Column);
        for p in pending {
            let skip = u32::from(p.symbol);
            let text = &p.token.text()[skip as usize..];
            let start: u32 = p.token.text_range().start().into();
            let range = TextRange::new((start + skip).into(), p.token.text_range().end());
            let local = p.lambda.filter(|&l| {
                let scope = &self.lambdas[l];
                let taken = |n| p.role != Role::Column || n <= out.ranks[&scope.start];
                p.role == Role::Param
                    || (!p.symbol
                        && !text.contains('.')
                        && (scope.locals.contains(text) || scope.implicit(text).is_some_and(taken)))
            });
            let implicit = local.and_then(|l| self.lambdas[l].implicit(text));
            if let (Some(l), Some(n)) = (local, implicit) {
                let rank = out.ranks.entry(self.lambdas[l].start).or_default();
                *rank = (*rank).max(n);
            }
            let untaken = p.lambda.map(|l| &self.lambdas[l]).filter(|s| {
                p.role == Role::Column && local.is_none() && s.implicit(text).is_some()
            });
            if let Some(scope) = untaken {
                out.untaken.insert(start, scope.start);
                let first = out.untaken_in.entry(scope.start).or_insert(start);
                *first = start.min(*first);
            }
            let symbol = match local {
                Some(l) => Symbol::Local {
                    lambda: self.lambdas[l].start,
                    name: SmolStr::new(text),
                },
                None => Symbol::Global(qualify(text, &p.ns)),
            };
            if p.role == Role::Column && local.is_none() && is_item(&p.token) {
                out.selected.insert(SmolStr::new(text));
            }
            if let Some(n) = implicit {
                out.implicit.insert(symbol.clone(), n);
            }
            if let Some(&value) = self.values.get(&start).filter(|_| p.role.is_def()) {
                out.values.insert(range.start().into(), value);
            }
            if matches!(p.role, Role::Change { .. }) {
                let changes = out.changes.entry(symbol.clone()).or_default();
                changes.push(range.start().into());
            } else if p.role.is_def() {
                out.defs
                    .entry(symbol.clone())
                    .or_default()
                    .push(range.start().into());
            } else if let Symbol::Local { lambda, name } = &symbol
                && matches!(name.as_str(), "x" | "y" | "z")
            {
                // An implicit parameter is defined by its lambda.
                out.defs.entry(symbol.clone()).or_default().push(*lambda);
            }
            out.names.push(Name {
                range,
                role: p.role,
                symbol,
            });
        }
        for (symbol, at) in self.unspelled {
            out.defs.entry(symbol).or_default().push(at);
        }
        for defs in out.defs.values_mut() {
            defs.sort_unstable();
            defs.dedup();
        }
        out.names.sort_by_key(|n| n.range.start());
        out.functions = functions(&out);
        out
    }
}

/// Each lambda a global definition in `bindings` makes a function from,
/// sorted by position, with the function enclosing it.
fn functions(bindings: &Bindings) -> Vec<Function> {
    let mut lambdas: Vec<(TextRange, u32)> = bindings
        .names
        .iter()
        .filter(|n| n.is_def() && matches!(n.symbol, Symbol::Global(_)))
        .filter_map(|n| {
            let def = n.range.start().into();
            Some((bindings.function(def)?, def))
        })
        .collect();
    lambdas.sort_by_key(|&(lambda, def)| (lambda.start(), def));
    lambdas.dedup_by_key(|&mut (lambda, _)| lambda);
    let mut out: Vec<Function> = Vec::with_capacity(lambdas.len());
    // The functions enclosing the current one, innermost last.
    let mut open: Vec<usize> = Vec::new();
    for (lambda, def) in lambdas {
        while open
            .last()
            .is_some_and(|&j| !out[j].lambda.contains_range(lambda))
        {
            open.pop();
        }
        open.push(out.len());
        out.push(Function {
            lambda,
            def,
            parent: open.iter().rev().nth(1).copied(),
        });
    }
    out
}

/// Is `token`, the first token of `node`, a name (not a reserved word, or
/// a column a query or table constructor makes or deletes)? A built-in
/// namespace's member is one: a script may assign it (`.z.pg:{f x}`).
fn is_name(node: &SyntaxNode, token: &SyntaxToken) -> bool {
    let outer = ast::outer(node);
    let deleted = outer.as_ref().is_some_and(|p| {
        p.kind() == SyntaxKind::ColumnList
            && p.parent()
                .is_some_and(|d| d.kind() == SyntaxKind::DeleteExpr)
    });
    let entry = outer
        .and_then(Assign::cast)
        .is_some_and(|a| a.is_entry() && a.target().as_ref() == Some(node));
    ast::is_name(token) && lookup_doc(token.text()).is_none() && !deleted && !entry
}
