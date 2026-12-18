//! Claude Code's conversation, drawn by Mojipad: the AI panel's native chat.
//!
//! Claude Code runs as a program speaking JSON lines (`mojipad_core::agent_host`),
//! and this shows what it says: replies as they stream, what it thought, the
//! tools it uses with their input and output, and its questions about
//! permission. Like the VS Code extension, and unlike a terminal, typing never
//! waits for a screen to be redrawn.

use std::collections::HashSet;
use std::path::PathBuf;
use std::time::Instant;

use futures::StreamExt as _;
use gpui_kit::component::{
    ActiveTheme as _, IconName, Sizable as _, WindowExt as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Textarea, TextareaState},
    menu::{DropdownMenu as _, PopupMenu, PopupMenuItem},
    text::TextView,
    v_flex,
};
use gpui_kit::*;
use mojipad_core::agent_host::{self, ClaudeOptions, ClaudeSession, Decision, Event, Limit, ModelInfo, Resume, Usage};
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
    Tool { id: String, name: String, input: Value, output: Option<String>, mark: Mark },
    /// A tool waits for yes or no.
    Ask { id: String, tool: String, input: Value, reason: Option<String>, answer: Option<bool> },
    Note(String),
    /// The session continues the project's last conversation, which is not shown here.
    Resumed,
    Error(String),
}

/// The permission modes the chat offers, with what each is called.
const MODES: [(&str, &str, &str); 4] = [
    ("default", "询问", "Ask first"),
    ("acceptEdits", "自动接受修改", "Accept edits"),
    ("plan", "只做计划", "Plan only"),
    (FULL_ACCESS, "完全访问", "Full Access"),
];

/// Claude Code's mode that never asks. The session is started allowed to switch
/// to it, so choosing it needs no restart; it is only ever entered after a confirmation.
const FULL_ACCESS: &str = "bypassPermissions";

/// A conversation with Claude Code in one project.
pub(super) struct AgentChat {
    pub root: Option<PathBuf>,
    pub entries: Vec<Entry>,
    pub input: Entity<TextareaState>,
    session: Option<ClaudeSession>,
    starting: bool,
    /// Said while no session was up: sent once it is.
    waiting: Vec<String>,
    pub busy: bool,
    /// The turn is being stopped by the user.
    stopping: bool,
    /// The model the user picked, else what Claude Code runs.
    model: Option<String>,
    running_model: String,
    models: Vec<ModelInfo>,
    mode: &'static str,
    usage: Option<Usage>,
    limits: Vec<Limit>,
    banner_closed: bool,
    commands: Vec<String>,
    scroll: ScrollHandle,
    thinking_since: Option<Instant>,
    expanded: HashSet<usize>,
    _pump: Option<Task<()>>,
}

