//! Any Agent Client Protocol (ACP) agent as a chat backend: run the agent's own
//! program, talk JSON-RPC 2.0 to it over its stdin and stdout (one JSON object
//! per line), and report what it does as the same [`Event`]s Claude Code and
//! Codex give. Nothing here draws anything. The protocol is at
//! <https://agentclientprotocol.com>.
//!
//! The first agent is DeepSeek Harness, started as `dsh --profile acp` (see
//! [`dsh_options`]). What its server does, as far as the chat needs to know:
//!
//! - Its tools arrive as `kind: "other"` calls titled with the tool's own name
//!   (`bash`, `write`, `edit`, `apply_patch` …) and the tool's arguments as
//!   `rawInput`, so they are mapped by name, to the shapes Claude Code's tools have.
//! - It asks permission only when a tool escalates out of its sandbox (a
//!   command that needs more than the workspace), with `allow-once` and
//!   `reject-once`. How much it asks is set when it starts, not by a session
//!   mode: see [`dsh_full_access`].
//! - It reports the context window's fill (`usage_update`), not money or limits.
//! - It does not replay a conversation it resumes, and its list holds every
//!   session it ever opened (empty ones too), with no title and no date.
//! - Picking a model of one provider leaves only that provider's models on offer,
//!   and the effort starts over at the model's default.
//! - It reads pictures only when its profile's model does: the handshake says.

use std::collections::{HashMap, VecDeque};
use std::io::{self, BufRead as _, BufReader, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard};

use serde_json::{Value, json};

use crate::agent_host::{AgentSession, Conversation, Decision, Event, Limit, ModelInfo, PERMISSION_FULL_ACCESS, Past, Permission, Resume, SlashCommand, Usage, parse_utc};
use crate::ai::image::Picture;

/// How many conversations the list holds, and how many pages we ask for it.
const LIST_MAX: usize = 40;
const LIST_PAGES: u32 = 5;
/// How many things of one replayed conversation are kept (the latest ones).
const PAST_MAX: usize = 300;
/// A replayed tool's output is cut to this many characters.
const OUTPUT_MAX: usize = 4000;

// ---------------------------------------------------------------------
// DeepSeek Harness

/// Where the macOS app keeps its command line, for when `dsh` is not on `PATH`.
pub const DSH_APP_CLI: &str = "/Applications/DeepSeek Harness.app/Contents/Resources/runtime/cli/bin/dsh";

/// The one environment variable that decides how much `dsh --profile acp` may
/// do without asking: `read-only`, `workspace-write` (the default: it asks
/// only when a command needs more than the project folder) or `danger-full-access`.
pub const DSH_PERMISSION_ENV: &str = "DSH_PERMISSION_MODE";

/// `dsh`: `which` finds it on `PATH`, `extra` are the other places it may be.
pub fn find_dsh(which: impl Fn(&str) -> Option<PathBuf>, extra: &[PathBuf]) -> Option<PathBuf> {
    which("dsh").or_else(|| extra.iter().find(|p| p.is_file()).cloned())
}

/// DeepSeek Harness's command line on this computer, if it is installed.
pub fn dsh_program() -> Option<PathBuf> {
    find_dsh(crate::servers::which, &[PathBuf::from(DSH_APP_CLI)])
}

/// How to start DeepSeek Harness's ACP server for a project (`dsh --profile acp`).
/// When it is not installed the program is plain `dsh`, and starting it fails.
pub fn dsh_options(cwd: &Path) -> AcpOptions {
    AcpOptions { program: dsh_program().unwrap_or_else(|| PathBuf::from("dsh")), args: vec!["--profile".into(), "acp".into()], cwd: cwd.to_path_buf(), ..Default::default() }
}

/// `options` with DeepSeek Harness never asking (`danger-full-access`: no
/// sandbox and no questions). It cannot be changed in a running session, so
/// the chat starts a new one, with [`Resume::Session`] to keep the conversation.
pub fn dsh_full_access(mut options: AcpOptions) -> AcpOptions {
    options.env.retain(|(k, _)| k != DSH_PERMISSION_ENV);
    options.env.push((DSH_PERMISSION_ENV.into(), "danger-full-access".into()));
    options
}

// ---------------------------------------------------------------------
// Small JSON helpers

fn text_at(v: &Value, key: &str) -> String {
    v.get(key).and_then(Value::as_str).unwrap_or("").to_string()
}

fn request(id: u64, method: &str, params: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params })
}

fn notification(method: &str, params: Value) -> Value {
    json!({ "jsonrpc": "2.0", "method": method, "params": params })
}

