//! Random workspaces on disk, changed in random steps while their scans run
//! in any order: once the scans end, [`State`] is what a fresh one makes of
//! the same disk, folders and files. A failure prints its seed and steps.

use std::fmt::Write;
use std::path::PathBuf;

use super::*;
use crate::scan::{root_for, scan};

const RUNS: u64 = 60;
const STEPS: usize = 30;

/// More scans than any step here can need.
const MOST_SCANS: usize = 100;

const DIRS: [&str; 8] = [
    "app",
    "app/src",
    "app/vendor",
    "app/vendor/sub",
    "lib",
    "lib/src",
    "lib/vendor",
    "other",
];

/// Those that may be git repositories.
const REPOSITORIES: [&str; 6] = [
    "app",
    "app/vendor",
    "app/vendor/sub",
    "lib",
    "lib/vendor",
    "other",
];

const IGNORED: [&str; 4] = ["vendor/", "src/", "sub/", "b.q"];

/// A splitmix64 generator.
struct Random(u64);

impl Random {
    /// A number below `n`.
    fn below(&mut self, n: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        usize::try_from((z ^ (z >> 31)) % n as u64).unwrap()
    }

    fn pick<'a>(&mut self, items: &[&'a str]) -> &'a str {
        items[self.below(items.len())]
    }
}

/// What a scan found, if it has read the disk.
type Found = Option<(Vec<(Uri, Document)>, Vec<PathBuf>)>;

struct Workspace {
    dir: PathBuf,
    random: Random,
    state: State,
    folders: BTreeSet<PathBuf>,
    running: Vec<(Scan, Found)>,
}

impl Workspace {
    fn new(seed: u64) -> Self {
        let name = format!("q-ls-random-{}-{seed}", std::process::id());
        let mut w = Self {
            dir: std::env::temp_dir().join(name),
            random: Random(seed),
            state: State::default(),
            folders: BTreeSet::new(),
            running: Vec::new(),
        };
        for dir in DIRS {
            std::fs::create_dir_all(w.dir.join(dir)).unwrap();
            std::fs::write(w.dir.join(dir).join("a.q"), "a:0").unwrap();
        }
        for dir in REPOSITORIES {
            if w.random.below(2) == 0 {
                eprintln!("  repository {dir}");
                std::fs::create_dir(w.dir.join(dir).join(".git")).unwrap();
            }
        }
        for _ in 0..8 {
            w.change_file();
        }
        w
    }

    /// Run `scans`: half read the disk at once, the rest as they land.
    fn start(&mut self, scans: impl IntoIterator<Item = Scan>) {
        for scan in scans {
            let now = self.random.below(2) == 0;
            let found = now.then(|| self::scan(&scan.root, scan.skip.clone()));
            self.running.push((scan, found));
        }
    }

    fn step(&mut self) {
        match self.random.below(8) {
            0 => {
                let dir = self.random.pick(&DIRS);
                eprintln!("  add folder {dir}");
                let folder = self.dir.join(dir);
                self.folders.insert(folder.clone());
                let scan = self.state.add_root(root_for(&folder), Some(folder));
                self.start(scan);
            }
            1 => {
                let dir = self.random.pick(&DIRS);
                eprintln!("  remove folder {dir}");
                let folder = self.dir.join(dir);
                self.folders.remove(&folder);
                let scans = self.state.remove_folder(&folder);
                self.start(scans);
            }
            2 => {
                let file = format!("{}/a.q", self.random.pick(&DIRS));
                let uri = Uri::from_file_path(self.dir.join(&file)).unwrap();
                if self.state.open.contains(&uri) {
                    eprintln!("  close {file}");
                    self.state.close(&uri);
                } else {
                    eprintln!("  open {file}");
                    let scan = self.state.open(uri, Document::new("edited:1".into(), 1));
                    self.start(scan);
                }
            }
            3 => self.land(),
            _ => self.change_file(),
        }
    }