impl AgentChat {
    fn new(root: Option<PathBuf>, window: &mut Window, cx: &mut Context<Workspace>) -> Self {
        let input = cx.new(|cx| {
            TextareaState::new(window, cx).auto_grow(2, 8).placeholder(tr("问点什么…（回车发送，⇧回车换行）", "Ask anything… (Enter sends, Shift+Enter for a new line)"))
        });
        AgentChat {
            root,
            entries: Vec::new(),
            input,
            session: None,
            starting: false,
            waiting: Vec::new(),
            busy: false,
            stopping: false,
            model: None,
            running_model: String::new(),
            models: Vec::new(),
            mode: "default",
            usage: None,
            limits: Vec::new(),
            banner_closed: false,
            commands: Vec::new(),
            scroll: ScrollHandle::new(),
            thinking_since: None,
            expanded: HashSet::new(),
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

    fn claude_ix(&self) -> Option<usize> {
        self.agent_chats.iter().position(|c| c.root == self.sidebar.root)
    }

    pub(super) fn claude_chat(&self) -> Option<&AgentChat> {
        self.claude_ix().map(|i| &self.agent_chats[i])
    }

    fn claude_chat_mut(&mut self, window: &mut Window, cx: &mut Context<Self>) -> &mut AgentChat {
        let i = match self.claude_ix() {
            Some(i) => i,
            None => {
                let chat = AgentChat::new(self.sidebar.root.clone(), window, cx);
                self.agent_chats.push(chat);
                self.agent_chats.len() - 1
            }
        };
        &mut self.agent_chats[i]
    }

    pub(super) fn claude_input_focused(&self, window: &Window, cx: &App) -> bool {
        self.claude_chat().is_some_and(|c| c.input.focus_handle(cx).is_focused(window))
    }

    pub(super) fn focus_claude_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let handle = self.claude_chat_mut(window, cx).input.focus_handle(cx);
        window.focus(&handle, cx);
    }

    // -----------------------------------------------------------------
    // The program

    /// Make sure Claude Code runs for this project (`fresh`: a new conversation).
    pub(super) fn ensure_native_claude(&mut self, fresh: bool, window: &mut Window, cx: &mut Context<Self>) {
        let resume_last = self.resume_agent() && !fresh;
        let cwd = self.default_root().or_else(dirs::home_dir).unwrap_or_default();
        let program = self.settings.claude_command.clone().filter(|c| !c.trim().is_empty());
        let full_access = self.agent_full_access();
        let chat = self.claude_chat_mut(window, cx);
        // Full Access lasts for the conversation it was confirmed in, unless the
        // project is set to always use it.
        if full_access {
            chat.mode = FULL_ACCESS;
        } else if fresh && chat.mode == FULL_ACCESS {
            chat.mode = "default";
        }
        if fresh {
            chat.session = None;
            chat.entries.clear();
            chat.busy = false;
            chat.stopping = false;
            chat.thinking_since = None;
            chat.expanded.clear();
        }
        if chat.session.is_some() || chat.starting {
            return;
        }
        chat.starting = true;
        if resume_last && !matches!(chat.entries.last(), Some(Entry::Resumed)) {
            chat.entries.push(Entry::Resumed);
        }
        let root = chat.root.clone();
        let mode = chat.mode.to_string();
        let model = chat.model.clone();
        let (tx, mut rx) = futures::channel::mpsc::unbounded::<Event>();
        let start = cx.background_executor().spawn(async move {
            let program = program.map(PathBuf::from).or_else(|| mojipad_core::servers::which("claude")).ok_or_else(|| tr("没有找到 Claude Code。先安装它（claude 命令），再回到这里。", "Claude Code isn't installed. Install it (the claude command), then come back.").to_string())?;
            // Lets the mode menu switch to Full Access without restarting; it is not on by itself.
            let extra_args = vec!["--allow-dangerously-skip-permissions".to_string()];
            let opts = ClaudeOptions {
                program,
                cwd,
                resume: if resume_last { Resume::Continue } else { Resume::Fresh },
                permission_mode: Some(mode),
                model,
                extra_args,
                ..Default::default()
            };
            ClaudeSession::start(&opts, move |e| drop(tx.unbounded_send(e))).map_err(|e| format!("{}{e}", tr("无法启动 Claude Code：", "Can't start Claude Code: ")))
        });
        let pump_root = root.clone();
        chat._pump = Some(cx.spawn_in(window, async move |this, cx| {
            match start.await {
                Ok(session) => {
                    let _ = this.update(cx, |w, cx| w.claude_started(&pump_root, session, cx));
                }
                Err(e) => {
                    let _ = this.update(cx, |w, cx| {
                        if let Some(c) = w.agent_chats.iter_mut().find(|c| c.root == pump_root) {
                            c.starting = false;
                            c.entries.push(Entry::Error(e));
                            cx.notify();
                        }
                    });
                    return;
                }
            }
            while let Some(ev) = rx.next().await {
                if this.update(cx, |w, cx| w.claude_event(&pump_root, ev, cx)).is_err() {
                    return;
                }
            }
        }));
    }

    fn claude_started(&mut self, root: &Option<PathBuf>, session: ClaudeSession, cx: &mut Context<Self>) {
        let Some(chat) = self.agent_chats.iter_mut().find(|c| &c.root == root) else { return };
        chat.starting = false;
        let _ = session.request_models();
        let _ = session.request_usage();
        for text in std::mem::take(&mut chat.waiting) {
            let _ = session.send(&text);
            chat.busy = true;
        }
        chat.session = Some(session);
        cx.notify();
    }

    /// What Claude Code reported.
    pub(super) fn claude_event(&mut self, root: &Option<PathBuf>, ev: Event, cx: &mut Context<Self>) {
        let Some(chat) = self.agent_chats.iter_mut().find(|c| &c.root == root) else { return };
        match ev {
            // Shown by the history menu, below.
            Event::Conversations(_) | Event::Past(_) => {}
            // Sent again at the start of every turn.
            Event::Ready { model, commands, .. } => {
                chat.running_model = model;
                chat.commands = commands;
            }
            Event::Text(t) => {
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
                chat.finish_thought();
                chat.busy = false;
                let stopped = std::mem::take(&mut chat.stopping);
                match error {
                    Some(_) if stopped => chat.entries.push(Entry::Note(tr("已停止。", "Stopped.").into())),
                    Some(e) => chat.entries.push(Entry::Error(e)),
                    None => {}
                }
                // The limits are known only once a request was made.
                if let Some(s) = &chat.session {
                    let _ = s.request_usage();
                }
            }
            Event::Failed(msg) => {
                chat.finish_thought();
                chat.busy = false;
                chat.session = None;
                chat.entries.push(Entry::Error(msg));
            }
            Event::Exited => {
                chat.session = None;
                chat.busy = false;
                chat.starting = false;
            }
        }
        chat.scroll.scroll_to_bottom();
        cx.notify();
    }

    // -----------------------------------------------------------------
    // What the user does

    /// Enter in the box: say it, even while Claude Code is still working (it queues).
    pub fn claude_send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.claude_chat_mut(window, cx).input.read(cx).value().trim().to_string();
        if text.is_empty() {
            return;
        }
        let full = format!("{}{text}", self.chat_context(cx));
        let chat = self.claude_chat_mut(window, cx);
        chat.input.update(cx, |i, cx| i.set_value("", window, cx));
        chat.entries.push(Entry::User(text));
        chat.banner_closed = chat.banner_closed && chat.warning().is_none();
        chat.busy = true;
        match chat.session.as_ref().map(|s| s.send(&full)) {
            Some(Ok(())) => {}
            Some(Err(e)) => {
                chat.busy = false;
                chat.entries.push(Entry::Error(e.to_string()));
            }
            // Not up yet: it goes out as soon as it is.
            None => chat.waiting.push(full),
        }
        if self.claude_chat().is_some_and(|c| c.session.is_none() && !c.starting) {
            self.ensure_native_claude(false, window, cx);
        }
        self.claude_chat_mut(window, cx).scroll.scroll_to_bottom();
        cx.notify();
    }

