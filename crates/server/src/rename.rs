//! `textDocument/rename` and `textDocument/prepareRename`.
//!
//! Renames every occurrence [`crate::references::find_references`] finds.

use std::collections::HashMap;
use tower_lsp_server::ls_types::{
    Position, PrepareRenameResponse, Range, TextEdit, Uri, WorkspaceEdit,
};

use crate::document::Document;
use crate::references::find_references;
use crate::workspace_index::WorkspaceIndex;

/// The range and text of what the name under the cursor reads: `t` of
/// `t.c`.
pub fn prepare_rename(
    doc: &Document,
    pos: Position,
    workspace: &WorkspaceIndex,
) -> Option<PrepareRenameResponse> {
    let name = doc.bindings().name_at(doc.offset_of(pos))?;
    let (_, range) = workspace.target(doc, name);
    Some(PrepareRenameResponse::RangeWithPlaceholder {
        range: Range::new(
            doc.position_of(range.start().into()),
            doc.position_of(range.end().into()),
        ),
        placeholder: doc.text()[range].to_string(),
    })
}

/// Rename every occurrence of the symbol at `pos`. Each occurrence keeps its
/// own namespace prefix: renaming `cache` in `\d .cache` to `tbl` rewrites
/// `.cache.cache` as `.cache.tbl`.
pub fn rename(
    doc: &Document,
    pos: Position,
    new_name: &str,
    uri: &Uri,
    workspace: &WorkspaceIndex,
) -> Option<WorkspaceEdit> {
    let name = doc.bindings().name_at(doc.offset_of(pos))?;
    if !is_valid_identifier(new_name) {
        return None;
    }
    let old = doc.text()[workspace.target(doc, name).1]
        .rsplit('.')
        .next()?
        .to_string();
    let mut changes: HashMap<Uri, Vec<TextEdit>> = HashMap::new();
    for loc in find_references(doc, pos, true, uri, workspace) {
        let source = if &loc.uri == uri {
            doc
        } else {
            workspace.get(&loc.uri)?
        };
        let text =
            &source.text()[source.offset_of(loc.range.start)..source.offset_of(loc.range.end)];
        let prefix = text.strip_suffix(old.as_str()).unwrap_or_default();
        changes.entry(loc.uri).or_default().push(TextEdit {
            range: loc.range,
            new_text: format!("{prefix}{new_name}"),
        });
    }
    (!changes.is_empty()).then(|| WorkspaceEdit {
        changes: Some(changes),
        ..Default::default()
    })
}

/// Match q's identifier shape: starts with a letter (or `.` for namespaced
/// names), continues with alphanumerics/underscores/dots.
fn is_valid_identifier(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '.')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.')
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace_index::tests::{doc, index, uri};

    /// New text of each single-file edit, in source order, renaming the
    /// identifier at byte `cursor` to `new_name`.
    fn new_texts(src: &str, cursor: usize, new_name: &str) -> Option<Vec<String>> {
        let d = doc(src);
        let pos = d.position_of(cursor);
        let edit = rename(&d, pos, new_name, &uri("x.q"), &WorkspaceIndex::default())?;
        let mut edits = edit.changes?.remove(&uri("x.q"))?;
        edits.sort_by_key(|e| (e.range.start.line, e.range.start.character));
        Some(edits.into_iter().map(|e| e.new_text).collect())
    }

    /// Which sites are renamed is `find_references`' job (tested there);
    /// rename must rewrite each site in its own shape.
    #[test]
    fn rewrites_each_site_in_its_shape() {
        let cases: &[(&str, &[&str])] = &[
            ("foo:1; bar:foo+foo", &["tbl", "tbl", "tbl"]),
            // backtick symbol keeps its tick and namespace
            (
                "\\d .cache\ncache:1\nf:{`.cache.cache upsert (1;2)}",
                &["tbl", ".cache.tbl"],
            ),
            // dotted reference keeps its namespace prefix
            (
                "\\d .cache\ncache:1\n\\d .\nshow .cache.cache",
                &["tbl", ".cache.tbl"],
            ),
        ];
        for (src, want) in cases {
            let cursor = src.find("foo:").or_else(|| src.find("cache:1")).unwrap();
            assert_eq!(
                new_texts(src, cursor, "tbl").unwrap(),
                *want,
                "source {src:?}"
            );
        }
    }

    /// From a column read `.ns.t.a`, rename and its prepare cover only the
    /// table: the `.ns.t`, renamed in its own shape at each site.
    #[test]
    fn column_read_renames_its_table() {
        let src = "\\d .ns\nt:([]a:1)\n\\d .\n.ns.t.a";
        let cursor = src.find(".ns.t.a").unwrap();
        assert_eq!(new_texts(src, cursor, "v").unwrap(), ["v", ".ns.v"]);
        let d = doc(src);
        let resp = prepare_rename(&d, d.position_of(cursor), &WorkspaceIndex::default());
        let Some(PrepareRenameResponse::RangeWithPlaceholder { range, placeholder }) = resp else {
            panic!("expected RangeWithPlaceholder: {resp:?}");
        };
        assert_eq!(
            (placeholder.as_str(), range),
            (
                ".ns.t",
                Range::new(Position::new(3, 0), Position::new(3, 5))
            )
        );
    }

    #[test]
    fn refuses_builtins_and_invalid_names() {
        let builtin = doc("count x");
        assert!(
            prepare_rename(&builtin, Position::new(0, 0), &WorkspaceIndex::default()).is_none()
        );
        assert!(new_texts("count x", 0, "tally").is_none());
        for bad in ["1bad", "with space", ""] {
            assert!(new_texts("foo:1", 0, bad).is_none(), "{bad:?} accepted");
        }
        for good in [".ns.x", "a1_b"] {
            assert!(new_texts("foo:1", 0, good).is_some(), "{good:?} rejected");
        }
    }

    #[test]
    fn prepare_returns_identifier_range() {
        let d = doc("foo:1; foo+1");
        let resp =
            prepare_rename(&d, d.position_of(8), &WorkspaceIndex::default()).expect("prepare ok");
        let PrepareRenameResponse::RangeWithPlaceholder { range, placeholder } = resp else {
            panic!("expected RangeWithPlaceholder");
        };
        assert_eq!(placeholder, "foo");
        assert_eq!(range, Range::new(Position::new(0, 7), Position::new(0, 10)));
    }

    /// Renaming from the definition rewrites uses in other files. (From a
    /// use site is covered end-to-end in tests/lsp.rs.)
    #[test]
    fn rewrites_uses_in_other_files() {
        let (a, b) = (uri("a.q"), uri("b.q"));
        let idx = index(&[("b.q", "sharedFn 99")]);
        let edit = rename(
            &doc("sharedFn:{x+1}"),
            Position::new(0, 0),
            "newFn",
            &a,
            &idx,
        )
        .unwrap();
        let changes = edit.changes.unwrap();
        assert_eq!(changes[&a][0].new_text, "newFn");
        assert_eq!(changes[&b][0].new_text, "newFn");
    }
}
