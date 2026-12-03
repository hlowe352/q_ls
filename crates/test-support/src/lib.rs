//! Running a real q for the oracle tests (`q_oracle`, `binding_oracle`),
//! which are skipped when no q binary is found; and the q fixtures the
//! tests and benchmarks run over.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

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

    #[test]
    fn qstr_quotes() {
        for (text, literal) in CASES {
            assert_eq!(super::qstr(text), *literal, "{text:?}");
        }
    }
}
