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
//!    of day (`2020.01.02D12:00 12:00`), or a timespan clock. A clock
//!    word's type here is its length's, letter and all, as q ignores the
//!    letter of any clock but the last ([`Reader::of_length`]: `12:30:45t
//!    12:00` is a second vector, `12:00 12:00:00.12345` a timespan one).
//! 2. **Every other item must fit that type.** A type letter fits only on
//!    the last item (`1j 2` is an error), but a clock's, or one that a
//!    month or date vector reads (rule 3). The untyped nulls `0N` and `0n`
//!    fit every vector and decide nothing (`0n` still widens a long
//!    vector, as a float); the infinities `0W` and `0w` fit every vector
//!    but a guid's. A char vector (`1 2c`) holds any scalar item, typed or
//!    not (`1h 2c` is `" 2"`), as q reads each item's text as a char: a
//!    lone digit is that digit, anything else a blank. So does a vector
//!    ending in a word with the type letter `s` (`1h 2s` is `` `1h`2 ``),
//!    as q takes each item's text as a symbol. Otherwise [`fits`] says, by
//!    type.
//! 3. **q reads each item of a month or date vector, and each clock word,
//!    as the vector's type** ([`reads_whole`]): whole, letter and all, by
//!    that type's reader (a timestamp vector's is the timespan reader, for
//!    a clock or an instant), but for a lettered last item, which its own reader reads
//!    without its letter, as alone. So `100:30:45t 0N` is a time vector
//!    though `100:30:45t` alone is an error, `12:30:v 00:00u` a minute
//!    vector (the minute reader ignores what follows `12:30`), and
//!    `12:v 12:00` and `12:60 12:00` errors. `2020.13.01 2020.01m` is a
//!    month vector (the month reader reads the last two chars), and
//!    `2020.01.01d 2020.01.02` and `20200101 2020.01.02` date vectors, but
//!    `2020.01.13 2020.01m` and `1 2020.01.02` are errors. A lettered
//!    clock that decides with untyped nulls after it types the vector by a
//!    `D` or `T` in it, a timespan or a datetime, which can't hold it
//!    (`11:40:53Dv 0N`; `12:30:45 11:40:53Tv 0N` fails at its first item).
//!
//! Some other forms only fit narrowly, as q reads each item with the
//! vector type's own parser: an exponent float (`1e5`) fits only a real or
//! float vector, and a datetime with only an hour (`2020.01.02T12`) only a
//! month, date or datetime vector. A sign changes nothing.

use crate::ast::{Dict, Literal, entry_value, runs_as_names, slots, unparen};
use crate::{SyntaxKind, SyntaxNode, SyntaxToken};
use q_lexer::clock::Reader;
use q_lexer::date;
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

impl Ty {
    fn is_clock(self) -> bool {
        self >= Ty::Minute
    }
}

/// Whether a clock word's own reader reads it ([`Reader::of_word`]), as q
/// reads a literal alone or a vector's lettered last item (`12:30`,
/// `123:45v`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Reads {
    own: bool,
    /// The type q gives the word by a `D` or `T` in it where it decides a
    /// vector that untyped nulls end ([`misfits`]): a timespan for a `D`,
    /// else a datetime for a `T`.
    marked: Option<Ty>,
}

impl Reads {
    fn of(word: &str) -> Self {
        Self {
            own: reads_own(word),
            marked: if word.contains('D') {
                Some(Ty::Timespan)
            } else {
                word.contains('T').then_some(Ty::Datetime)
            },
        }
    }
}

/// The vector types whose readers are modelled ([`reads_whole`]).
const READ: [Ty; 6] = [
    Ty::Month,
    Ty::Date,
    Ty::Minute,
    Ty::Second,
    Ty::Time,
    Ty::Timespan,
];

/// Does q read `word` whole, letter and all, to a value as an item of a
/// `ty` vector, as it reads an item before the last? By `ty`'s reader
/// ([`q_lexer::date`], [`q_lexer::clock`], [`q_lexer::timespan`], which
/// reads a timestamp too), where modelled: `100:30:45t 0N`
/// is a time vector, though `100:30:45t` alone is no time, and
/// `2020.01.01a 2020.01.02` a date vector, though `2020.01.01a` alone is no
/// date. q rejects nearly all text the readers don't model.
fn reads_whole(ty: Ty, word: &str) -> bool {
    let reading = match ty {
        Ty::Month => date::Reader::Month.read(word),
        Ty::Date => date::Reader::Date.read(word),
        Ty::Minute => Reader::Minute.read(word),
        Ty::Second => Reader::Second.read(word),
        Ty::Time => Reader::Time.read(word),
        Ty::Timespan | Ty::Timestamp => q_lexer::timespan::read(word),
        _ => return false,
    };
    reading.is_value()
}

