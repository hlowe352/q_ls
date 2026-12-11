//! q 4.1's date and month readers: how it reads the text of a date or a
//! month (`"D"$`, `"M"$`), as it reads a word with the type letter `d` or
//! `m` (`2020.1.01d`, `2020.13.05m`) or a date or month vector's other
//! items, letter and all (`2020.01.01a 2020.01.02`, `2020.13.01 2020.01m`).
//!
//! The rules, checked against q's casts over some hundred thousand strings
//! of digits, `.`s and letters:
//!
//! - A leading `-` negates the value.
//! - The date reader reads `yyyy.m.d`: four year digits, a month of one or
//!   two digits, and the day's digits, which name a day of q's calendar
//!   (none in year 0; Gregorian leap years). After them, anything else is
//!   a tail, and with one the reader takes the day as the int null, as it
//!   does a day past an int (`2020.01.2147483648`), so reads any day field,
//!   digits or none (`2020.01.32a`, `2020.01.T`), to the month's first day
//!   less a day and 2^31, wrapping in 32 bits; it
//!   still needs a month and a year past 0. A month of three digits or more
//!   it rejects. It reads 8 digits as `yyyymmdd` and 6 as `yymmdd`, whose
//!   `yy` below 50 is 20yy, else 19yy, and rejects other digits.
//! - The month reader reads a year in the first four chars, past 0, and a
//!   month in the last two, whatever lies between (`2020.13.01` is
//!   2020.01m, `02020.01.01` 0202.01m, `2020.01.1` none); 4 digits it
//!   reads as `yymm`, its `yy` as the date reader's, and rejects other
//!   shorter text.
//!
//! On other text the date reader takes fields in ways not modelled here, so
//! its reading is [`Reading::Unknown`]: q rejects nearly all of it.

use crate::reading::{Reading, all_digits, number, wrap};

/// One of q's date readers: `"D"$` or `"M"$`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reader {
    Month,
    Date,
}

impl Reader {
    /// What this reader makes of `text`, as q's cast does: a date in days
    /// since 2000.01.01, a month in months since 2000.01.
    #[must_use]
    pub fn read(self, text: &str) -> Reading {
        Reading::signed(text, |text| match self {
            Reader::Date => read_date(text, false),
            Reader::Month => month(text),
        })
    }
}

/// What q's datetime reader makes of the date before its time
/// ([`crate::datetime`]): the date reader's reading, but an empty day reads
/// as the int null too (`2020.01.`), and digits other than 6 or 8 are not
/// modelled (q reads `0412T3` as 2004.12 with the int null day). `text` is
/// unsigned.
pub(crate) fn before_time(text: &str) -> Reading {
    read_date(text, true)
}

/// The date reader's reading of unsigned `text`, or if `before_time` the
/// datetime reader's of its date ([`before_time`]).
fn read_date(text: &str, before_time: bool) -> Reading {
    if all_digits(text) {
        return match text.len() {
            8 => day(number(&text[..4]), number(&text[4..6]), number(&text[6..])),
            6 => day(century(&text[..2]), number(&text[2..4]), number(&text[4..])),
            _ if before_time => Reading::Unknown,
            _ => Reading::Rejected,
        };
    }
    let Some((year, rest)) = text.split_at_checked(4).filter(|(y, _)| all_digits(y)) else {
        return Reading::Unknown;
    };
    let Some((month, rest)) = rest.strip_prefix('.').and_then(|r| r.split_once('.')) else {
        return Reading::Unknown;
    };
    if month.is_empty() || !all_digits(month) {
        return Reading::Unknown;
    }
    if month.len() > 2 {
        return Reading::Rejected;
    }
    let (year, month) = (number(year), number(month));
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    let (days, tail) = rest.split_at(digits);
    // q reads the day as an int; one it can't read (empty, or past an int)
    // is the int null, added to the month's day before its first.
    match days.parse::<i32>() {
        Ok(days) if tail.is_empty() => day(year, month, days.into()),
        Err(_) if tail.is_empty() && days.is_empty() && !before_time => Reading::Rejected,
        _ => day(year, month, 1).map(|first| i64::from(wrap(first - 1 + i64::from(i32::MIN)))),
    }
}

/// The month reader's reading of unsigned `text`.
fn month(text: &str) -> Reading {
    let (year, month) = match text.len() {
        4 if all_digits(text) => (century(&text[..2]), &text[2..]),
        ..5 => return Reading::Rejected,
        n => match text.get(..4).filter(|y| all_digits(y)) {
            Some(year) => (number(year), &text[n - 2..]),
            None => return Reading::Rejected,
        },
    };
    if year == 0 || !all_digits(month) || !(1..=12).contains(&number(month)) {
        return Reading::Rejected;
    }
    Reading::Value((year - 2000) * 12 + number(month) - 1)
}

