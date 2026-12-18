//! Claude Code and Codex as chat backends: run the agent's own program, read
//! what it streams, and answer its questions. Nothing here draws anything.
//!
//! This is how the VS Code extensions work too: the agent runs as a child
//! process speaking JSON lines (Claude Code's `stream-json`, Codex's
//! `app-server`), and the editor shows the conversation itself.

use std::collections::HashMap;
use std::io::{self, BufRead as _, BufReader, Read as _, Write as _};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

/// What an agent tells the chat, the same for every agent.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// The session is up: its id, the model, and the slash commands it offers.
    Ready { session: String, model: String, commands: Vec<String> },
    /// More of the reply, as it is written.
    Text(String),
    /// More of its reasoning.
    Thinking(String),
    /// It started using a tool; `input` is the call as JSON.
    ToolStart { id: String, name: String, input: Value },
    /// What a tool gave back.
    ToolResult { id: String, text: String, error: bool },
    /// It wants to use a tool and waits for yes or no (see [`Decision`]).
    Permission(Permission),
    /// A question that was waiting is no longer needed.
    PermissionCancelled(String),
    /// The turn is over. `error` is set when it ended badly.
    TurnDone { error: Option<String>, cost_usd: Option<f64>, session: Option<String> },
    /// Something went wrong outside a turn: the program could not start or died.
    Failed(String),
    /// The program exited.
    Exited,
}

/// A tool call waiting for the user.
#[derive(Clone, Debug, PartialEq)]
pub struct Permission {
    /// Echo it back in the answer.
    pub id: String,
    pub tool: String,
    pub input: Value,
    /// Why the agent is asking, when it says.
    pub reason: Option<String>,
}

/// The user's answer to a [`Permission`].
#[derive(Clone, Debug, PartialEq)]
pub enum Decision {
    /// Run it, as asked or with this input instead.
    Allow(Option<Value>),
    /// Don't, and tell the agent why.
    Deny(String),
}

// ---------------------------------------------------------------------
// Claude Code: what it prints

/// What one line of Claude Code's output means for the chat. A line we don't
/// care about (hooks, status, rate limits) or can't read gives nothing.
///
/// Text and reasoning come from the streamed deltas, so the full `assistant`
/// message only adds its tool calls. Messages from sub-agents (a tool call's
/// own conversation) are left out: the chat shows the tool call that started
/// them.
pub fn parse_claude_line(line: &str) -> Vec<Event> {
    let Ok(v) = serde_json::from_str::<Value>(line) else { return Vec::new() };
    let kind = v.get("type").and_then(Value::as_str).unwrap_or("");
    let sub_agent = v.get("parent_tool_use_id").is_some_and(|p| !p.is_null());
    match kind {
        "system" if v.get("subtype").and_then(Value::as_str) == Some("init") => vec![Event::Ready {
            session: str_of(&v, "session_id"),
            model: str_of(&v, "model"),
            commands: v.get("slash_commands").and_then(Value::as_array).map(|a| a.iter().filter_map(|c| c.as_str().map(String::from)).collect()).unwrap_or_default(),
        }],
        "stream_event" if !sub_agent => {
            let delta = &v["event"]["delta"];
            if v["event"]["type"] != "content_block_delta" {
                return Vec::new();
            }
            match delta["type"].as_str() {
                Some("text_delta") => delta["text"].as_str().map(|t| vec![Event::Text(t.into())]).unwrap_or_default(),
                Some("thinking_delta") => delta["thinking"].as_str().map(|t| vec![Event::Thinking(t.into())]).unwrap_or_default(),
                _ => Vec::new(),
            }
        }
        "assistant" if !sub_agent => blocks(&v["message"]["content"])
            .filter(|b| b["type"] == "tool_use")
            .map(|b| Event::ToolStart { id: str_of(b, "id"), name: str_of(b, "name"), input: b["input"].clone() })
            .collect(),
        "user" if !sub_agent => blocks(&v["message"]["content"])
            .filter(|b| b["type"] == "tool_result")
            .map(|b| Event::ToolResult { id: str_of(b, "tool_use_id"), text: result_text(&b["content"]), error: b["is_error"].as_bool().unwrap_or(false) })
            .collect(),
        "result" => {
            let failed = v["is_error"].as_bool().unwrap_or(false);
            let text = str_of(&v, "result");
            vec![Event::TurnDone {
                error: failed.then(|| if text.is_empty() { str_of(&v, "subtype") } else { text }),
                cost_usd: v["total_cost_usd"].as_f64(),
                session: v.get("session_id").and_then(Value::as_str).map(String::from),
            }]
        }
        "control_request" if v["request"]["subtype"] == "can_use_tool" => {
            let r = &v["request"];
            vec![Event::Permission(Permission {
                id: str_of(&v, "request_id"),
                tool: str_of(r, "tool_name"),
                input: r["input"].clone(),
                reason: r.get("decision_reason").and_then(Value::as_str).filter(|s| !s.is_empty()).map(String::from),
            })]
        }
        "control_cancel_request" => vec![Event::PermissionCancelled(str_of(&v, "request_id"))],
        _ => Vec::new(),
    }
}

