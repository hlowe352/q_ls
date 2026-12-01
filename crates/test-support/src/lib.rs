//! Running a real q for the oracle tests (`q_oracle`, `binding_oracle`),
//! which are skipped when no q binary is found; and the real q fixtures
//! the benchmarks run over.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

/// `s` as a q string literal: `a"b` gives `"a\"b"`.
#[must_use]
pub fn qstr(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' | '\\' => out.extend(['\\', c]),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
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
/// If q stops before the end of the script (a q error), with its output.
///
/// # Panics
/// If the temporary script can't be written or q can't be started.
pub fn run_q(q: &Path, script: &str) -> Result<String, String> {
    const DONE: &str = "q-test-support: done";
    static RUN: AtomicUsize = AtomicUsize::new(0);
    let run = RUN.fetch_add(1, Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!("q_test_{}_{run}.q", std::process::id()));
    std::fs::write(&path, format!("{script}\n-1 \"{DONE}\";\nexit 0\n")).unwrap();
    let out = Command::new(q)
        .arg(&path)
        .arg("-q")
        .stdin(Stdio::null())
        .output()
        .expect("run q");
    std::fs::remove_file(&path).unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    match stdout.strip_suffix(&format!("{DONE}\n")) {
        Some(body) => Ok(body.to_string()),
        None => Err(format!("{stdout}{}", String::from_utf8_lossy(&out.stderr))),
    }
}

/// The real q fixtures (`crates/parser/tests/data/real_q`), by file name.
///
/// # Panics
///
/// If the fixtures can't be read.
#[must_use]
pub fn real_q() -> Vec<String> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../parser/tests/data/real_q");
    let mut paths: Vec<PathBuf> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    paths.sort();
    paths
        .iter()
        .map(|p| std::fs::read_to_string(p).unwrap())
        .collect()
}
