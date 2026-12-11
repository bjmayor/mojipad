//! Language-server features in the editor: completion as you type,
//! problems (underlines + the Problems list), quick fixes (⌘.), inlay
//! hints, rename (F2) and Format Document.

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use gpui_kit::component::input::{CodeActionProvider, CompletionProvider, EditorState, InlayHintProvider, InputState, Rope};
use gpui_kit::component::{
    ActiveTheme as _, WindowExt as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::Input,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use mojipad_core::ai;
use mojipad_core::lsp::{self, Client};
use serde_json::{Value, json};

use super::Workspace;
use super::lsp::{self as wlsp, LspDocRef};
use crate::i18n::tr;

// -------------------------------------------------------------------------
// Completion

struct Completion {
    lsp: LspDocRef,
    ws: WeakEntity<Workspace>,
    name: String,
    /// The last AI suggestion, followed as the user types along with it.
    shown: std::sync::Arc<std::sync::Mutex<Option<ai::Shown>>>,
}

/// The rope's bytes `a..b`, when that's a valid range.
fn rope_text(rope: &Rope, a: usize, b: usize) -> Option<String> {
    (a <= b && b <= rope.len() && rope.is_char_boundary(a) && rope.is_char_boundary(b)).then(|| rope.slice(a..b).to_string())
}

/// The nearest character boundary at or after `i`.
fn boundary_after(rope: &Rope, i: usize) -> usize {
    (i.min(rope.len())..=rope.len()).find(|&i| rope.is_char_boundary(i)).unwrap_or(rope.len())
}

/// Cancels a request when the editor drops it (typing on).
struct CancelOnDrop(std::sync::Arc<std::sync::atomic::AtomicBool>);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Words of the document starting with what's typed before `offset`.
fn word_completions(text: &str, offset: usize) -> Vec<lsp_types::CompletionItem> {
    let before = &text[..offset.min(text.len())];
    let start = before.rfind(|c: char| !is_word(c)).map_or(0, |i| i + before[i..].chars().next().map_or(1, char::len_utf8));
    let prefix = &before[start..];
    if prefix.chars().count() < 2 {
        return Vec::new();
    }
    let mut seen = std::collections::HashSet::new();
    let mut items = Vec::new();
    for w in text.split(|c: char| !is_word(c)) {
        if w.len() > prefix.len() && w.starts_with(prefix) && w.chars().count() >= 3 && seen.insert(w) {
            items.push(lsp_types::CompletionItem { label: w.to_string(), kind: Some(lsp_types::CompletionItemKind::TEXT), ..Default::default() });
            if items.len() >= 50 {
                break;
            }
        }
    }
    items
}

impl CompletionProvider for Completion {
    fn completions(&self, text: &Rope, offset: usize, trigger: lsp_types::CompletionContext, _: &mut Window, cx: &mut App) -> Task<anyhow::Result<lsp_types::CompletionResponse>> {
        let s = text.to_string();
        let Some((client, path)) = wlsp::client_for(&self.lsp, &s).filter(|(c, _)| c.supports("completionProvider")) else {
            return Task::ready(Ok(lsp_types::CompletionResponse::Array(word_completions(&s, offset))));
        };
        let mut params = Client::position_params(&path, &s, offset);
        params["context"] = serde_json::to_value(trigger).unwrap_or(Value::Null);
        cx.background_executor().spawn(async move {
            let v = client.request("textDocument/completion", params).unwrap_or(Value::Null);
            if v.is_null() {
                return Ok(lsp_types::CompletionResponse::Array(word_completions(&s, offset)));
            }
            Ok(serde_json::from_value(v).unwrap_or(lsp_types::CompletionResponse::Array(Vec::new())))
        })
    }

    /// AI: grey text at the cursor after a pause (Tab takes it). Typing
    /// along with a suggestion shows the rest at once, without a request.
    fn inline_completion(&self, rope: &Rope, offset: usize, _: lsp_types::InlineCompletionContext, _: &mut Window, cx: &mut App) -> Task<anyhow::Result<lsp_types::InlineCompletionResponse>> {
        let empty = || Ok(lsp_types::InlineCompletionResponse::Array(Vec::new()));
        let item = |text: String| {
            Ok(lsp_types::InlineCompletionResponse::Array(vec![lsp_types::InlineCompletionItem { insert_text: text, filter_text: None, range: None, command: None, insert_text_format: None }]))
        };
        let Some(ep) = self.ws.upgrade().and_then(|w| w.read(cx).ai_inline_endpoint()) else { return Task::ready(empty()) };
        let offset = offset.min(rope.len());
        let last = self.shown.lock().ok().and_then(|s| s.clone());
        if let Some(rest) = last.and_then(|s| s.follow(offset, &|a, b| rope_text(rope, a, b))) {
            return Task::ready(item(rest));
        }
        // Only the text near the cursor: this runs at every keystroke.
        let start = (0..=offset.saturating_sub(6000)).rev().find(|&i| rope.is_char_boundary(i)).unwrap_or(0);
        let prefix = rope.slice(start..offset).to_string();
        let suffix = rope.slice(offset..boundary_after(rope, offset + 4000)).to_string();
        // Nothing typed on this line yet after a blank: don't guess.
        if prefix.trim().is_empty() {
            return Task::ready(empty());
        }
        let keep = |n: usize| (offset.saturating_sub(n)..=offset).find(|&i| rope.is_char_boundary(i)).unwrap_or(offset);
        let before = rope.slice(keep(ai::SHOWN_CONTEXT)..offset).to_string();
        let after = rope.slice(offset..boundary_after(rope, offset + ai::SHOWN_CONTEXT)).to_string();
        let name = self.name.clone();
        let shown = self.shown.clone();
        // The real pause: the editor asks at every keystroke (so a followed
        // suggestion is instant) and drops this task when typing goes on.
        let pause = Duration::from_millis(if ai::fills_in_the_middle(&ep) { 250 } else { 500 });
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let guard = CancelOnDrop(cancel.clone());
        let executor = cx.background_executor().clone();
        cx.background_executor().spawn(async move {
            let _guard = guard;
            executor.timer(pause).await;
            let text = ai::complete(&ep, &prefix, &suffix, &name, &cancel).unwrap_or_default();
            if text.trim().is_empty() {
                return empty();
            }
            if let Ok(mut s) = shown.lock() {
                *s = Some(ai::Shown { offset, before, after, text: text.clone() });
            }
            item(text)
        })
    }

    fn inline_completion_debounce(&self) -> Duration {
        // The pause is in `inline_completion`, after the type-along check.
        Duration::ZERO
    }

    fn is_completion_trigger(&self, _: usize, new_text: &str, _: &mut App) -> bool {
        let triggers = self.lsp.lock().ok().and_then(|d| d.client.clone()).map(|c| c.completion_triggers()).unwrap_or_default();
        triggers.iter().any(|t| new_text.ends_with(t.as_str())) || (new_text.chars().count() == 1 && new_text.chars().all(is_word))
    }
}

// -------------------------------------------------------------------------
// Quick fixes

struct Actions {
    lsp: LspDocRef,
    ws: WeakEntity<Workspace>,
}

fn utf16_range(text: &str, r: std::ops::Range<usize>) -> Value {
    let (a, b) = (lsp::utf16_position(text, r.start), lsp::utf16_position(text, r.end));
    json!({ "start": { "line": a.0, "character": a.1 }, "end": { "line": b.0, "character": b.1 } })
}

impl CodeActionProvider for Actions {
    fn id(&self) -> SharedString {
        "lsp".into()
    }

    fn code_actions(&self, state: Entity<EditorState>, range: std::ops::Range<usize>, _: &mut Window, cx: &mut App) -> Task<anyhow::Result<Vec<lsp_types::CodeAction>>> {
        let s = state.read(cx).text().to_string();
        let Some((client, path)) = wlsp::client_for(&self.lsp, &s).filter(|(c, _)| c.supports("codeActionProvider")) else {
            return Task::ready(Ok(Vec::new()));
        };
        let rng = utf16_range(&s, range.clone());
        let (l0, l1) = (rng["start"]["line"].as_u64().unwrap_or(0), rng["end"]["line"].as_u64().unwrap_or(0));
        // The problems on those lines, so the server can offer their fixes.
        let diags: Vec<Value> = client
            .diagnostics
            .by_file
            .lock()
            .ok()
            .and_then(|m| m.get(&path).cloned())
            .unwrap_or_default()
            .into_iter()
            .filter(|d| {
                let (a, b) = (d.pointer("/range/start/line").and_then(Value::as_u64).unwrap_or(0), d.pointer("/range/end/line").and_then(Value::as_u64).unwrap_or(0));
                a <= l1 && b >= l0
            })
            .collect();
        let params = json!({ "textDocument": { "uri": lsp::file_uri(&path) }, "range": rng, "context": { "diagnostics": diags } });
        cx.background_executor().spawn(async move {
            let v = client.request("textDocument/codeAction", params).unwrap_or(Value::Null);
            let list = v.as_array().cloned().unwrap_or_default();
            Ok(list
                .into_iter()
                .filter_map(|a| {
                    // A bare Command, or a CodeAction.
                    if a.get("command").and_then(Value::as_str).is_some() {
                        let cmd: lsp_types::Command = serde_json::from_value(a).ok()?;
                        Some(lsp_types::CodeAction { title: cmd.title.clone(), command: Some(cmd), ..Default::default() })
                    } else {
                        serde_json::from_value(a).ok()
                    }
                })
                .collect())
        })
    }

    fn perform_code_action(&self, _: Entity<EditorState>, action: lsp_types::CodeAction, _: bool, window: &mut Window, cx: &mut App) -> Task<anyhow::Result<()>> {
        let client = self.lsp.lock().ok().and_then(|d| d.client.clone());
        let ws = self.ws.clone();
        let window_handle = window.window_handle();
        cx.spawn(async move |cx| {
            let mut action = action;
            // Servers like rust-analyzer fill in the edit on request.
            if action.edit.is_none() && action.command.is_none()
                && let Some(c) = client.clone()
            {
                let v = serde_json::to_value(&action)?;
                let resolved = cx.background_executor().spawn(async move { c.request("codeAction/resolve", v) }).await;
                if let Ok(r) = resolved
                    && let Ok(a) = serde_json::from_value::<lsp_types::CodeAction>(r)
                {
                    action = a;
                }
            }
            if let Some(edit) = action.edit.as_ref().and_then(|e| serde_json::to_value(e).ok()) {
                let _ = window_handle.update(cx, |_, window, cx| {
                    let _ = ws.update(cx, |w, cx| w.apply_workspace_edit(&edit, window, cx));
                });
            }
            if let (Some(cmd), Some(c)) = (action.command, client) {
                let params = json!({ "command": cmd.command, "arguments": cmd.arguments.unwrap_or_default() });
                // Its edits come back as workspace/applyEdit.
                let _ = cx.background_executor().spawn(async move { c.request("workspace/executeCommand", params) }).await;
            }
            Ok(())
        })
    }
}

// -------------------------------------------------------------------------
// Inlay hints

struct Inlays {
    lsp: LspDocRef,
}

impl InlayHintProvider for Inlays {
    fn inlay_hints(&self, text: &Rope, range: std::ops::Range<usize>, _: &mut Window, cx: &mut App) -> Task<anyhow::Result<Vec<lsp_types::InlayHint>>> {
        let s = text.to_string();
        // Asked after a pause: never send this (possibly older) text.
        let Some((client, path)) = wlsp::client_if_current(&self.lsp, &s).filter(|(c, _)| c.supports("inlayHintProvider")) else {
            return Task::ready(Ok(Vec::new()));
        };
        let params = json!({ "textDocument": { "uri": lsp::file_uri(&path) }, "range": utf16_range(&s, range) });
        cx.background_executor().spawn(async move {
            let v = client.request("textDocument/inlayHint", params).unwrap_or(Value::Null);
            Ok(serde_json::from_value(v).unwrap_or_default())
        })
    }
}

// -------------------------------------------------------------------------
// The workspace side

/// One reported problem.
#[derive(Clone, Debug, PartialEq)]
pub struct Problem {
    pub path: PathBuf,
    /// 0-based.
    pub line: usize,
    pub col: usize,
    pub error: bool,
    pub message: String,
    pub source: String,
}

impl Workspace {
    /// Completion, quick fixes and inlay hints for a code editor.
    pub(super) fn install_intel(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(doc) = self.docs.get(ix) else { return };
        if doc.path.as_deref().and_then(mojipad_core::code::Lang::for_path).is_none() {
            return;
        }
        let lsp = doc.lsp.clone();
        let shown = doc.ai_shown.clone();
        let ws = cx.weak_entity();
        let name = doc.path.as_ref().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        doc.editor.update(cx, |e, _| {
            let l = e.lsp_mut();
            l.completion_provider = Some(Rc::new(Completion { lsp: lsp.clone(), ws: ws.clone(), name, shown }));
            l.code_action_providers = vec![Rc::new(Actions { lsp: lsp.clone(), ws })];
            l.inlay_hint_provider = Some(Rc::new(Inlays { lsp }));
        });
        self.start_intel_poll(window, cx);
    }

    fn start_intel_poll(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.intel_poll.is_some() {
            return;
        }
        self.intel_poll = Some(cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(250)).await;
                let Ok(()) = this.update_in(cx, |this, window, cx| this.intel_tick(window, cx)) else { break };
            }
        }));
    }

    /// Bring new problems into the editors, apply edits servers pushed.
    fn intel_tick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut changed = false;
        let mut pushed: Vec<Value> = Vec::new();
        for d in &mut self.docs {
            let Some(client) = d.lsp.lock().ok().and_then(|l| l.client.clone()) else { continue };
            let v = client.diagnostics.version.load(Ordering::Acquire);
            if v == d.diag_version {
                continue;
            }
            // The server just became ready for this file: fetch inlay hints
            // and the like (they're otherwise only asked for after edits).
            let first = d.diag_version == 0;
            d.diag_version = v;
            changed = true;
            if let Ok(mut q) = client.diagnostics.edits.lock() {
                pushed.append(&mut q);
            }
            let Some(path) = d.path.clone() else { continue };
            let list = client.diagnostics.by_file.lock().ok().and_then(|m| m.get(&path).cloned()).unwrap_or_default();
            d.editor.update(cx, |e, cx| {
                let text = e.text().clone();
                if let Some(set) = e.diagnostics_mut() {
                    set.reset(&text);
                    for v in list {
                        if let Ok(diag) = serde_json::from_value::<lsp_types::Diagnostic>(v) {
                            set.push(diag);
                        }
                    }
                }
                if first {
                    e.refresh(cx);
                }
                cx.notify();
            });
        }
        for e in &pushed {
            self.apply_workspace_edit(e, window, cx);
        }
        if changed {
            cx.notify();
        }
    }

    /// Every problem the running servers report for this window's files,
    /// errors first.
    pub fn problems(&self) -> Vec<Problem> {
        let mut clients: Vec<std::sync::Arc<Client>> = Vec::new();
        for d in &self.docs {
            if let Some(c) = d.lsp.lock().ok().and_then(|l| l.client.clone())
                && !clients.iter().any(|x| std::sync::Arc::ptr_eq(x, &c))
            {
                clients.push(c);
            }
        }
        let root = self.sidebar.root.clone();
        let mut out = Vec::new();
        for c in clients {
            let Ok(m) = c.diagnostics.by_file.lock() else { continue };
            for (path, list) in m.iter() {
                let mine = root.as_ref().is_none_or(|r| path.starts_with(r)) || self.docs.iter().any(|d| d.path.as_ref() == Some(path));
                if !mine {
                    continue;
                }
                for d in list {
                    let sev = d.get("severity").and_then(Value::as_u64).unwrap_or(1);
                    if sev > 2 {
                        continue; // hints and information
                    }
                    out.push(Problem {
                        path: path.clone(),
                        line: d.pointer("/range/start/line").and_then(Value::as_u64).unwrap_or(0) as usize,
                        col: d.pointer("/range/start/character").and_then(Value::as_u64).unwrap_or(0) as usize,
                        error: sev == 1,
                        message: d.get("message").and_then(Value::as_str).unwrap_or("").lines().next().unwrap_or("").to_string(),
                        source: d.get("source").and_then(Value::as_str).unwrap_or("").to_string(),
                    });
                }
            }
        }
        out.sort_by(|a, b| b.error.cmp(&a.error).then(a.path.cmp(&b.path)).then(a.line.cmp(&b.line)));
        out
    }

    /// Apply a `WorkspaceEdit`: open files change in their editor (undoable),
    /// others on disk. Returns how many files changed.
    pub(super) fn apply_workspace_edit(&mut self, edit: &Value, window: &mut Window, cx: &mut Context<Self>) -> usize {
        let mut n = 0;
        for (path, edits) in lsp::workspace_edits(edit) {
            let path = mojipad_core::file::canonical(&path);
            if let Some(d) = self.docs.iter().find(|d| d.path.as_ref() == Some(&path) && d.compare.is_none()) {
                let editor = d.editor.clone();
                let text = editor.read(cx).text().to_string();
                let new = lsp::apply_text_edits(&text, &edits);
                if new != text {
                    replace_keeping_view(&editor, new, window, cx);
                    n += 1;
                }
            } else if let Ok(text) = std::fs::read_to_string(&path) {
                let new = lsp::apply_text_edits(&text, &edits);
                if new != text && mojipad_core::file::write(&path, new.as_bytes()).is_ok() {
                    n += 1;
                }
            }
        }
        n
    }

    /// Format Document through the language server, if it can.
    pub(super) fn lsp_format(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(d) = self.docs.get(self.active) else { return false };
        let text = d.editor.read(cx).text().to_string();
        let Some((client, path)) = wlsp::client_for(&d.lsp, &text).filter(|(c, _)| c.supports("documentFormattingProvider")) else { return false };
        let editor = d.editor.clone();
        let params = json!({ "textDocument": { "uri": lsp::file_uri(&path) }, "options": { "tabSize": 4, "insertSpaces": true } });
        let task = cx.background_executor().spawn(async move { client.request("textDocument/formatting", params) });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok(v) => {
                    let edits = v.as_array().cloned().unwrap_or_default();
                    let now = editor.read(cx).text().to_string();
                    this.lsp_trace = format!("format: {} edit(s), text unchanged since asking: {}", edits.len(), now == text);
                    // Typed meanwhile: the edits no longer fit.
                    if now == text && !edits.is_empty() {
                        replace_keeping_view(&editor, lsp::apply_text_edits(&text, &edits), window, cx);
                    }
                }
                Err(e) => this.notify_error(format!("{}{e}", tr("格式化失败：", "Formatting failed: ")), window, cx),
            });
        })
        .detach();
        true
    }

    /// F2: rename the symbol at the caret everywhere.
    pub(super) fn rename_symbol(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(d) = self.docs.get(self.active) else { return };
        let text = d.editor.read(cx).text().to_string();
        let offset = d.editor.read(cx).cursor();
        let supported = wlsp::client_for(&d.lsp, &text).is_some_and(|(c, _)| c.supports("renameProvider"));
        if !supported {
            return self.notify_error(tr("这个文件的语言服务器不支持重命名。", "The language server for this file can't rename."), window, cx);
        }
        let before = &text[..offset.min(text.len())];
        let s = before.rfind(|c: char| !is_word(c)).map_or(0, |i| i + before[i..].chars().next().map_or(1, char::len_utf8));
        let e = text[offset.min(text.len())..].find(|c: char| !is_word(c)).map_or(text.len(), |i| offset + i);
        let word = text[s..e].to_string();
        if word.is_empty() {
            return;
        }
        let input = cx.new(|cx| {
            let mut st = InputState::new(window, cx);
            st.set_value(word.clone(), window, cx);
            st
        });
        let view = cx.entity();
        let input2 = input.clone();
        window.open_dialog(cx, move |dialog, _, _| {
            let (v1, i1) = (view.clone(), input2.clone());
            dialog
                .title(tr("重命名符号", "Rename Symbol"))
                .child(v_flex().gap_2().child(div().text_sm().child(format!("{}「{word}」{}", tr("把", "Rename \""), tr("改名为：", "\" to:")))).child(Input::new(&input2)))
                .footer(
                    h_flex()
                        .w_full()
                        .gap_2()
                        .justify_end()
                        .child(Button::new("rename-cancel").label(tr("取消", "Cancel")).on_click(|_, window, cx| window.close_dialog(cx)))
                        .child(Button::new("rename-ok").primary().label(tr("重命名", "Rename")).on_click(move |_, window, cx| {
                            let name = i1.read(cx).value().to_string();
                            window.close_dialog(cx);
                            v1.update(cx, |this, cx| this.rename_to(offset, &name, window, cx));
                        })),
                )
        });
        input.update(cx, |i, cx| i.focus(window, cx));
    }

    /// Ask the server to rename the symbol at `offset` to `name`.
    pub fn rename_to(&mut self, offset: usize, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let name = name.trim();
        if name.is_empty() {
            return;
        }
        let Some(d) = self.docs.get(self.active) else { return };
        let text = d.editor.read(cx).text().to_string();
        let Some((client, path)) = wlsp::client_for(&d.lsp, &text) else { return };
        let mut params = Client::position_params(&path, &text, offset);
        params["newName"] = json!(name);
        let task = cx.background_executor().spawn(async move { client.request("textDocument/rename", params) });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok(v) if !v.is_null() => {
                    let n = this.apply_workspace_edit(&v, window, cx);
                    this.lsp_trace = format!("rename: {n} file(s) changed from {}", v.to_string().chars().take(120).collect::<String>());
                }
                Ok(_) => {
                    this.lsp_trace = "rename: null".into();
                    this.notify_error(tr("这里没有可以重命名的符号。", "Nothing to rename here."), window, cx)
                }
                Err(e) => {
                    this.lsp_trace = format!("rename: error {e}");
                    this.notify_error(format!("{}{e}", tr("重命名失败：", "Rename failed: ")), window, cx)
                }
            });
        })
        .detach();
    }

    /// The problem counts in the status bar (click: the Problems list).
    pub(super) fn render_problem_counts(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = self.problems();
        if p.is_empty() {
            return None;
        }
        let errors = p.iter().filter(|p| p.error).count();
        let warnings = p.len() - errors;
        Some(
            h_flex()
                .id("problem-counts")
                .gap_2()
                .px_1()
                .rounded(px(4.))
                .text_xs()
                .hover(|s| s.bg(cx.theme().list_hover))
                .when(errors > 0, |d| d.child(div().text_color(cx.theme().danger).child(format!("⊗ {errors}"))))
                .when(warnings > 0, |d| d.child(div().text_color(cx.theme().warning).child(format!("⚠ {warnings}"))))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.sidebar.view = super::sidebar::SideView::Problems;
                    this.sidebar.hidden = false;
                    cx.notify();
                }))
                .into_any_element(),
        )
    }

    /// The Problems list in the sidebar.
    pub(super) fn render_problems(&self, cx: &mut Context<Self>) -> AnyElement {
        let (muted, hover) = (cx.theme().muted_foreground, cx.theme().list_hover);
        let problems = self.problems();
        if problems.is_empty() {
            return div().p_3().text_sm().text_color(muted).child(tr("没有问题。语言服务器报告的错误和警告会列在这里。", "No problems. Errors and warnings from language servers are listed here.")).into_any_element();
        }
        let root = self.sidebar.root.clone();
        let mut list = v_flex().w_full();
        let mut last: Option<PathBuf> = None;
        for (i, p) in problems.into_iter().enumerate() {
            if last.as_ref() != Some(&p.path) {
                let name = p.path.strip_prefix(root.as_deref().unwrap_or(Path::new(""))).unwrap_or(&p.path).display().to_string();
                list = list.child(div().px_2().pt_2().pb_0p5().text_xs().font_weight(FontWeight::SEMIBOLD).child(name));
                last = Some(p.path.clone());
            }
            let color = if p.error { cx.theme().danger } else { cx.theme().warning };
            let (path, line, col) = (p.path.clone(), p.line, p.col);
            list = list.child(
                h_flex()
                    .id(("problem", i))
                    .w_full()
                    .px_2()
                    .py_0p5()
                    .gap_1p5()
                    .items_start()
                    .text_sm()
                    .hover(|s| s.bg(hover))
                    .child(div().flex_shrink_0().text_color(color).child(if p.error { "⊗" } else { "⚠" }))
                    .child(div().flex_1().min_w_0().child(p.message))
                    .child(div().flex_shrink_0().text_xs().text_color(muted).child(format!("{}:{}", line + 1, col + 1)))
                    .on_click(cx.listener(move |this, _, w, cx| this.show_location(&path, line, col, 0, w, cx))),
            );
        }
        div().id("problems").size_full().overflow_y_scroll().child(list).into_any_element()
    }
}