fn str_of(v: &Value, key: &str) -> String {
    v.get(key).and_then(Value::as_str).unwrap_or("").to_string()
}

/// The content blocks of a message; a plain string is one text block.
fn blocks(content: &Value) -> impl Iterator<Item = &Value> {
    content.as_array().into_iter().flatten()
}

/// A tool result's content: a string, or text blocks (pictures are skipped).
fn result_text(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(parts) => parts.iter().filter_map(|p| p["text"].as_str()).collect::<Vec<_>>().join("\n"),
        _ => String::new(),
    }
}

// ---------------------------------------------------------------------
// Claude Code: what we send

/// A message from the user, as one line.
pub fn claude_user_message(text: &str) -> String {
    json!({
        "type": "user",
        "message": { "role": "user", "content": [{ "type": "text", "text": text }] },
        "parent_tool_use_id": null,
    })
    .to_string()
}

/// The answer to a [`Permission`]. An allow carries the input to run: the
/// one asked for unless the user changed it.
pub fn claude_permission_reply(id: &str, decision: &Decision, asked: &Value) -> String {
    let response = match decision {
        Decision::Allow(changed) => json!({ "behavior": "allow", "updatedInput": changed.as_ref().unwrap_or(asked) }),
        Decision::Deny(message) => json!({ "behavior": "deny", "message": message }),
    };
    json!({ "type": "control_response", "response": { "subtype": "success", "request_id": id, "response": response } }).to_string()
}

/// Ask Claude Code to stop what it is doing.
pub fn claude_interrupt(request_id: &str) -> String {
    json!({ "type": "control_request", "request_id": request_id, "request": { "subtype": "interrupt" } }).to_string()
}

// ---------------------------------------------------------------------
// Claude Code: the process

/// Which conversation a session starts from.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Resume {
    /// A new one.
    #[default]
    Fresh,
    /// The project's most recent one.
    Continue,
    /// A particular one.
    Session(String),
}

/// How to start Claude Code.
#[derive(Clone, Debug, Default)]
pub struct ClaudeOptions {
    /// The `claude` program.
    pub program: PathBuf,
    /// The project folder.
    pub cwd: PathBuf,
    pub resume: Resume,
    /// `default`, `acceptEdits`, `plan` or `bypassPermissions`.
    pub permission_mode: Option<String>,
    pub model: Option<String>,
    /// Extra environment: a model service's address and key, for one.
    pub env: Vec<(String, String)>,
    /// Extra command-line arguments, after the ones above.
    pub extra_args: Vec<String>,
}

/// The command line for a session: JSON lines both ways, partial messages as
/// they stream, and the user asked about every tool that needs permission.
pub fn claude_args(o: &ClaudeOptions) -> Vec<String> {
    let mut args: Vec<String> = ["-p", "--output-format", "stream-json", "--verbose", "--input-format", "stream-json", "--include-partial-messages", "--permission-prompt-tool=stdio"]
        .map(String::from)
        .into();
    match &o.resume {
        Resume::Fresh => {}
        Resume::Continue => args.push("--continue".into()),
        Resume::Session(id) => args.extend(["--resume".into(), id.clone()]),
    }
    if let Some(mode) = &o.permission_mode {
        args.extend(["--permission-mode".into(), mode.clone()]);
    }
    if let Some(model) = &o.model {
        args.extend(["--model".into(), model.clone()]);
    }
    args.extend(o.extra_args.iter().cloned());
    args
}

