//! Which literals q 4.1 joins into one vector (`1 2.5`, `12:00 12:30:45`).
//!
//! q's rule, found by running every pair and triple of literal forms, and
//! 15 000 random vectors, through `parse`:
//!
//! 1. **The last item decides the type.** A type letter on it decides
//!    alone (`1 2j`, `2020.01.02 2020.01m`). Without one the type widens:
//!    a long vector to float if any item is a float (`1 2.5`), and a clock
//!    vector (minute, second, time) to its widest clock (`12:00 12:30:45`),
//!    or to a timespan if any item is a timestamp or datetime with a time
//!    of day (`2020.01.02D12:00 12:00`).
//! 2. **Every other item must fit that type.** A type letter fits only on
//!    the last item (`1j 2` is an error), except on a clock, which fits a
//!    clock vector no wider than itself. The untyped nulls `0N` and `0n`
//!    fit every vector and decide nothing (`0n` still widens a long vector,
//!    as a float); the infinities `0W` and `0w` fit every vector but a
//!    guid's. Otherwise [`fits`] says, by type.
//!
//! Some forms only fit narrowly, as q reads each item with the vector
//! type's own parser: an exponent float (`1e5`) fits only a real or float
//! vector, a datetime with only an hour (`2020.01.02T12`) only a month,
//! date or datetime vector, and a date fits a month vector only if its day
//! could be a month (q reads `2020.01.02` there as `2020.02`). A first
//! item ending in `:` fits only a clock vector, apart from `12:` (a plain
//! minute) and `12:30:` (a minute vector only). A sign changes nothing.

use crate::{SyntaxKind, SyntaxNode, SyntaxToken};

/// The types of q's atoms, numbered as q numbers them (`type 1b` is
/// `-1h`). The clock types are last, in order of width.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub(super) enum Ty {
    Bool = 1,
    Guid = 2,
    Byte = 4,
    Short = 5,
    Int = 6,
    Long = 7,
    Real = 8,
    Float = 9,
    Char = 10,
    Symbol = 11,
    Timestamp = 12,
    Month = 13,
    Date = 14,
    Datetime = 15,
    Timespan = 16,
    Minute = 17,
    Second = 18,
    Time = 19,
}

impl Ty {
    fn is_clock(self) -> bool {
        self >= Ty::Minute
    }
}

/// How an item fits a vector, beyond its type.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Form {
    Plain,
    /// `0N`, `0n`.
    Null,
    /// `0W`, `0w`.
    Infinity,
    /// `1e5`.
    Exponent,
    /// A clock time: `12:00`, `12:30u`.
    Clock,
    /// `12:30:45:`, which fits only a clock vector.
    ClockOnly,
    /// A timestamp or datetime with a time of day.
    Instant,
    /// A datetime with only an hour: `2020.01.02T12`.
    Hour,
    /// A date whose day isn't a month (`2020.01.13`).
    LateDay,
}

/// One item of a vector: its type, its type letter (if any) and its form.
#[derive(Clone, Copy, Debug)]
pub(super) struct Item {
    ty: Ty,
    letter: Option<Ty>,
    form: Form,
}

impl Item {
    /// An item with a type letter that fits only last: `2j`, `0Nd`, `5p`.
    pub(super) fn has_type_letter(self) -> bool {
        self.letter.is_some() && self.form != Form::Clock
    }
}

