//! What the server knows: [`State`] holds the documents, the roots they
//! lie in and when each root is scanned.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use tower_lsp_server::ls_types::{Diagnostic, Uri, WorkspaceEdit};

use crate::config::Configs;
use crate::document::Document;
use crate::scan::{find_git_root, read_q_file, scanned, watched_outside};
use crate::workspace_index::{WorkspaceIndex, file_path};

/// An indexed root: a workspace folder's git root (or the folder, outside
/// git), an opened file's, or a library a root's config names. A closed file
/// stays indexed only while a root contains it.
#[derive(Default)]
pub(crate) struct Root {
    /// The client's workspace folders in this root.
    folders: HashSet<PathBuf>,
    /// Found from an opened file: kept when its folders go.
    opened: bool,
    /// A config names it as a library, though an opened file or a folder may
    /// keep it too.
    library: bool,
    /// Its scan has finished (or failed). Until every root's has, files
    /// get only the diagnostics that read no other file, so a name defined
    /// in a file not yet scanned doesn't warn.
    indexed: bool,
    /// The scan it waits for: one started for an earlier root at its path,
    /// removed since, is not its own.
    pub(crate) scan: u64,
    /// The paths under it read from disk while its scan is pending, files
    /// and config directories: newer than the scan's copy, which may
    /// predate the change that made them.
    read: HashSet<PathBuf>,
    /// The roots inside it when its last scan started: the scan skips them,
    /// as their own scans index them, and its landing leaves their paths
    /// be.
    pub(crate) skip: Vec<PathBuf>,
    /// The files its scan reads outside it that are watched
    /// ([`watched_outside`], as its last scan started): a change to one
    /// scans it again.
    pub(crate) outside: Vec<PathBuf>,
}

/// A scan to run: of `root`, numbered `id`, skipping the roots `skip`.
#[derive(Debug, PartialEq)]
pub(crate) struct Scan {
    pub(crate) root: PathBuf,
    pub(crate) id: u64,
    pub(crate) skip: Vec<PathBuf>,
}

/// What [`State::reread`] did.
pub(crate) struct Reread {
    /// A config or a file of the index may have changed.
    pub(crate) changed: bool,
    /// The load status of each config read.
    pub(crate) statuses: Vec<String>,
    /// The scans to run.
    pub(crate) scans: Vec<Scan>,
}

#[derive(Default)]
pub(crate) struct State {
    /// Every known document. Open documents hold the editor's text and are
    /// never overwritten from disk while open.
    pub(crate) index: WorkspaceIndex,
    pub(crate) open: HashSet<Uri>,
    pub(crate) roots: BTreeMap<PathBuf, Root>,
    /// The `.q-ls.json` of each directory in a root.
    pub(crate) configs: Configs,
    /// How many scans have started.
    scans: u64,
}

impl State {
    /// The innermost root containing `path`: of the roots that are its
    /// prefixes, the greatest.
    pub(crate) fn root_of(&self, path: &Path) -> Option<&Path> {
        innermost(self.roots.keys(), path)
    }

    /// The library that the file `uri` is in, unless its path is also in a
    /// root that has a workspace folder, or the outermost root holding it is
    /// no library: one opened inside a library is part of it.
    fn library_of(&self, uri: &Uri) -> Option<&Path> {
        let path = file_path(uri)?;
        let mut library = None;
        // The outermost first.
        for (dir, root) in &self.roots {
            if path.starts_with(dir) {
                if root.library {
                    library = Some(dir.as_path());
                }
                if library.is_none() || !root.folders.is_empty() {
                    return None;
                }
            }
        }
        library
    }

    /// Refuse a rename in the file `uri` whose `edit` changes a library,
    /// usually another project's code, unless `uri` is in that library.
    pub(crate) fn check_rename(&self, uri: &Uri, edit: &WorkspaceEdit) -> Result<(), String> {
        let here = self.library_of(uri);
        let edited = edit.changes.iter().flat_map(HashMap::keys);
        let libraries = edited.filter_map(|uri| self.library_of(uri));
        match libraries.filter(|library| Some(*library) != here).min() {
            Some(library) => Err(format!(
                "this rename would edit the library {}",
                library.display()
            )),
            None => Ok(()),
        }
    }

    /// `paths` grouped by the innermost root containing each; a path in
    /// no root is left out.
    pub(crate) fn by_root(
        &self,
        paths: impl IntoIterator<Item = PathBuf>,
    ) -> BTreeMap<PathBuf, Vec<PathBuf>> {
        let mut groups: BTreeMap<PathBuf, Vec<PathBuf>> = BTreeMap::new();
        for path in paths {
            if let Some(root) = self.root_of(&path) {
                groups.entry(root.to_path_buf()).or_default().push(path);
            }
        }
        groups
    }

