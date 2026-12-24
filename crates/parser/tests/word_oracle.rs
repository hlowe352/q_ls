//! q as the oracle for which timestamp-, timespan- and datetime-like words
//! are literals, and which words join in a temporal vector: each word of
//! `DAYS`, a `D` or `T` and `TIMES`, bare or with an ending (`endings`: a
//! type letter last types the word as its type, but not before a last `.` or
//! `:`), and each vector of `ITEMS`, must parse in q-ls iff it does in q.
//! `temporal_oracle` checks the readers; this checks how the lexer and
//! parser type and read whole words.
//!
//! Needs a q binary (see `q_test_support::q_bin`) and is skipped without
//! one.

use q_test_support::{q_bin, qstr, run_q};

const DAYS: &[&str] = &[
    "1",
    "12",
    "-1",
    "2020.01.01",
    "2020.1.1",
    "1709.01.01",
    "2020.01.",
    "20200101",
];

const TIMES: &[&str] = &[
    "",
    "12",
    "1230",
    "12.5",
    "12:30",
    "12:30:45",
    "12:30:45.123456789",
    "12.123456789",
    "1:30",
    "12:30:45a",
];

/// Chars that end a word.
const ENDINGS: &str = "abcdefghijklmnopqrstuvwxyz.:DT";

/// Each char of `ENDINGS`, and each letter followed by a `.`, `:`, digit or
/// itself.
fn endings() -> impl Iterator<Item = String> {
    let single = ENDINGS.chars().map(String::from);
    let pairs = ENDINGS
        .chars()
        .filter(char::is_ascii_lowercase)
        .flat_map(|c| {
            [
                format!("{c}."),
                format!("{c}:"),
                format!("{c}5"),
                format!("{c}{c}"),
            ]
        });
    single.chain(pairs)
}

/// Asserts that each of `sources` parses in q-ls iff it does in q.
fn assert_matches_q(sources: &[String]) {
    let Some(q) = q_bin() else {
        eprintln!("skipping: no q (set Q_BIN)");
        return;
    };
    let list = sources.iter().map(|s| qstr(s)).collect::<Vec<_>>();
    // One char per source: `1` where q parses it.
    let script = format!(
        "-1 {{$[@[{{parse x;1b}};x;0b];\"1\";\"0\"]}} each ({});",
        list.join(";")
    );
    let out = run_q(&q, &script).expect("q runs the script");
    let verdicts = out.trim_end();
    assert_eq!(verdicts.len(), sources.len(), "a verdict per source");
    let wrong: Vec<String> = sources
        .iter()
        .zip(verdicts.chars())
        .filter(|&(source, q)| q_parser::parse(source).errors.is_empty() != (q == '1'))
        .map(|(source, q)| {
            format!(
                "{source}: q {}",
                if q == '1' { "parses" } else { "rejects" }
            )
        })
        .collect();
    let (n, all) = (wrong.len(), sources.len());
    assert!(
        wrong.is_empty(),
        "{n} of {all} differ from q:\n{}",
        wrong.join("\n")
    );
}

#[test]
fn day_words_match_q() {
    let words: Vec<String> = DAYS
        .iter()
        .flat_map(|day| {
            TIMES
                .iter()
                .flat_map(move |time| ["D", "T"].map(|mark| format!("{day}{mark}{time}")))
        })
        .flat_map(|word| {
            std::iter::once(word.clone()).chain(endings().map(move |e| format!("{word}{e}")))
        })
        .collect();
    assert_matches_q(&words);
}

/// Items of a temporal vector: each type's words, digits, nulls and
/// infinities.
#[rustfmt::skip]
const ITEMS: &[&str] = &[
    "1", "12", "1230", "20200101", "123456789", "1577836800", "1.5", "1e5", "0N", "0n", "0W", "0w",
    "2020.01m", "2020.01.01", "2020.01.12", "2300.01.01", "0Nd", "2020.01.01d",
    "2020.01.01D", "2020.01.01D12", "2020.01.01D12:30", "2020.01.01T", "2020.01.01T12", "2020.01.01T12:30",
    "1D", "1D12", "1D12:30", "1D12:30:45.123", "5n", "5p", "5u",
    "12:30", "12:60", "12:30:45", "12:30:45.123", "12:30:45.123456", "12:30:45.123456789",
    "12:30u", "12:30v", "12:30:45u", "12:30:45t", "12:30:45.123t", "12:30:45.123456789n",
    "12:30p", "12:30:45p", "12:60p", "2020.01.01D12:30p",
];

/// Every vector of two items, and of three with a clock or a null last.
#[test]
fn vectors_match_q() {
    let pairs = ITEMS
        .iter()
        .flat_map(|a| ITEMS.iter().map(move |b| format!("{a} {b}")));
    let vectors: Vec<String> = pairs
        .flat_map(|v| {
            let longer = ["12:00", "12:00:00v", "0N"].map(|last| format!("{v} {last}"));
            std::iter::once(v).chain(longer)
        })
        .collect();
    assert_matches_q(&vectors);
}
