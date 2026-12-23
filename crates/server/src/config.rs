//! `.q-ls.json`: its settings, and which file's config applies where.

use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};

use crate::scan::root_for;

/// Configuration loaded from a `.q-ls.json`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Globals, fully qualified, to skip when emitting "unresolved
    /// reference" warnings.
    /// Useful for names assigned dynamically (e.g. via `@[.proc;...]`).
    pub suppress_unresolved: BTreeSet<String>,
    /// Directories of code the project loads, as written: relative to the
    /// config's directory ([`Self::library_roots`]).
    pub libraries: Vec<PathBuf>,
}

impl Config {
    /// Read `dir`'s `.q-ls.json`: the config (`None` without one, the
    /// defaults if it can't be parsed) and a status line for the log,
    /// naming each library that is no directory.
    pub fn load(dir: &Path) -> (Option<Self>, String) {
        let path = dir.join(".q-ls.json");
        let Ok(text) = std::fs::read_to_string(&path) else {
            return (None, format!("q-ls: no config file at {}", path.display()));
        };
        match serde_json::from_str::<Self>(&text) {
            Ok(cfg) => {
                let (libraries, missing) = cfg.library_roots(dir);
                let names = listed(&cfg.suppress_unresolved, String::to_string);
                let path = path.display();
                let mut status = format!("q-ls: loaded {path} (suppress_unresolved: {names}");
                for (key, dirs) in [("libraries", &libraries), ("libraries not found", &missing)] {
                    if !dirs.is_empty() {
                        let dirs = listed(dirs, |dir| dir.display().to_string());
                        status.extend(["; ", key, ": ", &dirs]);
                    }
                }
                status.push(')');
                (Some(cfg), status)
            }
            Err(e) => (
                Some(Self::default()),
                format!(
                    "q-ls: failed to parse {}: {e} — using defaults",
                    path.display()
                ),
            ),
        }
    }

    /// The [root](library_root) of each library that exists, for `dir`'s
    /// config, and the libraries that don't.
    fn library_roots(&self, dir: &Path) -> (Vec<PathBuf>, Vec<PathBuf>) {
        let libraries = self.libraries.iter().map(|lib| resolve(dir, lib));
        let (found, missing): (Vec<_>, _) = libraries.partition(|lib| lib.is_dir());
        let roots = found.iter().map(|lib| library_root(dir, lib)).collect();
        (roots, missing)
    }
}

/// `path`, relative to `dir`, with no `..` left in, as clients write paths.
/// Symlinks stay as they are, as in a scan's paths (`scan::scan`).
fn resolve(dir: &Path, path: &Path) -> PathBuf {
    let mut resolved = PathBuf::new();
    for part in dir.join(path).components() {
        if part == Component::ParentDir {
            resolved.pop();
        } else {
            resolved.push(part);
        }
    }
    resolved
}

/// The root indexed for the library `lib` that `dir`'s config names: as for
/// a workspace folder, unless that holds `dir` too, when it is `lib` alone,
/// which the project may ignore.
fn library_root(dir: &Path, lib: &Path) -> PathBuf {
    let root = root_for(lib);
    if dir.starts_with(&root) {
        lib.to_path_buf()
    } else {
        root
    }
}

/// `items`, each as `show` writes it, for a status line.
fn listed<'a, T: 'a>(
    items: impl IntoIterator<Item = &'a T>,
    show: impl Fn(&T) -> String,
) -> String {
    let items: Vec<String> = items.into_iter().map(show).collect();
    if items.is_empty() {
        "none".to_string()
    } else {
        items.join(", ")
    }
}

/// The configs of a workspace, by the directory holding each: a file takes
/// the nearest in its directory or above it, as `.gitignore` works, so
/// each git submodule of a project keeps its own.
#[derive(Default)]
pub struct Configs(BTreeMap<PathBuf, Config>);

impl Configs {
    /// Load `dir`'s `.q-ls.json`, or forget `dir`'s config if it has none;
    /// the status line for the log.
    pub fn load(&mut self, dir: &Path) -> String {
        let (config, status) = Config::load(dir);
        match config {
            Some(config) => self.0.insert(dir.to_path_buf(), config),
            None => self.0.remove(dir),
        };
        status
    }

    /// Forget `dir`'s config.
    pub fn forget(&mut self, dir: &Path) {
        self.0.remove(dir);
    }

    /// Keep only the configs of the directories `keep` accepts.
    pub fn retain(&mut self, mut keep: impl FnMut(&Path) -> bool) {
        self.0.retain(|dir, _| keep(dir));
    }

