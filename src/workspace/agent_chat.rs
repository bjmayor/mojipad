//! Claude Code's conversation, drawn by Mojipad: the AI panel's native chat.
//!
//! Claude Code runs as a program speaking JSON lines (`mojipad_core::agent_host`),
//! and this shows what it says: replies as they stream, what it thought, the
//! tools it uses with their input and output, and its questions about
//! permission. Like the VS Code extension, and unlike a terminal, typing never
//! waits for a screen to be redrawn.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

use futures::StreamExt as _;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, IconName, Sizable as _, WindowExt as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Textarea, TextareaState},
    menu::{DropdownMenu as _, PopupMenu, PopupMenuItem},
    text::TextView,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use mojipad_core::agent_host::{self, AgentSession, ClaudeOptions, ClaudeSession, Conversation, Decision, Event, Limit, ModelInfo, Past, Resume, SlashCommand, Usage};
use mojipad_core::ai::image::{self as picture, Picture};
use mojipad_core::fuzzy;
use mojipad_core::claude_history;
use mojipad_core::acp_host::{self, AcpSession};
use mojipad_core::codex_host::{CodexOptions, CodexSession};
use serde_json::Value;

use super::Workspace;
use crate::i18n::tr;

/// How far a tool call has got.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Mark {
    Running,
    Done,
    Failed,
}

/// One thing in the conversation.
#[derive(Clone, Debug)]
pub(super) enum Entry {
    User(String),
    /// A reply, and the time it started.
    Assistant { text: String, at: String },
    /// It is thinking, or thought for this many seconds.
    Thought { secs: Option<u64> },
    /// It thought here, in an earlier part of the conversation (how long is not kept).
    Reasoned,
    /// Pictures the user sent with the next message.
    Pictures(Vec<Arc<gpui_kit::Image>>),
    /// A list to pick from, opened by a command that has no screen of its own here.
    Choose { what: Choose, done: Option<String> },
    Tool { id: String, name: String, input: Value, output: Option<String>, mark: Mark },
    /// A tool waits for yes or no.
    Ask { id: String, tool: String, input: Value, reason: Option<String>, answer: Option<bool> },
    Note(String),
    Error(String),
}

/// The permission modes the chat offers, with what each is called.
/// What a picker card lets the user choose.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Choose {
    Model,
    Effort,
    History,
}

type Mode = (&'static str, &'static str, &'static str);

const CLAUDE_MODES: [Mode; 4] = [
    ("default", "询问", "Ask first"),
    ("acceptEdits", "自动接受修改", "Accept edits"),
    ("plan", "只做计划", "Plan only"),
    (FULL_ACCESS, "完全访问", "Full Access"),
];

/// DeepSeek Harness asks when a command needs more than the project folder; it has no other modes here.
const DEEPSEEK_MODES: [Mode; 2] = [("default", "按需询问", "Ask when needed"), (FULL_ACCESS, "完全访问", "Full Access")];

const CODEX_MODES: [Mode; 3] = [("default", "询问", "Ask first"), ("read-only", "只读", "Read only"), (FULL_ACCESS, "完全访问", "Full Access")];

/// The mode that never asks, the same id for every agent. The session is
/// started allowed to switch to it, so choosing it needs no restart; it is only
/// ever entered after a confirmation.
const FULL_ACCESS: &str = agent_host::PERMISSION_FULL_ACCESS;

/// Which agent a chat talks to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Claude,
    Codex,
    #[allow(dead_code)]
    DeepSeek,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Kind::Claude => "Claude Code",
            Kind::Codex => "Codex",
            Kind::DeepSeek => "DeepSeek",
        }
    }

    /// The permission modes its menu offers (none: the agent has no such choice).
    fn modes(self) -> &'static [Mode] {
        match self {
            Kind::Claude => &CLAUDE_MODES,
            Kind::Codex => &CODEX_MODES,
            Kind::DeepSeek => &DEEPSEEK_MODES,
        }
    }
}

/// Where a session starts from.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Start {
    /// A new conversation.
    Fresh,
    /// The project's latest one, when it has one.
    Last,
    /// This one (a history entry).
    Conversation(String),
}

/// A conversation with one agent in one project.
pub(super) struct AgentChat {
    pub root: Option<PathBuf>,
    pub kind: Kind,
    pub entries: Vec<Entry>,
    pub input: Entity<TextareaState>,
    session: Option<Box<dyn AgentSession>>,
    /// The project's earlier conversations, newest first, for the history menu.
    conversations: Vec<Conversation>,
    /// The one on screen, once known.
    current: Option<String>,
    /// The folder the agent runs in.
    cwd: PathBuf,
    /// Claude Code's config folder when the setting names one.
    config: Option<PathBuf>,
    starting: bool,
    /// Said while no session was up: sent once it is.
    waiting: Vec<(String, Vec<Picture>)>,
    /// Pictures pasted into the box, waiting for the message.
    pictures: Vec<(Picture, Arc<gpui_kit::Image>)>,
    /// The last message that went out (as sent), for "Retry".
    last_sent: Option<(String, Vec<Picture>)>,
    /// The slash commands and skills on offer.
    slash: Vec<SlashCommand>,
    /// Those that only work in a terminal.
    terminal_only: Vec<String>,
    /// The project's files, for `@` (relative paths).
    files: Vec<String>,
    /// The menu under the box: what it was about (the word being typed) and the row picked.
    menu: (String, usize),
    /// A word whose menu was closed with Esc.
    menu_closed: Option<String>,
    pub busy: bool,
    /// The turn is being stopped by the user.
    stopping: bool,
    /// The model the user picked, else what Claude Code runs.
    model: Option<String>,
    /// The effort level the user picked (kept for sessions started later).
    effort: Option<String>,
    /// The level the agent says applies now.
    effort_applied: Option<String>,
    /// The agent is trying a failed request again: (try, of how many, seconds before it).
    retrying: Option<(u32, u32, u64)>,
    running_model: String,
    models: Vec<ModelInfo>,
    mode: &'static str,
    usage: Option<Usage>,
    limits: Vec<Limit>,
    banner_closed: bool,
    scroll: ScrollHandle,
    thinking_since: Option<Instant>,
    expanded: HashSet<usize>,
    /// What was picked for each question the agent asked, by the question's id:
    /// per question, the indices of the chosen options.
    picks: HashMap<String, Vec<Vec<usize>>>,
    _pump: Option<Task<()>>,
}

/// What the menu under the box is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MenuKind {
    Slash,
    File,
}

/// One row of that menu.
struct MenuItem {
    label: String,
    detail: String,
    /// What the box holds once it is picked.
    text: String,
    /// The command's name, for a slash row.
    name: String,
}

const MENU_ROWS: usize = 8;

impl AgentChat {
    /// The menu for what is typed: typing `/` lists commands, a word starting
    /// with `@` lists the project's files. (Kind, the word it is about, rows.)
    fn menu_rows(&self, typed: &str) -> Option<(MenuKind, String, Vec<MenuItem>)> {
        if typed.starts_with('/') && !typed.contains(char::is_whitespace) {
            if self.menu_closed.as_deref() == Some(typed) {
                return None;
            }
            let query = &typed[1..];
            let mut picked: Vec<usize> = if query.is_empty() {
                (0..self.slash.len().min(MENU_ROWS)).collect()
            } else {
                fuzzy::rank(query, self.slash.iter().map(|c| c.name.as_str()), MENU_ROWS).into_iter().map(|(i, _)| i).collect()
            };
            // Commands that start with what is typed come first, as in a terminal.
            picked.sort_by_key(|i| !self.slash[*i].name.starts_with(query));
            let rows: Vec<MenuItem> = picked
                .into_iter()
                .map(|i| {
                    let c = &self.slash[i];
                    let terminal = self.terminal_only.contains(&c.name);
                    let mut detail = c.description.lines().next().unwrap_or("").to_string();
                    if terminal {
                        detail = format!("{} {detail}", tr("（只能在终端里用）", "(terminal only)"));
                    }
                    MenuItem { label: if c.hint.is_empty() { format!("/{}", c.name) } else { format!("/{} {}", c.name, c.hint) }, detail, text: format!("/{} ", c.name), name: c.name.clone() }
                })
                .collect();
            return (!rows.is_empty()).then(|| (MenuKind::Slash, typed.to_string(), rows));
        }
        let token = typed.rsplit(char::is_whitespace).next().unwrap_or("");
        let query = token.strip_prefix('@')?;
        if self.menu_closed.as_deref() == Some(token) {
            return None;
        }
        let picked: Vec<usize> = if query.is_empty() {
            (0..self.files.len().min(MENU_ROWS)).collect()
        } else {
            fuzzy::rank(query, self.files.iter().map(String::as_str), MENU_ROWS).into_iter().map(|(i, _)| i).collect()
        };
        let before = &typed[..typed.len() - token.len()];
        let rows: Vec<MenuItem> = picked
            .into_iter()
            .map(|i| {
                let path = &self.files[i];
                MenuItem { label: path.clone(), detail: String::new(), text: format!("{before}@{path} "), name: String::new() }
            })
            .collect();
        (!rows.is_empty()).then(|| (MenuKind::File, token.to_string(), rows))
    }

    /// The row picked in the menu about `token`.
    fn menu_selected(&self, token: &str, rows: usize) -> usize {
        if self.menu.0 == token { self.menu.1.min(rows.saturating_sub(1)) } else { 0 }
    }

    fn new(root: Option<PathBuf>, kind: Kind, window: &mut Window, cx: &mut Context<Workspace>) -> Self {
        let input = cx.new(|cx| {
            TextareaState::new(window, cx).auto_grow(2, 8).placeholder(tr("问点什么…（回车发送，⇧回车换行）", "Ask anything… (Enter sends, Shift+Enter for a new line)"))
        });
        AgentChat {
            root,
            kind,
            entries: Vec::new(),
            input,
            session: None,
            conversations: Vec::new(),
            current: None,
            cwd: PathBuf::new(),
            config: None,
            starting: false,
            waiting: Vec::new(),
            pictures: Vec::new(),
            last_sent: None,
            slash: Vec::new(),
            terminal_only: Vec::new(),
            files: Vec::new(),
            menu: (String::new(), 0),
            menu_closed: None,
            busy: false,
            stopping: false,
            model: None,
            effort: None,
            effort_applied: None,
            retrying: None,
            running_model: String::new(),
            models: Vec::new(),
            mode: "default",
            usage: None,
            limits: Vec::new(),
            banner_closed: false,
            scroll: ScrollHandle::new(),
            thinking_since: None,
            expanded: HashSet::new(),
            picks: HashMap::new(),
            _pump: None,
        }
    }

    /// A thinking spell ends: say how long it took.
    fn finish_thought(&mut self) {
        if let Some(since) = self.thinking_since.take()
            && let Some(Entry::Thought { secs }) = self.entries.iter_mut().rev().find(|e| matches!(e, Entry::Thought { secs: None }))
        {
            *secs = Some(since.elapsed().as_secs());
        }
    }

    /// The most-used limit that is close to running out.
    fn warning(&self) -> Option<&Limit> {
        self.limits.iter().filter(|l| l.used >= 0.75 || l.status.as_deref().is_some_and(|s| s != "allowed")).max_by(|a, b| a.used.total_cmp(&b.used))
    }

    /// The effort levels of the model in use (the first listed model's until one is chosen).
    fn efforts(&self) -> Vec<String> {
        let chosen = self.model.as_deref().and_then(|v| self.models.iter().find(|m| m.value == v));
        chosen.or_else(|| self.models.first()).map(|m| m.efforts.clone()).unwrap_or_default()
    }

