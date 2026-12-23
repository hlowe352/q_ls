//! `q-ls check [path]`: the diagnostics an editor would show for every `.q`
//! file under `path`, for tools without one (CI, a pre-commit hook, an
//! agent). `path`'s root is indexed as the server indexes a workspace
//! folder: its nearest git root (else its directory), each file with the
//! nearest `.q-ls.json` above it, and the libraries they name with it.

use std::io;
use std::path::Path;

use tower_lsp_server::ls_types::DiagnosticSeverity;

use crate::diagnostics::compute_diagnostics;
use crate::scan::{root_for, scan};
use crate::state::{Scan, State};
use crate::workspace_index::file_path;

/// Each diagnostic of the `.q` files under `path`, as
/// `file:line:column: severity: message` in file and line order: the
/// file relative to the current directory, line and column from 1 (in
/// UTF-16 units, as an editor counts). Each config's load status goes to
/// stderr.
///
/// # Errors
///
/// When `path` or the current directory can't be read, or `path` holds
/// no indexed `.q` file (none, or all ignored).
pub fn check(path: &Path) -> io::Result<Vec<String>> {
    let path = path.canonicalize()?;
    let cwd = std::env::current_dir()?.canonicalize()?;
    let dir = if path.is_file() { path.parent() } else { None };
    let root = root_for(dir.unwrap_or(&path));
    let mut state = State::default();
    let mut scans: Vec<Scan> = state.add_root(root, None).into_iter().collect();
    while let Some(Scan { root, id, skip }) = scans.pop() {
        let (files, configs) = scan(&root, skip);
        // A root scanned again since takes the later scan's files.
        if let Some((statuses, more)) = state.add_indexed(&root, id, files, &configs) {
            for status in statuses {
                eprintln!("{status}");
            }
            scans.extend(more);
        }
    }
    let (index, configs) = (&state.index, &state.configs);
    // A library under `path` that its project ignores is a root of its own,
    // checked by itself.
    let root = state.root_of(&path);
    let mut files: Vec<_> = index
        .files()
        .filter_map(|(uri, doc)| Some((file_path(uri)?, doc)))
        .filter(|(file, _)| file.starts_with(&path) && state.root_of(file) == root)
        .collect();
    if files.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "no indexed .q file",
        ));
    }
    files.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    let mut lines = Vec::new();
    for (file, doc) in files {
        let shown = file.strip_prefix(&cwd).unwrap_or(&file).display();
        let mut diagnostics = compute_diagnostics(doc, index, configs.of(&file));
        diagnostics.sort_by_key(|d| (d.range.start.line, d.range.start.character));
        for d in diagnostics {
            let severity = if d.severity == Some(DiagnosticSeverity::ERROR) {
                "error"
            } else {
                "warning"
            };
            let at = d.range.start;
            let (line, column) = (at.line + 1, at.character + 1);
            lines.push(format!(
                "{shown}:{line}:{column}: {severity}: {}",
                d.message
            ));
        }
    }
    Ok(lines)
}