/// The day `year.month.day` in days since 2000.01.01, or rejected where q's
/// calendar lacks it.
fn day(year: i64, month: i64, day: i64) -> Reading {
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days_in_month = match month {
        2 if leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    if year == 0 || !(1..=12).contains(&month) || !(1..=days_in_month).contains(&day) {
        return Reading::Rejected;
    }
    // Days from 0000.03.01, a year counted from March so its leap day is
    // last (the civil-from-days algorithm), less those to 2000.01.01.
    let y = if month <= 2 { year - 1 } else { year };
    let m = (month + 9) % 12;
    let days = 365 * y + y / 4 - y / 100 + y / 400 + (153 * m + 2) / 5 + day - 1;
    Reading::Value(days - 730_425)
}

/// A two-digit year: below 50 in the 2000s, else in the 1900s.
fn century(yy: &str) -> i64 {
    let yy = number(yy);
    yy + if yy < 50 { 2000 } else { 1900 }
}

#[cfg(test)]
mod tests {
    use super::{Reader, Reading};

    /// `(reader, text, q's value, or None where q rejects it)`, from q 4.1's
    /// casts (`"D"$`, `"M"$`) as longs.
    #[rustfmt::skip]
    const READINGS: &[(Reader, &str, Option<i64>)] = &[
        (Reader::Date, "2020.01.01", Some(7305)),
        (Reader::Date, "2020.1.1", Some(7305)),          // one-digit fields
        (Reader::Date, "2020.01.001", Some(7305)),
        (Reader::Date, "-2020.01.01", Some(-7305)),
        (Reader::Date, "2000.02.29", Some(59)),
        (Reader::Date, "1900.02.29", None),
        (Reader::Date, "2020.13.01", None),
        (Reader::Date, "2020.001.01", None),
        (Reader::Date, "2020.01.32", None),
        (Reader::Date, "0000.01.01", None),
        (Reader::Date, "0001.01.01", Some(-730_119)),
        (Reader::Date, "2020.01.", None),
        (Reader::Date, "2020.01.01a", Some(-2_147_476_344)), // a tail
        (Reader::Date, "2020.01.32T", Some(-2_147_476_344)), // ...any day
        (Reader::Date, "2020.01.2147483647", None),
        (Reader::Date, "2020.01.2147483648", Some(-2_147_476_344)), // a day past an int
        (Reader::Date, "2020.01.99999999999999999999", Some(-2_147_476_344)),
        (Reader::Date, "2020.01.0000000000001", Some(7305)),
        (Reader::Date, "2020.01.T", Some(-2_147_476_344)),
        (Reader::Date, "1999.01.01.", Some(2_147_483_282)),  // wrapping
        (Reader::Date, "2000.01.01d", Some(2_147_483_647)),
        (Reader::Date, "2020.13.01a", None),
        (Reader::Date, "0000.01.01a", None),
        (Reader::Date, "20200101", Some(7305)),
        (Reader::Date, "200101", Some(7305)),
        (Reader::Date, "490101", Some(17_898)),
        (Reader::Date, "500101", Some(-18_262)),
        (Reader::Date, "2020010", None),
        (Reader::Date, "1", None),
        (Reader::Month, "2020.01", Some(240)),
        (Reader::Month, "2020.13.01", Some(240)),        // the last two chars
        (Reader::Month, "2020.01.12", Some(251)),
        (Reader::Month, "02020.01.01", Some(-21_576)),
        (Reader::Month, "2020.01.01T12", Some(251)),
        (Reader::Month, "20201", Some(240)),
        (Reader::Month, "-2020.01", Some(-240)),
        (Reader::Month, "4901", Some(588)),              // `yymm`
        (Reader::Month, "5001", Some(-600)),
        (Reader::Month, "2020.01.1", None),
        (Reader::Month, "2020.01.13", None),
        (Reader::Month, "0000.01", None),
        (Reader::Month, "a020.01", None),
        (Reader::Month, "2020", None),
        (Reader::Month, "1", None),
    ];

    #[test]
    fn readings() {
        for &(reader, text, want) in READINGS {
            let want = want.map_or(Reading::Rejected, Reading::Value);
            assert_eq!(reader.read(text), want, "{reader:?} {text:?}");
        }
    }

    /// Text outside the modelled dates: no reading claimed.
    #[test]
    fn unknown() {
        for (reader, text) in [
            (Reader::Date, "05.3."), // q reads 2000.05.03
            (Reader::Date, "2020x01x01"),
            (Reader::Date, "2020..01"),
            (Reader::Date, "12:30"),
        ] {
            assert_eq!(reader.read(text), Reading::Unknown, "{reader:?} {text:?}");
        }
    }
}
