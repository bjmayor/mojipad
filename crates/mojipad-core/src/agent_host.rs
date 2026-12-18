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

use crate::ai::image::Picture;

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
    /// The models it can run.
    Models(Vec<ModelInfo>),
    /// The account's plan and limits.
    Usage(Usage),
    /// Limits that just changed (after a turn, or when one is nearly used up).
    Limits(Vec<Limit>),
    /// A request to the model failed in a way that will be tried again by the agent
    /// itself: which try is next, out of how many, and how long it waits first.
    Retrying { attempt: u32, max: u32, delay_ms: u64 },
    /// The slash commands (and skills) the agent offers, with what they do.
    Commands(Vec<SlashCommand>),
    /// Of those, the ones that only work in a terminal (they open a screen of their own).
    TerminalCommands(Vec<String>),
    /// The effort level the next message runs at (`None`: the agent says none applies).
    Effort(Option<String>),
    /// The earlier conversations of this project, newest first.
    Conversations(Vec<Conversation>),
    /// What was said earlier in the conversation this session continues, oldest first.
    Past(Vec<Past>),
    /// The turn is over. `error` is set when it ended badly.
    TurnDone { error: Option<String>, cost_usd: Option<f64>, session: Option<String> },
    /// Something went wrong outside a turn: the program could not start or died.
    Failed(String),
    /// The program exited.
    Exited,
}

/// A model an agent can run.
#[derive(Clone, Debug, PartialEq)]
pub struct ModelInfo {
    /// What to pass to select it.
    pub value: String,
    pub name: String,
    pub description: String,
    /// The effort levels it supports, low to high; empty when it has none.
    pub efforts: Vec<String>,
}

/// How much of a usage limit is spent.
#[derive(Clone, Debug, PartialEq)]
pub struct Limit {
    /// `five_hour`, `seven_day`, `seven_day_opus` …
    pub window: String,
    /// 0 to 1 (1 and over: used up).
    pub used: f64,
    /// When it resets, in Unix seconds.
    pub resets_at: Option<i64>,
    /// `allowed`, `allowed_warning` or `rejected`, when the agent says.
    pub status: Option<String>,
}

/// The account's plan and limits, and what this session has cost.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Usage {
    pub plan: Option<String>,
    pub limits: Vec<Limit>,
    pub session_cost_usd: Option<f64>,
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

/// A slash command or skill, for the menu typing `/` opens.
#[derive(Clone, Debug, PartialEq)]
pub struct SlashCommand {
    /// Without the slash.
    pub name: String,
    pub description: String,
    /// What it takes, e.g. `<file>` (empty: nothing).
    pub hint: String,
}

/// An earlier conversation, for the history list.
#[derive(Clone, Debug, PartialEq)]
pub struct Conversation {
    /// What to pass to [`Resume::Session`] to continue it.
    pub id: String,
    /// Its first question, or the title the agent gave it.
    pub title: String,
    /// When it was last used, in Unix seconds.
    pub updated: Option<i64>,
}

/// One thing said earlier in a conversation, as the chat shows it when the
/// conversation is continued.
#[derive(Clone, Debug, PartialEq)]
pub enum Past {
    User(String),
    Assistant(String),
    /// It thought here (the reasoning itself is not kept).
    Thought,
    Tool { id: String, name: String, input: Value, output: Option<String>, error: bool },
}

