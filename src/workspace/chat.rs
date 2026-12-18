//! The AI chat panel: ask about the project; the model reads and searches
//! files itself, and every change it wants to make opens side by side for
//! the user to accept or reject.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use futures::StreamExt as _;
use gpui_kit::component::{
    ActiveTheme as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{RopeExt as _, Textarea, TextareaState},
    text::TextView,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use mojipad_core::ai::agent::{self, Event, Msg, Stop};
use mojipad_core::ai::image::{self as picture, Picture};
use mojipad_core::ai::tools;
use serde_json::Value;

use super::Workspace;
use super::ide::Asker;
use crate::i18n::tr;

#[derive(Clone, Debug, PartialEq)]
pub enum ToolState {
    Running,
    Done,
    Failed(String),
    Accepted,
    Rejected,
}

#[derive(Clone, Debug, PartialEq)]
pub enum CmdState {
    /// Waiting for the user's go-ahead.
    Asking,
    Running,
    /// Exit code (None: stopped).
    Done(Option<i32>),
    Denied,
    Failed(String),
}

/// The user's answer to a command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CmdAnswer {
    Run,
    /// Run it and every later one in this chat.
    RunAll,
    Deny,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Item {
    User(String),
    /// Pictures the user sent (before their text).
    Pictures(Vec<Arc<gpui_kit::Image>>),
    Assistant(String),
    Thinking(String),
    Tool { label: String, state: ToolState },
    /// A command the model wants to run.
    Command { cmd: String, state: CmdState, output: String },
    Note(String),
    Error(String),
}

pub(super) struct Chat {
    pub open: bool,
    /// What the AI panel shows in this project; none until the user picks (then the last choice applies).
    pub(super) mode: Option<super::ai_panel::AiMode>,
    /// The panel already opened by itself for this project (it is not forced open again after the user closes it).
    pub(super) auto_shown: bool,
    pub input: Entity<TextareaState>,
    pub items: Vec<Item>,
    msgs: Vec<Msg>,
    pub busy: bool,
    /// What the model is doing right now ("writing a change…").
    status: Option<String>,
    cancel: Arc<AtomicBool>,
    task: Option<Task<()>>,
    scroll: ScrollHandle,
    /// Pasted pictures waiting to be sent, with their thumbnails.
    pictures: Vec<(Picture, Arc<gpui_kit::Image>)>,
    /// Commands run without asking (the user said so, this chat).
    allow_commands: bool,
    /// Edits written without the side-by-side review.
    pub auto_accept: bool,
    /// Who hears the answer to the command being asked about.
    cmd_answer: Option<futures::channel::oneshot::Sender<CmdAnswer>>,
    /// Command items showing all their output.
    expanded: std::collections::HashSet<usize>,
}

impl Chat {
    pub fn new(window: &mut Window, cx: &mut Context<Workspace>) -> Self {
        let input = cx.new(|cx| TextareaState::new(window, cx).auto_grow(2, 10).placeholder(tr("问问这个项目…（回车发送，⇧回车换行，可粘贴截图）", "Ask about this project… (Enter sends, ⇧Enter for a new line; paste screenshots too)")));
        Chat { open: false, mode: None, auto_shown: false, input, items: Vec::new(), msgs: Vec::new(), busy: false, status: None, cancel: Arc::default(), task: None, scroll: ScrollHandle::new(), pictures: Vec::new(), allow_commands: false, auto_accept: false, cmd_answer: None, expanded: Default::default() }
    }
}

const MAX_ROUNDS: usize = 40;

/// A tool's answer for the model, and how it shows in the chat.
type ToolOutcome = (Result<String, String>, ToolState);

fn system_prompt(root: Option<&std::path::Path>) -> String {
    let place = match root {
        Some(r) => format!("You work in the user's project folder {} — tool paths are relative to it.", r.display()),
        None => "No project folder is open, so the file tools are unavailable.".into(),
    };
    format!(
        "You are the AI assistant inside Mojipad, a code and text editor. {place} \
         Look at the code with the tools (list_files, search, read_file) before answering questions about it; don't guess file contents. \
         To change files, use edit_file (replace an exact, unique piece of text) or write_file (new or fully rewritten files). \
         The user reviews every change side by side and accepts or rejects it (or has auto-accept on); the tool result tells you which. Keep changes focused. \
         After changing code, check it: get_problems shows the language servers' errors, and run_command runs the project's tests or build (the user approves each command). \
         If a check fails, fix the cause and check again; stop and ask when you're stuck or a command is refused. \
         You can also manage the user's Mojipad projects (what Switch Project lists): list_projects shows saved projects and candidates with how recently each was used, \
         update_projects proposes changes for the user to accept, open_project opens one. \
         Reply in the language the user writes in, concisely, in Markdown."
    )
}

/// "Read src/main.rs", "Search “foo”" …
fn tool_label(name: &str, input: &Value) -> String {
    let s = |k: &str| input.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    match name {
        "list_files" => {
            let f = s("folder");
            let g = s("glob");
            format!("{}{}{}", tr("列出文件", "List files"), if f.is_empty() { String::new() } else { format!(" {f}") }, if g.is_empty() { String::new() } else { format!(" {g}") })
        }
        "read_file" => format!("{} {}", tr("读取", "Read"), s("path")),
        "search" => format!("{} “{}”", tr("搜索", "Search"), s("query")),
        "edit_file" => format!("{} {}", tr("修改", "Edit"), s("path")),
        "write_file" => format!("{} {}", tr("写入", "Write"), s("path")),
        "list_projects" => tr("查看项目列表", "List projects").to_string(),
        "update_projects" => tr("修改项目列表", "Change the project list").to_string(),
        "open_project" => format!("{} {}", tr("打开项目", "Open project"), s("project")),
        "get_problems" => tr("查看语言服务器报告的问题", "Read the problems language servers report").to_string(),
        other => other.to_string(),
    }
}

/// The pictures on the clipboard: an image, or picture files copied in the Finder.
pub(super) fn clipboard_pictures(item: &ClipboardItem) -> Vec<Vec<u8>> {
    let mut raw: Vec<Vec<u8>> = Vec::new();
    for e in item.entries() {
        match e {
            ClipboardEntry::Image(img) => raw.push(img.bytes.clone()),
            ClipboardEntry::ExternalPaths(paths) => {
                for p in paths.paths() {
                    let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    if picture::is_picture_name(&name)
                        && std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.len() <= picture::MAX_FILE)
                        && let Ok(b) = std::fs::read(p)
                    {
                        raw.push(b);
                    }
                }
            }
            _ => {}
        }
    }
    raw
}