impl Workspace {
    /// Put the focus in the active editor; whether it has it (tests).
    pub fn focus_active_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(d) = self.docs.get(self.active) else { return false };
        let f = d.editor.focus_handle(cx);
        window.focus(&f, cx);
        f.is_focused(window)
    }

    /// The active editor's focus and menu state, for test failure messages.
    pub fn editor_debug(&self, window: &Window, cx: &App) -> String {
        let Some(d) = self.docs.get(self.active) else { return "no document".into() };
        let e = d.editor.read(cx);
        format!(
            "focused={} completion(open={}, items={}) code_actions(open={}, items={}) cursor={} last={:?}",
            e.focus_handle(cx).is_focused(window),
            e.completion_menu_state().open,
            e.completion_menu_state().items.len(),
            e.code_action_menu_state().open,
            e.code_action_menu_state().items.len(),
            e.cursor(),
            self.lsp_trace
        )
    }

    /// Whether the active editor shows its completion / quick-fix menu (tests).
    pub fn menus_open(&self, cx: &App) -> (bool, bool) {
        self.docs.get(self.active).map_or((false, false), |d| {
            let e = d.editor.read(cx);
            (e.completion_menu_state().open && !e.completion_menu_state().items.is_empty(), e.code_action_menu_state().open && !e.code_action_menu_state().items.is_empty())
        })
    }
}

/// Replace an editor's text (undoably) without moving the view or the caret.
fn replace_keeping_view(editor: &Entity<EditorState>, text: String, window: &mut Window, cx: &mut App) {
    editor.update(cx, |e, cx| {
        let cursor = e.cursor_position();
        let scroll = e.scroll_offset();
        e.replace_all(text, window, cx);
        e.set_cursor_position(cursor, window, cx);
        e.set_scroll_offset(scroll, cx);
    });
}

#[cfg(test)]
mod tests {
    #[test]
    fn words() {
        let items = super::word_completions("let counter = 1;\ncou", 20);
        assert_eq!(items.iter().map(|i| i.label.as_str()).collect::<Vec<_>>(), vec!["counter"]);
        assert!(super::word_completions("a b", 3).is_empty(), "one letter is too little");
    }
}
