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
//!   effect where q runs it ([`q_parser::execution::run_order`]), or for a lambda's names
//!   where its q line starts, as q compiles a line before running it. Inside
//!   `\d .ns` a bare `a` means `.ns.a` (root `a` is not visible), a name
//!   starting with `.` is absolute, and only a top-level `name::` assigns
//!   the root. A name containing a dot is never local.
//! - `::`, `+:`, `+::` and `a[i]:` amend: they change the local if the name
//!   is one, else the global.
//! - A backtick symbol before `set`, `upsert` or `insert` (or first in
//!   `` set[`a;1] ``) assigns that global; `` `..name `` is a root name.
//! - A backtick symbol after the `from` of an `update` or `delete`, or given
//!   to a functional one, `xasc`, `xdesc`, `xkey` or `n!`, names the global it
//!   changes ([`Role::Change`]), and doesn't define it.
//! - Enumerating (`` `s?x ``, `` .Q.ens[d;t;`s] ``) defines the list it is
//!   over in the root, whatever `\d` says, and `` `s$x `` and `` `s!0 1 ``
//!   read it ([`Role::Unchecked`]). `.Q.en`, `.Q.dpft` and their like
//!   define `sym` so, and `load` a global named like its file, with no name
//!   to record: such a definition is where the function or file is written.
//! - A qualified symbol q applies reads that global (`` `.ns.f[x] ``,
//!   `` value(`.ns.f;x) ``, see `symbols::applied`), in a trap too
//!   ([`Role::Trapped`]); an unqualified one reads in the namespace current
//!   where it runs, unknown inside a lambda.
//! - Dot notation reads only globals: a dotted use that is not itself
//!   defined reads into its longest defined prefix at a dot (`t.c` reads
//!   column `c` of `t`; `.ns.t.a` reads `.ns.t`), see [`Name::target`].
//! - A name read in a qSQL clause, the order of `select[n;>c]` included
//!   ([`Role::Column`]), is the table's column if it has one, else the name
//!   as anywhere else in its lambda; one starting with `.` is never a
//!   column. An implicit `y` or `z` read only there is no parameter:
//!   `{select from t where a<y}` takes one argument and reads the global `y`.
//!   A lambda's clause reads a global in the namespace current where it
//!   runs (the query is built then), which q-ls takes to be the lambda's
//!   (its diagnostics warn where the two surely differ).
//!
//! Builtins and the column names a query or table constructor makes or
//! deletes (`b` of `select b:a from t`, `delete b from t`) are not names.

mod build;
mod symbols;
mod value;

use std::collections::{HashMap, HashSet};

use q_parser::{SyntaxNode, TextRange, TextSize};
use smol_str::SmolStr;

pub use value::Dot;

use build::Builder;
use value::Value;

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
    /// A symbol naming the global that a query, sorting or keying changes in
    /// place (`` delete from `t ``, `` `a xasc`t ``). No definition: q signals
    /// if there is none, which a trap handles if it is `trapped`.
    Change {
        trapped: bool,
    },
    /// A read in a qSQL clause: the table's column if it has one, which
    /// only the table knows, else this symbol.
    Column,
    /// A symbol that a trap applies (`` .Q.trp[`.ns.f;2;g] ``) or evaluates
    /// (`` @[value;`.ns.a;0] ``): the trap handles the error if that fails.
    Trapped,
    /// A symbol naming a global that may well be undefined: the list an
    /// enumeration reads (`` `s$x ``), often one a database holds, which only
    /// running the code loads, what `` key`a `` looks up, `()` if nothing, or
    /// an unqualified one q applies (`` value`f ``), in its caller's namespace.
    Unchecked,
}

impl Role {
    /// Is this occurrence a definition site?
    #[must_use]
    pub fn is_def(self) -> bool {
        matches!(self, Role::Param | Role::Declare | Role::Amend)
    }