    fn model_name(&self) -> String {
        let value = self.model.as_deref().unwrap_or("");
        self.models
            .iter()
            .find(|m| m.value == value)
            .map(|m| m.name.clone())
            .or_else(|| (!self.running_model.is_empty()).then(|| self.running_model.clone()))
            .unwrap_or_else(|| tr("模型", "Model").to_string())
    }
}

/// What a session is started with.
struct Launch {
    /// The program, when the settings name one (else it is looked up).
    program: Option<String>,
    cwd: PathBuf,
    /// Claude Code's config folder, when the settings name one.
    config: Option<PathBuf>,
    mode: String,
    model: Option<String>,
    effort: Option<String>,
    /// Claude in Chrome on or off, or Claude Code's own choice (`None`).
    chrome: Option<bool>,
}

/// Claude Code's name for a mode id of ours.
fn claude_mode(mode: &str) -> &str {
    if mode == FULL_ACCESS { "bypassPermissions" } else { mode }
}

/// Start Claude Code: which earlier conversation it continues is settled here,
/// from its transcripts, and what was said in it goes to the chat first.
/// Returns the session and the id of the conversation it continues.
fn start_claude(launch: Launch, start: Start, events: futures::channel::mpsc::UnboundedSender<Event>) -> Result<(Box<dyn AgentSession>, Option<String>), String> {
    let Launch { program, cwd, config, mode, model, effort, chrome } = launch;
    let program = program
        .map(PathBuf::from)
        .or_else(|| mojipad_core::servers::which("claude"))
        .ok_or_else(|| tr("没有找到 Claude Code。先安装它（claude 命令），再回到这里。", "Claude Code isn't installed. Install it (the claude command), then come back.").to_string())?;
    // Where it keeps its files: the setting, else what Claude Code itself would use.
    let mut env: Vec<(String, String)> = config.iter().map(|c| ("CLAUDE_CONFIG_DIR".to_string(), c.to_string_lossy().into_owned())).collect();
    // Claude Code records who started a conversation, and the terminal's /resume hides the ones
    // started as `sdk-cli` (what a program speaking stream-json is taken for). Under its own name
    // the conversation is listed there like any other.
    env.push(("CLAUDE_CODE_ENTRYPOINT".to_string(), "mojipad".to_string()));
    let config = config.or_else(claude_history::config_dir);
    let list = config.as_deref().map(|c| claude_history::conversations(c, &cwd)).unwrap_or_default();
    let id = match &start {
        Start::Fresh => None,
        Start::Last => list.first().map(|c| c.id.clone()),
        Start::Conversation(id) => Some(id.clone()),
    };
    let past = match (&id, config.as_deref()) {
        (Some(id), Some(c)) => claude_history::history(c, &cwd, id),
        _ => Vec::new(),
    };
    let _ = events.unbounded_send(Event::Conversations(list));
    if !past.is_empty() {
        let _ = events.unbounded_send(Event::Past(past));
    }
    let opts = ClaudeOptions {
        program,
        cwd,
        resume: id.clone().map_or(Resume::Fresh, Resume::Session),
        permission_mode: Some(claude_mode(&mode).to_string()),
        model,
        env,
        // The first lets the mode menu switch to Full Access without restarting; it is not on by itself.
        extra_args: ["--allow-dangerously-skip-permissions".to_string()]
            .into_iter()
            .chain(effort.into_iter().flat_map(|e| ["--effort".to_string(), e]))
            .chain(chrome.map(|on| if on { "--chrome" } else { "--no-chrome" }.to_string()))
            .collect(),
    };
    let session = ClaudeSession::start(&opts, move |e| drop(events.unbounded_send(e))).map_err(|e| format!("{}{e}", tr("无法启动 Claude Code：", "Can't start Claude Code: ")))?;
    Ok((Box::new(session), id))
}

/// Start Codex. It lists its own conversations and says what was said in the
/// one it continues, so there is nothing to read here.
fn start_codex(launch: Launch, start: Start, events: futures::channel::mpsc::UnboundedSender<Event>) -> Result<(Box<dyn AgentSession>, Option<String>), String> {
    let program = launch
        .program
        .map(PathBuf::from)
        .or_else(|| mojipad_core::servers::which("codex"))
        .ok_or_else(|| tr("没有找到 Codex。先安装它（codex 命令），再回到这里。", "Codex isn't installed. Install it (the codex command), then come back.").to_string())?;
    let (resume, current) = match start {
        Start::Fresh => (Resume::Fresh, None),
        Start::Last => (Resume::Continue, None),
        Start::Conversation(id) => (Resume::Session(id.clone()), Some(id)),
    };
    let opts = CodexOptions { program, cwd: launch.cwd, resume, model: launch.model, effort: launch.effort, mode: Some(launch.mode), ..Default::default() };
    let session = CodexSession::start(&opts, move |e| drop(events.unbounded_send(e))).map_err(|e| format!("{}{e}", tr("无法启动 Codex：", "Can't start Codex: ")))?;
    Ok((Box::new(session), current))
}

/// Start DeepSeek Harness (`dsh --profile acp`). It cannot change how much it may do
/// in a running session, so Full Access is a way of starting it.
fn start_deepseek(launch: Launch, start: Start, events: futures::channel::mpsc::UnboundedSender<Event>) -> Result<(Box<dyn AgentSession>, Option<String>), String> {
    let mut opts = acp_host::dsh_options(&launch.cwd);
    match launch.program {
        Some(program) => opts.program = PathBuf::from(program),
        None if acp_host::dsh_program().is_none() => {
            return Err(tr("没有找到 DeepSeek Harness（dsh 命令）。先安装它（deepseek.com/harness），再回到这里。", "DeepSeek Harness (the dsh command) isn't installed. Install it (deepseek.com/harness), then come back.").to_string());
        }
        None => {}
    }
    let current = match &start {
        Start::Conversation(id) => Some(id.clone()),
        _ => None,
    };
    opts.resume = match start {
        Start::Fresh => Resume::Fresh,
        Start::Last => Resume::Continue,
        Start::Conversation(id) => Resume::Session(id),
    };
    opts.model = launch.model;
    opts.effort = launch.effort;
    if launch.mode == FULL_ACCESS {
        opts = acp_host::dsh_full_access(opts);
    }
    let session = AcpSession::start(&opts, move |e| drop(events.unbounded_send(e))).map_err(|e| format!("{}{e}", tr("无法启动 DeepSeek Harness：", "Can't start DeepSeek Harness: ")))?;
    Ok((Box::new(session), current))
}

/// "3 小时前".
fn ago(unix: i64) -> String {
    let secs = (now_secs() - unix).max(0);
    match secs {
        0..=59 => tr("刚刚", "just now").to_string(),
        60..=3599 => format!("{} {}", secs / 60, tr("分钟前", "min ago")),
        3600..=86_399 => format!("{} {}", secs / 3600, tr("小时前", "h ago")),
        _ => format!("{} {}", secs / 86_400, tr("天前", "d ago")),
    }
}

/// What was said earlier, as the chat shows it.
fn entry_of(past: Past) -> Entry {
    match past {
        Past::User(t) => Entry::User(t),
        Past::Assistant(text) => Entry::Assistant { text, at: String::new() },
        Past::Thought => Entry::Reasoned,
        Past::Tool { id, name, input, output, error } => {
            let mark = if error { Mark::Failed } else { Mark::Done };
            Entry::Tool { id, name, input, output, mark }
        }
    }
}

fn now_secs() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

/// A window's name for people: `seven_day` → "weekly".
fn window_name(window: &str) -> String {
    match window {
        "five_hour" => tr("5 小时", "5-hour").into(),
        "seven_day" => tr("每周", "weekly").into(),
        "seven_day_opus" => tr("每周 Opus", "weekly Opus").into(),
        "seven_day_sonnet" => tr("每周 Sonnet", "weekly Sonnet").into(),
        "context" => tr("上下文", "context").into(),
        other => other.replace('_', " "),
    }
}

/// "1 天 18 小时" until a reset.
fn reset_in(resets_at: i64) -> String {
    let (d, h, m) = agent_host::time_until(resets_at, now_secs());
    if d > 0 {
        format!("{d} {} {h} {}", tr("天", "d"), tr("小时", "h"))
    } else if h > 0 {
        format!("{h} {} {m} {}", tr("小时", "h"), tr("分钟", "min"))
    } else {
        format!("{m} {}", tr("分钟", "min"))
    }
}

/// What a tool call is about, for its title: the description it gave, or its target.
fn tool_subject(name: &str, input: &Value, root: Option<&std::path::Path>) -> String {
    let s = |k: &str| input.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    let rel = |p: String| root.and_then(|r| std::path::Path::new(&p).strip_prefix(r).ok().map(|x| x.display().to_string())).unwrap_or(p);
    match name {
        "Bash" => {
            let d = s("description");
            if d.is_empty() { s("command").lines().next().unwrap_or("").to_string() } else { d }
        }
        "Read" | "Write" | "Edit" | "MultiEdit" | "NotebookEdit" => rel(s("file_path")),
        "Patch" => {
            let paths: Vec<String> = input["changes"].as_array().map(|a| a.iter().filter_map(|c| c["path"].as_str()).map(|p| rel(p.to_string())).collect()).unwrap_or_default();
            paths.join(", ")
        }
        "Grep" | "Glob" => s("pattern"),
        "WebFetch" => s("url"),
        "WebSearch" => s("query"),
        "Task" | "Agent" => s("description"),
        _ => String::new(),
    }
}

/// The lines of `text`, at most `n`, and whether there were more.
fn head(text: &str, n: usize) -> (String, bool) {
    let lines: Vec<&str> = text.lines().collect();
    (lines.iter().take(n).copied().collect::<Vec<_>>().join("\n"), lines.len() > n)
}

impl Workspace {
    // -----------------------------------------------------------------
    // State

    fn native_ix(&self) -> Option<usize> {
        let kind = self.native_kind()?;
        self.agent_chats.iter().position(|c| c.root == self.sidebar.root && c.kind == kind)
    }

    pub(super) fn native_chat(&self) -> Option<&AgentChat> {
        self.native_ix().map(|i| &self.agent_chats[i])
    }

    fn native_chat_mut(&mut self, window: &mut Window, cx: &mut Context<Self>) -> &mut AgentChat {
        let i = match self.native_ix() {
            Some(i) => i,
            None => {
                let chat = AgentChat::new(self.sidebar.root.clone(), self.native_kind().unwrap_or(Kind::Claude), window, cx);
                self.agent_chats.push(chat);
                self.agent_chats.len() - 1
            }
        };
        &mut self.agent_chats[i]
    }

    /// The chat of `kind` in the project at `root`, which an agent's events belong to.
    fn chat_of(&mut self, root: &Option<PathBuf>, kind: Kind) -> Option<&mut AgentChat> {
        self.agent_chats.iter_mut().find(|c| &c.root == root && c.kind == kind)
    }

    pub(super) fn native_input_focused(&self, window: &Window, cx: &App) -> bool {
        self.native_chat().is_some_and(|c| c.input.focus_handle(cx).is_focused(window))
    }