    /// Record `folder` under `root`, or with `None` an opened file; the
    /// scan the root waits for if it is new.
    pub(crate) fn add_root(&mut self, root: PathBuf, folder: Option<PathBuf>) -> Option<Scan> {
        let new = !self.roots.contains_key(&root);
        let entry = self.roots.entry(root.clone()).or_default();
        entry.opened |= folder.is_none();
        entry.folders.extend(folder);
        new.then(|| self.start_scan(root))
    }

    /// Start another scan of the root `root`, skipping the roots inside it,
    /// not indexed till it lands.
    fn start_scan(&mut self, root: PathBuf) -> Scan {
        let skip = inside(&self.roots, &root);
        self.scans += 1;
        let r = self.roots.entry(root.clone()).or_default();
        r.scan = self.scans;
        r.indexed = false;
        r.read.clear();
        r.skip.clone_from(&skip);
        r.outside = watched_outside(&root);
        Scan {
            root,
            id: self.scans,
            skip,
        }
    }

    /// Start another scan of each root an ignore file in one of `dirs` can
    /// change: the innermost root holding the directory, and every root
    /// inside it (an `.ignore` applies across a nested repository); and of
    /// each root that reads one of `files` outside it.
    pub(crate) fn rescan(&mut self, dirs: &[PathBuf], files: &[PathBuf]) -> Vec<Scan> {
        let mut picked: Vec<PathBuf> = (self.roots.iter())
            .filter(|(_, root)| root.outside.iter().any(|f| files.contains(f)))
            .map(|(path, _)| path.clone())
            .collect();
        picked.extend(
            dirs.iter()
                .filter_map(|dir| self.root_of(dir).map(Path::to_path_buf)),
        );
        self.start_scans(|path| {
            picked.iter().any(|p| p == path) || dirs.iter().any(|dir| path.starts_with(dir))
        })
    }

    /// Start another scan of each root `pick` accepts.
    fn start_scans(&mut self, pick: impl Fn(&Path) -> bool) -> Vec<Scan> {
        let picked: Vec<PathBuf> = self.roots.keys().filter(|p| pick(p)).cloned().collect();
        picked
            .into_iter()
            .map(|root| self.start_scan(root))
            .collect()
    }

    /// Record `path`, a file or config directory read from disk, as newer
    /// than the copy of each pending scan holding it.
    pub(crate) fn record_read(&mut self, path: &Path) {
        for (dir, root) in &mut self.roots {
            if !root.indexed && path.starts_with(dir) {
                root.read.insert(path.to_path_buf());
            }
        }
    }

    /// Forget the workspace folder `folder`, and its root once nothing
    /// keeps it: the scans that starts ([`Self::settle`]).
    pub(crate) fn remove_folder(&mut self, folder: &Path) -> Vec<Scan> {
        for root in self.roots.values_mut() {
            root.folders.remove(folder);
        }
        self.settle()
    }

    /// Make the roots those the client's folders and opened files keep and,
    /// from them on, the libraries the configs in a kept root name, but for
    /// one that the scan of a root kept before it finds. The closed
    /// files and configs of a root that goes go with it, and a root holding
    /// it scans again, as that root's scan skipped them. The scans to run:
    /// those, and the new roots'.
    pub(crate) fn settle(&mut self) -> Vec<Scan> {
        let mut kept: BTreeSet<PathBuf> = (self.roots.iter())
            .filter(|(_, root)| root.opened || !root.folders.is_empty())
            .map(|(path, _)| path.clone())
            .collect();
        loop {
            let held =
                |dir: &Path| innermost(self.roots.keys(), dir).is_some_and(|r| kept.contains(r));
            let named: BTreeSet<PathBuf> = (self.configs.library_roots(held))
                .filter(|library| !kept.contains(library))
                .collect();
            let before = kept.len();
            // In order, so a library comes before those inside it.
            for library in named {
                let holder = innermost(kept.iter(), &library).map(Path::to_path_buf);
                let group = holder.map(|root| (root, vec![library.clone()]));
                if !scanned(group.into_iter().collect()).contains(&library) {
                    kept.insert(library);
                }
            }
            if kept.len() == before {
                break;
            }
        }
        let gone: Vec<PathBuf> = (self.roots.keys())
            .filter(|root| !kept.contains(*root))
            .cloned()
            .collect();
        if !gone.is_empty() {
            let roots = &self.roots;
            drop_closed(&mut self.index, &self.open, &mut self.configs, |path| {
                innermost(roots.keys(), path).is_some_and(|root| kept.contains(root))
            });
        }
        self.roots.retain(|root, _| kept.contains(root));
        let mut scans: BTreeSet<PathBuf> = (kept.into_iter())
            .filter(|root| !self.roots.contains_key(root))
            .collect();
        for root in &scans {
            self.roots.insert(root.clone(), Root::default());
        }
        let named: BTreeSet<PathBuf> = (self.configs)
            .library_roots(|dir| self.root_of(dir).is_some())
            .collect();
        for (path, root) in &mut self.roots {
            root.library = named.contains(path);
        }
        let holders = gone.iter().filter_map(|root| self.root_of(root));
        scans.extend(holders.map(Path::to_path_buf));
        self.start_scans(|root| scans.contains(root))
    }

