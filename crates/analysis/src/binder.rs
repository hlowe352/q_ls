//! Name resolution: one pass over the CST records every name in a document
//! — identifiers, parameters, and backtick symbols naming a table (``from `t``,
//! `` `t upsert x ``) — with its role and the symbol it means. q's rules,
//! each checked against a real q in `binding_oracle`:
//!
//! - A lambda's **rank**, the arguments it takes, is its signature's slot
//!   count (`[]` is one), else the highest of `x`, `y`, `z` among its own
//!   locals ([`Bindings::rank`]).
//! - A name is **local** to a lambda iff it is a parameter, an implicit
//!   `x`/`y`/`z` (no `[...]` list), or the target of a plain `name:` anywhere
//!   in that lambda's body: q fixes locals when a lambda compiles, and a
//!   lambda never sees an enclosing lambda's names.
//! - Every other name is a **global**, qualified by the `\d` namespace in
//!   effect: inside `\d .ns` a bare `a` means `.ns.a` (root `a` is not
//!   visible), a name starting with `.` is absolute, and only a top-level
//!   `name::` assigns the root. A name containing a dot is never local.
//! - `::`, `+:`, `+::` and `a[i]:` amend: they change the local if the name
//!   is one, else the global.
//! - A backtick symbol before `set`, `upsert` or `insert` (or first in
//!   `` set[`a;1] ``) assigns that global; `` `..name `` is a root name.
//! - A qualified symbol q applies reads that global (`` `.ns.f[x] ``,
//!   `` value(`.ns.f;x) ``, see `applied`); an unqualified one reads in
//!   the namespace current where it runs, unknown inside a lambda.
//! - Dot notation reads only globals: a dotted use that is not itself
//!   defined reads into its longest defined prefix at a dot (`t.c` reads
//!   column `c` of `t`; `.ns.t.a` reads `.ns.t`), see [`Name::target`].
//! - A name read in a qSQL clause, the order of `select[n;>c]` included
//!   ([`Role::Column`]), is the table's column if it has one, else the name
//!   as anywhere else in its lambda; one starting with `.` is never a
//!   column. An implicit `y` or `z` read only there is no parameter:
//!   `{select from t where a<y}` takes one argument and reads the global `y`.
//!   A lambda's clause reads a global in the namespace current where it
//!   runs (the query is built then), which q-ls takes to be the lambda's.
//!
//! Builtins and the column names a query or table constructor makes or
//! deletes (`b` of `select b:a from t`, `delete b from t`) are not names.

use std::collections::{HashMap, HashSet};

use q_parser::ast::{
    self, Amend, Apply, Assign, Binary, Call, Dict, Lambda, Literal, Select, Table, Target, unparen,
};
use q_parser::{COMMAND_BLANKS, SyntaxKind, SyntaxNode, SyntaxToken, TextRange, TextSize};
use smol_str::SmolStr;

use crate::builtins::lookup_doc;
use crate::syntax::{first_token, in_row_context, tokens};

/// What a name refers to.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Symbol {
    /// A global, by qualified name (`.ns.f`, or `f` in the root).
    Global(SmolStr),
    /// A local of the lambda starting at byte `lambda`.
    Local { lambda: u32, name: SmolStr },
}

/// How a name occurs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Use,
    Param,
    /// `name:` (or `name::` at top level): declares the name.
    Declare,
    /// `::`, `+:`, `+::`, `a[i]:`: changes an existing local or a global.
    Amend,
    /// A read in a qSQL clause: the table's column if it has one, which
    /// only the table knows, else this symbol.
    Column,
}

impl Role {
    /// Is this occurrence a definition site?
    #[must_use]
    pub fn is_def(self) -> bool {
        matches!(self, Role::Param | Role::Declare | Role::Amend)
    }
}

#[derive(Debug)]
pub struct Name {
    /// The name's text in the source (a symbol's without its backtick).
    pub range: TextRange,
    pub role: Role,
    pub symbol: Symbol,
}

impl Name {
    /// Is this occurrence a definition site?
    #[must_use]
    pub fn is_def(&self) -> bool {
        self.role.is_def()
    }

