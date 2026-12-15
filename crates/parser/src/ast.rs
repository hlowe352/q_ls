//! Typed views over the CST. Each view names one q construct and each
//! accessor answers one question about it, so rules combine them instead of
//! decoding node shapes. A view never panics: error recovery can leave any
//! part missing, so parts are `Option`s. Parentheses around a name or a
//! noun change nothing (`(a):1` is `a:1`), so views read down through them
//! ([`unparen`]) and out through them ([`outer`]). They do change a verb,
//! which becomes a noun (`(+) x` is k's monadic `+`, flip; `+ x` is an
//! error), an item of vector notation (`(1) 2` applies `1`), and a view
//! ([`Assign::is_view`]).

use crate::grammar::keywords;
use crate::{SyntaxElement, SyntaxKind as K, SyntaxNode, SyntaxToken};

/// Is `node` a literal q runs as names: one ending in a word with the type
/// letter `s` (`1s` reads the name `1`, `1 2s` is the call `1[2]`)? An
/// item of a vector is not one: the vector is.
#[must_use]
pub fn runs_as_names(node: &SyntaxNode) -> bool {
    use rowan::{Language, NodeOrToken};
    if !matches!(node.kind(), K::LiteralExpr | K::VectorExpr) {
        return false;
    }
    // Read the last word in the green tree: a cursor walk for every
    // literal costs a long list several percent of its parse.
    let green = node.green();
    let mut last = green.children().last();
    while let Some(NodeOrToken::Node(n)) = last {
        last = n.children().last();
    }
    let word = last
        .and_then(NodeOrToken::into_token)
        .map(rowan::GreenTokenData::kind);
    word == Some(crate::QLang::kind_to_raw(K::NumSymbol))
        && node.parent().is_none_or(|p| p.kind() != K::VectorExpr)
}

/// The expression inside `ExprStmt` and parenthesis wrappers: `((1))` is `1`.
#[must_use]
pub fn unparen(node: &SyntaxNode) -> SyntaxNode {
    let mut n = node.clone();
    while matches!(n.kind(), K::ExprStmt | K::ParenExpr) {
        let Some(inner) = n.first_child() else { break };
        n = inner;
    }
    n
}

/// Is `node` in a lambda's signature, where `:` applies a check to the
/// argument (a type, `` {[a:`j] a} ``, or any function) rather than
/// assigning?
#[must_use]
pub fn in_signature(node: &SyntaxNode) -> bool {
    node.ancestors()
        .find(|n| matches!(n.kind(), K::ParamList | K::Lambda))
        .is_some_and(|n| n.kind() == K::ParamList)
}

/// What `node` evaluates to as far as the tree says: through parentheses
/// and assignments that give a whole new value, whose value is the value
/// assigned (`{x}` of `g:{x}` and of `(g:({x}))`, so `f:g:{x}` assigns `f`
/// the lambda). `g+:{x}` computes, so it is itself.
#[must_use]
pub fn value_of(node: &SyntaxNode) -> SyntaxNode {
    let mut node = unparen(node);
    while let Some(value) = Assign::cast(node.clone())
        .filter(|a| a.replaces() && !a.is_entry())
        .and_then(|a| a.value())
    {
        node = unparen(&value);
    }
    node
}

/// The lambda `node` is, through parentheses and iterators (`({x}/)` is a
/// function made from `{x}`), reading each part with `read`: [`unparen`]
/// for the node itself, [`value_of`] through assignments too. A lambda
/// passed as an argument (`g[{x}]`) isn't.
#[must_use]
pub fn lambda_of(node: &SyntaxNode, read: fn(&SyntaxNode) -> SyntaxNode) -> Option<SyntaxNode> {
    let mut node = read(node);
    loop {
        match node.kind() {
            K::Lambda => return Some(node),
            K::AdverbExpr => node = read(&node.first_child()?),
            _ => return None,
        }
    }
}

/// The node around `node` outside any `ExprStmt` and parenthesis wrappers,
/// the inverse of [`unparen`]: the argument list for `b` of `f[a;(b)]`.
#[must_use]
pub fn outer(node: &SyntaxNode) -> Option<SyntaxNode> {
    node.ancestors()
        .skip(1)
        .find(|a| !matches!(a.kind(), K::ExprStmt | K::ParenExpr))
}

/// The entries of `[a;b]` or `(a;b)`, each without its `ExprStmt`; `None`
/// where one is empty (`f[1;;2]`, `(1;)`). `f[]` has one empty entry. Only
/// statements are entries: not a table's keys (`[k:1]` of `([k:1] v:2)`).
#[must_use]
pub fn slots(node: &SyntaxNode) -> Vec<Option<SyntaxNode>> {
    let (mut out, mut entry) = (Vec::new(), None);
    for e in node.children_with_tokens() {
        match e {
            SyntaxElement::Token(t) if t.kind() == K::Semi => out.push(entry.take()),
            SyntaxElement::Node(n) if n.kind() == K::ExprStmt => entry = n.first_child(),
            _ => {}
        }
    }
    out.push(entry);
    out
}

/// The value of a table or dictionary entry, unparenthesised: `b` of
/// `a:(b)`, else the entry itself (`([] a; b)` names its columns after the variables).
#[must_use]
pub fn entry_value(entry: &SyntaxNode) -> SyntaxNode {
    let entry = unparen(entry);
    Assign::cast(entry.clone())
        .filter(|a| a.op() == K::Colon)
        .and_then(|a| a.value())
        .map_or(entry, |v| unparen(&v))
}

/// Is `token` a name: `a`, `.ns.a`?
#[must_use]
pub fn is_name(token: &SyntaxToken) -> bool {
    matches!(token.kind(), K::Ident | K::DottedIdent)
}

/// A name an assignment assigns, and whether it assigns only an item of it
/// (`x[i]:v`, `(x[i];y):v`) rather than the whole name.
#[derive(Clone, Debug)]
pub struct Target {
    pub name: SyntaxToken,
    pub item: bool,
}

/// If `node` is an item, `x[i]` or `x i` (`` args`k ``), what it indexes.
fn indexed(node: &SyntaxNode) -> Option<SyntaxNode> {
    let call = Call::cast(node.clone()).and_then(|c| c.callee());
    call.or_else(|| Apply::cast(node.clone()).and_then(|a| a.callee()))
}

/// The [`Target`]s of an assignment's target: a name, an item (`x[i]`,
/// `(x)[i]`, `` (x`k) ``), or each of a pattern's, through parentheses,
/// nesting and type checks (`` (db:`s;t):p `` names `db` and `t`). A
/// pattern is a list (`(a;b)`), or a dictionary or table whose entries'
/// values are patterns (`([a;k:b])` names `a` and `b`, `([k:a]v:b)` `a` and
/// `b`).
fn targets_of(target: &SyntaxNode) -> Vec<Target> {
    bind(target, None).into_iter().map(|(t, _)| t).collect()
}

/// [`targets_of`] `target`, each with the value it gets from `value`
/// ([`Assign::bound`]): the whole value for a name, item by item for a list
/// pattern given a written-out list of as many items, none for an item or
/// a dictionary or table pattern's names.
fn bind(target: &SyntaxNode, value: Option<SyntaxNode>) -> Vec<(Target, Option<SyntaxNode>)> {
    let leaves = leaves(target, value).into_iter();
    leaves
        .filter_map(|(leaf, value)| {
            let target = leaf_target(&leaf)?;
            let value = value.filter(|_| !target.item);
            Some((target, value))
        })
        .collect()
}

/// The parts of an assignment's target that are no pattern, through
/// parentheses, nesting and type checks, each with the value it gets from
/// `value` where the tree says (see [`bind`]).
fn leaves(target: &SyntaxNode, value: Option<SyntaxNode>) -> Vec<(SyntaxNode, Option<SyntaxNode>)> {
    let target = unparen(target);
    if let Some(typed) = Assign::cast(target.clone()).filter(|a| a.op() == K::Colon) {
        return typed.target().map_or_else(Vec::new, |t| leaves(&t, value));
    }
    match pattern_parts(&target, value.clone()) {
        Some(parts) => parts.into_iter().flat_map(|(p, v)| leaves(&p, v)).collect(),
        None => vec![(target, value)],
    }
}

