//! `q-ls check [path]`: the diagnostics an editor would show for every `.q`
//! file under `path`, for tools without one (CI, a pre-commit hook, an
//! agent). `path`'s root is indexed as the server indexes a workspace
//! folder: its nearest git root (else its directory), each file with the
//! nearest `.q-ls.json` above it.

use std::io;
use std::path::Path;

use tower_lsp_server::ls_types::DiagnosticSeverity;

use crate::config::Configs;
use crate::diagnostics::compute_diagnostics;
use crate::scan::{root_for, scan};
use crate::workspace_index::{WorkspaceIndex, file_path};

/// Each diagnostic of the `.q` files under `path`, as
/// `file:line:column: severity: message` in file and line order: the
/// file relative to the current directory, line and column from 1 (in
/// UTF-16 units, as an editor counts), and whether any is an error or a
/// warning rather than a hint. Each config's load status goes to stderr.
///
/// # Errors
///
/// When `path` or the current directory can't be read, or `path` holds
/// no indexed `.q` file (none, or all ignored).
pub fn check(path: &Path) -> io::Result<(Vec<String>, bool)> {
    let path = path.canonicalize()?;
    let cwd = std::env::current_dir()?.canonicalize()?;
    let dir = if path.is_file() { path.parent() } else { None };
    let root = root_for(dir.unwrap_or(&path));
    let (found, dirs) = scan(&root, vec![]);
    let mut configs = Configs::default();
    for dir in dirs {
        eprintln!("{}", configs.load(&dir));
    }
    let mut index = WorkspaceIndex::default();
    for (uri, doc) in found {
        index.insert(uri, doc);
    }
    let mut files: Vec<_> = index
        .files()
        .filter_map(|(uri, doc)| Some((file_path(uri)?, doc)))
        .filter(|(file, _)| file.starts_with(&path))
        .collect();
    if files.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "no indexed .q file",
        ));
    }
    files.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    let (mut lines, mut failed) = (Vec::new(), false);
    for (file, doc) in files {
        let shown = file.strip_prefix(&cwd).unwrap_or(&file).display();
        let mut diagnostics = compute_diagnostics(doc, &index, configs.of(&file));
        diagnostics.sort_by_key(|d| (d.range.start.line, d.range.start.character));
        for d in diagnostics {
            failed |= d.severity != Some(DiagnosticSeverity::HINT);
            let severity = match d.severity {
                Some(DiagnosticSeverity::ERROR) => "error",
                Some(DiagnosticSeverity::HINT) => "hint",
                _ => "warning",
            };
            let at = d.range.start;
            let (line, column) = (at.line + 1, at.character + 1);
            lines.push(format!(
                "{shown}:{line}:{column}: {severity}: {}",
                d.message
            ));
        }
    }
    Ok((lines, failed))
}
