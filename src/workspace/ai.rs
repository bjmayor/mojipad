//! AI: rewrite, fix, shorten, translate, explain or summarize the
//! selection, follow a typed instruction (⌘K), and write commit messages.
//! Nothing is sent until the user asks, and only the selection (or the
//! document when nothing is selected, or the diff of a commit).

use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use futures::StreamExt as _;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Sizable as _, WindowExt as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Input, InputEvent, InputState},
    notification::Notification,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use mojipad_core::ai::{self, Change, Chunk, Endpoint, Failure, KeySource, KeyStore, Task as Job};
use mojipad_core::scm::Kind;

use super::Workspace;
use crate::i18n::tr;

/// The longest selection sent (bytes).
const MAX_TEXT: usize = 200_000;
/// The most of a diff sent for a commit message.
const MAX_DIFF: usize = 60_000;
/// Context around the caret for an instruction without a selection.
const CONTEXT: usize = 12_000;

/// One request and its reply.
pub(super) struct Run {
    doc: u64,
    job: Job,
    /// The text sent, and where it was.
    range: Range<usize>,
    original: String,
    instruction: String,
    text: String,
    thinking: String,
    done: bool,
    error: Option<String>,
    truncated: bool,
    show_thinking: bool,
    show_diff: bool,
    cancel: Arc<AtomicBool>,
    _task: Option<Task<()>>,
}

pub(super) struct Ai {
    /// The AI bar under the editor is showing.
    pub open: bool,
    pub prompt: Entity<InputState>,
    pub run: Option<Run>,
    /// Writing a commit message (cancel flag).
    pub commit: Option<(Arc<AtomicBool>, Task<()>)>,
    pub store: KeyStore,
    /// Settings → AI.
    pub key_input: Entity<InputState>,
    pub models: Vec<String>,
    pub models_busy: bool,
    pub check: Option<Result<String, String>>,
    pub checking: bool,
    /// Where each provider's key comes from (keychain reads are slow-ish).
    key_cache: RefCell<HashMap<String, Option<KeySource>>>,
    _subs: Vec<Subscription>,
}

enum Msg {
    Chunk(Chunk),
    Done(Result<ai::Finish, Failure>),
}

impl Ai {
    pub(super) fn new(store: KeyStore, window: &mut Window, cx: &mut Context<Workspace>) -> Ai {
        let prompt = cx.new(|cx| {
            InputState::new(window, cx).placeholder(tr("让 AI 做什么？例如：改成更正式的语气 / 写一段介绍", "Ask AI… e.g. make it more formal / write an intro"))
        });
        let key_input = cx.new(|cx| InputState::new(window, cx).masked(true).placeholder(tr("粘贴 API Key", "Paste an API key")));
        let subs = vec![cx.subscribe_in(&prompt, window, |this, _, ev: &InputEvent, window, cx| {
            if let InputEvent::PressEnter { secondary, .. } = ev {
                if *secondary {
                    this.ai_accept(false, window, cx);
                } else {
                    this.ai_submit_prompt(window, cx);
                }
            }
        })];
        Ai {
            open: false,
            prompt,
            run: None,
            commit: None,
            store,
            key_input,
            models: Vec::new(),
            models_busy: false,
            check: None,
            checking: false,
            key_cache: RefCell::new(HashMap::new()),
            _subs: subs,
        }
    }

    /// Where the key for `id` comes from.
    pub(super) fn key_source(&self, id: &str) -> Option<KeySource> {
        if let Some(s) = self.key_cache.borrow().get(id) {
            return s.clone();
        }
        let s = self.store.find(id).map(|(_, s)| s);
        self.key_cache.borrow_mut().insert(id.to_string(), s.clone());
        s
    }

    pub(super) fn forget_key_source(&self) {
        self.key_cache.borrow_mut().clear();
    }
}

fn job_label(job: Job) -> &'static str {
    match job {
        Job::Polish => tr("润色", "Improve Writing"),
        Job::Fix => tr("改错", "Fix Spelling & Grammar"),
        Job::Shorten => tr("精简", "Make Shorter"),
        Job::Translate => tr("翻译（中⇄英）", "Translate (Chinese ⇄ English)"),
        Job::Explain => tr("解释", "Explain"),
        Job::Summarize => tr("总结", "Summarize"),
        Job::Custom => tr("指令", "Instruction"),
        Job::CommitMessage => tr("提交说明", "Commit Message"),
        Job::Humanize => tr("去 AI 味", "Remove AI Tells"),
    }
}

/// A failure in words.
pub(super) fn failure_text(f: &Failure, provider: &str) -> String {
    let why = match f.status {
        0 => tr("连不上 AI 服务（网络或代理问题）", "Couldn't reach the AI service (network or proxy)"),
        401 | 403 => tr("API Key 无效或没有权限", "The API key is invalid or not allowed"),
        402 => tr("账户余额不足", "The account is out of credit"),
        404 => tr("地址或模型名不对", "Wrong address or model name"),
        429 => tr("请求太频繁或额度用完了，稍后再试", "Rate limited or quota used up; try again later"),
        500..=599 => tr("AI 服务出错了，稍后再试", "The AI service had a problem; try again later"),
        _ if f.refused => tr("模型拒绝了这个请求", "The model declined this request"),
        _ => tr("请求失败", "The request failed"),
    };
    format!("{why}（{provider}）：{f}")
}

impl Workspace {
    /// The provider's display name.
    pub(super) fn ai_provider_name(&self) -> String {
        let id = &self.settings.ai.provider;
        match ai::preset(id) {
            Some(p) => tr(p.name_zh, p.name).to_string(),
            None => tr("自定义", "Custom").to_string(),
        }
    }

    /// Where completion-as-you-type goes, if it's on and set up (quietly).
    pub(super) fn ai_inline_endpoint(&self) -> Option<Endpoint> {
        if !self.settings.ai.inline_completion {
            return None;
        }
        self.ai_completion_endpoint()
    }

