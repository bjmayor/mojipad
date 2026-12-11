//! Source control: the sidebar's Source Control view (changes, staging,
//! commit, branches, sync, stashes), History and Blame tabs, merge conflicts
//! in the editor, and reverting one change.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gpui_kit::component::{
    ActiveTheme, Sizable as _, WindowExt as _,
    button::{Button, ButtonVariants as _},
    checkbox::Checkbox,
    h_flex,
    input::{EditorState, Input, InputEvent, InputState, LineDecoration, LineDecorationCollection, LineDecorationProvider, Position, Textarea, TextareaState},
    menu::{DropdownMenu as _, PopupMenu, PopupMenuItem},
    notification::Notification,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use mojipad_core::scm::{self, BlameLine, Branch, Change, Commit, Conflict, Entry, Keep, Kind, Operation, Repo, Stash, State};
use mojipad_core::{diff, encoding};

use super::folder::Panel;
use super::{Workspace, language_for};
use crate::i18n::tr;

/// Branch, then staged, changed, untracked and conflicted file names.
pub type ScmSummary = (Option<String>, Vec<String>, Vec<String>, Vec<String>, Vec<String>);

/// A section of the Source Control view.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Group {
    Conflicts,
    Staged,
    Changes,
    Untracked,
    Stashes,
}

#[derive(Clone, Copy)]
enum Row {
    Head(Group, usize),
    File(Group, usize),
    Stash(usize),
}

pub(super) struct Scm {
    pub(super) repo: Option<Repo>,
    pub(super) state: Option<State>,
    stashes: Vec<Stash>,
    branches: Vec<Branch>,
    /// Changed paths, for the file tree.
    pub(super) marks: HashMap<PathBuf, Change>,
    /// Folders with changes inside.
    pub(super) dirs: HashSet<PathBuf>,
    /// What's running ("Pushing…").
    busy: Option<String>,
    error: Option<String>,
    pub(super) message: Entity<TextareaState>,
    pub(super) amend: bool,
    collapsed: HashSet<Group>,
    rows: Vec<Row>,
    loading: bool,
    again: bool,
    _sub: Subscription,
}

impl Scm {
    pub(super) fn new(window: &mut Window, cx: &mut Context<Workspace>) -> Scm {
        let message = cx.new(|cx| TextareaState::new(window, cx).auto_grow(2, 8).placeholder(tr("提交说明（⌘↩ 提交）", "Message (⌘↩ to commit)")));
        // ⌘↩ / Ctrl+↩ in the message commits.
        let sub = cx.subscribe_in(&message, window, |this, _, ev: &InputEvent, window, cx| {
            if let InputEvent::PressEnter { secondary: true, .. } = ev {
                this.scm_commit(window, cx);
            }
        });
        Scm {
            _sub: sub,
            repo: None,
            state: None,
            stashes: Vec::new(),
            branches: Vec::new(),
            marks: HashMap::new(),
            dirs: HashSet::new(),
            busy: None,
            error: None,
            message,
            amend: false,
            collapsed: HashSet::new(),
            rows: Vec::new(),
            loading: false,
            again: false,
        }
    }

    fn entries(&self, g: Group) -> &[Entry] {
        let Some(st) = &self.state else { return &[] };
        match g {
            Group::Conflicts => &st.conflicts,
            Group::Staged => &st.staged,
            Group::Changes => &st.changes,
            Group::Untracked => &st.untracked,
            Group::Stashes => &[],
        }
    }

    fn rebuild(&mut self) {
        self.rows.clear();
        for g in [Group::Conflicts, Group::Staged, Group::Changes, Group::Untracked] {
            let n = self.entries(g).len();
            if n == 0 {
                continue;
            }
            self.rows.push(Row::Head(g, n));
            if !self.collapsed.contains(&g) {
                self.rows.extend((0..n).map(|i| Row::File(g, i)));
            }
        }
        if !self.stashes.is_empty() {
            self.rows.push(Row::Head(Group::Stashes, self.stashes.len()));
            if !self.collapsed.contains(&Group::Stashes) {
                self.rows.extend((0..self.stashes.len()).map(Row::Stash));
            }
        }
    }

    /// Number of changes (for the sidebar tab).
    pub(super) fn count(&self) -> usize {
        self.state.as_ref().map_or(0, |s| s.conflicts.len() + s.staged.len() + s.changes.len() + s.untracked.len())
    }
}

fn group_title(g: Group) -> &'static str {
    match g {
        Group::Conflicts => tr("合并冲突", "Merge Conflicts"),
        Group::Staged => tr("已暂存", "Staged Changes"),
        Group::Changes => tr("更改", "Changes"),
        Group::Untracked => tr("未跟踪", "Untracked"),
        Group::Stashes => tr("储藏", "Stashes"),
    }
}

/// Text color for a change.
pub(super) fn change_color(c: Change, cx: &App) -> Hsla {
    match c {
        Change::Modified | Change::Renamed | Change::TypeChanged | Change::Replaced => cx.theme().warning,
        Change::Added | Change::Untracked | Change::Copied => cx.theme().success,
        Change::Deleted | Change::Missing | Change::Conflicted => cx.theme().danger,
    }
}

/// Bytes of a file version as text, the way documents are decoded.
pub(super) fn as_text(b: Option<Vec<u8>>) -> String {
    b.map(|b| diff::normalize_newlines(&encoding::decode_auto(&b, None).text)).unwrap_or_default()
}

/// "On main: try x" → "try x" (Git's prefix says only the branch).
fn stash_name(m: &str) -> String {
    for p in ["WIP on ", "On "] {
        if let Some(rest) = m.strip_prefix(p)
            && let Some((_, msg)) = rest.split_once(": ")
        {
            return msg.to_string();
        }
    }
    m.to_string()
}

