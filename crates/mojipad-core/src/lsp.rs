//! A small Language Server Protocol client: start the server installed for
//! a language, keep it told about open files, and ask it for definitions,
//! references, callers, symbols and hovers.
//!
//! Requests block the calling thread (callers run them in the background)
//! and time out rather than hang.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};

use crate::code::Lang;

/// A language server Mojipad knows how to start.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Server {
    pub name: &'static str,
    pub exe: PathBuf,
    pub args: &'static [&'static str],
    /// Folders ahead of the usual `PATH` (the project's runtime).
    pub path_first: Vec<PathBuf>,
    pub env: Vec<(String, String)>,
}

/// The installed server to use for `lang` (the first that works), if any.
pub fn server_for(lang: Lang) -> Option<Server> {
    crate::servers::discover(lang, None, &Default::default()).first().map(crate::servers::Found::server)
}

/// LSP `languageId` of a language.
pub fn language_id(lang: Lang) -> &'static str {
    match lang {
        Lang::Rust => "rust",
        Lang::Python => "python",
        Lang::JavaScript => "javascript",
        Lang::TypeScript => "typescript",
        Lang::Tsx => "typescriptreact",
        Lang::Go => "go",
        Lang::C => "c",
        Lang::Cpp => "cpp",
        Lang::Java => "java",
        Lang::CSharp => "csharp",
        Lang::Ruby => "ruby",
        Lang::Php => "php",
    }
}

/// The project a file belongs to: the nearest folder up with a project
/// marker, else `fallback` (the open folder) or the file's folder.
pub fn project_root(file: &Path, lang: Lang, fallback: Option<&Path>) -> PathBuf {
    let markers: &[&str] = match lang {
        Lang::Rust => &["Cargo.toml"],
        Lang::Go => &["go.work", "go.mod"],
        Lang::Python => &["pyproject.toml", "setup.py", "setup.cfg", "requirements.txt"],
        Lang::JavaScript | Lang::TypeScript | Lang::Tsx => &["tsconfig.json", "jsconfig.json", "package.json"],
        Lang::C | Lang::Cpp => &["compile_commands.json", "CMakeLists.txt", "Makefile"],
        Lang::Java => &["pom.xml", "build.gradle", "build.gradle.kts"],
        Lang::CSharp => &[".sln", ".csproj"],
        Lang::Ruby => &["Gemfile"],
        Lang::Php => &["composer.json"],
    };
    let mut best = None;
    let mut dir = file.parent();
    while let Some(d) = dir {
        // Rust/Go workspaces: keep the outermost marker inside the open folder.
        if markers.iter().any(|m| d.join(m).exists()) {
            best = Some(d.to_path_buf());
            if !matches!(lang, Lang::Rust | Lang::Go) {
                break;
            }
        }
        if fallback.is_some_and(|f| f == d) || d.join(".git").exists() {
            break;
        }
        dir = d.parent();
    }
    best.or_else(|| fallback.filter(|f| file.starts_with(f)).map(Path::to_path_buf))
        .unwrap_or_else(|| file.parent().unwrap_or(file).to_path_buf())
}

type Pending = Arc<Mutex<HashMap<i64, mpsc::Sender<Result<Value, String>>>>>;

/// Problems the server reported, per file, and a counter that moves with
/// every report.
#[derive(Default)]
pub struct Diagnostics {
    pub by_file: Mutex<HashMap<PathBuf, Vec<Value>>>,
    pub version: AtomicI64,
    /// Edits the server asked us to make (`workspace/applyEdit`).
    pub edits: Mutex<Vec<Value>>,
}

/// A running language server.
pub struct Client {
    pub server: Server,
    pub root: PathBuf,
    stdin: Mutex<ChildStdin>,
    child: Mutex<Child>,
    next_id: AtomicI64,
    pending: Pending,
    alive: Arc<AtomicBool>,
    /// Work-in-progress the server reports ("Indexing 40%"), if any.
    progress: Arc<Mutex<HashMap<String, String>>>,
    pub capabilities: Value,
    pub diagnostics: Arc<Diagnostics>,
}

const TIMEOUT: Duration = Duration::from_secs(20);

impl Client {
    /// Start `server` for the project at `root` and do the initialize
    /// handshake.
    pub fn start(server: Server, root: &Path) -> Result<Client, String> {
        let mut cmd = Command::new(&server.exe);
        cmd.args(server.args).env("PATH", crate::servers::spawn_path_with(&server.path_first, &server.exe)).envs(server.env.iter().map(|(k, v)| (k, v))).current_dir(root);
        Self::launch(server, cmd, root, None)
    }

