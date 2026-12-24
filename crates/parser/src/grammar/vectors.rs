//! Which literals q joins into one vector (`1 2.5`, `12:00 12:30:45`).
//!
//! q's rule, checked against `parse` over random vectors of literals:
//!
//! 1. **The last item decides the type**, past any untyped nulls (`0N`,
//!    `0n`), which fit every vector. A type letter on it decides alone
//!    (`1 2j`, `2020.01.02 2020.01m`). Without one the type widens: a long
//!    vector to float if any item is a float (`1 2.5`), and a clock vector
//!    to the clock its longest word would be ([`Reader::of_length`]:
//!    `12:00 12:30:45` is a second vector, `2020.01.02D12:00 12:00` a
//!    timespan one).
//! 2. **q reads every item of a temporal vector with that type's reader**
//!    ([`q_lexer::temporal`]), letter and all: `12:30:45t 12:00` is a second
//!    vector, as a second ignores what follows it, and `1 12:00` a minute
//!    one, but `2020.01.01d 2020.01.02` is an error. A lettered last item is
//!    read without its letter, as alone.
//! 3. **An item of another vector fits by its type.** A type letter fits
//!    only on the last item (`1j 2` is an error), the infinities `0W` and
//!    `0w` fit every vector but a guid's, and an exponent float (`1e5`) only
//!    a real or float one. A char vector (`1 2c`) holds any item, as q reads
//!    each item's text as a char: a lone digit is that digit, anything else
//!    a blank. So does a vector ending in a word with the type letter `s`
//!    (`1h 2s` is `` `1h`2 ``), as q takes each item's text as a symbol. A
//!    sign changes nothing.

use crate::ast::{Dict, Literal, entry_value, runs_as_names, slots, unparen};
use crate::{SyntaxKind, SyntaxNode, SyntaxToken};
use q_lexer::temporal::Reader;
use smol_str::SmolStr;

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

/// The reader q reads the items of a `ty` vector with, for a temporal type.
fn reader_of(ty: Ty) -> Option<Reader> {
    Some(match ty {
        Ty::Month => Reader::Month,
        Ty::Date => Reader::Date,
        Ty::Datetime => Reader::Datetime,
        Ty::Timestamp => Reader::Timestamp,
        Ty::Timespan => Reader::Timespan,
        Ty::Minute => Reader::Minute,
        Ty::Second => Reader::Second,
        Ty::Time => Reader::Time,
        _ => return None,
    })
}

/// Does a clock word's own reader, which its type letter or length picks
/// ([`Reader::of_clock`]), read it? `lex` types as clocks only words that
/// have one.
fn reads_own(word: &str) -> bool {
    Reader::of_clock(word).is_some_and(|(reader, text)| reader.reads(text))
}

/// Is a literal token a clock word (`12:30`, `12:30:45v`; not `5u` or the
/// day timespan `0D12:30` or `0T12:30n`, whose day mark comes before its
/// `:`)?
fn is_clock_word(kind: SyntaxKind, text: &str) -> bool {
    use SyntaxKind as K;
    let colon = text.find(':');
    matches!(
        kind,
        K::Minute | K::Second | K::Time | K::Timespan | K::Timestamp
    ) && colon.is_some()
        && text.find(['D', 'T']).is_none_or(|d| colon < Some(d))
}

/// Is a literal token a clock word q can't read alone (`12:60`, `12:30:v`,
/// `-12:30:45.6:`)?
pub(super) fn unread(kind: SyntaxKind, text: &str) -> bool {
    is_clock_word(kind, text) && !reads_own(text)
}

