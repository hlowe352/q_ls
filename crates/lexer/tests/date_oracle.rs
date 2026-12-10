//! q 4.1 as the oracle for `q_lexer::date`: random date-like text read by
//! each [`Reader`] against q's casts (`"D"$`, `"M"$`), and against the
//! literal q's `parse` makes of the text with the type letter `d` or `m`.
//! Skipped without q.

use q_lexer::date::Reader;
use q_lexer::reading::Reading;
use q_test_support::{Rng, q_bin, qstr, run_q};

/// Date-like text: `yyyy.m.d` with fields of any length and out of range,
/// years 0 and leap years among them, perhaps with a tail; or digits, 6 or
/// 8 of them as often as not; perhaps signed.
fn text(rng: &mut Rng) -> String {
    let mut t = if rng.below(2) == 0 { "-" } else { "" }.to_string();
    if rng.below(4) == 0 {
        let n = [6, 8, 4, 5, 7][rng.below(5)];
        t += &rng.digits(n);
        return t;
    }
    let years = ["2000", "1900", "2020", "0000", "0001", "9999"];
    if rng.below(2) == 0 {
        t += years[rng.below(years.len())];
    } else {
        t += &rng.digits(4);
    }
    let months = ["1", "01", "02", "12", "13", "00", "001", "9"];
    t.push('.');
    if rng.below(2) == 0 {
        t += months[rng.below(months.len())];
    } else {
        let n = rng.below(4);
        t += &rng.digits(n);
    }
    if rng.below(8) > 0 {
        let days = ["1", "01", "28", "29", "30", "31", "32", "00", "001"];
        t.push('.');
        if rng.below(2) == 0 {
            t += days[rng.below(days.len())];
        } else {
            let n = rng.below(4);
            t += &rng.digits(n);
        }
    }
    // A tail: letters the readers take as one (not `e`, which ends a q
    // word before a `.`), a `.`, or digits after them.
    let tails = ["", "", "", "a", "x", ".", "T", "D", "T12", "d", "a1", ".5"];
    t += tails[rng.below(tails.len())];
    t
}

const READERS: [(Reader, &str, &str); 2] = [(Reader::Date, "D", "d"), (Reader::Month, "M", "m")];

#[test]
fn date_readers_match_q() {
    let Some(q) = q_bin() else {
        eprintln!("skipping: no q (set Q_BIN)");
        return;
    };
    let mut rng = Rng(0x2f6b_1d3a_9c5e_7a41);
    let mut texts: Vec<String> = std::iter::repeat_with(|| text(&mut rng))
        .take(20_000)
        .collect();
    texts.sort();
    texts.dedup();
    let list = texts.iter().map(|t| qstr(t)).collect::<Vec<_>>().join(";");
    // Per text and reader: the cast, then the literal with the reader's type
    // letter; each a long, or `err`.
    let script = format!(
        "s:{{$[null x;\"err\";string `long$x]}};\n\
         cast:{{[c;x] s c$x}};\n\
         lit:{{p:@[parse;x;{{`err}}]; $[(`err~p) or not (type p) in -14 -13h;\"err\";s p]}};\n\
         -1 {{\"|\" sv (cast[\"D\";x];lit x,\"d\";cast[\"M\";x];lit x,\"m\")}} each ({list});"
    );
    let out = run_q(&q, &script).expect("q runs the script");
    assert_eq!(
        out.lines().count(),
        texts.len(),
        "q printed a line per text"
    );
    let (mut values, mut rejected) = (0, 0);
    for (text, line) in texts.iter().zip(out.lines()) {
        let fields: Vec<&str> = line.split('|').collect();
        assert_eq!(fields.len(), 4, "{line:?}");
        for ((reader, name, letter), q) in READERS.iter().zip(fields.chunks(2)) {
            let shown = match reader.read(text) {
                Reading::Value(v) => v.to_string(),
                Reading::Rejected => "err".to_string(),
                Reading::Unknown => continue,
            };
            assert_eq!(shown, q[0], "\"{name}\"${text:?}");
            assert_eq!(shown, q[1], "{text}{letter}");
            values += usize::from(shown != "err");
            rejected += usize::from(shown == "err");
        }
    }
    assert!(
        values > 5_000 && rejected > 5_000,
        "{values} values, {rejected} rejected"
    );
}
