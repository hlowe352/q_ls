//! `q-lint [path]`: lints every `.q` file under `path` (default `.`),
//! skipping what `.gitignore` ignores, each by the nearest `.q-lint.toml`
//! above it. Prints `file:line:column: level[rule]: message` (line and
//! column from 1, the column in chars) and exits 1 if any finding is a
//! warning or an error, 2 if it can't read a config or finds no `.q` file.

use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};

use q_lint::{Config, Level, lint};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let path = match args.as_slice() {
        [] => ".",
        [path] => path.as_str(),
        _ => {
            eprintln!("usage: q-lint [path]");
            std::process::exit(2);
        }
    };
    match run(Path::new(path)) {
        Ok(failed) => std::process::exit(i32::from(failed)),
        Err(e) => {
            eprintln!("q-lint: {e}");
            std::process::exit(2);
        }
    }
}

/// Lint the `.q` files under `path`, printing each finding; whether any is
/// a warning or an error.
fn run(path: &Path) -> Result<bool, String> {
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
            failed |= matches!(finding.level, Level::Warning | Level::Error);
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