/// The parts of `node` if it is a pattern, each with the value it gets
/// from `value`: a list (`(a;b)`, item by item for a written-out list of as
/// many items), a dictionary or table (`([k:a]v:b)`, its entries' values)
/// or a dictionary made with `!` (`(a!b)`, its keys and values). `None`
/// for anything else.
fn pattern_parts(
    node: &SyntaxNode,
    value: Option<SyntaxNode>,
) -> Option<Vec<(SyntaxNode, Option<SyntaxNode>)>> {
    Some(match node.kind() {
        K::ListExpr => {
            let patterns = slots(node);
            let items = value
                .map(|v| value_of(&v))
                .filter(|v| v.kind() == K::ListExpr)
                .map(|v| slots(&v))
                .filter(|items| items.len() == patterns.len());
            let item = |i: usize| items.as_ref().and_then(|v| v[i].clone());
            let parts = patterns.into_iter().enumerate();
            parts.filter_map(|(i, p)| Some((p?, item(i)))).collect()
        }
        K::DictExpr => unvalued(entry_values(&bracket_slots(node))),
        K::TableExpr => {
            let table = Table(node.clone());
            unvalued(entry_values(&[table.keys(), table.columns()].concat()))
        }
        _ => {
            let dict = Binary::cast(node.clone())
                .filter(|b| b.verb().is_some_and(|v| v.to_string() == "!"))?;
            unvalued(dict.left().into_iter().chain(dict.right()).collect())
        }
    })
}

/// The name a [leaf](leaves) of a target assigns, and whether only an item
/// of it: a name (`a`), or an item of one (`a[i]`, `(a)[i]`, `` (a`k) ``),
/// not a reserved word (`(count a):1` applies `count`). `None` for anything
/// else: a [constant](is_constant) q matches the value against, or what it
/// can't assign ([`Assign::unassignable`]).
fn leaf_target(leaf: &SyntaxNode) -> Option<Target> {
    let (of, item) = indexed(leaf).map_or((leaf.clone(), false), |of| (unparen(&of), true));
    let name =
        crate::first_token(&of).filter(|_| matches!(of.kind(), K::IdentExpr | K::Namespace))?;
    (!keywords::is_reserved(name.text())).then_some(Target { name, item })
}

/// Is `node` a constant: a literal, a verb (`(+)`, `(::)`) or a reserved
/// word (`(count)`)? In an assignment's target, q matches the value against
/// it (`1 :1` runs, `2 :1` signals `'match`).
fn is_constant(node: &SyntaxNode) -> bool {
    match node.kind() {
        K::LiteralExpr | K::VectorExpr | K::VerbExpr => true,
        K::IdentExpr => crate::first_token(node).is_some_and(|t| keywords::is_reserved(t.text())),
        _ => false,
    }
}

/// Patterns with no value known for them.
fn unvalued(patterns: Vec<SyntaxNode>) -> Vec<(SyntaxNode, Option<SyntaxNode>)> {
    patterns.into_iter().map(|p| (p, None)).collect()
}

/// The [`entry_value`] of each entry, skipping empty ones.
fn entry_values(entries: &[Option<SyntaxNode>]) -> Vec<SyntaxNode> {
    entries.iter().flatten().map(entry_value).collect()
}

/// Is `node` a [pattern](pattern_parts)?
fn is_pattern(node: &SyntaxNode) -> bool {
    pattern_parts(node, None).is_some()
}

/// The [`slots`] of `node`'s `[…]`, empty without one.
fn bracket_slots(node: &SyntaxNode) -> Vec<Option<SyntaxNode>> {
    bracket(node).map_or_else(Vec::new, |l| slots(&l))
}

/// `node`'s `[…]`, if it has one.
fn bracket(node: &SyntaxNode) -> Option<SyntaxNode> {
    node.children().find(|c| c.kind() == K::ArgList)
}

/// The name a callee is, if it is one: `f`, not `f'` or `{x}`.
fn name_of(callee: Option<SyntaxNode>) -> Option<SyntaxToken> {
    crate::first_token(&callee.filter(|c| c.kind() == K::IdentExpr)?)
}

