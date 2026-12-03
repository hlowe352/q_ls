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
//!    of day (`2020.01.02D12:00 12:00`), or a clock with a timespan's
//!    fraction (`12:00 12:00:00.12345`).
//! 2. **Every other item must fit that type.** A type letter fits only on
//!    the last item (`1j 2` is an error), except on a clock: q ignores its
//!    letter and reads its text as the vector's type, so it fits a clock
//!    vector no wider than what its text holds ([`ClockText`]; `12:30v
//!    12:00` is a minute vector, `12:v 12:00` an error). The untyped nulls
//!    `0N` and `0n` fit every vector and decide nothing (`0n` still widens
//!    a long vector, as a float); the infinities `0W` and `0w` fit every
//!    vector but a guid's. A char vector (`1 2c`) holds any scalar item,
//!    typed or not (`1h 2c` is `" 2"`), as q reads each item's text as a
//!    char: a lone digit is that digit, anything else a blank. Otherwise
//!    [`fits`] says, by type.
//!
//! Some forms only fit narrowly, as q reads each item with the vector
//! type's own parser: an exponent float (`1e5`) fits only a real or float
//! vector, a datetime with only an hour (`2020.01.02T12`) only a month,
//! date or datetime vector, and a date fits a month vector only if its day
//! could be a month (q reads `2020.01.02` there as `2020.02`). A first
//! item ending in `:` fits only a clock vector, apart from `12:` (a plain
//! minute) and `12:30:` (a minute vector only). A sign changes nothing.
//!
//! 3. **q must read each clock word** ([`Rejects`]): the last item by its
//!    own reader, as alone (`12:60` is no minute), an earlier one whole,
//!    letter and all, by the vector type's reader (`100:30:45t 0N` is a
//!    time vector, though `100:30:45t` alone is an error).

use crate::ast::{Dict, Literal, entry_value, slots, unparen};
use crate::{SyntaxKind, SyntaxNode, SyntaxToken};
use q_lexer::clock::{Reader, Reading};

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

/// Which of q's clock readers reject a clock word (`12:30`, `123:45v`),
/// where they don't read it to a value (text they don't model, q nearly
/// always rejects): its own, as q reads a literal alone or a vector's last
/// item ([`own_rejects`]); and each reader given the whole word, letter and
/// all, as q reads an earlier vector item by the vector's type (`100:30:45t
/// 0N` is a time vector, though `100:30:45t` alone is no time).
#[derive(Clone, Copy, Debug)]
struct Rejects {
    own: bool,
    /// By the minute, second, time and timespan readers.
    whole: [bool; 4],
}

impl Rejects {
    fn of(word: &str) -> Self {
        let readers = [
            Reader::Minute,
            Reader::Second,
            Reader::Time,
            Reader::Timespan,
        ];
        Self {
            own: own_rejects(word),
            whole: readers.map(|reader| !reads(reader, word)),
        }
    }

    /// Does q reject the word as an earlier item of a `ty` vector? It reads
    /// it whole by `ty`'s reader; a type without one (a timestamp's) isn't
    /// modelled, so there by the word's own reader.
    fn earlier_in(self, ty: Ty) -> bool {
        match ty {
            Ty::Minute => self.whole[0],
            Ty::Second => self.whole[1],
            Ty::Time => self.whole[2],
            Ty::Timespan => self.whole[3],
            _ => self.own,
        }
    }
}

/// Does `reader` read `text` to a value?
fn reads(reader: Reader, text: &str) -> bool {
    matches!(reader.read(text), Reading::Value(_))
}

/// Does a clock word's own reader, which its type letter or length picks
/// ([`Reader::of_word`]), reject it? `lex` types as clocks only words that
/// have one.
fn own_rejects(word: &str) -> bool {
    Reader::of_word(word).is_none_or(|(reader, text)| !reads(reader, text))
}

