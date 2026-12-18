//! Codex as a chat backend: run `codex app-server` and speak its JSON-RPC 2.0
//! (one JSON object per line over stdin and stdout), the way the VS Code
//! extension does. What it says becomes the same [`Event`]s Claude Code's
//! session gives (see `agent_host`); nothing here draws anything.
//!
//! The protocol is marked experimental, so everything here skips what it does
//! not understand. Checked against codex 0.178.0 (`codex app-server
//! generate-json-schema --out DIR` writes the exact schema).
//!
//! One thread owns all the state (the engine): the program's output lines and
//! the calls of the chat both reach it through a channel, so the calls return
//! at once, and the ones made before Codex is ready simply wait their turn.

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{self, BufRead as _, BufReader, Read as _, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

use crate::ai::image::Picture;
use crate::agent_host::{AgentSession, Conversation, Decision, Event, Limit, ModelInfo, PERMISSION_FULL_ACCESS, Past, Permission, Resume, Usage};

/// How many conversations the list holds.
const LIST_MAX: u32 = 40;
/// How many things of one conversation are shown (the latest ones).
const PAST_MAX: usize = 300;
/// A tool's output is cut to this many characters in the past.
const OUTPUT_MAX: usize = 4000;
/// How much of a command's streamed output is kept, in case its last word has none.
const STREAM_KEEP: usize = 256 * 1024;

/// Ask when needed (`on-request`), and write only inside the project.
pub const MODE_DEFAULT: &str = "default";
/// Ask when needed, and write nothing: every change is a question.
pub const MODE_READ_ONLY: &str = "read-only";

// ---------------------------------------------------------------------
// Modes

/// What a mode means to Codex: when it asks, and what its sandbox lets it do.
struct ModeWire {
    /// `approvalPolicy`.
    approval: &'static str,
    /// `sandbox`, when a thread starts.
    sandbox: &'static str,
    /// `sandboxPolicy.type`, when a turn starts.
    policy: &'static str,
}

fn mode_wire(mode: &str) -> Option<ModeWire> {
    match mode {
        MODE_DEFAULT => Some(ModeWire { approval: "on-request", sandbox: "workspace-write", policy: "workspaceWrite" }),
        MODE_READ_ONLY => Some(ModeWire { approval: "on-request", sandbox: "read-only", policy: "readOnly" }),
        PERMISSION_FULL_ACCESS => Some(ModeWire { approval: "never", sandbox: "danger-full-access", policy: "dangerFullAccess" }),
        _ => None,
    }
}

// ---------------------------------------------------------------------
// What a tool call looks like to the chat

/// The command a person would recognise: Codex runs `/bin/zsh -lc 'ls -la'`,
/// and the chat shows `ls -la`. Anything that is not such a wrapper stays as it is.
pub fn shell_command(command: &str) -> String {
    let command = command.trim();
    unwrap_shell(command).unwrap_or_else(|| command.to_string())
}

fn unwrap_shell(command: &str) -> Option<String> {
    let (program, rest) = raw_token(command);
    let program = program.trim_matches('"');
    let stem = program.rsplit(['/', '\\']).next()?.to_ascii_lowercase();
    let stem = stem.strip_suffix(".exe").unwrap_or(&stem);
    match stem {
        "sh" | "bash" | "zsh" | "dash" | "ksh" | "fish" => posix_script(rest),
        "powershell" | "pwsh" => windows_script(rest, &["-command", "-c"]),
        "cmd" => windows_script(rest, &["/c"]),
        _ => None,
    }
}

/// The script of `-c 'script'`, `-lc 'script'` or `-l -c 'script'`, when nothing follows it.
fn posix_script(mut rest: &str) -> Option<String> {
    loop {
        let (word, after) = shell_word(rest)?;
        let is_option = word.len() > 1 && word.starts_with('-') && word[1..].chars().all(|c| c.is_ascii_alphabetic());
        if !is_option {
            return None;
        }
        rest = after;
        if word.contains('c') {
            let (script, after) = shell_word(rest)?;
            return (after.trim().is_empty() && !script.trim().is_empty()).then_some(script);
        }
    }
}

/// The script of `powershell -NoProfile -Command "script"` or `cmd /c "script"`.
fn windows_script(mut rest: &str, flags: &[&str]) -> Option<String> {
    loop {
        let (token, after) = raw_token(rest);
        if token.is_empty() {
            return None;
        }
        if flags.contains(&token.to_ascii_lowercase().as_str()) {
            let script = after.trim();
            let script = script.strip_prefix('"').and_then(|s| s.strip_suffix('"')).unwrap_or(script);
            return (!script.trim().is_empty()).then(|| script.to_string());
        }
        if !token.starts_with(['-', '/']) {
            return None;
        }
        rest = after;
    }
}

/// The first word as it is written (a quoted word keeps its quotes), and what follows.
fn raw_token(s: &str) -> (&str, &str) {
    let s = s.trim_start();
    let end = match s.strip_prefix('"') {
        Some(quoted) => quoted.find('"').map_or(s.len(), |i| i + 2),
        None => s.find(char::is_whitespace).unwrap_or(s.len()),
    };
    (&s[..end], &s[end..])
}

/// The first word of a POSIX shell line, with its quotes and escapes resolved, and what follows.
fn shell_word(s: &str) -> Option<(String, &str)> {
    let s = s.trim_start();
    if s.is_empty() {
        return None;
    }
    let mut out = String::new();
    let mut chars = s.char_indices().peekable();
    while let Some(&(i, c)) = chars.peek() {
        match c {
            c if c.is_whitespace() => return Some((out, &s[i..])),
            '\'' => {
                chars.next();
                loop {
                    match chars.next()? {
                        (_, '\'') => break,
                        (_, c) => out.push(c),
                    }
                }
            }
            '"' => {
                chars.next();
                loop {
                    match chars.next()? {
                        (_, '"') => break,
                        (_, '\\') => match chars.next()? {
                            (_, c @ ('"' | '\\' | '$' | '`')) => out.push(c),
                            (_, c) => {
                                out.push('\\');
                                out.push(c);
                            }
                        },
                        (_, c) => out.push(c),
                    }
                }
            }
            '\\' => {
                chars.next();
                out.push(chars.next().map_or('\\', |(_, c)| c));
            }
            c => {
                chars.next();
                out.push(c);
            }
        }
    }
    Some((out, ""))
}

/// The file changes of a `fileChange` item as the chat shows them: for each,
/// its `path`, `kind` (`add`, `update` or `delete`), `diff` as unified diff
/// hunks, and the new `move_path` when it was renamed. Codex gives the whole
/// text of a file that was added or deleted; here it is a hunk like the rest.
fn file_changes(changes: &Value) -> Value {
    let list: Vec<Value> = changes
        .as_array()
        .into_iter()
        .flatten()
        .map(|c| {
            let kind = c["kind"].as_str().or(c["kind"]["type"].as_str()).unwrap_or("update");
            let text = c["diff"].as_str().unwrap_or("");
            let diff = match kind {
                "add" => as_hunk(text, '+'),
                "delete" => as_hunk(text, '-'),
                _ => text.to_string(),
            };
            let mut change = json!({ "path": c["path"], "kind": kind, "diff": diff });
            if let Some(to) = c["kind"]["move_path"].as_str() {
                change["move_path"] = json!(to);
            }
            change
        })
        .collect();
    json!({ "changes": list })
}

/// The whole text of a file as one hunk of added (`+`) or removed (`-`) lines;
/// text that already is a diff stays as it is.
fn as_hunk(text: &str, sign: char) -> String {
    if text.starts_with("@@ ") || text.starts_with("--- ") || text.starts_with("diff --git") {
        return text.to_string();
    }
    let lines: Vec<&str> = text.lines().collect();
    if lines.is_empty() {
        return String::new();
    }
    let n = lines.len();
    let mut out = if sign == '+' { format!("@@ -0,0 +1,{n} @@\n") } else { format!("@@ -1,{n} +0,0 @@\n") };
    for l in lines {
        out.push(sign);
        out.push_str(l);
        out.push('\n');
    }
    out
}

/// A thread item as a tool call: its name and input, or nothing for the items that
/// are not tools (what was said, thoughts, bookkeeping).
fn tool_call(item: &Value) -> Option<(String, Value)> {
    Some(match item["type"].as_str()? {
        "commandExecution" => ("Bash".into(), json!({ "command": shell_command(item["command"].as_str().unwrap_or("")) })),
        "fileChange" => ("Patch".into(), file_changes(&item["changes"])),
        "mcpToolCall" => {
            let (server, tool) = (str_of(item, "server"), str_of(item, "tool"));
            (if server.is_empty() { tool } else { format!("{server}.{tool}") }, item["arguments"].clone())
        }
        "dynamicToolCall" => (str_of(item, "tool"), item["arguments"].clone()),
        "webSearch" => ("WebSearch".into(), json!({ "query": web_query(item) })),
        "imageView" => ("ViewImage".into(), json!({ "path": item["path"] })),
        _ => return None,
    })
}

/// What a finished tool call gave back, and whether it went wrong. `streamed` is
/// the output that came in pieces, for a command that does not sum it up.
fn tool_result(item: &Value, streamed: Option<String>) -> (String, bool) {
    let status = item["status"].as_str().unwrap_or("");
    let bad = matches!(status, "failed" | "declined");
    match item["type"].as_str().unwrap_or("") {
        "commandExecution" => {
            let out = item["aggregatedOutput"].as_str().map(String::from).or(streamed).unwrap_or_default();
            let text = if out.is_empty() && status == "declined" { "Declined.".to_string() } else { out };
            (text, bad || item["exitCode"].as_i64().is_some_and(|c| c != 0))
        }
        "fileChange" => match status {
            "completed" => ("Applied.".into(), false),
            "declined" => ("Declined.".into(), true),
            "failed" => ("Failed.".into(), true),
            _ => (String::new(), false),
        },
        "mcpToolCall" => match item["error"]["message"].as_str() {
            Some(why) => (why.to_string(), true),
            None => (item["result"]["content"].as_array().into_iter().flatten().filter_map(|c| c["text"].as_str()).collect::<Vec<_>>().join("\n"), bad),
        },
        "dynamicToolCall" => {
            let text = item["contentItems"].as_array().into_iter().flatten().filter_map(|c| c["text"].as_str()).collect::<Vec<_>>().join("\n");
            (text, bad || item["success"] == false)
        }
        "webSearch" => (web_query(item), false),
        _ => (String::new(), false),
    }
}

/// What a web search looked for (or which page it opened).
fn web_query(item: &Value) -> String {
    let action = &item["action"];
    let queries = action["queries"].as_array().map(|q| q.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", ")).filter(|q| !q.is_empty());
    [item["query"].as_str().filter(|q| !q.is_empty()).map(String::from), action["query"].as_str().filter(|q| !q.is_empty()).map(String::from), queries, action["url"].as_str().map(String::from)]
        .into_iter()
        .flatten()
        .next()
        .unwrap_or_default()
}

fn str_of(v: &Value, key: &str) -> String {
    v.get(key).and_then(Value::as_str).unwrap_or("").to_string()
}

// ---------------------------------------------------------------------
// What Codex says

/// The models in a `model/list` answer, in its order, without the hidden ones.
pub fn parse_codex_models(result: &Value) -> Vec<ModelInfo> {
    result["data"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|m| m["hidden"] != true)
        .map(|m| {
            let value = m["model"].as_str().or(m["id"].as_str()).unwrap_or("");
            ModelInfo {
                value: value.into(),
                name: m["displayName"].as_str().filter(|n| !n.is_empty()).unwrap_or(value).into(),
                description: str_of(m, "description"),
                efforts: m["supportedReasoningEfforts"].as_array().into_iter().flatten().filter_map(|e| e["reasoningEffort"].as_str().map(String::from)).collect(),
            }
        })
        .filter(|m| !m.value.is_empty())
        .collect()
}

/// The limits of a rate-limit snapshot: its `primary` and `secondary` window,
/// named `five_hour` or `seven_day` by their length (else `{n}m`).
pub fn parse_codex_limits(snapshot: &Value) -> Vec<Limit> {
    ["primary", "secondary"]
        .into_iter()
        .filter_map(|key| {
            let w = &snapshot[key];
            let used = w["usedPercent"].as_f64()? / 100.0;
            let window = match w["windowDurationMins"].as_i64() {
                Some(300) => "five_hour".to_string(),
                Some(10080) => "seven_day".to_string(),
                Some(n) => format!("{n}m"),
                None => key.to_string(),
            };
            Some(Limit { window, used, resets_at: w["resetsAt"].as_i64(), status: (used >= 1.0).then(|| "rejected".to_string()) })
        })
        .collect()
}

/// The conversations in a `thread/list` answer, in its order (newest first
/// when asked for that). Those that never got a question are left out.
pub fn parse_codex_threads(result: &Value) -> Vec<Conversation> {
    result["data"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|t| {
            let id = t["id"].as_str()?.to_string();
            let named = t["name"].as_str().map(str::trim).filter(|n| !n.is_empty());
            let title = match named {
                Some(n) => n.to_string(),
                None => {
                    let line = t["preview"].as_str().unwrap_or("").lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
                    let mut title: String = line.chars().take(80).collect();
                    if line.chars().count() > 80 {
                        title.push('…');
                    }
                    title
                }
            };
            (!title.is_empty()).then(|| Conversation { id, title, updated: t["updatedAt"].as_i64() })
        })
        .collect()
}

/// What was said in a thread, from its `turns`, oldest first: the questions,
/// the answers, where it thought, and the commands and changes with what they
/// gave. Only the latest [`PAST_MAX`] things are kept.
pub fn codex_history(turns: &Value) -> Vec<Past> {
    let mut out: Vec<Past> = Vec::new();
    for item in turns.as_array().into_iter().flatten().flat_map(|t| t["items"].as_array().into_iter().flatten()) {
        match item["type"].as_str().unwrap_or("") {
            "userMessage" => {
                let text = item["content"].as_array().into_iter().flatten().filter(|p| p["type"] == "text").filter_map(|p| p["text"].as_str()).collect::<Vec<_>>().join("\n");
                if let Some(q) = question(&text) {
                    out.push(Past::User(q));
                }
            }
            "agentMessage" => {
                let text = item["text"].as_str().unwrap_or("");
                if !text.trim().is_empty() {
                    out.push(Past::Assistant(text.to_string()));
                }
            }
            "reasoning" => {
                if !matches!(out.last(), Some(Past::Thought)) {
                    out.push(Past::Thought);
                }
            }
            _ => {
                let Some((name, input)) = tool_call(item) else { continue };
                let running = item["status"] == "inProgress";
                let (text, error) = tool_result(item, None);
                out.push(Past::Tool { id: str_of(item, "id"), name, input, output: (!running).then(|| cut(&text)), error });
            }
        }
    }
    if out.len() > PAST_MAX {
        out.drain(..out.len() - PAST_MAX);
    }
    out
}

