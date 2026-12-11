//! q 4.1's clock readers: how it reads the text of a minute, second, time
//! or timespan written as a clock (`12:30`, `123:45v`, `12:30:45.678`).
//!
//! A clock literal's type is decided by its word. A final `u`, `v`, `t` or
//! `n` picks that type's reader for the rest of the word (another type's
//! letter makes no clock); without one the word's length, sign included,
//! does: up to 6 characters a minute, 9 a second, 13 a time, longer a
//! timespan ([`Reader::of_word`]). The literal is that reader's value,
//! negated by a leading `-`, or an error where the reader rejects the text,
//! as `"U"$` and its kin return a null there.
//!
//! The time reader also reads text without a `:`, digits by count
//! ([`Reader::read`]: `1230` is 12:30).
//!
//! The readers are modelled for an hour of digits (one only after a sign
//! in a word, as unsigned `1:` is a file verb): the minute reader for any
//! text after it, the others for `:`, then perhaps two minute digits and
//! what follows them, unless that starts with a digit after a longer hour
//! than one digit (the timespan reader for an hour of up to ten digits, the
//! time reader except as below), and for seconds without minutes (below). On
//! other text, q's readers take fields by position in ways not modelled
//! here, so the reading is
//! [`Reading::Unknown`]: an hour with a `D` in it (`"N"$"1D10:"`), say.
//!
//! The rules, checked against q's casts over a few million strings:
//!
//! - The hour, as read, must fit a 32-bit int. A minute, second or time is
//!   computed in 32 bits, a stage at a time (minutes, seconds, then
//!   milliseconds), and wraps (`2147483647:00` is the minute `-01:00`). A
//!   minutes or seconds stage, or the value, that wraps to `0N` is a null,
//!   rejected (`"V"$"35791394:08:27"`, `"T"$"596523:14:08"`), though a
//!   product on the way may (`"V"$"116322030:56:01"` is -2147483647).
//! - The minute reader reads the hour and two minute digits, and ignores
//!   whatever follows them (`12:30:45`, `12:301` and `12:30a` are the
//!   minute `12:30`).
//! - The time reader reads a long hour as the second reader does, but by
//!   position elsewhere: it reads a 9-character unsigned text without a
//!   `.` as digits, rejecting a clock there, whatever its hour, unless it
//!   ends in `:` (`123:30:45`, `12:30:45a`). It reads a 5- or 8-digit
//!   hour's digits by count, as it reads digits alone: `hhhmm` then the
//!   seconds (`00227:43` is 02:27:43), or `hhhhmmss` (`00044249:`), then a
//!   fraction after a `:` or `.` (`00227:43:42`, `00044249:42`); but a
//!   5-digit hour as a long one where another char follows its first field
//!   (`00227:30a45`). A long hour's `.` after its minutes it reads in ways
//!   not modelled.
//! - A timespan reads a long hour, of 4 to 9 digits, as days, a char it
//!   skips (the day mark's place), and two hour digits (`1010:` is 34
//!   hours, `1D10:`); it rejects one of 3 or 10 digits. It is computed in
//!   64 bits and wraps, its null rejected. A `D` anywhere after the hour
//!   is its day mark, rejected (`12:30D45`, `12:D05`), but after a day
//!   (`1D12:30D45`, [`crate::timespan`]).
//! - The second and time readers read `H:` only for an hour of two to four
//!   digits. In the second reader's `H:MM` a longer hour holds its
//!   own minutes, and `MM` is then the seconds (`123:45` is `01:23:45`).
//! - The second, time and timespan readers read a two-digit hour, its `:`,
//!   any char but a `.`, and two digits alone as that hour and those
//!   seconds, with no minutes (`12:305` and `12:a05` are 12:00:05, `12:060`
//!   is rejected); the time and timespan readers then take a fraction
//!   (`12:305.5`).
//! - Any char after the minutes separates them from two-digit seconds
//!   (`12:30:45`, `00:11n05`), and without the seconds the clock is
//!   rejected (`12:30:`, `12:30u:`); but a time or timespan reads a `.`
//!   there as a fraction's point (`12:30.5`).
//! - After the seconds, the second reader ignores the tail; the time reader
//!   reads a fraction's first 3 digits and the timespan reader its first 9,
//!   padded with zeros (`.5` is half a second). Anything after a fraction
//!   needs all those digits, and is then ignored (`12:30:45.678:` is a
//!   time, `12:30:45.6:` none). The timespan reader takes after a
//!   two-digit hour only a fraction straight after them. Otherwise the time and timespan readers find a
//!   fraction at the first `.` after the seconds (`12:30:45a.5`), or for a
//!   time after a two-digit hour at a `:` straight after them
//!   (`12:30:45:5`), and without one ignore the tail (`12:30:45ab`).
//! - q reads a one-digit hour's clock by the same positions as a two-digit
//!   hour's, one char to the left: its minutes take any char after them
//!   as their separator, a digit too (`1:30045` is 01:30:45), and five
//!   chars hold no seconds (`1:30:` is 01:30); a time or timespan reads a
//!   `.` one char later as a point too (`1:30a.5`). From the text's index 8
//!   the two read alike, so a one-digit hour's tail has one char more
//!   before it (`1:30:45a:5` is a time, `1:30:45a` a timespan); a `.`
//!   there the timespan reader reads in ways not modelled.

use crate::reading::{Reading, all_digits, number, wrap};

