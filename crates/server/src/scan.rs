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
/// configs, ignore files and repositories' excludes. What of it outside
/// the root is watched is [`watched_outside`].
pub(crate) const SCANNED: [&str; 5] = [
    "**/*.q",
    "**/.q-ls.json",
    "**/.gitignore",
    "**/.ignore",
    "**/.git/info/exclude",
];

/// The files a [`scan`] of `root` reads outside it that a client can
/// watch: in a repository, git's global excludes and a worktree's shared
/// `info/exclude`, where their directory is [`watchable`]. (The `.ignore`
/// files of its ancestors are never: their directories hold the root.
/// A `.gitignore` above a repository's root doesn't apply to it, nor a
/// git file outside one.) The `ignore` crate doesn't say what a walk
/// read, so this follows its rules: a change to them goes unwatched.
pub(crate) fn watched_outside(root: &Path) -> Vec<PathBuf> {
    let git = root.join(".git");
    if !git.exists() {
        return Vec::new();
    }
    let shared = common_dir(&git).map(|dir| dir.join("info/exclude"));
    let home = std::env::home_dir();
    [ignore::gitignore::gitconfig_excludes_path(), shared]
        .into_iter()
        .flatten()
        .filter(|file| (file.parent()).is_some_and(|dir| watchable(dir, root, home.as_deref())))
        .collect()
}

/// Whether a client may watch `dir`: it exists (a file in it may come and
/// go), and it holds neither `root` nor the home directory, as a client
/// watches a pattern's base directory whole (Neovim recursively).
fn watchable(dir: &Path, root: &Path, home: Option<&Path>) -> bool {
    dir.is_dir() && !root.starts_with(dir) && home.is_none_or(|home| !home.starts_with(dir))
}

/// The repository directory a worktree's `.git` file shares: its
/// `commondir`, read from the directory its `gitdir:` line names (as the
/// `ignore` crate reads it), with no `..` left in, as a client reports
/// paths. `None` for a `.git` directory or a submodule's file.
fn common_dir(git: &Path) -> Option<PathBuf> {
    let file = std::fs::read_to_string(git).ok()?;
    let gitdir = PathBuf::from(file.lines().next()?.strip_prefix("gitdir: ")?);
    let common = std::fs::read_to_string(gitdir.join("commondir")).ok()?;
    gitdir.join(common.lines().next()?).canonicalize().ok()
}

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

    /// What a scan reads outside its root that a client watches: a
    /// worktree's shared excludes, not a submodule's or those of a folder
    /// outside git, nor ancestors' `.ignore` files. (The global excludes
    /// depend on the host: `relative_watchers_cover_files_read_outside_roots`
    /// sets them.)
    #[test]
    fn watched_outside_finds_shared_excludes() {
        let t = std::env::temp_dir().join(format!("q-ls-outside-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&t);
        std::fs::create_dir_all(&t).unwrap();
        let t = t.canonicalize().unwrap();
        let wt = t.join("main/.git/worktrees/w");
        let sub = t.join("main/.git/modules/s");
        for (path, text) in [
            (".ignore", ""),
            ("main/.git/info/exclude", ""),
            ("main/.git/worktrees/w/commondir", "../..\n"),
            ("main/.git/modules/s/HEAD", ""),
            ("wt/.git", &format!("gitdir: {}\n", wt.display())),
            ("sub/.git", &format!("gitdir: {}\n", sub.display())),
            ("plain/x.q", ""),
        ] {
            let path = t.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        // Only what lies in `t`: the host's global excludes are left out.
        let outside = |root: &str| -> Vec<PathBuf> {
            let mut files = watched_outside(&t.join(root));
            files.retain(|f| f.starts_with(&t));
            files
        };
        assert_eq!(outside("wt"), [t.join("main/.git/info/exclude")]);
        // A `.git` directory's own excludes lie inside its root.
        for root in ["sub", "main"] {
            assert_eq!(outside(root), [] as [PathBuf; 0], "{root}");
        }
        assert_eq!(watched_outside(&t.join("plain")), [] as [PathBuf; 0]);

        let home = t.join("home");
        std::fs::create_dir_all(home.join(".config/git")).unwrap();
        for (dir, want) in [
            ("home/.config/git", true),
            ("main/.git/info", true),
            ("home", false),
            ("", false),
            ("wt", false),
            ("gone", false),
        ] {
            assert_eq!(
                watchable(&t.join(dir), &t.join("wt"), Some(&home)),
                want,
                "{dir}"
            );
        }
        assert!(watchable(&t.join("home"), &t.join("wt"), None));
        std::fs::remove_dir_all(&t).unwrap();
    }
}
