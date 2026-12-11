//! q 4.1 as the oracle for `q_lexer::datetime`: random datetime-like text
//! read against q's cast (`"Z"$`), and against the literal q's `parse`
//! makes of the text with the type letter `z`, and of a text whose first
//! `D` or `T` is a `T` alone, which q types by it. Skipped without q.

use q_lexer::datetime::read;
use q_lexer::reading::Reading;
use q_test_support::{Rng, q_bin, qstr, run_q};

/// A date: one in range, digits, a date with short or bad fields, or one
/// with an empty day or a tail.
fn date(rng: &mut Rng) -> String {
    match rng.below(4) {
        0 => format!(
            "{:04}.{:02}.{:02}",
            1 + rng.below(9999),
            1 + rng.below(12),
            1 + rng.below(28)
        ),
        1 => {
            let n = 1 + rng.below(9);
            rng.digits(n)
        }
        2 => {
            let (m, d) = (1 + rng.below(3), rng.below(4));
            format!("{}.{}.{}", rng.digits(4), rng.digits(m), rng.digits(d))
        }
        _ => format!(
            "{}{}",
            rng.pick(&[
                "2020.01.01",
                "2020.02.30",
                "2020.13.01",
                "0000.01.01",
                "2020.1.1"
            ]),
            rng.pick(&["", ".", "a", "..", "x1"])
        ),
    }
}

/// A time: digits, perhaps with a fraction; or a clock with an hour of one
/// to three digits, its fields perhaps past 59, then perhaps a tail.
fn time(rng: &mut Rng) -> String {
    let mut t = match rng.below(3) {
        0 => {
            let n = rng.below(10);
            rng.digits(n)
        }
        1 => {
            let (n, f) = (rng.below(9), rng.below(5));
            format!("{}.{}", rng.digits(n), rng.digits(f))
        }
        _ => {
            let field = |rng: &mut Rng| format!("{}{}", rng.below(7), rng.below(10));
            let h = 1 + rng.below(3);
            let mut t = format!("{}:{}", rng.digits(h), field(rng));
            if rng.below(2) == 0 {
                t += rng.pick(&[":", ":", "a", "."]);
                t += &field(rng);
            }
            t
        }
    };
    t += rng.pick(&["", "", "", ":", "a", ".", ".5", ".1234", "T"]);
    t
}

/// Datetime-like text: a date, a separator and a time, or a date alone;
/// perhaps signed.
fn text(rng: &mut Rng) -> String {
    let sign = if rng.below(4) == 0 { "-" } else { "" };
    match rng.below(4) {
        0 => format!("{sign}{}", date(rng)),
        1 => {
            let sep = rng.pick(&["D", "a", ".", "1", ":"]);
            format!("{sign}{}{sep}{}", date(rng), time(rng))
        }
        _ => format!("{sign}{}T{}", date(rng), time(rng)),
    }
}

#[test]
fn datetime_reader_matches_q() {
    let Some(q) = q_bin() else {
        eprintln!("skipping: no q (set Q_BIN)");
        return;
    };
    let mut rng = Rng(0x3c6e_f372_fe94_f82b);
    let mut texts: Vec<String> = std::iter::repeat_with(|| text(&mut rng))
        .take(20_000)
        .collect();
    texts.retain(|t| !matches!(t.as_str(), "" | "-"));
    texts.sort();
    texts.dedup();
    // `(),` keeps a one-char text a string.
    let list = texts
        .iter()
        .map(|t| format!("(),{}", qstr(t)))
        .collect::<Vec<_>>()
        .join(";");
    // Per text: the cast `"Z"$`, then the literal with the type letter `z`,
    // and the text alone if its first `D` or `T` is a `T`; each in
    // milliseconds, or `err`.
    let script = format!(
        "\\P 17\n\
         s:{{$[null x;\"err\";string 86400000f*`float$x]}};\n\
         lit:{{p:@[parse;x;{{`err}}]; $[(`err~p) or -15h<>type p;\"err\";s p]}};\n\
         alone:{{$[\"T\"=first x inter \"DT\";lit x;(),\"-\"]}};\n\
         -1 {{\"|\" sv (s \"Z\"$x;lit x,\"z\";alone x)}} each ({list});"
    );
    let out = run_q(&q, &script).expect("q runs the script");
    assert_eq!(
        out.lines().count(),
        texts.len(),
        "q printed a line per text"
    );
    // A datetime is a float of days: its milliseconds may round either way,
    // and past a few thousand years by more.
    let close = |ours: &str, q: &str| match (ours.parse::<f64>(), q.parse::<f64>()) {
        (Ok(a), Ok(b)) => (a - b).abs() <= 1.0 + b.abs() * 1e-15,
        _ => ours == q,
    };
    let (mut values, mut rejected) = (0, 0);
    for (text, line) in texts.iter().zip(out.lines()) {
        let fields: Vec<&str> = line.split('|').collect();
        assert_eq!(fields.len(), 3, "{line:?}");
        let shown = match read(text) {
            Reading::Value(v) => v.to_string(),
            Reading::Rejected => "err".to_string(),
            Reading::Unknown => continue,
        };
        assert!(
            close(&shown, fields[0]),
            "\"Z\"${text:?}: {shown} vs q's {}",
            fields[0]
        );
        // A literal is a word that starts with a digit (`.5z` is two), and a
        // clock's is the clock oracle's.
        let word = text
            .trim_start_matches('-')
            .starts_with(|c: char| c.is_ascii_digit());
        let clock = text
            .find(':')
            .is_some_and(|c| text.find('T').is_none_or(|t| c < t));
        if word && !clock {
            assert!(
                close(&shown, fields[1]),
                "{text}z: {shown} vs q's {}",
                fields[1]
            );
            if fields[2] != "-" {
                assert!(
                    close(&shown, fields[2]),
                    "{text}: {shown} vs q's {}",
                    fields[2]
                );
            }
        }
        values += usize::from(shown != "err");
        rejected += usize::from(shown == "err");
    }
    assert!(
        values > 3_000 && rejected > 3_000,
        "{values} values, {rejected} rejected"
    );
}
