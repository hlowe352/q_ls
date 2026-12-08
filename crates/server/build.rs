//! Records the commit q-ls is built from as `Q_LS_COMMIT`, for
//! `q_ls::VERSION`: a client keeps running the server it started, so a
//! stale one shows only by its commit. A dirty tree is not marked.

use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let root = root.canonicalize().unwrap_or(root);
    let git = |args: &[&str]| {
        let out = Command::new("git")
            .arg("-C")
            .arg(&root)
            .args(args)
            .output()
            .ok()?;
        out.status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
    };
    // Only q-ls's own repository: a copy unpacked inside another has none.
    let ours = git(&["rev-parse", "--show-toplevel"])
        .is_some_and(|top| PathBuf::from(top).canonicalize().ok().as_ref() == Some(&root));
    let commit = ours
        .then(|| git(&["rev-parse", "--short", "HEAD"]))
        .flatten();
    if ours {
        // A commit moves `HEAD` or a branch; git says where they are (a
        // worktree's `HEAD` is not under `.git/`).
        for name in ["HEAD", "refs/heads", "packed-refs"] {
            if let Some(path) = git(&["rev-parse", "--git-path", name]) {
                println!("cargo:rerun-if-changed={}", root.join(path).display());
            }
        }
    }
    let commit = commit.unwrap_or_else(|| "unknown commit".into());
    println!("cargo:rustc-env=Q_LS_COMMIT={commit}");
}