/// Is a literal token a clock word (`12:30`, not `5u` or `0D12:30`)?
fn is_clock_word(kind: SyntaxKind, text: &str) -> bool {
    use SyntaxKind as K;
    matches!(kind, K::Minute | K::Second | K::Time | K::Timespan)
        && text.contains(':')
        && !text.contains('D')
}

/// Is a literal token a clock word q can't read alone (`12:60`, `12:30:v`,
/// `-12:30:45.6:`)?
pub(super) fn unread(kind: SyntaxKind, text: &str) -> bool {
    is_clock_word(kind, text) && own_rejects(text)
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
    /// A clock time: `12:00`, or with a fraction of five or more digits a
    /// timespan, `12:30:45.12345`, which makes a clock vector a timespan.
    Clock,
    /// A clock with a type letter: `12:30u`. Earlier in a vector q ignores
    /// its letter and reads its text as the vector's type: as the widest
    /// `whole` clock when the vector widens, else by the last item's letter,
    /// as the widest clock it `reads` as ([`ClockText`]).
    Lettered {
        whole: Option<Ty>,
        reads: Option<Ty>,
    },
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
    /// For a clock word, the readers that reject it.
    rejects: Option<Rejects>,
}

impl Item {
    /// An item with a type letter that fits only last: `2j`, `0Nd`, `5p`.
    pub(super) fn has_type_letter(self) -> bool {
        self.letter.is_some() && !matches!(self.form, Form::Lettered { .. })
    }

    /// A clock word its own reader rejects, as q does a literal alone or a
    /// vector's last item: `12:60`, `12:30:v`, `-12:30:45.6:`.
    pub(super) fn is_unread(self) -> bool {
        self.rejects.is_some_and(|r| r.own)
    }
}

/// The item a literal token makes.
pub(super) fn item(kind: SyntaxKind, text: &str) -> Item {
    let rejects = is_clock_word(kind, text).then(|| Rejects::of(text));
    Item {
        rejects,
        ..shape(kind, text.trim_start_matches('-'))
    }
}