    /// Start the language server for `lang` on the server of the remote
    /// folder whose local copy is `root` (the server's own install, found
    /// with its login shell). Paths are translated both ways.
    pub fn start_remote(lang: Lang, t: &crate::remote::Target, root: &Path) -> Result<Client, String> {
        use crate::remote::{Ssh, quote, quote_arg};
        let ssh = Ssh::default();
        let names: Vec<&str> = remote_servers(lang).iter().map(|c| c.0).collect();
        if names.is_empty() {
            return Err("no language server for this language on servers".into());
        }
        // Where the folder really is, and which server is installed there.
        let probe = format!("cd {} && pwd && for c in {}; do if command -v \"$c\" >/dev/null 2>&1; then echo \"$c\"; break; fi; done", quote(&t.path), names.join(" "));
        let out = ssh.output(t, &format!("exec \"$SHELL\" -lc {}", quote_arg(&probe)))?;
        let mut lines = out.lines();
        let remote_root = lines.next().map(str::trim).filter(|l| l.starts_with('/')).ok_or("couldn't find the folder on the server")?.to_string();
        let name = lines.next().map(str::trim).unwrap_or("");
        // Tests: a stand-in server.
        let stand_in = std::env::var("MOJIPAD_REMOTE_LSP").ok().filter(|s| !s.is_empty());
        let (exe, args): (&'static str, &[&str]) = match (&stand_in, remote_servers(lang).iter().find(|c| c.0 == name)) {
            (Some(_), _) => ("stand-in", &[]),
            (None, Some((e, a))) => (e, a),
            (None, None) => return Err(format!("none of {} is installed on {}", names.join(", "), t.place())),
        };
        let program = stand_in.as_deref().map_or_else(|| exe.to_string(), quote_arg);
        let run = format!("cd {} && exec {} {}", quote(&remote_root), program, args.join(" "));
        let cmd = ssh.command_for(t, &format!("exec \"$SHELL\" -lc {}", quote_arg(&run)));
        let local = crate::file::simplify(root).to_string_lossy().into_owned();
        let map = vec![(file_uri(root), unix_uri(&remote_root)), (local, remote_root.clone())];
        let server = Server { name: exe, exe: PathBuf::from(format!("{}:{remote_root}", t.place())), args: &[], path_first: Vec::new(), env: Vec::new() };
        Self::launch(server, cmd, root, Some(map))
    }