    pub(super) fn focus_native_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let handle = self.native_chat_mut(window, cx).input.focus_handle(cx);
        window.focus(&handle, cx);
    }

    // -----------------------------------------------------------------
    // The program

    /// Make sure the agent runs for this project (`fresh`: a new conversation).
    pub(super) fn ensure_native(&mut self, fresh: bool, window: &mut Window, cx: &mut Context<Self>) {
        let start = if fresh || !self.resume_agent() { Start::Fresh } else { Start::Last };
        self.start_native(start, fresh, window, cx);
    }

    /// An earlier conversation, chosen in the history menu.
    pub(super) fn native_open_conversation(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.start_native(Start::Conversation(id.to_string()), true, window, cx);
    }

    /// Start the agent (`reset`: drop what is on screen and the running session first).
    fn start_native(&mut self, start: Start, reset: bool, window: &mut Window, cx: &mut Context<Self>) {
        let files_root = self.default_root();
        let cwd = self.default_root().or_else(dirs::home_dir).unwrap_or_default();
        let chrome = self.settings.claude_chrome;
        let program = match self.native_kind() {
            Some(Kind::Codex) => self.settings.codex_command.clone(),
            Some(Kind::DeepSeek) => self.settings.deepseek_command.clone(),
            _ => self.settings.claude_command.clone(),
        }
        .filter(|c| !c.trim().is_empty());
        let config = self.settings.claude_config_dir.clone().filter(|d| !d.trim().is_empty()).map(PathBuf::from);
        let full_access = self.agent_full_access();
        let chat = self.native_chat_mut(window, cx);
        let kind = chat.kind;
        // Full Access lasts for the conversation it was confirmed in, unless the
        // project is set to always use it.
        if full_access {
            chat.mode = FULL_ACCESS;
        } else if reset && chat.mode == FULL_ACCESS {
            chat.mode = "default";
        }
        if reset {
            chat.session = None;
            chat._pump = None;
            chat.starting = false;
            chat.entries.clear();
            chat.busy = false;
            chat.stopping = false;
            chat.thinking_since = None;
            chat.expanded.clear();
            chat.current = None;
        }
        if chat.session.is_some() || chat.starting {
            return;
        }
        chat.starting = true;
        chat.cwd = cwd.clone();
        chat.config = config.clone();
        let root = chat.root.clone();
        let mode = chat.mode.to_string();
        let model = chat.model.clone();
        let effort = chat.effort.clone();
        let (tx, mut rx) = futures::channel::mpsc::unbounded::<Event>();
        let begin = cx.background_executor().spawn(async move {
            match kind {
                Kind::Claude => start_claude(Launch { program, cwd, config, mode, model, effort, chrome }, start, tx),
                Kind::Codex => start_codex(Launch { program, cwd, config, mode, model, effort, chrome }, start, tx),
                Kind::DeepSeek => start_deepseek(Launch { program, cwd, config, mode, model, effort, chrome }, start, tx),
            }
        });
        let pump_root = root.clone();
        let chat = self.native_chat_mut(window, cx);
        chat._pump = Some(cx.spawn_in(window, async move |this, cx| {
            match begin.await {
                Ok((session, id)) => {
                    let _ = this.update(cx, |w, cx| w.native_started(&pump_root, kind, session, id, cx));
                }
                Err(e) => {
                    let _ = this.update(cx, |w, cx| {
                        if let Some(c) = w.chat_of(&pump_root, kind) {
                            c.starting = false;
                            c.entries.push(Entry::Error(e));
                            cx.notify();
                        }
                    });
                    return;
                }
            }
            while let Some(ev) = rx.next().await {
                if this.update(cx, |w, cx| w.native_event(&pump_root, kind, ev, cx)).is_err() {
                    return;
                }
            }
        }));
        // The project's files, for `@` in the box.
        if let Some(files_root) = files_root
            && self.native_chat().is_some_and(|c| c.files.is_empty())
        {
            let key = root.clone();
            cx.spawn(async move |this, cx| {
                let base = files_root.clone();
                let list = cx
                    .background_executor()
                    .spawn(async move {
                        let mut files: Vec<String> = mojipad_core::folder::walk(&base, "", &AtomicBool::new(false))
                            .unwrap_or_default()
                            .into_iter()
                            .filter_map(|p| p.strip_prefix(&base).ok().map(|r| r.to_string_lossy().replace('\\', "/")))
                            .collect();
                        files.sort();
                        files
                    })
                    .await;
                let _ = this.update(cx, |w, cx| {
                    if let Some(c) = w.chat_of(&key, kind) {
                        c.files = list;
                        cx.notify();
                    }
                });
            })
            .detach();
        }
    }

    fn native_started(&mut self, root: &Option<PathBuf>, kind: Kind, session: Box<dyn AgentSession>, id: Option<String>, cx: &mut Context<Self>) {
        let Some(chat) = self.chat_of(root, kind) else { return };
        chat.starting = false;
        if id.is_some() {
            chat.current = id;
        }
        let _ = session.request_models();
        let _ = session.request_effort();
        let _ = session.request_usage();
        let _ = session.request_conversations();
        for (text, pictures) in std::mem::take(&mut chat.waiting) {
            let _ = session.send_with_pictures(&text, &pictures);
            chat.busy = true;
        }
        chat.session = Some(session);
        cx.notify();
    }

    /// What the agent reported.
    fn native_event(&mut self, root: &Option<PathBuf>, kind: Kind, ev: Event, cx: &mut Context<Self>) {
        let Some(chat) = self.chat_of(root, kind) else { return };
        match ev {
            Event::Effort(level) => chat.effort_applied = level,
            Event::Retrying { attempt, max, delay_ms } => chat.retrying = Some((attempt, max, delay_ms.div_ceil(1000))),
            Event::Commands(list) => chat.slash = list,
            Event::TerminalCommands(list) => chat.terminal_only = list,
            Event::Conversations(list) => chat.conversations = list,
            // What was said before this session: it goes above whatever was typed since.
            Event::Past(items) => {
                let shown: Vec<Entry> = items.into_iter().map(entry_of).collect();
                chat.entries.splice(0..0, shown);
            }
            // Sent again at the start of every turn.
            Event::Ready { session, model, commands } => {
                chat.running_model = model;
                // Names only, until the handshake says what they do.
                if chat.slash.is_empty() {
                    chat.slash = commands.into_iter().map(|name| SlashCommand { name, description: String::new(), hint: String::new() }).collect();
                }
                if chat.current.is_none() {
                    chat.current = Some(session);
                }
            }
            Event::Text(t) => {
                chat.retrying = None;
                chat.finish_thought();
                match chat.entries.last_mut() {
                    Some(Entry::Assistant { text, .. }) => text.push_str(&t),
                    _ => chat.entries.push(Entry::Assistant { text: t, at: agent_host::clock_label(now_secs()) }),
                }
            }
            Event::Thinking(_) => {
                if chat.thinking_since.is_none() {
                    chat.thinking_since = Some(Instant::now());
                    chat.entries.push(Entry::Thought { secs: None });
                }
            }
            Event::ToolStart { id, name, input } => {
                chat.retrying = None;
                chat.finish_thought();
                chat.entries.push(Entry::Tool { id, name, input, output: None, mark: Mark::Running });
            }
            Event::ToolResult { id, text, error } => {
                if let Some(Entry::Tool { output, mark, .. }) = chat.entries.iter_mut().rev().find(|e| matches!(e, Entry::Tool { id: i, .. } if *i == id)) {
                    *output = Some(text);
                    *mark = if error { Mark::Failed } else { Mark::Done };
                }
            }
            Event::Permission(p) => chat.entries.push(Entry::Ask { id: p.id, tool: p.tool, input: p.input, reason: p.reason, answer: None }),
            Event::PermissionCancelled(id) => {
                if let Some(Entry::Ask { answer, .. }) = chat.entries.iter_mut().rev().find(|e| matches!(e, Entry::Ask { id: i, .. } if *i == id)) {
                    answer.get_or_insert(false);
                }
            }
            Event::Models(models) => chat.models = models,
            Event::Usage(u) => {
                chat.limits = u.limits.clone();
                chat.usage = Some(u);
            }
            Event::Limits(limits) => {
                for l in limits {
                    match chat.limits.iter_mut().find(|x| x.window == l.window) {
                        Some(x) => {
                            if (x.used - l.used).abs() > f64::EPSILON {
                                chat.banner_closed = false;
                            }
                            *x = l;
                        }
                        None => chat.limits.push(l),
                    }
                }
            }
            Event::TurnDone { error, .. } => {
                chat.retrying = None;
                chat.finish_thought();
                chat.busy = false;
                let stopped = std::mem::take(&mut chat.stopping);
                match error {
                    Some(_) => {}
                    None if stopped => chat.entries.push(Entry::Note(tr("已停止。", "Stopped.").into())),
                    None => {}
                }
                if let Some(e) = error {
                    chat.entries.push(if stopped { Entry::Note(tr("已停止。", "Stopped.").into()) } else { Entry::Error(e) });
                }
                // The limits are known only once a request was made; a new
                // conversation joins the history list.
                if let Some(s) = &chat.session {
                    let _ = s.request_usage();
                    let _ = s.request_effort();
                    let _ = s.request_conversations();
                }
                if kind == Kind::Claude
                    && let Some(config) = chat.config.clone().or_else(claude_history::config_dir)
                {
                    let cwd = chat.cwd.clone();
                    let root = root.clone();
                    cx.spawn(async move |this, cx| {
                        let list = cx.background_executor().spawn(async move { claude_history::conversations(&config, &cwd) }).await;
                        let _ = this.update(cx, |w, cx| {
                            if let Some(c) = w.chat_of(&root, Kind::Claude) {
                                c.conversations = list;
                                cx.notify();
                            }
                        });
                    })
                    .detach();
                }
            }
            Event::Failed(msg) => {
                chat.retrying = None;
                chat.finish_thought();
                chat.busy = false;
                chat.session = None;
                chat.entries.push(Entry::Error(msg));
            }
            Event::Exited => {
                chat.retrying = None;
                chat.session = None;
                // The program went away in the middle of a turn: say so (a failed start already did).
                if chat.busy && !chat.stopping {
                    chat.entries.push(Entry::Error(tr("连接中断了，这一轮没有完成。", "The connection was lost before this turn finished.").into()));
                }
                chat.busy = false;
                chat.starting = false;
            }
        }
        chat.scroll.scroll_to_bottom();
        cx.notify();
    }

    // -----------------------------------------------------------------
    // What the user does

    /// Enter in the box: say it, even while the agent is still working (it queues).
    pub fn native_send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let typed = self.native_chat_mut(window, cx).input.read(cx).value().trim().to_string();
        let has_pictures = !self.native_chat_mut(window, cx).pictures.is_empty();
        if typed.is_empty() && !has_pictures {
            return;
        }
        // Commands that have no screen here, or that this chat answers itself.
        if let Some(rest) = typed.strip_prefix('/')
            && !has_pictures
            && self.native_local_command(&typed, rest, window, cx)
        {
            return;
        }
        // A slash command must be the whole message: nothing goes before it.
        let context = if typed.starts_with('/') { String::new() } else { self.chat_context(cx) };
        let text = if typed.is_empty() { tr("请看这张图片。", "Please look at this picture.").to_string() } else { typed.clone() };
        let full = format!("{context}{text}");
        let chat = self.native_chat_mut(window, cx);
        // An agent that cannot read pictures says so now, and nothing is lost.
        if has_pictures && chat.session.as_ref().is_some_and(|s| !s.reads_pictures()) {
            chat.entries.push(Entry::Error(format!("{} {}", chat.kind.name(), tr("看不了图片。先把图片移除，或换一个能看图的 agent。", "can't read pictures. Remove them, or use an agent that can."))));
            cx.notify();
            return;
        }
        let sent = std::mem::take(&mut chat.pictures);
        chat.input.update(cx, |i, cx| i.set_value("", window, cx));
        if !sent.is_empty() {
            chat.entries.push(Entry::Pictures(sent.iter().map(|p| p.1.clone()).collect()));
        }
        if !typed.is_empty() {
            chat.entries.push(Entry::User(typed));
        }
        chat.banner_closed = chat.banner_closed && chat.warning().is_none();
        chat.busy = true;
        let pictures: Vec<Picture> = sent.into_iter().map(|p| p.0).collect();
        chat.last_sent = Some((full.clone(), pictures.clone()));
        match chat.session.as_ref().map(|s| s.send_with_pictures(&full, &pictures)) {
            Some(Ok(())) => {}
            Some(Err(e)) => {
                chat.busy = false;
                chat.entries.push(Entry::Error(e.to_string()));
            }
            // Not up yet: it goes out as soon as it is.
            None => chat.waiting.push((full, pictures)),
        }
        if self.native_chat().is_some_and(|c| c.session.is_none() && !c.starting) {
            self.ensure_native(false, window, cx);
        }
        self.native_chat_mut(window, cx).scroll.scroll_to_bottom();
        cx.notify();
    }

    /// A slash command this chat deals with itself: the ones that open a screen in
    /// a terminal get a list here, `/clear` is New, a terminal-only one says so, a
    /// made-up one says so. True when it was dealt with (and nothing is sent).
    fn native_local_command(&mut self, typed: &str, rest: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let (name, args) = rest.split_once(char::is_whitespace).map_or((rest, ""), |(n, a)| (n, a.trim()));
        let chat = self.native_chat_mut(window, cx);
        let known = chat.slash.iter().any(|c| c.name == name);
        let say = |chat: &mut AgentChat, entry: Option<Entry>, window: &mut Window, cx: &mut Context<Workspace>| {
            chat.input.update(cx, |i, cx| i.set_value("", window, cx));
            chat.entries.push(Entry::User(typed.to_string()));
            chat.entries.extend(entry);
            chat.scroll.scroll_to_bottom();
        };
        match name {
            "clear" | "new" | "reset" => {
                chat.input.update(cx, |i, cx| i.set_value("", window, cx));
                self.ensure_native(true, window, cx);
                self.focus_native_input(window, cx);
            }
            "resume" => say(chat, Some(Entry::Choose { what: Choose::History, done: None }), window, cx),
            "chrome" | "claude-in-chrome" if chat.kind == Kind::Claude => {
                say(chat, None, window, cx);
                if self.settings.claude_chrome != Some(true) {
                    self.native_toggle_chrome(window, cx);
                }
                let note = tr("已连接 Claude in Chrome（需要装了 Chrome 扩展）。再点一次工具栏的 Chrome 关闭。", "Claude in Chrome is connected (it needs the Chrome extension). Click Chrome in the toolbar to turn it off.");
                self.native_chat_mut(window, cx).entries.push(Entry::Note(note.into()));
            }
            "model" if args.is_empty() => say(chat, Some(Entry::Choose { what: Choose::Model, done: None }), window, cx),
            "effort" if args.is_empty() => say(chat, Some(Entry::Choose { what: Choose::Effort, done: None }), window, cx),
            "model" => {
                let Some(m) = chat.models.iter().find(|m| m.value == args || m.name.eq_ignore_ascii_case(args)).cloned() else { return false };
                say(chat, Some(Entry::Note(format!("{} {}", tr("已切换到", "Switched to"), m.name))), window, cx);
                self.native_set_model(&m.value, window, cx);
            }
            _ if chat.terminal_only.iter().any(|c| c == name) => {
                let note = format!("/{name} {}", tr("要在终端里用：点上面的「终端」改用终端里的它。", "only works in a terminal: choose Terminal above to use it there."));
                say(chat, Some(Entry::Note(note)), window, cx);
            }
            _ if !chat.slash.is_empty() && !known => {
                let note = format!("{} /{name}", tr("没有这个命令：", "No such command:"));
                say(chat, Some(Entry::Note(note)), window, cx);
            }
            _ => return false,
        }
        cx.notify();
        true
    }

    /// An arrow, Tab, Enter or Esc while a menu is open under the box. True when the menu used it.
    pub(super) fn native_menu_key(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let chat = self.native_chat_mut(window, cx);
        let typed = chat.input.read(cx).value().to_string();
        let Some((kind, token, rows)) = chat.menu_rows(&typed) else { return false };
        let sel = chat.menu_selected(&token, rows.len());
        match key {
            "up" => chat.menu = (token, sel.saturating_sub(1)),
            "down" => chat.menu = (token, (sel + 1).min(rows.len() - 1)),
            "escape" => chat.menu_closed = Some(token),
            "tab" => return self.native_menu_accept(sel, window, cx),
            // A command typed out in full is sent, not completed again.
            "enter" if kind == MenuKind::Slash && typed == format!("/{}", rows[sel].name) => return false,
            "enter" => return self.native_menu_accept(sel, window, cx),
            _ => return false,
        }
        cx.notify();
        true
    }

    /// Take row `index` of the menu into the box.
    pub(super) fn native_menu_accept(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let chat = self.native_chat_mut(window, cx);
        let typed = chat.input.read(cx).value().to_string();
        let Some((_, _, rows)) = chat.menu_rows(&typed) else { return false };
        let Some(row) = rows.into_iter().nth(index) else { return false };
        chat.menu_closed = None;
        chat.input.update(cx, |i, cx| i.set_value(row.text, window, cx));
        self.focus_native_input(window, cx);
        cx.notify();
        true
    }

    /// A choice made on a picker card.
    pub(super) fn native_choose(&mut self, entry: usize, what: Choose, value: &str, label: String, window: &mut Window, cx: &mut Context<Self>) {
        match what {
            Choose::Model => self.native_set_model(value, window, cx),
            Choose::Effort if value.is_empty() => self.native_set_effort_auto(window, cx),
            Choose::Effort => self.native_set_effort(value, window, cx),
            // The conversation changes: the card goes with the rest of what was on screen.
            Choose::History => return self.native_open_conversation(value, window, cx),
        }
        if let Some(Entry::Choose { done, .. }) = self.native_chat_mut(window, cx).entries.get_mut(entry) {
            *done = Some(label);
        }
        cx.notify();
    }

    /// A paste into the box: pictures are attached; anything else pastes as text.
    pub(super) fn native_paste(&mut self, item: &ClipboardItem, cx: &mut Context<Self>) -> bool {
        let raw = super::chat::clipboard_pictures(item);
        if raw.is_empty() {
            return false;
        }
        let task = cx.background_executor().spawn(async move { raw.iter().map(|b| picture::prepare(b)).collect::<Vec<_>>() });
        cx.spawn(async move |this, cx| {
            let done = task.await;
            let _ = this.update(cx, |w, cx| {
                let Some(i) = w.native_ix() else { return };
                let chat = &mut w.agent_chats[i];
                for r in done {
                    match r {
                        Ok(p) => {
                            let format = if p.mime == "image/png" { ImageFormat::Png } else { ImageFormat::Jpeg };
                            let thumb = Arc::new(gpui_kit::Image::from_bytes(format, p.bytes.clone()));
                            chat.pictures.push((p, thumb));
                        }
                        Err(e) => chat.entries.push(Entry::Error(format!("{}{e}", tr("这张图片打不开：", "Couldn't read that picture: ")))),
                    }
                }
                cx.notify();
            });
        })
        .detach();
        true
    }

    /// "Retry" under an error: the conversation goes on from where it was (a new
    /// process on the same conversation when the old one is gone) and the message
    /// that did not get through is sent again.
    pub(super) fn native_retry(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let chat = self.native_chat_mut(window, cx);
        if matches!(chat.entries.last(), Some(Entry::Error(_))) {
            chat.entries.pop();
        }
        let again = chat.current.clone().map_or(Start::Last, Start::Conversation);
        let message = chat.last_sent.clone();
        if chat.session.is_none() {
            self.start_native(again, false, window, cx);
        }
        let chat = self.native_chat_mut(window, cx);
        if let Some((full, pictures)) = message {
            chat.busy = true;
            match chat.session.as_ref().map(|s| s.send_with_pictures(&full, &pictures)) {
                Some(Ok(())) => {}
                Some(Err(e)) => {
                    chat.busy = false;
                    chat.entries.push(Entry::Error(e.to_string()));
                }
                None => chat.waiting.push((full, pictures)),
            }
        }
        chat.scroll.scroll_to_bottom();
        cx.notify();
    }

    pub(super) fn native_stop(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let chat = self.native_chat_mut(window, cx);
        if let Some(s) = &chat.session {
            chat.stopping = true;
            let _ = s.interrupt();
        }
        cx.notify();
    }

    pub(super) fn native_answer(&mut self, id: &str, allow: bool, window: &mut Window, cx: &mut Context<Self>) {
        let chat = self.native_chat_mut(window, cx);
        let mut tool = String::new();
        if let Some(Entry::Ask { answer, tool: t, .. }) = chat.entries.iter_mut().rev().find(|e| matches!(e, Entry::Ask { id: i, .. } if i == id)) {
            *answer = Some(allow);
            tool.clone_from(t);
        }
        // What the agent is told when it is refused: for a plan or a question, the refusal is not "no".
        let refusal = match tool.as_str() {
            "ExitPlanMode" => tr("用户想继续完善这个计划，先不要执行。", "The user wants to keep refining the plan; don't carry it out yet."),
            "AskUserQuestion" => tr("用户跳过了这个问题。", "The user skipped this question."),
            _ => tr("用户拒绝了。", "The user said no."),
        };
        let decision = if allow { Decision::Allow(None) } else { Decision::Deny(refusal.into()) };
        if let Some(s) = &chat.session {
            let _ = s.answer(id, &decision);
        }
        cx.notify();
    }

    /// Choose an option of a question the agent asked. A lone single-choice
    /// question is answered at once; others wait for "Submit".
    pub(super) fn native_pick(&mut self, id: &str, question: usize, option: usize, window: &mut Window, cx: &mut Context<Self>) {
        let chat = self.native_chat_mut(window, cx);
        let Some(Entry::Ask { input, answer: None, .. }) = chat.entries.iter().rev().find(|e| matches!(e, Entry::Ask { id: i, .. } if i == id)) else { return };
        let questions = input["questions"].as_array().cloned().unwrap_or_default();
        let multi = questions.get(question).is_some_and(|q| q["multiSelect"].as_bool().unwrap_or(false));
        let picks = chat.picks.entry(id.to_string()).or_insert_with(|| vec![Vec::new(); questions.len()]);
        let Some(mine) = picks.get_mut(question) else { return };
        if multi {
            match mine.iter().position(|o| *o == option) {
                Some(at) => {
                    mine.remove(at);
                }
                None => mine.push(option),
            }
        } else {
            *mine = vec![option];
        }
        if questions.len() == 1 && !multi {
            self.native_submit_answers(id, window, cx);
        } else {
            cx.notify();
        }
    }

    /// Send what was picked back to the agent as the question's answers.
    pub(super) fn native_submit_answers(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let chat = self.native_chat_mut(window, cx);
        let picks = chat.picks.get(id).cloned().unwrap_or_default();
        let Some(Entry::Ask { input, answer, .. }) = chat.entries.iter_mut().rev().find(|e| matches!(e, Entry::Ask { id: i, .. } if i == id)) else { return };
        if answer.is_some() {
            return;
        }
        let questions = input["questions"].as_array().cloned().unwrap_or_default();
        let mut answers = serde_json::Map::new();
        for (q, chosen) in questions.iter().zip(&picks) {
            let labels: Vec<&str> = chosen.iter().filter_map(|o| q["options"][*o]["label"].as_str()).collect();
            answers.insert(q["question"].as_str().unwrap_or("").to_string(), Value::String(labels.join(", ")));
        }
        let mut updated = input.clone();
        updated["answers"] = Value::Object(answers);
        *answer = Some(true);
        if let Some(s) = &chat.session {
            let _ = s.answer(id, &Decision::Allow(Some(updated)));
        }
        cx.notify();
    }

    /// "Answer myself": the question is set aside and the agent waits for what is typed in the box.
    pub(super) fn native_reply_in_chat(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let chat = self.native_chat_mut(window, cx);
        if let Some(Entry::Ask { answer, .. }) = chat.entries.iter_mut().rev().find(|e| matches!(e, Entry::Ask { id: i, .. } if i == id)) {
            *answer = Some(false);
        }
        if let Some(s) = &chat.session {
            let _ = s.answer(id, &Decision::Deny(tr("用户想直接在聊天里回答，请等他的下一条消息。", "The user will answer in the chat instead; wait for their next message.").into()));
        }
        self.focus_native_input(window, cx);
        cx.notify();
    }

    /// Approve the plan the agent made, and carry on in `mode` (how it asks about changes from here).
    pub(super) fn native_approve_plan(&mut self, id: &str, mode: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        self.native_answer(id, true, window, cx);
        self.native_set_mode(mode, window, cx);
    }

    pub(super) fn native_set_model(&mut self, value: &str, window: &mut Window, cx: &mut Context<Self>) {
        let chat = self.native_chat_mut(window, cx);
        chat.model = Some(value.to_string());
        if let Some(s) = &chat.session {
            let _ = s.set_model(Some(value));
        }
        cx.notify();
    }

    /// The effort menu's "auto": the model's own level.
    pub(super) fn native_set_effort_auto(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let chat = self.native_chat_mut(window, cx);
        chat.effort = None;
        if let Some(s) = &chat.session {
            let _ = s.set_effort(None);
        }
        cx.notify();
    }

    /// The effort menu: from the next message on, in the running session.
    pub(super) fn native_set_effort(&mut self, level: &str, window: &mut Window, cx: &mut Context<Self>) {
        let chat = self.native_chat_mut(window, cx);
        chat.effort = Some(level.to_string());
        chat.effort_applied = Some(level.to_string());
        if let Some(s) = &chat.session {
            let _ = s.set_effort(Some(level));
        }
        cx.notify();
    }

    /// Claude in Chrome on or off. Claude Code takes it when it starts, so it is started
    /// again on the same conversation, with what is on screen left as it is.
    pub(super) fn native_toggle_chrome(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settings.claude_chrome = Some(self.settings.claude_chrome != Some(true));
        self.schedule_persist(cx);
        let chat = self.native_chat_mut(window, cx);
        if chat.kind == Kind::Claude && chat.session.is_some() {
            let again = chat.current.clone().map_or(Start::Fresh, Start::Conversation);
            chat.session = None;
            chat._pump = None;
            chat.starting = false;
            chat.busy = false;
            self.start_native(again, false, window, cx);
        }
        cx.notify();
    }

    /// The mode menu: Full Access asks first, the others switch at once.
    pub(super) fn native_choose_mode(&mut self, mode: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        if mode != FULL_ACCESS || self.native_chat().is_some_and(|c| c.mode == FULL_ACCESS) {
            self.native_set_mode(mode, window, cx);
            return;
        }
        let view = cx.entity();
        window.open_dialog(cx, move |dialog, _, _| {
            let view = view.clone();
            dialog
                .title(tr("这个对话使用 Full Access？", "Use Full Access in this conversation?"))
                .child(v_flex().gap_2()
                    .child(tr(
                        "Claude Code 将不再询问，直接执行命令、读写或删除文件，也包括项目以外的文件。",
                        "Claude Code will stop asking and run commands, read, modify and delete files, including outside this project.",
                    ))
                    .child(tr(
                        "只对这个对话有效：点「新对话」或重启后恢复询问。请仅在可信的环境中使用。",
                        "Only for this conversation: New or a restart goes back to asking. Use it only in a trusted environment.",
                    )))
                .footer(h_flex().w_full().gap_2().justify_end()
                    .child(Button::new("claude-access-cancel").label(tr("取消", "Cancel")).on_click(|_, w, cx| w.close_dialog(cx)))
                    .child(Button::new("claude-access-enable").danger().label(tr("开启", "Enable")).on_click(move |_, w, cx| {
                        w.close_dialog(cx);
                        view.update(cx, |this, cx| this.native_set_mode(FULL_ACCESS, w, cx));
                    })))
        });
    }

    pub(super) fn native_set_mode(&mut self, mode: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        let chat = self.native_chat_mut(window, cx);
        chat.mode = mode;
        // DeepSeek Harness takes it only when it starts: start it again on the same
        // conversation, with what is on screen left as it is.
        if chat.kind == Kind::DeepSeek && chat.session.is_some() {
            let again = chat.current.clone().map_or(Start::Fresh, Start::Conversation);
            chat.session = None;
            chat._pump = None;
            chat.starting = false;
            chat.busy = false;
            self.start_native(again, false, window, cx);
            return;
        }
        if let Some(s) = &chat.session {
            let _ = s.set_mode(mode);
        }
        cx.notify();
    }

    // -----------------------------------------------------------------
    // Drawing

    /// The panel while Claude Code is selected: the switch, the conversation, the box.
    pub(super) fn render_native_chat(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let view = cx.entity();
        // Two rows, so that none of it is cut off in a narrow panel: the switch and
        // close on top, what belongs to this conversation below.
        let header = v_flex()
            .border_b_1()
            .border_color(theme.border)
            .child(
                h_flex()
                    .h(px(34.))
                    .px_2()
                    .gap_1()
                    .items_center()
                    .child(div().flex_1().child(self.render_ai_switch(cx)))
                    .child(Button::new("claude-close").ghost().xsmall().icon(IconName::Close).on_click(cx.listener(|this, _, _, cx| {
                        this.chat.open = false;
                        cx.notify();
                    }))),
            )
            .child(
                h_flex()
                    .h(px(28.))
                    .px_2()
                    .gap_1()
                    .items_center()
                    .justify_end()
                    .children(self.render_history_menu(cx))
                    .children((self.native_kind() != Some(Kind::DeepSeek)).then(|| {
                        Button::new("claude-terminal")
                            .ghost()
                            .xsmall()
                            .label(tr("终端", "Terminal"))
                            .tooltip(format!("{} {}", tr("改用终端里的", "Use in a terminal:"), self.native_kind().map_or("", Kind::name)))
                            .on_click(cx.listener(|this, _, window, cx| {
                                if let Some(agent) = this.ai_mode().agent() {
                                    this.set_agent_native(agent, false, window, cx);
                                }
                            }))
                    }))
                    .child(
                        Button::new("claude-new")
                            .ghost()
                            .xsmall()
                            .label(tr("新对话", "New"))
                            .tooltip(tr("开一个新的对话（不接上之前的）", "Start a new conversation (not continuing the earlier one)"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.ensure_native(true, window, cx);
                                this.focus_ai(window, cx);
                            })),
                    ),
            );

        let Some(chat) = self.native_chat() else {
            return v_flex().size_full().bg(theme.sidebar).border_l_1().border_color(theme.border).child(header).into_any_element();
        };
        let root = chat.root.as_deref();

        // The conversation, on a timeline.
        let mut list = v_flex().relative().p_3().pl(px(30.)).gap_3();
        list = list.child(div().absolute().left(px(17.)).top_0().bottom_0().w(px(1.)).bg(theme.border));
        if chat.entries.is_empty() {
            let hint = if chat.starting {
                tr("正在启动…", "Starting…")
            } else {
                tr("问任何关于这个项目的问题，或者让它改代码。", "Ask anything about this project, or ask for changes.")
            };
            list = list.child(div().text_sm().text_color(theme.muted_foreground).child(hint));
        }
        for (i, e) in chat.entries.iter().enumerate() {
            list = list.child(self.render_entry(i, e, chat, root, cx));
        }
        if chat.busy {
            let working = match chat.retrying {
                Some((attempt, max, secs)) => format!(
                    "{} {attempt}/{max} {} {secs} {}",
                    tr("接口出错了，Claude Code 正在自动重试：第", "The request failed; it is trying again, try"),
                    tr("次，", "in"),
                    tr("秒后…", "s…")
                ),
                None if chat.thinking_since.is_some() => tr("思考中…", "Thinking…").to_string(),
                None => tr("工作中…", "Working…").to_string(),
            };
            list = list.child(div().text_xs().text_color(theme.muted_foreground).child(working));
        }

        // The usage banner: a limit nearly used up.
        let banner = chat.warning().filter(|_| !chat.banner_closed).map(|l| {
            let pct = (l.used * 100.0).round() as i64;
            // The context window fills up and is started over; the others are limits that reset.
            let mut text = if l.window == "context" {
                format!("{} {pct}% · {}", tr("上下文已用", "Context used"), tr("快满了时，输入 /compact 压缩，或点「新对话」", "when it is nearly full, /compact it or start a new conversation"))
            } else {
                format!("{} {pct}% {}{}", tr("已用", "You've used"), window_name(&l.window), tr("额度", " limit"))
            };
            if let Some(at) = l.resets_at {
                text.push_str(&format!(" · {} {}", reset_in(at), tr("后重置", "until it resets")));
            }
            h_flex()
                .mx_2()
                .px_2()
                .py_1()
                .gap_2()
                .rounded(px(6.))
                .bg(theme.warning.opacity(0.18))
                .text_xs()
                .items_center()
                .child(div().flex_1().child(text))
                .child(Button::new("claude-banner-close").ghost().xsmall().icon(IconName::Close).on_click(cx.listener(|this, _, window, cx| {
                    this.native_chat_mut(window, cx).banner_closed = true;
                    cx.notify();
                })))
        });

        // The menu under the box: commands after `/`, files after `@`.
        let typed = chat.input.read(cx).value().to_string();
        let menu = chat.menu_rows(&typed).map(|(kind, token, rows)| {
            let selected = chat.menu_selected(&token, rows.len());
            let mono = theme.mono_font_family.clone();
            v_flex().mx_2().mb_1().p_1().rounded(px(6.)).border_1().border_color(theme.border).bg(theme.background).children(rows.into_iter().enumerate().map(|(r, row)| {
                let label = div().when(kind == MenuKind::File, |d| d.font_family(mono.clone())).text_sm().child(row.label);
                div()
                    .id(("claude-menu", r))
                    .flex()
                    .gap_2()
                    .px_2()
                    .py_0p5()
                    .rounded(px(4.))
                    .cursor_pointer()
                    .when(r == selected, |d| d.bg(theme.accent))
                    .child(label)
                    .child(div().flex_1().min_w_0().overflow_hidden().whitespace_nowrap().text_xs().text_color(theme.muted_foreground).child(row.detail))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.native_menu_accept(r, window, cx);
                    }))
            }))
        });

        // The toolbar under the box: model, permission mode, selection, limits, stop / send.
        let model_button = {
            let models: Vec<(String, String)> = chat.models.iter().map(|m| (m.value.clone(), m.name.clone())).collect();
            let view = view.clone();
            Button::new("claude-model").ghost().xsmall().label(format!("{} ▾", chat.model_name())).dropdown_menu(move |mut menu: PopupMenu, w, _| {
                for (value, name) in models.clone() {
                    menu = menu.item(PopupMenuItem::new(name).on_click(w.listener_for(&view, move |this, _, window, cx| this.native_set_model(&value, window, cx))));
                }
                menu
            })
        };
        let efforts = chat.efforts();
        let effort_button = (!efforts.is_empty()).then(|| {
            let view = view.clone();
            let label = chat.effort_applied.clone().or_else(|| chat.effort.clone()).unwrap_or_else(|| tr("强度", "Effort").to_string());
            Button::new("claude-effort").ghost().xsmall().label(format!("{label} ▾")).tooltip(tr("思考强度", "Reasoning effort")).dropdown_menu(move |mut menu: PopupMenu, w, _| {
                for level in efforts.clone() {
                    let value = level.clone();
                    menu = menu.item(PopupMenuItem::new(level).on_click(w.listener_for(&view, move |this, _, window, cx| this.native_set_effort(&value, window, cx))));
                }
                menu.item(PopupMenuItem::new(tr("自动（模型默认）", "Auto (the model's default)")).on_click(w.listener_for(&view, |this, _, window, cx| this.native_set_effort_auto(window, cx))))
            })
        });
        let modes = chat.kind.modes();
        let mode_label = modes.iter().find(|m| m.0 == chat.mode).map_or("", |m| tr(m.1, m.2));
        let mode_button = (!modes.is_empty()).then(|| {
            let view = view.clone();
            let full = chat.mode == FULL_ACCESS;
            let button = Button::new("claude-mode").xsmall();
            let button = if full { button.danger() } else { button.ghost() };
            button.label(format!("{}{mode_label} ▾", if full { "⚠ " } else { "" })).dropdown_menu(move |mut menu: PopupMenu, w, _| {
                for (value, zh, en) in modes {
                    menu = menu.item(PopupMenuItem::new(tr(zh, en)).on_click(w.listener_for(&view, move |this, _, window, cx| this.native_choose_mode(value, window, cx))));
                }
                menu
            })
        });
        let selected_lines = self.selected_line_count(cx);
        let limit_chip = chat.limits.iter().max_by(|a, b| a.used.total_cmp(&b.used)).map(|l| {
            let color = if l.used >= 0.9 { theme.danger } else if l.used >= 0.75 { theme.warning } else { theme.muted_foreground };
            let mut tip = format!("{} {}%", window_name(&l.window), (l.used * 100.0).round() as i64);
            if let Some(at) = l.resets_at {
                tip.push_str(&format!(" · {} {}", reset_in(at), tr("后重置", "until reset")));
            }
            if let Some(plan) = chat.usage.as_ref().and_then(|u| u.plan.as_ref()) {
                tip.push_str(&format!(" · {plan}"));
            }
            Button::new("claude-limits")
                .ghost()
                .xsmall()
                .label(format!("{} {}%", window_name(&l.window), (l.used * 100.0).round() as i64))
                .text_color(color)
                .tooltip(tip)
                .on_click(cx.listener(|this, _, window, cx| {
                    if let Some(s) = &this.native_chat_mut(window, cx).session {
                        let _ = s.request_usage();
                    }
                }))
        });
        let action = if chat.busy {
            Button::new("claude-stop").small().label(tr("停止", "Stop")).on_click(cx.listener(|this, _, window, cx| this.native_stop(window, cx)))
        } else {
            Button::new("claude-send").small().primary().label(tr("发送", "Send")).on_click(cx.listener(|this, _, window, cx| this.native_send(window, cx)))
        };
        let chrome_button = (chat.kind == Kind::Claude).then(|| {
            let on = self.settings.claude_chrome == Some(true);
            let button = Button::new("claude-chrome").xsmall().label("Chrome").tooltip(if on {
                tr("已连接 Claude in Chrome。点一下关闭（会在同一个对话上重启 Claude Code）", "Claude in Chrome is on. Click to turn it off (restarts Claude Code on the same conversation)")
            } else {
                tr("连接 Claude in Chrome：让它操作你的 Chrome（需要装了 Chrome 扩展；会在同一个对话上重启 Claude Code）", "Connect Claude in Chrome so it can use your browser (needs the Chrome extension; restarts Claude Code on the same conversation)")
            });
            let button = if on { button.primary() } else { button.ghost() };
            button.on_click(cx.listener(|this, _, window, cx| this.native_toggle_chrome(window, cx)))
        });
        let toolbar = h_flex()
            .gap_1()
            .flex_wrap()
            .items_center()
            .child(model_button)
            .children(effort_button)
            .children(mode_button)
            .children((selected_lines > 0).then(|| div().text_xs().text_color(theme.muted_foreground).child(format!("{selected_lines} {}", tr("行已选中", "lines selected")))))
            .children(limit_chip)
            .children(chrome_button)
            .child(div().flex_1())
            .child(action);

        let footer = v_flex()
            .p_2()
            .gap_1()
            .border_t_1()
            .border_color(theme.border)
            .when(!chat.pictures.is_empty(), |d| {
                d.child(h_flex().flex_wrap().gap_1().children(chat.pictures.iter().enumerate().map(|(i, (_, thumb))| {
                    div()
                        .relative()
                        .child(img(thumb.clone()).h(px(56.)).max_w(px(96.)).rounded(px(4.)).border_1().border_color(theme.border))
                        .child(
                            div().absolute().top(px(-4.)).right(px(-4.)).child(
                                Button::new(("claude-unattach", i)).xsmall().icon(IconName::Close).rounded(px(8.)).on_click(cx.listener(move |this, _, window, cx| {
                                    let chat = this.native_chat_mut(window, cx);
                                    if i < chat.pictures.len() {
                                        chat.pictures.remove(i);
                                    }
                                    cx.notify();
                                })),
                            ),
                        )
                })))
            })
            .child({
                let ws = cx.entity().downgrade();
                Textarea::new(&chat.input).text_sm().on_paste(move |item, _, cx| ws.update(cx, |w, cx| w.native_paste(item, cx)).unwrap_or(false))
            })
            .child(toolbar);

        v_flex()
            .size_full()
            .bg(theme.sidebar)
            .border_l_1()
            .border_color(theme.border)
            .child(header)
            .child(div().id("claude-list").flex_1().min_h_0().overflow_y_scroll().track_scroll(&chat.scroll).child(list))
            .children(banner)
            .children(menu)
            .child(footer)
            .into_any_element()
    }

    /// The history menu: this project's earlier conversations, newest first.
    fn render_history_menu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let chat = self.native_chat()?;
        let list: Vec<(String, String)> = chat
            .conversations
            .iter()
            .map(|c| {
                let title: String = if c.title.trim().is_empty() {
                    tr("（还没有内容）", "(nothing in it yet)").to_string()
                } else if c.title.chars().count() > 34 {
                    c.title.chars().take(34).collect::<String>() + "…"
                } else {
                    c.title.clone()
                };
                let mark = if chat.current.as_deref() == Some(c.id.as_str()) { "✓ " } else { "" };
                (c.id.clone(), format!("{mark}{title}  ·  {}", c.updated.map(ago).unwrap_or_default()))
            })
            .collect();
        let view = cx.entity();
        Some(Button::new("claude-history").ghost().xsmall().label(format!("{} ▾", tr("历史", "History"))).dropdown_menu(move |mut menu: PopupMenu, w, _| {
            if list.is_empty() {
                return menu.item(PopupMenuItem::new(tr("这个项目还没有对话", "No conversations in this project yet")));
            }
            for (id, label) in list.clone() {
                menu = menu.item(PopupMenuItem::new(label).on_click(w.listener_for(&view, move |this, _, window, cx| this.native_open_conversation(&id, window, cx))));
            }
            menu
        }).into_any_element())
    }

    /// How many lines the open file has selected.
    fn selected_line_count(&self, cx: &App) -> usize {
        let Some(d) = self.docs.get(self.active).filter(|d| d.panel.is_none() && d.compare.is_none()) else { return 0 };
        let ed = d.editor.read(cx);
        let r = ed.selected_range();
        if r.is_empty() {
            return 0;
        }
        ed.text().slice(r).to_string().lines().count().max(1)
    }

    fn render_entry(&self, i: usize, e: &Entry, chat: &AgentChat, root: Option<&std::path::Path>, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let dot = |color: Hsla| div().absolute().left(px(-17.)).top(px(7.)).size(px(7.)).rounded_full().bg(color);
        let row = || div().relative().w_full();
        match e {
            Entry::User(t) => row().child(div().max_w(relative(0.92)).px_2().py_1().rounded(px(8.)).bg(theme.accent).text_sm().child(t.clone())).into_any_element(),
            Entry::Assistant { text, at } => row()
                .child(dot(theme.muted_foreground))
                .child(div().text_xs().text_color(theme.muted_foreground).child(at.clone()))
                .child(div().text_sm().child(TextView::markdown(("claude-md", i), text.clone()).selectable(true)))
                .into_any_element(),
            Entry::Thought { secs } => row()
                .child(dot(theme.muted_foreground))
                .child(div().text_sm().text_color(theme.muted_foreground).child(match secs {
                    Some(s) => format!("{} {s}{}", tr("思考了", "Thought for"), tr(" 秒", "s")),
                    None => tr("思考中…", "Thinking…").to_string(),
                }))
                .into_any_element(),
            Entry::Reasoned => row().child(dot(theme.muted_foreground)).child(div().text_sm().text_color(theme.muted_foreground).child(tr("思考过", "Thought"))).into_any_element(),
            Entry::Tool { name, input, output, mark, .. } => {
                let color = match mark {
                    Mark::Running => theme.warning,
                    Mark::Done => theme.success,
                    Mark::Failed => theme.danger,
                };
                let patch_files: Vec<String> = if name == "Patch" { input["changes"].as_array().map(|a| a.iter().map(|c| c["path"].as_str().unwrap_or("").to_string()).collect()).unwrap_or_default() } else { Vec::new() };
                let title = if name == "Patch" { tr("修改文件", "Edit files").to_string() } else { name.clone() };
                let about = if name == "Patch" {
                    v_flex().children(patch_files.iter().enumerate().map(|(k, p)| self.file_link(i * 1000 + k, p, String::new(), cx))).into_any_element()
                } else if matches!(name.as_str(), "Read" | "Write" | "Edit" | "MultiEdit" | "NotebookEdit") {
                    let note = if name == "Write" { format!("{} {}", input["content"].as_str().unwrap_or("").lines().count(), tr("行", "lines")) } else { String::new() };
                    self.file_link(i, input["file_path"].as_str().unwrap_or(""), note, cx)
                } else {
                    div().text_sm().text_color(theme.muted_foreground).child(tool_subject(name, input, root)).into_any_element()
                };
                row()
                    .child(dot(color))
                    .child(
                        v_flex()
                            .gap_1()
                            .child(h_flex().gap_2().items_start().child(div().text_sm().font_weight(FontWeight::SEMIBOLD).child(title)).child(about))
                            .children(self.render_tool_card(i, name, input, output.as_deref(), chat, cx)),
                    )
                    .into_any_element()
            }
            Entry::Ask { id, tool, input, answer, .. } if tool == "AskUserQuestion" => row().child(dot(theme.warning)).child(self.render_question(i, id, input, *answer, chat, cx)).into_any_element(),
            Entry::Ask { id, tool, input, answer, .. } if tool == "ExitPlanMode" => row().child(dot(theme.warning)).child(self.render_plan(i, id, input, *answer, cx)).into_any_element(),
            Entry::Ask { id, tool, input, reason, answer } => {
                let subject = match tool.as_str() {
                    "Bash" => input["command"].as_str().unwrap_or("").to_string(),
                    _ => tool_subject(tool, input, root),
                };
                let (aid, did) = (id.clone(), id.clone());
                let question = match tool.as_str() {
                    "Patch" => tr("要修改这些文件吗？", "Make these changes?").to_string(),
                    "Bash" => tr("要运行这条命令吗？", "Run this command?").to_string(),
                    _ => format!("{} {tool}？", tr("要使用", "Use")),
                };
                let mut card = v_flex().gap_1().p_2().rounded(px(6.)).border_1().border_color(theme.warning).child(div().text_sm().child(question));
                if !subject.is_empty() {
                    card = card.child(div().text_xs().font_family(theme.mono_font_family.clone()).text_color(theme.muted_foreground).child(subject));
                }
                if tool == "Patch" {
                    card = card.children(self.render_tool_card(i, "Patch", input, None, chat, cx));
                }
                if let Some(r) = reason {
                    card = card.child(div().text_xs().text_color(theme.muted_foreground).child(r.clone()));
                }
                card = match answer {
                    None => card.child(
                        h_flex()
                            .gap_1()
                            .child(Button::new(("claude-allow", i)).xsmall().primary().label(tr("允许", "Allow")).on_click(cx.listener(move |this, _, window, cx| this.native_answer(&aid, true, window, cx))))
                            .child(Button::new(("claude-deny", i)).xsmall().ghost().label(tr("拒绝", "Deny")).on_click(cx.listener(move |this, _, window, cx| this.native_answer(&did, false, window, cx)))),
                    ),
                    Some(true) => card.child(div().text_xs().text_color(theme.success).child(tr("已允许", "Allowed"))),
                    Some(false) => card.child(div().text_xs().text_color(theme.muted_foreground).child(tr("已拒绝", "Denied"))),
                };
                row().child(dot(theme.warning)).child(card).into_any_element()
            }
            Entry::Pictures(thumbs) => row()
                .child(h_flex().flex_wrap().gap_1().justify_end().children(thumbs.iter().map(|t| img(t.clone()).h(px(72.)).max_w(px(120.)).rounded(px(6.)).border_1().border_color(theme.border))))
                .into_any_element(),
            Entry::Choose { what, done } => self.render_choose(i, *what, done.as_deref(), chat, cx),
            Entry::Note(t) => row().child(div().text_xs().text_color(theme.muted_foreground).child(t.clone())).into_any_element(),
            Entry::Error(t) => {
                let retry = (i + 1 == chat.entries.len() && !chat.busy && !chat.starting).then(|| {
                    Button::new(("claude-retry", i)).xsmall().outline().label(tr("重试", "Retry")).on_click(cx.listener(|this, _, window, cx| this.native_retry(window, cx)))
                });
                row().child(dot(theme.danger)).child(v_flex().gap_1().child(div().text_sm().text_color(theme.danger).child(t.clone())).children(retry)).into_any_element()
            }
        }
    }

    /// A list to pick from, in place of the screen a terminal would open.
    fn render_choose(&self, i: usize, what: Choose, done: Option<&str>, chat: &AgentChat, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        // (label, value, whether it is the one in use)
        let items: Vec<(String, String, bool)> = match what {
            Choose::Model => chat.models.iter().map(|m| (m.name.clone(), m.value.clone(), chat.model.as_deref() == Some(m.value.as_str()))).collect(),
            Choose::Effort => {
                let now = chat.effort_applied.clone().or_else(|| chat.effort.clone());
                let mut v: Vec<(String, String, bool)> = chat.efforts().into_iter().map(|e| (e.clone(), e.clone(), now.as_deref() == Some(e.as_str()))).collect();
                v.push((tr("自动（模型默认）", "Auto (the model's default)").to_string(), String::new(), false));
                v
            }
            Choose::History => chat
                .conversations
                .iter()
                .map(|c| (format!("{}  ·  {}", c.title.chars().take(40).collect::<String>(), c.updated.map(ago).unwrap_or_default()), c.id.clone(), chat.current.as_deref() == Some(c.id.as_str())))
                .collect(),
        };
        let title = match what {
            Choose::Model => tr("选一个模型", "Pick a model"),
            Choose::Effort => tr("选思考强度", "Pick the reasoning effort"),
            Choose::History => tr("选一个对话", "Pick a conversation"),
        };
        let mut card = v_flex().gap_1().p_2().rounded(px(6.)).border_1().border_color(theme.border).child(div().text_sm().child(title));
        match done {
            Some(label) => card = card.child(div().text_xs().text_color(theme.muted_foreground).child(format!("{} {label}", tr("已选择：", "Chosen:")))),
            None if items.is_empty() => card = card.child(div().text_xs().text_color(theme.muted_foreground).child(tr("现在没有可选的。", "Nothing to pick yet."))),
            None => {
                card = card.child(h_flex().flex_wrap().gap_1().children(items.into_iter().enumerate().map(|(k, (label, value, current))| {
                    let shown = label.clone();
                    let button = Button::new(("claude-choose", i * 1000 + k)).xsmall().label(if current { format!("✓ {shown}") } else { shown });
                    let button = if current { button.primary() } else { button.outline() };
                    button.on_click(cx.listener(move |this, _, window, cx| this.native_choose(i, what, &value, label.clone(), window, cx)))
                })));
            }
        }
        div().relative().w_full().child(div().absolute().left(px(-17.)).top(px(7.)).size(px(7.)).rounded_full().bg(theme.muted_foreground)).child(card).into_any_element()
    }

    /// A question the agent asks with options to choose from.
    fn render_question(&self, i: usize, id: &str, input: &Value, answer: Option<bool>, chat: &AgentChat, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let questions = input["questions"].as_array().cloned().unwrap_or_default();
        let picks = chat.picks.get(id).cloned().unwrap_or_default();
        let open = answer.is_none();
        let mut card = v_flex().gap_2().p_2().rounded(px(6.)).border_1().border_color(theme.warning);
        for (qi, q) in questions.iter().enumerate() {
            let chosen: Vec<usize> = picks.get(qi).cloned().unwrap_or_default();
            let options = q["options"].as_array().cloned().unwrap_or_default();
            let multi = q["multiSelect"].as_bool().unwrap_or(false);
            let header = q["header"].as_str().unwrap_or("").to_string();
            card = card.child(
                v_flex()
                    .gap_1()
                    .child(
                        h_flex()
                            .gap_2()
                            .items_start()
                            .children((!header.is_empty()).then(|| div().px_1().rounded(px(4.)).bg(theme.accent).text_xs().child(header)))
                            .child(div().text_sm().child(q["question"].as_str().unwrap_or("").to_string())),
                    )
                    .child(h_flex().flex_wrap().gap_1().children(options.iter().enumerate().map(|(oi, o)| {
                        let id = id.to_string();
                        let mut label = o["label"].as_str().unwrap_or("").to_string();
                        if multi && chosen.contains(&oi) {
                            label = format!("✓ {label}");
                        }
                        let button = Button::new(("claude-option", i * 10_000 + qi * 100 + oi)).xsmall().label(label).tooltip(o["description"].as_str().unwrap_or("").to_string());
                        let button = if chosen.contains(&oi) { button.primary() } else { button.outline() };
                        button.disabled(!open).on_click(cx.listener(move |this, _, window, cx| this.native_pick(&id, qi, oi, window, cx)))
                    })))
                    // What the option chosen last stands for, when it comes with a preview.
                    .children(chosen.last().and_then(|oi| options.get(*oi)).and_then(|o| o["preview"].as_str()).filter(|p| !p.is_empty()).map(|p| {
                        div().p_2().rounded(px(6.)).border_1().border_color(theme.border).bg(theme.background).text_xs().font_family(theme.mono_font_family.clone()).whitespace_normal().child(p.to_string())
                    })),
            );
        }
        let alone = questions.len() == 1 && !questions[0]["multiSelect"].as_bool().unwrap_or(false);
        if open {
            let complete = !questions.is_empty() && questions.iter().enumerate().all(|(qi, _)| picks.get(qi).is_some_and(|p| !p.is_empty()));
            let (sid, did, cid) = (id.to_string(), id.to_string(), id.to_string());
            let mut buttons = h_flex().gap_1();
            if !alone {
                buttons = buttons.child(Button::new(("claude-submit", i)).xsmall().primary().label(tr("提交", "Submit")).disabled(!complete).on_click(cx.listener(move |this, _, window, cx| this.native_submit_answers(&sid, window, cx))));
            }
            buttons = buttons
                .child(Button::new(("claude-own", i)).xsmall().ghost().label(tr("我自己回答", "Answer myself")).tooltip(tr("在下面的输入框里直接回答", "Answer in the box below")).on_click(cx.listener(move |this, _, window, cx| this.native_reply_in_chat(&cid, window, cx))))
                .child(Button::new(("claude-skip", i)).xsmall().ghost().label(tr("跳过", "Skip")).on_click(cx.listener(move |this, _, window, cx| this.native_answer(&did, false, window, cx))));
            card = card.child(buttons);
        } else if answer == Some(false) {
            card = card.child(div().text_xs().text_color(theme.muted_foreground).child(tr("已跳过", "Skipped")));
        }
        card.into_any_element()
    }

    /// The plan the agent made, to approve or to keep working on.
    fn render_plan(&self, i: usize, id: &str, input: &Value, answer: Option<bool>, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let mut card = v_flex()
            .gap_2()
            .p_2()
            .rounded(px(6.))
            .border_1()
            .border_color(theme.warning)
            .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).child(tr("计划", "Plan")))
            .child(div().text_sm().child(TextView::markdown(("claude-plan", i), input["plan"].as_str().unwrap_or("").to_string()).selectable(true)));
        card = match answer {
            None => {
                let (a, b, c) = (id.to_string(), id.to_string(), id.to_string());
                card.child(
                    h_flex()
                        .gap_1()
                        .flex_wrap()
                        .child(Button::new(("claude-plan-ask", i)).xsmall().primary().label(tr("批准，之后逐项询问", "Approve, ask before changes")).on_click(cx.listener(move |this, _, window, cx| this.native_approve_plan(&a, "default", window, cx))))
                        .child(Button::new(("claude-plan-edits", i)).xsmall().label(tr("批准并自动接受修改", "Approve and accept edits")).on_click(cx.listener(move |this, _, window, cx| this.native_approve_plan(&b, "acceptEdits", window, cx))))
                        .child(Button::new(("claude-plan-more", i)).xsmall().ghost().label(tr("继续完善", "Keep planning")).on_click(cx.listener(move |this, _, window, cx| this.native_answer(&c, false, window, cx)))),
                )
            }
            Some(true) => card.child(div().text_xs().text_color(theme.success).child(tr("已批准", "Approved"))),
            Some(false) => card.child(div().text_xs().text_color(theme.muted_foreground).child(tr("继续完善中", "Keep planning"))),
        };
        card.into_any_element()
    }

    /// The card under a tool's title: what it was given and what it returned.
    fn render_tool_card(&self, i: usize, name: &str, input: &Value, output: Option<&str>, chat: &AgentChat, cx: &mut Context<Self>) -> Option<AnyElement> {
        let theme = cx.theme().clone();
        let mono_font = theme.mono_font_family.clone();
        let mono = move |text: String, color: Hsla| div().text_xs().font_family(mono_font.clone()).text_color(color).whitespace_normal().child(text);
        let label = |t: &'static str| div().w(px(30.)).text_xs().text_color(theme.muted_foreground).child(t);
        let card = || v_flex().gap_1().p_2().rounded(px(6.)).border_1().border_color(theme.border).bg(theme.background).overflow_hidden();
        let s = |k: &str| input.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        match name {
            "Bash" => {
                let open = chat.expanded.contains(&i);
                let (out, more) = head(output.unwrap_or(""), if open { 400 } else { 6 });
                let mut c = card().child(h_flex().gap_2().items_start().child(label("IN")).child(mono(s("command"), theme.foreground)));
                if output.is_some() {
                    c = c.child(h_flex().gap_2().items_start().child(label("OUT")).child(mono(if out.is_empty() { tr("（没有输出）", "(no output)").to_string() } else { out }, theme.muted_foreground)));
                }
                if more || open {
                    c = c.child(Button::new(("claude-more", i)).ghost().xsmall().label(if open { tr("收起", "Less") } else { tr("显示全部", "Show all") }).on_click(cx.listener(move |this, _, window, cx| {
                        let chat = this.native_chat_mut(window, cx);
                        if !chat.expanded.remove(&i) {
                            chat.expanded.insert(i);
                        }
                        cx.notify();
                    })));
                }
                Some(c.into_any_element())
            }
            "Write" => {
                let content = s("content");
                let (preview, more) = head(&content, 8);
                Some(card().child(mono(if more { format!("{preview}\n…") } else { preview }, theme.foreground)).into_any_element())
            }
            "Patch" => {
                let open = chat.expanded.contains(&i);
                let limit = if open { 400 } else { 14 };
                let mut c = card();
                let mut more = false;
                for change in input["changes"].as_array().into_iter().flatten() {
                    let (shown, cut) = head(change["diff"].as_str().unwrap_or(""), limit);
                    more |= cut;
                    for line in shown.lines() {
                        let color = if line.starts_with("+++") || line.starts_with("---") || line.starts_with("@@") {
                            theme.muted_foreground
                        } else if line.starts_with('+') {
                            theme.success
                        } else if line.starts_with('-') {
                            theme.danger
                        } else {
                            theme.foreground
                        };
                        c = c.child(mono(line.to_string(), color));
                    }
                }
                if more || open {
                    c = c.child(Button::new(("claude-more", i)).ghost().xsmall().label(if open { tr("收起", "Less") } else { tr("显示全部", "Show all") }).on_click(cx.listener(move |this, _, window, cx| {
                        let chat = this.native_chat_mut(window, cx);
                        if !chat.expanded.remove(&i) {
                            chat.expanded.insert(i);
                        }
                        cx.notify();
                    })));
                }
                Some(c.into_any_element())
            }
            "Edit" | "MultiEdit" => {
                let (old, _) = head(&s("old_string"), 5);
                let (new, _) = head(&s("new_string"), 5);
                let mut c = card();
                if !old.is_empty() {
                    c = c.child(mono(old.lines().map(|l| format!("− {l}")).collect::<Vec<_>>().join("\n"), theme.danger));
                }
                if !new.is_empty() {
                    c = c.child(mono(new.lines().map(|l| format!("+ {l}")).collect::<Vec<_>>().join("\n"), theme.success));
                }
                Some(c.into_any_element())
            }
            _ => None,
        }
    }

    /// A file's name that opens it, and a note beside it.
    fn file_link(&self, i: usize, path: &str, note: String, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let shown = std::path::Path::new(path).file_name().map_or_else(|| path.to_string(), |n| n.to_string_lossy().into_owned());
        let target = PathBuf::from(path);
        h_flex()
            .gap_2()
            .child(
                div()
                    .id(("claude-file", i))
                    .text_sm()
                    .text_color(theme.link)
                    .cursor_pointer()
                    .child(shown)
                    .on_click(cx.listener(move |this, _, window, cx| this.open_path(target.clone(), window, cx))),
            )
            .child(div().text_xs().text_color(theme.muted_foreground).child(note))
            .into_any_element()
    }

    // -----------------------------------------------------------------
    // Test helpers

    pub fn native_entries(&self) -> Vec<String> {
        self.native_chat()
            .map(|c| {
                c.entries
                    .iter()
                    .map(|e| match e {
                        Entry::User(t) => format!("you: {t}"),
                        Entry::Assistant { text, .. } => format!("agent: {text}"),
                        Entry::Thought { secs } => format!("thought: {}", secs.is_some()),
                        Entry::Reasoned => "reasoned".to_string(),
                        Entry::Pictures(p) => format!("pictures: {}", p.len()),
                        Entry::Choose { what, done } => format!("choose: {what:?} {}", done.is_some()),
                        Entry::Tool { name, mark, .. } => format!("tool: {name} {mark:?}"),
                        Entry::Ask { tool, answer, .. } => format!("ask: {tool} {answer:?}"),
                        Entry::Note(t) => format!("note: {t}"),
                        Entry::Error(t) => format!("error: {t}"),
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    /// (id, title) of each conversation in the history menu.
    pub fn native_conversations(&self) -> Vec<(String, String)> {
        self.native_chat().map(|c| c.conversations.iter().map(|c| (c.id.clone(), c.title.clone())).collect()).unwrap_or_default()
    }

    /// The conversation on screen.
    pub fn native_current(&self) -> Option<String> {
        self.native_chat().and_then(|c| c.current.clone())
    }

    pub fn native_efforts(&self) -> Vec<String> {
        self.native_chat().map(AgentChat::efforts).unwrap_or_default()
    }

    /// The level the chip shows.
    pub fn native_effort(&self) -> Option<String> {
        self.native_chat().and_then(|c| c.effort_applied.clone().or_else(|| c.effort.clone()))
    }

    pub fn native_set_effort_for_test(&mut self, level: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.native_set_effort(level, window, cx);
    }

    /// Click option `option` of question `question` of the question being asked.
    pub fn native_pick_for_test(&mut self, question: usize, option: usize, window: &mut Window, cx: &mut Context<Self>) {
        let id = self.native_chat().and_then(|c| c.entries.iter().rev().find_map(|e| if let Entry::Ask { id, tool, answer: None, .. } = e && tool == "AskUserQuestion" { Some(id.clone()) } else { None }));
        if let Some(id) = id {
            self.native_pick(&id, question, option, window, cx);
        }
    }

    /// Press Submit as it is when every question has a choice (nothing happens before).
    pub fn native_submit_for_test(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ready = self.native_chat().and_then(|c| {
            c.entries.iter().rev().find_map(|e| match e {
                Entry::Ask { id, tool, input, answer: None, .. } if tool == "AskUserQuestion" => {
                    let picks = c.picks.get(id);
                    let n = input["questions"].as_array().map_or(0, Vec::len);
                    (n > 0 && (0..n).all(|q| picks.is_some_and(|p| p.get(q).is_some_and(|p| !p.is_empty())))).then(|| id.clone())
                }
                _ => None,
            })
        });
        if let Some(id) = ready {
            self.native_submit_answers(&id, window, cx);
        }
    }

    pub fn native_reply_in_chat_for_test(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let id = self.native_chat().and_then(|c| c.entries.iter().rev().find_map(|e| if let Entry::Ask { id, tool, answer: None, .. } = e && tool == "AskUserQuestion" { Some(id.clone()) } else { None }));
        if let Some(id) = id {
            self.native_reply_in_chat(&id, window, cx);
        }
    }

    pub fn native_approve_plan_for_test(&mut self, mode: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        let id = self.native_chat().and_then(|c| c.entries.iter().rev().find_map(|e| if let Entry::Ask { id, tool, answer: None, .. } = e && tool == "ExitPlanMode" { Some(id.clone()) } else { None }));
        if let Some(id) = id {
            self.native_approve_plan(&id, mode, window, cx);
        }
    }

    /// The rows of the menu under the box, as drawn.
    pub fn native_menu(&self, cx: &App) -> Vec<String> {
        let Some(chat) = self.native_chat() else { return Vec::new() };
        let typed = chat.input.read(cx).value().to_string();
        chat.menu_rows(&typed).map(|(_, _, rows)| rows.into_iter().map(|r| r.label).collect()).unwrap_or_default()
    }

    pub fn native_input_value(&self, cx: &App) -> String {
        self.native_chat().map(|c| c.input.read(cx).value().to_string()).unwrap_or_default()
    }

    pub fn native_menu_key_for_test(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.native_menu_key(key, window, cx)
    }

    pub fn focus_native_input_for_test(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.focus_native_input(window, cx);
    }

    pub fn native_slash_names(&self) -> Vec<String> {
        self.native_chat().map(|c| c.slash.iter().map(|s| s.name.clone()).collect()).unwrap_or_default()
    }

    /// The project's files offered after `@`, as relative paths.
    pub fn native_files(&self) -> Vec<String> {
        self.native_chat().map(|c| c.files.clone()).unwrap_or_default()
    }

    pub fn native_pictures(&self) -> usize {
        self.native_chat().map_or(0, |c| c.pictures.len())
    }

    /// Pick `value` on the picker card that is open.
    pub fn native_choose_for_test(&mut self, value: &str, window: &mut Window, cx: &mut Context<Self>) {
        let found = self.native_chat().and_then(|c| c.entries.iter().enumerate().rev().find_map(|(i, e)| if let Entry::Choose { what, done: None } = e { Some((i, *what)) } else { None }));
        if let Some((i, what)) = found {
            self.native_choose(i, what, value, value.to_string(), window, cx);
        }
    }

    pub fn ensure_native_for_test(&mut self, fresh: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.ensure_native(fresh, window, cx);
    }

    pub fn native_open_conversation_for_test(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.native_open_conversation(id, window, cx);
    }

    pub fn native_busy(&self) -> bool {
        self.native_chat().is_some_and(|c| c.busy)
    }

    pub fn native_model_names(&self) -> Vec<String> {
        self.native_chat().map(|c| c.models.iter().map(|m| m.name.clone()).collect()).unwrap_or_default()
    }

    pub fn native_model_label(&self) -> String {
        self.native_chat().map(AgentChat::model_name).unwrap_or_default()
    }

    /// (window, whole percent) of each limit.
    pub fn native_limits(&self) -> Vec<(String, i64)> {
        self.native_chat().map(|c| c.limits.iter().map(|l| (l.window.clone(), (l.used * 100.0).round() as i64)).collect()).unwrap_or_default()
    }

    pub fn native_warning(&self) -> Option<String> {
        self.native_chat().and_then(|c| c.warning().filter(|_| !c.banner_closed).map(|l| l.window.clone()))
    }

    pub fn native_draft(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.native_chat_mut(window, cx).input.update(cx, |i, cx| i.set_value(text.to_string(), window, cx));
    }

    pub fn native_answer_for_test(&mut self, allow: bool, window: &mut Window, cx: &mut Context<Self>) {
        let id = self.native_chat().and_then(|c| c.entries.iter().rev().find_map(|e| if let Entry::Ask { id, answer: None, .. } = e { Some(id.clone()) } else { None }));
        if let Some(id) = id {
            self.native_answer(&id, allow, window, cx);
        }
    }

    pub fn native_set_model_for_test(&mut self, value: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.native_set_model(value, window, cx);
    }

    pub fn native_set_mode_for_test(&mut self, mode: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(m) = self.native_chat().and_then(|c| c.kind.modes().iter().find(|m| m.0 == mode)) {
            let id = m.0;
            self.native_set_mode(id, window, cx);
        }
    }

    /// The mode menu's choice, as clicked (Full Access opens its confirmation).
    pub fn native_choose_mode_for_test(&mut self, mode: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(m) = self.native_chat().and_then(|c| c.kind.modes().iter().find(|m| m.0 == mode)) {
            let id = m.0;
            self.native_choose_mode(id, window, cx);
        }
    }

    pub fn native_mode(&self) -> String {
        self.native_chat().map(|c| c.mode.to_string()).unwrap_or_default()
    }

    pub fn native_toggle_chrome_for_test(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.native_toggle_chrome(window, cx);
    }

    pub fn native_chrome(&self) -> Option<bool> {
        self.settings.claude_chrome
    }

    pub fn native_retry_for_test(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.native_retry(window, cx);
    }

    pub fn native_stop_for_test(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.native_stop(window, cx);
    }
}
