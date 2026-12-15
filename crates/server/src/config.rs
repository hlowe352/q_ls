//! `.q-ls.json`: its settings, and which file's config applies where.

use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// Configuration loaded from a `.q-ls.json`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Globals, fully qualified, to skip when emitting "unresolved
    /// reference" warnings.
    /// Useful for names assigned dynamically (e.g. via `@[.proc;...]`).
    pub suppress_unresolved: BTreeSet<String>,
}

impl Config {
    /// Read `dir`'s `.q-ls.json`: the config (`None` without one, the
    /// defaults if it can't be parsed) and a status line for the log.
    pub fn load(dir: &Path) -> (Option<Self>, String) {
        let path = dir.join(".q-ls.json");
        let Ok(text) = std::fs::read_to_string(&path) else {
            return (None, format!("q-ls: no config file at {}", path.display()));
        };
        match serde_json::from_str::<Self>(&text) {
            Ok(cfg) => {
                let names: Vec<&str> = cfg.suppress_unresolved.iter().map(String::as_str).collect();
                let names = if names.is_empty() {
                    "none".to_string()
                } else {
                    names.join(", ")
                };
                let status = format!(
                    "q-ls: loaded {} (suppress_unresolved: {names})",
                    path.display()
                );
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

    /// The config of `file`: the nearest above it, else the defaults. Of
    /// the directories holding it, the innermost is the greatest.
    pub fn of(&self, file: &Path) -> &Config {
        static NONE: Config = Config {
            suppress_unresolved: BTreeSet::new(),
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
