use crate::builtins::BUILTINS;
use crate::document::Document;
use crate::workspace_index::WorkspaceIndex;
use std::collections::HashSet;
use tower_lsp_server::ls_types::{CompletionItem, CompletionItemKind, Position};

/// The identifier being typed before byte `offset`. Completion depends on
/// the cursor only through it.
pub fn prefix(doc: &Document, offset: usize) -> &str {
    let before = &doc.text()[..offset];
    let word = |c: char| c.is_alphanumeric() || c == '_' || c == '.';
    &before[before.trim_end_matches(word).len()..]
}

/// Builtins, then this document's identifiers, then workspace globals —
/// each label once, filtered by the [`prefix`] before the cursor. The word
/// being typed is only offered if it names something.
pub fn complete(doc: &Document, pos: Position, workspace: &WorkspaceIndex) -> Vec<CompletionItem> {
    let prefix = prefix(doc, doc.offset_of(pos));

    let builtins = BUILTINS
        .iter()
        .map(|&(name, detail)| (name, Some(detail), CompletionItemKind::FUNCTION));
    let bindings = doc.bindings();
    let names = bindings.names();
    let idents = names
        .iter()
        .map(|n| &doc.text()[n.range])
        .chain(workspace.all_idents())
        .map(|name| (name, None, CompletionItemKind::VARIABLE));
    let mut seen = HashSet::new();
    builtins
        .chain(idents)
        .filter(|(name, ..)| name.starts_with(prefix) && seen.insert(*name))
        .filter(|(name, ..)| {
            *name != prefix
                || names
                    .iter()
                    .any(|n| n.is_def() && &doc.text()[n.range] == *name)
                || workspace.resolve_global(name).is_some()
        })
        .map(|(name, detail, kind)| CompletionItem {
            label: name.to_string(),
            kind: Some(kind),
            detail: detail.map(str::to_string),
            ..Default::default()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace_index::tests::doc;

    /// Builtins first, then document names; prefix-filtered, each label once.
    /// (Workspace names are covered end-to-end in tests/lsp.rs.)
    #[test]
    fn merges_sources_filtered_by_prefix() {
        let src = "counter:1; counter+1\ncou";
        let d = doc(src);
        let items = complete(&d, d.position_of(src.len()), &WorkspaceIndex::default());
        let labels: Vec<&str> = items.iter().map(|i| i.label.as_str()).collect();
        assert_eq!(
            labels,
            ["count", "counter"],
            "the typed `cou` is not offered"
        );
        assert_eq!(items[0].kind, Some(CompletionItemKind::FUNCTION));
        assert_eq!(items[1].kind, Some(CompletionItemKind::VARIABLE));

        // ...but a defined name equal to the prefix still is.
        let src = "cou:1\ncou";
        let d = doc(src);
        let items = complete(&d, d.position_of(src.len()), &WorkspaceIndex::default());
        assert!(items.iter().any(|i| i.label == "cou"), "{items:?}");
    }

    /// Regression (found by fuzzing): a multi-byte non-word character just
    /// before the word used to panic slicing mid-character.
    #[test]
    fn prefix_after_multibyte_character() {
        for src in ["\u{35e})", "counter:1\n€cou"] {
            let d = doc(src);
            let items = complete(&d, d.position_of(src.len()), &WorkspaceIndex::default());
            if src.ends_with("cou") {
                assert!(items.iter().any(|i| i.label == "counter"), "{items:?}");
            }
        }
    }
}
