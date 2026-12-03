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
//! The minute reader is modelled for any text with an hour of two or more
//! digits. The others are modelled on canonical clock text: such an hour,
//! then `:`, then perhaps `MM`, `MM:` or `MM:SS` (two digits each), then
//! perhaps a fraction (`.` and digits), then nothing, a `:` or text starting
//! with a letter; the time and timespan readers for a two-digit hour
//! only. On other text, q's readers take fields by position in ways not
//! modelled here, so the reading is [`Reading::Unknown`].
//!
//! The rules, checked against q's casts over a few million strings:
//!
//! - The hour, as read, must fit a 32-bit int. A minute, second or time is
//!   computed in 32 bits and wraps (`2147483647:00` is the minute
//!   `-01:00`); the wrapped value `0N` is a null, rejected
//!   (`596523:14:08`).
//! - The minute reader reads the hour and two minute digits, and ignores
//!   whatever follows them (`12:30:45`, `12:301` and `12:30a` are the
//!   minute `12:30`).
//! - The other readers read `H:` only for an hour of up to four digits,
//!   and reject `H:MM:`. In the second reader's `H:MM` a longer hour holds
//!   its own minutes, and `MM` is then the seconds (`123:45` is `01:23:45`).
//! - After the seconds, the second reader ignores the tail; the time reader
//!   reads a fraction's first 3 digits and the timespan reader its first 9,
//!   padded with zeros (`.5` is half a second). Anything after a fraction
//!   needs all those digits (`12:30:45.678:` is a time, `12:30:45.6:` none),
//!   and the timespan reader rejects a `:` or letters straight after the
//!   seconds. Letters after a time's seconds, or after a whole timespan
//!   fraction, are read by position, not modelled.

/// One of q's clock readers: `"U"$`, `"V"$`, `"T"$` or `"N"$`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reader {
    Minute,
    Second,
    Time,
    Timespan,
}

/// What a reader makes of a clock's text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reading {
    /// The value in the type's unit: minutes, seconds, milliseconds or
    /// nanoseconds.
    Value(i64),
    /// q rejects the text: its literal is an error, its cast a null.
    Rejected,
    /// Text these readers don't model (see the module docs).
    Unknown,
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
            _ => {
                let reader = match word.len() {
                    ..=6 => Reader::Minute,
                    7..=9 => Reader::Second,
                    10..=13 => Reader::Time,
                    _ => Reader::Timespan,
                };
                return Some((reader, word));
            }
        };
        Some((reader, &word[..word.len() - 1]))
    }

    /// What this reader makes of `text`, as q's cast does: a leading `-`
    /// negates the value (`-12:30` is -750 minutes).
    #[must_use]
    pub fn read(self, text: &str) -> Reading {
        match text.strip_prefix('-') {
            Some(text) => match self.read_unsigned(text) {
                Reading::Value(v) => Reading::Value(-v),
                reading => reading,
            },
            None => self.read_unsigned(text),
        }
    }

    fn read_unsigned(self, text: &str) -> Reading {
        let reading = if self == Reader::Minute {
            let Some((hour, rest)) = split_hour(text) else {
                return Reading::Unknown;
            };
            minutes(hour, rest).map_or(Reading::Rejected, Reading::Value)
        } else {
            let Some(clock) = Clock::scan(text) else {
                return Reading::Unknown;
            };
            if matches!(self, Reader::Time | Reader::Timespan) && clock.hour.len() != 2 {
                return Reading::Unknown;
            }
            match (clock.seconds(), self.fraction(&clock.tail)) {
                (None, _) => Reading::Rejected,
                (Some(s), Reading::Value(f)) => Reading::Value(s * self.per_second() + f),
                (Some(_), reading) => reading,
            }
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

    /// This reader's units in a second (a minute reads none).
    fn per_second(self) -> i64 {
        match self {
            Reader::Minute | Reader::Second => 1,
            Reader::Time => 1_000,
            Reader::Timespan => 1_000_000_000,
        }
    }

    /// The fraction a time or timespan reader reads from what follows a
    /// clock's seconds, in its unit; the minute and second readers read
    /// none.
    fn fraction(self, tail: &Tail) -> Reading {
        let digits = match self {
            Reader::Minute | Reader::Second => return Reading::Value(0),
            Reader::Time => 3,
            Reader::Timespan => 9,
        };
        match (tail.fraction, &tail.after) {
            // A timespan takes no `:` or letters straight after its seconds.
            (None, After::Colon | After::Letters) if self == Reader::Timespan => Reading::Rejected,
            // A time reads letters after its seconds by position, not modelled.
            (None, After::Letters) => Reading::Unknown,
            (None, _) => Reading::Value(0),
            // Anything after a fraction needs all its digits (`12:30:45.678:`,
            // not `12:30:45.6:`)...
            (Some(f), After::Colon | After::Letters) if f.len() < digits => Reading::Rejected,
            // ...and a timespan reads letters after a whole one by position.
            (Some(_), After::Letters) if self == Reader::Timespan => Reading::Unknown,
            // Its first digits, padded with zeros: `.5` is 500 milliseconds.
            (Some(f), _) => Reading::Value(
                f.bytes()
                    .chain(std::iter::repeat(b'0'))
                    .take(digits)
                    .fold(0, |n, d| n * 10 + i64::from(d - b'0')),
            ),
        }
    }
}

/// Canonical clock text, split into its fields.
struct Clock<'a> {
    /// Two or more digits.
    hour: &'a str,
    form: Form,
    /// What follows the seconds.
    tail: Tail<'a>,
}

