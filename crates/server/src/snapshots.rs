//! What the binder and document symbols make of every fixture file, checked
//! against `tests/data/snapshots`, so a refactor can't change behaviour
//! unseen. `UPDATE_SNAPSHOTS=1 cargo test -p q-ls snapshots` rewrites them.

use std::fmt::Write as _;
use std::path::Path;

use tower_lsp_server::ls_types::DocumentSymbol;

use crate::binder::{Role, Symbol};
use crate::document::Document;

/// Every name (position, role, symbol, `*` if its value dot-signals), then
/// the document symbols as an indented tree.
fn render(doc: &Document) -> String {
    let mut out = String::new();
    let bindings = doc.bindings();
    for name in bindings.names() {
        let at = doc.position_of(name.range.start().into());
        let role = match name.role {
            Role::Use => 'u',
            Role::Param => 'p',
            Role::Declare => 'd',
            Role::Amend => 'a',
        };
        let symbol = match &name.symbol {
            Symbol::Global(q) => q.to_string(),
            Symbol::Local { lambda, name } => format!("{name}@{lambda}"),
        };
        let dot = if bindings.dot_signals(name.range.start().into()) {
            " *"
        } else {
            ""
        };
        let _ = writeln!(
            out,
            "{}:{} {role} {symbol}{dot}",
            at.line + 1,
            at.character + 1
        );
    }
    out.push_str("--\n");
    tree(&mut out, &crate::symbols::document_symbols(doc), 0);
    out
}

/// `syms` as an indented tree: name, kind, range.
fn tree(out: &mut String, syms: &[DocumentSymbol], depth: usize) {
    for s in syms {
        let r = s.range;
        let _ = writeln!(
            out,
            "{:depth$}{} {:?} {}:{}-{}:{}",
            "",
            s.name,
            s.kind,
            r.start.line + 1,
            r.start.character + 1,
            r.end.line + 1,
            r.end.character + 1,
        );
        tree(out, s.children.as_deref().unwrap_or_default(), depth + 2);
    }
}

/// Each fixture's [`render`], under a `== file` header.
fn render_dir(dir: &Path) -> String {
    let mut files: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    files.sort();
    let mut out = String::new();
    for f in files {
        let text = std::fs::read_to_string(&f).unwrap();
        let name = f.file_name().unwrap().to_string_lossy();
        let _ = write!(out, "== {name}\n{}", render(&Document::new(text, 0)));
    }
    out
}

#[test]
fn snapshots() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    for dir in ["real_q", "corpus"] {
        let got = render_dir(&root.join("../parser/tests/data").join(dir));
        let path = root.join("tests/snapshots").join(format!("{dir}.txt"));
        if std::env::var_os("UPDATE_SNAPSHOTS").is_some() {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, &got).unwrap();
            continue;
        }
        let want = std::fs::read_to_string(&path).unwrap_or_default();
        let changed: Vec<String> = got
            .split("== ")
            .zip(want.split("== "))
            .filter(|(g, w)| g != w)
            .map(|(g, w)| {
                let (g, w): (Vec<_>, Vec<_>) = (g.lines().collect(), w.lines().collect());
                let i = (0..g.len().max(w.len())).find(|&i| g.get(i) != w.get(i));
                let line = i.map(|i| (i, g.get(i), w.get(i)));
                format!("{}: line, got, want {line:?}", g.first().unwrap_or(&""))
            })
            .collect();
        assert!(
            changed.is_empty() && got.len() == want.len(),
            "{dir} changed (UPDATE_SNAPSHOTS=1 to accept; `git diff` shows it):\n{}",
            changed.join("\n")
        );
    }
}
