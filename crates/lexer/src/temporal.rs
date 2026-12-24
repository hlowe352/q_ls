//! Which text q's temporal readers read: its casts from a string (`"D"$`,
//! `"T"$` and their kin), by which it reads a literal's word and a vector's
//! items.
//!
//! The rule: a word is a date, a clock, digits, or a date or a count of days
//! with a time after it, each field in its range, and the value in its
//! type's. A leading `-` negates any of them.
//!
//! - **A date** is `yyyy.m.d`, `yyyymmdd` or `yymmdd`, and names a day of
//!   the calendar. A month's year is its word's first four chars and its
//!   month the last two (`2020.01`, but also `2020.13.05`), or `yymm`.
//! - **A clock** is `h:mm`, `h:mm:ss`, or either with a fraction
//!   (`12:30.5` has no seconds), or two or more hour digits and a `:`
//!   (`12:`). Any char separates the seconds (`12:30a45`). A reader reads as
//!   far as its type is precise and ignores what follows: a minute after
//!   `mm`, a second after `ss`, a time after three digits of a fraction and
//!   a timespan after nine (`12:30:45.678u` is a minute). A time, or a
//!   timespan after a day, also ignores text other than a fraction after
//!   `ss`. An hour of three digits or more with no seconds holds its own
//!   minutes (`123:45v` is 01:23:45), and a timespan's has two at most.
//! - **Digits** are fields by count, a time's perhaps with a fraction:
//!   `hh`, `hmm` to `hhhmm`, or `hhmmss` and longer (`1230t` is 12:30).
//! - **A day and a time**: a timespan's (and a timestamp's, which q reads
//!   alike) day mark is `D`, and a datetime's `T`. The time is empty, digits
//!   or a clock with a two-digit hour. Each reads the other's mark too, but
//!   only before a clock (`2020.01.01T12:30` is a timestamp, `2020.01.01T12`
//!   none).
//!
//! q finds its fields by position, so it reads some mangled words too
//! (`12:305` is 12:00:05, `1010:30n` a day and 10:30), and rejects a few
//! others (`2020.11.3D`, though not `2020.1.3D`). They aren't modelled: no
//! reader here reads the first kind, and the timespan reader reads the
//! second.

/// One of q's temporal readers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reader {
    Month,
    Date,
    Datetime,
    /// Reads what [`Reader::Timespan`] does: a timestamp is the timespan
    /// since 2000.01.01.
    Timestamp,
    Timespan,
    Minute,
    Second,
    Time,
}

impl Reader {
    /// The reader q reads a clock word with, and the text it reads. `word`
    /// is a whole word as q's tokenizer reads it, sign included. A final
    /// `u`, `v`, `t`, `n` or `p` picks its type and is dropped (`12:30v`);
    /// another letter is part of the text, and the word's length picks the
    /// reader. None for a word q doesn't read as a clock: one ending in
    /// another type letter (`12:30c` is a char), or with a `D` or `T` and no
    /// type letter (`12:30D45`).
    #[must_use]
    pub fn of_clock(word: &str) -> Option<(Reader, &str)> {
        let reader = match word.as_bytes().last()? {
            b'u' => Reader::Minute,
            b'v' => Reader::Second,
            b't' => Reader::Time,
            b'n' => Reader::Timespan,
            b'p' => Reader::Timestamp,
            b'b'..=b'j' | b'm' | b's' | b'z' => return None,
            _ if word.contains(['D', 'T']) => return None,
            _ => return Some((Reader::of_length(word), word)),
        };
        Some((reader, &word[..word.len() - 1]))
    }

    /// The reader a clock word's length, sign and letter included, picks. It
    /// types a word without a type letter ([`Reader::of_clock`]), and any
    /// clock word earlier in a vector, whose letter q ignores there
    /// (`12:30:45t 12:00` is a second vector).
    #[must_use]
    pub fn of_length(word: &str) -> Reader {
        match word.len() {
            ..=6 => Reader::Minute,
            7..=9 => Reader::Second,
            10..=13 => Reader::Time,
            _ => Reader::Timespan,
        }
    }