/// Which fields a clock has.
enum Form {
    /// `H:`.
    Hour,
    /// `H:MM`.
    HourMinute(i64),
    /// `H:MM:`, cut short before its seconds.
    HourMinuteColon,
    /// `H:MM:SS`.
    Full(i64, i64),
}

/// What follows a clock's seconds: perhaps a fraction, then the end.
struct Tail<'a> {
    /// A `.`'s digits (perhaps none).
    fraction: Option<&'a str>,
    after: After,
}

impl Tail<'_> {
    /// No fraction, and nothing after: a clock without seconds has no tail.
    const END: Tail<'static> = Tail {
        fraction: None,
        after: After::None,
    };
}

/// How a clock ends: with nothing, a `:`, or text starting with a letter.
enum After {
    None,
    Colon,
    Letters,
}

impl<'a> Clock<'a> {
    /// `text` split into its fields, if it is canonical clock text.
    fn scan(text: &'a str) -> Option<Self> {
        let (hour, rest) = split_hour(text)?;
        let clock = |form, tail| Some(Clock { hour, form, tail });
        if rest.is_empty() {
            return clock(Form::Hour, Tail::END);
        }
        let (minute, rest) = two_digits(rest)?;
        let Some(rest) = rest.strip_prefix(':') else {
            return if rest.is_empty() {
                clock(Form::HourMinute(minute), Tail::END)
            } else {
                None
            };
        };
        if rest.is_empty() {
            return clock(Form::HourMinuteColon, Tail::END);
        }
        let (second, rest) = two_digits(rest)?;
        let (fraction, rest) = match rest.strip_prefix('.') {
            Some(f) => {
                let (digits, rest) = f.split_at(f.bytes().take_while(u8::is_ascii_digit).count());
                (Some(digits), rest)
            }
            None => (None, rest),
        };
        let after = match rest {
            "" => After::None,
            ":" => After::Colon,
            _ if letter_first(rest) => After::Letters,
            _ => return None,
        };
        clock(Form::Full(minute, second), Tail { fraction, after })
    }

    /// The hour as read, if it fits a 32-bit int.
    fn hours(digits: &str) -> Option<i64> {
        digits.parse::<i64>().ok().filter(|&h| h <= i32::MAX.into())
    }

    /// The other readers' whole seconds.
    fn seconds(&self) -> Option<i64> {
        let (hours, minute, second) = match self.form {
            // At most four digits, which fit.
            Form::Hour if self.hour.len() <= 4 => (Self::hours(self.hour)?, 0, 0),
            Form::Hour | Form::HourMinuteColon => return None,
            Form::HourMinute(m) if self.hour.len() == 2 => (Self::hours(self.hour)?, m, 0),
            // A longer hour holds its own minutes: `123:45` is 01:23:45.
            Form::HourMinute(s) => {
                let (h, m) = self.hour.split_at(self.hour.len() - 2);
                (Self::hours(h)?, m.parse().ok()?, s)
            }
            Form::Full(m, s) => (Self::hours(self.hour)?, m, s),
        };
        (minute < 60 && second < 60).then_some(hours * 3600 + minute * 60 + second)
    }
}

