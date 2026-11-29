//! The q language server. The binary (`main.rs`) serves it over stdio.

mod backend;
mod binder;
#[cfg(test)]
mod binding_oracle;
mod builtins;
mod completion;
mod config;
mod diagnostics;
mod document;
mod goto_def;
mod hover;
mod line_index;
mod references;
mod rename;
mod semantic;
mod symbols;
mod syntax;
mod workspace_index;

pub use backend::QLanguageServer;

/// Index `sources` as one workspace and compute every document's
/// diagnostics, for the benchmarks (`benches/features.rs`); returns how many.
#[doc(hidden)]
#[must_use]
pub fn diagnose_workspace(sources: &[String]) -> usize {
    let mut workspace = workspace_index::WorkspaceIndex::default();
    let uris: Vec<tower_lsp_server::ls_types::Uri> = (0..sources.len())
        .map(|i| format!("file:///{i}.q").parse().unwrap())
        .collect();
    for (uri, text) in uris.iter().zip(sources) {
        workspace.insert(uri.clone(), document::Document::new(text.clone(), 0));
    }
    let config = config::Config::default();
    uris.iter()
        .filter_map(|uri| workspace.get(uri))
        .map(|doc| diagnostics::compute_diagnostics(doc, &workspace, &config).len())
        .sum()
}

/// Run every editor feature over `text` at every token, for the fuzzer
/// (`fuzz/fuzz_targets/document.rs`) to look for panics. `text` is opened,
/// then changed by `edits` in one `didChange`, each `([start line, start
/// character, end line, end character], replacement)` in editor (UTF-16)
/// positions. A copy of the result is open in another file, so cross-file
/// paths run too, and each token boundary must map to an editor
/// position and back. Completion depends on the cursor only through
/// [`completion::prefix`], so it runs once per distinct prefix.
#[doc(hidden)]
pub fn exercise(text: &str, edits: &[([u32; 4], &str)]) {
    use tower_lsp_server::ls_types::{Position, Range, TextDocumentContentChangeEvent, Uri};
    let [uri, other]: [Uri; 2] = ["file:///fuzz.q", "file:///other.q"].map(|u| u.parse().unwrap());
    let mut doc = document::Document::new(text.to_string(), 0);
    let changes = edits
        .iter()
        .map(|&([sl, sc, el, ec], new)| TextDocumentContentChangeEvent {
            range: Some(Range::new(Position::new(sl, sc), Position::new(el, ec))),
            range_length: None,
            text: new.to_string(),
        })
        .collect();
    doc.apply_changes(changes, 1);
    let len = doc.text().len();
    let mut workspace = workspace_index::WorkspaceIndex::default();
    workspace.insert(other, document::Document::new(doc.text().to_string(), 0));
    workspace.insert(uri.clone(), doc);
    let doc = workspace.get(&uri).unwrap();
    diagnostics::compute_diagnostics(doc, &workspace, &config::Config::default());
    semantic::semantic_tokens(doc);
    symbols::document_symbols(doc);
    let mut prefixes = std::collections::HashSet::new();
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
        rename::rename(doc, pos, "renamed", &uri, &workspace);
    }
}
