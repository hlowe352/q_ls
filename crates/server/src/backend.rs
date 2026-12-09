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
use crate::workspace_index::WorkspaceIndex;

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
}

impl Root {
    /// Wait for `scan`, not indexed till it lands.
    fn wait_for(&mut self, scan: u64) {
        self.scan = scan;
        self.indexed = false;
        self.read.clear();
    }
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
    fn add_root(&mut self, root: PathBuf, folder: Option<PathBuf>) -> Option<u64> {
        let new = !self.roots.contains_key(&root);
        let entry = self.roots.entry(root).or_default();
        entry.opened |= folder.is_none();
        entry.folders.extend(folder);
        if !new {
            return None;
        }
        self.scans += 1;
        entry.wait_for(self.scans);
        Some(self.scans)
    }

    /// Start another scan of each root an ignore file in one of `dirs` can
    /// change: the innermost root holding the directory, and every root
    /// inside it (an `.ignore` applies across a nested repository); each
    /// with its scan's number.
    fn rescan(&mut self, dirs: &[PathBuf]) -> Vec<(PathBuf, u64)> {
        let holding: Vec<PathBuf> = dirs
            .iter()
            .filter_map(|dir| self.root_of(dir).map(Path::to_path_buf))
            .collect();
        let mut rescans = Vec::new();
        for (path, root) in &mut self.roots {
            if holding.contains(path) || dirs.iter().any(|dir| path.starts_with(dir)) {
                self.scans += 1;
                root.wait_for(self.scans);
                rescans.push((path.clone(), self.scans));
            }
        }
        rescans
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
    /// more.
    fn remove_folder(&mut self, folder: &Path) {
        self.roots.retain(|_, root| {
            !(root.folders.remove(folder) && root.folders.is_empty() && !root.opened)
        });
        let roots = &self.roots;
        drop_closed(&mut self.index, &self.open, &mut self.configs, |path| {
            innermost(roots, path).is_some()
        });
    }

    /// Add the `files` and `configs` of `root` (not of a root inside it)
    /// that `scan` found, and drop those it no longer finds (open documents
    /// keep the editor's text, and paths read since the scan started keep
    /// theirs), and mark it indexed; the configs' load statuses, or `None`
    /// if `root` is no longer a root waiting for `scan` (a later scan's, or
    /// this one landed already).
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
        let roots = &self.roots;
        let own = |path: &Path| innermost(roots, path) == Some(root) && !read.contains(path);
        let files: Vec<(PathBuf, Uri, Document)> = files
            .into_iter()
            .filter_map(|(uri, doc)| Some((uri.to_file_path()?.into_owned(), uri, doc)))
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
            let path = uri.to_file_path().unwrap_or_default();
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
}

impl QLanguageServer {
    #[must_use]
    pub fn new(client: Client) -> Self {
        Self {
            client,
            state: Arc::default(),
        }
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

    /// Track `folder` (or, for `None`, an opened file) under `root`, and
    /// index the root if it is new.
    async fn add_root(&self, root: PathBuf, folder: Option<PathBuf>) {
        let scan = self.state.write().await.add_root(root.clone(), folder);
        if let Some(scan) = scan {
            self.index_workspace(root, scan).await;
        }
    }

    /// Index the `.q` files and `.q-ls.json` configs of `root` in the
    /// background, as its scan `id`, then re-publish diagnostics for open
    /// documents. A scan that finishes after its root was removed is
    /// dropped, even if the root was added back.
    async fn index_workspace(&self, root: PathBuf, id: u64) {
        let msg = format!("q-ls: indexing workspace at {}", root.display());
        self.client.log_message(MessageType::INFO, msg).await;

        let state = Arc::clone(&self.state);
        let client = self.client.clone();
        tokio::spawn(async move {
            let dir = root.clone();
            let scan = tokio::task::spawn_blocking(move || scan(&dir));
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

        let watchers = DidChangeWatchedFilesRegistrationOptions {
            watchers: ["**/*.q", "**/.q-ls.json", "**/.gitignore", "**/.ignore"]
                .map(|glob| FileSystemWatcher {
                    glob_pattern: GlobPattern::String(glob.to_string()),
                    kind: None,
                })
                .into(),
        };
        let registration = Registration {
            id: "watch-files".to_string(),
            method: "workspace/didChangeWatchedFiles".to_string(),
            register_options: serde_json::to_value(watchers).ok(),
        };
        let _ = self.client.register_capability(vec![registration]).await;

        // With no root from the client, did_open detects it from the first
        // opened file instead.
        let roots: Vec<(PathBuf, u64)> = self
            .state
            .read()
            .await
            .roots
            .iter()
            .map(|(path, root)| (path.clone(), root.scan))
            .collect();
        for (root, scan) in &roots {
            self.index_workspace(root.clone(), *scan).await;
        }
        if roots.is_empty() {
            self.client
                .log_message(
                    MessageType::INFO,
                    "q-ls: no workspace root from client — will detect from first opened file",
                )
                .await;
        }
    }

    fn shutdown(&self) -> impl Future<Output = Result<()>> + Send {
        std::future::ready(Ok(()))
    }

    async fn did_open(&self, params: DidOpenTextDocumentParams) {
        let doc = params.text_document;
        let uri = doc.uri;

        // A file outside every root adds its git root.
        match file_path(&uri) {
            Some(path) if self.state.read().await.root_of(&path).is_none() => {
                if let Some(git_root) = find_git_root(&path) {
                    self.add_root(git_root, None).await;
                } else {
                    let msg = format!(
                        "q-ls: no .git root found for {}: it is indexed only while open",
                        path.display()
                    );
                    self.client.log_message(MessageType::INFO, msg).await;
                }
            }
            _ => {}
        }

        let mut st = self.state.write().await;
        st.open.insert(uri.clone());
        st.index.insert(uri, Document::new(doc.text, doc.version));
        Self::publish(&self.client, st, State::open_diagnostics).await;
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
        if !event.removed.is_empty() {
            let mut st = self.state.write().await;
            for folder in event.removed.iter().filter_map(|f| file_path(&f.uri)) {
                st.remove_folder(&folder);
            }
            Self::publish(&self.client, st, State::open_diagnostics).await;
        }
        for folder in event.added.iter().filter_map(|f| file_path(&f.uri)) {
            self.add_root(root_for(&folder), Some(folder)).await;
        }
    }

    /// Disk changes: a `.q-ls.json` in a root reloads that config, or is
    /// forgotten where a scan would not find its directory; a `.q` file
    /// not open is re-read, or dropped where a scan would not find it: the
    /// disk says which, whatever the event's type. If anything changed,
    /// open documents' diagnostics are re-published.
    async fn did_change_watched_files(&self, params: DidChangeWatchedFilesParams) {
        // An atomic save reports a file twice (deleted, created): each
        // config loads once, each file is read once, and each root a changed
        // ignore file can change is scanned again once.
        let mut configs = BTreeSet::new();
        let mut files = HashMap::new();
        let mut ignores = BTreeSet::new();
        for FileEvent { uri, .. } in params.changes {
            match file_path(&uri) {
                Some(path) if path.ends_with(".q-ls.json") => {
                    configs.extend(path.parent().map(Path::to_path_buf));
                }
                Some(path) if path.ends_with(".gitignore") || path.ends_with(".ignore") => {
                    ignores.extend(path.parent().map(Path::to_path_buf));
                }
                Some(path) => {
                    files.insert(uri, path);
                }
                None => {}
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
        let rescans = st.rescan(&ignores);
        if changed || !rescans.is_empty() {
            Self::publish(&self.client, st, State::open_diagnostics).await;
        }
        for status in statuses {
            self.client.log_message(MessageType::INFO, status).await;
        }
        for (root, scan) in rescans {
            self.index_workspace(root, scan).await;
        }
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

fn file_path(uri: &Uri) -> Option<PathBuf> {
    uri.to_file_path().map(std::borrow::Cow::into_owned)
}

/// The root indexed for workspace folder `folder`: its git root, else
/// itself.
pub(crate) fn root_for(folder: &Path) -> PathBuf {
    find_git_root(folder).unwrap_or_else(|| folder.to_path_buf())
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
        .filter(|uri| uri.to_file_path().is_some_and(|p| !keep(&p)))
        .cloned()
        .collect();
    for uri in gone {
        index.remove(&uri);
    }
    configs.retain(keep);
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

/// Walk up from `path` to the nearest directory containing `.git`.
fn find_git_root(path: &Path) -> Option<PathBuf> {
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
/// symlink below `root` is skipped: it names a file or directory again. Honours
/// `.gitignore`/`.ignore` files and skips hidden directories, the same way
/// ripgrep does.
pub(crate) fn scan(root: &Path) -> (Vec<(Uri, Document)>, Vec<PathBuf>) {
    let mut files = Vec::new();
    let mut configs = Vec::new();
    for entry in walk(root, |_| true) {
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
fn scanned(groups: BTreeMap<PathBuf, Vec<PathBuf>>) -> HashSet<PathBuf> {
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

/// The `.q` file at `path`, keyed by its URI, if it is one and readable.
fn read_q_file(path: &Path) -> Option<(Uri, Document)> {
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
        let scan = st.add_root(root.clone(), Some(root.clone())).unwrap();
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
        let r = st.add_root(PathBuf::from("/r"), None).unwrap();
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
        let s = st.add_root(PathBuf::from("/s"), None).unwrap();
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
        let o = st.add_root(outer.clone(), None).unwrap();
        let i = st.add_root(inner.clone(), None).unwrap();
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
        let first = st.add_root(inner.clone(), Some(inner.clone())).unwrap();
        st.reload(uri("saved.q"), &path("saved.q"), true);
        st.remove_folder(&inner);
        let second = st.add_root(inner.clone(), Some(inner.clone())).unwrap();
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
        let first = st.add_root(r.clone(), None).unwrap();
        let inner_scan = st.add_root(inner.clone(), None).unwrap();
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

        let rescans = st.rescan(std::slice::from_ref(&r));
        let dirs: Vec<&PathBuf> = rescans.iter().map(|(dir, _)| dir).collect();
        assert_eq!(dirs, [&r, &inner]);
        // A config loaded while the scans run is newer than their copies.
        st.record_read(&r.join("late"));
        st.configs.load(&r.join("late"));
        // The outer scan also walks the inner root's files: they are not its own.
        let outer_files = vec![(file("kept.q"), doc("x:1")), (file("in/b.q"), doc("b:1"))];
        st.add_indexed(&r, rescans[0].1, outer_files, &[]).unwrap();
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
        st.add_indexed(&inner, rescans[1].1, vec![], &[]).unwrap();
        assert!(!indexed(&st, "in/a.q") && !suppressed(&st, "in"));
        std::fs::remove_dir_all(&r).unwrap();
    }

    #[test]
    fn scan_honours_ignores_and_finds_git_root() {
        let root = std::env::temp_dir().join(format!("q-ls-backend-{}", std::process::id()));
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

        let (files, configs) = scan(&root);
        assert_eq!(configs, [root.join("my dir")]);
        let uris: Vec<&str> = files.iter().map(|(u, _)| u.as_str()).collect();
        assert_eq!(uris.len(), 1, "only my dir/a.q expected: {uris:?}");
        assert!(
            uris[0].ends_with("my%20dir/a.q"),
            "spaces percent-encoded: {uris:?}"
        );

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
