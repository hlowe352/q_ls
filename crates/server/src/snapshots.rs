//! What the binder and document symbols make of every fixture file, checked
//! against `tests/snapshots`, so a refactor can't change behaviour
//! unseen. `UPDATE_SNAPSHOTS=1 cargo test -p q-ls snapshots` rewrites them.

use std::fmt::Write as _;
use std::path::Path;

use tower_lsp_server::ls_types::DocumentSymbol;

use crate::binder::{Dot, Role, Symbol};
use crate::document::Document;

/// Every name (position, role, symbol, `*` if its value dot-signals), then
/// the document symbols as an indented tree. (Fixtures parse without errors:
/// `parser/tests/corpus.rs`.)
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
            Role::Change { .. } => 'm',
            Role::Column => 'c',
            Role::Trapped => 't',
            Role::Unchecked => 'e',
        };
        let symbol = match &name.symbol {
            Symbol::Global(q) => q.to_string(),
            Symbol::Local { lambda, name } => format!("{name}@{lambda}"),
        };
        let dot = match bindings.dot(name.range.start().into()) {
            Dot::Neither => " *",
            Dot::Table => " t",
            Dot::Unknown => "",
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

/// `syms` as an indented tree: name, kind, range, selection range.
fn tree(out: &mut String, syms: &[DocumentSymbol], depth: usize) {
    for s in syms {
        let at =
            |p: tower_lsp_server::ls_types::Position| format!("{}:{}", p.line + 1, p.character + 1);
        let (r, sel) = (s.range, s.selection_range);
        let _ = writeln!(
            out,
            "{:depth$}{} {:?} {}-{} {}-{}",
            "",
            s.name,
            s.kind,
            at(r.start),
            at(r.end),
            at(sel.start),
            at(sel.end),
        );
        tree(out, s.children.as_deref().unwrap_or_default(), depth + 2);
    }
}

/// Each fixture's [`render`], under a `== file` header.
fn render_dir(dir: &str) -> String {
    let mut out = String::new();
    for (name, text) in q_test_support::fixtures(dir) {
        let _ = write!(out, "== {name}\n{}", render(&Document::new(text, 0)));
    }
    out
}

#[test]
fn snapshots() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let update = std::env::var("UPDATE_SNAPSHOTS").is_ok_and(|v| v == "1");
    for dir in ["real_q", "corpus"] {
        let got = render_dir(dir);
        let path = root.join("tests/snapshots").join(format!("{dir}.txt"));
        // The render goes to a temp file to diff against, or with
        // UPDATE_SNAPSHOTS=1 over the snapshot.
        let temp = std::env::temp_dir().join(format!("q-ls-snapshot-{dir}.txt"));
        std::fs::write(if update { &path } else { &temp }, &got).unwrap();
        let want = std::fs::read_to_string(&path).unwrap_or_default();
        // Each line with the file it is in, so a difference names its file.
        let mut file = "";
        let got: Vec<(&str, &str)> = got
            .lines()
            .map(|l| {
                file = if l.starts_with("== ") { l } else { file };
                (file, l)
            })
            .collect();
        let want: Vec<&str> = want.lines().collect();
        let diff = (0..got.len().max(want.len()))
            .map(|i| (got.get(i), want.get(i)))
            .find(|(g, w)| g.map(|g| g.1) != w.copied());
        assert_eq!(
            diff,
            None,
            "{dir} changed: diff {} {} (UPDATE_SNAPSHOTS=1 accepts)",
            temp.display(),
            path.display()
        );
    }
}
