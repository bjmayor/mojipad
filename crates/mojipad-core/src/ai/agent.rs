//! A chat that can use tools (read and search the project, propose edits),
//! over both wire formats.
//!
//! Messages are kept as Anthropic-style content blocks (text, thinking with
//! its signature, tool_use, tool_result) exactly as the model sent them —
//! Claude needs its thinking blocks back unchanged in the next request —
//! and converted for OpenAI-format servers when sent.

use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use serde_json::{Value, json};

use super::{Endpoint, Failure, Format, MAX_TOKENS, auth_headers, chat_url, claude_fallbacks, curl_config, error_message, host, http_failure, is_anthropic, modern_claude, run_curl};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    User,
    Assistant,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Msg {
    pub role: Role,
    /// Anthropic-style content blocks.
    pub blocks: Vec<Value>,
}

impl Msg {
    pub fn user(text: &str) -> Msg {
        Msg { role: Role::User, blocks: vec![json!({ "type": "text", "text": text })] }
    }

    /// A user message with pictures (shown to the model before the text).
    pub fn user_with(text: &str, pictures: &[super::image::Picture]) -> Msg {
        let mut blocks: Vec<Value> = pictures
            .iter()
            .map(|p| json!({ "type": "image", "source": { "type": "base64", "media_type": p.mime, "data": p.base64() } }))
            .collect();
        if !text.is_empty() || blocks.is_empty() {
            blocks.push(json!({ "type": "text", "text": text }));
        }
        Msg { role: Role::User, blocks }
    }

    pub fn has_pictures(&self) -> bool {
        self.blocks.iter().any(|b| b["type"] == "image")
    }

    /// The answers to a turn's tool calls: (tool_use id, result, is_error).
    pub fn tool_results(results: &[(String, String, bool)]) -> Msg {
        Msg {
            role: Role::User,
            blocks: results.iter().map(|(id, content, err)| json!({ "type": "tool_result", "tool_use_id": id, "content": content, "is_error": err })).collect(),
        }
    }

    pub fn text(&self) -> String {
        self.blocks.iter().filter(|b| b["type"] == "text").filter_map(|b| b["text"].as_str()).collect::<Vec<_>>().join("")
    }

    /// The tool calls in an assistant message: (id, name, input).
    pub fn tool_uses(&self) -> Vec<(String, String, Value)> {
        self.blocks
            .iter()
            .filter(|b| b["type"] == "tool_use")
            .map(|b| (b["id"].as_str().unwrap_or("").to_string(), b["name"].as_str().unwrap_or("").to_string(), b["input"].clone()))
            .collect()
    }
}

