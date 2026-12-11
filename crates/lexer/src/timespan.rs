//! q 4.1's timespan reader, `"N"$`, which is also its timestamp reader,
//! `"P"$`: a timestamp is the timespan since 2000.01.01, and the two read
//! every text alike. It reads a word with the type letter `n` or `p`
//! (`1D12n`, `2020.01.01p`), and a word whose first `D` or `T` is a `D`
//! (`1D12`, `2020.01.01D12:30`).
//!
//! The rules, checked against q's casts over some hundred thousand strings
//! of digits, `.`s, `:`s and letters:
//!
//! - A leading `-` negates the value, which is computed in 64 bits and
//!   wraps (`999999D` is -67520D21:52:48.547758080), its null rejected.
//! - Text with a `D` is a day, the `D`, then a time of day. The day is a
//!   count of days, of up to six digits, or a date ([`crate::date`]), of
//!   eight digits or with a `.`, of the years 1709 to 2290; anything else is
//!   rejected (`1234567D`, `12:30D`). The time of day is nothing (`1D`), or
//!   digits as below, or a clock with a two-digit hour (`1D12:30`), read as
//!   a timespan written as a clock is ([`crate::clock`]) after a day: its
//!   seconds take any tail, and a `D` there is no day mark (`1D12:30:45D`);
//!   any other clock it rejects (`1D1:30`).
//! - A first `T` that no `:` precedes is a day mark as a `D` is, before a
//!   clock (`12T12:30` is `12D12:30`); before none, or with a `D`
//!   anywhere, the text is rejected (`12T1230`, `2020.01.01T`,
//!   `1T12:30D`). One after a `:` is the clock's.
//! - Ten chars with a `.` at index 4 and 7 are a date as above, whole:
//!   `2020.01.01`, and `2020.01.1D` none (but `2020.1.1D` is).
//! - Other text without a `D` is a clock ([`clock::Reader::Timespan`]:
//!   `12:30`) or digits as below; anything else is rejected.
//! - Digits, perhaps with a `.` and a fraction of a second (then any tail
//!   but a `:` after nine fraction digits), are read by count, as the
//!   clock readers read them (`1230` is 12:30, `12.5` twelve hours and half
//!   a second; [`clock::Reader::Time`]): the hours an int, the minutes and
//!   seconds below 60, and the seconds computed in 32 bits, wrapping, their
//!   null rejected. Alone, more than eight digits are seconds since 1970,
//!   read as a long (`123456789` is 1973.11.29D21:33:09), and rejected past
//!   one.
//!
//! On other text q's reader takes fields in ways not modelled here, so the
//! reading is [`Reading::Unknown`]: q rejects nearly all of it.

use crate::clock;
use crate::date;
use crate::reading::{EPOCH_2000, Reading, all_digits, number, wrap};

/// Nanoseconds in a day.
const DAY: i64 = 86_400_000_000_000;

/// What q's timespan and timestamp readers make of `text`: nanoseconds,
/// since 2000.01.01 for a timestamp.
#[must_use]
pub fn read(text: &str) -> Reading {
    Reading::signed(text, |text| {
        if text.len() == 10 && text.get(4..5) == Some(".") && text.get(7..8) == Some(".") {
            return date(text).map(|days| days * DAY);
        }
        // A `T` that no `:` precedes is a day mark too, before a clock
        // (`12T12:30`); before none, or with a `D` anywhere, q rejects it
        // (`12T1230`, `1T12:30D`).
        let t_mark = text
            .find(['D', 'T'])
            .filter(|&i| text.as_bytes()[i] == b'T' && !text[..i].contains(':'));
        if t_mark.is_some_and(|t| !text[t..].contains(':') || text.contains('D')) {
            return Reading::Rejected;
        }
        let mark = t_mark.or_else(|| text.find('D'));
        match mark.map(|i| (&text[..i], &text[i + 1..])) {
            Some((day, time)) => match (days(day), time_of_day(time)) {
                (Reading::Value(days), Reading::Value(time)) => {
                    Reading::Value(days.wrapping_mul(DAY).wrapping_add(time))
                }
                (Reading::Value(_), reading) | (reading, _) => reading,
            },
            None if text.contains(':') => clock::Reader::Timespan.read(text),
            None => match digits(text) {
                Some((whole, fraction)) if whole.len() <= 8 => by_count(whole, fraction),
                Some((whole, Some(fraction))) => since_1970(whole, fraction),
                _ => Reading::Rejected,
            },
        }
    })
    .filter(|v| v != i64::MIN)
}

