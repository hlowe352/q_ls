//! q 4.1 as the oracle for `q_lexer::timespan`: random timespan-like text
//! read against q's casts (`"N"$`, `"P"$`), and against the literal q's
//! `parse` makes of the text with the type letter `n` or `p`, and of a
//! text with a `D` alone, which q types by it. Skipped without q.

use q_lexer::reading::Reading;
use q_lexer::timespan::read;
use q_test_support::{Rng, q_bin, qstr, run_q};

/// A day: digits, a date, one in range, the range's edges, or a date
/// with a tail.
fn day(rng: &mut Rng) -> String {
    match rng.below(5) {
        0 => {
            let n = 1 + rng.below(8);
            rng.digits(n)
        }
        1 => {
            let (m, d) = (1 + rng.below(2), 1 + rng.below(3));
            format!("{}.{}.{}", rng.digits(4), rng.digits(m), rng.digits(d))
        }
        2 => format!(
            "{}.{:02}.{:02}",
            1709 + rng.below(582),
            1 + rng.below(12),
            1 + rng.below(28)
        ),
        3 => rng
            .pick(&[
                "1709.01.01",
                "1708.12.31",
                "2290.12.31",
                "2291.01.01",
                "2020.02.29",
                "2021.02.29",
                "17090101",
                "2020.1.1",
                "2020.01.1",
            ])
            .to_string(),
        _ => format!("2020.01.01{}", rng.pick(&["a", ".", "x1", ":"])),
    }
}

/// A time: digits, perhaps with a fraction; or a clock with an hour of one
/// to three digits, its fields perhaps past 59, then perhaps a tail.
fn time(rng: &mut Rng) -> String {
    let mut t = match rng.below(3) {
        0 => {
            let n = rng.below(15);
            rng.digits(n)
        }
        1 => {
            let n = rng.below(9);
            let f = rng.below(12);
            format!("{}.{}", rng.digits(n), rng.digits(f))
        }
        _ => {
            // Mostly a two-digit hour and fields below 60.
            let field = |rng: &mut Rng| format!("{}{}", rng.below(6), rng.below(10));
            let mut t = match rng.below(5) {
                0 => {
                    let h = 1 + rng.below(3);
                    format!("{}:{}", rng.digits(h), rng.digits(2))
                }
                // A char, then the seconds with no minutes (`12:305`).
                1 => {
                    let c = rng.pick(&["3", "a", ":", ".", "D"]);
                    format!("{}:{c}{}", field(rng), field(rng))
                }
                _ => format!("{}:{}", field(rng), field(rng)),
            };
            if rng.below(3) > 0 {
                t += rng.pick(&[":", ":", "a", ".", "D"]);
                t += &field(rng);
            }
            t
        }
    };
    let tails = ["", "", "", ":", "a", ".", "D", ".5", ".123456789", "a.5"];
    t += rng.pick(&tails);
    t
}

/// Timespan-like text: a day, a `D` or `T` and a time, or either alone;
/// perhaps signed.
fn text(rng: &mut Rng) -> String {
    let sign = if rng.below(4) == 0 { "-" } else { "" };
    match rng.below(4) {
        0 => format!("{sign}{}", day(rng)),
        1 => format!("{sign}{}", time(rng)),
        _ => {
            let mark = rng.pick(&["D", "D", "T"]);
            format!("{sign}{}{mark}{}", day(rng), time(rng))
        }
    }
}

#[test]
fn timespan_reader_matches_q() {
    let Some(q) = q_bin() else {
        eprintln!("skipping: no q (set Q_BIN)");
        return;
    };
    let mut rng = Rng(0x5d1c_8e3b_27a4_f069);
    let mut texts: Vec<String> = std::iter::repeat_with(|| text(&mut rng))
        .take(25_000)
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
    // Per text: the casts `"N"$` and `"P"$`, then the literals with the type
    // letters `n` and `p`, and the text alone if it has a `D`, typed by it
    // (a timestamp with a `.` before the `D`); each a long, or `err`.
    let script = format!(
        "s:{{$[null x;\"err\";string `long$x]}};\n\
         lit:{{[t;x] p:@[parse;x;{{`err}}]; $[(`err~p) or t<>type p;\"err\";s p]}};\n\
         alone:{{$[not \"D\" in x;(),\"-\";lit[$[\".\" in first \"D\" vs x;-12h;-16h];x]]}};\n\
         -1 {{\"|\" sv (s \"N\"$x;s \"P\"$x;lit[-16h;x,\"n\"];lit[-12h;x,\"p\"];alone x)}} each ({list});"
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
        assert_eq!(fields.len(), 5, "{line:?}");
        let shown = match read(text) {
            Reading::Value(v) => v.to_string(),
            Reading::Rejected => "err".to_string(),
            Reading::Unknown => continue,
        };
        assert_eq!(shown, fields[0], "\"N\"${text:?}");
        assert_eq!(shown, fields[1], "\"P\"${text:?}");
        // A literal is a word that starts with a digit (`.5n` is two), and a
        // clock's is the clock oracle's (`0:05n` is a file verb's).
        let clock = text
            .find(':')
            .is_some_and(|colon| text.find('D').is_none_or(|d| colon < d));
        let word = text
            .trim_start_matches('-')
            .starts_with(|c: char| c.is_ascii_digit());
        if word && !clock {
            // `0n` is the float null.
            if text != "0" {
                assert_eq!(shown, fields[2], "{text}n");
            }
            assert_eq!(shown, fields[3], "{text}p");
            if fields[4] != "-" {
                assert_eq!(shown, fields[4], "{text}");
            }
        }
        values += usize::from(shown != "err");
        rejected += usize::from(shown == "err");
    }
    assert!(
        values > 5_000 && rejected > 5_000,
        "{values} values, {rejected} rejected"
    );
}