    /// What this name reads, and the part of it that spells that: the name
    /// itself, unless it is a dotted global use that is not `defined` but
    /// has a [`Name::head`] (`t` of `t.c`, `.ns.t` of `.ns.t.a`).
    /// Definitions may be in other files, hence `defined`.
    pub fn target(&self, defined: impl Fn(&str) -> bool) -> (Symbol, TextRange) {
        if let Symbol::Global(q) = &self.symbol
            && !self.is_def()
            && q.rfind('.').is_some_and(|i| i > 0)
            && !defined(q)
            && let Some(head) = self.head(defined)
        {
            return head;
        }
        (self.symbol.clone(), self.range)
    }

    /// The longest proper prefix of this dotted global, ending at a dot,
    /// that is `defined`, and the part of the name that spells it: the
    /// value dot notation reads or assigns into (`t` of `t.c` and `t.c:1`).
    pub fn head(&self, defined: impl Fn(&str) -> bool) -> Option<(Symbol, TextRange)> {
        let Symbol::Global(q) = &self.symbol else {
            return None;
        };
        let i = q
            .rmatch_indices('.')
            .map(|(i, _)| i)
            .find(|&i| i > 0 && defined(&q[..i]))?;
        let len = self.range.len().checked_sub(TextSize::of(&q[i..]))?;
        Some((
            Symbol::Global(q[..i].into()),
            TextRange::at(self.range.start(), len),
        ))
    }

    /// The part of this name that reads `symbol` ([`Name::target`]), if it
    /// does. Only `symbol` itself or a name extending it at a dot can.
    pub fn reads(&self, symbol: &Symbol, defined: impl Fn(&str) -> bool) -> Option<TextRange> {
        let extends = match (&self.symbol, symbol) {
            (Symbol::Global(q), Symbol::Global(s)) => q
                .strip_prefix(s.as_str())
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('.')),
            (own, _) => own == symbol,
        };
        if !extends {
            return None;
        }
        let (target, range) = self.target(defined);
        (target == *symbol).then_some(range)
    }
}

#[derive(Default)]
pub struct Bindings {
    /// Every name, sorted by position.
    names: Vec<Name>,
    /// Definition offsets of each symbol, sorted.
    defs: HashMap<Symbol, Vec<u32>>,
    /// What each definition that gives a whole new value assigns.
    values: HashMap<u32, Value>,
    /// The rank of each lambda, by its start offset.
    ranks: HashMap<u32, usize>,
    /// Each implicit parameter's position ([`Bindings::implicit`]).
    implicit: HashMap<Symbol, usize>,
    /// Each lambda a global definition makes a function from, sorted by
    /// position.
    functions: Vec<Function>,
}

/// A lambda a global definition makes a function from.
#[derive(Debug)]
struct Function {
    lambda: TextRange,
    /// The first definition making it.
    def: u32,
    /// The index of the function whose lambda encloses this one.
    parent: Option<usize>,
}

/// What the tree says about a value a definition assigns.
#[derive(Clone, Copy, Debug, Default)]
struct Value {
    /// What dot notation certainly does with it ([`Dot::of`]).
    dot: Dot,
    /// It is a lambda, starting here.
    lambda: Option<u32>,
    /// It is a function made from a lambda, through iterators (`{x}/`):
    /// that lambda.
    function: Option<TextRange>,
}