    /// The completion provider, if set up (inline suggestions and next-edit
    /// predictions use it).
    pub(super) fn ai_completion_endpoint(&self) -> Option<Endpoint> {
        let id = self.settings.ai.completion_id().to_string();
        let target = self.settings.ai.completion_target();
        let key = self.ai.store.find(&id).map(|(k, _)| k);
        if target.base_url.is_empty() || target.model.is_empty() || (key.is_none() && !ai::keyless(&id, &target)) {
            return None;
        }
        Some(Endpoint::new(target, key.unwrap_or_default(), &self.settings.ai.proxy))
    }

    /// AI → Suggest While Typing: on or off (asks for a key first).
    pub(super) fn toggle_ai_inline(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settings.ai.inline_completion = !self.settings.ai.inline_completion;
        // Its provider may not be the one chat uses: check that one.
        if self.settings.ai.inline_completion && self.ai_inline_endpoint().is_none() {
            self.settings.ai.inline_completion = false;
            window.push_notification(
                Notification::info(tr(
                    "边写边补全还没设置好：在 设置 → AI 里选好补全用的服务商，并给它填上 API Key（Ollama 不需要）。",
                    "Suggest While Typing isn't set up: in Settings → AI, pick the provider for suggestions and add its API key (Ollama needs none).",
                )),
                cx,
            );
            self.open_ai_settings(window, cx);
            return;
        }
        let msg = if self.settings.ai.inline_completion {
            tr("已打开 AI 边写边补全：停顿时在光标处给出灰色建议，按 Tab 采用。每次建议都会用你的 API Key 发一次请求。", "Suggest While Typing is on: pause and a grey suggestion appears at the cursor; Tab takes it. Each suggestion is one request on your API key.")
        } else {
            tr("已关闭 AI 边写边补全。", "Suggest While Typing is off.")
        };
        window.push_notification(Notification::info(msg), cx);
        cx.notify();
    }

    /// Where to send requests, or (having said why) `None`.
    pub(super) fn ai_endpoint(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<Endpoint> {
        let id = self.settings.ai.provider.clone();
        let target = self.settings.ai.target(&id);
        let key = self.ai.store.find(&id).map(|(k, _)| k);
        if target.base_url.is_empty() || target.model.is_empty() || (key.is_none() && !ai::keyless(&id, &target)) {
            window.push_notification(
                Notification::info(tr(
                    "先在 设置 → AI 里选好服务商并填上 API Key。没填之前 Mojipad 不会联网。",
                    "Choose a provider and add an API key in Settings → AI first. Mojipad sends nothing until then.",
                )),
                cx,
            );
            self.open_ai_settings(window, cx);
            return None;
        }
        Some(Endpoint::new(target, key.unwrap_or_default(), &self.settings.ai.proxy))
    }

    /// AI → Ask AI… (⌘K): show the bar, focus the instruction.
    pub(super) fn ai_open_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.ai.open && self.ai.prompt.focus_handle(cx).is_focused(window) {
            return self.ai_close(window, cx);
        }
        self.ai.open = true;
        let p = self.ai.prompt.clone();
        p.update(cx, |p, cx| p.focus(window, cx));
        cx.notify();
    }