/// A clock's hour, two or more digits before its first `:`, and the rest.
fn split_hour(text: &str) -> Option<(&str, &str)> {
    let (hour, rest) = text.split_once(':')?;
    (hour.len() >= 2 && all_digits(hour)).then_some((hour, rest))
}

/// The minute reader's value for `hour:rest`: the hour, then nothing or
/// two minute digits, ignoring whatever follows them.
fn minutes(hour: &str, rest: &str) -> Option<i64> {
    let hours = Clock::hours(hour)?;
    if rest.is_empty() {
        return Some(hours * 60);
    }
    let (minute, _) = two_digits(rest)?;
    (minute < 60).then_some(hours * 60 + minute)
}

/// Two digits at the start of `text`, and the rest.
fn two_digits(text: &str) -> Option<(i64, &str)> {
    let digits = text.get(..2).filter(|d| all_digits(d))?;
    Some((digits.parse().ok()?, &text[2..]))
}

/// Does `text` start with a letter?
fn letter_first(text: &str) -> bool {
    text.starts_with(|c: char| c.is_ascii_alphabetic())
}

fn all_digits(text: &str) -> bool {
    text.bytes().all(|b| b.is_ascii_digit())
}

/// `value` in q's 32-bit arithmetic.
// q computes minutes, seconds and times in 32 bits, wrapping on overflow.
#[allow(clippy::cast_possible_truncation)]
fn wrap(value: i64) -> i32 {
    value as i32
}

#[cfg(test)]
mod tests {
    use super::{Reader, Reading};

    /// `(reader, text, q's value, or None where q rejects it)`, from q 4.1's
    /// casts (`"U"$`, `"V"$`, `"T"$`, `"N"$`) as longs.
    #[rustfmt::skip]
    const READINGS: &[(Reader, &str, Option<i64>)] = &[
        (Reader::Minute, "12:", Some(720)),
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
        (Reader::Second, "596523:14:07", Some(2_147_483_647)),
        (Reader::Second, "596523:14:08", None),
        (Reader::Time, "12:", Some(43_200_000)),
        (Reader::Time, "12:30", Some(45_000_000)),
        (Reader::Time, "12:30:", None),
        (Reader::Time, "12:30:45", Some(45_045_000)),
        (Reader::Time, "12:30:45.", Some(45_045_000)),
        (Reader::Time, "12:30:45.5", Some(45_045_500)),   // padded
        (Reader::Time, "12:30:45.6789", Some(45_045_678)),
        (Reader::Time, "12:30:45:", Some(45_045_000)),
        (Reader::Time, "99:59:59.999", Some(359_999_999)),
        (Reader::Time, "12:30:45.678:", Some(45_045_678)), // a whole fraction, then more
        (Reader::Time, "12:30:45.6789u", Some(45_045_678)),
        (Reader::Time, "12:30:45.5:", None),             // ...not part of one
        (Reader::Time, "12:30:45.5u", None),
        (Reader::Timespan, "12:30:45", Some(45_045_000_000_000)),
        (Reader::Timespan, "12:30:45.5", Some(45_045_500_000_000)),
        (Reader::Timespan, "12:30:45.123456789", Some(45_045_123_456_789)),
        (Reader::Timespan, "12:30:45.1234567891", Some(45_045_123_456_789)),
        (Reader::Timespan, "12:30:45:", None),
        (Reader::Timespan, "12:30:45u:", None),           // nor letters
        (Reader::Timespan, "12:30:45.123456789:", Some(45_045_123_456_789)),
        (Reader::Timespan, "12:30:45.12345678:", None),
        (Reader::Timespan, "12:30:", None),
        (Reader::Timespan, "99:30", Some(358_200_000_000_000)),
        (Reader::Minute, "-12:30", Some(-750)),            // a sign negates
        (Reader::Minute, "-2147483647:00", Some(60)),
        (Reader::Minute, "-35791394:08", None),
        (Reader::Second, "-12:30:45:", Some(-45_045)),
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
            (Reader::Minute, "1:30"),   // a one-digit hour
            (Reader::Second, "12:345"), // q reads 12:00:45
            (Reader::Second, "12:34.56"),
            (Reader::Time, "123:30:45"),               // a longer hour
            (Reader::Time, "12:30:45ab"),              // letters after a time's seconds
            (Reader::Timespan, "12:30:45.123456789x"), // ...or a whole fraction
            (Reader::Second, "12:30:45::"),            // other text after the seconds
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
