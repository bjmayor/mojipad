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
pub enum Item {
    User(String),
    /// Pictures the user sent (before their text).
    Pictures(Vec<Arc<gpui_kit::Image>>),
    Assistant(String),
    Thinking(String),
    Tool { label: String, state: ToolState },
    Note(String),
    Error(String),
}

pub(super) struct Chat {
    pub open: bool,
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
}

impl Chat {
    pub fn new(window: &mut Window, cx: &mut Context<Workspace>) -> Self {
        let input = cx.new(|cx| TextareaState::new(window, cx).auto_grow(2, 10).placeholder(tr("问问这个项目…（回车发送，⇧回车换行，可粘贴截图）", "Ask about this project… (Enter sends, ⇧Enter for a new line; paste screenshots too)")));
        Chat { open: false, input, items: Vec::new(), msgs: Vec::new(), busy: false, status: None, cancel: Arc::default(), task: None, scroll: ScrollHandle::new(), pictures: Vec::new() }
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
         The user reviews every change side by side and accepts or rejects it; the tool result tells you which. Keep changes focused. \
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
        other => other.to_string(),
    }
}

impl Workspace {
    /// The project folder the chat's tools work in.
    fn chat_root(&self) -> Option<PathBuf> {
        self.sidebar.root.clone()
    }

    pub(super) fn toggle_chat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let focused = self.chat.input.focus_handle(cx).is_focused(window);
        if self.chat.open && focused {
            self.chat.open = false;
            if let Some(d) = self.docs.get(self.active) {
                let f = d.editor.focus_handle(cx);
                window.focus(&f, cx);
            }
        } else {
            self.chat.open = true;
            let f = self.chat.input.focus_handle(cx);
            window.focus(&f, cx);
        }
        cx.notify();
    }

    pub(super) fn new_chat(&mut self, cx: &mut Context<Self>) {
        self.chat_stop(cx);
        self.chat.items.clear();
        self.chat.msgs.clear();
        self.chat.pictures.clear();
        cx.notify();
    }

    pub(super) fn chat_stop(&mut self, cx: &mut Context<Self>) {
        self.chat.cancel.store(true, Ordering::Relaxed);
        if self.chat.busy {
            self.chat.items.push(Item::Note(tr("已停止。", "Stopped.").into()));
        }
        self.chat.busy = false;
        self.chat.status = None;
        self.chat.task = None;
        cx.notify();
    }

    /// The open file and the selection, for the model.
    fn chat_context(&self, cx: &App) -> String {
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
        if !self.chat.open || k.key != "enter" || k.modifiers.shift || k.modifiers.alt || !self.chat.input.focus_handle(cx).is_focused(window) {
            return false;
        }
        cx.stop_propagation();
        self.chat_send(window, cx);
        true
    }

    /// A paste into the chat box: pictures (an image, or picture files
    /// copied in the Finder) are attached; anything else pastes as text.
    pub fn chat_paste(&mut self, item: &ClipboardItem, cx: &mut Context<Self>) -> bool {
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
        let mut tools = if root.is_some() { tools::defs() } else { Vec::new() };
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
                    } else if tools::is_edit(&name) {
                        let root = root.clone().unwrap_or_default();
                        match tools::propose(&root, &name, &input) {
                            Err(e) => (Err(e.clone()), ToolState::Failed(e)),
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
        let theme = cx.theme().clone();
        let header = h_flex()
            .h(px(34.))
            .px_2()
            .gap_1()
            .items_center()
            .border_b_1()
            .border_color(theme.border)
            .child(div().flex_1().text_sm().font_weight(FontWeight::SEMIBOLD).child(tr("AI 对话", "AI Chat")))
            .child(div().text_xs().text_color(theme.muted_foreground).child(self.ai_provider_name()))
            .child(Button::new("chat-new").ghost().xsmall().label(tr("新对话", "New")).on_click(cx.listener(|this, _, _, cx| this.new_chat(cx))))
            .child(Button::new("chat-close").ghost().xsmall().icon(gpui_kit::component::IconName::Close).on_click(cx.listener(|this, _, _, cx| {
                this.chat.open = false;
                cx.notify();
            })));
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

    // Test helpers.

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