/// One of q's clock readers: `"U"$`, `"V"$`, `"T"$` or `"N"$`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reader {
    Minute,
    Second,
    Time,
    Timespan,
}

impl Reader {
    /// The reader q reads a clock word with, and the text it reads. `word`
    /// is a whole word as q's tokenizer reads it (where a word ends is the
    /// lexer's rule). A final `u`, `v`, `t` or `n` picks its type and is
    /// dropped (`12:30v`); another letter is part of the text, and the
    /// word's length, sign included, picks the reader (`12:30` and `12:30a`
    /// a minute, `123:30:45` a second, `-12:30:45.6789` a timespan). None
    /// for a word q doesn't read as a clock: one ending in another of its
    /// type letters (all but `x`, which is just part of the word), or with
    /// no type letter but its date and time separator `D` or `T` anywhere:
    /// `12:30c` is a char, `12:30s` a symbol, `12:30p` a timestamp, and
    /// `12:30b`, `12:30D45` errors (but `12:30D45v` is a second). A `D`
    /// before the first `:` (`1D12:30`) makes the lexer's day timespan.
    #[must_use]
    pub fn of_word(word: &str) -> Option<(Reader, &str)> {
        let reader = match word.as_bytes().last()? {
            b'u' => Reader::Minute,
            b'v' => Reader::Second,
            b't' => Reader::Time,
            b'n' => Reader::Timespan,
            b'b' | b'c' | b'd' | b'e' | b'f' | b'g' | b'h' | b'i' | b'j' | b'm' | b'p' | b's'
            | b'z' => return None,
            _ if word.contains(['D', 'T']) => return None,
            _ => return Some((Reader::of_length(word), word)),
        };
        Some((reader, &word[..word.len() - 1]))
    }

    /// The reader a clock word's length, sign and letter included, picks:
    /// up to 6 characters a minute, 9 a second, 13 a time, longer a
    /// timespan. It types a word without a type letter
    /// ([`Reader::of_word`]), and any clock word earlier in a vector, whose
    /// letter q ignores there (`12:30:45t 12:00` is a second vector).
    #[must_use]
    pub fn of_length(word: &str) -> Reader {
        match word.len() {
            ..=6 => Reader::Minute,
            7..=9 => Reader::Second,
            10..=13 => Reader::Time,
            _ => Reader::Timespan,
        }
    }

    /// What this reader makes of `text`, as q's cast does: a leading `-`
    /// negates the value (`-12:30` is -750 minutes).
    #[must_use]
    pub fn read(self, text: &str) -> Reading {
        Reading::signed(text, |text| self.read_unsigned(text))
    }

    fn read_unsigned(self, text: &str) -> Reading {
        // A cast trims spaces, which no word holds: not modelled.
        if !text.bytes().all(|b| b.is_ascii_graphic()) {
            return Reading::Unknown;
        }
        // A timespan's `D` is its day mark: `timespan::read` splits a day
        // there, and no clock is a day, so a `D` after the hour is rejected
        // (`12:30D45`, `12:D05`), but after a day ([`time_of_day`]).
        let reading = if self == Reader::Timespan
            && split_hour(text).is_some_and(|(_, rest)| rest.contains('D'))
        {
            Reading::Rejected
        } else if self == Reader::Time && !text.contains(':') {
            time_digits(text)
        } else if self == Reader::Minute {
            let Some((hour, rest)) = split_hour(text) else {
                return Reading::Unknown;
            };
            minutes(hour, rest).map_or(Reading::Rejected, Reading::Value)
        } else if let Some(reading) = self.read_unminuted(text) {
            reading
        } else if let Some(reading) = self.read_packed(text) {
            reading
        } else {
            let Some(clock) = Clock::scan(text) else {
                return Reading::Unknown;
            };
            // A timespan's hour of 11 or more digits q reads in ways not
            // modelled.
            if self == Reader::Timespan && clock.hour.len() > 10 {
                return Reading::Unknown;
            }
            if let Some(reading) = self.by_position(text, &clock) {
                return reading;
            }
            self.read_clock(&clock, false)
        };
        match reading {
            // Computed in 32 bits, where the wrapped value `0N` is null.
            Reading::Value(v) if self != Reader::Timespan => match wrap(v) {
                i32::MIN => Reading::Rejected,
                v => Reading::Value(v.into()),
            },
            reading => reading,
        }
    }