    /// Add the `files` and `configs` of `root` (not of a root inside it,
    /// nor of one it skipped) that `scan` found, and drop those it no
    /// longer finds (open documents keep the editor's text, and paths read
    /// since the scan started keep theirs), and mark it indexed; the
    /// configs' load statuses and the scans they start ([`Self::settle`]),
    /// or `None` if `root` is no longer a root waiting for `scan` (a later
    /// scan's, or this one landed already).
    pub(crate) fn add_indexed(
        &mut self,
        root: &Path,
        scan: u64,
        files: Vec<(Uri, Document)>,
        configs: &[PathBuf],
    ) -> Option<(Vec<String>, Vec<Scan>)> {
        let r = self
            .roots
            .get_mut(root)
            .filter(|r| r.scan == scan && !r.indexed)?;
        r.indexed = true;
        let read = std::mem::take(&mut r.read);
        let skip = r.skip.clone();
        let roots = &self.roots;
        let own = |path: &Path| {
            innermost(roots.keys(), path) == Some(root)
                && !read.contains(path)
                && !skip.iter().any(|s| path.starts_with(s))
        };
        let files: Vec<(PathBuf, Uri, Document)> = files
            .into_iter()
            .filter_map(|(uri, doc)| Some((file_path(&uri)?, uri, doc)))
            .filter(|(path, ..)| own(path))
            .collect();
        let configs: Vec<&PathBuf> = configs.iter().filter(|dir| own(dir)).collect();
        let found: HashSet<&Path> = files
            .iter()
            .map(|(path, ..)| path.as_path())
            .chain(configs.iter().map(|dir| dir.as_path()))
            .collect();
        drop_closed(&mut self.index, &self.open, &mut self.configs, |path| {
            !own(path) || found.contains(path)
        });
        for (_, uri, doc) in files {
            if !self.open.contains(&uri) {
                self.index.insert(uri, doc);
            }
        }
        let statuses = configs.iter().map(|dir| self.configs.load(dir)).collect();
        Some((statuses, self.settle()))
    }

    /// Diagnostics for `uri`, with its config: only those reading no other
    /// file while any root is being indexed, as names resolve across every
    /// root.
    fn diagnostics(&self, uri: &Uri) -> Option<(Uri, Vec<Diagnostic>, Option<i32>)> {
        let doc = self.index.get(uri)?;
        let diags = if self.roots.values().all(|r| r.indexed) {
            let path = file_path(uri).unwrap_or_default();
            crate::diagnostics::compute_diagnostics(doc, &self.index, self.configs.of(&path))
        } else {
            crate::diagnostics::syntax_diagnostics(doc).collect()
        };
        Some((uri.clone(), diags, Some(doc.version())))
    }

    /// Open `doc` at `uri`; the scan of its git root, if it lies outside
    /// every root.
    pub(crate) fn open(&mut self, uri: Uri, doc: Document) -> Option<Scan> {
        let path = file_path(&uri).filter(|path| self.root_of(path).is_none());
        self.open.insert(uri.clone());
        self.index.insert(uri, doc);
        self.add_root(find_git_root(&path?)?, None)
    }

    /// Close the file `uri`. Where a scan would find it, it is indexed as it
    /// is on disk, without the edits never saved; elsewhere it goes.
    pub(crate) fn close(&mut self, uri: &Uri) {
        self.open.remove(uri);
        match file_path(uri) {
            Some(path) => {
                let found = scanned(self.by_root([path.clone()])).contains(&path);
                self.reload(uri.clone(), &path, found)
            }
            None => self.index.remove(uri),
        };
    }