/// The item a literal token makes, but for its clock readings, from its
/// text without a sign.
fn shape(kind: SyntaxKind, text: &str) -> Item {
    use SyntaxKind as K;
    let plain = |ty, form| Item {
        ty,
        letter: None,
        form,
        rejects: None,
    };
    let typed = |ty| Item {
        ty,
        letter: Some(ty),
        form: Form::Plain,
        rejects: None,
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
        K::NumChar => typed(Ty::Char),
        K::Guid => typed(Ty::Guid),
        // `5p`, `0Np`
        K::Timestamp if text.ends_with('p') => typed(Ty::Timestamp),
        K::Timestamp if text.contains(':') => plain(Ty::Timestamp, Form::Instant),
        K::Timestamp => plain(Ty::Timestamp, Form::Plain),
        K::Timespan if text.ends_with('n') => typed(Ty::Timespan),
        // `12:30:45.12345`: a clock, but with a timespan's fraction.
        K::Timespan if !text.contains('D') => plain(Ty::Timespan, Form::Clock),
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
/// decides only as the last item (`12:30:45t` is a second earlier on,
/// where it fits as its text allows: [`Form::Lettered`]).
fn clock(text: &str) -> Item {
    let item = |ty, letter, form| Item {
        ty,
        letter,
        form,
        rejects: None,
    };
    if let Some(body) = text.strip_suffix(':') {
        return match body.matches(':').count() {
            0 => item(Ty::Minute, None, Form::Clock),
            // `12:30:` reads as a minute, like `12:30u`.
            1 => {
                let minute = Some(Ty::Minute);
                let form = Form::Lettered {
                    whole: minute,
                    reads: minute,
                };
                item(Ty::Minute, minute, form)
            }
            _ if body.ends_with(char::is_numeric) && !body.contains('.') => {
                item(Ty::Second, None, Form::ClockOnly)
            }
            _ => item(Ty::Time, None, Form::ClockOnly),
        };
    }
    // A fraction's digits make a time (`12:30:45.678`); an empty one
    // leaves a second (`12:30:45.`), but a time after a longer hour
    // (`123:30:45.`).
    let fraction = text
        .split_once('.')
        .map(|(_, f)| f.bytes().take_while(u8::is_ascii_digit).count());
    let long = text.split(':').next().is_some_and(|h| h.len() > 2);
    let shape = if fraction.is_some_and(|n| n > 0 || long) {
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
    if letter.is_none() {
        return item(shape, None, Form::Clock);
    }
    let body = ClockText::of(&text[..text.len() - 1]);
    let form = Form::Lettered {
        whole: body.as_ref().and_then(ClockText::whole),
        reads: body.as_ref().map(ClockText::reads),
    };
    item(shape, letter, form)
}

/// A lettered clock's text before its letter, as q's clock readers see
/// it: a two-or-more-digit hour, then minutes, then perhaps seconds, then
/// the rest (`:`, or a fraction). Without minutes (`12:`) it is none.
struct ClockText<'a> {
    hour: &'a str,
    seconds: bool,
    rest: &'a str,
}

impl<'a> ClockText<'a> {
    fn of(text: &'a str) -> Option<Self> {
        let two = |s: &str| s.len() == 2 && s.bytes().all(|b| b.is_ascii_digit());
        let (hour, rest) = text.split_once(':')?;
        if hour.len() < 2 || !hour.bytes().all(|b| b.is_ascii_digit()) || !two(rest.get(..2)?) {
            return None;
        }
        let rest = &rest[2..];
        let seconds = rest.starts_with(':') && rest.get(1..3).is_some_and(two);
        let rest = if seconds { &rest[3..] } else { rest };
        Some(Self {
            hour,
            seconds,
            rest,
        })
    }

    /// The type it fits as earlier in a widened vector, if a whole clock:
    /// `hh:mm` a minute, `hh:mm:ss` a second, `hh:mm:ss.fff` a time, a
    /// longer hour's `hhh:mm:ss` or `hhh:mm:ss:` a time too, and with a
    /// fraction of nine or more digits a timespan.
    fn whole(&self) -> Option<Ty> {
        let short = self.hour.len() == 2;
        match (self.seconds, self.rest) {
            (false, "") if short => Some(Ty::Minute),
            (true, "") if short => Some(Ty::Second),
            (true, r) if short && !r.ends_with(':') && self.fraction_digits() == 3 => {
                Some(Ty::Time)
            }
            // A timespan's fraction: `12:30:45.123456789u`.
            (true, _) if short && self.fraction_digits() >= 9 => Some(Ty::Timespan),
            (true, "" | ":") if !short => Some(Ty::Time),
            _ => None,
        }
    }

    /// The widest clock type a lettered vector reads it as earlier on: a
    /// minute from `hh:mm`, a second from `hh:mm:ss`, whatever follows, and
    /// a time from a fraction of three or more digits, or with no fraction
    /// from a longer hour (`123:30:45`).
    fn reads(&self) -> Ty {
        if !self.seconds {
            return Ty::Minute;
        }
        let time = match self.rest {
            "" | ":" => self.hour.len() > 2,
            _ => self.fraction_digits() >= 3,
        };
        if time { Ty::Time } else { Ty::Second }
    }

    /// The digits of a fraction after the seconds (`.678` 3, `.6:` 1).
    fn fraction_digits(&self) -> usize {
        self.rest
            .strip_prefix('.')
            .map_or(0, |f| f.trim_end_matches(':').len())
    }
}

/// The vector's type and the indices of the items that don't fit it,
/// or that q can't read as clocks ([`Rejects`]).
pub(super) fn misfits(items: &[Item]) -> (Ty, Vec<usize>) {
    // Untyped nulls decide nothing: the last other item decides.
    let Some(d) = items.iter().rposition(|i| i.form != Form::Null) else {
        return (widen(items, Ty::Long), Vec::new());
    };
    let decider = items[d];
    let last = d + 1 == items.len();
    let ty = match decider.letter {
        // A whole lettered clock keeps its shape when nulls follow it.
        Some(_) if !last => match decider.form {
            Form::Lettered {
                whole: Some(whole), ..
            } => whole,
            _ => return (decider.ty, vec![d]),
        },
        Some(letter) => letter,
        None => widen(items, decider.ty),
    };
    let lettered = last && decider.letter.is_some();
    // q reads the last item by its own reader, the others by the vector's.
    let misfit = |i: usize| {
        let item = items[i];
        if i + 1 == items.len() {
            return item.is_unread();
        }
        item.rejects.is_some_and(|r| r.earlier_in(ty)) || (i < d && !fits(ty, item, lettered))
    };
    (ty, (0..items.len()).filter(|&i| misfit(i)).collect())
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
    let timespan = |i: &Item| match i.form {
        Form::Clock => i.ty == Ty::Timespan,
        Form::Lettered { whole, .. } => whole == Some(Ty::Timespan),
        _ => false,
    };
    if items.iter().any(|i| i.form == Form::Instant || timespan(i)) {
        return Ty::Timespan;
    }
    let clocks = items.iter().filter_map(|i| match i.form {
        Form::Clock | Form::ClockOnly => Some(i.ty),
        Form::Lettered { whole, .. } => whole,
        _ => None,
    });
    clocks.max().unwrap_or(ty)
}

/// Does `item`, not the last, fit a vector of type `ty`, which the last
/// item's letter decides if `lettered`?
fn fits(ty: Ty, item: Item, lettered: bool) -> bool {
    use Ty::{Date, Datetime, Float, Long, Month, Real, Timespan, Timestamp};
    match item.form {
        // q reads each item's text as a char.
        _ if ty == Ty::Char => true,
        Form::Null => true,
        Form::Infinity => ty != Ty::Guid,
        Form::Clock if ty.is_clock() => true,
        Form::Lettered { whole, reads } => {
            let widest = if lettered { reads } else { whole };
            // No wider than the clock it reads as, or the timespan.
            widest.is_some_and(|w| ty == w || (ty.is_clock() && w.is_clock() && ty <= w))
        }
        _ if item.letter.is_some() => false,
        Form::ClockOnly => ty.is_clock(),
        Form::Exponent => matches!(ty, Real | Float),
        Form::Hour => matches!(ty, Month | Date | Datetime),
        Form::LateDay if ty == Month => false,
        _ => match ty {
            Ty::Guid | Ty::Bool | Ty::Byte | Ty::Symbol => false,
            Ty::Short | Ty::Int | Long => item.ty == Long,
            Real | Float => matches!(item.ty, Long | Float),
            Timestamp | Timespan | Ty::Char => true,
            Month => item.ty == Date,
            Date | Datetime => matches!(item.ty, Timestamp | Date | Datetime),
            Ty::Minute | Ty::Second => item.ty.is_clock() || item.ty == Long,
            Ty::Time => item.ty.is_clock() || matches!(item.ty, Long | Float),
        },
    }
}

/// Is `node` a list literal that q joins into a simple vector? A vector
/// literal (`1 2`, `` `x`y ``, `10b`, `"xy"`, `0x0102`), or a list or
/// dictionary literal whose items are all atom literals of one type
/// (`(1;0N)`, `([a:1;b:2])`; one entry, `([a:1])`, is enlisted). Anything
/// computed (`1+1`, `enlist 1`) is unknown, so it isn't.
#[must_use]
pub fn joins_to_vector(node: &SyntaxNode) -> bool {
    let node = &unparen(node);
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
        ("12:30v 12:00", Some(Ty::Minute)),             // a letter earlier is ignored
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
        ("1h 0Ng 2020.01.02D12:00 1c 2c", Some(Ty::Char)),
        ("1 2c 3", None),
        ("1c 0N", None),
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
