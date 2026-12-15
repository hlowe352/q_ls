//! `q-lint` over a directory of q files and configs.

use std::path::{Path, PathBuf};
use std::process::Command;

/// A fresh directory under the target dir holding `files`.
fn dir(name: &str, files: &[(&str, &str)]) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = std::fs::remove_dir_all(&dir);
    for (path, text) in files {
        let path = dir.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    dir
}

/// `q-lint` run in `dir` on `path`: its exit code, stdout and stderr.
fn run(dir: &Path, args: &[&str]) -> (Option<i32>, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_q-lint"))
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    let text = |b: Vec<u8>| String::from_utf8(b).unwrap();
    (out.status.code(), text(out.stdout), text(out.stderr))
}

/// Each file takes the nearest config above it; a hint alone passes.
#[test]
fn lints_each_file_by_its_nearest_config() {
    let d = dir(
        "lint",
        &[
            ("a.q", "f:{a:1;\n  :2; 3}"),
            ("c.q", "1+1"),
            ("sub/b.q", "g:{[p;p] u:1; p}"),
            ("sub/deep/c.q", "h:{[q;q] q}"),
            (
                "sub/.q-lint.toml",
                "[rules]\nunused-local = \"hint\"\nrepeated-param = \"off\"\n\
                 [[rule]]\nid = \"no-p\"\nmessage = \"$X\"\nlevel = \"hint\"\npattern = \"$X\"\n\
                 where.X = { kind = \"param\" }",
            ),
            ("ign.q", "h:{z:1; 2}"),
            (".gitignore", "ign.q\n"),
        ],
    );
    let (code, out, _) = run(&d, &[]);
    let mut lines: Vec<&str> = out.lines().collect();
    lines.sort_unstable();
    assert_eq!(
        lines,
        [
            "./a.q:1:4: warning[unused-local]: local `a` is never used",
            "./a.q:2:7: warning[unreachable]: unreachable: the lambda returns before this",
            "./sub/b.q:1:10: hint[unused-local]: local `u` is never used",
            "./sub/b.q:1:15: hint[no-p]: p",
            "./sub/b.q:1:5: hint[no-p]: p",
            "./sub/b.q:1:7: hint[no-p]: p",
            "./sub/deep/c.q:1:10: hint[no-p]: q",
            "./sub/deep/c.q:1:5: hint[no-p]: q",
            "./sub/deep/c.q:1:7: hint[no-p]: q",
        ]
    );
    assert_eq!(code, Some(1));
    assert_eq!(run(&d, &["sub"]).0, Some(0));
    // From below the config, it still applies.
    assert_eq!(run(&d.join("sub/deep"), &["."]).0, Some(0));
}

/// A rule raised to an error prints as one.
#[test]
fn prints_each_level() {
    let d = dir(
        "lint-error",
        &[
            ("a.q", "{:1; 2}"),
            (".q-lint.toml", "[rules]\nunreachable = \"error\""),
        ],
    );
    let want = "./a.q:1:6: error[unreachable]: unreachable: the lambda returns before this\n";
    assert_eq!(run(&d, &[]), (Some(1), want.to_string(), String::new()));
}

#[test]
fn reports_what_it_cannot_read() {
    let d = dir(
        "lint-bad",
        &[("a.q", "1"), (".q-lint.toml", "[rules]\nnope = \"off\"")],
    );
    let (code, _, err) = run(&d, &[]);
    assert_eq!(code, Some(2));
    assert!(err.contains(".q-lint.toml: no rule `nope`"), "{err}");
    let not_utf8 = dir("lint-not-utf8", &[(".q-lint.toml", "")]);
    std::fs::write(not_utf8.join("a.q"), [0xff]).unwrap();
    let (code, _, err) = run(&not_utf8, &[]);
    assert_eq!(code, Some(2));
    assert!(
        err.contains("a.q: stream did not contain valid UTF-8"),
        "{err}"
    );
    // A link below the path is left alone, as it could lead anywhere.
    let outside = dir("lint-outside", &[("x.q", "f:{a:1;2}")]);
    let linked = dir("lint-linked", &[("a.q", "1")]);
    std::os::unix::fs::symlink(outside.join("x.q"), linked.join("x.q")).unwrap();
    assert_eq!(run(&linked, &[]), (Some(0), String::new(), String::new()));
    let (code, out, _) = run(&linked, &["../lint-outside/x.q"]); // ...unless named
    assert_eq!((code, out.contains("local `a`")), (Some(1), true));
    let binary = dir("lint-binary", &[("a.q", "1")]);
    std::fs::write(binary.join(".q-lint.toml"), [0xff]).unwrap();
    let (code, _, err) = run(&binary, &[]);
    assert_eq!(code, Some(2));
    assert!(
        err.contains(".q-lint.toml: stream did not contain valid UTF-8"),
        "{err}"
    );
    let empty = dir("lint-empty", &[("a.txt", "")]);
    let (code, _, err) = run(&empty, &[]);
    assert_eq!((code, err.as_str()), (Some(2), "q-lint: .: no .q file\n"));
    assert_eq!(run(&empty, &["a", "b"]).0, Some(2));
}

/// `--diff` shows the fixes, `--fix` writes the safe ones, and
/// `--fix-unsafe` the rest; each reports what is left.
#[test]
fn fixes_files() {
    let d = dir(
        "lint-fix",
        &[("a.q", "f:{a:g x; 2}\n"), ("b.q", "h:{:1; 2}\n")],
    );
    let read = |f: &str| std::fs::read_to_string(d.join(f)).unwrap();
    let (code, out, _) = run(&d, &["--diff"]);
    assert_eq!(code, Some(1));
    assert!(out.contains("-f:{a:g x; 2}\n+f:{g x; 2}"), "{out}");
    assert_eq!(read("a.q"), "f:{a:g x; 2}\n");
    let (code, out, _) = run(&d, &["--fix"]);
    assert_eq!(
        (read("a.q"), read("b.q")),
        ("f:{g x; 2}\n".into(), "h:{:1; 2}\n".into())
    );
    assert_eq!(code, Some(1));
    assert_eq!(
        out,
        "./b.q:1:8: warning[unreachable]: unreachable: the lambda returns before this\n"
    );
    // No safe fix, but the finding is still there.
    assert_eq!(
        run(&d, &["--diff"]),
        (Some(1), String::new(), String::new())
    );
    assert_eq!(run(&d, &["--fix-unsafe", "--diff"]).0, Some(1));
    assert_eq!(
        run(&d, &["--fix-unsafe"]),
        (Some(0), String::new(), String::new())
    );
    assert_eq!(read("b.q"), "h:{:1}\n");
    assert_eq!(
        run(&d, &["--diff"]),
        (Some(0), String::new(), String::new())
    );
    // A file it can't write.
    std::fs::write(d.join("c.q"), "f:{a:g x; 2}\n").unwrap();
    let mut perms = std::fs::metadata(d.join("c.q")).unwrap().permissions();
    perms.set_readonly(true);
    std::fs::set_permissions(d.join("c.q"), perms).unwrap();
    let (code, _, err) = run(&d, &["--fix"]);
    assert_eq!(code, Some(2));
    assert!(err.contains("c.q: "), "{err}");
    assert_eq!(run(&d, &["--fix", "a", "b"]).0, Some(2));
    assert_eq!(run(&d, &["--frobnicate"]).0, Some(2));
}