    /// What the second, time or timespan reader makes of `clock`, before
    /// 32-bit wrapping.
    fn read_clock(self, clock: &Clock, after_day: bool) -> Reading {
        let days = self.reads_days(clock.hour);
        let Some(minute) = clock.minute else {
            // `H:` alone: two to four hour digits, but a timespan's days.
            return match self
                .hours(clock.hour)
                .filter(|_| (2..=4).contains(&clock.hour.len()) || days)
            {
                Some(h) => self.value(h * 3600, 0),
                None => Reading::Rejected,
            };
        };
        let Some((sep, rest)) = clock.after_minute else {
            // `H:MM`, where a longer hour holds its own minutes, but a
            // timespan's days: `123:45` is 01:23:45.
            let (h, m, s) = if clock.hour.len() <= 2 || days {
                (self.hours(clock.hour), minute, 0)
            } else {
                let (h, m) = clock.hour.split_at(clock.hour.len() - 2);
                (Clock::hours(h), number(m), minute)
            };
            return h.map_or(Reading::Rejected, |h| self.hms(h, m, s, 0));
        };
        let Some(hours) = self.hours(clock.hour).filter(|_| minute < 60) else {
            return Reading::Rejected;
        };
        let Some(minutes) = self.in_minutes(hours, minute) else {
            return Reading::Rejected;
        };
        // A time or timespan reads a `.` after the minutes, or one char
        // later after a one-digit hour's, as the point of a fraction to the
        // end (`12:30.5`, `1:30.5`, `1:30a.5`); anything after that fraction
        // it reads by position (`"T"$"12:30.45:"` is 12:30:45), not modelled.
        let point = match sep {
            '.' => Some(rest),
            _ if clock.hour.len() == 1 => rest.strip_prefix('.'),
            _ => None,
        };
        if let Some(fraction) = point.filter(|_| self != Reader::Second) {
            // A time reads a long hour's `.` by position, so only a one- or
            // two-digit hour, or a timespan's days, reach here: no 32-bit
            // stage wraps.
            return if all_digits(fraction) {
                self.value(minutes * 60, padded(fraction, self.fraction_digits()))
            } else {
                Reading::Unknown
            };
        }
        // Any other separator, then two-digit seconds (`12:30:45`,
        // `00:11n05`), or none at all (`12:30:`, `12:30a`); but five chars
        // hold no seconds, a one-digit hour's minutes and a separator
        // (`1:30:`, `1:30a`).
        match two_digits(rest) {
            Some((second, tail)) if second < 60 => {
                let Some(seconds) = self.in_seconds(minutes, second) else {
                    return Reading::Rejected;
                };
                // Where the text's index 8 falls in the tail: q's readers look
                // there for a point. A long hour's seconds, or a clock's after
                // a day, reach past it.
                let index_8 = 2usize.checked_sub(clock.hour.len()).filter(|_| !after_day);
                let fraction = match self {
                    Reader::Time => time_fraction(tail, index_8),
                    Reader::Timespan => timespan_fraction(tail, index_8),
                    // The second reader ignores what follows its seconds.
                    Reader::Minute | Reader::Second => Some(0),
                };
                fraction.map_or(Reading::Rejected, |f| self.value(seconds, f))
            }
            None if rest.is_empty() && clock.hour.len() == 1 => self.value(minutes * 60, 0),
            _ => Reading::Rejected,
        }
    }

    /// How the time or timespan reader reads `text` by position, where it
    /// does. The time reader reads a 9-character unsigned text with no `.`
    /// as digits (`"T"$"123456789"` is 12:34:56.789), so it rejects a clock
    /// there not ending in `:` (`123:30:45`, `001904:30`, `12:30:45a`).
    /// A long hour's `.` after its minutes it reads in ways not modelled
    /// (`"T"$"123:30.45"` is 01:23:30.450), and other long hours as the
    /// second reader does (but see [`Reader::read_packed`]). The timespan
    /// reader reads a `.` one char after a one-digit hour's seconds in ways
    /// not modelled (`"N"$"1:30a45a.5"` is null, `"N"$"1:30a45b.5"`
    /// 01:30:45.5).
    fn by_position(self, text: &str, clock: &Clock) -> Option<Reading> {
        match (self, clock.hour.len(), clock.after_minute) {
            (Reader::Time, ..)
                if text.len() == 9 && !text.contains('.') && !text.ends_with(':') =>
            {
                Some(Reading::Rejected)
            }
            (Reader::Time, 3.., Some(('.', _))) => Some(Reading::Unknown),
            (Reader::Timespan, 1, _)
                if text
                    .get(7..9)
                    .is_some_and(|t| !t.starts_with('.') && t.ends_with('.')) =>
            {
                Some(Reading::Unknown)
            }
            _ => None,
        }
    }

    /// The second, time or timespan reader's reading of a two-digit hour,
    /// its `:`, any char but a `.`, and two seconds digits, which q reads
    /// with no minutes (`12:305` and `12:a05` are 12:00:05), then nothing
    /// or, but for the second reader, a `.` and a fraction (`12:305.5`).
    /// None for other text.
    fn read_unminuted(self, text: &str) -> Option<Reading> {
        let (hour, rest) = split_hour(text).filter(|(hour, _)| hour.len() == 2)?;
        let (s, after) = two_digits(rest.strip_prefix(|c: char| c != '.')?)?;
        let f = match after.strip_prefix('.') {
            None if after.is_empty() => Some(0),
            Some(f) if self != Reader::Second => fraction(f, self.fraction_digits()),
            Some(_) => None,
            None => return None,
        };
        Some(f.map_or(Reading::Rejected, |f| self.hms(number(hour), 0, s, f)))
    }

    /// The time reader's reading of `text` with a 5- or 8-digit hour, whose
    /// digits it reads [by count](by_count): `hhhmm`, then two seconds digits
    /// after its `:` (`00227:43` is 02:27:43), or `hhhhmmss` (`00044249:`
    /// is 04:42:49); then a fraction of the second: after a 5-digit hour's
    /// seconds, which end at the text's index 8 as a two-digit hour's do,
    /// [as after those](time_fraction), so a `:` straight after them is a
    /// point; after an 8-digit hour's `:`, to the end (`00227:43:42` and
    /// `00044249:42` are 420 milliseconds past the second).
    /// None for other text, and for a 5-digit hour with another char than
    /// `:` or `.` after its first field, read as a long hour
    /// (`00227:30a45`).
    fn read_packed(self, text: &str) -> Option<Reading> {
        let (hour, rest) = split_hour(text).filter(|_| self == Reader::Time)?;
        let ((h, m, s), f) = match (hour.len(), rest.as_bytes().get(2)) {
            (8, _) => (by_count(hour), fraction(rest, 3)),
            (5, None | Some(b':' | b'.')) => {
                let Some((s, after)) = two_digits(rest) else {
                    return Some(Reading::Rejected);
                };
                let (h, m, _) = by_count(hour);
                ((h, m, s), time_fraction(after, Some(0)))
            }
            _ => return None,
        };
        Some(f.map_or(Reading::Rejected, |f| self.hms(h, m, s, f)))
    }

