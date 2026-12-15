//! The LSP server: its state, and a handler for each request.
//! [`State`] holds the documents, the roots they lie in and when each root is
//! scanned; a feature's handler calls that feature's module.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::{RwLock, RwLockWriteGuard};
use tower_lsp_server::jsonrpc::{Error, Result};
// The whole LSP surface: dozens of request, response and capability types.
#[allow(clippy::wildcard_imports)]
use tower_lsp_server::ls_types::*;
use tower_lsp_server::{Client, LanguageServer};

use crate::config::Configs;
use crate::document::Document;
use crate::scan::{SCANNED, find_git_root, read_q_file, root_for, scan, scanned, watched_outside};
use crate::workspace_index::{WorkspaceIndex, file_path};

/// An indexed root: a workspace folder's git root (or the folder, outside
/// git). A closed file stays indexed only while a root contains it.
#[derive(Default)]
struct Root {
    /// The client's workspace folders in this root.
    folders: HashSet<PathBuf>,
    /// Found from an opened file: kept when its folders go.
    opened: bool,
    /// Its scan has finished (or failed). Until every root's has, files
    /// get only the diagnostics that read no other file, so a name defined
    /// in a file not yet scanned doesn't warn.
    indexed: bool,
    /// The scan it waits for: one started for an earlier root at its path,
    /// removed since, is not its own.
    scan: u64,
    /// The paths under it read from disk while its scan is pending, files
    /// and config directories: newer than the scan's copy, which may
    /// predate the change that made them.
    read: HashSet<PathBuf>,
    /// The roots inside it when its last scan started: the scan skips them,
    /// as their own scans index them, and its landing leaves their paths
    /// be.
    skip: Vec<PathBuf>,
    /// The files its scan reads outside it that are watched
    /// ([`watched_outside`], as its last scan started): a change to one
    /// scans it again.
    outside: Vec<PathBuf>,
}

/// A scan to run: of `root`, numbered `id`, skipping the roots `skip`.
#[derive(Debug, PartialEq)]
struct Scan {
    root: PathBuf,
    id: u64,
    skip: Vec<PathBuf>,
}

#[derive(Default)]
struct State {
    /// Every known document. Open documents hold the editor's text and are
    /// never overwritten from disk while open.
    index: WorkspaceIndex,
    open: HashSet<Uri>,
    roots: BTreeMap<PathBuf, Root>,
    /// The `.q-ls.json` of each directory in a root.
    configs: Configs,
    /// How many scans have started.
    scans: u64,
}

impl State {
    /// The innermost root containing `path`: of the roots that are its
    /// prefixes, the greatest.
    fn root_of(&self, path: &Path) -> Option<&Path> {
        innermost(&self.roots, path)
    }

