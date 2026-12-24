//! q as the oracle for `q_lexer::temporal`: random dates, clocks, digits and
//! days with a time, their fields in and out of range, must be read by each
//! [`Reader`] iff q's cast (`"D"$` and its kin) reads them. Words that are
//! none of these (`12:305`) aren't modelled, so aren't generated. Skipped
//! without q.

use q_lexer::temporal::Reader;
use q_test_support::{Rng, q_bin, qstr, run_q};

const READERS: [(Reader, char); 8] = [
    (Reader::Month, 'M'),
    (Reader::Date, 'D'),
    (Reader::Datetime, 'Z'),
    (Reader::Timestamp, 'P'),
    (Reader::Timespan, 'N'),
    (Reader::Minute, 'U'),
    (Reader::Second, 'V'),
    (Reader::Time, 'T'),
];

fn date(rng: &mut Rng) -> String {
    let year = rng.pick(&["2020", "2024", "1900", "2000", "0000", "1708", "2291"]);
    let (month, day) = (rng.below(14), rng.below(33));
    match rng.below(5) {
        0 => format!("{year}.{}.{}", month % 10, day % 10),
        1 => format!("{year}{month:02}{day:02}"),
        2 => format!("{}{month:02}{day:02}", &year[2..]),
        3 => format!("{year}.{month:02}"),
        _ => format!("{year}.{month:02}.{day:02}"),
    }
}

/// Two digits, mostly below 60.
fn field(rng: &mut Rng) -> String {
    let below = if rng.below(8) == 0 { 100 } else { 60 };
    format!("{:02}", rng.below(below))
}

/// Nothing, or a fraction, perhaps with a letter after it.
fn fraction(rng: &mut Rng) -> String {
    let n = rng.below(11);
    let tail = rng.pick(&["", "", "", "a"]);
    match rng.below(2) {
        0 => String::new(),
        _ => format!(".{}{tail}", rng.digits(n)),
    }
}

fn clock(rng: &mut Rng) -> String {
    let n = [1, 2, 2, 2, 3][rng.below(5)];
    let hour = rng.digits(n);
    match rng.below(6) {
        0 => format!("{hour}:"),
        1 => format!("{hour:0>2}:{}{}", field(rng), fraction(rng)),
        2 => format!("{hour:0>2}:{}:", field(rng)),
        _ => {
            let separator = rng.pick(&[":", ":", ":", ":", "a"]);
            let (minutes, seconds) = (field(rng), field(rng));
            format!("{hour}:{minutes}{separator}{seconds}{}", fraction(rng))
        }
    }
}

fn digits(rng: &mut Rng) -> String {
    let n = 1 + rng.below(8);
    match rng.below(3) {
        0 => format!(".{}", rng.digits(n)),
        _ => (0..n.div_ceil(2)).map(|_| field(rng)).collect::<String>() + &fraction(rng),
    }
}

fn word(rng: &mut Rng) -> String {
    let sign = if rng.below(8) == 0 { "-" } else { "" };
    let long = 9 + rng.below(12);
    let word = match rng.below(8) {
        0 => date(rng),
        1 => clock(rng),
        2 => digits(rng),
        // Seconds since 1970, or a time's `hhmmss` and fraction.
        3 => rng.digits(long),
        4 => rng.digits(10) + &fraction(rng),
        _ => {
            let n = 1 + rng.below(7);
            let day = if rng.below(3) == 0 {
                rng.digits(n)
            } else {
                date(rng)
            };
            let time = match rng.below(6) {
                0 => String::new(),
                1 => digits(rng),
                2 => rng.digits(long),
                _ => clock(rng),
            };
            format!("{day}{}{time}", rng.pick(&["D", "T"]))
        }
    };
    format!("{sign}{word}")
}

#[test]
fn readers_match_q() {
    let Some(q) = q_bin() else {
        eprintln!("skipping: no q (set Q_BIN)");
        return;
    };
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    let words: Vec<String> = (0..20_000).map(|_| word(&mut rng)).collect();
    let list = words.iter().map(|w| qstr(w)).collect::<Vec<_>>().join(";");
    let casts: String = READERS.iter().map(|(_, cast)| cast).collect();
    // One line per word: a `1` for each cast that reads it.
    let script = format!("-1 {{raze string `long$not null \"{casts}\"$\\:(),x}} each ({list});");
    let out = run_q(&q, &script).expect("q runs the script");
    assert_eq!(out.lines().count(), words.len(), "a line per word");
    let mut read = [0; READERS.len()];
    let mut wrong = Vec::new();
    for (word, line) in words.iter().zip(out.lines()) {
        for (i, (&(reader, cast), q)) in READERS.iter().zip(line.chars()).enumerate() {
            read[i] += usize::from(q == '1');
            if reader.reads(word) != (q == '1') {
                wrong.push(format!("\"{cast}\"$\"{word}\": q gives {q}"));
            }
        }
    }
    let n = wrong.len();
    assert!(wrong.is_empty(), "{n} differ:\n{}", wrong.join("\n"));
    assert!(
        read.iter().all(|&n| n > 100),
        "each reader reads some: {read:?}"
    );
}