    /// `h:m:s` and a `fraction` in this reader's unit, or rejected where the
    /// minutes or seconds are past 59 or a stage is a null.
    fn hms(self, h: i64, m: i64, s: i64, fraction: i64) -> Reading {
        if m >= 60 || s >= 60 {
            return Reading::Rejected;
        }
        self.in_minutes(h, m)
            .and_then(|m| self.in_seconds(m, s))
            .map_or(Reading::Rejected, |secs| self.value(secs, fraction))
    }

    /// `h:m` in minutes, or None where this stage is a null (see the module
    /// docs).
    fn in_minutes(self, h: i64, m: i64) -> Option<i64> {
        self.stage(h * 60 + m)
    }

    /// `minutes` and `s` in seconds, the next stage, or None where it is a
    /// null.
    fn in_seconds(self, minutes: i64, s: i64) -> Option<i64> {
        self.stage(minutes * 60 + s)
    }

    /// A stage's value, or None where it wraps to the null in 32 bits (a
    /// timespan reader works in 64).
    fn stage(self, value: i64) -> Option<i64> {
        (self == Reader::Timespan || wrap(value) != i32::MIN).then_some(value)
    }

    /// Does this reader read days in the hour field `hour`? A timespan does
    /// in a long one ([`Reader::hours`]).
    fn reads_days(self, hour: &str) -> bool {
        self == Reader::Timespan && hour.len() > 2
    }

    /// The hours this reader reads from a clock's hour field, if they fit:
    /// its digits, as an int; but a timespan reads a long one, of 4 to 9
    /// digits, as days, a char it skips, the day mark's place, and two hour
    /// digits (`"N"$"1010:"` is 34 hours), and rejects one of 3 or 10.
    fn hours(self, hour: &str) -> Option<i64> {
        if !self.reads_days(hour) {
            return Clock::hours(hour);
        }
        let (days, hh) = hour.split_at(hour.len() - 3);
        (4..=9)
            .contains(&hour.len())
            .then(|| number(days) * 24 + number(&hh[1..]))
    }

    /// `seconds` and a `fraction` in this reader's unit, in 64 bits,
    /// wrapping, a timespan's null `0N` rejected. A minute, second or time
    /// can't reach it here: their 32-bit wrapping is [`Reader::read`]'s.
    fn value(self, seconds: i64, fraction: i64) -> Reading {
        match seconds
            .wrapping_mul(self.per_second())
            .wrapping_add(fraction)
        {
            i64::MIN => Reading::Rejected,
            v => Reading::Value(v),
        }
    }

    /// This reader's units in a second (a minute reads none).
    fn per_second(self) -> i64 {
        match self {
            Reader::Minute | Reader::Second => 1,
            Reader::Time => 1_000,
            Reader::Timespan => 1_000_000_000,
        }
    }

    /// The digits of a fraction this reader reads: a time's milliseconds or
    /// a timespan's nanoseconds.
    fn fraction_digits(self) -> usize {
        if self == Reader::Time { 3 } else { 9 }
    }
}

/// What q's time reader makes of `text` without a `:`: digits with
/// perhaps a `.` and a fraction (`1234`, `12.5`, `.5`), read by count: up
/// to two are hours, three to five hours and two minute digits (`123` is
/// 01:23, `12345` 123:45), six or seven hours, minutes and seconds
/// (`0123456` is 12:34:56), eight four hour digits, then minutes and
/// seconds (`00010000` is 01:00:00), each field after the hours below 60;
/// the fraction is of a second, and any tail after its first three digits
/// is ignored (`12.123a`, not `12.12a`). Nine or more digits q reads in
/// ways not modelled, as it does text of another form (`2020.01.01`).
fn time_digits(text: &str) -> Reading {
    let (whole, after) = text.split_once('.').unwrap_or((text, ""));
    if text.is_empty() {
        return Reading::Rejected;
    }
    if !all_digits(whole) || whole.len() > 8 {
        return Reading::Unknown;
    }
    let (h, m, s) = by_count(whole);
    fraction(after, 3).map_or(Reading::Rejected, |f| Reader::Time.hms(h, m, s, f))
}

/// What the timespan reader makes of a clock after a day and its `D`
/// ([`crate::timespan`]): one with a two-digit hour, read as after an hour
/// with days, and no day mark (`1D12:30:45a.5`, `1D12:30D45`), or with no
/// minutes (`1D12:305`).
pub(crate) fn time_of_day(text: &str) -> Reading {
    if split_hour(text).is_none_or(|(hour, _)| hour.len() != 2) {
        return Reading::Rejected;
    }
    if let Some(reading) = Reader::Timespan.read_unminuted(text) {
        return reading;
    }
    match Clock::scan(text) {
        Some(clock) => Reader::Timespan.read_clock(&clock, true),
        None => Reading::Unknown,
    }
}

