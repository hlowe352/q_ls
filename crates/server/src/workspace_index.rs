//! Every known `.q` document (open or on disk) plus a cross-file index of
//! their global definitions.

use crate::binder::{Name, Symbol};
use crate::document::Document;
use q_parser::{TextRange, TextSize};
use smol_str::SmolStr;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use tower_lsp_server::ls_types::Uri;

/// Cloned cheaply, sharing its documents: a rename checks a copy with
/// only its edited files re-parsed (`rename::check`).
#[derive(Default, Clone)]
pub struct WorkspaceIndex {
    files: HashMap<Uri, Arc<Document>>,
    globals: HashMap<SmolStr, Vec<(Uri, u32)>>,
}

impl WorkspaceIndex {
    /// Add or replace `uri`, re-indexing its globals.
    pub fn insert(&mut self, uri: Uri, doc: Document) {
        self.remove(&uri);
        for (name, offsets) in doc.bindings().globals() {
            let sites = self.globals.entry(SmolStr::new(name)).or_default();
            sites.extend(offsets.iter().map(|&off| (uri.clone(), off)));
        }
        self.files.insert(uri, Arc::new(doc));
    }

    /// Remove `uri` and its globals, returning whether it was there.
    pub fn remove(&mut self, uri: &Uri) -> bool {
        let Some(doc) = self.files.remove(uri) else {
            return false;
        };
        for (name, _) in doc.bindings().globals() {
            let sites =
                (self.globals.get_mut(name)).expect("insert indexed each global of the file");
            sites.retain(|(u, _)| u != uri);
            if sites.is_empty() {
                self.globals.remove(name);
            }
        }
        true
    }

    pub fn get(&self, uri: &Uri) -> Option<&Document> {
        self.files.get(uri).map(Arc::as_ref)
    }

    /// Where the workspace defines `symbol`, with each site's document
    /// (indexed, as `insert` and `remove` keep each site's file): none for a
    /// local.
    pub fn sites<'a>(
        &'a self,
        symbol: &Symbol,
    ) -> impl Iterator<Item = (&'a Uri, &'a Document, u32)> + use<'a> {
        let sites = match symbol {
            Symbol::Global(q) => self.globals.get(q).map_or(&[][..], Vec::as_slice),
            Symbol::Local { .. } => &[],
        };
        sites
            .iter()
            .map(|(uri, off)| (uri, self.files[uri].as_ref(), *off))
    }

    /// Each definition of `symbol`, with its document: `doc`'s, then, for a
    /// global, the workspace's (`doc`'s again, if it is indexed).
    pub fn every_definition<'a>(
        &'a self,
        doc: &'a Document,
        symbol: &Symbol,
    ) -> impl Iterator<Item = (&'a Document, u32)> {
        let here = doc
            .bindings()
            .defs(symbol)
            .iter()
            .map(move |&off| (doc, off));
        let elsewhere = self.sites(symbol).map(|(_, d, off)| (d, off));
        here.chain(elsewhere)
    }

    /// Each place that changes `symbol` without defining it
    /// ([`Role::Change`](crate::binder::Role::Change)), with its document:
    /// `doc`'s, then the workspace's (`doc`'s again, if it is indexed).
    pub fn every_change<'a>(
        &'a self,
        doc: &'a Document,
        symbol: &Symbol,
    ) -> impl Iterator<Item = (&'a Document, u32)> {
        std::iter::once(doc)
            .chain(self.files().map(|(_, d)| d))
            .flat_map(move |d| d.bindings().changes(symbol).iter().map(move |&at| (d, at)))
    }

    pub fn files(&self) -> impl Iterator<Item = (&Uri, &Document)> {
        self.files.iter().map(|(u, d)| (u, d.as_ref()))
    }

    pub fn all_idents(&self) -> impl Iterator<Item = &str> {
        self.globals.keys().map(SmolStr::as_str)
    }

    /// Is the global `qualified` defined in `doc` or the workspace?
    pub fn is_defined(&self, doc: &Document, qualified: &str) -> bool {
        !doc.bindings()
            .defs(&Symbol::Global(qualified.into()))
            .is_empty()
            || self.globals.contains_key(qualified)
    }

    /// What `name` in `doc` reads, with globals defined anywhere in the
    /// workspace ([`Name::target`]).
    pub fn target(&self, doc: &Document, name: &Name) -> (Symbol, TextRange) {
        name.target(|q| self.is_defined(doc, q))
    }

    /// The value `name` in `doc` reads or assigns into with dot notation,
    /// with globals defined anywhere in the workspace ([`Name::head`]).
    pub fn head(&self, doc: &Document, name: &Name) -> Option<(Symbol, TextRange)> {
        name.head(|q| self.is_defined(doc, q))
    }

    /// Where `symbol`, read at `at` in `doc`, is defined: its nearest
    /// definition in `doc` ([`Bindings::definition`], with no uri), else,
    /// for a global, each one in the workspace.
    ///
    /// [`Bindings::definition`]: crate::binder::Bindings::definition
    pub fn definitions<'a>(
        &'a self,
        doc: &'a Document,
        symbol: &Symbol,
        at: TextSize,
    ) -> Vec<(Option<&'a Uri>, &'a Document, u32)> {
        if let Some(def) = doc.bindings().definition(symbol, at) {
            return vec![(None, doc, def)];
        }
        let sites = self.sites(symbol);
        sites.map(|(u, d, off)| (Some(u), d, off)).collect()
    }

    /// Each name reading `symbol`, with the part that spells it
    /// ([`Name::reads`]): in `doc` (at `uri`), and for a global in every
    /// other file.
    pub fn reads<'a>(
        &'a self,
        uri: &'a Uri,
        doc: &'a Document,
        symbol: &'a Symbol,
    ) -> impl Iterator<Item = (&'a Uri, &'a Document, &'a Name, TextRange)> {
        let others = self
            .files()
            .filter(move |(u, _)| *u != uri && matches!(symbol, Symbol::Global(_)));
        std::iter::once((uri, doc))
            .chain(others)
            .flat_map(move |(u, d)| {
                d.bindings().names().iter().filter_map(move |n| {
                    let range = n.reads(symbol, |q| self.is_defined(d, q))?;
                    Some((u, d, n, range))
                })
            })
    }
}