fn file_name(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

// -------------------------------------------------------------------------
// History and blame tabs

pub(super) struct HistoryPanel {
    repo: Repo,
    /// The file whose history this is (else the whole repository).
    path: Option<PathBuf>,
    commits: Vec<Commit>,
    selected: Option<usize>,
    files: Vec<Entry>,
    /// More commits can be loaded.
    more: bool,
    loading: bool,
    error: Option<String>,
}

pub(super) struct BlamePanel {
    repo: Repo,
    path: PathBuf,
    lines: Vec<BlameLine>,
    loading: bool,
    error: Option<String>,
}

const PAGE: usize = 200;

// -------------------------------------------------------------------------
// Conflicts in the editor

/// The lines of a document's conflict blocks, tinted.
#[derive(Default)]
pub(super) struct ConflictTint(RefCell<Vec<Conflict>>);

impl LineDecorationProvider for ConflictTint {
    fn line_decorations(&self, rows: Range<usize>, cx: &App) -> Vec<LineDecoration> {
        let (ours, theirs, marker) = (cx.theme().success.opacity(0.14), cx.theme().info.opacity(0.14), cx.theme().muted.opacity(0.9));
        let mut out = Vec::new();
        for c in self.0.borrow().iter() {
            for row in c.start.max(rows.start)..(c.end + 1).min(rows.end) {
                let color = if row == c.start || row == c.mid || row == c.end || Some(row) == c.base {
                    marker
                } else if c.ours().contains(&row) {
                    ours
                } else if c.theirs().contains(&row) {
                    theirs
                } else {
                    marker.opacity(0.4) // the common base (diff3)
                };
                out.push(LineDecoration::new(row).with_background(color));
            }
        }
        out
    }
}

/// A document's merge conflicts.
#[derive(Default)]
pub(super) struct DocConflicts {
    pub(super) blocks: Vec<Conflict>,
    tint: Rc<ConflictTint>,
    collection: Option<LineDecorationCollection>,
    pub(super) task: Option<Task<()>>,
    /// The AI merging the conflict starting on this line.
    merging: Option<(usize, Task<()>)>,
}

/// Don't look for conflicts in files bigger than this.
const MAX_SCAN: usize = 8 << 20;

impl Workspace {
    // ---------------------------------------------------------------------
    // Refreshing

    /// Read the repository's state again (in the background).
    pub(super) fn scm_refresh(&mut self, cx: &mut Context<Self>) {
        let repo = self.sidebar.root.as_deref().and_then(Repo::of);
        if repo != self.scm.repo {
            self.scm.repo = repo.clone();
            self.scm.state = None;
            self.scm.stashes.clear();
            self.scm.branches.clear();
            self.scm.marks.clear();
            self.scm.dirs.clear();
            self.scm.error = None;
            self.scm.rebuild();
        }
        let Some(repo) = repo else { return };
        if self.scm.loading {
            self.scm.again = true;
            return;
        }
        self.scm.loading = true;
        let task = cx.background_executor().spawn(async move {
            let st = repo.state();
            let stashes = repo.stashes().unwrap_or_default();
            let branches = repo.branches().unwrap_or_default();
            (repo, st, stashes, branches)
        });
        cx.spawn(async move |this, cx| {
            let (repo, st, stashes, branches) = task.await;
            let _ = this.update(cx, |this, cx| {
                this.scm.loading = false;
                if this.scm.repo.as_ref() == Some(&repo) {
                    match st {
                        Ok(st) => {
                            this.scm.marks = st.marks();
                            this.scm.dirs.clear();
                            for p in this.scm.marks.keys() {
                                for a in p.ancestors().skip(1) {
                                    if !a.starts_with(&repo.root) || !this.scm.dirs.insert(a.to_path_buf()) {
                                        break;
                                    }
                                }
                            }
                            this.scm.state = Some(st);
                            this.scm.error = None;
                        }
                        Err(e) => this.scm.error = Some(e),
                    }
                    this.scm.stashes = stashes;
                    this.scm.branches = branches;
                    this.scm.rebuild();
                }
                if std::mem::take(&mut this.scm.again) {
                    this.scm_refresh(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Read the state right away, blocking (screenshots: windows in the
    /// background don't redraw when results arrive later).
    #[cfg(debug_assertions)]
    pub(super) fn scm_refresh_now(&mut self, cx: &mut Context<Self>) {
        let Some(repo) = self.sidebar.root.as_deref().and_then(Repo::of) else { return };
        if let Ok(st) = repo.state() {
            self.scm.repo = Some(repo.clone());
            self.scm.marks = st.marks();
            self.scm.dirs = self.scm.marks.keys().flat_map(|p| p.ancestors().skip(1).take_while(|a| a.starts_with(&repo.root)).map(Path::to_path_buf).collect::<Vec<_>>()).collect();
            self.scm.state = Some(st);
            self.scm.stashes = repo.stashes().unwrap_or_default();
            self.scm.branches = repo.branches().unwrap_or_default();
            self.scm.rebuild();
        }
        cx.notify();
    }

    /// Fill the active History / Blame tab right away (screenshots).
    #[cfg(debug_assertions)]
    pub(super) fn scm_fill_now(&mut self, cx: &mut Context<Self>) {
        let Some(doc) = self.docs.get_mut(self.active) else { return };
        match doc.panel.as_mut() {
            Some(Panel::History(p)) => {
                p.commits = p.repo.log(p.path.as_deref(), 0, PAGE).unwrap_or_default();
                p.loading = false;
                p.more = false;
                p.selected = (!p.commits.is_empty()).then_some(0);
                p.files = p.commits.first().and_then(|c| p.repo.commit_files(c).ok()).unwrap_or_default();
            }
            Some(Panel::Blame(p)) => {
                p.lines = p.repo.blame(&p.path).unwrap_or_default();
                p.loading = false;
            }
            _ => {}
        }
        cx.notify();
    }

    /// The repository for the menu commands: the folder's, else the active
    /// file's.
    pub(super) fn scm_repo(&self) -> Option<Repo> {
        self.scm.repo.clone().or_else(|| self.docs.get(self.active)?.path.as_deref().and_then(Repo::of))
    }

    /// Run a repository command in the background, showing it's busy, then
    /// refresh everything it may have changed.
    fn scm_run(
        &mut self,
        what: &str,
        repo: Repo,
        op: impl FnOnce(&Repo) -> Result<String, String> + Send + 'static,
        done: impl FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.scm.busy.is_some() {
            return;
        }
        self.scm.busy = Some(what.to_string());
        let task = cx.background_executor().spawn(async move { op(&repo) });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.scm.busy = None;
                match result {
                    Ok(msg) => {
                        if !msg.trim().is_empty() {
                            window.push_notification(Notification::info(msg.trim().to_string()), cx);
                        }
                        done(this, window, cx);
                    }
                    Err(e) => window.push_notification(Notification::error(e).autohide(false), cx),
                }
                this.after_scm_change(window, cx);
            });
        })
        .detach();
        cx.notify();
    }

    /// Files may have changed on disk: reload them, redraw marks and tree.
    pub(super) fn after_scm_change(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.scm_refresh(cx);
        self.check_disk(window, cx);
        let ids: Vec<u64> = self.docs.iter().filter(|d| d.path.is_some() && d.panel.is_none() && d.compare.is_none()).map(|d| d.id).collect();
        for id in ids {
            self.refresh_vcs(id, cx);
        }
        self.refresh_tree(cx);
        cx.notify();
    }

    fn confirm(
        &mut self,
        title: String,
        body: String,
        ok: &'static str,
        then: impl Fn(&mut Workspace, &mut Window, &mut Context<Workspace>) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let view = cx.entity();
        let then = Rc::new(then);
        window.open_dialog(cx, move |dialog, _, _| {
            let (view, then) = (view.clone(), then.clone());
            dialog.title(title.clone()).child(body.clone()).footer(
                h_flex()
                    .w_full()
                    .gap_2()
                    .justify_end()
                    .child(Button::new("cancel").label(tr("取消", "Cancel")).on_click(|_, window, cx| window.close_dialog(cx)))
                    .child(Button::new("ok").danger().label(ok).on_click(move |_, window, cx| {
                        window.close_dialog(cx);
                        let then = then.clone();
                        view.update(cx, |this, cx| then(this, window, cx));
                    })),
            )
        });
    }

    // ---------------------------------------------------------------------
    // Commands

    /// Source Control → Show (⌃⇧G): the sidebar's Source Control view.
    pub fn show_source_control(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.sidebar.root.is_none() {
            let Some(repo) = self.scm_repo() else {
                return self.notify_error(tr("当前文件不在 Git/SVN 仓库中。先打开一个仓库文件夹。", "This file isn't in a Git/SVN repository. Open a repository folder first."), window, cx);
            };
            self.open_folder(repo.root, window, cx);
        }
        self.sidebar.hidden = false;
        self.sidebar.view = super::sidebar::SideView::Scm;
        self.scm_refresh(cx);
        let msg = self.scm.message.clone();
        msg.update(cx, |m, cx| m.focus(window, cx));
        cx.notify();
    }

    fn scm_stage(&mut self, entries: Vec<Entry>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(repo) = self.scm.repo.clone() else { return };
        let paths: Vec<PathBuf> = entries.iter().map(|e| e.path.clone()).collect();
        self.scm_run(tr("正在暂存…", "Staging…"), repo, move |r| r.stage(&paths).map(|_| String::new()), |_, _, _| {}, window, cx);
    }

    fn scm_unstage(&mut self, entries: Vec<Entry>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(repo) = self.scm.repo.clone() else { return };
        let has_head = self.scm.state.as_ref().is_none_or(|s| s.has_head);
        let paths: Vec<PathBuf> = entries.iter().map(|e| e.path.clone()).collect();
        self.scm_run(tr("正在取消暂存…", "Unstaging…"), repo, move |r| r.unstage(&paths, has_head).map(|_| String::new()), |_, _, _| {}, window, cx);
    }

    fn scm_discard(&mut self, entries: Vec<Entry>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(repo) = self.scm.repo.clone() else { return };
        if entries.is_empty() {
            return;
        }
        let new = entries.iter().filter(|e| e.change == Change::Untracked).count();
        let what = if entries.len() == 1 { format!("「{}」", file_name(&entries[0].path)) } else { format!("{} {}", entries.len(), tr("个文件", "files")) };
        let title = format!("{}{what}{}", tr("放弃对 ", "Discard changes to "), tr(" 的修改？", "?"));
        let mut body = tr("修改会丢失，无法撤销。", "The changes will be lost; this can't be undone.").to_string();
        if new > 0 {
            body.push_str(tr(" 未跟踪的新文件会被删除。", " New untracked files will be deleted."));
        }
        self.confirm(
            title,
            body,
            tr("放弃修改", "Discard"),
            move |this, window, cx| {
                let entries = entries.clone();
                this.scm_run(tr("正在放弃修改…", "Discarding…"), repo.clone(), move |r| r.discard(&entries).map(|_| String::new()), |_, _, _| {}, window, cx);
            },
            window,
            cx,
        );
    }

    /// Commit what's staged (Git; everything tracked when nothing is) or
    /// every change (SVN).
    pub(super) fn scm_commit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(repo), Some(st)) = (self.scm.repo.clone(), self.scm.state.clone()) else {
            return self.show_source_control(window, cx);
        };
        let message = self.scm.message.read(cx).value().to_string();
        let amend = self.scm.amend && repo.kind == Kind::Git;
        if message.trim().is_empty() && !amend {
            let msg = self.scm.message.clone();
            msg.update(cx, |m, cx| m.focus(window, cx));
            return self.notify_error(tr("请先写提交说明。", "Write a commit message first."), window, cx);
        }
        if !st.conflicts.is_empty() {
            return self.notify_error(tr("还有未解决的合并冲突。", "There are unresolved merge conflicts."), window, cx);
        }
        let all = repo.kind == Kind::Git && st.staged.is_empty();
        let nothing = match repo.kind {
            Kind::Git => st.staged.is_empty() && st.changes.is_empty() && !amend && st.operation != Some(Operation::Merge),
            Kind::Svn => st.changes.is_empty(),
        };
        if nothing {
            return self.notify_error(tr("没有要提交的修改（新文件要先暂存）。", "Nothing to commit (stage new files first)."), window, cx);
        }
        // Unsaved edits wouldn't be in the commit.
        let unsaved = self.docs.iter().filter(|d| d.dirty && d.path.as_ref().is_some_and(|p| p.starts_with(&repo.root))).count();
        if unsaved > 0 {
            window.push_notification(Notification::warning(format!("{unsaved} {}", tr("个文件有未保存的修改，没有包含在提交里。", "files have unsaved changes that aren't in the commit."))), cx);
        }
        self.scm_run(
            tr("正在提交…", "Committing…"),
            repo,
            move |r| r.commit(&message, amend, all, &[]).map(|_| String::new()),
            |this, window, cx| {
                this.scm.amend = false;
                let msg = this.scm.message.clone();
                msg.update(cx, |m, cx| m.set_value("", window, cx));
            },
            window,
            cx,
        );
    }

    fn scm_toggle_amend(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.scm.amend = !self.scm.amend;
        if self.scm.amend && self.scm.message.read(cx).value().trim().is_empty()
            && let Some(repo) = self.scm.repo.clone()
        {
            let task = cx.background_executor().spawn(async move { repo.last_message() });
            cx.spawn_in(window, async move |this, cx| {
                let Some(m) = task.await else { return };
                let _ = this.update_in(cx, |this, window, cx| {
                    let msg = this.scm.message.clone();
                    msg.update(cx, |i, cx| {
                        if i.value().trim().is_empty() {
                            i.set_value(m, window, cx);
                        }
                    });
                });
            })
            .detach();
        }
        cx.notify();
    }

    pub(super) fn scm_pull(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(repo) = self.scm_repo() else { return };
        let what = if repo.kind == Kind::Svn { tr("正在更新…", "Updating…") } else { tr("正在拉取…", "Pulling…") };
        self.scm_run(what, repo, |r| r.pull().map(|_| String::new()), |_, _, _| {}, window, cx);
    }

    pub(super) fn scm_push(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(repo) = self.scm_repo() else { return };
        if repo.kind == Kind::Svn {
            return self.notify_error(tr("SVN 提交时就已上传，不需要推送。", "SVN commits go to the server directly; there's nothing to push."), window, cx);
        }
        self.scm_run(
            tr("正在推送…", "Pushing…"),
            repo,
            |r| {
                let st = r.state()?;
                r.push(&st)
            },
            |_, _, _| {},
            window,
            cx,
        );
    }

    pub(super) fn scm_fetch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(repo) = self.scm_repo() else { return };
        if repo.kind == Kind::Svn {
            return self.scm_pull(window, cx);
        }
        self.scm_run(tr("正在获取…", "Fetching…"), repo, |r| r.fetch(), |_, _, _| {}, window, cx);
    }

    pub(super) fn scm_stash(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(repo) = self.scm_repo() else { return };
        if repo.kind == Kind::Svn {
            return self.notify_error(tr("SVN 没有储藏功能。", "SVN has no stash."), window, cx);
        }
        let message = self.scm.message.read(cx).value().trim().to_string();
        self.scm_run(tr("正在储藏…", "Stashing…"), repo, move |r| r.stash_push(&message).map(|_| String::new()), |_, _, _| {}, window, cx);
    }

    fn scm_stash_apply(&mut self, index: usize, pop: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(repo) = self.scm.repo.clone() else { return };
        self.scm_run(tr("正在恢复储藏…", "Applying stash…"), repo, move |r| r.stash_apply(index, pop).map(|_| String::new()), |_, _, _| {}, window, cx);
    }

    fn scm_stash_drop(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(repo) = self.scm.repo.clone() else { return };
        let name = self.scm.stashes.iter().find(|s| s.index == index).map(|s| s.message.clone()).unwrap_or_default();
        self.confirm(
            format!("{}「{name}」？", tr("删除储藏 ", "Drop stash ")),
            tr("里面的修改会丢失。", "Its changes will be lost.").to_string(),
            tr("删除", "Drop"),
            move |this, window, cx| {
                this.scm_run(tr("正在删除储藏…", "Dropping stash…"), repo.clone(), move |r| r.stash_drop(index).map(|_| String::new()), |_, _, _| {}, window, cx);
            },
            window,
            cx,
        );
    }

    fn scm_switch(&mut self, b: Branch, window: &mut Window, cx: &mut Context<Self>) {
        let Some(repo) = self.scm.repo.clone() else { return };
        self.scm_run(tr("正在切换分支…", "Switching branch…"), repo, move |r| r.switch(&b).map(|_| String::new()), |_, _, _| {}, window, cx);
    }

    pub(super) fn scm_new_branch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(repo) = self.scm_repo().filter(|r| r.kind == Kind::Git) else { return };
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(tr("新分支名", "New branch name")));
        input.update(cx, |i, cx| i.focus(window, cx));
        let view = cx.entity();
        window.open_dialog(cx, move |dialog, _, _| {
            let (view, input, repo) = (view.clone(), input.clone(), repo.clone());
            let field = input.clone();
            dialog.title(tr("新建分支", "New Branch")).child(Input::new(&field)).footer(
                h_flex()
                    .w_full()
                    .gap_2()
                    .justify_end()
                    .child(Button::new("cancel").label(tr("取消", "Cancel")).on_click(|_, window, cx| window.close_dialog(cx)))
                    .child(Button::new("ok").primary().label(tr("创建并切换", "Create and Switch")).on_click(move |_, window, cx| {
                        let name = input.read(cx).value().trim().to_string();
                        if name.is_empty() {
                            return;
                        }
                        window.close_dialog(cx);
                        let repo = repo.clone();
                        view.update(cx, |this, cx| {
                            this.scm_run(tr("正在创建分支…", "Creating branch…"), repo, move |r| r.create_branch(&name).map(|_| String::new()), |_, _, _| {}, window, cx)
                        });
                    })),
            )
        });
    }

    fn scm_abort(&mut self, op: Operation, window: &mut Window, cx: &mut Context<Self>) {
        let Some(repo) = self.scm.repo.clone() else { return };
        self.confirm(
            tr("中止当前操作？", "Abort the operation in progress?").to_string(),
            tr("回到开始之前的状态，已解决的冲突也会丢失。", "Everything goes back to how it was before it started, including conflicts you resolved.").to_string(),
            tr("中止", "Abort"),
            move |this, window, cx| {
                this.scm_run(tr("正在中止…", "Aborting…"), repo.clone(), move |r| r.abort(op).map(|_| String::new()), |_, _, _| {}, window, cx);
            },
            window,
            cx,
        );
    }

    fn scm_continue(&mut self, op: Operation, window: &mut Window, cx: &mut Context<Self>) {
        let Some(repo) = self.scm.repo.clone() else { return };
        if self.scm.state.as_ref().is_some_and(|s| !s.conflicts.is_empty()) {
            return self.notify_error(tr("先解决全部冲突（并标记为已解决）。", "Resolve every conflict first (and mark it resolved)."), window, cx);
        }
        self.scm_run(tr("正在继续…", "Continuing…"), repo, move |r| r.continue_op(op).map(|_| String::new()), |_, _, _| {}, window, cx);
    }

    /// Mark conflicted files resolved (saving them first).
    fn scm_resolved(&mut self, paths: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(repo) = self.scm_repo() else { return };
        for p in &paths {
            if let Some(ix) = self.docs.iter().position(|d| d.path.as_ref() == Some(p) && d.dirty) {
                let id = self.docs[ix].id;
                self.save(id, false, false, window, cx);
            }
        }
        let left: Vec<String> = paths
            .iter()
            .filter(|p| std::fs::read(p).ok().is_some_and(|b| !scm::conflicts(&String::from_utf8_lossy(&b)).is_empty()))
            .map(|p| file_name(p))
            .collect();
        if !left.is_empty() {
            return self.notify_error(format!("{}{}", tr("还有冲突标记：", "Conflict markers are left in: "), left.join(", ")), window, cx);
        }
        self.scm_run(tr("正在标记为已解决…", "Marking resolved…"), repo, move |r| r.resolved(&paths).map(|_| String::new()), |_, _, _| {}, window, cx);
    }

    // ---------------------------------------------------------------------
    // Diffs

    /// Show what changed in a file of the Source Control view.
    fn scm_open(&mut self, g: Group, e: Entry, window: &mut Window, cx: &mut Context<Self>) {
        let Some(repo) = self.scm.repo.clone() else { return };
        if matches!(g, Group::Untracked | Group::Conflicts) || e.change == Change::Added && g == Group::Changes {
            return self.open_path(e.path, window, cx);
        }
        let name = file_name(&e.path);
        let task = cx.background_executor().spawn(async move {
            let working = || std::fs::read(&e.path).ok();
            match (repo.kind, g) {
                (Kind::Git, Group::Staged) => {
                    let head = repo.file_at("HEAD", &e, true).ok().flatten();
                    let index = repo.file_at("", &e, false).ok().flatten();
                    ("HEAD", head, tr("已暂存", "staged"), index)
                }
                (Kind::Git, _) => {
                    let index = repo.file_at("", &e, false).ok().flatten().or_else(|| repo.file_at("HEAD", &e, false).ok().flatten());
                    (tr("已暂存", "staged"), index, tr("工作区", "working"), working())
                }
                (Kind::Svn, _) => ("BASE", repo.file_at("BASE", &e, false).ok().flatten(), tr("工作区", "working"), working()),
            }
        });
        cx.spawn_in(window, async move |this, cx| {
            let (lt, left, rt, right) = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                let (l, r) = (as_text(left), as_text(right));
                let lang = language_for(Some(Path::new(&name)), l.len().max(r.len()));
                this.open_compare(format!("{name}（{lt}）"), l, format!("{name}（{rt}）"), r, lang, window, cx);
            });
        })
        .detach();
    }

    /// Show a file's change in a commit.
    fn history_open_file(&mut self, repo: Repo, c: Commit, e: Entry, window: &mut Window, cx: &mut Context<Self>) {
        let name = file_name(&e.path);
        let task = cx.background_executor().spawn(async move {
            let parent = repo.parent_of(&c);
            let old = match (&parent, e.change) {
                (_, Change::Added) | (None, _) => None,
                (Some(p), _) => repo.file_at(p, &e, true).ok().flatten(),
            };
            let new = if e.change == Change::Deleted { None } else { repo.file_at(&c.id, &e, false).ok().flatten() };
            (parent.map(|p| p.chars().take(8).collect::<String>()), c.short.clone(), old, new)
        });
        cx.spawn_in(window, async move |this, cx| {
            let (p, short, old, new) = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                let (l, r) = (as_text(old), as_text(new));
                let lang = language_for(Some(Path::new(&name)), l.len().max(r.len()));
                let lt = p.unwrap_or_else(|| tr("无", "none").to_string());
                this.open_compare(format!("{name}（{lt}）"), l, format!("{name}（{short}）"), r, lang, window, cx);
            });
        })
        .detach();
    }

    // ---------------------------------------------------------------------
    // History

    /// Source Control → File History / Repository History.
    pub(super) fn open_history(&mut self, file: bool, window: &mut Window, cx: &mut Context<Self>) {
        let path = if file {
            match self.docs.get(self.active).and_then(|d| d.path.clone()) {
                Some(p) => Some(p),
                None => return self.notify_error(tr("先打开一个文件。", "Open a file first."), window, cx),
            }
        } else {
            None
        };
        let repo = match path.as_deref().and_then(Repo::of).or_else(|| self.scm_repo()) {
            Some(r) => r,
            None => return self.notify_error(tr("不在 Git/SVN 仓库中。", "Not in a Git/SVN repository."), window, cx),
        };
        let title = match &path {
            Some(p) => format!("{}{}", tr("历史：", "History: "), file_name(p)),
            None => format!("{}{}", tr("历史：", "History: "), file_name(&repo.root)),
        };
        let panel = HistoryPanel { repo, path, commits: Vec::new(), selected: None, files: Vec::new(), more: true, loading: false, error: None };
        let id = self.panel_tab(title, Panel::History(panel), window, cx);
        self.history_load(id, cx);
    }

    /// One commit in a History tab (from Blame).
    pub(super) fn open_commit(&mut self, repo: Repo, id_or_rev: String, window: &mut Window, cx: &mut Context<Self>) {
        let title = format!("{}{}", tr("提交 ", "Commit "), id_or_rev.chars().take(8).collect::<String>());
        let panel = HistoryPanel { repo: repo.clone(), path: None, commits: Vec::new(), selected: None, files: Vec::new(), more: false, loading: true, error: None };
        let id = self.panel_tab(title, Panel::History(panel), window, cx);
        let task = cx.background_executor().spawn(async move { repo.show(&id_or_rev) });
        cx.spawn(async move |this, cx| {
            let r = task.await;
            let _ = this.update(cx, |this, cx| {
                let Some(ix) = this.doc_ix(id) else { return };
                let Some(Panel::History(p)) = this.docs[ix].panel.as_mut() else { return };
                p.loading = false;
                match r {
                    Ok(Some(c)) => p.commits = vec![c],
                    Ok(None) => p.error = Some(tr("找不到这个提交。", "Commit not found.").into()),
                    Err(e) => p.error = Some(e),
                }
                this.history_select(id, 0, cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn history_load(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(ix) = self.doc_ix(id) else { return };
        let Some(Panel::History(p)) = self.docs[ix].panel.as_mut() else { return };
        if p.loading || !p.more {
            return;
        }
        p.loading = true;
        let (repo, path, skip) = (p.repo.clone(), p.path.clone(), p.commits.len());
        let task = cx.background_executor().spawn(async move { repo.log(path.as_deref(), skip, PAGE) });
        cx.spawn(async move |this, cx| {
            let r = task.await;
            let _ = this.update(cx, |this, cx| {
                let Some(ix) = this.doc_ix(id) else { return };
                let Some(Panel::History(p)) = this.docs[ix].panel.as_mut() else { return };
                p.loading = false;
                let first = p.commits.is_empty();
                match r {
                    Ok(c) => {
                        p.more = c.len() == PAGE;
                        p.commits.extend(c);
                    }
                    Err(e) => {
                        p.more = false;
                        p.error = Some(e);
                    }
                }
                if first && !p.commits.is_empty() {
                    this.history_select(id, 0, cx);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn history_select(&mut self, id: u64, i: usize, cx: &mut Context<Self>) {
        let Some(ix) = self.doc_ix(id) else { return };
        let Some(Panel::History(p)) = self.docs[ix].panel.as_mut() else { return };
        let Some(c) = p.commits.get(i).cloned() else { return };
        p.selected = Some(i);
        p.files.clear();
        let repo = p.repo.clone();
        let task = cx.background_executor().spawn(async move { repo.commit_files(&c) });
        cx.spawn(async move |this, cx| {
            let r = task.await;
            let _ = this.update(cx, |this, cx| {
                let Some(ix) = this.doc_ix(id) else { return };
                let Some(Panel::History(p)) = this.docs[ix].panel.as_mut() else { return };
                if p.selected == Some(i) {
                    p.files = r.unwrap_or_default();
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn render_history(&self, id: u64, p: &HistoryPanel, cx: &mut Context<Self>) -> AnyElement {
        let (muted, sel, hover, border) = (cx.theme().muted_foreground, cx.theme().list_active, cx.theme().list_hover, cx.theme().border);
        let n = p.commits.len() + usize::from(p.more || p.loading);
        let list = uniform_list(
            "history",
            n,
            cx.processor(move |this: &mut Workspace, range: Range<usize>, _window, cx| {
                let Some(ix) = this.doc_ix(id) else { return Vec::new() };
                let Some(Panel::History(p)) = this.docs[ix].panel.as_ref() else { return Vec::new() };
                range
                    .map(|i| {
                        let Some(c) = p.commits.get(i) else {
                            let label = if p.loading { tr("正在加载…", "Loading…") } else { tr("加载更多", "Load More") };
                            return div()
                                .id(("more", i))
                                .h(px(44.))
                                .px_3()
                                .flex()
                                .items_center()
                                .text_sm()
                                .text_color(cx.theme().link)
                                .child(label)
                                .on_click(cx.listener(move |this, _, _, cx| this.history_load(id, cx)))
                                .into_any_element();
                        };
                        let refs = (!c.refs.is_empty()).then(|| {
                            div().px_1().rounded(px(3.)).text_xs().bg(cx.theme().accent).text_color(cx.theme().accent_foreground).child(c.refs.replace("HEAD -> ", ""))
                        });
                        v_flex()
                            .id(("commit", i))
                            .h(px(44.))
                            .px_3()
                            .justify_center()
                            .when(p.selected == Some(i), |d| d.bg(sel))
                            .hover(|s| s.bg(hover))
                            .child(h_flex().gap_1().text_sm().overflow_hidden().whitespace_nowrap().children(refs).child(c.subject.clone()))
                            .child(div().text_xs().text_color(muted).overflow_hidden().whitespace_nowrap().child(format!("{} · {} · {}", c.short, c.author, c.date())))
                            .on_click(cx.listener(move |this, _, _, cx| this.history_select(id, i, cx)))
                            .into_any_element()
                    })
                    .collect()
            }),
        )
        .flex_1();
        let detail = match p.selected.and_then(|i| p.commits.get(i)) {
            None => v_flex().p_4().text_sm().text_color(muted).child(match &p.error {
                Some(e) => e.clone(),
                None if p.loading => tr("正在加载…", "Loading…").to_string(),
                None => tr("没有提交", "No commits").to_string(),
            }),
            Some(c) => {
                let mut d = v_flex()
                    .p_4()
                    .gap_2()
                    .child(div().text_base().font_weight(FontWeight::SEMIBOLD).child(c.subject.clone()))
                    .when(!c.body.is_empty(), |d| d.child(div().text_sm().whitespace_normal().child(c.body.clone())))
                    .child(
                        div()
                            .text_xs()
                            .text_color(muted)
                            .child(format!("{} {}{} · {} · {}", c.author, if c.email.is_empty() { "" } else { "<" }, if c.email.is_empty() { String::new() } else { format!("{}>", c.email) }, c.date(), c.id)),
                    )
                    .child(div().pt_2().text_xs().text_color(muted).child(format!("{} {}", p.files.len(), tr("个文件", "files"))));
                let (repo, commit) = (p.repo.clone(), c.clone());
                for (fi, e) in p.files.iter().enumerate() {
                    let rel = repo.rel(&e.path);
                    let (repo, commit, entry) = (repo.clone(), commit.clone(), e.clone());
                    d = d.child(
                        h_flex()
                            .id(("hfile", fi))
                            .gap_2()
                            .px_1()
                            .text_sm()
                            .hover(|s| s.bg(hover))
                            .child(div().w(px(14.)).text_color(change_color(e.change, cx)).child(e.change.letter()))
                            .child(div().overflow_hidden().whitespace_nowrap().child(rel))
                            .on_click(cx.listener(move |this, _, window, cx| this.history_open_file(repo.clone(), commit.clone(), entry.clone(), window, cx))),
                    );
                }
                d
            }
        };
        h_flex()
            .size_full()
            .child(v_flex().w(relative(0.45)).h_full().border_r_1().border_color(border).child(list))
            .child(div().id("history-detail").flex_1().h_full().overflow_y_scroll().child(detail))
            .into_any_element()
    }

    // ---------------------------------------------------------------------
    // Blame

    /// Source Control → Blame: who last changed every line.
    pub(super) fn open_blame(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.docs.get(self.active).and_then(|d| d.path.clone()) else {
            return self.notify_error(tr("先打开一个文件。", "Open a file first."), window, cx);
        };
        let Some(repo) = Repo::of(&path) else {
            return self.notify_error(tr("这个文件不在 Git/SVN 仓库中。", "This file isn't in a Git/SVN repository."), window, cx);
        };
        let line = self.docs[self.active].editor.read(cx).cursor_position().line as usize;
        let title = format!("{}{}", tr("追溯：", "Blame: "), file_name(&path));
        let panel = BlamePanel { repo: repo.clone(), path: path.clone(), lines: Vec::new(), loading: true, error: None };
        let id = self.panel_tab(title, Panel::Blame(panel), window, cx);
        let task = cx.background_executor().spawn(async move { repo.blame(&path) });
        cx.spawn(async move |this, cx| {
            let r = task.await;
            let _ = this.update(cx, |this, cx| {
                let Some(ix) = this.doc_ix(id) else { return };
                let Some(Panel::Blame(p)) = this.docs[ix].panel.as_mut() else { return };
                p.loading = false;
                match r {
                    Ok(l) => p.lines = l,
                    Err(e) => p.error = Some(e),
                }
                let _ = line;
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn render_blame(&self, id: u64, p: &BlamePanel, cx: &mut Context<Self>) -> AnyElement {
        if p.loading || p.error.is_some() || p.lines.is_empty() {
            let msg = match &p.error {
                Some(e) => e.clone(),
                None if p.loading => tr("正在加载…", "Loading…").to_string(),
                None => tr("文件是空的", "The file is empty").to_string(),
            };
            return div().p_4().text_sm().text_color(cx.theme().muted_foreground).child(msg).into_any_element();
        }
        let mono = cx.theme().mono_font_family.clone();
        let size = px(self.settings.font_size);
        let digits = p.lines.len().to_string().len();
        let list = uniform_list(
            "blame",
            p.lines.len(),
            cx.processor(move |this: &mut Workspace, range: Range<usize>, _window, cx| {
                let Some(ix) = this.doc_ix(id) else { return Vec::new() };
                let Some(Panel::Blame(p)) = this.docs[ix].panel.as_ref() else { return Vec::new() };
                let (muted, hover, border) = (cx.theme().muted_foreground, cx.theme().list_hover, cx.theme().border);
                range
                    .filter_map(|i| p.lines.get(i).map(|l| (i, l)))
                    .map(|(i, l)| {
                        let first = i == 0 || p.lines[i - 1].id != l.id;
                        let who = if !first {
                            String::new()
                        } else if l.rev.is_empty() {
                            tr("未提交", "Not committed").to_string()
                        } else {
                            format!("{} {} {}", l.time.map(scm::ymd).unwrap_or_default(), l.author, l.summary)
                        };
                        let (repo, rev) = (p.repo.clone(), l.id.clone());
                        h_flex()
                            .id(("blame", i))
                            .w_full()
                            .when(first && i > 0, |d| d.border_t_1().border_color(border))
                            .hover(|s| s.bg(hover))
                            .child(
                                div()
                                    .id(("who", i))
                                    .w(px(280.))
                                    .flex_shrink_0()
                                    .px_2()
                                    .text_xs()
                                    .text_color(muted)
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .child(who)
                                    .when(!rev.is_empty(), |d| d.cursor_pointer().on_click(cx.listener(move |this, _, window, cx| this.open_commit(repo.clone(), rev.clone(), window, cx)))),
                            )
                            .child(div().w(px(8. * (digits as f32 + 1.))).flex_shrink_0().text_color(muted).font_family(mono.clone()).text_size(size).child(format!("{:>digits$}", i + 1)))
                            .child(div().pl_2().font_family(mono.clone()).text_size(size).whitespace_nowrap().child(l.text.replace('\t', "    ")))
                            .into_any_element()
                    })
                    .collect()
            }),
        )
        .size_full();
        v_flex()
            .size_full()
            .child(
                div()
                    .px_3()
                    .py_1()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .child(format!("{} · {}", p.path.display(), tr("按磁盘上保存的版本；点左侧查看提交", "as saved on disk; click on the left to see the commit"))),
            )
            .child(list)
            .into_any_element()
    }

    // ---------------------------------------------------------------------
    // Conflicts in the editor

    /// Look for conflict markers shortly after the text changes.
    pub(super) fn schedule_conflict_scan(&mut self, id: u64, now: bool, cx: &mut Context<Self>) {
        let Some(ix) = self.doc_ix(id) else { return };
        if self.docs[ix].panel.is_some() || self.docs[ix].compare.is_some() {
            return;
        }
        if now {
            self.scan_conflicts(id, cx);
            return;
        }
        self.docs[ix].conflicts.task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(std::time::Duration::from_millis(200)).await;
            let _ = this.update(cx, |this, cx| this.scan_conflicts(id, cx));
        }));
    }

    fn scan_conflicts(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(ix) = self.doc_ix(id) else { return };
        let doc = &mut self.docs[ix];
        let text = doc.editor.read(cx).text();
        let blocks = if text.len() > MAX_SCAN { Vec::new() } else { scm::conflicts(&text.to_string()) };
        if blocks == doc.conflicts.blocks {
            return;
        }
        *doc.conflicts.tint.0.borrow_mut() = blocks.clone();
        doc.conflicts.blocks = blocks;
        if doc.conflicts.collection.is_none() && !doc.conflicts.blocks.is_empty() {
            let tint: Rc<dyn LineDecorationProvider> = doc.conflicts.tint.clone();
            doc.conflicts.collection = Some(doc.editor.update(cx, |e, cx| e.create_line_decorations_collection(tint, cx)));
        }
        doc.editor.update(cx, |_, cx| cx.notify());
        cx.notify();
    }

    /// The conflict at the caret, else the next one, else the first.
    fn conflict_here(&self, cx: &App) -> Option<(usize, Conflict)> {
        let doc = self.docs.get(self.active)?;
        let line = doc.editor.read(cx).cursor_position().line as usize;
        let b = &doc.conflicts.blocks;
        b.iter().position(|c| c.start <= line && line <= c.end).or_else(|| b.iter().position(|c| c.start > line)).or(if b.is_empty() { None } else { Some(0) }).map(|i| (i, b[i]))
    }

    fn conflict_keep(&mut self, keep: Keep, window: &mut Window, cx: &mut Context<Self>) {
        let Some((_, c)) = self.conflict_here(cx) else { return };
        let Some(doc) = self.docs.get(self.active) else { return };
        let id = doc.id;
        let editor = doc.editor.clone();
        let text = editor.read(cx).text().to_string();
        let span = scm::line_span(&text, c.start, c.end);
        let with = scm::resolution(&text, &c, keep);
        editor.update(cx, |e, cx| {
            e.set_selected_range(span, cx);
            e.replace(with, window, cx);
        });
        self.scan_conflicts(id, cx);
        if self.docs.get(self.active).is_some_and(|d| !d.conflicts.blocks.is_empty()) {
            self.conflict_step(true, window, cx);
        }
    }

    /// Every conflict of the file resolved one way (one undo step).
    fn conflict_keep_all(&mut self, keep: Keep, window: &mut Window, cx: &mut Context<Self>) {
        let Some(doc) = self.docs.get(self.active) else { return };
        let (Some(first), Some(last)) = (doc.conflicts.blocks.first().copied(), doc.conflicts.blocks.last().copied()) else { return };
        let id = doc.id;
        let editor = doc.editor.clone();
        let text = editor.read(cx).text().to_string();
        let span = scm::line_span(&text, first.start, last.end);
        let with = scm::resolve_all(&text[span.clone()], keep);
        editor.update(cx, |e, cx| {
            e.set_selected_range(span, cx);
            e.replace(with, window, cx);
        });
        self.scan_conflicts(id, cx);
        cx.notify();
    }

    /// The two sides of the conflict at the caret, side by side.
    fn conflict_side_by_side(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((_, c)) = self.conflict_here(cx) else { return };
        let Some(doc) = self.docs.get(self.active) else { return };
        let text = doc.editor.read(cx).text().to_string();
        let label = |line: usize, fallback: &str| -> String {
            let l = text.split('\n').nth(line).unwrap_or_default().trim_end_matches('\r');
            let name = l.get(7..).unwrap_or_default().trim();
            if name.is_empty() { fallback.to_string() } else { format!("{fallback}（{name}）") }
        };
        let (lt, rt) = (label(c.start, tr("当前", "Current")), label(c.end, tr("传入", "Incoming")));
        let lang = language_for(doc.path.as_deref(), text.len());
        let (ours, theirs) = (scm::lines_of(&text, c.ours()), scm::lines_of(&text, c.theirs()));
        self.open_compare(lt, ours, rt, theirs, lang, window, cx);
    }

    /// The AI merges both sides of the conflict at the caret (undoable).
    fn conflict_ai_merge(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((_, c)) = self.conflict_here(cx) else { return };
        let Some(ep) = self.ai_endpoint(window, cx) else { return };
        let Some(doc) = self.docs.get_mut(self.active) else { return };
        let id = doc.id;
        let text = doc.editor.read(cx).text().to_string();
        let block = scm::lines_of(&text, c.start..c.end + 1);
        let name = doc.path.as_ref().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| doc.title());
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let task = cx.background_executor().spawn(async move { mojipad_core::ai::merge_conflict(&ep, &name, &text, &c, &cancel) });
        let start = c.start;
        doc.conflicts.merging = Some((
            start,
            cx.spawn_in(window, async move |this, cx| {
                let r = task.await;
                let _ = this.update_in(cx, |w, window, cx| {
                    let Some(ix) = w.docs.iter().position(|d| d.id == id) else { return };
                    w.docs[ix].conflicts.merging = None;
                    let merged = match r {
                        Ok(m) => m,
                        Err(e) => return w.notify_error(format!("{} {e}", tr("AI 合并失败：", "AI merge failed:")), window, cx),
                    };
                    let editor = w.docs[ix].editor.clone();
                    let now = editor.read(cx).text().to_string();
                    // Where the block is now (the text may have changed meanwhile).
                    let Some(at) = scm::conflicts(&now).into_iter().find(|b| scm::lines_of(&now, b.start..b.end + 1) == block) else {
                        return w.notify_error(tr("冲突在 AI 回复前已经改动，没有替换。", "The conflict changed before the AI answered; nothing replaced."), window, cx);
                    };
                    let span = scm::line_span(&now, at.start, at.end);
                    editor.update(cx, |e, cx| {
                        e.set_selected_range(span, cx);
                        e.replace(merged, window, cx);
                    });
                    w.scan_conflicts(id, cx);
                    window.push_notification(Notification::info(tr("AI 已合并这处冲突，请检查结果（⌘Z 撤销）。", "The AI merged this conflict; check the result (⌘Z undoes it).")), cx);
                    cx.notify();
                });
            }),
        ));
        cx.notify();
    }

    fn conflict_step(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(doc) = self.docs.get(self.active) else { return };
        let b = &doc.conflicts.blocks;
        if b.is_empty() {
            return;
        }
        let line = doc.editor.read(cx).cursor_position().line as usize;
        let target = if forward {
            b.iter().find(|c| c.start > line).unwrap_or(&b[0]).start
        } else {
            b.iter().rev().find(|c| c.end < line).unwrap_or(b.last().unwrap()).start
        };
        let editor = doc.editor.clone();
        editor.update(cx, |e, cx| e.set_cursor_position(Position::new(target as u32, 0), window, cx));
        cx.notify();
    }

    /// The bar over a document with merge conflicts.
    pub(super) fn render_conflict_bar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let doc = self.docs.get(self.active)?;
        if doc.panel.is_some() || doc.compare.is_some() {
            return None;
        }
        let path = doc.path.clone();
        let conflicted = path.as_ref().is_some_and(|p| self.scm.state.as_ref().is_some_and(|s| s.conflicts.iter().any(|e| &e.path == p)));
        let n = doc.conflicts.blocks.len();
        if n == 0 && !conflicted {
            return None;
        }
        let at = self.conflict_here(cx).map_or(0, |(i, _)| i + 1);
        let merging = doc.conflicts.merging.as_ref().is_some_and(|(l, _)| self.conflict_here(cx).is_some_and(|(_, c)| c.start == *l));
        let btn = |id: &'static str, label: &'static str| Button::new(id).xsmall().label(label);
        let mut bar = h_flex()
            .px_3()
            .py_1()
            .gap_2()
            .text_sm()
            .bg(cx.theme().warning.opacity(0.15))
            .border_b_1()
            .border_color(cx.theme().border);
        if n > 0 {
            bar = bar
                .child(div().font_weight(FontWeight::SEMIBOLD).child(format!("{} {at}/{n}", tr("合并冲突", "Merge conflict"))))
                .child(btn("keep-ours", tr("保留当前", "Keep Current")).tooltip(tr("当前分支的版本（绿色）", "Your branch's version (green)")).on_click(cx.listener(|this, _, w, cx| this.conflict_keep(Keep::Ours, w, cx))))
                .child(btn("keep-theirs", tr("保留传入", "Keep Incoming")).tooltip(tr("合并进来的版本（蓝色）", "The incoming version (blue)")).on_click(cx.listener(|this, _, w, cx| this.conflict_keep(Keep::Theirs, w, cx))))
                .child(btn("keep-both", tr("保留两者", "Keep Both")).on_click(cx.listener(|this, _, w, cx| this.conflict_keep(Keep::Both, w, cx))))
                .child(
                    btn("conflict-ai", tr("AI 合并", "AI Merge"))
                        .tooltip(tr("让 AI 把两边的修改合在一起（用你的 API Key）", "Let the AI combine both sides (uses your API key)"))
                        .loading(merging)
                        .on_click(cx.listener(|this, _, w, cx| this.conflict_ai_merge(w, cx))),
                )
                .child(btn("conflict-compare", tr("并排比较", "Side by Side")).on_click(cx.listener(|this, _, w, cx| this.conflict_side_by_side(w, cx))))
                .child(Button::new("conflict-prev").ghost().xsmall().label("↑").tooltip(tr("上一处冲突", "Previous conflict")).on_click(cx.listener(|this, _, w, cx| this.conflict_step(false, w, cx))))
                .child(Button::new("conflict-next").ghost().xsmall().label("↓").tooltip(tr("下一处冲突", "Next conflict")).on_click(cx.listener(|this, _, w, cx| this.conflict_step(true, w, cx))))
                .when(n > 1, |bar| {
                    bar.child(Button::new("conflict-all-ours").ghost().xsmall().label(tr("全部保留当前", "All Current")).on_click(cx.listener(|this, _, w, cx| this.conflict_keep_all(Keep::Ours, w, cx))))
                        .child(Button::new("conflict-all-theirs").ghost().xsmall().label(tr("全部保留传入", "All Incoming")).on_click(cx.listener(|this, _, w, cx| this.conflict_keep_all(Keep::Theirs, w, cx))))
                });
        } else {
            bar = bar.child(div().child(tr("冲突都已处理。", "All conflicts are handled.")));
        }
        if conflicted && let Some(p) = path {
            bar = bar.child(div().flex_1()).child(
                Button::new("mark-resolved")
                    .xsmall()
                    .primary()
                    .label(tr("保存并标记为已解决", "Save and Mark Resolved"))
                    .on_click(cx.listener(move |this, _, w, cx| this.scm_resolved(vec![p.clone()], w, cx))),
            );
        }
        Some(bar.into_any_element())
    }

    // ---------------------------------------------------------------------
    // Reverting one change

    /// Put back the last committed version of the change at the caret
    /// (undoable).
    pub(super) fn revert_change(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(doc) = self.docs.get(self.active) else { return };
        let Some(base) = doc.vcs.as_ref().and_then(|v| v.base.clone()) else {
            return self.notify_error(tr("这个文件没有已提交的版本可比较。", "This file has no committed version to go back to."), window, cx);
        };
        let editor = doc.editor.clone();
        let text = editor.read(cx).text().to_string();
        let line = editor.read(cx).cursor_position().line as usize;
        let hunks = diff::line_hunks(&base, &text);
        let Some(h) = hunks.iter().find(|h| h.new.contains(&line) || (h.new.is_empty() && h.new.start == line)).or_else(|| hunks.iter().find(|h| h.new.is_empty() && h.new.start == line + 1)) else {
            return self.notify_error(tr("光标处没有修改。", "There's no change at the caret."), window, cx);
        };
        let base_lines: Vec<&str> = base.split_inclusive('\n').collect();
        let mut with: String = base_lines.get(h.old.clone()).map(|l| l.concat()).unwrap_or_default();
        let span = if h.new.is_empty() {
            let at = scm::line_span(&text, h.new.start, h.new.start).start;
            at..at
        } else {
            scm::line_span(&text, h.new.start, h.new.end - 1)
        };
        // At the end of a file without a final newline.
        if span.end == text.len() && !text.ends_with('\n') && with.ends_with('\n') && !span.is_empty() {
            with.pop();
        }
        if span.start == text.len() && !text.is_empty() && !text.ends_with('\n') && !with.is_empty() {
            with = format!("\n{}", with.trim_end_matches('\n'));
        }
        editor.update(cx, |e, cx| {
            e.set_selected_range(span, cx);
            e.replace(with, window, cx);
        });
    }

    // ---------------------------------------------------------------------
    // The sidebar view

    pub(super) fn render_scm(&self, cx: &mut Context<Self>) -> AnyElement {
        let (muted, hover) = (cx.theme().muted_foreground, cx.theme().list_hover);
        let Some(repo) = &self.scm.repo else {
            return v_flex()
                .p_3()
                .gap_2()
                .text_sm()
                .text_color(muted)
                .child(tr("这个文件夹不在 Git 或 SVN 仓库中。", "This folder isn't in a Git or SVN repository."))
                .child(Button::new("git-init").small().label(tr("初始化 Git 仓库", "Initialize Git Repository")).on_click(cx.listener(|this, _, window, cx| {
                    let Some(root) = this.sidebar.root.clone() else { return };
                    let repo = Repo { kind: Kind::Git, root: root.clone() };
                    this.scm_run(tr("正在初始化…", "Initializing…"), repo, move |_| scm::init(&root).map(|_| String::new()), |_, _, _| {}, window, cx);
                })))
                .into_any_element();
        };
        let git = repo.kind == Kind::Git;
        let st = self.scm.state.as_ref();
        let view = cx.entity();

        // Branch and sync.
        let branch_label = match st {
            Some(s) if s.detached => tr("（分离的 HEAD）", "(detached HEAD)").to_string(),
            Some(s) => s.branch.clone().unwrap_or_else(|| repo.kind.name().to_string()),
            None => repo.kind.name().to_string(),
        };
        let ahead_behind = st.filter(|s| s.ahead + s.behind > 0).map(|s| format!("  ↑{} ↓{}", s.ahead, s.behind)).unwrap_or_default();
        let branches = self.scm.branches.clone();
        let branch_btn = Button::new("scm-branch")
            .ghost()
            .xsmall()
            .label(format!("⎇ {branch_label}{ahead_behind}"))
            .tooltip(if git { tr("切换分支、同步", "Switch branch, sync") } else { tr("同步", "Sync") })
            .dropdown_menu_with_anchor(Anchor::TopLeft, move |menu: PopupMenu, window, _| {
                let mut menu = menu;
                if git {
                    let (local, remote): (Vec<&Branch>, Vec<&Branch>) = branches.iter().partition(|b| !b.remote);
                    menu = menu.label(tr("分支", "Branches"));
                    for b in local {
                        let b2 = b.clone();
                        menu = menu.item(PopupMenuItem::new(b.name.clone()).checked(b.current).on_click(window.listener_for(&view, move |this, _, w, cx| this.scm_switch(b2.clone(), w, cx))));
                    }
                    if !remote.is_empty() {
                        menu = menu.separator().label(tr("远程分支", "Remote Branches"));
                        for b in remote.into_iter().take(50) {
                            let b2 = b.clone();
                            menu = menu.item(PopupMenuItem::new(b.name.clone()).on_click(window.listener_for(&view, move |this, _, w, cx| this.scm_switch(b2.clone(), w, cx))));
                        }
                    }
                    menu = menu
                        .item(PopupMenuItem::new(tr("新建分支…", "New Branch…")).on_click(window.listener_for(&view, |this, _, w, cx| this.scm_new_branch(w, cx))))
                        .separator()
                        .item(PopupMenuItem::new(tr("获取", "Fetch")).on_click(window.listener_for(&view, |this, _, w, cx| this.scm_fetch(w, cx))))
                        .item(PopupMenuItem::new(tr("拉取", "Pull")).on_click(window.listener_for(&view, |this, _, w, cx| this.scm_pull(w, cx))))
                        .item(PopupMenuItem::new(tr("推送", "Push")).on_click(window.listener_for(&view, |this, _, w, cx| this.scm_push(w, cx))))
                        .separator()
                        .item(PopupMenuItem::new(tr("储藏全部修改", "Stash All Changes")).on_click(window.listener_for(&view, |this, _, w, cx| this.scm_stash(w, cx))));
                } else {
                    menu = menu.item(PopupMenuItem::new(tr("更新（svn update）", "Update (svn update)")).on_click(window.listener_for(&view, |this, _, w, cx| this.scm_pull(w, cx))));
                }
                menu.separator().item(PopupMenuItem::new(tr("仓库历史", "Repository History")).on_click(window.listener_for(&view, |this, _, w, cx| this.open_history(false, w, cx))))
            });
        let sync = git.then(|| {
            h_flex()
                .child(Button::new("scm-pull").ghost().xsmall().label("↓").tooltip(tr("拉取", "Pull")).on_click(cx.listener(|this, _, w, cx| this.scm_pull(w, cx))))
                .child(Button::new("scm-push").ghost().xsmall().label("↑").tooltip(tr("推送", "Push")).on_click(cx.listener(|this, _, w, cx| this.scm_push(w, cx))))
                .child(Button::new("scm-pr").ghost().xsmall().label("PR").tooltip(tr("创建 Pull Request…（GitHub）", "Create Pull Request… (GitHub)")).on_click(cx.listener(|this, _, w, cx| this.open_pr_dialog(w, cx))))
        });
        let top = h_flex()
            .px_1()
            .gap_1()
            .child(branch_btn)
            .child(div().flex_1())
            .children(sync)
            .child(Button::new("scm-refresh").ghost().xsmall().label("⟳").tooltip(tr("刷新", "Refresh")).on_click(cx.listener(|this, _, _, cx| this.scm_refresh(cx))));

        // An operation stopped at conflicts.
        let op_bar = st.and_then(|s| s.operation).map(|op| {
            let what = match op {
                Operation::Merge => tr("正在合并", "Merging"),
                Operation::Rebase => tr("正在变基", "Rebasing"),
                Operation::CherryPick => tr("正在挑选提交", "Cherry-picking"),
                Operation::Revert => tr("正在还原提交", "Reverting"),
            };
            v_flex()
                .mx_2()
                .p_2()
                .gap_1()
                .rounded(px(4.))
                .bg(cx.theme().warning.opacity(0.15))
                .text_xs()
                .child(format!("{what}{}", tr("：解决冲突后继续", ": resolve the conflicts, then continue")))
                .child(
                    h_flex()
                        .gap_1()
                        .child(Button::new("op-continue").xsmall().primary().label(tr("继续", "Continue")).on_click(cx.listener(move |this, _, w, cx| this.scm_continue(op, w, cx))))
                        .child(Button::new("op-abort").xsmall().label(tr("中止", "Abort")).on_click(cx.listener(move |this, _, w, cx| this.scm_abort(op, w, cx)))),
                )
        });

        // Commit box.
        let staged = st.is_some_and(|s| !s.staged.is_empty());
        let commit_label = if !git {
            tr("提交", "Commit")
        } else if self.scm.amend {
            tr("修改上次提交", "Amend")
        } else if staged {
            tr("提交", "Commit")
        } else {
            tr("提交全部", "Commit All")
        };
        let amend = self.scm.amend;
        let writing = self.ai.commit.is_some();
        let commit = v_flex()
            .px_2()
            .gap_1()
            .child(Textarea::new(&self.scm.message).text_sm())
            .child(
                h_flex()
                    .gap_2()
                    .child(Button::new("scm-commit").primary().small().flex_1().label(commit_label).on_click(cx.listener(|this, _, w, cx| this.scm_commit(w, cx))))
                    .child(
                        Button::new("scm-ai")
                            .small()
                            .ghost()
                            .label(if writing { tr("停止", "Stop") } else { "✨" })
                            .tooltip(if writing { tr("停止生成", "Stop writing") } else { tr("用 AI 写提交说明", "Write the message with AI") })
                            .on_click(cx.listener(|this, _, w, cx| this.scm_ai_message(w, cx))),
                    )
                    .when(git, |d| {
                        d.child(Checkbox::new("scm-amend").label(tr("修改上次", "Amend")).checked(amend).small().on_click(cx.listener(|this, _, w, cx| this.scm_toggle_amend(w, cx))))
                    }),
            );

        let status = match (&self.scm.busy, &self.scm.error) {
            (Some(b), _) => Some(div().px_3().text_xs().text_color(cx.theme().primary).child(b.clone())),
            (_, Some(e)) => Some(div().px_3().text_xs().text_color(cx.theme().danger).child(e.clone())),
            _ if st.is_some_and(|s| self.scm.count() == 0 && s.has_head) && self.scm.stashes.is_empty() => {
                Some(div().px_3().pt_2().text_xs().text_color(muted).child(tr("没有修改", "No changes")))
            }
            _ => None,
        };

        let list = uniform_list(
            "scm",
            self.scm.rows.len(),
            cx.processor(move |this: &mut Workspace, range: Range<usize>, _window, cx| {
                range.filter_map(|i| this.scm.rows.get(i).copied().map(|r| (i, r))).map(|(i, r)| this.render_scm_row(i, r, git, cx)).collect()
            }),
        )
        .flex_1();

        let _ = hover;
        v_flex()
            .size_full()
            .gap_2()
            .pt_1()
            .child(top)
            .children(op_bar)
            .child(commit)
            .children(status)
            .child(list)
            .into_any_element()
    }

    fn render_scm_row(&self, i: usize, r: Row, git: bool, cx: &mut Context<Self>) -> AnyElement {
        let (muted, hover) = (cx.theme().muted_foreground, cx.theme().list_hover);
        let small = |id: (&'static str, usize), label: &'static str, tip: &'static str| Button::new(id).ghost().xsmall().label(label).tooltip(tip);
        match r {
            Row::Head(g, n) => {
                let open = !self.scm.collapsed.contains(&g);
                let entries: Vec<Entry> = self.scm.entries(g).to_vec();
                let mut actions = h_flex().gap_0p5().invisible().group_hover("scm-head", |s| s.visible());
                match g {
                    Group::Staged => {
                        let e = entries.clone();
                        actions = actions.child(small(("unstage-all", i), "−", tr("全部取消暂存", "Unstage All")).on_click(cx.listener(move |this, _, w, cx| this.scm_unstage(e.clone(), w, cx))));
                    }
                    Group::Changes | Group::Untracked => {
                        let (e1, e2) = (entries.clone(), entries.clone());
                        actions = actions
                            .child(small(("discard-all", i), "↶", tr("全部放弃", "Discard All")).on_click(cx.listener(move |this, _, w, cx| this.scm_discard(e1.clone(), w, cx))))
                            .when(git || g == Group::Untracked, |a| {
                                a.child(small(("stage-all", i), "+", if git { tr("全部暂存", "Stage All") } else { tr("全部加入版本控制", "Add All") }).on_click(cx.listener(move |this, _, w, cx| this.scm_stage(e2.clone(), w, cx))))
                            });
                    }
                    Group::Conflicts => {
                        let paths: Vec<PathBuf> = entries.iter().map(|e| e.path.clone()).collect();
                        actions = actions.child(small(("resolve-all", i), "✓", tr("全部标记为已解决", "Mark All Resolved")).on_click(cx.listener(move |this, _, w, cx| this.scm_resolved(paths.clone(), w, cx))));
                    }
                    Group::Stashes => {}
                }
                h_flex()
                    .id(("scm-head", i))
                    .group("scm-head")
                    .w_full()
                    .h(px(24.))
                    .px_2()
                    .gap_1()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .hover(|s| s.bg(hover))
                    .child(div().w(px(10.)).text_color(muted).child(if open { "▾" } else { "▸" }))
                    .child(div().flex_1().child(format!("{}  {n}", group_title(g).to_uppercase())))
                    .child(actions)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !this.scm.collapsed.remove(&g) {
                            this.scm.collapsed.insert(g);
                        }
                        this.scm.rebuild();
                        cx.notify();
                    }))
                    .into_any_element()
            }
            Row::File(g, fi) => {
                let Some(e) = self.scm.entries(g).get(fi).cloned() else { return div().into_any_element() };
                let root = self.scm.repo.as_ref().map(|r| r.root.clone()).unwrap_or_default();
                let rel = e.path.strip_prefix(&root).unwrap_or(&e.path);
                let dir = rel.parent().map(|d| d.display().to_string()).unwrap_or_default();
                let name = file_name(&e.path);
                let color = change_color(e.change, cx);
                let mut actions = h_flex().gap_0p5().invisible().group_hover("scm-file", |s| s.visible());
                let (e1, e2, e3) = (e.clone(), e.clone(), e.clone());
                match g {
                    Group::Staged => {
                        actions = actions.child(small(("unstage", i), "−", tr("取消暂存", "Unstage")).on_click(cx.listener(move |this, _, w, cx| this.scm_unstage(vec![e1.clone()], w, cx))));
                    }
                    Group::Changes | Group::Untracked => {
                        actions = actions
                            .child(small(("open", i), "↗", tr("打开文件", "Open File")).on_click(cx.listener(move |this, _, w, cx| this.open_path(e3.path.clone(), w, cx))))
                            .child(small(("discard", i), "↶", tr("放弃修改", "Discard Changes")).on_click(cx.listener(move |this, _, w, cx| this.scm_discard(vec![e1.clone()], w, cx))))
                            .when(git || g == Group::Untracked, |a| {
                                a.child(small(("stage", i), "+", if git { tr("暂存", "Stage") } else { tr("加入版本控制", "Add") }).on_click(cx.listener(move |this, _, w, cx| this.scm_stage(vec![e2.clone()], w, cx))))
                            });
                    }
                    Group::Conflicts => {
                        let p = e.path.clone();
                        actions = actions.child(small(("resolve", i), "✓", tr("标记为已解决", "Mark Resolved")).on_click(cx.listener(move |this, _, w, cx| this.scm_resolved(vec![p.clone()], w, cx))));
                    }
                    Group::Stashes => {}
                }
                let open = e.clone();
                h_flex()
                    .id(("scm-file", i))
                    .group("scm-file")
                    .w_full()
                    .h(px(24.))
                    .pl(px(22.))
                    .pr_1()
                    .gap_1()
                    .text_sm()
                    .hover(|s| s.bg(hover))
                    .child(div().flex_shrink_0().text_color(if e.change == Change::Deleted { muted } else { cx.theme().foreground }).when(e.change == Change::Deleted, |d| d.line_through()).child(name))
                    .child(div().flex_1().min_w_0().overflow_hidden().whitespace_nowrap().text_xs().text_color(muted).child(dir))
                    .child(actions)
                    .child(div().w(px(12.)).flex_shrink_0().text_xs().font_weight(FontWeight::BOLD).text_color(color).child(e.change.letter()))
                    .on_click(cx.listener(move |this, _, w, cx| this.scm_open(g, open.clone(), w, cx)))
                    .into_any_element()
            }
            Row::Stash(si) => {
                let Some(s) = self.scm.stashes.get(si).cloned() else { return div().into_any_element() };
                let ix = s.index;
                h_flex()
                    .id(("scm-stash", i))
                    .group("scm-file")
                    .w_full()
                    .h(px(24.))
                    .pl(px(22.))
                    .pr_1()
                    .gap_1()
                    .text_sm()
                    .hover(|st| st.bg(hover))
                    .child(div().flex_1().min_w_0().overflow_hidden().whitespace_nowrap().child(stash_name(&s.message)))
                    .child(
                        h_flex()
                            .gap_0p5()
                            .invisible()
                            .group_hover("scm-file", |st| st.visible())
                            .child(small(("stash-apply", i), "↧", tr("应用（保留储藏）", "Apply (keep stash)")).on_click(cx.listener(move |this, _, w, cx| this.scm_stash_apply(ix, false, w, cx))))
                            .child(small(("stash-pop", i), "⇣", tr("恢复并删除储藏", "Pop (apply and drop)")).on_click(cx.listener(move |this, _, w, cx| this.scm_stash_apply(ix, true, w, cx))))
                            .child(small(("stash-drop", i), "✕", tr("删除储藏", "Drop")).on_click(cx.listener(move |this, _, w, cx| this.scm_stash_drop(ix, w, cx)))),
                    )
                    .child(div().text_xs().text_color(muted).child(scm::ymd(s.time)))
                    .into_any_element()
            }
        }
    }

    /// The Source Control view's state, for tests: (branch, staged,
    /// changes, untracked, conflicts) file names.
    pub fn source_control_summary(&self) -> Option<ScmSummary> {
        let st = self.scm.state.as_ref()?;
        let names = |v: &[Entry]| v.iter().map(|e| file_name(&e.path)).collect::<Vec<_>>();
        Some((st.branch.clone(), names(&st.staged), names(&st.changes), names(&st.untracked), names(&st.conflicts)))
    }

    /// Read the repository's state again (tests; the app does it on focus,
    /// save and after commands).
    pub fn refresh_source_control(&mut self, cx: &mut Context<Self>) {
        self.scm_refresh(cx);
    }

    /// Set the commit message (tests).
    pub fn set_commit_message(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let m = self.scm.message.clone();
        m.update(cx, |i, cx| i.set_value(text.to_string(), window, cx));
    }

    /// Stage every change (tests; as "Stage All" does).
    pub fn stage_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let e: Vec<Entry> = self.scm.entries(Group::Changes).iter().chain(self.scm.entries(Group::Untracked)).cloned().collect();
        self.scm_stage(e, window, cx);
    }

    /// Source Control is busy with a command (tests).
    pub fn source_control_busy(&self) -> bool {
        self.scm.busy.is_some() || self.scm.loading
    }

    /// Commit (tests; as the Commit button does).
    pub fn commit_now(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.scm_commit(window, cx);
    }

    /// Keep one side of the conflict at the caret (tests).
    pub fn keep_conflict_side(&mut self, ours: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.conflict_keep(if ours { Keep::Ours } else { Keep::Theirs }, window, cx);
    }

    /// Resolve every conflict one way (tests).
    pub fn keep_all_conflicts(&mut self, ours: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.conflict_keep_all(if ours { Keep::Ours } else { Keep::Theirs }, window, cx);
    }

    /// AI-merge the conflict at the caret (tests).
    pub fn ai_merge_conflict(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.conflict_ai_merge(window, cx);
    }

    /// Switch to tab `ix` (tests).
    pub fn activate_tab(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.activate(ix, window, cx);
    }

    /// Show the conflict at the caret side by side (tests).
    pub fn compare_conflict(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.conflict_side_by_side(window, cx);
    }

    /// Number of conflict blocks in the active document (tests).
    pub fn conflict_count(&self) -> usize {
        self.docs.get(self.active).map_or(0, |d| d.conflicts.blocks.len())
    }

    /// Revert the change at the caret (tests).
    pub fn revert_change_at_caret(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.revert_change(window, cx);
    }

    /// Put the caret on a line of the active document (tests).
    pub fn set_caret_line(&mut self, line: u32, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(d) = self.docs.get(self.active) {
            let e: Entity<EditorState> = d.editor.clone();
            e.update(cx, |e, cx| e.set_cursor_position(Position::new(line, 0), window, cx));
        }
    }
}