    /// Read again what changed on disk at `uris`: a `.q-ls.json` in a root
    /// reloads that config, or is forgotten where a scan would not find its
    /// directory; a `.q` file not open is re-read, or dropped where a scan
    /// would not find it: the disk says which. An ignore file scans again
    /// each root it can change, within it or read from outside it. A library
    /// a config now names is scanned, one none names any more goes.
    pub(crate) fn reread(&mut self, uris: impl IntoIterator<Item = Uri>) -> Reread {
        // An atomic save reports a file twice (deleted, created): each
        // config loads once, each file is read once, and each root a changed
        // ignore file can change is scanned again once.
        let mut configs = BTreeSet::new();
        let mut files = HashMap::new();
        let mut ignores = BTreeSet::new();
        let mut touched = Vec::new();
        for uri in uris {
            let Some(path) = file_path(&uri) else {
                continue;
            };
            touched.push(path.clone());
            if path.ends_with(".q-ls.json") {
                configs.extend(path.parent().map(Path::to_path_buf));
            } else if path.ends_with(".gitignore") || path.ends_with(".ignore") {
                ignores.extend(path.parent().map(Path::to_path_buf));
            } else if path.ends_with(".git/info/exclude") {
                // A repository's excludes apply from its root.
                ignores.extend(path.ancestors().nth(3).map(Path::to_path_buf));
            } else {
                files.insert(uri, path);
            }
        }
        // One walk per root decides the whole batch.
        let paths = (configs.iter())
            .chain(&ignores)
            .chain(files.values())
            .cloned();
        let found = scanned(self.by_root(paths));
        let mut changed = false;
        let mut statuses = Vec::new();
        for dir in &configs {
            if self.root_of(dir).is_none() {
                continue;
            }
            changed = true;
            self.record_read(dir);
            if found.contains(dir) {
                statuses.push(self.configs.load(dir));
            } else {
                self.configs.forget(dir);
            }
        }
        for (uri, path) in files {
            if !self.open.contains(&uri) {
                changed |= self.reload(uri, &path, found.contains(&path));
            }
        }
        // An ignore file in a directory no scan enters changes nothing.
        let ignores: Vec<PathBuf> = ignores
            .into_iter()
            .filter(|dir| found.contains(dir))
            .collect();
        let mut scans = self.rescan(&ignores, &touched);
        scans.extend(self.settle());
        Reread {
            changed,
            statuses,
            scans,
        }
    }

    /// Index the closed file `uri` as it is on disk at `path`, if a scan
    /// `found` it and would index it, or drop it; whether the index
    /// changed.
    fn reload(&mut self, uri: Uri, path: &Path, found: bool) -> bool {
        self.record_read(path);
        match read_q_file(path).filter(|_| found) {
            Some((_, doc)) => {
                self.index.insert(uri, doc);
                true
            }
            None => self.index.remove(&uri),
        }
    }

    /// Every open file's diagnostics: a change to any file can change
    /// another's (a global defined or removed, a lambda's rank).
    pub(crate) fn open_diagnostics(&self) -> Vec<(Uri, Vec<Diagnostic>, Option<i32>)> {
        self.open
            .iter()
            .filter_map(|u| self.diagnostics(u))
            .collect()
    }
}

/// Drop from `index` the closed files (not in `open`), and from `configs`
/// the configs, whose path `keep` refuses.
fn drop_closed(
    index: &mut WorkspaceIndex,
    open: &HashSet<Uri>,
    configs: &mut Configs,
    keep: impl Fn(&Path) -> bool,
) {
    let gone: Vec<Uri> = index
        .files()
        .map(|(uri, _)| uri)
        .filter(|uri| !open.contains(*uri))
        .filter(|uri| file_path(uri).is_some_and(|p| !keep(&p)))
        .cloned()
        .collect();
    for uri in gone {
        index.remove(&uri);
    }
    configs.retain(keep);
}

/// The roots strictly inside `root`.
fn inside(roots: &BTreeMap<PathBuf, Root>, root: &Path) -> Vec<PathBuf> {
    roots
        .keys()
        .filter(|r| *r != root && r.starts_with(root))
        .cloned()
        .collect()
}

/// The innermost of `roots` containing `path`: of those that are its
/// prefixes, the greatest.
fn innermost<'a>(
    roots: impl DoubleEndedIterator<Item = &'a PathBuf>,
    path: &Path,
) -> Option<&'a Path> {
    roots
        .rev()
        .find(|r| path.starts_with(r))
        .map(PathBuf::as_path)
}

