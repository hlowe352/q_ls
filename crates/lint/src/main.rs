//! `q-lint [--fix | --fix-unsafe] [--diff] [path]`: lints every `.q` file
//! under `path` (default `.`), skipping what `.gitignore` ignores, each by
//! the nearest `.q-lint.toml` above it. Prints `file:line:column:
//! level[rule]: message` (line and column from 1, the column in chars) and
//! exits 1 if any finding is a warning or an error, 2 if it can't read a
//! config or finds no `.q` file.
//!
//! `--fix` first applies each fix that leaves the code doing what it did
//! ([`q_lint::fix`]), `--fix-unsafe` the others too, and then reports what
//! is left; `--diff` instead prints the fixes as a diff, and exits 1 if
//! there are any or a warning or error would be left.

use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};

use q_lint::{Config, Finding, Level, lint};

/// What to do with fixes.
#[derive(Default)]
struct Fixing {
    /// Apply them: `None` to only lint, `Some(risky)` to fix, unsafe fixes too if `risky`.
    apply: Option<bool>,
    /// Print them as a diff, not writing them.
    diff: bool,
}

fn main() {
    let mut fixing = Fixing::default();
    let mut paths = Vec::new();
    for arg in std::env::args().skip(1) {
        match arg.as_str() {
            "--fix" => fixing.apply = Some(fixing.apply.unwrap_or(false)),
            "--fix-unsafe" => fixing.apply = Some(true),
            "--diff" => fixing.diff = true,
            _ => paths.push(arg),
        }
    }
    let path = match paths.as_slice() {
        [] => ".",
        [path] if !path.starts_with("--") => path.as_str(),
        _ => {
            eprintln!("usage: q-lint [--fix | --fix-unsafe] [--diff] [path]");
            std::process::exit(2);
        }
    };
    if fixing.diff && fixing.apply.is_none() {
        fixing.apply = Some(false);
    }
    match run(Path::new(path), &fixing) {
        Ok(failed) => std::process::exit(i32::from(failed)),
        Err(e) => {
            eprintln!("q-lint: {e}");
            std::process::exit(2);
        }
    }
}

/// Lint the `.q` files under `path`, fixing them as `fixing` says, printing
/// each finding left; whether any is a warning or an error.
fn run(path: &Path, fixing: &Fixing) -> Result<bool, String> {
    // `.gitignore` applies outside a git repository too.
    // A file, not a link to one: a link below `path` (one it names itself
    // is read) could lead anywhere.
    let files: Vec<PathBuf> = ignore::WalkBuilder::new(path)
        .require_git(false)
        .build()
        .flatten()
        .filter(|e| {
            e.file_type().is_some_and(|t| t.is_file()) || (e.depth() == 0 && e.path().is_file())
        })
        .map(ignore::DirEntry::into_path)
        .filter(|p| p.extension().is_some_and(|e| e == "q"))
        .collect();
    if files.is_empty() {
        return Err(format!("{}: no .q file", path.display()));
    }
    let mut configs = HashMap::new();
    let mut out = std::io::stdout().lock();
    let mut failed = false;
    for file in files {
        let text =
            std::fs::read_to_string(&file).map_err(|e| format!("{}: {e}", file.display()))?;
        let config = config_for(&file, &mut configs)?;
        let text = match fixing.apply {
            Some(risky) => {
                let fixed = q_lint::fix(&text, config, risky);
                if fixing.diff {
                    let diff = similar::TextDiff::from_lines(&text, &fixed);
                    let name = file.display().to_string();
                    let _ = write!(out, "{}", diff.unified_diff().header(&name, &name));
                    failed |= fixed != text || lint(&fixed, config).iter().any(fails);
                    continue;
                }
                if fixed != text {
                    std::fs::write(&file, &fixed)
                        .map_err(|e| format!("{}: {e}", file.display()))?;
                }
                fixed
            }
            None => text,
        };
        let line_starts: Vec<usize> = std::iter::once(0)
            .chain(text.match_indices('\n').map(|(i, _)| i + 1))
            .collect();
        for finding in lint(&text, config) {
            let start = usize::from(finding.range.start());
            let line = line_starts.partition_point(|&s| s <= start);
            let column = text[line_starts[line - 1]..start].chars().count() + 1;
            let level = match finding.level {
                Level::Error => "error",
                Level::Warning => "warning",
                _ => "hint",
            };
            failed |= fails(&finding);
            // A reader that stops early (`| head`) is no error.
            let _ = writeln!(
                out,
                "{}:{line}:{column}: {level}[{}]: {}",
                file.display(),
                finding.rule,
                finding.message
            );
        }
    }
    Ok(failed)
}

/// Does `finding` fail the run: is it a warning or an error?
fn fails(finding: &Finding) -> bool {
    matches!(finding.level, Level::Warning | Level::Error)
}

/// The config of the nearest `.q-lint.toml` above `file` (above the
/// current directory too), or the default, read once per directory.
fn config_for<'a>(
    file: &Path,
    configs: &'a mut HashMap<PathBuf, Config>,
) -> Result<&'a Config, String> {
    let absolute = std::path::absolute(file).map_err(|e| format!("{}: {e}", file.display()))?;
    let dir = absolute.parent().unwrap_or(Path::new("")).to_path_buf();
    if !configs.contains_key(&dir) {
        let found = dir
            .ancestors()
            .map(|d| d.join(".q-lint.toml"))
            .find(|p| p.is_file());
        let config = match found {
            Some(path) => {
                let text = std::fs::read_to_string(&path)
                    .map_err(|e| format!("{}: {e}", path.display()))?;
                Config::parse(&text).map_err(|e| format!("{}: {e}", path.display()))?
            }
            None => Config::default(),
        };
        configs.insert(dir.clone(), config);
    }
    Ok(&configs[&dir])
}