/// A tool the model may call.
#[derive(Clone, Debug)]
pub struct Tool {
    pub name: &'static str,
    pub description: &'static str,
    /// JSON Schema of the input.
    pub schema: Value,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Text(String),
    Thinking(String),
    /// The model started calling a tool.
    ToolStart(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stop {
    EndTurn,
    ToolUse,
    MaxTokens,
}

/// The body of one request.
pub fn body(ep: &Endpoint, system: &str, msgs: &[Msg], tools: &[Tool]) -> (String, Vec<(String, String)>, String) {
    let mut headers = auth_headers(ep);
    headers.push(("Content-Type".into(), "application/json".into()));
    let b = match ep.format {
        Format::Anthropic => {
            let official = is_anthropic(&ep.base_url);
            let tools: Vec<Value> = tools
                .iter()
                .map(|t| {
                    let mut v = json!({ "name": t.name, "description": t.description, "input_schema": t.schema });
                    // Inputs (whole files) stream as they're written.
                    if official {
                        v["eager_input_streaming"] = json!(true);
                    }
                    v
                })
                .collect();
            let messages: Vec<Value> = msgs.iter().map(|m| json!({ "role": if m.role == Role::User { "user" } else { "assistant" }, "content": m.blocks })).collect();
            let mut b = json!({ "model": ep.model, "max_tokens": MAX_TOKENS, "system": system, "messages": messages, "tools": tools, "stream": true });
            if official && modern_claude(&ep.model) {
                b["thinking"] = json!({ "type": "adaptive", "display": "summarized" });
                if claude_fallbacks(&ep.model) {
                    b["fallbacks"] = json!("default");
                    headers.push(("anthropic-beta".into(), "server-side-fallback-2026-07-01".into()));
                }
            }
            b
        }
        Format::OpenAi => {
            let deepseek = host(&ep.base_url).ends_with("deepseek.com");
            let mut messages = vec![json!({ "role": "system", "content": system })];
            for m in msgs {
                messages.extend(openai_messages(m, deepseek));
            }
            let tools: Vec<Value> = tools.iter().map(|t| json!({ "type": "function", "function": { "name": t.name, "description": t.description, "parameters": t.schema } })).collect();
            json!({ "model": ep.model, "messages": messages, "tools": tools, "stream": true })
        }
    };
    (chat_url(ep.format, &ep.base_url), headers, b.to_string())
}

fn openai_messages(m: &Msg, deepseek: bool) -> Vec<Value> {
    match m.role {
        Role::User => {
            let mut out = Vec::new();
            let mut text = String::new();
            let mut pictures = Vec::new();
            for b in &m.blocks {
                match b["type"].as_str() {
                    Some("text") => text.push_str(b["text"].as_str().unwrap_or("")),
                    Some("image") => {
                        let s = &b["source"];
                        let url = format!("data:{};base64,{}", s["media_type"].as_str().unwrap_or("image/png"), s["data"].as_str().unwrap_or(""));
                        pictures.push(json!({ "type": "image_url", "image_url": { "url": url } }));
                    }
                    Some("tool_result") => out.push(json!({ "role": "tool", "tool_call_id": b["tool_use_id"], "content": b["content"] })),
                    _ => {}
                }
            }
            if !pictures.is_empty() {
                let mut parts = Vec::new();
                if !text.is_empty() {
                    parts.push(json!({ "type": "text", "text": text }));
                }
                parts.extend(pictures);
                out.push(json!({ "role": "user", "content": parts }));
            } else if !text.is_empty() {
                out.push(json!({ "role": "user", "content": text }));
            }
            out
        }
        Role::Assistant => {
            let text = m.text();
            let calls: Vec<Value> = m
                .tool_uses()
                .into_iter()
                .map(|(id, name, input)| json!({ "id": id, "type": "function", "function": { "name": name, "arguments": input.to_string() } }))
                .collect();
            let mut v = json!({ "role": "assistant", "content": if text.is_empty() { Value::Null } else { json!(text) } });
            if !calls.is_empty() {
                v["tool_calls"] = json!(calls);
            }
            // DeepSeek's thinking mode wants its reasoning back within a tool loop.
            if deepseek {
                let r: String = m.blocks.iter().filter(|b| b["type"] == "thinking").filter_map(|b| b["thinking"].as_str()).collect();
                if !r.is_empty() {
                    v["reasoning_content"] = json!(r);
                }
            }
            vec![v]
        }
    }
}

/// Collects a streamed reply into content blocks.
#[derive(Default)]
struct Collector {
    blocks: Vec<Value>,
    /// Anthropic: partial tool inputs, by block index.
    partial: Vec<(usize, String)>,
    /// OpenAI: tool calls by their index: (id, name, arguments).
    calls: Vec<(String, String, String)>,
    text: String,
    thinking: String,
    stop: Option<Stop>,
    error: Option<Failure>,
    any: bool,
}

impl Collector {
    fn data(&mut self, format: Format, data: &str, on: &mut dyn FnMut(Event)) {
        if data == "[DONE]" {
            return;
        }
        let Ok(v) = serde_json::from_str::<Value>(data) else { return };
        if v.get("error").is_some_and(|e| !e.is_null()) || v["type"] == "error" {
            self.error = Some(Failure::new(200, error_message(&v).unwrap_or_else(|| data.to_string())));
            return;
        }
        self.any = true;
        match format {
            Format::Anthropic => match v["type"].as_str() {
                Some("content_block_start") => {
                    let ix = v["index"].as_u64().unwrap_or(0) as usize;
                    let mut block = v["content_block"].clone();
                    if block["type"] == "tool_use" {
                        on(Event::ToolStart(block["name"].as_str().unwrap_or("").to_string()));
                        block["input"] = json!({});
                        self.partial.push((ix, String::new()));
                    }
                    while self.blocks.len() <= ix {
                        self.blocks.push(Value::Null);
                    }
                    self.blocks[ix] = block;
                }
                Some("content_block_delta") => {
                    let ix = v["index"].as_u64().unwrap_or(0) as usize;
                    let d = &v["delta"];
                    let Some(b) = self.blocks.get_mut(ix) else { return };
                    match d["type"].as_str() {
                        Some("text_delta") => {
                            let t = d["text"].as_str().unwrap_or("");
                            let prev = b["text"].as_str().unwrap_or("").to_string();
                            b["text"] = json!(prev + t);
                            on(Event::Text(t.to_string()));
                        }
                        Some("thinking_delta") => {
                            let t = d["thinking"].as_str().unwrap_or("");
                            let prev = b["thinking"].as_str().unwrap_or("").to_string();
                            b["thinking"] = json!(prev + t);
                            on(Event::Thinking(t.to_string()));
                        }
                        Some("signature_delta") => {
                            let prev = b["signature"].as_str().unwrap_or("").to_string();
                            b["signature"] = json!(prev + d["signature"].as_str().unwrap_or(""));
                        }
                        Some("input_json_delta") => {
                            if let Some(p) = self.partial.iter_mut().find(|p| p.0 == ix) {
                                p.1.push_str(d["partial_json"].as_str().unwrap_or(""));
                            }
                        }
                        _ => {}
                    }
                }
                Some("message_delta") => {
                    self.stop = match v["delta"]["stop_reason"].as_str() {
                        Some("tool_use") => Some(Stop::ToolUse),
                        Some("max_tokens") => Some(Stop::MaxTokens),
                        Some("refusal") => {
                            let mut f = Failure::new(200, "the model declined this request");
                            f.refused = true;
                            self.error = Some(f);
                            Some(Stop::EndTurn)
                        }
                        Some(_) => Some(Stop::EndTurn),
                        None => self.stop,
                    };
                }
                _ => {}
            },
            Format::OpenAi => {
                let Some(choice) = v.get("choices").and_then(|c| c.get(0)) else { return };
                let d = choice.get("delta").or_else(|| choice.get("message")).cloned().unwrap_or(Value::Null);
                for key in ["reasoning_content", "reasoning"] {
                    if let Some(s) = d.get(key).and_then(Value::as_str).filter(|s| !s.is_empty()) {
                        self.thinking.push_str(s);
                        on(Event::Thinking(s.to_string()));
                    }
                }
                if let Some(s) = d.get("content").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    self.text.push_str(s);
                    on(Event::Text(s.to_string()));
                }
                if let Some(calls) = d.get("tool_calls").and_then(Value::as_array) {
                    for c in calls {
                        let ix = c["index"].as_u64().unwrap_or(self.calls.len().saturating_sub(1) as u64) as usize;
                        while self.calls.len() <= ix {
                            self.calls.push(Default::default());
                        }
                        let slot = &mut self.calls[ix];
                        if let Some(id) = c["id"].as_str() {
                            slot.0 = id.to_string();
                        }
                        if let Some(n) = c["function"]["name"].as_str() {
                            if slot.1.is_empty() {
                                on(Event::ToolStart(n.to_string()));
                            }
                            slot.1.push_str(n);
                        }
                        if let Some(a) = c["function"]["arguments"].as_str() {
                            slot.2.push_str(a);
                        }
                    }
                }
                match choice.get("finish_reason").and_then(Value::as_str) {
                    Some("tool_calls") => self.stop = Some(Stop::ToolUse),
                    Some("length") => self.stop = Some(Stop::MaxTokens),
                    Some(_) => self.stop = Some(Stop::EndTurn),
                    None => {}
                }
            }
        }
    }

    fn finish(mut self, format: Format) -> (Msg, Stop) {
        let mut blocks: Vec<Value> = match format {
            Format::Anthropic => {
                for (ix, raw) in &self.partial {
                    if let Some(b) = self.blocks.get_mut(*ix) {
                        // A cut-off input: say so in the input the tool sees.
                        b["input"] = serde_json::from_str(raw).unwrap_or_else(|_| if raw.is_empty() { json!({}) } else { json!({ "__invalid_json": raw }) });
                    }
                }
                self.blocks.into_iter().filter(|b| !b.is_null()).collect()
            }
            Format::OpenAi => {
                let mut v = Vec::new();
                if !self.thinking.is_empty() {
                    v.push(json!({ "type": "thinking", "thinking": self.thinking }));
                }
                if !self.text.is_empty() {
                    v.push(json!({ "type": "text", "text": self.text }));
                }
                for (i, (id, name, args)) in self.calls.into_iter().enumerate() {
                    let id = if id.is_empty() { format!("call_{i}") } else { id };
                    let input: Value = serde_json::from_str(&args).unwrap_or_else(|_| if args.trim().is_empty() { json!({}) } else { json!({ "__invalid_json": args }) });
                    v.push(json!({ "type": "tool_use", "id": id, "name": name, "input": input }));
                }
                v
            }
        };
        let has_tools = blocks.iter().any(|b| b["type"] == "tool_use");
        let stop = match self.stop {
            Some(Stop::MaxTokens) => Stop::MaxTokens,
            _ if has_tools => Stop::ToolUse,
            _ => Stop::EndTurn,
        };
        // Some servers send empty text blocks; Anthropic rejects them later.
        blocks.retain(|b| !(b["type"] == "text" && b["text"].as_str().is_none_or(str::is_empty)));
        (Msg { role: Role::Assistant, blocks }, stop)
    }
}

/// One model turn: stream it (text and thinking go to `on`) and return the
/// assistant message and why it stopped. Blocks; run it off the UI thread.
pub fn turn(ep: &Endpoint, system: &str, msgs: &[Msg], tools: &[Tool], cancel: &Arc<AtomicBool>, on: &mut dyn FnMut(Event)) -> Result<(Msg, Stop), Failure> {
    let (url, headers, b) = body(ep, system, msgs, tools);
    let config = curl_config(ep, &url, &headers, Some(&b), 900);
    let mut c = Collector::default();
    let mut raw = String::new();
    let (status, stderr, cancelled) = run_curl(&config, cancel, &mut |l| {
        if let Some(data) = l.strip_prefix("data:") {
            c.data(ep.format, data.trim_start(), on);
        } else if !(l.is_empty() || l.starts_with("event:") || l.starts_with(':')) {
            raw.push_str(l);
            raw.push('\n');
        }
    })?;
    if cancelled {
        return Err(Failure::new(0, "stopped"));
    }
    if !(200..300).contains(&status) {
        return Err(http_failure(status, &raw, &stderr));
    }
    if let Some(e) = c.error.take() {
        return Err(e);
    }
    if !c.any {
        return Err(Failure::new(status, "empty reply"));
    }
    Ok(c.finish(ep.format))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    fn ep(format: Format, base: &str) -> Endpoint {
        Endpoint { format, base_url: base.into(), model: "m".into(), key: "k".into(), proxy: String::new() }
    }

    fn tool() -> Tool {
        Tool { name: "read_file", description: "Read a file", schema: json!({ "type": "object", "properties": { "path": { "type": "string" } }, "required": ["path"] }) }
    }

    /// Serve `replies` in order; return the request bodies.
    fn server(replies: Vec<String>) -> (String, std::thread::JoinHandle<Vec<String>>) {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://127.0.0.1:{}", l.local_addr().unwrap().port());
        let h = std::thread::spawn(move || {
            let mut seen = Vec::new();
            for r in replies {
                let (mut s, _) = l.accept().unwrap();
                let mut req = Vec::new();
                let mut buf = [0u8; 16384];
                loop {
                    let n = s.read(&mut buf).unwrap();
                    req.extend_from_slice(&buf[..n]);
                    let t = String::from_utf8_lossy(&req);
                    if let Some(h) = t.find("\r\n\r\n") {
                        let len = t[..h].lines().find_map(|x| x.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap())).unwrap_or(0);
                        if req.len() >= h + 4 + len || n == 0 {
                            break;
                        }
                    }
                }
                let t = String::from_utf8_lossy(&req).to_string();
                seen.push(t.split_once("\r\n\r\n").map(|x| x.1.to_string()).unwrap_or_default());
                s.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n{r}").as_bytes()).unwrap();
            }
            seen
        });
        (base, h)
    }