/// A running agent, whatever program is behind it: the chat only needs this.
/// Everything the agent says comes back as [`Event`]s to the callback the
/// session was started with, on a thread of its own; these calls return at
/// once. Dropping the session stops the program.
pub trait AgentSession: Send {
    /// Say something; the turn's events follow, ending with [`Event::TurnDone`].
    fn send(&self, text: &str) -> io::Result<()>;
    /// Answer an [`Event::Permission`].
    fn answer(&self, id: &str, decision: &Decision) -> io::Result<()>;
    /// Stop the turn that is running.
    fn interrupt(&self) -> io::Result<()>;
    /// Ask for the models: answered as [`Event::Models`].
    fn request_models(&self) -> io::Result<()>;
    /// Ask for the plan and limits: answered as [`Event::Usage`].
    fn request_usage(&self) -> io::Result<()>;
    /// Use this model from the next message on (`None`: the agent's default).
    fn set_model(&self, model: Option<&str>) -> io::Result<()>;
    /// Use this effort level from the next message on (`None`: the default).
    /// Agents that can't change it mid-session say so with an error.
    fn set_effort(&self, effort: Option<&str>) -> io::Result<()>;
    /// Use this permission mode, one of the agent's own ids (see
    /// [`PERMISSION_FULL_ACCESS`] for the one every agent has).
    fn set_mode(&self, mode: &str) -> io::Result<()>;
    /// Say something with pictures attached. Agents that cannot read pictures
    /// ([`AgentSession::reads_pictures`]) refuse with an error.
    fn send_with_pictures(&self, text: &str, pictures: &[Picture]) -> io::Result<()> {
        if pictures.is_empty() { self.send(text) } else { Err(io::Error::new(io::ErrorKind::Unsupported, "this agent cannot read pictures")) }
    }
    /// Whether it can read pictures.
    fn reads_pictures(&self) -> bool {
        false
    }
    /// Ask which effort level applies now: answered as [`Event::Effort`]. Worth
    /// asking again after a turn, since the user can change it with `/effort`.
    fn request_effort(&self) -> io::Result<()> {
        Ok(())
    }
    /// Ask for the project's earlier conversations: answered as
    /// [`Event::Conversations`]. Only for agents that keep their history in
    /// their own program; the others' are read from disk (see `claude_history`).
    fn request_conversations(&self) -> io::Result<()> {
        Ok(())
    }
}

