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
                let stderr = String::from_utf8_lossy(&out.stderr);
                match (out.status.success(), signal(&stderr, &source)) {
                    (false, Some(signal)) => println!("q: signals {signal}"),
                    (ok, _) => {
                        let verdict = if ok { "runs it" } else { "fails" };
                        let stdout = String::from_utf8_lossy(&out.stdout);
                        print!("q: {verdict}\n{stdout}{stderr}");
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

/// Where q says it signalled in `source`, as `'length at 2:6`, from
/// its error output: the error (`'length`), then a frame per call, each a
/// file's line (`  [2]  /tmp/q_1.q:2: b:1 2+1 2 3`) or a lambda's text,
/// with a line of just `^` under the column. The frame read is the first
/// that is a whole line of `source`, as a lambda's or a loaded file's
/// frame isn't. `None` if there is none.
fn signal(stderr: &str, source: &str) -> Option<String> {
    let lines: Vec<&str> = stderr.lines().collect();
    let error = lines.first()?.strip_prefix('\'')?;
    // q 5 stamps the error with the time: `'2026.12.06T18:19:04.349 length`.
    let error = match error.split_once(' ') {
        Some((stamp, rest)) if stamp.len() == 23 && stamp.as_bytes()[10] == b'T' => rest,
        _ => error,
    };
    let source: Vec<&str> = source.lines().collect();
    lines.windows(2).find_map(|pair| {
        let [frame, under] = pair else { return None };
        let (line, text) = frame.split_once(".q:")?.1.split_once(": ")?;
        let whole = source.get(line.parse::<usize>().ok()?.checked_sub(1)?)?;
        let caret = under
            .find('^')
            .filter(|&i| under[..i].trim().is_empty() && under[i + 1..].trim().is_empty())?;
        let before = text.get(..caret.checked_sub(frame.len() - text.len())?)?;
        (whole.trim_end() == text.trim_end())
            .then(|| format!("'{error} at {line}:{}", before.chars().count() + 1))
    })
}

#[cfg(test)]
mod tests {
    /// Source, q's error output for it (where the script was
    /// `/tmp/q_1.q`), and the signal read from it.
    const CASES: &[(&str, &str, Option<&str>)] = &[
        (
            "a:1\nb:1 2+1 2 3",
            "'length\n  [2]  /tmp/q_1.q:2: b:1 2+1 2 3\n                          ^\n",
            Some("'length at 2:6"),
        ),
        (
            "a:1\né:1",
            "'2026.12.06T18:19:04.349 char\n  [2]  /tmp/q_1.q:2: é:1\n                     ^\n",
            Some("'char at 2:1"),
        ),
        // A lambda's frame is its own text: the call's line is read.
        (
            "a:1;f:{x+`a}\nf 1",
            "'type\n  [1]  /tmp/q_1.q:1: f:{x+`a}\n                        ^\n  [0]  /tmp/q_1.q:2: f 1\n                     ^\n",
            Some("'type at 2:1"),
        ),
        // A loaded file's frame is its own line: the `\l` line is read.
        (
            "\\l lib.q",
            "'length\n  [3]  /tmp/lib.q:3: z:1 2+1 2 3\n                         ^\n  [0]  /tmp/q_1.q:1: \\l lib.q\n                     ^\n",
            Some("'length at 1:1"),
        ),
        // Only a line of just `^` is a caret: not the source's `^`.
        (
            "b:0^1 2+1 2 3",
            "'length\n  [1]  /tmp/q_1.q:1: b:0^1 2+1 2 3\n",
            None,
        ),
        ("'my error", "'my error\n", None),
        ("", "1 2 3\n", None),
    ];

    #[test]
    fn signal() {
        for (source, stderr, want) in CASES {
            assert_eq!(
                super::signal(stderr, source).as_deref(),
                *want,
                "{source:?}"
            );
        }
    }
}
