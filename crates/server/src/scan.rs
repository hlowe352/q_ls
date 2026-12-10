//! Finding a workspace's files on disk: the git root a folder or file
//! belongs to, and the `.q` files and configs a root holds.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use tower_lsp_server::ls_types::Uri;

use crate::document::Document;

/// The root indexed for workspace folder `folder`: its git root, else
/// itself.
pub(crate) fn root_for(folder: &Path) -> PathBuf {
    find_git_root(folder).unwrap_or_else(|| folder.to_path_buf())
}

/// Walk up from `path` to the nearest directory containing `.git`.
pub(crate) fn find_git_root(path: &Path) -> Option<PathBuf> {
    let start = if path.is_file() { path.parent()? } else { path };
    start
        .ancestors()
        .find(|dir| dir.join(".git").exists())
        .map(Path::to_path_buf)
}

/// Parse every `.q` file under `root`, keyed by its URI under `root` as
/// given (not its canonical path, which a symlink in `root` would make
/// differ from the URI a client opens it by), and list the directories
/// holding a `.q-ls.json`. A file named by two paths is two files, so a
/// symlink below `root` is skipped: it names a file or directory again.
/// Honours `.gitignore`/`.ignore` files and skips hidden directories, the
/// same way ripgrep does, and the directories `skip` (roots scanned on
/// their own).
pub(crate) fn scan(root: &Path, skip: Vec<PathBuf>) -> (Vec<(Uri, Document)>, Vec<PathBuf>) {
    let mut files = Vec::new();
    let mut configs = Vec::new();
    for entry in walk(root, move |dir| !skip.iter().any(|s| s == dir)) {
        let (path, top) = (entry.path(), entry.depth() == 0);
        let dir = top || entry.file_type().is_some_and(|t| t.is_dir());
        if dir && path.join(".q-ls.json").is_file() {
            configs.push(path.to_path_buf());
        }
        files.extend(read_q_file(path));
    }
    (files, configs)
}

/// The entries a [`scan`] of `root` visits, in the directories `enter`
/// accepts: a symlink below `root` is skipped (`root` itself may be one).
fn walk(
    root: &Path,
    enter: impl Fn(&Path) -> bool + Send + Sync + 'static,
) -> impl Iterator<Item = ignore::DirEntry> {
    ignore::WalkBuilder::new(root)
        .filter_entry(move |entry| enter(entry.path()))
        .build()
        .flatten()
        .filter(|entry| entry.depth() == 0 || !entry.path_is_symlink())
}

/// The paths of each root's group (files and directories under it) that a
/// [`scan`] of the root finds: one walk per root, through the paths'
/// ancestors only, reading the same ignore files.
pub(crate) fn scanned(groups: BTreeMap<PathBuf, Vec<PathBuf>>) -> HashSet<PathBuf> {
    let mut found = HashSet::new();
    for (root, paths) in groups {
        let ancestors: HashSet<PathBuf> = paths
            .iter()
            .flat_map(|p| p.ancestors())
            .map(Path::to_path_buf)
            .collect();
        let paths: HashSet<PathBuf> = paths.into_iter().collect();
        let entries = walk(&root, move |dir| ancestors.contains(dir));
        found.extend(
            entries
                .map(ignore::DirEntry::into_path)
                .filter(|p| paths.contains(p)),
        );
    }
    found
}

/// What a [`scan`] reads below its root, as glob patterns: `.q` files,
/// configs, ignore files and repositories' excludes. (It also reads
/// `.ignore` files above the root and git's global excludes, left
/// unwatched: a client watches each pattern's base directory whole.)
pub(crate) const SCANNED: [&str; 5] = [
    "**/*.q",
    "**/.q-ls.json",
    "**/.gitignore",
    "**/.ignore",
    "**/.git/info/exclude",
];

/// The `.q` file at `path`, keyed by its URI, if it is one and readable.
pub(crate) fn read_q_file(path: &Path) -> Option<(Uri, Document)> {
    if path.extension().is_none_or(|x| x != "q") {
        return None;
    }
    let text = std::fs::read_to_string(path).ok()?;
    let uri = Uri::from_file_path(path)?;
    Some((uri, Document::new(text, 0)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scan_honours_ignores_and_finds_git_root() {
        let root = std::env::temp_dir().join(format!("q-ls-scan-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for (path, text) in [
            (".git/x.q", "x:1"),
            (".gitignore", "ignored/\n"),
            (".ignore", "fixtures/\n"),
            ("my dir/a.q", "a:1"),
            ("my dir/notes.txt", "x"),
            ("ignored/b.q", "b:1"),
            ("fixtures/c.q", "c:1"),
            (".hidden/d.q", "d:1"),
            ("my dir/.q-ls.json", "{}"),
            ("ignored/.q-ls.json", "{}"),
            (".hidden/.q-ls.json", "{}"),
        ] {
            let path = root.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }

        let (files, configs) = scan(&root, vec![]);
        assert_eq!(configs, [root.join("my dir")]);
        let uris: Vec<&str> = files.iter().map(|(u, _)| u.as_str()).collect();
        assert_eq!(uris.len(), 1, "only my dir/a.q expected: {uris:?}");
        assert!(
            uris[0].ends_with("my%20dir/a.q"),
            "spaces percent-encoded: {uris:?}"
        );
        // A skipped directory (a root scanned on its own) is not entered.
        let (files, configs) = scan(&root, vec![root.join("my dir")]);
        assert!(files.is_empty() && configs.is_empty());

        // A path is found exactly when the whole scan finds it: not through
        // a symlink below the root.
        std::os::unix::fs::symlink(root.join("my dir/a.q"), root.join("link.q")).unwrap();
        std::fs::create_dir_all(root.join("real")).unwrap();
        std::fs::write(root.join("real/e.q"), "e:1").unwrap();
        std::os::unix::fs::symlink(root.join("real"), root.join("linkdir")).unwrap();
        let cases = [
            ("", true),
            ("my dir", true),
            ("my dir/a.q", true),
            ("my dir/gone.q", false),
            ("ignored", false),
            ("ignored/b.q", false),
            ("fixtures/c.q", false),
            (".hidden", false),
            (".hidden/d.q", false),
            ("link.q", false),
            ("linkdir/e.q", false),
            ("real/e.q", true),
        ];
        let paths = cases.iter().map(|(p, _)| root.join(p)).collect();
        let found = scanned(BTreeMap::from([(root.clone(), paths)]));
        for (path, want) in cases {
            assert_eq!(found.contains(&root.join(path)), want, "{path}");
        }

        assert_eq!(find_git_root(&root.join("my dir/a.q")), Some(root.clone()));

        std::fs::remove_dir_all(&root).unwrap();
    }
}