/// Does a clock word's own reader, which its type letter or length picks
/// ([`Reader::of_word`]), read it? `lex` types as clocks only words that
/// have one.
fn reads_own(word: &str) -> bool {
    Reader::of_word(word).is_some_and(|(reader, text)| reader.read(text).is_value())
}

/// Is a literal token a clock word (`12:30`, `12:30D45v`; not `5u` or the
/// day timespan `0D12:30` or `0T12:30n`, whose day mark comes before its
/// `:`)?
fn is_clock_word(kind: SyntaxKind, text: &str) -> bool {
    use SyntaxKind as K;
    let colon = text.find(':');
    matches!(kind, K::Minute | K::Second | K::Time | K::Timespan)
        && colon.is_some()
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
        Reader::Timespan => Ty::Timespan,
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
    Clock(Reads),
    /// A timestamp or datetime with a time of day.
    Instant,
    /// A datetime with only an hour: `2020.01.02T12`.
    Hour,
    /// A number-like word that is no literal alone (`1a`), which q reads
    /// as text in a char or symbol vector ([`q_lexer::is_text_word`]).
    Text,
}

/// One item of a vector: its type, its type letter (if any), its form, and
/// its word. A clock word's type is its length's ([`Reader::of_length`]),
/// which it widens a vector to; its letter decides only as the last item.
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
        self.letter.is_some() && !matches!(self.form, Form::Clock(_))
    }

    /// A word only a char or symbol vector holds: text ([`Form::Text`])
    /// that no reader reads whole (`1a`; a date vector holds `2020.01.1`
    /// before the item that decides it).
    pub(super) fn is_text(&self) -> bool {
        self.form == Form::Text && !READ.iter().any(|&ty| self.reads(ty))
    }

    /// A clock word its own reader doesn't read, as q does a literal alone
    /// or a vector's last item: `12:60`, `12:30:v`, `-12:30:45.6:`.
    pub(super) fn is_unread(&self) -> bool {
        matches!(self.form, Form::Clock(reads) if !reads.own)
    }

    /// Does q read the whole word as an item of a `ty` vector?
    fn reads(&self, ty: Ty) -> bool {
        reads_whole(ty, &self.word)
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
        let letter = Reader::of_word(word)
            .filter(|(_, t)| t.len() < word.len())
            .map(|(reader, _)| ty_of(reader));
        let form = Form::Clock(Reads::of(word));
        return item(ty_of(Reader::of_length(word)), letter, form);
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
        K::Timestamp if text.contains(':') => plain(Ty::Timestamp, Form::Instant),
        K::Timestamp => plain(Ty::Timestamp, Form::Plain),
        // `5n`, `0Nn`
        K::Timespan if text.ends_with('n') => typed(Ty::Timespan),
        K::Timespan => plain(Ty::Timespan, Form::Plain),
        K::Datetime if text.ends_with('z') => typed(Ty::Datetime),
        K::Datetime if text.contains(':') => plain(Ty::Datetime, Form::Instant),
        K::Datetime => plain(Ty::Datetime, Form::Hour),
        // Not clocks: `5u`, `5v`, `5t`
        K::Minute => typed(Ty::Minute),
        K::Second => typed(Ty::Second),
        _ => typed(Ty::Time),
    }
}

