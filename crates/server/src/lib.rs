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

/// Run every editor feature over `text` at every token, for the fuzzer
/// (`fuzz/fuzz_targets/document.rs`) to look for panics. `text` is open in
/// a workspace that also holds a copy of it in another file, so cross-file
/// paths run too, and each token boundary must map to an editor position
/// and back.
#[doc(hidden)]
pub fn exercise(text: &str) {
    use tower_lsp_server::ls_types::Uri;
    let [uri, other]: [Uri; 2] = ["file:///fuzz.q", "file:///other.q"].map(|u| u.parse().unwrap());
    let mut workspace = workspace_index::WorkspaceIndex::default();
    workspace.insert(other, document::Document::new(text.to_string(), 0));
    workspace.insert(uri.clone(), document::Document::new(text.to_string(), 0));
    let doc = workspace.get(&uri).unwrap();
    diagnostics::compute_diagnostics(doc, &workspace, &config::Config::default());
    semantic::semantic_tokens(doc);
    symbols::document_symbols(doc);
    let tokens = syntax::tokens(&doc.parse().syntax()).filter(|t| !t.kind().is_trivia());
    for offset in tokens
        .map(|t| usize::from(t.text_range().start()))
        .chain([text.len()])
    {
        let pos = doc.position_of(offset);
        assert_eq!(
            doc.offset_of(pos),
            offset,
            "position round trip at {offset}"
        );
        goto_def::goto_definition(doc, pos, &uri, &workspace);
        hover::hover(doc, pos, &workspace);
        completion::complete(doc, pos, &workspace);
        references::find_references(doc, pos, true, &uri, &workspace);
        rename::prepare_rename(doc, pos);
        rename::rename(doc, pos, "renamed", &uri, &workspace);
    }
}
