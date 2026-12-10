//! The bridge Claude Code's `/ide` uses to talk to an editor: a WebSocket
//! server on 127.0.0.1 speaking MCP (JSON-RPC 2.0), found through a lock
//! file in `~/.claude/ide/<port>.lock` and the `CLAUDE_CODE_SSE_PORT`
//! variable of the terminal Claude runs in.
//!
//! The protocol isn't officially documented; this follows the notes of
//! coder/claudecode.nvim (PROTOCOL.md), which mirror the VS Code extension.
//!
//! Connections must present the random token from the lock file. Tool
//! calls go to the app through [`Server::start`]'s handler, each on its own
//! thread, so a call that waits for the user (`openDiff`) doesn't hold up
//! the others.

use std::io;
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};
use tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tungstenite::{Message, WebSocket};

pub const AUTH_HEADER: &str = "x-claude-code-ide-authorization";

/// A tool call from Claude: answer it with [`Call::reply`].
pub struct Call {
    pub tool: String,
    pub args: Value,
    reply: Sender<Result<Value, String>>,
}

impl Call {
    /// A call made in-process (tests): its answer arrives on the receiver.
    pub fn local(tool: &str, args: Value) -> (Call, Receiver<Result<Value, String>>) {
        let (reply, rx) = mpsc::channel();
        (Call { tool: tool.into(), args, reply }, rx)
    }

    /// Text content (most tools answer one text block).
    pub fn reply_text(self, text: impl Into<String>) {
        let _ = self.reply.send(Ok(json!({ "content": [{ "type": "text", "text": text.into() }] })));
    }

    /// A JSON value, sent as text the way the VS Code extension does.
    pub fn reply_json(self, v: Value) {
        self.reply_text(v.to_string());
    }

    pub fn reply_error(self, message: impl Into<String>) {
        let _ = self.reply.send(Err(message.into()));
    }
}

/// Tool names and descriptions offered to Claude.
fn tools() -> Value {
    let path = json!({ "type": "object", "properties": { "filePath": { "type": "string" } }, "required": ["filePath"] });
    let none = json!({ "type": "object", "properties": {} });
    json!([
        { "name": "openFile", "description": "Open a file in the editor and optionally select a range of text", "inputSchema": {
            "type": "object", "properties": {
                "filePath": { "type": "string" }, "preview": { "type": "boolean" }, "startText": { "type": "string" },
                "endText": { "type": "string" }, "selectToEndOfLine": { "type": "boolean" }, "makeFrontmost": { "type": "boolean" }
            }, "required": ["filePath"] } },
        { "name": "openDiff", "description": "Open a diff of proposed changes to a file for the user to accept or reject", "inputSchema": {
            "type": "object", "properties": {
                "old_file_path": { "type": "string" }, "new_file_path": { "type": "string" },
                "new_file_contents": { "type": "string" }, "tab_name": { "type": "string" }
            }, "required": ["old_file_path", "new_file_path", "new_file_contents", "tab_name"] } },
        { "name": "getCurrentSelection", "description": "Get the current text selection in the active editor", "inputSchema": none },
        { "name": "getLatestSelection", "description": "Get the most recent text selection", "inputSchema": none },
        { "name": "getOpenEditors", "description": "Get information about currently open editors", "inputSchema": none },
        { "name": "getWorkspaceFolders", "description": "Get all workspace folders currently open in the IDE", "inputSchema": none },
        { "name": "getDiagnostics", "description": "Get language diagnostics", "inputSchema": { "type": "object", "properties": { "uri": { "type": "string" } } } },
        { "name": "checkDocumentDirty", "description": "Check if a document has unsaved changes", "inputSchema": path },
        { "name": "saveDocument", "description": "Save a document with unsaved changes", "inputSchema": path },
        { "name": "close_tab", "description": "Close a diff tab by name", "inputSchema": {
            "type": "object", "properties": { "tab_name": { "type": "string" } }, "required": ["tab_name"] } },
        { "name": "closeAllDiffTabs", "description": "Close all diff tabs in the editor", "inputSchema": none }
    ])
}

type Handler = Arc<dyn Fn(Call) + Send + Sync>;

