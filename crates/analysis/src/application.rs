//! The calls code makes. q has one core form, a function applied to
//! arguments, and many spellings of it: `f x`, `f[x;y]`, `x f y`, `f@x`,
//! `f . (x;y)`, the traps `@[f;x;e]` and `.Q.trp[f;x;e]`, `value(f;x;y)`, a
//! projection given the rest (`f[;y]x`), and an iterator, which calls its
//! function once for each item (`f each x`). [`applications`] reads any of
//! them as the calls it makes, so that a rule about calls is written once.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use q_parser::ast::{self, Apply, Call, Lambda, Literal, unparen};
use q_parser::{SyntaxElement, SyntaxKind as K, SyntaxNode, SyntaxToken, TextRange};

use crate::builtins;
use crate::syntax::first_token;

/// The most arguments a q function takes, so the most projections of one
/// another to read: each gives its function one at least.
const MAX_ARGS: usize = 8;

/// A function applied to its arguments.
#[derive(Clone, Debug)]
pub struct Application {
    /// The token of a name or a verb, else the node, without parentheses.
    pub function: SyntaxElement,
    /// `None` for an empty slot. There are none where `.` is given anything
    /// but a list written out.
    pub args: Slots,
    /// Is it in a trap, which handles an error the function signals?
    pub trapped: bool,
    /// Whether q calls the function: not if an iterator is given empty
    /// lists, or two that differ in length. The arguments are then
    /// [items](Arg::Item).
    pub runs: bool,
    pub certainty: Certainty,
}

/// Whether q signals if an [`Application`] gives its function too many
/// arguments.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Certainty {
    Always,
    /// `'` may be given empty lists, on which it calls nothing. The other
    /// iterators signal an error in their function even so.
    UnlessEmpty,
    /// The call is an accumulator's (`f/`, `f\`, `over`, `scan`), whose function
    /// may take one argument, and the first given be how many times to call
    /// it, or while what. Only its first call is given that argument, which
    /// the result of each replaces.
    Accumulator,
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

/// The slots of a bracket.
type Slots = Vec<Option<Arg>>;

impl Application {
    /// The application `node` is, down to the function it leaves applied:
    /// `f` to `x` for `@[f;x]`. An iterator's stays one, of `f'` or `each`.
    #[must_use]
    pub fn of(node: &SyntaxNode) -> Option<Self> {
        Some(Self::written(node)?.reduced(MAX_ARGS))
    }

    /// The application `node` spells: `@` to `f` and `x` for `@[f;x]`.
    #[must_use]
    pub fn written(node: &SyntaxNode) -> Option<Self> {
        let whole = |x: SyntaxNode| Some(Arg::Written(unparen(&x)));
        let (function, args) = match node.kind() {
            K::ApplyExpr => {
                let apply = Apply::cast(node.clone())?;
                // `(@) x` is k's monadic `@`, which applies nothing.
                let function = apply.callee().filter(|f| f.kind() != K::VerbExpr)?;
                (function.into(), vec![whole(apply.arg()?)])
            }
            K::IndexExpr => {
                let call = Call::cast(node.clone())?;
                let args = call.args().into_iter().map(|a| whole(a?)).collect();
                (call.callee()?.into(), args)
            }
            K::BinExpr | K::InfixProjection => {
                let mut parts = ast::parts(node);
                let left = whole(parts.next()?.into_node()?);
                let verb = parts.next()?;
                if matches!(verb.kind(), K::Colon | K::ColonColon | K::CompoundAssign) {
                    return None; // an assignment
                }
                // `(x f/)` is `f/[x]`, as `(x+)` is `+[x]`.
                let right = parts.next().and_then(SyntaxElement::into_node);
                let args = [left].into_iter().chain(right.map(whole));
                (verb, args.collect())
            }
            _ => return None,
        };
        Some(Self {
            function: match function {
                SyntaxElement::Node(node) => function_of(&node),
                word @ SyntaxElement::Token(_) => word,
            },
            args,
            trapped: false,
            runs: true,
            certainty: Certainty::Always,
        })
    }

    /// Each call that this one, as [`written`](Self::written), makes.
    #[must_use]
    pub fn calls(self) -> Vec<Self> {
        let mut out = Vec::new();
        self.reduced(MAX_ARGS)
            .expand(&mut Lists::default(), &mut out);
        out
    }

    /// The name or verb applied, else an empty text.
    #[must_use]
    pub fn word(&self) -> &str {
        self.function.as_token().map_or("", SyntaxToken::text)
    }

    /// Is `node` its function?
    #[must_use]
    pub fn applies(&self, node: &SyntaxNode) -> bool {
        self.function == function_of(node)
    }

