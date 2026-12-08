//! Git / SVN, read-only: change marks in the gutter against the last commit,
//! the branch in the status bar, "who changed this line".

use std::time::Duration;

use gpui_kit::component::{
    ActiveTheme, WindowExt as _,
    input::{GutterDecoration, RopeExt as _},
    notification::Notification,
};
use gpui_kit::*;
use mojipad_core::diff::{self, Mark};
use mojipad_core::vcs::{self, Kind};

use super::Workspace;
use crate::i18n::tr;

/// No change marks for files above this size.
const MAX_BYTES: usize = 4 << 20;

pub(super) struct VcsInfo {
    pub(super) kind: Kind,
    pub(super) branch: Option<String>,
    /// The last committed text, decoded like the document; `None` when the
    /// file isn't committed yet.
    pub(super) base: Option<String>,
}

impl VcsInfo {
    pub(super) fn base_label(&self) -> &'static str {
        match self.kind {
            Kind::Git => "HEAD",
            Kind::Svn => "BASE",
        }
    }

    /// "Git: main" for the status bar.
    pub(super) fn label(&self) -> String {
        match &self.branch {
            Some(b) => format!("⎇ {b}"),
            None => format!("⎇ {}", self.kind.name()),
        }
    }
}

impl Workspace {
    /// Look up the document's Git/SVN state in the background.
    pub(super) fn refresh_vcs(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(ix) = self.doc_ix(id) else { return };
        let doc = &self.docs[ix];
        let Some(path) = doc.path.clone() else { return };
        if doc.compare.is_some() || vcs::kind_of(&path).is_none() {
            return;
        }
        let enc = doc.encoding.encoding;
        let task = cx.background_executor().spawn(async move { vcs::status(&path) });
        cx.spawn(async move |this, cx| {
            let Some(st) = task.await else { return };
            let base = st.base.map(|b| diff::normalize_newlines(&enc.decode(&b).0));
            let _ = this.update(cx, |this, cx| {
                let Some(ix) = this.doc_ix(id) else { return };
                this.docs[ix].vcs = Some(VcsInfo { kind: st.kind, branch: st.branch, base });
                this.update_vcs_marks(ix, cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Refresh the marks shortly after edits stop.
    pub(super) fn schedule_vcs_marks(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(ix) = self.doc_ix(id) else { return };
        if self.docs[ix].vcs.as_ref().is_none_or(|v| v.base.is_none()) {
            return;
        }
        self.docs[ix].vcs_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(250)).await;
            let _ = this.update(cx, |this, cx| {
                if let Some(ix) = this.doc_ix(id) {
                    this.update_vcs_marks(ix, cx);
                }
            });
        }));
    }

    fn update_vcs_marks(&mut self, ix: usize, cx: &mut Context<Self>) {
        let doc = &mut self.docs[ix];
        let Some(base) = doc.vcs.as_ref().and_then(|v| v.base.as_deref()) else { return };
        let ed = doc.editor.read(cx);
        let text = ed.text();
        let marks: Vec<GutterDecoration> = if text.len() > MAX_BYTES {
            Vec::new()
        } else {
            let current = text.to_string();
            let (green, blue, red) = (cx.theme().success, cx.theme().info, cx.theme().danger);
            diff::gutter_marks(&diff::line_hunks(base, &current))
                .into_iter()
                .map(|m| match m {
                    Mark::Added(rows) => GutterDecoration::new(text.line_start_offset(rows.start)..text.line_end_offset(rows.end - 1)).with_color(green),
                    Mark::Modified(rows) => GutterDecoration::new(text.line_start_offset(rows.start)..text.line_end_offset(rows.end - 1)).with_color(blue),
                    Mark::Deleted(row) => {
                        let at = if row < text.lines_len() { text.line_start_offset(row) } else { text.len() };
                        GutterDecoration::new(at..at).with_color(red)
                    }
                })
                .collect()
        };
        match &doc.vcs_marks {
            Some(c) => c.set(marks, cx),
            None => {
                let c = doc.editor.update(cx, |e, cx| e.create_gutter_decorations_collection(marks, cx));
                doc.vcs_marks = Some(c);
            }
        }
    }

    /// Who last changed the line under the caret (of the saved file).
    pub(super) fn blame_current_line(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(doc) = self.docs.get(self.active) else { return };
        let Some(path) = doc.path.clone() else { return };
        let line = doc.editor.read(cx).cursor_position().line as usize;
        let dirty = doc.dirty;
        let task = cx.background_executor().spawn(async move { vcs::blame(&path, line) });
        cx.spawn_in(window, async move |_, cx| {
            let result = task.await;
            let _ = cx.update(|window, cx| {
                let n = match result {
                    Ok(Some(b)) if b.uncommitted => Notification::info(format!(
                        "{} {}{}",
                        tr("第", "Line"),
                        line + 1,
                        tr(" 行的修改还没有提交。", " has changes that aren't committed yet.")
                    )),
                    Ok(Some(b)) => {
                        let mut msg = format!("{} {} · {} · {}", tr("第", "Line"), line + 1, b.rev, b.author);
                        if let Some(d) = b.date {
                            msg.push_str(&format!(" · {d}"));
                        }
                        if let Some(s) = b.summary {
                            msg.push_str(&format!("\n{s}"));
                        }
                        if dirty {
                            msg.push_str(tr("\n（按磁盘上保存的版本）", "\n(as saved on disk)"));
                        }
                        Notification::info(msg)
                    }
                    Ok(None) => Notification::info(tr("找不到这一行的记录。", "No history for this line.")),
                    Err(e) => Notification::error(e),
                };
                window.push_notification(n, cx);
            });
        })
        .detach();
    }
}