/// The type of a clock reader's values.
fn ty_of(reader: Reader) -> Ty {
    match reader {
        Reader::Minute => Ty::Minute,
        Reader::Second => Ty::Second,
        Reader::Time => Ty::Time,
        Reader::Timestamp => Ty::Timestamp,
        _ => Ty::Timespan,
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
    /// A clock word: `12:00`, `123:45v`, `12:30:45.12345`.
    Clock,
    /// A number-like word that is no literal alone (`1a`), which q reads
    /// as text in a char or symbol vector ([`q_lexer::is_text_word`]).
    Text,
}

/// One item of a vector: its type, its type letter (if any), its form, and
/// its word.
#[derive(Clone, Debug)]
pub(super) struct Item {
    ty: Ty,
    letter: Option<Ty>,
    form: Form,
    word: SmolStr,
}

impl Item {
    /// An item with a type letter that fits only last: `2j`, `0Nd`, `5p`.
    pub(super) fn has_type_letter(&self) -> bool {
        self.letter.is_some() && self.form != Form::Clock
    }

    /// A word only a char or symbol vector holds ([`Form::Text`]).
    pub(super) fn is_text(&self) -> bool {
        self.form == Form::Text
    }

    /// A clock word its own reader doesn't read, as q does a literal alone
    /// or a vector's last item: `12:60`, `12:30:v`, `-12:30:45.6:`.
    pub(super) fn is_unread(&self) -> bool {
        self.form == Form::Clock && !reads_own(&self.word)
    }
}

/// The item a literal token makes.
pub(super) fn item(kind: SyntaxKind, word: &str) -> Item {
    use SyntaxKind as K;
    let item = |ty, letter, form| Item {
        ty,
        letter,
        form,
        word: SmolStr::new(word),
    };
    if kind == K::TextWord {
        return item(Ty::Char, None, Form::Text);
    }
    if is_clock_word(kind, word) {
        let letter = Reader::of_clock(word)
            .filter(|(_, t)| t.len() < word.len())
            .map(|(reader, _)| ty_of(reader));
        return item(ty_of(Reader::of_length(word)), letter, Form::Clock);
    }
    let text = word.trim_start_matches('-');
    let plain = |ty, form| item(ty, None, form);
    let typed = |ty| item(ty, Some(ty), Form::Plain);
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
        // `0Nd`, `2020.01.02d`
        K::Date if text.ends_with('d') => typed(Ty::Date),
        K::Date => plain(Ty::Date, Form::Plain),
        K::Month => typed(Ty::Month),
        K::NumChar => typed(Ty::Char),
        K::NumSymbol => typed(Ty::Symbol),
        K::Guid => typed(Ty::Guid),
        // `5p`, `0Np`
        K::Timestamp if text.ends_with('p') => typed(Ty::Timestamp),
        K::Timestamp => plain(Ty::Timestamp, Form::Plain),
        // `5n`, `0Nn`
        K::Timespan if text.ends_with('n') => typed(Ty::Timespan),
        K::Timespan => plain(Ty::Timespan, Form::Plain),
        K::Datetime if text.ends_with('z') => typed(Ty::Datetime),
        K::Datetime => plain(Ty::Datetime, Form::Plain),
        // Not clocks: `5u`, `5v`, `5t`
        K::Minute => typed(Ty::Minute),
        K::Second => typed(Ty::Second),
        _ => typed(Ty::Time),
    }
}

/// The vector's type and the indices of the items that don't fit it,
/// clock words q can't read included.
pub(super) fn misfits(items: &[Item]) -> (Ty, Vec<usize>) {
    // Untyped nulls and text decide nothing: the last other item decides,
    // or the vector is of longs or floats, which hold no text.
    let is_typed = |i: &Item| !matches!(i.form, Form::Null | Form::Text);
    let decider = items.iter().rposition(is_typed);
    let last = items.len() - 1;
    let ty = match decider.map(|d| (&items[d], d == last)) {
        None => widen(items, Ty::Long),
        // q ignores a clock's letter short of last.
        Some((item, is_last)) if is_last || item.form != Form::Clock => {
            item.letter.unwrap_or_else(|| widen(items, item.ty))
        }
        Some((item, _)) => widen(items, item.ty),
    };
    let misfit = |i: usize| match &items[i] {
        // Text after the decider q reads by no reader.
        item if item.form == Form::Text && decider.is_none_or(|d| i > d) => {
            !matches!(ty, Ty::Char | Ty::Symbol)
        }
        item if i == last && item.letter.is_some() => item.is_unread(),
        // A deciding type letter must be last (`1c 0N` is an error).
        item => (decider == Some(i) && item.has_type_letter()) || !fits(ty, item),
    };
    (ty, (0..items.len()).filter(|&i| misfit(i)).collect())
}