    /// Does this reader read `text` to a value?
    #[must_use]
    pub fn reads(self, text: &str) -> bool {
        let text = text.strip_prefix('-').unwrap_or(text);
        match self {
            Reader::Month => is_month(text),
            Reader::Date => date(text).is_some(),
            Reader::Timestamp => Reader::Timespan.reads(text),
            Reader::Datetime | Reader::Timespan => match text.find(['D', 'T']) {
                Some(mark) => self.reads_day_and_time(text, mark),
                None => self.reads_unmarked(text),
            },
            Reader::Minute | Reader::Second | Reader::Time => self.time(text).is_some(),
        }
    }

    /// Does a datetime or timespan reader read `text`, whose day `mark`
    /// ends?
    fn reads_day_and_time(self, text: &str, mark: usize) -> bool {
        let (day, time) = (&text[..mark], &text[mark + 1..]);
        let own = if self == Reader::Timespan { "D" } else { "T" };
        let (days, time_reader) = match self {
            Reader::Timespan if day.len() <= 6 => (number(day), self),
            Reader::Timespan => (timespan_date(day), self),
            _ => (date(day), Reader::Time),
        };
        let seconds = match time.find(':') {
            Some(2) => time_reader.clock(time, true),
            None if text[mark..].starts_with(own) && time.is_empty() => Some(0),
            // A day's digits count seconds in an int, however many they are.
            None if text[mark..].starts_with(own) => time_reader
                .digits(time, true)
                .filter(|&seconds| Reader::Second.holds(seconds)),
            _ => None,
        };
        days.zip(seconds)
            .is_some_and(|(days, s)| self == Reader::Datetime || self.holds(days * 86_400 + s))
    }

    /// Does a datetime or timespan reader read `text`, which has no day
    /// mark? Digits longer than a time's are seconds since 1970, perhaps with
    /// a fraction.
    fn reads_unmarked(self, text: &str) -> bool {
        if self == Reader::Datetime {
            let is_number = all_digits(&text.replacen('.', "", 1));
            return date(text).is_some() || (text.len() >= 9 && is_number);
        }
        let is_date = text.len() == 10 && timespan_date(text).is_some();
        let (whole, fraction) = text.split_once('.').unwrap_or((text, ""));
        let since_1970 = number(whole).filter(|_| whole.len() > 8 && self.ends(fraction));
        is_date
            || self.time(text).is_some()
            || since_1970.is_some_and(|s| self.holds(s - EPOCH_2000))
    }

    /// The seconds this reader reads from a time of day, a clock or digits,
    /// if its type holds them.
    fn time(self, text: &str) -> Option<i64> {
        if text.contains(':') {
            self.clock(text, false)
        } else {
            self.digits(text, false)
        }
    }

    /// The seconds of a clock, alone or `after_day`.
    fn clock(self, text: &str, after_day: bool) -> Option<i64> {
        // A time reads nine chars as the digits `hhmmssmmm`.
        if self == Reader::Time && text.len() == 9 && !text.contains('.') && !text.ends_with(':') {
            return None;
        }
        let (hour, rest) = text.split_once(':')?;
        let h = number(hour).filter(|_| self != Reader::Timespan || hour.len() <= 2)?;
        if rest.is_empty() {
            let read = self == Reader::Minute || hour.len() <= 4;
            return self.seconds(h, 0, 0).filter(|_| hour.len() > 1 && read);
        }
        let (m, rest) = two_digits(rest)?;
        if self == Reader::Minute {
            return self.seconds(h, m, 0);
        }
        // Any char separates the seconds, but a `.` starts a fraction where
        // the type has one.
        let has_fraction = self != Reader::Second;
        let separator = |c: char| !c.is_ascii_digit() && (c != '.' || !has_fraction);
        if let Some(rest) = rest.strip_prefix(separator) {
            let (s, rest) = two_digits(rest)?;
            // A time takes a `:` as the point too, after a two-digit hour.
            let colon = self == Reader::Time && hour.len() <= 2;
            let ends = match rest.strip_prefix(|c| c == '.' || (c == ':' && colon)) {
                Some(fraction) => self.ends(fraction),
                None => rest.is_empty() || self != Reader::Timespan || after_day,
            };
            return self.seconds(h, m, s).filter(|_| ends);
        }
        let ends = match rest.strip_prefix('.') {
            Some(fraction) => self.ends(fraction),
            None => rest.is_empty(),
        };
        let seconds = if hour.len() > 2 {
            self.seconds(h / 100, h % 100, m)
        } else {
            self.seconds(h, m, 0)
        };
        seconds.filter(|_| ends)
    }