/// A running Claude Code. Its events go to the callback given to
/// [`ClaudeSession::start`], on a thread of their own. Dropping it stops the
/// program.
pub struct ClaudeSession {
    stdin: Mutex<ChildStdin>,
    /// Taken by the reader once the output ends; until then it can be killed.
    child: Arc<Mutex<Option<Child>>>,
    /// The input of each tool call that waits for an answer.
    asked: Arc<Mutex<HashMap<String, Value>>>,
    requests: AtomicU64,
}

impl ClaudeSession {
    pub fn start(opts: &ClaudeOptions, on_event: impl Fn(Event) + Send + 'static) -> io::Result<ClaudeSession> {
        let mut cmd = Command::new(&opts.program);
        cmd.args(claude_args(opts)).current_dir(&opts.cwd).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        for (k, v) in &opts.env {
            cmd.env(k, v);
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt as _;
            cmd.creation_flags(0x0800_0000);
        }
        let mut child = cmd.spawn()?;
        let (stdin, stdout, mut stderr) = match (child.stdin.take(), child.stdout.take(), child.stderr.take()) {
            (Some(i), Some(o), Some(e)) => (i, o, e),
            _ => return Err(io::Error::other("the program's pipes are missing")),
        };
        let child = Arc::new(Mutex::new(Some(child)));
        let asked: Arc<Mutex<HashMap<String, Value>>> = Arc::default();
        // What it says on stderr, to explain a failed start.
        let tail: Arc<Mutex<String>> = Arc::default();
        let t = tail.clone();
        std::thread::Builder::new().name("claude-stderr".into()).spawn(move || {
            let mut buf = [0u8; 1024];
            while let Ok(n) = stderr.read(&mut buf) {
                if n == 0 {
                    break;
                }
                if let Ok(mut t) = t.lock() {
                    t.push_str(&String::from_utf8_lossy(&buf[..n]));
                    if t.len() > 2000 {
                        let cut = t.len() - 2000;
                        let at = (cut..t.len()).find(|&i| t.is_char_boundary(i)).unwrap_or(t.len());
                        t.drain(..at);
                    }
                }
            }
        })?;
        let (reader_child, reader_asked) = (child.clone(), asked.clone());
        std::thread::Builder::new().name("claude-events".into()).spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                for event in parse_claude_line(&line) {
                    if let Event::Permission(p) = &event
                        && let Ok(mut a) = reader_asked.lock()
                    {
                        a.insert(p.id.clone(), p.input.clone());
                    }
                    on_event(event);
                }
            }
            // The output ended: the program is going away (or was killed).
            let status = reader_child.lock().ok().and_then(|mut c| c.take()).and_then(|mut c| c.wait().ok());
            if status.is_some_and(|s| !s.success()) {
                let said = tail.lock().map(|t| t.trim().to_string()).unwrap_or_default();
                on_event(Event::Failed(if said.is_empty() { "Claude Code stopped unexpectedly.".into() } else { said }));
            }
            on_event(Event::Exited);
        })?;
        Ok(ClaudeSession { stdin: Mutex::new(stdin), child, asked, requests: AtomicU64::new(0) })
    }

    fn write_line(&self, line: &str) -> io::Result<()> {
        let mut w = self.stdin.lock().map_err(|_| io::Error::other("poisoned"))?;
        w.write_all(line.as_bytes())?;
        w.write_all(b"\n")?;
        w.flush()
    }

    /// Say something to Claude Code.
    pub fn send(&self, text: &str) -> io::Result<()> {
        self.write_line(&claude_user_message(text))
    }

    /// Answer a [`Permission`] it asked.
    pub fn answer(&self, id: &str, decision: &Decision) -> io::Result<()> {
        let asked = self.asked.lock().ok().and_then(|mut a| a.remove(id)).unwrap_or(Value::Null);
        self.write_line(&claude_permission_reply(id, decision, &asked))
    }

    /// Stop what it is doing; the turn ends with an error result.
    pub fn interrupt(&self) -> io::Result<()> {
        let n = self.requests.fetch_add(1, Ordering::Relaxed) + 1;
        self.write_line(&claude_interrupt(&format!("mojipad-{n}")))
    }
}

