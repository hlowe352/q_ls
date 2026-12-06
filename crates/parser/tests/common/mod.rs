//! The script oracle, which the test files with multi-line tables share.
//! `q_oracle` compares one statement per line with q's `parse`, so it never
//! sees the rules only a whole script shows: a column-0 line ending a
//! statement, query or bracket, block comments, and the `\` terminator.
//! This runs each multi-line source as a q script instead.

use std::ops::Range;
use std::path::Path;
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

/// Check q's verdict on the script `src` against q-ls's errors. q must run
/// a script q-ls finds no error in. For one with an error, q must run the
/// text before the top-level statement holding the first, and signal on
/// the text up to that statement's end. Reading the line q names instead is
/// unreliable: for a statement over several lines, q names neither its
/// first line nor always its last.
fn script_agrees(q: &Path, src: &str) -> Result<(), String> {
    let limit = Duration::from_secs(10);
    // q's error output if it signals.
    let signals = |script: &str| match q_test_support::run_script(q, script, limit) {
        None => Err(format!("q still runs after {} s", limit.as_secs())),
        Some(out) if out.status.success() => Ok(None),
        Some(out) => Ok(Some(String::from_utf8_lossy(&out.stderr).into_owned())),
    };
    match first_error_statement(src) {
        None => match signals(src)? {
            None => Ok(()),
            Some(output) => Err(format!("q-ls finds no error, q signals: {output}")),
        },
        Some(statement) => {
            if let Some(output) = signals(&src[..statement.start])? {
                return Err(format!(
                    "q signals before the statement q-ls finds an error in: {output}"
                ));
            }
            match signals(&src[..statement.end])? {
                Some(_) => Ok(()),
                None => Err("q-ls finds an error, q runs its statement".to_string()),
            }
        }
    }
}

/// Check q's verdict on each of `sources` with more than one line against
/// q-ls's errors (see `script_agrees`), in a scratch directory. Skipped
/// without a q binary.
pub fn script_oracle<'a>(sources: impl IntoIterator<Item = &'a str>) {
    let Some(q) = q_test_support::q_bin() else {
        eprintln!("skipping: no q binary (set Q_BIN)");
        return;
    };
    let dir = std::env::temp_dir().join(format!("q_script_oracle_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let prelude = prelude(&dir);
    let mut failures = Vec::new();
    for src in sources.into_iter().filter(|s| s.contains('\n')) {
        // q reads `#!` only on the first line, so the prelude goes after it.
        let head = if src.starts_with("#!") {
            src.find('\n').map_or(src.len(), |i| i + 1)
        } else {
            0
        };
        let script = format!("{}{prelude}{}", &src[..head], &src[head..]);
        if let Err(why) = script_agrees(&q, &script) {
            failures.push(format!("{src:?}: {why}"));
        }
    }
    std::fs::remove_dir_all(&dir).unwrap();
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
