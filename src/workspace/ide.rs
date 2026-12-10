//! Claude Code's tools, answered by a window: open files, show proposed
//! changes for the user to accept or reject, report the selection …

use std::ops::Range;
use std::path::{Path, PathBuf};

use gpui_kit::component::{
    ActiveTheme as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::RopeExt as _,
};
use gpui_kit::*;
use mojipad_core::ide::Call;
use serde_json::{Value, json};

use super::{Workspace, language_for};
use crate::i18n::tr;

/// Who waits for the user's answer to a proposed change.
pub(super) enum Asker {
    /// Claude Code (`openDiff`).
    Ide(Call),
    /// The chat panel's tool call.
    Chat(futures::channel::oneshot::Sender<bool>),
}

impl Asker {
    pub fn answer(self, accepted: bool) {
        match self {
            Asker::Ide(call) => call.reply_text(if accepted { "FILE_SAVED" } else { "DIFF_REJECTED" }),
            Asker::Chat(tx) => {
                let _ = tx.send(accepted);
            }
        }
    }
}

/// A change an AI proposed, waiting for the user.
pub(super) struct IdeDiff {
    pub tab_name: String,
    pub path: PathBuf,
    pub contents: String,
    /// "Claude Code", "AI" …
    pub who: String,
    /// Answered once: accepted or rejected.
    pub call: Option<Asker>,
}

fn file_uri(p: &Path) -> String {
    format!("file://{}", p.to_string_lossy())
}

impl Workspace {
    fn abs(&self, p: &str) -> PathBuf {
        let p = PathBuf::from(p);
        if p.is_absolute() { p } else { self.sidebar.root.clone().map(|r| r.join(&p)).unwrap_or(p) }
    }

    pub(crate) fn has_ide_diff(&self, tab_name: &str) -> bool {
        self.docs.iter().any(|d| d.ide_diff.as_ref().is_some_and(|i| tab_name.is_empty() || i.tab_name == tab_name))
    }

    /// Close Claude's diff tabs (one by name, or all), rejecting any still
    /// waiting. Returns how many closed.
    pub(crate) fn close_ide_diffs(&mut self, name: Option<&str>, window: &mut Window, cx: &mut Context<Self>) -> usize {
        let ids: Vec<u64> = self.docs.iter().filter(|d| d.ide_diff.as_ref().is_some_and(|i| name.is_none_or(|n| i.tab_name == n))).map(|d| d.id).collect();
        for id in &ids {
            self.ide_answer(*id, false, window, cx);
        }
        ids.len()
    }

