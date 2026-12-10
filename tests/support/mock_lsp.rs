//! A scripted language server for the UI tests.
//!
//! - Every line containing `TODO_ERR` gets an error; a quick fix replaces
//!   it with `fixed`.
//! - Completion offers `alpha`, `beta`, `gamma_func`.
//! - Rename renames every whole-word occurrence in the document.
//! - Formatting removes trailing spaces.
//! - One inlay hint, `: i32`, at the end of the first line.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};

use serde_json::{Value, json};

fn send(out: &mut impl Write, msg: &Value) {
    let body = msg.to_string();
    let _ = write!(out, "Content-Length: {}\r\n\r\n{body}", body.len());
    let _ = out.flush();
}

fn diagnostics(uri: &str, text: &str) -> Value {
    let mut diags = Vec::new();
    for (i, line) in text.lines().enumerate() {
        if let Some(c) = line.find("TODO_ERR") {
            let c16 = line[..c].encode_utf16().count();
            diags.push(json!({
                "range": { "start": { "line": i, "character": c16 }, "end": { "line": i, "character": c16 + 8 } },
                "severity": 1, "source": "mock", "message": "TODO_ERR is not allowed"
            }));
        }
    }
    json!({ "jsonrpc": "2.0", "method": "textDocument/publishDiagnostics", "params": { "uri": uri, "diagnostics": diags } })
}

/// Whole-document replacement (positions past the end are clamped by clients).
fn whole(text: &str, new: String) -> Value {
    let lines = text.lines().count() + 1;
    json!([{ "range": { "start": { "line": 0, "character": 0 }, "end": { "line": lines, "character": 0 } }, "newText": new }])
}

fn word_at(text: &str, line: usize, col16: usize) -> Option<String> {
    let l = text.lines().nth(line)?;
    let mut n = 0;
    let mut byte = l.len();
    for (b, ch) in l.char_indices() {
        if n >= col16 {
            byte = b;
            break;
        }
        n += ch.len_utf16();
    }
    let is_w = |c: char| c.is_alphanumeric() || c == '_';
    let s = l[..byte].rfind(|c: char| !is_w(c)).map_or(0, |i| i + 1);
    let e = l[byte..].find(|c: char| !is_w(c)).map_or(l.len(), |i| byte + i);
    (s < e).then(|| l[s..e].to_string())
}

fn main() {
    if std::env::args().any(|a| a == "--version") {
        println!("mock-lsp 1.0.0");
        return;
    }
    let mut input = BufReader::new(std::io::stdin());
    let mut out = std::io::stdout();
    let mut docs: HashMap<String, String> = HashMap::new();
    loop {
        let mut len = 0;
        loop {
            let mut line = String::new();
            if input.read_line(&mut line).unwrap_or(0) == 0 {
                return;
            }
            let line = line.trim_end();
            if line.is_empty() {
                break;
            }
            if let Some(v) = line.strip_prefix("Content-Length:") {
                len = v.trim().parse().unwrap_or(0);
            }
        }
        let mut body = vec![0; len];
        if input.read_exact(&mut body).is_err() {
            return;
        }
        let Ok(msg) = serde_json::from_slice::<Value>(&body) else { continue };
        let id = msg.get("id").cloned();
        let method = msg["method"].as_str().unwrap_or("");
        // What arrived, for tests to show when they fail.
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open("mock-lsp.log") {
            let _ = writeln!(f, "{method}");
        }
        let p = &msg["params"];
        let uri = p["textDocument"]["uri"].as_str().unwrap_or("").to_string();
        let reply = |out: &mut std::io::Stdout, result: Value| {
            if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open("mock-lsp.log") {
                let _ = writeln!(f, "  -> {}", if result.is_null() { "null".to_string() } else { result.to_string().chars().take(80).collect() });
            }
            send(out, &json!({ "jsonrpc": "2.0", "id": id, "result": result }))
        };
        match method {
            "initialize" => reply(
                &mut out,
                json!({ "capabilities": {
                    "textDocumentSync": 1,
                    "completionProvider": { "triggerCharacters": ["."] },
                    "codeActionProvider": true,
                    "renameProvider": true,
                    "documentFormattingProvider": true,
                    "inlayHintProvider": true,
                    "hoverProvider": true
                } }),
            ),
            "shutdown" => reply(&mut out, Value::Null),
            "exit" => return,
            "textDocument/didOpen" => {
                let text = p["textDocument"]["text"].as_str().unwrap_or("").to_string();
                send(&mut out, &diagnostics(&uri, &text));
                docs.insert(uri, text);
            }
            "textDocument/didChange" => {
                let text = p["contentChanges"][0]["text"].as_str().unwrap_or("").to_string();
                send(&mut out, &diagnostics(&uri, &text));
                docs.insert(uri, text);
            }
            "textDocument/completion" => reply(
                &mut out,
                json!({ "isIncomplete": false, "items": [
                    { "label": "alpha", "kind": 6 }, { "label": "beta", "kind": 6 }, { "label": "gamma_func", "kind": 3, "detail": "fn gamma_func()" }
                ] }),
            ),
            "textDocument/codeAction" => {
                let text = docs.get(&uri).cloned().unwrap_or_default();
                let actions = if text.contains("TODO_ERR") {
                    json!([{ "title": "Replace TODO_ERR with fixed", "kind": "quickfix",
                             "edit": { "changes": { uri.clone(): whole(&text, text.replace("TODO_ERR", "fixed")) } } }])
                } else {
                    json!([])
                };
                reply(&mut out, actions)
            }
            "textDocument/rename" => {
                let text = docs.get(&uri).cloned().unwrap_or_default();
                let (line, col) = (p["position"]["line"].as_u64().unwrap_or(0) as usize, p["position"]["character"].as_u64().unwrap_or(0) as usize);
                let new_name = p["newName"].as_str().unwrap_or("").to_string();
                match word_at(&text, line, col) {
                    Some(w) => {
                        let is_w = |c: char| c.is_alphanumeric() || c == '_';
                        let mut out_text = String::new();
                        let mut rest = text.as_str();
                        while let Some(i) = rest.find(&w) {
                            let before = rest[..i].chars().last();
                            let after = rest[i + w.len()..].chars().next();
                            out_text.push_str(&rest[..i]);
                            if before.is_some_and(is_w) || after.is_some_and(is_w) {
                                out_text.push_str(&w);
                            } else {
                                out_text.push_str(&new_name);
                            }
                            rest = &rest[i + w.len()..];
                        }
                        out_text.push_str(rest);
                        reply(&mut out, json!({ "changes": { uri.clone(): whole(&text, out_text) } }))
                    }
                    None => reply(&mut out, Value::Null),
                }
            }
            "textDocument/formatting" => {
                let text = docs.get(&uri).cloned().unwrap_or_default();
                let mut formatted: String = text.lines().map(|l| format!("{}\n", l.trim_end())).collect();
                if !text.ends_with('\n') {
                    formatted.pop();
                }
                reply(&mut out, whole(&text, formatted))
            }
            "textDocument/inlayHint" => {
                let text = docs.get(&uri).cloned().unwrap_or_default();
                let first = text.lines().next().unwrap_or("");
                reply(&mut out, json!([{ "position": { "line": 0, "character": first.encode_utf16().count() }, "label": ": i32", "kind": 1 }]))
            }
            "textDocument/hover" => reply(&mut out, Value::Null),
            _ if id.is_some() => reply(&mut out, Value::Null),
            _ => {}
        }
    }
}