/// The hours, minutes and seconds q reads from `digits` by count, as its
/// time and timespan readers read digits alone and its time reader a 5- or
/// 8-digit hour: up to two are hours, the last two of three to five
/// minutes, and the last four of six or more minutes and seconds (`123` is
/// 01:23, `0123456` 12:34:56).
pub(crate) fn by_count(digits: &str) -> (i64, i64, i64) {
    let n = digits.len();
    match n {
        ..=2 => (number(digits), 0, 0),
        3..=5 => (number(&digits[..n - 2]), number(&digits[n - 2..]), 0),
        _ => (
            number(&digits[..n - 4]),
            number(&digits[n - 4..n - 2]),
            number(&digits[n - 2..]),
        ),
    }
}

/// The milliseconds the time reader reads from what follows a clock's
/// seconds, `tail`, or None where it rejects them: the fraction it
/// [finds](found_fraction), where a `:` at the text's index 8, at
/// `index_8` in the tail, is a point too: straight after a two-digit
/// hour's seconds, or one char later after a one-digit hour's
/// (`12:30:45:5` and `1:30:45a:5` are 500 milliseconds past the second).
fn time_fraction(tail: &str, index_8: Option<usize>) -> Option<i64> {
    match index_8.and_then(|i| tail.get(i..)?.strip_prefix(':')) {
        Some(f) => fraction(f, 3),
        None => found_fraction(tail, 3),
    }
}

/// The nanoseconds the timespan reader reads from what follows a clock's
/// seconds, `tail`, or None where it rejects them. After an hour with days,
/// whose seconds reach past the text's index 8 (`index_8` is None), it
/// takes the fraction it [finds](found_fraction) (`1234:30:45a.5`);
/// otherwise only one straight after the seconds (`12:30:45.5`), and
/// nothing else from index 8 on (`1:30:45a`; not `12:30:45:`).
fn timespan_fraction(tail: &str, index_8: Option<usize>) -> Option<i64> {
    let Some(index_8) = index_8 else {
        return found_fraction(tail, 9);
    };
    match tail.strip_prefix('.') {
        Some(f) => fraction(f, 9),
        None => (tail.len() <= index_8).then_some(0),
    }
}

/// The fraction, in units of its `n`th digit, that a time or timespan
/// reader finds in `tail` after a clock's seconds: at its first `.`
/// (`12:30:45.5`, `12:30:45a.5`, `123:30:45:.5`); without one it ignores
/// the tail (`12:30:45ab`, `12:30:45a:5`). None where it rejects the
/// fraction.
fn found_fraction(tail: &str, n: usize) -> Option<i64> {
    tail.split_once('.')
        .map_or(Some(0), |(_, f)| fraction(f, n))
}

/// A fraction's value in units of its `n`th digit, from the text after its
/// point: its digits, then anything if there are `n` of them
/// (`12:30:45.678:` is a time, `12:30:45.6789ab` too; not `12:30:45.6:`).
/// None where the reader rejects it.
pub(crate) fn fraction(text: &str, n: usize) -> Option<i64> {
    let digits = text.bytes().take_while(u8::is_ascii_digit).count();
    (digits >= n || digits == text.len()).then(|| padded(&text[..digits], n))
}

/// A fraction's first `n` digits, padded with zeros: `.5` is 500
/// milliseconds.
fn padded(fraction: &str, n: usize) -> i64 {
    fraction
        .bytes()
        .chain(std::iter::repeat(b'0'))
        .take(n)
        .fold(0, |v, d| v * 10 + i64::from(d - b'0'))
}

/// Clock text as the second, time and timespan readers take it: an hour of
/// digits and `:`, then perhaps two-digit minutes, then perhaps a separator
/// (any char but a digit, after a longer hour than one digit; `:` as
/// written) and the text after it.
struct Clock<'a> {
    hour: &'a str,
    minute: Option<i64>,
    /// The separator after the minutes and the text after it, if any.
    after_minute: Option<(char, &'a str)>,
}

impl<'a> Clock<'a> {
    /// `text` split into its fields, if the readers model it.
    fn scan(text: &'a str) -> Option<Self> {
        let (hour, rest) = split_hour(text)?;
        if rest.is_empty() {
            return Some(Clock {
                hour,
                minute: None,
                after_minute: None,
            });
        }
        let (minute, rest) = two_digits(rest)?;
        let mut chars = rest.chars();
        let after_minute = match chars.next() {
            None => None,
            // Digits after a longer hour's minutes are read by position, not
            // modelled; after a one-digit hour's, the first separates the
            // seconds (`1:30045` is 01:30:45).
            Some(c) if c.is_ascii_digit() && hour.len() > 1 => return None,
            Some(sep) => Some((sep, chars.as_str())),
        };
        Some(Clock {
            hour,
            minute: Some(minute),
            after_minute,
        })
    }

    /// The hour as read, if it fits a 32-bit int.
    fn hours(digits: &str) -> Option<i64> {
        digits.parse::<i64>().ok().filter(|&h| h <= i32::MAX.into())
    }
}

/// A clock's hour, the digits before its first `:`, and the rest.
fn split_hour(text: &str) -> Option<(&str, &str)> {
    let (hour, rest) = text.split_once(':')?;
    (!hour.is_empty() && all_digits(hour)).then_some((hour, rest))
}

/// The minute reader's value for `hour:rest`: the hour, then nothing (but
/// after a one-digit hour) or two minute digits, ignoring whatever follows
/// them.
fn minutes(hour: &str, rest: &str) -> Option<i64> {
    let hours = Clock::hours(hour)?;
    let minute = if rest.is_empty() && hour.len() > 1 {
        0
    } else {
        two_digits(rest)?.0
    };
    if minute >= 60 {
        return None;
    }
    Reader::Minute.in_minutes(hours, minute)
}

