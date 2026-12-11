//! q 4.1 as the oracle for which timestamp-, timespan- and datetime-like
//! words are literals: each word of `DAYS`, a `D` or `T` and `TIMES`, bare
//! or with an ending (`endings`: a type letter last types the word as its
//! type, but not before a last `.` or `:`), must parse in q-ls iff it does
//! in q. The readers' own oracles check values;
//! this checks how the lexer and parser type and read whole words.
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

/// What a known difference is, and whether it covers a word.
type Known = (&'static str, fn(&str) -> bool);

/// Words that differ from q awaiting a fix, by issue. Each must cover a
/// difference, so the list only shrinks.
const KNOWN: &[Known] = &[("#397: a datetime word with a second `T`", |w| {
    w.matches('T').count() > 1
})];

#[test]
fn day_words_match_q() {
    let Some(q) = q_bin() else {
        eprintln!("skipping: no q (set Q_BIN)");
        return;
    };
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
    let list = words.iter().map(|w| qstr(w)).collect::<Vec<_>>().join(";");
    // One char per word: `1` where q parses it.
    let script = format!("-1 {{$[@[{{parse x;1b}};x;0b];\"1\";\"0\"]}} each ({list});");
    let out = run_q(&q, &script).expect("q runs the script");
    let verdicts = out.trim_end();
    assert_eq!(verdicts.len(), words.len(), "q gave a verdict per word");
    let mut matched = vec![false; KNOWN.len()];
    let wrong: Vec<String> = words
        .iter()
        .zip(verdicts.chars())
        .filter(|&(word, q)| q_parser::parse(word).errors.is_empty() != (q == '1'))
        .filter(|&(word, _)| {
            let known = KNOWN.iter().position(|(_, covers)| covers(word));
            known.inspect(|&i| matched[i] = true).is_none()
        })
        .map(|(word, q)| format!("{word}: q {}", if q == '1' { "parses" } else { "rejects" }))
        .collect();
    let stale: Vec<&str> = KNOWN
        .iter()
        .zip(&matched)
        .filter(|&(_, &m)| !m)
        .map(|((what, _), _)| *what)
        .collect();
    assert!(stale.is_empty(), "known differences now match q: {stale:?}");
    assert!(
        wrong.is_empty(),
        "{} of {} words differ from q:\n{}",
        wrong.len(),
        words.len(),
        wrong.join("\n")
    );
}
