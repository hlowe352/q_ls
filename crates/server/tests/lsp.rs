//! End-to-end tests: run the `q-ls` binary over stdio and talk LSP to it,
//! the way an editor does. Unit tests cover each feature's logic; these
//! cover the wiring in `backend.rs` (document sync, indexing, file
//! watching, config, root detection) and that every request is routed.

use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

const TIMEOUT: Duration = Duration::from_secs(10);

/// A temporary git workspace, removed on drop.
struct Workspace(PathBuf);

impl Workspace {
    fn new(name: &str, files: &[(&str, &str)]) -> Self {
        let dir = std::env::temp_dir().join(format!("q-ls-e2e-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(".git")).unwrap();
        let ws = Self(dir.canonicalize().unwrap());
        for (path, text) in files {
            ws.write(path, text);
        }
        ws
    }

    fn write(&self, path: &str, text: &str) {
        std::fs::write(self.0.join(path), text).unwrap();
    }

    fn uri(&self, path: &str) -> String {
        uri(&self.0.join(path))
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn uri(path: &Path) -> String {
    format!("file://{}", path.display())
}

/// A running server plus the client half of the connection.
struct Server {
    child: Child,
    stdin: ChildStdin,
    inbox: Receiver<Value>,
    /// Notifications that arrived while waiting for something else.
    notes: Vec<Value>,
    next_id: i64,
}

impl Server {
    /// Start the server and complete the `initialize` handshake.
    fn start(root: Option<&Path>) -> (Self, Value) {
        let root_uri = root.map_or(Value::Null, |r| json!(uri(r)));
        Self::start_with(
            json!({ "processId": null, "rootUri": root_uri, "capabilities": {} }),
            None,
        )
    }

    /// A server with no root, whose working directory is `cwd`.
    fn start_in(cwd: &Path) -> (Self, Value) {
        Self::start_with(
            json!({ "processId": null, "rootUri": null, "capabilities": {} }),
            Some(cwd),
        )
    }

    /// Start the server with workspace folders `roots`.
    fn start_folders(roots: &[&Path]) -> (Self, Value) {
        let folders: Vec<Value> = roots
            .iter()
            .map(|r| json!({ "uri": uri(r), "name": "f" }))
            .collect();
        Self::start_with(
            json!({ "processId": null, "workspaceFolders": folders, "capabilities": {} }),
            None,
        )
    }

    fn start_with(init_params: Value, cwd: Option<&Path>) -> (Self, Value) {
        let mut command = Command::new(env!("CARGO_BIN_EXE_q-ls"));
        if let Some(cwd) = cwd {
            command.current_dir(cwd);
        }
        Self::spawn(init_params, command)
    }

    /// Start the server as `command` runs it.
    fn spawn(init_params: Value, mut command: Command) -> (Self, Value) {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdout = BufReader::new(child.stdout.take().unwrap());
        let (tx, inbox) = channel();
        std::thread::spawn(move || {
            loop {
                let mut len = 0;
                loop {
                    let mut line = String::new();
                    if stdout.read_line(&mut line).unwrap_or(0) == 0 {
                        return;
                    }
                    match line.trim_end() {
                        "" => break,
                        h => {
                            if let Some(n) = h.strip_prefix("Content-Length: ") {
                                len = n.parse().unwrap();
                            }
                        }
                    }
                }
                let mut body = vec![0; len];
                stdout.read_exact(&mut body).unwrap();
                if tx.send(serde_json::from_slice(&body).unwrap()).is_err() {
                    return;
                }
            }
        });
        let stdin = child.stdin.take().unwrap();
        let mut server = Self {
            child,
            stdin,
            inbox,
            notes: Vec::new(),
            next_id: 0,
        };
        let init = server.request("initialize", init_params);
        server.notify("initialized", json!({}));
        (server, init)
    }

    fn write(&mut self, msg: &Value) -> std::io::Result<()> {
        let body = msg.to_string();
        write!(self.stdin, "Content-Length: {}\r\n\r\n{body}", body.len())?;
        self.stdin.flush()
    }

    fn send(&mut self, msg: &Value) {
        self.write(msg).unwrap();
    }

    fn notify(&mut self, method: &str, params: Value) {
        let mut msg = json!({ "jsonrpc": "2.0", "method": method });
        msg["params"] = params;
        self.send(&msg);
    }

    /// Next message from the server, answering its own requests (e.g.
    /// `client/registerCapability`) and stashing notifications.
    fn pump(&mut self) -> Value {
        let msg = self.inbox.recv_timeout(TIMEOUT).expect("server went quiet");
        if msg.get("method").is_some() {
            if let Some(id) = msg.get("id") {
                let reply = json!({ "jsonrpc": "2.0", "id": id, "result": null });
                self.send(&reply);
            }
            self.notes.push(msg.clone());
        }
        msg
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        self.try_request(method, params)
            .unwrap_or_else(|e| panic!("{method} failed: {e}"))
    }

    /// A request's result, or its error.
    fn try_request(&mut self, method: &str, params: Value) -> Result<Value, Value> {
        self.next_id += 1;
        let id = self.next_id;
        let mut msg = json!({ "jsonrpc": "2.0", "id": id, "method": method });
        msg["params"] = params;
        self.send(&msg);
        loop {
            let msg = self.pump();
            if msg.get("method").is_none() && msg["id"] == id {
                return match msg.get("error") {
                    Some(error) => Err(error.clone()),
                    None => Ok(msg["result"].clone()),
                };
            }
        }
    }

    /// Wait for (and consume) the first notification matching `pred`.
    fn wait_for(&mut self, method: &str, pred: impl Fn(&Value) -> bool) -> Value {
        loop {
            if let Some(i) = self
                .notes
                .iter()
                .position(|n| n["method"] == method && pred(&n["params"]))
            {
                return self.notes.remove(i)["params"].clone();
            }
            self.pump();
        }
    }

    fn wait_indexed(&mut self) -> String {
        let log = self.wait_for("window/logMessage", |p| {
            p["message"].as_str().is_some_and(|m| m.contains("indexed"))
        });
        log["message"].as_str().unwrap().to_string()
    }

    fn open(&mut self, uri: &str, text: &str) -> Value {
        self.notify(
            "textDocument/didOpen",
            json!({ "textDocument": { "uri": uri, "languageId": "q", "version": 1, "text": text } }),
        );
        self.diagnostics(uri)
    }

    fn diagnostics(&mut self, uri: &str) -> Value {
        self.wait_for("textDocument/publishDiagnostics", |p| p["uri"] == uri)
    }

    /// The last diagnostics for `uri` received so far, dropping earlier
    /// ones: after `wait_indexed`, those of the finished scan, which
    /// publishes every open file before it logs.
    fn last_diagnostics(&mut self, uri: &str) -> Value {
        let mut last = None;
        self.notes.retain(|n| {
            let hit = n["method"] == "textDocument/publishDiagnostics" && n["params"]["uri"] == uri;
            if hit {
                last = Some(n["params"].clone());
            }
            !hit
        });
        last.expect("no diagnostics for the open file")
    }

    /// `textDocument/<method>` at `(line, character)` in `uri`.
    fn at(&mut self, method: &str, uri: &str, line: u32, character: u32, extra: Value) -> Value {
        let mut params = json!({
            "textDocument": { "uri": uri },
            "position": { "line": line, "character": character },
        });
        if let (Value::Object(p), Value::Object(e)) = (&mut params, extra) {
            p.extend(e);
        }
        self.request(&format!("textDocument/{method}"), params)
    }

    fn completion_labels(&mut self, uri: &str, line: u32, character: u32) -> Vec<String> {
        let items = self.at("completion", uri, line, character, json!({}));
        items
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["label"].as_str().unwrap().to_string())
            .collect()
    }
}

impl Server {
    /// `shutdown` + `exit`, returning whether the process exited cleanly.
    fn stop(&mut self) -> bool {
        self.request("shutdown", Value::Null);
        self.notify("exit", Value::Null);
        self.child.wait().is_ok_and(|s| s.success())
    }
}

impl Drop for Server {
    /// Ask the server to exit rather than killing it (a killed process never
    /// writes its coverage profile), then reap it. A panicking test may have
    /// found the server hung, so kill it instead.
    fn drop(&mut self) {
        if std::thread::panicking() {
            let _ = self.child.kill();
        } else {
            let _ = self.write(&json!({ "jsonrpc": "2.0", "method": "exit" }));
        }
        let _ = self.child.wait();
    }
}

fn messages(diags: &Value) -> Vec<String> {
    diags["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["message"].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn initialize_and_index_respect_ignore_files() {
    let ws = Workspace::new(
        "init",
        &[
            ("a.q", "helper:{x+1}"),
            ("b.q", "helper 1"),
            ("skip.q", "skipped:1"),
            (".gitignore", "skip.q\n"),
        ],
    );
    let (mut s, init) = Server::start(Some(&ws.0));
    let caps = &init["capabilities"];
    for cap in [
        "completionProvider",
        "hoverProvider",
        "definitionProvider",
        "referencesProvider",
        "documentSymbolProvider",
        "renameProvider",
        "semanticTokensProvider",
    ] {
        assert!(!caps[cap].is_null(), "missing {cap}: {caps}");
    }
    let folders = &caps["workspace"]["workspaceFolders"];
    assert_eq!(
        folders,
        &json!({ "supported": true, "changeNotifications": true })
    );
    assert_eq!(init["serverInfo"]["version"], q_ls::VERSION);
    assert_eq!(s.wait_indexed(), "q-ls: indexed 2 .q files");
    // The `**/*.q` file watcher was registered.
    assert!(
        s.notes
            .iter()
            .any(|n| n["method"] == "client/registerCapability"),
        "no watcher registration: {:?}",
        s.notes
    );
    let initialized = format!("q-ls {} initialized", q_ls::VERSION);
    assert!(
        s.notes
            .iter()
            .any(|n| n["params"]["message"] == initialized),
        "no {initialized:?} log: {:?}",
        s.notes
    );
}

/// Run `q-ls check path` in `dir`: its exit code, stdout and stderr.
fn check(dir: &Path, path: &str) -> (Option<i32>, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_q-ls"))
        .args(["check", path])
        .current_dir(dir)
        .output()
        .unwrap();
    let text = |b: Vec<u8>| String::from_utf8(b).unwrap();
    (out.status.code(), text(out.stdout), text(out.stderr))
}

/// `q-ls check` prints the diagnostics of the files under its path,
/// relative to the current directory, each with the nearest config above
/// it, and exits 1 if there are any, 0 if none, 2 if the path holds no
/// indexed `.q` file.
#[test]
fn check_prints_diagnostics_under_a_path() {
    let ws = Workspace::new(
        "check",
        &[
            ("a.q", "f:{x}\nfoo 1\nf[1"),
            ("b.q", "f 2"),
            ("ign.q", "zz"),
            (".gitignore", "ign.q\n"),
            (".q-ls.json", r#"{ "suppress_unresolved": ["g"] }"#),
        ],
    );
    std::fs::create_dir(ws.0.join("sub")).unwrap();
    ws.write("sub/c.q", "g 1; bar");
    let run = |path: &str| {
        let (code, out, _) = check(&ws.0, path);
        (code, out)
    };
    let bar = "sub/c.q:1:6: warning: unresolved reference `bar`\n";
    let all = format!(
        "a.q:2:1: warning: unresolved reference `foo`\n\
         a.q:3:4: error: expected RBracket\n{bar}"
    );
    assert_eq!(run("."), (Some(1), all));
    assert_eq!(run("sub"), (Some(1), bar.to_string()));
    assert_eq!(run("b.q"), (Some(0), String::new()));
    for path in ["missing", "ign.q", ".gitignore"] {
        assert_eq!(run(path), (Some(2), String::new()), "{path}");
    }
    // A config in a sub-directory (a git submodule's) replaces the root's
    // for the files under it.
    ws.write("sub/.q-ls.json", r#"{ "suppress_unresolved": ["bar"] }"#);
    let g = "sub/c.q:1:1: warning: unresolved reference `g`\n";
    assert_eq!(run("sub"), (Some(1), g.to_string()));
    std::fs::remove_file(ws.0.join("sub/.q-ls.json")).unwrap();
    // A config q-ls can't read is reported, and the defaults apply.
    ws.write(".q-ls.json", "{bad");
    let (code, out, err) = check(&ws.0, "sub");
    assert_eq!(code, Some(1));
    assert!(
        out.contains("`g`") && err.contains("failed to parse"),
        "{out}{err}"
    );
}

/// Names resolve in the libraries the config names, whose own files
/// `q-ls check` prints nothing about, and one that is missing is reported.
#[test]
fn check_resolves_names_in_libraries() {
    let lib = Workspace::new("check-lib", &[("b.q", ".lib.f:{x}\nghost")]);
    let libraries = json!({ "libraries": [lib.0, "gone"] }).to_string();
    let ws = Workspace::new(
        "check-app",
        &[("a.q", ".lib.f 1\n.lib.g 1"), (".q-ls.json", &libraries)],
    );
    let (code, out, err) = check(&ws.0, ".");
    let want = "a.q:2:1: warning: unresolved reference `.lib.g`\n";
    assert_eq!((code, out.as_str()), (Some(1), want));
    assert!(err.contains("libraries not found: "), "{err}");
    // Nor about one inside the project, unless it is what is checked.
    std::fs::create_dir_all(ws.0.join("vendor/l")).unwrap();
    ws.write(".gitignore", "vendor/\n");
    ws.write("vendor/l/l.q", ".lib.g:{x}\nghost");
    ws.write("a.q", ".lib.g 1");
    ws.write(".q-ls.json", r#"{ "libraries": ["vendor/l"] }"#);
    assert_eq!(check(&ws.0, ".").0, Some(0));
    let (code, out, _) = check(&ws.0, "vendor/l");
    assert!(code == Some(1) && out.contains("`ghost`"), "{out}");
    // One the project doesn't ignore is part of it.
    ws.write(".gitignore", "");
    let (code, out, _) = check(&ws.0, ".");
    assert!(code == Some(1) && out.contains("`ghost`"), "{out}");
}

/// A file outside every git repository is checked with its directory as
/// the root, as the folder holding it would be.
#[test]
fn check_takes_a_lone_files_directory_as_its_root() {
    let dir = std::env::temp_dir().join(format!("q-ls-e2e-check-nogit-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join(".q-ls.json"),
        r#"{ "suppress_unresolved": ["qux"] }"#,
    )
    .unwrap();
    std::fs::write(dir.join("n.q"), "qux 1").unwrap();
    let got = check(&dir, "n.q");
    std::fs::remove_dir_all(&dir).unwrap();
    assert_eq!((got.0, got.1), (Some(0), String::new()));
}

#[test]
fn flags_print_the_version_and_usage() {
    let run = |args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_q-ls"))
            .args(args)
            .output()
            .unwrap();
        let text = |b: Vec<u8>| String::from_utf8(b).unwrap();
        (out.status.code(), text(out.stdout), text(out.stderr))
    };
    let version = format!("q-ls {}\n", q_ls::VERSION);
    for flag in ["--version", "-V"] {
        assert_eq!(run(&[flag]), (Some(0), version.clone(), String::new()));
    }
    let (code, usage, _) = run(&["--help"]);
    assert!(
        code == Some(0) && usage.contains("q-ls check [path]"),
        "{usage}"
    );
    assert_eq!(run(&["-h"]), (Some(0), usage.clone(), String::new()));
    assert_eq!(run(&["check", "a", "b"]), (Some(2), String::new(), usage));
}

#[test]
fn diagnostics_follow_edits() {
    let ws = Workspace::new("diag", &[("lib.q", "helper:{x+1}")]);
    let (mut s, _) = Server::start(Some(&ws.0));
    s.wait_indexed();
    let b = ws.uri("b.q");

    // `helper` resolves cross-file; `ghost` does not.
    let d = s.open(&b, "helper 1\nghost 2");
    assert_eq!(messages(&d), ["unresolved reference `ghost`"]);
    assert_eq!(d["version"], 1);

    // Incremental edit: replace `ghost` (line 1, cols 0..5) with `helper`.
    s.notify(
        "textDocument/didChange",
        json!({
            "textDocument": { "uri": b, "version": 2 },
            "contentChanges": [{
                "range": { "start": { "line": 1, "character": 0 }, "end": { "line": 1, "character": 5 } },
                "text": "helper",
            }],
        }),
    );
    let d = s.diagnostics(&b);
    assert_eq!(messages(&d), Vec::<String>::new());
    assert_eq!(d["version"], 2);

    // Whole-document replacement (no range).
    s.notify(
        "textDocument/didChange",
        json!({
            "textDocument": { "uri": b, "version": 3 },
            "contentChanges": [{ "text": "nope" }],
        }),
    );
    let d = s.diagnostics(&b);
    assert_eq!(messages(&d), ["unresolved reference `nope`"]);
    assert_eq!(d["version"], 3);
}

/// Opening or editing one file re-publishes every open file's
/// diagnostics, as a global it defines or removes, or a lambda's rank,
/// changes theirs.
#[test]
fn diagnostics_follow_other_files() {
    let ws = Workspace::new("follow", &[]);
    let (mut s, _) = Server::start(Some(&ws.0));
    s.wait_indexed();
    let (a, b) = (ws.uri("a.q"), ws.uri("b.q"));
    let d = s.open(&b, "foo[1;2]");
    assert_eq!(messages(&d), ["unresolved reference `foo`"]);

    // `b.q`'s diagnostics after each text of `a.q`.
    let unresolved = "unresolved reference `foo`";
    let rank = "takes 1 argument, given 2: q signals 'rank";
    let steps: [(&str, &[&str]); 4] = [
        ("foo:{x+y}", &[]),
        ("bar:1", &[unresolved]),
        ("foo:{x}", &[rank]),
        ("foo:{x+y}", &[]),
    ];
    for (version, (text, want)) in steps.into_iter().enumerate() {
        if version == 0 {
            s.open(&a, text);
        } else {
            s.notify(
                "textDocument/didChange",
                json!({
                    "textDocument": { "uri": a, "version": version + 1 },
                    "contentChanges": [{ "text": text }],
                }),
            );
        }
        s.wait_for("textDocument/publishDiagnostics", |p| {
            p["uri"] == b && messages(p) == want
        });
    }
}

/// A closed file under a root is indexed as it is on disk: edits never
/// saved are dropped, and a file never saved goes. The diagnostics of its
/// editor text are cleared.
#[test]
fn closing_a_file_drops_its_unsaved_edits() {
    let ws = Workspace::new("close", &[("lib.q", "foo:1")]);
    let (mut s, _) = Server::start(Some(&ws.0));
    s.wait_indexed();
    let (lib, new, b) = (ws.uri("lib.q"), ws.uri("new.q"), ws.uri("b.q"));
    s.open(&lib, "foo:1");
    s.notify(
        "textDocument/didChange",
        json!({
            "textDocument": { "uri": lib, "version": 2 },
            "contentChanges": [{ "text": "bar:ghost" }],
        }),
    );
    s.open(&new, "baz:1");
    let d = s.open(&b, "foo 1\nbar 1\nbaz 1");
    assert_eq!(messages(&d), ["unresolved reference `foo`"]);

    for uri in [&lib, &new] {
        s.notify(
            "textDocument/didClose",
            json!({ "textDocument": { "uri": uri } }),
        );
    }
    wait_unresolved(&mut s, &b, &["bar", "baz"]);
    let d = s.wait_for("textDocument/publishDiagnostics", |p| {
        p["uri"] == lib && messages(p).is_empty()
    });
    assert!(
        d.get("version").is_none(),
        "a closed document has no version"
    );
}

/// LSP lines end at a lone `\r` too, so diagnostics and edits after one
/// land where the editor shows them.
#[test]
fn lone_cr_ends_an_lsp_line() {
    let ws = Workspace::new("cr", &[("lib.q", "helper:{x+1}")]);
    let (mut s, _) = Server::start(Some(&ws.0));
    s.wait_indexed();
    let b = ws.uri("b.q");

    // q reads the `\r` as text: here it sits in a string.
    let d = s.open(&b, "x:\"a\rb\";ghost 2");
    assert_eq!(messages(&d), ["unresolved reference `ghost`"]);
    let start = &d["diagnostics"][0]["range"]["start"];
    assert_eq!(
        (start["line"].as_u64(), start["character"].as_u64()),
        (Some(1), Some(3))
    );

    s.notify(
        "textDocument/didChange",
        json!({
            "textDocument": { "uri": b, "version": 2 },
            "contentChanges": [{
                "range": { "start": { "line": 1, "character": 3 }, "end": { "line": 1, "character": 8 } },
                "text": "helper",
            }],
        }),
    );
    assert_eq!(messages(&s.diagnostics(&b)), Vec::<String>::new());
}

/// A root reached through a symlink: the client sends the link's path, the
/// indexer walks the files under it, and each file is indexed once.
#[cfg(unix)]
#[test]
fn a_root_through_a_symlink_indexes_each_file_once() {
    let ws = Workspace::new(
        "symlink",
        &[
            ("a.q", "f:1\nf"),
            (".q-ls.json", r#"{"suppress_unresolved": ["g"]}"#),
        ],
    );
    // A symlinked file in the root is the file it links to: not scanned.
    std::os::unix::fs::symlink(ws.0.join("a.q"), ws.0.join("b.q")).unwrap();
    let link = ws.0.with_extension("link");
    let _ = std::fs::remove_file(&link);
    std::os::unix::fs::symlink(&ws.0, &link).unwrap();
    let (mut s, _) = Server::start(Some(&link));
    s.wait_indexed();
    let a = uri(&link.join("a.q"));
    // The root's config applies through the link.
    assert_eq!(messages(&s.open(&a, "f:1\nf\ng")), [""; 0]);
    let refs = s.at(
        "references",
        &a,
        1,
        0,
        json!({ "context": { "includeDeclaration": true } }),
    );
    let _ = std::fs::remove_file(&link);
    assert_eq!(refs.as_array().map(Vec::len), Some(2), "{refs}");
    assert!(s.stop(), "server did not exit cleanly");
}

#[test]
fn every_request_is_routed() {
    let ws = Workspace::new(
        "routes",
        &[("lib.q", "helper:{[x] x+1}"), ("use.q", "y:helper 1")],
    );
    let (mut s, _) = Server::start(Some(&ws.0));
    s.wait_indexed();
    let (lib, use_) = (ws.uri("lib.q"), ws.uri("use.q"));
    s.open(&use_, "y:helper 1");

    // Cursor on `helper` in use.q (line 0, col 2).
    let def = s.at("definition", &use_, 0, 2, json!({}));
    assert_eq!(def[0]["uri"], lib, "{def}");

    let refs = s.at(
        "references",
        &use_,
        0,
        2,
        json!({ "context": { "includeDeclaration": true } }),
    );
    let uris: Vec<&Value> = refs.as_array().unwrap().iter().map(|l| &l["uri"]).collect();
    assert!(
        uris.contains(&&json!(lib)) && uris.contains(&&json!(use_)),
        "{refs}"
    );

    let prep = s.at("prepareRename", &use_, 0, 2, json!({}));
    assert_eq!(prep["placeholder"], "helper");
    let edit = s.at("rename", &use_, 0, 2, json!({ "newName": "assist" }));
    assert!(
        edit["changes"][&lib].is_array() && edit["changes"][&use_].is_array(),
        "{edit}"
    );
    // A rename that changes what the code means is an error saying why.
    let params = json!({
        "textDocument": { "uri": use_ },
        "position": { "line": 0, "character": 2 },
        "newName": "count",
    });
    let error = s.try_request("textDocument/rename", params).unwrap_err();
    assert_eq!(
        error["message"],
        "renaming to `count` makes the code an error"
    );
    // A file q-ls doesn't know has nothing to rename.
    let unknown = s.at("rename", &ws.uri("none.q"), 0, 0, json!({ "newName": "a" }));
    assert!(unknown.is_null(), "{unknown}");
    // Nor has a place with no name.
    let nameless = s.at("rename", &use_, 9, 0, json!({ "newName": "a" }));
    assert!(nameless.is_null(), "{nameless}");

    let hover = s.at("hover", &use_, 0, 2, json!({}));
    assert!(
        hover["contents"]["value"]
            .as_str()
            .unwrap()
            .contains("helper"),
        "{hover}"
    );

    assert!(
        s.completion_labels(&use_, 0, 4)
            .contains(&"helper".to_string())
    );

    let td = json!({ "textDocument": { "uri": use_ } });
    let tokens = s.request("textDocument/semanticTokens/full", td.clone());
    assert_ne!(tokens["data"], json!([]));
    let symbols = s.request("textDocument/documentSymbol", td);
    assert_eq!(symbols[0]["name"], "y");
    let found = s.request("workspace/symbol", json!({ "query": "help" }));
    assert_eq!(found[0]["name"], "helper", "{found}");
    assert_eq!(found[0]["location"]["uri"], lib, "{found}");

    let items = s.at("prepareCallHierarchy", &use_, 0, 2, json!({}));
    assert_eq!(items[0]["name"], "helper", "{items}");
    let item = json!({ "item": items[0] });
    let calls = s.request("callHierarchy/incomingCalls", item.clone());
    assert_eq!(calls[0]["from"]["uri"], use_, "{calls}");
    let calls = s.request("callHierarchy/outgoingCalls", item);
    assert_eq!(calls, json!([]));

    // Unknown documents get empty answers, not errors.
    let missing = ws.uri("missing.q");
    assert!(s.at("hover", &missing, 0, 0, json!({})).is_null());

    assert!(s.stop(), "server did not exit cleanly");
}

#[test]
fn watched_file_events_update_index_but_not_open_documents() {
    let ws = Workspace::new("watch", &[("main.q", "x:1")]);
    let (mut s, _) = Server::start(Some(&ws.0));
    s.wait_indexed();
    let main = ws.uri("main.q");
    s.open(&main, "x:1\nfresh");
    let change = |s: &mut Server, uri: &str, typ: u8| {
        s.notify(
            "workspace/didChangeWatchedFiles",
            json!({ "changes": [{ "uri": uri, "type": typ }] }),
        );
    };

    // CREATED on disk: its globals become completions.
    ws.write("new.q", "freshName:1");
    change(&mut s, &ws.uri("new.q"), 1);
    assert!(
        s.completion_labels(&main, 1, 5)
            .contains(&"freshName".to_string())
    );

    // The disk, not the event's type, says whether a file is there: a
    // DELETED file still on disk stays (an atomic save's pair split across
    // notifications), and a CHANGED file no longer there goes.
    change(&mut s, &ws.uri("new.q"), 3);
    assert!(
        s.completion_labels(&main, 1, 5)
            .contains(&"freshName".to_string())
    );
    std::fs::remove_file(ws.0.join("new.q")).unwrap();
    change(&mut s, &ws.uri("new.q"), 2);
    assert!(
        !s.completion_labels(&main, 1, 5)
            .contains(&"freshName".to_string())
    );

    // CHANGED for an open file: the editor's text wins over disk.
    ws.write("main.q", "diskOnly:1");
    change(&mut s, &main, 2);
    let symbols = |s: &mut Server| {
        let r = s.request(
            "textDocument/documentSymbol",
            json!({ "textDocument": { "uri": main } }),
        );
        r[0]["name"].clone()
    };
    assert_eq!(symbols(&mut s), "x");

    // Once closed, the disk's text is indexed, and its changes apply again.
    s.notify(
        "textDocument/didClose",
        json!({ "textDocument": { "uri": main } }),
    );
    assert_eq!(symbols(&mut s), "diskOnly");
    ws.write("main.q", "diskLater:1");
    change(&mut s, &main, 2);
    assert_eq!(symbols(&mut s), "diskLater");
}

#[test]
fn root_detected_from_first_opened_file_and_config_loaded() {
    let ws = Workspace::new(
        "root",
        &[
            ("lib.q", "helper:1"),
            (".q-ls.json", r#"{"suppress_unresolved": ["dynamicName"]}"#),
        ],
    );
    // No root from the client: the server finds .git from the opened file.
    let (mut s, _) = Server::start(None);
    s.wait_for("window/logMessage", |p| {
        p["message"]
            .as_str()
            .is_some_and(|m| m.contains("will detect from first opened file"))
    });
    let main = ws.uri("main.q");
    // Held (empty) while the scan runs, then re-published once the index
    // (and config) are ready; or, if the scan finished before the file
    // was open, published once, complete. Never a warning on `helper`.
    let first = messages(&s.open(&main, "helper dynamicName ghost"));
    assert_eq!(s.wait_indexed(), "q-ls: indexed 1 .q files");
    let last = if first.is_empty() {
        messages(&s.diagnostics(&main))
    } else {
        first
    };
    assert_eq!(last, ["unresolved reference `ghost`"]);
}

#[test]
fn file_outside_any_git_repo_warns_and_still_works() {
    let dir = std::env::temp_dir().join(format!("q-ls-e2e-nogit-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.canonicalize().unwrap().join("solo.q");
    let (mut s, _) = Server::start(None);
    let d = s.open(&uri(&file), "a:1\nb:a+ghost");
    s.wait_for("window/logMessage", |p| {
        p["message"]
            .as_str()
            .is_some_and(|m| m.contains("no .git root found"))
    });
    assert_eq!(messages(&d), ["unresolved reference `ghost`"]);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Wait for diagnostics for `uri` whose unresolved names are exactly `want`.
fn wait_unresolved(s: &mut Server, uri: &str, want: &[&str]) {
    let want: Vec<String> = want
        .iter()
        .map(|n| format!("unresolved reference `{n}`"))
        .collect();
    s.wait_for("textDocument/publishDiagnostics", |p| {
        p["uri"] == uri && messages(p) == want
    });
}

#[test]
fn every_workspace_folder_is_a_root_with_its_own_config() {
    let ws_a = Workspace::new("multi-a", &[("a.q", "x:1")]);
    let ws_b = Workspace::new(
        "multi-b",
        &[
            ("b.q", "helperB:{x}"),
            (".q-ls.json", r#"{"suppress_unresolved": ["dynB"]}"#),
        ],
    );
    let (mut s, _) = Server::start_folders(&[&ws_a.0, &ws_b.0]);
    s.wait_indexed();
    s.wait_indexed();

    // `helperB` resolves from a.q; b.q's suppression applies to b.q only.
    let (use_a, use_b) = (ws_a.uri("use.q"), ws_b.uri("use.q"));
    let diags = s.open(&use_a, "helperB 1\ndynB");
    assert_eq!(messages(&diags), ["unresolved reference `dynB`"]);
    let diags = s.open(&use_b, "helperB dynB ghost");
    assert_eq!(messages(&diags), ["unresolved reference `ghost`"]);
    let def = s.at("definition", &use_a, 0, 0, json!({}));
    assert_eq!(def[0]["uri"], ws_b.uri("b.q"), "{def}");
}

#[test]
fn workspace_folders_can_be_added_and_removed() {
    let ws_a = Workspace::new("change-a", &[("a.q", "x:1")]);
    let ws_b = Workspace::new("change-b", &[("b.q", "helperB:{x}")]);
    let (mut s, _) = Server::start_folders(&[&ws_a.0]);
    s.wait_indexed();
    let use_a = ws_a.uri("use.q");
    let diags = s.open(&use_a, "helperB openB");
    assert_eq!(
        messages(&diags),
        [
            "unresolved reference `helperB`",
            "unresolved reference `openB`"
        ]
    );

    let folders = |added: &[&Path], removed: &[&Path]| {
        let list = |ps: &[&Path]| {
            ps.iter()
                .map(|p| json!({ "uri": uri(p), "name": "b" }))
                .collect::<Vec<_>>()
        };
        json!({ "event": { "added": list(added), "removed": list(removed) } })
    };
    s.notify(
        "workspace/didChangeWorkspaceFolders",
        folders(&[&ws_b.0], &[]),
    );
    s.wait_indexed();
    wait_unresolved(&mut s, &use_a, &["openB"]);
    s.open(&ws_b.uri("open.q"), "openB:1");
    s.notify(
        "textDocument/didChange",
        json!({
            "textDocument": { "uri": use_a, "version": 2 },
            "contentChanges": [{ "text": "helperB openB" }],
        }),
    );
    wait_unresolved(&mut s, &use_a, &[]);

    // Removed: b.q's names go, but the open file from it stays indexed...
    s.notify(
        "workspace/didChangeWorkspaceFolders",
        folders(&[], &[&ws_b.0]),
    );
    wait_unresolved(&mut s, &use_a, &["helperB"]);
    // ...until it is closed, now outside every root.
    s.notify(
        "textDocument/didClose",
        json!({ "textDocument": { "uri": ws_b.uri("open.q") } }),
    );
    wait_unresolved(&mut s, &use_a, &["helperB", "openB"]);
}

#[test]
fn a_document_with_no_file_has_no_root() {
    // Read as the relative path `Untitled-1`, the buffer would make the
    // server's working directory a root, and every file in it.
    let cwd = Workspace::new("untitled-cwd", &[]);
    let ws = Workspace::new("untitled", &[("a.q", "helper:1")]);
    let (mut s, _) = Server::start_in(&cwd.0);
    let scratch = "untitled:Untitled-1";
    s.open(scratch, "scratchName:1");
    let main = ws.uri("main.q");
    s.open(&main, "helper scratchName");
    assert_eq!(s.wait_indexed(), "q-ls: indexed 1 .q files");
    // Closed, it leaves the index: there is no file to read it from. With
    // `helper` resolved, `scratchName` is the only unresolved name.
    s.notify(
        "textDocument/didClose",
        json!({ "textDocument": { "uri": scratch } }),
    );
    wait_unresolved(&mut s, &main, &["scratchName"]);
}

#[test]
fn opening_a_file_in_another_repo_adds_its_root() {
    let ws_a = Workspace::new("open-a", &[("a.q", "x:1")]);
    let ws_b = Workspace::new("open-b", &[("b.q", "helperB:{x}")]);
    let (mut s, _) = Server::start(Some(&ws_a.0));
    s.wait_indexed();
    let use_a = ws_a.uri("use.q");
    let diags = s.open(&use_a, "helperB 1");
    assert_eq!(messages(&diags), ["unresolved reference `helperB`"]);
    s.open(&ws_b.uri("other.q"), "y:1");
    assert_eq!(s.wait_indexed(), "q-ls: indexed 1 .q files");
    // Not the first publish after the open: held back while the scan runs,
    // it has no unresolved names either.
    assert_eq!(messages(&s.last_diagnostics(&use_a)), [""; 0]);
}

/// The libraries that a config names at startup are indexed, and those that
/// theirs name.
#[test]
fn libraries_are_indexed_at_startup() {
    let base = Workspace::new("startup-base", &[("c.q", ".base.f:{x}")]);
    let config = |lib: &Workspace| json!({ "libraries": [lib.0] }).to_string();
    let lib = Workspace::new(
        "startup-lib",
        &[("b.q", ".lib.f:{x}"), (".q-ls.json", &config(&base))],
    );
    let ws = Workspace::new("startup-app", &[(".q-ls.json", &config(&lib))]);
    let (mut s, _) = Server::start(Some(&ws.0));
    for _ in 0..3 {
        s.wait_indexed();
    }
    let diags = s.open(&ws.uri("main.q"), ".lib.f .base.f ghost");
    assert_eq!(messages(&diags), ["unresolved reference `ghost`"]);
    // Their names can't be renamed from the project.
    let params = json!({
        "textDocument": { "uri": ws.uri("main.q") },
        "position": { "line": 0, "character": 0 },
        "newName": "g",
    });
    let error = s.try_request("textDocument/rename", params).unwrap_err();
    let want = format!("this rename would edit the library {}", lib.0.display());
    assert_eq!(error["message"], want);
}

/// A library is indexed and watched once a config names it, and goes once
/// none does.
#[test]
fn a_config_adds_and_drops_libraries() {
    let lib = Workspace::new("library", &[("b.q", ".lib.f:{x}")]);
    let ws = Workspace::new("library-app", &[("a.q", "x:1")]);
    let caps =
        json!({ "workspace": { "didChangeWatchedFiles": { "relativePatternSupport": true } } });
    let folder = json!([{ "uri": uri(&ws.0), "name": "app" }]);
    let init = json!({ "processId": null, "workspaceFolders": folder, "capabilities": caps });
    let (mut s, _) = Server::start_with(init, None);
    s.wait_indexed();
    s.wait_for("client/registerCapability", |_| true);
    let main = ws.uri("main.q");
    let diags = s.open(&main, ".lib.f 1");
    assert_eq!(messages(&diags), ["unresolved reference `.lib.f`"]);
    let configure = |s: &mut Server, config: &Value| {
        ws.write(".q-ls.json", &config.to_string());
        s.notify(
            "workspace/didChangeWatchedFiles",
            json!({ "changes": [{ "uri": ws.uri(".q-ls.json"), "type": 2 }] }),
        );
    };
    configure(&mut s, &json!({ "libraries": [lib.0] }));
    assert_eq!(s.wait_indexed(), "q-ls: indexed 1 .q files");
    assert_eq!(messages(&s.last_diagnostics(&main)), [""; 0]);
    let def = s.at("definition", &main, 0, 2, json!({}));
    assert_eq!(def[0]["uri"], lib.uri("b.q"), "{def}");
    let base = uri(&lib.0);
    let watches = |r: &Value| r.to_string().contains(&base);
    s.wait_for("client/registerCapability", watches);
    s.wait_for("client/unregisterCapability", |_| true);
    configure(&mut s, &json!({}));
    wait_unresolved(&mut s, &main, &[".lib.f"]);
    // The library is no longer watched.
    s.wait_for("client/registerCapability", |r| !watches(r));
    s.wait_for("client/unregisterCapability", |_| true);
}

/// A changed `.gitignore` rescans its root: a file it now ignores leaves
/// the index, and comes back once it is no longer ignored.
#[test]
fn an_ignore_file_change_rescans_its_root() {
    let ws = Workspace::new("rescan", &[("lib.q", "helper:1")]);
    let (mut s, _) = Server::start(Some(&ws.0));
    s.wait_indexed();
    let main = ws.uri("main.q");
    assert_eq!(messages(&s.open(&main, "helper")), [""; 0]);
    let changed = |s: &mut Server, path: &str| {
        s.notify(
            "workspace/didChangeWatchedFiles",
            json!({ "changes": [{ "uri": ws.uri(path), "type": 2 }] }),
        );
    };
    // One in a directory no scan enters (hidden) starts no scan: once the
    // next rescan lands, only it and the startup scan have started.
    std::fs::create_dir_all(ws.0.join(".venv")).unwrap();
    ws.write(".venv/.gitignore", "*\n");
    changed(&mut s, ".venv/.gitignore");
    // The last diagnostics once the rescan lands: while it runs, a file
    // gets only those that read no other file.
    let rescanned = |s: &mut Server, ignore: &str| {
        ws.write(".gitignore", ignore);
        changed(s, ".gitignore");
        s.wait_indexed();
        messages(&s.last_diagnostics(&main))
    };
    assert_eq!(
        rescanned(&mut s, "lib.q\n"),
        ["unresolved reference `helper`"]
    );
    let scans = s.notes.iter().filter(|n| {
        n["params"]["message"]
            .as_str()
            .is_some_and(|m| m.contains("indexing workspace"))
    });
    assert_eq!(scans.count(), 2, "the startup scan and one rescan");
    assert_eq!(rescanned(&mut s, ""), [""; 0]);
}

#[test]
fn watched_changes_reload_config_and_republish() {
    let ws = Workspace::new("reload", &[("a.q", "x:1")]);
    let (mut s, _) = Server::start(Some(&ws.0));
    s.wait_indexed();
    let main = ws.uri("main.q");
    let diags = s.open(&main, "dynName helper");
    assert_eq!(
        messages(&diags),
        [
            "unresolved reference `dynName`",
            "unresolved reference `helper`"
        ]
    );
    let changed = |s: &mut Server, path: &str, typ: u8| {
        s.notify(
            "workspace/didChangeWatchedFiles",
            json!({ "changes": [{ "uri": ws.uri(path), "type": typ }] }),
        );
    };

    // Each check takes the *next* publish for main.q, so an extra or wrong
    // one fails it. A `.q-ls.json` below main.q's directory is not its
    // config.
    let next = |s: &mut Server| messages(&s.diagnostics(&main));
    let unresolved = |names: &[&str]| -> Vec<String> {
        names
            .iter()
            .map(|n| format!("unresolved reference `{n}`"))
            .collect()
    };
    std::fs::create_dir_all(ws.0.join("sub")).unwrap();
    ws.write("sub/.q-ls.json", r#"{"suppress_unresolved": ["helper"]}"#);
    changed(&mut s, "sub/.q-ls.json", 1);
    assert_eq!(next(&mut s), unresolved(&["dynName", "helper"]));
    // One outside every root is no config: nothing is published.
    s.notify(
        "workspace/didChangeWatchedFiles",
        json!({ "changes": [{ "uri": "file:///elsewhere/.q-ls.json", "type": 1 }] }),
    );
    ws.write(".q-ls.json", r#"{"suppress_unresolved": ["dynName"]}"#);
    changed(&mut s, ".q-ls.json", 1);
    assert_eq!(next(&mut s), unresolved(&["helper"]));

    // Saving the open file changes nothing, so publishes nothing; deleting
    // the config restores `dynName`.
    changed(&mut s, "main.q", 2);
    std::fs::remove_file(ws.0.join(".q-ls.json")).unwrap();
    changed(&mut s, ".q-ls.json", 3);
    assert_eq!(next(&mut s), unresolved(&["dynName", "helper"]));

    // A new file on disk resolves `helper` in the open document at once.
    ws.write("lib.q", "helper:{x}");
    changed(&mut s, "lib.q", 1);
    assert_eq!(next(&mut s), unresolved(&["dynName"]));

    // A file or config a scan skips (ignored, hidden) is skipped on a
    // change too: `dynName` stays unresolved, in an open file beside the
    // config as well.
    ws.write(".gitignore", "ignored/\n");
    for dir in ["ignored", ".hidden"] {
        std::fs::create_dir_all(ws.0.join(dir)).unwrap();
        let near = ws.uri(&format!("{dir}/near.q"));
        assert_eq!(
            messages(&s.open(&near, "dynName")),
            unresolved(&["dynName"])
        );
        ws.write(&format!("{dir}/defs.q"), "dynName:1");
        ws.write(
            &format!("{dir}/.q-ls.json"),
            r#"{"suppress_unresolved": ["dynName"]}"#,
        );
        changed(&mut s, &format!("{dir}/defs.q"), 1);
        changed(&mut s, &format!("{dir}/.q-ls.json"), 1);
        assert_eq!(messages(&s.diagnostics(&near)), unresolved(&["dynName"]));
        assert_eq!(next(&mut s), unresolved(&["dynName"]));
        // ...and on closing it, a file there is dropped, not read from disk.
        let defs = ws.uri(&format!("{dir}/defs.q"));
        s.open(&defs, "dynName:1");
        wait_unresolved(&mut s, &main, &[]);
        s.notify(
            "textDocument/didClose",
            json!({ "textDocument": { "uri": defs } }),
        );
        wait_unresolved(&mut s, &main, &["dynName"]);
    }
}

/// A client that takes relative patterns watches what each root's scan
/// reads below it, wherever the root lies: its files outside the
/// workspace folder, and its repository's excludes, whose change rescans
/// it. A new root replaces the watchers, registered before the old ones
/// go.
#[test]
fn relative_watchers_cover_each_roots_scan() {
    let ws = Workspace::new("relwatch", &[]);
    for dir in [
        "repo/.git/info",
        "repo/sub",
        "repo/vendor/.git/info",
        "other/.git",
    ] {
        std::fs::create_dir_all(ws.0.join(dir)).unwrap();
    }
    let repo = ws.0.join("repo");
    let caps =
        json!({ "workspace": { "didChangeWatchedFiles": { "relativePatternSupport": true } } });
    let folder = json!([{ "uri": uri(&repo.join("sub")), "name": "f" }]);
    let init = json!({ "processId": null, "workspaceFolders": folder, "capabilities": caps });
    let (mut s, _) = Server::start_with(init, None);
    s.wait_indexed();
    let watchers = s.wait_for("client/registerCapability", |_| true);
    let watched = watched(&watchers);
    for glob in ["**/*.q", "**/.git/info/exclude"] {
        let want = (uri(&repo), glob.to_string());
        assert!(watched.contains(&want), "{want:?} not in {watched:?}");
    }

    // A file in the root outside the folder, then the excludes hiding it.
    let main = uri(&repo.join("sub/main.q"));
    assert_eq!(
        messages(&s.open(&main, "helper")),
        ["unresolved reference `helper`"]
    );
    let changed = |s: &mut Server, path: &str, text: &str| {
        std::fs::write(repo.join(path), text).unwrap();
        s.notify(
            "workspace/didChangeWatchedFiles",
            json!({ "changes": [{ "uri": uri(&repo.join(path)), "type": 2 }] }),
        );
    };
    changed(&mut s, "lib.q", "helper:1");
    assert_eq!(messages(&s.diagnostics(&main)), [""; 0]);
    changed(&mut s, ".git/info/exclude", "lib.q\n");
    s.wait_indexed();
    assert_eq!(
        messages(&s.last_diagnostics(&main)),
        ["unresolved reference `helper`"]
    );
    // A nested repository's excludes apply below it.
    changed(&mut s, ".git/info/exclude", "");
    s.wait_indexed();
    std::fs::remove_file(repo.join("lib.q")).unwrap();
    changed(&mut s, "vendor/lib.q", "helper:1");
    s.wait_for("textDocument/publishDiagnostics", |p| p["uri"] == main);
    changed(&mut s, "vendor/.git/info/exclude", "lib.q\n");
    s.wait_indexed();
    assert_eq!(
        messages(&s.last_diagnostics(&main)),
        ["unresolved reference `helper`"]
    );

    // A new root replaces the watchers: the new registered, the old gone.
    s.notify(
        "workspace/didChangeWorkspaceFolders",
        json!({ "event": { "added": [{ "uri": uri(&ws.0.join("other")), "name": "o" }], "removed": [] } }),
    );
    let new = s.wait_for("client/registerCapability", |_| true);
    assert!(new.to_string().contains(&uri(&ws.0.join("other"))), "{new}");
    let old = s.wait_for("client/unregisterCapability", |_| true);
    assert_eq!(
        old["unregisterations"][0]["id"],
        watchers["registrations"][0]["id"]
    );
}

/// The server scans nothing until the client answers its registration of
/// file watchers, and exits when told to though it never did.
#[test]
fn exits_with_a_registration_unanswered() {
    let ws = Workspace::new("unanswered", &[]);
    let (mut s, _) = Server::start(Some(&ws.0));
    // Read past the harness, which would answer.
    let sent = std::iter::from_fn(|| s.inbox.recv_timeout(TIMEOUT).ok());
    let mut before = sent.take_while(|m| m["method"] != "client/registerCapability");
    let scans = |m: &Value| m.to_string().contains("indexing");
    assert!(!before.any(|m| scans(&m)));
    // No scan starts before the watchers that cover changes made during it.
    let after = s.inbox.recv_timeout(Duration::from_millis(200));
    assert!(after.is_err(), "{after:?}");
    s.send(&json!({ "jsonrpc": "2.0", "id": 0, "method": "shutdown" }));
    s.notify("exit", Value::Null);
    let deadline = Instant::now() + TIMEOUT;
    let exited = std::iter::repeat_with(|| {
        std::thread::sleep(Duration::from_millis(10));
        s.child.try_wait().unwrap()
    })
    .take_while(|_| Instant::now() < deadline)
    .find_map(|status| status);
    assert!(exited.is_some_and(|status| status.success()), "{exited:?}");
}

/// Each relative pattern `registration` watches: its base and glob.
fn watched(registration: &Value) -> Vec<(String, String)> {
    registration["registrations"][0]["registerOptions"]["watchers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|w| {
            let glob = &w["globPattern"];
            (
                glob["baseUri"].as_str().unwrap().into(),
                glob["pattern"].as_str().unwrap().into(),
            )
        })
        .collect()
}

/// Outside a root, a client that takes relative patterns watches the
/// files its scan reads there whose directory is small, each from that
/// directory: git's global excludes and a worktree's shared excludes, not
/// an ancestor's `.ignore`. A change to one rescans the root, even once
/// the file was deleted.
#[test]
fn relative_watchers_cover_files_read_outside_roots() {
    let ws = Workspace::new("outwatch", &[]);
    let (repo, wt) = (ws.0.join("repo"), ws.0.join("main/.git/worktrees/w"));
    for dir in [
        &repo,
        &wt,
        &ws.0.join("main/.git/info"),
        &ws.0.join("global"),
    ] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let global = ws.0.join("global/ignore");
    let shared = ws.0.join("main/.git/info/exclude");
    let gitconfig = ws.0.join("gitconfig");
    for (path, text) in [
        (&ws.0.join(".ignore"), String::new()),
        (&global, String::new()),
        (&shared, String::new()),
        (
            &gitconfig,
            format!("[core]\n\texcludesFile = {}\n", global.display()),
        ),
        (&repo.join(".git"), format!("gitdir: {}\n", wt.display())),
        (&wt.join("commondir"), "../..\n".into()),
        (&repo.join("lib.q"), "helper:1".into()),
    ] {
        std::fs::write(path, text).unwrap();
    }
    let caps =
        json!({ "workspace": { "didChangeWatchedFiles": { "relativePatternSupport": true } } });
    let folder = json!([{ "uri": uri(&repo), "name": "f" }]);
    let init = json!({ "processId": null, "workspaceFolders": folder, "capabilities": caps });
    let mut command = Command::new(env!("CARGO_BIN_EXE_q-ls"));
    command.env("GIT_CONFIG_GLOBAL", &gitconfig);
    let (mut s, _) = Server::spawn(init, command);
    s.wait_indexed();
    let watched = watched(&s.wait_for("client/registerCapability", |_| true));
    assert!(
        watched.iter().all(|(base, _)| *base != uri(&ws.0)),
        "{watched:?}"
    );
    let main = uri(&repo.join("main.q"));
    assert_eq!(messages(&s.open(&main, "helper")), [""; 0]);
    let hidden = &["unresolved reference `helper`"][..];
    for file in [&global, &shared] {
        let name = file.file_name().unwrap().to_str().unwrap().to_string();
        let want = (uri(file.parent().unwrap()), name);
        assert!(watched.contains(&want), "{want:?} not in {watched:?}");
        // Changed, deleted, created again, emptied.
        for (text, kind, want) in [
            (Some("lib.q\n"), 2, hidden),
            (None, 3, &[]),
            (Some("lib.q\n"), 1, hidden),
            (Some(""), 2, &[]),
        ] {
            match text {
                Some(text) => std::fs::write(file, text).unwrap(),
                None => std::fs::remove_file(file).unwrap(),
            }
            s.notify(
                "workspace/didChangeWatchedFiles",
                // An event for a URI with no file path is passed over.
                json!({ "changes": [{ "uri": "untitled:x", "type": 2 }, { "uri": uri(file), "type": kind }] }),
            );
            s.wait_indexed();
            let got = messages(&s.last_diagnostics(&main));
            assert_eq!(got, want, "{} {text:?}", file.display());
        }
    }
}