    fn ai_submit_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let instruction = self.ai.prompt.read(cx).value().trim().to_string();
        if instruction.is_empty() {
            return;
        }
        self.ai_start(Job::Custom, instruction, window, cx);
    }

    /// Stop and hide.
    pub(super) fn ai_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(r) = self.ai.run.take() {
            r.cancel.store(true, Ordering::Relaxed);
        }
        self.ai.open = false;
        if let Some(d) = self.docs.get(self.active) {
            let e = d.editor.clone();
            e.update(cx, |e, cx| e.focus(window, cx));
        }
        cx.notify();
    }

    /// Escape: close the bar if it's open.
    pub(super) fn ai_escape(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.ai.open {
            return false;
        }
        self.ai_close(window, cx);
        true
    }

    pub(super) fn ai_stop(&mut self, cx: &mut Context<Self>) {
        if let Some(r) = self.ai.run.as_mut() {
            r.cancel.store(true, Ordering::Relaxed);
            r.done = true;
            r._task = None;
        }
        cx.notify();
    }

    /// Run `job` on the selection (or the document).
    pub(super) fn ai_start(&mut self, job: Job, instruction: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(doc) = self.docs.get(self.active) else { return };
        if doc.panel.is_some() || doc.compare.is_some() {
            return self.notify_error(tr("请在文本标签页里使用 AI。", "Use AI in a text tab."), window, cx);
        }
        if job.edits() && doc.readonly.is_some() {
            return self.notify_error(tr("这个文件是只读的。", "This file is read-only."), window, cx);
        }
        let doc_id = doc.id;
        let editor = doc.editor.read(cx);
        let all = editor.text().to_string();
        let mut range = editor.selected_range();
        range.end = range.end.min(all.len());
        range.start = range.start.min(range.end);
        let mut instruction = instruction;
        if range.is_empty() {
            if job == Job::Custom {
                // Write at the caret, with the text around it as context.
                let at = range.start;
                let mut lo = at.saturating_sub(CONTEXT);
                while !all.is_char_boundary(lo) {
                    lo -= 1;
                }
                let mut hi = (at + CONTEXT).min(all.len());
                while !all.is_char_boundary(hi) {
                    hi += 1;
                }
                if !all.trim().is_empty() {
                    instruction = format!(
                        "{instruction}\n\nThe document (only for context; ⟦cursor⟧ marks where your reply will be inserted):\n<document>\n{}⟦cursor⟧{}\n</document>",
                        &all[lo..at],
                        &all[at..hi]
                    );
                }
            } else {
                // Not the front matter: that's data, not prose.
                let body = if job == Job::Humanize { mojipad_core::novel::front::split(&all).1.len() } else { all.len() };
                range = all.len() - body..all.len();
            }
        }
        let original = all[range.clone()].to_string();
        if job != Job::Custom && original.trim().is_empty() {
            return self.notify_error(tr("没有可处理的文字。先选中一段吧。", "There's no text to work on. Select some first."), window, cx);
        }
        if original.len() > MAX_TEXT {
            return self.notify_error(tr("选中的文字太长了，请选一部分。", "That's too much text. Select a part of it."), window, cx);
        }
        let Some(ep) = self.ai_endpoint(window, cx) else { return };
        if job == Job::Humanize {
            let path = self.docs.iter().find(|d| d.id == doc_id).and_then(|d| d.path.clone());
            match self.humanize_instruction(&original, path.as_deref(), window, cx) {
                Some(i) => instruction = i,
                None => return,
            }
        }
        if let Some(r) = self.ai.run.take() {
            r.cancel.store(true, Ordering::Relaxed);
        }
        let zh = tr("中", "en") == "中";
        let ask = ai::prompt(job, &original, &instruction, zh);
        let cancel = Arc::new(AtomicBool::new(false));
        let (tx, mut rx) = futures::channel::mpsc::unbounded::<Msg>();
        // The background executor (not a thread of our own): the test
        // scheduler only allows wake-ups from it.
        let bg = {
            let cancel = cancel.clone();
            cx.background_executor().spawn(async move {
                let tx2 = tx.clone();
                let res = ai::stream(&ep, &ask, &cancel, &mut |c| {
                    let _ = tx2.unbounded_send(Msg::Chunk(c));
                });
                let _ = tx.unbounded_send(Msg::Done(res));
            })
        };
        let provider = self.ai_provider_name();
        let task = cx.spawn(async move |this, cx| {
            let _bg = bg;
            while let Some(m) = rx.next().await {
                let ok = this.update(cx, |this, cx| {
                    let Some(r) = this.ai.run.as_mut() else { return };
                    match m {
                        Msg::Chunk(Chunk::Text(t)) => r.text.push_str(&t),
                        Msg::Chunk(Chunk::Thinking(t)) => r.thinking.push_str(&t),
                        Msg::Done(res) => {
                            r.done = true;
                            match res {
                                Ok(f) => r.truncated = f.truncated,
                                Err(e) => r.error = Some(failure_text(&e, &provider)),
                            }
                        }
                    }
                    cx.notify();
                });
                if ok.is_err() {
                    return;
                }
            }
        });
        self.ai.run = Some(Run {
            doc: doc_id,
            job,
            range,
            original,
            instruction: self.ai.prompt.read(cx).value().to_string(),
            text: String::new(),
            thinking: String::new(),
            done: false,
            error: None,
            truncated: false,
            show_thinking: false,
            show_diff: job != Job::Translate,
            cancel,
            _task: Some(task),
        });
        self.ai.open = true;
        cx.notify();
    }

    /// Run the same request again.
    fn ai_retry(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(r) = &self.ai.run else { return };
        let (job, doc, range, instruction) = (r.job, r.doc, r.range.clone(), r.instruction.clone());
        if let Some(ix) = self.doc_ix(doc) {
            if ix != self.active {
                self.activate(ix, window, cx);
            }
            let e = self.docs[ix].editor.clone();
            e.update(cx, |e, cx| e.set_selected_range(range, cx));
        }
        self.ai_start(job, instruction, window, cx);
    }

    /// The reply as it will go into the document.
    fn ai_result(r: &Run) -> String {
        if r.range.is_empty() { r.text.trim().to_string() } else { ai::clean_reply(&r.original, &r.text) }
    }

    /// Put the reply in: replacing the text sent, or below it.
    pub(super) fn ai_accept(&mut self, below: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(r) = &self.ai.run else { return };
        if !r.done || r.error.is_some() || r.text.trim().is_empty() {
            return;
        }
        let Some(ix) = self.doc_ix(r.doc) else { return };
        // Writing a book: the files as they were before AI touched them.
        if self.novel.root.is_some() {
            self.timeline_snapshot(cx);
        }
        let Some(r) = &self.ai.run else { return };
        let editor = self.docs[ix].editor.clone();
        let all = editor.read(cx).text().to_string();
        // The text may have moved since: find it again.
        let range = if all.get(r.range.clone()) == Some(r.original.as_str()) {
            r.range.clone()
        } else if !r.original.is_empty() && all.matches(r.original.as_str()).count() == 1 {
            let s = all.find(r.original.as_str()).unwrap_or(0);
            s..s + r.original.len()
        } else if r.original.is_empty() && r.range.start <= all.len() && all.is_char_boundary(r.range.start) {
            r.range.clone()
        } else {
            return self.notify_error(tr("原文已经改动，没法放回去了。可以复制结果。", "The text has changed since; copy the result instead."), window, cx);
        };
        let result = Self::ai_result(r);
        let replace = !below && (r.job.edits() || r.job == Job::Custom);
        let (at, insert) = if replace {
            (range.clone(), result.clone())
        } else {
            let end = range.end;
            let nl = if all[..end].ends_with('\n') || end == 0 { "" } else { "\n" };
            let mut s = format!("{nl}{}", result.trim_end());
            s.push('\n');
            (end..end, s)
        };
        if ix != self.active {
            self.activate(ix, window, cx);
        }
        editor.update(cx, |e, cx| {
            e.set_selected_range(at.clone(), cx);
            e.replace(&insert, window, cx);
            e.set_selected_range(at.start..at.start + insert.len(), cx);
            e.focus(window, cx);
        });
        self.ai.run = None;
        self.ai.open = false;
        cx.notify();
    }

    fn ai_copy(&mut self, cx: &mut Context<Self>) {
        if let Some(r) = &self.ai.run {
            cx.write_to_clipboard(ClipboardItem::new_string(Self::ai_result(r)));
        }
    }

    // -----------------------------------------------------------------
    // Commit messages

    /// Write the commit message from the changes (Source Control).
    pub(super) fn scm_ai_message(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((cancel, _)) = self.ai.commit.take() {
            cancel.store(true, Ordering::Relaxed);
            cx.notify();
            return;
        }
        let (Some(repo), Some(st)) = (self.scm.repo.clone(), self.scm.state.clone()) else {
            return self.show_source_control(window, cx);
        };
        let Some(ep) = self.ai_endpoint(window, cx) else { return };
        let amend = self.scm.amend && repo.kind == Kind::Git;
        let cancel = Arc::new(AtomicBool::new(false));
        let (tx, mut rx) = futures::channel::mpsc::unbounded::<Result<Msg, String>>();
        let bg = {
            let cancel = cancel.clone();
            cx.background_executor().spawn(async move {
                let context = match repo.commit_context(&st, amend, MAX_DIFF) {
                    Ok(c) => c,
                    Err(e) => {
                        let _ = tx.unbounded_send(Err(e));
                        return;
                    }
                };
                let ask = ai::prompt(Job::CommitMessage, &context, "", false);
                let tx2 = tx.clone();
                let res = ai::stream(&ep, &ask, &cancel, &mut |c| {
                    let _ = tx2.unbounded_send(Ok(Msg::Chunk(c)));
                });
                let _ = tx.unbounded_send(Ok(Msg::Done(res)));
            })
        };
        let provider = self.ai_provider_name();
        let message = self.scm.message.clone();
        let task = cx.spawn_in(window, async move |this, cx| {
            let _bg = bg;
            let mut text = String::new();
            while let Some(m) = rx.next().await {
                let ok = this.update_in(cx, |this, window, cx| {
                    match m {
                        Ok(Msg::Chunk(Chunk::Text(t))) => {
                            text.push_str(&t);
                            let shown = text.trim_start().to_string();
                            message.update(cx, |m, cx| m.set_value(shown, window, cx));
                        }
                        Ok(Msg::Chunk(Chunk::Thinking(_))) => {}
                        Ok(Msg::Done(res)) => {
                            this.ai.commit = None;
                            match res {
                                Ok(f) if !f.cancelled => {
                                    let clean = ai::clean_reply("", &text);
                                    message.update(cx, |m, cx| m.set_value(clean, window, cx));
                                }
                                Ok(_) => {}
                                Err(e) => this.notify_error(failure_text(&e, &provider), window, cx),
                            }
                        }
                        Err(e) => {
                            this.ai.commit = None;
                            let msg = if e == "nothing to commit" {
                                tr("没有要提交的修改。", "There's nothing to commit.").to_string()
                            } else {
                                e
                            };
                            this.notify_error(msg, window, cx);
                        }
                    }
                    cx.notify();
                });
                if ok.is_err() {
                    return;
                }
            }
        });
        self.ai.commit = Some((cancel, task));
        cx.notify();
    }

    // -----------------------------------------------------------------
    // Settings → AI

    pub(super) fn ai_save_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let key = self.ai.key_input.read(cx).value().trim().to_string();
        if key.is_empty() {
            return;
        }
        let id = self.settings.ai.provider.clone();
        match self.ai.store.set(&id, &key) {
            Ok(()) => {
                let input = self.ai.key_input.clone();
                input.update(cx, |i, cx| i.set_value("", window, cx));
                self.ai.check = None;
                window.push_notification(Notification::success(tr("API Key 已保存。", "The API key is saved.")), cx);
            }
            Err(e) => self.notify_error(format!("{}{e}", tr("保存失败：", "Couldn't save the key: ")), window, cx),
        }
        self.ai.forget_key_source();
        cx.notify();
    }

    pub(super) fn ai_delete_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let id = self.settings.ai.provider.clone();
        if let Err(e) = self.ai.store.delete(&id) {
            self.notify_error(e, window, cx);
        }
        self.ai.forget_key_source();
        self.ai.check = None;
        cx.notify();
    }

    pub(super) fn ai_set_provider(&mut self, id: String, cx: &mut Context<Self>) {
        if self.settings.ai.provider != id {
            self.settings.ai.provider = id;
            self.ai.models.clear();
            self.ai.check = None;
            self.schedule_persist(cx);
        }
        cx.notify();
    }

    /// Change the current provider's settings.
    pub(super) fn ai_edit(&mut self, f: impl FnOnce(&mut ai::Overrides), cx: &mut Context<Self>) {
        let id = self.settings.ai.provider.clone();
        f(self.settings.ai.providers.entry(id).or_default());
        self.ai.check = None;
        self.schedule_persist(cx);
        cx.notify();
    }

    /// Ask the provider which models it has.
    pub(super) fn ai_fetch_models(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ep) = self.ai_endpoint(window, cx) else { return };
        self.ai.models_busy = true;
        let provider = self.ai_provider_name();
        let task = cx.background_executor().spawn(async move { ai::models(&ep) });
        cx.spawn_in(window, async move |this, cx| {
            let res = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.ai.models_busy = false;
                match res {
                    Ok(list) if list.is_empty() => this.notify_error(tr("服务商没有返回模型列表，请手动填写模型名。", "The provider listed no models; type the model name."), window, cx),
                    Ok(list) => this.ai.models = list,
                    Err(e) => this.notify_error(failure_text(&e, &provider), window, cx),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Send a tiny request to check the settings.
    pub(super) fn ai_check(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ep) = self.ai_endpoint(window, cx) else { return };
        self.ai.checking = true;
        self.ai.check = None;
        let provider = self.ai_provider_name();
        let model = ep.model.clone();
        let task = cx.background_executor().spawn(async move {
            let ask = ai::Ask { system: "Reply with the single word OK.".into(), user: "Ping".into(), quick: true };
            let mut text = String::new();
            ai::stream(&ep, &ask, &Arc::new(AtomicBool::new(false)), &mut |c| {
                if let Chunk::Text(t) = c {
                    text.push_str(&t);
                }
            })
            .map(|_| text)
        });
        cx.spawn(async move |this, cx| {
            let res = task.await;
            let _ = this.update(cx, |this, cx| {
                this.ai.checking = false;
                this.ai.check = Some(match res {
                    Ok(t) => Ok(format!("{} {model}：{}", tr("可以用了。", "It works."), t.trim().chars().take(40).collect::<String>())),
                    Err(e) => Err(failure_text(&e, &provider)),
                });
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    // -----------------------------------------------------------------
    // The bar

    pub(super) fn render_ai_bar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.ai.open {
            return None;
        }
        let theme = cx.theme().clone();
        let muted = theme.muted_foreground;
        let model = self.settings.ai.current().model;
        let running = self.ai.run.as_ref().is_some_and(|r| !r.done);
        let head = h_flex()
            .gap_2()
            .items_center()
            .child(div().text_sm().text_color(theme.primary).child("✨"))
            .child(Input::new(&self.ai.prompt).small().flex_1())
            .child(Button::new("ai-send").small().primary().label(tr("发送", "Send")).disabled(running).on_click(cx.listener(|this, _, w, cx| this.ai_submit_prompt(w, cx))))
            .child(div().text_xs().text_color(muted).child(format!("{} · {model}", self.ai_provider_name())))
            .child(Button::new("ai-close").small().ghost().label("✕").tooltip(tr("关闭（Esc）", "Close (Esc)")).on_click(cx.listener(|this, _, w, cx| this.ai_close(w, cx))));

        let mut bar = v_flex().px_3().py_2().gap_2().border_t_1().border_color(theme.border).bg(theme.secondary.opacity(0.5)).child(head);

        let Some(r) = &self.ai.run else {
            let chip = |id: &'static str, job: Job| {
                Button::new(id).xsmall().outline().label(job_label(job)).on_click(cx.listener(move |this, _, w, cx| this.ai_start(job, String::new(), w, cx)))
            };
            bar = bar.child(
                h_flex()
                    .gap_1p5()
                    .flex_wrap()
                    .items_center()
                    .child(div().text_xs().text_color(muted).child(tr("对选中的文字（没选就是全文）：", "On the selection (or the whole text):")))
                    .child(chip("ai-polish", Job::Polish))
                    .child(chip("ai-fix", Job::Fix))
                    .child(chip("ai-shorten", Job::Shorten))
                    .child(chip("ai-translate", Job::Translate))
                    .child(chip("ai-explain", Job::Explain))
                    .child(chip("ai-summarize", Job::Summarize)),
            );
            return Some(bar.into_any_element());
        };

        // Status line.
        let status = if let Some(e) = &r.error {
            div().text_xs().text_color(theme.danger).child(e.clone())
        } else if !r.done && r.text.is_empty() {
            div().text_xs().text_color(muted).child(if r.thinking.is_empty() { tr("正在等待回复…", "Waiting for the reply…") } else { tr("正在思考…", "Thinking…") })
        } else if !r.done {
            div().text_xs().text_color(muted).child(tr("正在写…", "Writing…"))
        } else if r.truncated {
            div().text_xs().text_color(theme.warning).child(tr("回复太长，被截断了。", "The reply was cut off at the length limit."))
        } else {
            div().text_xs().text_color(muted).child(tr("完成", "Done"))
        };
        let mut info = h_flex()
            .gap_2()
            .items_center()
            .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).child(job_label(r.job)))
            .child(status);
        // Removing AI tells: did it? (The same rules, before and after.)
        if r.job == Job::Humanize && r.done && r.error.is_none() && !r.text.trim().is_empty() {
            info = info.child(div().text_xs().text_color(theme.success).child(self.humanize_result_label(r.doc, &r.original, &Self::ai_result(r))));
        }
        info = info.child(div().flex_1());
        if !r.thinking.is_empty() {
            let label = if r.show_thinking { tr("收起思考过程", "Hide Thinking") } else { tr("思考过程", "Thinking") };
            info = info.child(Button::new("ai-think").xsmall().ghost().label(label).on_click(cx.listener(|this, _, _, cx| {
                if let Some(r) = this.ai.run.as_mut() {
                    r.show_thinking = !r.show_thinking;
                }
                cx.notify();
            })));
        }
        if running {
            info = info.child(Button::new("ai-stop").xsmall().label(tr("停止", "Stop")).on_click(cx.listener(|this, _, _, cx| this.ai_stop(cx))));
        }
        bar = bar.child(info);

        // Thinking, then the reply.
        if r.show_thinking || (!r.done && r.text.is_empty() && !r.thinking.is_empty()) {
            let tail: String = if r.show_thinking { r.thinking.clone() } else { tail_chars(&r.thinking, 600) };
            bar = bar.child(
                div()
                    .id("ai-thinking")
                    .max_h(px(140.))
                    .overflow_y_scroll()
                    .text_xs()
                    .text_color(muted)
                    .whitespace_normal()
                    .child(tail),
            );
        }
        if !r.text.is_empty() {
            let result = Self::ai_result(r);
            let body: AnyElement = if r.job.edits() && r.show_diff && !r.range.is_empty() && r.done {
                diff_text(&r.original, &result, cx)
            } else {
                div().child(if r.done { result } else { r.text.trim_start().to_string() }).into_any_element()
            };
            bar = bar.child(
                div()
                    .id("ai-result")
                    .max_h(px(300.))
                    .overflow_y_scroll()
                    .p_2()
                    .rounded_md()
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.background)
                    .text_sm()
                    .child(body),
            );
        }

        // Buttons.
        if r.done && r.error.is_none() && !r.text.trim().is_empty() {
            let edits = r.job.edits() || r.job == Job::Custom;
            let insert_only = r.range.is_empty();
            let mut row = h_flex().gap_2().items_center();
            if edits {
                let label = if insert_only { tr("插入", "Insert") } else { tr("替换", "Replace") };
                row = row.child(
                    Button::new("ai-accept")
                        .small()
                        .primary()
                        .label(label)
                        .tooltip(if cfg!(target_os = "macos") { "⌘↩" } else { "Ctrl+Enter" })
                        .on_click(cx.listener(|this, _, w, cx| this.ai_accept(false, w, cx))),
                );
            }
            if !insert_only {
                let b = Button::new("ai-below").small().label(tr("插入到下方", "Insert Below")).on_click(cx.listener(|this, _, w, cx| this.ai_accept(true, w, cx)));
                row = row.child(if edits { b } else { b.primary() });
            }
            row = row.child(Button::new("ai-copy").small().label(tr("复制", "Copy")).on_click(cx.listener(|this, _, _, cx| this.ai_copy(cx))));
            if r.job.edits() && !r.range.is_empty() {
                let label = if r.show_diff { tr("只看结果", "Result Only") } else { tr("显示改动", "Show Changes") };
                row = row.child(Button::new("ai-diff").small().ghost().label(label).on_click(cx.listener(|this, _, _, cx| {
                    if let Some(r) = this.ai.run.as_mut() {
                        r.show_diff = !r.show_diff;
                    }
                    cx.notify();
                })));
            }
            row = row
                .child(Button::new("ai-retry").small().ghost().label(tr("重试", "Retry")).on_click(cx.listener(|this, _, w, cx| this.ai_retry(w, cx))))
                .child(div().flex_1())
                .child(Button::new("ai-discard").small().ghost().label(tr("放弃", "Discard")).on_click(cx.listener(|this, _, w, cx| this.ai_close(w, cx))));
            bar = bar.child(row);
        } else if r.done {
            bar = bar.child(
                h_flex()
                    .gap_2()
                    .child(Button::new("ai-retry").small().label(tr("重试", "Retry")).on_click(cx.listener(|this, _, w, cx| this.ai_retry(w, cx))))
                    .when(r.error.is_some(), |d| {
                        d.child(Button::new("ai-settings").small().ghost().label(tr("AI 设置…", "AI Settings…")).on_click(cx.listener(|this, _, w, cx| this.open_ai_settings(w, cx))))
                    }),
            );
        }
        let _ = model;
        Some(bar.into_any_element())
    }

    // -----------------------------------------------------------------
    // Tests and screenshots

    /// The AI bar's state: (job, reply, done, error).
    pub fn ai_state(&self) -> Option<(String, String, bool, Option<String>)> {
        self.ai.run.as_ref().map(|r| (format!("{:?}", r.job), r.text.clone(), r.done, r.error.clone()))
    }

    pub fn ai_busy(&self) -> bool {
        self.ai.run.as_ref().is_some_and(|r| !r.done) || self.ai.commit.is_some()
    }

    /// Point AI at `base_url` with `format` ("openai" / "anthropic") and a key.
    pub fn set_ai_endpoint(&mut self, format: &str, base_url: &str, model: &str, key: &str, cx: &mut Context<Self>) {
        self.settings.ai.provider = ai::CUSTOM.into();
        self.settings.ai.providers.insert(
            ai::CUSTOM.into(),
            ai::Overrides { format: ai::Format::from_key(format), base_url: base_url.into(), model: model.into() },
        );
        let _ = self.ai.store.set(ai::CUSTOM, key);
        self.ai.forget_key_source();
        cx.notify();
    }

    /// Suggest while typing on or off (tests).
    pub fn set_ai_inline(&mut self, on: bool) {
        self.settings.ai.inline_completion = on;
    }

    pub fn set_ai_next_edit(&mut self, on: bool, cx: &mut Context<Self>) {
        self.settings.ai.next_edit = on;
        self.next_edit_tab_changed(cx);
    }

    /// Start a job by name ("polish", "translate", … or an instruction).
    pub fn run_ai(&mut self, job: &str, window: &mut Window, cx: &mut Context<Self>) {
        let j = match job {
            "polish" => Job::Polish,
            "fix" => Job::Fix,
            "shorten" => Job::Shorten,
            "translate" => Job::Translate,
            "explain" => Job::Explain,
            "summarize" => Job::Summarize,
            "humanize" => Job::Humanize,
            _ => {
                let p = self.ai.prompt.clone();
                p.update(cx, |p, cx| p.set_value(job.to_string(), window, cx));
                Job::Custom
            }
        };
        let instruction = if j == Job::Custom { job.to_string() } else { String::new() };
        self.ai_start(j, instruction, window, cx);
    }

    pub fn accept_ai(&mut self, below: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.ai_accept(below, window, cx);
    }

    pub fn write_commit_message(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.scm_ai_message(window, cx);
    }

    pub fn commit_message(&self, cx: &App) -> String {
        self.scm.message.read(cx).value().to_string()
    }
}

fn tail_chars(s: &str, n: usize) -> String {
    let count = s.chars().count();
    if count <= n { s.to_string() } else { format!("…{}", s.chars().skip(count - n).collect::<String>()) }
}

/// The word diff from `old` to `new`, removed text struck through.
fn diff_text(old: &str, new: &str, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let (red, green) = (theme.danger, theme.success);
    let mut text = String::new();
    let mut highlights = Vec::new();
    for (kind, part) in ai::word_diff(old, new) {
        let start = text.len();
        text.push_str(&part);
        let style = match kind {
            Change::Same => continue,
            Change::Removed => HighlightStyle {
                color: Some(red),
                background_color: Some(red.opacity(0.12)),
                strikethrough: Some(StrikethroughStyle { thickness: px(1.), color: Some(red) }),
                ..Default::default()
            },
            Change::Added => HighlightStyle { color: Some(green), background_color: Some(green.opacity(0.15)), ..Default::default() },
        };
        highlights.push((start..text.len(), style));
    }
    div().child(StyledText::new(text).with_highlights(highlights)).into_any_element()
}

// ---------------------------------------------------------------------------
// Settings → AI

use gpui_kit::component::setting::{SettingField, SettingGroup, SettingItem, SettingPage};

impl Workspace {
    pub(super) fn render_ai_settings(&self, cx: &mut Context<Self>) -> SettingPage {
        let view = cx.entity();
        let id = self.settings.ai.provider.clone();
        let preset = ai::preset(&id);
        let custom = preset.is_none();
        let target = self.settings.ai.current();
        let muted = cx.theme().muted_foreground;

        let mut providers: Vec<(SharedString, SharedString)> =
            ai::PRESETS.iter().map(|p| (SharedString::from(p.id), SharedString::from(tr(p.name_zh, p.name)))).collect();
        providers.push((ai::CUSTOM.into(), tr("自定义（任意兼容服务）", "Custom (any compatible service)").into()));

        let v = view.clone();
        let v2 = view.clone();
        let provider = SettingItem::new(
            tr("服务商", "Provider"),
            SettingField::dropdown(providers, move |cx| v.read(cx).settings.ai.provider.clone().into(), move |val, cx| {
                v2.update(cx, |w, cx| w.ai_set_provider(val.to_string(), cx))
            }),
        );

        let v = view.clone();
        let v2 = view.clone();
        let format = SettingItem::new(
            tr("接口格式", "API format"),
            SettingField::dropdown(
                vec![("openai".into(), "OpenAI（/chat/completions）".into()), ("anthropic".into(), "Anthropic（/v1/messages）".into())],
                move |cx| v.read(cx).settings.ai.current().format.key().into(),
                move |val, cx| v2.update(cx, |w, cx| w.ai_edit(|o| o.format = ai::Format::from_key(&val), cx)),
            ),
        )
        .disabled(!custom)
        .description(tr(
            "两种格式几乎覆盖所有服务商：DeepSeek、Kimi、通义、智谱、OpenAI、Ollama 用 OpenAI 格式；Claude、MiniMax 用 Anthropic 格式。",
            "The two formats cover nearly every provider: DeepSeek, Kimi, Qwen, GLM, OpenAI and Ollama speak OpenAI's; Claude and MiniMax speak Anthropic's.",
        ));

        let default_of = |f: fn(&ai::Preset) -> &'static str| preset.map(f).unwrap_or("");
        let v = view.clone();
        let v2 = view.clone();
        let base_default = default_of(|p| p.base_url);
        let base = SettingItem::new(
            tr("地址", "Base URL"),
            SettingField::input(move |cx| v.read(cx).settings.ai.current().base_url.into(), move |val, cx| {
                v2.update(cx, |w, cx| {
                    let d = ai::preset(&w.settings.ai.provider).map_or("", |p| p.base_url);
                    let val = val.trim().to_string();
                    if w.settings.ai.current().base_url != val {
                        w.ai_edit(|o| o.base_url = if val == d { String::new() } else { val }, cx);
                    }
                })
            }),
        )
        .description(if custom {
            tr("例如 https://api.moonshot.cn/v1 或 http://localhost:11434/v1", "e.g. https://api.openai.com/v1 or http://localhost:11434/v1").to_string()
        } else {
            format!("{}{base_default}", tr("默认 ", "Default: "))
        });

        let v = view.clone();
        let v2 = view.clone();
        let model_default = default_of(|p| p.model);
        let model = SettingItem::new(
            tr("模型", "Model"),
            SettingField::input(move |cx| v.read(cx).settings.ai.current().model.into(), move |val, cx| {
                v2.update(cx, |w, cx| {
                    let d = ai::preset(&w.settings.ai.provider).map_or("", |p| p.model);
                    let val = val.trim().to_string();
                    if w.settings.ai.current().model != val {
                        w.ai_edit(|o| o.model = if val == d { String::new() } else { val }, cx);
                    }
                })
            }),
        )
        .description(if custom { String::new() } else { format!("{}{model_default}", tr("默认 ", "Default: ")) });

        // Model list.
        let models = self.ai.models.clone();
        let busy = self.ai.models_busy;
        let current_model = target.model.clone();
        let v = view.clone();
        let list = SettingItem::new(
            tr("可用模型", "Available models"),
            SettingField::render(move |_, _, cx| {
                let view = v.clone();
                let mut row = h_flex().gap_1p5().flex_wrap().justify_end().child(
                    Button::new("ai-models")
                        .small()
                        .label(if busy { tr("正在获取…", "Fetching…") } else { tr("获取模型列表", "Fetch Models") })
                        .disabled(busy)
                        .on_click(move |_, w, cx| view.update(cx, |this, cx| this.ai_fetch_models(w, cx))),
                );
                for m in &models {
                    let view = v.clone();
                    let name = m.clone();
                    let picked = *m == current_model;
                    row = row.child(
                        Button::new(SharedString::from(format!("ai-model-{m}")))
                            .xsmall()
                            .when(picked, |b| b.primary())
                            .when(!picked, |b| b.outline())
                            .label(m.clone())
                            .on_click(move |_, _, cx| {
                                let name = name.clone();
                                view.update(cx, |w, cx| w.ai_edit(|o| o.model = name, cx))
                            }),
                    );
                }
                let _ = cx;
                row
            }),
        );

        // Key.
        let source = self.ai.key_source(&id);
        let env = ai::key_env(&id);
        let status = match &source {
            Some(KeySource::Saved) => {
                if matches!(self.ai.store, KeyStore::System) {
                    tr("已保存在系统钥匙串里。", "Saved in the system keychain.").to_string()
                } else {
                    tr("已保存（只有你能读的文件）。", "Saved (in a file only you can read).").to_string()
                }
            }
            Some(KeySource::Env(var)) => format!("{}{var}", tr("正在使用环境变量 ", "Using the environment variable ")),
            None if env.is_empty() => tr("不需要 Key：请求只发到这台电脑上的服务。", "No key needed: requests stay on this computer.").to_string(),
            None => format!("{}{env}{}", tr("还没有 Key。也可以设置环境变量 ", "No key yet. You can also set "), tr("。", ".")),
        };
        let console = preset.map(|p| p.console);
        let input = self.ai.key_input.clone();
        let v = view.clone();
        let saved = source == Some(KeySource::Saved);
        let key = SettingItem::new(
            "API Key",
            SettingField::render(move |_, _, _| {
                let (save, del) = (v.clone(), v.clone());
                h_flex()
                    .gap_2()
                    .w(px(420.))
                    .child(Input::new(&input).small().flex_1())
                    .child(Button::new("ai-key-save").small().primary().label(tr("保存", "Save")).on_click(move |_, w, cx| save.update(cx, |this, cx| this.ai_save_key(w, cx))))
                    .when(saved, |d| d.child(Button::new("ai-key-delete").small().ghost().label(tr("删除", "Remove")).on_click(move |_, w, cx| del.update(cx, |this, cx| this.ai_delete_key(w, cx)))))
                    .when_some(console, |d, url| {
                        d.child(Button::new("ai-key-get").small().ghost().label(tr("获取 Key", "Get a Key")).on_click(move |_, _, cx| cx.open_url(url)))
                    })
            }),
        )
        .description(status);

        // Check.
        let v = view.clone();
        let checking = self.ai.checking;
        let check = self.ai.check.clone();
        let (ok, bad) = (cx.theme().success, cx.theme().danger);
        let test = SettingItem::new(
            tr("测试", "Test"),
            SettingField::render(move |_, _, _| {
                let view = v.clone();
                h_flex()
                    .gap_2()
                    .max_w(px(520.))
                    .when_some(check.clone(), |d, r| match r {
                        Ok(t) => d.child(div().text_xs().text_color(ok).child(t)),
                        Err(e) => d.child(div().text_xs().text_color(bad).child(e)),
                    })
                    .child(
                        Button::new("ai-check")
                            .small()
                            .label(if checking { tr("正在测试…", "Testing…") } else { tr("测试连接", "Test Connection") })
                            .disabled(checking)
                            .on_click(move |_, w, cx| view.update(cx, |this, cx| this.ai_check(w, cx))),
                    )
            }),
        )
        .description(tr("发一个很短的请求，看看地址、模型和 Key 对不对。", "Sends a tiny request to check the address, model and key."));

        let v = view.clone();
        let v2 = view.clone();
        let proxy = SettingItem::new(
            tr("代理", "Proxy"),
            SettingField::input(move |cx| v.read(cx).settings.ai.proxy.clone().into(), move |val, cx| {
                v2.update(cx, |w, cx| {
                    if w.settings.ai.proxy != val.trim() {
                        w.settings.ai.proxy = val.trim().to_string();
                        w.schedule_persist(cx);
                        cx.notify();
                    }
                })
            }),
        )
        .description(tr(
            "可选，例如 http://127.0.0.1:7890。留空时使用 https_proxy 环境变量。",
            "Optional, e.g. http://127.0.0.1:7890. Empty: the https_proxy environment variable.",
        ));

        let v = view.clone();
        let v2 = view.clone();
        let inline = SettingItem::new(
            tr("边写边补全（代码）", "Suggest while typing (code)"),
            SettingField::switch(move |cx| v.read(cx).settings.ai.inline_completion, move |on, cx| {
                v2.update(cx, |w, cx| {
                    w.settings.ai.inline_completion = on;
                    w.schedule_persist(cx);
                    cx.notify();
                })
            }),
        )
        .description(tr(
            "写代码时停顿一下，光标处出现灰色建议，按 Tab 采用；照着建议往下打字，建议会跟着走，不再发请求。每次新建议都会把光标前后的代码发给下面选的服务商（一次请求）。",
            "Pause while coding and a grey suggestion appears at the cursor; Tab takes it. Type along with it and it follows without a new request. Each new suggestion sends the code around the cursor to the provider below (one request).",
        ));

        let mut sources: Vec<(SharedString, SharedString)> = vec![("".into(), tr("与上面相同", "Same as above").into())];
        sources.extend(ai::PRESETS.iter().map(|p| (SharedString::from(p.id), SharedString::from(tr(p.name_zh, p.name)))));
        sources.push((ai::CUSTOM.into(), tr("自定义", "Custom").into()));
        let v = view.clone();
        let v2 = view.clone();
        let completion_provider = SettingItem::new(
            tr("补全用的服务商", "Suggestions from"),
            SettingField::dropdown(sources, move |cx| v.read(cx).settings.ai.completion_provider.clone().into(), move |val, cx| {
                v2.update(cx, |w, cx| {
                    w.settings.ai.completion_provider = val.to_string();
                    w.settings.ai.completion_model.clear();
                    w.schedule_persist(cx);
                    cx.notify();
                })
            }),
        )
        .description(tr(
            "补全要快：DeepSeek 和 Ollama（本机，免费）用专门的“填中间”接口，通常不到一秒；会先思考的对话模型常要两三秒。用别的服务商时，它的 Key 在上面选中它时保存。",
            "Suggestions need speed: DeepSeek and Ollama (local, free) use a dedicated fill-in-the-middle API, usually under a second; chat models that think first often take two or three. For another provider, save its key by choosing it above once.",
        ));

        let completion_default = self.settings.ai.completion_target().model;
        let v = view.clone();
        let v2 = view.clone();
        let completion_model = SettingItem::new(
            tr("补全用的模型", "Suggestion model"),
            SettingField::input(move |cx| v.read(cx).settings.ai.completion_model.clone().into(), move |val, cx| {
                v2.update(cx, |w, cx| {
                    if w.settings.ai.completion_model != val.trim() {
                        w.settings.ai.completion_model = val.trim().to_string();
                        w.schedule_persist(cx);
                        cx.notify();
                    }
                })
            }),
        )
        .description(if self.settings.ai.completion_model.trim().is_empty() {
            format!("{}{completion_default}", tr("留空：", "Empty: "))
        } else {
            tr("留空则用服务商的默认补全模型。", "Empty: the provider's default for suggestions.").to_string()
        });

        let _ = muted;
        let group = SettingGroup::new()
            .title(tr("AI 助手", "AI assistant"))
            .description(tr(
                "选中文字后按 ⌘K（或右键、AI 菜单）润色、改错、翻译、解释；在版本控制里一键写提交说明。只有你主动使用时，Mojipad 才会把选中的文字（没选就是全文）或要提交的改动发给这里选的服务商。",
                "Select text and press ⌘K (or right-click, or use the AI menu) to improve, fix, translate or explain it; write commit messages in Source Control. Mojipad sends the selection (or the whole text when nothing is selected) or the changes to commit to this provider only when you ask.",
            ))
            .item(provider)
            .item(format)
            .item(base)
            .item(model)
            .item(list)
            .item(key)
            .item(inline)
            .item(completion_provider)
            .item(completion_model)
            .item(test)
            .item(proxy);
        SettingPage::new("AI").group(group)
    }
}

#[cfg(debug_assertions)]
impl Workspace {
    /// Screenshots (`MOJIPAD_DEBUG_AI`): "bar", "diff", "answer" or "settings".
    pub(super) fn ai_debug(&mut self, what: &str, window: &mut Window, cx: &mut Context<Self>) {
        if what == "settings" {
            return self.open_ai_settings(window, cx);
        }
        self.ai.open = true;
        let Some(doc) = self.docs.get(self.active) else { return };
        let original = doc.editor.read(cx).text().to_string();
        let (job, text) = match what {
            "diff" => (
                Job::Polish,
                original.replacen("很", "非常", 1).replacen("quick", "fast", 1).replacen("teh", "the", 1),
            ),
            "answer" => (Job::Explain, "这段代码读取配置文件，然后按行解析：\n1. 跳过空行和注释；\n2. 用等号分成键和值。".to_string()),
            _ => return cx.notify(),
        };
        self.ai.run = Some(Run {
            doc: doc.id,
            job,
            range: 0..original.len(),
            original,
            instruction: String::new(),
            text,
            thinking: "先看看哪些句子可以更通顺……".into(),
            done: true,
            error: None,
            truncated: false,
            show_thinking: false,
            show_diff: true,
            cancel: Arc::new(AtomicBool::new(false)),
            _task: None,
        });
        cx.notify();
    }
}
