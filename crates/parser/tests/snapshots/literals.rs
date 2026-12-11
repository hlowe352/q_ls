//! Literals and vectors: which words are literals, which take a sign, and
//! which literals join a vector.

use q_parser::parse;

/// Each input of the error tables has one error, spanning its listed text;
/// each invalid literal is one error spanning it whole.
#[test]
fn error_spans() {
    crate::one_error_each(SIGNED_WORDS);
    crate::one_error_each(BAD_VECTORS);
    for src in INVALID_LITERALS {
        let p = parse(src);
        let spans: Vec<_> = p
            .errors
            .iter()
            .map(|e| &src[e.offset..e.offset + e.len])
            .collect();
        assert_eq!(spans, [*src], "{src:?}: {:?}", p.errors);
    }
    crate::clean(CLEAN);
}

/// Vectors q joins that look like `BAD_VECTORS`.
const CLEAN: &[&str] = &[
    "1 2j",
    "0n 1",
    "0W 1",
    "1 0Ni",
    "1 2 3 0D",
    "12:00 12:00:00",
    "1.5 2",
    "11:40:53Dv 0Nv",
    "11:40:53Dv 12:00 0N",
    "11:40:53Dv 0N 11:40:53Dv",
    "12:30:45bv 0N",
    "11:40:53pu 0N",
    "11:40:53 12:30:45bv 0N",
    // The date and month readers read a lettered word, and every item of a
    // date or month vector, letter and all (#344, #160).
    "2020.1.01d",
    "2020.01.001d",
    "2020.01.01dd",
    "20200101d",
    "-2020.1.01d",
    "2020.13.01m",
    "2020.13.01 2020.01m",
    "2020.1.01 2020.01.01",
    "2020.01.01a 2020.01.01",
    "2020.01.01d 2020.01.02",
    "20200101 2020.01.01",
    "2020.01 2020.01m",
    // The timespan reader reads a timestamp or timespan: a word with a `D`
    // or the type letter `p` or `n` (#160).
    "2020.1.01D12:30",
    "2020.01.1D12",
    "20200101D12",
    "-2020.01.01D",
    "12D0.",
    "999999D",
    "1D12:30:45D",
    "1D12:30a45",
    "0D12:30:45:5",
    "2020.01.01D12.123456789a",
    "1D2p",
    "2020.01.01D12n",
    "123456789n",
    // ...and a two-digit hour's seconds with no minutes after a day (#394).
    "12D12:305",
    "1D12:a05.5",
    // A type letter before a last `.` or `:` is the seconds' tail.
    "1D12:30:45h.",
    "2020.01.01D12:30:45p:",
    // ...where a `T` before a clock is a day mark (#396).
    "12T12:30n",
    "2020.01.01T12:30p",
    "1T12:30:45ann",
    "12T12:30 1D",
    "2020.01.01T12:30:45a 1D",
    // The datetime reader reads a datetime: a word whose first `D` or `T` is
    // a `T`, or with the type letter `z` (#160).
    "2020.01.T",
    "2020.01.01aT12",
    "2020.01.01T25",
    "2020.01.01T12.123a",
    "2020.01.01T::",
    "20200101T12",
    "2020.01.01D12:30z",
    "2020.01.01T12:30:45h.",
    "123456789z",
    "2020.01.01T12:30 2020.01.T 2020.01.01T25",
];

/// A word that starts like a number but is no literal that takes a sign
/// (a boolean, a byte, a file verb, a bad word) takes the `-` where it
/// would be a sign, after a noun too (`x -1b`, `x -0:`, `x -1a`): q reads
/// the two as one word and rejects it. `INVALID_LITERALS` has some alone,
/// and `SHAPES` and `q_oracle.q` a `-` that subtracts.
#[rustfmt::skip]
pub(crate) const SIGNED_WORDS: &[(&str, &str)] = &[
    ("x -1b", "-1b"), ("1 -11b", "-11b"), ("b -0x01", "-0x01"), ("1 -0x0102", "-0x0102"),
    ("x*-1b", "-1b"), ("f[-0x01]", "-0x01"), ("(-1b)", "-1b"), ("x -01b", "-01b"),
    ("1 -0x", "-0x"), ("(x) -1b", "-1b"), ("\"ab\" -1b", "-1b"), ("`a -1b", "-1b"),
    ("x -0:", "-0:"), ("x -2:", "-2:"), ("x -0::", "-0::"), ("x -1::", "-1::"),
    ("x -0:/", "-0:"), ("f[-2:]", "-2:"), ("x*-0:", "-0:"), ("x -1: y", "-1:"),
    ("x -1a", "-1a"), ("x -9:", "-9:"), ("x -1.5:", "-1.5:"), ("x -1N", "-1N"),
    ("x -0Wg", "-0Wg"), ("x -.0a", "-.0a"), ("(-1.a)", "-1.a"),
];