/// The file `uri` names: only a `file` URI with an absolute path names one.
/// Other schemes (an editor's `untitled:` buffer, a notebook cell) have a
/// path too, which `to_file_path` would read as a file, and a relative path
/// would resolve against the server's working directory.
pub(crate) fn file_path(uri: &Uri) -> Option<PathBuf> {
    if !uri.scheme().as_str().eq_ignore_ascii_case("file") {
        return None;
    }
    let path = uri.to_file_path()?.into_owned();
    path.is_absolute().then_some(path)
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub fn uri(s: &str) -> Uri {
        format!("file:///{s}").parse().unwrap()
    }

    pub fn doc(src: &str) -> Document {
        Document::new(src.to_string(), 0)
    }

    pub use q_test_support::markers;

    /// Index built from `(file name, source)` pairs.
    pub fn index(files: &[(&str, &str)]) -> WorkspaceIndex {
        let mut idx = WorkspaceIndex::default();
        for (name, src) in files {
            idx.insert(uri(name), doc(src));
        }
        idx
    }

    #[test]
    fn only_a_file_uri_names_a_file() {
        let path = |s: &str| file_path(&s.parse().unwrap());
        assert_eq!(path("file:///a/b.q"), Some(PathBuf::from("/a/b.q")));
        assert_eq!(path("FILE:///a/b.q"), Some(PathBuf::from("/a/b.q")));
        assert_eq!(path("file:a.q"), None);
        assert_eq!(path("untitled:Untitled-1"), None);
        assert_eq!(path("vscode-notebook-cell:/a/b.q#c1"), None);
    }

    /// How many definitions of the global `q` the index holds.
    fn sites(idx: &WorkspaceIndex, q: &str) -> usize {
        idx.sites(&Symbol::Global(q.into())).count()
    }

    #[test]
    fn insert_reindex_and_remove() {
        let mut idx = index(&[("a.q", "foo:1; bar:2")]);
        assert_eq!(sites(&idx, "foo"), 1);
        assert_eq!(sites(&idx, "bar"), 1);
        assert_eq!(sites(&idx, "baz"), 0);

        // Re-inserting replaces stale globals.
        idx.insert(uri("a.q"), doc("new:1"));
        assert_eq!(sites(&idx, "new"), 1);
        assert_eq!(sites(&idx, "foo"), 0, "stale global evicted");
        assert_eq!(idx.files().count(), 1);

        assert!(idx.remove(&uri("a.q")));
        assert_eq!(sites(&idx, "new"), 0);
        assert!(!idx.remove(&uri("a.q")));
    }

    #[test]
    fn sites_are_every_definition_of_a_global() {
        let mut idx = index(&[("a.q", "foo:1"), ("b.q", "foo:2")]);
        let foo = Symbol::Global("foo".into());
        let sites = |idx: &WorkspaceIndex| -> Vec<_> {
            let site = |(u, d, off): (&Uri, &Document, u32)| (u.clone(), d.text().to_string(), off);
            idx.sites(&foo).map(site).collect()
        };
        assert_eq!(sites(&idx).len(), 2);
        // Removing or re-indexing one file keeps the other's sites.
        let b = [(uri("b.q"), "foo:2".to_string(), 0)];
        idx.remove(&uri("a.q"));
        assert_eq!(sites(&idx), b);
        idx.insert(uri("a.q"), doc("bar:1"));
        assert_eq!(sites(&idx), b);
    }

    #[test]
    fn all_idents_merges_files_and_excludes_locals() {
        let idx = index(&[
            ("a.q", "alpha:1"),
            ("b.q", "globalFn:{[localParam] tmp:localParam+1; tmp}"),
        ]);
        let idents: Vec<&str> = idx.all_idents().collect();
        for want in ["alpha", "globalFn"] {
            assert!(idents.contains(&want), "{want} missing: {idents:?}");
        }
        for local in ["localParam", "tmp"] {
            assert!(!idents.contains(&local), "{local} leaked: {idents:?}");
        }
    }
}
