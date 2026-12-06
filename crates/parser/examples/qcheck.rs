//! Run q source through q and through q-ls, to compare them: whether q
//! runs it or where it signals, and q-ls's errors. `cargo qcheck file.q`,
//! or the source on stdin (`cargo qcheck <<'EOF'`, which needs no
//! escapes). Needs q at `$Q_BIN` or `~/.kx/bin/q`, and runs the source in
//! it: only check code you would run.

mod support;

use std::time::Duration;

/// How long q may run the source before it is stopped.
const LIMIT: Duration = Duration::from_secs(10);

fn main() {
    let Some(q) = q_test_support::q_bin() else {
        eprintln!("no q at $Q_BIN or ~/.kx/bin/q");
        std::process::exit(1);
    };
    for (path, source) in support::sources() {
        if let Some(path) = path {
            println!("=== {path} ===");
        }
        match q_test_support::run_script(&q, &source, LIMIT) {
            None => println!("q: still running after {} s", LIMIT.as_secs()),
            Some(out) => {
                let output =
                    String::from_utf8_lossy(&out.stdout) + String::from_utf8_lossy(&out.stderr);
                match signal(&output) {
                    Some(signal) if !out.status.success() => println!("q: signals {signal}"),
                    _ => {
                        let verdict = if out.status.success() {
                            "runs it"
                        } else {
                            "fails"
                        };
                        print!("q: {verdict}\n{output}");
                    }
                }
            }
        }
        let parse = q_parser::parse(&source);
        let errors: Vec<_> = support::errors(&source, &parse).collect();
        println!("q-ls:{}", if errors.is_empty() { " no errors" } else { "" });
        for error in errors {
            println!("  {error}");
        }
    }
}

/// Where q's output says it signalled, as `'length at 2:7`: an error line
/// (`'length`), then the script's line (`  [2]  /tmp/q_1.q:2: b:1 2+1 2 3`)
/// and a `^` under the column. `None` if the output isn't that.
fn signal(output: &str) -> Option<String> {
    let mut lines = output.lines();
    let error = lines.next()?.strip_prefix('\'')?;
    // q 5 stamps the error with the time: `'2026.12.06T18:19:04.349 length`.
    let error = match error.split_once(' ') {
        Some((stamp, rest)) if stamp.starts_with(|c: char| c.is_ascii_digit()) => rest,
        _ => error,
    };
    let at = lines.next()?;
    let (line, text) = at.split_once(".q:")?.1.split_once(": ")?;
    let caret = lines.next()?.find('^')?;
    let before = text.get(..caret.checked_sub(at.len() - text.len())?)?;
    Some(format!("'{error} at {line}:{}", before.chars().count() + 1))
}

#[cfg(test)]
mod tests {
    /// q's output, and the signal read from it.
    const CASES: &[(&str, Option<&str>)] = &[
        (
            "'length\n  [2]  /tmp/q_1.q:2: b:1 2+1 2 3\n                          ^\n",
            Some("'length at 2:6"),
        ),
        (
            "'2026.12.06T18:19:04.349 char\n  [2]  /tmp/q_1.q:2: é:1\n                     ^\n",
            Some("'char at 2:1"),
        ),
        ("'my error\n", None),
        ("1 2 3\n", None),
    ];

    #[test]
    fn signal() {
        for (output, want) in CASES {
            assert_eq!(super::signal(output).as_deref(), *want, "{output:?}");
        }
    }
}