/// The item a literal token makes.
pub(super) fn item(kind: SyntaxKind, text: &str) -> Item {
    use SyntaxKind as K;
    let text = text.trim_start_matches('-');
    let plain = |ty, form| Item {
        ty,
        letter: None,
        form,
    };
    let typed = |ty| Item {
        ty,
        letter: Some(ty),
        form: Form::Plain,
    };
    match kind {
        K::Integer => match text {
            "0N" => plain(Ty::Long, Form::Null),
            "0W" => plain(Ty::Long, Form::Infinity),
            _ if text.ends_with('h') => typed(Ty::Short),
            _ if text.ends_with('i') => typed(Ty::Int),
            _ if text.ends_with('j') => typed(Ty::Long),
            _ => plain(Ty::Long, Form::Plain),
        },
        K::Float => match text {
            "0n" => plain(Ty::Float, Form::Null),
            "0w" => plain(Ty::Float, Form::Infinity),
            _ if text.ends_with('e') => typed(Ty::Real),
            _ if text.ends_with('f') => typed(Ty::Float),
            _ if text.contains('e') => plain(Ty::Float, Form::Exponent),
            _ => plain(Ty::Float, Form::Plain),
        },
        // `0Nd`
        K::Date if text.len() == 3 => typed(Ty::Date),
        K::Date if text[8..] > *"12" => plain(Ty::Date, Form::LateDay),
        K::Date => plain(Ty::Date, Form::Plain),
        K::Month => typed(Ty::Month),
        K::Guid => typed(Ty::Guid),
        // `5p`, `0Np`
        K::Timestamp if text.ends_with('p') => typed(Ty::Timestamp),
        K::Timestamp if text.contains(':') => plain(Ty::Timestamp, Form::Instant),
        K::Timestamp => plain(Ty::Timestamp, Form::Plain),
        K::Timespan if text.ends_with('n') => typed(Ty::Timespan),
        K::Timespan => plain(Ty::Timespan, Form::Plain),
        K::Datetime if text.ends_with('z') => typed(Ty::Datetime),
        K::Datetime if text.contains(':') => plain(Ty::Datetime, Form::Instant),
        K::Datetime => plain(Ty::Datetime, Form::Hour),
        // `5u`, `5v`, `5t`
        K::Minute if !text.contains(':') => typed(Ty::Minute),
        K::Second if !text.contains(':') => typed(Ty::Second),
        _ if !text.contains(':') => typed(Ty::Time),
        _ => clock(text),
    }
}

/// A clock time. Its type comes from its shape; its letter, if any,
/// decides only as the last item (`12:30:45t` is a second earlier on).
fn clock(text: &str) -> Item {
    let item = |ty, letter, form| Item { ty, letter, form };
    if let Some(body) = text.strip_suffix(':') {
        return match body.matches(':').count() {
            0 => item(Ty::Minute, None, Form::Clock),
            1 => item(Ty::Minute, Some(Ty::Minute), Form::Clock),
            _ if body.ends_with(char::is_numeric) && !body.contains('.') => {
                item(Ty::Second, None, Form::ClockOnly)
            }
            _ => item(Ty::Time, None, Form::ClockOnly),
        };
    }
    let shape = if text.contains('.') {
        Ty::Time
    } else if text.matches(':').count() >= 2 {
        Ty::Second
    } else {
        Ty::Minute
    };
    let letter = match text.as_bytes().last() {
        Some(b'u') => Some(Ty::Minute),
        Some(b'v') => Some(Ty::Second),
        Some(b't') => Some(Ty::Time),
        _ => None,
    };
    item(shape, letter, Form::Clock)
}

/// The vector's type and the indices of the items that don't fit it.
pub(super) fn misfits(items: &[Item]) -> (Ty, Vec<usize>) {
    // Untyped nulls decide nothing: the last other item decides.
    let Some(d) = items.iter().rposition(|i| i.form != Form::Null) else {
        return (widen(items, Ty::Long), Vec::new());
    };
    let decider = items[d];
    let last = d + 1 == items.len();
    let ty = match decider.letter {
        // A clock keeps its shape when nulls follow it.
        Some(_) if decider.form == Form::Clock && !last => decider.ty,
        Some(letter) if last => letter,
        Some(_) => return (decider.ty, vec![d]),
        None => widen(items, decider.ty),
    };
    (ty, (0..d).filter(|&i| !fits(ty, items[i])).collect())
}

/// An untyped last item's type, widened by the others: a long to a float,
/// a clock to the widest clock, or to a timespan beside an instant.
fn widen(items: &[Item], ty: Ty) -> Ty {
    if ty == Ty::Long && items.iter().any(|i| i.ty == Ty::Float) {
        return Ty::Float;
    }
    if !ty.is_clock() {
        return ty;
    }
    if items.iter().any(|i| i.form == Form::Instant) {
        return Ty::Timespan;
    }
    let clocks = items
        .iter()
        .filter(|i| matches!(i.form, Form::Clock | Form::ClockOnly));
    clocks.map(|i| i.ty).max().unwrap_or(ty)
}