/// The days of the day before a `D`: up to six digits, or a date of eight
/// digits or with a `.`.
fn days(day: &str) -> Reading {
    match day.len() {
        1..=6 if all_digits(day) => Reading::Value(number(day)),
        _ if all_digits(day) || day.contains('.') => date(day),
        _ => Reading::Rejected,
    }
}

/// A date in the years 1709 to 2290, in days since 2000.01.01.
fn date(text: &str) -> Reading {
    date::Reader::Date
        .read(text)
        .filter(|days| (-106_285..=106_285).contains(&days))
}

/// A time of day after a day's `D`: digits, or a clock.
fn time_of_day(text: &str) -> Reading {
    if text.contains(':') {
        return clock::time_of_day(text);
    }
    match digits(text) {
        Some((whole, fraction)) => by_count(whole, fraction),
        None => Reading::Rejected,
    }
}

/// Digits read by count, and a `fraction` in nanoseconds, if q reads it.
fn by_count(whole: &str, fraction: Option<i64>) -> Reading {
    // More than 14 digits q reads in ways not modelled (`0D123456789012345`
    // is 12:34:56.789012345).
    if whole.len() > 14 {
        return Reading::Unknown;
    }
    let (Some(fraction), (h, m, s)) = (fraction, clock::by_count(whole)) else {
        return Reading::Rejected;
    };
    if h > i32::MAX.into() || m >= 60 || s >= 60 {
        return Reading::Rejected;
    }
    match wrap(h * 3600 + m * 60 + s) {
        i32::MIN => Reading::Rejected,
        seconds => Reading::Value(i64::from(seconds) * 1_000_000_000 + fraction),
    }
}

/// More than eight digits alone, and a fraction: seconds since 1970, read
/// as a long (`123456789` is 1973.11.29D21:33:09), or rejected past one.
fn since_1970(whole: &str, fraction: i64) -> Reading {
    match whole.parse::<i64>() {
        Ok(seconds) => Reading::Value(
            (seconds - EPOCH_2000)
                .wrapping_mul(1_000_000_000)
                .wrapping_add(fraction),
        ),
        Err(_) => Reading::Rejected,
    }
}

/// Digits without a `:`, perhaps with a `.` and a fraction of a second:
/// the whole, and the fraction in nanoseconds, or None where q rejects it
/// (digits, then any tail after nine of them: `12.123456789a`, not
/// `12.5a`).
fn digits(text: &str) -> Option<(&str, Option<i64>)> {
    let (whole, fraction) = text.split_once('.').unwrap_or((text, ""));
    all_digits(whole).then(|| (whole, clock::fraction(fraction, 9)))
}

#[cfg(test)]
mod tests {
    use super::{Reading, read};

