//! q 4.1 as the oracle for `q_lexer::clock`: random clock words, with and
//! without a type letter, read by [`Reader::of_word`] and [`Reader::read`],
//! against the literal q's `parse` makes of each, and each word's text read
//! by every reader against q's casts (`"U"$` and so on). Skipped without q.

use q_lexer::clock::Reader;
use q_lexer::reading::Reading;
use q_test_support::{Rng, q_bin, qstr, run_q};

/// A clock word: `H:`, `H:MM` (perhaps followed by anything), `H:MM:` or
/// `H:MM:SS` and a tail, with fields out of range too, perhaps signed and
/// with a type letter. A one-digit hour is signed: unsigned, `1:` is a
/// file verb.
fn word(rng: &mut Rng) -> String {
    let hour_len = match rng.below(5) {
        0 => 1,
        1 => 2,
        // The time reader reads these by count.
        2 => [5, 8][rng.below(2)],
        _ => 3 + rng.below(22),
    };
    let signed = hour_len == 1 || rng.below(4) == 0;
    let mut w = if signed { "-" } else { "" }.to_string();
    // Hours where a 32-bit stage of the reading wraps near the null.
    let wrapping = ["596523", "35791394", "116322030", "100812426"];
    if rng.below(8) == 0 {
        w += wrapping[rng.below(wrapping.len())];
    } else {
        w += &rng.digits(hour_len);
    }
    w.push(':');
    match rng.below(10) {
        0 => {}
        1 | 2 => {
            w += &rng.digits(2);
            match rng.below(3) {
                0 => w.push(':'),
                // Anything after the minutes, which the minute reader ignores.
                1 => {
                    let tail = b"0123456789.:abexDTEZnu";
                    for _ in 0..=rng.below(5) {
                        w.push(tail[rng.below(tail.len())].into());
                    }
                }
                _ => {}
            }
        }
        // A char and two digits, which q reads after a two-digit hour as
        // seconds without minutes (`12:305`), perhaps then a fraction.
        3 => {
            w.push(b"0123456789aD:x."[rng.below(15)].into());
            w += &rng.digits(2);
            if rng.below(2) == 0 {
                w.push('.');
                let n = rng.below(11);
                w += &rng.digits(n);
                w += ["", "", "a", ":", "."][rng.below(5)];
            }
        }
        _ => {
            w += &rng.digits(2);
            // The separator before the seconds: any char but a digit.
            let seps = b":::.aDnuxZ";
            w.push(seps[rng.below(seps.len())].into());
            w += &rng.digits(2);
            // Text after the seconds: starting with a letter, which may
            // end a clock, or with a digit or `:`, which a time reads by
            // position.
            let letters = [
                "a", "D", "T", "Z", "u", "x1", "a:", "a.5", "ab", "a:5", "a.5:", "1", "12", "1.5",
                ":5", "::", ":.5", ":5a", "t:",
            ];
            match rng.below(6) {
                0 => w.push(':'),
                1 => w += letters[rng.below(letters.len())],
                2..=4 => {
                    let n = rng.below(11);
                    w.push('.');
                    w += &rng.digits(n);
                    // ...then perhaps a `:` or such text.
                    match rng.below(4) {
                        0 => w.push(':'),
                        1 => w += letters[rng.below(letters.len())],
                        _ => {}
                    }
                }
                _ => {}
            }
        }
    }
    if rng.below(3) == 0 {
        // The clock letters, the other types' letters, `D`, `T`, and
        // letters that are none of these.
        let letters = b"uvtnbcdefghijmpszDTaZ";
        w.push(letters[rng.below(letters.len())].into());
    }
    w
}

const READERS: [(Reader, &str, i64); 4] = [
    (Reader::Minute, "U", -17),
    (Reader::Second, "V", -18),
    (Reader::Time, "T", -19),
    (Reader::Timespan, "N", -16),
];

/// A reading as the q script below prints it: `err`, or type and value.
fn show(reading: Reading, ty: i64) -> String {
    match reading {
        Reading::Value(v) => format!("{ty} {v}"),
        _ => "err".to_string(),
    }
}

