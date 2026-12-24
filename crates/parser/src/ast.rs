//! Typed views over the CST. Each view names one q construct and each
//! accessor answers one question about it, so rules combine them instead of
//! decoding node shapes. A view never panics: error recovery can leave any
//! part missing, so parts are `Option`s. Parentheses around a name or a
//! noun change nothing (`(a):1` is `a:1`), so views read down through them
//! ([`unparen`]) and out through them ([`outer`]). They do change a verb,
//! which becomes a noun (`(+) x` is k's monadic `+`, flip; `+ x` is an
//! error), an item of vector notation (`(1) 2` applies `1`), and a view
//! ([`Assign::is_view`]).

use std::slice::from_ref;

use crate::execution::{Runs, is_line_statement, runs, starts_line};
use crate::grammar::keywords;
use crate::{COMMAND_BLANKS, SyntaxElement, SyntaxKind as K, SyntaxNode, SyntaxToken, TextRange};
use rowan::Language;

/// Is `node` a literal or a vector of them: `1`, `1 2`, `` `a`b ``? Not a
/// file symbol (`` `:f ``).
#[must_use]
pub fn is_literal(node: &SyntaxNode) -> bool {
    matches!(node.kind(), K::LiteralExpr | K::VectorExpr)
}

/// Is `node` a literal q runs as names: one ending in a word with the type
/// letter `s` (`1s` reads the name `1`, `1 2s` is the call `1[2]`)? An
/// item of a vector is not one: the vector is.
#[must_use]
pub fn runs_as_names(node: &SyntaxNode) -> bool {
    use rowan::NodeOrToken;
    if !is_literal(node) {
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
        K::VerbExpr => true,
        K::IdentExpr => is_reserved(node),
        _ => is_literal(node),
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

/// Is `node` a name q reserves, so its own function: `count`?
#[must_use]
pub fn is_reserved(node: &SyntaxNode) -> bool {
    name_of(node).is_some_and(|t| keywords::is_reserved(t.text()))
}

/// The name `node` is, a word of q's included: `a`, `count`.
#[must_use]
pub fn name_of(node: &SyntaxNode) -> Option<SyntaxToken> {
    (node.kind() == K::IdentExpr).then(|| crate::first_token(node))?
}

/// The word `node` is alone: a [name](name_of) or a verb.
#[must_use]
pub fn word_of(node: &SyntaxNode) -> Option<SyntaxToken> {
    name_of(node).or_else(|| verb_of(node))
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
    /// A column-0 `\` line: `\d .ns`, `\l a.q`, `\\`.
    Command: SystemCmdStmt;
    /// `([a:1;b:2])`.
    Dict: DictExpr;
    /// `([] a:1 2)` or keyed, `([k:1 2] v:3 4)`.
    Table: TableExpr;
    /// `select … by … from …`.
    Select: SelectExpr;
    /// A qSQL query: `select`, `exec`, `update` or `delete`.
    Query: SelectExpr | ExecExpr | UpdateExpr | DeleteExpr;
    /// `f x`: a function applied to one argument, or indexing (`` d`k ``).
    Apply: ApplyExpr;
    /// `:x`, a return.
    Return: ReturnExpr;
}

/// `node`'s children, nodes and tokens, without trivia: an operator node's
/// parts, as q's parse list has them (`a+b` is `a`, `+`, `b`).
pub fn parts(node: &SyntaxNode) -> impl Iterator<Item = SyntaxElement> + use<> {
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

    /// Its [`verb`](Self::verb), if that is a token: none for `f/`.
    #[must_use]
    pub fn verb_token(&self) -> Option<SyntaxToken> {
        self.verb()?.into_token()
    }

    #[must_use]
    pub fn right(&self) -> Option<SyntaxNode> {
        self.part(2)?.into_node()
    }

    /// `n` of `n!t`, which keys a table's first `n` columns (`0!t` unkeys
    /// it). `None` for another verb or left argument: `k!v` is a dictionary.
    #[must_use]
    pub fn key_count(&self) -> Option<i64> {
        self.verb().filter(|v| v.kind() == K::Bang)?;
        Literal::cast(unparen(&self.left()?))?.integer()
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

    /// The token of its [`op`](Self::op).
    #[must_use]
    pub fn verb(&self) -> Option<SyntaxElement> {
        self.0.verb()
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
        name_of(&self.callee()?)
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
        verb_of(&self.callee()?)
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

    /// Is its argument `i` a condition: the first of `if` and `while`, or
    /// each of `$[c;x;d;y;z]` that chooses (`c` and `d`)?
    #[must_use]
    pub fn is_condition(&self, i: usize) -> bool {
        self.control_word().is_some_and(|w| match w.text() {
            "$" => i.is_multiple_of(2) && i + 1 < self.args().len(),
            "do" => false,
            _ => i == 0,
        })
    }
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

/// Functional amend: `@[d;i;f]`, `@[d;i;f;y]`, `.[d;i;f]` or
/// `.[d;i;f;y]`, the verb `@` or `.` called with three or four arguments,
/// none empty (an empty slot makes a projection, `@[d;;f]`). It applies
/// `f` (with `y` as its right argument) to the items of `d` that `i`
/// selects, `.` at depth; `d` a symbol amends the global it names. With
/// two arguments `@` and `.` index instead. With three, q amends data and
/// traps a function (`@[f;x;e]`): this view takes only a target written as
/// data (a literal, vector or list), as it can't see what a name holds. Like an
/// [`Application`], it may be one another applies (`` .[@;(`a;0;neg)] ``).
#[derive(Clone, Debug)]
pub struct Amend {
    deep: bool,
    target: SyntaxNode,
    index: Arg,
    function: Arg,
    value: Option<Arg>,
}

impl Amend {
    /// The amend `application` is, if `@` or `.` is left applied in it.
    #[must_use]
    pub fn of(application: &Application) -> Option<Self> {
        let verb = verb_of(&application.function)?;
        let deep = takes_list(&verb)?;
        let [
            Some(Arg::Written(target)),
            Some(index),
            Some(function),
            y @ ..,
        ] = application.args.as_slice()
        else {
            return None;
        };
        let value = match y {
            [] => None,
            [Some(y)] => Some(y.clone()),
            _ => return None,
        };
        Some(Self {
            deep,
            target: target.clone(),
            index: index.clone(),
            function: function.clone(),
            value,
        })
    }

    /// Is it `.`, which indexes at depth?
    #[must_use]
    pub fn is_deep(&self) -> bool {
        self.deep
    }

    /// What it amends, `d`, without parentheses.
    #[must_use]
    pub fn target(&self) -> &SyntaxNode {
        &self.target
    }

    /// The index `i`, if it is written out.
    #[must_use]
    pub fn index(&self) -> Option<&SyntaxNode> {
        self.index.node()
    }

    /// The function `f`, if it is written out.
    #[must_use]
    pub fn function(&self) -> Option<&SyntaxNode> {
        self.function.node()
    }

    /// The right argument `y`, with four arguments and if it is written out.
    #[must_use]
    pub fn value(&self) -> Option<&SyntaxNode> {
        self.value.as_ref()?.node()
    }

    /// Does it assign `y` to what `i` selects: `f` is `:`, with a `y`?
    #[must_use]
    pub fn assigns(&self) -> bool {
        self.value.is_some()
            && (self.function().and_then(verb_of)).is_some_and(|t| t.kind() == K::Colon)
    }

    /// Does `i` select the whole of `d`: `.` with the empty index `()`?
    #[must_use]
    pub fn selects_all(&self) -> bool {
        self.is_deep()
            && (self.index()).is_some_and(|i| i.kind() == K::ListExpr && i.first_child().is_none())
    }
}

/// A function applied to its arguments, however q writes it: `f x`,
/// `f[x;y]`, `f@x`, `f . (x;y)`, `@[f;x]`, `.[f;(x;y)]`, the traps
/// `@[f;x;e]`, `.[f;(x;y);e]`, `.Q.trp[f;x;e]` and `.Q.trpd[f;(x;y);e]`,
/// `value(f;x;y)`, one of these applying another (`.[@;(f;x;e)]`), or a projection of any given
/// its other arguments (`f[;y]x`, `@[f;;e]x`). Where `f` is data, `@`
/// and `.` index or [amend](Amend) it instead. An iterator applies its
/// function once for each item, so [`Application::of`] reads the one that a
/// node is in, and [`Application::cast`] none.
#[derive(Clone, Debug)]
pub struct Application {
    pub syntax: SyntaxNode,
    /// `f`, without parentheses.
    pub function: SyntaxNode,
    /// `x` and `y`, `None` for an empty slot. There are none where `.` is
    /// given anything but a list written out, `(x;y)`, `enlist x`,
    /// `enlist[x;y]` or a vector.
    pub args: Vec<Option<Arg>>,
    /// Is it a trap, which handles an error the function signals?
    pub trapped: bool,
    /// Is it one of several an iterator makes?
    iterated: bool,
}

impl Application {
    #[must_use]
    pub fn cast(syntax: SyntaxNode) -> Option<Self> {
        Self::reduced(syntax, MAX_ARGS, None)
    }

    /// The application `syntax` is, its function at most `steps` projections
    /// of one another, and, where an iterator makes several, the one that
    /// `focus` is in.
    fn reduced(syntax: SyntaxNode, steps: usize, focus: Option<&SyntaxNode>) -> Option<Self> {
        let (mut function, mut args) = written(syntax.clone(), focus)?;
        // `written` reads only these for an item of a list.
        let mut iterated = Binary::cast(syntax.clone())
            .and_then(|b| b.verb_token())
            .is_some_and(|t| infix_iterator(&t).is_some());
        let mut trapped = false;
        let mut filled = false;
        loop {
            if let Some((f, x, traps)) = reduce(&function, &args) {
                (function, args, filled) = (f, x, false);
                trapped |= traps;
            } else if let Some((f, x)) = focus.and_then(|n| iterate(&function, &args, n)) {
                (function, args, filled) = (f, x, false);
                iterated = true;
            } else if filled {
                break; // no projection itself, so only `reduce` goes on
            } else if let Some((f, x)) = fill(&function, &args, steps) {
                (function, args, filled) = (f, x, true);
            } else {
                break;
            }
        }
        Some(Self {
            syntax,
            function,
            args,
            trapped,
            iterated,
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

    /// The application `node` is the function or an argument of, and which:
    /// itself, as an item of the list `.` or an iterator applies a function
    /// to, or in a projection or derived function it applies. Of one in
    /// another, the outer (`f` is the function of `.[@;enlist[f;x]]`, not an
    /// argument of `enlist`).
    #[must_use]
    pub fn of(node: &SyntaxNode) -> Option<(Self, Place)> {
        let mut found = None;
        // `node`, and what it is a part of: one that is a part of a
        // projection is still to be applied.
        let mut parts = vec![node.clone()];
        let mut next = around(node);
        while let Some(outer) = next {
            let application = Self::reduced(outer.clone(), MAX_ARGS, Some(node));
            let unapplied = matches!(outer.kind(), K::ListExpr | K::VectorExpr | K::AdverbExpr)
                || (application.as_ref()).is_some_and(|a| a.is_unapplied(&parts));
            if let Some(a) = application
                && let Some(place) = a.place(node)
            {
                found = Some((a, place));
            }
            next = unapplied.then(|| around(&outer)).flatten();
            parts.push(outer);
        }
        found
    }

    /// The application `node` is an argument of, and its index ([`Self::of`]).
    #[must_use]
    pub fn of_arg(node: &SyntaxNode) -> Option<(Self, usize)> {
        match Self::of(node)? {
            (a, Place::Arg(i)) => Some((a, i)),
            _ => None,
        }
    }

    /// Does it only project its function: with a slot empty (`f[;1]`, though
    /// `f[]` is a call), or fewer arguments than the function takes
    /// (`` set[`a] ``), as far as its text says?
    fn is_projection(&self) -> bool {
        let empty = self.args.iter().any(Option::is_none);
        let called = matches!(self.args.as_slice(), [] | [None]);
        !called && (empty || self.args.len() < least_rank(&self.function))
    }

    /// Does it leave one of `parts` to what it is itself a part of: as an
    /// item of the list it makes, or in a projection?
    fn is_unapplied(&self, parts: &[SyntaxNode]) -> bool {
        let mut of = (self.args.iter().flatten().filter_map(Arg::node)).chain([&self.function]);
        !self.iterated
            && (self.applies_enlist() || (self.is_projection() && of.any(|a| parts.contains(a))))
    }

    fn place(&self, node: &SyntaxNode) -> Option<Place> {
        if self.function == *node {
            return Some(Place::Function);
        }
        let arg = |node: &SyntaxNode| {
            (self.args.iter()).position(|a| a.as_ref().and_then(Arg::node) == Some(node))
        };
        (arg(node).map(Place::Arg)).or_else(|| Some(Place::ItemOf(arg(&list_of(node)?)?)))
    }

    /// Is it a functional query ([`Call::is_functional_query`]), however it is
    /// applied (`` ![;c;b;a]`t ``)?
    #[must_use]
    pub fn is_functional_query(&self) -> bool {
        verb_of(&self.function)
            .is_some_and(|v| matches!(v.text(), "?" | "!") && self.args.len() >= 4)
    }

    /// Does it only make a list of its arguments?
    #[must_use]
    pub fn applies_enlist(&self) -> bool {
        name_of(&self.function).is_some_and(|f| f.text() == "enlist")
    }
}

/// The most arguments a q function takes, so the most projections of one
/// another to read: each gives its function one at least.
pub const MAX_ARGS: usize = 8;

/// Where a node stands in an [`Application`].
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Place {
    Function,
    /// The argument at this index.
    Arg(usize),
    /// An item of the list written out ([`list_of`]) that is the argument at
    /// this index. A list with an empty slot, `(x;)`, is only a projection,
    /// and has no [`count`].
    ItemOf(usize),
}

/// An argument of an [`Application`].
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Arg {
    /// Without parentheses.
    Written(SyntaxNode),
    /// An item of a list that is not written out, each of `x` in `f each x`,
    /// or the item before one, which `f':` gives too.
    Item,
}

impl Arg {
    #[must_use]
    pub fn node(&self) -> Option<&SyntaxNode> {
        match self {
            Self::Written(node) => Some(node),
            Self::Item => None,
        }
    }
}

/// The slots of a bracket or a list.
type Slots = Vec<Option<Arg>>;

/// The function and arguments `syntax` writes: `@` and `f`, `x` of `@[f;x]`,
/// but `f` and `x` of `f@x`, and of `f each x` those `focus` is in.
fn written(syntax: SyntaxNode, focus: Option<&SyntaxNode>) -> Option<(SyntaxNode, Slots)> {
    match syntax.kind() {
        K::ApplyExpr => {
            let apply = Apply(syntax);
            // `(@) x` is k's monadic `@`, which applies nothing.
            let function = apply.callee().filter(|f| f.kind() != K::VerbExpr)?;
            Some((function, vec![apply.arg().map(Arg::Written)]))
        }
        K::IndexExpr => {
            let call = Call(syntax);
            Some((call.callee()?, unparen_all(call.args())))
        }
        K::BinExpr => {
            let bin = Binary(syntax);
            let (x, y) = (unparen(&bin.left()?), unparen(&bin.right()?));
            let verb = bin.verb()?;
            if let Some(iterator) = verb.as_token().and_then(infix_iterator) {
                let args = each(&x, iterator, &[Arg::Written(y)], focus?)?;
                return Some((x, args));
            }
            match verb {
                SyntaxElement::Node(derived) => {
                    Some((derived, [x, y].map(|a| Some(Arg::Written(a))).into()))
                }
                SyntaxElement::Token(t) => Some((x, arguments(takes_list(&t)?, &Arg::Written(y))?)),
            }
        }
        _ => None,
    }
}

/// What `function` applies when given `args`, with its arguments, and
/// whether it traps: `f` and `x` of `@` given `f`, `x` and `e`, or of `value`
/// given `(f;x)`. `None` where it [applies](takes_list) nothing, has too few
/// arguments, or [amends](Amend).
fn reduce(function: &SyntaxNode, args: &Slots) -> Option<(SyntaxNode, Slots, bool)> {
    let verb = verb_of(function);
    let is_verb = verb.is_some();
    let word = word_of(function)?;
    if let ("value" | "get", [Some(list)]) = (word.text(), args.as_slice()) {
        let mut items = arguments(true, list)?;
        // An item alone, `value enlist f`, signals `length`.
        items.get(1)?;
        let f = items.remove(0)?.node()?.clone();
        return Some((f, items, false));
    }
    let deep = takes_list(&word)?;
    let (f, x, traps) = match args.as_slice() {
        [Some(Arg::Written(f)), Some(x)] if is_verb => (f, x, false),
        [Some(Arg::Written(f)), Some(x), Some(_)] if !(is_verb && is_data(f)) => (f, x, true),
        _ => return None,
    };
    Some((f.clone(), arguments(deep, x)?, traps))
}

/// What `function`, one an iterator derives, applies when given `args`: the
/// function it is derived from, and its arguments for the items `focus` is
/// in. `None` if it is no such function, is still a projection, or is given
/// no items.
fn iterate(function: &SyntaxNode, args: &Slots, focus: &SyntaxNode) -> Option<(SyntaxNode, Slots)> {
    let args: Vec<Arg> = args.iter().cloned().collect::<Option<_>>()?;
    if args.len() < least_rank(function) {
        return None;
    }
    let infix = name_of(function).and_then(|f| infix_iterator(&f));
    let (f, iterator, args) = match (infix, args.as_slice()) {
        (Some(iterator), [Arg::Written(f), x @ ..]) => (f.clone(), iterator, x),
        (_, args) => {
            let (f, iterator) = derived(function)?;
            (f, iterator, args)
        }
    };
    let args = each(&f, iterator, args, focus)?;
    Some((f, args))
}

/// The arguments `iterator` gives `f` for the items `focus` is in, when the
/// function it derives is given `args`. `f':` is parallel each where `f`
/// takes one argument, and each prior where it takes two: an item and the one
/// before it, which for the first is the left argument, if any. The
/// accumulators (`f/`, `f\`) give none: what they pass after the first step
/// is a result.
fn each(f: &SyntaxNode, iterator: K, args: &[Arg], focus: &SyntaxNode) -> Option<Slots> {
    let whole = |arg: &Arg| vec![Some(arg.clone())];
    let atom = |arg: &Arg| arg.node().is_some_and(is_atom);
    Some(match (iterator, args) {
        (K::Each, args) => row(args, focus)?,
        (K::EachLeft, [x, y]) => [row(from_ref(x), focus)?, whole(y)].concat(),
        (K::EachRight, [x, y]) => [whole(x), row(from_ref(y), focus)?].concat(),
        (K::EachPrior, [x]) if rank_left(f) < 2 => row(from_ref(x), focus)?,
        // An atom has no items: `f` runs once on both arguments, or not at all.
        (K::EachPrior, [x]) if atom(x) => return None,
        (K::EachPrior, [x, y]) if atom(y) => [whole(x), whole(y)].concat(),
        (K::EachPrior, [x] | [_, x]) => [row(from_ref(x), focus)?, whole(&Arg::Item)].concat(),
        _ => return None,
    })
}

/// The fewest arguments `function` still needs: of a projection, those not
/// given, else its [`least_rank`].
fn rank_left(function: &SyntaxNode) -> usize {
    let projection = Application::cast(function.clone()).filter(Application::is_projection);
    projection.map_or_else(
        || least_rank(function),
        |p| {
            let given = p.args.iter().flatten().count();
            p.args.len().max(least_rank(&p.function)) - given
        },
    )
}

/// The function and the iterator of a derived function: `f` and `'` of `f'`.
#[must_use]
pub fn derived(function: &SyntaxNode) -> Option<(SyntaxNode, K)> {
    if function.kind() != K::AdverbExpr {
        return None;
    }
    let iterator = function.last_token()?.kind();
    Some((unparen(&function.first_child()?), iterator))
}

/// The iterator that `word` applies as, if it is one written infix: `each`
/// and `peach` as `'`, `prior` as `':`.
fn infix_iterator(word: &SyntaxToken) -> Option<K> {
    match word.text() {
        "each" | "peach" => Some(K::Each),
        "prior" => Some(K::EachPrior),
        _ => None,
    }
}

/// `args` with each list replaced by one of its items: the one `focus` is
/// in, and those paired with it; the last of each where it is in none, as
/// that application runs last, so what it assigns stays; where the rows hold
/// different functions, what the others do goes unseen. An atom goes with
/// every item. `None` if nothing runs: a list is empty, or two differ in
/// length.
fn row(args: &[Arg], focus: &SyntaxNode) -> Option<Slots> {
    let lists: Vec<_> = (args.iter()).map(|a| spans(a.node()?)).collect();
    let mut written = lists.iter().flatten();
    let len = written.clone().next().map_or(1, Vec::len);
    if len == 0 || written.any(|l| l.len() != len) {
        return None;
    }
    let focus = focus.text_range();
    let nth = (lists.iter().flatten())
        .find_map(|l| l.iter().position(|span| span.contains_range(focus)))
        .unwrap_or(len - 1);
    let pick = |(arg, list): (&Arg, &Option<Vec<TextRange>>)| match (arg.node(), list) {
        (Some(node), Some(spans)) => {
            item_at(node, spans[nth]).map_or(Arg::Item, |i| Arg::Written(unparen(&i)))
        }
        (Some(node), None) if is_atom(node) => arg.clone(),
        _ => Arg::Item,
    };
    Some(args.iter().zip(&lists).map(pick).map(Some).collect())
}

/// Where each item of a list written out is: `(x;y)`, a vector, `enlist x`,
/// `enlist[x;y]`, `""` or `0x`. `None` of anything else, a projection of a
/// list (`(;y)`) included. Read in the green tree, as a script may hold a
/// list of thousands, read once for each symbol in it.
fn spans(list: &SyntaxNode) -> Option<Vec<TextRange>> {
    match list.kind() {
        K::ListExpr | K::VectorExpr => {
            let (mut spans, mut separators) = (Vec::new(), 0);
            let mut start = list.text_range().start();
            for child in list.green().children() {
                let span = TextRange::at(start, child.text_len());
                start = span.end();
                // An empty slot may be an empty `ExprStmt`.
                if child.as_node().is_some() && !span.is_empty() {
                    spans.push(span);
                } else if child.kind() == crate::QLang::kind_to_raw(K::Semi) {
                    separators += 1;
                }
            }
            (separators == 0 || spans.len() == separators + 1).then_some(spans)
        }
        K::LiteralExpr => crate::first_token(list)
            .is_some_and(|t| matches!(t.text(), "\"\"" | "0x"))
            .then(Vec::new),
        _ => {
            let enlist = Application::cast(list.clone()).filter(Application::applies_enlist)?;
            let spans: Option<Vec<_>> = (enlist.args.iter())
                .map(|a| Some(a.as_ref()?.node()?.text_range()))
                .collect();
            spans.filter(|s| !s.is_empty()) // `enlist . x`
        }
    }
}

/// How many items `list` has, if it is one written out. This reads the whole
/// of it, so ask only where the answer matters, not for every item.
#[must_use]
pub fn count(list: &SyntaxNode) -> Option<usize> {
    spans(list).map(|spans| spans.len())
}

/// The item of `list` at `span`, one of its [`spans`].
fn item_at(list: &SyntaxNode, span: TextRange) -> Option<SyntaxNode> {
    if matches!(list.kind(), K::ListExpr | K::VectorExpr) {
        return list.child_or_token_at_range(span)?.into_node();
    }
    let args = Application::cast(list.clone())?.args;
    let mut nodes = args.iter().flatten().filter_map(Arg::node);
    nodes.find(|n| n.text_range() == span).cloned()
}

/// Is `node` written as something with no items: a literal but a string or
/// bytes, or a function, q's own by name?
fn is_atom(node: &SyntaxNode) -> bool {
    match node.kind() {
        K::LiteralExpr => crate::first_token(node)
            .is_some_and(|t| !matches!(t.kind(), K::String | K::ByteList | K::BooleanList)),
        K::IdentExpr => is_reserved(node),
        // A projection of `enlist`.
        K::ListExpr => spans(node).is_none(),
        K::FileSymbolExpr | K::Lambda | K::VerbExpr | K::AdverbExpr => true,
        _ => false,
    }
}

/// The function that the projection `function` is of, when given `args` too:
/// they fill its empty slots from the left, and any left over follow. `None`
/// if it is no projection, or takes fewer: `@` and `.` take as many as the
/// slots written, and two at least.
fn fill(function: &SyntaxNode, args: &Slots, steps: usize) -> Option<(SyntaxNode, Slots)> {
    if steps == 0 || args.iter().all(Option::is_none) {
        return None;
    }
    let projection = Application::reduced(function.clone(), steps - 1, None)
        .filter(Application::is_projection)?;
    let most = match verb_of(&projection.function) {
        Some(verb) if takes_list(&verb).is_some() => projection.args.len().max(2),
        _ => MAX_ARGS,
    };
    let mut given = args.iter().cloned();
    let mut filled: Slots = (projection.args.into_iter())
        .map(|slot| slot.or_else(|| given.next().flatten()))
        .collect();
    filled.extend(given);
    // A trap that only made the projection traps nothing it does.
    (filled.len() <= most).then_some((projection.function, filled))
}

/// The fewest arguments that `function` runs with, as far as its text says:
/// a verb two, a lambda as many as its signature has, and a function `'`
/// derives as many as the one it is derived from.
#[must_use]
pub fn least_rank(function: &SyntaxNode) -> usize {
    if let Some((f, iterator)) = derived(function) {
        return match iterator {
            K::Each => least_rank(&f),
            K::EachLeft | K::EachRight => 2,
            _ => 1,
        };
    }
    if let Some(lambda) = Lambda::cast(function.clone()) {
        return lambda.param_slots().unwrap_or(1);
    }
    match name_of(function) {
        Some(name) if matches!(name.text(), ".Q.trp" | ".Q.trpd") => 3,
        Some(name) if keywords::is_builtin_infix(name.text()) => 2,
        None if function.kind() == K::VerbExpr => 2,
        _ => 1,
    }
}

/// Whether `word`, if it applies a function, takes a list of the function's
/// arguments, as `.` does, rather than one argument, as `@` does.
fn takes_list(word: &SyntaxToken) -> Option<bool> {
    match word.text() {
        "@" | ".Q.trp" => Some(false),
        "." | ".Q.trpd" => Some(true),
        _ => None,
    }
}

/// Is `node` written as data, which `@` and `.` given three arguments amend,
/// where they trap a function: a literal, a vector or a list?
fn is_data(node: &SyntaxNode) -> bool {
    is_literal(node) || node.kind() == K::ListExpr
}

/// The arguments `x` gives a function: the items of a list where the word
/// applying it [takes one](takes_list), else `x` alone.
/// `None` for a projection of a list (`(;y)`), which is no list, and for one
/// longer than [`MAX_ARGS`], which is a `rank` error.
fn arguments(list: bool, x: &Arg) -> Option<Slots> {
    if !list {
        return Some(vec![Some(x.clone())]);
    }
    let x = x.node();
    if x.is_some_and(|x| x.children().nth(MAX_ARGS).is_some()) {
        return None;
    }
    let items = x.and_then(items).unwrap_or_default();
    (!has_hole(&items)).then_some(items)
}

/// The verb `node` is, without parentheses: `$`.
fn verb_of(node: &SyntaxNode) -> Option<SyntaxToken> {
    (node.kind() == K::VerbExpr).then(|| crate::first_token(node))?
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

/// The items of a list written out: `(x;y)`, `enlist x`, `enlist[x;y]` or a
/// vector. `None` of anything else.
fn items(list: &SyntaxNode) -> Option<Slots> {
    match list.kind() {
        K::ListExpr => Some(unparen_all(slots(list))),
        K::VectorExpr => Some(list.children().map(|i| Some(Arg::Written(i))).collect()),
        _ => Application::cast(list.clone())
            .filter(Application::applies_enlist)
            .map(|a| a.args),
    }
}

/// Is a list of `items` a projection of one: `(;y)`, not `()`?
fn has_hole(items: &[Option<Arg>]) -> bool {
    items.len() > 1 && items.iter().any(Option::is_none)
}

/// `slots`, each without parentheses.
fn unparen_all(slots: Vec<Option<SyntaxNode>>) -> Slots {
    (slots.into_iter())
        .map(|s| s.map(|s| Arg::Written(unparen(&s))))
        .collect()
}

/// The list written out that `node` is an item of, if any: `` `a`b `` or
/// ``(`a;`b)`` for its `` `b ``, `` enlist`b ``, ``enlist[`a;`b]``.
#[must_use]
pub fn list_of(node: &SyntaxNode) -> Option<SyntaxNode> {
    let list = around(node)?;
    let is_list = match list.kind() {
        K::VectorExpr | K::ListExpr => true,
        K::ApplyExpr | K::IndexExpr => {
            let callee = unparen(&list.first_child()?);
            callee != *node && name_of(&callee).is_some_and(|f| f.text() == "enlist")
        }
        _ => false,
    };
    is_list.then_some(list)
}

/// The items of `list`, each without parentheses, if it is one written out
/// that holds any.
#[must_use]
pub fn items_of(list: &SyntaxNode) -> Option<Vec<SyntaxNode>> {
    let items = items(list)?.into_iter();
    items.map(|i| i?.node().cloned()).collect()
}

/// The symbol literals `node` is, without parentheses: one for `` `a ``,
/// each item of a list of them written out, `` `a`b `` or ``(`a;`b)``;
/// `None` for anything else.
#[must_use]
pub fn symbols(node: &SyntaxNode) -> Option<Vec<Literal>> {
    let node = unparen(node);
    let symbol = |node: SyntaxNode| Literal::cast(node).filter(|l| l.symbol().is_some());
    match items(&node) {
        Some(_) => items_of(&node)?.into_iter().map(symbol).collect(),
        None => Some(vec![symbol(node)?]),
    }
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
        name_of(&self.callee()?)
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

    /// Is it a boolean, or a list of them: `1b`, `01b`?
    #[must_use]
    pub fn is_boolean(&self) -> bool {
        self.token()
            .is_some_and(|t| matches!(t.kind(), K::Boolean | K::BooleanList))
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

impl Command {
    /// The command, without its backslash: `d .ns` of `\d .ns`. q drops
    /// each line's `\r` before joining lines to a command. `None` for exit.
    #[must_use]
    pub fn text(&self) -> Option<String> {
        let token = crate::first_token(&self.0).filter(|t| t.kind() == K::SystemCmd)?;
        Some(token.text()[1..].replace("\r\n", "\n"))
    }
}

/// What the command `text` gives the one-letter command `letter`, which
/// takes it after a blank: `.ns` of `d .ns`, for `d`. `None` without one:
/// `d` alone shows the namespace, and `d.ns` is a shell command.
#[must_use]
pub fn command_argument(text: &str, letter: char) -> Option<&str> {
    let rest = text.strip_prefix(letter)?.strip_prefix(COMMAND_BLANKS)?;
    Some(rest.trim_matches(COMMAND_BLANKS)).filter(|argument| !argument.is_empty())
}

impl Dict {
    /// Its entries (`a:1`), `None` where one is empty.
    #[must_use]
    pub fn entries(&self) -> Vec<Option<SyntaxNode>> {
        bracket_slots(&self.0)
    }

    /// The names q gives its keys.
    #[must_use]
    pub fn key_names(&self) -> Vec<String> {
        crate::grammar::column_names(self.entries().into_iter().flatten())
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

    /// The names q gives its columns, keys first.
    #[must_use]
    pub fn column_names(&self) -> Vec<String> {
        let entries = self.keys().into_iter().chain(self.columns());
        crate::grammar::column_names(entries.flatten())
    }
}

impl Select {
    /// Does it have a `by` clause, making a keyed table?
    #[must_use]
    pub fn is_grouped(&self) -> bool {
        self.0.children().any(|c| c.kind() == K::ByClause)
    }
}

impl Query {
    /// Its column list, `a,b` of `select a,b by c from t`.
    #[must_use]
    pub fn columns(&self) -> Option<SyntaxNode> {
        column_list(&self.0)
    }

    /// Its group list, `c` of `select a by c from t`.
    #[must_use]
    pub fn groups(&self) -> Option<SyntaxNode> {
        let by = self.0.children().find(|c| c.kind() == K::ByClause)?;
        column_list(&by)
    }

    /// The names q gives the columns its column and group lists make.
    #[must_use]
    pub fn column_names(&self) -> Vec<String> {
        let lists = self.columns().into_iter().chain(self.groups());
        lists
            .flat_map(|l| crate::grammar::column_names(l.children()))
            .collect()
    }

    /// The table it reads, without parentheses: `t` of `select a from (t)`.
    #[must_use]
    pub fn from(&self) -> Option<SyntaxNode> {
        let from = self.0.children().find(|c| c.kind() == K::FromClause)?;
        from.first_child().map(|t| unparen(&t))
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
    fn first<T>(src: &str, cast: impl FnMut(SyntaxNode) -> Option<T>) -> T {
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
        ("@[f;0;{x}]", None),            // traps, if `f` is a function
        ("@[f;0;:;1]", Some(("f", "0", ":", "1", false, true, false))),
        ("@[1 2;0;neg]", Some(("1 2", "0", "neg", "-", false, false, false))),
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
        (".[@;(`a;0;neg)]", Some(("`a", "0", "neg", "-", false, false, false))),
        (".Q.trpd[.;(`a;();:;1);e]", Some(("`a", "()", ":", "1", true, true, true))),
        (".Q.trp[`a;0;neg]", None),
    ];

    #[test]
    fn amends() {
        for &(src, want) in AMENDS {
            let call = first(src, Call::cast);
            let application = Application::cast(call.syntax().clone());
            let got = application.and_then(|a| Amend::of(&a)).map(|a| {
                let t = |n: &SyntaxNode| n.text().to_string().trim().to_string();
                (
                    t(a.target()),
                    t(a.index().expect("an index")),
                    t(a.function().expect("a function")),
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
            let (a, i) = Application::of_arg(lit.syntax())?;
            Amend::of(&a).map(|_| i)
        };
        assert_eq!(
            (
                index("@[`a;0;neg]"),
                index("@[x;(`a);:;1]"),
                index("f[`a;0;neg]")
            ),
            (Some(0), Some(1), None)
        );
        // An item finds the list written out that it is in.
        for (src, list) in [
            ("`a`b", Some("`a`b")),
            ("(0;(`b))", Some("(0;(`b))")),
            ("enlist`b", Some("enlist`b")),
            ("enlist[0;`b]", Some("enlist[0;`b]")),
            ("`b", None),
            ("`b enlist 0", None),
            ("f[0;`b]", None),
        ] {
            let (parse, symbol) = (crate::parse(src), usize::from(src == "`a`b"));
            let root = parse.syntax();
            let mut literals = (root.descendants())
                .filter(|n| Literal::cast(n.clone()).is_some_and(|l| l.symbol().is_some()));
            let found = list_of(&literals.nth(symbol).unwrap());
            assert_eq!(
                found.map(|l| l.text().to_string()).as_deref(),
                list,
                "{src}"
            );
        }
    }

    /// `(source, the names of its symbols)`, or `None` where it is not
    /// symbols.
    #[rustfmt::skip]
    const SYMBOLS: &[(&str, Option<&[&str]>)] = &[
        ("`a", Some(&["a"])),
        ("`a`b", Some(&["a", "b"])),
        ("(`a;`b)", Some(&["a", "b"])),
        ("enlist[`a;`b]", Some(&["a", "b"])),
        ("(`a;1)", None),
        ("(`a;)", None),
        ("()", None),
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

    /// `(command, what it gives `d`)`.
    #[rustfmt::skip]
    const COMMANDS: &[(&str, Option<&str>)] = &[
        ("d .ns", Some(".ns")), ("d\t .ns \r", Some(".ns")), ("d .ns x", Some(".ns x")),
        ("d\r.ns", Some(".ns")), ("d .ns\n x", Some(".ns\n x")),
        ("d", None), ("d ", None), ("d.ns", None), ("d\n .ns", None), ("l a.q", None),
    ];

    #[test]
    fn command_arguments() {
        for &(command, want) in COMMANDS {
            assert_eq!(command_argument(command, 'd'), want, "{command:?}");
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
        assert_eq!(
            Application::of(&b).map(|(_, place)| place),
            Some(Place::Arg(1))
        );
        let applied = first(".[.;(f;(x;y);e)]", |n| {
            (n.kind() == K::IdentExpr && n.text() == "f").then_some(n)
        });
        assert_eq!(
            Application::of(&applied).map(|(_, place)| place),
            Some(Place::Function)
        );
        assert!(Application::of_arg(&applied).is_none());
        let (call, i) = Call::of_arg(&b).expect("b is an argument");
        assert_eq!((text(call.callee()), i), ("f".into(), 1));
        assert!(
            Call::of_arg(&first("f[a] b", |n| (n.kind() == K::IdentExpr
                && n.text().to_string().trim() == "b")
                .then_some(n)))
            .is_none()
        );
    }

    /// Reading a nested application costs its depth, not a power of it.
    #[test]
    fn nested_applications_are_cheap() {
        for (open, close) in [
            (".[;", "]enlist"),
            (".[enlist;;][", ";0]"),
            ("f'[", ";x]"),
            ("(", ")f'x"),
        ] {
            let src = format!("{}`.a.b{}", open.repeat(60), close.repeat(60));
            for node in crate::parse(&src).syntax().descendants() {
                let _ = Application::of(&node);
            }
        }
    }

    /// `a`'s function and arguments, `_` for an empty slot and `?` for an
    /// item that is not written out.
    fn written_out(a: Application) -> String {
        let mut out = text(Some(a.function)) + ":";
        for arg in a.args {
            out += " ";
            out += &match arg {
                Some(Arg::Written(x)) => text(Some(x)),
                Some(Arg::Item) => "?".into(),
                None => "_".into(),
            };
        }
        out + if a.trapped { " trapped" } else { "" }
    }

    /// The application that the symbol `i` of each source is in, or the name
    /// `f` where it has no such symbol.
    #[test]
    fn iterated_applications() {
        for (src, want) in [
            ("f each `a`i", "f: `i"),
            ("f peach (`a;`i)", "f: `i"),
            ("f each enlist `i", "f: `i"),
            ("f each `i", "f: `i"),
            ("f'[`a`i;1 2]", "f: `i 2"),
            ("`a`i f'(1;x)", "f: `i x"),
            ("`a`i f'x", "f: `i ?"),
            ("`a`i f'5", "f: `i 5"),
            ("`a`i f'{x}", "f: `i {x}"),
            ("`a`i f'\"xy\"", "f: `i ?"),
            ("`i f'(;1)", "f: `i (;1)"), // a projection is an atom
            ("`i f'( 1; )", "f: `i ( 1; )"),
            ("`i f'1 2", "f: `i 2"), // the last row, where it is in all
            ("`a`i f\\:1 2", "f: `i 1 2"),
            ("1 2 f/:`a`i", "f: 1 2 `i"),
            ("f/:[x;`a`i]", "f: x `i"),
            ("`a`i f/:\\:1 2", "f: `i 2"),
            ("f''[(`a`b;`c`i)]", "f: `i"),
            ("each[f;`a`i]", "f: `i"),
            ("peach[f]`a`i", "f: `i"),
            ("(f')`a`i", "f: `i"),
            (".[f';(`a`i;1 2)]", "f: `i 2"),
            ("@[f';`a`i;e]", "f: `i trapped"),
            ("f[;1]each `a`i", "f: `i 1"),
            ("f[`i]each 1 2", "f: `i"), // `f` may take one argument
            ("set[`i]each 1 2", "set: `i 2"),
            ("f'[;1 2]`a`i", "f: `i 2"),
            ("@[f;;e]each `a`i", "f: `i trapped"),
            (".[f]each((`a;1);(`b;2);(`i;3))", "f: `i 3"),
            (".[f]each(`a`b;`c`i)", "f: `c `i"),
            (".'[set;(`a`b;`c`i)]", "set: `c `i"),
            (".'[f;(`a`b;`c`i)]", ".: ? `c`i"), // `f` may be a list of functions
            ("@[`i;;:;]'[`a`b;1 2]", "@: `i `b : 2"),
            ("(f;g)@'`a`i", "g: `i"),
            ("(f;g)@\\:`i", "g: `i"),
            // The function may run, unless there is nothing to run it on.
            ("f each 1 2", "f: 2"),
            ("f each x", "f: ?"),
            ("f'[1 2;3 4]", "f: 2 4"),
            ("f'[;1]", "none"), // a projection, not yet applied
            ("f each()", "none"),
            ("f'[();1]", "none"),
            ("`a`b f'(`i;1;2)", "f': `a`b (`i;1;2)"),
            ("`a f'(1;2;`i)", "f: `a `i"),
            ("1 2 f'(1;2;`i)", "f': 1 2 (1;2;`i)"), // a 'length error
            ("`a`i f'1 2 3", "f': `a`i 1 2 3"),
            ("f each\"\"", "none"),
            ("f each 0x", "none"),
            ("f each 0x0102", "f: ?"),
            ("f each enlist . x", "f: ?"),
            // Parallel each of a function of one argument, each prior of two.
            ("f':[`a`i]", "f: `i"),
            ("set':[`a`i]", "set: `i ?"),
            ("set':[(`a;`i)]", "set: `i ?"),
            ("1 set':`a`i", "set: `i ?"),
            ("`i set':1", "set: `i 1"),
            ("`i set':1 2", "none"),    // only the first item's prior
            ("set':[`i]", "set':: `i"), // an atom has no items
            ("set[;1]':[`a`i]", "set: `i 1"),
            ("{[a;b]a}':[`a`i]", "{[a;b]a}: `i ?"),
            ("{[a;b;c]a}[;;0]':[`a`i]", "{[a;b;c]a}: `i ? 0"),
            ("@[`b;;:;]':[`a`i]", "@: `b `i : ?"),
            ("(set)prior`a`i", "set: `i ?"),
            ("prior[set;`a`i]", "set: `i ?"),
            ("f prior`a`i", "f: `i"),
            // An accumulator's arguments are results after the first step.
            ("f/[`i;1 2]", "f/: `i 1 2"),
        ] {
            let name = if src.contains("`i") { "`i" } else { "f" };
            let node = first(src, |n| {
                let leaf = matches!(n.kind(), K::LiteralExpr | K::IdentExpr);
                (leaf && n.text().to_string().trim() == name).then_some(n)
            });
            let got = Application::of(&node).map_or("none".into(), |(a, _)| written_out(a));
            assert_eq!(got, want, "source {src:?}");
        }
    }

    /// Reading every item of a long list costs its length, not its square
    /// (times what a byte of the green tree does).
    #[test]
    fn wide_applications_are_cheap() {
        let items = "`a;".repeat(5000) + "`a";
        for src in [format!("({items})f'x"), format!("f .({items})")] {
            for node in crate::parse(&src).syntax().descendants() {
                let _ = Application::of(&node);
            }
        }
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
            (".Q.trp[f;(x);e]", "f: x trapped"),
            (".Q.trpd[f;(x;y);e]", "f: x y trapped"),
            (".Q.trpd[f;x;e]", "f: trapped"),
            (".Q.trp[f;x]", ".Q.trp: f x"),
            // One applying another.
            (".[@;(f;x)]", "f: x"),
            (".[(@);(f;x;e)]", "f: x trapped"),
            ("(@) . (f;x;e)", "f: x trapped"),
            (".Q.trp . (f;x;e)", "f: x trapped"),
            (".Q.trpd[.Q.trp;(f;x;e);g]", "f: x trapped"),
            (".[.;(f;(x;y))]", "f: x y"),
            (".[.;(.;(f;enlist x))]", "f: x"),
            (".[@;(f;x;g;y)]", "@: f x g y"),
            // A projection given the rest: empty slots from the left, then more.
            ("f[;y]x", "f: x y"),
            ("f[;y][x;z]", "f: x y z"),
            ("f[;;z][;y]x", "f: x y z"),
            ("f[;y;]x", "f: x y _"),
            ("f[;y]@x", "f: x y"),
            ("@[f[;y];x;e]", "f: x y trapped"),
            ("f[x]y", "f[x]: y"), // `f` may take one argument
            ("f[]x", "f[]: x"),
            ("f[;y][]", "f[;y]: _"),
            ("set[x]y", "set: x y"),
            ("{[a;b]a}[x]y", "{[a;b]a}: x y"),
            ("{[a]a}[x]y", "{[a]a}[x]: y"),
            ("@[f;;e]x", "f: x trapped"),
            ("@[;x]f", "f: x"),
            ("@[f]x", "f: x"),
            ("@[f;][x;e]", "@[f;]: x e"), // `@[f;]` takes one more
            (".[;(x;y);e]f", "f: x y trapped"),
            (".Q.trp[f][x;e]", "f: x trapped"),
            ("@[@[f;;e];x]", "f: x trapped"),
            ("@[@[f;;e];x;g]", "f: x trapped"),
            ("@[x;;:;y]i", "@: x i : y"),
            (".[f;(;y)]", ".: f (;y)"), // `(;y)` is a projection, no list
            (".[f;enlist[;y]]", ".: f enlist[;y]"),
            (".[f;enlist[;y]x]", "f: x y"),
            ("((@)f)x", "(@)f: x"), // `(@)f` is monadic
            // A vector is a list, and an iterator's function has no one row.
            (".[f;`a`b]", "f: `a `b"),
            ("f . 1 2", "f: 1 2"),
            (".[f;(1;2;3;4;5;6;7;8)]", "f: 1 2 3 4 5 6 7 8"),
            (".[f;1 2 3 4 5 6 7 8 9]", ".: f 1 2 3 4 5 6 7 8 9"), // a 'rank error
            ("f'[x;y]", "f': x y"),
            ("x f'y", "f': x y"),
            ("each[f;x]", "each: f x"),
            ("f'[;y]x", "f': x y"),
        ] {
            let got = written_out(first(src, Application::cast));
            assert_eq!(got, want, "source {src:?}");
        }
    }
}