impl Workspace {
    /// The project folder the chat's tools work in.
    fn chat_root(&self) -> Option<PathBuf> {
        self.sidebar.root.clone()
    }

    pub(super) fn toggle_chat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let focused = self.ai_focused(window, cx);
        if self.chat.open && focused {
            self.chat.open = false;
            if let Some(d) = self.docs.get(self.active) {
                let f = d.editor.focus_handle(cx);
                window.focus(&f, cx);
            }
        } else {
            self.chat.open = true;
            if let Some(agent) = self.ai_mode().agent() {
                self.ensure_ai_agent(agent, false, window, cx);
            }
            self.focus_ai(window, cx);
        }
        cx.notify();
    }

    pub(super) fn new_chat(&mut self, cx: &mut Context<Self>) {
        self.chat_stop(cx);
        self.chat.items.clear();
        self.chat.msgs.clear();
        self.chat.pictures.clear();
        self.chat.allow_commands = false;
        self.chat.expanded.clear();
        cx.notify();
    }

    pub(super) fn chat_stop(&mut self, cx: &mut Context<Self>) {
        self.chat.cancel.store(true, Ordering::Relaxed);
        // A command waiting for an answer: not run.
        if let Some(tx) = self.chat.cmd_answer.take() {
            let _ = tx.send(CmdAnswer::Deny);
        }
        if self.chat.busy {
            self.chat.items.push(Item::Note(tr("已停止。", "Stopped.").into()));
        }
        self.chat.busy = false;
        self.chat.status = None;
        self.chat.task = None;
        cx.notify();
    }

    /// The open file and the selection, for the model.
    pub(super) fn chat_context(&self, cx: &App) -> String {
        let Some(d) = self.docs.get(self.active).filter(|d| d.panel.is_none() && d.compare.is_none()) else { return String::new() };
        let Some(path) = d.path.as_ref() else { return String::new() };
        let rel = self.sidebar.root.as_ref().and_then(|r| path.strip_prefix(r).ok()).unwrap_or(path).display().to_string();
        let ed = d.editor.read(cx);
        let r = ed.selected_range();
        let mut out = format!("[The user has {rel} open.]\n");
        if !r.is_empty() && r.len() < 12_000 {
            let text = ed.text();
            let (a, b) = (text.offset_to_point(r.start).row + 1, text.offset_to_point(r.end).row + 1);
            out.push_str(&format!("[Selected, lines {a}–{b} of {rel}:]\n```\n{}\n```\n", text.slice(r)));
        }
        out.push('\n');
        out
    }

    /// Enter in the chat box sends (⇧Enter: a new line).
    pub(super) fn chat_intercept(&mut self, ev: &KeystrokeEvent, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let k = &ev.keystroke;
        // A menu under the native box (commands after `/`, files after `@`) takes the arrows, Tab, Enter and Esc.
        let plain = !(k.modifiers.shift || k.modifiers.alt || k.modifiers.control || k.modifiers.platform);
        if self.chat.open && plain && matches!(k.key.as_str(), "up" | "down" | "tab" | "enter" | "escape") && self.native_input_focused(window, cx) && self.native_menu_key(&k.key, window, cx) {
            cx.stop_propagation();
            return true;
        }
        // Esc stops a running Claude Code turn, as it does in its own terminal.
        if self.chat.open && k.key == "escape" && self.native_busy() && self.native_input_focused(window, cx) {
            cx.stop_propagation();
            self.native_stop(window, cx);
            return true;
        }
        if !self.chat.open || k.key != "enter" || k.modifiers.shift || k.modifiers.alt {
            return false;
        }
        // The native Claude Code box, or the built-in chat's.
        if self.native_input_focused(window, cx) {
            cx.stop_propagation();
            self.native_send(window, cx);
            return true;
        }
        if !self.chat.input.focus_handle(cx).is_focused(window) {
            return false;
        }
        cx.stop_propagation();
        self.chat_send(window, cx);
        true
    }

    /// A paste into the chat box: pictures (an image, or picture files
    /// copied in the Finder) are attached; anything else pastes as text.
    pub fn chat_paste(&mut self, item: &ClipboardItem, cx: &mut Context<Self>) -> bool {
        let raw = clipboard_pictures(item);
        if raw.is_empty() {
            return false;
        }
        let task = cx.background_executor().spawn(async move { raw.iter().map(|b| picture::prepare(b)).collect::<Vec<_>>() });
        cx.spawn(async move |this, cx| {
            let done = task.await;
            let _ = this.update(cx, |w, cx| {
                for r in done {
                    match r {
                        Ok(p) => w.chat_attach(p),
                        Err(e) => w.chat.items.push(Item::Error(format!("{}{e}", tr("这张图片打不开：", "Couldn't read that picture: ")))),
                    }
                }
                cx.notify();
            });
        })
        .detach();
        true
    }

    pub(super) fn chat_attach(&mut self, p: Picture) {
        let format = if p.mime == "image/png" { ImageFormat::Png } else { ImageFormat::Jpeg };
        let thumb = Arc::new(gpui_kit::Image::from_bytes(format, p.bytes.clone()));
        self.chat.pictures.push((p, thumb));
    }

    pub fn chat_send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.chat.input.read(cx).value().trim().to_string();
        if (text.is_empty() && self.chat.pictures.is_empty()) || self.chat.busy {
            return;
        }
        let Some(ep) = self.ai_endpoint(window, cx) else { return };
        if !self.chat.pictures.is_empty() && ep.base_url.contains("deepseek.com") {
            self.chat.items.push(Item::Error(
                tr("DeepSeek 看不了图片。要问图片，请在 设置 → AI 里换成能看图的模型（比如 Claude），或者先把图片移除。", "DeepSeek can't read pictures. To ask about one, switch to a model that can (Claude, for example) in Settings → AI, or remove the picture.").into(),
            ));
            cx.notify();
            return;
        }
        let root = self.chat_root();
        let full = format!("{}{text}", self.chat_context(cx));
        self.chat.input.update(cx, |i, cx| i.set_value("", window, cx));
        let pictures = std::mem::take(&mut self.chat.pictures);
        if !pictures.is_empty() {
            self.chat.items.push(Item::Pictures(pictures.iter().map(|p| p.1.clone()).collect()));
        }
        if !text.is_empty() {
            self.chat.items.push(Item::User(text));
        }
        let pics: Vec<Picture> = pictures.into_iter().map(|p| p.0).collect();
        self.chat.msgs.push(Msg::user_with(&full, &pics));
        self.chat.busy = true;
        self.chat.cancel = Arc::new(AtomicBool::new(false));
        let cancel = self.chat.cancel.clone();
        let system = system_prompt(root.as_deref());
        let mut tools = if root.is_some() { tools::defs().into_iter().chain(tools::check_defs()).collect() } else { Vec::new() };
        tools.extend(tools::app_defs());
        self.chat.task = Some(cx.spawn_in(window, async move |this, cx| {
            for _ in 0..MAX_ROUNDS {
                let Ok(msgs) = this.update(cx, |w, _| w.chat.msgs.clone()) else { return };
                let (tx, mut rx) = futures::channel::mpsc::unbounded::<Event>();
                let (ep2, system2, tools2, cancel2) = (ep.clone(), system.clone(), tools.clone(), cancel.clone());
                let turn = cx.background_executor().spawn(async move { agent::turn(&ep2, &system2, &msgs, &tools2, &cancel2, &mut |ev| drop(tx.unbounded_send(ev))) });
                while let Some(ev) = rx.next().await {
                    let _ = this.update(cx, |w, cx| w.chat_event(ev, cx));
                }
                let result = turn.await;
                if cancel.load(Ordering::Relaxed) {
                    return;
                }
                let (m, stop) = match result {
                    Ok(r) => r,
                    Err(f) => {
                        let _ = this.update(cx, |w, cx| {
                            let mut e = super::ai::failure_text(&f, &w.ai_provider_name());
                            if f.status == 400 && w.chat.msgs.iter().any(Msg::has_pictures) {
                                e.push_str(tr("\n这个模型可能看不了图片：试试 Claude 这类能看图的模型，或点「新对话」不带图片重问。", "\nThis model may not read pictures: try one that does (Claude, for example), or start a New chat without them."));
                            }
                            w.chat.items.push(Item::Error(e));
                            w.chat_done(cx);
                        });
                        return;
                    }
                };
                let calls = m.tool_uses();
                let _ = this.update(cx, |w, cx| {
                    w.chat.msgs.push(m);
                    w.chat.status = None;
                    cx.notify();
                });
                if stop == Stop::MaxTokens {
                    let _ = this.update(cx, |w, _| w.chat.items.push(Item::Note(tr("回答太长，被截断了。", "The reply was cut off (too long).").into())));
                }
                if stop != Stop::ToolUse || calls.is_empty() {
                    break;
                }
                let mut results = Vec::new();
                for (id, name, input) in calls {
                    if name == "run_command" && let Some(root) = root.clone() {
                        let Ok(r) = Self::chat_command(&this, &root, &input, &cancel, cx).await else { return };
                        if cancel.load(Ordering::Relaxed) {
                            return;
                        }
                        results.push(match r {
                            Ok(c) => (id, c, false),
                            Err(e) => (id, e, true),
                        });
                        continue;
                    }
                    let label = tool_label(&name, &input);
                    let Ok(ix) = this.update(cx, |w, cx| {
                        w.chat.items.push(Item::Tool { label, state: ToolState::Running });
                        cx.notify();
                        w.chat.items.len() - 1
                    }) else {
                        return;
                    };
                    let (content, state) = if tools::is_app(&name) {
                        let Ok(r) = Self::chat_app_tool(&this, &id, &name, &input, cx).await else { return };
                        r
                    } else if root.is_none() {
                        let e = "No folder is open in Mojipad, so the file tools are unavailable.".to_string();
                        (Err(e.clone()), ToolState::Failed(e))
                    } else if name == "get_problems" {
                        let r = this.update(cx, |w, _| w.problems_for_ai()).map_err(|_| ());
                        let Ok(text) = r else { return };
                        (Ok(text), ToolState::Done)
                    } else if tools::is_edit(&name) {
                        let root = root.clone().unwrap_or_default();
                        let auto = this.update(cx, |w, _| w.chat.auto_accept).unwrap_or(false);
                        match tools::propose(&root, &name, &input) {
                            Err(e) => (Err(e.clone()), ToolState::Failed(e)),
                            Ok(p) if auto => match this.update_in(cx, |w, window, cx| w.chat_write(&p.path, &p.new, window, cx)) {
                                Ok(Ok(())) => (Ok("The change was applied (the user has auto-accept on); the file is saved.".to_string()), ToolState::Accepted),
                                Ok(Err(e)) => (Err(e.clone()), ToolState::Failed(e)),
                                Err(_) => return,
                            },
                            Ok(p) => {
                                let (otx, orx) = futures::channel::oneshot::channel();
                                let _ = this.update_in(cx, |w, window, cx| w.propose_change(format!("chat-{id}"), p.path.clone(), p.old.clone(), p.new.clone(), "AI", Asker::Chat(otx), window, cx));
                                match orx.await {
                                    Ok(true) => (Ok("The user accepted the change; the file is saved.".to_string()), ToolState::Accepted),
                                    _ => (Err("The user rejected this change. Ask what they would like instead, or try another approach.".to_string()), ToolState::Rejected),
                                }
                            }
                        }
                    } else {
                        let (root2, name2, input2) = (root.clone().unwrap_or_default(), name.clone(), input.clone());
                        let r = cx.background_executor().spawn(async move { tools::run(&root2, &name2, &input2) }).await;
                        let state = match &r {
                            Ok(_) => ToolState::Done,
                            Err(e) => ToolState::Failed(e.clone()),
                        };
                        (r, state)
                    };
                    if cancel.load(Ordering::Relaxed) {
                        return;
                    }
                    let _ = this.update(cx, |w, cx| {
                        if let Some(Item::Tool { state: s, .. }) = w.chat.items.get_mut(ix) {
                            *s = state;
                        }
                        cx.notify();
                    });
                    results.push(match content {
                        Ok(c) => (id, c, false),
                        Err(e) => (id, e, true),
                    });
                }
                let _ = this.update(cx, |w, _| w.chat.msgs.push(Msg::tool_results(&results)));
            }
            let _ = this.update(cx, |w, cx| w.chat_done(cx));
        }));
        cx.notify();
    }

    /// Run one of the Mojipad tools (`tools::app_defs`). Err: the window is gone.
    async fn chat_app_tool(this: &WeakEntity<Self>, id: &str, name: &str, input: &Value, cx: &mut AsyncWindowContext) -> Result<ToolOutcome, ()> {
        let done = |r: Result<String, String>| {
            let state = match &r {
                Ok(_) => ToolState::Done,
                Err(e) => ToolState::Failed(e.clone()),
            };
            (r, state)
        };
        match name {
            "list_projects" => {
                let task = this.update(cx, |w, cx| w.ai_list_projects(cx)).map_err(|_| ())?;
                Ok(done(task.await))
            }
            "open_project" => this.update_in(cx, |w, window, cx| done(w.ai_open_project(input, window, cx))).map_err(|_| ()),
            _ => match this.update(cx, |w, _| w.ai_project_changes(input)).map_err(|_| ())? {
                Err(e) => Ok(done(Err(e))),
                Ok(None) => Ok(done(Ok("Nothing to change: the project list already has that.".into()))),
                Ok(Some((path, old, new, lines))) => {
                    let (otx, orx) = futures::channel::oneshot::channel();
                    this.update_in(cx, |w, window, cx| w.propose_change(format!("chat-{id}"), path, old, new, "AI", Asker::Chat(otx), window, cx)).map_err(|_| ())?;
                    Ok(match orx.await {
                        Ok(true) => (Ok(format!("The user accepted; the project list now has these changes:\n{}", lines.join("\n"))), ToolState::Accepted),
                        _ => (Err("The user rejected this change to the project list. Ask what they would like instead.".to_string()), ToolState::Rejected),
                    })
                }
            },
        }
    }

    /// Ask about, then run, a command for the model. Err: the window is gone.
    async fn chat_command(this: &WeakEntity<Self>, root: &std::path::Path, input: &Value, cancel: &Arc<AtomicBool>, cx: &mut AsyncWindowContext) -> Result<Result<String, String>, ()> {
        let cmd = input.get("command").and_then(Value::as_str).unwrap_or("").trim().to_string();
        if cmd.is_empty() || input.get("__invalid_json").is_some() {
            return Ok(Err("command is required".into()));
        }
        let (otx, orx) = futures::channel::oneshot::channel();
        let (ix, ask) = this
            .update(cx, |w, cx| {
                let ask = !w.chat.allow_commands;
                w.chat.items.push(Item::Command { cmd: cmd.clone(), state: if ask { CmdState::Asking } else { CmdState::Running }, output: String::new() });
                if ask {
                    w.chat.cmd_answer = Some(otx);
                    w.chat.status = Some(tr("等你决定是否运行这条命令…", "Waiting for you to allow the command…").into());
                }
                w.chat.scroll.scroll_to_bottom();
                cx.notify();
                (w.chat.items.len() - 1, ask)
            })
            .map_err(|_| ())?;
        let set = |state: CmdState, output: Option<String>, cx: &mut AsyncWindowContext| {
            this.update(cx, |w, cx| {
                if let Some(Item::Command { state: s, output: o, .. }) = w.chat.items.get_mut(ix) {
                    *s = state;
                    if let Some(out) = output {
                        *o = out;
                    }
                }
                w.chat.status = None;
                cx.notify();
            })
            .map_err(|_| ())
        };
        if ask {
            let answer = orx.await.unwrap_or(CmdAnswer::Deny);
            if answer == CmdAnswer::Deny {
                set(CmdState::Denied, None, cx)?;
                return Ok(Err("The user declined to run this command. Ask them, or continue without it.".into()));
            }
            set(CmdState::Running, None, cx)?;
        }
        let (root, cmd2, cancel2) = (root.to_path_buf(), cmd.clone(), cancel.clone());
        let r = cx.background_executor().spawn(async move { tools::run_command(&root, &cmd2, 300, &cancel2) }).await;
        Ok(match r {
            Ok(res) => {
                set(CmdState::Done(res.code), Some(res.output.clone()), cx)?;
                let head = match (res.code, res.timed_out) {
                    (_, true) => "Stopped after 5 minutes.".to_string(),
                    (Some(c), _) => format!("Exit code {c}."),
                    (None, _) => "Stopped.".to_string(),
                };
                Ok(format!("{head}\n{}", if res.output.is_empty() { "(no output)" } else { &res.output }))
            }
            Err(e) => {
                set(CmdState::Failed(e.clone()), None, cx)?;
                Err(format!("couldn't run it: {e}"))
            }
        })
    }

    /// The answer to the command being asked about.
    pub fn chat_command_answer(&mut self, answer: CmdAnswer, cx: &mut Context<Self>) {
        if answer == CmdAnswer::RunAll {
            self.chat.allow_commands = true;
        }
        if let Some(tx) = self.chat.cmd_answer.take() {
            let _ = tx.send(answer);
        }
        cx.notify();
    }

    /// Write an edit straight away (auto-accept).
    fn chat_write(&mut self, path: &std::path::Path, contents: &str, window: &mut Window, cx: &mut Context<Self>) -> Result<(), String> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        mojipad_core::file::write(path, contents.as_bytes()).map_err(|e| e.to_string())?;
        self.check_open_docs(window, cx);
        Ok(())
    }

    /// The language servers' problems as text for the model.
    fn problems_for_ai(&self) -> String {
        let root = self.sidebar.root.clone();
        let ps = self.problems();
        if ps.is_empty() {
            return "No problems reported (only files open in Mojipad are checked, and only where a language server runs).".into();
        }
        let mut out: Vec<String> = ps
            .iter()
            .take(200)
            .map(|p| {
                let rel = root.as_deref().and_then(|r| p.path.strip_prefix(r).ok()).unwrap_or(&p.path).display().to_string();
                format!("{rel}:{}:{}: {} {}", p.line + 1, p.col + 1, if p.error { "error" } else { "warning" }, p.message)
            })
            .collect();
        if ps.len() > 200 {
            out.push(format!("… and {} more", ps.len() - 200));
        }
        out.join("\n")
    }

    fn chat_done(&mut self, cx: &mut Context<Self>) {
        self.chat.busy = false;
        self.chat.status = None;
        cx.notify();
    }

    fn chat_event(&mut self, ev: Event, cx: &mut Context<Self>) {
        match ev {
            Event::Text(t) => {
                self.chat.status = None;
                match self.chat.items.last_mut() {
                    Some(Item::Assistant(s)) => s.push_str(&t),
                    _ => self.chat.items.push(Item::Assistant(t)),
                }
            }
            Event::Thinking(t) => match self.chat.items.last_mut() {
                Some(Item::Thinking(s)) => s.push_str(&t),
                _ => self.chat.items.push(Item::Thinking(t)),
            },
            Event::ToolStart(name) => {
                self.chat.status = Some(if tools::is_edit(&name) || name == "update_projects" { tr("正在写修改…", "Writing a change…").into() } else { tr("正在查看项目…", "Looking at the project…").into() });
            }
        }
        self.chat.scroll.scroll_to_bottom();
        cx.notify();
    }

    pub(super) fn render_chat(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.chat.open {
            return None;
        }
        if self.native_kind() == Some(super::agent_chat::Kind::DeepSeek) {
            return Some(self.render_native_chat(cx));
        }
        if let Some(agent) = self.ai_mode().agent() {
            return Some(self.render_ai_agent(agent, cx));
        }
        let theme = cx.theme().clone();
        // Two rows: the switch and close on top (they don't fit beside the chat's
        // own buttons in a narrow panel), the chat's buttons below.
        let top = h_flex()
            .h(px(34.))
            .px_2()
            .gap_1()
            .items_center()
            .child(div().flex_1().child(self.render_ai_switch(cx)))
            .child(Button::new("chat-close").ghost().xsmall().icon(gpui_kit::component::IconName::Close).on_click(cx.listener(|this, _, _, cx| {
                this.chat.open = false;
                cx.notify();
            })));
        let tools = h_flex()
            .h(px(28.))
            .px_2()
            .gap_1()
            .items_center()
            .border_b_1()
            .border_color(theme.border)
            .child(div().flex_1().text_xs().text_color(theme.muted_foreground).child(self.ai_provider_name()))
            .child({
                let b = Button::new("chat-auto")
                    .xsmall()
                    .label(tr("自动接受", "Auto-accept"))
                    .tooltip(tr("打开后，AI 的修改直接写入文件，不再逐个确认（可以用 Git 查看和撤回）", "When on, the AI's changes are written without asking each time (review or undo them with Git)"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.chat.auto_accept = !this.chat.auto_accept;
                        cx.notify();
                    }));
                if self.chat.auto_accept { b.primary() } else { b.ghost() }
            })
            .child(Button::new("chat-new").ghost().xsmall().label(tr("新对话", "New")).on_click(cx.listener(|this, _, _, cx| this.new_chat(cx))));
        let header = v_flex().child(top).child(tools);
        let mut list = v_flex().p_2().gap_2();
        if self.chat.items.is_empty() {
            let hint = if self.chat_root().is_some() {
                tr("问任何关于这个项目的问题，或者让它改代码。它会自己读文件、搜索；每处修改都会并排显示，由你接受或拒绝。", "Ask anything about this project, or ask for changes. It reads and searches files itself; every change shows side by side for you to accept or reject.")
            } else {
                tr("打开一个文件夹，它就能读、搜索、修改项目里的文件。", "Open a folder and it can read, search and change the project's files.")
            };
            list = list.child(div().text_sm().text_color(theme.muted_foreground).child(hint));
        }
        for (i, item) in self.chat.items.iter().enumerate() {
            let el = match item {
                Item::Pictures(pics) => h_flex()
                    .self_end()
                    .flex_wrap()
                    .justify_end()
                    .gap_1()
                    .children(pics.iter().map(|p| img(p.clone()).max_w(px(160.)).max_h(px(120.)).rounded(px(6.))))
                    .into_any_element(),
                Item::User(t) => div().self_end().max_w(relative(0.9)).px_2().py_1().rounded(px(8.)).bg(theme.accent).text_sm().child(t.clone()).into_any_element(),
                Item::Assistant(t) => {
                    let copy = t.clone();
                    v_flex()
                        .w_full()
                        .text_sm()
                        .child(TextView::markdown(("chat-md", i), t.clone()).selectable(true))
                        .child(
                            h_flex().justify_end().child(
                                Button::new(("chat-copy", i))
                                    .ghost()
                                    .xsmall()
                                    .icon(gpui_kit::component::IconName::Copy)
                                    .tooltip(tr("复制回答（Markdown）", "Copy reply (Markdown)"))
                                    .on_click(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(copy.clone()))),
                            ),
                        )
                        .into_any_element()
                }
                Item::Thinking(t) => {
                    let n = t.chars().count();
                    div().text_xs().text_color(theme.muted_foreground).italic().child(if crate::i18n::is_zh() { format!("思考了 {n} 字") } else { format!("Thought ({n} characters)") }).into_any_element()
                }
                Item::Tool { label, state } => {
                    let (mark, color) = match state {
                        ToolState::Running => ("…", theme.muted_foreground),
                        ToolState::Done => ("✓", theme.muted_foreground),
                        ToolState::Accepted => ("✓", theme.success),
                        ToolState::Rejected => ("✕", theme.danger),
                        ToolState::Failed(_) => ("!", theme.warning),
                    };
                    let extra = match state {
                        ToolState::Accepted => tr("（已接受）", " (accepted)"),
                        ToolState::Rejected => tr("（已拒绝）", " (rejected)"),
                        ToolState::Running => "",
                        _ => "",
                    };
                    h_flex()
                        .gap_1p5()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(div().text_color(color).child(mark))
                        .child(div().child(format!("{label}{extra}")))
                        .into_any_element()
                }
                Item::Command { cmd, state, output } => self.render_command(i, cmd, state, output, cx),
                Item::Note(t) => div().text_xs().text_color(theme.muted_foreground).child(t.clone()).into_any_element(),
                Item::Error(t) => div().text_sm().text_color(theme.danger).child(t.clone()).into_any_element(),
            };
            list = list.child(el);
        }
        if self.chat.busy {
            let s = self.chat.status.clone().unwrap_or_else(|| tr("思考中…", "Thinking…").into());
            list = list.child(div().text_xs().text_color(theme.muted_foreground).child(s));
        }
        let busy = self.chat.busy;
        let footer = v_flex()
            .p_2()
            .gap_1()
            .border_t_1()
            .border_color(theme.border)
            .when(!self.chat.pictures.is_empty(), |d| {
                d.child(h_flex().flex_wrap().gap_1().children(self.chat.pictures.iter().enumerate().map(|(i, (_, thumb))| {
                    div()
                        .relative()
                        .child(img(thumb.clone()).h(px(56.)).max_w(px(96.)).rounded(px(4.)).border_1().border_color(theme.border))
                        .child(
                            div().absolute().top(px(-4.)).right(px(-4.)).child(
                                Button::new(("chat-unattach", i)).xsmall().icon(gpui_kit::component::IconName::Close).rounded(px(8.)).on_click(cx.listener(move |this, _, _, cx| {
                                    if i < this.chat.pictures.len() {
                                        this.chat.pictures.remove(i);
                                    }
                                    cx.notify();
                                })),
                            ),
                        )
                })))
            })
            .child({
                let ws = cx.entity().downgrade();
                Textarea::new(&self.chat.input).text_sm().on_paste(move |item, _, cx| ws.update(cx, |w, cx| w.chat_paste(item, cx)).unwrap_or(false))
            })
            .child(
                h_flex()
                    .justify_end()
                    .child(if busy {
                        Button::new("chat-stop").small().label(tr("停止", "Stop")).on_click(cx.listener(|this, _, _, cx| this.chat_stop(cx)))
                    } else {
                        Button::new("chat-send").small().primary().label(tr("发送", "Send")).on_click(cx.listener(|this, _, w, cx| this.chat_send(w, cx)))
                    }),
            );
        Some(
            v_flex()
                .size_full()
                .bg(theme.sidebar)
                .border_l_1()
                .border_color(theme.border)
                .child(header)
                .child(div().id("chat-list").flex_1().min_h_0().overflow_y_scroll().track_scroll(&self.chat.scroll).child(list))
                .child(footer)
                .into_any_element(),
        )
    }

    fn render_command(&self, i: usize, cmd: &str, state: &CmdState, output: &str, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let (status, color) = match state {
            CmdState::Asking => (tr("要运行这条命令吗？", "Run this command?").to_string(), theme.warning),
            CmdState::Running => (tr("正在运行…", "Running…").to_string(), theme.muted_foreground),
            CmdState::Done(Some(0)) => (tr("完成（退出码 0）", "Done (exit code 0)").to_string(), theme.success),
            CmdState::Done(Some(c)) => (format!("{} {c}", tr("失败，退出码", "Failed, exit code")), theme.danger),
            CmdState::Done(None) => (tr("已停止", "Stopped").to_string(), theme.muted_foreground),
            CmdState::Denied => (tr("没有运行", "Not run").to_string(), theme.muted_foreground),
            CmdState::Failed(e) => (format!("{} {e}", tr("运行不了：", "Couldn't run:")), theme.danger),
        };
        let mut col = v_flex()
            .w_full()
            .gap_1()
            .p_2()
            .rounded(px(6.))
            .border_1()
            .border_color(theme.border)
            .bg(theme.background)
            .child(div().text_xs().font_family("monospace").child(format!("$ {cmd}")))
            .child(div().text_xs().text_color(color).child(status));
        if *state == CmdState::Asking {
            col = col.child(
                h_flex()
                    .gap_1()
                    .child(Button::new(("cmd-run", i)).xsmall().primary().label(tr("运行", "Run")).on_click(cx.listener(|this, _, _, cx| this.chat_command_answer(CmdAnswer::Run, cx))))
                    .child(
                        Button::new(("cmd-run-all", i))
                            .xsmall()
                            .label(tr("本次对话都允许", "Allow all in this chat"))
                            .on_click(cx.listener(|this, _, _, cx| this.chat_command_answer(CmdAnswer::RunAll, cx))),
                    )
                    .child(Button::new(("cmd-deny", i)).xsmall().ghost().label(tr("不运行", "Don't run")).on_click(cx.listener(|this, _, _, cx| this.chat_command_answer(CmdAnswer::Deny, cx)))),
            );
        }
        if !output.is_empty() {
            let lines: Vec<&str> = output.lines().collect();
            let open = self.chat.expanded.contains(&i);
            let shown = if open || lines.len() <= 12 { output.to_string() } else { lines[lines.len() - 12..].join("\n") };
            col = col.child(div().max_h(px(if open { 600. } else { 220. })).overflow_hidden().text_xs().font_family("monospace").text_color(theme.muted_foreground).child(shown));
            if lines.len() > 12 {
                col = col.child(
                    Button::new(("cmd-more", i))
                        .xsmall()
                        .ghost()
                        .label(if open { tr("收起", "Less") } else { tr("显示全部输出", "Show all output") })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if !this.chat.expanded.remove(&i) {
                                this.chat.expanded.insert(i);
                            }
                            cx.notify();
                        })),
                );
            }
        }
        col.into_any_element()
    }

    // Test helpers.

    pub fn set_chat_auto_accept(&mut self, on: bool) {
        self.chat.auto_accept = on;
    }

    pub fn new_chat_for_test(&mut self, cx: &mut Context<Self>) {
        self.new_chat(cx);
    }

    pub fn chat_items(&self) -> Vec<Item> {
        self.chat.items.clone()
    }

    pub fn chat_pictures(&self) -> usize {
        self.chat.pictures.len()
    }

    pub fn chat_draft(&self, cx: &App) -> String {
        self.chat.input.read(cx).value().to_string()
    }

    pub fn chat_busy(&self) -> bool {
        self.chat.busy
    }

    pub fn chat_ask(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.chat.open = true;
        self.chat.input.update(cx, |i, cx| i.set_value(text.to_string(), window, cx));
        self.chat_send(window, cx);
    }
}