/// Start a program. Linux refuses to run a file that some process still has open for
/// writing ("text file busy"), which happens for a moment when another thread has just
/// written a script and a fork of its own briefly holds the file: that passes, so try again.
pub(crate) fn spawn_child(cmd: &mut Command) -> io::Result<Child> {
    let mut tries = 0;
    loop {
        match cmd.spawn() {
            Err(e) if e.kind() == io::ErrorKind::ExecutableFileBusy && tries < 20 => {
                tries += 1;
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
            other => return other,
        }
    }
}

/// The id of the mode that never asks, for every agent. The chat only enters
/// it after the user confirmed.
pub const PERMISSION_FULL_ACCESS: &str = "full-access";

// ---------------------------------------------------------------------
// Times

/// `16:22`: a Unix time on this computer's clock.
pub fn clock_label(unix: i64) -> String {
    jiff::Timestamp::from_second(unix).map(|t| t.to_zoned(jiff::tz::TimeZone::system()).strftime("%H:%M").to_string()).unwrap_or_default()
}

/// How long until `resets_at`: (days, hours, minutes), all zero once it has passed.
pub fn time_until(resets_at: i64, now: i64) -> (i64, i64, i64) {
    let left = (resets_at - now).max(0);
    (left / 86_400, left % 86_400 / 3600, left % 3600 / 60)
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
    serde_json::from_str::<Value>(line).map(|v| parse_claude_value(&v)).unwrap_or_default()
}

/// [`parse_claude_line`] for a line that is already JSON.
pub fn parse_claude_value(v: &Value) -> Vec<Event> {
    let kind = v.get("type").and_then(Value::as_str).unwrap_or("");
    let sub_agent = v.get("parent_tool_use_id").is_some_and(|p| !p.is_null());
    match kind {
        "system" if v.get("subtype").and_then(Value::as_str) == Some("init") => {
            let mut events = vec![Event::Ready {
                session: str_of(v, "session_id"),
                model: str_of(v, "model"),
                commands: v.get("slash_commands").and_then(Value::as_array).map(|a| a.iter().filter_map(|c| c.as_str().map(String::from)).collect()).unwrap_or_default(),
            }];
            if let Some(a) = v.get("terminal_slash_commands").and_then(Value::as_array) {
                events.push(Event::TerminalCommands(a.iter().filter_map(|c| c.as_str().map(String::from)).collect()));
            }
            events
        }
        "system" if v.get("subtype").and_then(Value::as_str) == Some("api_retry") => vec![Event::Retrying {
            attempt: v["attempt"].as_u64().unwrap_or(1) as u32,
            max: v["max_retries"].as_u64().unwrap_or(0) as u32,
            delay_ms: v["retry_delay_ms"].as_u64().unwrap_or(0),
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
            let text = str_of(v, "result");
            vec![Event::TurnDone {
                error: failed.then(|| if text.is_empty() { str_of(v, "subtype") } else { text }),
                cost_usd: v["total_cost_usd"].as_f64(),
                session: v.get("session_id").and_then(Value::as_str).map(String::from),
            }]
        }
        "control_request" if v["request"]["subtype"] == "can_use_tool" => {
            let r = &v["request"];
            vec![Event::Permission(Permission {
                id: str_of(v, "request_id"),
                tool: str_of(r, "tool_name"),
                input: r["input"].clone(),
                reason: r.get("decision_reason").and_then(Value::as_str).filter(|s| !s.is_empty()).map(String::from),
            })]
        }
        "control_cancel_request" => vec![Event::PermissionCancelled(str_of(v, "request_id"))],
        "rate_limit_event" => {
            let limits = limits_of_event(&v["rate_limit_info"]);
            if limits.is_empty() { Vec::new() } else { vec![Event::Limits(limits)] }
        }
        _ => Vec::new(),
    }
}

/// The limits in a `rate_limit_event`: one per window it lists, else the one it is about.
fn limits_of_event(info: &Value) -> Vec<Limit> {
    let one = |window: &str, v: &Value| {
        v["utilization"].as_f64().map(|used| Limit { window: window.into(), used, resets_at: v["resetsAt"].as_i64(), status: v["status"].as_str().map(String::from) })
    };
    if let Some(windows) = info["unifiedWindows"].as_object() {
        let limits: Vec<Limit> = windows.iter().filter_map(|(name, v)| one(name, v)).collect();
        if !limits.is_empty() {
            return limits;
        }
    }
    one(info["rateLimitType"].as_str().unwrap_or("limit"), info).into_iter().collect()
}

/// What a control request of ours was for, to read its answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Asked {
    Models,
    Usage,
    /// The settings in force: what the effort level is now.
    Settings,
    /// The start-up handshake: the commands it offers.
    Initialize,
}

/// The events in Claude Code's answer to one of our control requests.
pub fn parse_claude_answer(asked: Asked, v: &Value) -> Vec<Event> {
    let body = &v["response"]["response"];
    match asked {
        Asked::Models => {
            let models: Vec<ModelInfo> = body["models"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|m| ModelInfo {
                    value: str_of(m, "value"),
                    name: m["displayName"].as_str().or(m["value"].as_str()).unwrap_or("").into(),
                    description: str_of(m, "description"),
                    efforts: m["supportedEffortLevels"].as_array().map(|a| a.iter().filter_map(|e| e.as_str().map(String::from)).collect()).unwrap_or_default(),
                })
                .filter(|m| !m.value.is_empty())
                .collect();
            vec![Event::Models(models)]
        }
        Asked::Settings => vec![Event::Effort(body["applied"]["effort"].as_str().map(String::from))],
        Asked::Initialize => {
            let commands: Vec<SlashCommand> = body["commands"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|c| SlashCommand { name: str_of(c, "name"), description: str_of(c, "description"), hint: str_of(c, "argumentHint") })
                .filter(|c| !c.name.is_empty())
                .collect();
            if commands.is_empty() { Vec::new() } else { vec![Event::Commands(commands)] }
        }
        Asked::Usage => {
            // Here a limit is a percentage, and its reset time is a date.
            let limits = body["rate_limits"]
                .as_object()
                .into_iter()
                .flatten()
                .filter_map(|(name, l)| {
                    l["utilization"].as_f64().map(|pct| Limit { window: name.clone(), used: pct / 100.0, resets_at: l["resets_at"].as_str().and_then(parse_utc), status: None })
                })
                .collect();
            vec![Event::Usage(Usage { plan: body["subscription_type"].as_str().map(String::from), limits, session_cost_usd: body["session"]["total_cost_usd"].as_f64() })]
        }
    }
}

/// `2026-12-20T07:00:00.000Z` as Unix seconds.
pub fn parse_utc(s: &str) -> Option<i64> {
    let (date, time) = s.trim_end_matches('Z').split_once('T')?;
    let mut d = date.split('-').map(|p| p.parse::<i64>().ok());
    let (y, m, day) = (d.next()??, d.next()??, d.next()??);
    let mut t = time.split(['.', '+']).next()?.split(':').map(|p| p.parse::<i64>().ok());
    let (h, min, sec) = (t.next()??, t.next()??, t.next()??);
    // Days since 1970-01-01 (Howard Hinnant's civil-date algorithm).
    let (y, m) = if m <= 2 { (y - 1, m + 9) } else { (y, m - 3) };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * m + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some((era * 146_097 + doe - 719_468) * 86_400 + h * 3600 + min * 60 + sec)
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
    claude_user_message_with(text, &[])
}

/// The same with pictures: each is an image block before the text.
pub fn claude_user_message_with(text: &str, pictures: &[Picture]) -> String {
    let mut content: Vec<Value> = pictures
        .iter()
        .map(|p| json!({ "type": "image", "source": { "type": "base64", "media_type": p.mime, "data": p.base64() } }))
        .collect();
    content.push(json!({ "type": "text", "text": text }));
    json!({
        "type": "user",
        "message": { "role": "user", "content": content },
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

/// A control request with no more than a kind: `list_models`, `get_usage` …
pub fn claude_control(request_id: &str, subtype: &str, extra: Value) -> String {
    let mut request = json!({ "subtype": subtype });
    if let (Some(o), Some(e)) = (request.as_object_mut(), extra.as_object()) {
        o.extend(e.clone());
    }
    json!({ "type": "control_request", "request_id": request_id, "request": request }).to_string()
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
    /// Our control requests that wait for an answer, by id.
    pending: Arc<Mutex<HashMap<String, Asked>>>,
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
        let mut child = spawn_child(&mut cmd)?;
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
        let pending: Arc<Mutex<HashMap<String, Asked>>> = Arc::default();
        let (reader_child, reader_asked, reader_pending) = (child.clone(), asked.clone(), pending.clone());
        std::thread::Builder::new().name("claude-events".into()).spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                let Ok(value) = serde_json::from_str::<Value>(&line) else { continue };
                let events = if value["type"] == "control_response" {
                    let id = value["response"]["request_id"].as_str().unwrap_or("");
                    let asked = reader_pending.lock().ok().and_then(|mut p| p.remove(id));
                    asked.map(|a| parse_claude_answer(a, &value)).unwrap_or_default()
                } else {
                    parse_claude_value(&value)
                };
                for event in events {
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
        let session = ClaudeSession { stdin: Mutex::new(stdin), child, asked, pending, requests: AtomicU64::new(0) };
        // As the SDK does first: the commands it offers come back before any message.
        let _ = session.control("initialize", json!({}), Some(Asked::Initialize));
        Ok(session)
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

    /// Say something with pictures attached.
    pub fn send_with_pictures(&self, text: &str, pictures: &[Picture]) -> io::Result<()> {
        self.write_line(&claude_user_message_with(text, pictures))
    }

    /// Answer a [`Permission`] it asked.
    pub fn answer(&self, id: &str, decision: &Decision) -> io::Result<()> {
        let asked = self.asked.lock().ok().and_then(|mut a| a.remove(id)).unwrap_or(Value::Null);
        self.write_line(&claude_permission_reply(id, decision, &asked))
    }

    fn next_id(&self) -> String {
        format!("mojipad-{}", self.requests.fetch_add(1, Ordering::Relaxed) + 1)
    }

    /// Stop what it is doing; the turn ends with an error result.
    pub fn interrupt(&self) -> io::Result<()> {
        self.write_line(&claude_interrupt(&self.next_id()))
    }

    fn control(&self, subtype: &str, extra: Value, asked: Option<Asked>) -> io::Result<()> {
        let id = self.next_id();
        if let (Some(a), Ok(mut p)) = (asked, self.pending.lock()) {
            p.insert(id.clone(), a);
        }
        self.write_line(&claude_control(&id, subtype, extra))
    }

    /// Ask for the models it can run: answered as [`Event::Models`].
    pub fn request_models(&self) -> io::Result<()> {
        self.control("list_models", json!({}), Some(Asked::Models))
    }

    /// Ask for the plan and limits: answered as [`Event::Usage`].
    pub fn request_usage(&self) -> io::Result<()> {
        self.control("get_usage", json!({}), Some(Asked::Usage))
    }

    /// Ask which effort level applies now: answered as [`Event::Effort`].
    pub fn request_effort(&self) -> io::Result<()> {
        self.control("get_settings", json!({}), Some(Asked::Settings))
    }

    /// Change the effort level for the next message on, in the running
    /// session (`None`: back to the model's default). Earlier turns are untouched.
    pub fn set_effort(&self, effort: Option<&str>) -> io::Result<()> {
        self.control("apply_flag_settings", json!({ "settings": { "effortLevel": effort } }), None)?;
        // Say what it ended up as (a level the model lacks is lowered).
        self.request_effort()
    }

    /// Switch the model from the next message on (`None`: the default).
    pub fn set_model(&self, model: Option<&str>) -> io::Result<()> {
        self.control("set_model", json!({ "model": model }), None)
    }

    /// `default`, `acceptEdits`, `plan` or `bypassPermissions`.
    pub fn set_permission_mode(&self, mode: &str) -> io::Result<()> {
        self.control("set_permission_mode", json!({ "mode": mode }), None)
    }
}

impl AgentSession for ClaudeSession {
    fn send(&self, text: &str) -> io::Result<()> {
        ClaudeSession::send(self, text)
    }
    fn send_with_pictures(&self, text: &str, pictures: &[Picture]) -> io::Result<()> {
        ClaudeSession::send_with_pictures(self, text, pictures)
    }
    fn reads_pictures(&self) -> bool {
        true
    }
    fn answer(&self, id: &str, decision: &Decision) -> io::Result<()> {
        ClaudeSession::answer(self, id, decision)
    }
    fn interrupt(&self) -> io::Result<()> {
        ClaudeSession::interrupt(self)
    }
    fn request_models(&self) -> io::Result<()> {
        ClaudeSession::request_models(self)
    }
    fn request_effort(&self) -> io::Result<()> {
        ClaudeSession::request_effort(self)
    }
    fn request_usage(&self) -> io::Result<()> {
        ClaudeSession::request_usage(self)
    }
    fn set_model(&self, model: Option<&str>) -> io::Result<()> {
        ClaudeSession::set_model(self, model)
    }
    fn set_effort(&self, effort: Option<&str>) -> io::Result<()> {
        ClaudeSession::set_effort(self, effort)
    }
    fn set_mode(&self, mode: &str) -> io::Result<()> {
        // Claude Code's own name for it.
        let mode = if mode == PERMISSION_FULL_ACCESS { "bypassPermissions" } else { mode };
        ClaudeSession::set_permission_mode(self, mode)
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
    fn the_settings_answer_says_which_effort_applies() {
        let v: Value = serde_json::from_str(r#"{"type":"control_response","response":{"subtype":"success","request_id":"m-1","response":{"applied":{"effort":"high","model":"claude-x"}}}}"#).unwrap();
        assert_eq!(parse_claude_answer(Asked::Settings, &v), vec![Event::Effort(Some("high".into()))]);
        let none: Value = serde_json::from_str(r#"{"type":"control_response","response":{"subtype":"success","request_id":"m-1","response":{"applied":{"effort":null}}}}"#).unwrap();
        assert_eq!(parse_claude_answer(Asked::Settings, &none), vec![Event::Effort(None)]);
    }

    #[test]
    fn the_handshake_lists_the_commands_with_what_they_do() {
        let v: Value = serde_json::from_str(r#"{"type":"control_response","response":{"subtype":"success","request_id":"m-1","response":{"commands":[
            {"name":"effort","description":"Set effort level","argumentHint":"<low|high>"},{"name":"context","description":"Show usage","argumentHint":""},{"name":"","description":"x"}]}}}"#).unwrap();
        assert_eq!(
            parse_claude_answer(Asked::Initialize, &v),
            vec![Event::Commands(vec![
                SlashCommand { name: "effort".into(), description: "Set effort level".into(), hint: "<low|high>".into() },
                SlashCommand { name: "context".into(), description: "Show usage".into(), hint: String::new() },
            ])]
        );
    }

    #[test]
    fn init_names_the_commands_that_only_work_in_a_terminal() {
        let events = parse_claude_line(r#"{"type":"system","subtype":"init","session_id":"s","model":"m","slash_commands":["doctor","effort"],"terminal_slash_commands":["doctor","color"]}"#);
        assert_eq!(events[1], Event::TerminalCommands(vec!["doctor".into(), "color".into()]));
    }

    #[test]
    fn pictures_go_before_the_text_as_image_blocks() {
        let pic = Picture { mime: "image/png", bytes: vec![1, 2, 3], width: 1, height: 1 };
        let v: Value = serde_json::from_str(&claude_user_message_with("what is this?", &[pic])).unwrap();
        let content = &v["message"]["content"];
        assert_eq!(content[0]["type"], "image");
        assert_eq!(content[0]["source"], json!({ "type": "base64", "media_type": "image/png", "data": "AQID" }));
        assert_eq!(content[1], json!({ "type": "text", "text": "what is this?" }));
        assert_eq!(claude_user_message("hi"), claude_user_message_with("hi", &[]));
    }

    #[test]
    fn the_agents_own_retry_of_a_failed_request_is_reported() {
        let line = r#"{"type":"system","subtype":"api_retry","attempt":2,"max_retries":10,"retry_delay_ms":4000,"error_status":529,"error":"overloaded","uuid":"u","session_id":"s"}"#;
        assert_eq!(one(line), Event::Retrying { attempt: 2, max: 10, delay_ms: 4000 });
    }

    #[test]
    fn changing_the_effort_is_a_flag_setting() {
        let line = claude_control("m-2", "apply_flag_settings", json!({ "settings": { "effortLevel": "low" } }));
        let v: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(v["request"]["subtype"], "apply_flag_settings");
        assert_eq!(v["request"]["settings"]["effortLevel"], "low");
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
    *'"initialize"'*)
      id=$(printf '%s' "$line" | sed 's/.*"request_id":"\([^"]*\)".*/\1/')
      echo '{"type":"control_response","response":{"subtype":"success","request_id":"'"$id"'","response":{"commands":[{"name":"compact","description":"Free up context","argumentHint":"<how>"}]}}}' ;;
    *'"list_models"'*)
      id=$(printf '%s' "$line" | sed 's/.*"request_id":"\([^"]*\)".*/\1/')
      echo '{"type":"control_response","response":{"subtype":"success","request_id":"'"$id"'","response":{"models":[{"value":"sonnet","displayName":"Sonnet","description":"Efficient","supportedEffortLevels":["low","high"]}]}}}' ;;
    *'"get_usage"'*)
      id=$(printf '%s' "$line" | sed 's/.*"request_id":"\([^"]*\)".*/\1/')
      echo '{"type":"control_response","response":{"subtype":"success","request_id":"'"$id"'","response":{"subscription_type":"pro","session":{"total_cost_usd":0.25},"rate_limits":{"five_hour":{"utilization":42,"resets_at":"1970-01-01T01:00:00Z"}}}}}' ;;
    *'"set_model"'*|*'"set_permission_mode"'*)
      printf '%s\n' "$line" >> settings.log ;;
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
        // The handshake it was sent first: what the commands do.
        assert_eq!(next(&rx), Event::Commands(vec![SlashCommand { name: "compact".into(), description: "Free up context".into(), hint: "<how>".into() }]));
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

        // Models, limits and the settings we can change.
        session.request_models().unwrap();
        assert_eq!(next(&rx), Event::Models(vec![ModelInfo { value: "sonnet".into(), name: "Sonnet".into(), description: "Efficient".into(), efforts: vec!["low".into(), "high".into()] }]));
        session.request_usage().unwrap();
        assert_eq!(
            next(&rx),
            Event::Usage(Usage { plan: Some("pro".into()), limits: vec![Limit { window: "five_hour".into(), used: 0.42, resets_at: Some(3600), status: None }], session_cost_usd: Some(0.25) })
        );
        session.set_model(Some("haiku")).unwrap();
        session.set_permission_mode("acceptEdits").unwrap();
        session.send("hi again").unwrap();
        assert_eq!(next(&rx), Event::Text("hello".into()), "the program is still talking after the settings");
        assert!(matches!(next(&rx), Event::TurnDone { error: None, .. }));
        let log = std::fs::read_to_string(dir.join("settings.log")).unwrap();
        assert!(log.contains(r#""subtype":"set_model""#) && log.contains(r#""model":"haiku""#), "{log}");
        assert!(log.contains(r#""subtype":"set_permission_mode""#) && log.contains(r#""mode":"acceptEdits""#), "{log}");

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
    fn a_rate_limit_event_gives_each_window_as_a_fraction() {
        let one_window = r#"{"type":"rate_limit_event","rate_limit_info":{"status":"allowed_warning","resetsAt":1797750000,"rateLimitType":"seven_day","utilization":0.98,"surpassedThreshold":0.75,"unifiedWindows":{"seven_day":{"utilization":0.98,"resetsAt":1797750000,"status":"allowed_warning"}}}}"#;
        assert_eq!(one(one_window), Event::Limits(vec![Limit { window: "seven_day".into(), used: 0.98, resets_at: Some(1_797_750_000), status: Some("allowed_warning".into()) }]));
        // Without a list of windows, the one the event is about.
        let plain = r#"{"type":"rate_limit_event","rate_limit_info":{"status":"allowed","rateLimitType":"five_hour","utilization":0.4,"resetsAt":5}}"#;
        assert_eq!(one(plain), Event::Limits(vec![Limit { window: "five_hour".into(), used: 0.4, resets_at: Some(5), status: Some("allowed".into()) }]));
        // Nothing to show when it carries no number.
        assert!(parse_claude_line(r#"{"type":"rate_limit_event","rate_limit_info":{"status":"allowed"}}"#).is_empty());
    }

    #[test]
    fn the_models_it_lists_keep_their_names_and_efforts() {
        let answer: Value = serde_json::from_str(r#"{"type":"control_response","response":{"subtype":"success","request_id":"x","response":{"models":[
            {"value":"default","displayName":"Default (recommended)","description":"Opus · everyday","supportedEffortLevels":["low","high","max"]},
            {"value":"haiku","description":"Fast"},
            {"displayName":"no value"}]}}}"#).unwrap();
        assert_eq!(
            parse_claude_answer(Asked::Models, &answer),
            vec![Event::Models(vec![
                ModelInfo { value: "default".into(), name: "Default (recommended)".into(), description: "Opus · everyday".into(), efforts: vec!["low".into(), "high".into(), "max".into()] },
                ModelInfo { value: "haiku".into(), name: "haiku".into(), description: "Fast".into(), efforts: vec![] },
            ])]
        );
    }

    #[test]
    fn usage_comes_in_percent_and_dates_and_is_kept_as_fractions_and_seconds() {
        let answer: Value = serde_json::from_str(r#"{"type":"control_response","response":{"subtype":"success","request_id":"y","response":{
            "session":{"total_cost_usd":0.5},"subscription_type":"max","rate_limits_available":true,
            "rate_limits":{"seven_day":{"utilization":98,"resets_at":"2026-12-20T07:00:00.000Z"},"five_hour":{"utilization":null,"resets_at":null}}}}}"#).unwrap();
        let Event::Usage(u) = parse_claude_answer(Asked::Usage, &answer).remove(0) else { panic!("usage") };
        assert_eq!(u.plan.as_deref(), Some("max"));
        assert_eq!(u.session_cost_usd, Some(0.5));
        // A window with no number is left out; the date is 2026-12-20 07:00 UTC.
        assert_eq!(u.limits, vec![Limit { window: "seven_day".into(), used: 0.98, resets_at: Some(1_797_750_000), status: None }]);
        // Before any request was made the limits are null.
        let early: Value = serde_json::from_str(r#"{"response":{"response":{"subscription_type":"max","rate_limits":null}}}"#).unwrap();
        let Event::Usage(u) = parse_claude_answer(Asked::Usage, &early).remove(0) else { panic!("usage") };
        assert!(u.limits.is_empty() && u.plan.as_deref() == Some("max"));
    }

    #[test]
    fn the_time_until_a_reset_is_split_into_days_hours_minutes() {
        assert_eq!(time_until(1_000_000 + 86_400 + 2 * 3600 + 5 * 60 + 59, 1_000_000), (1, 2, 5));
        assert_eq!(time_until(1_000_030, 1_000_000), (0, 0, 0));
        assert_eq!(time_until(5, 1_000_000), (0, 0, 0), "already past");
        assert_eq!(clock_label(0).len(), 5, "HH:MM");
    }

    #[test]
    fn dates_become_unix_seconds() {
        assert_eq!(parse_utc("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse_utc("2026-12-20T07:00:00.000Z"), Some(1_797_750_000));
        assert_eq!(parse_utc("2024-02-29T12:30:15Z"), Some(1_709_209_815));
        assert_eq!(parse_utc("not a date"), None);
        assert_eq!(parse_utc("2026-13"), None);
    }

    #[test]
    fn the_control_requests_have_the_shapes_claude_code_expects() {
        let m: Value = serde_json::from_str(&claude_control("a", "set_model", json!({ "model": "haiku" }))).unwrap();
        assert_eq!(m, json!({ "type": "control_request", "request_id": "a", "request": { "subtype": "set_model", "model": "haiku" } }));
        let none: Value = serde_json::from_str(&claude_control("b", "list_models", json!({}))).unwrap();
        assert_eq!(none["request"], json!({ "subtype": "list_models" }));
    }

    #[test]
    fn every_message_we_send_is_one_line() {
        for line in [claude_user_message("two\nlines"), claude_interrupt("i"), claude_permission_reply("r", &Decision::Deny("a\nb".into()), &json!({}))] {
            assert!(!line.contains('\n'), "{line}");
        }
    }
}