/// A user's message as a question, or nothing for what Codex adds on its own.
fn question(text: &str) -> Option<String> {
    let t = text.trim();
    if t.is_empty() || t.starts_with("<environment_context>") || t.starts_with("<user_instructions>") || t.starts_with("# AGENTS.md instructions") {
        return None;
    }
    Some(t.to_string())
}

fn cut(text: &str) -> String {
    if text.chars().count() <= OUTPUT_MAX {
        return text.to_string();
    }
    let mut s: String = text.chars().take(OUTPUT_MAX).collect();
    s.push('…');
    s
}

/// Why a turn failed, from its `error`.
fn error_text(error: &Value) -> Option<String> {
    let message = error["message"].as_str().filter(|m| !m.trim().is_empty())?;
    match error["additionalDetails"].as_str().filter(|d| !d.trim().is_empty() && *d != message) {
        Some(details) => Some(format!("{message}\n{details}")),
        None => Some(message.to_string()),
    }
}

/// A JSON-RPC request id as the string the chat echoes back.
fn id_key(id: &Value) -> String {
    id.as_str().map(String::from).unwrap_or_else(|| id.to_string())
}

// ---------------------------------------------------------------------
// The process

/// How to start Codex.
#[derive(Clone, Debug, Default)]
pub struct CodexOptions {
    /// The `codex` program.
    pub program: PathBuf,
    /// The project folder.
    pub cwd: PathBuf,
    pub resume: Resume,
    pub model: Option<String>,
    /// How hard it thinks (`low`, `medium` … as the model lists them).
    pub effort: Option<String>,
    /// [`MODE_DEFAULT`], [`MODE_READ_ONLY`] or [`PERMISSION_FULL_ACCESS`].
    pub mode: Option<String>,
    /// Extra environment: a model service's address and key, for one.
    pub env: Vec<(String, String)>,
    /// Extra command-line arguments, after `app-server`.
    pub extra_args: Vec<String>,
}

/// The command line for a session.
pub fn codex_args(o: &CodexOptions) -> Vec<String> {
    let mut args = vec!["app-server".to_string()];
    args.extend(o.extra_args.iter().cloned());
    args
}

/// What a turn is started with: each picture file, then the text.
fn user_input(text: &str, files: &[PathBuf]) -> Value {
    let mut input: Vec<Value> = files.iter().map(|f| json!({ "type": "localImage", "path": f })).collect();
    input.push(json!({ "type": "text", "text": text, "text_elements": [] }));
    Value::Array(input)
}

/// Write pictures into the temporary folder, one file each, and give their paths.
fn write_pictures(pictures: &[Picture]) -> io::Result<Vec<PathBuf>> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!("mojipad-pictures-{}", std::process::id()));
    std::fs::create_dir_all(&dir)?;
    pictures
        .iter()
        .map(|p| {
            let file = dir.join(format!("{}.{}", NEXT.fetch_add(1, Ordering::Relaxed), if p.mime == "image/png" { "png" } else { "jpg" }));
            std::fs::write(&file, &p.bytes)?;
            Ok(file)
        })
        .collect()
}

/// A call the chat made.
enum Cmd {
    Send(String),
    /// A message with pictures, already written to files.
    SendPictures(String, Vec<PathBuf>),
    Answer(String, Decision),
    Interrupt,
    Models,
    Usage,
    Conversations,
    Model(Option<String>),
    Effort(Option<String>),
    Mode(String),
}

/// What the engine's thread is told.
enum Input {
    /// A line of the program's output.
    Line(String),
    Cmd(Cmd),
    /// The output ended.
    Eof,
}

/// What one of our requests was for, to read its answer.
enum Call {
    Initialize,
    /// The models so far (the list comes in pages).
    Models(Vec<ModelInfo>),
    Limits,
    Conversations,
    /// Finding the conversation to continue.
    Latest,
    ThreadStart,
    ThreadResume,
    TurnStart,
    Interrupt,
}

/// A running Codex. Its events go to the callback given to
/// [`CodexSession::start`], on a thread of their own. Dropping it stops the
/// program.
pub struct CodexSession {
    tx: Sender<Input>,
    /// Taken by the engine once the output ends; until then it can be killed.
    child: Arc<Mutex<Option<Child>>>,
}

impl CodexSession {
    /// Start `codex app-server` and shake hands in the background: this does
    /// not wait for Codex, and what is asked before it is ready is done as
    /// soon as it is.
    pub fn start(opts: &CodexOptions, on_event: impl Fn(Event) + Send + 'static) -> io::Result<CodexSession> {
        let mut cmd = Command::new(&opts.program);
        cmd.args(codex_args(opts)).current_dir(&opts.cwd).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        for (k, v) in &opts.env {
            cmd.env(k, v);
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt as _;
            cmd.creation_flags(0x0800_0000);
        }
        let mut child = crate::agent_host::spawn_child(&mut cmd)?;
        let (stdin, stdout, mut stderr) = match (child.stdin.take(), child.stdout.take(), child.stderr.take()) {
            (Some(i), Some(o), Some(e)) => (i, o, e),
            _ => return Err(io::Error::other("the program's pipes are missing")),
        };
        let child = Arc::new(Mutex::new(Some(child)));
        // What it says on stderr, to explain a failed start.
        let tail: Arc<Mutex<String>> = Arc::default();
        let t = tail.clone();
        std::thread::Builder::new().name("codex-stderr".into()).spawn(move || {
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
        let (tx, rx) = mpsc::channel();
        let lines = tx.clone();
        std::thread::Builder::new().name("codex-lines".into()).spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if lines.send(Input::Line(line)).is_err() {
                    return;
                }
            }
            let _ = lines.send(Input::Eof);
        })?;
        let engine = Engine::new(stdin, on_event, child.clone(), opts);
        std::thread::Builder::new().name("codex-events".into()).spawn(move || engine.run(rx, tail))?;
        Ok(CodexSession { tx, child })
    }

    fn call(&self, cmd: Cmd) -> io::Result<()> {
        self.tx.send(Input::Cmd(cmd)).map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "Codex is not running"))
    }

    /// Say something; when a turn is running, it waits for it and gets one of its own.
    pub fn send(&self, text: &str) -> io::Result<()> {
        self.call(Cmd::Send(text.to_string()))
    }

    /// Say something with pictures: they are written to files first, which is how Codex takes them.
    pub fn send_with_pictures(&self, text: &str, pictures: &[Picture]) -> io::Result<()> {
        let files = write_pictures(pictures)?;
        self.call(Cmd::SendPictures(text.to_string(), files))
    }

    /// Answer a [`Permission`] it asked.
    pub fn answer(&self, id: &str, decision: &Decision) -> io::Result<()> {
        self.call(Cmd::Answer(id.to_string(), decision.clone()))
    }

    /// Stop the turn that is running (and drop what waits behind it).
    pub fn interrupt(&self) -> io::Result<()> {
        self.call(Cmd::Interrupt)
    }

    /// Ask for the models it can run: answered as [`Event::Models`].
    pub fn request_models(&self) -> io::Result<()> {
        self.call(Cmd::Models)
    }

    /// Ask for the plan and limits: answered as [`Event::Usage`].
    pub fn request_usage(&self) -> io::Result<()> {
        self.call(Cmd::Usage)
    }

    /// Ask for this project's earlier conversations: answered as [`Event::Conversations`].
    pub fn request_conversations(&self) -> io::Result<()> {
        self.call(Cmd::Conversations)
    }

    /// Use this model from the next turn on (`None`: Codex's default).
    pub fn set_model(&self, model: Option<&str>) -> io::Result<()> {
        self.call(Cmd::Model(model.map(String::from)))
    }

    /// Use this effort level from the next turn on (`None`: the model's default).
    pub fn set_effort(&self, effort: Option<&str>) -> io::Result<()> {
        self.call(Cmd::Effort(effort.map(String::from)))
    }

    /// [`MODE_DEFAULT`], [`MODE_READ_ONLY`] or [`PERMISSION_FULL_ACCESS`], from the next turn on.
    pub fn set_mode(&self, mode: &str) -> io::Result<()> {
        if mode_wire(mode).is_none() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, format!("Codex has no mode {mode:?}")));
        }
        self.call(Cmd::Mode(mode.to_string()))
    }
}

impl AgentSession for CodexSession {
    fn send(&self, text: &str) -> io::Result<()> {
        CodexSession::send(self, text)
    }
    fn send_with_pictures(&self, text: &str, pictures: &[Picture]) -> io::Result<()> {
        CodexSession::send_with_pictures(self, text, pictures)
    }
    fn reads_pictures(&self) -> bool {
        true
    }
    fn answer(&self, id: &str, decision: &Decision) -> io::Result<()> {
        CodexSession::answer(self, id, decision)
    }
    fn interrupt(&self) -> io::Result<()> {
        CodexSession::interrupt(self)
    }
    fn request_models(&self) -> io::Result<()> {
        CodexSession::request_models(self)
    }
    fn request_usage(&self) -> io::Result<()> {
        CodexSession::request_usage(self)
    }
    fn set_model(&self, model: Option<&str>) -> io::Result<()> {
        CodexSession::set_model(self, model)
    }
    fn set_effort(&self, effort: Option<&str>) -> io::Result<()> {
        CodexSession::set_effort(self, effort)
    }
    fn set_mode(&self, mode: &str) -> io::Result<()> {
        CodexSession::set_mode(self, mode)
    }
    fn request_conversations(&self) -> io::Result<()> {
        CodexSession::request_conversations(self)
    }
}

