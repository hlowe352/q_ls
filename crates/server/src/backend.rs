//! The LSP server: a handler for each request, over the [`State`] they share.
//! A feature's handler calls that feature's module.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::{RwLock, RwLockWriteGuard};
use tokio::task::JoinSet;
use tower_lsp_server::jsonrpc::{Error, Result};
// The whole LSP surface: dozens of request, response and capability types.
#[allow(clippy::wildcard_imports)]
use tower_lsp_server::ls_types::*;
use tower_lsp_server::{Client, LanguageServer};

use crate::document::Document;
use crate::scan::{SCANNED, find_git_root, root_for, scan, scanned};
use crate::state::{Scan, State};
use crate::workspace_index::{WorkspaceIndex, file_path};

#[derive(Clone)]
pub struct QLanguageServer {
    client: Client,
    state: Arc<RwLock<State>>,
    /// The file watchers registered with the client, replaced one update
    /// at a time.
    watch: Arc<tokio::sync::Mutex<Watch>>,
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
            watch: Arc::default(),
        }
    }

    /// Have the client watch what each root's scan reads, wherever the
    /// root lies, if it takes relative patterns: below it ([`SCANNED`]),
    /// and outside it, each file from its own directory. Else those files
    /// below its workspace folders. New watchers are registered before the
    /// old ones go, so no change slips between.
    async fn register(&self) {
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

    /// [Register](Self::register) the watchers in the background: a handler
    /// that waited for the client's answer would hold up `exit`, for ever if
    /// the client has died.
    fn watch(&self) {
        let server = self.clone();
        tokio::spawn(async move { server.register().await });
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

    /// Run `scans` in the background, all at once ([`Self::index_root`]),
    /// and those their configs start in turn.
    fn index_roots(&self, scans: impl IntoIterator<Item = Scan>) {
        let mut scans: Vec<Scan> = scans.into_iter().collect();
        let server = self.clone();
        tokio::spawn(async move {
            let mut running = JoinSet::new();
            loop {
                for scan in scans {
                    let server = server.clone();
                    running.spawn(async move { server.index_root(scan).await });
                }
                let Some(more) = running.join_next().await else {
                    break;
                };
                scans = more.unwrap_or_default();
            }
        });
    }

    /// Index the `.q` files and `.q-ls.json` configs of a root, as `scan`,
    /// then re-publish diagnostics for open documents; the scans its
    /// configs start. A scan that finishes after its root was removed is
    /// dropped, even if the root was added back.
    async fn index_root(&self, Scan { root, id, skip }: Scan) -> Vec<Scan> {
        let msg = format!("q-ls: indexing workspace at {}", root.display());
        self.client.log_message(MessageType::INFO, msg).await;

        let dir = root.clone();
        let scan = tokio::task::spawn_blocking(move || scan(&dir, skip));
        // The scan drops unreadable files, so only a parser panic (which
        // the fuzzer guards against) fails it: the panic hook reports it,
        // and the root counts as scanned, so other files' checks still run.
        let (files, configs) = scan.await.unwrap_or_default();
        let n = files.len();
        let mut st = self.state.write().await;
        let Some((statuses, scans)) = st.add_indexed(&root, id, files, &configs) else {
            return Vec::new();
        };
        Self::publish(&self.client, st, State::open_diagnostics).await;
        for status in statuses {
            self.client.log_message(MessageType::INFO, status).await;
        }
        let msg = format!("q-ls: indexed {n} .q files");
        self.client.log_message(MessageType::INFO, msg).await;
        // The configs may have added roots, or dropped some.
        self.watch();
        scans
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
        // Watching first, so that no change slips between a scan's read of a
        // file and the client's first look at it.
        let server = self.clone();
        tokio::spawn(async move {
            server.register().await;
            server.index_roots(roots);
        });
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
        self.index_roots(scan);
        self.watch();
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
        self.index_roots(scans);
        self.watch();
    }

    /// Disk changes: a `.q-ls.json` in a root reloads that config, or is
    /// forgotten where a scan would not find its directory; a `.q` file
    /// not open is re-read, or dropped where a scan would not find it: the
    /// disk says which, whatever the event's type. An ignore file scans
    /// again each root it can change, within it or read from outside it.
    /// A library a config now names is scanned, one none names any more goes.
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
        let mut rescans = st.rescan(&ignores, &touched);
        rescans.extend(st.settle());
        if changed || !rescans.is_empty() {
            Self::publish(&self.client, st, State::open_diagnostics).await;
        } else {
            drop(st);
        }
        for status in statuses {
            self.client.log_message(MessageType::INFO, status).await;
        }
        self.index_roots(rescans);
        self.watch();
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
        // A rename that would change what the code means, or a library, is
        // an error, so the client shows why.
        let tdp = params.text_document_position;
        let uri = &tdp.text_document.uri;
        let st = self.state.read().await;
        let Some(doc) = st.index.get(uri) else {
            return Ok(None);
        };
        let edit = crate::rename::rename(doc, tdp.position, &params.new_name, uri, &st.index)
            .map_err(Error::invalid_params)?;
        if let Some(edit) = &edit {
            st.check_rename(uri, edit).map_err(Error::invalid_params)?;
        }
        Ok(edit)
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