/// Two digits at the start of `text`, and the rest.
fn two_digits(text: &str) -> Option<(i64, &str)> {
    let digits = text.get(..2).filter(|d| all_digits(d))?;
    Some((number(digits), &text[2..]))
}

#[cfg(test)]
mod tests {
    use super::{Reader, Reading};

    /// `(reader, text, q's value, or None where q rejects it)`, from q 4.1's
    /// casts (`"U"$`, `"V"$`, `"T"$`, `"N"$`) as longs.
    #[rustfmt::skip]
    const READINGS: &[(Reader, &str, Option<i64>)] = &[
        (Reader::Minute, "12:", Some(720)),
        (Reader::Minute, "1:23", Some(83)),                // a one-digit hour
        (Reader::Minute, "-0:12", Some(-12)),
        (Reader::Minute, "1:2", None),
        (Reader::Minute, "1:", None),
        (Reader::Minute, "12:30", Some(750)),
        (Reader::Minute, "12:30:", Some(750)),
        (Reader::Minute, "12:30:45", Some(750)),          // the rest is ignored
        (Reader::Minute, "12:301", Some(750)),
        (Reader::Minute, "12:30a.:", Some(750)),
        (Reader::Minute, "12:3a", None),
        (Reader::Minute, "12::", None),
        (Reader::Minute, "12:60", None),
        (Reader::Minute, "123:45", Some(7425)),           // any hour
        (Reader::Minute, "2147483647:00", Some(-60)),     // 32 bits, wrapping
        (Reader::Minute, "2147483648:00", None),          // an hour past an int
        (Reader::Minute, "35791394:07", Some(2_147_483_647)),
        (Reader::Minute, "35791394:08", None),            // wraps to the null
        (Reader::Second, "12:", Some(43_200)),
        (Reader::Second, "1234:", Some(4_442_400)),
        (Reader::Second, "12345:", None),                 // `H:`: at most four digits
        (Reader::Second, "12:30", Some(45_000)),
        (Reader::Second, "123:45", Some(5025)),           // 01:23:45
        (Reader::Second, "1234:45", Some(45_285)),        // 12:34:45
        (Reader::Second, "999:45", None),                 // 9:99:45
        (Reader::Second, "2147483648:00", Some(1152)),    // the hour read is 21474836
        (Reader::Second, "12:30:", None),
        (Reader::Second, "12:30:45", Some(45_045)),
        (Reader::Second, "123:30:45", Some(444_645)),
        (Reader::Second, "12:30:45.678", Some(45_045)),   // the tail is ignored
        (Reader::Second, "12:30:45:", Some(45_045)),
        (Reader::Second, "12:30:60", None),
        (Reader::Second, "00:11n05", Some(665)),          // any separator
        (Reader::Second, "12:60:00", None),
        (Reader::Second, "12:30.45", Some(45_045)),
        (Reader::Second, "12:30u:", None),                // ...then no seconds
        (Reader::Second, "12:42:5612", Some(45_776)),     // the rest is ignored
        (Reader::Second, "596523:14:07", Some(2_147_483_647)),
        (Reader::Second, "596523:14:08", None),
        (Reader::Second, "35791394:08:27", None),         // its minutes wrap to the null
        (Reader::Second, "116322030:56:01", Some(-2_147_483_647)), // minutes*60 alone may
        (Reader::Time, "596523:14:08", None),             // its seconds wrap to the null
        (Reader::Time, "116322030:56:01", Some(1000)),
        (Reader::Time, "596:31:23.648", None),             // its milliseconds wrap to the null
        (Reader::Time, "12:", Some(43_200_000)),
        (Reader::Time, "12:30", Some(45_000_000)),
        (Reader::Time, "12:30:", None),
        (Reader::Time, "12:30:45", Some(45_045_000)),
        (Reader::Time, "12:30:45.", Some(45_045_000)),
        (Reader::Time, "12:30:45.5", Some(45_045_500)),   // padded
        (Reader::Time, "12:30:45.6789", Some(45_045_678)),
        (Reader::Time, "12:30:45:", Some(45_045_000)),
        (Reader::Time, "99:59:59.999", Some(359_999_999)),
        (Reader::Time, "1234:30:45", Some(149_277_704)),  // longer hours, wrapping
        (Reader::Time, "123:30:45.", Some(444_645_000)),
        (Reader::Time, "123:30:45", None),                // ...but not these
        (Reader::Time, "001904:30", None),
        (Reader::Time, "12:30:45a", None),                // 9 characters, no `.`
        (Reader::Time, "12:42:560", None),
        (Reader::Time, "12:30:45.678:", Some(45_045_678)), // a whole fraction, then more
        (Reader::Time, "12:30:45.6789u", Some(45_045_678)),
        (Reader::Time, "12:30:45.5:", None),             // ...not part of one
        (Reader::Time, "12:30:45.5u", None),
        (Reader::Time, "12:30:45ab", Some(45_045_000)),   // the tail is ignored
        (Reader::Time, "12:30:45t:", Some(45_045_000)),
        (Reader::Time, "12:30:45a:5", Some(45_045_000)),
        (Reader::Time, "12:30:45a.5", Some(45_045_500)),  // ...but for a `.`'s fraction
        (Reader::Time, "12:30:45a.5:", None),
        (Reader::Time, "12:30:45:5", Some(45_045_500)),   // ...or a two-digit hour's `:`
        (Reader::Time, "12:30:45::", None),
        (Reader::Time, "123:30:45:5", Some(444_645_000)),
        (Reader::Time, "123:30:45:.5", Some(444_645_500)),
        (Reader::Time, "12:30:45.6789ab", Some(45_045_678)),
        (Reader::Time, "12:30a", None),
        (Reader::Time, "12:30.1", Some(45_000_100)),     // a fraction of the minute
        (Reader::Time, "12:30D45.5", Some(45_045_500)),
        (Reader::Time, "1234:30a45", Some(149_277_704)),  // a long hour's letter
        (Reader::Time, "00227:43", Some(8_863_000)),      // 002:27, then seconds
        (Reader::Time, "00227:43:42", Some(8_863_420)),   // ...then a fraction
        (Reader::Time, "00227:43.4", Some(8_863_400)),
        (Reader::Time, "00227:43:42:", None),
        (Reader::Time, "00227:", None),
        (Reader::Time, "00260:43", None),
        (Reader::Time, "00227:30a45.5", Some(819_045_500)), // read as a long hour
        (Reader::Second, "12:305", Some(43_205)),         // no minutes: 12:00:05
        (Reader::Second, "12:a05", Some(43_205)),
        (Reader::Second, "12:345", Some(43_245)),
        (Reader::Second, "12:060", None),                 // ...seconds below 60
        (Reader::Second, "12:305.5", None),               // ...no fraction
        (Reader::Time, "12:305.5", Some(43_205_500)),     // ...but a time's
        (Reader::Time, "12:305.123a", Some(43_205_123)),
        (Reader::Time, "12:305.12a", None),
        (Reader::Timespan, "99:305", Some(356_405_000_000_000)),
        (Reader::Timespan, "12:305.123456789a", Some(43_205_123_456_789)),
        (Reader::Timespan, "12:D05", None),               // ...a `D`, a timespan's day mark
        (Reader::Timespan, "12:305.123456789D", None),
        (Reader::Second, "12:D05", Some(43_205)),
        (Reader::Time, "99", Some(356_400_000)),         // digits by count
        (Reader::Time, ".5", Some(500)),
        (Reader::Time, "12.", Some(43_200_000)),
        (Reader::Time, "12.123a5", Some(43_200_123)),     // a tail after three digits
        (Reader::Time, "12.12a", None),
        (Reader::Time, "123.45", Some(4_980_450)),
        (Reader::Time, "12345", Some(445_500_000)),
        (Reader::Time, "0000005", Some(5000)),
        (Reader::Time, "00010000", Some(3_600_000)),
        (Reader::Time, "24000000.5", Some(50_065_908)),  // 2400 hours, wrapping
        (Reader::Time, "05963123.6479", Some(2_147_483_647)),
        (Reader::Time, "05963123.648", None),            // ...to the null
        (Reader::Time, "060", None),                     // a field past 59
        (Reader::Time, "2360", None),
        (Reader::Time, "235960", None),
        (Reader::Time, "1234567.5", None),
        (Reader::Time, "12345678", None),
        (Reader::Time, "00006000", None),
        (Reader::Time, "", None),
        (Reader::Time, "00044249:", Some(16_969_000)),    // 0004:42:49
        (Reader::Time, "00044249:987", Some(16_969_987)),
        (Reader::Time, "00044249:12a", None),
        (Reader::Time, "00044249:123a", Some(16_969_123)), // 3 digits, then anything
        (Reader::Time, "00044249:.", None),
        (Reader::Time, "00227:4", None),
        (Reader::Time, "59631:23:647", Some(2_147_483_647)),
        (Reader::Time, "59631:23:648", None),             // wraps to the null
        (Reader::Timespan, "12:30:45", Some(45_045_000_000_000)),
        (Reader::Timespan, "12:30:45.5", Some(45_045_500_000_000)),
        (Reader::Timespan, "12:30:45.123456789", Some(45_045_123_456_789)),
        (Reader::Timespan, "12:30:45.1234567891", Some(45_045_123_456_789)),
        (Reader::Timespan, "12:30:45:", None),
        (Reader::Timespan, "12:30:45u:", None),           // nor letters
        (Reader::Timespan, "12:42:5612", None),           // nor digits
        (Reader::Timespan, "12:30D45", None),             // `D` is its day mark
        (Reader::Timespan, "12:30:45.123456789:", Some(45_045_123_456_789)),
        (Reader::Timespan, "12:30:45.12345678:", None),
        (Reader::Timespan, "12:30:45.123456789x.:", Some(45_045_123_456_789)), // anything
        (Reader::Timespan, "12:30:45.123456789xD", None), // ...but its day mark
        (Reader::Timespan, "12:30:", None),
        (Reader::Timespan, "1010:", Some(122_400_000_000_000)), // 1 day, 10 hours
        (Reader::Timespan, "12345678901:30D45", None),
        (Reader::Timespan, "1:30a45D.", None),
        (Reader::Timespan, "1234:30:45.6789", Some(210_645_678_900_000)),
        (Reader::Timespan, "1234:45", Some(211_500_000_000_000)), // no minutes in the hour
        (Reader::Timespan, "1234:30:45a.5", Some(210_645_500_000_000)), // a found fraction
        (Reader::Timespan, "1234:30:45:", Some(210_645_000_000_000)),
        (Reader::Timespan, "1234:30:45.5D", None),
        (Reader::Timespan, "973291506:", Some(-8_141_356_368_547_758_080)), // 64-bit wrapping
        (Reader::Timespan, "106751023:47:16.854775808", None), // ...to the null
        (Reader::Timespan, "123:30", None),             // 3 digits
        (Reader::Timespan, "1234567890:", None),        // 10
        (Reader::Timespan, "99:30", Some(358_200_000_000_000)),
        (Reader::Second, "7:", None),                     // a one-digit hour
        (Reader::Second, "7:19", Some(26_340)),
        (Reader::Second, "7:19:", Some(26_340)),          // five chars: no seconds
        (Reader::Second, "7:193", Some(26_340)),
        (Reader::Second, "7:1930", None),
        (Reader::Second, "7:19305", Some(26_345)),        // any separator, a digit too
        (Reader::Second, "7:19:30", Some(26_370)),
        (Reader::Time, "7:19.5", Some(26_340_500)),
        (Reader::Time, "7:19a.5", Some(26_340_500)),      // a point one char later
        (Reader::Time, "7:19:30a:5", Some(26_370_500)),   // a `:` at index 8
        (Reader::Time, "7:19:30:12", Some(26_370_000)),
        (Reader::Time, "7:19:30ab", None),                // 9 characters, no `.`
        (Reader::Timespan, "7:19:30a", Some(26_370_000_000_000)),
        (Reader::Timespan, "7:19:30ab", None),            // a char at index 8
        (Reader::Timespan, "7:19D", None),
        (Reader::Timespan, "7:19:", Some(26_340_000_000_000)),
        (Reader::Timespan, "7:19a.5", Some(26_340_500_000_000)),
        (Reader::Time, "7:193.5", Some(26_340_500)),       // a digit, then the point
        (Reader::Second, "7:193.5", None),
        (Reader::Timespan, "7:19D.5", None),              // a timespan's `D` first
        (Reader::Time, "7:19D.5", Some(26_340_500)),
        (Reader::Minute, "-12:30", Some(-750)),            // a sign negates
        (Reader::Minute, "-2147483647:00", Some(60)),
        (Reader::Minute, "-35791394:08", None),
        (Reader::Second, "-12:30:45:", Some(-45_045)),
        (Reader::Second, "-1:30:00", Some(-5400)),
    ];

