//! The q language server. The binary (`main.rs`) serves it over stdio, or
//! prints a workspace's diagnostics ([`check`]).

mod backend;
#[cfg(test)]
mod binding_oracle;
mod call_hierarchy;
mod check;
mod columns;
mod completion;
mod config;
mod diagnostics;
mod document;
mod goto_def;
mod hover;
mod line_index;
#[cfg(test)]
mod paren_invariance;
mod references;
mod rename;
mod scan;
mod semantic;
#[cfg(test)]
mod snapshots;
mod state;
mod symbols;
mod workspace_index;
mod workspace_symbols;

// q-analysis's modules, at the paths the features read them by.
use q_analysis::{application, binder, builtins, syntax};

pub use backend::QLanguageServer;
pub use check::check;

/// The package version and the commit it was built from (`build.rs`).
pub const VERSION: &str = concat!(env!("CARGO_PKG_VERSION"), " (", env!("Q_LS_COMMIT"), ")");

use tower_lsp_server::ls_types::Uri;

/// One workspace of `sources`, built once for the benchmarks
/// (`benches/features.rs`), with each document's URI.
fn bench_workspace(sources: &[String]) -> (workspace_index::WorkspaceIndex, Vec<Uri>) {
    let mut workspace = workspace_index::WorkspaceIndex::default();
    let uris: Vec<Uri> = (0..sources.len())
        .map(|i| format!("file:///{i}.q").parse().unwrap())
        .collect();
    for (uri, text) in uris.iter().zip(sources) {
        workspace.insert(uri.clone(), document::Document::new(text.clone(), 0));
    }
    (workspace, uris)
}

/// Build a workspace of `sources`, then return the timed part: every
/// document's diagnostics, counted.
#[doc(hidden)]
pub fn diagnose_workspace(sources: &[String]) -> impl Fn() -> usize {
    let (workspace, uris) = bench_workspace(sources);
    let config = config::Config::default();
    move || {
        uris.iter()
            .filter_map(|uri| workspace.get(uri))
            .map(|doc| diagnostics::compute_diagnostics(doc, &workspace, &config).len())
            .sum()
    }
}

/// Build a workspace of `sources`, then return the timed part: references
/// across it from every global name in the document with the most.
#[doc(hidden)]
pub fn reference_workspace(sources: &[String]) -> impl Fn() -> usize {
    let (workspace, uris) = bench_workspace(sources);
    let globals = |doc: &document::Document| -> Vec<usize> {
        let names = doc.bindings().names().iter();
        names
            .filter(|n| matches!(n.symbol, binder::Symbol::Global(_)))
            .map(|n| n.range.start().into())
            .collect()
    };
    let uri = uris
        .iter()
        .max_by_key(|u| workspace.get(u).map_or(0, |d| globals(d).len()))
        .unwrap()
        .clone();
    move || {
        let doc = workspace.get(&uri).unwrap();
        globals(doc)
            .into_iter()
            .map(|at| {
                references::find_references(doc, doc.position_of(at), true, &uri, &workspace).len()
            })
            .sum()
    }
}

/// Run every editor feature over `text` at every token, for the fuzzer
/// (`fuzz/fuzz_targets/document.rs`) to look for panics. `text` is opened,
/// then changed by `edits` in one `didChange`, each `([start line, start
/// character, end line, end character], replacement)` in editor (UTF-16)
/// positions. A copy of the result is open in another file, so cross-file
/// paths run too, and each token boundary must map to an editor
/// position and back. Completion depends on the cursor only through
/// [`completion::prefix`], so it runs once per distinct prefix, and each
/// call hierarchy request once per item. A rename re-parses each file it
/// edits, so it runs for the first symbol of each kind `rename` and its
/// check treat differently: local or global, which implicit parameter, in
/// a namespace q defines, spelled with a dot at the cursor. Whether its
/// sites collide with another name, or are spelled in several ways,
/// depends on the input's names, which inputs vary.
#[doc(hidden)]
pub fn exercise(text: &str, edits: &[([u32; 4], &str)]) {
    use std::collections::HashSet;
    use tower_lsp_server::ls_types::{
        CallHierarchyItem, Position, Range, TextDocumentContentChangeEvent,
    };
    let [uri, other]: [Uri; 2] = ["file:///fuzz.q", "file:///other.q"].map(|u| u.parse().unwrap());
    let doc = document::Document::new(text.to_string(), 0);
    let changes = edits
        .iter()
        .map(|&([sl, sc, el, ec], new)| TextDocumentContentChangeEvent {
            range: Some(Range::new(Position::new(sl, sc), Position::new(el, ec))),
            range_length: None,
            text: new.to_string(),
        })
        .collect();
    let doc = doc.with_changes(changes, 1);
    let len = doc.text().len();
    let mut workspace = workspace_index::WorkspaceIndex::default();
    workspace.insert(other, document::Document::new(doc.text().to_string(), 0));
    workspace.insert(uri.clone(), doc);
    let doc = workspace.get(&uri).unwrap();
    diagnostics::compute_diagnostics(doc, &workspace, &config::Config::default());
    semantic::semantic_tokens(doc);
    symbols::document_symbols(doc);
    workspace_symbols::workspace_symbols(&workspace, "");
    let mut prefixes = HashSet::new();
    let mut renamed = HashSet::new();
    let (mut incoming_done, mut outgoing_done) = (HashSet::new(), HashSet::new());
    let tokens = syntax::tokens(&doc.parse().syntax()).filter(|t| !t.kind().is_trivia());
    for offset in tokens
        .map(|t| usize::from(t.text_range().start()))
        .chain([len])
    {
        let pos = doc.position_of(offset);
        assert_eq!(
            doc.offset_of(pos),
            offset,
            "position round trip at {offset}"
        );
        goto_def::goto_definition(doc, pos, &uri, &workspace);
        hover::hover(doc, pos, &workspace);
        if prefixes.insert(completion::prefix(doc, offset)) {
            completion::complete(doc, pos, &workspace);
        }
        references::find_references(doc, pos, true, &uri, &workspace);
        rename::prepare_rename(doc, pos, &workspace);
        let kind = |name| {
            let (symbol, spelled) = workspace.target(doc, name);
            (
                matches!(symbol, binder::Symbol::Local { .. }),
                doc.bindings().implicit(&symbol),
                matches!(&symbol, binder::Symbol::Global(q) if builtins::in_builtin_namespace(q)),
                doc.text()[spelled].contains('.'),
            )
        };
        if let Some(name) = doc.bindings().name_at(offset)
            && renamed.insert(kind(name))
        {
            let _ = rename::rename(doc, pos, "renamed", &uri, &workspace);
        }
        // Each request once per item: a script's item spans all of it, so
        // walking it again at every token made this quadratic.
        let key = |i: &CallHierarchyItem| (i.uri.clone(), i.selection_range);
        for item in call_hierarchy::prepare(doc, pos, &uri, &workspace) {
            if incoming_done.insert(key(&item)) {
                for call in call_hierarchy::incoming(&item, &workspace) {
                    if outgoing_done.insert(key(&call.from)) {
                        call_hierarchy::outgoing(&call.from, &workspace);
                    }
                }
            }
            if outgoing_done.insert(key(&item)) {
                call_hierarchy::outgoing(&item, &workspace);
            }
        }
    }
}