/// Does `item`, not the last, fit a vector of type `ty`?
fn fits(ty: Ty, item: Item) -> bool {
    use Ty::{Date, Datetime, Float, Long, Month, Real, Timespan, Timestamp};
    match item.form {
        Form::Null => true,
        Form::Infinity => ty != Ty::Guid,
        Form::Clock if item.letter.is_some() => ty.is_clock() && ty <= item.ty,
        _ if item.letter.is_some() => false,
        Form::ClockOnly => ty.is_clock(),
        Form::Exponent => matches!(ty, Real | Float),
        Form::Hour => matches!(ty, Month | Date | Datetime),
        Form::LateDay if ty == Month => false,
        _ => match ty {
            Ty::Guid | Ty::Bool | Ty::Byte | Ty::Char | Ty::Symbol => false,
            Ty::Short | Ty::Int | Long => item.ty == Long,
            Real | Float => matches!(item.ty, Long | Float),
            Timestamp | Timespan => true,
            Month => item.ty == Date,
            Date | Datetime => matches!(item.ty, Timestamp | Date | Datetime),
            Ty::Minute | Ty::Second => item.ty.is_clock() || item.ty == Long,
            Ty::Time => item.ty.is_clock() || matches!(item.ty, Long | Float),
        },
    }
}

/// Is `node` a list literal that q joins into a simple vector? A vector
/// literal (`1 2`, `10b`, `` `x`y ``, `"xy"`, `0x0102`), or a list or
/// dictionary literal whose items are all atom literals of one type
/// (`(1;0N)`, `([a:1;b:2])`; one entry, `([a:1])`, is enlisted). Anything
/// computed (`1+1`, `enlist 1`) is unknown, so it isn't.
#[must_use]
pub fn joins_to_vector(node: &SyntaxNode) -> bool {
    use SyntaxKind as K;
    match node.kind() {
        K::VectorExpr => true,
        K::LiteralExpr | K::FileSymbolExpr => {
            crate::first_token(node).is_some_and(|t| is_vector_token(&t))
        }
        K::ListExpr => {
            entries(node).is_some_and(|items| same_atom_type(items.map(|i| i.first_child())))
        }
        K::DictExpr => node
            .children()
            .find(|c| c.kind() == K::ArgList)
            .and_then(|args| entries(&args))
            .is_some_and(|items| same_atom_type(items.map(|i| entry_value(&i)))),
        _ => false,
    }
}

/// The entries of `(a;b)` or `[a;b]`, or `None` if one is empty: a
/// trailing one (`(1;)`) has no node.
fn entries(node: &SyntaxNode) -> Option<impl Iterator<Item = SyntaxNode> + use<>> {
    let stmts = node.children().filter(|c| c.kind() == SyntaxKind::ExprStmt);
    let semis = node
        .children_with_tokens()
        .filter(|t| t.kind() == SyntaxKind::Semi)
        .count();
    (stmts.clone().count() == semis + 1).then_some(stmts)
}

/// Are there values, all atom literals of one type?
fn same_atom_type(values: impl Iterator<Item = Option<SyntaxNode>>) -> bool {
    let mut types = values.map(|v| v.as_ref().and_then(atom_literal));
    types
        .next()
        .flatten()
        .is_some_and(|ty| types.all(|t| t == Some(ty)))
}

/// The value `v` of a dictionary entry `k:v`.
fn entry_value(stmt: &SyntaxNode) -> Option<SyntaxNode> {
    let bin = stmt
        .first_child()
        .filter(|b| b.kind() == SyntaxKind::BinExpr)?;
    bin.children_with_tokens()
        .any(|t| t.kind() == SyntaxKind::Colon)
        .then(|| bin.children().nth(1))
        .flatten()
}

