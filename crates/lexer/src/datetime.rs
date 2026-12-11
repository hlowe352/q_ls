//! q 4.1's datetime reader, `"Z"$`: how it reads the text of a datetime, as
//! it reads a word with the type letter `z` (`2020.01.01z`) or whose first
//! `D` or `T` is a `T` (`2020.01.01T12:30`, `2020.01.T`).
//!
//! The rules, checked against q's casts over some ten thousand strings of
//! digits, `.`s, `:`s and letters:
//!
//! - A leading `-` negates the value.
//! - Text with a `T`, no `:` before it and none after it but at its index
//!   2, is a date, the `T`, and a time, perhaps empty (`2020.01.01T`,
//!   `2020.01.01T1230`, `2020.01.01T12:30`). Other text with a `:` is a
//!   date, any one char, and a time whose hour is the two chars before the
//!   first `:` (`2020.01.01D12:30`, `2020.1.1012:30`, and `2020.01.01T1:30`,
//!   a date of `2020.01.0`).
//! - The date is read by the date reader ([`crate::date`]), but an empty
//!   day after its month and `.` reads as the int null, as a day before a
//!   tail does (`2020.01.T`). The time is read by the time reader (`"T"$`;
//!   [`clock::Reader::Time`]: `T25` is a day and an hour), and counts only
//!   after a date that ends in a digit: after any other, the date is the
//!   whole value, the time ignored, read or not (`2020.01.01aT12a`), but
//!   `2020.01.01a5T12` is the date and 12 hours. The value is the date and
//!   the time, or rejected where either is (`2020.01.01T12:60`,
//!   `2020.02.30T`).
//! - Other text is a date, as the date reader reads it (`2020.01.01`,
//!   `20200101`, `2020.01.01a`), but digits with perhaps a `.` and a
//!   fraction, nine chars or more, are seconds since 1970 (`123456789` is
//!   1973.11.29T21:33:09).
//!
//! On other text q's reader takes fields in ways not modelled here (a `T`
//! after a `:`, or a second `T`), so the reading is [`Reading::Unknown`]: q
//! rejects most of it.

use crate::clock;
use crate::date;
use crate::reading::{EPOCH_2000, Reading, all_digits};

/// Milliseconds in a day.
const DAY: i64 = 86_400_000;

/// What q's datetime reader makes of `text`, a word's (no blanks, which a
/// cast trims): milliseconds since 2000.01.01, truncated (q's datetime is a
/// float of days).
#[must_use]
pub fn read(text: &str) -> Reading {
    Reading::signed(text, |text| {
        let split = text.split_once('T').filter(|(date, time)| {
            !date.contains(':') && time.find(':').is_none_or(|colon| colon == 2)
        });
        if let Some((date, time)) = split {
            // A second `T` q reads in ways not modelled.
            return if time.contains('T') {
                Reading::Unknown
            } else {
                datetime(date, time)
            };
        }
        if let Some(colon) = text.find(':') {
            // A `T` after the first `:` q reads in ways not modelled.
            return match colon.checked_sub(3) {
                Some(date) if !text[colon..].contains('T') => {
                    datetime(&text[..date], &text[colon - 2..])
                }
                _ => Reading::Unknown,
            };
        }
        let (whole, fraction) = text.split_once('.').unwrap_or((text, ""));
        if text.len() >= 9 && all_digits(whole) && all_digits(fraction) {
            return since_1970(text);
        }
        date::Reader::Date.read(text).map(|days| days * DAY)
    })
}

/// A date and the time after it, which counts only after a digit: a date
/// that ends in another char is the whole value (`2020.01.01aT12`).
fn datetime(date: &str, time: &str) -> Reading {
    let days = date::before_time(date).map(|days| days * DAY);
    if !date.ends_with(|c: char| c.is_ascii_digit()) || time.is_empty() {
        return days;
    }
    // The time reader reads a sign, but q rejects a datetime's.
    if time.starts_with('-') {
        return Reading::Rejected;
    }
    match (days, clock::Reader::Time.read(time)) {
        (Reading::Value(days), Reading::Value(ms)) => Reading::Value(days + ms),
        (Reading::Value(_), reading) | (reading, _) => reading,
    }
}