    /// Accept (write the file) or reject a proposed change, and close its tab.
    pub(super) fn ide_answer(&mut self, id: u64, accept: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ix) = self.doc_ix(id) else { return };
        let Some(mut diff) = self.docs[ix].ide_diff.take() else { return };
        let mut accepted = accept;
        if accept {
            if let Some(dir) = diff.path.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            if let Err(e) = mojipad_core::file::write(&diff.path, diff.contents.as_bytes()) {
                self.notify_error(format!("{}{e}", tr("写入失败：", "Couldn't write: ")), window, cx);
                accepted = false;
            }
        }
        if let Some(asker) = diff.call.take() {
            asker.answer(accepted);
        }
        self.remove_tab(id, window, cx);
        self.check_open_docs(window, cx);
        cx.notify();
    }

    /// Show a proposed change side by side with Accept / Reject; `asker`
    /// hears the answer. A new proposal under the same name replaces the old.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn propose_change(&mut self, tab_name: String, path: PathBuf, old: String, contents: String, who: &str, asker: Asker, window: &mut Window, cx: &mut Context<Self>) {
        self.close_ide_diffs(Some(&tab_name), window, cx);
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let lang = language_for(Some(&path), old.len().max(contents.len()));
        let new_text = mojipad_core::diff::normalize_newlines(&contents);
        self.open_compare(format!("{name}（{}）", tr("当前", "current")), old, format!("{name}（{who}）"), new_text, lang, window, cx);
        if let Some(d) = self.docs.get_mut(self.active) {
            d.custom_title = Some(format!("✻ {name}"));
            d.ide_diff = Some(IdeDiff { tab_name, path, contents, who: who.to_string(), call: Some(asker) });
        }
        cx.notify();
    }

    /// The accept / reject bar over a proposed change.
    pub(super) fn render_ide_bar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let d = self.docs.get(self.active)?;
        let diff = d.ide_diff.as_ref()?;
        let id = d.id;
        let name = diff.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let who = &diff.who;
        let msg = if crate::i18n::is_zh() { format!("{who} 想这样修改 {name}") } else { format!("{who} proposes these changes to {name}") };
        Some(
            h_flex()
                .px_3()
                .py_1p5()
                .gap_2()
                .items_center()
                .text_sm()
                .bg(cx.theme().accent.opacity(0.5))
                .border_b_1()
                .border_color(cx.theme().border)
                .child(div().flex_1().child(msg))
                .child(Button::new("ide-reject").small().label(tr("拒绝", "Reject")).on_click(cx.listener(move |this, _, w, cx| this.ide_answer(id, false, w, cx))))
                .child(Button::new("ide-accept").small().primary().label(tr("接受", "Accept")).on_click(cx.listener(move |this, _, w, cx| this.ide_answer(id, true, w, cx))))
                .into_any_element(),
        )
    }

    fn selection_info(&self, cx: &App) -> Option<Value> {
        let d = self.docs.get(self.active).filter(|d| d.panel.is_none() && d.compare.is_none())?;
        let path = d.path.as_ref()?;
        let ed = d.editor.read(cx);
        let r = ed.selected_range();
        let text = ed.text();
        let (s, e) = (text.offset_to_position(r.start), text.offset_to_position(r.end));
        // Huge selections: Claude only needs to know where they are.
        let selected = if r.len() <= 256 * 1024 { text.slice(r.clone()).to_string() } else { String::new() };
        Some(json!({
            "text": selected,
            "filePath": path.to_string_lossy(),
            "fileUrl": file_uri(path),
            "selection": {
                "start": { "line": s.line, "character": s.character },
                "end": { "line": e.line, "character": e.character },
                "isEmpty": r.is_empty()
            }
        }))
    }

    /// Tell Claude when the selection moves (called while rendering).
    pub(super) fn sync_ide_selection(&mut self, cx: &mut Context<Self>) {
        if !crate::ide::active(cx) {
            return;
        }
        let key = self.docs.get(self.active).and_then(|d| Some((d.path.clone()?, d.editor.read(cx).selected_range())));
        if key == self.ide_selection {
            return;
        }
        self.ide_selection = key;
        if let Some(info) = self.selection_info(cx) {
            cx.defer(move |cx| crate::ide::selection_changed(info, cx));
        }
    }

    fn select_text(&mut self, start: &str, end: Option<&str>, to_eol: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(d) = self.docs.get(self.active) else { return };
        let editor = d.editor.clone();
        let text = editor.read(cx).text().to_string();
        let Some(s) = text.find(start) else { return };
        let mut e = match end.filter(|e| !e.is_empty()) {
            Some(end) => text[s..].find(end).map_or(s + start.len(), |i| s + i + end.len()),
            None => s + start.len(),
        };
        if to_eol {
            e = text[e..].find('\n').map_or(text.len(), |i| e + i);
        }
        let range: Range<usize> = s..e;
        editor.update(cx, |ed, cx| {
            let pos = ed.text().offset_to_position(range.start);
            ed.set_cursor_position(pos, window, cx);
            ed.set_selected_range(range, cx);
            ed.focus(window, cx);
        });
    }

    /// Answer one of Claude's tool calls.
    pub fn ide_call(&mut self, call: Call, window: &mut Window, cx: &mut Context<Self>) {
        let a = call.args.clone();
        let s = |k: &str| a.get(k).and_then(Value::as_str).map(str::to_string);
        let tool = call.tool.clone();
        match tool.as_str() {
            "openFile" => {
                let Some(p) = s("filePath").map(|p| self.abs(&p)) else { return call.reply_error("filePath is required") };
                if !p.exists() {
                    return call.reply_error(format!("File not found: {}", p.display()));
                }
                self.open_path(p.clone(), window, cx);
                if let Some(start) = s("startText").filter(|t| !t.is_empty()) {
                    let to_eol = a.get("selectToEndOfLine").and_then(Value::as_bool).unwrap_or(false);
                    self.select_text(&start, s("endText").as_deref(), to_eol, window, cx);
                }
                call.reply_text(format!("Opened file: {}", p.display()));
            }
            "openDiff" => {
                let (Some(path), Some(contents)) = (s("new_file_path").or(s("old_file_path")), s("new_file_contents")) else {
                    return call.reply_error("new_file_path and new_file_contents are required");
                };
                let path = self.abs(&path);
                let old_path = s("old_file_path").map(|p| self.abs(&p)).unwrap_or(path.clone());
                let tab_name = s("tab_name").unwrap_or_default();
                let old = std::fs::read(&old_path).map(|b| super::scm::as_text(Some(b))).unwrap_or_default();
                self.propose_change(tab_name, path, old, contents, "Claude Code", Asker::Ide(call), window, cx);
                if !crate::windows::background() {
                    window.activate_window();
                }
            }
            "getCurrentSelection" | "getLatestSelection" => match self.selection_info(cx) {
                Some(mut v) => {
                    v["success"] = json!(true);
                    call.reply_json(v)
                }
                None => call.reply_json(json!({ "success": false, "message": "No active editor found" })),
            },
            "getOpenEditors" => {
                let tabs: Vec<Value> = self
                    .docs
                    .iter()
                    .enumerate()
                    .filter_map(|(i, d)| {
                        let p = d.path.as_ref()?;
                        Some(json!({
                            "uri": file_uri(p),
                            "isActive": i == self.active,
                            "label": d.title(),
                            "languageId": language_for(Some(p), 0).unwrap_or_default(),
                            "isDirty": d.dirty,
                        }))
                    })
                    .collect();
                call.reply_json(json!({ "tabs": tabs }))
            }
            "getWorkspaceFolders" => {
                let me = cx.entity_id();
                let mut roots: Vec<PathBuf> = self.sidebar.root.clone().into_iter().collect();
                for w in crate::windows::workspaces(cx) {
                    if w.entity_id() != me
                        && let Some(f) = w.read(cx).folder()
                        && !roots.contains(&f)
                    {
                        roots.push(f);
                    }
                }
                let folders: Vec<Value> = roots
                    .iter()
                    .map(|r| json!({ "name": r.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(), "uri": file_uri(r), "path": r.to_string_lossy() }))
                    .collect();
                call.reply_json(json!({ "success": true, "folders": folders, "rootPath": roots.first().map(|r| r.to_string_lossy().into_owned()) }))
            }
            // Mojipad keeps no diagnostics list yet.
            "getDiagnostics" => call.reply_text("[]"),
            "checkDocumentDirty" | "saveDocument" => {
                let Some(p) = s("filePath").map(|p| self.abs(&p)) else { return call.reply_error("filePath is required") };
                let Some(d) = self.docs.iter().find(|d| d.path.as_ref() == Some(&p)) else {
                    return call.reply_json(json!({ "success": false, "message": format!("Document not open: {}", p.display()) }));
                };
                let (id, dirty) = (d.id, d.dirty);
                if tool == "saveDocument" {
                    if dirty {
                        self.save(id, false, false, window, cx);
                    }
                    let saved = self.docs.iter().find(|d| d.id == id).is_some_and(|d| !d.dirty);
                    call.reply_json(json!({ "success": saved, "filePath": p.to_string_lossy(), "saved": saved, "message": if saved { "Document saved successfully" } else { "Document could not be saved" } }))
                } else {
                    call.reply_json(json!({ "success": true, "filePath": p.to_string_lossy(), "isDirty": dirty, "isUntitled": false }))
                }
            }
            "close_tab" => {
                let name = s("tab_name").unwrap_or_default();
                self.close_ide_diffs(Some(&name), window, cx);
                call.reply_text("TAB_CLOSED")
            }
            "closeAllDiffTabs" => {
                let n = self.close_ide_diffs(None, window, cx);
                call.reply_text(format!("CLOSED_{n}_DIFF_TABS"))
            }
            other => call.reply_error(format!("Mojipad doesn't support {other}")),
        }
    }
}