/// The type of an atom literal expression (`1`, `"x"`, `` `a ``).
fn atom_literal(node: &SyntaxNode) -> Option<Ty> {
    matches!(
        node.kind(),
        SyntaxKind::LiteralExpr | SyntaxKind::FileSymbolExpr
    )
    .then(|| crate::first_token(node))?
    .and_then(|t| atom_type(&t))
}

/// Is `token` a literal q reads as a vector: `10b`, `0x0102` or `0x`,
/// `"xy"` or `""`, `` `x`y ``?
fn is_vector_token(token: &SyntaxToken) -> bool {
    use SyntaxKind as K;
    let text = token.text();
    match token.kind() {
        K::Boolean => text.len() > 2,
        K::ByteList => !(3..=4).contains(&text.len()),
        K::String => !is_one_char(&text[1..text.len() - 1]),
        K::Symbol | K::FileSymbol => text.matches('`').count() > 1,
        _ => false,
    }
}

/// The q type of an atom literal token, or `None` if it isn't one.
fn atom_type(token: &SyntaxToken) -> Option<Ty> {
    use SyntaxKind as K;
    let text = token.text();
    let atom = !is_vector_token(token);
    match token.kind() {
        K::Boolean => atom.then_some(Ty::Bool),
        K::ByteList => atom.then_some(Ty::Byte),
        K::String => atom.then_some(Ty::Char),
        K::Symbol | K::FileSymbol => atom.then_some(Ty::Symbol),
        K::Integer
        | K::Float
        | K::Date
        | K::Month
        | K::Guid
        | K::Timestamp
        | K::Timespan
        | K::Datetime
        | K::Minute
        | K::Second
        | K::Time => {
            let item = item(token.kind(), text);
            Some(item.letter.unwrap_or(item.ty))
        }
        _ => None,
    }
}