/// Vectors q rejects, with the item the error spans.
#[rustfmt::skip]
pub(crate) const BAD_VECTORS: &[(&str, &str)] = &[
    ("1j 2", "1j"), ("2020.01.01T:: 1D", "2020.01.01T::"), ("2020.01.T12:30 0Np", "2020.01.T12:30"),
    ("2020.01.01aT12:30 5p", "2020.01.01aT12:30"), ("1D 2020.01.01T123:45 1D", "2020.01.01T123:45"),
    ("12T1230 1D", "12T1230"), ("0Ni 1", "0Ni"), ("1e 2", "1e"), ("1.5 2f 3", "2f"),
    ("1 -1 -344.11f 5999", "-344.11f"), ("2020.01m 1", "2020.01m"), ("5p 2020.01.02", "5p"),
    ("0Ng 1", "0Ng"), ("-0Wd 1", "-0Wd"), ("-0Wd 0Wd", "-0Wd"), ("1 -0Wd", "1"),
    ("12:v 12:00", "12:v"), ("12:30:45:u 12:00", "12:30:45:u"), ("12:30:45.6t 0N", "12:30:45.6t"),
    ("1 2c 3", "2c"), ("1c 0N", "1c"), ("2c 1", "2c"),
    ("1 2s 3", "2s"), ("1s 0N", "1s"), ("2s 1", "2s"),
    // The last item sets the type; an earlier item that doesn't fit it is the error.
    ("12:00 1", "12:00"), ("0D 1", "0D"), ("2000.01.01 1", "2000.01.01"), ("1 2020.01.02", "1"),
    ("1.5 12:00", "1.5"), ("1 2.5 12:00", "2.5"), ("0D10:23 2020.01.02", "0D10:23"),
    ("12:30u 12:00:00", "12:30u"), ("1e5 0D", "1e5"), ("2020.01.13 2020.01m", "2020.01.13"),
    // A word that is no literal fits only a char or symbol vector (#159).
    ("1a 1", "1a"), ("1 1a", "1a"), ("-.5be 2", "-.5be"), ("1a 0N", "1a"), ("1a 0n", "1a"),
    ("1 1a 0N", "1a"), ("1a 1.5: 1c", "1a"), ("2020.01.01 2020.02.30", "2020.02.30"),
    // A clock that decides, nulls after it, types the vector by its `D` or
    // `T`: a timespan or a datetime (#379).
    ("11:40:53Dv 0N", "11:40:53Dv"), ("11:40:53Tv 0N 0N", "11:40:53Tv"),
    ("12:00 11:40:53Dv 0n", "11:40:53Dv"), ("0N 11:40:53Dt 0N", "11:40:53Dt"),
    ("11:40:53Dvv 0N", "11:40:53Dvv"), ("2020.01.01 11:40:53Tv 0N", "11:40:53Tv"),
    ("12:00 11:40:53TDv 0N", "11:40:53TDv"),
    // ...a date or month vector, every item by its reader (#344).
    ("2020.01.1 2020.01m", "2020.01.1"), ("2020.13.13 2020.01m", "2020.13.13"),
    ("1.5 2020.01m", "1.5"), ("2020.01.01a 0N", "2020.01.01a"),
    // ...but q reads by no reader text after the item that decides.
    ("2020.01.02 2020.01.1", "2020.01.1"), ("2020.01.13 0n 2020.01.01a", "2020.01.01a"),
    ("2020.01.02 2020.01.1 0N", "2020.01.1"),
];

/// Number-like words q rejects as literals: each is one error token.
#[rustfmt::skip]
pub(crate) const INVALID_LITERALS: &[&str] = &[
    "1.22b", "1.22h", "1.22i", "1.22j", "1e22i", "1e2h", "12e12.33", "1.1.2.3.4",
    "3b", "2032.12.511", "12:42:62346.123", "32D12:3", "0Wg", "1E5", "12:60",
    "0D12:30:", "2000.01.01D12:30:", "0D12:30:45.5:", "1.5:", "2000.01.01:", "1b:", "3:",
    "-0N", "-0Ni", "-0Nd", "-0Ng", "-0nh", "-0nj", "-0nf", "-0np", "-0nd", "-0nt",
    "-2020.01.01", "2020.13.01d", "02020.01.01d", "2020.01d", "2020.1m", "5d", "1e5d", "2020.01.01t", "2020.01.01u", "2020.01.01e", "2020.01.13m", "2360t", "12345678n", "99999999t", "9999.n", "1234567p", "2020.02.30", "1900.02.29", "-2021.02.29d", "2021.02.29D12:00",
    "2021.02.29T12:00", "2020.02.30T", "2020.01.01T12:60", "2020.01.01T1:30", "2020.01.01T12D", "2020.01.01T12Dz", "2020.01.01T12.12a", "5z", "12T1230n", "1T12:30Dn", "2020.01.01Tp", "0000.01.01", "1708.01.01n", "2291.01.01n", "1708.12.31p", "2291.01.01D", "0001.01.01D", "2020.01.01D1:30", "1D1:30", "2020.01.1D", "1000000D", "2020.01.01aD", "2020.01.01Dx", "0D12.123456789a:", "1D2T3", "12:60p", "1D12:30:45h", "1D12:30:45h..", "1D12h.", "1D12:060", "1D12:3055", "1e-", "1.5e-", "1e-x", "1xc", "1cd", "1xs", "1sx", "0xs", "0Wcd", "3::", "00::", "11::", "12:30::",
    "-1b", "-0x01", "-11b", "-0x0102", "-0b", "-0x2A3", "-0:", "-1::", "-2:", "-1a", "-9:",
    r#""\a""#, r#""\400""#, r#""a\qb""#, "\"a\u{1}b\"",
];