    #[test]
    fn readings() {
        for &(reader, text, want) in READINGS {
            let want = want.map_or(Reading::Rejected, Reading::Value);
            assert_eq!(reader.read(text), want, "{reader:?} {text:?}");
        }
    }

    /// Text outside the modelled clocks: no reading claimed.
    #[test]
    fn unknown() {
        for (reader, text) in [
            (Reader::Timespan, "1:30a45a.5"), // null; `1:30a45b.5` is 01:30:45.5
            (Reader::Time, "00227:4312"),     // digits after a 5-digit hour's field
            (Reader::Second, "12:3055"),      // a digit after the minutes (#403)
            (Reader::Time, "1234:30.45"),
            (Reader::Time, "123:30.45"),        // q reads 01:23:30.450
            (Reader::Timespan, "12345678901:"), // a timespan's 11-digit hour
            (Reader::Timespan, "1D10:"),        // a `D` in the hour
            (Reader::Time, "12:30.45:"),        // a `:` after a fraction of the minutes
            (Reader::Second, "12:30 "),         // a cast trims spaces
            (Reader::Time, "12:30:45 "),
            (Reader::Minute, " 12:30"),
            (Reader::Minute, "1230"),    // q reads 12:30 by position
            (Reader::Time, "123456789"), // q reads 12:34:56.789
        ] {
            assert_eq!(reader.read(text), Reading::Unknown, "{reader:?} {text:?}");
        }
    }

