//! Changing files too big for the editor: the selected lines open in a tab
//! of their own and ⌘S puts them back; Replace All runs through the whole
//! file. Either way the file is written anew beside itself and swapped in,
//! and nothing is written if it changed on disk meanwhile.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use gpui_kit::component::{
    WindowExt as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    notification::Notification,
};
use gpui_kit::*;
use mojipad_core::bigfile::{self, BigFile, Query, Stamp};

use super::folder::Panel;
use super::{DocInit, Workspace};
use crate::i18n::tr;

/// Lines opened for editing at most (bytes).
const SECTION_MAX: u64 = 32 << 20;

/// A tab holding some lines of a big file.
pub(super) struct Section {
    pub path: PathBuf,
    /// Where the lines are in the file now.
    a: u64,
    b: u64,
    /// The file as last read or written.
    stamp: Stamp,
    encoding: &'static mojipad_core::encoding_rs::Encoding,
    crlf: bool,
    pub saving: bool,
}

fn encode(enc: &'static mojipad_core::encoding_rs::Encoding, text: &str) -> Vec<u8> {
    if enc == mojipad_core::encoding_rs::UTF_8 { text.as_bytes().to_vec() } else { enc.encode(text).0.into_owned() }
}

impl Workspace {
    fn big_view(&self, id: u64) -> Option<&super::bigview::BigView> {
        let ix = self.doc_ix(id)?;
        match self.docs[ix].panel.as_ref()? {
            Panel::Big(v) => Some(v),
            _ => None,
        }
    }

    /// Open the selected lines of large-file view `id` for editing.
    pub(super) fn big_edit_lines(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(v) = self.big_view(id) else { return };
        let Some((first, last)) = v.selected_file_rows() else {
            return self.notify_error(tr("先选中要改的行（点行号或拖选；关掉「只看匹配行」）。", "Select the lines to change first (click or drag; turn off Matching lines only)."), window, cx);
        };
        let file = v.file.clone();
        let Some((a, b)) = file.row_span(first, last) else {
            return self.notify_error(tr("还在建立行索引，稍等一下再试。", "Still indexing lines; try again in a moment."), window, cx);
        };
        if b - a > SECTION_MAX {
            return self.notify_error(tr("一次最多改 32 MB，请少选一些行。", "Up to 32 MB at a time; select fewer lines."), window, cx);
        }
        let (bytes, stamp) = match (file.bytes(a, b), bigfile::stamp(&file.path)) {
            (Ok(x), Ok(s)) => (x, s),
            (Err(e), _) | (_, Err(e)) => return self.notify_error(e.to_string(), window, cx),
        };
        let raw = file.decode_bytes(&bytes);
        let crlf = raw.contains("\r\n");
        let text = if crlf { raw.replace("\r\n", "\n") } else { raw };
        let name = file.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let mut di = DocInit::empty();
        di.text = text;
        let ix = self.add_doc(di, window, cx);
        let d = &mut self.docs[ix];
        d.custom_title = Some(if crate::i18n::is_zh() { format!("{name} 第 {}–{} 行", first + 1, last + 1) } else { format!("{name} lines {}–{}", first + 1, last + 1) });
        d.section = Some(Section { path: file.path.clone(), a, b, stamp, encoding: file.encoding, crlf, saving: false });
        let lang = super::language_for(Some(&file.path), (b - a) as usize);
        if let Some(l) = lang {
            d.editor.update(cx, |e, cx| e.set_highlighter(l, cx));
        }
        self.active = ix;
        self.after_tab_change(window, cx);
        window.push_notification(Notification::info(tr("改好后按 ⌘S，这些行会写回原文件。", "Press ⌘S when done: these lines go back into the file.")), cx);
    }