/// Is a string's body one character: one byte (`é` is two), or one
/// escape (`\n`, `\012`)?
fn is_one_char(body: &str) -> bool {
    match body.as_bytes() {
        [_] => true,
        [b'\\', c] => b"ntr\\\"".contains(c),
        [b'\\', d @ ..] => d.len() == 3 && d.iter().all(u8::is_ascii_digit),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::{Ty, item, joins_to_vector, misfits};
    use crate::SyntaxKind;

    /// `(vector, its type in q 4.1, or None where q signals)`: a case for each
    /// branch of the rule, so it is tested without q (the q oracle covers
    /// thousands more).
    #[rustfmt::skip]
    const CASES: &[(&str, Option<Ty>)] = &[
        ("1 2j", Some(Ty::Long)),
        ("1j 2", None),
        ("1 2i", Some(Ty::Int)),
        ("1 2h", Some(Ty::Short)),
        ("1 2e", Some(Ty::Real)),
        ("1 2.5", Some(Ty::Float)),
        ("0n 1", Some(Ty::Float)),
        ("1e5 2.5", Some(Ty::Float)),
        ("1e5 2e", Some(Ty::Real)),
        ("1e5 0D", None),
        ("2020.01.02 2020.01m", Some(Ty::Month)),
        ("2020.01.13 2020.01m", None),
        ("2020.01.02 2020.01.02D12:00", Some(Ty::Timestamp)),
        ("2020.01.02D12:00 2020.01.02", Some(Ty::Date)),
        ("0D 5n", Some(Ty::Timespan)),
        ("0D10:23 2020.01.02", None),
        ("2020.01.02T12 2020.01m", Some(Ty::Month)),
        ("2020.01.02T12 0D", None),
        ("2001.12.25T12:44 2020.01.02", Some(Ty::Date)),
        ("0Nz 1", None),
        ("1 12:00", Some(Ty::Minute)),
        ("1.5 12:00", None),
        ("1.5 12:44:53.991", Some(Ty::Time)),
        ("12:00 12:44:53", Some(Ty::Second)),
        ("12:44:53 12:00", Some(Ty::Second)),
        ("2020.01.02D12:00 12:00", Some(Ty::Timespan)),
        ("2001.12.25T12:44 12:44:53", Some(Ty::Timespan)),
        ("2020.01.02D 12:00", None),
        ("12:30u 12:00", Some(Ty::Minute)),
        ("12:30u 12:44:53", None),
        ("12:44:53t 12:00", Some(Ty::Second)),
        ("12:44:53v 12:00", Some(Ty::Second)),
        ("12:44:53t 12:44:53.991", None),
        ("12:44:53t 0N", Some(Ty::Second)),
        ("12: 2020.01.02D12:00", Some(Ty::Timestamp)),
        ("12:30: 12:00", Some(Ty::Minute)),
        ("12:30: 12:44:53", None),
        ("12:30:45: 12:44:53.991", Some(Ty::Time)),
        ("12:30:45: 2020.01.02D12:00", None),
        ("12:30:45v: 12:00", Some(Ty::Time)),
        ("5p 0N", None),
        ("0N 0N", Some(Ty::Long)),
        ("0N 0n", Some(Ty::Float)),
        ("0W 2020.01.02", Some(Ty::Date)),
        ("-0W 2020.01.02", Some(Ty::Date)),
        ("0W 0Ng", None),
        ("0N 0Ng", Some(Ty::Guid)),
        ("1 0Ng", None),
        ("5u 12:00", None),
    ];

    #[test]
    fn vector_types_match_q() {
        for &(src, want) in CASES {
            let vector = crate::parse(src)
                .syntax()
                .descendants()
                .find(|n| n.kind() == SyntaxKind::VectorExpr);
            let items: Vec<_> = vector
                .expect(src)
                .descendants_with_tokens()
                .filter_map(rowan::NodeOrToken::into_token)
                .filter(|t| !t.kind().is_trivia())
                .map(|t| item(t.kind(), t.text()))
                .collect();
            let (ty, bad) = misfits(&items);
            let got = bad.is_empty().then_some(ty);
            assert_eq!(got, want, "{src}");
        }
    }

    /// `(d:value, does q join value into a simple vector)`: true exactly
    /// where q 4.1 signals on a dot read of `` `a`b!value `` or of the
    /// dictionary literal.
    #[rustfmt::skip]
    const JOINS: &[(&str, bool)] = &[
        ("d:1 2", true), ("d:10b", true), ("d:`x`y", true), ("d:\"xy\"", true), ("d:0x0102", true),
        ("d:(1;0N)", true), ("d:(1;-2)", true), ("d:(`x;`y)", true), ("d:(\"x\";\"y\")", true),
        ("d:(1;0W)", true), ("d:(1b;0b)", true), ("d:(`;`y)", true), ("d:(\"\\n\";\"y\")", true),
        ("d:(\"\\012\";\"y\")", true), ("d:(0x1;0x02)", true), ("d:(12:30u;12:00)", true), ("d:(12:30:45t;12:00:00.000)", true),
        ("d:(`:a;`b)", true), ("d:0x123", true),
        ("d:([a:1;b:2])", true), ("d:([a:1])", true), ("d:([a:2020.01.02;b:2020.01.03])", true),
        ("d:([a:`x;b:`y])", true),
        ("d:(0N;0Nd)", false), ("d:(0n;0N)", false), ("d:0x1", false), ("d:(\"\u{e9}\";\"y\")", false),
        ("d:(1;0n)", false), ("d:(1;2i)", false), ("d:(1;\"x\")", false), ("d:(1 2;3)", false),
        ("d:(();())", false), ("d:([a:1 2;b:3])", false), ("d:([a:1;b:1+1])", false),
        ("d:([a:\"xy\";b:\"z\"])", false), ("d:(1;)", false), ("d:(;1)", false),
        ("d:([a:1;])", false), ("d:1", false), ("d:`x", false), ("d:\"x\"", false),
    ];

    #[test]
    fn joins_to_vector_matches_q() {
        for &(src, want) in JOINS {
            let root = crate::parse(src).syntax();
            let value = root
                .descendants()
                .find(|n| n.kind() == SyntaxKind::BinExpr)
                .and_then(|bin| bin.children().nth(1))
                .expect(src);
            assert_eq!(joins_to_vector(&value), want, "{src}");
        }
    }
}