impl Drop for CodexSession {
    fn drop(&mut self) {
        if let Some(c) = self.child.lock().ok().and_then(|mut c| c.take()) {
            let mut c = c;
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

// ---------------------------------------------------------------------
// The engine

/// Everything a session knows, on the one thread that changes it.
struct Engine<W, F> {
    /// Where the requests go: the program's stdin.
    out: W,
    emit: F,
    child: Arc<Mutex<Option<Child>>>,
    cwd: String,
    resume: Resume,
    model: Option<String>,
    effort: Option<String>,
    mode: String,
    next_id: i64,
    /// Our requests that wait for an answer, by id.
    calls: HashMap<i64, Call>,
    /// `initialized` was sent: requests that need no thread can go.
    initialized: bool,
    /// The thread, once it is up.
    thread: Option<String>,
    ready: bool,
    /// A fatal error was reported.
    failed: bool,
    /// Calls that need more than there is yet.
    waiting: Vec<Cmd>,
    /// Messages that wait for the turn before them.
    /// Messages waiting for the turn that runs: the text and the picture files that go with it.
    queue: VecDeque<(String, Vec<PathBuf>)>,
    /// A turn was asked for, or runs.
    busy: bool,
    /// The running turn's id, once known.
    turn: Option<String>,
    /// Stop was asked before the turn's id was known.
    stop_asked: bool,
    /// Approvals waiting for the user: the id the chat knows, and the request's own.
    asks: HashMap<String, Value>,
    /// The input of each tool item of this turn, for the approvals that name only the item.
    tools: HashMap<String, Value>,
    /// Tool items already shown as started.
    shown: HashSet<String>,
    /// Items whose text came in pieces.
    streamed: HashSet<String>,
    /// Commands' output as it came in pieces.
    output: HashMap<String, String>,
    /// The next text starts a new paragraph (a reply followed a reply).
    needs_break: bool,
    /// The last error Codex reported in this turn.
    last_error: Option<String>,
    /// The limits the chat was last told.
    limits: Vec<Limit>,
}

impl<W: Write, F: Fn(Event)> Engine<W, F> {
    fn new(out: W, emit: F, child: Arc<Mutex<Option<Child>>>, opts: &CodexOptions) -> Self {
        let mode = opts.mode.clone().filter(|m| mode_wire(m).is_some()).unwrap_or_else(|| MODE_DEFAULT.to_string());
        Engine {
            out,
            emit,
            child,
            cwd: opts.cwd.to_string_lossy().into_owned(),
            resume: opts.resume.clone(),
            model: opts.model.clone(),
            effort: opts.effort.clone(),
            mode,
            next_id: 0,
            calls: HashMap::new(),
            initialized: false,
            thread: None,
            ready: false,
            failed: false,
            waiting: Vec::new(),
            queue: VecDeque::new(),
            busy: false,
            turn: None,
            stop_asked: false,
            asks: HashMap::new(),
            tools: HashMap::new(),
            shown: HashSet::new(),
            streamed: HashSet::new(),
            output: HashMap::new(),
            needs_break: false,
            last_error: None,
            limits: Vec::new(),
        }
    }

    /// Until the program's output ends.
    fn run(mut self, rx: Receiver<Input>, tail: Arc<Mutex<String>>) {
        self.begin();
        while let Ok(input) = rx.recv() {
            match input {
                Input::Line(line) => self.line(&line),
                Input::Cmd(cmd) => self.command(cmd),
                Input::Eof => break,
            }
        }
        // The output ended: the program is going away (or was killed).
        let status = self.child.lock().ok().and_then(|mut c| c.take()).and_then(|mut c| c.wait().ok());
        let died = status.is_some_and(|s| !s.success() || !self.ready);
        if died && !self.failed {
            let said = tail.lock().map(|t| t.trim().to_string()).unwrap_or_default();
            (self.emit)(Event::Failed(if said.is_empty() { "Codex stopped unexpectedly.".into() } else { said }));
        }
        (self.emit)(Event::Exited);
    }

    // -- what we send

    fn write(&mut self, message: &Value) {
        // A program that is gone shows as the end of its output: nothing to do here.
        let _ = writeln!(self.out, "{message}").and_then(|()| self.out.flush());
    }

    fn call(&mut self, method: &str, params: Value, kind: Call) {
        self.next_id += 1;
        let id = self.next_id;
        self.calls.insert(id, kind);
        self.write(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }));
    }

    fn reply(&mut self, id: &Value, result: Value) {
        self.write(&json!({ "jsonrpc": "2.0", "id": id, "result": result }));
    }

    fn reject(&mut self, id: &Value, message: &str) {
        self.write(&json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": message } }));
    }

    /// The handshake, then the conversation.
    fn begin(&mut self) {
        let params = json!({ "clientInfo": { "name": "mojipad", "version": env!("CARGO_PKG_VERSION") }, "capabilities": { "experimentalApi": true } });
        self.call("initialize", params, Call::Initialize);
    }

    fn initialized(&mut self) {
        self.write(&json!({ "jsonrpc": "2.0", "method": "initialized" }));
        self.initialized = true;
        match self.resume.clone() {
            Resume::Fresh => self.start_thread(),
            Resume::Session(id) => self.resume_thread(&id),
            Resume::Continue => self.call("thread/list", json!({ "cwd": self.cwd, "limit": 1, "sortKey": "updated_at", "sortDirection": "desc" }), Call::Latest),
        }
        self.drain();
    }

    fn mode_wire(&self) -> ModeWire {
        mode_wire(&self.mode).unwrap_or(ModeWire { approval: "on-request", sandbox: "workspace-write", policy: "workspaceWrite" })
    }

    fn start_thread(&mut self) {
        let m = self.mode_wire();
        let mut params = json!({ "cwd": self.cwd, "approvalPolicy": m.approval, "sandbox": m.sandbox });
        if let Some(model) = &self.model {
            params["model"] = json!(model);
        }
        self.call("thread/start", params, Call::ThreadStart);
    }

    fn resume_thread(&mut self, id: &str) {
        let m = self.mode_wire();
        let mut params = json!({ "threadId": id, "cwd": self.cwd, "approvalPolicy": m.approval, "sandbox": m.sandbox });
        if let Some(model) = &self.model {
            params["model"] = json!(model);
        }
        self.call("thread/resume", params, Call::ThreadResume);
    }

    /// The thread is there: show what was said in it, and go.
    fn up(&mut self, result: &Value, resumed: bool) {
        let Some(id) = result["thread"]["id"].as_str() else { return self.fail("Codex did not say which conversation it opened.".into()) };
        self.thread = Some(id.to_string());
        if resumed {
            let past = codex_history(&result["thread"]["turns"]);
            if !past.is_empty() {
                (self.emit)(Event::Past(past));
            }
        }
        (self.emit)(Event::Ready { session: id.to_string(), model: str_of(result, "model"), commands: Vec::new() });
        self.ready = true;
        self.drain();
        self.pump();
    }

    /// Report a fatal error and stop the program.
    fn fail(&mut self, why: String) {
        if self.failed {
            return;
        }
        self.failed = true;
        (self.emit)(Event::Failed(why));
        if let Ok(mut child) = self.child.lock()
            && let Some(c) = child.as_mut()
        {
            let _ = c.kill();
        }
    }

    // -- what the chat asks

    fn command(&mut self, cmd: Cmd) {
        match cmd {
            Cmd::Model(m) => self.model = m,
            Cmd::Effort(e) => self.effort = e,
            Cmd::Mode(m) => self.mode = m,
            Cmd::Answer(id, decision) => self.answer(&id, &decision),
            Cmd::Interrupt => self.stop(),
            Cmd::Models | Cmd::Usage | Cmd::Conversations if !self.initialized => self.waiting.push(cmd),
            Cmd::Models => self.call("model/list", json!({}), Call::Models(Vec::new())),
            Cmd::Usage => self.call("account/rateLimits/read", json!({}), Call::Limits),
            Cmd::Conversations => self.call("thread/list", json!({ "cwd": self.cwd, "limit": LIST_MAX, "sortKey": "updated_at", "sortDirection": "desc" }), Call::Conversations),
            Cmd::Send(text) => {
                self.queue.push_back((text, Vec::new()));
                self.pump();
            }
            Cmd::SendPictures(text, files) => {
                self.queue.push_back((text, files));
                self.pump();
            }
        }
    }

    /// Do again what had to wait.
    fn drain(&mut self) {
        for cmd in std::mem::take(&mut self.waiting) {
            self.command(cmd);
        }
    }

    /// Start the next message, when nothing runs and Codex is ready.
    fn pump(&mut self) {
        if !self.ready || self.busy {
            return;
        }
        let (Some((text, files)), Some(thread)) = (self.queue.pop_front(), self.thread.clone()) else { return };
        self.busy = true;
        self.turn = None;
        self.stop_asked = false;
        self.last_error = None;
        self.needs_break = false;
        let m = self.mode_wire();
        let mut params = json!({
            "threadId": thread,
            "input": user_input(&text, &files),
            "approvalPolicy": m.approval,
            "sandboxPolicy": { "type": m.policy },
        });
        if let Some(model) = &self.model {
            params["model"] = json!(model);
        }
        if let Some(effort) = &self.effort {
            params["effort"] = json!(effort);
        }
        self.call("turn/start", params, Call::TurnStart);
    }

    fn answer(&mut self, id: &str, decision: &Decision) {
        let Some(raw) = self.asks.remove(id) else { return };
        let decision = match decision {
            Decision::Allow(_) => "accept",
            Decision::Deny(_) => "decline",
        };
        self.reply(&raw, json!({ "decision": decision }));
    }

    /// Stop the turn, and what was waiting to follow it.
    fn stop(&mut self) {
        self.queue.clear();
        self.waiting.retain(|c| !matches!(c, Cmd::Send(_) | Cmd::SendPictures(..)));
        if !self.busy {
            return;
        }
        // A turn waiting for the user can't end until it is answered.
        let mut asks: Vec<(String, Value)> = std::mem::take(&mut self.asks).into_iter().collect();
        asks.sort_by(|a, b| a.0.cmp(&b.0));
        for (id, raw) in asks {
            self.reply(&raw, json!({ "decision": "cancel" }));
            (self.emit)(Event::PermissionCancelled(id));
        }
        self.interrupt_turn();
    }

    fn interrupt_turn(&mut self) {
        match (self.turn.clone(), self.thread.clone()) {
            (Some(turn), Some(thread)) => self.call("turn/interrupt", json!({ "threadId": thread, "turnId": turn }), Call::Interrupt),
            _ => self.stop_asked = true,
        }
    }

    // -- what Codex says

    fn line(&mut self, line: &str) {
        let Ok(v) = serde_json::from_str::<Value>(line) else { return };
        match (v["method"].as_str(), v.get("id").filter(|id| !id.is_null())) {
            (Some(method), Some(id)) => self.request(method, id.clone(), &v["params"]),
            (Some(method), None) => self.notification(method, &v["params"]),
            (None, Some(id)) => {
                if let Some(kind) = id.as_i64().and_then(|n| self.calls.remove(&n)) {
                    self.response(kind, &v);
                }
            }
            (None, None) => {}
        }
    }

    fn response(&mut self, kind: Call, v: &Value) {
        let failure = v.get("error").map(|e| e["message"].as_str().unwrap_or("The request failed.").to_string());
        let result = &v["result"];
        match kind {
            Call::Initialize => match failure {
                Some(why) => self.fail(format!("Codex did not start: {why}")),
                None => self.initialized(),
            },
            Call::Latest => match result["data"][0]["id"].as_str().map(String::from) {
                Some(id) => self.resume_thread(&id),
                None => self.start_thread(),
            },
            Call::ThreadStart => match failure {
                Some(why) => self.fail(why),
                None => self.up(result, false),
            },
            Call::ThreadResume => match failure {
                Some(why) => self.fail(format!("Codex could not continue that conversation: {why}")),
                None => self.up(result, true),
            },
            Call::Models(mut models) => {
                models.extend(parse_codex_models(result));
                match result["nextCursor"].as_str() {
                    Some(cursor) if failure.is_none() && models.len() < 500 => self.call("model/list", json!({ "cursor": cursor }), Call::Models(models)),
                    _ if failure.is_some() && models.is_empty() => {}
                    _ => (self.emit)(Event::Models(models)),
                }
            }
            Call::Limits => {
                if failure.is_none() {
                    let snapshot = &result["rateLimits"];
                    self.limits = parse_codex_limits(snapshot);
                    (self.emit)(Event::Usage(Usage { plan: snapshot["planType"].as_str().map(String::from), limits: self.limits.clone(), session_cost_usd: None }));
                }
            }
            Call::Conversations => {
                if failure.is_none() {
                    (self.emit)(Event::Conversations(parse_codex_threads(result)));
                }
            }
            Call::TurnStart => match failure {
                Some(why) if self.busy && self.turn.is_none() => self.finish(Some(why)),
                Some(_) => {}
                None => {
                    if self.busy && self.turn.is_none() {
                        self.turn = result["turn"]["id"].as_str().map(String::from);
                        if self.stop_asked && self.turn.is_some() {
                            self.stop_asked = false;
                            self.interrupt_turn();
                        }
                    }
                }
            },
            Call::Interrupt => {}
        }
    }

    /// Codex asks us something. Approvals go to the user; the rest is
    /// declined at once, so that the turn does not wait for an answer nobody gives.
    fn request(&mut self, method: &str, id: Value, params: &Value) {
        let item = str_of(params, "itemId");
        match method {
            "item/commandExecution/requestApproval" => {
                let command = params["command"].as_str().map(shell_command).or_else(|| self.tools.get(&item).and_then(|t| t["command"].as_str().map(String::from))).unwrap_or_default();
                let reason = params["reason"].as_str().filter(|r| !r.trim().is_empty()).map(String::from).or_else(|| params["networkApprovalContext"].is_object().then(|| "It needs network access.".to_string()));
                self.ask(id, "Bash", json!({ "command": command }), reason);
            }
            "item/fileChange/requestApproval" => {
                let input = self.tools.get(&item).cloned().unwrap_or_else(|| json!({ "changes": [] }));
                let reason = params["reason"]
                    .as_str()
                    .filter(|r| !r.trim().is_empty())
                    .map(String::from)
                    .or_else(|| params["grantRoot"].as_str().map(|root| format!("It wants to write in {root} from now on.")));
                self.ask(id, "Patch", input, reason);
            }
            "item/permissions/requestApproval" => self.reply(&id, json!({ "permissions": {}, "scope": "turn" })),
            "item/tool/requestUserInput" => self.reply(&id, json!({ "answers": {} })),
            "mcpServer/elicitation/request" => self.reply(&id, json!({ "action": "decline" })),
            _ => self.reject(&id, "Mojipad does not answer this request."),
        }
    }

    fn ask(&mut self, id: Value, tool: &str, input: Value, reason: Option<String>) {
        let key = id_key(&id);
        self.asks.insert(key.clone(), id);
        (self.emit)(Event::Permission(Permission { id: key, tool: tool.into(), input, reason }));
    }

    fn notification(&mut self, method: &str, params: &Value) {
        // What happens in another thread (a sub-agent's) is not ours to show.
        if let (Some(theirs), Some(ours)) = (params["threadId"].as_str(), self.thread.as_deref())
            && theirs != ours
        {
            return;
        }
        match method {
            "turn/started" => {
                if self.busy && self.turn.is_none() {
                    self.turn = params["turn"]["id"].as_str().map(String::from);
                    if self.stop_asked && self.turn.is_some() {
                        self.stop_asked = false;
                        self.interrupt_turn();
                    }
                }
            }
            "turn/completed" => self.completed(&params["turn"]),
            "item/started" => self.item(&params["item"], false),
            "item/completed" => self.item(&params["item"], true),
            "item/agentMessage/delta" => {
                self.streamed.insert(str_of(params, "itemId"));
                self.say(params["delta"].as_str().unwrap_or(""));
            }
            "item/reasoning/summaryTextDelta" => {
                self.streamed.insert(str_of(params, "itemId"));
                self.think(params["delta"].as_str().unwrap_or(""));
            }
            "item/reasoning/summaryPartAdded" => {
                if params["summaryIndex"].as_i64().is_some_and(|i| i > 0) {
                    self.think("\n\n");
                }
            }
            "item/commandExecution/outputDelta" => {
                let piece = params["delta"].as_str().unwrap_or("");
                let kept = self.output.entry(str_of(params, "itemId")).or_default();
                if kept.len() < STREAM_KEEP {
                    kept.push_str(piece);
                }
            }
            "error" => {
                if params["willRetry"] != true {
                    self.last_error = error_text(&params["error"]);
                }
            }
            // Codex took the question back (the turn was stopped, or it answered itself).
            "serverRequest/resolved" => {
                if let Some(id) = params.get("requestId")
                    && self.asks.remove(&id_key(id)).is_some()
                {
                    (self.emit)(Event::PermissionCancelled(id_key(id)));
                }
            }
            // Codex says so after every request, changed or not: the chat hears what changed.
            "account/rateLimits/updated" => {
                let limits = parse_codex_limits(&params["rateLimits"]);
                if !limits.is_empty() && limits != self.limits {
                    self.limits = limits.clone();
                    (self.emit)(Event::Limits(limits));
                }
            }
            _ => {}
        }
    }

    fn say(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        let text = if std::mem::take(&mut self.needs_break) { format!("\n\n{text}") } else { text.to_string() };
        (self.emit)(Event::Text(text));
    }

    fn think(&mut self, text: &str) {
        self.needs_break = false;
        (self.emit)(Event::Thinking(text.to_string()));
    }

    /// An item started or finished.
    fn item(&mut self, item: &Value, done: bool) {
        let id = str_of(item, "id");
        match item["type"].as_str().unwrap_or("") {
            "agentMessage" if done => {
                let text = item["text"].as_str().unwrap_or("");
                if !self.streamed.remove(&id) {
                    self.say(text);
                }
                self.needs_break = !text.trim().is_empty();
            }
            // The reasoning itself is mostly not shown: the chat marks that it thought.
            "reasoning" => {
                if !done {
                    self.think("");
                } else if !self.streamed.remove(&id) {
                    let summary = item["summary"].as_array().into_iter().flatten().filter_map(Value::as_str).collect::<Vec<_>>().join("\n\n");
                    if !summary.is_empty() {
                        self.think(&summary);
                    }
                }
            }
            "plan" if done => self.say(item["text"].as_str().unwrap_or("")),
            _ => {
                let Some((name, input)) = tool_call(item) else { return };
                if self.shown.insert(id.clone()) {
                    self.needs_break = false;
                    self.tools.insert(id.clone(), input.clone());
                    (self.emit)(Event::ToolStart { id: id.clone(), name, input });
                }
                if done {
                    let (text, error) = tool_result(item, self.output.remove(&id));
                    (self.emit)(Event::ToolResult { id, text, error });
                }
            }
        }
    }

    fn completed(&mut self, turn: &Value) {
        let error = match turn["status"].as_str().unwrap_or("completed") {
            "completed" => None,
            // Like Claude Code's: a stopped turn ends with an error result, which the chat knows as "Stopped".
            "interrupted" => Some("Interrupted.".to_string()),
            _ => Some(error_text(&turn["error"]).or_else(|| self.last_error.take()).unwrap_or_else(|| "The turn failed.".into())),
        };
        self.finish(error);
    }

    /// The turn is over: say so, and start what waited for it.
    fn finish(&mut self, error: Option<String>) {
        self.busy = false;
        self.turn = None;
        self.stop_asked = false;
        self.last_error = None;
        let mut open: Vec<String> = std::mem::take(&mut self.asks).into_keys().collect();
        open.sort();
        for id in open {
            (self.emit)(Event::PermissionCancelled(id));
        }
        self.tools.clear();
        self.shown.clear();
        self.streamed.clear();
        self.output.clear();
        (self.emit)(Event::TurnDone { error, cost_usd: None, session: self.thread.clone() });
        self.pump();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    type Seen = Rc<RefCell<Vec<Event>>>;

    fn options() -> CodexOptions {
        CodexOptions { program: "codex".into(), cwd: "/work/app".into(), ..Default::default() }
    }

    /// An engine that writes into memory, and what it said to the chat.
    fn rig(opts: &CodexOptions) -> (Engine<Vec<u8>, impl Fn(Event) + use<>>, Seen) {
        let seen: Seen = Rc::default();
        let sink = seen.clone();
        (Engine::new(Vec::new(), move |e| sink.borrow_mut().push(e), Arc::default(), opts), seen)
    }

    /// What the chat heard since the last call.
    fn heard(seen: &Seen) -> Vec<Event> {
        seen.borrow_mut().drain(..).collect()
    }

    /// Every message the engine wrote, in order.
    fn written<F: Fn(Event)>(e: &Engine<Vec<u8>, F>) -> Vec<Value> {
        String::from_utf8_lossy(&e.out).lines().map(|l| serde_json::from_str(l).expect("every line is JSON")).collect()
    }

    /// The requests of one kind it wrote.
    fn requests<F: Fn(Event)>(e: &Engine<Vec<u8>, F>, method: &str) -> Vec<Value> {
        written(e).into_iter().filter(|m| m["method"] == method).collect()
    }

    /// The answers it wrote to the requests Codex made of it.
    fn replies<F: Fn(Event)>(e: &Engine<Vec<u8>, F>) -> Vec<Value> {
        written(e).into_iter().filter(|m| m.get("method").is_none()).collect()
    }

    /// Codex answers the latest request of this kind that has no answer yet.
    fn respond<F: Fn(Event)>(e: &mut Engine<Vec<u8>, F>, method: &str, mut body: Value) {
        let id = requests(e, method).iter().rev().filter_map(|m| m["id"].as_i64()).find(|id| e.calls.contains_key(id)).unwrap_or_else(|| panic!("no open {method}"));
        body["id"] = json!(id);
        e.line(&body.to_string());
    }

    fn ok<F: Fn(Event)>(e: &mut Engine<Vec<u8>, F>, method: &str, result: Value) {
        respond(e, method, json!({ "result": result }));
    }

    fn refuse<F: Fn(Event)>(e: &mut Engine<Vec<u8>, F>, method: &str, message: &str) {
        respond(e, method, json!({ "error": { "code": -32603, "message": message } }));
    }

    fn note(method: &str, params: Value) -> String {
        json!({ "method": method, "params": params }).to_string()
    }

    fn item_note(method: &str, item: Value) -> String {
        note(method, json!({ "threadId": "th-1", "turnId": "turn-1", "item": item }))
    }

    fn delta(method: &str, item: &str, text: &str) -> String {
        note(method, json!({ "threadId": "th-1", "turnId": "turn-1", "itemId": item, "delta": text }))
    }

    fn turn_completed(status: &str, error: Value) -> String {
        note("turn/completed", json!({ "threadId": "th-1", "turn": { "id": "turn-1", "items": [], "status": status, "error": error } }))
    }

    fn server_request(id: Value, method: &str, params: Value) -> String {
        json!({ "method": method, "id": id, "params": params }).to_string()
    }

    const INIT: &str = r#"{"userAgent":"mojipad/0.0.0 (Linux; x86_64)","codexHome":"/home/u/.codex","platformFamily":"unix","platformOs":"linux"}"#;

    fn thread_up(id: &str, turns: Value) -> Value {
        json!({ "thread": { "id": id, "cwd": "/work/app", "status": { "type": "idle" }, "turns": turns }, "model": "gpt-test", "reasoningEffort": null, "approvalPolicy": "on-request" })
    }

    /// The handshake and a fresh thread, `th-1`.
    fn up<F: Fn(Event)>(e: &mut Engine<Vec<u8>, F>) {
        e.begin();
        ok(e, "initialize", serde_json::from_str(INIT).unwrap());
        ok(e, "thread/start", thread_up("th-1", json!([])));
    }

    /// Say something and let Codex start the turn.
    fn turn<F: Fn(Event)>(e: &mut Engine<Vec<u8>, F>, text: &str) {
        e.command(Cmd::Send(text.into()));
        ok(e, "turn/start", json!({ "turn": { "id": "turn-1", "items": [], "status": "inProgress", "error": null } }));
    }

    // ------------------------------------------------------------------
    // The handshake

    #[test]
    fn the_handshake_comes_first_and_the_thread_after_it() {
        let (mut e, seen) = rig(&options());
        // Asked before anything is ready: it waits.
        e.command(Cmd::Models);
        e.command(Cmd::Usage);
        e.command(Cmd::Send("hello".into()));
        e.begin();
        let sent = written(&e);
        assert_eq!(sent.len(), 1, "only the handshake yet: {sent:?}");
        assert_eq!(sent[0]["method"], "initialize");
        assert_eq!(sent[0]["jsonrpc"], "2.0");
        assert_eq!(sent[0]["params"]["clientInfo"]["name"], "mojipad");
        assert_eq!(sent[0]["params"]["capabilities"], json!({ "experimentalApi": true }));

        ok(&mut e, "initialize", serde_json::from_str(INIT).unwrap());
        let sent = written(&e);
        assert_eq!(sent[1], json!({ "jsonrpc": "2.0", "method": "initialized" }));
        assert_eq!(sent[2]["method"], "thread/start");
        assert_eq!(sent[2]["params"], json!({ "cwd": "/work/app", "approvalPolicy": "on-request", "sandbox": "workspace-write" }));
        assert_eq!(sent[3]["method"], "model/list", "what needs no thread goes now");
        assert_eq!(sent[4]["method"], "account/rateLimits/read");
        assert_eq!(sent.len(), 5, "the message waits for the thread");
        assert!(heard(&seen).is_empty());

        ok(&mut e, "thread/start", thread_up("th-1", json!([])));
        assert_eq!(heard(&seen), vec![Event::Ready { session: "th-1".into(), model: "gpt-test".into(), commands: vec![] }]);
        let turns = requests(&e, "turn/start");
        assert_eq!(turns.len(), 1, "the message goes as soon as there is a thread");
        assert_eq!(turns[0]["params"]["threadId"], "th-1");
        assert_eq!(turns[0]["params"]["input"], json!([{ "type": "text", "text": "hello", "text_elements": [] }]));
    }

    #[test]
    fn the_options_decide_the_first_thread() {
        let opts = CodexOptions { model: Some("gpt-b".into()), mode: Some(PERMISSION_FULL_ACCESS.into()), ..options() };
        let (mut e, _) = rig(&opts);
        e.begin();
        ok(&mut e, "initialize", json!({}));
        assert_eq!(requests(&e, "thread/start")[0]["params"], json!({ "cwd": "/work/app", "approvalPolicy": "never", "sandbox": "danger-full-access", "model": "gpt-b" }));
        // A mode nobody knows is the default one.
        let (mut e, _) = rig(&CodexOptions { mode: Some("yolo".into()), ..options() });
        e.begin();
        ok(&mut e, "initialize", json!({}));
        assert_eq!(requests(&e, "thread/start")[0]["params"]["sandbox"], "workspace-write");
    }

    #[test]
    fn the_command_line_is_app_server() {
        assert_eq!(codex_args(&options()), vec!["app-server".to_string()]);
        let more = CodexOptions { extra_args: vec!["--enable".into(), "x".into()], ..options() };
        assert_eq!(codex_args(&more), vec!["app-server".to_string(), "--enable".into(), "x".into()]);
    }

    // ------------------------------------------------------------------
    // A turn

    #[test]
    fn a_reply_streams_as_it_is_written() {
        let (mut e, seen) = rig(&options());
        up(&mut e);
        heard(&seen);
        turn(&mut e, "say hello");
        let start = &requests(&e, "turn/start")[0]["params"];
        assert_eq!(start["approvalPolicy"], "on-request");
        assert_eq!(start["sandboxPolicy"], json!({ "type": "workspaceWrite" }));
        assert!(start.get("model").is_none() && start.get("effort").is_none(), "nothing chosen yet: Codex's own");

        for line in [
            note("turn/started", json!({ "threadId": "th-1", "turn": { "id": "turn-1", "items": [], "status": "inProgress" } })),
            item_note("item/started", json!({ "type": "userMessage", "id": "u1", "content": [{ "type": "text", "text": "say hello", "text_elements": [] }] })),
            item_note("item/started", json!({ "type": "reasoning", "id": "r1", "summary": [], "content": [] })),
            item_note("item/completed", json!({ "type": "reasoning", "id": "r1", "summary": [], "content": [] })),
            // A first message with deltas, then one that arrives whole.
            item_note("item/started", json!({ "type": "agentMessage", "id": "m1", "text": "", "phase": "commentary" })),
            delta("item/agentMessage/delta", "m1", "I will "),
            delta("item/agentMessage/delta", "m1", "say it."),
            item_note("item/completed", json!({ "type": "agentMessage", "id": "m1", "text": "I will say it.", "phase": "commentary" })),
            item_note("item/started", json!({ "type": "agentMessage", "id": "m2", "text": "", "phase": "final_answer" })),
            item_note("item/completed", json!({ "type": "agentMessage", "id": "m2", "text": "hello", "phase": "final_answer" })),
            note("thread/tokenUsage/updated", json!({ "threadId": "th-1", "turnId": "turn-1", "tokenUsage": {} })),
            turn_completed("completed", Value::Null),
        ] {
            e.line(&line);
        }
        assert_eq!(
            heard(&seen),
            vec![
                Event::Thinking(String::new()),
                Event::Text("I will ".into()),
                Event::Text("say it.".into()),
                Event::Text("\n\nhello".into()),
                Event::TurnDone { error: None, cost_usd: None, session: Some("th-1".into()) },
            ]
        );
    }

    #[test]
    fn reasoning_summaries_become_thoughts() {
        let (mut e, seen) = rig(&options());
        up(&mut e);
        turn(&mut e, "think");
        heard(&seen);
        for line in [
            item_note("item/started", json!({ "type": "reasoning", "id": "r1", "summary": [], "content": [] })),
            note("item/reasoning/summaryPartAdded", json!({ "threadId": "th-1", "turnId": "turn-1", "itemId": "r1", "summaryIndex": 0 })),
            delta("item/reasoning/summaryTextDelta", "r1", "Reading"),
            note("item/reasoning/summaryPartAdded", json!({ "threadId": "th-1", "turnId": "turn-1", "itemId": "r1", "summaryIndex": 1 })),
            delta("item/reasoning/summaryTextDelta", "r1", "Planning"),
            item_note("item/completed", json!({ "type": "reasoning", "id": "r1", "summary": ["Reading", "Planning"], "content": [] })),
            // One that never streamed: its summary comes with it.
            item_note("item/completed", json!({ "type": "reasoning", "id": "r2", "summary": ["First", "Second"], "content": [] })),
        ] {
            e.line(&line);
        }
        assert_eq!(
            heard(&seen),
            vec![Event::Thinking(String::new()), Event::Thinking("Reading".into()), Event::Thinking("\n\n".into()), Event::Thinking("Planning".into()), Event::Thinking("First\n\nSecond".into())]
        );
    }

    #[test]
    fn messages_wait_for_the_turn_before_them() {
        let (mut e, seen) = rig(&options());
        up(&mut e);
        heard(&seen);
        turn(&mut e, "one");
        e.command(Cmd::Send("two".into()));
        assert_eq!(requests(&e, "turn/start").len(), 1, "one turn at a time");
        e.line(&turn_completed("completed", Value::Null));
        let starts = requests(&e, "turn/start");
        assert_eq!(starts.len(), 2);
        assert_eq!(starts[1]["params"]["input"][0]["text"], "two");
        ok(&mut e, "turn/start", json!({ "turn": { "id": "turn-2" } }));
        e.line(&turn_completed("completed", Value::Null));
        let done = heard(&seen).into_iter().filter(|ev| matches!(ev, Event::TurnDone { .. })).count();
        assert_eq!(done, 2, "each message is answered by its own end");
    }

    #[test]
    fn a_turn_that_failed_says_why() {
        let (mut e, seen) = rig(&options());
        up(&mut e);
        turn(&mut e, "go");
        heard(&seen);
        // An error that Codex retries is not the end.
        e.line(&note("error", json!({ "threadId": "th-1", "turnId": "turn-1", "willRetry": true, "error": { "message": "Reconnecting 1/5" } })));
        assert!(heard(&seen).is_empty());
        e.line(&turn_completed("failed", json!({ "message": "You hit your usage limit.", "additionalDetails": "Try again at 5 pm.", "codexErrorInfo": "usageLimitExceeded" })));
        assert_eq!(heard(&seen), vec![Event::TurnDone { error: Some("You hit your usage limit.\nTry again at 5 pm.".into()), cost_usd: None, session: Some("th-1".into()) }]);

        // Without an error of its own on the turn, the last one Codex reported.
        turn(&mut e, "again");
        e.line(&note("error", json!({ "threadId": "th-1", "turnId": "turn-1", "willRetry": false, "error": { "message": "stream closed" } })));
        e.line(&turn_completed("failed", Value::Null));
        assert_eq!(heard(&seen), vec![Event::TurnDone { error: Some("stream closed".into()), cost_usd: None, session: Some("th-1".into()) }]);
        turn(&mut e, "and again");
        e.line(&turn_completed("failed", Value::Null));
        assert_eq!(heard(&seen), vec![Event::TurnDone { error: Some("The turn failed.".into()), cost_usd: None, session: Some("th-1".into()) }]);
    }

    #[test]
    fn a_turn_that_cannot_start_ends_and_the_next_message_goes() {
        let (mut e, seen) = rig(&options());
        up(&mut e);
        heard(&seen);
        e.command(Cmd::Send("one".into()));
        e.command(Cmd::Send("two".into()));
        refuse(&mut e, "turn/start", "model not found");
        assert_eq!(heard(&seen), vec![Event::TurnDone { error: Some("model not found".into()), cost_usd: None, session: Some("th-1".into()) }]);
        assert_eq!(requests(&e, "turn/start").len(), 2, "the second message is tried");
    }

    #[test]
    fn what_happens_in_another_thread_is_not_shown() {
        let (mut e, seen) = rig(&options());
        up(&mut e);
        turn(&mut e, "go");
        heard(&seen);
        e.line(&note("item/agentMessage/delta", json!({ "threadId": "sub-9", "turnId": "t", "itemId": "m", "delta": "from a sub-agent" })));
        e.line(&note("turn/completed", json!({ "threadId": "sub-9", "turn": { "id": "t", "items": [], "status": "completed" } })));
        assert!(heard(&seen).is_empty());
        e.line(&turn_completed("completed", Value::Null));
        assert_eq!(heard(&seen).len(), 1);
    }

    // ------------------------------------------------------------------
    // Tools

    #[test]
    fn a_command_is_a_bash_tool_with_its_output() {
        let (mut e, seen) = rig(&options());
        up(&mut e);
        turn(&mut e, "go");
        heard(&seen);
        let started = json!({ "type": "commandExecution", "id": "exec-1", "command": "/bin/zsh -lc 'echo hello'", "cwd": "/work/app", "processId": "41", "source": "unifiedExecStartup", "status": "inProgress",
            "commandActions": [{ "type": "unknown", "command": "echo hello" }], "aggregatedOutput": null, "exitCode": null, "durationMs": null });
        let mut finished = started.clone();
        finished["status"] = json!("completed");
        finished["aggregatedOutput"] = json!("hello\n");
        finished["exitCode"] = json!(0);
        e.line(&item_note("item/started", started));
        e.line(&item_note("item/completed", finished));
        assert_eq!(
            heard(&seen),
            vec![
                Event::ToolStart { id: "exec-1".into(), name: "Bash".into(), input: json!({ "command": "echo hello" }) },
                Event::ToolResult { id: "exec-1".into(), text: "hello\n".into(), error: false },
            ]
        );

        // A command that failed.
        e.line(&item_note("item/started", json!({ "type": "commandExecution", "id": "exec-2", "command": "bash -lc 'exit 3'", "status": "inProgress", "commandActions": [] })));
        e.line(&item_note("item/completed", json!({ "type": "commandExecution", "id": "exec-2", "command": "bash -lc 'exit 3'", "status": "completed", "aggregatedOutput": "", "exitCode": 3, "commandActions": [] })));
        let ev = heard(&seen);
        assert_eq!(ev[1], Event::ToolResult { id: "exec-2".into(), text: String::new(), error: true });

        // One that sums up nothing: what came in pieces is its output. And a finish with no start shows both.
        e.line(&delta("item/commandExecution/outputDelta", "exec-3", "one\n"));
        e.line(&delta("item/commandExecution/outputDelta", "exec-3", "two\n"));
        e.line(&item_note("item/completed", json!({ "type": "commandExecution", "id": "exec-3", "command": "ls", "status": "completed", "aggregatedOutput": null, "exitCode": 0, "commandActions": [] })));
        assert_eq!(
            heard(&seen),
            vec![Event::ToolStart { id: "exec-3".into(), name: "Bash".into(), input: json!({ "command": "ls" }) }, Event::ToolResult { id: "exec-3".into(), text: "one\ntwo\n".into(), error: false }]
        );
    }

    #[test]
    fn a_file_change_is_a_patch_with_hunks() {
        let (mut e, seen) = rig(&options());
        up(&mut e);
        turn(&mut e, "go");
        heard(&seen);
        let changes = json!([
            { "path": "/work/app/a.txt", "kind": { "type": "add" }, "diff": "hi\nthere\n" },
            { "path": "/work/app/b.rs", "kind": { "type": "update", "move_path": "/work/app/c.rs" }, "diff": "@@ -1 +1 @@\n-a\n+b\n" },
            { "path": "/work/app/old.txt", "kind": { "type": "delete" }, "diff": "bye\n" },
        ]);
        e.line(&item_note("item/started", json!({ "type": "fileChange", "id": "patch-1", "status": "inProgress", "changes": changes })));
        let input = json!({ "changes": [
            { "path": "/work/app/a.txt", "kind": "add", "diff": "@@ -0,0 +1,2 @@\n+hi\n+there\n" },
            { "path": "/work/app/b.rs", "kind": "update", "diff": "@@ -1 +1 @@\n-a\n+b\n", "move_path": "/work/app/c.rs" },
            { "path": "/work/app/old.txt", "kind": "delete", "diff": "@@ -1,1 +0,0 @@\n-bye\n" },
        ] });
        assert_eq!(heard(&seen), vec![Event::ToolStart { id: "patch-1".into(), name: "Patch".into(), input: input.clone() }]);

        // Codex asks about the item it just started: the question shows the same changes.
        e.line(&server_request(json!(0), "item/fileChange/requestApproval", json!({ "threadId": "th-1", "turnId": "turn-1", "itemId": "patch-1", "startedAtMs": 1, "reason": null, "grantRoot": null })));
        assert_eq!(heard(&seen), vec![Event::Permission(Permission { id: "0".into(), tool: "Patch".into(), input, reason: None })]);
        e.answer("0", &Decision::Allow(None));
        assert_eq!(replies(&e).last().unwrap(), &json!({ "jsonrpc": "2.0", "id": 0, "result": { "decision": "accept" } }));
        e.line(&note("serverRequest/resolved", json!({ "threadId": "th-1", "requestId": 0 })));
        assert!(heard(&seen).is_empty(), "answered by us: nothing to take back");

        e.line(&item_note("item/completed", json!({ "type": "fileChange", "id": "patch-1", "status": "completed", "changes": changes })));
        assert_eq!(heard(&seen), vec![Event::ToolResult { id: "patch-1".into(), text: "Applied.".into(), error: false }]);

        // Declined.
        e.line(&item_note("item/completed", json!({ "type": "fileChange", "id": "patch-2", "status": "declined", "changes": [] })));
        let ev = heard(&seen);
        assert_eq!(ev[1], Event::ToolResult { id: "patch-2".into(), text: "Declined.".into(), error: true });
    }

    #[test]
    fn other_things_codex_does_are_tools_too() {
        let (mut e, seen) = rig(&options());
        up(&mut e);
        turn(&mut e, "go");
        heard(&seen);
        e.line(&item_note("item/started", json!({ "type": "mcpToolCall", "id": "mcp-1", "server": "files", "tool": "read", "status": "inProgress", "arguments": { "path": "a.md" } })));
        e.line(&item_note(
            "item/completed",
            json!({ "type": "mcpToolCall", "id": "mcp-1", "server": "files", "tool": "read", "status": "completed", "arguments": { "path": "a.md" }, "result": { "content": [{ "type": "text", "text": "# A" }, { "type": "image" }, { "type": "text", "text": "end" }] } }),
        ));
        e.line(&item_note("item/completed", json!({ "type": "mcpToolCall", "id": "mcp-2", "server": "files", "tool": "read", "status": "failed", "arguments": {}, "error": { "message": "no such file" } })));
        e.line(&item_note("item/started", json!({ "type": "webSearch", "id": "web-1", "query": "", "action": null })));
        e.line(&item_note("item/completed", json!({ "type": "webSearch", "id": "web-1", "query": "rust edition 2024", "action": { "type": "search", "query": "rust edition 2024" } })));
        e.line(&item_note("item/completed", json!({ "type": "dynamicToolCall", "id": "dyn-1", "tool": "lookup", "status": "completed", "arguments": { "q": 1 }, "success": false, "contentItems": [{ "type": "inputText", "text": "nothing" }] })));
        // Bookkeeping shows nothing.
        for item in [
            json!({ "type": "contextCompaction", "id": "x1" }),
            json!({ "type": "sleep", "id": "x2", "durationMs": 5 }),
            json!({ "type": "userMessage", "id": "x3", "content": [] }),
            json!({ "type": "hookPrompt", "id": "x4", "fragments": [] }),
        ] {
            e.line(&item_note("item/started", item.clone()));
            e.line(&item_note("item/completed", item));
        }
        assert_eq!(
            heard(&seen),
            vec![
                Event::ToolStart { id: "mcp-1".into(), name: "files.read".into(), input: json!({ "path": "a.md" }) },
                Event::ToolResult { id: "mcp-1".into(), text: "# A\nend".into(), error: false },
                Event::ToolStart { id: "mcp-2".into(), name: "files.read".into(), input: json!({}) },
                Event::ToolResult { id: "mcp-2".into(), text: "no such file".into(), error: true },
                Event::ToolStart { id: "web-1".into(), name: "WebSearch".into(), input: json!({ "query": "" }) },
                Event::ToolResult { id: "web-1".into(), text: "rust edition 2024".into(), error: false },
                Event::ToolStart { id: "dyn-1".into(), name: "lookup".into(), input: json!({ "q": 1 }) },
                Event::ToolResult { id: "dyn-1".into(), text: "nothing".into(), error: true },
            ]
        );
    }

    #[test]
    fn a_plan_is_text() {
        let (mut e, seen) = rig(&options());
        up(&mut e);
        turn(&mut e, "go");
        heard(&seen);
        e.line(&item_note("item/completed", json!({ "type": "plan", "id": "p1", "text": "1. read\n2. write" })));
        assert_eq!(heard(&seen), vec![Event::Text("1. read\n2. write".into())]);
    }

    // ------------------------------------------------------------------
    // Questions

    #[test]
    fn a_command_question_is_answered_with_the_id_it_came_with() {
        let (mut e, seen) = rig(&options());
        up(&mut e);
        turn(&mut e, "go");
        heard(&seen);
        e.line(&item_note("item/started", json!({ "type": "commandExecution", "id": "exec-1", "command": "/bin/zsh -lc 'rm -rf build'", "status": "inProgress", "commandActions": [] })));
        // An id that is a number.
        e.line(&server_request(
            json!(0),
            "item/commandExecution/requestApproval",
            json!({ "threadId": "th-1", "turnId": "turn-1", "itemId": "exec-1", "startedAtMs": 1, "command": "/bin/zsh -lc 'rm -rf build'", "cwd": "/work/app", "reason": "It leaves the sandbox." }),
        ));
        let ev = heard(&seen);
        assert_eq!(ev[1], Event::Permission(Permission { id: "0".into(), tool: "Bash".into(), input: json!({ "command": "rm -rf build" }), reason: Some("It leaves the sandbox.".into()) }));
        e.answer("0", &Decision::Allow(None));
        // An id that is a string, and a no.
        e.line(&server_request(json!("req-7"), "item/commandExecution/requestApproval", json!({ "threadId": "th-1", "turnId": "turn-1", "itemId": "exec-9", "startedAtMs": 1, "command": null })));
        let ev = heard(&seen);
        assert_eq!(ev, vec![Event::Permission(Permission { id: "req-7".into(), tool: "Bash".into(), input: json!({ "command": "" }), reason: None })]);
        e.answer("req-7", &Decision::Deny("The user said no.".into()));
        assert_eq!(
            replies(&e),
            vec![json!({ "jsonrpc": "2.0", "id": 0, "result": { "decision": "accept" } }), json!({ "jsonrpc": "2.0", "id": "req-7", "result": { "decision": "decline" } })]
        );
        // Answering twice, or what nobody asked, does nothing.
        e.answer("req-7", &Decision::Allow(None));
        e.answer("nope", &Decision::Allow(None));
        assert_eq!(replies(&e).len(), 2);
    }

    #[test]
    fn a_question_without_a_command_uses_the_one_the_item_started_with() {
        let (mut e, seen) = rig(&options());
        up(&mut e);
        turn(&mut e, "go");
        heard(&seen);
        e.line(&item_note("item/started", json!({ "type": "commandExecution", "id": "exec-1", "command": "make -j4", "status": "inProgress", "commandActions": [] })));
        e.line(&server_request(json!(3), "item/commandExecution/requestApproval", json!({ "threadId": "th-1", "turnId": "turn-1", "itemId": "exec-1", "startedAtMs": 1, "networkApprovalContext": { "host": "example.com", "protocol": "https" } })));
        let ev = heard(&seen);
        assert_eq!(ev[1], Event::Permission(Permission { id: "3".into(), tool: "Bash".into(), input: json!({ "command": "make -j4" }), reason: Some("It needs network access.".into()) }));
    }

    #[test]
    fn a_question_that_codex_takes_back_is_cancelled() {
        let (mut e, seen) = rig(&options());
        up(&mut e);
        turn(&mut e, "go");
        heard(&seen);
        e.line(&server_request(json!(5), "item/fileChange/requestApproval", json!({ "threadId": "th-1", "turnId": "turn-1", "itemId": "p1", "startedAtMs": 1, "grantRoot": "/work/app" })));
        let ev = heard(&seen);
        assert!(matches!(&ev[..], [Event::Permission(p)] if p.reason.as_deref() == Some("It wants to write in /work/app from now on.")));
        e.line(&note("serverRequest/resolved", json!({ "threadId": "th-1", "requestId": 5 })));
        assert_eq!(heard(&seen), vec![Event::PermissionCancelled("5".into())]);
        assert!(replies(&e).is_empty(), "nothing to answer any more");
        e.answer("5", &Decision::Allow(None));
        assert!(replies(&e).is_empty());

        // The same when the turn ends with a question still open.
        e.line(&server_request(json!(6), "item/fileChange/requestApproval", json!({ "threadId": "th-1", "turnId": "turn-1", "itemId": "p2", "startedAtMs": 1 })));
        heard(&seen);
        e.line(&turn_completed("interrupted", Value::Null));
        assert_eq!(heard(&seen)[0], Event::PermissionCancelled("6".into()));
    }

    #[test]
    fn what_is_not_a_question_for_the_user_is_declined_at_once() {
        let (mut e, seen) = rig(&options());
        up(&mut e);
        turn(&mut e, "go");
        heard(&seen);
        e.line(&server_request(json!(1), "item/permissions/requestApproval", json!({ "threadId": "th-1", "turnId": "turn-1", "itemId": "i", "cwd": "/work/app", "permissions": { "network": { "enabled": true } } })));
        e.line(&server_request(json!(2), "item/tool/requestUserInput", json!({ "threadId": "th-1", "turnId": "turn-1", "itemId": "i", "isBlocking": true, "questions": [] })));
        e.line(&server_request(json!("e-3"), "mcpServer/elicitation/request", json!({ "serverName": "files", "threadId": "th-1", "mode": "form", "message": "Name?", "requestedSchema": {} })));
        e.line(&server_request(json!(4), "item/tool/call", json!({ "threadId": "th-1" })));
        assert!(heard(&seen).is_empty(), "the user is not asked");
        let r = replies(&e);
        assert_eq!(r[0], json!({ "jsonrpc": "2.0", "id": 1, "result": { "permissions": {}, "scope": "turn" } }));
        assert_eq!(r[1], json!({ "jsonrpc": "2.0", "id": 2, "result": { "answers": {} } }));
        assert_eq!(r[2], json!({ "jsonrpc": "2.0", "id": "e-3", "result": { "action": "decline" } }));
        assert_eq!(r[3]["id"], 4);
        assert!(r[3]["error"]["message"].is_string(), "an unknown request gets an error, not silence");
    }

    // ------------------------------------------------------------------
    // Interrupt

    #[test]
    fn interrupt_stops_the_turn_and_what_waits_behind_it() {
        let (mut e, seen) = rig(&options());
        up(&mut e);
        // Nothing runs: nothing to stop.
        e.command(Cmd::Interrupt);
        assert!(requests(&e, "turn/interrupt").is_empty());

        turn(&mut e, "one");
        e.command(Cmd::Send("two".into()));
        heard(&seen);
        e.command(Cmd::Interrupt);
        let stop = requests(&e, "turn/interrupt");
        assert_eq!(stop.len(), 1);
        assert_eq!(stop[0]["params"], json!({ "threadId": "th-1", "turnId": "turn-1" }));
        e.line(&turn_completed("interrupted", Value::Null));
        assert_eq!(heard(&seen), vec![Event::TurnDone { error: Some("Interrupted.".into()), cost_usd: None, session: Some("th-1".into()) }]);
        assert_eq!(requests(&e, "turn/start").len(), 1, "the message behind it was dropped");
    }

    #[test]
    fn interrupt_before_the_turn_has_an_id_goes_when_it_gets_one() {
        let (mut e, _) = rig(&options());
        up(&mut e);
        e.command(Cmd::Send("one".into()));
        e.command(Cmd::Interrupt);
        assert!(requests(&e, "turn/interrupt").is_empty());
        ok(&mut e, "turn/start", json!({ "turn": { "id": "turn-1" } }));
        assert_eq!(requests(&e, "turn/interrupt").len(), 1);
    }

    #[test]
    fn interrupt_withdraws_the_question_that_waits() {
        let (mut e, seen) = rig(&options());
        up(&mut e);
        turn(&mut e, "go");
        e.line(&server_request(json!(0), "item/commandExecution/requestApproval", json!({ "threadId": "th-1", "turnId": "turn-1", "itemId": "c1", "startedAtMs": 1, "command": "ls" })));
        heard(&seen);
        e.command(Cmd::Interrupt);
        assert_eq!(heard(&seen), vec![Event::PermissionCancelled("0".into())]);
        assert_eq!(replies(&e), vec![json!({ "jsonrpc": "2.0", "id": 0, "result": { "decision": "cancel" } })]);
        assert_eq!(requests(&e, "turn/interrupt").len(), 1);
    }

    #[test]
    fn interrupt_before_codex_is_ready_drops_what_was_said() {
        let (mut e, _) = rig(&options());
        e.command(Cmd::Send("one".into()));
        e.command(Cmd::Interrupt);
        e.begin();
        ok(&mut e, "initialize", json!({}));
        ok(&mut e, "thread/start", thread_up("th-1", json!([])));
        assert!(requests(&e, "turn/start").is_empty());
    }

    // ------------------------------------------------------------------
    // Settings

    #[test]
    fn model_effort_and_mode_reach_the_next_turn() {
        let (mut e, seen) = rig(&options());
        up(&mut e);
        heard(&seen);
        e.command(Cmd::Mode(MODE_READ_ONLY.into()));
        e.command(Cmd::Model(Some("gpt-b".into())));
        e.command(Cmd::Effort(Some("high".into())));
        turn(&mut e, "one");
        let p = requests(&e, "turn/start")[0]["params"].clone();
        assert_eq!((&p["approvalPolicy"], &p["sandboxPolicy"], &p["model"], &p["effort"]), (&json!("on-request"), &json!({ "type": "readOnly" }), &json!("gpt-b"), &json!("high")));
        e.line(&turn_completed("completed", Value::Null));

        e.command(Cmd::Mode(PERMISSION_FULL_ACCESS.into()));
        e.command(Cmd::Model(None));
        e.command(Cmd::Effort(None));
        turn(&mut e, "two");
        let p = requests(&e, "turn/start")[1]["params"].clone();
        assert_eq!((&p["approvalPolicy"], &p["sandboxPolicy"]), (&json!("never"), &json!({ "type": "dangerFullAccess" })));
        assert!(p.get("model").is_none() && p.get("effort").is_none(), "back to Codex's own");
        e.line(&turn_completed("completed", Value::Null));

        e.command(Cmd::Mode(MODE_DEFAULT.into()));
        turn(&mut e, "three");
        let p = requests(&e, "turn/start")[2]["params"].clone();
        assert_eq!((&p["approvalPolicy"], &p["sandboxPolicy"]), (&json!("on-request"), &json!({ "type": "workspaceWrite" })));
        assert!(mode_wire("bogus").is_none());
    }

    // ------------------------------------------------------------------
    // Models, limits, conversations

    const MODELS: &str = r#"{"data":[
        {"id":"gpt-a","model":"gpt-a","displayName":"GPT A","description":"Big","hidden":false,"isDefault":true,"defaultReasoningEffort":"medium",
         "supportedReasoningEfforts":[{"reasoningEffort":"low","description":"Fast"},{"reasoningEffort":"medium","description":"Balanced"},{"reasoningEffort":"high","description":"Deep"}]},
        {"id":"gpt-old","model":"gpt-old","displayName":"GPT Old","description":"Gone","hidden":true,"isDefault":false,"defaultReasoningEffort":"low","supportedReasoningEfforts":[]},
        {"id":"gpt-b","model":"gpt-b","displayName":"","description":"Small","hidden":false,"isDefault":false,"defaultReasoningEffort":"low","supportedReasoningEfforts":[]}],"nextCursor":null}"#;

    fn model(value: &str, name: &str, description: &str, efforts: &[&str]) -> ModelInfo {
        ModelInfo { value: value.into(), name: name.into(), description: description.into(), efforts: efforts.iter().map(|s| s.to_string()).collect() }
    }

    #[test]
    fn the_models_it_lists_keep_their_names_and_efforts_but_not_the_hidden_ones() {
        let result: Value = serde_json::from_str(MODELS).unwrap();
        assert_eq!(parse_codex_models(&result), vec![model("gpt-a", "GPT A", "Big", &["low", "medium", "high"]), model("gpt-b", "gpt-b", "Small", &[])]);
        assert!(parse_codex_models(&json!({})).is_empty());
    }

    #[test]
    fn the_list_of_models_comes_in_pages() {
        let (mut e, seen) = rig(&options());
        up(&mut e);
        heard(&seen);
        e.command(Cmd::Models);
        assert_eq!(requests(&e, "model/list")[0]["params"], json!({}));
        ok(&mut e, "model/list", json!({ "data": [{ "id": "a", "model": "a", "displayName": "A", "description": "", "hidden": false, "supportedReasoningEfforts": [] }], "nextCursor": "page-2" }));
        assert!(heard(&seen).is_empty(), "one answer for all the pages");
        assert_eq!(requests(&e, "model/list")[1]["params"], json!({ "cursor": "page-2" }));
        ok(&mut e, "model/list", json!({ "data": [{ "id": "b", "model": "b", "displayName": "B", "description": "", "hidden": false, "supportedReasoningEfforts": [] }], "nextCursor": null }));
        assert_eq!(heard(&seen), vec![Event::Models(vec![model("a", "A", "", &[]), model("b", "B", "", &[])])]);
        // A list that cannot be read says nothing.
        e.command(Cmd::Models);
        refuse(&mut e, "model/list", "offline");
        assert!(heard(&seen).is_empty());
    }

    const LIMITS: &str = r#"{"rateLimits":{"limitId":"codex","limitName":null,"normalModelSlug":null,
        "primary":{"usedPercent":76,"windowDurationMins":10080,"resetsAt":1797918570},
        "secondary":{"usedPercent":100,"windowDurationMins":300,"resetsAt":1797600000},
        "credits":{"hasCredits":true,"unlimited":false,"balance":"1.5"},"individualLimit":null,"spendControlReached":false,"planType":"pro","rateLimitReachedType":null},
        "rateLimitsByLimitId":null}"#;

    #[test]
    fn limits_are_fractions_with_windows_named_by_their_length() {
        let result: Value = serde_json::from_str(LIMITS).unwrap();
        assert_eq!(
            parse_codex_limits(&result["rateLimits"]),
            vec![
                Limit { window: "seven_day".into(), used: 0.76, resets_at: Some(1_797_918_570), status: None },
                Limit { window: "five_hour".into(), used: 1.0, resets_at: Some(1_797_600_000), status: Some("rejected".into()) },
            ]
        );
        let odd = json!({ "primary": { "usedPercent": 5, "windowDurationMins": 90, "resetsAt": null }, "secondary": { "usedPercent": 6 } });
        assert_eq!(
            parse_codex_limits(&odd),
            vec![Limit { window: "90m".into(), used: 0.05, resets_at: None, status: None }, Limit { window: "secondary".into(), used: 0.06, resets_at: None, status: None }]
        );
        assert!(parse_codex_limits(&json!({ "primary": null, "secondary": null })).is_empty());
    }

    #[test]
    fn usage_is_the_plan_and_the_limits_and_they_refresh_when_codex_says_so() {
        let (mut e, seen) = rig(&options());
        up(&mut e);
        heard(&seen);
        e.command(Cmd::Usage);
        ok(&mut e, "account/rateLimits/read", serde_json::from_str(LIMITS).unwrap());
        let ev = heard(&seen);
        let [Event::Usage(u)] = &ev[..] else { panic!("usage: {ev:?}") };
        assert_eq!(u.plan.as_deref(), Some("pro"));
        assert_eq!(u.session_cost_usd, None);
        assert_eq!(u.limits.len(), 2);

        e.line(&note("account/rateLimits/updated", json!({ "rateLimits": { "primary": { "usedPercent": 77, "windowDurationMins": 10080, "resetsAt": 1_797_918_570 }, "secondary": null, "planType": "pro" } })));
        assert_eq!(heard(&seen), vec![Event::Limits(vec![Limit { window: "seven_day".into(), used: 0.77, resets_at: Some(1_797_918_570), status: None }])]);
        // The same again is not news.
        e.line(&note("account/rateLimits/updated", json!({ "rateLimits": { "primary": { "usedPercent": 77, "windowDurationMins": 10080, "resetsAt": 1_797_918_570 }, "secondary": null, "planType": "pro" } })));
        assert!(heard(&seen).is_empty());
        // Nothing to tell when it carries no window.
        e.line(&note("account/rateLimits/updated", json!({ "rateLimits": { "primary": null, "secondary": null } })));
        assert!(heard(&seen).is_empty());
    }

    #[test]
    fn the_conversations_of_the_project_are_titled_by_name_or_first_question() {
        let (mut e, seen) = rig(&options());
        up(&mut e);
        heard(&seen);
        e.command(Cmd::Conversations);
        assert_eq!(requests(&e, "thread/list")[0]["params"], json!({ "cwd": "/work/app", "limit": 40, "sortKey": "updated_at", "sortDirection": "desc" }));
        let long = "x".repeat(100);
        ok(
            &mut e,
            "thread/list",
            json!({ "data": [
                { "id": "th-5", "name": null, "preview": "\nfix the bug in\nthe parser", "updatedAt": 1_700_000_000, "cwd": "/work/app" },
                { "id": "th-4", "name": "  A name  ", "preview": "ignored", "updatedAt": 1_699_990_000 },
                { "id": "th-3", "name": "", "preview": long, "updatedAt": 1_699_980_000 },
                { "id": "th-2", "name": null, "preview": "", "updatedAt": 1_699_970_000 },
            ], "nextCursor": null }),
        );
        let title: String = "x".repeat(80) + "…";
        assert_eq!(
            heard(&seen),
            vec![Event::Conversations(vec![
                Conversation { id: "th-5".into(), title: "fix the bug in".into(), updated: Some(1_700_000_000) },
                Conversation { id: "th-4".into(), title: "A name".into(), updated: Some(1_699_990_000) },
                Conversation { id: "th-3".into(), title, updated: Some(1_699_980_000) },
            ])]
        );
    }

    // ------------------------------------------------------------------
    // Resume

    fn earlier() -> Value {
        json!([{ "id": "turn-0", "status": "completed", "items": [
            { "type": "userMessage", "id": "u1", "content": [{ "type": "text", "text": "fix the bug", "text_elements": [] }, { "type": "localImage", "path": "/work/app/shot.png" }] },
            { "type": "reasoning", "id": "r1", "summary": [], "content": [] },
            { "type": "reasoning", "id": "r2", "summary": ["x"], "content": [] },
            { "type": "agentMessage", "id": "a1", "text": "I will look.", "phase": "commentary" },
            { "type": "commandExecution", "id": "c1", "command": "/bin/zsh -lc 'cargo test'", "cwd": "/work/app", "status": "completed", "aggregatedOutput": "ok\n", "exitCode": 0, "commandActions": [] },
            { "type": "fileChange", "id": "f1", "status": "completed", "changes": [{ "path": "/work/app/src/a.rs", "kind": { "type": "update", "move_path": null }, "diff": "@@ -1 +1 @@\n-a\n+b\n" }] },
            { "type": "commandExecution", "id": "c2", "command": "false", "status": "failed", "aggregatedOutput": null, "exitCode": 1, "commandActions": [] },
            { "type": "commandExecution", "id": "c3", "command": "sleep 99", "status": "inProgress", "aggregatedOutput": null, "exitCode": null, "commandActions": [] },
            { "type": "userMessage", "id": "u2", "content": [{ "type": "text", "text": "<environment_context>\n  <cwd>/work/app</cwd>\n</environment_context>", "text_elements": [] }] },
            { "type": "agentMessage", "id": "a2", "text": "Fixed.", "phase": "final_answer" },
            { "type": "agentMessage", "id": "a3", "text": "   ", "phase": "final_answer" },
            { "type": "contextCompaction", "id": "k1" },
        ] }])
    }

    #[test]
    fn a_resumed_conversation_shows_what_was_said_before_it_is_ready() {
        let (mut e, seen) = rig(&CodexOptions { resume: Resume::Session("th-9".into()), mode: Some(MODE_READ_ONLY.into()), ..options() });
        e.begin();
        ok(&mut e, "initialize", json!({}));
        assert!(requests(&e, "thread/start").is_empty());
        assert_eq!(requests(&e, "thread/resume")[0]["params"], json!({ "threadId": "th-9", "cwd": "/work/app", "approvalPolicy": "on-request", "sandbox": "read-only" }));
        ok(&mut e, "thread/resume", thread_up("th-9", earlier()));
        assert_eq!(
            heard(&seen),
            vec![
                Event::Past(vec![
                    Past::User("fix the bug".into()),
                    Past::Thought,
                    Past::Assistant("I will look.".into()),
                    Past::Tool { id: "c1".into(), name: "Bash".into(), input: json!({ "command": "cargo test" }), output: Some("ok\n".into()), error: false },
                    Past::Tool {
                        id: "f1".into(),
                        name: "Patch".into(),
                        input: json!({ "changes": [{ "path": "/work/app/src/a.rs", "kind": "update", "diff": "@@ -1 +1 @@\n-a\n+b\n" }] }),
                        output: Some("Applied.".into()),
                        error: false
                    },
                    Past::Tool { id: "c2".into(), name: "Bash".into(), input: json!({ "command": "false" }), output: Some(String::new()), error: true },
                    Past::Tool { id: "c3".into(), name: "Bash".into(), input: json!({ "command": "sleep 99" }), output: None, error: false },
                    Past::Assistant("Fixed.".into()),
                ]),
                Event::Ready { session: "th-9".into(), model: "gpt-test".into(), commands: vec![] },
            ]
        );
    }

    #[test]
    fn a_conversation_that_cannot_be_resumed_is_a_failed_start() {
        let (mut e, seen) = rig(&CodexOptions { resume: Resume::Session("gone".into()), ..options() });
        e.begin();
        ok(&mut e, "initialize", json!({}));
        refuse(&mut e, "thread/resume", "no rollout found for thread id gone");
        assert_eq!(heard(&seen), vec![Event::Failed("Codex could not continue that conversation: no rollout found for thread id gone".into())]);
        // Said once.
        e.fail("again".into());
        assert!(heard(&seen).is_empty());
    }

    #[test]
    fn continue_resumes_the_newest_conversation_of_the_project_or_starts_one() {
        let (mut e, seen) = rig(&CodexOptions { resume: Resume::Continue, ..options() });
        e.begin();
        ok(&mut e, "initialize", json!({}));
        assert_eq!(requests(&e, "thread/list")[0]["params"], json!({ "cwd": "/work/app", "limit": 1, "sortKey": "updated_at", "sortDirection": "desc" }));
        ok(&mut e, "thread/list", json!({ "data": [{ "id": "th-5", "preview": "q", "updatedAt": 1 }], "nextCursor": null }));
        assert_eq!(requests(&e, "thread/resume")[0]["params"]["threadId"], "th-5");
        ok(&mut e, "thread/resume", thread_up("th-5", earlier()));
        assert!(matches!(&heard(&seen)[..], [Event::Past(_), Event::Ready { session, .. }] if session == "th-5"));

        // Nothing to continue: a new conversation, and nothing shown from before.
        let (mut e, seen) = rig(&CodexOptions { resume: Resume::Continue, ..options() });
        e.begin();
        ok(&mut e, "initialize", json!({}));
        ok(&mut e, "thread/list", json!({ "data": [], "nextCursor": null }));
        assert_eq!(requests(&e, "thread/start").len(), 1);
        ok(&mut e, "thread/start", thread_up("th-2", json!([])));
        assert!(matches!(&heard(&seen)[..], [Event::Ready { session, .. }] if session == "th-2"));
    }

    #[test]
    fn only_the_latest_things_are_kept_and_long_output_is_cut() {
        let items: Vec<Value> = (0..350).map(|i| json!({ "type": "agentMessage", "id": format!("a{i}"), "text": format!("answer {i}") })).collect();
        let past = codex_history(&json!([{ "items": items }]));
        assert_eq!(past.len(), 300);
        assert_eq!(past[0], Past::Assistant("answer 50".into()));
        assert_eq!(past[299], Past::Assistant("answer 349".into()));

        let big = "x".repeat(5000);
        let past = codex_history(&json!([{ "items": [{ "type": "commandExecution", "id": "c", "command": "cat big", "status": "completed", "aggregatedOutput": big, "exitCode": 0 }] }]));
        let Past::Tool { output: Some(out), .. } = &past[0] else { panic!("a tool") };
        assert_eq!(out.chars().count(), 4001);
        assert!(out.ends_with('…'));
        assert!(codex_history(&json!(null)).is_empty());
    }

    // ------------------------------------------------------------------
    // How things look

    #[test]
    fn a_shell_wrapper_is_taken_off_a_command() {
        for (wrapped, command) in [
            ("/bin/zsh -lc 'echo hello'", "echo hello"),
            ("/bin/bash -lc \"ls -la | head\"", "ls -la | head"),
            ("bash -c 'cargo test'", "cargo test"),
            ("/usr/bin/env sh -c 'x'", "/usr/bin/env sh -c 'x'"),
            ("/bin/sh -l -c 'make all'", "make all"),
            ("/bin/zsh -lc 'echo '\\''hi'\\'''", "echo 'hi'"),
            ("/bin/zsh -lc \"echo \\\"hi\\\" && echo \\$HOME\"", "echo \"hi\" && echo $HOME"),
            ("/bin/zsh -lc 'a\nb'", "a\nb"),
            // Not a wrapper, or one with more than a script: left as it is.
            ("ls -la", "ls -la"),
            ("cargo test --lib", "cargo test --lib"),
            ("/bin/zsh -l", "/bin/zsh -l"),
            ("/bin/zsh -lc ''", "/bin/zsh -lc ''"),
            ("sh -c 'a' extra", "sh -c 'a' extra"),
            ("bash script.sh", "bash script.sh"),
            ("/bin/zsh -lc 'unterminated", "/bin/zsh -lc 'unterminated"),
            ("  git status  ", "git status"),
            ("", ""),
            // Windows.
            ("powershell.exe -NoProfile -Command \"Get-ChildItem\"", "Get-ChildItem"),
            ("\"C:\\Windows\\System32\\WindowsPowerShell\\v1.0\\powershell.exe\" -Command Get-Date", "Get-Date"),
            ("pwsh -c Get-Location", "Get-Location"),
            ("cmd.exe /d /s /c \"dir\"", "dir"),
            ("cmd.exe /c", "cmd.exe /c"),
        ] {
            assert_eq!(shell_command(wrapped), command, "{wrapped:?}");
        }
    }

    #[test]
    fn a_whole_file_becomes_one_hunk_and_a_diff_stays_a_diff() {
        assert_eq!(as_hunk("a\nb\n", '+'), "@@ -0,0 +1,2 @@\n+a\n+b\n");
        assert_eq!(as_hunk("no newline", '-'), "@@ -1,1 +0,0 @@\n-no newline\n");
        assert_eq!(as_hunk("", '+'), "");
        assert_eq!(as_hunk("@@ -1 +1 @@\n-a\n+b\n", '+'), "@@ -1 +1 @@\n-a\n+b\n");
        assert_eq!(as_hunk("diff --git a/x b/x\n--- a/x\n+++ b/x\n", '+'), "diff --git a/x b/x\n--- a/x\n+++ b/x\n");
        // A kind that is a plain word (older Codex) works as well, and a missing one is an update.
        let v = file_changes(&json!([{ "path": "p", "kind": "add", "diff": "x\n" }, { "path": "q", "diff": "@@ -1 +1 @@\n" }]));
        assert_eq!(v["changes"][0], json!({ "path": "p", "kind": "add", "diff": "@@ -0,0 +1,1 @@\n+x\n" }));
        assert_eq!(v["changes"][1]["kind"], "update");
        assert_eq!(file_changes(&json!(null)), json!({ "changes": [] }));
    }

    #[test]
    fn a_request_id_is_a_string_whatever_it_was() {
        assert_eq!(id_key(&json!(0)), "0");
        assert_eq!(id_key(&json!(41)), "41");
        assert_eq!(id_key(&json!("req-1")), "req-1");
    }

    #[test]
    fn noise_gives_nothing() {
        let (mut e, seen) = rig(&options());
        up(&mut e);
        heard(&seen);
        for line in [
            "",
            "{not json",
            "Warning: something on stdout",
            r#"{"method":"thread/status/changed","params":{"threadId":"th-1","status":{"type":"active","activeFlags":[]}}}"#,
            r#"{"method":"hook/started","params":{}}"#,
            r#"{"method":"mcpServer/startupStatus/updated","params":{"name":"x","status":"ready"}}"#,
            r#"{"method":"turn/diff/updated","params":{"threadId":"th-1","turnId":"turn-1","diff":"diff --git a/a b/a"}}"#,
            r#"{"method":"something/new","params":{}}"#,
            r#"{"id":999,"result":{}}"#,
        ] {
            e.line(line);
        }
        assert!(heard(&seen).is_empty());
    }

    // ------------------------------------------------------------------
    // The real process, played by a script

    #[cfg(unix)]
    fn fake_codex(dir: &std::path::Path, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt as _;
        let path = dir.join("codex");
        std::fs::write(&path, format!("#!/bin/sh\n{body}")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    #[cfg(unix)]
    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("mojipad-codex-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[cfg(unix)]
    fn next(rx: &mpsc::Receiver<Event>) -> Event {
        rx.recv_timeout(std::time::Duration::from_secs(10)).expect("an event within 10 s")
    }

    #[cfg(unix)]
    fn start(opts: &CodexOptions) -> (CodexSession, mpsc::Receiver<Event>) {
        let (tx, rx) = mpsc::channel();
        let session = CodexSession::start(opts, move |e| {
            let _ = tx.send(e);
        })
        .unwrap();
        (session, rx)
    }

    /// A `codex app-server` that records what it is sent and answers like the real one.
    #[cfg(unix)]
    const FAKE: &str = r#"printf '%s\n' "$@" > args.txt
note() { printf '%s\n' "{\"method\":\"$1\",\"params\":$2}"; }
item() { note "$1" '{"threadId":"th-1","turnId":"turn-1","item":'"$2"'}'; }
finish() { note turn/completed '{"threadId":"th-1","turn":{"id":"turn-1","items":[],"status":"'"$1"'","error":null}}'; }
while IFS= read -r line; do
  printf '%s\n' "$line" >> received.log
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  tid=$(printf '%s' "$line" | sed -n 's/.*"threadId":"\([^"]*\)".*/\1/p')
  case "$line" in
    *'"method":"initialize"'*)
      printf '%s\n' '{"id":'"$id"',"result":{"userAgent":"fake","codexHome":"/h","platformFamily":"unix","platformOs":"linux"}}' ;;
    *'"method":"thread/start"'*)
      printf '%s\n' '{"id":'"$id"',"result":{"thread":{"id":"th-1","turns":[]},"model":"fake-model"}}' ;;
    *'"method":"thread/resume"'*)
      printf '%s\n' '{"id":'"$id"',"result":{"thread":{"id":"'"$tid"'","turns":[{"id":"t0","status":"completed","items":[{"type":"userMessage","id":"u1","content":[{"type":"text","text":"earlier question","text_elements":[]}]},{"type":"agentMessage","id":"a1","text":"earlier answer"}]}]},"model":"fake-model"}}' ;;
    *'"method":"thread/list"'*)
      printf '%s\n' '{"id":'"$id"',"result":{"data":[{"id":"th-5","name":null,"preview":"first question","updatedAt":1700000000}],"nextCursor":null}}' ;;
    *'"method":"model/list"'*)
      printf '%s\n' '{"id":'"$id"',"result":{"data":[{"id":"fake-model","model":"fake-model","displayName":"Fake","description":"A fake","hidden":false,"supportedReasoningEfforts":[{"reasoningEffort":"low"},{"reasoningEffort":"high"}]}],"nextCursor":null}}' ;;
    *'"method":"account/rateLimits/read"'*)
      printf '%s\n' '{"id":'"$id"',"result":{"rateLimits":{"primary":{"usedPercent":42,"windowDurationMins":300,"resetsAt":3600},"secondary":null,"planType":"pro"}}}' ;;
    *'"method":"turn/start"'*)
      printf '%s\n' '{"id":'"$id"',"result":{"turn":{"id":"turn-1","items":[],"status":"inProgress"}}}'
      note turn/started '{"threadId":"th-1","turn":{"id":"turn-1","items":[],"status":"inProgress"}}'
      case "$line" in
        *'say hello'*)
          item item/started '{"type":"agentMessage","id":"m1","text":"","phase":"final_answer"}'
          note item/agentMessage/delta '{"threadId":"th-1","turnId":"turn-1","itemId":"m1","delta":"hel"}'
          note item/agentMessage/delta '{"threadId":"th-1","turnId":"turn-1","itemId":"m1","delta":"lo"}'
          item item/completed '{"type":"agentMessage","id":"m1","text":"hello","phase":"final_answer"}'
          finish completed ;;
        *'run ls'*)
          echo ls > scenario.txt
          item item/started '{"type":"commandExecution","id":"c1","command":"/bin/sh -lc \u0027ls\u0027","cwd":"/w","status":"inProgress","commandActions":[],"aggregatedOutput":null,"exitCode":null}'
          printf '%s\n' '{"method":"item/commandExecution/requestApproval","id":0,"params":{"threadId":"th-1","turnId":"turn-1","itemId":"c1","startedAtMs":1,"command":"/bin/sh -lc \u0027ls\u0027","cwd":"/w","reason":"outside the sandbox"}}' ;;
        *'run rm'*)
          echo ls > scenario.txt
          item item/started '{"type":"commandExecution","id":"c1","command":"rm x","cwd":"/w","status":"inProgress","commandActions":[],"aggregatedOutput":null,"exitCode":null}'
          printf '%s\n' '{"method":"item/commandExecution/requestApproval","id":"req-2","params":{"threadId":"th-1","turnId":"turn-1","itemId":"c1","startedAtMs":1,"command":"rm x"}}' ;;
        *'write a.txt'*)
          echo patch > scenario.txt
          item item/started '{"type":"fileChange","id":"f1","status":"inProgress","changes":[{"path":"/w/a.txt","kind":{"type":"add"},"diff":"hi\n"}]}'
          printf '%s\n' '{"method":"item/fileChange/requestApproval","id":7,"params":{"threadId":"th-1","turnId":"turn-1","itemId":"f1","startedAtMs":1,"reason":null,"grantRoot":null}}' ;;
        *'wait forever'*) ;;
        *) finish completed ;;
      esac ;;
    *'"decision":"accept"'*|*'"decision":"decline"'*)
      case "$line" in *'"accept"'*) yes=1 ;; *) yes=0 ;; esac
      if [ "$(cat scenario.txt)" = patch ]; then
        if [ $yes = 1 ]; then st=completed; else st=declined; fi
        item item/completed '{"type":"fileChange","id":"f1","status":"'"$st"'","changes":[{"path":"/w/a.txt","kind":{"type":"add"},"diff":"hi\n"}]}'
      elif [ $yes = 1 ]; then
        item item/completed '{"type":"commandExecution","id":"c1","command":"ls","status":"completed","aggregatedOutput":"files\n","exitCode":0,"commandActions":[]}'
      else
        item item/completed '{"type":"commandExecution","id":"c1","command":"rm x","status":"declined","aggregatedOutput":null,"exitCode":null,"commandActions":[]}'
      fi
      finish completed ;;
    *'"method":"turn/interrupt"'*)
      printf '%s\n' '{"id":'"$id"',"result":{}}'
      finish interrupted ;;
  esac