    /// May reading the symbol fail with no error: the name is the table's
    /// column instead, a trap handles it, or a database defines it?
    #[must_use]
    pub fn may_fail(self) -> bool {
        matches!(
            self,
            Role::Column | Role::Trapped | Role::Unchecked | Role::Change { trapped: true }
        )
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
    /// Where each symbol is changed in place ([`Role::Change`]).
    changes: HashMap<Symbol, Vec<u32>>,
    /// What each definition that gives a whole new value assigns.
    values: HashMap<u32, Value>,
    /// The rank of each lambda, by its start offset.
    ranks: HashMap<u32, usize>,
    /// Each implicit parameter's position ([`Bindings::implicit`]).
    implicit: HashMap<Symbol, usize>,
    /// The start of the lambda around each [`Bindings::untaken`] name.
    untaken: HashMap<u32, u32>,
    /// The first [`Bindings::untaken`] name in each lambda, by its start.
    untaken_in: HashMap<u32, u32>,
    /// The names a query selects ([`Bindings::selects`]).
    selected: HashSet<SmolStr>,
    /// Each lambda a global definition makes a function from, sorted by
    /// position.
    functions: Vec<Function>,
    /// Where code spells each name as a column's ([`Bindings::columns`]).
    columns: HashMap<SmolStr, Vec<u32>>,
    /// Each switch of namespace ([`Bindings::switches`]).
    switches: Vec<(TextRange, SmolStr)>,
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

/// What to say of a `name` that is no parameter of its lambda, which takes
/// `rank` arguments ([`Bindings::untaken`]).
#[must_use]
pub fn untaken_message(name: &str, rank: usize) -> String {
    let s = if rank == 1 { "" } else { "s" };
    format!(
        "`{name}` is read only in a query, so it is no parameter: \
         this lambda takes {rank} argument{s}"
    )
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

    /// Offsets of each [`Role::Change`] of `symbol` in this document.
    pub fn changes(&self, symbol: &Symbol) -> &[u32] {
        self.changes.get(symbol).map_or(&[], Vec::as_slice)
    }

    /// Does a name spell what the definition at `offset` defines, and not
    /// only the file or function that q takes the name from (`` load`:db/s ``)?
    #[must_use]
    pub fn spells(&self, offset: u32) -> bool {
        self.name_at(offset as usize)
            .is_some_and(|n| n.is_def() && n.range.start() == offset.into())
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

    /// Where code spells `name` as a column's may be: an entry of a table, a
    /// dictionary or a query (`name:v`, or the `name` of `([]name)`), or a
    /// symbol, which an amend, a functional query or `xcol` may take, but not
    /// one q evaluates as a global (`` value`name ``). A
    /// column that code adds to a table is spelled so, unless it is named by
    /// a string or by data; the one a query names after what it reads
    /// (`select name from t`) doesn't count.
    #[must_use]
    pub fn columns(&self, name: &str) -> &[u32] {
        self.columns.get(name).map_or(&[], Vec::as_slice)
    }

    /// Each command that makes a namespace current (`\d .ns`,
    /// `system "d ."`), and the namespace, empty for the root.
    #[must_use]
    pub fn switches(&self) -> &[(TextRange, SmolStr)] {
        &self.switches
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

    /// The rank of the lambda around the `y` or `z` at `offset`, if it would
    /// be a parameter but that only qSQL clauses read it: q takes none from a
    /// clause, so `{select from t where a<y}` takes one argument.
    #[must_use]
    pub fn untaken(&self, offset: u32) -> Option<usize> {
        self.rank(*self.untaken.get(&offset)?)
    }

    /// The first [`untaken`](Self::untaken) name of the lambda starting at
    /// `lambda`.
    #[must_use]
    pub fn untaken_in(&self, lambda: u32) -> Option<&Name> {
        self.name_at(*self.untaken_in.get(&lambda)? as usize)
    }

    /// Does a query select, group by or order by `name` alone, where it is
    /// no local (`y` of `select x,y from t`)? It is likely the table's
    /// column, though a global's value can be selected too.
    #[must_use]
    pub fn selects(&self, name: &str) -> bool {
        self.selected.contains(name)
    }

    /// The rank of the lambda the definition at `offset` assigns
    /// (`f:{x+y}`, `` `f set {x} ``), if it assigns one.
    #[must_use]
    pub fn def_rank(&self, offset: u32) -> Option<usize> {
        self.rank(self.def_lambda(offset)?)
    }

    /// The start of the lambda the definition at `offset` assigns, if it
    /// assigns one.
    #[must_use]
    pub fn def_lambda(&self, offset: u32) -> Option<u32> {
        self.values.get(&offset)?.lambda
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

    /// Each statement asks where its line starts, which took quadratic time
    /// (#446): minutes, for a line this long.
    #[test]
    fn long_line() {
        let line = "a:1;".repeat(100_000);
        let sites = |src: &str, name: &str| {
            let b = bindings(src);
            let (_, sites) = b.globals().find(|(n, _)| *n == name).unwrap();
            sites.len()
        };
        assert_eq!(sites(&format!("\\d .ns\n{line}"), ".ns.a"), 100_000);
        // A view's line is all in the root.
        assert_eq!(sites(&format!("\\d .ns\nv::1;{line}"), "a"), 100_000);
    }

    #[test]
    fn columns_spelled() {
        // Whether each spells a column `b`.
        #[rustfmt::skip]
        let cases = [
            ("([]b:1 2)", true), ("([b:1 2]a:3 4)", true), ("([]a;b)", true), ("([]a:b)", false),
            ("([b:1])", true), ("([b;a:1])", true), ("([a:b])", false),
            ("update b:1 from t", true), ("select by b:a from t", true),
            ("select b from t", false), ("b:1; b", false),
            ("t[`b]:1", true), ("`a`b xcol t", true), ("(`a;`b)", true), ("@[`.n.t;`b;:;1]", true),
            ("`b[1]", false), ("value`b", false), ("@[value;`b;0]", false), ("value(`b;1)", false),
            ("value(`a;`b)", true), ("`.n.b", false), ("\"b\"", false),
        ];
        for (src, want) in cases {
            assert_eq!(!bindings(src).columns("b").is_empty(), want, "{src}");
        }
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