/// An untyped last item's type, widened by the others: a long to a float,
/// and a clock to the clock the longest word would be.
fn widen(items: &[Item], ty: Ty) -> Ty {
    match ty {
        Ty::Long if items.iter().any(|i| i.ty == Ty::Float) => Ty::Float,
        Ty::Minute | Ty::Second | Ty::Time => {
            let longest = items.iter().max_by_key(|i| i.word.len());
            longest.map_or(ty, |i| ty_of(Reader::of_length(&i.word)))
        }
        _ => ty,
    }
}

/// Does `item`, unless a lettered last one ([`misfits`] decides that), fit
/// a vector of type `ty`?
fn fits(ty: Ty, item: &Item) -> bool {
    match (ty, item.form) {
        // q reads each item's text as a char or a symbol.
        (Ty::Char | Ty::Symbol, _) | (_, Form::Null) => true,
        (_, Form::Infinity) => ty != Ty::Guid,
        _ if let Some(reader) = reader_of(ty) => reader.reads(&item.word),
        _ if item.letter.is_some() => false,
        (Ty::Short | Ty::Int | Ty::Long, _) => item.ty == Ty::Long,
        (Ty::Real | Ty::Float, _) => matches!(item.ty, Ty::Long | Ty::Float),
        _ => false,
    }
}

/// Is `node` a list literal that q joins into a simple vector? A vector
/// literal (`1 2`, `` `x`y ``, `10b`, `"xy"`, `0x0102`), or a list or
/// dictionary literal whose items are all atom literals of one type
/// (`(1;0N)`, `([a:1;b:2])`; one entry, `([a:1])`, is enlisted). Anything
/// computed (`1+1`, `enlist 1`) is unknown, so it isn't, nor is a literal
/// q runs as names (`1 2s`, `(1s;2s)`).
#[must_use]
pub fn joins_to_vector(node: &SyntaxNode) -> bool {
    let node = &unparen(node);
    if runs_as_names(node) {
        return false;
    }
    if let Some(token) = Literal::cast(node.clone()).and_then(|l| l.token()) {
        return atom_type(&token).is_none();
    }
    // A dictionary's values, or a list's items; an assignment in a list is
    // computed, so unknown.
    let items: Vec<_> = if let Some(dict) = Dict::cast(node.clone()) {
        dict.entries()
            .iter()
            .map(|e| e.as_ref().map(entry_value))
            .collect()
    } else if node.kind() == SyntaxKind::ListExpr {
        slots(node)
            .iter()
            .map(|i| i.as_ref().map(unparen))
            .collect()
    } else {
        return node.kind() == SyntaxKind::VectorExpr;
    };
    let mut types = items
        .into_iter()
        .map(|i| i.filter(|i| !runs_as_names(i)))
        .map(|i| atom_type(&Literal::cast(i?)?.token()?));
    types
        .next()
        .flatten()
        .is_some_and(|ty| types.all(|t| t == Some(ty)))
}