    /// The roots of the libraries that the configs of the directories `of`
    /// accepts name, as the disk now has them.
    pub fn library_roots(&self, of: impl Fn(&Path) -> bool) -> impl Iterator<Item = PathBuf> {
        (self.0.iter())
            .filter(move |(dir, _)| of(dir))
            .flat_map(|(dir, config)| config.library_roots(dir).0)
    }

    /// The config of `file`: the nearest above it, else the defaults. Of
    /// the directories holding it, the innermost is the greatest.
    pub fn of(&self, file: &Path) -> &Config {
        static NONE: Config = Config {
            suppress_unresolved: BTreeSet::new(),
            libraries: Vec::new(),
        };
        self.0
            .iter()
            .rev()
            .find_map(|(dir, config)| file.starts_with(dir).then_some(config))
            .unwrap_or(&NONE)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn load_missing_valid_and_invalid() {
        let dir = std::env::temp_dir().join(format!("q-ls-config-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join(".q-ls.json");
        let _ = std::fs::remove_file(&file);

        let (cfg, status) = Config::load(&dir);
        assert!(cfg.is_none() && status.contains("no config"));

        std::fs::write(&file, r#"{"suppress_unresolved": ["b", "a"]}"#).unwrap();
        let (cfg, status) = Config::load(&dir);
        assert_eq!(cfg.unwrap().suppress_unresolved.len(), 2);
        assert!(status.ends_with("(suppress_unresolved: a, b)"), "{status}");

        std::fs::write(&file, "{}").unwrap();
        assert!(
            Config::load(&dir)
                .1
                .ends_with("(suppress_unresolved: none)")
        );

        // Libraries are relative to the config, with no `..` left in.
        let name = dir.file_name().unwrap().to_str().unwrap();
        let json = format!(
            r#"{{"libraries": ["../{name}", "{}", "gone"]}}"#,
            dir.display()
        );
        std::fs::write(&file, json).unwrap();
        let (cfg, status) = Config::load(&dir);
        let (roots, missing) = cfg.unwrap().library_roots(&dir);
        assert_eq!(roots, [dir.clone(), dir.clone()]);
        assert_eq!(missing, [dir.join("gone")]);
        let shown = dir.display();
        let want = format!("; libraries: {shown}, {shown}; libraries not found: {shown}/gone)");
        assert!(status.ends_with(&want), "{status}");

        // One in another repository is all of it, one in the project's itself.
        for made in ["app/lib", "app/.git", "other/code", "other/.git"] {
            std::fs::create_dir_all(dir.join(made)).unwrap();
        }
        let app = dir.join("app");
        let json = r#"{"libraries": ["lib", "../other/code"]}"#;
        std::fs::write(app.join(".q-ls.json"), json).unwrap();
        let (roots, _) = Config::load(&app).0.unwrap().library_roots(&app);
        assert_eq!(roots, [app.join("lib"), dir.join("other")]);

        std::fs::write(&file, "not json").unwrap();
        let (cfg, status) = Config::load(&dir);
        assert!(cfg.unwrap().suppress_unresolved.is_empty() && status.contains("failed to parse"));

        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A file takes the nearest config above it.
    #[test]
    fn nearest_config_wins() {
        let root = std::env::temp_dir().join(format!("q-ls-configs-{}", std::process::id()));
        let mut configs = Configs::default();
        for dir in ["", "a", "a/b", "s"] {
            let dir = root.join(dir);
            std::fs::create_dir_all(&dir).unwrap();
            let name = dir.file_name().unwrap().to_str().unwrap();
            let json = format!(r#"{{"suppress_unresolved": ["{name}"]}}"#);
            std::fs::write(dir.join(".q-ls.json"), json).unwrap();
            configs.load(&dir);
        }
        let of = |configs: &Configs, file: &str| {
            let names = &configs.of(&root.join(file)).suppress_unresolved;
            names.iter().next().cloned().unwrap_or_default()
        };
        let top = root.file_name().unwrap().to_str().unwrap();
        #[rustfmt::skip]
        let cases = [
            ("x.q", top),
            ("a/x.q", "a"),
            ("a/b/c/x.q", "b"),
            ("ab/x.q", top),      // a sibling with a longer name
            ("/x.q", ""),          // outside every config
        ];
        for (file, want) in cases {
            assert_eq!(of(&configs, file), want, "{file}");
        }
        std::fs::remove_file(root.join("a/.q-ls.json")).unwrap();
        assert!(configs.load(&root.join("a")).contains("no config"));
        assert_eq!(of(&configs, "a/x.q"), top);
        configs.retain(|dir| !dir.starts_with(root.join("a")));
        assert_eq!(
            (of(&configs, "a/b/x.q"), of(&configs, "s/x.q")),
            (top.into(), "s".into())
        );
        std::fs::remove_dir_all(&root).unwrap();
    }
}