/// The vector's type and the indices of the items that don't fit it,
/// clock words q can't read included ([`Reads`]).
pub(super) fn misfits(items: &[Item]) -> (Ty, Vec<usize>) {
    // Untyped nulls and text decide nothing: the last other item decides,
    // or the vector is of longs or floats, which hold no text.
    let Some(d) = items
        .iter()
        .rposition(|i| !matches!(i.form, Form::Null | Form::Text))
    else {
        let text = (0..items.len()).filter(|&i| items[i].form == Form::Text);
        return (widen(items, Ty::Long), text.collect());
    };
    let decider = &items[d];
    let ty = match (decider.letter, decider.form) {
        (Some(letter), _) if d + 1 == items.len() => letter,
        // A type letter fits only last (`1j 0N` is an error), but a clock's,
        // which q ignores earlier on; but a clock that nulls follow types
        // the vector by its `D` or `T`.
        (Some(letter), form) if !matches!(form, Form::Clock(_)) => letter,
        (
            _,
            Form::Clock(Reads {
                marked: Some(ty), ..
            }),
        ) => ty,
        _ => widen(items, decider.ty),
    };
    // q reads each item as the vector's type, but a lettered last clock
    // without its letter, as alone; a decider that nulls follow has its
    // type letter short of last.
    let misfit = |i: usize| {
        let item = &items[i];
        match item.form {
            // Text after the decider decides nothing, and q reads it by no
            // reader: only a char or symbol vector holds it.
            Form::Text if i > d => !matches!(ty, Ty::Char | Ty::Symbol),
            Form::Text => !fits(ty, item),
            Form::Clock(_) if i + 1 == items.len() && item.letter.is_some() => item.is_unread(),
            Form::Clock(_) if i + 1 == items.len() => !item.reads(ty),
            _ if i + 1 == items.len() => false,
            _ => (i == d && item.has_type_letter()) || (i <= d && !fits(ty, item)),
        }
    };
    (ty, (0..items.len()).filter(|&i| misfit(i)).collect())
}

/// An untyped last item's type, widened by the others: a long to a float,
/// a clock to the widest clock, or to a timespan beside an instant or a
/// timespan clock word.
fn widen(items: &[Item], ty: Ty) -> Ty {
    if ty == Ty::Long && items.iter().any(|i| i.ty == Ty::Float) {
        return Ty::Float;
    }
    if !ty.is_clock() {
        return ty;
    }
    let clocks = items.iter().filter(|i| matches!(i.form, Form::Clock(_)));
    let instant = items.iter().any(|i| i.form == Form::Instant);
    if instant || clocks.clone().any(|i| i.ty == Ty::Timespan) {
        return Ty::Timespan;
    }
    clocks.map(|i| i.ty).max().unwrap_or(ty)
}

/// Does `item`, unless a lettered last clock ([`misfits`] decides that),
/// fit a vector of type `ty`?
fn fits(ty: Ty, item: &Item) -> bool {
    use Ty::{Date, Datetime, Float, Long, Month, Real, Time, Timespan, Timestamp};
    match (ty, item.form) {
        // q reads each item's text as a char or a symbol.
        (Ty::Char | Ty::Symbol, _) | (_, Form::Null) => true,
        (_, Form::Infinity) => ty != Ty::Guid,
        // q reads any item of a month or date vector, and a clock word or
        // text in any vector, letter and all, by the vector type's reader.
        (Month | Date, _) | (_, Form::Clock(_) | Form::Text) => item.reads(ty),
        _ if item.letter.is_some() => false,
        (_, Form::Exponent) => matches!(ty, Real | Float),
        (_, Form::Hour) => ty == Datetime,
        (Ty::Guid | Ty::Bool | Ty::Byte, _) => false,
        // A long's text reads as a short, int or long, or a clock's hour:
        // `1 12:00` is a minute vector.
        (Ty::Short | Ty::Int | Long | Ty::Minute | Ty::Second, _) => item.ty == Long,
        (Real | Float | Time, _) => matches!(item.ty, Long | Float),
        // q reads an instant by the timespan reader, a datetime's `T` as its
        // day mark (`2020.01.01T12:30 1D`; not `2020.01.01T:: 1D`).
        (Timestamp | Timespan, Form::Instant) => item.reads(ty),
        (Timestamp | Timespan, _) => true,
        (Datetime, _) => matches!(item.ty, Timestamp | Date | Datetime),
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

    /// `(vector, its type in q 4.1, or None where q signals)`: a case for each
    /// branch of the rule, so it is tested without q (the q oracle covers
    /// thousands more).
    #[rustfmt::skip]
    const CASES: &[(&str, Option<Ty>)] = &[
        ("1 2j", Some(Ty::Long)),
        ("1j 2", None),
        ("2020.01.01d 2020.01.02", Some(Ty::Date)),     // read whole: a day q zeroes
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
        ("2020.01.01a 2020.01.02", Some(Ty::Date)),     // text a reader reads
        ("20200101 2020.01.02", Some(Ty::Date)),
        ("2020.01.01a 0N", None),
        ("2020.01.02 2020.01.1", None),                 // text after the decider
        ("2020.01.13 0n 2020.01.01a", None),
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
        ("12:30D45v 12:00", Some(Ty::Second)),          // a `D` after the `:`
        ("12:30D45.5t 12:00", None),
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