    /// The seconds of digits, read by count, alone or `after_day`.
    fn digits(self, text: &str, after_day: bool) -> Option<i64> {
        let (whole, fraction) = text.split_at(text.find('.').unwrap_or(text.len()));
        let whole = match (self, whole.len()) {
            (Reader::Minute | Reader::Second, 1..) if fraction.is_empty() => whole,
            (Reader::Minute | Reader::Second, _) => return None,
            (Reader::Time, 9) | (_, 15) if all_digits(text) => &whole[..6],
            (Reader::Timespan, 9..) if after_day => whole,
            (_, 9..) => return None,
            _ => whole,
        };
        let n = match whole {
            "" if !fraction.is_empty() => 0,
            _ => number(whole)?,
        };
        let (h, m, s) = match whole.len() {
            ..=2 => (n, 0, 0),
            6.. if self != Reader::Minute => (n / 10_000, n / 100 % 100, n % 100),
            _ => (n / 100, n % 100, 0),
        };
        self.seconds(h, m, s)
            .filter(|_| self.ends(fraction.get(1..).unwrap_or_default()))
    }

    /// Does `fraction`, the text after a time's `.`, end it: digits, then,
    /// past the reader's precision, any text?
    fn ends(self, fraction: &str) -> bool {
        let precision = match self {
            Reader::Minute | Reader::Second => 0,
            Reader::Time => 3,
            _ => 9,
        };
        let digits = fraction.bytes().take_while(u8::is_ascii_digit).count();
        digits == fraction.len() || digits >= precision
    }

    /// `h:m:s` in seconds, if the fields are in range and the type holds it.
    fn seconds(self, h: i64, m: i64, s: i64) -> Option<i64> {
        let hours = h.checked_mul(3600)?;
        (m < 60 && s < 60)
            .then_some(hours.checked_add(m * 60 + s)?)
            .filter(|&seconds| self.holds(seconds))
    }

    /// Does this reader's type hold `seconds`? A minute, second or time is a
    /// 32-bit int, a timespan a long of nanoseconds.
    fn holds(self, seconds: i64) -> bool {
        let max = match self {
            Reader::Minute => i64::from(i32::MAX) * 60,
            Reader::Second => i32::MAX.into(),
            Reader::Time => i64::from(i32::MAX) / 1000,
            _ => i64::MAX / 1_000_000_000,
        };
        seconds.abs() <= max
    }
}

/// 2000.01.01 in seconds since 1970.
const EPOCH_2000: i64 = 946_684_800;