    #[test]
    fn pictures_in_both_formats() {
        let pic = crate::ai::image::Picture { mime: "image/png", bytes: vec![1, 2, 3], width: 1, height: 1 };
        let m = Msg::user_with("what is this?", std::slice::from_ref(&pic));
        assert!(m.has_pictures() && !Msg::user("x").has_pictures());
        let (_, _, a) = body(&ep(Format::Anthropic, "https://api.anthropic.com"), "s", std::slice::from_ref(&m), &[]);
        let a: Value = serde_json::from_str(&a).unwrap();
        assert_eq!(a["messages"][0]["content"][0], json!({ "type": "image", "source": { "type": "base64", "media_type": "image/png", "data": "AQID" } }));
        assert_eq!(a["messages"][0]["content"][1]["text"], "what is this?");
        let (_, _, o) = body(&ep(Format::OpenAi, "https://x.y"), "s", &[m, Msg::user_with("", &[pic])], &[]);
        let o: Value = serde_json::from_str(&o).unwrap();
        assert_eq!(o["messages"][1]["content"], json!([{ "type": "text", "text": "what is this?" }, { "type": "image_url", "image_url": { "url": "data:image/png;base64,AQID" } }]));
        assert_eq!(o["messages"][2]["content"], json!([{ "type": "image_url", "image_url": { "url": "data:image/png;base64,AQID" } }]));
    }