#[cfg(test)]
mod random;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scan::scan;

    fn roots(scans: &[Scan]) -> Vec<&Path> {
        scans.iter().map(|scan| scan.root.as_path()).collect()
    }

    /// A root's scan skips the roots inside it when it starts, and its
    /// landing leaves their paths be. An inner root removed, whether its
    /// scan or the outer one's has landed or not, has the innermost root
    /// now holding it scan again, which keeps the files that scan finds.
    #[test]
    fn scans_skip_inner_roots() {
        let path = |p: &str| PathBuf::from(p);
        let file = |p: &str| -> Uri { format!("file://{p}").parse().unwrap() };
        let found = |f: &str| (file(f), Document::new("a:1".into(), 0));
        for (inner_lands, outer_lands) in
            [(true, true), (true, false), (false, false), (false, true)]
        {
            let mut st = State::default();
            let inner = st.add_root(path("/r/in"), Some(path("/r/in"))).unwrap().id;
            if inner_lands {
                let files = vec![found("/r/in/a.q"), found("/r/in/ignored.q")];
                st.add_indexed(&path("/r/in"), inner, files, &[]).unwrap();
            }
            let outer = st.add_root(path("/r"), Some(path("/r"))).unwrap().id;
            assert_eq!(st.roots[&path("/r")].skip, [path("/r/in")]);
            if outer_lands {
                st.add_indexed(&path("/r"), outer, vec![], &[]).unwrap();
            }
            let rescans = st.remove_folder(&path("/r/in"));
            assert_eq!(roots(&rescans), [Path::new("/r")]);
            assert_eq!(rescans[0].skip, [] as [PathBuf; 0]);
            let files = vec![found("/r/in/a.q")];
            st.add_indexed(&path("/r"), rescans[0].id, files, &[])
                .unwrap();
            assert!(st.index.get(&file("/r/in/a.q")).is_some());
            assert!(st.index.get(&file("/r/in/ignored.q")).is_none());
        }
        // Only the innermost root now holding it scans again.
        let mut st = State::default();
        for root in ["/r/a/b", "/r/a", "/r"] {
            st.add_root(path(root), Some(path(root))).unwrap();
        }
        let rescans = st.remove_folder(&path("/r/a/b"));
        assert_eq!(roots(&rescans), [Path::new("/r/a")]);
    }

    /// A library is a root while a config in a root that is kept names it:
    /// one a library's config names too, and two naming each other go with
    /// the project that named the first.
    #[test]
    fn libraries_are_roots_while_named() {
        let t = std::env::temp_dir().join(format!("q-ls-libraries-{}", std::process::id()));
        let [app, a, b] = ["app", "a", "b"].map(|dir| t.join(dir));
        let config = |dir: &Path, libraries: &str| {
            std::fs::create_dir_all(dir).unwrap();
            let json = format!(r#"{{"libraries": [{libraries}]}}"#);
            std::fs::write(dir.join(".q-ls.json"), json).unwrap();
        };
        config(&b, r#""../a""#);
        config(&a, r#""../b""#);
        config(&app, r#""../a""#);
        // Land `scan`, which finds its root's config and one file.
        let land = |st: &mut State, scan: &Scan| {
            let uri = Uri::from_file_path(scan.root.join("x.q")).unwrap();
            let files = vec![(uri, Document::new("x:1".into(), 0))];
            let configs = std::slice::from_ref(&scan.root);
            st.add_indexed(&scan.root, scan.id, files, configs)
                .unwrap()
                .1
        };
        let mut st = State::default();
        let scan = st.add_root(app.clone(), Some(app.clone())).unwrap();
        let scans = land(&mut st, &scan);
        assert_eq!(roots(&scans), [&a]);
        let scans = land(&mut st, &scans[0]);
        assert_eq!(roots(&scans), [&b]);
        assert_eq!(land(&mut st, &scans[0]), []);
        assert_eq!(st.index.files().count(), 3);

        // No longer named, but a workspace folder of its own.
        st.add_root(b.clone(), Some(b.clone()));
        config(&app, "");
        st.configs.load(&app);
        assert_eq!(st.settle(), []);
        assert_eq!(st.roots.len(), 3, "b still names a");
        st.remove_folder(&b);
        assert_eq!(st.roots.keys().collect::<Vec<_>>(), [&app]);
        assert_eq!(st.index.files().count(), 1);
        std::fs::remove_dir_all(&t).unwrap();
    }

    /// A rename may edit the project, a library inside it and the library it
    /// starts in, but no other library, even one whose file was opened before
    /// the config that names it loaded.
    #[test]
    fn renames_keep_out_of_libraries() {
        let t = std::env::temp_dir().join(format!("q-ls-renames-{}", std::process::id()));
        for dir in ["app/vendor", "lib/base", "lib/nested", "lib/sub", "opened"] {
            std::fs::create_dir_all(t.join(dir)).unwrap();
        }
        let app = t.join("app");
        std::fs::write(app.join(".ignore"), "vendor/").unwrap();
        std::fs::write(t.join("lib/.ignore"), "base/").unwrap();
        let json = r#"{"libraries": ["vendor", "../lib", "../lib/base", "../opened"]}"#;
        std::fs::write(app.join(".q-ls.json"), json).unwrap();
        let mut st = State::default();
        st.add_root(t.join("opened"), None);
        st.add_root(t.join("lib/nested"), None);
        let scan = st.add_root(app.clone(), Some(app.clone())).unwrap();
        let configs = std::slice::from_ref(&app);
        st.add_indexed(&app, scan.id, vec![], configs).unwrap();
        st.add_root(t.join("lib/sub"), Some(t.join("lib/sub")));
        assert_eq!(st.roots.len(), 7);
        let file = |p: &str| Uri::from_file_path(t.join(p)).unwrap();
        for (from, edited, refused) in [
            ("app/a.q", &["app/a.q", "app/vendor/b.q"][..], None),
            ("app/a.q", &["app/a.q", "none.q", "lib/sub/b.q"], None),
            ("app/a.q", &["app/a.q", "opened/b.q"], Some("opened")),
            ("app/a.q", &["lib/b.q", "opened/b.q"], Some("lib")),
            ("app/a.q", &["lib/base/b.q"], Some("lib/base")),
            ("app/a.q", &["lib/nested/b.q"], Some("lib")),
            ("none.q", &["none.q", "lib/b.q"], Some("lib")),
            ("lib/b.q", &["lib/b.q", "lib/c.q", "app/a.q"], None),
            ("lib/b.q", &["lib/b.q", "lib/base/b.q"], Some("lib/base")),
        ] {
            let changes = edited.iter().map(|p| (file(p), vec![])).collect();
            let got = st.check_rename(&file(from), &WorkspaceEdit::new(changes));
            let error = |lib| {
                let lib = t.join(lib);
                format!("this rename would edit the library {}", lib.display())
            };
            assert_eq!(got.err(), refused.map(error), "{from}: {edited:?}");
        }
        std::fs::remove_dir_all(&t).unwrap();
    }

    /// Libraries inside the project are roots of their own only where it
    /// ignores them, and go once it names none, though they name each other
    /// and themselves.
    #[test]
    fn libraries_inside_their_project() {
        let app = std::env::temp_dir().join(format!("q-ls-inside-{}", std::process::id()));
        let [a, b, c, d] = ["vendor/a", "vendor/b", "c", "d"].map(|dir| app.join(dir));
        let config = |dir: &Path, libraries: &[&str]| {
            std::fs::create_dir_all(dir).unwrap();
            let json = serde_json::json!({ "libraries": libraries }).to_string();
            std::fs::write(dir.join(".q-ls.json"), json).unwrap();
        };
        config(&app, &["vendor/a", "."]);
        config(&a, &["../b", "."]);
        config(&b, &["../a", "."]);
        config(&c, &["../d", "."]);
        config(&d, &["../c", "."]);
        std::fs::write(a.join("a.q"), "a:1").unwrap();
        let ignore = |text: &str| std::fs::write(app.join(".ignore"), text).unwrap();
        ignore("vendor/\n");
        // How many scans run, until none starts another.
        let run = |st: &mut State, mut scans: Vec<Scan>| {
            let mut count = 0;
            while let Some(Scan { root, id, skip }) = scans.pop() {
                count += 1;
                assert!(count < 10, "scans without end");
                let (files, configs) = scan(&root, skip);
                let landed = st.add_indexed(&root, id, files, &configs);
                scans.extend(landed.map_or_default(|(_, more)| more));
            }
            count
        };
        let mut st = State::default();
        let first = st.add_root(app.clone(), Some(app.clone())).unwrap();
        assert_eq!(run(&mut st, vec![first]), 3);
        assert_eq!(st.roots.keys().collect::<Vec<_>>(), [&app, &a, &b]);
        assert_eq!(st.index.files().count(), 1);
        // The project's scan finds them once it no longer ignores them.
        for (text, want) in [("", vec![&app]), ("vendor/\n", vec![&app, &a, &b])] {
            ignore(text);
            let mut scans = st.rescan(std::slice::from_ref(&app), &[]);
            scans.extend(st.settle());
            run(&mut st, scans);
            assert_eq!(st.roots.keys().collect::<Vec<_>>(), want);
            assert_eq!(st.index.files().count(), 1);
        }
        config(&app, &[]);
        st.configs.load(&app);
        let scans = st.settle();
        assert_eq!(roots(&scans), [&app]);
        assert_eq!(run(&mut st, scans), 1);
        assert_eq!(st.roots.keys().collect::<Vec<_>>(), [&app]);
        std::fs::remove_dir_all(&app).unwrap();
    }

    /// A root stays while a folder or an opened file keeps it; closed files
    /// go with the last root containing them.
    #[test]
    fn roots_and_their_files() {
        let path = |p: &str| PathBuf::from(p);
        let file = |p: &str| -> Uri { format!("file://{p}").parse().unwrap() };
        let mut st = State::default();
        assert!(st.add_root(path("/r"), Some(path("/r/a"))).is_some());
        assert!(st.add_root(path("/r"), Some(path("/r/b"))).is_none());
        st.index
            .insert(file("/r/x.q"), Document::new("x:1".into(), 0));
        st.remove_folder(&path("/r/a"));
        assert!(
            st.root_of(Path::new("/r/x.q")).is_some(),
            "/r/b still keeps /r"
        );
        st.remove_folder(&path("/r/b"));
        assert!(st.roots.is_empty() && st.index.get(&file("/r/x.q")).is_none());

        // Found from an opened file: kept when a folder in it goes.
        assert!(st.add_root(path("/s"), None).is_some());
        assert!(st.add_root(path("/s"), Some(path("/s/sub"))).is_none());
        st.remove_folder(&path("/s/sub"));
        assert!(st.root_of(Path::new("/s/y.q")).is_some());
        assert!(st.root_of(&path("/s-other/y.q")).is_none());
    }

    /// A root's scanned configs apply to its files until the root goes.
    #[test]
    fn configs_go_with_their_root() {
        let root = std::env::temp_dir().join(format!("q-ls-root-config-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join(".q-ls.json"), r#"{"suppress_unresolved": ["g"]}"#).unwrap();
        let suppressed = |st: &State| {
            !st.configs
                .of(&root.join("x.q"))
                .suppress_unresolved
                .is_empty()
        };
        let mut st = State::default();
        let scan = st.add_root(root.clone(), Some(root.clone())).unwrap().id;
        let (statuses, _) = st
            .add_indexed(&root, scan, vec![], std::slice::from_ref(&root))
            .unwrap();
        assert!(
            suppressed(&st) && statuses[0].contains("loaded"),
            "{statuses:?}"
        );
        st.remove_folder(&root);
        assert!(!suppressed(&st));
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// Files get the diagnostics that read other files only once every
    /// root is indexed: before, `helper` from lib.q isn't known yet.
    #[test]
    fn workspace_diagnostics_wait_for_indexing() {
        let file = |p: &str| -> Uri { format!("file:///r/{p}").parse().unwrap() };
        let messages = |st: &State| -> Vec<String> {
            let (_, diags, _) = st.diagnostics(&file("main.q")).unwrap();
            diags.into_iter().map(|d| d.message).collect()
        };
        let mut st = State::default();
        let r = st.add_root(PathBuf::from("/r"), None).unwrap().id;
        st.open.insert(file("main.q"));
        st.index.insert(
            file("main.q"),
            Document::new("helper ghost\nhelper[".into(), 1),
        );
        let syntax = messages(&st);
        assert!(
            syntax.iter().all(|m| !m.contains("unresolved")),
            "{syntax:?}"
        );
        assert!(!syntax.is_empty(), "syntax errors still show");

        let lib = (file("lib.q"), Document::new("helper:1".into(), 0));
        let editor = (file("main.q"), Document::new("disk".into(), 0));
        assert!(
            st.add_indexed(Path::new("/r"), r, vec![lib, editor], &[])
                .is_some()
        );
        let mut want = syntax;
        want.push("unresolved reference `ghost`".to_string());
        assert_eq!(
            messages(&st),
            want,
            "open text kept, workspace checks added"
        );
        assert!(st.add_indexed(Path::new("/gone"), r, vec![], &[]).is_none());

        // A second root scanning holds them back again, in every root:
        // `ghost` may be defined there.
        let s = st.add_root(PathBuf::from("/s"), None).unwrap().id;
        assert_eq!(messages(&st), want[..want.len() - 1]);
        assert!(st.add_indexed(Path::new("/s"), s, vec![], &[]).is_some());
        assert_eq!(messages(&st), want);
    }

    /// A file read from disk while a scan of a root holding it runs
    /// (closed, or changed on disk) keeps that text, or stays gone, when
    /// the scan lands: the scan's copy may be older. An indexed root
    /// records nothing.
    #[test]
    fn scans_keep_newer_reads() {
        let dir = std::env::temp_dir().join(format!("q-ls-scan-newer-{}", std::process::id()));
        let (outer, inner) = (dir.clone(), dir.join("sub"));
        std::fs::create_dir_all(&inner).unwrap();
        std::fs::write(inner.join("saved.q"), "new:1").unwrap();
        let path = |name: &str| inner.join(name);
        let uri = |name: &str| Uri::from_file_path(path(name)).unwrap();
        let stale = |name: &str| (uri(name), Document::new("old:1".into(), 0));
        let text = |st: &State, name: &str| st.index.get(&uri(name)).map(|d| d.text().to_string());

        // Both roots scanning: the read outlives the inner scan's landing.
        let mut st = State::default();
        let o = st.add_root(outer.clone(), None).unwrap().id;
        let i = st.add_root(inner.clone(), None).unwrap().id;
        assert!(st.reload(uri("saved.q"), &path("saved.q"), true));
        assert!(!st.reload(uri("gone.q"), &path("gone.q"), true));
        for (root, scan) in [(&inner, i), (&outer, o)] {
            let scanned = vec![stale("saved.q"), stale("gone.q"), stale("other.q")];
            st.add_indexed(root, scan, scanned, &[]).unwrap();
            assert_eq!(text(&st, "saved.q").as_deref(), Some("new:1"));
            assert_eq!(text(&st, "gone.q"), None);
            assert_eq!(text(&st, "other.q").as_deref(), Some("old:1"));
        }

        // A root removed mid-scan and added back scans afresh: the first
        // scan, landing late, is not its own.
        let mut st = State::default();
        let first = st.add_root(inner.clone(), Some(inner.clone())).unwrap().id;
        st.reload(uri("saved.q"), &path("saved.q"), true);
        st.remove_folder(&inner);
        let second = st.add_root(inner.clone(), Some(inner.clone())).unwrap().id;
        assert!(
            st.add_indexed(&inner, first, vec![stale("other.q")], &[])
                .is_none()
        );
        assert!(!st.roots[&inner].indexed && text(&st, "other.q").is_none());
        st.add_indexed(&inner, second, vec![stale("saved.q")], &[])
            .unwrap();
        assert_eq!(text(&st, "saved.q").as_deref(), Some("old:1"));

        // A read after the root is indexed binds no later scan.
        st.reload(uri("saved.q"), &path("saved.q"), true);
        assert!(st.roots[&inner].read.is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// An ignore file's directory rescans its innermost root and every root
    /// inside it. A scan that lands drops the closed files and configs of
    /// its root (not of one inside it) that it no longer finds, but not an
    /// open file, nor a config read since it started.
    #[test]
    fn rescans_drop_what_they_no_longer_find() {
        let r = std::env::temp_dir().join(format!("q-ls-rescan-{}", std::process::id()));
        let inner = r.join("in");
        for dir in [r.join("cfg"), r.join("late"), inner.clone()] {
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join(".q-ls.json"), r#"{"suppress_unresolved": ["g"]}"#).unwrap();
        }
        let file = |p: &str| Uri::from_file_path(r.join(p)).unwrap();
        let doc = |text: &str| Document::new(text.into(), 0);
        let suppressed = |st: &State, dir: &str| {
            !st.configs
                .of(&r.join(dir).join("x.q"))
                .suppress_unresolved
                .is_empty()
        };
        let indexed = |st: &State, f: &str| st.index.get(&file(f)).is_some();
        let mut st = State::default();
        let first = st.add_root(r.clone(), None).unwrap().id;
        let inner_scan = st.add_root(inner.clone(), None).unwrap().id;
        st.open.insert(file("open.q"));
        st.index.insert(file("open.q"), doc("o:1"));
        let scanned = ["kept.q", "gone.q", "open.q"].map(|f| (file(f), doc("x:1")));
        st.add_indexed(&r, first, scanned.into(), &[r.join("cfg")])
            .unwrap();
        let inner_files = vec![(file("in/a.q"), doc("a:1"))];
        st.add_indexed(
            &inner,
            inner_scan,
            inner_files,
            std::slice::from_ref(&inner),
        )
        .unwrap();
        assert!(suppressed(&st, "cfg") && suppressed(&st, "in"));

        let rescans = st.rescan(std::slice::from_ref(&r), &[]);
        let dirs: Vec<&PathBuf> = rescans.iter().map(|scan| &scan.root).collect();
        assert_eq!(dirs, [&r, &inner]);
        // A config loaded while the scans run is newer than their copies.
        st.record_read(&r.join("late"));
        st.configs.load(&r.join("late"));
        // The outer scan also walks the inner root's files: they are not its own.
        let outer_files = vec![(file("kept.q"), doc("x:1")), (file("in/b.q"), doc("b:1"))];
        st.add_indexed(&r, rescans[0].id, outer_files, &[]).unwrap();
        for (f, want) in [
            ("in/b.q", false),
            ("kept.q", true),
            ("gone.q", false),
            ("open.q", true),
            ("in/a.q", true),
        ] {
            assert_eq!(indexed(&st, f), want, "{f}");
        }
        assert!(!suppressed(&st, "cfg") && suppressed(&st, "late") && suppressed(&st, "in"));
        st.add_indexed(&inner, rescans[1].id, vec![], &[]).unwrap();
        assert!(!indexed(&st, "in/a.q") && !suppressed(&st, "in"));
        std::fs::remove_dir_all(&r).unwrap();
    }
}