    pub(super) fn claude_stop(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let chat = self.claude_chat_mut(window, cx);
        if let Some(s) = &chat.session {
            chat.stopping = true;
            let _ = s.interrupt();
        }
        cx.notify();
    }

    pub(super) fn claude_answer(&mut self, id: &str, allow: bool, window: &mut Window, cx: &mut Context<Self>) {
        let chat = self.claude_chat_mut(window, cx);
        if let Some(Entry::Ask { answer, .. }) = chat.entries.iter_mut().rev().find(|e| matches!(e, Entry::Ask { id: i, .. } if i == id)) {
            *answer = Some(allow);
        }
        let decision = if allow { Decision::Allow(None) } else { Decision::Deny(tr("用户拒绝了。", "The user said no.").into()) };
        if let Some(s) = &chat.session {
            let _ = s.answer(id, &decision);
        }
        cx.notify();
    }

    pub(super) fn claude_set_model(&mut self, value: &str, window: &mut Window, cx: &mut Context<Self>) {
        let chat = self.claude_chat_mut(window, cx);
        chat.model = Some(value.to_string());
        if let Some(s) = &chat.session {
            let _ = s.set_model(Some(value));
        }
        cx.notify();
    }

    /// The mode menu: Full Access asks first, the others switch at once.
    pub(super) fn claude_choose_mode(&mut self, mode: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        if mode != FULL_ACCESS || self.claude_chat().is_some_and(|c| c.mode == FULL_ACCESS) {
            self.claude_set_mode(mode, window, cx);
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
                        view.update(cx, |this, cx| this.claude_set_mode(FULL_ACCESS, w, cx));
                    })))
        });
    }

    pub(super) fn claude_set_mode(&mut self, mode: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        let chat = self.claude_chat_mut(window, cx);
        chat.mode = mode;
        if let Some(s) = &chat.session {
            let _ = s.set_permission_mode(mode);
        }
        cx.notify();
    }

    // -----------------------------------------------------------------
    // Drawing

    /// The panel while Claude Code is selected: the switch, the conversation, the box.
    pub(super) fn render_claude_chat(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let view = cx.entity();
        let header = h_flex()
            .h(px(34.))
            .px_2()
            .gap_1()
            .items_center()
            .border_b_1()
            .border_color(theme.border)
            .child(div().flex_1().child(self.render_ai_switch(cx)))
            .child(
                Button::new("claude-terminal")
                    .ghost()
                    .xsmall()
                    .label(tr("终端", "Terminal"))
                    .tooltip(tr("改用终端里的 Claude Code", "Use Claude Code in a terminal instead"))
                    .on_click(cx.listener(|this, _, window, cx| this.set_ai_native(false, window, cx))),
            )
            .child(
                Button::new("claude-new")
                    .ghost()
                    .xsmall()
                    .label(tr("新对话", "New"))
                    .tooltip(tr("结束这个会话，开一个新的（不续聊）", "End this session and start a new one (without resuming)"))
                    .on_click(cx.listener(|this, _, window, cx| this.restart_ai_agent(super::terminal::Agent::Claude, window, cx))),
            )
            .child(Button::new("claude-close").ghost().xsmall().icon(IconName::Close).on_click(cx.listener(|this, _, _, cx| {
                this.chat.open = false;
                cx.notify();
            })));

        let Some(chat) = self.claude_chat() else {
            return v_flex().size_full().bg(theme.sidebar).border_l_1().border_color(theme.border).child(header).into_any_element();
        };
        let root = chat.root.as_deref();

        // The conversation, on a timeline.
        let mut list = v_flex().relative().p_3().pl(px(30.)).gap_3();
        list = list.child(div().absolute().left(px(17.)).top_0().bottom_0().w(px(1.)).bg(theme.border));
        if chat.entries.is_empty() {
            let hint = if chat.starting {
                tr("正在启动 Claude Code…", "Starting Claude Code…")
            } else {
                tr("问任何关于这个项目的问题，或者让它改代码。", "Ask anything about this project, or ask for changes.")
            };
            list = list.child(div().text_sm().text_color(theme.muted_foreground).child(hint));
        }
        for (i, e) in chat.entries.iter().enumerate() {
            list = list.child(self.render_entry(i, e, chat, root, cx));
        }
        if chat.busy {
            let working = if chat.thinking_since.is_some() { tr("思考中…", "Thinking…") } else { tr("工作中…", "Working…") };
            list = list.child(div().text_xs().text_color(theme.muted_foreground).child(working));
        }

        // The usage banner: a limit nearly used up.
        let banner = chat.warning().filter(|_| !chat.banner_closed).map(|l| {
            let mut text = format!("{} {}% {}", tr("已用", "You've used"), (l.used * 100.0).round() as i64, window_name(&l.window));
            text.push_str(tr("额度", " limit"));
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
                    this.claude_chat_mut(window, cx).banner_closed = true;
                    cx.notify();
                })))
        });

        // Slash commands: the ones that match what is typed.
        let typed = chat.input.read(cx).value().to_string();
        let commands: Vec<String> = if typed.starts_with('/') && !typed.contains(' ') {
            let prefix = typed.trim_start_matches('/').to_lowercase();
            chat.commands.iter().filter(|c| c.to_lowercase().starts_with(&prefix)).take(8).cloned().collect()
        } else {
            Vec::new()
        };
        let menu = (!commands.is_empty()).then(|| {
            v_flex().mx_2().mb_1().p_1().rounded(px(6.)).border_1().border_color(theme.border).bg(theme.background).children(commands.into_iter().enumerate().map(|(i, c)| {
                let name = c.clone();
                Button::new(("claude-cmd", i)).ghost().xsmall().label(format!("/{c}")).on_click(cx.listener(move |this, _, window, cx| {
                    let text = format!("/{name} ");
                    let chat = this.claude_chat_mut(window, cx);
                    chat.input.update(cx, |input, cx| input.set_value(text.clone(), window, cx));
                    this.focus_claude_input(window, cx);
                }))
            }))
        });

        // The toolbar under the box: model, permission mode, selection, limits, stop / send.
        let model_button = {
            let models: Vec<(String, String)> = chat.models.iter().map(|m| (m.value.clone(), m.name.clone())).collect();
            let view = view.clone();
            Button::new("claude-model").ghost().xsmall().label(format!("{} ▾", chat.model_name())).dropdown_menu(move |mut menu: PopupMenu, w, _| {
                for (value, name) in models.clone() {
                    menu = menu.item(PopupMenuItem::new(name).on_click(w.listener_for(&view, move |this, _, window, cx| this.claude_set_model(&value, window, cx))));
                }
                menu
            })
        };
        let mode_label = MODES.iter().find(|m| m.0 == chat.mode).map_or("", |m| tr(m.1, m.2));
        let mode_button = {
            let view = view.clone();
            let full = chat.mode == FULL_ACCESS;
            let button = Button::new("claude-mode").xsmall();
            let button = if full { button.danger() } else { button.ghost() };
            button.label(format!("{}{mode_label} ▾", if full { "⚠ " } else { "" })).dropdown_menu(move |mut menu: PopupMenu, w, _| {
                for (value, zh, en) in MODES {
                    menu = menu.item(PopupMenuItem::new(tr(zh, en)).on_click(w.listener_for(&view, move |this, _, window, cx| this.claude_choose_mode(value, window, cx))));
                }
                menu
            })
        };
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
                    if let Some(s) = &this.claude_chat_mut(window, cx).session {
                        let _ = s.request_usage();
                    }
                }))
        });
        let action = if chat.busy {
            Button::new("claude-stop").small().label(tr("停止", "Stop")).on_click(cx.listener(|this, _, window, cx| this.claude_stop(window, cx)))
        } else {
            Button::new("claude-send").small().primary().label(tr("发送", "Send")).on_click(cx.listener(|this, _, window, cx| this.claude_send(window, cx)))
        };
        let toolbar = h_flex()
            .gap_1()
            .items_center()
            .child(model_button)
            .child(mode_button)
            .children((selected_lines > 0).then(|| div().text_xs().text_color(theme.muted_foreground).child(format!("{selected_lines} {}", tr("行已选中", "lines selected")))))
            .children(limit_chip)
            .child(div().flex_1())
            .child(action);

        let footer = v_flex()
            .p_2()
            .gap_1()
            .border_t_1()
            .border_color(theme.border)
            .child(Textarea::new(&chat.input).text_sm())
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
            Entry::Tool { name, input, output, mark, .. } => {
                let color = match mark {
                    Mark::Running => theme.warning,
                    Mark::Done => theme.success,
                    Mark::Failed => theme.danger,
                };
                let about = if matches!(name.as_str(), "Read" | "Write" | "Edit" | "MultiEdit" | "NotebookEdit") {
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
                            .child(h_flex().gap_2().child(div().text_sm().font_weight(FontWeight::SEMIBOLD).child(name.clone())).child(about))
                            .children(self.render_tool_card(i, name, input, output.as_deref(), chat, cx)),
                    )
                    .into_any_element()
            }
            Entry::Ask { id, tool, input, reason, answer } => {
                let subject = match tool.as_str() {
                    "Bash" => input["command"].as_str().unwrap_or("").to_string(),
                    _ => tool_subject(tool, input, root),
                };
                let (aid, did) = (id.clone(), id.clone());
                let mut card = v_flex().gap_1().p_2().rounded(px(6.)).border_1().border_color(theme.warning).child(
                    div().text_sm().child(format!("{} {tool}？", tr("要使用", "Use"))),
                );
                if !subject.is_empty() {
                    card = card.child(div().text_xs().font_family(theme.mono_font_family.clone()).text_color(theme.muted_foreground).child(subject));
                }
                if let Some(r) = reason {
                    card = card.child(div().text_xs().text_color(theme.muted_foreground).child(r.clone()));
                }
                card = match answer {
                    None => card.child(
                        h_flex()
                            .gap_1()
                            .child(Button::new(("claude-allow", i)).xsmall().primary().label(tr("允许", "Allow")).on_click(cx.listener(move |this, _, window, cx| this.claude_answer(&aid, true, window, cx))))
                            .child(Button::new(("claude-deny", i)).xsmall().ghost().label(tr("拒绝", "Deny")).on_click(cx.listener(move |this, _, window, cx| this.claude_answer(&did, false, window, cx)))),
                    ),
                    Some(true) => card.child(div().text_xs().text_color(theme.success).child(tr("已允许", "Allowed"))),
                    Some(false) => card.child(div().text_xs().text_color(theme.muted_foreground).child(tr("已拒绝", "Denied"))),
                };
                row().child(dot(theme.warning)).child(card).into_any_element()
            }
            Entry::Note(t) => row().child(div().text_xs().text_color(theme.muted_foreground).child(t.clone())).into_any_element(),
            Entry::Resumed => row()
                .child(dot(theme.muted_foreground))
                .child(div().text_xs().text_color(theme.muted_foreground).child(tr(
                    "接着这个项目上一次的对话继续（之前的内容这里不显示）。点「新对话」重新开始。",
                    "Continuing this project's last conversation (its history isn't shown here). Choose New to start over.",
                )))
                .into_any_element(),
            Entry::Error(t) => row().child(dot(theme.danger)).child(div().text_sm().text_color(theme.danger).child(t.clone())).into_any_element(),
        }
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
                        let chat = this.claude_chat_mut(window, cx);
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

    pub fn claude_entries(&self) -> Vec<String> {
        self.claude_chat()
            .map(|c| {
                c.entries
                    .iter()
                    .map(|e| match e {
                        Entry::User(t) => format!("you: {t}"),
                        Entry::Assistant { text, .. } => format!("claude: {text}"),
                        Entry::Thought { secs } => format!("thought: {}", secs.is_some()),
                        Entry::Tool { name, mark, .. } => format!("tool: {name} {mark:?}"),
                        Entry::Ask { tool, answer, .. } => format!("ask: {tool} {answer:?}"),
                        Entry::Note(t) => format!("note: {t}"),
                        Entry::Resumed => "resumed".to_string(),
                        Entry::Error(t) => format!("error: {t}"),
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    pub fn claude_busy(&self) -> bool {
        self.claude_chat().is_some_and(|c| c.busy)
    }

    pub fn claude_model_names(&self) -> Vec<String> {
        self.claude_chat().map(|c| c.models.iter().map(|m| m.name.clone()).collect()).unwrap_or_default()
    }

    pub fn claude_model_label(&self) -> String {
        self.claude_chat().map(AgentChat::model_name).unwrap_or_default()
    }

    /// (window, whole percent) of each limit.
    pub fn claude_limits(&self) -> Vec<(String, i64)> {
        self.claude_chat().map(|c| c.limits.iter().map(|l| (l.window.clone(), (l.used * 100.0).round() as i64)).collect()).unwrap_or_default()
    }

    pub fn claude_warning(&self) -> Option<String> {
        self.claude_chat().and_then(|c| c.warning().filter(|_| !c.banner_closed).map(|l| l.window.clone()))
    }

    pub fn claude_draft(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.claude_chat_mut(window, cx).input.update(cx, |i, cx| i.set_value(text.to_string(), window, cx));
    }

    pub fn claude_answer_for_test(&mut self, allow: bool, window: &mut Window, cx: &mut Context<Self>) {
        let id = self.claude_chat().and_then(|c| c.entries.iter().rev().find_map(|e| if let Entry::Ask { id, answer: None, .. } = e { Some(id.clone()) } else { None }));
        if let Some(id) = id {
            self.claude_answer(&id, allow, window, cx);
        }
    }

    pub fn claude_set_model_for_test(&mut self, value: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.claude_set_model(value, window, cx);
    }

    pub fn claude_set_mode_for_test(&mut self, mode: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(m) = MODES.iter().find(|m| m.0 == mode) {
            self.claude_set_mode(m.0, window, cx);
        }
    }

    /// The mode menu's choice, as clicked (Full Access opens its confirmation).
    pub fn claude_choose_mode_for_test(&mut self, mode: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(m) = MODES.iter().find(|m| m.0 == mode) {
            self.claude_choose_mode(m.0, window, cx);
        }
    }

    pub fn claude_mode(&self) -> String {
        self.claude_chat().map(|c| c.mode.to_string()).unwrap_or_default()
    }

    pub fn claude_stop_for_test(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.claude_stop(window, cx);
    }
}