    /// `paths` grouped by the innermost root containing each; a path in
    /// no root is left out.
    fn by_root(&self, paths: impl IntoIterator<Item = PathBuf>) -> BTreeMap<PathBuf, Vec<PathBuf>> {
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
    fn add_root(&mut self, root: PathBuf, folder: Option<PathBuf>) -> Option<Scan> {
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
    fn rescan(&mut self, dirs: &[PathBuf], files: &[PathBuf]) -> Vec<Scan> {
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
    fn record_read(&mut self, path: &Path) {
        for (dir, root) in &mut self.roots {
            if !root.indexed && path.starts_with(dir) {
                root.read.insert(path.to_path_buf());
            }
        }
    }

    /// Forget the workspace folder `folder`, and its root once nothing
    /// keeps it, with the closed files and configs no root contains any
    /// more. A root gone before its scan landed has the root now holding
    /// it scan again for its files, which that root's scan may have
    /// skipped or dropped: those scans.
    fn remove_folder(&mut self, folder: &Path) -> Vec<Scan> {
        let mut pending = Vec::new();
        self.roots.retain(|path, root| {
            let gone = root.folders.remove(folder) && root.folders.is_empty() && !root.opened;
            if gone && !root.indexed {
                pending.push(path.clone());
            }
            !gone
        });
        let roots = &self.roots;
        drop_closed(&mut self.index, &self.open, &mut self.configs, |path| {
            innermost(roots, path).is_some()
        });
        let holders: Vec<PathBuf> = (pending.iter())
            .filter_map(|gone| innermost(&self.roots, gone).map(Path::to_path_buf))
            .collect();
        self.start_scans(|path| holders.iter().any(|h| h == path))
    }

    /// Add the `files` and `configs` of `root` (not of a root inside it,
    /// nor of one it skipped) that `scan` found, and drop those it no
    /// longer finds (open documents keep the editor's text, and paths read
    /// since the scan started keep theirs), and mark it indexed; the
    /// configs' load statuses, or `None` if `root` is no longer a root
    /// waiting for `scan` (a later scan's, or this one landed already).
    fn add_indexed(
        &mut self,
        root: &Path,
        scan: u64,
        files: Vec<(Uri, Document)>,
        configs: &[PathBuf],
    ) -> Option<Vec<String>> {
        let r = self
            .roots
            .get_mut(root)
            .filter(|r| r.scan == scan && !r.indexed)?;
        r.indexed = true;
        let read = std::mem::take(&mut r.read);
        let skip = r.skip.clone();
        let roots = &self.roots;
        let own = |path: &Path| {
            innermost(roots, path) == Some(root)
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
        Some(configs.iter().map(|dir| self.configs.load(dir)).collect())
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
    fn open_diagnostics(&self) -> Vec<(Uri, Vec<Diagnostic>, Option<i32>)> {
        self.open
            .iter()
            .filter_map(|u| self.diagnostics(u))
            .collect()
    }
}

pub struct QLanguageServer {
    client: Client,
    state: Arc<RwLock<State>>,
    /// The file watchers registered with the client, replaced one update
    /// at a time.
    watch: tokio::sync::Mutex<Watch>,
}

/// The client's file watchers.
#[derive(Default)]
struct Watch {
    /// The client takes patterns relative to a directory, so each root's
    /// scan can be watched whole, wherever it lies.
    relative: bool,
    /// Those registered, and their registration's id.
    watchers: Vec<FileSystemWatcher>,
    id: Option<String>,
    /// How many registrations have been sent, for fresh ids.
    sent: u64,
}

impl QLanguageServer {
    #[must_use]
    pub fn new(client: Client) -> Self {
        Self {
            client,
            state: Arc::default(),
            watch: tokio::sync::Mutex::default(),
        }
    }

    /// Have the client watch what each root's scan reads, wherever the
    /// root lies, if it takes relative patterns: below it ([`SCANNED`]),
    /// and outside it, each file from its own directory. Else those files
    /// below its workspace folders. New watchers are registered before the
    /// old ones go, so no change slips between.
    async fn watch(&self) {
        let mut watch = self.watch.lock().await;
        let globs: Vec<GlobPattern> = if watch.relative {
            let st = self.state.read().await;
            let below =
                (st.roots.keys()).flat_map(|root| SCANNED.map(|glob| (root.as_path(), glob)));
            let outside: BTreeSet<(&Path, &str)> = (st.roots.values())
                .flat_map(|root| &root.outside)
                .filter_map(|file| Some((file.parent()?, file.file_name()?.to_str()?)))
                .collect();
            below
                .chain(outside)
                .filter_map(|(base, pattern)| {
                    Some(GlobPattern::Relative(RelativePattern {
                        base_uri: OneOf::Right(Uri::from_file_path(base)?),
                        pattern: pattern.to_string(),
                    }))
                })
                .collect()
        } else {
            SCANNED
                .map(|glob| GlobPattern::String(glob.to_string()))
                .into()
        };
        let watchers: Vec<FileSystemWatcher> = (globs.into_iter())
            .map(|glob_pattern| FileSystemWatcher {
                glob_pattern,
                kind: None,
            })
            .collect();
        if watchers == watch.watchers {
            return;
        }
        let method = "workspace/didChangeWatchedFiles".to_string();
        watch.sent += 1;
        let id = format!("watch-files-{}", watch.sent);
        let options = DidChangeWatchedFilesRegistrationOptions {
            watchers: watchers.clone(),
        };
        let new = Registration {
            id: id.clone(),
            method: method.clone(),
            register_options: serde_json::to_value(options).ok(),
        };
        let _ = self.client.register_capability(vec![new]).await;
        if let Some(id) = watch.id.replace(id) {
            let _ = self
                .client
                .unregister_capability(vec![Unregistration { id, method }])
                .await;
        }
        watch.watchers = watchers;
    }

    /// Publish the diagnostics `batch` picks from `st`, holding `st` (as a
    /// reader) until they are sent. Notifications run concurrently, so a
    /// later change then waits, and its newer diagnostics can't be
    /// overtaken by these.
    async fn publish<B>(
        client: &Client,
        st: RwLockWriteGuard<'_, State>,
        batch: impl FnOnce(&State) -> B,
    ) where
        B: IntoIterator<Item = (Uri, Vec<Diagnostic>, Option<i32>)>,
    {
        let st = st.downgrade();
        for (uri, diags, version) in batch(&st) {
            client.publish_diagnostics(uri, diags, version).await;
        }
    }

    /// Run `f` on the document at `uri`, if known.
    async fn with_doc<T>(
        &self,
        uri: &Uri,
        f: impl FnOnce(&Document, &WorkspaceIndex) -> Option<T>,
    ) -> Result<Option<T>> {
        let st = self.state.read().await;
        Ok(st.index.get(uri).and_then(|doc| f(doc, &st.index)))
    }

    /// Run each of `scans` ([`Self::index_root`]).
    async fn index_roots(&self, scans: impl IntoIterator<Item = Scan>) {
        for scan in scans {
            self.index_root(scan).await;
        }
    }

    /// Index the `.q` files and `.q-ls.json` configs of a root in the
    /// background, as `scan`, then re-publish diagnostics for open
    /// documents. A scan that finishes after its root was removed is
    /// dropped, even if the root was added back.
    async fn index_root(&self, Scan { root, id, skip }: Scan) {
        let msg = format!("q-ls: indexing workspace at {}", root.display());
        self.client.log_message(MessageType::INFO, msg).await;

        let state = Arc::clone(&self.state);
        let client = self.client.clone();
        tokio::spawn(async move {
            let dir = root.clone();
            let scan = tokio::task::spawn_blocking(move || scan(&dir, skip));
            // The scan drops unreadable files, so only a parser panic (which
            // the fuzzer guards against) fails it: the panic hook reports it,
            // and the root counts as scanned, so other files' checks still run.
            let (files, configs) = scan.await.unwrap_or_default();
            let n = files.len();
            let mut st = state.write().await;
            let Some(statuses) = st.add_indexed(&root, id, files, &configs) else {
                return;
            };
            Self::publish(&client, st, State::open_diagnostics).await;
            for status in statuses {
                client.log_message(MessageType::INFO, status).await;
            }
            let msg = format!("q-ls: indexed {n} .q files");
            client.log_message(MessageType::INFO, msg).await;
        });
    }
}

impl LanguageServer for QLanguageServer {
    async fn initialize(&self, params: InitializeParams) -> Result<InitializeResult> {
        // Every workspace folder, else `rootUri`. Each is indexed from its
        // git root, so a client that sends a sub-folder (or Neovim sending
        // the file's parent dir) still gets the full repo.
        #[allow(deprecated)] // `root_uri`: older clients send only it.
        let folders: Vec<Uri> = match params.workspace_folders {
            Some(folders) if !folders.is_empty() => folders.into_iter().map(|f| f.uri).collect(),
            _ => params.root_uri.into_iter().collect(),
        };
        let watch = params
            .capabilities
            .workspace
            .and_then(|w| w.did_change_watched_files);
        self.watch.lock().await.relative =
            watch.and_then(|w| w.relative_pattern_support) == Some(true);
        let mut st = self.state.write().await;
        for folder in folders.iter().filter_map(file_path) {
            st.add_root(root_for(&folder), Some(folder));
        }
        drop(st);

        let (token_types, token_modifiers) = crate::semantic::legend();
        Ok(InitializeResult {
            capabilities: ServerCapabilities {
                text_document_sync: Some(TextDocumentSyncCapability::Options(
                    TextDocumentSyncOptions {
                        open_close: Some(true),
                        change: Some(TextDocumentSyncKind::INCREMENTAL),
                        ..Default::default()
                    },
                )),
                completion_provider: Some(CompletionOptions {
                    trigger_characters: Some(vec![".".into(), "`".into()]),
                    ..Default::default()
                }),
                hover_provider: Some(HoverProviderCapability::Simple(true)),
                definition_provider: Some(OneOf::Left(true)),
                references_provider: Some(OneOf::Left(true)),
                document_symbol_provider: Some(OneOf::Left(true)),
                workspace_symbol_provider: Some(OneOf::Left(true)),
                call_hierarchy_provider: Some(CallHierarchyServerCapability::Simple(true)),
                rename_provider: Some(OneOf::Right(RenameOptions {
                    prepare_provider: Some(true),
                    work_done_progress_options: WorkDoneProgressOptions::default(),
                })),
                semantic_tokens_provider: Some(
                    SemanticTokensServerCapabilities::SemanticTokensOptions(
                        SemanticTokensOptions {
                            legend: SemanticTokensLegend {
                                token_types,
                                token_modifiers,
                            },
                            full: Some(SemanticTokensFullOptions::Bool(true)),
                            ..Default::default()
                        },
                    ),
                ),
                workspace: Some(WorkspaceServerCapabilities {
                    workspace_folders: Some(WorkspaceFoldersServerCapabilities {
                        supported: Some(true),
                        change_notifications: Some(OneOf::Left(true)),
                    }),
                    file_operations: None,
                }),
                ..Default::default()
            },
            server_info: Some(ServerInfo {
                name: "q-ls".into(),
                version: Some(crate::VERSION.into()),
            }),
            // `None`: use the spec-default UTF-16, which `LineIndex` implements.
            offset_encoding: None,
        })
    }

    async fn initialized(&self, _: InitializedParams) {
        let msg = format!("q-ls {} initialized", crate::VERSION);
        self.client.log_message(MessageType::INFO, msg).await;

        self.watch().await;

        // With no root from the client, did_open detects it from the first
        // opened file instead.
        let roots: Vec<Scan> = self
            .state
            .read()
            .await
            .roots
            .iter()
            .map(|(path, root)| Scan {
                root: path.clone(),
                id: root.scan,
                skip: root.skip.clone(),
            })
            .collect();
        if roots.is_empty() {
            self.client
                .log_message(
                    MessageType::INFO,
                    "q-ls: no workspace root from client — will detect from first opened file",
                )
                .await;
        }
        self.index_roots(roots).await;
    }

    fn shutdown(&self) -> impl Future<Output = Result<()>> + Send {
        std::future::ready(Ok(()))
    }

    async fn did_open(&self, params: DidOpenTextDocumentParams) {
        let doc = params.text_document;
        let uri = doc.uri;

        // The document goes in first, so an edit sent meanwhile finds it.
        let mut st = self.state.write().await;
        st.open.insert(uri.clone());
        st.index
            .insert(uri.clone(), Document::new(doc.text, doc.version));
        // A file outside every root adds its git root.
        let (mut scan, mut rootless) = (None, None);
        if let Some(path) = file_path(&uri).filter(|path| st.root_of(path).is_none()) {
            match find_git_root(&path) {
                Some(root) => scan = st.add_root(root, None),
                None => rootless = Some(path),
            }
        }
        Self::publish(&self.client, st, State::open_diagnostics).await;
        if let Some(path) = rootless {
            let msg = format!(
                "q-ls: no .git root found for {}: it is indexed only while open",
                path.display()
            );
            self.client.log_message(MessageType::INFO, msg).await;
        }
        self.index_roots(scan).await;
        self.watch().await;
    }

    async fn did_change(&self, params: DidChangeTextDocumentParams) {
        let uri = params.text_document.uri;
        let mut st = self.state.write().await;
        let Some(doc) = st.index.get(&uri) else {
            return;
        };
        let doc = doc.with_changes(params.content_changes, params.text_document.version);
        st.index.insert(uri, doc);
        Self::publish(&self.client, st, State::open_diagnostics).await;
    }

    async fn did_close(&self, params: DidCloseTextDocumentParams) {
        // Where a scan would find it, the file is indexed as it is on
        // disk, without the edits never saved; elsewhere it goes. Its
        // diagnostics, of the editor's text, are cleared, with no version:
        // a closed document has none.
        let uri = params.text_document.uri;
        let mut st = self.state.write().await;
        st.open.remove(&uri);
        match file_path(&uri) {
            Some(path) => {
                let found = scanned(st.by_root([path.clone()])).contains(&path);
                st.reload(uri.clone(), &path, found)
            }
            None => st.index.remove(&uri),
        };
        let cleared = (uri, Vec::new(), None);
        Self::publish(&self.client, st, |st| {
            std::iter::once(cleared).chain(st.open_diagnostics())
        })
        .await;
    }

    async fn did_change_workspace_folders(&self, params: DidChangeWorkspaceFoldersParams) {
        // Removals first, so a folder both removed and added stays. An
        // added root re-publishes once it is indexed.
        let event = params.event;
        let mut st = self.state.write().await;
        let mut scans = Vec::new();
        for folder in event.removed.iter().filter_map(|f| file_path(&f.uri)) {
            scans.extend(st.remove_folder(&folder));
        }
        for folder in event.added.iter().filter_map(|f| file_path(&f.uri)) {
            scans.extend(st.add_root(root_for(&folder), Some(folder)));
        }
        if event.removed.is_empty() {
            drop(st);
        } else {
            Self::publish(&self.client, st, State::open_diagnostics).await;
        }
        self.index_roots(scans).await;
        self.watch().await;
    }

    /// Disk changes: a `.q-ls.json` in a root reloads that config, or is
    /// forgotten where a scan would not find its directory; a `.q` file
    /// not open is re-read, or dropped where a scan would not find it: the
    /// disk says which, whatever the event's type. An ignore file scans
    /// again each root it can change, within it or read from outside it.
    /// If anything changed, open documents' diagnostics are re-published.
    async fn did_change_watched_files(&self, params: DidChangeWatchedFilesParams) {
        // An atomic save reports a file twice (deleted, created): each
        // config loads once, each file is read once, and each root a changed
        // ignore file can change is scanned again once.
        let mut configs = BTreeSet::new();
        let mut files = HashMap::new();
        let mut ignores = BTreeSet::new();
        let mut touched = Vec::new();
        for FileEvent { uri, .. } in params.changes {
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
        // One walk per root decides the whole batch. It holds the lock, so
        // a later request sees the change.
        let mut st = self.state.write().await;
        let paths = configs
            .iter()
            .chain(&ignores)
            .chain(files.values())
            .cloned();
        let found = scanned(st.by_root(paths));
        let mut changed = false;
        let mut statuses = Vec::new();
        for dir in &configs {
            if st.root_of(dir).is_none() {
                continue;
            }
            changed = true;
            st.record_read(dir);
            if found.contains(dir) {
                statuses.push(st.configs.load(dir));
            } else {
                st.configs.forget(dir);
            }
        }
        for (uri, path) in files {
            if !st.open.contains(&uri) {
                changed |= st.reload(uri, &path, found.contains(&path));
            }
        }
        // An ignore file in a directory no scan enters changes nothing.
        let ignores: Vec<PathBuf> = ignores
            .into_iter()
            .filter(|dir| found.contains(dir))
            .collect();
        let rescans = st.rescan(&ignores, &touched);
        if changed || !rescans.is_empty() {
            Self::publish(&self.client, st, State::open_diagnostics).await;
        }
        for status in statuses {
            self.client.log_message(MessageType::INFO, status).await;
        }
        self.index_roots(rescans).await;
    }

    async fn completion(&self, params: CompletionParams) -> Result<Option<CompletionResponse>> {
        let tdp = params.text_document_position;
        self.with_doc(&tdp.text_document.uri, |doc, ws| {
            let items = crate::completion::complete(doc, tdp.position, ws);
            Some(CompletionResponse::Array(items))
        })
        .await
    }

    async fn hover(&self, params: HoverParams) -> Result<Option<Hover>> {
        let tdp = params.text_document_position_params;
        self.with_doc(&tdp.text_document.uri, |doc, ws| {
            crate::hover::hover(doc, tdp.position, ws)
        })
        .await
    }

    async fn goto_definition(
        &self,
        params: GotoDefinitionParams,
    ) -> Result<Option<GotoDefinitionResponse>> {
        let tdp = params.text_document_position_params;
        let uri = &tdp.text_document.uri;
        self.with_doc(uri, |doc, ws| {
            crate::goto_def::goto_definition(doc, tdp.position, uri, ws)
                .map(GotoDefinitionResponse::Array)
        })
        .await
    }

    async fn references(&self, params: ReferenceParams) -> Result<Option<Vec<Location>>> {
        let tdp = params.text_document_position;
        let uri = &tdp.text_document.uri;
        let include_decl = params.context.include_declaration;
        self.with_doc(uri, |doc, ws| {
            let locs = crate::references::find_references(doc, tdp.position, include_decl, uri, ws);
            Some(locs)
        })
        .await
    }

    async fn prepare_rename(
        &self,
        params: TextDocumentPositionParams,
    ) -> Result<Option<PrepareRenameResponse>> {
        self.with_doc(&params.text_document.uri, |doc, ws| {
            crate::rename::prepare_rename(doc, params.position, ws)
        })
        .await
    }

    async fn rename(&self, params: RenameParams) -> Result<Option<WorkspaceEdit>> {
        // A rename that would change what the code means is an error, so
        // the client shows why.
        let tdp = params.text_document_position;
        let uri = &tdp.text_document.uri;
        let st = self.state.read().await;
        let Some(doc) = st.index.get(uri) else {
            return Ok(None);
        };
        crate::rename::rename(doc, tdp.position, &params.new_name, uri, &st.index)
            .map_err(Error::invalid_params)
    }

    async fn semantic_tokens_full(
        &self,
        params: SemanticTokensParams,
    ) -> Result<Option<SemanticTokensResult>> {
        self.with_doc(&params.text_document.uri, |doc, _| {
            Some(SemanticTokensResult::Tokens(SemanticTokens {
                result_id: None,
                data: crate::semantic::semantic_tokens(doc),
            }))
        })
        .await
    }

    async fn document_symbol(
        &self,
        params: DocumentSymbolParams,
    ) -> Result<Option<DocumentSymbolResponse>> {
        self.with_doc(&params.text_document.uri, |doc, _| {
            Some(DocumentSymbolResponse::Nested(
                crate::symbols::document_symbols(doc),
            ))
        })
        .await
    }

    async fn prepare_call_hierarchy(
        &self,
        params: CallHierarchyPrepareParams,
    ) -> Result<Option<Vec<CallHierarchyItem>>> {
        let tdp = params.text_document_position_params;
        let uri = &tdp.text_document.uri;
        self.with_doc(uri, |doc, ws| {
            Some(crate::call_hierarchy::prepare(doc, tdp.position, uri, ws))
        })
        .await
    }

    async fn incoming_calls(
        &self,
        params: CallHierarchyIncomingCallsParams,
    ) -> Result<Option<Vec<CallHierarchyIncomingCall>>> {
        let st = self.state.read().await;
        Ok(Some(crate::call_hierarchy::incoming(
            &params.item,
            &st.index,
        )))
    }

    async fn outgoing_calls(
        &self,
        params: CallHierarchyOutgoingCallsParams,
    ) -> Result<Option<Vec<CallHierarchyOutgoingCall>>> {
        let st = self.state.read().await;
        Ok(Some(crate::call_hierarchy::outgoing(
            &params.item,
            &st.index,
        )))
    }

    async fn symbol(
        &self,
        params: WorkspaceSymbolParams,
    ) -> Result<Option<WorkspaceSymbolResponse>> {
        let st = self.state.read().await;
        let symbols = crate::workspace_symbols::workspace_symbols(&st.index, &params.query);
        Ok(Some(WorkspaceSymbolResponse::Nested(symbols)))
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
fn innermost<'a>(roots: &'a BTreeMap<PathBuf, Root>, path: &Path) -> Option<&'a Path> {
    roots
        .keys()
        .rev()
        .find(|r| path.starts_with(r))
        .map(PathBuf::as_path)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A root's scan skips the roots inside it when it starts, and its
    /// landing leaves their paths be. An inner root removed after its scan
    /// landed keeps its files; one removed before has the root now holding
    /// it scan again, whether that root's scan is pending or landed.
    #[test]
    fn scans_skip_inner_roots() {
        let path = |p: &str| PathBuf::from(p);
        let file = |p: &str| -> Uri { format!("file://{p}").parse().unwrap() };
        let found = || vec![(file("/r/in/a.q"), Document::new("a:1".into(), 0))];
        // (inner scan lands, outer lands before the removal)
        for (inner_lands, outer_lands) in [(true, false), (false, false), (false, true)] {
            let mut st = State::default();
            let inner = st.add_root(path("/r/in"), Some(path("/r/in"))).unwrap().id;
            if inner_lands {
                st.add_indexed(&path("/r/in"), inner, found(), &[]).unwrap();
            }
            let outer = st.add_root(path("/r"), Some(path("/r"))).unwrap().id;
            assert_eq!(st.roots[&path("/r")].skip, [path("/r/in")]);
            if outer_lands {
                st.add_indexed(&path("/r"), outer, vec![], &[]).unwrap();
            }
            let rescans = st.remove_folder(&path("/r/in"));
            let roots: Vec<&PathBuf> = rescans.iter().map(|scan| &scan.root).collect();
            let want = if inner_lands {
                vec![]
            } else {
                vec![path("/r")]
            };
            assert_eq!(roots, want.iter().collect::<Vec<_>>());
            let outer = rescans.first().map_or(outer, |scan| scan.id);
            let landing = if inner_lands { vec![] } else { found() };
            st.add_indexed(&path("/r"), outer, landing, &[]).unwrap();
            assert!(st.index.get(&file("/r/in/a.q")).is_some());
        }
        // A holder that skipped a root around it, removed since, scans again.
        let mut st = State::default();
        let a = st.add_root(path("/r/a"), Some(path("/r/a"))).unwrap();
        st.add_root(path("/r"), Some(path("/r"))).unwrap();
        st.add_root(path("/r/a/b"), Some(path("/r/a/b"))).unwrap();
        st.add_indexed(&path("/r/a"), a.id, vec![], &[]).unwrap();
        assert_eq!(st.remove_folder(&path("/r/a")), []);
        let rescans = st.remove_folder(&path("/r/a/b"));
        let roots: Vec<&PathBuf> = rescans.iter().map(|scan| &scan.root).collect();
        assert_eq!(roots, [&path("/r")]);
        // Only the innermost root now holding it scans again.
        let mut st = State::default();
        for root in ["/r/a/b", "/r/a", "/r"] {
            st.add_root(path(root), Some(path(root))).unwrap();
        }
        let rescans = st.remove_folder(&path("/r/a/b"));
        let roots: Vec<&PathBuf> = rescans.iter().map(|scan| &scan.root).collect();
        assert_eq!(roots, [&path("/r/a")]);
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
        let statuses = st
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