    /// Write or remove a file, and tell the state.
    fn change_file(&mut self) {
        let dir = self.random.pick(&DIRS);
        let name = (self.random).pick(&["a.q", "b.q", ".q-ls.json", ".ignore", ".gitignore"]);
        let ignore = name.ends_with("ignore");
        let above = |root: &PathBuf| root.starts_with(self.dir.join(dir));
        if ignore
            && self.state.root_of(&self.dir.join(dir)).is_none()
            && self.state.roots.keys().any(above)
        {
            return; // No client watches an ignore file above every root.
        }
        let mut text = String::new();
        match name {
            ".q-ls.json" => {
                let up = "../".repeat(dir.split('/').count());
                let mut library = || match self.random.below(DIRS.len() + 1) {
                    0 => "missing".into(),
                    i => format!("{up}{}", DIRS[i - 1]),
                };
                let libraries = [library(), library()];
                text = serde_json::json!({ "libraries": libraries }).to_string();
            }
            ".ignore" | ".gitignore" => text += self.random.pick(&IGNORED),
            _ => write!(text, "a:{}", self.random.below(100)).unwrap(),
        }
        let path = self.dir.join(dir).join(name);
        if self.random.below(3) == 0 {
            eprintln!("  remove {dir}/{name}");
            let _ = std::fs::remove_file(&path);
        } else {
            eprintln!("  write {dir}/{name}: {text}");
            std::fs::write(&path, text).unwrap();
        }
        let scans = self.state.reread(Uri::from_file_path(path)).scans;
        self.start(scans);
    }

    /// Land one of the scans running, if any.
    fn land(&mut self) {
        if self.running.is_empty() {
            return;
        }
        let i = self.random.below(self.running.len());
        let (Scan { root, id, skip }, found) = self.running.swap_remove(i);
        eprintln!("  land scan {id} of {}", root.display());
        let (files, configs) = found.unwrap_or_else(|| scan(&root, skip));
        if let Some((_, scans)) = self.state.add_indexed(&root, id, files, &configs) {
            self.start(scans);
        }
    }

    /// Land every scan.
    fn finish(&mut self) {
        for _ in 0..MOST_SCANS {
            if self.running.is_empty() {
                return;
            }
            self.land();
        }
        panic!("scans without end");
    }

    /// The files indexed, with their text.
    fn files(&self) -> BTreeMap<&str, &str> {
        let files = self.state.index.files();
        files.map(|(uri, doc)| (uri.as_str(), doc.text())).collect()
    }

    /// Finish, and compare with a fresh state.
    fn check(&mut self) {
        eprintln!("  finish");
        self.finish();
        let mut fresh = Self {
            dir: self.dir.clone(),
            random: Random(0),
            state: State::default(),
            folders: BTreeSet::new(),
            running: Vec::new(),
        };
        eprintln!("  start afresh");
        for folder in &self.folders {
            let scan = (fresh.state).add_root(root_for(folder), Some(folder.clone()));
            fresh.start(scan);
        }
        // A root stays once a file outside every other was opened in it.
        for (root, _) in self.state.roots.iter().filter(|(_, r)| r.opened) {
            let scan = fresh.state.add_root(root.clone(), None);
            fresh.start(scan);
        }
        for uri in &self.state.open {
            let doc = Document::new("edited:1".into(), 1);
            fresh.state.open.insert(uri.clone());
            fresh.state.index.insert(uri.clone(), doc);
        }
        fresh.finish();
        assert_eq!(self.files(), fresh.files());
    }
}

#[test]
fn random_workspaces_match_fresh_ones() {
    for seed in 0..RUNS {
        eprintln!("seed {seed}");
        let mut w = Workspace::new(seed);
        for _ in 0..STEPS {
            w.step();
            if w.random.below(6) == 0 {
                w.check();
            }
        }
        w.check();
        std::fs::remove_dir_all(&w.dir).unwrap();
    }
}
