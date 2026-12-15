//! `textDocument/completion`: builtins, and the names in the workspace.

use crate::binder::Symbol;
use crate::builtins::{BUILTIN_MEMBERS, BUILTINS};
use crate::document::Document;
use crate::workspace_index::WorkspaceIndex;
use std::collections::HashSet;
use tower_lsp_server::ls_types::{
    CompletionItem, CompletionItemKind, CompletionTextEdit, Position, Range, TextEdit,
};

/// The identifier being typed before byte `offset`. Which items completion
/// offers depends on the cursor only through it.
pub fn prefix(doc: &Document, offset: usize) -> &str {
    let before = &doc.text()[..offset];
    let word = |c: char| c.is_alphanumeric() || c == '_' || c == '.';
    &before[before.trim_end_matches(word).len()..]
}

/// Builtins and built-in namespace members, then this document's
/// identifiers, then workspace globals — each label once, filtered by the
/// [`prefix`] before the cursor. The word being typed is only offered if it
/// names something: a builtin, or a definition here or in the workspace.
/// Each item replaces exactly the prefix, which may hold dots an editor's
/// own word would stop at.
pub fn complete(doc: &Document, pos: Position, workspace: &WorkspaceIndex) -> Vec<CompletionItem> {
    let offset = doc.offset_of(pos);
    let prefix = prefix(doc, offset);
    let range = Range::new(doc.position_of(offset - prefix.len()), pos);

    let builtins = BUILTINS
        .iter()
        .map(|&(name, detail)| (name, Some(detail), CompletionItemKind::FUNCTION));
    let members = BUILTIN_MEMBERS
        .iter()
        .map(|&name| (name, None, CompletionItemKind::VARIABLE));
    let bindings = doc.bindings();
    let names = bindings.names();
    let idents = names
        .iter()
        .map(|n| &doc.text()[n.range])
        .chain(workspace.all_idents())
        .filter(|name| {
            *name != prefix
                || names
                    .iter()
                    .any(|n| n.is_def() && &doc.text()[n.range] == *name)
                || workspace
                    .sites(&Symbol::Global((*name).into()))
                    .next()
                    .is_some()
        })
        .map(|name| (name, None, CompletionItemKind::VARIABLE));
    let mut seen = HashSet::new();
    builtins
        .chain(members)
        .chain(idents)
        .filter(|(name, ..)| name.starts_with(prefix) && seen.insert(*name))
        .map(|(name, detail, kind)| CompletionItem {
            label: name.to_string(),
            kind: Some(kind),
            detail: detail.map(str::to_string),
            text_edit: Some(CompletionTextEdit::Edit(TextEdit::new(
                range,
                name.to_string(),
            ))),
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

        // A builtin equal to the prefix names something; an undefined name
        // in a built-in namespace does not.
        for (src, expected) in [
            ("count", &["count"][..]),
            (".Q.zzz", &[]),
            ("f:{.z.zz}", &[]),
        ] {
            let at = src.trim_end_matches('}').len();
            let d = doc(src);
            let items = complete(&d, d.position_of(at), &WorkspaceIndex::default());
            let labels: Vec<&str> = items.iter().map(|i| i.label.as_str()).collect();
            assert_eq!(labels, expected, "{src}");
        }
    }

    /// Each item replaces exactly the prefix, dots and all; built-in
    /// namespace members are offered, and a builtin equal to the prefix is.
    #[test]
    fn items_replace_the_prefix() {
        let src = "a:1\n  .z.p";
        let d = doc(src);
        let items = complete(&d, d.position_of(src.len()), &WorkspaceIndex::default());
        let labels: Vec<&str> = items.iter().map(|i| i.label.as_str()).collect();
        assert_eq!(
            labels,
            [
                ".z.p", ".z.pc", ".z.pd", ".z.pg", ".z.ph", ".z.pi", ".z.pm", ".z.po", ".z.pp",
                ".z.pq", ".z.ps", ".z.pw"
            ]
        );
        let range = Range::new(Position::new(1, 2), Position::new(1, 6));
        assert_eq!(
            items[1].text_edit,
            Some(CompletionTextEdit::Edit(TextEdit::new(
                range,
                ".z.pc".into()
            )))
        );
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