    #[test]
    fn openai_tool_loop() {
        let d = |v: Value| format!("data: {v}\n\n");
        let r1 = d(json!({"choices":[{"delta":{"content":"Let me look."}}]}))
            + &d(json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_1","function":{"name":"read_file","arguments":"{\"pa"}}]}}]}))
            + &d(json!({"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"th\":\"a.rs\"}"}}]},"finish_reason":"tool_calls"}]}))
            + "data: [DONE]\n\n";
        let r2 = d(json!({"choices":[{"delta":{"content":"It prints hi."},"finish_reason":"stop"}]})) + "data: [DONE]\n\n";
        let (base, h) = server(vec![r1, r2]);
        let e = ep(Format::OpenAi, &base);
        let cancel = Arc::new(AtomicBool::new(false));
        let mut msgs = vec![Msg::user("What does a.rs do?")];
        let mut events = Vec::new();
        let (m, stop) = turn(&e, "sys", &msgs, &[tool()], &cancel, &mut |ev| events.push(ev)).unwrap();
        assert_eq!(stop, Stop::ToolUse);
        assert_eq!(m.text(), "Let me look.");
        assert_eq!(m.tool_uses(), vec![("call_1".to_string(), "read_file".to_string(), json!({"path":"a.rs"}))]);
        assert!(events.contains(&Event::ToolStart("read_file".into())));
        msgs.push(m);
        msgs.push(Msg::tool_results(&[("call_1".into(), "fn main() { println!(\"hi\") }".into(), false)]));
        let (m, stop) = turn(&e, "sys", &msgs, &[tool()], &cancel, &mut |_| {}).unwrap();
        assert_eq!((m.text().as_str(), stop), ("It prints hi.", Stop::EndTurn));
        let seen = h.join().unwrap();
        let second: Value = serde_json::from_str(&seen[1]).unwrap();
        let roles: Vec<&str> = second["messages"].as_array().unwrap().iter().map(|m| m["role"].as_str().unwrap()).collect();
        assert_eq!(roles, ["system", "user", "assistant", "tool"]);
        assert_eq!(second["messages"][2]["tool_calls"][0]["function"]["arguments"], "{\"path\":\"a.rs\"}");
        assert_eq!(second["messages"][3]["tool_call_id"], "call_1");
        assert_eq!(second["tools"][0]["function"]["name"], "read_file");
    }

    #[test]
    fn anthropic_tool_loop_keeps_thinking() {
        let ev = |v: Value| format!("event: x\ndata: {v}\n\n");
        let r1 = ev(json!({"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":""}}))
            + &ev(json!({"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"Need the file."}}))
            + &ev(json!({"type":"content_block_delta","index":0,"delta":{"type":"signature_delta","signature":"SIG"}}))
            + &ev(json!({"type":"content_block_start","index":1,"content_block":{"type":"tool_use","id":"tu_1","name":"read_file","input":{}}}))
            + &ev(json!({"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"{\"path\":"}}))
            + &ev(json!({"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"\"a.rs\"}"}}))
            + &ev(json!({"type":"message_delta","delta":{"stop_reason":"tool_use"}}))
            + &ev(json!({"type":"message_stop"}));
        let r2 = ev(json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}))
            + &ev(json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"Done."}}))
            + &ev(json!({"type":"message_delta","delta":{"stop_reason":"end_turn"}}));
        let (base, h) = server(vec![r1, r2]);
        let e = ep(Format::Anthropic, &base);
        let cancel = Arc::new(AtomicBool::new(false));
        let mut msgs = vec![Msg::user("hi")];
        let (m, stop) = turn(&e, "sys", &msgs, &[tool()], &cancel, &mut |_| {}).unwrap();
        assert_eq!(stop, Stop::ToolUse);
        assert_eq!(m.blocks[0], json!({"type":"thinking","thinking":"Need the file.","signature":"SIG"}));
        assert_eq!(m.tool_uses()[0].2, json!({"path":"a.rs"}));
        msgs.push(m);
        msgs.push(Msg::tool_results(&[("tu_1".into(), "contents".into(), false)]));
        let (m, _) = turn(&e, "sys", &msgs, &[tool()], &cancel, &mut |_| {}).unwrap();
        assert_eq!(m.text(), "Done.");
        let seen = h.join().unwrap();
        let second: Value = serde_json::from_str(&seen[1]).unwrap();
        // The thinking block goes back exactly as received.
        assert_eq!(second["messages"][1]["content"][0], json!({"type":"thinking","thinking":"Need the file.","signature":"SIG"}));
        assert_eq!(second["messages"][2]["content"][0]["type"], "tool_result");
        assert_eq!(second["tools"][0]["input_schema"]["required"][0], "path");
        assert!(second["tools"][0].get("eager_input_streaming").is_none(), "only on api.anthropic.com");
    }
}

