//! The change timeline: what AI agents (or anything else) changed in the
//! project, step by step, each file viewable and revertible.
//!
//! A step is the difference between two snapshots of the working tree
//! (Git trees written with a private index, see `Repo::snapshot`). A
//! snapshot is taken when a terminal opens, whenever terminal output
//! pauses, when the window comes back to the front (agents running in
//! another terminal app) and after a revert.

use std::collections::HashSet;
use std::path::PathBuf;

use gpui_kit::component::{
    ActiveTheme as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use mojipad_core::scm::{self, Change, Entry, Kind, Repo};

use super::scm::change_color;
use super::{Workspace, language_for};
use crate::i18n::tr;

/// Keep this many steps.
const MAX_STEPS: usize = 200;

#[derive(Clone)]
pub(super) struct Step {
    /// "14:05:31"
    pub at: String,
    pub before: String,
    pub after: String,
    /// File, lines added, lines removed.
    pub files: Vec<(Entry, usize, usize)>,
    /// A revert made in the timeline.
    pub revert: bool,
}

#[derive(Default)]
pub(super) struct Timeline {
    repo: Option<Repo>,
    /// The latest snapshot.
    last: Option<String>,
    /// Newest last.
    pub steps: Vec<Step>,
    busy: bool,
    again: bool,
    /// The next step comes from a revert.
    reverting: bool,
    /// Steps folded closed (by their `after` tree).
    folded: HashSet<String>,
    pub error: Option<String>,
}

impl Workspace {
    fn timeline_repo(&self) -> Option<Repo> {
        self.sidebar.root.as_deref().and_then(Repo::of).filter(|r| r.kind == Kind::Git)
    }

    /// Take a snapshot in the background; a change since the last one
    /// becomes a step.
    pub(super) fn timeline_snapshot(&mut self, cx: &mut Context<Self>) {
        let repo = self.timeline_repo();
        if repo != self.timeline.repo {
            self.timeline = Timeline { repo: repo.clone(), ..Default::default() };
        }
        let Some(repo) = repo else { return };
        if self.timeline.busy {
            self.timeline.again = true;
            return;
        }
        self.timeline.busy = true;
        let last = self.timeline.last.clone();
        let task = cx.background_executor().spawn(async move {
            let tree = repo.snapshot()?;
            let files = match &last {
                Some(l) => repo.snapshot_diff(l, &tree)?,
                None => Vec::new(),
            };
            Ok::<_, String>((repo, tree, files))
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.timeline.busy = false;
                match result {
                    Ok((repo, tree, files)) if this.timeline.repo.as_ref() == Some(&repo) => {
                        if let Some(before) = this.timeline.last.clone()
                            && !files.is_empty()
                        {
                            let revert = std::mem::take(&mut this.timeline.reverting);
                            this.timeline.steps.push(Step { at: scm::clock_now(), before, after: tree.clone(), files, revert });
                            if this.timeline.steps.len() > MAX_STEPS {
                                this.timeline.steps.remove(0);
                            }
                        }
                        this.timeline.last = Some(tree);
                        this.timeline.error = None;
                    }
                    Ok(_) => {}
                    Err(e) => this.timeline.error = Some(e),
                }
                if std::mem::take(&mut this.timeline.again) {
                    this.timeline_snapshot(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// See a file's change in a step, side by side.
    pub(super) fn timeline_open(&mut self, step: usize, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(repo), Some(s)) = (self.timeline.repo.clone(), self.timeline.steps.get(step).cloned()) else { return };
        let text = |tree: &str| -> String {
            super::scm::as_text(repo.snapshot_file(tree, &path).ok().flatten())
        };
        let (old, new) = (text(&s.before), text(&s.after));
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let lang = language_for(Some(&path), old.len().max(new.len()));
        self.open_compare(format!("{name}（{}）", tr("之前", "before")), old, format!("{name}（{} {}）", tr("之后", "after"), s.at), new, lang, window, cx);
    }

    /// Put files back the way they were before a step.
    pub(super) fn timeline_revert(&mut self, step: usize, only: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(repo), Some(s)) = (self.timeline.repo.clone(), self.timeline.steps.get(step).cloned()) else { return };
        let mut errors = Vec::new();
        for (e, _, _) in &s.files {
            if only.as_ref().is_some_and(|p| *p != e.path) {
                continue;
            }
            if let Err(err) = repo.restore_from_snapshot(&s.before, &e.path) {
                errors.push(format!("{}: {err}", repo.rel(&e.path)));
            }
        }
        if !errors.is_empty() {
            self.notify_error(errors.join("\n"), window, cx);
        }
        self.timeline.reverting = true;
        self.timeline_snapshot(cx);
        self.check_open_docs(window, cx);
        self.refresh_tree(cx);
        self.scm_refresh(cx);
    }

    pub(super) fn render_timeline(&self, cx: &mut Context<Self>) -> AnyElement {
        let (muted, hover) = (cx.theme().muted_foreground, cx.theme().list_hover);
        let note = |text: SharedString| div().p_3().text_sm().text_color(muted).child(text).into_any_element();
        if self.timeline.repo.is_none() {
            return note(tr("时间线需要 Git：在仓库里打开文件夹，就会记下 AI 助手（或任何程序）对文件的每一次改动。", "The timeline needs Git: open a repository folder and every change AI agents (or anything else) make to files is recorded here.").into());
        }
        if let Some(e) = &self.timeline.error {
            return note(format!("{}{e}", tr("记录改动时出错：", "Couldn't record changes: ")).into());
        }
        if self.timeline.steps.is_empty() {
            return note(tr("还没有改动。在终端里运行 Claude Code、Codex 等，它们改的文件会按时间列在这里，可以逐个查看、撤回。", "No changes yet. Run Claude Code, Codex … in the terminal: the files they change are listed here as they go, each one viewable and revertible.").into());
        }
        let small = |id: (&'static str, usize), label: &'static str, tip: &'static str| Button::new(id).ghost().xsmall().label(label).tooltip(tip);
        let mut list = v_flex().w_full();
        for (si, s) in self.timeline.steps.iter().enumerate().rev() {
            let (add, del) = s.files.iter().fold((0, 0), |(a, d), f| (a + f.1, d + f.2));
            let folded = self.timeline.folded.contains(&s.after);
            let key = s.after.clone();
            let n = s.files.len();
            let summary = if crate::i18n::is_zh() { format!("{n} 个文件") } else if n == 1 { "1 file".to_string() } else { format!("{n} files") };
            list = list.child(
                h_flex()
                    .id(("tl-step", si))
                    .group("tl-head")
                    .w_full()
                    .h(px(26.))
                    .px_2()
                    .gap_1()
                    .text_xs()
                    .hover(|st| st.bg(hover))
                    .child(div().w(px(10.)).text_color(muted).child(if folded { "▸" } else { "▾" }))
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(s.at.clone()))
                    .when(s.revert, |d| d.child(div().text_color(muted).child(tr("撤回", "revert"))))
                    .child(div().flex_1().min_w_0().overflow_hidden().whitespace_nowrap().text_color(muted).child(summary))
                    .child(div().text_color(cx.theme().success).child(format!("+{add}")))
                    .child(div().text_color(cx.theme().danger).child(format!("−{del}")))
                    .child(
                        div().invisible().group_hover("tl-head", |st| st.visible()).child(
                            small(("tl-revert-step", si), "↶", tr("撤回这一步的全部改动", "Revert this step"))
                                .on_click(cx.listener(move |this, _, w, cx| this.timeline_revert(si, None, w, cx))),
                        ),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !this.timeline.folded.remove(&key) {
                            this.timeline.folded.insert(key.clone());
                        }
                        cx.notify();
                    })),
            );
            if folded {
                continue;
            }
            let root = self.timeline.repo.as_ref().map(|r| r.root.clone()).unwrap_or_default();
            for (fi, (e, a, d)) in s.files.iter().enumerate() {
                let id = si * 10_000 + fi;
                let name = e.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                let dir = e.path.parent().and_then(|p| p.strip_prefix(&root).ok()).map(|p| p.display().to_string()).unwrap_or_default();
                let (p1, p2) = (e.path.clone(), e.path.clone());
                list = list.child(
                    h_flex()
                        .id(("tl-file", id))
                        .group("tl-file")
                        .w_full()
                        .h(px(24.))
                        .pl(px(24.))
                        .pr_1()
                        .gap_1()
                        .text_sm()
                        .hover(|st| st.bg(hover))
                        .child(div().flex_shrink_0().when(e.change == Change::Deleted, |d| d.line_through().text_color(muted)).child(name))
                        .child(div().flex_1().min_w_0().overflow_hidden().whitespace_nowrap().text_xs().text_color(muted).child(dir))
                        .child(
                            div().invisible().group_hover("tl-file", |st| st.visible()).child(
                                small(("tl-revert-file", id), "↶", tr("撤回这个文件的改动", "Revert this file"))
                                    .on_click(cx.listener(move |this, _, w, cx| this.timeline_revert(si, Some(p1.clone()), w, cx))),
                            ),
                        )
                        .child(div().text_xs().text_color(muted).child(format!("+{a} −{d}")))
                        .child(div().w(px(12.)).flex_shrink_0().text_xs().font_weight(FontWeight::BOLD).text_color(change_color(e.change, cx)).child(e.change.letter()))
                        .on_click(cx.listener(move |this, _, w, cx| this.timeline_open(si, p2.clone(), w, cx))),
                );
            }
        }
        div().id("timeline").size_full().overflow_y_scroll().child(list).into_any_element()
    }

    // Test helpers.

    /// Steps, oldest first: (files relative to the root, sorted).
    pub fn timeline_steps(&self) -> Vec<Vec<String>> {
        let Some(repo) = &self.timeline.repo else { return Vec::new() };
        self.timeline
            .steps
            .iter()
            .map(|s| {
                let mut v: Vec<String> = s.files.iter().map(|(e, _, _)| repo.rel(&e.path)).collect();
                v.sort();
                v
            })
            .collect()
    }

    pub fn timeline_snapshot_now(&mut self, cx: &mut Context<Self>) {
        self.timeline_snapshot(cx);
    }

    pub fn timeline_revert_file(&mut self, step: usize, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.timeline_revert(step, Some(path), window, cx);
    }
}
