//! Differential test against q's tokenizer, `-4!`: where q's `parse` or
//! q-ls accepts an input, q-ls's words must be q's. Where both reject it,
//! only where the error lies can differ, as in `-1a`, which q reads as one
//! word and q-ls as `-` and `1a`.
//!
//! The inputs are every line of the fixtures and `q_oracle.q`, and every
//! string of up to three `ALPHABET` characters, alone and after each of
//! `CONTEXTS`. Fixtures alone never reach the edge cases a sweep does.
//!
//! Needs a q binary (see `q_test_support::q_bin`) and is skipped without
//! one. Differences awaiting a fix, or kept on purpose, are in `KNOWN`.

use std::fmt::Write as _;
use std::path::Path;

use q_parser::{SyntaxElement, SyntaxKind as K};

/// The characters the sweep combines: digits and letters that start or end
/// literals, and every glyph.
const ALPHABET: &str = "019aNWwxbehijdmnpstuvzcgDT.:-+'/\\<>=`_\"()[]{};, #@$%^&*!?~|";

/// Text each swept string also follows: a noun and a space (where a `-`
/// is a sign), and a symbol.
const CONTEXTS: &[&str] = &["x ", "`a"];

/// What a known difference is, and whether it covers an input.
type Known = (&'static str, fn(&str) -> bool);

/// Inputs that differ from q on purpose or await a fix, by what they
/// match. Each must match a difference, so the list only shrinks.
const KNOWN: &[Known] = &[
    (
        "#231: a symbol holding `:` keeps a later `/`",
        colon_then_slash,
    ),
    ("#232: `#!` past the start of the text is no shebang", |s| {
        s.contains("#!")
    }),
    ("#233: a symbol can't start with `_`", |s| s.contains("`_")),
    ("#234: a sign before `0:`, `1:` or `2:` is one word", |s| {
        ["-0:", "-1:", "-2:"].iter().any(|w| s.contains(w))
    }),
    (
        "#156: a signed number-like word with the type letter `s`",
        |s| {
            s.as_bytes()
                .windows(3)
                .any(|w| w[0] == b'-' && w[1].is_ascii_digit() && w[2] == b's')
        },
    ),
    // Rare enough not to model.
    ("`..` before a digit: q reads `..0` as `('; ~:; >)`", |s| {
        s.as_bytes()
            .windows(3)
            .any(|w| w.starts_with(b"..") && w[2].is_ascii_digit())
    }),
];

/// Whether `s` has a symbol holding a `:` and then a `/`.
fn colon_then_slash(s: &str) -> bool {
    s.split(' ').any(|word| {
        word.split_once('`')
            .and_then(|(_, sym)| sym.split_once(':'))
            .is_some_and(|(_, rest)| rest.contains('/'))
    })
}

/// The inputs: each fixture and `q_oracle.q` line, then the sweep. Lines
/// whose reading is q's loader's, not its tokenizer's, are left out: a
/// system command, a `k)` or `p)` line, a shebang.
fn inputs() -> Vec<String> {
    let data = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data");
    let oracle = std::fs::read_to_string(data.join("q_oracle.q")).unwrap();
    let fixtures = ["corpus", "real_q"]
        .into_iter()
        .flat_map(q_test_support::fixtures)
        .map(|(_, text)| text);
    let mut inputs: Vec<String> = std::iter::once(oracle)
        .chain(fixtures)
        .flat_map(|text| text.lines().map(String::from).collect::<Vec<_>>())
        .collect();
    let alphabet: Vec<char> = ALPHABET.chars().collect();
    let mut swept = Vec::new();
    let mut longest = vec![String::new()];
    for _ in 0..3 {
        longest = longest
            .iter()
            .flat_map(|s| alphabet.iter().map(move |c| format!("{s}{c}")))
            .collect();
        swept.extend(longest.iter().cloned());
    }
    for context in std::iter::once("").chain(CONTEXTS.iter().copied()) {
        inputs.extend(swept.iter().map(|s| format!("{context}{s}")));
    }
    inputs.retain(|s| {
        !s.trim().is_empty() && !["\\", "k)", "p)", "#!"].iter().any(|p| s.starts_with(p))
    });
    inputs.sort();
    inputs.dedup();
    inputs
}

/// Whether q-ls accepts `src`, and its words: its tokens but trivia, with
/// touching symbols joined, as q's tokenizer keeps `` `a`b `` one word.
fn ours(src: &str) -> (bool, Vec<String>) {
    let parse = q_parser::parse(src);
    let mut words: Vec<(usize, usize, bool)> = Vec::new();
    let tokens = parse
        .syntax()
        .descendants_with_tokens()
        .filter_map(SyntaxElement::into_token)
        .filter(|t| !t.kind().is_trivia());
    for t in tokens {
        let (start, end) = (t.text_range().start().into(), t.text_range().end().into());
        let symbol = matches!(t.kind(), K::Symbol | K::FileSymbol);
        match words.last_mut() {
            Some(last) if symbol && last.2 && last.1 == start => last.1 = end,
            _ => words.push((start, end, symbol)),
        }
    }
    let words = words.into_iter().map(|(s, e, _)| src[s..e].to_string());
    (parse.errors.is_empty(), words.collect())
}

/// `ours` for each input, over every core: one at a time takes seconds in
/// a debug build.
fn all_ours(inputs: &[String]) -> Vec<(bool, Vec<String>)> {
    let threads = std::thread::available_parallelism().map_or(1, usize::from);
    let chunk = inputs.len().div_ceil(threads).max(1);
    std::thread::scope(|scope| {
        let parts: Vec<_> = inputs
            .chunks(chunk)
            .map(|part| scope.spawn(|| part.iter().map(|s| ours(s)).collect::<Vec<_>>()))
            .collect();
        parts.into_iter().flat_map(|p| p.join().unwrap()).collect()
    })
}

/// q's words for each input, by its index, with whether `parse` accepts it,
/// read from a q run over `inputs`; an input `-4!` rejects is left out.
fn theirs(q: &Path, inputs: &[String]) -> Vec<(usize, bool, Vec<String>)> {
    let path = std::env::temp_dir().join(format!("q_token_oracle_{}.txt", std::process::id()));
    let hex = |s: &str| {
        s.bytes().fold(String::new(), |mut out, b| {
            write!(out, "{b:02x}").unwrap();
            out
        })
    };
    let lines: Vec<String> = inputs.iter().map(|s| hex(s)).collect();
    std::fs::write(&path, lines.join("\n") + "\n").unwrap();
    // Each line: index, then 1 if `parse` accepts, then the words in hex.
    let script = format!(
        r#"H:{{raze string "x"$x}};
W:{{[i;s] w:@[-4!;s;`QERR]; if[`QERR~w;:()]; ok:not`QERR~@[parse;s;{{`QERR}}];
  -1 "\t"sv(string i;string ok),H each w}};
