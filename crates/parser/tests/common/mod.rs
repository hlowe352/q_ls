//! The script oracle, which the test files with multi-line tables share.
//! `q_oracle` compares one statement per line with q's `parse`, so it never
//! sees the rules only a whole script shows: a column-0 line ending a
//! statement, query or bracket, block comments, and the `\` terminator.
//! This runs each multi-line source as a q script instead.

use std::num::NonZero;
use std::ops::Range;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use q_parser::parse;

/// Run before each source (after a `#!` line), as a script stops at its
/// first error, a run-time one too: move into `dir`, write the files the
/// sources read, and define the names they read.
fn prelude(dir: &Path) -> String {
    format!(
        "\\cd {}\n\
         `:file.q 0: ();`:q1a.txt 0: (\"L68\";\"R30\");\n\
         t:([]a:1 2;b:10b);trade:([]sym:`AAPL`GOOG;price:100 200f;size:1 2);\
         b:10b;f:g:loadf0:{{x}};x:y:1\n",
        dir.display()
    )
}

/// The range of the top-level statement holding `src`'s first error, or
/// `None` if it has none.
fn first_error_statement(src: &str) -> Option<Range<usize>> {
    let p = parse(src);
    let offset = p.errors.iter().map(|e| e.offset).min()?;
    let starts: Vec<usize> = p
        .syntax()
        .children()
        .map(|n| n.text_range().start().into())
        .collect();
    let i = starts.iter().rposition(|&s| s <= offset).unwrap_or(0);
    let start = starts.get(i).copied().unwrap_or(0);
    Some(start..starts.get(i + 1).copied().unwrap_or(src.len()))
}

/// How q's verdict on a script differs from q-ls's errors.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Disagreement {
    /// q-ls finds no error and q signals, with q's error output.
    Signals(String),
    /// q signals before the statement holding q-ls's first error.
    SignalsBefore(String),
    /// q runs the statement holding q-ls's first error, with its text.
    Runs(String),
    /// q still runs after the time limit.
    Timeout,
}

impl Disagreement {
    /// The error q signals: `nyi` for q 4.1's `'nyi`, and for q 5's
    /// `'2026.12.06T22:24:21.535 nyi`, which stamps it with the time.
    pub fn q_error(&self) -> Option<&str> {
        let (Self::Signals(output) | Self::SignalsBefore(output)) = self else {
            return None;
        };
        let line = output.lines().next()?.strip_prefix('\'')?;
        Some(match line.split_once(' ') {
            Some((stamp, error))
                if stamp.starts_with(|c: char| c.is_ascii_digit()) && stamp.contains('T') =>
            {
                error
            }
            _ => line,
        })
    }
}

impl std::fmt::Display for Disagreement {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        // q's error by name, then where it signalled; or all its output.
        let signal = |output: &str| match self.q_error() {
            Some(error) => format!("'{error}{}", output.find('\n').map_or("", |i| &output[i..])),
            None => output.to_string(),
        };
        match self {
            Self::Signals(output) => write!(f, "q-ls finds no error, q signals {}", signal(output)),
            Self::SignalsBefore(output) => write!(
                f,
                "q signals before the statement q-ls finds an error in: {}",
                signal(output)
            ),
            Self::Runs(statement) => {
                write!(f, "q-ls finds an error, q runs its statement {statement:?}")
            }
            Self::Timeout => write!(f, "q still runs after {} s", LIMIT.as_secs()),
        }
    }
}

/// How long q may run one script.
const LIMIT: Duration = Duration::from_secs(10);

/// Check q's verdict on the script `src` against q-ls's errors. q must run
/// a script q-ls finds no error in. For one with an error, q must run the
/// text before the top-level statement holding the first, and signal on
/// the text up to that statement's end. Reading the line q names instead is
/// unreliable: for a statement over several lines, q names neither its
/// first line nor always its last.
fn script_agrees(q: &Path, src: &str) -> Result<(), Disagreement> {
    // q's error output if it signals.
    let signals = |script: &str| match q_test_support::run_script(q, script, LIMIT) {
        None => Err(Disagreement::Timeout),
        Some(out) if out.status.success() => Ok(None),
        Some(out) => Ok(Some(String::from_utf8_lossy(&out.stderr).into_owned())),
    };
    match first_error_statement(src) {
        None => match signals(src)? {
            None => Ok(()),
            Some(output) => Err(Disagreement::Signals(output)),
        },
        Some(statement) => {
            if let Some(output) = signals(&src[..statement.start])? {
                return Err(Disagreement::SignalsBefore(output));
            }
            match signals(&src[..statement.end])? {
                Some(_) => Ok(()),
                None => Err(Disagreement::Runs(src[statement].to_string())),
            }
        }
    }
}

/// What a known disagreement is, and whether it covers a source and q's
/// disagreement with it.
pub type Known = (&'static str, fn(&str, &Disagreement) -> bool);

/// Check q's verdict on each of `sources` with more than one line against
/// q-ls's errors (see `script_agrees`), on one q process per core, each in
/// its own scratch directory. A disagreement `known` covers is allowed, but
/// each of `known` must cover one, so the list only shrinks. Skipped
/// without a q binary.
pub fn script_oracle<'a>(sources: impl IntoIterator<Item = &'a str>, known: &[Known]) {
    // Distinct per call, as test threads may run two calls at once.
    static CALL: AtomicUsize = AtomicUsize::new(0);
    let Some(q) = q_test_support::q_bin() else {
        eprintln!("skipping: no q binary (set Q_BIN)");
        return;
    };
    let sources: Vec<&str> = sources.into_iter().filter(|s| s.contains('\n')).collect();
    let call = CALL.fetch_add(1, Ordering::Relaxed);
    let next = AtomicUsize::new(0);
    let workers = std::thread::available_parallelism().map_or(1, NonZero::get);
    let mut disagreements: Vec<(&str, Disagreement)> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..workers)
            .map(|worker| {
                let (q, sources, next) = (&q, &sources, &next);
                scope.spawn(move || {
                    let dir = std::env::temp_dir().join(format!(
                        "q_script_oracle_{}_{call}_{worker}",
                        std::process::id()
                    ));
                    std::fs::create_dir_all(&dir).unwrap();
                    let prelude = prelude(&dir);
                    let mut found = Vec::new();
                    while let Some(&src) = sources.get(next.fetch_add(1, Ordering::Relaxed)) {
                        if let Err(why) = script_agrees(q, &with_prelude(src, &prelude)) {
                            found.push((src, why));
                        }
                    }
                    std::fs::remove_dir_all(&dir).unwrap();
                    found
                })
            })
            .collect();
        handles
            .into_iter()
            .flat_map(|h| h.join().unwrap())
            .collect()
    });
    disagreements.sort();
    let mut covered = vec![false; known.len()];
    let mut report = Vec::new();
    for (src, why) in disagreements {
        match known.iter().position(|(_, covers)| covers(src, &why)) {
            Some(i) => covered[i] = true,
            None => report.push(format!("{src:?}: {why}")),
        }
    }
    for ((what, _), covered) in known.iter().zip(covered) {
        if !covered {
            report.push(format!(
                "known disagreement matching none, remove it: {what}"
            ));
        }
    }
    assert!(report.is_empty(), "{}", report.join("\n"));
}

/// `src` as a script: the prelude after any `#!` line, as q reads `#!`
/// only on the first line.
fn with_prelude(src: &str, prelude: &str) -> String {
    let head = if src.starts_with("#!") {
        src.find('\n').map_or(src.len(), |i| i + 1)
    } else {
        0
    };
    format!("{}{prelude}{}", &src[..head], &src[head..])
}