/// Digits with perhaps a `.` and a fraction: seconds since 1970, read as a
/// float, of any size; past a long of milliseconds, a value no reading
/// holds.
fn since_1970(text: &str) -> Reading {
    let seconds: f64 = text.parse().expect("digits with perhaps a fraction");
    let ms = (seconds * 1000.0).floor();
    if ms >= 9e18 {
        return Reading::Unknown;
    }
    // Truncated to milliseconds, as a reading is.
    #[allow(clippy::cast_possible_truncation)]
    Reading::Value(ms as i64 - EPOCH_2000 * 1000)
}

#[cfg(test)]
mod tests {
    use super::{Reading, read};

    /// `(text, q's value in milliseconds, or None where q rejects it)`,
    /// from q 4.1's cast `"Z"$`.
    #[rustfmt::skip]
    const READINGS: &[(&str, Option<i64>)] = &[
        ("2020.01.01", Some(631_152_000_000)),
        ("20200101", Some(631_152_000_000)),
        ("2020.01.01T", Some(631_152_000_000)),
        ("2020.01.01T12", Some(631_195_200_000)),
        ("2020.01.01T1230", Some(631_197_000_000)),        // digits by count
        ("2020.01.01T.5", Some(631_152_000_500)),
        ("2020.01.01T25", Some(631_242_000_000)),          // into the next day
        ("2020.01.01T12:30", Some(631_197_000_000)),
        ("2020.01.01T12:30:45.1234", Some(631_197_045_123)), // milliseconds
        ("2020.01.01D12:30", Some(631_197_000_000)),       // any char before the hour
        ("2020.1.1012:30", Some(631_197_000_000)),
        ("2020.01.01.12:30", Some(631_197_000_000)),
        ("-2020.01.01T12", Some(-631_195_200_000)),
        ("2020.01.01T12:60", None),                        // a time q rejects
        ("2020.01.01T-5", None),                           // ...a signed one too
        ("2020.02.30T", None),                             // ...or a date
        ("2020.13.01T12:30", None),
        ("2020.01.T", Some(-185_541_956_121_600_000)),     // an empty day: the int null
        ("2020.01.T12a", Some(-185_541_956_121_600_000)),  // ...the time ignored
        ("2020.01.01aT12", Some(-185_541_956_121_600_000)), // ...after any non-digit
        ("2020.01.01a5T12", Some(-185_541_956_078_400_000)), // ...but not a digit
        ("2020.01.01a5T12:60", None),
        ("2020.01.01..12:30", Some(-185_541_956_121_600_000)), // its day `01.`
        ("2020.01.01T::", Some(-185_541_956_121_600_000)), // the date `2020.01.`
        ("2020.01.01T12a::", Some(-185_541_956_121_600_000)), // ...`2020.01.01T`
        ("2020.01.01T1:30", None),                         // ...`2020.01.0`
        ("2020.01.01a", Some(-185_541_956_121_600_000)),
        ("123456789", Some(-823_228_011_000)),             // seconds since 1970
        ("20200101.", Some(-926_484_699_000)),
        (".123456789", Some(-946_684_799_877)),
        ("12", None),
    ];

    #[test]
    fn readings() {
        for &(text, want) in READINGS {
            let want = want.map_or(Reading::Rejected, Reading::Value);
            assert_eq!(read(text), want, "{text:?}");
        }
    }

    /// Text outside the modelled datetimes: no reading claimed.
    #[test]
    fn unknown() {
        for text in [
            "2020.1.12:30", // a date without its day: q rejects it
            "12:30",
            "2020.02.03T14:35:43T", // a second `T`: q rejects it
            "2020.02.03a14:35T",    // a `T` after a `:`: q reads 2020.02.03a's
            "1.5T.",                // q reads a day of 2^31 - 1
            "1.5",                  // q rejects it
            "2020.01.01T12a",       // ...and this
            "99999999999999999999", // q reads 1157407407396450.5 days
        ] {
            assert_eq!(read(text), Reading::Unknown, "{text:?}");
        }
    }
}