W'[til count l;{{"c"$"X"$2 cut x}} each l:read0 hsym`$"{}"];"#,
        path.display()
    );
    let stdout = q_test_support::run_q(q, &script).unwrap_or_else(|e| panic!("q failed:\n{e}"));
    std::fs::remove_file(&path).unwrap();
    let unhex = |w: &str| {
        let bytes: Vec<u8> = (0..w.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&w[i..i + 2], 16).unwrap())
            .collect();
        String::from_utf8_lossy(&bytes).into_owned()
    };
    stdout
        .lines()
        .map(|line| {
            let mut fields = line.split('\t');
            let i = fields.next().unwrap().parse().unwrap();
            let ok = fields.next() == Some("1");
            (i, ok, fields.map(unhex).collect())
        })
        .collect()
}

/// q's words but whitespace and comments: a comment is a word whose text
/// from its first non-blank is `/`, at the start or after a blank.
fn words(q_words: Vec<String>) -> Vec<String> {
    let mut out = Vec::new();
    for (i, w) in q_words.into_iter().enumerate() {
        let text = w.trim_start_matches([' ', '\t']);
        let comment = text.starts_with('/') && (i == 0 || text.len() < w.len());
        if !text.trim().is_empty() && !comment {
            out.push(w);
        }
    }
    out
}

#[test]
fn words_match_q() {
    let Some(q) = q_test_support::q_bin() else {
        eprintln!("skipping: no q binary (set Q_BIN)");
        return;
    };
    let inputs = inputs();
    let mut matched = vec![false; KNOWN.len()];
    let mut unexpected = Vec::new();
    let ours = all_ours(&inputs);
    for (i, q_ok, q_words) in theirs(&q, &inputs) {
        let src = &inputs[i];
        let (ok, ours) = &ours[i];
        let ok = *ok;
        let q_words = words(q_words);
        if !(ok || q_ok) || *ours == q_words {
            continue;
        }
        match KNOWN.iter().position(|(_, covers)| covers(src)) {
            Some(k) => matched[k] = true,
            None => unexpected.push(format!(
                "{src:?} (q {}, q-ls {})\n    q:    {q_words:?}\n    q-ls: {ours:?}",
                if q_ok { "accepts" } else { "rejects" },
                if ok { "accepts" } else { "rejects" },
            )),
        }
    }
    let stale: Vec<_> = KNOWN
        .iter()
        .zip(matched)
        .filter(|(_, m)| !m)
        .map(|((what, _), _)| *what)
        .collect();
    assert!(
        unexpected.is_empty() && stale.is_empty(),
        "{} of {} inputs split into other words than q's:\n{}\n\n\
         matching no difference, remove from KNOWN:\n{}",
        unexpected.len(),
        inputs.len(),
        unexpected.join("\n"),
        stale.join("\n")
    );
}