    /// The argument `i`, if it is written out.
    #[must_use]
    pub fn arg(&self, i: usize) -> Option<&SyntaxNode> {
        self.args.get(i)?.as_ref()?.node()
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

    /// Is it a functional query, `?[t;c;b;a]` or `![t;c;b;a]`? q evaluates
    /// its parse trees in the frame of the lambda applying it, so their
    /// symbols read that lambda's locals.
    #[must_use]
    pub fn is_functional_query(&self) -> bool {
        matches!(self.word(), "?" | "!") && self.args.len() >= 4
    }

    /// Is it a functional amend, `@[d;i;f]` or `.[d;i;f;y]`, with no slot
    /// empty? With three arguments q traps a function instead, which leaves
    /// that applied and not `@`.
    #[must_use]
    pub fn is_amend(&self) -> bool {
        matches!(self.word(), "@" | ".")
            && matches!(self.args.len(), 3 | 4)
            && self.args.iter().all(Option::is_some)
    }

    /// This one with each function that only applies another replaced by
    /// that one, and each projection by its function, reading at most
    /// `steps` projections of one another.
    fn reduced(mut self, steps: usize) -> Self {
        while let Some(next) = self.applied().or_else(|| self.filled(steps)) {
            self = next;
        }
        self
    }

    /// This one, of `function` to `args`.
    fn with(&self, function: SyntaxElement, args: Slots) -> Self {
        Self {
            function,
            args,
            ..*self
        }
    }

    /// What it applies, if its function is one that applies another: `f` to
    /// `x` for `@` given `f` and `x`, or for `value` given `(f;x)`.
    fn applied(&self) -> Option<Self> {
        let word = self.word();
        if let ("value" | "get", [Some(Arg::Written(list))]) = (word, self.args.as_slice()) {
            let items = applied_list(list)?;
            let args = items[1..].iter().cloned().map(|i| Some(Arg::Written(i)));
            return Some(self.with(function_of(&items[0]), args.collect()));
        }
        // Whether it takes a list of the function's arguments.
        let (is_verb, takes_list) = match word {
            "@" => (true, false),
            "." => (true, true),
            ".Q.trp" => (false, false),
            ".Q.trpd" => (false, true),
            _ => return None,
        };
        let (f, x, trapped) = match self.args.as_slice() {
            [Some(Arg::Written(f)), Some(x)] if is_verb => (f, x, false),
            // Given data, `@` and `.` amend it.
            [Some(Arg::Written(f)), Some(x), Some(_)] if !(is_verb && is_data(f)) => (f, x, true),
            _ => return None,
        };
        let args = if takes_list {
            listed(x)?
        } else {
            vec![Some(x.clone())]
        };
        let trapped = self.trapped || trapped;
        Some(Self {
            trapped,
            ..self.with(function_of(f), args)
        })
    }

    /// What it applies, if its function is a projection: its arguments fill
    /// the empty slots from the left, and any left over follow. `None` for
    /// more than the function takes: `@` and `.` take as many as the slots
    /// written, and two at least.
    fn filled(&self, steps: usize) -> Option<Self> {
        if self.args.iter().all(Option::is_none) {
            return None;
        }
        let (projected, _) = projection(self.function.as_node()?, steps)?;
        let most = match projected.word() {
            "@" | "." => projected.args.len().max(2),
            _ => MAX_ARGS,
        };
        let mut given = self.args.iter().cloned();
        let mut args: Slots = (projected.args.into_iter())
            .map(|slot| slot.or_else(|| given.next().flatten()))
            .collect();
        args.extend(given);
        // A trap that only made the projection traps nothing it does.
        (args.len() <= most).then(|| self.with(projected.function, args))
    }

    /// How many arguments it, [reduced](Self::reduced), awaits, if it only
    /// projects its function: with a slot empty (`f[;1]`, though `f[]` is a
    /// call), or fewer than the function takes (`` set[`a] ``), as far as its
    /// text says.
    fn awaits(&self, steps: usize) -> Option<usize> {
        if matches!(self.args.as_slice(), [] | [None]) {
            return None;
        }
        let given = self.args.iter().flatten().count();
        // A projection given an argument has been filled, so this is none:
        // reading it again would double the work at each step.
        let takes = match self.function.as_node() {
            Some(f) if given > 0 && !matches!(f.kind(), K::Lambda | K::AdverbExpr) => 1,
            _ => rank_within(&self.function, steps),
        };
        let takes = takes.max(self.args.len());
        (takes > given).then(|| takes - given)
    }

    /// The function an iterator derives this one's from, the iterator, and
    /// what that gives it of each argument, with an empty slot for one it
    /// awaits: `f`, `'` and the items of `x` for `f'[x]` and `f each x`.
    /// `None` if given nothing.
    fn iterated(&self, lists: &mut Lists) -> Option<(SyntaxNode, K, Vec<Feed>)> {
        let infix = match self.word() {
            "each" | "peach" => Some(K::Each),
            "prior" => Some(K::EachPrior),
            "over" => Some(K::Slash),
            "scan" => Some(K::Backslash),
            _ => None,
        };
        let (f, iterator, args) = if let Some(iterator) = infix {
            // These take no more: `each[f;x;y]` is a `rank` error.
            let x = self.args.get(1..).filter(|x| x.len() == 1)?;
            (self.arg(0)?.clone(), iterator, x.to_vec())
        } else {
            let (f, iterator) = derived(self.function.as_node()?)?;
            let mut args = self.args.clone();
            args.resize(args.len().max(least_rank(&self.function)), None);
            (f, iterator, args)
        };
        if args.iter().all(Option::is_none) {
            return None;
        }
        let feeds = feeds(&f, iterator, &args, lists)?;
        Some((f, iterator, feeds))
    }

    /// Give `out` each call this makes: itself, or one for each item that an
    /// iterator gives its function. The last item's goes first, as what it
    /// assigns stays. `f/:\:` goes through the list on the right again for
    /// each item on the left, and only its last item is read then, or two long
    /// lists would take their product.
    fn expand(self, lists: &mut Lists, out: &mut Vec<Self>) {
        let Some((f, iterator, feeds)) = self.iterated(lists) else {
            return out.push(self);
        };
        let mut fed = feeds.iter().filter_map(|feed| match feed {
            Feed::Items(items) => Some(items),
            _ => None,
        });
        let first = fed.next();
        let count = first.map_or(1, |l| l.len());
        let runs = count > 0 && fed.all(|l| l.len() == count);
        let count = if runs { count } else { 1 };
        let again = (first.and_then(|l| l.first()))
            .is_some_and(|i| !lists.gone_through.insert(i.text_range()));
        let unsure = !runs || feeds.iter().any(|f| matches!(f, Feed::Unknown));
        for i in (if again { count - 1 } else { 0 }..count).rev() {
            let args = feeds.iter().map(|feed| match feed {
                Feed::Whole(arg) => arg.clone(),
                Feed::Items(items) if runs => Some(Arg::Written(items[i].clone())),
                _ => Some(Arg::Item),
            });
            let mut row = self.with(function_of(&f), args.collect());
            row.runs &= runs;
            let from = out.len();
            row.reduced(MAX_ARGS).expand(lists, out);
            for call in &mut out[from..] {
                call.certainty = match (iterator, call.certainty) {
                    (_, Certainty::Accumulator) | (K::Slash | K::Backslash, _) => {
                        Certainty::Accumulator
                    }
                    (K::Each, _) if unsure => Certainty::UnlessEmpty,
                    (K::Each, certainty) => certainty,
                    _ => Certainty::Always,
                };
            }
        }
    }
}

/// Each call that `node` makes, if it is an application. What it gives
/// another function to apply, or projects, that one's calls show too: read
/// a node before those in it, and what was found first stands.
#[must_use]
pub fn applications(node: &SyntaxNode) -> Vec<Application> {
    Application::written(node).map_or_else(Vec::new, Application::calls)
}

/// The call that takes `node` as its function, an argument, or an item of a
/// list written out that is one: of one that makes another, the outer.
#[must_use]
pub fn call_of(node: &SyntaxNode) -> Option<Application> {
    let list = list_of(node);
    let holds = |x: &SyntaxNode| x == node || Some(x) == list.as_ref();
    let mut found = None;
    for outer in node.ancestors().skip(1) {
        if outer.kind() == K::Lambda {
            break; // no call outside it takes what is in it
        }
        let Some(written) = Application::written(&outer) else {
            continue;
        };
        // Only what makes a list or a projection leaves `node` to a call
        // further out.
        let reduced = written.clone().reduced(MAX_ARGS);
        let passes_on = reduced.word() == "enlist" || reduced.awaits(MAX_ARGS).is_some();
        let call = written.calls().into_iter().find(|call| {
            call.applies(node) || (0..call.args.len()).any(|i| call.arg(i).is_some_and(holds))
        });
        found = call.or(found);
        if !passes_on {
            break;
        }
    }
    found
}

/// The list written out that `node` is in, or a projection of one (`(;y)`):
/// telling them apart would read the whole list for each of its items.
fn list_of(node: &SyntaxNode) -> Option<SyntaxNode> {
    let mut list = ast::outer(node)?;
    if list.kind() == K::ArgList {
        list = list.parent()?;
    }
    let is_list = matches!(list.kind(), K::ListExpr | K::VectorExpr) || enlisted(&list).is_some();
    is_list.then_some(list)
}

/// The lists that expanding a call has read.
#[derive(Default)]
struct Lists {
    /// Their [`items`], each list read once however many calls it is in.
    items: HashMap<SyntaxNode, Option<Rc<[SyntaxNode]>>>,
    /// The first items of those that an iterator has gone through.
    gone_through: HashSet<TextRange>,
}

impl Lists {
    fn items(&mut self, list: &SyntaxNode) -> Option<Rc<[SyntaxNode]>> {
        let read = |list: &SyntaxNode| items(list).map(Rc::from);
        (self.items.entry(list.clone()).or_insert_with_key(read)).clone()
    }
}

/// What an iterator's function is given of one argument in each call.
enum Feed {
    /// All of it, or the empty slot it is.
    Whole(Option<Arg>),
    /// One of these.
    Items(Rc<[SyntaxNode]>),
    /// An item of a list that is not written out, so may be empty.
    Unknown,
}

/// What `iterator` gives `f` when the function it derives is given `args`.
/// `f':` is parallel each where `f` takes one argument, and each prior where
/// it takes two: an item and the one before it, which for the first is the
/// left argument, if any. An accumulator gives `f` the left argument and an
/// item of each on the right. Given a list alone, it takes the left argument
/// from its start, unless `f` takes one argument, which is then all of it.
fn feeds(
    f: &SyntaxNode,
    iterator: K,
    args: &[Option<Arg>],
    lists: &mut Lists,
) -> Option<Vec<Feed>> {
    let node = |arg: &Option<Arg>| arg.as_ref().and_then(Arg::node).cloned();
    let atom = |arg: &Option<Arg>| node(arg).is_some_and(|x| is_atom(&x));
    let whole = |arg: &Option<Arg>| Feed::Whole(arg.clone());
    let mut each = |arg: &Option<Arg>| match node(arg).and_then(|x| lists.items(&x)) {
        Some(items) => Feed::Items(items),
        None if arg.is_none() || atom(arg) => whole(arg),
        None => Feed::Unknown,
    };
    Some(match (iterator, args) {
        (K::Each, args) => args.iter().map(each).collect(),
        (K::EachLeft, [x, y]) => vec![each(x), whole(y)],
        (K::EachRight, [x, y]) => vec![whole(x), each(y)],
        (K::EachPrior, [x]) if least_rank(&function_of(f)) < 2 => vec![each(x)],
        // An atom has no items: `f` runs once on both arguments, or not at all.
        (K::EachPrior, [x]) if atom(x) => return None,
        (K::EachPrior, [x, y]) if atom(y) => vec![whole(x), whole(y)],
        (K::EachPrior, [None, x]) => vec![each(x), Feed::Whole(None)],
        (K::EachPrior, [x] | [_, x]) => vec![each(x), Feed::Whole(Some(Arg::Item))],
        (K::Slash | K::Backslash, [x]) if least_rank(&function_of(f)) < 2 => vec![whole(x)],
        (K::Slash | K::Backslash, [x]) => match each(x) {
            Feed::Items(items) if items.len() > 1 => vec![
                Feed::Whole(Some(Arg::Written(items[0].clone()))),
                Feed::Items(items[1..].into()),
            ],
            Feed::Unknown => vec![Feed::Whole(Some(Arg::Item)), Feed::Unknown],
            _ => return None, // it has too few items to call `f`
        },
        (K::Slash | K::Backslash, [x, y @ ..]) => {
            (std::iter::once(whole(x)).chain(y.iter().map(each))).collect()
        }
        _ => return None,
    })
}

/// `node` as the function of an [`Application`].
fn function_of(node: &SyntaxNode) -> SyntaxElement {
    let node = unparen(node);
    ast::word_of(&node).map_or_else(|| node.into(), Into::into)
}

/// The projection `node` is, down to its function, with how many arguments
/// it awaits; `None` for anything else.
fn projection(node: &SyntaxNode, steps: usize) -> Option<(Application, usize)> {
    let steps = steps.checked_sub(1)?;
    let projection = Application::written(node)?.reduced(steps);
    let awaits = projection.awaits(steps)?;
    Some((projection, awaits))
}

/// The fewest arguments that `function` runs with, as far as its text says:
/// [one of q's](builtins::rank) as many as that takes, a lambda as many as its
/// signature has, a projection those it awaits, and one an iterator derives
/// from any of these as many as that, but one for an accumulator or `':`, and
/// two at most for `/:` and `\:`.
#[must_use]
pub fn least_rank(function: &SyntaxElement) -> usize {
    rank_within(function, MAX_ARGS)
}

/// The function that `/:`, `\:` or `':` derives `function` from, through any
/// other iterators but an accumulator: `f` of `f/:` and `f'/:`. These call it
/// on two arguments at most: `f/:` given more only projects while they are
/// fewer than `f` has parameters, else it is a `rank` error.
#[must_use]
pub fn paired(function: &SyntaxElement) -> Option<SyntaxElement> {
    let (mut f, iterator) = derived(function.as_node()?)?;
    if !matches!(iterator, K::EachLeft | K::EachRight | K::EachPrior) {
        return None;
    }
    while let Some((inner, iterator)) = derived(&f) {
        if matches!(iterator, K::Slash | K::Backslash) {
            return None;
        }
        f = inner;
    }
    Some(function_of(&f))
}

/// [`least_rank`], reading at most `steps` projections of one another.
fn rank_within(function: &SyntaxElement, steps: usize) -> usize {
    let node = match function {
        SyntaxElement::Token(word) => {
            return builtins::rank(word.text()).map_or(1, |(least, _)| least);
        }
        SyntaxElement::Node(node) => node,
    };
    if let Some((f, iterator)) = derived(node) {
        return match iterator {
            K::Each => rank_within(&function_of(&f), steps),
            // Given one argument, these call a function that takes one.
            K::EachLeft | K::EachRight => rank_within(&function_of(&f), steps).min(2),
            _ => 1,
        };
    }
    if let Some(lambda) = Lambda::cast(node.clone()) {
        return lambda.param_slots().unwrap_or(1);
    }
    projection(node, steps).map_or(1, |(_, awaits)| awaits)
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

/// The items of the list `list` that q applies the first of to the others,
/// as `value` and `eval` do: not one alone, for which `value` signals
/// `length` and which `eval` takes as data, nor more than a function takes.
pub(crate) fn applied_list(list: &SyntaxNode) -> Option<Vec<SyntaxNode>> {
    items(list).filter(|items| (2..=MAX_ARGS + 1).contains(&items.len()))
}

/// The arguments that the list `x` gives a function: none if it isn't
/// written out. `None` for a projection of a list (`(;y)`), which is no list,
/// and for one longer than [`MAX_ARGS`], which is a `rank` error.
fn listed(x: &Arg) -> Option<Slots> {
    let Some(slots) = x.node().and_then(list_slots) else {
        return Some(Vec::new());
    };
    match slots.len() {
        0 => Some(vec![None]), // `f . ()` is `f[]`
        1..=MAX_ARGS => (slots.iter())
            .all(|s| s.as_ref().and_then(Arg::node).is_some())
            .then_some(slots),
        _ => None,
    }
}

/// Is `node` written as data, which `@` and `.` given three arguments amend,
/// where they trap a function: a literal, a vector or a list?
fn is_data(node: &SyntaxNode) -> bool {
    ast::is_literal(node) || node.kind() == K::ListExpr
}

/// Is `node` written as something with no items: a literal but a string or
/// bytes, or a function, q's own by name?
fn is_atom(node: &SyntaxNode) -> bool {
    match node.kind() {
        K::LiteralExpr => first_token(node)
            .is_some_and(|t| !matches!(t.kind(), K::String | K::ByteList | K::BooleanList)),
        K::IdentExpr => ast::is_reserved(node),
        // A projection of `enlist`.
        K::ListExpr => items(node).is_none(),
        K::FileSymbolExpr | K::Lambda | K::VerbExpr | K::AdverbExpr => true,
        _ => false,
    }
}

/// The application of `enlist` that `node` is, with any slots.
fn enlisted(node: &SyntaxNode) -> Option<Slots> {
    if !matches!(node.kind(), K::ApplyExpr | K::IndexExpr | K::BinExpr) {
        return None;
    }
    let enlist = Application::of(node).filter(|a| a.word() == "enlist")?;
    (!enlist.args.is_empty()).then_some(enlist.args) // `enlist . x`
}

/// The slots of a list written out, or of a projection of one (`(;y)`).
fn list_slots(node: &SyntaxNode) -> Option<Slots> {
    let written = |x: &SyntaxNode| Some(Arg::Written(unparen(x)));
    match node.kind() {
        K::ListExpr => Some(match ast::slots(node).as_slice() {
            [None] => Vec::new(),
            slots => slots.iter().map(|s| written(s.as_ref()?)).collect(),
        }),
        K::VectorExpr => Some(node.children().map(|x| Some(Arg::Written(x))).collect()),
        _ => enlisted(node),
    }
}

/// The items of a list written out, each without parentheses: `(x;y)`, a
/// vector, `enlist x`, `enlist[x;y]`, `""` or `0x`. `None` of anything else,
/// a projection of a list (`(;y)`) included.
#[must_use]
pub fn items(list: &SyntaxNode) -> Option<Vec<SyntaxNode>> {
    if list.kind() == K::LiteralExpr {
        let empty = first_token(list).is_some_and(|t| matches!(t.text(), "\"\"" | "0x"));
        return empty.then(Vec::new);
    }
    (list_slots(list)?.iter())
        .map(|slot| slot.as_ref()?.node().cloned())
        .collect()
}

/// The symbol literals `node` is, without parentheses: one for `` `a ``,
/// each item of a list of them written out, `` `a`b `` or ``(`a;`b)``;
/// `None` for anything else.
#[must_use]
pub fn symbols(node: &SyntaxNode) -> Option<Vec<Literal>> {
    let node = unparen(node);
    let symbol = |node: SyntaxNode| Literal::cast(node).filter(|l| l.symbol().is_some());
    match items(&node) {
        Some(items) if items.is_empty() => None,
        Some(items) => items.into_iter().map(symbol).collect(),
        None => Some(vec![symbol(node)?]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every call that `src` makes, outer first.
    fn calls(src: &str) -> Vec<Application> {
        (q_parser::parse(src).syntax().descendants())
            .flat_map(|node| applications(&node))
            .collect()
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
            let node = q_parser::parse(src)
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

    /// A nested application makes as many calls as its depth, not a power of
    /// it, and a long list as many as its length, though two are crossed.
    #[test]
    fn nested_and_wide_applications_are_cheap() {
        let nested = [
            (".[;", "]enlist"),
            (".[enlist;;][", ";0]"),
            ("f'[", ";x]"),
            ("(", ")f'x"),
            ("(", ")'[;x]"),
            ("(", "[;x])'"),
            ("enlist . ", ""),
            (".[enlist;", "]"),
            ("@[", "[x];x]"),
        ];
        let nested =
            nested.map(|(open, close)| format!("{}(1;2){}", open.repeat(60), close.repeat(60)));
        let items = "`a;".repeat(5000) + "`a";
        let chain = format!("f{}", "[x]".repeat(300));
        let wide = [
            format!("({items})f'x"),
            format!("f .({items})"),
            format!("({items})f/:\\:({items})"),
            chain,
        ];
        for src in nested.iter().chain(&wide) {
            let made = calls(src).len();
            assert!(made < 40_000, "{made} calls");
        }
    }

    /// `call`'s function and arguments, `_` for an empty slot and `?` for an
    /// item that is not written out, and what else it says of itself.
    fn shown(call: &Application) -> String {
        let text = |e: &SyntaxElement| e.to_string().trim().to_string();
        let mut out = text(&call.function) + ":";
        for arg in &call.args {
            out += " ";
            out += &match arg {
                Some(Arg::Written(x)) => text(&x.clone().into()),
                Some(Arg::Item) => "?".into(),
                None => "_".into(),
            };
        }
        for (said, word) in [
            (call.trapped, " trapped"),
            (!call.runs, " never"),
            (call.certainty == Certainty::UnlessEmpty, " unless empty"),
            (call.certainty == Certainty::Accumulator, " first"),
            (call.is_amend(), " amend"),
        ] {
            out += if said { word } else { "" };
        }
        out
    }

    /// `(source, the calls its first application makes)`.
    #[rustfmt::skip]
    const APPLICATIONS: &[(&str, &[&str])] = &[
        ("f x", &["f: x"]),
        ("(f)@(x)", &["f: x"]),
        ("f[x;;(y)]", &["f: x _ y"]),
        ("f[]", &["f: _"]),
        ("f . (x;(y))", &["f: x y"]),
        ("f . enlist x", &["f: x"]),
        ("f . x", &["f:"]),
        ("f . ()", &["f: _"]),
        ("@[f;x]", &["f: x"]),
        ("@[f;x;e]", &["f: x trapped"]),
        (".[f;enlist[x;y];e]", &["f: x y trapped"]),
        ("@[f;;e]", &["@: f _ e"]),
        ("@[f;x;g;y]", &["@: f x g y amend"]),
        ("@[f;x;g;y;z]", &["@: f x g y z"]), // a 'rank error
        ("value(f;1;2;3;4;5;6;7;8)", &["f: 1 2 3 4 5 6 7 8"]),
        ("value(f;1;2;3;4;5;6;7;8;9)", &["value: (f;1;2;3;4;5;6;7;8;9)"]), // a 'rank error
        (".Q.trp[f;(x);e]", &["f: x trapped"]),
        (".Q.trpd[f;(x;y);e]", &["f: x y trapped"]),
        (".Q.trpd[f;x;e]", &["f: trapped"]),
        (".Q.trp[f;x]", &[".Q.trp: f x"]),
        // One applying another.
        (".[@;(f;x)]", &["f: x"]),
        (".[(@);(f;x;e)]", &["f: x trapped"]),
        ("(@) . (f;x;e)", &["f: x trapped"]),
        (".Q.trp . (f;x;e)", &["f: x trapped"]),
        (".Q.trpd[.Q.trp;(f;x;e);g]", &["f: x trapped"]),
        (".[.;(f;(x;y))]", &["f: x y"]),
        (".[.;(.;(f;enlist x))]", &["f: x"]),
        (".[@;(f;x;g;y)]", &["@: f x g y amend"]),
        // A projection given the rest: empty slots from the left, then more.
        ("f[;y]x", &["f: x y"]),
        ("f[;y][x;z]", &["f: x y z"]),
        ("f[;;z][;y]x", &["f: x y z"]),
        ("f[;y;]x", &["f: x y _"]),
        ("f[;y]@x", &["f: x y"]),
        ("@[f[;y];x;e]", &["f: x y trapped"]),
        ("f[x]y", &["f[x]: y"]), // `f` may take one argument
        ("f[]x", &["f[]: x"]),
        ("f[;y][]", &["f[;y]: _"]),
        ("set[x]y", &["set: x y"]),
        ("{[a;b]a}[x]y", &["{[a;b]a}: x y"]),
        ("{[a]a}[x]y", &["{[a]a}[x]: y"]),
        ("@[f;;e]x", &["f: x trapped"]),
        ("@[;x]f", &["f: x"]),
        ("@[f]x", &["f: x"]),
        ("@[f;][x;e]", &["@[f;]: x e"]), // `@[f;]` takes one more
        (".[;(x;y);e]f", &["f: x y trapped"]),
        (".Q.trp[f][x;e]", &["f: x trapped"]),
        ("@[@[f;;e];x]", &["f: x trapped"]),
        ("@[@[f;;e];x;g]", &["f: x trapped"]),
        ("@[x;;:;y]i", &["@: x i : y amend"]),
        (".[f;(;y)]", &[".: f (;y)"]), // `(;y)` is a projection, no list
        (".[f;enlist[;y]]", &[".: f enlist[;y]"]),
        (".[f;enlist[;y]x]", &["f: x y"]),
        ("((@)f)x", &["(@)f: x"]), // `(@)f` is monadic
        // A vector is a list, and an iterator's function has no one row.
        (".[f;`a`b]", &["f: `a `b"]),
        ("f . 1 2", &["f: 1 2"]),
        (".[f;(1;2;3;4;5;6;7;8)]", &["f: 1 2 3 4 5 6 7 8"]),
        (".[f;1 2 3 4 5 6 7 8 9]", &[".: f 1 2 3 4 5 6 7 8 9"]), // a 'rank error
        ("f'[x;y]", &["f: ? ? unless empty"]),
        ("x f'y", &["f: ? ? unless empty"]),
        ("each[f;x]", &["f: ? unless empty"]),
        ("f'[;y]x", &["f: ? ? unless empty"]),
        // An iterator calls its function for each item, the last first.
        ("f each `a`i", &["f: `i", "f: `a"]),
        ("f peach (`a;`i)", &["f: `i", "f: `a"]),
        ("f each enlist `i", &["f: `i"]),
        ("f each `i", &["f: `i"]),
        ("f'[`a`i;1 2]", &["f: `i 2", "f: `a 1"]),
        ("`a`i f'(1;x)", &["f: `i x", "f: `a 1"]),
        ("`a`i f'x", &["f: `i ? unless empty", "f: `a ? unless empty"]),
        ("`a`i f'5", &["f: `i 5", "f: `a 5"]),
        ("`a`i f'{x}", &["f: `i {x}", "f: `a {x}"]),
        ("`a`i f'\"xy\"", &["f: `i ? unless empty", "f: `a ? unless empty"]),
        ("`i f'(;1)", &["f: `i (;1)"]), // a projection is an atom
        ("`i f'( 1; )", &["f: `i ( 1; )"]),
        ("`i f'1 2", &["f: `i 2", "f: `i 1"]),
        ("`a`i f\\:1 2", &["f: `i 1 2", "f: `a 1 2"]),
        ("1 2 f/:`a`i", &["f: 1 2 `i", "f: 1 2 `a"]),
        ("f/:[x;`a`i]", &["f: x `i", "f: x `a"]),
        ("`a`i f/:\\:1 2", &["f: `i 2", "f: `i 1", "f: `a 2"]),
        ("f''[(`a`b;`c`i)]", &["f: `i", "f: `c", "f: `b", "f: `a"]),
        ("each[f;`a`i]", &["f: `i", "f: `a"]),
        ("peach[f]`a`i", &["f: `i", "f: `a"]),
        ("(f')`a`i", &["f: `i", "f: `a"]),
        (".[f';(`a`i;1 2)]", &["f: `i 2", "f: `a 1"]),
        ("@[f';`a`i;e]", &["f: `i trapped", "f: `a trapped"]),
        ("f[;1]each `a`i", &["f: `i 1", "f: `a 1"]),
        ("f[`i]each 1 2", &["f[`i]: 2", "f[`i]: 1"]), // `f` may take one argument
        ("set[`i]each 1 2", &["set: `i 2", "set: `i 1"]),
        ("f'[;1 2]`a`i", &["f: `i 2", "f: `a 1"]),
        ("@[f;;e]each `a`i", &["f: `i trapped", "f: `a trapped"]),
        (".[f]each((`a;1);(`b;2);(`i;3))", &["f: `i 3", "f: `b 2", "f: `a 1"]),
        (".[f]each(`a`b;`c`i)", &["f: `c `i", "f: `a `b"]),
        (".'[set;(`a`b;`c`i)]", &["set: `c `i", "set: `a `b"]),
        (".'[f;(`a`b;`c`i)]", &[".: ? `c`i unless empty", ".: ? `a`b unless empty"]), // `f` may be a list of functions
        ("@[`i;;:;]'[`a`b;1 2]", &["@: `i `b : 2 amend", "@: `i `a : 1 amend"]),
        ("(f;g)@'`a`i", &["g: `i", "f: `a"]),
        ("(f;g)@\\:`i", &["g: `i", "f: `i"]),
        // The function may run, unless there is nothing to run it on.
        ("f each 1 2", &["f: 2", "f: 1"]),
        ("f each x", &["f: ? unless empty"]),
        ("f'[1 2;3 4]", &["f: 2 4", "f: 1 3"]),
        ("f'[;1]", &["f: _ 1"]), // a projection
        ("f each()", &["f: ? never unless empty"]),
        ("f'[();1]", &["f: ? 1 never unless empty"]),
        ("f''[enlist()]", &["f: ? never unless empty"]),
        ("(f')'[();x]", &["f: ? ? never unless empty"]),
        ("`a`b f'(`i;1;2)", &["f: ? ? never unless empty"]),
        ("`a f'(1;2;`i)", &["f: `a `i", "f: `a 2", "f: `a 1"]),
        ("1 2 f'(1;2;`i)", &["f: ? ? never unless empty"]), // a 'length error
        ("`a`i f'1 2 3", &["f: ? ? never unless empty"]),
        ("f each\"\"", &["f: ? never unless empty"]),
        ("f each 0x", &["f: ? never unless empty"]),
        ("f each 0x0102", &["f: ? unless empty"]),
        ("f each enlist . x", &["f: ? unless empty"]),
        // Parallel each of a function of one argument, each prior of two.
        ("f':[`a`i]", &["f: `i", "f: `a"]),
        ("set':[`a`i]", &["set: `i ?", "set: `a ?"]),
        ("set':[(`a;`i)]", &["set: `i ?", "set: `a ?"]),
        ("1 set':`a`i", &["set: `i ?", "set: `a ?"]),
        ("`i set':1", &["set: `i 1"]),
        ("`i set':1 2", &["set: 2 ?", "set: 1 ?"]),    // only the first item's prior
        ("set':[`i]", &["set':: `i"]), // an atom has no items
        ("set[;1]':[`a`i]", &["set: `i 1", "set: `a 1"]),
        ("{[a;b]a}':[`a`i]", &["{[a;b]a}: `i ?", "{[a;b]a}: `a ?"]),
        ("{[a;b;c]a}[;;0]':[`a`i]", &["{[a;b;c]a}: `i ? 0", "{[a;b;c]a}: `a ? 0"]),
        ("@[`b;;:;]':[`a`i]", &["@: `b `i : ? amend", "@: `b `a : ? amend"]),
        ("(set)prior`a`i", &["set: `i ?", "set: `a ?"]),
        ("prior[set;`a`i]", &["set: `i ?", "set: `a ?"]),
        ("f prior`a`i", &["f: `i", "f: `a"]),
        ("set':[;`a`i]", &["set: `i _", "set: `a _"]),
        // These iterators derive a function of two arguments, whatever `f` is.
        ("f/:[1;2;3]", &["f/:: 1 2 3"]),
        ("f'\\:[1;2;3]", &["f'\\:: 1 2 3"]),
        ("f':'[1;2;3]", &["f':: 1 2 3"]),
        ("(`a`i f':)y", &["`a`i f':: y"]), // q calls `f':` at once
        // An accumulator may take a count of steps, not an argument.
        ("f/[`i;1 2]", &["f: `i 2 first", "f: `i 1 first"]),
        ("`i f\\1 2", &["f: `i 2 first", "f: `i 1 first"]),
        ("each[f;x;y]", &["each: f x y"]), // a 'rank error
        ("f/[1 2]", &["f: 1 2 first"]),
        ("`i over x", &["`i: x first"]),
        ("(set/)(`a;1;2)", &["set: `a 2 first", "set: `a 1 first"]),
        ("set/[x]", &["set: ? ? first"]),
        ("set/[enlist`a]", &["set/: enlist`a"]), // calls nothing
        // An operator given its left argument alone is a projection.
        ("(x+)y", &["+: x y"]),
        ("(`a`i set')1 2", &["set: `i 2", "set: `a 1"]),
        // Given one argument, `/:` calls a function of one parameter.
        ("g/:[x]y", &["g/:[x]: y"]),
        ("set/:[`i]1 2", &["set: `i 2", "set: `i 1"]),
    ];

    /// `(source, the call that takes its first `t`)`.
    #[rustfmt::skip]
    const CALL_OF: &[(&str, Option<&str>)] = &[
        ("f t", Some("f: t")),
        ("t x", Some("t: x")),
        ("g f t", Some("f: t")),
        ("f each (g t;1)", Some("g: t")),
        ("f(1;(t))", Some("f: (1;(t))")),
        ("f(;t)", Some("f: (;t)")),
        ("f enlist t", Some("f: enlist t")),
        ("f enlist[1;t]", Some("f: enlist[1;t]")),
        ("f .(1;t)", Some("f: 1 t")),
        (".[@;enlist[f;t]]", Some("f: t")),
        ("f[t;]x", Some("f: t x")),
        ("(1;f[t;])x", Some("f: t _")), // the list is applied, not `f`
        ("g f[t;]", Some("f: t _")),
        ("@[(t);`a;:;1]", Some("@: t `a : 1 amend")),
        ("f'[1 2;(3;t)]", Some("f: 2 t")),
        ("f {t}", None),
        ("a:t", None),
        ("(1;t)", None),
    ];

    #[test]
    fn calls_that_take_a_node() {
        for &(src, want) in CALL_OF {
            let root = q_parser::parse(src).syntax();
            let mut names = root.descendants().filter(|n| n.kind() == K::IdentExpr);
            let node = names.find(|n| n.to_string().trim() == "t").expect(src);
            let got = call_of(&node).map(|call| shown(&call));
            assert_eq!(got.as_deref(), want, "{src}");
        }
    }

    /// Looking up a name's call reads neither the calls further out nor the
    /// rest of its list: for these names that would take a minute.
    #[test]
    fn looking_up_every_name_is_cheap() {
        let start = std::time::Instant::now();
        let items = "`t upsert 1;".repeat(5000);
        for src in [
            format!("f each ({items}1)"),
            format!("x in ({}t)", "t;".repeat(5000)),
        ] {
            let root = q_parser::parse(&src).syntax();
            let is_name = |n: &SyntaxNode| matches!(n.kind(), K::IdentExpr | K::LiteralExpr);
            for name in root.descendants().filter(is_name) {
                let _ = call_of(&name);
            }
        }
        assert!(start.elapsed().as_secs() < 10, "{:?}", start.elapsed());
    }

    /// `(a derived function, the function that iterates over pairs)`.
    const PAIRED: &[(&str, Option<&str>)] = &[
        ("f/:", Some("f")),
        ("(f'\\:)", Some("f")),
        ("{x}':", Some("{x}")),
        ("f'", None),
        ("f/:'", None),
        ("f//:", None),
        ("f", None),
    ];

    #[test]
    fn paired_functions() {
        for &(src, want) in PAIRED {
            let statement = q_parser::parse(src).syntax().first_child().expect(src);
            let got = paired(&function_of(&statement));
            assert_eq!(got.map(|f| f.to_string()).as_deref(), want, "{src}");
        }
    }

    #[test]
    fn calls_of_applications() {
        for &(src, want) in APPLICATIONS {
            let root = q_parser::parse(src).syntax();
            let first = root.descendants().find(|n| Application::of(n).is_some());
            let calls = applications(&first.expect(src));
            let got: Vec<_> = calls.iter().map(shown).collect();
            assert_eq!(got, want, "source {src:?}");
        }
    }
}