#[test]
fn clock_literals_match_q() {
    let Some(q) = q_bin() else {
        eprintln!("skipping: no q (set Q_BIN)");
        return;
    };
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    // Whole words only: q's word ends at `e.` or `e:` (#157), so text with
    // either is no one word.
    let words: Vec<String> = std::iter::repeat_with(|| word(&mut rng))
        .filter(|w| !w.contains("e.") && !w.contains("e:"))
        .take(20_000)
        .collect();
    let list = |xs: &[&str]| xs.iter().map(|w| qstr(w)).collect::<Vec<_>>().join(";");
    // Each word's text, or the whole word where it isn't a clock.
    let texts: Vec<&str> = words
        .iter()
        .map(|w| Reader::of_word(w).map_or(w.as_str(), |(_, text)| text))
        .collect();
    let words_q = list(&words.iter().map(String::as_str).collect::<Vec<_>>());
    // Per word: its literal, then its text read by each reader; each as
    // type and value (a long), or `err`.
    let script = format!(
        "s:{{$[(type x) within -19 -16h;(string type x),\" \",string `long$x;\"err\"]}};\n\
         lit:{{p:@[parse;x;{{`err}}]; $[`err~p;\"err\";s p]}};\n\
         cast:{{[c;x] r:@[c$;x;{{0N}}]; $[null r;\"err\";s r]}};\n\
         -1 {{\"|\" sv (enlist lit x 0),cast[;x 1] each \"UVTN\"}} each flip (({words_q});({}));",
        list(&texts)
    );
    let out = run_q(&q, &script).expect("q runs the script");
    assert_eq!(
        out.lines().count(),
        words.len(),
        "q printed a line per word"
    );
    // How many words were no clock, and how many readings were values or
    // rejections, to show each kind of check ran.
    let (mut not_clocks, mut values, mut rejected, mut one_digit) = (0, 0, 0, 0);
    for ((word, text), line) in words.iter().zip(&texts).zip(out.lines()) {
        let fields: Vec<&str> = line.split('|').collect();
        assert_eq!(fields.len(), 5, "{line:?}");
        let (literal, casts) = (fields[0], &fields[1..]);
        // Another type's letter: not a clock, and q's literal is no clock.
        let Some((reader, _)) = Reader::of_word(word) else {
            let clock = ["-16 ", "-17 ", "-18 ", "-19 "]
                .iter()
                .any(|t| literal.starts_with(t));
            assert!(!clock, "{word:?} is {literal}");
            not_clocks += 1;
            continue;
        };
        let ty = READERS.iter().find(|r| r.0 == reader).unwrap().2;
        let reading = reader.read(text);
        if reading != Reading::Unknown {
            assert_eq!(show(reading, ty), literal, "literal {word:?}");
            values += usize::from(matches!(reading, Reading::Value(_)));
            rejected += usize::from(reading == Reading::Rejected);
            one_digit += usize::from(text.trim_start_matches('-').find(':') == Some(1));
        }
        for ((reader, name, ty), cast) in READERS.iter().zip(casts) {
            let reading = reader.read(text);
            if reading != Reading::Unknown {
                assert_eq!(show(reading, *ty), *cast, "\"{name}\"${text:?}");
            }
        }
    }
    assert!(
        not_clocks > 2_000 && values > 1_500 && rejected > 2_000 && one_digit > 500,
        "{not_clocks} not clocks, {values} values, {rejected} rejected, \
         {one_digit} with a one-digit hour"
    );
}

/// q 4.1 as the oracle for the time reader on digits: random digits with
/// perhaps a fraction, each read by `"T"$` and as a literal with the type
/// letter `t`, to the value the model reads. Skipped without q.
#[test]
fn digits_against_q() {
    let Some(q) = q_bin() else {
        return;
    };
    let mut rng = Rng(0x2545_f491_4f6c_dd1d);
    let mut texts: Vec<String> = (0..3_000)
        .map(|_| {
            let whole = rng.below(9);
            // Fields at 59 and 60 and above, as often as below.
            let mut t = if rng.below(2) == 0 {
                rng.digits(whole)
            } else {
                (0..whole)
                    .map(|i| {
                        if i % 2 == 0 {
                            '5'
                        } else {
                            b"90"[rng.below(2)].into()
                        }
                    })
                    .collect()
            };
            if whole == 0 || rng.below(2) == 0 {
                let fraction = rng.below(11);
                t.push('.');
                t += &rng.digits(if whole == 0 { fraction + 1 } else { fraction });
            }
            t
        })
        .collect();
    texts.sort();
    texts.dedup();
    let list = texts.iter().map(|t| qstr(t)).collect::<Vec<_>>().join(";");
    let script = format!(
        "s:{{$[null x;\"err\";string `long$x]}};\n\
         lit:{{@[{{s value x}};x;\"err\"]}};\n\
         -1 {{s[\"T\"$x],\"|\",lit x,\"t\"}} each ({list});"
    );
    let out = run_q(&q, &script).expect("q runs the script");
    let (mut values, mut rejected) = (0, 0);
    for (text, line) in texts.iter().zip(out.lines()) {
        let shown = match Reader::Time.read(text) {
            Reading::Value(v) => v.to_string(),
            Reading::Rejected => "err".to_string(),
            Reading::Unknown => continue,
        };
        assert_eq!(
            line,
            format!("{shown}|{shown}"),
            "{text:?}: cast T, literal t"
        );
        values += usize::from(shown != "err");
        rejected += usize::from(shown == "err");
    }
    assert!(
        values > 500 && rejected > 500,
        "{values} values, {rejected} rejected"
    );
}
