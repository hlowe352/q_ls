//! What q's readers make of a literal's text (`"D"$`, `"U"$` and their
//! kin; [`crate::clock`], [`crate::date`]), and the arithmetic they share.

/// What a reader makes of a literal's text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reading {
    /// The value in the type's unit: days, months, minutes, seconds,
    /// milliseconds or nanoseconds.
    Value(i64),
    /// q rejects the text: its literal is an error, its cast a null.
    Rejected,
    /// Text the readers don't model (see their module docs). q rejects
    /// nearly all of it.
    Unknown,
}

impl Reading {
    /// Does the reader read the text to a value?
    #[must_use]
    pub fn is_value(self) -> bool {
        matches!(self, Reading::Value(_))
    }

    /// `read`'s reading of `text`, which a leading `-` negates: every
    /// reader reads a sign so.
    pub(crate) fn signed(text: &str, read: impl Fn(&str) -> Reading) -> Reading {
        match text.strip_prefix('-') {
            Some(text) => match read(text) {
                Reading::Value(v) => Reading::Value(-v),
                reading => reading,
            },
            None => read(text),
        }
    }
}

/// `digits`, a few ASCII digits, as a number.
pub(crate) fn number(digits: &str) -> i64 {
    digits.bytes().fold(0, |n, d| n * 10 + i64::from(d - b'0'))
}

pub(crate) fn all_digits(text: &str) -> bool {
    text.bytes().all(|b| b.is_ascii_digit())
}

/// `value` in q's 32-bit arithmetic.
// q computes minutes, seconds, times and dates in 32 bits, wrapping on
// overflow.
#[allow(clippy::cast_possible_truncation)]
pub(crate) fn wrap(value: i64) -> i32 {
    value as i32
}
