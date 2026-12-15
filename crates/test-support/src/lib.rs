//! Running a real q for the oracle tests (`q_oracle`, `binding_oracle`),
//! which are skipped when no q binary is found; and the q fixtures the
//! tests and benchmarks run over.

use std::fmt::Write as _;
use std::io::{Read, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, channel};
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

/// A small deterministic generator (xorshift) for the oracles' random
/// inputs, so a failure reproduces.
pub struct Rng(pub u64);

impl Rng {
    /// A number below `n`.
    // The remainder is below `n`, a `usize`.
    #[allow(clippy::cast_possible_truncation)]
    pub fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n as u64) as usize
    }

    /// One of `items`.
    pub fn pick<'a>(&mut self, items: &[&'a str]) -> &'a str {
        items[self.below(items.len())]
    }

    /// `n` random digits.
    pub fn digits(&mut self, n: usize) -> String {
        (0..n)
            .map(|_| char::from(b"0123456789"[self.below(10)]))
            .collect()
    }
}

/// The error q names on the first line of its error output: `nyi` for q
/// 4.1's `'nyi`, and for q 5's `'2026.12.06T22:24:21.535 nyi`, which
/// stamps it with the time.
#[must_use]
pub fn q_error(output: &str) -> Option<&str> {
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
    let path = script_file(script);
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

/// `script` written to a temporary file of its own, which the caller
/// removes.
fn script_file(script: &str) -> PathBuf {
    static RUN: AtomicUsize = AtomicUsize::new(0);
    let run = RUN.fetch_add(1, Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!("q_test_{}_{run}.q", std::process::id()));
    std::fs::write(&path, script).unwrap();
    path
}

/// Runs scripts with the verdict `run_script` gives, most of them in one
/// long-lived q, the driver, which loads each with a trapped `\l` and so
/// saves q's startup per script. An error stops `\l` at the statement
/// `run_script`'s q stops at, and `exit` and `\\` end the driver as they
/// end that q.
///
/// After each script the driver deletes the root names, and restores the
/// random seed and the directory. Anything else the script changed is
/// state that could leak into the next: a namespace (q can't delete one),
/// a `.z` handler, a built-in namespace's member, a system setting (`\d`,
/// `\t`, `\p`, ...). Then the driver is replaced by a fresh q, and the
/// script is rerun by `run_script`, as a timer, an open port or an exit
/// handler change how q ends. So is a script the driver doesn't answer,
/// as when it times out or ends q. q can't list the environment, so a
/// script that names `setenv` runs by `run_script` alone. A fresh driver
/// every `FRESH_EVERY` scripts bounds any state the check can't see, such
/// as an open file.
///
/// Unlike `run_script`'s q, the driver's has no script name: a script
/// that reads `.z.f` or `.z.X` can see the difference.
pub struct Session {
    q: PathBuf,
    driver: Option<Driver>,
    runs: usize,
}

/// How many scripts one driver runs at most.
const FRESH_EVERY: usize = 256;

impl Session {
    #[must_use]
    pub fn new(q: &Path) -> Self {
        Self {
            q: q.to_owned(),
            driver: None,
            runs: 0,
        }
    }

    /// Run `script` as `run_script` does: `Ok` if q runs it to its end,
    /// else q's error output (the error, then where it signalled); `None`
    /// if it runs past `limit`.
    ///
    /// # Panics
    /// If the temporary script can't be written or q can't be started.
    pub fn run(&mut self, script: &str, limit: Duration) -> Option<Result<(), String>> {
        if self.runs.is_multiple_of(FRESH_EVERY) {
            self.driver = None;
        }
        self.runs += 1;
        if !script.contains("setenv") {
            let driver = self.driver.get_or_insert_with(|| Driver::start(&self.q));
            if let Some(verdict) = driver.run(script, limit) {
                return Some(verdict);
            }
            self.driver = None;
        }
        run_script(&self.q, script, limit).map(|out| {
            if out.status.success() {
                Ok(())
            } else {
                Err(String::from_utf8_lossy(&out.stderr).into_owned())
            }
        })
    }
}

/// A q reading `Session`'s commands on stdin, and its stdout as read.
struct Driver {
    child: Child,
    stdin: ChildStdin,
    stdout: Receiver<Vec<u8>>,
}

/// The line before and after each reply of the driver.
const START: &str = "\nq-test-support driver start\n";
const END: &str = "q-test-support driver end\n";

/// The driver's definitions, one statement a line, as q reads stdin by
/// line, after `.qts.start` and `.qts.end` (`START` and `END`).
/// `.qts.run` loads a script and replies, between `START` and `END`,
/// `clean` or `dirty`, then the script's error and backtrace if it
/// signals. The state compared is the root, each namespace (the driver's
/// too, but its snapshot) and the system settings; the trap and backtrace
/// functions are the driver's copies, as a script may change `.Q`. Once
/// loaded, the driver replies `clean`.
const DRIVER: &str = r#".qts.trp:.Q.trp;.qts.sbt:.Q.sbt;.qts.seed:system"S";.qts.cd:system"cd"
.qts.state:{n:(1_key`)except`qts;(get`.;n!{get` sv`,x}each n;`clean _ get`.qts;system each enlist each"cCPeoptTWgzdsE")}
.qts.reset:{delete from`.;system"S ",string .qts.seed;system"cd ",.qts.cd}
.qts.reply:{-1 .qts.start,x,"\n",y,.qts.end}
.qts.run:{e:.qts.trp[{system"l ",x;""};x;{"'",x,"\n",.qts.sbt y}];.qts.reset[];.qts.reply[$[.qts.clean~.qts.state[];"clean";"dirty"];e]}
.qts.reset[];.qts.clean:.qts.state[];.qts.reply["clean";""];
"#;

impl Driver {
    fn start(q: &Path) -> Self {
        let mut child = Command::new(q)
            .arg("-q")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("run q");
        let mut stdin = child.stdin.take().unwrap();
        let markers = format!(
            ".qts.start:{};.qts.end:{}\n",
            qstr(START),
            qstr(END.trim_end())
        );
        stdin.write_all((markers + DRIVER).as_bytes()).unwrap();
        // Read as q writes, so a full pipe can't stall it.
        let mut pipe = child.stdout.take().unwrap();
        let (send, stdout) = channel();
        std::thread::spawn(move || {
            let mut buf = vec![0; 1 << 16];
            while let Ok(n @ 1..) = pipe.read(&mut buf)
                && send.send(buf[..n].to_vec()).is_ok()
            {}
        });
        let driver = Self {
            child,
            stdin,
            stdout,
        };
        let loaded = driver.reply(Duration::from_secs(60));
        assert_eq!(
            loaded.as_deref(),
            Some("clean\n"),
            "q didn't load the driver"
        );
        driver
    }

    /// `script`'s verdict, or `None` if the driver doesn't answer by
    /// `limit` or the script left it dirty.
    fn run(&mut self, script: &str, limit: Duration) -> Option<Result<(), String>> {
        let path = script_file(script);
        let path_text = path.to_str().unwrap();
        let command = format!(".qts.run {};\n", qstr(path_text));
        let reply = self
            .stdin
            .write_all(command.as_bytes())
            .ok()
            .and_then(|()| self.reply(limit));
        std::fs::remove_file(&path).unwrap();
        let reply = reply?;
        let (state, error) = reply.split_once('\n')?;
        (state == "clean").then(|| {
            if error.is_empty() {
                Ok(())
            } else {
                // The backtrace up to the driver's `\l`, as q prints it.
                let load = format!("]  \\l {path_text}");
                Err(error
                    .lines()
                    .take_while(|line| !line.ends_with(&load))
                    .flat_map(|line| [line, "\n"])
                    .collect())
            }
        })
    }

    /// The text between the start and end markers of the driver's next
    /// reply, or `None` if it ends or doesn't reply by `limit`.
    fn reply(&self, limit: Duration) -> Option<String> {
        let deadline = Instant::now() + limit;
        let mut out = Vec::new();
        while !out.ends_with(END.as_bytes()) {
            let wait = deadline.saturating_duration_since(Instant::now());
            out.extend(self.stdout.recv_timeout(wait).ok()?);
        }
        let out = String::from_utf8_lossy(&out[..out.len() - END.len()]).into_owned();
        Some(out[out.rfind(START)? + START.len()..].to_owned())
    }
}

impl Drop for Driver {
    fn drop(&mut self) {
        // It may have ended already.
        self.child.kill().ok();
        self.child.wait().ok();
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

/// Strip test markers from `case`: `«` marks the cursor and each `»` an
/// expected site. Returns `(source, cursor, sites)` as byte offsets.
#[must_use]
pub fn markers(case: &str) -> (String, usize, Vec<usize>) {
    let mut src = String::new();
    let (mut cursor, mut sites) = (0, Vec::new());
    for c in case.chars() {
        match c {
            '«' => cursor = src.len(),
            '»' => sites.push(src.len()),
            _ => src.push(c),
        }
    }
    (src, cursor, sites)
}

#[cfg(test)]
mod tests {
    use super::Rng;

    /// The generator stays below its bound, makes the digits asked for, and
    /// repeats from a seed, so an oracle's failure reproduces.
    #[test]
    fn rng() {
        let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
        assert!((0..1000).all(|_| rng.below(7) < 7));
        let digits = rng.digits(12);
        assert!(digits.len() == 12 && digits.bytes().all(|b| b.is_ascii_digit()));
        let again = |seed| Rng(seed).digits(8);
        assert_eq!(again(1), again(1));
        assert_ne!(again(1), again(2));
    }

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

    /// `Session` where there is no q, as in CI: `fake_q.sh` in q's place
    /// answers as the driver does, running each script with sh. A verdict
    /// from the driver, its error cut at the driver's `\l` frame, a dirty
    /// driver's script rerun alone, a driver that ends, a script naming
    /// `setenv` (never sent to the driver), and one past the limit.
    #[test]
    fn session_without_q() {
        let fake = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fake_q.sh");
        let mut session = super::Session::new(&fake);
        let limit = std::time::Duration::from_secs(30);
        let mut run = |script| session.run(script, limit);
        let signals = |output: &str| Some(Err(output.to_owned()));
        assert_eq!(run("exit 0"), Some(Ok(())));
        let frames = r#"printf "'boom\n  [2]  x\n  [1]  \\l %s\n  [0]  y\n" "$0"; exit 1"#;
        assert_eq!(run(frames), signals("'boom\n  [2]  x\n"));
        assert_eq!(run("echo alone >&2; exit 2"), signals("alone\n"));
        assert_eq!(run("echo alone >&2; exit 3"), signals("alone\n"));
        assert_eq!(run("# setenv\necho alone >&2; exit 1"), signals("alone\n"));
        assert_eq!(run("# setenv\nexit 0"), Some(Ok(())));
        let past = std::time::Duration::from_millis(200);
        assert_eq!(session.run("sleep 5", past), None);
        assert_eq!(session.run("exit 0", limit), Some(Ok(())));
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

    /// `Session` gives `run_script`'s verdicts, in order in one session,
    /// and no script sees what an earlier one left: each `'leak` step
    /// checks for what the step before it changed. Also an error's
    /// backtrace is the script's alone, and the session runs on after a
    /// script that ends q or runs past the limit.
    #[test]
    fn session() {
        // A script, and `Ok` if q runs it, else the error q names, or ""
        // for none. Each is run twice, as a script that leaves no trace
        // must give the same verdict again from the driver it ran in.
        const STEPS: &[(&str, Result<(), &str>)] = &[
            ("a:1\nb:1 2+1 2 3\nc:1", Err("length")),
            ("a", Err("a")),
            ("\\d .ns\nv:1", Ok(())),
            (".ns.v", Err(".ns.v")),
            (".z.pi:{x}", Ok(())),
            ("if[`pi in key .z;'leak]", Ok(())),
            (".Q.leak:1", Ok(())),
            ("if[`leak in key .Q;'leak]", Ok(())),
            ("\\c 10 10", Ok(())),
            ("if[10 10~system\"c\";'leak]", Ok(())),
            ("if[not 12 10 1 90 73~5?100;'leak]", Ok(())),
            ("\\cd /", Ok(())),
            ("if[(enlist\"/\")~system\"cd\";'leak]", Ok(())),
            ("exit 0\n'unreached", Ok(())),
            ("exit 1", Err("")),
            ("\\\\\n'unreached", Ok(())),
            (".qts.leak:1", Ok(())),
            ("if[`leak in key`.qts;'leak]", Ok(())),
            ("`QTS_LEAK setenv\"on\"", Ok(())),
            ("if[count getenv`QTS_LEAK;'leak]", Ok(())),
        ];
        let Some(q) = super::q_bin() else {
            eprintln!("skipping: no q binary (set Q_BIN)");
            return;
        };
        let mut session = super::Session::new(&q);
        let limit = std::time::Duration::from_secs(30);
        for &(script, verdict) in STEPS {
            for _ in 0..2 {
                let got = session.run(script, limit).expect("q ends");
                let named = got
                    .as_ref()
                    .copied()
                    .map_err(|output| super::q_error(output).unwrap_or_default());
                assert_eq!(named, verdict, "{script:?}");
                if let Err(output) = got {
                    assert!(!output.contains(".qts"), "{output}");
                }
            }
        }
        let past = std::time::Duration::from_millis(500);
        assert_eq!(session.run("while[1b]", past), None);
        assert_eq!(session.run("a:1", limit), Some(Ok(())));
    }

    /// `q_error` names q's error in q 4.1's output and in q 5's, which
    /// stamps it with the time, including an error holding a space.
    #[test]
    fn q_error_names_the_error() {
        let cases = [
            ("'nyi\n  [0]  :1\n", Some("nyi")),
            ("'2026.12.06T22:24:21.535 nyi\n", Some("nyi")),
            ("'2026.12.06T23:07:12.787 a b\n", Some("a b")),
            ("'a b\n", Some("a b")),
            ("'2 b\n", Some("2 b")),
            ("no error line\n", None),
        ];
        for (output, error) in cases {
            assert_eq!(super::q_error(output), error, "{output:?}");
        }
    }

    #[test]
    fn qstr_quotes() {
        for (text, literal) in CASES {
            assert_eq!(super::qstr(text), *literal, "{text:?}");
        }
    }
}