impl Value {
    /// What the tree says about `value`; nothing when it is unknown
    /// (`(a;b)::x`, `` @[`.;`a`b;:;v] ``).
    fn of(value: Option<&SyntaxNode>) -> Self {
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

impl Bindings {
    #[must_use]
    pub fn build(root: &SyntaxNode) -> Self {
        Builder::default().run(root)
    }

    #[must_use]
    pub fn names(&self) -> &[Name] {
        &self.names
    }

    /// The name at byte `offset` (inside it, or just after its last byte).
    #[must_use]
    pub fn name_at(&self, offset: usize) -> Option<&Name> {
        let off = TextSize::try_from(offset).ok()?;
        let i = self.names.partition_point(|n| n.range.start() <= off);
        self.names[..i]
            .last()
            .filter(|n| n.range.contains_inclusive(off))
    }

    /// Definition offsets of `symbol` in this document.
    pub fn defs(&self, symbol: &Symbol) -> &[u32] {
        self.defs.get(symbol).map_or(&[], Vec::as_slice)
    }

    /// Where `symbol` was last defined before `at`, else its next
    /// definition (q reads right to left: `(c:key d) like c`).
    #[must_use]
    pub fn definition(&self, symbol: &Symbol, at: TextSize) -> Option<u32> {
        let defs = self.defs(symbol);
        let at: u32 = at.into();
        defs.iter()
            .rev()
            .find(|&&d| d <= at)
            .or_else(|| defs.iter().find(|&&d| d > at))
            .copied()
    }

    /// What q's dot notation certainly does with the value the definition
    /// at `offset` assigns (`Dot::of`: `d:([a:1])`, `` `d set 1!t ``).
    #[must_use]
    pub fn dot(&self, offset: u32) -> Dot {
        self.values.get(&offset).map_or(Dot::Unknown, |v| v.dot)
    }

    /// The rank of the lambda starting at `lambda`: its signature's slot
    /// count, else the highest implicit parameter it uses (`{z}` takes 3,
    /// `{1}` and `{{y}x}` take 1).
    #[must_use]
    pub fn rank(&self, lambda: u32) -> Option<usize> {
        self.ranks.get(&lambda).copied()
    }

    /// The argument an implicit parameter is (`x` 1, `y` 2, `z` 3, in a
    /// lambda with no signature): named by its position, so another name
    /// is another argument. `None` for any other symbol.
    #[must_use]
    pub fn implicit(&self, symbol: &Symbol) -> Option<usize> {
        self.implicit.get(symbol).copied()
    }

    /// The rank of the lambda the definition at `offset` assigns
    /// (`f:{x+y}`, `` `f set {x} ``), if it assigns one.
    #[must_use]
    pub fn def_rank(&self, offset: u32) -> Option<usize> {
        self.rank(self.values.get(&offset)?.lambda?)
    }

    /// The lambda the definition at `offset` makes a function from
    /// (`f:{x}`, `f:{x}/`, `` `f set {x} ``), if it makes one.
    #[must_use]
    pub fn function(&self, offset: u32) -> Option<TextRange> {
        self.values.get(&offset)?.function
    }

    /// The definition of the global function whose lambda most closely
    /// encloses byte `offset`, the first of several (`f` of `f:g:{x}`);
    /// `None` at the top level. A lambda no global is defined as
    /// (`{x} each y`, a local `g:{x}`) is part of the function around it.
    #[must_use]
    pub fn caller(&self, offset: u32) -> Option<u32> {
        // Lambdas nest, so the one enclosing `offset` is the last to start
        // before it or one of that one's parents.
        let i = self
            .functions
            .partition_point(|f| f.lambda.start() <= offset.into());
        let mut at = i.checked_sub(1);
        while let Some(f) = at.map(|j| &self.functions[j]) {
            if f.lambda.contains(offset.into()) {
                return Some(f.def);
            }
            at = f.parent;
        }
        None
    }

    /// Does the definition at `offset` give its name a whole value (`a:`,
    /// each name of `(a;b):`, `a::`, `` `a set v ``, `` .[`a;();:;v] ``),
    /// rather than change part of it (`a[i]:v`, `a+:1`, `` `a insert x ``)?
    #[must_use]
    pub fn assigns(&self, offset: u32) -> bool {
        self.values.contains_key(&offset)
    }

    /// Globals defined in this document, with their definition offsets.
    pub fn globals(&self) -> impl Iterator<Item = (&str, &[u32])> {
        self.defs.iter().filter_map(|(s, d)| match s {
            Symbol::Global(q) => Some((q.as_str(), d.as_slice())),
            Symbol::Local { .. } => None,
        })
    }
}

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
struct Builder {
    lambdas: Vec<Scope>,
    pending: Vec<Pending>,
    /// Assignment targets, by token offset, with their role.
    targets: HashMap<u32, Role>,
    /// What each assignment target that gets a whole new value is given,
    /// by token offset.
    values: HashMap<u32, Value>,
}

impl Builder {
    fn run(mut self, root: &SyntaxNode) -> Bindings {
        // Iterative DFS: real q files nest deeper than the default stack.
        enum Step {
            Visit(SyntaxNode),
            Switch(SmolStr),
            Leave,
        }
        let mut work = vec![Step::Visit(root.clone())];
        let mut stack: Vec<usize> = Vec::new();
        let (mut ns, root_ns) = (SmolStr::default(), SmolStr::default());
        let mut view = false;
        while let Some(step) = work.pop() {
            let node = match step {
                Step::Leave => {
                    stack.pop();
                    continue;
                }
                Step::Switch(new_ns) => {
                    ns = new_ns;
                    continue;
                }
                Step::Visit(node) => node,
            };
            // q evaluates the arguments, a trap's handler too, before the
            // call that switches.
            work.extend(namespace_change(&node).map(Step::Switch));
            if ast::is_line_statement(&node) {
                view = ast::in_view_line(&node);
            }
            // A view's line binds in the root whatever `\d` says: its name,
            // and its body, which runs when the view is read.
            let ns = if view { &root_ns } else { &ns };
            let lambda = stack.last().copied();
            match node.kind() {
                SyntaxKind::Lambda => {
                    stack.push(self.lambda(&node));
                    work.push(Step::Leave);
                }
                SyntaxKind::BinExpr => self.assignment(&node, lambda),
                SyntaxKind::IdentExpr | SyntaxKind::Namespace => {
                    if let Some(token) = first_token(&node).filter(|t| is_name(&node, t)) {
                        let off = token.text_range().start().into();
                        let role = self.targets.get(&off).copied().unwrap_or_else(|| {
                            if in_row_context(&node) && !token.text().starts_with('.') {
                                Role::Column
                            } else {
                                Role::Use
                            }
                        });
                        self.push(token, false, role, lambda, ns);
                    }
                }
                SyntaxKind::LiteralExpr => {
                    if let Some(named) = named_symbol(&node) {
                        if let Some(value) = named.value {
                            self.values
                                .insert(named.token.text_range().start().into(), value);
                        }
                        let ns = named.ns.unwrap_or_else(|| ns.clone());
                        self.push(named.token, true, named.role, lambda, &ns);
                    }
                }
                _ => {}
            }
            let children: Vec<SyntaxNode> = node.children().collect();
            work.extend(children.into_iter().rev().map(Step::Visit));
        }
        self.resolve()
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
        let mut out = Bindings::default();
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
            let symbol = match local {
                Some(l) => Symbol::Local {
                    lambda: self.lambdas[l].start,
                    name: SmolStr::new(text),
                },
                None => Symbol::Global(qualify(text, &p.ns)),
            };
            if let Some(n) = implicit {
                out.implicit.insert(symbol.clone(), n);
            }
            if let Some(&value) = self.values.get(&start).filter(|_| p.role.is_def()) {
                out.values.insert(range.start().into(), value);
            }
            if p.role.is_def() {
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

/// A backtick symbol that names a global ([`named_symbol`]).
struct NamedSymbol {
    token: SyntaxToken,
    role: Role,
    /// What it is given, when the whole of it is replaced.
    value: Option<Value>,
    /// The namespace it is in, when the code says (`` @[`.ns;`a;…] ``).
    ns: Option<SmolStr>,
}

/// A backtick symbol naming a global, with its role: the table of a qSQL
/// `from` (a use), the first argument of `set`, `upsert` or `insert`, which
/// assign it (`` `t upsert x ``, `` set[`a;1] ``), or a global a
/// [functional amend](amended) changes. For `set`, which replaces the value
/// (`upsert` and `insert` add rows), and an amend that replaces it whole,
/// also the value. `` `. `` and `` `.. `` name no global.
fn named_symbol(lit: &SyntaxNode) -> Option<NamedSymbol> {
    let symbol = Literal::cast(lit.clone())?;
    let name = symbol
        .symbol()
        .filter(|s| !matches!(s.as_str(), "" | "." | ".."))?;
    let token = symbol.token()?;
    if let Some(named) = amended(lit, &token, &name) {
        return Some(named);
    }
    let named = |role, value| NamedSymbol {
        token: token.clone(),
        role,
        value,
        ns: None,
    };
    // Only a qualified symbol names one global wherever it runs.
    if applied(lit) {
        return name.starts_with('.').then(|| named(Role::Use, None));
    }
    // One name: `` `a`b set 3 4 `` defines neither `a` nor `b` in q, and
    // an item of a vector is no operand or argument, so the match rejects it.
    let (verb, value) = match ast::outer(lit)? {
        around if around.kind() == SyntaxKind::FromClause => return Some(named(Role::Use, None)),
        // `` `t verb x ``, `` (`t) verb x ``
        around if around.kind() == SyntaxKind::BinExpr => {
            let bin = Binary::cast(around)
                .filter(|b| b.left().map(|l| unparen(&l)).as_ref() == Some(lit))?;
            (bin.verb()?.into_token()?, bin.right())
        }
        // `` verb[`t;x] ``, with `verb` a name: not `(set 1)[`t]`
        _ => {
            let (call, 0) = Call::of_arg(lit)? else {
                return None;
            };
            (
                call.callee_name()?,
                call.args().into_iter().nth(1).flatten(),
            )
        }
    };
    let set = verb.text() == "set";
    (set || matches!(verb.text(), "upsert" | "insert"))
        .then(|| named(Role::Amend, set.then(|| Value::of(value.as_ref()))))
}

/// Is the symbol `lit` applied, which reads the global it names? It is
/// the function of an application (`` `f[x] ``, `` `f x ``, `` `f@x ``,
/// `` `f . x ``, `` @[`f;x] ``, `` .[`f;x] ``), or what `value`, `get`,
/// `eval` or `reval` evaluates: the symbol (`` value `f ``) or the first
/// item of a list (`` value(`f;x) ``).
fn applied(lit: &SyntaxNode) -> bool {
    let evaluated = |n: &SyntaxNode| word(sole_function(n), &["value", "get", "eval", "reval"]);
    let first = |list: &SyntaxNode| ast::slots(list)[0].as_ref().map(unparen).as_ref() == Some(lit);
    ast::outer(lit).is_some_and(|around| match around.kind() {
        SyntaxKind::IndexExpr => Call::cast(around).and_then(|c| c.callee()).as_ref() == Some(lit),
        SyntaxKind::ApplyExpr => {
            Apply::cast(around).and_then(|a| a.callee()).as_ref() == Some(lit) || evaluated(lit)
        }
        SyntaxKind::BinExpr => {
            Binary::cast(around).is_some_and(|b| {
                b.left().map(|l| unparen(&l)).as_ref() == Some(lit)
                    && b.verb()
                        .is_some_and(|v| matches!(v.to_string().as_str(), "@" | "."))
            }) || evaluated(lit)
        }
        SyntaxKind::ArgList => {
            Call::of_arg(lit).is_some_and(|(call, i)| {
                i == 0 && call.args().len() == 2 && word(call.callee(), &["@", "."])
            }) || evaluated(lit)
        }
        SyntaxKind::ListExpr => first(&around) && evaluated(&around),
        _ => false,
    })
}

/// The function applied to `node` alone ([`application`]), unless trapped:
/// a trap may try a name that isn't defined (`` @[value;`.a.b;0] ``).
fn sole_function(node: &SyntaxNode) -> Option<SyntaxNode> {
    let around = ast::outer(node)?;
    let applying = match around.kind() {
        SyntaxKind::ArgList => around.parent()?,
        _ => around,
    };
    let (f, x) = application(&applying)?;
    (x == *node && Amend::cast(applying).is_none()).then_some(f)
}

/// The function `node` applies to one argument, and the argument, without
/// parentheses: `f` and `x` of `f x`, `f[x]`, `f@x`, `@[f;x]` and the trap
/// `@[f;x;e]`. Where `f` is data, these index or amend it instead.
fn application(node: &SyntaxNode) -> Option<(SyntaxNode, SyntaxNode)> {
    match node.kind() {
        SyntaxKind::ApplyExpr => {
            let apply = Apply::cast(node.clone())?;
            Some((apply.callee()?, apply.arg()?))
        }
        SyntaxKind::BinExpr => {
            let bin = Binary::cast(node.clone())
                .filter(|b| b.verb().is_some_and(|v| v.kind() == SyntaxKind::At))?;
            Some((unparen(&bin.left()?), unparen(&bin.right()?)))
        }
        SyntaxKind::IndexExpr => {
            let call = Call::cast(node.clone())?;
            match call.args().as_slice() {
                [Some(x)] => Some((call.callee()?, unparen(x))),
                [Some(f), Some(x)] | [Some(f), Some(x), Some(_)] if word(call.callee(), &["@"]) => {
                    Some((unparen(f), unparen(x)))
                }
                _ => None,
            }
        }
        _ => None,
    }
}

/// Is `node` one of `words` alone: a name or a verb, not `value[d]`?
fn word(node: Option<SyntaxNode>, words: &[&str]) -> bool {
    node.filter(|n| matches!(n.kind(), SyntaxKind::IdentExpr | SyntaxKind::VerbExpr))
        .and_then(|n| first_token(&n))
        .is_some_and(|t| words.contains(&t.text()))
}

/// A global that a functional [`Amend`] changes, named by the symbol
/// `token` of `lit`: the amend's target (`` @[`a;0;neg] ``), or,
/// where that is a [namespace](amended_namespace), each symbol of the
/// index, which names an entry of it (`` @[`.;`f;:;v] `` is root `f`,
/// `` @[`.ns;`a`b;…] `` is `.ns.a` and `.ns.b`); a symbol holding a `.`
/// names an entry no name reads, as q reads a dotted name as a path
/// (`` @[`.ns;`.x;…] `` makes no `.x`, `` @[`.;`c.d;…] `` no `c.d`). A
/// namespace indexed by
/// anything else is itself the global changed (`` @[`.ns;k;:;v] ``): its
/// entry can't be named. The value is known where the amend assigns the
/// whole of it: `` .[`f;();:;v] ``, `` @[`.;`f;:;v] ``. Even an amend that
/// selects no item changes the global, defining it as `()` if it is
/// undefined (`` @[`p;();:;1] ``).
fn amended(lit: &SyntaxNode, token: &SyntaxToken, name: &str) -> Option<NamedSymbol> {
    // A symbol vector's item is an entry name; anything else is the
    // argument itself.
    let vector = ast::vector_of(lit);
    let (amend, i) = Amend::of_arg(vector.as_ref().unwrap_or(lit))?;
    // Whether it replaces the whole global, and whether the value is the
    // global's, not an item's of a vector the index names.
    let (whole, known, ns) = match (i, amended_namespace(&amend)) {
        (0, None) if vector.is_none() => (amend.selects_all(), true, None),
        (1, Some(ns)) if !name.contains('.') => (true, vector.is_none(), Some(ns)),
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
    if amend.is_deep() || ast::symbols(amend.index()).is_none() {
        return None;
    }
    let target = Literal::cast(amend.target().clone())?.symbol()?;
    match target.as_str() {
        "." => Some(SmolStr::default()),
        ns if ns.starts_with('.') && ns != ".." => Some(SmolStr::new(ns)),
        _ => None,
    }
}

/// The namespace `node` switches to: `\d .ns` / `\d .`, or `system`
/// applied to `"d .ns"` (`application`). A bare `\d` (`system "d"`) only
/// shows the current one, and `\d.ns` is a shell command: `d` takes its
/// namespace after a blank, and only the first word (`\d .ns x` is
/// `\d .ns`). A newline is no blank: with ` x` on a line q joins to it, the
/// namespace is `.ns` and a newline.
#[must_use]
pub fn namespace_change(node: &SyntaxNode) -> Option<SmolStr> {
    let cmd = if node.kind() == SyntaxKind::SystemCmdStmt {
        // q drops each line's `\r` before joining lines to a command.
        let t = tokens(node).find(|t| t.kind() == SyntaxKind::SystemCmd)?;
        t.text()[1..].replace("\r\n", "\n")
    } else {
        let (f, x) = application(node)?;
        let command = Literal::cast(x)?.chars()?;
        word(Some(f), &["system"]).then_some(command)?
    };
    let directive = cmd
        .strip_prefix('d')
        .filter(|d| d.starts_with(COMMAND_BLANKS))?;
    match directive.split(COMMAND_BLANKS).find(|w| !w.is_empty())? {
        "." => Some(SmolStr::default()),
        ns if ns.starts_with('.') => Some(SmolStr::new(ns)),
        _ => None,
    }
}

/// `name` qualified by namespace `ns`, unless it starts with a dot; a
/// leading `..` names the root (`` `..qs `` is `qs` inside any `\d`).
fn qualify(name: &str, ns: &str) -> SmolStr {
    if let Some(root) = name.strip_prefix("..") {
        SmolStr::new(root)
    } else if ns.is_empty() || name.starts_with('.') {
        SmolStr::new(name)
    } else {
        SmolStr::new(format!("{ns}.{name}"))
    }
}

#[cfg(test)]
mod tests {
    use super::Bindings;

    /// The bindings of `src`.
    fn bindings(src: &str) -> Bindings {
        Bindings::build(&q_parser::parse(src).syntax())
    }

    use q_test_support::markers;

    #[test]
    fn namespace_applies_inside_cond_progn() {
        // torq.q defines `cp` inside `$[c; [cp:…]; …]` under `\d .proc`.
        let b = bindings("\\d .proc\n$[1b;[cp:{.z.p};cd:{.z.d}];[cp:{.z.P};cd:{.z.D}]];\n\\d .");
        let globals: Vec<_> = b.globals().map(|(n, _)| n).collect();
        assert!(
            globals.contains(&".proc.cp") && !globals.contains(&"cp"),
            "{globals:?}"
        );
    }

    #[test]
    fn whole_value_definitions() {
        // `»` marks each definition that gives its name a whole value; the
        // others change an item or apply an operator.
        #[rustfmt::skip]
        let cases = [
            "»a:1; a[1]:2; a+:1; a,:3",
            "(»b;»c):(1;{x}); (»d;»e):x",
            "»f:{»g::1; h+:1; `»k set 2}",
            "»t:([]x:()); `t insert 1; `t upsert 2",
            "@[`m;0;neg]; .[`»n;();:;{x}]; .[`p;();+;1]",
            "@[`.;`»p`»q;:;(10;20)]; @[`.;`r;+;1]",
            "\\d .ns\n»x::1\n»y:2\n`»z set {x}\n\\d .",
            "»a:1 2 3\na[1]::5",
            "»f:{(»g;»h)::x}",
            "»f:{[a] »a::2}",
            "»f:{[(a;».b.c)] 1}; »g:{[».b.c:`j] 1}",
        ];
        for case in cases {
            let (src, _, want) = markers(case);
            let b = bindings(&src);
            let defs = b.names().iter().filter(|n| n.is_def());
            let got: Vec<usize> = defs
                .map(|n| n.range.start())
                .filter(|&at| b.assigns(at.into()))
                .map(usize::from)
                .collect();
            assert_eq!(got, want, "{case}");
        }
    }

    #[test]
    fn dot_and_dot_dot_name_no_global() {
        // `` `. `` is the root namespace and `` `.. `` the empty name: no
        // name a script reads.
        #[rustfmt::skip]
        let cases = [
            ("`. set 1", &[][..]),
            ("`.. set 2", &[]),
            ("`.. upsert 2", &[]),
            ("`. insert 2", &[]),
            ("set[`.;1]", &[]),
            ("(`.) set 1", &[]),
            ("@[`.ns;`.;:;1]", &[]),
            ("@[`.;`.`..`a;:;1 2 3]", &["a"]),
            // A namespace's key holding a `.` names an entry no name
            // reads: `` key `.ns `` holds `` `.x ``, but `.x` is undefined.
            ("@[`.ns;`.x;:;5]", &[]),
            ("@[`.;`..y;:;6]", &[]),
            ("@[`.;`c.d;:;3]", &[]),
            ("@[`.ns;`a.b;:;2]", &[]),
            ("@[`.;`.z9`b;:;7 8]", &["b"]),
        ];
        for (src, want) in cases {
            let b = bindings(src);
            let got: Vec<_> = b.globals().map(|(n, _)| n).collect();
            assert_eq!(got, want, "{src}");
        }
    }

    #[test]
    fn caller_is_the_innermost_global_function() {
        // `«` marks the offset asked about, `»` its caller (none: top level).
        #[rustfmt::skip]
        let cases = [
            "»f:{«a}",
            "»f:{g:{«a}; g}",                   // a local is part of `f`
            "»f:{{«a} each x}",                 // and so is an anonymous lambda
            "f:{»g::{«a}; g}",                  // a global defined inside `f`
            "»f:g:{«a}",                        // the first of several names
            "f:{a}; »f:{«b}",                   // each definition its own
            "f:{a}; «a; {a} each x",            // the top level
            "f:{a}; {«a} each x",
            "\\d .ns\n»f:{«a}",
            "`»f set {«a}",
            "»f:{«a}/",                         // through an iterator
            "(f;»g):({a};{«b})",                // one of a pattern
            "(»f):{«a}",                        // through parentheses
            "»f:({«a})",
            "f:{x}[«a]",                        // not functions
            "f:{x}'[{«a}]",
            "»f:{g::{h::{a}}; «b}",             // past a nested function
            "f:{g::{a}}; «b",
            "».z.ps:{«a}",                      // a q handler
        ];
        for case in cases {
            let (src, at, want) = markers(case);
            let got = bindings(&src).caller(u32::try_from(at).unwrap());
            assert_eq!(got.map(|c| c as usize), want.first().copied(), "{case}");
        }
    }

    #[test]
    fn rank_only_of_a_lambda_itself() {
        // `f:{x+y}/` makes a function from `{x+y}`, but not of its rank.
        let b = bindings("f:{x+y}/; g:{x+y}");
        let defs = [0, 10].map(|off| (b.function(off).is_some(), b.def_rank(off)));
        assert_eq!(defs, [(true, None), (true, Some(2))]);
    }
}