pub struct Server {
    port: u16,
    token: String,
    lock: PathBuf,
    ide_name: String,
    clients: Arc<Mutex<Vec<Sender<String>>>>,
    stop: Arc<AtomicBool>,
}

/// `~/.claude/ide` (or `$CLAUDE_CONFIG_DIR/ide`).
pub fn lock_dir() -> Option<PathBuf> {
    match std::env::var_os("CLAUDE_CONFIG_DIR").filter(|v| !v.is_empty()) {
        Some(d) => Some(PathBuf::from(d).join("ide")),
        None => std::env::home_dir().map(|h| h.join(".claude").join("ide")),
    }
}

fn new_token() -> io::Result<String> {
    let mut b = [0u8; 16];
    getrandom::fill(&mut b).map_err(|e| io::Error::other(e.to_string()))?;
    Ok(b.iter().map(|x| format!("{x:02x}")).collect())
}

impl Server {
    /// Listen on a random local port and write the lock file into `lock_dir`.
    pub fn start(ide_name: &str, folders: &[PathBuf], lock_dir: &Path, handler: impl Fn(Call) + Send + Sync + 'static) -> io::Result<Server> {
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let port = listener.local_addr()?.port();
        let token = new_token()?;
        std::fs::create_dir_all(lock_dir)?;
        let server = Server {
            port,
            token: token.clone(),
            lock: lock_dir.join(format!("{port}.lock")),
            ide_name: ide_name.to_string(),
            clients: Arc::default(),
            stop: Arc::default(),
        };
        server.write_lock(folders)?;
        let handler: Handler = Arc::new(handler);
        let clients = server.clients.clone();
        let stop = server.stop.clone();
        std::thread::Builder::new().name("ide-bridge".into()).spawn(move || {
            for stream in listener.incoming() {
                if stop.load(Ordering::Acquire) {
                    break;
                }
                let Ok(stream) = stream else { continue };
                let (token, handler, clients) = (token.clone(), handler.clone(), clients.clone());
                let _ = std::thread::Builder::new().name("ide-client".into()).spawn(move || serve(stream, &token, handler, clients));
            }
        })?;
        Ok(server)
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    /// Environment for a terminal whose `claude` should connect here.
    pub fn env(&self) -> Vec<(String, String)> {
        vec![("CLAUDE_CODE_SSE_PORT".into(), self.port.to_string()), ("ENABLE_IDE_INTEGRATION".into(), "true".into())]
    }

    /// Rewrite the lock file with the folders now open.
    pub fn write_lock(&self, folders: &[PathBuf]) -> io::Result<()> {
        let lock = json!({
            "pid": std::process::id(),
            "workspaceFolders": folders.iter().map(|f| f.to_string_lossy()).collect::<Vec<_>>(),
            "ideName": self.ide_name,
            "transport": "ws",
            "authToken": self.token,
        });
        crate::file::write(&self.lock, lock.to_string().as_bytes()).map(|_| ())
    }

    /// Send a notification (`selection_changed` …) to every connected Claude.
    pub fn notify(&self, method: &str, params: Value) {
        let msg = json!({ "jsonrpc": "2.0", "method": method, "params": params }).to_string();
        self.clients.lock().unwrap().retain(|c| c.send(msg.clone()).is_ok());
    }

    /// How many Claude sessions are connected.
    pub fn connected(&self) -> usize {
        let mut c = self.clients.lock().unwrap();
        // Drop the ones whose connection ended.
        c.retain(|s| s.send(String::new()).is_ok());
        c.len()
    }

    #[cfg(test)]
    fn token(&self) -> &str {
        &self.token
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        let _ = std::fs::remove_file(&self.lock);
        // Wake the accept loop so it sees `stop`.
        let _ = TcpStream::connect(("127.0.0.1", self.port));
    }
}

fn constant_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn serve(stream: TcpStream, token: &str, handler: Handler, clients: Arc<Mutex<Vec<Sender<String>>>>) {
    let trace = std::env::var_os("MOJIPAD_TRACE_IDE").is_some();
    if trace {
        eprintln!("[ide] tcp connection");
    }
    let check = |req: &Request, resp: Response| -> Result<Response, ErrorResponse> {
        let ok = req.headers().get(AUTH_HEADER).is_some_and(|v| constant_eq(v.as_bytes(), token.as_bytes()));
        if trace {
            let names: Vec<&str> = req.headers().keys().map(|k| k.as_str()).collect();
            eprintln!("[ide] handshake {} ok={ok} headers={names:?}", req.uri());
        }
        if ok {
            // Claude asks for the "mcp" subprotocol and needs it echoed.
            let mut resp = resp;
            if let Some(first) = req.headers().get("sec-websocket-protocol").and_then(|v| v.to_str().ok()).and_then(|v| v.split(',').next())
                && let Ok(v) = first.trim().parse()
            {
                resp.headers_mut().insert("sec-websocket-protocol", v);
            }
            Ok(resp)
        } else {
            let mut e = ErrorResponse::new(Some("unauthorized".into()));
            *e.status_mut() = tungstenite::http::StatusCode::UNAUTHORIZED;
            Err(e)
        }
    };
    let mut ws = match tungstenite::accept_hdr(stream, check) {
        Ok(ws) => ws,
        Err(e) => {
            if trace {
                eprintln!("[ide] handshake failed: {e}");
            }
            return;
        }
    };
    let _ = ws.get_mut().set_read_timeout(Some(Duration::from_millis(50)));
    let (out_tx, out_rx) = mpsc::channel::<String>();
    clients.lock().unwrap().push(out_tx.clone());
    run(&mut ws, &out_tx, &out_rx, &handler);
}

fn run(ws: &mut WebSocket<TcpStream>, out_tx: &Sender<String>, out_rx: &Receiver<String>, handler: &Handler) {
    loop {
        // Replies and notifications waiting to go out.
        while let Ok(msg) = out_rx.try_recv() {
            if msg.is_empty() {
                continue;
            }
            if ws.send(Message::text(msg)).is_err() {
                return;
            }
        }
        match ws.read() {
            Ok(Message::Text(t)) => {
                if let Some(reply) = handle(t.as_str(), out_tx, handler) {
                    let _ = out_tx.send(reply);
                }
            }
            Ok(Message::Close(_)) => return,
            Ok(_) => {}
            Err(tungstenite::Error::Io(e)) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => {}
            Err(_) => return,
        }
    }
}

/// Answer one JSON-RPC message; tool calls answer later through `out`.
fn handle(text: &str, out: &Sender<String>, handler: &Handler) -> Option<String> {
    let msg: Value = serde_json::from_str(text).ok()?;
    let id = msg.get("id").cloned();
    let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
    if std::env::var_os("MOJIPAD_TRACE_IDE").is_some() {
        let tool = msg["params"]["name"].as_str().unwrap_or("");
        eprintln!("[ide] {method} {tool}");
    }
    let ok = |result: Value| Some(json!({ "jsonrpc": "2.0", "id": id, "result": result }).to_string());
    match method {
        "initialize" => ok(json!({
            "protocolVersion": msg["params"]["protocolVersion"].as_str().unwrap_or("2025-03-26"),
            "capabilities": { "tools": { "listChanged": true }, "logging": {} },
            "serverInfo": { "name": "Mojipad", "version": env!("CARGO_PKG_VERSION") }
        })),
        "tools/list" => ok(json!({ "tools": tools() })),
        "ping" => ok(json!({})),
        "prompts/list" => ok(json!({ "prompts": [] })),
        "resources/list" => ok(json!({ "resources": [] })),
        "tools/call" => {
            let id = id?;
            let tool = msg["params"]["name"].as_str().unwrap_or("").to_string();
            let args = msg["params"].get("arguments").cloned().unwrap_or(json!({}));
            let (tx, rx) = mpsc::channel();
            let (out, handler) = (out.clone(), handler.clone());
            std::thread::spawn(move || {
                handler(Call { tool, args, reply: tx });
                let reply = match rx.recv() {
                    Ok(Ok(result)) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
                    Ok(Err(e)) => json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32000, "message": e } }),
                    Err(_) => json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32000, "message": "the editor dropped the request" } }),
                };
                let _ = out.send(reply.to_string());
            });
            None
        }
        // Notifications (initialized, ide_connected …) need no answer.
        _ if id.is_none() => None,
        _ => Some(json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": format!("unknown method {method}") } }).to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tungstenite::client::IntoClientRequest;

    fn connect(port: u16, token: Option<&str>) -> Result<WebSocket<tungstenite::stream::MaybeTlsStream<TcpStream>>, tungstenite::Error> {
        let mut req = format!("ws://127.0.0.1:{port}").into_client_request().unwrap();
        if let Some(t) = token {
            req.headers_mut().insert(AUTH_HEADER, t.parse().unwrap());
        }
        // As Claude Code does: the client fails unless the server echoes it.
        req.headers_mut().insert("sec-websocket-protocol", "mcp".parse().unwrap());
        tungstenite::connect(req).map(|(ws, _)| ws)
    }

    fn rpc(ws: &mut WebSocket<tungstenite::stream::MaybeTlsStream<TcpStream>>, v: Value) -> Value {
        ws.send(Message::text(v.to_string())).unwrap();
        loop {
            if let Message::Text(t) = ws.read().unwrap() {
                let r: Value = serde_json::from_str(t.as_str()).unwrap();
                if r.get("id").is_some() {
                    return r;
                }
            }
        }
    }

    #[test]
    fn bridge() {
        let dir = std::env::temp_dir().join(format!("mojipad-ide-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let server = Server::start("Mojipad", &[PathBuf::from("/proj")], &dir, |call: Call| match call.tool.clone().as_str() {
            "getWorkspaceFolders" => call.reply_json(json!({ "success": true, "folders": [] })),
            "openDiff" => {
                // The user takes a moment to decide.
                std::thread::sleep(Duration::from_millis(200));
                call.reply_text("FILE_SAVED")
            }
            other => call.reply_error(format!("no {other}")),
        })
        .unwrap();

        // The lock file tells Claude where to connect and with what token.
        let lock: Value = serde_json::from_slice(&std::fs::read(dir.join(format!("{}.lock", server.port()))).unwrap()).unwrap();
        assert_eq!(lock["ideName"], "Mojipad");
        assert_eq!(lock["transport"], "ws");
        assert_eq!(lock["workspaceFolders"][0], "/proj");
        assert_eq!(lock["authToken"].as_str().unwrap().len(), 32);
        assert_eq!(server.env()[0], ("CLAUDE_CODE_SSE_PORT".to_string(), server.port().to_string()));

        // Without (or with a wrong) token: refused.
        assert!(connect(server.port(), None).is_err());
        assert!(connect(server.port(), Some("00000000000000000000000000000000")).is_err());

        let mut ws = connect(server.port(), Some(server.token())).unwrap();
        let init = rpc(&mut ws, json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "protocolVersion": "2025-03-26" } }));
        assert_eq!(init["result"]["serverInfo"]["name"], "Mojipad");
        let list = rpc(&mut ws, json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }));
        assert!(list["result"]["tools"].as_array().unwrap().iter().any(|t| t["name"] == "openDiff"));

        // A slow call doesn't block a quick one sent after it.
        ws.send(Message::text(json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": { "name": "openDiff", "arguments": {} } }).to_string())).unwrap();
        let quick = rpc(&mut ws, json!({ "jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": { "name": "getWorkspaceFolders" } }));
        assert_eq!(quick["id"], 4);
        assert_eq!(quick["result"]["content"][0]["type"], "text");
        let slow = loop {
            if let Message::Text(t) = ws.read().unwrap() {
                break serde_json::from_str::<Value>(t.as_str()).unwrap();
            }
        };
        assert_eq!(slow["id"], 3);
        assert_eq!(slow["result"]["content"][0]["text"], "FILE_SAVED");
        let err = rpc(&mut ws, json!({ "jsonrpc": "2.0", "id": 5, "method": "tools/call", "params": { "name": "nope" } }));
        assert!(err["error"]["message"].as_str().unwrap().contains("nope"));

        // Notifications reach connected clients.
        assert_eq!(server.connected(), 1);
        server.notify("selection_changed", json!({ "text": "hi" }));
        let note = loop {
            if let Message::Text(t) = ws.read().unwrap() {
                break serde_json::from_str::<Value>(t.as_str()).unwrap();
            }
        };
        assert_eq!(note["method"], "selection_changed");

        let lock_path = dir.join(format!("{}.lock", server.port()));
        drop(server);
        assert!(!lock_path.exists(), "the lock file goes with the server");
    }
}