macro_rules! views {
    ($($(#[$doc:meta])* $name:ident: $($kind:ident)|+;)*) => {$(
        $(#[$doc])*
        #[derive(Clone, Debug)]
        pub struct $name(SyntaxNode);

        impl $name {
            #[must_use]
            pub fn cast(node: SyntaxNode) -> Option<Self> {
                matches!(node.kind(), $(K::$kind)|+).then_some(Self(node))
            }

            #[must_use]
            pub fn syntax(&self) -> &SyntaxNode {
                &self.0
            }
        }
    )*};
}

views! {
    /// `left verb right`: `a+b`, `` `t set x ``, `a f/ b`, and assignments.
    Binary: BinExpr;
    /// `left verb`, a verb missing its right argument: `a+`, `a:`, `a f/`.
    Projection: InfixProjection;
    /// `f[a;b]`: a function call, or indexing.
    Call: IndexExpr;
    /// `{[a;b] …}` or `{x+y}`.
    Lambda: Lambda;
    /// A literal: `1`, `2020.01.02`, `"x"`, `` `a`b ``, `` `:f ``.
    Literal: LiteralExpr | FileSymbolExpr;
    /// `([a:1;b:2])`.
    Dict: DictExpr;
    /// `([] a:1 2)` or keyed, `([k:1 2] v:3 4)`.
    Table: TableExpr;
    /// `select … by … from …`.
    Select: SelectExpr;
    /// `f x`: a function applied to one argument, or indexing (`` d`k ``).
    Apply: ApplyExpr;
    /// `:x`, a return.
    Return: ReturnExpr;
}

/// `node`'s children, nodes and tokens, without trivia: an operator node's
/// parts, as q's parse list has them (`a+b` is `a`, `+`, `b`).
pub(crate) fn parts(node: &SyntaxNode) -> impl Iterator<Item = SyntaxElement> + use<> {
    node.children_with_tokens()
        .filter(|e| !e.kind().is_trivia())
}

impl Binary {
    /// The `i`th part: left, verb, right.
    fn part(&self, i: usize) -> Option<SyntaxElement> {
        parts(&self.0).nth(i)
    }

    #[must_use]
    pub fn left(&self) -> Option<SyntaxNode> {
        self.part(0)?.into_node()
    }

    /// The verb: a token (`+`, `!`, `:`, `+:`, the name `set`), or a node
    /// for a derived verb (`f/` in `a f/ b`).
    #[must_use]
    pub fn verb(&self) -> Option<SyntaxElement> {
        self.part(1)
    }

    #[must_use]
    pub fn right(&self) -> Option<SyntaxNode> {
        self.part(2)?.into_node()
    }
}

impl Projection {
    /// The left argument, as [`Binary::left`].
    #[must_use]
    pub fn left(&self) -> Option<SyntaxNode> {
        parts(&self.0).next()?.into_node()
    }

    /// The verb: a token (`+`, `:`, `+:`), or a node for a derived verb.
    #[must_use]
    pub fn verb(&self) -> Option<SyntaxElement> {
        parts(&self.0).nth(1)
    }
}

/// `target:value`, `target::value` or `target op: value`.
#[derive(Clone, Debug)]
pub struct Assign(Binary, K);

impl Assign {
    #[must_use]
    pub fn cast(node: SyntaxNode) -> Option<Self> {
        let bin = Binary::cast(node)?;
        let op = bin.verb()?.kind();
        matches!(op, K::Colon | K::ColonColon | K::CompoundAssign).then_some(Self(bin, op))
    }

    #[must_use]
    pub fn syntax(&self) -> &SyntaxNode {
        self.0.syntax()
    }

    /// A name, an item (`x[i]`) or a pattern (`(a;b)`), without parentheses;
    /// see [`Assign::targets`].
    #[must_use]
    pub fn target(&self) -> Option<SyntaxNode> {
        self.0.left().map(|t| unparen(&t))
    }

    /// `Colon`, `ColonColon` or `CompoundAssign`.
    #[must_use]
    pub fn op(&self) -> K {
        self.1
    }

    #[must_use]
    pub fn value(&self) -> Option<SyntaxNode> {
        self.0.right()
    }

    /// The names it assigns: its target's (`x` of `x:1`, an item of `x` for
    /// `x[i]:1`), or each of a pattern's, through parentheses and nesting
    /// (`((a;b);c):(1 2;3)` assigns `a`, `b` and `c`).
    #[must_use]
    pub fn targets(&self) -> Vec<Target> {
        self.target().map_or_else(Vec::new, |t| targets_of(&t))
    }

    /// Each of its [`targets`](Self::targets) with the value it gets, where
    /// the tree says: `{x}` for `f` of `f:{x}`, and item by item for a list
    /// pattern given a list of as many items (`(f;g):({x};{y})`, through
    /// nesting, type checks and [`value_of`]). An item (`x[i]:v`), a
    /// compound assignment (`x+:1`) and a dictionary or table pattern give
    /// none.
    #[must_use]
    pub fn bound(&self) -> Vec<(Target, Option<SyntaxNode>)> {
        let value = self.value().filter(|_| self.op() != K::CompoundAssign);
        self.target().map_or_else(Vec::new, |t| bind(&t, value))
    }

    /// The first part of its target q can't assign, which it signals at
    /// when it runs it (`'nyi`): one that is no name, item of one or
    /// constant (`{x} :1`, `(a+1):2`, `(count a):1`), or,
    /// with an operator (`a+:1`), a target that is no name or item
    /// (`(a;b)+:1`). A constant is a match check, as in a pattern: `1 :y`
    /// runs if `y` is `1`, and signals `'match` otherwise. A dictionary or
    /// table entry is no assignment.
    #[must_use]
    pub fn unassignable(&self) -> Option<SyntaxNode> {
        let target = self.target().filter(|_| !self.is_entry())?;
        if self.op() == K::CompoundAssign {
            // A reserved name written bare (`count+:1`) is q's `'assign`.
            let bare = self.0.left().is_some_and(|t| t.kind() == K::IdentExpr);
            return (!bare && leaf_target(&target).is_none()).then_some(target);
        }
        let mut leaves = leaves(&target, None).into_iter().map(|(leaf, _)| leaf);
        leaves.find(|leaf| leaf_target(leaf).is_none() && !is_constant(leaf))
    }

    /// Is the target a pattern, `(a;b):…`, assigning each name an item?
    #[must_use]
    pub fn is_pattern(&self) -> bool {
        self.target().is_some_and(|t| is_pattern(&t))
    }

    /// Does it give its target a whole new value: `:` or `::` to a name,
    /// not to an item (`x[i]:v`, `` (x`k):v ``), a pattern, or with an operator
    /// (`x+:1`)?
    #[must_use]
    pub fn replaces(&self) -> bool {
        self.op() != K::CompoundAssign
            && !self.is_pattern()
            && self.target().is_some_and(|t| indexed(&t).is_none())
    }

    /// Is it a view: `name::` first on a q line, `::` touching a name that
    /// doesn't start with a dot (`a::`, `a.b::`)? q defines the root `name`
    /// whatever `\d` says. Any other `::` outside a lambda assigns as `:`
    /// does (`x:1;a::1`, `a ::1`, `(a)::1`, `.a::1`, `a[0]::1`).
    #[must_use]
    pub fn is_view(&self) -> bool {
        let stmt = self.syntax().parent();
        let name = self.0.left().filter(|n| n.kind() == K::IdentExpr);
        self.1 == K::ColonColon
            && stmt.is_some_and(|s| {
                is_line_statement(&s) && crate::first_token(&s).is_some_and(|t| starts_line(&t))
            })
            && name.zip(self.0.verb()).is_some_and(|(name, op)| {
                name.text_range().end() == op.text_range().start()
                    && crate::first_token(&name).is_some_and(|t| !t.text().starts_with('.'))
            })
    }

    /// Is it a table's column, a dictionary's entry or a qSQL column,
    /// `([k:1] v:2)`, `([a:1])`, `select a:1 from t`, rather than an
    /// assignment? Its name is not a variable.
    #[must_use]
    pub fn is_entry(&self) -> bool {
        if self.1 != K::Colon {
            return false;
        }
        outer(self.syntax()).is_some_and(|o| match o.kind() {
            K::TableExpr | K::ColumnList => true,
            K::ArgList => o
                .parent()
                .is_some_and(|p| matches!(p.kind(), K::TableKeys | K::DictExpr)),
            _ => false,
        })
    }
}

impl Call {
    /// What is called, without parentheses: `f` of `(f)[1]`.
    #[must_use]
    pub fn callee(&self) -> Option<SyntaxNode> {
        self.0.first_child().map(|c| unparen(&c))
    }

    /// The call `node` is an argument of, and its index: the call `f[a;b]`
    /// and 1 for `b`, also when parenthesised (`f[a;(b)]`).
    #[must_use]
    pub fn of_arg(node: &SyntaxNode) -> Option<(Self, usize)> {
        let list = outer(node).filter(|l| l.kind() == K::ArgList)?;
        let call = Self::cast(list.parent()?)?;
        let args = call.args();
        let i = args
            .iter()
            .position(|a| a.as_ref().map(unparen).as_ref() == Some(node))?;
        Some((call, i))
    }

    /// The name it calls, if its callee is one: `f` of `f[1]` or `(f)[1]`.
    #[must_use]
    pub fn callee_name(&self) -> Option<SyntaxToken> {
        name_of(self.callee())
    }

    /// The arguments ([`slots`]); empty with no argument list.
    #[must_use]
    pub fn args(&self) -> Vec<Option<SyntaxNode>> {
        bracket_slots(&self.0)
    }

    /// The argument list, `[a;b]`, if it has one.
    #[must_use]
    pub fn arg_list(&self) -> Option<SyntaxNode> {
        bracket(&self.0)
    }

    /// Is it a functional query: the verb `?` or `!` with four or more
    /// arguments (`?[t;c;b;a]`, `![t;c;b;a]`)? q evaluates its parse trees
    /// in the frame of the lambda applying it, so their symbols read that
    /// lambda's locals.
    #[must_use]
    pub fn is_functional_query(&self) -> bool {
        self.verb_word()
            .is_some_and(|w| matches!(w.text(), "?" | "!") && self.args().len() >= 4)
    }

    /// The verb it calls, if its callee is one: `$` of `$[a;b;c]`.
    fn verb_word(&self) -> Option<SyntaxToken> {
        let verb = self.callee().filter(|c| c.kind() == K::VerbExpr)?;
        crate::first_token(&verb)
    }

    /// The control word it calls, which runs its arguments past the first
    /// only as the first says: the name `if`, `do` or `while`, or the verb
    /// `$` with three or more arguments (cond; with two it casts,
    /// `$[1b;2]`). A verb derived from one (`if'`, `$'`) runs every argument
    /// first.
    #[must_use]
    pub fn control_word(&self) -> Option<SyntaxToken> {
        if let Some(name) = self.callee_name() {
            return matches!(name.text(), "if" | "do" | "while").then_some(name);
        }
        let word = self.verb_word()?;
        (word.text() == "$" && self.args().len() > 2).then_some(word)
    }
}

/// Whether q runs a node when it runs the statement holding it: always, or
/// only on a path it may not take ([`runs`]).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Runs {
    Always,
    Maybe,
}

impl Return {
    /// Whether q runs this return outside a lambda, where it signals
    /// (`'nyi`, or `'type` in a qSQL clause): always (`x:1;:1`, `f[:1]`), or
    /// maybe, on a path q may skip: past the first argument of a
    /// [control word](Call::control_word) (`if[0b;:1]` runs), or in a
    /// view's body, a q line that starts with `name::` (`a::(:1)` runs
    /// until `a` is read). `None` in a lambda, where it returns; inside
    /// another return, which goes first; or as a verb's right operand
    /// (`x+ :y`), which the parser reports.
    #[must_use]
    pub fn outside_lambda(&self) -> Option<Runs> {
        let ret = &self.0;
        let operand = ret.parent().and_then(Binary::cast).and_then(|b| b.right());
        let inside =
            |n: &SyntaxNode| n.kind() == K::Lambda || (n != ret && n.kind() == K::ReturnExpr);
        (operand.as_ref() != Some(ret) && !ret.ancestors().any(|n| inside(&n))).then(|| runs(ret))
    }
}

/// Whether q runs `node` when it runs the statement holding it: always, or
/// maybe, on a path q may skip: in a lambda (run when called), past the
/// first argument of a [control word](Call::control_word) (`if[0b;x]`), or
/// in a view's body, a q line that starts with `name::` (`a::x` runs `x`
/// when `a` is read).
#[must_use]
pub fn runs(node: &SyntaxNode) -> Runs {
    let maybe = node.ancestors().any(|n| {
        n.kind() == K::Lambda
            || Call::of_arg(&n).is_some_and(|(call, i)| i > 0 && call.control_word().is_some())
            || (is_line_statement(&n) && in_view_line(&n))
    });
    if maybe { Runs::Maybe } else { Runs::Always }
}

/// Is `kind` a part of a qSQL query that q builds a parse tree from rather
/// than compiling it: its columns, groups, order or `where`
/// (`select[n;>c] a by b from t where d`; not its `from` or `n`)?
#[must_use]
pub fn is_query_clause(kind: K) -> bool {
    matches!(
        kind,
        K::ColumnList | K::ByClause | K::OrderClause | K::WhereClause
    )
}

/// `node`'s children in the order q runs them. The statements of a script,
/// a lambda or a block (`[a:1;a]`), the arguments of a
/// [control word](Call::control_word) and the conditions or columns of a
/// query run left to right; a query runs its count (`n` of `select[n;>c]`),
/// `from`, `where`, the order `>c`, `by`, then its columns; the parts of
/// anything else run right to left (`f[a;b]` and `(a;b)` run `b` first).
#[must_use]
pub fn run_order(node: &SyntaxNode) -> Vec<SyntaxNode> {
    if node.kind() == K::SelectExpr {
        return query_order(node);
    }
    let mut children: Vec<SyntaxNode> = node.children().collect();
    if !runs_forward(node) && !is_query_clause(node.kind()) {
        children.reverse();
    }
    children
}

/// The parts of a query, as [`run_order`] gives them.
fn query_order(query: &SyntaxNode) -> Vec<SyntaxNode> {
    let (limit, mut parts): (Vec<_>, Vec<_>) =
        (query.children()).partition(|c| c.kind() == K::LimitClause);
    parts.extend(limit.iter().flat_map(SyntaxNode::children));
    parts.sort_by_key(|part| match part.kind() {
        K::FromClause => 1,
        K::WhereClause => 2,
        K::OrderClause => 3,
        K::ByClause => 4,
        K::ColumnList => 5,
        _ => 0,
    });
    parts
}

/// Does q run `node`'s children left to right: the statements of a script,
/// a lambda or a block (`[a:1;a]`), and the arguments of a
/// [control word](Call::control_word)?
fn runs_forward(node: &SyntaxNode) -> bool {
    matches!(node.kind(), K::Root | K::KLine | K::Lambda | K::PrognExpr)
        || (node.kind() == K::ArgList
            && node
                .parent()
                .and_then(Call::cast)
                .is_some_and(|c| c.control_word().is_some()))
}

/// The nodes under `node` that q compiles as code, in the order it compiles
/// them: the statements of a script, a lambda or a block (`[a:1;a]`), and
/// the arguments of a [control word](Call::control_word), left to right;
/// the parts of anything else right to left, as q runs them (`a+a:1`
/// assigns `a` before it reads it, and `f[a;b]` and `(a;b)` read `b`
/// first). A [query clause](is_query_clause) is left out (q builds a parse
/// tree from it), but not a lambda in one, which q
/// compiles; nor is a lambda q can't close, which it never compiles.
pub fn compile_order(node: &SyntaxNode) -> impl Iterator<Item = SyntaxNode> + use<> {
    // Each node with whether it is part of a query's parse tree.
    let mut work = vec![(node.clone(), false)];
    std::iter::from_fn(move || {
        loop {
            let (node, quoted) = work.pop()?;
            let lambda = node.kind() == K::Lambda;
            if lambda && node.last_token().is_none_or(|t| t.kind() != K::RBrace) {
                continue;
            }
            let quoted = !lambda && quoted || is_query_clause(node.kind());
            // The stack pops the last pushed first.
            if runs_forward(&node) {
                let last_first = std::iter::successors(node.last_child(), SyntaxNode::prev_sibling);
                work.extend(last_first.map(|c| (c, quoted)));
            } else {
                work.extend(node.children().map(|c| (c, quoted)));
            }
            if !quoted {
                return Some(node);
            }
        }
    })
}

/// Is the top-level statement `stmt` part of a view's body: on a q line
/// (with the indented lines that continue it) whose first thing is a
/// [view](Assign::is_view)? Its body runs to the line's end only when the
/// view is read (`a::1;:2` runs).
pub fn in_view_line(stmt: &SyntaxNode) -> bool {
    line_head(stmt)
        .and_then(SyntaxElement::into_node)
        .and_then(|h| h.first_child())
        .and_then(Assign::cast)
        .is_some_and(|a| a.is_view())
}

/// The first thing on the q line of the top-level statement `stmt`: the
/// nearest one at column 0, as indented lines continue the q line
/// (`a::(:1)` then ` ;:2`). It may be a `;`.
#[must_use]
pub fn line_head(stmt: &SyntaxNode) -> Option<SyntaxElement> {
    let first = |e: &SyntaxElement| match e {
        SyntaxElement::Node(n) => crate::first_token(n),
        SyntaxElement::Token(t) => Some(t.clone()),
    };
    let mut head = None;
    let before = std::iter::successors(Some(SyntaxElement::Node(stmt.clone())), |e| {
        e.prev_sibling_or_token()
    });
    for e in before.filter(|e| !e.kind().is_trivia() && e.kind() != K::Newline) {
        let start = first(&e).is_some_and(|t| starts_line(&t));
        head = Some(e);
        if start {
            break;
        }
    }
    head
}

/// Does `token` start a q line: at column 0, or first after a `k)`?
fn starts_line(token: &SyntaxToken) -> bool {
    token
        .prev_token()
        .is_none_or(|p| matches!(p.kind(), K::Newline | K::KPrefix))
}

/// Is `stmt` a statement of a q line's own, at the top level or in a
/// `k)` line, rather than in a lambda or a bracket?
#[must_use]
pub fn is_line_statement(stmt: &SyntaxNode) -> bool {
    stmt.parent()
        .is_some_and(|p| matches!(p.kind(), K::Root | K::KLine))
}

/// Functional amend: `@[d;i;f]`, `@[d;i;f;y]`, `.[d;i;f]` or
/// `.[d;i;f;y]`, the verb `@` or `.` called with three or four arguments,
/// none empty (an empty slot makes a projection, `@[d;;f]`). It applies
/// `f` (with `y` as its right argument) to the items of `d` that `i`
/// selects, `.` at depth; `d` a symbol amends the global it names. With
/// two arguments `@` and `.` index instead. q's three-argument `@[f;x;e]`
/// traps; q decides between the two by `f`'s value, which this view can't
/// see, so it casts a trap too: a caller that needs an amend checks the
/// target is data (a symbol names a global).
#[derive(Clone, Debug)]
pub struct Amend(Call, Vec<SyntaxNode>);

impl Amend {
    #[must_use]
    pub fn cast(node: SyntaxNode) -> Option<Self> {
        let call = Call::cast(node)?;
        let verb = call.callee().filter(|c| c.kind() == K::VerbExpr)?;
        let args: Vec<SyntaxNode> = call
            .args()
            .into_iter()
            .map(|a| a.map(|a| unparen(&a)))
            .collect::<Option<_>>()?;
        (matches!(crate::first_token(&verb)?.text(), "@" | ".") && (3..=4).contains(&args.len()))
            .then_some(Self(call, args))
    }

    /// The amend `node` is an argument of, and its index (0 for `d`).
    #[must_use]
    pub fn of_arg(node: &SyntaxNode) -> Option<(Self, usize)> {
        let (call, i) = Call::of_arg(node)?;
        Some((Self::cast(call.syntax().clone())?, i))
    }

    #[must_use]
    pub fn syntax(&self) -> &SyntaxNode {
        self.0.syntax()
    }

    /// Is it `.`, which indexes at depth?
    #[must_use]
    pub fn is_deep(&self) -> bool {
        self.0
            .callee()
            .and_then(|v| crate::first_token(&v))
            .is_some_and(|t| t.text() == ".")
    }

    /// What it amends, `d`, without parentheses.
    #[must_use]
    pub fn target(&self) -> &SyntaxNode {
        &self.1[0]
    }

    /// The index `i`.
    #[must_use]
    pub fn index(&self) -> &SyntaxNode {
        &self.1[1]
    }

    /// The function `f`.
    #[must_use]
    pub fn function(&self) -> &SyntaxNode {
        &self.1[2]
    }

    /// The right argument `y`, with four arguments.
    #[must_use]
    pub fn value(&self) -> Option<&SyntaxNode> {
        self.1.get(3)
    }

    /// Does it assign `y` to what `i` selects: `f` is `:`, with a `y`?
    #[must_use]
    pub fn assigns(&self) -> bool {
        self.value().is_some()
            && self.function().kind() == K::VerbExpr
            && crate::first_token(self.function()).is_some_and(|t| t.kind() == K::Colon)
    }

    /// Does `i` select the whole of `d`: `.` with the empty index `()`?
    #[must_use]
    pub fn selects_all(&self) -> bool {
        self.is_deep() && self.index().kind() == K::ListExpr && self.index().first_child().is_none()
    }
}

/// A function applied to its arguments, however q writes it: `f x`,
/// `f[x;y]`, `f@x`, `f . (x;y)`, `@[f;x]`, `.[f;(x;y)]` and the traps
/// `@[f;x;e]` and `.[f;(x;y);e]`. Where `f` is data, these index or
/// [amend](Amend) it instead.
#[derive(Clone, Debug)]
pub struct Application {
    pub syntax: SyntaxNode,
    /// `f`, without parentheses.
    pub function: SyntaxNode,
    /// `x` and `y`, without parentheses, `None` for an empty slot. There are
    /// none where `.` is given anything but a list written out, `(x;y)`,
    /// `enlist x` or `enlist[x;y]`.
    pub args: Vec<Option<SyntaxNode>>,
    /// Is it a trap, which handles an error the function signals?
    pub trapped: bool,
}

impl Application {
    #[must_use]
    pub fn cast(syntax: SyntaxNode) -> Option<Self> {
        let (verb, f, x, trapped) = match syntax.kind() {
            K::ApplyExpr => {
                let apply = Apply(syntax);
                return Some(Self {
                    function: apply.callee()?,
                    args: vec![apply.arg()],
                    trapped: false,
                    syntax: apply.0,
                });
            }
            K::BinExpr => {
                let bin = Binary(syntax.clone());
                (bin.verb()?.into_token()?, bin.left()?, bin.right()?, false)
            }
            K::IndexExpr => {
                let call = Call(syntax.clone());
                let args = call.args();
                let verb = call.verb_word().filter(|v| matches!(v.text(), "@" | "."));
                match (verb, args.as_slice()) {
                    (Some(v), [Some(f), Some(x)]) => (v, f.clone(), x.clone(), false),
                    (Some(v), [Some(f), Some(x), Some(_)]) => (v, f.clone(), x.clone(), true),
                    _ => {
                        return Some(Self {
                            function: call.callee()?,
                            args: unparen_all(args),
                            trapped: false,
                            syntax,
                        });
                    }
                }
            }
            _ => return None,
        };
        let args = match verb.text() {
            "@" => vec![Some(unparen(&x))],
            "." => items(&unparen(&x)),
            _ => return None,
        };
        Some(Self {
            syntax,
            function: unparen(&f),
            args,
            trapped,
        })
    }

    /// Does it call a function of `rank` parameters, rather than project it
    /// (`f[1;]`, or too few arguments)? `f[]` calls one of a single
    /// parameter. Arguments `.` takes from a list not written out may.
    #[must_use]
    pub fn fills(&self, rank: usize) -> bool {
        match self.args.as_slice() {
            [] => true,
            [_] => rank <= 1,
            args => rank <= args.len() && args.iter().all(Option::is_some),
        }
    }

    /// The application whose function is `node`.
    #[must_use]
    pub fn of_function(node: &SyntaxNode) -> Option<Self> {
        Self::cast(around(node)?).filter(|a| a.function == *node)
    }

    /// The application `node` is an argument of, and its index: itself, or
    /// as an item of the list `.` applies a function to.
    #[must_use]
    pub fn of_arg(node: &SyntaxNode) -> Option<(Self, usize)> {
        let near = around(node)?;
        let far = around(&near);
        far.into_iter().chain([near]).find_map(|n| {
            let applied = Self::cast(n)?;
            let i = (applied.args.iter()).position(|a| a.as_ref() == Some(node))?;
            Some((applied, i))
        })
    }
}

/// The expression `node` is a part of: the call, for its argument.
fn around(node: &SyntaxNode) -> Option<SyntaxNode> {
    let outer = outer(node)?;
    if outer.kind() == K::ArgList {
        outer.parent()
    } else {
        Some(outer)
    }
}

/// The items of a list written out, `(x;y)`, `enlist x` or `enlist[x;y]`,
/// without parentheses; none of anything else.
fn items(list: &SyntaxNode) -> Vec<Option<SyntaxNode>> {
    if list.kind() == K::ListExpr {
        return unparen_all(slots(list));
    }
    Application::cast(list.clone())
        .filter(|a| name_of(Some(a.function.clone())).is_some_and(|f| f.text() == "enlist"))
        .map_or_else(Vec::new, |a| a.args)
}

/// `slots`, each without parentheses.
fn unparen_all(slots: Vec<Option<SyntaxNode>>) -> Vec<Option<SyntaxNode>> {
    (slots.into_iter())
        .map(|s| s.map(|s| unparen(&s)))
        .collect()
}

/// The vector literal `node` is an item of: `` `a`b `` for its `` `b ``.
#[must_use]
pub fn vector_of(node: &SyntaxNode) -> Option<SyntaxNode> {
    node.parent().filter(|p| p.kind() == K::VectorExpr)
}

/// The symbol literals `node` is, without parentheses: one for `` `a ``,
/// each item of `` `a`b ``; `None` for anything else.
#[must_use]
pub fn symbols(node: &SyntaxNode) -> Option<Vec<Literal>> {
    let node = unparen(node);
    let items: Vec<SyntaxNode> = match node.kind() {
        K::VectorExpr => node.children().collect(),
        _ => vec![node],
    };
    items
        .into_iter()
        .map(|i| Literal::cast(i).filter(|l| l.symbol().is_some()))
        .collect()
}

impl Apply {
    /// What is applied, without parentheses: `f` of `(f) x`.
    #[must_use]
    pub fn callee(&self) -> Option<SyntaxNode> {
        self.0.first_child().map(|c| unparen(&c))
    }

    /// The name it applies, if its callee is one: `f` of `f x` or `(f) x`.
    #[must_use]
    pub fn callee_name(&self) -> Option<SyntaxToken> {
        name_of(self.callee())
    }

    /// Its argument, without parentheses: `x` of `f (x)`.
    #[must_use]
    pub fn arg(&self) -> Option<SyntaxNode> {
        self.0.children().nth(1).map(|c| unparen(&c))
    }
}

impl Lambda {
    fn param_list(&self) -> Option<SyntaxNode> {
        self.0.children().find(|c| c.kind() == K::ParamList)
    }

    /// The names its signature binds, or `None` without one (`{x+y}`):
    /// each slot's pattern's [`Target`]s, as an assignment's (`` [(a;b);c:`j] ``
    /// has `a`, `b` and `c`), with whether the slot is the name alone. q
    /// makes that one a parameter, even dotted (`{[.a.b] …}`), and reads any
    /// other slot as `slot:argument` in the lambda: `{[(a;.b.c)] …}` makes
    /// `a` a local and assigns the global `.b.c`, and `{[a b] …}` amends `a`.
    #[must_use]
    pub fn params(&self) -> Option<Vec<(Target, bool)>> {
        let slots = self.signature()?;
        let params = slots.iter().flatten().flat_map(|slot| {
            let bare = unparen(slot).kind() == K::IdentExpr;
            targets_of(slot).into_iter().map(move |t| (t, bare))
        });
        Some(params.collect())
    }

    /// How many slots its signature has, the arguments it takes (`[a;b]`
    /// 2, `[]` 1, `[;]` 2), or `None` without one (`{x+y}`).
    #[must_use]
    pub fn param_slots(&self) -> Option<usize> {
        Some(self.signature()?.len())
    }

    /// Its signature's slots ([`slots`]: `None` where one is empty), or
    /// `None` without a signature (`{x+y}`).
    #[must_use]
    pub fn signature(&self) -> Option<Vec<Option<SyntaxNode>>> {
        Some(slots(&self.param_list()?))
    }
}

impl Literal {
    #[must_use]
    pub fn token(&self) -> Option<SyntaxToken> {
        crate::first_token(&self.0)
    }

    /// The value of an integer literal: `2`, `-1`, `1j`.
    #[must_use]
    pub fn integer(&self) -> Option<i64> {
        let token = self.token().filter(|t| t.kind() == K::Integer)?;
        token.text().trim_end_matches(['h', 'i', 'j']).parse().ok()
    }

    /// The name a symbol atom gives, without its backtick: `` `a `` is
    /// `a`, `` `.ns.f `` is `.ns.f`, `` ` `` is empty. Not a file symbol.
    #[must_use]
    pub fn symbol(&self) -> Option<String> {
        let token = self.token().filter(|t| t.kind() == K::Symbol)?;
        Some(token.text()[1..].to_string())
    }

    /// The text of a char or string literal: between its quotes, with its
    /// escapes decoded (`"d .ns"` gives `d .ns`, `"a\t"` gives `a` and a
    /// tab, `"\101"` gives `A`), or the char a
    /// number-like word with the type letter `c` is (`9c` gives `9`, any
    /// other word a blank). A char atom and a string are different token
    /// kinds; this reads either.
    #[must_use]
    pub fn chars(&self) -> Option<String> {
        let token = self.token()?;
        let text = token.text();
        match token.kind() {
            K::Char | K::String => Some(unescape(&text[1..text.len() - 1])),
            K::NumChar => {
                let word = &text[..text.len() - 1];
                let digit = word.len() == 1 && word.as_bytes()[0].is_ascii_digit();
                Some(if digit { word } else { " " }.to_string())
            }
            _ => None,
        }
    }
}

/// `text` with q's escapes decoded: `\n`, `\r`, `\t`, `\\`, `\"`, `\/`,
/// and `\ddd`, the byte with that octal code (`\101` is `A`; a q string
/// holds bytes, so `\303\251` is `é`). The lexer rejects a string with any
/// other escape.
fn unescape(text: &str) -> String {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(i) = rest.find('\\') {
        out.extend_from_slice(&rest.as_bytes()[..i]);
        rest = &rest[i + 1..];
        let (byte, len) = match rest.as_bytes().first() {
            Some(b'n') => (b'\n', 1),
            Some(b'r') => (b'\r', 1),
            Some(b't') => (b'\t', 1),
            Some(&b @ (b'\\' | b'"' | b'/')) => (b, 1),
            _ => {
                let code = rest.get(..3).and_then(|d| u8::from_str_radix(d, 8).ok());
                (code.unwrap_or(b'\\'), 3)
            }
        };
        out.push(byte);
        rest = rest.get(len..).unwrap_or_default();
    }
    out.extend_from_slice(rest.as_bytes());
    String::from_utf8_lossy(&out).into_owned()
}

impl Dict {
    /// Its entries (`a:1`), `None` where one is empty.
    #[must_use]
    pub fn entries(&self) -> Vec<Option<SyntaxNode>> {
        bracket_slots(&self.0)
    }
}

impl Table {
    #[must_use]
    pub fn is_keyed(&self) -> bool {
        self.0.children().any(|c| c.kind() == K::TableKeys)
    }

    /// Its key columns ([`slots`]), `k:1` of `([k:1] v:2)`; empty unkeyed.
    #[must_use]
    pub fn keys(&self) -> Vec<Option<SyntaxNode>> {
        let keys = self.0.children().find(|c| c.kind() == K::TableKeys);
        keys.map_or_else(Vec::new, |k| bracket_slots(&k))
    }

    /// Its value columns ([`slots`]), after any keys.
    #[must_use]
    pub fn columns(&self) -> Vec<Option<SyntaxNode>> {
        slots(&self.0)
    }
}

impl Select {
    /// Its column list, `a,b` of `select a,b by c from t`.
    #[must_use]
    pub fn columns(&self) -> Option<SyntaxNode> {
        column_list(&self.0)
    }

    /// Does it have a `by` clause, making a keyed table?
    #[must_use]
    pub fn is_grouped(&self) -> bool {
        self.0.children().any(|c| c.kind() == K::ByClause)
    }

    /// Its group list, `c` of `select a by c from t`.
    #[must_use]
    pub fn groups(&self) -> Option<SyntaxNode> {
        let by = self.0.children().find(|c| c.kind() == K::ByClause)?;
        column_list(&by)
    }
}

/// `node`'s `ColumnList` child.
fn column_list(node: &SyntaxNode) -> Option<SyntaxNode> {
    node.children().find(|c| c.kind() == K::ColumnList)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The first node in `src` that `cast` accepts.
    fn first<T>(src: &str, cast: fn(SyntaxNode) -> Option<T>) -> T {
        crate::parse(src)
            .syntax()
            .descendants()
            .find_map(cast)
            .expect(src)
    }

    fn text(node: Option<SyntaxNode>) -> String {
        node.map_or_else(|| "-".into(), |n| n.text().to_string().trim().into())
    }

    #[test]
    fn signatures_and_projections() {
        let signature = |src| {
            first(src, Lambda::cast)
                .signature()
                .map(|s| s.into_iter().map(text).collect::<Vec<_>>())
        };
        assert_eq!(
            signature("{[a;(b;c)] 1}"),
            Some(vec!["a".to_string(), "(b;c)".to_string()])
        );
        assert_eq!(
            signature("{[;] 1}"),
            Some(vec!["-".to_string(), "-".to_string()])
        );
        assert_eq!(signature("{x}"), None);
        let projection = |src| {
            let p = first(src, Projection::cast);
            (text(p.left()), p.verb().map(|v| v.to_string()))
        };
        assert_eq!(projection("a+:"), ("a".to_string(), Some("+:".to_string())));
        assert_eq!(
            projection("(a;b):"),
            ("(a;b)".to_string(), Some(":".to_string()))
        );
    }

    /// `(literal, its chars)`: `None` where it isn't a char or string.
    #[rustfmt::skip]
    const CHARS: &[(&str, Option<&str>)] = &[
        ("\"d .ns\"", Some("d .ns")),
        ("\"a\"", Some("a")),
        ("\"\"", Some("")),
        (r#""\n\r\t\\\"""#, Some("\n\r\t\\\"")), // escapes decoded
        (r#""a\101\060b\/""#, Some("aA0b/")),             // octal, `\/`
        (r#""\303\251""#, Some("é")),                        // bytes
        ("9c", Some("9")),
        ("0c", Some("0")),
        ("10c", Some(" ")),         // any other word is a blank
        ("-1c", Some(" ")),
        ("0Nc", Some(" ")),
        ("`a", None),
        ("1", None),
    ];

    #[test]
    fn literal_chars() {
        for &(src, want) in CHARS {
            assert_eq!(first(src, Literal::cast).chars().as_deref(), want, "{src}");
        }
    }

    /// `(source, its amend as target, index, function, value, deep,
    /// assigns, selects all)`, or `None` where it is none.
    #[rustfmt::skip]
    #[allow(clippy::type_complexity)] // a test table: one tuple per row reads best
    const AMENDS: &[(&str, Option<(&str, &str, &str, &str, bool, bool, bool)>)] = &[
        ("@[`a;0;neg]", Some(("`a", "0", "neg", "-", false, false, false))),
        ("@[`a;0;:;5]", Some(("`a", "0", ":", "5", false, true, false))),
        (".[`f;();:;{x}]", Some(("`f", "()", ":", "{x}", true, true, true))),
        (".[`f;();neg]", Some(("`f", "()", "neg", "-", true, false, true))),
        ("@[`f;();:;1]", Some(("`f", "()", ":", "1", false, true, false))), // `@` selects no item
        ("@[`a;0;neg;1]", Some(("`a", "0", "neg", "1", false, false, false))),
        ("@[f;0;{x}]", Some(("f", "0", "{x}", "-", false, false, false))), // or traps
        ("@'[`a;0;neg]", None),          // a derived verb
        ("@:[`a;0;neg]", None),
        ("@[(`a);(0);(:);(5)]", Some(("`a", "0", ":", "5", false, true, false))),
        ("(@)[`a;0;neg]", Some(("`a", "0", "neg", "-", false, false, false))),
        ("@[`.; `f; :; 1]", Some(("`.", "`f", ":", "1", false, true, false))),
        ("@[`a;0]", None),               // indexes
        ("@[`a;;neg]", None),            // projects
        ("@[`a;0;:;]", None),
        ("@[`a;0;:;1;2]", None),
        ("f[`a;0;neg]", None),
        ("+[`a;0;neg]", None),
    ];

    #[test]
    fn amends() {
        for &(src, want) in AMENDS {
            let call = first(src, Call::cast);
            let got = Amend::cast(call.syntax().clone()).map(|a| {
                let t = |n: &SyntaxNode| n.text().to_string().trim().to_string();
                (
                    t(a.target()),
                    t(a.index()),
                    t(a.function()),
                    a.value().map_or_else(|| "-".to_string(), t),
                    a.is_deep(),
                    a.assigns(),
                    a.selects_all(),
                )
            });
            let want = want.map(|(t, i, f, v, d, a, s)| {
                (
                    t.to_string(),
                    i.to_string(),
                    f.to_string(),
                    v.to_string(),
                    d,
                    a,
                    s,
                )
            });
            assert_eq!(got, want, "{src}");
        }
        // An argument finds its amend, through parentheses.
        let index = |src| {
            let lit = first(src, Literal::cast);
            Amend::of_arg(lit.syntax()).map(|(_, i)| i)
        };
        assert_eq!(
            (
                index("@[`a;0;neg]"),
                index("@[x;(`a);neg]"),
                index("f[`a;0;neg]")
            ),
            (Some(0), Some(1), None)
        );
        // A symbol vector's item finds its vector.
        let b = crate::parse("`a`b")
            .syntax()
            .descendants()
            .filter(|n| n.kind() == K::LiteralExpr)
            .nth(1)
            .unwrap();
        assert_eq!(
            vector_of(&b).map(|v| v.text().to_string()).as_deref(),
            Some("`a`b")
        );
        assert!(vector_of(&first("`a", Literal::cast).syntax().clone()).is_none());
    }

    /// `(source, the names of its symbols)`, or `None` where it is not
    /// symbols.
    #[rustfmt::skip]
    const SYMBOLS: &[(&str, Option<&[&str]>)] = &[
        ("`a", Some(&["a"])),
        ("`a`b", Some(&["a", "b"])),
        ("(`.ns.f)", Some(&[".ns.f"])),
        ("`", Some(&[""])),
        ("`:f", None),
        ("1", None),
        ("1 2", None),
        ("x", None),
    ];

    #[test]
    fn symbol_literals() {
        for &(src, want) in SYMBOLS {
            let node = crate::parse(src)
                .syntax()
                .first_child()
                .and_then(|s| s.first_child())
                .expect(src);
            let got =
                symbols(&node).map(|ls| ls.iter().map(|l| l.symbol().unwrap()).collect::<Vec<_>>());
            assert_eq!(
                got,
                want.map(|w| w.iter().map(ToString::to_string).collect()),
                "{src}"
            );
        }
    }

    /// `(list, its slots)`: `-` marks an empty one.
    #[rustfmt::skip]
    const SLOTS: &[(&str, &[&str])] = &[
        ("f[1;;2]", &["1", "-", "2"]),
        ("f[]", &["-"]),
        ("f[;]", &["-", "-"]),
        ("(1;)", &["1", "-"]),
        ("(;1)", &["-", "1"]),
        ("([a:1;b:2])", &["a:1", "b:2"]),
    ];

    #[test]
    fn slots_of_lists() {
        for &(src, want) in SLOTS {
            let list = crate::parse(src)
                .syntax()
                .descendants()
                .find(|n| matches!(n.kind(), K::ArgList | K::ListExpr))
                .expect(src);
            let got: Vec<String> = slots(&list).into_iter().map(text).collect();
            assert_eq!(got, want, "{src}");
        }
    }

    #[test]
    fn unparen_and_entry_values() {
        let paren = first("x:((1))", Assign::cast).value().expect("value");
        assert_eq!(unparen(&paren).text(), "1");
        let dict = first("([a:(1 2);b])", Dict::cast);
        let values: Vec<String> = dict
            .entries()
            .iter()
            .flatten()
            .map(|e| entry_value(e).text().to_string())
            .collect();
        assert_eq!(values, ["1 2", "b"]);
    }

    /// `(source, left, verb, right)` of its first `BinExpr`.
    #[rustfmt::skip]
    const BINARY: &[(&str, &str, &str, &str)] = &[
        ("a mod b", "a", "mod", "b"),
        ("1!t", "1", "!", "t"),
        ("a +/ b", "a", "+/", "b"),                         // derived verb
        ("`t set x", "`t", "set", "x"),
    ];

    #[test]
    fn binary_parts() {
        for &(src, left, verb, right) in BINARY {
            let b = first(src, Binary::cast);
            let verb_text = b
                .verb()
                .map_or("-".into(), |v| v.to_string().trim().to_string());
            assert_eq!(
                (text(b.left()), verb_text.as_str(), text(b.right())),
                (left.into(), verb, right.into()),
                "{src}"
            );
        }
    }

    /// `(source, op, value, replaces, is_entry)` of its first assignment.
    #[rustfmt::skip]
    const ASSIGN: &[(&str, K, &str, bool, bool)] = &[
        ("x:1", K::Colon, "1", true, false),
        ("f::1", K::ColonColon, "1", true, false),
        ("x+:1", K::CompoundAssign, "1", false, false),
        ("x[1]:2", K::Colon, "2", false, false),
        ("(a;b):1 2", K::Colon, "1 2", false, false),
        ("([a:1])", K::Colon, "1", true, true),
        ("([k:1] v:2)", K::Colon, "1", true, true),
        ("([]c:1)", K::Colon, "1", true, true),
        ("f[a:1]", K::Colon, "1", true, false),
        ("(a):1", K::Colon, "1", true, false),               // not a pattern
        ("([(a):1;b:2])", K::Colon, "1", true, true),
        ("([(a:1);b:2])", K::Colon, "1", true, true),
        ("([] (c:1))", K::Colon, "1", true, true),
        ("([] f (c:1))", K::Colon, "1", true, false),
    ];

    #[test]
    fn assignments() {
        for &(src, op, value, replaces, entry) in ASSIGN {
            let a = first(src, Assign::cast);
            assert_eq!(
                (a.op(), text(a.value()), a.replaces(), a.is_entry()),
                (op, value.into(), replaces, entry),
                "{src}"
            );
        }
        assert!(Assign::cast(first("a+b", Binary::cast).syntax().clone()).is_none());
        let targets = |src| {
            let a = first(src, Assign::cast);
            let item = |t: &Target| if t.item { "[]" } else { "" };
            a.targets()
                .iter()
                .map(|t| format!("{}{}", t.name, item(t)))
                .collect::<Vec<_>>()
        };
        assert_eq!(targets("x:1"), ["x"]);
        assert_eq!(targets("x[1]:2"), ["x[]"]);
        assert_eq!(targets("(x)[1]:2"), ["x[]"]);
        assert_eq!(targets("(a):1"), ["a"]);
        assert_eq!(targets("(p[0];q):1 2"), ["p[]", "q"]);
        assert_eq!(targets("(w[0]):5"), ["w[]"]);
        assert_eq!(targets("(d`k):5"), ["d[]"]);
        assert_eq!(targets("((d)`k):5"), ["d[]"]);
        assert_eq!(targets("(db:`s;t:`s):p"), ["db", "t"]);
        assert_eq!(targets("((db):`s;t:`s):p"), ["db", "t"]);
        assert_eq!(targets("(a;b):1 2"), ["a", "b"]);
        assert_eq!(targets("(a;;b):1 2 3"), ["a", "b"]);
        assert_eq!(targets(".ns.f:1"), [".ns.f"]);
        assert_eq!(targets("((a);b):1 2"), ["a", "b"]);
        assert_eq!(targets("((a;b);c):(1 2;3)"), ["a", "b", "c"]);
        assert_eq!(targets("(a[0];b):1 2"), ["a[]", "b"]);
    }

    /// Each name an assignment binds, with the text of the value it gets.
    type Bindings = &'static [(&'static str, Option<&'static str>)];

    /// `(assignment, its bindings)`.
    #[rustfmt::skip]
    const BOUND: &[(&str, Bindings)] = &[
        ("f:{x}", &[("f", Some("{x}"))]),
        ("f::{x}", &[("f", Some("{x}"))]),
        ("f+:1", &[("f", None)]),                                    // computes
        ("f[0]:1", &[("f", None)]),                                  // an item
        ("(f;g):({x};1)", &[("f", Some("{x}")), ("g", Some("1"))]),
        ("((f;h);g):(({x};1);2)", &[("f", Some("{x}")), ("h", Some("1")), ("g", Some("2"))]),
        ("(f:`j;g):(1;2)", &[("f", Some("1")), ("g", Some("2"))]),   // through a check
        ("(f;g):h:(1;2)", &[("f", Some("1")), ("g", Some("2"))]),    // through a chain
        ("(f;g):(1;2;3)", &[("f", None), ("g", None)]),              // another length
        ("(f;g):1 2", &[("f", None), ("g", None)]),                  // not written out
        ("(f;;g):(1;2;3)", &[("f", Some("1")), ("g", Some("3"))]),
        ("([a;b]):d", &[("a", None), ("b", None)]),                  // a dictionary pattern
        ("([k:a]v:b):t", &[("a", None), ("b", None)]),
    ];

    #[test]
    fn bound() {
        for (src, want) in BOUND {
            let assign = first(src, Assign::cast);
            let got: Vec<_> = assign
                .bound()
                .into_iter()
                .map(|(t, v)| (t.name.text().to_string(), v.map(|v| v.text().to_string())))
                .collect();
            let want: Vec<_> = want
                .iter()
                .map(|(n, v)| ((*n).to_string(), v.map(ToString::to_string)))
                .collect();
            assert_eq!(got, want, "{src}");
        }
    }

    #[test]
    fn calls_lambdas_literals_tables() {
        let call = first("(f)[1;2]", Call::cast);
        assert_eq!(text(call.callee()), "f");
        assert_eq!(call.args().len(), 2);
        assert_eq!(call.callee_name().map(|t| t.to_string()), Some("f".into()));
        assert_eq!(text(call.arg_list()), "[1;2]");
        let call = first("{x}[1]", Call::cast);
        assert_eq!(call.callee_name(), None);
        assert_eq!(first("f'[1]", Call::cast).callee_name(), None);
        let name = |src| first(src, Apply::cast).callee_name().map(|t| t.to_string());
        assert_eq!(name("(f) x"), Some("f".into()));
        assert_eq!(name("f' x"), None);
        // Each name, whether its slot is the name alone, and whether an item.
        let names = |src| {
            first(src, Lambda::cast).params().map(|p| {
                p.iter()
                    .map(|(t, bare)| (t.name.to_string(), *bare, t.item))
                    .collect::<Vec<_>>()
            })
        };
        let param = |n: &str, bare, item| (n.to_string(), bare, item);
        assert_eq!(
            names("{[a;b] a}"),
            Some(vec![param("a", true, false), param("b", true, false)])
        );
        assert_eq!(names("{[] 1}"), Some(vec![]));
        assert_eq!(names("{x}"), None);
        assert_eq!(
            names("{[(a;.b.c);(d);e f;g:`j] a}"),
            Some(vec![
                param("a", false, false),
                param(".b.c", false, false),
                param("d", true, false),
                param("e", false, true),
                param("g", false, false),
            ])
        );
        let value = |src| {
            let node = first(src, |n| (n.kind() == K::ExprStmt).then_some(n));
            value_of(&node).text().to_string()
        };
        assert_eq!(
            [
                value("f:g:{x}"),
                value("f:(g:({x}))"),
                value("f:g+:1"),
                value("(1)")
            ],
            ["{x}", "{x}", "g+:1", "1"]
        );
        let slots = |src| first(src, Lambda::cast).param_slots();
        assert_eq!(
            [
                slots("{[a;b] a}"),
                slots("{[] 1}"),
                slots("{[;] 1}"),
                slots("{[a:(1;2)] a}"),
                slots("{x}")
            ],
            [Some(2), Some(1), Some(2), Some(1), None]
        );
        let int = |src| first(src, Literal::cast).integer();
        assert_eq!(
            (int("-2"), int("1j"), int("1.5"), int("`a")),
            (Some(-2), Some(1), None, None)
        );
        assert_eq!(first("([a:1;])", Dict::cast).entries().len(), 2);
        let columns = |src| {
            first(src, Table::cast)
                .columns()
                .into_iter()
                .map(text)
                .collect::<Vec<_>>()
        };
        assert_eq!(columns("([] a:1; b)"), ["a:1", "b"]);
        assert_eq!(columns("([k:1] v:2)"), ["v:2"]);
        assert_eq!(columns("([k:1] ;)"), ["-", "-"]);
        assert!(first("([k:1] v:2)", Table::cast).is_keyed());
        assert!(!first("([] v:2)", Table::cast).is_keyed());
        let b = first("f[a;(b)]", |n| {
            (n.kind() == K::IdentExpr && n.text() == "b").then_some(n)
        });
        let (call, i) = Call::of_arg(&b).expect("b is an argument");
        assert_eq!((text(call.callee()), i), ("f".into(), 1));
        assert!(
            Call::of_arg(&first("f[a] b", |n| (n.kind() == K::IdentExpr
                && n.text().to_string().trim() == "b")
                .then_some(n)))
            .is_none()
        );
    }

    /// `(source, the function and arguments of its first application)`.
    #[test]
    fn applications() {
        for (src, want) in [
            ("f x", "f: x"),
            ("(f)@(x)", "f: x"),
            ("f[x;;(y)]", "f: x _ y"),
            ("f[]", "f: _"),
            ("f . (x;(y))", "f: x y"),
            ("f . enlist x", "f: x"),
            ("f . x", "f:"),
            ("@[f;x]", "f: x"),
            ("@[f;x;e]", "f: x trapped"),
            (".[f;enlist[x;y];e]", "f: x y trapped"),
            ("@[f;;e]", "@: f _ e"),
            ("@[f;x;g;y]", "@: f x g y"),
        ] {
            let a = first(src, Application::cast);
            let mut got = text(Some(a.function)) + ":";
            for arg in a.args {
                got += " ";
                got += &arg.map_or("_".into(), |x| text(Some(x)));
            }
            got += if a.trapped { " trapped" } else { "" };
            assert_eq!(got, want, "source {src:?}");
        }
    }
}