    fn launch(server: Server, mut cmd: Command, root: &Path, map: Option<Vec<(String, String)>>) -> Result<Client, String> {
        cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000);
        }
        let mut child = cmd.spawn().map_err(|e| format!("{}: {e}", server.name))?;
        let mut stdin = child.stdin.take().ok_or("no stdin")?;
        let mut stdout: Box<dyn Read + Send> = Box::new(child.stdout.take().ok_or("no stdout")?);
        // A server elsewhere: paths rewritten on the way out and back in.
        if let Some(map) = map {
            let back: Vec<(String, String)> = map.iter().map(|(a, b)| (b.clone(), a.clone())).collect();
            let (to_reader, to_writer) = std::io::pipe().map_err(|e| e.to_string())?;
            let real_in = std::mem::replace(&mut stdin, pipe_as_stdin(to_writer)?);
            std::thread::spawn(move || pump(to_reader, real_in, &map));
            let (from_reader, from_writer) = std::io::pipe().map_err(|e| e.to_string())?;
            let real_out = std::mem::replace(&mut stdout, Box::new(from_reader));
            std::thread::spawn(move || pump(real_out, from_writer, &back));
        }
        let pending: Pending = Arc::default();
        let alive = Arc::new(AtomicBool::new(true));
        let progress: Arc<Mutex<HashMap<String, String>>> = Arc::default();
        let diagnostics: Arc<Diagnostics> = Arc::default();
        let stdin = Mutex::new(stdin);
        let client = Client {
            server,
            root: root.to_path_buf(),
            stdin,
            child: Mutex::new(child),
            next_id: AtomicI64::new(1),
            pending: pending.clone(),
            alive: alive.clone(),
            progress: progress.clone(),
            capabilities: Value::Null,
            diagnostics: diagnostics.clone(),
        };
        // The reader thread needs to answer the server's own requests.
        let (reply_tx, reply_rx) = mpsc::channel::<Value>();
        std::thread::Builder::new()
            .name("lsp-reader".into())
            .spawn(move || read_loop(stdout, pending, alive, progress, diagnostics, reply_tx))
            .map_err(|e| e.to_string())?;
        let mut client = client;
        let root_uri = file_uri(root);
        let init = json!({
            "processId": std::process::id(),
            "clientInfo": { "name": "Mojipad", "version": env!("CARGO_PKG_VERSION") },
            "rootUri": root_uri,
            "rootPath": root.to_string_lossy(),
            "workspaceFolders": [{ "uri": root_uri, "name": root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default() }],
            "capabilities": {
                "general": { "positionEncodings": ["utf-16"] },
                "window": { "workDoneProgress": true },
                "workspace": { "workspaceFolders": true, "configuration": true, "symbol": {}, "applyEdit": true, "workspaceEdit": { "documentChanges": true } },
                "textDocument": {
                    "synchronization": { "didSave": true },
                    "completion": {
                        "completionItem": { "snippetSupport": false, "documentationFormat": ["markdown", "plaintext"], "labelDetailsSupport": true },
                        "contextSupport": true
                    },
                    "publishDiagnostics": { "relatedInformation": false },
                    "codeAction": { "codeActionLiteralSupport": { "codeActionKind": { "valueSet": ["", "quickfix", "refactor", "refactor.extract", "refactor.inline", "refactor.rewrite", "source", "source.organizeImports"] } } },
                    "rename": { "prepareSupport": false },
                    "formatting": {},
                    "inlayHint": {},
                    "definition": { "linkSupport": true },
                    "references": {},
                    "hover": { "contentFormat": ["markdown", "plaintext"] },
                    "documentSymbol": { "hierarchicalDocumentSymbolSupport": true },
                    "callHierarchy": {}
                }
            }
        });
        // Answer server→client requests while waiting for initialize.
        let id = client.send_request("initialize", init)?;
        let result = client.wait(id, Duration::from_secs(60), Some(&reply_rx))?;
        client.capabilities = result.get("capabilities").cloned().unwrap_or(Value::Null);
        client.notify("initialized", json!({}))?;
        // Keep answering server requests for the client's lifetime.
        let writer = client.stdin_handle();
        std::thread::Builder::new()
            .name("lsp-replies".into())
            .spawn(move || {
                for msg in reply_rx {
                    if writer.lock().map(|mut w| write_msg(&mut *w, &msg)).is_err() {
                        break;
                    }
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(client)
    }

    fn stdin_handle(&self) -> Arc<Mutex<ChildStdin>> {
        // Duplicate the pipe handle for the replies thread.
        let w = self.stdin.lock().unwrap();
        #[cfg(unix)]
        {
            use std::os::fd::{AsFd, OwnedFd};
            let fd: OwnedFd = w.as_fd().try_clone_to_owned().expect("dup stdin");
            Arc::new(Mutex::new(ChildStdin::from(fd)))
        }
        #[cfg(windows)]
        {
            use std::os::windows::io::{AsHandle, OwnedHandle};
            let h: OwnedHandle = w.as_handle().try_clone_to_owned().expect("dup stdin");
            Arc::new(Mutex::new(ChildStdin::from(h)))
        }
    }

    pub fn is_alive(&self) -> bool {
        self.alive.load(Ordering::Relaxed)
    }

    /// "Indexing (45%)" while the server is busy.
    pub fn progress(&self) -> Option<String> {
        self.progress.lock().ok()?.values().next().cloned()
    }

    fn send_request(&self, method: &str, params: Value) -> Result<i64, String> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let msg = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        let mut w = self.stdin.lock().map_err(|e| e.to_string())?;
        write_msg(&mut *w, &msg).map_err(|e| e.to_string())?;
        Ok(id)
    }

    fn wait(&self, id: i64, timeout: Duration, replies: Option<&mpsc::Receiver<Value>>) -> Result<Value, String> {
        let (tx, rx) = mpsc::channel();
        self.pending.lock().map_err(|e| e.to_string())?.insert(id, tx);
        let deadline = std::time::Instant::now() + timeout;
        loop {
            // During the handshake, forward the reader's replies ourselves.
            if let Some(r) = replies {
                while let Ok(msg) = r.try_recv() {
                    let mut w = self.stdin.lock().map_err(|e| e.to_string())?;
                    let _ = write_msg(&mut *w, &msg);
                }
            }
            match rx.recv_timeout(Duration::from_millis(50)) {
                Ok(r) => return r,
                Err(mpsc::RecvTimeoutError::Timeout) if std::time::Instant::now() < deadline && self.is_alive() => continue,
                Err(_) => {
                    if let Ok(mut p) = self.pending.lock() {
                        p.remove(&id);
                    }
                    return Err(if self.is_alive() { "timed out".into() } else { format!("{} stopped", self.server.name) });
                }
            }
        }
    }

    /// Send a request and wait for its result.
    pub fn request(&self, method: &str, params: Value) -> Result<Value, String> {
        if !self.is_alive() {
            return Err(format!("{} stopped", self.server.name));
        }
        let id = self.send_request(method, params)?;
        self.wait(id, TIMEOUT, None)
    }

    pub fn notify(&self, method: &str, params: Value) -> Result<(), String> {
        let msg = json!({ "jsonrpc": "2.0", "method": method, "params": params });
        let mut w = self.stdin.lock().map_err(|e| e.to_string())?;
        write_msg(&mut *w, &msg).map_err(|e| e.to_string())
    }

    pub fn did_open(&self, path: &Path, lang: Lang, version: i32, text: &str) {
        let _ = self.notify(
            "textDocument/didOpen",
            json!({ "textDocument": { "uri": file_uri(path), "languageId": language_id(lang), "version": version, "text": text } }),
        );
    }

    pub fn did_change(&self, path: &Path, version: i32, text: &str) {
        let _ = self.notify(
            "textDocument/didChange",
            json!({ "textDocument": { "uri": file_uri(path), "version": version }, "contentChanges": [{ "text": text }] }),
        );
    }

    pub fn did_save(&self, path: &Path) {
        let _ = self.notify("textDocument/didSave", json!({ "textDocument": { "uri": file_uri(path) } }));
    }

    pub fn did_close(&self, path: &Path) {
        let _ = self.notify("textDocument/didClose", json!({ "textDocument": { "uri": file_uri(path) } }));
    }

    /// `{textDocument, position}` for a byte offset into `text`.
    pub fn position_params(path: &Path, text: &str, offset: usize) -> Value {
        let (line, character) = utf16_position(text, offset);
        json!({ "textDocument": { "uri": file_uri(path) }, "position": { "line": line, "character": character } })
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        if self.is_alive() {
            let id = self.next_id.fetch_add(1, Ordering::Relaxed);
            if let Ok(mut w) = self.stdin.lock() {
                let _ = write_msg(&mut *w, &json!({ "jsonrpc": "2.0", "id": id, "method": "shutdown" }));
                let _ = write_msg(&mut *w, &json!({ "jsonrpc": "2.0", "method": "exit" }));
            }
        }
        if let Ok(mut c) = self.child.lock() {
            // Give it a moment to exit by itself.
            for _ in 0..10 {
                if matches!(c.try_wait(), Ok(Some(_))) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

/// Language servers looked for on a server, in order: (command, args).
pub fn remote_servers(lang: Lang) -> &'static [(&'static str, &'static [&'static str])] {
    match lang {
        Lang::Rust => &[("rust-analyzer", &[])],
        Lang::Go => &[("gopls", &[])],
        Lang::Python => &[("basedpyright-langserver", &["--stdio"]), ("pyright-langserver", &["--stdio"]), ("pylsp", &[])],
        Lang::JavaScript | Lang::TypeScript | Lang::Tsx => &[("typescript-language-server", &["--stdio"])],
        Lang::C | Lang::Cpp => &[("clangd", &[])],
        Lang::Java => &[("jdtls", &[])],
        Lang::CSharp => &[("csharp-ls", &[])],
        Lang::Ruby => &[("ruby-lsp", &[]), ("solargraph", &["stdio"])],
        Lang::Php => &[("intelephense", &["--stdio"]), ("phpactor", &["language-server"])],
    }
}

/// `file://` URI of a path on a Unix server.
pub fn unix_uri(path: &str) -> String {
    let mut out = String::from("file://");
    for b in path.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~/:".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// A pipe's writing end, standing in for a child's stdin.
fn pipe_as_stdin(w: std::io::PipeWriter) -> Result<ChildStdin, String> {
    #[cfg(unix)]
    {
        let fd: std::os::fd::OwnedFd = w.into();
        Ok(ChildStdin::from(fd))
    }
    #[cfg(windows)]
    {
        let h: std::os::windows::io::OwnedHandle = w.into();
        Ok(ChildStdin::from(h))
    }
}

/// Rewrite `text` with each (from, to) of `map`.
/// One pass: what's put in is never rewritten again; at a place where
/// several match, the first pair wins.
pub fn translate(text: &str, map: &[(String, String)]) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    loop {
        let next = map.iter().filter(|(a, _)| !a.is_empty()).filter_map(|(a, b)| rest.find(a.as_str()).map(|i| (i, a.len(), b))).min_by_key(|&(i, _, _)| i);
        match next {
            Some((i, n, b)) => {
                out.push_str(&rest[..i]);
                out.push_str(b);
                rest = &rest[i + n..];
            }
            None => {
                out.push_str(rest);
                return out;
            }
        }
    }
}

/// Copy framed messages from `from` to `to`, translating paths.
fn pump(from: impl Read, mut to: impl Write, map: &[(String, String)]) {
    let mut r = BufReader::new(from);
    loop {
        let mut len = None;
        loop {
            let mut line = String::new();
            match r.read_line(&mut line) {
                Ok(0) | Err(_) => return,
                Ok(_) => {}
            }
            let line = line.trim_end();
            if line.is_empty() {
                break;
            }
            if let Some(v) = line.strip_prefix("Content-Length:") {
                len = v.trim().parse::<usize>().ok();
            }
        }
        let Some(len) = len else { continue };
        let mut body = vec![0; len];
        if r.read_exact(&mut body).is_err() {
            return;
        }
        let text = translate(&String::from_utf8_lossy(&body), map);
        if write!(to, "Content-Length: {}\r\n\r\n", text.len()).and_then(|_| to.write_all(text.as_bytes())).and_then(|_| to.flush()).is_err() {
            return;
        }
    }
}

fn write_msg(w: &mut impl Write, msg: &Value) -> std::io::Result<()> {
    let body = serde_json::to_vec(msg)?;
    write!(w, "Content-Length: {}\r\n\r\n", body.len())?;
    w.write_all(&body)?;
    w.flush()
}

fn read_loop(
    stdout: impl Read,
    pending: Pending,
    alive: Arc<AtomicBool>,
    progress: Arc<Mutex<HashMap<String, String>>>,
    diagnostics: Arc<Diagnostics>,
    replies: mpsc::Sender<Value>,
) {
    let mut r = BufReader::new(stdout);
    loop {
        let mut len = None;
        loop {
            let mut line = String::new();
            match r.read_line(&mut line) {
                Ok(0) | Err(_) => return finish(&pending, &alive),
                Ok(_) => {}
            }
            let line = line.trim_end();
            if line.is_empty() {
                break;
            }
            if let Some(v) = line.strip_prefix("Content-Length:") {
                len = v.trim().parse::<usize>().ok();
            }
        }
        let Some(len) = len else { continue };
        let mut body = vec![0; len];
        if r.read_exact(&mut body).is_err() {
            return finish(&pending, &alive);
        }
        let Ok(msg) = serde_json::from_slice::<Value>(&body) else { continue };
        let method = msg.get("method").and_then(Value::as_str);
        match (msg.get("id"), method) {
            // A response to us.
            (Some(id), None) => {
                let Some(id) = id.as_i64() else { continue };
                let result = match msg.get("error") {
                    Some(e) => Err(e.get("message").and_then(Value::as_str).unwrap_or("error").to_string()),
                    None => Ok(msg.get("result").cloned().unwrap_or(Value::Null)),
                };
                if let Some(tx) = pending.lock().ok().and_then(|mut p| p.remove(&id)) {
                    let _ = tx.send(result);
                }
            }
            // The server asks us something.
            (Some(id), Some(m)) => {
                let result = match m {
                    "workspace/configuration" => {
                        let n = msg.pointer("/params/items").and_then(Value::as_array).map_or(0, Vec::len);
                        Value::Array(vec![Value::Null; n])
                    }
                    "workspace/workspaceFolders" => Value::Null,
                    "workspace/applyEdit" => {
                        if let (Some(e), Ok(mut q)) = (msg.pointer("/params/edit"), diagnostics.edits.lock()) {
                            q.push(e.clone());
                        }
                        diagnostics.version.fetch_add(1, Ordering::AcqRel);
                        json!({ "applied": true })
                    }
                    _ => Value::Null,
                };
                let _ = replies.send(json!({ "jsonrpc": "2.0", "id": id, "result": result }));
            }
            (None, Some("textDocument/publishDiagnostics")) => {
                let Some(path) = msg.pointer("/params/uri").and_then(Value::as_str).and_then(uri_path) else { continue };
                let list = msg.pointer("/params/diagnostics").and_then(Value::as_array).cloned().unwrap_or_default();
                if let Ok(mut m) = diagnostics.by_file.lock() {
                    if list.is_empty() {
                        m.remove(&path);
                    } else {
                        m.insert(path, list);
                    }
                }
                diagnostics.version.fetch_add(1, Ordering::AcqRel);
            }
            // Notifications: only progress matters to us.
            (None, Some("$/progress")) => {
                let token = msg.pointer("/params/token").map(|t| t.to_string()).unwrap_or_default();
                let v = msg.pointer("/params/value");
                let kind = v.and_then(|v| v.get("kind")).and_then(Value::as_str);
                if let Ok(mut p) = progress.lock() {
                    match kind {
                        Some("end") => {
                            p.remove(&token);
                        }
                        Some(_) => {
                            let title = v.and_then(|v| v.get("title")).and_then(Value::as_str);
                            let pct = v.and_then(|v| v.get("percentage")).and_then(Value::as_u64);
                            let prev = p.get(&token).cloned();
                            let title = title.map(str::to_string).or_else(|| prev.map(|s| s.split(" (").next().unwrap_or("").to_string())).unwrap_or_default();
                            let text = match pct {
                                Some(n) => format!("{title} ({n}%)"),
                                None => title,
                            };
                            p.insert(token, text);
                        }
                        None => {}
                    }
                }
            }
            _ => {}
        }
    }
}

fn finish(pending: &Pending, alive: &AtomicBool) {
    alive.store(false, Ordering::Relaxed);
    if let Ok(mut p) = pending.lock() {
        for (_, tx) in p.drain() {
            let _ = tx.send(Err("server stopped".into()));
        }
    }
}

impl Client {
    /// Whether the server offers `provider` ("renameProvider" …).
    pub fn supports(&self, provider: &str) -> bool {
        self.capabilities.get(provider).is_some_and(|v| !v.is_null() && v != &Value::Bool(false))
    }

    /// Characters that should open completion ("." "::" …).
    pub fn completion_triggers(&self) -> Vec<String> {
        self.capabilities
            .pointer("/completionProvider/triggerCharacters")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
            .unwrap_or_default()
    }
}

/// Byte offset of an LSP position (UTF-16 columns), clamped to the text.
pub fn utf16_offset(text: &str, line: u32, character: u32) -> usize {
    let mut start = 0;
    for _ in 0..line {
        match text[start..].find('\n') {
            Some(i) => start += i + 1,
            None => return text.len(),
        }
    }
    let end = text[start..].find('\n').map_or(text.len(), |i| start + i);
    let mut n = 0u32;
    for (b, ch) in text[start..end].char_indices() {
        if n >= character {
            return start + b;
        }
        n += ch.len_utf16() as u32;
    }
    end
}

/// Apply LSP `TextEdit`s (all relative to the original text).
pub fn apply_text_edits(text: &str, edits: &[Value]) -> String {
    let pos = |v: &Value| utf16_offset(text, v["line"].as_u64().unwrap_or(0) as u32, v["character"].as_u64().unwrap_or(0) as u32);
    let mut spans: Vec<(usize, usize, &str)> = edits
        .iter()
        .map(|e| {
            let (s, t) = (pos(&e["range"]["start"]), pos(&e["range"]["end"]));
            (s.min(t), s.max(t), e["newText"].as_str().unwrap_or(""))
        })
        .collect();
    spans.sort_by_key(|(s, e, _)| (*s, *e));
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    for (s, e, new) in spans {
        if s < at {
            continue; // overlapping edits: keep the first
        }
        out.push_str(&text[at..s]);
        out.push_str(new);
        at = e;
    }
    out.push_str(&text[at..]);
    out
}

/// A `WorkspaceEdit`'s text edits, per file (`changes` and `documentChanges`).
pub fn workspace_edits(edit: &Value) -> Vec<(PathBuf, Vec<Value>)> {
    let mut out: Vec<(PathBuf, Vec<Value>)> = Vec::new();
    if let Some(m) = edit.get("changes").and_then(Value::as_object) {
        for (uri, edits) in m {
            if let (Some(p), Some(e)) = (uri_path(uri), edits.as_array()) {
                out.push((p, e.clone()));
            }
        }
    }
    if let Some(list) = edit.get("documentChanges").and_then(Value::as_array) {
        for dc in list {
            if let (Some(p), Some(e)) = (dc.pointer("/textDocument/uri").and_then(Value::as_str).and_then(uri_path), dc.get("edits").and_then(Value::as_array)) {
                out.push((p, e.clone()));
            }
        }
    }
    out
}

/// `file:///…` for a path (percent-encoded).
pub fn file_uri(path: &Path) -> String {
    let s = crate::file::simplify(path).to_string_lossy().replace('\\', "/");
    let mut out = String::from("file://");
    if !s.starts_with('/') {
        out.push('/');
    }
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~/:".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// The path of a `file://` URI.
pub fn uri_path(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let b = rest.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && let Ok(v) = u8::from_str_radix(std::str::from_utf8(&b[i + 1..i + 3]).unwrap_or("zz"), 16)
        {
            out.push(v);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    let s = String::from_utf8(out).ok()?;
    let s = match s.as_bytes() {
        [b'/', d, b':', ..] if cfg!(windows) && d.is_ascii_alphabetic() => s[1..].replace('/', "\\"),
        _ => s,
    };
    Some(crate::file::simplify(Path::new(&s)))
}

/// (line, UTF-16 column) of a byte offset.
pub fn utf16_position(text: &str, offset: usize) -> (u32, u32) {
    let offset = offset.min(text.len());
    let line_start = text[..offset].rfind('\n').map_or(0, |i| i + 1);
    let line = text[..line_start].matches('\n').count();
    let col: usize = text[line_start..offset].chars().map(char::len_utf16).sum();
    (line as u32, col as u32)
}

/// The character column of a UTF-16 column within `line_text`.
pub fn utf16_to_char_col(line_text: &str, utf16: u32) -> usize {
    let mut units = 0;
    for (n, c) in line_text.chars().enumerate() {
        if units >= utf16 as usize {
            return n;
        }
        units += c.len_utf16();
    }
    line_text.chars().count()
}

#[cfg(test)]
mod edit_tests {
    use super::*;

    #[test]
    fn edits() {
        let t = "let 中文 = 1;\nfoo(x)\n";
        assert_eq!(utf16_offset(t, 0, 4), 4);
        assert_eq!(utf16_offset(t, 0, 6), "let 中文".len());
        assert_eq!(utf16_offset(t, 9, 0), t.len(), "past the end clamps");
        let e = |l1, c1, l2, c2, s: &str| json!({ "range": { "start": { "line": l1, "character": c1 }, "end": { "line": l2, "character": c2 } }, "newText": s });
        assert_eq!(apply_text_edits(t, &[e(1, 4, 1, 5, "y"), e(0, 4, 0, 6, "name")]), "let name = 1;\nfoo(y)\n");
        assert_eq!(apply_text_edits(t, &[e(0, 0, 99, 0, "all")]), "all");
        let we = json!({ "changes": { file_uri(Path::new("/a/b.rs")): [e(0, 0, 0, 0, "x")] } });
        let w = workspace_edits(&we);
        assert_eq!(w[0].0, PathBuf::from("/a/b.rs"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_translated_for_a_remote_server() {
        let local = "/Users/a/Library/Mojipad/remote/web1/var/www";
        let map = vec![(format!("file://{local}"), "file:///var/www".to_string()), (local.to_string(), "/var/www".to_string())];
        let back: Vec<(String, String)> = map.iter().map(|(a, b)| (b.clone(), a.clone())).collect();
        let out = format!("{{\"uri\":\"file://{local}/src/a.rs\",\"rootPath\":\"{local}\"}}");
        let there = translate(&out, &map);
        assert_eq!(there, "{\"uri\":\"file:///var/www/src/a.rs\",\"rootPath\":\"/var/www\"}");
        assert_eq!(translate(&there, &back), out, "and back, nothing translated twice");
        assert_eq!(unix_uri("/srv/my app"), "file:///srv/my%20app");
    }

    #[test]
    fn positions() {
        let t = "ab\n中😀x";
        assert_eq!(utf16_position(t, 2), (0, 2));
        assert_eq!(utf16_position(t, t.find('x').unwrap()), (1, 3));
        assert_eq!(utf16_to_char_col("中😀x", 3), 2);
        let p = PathBuf::from("/tmp/a b/中.rs");
        assert_eq!(uri_path(&file_uri(&p)), Some(p));
    }

    #[test]
    fn roots() {
        let d = std::env::temp_dir().join(format!("mojipad-lsproot-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("ws/crates/a/src")).unwrap();
        std::fs::write(d.join("ws/Cargo.toml"), "").unwrap();
        std::fs::write(d.join("ws/crates/a/Cargo.toml"), "").unwrap();
        let f = d.join("ws/crates/a/src/lib.rs");
        assert_eq!(project_root(&f, Lang::Rust, Some(&d)), d.join("ws"), "outermost Cargo.toml");
        std::fs::create_dir_all(d.join("py/pkg")).unwrap();
        std::fs::write(d.join("py/pyproject.toml"), "").unwrap();
        assert_eq!(project_root(&d.join("py/pkg/m.py"), Lang::Python, Some(&d)), d.join("py"));
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Talks to a real rust-analyzer when one is installed.
    #[test]
    fn rust_analyzer_definition() {
        let Some(server) = server_for(Lang::Rust) else { return };
        let d = std::env::temp_dir().join(format!("mojipad-ra-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("src")).unwrap();
        std::fs::write(d.join("Cargo.toml"), "[package]\nname = \"t\"\nversion = \"0.1.0\"\nedition = \"2021\"\n").unwrap();
        let src = "fn helper() -> i32 { 1 }\nfn main() { let _ = helper(); }\n";
        let main = d.join("src/main.rs");
        std::fs::write(&main, src).unwrap();
        let Ok(c) = Client::start(server, &d) else { return };
        c.did_open(&main, Lang::Rust, 1, src);
        let at = src.rfind("helper").unwrap() + 1;
        // rust-analyzer answers once it has loaded the crate (slow on CI).
        let mut found = None;
        for _ in 0..120 {
            if let Ok(v) = c.request("textDocument/definition", Client::position_params(&main, src, at))
                && !v.is_null()
                && v.as_array().is_none_or(|a| !a.is_empty())
            {
                found = Some(v);
                break;
            }
            std::thread::sleep(Duration::from_millis(500));
        }
        let v = found.expect("definition");
        let first = if v.is_array() { v[0].clone() } else { v };
        let line = first.pointer("/targetSelectionRange/start/line").or_else(|| first.pointer("/range/start/line"));
        assert_eq!(line.and_then(Value::as_u64), Some(0));
        let _ = std::fs::remove_dir_all(&d);
    }
}
#[cfg(test)]
mod probe {
    use super::*;
    #[test]
    #[ignore]
    fn probe_servers() {
        for (lang, ext, src, word) in [
            (Lang::Rust, "src/main.rs", "fn helper() -> i32 { 1 }\nfn main() { let _ = helper(); }\n", "helper()"),
            (Lang::C, "a.c", "int helper(void) { return 1; }\nint main(void) { return helper(); }\n", "helper()"),
            (Lang::Go, "main.go", "package main\nfunc helper() int { return 1 }\nfunc main() { _ = helper() }\n", "helper()"),
        ] {
            let Some(server) = server_for(lang) else { println!("{lang:?}: none"); continue };
            let d = std::env::temp_dir().join(format!("mojipad-probe-{lang:?}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&d);
            std::fs::create_dir_all(d.join("src")).unwrap();
            std::fs::write(d.join("Cargo.toml"), "[package]\nname = \"t\"\nversion = \"0.1.0\"\nedition = \"2021\"\n").unwrap();
            std::fs::write(d.join("go.mod"), "module t\n\ngo 1.21\n").unwrap();
            let f = d.join(ext);
            std::fs::write(&f, src).unwrap();
            let t = std::time::Instant::now();
            let c = match Client::start(server.clone(), &d) { Ok(c) => c, Err(e) => { println!("{lang:?}: start failed {e}"); continue } };
            c.did_open(&f, lang, 1, src);
            let at = src.rfind(word).unwrap() + 1;
            let mut ok = false;
            for _ in 0..40 {
                if let Ok(v) = c.request("textDocument/definition", Client::position_params(&f, src, at)) && !v.is_null() && v.as_array().is_none_or(|a| !a.is_empty()) { ok = true; println!("{lang:?} {}: {} in {:?}", server.name, v, t.elapsed()); break; }
                std::thread::sleep(Duration::from_millis(500));
            }
            if !ok { println!("{lang:?}: no answer"); }
            let calls = c.request("textDocument/prepareCallHierarchy", Client::position_params(&f, src, src.find(word).unwrap()));
            println!("  prepareCallHierarchy: {:?}", calls.map(|v| v.to_string().chars().take(120).collect::<String>()));
        }
    }
}