fn answer_to(id: &Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

fn error_to(id: &Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

/// An error response's message, with the details it adds when it has any.
fn error_message(e: &Value) -> String {
    let message = e.get("message").and_then(Value::as_str).unwrap_or("The agent reported an error.");
    let message = message.strip_prefix("Internal error: ").unwrap_or(message);
    match e["data"].get("details").and_then(Value::as_str).or(e["data"].as_str()) {
        Some(d) if !d.is_empty() && !message.contains(d) => format!("{message} ({d})"),
        _ => message.to_string(),
    }
}

/// The id of a request from the agent, as the string the chat answers by.
fn rpc_key(id: &Value) -> String {
    id.as_str().map(String::from).unwrap_or_else(|| id.to_string())
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn cut(text: &str) -> String {
    if text.chars().count() <= OUTPUT_MAX {
        return text.to_string();
    }
    let mut s: String = text.chars().take(OUTPUT_MAX).collect();
    s.push('…');
    s
}

/// The text of a content block (`{"type":"text","text":…}`); other kinds give nothing.
fn block_text(c: &Value) -> Option<&str> {
    (c["type"] == "text").then(|| c["text"].as_str()).flatten()
}

/// ISO 8601 (`2026-12-18T10:30:00Z`, with or without an offset) as Unix seconds.
fn parse_time(s: &str) -> Option<i64> {
    s.parse::<jiff::Timestamp>().ok().map(|t| t.as_second()).or_else(|| parse_utc(s))
}

fn same_dir(a: &str, b: &str) -> bool {
    a == b || matches!((std::fs::canonicalize(a), std::fs::canonicalize(b)), (Ok(x), Ok(y)) if x == y)
}

// ---------------------------------------------------------------------
// Tools: what the agent calls them, and what the chat shows

/// One file's change as the agent reports it (`{"type":"diff"}` content).
#[derive(Clone, Debug, PartialEq)]
struct FileDiff {
    path: String,
    /// `None`: the file is new.
    old: Option<String>,
    new: String,
}

/// A tool call as far as the agent has told us.
#[derive(Clone, Debug, Default)]
struct Tool {
    title: String,
    kind: String,
    input: Value,
    output: Value,
    paths: Vec<String>,
    diffs: Vec<FileDiff>,
    /// The text in its content.
    text: String,
    started: bool,
    done: bool,
}

/// What a tool call's update means for the chat.
#[derive(Clone, Debug, PartialEq)]
enum Note {
    Start { id: String, name: String, input: Value },
    Result { id: String, text: String, error: bool },
}

/// The tool calls of a session, by id.
#[derive(Default)]
struct Book(HashMap<String, Tool>);

impl Book {
    /// Take in a `tool_call`, a `tool_call_update` or the tool call of a
    /// permission request. The chat is told of the call once (as soon as we
    /// know what it is about) and of its end once. `force` is for a question
    /// about the call: show the call first, whatever is known of it.
    fn apply(&mut self, u: &Value, force: bool) -> Vec<Note> {
        let id = text_at(u, "toolCallId");
        if id.is_empty() {
            return Vec::new();
        }
        let t = self.0.entry(id.clone()).or_default();
        if let Some(x) = u["title"].as_str().filter(|x| !x.is_empty()) {
            t.title = x.into();
        }
        if let Some(x) = u["kind"].as_str() {
            t.kind = x.into();
        }
        if !u["rawInput"].is_null() {
            t.input = u["rawInput"].clone();
        }
        if !u["rawOutput"].is_null() {
            t.output = u["rawOutput"].clone();
        }
        if let Some(l) = u["locations"].as_array() {
            t.paths = l.iter().filter_map(|l| l["path"].as_str().map(String::from)).collect();
        }
        if let Some(content) = u["content"].as_array() {
            t.diffs = content.iter().filter(|c| c["type"] == "diff").map(|c| FileDiff { path: text_at(c, "path"), old: c["oldText"].as_str().map(String::from), new: text_at(c, "newText") }).collect();
            t.text = content.iter().filter_map(|c| block_text(&c["content"])).collect::<Vec<_>>().join("\n");
        }
        let finished = matches!(u["status"].as_str(), Some("completed" | "failed"));
        let mut notes = Vec::new();
        if !t.started && (force || finished || knows_input(t)) {
            t.started = true;
            let (name, input) = map_tool(t);
            notes.push(Note::Start { id: id.clone(), name, input });
        }
        if finished && !t.done {
            t.done = true;
            notes.push(Note::Result { id, text: result_text(t), error: u["status"] == "failed" });
        }
        notes
    }

    /// How the chat shows a call we know of.
    fn shown(&self, id: &str) -> Option<(String, Value)> {
        self.0.get(id).map(map_tool)
    }

    /// The calls that never reported an end, when their turn is over.
    fn finish_open(&mut self, error: bool) -> Vec<Note> {
        let mut open: Vec<(&String, &mut Tool)> = self.0.iter_mut().filter(|(_, t)| t.started && !t.done).collect();
        open.sort_by(|a, b| a.0.cmp(b.0));
        open.into_iter()
            .map(|(id, t)| {
                t.done = true;
                Note::Result { id: id.clone(), text: String::new(), error }
            })
            .collect()
    }
}

/// Whether the call says what it does yet: `{}` and `""` are how agents say
/// "not yet". A command's title is the command, so that says it.
fn knows_input(t: &Tool) -> bool {
    !t.diffs.is_empty()
        || (t.kind == "execute" && !t.title.trim().is_empty())
        || match &t.input {
            Value::Null => false,
            Value::Object(o) => !o.is_empty(),
            Value::String(s) => !s.is_empty(),
            _ => true,
        }
}

/// What a finished call gave back: its content's text, else its raw output.
fn result_text(t: &Tool) -> String {
    if !t.text.is_empty() {
        return t.text.clone();
    }
    match &t.output {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        o => ["output", "stdout", "text", "content"].iter().find_map(|k| o.get(*k).and_then(Value::as_str)).map(String::from).unwrap_or_else(|| o.to_string()),
    }
}

/// The tool's name and input in the shapes the chat knows (Claude Code's
/// `Bash`, `Read`, `Write`, `Edit`, `Grep` …, and `Patch` for a change to files).
fn map_tool(t: &Tool) -> (String, Value) {
    let raw = &t.input;
    let path = || ["file_path", "filePath", "path"].iter().find_map(|k| raw.get(*k).and_then(Value::as_str)).map(String::from).or_else(|| t.paths.first().cloned());
    let named = |n: &str, v: Value| (n.to_string(), v);
    match t.kind.as_str() {
        "execute" => named("Bash", bash_input(t)),
        "edit" | "delete" | "move" if !t.diffs.is_empty() => named("Patch", patch_input(&t.diffs, &t.kind)),
        "read" => named("Read", with_field(raw, "file_path", path())),
        "search" => named("Grep", with_field(raw, "pattern", ["pattern", "query"].iter().find_map(|k| raw.get(*k).and_then(Value::as_str)).map(String::from).or_else(|| Some(t.title.clone())))),
        "fetch" => named(if raw.get("query").is_some() { "WebSearch" } else { "WebFetch" }, raw.clone()),
        "edit" if raw.get("old_string").is_some() => named("Edit", with_field(raw, "file_path", path())),
        "edit" if raw.get("content").is_some() => named("Write", with_field(raw, "file_path", path())),
        _ => match t.title.trim().to_lowercase().as_str() {
            "bash" | "shell" => named("Bash", bash_input(t)),
            "read" => named("Read", with_field(raw, "file_path", path())),
            "write" => named("Write", with_field(raw, "file_path", path())),
            "edit" => named("Edit", with_field(raw, "file_path", path())),
            "apply_patch" => named("Patch", patch_from_text(raw["input"].as_str().unwrap_or(""))),
            "grep" => named("Grep", raw.clone()),
            "glob" => named("Glob", raw.clone()),
            "web_fetch" => named("WebFetch", raw.clone()),
            "web_search" => named("WebSearch", search_input(raw)),
            "todo_write" => named("TodoWrite", raw.clone()),
            _ => (if t.title.trim().is_empty() { "Tool".to_string() } else { t.title.trim().to_string() }, if raw.is_null() { json!({}) } else { raw.clone() }),
        },
    }
}

/// `raw` as an object, with `key` set from `value` when it has none.
fn with_field(raw: &Value, key: &str, value: Option<String>) -> Value {
    let mut o = raw.as_object().cloned().unwrap_or_default();
    if let Some(v) = value
        && !o.contains_key(key)
    {
        o.insert(key.into(), Value::String(v));
    }
    Value::Object(o)
}

/// A command call: `{"command": …}`, whether the agent sent the command as a
/// string, a list of words, or only in the title.
fn bash_input(t: &Tool) -> Value {
    let mut o = t.input.as_object().cloned().unwrap_or_default();
    match o.get("command") {
        Some(Value::Array(words)) => {
            let line = words.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(" ");
            o.insert("command".into(), Value::String(line));
        }
        Some(Value::String(_)) => {}
        _ => {
            let from_raw = t.input.as_str().map(String::from);
            o.insert("command".into(), Value::String(from_raw.unwrap_or_else(|| t.title.trim().trim_matches('`').to_string())));
        }
    }
    Value::Object(o)
}

/// A search call: `{"query": …}` from the list of queries `web_search` takes.
fn search_input(raw: &Value) -> Value {
    let mut o = raw.as_object().cloned().unwrap_or_default();
    if !o.contains_key("query")
        && let Some(queries) = o.get("queries").and_then(Value::as_array)
    {
        let q = queries.iter().filter_map(Value::as_str).collect::<Vec<_>>().join("; ");
        o.insert("query".into(), Value::String(q));
    }
    Value::Object(o)
}

/// The text of a change as a unified diff: hunks with three lines around them,
/// no file header (the path is next to it).
pub fn unified_diff(old: &str, new: &str) -> String {
    similar::TextDiff::from_lines(old, new).unified_diff().context_radius(3).missing_newline_hint(false).to_string()
}

/// A change to files, the way Codex's patches look: `{"changes":[{path, kind, diff}]}`.
fn patch_input(diffs: &[FileDiff], tool_kind: &str) -> Value {
    let changes: Vec<Value> = diffs
        .iter()
        .map(|d| {
            let kind = if tool_kind == "delete" {
                "delete"
            } else if d.old.is_none() {
                "add"
            } else {
                "update"
            };
            json!({ "path": d.path, "kind": kind, "diff": unified_diff(d.old.as_deref().unwrap_or(""), &d.new) })
        })
        .collect();
    json!({ "changes": changes })
}

/// DeepSeek Harness's `apply_patch` text (`*** Begin Patch` … `*** End Patch`) as
/// the same `{"changes":[…]}`. A new file's diff is its lines, an update's is
/// its hunks as written, a deleted file's is empty.
fn patch_from_text(patch: &str) -> Value {
    let mut changes: Vec<(String, &'static str, Vec<&str>)> = Vec::new();
    for line in patch.lines() {
        if let Some(p) = line.strip_prefix("*** Add File: ") {
            changes.push((p.trim().into(), "add", Vec::new()));
        } else if let Some(p) = line.strip_prefix("*** Update File: ") {
            changes.push((p.trim().into(), "update", Vec::new()));
        } else if let Some(p) = line.strip_prefix("*** Delete File: ") {
            changes.push((p.trim().into(), "delete", Vec::new()));
        } else if let Some(p) = line.strip_prefix("*** Move to: ") {
            if let Some(c) = changes.last_mut() {
                c.0 = p.trim().into();
            }
        } else if line.starts_with("*** ") {
            // Begin Patch, End Patch, End of File.
        } else if let Some(c) = changes.last_mut() {
            c.2.push(line);
        }
    }
    let changes: Vec<Value> = changes
        .into_iter()
        .map(|(path, kind, lines)| {
            let diff = match kind {
                "add" => format!("@@ -0,0 +1,{} @@\n{}", lines.len(), lines.join("\n")),
                "delete" => String::new(),
                _ => lines.join("\n"),
            };
            json!({ "path": path, "kind": kind, "diff": diff })
        })
        .collect();
    json!({ "changes": changes })
}

// ---------------------------------------------------------------------
// Settings the agent offers (config options)

/// One value of a setting.
#[derive(Clone, Debug, PartialEq)]
struct Choice {
    value: String,
    name: String,
    description: String,
}

/// A setting with a list of values (`model`, `reasoning_effort` …).
#[derive(Clone, Debug, PartialEq)]
struct ConfigOption {
    id: String,
    category: String,
    current: String,
    choices: Vec<Choice>,
}

/// The settings in a `configOptions` list. Values may be grouped; a group's
/// name goes into its values' description, so a name used by two groups
/// (a model offered by two providers) can still be told apart.
fn parse_config(v: &Value) -> Vec<ConfigOption> {
    let choice = |c: &Value, group: Option<&str>| {
        let (name, description) = (text_at(c, "name"), text_at(c, "description"));
        let description = match group {
            Some(g) if description.is_empty() => g.to_string(),
            Some(g) => format!("{g} · {description}"),
            None => description,
        };
        Choice { value: text_at(c, "value"), name: if name.is_empty() { text_at(c, "value") } else { name }, description }
    };
    v.as_array()
        .into_iter()
        .flatten()
        .filter_map(|o| {
            let list = o["options"].as_array()?;
            let mut choices = Vec::new();
            for c in list {
                match c["options"].as_array() {
                    Some(inner) => choices.extend(inner.iter().map(|i| choice(i, Some(&text_at(c, "name"))))),
                    None => choices.push(choice(c, None)),
                }
            }
            choices.retain(|c| !c.value.is_empty());
            Some(ConfigOption { id: text_at(o, "id"), category: text_at(o, "category"), current: text_at(o, "currentValue"), choices })
        })
        .filter(|o| !o.id.is_empty())
        .collect()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Role {
    Model,
    Effort,
    Mode,
}

// ---------------------------------------------------------------------
// A conversation we replay (session/load)

#[derive(Clone, Copy, PartialEq, Eq)]
enum Speaker {
    User,
    Assistant,
    Thought,
}

/// The history an agent streams while it loads a conversation, as [`Past`].
#[derive(Default)]
struct Replay {
    past: Vec<Past>,
    tools: Book,
    /// Who spoke last, and in which message: chunks of one message join.
    last: Option<(Speaker, String)>,
}

impl Replay {
    fn update(&mut self, kind: &str, u: &Value) {
        let speaker = match kind {
            "user_message_chunk" => Speaker::User,
            "agent_message_chunk" => Speaker::Assistant,
            "agent_thought_chunk" => Speaker::Thought,
            "tool_call" | "tool_call_update" => {
                self.last = None;
                for note in self.tools.apply(u, false) {
                    match note {
                        Note::Start { id, name, input } => self.past.push(Past::Tool { id, name, input, output: None, error: false }),
                        Note::Result { id, text, error } => {
                            if let Some(Past::Tool { output, error: failed, .. }) = self.past.iter_mut().rev().find(|p| matches!(p, Past::Tool { id: i, .. } if *i == id)) {
                                *output = Some(cut(&text));
                                *failed = error;
                            }
                        }
                    }
                }
                return;
            }
            _ => return,
        };
        let message = text_at(u, "messageId");
        let joins = self.last.as_ref().is_some_and(|(s, m)| *s == speaker && *m == message);
        self.last = Some((speaker, message));
        if speaker == Speaker::Thought {
            if !matches!(self.past.last(), Some(Past::Thought)) {
                self.past.push(Past::Thought);
            }
            return;
        }
        let Some(text) = block_text(&u["content"]) else { return };
        match (joins, self.past.last_mut(), speaker) {
            (true, Some(Past::User(t)), Speaker::User) | (true, Some(Past::Assistant(t)), Speaker::Assistant) => t.push_str(text),
            (_, _, Speaker::User) => self.past.push(Past::User(text.into())),
            _ => self.past.push(Past::Assistant(text.into())),
        }
    }

    fn finish(mut self) -> Vec<Past> {
        self.past.retain(|p| !matches!(p, Past::User(t) | Past::Assistant(t) if t.trim().is_empty()));
        if self.past.len() > PAST_MAX {
            self.past.drain(..self.past.len() - PAST_MAX);
        }
        self.past
    }
}

// ---------------------------------------------------------------------
// The protocol, without any process

/// What a step of the protocol asks of the process: events for the chat, lines
/// for the agent, and whether to stop it.
#[derive(Default)]
struct Step {
    events: Vec<Event>,
    lines: Vec<Value>,
    kill: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    /// The handshake is not done: what the chat asks for waits.
    Starting,
    Ready,
    /// The program is gone, or about to be.
    Closed,
}

/// What the agent says it can do.
#[derive(Default)]
struct Caps {
    load: bool,
    resume: bool,
    list: bool,
}

/// What one of our requests was for, to read its answer.
enum Call {
    Initialize,
    /// `session/new`, `session/resume` or `session/load`. With `lenient`, a
    /// failure starts a new session instead.
    Open { asked: Option<String>, lenient: bool },
    /// The list that finds the newest conversation to continue.
    Newest,
    Conversations { found: Vec<Conversation>, pages: u32 },
    Prompt,
    Config,
    Mode,
}

/// What the chat asked before the handshake was done.
enum Queued {
    /// What to say, as the content blocks of a prompt.
    Prompt(Vec<Value>),
    Models,
    Usage,
    /// Which effort level applies now.
    EffortNow,
    Model(Option<String>),
    Effort(Option<String>),
    Mode(String),
    Conversations,
}

/// The open question to the user: the agent's request, and the answers it offered.
struct Ask {
    rpc_id: Value,
    /// (option id, kind).
    options: Vec<(String, String)>,
}

struct Proto {
    cwd: String,
    resume: Resume,
    model: Option<String>,
    effort: Option<String>,
    /// What the agent is called in messages.
    label: String,
    next_id: u64,
    calls: HashMap<u64, Call>,
    phase: Phase,
    caps: Caps,
    session: Option<String>,
    config: Vec<ConfigOption>,
    /// What each setting was at the start, to go back to with `None`.
    initial: HashMap<String, String>,
    modes: Vec<(String, String)>,
    queued: Vec<Queued>,
    /// What the user said while a turn was running: one prompt at a time.
    waiting: VecDeque<Vec<Value>>,
    turn: Option<u64>,
    tools: Book,
    asked: HashMap<String, Ask>,
    commands: Vec<String>,
    slash: Vec<SlashCommand>,
    /// Whether it reads pictures: unknown until it has said.
    images: Option<bool>,
    /// The models, the model's name and the effort as the chat was last told.
    models: Option<Vec<ModelInfo>>,
    model_name: String,
    effort_shown: Option<String>,
    context: Option<Limit>,
    cost: Option<f64>,
    replay: Option<Replay>,
    /// `Failed` was sent.
    failed: bool,
}

impl Proto {
    fn new(o: &AcpOptions) -> Proto {
        Proto {
            cwd: o.cwd.to_string_lossy().into_owned(),
            resume: o.resume.clone(),
            model: o.model.clone(),
            effort: o.effort.clone(),
            label: o.program.file_stem().map(|s| s.to_string_lossy().into_owned()).filter(|s| !s.is_empty()).unwrap_or_else(|| "The agent".into()),
            next_id: 0,
            calls: HashMap::new(),
            phase: Phase::Starting,
            caps: Caps::default(),
            session: None,
            config: Vec::new(),
            initial: HashMap::new(),
            modes: Vec::new(),
            queued: Vec::new(),
            waiting: VecDeque::new(),
            turn: None,
            tools: Book::default(),
            asked: HashMap::new(),
            commands: Vec::new(),
            slash: Vec::new(),
            images: None,
            models: None,
            model_name: String::new(),
            effort_shown: None,
            context: None,
            cost: None,
            replay: None,
            failed: false,
        }
    }

    fn call(&mut self, c: Call) -> u64 {
        self.next_id += 1;
        self.calls.insert(self.next_id, c);
        self.next_id
    }

    fn fail(&mut self, message: String, s: &mut Step) {
        if self.failed {
            return;
        }
        self.failed = true;
        self.phase = Phase::Closed;
        s.events.push(Event::Failed(message));
        s.kill = true;
    }

    // -- the handshake

    /// The first thing we say: who we are and what we can do (nothing the agent
    /// would do for us: it has its own tools).
    fn begin(&mut self) -> Step {
        let id = self.call(Call::Initialize);
        let hello = json!({
            "protocolVersion": 1,
            "clientCapabilities": { "fs": { "readTextFile": false, "writeTextFile": false }, "terminal": false },
            "clientInfo": { "name": "mojipad", "title": "Mojipad", "version": env!("CARGO_PKG_VERSION") },
        });
        Step { lines: vec![request(id, "initialize", hello)], ..Default::default() }
    }

    fn new_session(&mut self, s: &mut Step) {
        self.replay = None;
        let id = self.call(Call::Open { asked: None, lenient: false });
        s.lines.push(request(id, "session/new", json!({ "cwd": self.cwd, "mcpServers": [] })));
    }

    /// Continue conversation `id`: loaded (and replayed) when the agent can, else resumed.
    fn open_existing(&mut self, id: &str, lenient: bool, s: &mut Step) -> bool {
        let method = if self.caps.load {
            self.replay = Some(Replay::default());
            "session/load"
        } else if self.caps.resume {
            "session/resume"
        } else {
            return false;
        };
        self.session = Some(id.to_string());
        let call = self.call(Call::Open { asked: Some(id.to_string()), lenient });
        s.lines.push(request(call, method, json!({ "sessionId": id, "cwd": self.cwd, "mcpServers": [] })));
        true
    }

    fn open(&mut self, s: &mut Step) {
        match self.resume.clone() {
            Resume::Fresh => self.new_session(s),
            Resume::Session(id) => {
                if !self.open_existing(&id, false, s) {
                    let message = format!("{} cannot continue an earlier conversation.", self.label);
                    self.fail(message, s);
                }
            }
            Resume::Continue => {
                if self.caps.list && (self.caps.load || self.caps.resume) {
                    let id = self.call(Call::Newest);
                    s.lines.push(request(id, "session/list", json!({ "cwd": self.cwd })));
                } else {
                    self.new_session(s);
                }
            }
        }
    }

    /// The session is up: tell the chat, then do what it asked for meanwhile.
    fn ready(&mut self, result: &Value, asked: Option<String>, s: &mut Step) {
        let Some(session) = result["sessionId"].as_str().map(String::from).or(asked) else {
            let message = format!("{} did not say which session it started.", self.label);
            return self.fail(message, s);
        };
        self.session = Some(session);
        self.config = parse_config(&result["configOptions"]);
        self.initial = self.config.iter().map(|o| (o.id.clone(), o.current.clone())).collect();
        if let Some(m) = result["modes"]["availableModes"].as_array() {
            self.modes = m.iter().map(|m| (text_at(m, "id"), text_at(m, "name"))).filter(|(id, _)| !id.is_empty()).collect();
        }
        self.phase = Phase::Ready;
        if let Some(replay) = self.replay.take() {
            s.events.push(Event::Past(replay.finish()));
        }
        self.models = Some(self.models());
        self.model_name = self.current_model_name();
        self.effort_shown = self.current_effort();
        s.events.push(self.ready_event());
        if !self.slash.is_empty() {
            s.events.push(Event::Commands(self.slash.clone()));
        }
        // The model first: a new model comes with its own default effort.
        if let Some(m) = self.model.take() {
            let _ = self.set_option(Role::Model, Some(&m), s);
        }
        if let Some(e) = self.effort.take() {
            let _ = self.set_option(Role::Effort, Some(&e), s);
        }
        for q in std::mem::take(&mut self.queued) {
            match q {
                Queued::Prompt(blocks) => self.start_prompt(blocks, s),
                Queued::EffortNow => s.events.push(Event::Effort(self.current_effort())),
                Queued::Models => s.events.push(Event::Models(self.models())),
                Queued::Usage => self.usage(s),
                Queued::Model(m) => {
                    let _ = self.set_option(Role::Model, m.as_deref(), s);
                }
                Queued::Effort(e) => {
                    let _ = self.set_option(Role::Effort, e.as_deref(), s);
                }
                Queued::Mode(m) => {
                    let _ = self.set_mode(&m, s);
                }
                Queued::Conversations => self.list(None, Vec::new(), 0, s),
            }
        }
    }

    fn ready_event(&self) -> Event {
        Event::Ready { session: self.session.clone().unwrap_or_default(), model: self.model_name.clone(), commands: self.commands.clone() }
    }

    // -- settings

    fn find(&self, role: Role) -> Option<&ConfigOption> {
        let (category, ids): (&str, &[&str]) = match role {
            Role::Model => ("model", &["model"]),
            Role::Effort => ("thought_level", &["reasoning_effort", "effort", "thought_level"]),
            Role::Mode => ("mode", &["mode"]),
        };
        self.config.iter().find(|o| o.category == category).or_else(|| self.config.iter().find(|o| ids.contains(&o.id.as_str())))
    }

    fn models(&self) -> Vec<ModelInfo> {
        let Some(m) = self.find(Role::Model) else { return Vec::new() };
        let efforts: Vec<String> = self.find(Role::Effort).map(|o| o.choices.iter().map(|c| c.value.clone()).collect()).unwrap_or_default();
        m.choices.iter().map(|c| ModelInfo { value: c.value.clone(), name: c.name.clone(), description: c.description.clone(), efforts: efforts.clone() }).collect()
    }

    fn current_model_name(&self) -> String {
        let Some(m) = self.find(Role::Model) else { return String::new() };
        m.choices.iter().find(|c| c.value == m.current).map(|c| c.name.clone()).unwrap_or_else(|| m.current.clone())
    }

    /// The effort level in force, if the agent has such a setting.
    fn current_effort(&self) -> Option<String> {
        self.find(Role::Effort).map(|o| o.current.clone()).filter(|c| !c.is_empty())
    }

    /// The settings changed (the agent answered a change of ours, or says so by itself).
    fn config_changed(&mut self, options: Vec<ConfigOption>, s: &mut Step) {
        self.config = options;
        if self.phase != Phase::Ready {
            return;
        }
        let models = self.models();
        if self.models.as_ref() != Some(&models) {
            self.models = Some(models.clone());
            s.events.push(Event::Models(models));
        }
        let name = self.current_model_name();
        if name != self.model_name {
            self.model_name = name;
            s.events.push(self.ready_event());
        }
        // A new model comes with its own default effort.
        let effort = self.current_effort();
        if effort != self.effort_shown {
            self.effort_shown = effort.clone();
            s.events.push(Event::Effort(effort));
        }
    }

    /// Change a setting; `None` goes back to what it was at the start.
    fn set_option(&mut self, role: Role, value: Option<&str>, s: &mut Step) -> io::Result<()> {
        let Some(option) = self.find(role) else {
            let what = match role {
                Role::Model => "a model",
                Role::Effort => "an effort level",
                Role::Mode => "a mode",
            };
            return Err(io::Error::new(io::ErrorKind::Unsupported, format!("{} has no setting for {what}", self.label)));
        };
        let id = option.id.clone();
        let value = match value {
            Some(v) => option.choices.iter().find(|c| c.value == v).or_else(|| option.choices.iter().find(|c| c.name.eq_ignore_ascii_case(v))).map(|c| c.value.clone()).unwrap_or_else(|| v.to_string()),
            None => match self.initial.get(&id) {
                Some(v) => v.clone(),
                None => return Ok(()),
            },
        };
        self.send_option(&id, &value, s);
        Ok(())
    }

    fn send_option(&mut self, id: &str, value: &str, s: &mut Step) {
        let call = self.call(Call::Config);
        s.lines.push(request(call, "session/set_config_option", json!({ "sessionId": self.session, "configId": id, "value": value })));
    }

    /// The agent's most permissive mode, if it has one.
    fn full_access_mode(&self) -> Option<String> {
        let modes: Vec<(String, String)> = match self.find(Role::Mode) {
            Some(o) => o.choices.iter().map(|c| (c.value.clone(), c.name.clone())).collect(),
            None => self.modes.clone(),
        };
        let plain = |s: &str| s.chars().filter(|c| c.is_ascii_alphanumeric()).collect::<String>().to_lowercase();
        ["bypasspermissions", "dangerfullaccess", "fullaccess", "yolo", "bypass", "autoapprove", "acceptall"]
            .iter()
            .find_map(|want| modes.iter().find(|(id, name)| plain(id) == *want || plain(name) == *want))
            .map(|(id, _)| id.clone())
    }

    fn set_mode(&mut self, mode: &str, s: &mut Step) -> io::Result<()> {
        let none = || io::Error::new(io::ErrorKind::Unsupported, format!("{} has no permission modes", self.label));
        let id = if mode == PERMISSION_FULL_ACCESS { self.full_access_mode().ok_or_else(none)? } else { mode.to_string() };
        if let Some(option) = self.find(Role::Mode) {
            let option = option.id.clone();
            self.send_option(&option, &id, s);
        } else if !self.modes.is_empty() {
            let call = self.call(Call::Mode);
            s.lines.push(request(call, "session/set_mode", json!({ "sessionId": self.session, "modeId": id })));
        } else {
            return Err(none());
        }
        Ok(())
    }

    // -- what the chat asks

    fn start_prompt(&mut self, blocks: Vec<Value>, s: &mut Step) {
        if self.turn.is_some() {
            self.waiting.push_back(blocks);
            return;
        }
        // Pictures were accepted before it said it cannot read them: say so, once.
        if self.images == Some(false) && blocks.iter().any(|b| b["type"] == "image") {
            let error = Some(format!("{} cannot read pictures.", self.label));
            s.events.push(Event::TurnDone { error, cost_usd: self.cost, session: self.session.clone() });
            return;
        }
        let call = self.call(Call::Prompt);
        self.turn = Some(call);
        s.lines.push(request(call, "session/prompt", json!({ "sessionId": self.session, "prompt": blocks })));
    }

    /// Say something, with pictures before it. An agent that has said it cannot
    /// read them refuses; before it has said, they are kept for when it does.
    fn send(&mut self, text: &str, pictures: &[Picture]) -> io::Result<Step> {
        if !pictures.is_empty() && self.images == Some(false) {
            return Err(io::Error::new(io::ErrorKind::Unsupported, format!("{} cannot read pictures", self.label)));
        }
        let mut blocks: Vec<Value> = pictures.iter().map(|p| json!({ "type": "image", "data": p.base64(), "mimeType": p.mime })).collect();
        blocks.push(json!({ "type": "text", "text": text }));
        let mut s = Step::default();
        match self.phase {
            Phase::Ready => self.start_prompt(blocks, &mut s),
            _ => self.queued.push(Queued::Prompt(blocks)),
        }
        Ok(s)
    }

    /// Stop the turn: the agent finishes it with `cancelled`, and a question it
    /// was waiting on is answered as cancelled.
    fn interrupt(&mut self) -> Step {
        let mut s = Step::default();
        self.waiting.clear();
        self.queued.retain(|q| !matches!(q, Queued::Prompt(_)));
        if self.phase == Phase::Ready {
            s.lines.push(notification("session/cancel", json!({ "sessionId": self.session })));
        }
        let mut keys: Vec<String> = self.asked.keys().cloned().collect();
        keys.sort();
        for key in keys {
            if let Some(ask) = self.asked.remove(&key) {
                s.lines.push(answer_to(&ask.rpc_id, json!({ "outcome": { "outcome": "cancelled" } })));
                s.events.push(Event::PermissionCancelled(key));
            }
        }
        s
    }

    fn answer(&mut self, id: &str, decision: &Decision) -> io::Result<Step> {
        let Some(ask) = self.asked.remove(id) else { return Err(io::Error::new(io::ErrorKind::NotFound, "that question is not open any more")) };
        let (exact, prefix): (&[&str], &str) = match decision {
            Decision::Allow(_) => (&["allow_once", "allow_always"], "allow"),
            Decision::Deny(_) => (&["reject_once", "reject_always"], "reject"),
        };
        let chosen = exact.iter().find_map(|k| ask.options.iter().find(|(_, kind)| kind == k)).or_else(|| ask.options.iter().find(|(_, kind)| kind.starts_with(prefix)));
        let outcome = match chosen {
            Some((option, _)) => json!({ "outcome": "selected", "optionId": option }),
            None => json!({ "outcome": "cancelled" }),
        };
        Ok(Step { lines: vec![answer_to(&ask.rpc_id, json!({ "outcome": outcome }))], ..Default::default() })
    }

    fn usage(&mut self, s: &mut Step) {
        if self.context.is_some() || self.cost.is_some() {
            s.events.push(Event::Usage(Usage { plan: None, limits: self.context.clone().into_iter().collect(), session_cost_usd: self.cost }));
        }
    }

    /// Ask for a page of the project's conversations.
    fn list(&mut self, cursor: Option<String>, found: Vec<Conversation>, pages: u32, s: &mut Step) {
        if self.phase != Phase::Ready {
            self.queued.push(Queued::Conversations);
            return;
        }
        if !self.caps.list {
            s.events.push(Event::Conversations(Vec::new()));
            return;
        }
        let call = self.call(Call::Conversations { found, pages });
        let mut params = json!({ "cwd": self.cwd });
        if let Some(c) = cursor {
            params["cursor"] = Value::String(c);
        }
        s.lines.push(request(call, "session/list", params));
    }

    // -- what the agent says

    fn on_message(&mut self, v: &Value) -> Step {
        let mut s = Step::default();
        match (v["method"].as_str(), v.get("id").filter(|i| !i.is_null())) {
            (Some(method), Some(id)) => self.on_request(method, id, &v["params"], &mut s),
            (Some(method), None) => {
                if method == "session/update" {
                    self.on_update(&v["params"], &mut s);
                }
            }
            (None, Some(id)) => self.on_response(id, v, &mut s),
            _ => {}
        }
        s
    }

    fn on_request(&mut self, method: &str, id: &Value, params: &Value, s: &mut Step) {
        if method != "session/request_permission" {
            // Its own files and terminals are what we told it we don't offer.
            s.lines.push(error_to(id, -32601, &format!("Method not found: {method}")));
            return;
        }
        let call = &params["toolCall"];
        s.events.extend(events_of(self.tools.apply(call, true)));
        let tool_id = text_at(call, "toolCallId");
        let (tool, input) = self.tools.shown(&tool_id).unwrap_or_else(|| ("Tool".into(), json!({})));
        let reason = input["justification"].as_str().filter(|r| !r.is_empty()).map(String::from);
        let key = rpc_key(id);
        let options = params["options"].as_array().into_iter().flatten().map(|o| (text_at(o, "optionId"), text_at(o, "kind"))).collect();
        self.asked.insert(key.clone(), Ask { rpc_id: id.clone(), options });
        s.events.push(Event::Permission(Permission { id: key, tool, input, reason }));
    }

    fn on_update(&mut self, params: &Value, s: &mut Step) {
        if self.session.as_deref().is_some_and(|mine| params["sessionId"].as_str() != Some(mine)) {
            return;
        }
        let u = &params["update"];
        let kind = u["sessionUpdate"].as_str().unwrap_or("");
        if let Some(replay) = &mut self.replay {
            replay.update(kind, u);
            return;
        }
        match kind {
            "agent_message_chunk" => {
                if let Some(t) = block_text(&u["content"]) {
                    s.events.push(Event::Text(t.into()));
                }
            }
            "agent_thought_chunk" => {
                if let Some(t) = block_text(&u["content"]) {
                    s.events.push(Event::Thinking(t.into()));
                }
            }
            "tool_call" | "tool_call_update" => s.events.extend(events_of(self.tools.apply(u, false))),
            "usage_update" => {
                if let (Some(used), Some(size)) = (u["used"].as_f64(), u["size"].as_f64())
                    && size > 0.0
                {
                    let limit = Limit { window: "context".into(), used: used / size, resets_at: None, status: None };
                    self.context = Some(limit.clone());
                    s.events.push(Event::Limits(vec![limit]));
                }
                if u["cost"]["currency"] == "USD" {
                    self.cost = u["cost"]["amount"].as_f64().or(self.cost);
                }
            }
            "available_commands_update" => {
                self.slash = u["availableCommands"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|c| SlashCommand { name: text_at(c, "name"), description: text_at(c, "description"), hint: text_at(&c["input"], "hint") })
                    .filter(|c| !c.name.is_empty())
                    .collect();
                self.commands = self.slash.iter().map(|c| c.name.clone()).collect();
                if self.phase == Phase::Ready {
                    s.events.push(Event::Commands(self.slash.clone()));
                }
            }
            "current_mode_update" => {}
            "config_option_update" => self.config_changed(parse_config(&u["configOptions"]), s),
            _ => {}
        }
    }

    fn on_response(&mut self, id: &Value, v: &Value, s: &mut Step) {
        let Some(call) = id.as_u64().and_then(|i| self.calls.remove(&i)) else { return };
        let err = v.get("error").filter(|e| !e.is_null()).map(error_message);
        let result = &v["result"];
        match call {
            Call::Initialize => match err {
                Some(e) => self.fail(e, s),
                None => {
                    let c = &result["agentCapabilities"];
                    self.caps = Caps { load: c["loadSession"] == true, resume: !c["sessionCapabilities"]["resume"].is_null(), list: !c["sessionCapabilities"]["list"].is_null() };
                    self.images = Some(c["promptCapabilities"]["image"] == true);
                    if let Some(name) = result["agentInfo"]["title"].as_str().filter(|n| !n.is_empty()) {
                        self.label = name.into();
                    }
                    self.open(s);
                }
            },
            Call::Open { asked, lenient } => match err {
                Some(_) if lenient => self.new_session(s),
                Some(e) if asked.is_some() => self.fail(format!("Could not continue that conversation: {e}"), s),
                Some(e) => self.fail(e, s),
                None => self.ready(result, asked, s),
            },
            Call::Newest => {
                let newest = if err.is_some() { None } else { self.conversations(result).into_iter().next() };
                match newest {
                    Some(c) if self.open_existing(&c.id, true, s) => {}
                    _ => self.new_session(s),
                }
            }
            Call::Conversations { mut found, pages } => {
                if err.is_none() {
                    found.extend(self.conversations(result));
                    let next = result["nextCursor"].as_str().filter(|c| !c.is_empty());
                    if let Some(cursor) = next
                        && found.len() < LIST_MAX
                        && pages + 1 < LIST_PAGES
                    {
                        return self.list(Some(cursor.into()), found, pages + 1, s);
                    }
                }
                // Newest first: the agent's order, unless it dates them.
                found.sort_by_key(|c| std::cmp::Reverse(c.updated));
                found.truncate(LIST_MAX);
                s.events.push(Event::Conversations(found));
            }
            Call::Prompt => {
                self.turn = None;
                let stop = result["stopReason"].as_str().unwrap_or("");
                let cancelled = stop == "cancelled";
                s.events.extend(events_of(self.tools.finish_open(cancelled)));
                let mut keys: Vec<String> = self.asked.keys().cloned().collect();
                keys.sort();
                for key in keys {
                    self.asked.remove(&key);
                    s.events.push(Event::PermissionCancelled(key));
                }
                let error = match &err {
                    Some(e) => Some(e.clone()),
                    None => turn_error(stop),
                };
                s.events.push(Event::TurnDone { error, cost_usd: self.cost, session: self.session.clone() });
                if let Some(next) = self.waiting.pop_front() {
                    self.start_prompt(next, s);
                }
            }
            Call::Config => match err {
                None => self.config_changed(parse_config(&result["configOptions"]), s),
                // What it refused: tell the chat what is really set.
                Some(_) => s.events.push(Event::Models(self.models())),
            },
            Call::Mode => {}
        }
    }

    /// The conversations in a `session/list` answer that belong to this project.
    fn conversations(&self, result: &Value) -> Vec<Conversation> {
        result["sessions"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|c| c["cwd"].as_str().is_none_or(|d| same_dir(d, &self.cwd)))
            .filter_map(|c| {
                let id = text_at(c, "sessionId");
                if id.is_empty() {
                    return None;
                }
                let first = c["title"].as_str().unwrap_or("").lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
                // Without a title, the start of its id tells conversations apart.
                let mut title: String = if first.is_empty() { id.chars().take(8).collect() } else { first.chars().take(80).collect() };
                if first.chars().count() > 80 {
                    title.push('…');
                }
                Some(Conversation { id, title, updated: c["updatedAt"].as_str().and_then(parse_time) })
            })
            .collect()
    }
}

/// What a tool call's notes tell the chat.
fn events_of(notes: Vec<Note>) -> Vec<Event> {
    notes
        .into_iter()
        .map(|n| match n {
            Note::Start { id, name, input } => Event::ToolStart { id, name, input },
            Note::Result { id, text, error } => Event::ToolResult { id, text, error },
        })
        .collect()
}

/// How a turn ended, as the chat reports it: a cancelled turn is not an error.
fn turn_error(stop: &str) -> Option<String> {
    match stop {
        "" | "end_turn" | "cancelled" => None,
        "max_tokens" => Some("The reply reached the model's length limit.".into()),
        "max_turn_requests" => Some("The agent stopped at its limit of model requests for one turn.".into()),
        "refusal" => Some("The model refused to continue.".into()),
        other => Some(format!("The turn ended: {other}")),
    }
}

// ---------------------------------------------------------------------
// The process

/// How to start an ACP agent.
#[derive(Clone, Debug, Default)]
pub struct AcpOptions {
    /// The agent's program.
    pub program: PathBuf,
    /// Its arguments (`--profile acp` for DeepSeek Harness).
    pub args: Vec<String>,
    /// The project folder.
    pub cwd: PathBuf,
    pub resume: Resume,
    /// A model to select once the session is up: one of its values, or its name.
    pub model: Option<String>,
    /// An effort level to select once the session is up.
    pub effort: Option<String>,
    /// Extra environment: a key, a permission mode ([`dsh_full_access`]) …
    pub env: Vec<(String, String)>,
}

/// The program, and the way to reach the chat.
struct Link {
    stdin: Mutex<Option<ChildStdin>>,
    /// Taken by whoever ends it: the reader at the end of the output, or `Drop`.
    child: Mutex<Option<Child>>,
    events: Sender<Event>,
}

impl Link {
    fn run(&self, step: Step) -> io::Result<()> {
        for e in step.events {
            let _ = self.events.send(e);
        }
        let mut result = Ok(());
        if !step.lines.is_empty() {
            let mut w = lock(&self.stdin);
            result = match w.as_mut() {
                Some(w) => step.lines.iter().try_for_each(|l| writeln!(w, "{l}")).and_then(|()| w.flush()),
                None => Err(io::Error::new(io::ErrorKind::BrokenPipe, "the agent has stopped")),
            };
        }
        if step.kill
            && let Some(c) = lock(&self.child).as_mut()
        {
            let _ = c.kill();
        }
        result
    }
}

/// A running ACP agent. Its events go to the callback given to
/// [`AcpSession::start`], on a thread of their own; the calls return at once,
/// and what is asked before the agent is ready is done when it is. Dropping it
/// stops the program.
pub struct AcpSession {
    proto: Arc<Mutex<Proto>>,
    link: Arc<Link>,
}

impl AcpSession {
    pub fn start(opts: &AcpOptions, on_event: impl Fn(Event) + Send + 'static) -> io::Result<AcpSession> {
        let mut cmd = Command::new(&opts.program);
        cmd.args(&opts.args).current_dir(&opts.cwd).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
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
        let (events, inbox) = channel::<Event>();
        std::thread::Builder::new().name("acp-events".into()).spawn(move || {
            for e in inbox {
                on_event(e);
            }
        })?;
        // What it says on stderr, to explain a failed start.
        let tail: Arc<Mutex<String>> = Arc::default();
        let stderr_done = Arc::new(AtomicBool::new(false));
        let (t, done) = (tail.clone(), stderr_done.clone());
        std::thread::Builder::new().name("acp-stderr".into()).spawn(move || {
            let mut buf = [0u8; 1024];
            while let Ok(n) = stderr.read(&mut buf) {
                if n == 0 {
                    break;
                }
                let mut t = lock(&t);
                t.push_str(&String::from_utf8_lossy(&buf[..n]));
                if t.len() > 2000 {
                    let cut = t.len() - 2000;
                    let at = (cut..t.len()).find(|&i| t.is_char_boundary(i)).unwrap_or(t.len());
                    t.drain(..at);
                }
            }
            done.store(true, Ordering::Release);
        })?;
        let proto = Arc::new(Mutex::new(Proto::new(opts)));
        let link = Arc::new(Link { stdin: Mutex::new(Some(stdin)), child: Mutex::new(Some(child)), events });
        let (reader_proto, reader_link) = (proto.clone(), link.clone());
        std::thread::Builder::new().name("acp-reader".into()).spawn(move || {
            // The handshake is ours to start, and it does not block the caller.
            let first = lock(&reader_proto).begin();
            let _ = reader_link.run(first);
            // By bytes: a line that is not text is skipped, it does not end the session.
            for line in BufReader::new(stdout).split(b'\n') {
                let Ok(line) = line else { break };
                let Ok(value) = serde_json::from_slice::<Value>(&line) else { continue };
                let step = lock(&reader_proto).on_message(&value);
                let _ = reader_link.run(step);
            }
            // The output ended: the program is going away (or was killed).
            let status = lock(&reader_link.child).take().and_then(|mut c| c.wait().ok());
            let (label, was_ready, failed) = {
                let mut p = lock(&reader_proto);
                let before = (p.label.clone(), p.phase == Phase::Ready, p.failed);
                p.phase = Phase::Closed;
                p.failed = true;
                before
            };
            // Its last words are on their way; give them a moment.
            for _ in 0..20 {
                if stderr_done.load(Ordering::Acquire) {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            if !failed && let Some(status) = status && (!status.success() || !was_ready) {
                let said = lock(&tail).trim().to_string();
                let message = if !said.is_empty() {
                    said
                } else if was_ready {
                    format!("{label} stopped unexpectedly.")
                } else {
                    format!("{label} stopped before it was ready.")
                };
                let _ = reader_link.events.send(Event::Failed(message));
            }
            let _ = reader_link.events.send(Event::Exited);
        })?;
        Ok(AcpSession { proto, link })
    }

    /// Run `f` on the protocol and carry out what it asks.
    fn act(&self, f: impl FnOnce(&mut Proto) -> io::Result<Step>) -> io::Result<()> {
        let step = {
            let mut p = lock(&self.proto);
            if p.phase == Phase::Closed {
                return Err(io::Error::new(io::ErrorKind::BrokenPipe, "the agent has stopped"));
            }
            f(&mut p)?
        };
        self.link.run(step)
    }

    /// Say something; a message sent while a turn runs waits for its end.
    pub fn send(&self, text: &str) -> io::Result<()> {
        self.act(|p| p.send(text, &[]))
    }

    /// Say something with pictures attached: an error when the agent has said it
    /// cannot read them (see [`AcpSession::reads_pictures`]).
    pub fn send_with_pictures(&self, text: &str, pictures: &[Picture]) -> io::Result<()> {
        self.act(|p| p.send(text, pictures))
    }

    /// Whether it reads pictures: what it declared in the handshake, and yes
    /// until it has said no, so that nothing is refused while it starts.
    pub fn reads_pictures(&self) -> bool {
        lock(&self.proto).images != Some(false)
    }

    /// Ask which effort level applies now: answered as [`Event::Effort`].
    pub fn request_effort(&self) -> io::Result<()> {
        self.act(|p| {
            let mut s = Step::default();
            match p.phase {
                Phase::Ready => s.events.push(Event::Effort(p.current_effort())),
                _ => p.queued.push(Queued::EffortNow),
            }
            Ok(s)
        })
    }

    /// Answer a [`Permission`] it asked.
    pub fn answer(&self, id: &str, decision: &Decision) -> io::Result<()> {
        self.act(|p| p.answer(id, decision))
    }

    /// Stop the turn that is running: it ends as cancelled.
    pub fn interrupt(&self) -> io::Result<()> {
        self.act(|p| Ok(p.interrupt()))
    }

    /// Ask for the models it can run: answered as [`Event::Models`].
    pub fn request_models(&self) -> io::Result<()> {
        self.act(|p| {
            let mut s = Step::default();
            match p.phase {
                Phase::Ready => s.events.push(Event::Models(p.models())),
                _ => p.queued.push(Queued::Models),
            }
            Ok(s)
        })
    }

    /// Ask for what it reports of its use (the context window's fill): answered
    /// as [`Event::Usage`], or not at all while it has said nothing.
    pub fn request_usage(&self) -> io::Result<()> {
        self.act(|p| {
            let mut s = Step::default();
            match p.phase {
                Phase::Ready => p.usage(&mut s),
                _ => p.queued.push(Queued::Usage),
            }
            Ok(s)
        })
    }

    /// Use this model from the next message on (`None`: the one it started with).
    pub fn set_model(&self, model: Option<&str>) -> io::Result<()> {
        self.act(|p| {
            let mut s = Step::default();
            match p.phase {
                Phase::Ready => p.set_option(Role::Model, model, &mut s)?,
                _ => p.queued.push(Queued::Model(model.map(String::from))),
            }
            Ok(s)
        })
    }

    /// Use this effort level from the next message on (`None`: the one it started with).
    pub fn set_effort(&self, effort: Option<&str>) -> io::Result<()> {
        self.act(|p| {
            let mut s = Step::default();
            match p.phase {
                Phase::Ready => p.set_option(Role::Effort, effort, &mut s)?,
                _ => p.queued.push(Queued::Effort(effort.map(String::from))),
            }
            Ok(s)
        })
    }

    /// Use one of its permission modes ([`PERMISSION_FULL_ACCESS`] for the most
    /// permissive); an error for an agent that has none.
    pub fn set_mode(&self, mode: &str) -> io::Result<()> {
        self.act(|p| {
            let mut s = Step::default();
            match p.phase {
                Phase::Ready => p.set_mode(mode, &mut s)?,
                _ => p.queued.push(Queued::Mode(mode.to_string())),
            }
            Ok(s)
        })
    }

    /// Ask for the project's earlier conversations: answered as [`Event::Conversations`].
    pub fn request_conversations(&self) -> io::Result<()> {
        self.act(|p| {
            let mut s = Step::default();
            p.list(None, Vec::new(), 0, &mut s);
            Ok(s)
        })
    }
}

impl AgentSession for AcpSession {
    fn send(&self, text: &str) -> io::Result<()> {
        AcpSession::send(self, text)
    }
    fn send_with_pictures(&self, text: &str, pictures: &[Picture]) -> io::Result<()> {
        AcpSession::send_with_pictures(self, text, pictures)
    }
    fn reads_pictures(&self) -> bool {
        AcpSession::reads_pictures(self)
    }
    fn request_effort(&self) -> io::Result<()> {
        AcpSession::request_effort(self)
    }
    fn answer(&self, id: &str, decision: &Decision) -> io::Result<()> {
        AcpSession::answer(self, id, decision)
    }
    fn interrupt(&self) -> io::Result<()> {
        AcpSession::interrupt(self)
    }
    fn request_models(&self) -> io::Result<()> {
        AcpSession::request_models(self)
    }
    fn request_usage(&self) -> io::Result<()> {
        AcpSession::request_usage(self)
    }
    fn set_model(&self, model: Option<&str>) -> io::Result<()> {
        AcpSession::set_model(self, model)
    }
    fn set_effort(&self, effort: Option<&str>) -> io::Result<()> {
        AcpSession::set_effort(self, effort)
    }
    fn set_mode(&self, mode: &str) -> io::Result<()> {
        AcpSession::set_mode(self, mode)
    }
    fn request_conversations(&self) -> io::Result<()> {
        AcpSession::request_conversations(self)
    }
}

impl Drop for AcpSession {
    fn drop(&mut self) {
        // Closing its input is how a client says goodbye: an agent that keeps
        // sessions on disk saves them and exits. One that does not is killed.
        lock(&self.link.stdin).take();
        if let Some(mut c) = lock(&self.link.child).take() {
            let _ = std::thread::Builder::new().name("acp-reaper".into()).spawn(move || {
                for _ in 0..40 {
                    if matches!(c.try_wait(), Ok(Some(_))) {
                        return;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
                let _ = c.kill();
                let _ = c.wait();
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // -- what the real DeepSeek Harness 0.3.0 said (ids and paths made up)

    const DSH_INIT: &str = r#"{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"agentInfo":{"name":"deepseek-harness-acp","version":"0.0.1"},"agentCapabilities":{"mcpCapabilities":{"http":true},"promptCapabilities":{"image":false,"audio":false,"embeddedContext":false},"sessionCapabilities":{"close":{},"list":{},"resume":{}}},"authMethods":[]}}"#;

    const DSH_NEW: &str = r#"{"jsonrpc":"2.0","id":2,"result":{"sessionId":"00000000-0000-4000-8000-000000000001","configOptions":[
        {"id":"model","name":"Model","category":"model","type":"select","currentValue":"[\"official\",\"api-flash\"]","options":[
            {"group":"official","name":"DeepSeek API","options":[{"value":"[\"official\",\"api-flash\"]","name":"api-flash"}]},
            {"group":"account","name":"DeepSeek Account","options":[{"value":"[\"account\",\"flash\"]","name":"Flash"},{"value":"[\"account\",\"pro\"]","name":"Pro","description":"Stronger, for hard tasks."}]}]},
        {"id":"reasoning_effort","name":"Reasoning effort","category":"thought_level","type":"select","currentValue":"high","options":[
            {"value":"off","name":"Off"},{"value":"low","name":"Low"},{"value":"high","name":"High"},{"value":"max","name":"Max"}]}]}}"#;

    fn update(body: &str) -> String {
        format!(r#"{{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"00000000-0000-4000-8000-000000000001","update":{body}}}}}"#)
    }

    fn proto(resume: Resume) -> Proto {
        Proto::new(&AcpOptions { program: PathBuf::from("/opt/dsh"), cwd: PathBuf::from("/work/shop"), resume, ..Default::default() })
    }

    fn input(p: &mut Proto, line: &str) -> Step {
        p.on_message(&serde_json::from_str(line).unwrap_or_else(|e| panic!("{e}: {line}")))
    }

    /// A protocol that went through DeepSeek Harness's handshake.
    fn dsh_ready() -> Proto {
        let mut p = proto(Resume::Fresh);
        let hello = p.begin();
        assert_eq!(hello.lines[0]["method"], "initialize");
        let s = input(&mut p, DSH_INIT);
        assert_eq!(s.lines[0]["method"], "session/new");
        input(&mut p, DSH_NEW);
        p
    }

    fn events(p: &mut Proto, line: &str) -> Vec<Event> {
        input(p, line).events
    }

    fn say(p: &mut Proto, text: &str) -> Step {
        p.send(text, &[]).unwrap()
    }

    // -- the handshake, as DeepSeek Harness does it

    #[test]
    fn the_handshake_says_who_we_are_and_opens_a_session_in_the_project() {
        let mut p = proto(Resume::Fresh);
        let hello = p.begin();
        let params = &hello.lines[0]["params"];
        assert_eq!(hello.lines[0]["id"], 1);
        assert_eq!((params["protocolVersion"].clone(), params["clientInfo"]["name"].clone()), (json!(1), json!("mojipad")));
        assert_eq!(params["clientCapabilities"], json!({ "fs": { "readTextFile": false, "writeTextFile": false }, "terminal": false }));

        let opened = input(&mut p, DSH_INIT);
        assert_eq!((opened.lines[0]["method"].clone(), opened.lines[0]["params"].clone()), (json!("session/new"), json!({ "cwd": "/work/shop", "mcpServers": [] })));
        let s = input(&mut p, DSH_NEW);
        // The model's name, not its value (which is a list in a string).
        assert_eq!(s.events, vec![Event::Ready { session: "00000000-0000-4000-8000-000000000001".into(), model: "api-flash".into(), commands: vec![] }]);
    }

    #[test]
    fn models_come_with_the_efforts_and_the_provider_they_belong_to() {
        let mut p = dsh_ready();
        let efforts: Vec<String> = ["off", "low", "high", "max"].map(String::from).into();
        let model = |value: &str, name: &str, description: &str| ModelInfo { value: value.into(), name: name.into(), description: description.into(), efforts: efforts.clone() };
        assert_eq!(
            p.models(),
            vec![
                model(r#"["official","api-flash"]"#, "api-flash", "DeepSeek API"),
                model(r#"["account","flash"]"#, "Flash", "DeepSeek Account"),
                model(r#"["account","pro"]"#, "Pro", "DeepSeek Account · Stronger, for hard tasks."),
            ]
        );
        // No effort setting, no efforts.
        let none = parse_config(&json!([{ "id": "model", "category": "model", "type": "select", "currentValue": "a", "options": [{ "value": "a", "name": "A" }] }]));
        p.config = none;
        assert_eq!(p.models(), vec![ModelInfo { value: "a".into(), name: "A".into(), description: String::new(), efforts: vec![] }]);
    }

    #[test]
    fn a_change_of_model_is_a_request_and_its_answer_brings_the_new_lists() {
        let mut p = dsh_ready();
        let mut s = Step::default();
        // By value, by name in any case, and back to the start with None.
        p.set_option(Role::Model, Some(r#"["account","pro"]"#), &mut s).unwrap();
        p.set_option(Role::Model, Some("flash"), &mut s).unwrap();
        p.set_option(Role::Effort, Some("low"), &mut s).unwrap();
        p.set_option(Role::Effort, None, &mut s).unwrap();
        let sent: Vec<(String, String)> = s.lines.iter().map(|l| (text_at(&l["params"], "configId"), text_at(&l["params"], "value"))).collect();
        assert_eq!(
            sent,
            [("model", r#"["account","pro"]"#), ("model", r#"["account","flash"]"#), ("reasoning_effort", "low"), ("reasoning_effort", "high")].map(|(a, b)| (a.to_string(), b.to_string()))
        );
        assert_eq!(s.lines[0]["method"], "session/set_config_option");
        assert_eq!(s.lines[0]["params"]["sessionId"], "00000000-0000-4000-8000-000000000001");

        // Picking from one provider leaves only that provider's models, and the effort starts over.
        let id = s.lines[0]["id"].as_u64().unwrap();
        let answer = json!({ "jsonrpc": "2.0", "id": id, "result": { "configOptions": [
            { "id": "model", "category": "model", "type": "select", "currentValue": r#"["account","pro"]"#, "options": [{ "group": "account", "name": "DeepSeek Account", "options": [{ "value": r#"["account","pro"]"#, "name": "Pro" }] }] },
            { "id": "reasoning_effort", "category": "thought_level", "type": "select", "currentValue": "high", "options": [{ "value": "low", "name": "Low" }, { "value": "high", "name": "High" }] }] } });
        let out = p.on_message(&answer).events;
        let [Event::Models(models), Event::Ready { model, .. }] = &out[..] else { panic!("{out:?}") };
        assert_eq!((models.len(), models[0].efforts.clone(), model.as_str()), (1, vec!["low".to_string(), "high".to_string()], "Pro"));

        // Asking for what it refuses gives the lists as they are.
        let refused = json!({ "jsonrpc": "2.0", "id": s.lines[1]["id"], "error": { "code": -32602, "message": "Invalid params: unknown model option: x" } });
        assert_eq!(p.on_message(&refused).events, vec![Event::Models(p.models())]);
    }

    #[test]
    fn deepseek_harness_has_no_modes_so_full_access_is_a_start_option() {
        let mut p = dsh_ready();
        let mut s = Step::default();
        assert_eq!(p.set_mode(PERMISSION_FULL_ACCESS, &mut s).unwrap_err().kind(), io::ErrorKind::Unsupported);
        assert_eq!(p.set_mode("plan", &mut s).unwrap_err().kind(), io::ErrorKind::Unsupported);
        assert!(s.lines.is_empty());

        let on = dsh_full_access(AcpOptions { env: vec![("KEY".into(), "v".into()), (DSH_PERMISSION_ENV.into(), "read-only".into())], ..Default::default() });
        assert_eq!(on.env, vec![("KEY".to_string(), "v".to_string()), (DSH_PERMISSION_ENV.to_string(), "danger-full-access".to_string())]);
    }

    #[test]
    fn an_agent_with_modes_gets_set_mode_and_its_most_permissive_one_for_full_access() {
        let mut p = dsh_ready();
        p.modes = vec![("default".into(), "Default".into()), ("bypassPermissions".into(), "Bypass Permissions".into()), ("plan".into(), "Plan".into())];
        let mut s = Step::default();
        p.set_mode(PERMISSION_FULL_ACCESS, &mut s).unwrap();
        p.set_mode("plan", &mut s).unwrap();
        let sent: Vec<(Value, Value)> = s.lines.iter().map(|l| (l["method"].clone(), l["params"]["modeId"].clone())).collect();
        assert_eq!(sent, vec![(json!("session/set_mode"), json!("bypassPermissions")), (json!("session/set_mode"), json!("plan"))]);

        // A mode setting (the newer way) is changed like any setting.
        let mut q = dsh_ready();
        q.config.push(ConfigOption { id: "mode".into(), category: "mode".into(), current: "ask".into(), choices: vec![Choice { value: "ask".into(), name: "Ask".into(), description: String::new() }, Choice { value: "yolo".into(), name: "YOLO".into(), description: String::new() }] });
        let mut s = Step::default();
        q.set_mode(PERMISSION_FULL_ACCESS, &mut s).unwrap();
        assert_eq!((s.lines[0]["method"].clone(), s.lines[0]["params"]["configId"].clone(), s.lines[0]["params"]["value"].clone()), (json!("session/set_config_option"), json!("mode"), json!("yolo")));
    }

    // -- a turn, as DeepSeek Harness streams it

    #[test]
    fn a_reply_a_thought_and_the_context_fill_become_events() {
        let mut p = dsh_ready();
        let said = r#"{"sessionUpdate":"agent_message_chunk","messageId":"m-1","content":{"type":"text","text":"ok"}}"#;
        assert_eq!(events(&mut p, &update(said)), vec![Event::Text("ok".into())]);
        let thought = r#"{"sessionUpdate":"agent_thought_chunk","messageId":"m-1","content":{"type":"text","text":"Simple."}}"#;
        assert_eq!(events(&mut p, &update(thought)), vec![Event::Thinking("Simple.".into())]);
        // Not text (an image): nothing to show.
        assert!(events(&mut p, &update(r#"{"sessionUpdate":"agent_message_chunk","content":{"type":"image","data":"","mimeType":"image/png"}}"#)).is_empty());
        let fill = events(&mut p, &update(r#"{"sessionUpdate":"usage_update","used":262144,"size":1048576}"#));
        assert_eq!(fill, vec![Event::Limits(vec![Limit { window: "context".into(), used: 0.25, resets_at: None, status: None }])]);
        // Other updates (plans, modes, titles) are not for the chat.
        for other in [r#"{"sessionUpdate":"plan","entries":[]}"#, r#"{"sessionUpdate":"current_mode_update","currentModeId":"x"}"#, r#"{"sessionUpdate":"session_info_update","title":"t"}"#, r#"{"sessionUpdate":"user_message_chunk","content":{"type":"text","text":"echo"}}"#] {
            assert!(events(&mut p, &update(other)).is_empty(), "{other}");
        }
        // Another session's words are not ours.
        let foreign = r#"{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"other","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"x"}}}}"#;
        assert!(events(&mut p, foreign).is_empty());
    }

    #[test]
    fn deepseeks_tools_arrive_as_other_calls_named_by_title_and_are_shown_like_claude_codes() {
        let mut p = dsh_ready();
        let write = r#"{"sessionUpdate":"tool_call","toolCallId":"call_00_A","title":"write","kind":"other","status":"in_progress","rawInput":{"file_path":"a.txt","content":"hello"}}"#;
        assert_eq!(events(&mut p, &update(write)), vec![Event::ToolStart { id: "call_00_A".into(), name: "Write".into(), input: json!({ "file_path": "a.txt", "content": "hello" }) }]);
        let done = r#"{"sessionUpdate":"tool_call_update","toolCallId":"call_00_A","status":"completed","content":[{"type":"content","content":{"type":"text","text":"<path>/work/shop/a.txt</path>\nCreated file"}}]}"#;
        assert_eq!(events(&mut p, &update(done)), vec![Event::ToolResult { id: "call_00_A".into(), text: "<path>/work/shop/a.txt</path>\nCreated file".into(), error: false }]);

        let bash = r#"{"sessionUpdate":"tool_call","toolCallId":"call_00_B","title":"bash","kind":"other","status":"in_progress","rawInput":{"description":"Show it","command":"cat a.txt"}}"#;
        assert_eq!(events(&mut p, &update(bash)), vec![Event::ToolStart { id: "call_00_B".into(), name: "Bash".into(), input: json!({ "description": "Show it", "command": "cat a.txt" }) }]);
        let failed = r#"{"sessionUpdate":"tool_call_update","toolCallId":"call_00_B","status":"failed","content":[{"type":"content","content":{"type":"text","text":"Error: tool call aborted"}}]}"#;
        assert_eq!(events(&mut p, &update(failed)), vec![Event::ToolResult { id: "call_00_B".into(), text: "Error: tool call aborted".into(), error: true }]);
        // Told twice, it is told once.
        assert!(events(&mut p, &update(failed)).is_empty());

        // The others keep the agent's name for them, and what they were given.
        for (title, name) in [("read", "Read"), ("edit", "Edit"), ("grep", "Grep"), ("glob", "Glob"), ("web_fetch", "WebFetch"), ("todo_write", "TodoWrite"), ("ask_user_question", "ask_user_question")] {
            let line = format!(r#"{{"sessionUpdate":"tool_call","toolCallId":"x-{title}","title":"{title}","kind":"other","rawInput":{{"file_path":"/p/a","pattern":"x"}}}}"#);
            let out = events(&mut p, &update(&line));
            let [Event::ToolStart { name: got, input, .. }] = &out[..] else { panic!("{out:?}") };
            assert_eq!(got, name);
            assert_eq!(input["pattern"], "x");
        }
        let search = r#"{"sessionUpdate":"tool_call","toolCallId":"s1","title":"web_search","kind":"other","rawInput":{"queries":["rust acp","json-rpc"]}}"#;
        let out = events(&mut p, &update(search));
        assert!(matches!(&out[..], [Event::ToolStart { name, input, .. }] if name == "WebSearch" && input["query"] == "rust acp; json-rpc"), "{out:?}");
    }

    #[test]
    fn apply_patch_becomes_a_patch_of_files() {
        let mut p = dsh_ready();
        let text = "*** Begin Patch\n*** Add File: notes/new.txt\n+one\n+two\n*** Update File: src/old.rs\n*** Move to: src/renamed.rs\n@@ fn main\n-    a();\n+    b();\n*** Delete File: gone.txt\n*** End Patch";
        let call = json!({ "sessionUpdate": "tool_call", "toolCallId": "ap", "title": "apply_patch", "kind": "other", "status": "in_progress", "rawInput": { "input": text } }).to_string();
        let out = events(&mut p, &update(&call));
        let want = json!({ "changes": [
            { "path": "notes/new.txt", "kind": "add", "diff": "@@ -0,0 +1,2 @@\n+one\n+two" },
            { "path": "src/renamed.rs", "kind": "update", "diff": "@@ fn main\n-    a();\n+    b();" },
            { "path": "gone.txt", "kind": "delete", "diff": "" }] });
        assert_eq!(out, vec![Event::ToolStart { id: "ap".into(), name: "Patch".into(), input: want }]);
    }

    #[test]
    fn a_command_that_leaves_the_sandbox_asks_and_stopping_answers_the_question_as_cancelled() {
        let mut p = dsh_ready();
        // The call comes first, with why it needs more; then the question about it.
        let call = r#"{"sessionUpdate":"tool_call","toolCallId":"call_00_C","title":"bash","kind":"other","status":"in_progress","rawInput":{"command":"touch ~/x.txt","sandbox_permissions":"danger-full-access","justification":"It writes outside the project."}}"#;
        assert!(matches!(&events(&mut p, &update(call))[..], [Event::ToolStart { name, .. }] if name == "Bash"));
        let ask = r#"{"jsonrpc":"2.0","id":0,"method":"session/request_permission","params":{"sessionId":"00000000-0000-4000-8000-000000000001","toolCall":{"toolCallId":"call_00_C"},"options":[{"optionId":"allow-once","name":"Allow once","kind":"allow_once"},{"optionId":"reject-once","name":"Reject","kind":"reject_once"}]}}"#;
        let asked = events(&mut p, ask);
        let [Event::Permission(q)] = &asked[..] else { panic!("{asked:?}") };
        assert_eq!((q.id.as_str(), q.tool.as_str(), q.reason.as_deref()), ("0", "Bash", Some("It writes outside the project.")));
        assert_eq!(q.input["command"], "touch ~/x.txt");

        // Stopping: the agent is told, and the question is answered "cancelled".
        let s = p.interrupt();
        assert_eq!(s.lines[0], json!({ "jsonrpc": "2.0", "method": "session/cancel", "params": { "sessionId": "00000000-0000-4000-8000-000000000001" } }));
        assert_eq!(s.lines[1], json!({ "jsonrpc": "2.0", "id": 0, "result": { "outcome": { "outcome": "cancelled" } } }));
        assert_eq!(s.events, vec![Event::PermissionCancelled("0".into())]);
        // The agent then ends the call and the turn; a cancelled turn is not an error.
        let aborted = r#"{"sessionUpdate":"tool_call_update","toolCallId":"call_00_C","status":"failed","content":[{"type":"content","content":{"type":"text","text":"Error: tool call aborted"}}]}"#;
        assert_eq!(events(&mut p, &update(aborted)), vec![Event::ToolResult { id: "call_00_C".into(), text: "Error: tool call aborted".into(), error: true }]);
        assert!(p.answer("0", &Decision::Allow(None)).is_err(), "no longer open");
    }

    #[test]
    fn a_turn_ends_with_the_reason_it_gave() {
        for (stop, error) in [("end_turn", None), ("cancelled", None), ("max_tokens", Some("length")), ("refusal", Some("refused")), ("max_turn_requests", Some("requests")), ("odd", Some("odd"))] {
            let mut p = dsh_ready();
            let sent = say(&mut p, "go");
            let id = sent.lines[0]["id"].clone();
            let out = p.on_message(&json!({ "jsonrpc": "2.0", "id": id, "result": { "stopReason": stop } })).events;
            let [Event::TurnDone { error: got, cost_usd: None, session: Some(s) }] = &out[..] else { panic!("{out:?}") };
            assert_eq!(s, "00000000-0000-4000-8000-000000000001");
            match (got, error) {
                (None, None) => {}
                (Some(g), Some(w)) => assert!(g.contains(w), "{g} for {stop}"),
                other => panic!("{other:?} for {stop}"),
            }
        }
        // A failed turn says why, without the JSON-RPC wrapping.
        let mut p = dsh_ready();
        let id = say(&mut p, "go").lines[0]["id"].clone();
        let failed = json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32603, "message": "Internal error: turn failed: no API key for provider route \"x\"" } });
        assert_eq!(p.on_message(&failed).events, vec![Event::TurnDone { error: Some("turn failed: no API key for provider route \"x\"".into()), cost_usd: None, session: Some("00000000-0000-4000-8000-000000000001".into()) }]);
    }

    #[test]
    fn what_is_said_while_a_turn_runs_waits_for_its_end_and_stopping_drops_it() {
        let mut p = dsh_ready();
        let first = say(&mut p, "one");
        assert_eq!(first.lines.len(), 1);
        assert!(say(&mut p, "two").lines.is_empty(), "one prompt at a time");
        let end = json!({ "jsonrpc": "2.0", "id": first.lines[0]["id"], "result": { "stopReason": "end_turn" } });
        let s = p.on_message(&end);
        assert!(matches!(&s.events[..], [Event::TurnDone { .. }]));
        assert_eq!(s.lines[0]["params"]["prompt"], json!([{ "type": "text", "text": "two" }]));

        let second = s.lines[0]["id"].clone();
        say(&mut p, "three");
        let stop = p.interrupt();
        assert_eq!(stop.lines.len(), 1, "only the cancel");
        let s = p.on_message(&json!({ "jsonrpc": "2.0", "id": second, "result": { "stopReason": "cancelled" } }));
        assert!(s.lines.is_empty(), "\"three\" was dropped");
    }

    #[test]
    fn calls_that_never_report_an_end_are_ended_with_their_turn() {
        let mut p = dsh_ready();
        let id = say(&mut p, "go").lines[0]["id"].clone();
        let call = r#"{"sessionUpdate":"tool_call","toolCallId":"t","title":"bash","kind":"other","rawInput":{"command":"sleep 99"}}"#;
        assert_eq!(events(&mut p, &update(call)).len(), 1);
        let out = p.on_message(&json!({ "jsonrpc": "2.0", "id": id, "result": { "stopReason": "cancelled" } })).events;
        assert!(matches!(&out[..], [Event::ToolResult { id, error: true, .. }, Event::TurnDone { error: None, .. }] if id == "t"), "{out:?}");
    }

    #[test]
    fn what_the_agent_asks_of_a_client_that_has_no_files_or_terminals_is_refused() {
        let mut p = dsh_ready();
        let s = input(&mut p, r#"{"jsonrpc":"2.0","id":"r-9","method":"fs/read_text_file","params":{"path":"/x"}}"#);
        assert_eq!(s.lines[0]["id"], "r-9");
        assert_eq!(s.lines[0]["error"]["code"], -32601);
    }

    // -- tools of other agents

    #[test]
    fn a_command_is_a_bash_call_whatever_the_agent_calls_it() {
        let mut p = dsh_ready();
        let call = r#"{"sessionUpdate":"tool_call","toolCallId":"c1","title":"`ls -la`","kind":"execute","status":"pending","rawInput":{"command":["ls","-la"]}}"#;
        assert_eq!(events(&mut p, &update(call)), vec![Event::ToolStart { id: "c1".into(), name: "Bash".into(), input: json!({ "command": "ls -la" }) }]);
        // Only a title: it is the command.
        let bare = r#"{"sessionUpdate":"tool_call","toolCallId":"c2","title":"cargo test","kind":"execute","rawInput":null,"status":"in_progress"}"#;
        assert_eq!(events(&mut p, &update(bare)), vec![Event::ToolStart { id: "c2".into(), name: "Bash".into(), input: json!({ "command": "cargo test" }) }]);
    }

    #[test]
    fn a_call_is_shown_when_it_says_what_it_does_and_not_before() {
        let mut p = dsh_ready();
        // Many agents announce a call with an empty input and fill it in a moment later.
        let early = r#"{"sessionUpdate":"tool_call","toolCallId":"r1","title":"Read file","kind":"read","status":"pending","rawInput":{}}"#;
        assert!(events(&mut p, &update(early)).is_empty());
        let filled = r#"{"sessionUpdate":"tool_call_update","toolCallId":"r1","status":"in_progress","rawInput":{"file_path":"/p/main.rs"}}"#;
        assert_eq!(events(&mut p, &update(filled)), vec![Event::ToolStart { id: "r1".into(), name: "Read".into(), input: json!({ "file_path": "/p/main.rs" }) }]);
        let end = r#"{"sessionUpdate":"tool_call_update","toolCallId":"r1","status":"completed","rawOutput":"fn main() {}"}"#;
        assert_eq!(events(&mut p, &update(end)), vec![Event::ToolResult { id: "r1".into(), text: "fn main() {}".into(), error: false }]);

        // One that never says is shown with its end, and a path from its locations.
        let late = r#"{"sessionUpdate":"tool_call","toolCallId":"r2","title":"Read file","kind":"read","locations":[{"path":"/p/lib.rs","line":3}]}"#;
        assert!(events(&mut p, &update(late)).is_empty());
        let end = r#"{"sessionUpdate":"tool_call_update","toolCallId":"r2","status":"completed","content":[{"type":"content","content":{"type":"text","text":"mod x;"}}]}"#;
        assert_eq!(
            events(&mut p, &update(end)),
            vec![Event::ToolStart { id: "r2".into(), name: "Read".into(), input: json!({ "file_path": "/p/lib.rs" }) }, Event::ToolResult { id: "r2".into(), text: "mod x;".into(), error: false }]
        );
        // A search and a fetch.
        let search = r#"{"sessionUpdate":"tool_call","toolCallId":"g1","title":"Searching","kind":"search","rawInput":{"query":"TODO"}}"#;
        assert!(matches!(&events(&mut p, &update(search))[..], [Event::ToolStart { name, input, .. }] if name == "Grep" && input["pattern"] == "TODO"));
        let fetch = r#"{"sessionUpdate":"tool_call","toolCallId":"f1","title":"Fetch","kind":"fetch","rawInput":{"url":"https://example.com"}}"#;
        assert!(matches!(&events(&mut p, &update(fetch))[..], [Event::ToolStart { name, .. }] if name == "WebFetch"));
    }

    #[test]
    fn a_change_to_a_file_is_a_patch_with_a_diff_of_old_and_new_text() {
        let mut p = dsh_ready();
        let edit = r#"{"sessionUpdate":"tool_call","toolCallId":"e1","title":"Edit a.txt","kind":"edit","status":"pending","locations":[{"path":"/p/a.txt"}],
            "content":[{"type":"diff","path":"/p/a.txt","oldText":"one\ntwo\nthree\n","newText":"one\n2\nthree\n"},{"type":"diff","path":"/p/new.txt","oldText":null,"newText":"hello\n"}]}"#;
        let out = events(&mut p, &update(edit));
        let want = json!({ "changes": [
            { "path": "/p/a.txt", "kind": "update", "diff": "@@ -1,3 +1,3 @@\n one\n-two\n+2\n three\n" },
            { "path": "/p/new.txt", "kind": "add", "diff": "@@ -0,0 +1 @@\n+hello\n" }] });
        assert_eq!(out, vec![Event::ToolStart { id: "e1".into(), name: "Patch".into(), input: want }]);

        let delete = r#"{"sessionUpdate":"tool_call","toolCallId":"d1","title":"Delete b.txt","kind":"delete","content":[{"type":"diff","path":"/p/b.txt","oldText":"bye\n","newText":""}]}"#;
        let out = events(&mut p, &update(delete));
        assert!(matches!(&out[..], [Event::ToolStart { name, input, .. }] if name == "Patch" && input["changes"][0]["kind"] == "delete" && input["changes"][0]["diff"] == "@@ -1 +0,0 @@\n-bye\n"), "{out:?}");

        // The diff is also what the question about an edit shows, even when
        // the question comes before the call.
        let ask = r#"{"jsonrpc":"2.0","id":"q1","method":"session/request_permission","params":{"sessionId":"00000000-0000-4000-8000-000000000001","toolCall":{"toolCallId":"e2","title":"Write c.txt","kind":"edit","content":[{"type":"diff","path":"/p/c.txt","oldText":null,"newText":"x"}]},"options":[]}}"#;
        let out = events(&mut p, ask);
        let [Event::ToolStart { id, name, .. }, Event::Permission(q)] = &out[..] else { panic!("{out:?}") };
        assert_eq!((id.as_str(), name.as_str(), q.id.as_str(), q.tool.as_str()), ("e2", "Patch", "q1", "Patch"));
        assert_eq!(q.input["changes"][0]["path"], "/p/c.txt");
    }

    #[test]
    fn the_diff_of_two_texts_is_a_unified_diff_with_context() {
        assert_eq!(unified_diff("a\nb\nc\n", "a\nB\nc\n"), "@@ -1,3 +1,3 @@\n a\n-b\n+B\n c\n");
        assert_eq!(unified_diff("", "x\ny\n"), "@@ -0,0 +1,2 @@\n+x\n+y\n");
        assert_eq!(unified_diff("same\n", "same\n"), "");
    }

    #[test]
    fn a_question_is_answered_with_the_option_of_the_right_kind() {
        let ask = |options: Value| {
            let mut p = dsh_ready();
            let line = json!({ "jsonrpc": "2.0", "id": 7, "method": "session/request_permission", "params": { "sessionId": "00000000-0000-4000-8000-000000000001", "toolCall": { "toolCallId": "z" }, "options": options } });
            let out = p.on_message(&line).events;
            assert!(matches!(out.last(), Some(Event::Permission(q)) if q.id == "7"));
            p
        };
        let outcome = |mut p: Proto, d: Decision| p.answer("7", &d).unwrap().lines[0]["result"]["outcome"].clone();
        let many = json!([{ "optionId": "a", "kind": "allow_always" }, { "optionId": "b", "kind": "allow_once" }, { "optionId": "c", "kind": "reject_always" }, { "optionId": "d", "kind": "reject_once" }]);
        assert_eq!(outcome(ask(many.clone()), Decision::Allow(None)), json!({ "outcome": "selected", "optionId": "b" }));
        assert_eq!(outcome(ask(many), Decision::Deny("no".into())), json!({ "outcome": "selected", "optionId": "d" }));
        // Without a one-time choice the other of its kind; without any, cancelled.
        let always = json!([{ "optionId": "a", "kind": "allow_always" }, { "optionId": "c", "kind": "reject_always" }]);
        assert_eq!(outcome(ask(always.clone()), Decision::Allow(None))["optionId"], "a");
        assert_eq!(outcome(ask(always), Decision::Deny(String::new()))["optionId"], "c");
        assert_eq!(outcome(ask(json!([{ "optionId": "a", "kind": "allow_once" }])), Decision::Deny(String::new())), json!({ "outcome": "cancelled" }));
    }

    // -- conversations

    #[test]
    fn conversations_are_this_projects_with_their_title_and_time() {
        let p = proto(Resume::Fresh);
        let list = json!({ "sessions": [
            { "sessionId": "s-new", "cwd": "/work/shop", "title": "  Fix the bug\nsecond line", "updatedAt": "2026-01-02T03:04:05Z" },
            { "sessionId": "0123456789abcdef", "cwd": "/work/shop" },
            { "sessionId": "s-other", "cwd": "/work/blog", "title": "Not ours" },
            { "title": "no id" },
            { "sessionId": "s-zone", "cwd": "/work/shop", "title": "T", "updatedAt": "2026-01-02T11:04:05+08:00" }] });
        assert_eq!(
            p.conversations(&list),
            vec![
                Conversation { id: "s-new".into(), title: "Fix the bug".into(), updated: Some(1_767_323_045) },
                Conversation { id: "0123456789abcdef".into(), title: "01234567".into(), updated: None },
                Conversation { id: "s-zone".into(), title: "T".into(), updated: Some(1_767_323_045) },
            ]
        );
    }

    #[test]
    fn the_list_follows_its_pages_and_comes_newest_first() {
        let mut p = dsh_ready();
        let mut s = Step::default();
        p.list(None, Vec::new(), 0, &mut s);
        assert_eq!((s.lines[0]["method"].clone(), s.lines[0]["params"].clone()), (json!("session/list"), json!({ "cwd": "/work/shop" })));
        let page = |id: &Value, sessions: Value, next: Option<&str>| json!({ "jsonrpc": "2.0", "id": id, "result": { "sessions": sessions, "nextCursor": next } });
        let one = p.on_message(&page(&s.lines[0]["id"], json!([{ "sessionId": "a", "cwd": "/work/shop", "updatedAt": "2026-01-01T00:00:00Z" }]), Some("c2")));
        assert!(one.events.is_empty(), "not done yet");
        assert_eq!(one.lines[0]["params"], json!({ "cwd": "/work/shop", "cursor": "c2" }));
        let two = p.on_message(&page(&one.lines[0]["id"], json!([{ "sessionId": "b", "cwd": "/work/shop", "updatedAt": "2026-02-01T00:00:00Z" }]), None));
        let [Event::Conversations(list)] = &two.events[..] else { panic!("{:?}", two.events) };
        assert_eq!(list.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(), ["b", "a"]);
    }

    #[test]
    fn a_loaded_conversation_is_collected_into_one_past() {
        let mut p = proto(Resume::Session("old-1".into()));
        p.begin();
        let init = r#"{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"agentCapabilities":{"loadSession":true,"sessionCapabilities":{"resume":{}}}}}"#;
        let s = input(&mut p, init);
        assert_eq!((s.lines[0]["method"].clone(), s.lines[0]["params"]["sessionId"].clone()), (json!("session/load"), json!("old-1")));
        let say = |body: &str| format!(r#"{{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"old-1","update":{body}}}}}"#);
        let chunk = |kind: &str, message: &str, text: &str| say(&format!(r#"{{"sessionUpdate":"{kind}","messageId":"{message}","content":{{"type":"text","text":"{text}"}}}}"#));
        let history = [
            chunk("user_message_chunk", "u1", "What is "),
            chunk("user_message_chunk", "u1", "this?"),
            chunk("agent_thought_chunk", "a1", "..."),
            chunk("agent_thought_chunk", "a1", "more"),
            say(r#"{"sessionUpdate":"tool_call","toolCallId":"p1","title":"bash","kind":"other","rawInput":{"command":"ls"}}"#),
            say(r#"{"sessionUpdate":"tool_call_update","toolCallId":"p1","status":"completed","content":[{"type":"content","content":{"type":"text","text":"a\nb"}}]}"#),
            chunk("agent_message_chunk", "a2", "A tool"),
            chunk("agent_message_chunk", "a2", " box."),
            chunk("user_message_chunk", "u2", "Thanks"),
        ];
        for line in &history {
            assert!(events(&mut p, line).is_empty(), "history is not live");
        }
        let done = input(&mut p, r#"{"jsonrpc":"2.0","id":2,"result":{}}"#);
        let [Event::Past(past), Event::Ready { session, .. }] = &done.events[..] else { panic!("{:?}", done.events) };
        assert_eq!(session, "old-1");
        assert_eq!(
            past,
            &vec![
                Past::User("What is this?".into()),
                Past::Thought,
                Past::Tool { id: "p1".into(), name: "Bash".into(), input: json!({ "command": "ls" }), output: Some("a\nb".into()), error: false },
                Past::Assistant("A tool box.".into()),
                Past::User("Thanks".into()),
            ]
        );
    }

    #[test]
    fn a_long_history_keeps_the_latest_things_and_cuts_long_output() {
        let mut r = Replay::default();
        for i in 0..PAST_MAX + 20 {
            r.update("user_message_chunk", &json!({ "messageId": format!("m{i}"), "content": { "type": "text", "text": format!("q{i}") } }));
        }
        r.update("tool_call", &json!({ "toolCallId": "t", "title": "bash", "rawInput": { "command": "yes" } }));
        r.update("tool_call_update", &json!({ "toolCallId": "t", "status": "completed", "content": [{ "type": "content", "content": { "type": "text", "text": "y".repeat(OUTPUT_MAX + 10) } }] }));
        let past = r.finish();
        assert_eq!(past.len(), PAST_MAX);
        assert_eq!(past[0], Past::User("q21".into()));
        let Some(Past::Tool { output: Some(out), .. }) = past.last() else { panic!("a tool last") };
        assert_eq!(out.chars().count(), OUTPUT_MAX + 1);
    }

    // -- starting

    #[test]
    fn the_handshake_picks_the_way_to_continue_by_what_the_agent_can() {
        let start = |resume: Resume, caps: &str| {
            let mut p = proto(resume);
            p.begin();
            input(&mut p, &format!(r#"{{"jsonrpc":"2.0","id":1,"result":{{"agentCapabilities":{caps}}}}}"#))
        };
        let method = |s: &Step| s.lines.first().map(|l| l["method"].clone()).unwrap_or(Value::Null);
        let resume_only = r#"{"sessionCapabilities":{"list":{},"resume":{}}}"#;
        assert_eq!(method(&start(Resume::Fresh, resume_only)), json!("session/new"));
        assert_eq!(method(&start(Resume::Session("x".into()), resume_only)), json!("session/resume"));
        assert_eq!(method(&start(Resume::Session("x".into()), r#"{"loadSession":true,"sessionCapabilities":{"resume":{}}}"#)), json!("session/load"));
        assert_eq!(method(&start(Resume::Continue, resume_only)), json!("session/list"));
        // No list, or no way to continue: a new conversation for "continue", an error for a named one.
        assert_eq!(method(&start(Resume::Continue, r#"{"sessionCapabilities":{"resume":{}}}"#)), json!("session/new"));
        assert_eq!(method(&start(Resume::Continue, "{}")), json!("session/new"));
        let named = start(Resume::Session("x".into()), "{}");
        assert!(named.kill && matches!(&named.events[..], [Event::Failed(m)] if m.contains("cannot continue")));
    }

    #[test]
    fn pictures_are_image_blocks_before_the_text_when_the_agent_says_it_reads_them() {
        let pic = Picture { mime: "image/png", bytes: vec![1, 2, 3], width: 1, height: 1 };
        let mut p = proto(Resume::Fresh);
        // Until it has said, it is taken to read them.
        assert_eq!(p.images, None);
        p.begin();
        input(&mut p, r#"{"jsonrpc":"2.0","id":1,"result":{"agentCapabilities":{"promptCapabilities":{"image":true}}}}"#);
        input(&mut p, r#"{"jsonrpc":"2.0","id":2,"result":{"sessionId":"s","configOptions":[]}}"#);
        assert_eq!(p.images, Some(true));
        let s = p.send("what is this?", std::slice::from_ref(&pic)).unwrap();
        assert_eq!(s.lines[0]["params"]["prompt"], json!([{ "type": "image", "data": "AQID", "mimeType": "image/png" }, { "type": "text", "text": "what is this?" }]));

        // DeepSeek Harness's handshake says it does not: refused, and text alone is not.
        let mut p = dsh_ready();
        assert_eq!(p.images, Some(false));
        assert_eq!(p.send("x", &[pic]).err().map(|e| e.kind()), Some(io::ErrorKind::Unsupported));
        assert_eq!(p.send("x", &[]).unwrap().lines.len(), 1);
    }

    #[test]
    fn pictures_asked_for_before_the_handshake_are_checked_when_it_is_done() {
        let pic = Picture { mime: "image/jpeg", bytes: vec![9], width: 1, height: 1 };
        let mut p = proto(Resume::Fresh);
        p.begin();
        assert!(p.send("see this", &[pic]).unwrap().lines.is_empty(), "kept for later");
        input(&mut p, DSH_INIT);
        let s = input(&mut p, DSH_NEW);
        assert!(s.lines.is_empty(), "nothing is sent");
        let [Event::Ready { .. }, Event::TurnDone { error: Some(e), .. }] = &s.events[..] else { panic!("{:?}", s.events) };
        assert_eq!(e, "dsh cannot read pictures.");
    }

    #[test]
    fn the_effort_in_force_is_what_the_agent_says_and_a_change_of_it_is_told() {
        let mut p = dsh_ready();
        assert_eq!(p.current_effort().as_deref(), Some("high"));
        let mut s = Step::default();
        p.set_option(Role::Effort, Some("low"), &mut s).unwrap();
        let mut answer: Value = serde_json::from_str(DSH_NEW).unwrap();
        answer["id"] = s.lines[0]["id"].clone();
        answer["result"].as_object_mut().unwrap().remove("sessionId");
        answer["result"]["configOptions"][1]["currentValue"] = json!("low");
        assert_eq!(p.on_message(&answer).events, vec![Event::Effort(Some("low".into()))]);
        // The agent may have no such setting.
        p.config.retain(|o| o.category != "thought_level");
        assert_eq!(p.current_effort(), None);
    }

    #[test]
    fn commands_come_with_what_they_do_and_what_they_take_and_wait_for_the_session() {
        let line = update(r#"{"sessionUpdate":"available_commands_update","availableCommands":[{"name":"web","description":"Search the web","input":{"hint":"what to look for"}},{"name":"init","description":"Set up"},{"description":"no name"}]}"#);
        let commands = vec![
            SlashCommand { name: "web".into(), description: "Search the web".into(), hint: "what to look for".into() },
            SlashCommand { name: "init".into(), description: "Set up".into(), hint: String::new() },
        ];
        let mut p = dsh_ready();
        assert_eq!(events(&mut p, &line), vec![Event::Commands(commands.clone())]);

        // Said before the session is up, they come with it.
        let mut q = proto(Resume::Fresh);
        q.begin();
        input(&mut q, DSH_INIT);
        assert!(events(&mut q, &line).is_empty());
        let up = input(&mut q, DSH_NEW).events;
        assert!(matches!(&up[..], [Event::Ready { commands: names, .. }, Event::Commands(c)] if names == &["web".to_string(), "init".to_string()] && *c == commands), "{up:?}");
    }

    #[test]
    fn a_failure_to_start_or_to_continue_says_why_and_stops_the_program() {
        let mut p = proto(Resume::Fresh);
        p.begin();
        let s = input(&mut p, r#"{"jsonrpc":"2.0","id":1,"error":{"code":-32603,"message":"Internal error: not signed in"}}"#);
        assert_eq!(s.events, vec![Event::Failed("not signed in".into())]);
        assert!(s.kill);
        assert!(p.phase == Phase::Closed);

        let mut p = proto(Resume::Session("gone".into()));
        p.begin();
        input(&mut p, r#"{"jsonrpc":"2.0","id":1,"result":{"agentCapabilities":{"sessionCapabilities":{"resume":{}}}}}"#);
        let s = input(&mut p, r#"{"jsonrpc":"2.0","id":2,"error":{"code":-32602,"message":"Invalid params: session is not resumable: gone"}}"#);
        assert_eq!(s.events, vec![Event::Failed("Could not continue that conversation: Invalid params: session is not resumable: gone".into())]);
    }

    #[test]
    fn deepseek_harness_is_found_on_the_path_or_in_its_app() {
        let dir = std::env::temp_dir().join(format!("mojipad-acp-find-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let in_app = dir.join("dsh");
        std::fs::write(&in_app, "").unwrap();
        assert_eq!(find_dsh(|_| Some(PathBuf::from("/usr/local/bin/dsh")), std::slice::from_ref(&in_app)), Some(PathBuf::from("/usr/local/bin/dsh")));
        assert_eq!(find_dsh(|_| None, std::slice::from_ref(&in_app)), Some(in_app.clone()));
        assert_eq!(find_dsh(|_| None, &[dir.join("missing")]), None);
        let _ = std::fs::remove_dir_all(&dir);

        let o = dsh_options(Path::new("/work/shop"));
        assert_eq!((o.args.clone(), o.cwd.clone(), o.resume.clone()), (vec!["--profile".to_string(), "acp".to_string()], PathBuf::from("/work/shop"), Resume::Fresh));
        assert!(o.program.file_name().is_some_and(|n| n.to_string_lossy().starts_with("dsh")));
    }

    // -- with a program

    /// What the program prints: an ACP agent in shell. It logs what it is sent
    /// (`log.txt`, and `answers.log` for what we answer its questions) and
    /// does what the words of a prompt say.
    #[cfg(unix)]
    const FAKE: &str = r#"printf '%s\n' "$@" > args.txt
printf '\377\376 not text\nWarning: noise on stdout\n\n'
OPTIONS='[{"id":"model","name":"Model","category":"model","type":"select","currentValue":"m1","options":[{"group":"Group","name":"Group","options":[{"value":"m1","name":"Model One"},{"value":"m2","name":"Model Two","description":"Bigger"}]}]},{"id":"reasoning_effort","name":"Effort","category":"thought_level","type":"select","currentValue":"high","options":[{"value":"low","name":"Low"},{"value":"high","name":"High"}]}]'
ONLY_M2='[{"id":"model","name":"Model","category":"model","type":"select","currentValue":"m2","options":[{"value":"m2","name":"Model Two"}]},{"id":"reasoning_effort","name":"Effort","category":"thought_level","type":"select","currentValue":"high","options":[{"value":"low","name":"Low"},{"value":"high","name":"High"}]}]'
LOW='[{"id":"model","name":"Model","category":"model","type":"select","currentValue":"m2","options":[{"value":"m2","name":"Model Two"}]},{"id":"reasoning_effort","name":"Effort","category":"thought_level","type":"select","currentValue":"low","options":[{"value":"low","name":"Low"},{"value":"high","name":"High"}]}]'
SESSIONS='{"sessions":[@LIST@]}'
SID=s-1
pid=0
tool=none
upd() { printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"'"$SID"'","update":'"$1"'}}'; }
finish() { printf '%s\n' '{"jsonrpc":"2.0","id":'"$1"',"result":{"stopReason":"'"$2"'"}}'; }
ask() { printf '%s\n' '{"jsonrpc":"2.0","id":100,"method":"session/request_permission","params":{"sessionId":"'"$SID"'","toolCall":'"$1"',"options":[{"optionId":"always","name":"Always","kind":"allow_always"},{"optionId":"yes","name":"Yes","kind":"allow_once"},{"optionId":"no","name":"No","kind":"reject_once"}]}}'; }
while IFS= read -r line; do
  printf '%s\n' "$line" >> log.txt
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  case "$line" in
    *'"result":{"outcome"'*)
      printf '%s\n' "$line" >> answers.log
      case "$line" in
        *'"optionId":"yes"'*)
          upd '{"sessionUpdate":"tool_call_update","toolCallId":"'"$tool"'","status":"completed","content":[{"type":"content","content":{"type":"text","text":"files"}}]}'
          finish "$pid" end_turn ;;
        *'"optionId":"no"'*)
          upd '{"sessionUpdate":"tool_call_update","toolCallId":"'"$tool"'","status":"failed","content":[{"type":"content","content":{"type":"text","text":"rejected"}}]}'
          finish "$pid" end_turn ;;
      esac ;;
    *'"method":"session/cancel"'*)
      if [ "$tool" != none ]; then
        upd '{"sessionUpdate":"tool_call_update","toolCallId":"'"$tool"'","status":"failed","content":[{"type":"content","content":{"type":"text","text":"Error: tool call aborted"}}]}'
      fi
      finish "$pid" cancelled ;;
    *'"method":"initialize"'*)
      printf '%s\n' '{"jsonrpc":"2.0","id":'"$id"',"result":{"protocolVersion":1,"agentInfo":{"name":"fake-acp"},"agentCapabilities":@CAPS@,"authMethods":[]}}' ;;
    *'"method":"session/new"'*)
      printf '%s\n' '{"jsonrpc":"2.0","id":'"$id"',"result":{"sessionId":"s-1","configOptions":'"$OPTIONS"'}}'
      upd '{"sessionUpdate":"available_commands_update","availableCommands":[{"name":"compact","description":"Shrink","input":{"hint":"<how>"}}]}' ;;
    *'"method":"session/resume"'*|*'"method":"session/load"'*)
      SID=$(printf '%s' "$line" | sed -n 's/.*"sessionId":"\([^"]*\)".*/\1/p')
      if [ "$SID" = gone ]; then
        printf '%s\n' '{"jsonrpc":"2.0","id":'"$id"',"error":{"code":-32602,"message":"Invalid params: session is not resumable: gone"}}'
      else
        case "$line" in
          *'"method":"session/load"'*)
            upd '{"sessionUpdate":"user_message_chunk","messageId":"u1","content":{"type":"text","text":"Earlier question"}}'
            upd '{"sessionUpdate":"agent_thought_chunk","messageId":"a1","content":{"type":"text","text":"hm"}}'
            upd '{"sessionUpdate":"tool_call","toolCallId":"p1","title":"bash","kind":"other","rawInput":{"command":"echo hi"}}'
            upd '{"sessionUpdate":"tool_call_update","toolCallId":"p1","status":"completed","content":[{"type":"content","content":{"type":"text","text":"hi"}}]}'
            upd '{"sessionUpdate":"agent_message_chunk","messageId":"a2","content":{"type":"text","text":"Earlier "}}'
            upd '{"sessionUpdate":"agent_message_chunk","messageId":"a2","content":{"type":"text","text":"answer"}}'
            printf '%s\n' '{"jsonrpc":"2.0","id":'"$id"',"result":{"configOptions":'"$OPTIONS"'}}' ;;
          *) printf '%s\n' '{"jsonrpc":"2.0","id":'"$id"',"result":{"configOptions":'"$OPTIONS"'}}' ;;
        esac
      fi ;;
    *'"method":"session/list"'*)
      printf '%s\n' '{"jsonrpc":"2.0","id":'"$id"',"result":'"$SESSIONS"'}' ;;
    *'"method":"session/set_config_option"'*)
      case "$line" in
        *'"configId":"reasoning_effort"'*'"value":"low"'*) answer="$LOW" ;;
        *) answer="$ONLY_M2" ;;
      esac
      printf '%s\n' '{"jsonrpc":"2.0","id":'"$id"',"result":{"configOptions":'"$answer"'}}' ;;
    *'"method":"session/prompt"'*)
      pid=$id
      case "$line" in
        *'say hello'*)
          upd '{"sessionUpdate":"agent_thought_chunk","content":{"type":"text","text":"hmm"}}'
          upd '{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"hel"}}'
          upd '{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"lo"}}'
          upd '{"sessionUpdate":"usage_update","used":250,"size":1000}'
          finish "$id" end_turn ;;
        *'run ls'*)
          tool=t1
          upd '{"sessionUpdate":"tool_call","toolCallId":"t1","title":"ls","kind":"execute","status":"pending","rawInput":{"command":"ls"}}'
          ask '{"toolCallId":"t1"}' ;;
        *'run rm'*)
          tool=t2
          upd '{"sessionUpdate":"tool_call","toolCallId":"t2","title":"rm","kind":"execute","status":"pending","rawInput":{"command":"rm -rf build"}}'
          ask '{"toolCallId":"t2"}' ;;
        *'edit it'*)
          upd '{"sessionUpdate":"tool_call","toolCallId":"e1","title":"Edit a.txt","kind":"edit","status":"pending","content":[{"type":"diff","path":"/p/a.txt","oldText":"one\ntwo\nthree\n","newText":"one\n2\nthree\n"}]}'
          upd '{"sessionUpdate":"tool_call_update","toolCallId":"e1","status":"completed"}'
          finish "$id" end_turn ;;
        *'ask edit'*)
          tool=e2
          ask '{"toolCallId":"e2","title":"Write b.txt","kind":"edit","content":[{"type":"diff","path":"/p/b.txt","oldText":null,"newText":"new\n"}]}' ;;
        *'ask forever'*)
          tool=t3
          upd '{"sessionUpdate":"tool_call","toolCallId":"t3","title":"ls","kind":"execute","status":"pending","rawInput":{"command":"ls"}}'
          ask '{"toolCallId":"t3"}' ;;
        *'wait forever'*) ;;
        *'refuse'*) finish "$id" refusal ;;
        *'fail'*)
          printf '%s\n' '{"jsonrpc":"2.0","id":'"$id"',"error":{"code":-32603,"message":"Internal error: no API key"}}' ;;
        *) finish "$id" end_turn ;;
      esac ;;
  esac
done
"#;

    #[cfg(unix)]
    const DSH_LIKE: &str = r#"{"mcpCapabilities":{"http":true},"promptCapabilities":{"image":false,"audio":false,"embeddedContext":false},"sessionCapabilities":{"close":{},"list":{},"resume":{}}}"#;
    #[cfg(unix)]
    const SEES_PICTURES: &str = r#"{"promptCapabilities":{"image":true},"sessionCapabilities":{"list":{},"resume":{}}}"#;
    #[cfg(unix)]
    const CAN_LOAD: &str = r#"{"loadSession":true,"sessionCapabilities":{"list":{},"resume":{}}}"#;
    #[cfg(unix)]
    const TWO_SESSIONS: &str = r#"{"sessionId":"new-1","cwd":"HERE","title":"Fix the bug\nsecond line","updatedAt":"2026-01-02T03:04:05Z"},{"sessionId":"old-1","cwd":"HERE"},{"sessionId":"other","cwd":"/elsewhere/entirely"}"#;

    #[cfg(unix)]
    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("mojipad-acp-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[cfg(unix)]
    fn script(dir: &Path, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt as _;
        let path = dir.join("agent");
        std::fs::write(&path, format!("#!/bin/sh\n{body}")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    #[cfg(unix)]
    fn next(rx: &std::sync::mpsc::Receiver<Event>) -> Event {
        rx.recv_timeout(std::time::Duration::from_secs(10)).expect("an event within 10 s")
    }

    /// Start the fake agent with the capabilities and conversations given.
    #[cfg(unix)]
    fn launch(dir: &Path, caps: &str, sessions: &str, resume: Resume) -> (AcpSession, std::sync::mpsc::Receiver<Event>) {
        let body = FAKE.replace("@CAPS@", caps).replace("@LIST@", &sessions.replace("HERE", &dir.to_string_lossy()));
        let (tx, rx) = std::sync::mpsc::channel();
        let opts = AcpOptions { program: script(dir, &body), args: vec!["--profile".into(), "acp".into()], cwd: dir.to_path_buf(), resume, ..Default::default() };
        let session = AcpSession::start(&opts, move |e| {
            let _ = tx.send(e);
        })
        .unwrap();
        (session, rx)
    }

    /// What a start brings: the session, then the commands it announces.
    #[cfg(unix)]
    fn started(rx: &std::sync::mpsc::Receiver<Event>) {
        assert!(matches!(next(rx), Event::Ready { commands, .. } if commands.is_empty()));
        assert_eq!(next(rx), Event::Commands(vec![SlashCommand { name: "compact".into(), description: "Shrink".into(), hint: "<how>".into() }]));
    }

    #[cfg(unix)]
    fn done(rx: &std::sync::mpsc::Receiver<Event>) {
        assert!(matches!(next(rx), Event::TurnDone { error: None, .. }));
    }

    #[cfg(unix)]
    #[test]
    fn a_program_is_started_and_says_what_it_is_and_what_it_offers() {
        let dir = temp("start");
        let (session, rx) = launch(&dir, DSH_LIKE, "", Resume::Fresh);
        assert_eq!(next(&rx), Event::Ready { session: "s-1".into(), model: "Model One".into(), commands: vec![] });
        assert_eq!(next(&rx), Event::Commands(vec![SlashCommand { name: "compact".into(), description: "Shrink".into(), hint: "<how>".into() }]));
        assert!(std::fs::read_to_string(dir.join("args.txt")).unwrap().contains("--profile\nacp"));
        let log = std::fs::read_to_string(dir.join("log.txt")).unwrap();
        assert!(log.lines().next().unwrap().contains(r#""method":"initialize""#) && log.contains(r#""method":"session/new""#) && log.contains(r#""mcpServers":[]"#), "{log}");

        session.request_models().unwrap();
        let efforts = vec!["low".to_string(), "high".to_string()];
        assert_eq!(
            next(&rx),
            Event::Models(vec![
                ModelInfo { value: "m1".into(), name: "Model One".into(), description: "Group".into(), efforts: efforts.clone() },
                ModelInfo { value: "m2".into(), name: "Model Two".into(), description: "Group · Bigger".into(), efforts },
            ])
        );
        // It has told nothing of its use yet, and has said it cannot read pictures.
        session.request_usage().unwrap();
        session.request_effort().unwrap();
        assert_eq!(next(&rx), Event::Effort(Some("high".into())));
        assert!(!session.reads_pictures());
        drop(session);
        assert_eq!(next(&rx), Event::Exited);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_reply_streams_in_and_the_turn_ends() {
        let dir = temp("reply");
        let (session, rx) = launch(&dir, DSH_LIKE, "", Resume::Fresh);
        started(&rx);
        session.send("say hello").unwrap();
        assert_eq!(next(&rx), Event::Thinking("hmm".into()));
        assert_eq!(next(&rx), Event::Text("hel".into()));
        assert_eq!(next(&rx), Event::Text("lo".into()));
        let fill = Limit { window: "context".into(), used: 0.25, resets_at: None, status: None };
        assert_eq!(next(&rx), Event::Limits(vec![fill.clone()]));
        assert_eq!(next(&rx), Event::TurnDone { error: None, cost_usd: None, session: Some("s-1".into()) });
        session.request_usage().unwrap();
        assert_eq!(next(&rx), Event::Usage(Usage { plan: None, limits: vec![fill], session_cost_usd: None }));

        // A turn that fails says why; one the model refuses is an error too.
        session.send("this will fail").unwrap();
        assert_eq!(next(&rx), Event::TurnDone { error: Some("no API key".into()), cost_usd: None, session: Some("s-1".into()) });
        session.send("refuse it").unwrap();
        assert!(matches!(next(&rx), Event::TurnDone { error: Some(e), .. } if e.contains("refused")));
        drop(session);
        assert_eq!(next(&rx), Event::Exited);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_command_waits_for_a_yes_and_goes_no_further_after_a_no() {
        let dir = temp("ask");
        let (session, rx) = launch(&dir, DSH_LIKE, "", Resume::Fresh);
        started(&rx);

        session.send("please run ls").unwrap();
        assert_eq!(next(&rx), Event::ToolStart { id: "t1".into(), name: "Bash".into(), input: json!({ "command": "ls" }) });
        let Event::Permission(q) = next(&rx) else { panic!("a question") };
        assert_eq!((q.id.as_str(), q.tool.as_str(), q.input.clone(), q.reason.clone()), ("100", "Bash", json!({ "command": "ls" }), None));
        session.answer(&q.id, &Decision::Allow(None)).unwrap();
        assert_eq!(next(&rx), Event::ToolResult { id: "t1".into(), text: "files".into(), error: false });
        done(&rx);

        session.send("please run rm").unwrap();
        assert!(matches!(next(&rx), Event::ToolStart { id, .. } if id == "t2"));
        let Event::Permission(q) = next(&rx) else { panic!("a question") };
        session.answer(&q.id, &Decision::Deny("not now".into())).unwrap();
        assert_eq!(next(&rx), Event::ToolResult { id: "t2".into(), text: "rejected".into(), error: true });
        done(&rx);

        // The one-time choice was taken each time, not the first or the always.
        let answers = std::fs::read_to_string(dir.join("answers.log")).unwrap();
        let chosen: Vec<&str> = answers.lines().map(|l| if l.contains(r#""optionId":"yes""#) { "yes" } else if l.contains(r#""optionId":"no""#) { "no" } else { "?" }).collect();
        assert_eq!(chosen, ["yes", "no"]);
        assert!(answers.lines().all(|l| l.contains(r#""id":100"#) && l.contains(r#""outcome":"selected""#)));
        assert!(session.answer("100", &Decision::Allow(None)).is_err(), "answered already");
        drop(session);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn an_edit_is_shown_as_a_patch_with_its_diff_also_when_it_asks() {
        let dir = temp("patch");
        let (session, rx) = launch(&dir, DSH_LIKE, "", Resume::Fresh);
        started(&rx);
        session.send("edit it").unwrap();
        let want = json!({ "changes": [{ "path": "/p/a.txt", "kind": "update", "diff": "@@ -1,3 +1,3 @@\n one\n-two\n+2\n three\n" }] });
        assert_eq!(next(&rx), Event::ToolStart { id: "e1".into(), name: "Patch".into(), input: want });
        assert_eq!(next(&rx), Event::ToolResult { id: "e1".into(), text: String::new(), error: false });
        done(&rx);

        session.send("ask edit").unwrap();
        let new = json!({ "changes": [{ "path": "/p/b.txt", "kind": "add", "diff": "@@ -0,0 +1 @@\n+new\n" }] });
        assert_eq!(next(&rx), Event::ToolStart { id: "e2".into(), name: "Patch".into(), input: new.clone() });
        assert_eq!(next(&rx), Event::Permission(Permission { id: "100".into(), tool: "Patch".into(), input: new, reason: None }));
        session.answer("100", &Decision::Allow(None)).unwrap();
        assert!(matches!(next(&rx), Event::ToolResult { id, error: false, .. } if id == "e2"));
        done(&rx);
        drop(session);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn model_and_effort_reach_the_program_and_its_answers_reach_the_chat() {
        let dir = temp("settings");
        let (session, rx) = launch(&dir, DSH_LIKE, "", Resume::Fresh);
        started(&rx);
        session.set_model(Some("m2")).unwrap();
        // Now only the models of that provider are offered.
        let Event::Models(models) = next(&rx) else { panic!("models") };
        assert_eq!(models.iter().map(|m| m.value.as_str()).collect::<Vec<_>>(), ["m2"]);
        assert_eq!(next(&rx), Event::Ready { session: "s-1".into(), model: "Model Two".into(), commands: vec!["compact".into()] });
        // The effort the chat shows follows what the program says it is now.
        session.set_effort(Some("low")).unwrap();
        assert_eq!(next(&rx), Event::Effort(Some("low".into())));
        session.set_model(Some("Model Two")).unwrap();
        assert_eq!(next(&rx), Event::Effort(Some("high".into())), "a model starts at its own default");
        session.set_effort(None).unwrap();
        session.send("say hello").unwrap();
        loop {
            if matches!(next(&rx), Event::TurnDone { .. }) {
                break;
            }
        }
        let log = std::fs::read_to_string(dir.join("log.txt")).unwrap();
        let sent: Vec<(&str, &str)> = log
            .lines()
            .filter(|l| l.contains("session/set_config_option"))
            .map(|l| {
                let v: Value = serde_json::from_str(l).unwrap();
                (if v["params"]["configId"] == "model" { "model" } else { "effort" }, if v["params"]["value"] == "m2" { "m2" } else if v["params"]["value"] == "low" { "low" } else if v["params"]["value"] == "high" { "high" } else { "?" })
            })
            .collect();
        assert_eq!(sent, [("model", "m2"), ("effort", "low"), ("model", "m2"), ("effort", "high")]);
        assert!(log.contains(r#""sessionId":"s-1""#));

        // It has no modes: full access cannot be set in it.
        assert_eq!(session.set_mode(PERMISSION_FULL_ACCESS).unwrap_err().kind(), io::ErrorKind::Unsupported);
        drop(session);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn what_is_asked_before_the_program_is_ready_is_done_when_it_is() {
        let dir = temp("early");
        let (session, rx) = launch(&dir, DSH_LIKE, "", Resume::Fresh);
        // All of it before the handshake could have been answered.
        session.send("say hello").unwrap();
        session.request_models().unwrap();
        session.request_effort().unwrap();
        session.set_model(Some("m2")).unwrap();
        assert!(matches!(next(&rx), Event::Ready { .. }));
        assert!(matches!(next(&rx), Event::Models(m) if m.len() == 2));
        assert_eq!(next(&rx), Event::Effort(Some("high".into())));
        assert!(matches!(next(&rx), Event::Commands(c) if c.len() == 1));
        assert_eq!(next(&rx), Event::Thinking("hmm".into()));
        assert_eq!(next(&rx), Event::Text("hel".into()));
        assert_eq!(next(&rx), Event::Text("lo".into()));
        assert!(matches!(next(&rx), Event::Limits(_)));
        done(&rx);
        // The model change came after the prompt, as it was asked.
        assert!(matches!(next(&rx), Event::Models(m) if m.len() == 1));
        assert!(matches!(next(&rx), Event::Ready { model, .. } if model == "Model Two"));
        drop(session);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn stopping_ends_the_turn_and_answers_a_waiting_question() {
        let dir = temp("stop");
        let (session, rx) = launch(&dir, DSH_LIKE, "", Resume::Fresh);
        started(&rx);
        session.send("wait forever").unwrap();
        session.interrupt().unwrap();
        // Cancelled is how a stopped turn ends; it is not an error.
        done(&rx);

        session.send("ask forever").unwrap();
        assert!(matches!(next(&rx), Event::ToolStart { id, .. } if id == "t3"));
        assert!(matches!(next(&rx), Event::Permission(_)));
        session.interrupt().unwrap();
        assert_eq!(next(&rx), Event::PermissionCancelled("100".into()));
        assert_eq!(next(&rx), Event::ToolResult { id: "t3".into(), text: "Error: tool call aborted".into(), error: true });
        done(&rx);
        // The program still talks, and it was told in this order: cancel, then the answer.
        session.send("say hello").unwrap();
        loop {
            if matches!(next(&rx), Event::TurnDone { .. }) {
                break;
            }
        }
        let log = std::fs::read_to_string(dir.join("log.txt")).unwrap();
        assert_eq!(log.matches(r#""method":"session/cancel""#).count(), 2);
        let answers = std::fs::read_to_string(dir.join("answers.log")).unwrap();
        assert!(answers.contains(r#""outcome":{"outcome":"cancelled"}"#), "{answers}");
        drop(session);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn an_earlier_conversation_is_loaded_into_one_past_and_continued() {
        let dir = temp("load");
        let (session, rx) = launch(&dir, CAN_LOAD, TWO_SESSIONS, Resume::Session("old-1".into()));
        assert_eq!(
            next(&rx),
            Event::Past(vec![
                Past::User("Earlier question".into()),
                Past::Thought,
                Past::Tool { id: "p1".into(), name: "Bash".into(), input: json!({ "command": "echo hi" }), output: Some("hi".into()), error: false },
                Past::Assistant("Earlier answer".into()),
            ])
        );
        assert_eq!(next(&rx), Event::Ready { session: "old-1".into(), model: "Model One".into(), commands: vec![] });
        let log = std::fs::read_to_string(dir.join("log.txt")).unwrap();
        assert!(log.contains(r#""method":"session/load""#) && log.contains(r#""sessionId":"old-1""#), "{log}");
        // What it says now is live again.
        session.send("say hello").unwrap();
        assert_eq!(next(&rx), Event::Thinking("hmm".into()));
        drop(session);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn an_agent_that_only_resumes_shows_no_past_and_a_missing_conversation_fails() {
        let dir = temp("resume");
        let (session, rx) = launch(&dir, DSH_LIKE, TWO_SESSIONS, Resume::Session("old-1".into()));
        assert_eq!(next(&rx), Event::Ready { session: "old-1".into(), model: "Model One".into(), commands: vec![] });
        assert!(std::fs::read_to_string(dir.join("log.txt")).unwrap().contains(r#""method":"session/resume""#));
        drop(session);
        assert_eq!(next(&rx), Event::Exited);

        let (_session, rx) = launch(&dir, DSH_LIKE, TWO_SESSIONS, Resume::Session("gone".into()));
        assert!(matches!(next(&rx), Event::Failed(m) if m.contains("is not resumable: gone")));
        assert_eq!(next(&rx), Event::Exited);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn continue_takes_the_newest_conversation_of_the_project_or_starts_a_new_one() {
        let dir = temp("continue");
        let (session, rx) = launch(&dir, DSH_LIKE, TWO_SESSIONS, Resume::Continue);
        assert!(matches!(next(&rx), Event::Ready { session, .. } if session == "new-1"));
        let log = std::fs::read_to_string(dir.join("log.txt")).unwrap();
        assert!(log.contains(r#""method":"session/list""#) && log.contains(r#""method":"session/resume""#) && log.contains(r#""sessionId":"new-1""#), "{log}");

        // The list for the history menu: this project's, newest first, titled.
        session.request_conversations().unwrap();
        assert_eq!(
            next(&rx),
            Event::Conversations(vec![
                Conversation { id: "new-1".into(), title: "Fix the bug".into(), updated: Some(1_767_323_045) },
                Conversation { id: "old-1".into(), title: "old-1".into(), updated: None },
            ])
        );
        drop(session);
        assert_eq!(next(&rx), Event::Exited);

        let (session, rx) = launch(&dir, DSH_LIKE, "", Resume::Continue);
        started(&rx);
        session.request_conversations().unwrap();
        assert_eq!(next(&rx), Event::Conversations(vec![]));
        drop(session);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_program_that_dies_at_the_start_says_why() {
        let dir = temp("dies");
        let (tx, rx) = std::sync::mpsc::channel();
        let opts = AcpOptions { program: script(&dir, "echo 'Not logged in. Run agent login.' >&2\nexit 3\n"), cwd: dir.clone(), ..Default::default() };
        let _session = AcpSession::start(&opts, move |e| {
            let _ = tx.send(e);
        })
        .unwrap();
        assert_eq!(next(&rx), Event::Failed("Not logged in. Run agent login.".into()));
        assert_eq!(next(&rx), Event::Exited);

        // Gone without a word is a failure of the start too.
        let (tx, rx) = std::sync::mpsc::channel();
        let opts = AcpOptions { program: script(&dir, "exit 0\n"), cwd: dir.clone(), ..Default::default() };
        let _session = AcpSession::start(&opts, move |e| {
            let _ = tx.send(e);
        })
        .unwrap();
        assert_eq!(next(&rx), Event::Failed("agent stopped before it was ready.".into()));
        assert_eq!(next(&rx), Event::Exited);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_program_that_refuses_the_handshake_is_stopped_with_its_reason() {
        let dir = temp("refuses");
        let body = "IFS= read -r line\nprintf '%s\\n' '{\"jsonrpc\":\"2.0\",\"id\":1,\"error\":{\"code\":-32603,\"message\":\"Internal error: please sign in\"}}'\nexec sleep 30\n";
        let (tx, rx) = std::sync::mpsc::channel();
        let opts = AcpOptions { program: script(&dir, body), cwd: dir.clone(), ..Default::default() };
        let session = AcpSession::start(&opts, move |e| {
            let _ = tx.send(e);
        })
        .unwrap();
        assert_eq!(next(&rx), Event::Failed("please sign in".into()));
        // It is killed, not waited for.
        assert_eq!(next(&rx), Event::Exited);
        assert_eq!(session.send("hello").unwrap_err().kind(), io::ErrorKind::BrokenPipe);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn pictures_go_to_an_agent_that_reads_them_and_are_refused_by_one_that_does_not() {
        let pic = Picture { mime: "image/png", bytes: vec![1, 2, 3], width: 1, height: 1 };
        let dir = temp("sees");
        let (session, rx) = launch(&dir, SEES_PICTURES, "", Resume::Fresh);
        started(&rx);
        assert!(session.reads_pictures());
        session.send_with_pictures("what is this?", std::slice::from_ref(&pic)).unwrap();
        done(&rx);
        let log = std::fs::read_to_string(dir.join("log.txt")).unwrap();
        let prompt = log.lines().find(|l| l.contains(r#""method":"session/prompt""#)).unwrap();
        // Compared as JSON: the order of an object's keys is not what is promised.
        let sent: Value = serde_json::from_str(prompt).unwrap();
        assert_eq!(sent["params"]["prompt"], json!([{ "type": "image", "data": "AQID", "mimeType": "image/png" }, { "type": "text", "text": "what is this?" }]), "{prompt}");
        drop(session);
        let _ = std::fs::remove_dir_all(&dir);

        // DeepSeek Harness's own handshake says no.
        let dir = temp("blind");
        let (session, rx) = launch(&dir, DSH_LIKE, "", Resume::Fresh);
        started(&rx);
        assert!(!session.reads_pictures());
        assert_eq!(session.send_with_pictures("what is this?", &[pic]).unwrap_err().kind(), io::ErrorKind::Unsupported);
        // Text is still welcome, and nothing of the refused message was sent.
        session.send_with_pictures("say hello", &[]).unwrap();
        assert_eq!(next(&rx), Event::Thinking("hmm".into()));
        let log = std::fs::read_to_string(dir.join("log.txt")).unwrap();
        assert!(!log.contains("what is this?"), "{log}");
        drop(session);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_missing_program_is_an_error_not_a_hang() {
        let opts = AcpOptions { program: PathBuf::from("/nonexistent/agent"), cwd: std::env::temp_dir(), ..Default::default() };
        assert!(AcpSession::start(&opts, |_| {}).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn a_program_that_ignores_the_goodbye_is_killed() {
        let dir = temp("deaf");
        let (tx, rx) = std::sync::mpsc::channel();
        let opts = AcpOptions { program: script(&dir, "exec sleep 60\n"), cwd: dir.clone(), ..Default::default() };
        let session = AcpSession::start(&opts, move |e| {
            let _ = tx.send(e);
        })
        .unwrap();
        drop(session);
        assert_eq!(next(&rx), Event::Exited);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Talks to the real DeepSeek Harness, which costs a little of its balance:
    /// `cargo test -p mojipad-core --lib real_dsh -- --ignored --nocapture`.
    ///
    /// It needs a DeepSeek login in the Harness app, or `DEEPSEEK_API_KEY` in
    /// the environment (the default model is the API's). Set `MOJIPAD_DSH_MODEL`
    /// to pick another one, by its value or its name. DeepSeek Harness keeps a
    /// record of the session in its own folder (`~/.dsh/sessions`).
    #[ignore = "calls the real DeepSeek Harness and costs a little of its balance"]
    #[test]
    fn real_dsh_answers_a_tiny_question_in_a_new_folder() {
        struct Cleanup(PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let dir = std::env::temp_dir().join(format!("mojipad-real-dsh-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let _cleanup = Cleanup(dir.clone());
        let (tx, rx) = std::sync::mpsc::channel();
        let mut opts = dsh_options(&dir);
        opts.model = std::env::var("MOJIPAD_DSH_MODEL").ok();
        opts.effort = Some("off".into());
        let session = AcpSession::start(&opts, move |e| {
            let _ = tx.send(e);
        })
        .unwrap();
        session.request_models().unwrap();
        session.request_usage().unwrap();
        session.send("Reply with the single word ok.").unwrap();
        let mut reply = String::new();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(120);
        while std::time::Instant::now() < deadline {
            let Ok(e) = rx.recv_timeout(std::time::Duration::from_secs(60)) else { break };
            eprintln!("EVENT {e:?}");
            match e {
                Event::Text(t) => reply.push_str(&t),
                Event::Models(m) => assert!(!m.is_empty() && !m[0].efforts.is_empty(), "models with efforts: {m:?}"),
                Event::TurnDone { error, session: id, .. } => {
                    assert_eq!(error, None);
                    assert!(id.is_some());
                    assert!(reply.to_lowercase().contains("ok"), "{reply:?}");
                    return;
                }
                Event::Failed(why) => panic!("failed: {why}"),
                _ => {}
            }
        }
        panic!("the turn did not end");
    }
}