    /// `(text, q's value, or None where q rejects it)`, from q 4.1's casts
    /// (`"N"$`, and `"P"$` alike) as longs.
    #[rustfmt::skip]
    const READINGS: &[(&str, Option<i64>)] = &[
        ("1D", Some(86_400_000_000_000)),
        ("0D", Some(0)),
        ("12D0.", Some(1_036_800_000_000_000)),
        ("1D12", Some(129_600_000_000_000)),            // digits by count
        ("0D123", Some(4_980_000_000_000)),              // 01:23
        ("0D1230.5", Some(45_000_500_000_000)),          // ...and a fraction
        ("0D.5", Some(500_000_000)),
        ("0D.", Some(0)),
        ("0D..", None),
        ("0D25", Some(90_000_000_000_000)),              // any hours
        ("0D1260", None),                                // minutes past 59
        ("0D21474836480000", None),                      // hours past an int
        ("0D5965231408", None),                          // seconds wrapping to the null
        ("0D009058425946", Some(-1_033_932_510_000_000_000)), // 32-bit seconds
        ("0D12:30", Some(45_000_000_000_000)),           // a two-digit hour's clock
        ("0D12:30:45.123456789", Some(45_045_123_456_789)),
        ("0D05:57:54:2", Some(21_474_000_000_000)),      // ...then any tail
        ("0D07:10:5146", Some(25_851_000_000_000)),
        ("0D06:42a164.26", Some(24_136_260_000_000)),    // ...and a found fraction
        ("0D12:30:45D", Some(45_045_000_000_000)),        // a `D` is no day mark
        ("0D16:08D20x7", Some(58_100_000_000_000)),
        ("1D12:305", Some(129_605_000_000_000)),          // no minutes: 12:00:05
        ("0D12:a05.5", Some(43_205_500_000_000)),
        ("0D12:060", None),
        ("0D01:152", Some(3_652_000_000_000)),
        ("1D12:D05.5", Some(129_605_500_000_000)),       // ...a `D` no day mark
        ("12T12:30", Some(1_081_800_000_000_000)),       // a `T` before a clock: a day mark
        ("2020.01.01T12:30", Some(631_197_000_000_000_000)),
        ("12T1230", None),                               // ...before none, rejected
        ("2020.01.01T", None),
        ("1T12:30:45D", None),                           // ...and with a `D`
        ("0D1:30", None),                                // other hours
        ("0D123:30", None),
        ("0D:", None),
        ("0Da", None),
        ("999999D", Some(-5_833_806_768_547_758_080)),       // 64-bit wrapping
        ("1000000D", None),                              // seven digits
        ("20200101D12", Some(631_195_200_000_000_000)),  // eight: a date
        ("2020.01.01D12:30", Some(631_197_000_000_000_000)),
        ("2020.1.1D", Some(631_152_000_000_000_000)),
        ("1709.01.01D", Some(-9_183_024_000_000_000_000)),
        ("1708.12.31D", None),                           // past 1709 to 2290
        ("2290.12.31D", Some(9_183_024_000_000_000_000)),
        ("2291.01.01D", None),
        ("2020.01.01aD", None),                          // no date
        ("2020.13.01D", None),
        ("12:30D", None),
        ("-1D12", Some(-129_600_000_000_000)),
        ("12:30", Some(45_000_000_000_000)),            // a clock
        ("1230", Some(45_000_000_000_000)),              // digits
        ("2020.01", Some(73_200_010_000_000)),           // 20:20, .01 seconds
        ("2020.01.01", Some(631_152_000_000_000_000)),   // a date
        ("2020.01.01.", None),
        ("1700.01.01", None),
        ("123456789", Some(-823_228_011_000_000_000)),  // seconds since 1970
        ("123456789.5", Some(-823_228_010_500_000_000)),
        ("9223372036854775807", Some(-946_684_801_000_000_000)), // wrapping
        ("12345678901234567890", None),                  // past a long
        ("-18014399456166784", None),                    // ...or its null, signed
        ("12.123456789a.5", Some(43_200_123_456_789)),   // nine fraction digits, then any tail
        ("12.12345678a", None),
        ("1a", None),                                    // no digits, clock or date
        ("0D12.123456789a:", None),                      // ...but a `:`
        ("2020.1.01", None),                             // alone, `yyyy.mm.dd` only
        ("2020.01.1D", None),                            // ten chars: a date
        ("2020.01.1D1", Some(631_155_600_000_000_000)),
    ];

    #[test]
    fn readings() {
        for &(text, want) in READINGS {
            let want = want.map_or(Reading::Rejected, Reading::Value);
            assert_eq!(read(text), want, "{text:?}");
        }
    }

    /// Text outside the modelled forms: no reading claimed.
    #[test]
    fn unknown() {
        for text in [
            "0D123456789012345", // q reads 12:34:56.789012345
            "0D12:3055",         // a digit after the minutes (#403)
            "06.1.48D",          // a date the date reader doesn't model
        ] {
            assert_eq!(read(text), Reading::Unknown, "{text:?}");
        }
    }
}