/// The day of a date, in days since 2000.01.01.
fn date(text: &str) -> Option<i64> {
    let (year, month, day) = if text.contains('.') {
        let (year, rest) = text.split_once('.')?;
        let (month, day) = rest.split_once('.')?;
        if year.len() != 4 || month.len() > 2 {
            return None;
        }
        (number(year)?, number(month)?, number(day)?)
    } else {
        let digits = number(text)?;
        let (year, month_day) = (digits / 10_000, digits % 10_000);
        let year = match text.len() {
            8 => year,
            6 => century(year),
            _ => return None,
        };
        (year, month_day / 100, month_day % 100)
    };
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days_in_month = match month {
        2 if leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    if year == 0 || !(1..=12).contains(&month) || !(1..=days_in_month).contains(&day) {
        return None;
    }
    // Days from 0000.03.01, a year counted from March so its leap day is
    // last (the civil-from-days algorithm), less those to 2000.01.01.
    let y = if month <= 2 { year - 1 } else { year };
    let m = (month + 9) % 12;
    let days = 365 * y + y / 4 - y / 100 + y / 400 + (153 * m + 2) / 5 + day - 1;
    Some(days - 730_425)
}

/// The day of a timestamp's date, of the years 1709 to 2290.
fn timespan_date(text: &str) -> Option<i64> {
    date(text).filter(|days| (-106_285..=106_285).contains(days))
}

fn is_month(text: &str) -> bool {
    let (year, month) = match text.len() {
        4 => (number(text).map(|yymm| century(yymm / 100)), text.get(2..)),
        n => (text.get(..4).and_then(number), text.get(4.max(n) - 2..)),
    };
    let month = month.filter(|_| text.len() > 3).and_then(number);
    year.is_some_and(|y| y > 0) && month.is_some_and(|m| (1..=12).contains(&m))
}

/// A two-digit year: below 50 in the 2000s, else in the 1900s.
fn century(yy: i64) -> i64 {
    yy + if yy < 50 { 2000 } else { 1900 }
}

/// The number `text` writes in digits alone, if a long holds it.
fn number(text: &str) -> Option<i64> {
    all_digits(text).then(|| text.parse().ok())?
}

fn all_digits(text: &str) -> bool {
    text.bytes().all(|b| b.is_ascii_digit())
}

/// Two digits at the start of `text`, and the rest.
fn two_digits(text: &str) -> Option<(i64, &str)> {
    let (digits, rest) = text.split_at_checked(2)?;
    Some((number(digits)?, rest))
}

#[cfg(test)]
mod tests {
    use super::Reader::{self, Date, Datetime, Minute, Month, Second, Time, Timespan};

    /// Text, and the readers that read it, from q's casts: a case for each
    /// rule, so it is tested without q (`temporal_oracle` covers more).
    #[rustfmt::skip]
    const READS: &[(&str, &[Reader])] = &[
        ("2020.01.01", &[Month, Date, Datetime, Timespan]),
        ("2020.1.1", &[Date, Datetime]),
        ("-2000.02.29", &[Date, Datetime, Timespan]),
        ("1900.02.29", &[]),
        ("2020.13.05", &[Month]),
        ("2020.01.01a", &[]),
        ("20200101", &[Month, Date, Datetime, Timespan, Minute, Second]),
        ("2001", &[Month, Timespan, Minute, Second, Time]),
        ("2020.13", &[Timespan, Time]),
        ("1", &[Timespan, Minute, Second, Time]),
        ("1260", &[]),
        ("1.5", &[Timespan, Time]),
        ("", &[]),
        (".", &[Timespan, Time]),
        ("093000123", &[Datetime, Timespan, Minute, Second, Time]),
        ("1577836800", &[Datetime, Timespan, Minute]),
        ("1577836800.5", &[Datetime, Timespan]),
        ("12:", &[Timespan, Minute, Second, Time]),
        ("1:", &[]),
        ("1:30", &[Timespan, Minute, Second, Time]),
        ("12:60", &[]),
        ("12:30:", &[Minute]),
        ("12:30:45", &[Timespan, Minute, Second, Time]),
        ("12:30:45a", &[Minute, Second]),
        ("12:30:45ab", &[Minute, Second, Time]),
        ("12:30:45:5", &[Minute, Second, Time]),
        ("12:30.5", &[Timespan, Minute, Time]),
        ("12:30:45.12a", &[Minute, Second]),
        ("12:30:45.123a", &[Minute, Second, Time]),
        ("12:30:45.123456789a", &[Timespan, Minute, Second, Time]),
        ("100:30:45", &[Minute, Second]),
        ("100:30:45.5", &[Minute, Second, Time]),
        ("123:45", &[Minute, Second, Time]),
        ("999:45", &[Minute]),
        ("35791394:00", &[Minute]),
        ("99999999999999999999:00", &[]),
        ("1D", &[Timespan]),
        ("1D12", &[Timespan]),
        ("0D093000123", &[Timespan]),
        ("0D5965231407", &[Timespan]),
        ("0D5965231408", &[]),
        ("1D12:30:45a", &[Timespan]),
        ("1D1:30", &[]),
        ("106751D", &[Timespan]),
        ("106752D", &[]),
        ("2020.01.01D12", &[Month, Timespan]),
        ("2020.01.01D12:30", &[Datetime, Timespan]),
        ("2020.01.01T12:30", &[Datetime, Timespan]),
        ("2020.01.01T", &[Datetime]),
        ("2020.01.01T1230", &[Datetime]),
        ("2291.01.01D", &[]),
        ("0001.01.01T", &[Datetime]),
    ];

    #[test]
    fn reads() {
        let all = [Month, Date, Datetime, Timespan, Minute, Second, Time];
        for &(text, want) in READS {
            let got: Vec<_> = all.into_iter().filter(|r| r.reads(text)).collect();
            assert_eq!(got, want, "{text:?}");
        }
    }
}