    #[test]
    fn of_word() {
        for (word, reader, text) in [
            ("12:30", Reader::Minute, "12:30"),
            ("123:45:", Reader::Second, "123:45:"), // 7 characters
            ("123:30:45", Reader::Second, "123:30:45"),
            ("1234:30:45", Reader::Time, "1234:30:45"), // 10
            ("12:30:45.678:", Reader::Time, "12:30:45.678:"),
            ("12:30:45.12345", Reader::Timespan, "12:30:45.12345"), // 14
            ("12:30v", Reader::Second, "12:30"),
            ("12:30:45u", Reader::Minute, "12:30:45"),
            ("12:30:45.678t", Reader::Time, "12:30:45.678"),
            ("12:30:45u:", Reader::Time, "12:30:45u:"), // the letter isn't last
            ("12:30n", Reader::Timespan, "12:30"),
            ("-12:30:45.678", Reader::Time, "-12:30:45.678"), // 13, signed
            ("-12:30:45.6789", Reader::Timespan, "-12:30:45.6789"), // 14
            ("12:30D45v", Reader::Second, "12:30D45"),        // a letter reads past `D`
            ("12:30a", Reader::Minute, "12:30a"),             // not a type letter
            ("12:30:45x", Reader::Second, "12:30:45x"),
        ] {
            assert_eq!(Reader::of_word(word), Some((reader, text)), "{word:?}");
        }
        // Another type's letter: not a clock.
        for word in [
            "12:30b", "12:30c", "12:30p", "12:30s", "12:30z", "12:30D", "12:30T", "12:30D45",
            "12:D30", "12:30",
        ] {
            let clock = word.len() == 5;
            assert_eq!(Reader::of_word(word).is_some(), clock, "{word:?}");
        }
    }
}