done
"#;

    #[cfg(unix)]
    #[test]
    fn pictures_go_to_codex_as_files_before_the_text() {
        let dir = temp("pictures");
        let opts = CodexOptions { program: fake_codex(&dir, FAKE), cwd: dir.clone(), ..Default::default() };
        let (session, rx) = start(&opts);
        assert_eq!(next(&rx), Event::Ready { session: "th-1".into(), model: "fake-model".into(), commands: vec![] });
        let pic = Picture { mime: "image/png", bytes: vec![137, 80, 78, 71], width: 1, height: 1 };
        session.send_with_pictures("say hello", &[pic]).unwrap();
        // The turn ran: hello came back.
        loop {
            if matches!(next(&rx), Event::TurnDone { .. }) {
                break;
            }
        }
        let log = std::fs::read_to_string(dir.join("received.log")).unwrap();
        let turn: Value = serde_json::from_str(log.lines().rfind(|l| l.contains("turn/start")).unwrap()).unwrap();
        let input = &turn["params"]["input"];
        assert_eq!(input[0]["type"], "localImage");
        let path = input[0]["path"].as_str().unwrap();
        assert!(path.ends_with(".png") && std::fs::read(path).unwrap() == vec![137, 80, 78, 71], "{path}");
        assert_eq!(input[1], json!({ "type": "text", "text": "say hello", "text_elements": [] }));
        assert!(session.reads_pictures());
        let _ = std::fs::remove_file(path);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_conversation_with_a_program_that_speaks_app_server() {
        let dir = temp("talk");
        let opts = CodexOptions { program: fake_codex(&dir, FAKE), cwd: dir.clone(), extra_args: vec!["--flag".into()], ..Default::default() };
        let (session, rx) = start(&opts);
        // Asked at once, before Codex is up: it all happens, in order.
        session.request_models().unwrap();
        session.request_usage().unwrap();
        session.send("say hello").unwrap();

        assert_eq!(next(&rx), Event::Ready { session: "th-1".into(), model: "fake-model".into(), commands: vec![] });
        assert_eq!(next(&rx), Event::Models(vec![model("fake-model", "Fake", "A fake", &["low", "high"])]));
        assert_eq!(next(&rx), Event::Usage(Usage { plan: Some("pro".into()), limits: vec![Limit { window: "five_hour".into(), used: 0.42, resets_at: Some(3600), status: None }], session_cost_usd: None }));
        assert_eq!(next(&rx), Event::Text("hel".into()));
        assert_eq!(next(&rx), Event::Text("lo".into()));
        assert_eq!(next(&rx), Event::TurnDone { error: None, cost_usd: None, session: Some("th-1".into()) });
        let args = std::fs::read_to_string(dir.join("args.txt")).unwrap();
        assert_eq!(args.lines().collect::<Vec<_>>(), ["app-server", "--flag"]);

        // A command that needs a yes.
        session.send("please run ls").unwrap();
        assert_eq!(next(&rx), Event::ToolStart { id: "c1".into(), name: "Bash".into(), input: json!({ "command": "ls" }) });
        assert_eq!(next(&rx), Event::Permission(Permission { id: "0".into(), tool: "Bash".into(), input: json!({ "command": "ls" }), reason: Some("outside the sandbox".into()) }));
        session.answer("0", &Decision::Allow(None)).unwrap();
        assert_eq!(next(&rx), Event::ToolResult { id: "c1".into(), text: "files\n".into(), error: false });
        assert!(matches!(next(&rx), Event::TurnDone { error: None, .. }));

        // The same with a no, and a string for an id.
        session.send("please run rm").unwrap();
        assert!(matches!(next(&rx), Event::ToolStart { .. }));
        assert!(matches!(next(&rx), Event::Permission(p) if p.id == "req-2"));
        session.answer("req-2", &Decision::Deny("The user said no.".into())).unwrap();
        assert_eq!(next(&rx), Event::ToolResult { id: "c1".into(), text: "Declined.".into(), error: true });
        assert!(matches!(next(&rx), Event::TurnDone { error: None, .. }));

        // A change to a file.
        session.send("please write a.txt").unwrap();
        let Event::ToolStart { name, input, .. } = next(&rx) else { panic!("a tool") };
        assert_eq!((name.as_str(), input["changes"][0]["diff"].as_str()), ("Patch", Some("@@ -0,0 +1,1 @@\n+hi\n")));
        assert!(matches!(next(&rx), Event::Permission(p) if p.id == "7" && p.tool == "Patch" && p.input == input));
        session.answer("7", &Decision::Allow(None)).unwrap();
        assert_eq!(next(&rx), Event::ToolResult { id: "f1".into(), text: "Applied.".into(), error: false });
        assert!(matches!(next(&rx), Event::TurnDone { error: None, .. }));

        // What the program was told: the answers with the ids it asked with, and the settings.
        let log = std::fs::read_to_string(dir.join("received.log")).unwrap();
        for want in [r#""id":0,"#, r#""id":"req-2""#, r#""id":7,"#, r#""decision":"accept""#, r#""decision":"decline""#, r#""method":"initialized""#] {
            assert!(log.contains(want), "{want} in {log}");
        }

        // Settings reach the next turn.
        session.set_mode(MODE_READ_ONLY).unwrap();
        session.set_model(Some("other-model")).unwrap();
        session.set_effort(Some("high")).unwrap();
        assert!(session.set_mode("bogus").is_err());
        session.send("say hello").unwrap();
        assert_eq!(next(&rx), Event::Text("hel".into()));
        assert_eq!(next(&rx), Event::Text("lo".into()));
        assert!(matches!(next(&rx), Event::TurnDone { error: None, .. }));
        let log = std::fs::read_to_string(dir.join("received.log")).unwrap();
        let last = log.lines().rev().find(|l| l.contains(r#""method":"turn/start""#)).unwrap();
        let last: Value = serde_json::from_str(last).unwrap();
        assert_eq!(last["params"]["sandboxPolicy"], json!({ "type": "readOnly" }));
        assert_eq!((&last["params"]["model"], &last["params"]["effort"]), (&json!("other-model"), &json!("high")));

        // The conversations of the project.
        session.request_conversations().unwrap();
        assert_eq!(next(&rx), Event::Conversations(vec![Conversation { id: "th-5".into(), title: "first question".into(), updated: Some(1_700_000_000) }]));

        // Stopping a turn that does not end by itself.
        session.send("wait forever").unwrap();
        session.interrupt().unwrap();
        assert!(matches!(next(&rx), Event::TurnDone { error: Some(e), .. } if e == "Interrupted."));

        // Dropping the session ends the program, and the chat hears it.
        drop(session);
        assert_eq!(next(&rx), Event::Exited);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_resumed_conversation_through_the_program() {
        let dir = temp("resume");
        let opts = CodexOptions { program: fake_codex(&dir, FAKE), cwd: dir.clone(), resume: Resume::Session("th-9".into()), ..Default::default() };
        let (session, rx) = start(&opts);
        assert_eq!(next(&rx), Event::Past(vec![Past::User("earlier question".into()), Past::Assistant("earlier answer".into())]));
        assert_eq!(next(&rx), Event::Ready { session: "th-9".into(), model: "fake-model".into(), commands: vec![] });
        let log = std::fs::read_to_string(dir.join("received.log")).unwrap();
        assert!(log.contains(r#""method":"thread/resume""#) && log.contains(r#""threadId":"th-9""#) && !log.contains("thread/start"), "{log}");
        drop(session);
        assert_eq!(next(&rx), Event::Exited);

        let _ = std::fs::remove_dir_all(&dir);

        // The newest of the project.
        let dir = temp("continue");
        let opts = CodexOptions { program: fake_codex(&dir, FAKE), cwd: dir.clone(), resume: Resume::Continue, ..Default::default() };
        let (session, rx) = start(&opts);
        assert!(matches!(next(&rx), Event::Past(_)));
        assert!(matches!(next(&rx), Event::Ready { session, .. } if session == "th-5"));
        drop(session);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_program_that_dies_at_the_start_says_why() {
        let dir = temp("dies");
        let opts = CodexOptions { program: fake_codex(&dir, "echo 'Not logged in. Run codex login.' >&2\nexit 3\n"), cwd: dir.clone(), ..Default::default() };
        let (_session, rx) = start(&opts);
        assert_eq!(next(&rx), Event::Failed("Not logged in. Run codex login.".into()));
        assert_eq!(next(&rx), Event::Exited);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_program_that_leaves_quietly_before_it_is_ready_has_still_failed() {
        let dir = temp("quiet");
        let opts = CodexOptions { program: fake_codex(&dir, "exit 0\n"), cwd: dir.clone(), ..Default::default() };
        let (_session, rx) = start(&opts);
        assert_eq!(next(&rx), Event::Failed("Codex stopped unexpectedly.".into()));
        assert_eq!(next(&rx), Event::Exited);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_thread_that_cannot_start_is_reported_once_and_the_program_is_stopped() {
        let dir = temp("nothread");
        let script = r#"while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*) printf '%s\n' '{"id":'"$id"',"result":{}}' ;;
    *'"method":"thread/start"'*) printf '%s\n' '{"id":'"$id"',"error":{"code":-32000,"message":"Not signed in. Run codex login."}}' ;;
  esac
done
"#;
        let opts = CodexOptions { program: fake_codex(&dir, script), cwd: dir.clone(), ..Default::default() };
        let (session, rx) = start(&opts);
        assert_eq!(next(&rx), Event::Failed("Not signed in. Run codex login.".into()));
        assert_eq!(next(&rx), Event::Exited, "the program was stopped, and no second Failed");
        drop(session);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_missing_program_is_an_error_not_a_hang() {
        let opts = CodexOptions { program: PathBuf::from("/nonexistent/codex"), cwd: std::env::temp_dir(), ..Default::default() };
        assert!(CodexSession::start(&opts, |_| {}).is_err());
    }

    /// Talks to the real Codex, which costs a little of its quota: run it with
    /// `cargo test -p mojipad-core --lib real_codex -- --ignored --nocapture`.
    ///
    /// One tiny turn in a folder of its own, at low effort and read-only.
    #[ignore = "calls the real Codex and spends some of its quota"]
    #[test]
    fn real_codex_answers_a_tiny_question() {
        let program = crate::servers::which("codex").expect("codex is installed");
        let dir = std::env::temp_dir().join(format!("mojipad-real-codex-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (tx, rx) = mpsc::channel();
        let opts = CodexOptions { program, cwd: dir.clone(), mode: Some(MODE_READ_ONLY.into()), effort: Some("low".into()), ..Default::default() };
        let session = CodexSession::start(&opts, move |e| {
            let _ = tx.send(e);
        })
        .unwrap();
        session.request_models().unwrap();
        session.request_usage().unwrap();
        session.request_conversations().unwrap();
        session.send("Reply with the single word ok.").unwrap();
        let (mut models, mut usage, mut conversations, mut ready, mut text) = (false, false, false, false, String::new());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(180);
        while std::time::Instant::now() < deadline {
            let Ok(e) = rx.recv_timeout(std::time::Duration::from_secs(60)) else { break };
            eprintln!("EVENT {e:?}");
            match e {
                Event::Ready { session: id, .. } => ready = !id.is_empty(),
                Event::Models(m) => models = !m.is_empty(),
                Event::Usage(_) => usage = true,
                Event::Conversations(_) => conversations = true,
                Event::Text(t) => text.push_str(&t),
                Event::TurnDone { error, .. } => {
                    assert_eq!(error, None);
                    assert!(text.to_lowercase().contains("ok"), "the reply: {text:?}");
                    assert!(ready && models && usage && conversations, "ready {ready}, models {models}, usage {usage}, conversations {conversations}");
                    drop(session);
                    let _ = std::fs::remove_dir_all(&dir);
                    return;
                }
                Event::Failed(why) => panic!("failed: {why}"),
                _ => {}
            }
        }
        panic!("the turn did not end");
    }
}