    /// ⌘S in a section tab: put the lines back.
    pub(super) fn save_section(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ix) = self.doc_ix(id) else { return };
        let text = self.docs[ix].editor.read(cx).text().to_string();
        let version = self.docs[ix].version;
        let Some(s) = self.docs[ix].section.as_mut() else { return };
        if s.saving {
            return;
        }
        let text = if s.crlf { text.replace("\r\n", "\n").replace('\n', "\r\n") } else { text };
        let bytes = encode(s.encoding, &text);
        let (path, a, b, stamp) = (s.path.clone(), s.a, s.b, s.stamp);
        s.saving = true;
        let len = bytes.len() as u64;
        let task = cx.background_executor().spawn(async move { bigfile::splice(&path, a, b, &bytes, &stamp) });
        cx.spawn_in(window, async move |this, cx| {
            let r = task.await;
            let _ = this.update_in(cx, |w, window, cx| {
                let Some(ix) = w.doc_ix(id) else { return };
                let d = &mut w.docs[ix];
                let Some(s) = d.section.as_mut() else { return };
                s.saving = false;
                match r {
                    Ok(st) => {
                        s.b = s.a + len;
                        s.stamp = st;
                        let path = s.path.clone();
                        if d.version == version {
                            d.dirty = false;
                        }
                        w.big_reload(&path, cx);
                        window.push_notification(Notification::success(tr("已写回原文件。", "Written back into the file.")), cx);
                    }
                    Err(e) => w.notify_error(format!("{}{e}", tr("没有写回：", "Not written back: ")), window, cx),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Read `path` again in every large-file view of it (it was rewritten).
    fn big_reload(&mut self, path: &Path, cx: &mut Context<Self>) {
        let ids: Vec<u64> = self.docs.iter().filter(|d| matches!(&d.panel, Some(Panel::Big(v)) if v.file.path == path)).map(|d| d.id).collect();
        for id in ids {
            let Ok(file) = BigFile::open(path) else { continue };
            file.scan_in_background();
            if let Some(ix) = self.doc_ix(id)
                && let Some(Panel::Big(v)) = self.docs[ix].panel.as_mut()
            {
                v.replace_file(file);
            }
            self.big_refilter(id, cx);
            if let Some(q) = self.big_view(id).map(|v| v.query.read(cx).value().to_string()) {
                self.big_search_for(id, q, cx);
            }
        }
        // Other section tabs of the file: their place may have moved.
        let st = bigfile::stamp(path).ok();
        for d in &mut self.docs {
            if let Some(s) = d.section.as_mut().filter(|s| s.path == path)
                && st.is_some_and(|st| st != s.stamp)
            {
                s.stamp = Stamp { len: u64::MAX, modified: None };
            }
        }
        cx.notify();
    }

    /// Replace All in large-file view `id`: what's found → `with`.
    pub(super) fn big_replace_all(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(v) = self.big_view(id) else { return };
        let what = v.query.read(cx).value().to_string();
        let with = v.replace.read(cx).value().to_string();
        if what.is_empty() {
            return self.notify_error(tr("先在查找框里输入要替换的内容。", "Type what to replace in the Find box first."), window, cx);
        }
        let file = v.file.clone();
        let q = Query { text: what.clone(), regex: v.regex, case_sensitive: v.case };
        let re = match file.pattern(&q) {
            Ok(r) => r,
            Err(e) => return self.notify_error(e, window, cx),
        };
        let size = super::bigview::size_label(file.progress().len);
        let view = cx.entity();
        window.open_dialog(cx, move |dialog, _, _| {
            let (v, re, file, with2) = (view.clone(), re.clone(), file.clone(), with.clone());
            let msg = if crate::i18n::is_zh() {
                format!("在整个文件（{size}）里把「{what}」替换为「{with}」？会重写整个文件，不能撤销。")
            } else {
                format!("Replace \"{what}\" with \"{with}\" in the whole file ({size})? The file is rewritten; this can't be undone.")
            };
            dialog.title(tr("全部替换", "Replace All")).child(msg).footer(
                h_flex()
                    .w_full()
                    .gap_2()
                    .justify_end()
                    .child(Button::new("big-replace-cancel").label(tr("取消", "Cancel")).on_click(|_, window, cx| window.close_dialog(cx)))
                    .child(Button::new("big-replace-ok").danger().label(tr("全部替换", "Replace All")).on_click(move |_, window, cx| {
                        window.close_dialog(cx);
                        let (re, file, with) = (re.clone(), file.clone(), with2.clone());
                        v.update(cx, |w, cx| w.big_replace_now(id, re, file, &with, window, cx));
                    })),
            )
        });
    }

    fn big_replace_now(&mut self, id: u64, re: bigfile::Pattern, file: Arc<BigFile>, with: &str, window: &mut Window, cx: &mut Context<Self>) {
        let path = file.path.clone();
        let Ok(stamp) = bigfile::stamp(&path) else { return };
        // Literal text: `$` isn't a group reference.
        let regex = self.big_view(id).is_some_and(|v| v.regex);
        let with = if regex { with.to_string() } else { with.replace('$', "$$") };
        let with = file.encode(&with);
        window.push_notification(Notification::info(tr("正在替换，大文件需要一点时间…", "Replacing; a big file takes a moment…")), cx);
        let task = cx.background_executor().spawn(async move { bigfile::replace_all(&path, &re, &with, &stamp, &AtomicBool::new(false), |_| {}) });
        let path = file.path.clone();
        cx.spawn_in(window, async move |this, cx| {
            let r = task.await;
            let _ = this.update_in(cx, |w, window, cx| match r {
                Ok((0, _)) => w.notify_error(tr("没有找到，文件没变。", "No matches; the file is unchanged."), window, cx),
                Ok((n, _)) => {
                    w.big_reload(&path, cx);
                    let msg = if crate::i18n::is_zh() { format!("替换了 {n} 处。") } else { format!("Replaced {n}.") };
                    window.push_notification(Notification::success(msg), cx);
                }
                Err(e) => w.notify_error(format!("{}{e}", tr("没有替换：", "Nothing replaced: ")), window, cx),
            });
        })
        .detach();
    }

    // Tests.

    /// Select file rows `a..=b` in the active large-file view and open
    /// them for editing (tests).
    pub fn big_edit_rows_for_test(&mut self, a: u64, b: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.active_big() else { return };
        if let Some(ix) = self.doc_ix(id)
            && let Some(Panel::Big(v)) = self.docs[ix].panel.as_mut()
        {
            v.select_rows(a, b);
        }
        self.big_edit_lines(id, window, cx);
    }

    /// Replace All in the active large-file view, without asking (tests).
    pub fn big_replace_for_test(&mut self, what: &str, with: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.active_big() else { return };
        let Some(v) = self.big_view(id) else { return };
        let file = v.file.clone();
        let Ok(re) = file.pattern(&Query { text: what.into(), regex: false, case_sensitive: true }) else { return };
        self.big_replace_now(id, re, file, with, window, cx);
    }

    /// Whether a section tab is still writing (tests).
    pub fn section_saving(&self) -> bool {
        self.docs.iter().any(|d| d.section.as_ref().is_some_and(|s| s.saving))
    }
}
