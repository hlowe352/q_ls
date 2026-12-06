//! Running a real q for the oracle tests (`q_oracle`, `binding_oracle`),
//! which are skipped when no q binary is found; and the q fixtures the
//! tests and benchmarks run over.

use std::fmt::Write as _;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

/// `s` as a q string literal: `a"b` gives `"a\"b"`, and a control char
/// other than `\n` `\r` `\t` an octal escape (`\001`), as q rejects most raw.
#[must_use]
pub fn qstr(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' | '\\' => out.extend(['\\', c]),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c < ' ' => write!(out, "\\{:03o}", u32::from(c)).unwrap(),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// The q binary: `$Q_BIN`, else `~/.kx/bin/q`, if it exists.
#[must_use]
pub fn q_bin() -> Option<PathBuf> {
    std::env::var_os("Q_BIN")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| Path::new(&h).join(".kx/bin/q")))
        .filter(|p| p.is_file())
}

/// Run `script` as a q script and return its stdout.
///
/// # Errors
/// If q stops before the end of the script (a q error), with its output,
/// or runs for a minute.
///
/// # Panics
/// If the temporary script can't be written or q can't be started.
pub fn run_q(q: &Path, script: &str) -> Result<String, String> {
    const DONE: &str = "q-test-support: done";
    let script = format!("{script}\n-1 \"{DONE}\";\nexit 0\n");
    let out = run_script(q, &script, Duration::from_secs(60)).ok_or("q ran for a minute")?;
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    match stdout.strip_suffix(&format!("{DONE}\n")) {
        Some(body) => Ok(body.to_string()),
        None => Err(format!("{stdout}{}", String::from_utf8_lossy(&out.stderr))),
    }
}

/// Run `script` as a q script with stdin closed, so q exits at its end, or
/// with status 1 where it signals. `None` if q runs past `limit`, when it
/// is killed. A process q starts and leaves running holds its output
/// open, so the result waits for that process too, unless q was killed.
///
/// # Panics
/// If the temporary script can't be written or q can't be started.
#[must_use]
pub fn run_script(q: &Path, script: &str, limit: Duration) -> Option<Output> {
    static RUN: AtomicUsize = AtomicUsize::new(0);
    let run = RUN.fetch_add(1, Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!("q_test_{}_{run}.q", std::process::id()));
    std::fs::write(&path, script).unwrap();
    let mut child = Command::new(q)
        .arg(&path)
        .arg("-q")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("run q");
    // Drain each pipe as q writes, so a full one can't stall it.
    let drain = |mut pipe: Box<dyn Read + Send>| {
        std::thread::spawn(move || {
            let mut out = Vec::new();
            pipe.read_to_end(&mut out).unwrap();
            out
        })
    };
    let stdout = drain(Box::new(child.stdout.take().unwrap()));
    let stderr = drain(Box::new(child.stderr.take().unwrap()));
    let start = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break Some(status);
        }
        if start.elapsed() > limit {
            child.kill().unwrap();
            child.wait().unwrap();
            break None;
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    std::fs::remove_file(&path).unwrap();
    // After a kill, the readers are left to whatever still holds the pipes.
    Some(Output {
        status: status?,
        stdout: stdout.join().unwrap(),
        stderr: stderr.join().unwrap(),
    })
}

/// The `.q` files of a fixture directory in `crates/parser/tests/data`
/// (`real_q`, `corpus`) as (file name, text), sorted by name. Any other file
/// there, such as a README, is not a fixture.
///
/// # Panics
///
/// If the fixtures can't be read.
#[must_use]
pub fn fixtures(dir: &str) -> Vec<(String, String)> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../parser/tests/data")
        .join(dir);
    let mut files: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "q"))
        .map(|p| {
            let name = p.file_name().unwrap().to_string_lossy().into_owned();
            (name, std::fs::read_to_string(&p).unwrap())
        })
        .collect();
    files.sort();
    files
}

/// The texts of the real q fixtures, `real_q`, by file name.
#[must_use]
pub fn real_q() -> Vec<String> {
    fixtures("real_q")
        .into_iter()
        .map(|(_, text)| text)
        .collect()
}

#[cfg(test)]
mod tests {
    /// Text, and the q string literal that reads back as it.
    const CASES: &[(&str, &str)] = &[
        ("", r#""""#),
        ("a b", r#""a b""#),
        ("a\"b", r#""a\"b""#),
        ("a\\b", r#""a\\b""#),
        ("\n\r\t", r#""\n\r\t""#),
        ("\u{0}\u{1}\u{c}\u{1f}", r#""\000\001\014\037""#),
        ("é", r#""é""#),
    ];

    /// `run_script`'s outcomes without q: `sh` in q's place runs the
    /// script just as well (`sh script -q`). Its status and both outputs,
    /// stdin closed, the `-q` after the script, more output than a pipe
    /// holds, output from a process left running, and a run past the
    /// limit.
    #[test]
    fn run_script() {
        let sh = std::path::Path::new("/bin/sh");
        let run = |script, limit| {
            let out = super::run_script(sh, script, limit)?;
            let text = |bytes| String::from_utf8(bytes).unwrap();
            Some((out.status.code(), text(out.stdout), text(out.stderr)))
        };
        // Generous, so a loaded runner can't cut a script that ends.
        let ends = |script| run(script, std::time::Duration::from_secs(30));
        let ok = |out: &str| Some((Some(0), out.to_owned(), String::new()));
        assert_eq!(
            ends("echo a; echo b >&2; exit 1"),
            Some((Some(1), "a\n".to_owned(), "b\n".to_owned()))
        );
        assert_eq!(ends("cat"), ok(""));
        assert_eq!(ends("echo \"$1\""), ok("-q\n"));
        assert_eq!(
            ends("head -c 1000000 /dev/zero").unwrap().1.len(),
            1_000_000
        );
        assert_eq!(ends("(sleep 0.2; echo late) &"), ok("late\n"));
        let past = std::time::Duration::from_millis(200);
        assert_eq!(run("exec sleep 5", past), None);
    }

    /// What `run_script` relies on q to do with stdin closed: exit at the
    /// script's end, with status 1 where it signals.
    #[test]
    fn q_exits() {
        let Some(q) = super::q_bin() else {
            eprintln!("skipping: no q binary (set Q_BIN)");
            return;
        };
        let limit = std::time::Duration::from_secs(30);
        let run = |script| super::run_script(&q, script, limit).map(|out| out.status.code());
        assert_eq!(run("a:1\n-1 string a;"), Some(Some(0)));
        assert_eq!(run("a:1\nb:1 2+1 2 3"), Some(Some(1)));
    }

    #[test]
    fn qstr_quotes() {
        for (text, literal) in CASES {
            assert_eq!(super::qstr(text), *literal, "{text:?}");
        }
    }
}