/// `MOJIPAD_LIVE_AI=minimax cargo test -p mojipad-core live_agent -- --ignored --nocapture`
#[cfg(test)]
mod live {
    use super::*;
    use crate::ai::{KeyStore, Settings};

    #[test]
    #[ignore]
    fn live_agent() {
        let id = std::env::var("MOJIPAD_LIVE_AI").unwrap_or_else(|_| "minimax".into());
        let store = KeyStore::File(std::env::temp_dir().join("mojipad-live-none.json"));
        let (key, _) = store.find(&id).expect("key in the environment");
        let ep = Endpoint::new(Settings { provider: id, ..Default::default() }.current(), key, "");
        let tools = [Tool { name: "read_file", description: "Read a file of the project", schema: json!({ "type": "object", "properties": { "path": { "type": "string" } }, "required": ["path"] }) }];
        let cancel = Arc::new(AtomicBool::new(false));
        let mut msgs = vec![Msg::user("What number does main.rs print? Read it first.")];
        for round in 0..4 {
            let (m, stop) = turn(&ep, "You are a coding assistant. Use tools.", &msgs, &tools, &cancel, &mut |_| {}).unwrap();
            println!("round {round}: {stop:?} text={:?} tools={:?}", m.text(), m.tool_uses());
            let calls = m.tool_uses();
            msgs.push(m);
            if stop != Stop::ToolUse {
                break;
            }
            let results: Vec<(String, String, bool)> = calls.into_iter().map(|(id, _, input)| (id, if input["path"].as_str().unwrap_or("").contains("main.rs") { "fn main() { println!(\"{}\", 6 * 7); }".to_string() } else { "no such file".into() }, false)).collect();
            msgs.push(Msg::tool_results(&results));
        }
        assert!(msgs.last().unwrap().text().contains("42"), "{:?}", msgs.last());
    }
}