/// The q type of a literal node's token, or `None` for a list token
/// (`10b`, `0x0102`, `"ab"`).
fn atom_type(token: &SyntaxToken) -> Option<Ty> {
    use SyntaxKind as K;
    match token.kind() {
        K::BooleanList | K::ByteList | K::String => None,
        K::Boolean => Some(Ty::Bool),
        K::Byte => Some(Ty::Byte),
        K::Char => Some(Ty::Char),
        K::Symbol | K::FileSymbol => Some(Ty::Symbol),
        // A literal node holds only literal tokens: the rest are scalars.
        kind => {
            debug_assert!(super::expressions::is_scalar_literal(kind), "{kind:?}");
            let item = item(kind, token.text());
            Some(item.letter.unwrap_or(item.ty))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Ty, item, joins_to_vector, misfits};
    use crate::SyntaxKind;

    /// `(vector, its type in q, or None where q signals)`: a case for each
    /// branch of the rule, so it is tested without q (the q oracle covers
    /// thousands more).
    #[rustfmt::skip]
    const CASES: &[(&str, Option<Ty>)] = &[
        ("1 2j", Some(Ty::Long)),
        ("1j 2", None),
        ("2020.01.01d 2020.01.02", None),               // read whole, letter and all
        ("2020.01.13 2020.01.02d", Some(Ty::Date)),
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
        ("2020.13.01 2020.01m", Some(Ty::Month)),       // the month reader's last two chars
        ("2020.01.1 2020.01m", None),
        ("2020.01.01a 2020.01.02", None),
        ("20200101 2020.01.02", Some(Ty::Date)),
        ("123456789 2020.01.01T12", Some(Ty::Datetime)), // seconds since 1970 (#398)
        ("20200101 12:00", Some(Ty::Second)),           // the longest word types a clock vector
        ("1D12:30:45.123 12:30", Some(Ty::Timespan)),
        ("1D12:30 12:30", None),
        ("2020.1.1D12: 12:30", None),
        ("2020.01.01a 0N", None),
        ("2020.01.02 2020.01.1", None),                 // text after the decider
        ("2020.01.13 0n 2020.01.01a", None),
        ("2020.01.02 2020.01.02D12:00", Some(Ty::Timestamp)),
        ("2020.01.02D12:00 2020.01.02", None),
        ("0D 5n", Some(Ty::Timespan)),
        ("0D10:23 2020.01.02", None),
        ("2020.01.02T12 2020.01m", Some(Ty::Month)),
        ("2020.01.02T12 0D", None),
        ("2001.12.25T12:44 2020.01.02", None),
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
        ("12:30D45.5t 12:00", None),
        ("12:30:45v: 12:00", Some(Ty::Time)),
        ("5p 0N", None),
        ("2024.01.15D09:30p 0N", None),
        ("1f 0n", None),
        ("12:00 09:30p", Some(Ty::Timestamp)),
        ("09:30p 0N", Some(Ty::Minute)),
        ("09:30p 10:30p", None),
        ("0N 0N", Some(Ty::Long)),
        ("0N 0n", Some(Ty::Float)),
        ("0W 2020.01.02", Some(Ty::Date)),
        ("-0W 2020.01.02", Some(Ty::Date)),
        ("0W 0Ng", None),
        ("0N 0Ng", Some(Ty::Guid)),
        ("1 0Ng", None),
        ("5u 12:00", None),
        ("5v 12:00", None),
        ("12:00 5t", Some(Ty::Time)),
        ("12:30v 12:00", Some(Ty::Minute)),             // a letter earlier is ignored
        ("12:30p 12:00", Some(Ty::Minute)),
        ("12:30:45n 12:00", Some(Ty::Second)),
        ("12:00 12:30v", Some(Ty::Second)),             // ...and decides last
        ("12:30:45.678u 12:00", Some(Ty::Time)),
        ("12:v 12:00", None),                           // ...if a whole clock precedes it
        ("12:30:45:v 12:00", None),
        ("12:30:45.6u 12:00:00.000", None),
        ("12:v 0N", None),
        ("123:30:45u 12:00", Some(Ty::Time)),           // a longer hour reads as a time
        ("123:30u 12:00", None),
        // Before a lettered last item, q reads a clock by that letter.
        ("12:30v 00:00u", Some(Ty::Minute)),
        ("12:30v 00:00:00v", None),                     // no seconds to read
        ("12:30:45:u 00:00u", Some(Ty::Minute)),        // whatever follows
        ("12:30:45:u 00:00:00v", Some(Ty::Second)),
        ("12:30:45:u 00:00:00.000t", None),
        ("12:30:45.678:u 00:00:00.000t", Some(Ty::Time)), // three fraction digits
        ("12:30:45.6u 00:00:00.000t", None),
        ("123:45v 00:00u", Some(Ty::Minute)),
        ("12:v 00:00u", None),                          // no minutes
        ("12:30: 00:00u", Some(Ty::Minute)),
        // A clock's fraction sets its type: none a second, 1 to 4 digits a
        // time, 5 or more a timespan, which makes a clock vector one.
        ("12:00:00. 12:00", Some(Ty::Second)),
        ("12:00:00.1234 12:00", Some(Ty::Time)),
        ("12:00:00.12345 12:00", Some(Ty::Timespan)),
        ("12:00 12:00:00.12345", Some(Ty::Timespan)),
        ("12:00:00.12345 00:00u", Some(Ty::Minute)),
        ("0D12:00 12:00", None),
        ("12:30:45.123456789u 12:00", Some(Ty::Timespan)), // nine digits, lettered
        ("12:30:45.123456789u 0D12:00", Some(Ty::Timespan)),
        ("12:30:45.12345u 12:00", None),
        ("123:30:45. 12:00", Some(Ty::Time)),
        ("1 2c", Some(Ty::Char)),
        ("1 2s", Some(Ty::Symbol)),
        ("1h 0Ng 12:30:00.000 1c 2s", Some(Ty::Symbol)),
        ("1s 2c", Some(Ty::Char)),
        ("1 2s 3", None),
        ("1s 0N", None),
        ("1h 0Ng 2020.01.02D12:00 1c 2c", Some(Ty::Char)),
        ("1 2c 3", None),
        ("1c 0N", None),
        ("12:30u: 12:00", None),                        // `12:30u:` widens to a second
        ("12:30:v 00:00u", Some(Ty::Minute)),           // read as the last item's letter
        ("12:30:45.6:t 00:00:00v", Some(Ty::Second)),
        ("2020.01.02D12:00 12:00.4", Some(Ty::Timespan)), // the last too, unlettered
        ("2020.01.02T12:00 23:30:45:5", None),
        ("12:30:45 2020.01.02D12:00", Some(Ty::Timestamp)), // as a timespan
        // q reads a clock word alone or last by its own reader, and an
        // earlier one whole, letter and all, by the vector's.
        ("12:60 12:00", None),
        ("12:00 12:60", None),
        ("12:60 0N", None),
        ("12:60 2020.01.02D12:00", None),
        ("100:30:45t 0N", Some(Ty::Time)),
        ("12:30:45.6u 12:00", None),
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
        ("d:(1c;2c)", true), ("d:(1c;\"a\")", true), ("d:(1c;0N)", false),
        ("d:1s 2c", true), ("d:1 2s", false), ("d:(1s;2s)", false), ("d:(1s;`a)", false), // `1s` runs as a name
        ("d:(\"\\t\";\"y\")", true), ("d:(\"\\/\";\"y\")", true), ("d:(0x0;0x01)", true), ("d:(\"ab\";\"y\")", false),
        ("d:([a:1;b:2])", true), ("d:([a:1])", true), ("d:([a:2020.01.02;b:2020.01.03])", true),
        ("d:([a:`x;b:`y])", true), ("d:([a:1;2])", true), ("d:((1);2)", true), ("d:([a:(1);b:2])", true), ("d:(1 2)", true), ("d:(a:1;b:2)", false), ("d:(x[0]:1;2)", false),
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
                .find_map(crate::ast::Assign::cast)
                .and_then(|a| a.value())
                .expect(src);
            assert_eq!(joins_to_vector(&value), want, "{src}");
        }
    }
}