impl Drop for ClaudeSession {
    fn drop(&mut self) {
        if let Some(c) = self.child.lock().ok().and_then(|mut c| c.take()) {
            let mut c = c;
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one(line: &str) -> Event {
        let mut events = parse_claude_line(line);
        assert_eq!(events.len(), 1, "{line}");
        events.remove(0)
    }

    #[test]
    fn init_says_which_session_model_and_commands() {
        let e = one(r#"{"type":"system","subtype":"init","session_id":"s-1","model":"claude-x","slash_commands":["compact","review"],"tools":["Bash"]}"#);
        assert_eq!(e, Event::Ready { session: "s-1".into(), model: "claude-x".into(), commands: vec!["compact".into(), "review".into()] });
    }

    #[test]
    fn streamed_text_and_reasoning_arrive_as_they_are_written() {
        let text = r#"{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"pong"}},"parent_tool_use_id":null}"#;
        assert_eq!(one(text), Event::Text("pong".into()));
        let think = r#"{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"hmm"}},"parent_tool_use_id":null}"#;
        assert_eq!(one(think), Event::Thinking("hmm".into()));
        // The other stream events carry nothing for the chat.
        assert!(parse_claude_line(r#"{"type":"stream_event","event":{"type":"message_start"},"parent_tool_use_id":null}"#).is_empty());
        assert!(parse_claude_line(r#"{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"input_json_delta","partial_json":"{"}}}"#).is_empty());
    }

    #[test]
    fn a_full_message_adds_only_its_tool_calls() {
        let line = r#"{"type":"assistant","parent_tool_use_id":null,"message":{"content":[
            {"type":"text","text":"Running it."},
            {"type":"tool_use","id":"toolu_1","name":"Bash","input":{"command":"echo hi"}}]}}"#;
        assert_eq!(one(line), Event::ToolStart { id: "toolu_1".into(), name: "Bash".into(), input: json!({ "command": "echo hi" }) });
    }

    #[test]
    fn tool_results_come_as_text_or_blocks_with_an_error_flag() {
        let plain = r#"{"type":"user","parent_tool_use_id":null,"message":{"content":[{"type":"tool_result","tool_use_id":"toolu_1","content":"hi\n"}]}}"#;
        assert_eq!(one(plain), Event::ToolResult { id: "toolu_1".into(), text: "hi\n".into(), error: false });
        let blocks = r#"{"type":"user","parent_tool_use_id":null,"message":{"content":[{"type":"tool_result","tool_use_id":"toolu_2","is_error":true,"content":[{"type":"text","text":"no such file"},{"type":"image","source":{}},{"type":"text","text":"tried ./a"}]}]}}"#;
        assert_eq!(one(blocks), Event::ToolResult { id: "toolu_2".into(), text: "no such file\ntried ./a".into(), error: true });
    }

    #[test]
    fn a_sub_agents_own_conversation_is_left_out() {
        assert!(parse_claude_line(r#"{"type":"assistant","parent_tool_use_id":"toolu_9","message":{"content":[{"type":"tool_use","id":"t","name":"Read","input":{}}]}}"#).is_empty());
        assert!(parse_claude_line(r#"{"type":"stream_event","parent_tool_use_id":"toolu_9","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"x"}}}"#).is_empty());
    }

    #[test]
    fn the_result_ends_the_turn() {
        let ok = r#"{"type":"result","subtype":"success","is_error":false,"result":"pong","session_id":"s-1","total_cost_usd":0.0124}"#;
        assert_eq!(one(ok), Event::TurnDone { error: None, cost_usd: Some(0.0124), session: Some("s-1".into()) });
        let bad = r#"{"type":"result","subtype":"error_during_execution","is_error":true,"result":"API Error: overloaded","session_id":"s-1"}"#;
        assert_eq!(one(bad), Event::TurnDone { error: Some("API Error: overloaded".into()), cost_usd: None, session: Some("s-1".into()) });
        // No message: say which kind of end it was.
        let silent = r#"{"type":"result","subtype":"error_max_turns","is_error":true}"#;
        assert_eq!(one(silent), Event::TurnDone { error: Some("error_max_turns".into()), cost_usd: None, session: None });
    }

    #[test]
    fn a_tool_that_needs_permission_is_a_question() {
        let line = r#"{"type":"control_request","request_id":"req-7","request":{"subtype":"can_use_tool","tool_name":"Bash","input":{"command":"rm -rf build"},"decision_reason":"Not in the allow list"}}"#;
        assert_eq!(
            one(line),
            Event::Permission(Permission { id: "req-7".into(), tool: "Bash".into(), input: json!({ "command": "rm -rf build" }), reason: Some("Not in the allow list".into()) })
        );
        assert_eq!(one(r#"{"type":"control_cancel_request","request_id":"req-7"}"#), Event::PermissionCancelled("req-7".into()));
        // Other things the CLI asks the host are not for the user.
        assert!(parse_claude_line(r#"{"type":"control_request","request_id":"r","request":{"subtype":"hook_callback"}}"#).is_empty());
    }

    #[test]
    fn noise_gives_nothing() {
        for line in [
            r#"{"type":"system","subtype":"hook_started","hook_name":"SessionStart"}"#,
            r#"{"type":"system","subtype":"status","status":"requesting"}"#,
            r#"{"type":"rate_limit_event","rate_limit_info":{}}"#,
            r#"{"type":"something_new"}"#,
            "Warning: node deprecation",
            "",
            "{not json",
        ] {
            assert!(parse_claude_line(line).is_empty(), "{line:?}");
        }
    }

    #[test]
    fn the_messages_we_send_have_the_shapes_claude_code_expects() {
        let user: Value = serde_json::from_str(&claude_user_message("fix the bug")).unwrap();
        assert_eq!(user, json!({ "type": "user", "message": { "role": "user", "content": [{ "type": "text", "text": "fix the bug" }] }, "parent_tool_use_id": null }));

        let asked = json!({ "command": "ls" });
        let allow: Value = serde_json::from_str(&claude_permission_reply("req-7", &Decision::Allow(None), &asked)).unwrap();
        assert_eq!(allow, json!({ "type": "control_response", "response": { "subtype": "success", "request_id": "req-7", "response": { "behavior": "allow", "updatedInput": { "command": "ls" } } } }));
        let changed = json!({ "command": "ls -la" });
        let edited: Value = serde_json::from_str(&claude_permission_reply("req-7", &Decision::Allow(Some(changed)), &asked)).unwrap();
        assert_eq!(edited["response"]["response"]["updatedInput"], json!({ "command": "ls -la" }));
        let deny: Value = serde_json::from_str(&claude_permission_reply("req-8", &Decision::Deny("not now".into()), &asked)).unwrap();
        assert_eq!(deny["response"]["response"], json!({ "behavior": "deny", "message": "not now" }));
        assert_eq!(deny["response"]["request_id"], "req-8");

        let stop: Value = serde_json::from_str(&claude_interrupt("mojipad-1")).unwrap();
        assert_eq!(stop, json!({ "type": "control_request", "request_id": "mojipad-1", "request": { "subtype": "interrupt" } }));
    }


    #[test]
    fn the_command_line_asks_for_json_lines_and_for_permission() {
        let base = ClaudeOptions::default();
        let args = claude_args(&base);
        for want in ["-p", "stream-json", "--verbose", "--include-partial-messages", "--permission-prompt-tool=stdio"] {
            assert!(args.iter().any(|a| a == want), "{want} in {args:?}");
        }
        assert_eq!(args.iter().filter(|a| *a == "stream-json").count(), 2, "in and out");
        assert!(!args.iter().any(|a| a == "--continue" || a == "--resume" || a == "--model"));

        let cont = claude_args(&ClaudeOptions { resume: Resume::Continue, ..base.clone() });
        assert!(cont.contains(&"--continue".to_string()));
        let one = claude_args(&ClaudeOptions { resume: Resume::Session("abc".into()), permission_mode: Some("plan".into()), model: Some("haiku".into()), ..base });
        let at = |flag: &str| one.iter().position(|a| a == flag).map(|i| one[i + 1].as_str());
        assert_eq!((at("--resume"), at("--permission-mode"), at("--model")), (Some("abc"), Some("plan"), Some("haiku")));
    }

    /// A `claude` that records its arguments and the answers it gets, and
    /// behaves like Claude Code in stream-json mode.
    #[cfg(unix)]
    fn fake_claude(dir: &std::path::Path, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt as _;
        let path = dir.join("claude");
        std::fs::write(&path, format!("#!/bin/sh\n{body}")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    #[cfg(unix)]
    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("mojipad-agent-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[cfg(unix)]
    fn next(rx: &std::sync::mpsc::Receiver<Event>) -> Event {
        rx.recv_timeout(std::time::Duration::from_secs(10)).expect("an event within 10 s")
    }

    #[cfg(unix)]
    const FAKE: &str = r#"printf '%s\n' "$@" > args.txt
echo '{"type":"system","subtype":"init","session_id":"fake-1","model":"fake-model","slash_commands":["compact"]}'
while IFS= read -r line; do
  case "$line" in
    *'"control_response"'*)
      printf '%s\n' "$line" > answer.json
      echo '{"type":"user","parent_tool_use_id":null,"message":{"content":[{"type":"tool_result","tool_use_id":"t1","content":"files"}]}}'
      echo '{"type":"result","subtype":"success","is_error":false,"result":"done","session_id":"fake-1","total_cost_usd":0.01}' ;;
    *'"interrupt"'*)
      echo '{"type":"result","subtype":"error_during_execution","is_error":true,"result":"interrupted","session_id":"fake-1"}' ;;
    *'run ls'*)
      echo '{"type":"control_request","request_id":"r1","request":{"subtype":"can_use_tool","tool_name":"Bash","input":{"command":"ls"}}}' ;;
    *'wait forever'*) ;;
    *)
      echo '{"type":"stream_event","parent_tool_use_id":null,"event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"hello"}}}'
      echo '{"type":"result","subtype":"success","is_error":false,"result":"hello","session_id":"fake-1","total_cost_usd":0.01}' ;;
  esac
done
"#;

    #[cfg(unix)]
    #[test]
    fn a_conversation_with_a_program_that_speaks_stream_json() {
        let dir = temp("talk");
        let (tx, rx) = std::sync::mpsc::channel();
        let opts = ClaudeOptions { program: fake_claude(&dir, FAKE), cwd: dir.clone(), resume: Resume::Continue, permission_mode: Some("plan".into()), ..Default::default() };
        let session = ClaudeSession::start(&opts, move |e| {
            let _ = tx.send(e);
        })
        .unwrap();

        assert_eq!(next(&rx), Event::Ready { session: "fake-1".into(), model: "fake-model".into(), commands: vec!["compact".into()] });
        let args = std::fs::read_to_string(dir.join("args.txt")).unwrap();
        assert!(args.contains("--continue") && args.contains("--permission-mode\nplan"), "{args}");

        // An ordinary turn.
        session.send("hi").unwrap();
        assert_eq!(next(&rx), Event::Text("hello".into()));
        assert_eq!(next(&rx), Event::TurnDone { error: None, cost_usd: Some(0.01), session: Some("fake-1".into()) });

        // A tool that needs permission: the answer carries the input it asked about.
        session.send("please run ls").unwrap();
        let Event::Permission(p) = next(&rx) else { panic!("a question") };
        assert_eq!((p.id.as_str(), p.tool.as_str(), p.input.clone()), ("r1", "Bash", json!({ "command": "ls" })));
        session.answer("r1", &Decision::Allow(None)).unwrap();
        assert_eq!(next(&rx), Event::ToolResult { id: "t1".into(), text: "files".into(), error: false });
        assert!(matches!(next(&rx), Event::TurnDone { error: None, .. }));
        let sent: Value = serde_json::from_str(std::fs::read_to_string(dir.join("answer.json")).unwrap().trim()).unwrap();
        assert_eq!(sent["response"]["request_id"], "r1");
        assert_eq!(sent["response"]["response"], json!({ "behavior": "allow", "updatedInput": { "command": "ls" } }));

        // Stopping a turn that does not end by itself.
        session.send("wait forever").unwrap();
        session.interrupt().unwrap();
        assert!(matches!(next(&rx), Event::TurnDone { error: Some(e), .. } if e == "interrupted"));

        // Dropping the session ends the program, and the chat hears it.
        drop(session);
        assert_eq!(next(&rx), Event::Exited);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_program_that_dies_at_the_start_says_why() {
        let dir = temp("dies");
        let (tx, rx) = std::sync::mpsc::channel();
        let opts = ClaudeOptions { program: fake_claude(&dir, "echo 'Not logged in. Run claude to log in.' >&2\nexit 3\n"), cwd: dir.clone(), ..Default::default() };
        let _session = ClaudeSession::start(&opts, move |e| {
            let _ = tx.send(e);
        })
        .unwrap();
        assert_eq!(next(&rx), Event::Failed("Not logged in. Run claude to log in.".into()));
        assert_eq!(next(&rx), Event::Exited);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_missing_program_is_an_error_not_a_hang() {
        let opts = ClaudeOptions { program: PathBuf::from("/nonexistent/claude"), cwd: std::env::temp_dir(), ..Default::default() };
        assert!(ClaudeSession::start(&opts, |_| {}).is_err());
    }


    /// Talks to the real Claude Code, which costs a few cents: run it with
    /// `cargo test -p mojipad-core --lib real_claude -- --ignored --nocapture`.
    ///
    /// Read-only commands (`echo`, `ls`) run without asking, so this makes a
    /// folder: allowed once, refused once.
    #[ignore = "calls the real Claude Code and costs a few cents"]
    #[test]
    fn real_claude_asks_before_changing_things_and_obeys_the_answer() {
        let program = crate::servers::which("claude").expect("claude is installed");
        let dir = std::env::temp_dir().join(format!("mojipad-real-claude-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let opts = ClaudeOptions {
            program,
            cwd: dir.clone(),
            permission_mode: Some("default".into()),
            model: Some("haiku".into()),
            extra_args: vec!["--no-session-persistence".into()],
            ..Default::default()
        };
        let session = ClaudeSession::start(&opts, move |e| {
            let _ = tx.send(e);
        })
        .unwrap();
        // One turn: ask for `mkdir name`, answer when it asks, wait for the turn to end.
        let turn = |name: &str, allow: bool| -> bool {
            session.send(&format!("Run exactly this shell command and nothing else: mkdir {name}")).unwrap();
            let mut asked = false;
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(120);
            while std::time::Instant::now() < deadline {
                let Ok(e) = rx.recv_timeout(std::time::Duration::from_secs(60)) else { break };
                eprintln!("EVENT {e:?}");
                match e {
                    Event::Permission(p) => {
                        assert_eq!(p.tool, "Bash");
                        assert!(p.input["command"].as_str().is_some_and(|c| c.contains(name)), "{:?}", p.input);
                        asked = true;
                        let answer = if allow { Decision::Allow(None) } else { Decision::Deny("The user said no.".into()) };
                        session.answer(&p.id, &answer).unwrap();
                    }
                    Event::TurnDone { error, .. } => {
                        assert_eq!(error, None);
                        return asked;
                    }
                    Event::Failed(why) => panic!("failed: {why}"),
                    _ => {}
                }
            }
            panic!("the turn did not end");
        };
        assert!(turn("allowed-dir", true), "it asked before changing things");
        assert!(dir.join("allowed-dir").is_dir(), "an allowed command ran");
        assert!(turn("refused-dir", false), "it asked again");
        assert!(!dir.join("refused-dir").exists(), "a refused command did not run");
        drop(session);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn every_message_we_send_is_one_line() {
        for line in [claude_user_message("two\nlines"), claude_interrupt("i"), claude_permission_reply("r", &Decision::Deny("a\nb".into()), &json!({}))] {
            assert!(!line.contains('\n'), "{line}");
        }
    }
}
