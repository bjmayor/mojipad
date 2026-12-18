//! Open Folder: a file tree in a sidebar, and Quick Open (⌘P) over the
//! folder's files.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use gpui_kit::component::{
    ActiveTheme, IconName, Sizable,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Input, InputEvent, InputState},
    menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenu, PopupMenuItem},
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use mojipad_core::tree::{self, DirEntry};
use mojipad_core::{folder, fuzzy};

mod groups;
use groups::{Group, Item};

use super::Workspace;
use crate::i18n::tr;

/// What the sidebar shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum SideView {
    #[default]
    Files,
    /// A book's chapters (folders with `novel.toml`).
    Chapters,
    Scm,
    Timeline,
    Problems,
    Projects,
    Outline,
}

impl SideView {
    fn tabs(book: bool) -> impl Iterator<Item = (Self, &'static str, &'static str)> {
        [
            (Self::Chapters, "side-chapters", tr("章节", "Chapters")),
            (Self::Files, "side-files", tr("文件", "Files")),
            (Self::Scm, "side-scm", tr("版本控制", "Source Control")),
            (Self::Timeline, "side-timeline", tr("时间线", "Timeline")),
            (Self::Problems, "side-problems", tr("问题", "Problems")),
            (Self::Projects, "side-projects", tr("项目", "Projects")),
            (Self::Outline, "side-outline", tr("结构", "Outline")),
        ].into_iter().filter(move |(v, _, _)| book || *v != Self::Chapters)
    }
}

#[derive(Default)]
pub(super) struct Sidebar {
    pub(super) root: Option<PathBuf>,
    pub(super) view: SideView,
    pub(super) expanded: BTreeSet<PathBuf>,
    pub(super) hidden: bool,
    cache: HashMap<PathBuf, Vec<DirEntry>>,
    rows: Vec<Row>,
    projects: Option<ProjectPanel>,
}

#[derive(Clone)]
struct Row {
    entry: DirEntry,
    depth: usize,
    open: bool,
}

/// Where a Quick Open entry leads.
#[derive(Clone, Debug)]
pub(super) enum QuickTarget {
    File(PathBuf),
    /// A place in a file: 0-based line, column and length in characters.
    Loc { path: PathBuf, line: usize, col: usize, len: usize },
    /// A place in the active document (which may be unsaved).
    Here { line: usize, col: usize, len: usize },
    /// A command of the command palette, by index.
    Command(usize),
    /// A project folder (Switch Project).
    Project(PathBuf),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum QuickMode {
    Files,
    /// Symbols, definition candidates …: a name and a detail line.
    List,
}

pub(super) struct QuickOpen {
    pub(super) open: bool,
    input: Entity<InputState>,
    mode: QuickMode,
    /// Showing the project switcher.
    pub(super) projects: bool,
    targets: Vec<QuickTarget>,
    /// What the query is matched against.
    labels: Vec<String>,
    details: Vec<String>,
    results: Vec<(usize, Vec<usize>)>,
    selected: usize,
    project_scroll: ScrollHandle,
    loading: bool,
    /// The command palette's actions (`QuickTarget::Command` indexes them).
    commands: Vec<Box<dyn Action>>,
    _task: Option<Task<()>>,
    _sub: Subscription,
}

/// Quick Open shows this many matches.
const QUICK_LIMIT: usize = 300;
/// …from at most this many files.
const QUICK_MAX_FILES: usize = 100_000;

impl QuickOpen {
    pub(super) fn new(window: &mut Window, cx: &mut Context<Workspace>) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(tr("输入文件名查找…", "Type a file name…")));
        let sub = cx.subscribe_in(&input, window, |this, _, ev: &InputEvent, window, cx| match ev {
            InputEvent::Change => {
                // ">" in Go to File: the commands, as in VS Code.
                let q = this.quick.input.read(cx).value().to_string();
                if this.quick.mode == QuickMode::Files && q.starts_with('>') {
                    this.open_command_palette(window, cx);
                    let input = this.quick.input.clone();
                    input.update(cx, |i, cx| i.set_value(q[1..].to_string(), window, cx));
                }
                this.quick_filter(cx)
            }
            InputEvent::PressEnter { .. } => this.quick_accept(window, cx),
            InputEvent::Blur => {
                // Clicking elsewhere dismisses it (unless on a result).
                if this.quick.open && !this.quick_hovered {
                    this.close_quick_open(window, cx);
                }
            }
            _ => {}
        });
        Self {
            open: false,
            input,
            mode: QuickMode::Files,
            projects: false,
            targets: Vec::new(),
            labels: Vec::new(),
            details: Vec::new(),
            results: Vec::new(),
            selected: 0,
            project_scroll: ScrollHandle::new(),
            loading: false,
            commands: Vec::new(),
            _task: None,
            _sub: sub,
        }
    }
}

fn folder_name(d: &Path) -> String {
    d.file_name().map_or_else(|| d.display().to_string(), |n| n.to_string_lossy().into_owned())
}

fn label(root: Option<&Path>, p: &Path) -> String {
    let rel = root.and_then(|r| p.strip_prefix(r).ok()).unwrap_or(p);
    rel.to_string_lossy().replace('\\', "/")
}

struct ProjectPanel {
    input: Entity<InputState>,
    _sub: Subscription,
    rows: Vec<(String, String, QuickTarget)>,
    items: Vec<Item>,
    count: usize,
    expanded: BTreeSet<Group>,
    roots: HashMap<PathBuf, PathBuf>,
    status: HashMap<PathBuf, String>,
    agents: HashMap<PathBuf, String>,
    scan: Option<Task<()>>,
    probes: HashMap<PathBuf, Task<()>>,
    scroll: ListState,
}

impl ProjectPanel {
    fn filter(&mut self, cx: &App) {
        let query = self.input.read(cx).value();
        let top = self.scroll.logical_scroll_top();
        self.items = if query.trim().is_empty() {
            self.count = self.rows.len();
            groups::grouped(&self.rows, &self.roots, &self.expanded)
        } else {
            let mut names = fuzzy::rank(&query, self.rows.iter().map(|r| r.0.as_str()), self.rows.len());
            append_details(&mut names, &query, self.rows.iter().map(|r| r.1.as_str()), self.rows.len());
            self.count = names.len();
            names.into_iter().map(|(i, _)| Item::Project(i)).collect()
        };
        self.scroll.reset(self.items.len());
        self.scroll.scroll_to(top);
    }
}

// Path and tag matches follow name matches and have no name highlights.
fn append_details<'a>(matches: &mut Vec<(usize, Vec<usize>)>, query: &str, details: impl Iterator<Item = &'a str>, limit: usize) {
    if matches.len() >= limit {
        return;
    }
    let named: BTreeSet<_> = matches.iter().map(|(i, _)| *i).collect();
    let needle = query.trim().to_lowercase();
    for (i, detail) in details.enumerate() {
        if !named.contains(&i) && detail.to_lowercase().contains(&needle) {
            matches.push((i, Vec::new()));
            if matches.len() == limit {
                break;
            }
        }
    }
}

impl Workspace {
    fn show_project_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.import_vscode_projects_once(window, cx);
        self.saved.borrow_mut().reload();
        self.scan_git_projects(cx);
        if self.sidebar.projects.is_none() {
            let input = cx.new(|cx| InputState::new(window, cx).placeholder(tr("搜索名称、路径或 #标签", "Name, path or #tag")));
            let sub = cx.subscribe(&input, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) && let Some(panel) = &mut this.sidebar.projects {
                    panel.filter(cx);
                    panel.scroll.scroll_to_reveal_item(0);
                    cx.notify();
                }
            });
            self.sidebar.projects = Some(ProjectPanel {
                input, _sub: sub, rows: Vec::new(), items: Vec::new(), count: 0,
                expanded: BTreeSet::new(), roots: HashMap::new(), status: HashMap::new(), agents: HashMap::new(),
                scan: None, probes: HashMap::new(), scroll: ListState::new(0, ListAlignment::Top, px(100.)),
            });
        }
        self.refresh_project_panel(cx);
        if let Some(panel) = &self.sidebar.projects {
            panel.input.update(cx, |input, cx| input.focus(window, cx));
        }
    }

    fn refresh_project_panel(&mut self, cx: &mut Context<Self>) {
        if self.sidebar.view != SideView::Projects {
            return;
        }
        let rows = self.project_items(cx);
        let paths: Vec<_> = rows.iter().filter_map(|(_, _, target)| match target {
            QuickTarget::Project(p) => Some(p.clone()),
            _ => None,
        }).chain(self.sidebar.root.clone()).collect();
        let mut agents = HashMap::new();
        self.project_agent_labels(&mut agents, cx);
        for other in crate::windows::workspaces(cx) {
            if other.entity_id() != cx.entity_id() {
                other.read(cx).project_agent_labels(&mut agents, cx);
            }
        }
        let Some(panel) = &mut self.sidebar.projects else { return };
        panel.agents = agents;
        panel.rows = rows;
        panel.filter(cx);
        cx.notify();
        let task = cx.background_executor().spawn(async move { groups::worktrees(paths) });
        panel.scan = Some(cx.spawn(async move |this, cx| {
            let roots = task.await;
            let _ = this.update(cx, |w, cx| {
                let Some(panel) = &mut w.sidebar.projects else { return };
                panel.roots = roots;
                panel.filter(cx);
                let expanded = panel.expanded.clone();
                for group in expanded {
                    if let Group::Worktrees(root) = group {
                        w.check_worktrees(root, cx);
                    }
                }
                cx.notify();
            });
        }));
    }

    fn project_agent_labels(&self, labels: &mut HashMap<PathBuf, String>, cx: &App) {
        for terminal in &self.terms.views {
            let terminal = terminal.read(cx);
            if let Some(dir) = &terminal.session.cwd
                && matches!(terminal.name.as_str(), "Claude Code" | "Codex")
            {
                labels.insert(dir.clone(), format!("{} {}", terminal.name, tr("终端", "terminal")));
            }
        }
        if self.chat.busy && let Some(root) = &self.sidebar.root {
            labels.insert(root.clone(), tr("AI 处理中", "AI busy").into());
        }
    }

    // Only inspect changes for worktrees the user expands. Never run git
    // status across the entire collection when opening the sidebar.
    fn check_worktrees(&mut self, root: PathBuf, cx: &mut Context<Self>) {
        let Some(panel) = &mut self.sidebar.projects else { return };
        let paths: Vec<_> = panel.rows.iter().filter_map(|(_, _, target)| match target {
            QuickTarget::Project(dir) if panel.roots.get(dir) == Some(&root) => Some(dir.clone()),
            _ => None,
        }).collect();
        for path in &paths {
            panel.status.insert(path.clone(), tr("正在读取 Git 状态…", "Checking Git status…").to_string());
        }
        let key = root.clone();
        panel.probes.insert(key, cx.spawn(async move |this, cx| {
            for path in paths {
                let dir = path.clone();
                let summary = cx.background_executor().spawn(async move {
                    let state = mojipad_core::scm::Repo::of(&dir)?.state().ok()?;
                    Some((state.branch.clone()?, state.marks().len()))
                }).await;
                let _ = this.update(cx, |w, cx| {
                    if let Some(panel) = &mut w.sidebar.projects && panel.roots.get(&path) == Some(&root) {
                        let label = match summary {
                            Some((branch, 0)) => format!("{branch} · {}", tr("无改动", "Clean")),
                            Some((branch, n)) => format!("{branch} · {n} {}", tr("处改动", "changed")),
                            None => tr("无法获取 Git 状态", "Git status unavailable").to_string(),
                        };
                        panel.status.insert(path, label);
                        cx.notify();
                    }
                });
            }
        }));
    }

    fn toggle_project_group(&mut self, group: Group, cx: &mut Context<Self>) {
        let Some(panel) = &mut self.sidebar.projects else { return };
        let expanding = panel.expanded.insert(group.clone());
        if !expanding {
            panel.expanded.remove(&group);
        }
        panel.filter(cx);
        if let Group::Worktrees(root) = group {
            if expanding {
                self.check_worktrees(root, cx);
            } else {
                panel.probes.remove(&root);
            }
        }
        cx.notify();
    }

    pub(super) fn previous_project(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.saved.borrow_mut().reload();
        let home = dirs::home_dir();
        let excluded: BTreeSet<_> = self.saved.borrow().list.excluded_paths(home.as_deref()).collect();
        let previous = self.projects.borrow().paths().iter()
            .find(|p| Some(*p) != self.sidebar.root.as_ref() && !excluded.contains(*p) && p.is_dir()).cloned();
        let Some(dir) = previous else {
            self.open_project_switcher(window, cx);
            return;
        };
        let elsewhere = crate::windows::workspaces(cx).into_iter()
            .any(|v| v.entity_id() != cx.entity_id() && v.read(cx).folder().as_ref() == Some(&dir));
        if elsewhere {
            cx.defer(move |cx| crate::windows::route(vec![dir], cx));
        } else if self.sidebar.root.is_none() {
            self.open_folder(dir, window, cx);
        } else {
            self.open_project_row(dir, false, window, cx);
        }
    }

    pub(super) fn open_project_row(&mut self, dir: PathBuf, new_window: bool, window: &mut Window, cx: &mut Context<Self>) {
        if !dir.is_dir() {
            self.notify_error(tr("这个文件夹已经不在了。", "That folder is gone."), window, cx);
            self.refresh_project_panel(cx);
            return;
        }
        if new_window {
            cx.defer(move |cx| crate::windows::open_new(vec![dir], cx).detach());
            return;
        }
        if self.unsaved_count() > 0 || self.chat.busy {
            self.notify_error(tr("请先保存修改并等待 AI 完成，或选择「新窗口打开」。", "Save any edits and wait for AI to finish, or open in a new window."), window, cx);
            return;
        }
        self.remember_project_layout(cx);
        if let Some(root) = self.sidebar.root.clone() {
            let next = self.project_chats.remove(&dir).unwrap_or_else(|| super::chat::Chat::new(window, cx));
            self.project_chats.insert(root, std::mem::replace(&mut self.chat, next));
        }
        for ix in 0..self.docs.len() {
            self.detach_doc(ix);
        }
        self.docs.clear();
        self.active = 0;
        self.split = None;
        self.sidebar = Sidebar::default();
        self.code = Default::default();
        self.timeline = Default::default();
        self.terms.open = false;
        self.new_file(window, cx);
        self.load_folder(dir, window, cx);
    }

    fn render_project_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(panel) = &self.sidebar.projects else { return div().into_any_element() };
        let count = panel.count;
        let muted = cx.theme().muted_foreground;
        let list = list(panel.scroll.clone(), cx.processor(|this: &mut Workspace, i: usize, _, cx| {
            let Some(panel) = &this.sidebar.projects else { return div().into_any_element() };
            let index = match panel.items.get(i) {
                Some(Item::Header(group, size)) => {
                    let group = group.clone();
                    let arrow = if panel.expanded.contains(&group) { IconName::ChevronDown } else { IconName::ChevronRight };
                    return h_flex().id(("project-group", i)).test_support().h(px(30.)).w_full().px_2().gap_1()
                        .bg(cx.theme().list_active).hover(|d| d.bg(cx.theme().list_hover)).cursor_pointer().text_xs()
                        .child(gpui_kit::component::Icon::new(arrow).xsmall())
                        .child(div().flex_1().min_w_0().overflow_hidden().whitespace_nowrap().text_ellipsis()
                            .font_weight(FontWeight::SEMIBOLD).child(group.label()))
                        .child(size.to_string())
                        .on_click(cx.listener(move |this, _, _, cx| this.toggle_project_group(group.clone(), cx)))
                        .into_any_element();
                }
                Some(Item::Project(index)) => *index,
                None => return div().into_any_element(),
            };
            let (name, detail, QuickTarget::Project(dir)) = &panel.rows[index] else { return div().into_any_element() };
            let mut info = panel.status.get(dir).cloned().unwrap_or_default();
            if let Some(agent) = panel.agents.get(dir) {
                if !info.is_empty() { info.push_str(" · "); }
                info.push_str(agent);
            }
            if info.is_empty() && panel.roots.contains_key(dir) {
                info = tr("Git 工作树", "Git worktree").to_string();
            }
            let show_info = !info.is_empty();
            let view = cx.entity();
            let (folder, label) = (dir.clone(), name.clone());
            let menu = move |menu: PopupMenu, window: &mut Window, _: &mut Context<PopupMenu>| {
                let (rename, remove, initial, title) = (folder.clone(), folder.clone(), label.clone(), label.clone());
                let (trash, project) = (folder.clone(), label.clone());
                menu.item(PopupMenuItem::new(tr("重命名…", "Rename…")).on_click(window.listener_for(&view, move |this, _, window, cx| {
                    this.name_project_dialog(rename.clone(), initial.clone(), true, window, cx);
                })))
                .item(PopupMenuItem::new(tr("从列表移除…", "Remove from List…")).on_click(window.listener_for(&view, move |this, _, window, cx| {
                    this.remove_project_dialog(remove.clone(), title.clone(), window, cx);
                })))
                .separator()
                .item(PopupMenuItem::new(tr("删除项目文件夹…", "Delete Project Folder…")).on_click(window.listener_for(&view, move |this, _, window, cx| {
                    this.trash_project_dialog(trash.clone(), project.clone(), window, cx);
                })))
            };
            let here = dir.clone();
            let other = dir.clone();
            let path = if show_info { format!("{detail} · {info}") } else { detail.clone() };
            v_flex()
                .id(("project-row", i)).test_support()
                .w_full().h(px(if show_info { 102. } else { 82. })).px_2().py_1().gap_0p5()
                .border_b_1().border_color(cx.theme().border)
                .hover(|d| d.bg(cx.theme().list_hover))
                .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).overflow_hidden().whitespace_nowrap().text_ellipsis().child(name.clone()))
                .child(div().text_xs().text_color(cx.theme().muted_foreground).overflow_hidden().whitespace_nowrap().text_ellipsis().child(detail.clone()))
                .when(show_info, |d| d.child(div().text_xs().text_color(cx.theme().primary)
                    .overflow_hidden().whitespace_nowrap().text_ellipsis().child(info)))
                .tooltip(move |window, cx| gpui_kit::component::tooltip::Tooltip::new(path.clone()).build(window, cx))
                .child(h_flex().gap_1().child(
                    Button::new(("project-here", i)).xsmall().label(tr("直接打开", "Open"))
                        .on_click(cx.listener(move |this, _, window, cx| this.open_project_row(here.clone(), false, window, cx)))
                ).child(
                    Button::new(("project-new", i)).xsmall().label(tr("新窗口打开", "New Window"))
                        .on_click(cx.listener(move |this, _, window, cx| this.open_project_row(other.clone(), true, window, cx)))
                ).child(div().flex_1()).child(
                    Button::new(("project-actions", i)).ghost().xsmall().icon(IconName::Ellipsis)
                        .tooltip(tr("项目操作", "Project actions")).dropdown_menu(menu.clone())
                ))
                .context_menu(menu)
                .into_any_element()
        })).flex_1().min_h_0();
        v_flex().flex_1().min_h_0()
            .child(h_flex().p_2().gap_1()
                .child(div().flex_1().min_w_0().child(Input::new(&panel.input).small()))
                .child(div().text_xs().text_color(muted).child(count.to_string())))
            .when(count == 0, |d| d.child(div().p_2().text_sm().text_color(muted).child(tr("没有匹配的项目", "No matching projects"))))
            .child(list).into_any_element()
    }
}

impl Workspace {
    // ---------------------------------------------------------------------
    // Folder

    /// Show `dir` in the sidebar.
    pub fn open_folder(&mut self, dir: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let dir = mojipad_core::file::canonical(&dir);
        // Another project: in its own window (or the one that has it open).
        if crate::windows::managed(cx) && self.sidebar.root.as_ref().is_some_and(|r| *r != dir) {
            cx.defer(move |cx| crate::windows::route(vec![dir], cx));
            return;
        }
        self.load_folder(dir, window, cx);
    }

    fn load_folder(&mut self, dir: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        // An empty window: the project's files from last time come back.
        let fresh = self.sidebar.root.is_none() && (self.docs.is_empty() || self.shows_start(cx));
        if self.sidebar.root.as_ref() != Some(&dir) {
            self.sidebar = Sidebar { root: Some(dir.clone()), ..Default::default() };
        }
        self.sync_studio(window,cx);
        self.sidebar.hidden = false;
        if fresh {
            self.restore_project_layout(&dir, window, cx);
        }
        self.add_recent(&dir, cx);
        self.projects.borrow_mut().add(&dir);
        self.rebuild_tree();
        self.start_index(cx);
        self.novel_load(cx);
        self.scm_refresh(cx);
        self.timeline_snapshot(cx);
        self.after_tab_change(window, cx);
        self.schedule_persist(cx);
        self.ai_panel_on_project(window, cx);
        cx.defer(crate::ide::folders_changed);
    }

    pub(super) fn close_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.remember_project_layout(cx);
        self.sidebar = Sidebar::default();
        cx.defer(crate::ide::folders_changed);
        self.start_index(cx);
        self.novel_load(cx);
        self.scm_refresh(cx);
        self.after_tab_change(window, cx);
        self.schedule_persist(cx);
    }

    pub(super) fn toggle_sidebar(&mut self, cx: &mut Context<Self>) {
        if self.sidebar.root.is_some() {
            self.sidebar.hidden = !self.sidebar.hidden;
            self.schedule_persist(cx);
            cx.notify();
        }
    }

    /// Restore the folder from the session.
    pub(super) fn restore_folder(&mut self, root: PathBuf, expanded: Vec<PathBuf>, hidden: bool) {
        if !root.is_dir() {
            return;
        }
        self.sidebar = Sidebar {
            expanded: expanded.into_iter().filter(|p| p.starts_with(&root) && p.is_dir()).collect(),
            root: Some(root),
            hidden,
            ..Default::default()
        };
        self.rebuild_tree();
    }

    /// The folder open in the sidebar.
    pub fn folder(&self) -> Option<PathBuf> {
        self.sidebar.root.clone()
    }

    /// The visible tree rows, indented two spaces per level ("dir/" for folders).
    pub fn tree_rows(&self) -> Vec<String> {
        self.sidebar
            .rows
            .iter()
            .map(|r| format!("{}{}{}", "  ".repeat(r.depth), r.entry.name, if r.entry.is_dir { "/" } else { "" }))
            .collect()
    }

    /// Expand or collapse a folder in the tree.
    pub fn toggle_tree_dir(&mut self, dir: &Path, cx: &mut Context<Self>) {
        if !self.sidebar.expanded.remove(dir) {
            self.sidebar.expanded.insert(dir.to_path_buf());
        }
        self.rebuild_tree();
        self.schedule_persist(cx);
        cx.notify();
    }

    fn rebuild_tree(&mut self) {
        let Some(root) = self.sidebar.root.clone() else { return };
        let mut rows = Vec::new();
        self.walk_tree(&root, 0, &mut rows);
        self.sidebar.rows = rows;
    }

    fn walk_tree(&mut self, dir: &Path, depth: usize, rows: &mut Vec<Row>) {
        let entries = match self.sidebar.cache.get(dir) {
            Some(e) => e.clone(),
            None => {
                let e = tree::list_dir(dir).unwrap_or_default();
                self.sidebar.cache.insert(dir.to_path_buf(), e.clone());
                e
            }
        };
        for e in entries {
            let open = e.is_dir && self.sidebar.expanded.contains(&e.path);
            let path = e.path.clone();
            rows.push(Row { entry: e, depth, open });
            if open {
                self.walk_tree(&path, depth + 1, rows);
            }
        }
    }

    /// Re-read the folders shown (files may have changed elsewhere).
    pub(super) fn refresh_tree(&mut self, cx: &mut Context<Self>) {
        if self.sidebar.root.is_some() {
            self.sidebar.cache.clear();
            self.sidebar.expanded.retain(|p| p.is_dir());
            self.rebuild_tree();
            self.start_index(cx);
            self.novel_load(cx);
            self.scm_refresh(cx);
            cx.notify();
        }
    }

    fn collapse_all(&mut self, cx: &mut Context<Self>) {
        self.sidebar.expanded.clear();
        self.rebuild_tree();
        self.schedule_persist(cx);
        cx.notify();
    }

    fn click_row(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(r) = self.sidebar.rows.get(ix) else { return };
        let (path, is_dir) = (r.entry.path.clone(), r.entry.is_dir);
        if is_dir {
            self.toggle_tree_dir(&path, cx);
        } else {
            self.open_path(path, window, cx);
        }
    }

    pub(super) fn project_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let label = tr("切换项目", "Switch Project");
        let folder = self.sidebar.root.as_deref().map(|root| match self.remote_folder() {
            Some(t) => format!("{}:{}", t.place(), t.path),
            None => folder_name(root),
        });
        Button::new("switch-project")
            .small()
            .icon(IconName::Folder)
            .label(label)
            .when_some(folder, |button, name| {
                button.child(div().max_w(px(112.)).overflow_hidden().whitespace_nowrap().text_ellipsis().text_color(cx.theme().muted_foreground).child(name))
            })
            .child(gpui_kit::component::Icon::new(IconName::ChevronDown).xsmall())
            .tooltip_with_action(label, &crate::actions::SwitchProject, None)
            .on_click(cx.listener(|this, _, window, cx| this.open_project_switcher(window, cx)))
    }

    pub(super) fn tab_visible(&self, view: SideView) -> bool {
        view == SideView::Files || !self.settings.hidden_sidebar_tabs.contains(&view)
    }

    fn toggle_side_tab(&mut self, view: SideView, cx: &mut Context<Self>) {
        if view == SideView::Files {
            return;
        }
        if self.tab_visible(view) {
            self.settings.hidden_sidebar_tabs.push(view);
            if self.sidebar.view == view {
                self.sidebar.view = SideView::Files;
            }
        } else {
            self.settings.hidden_sidebar_tabs.retain(|v| *v != view);
        }
        self.sync_settings(cx);
        cx.notify();
    }

    pub(super) fn render_sidebar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let root = self.sidebar.root.as_ref()?;
        if self.sidebar.hidden {
            return None;
        }
        // A folder on a server: "web1:/var/www".
        let remote_t = self.remote_folder();
        let remote = remote_t.is_some();
        let name = match &remote_t {
            Some(t) => format!("{}:{}", t.place(), t.path),
            None => root.file_name().map_or_else(|| root.display().to_string(), |n| n.to_string_lossy().into_owned()),
        };
        let view = self.sidebar.view;
        let book = self.novel.root.is_some();
        let mut tabs = h_flex()
            .id("sidebar-tabs")
            .flex_none()
            .flex_wrap()
            .px_1()
            .py_1()
            .gap_0p5()
            .whitespace_nowrap()
            .border_b_1()
            .border_color(cx.theme().border);
        for (v, id, label) in SideView::tabs(book).filter(|(v, _, _)| self.tab_visible(*v) || *v == view) {
            let n = self.scm.count();
            let label = if v == SideView::Scm && n > 0 { format!("{label} {n}") } else { label.to_string() };
            tabs = tabs.child(
                div()
                    .id(id)
                    .test_support()
                    .flex_none()
                    .px_1()
                    .py_0p5()
                    .rounded(px(4.))
                    .cursor_pointer()
                    .text_xs()
                    .when(view == v, |d| d.bg(cx.theme().list_active).font_weight(FontWeight::SEMIBOLD))
                    .when(view != v, |d| d.text_color(cx.theme().muted_foreground).hover(|s| s.bg(cx.theme().list_hover)))
                    .child(label)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.sidebar.view = v;
                        match v {
                            SideView::Scm => this.scm_refresh(cx),
                            SideView::Timeline => this.timeline_snapshot(cx),
                            SideView::Projects => this.show_project_panel(window, cx),
                            _ => {}
                        }
                        cx.notify();
                    })),
            );
        }
        let workspace = cx.entity();
        let tabs = tabs.context_menu(move |mut menu, window, cx| {
            for (v, _, label) in SideView::tabs(book) {
                let checked = workspace.read(cx).tab_visible(v);
                menu = menu.item(PopupMenuItem::new(label).checked(checked).disabled(v == SideView::Files)
                    .on_click(window.listener_for(&workspace, move |this, _, _, cx| this.toggle_side_tab(v, cx))));
            }
            menu
        });
        let panel = match view {
            SideView::Projects => Some(self.render_project_panel(cx)),
            SideView::Outline => Some(self.render_outline_panel(cx)),
            SideView::Chapters if book => Some(self.render_chapters(cx)),
            SideView::Problems => Some(self.render_problems(cx)),
            SideView::Timeline => Some(self.render_timeline(cx)),
            SideView::Scm => Some(self.render_scm(cx)),
            _ => None,
        };
        let side = v_flex().size_full().bg(cx.theme().sidebar).border_r_1().border_color(cx.theme().border).child(tabs);
        if let Some(panel) = panel {
            return Some(side.child(panel).into_any_element());
        }
        let header = h_flex()
            .h(px(30.))
            .pl_3()
            .pr_1()
            .gap_1()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(
                h_flex()
                    .id("tree-project")
                    .flex_1()
                    .min_w_0()
                    .gap_0p5()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .cursor_pointer()
                    .child(if remote { name.clone() } else { name.to_uppercase() })
                    .child(gpui_kit::component::Icon::new(IconName::ChevronDown).xsmall().text_color(cx.theme().muted_foreground))
                    .tooltip(|window, cx| gpui_kit::component::tooltip::Tooltip::new(tr("切换项目…", "Switch Project…")).action(&crate::actions::SwitchProject, None).build(window, cx))
                    .on_click(cx.listener(|this, _, window, cx| this.open_project_switcher(window, cx))),
            )
            .child(
                Button::new("tree-new-file")
                    .ghost()
                    .xsmall()
                    .icon(IconName::Plus)
                    .tooltip(tr("新建文件…", "New File…"))
                    .on_click(cx.listener(|this, _, w, cx| {
                        if let Some(root) = this.sidebar.root.clone() {
                            this.tree_ask(super::fileops::Ask::NewFile, root, w, cx);
                        }
                    })),
            )
            .child(
                Button::new("tree-new-folder")
                    .ghost()
                    .xsmall()
                    .icon(IconName::Folder)
                    .tooltip(tr("新建文件夹…", "New Folder…"))
                    .on_click(cx.listener(|this, _, w, cx| {
                        if let Some(root) = this.sidebar.root.clone() {
                            this.tree_ask(super::fileops::Ask::NewFolder, root, w, cx);
                        }
                    })),
            )
            .child(
                Button::new("tree-refresh")
                    .ghost()
                    .xsmall()
                    .icon(IconName::Redo)
                    .tooltip(if remote { tr("从服务器重新读取", "Read again from the server") } else { tr("刷新", "Refresh") })
                    .on_click(cx.listener(|this, _, w, cx| {
                        if this.remote_folder().is_some() {
                            this.refresh_remote_folder(w, cx);
                        } else {
                            this.refresh_tree(cx);
                        }
                    })),
            )
            .child(
                Button::new("tree-collapse")
                    .ghost()
                    .xsmall()
                    .icon(IconName::ChevronUp)
                    .tooltip(tr("全部折叠", "Collapse All"))
                    .on_click(cx.listener(|this, _, _, cx| this.collapse_all(cx))),
            );
        let active = self.docs.get(self.active).and_then(|d| d.path.clone());
        let view = cx.entity();
        let list = uniform_list(
            "tree",
            self.sidebar.rows.len(),
            cx.processor(move |this: &mut Workspace, range: std::ops::Range<usize>, _window, cx| {
                let (muted, sel, hover) = (cx.theme().muted_foreground, cx.theme().list_active, cx.theme().list_hover);
                range
                    .filter_map(|i| this.sidebar.rows.get(i).map(|r| (i, r.clone())))
                    .map(|(i, r)| {
                        let is_active = active.as_ref() == Some(&r.entry.path);
                        let mark = this.scm.marks.get(&r.entry.path).copied();
                        let color = match mark {
                            Some(c) => Some(super::scm::change_color(c, cx)),
                            None if r.entry.is_dir && this.scm.dirs.contains(&r.entry.path) => Some(cx.theme().warning.opacity(0.85)),
                            None => None,
                        };
                        let chevron = if !r.entry.is_dir {
                            div().w(px(14.)).into_any_element()
                        } else {
                            gpui_kit::component::Icon::new(if r.open { IconName::ChevronDown } else { IconName::ChevronRight })
                                .xsmall()
                                .text_color(muted)
                                .into_any_element()
                        };
                        h_flex()
                            .id(("tree-row", i))
                            .w_full()
                            .h(px(24.))
                            .pl(px(8. + 14. * r.depth as f32))
                            .pr_2()
                            .gap_1()
                            .text_sm()
                            .when(is_active, |d| d.bg(sel))
                            .hover(|s| s.bg(hover))
                            .when(r.entry.ignored, |d| d.text_color(muted))
                            .child(chevron)
                            .child(if r.entry.is_dir {
                                gpui_kit::component::Icon::new(IconName::Folder).xsmall().text_color(Hsla::from(rgb(super::icons::FOLDER))).into_any_element()
                            } else {
                                super::icons::file_badge(&r.entry.name, cx.theme().is_dark())
                            })
                            .child(div().flex_1().overflow_hidden().whitespace_nowrap().when_some(color, |d, c| d.text_color(c)).child(r.entry.name.clone()))
                            .when_some(mark.zip(color), |d, (m, c)| d.child(div().text_xs().font_weight(FontWeight::BOLD).text_color(c).child(m.letter())))
                            .on_click(cx.listener(move |this, _, window, cx| this.click_row(i, window, cx)))
                            .context_menu({
                                let (p, is_dir, view) = (r.entry.path.clone(), r.entry.is_dir, view.clone());
                                move |menu, window, _| super::fileops::tree_menu(menu, &p, is_dir, &view, window)
                            })
                            .into_any_element()
                    })
                    .collect()
            }),
        )
        .flex_1();
        Some(side.child(header).child(list).into_any_element())
    }

    // ---------------------------------------------------------------------
    // Quick Open

    /// ⌘P: files of the open folder (or the open tabs and recent files).
    pub fn open_quick_open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let root = self.sidebar.root.clone();
        self.quick.open = true;
        self.quick.selected = 0;
        self.quick.mode = QuickMode::Files;
        self.quick.projects = false;
        self.quick.details.clear();
        let input = self.quick.input.clone();
        input.update(cx, |i, cx| {
            i.set_value("", window, cx);
            i.set_placeholder(tr("输入文件名查找…", "Type a file name…"), window, cx);
            i.focus(window, cx);
        });
        match root {
            Some(root) => {
                self.quick.loading = true;
                let r = root.clone();
                let task = cx.background_executor().spawn(async move {
                    let mut files = folder::walk(&r, "", &AtomicBool::new(false)).unwrap_or_default();
                    files.truncate(QUICK_MAX_FILES);
                    files
                });
                self.quick._task = Some(cx.spawn(async move |this, cx| {
                    let files = task.await;
                    let _ = this.update(cx, |this, cx| {
                        this.quick.labels = files.iter().map(|p| label(Some(&root), p)).collect();
                        this.quick.targets = files.into_iter().map(QuickTarget::File).collect();
                        this.quick.loading = false;
                        this.quick_filter(cx);
                    });
                }));
            }
            None => {
                let mut files: Vec<PathBuf> = self.docs.iter().filter_map(|d| d.path.clone()).collect();
                for p in self.recent.borrow().paths().iter() {
                    if p.is_file() && !files.contains(p) {
                        files.push(p.clone());
                    }
                }
                self.quick.labels = files.iter().map(|p| label(None, p)).collect();
                self.quick.targets = files.into_iter().map(QuickTarget::File).collect();
                self.quick_filter(cx);
            }
        }
        cx.notify();
    }

    /// Screenshots: Quick Open with `q` typed, files listed synchronously.
    #[cfg(debug_assertions)]
    pub(super) fn debug_quick_open(&mut self, q: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(root) = self.sidebar.root.clone() else { return };
        self.open_quick_open(window, cx);
        let files = folder::walk(&root, "", &AtomicBool::new(false)).unwrap_or_default();
        self.quick.labels = files.iter().map(|p| label(Some(&root), p)).collect();
        self.quick.targets = files.into_iter().map(QuickTarget::File).collect();
        self.quick.loading = false;
        self.quick._task = None;
        let input = self.quick.input.clone();
        input.update(cx, |i, cx| i.set_value(q.to_string(), window, cx));
        self.quick_filter(cx);
    }

    pub(super) fn close_quick_open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.quick.open = false;
        self.quick._task = None;
        self.quick_hovered = false;
        if let Some(doc) = self.docs.get(self.active) {
            let f = doc.editor.focus_handle(cx);
            f.focus(window, cx);
        }
        cx.notify();
    }

    fn quick_filter(&mut self, cx: &mut Context<Self>) {
        let q = self.quick.input.read(cx).value().to_string();

        self.quick.results = if q.trim().is_empty() {
            (0..self.quick.targets.len().min(QUICK_LIMIT)).map(|i| (i, Vec::new())).collect()
        } else {
            let mut matches = fuzzy::rank(&q, self.quick.labels.iter().map(String::as_str), QUICK_LIMIT);
            if self.quick.projects {
                append_details(&mut matches, &q, self.quick.details.iter().map(String::as_str), QUICK_LIMIT);
            }
            matches
        };
        self.quick.selected = 0;
        if self.quick.projects {
            self.quick.project_scroll.scroll_to_item(0);
        }
        cx.notify();
    }

    fn quick_accept(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let pick = self.quick.results.get(self.quick.selected).and_then(|(i, _)| self.quick.targets.get(*i)).cloned();
        self.close_quick_open(window, cx);
        match pick {
            Some(QuickTarget::File(p)) => self.open_path(p, window, cx),
            Some(QuickTarget::Loc { path, line, col, len }) => self.show_location(&path, line, col, len, window, cx),
            Some(QuickTarget::Here { line, col, len }) => self.show_here(line, col, len, window, cx),
            Some(QuickTarget::Project(dir)) => {
                if dir.is_dir() {
                    self.open_folder(dir, window, cx);
                } else {
                    self.projects.borrow_mut().remove(&dir);
                    self.notify_error(tr("这个文件夹已经不在了。", "That folder is gone."), window, cx);
                }
            }
            Some(QuickTarget::Command(i)) => {
                if let Some(a) = self.quick.commands.get(i).map(|a| a.boxed_clone()) {
                    // After the editor has the focus again, so the command
                    // goes where it would from the menu.
                    window.defer(cx, move |window, cx| window.dispatch_action(a, cx));
                }
            }
            None => {}
        }
    }

    /// ⌥⌘P: projects open in other windows, then saved projects (most
    /// recently used first), folders opened before, and the Git
    /// repositories under the saved base folders.
    pub fn open_project_switcher(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.import_vscode_projects_once(window, cx);
        self.saved.borrow_mut().reload();
        self.scan_git_projects(cx);
        let items = self.project_items(cx);
        let error = self.saved.borrow().error.clone();
        self.open_quick_list(tr("搜索项目名称、路径或 #标签…", "Search projects by name, path or #tag…"), items, window, cx);
        self.quick.projects = true;
        self.quick.project_scroll.scroll_to_item(0);
        if let Some(e) = error {
            self.notify_error(format!("{}{e}", tr("项目列表文件有错，先用上次的：", "The project list file has an error; using the last good one: ")), window, cx);
        }
    }

    pub(super) fn quick_visible_rows(&self) -> Vec<(String, String)> {
        self.quick.results.iter().map(|(i, _)| (self.quick.labels[*i].clone(), self.quick.details.get(*i).cloned().unwrap_or_default())).collect()
    }

    fn project_items(&self, cx: &Context<Self>) -> Vec<(String, String, QuickTarget)> {
        use mojipad_core::file::canonical;
        use mojipad_core::projects::{expand, tilde};
        let home = dirs::home_dir();
        let home = home.as_deref();
        let here = self.sidebar.root.clone();
        let me = cx.entity_id();
        let open: Vec<PathBuf> = crate::windows::workspaces(cx).iter().filter(|v| v.entity_id() != me).filter_map(|v| v.read(cx).folder()).collect();
        let history: Vec<PathBuf> = self.projects.borrow().paths().iter().map(|p| canonical(p)).collect();
        let used = |p: &PathBuf| history.iter().position(|h| h == p).unwrap_or(usize::MAX);
        let saved = self.saved.borrow();

        // (name, path, tags, kind)
        let mut rows: Vec<(String, PathBuf, Vec<String>, &str)> = Vec::new();
        let mut seen: Vec<PathBuf> = here.iter().cloned().collect();
        let mut named: Vec<(String, PathBuf, Vec<String>)> = saved
            .list
            .projects
            .iter()
            .filter(|p| p.enabled)
            .map(|p| (p.name.clone(), canonical(&expand(&p.root_path, home)), p.tags.clone()))
            .filter(|(_, d, _)| d.is_dir())
            .collect();
        named.sort_by_key(|(n, d, _)| (used(d), n.to_lowercase()));
        for (name, d, tags) in named {
            if !seen.contains(&d) {
                seen.push(d.clone());
                rows.push((name, d, tags, ""));
            }
        }
        seen.extend(saved.list.excluded_paths(home));
        for d in history.iter().filter(|d| d.is_dir()) {
            if !seen.contains(d) {
                seen.push(d.clone());
                rows.push((folder_name(d), d.clone(), Vec::new(), "recent"));
            }
        }
        for d in &saved.git {
            let d = canonical(d);
            if !seen.contains(&d) {
                seen.push(d.clone());
                rows.push((folder_name(&d), d, Vec::new(), "git"));
            }
        }
        // Open elsewhere: first.
        rows.sort_by_key(|r| !open.contains(&r.1));
        rows.into_iter()
            .map(|(name, d, tags, kind)| {
                let mut detail = tilde(&d, home);
                for t in &tags {
                    detail.push_str(&format!("  #{t}"));
                }
                if open.contains(&d) {
                    detail.push_str(&format!("  · {}", tr("已打开", "open")));
                } else if kind == "git" {
                    detail.push_str("  · Git");
                }
                (name, detail, QuickTarget::Project(d))
            })
            .collect()
    }

    pub(super) fn refresh_project_views(&mut self, cx: &mut Context<Self>) {
        if crate::windows::managed(cx) {
            cx.defer(Self::refresh_all_project_lists);
        } else {
            self.refresh_project_lists(cx);
        }
    }

    fn refresh_all_project_lists(cx: &mut App) {
        for view in crate::windows::workspaces(cx) {
            view.update(cx, |w, cx| w.refresh_project_lists(cx));
        }
    }

    fn refresh_project_lists(&mut self, cx: &mut Context<Self>) {
        self.refresh_project_panel(cx);
        if self.quick.open && self.quick.projects {
            let items = self.project_items(cx);
            self.quick.labels = items.iter().map(|i| i.0.clone()).collect();
            self.quick.details = items.iter().map(|i| i.1.clone()).collect();
            self.quick.targets = items.into_iter().map(|i| i.2).collect();
            let selected = self.quick.selected;
            self.quick_filter(cx);
            self.quick.selected = selected.min(self.quick.results.len().saturating_sub(1));
            self.quick.project_scroll.scroll_to_item(self.quick.selected);
        }
    }

    /// Look for repositories under the base folders (in the background,
    /// at most every two minutes); the open switcher updates when done.
    fn scan_git_projects(&mut self, cx: &mut Context<Self>) {
        let (bases, depth) = {
            let mut s = self.saved.borrow_mut();
            let fresh = s.git_at.is_some_and(|t| t.elapsed() < std::time::Duration::from_secs(120));
            if s.scanning || fresh {
                return;
            }
            if s.list.git_base_folders.is_empty() {
                s.git.clear();
                return;
            }
            s.scanning = true;
            let home = dirs::home_dir();
            let bases: Vec<PathBuf> = s.list.git_base_folders.iter().map(|f| mojipad_core::projects::expand(f, home.as_deref())).collect();
            (bases, s.list.git_max_depth)
        };
        let task = cx.background_executor().spawn(async move { mojipad_core::projects::scan_git(&bases, depth, &AtomicBool::new(false)) });
        let saved = self.saved.clone();
        cx.spawn(async move |this, cx| {
            let found = task.await;
            {
                let mut s = saved.borrow_mut();
                s.git = found;
                s.git_at = Some(std::time::Instant::now());
                s.scanning = false;
            }
            cx.update(|cx| {
                if crate::windows::managed(cx) {
                    Self::refresh_all_project_lists(cx);
                } else if let Some(view) = this.upgrade() {
                    view.update(cx, |w, cx| w.refresh_project_lists(cx));
                }
            });
        })
        .detach();
    }

    /// ⇧⌘P: every command, searchable, with its shortcut.
    pub fn open_command_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let cmds = crate::actions::commands();
        let items: Vec<(String, String, QuickTarget)> = cmds
            .iter()
            .enumerate()
            .map(|(i, (label, a))| {
                let keys = window.highest_precedence_binding_for_action(&**a).map(|b| b.keystrokes().iter().map(|k| k.display(cx.platform_info().os).to_string()).collect::<Vec<_>>().join(" ")).unwrap_or_default();
                (label.clone(), keys, QuickTarget::Command(i))
            })
            .collect();
        self.quick.commands = cmds.into_iter().map(|(_, a)| a).collect();
        self.open_quick_list(tr("输入命令…", "Type a command…"), items, window, cx);
    }

    /// Show a list (symbols, definition candidates …) in the Quick Open box.
    pub(super) fn open_quick_list(
        &mut self,
        placeholder: &str,
        items: Vec<(String, String, QuickTarget)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.quick.open = true;
        self.quick.mode = QuickMode::List;
        self.quick.projects = false;
        self.quick.loading = false;
        self.quick._task = None;
        self.quick.labels = items.iter().map(|i| i.0.clone()).collect();
        self.quick.details = items.iter().map(|i| i.1.clone()).collect();
        self.quick.targets = items.into_iter().map(|i| i.2).collect();
        let input = self.quick.input.clone();
        let placeholder = placeholder.to_string();
        input.update(cx, |i, cx| {
            i.set_value("", window, cx);
            i.set_placeholder(placeholder, window, cx);
            i.focus(window, cx);
        });
        self.quick_filter(cx);
    }

    /// Up/Down move through the results (before the input sees them).
    pub(super) fn quick_intercept(&mut self, ev: &KeystrokeEvent, cx: &mut Context<Self>) -> bool {
        if !self.quick.open {
            return false;
        }
        let n = self.quick.results.len();
        let k = &ev.keystroke;
        let down = k.key == "down" || (k.modifiers.control && k.key == "n");
        let up = k.key == "up" || (k.modifiers.control && k.key == "p");
        if n == 0 || !(up || down) {
            return false;
        }
        self.quick.selected = if down { (self.quick.selected + 1) % n } else { (self.quick.selected + n - 1) % n };
        if self.quick.projects {
            self.quick.project_scroll.scroll_to_item(self.quick.selected);
        }
        cx.stop_propagation();
        cx.notify();
        true
    }

    pub(super) fn render_quick_open(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.quick.open {
            return None;
        }
        let q = &self.quick;
        let (muted, sel, hl) = (cx.theme().muted_foreground, cx.theme().list_active, cx.theme().primary);
        let mut list = v_flex().py_1();
        if q.loading {
            list = list.child(div().px_3().py_1().text_sm().text_color(muted).child(tr("正在列出文件…", "Listing files…")));
        } else if q.results.is_empty() {
            let none = if q.mode == QuickMode::List { tr("没有匹配的结果", "No matches") } else { tr("没有匹配的文件", "No matching files") };
            list = list.child(div().px_3().py_1().text_sm().text_color(muted).child(none));
        }
        let list_mode = q.mode == QuickMode::List;
        for (row, (i, idx)) in q.results.iter().enumerate().take(if q.projects { QUICK_LIMIT } else { 14 }) {
            let label = &q.labels[*i];
            if list_mode {
                let offsets: Vec<usize> = label.char_indices().map(|(b, _)| b).collect();
                let runs: Vec<(std::ops::Range<usize>, HighlightStyle)> = idx
                    .iter()
                    .filter_map(|&ci| offsets.get(ci).map(|&b| (b, label[b..].chars().next().map_or(1, char::len_utf8))))
                    .map(|(b, l)| (b..b + l, HighlightStyle { color: Some(hl), font_weight: Some(FontWeight::BOLD), ..Default::default() }))
                    .collect();
                list = list.child(
                    h_flex()
                        .id(("quick-row", row))
                        .test_support()
                        .px_3()
                        .py_1()
                        .gap_2()
                        .text_sm()
                        .when(row == q.selected, |d| d.bg(sel))
                        .when(q.projects, |d| d.flex_none().cursor_pointer().hover(|s| s.bg(cx.theme().list_hover)))
                        .child(StyledText::new(label.clone()).with_highlights(runs))
                        .child(div().text_xs().text_color(muted).overflow_hidden().whitespace_nowrap().child(q.details.get(*i).cloned().unwrap_or_default()))
                        .on_hover(cx.listener(|this, h: &bool, _, _| this.quick_hovered = *h))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.quick.selected = row;
                            this.quick_accept(window, cx);
                        })),
                );
                continue;
            }
            let name_at = label.rfind('/').map_or(0, |p| p + 1);
            // Matched characters in bold.
            let mut runs: Vec<(std::ops::Range<usize>, HighlightStyle)> = Vec::new();
            let offsets: Vec<usize> = label.char_indices().map(|(b, _)| b).collect();
            for &ci in idx {
                if let Some(&b) = offsets.get(ci) {
                    let len = label[b..].chars().next().map_or(1, char::len_utf8);
                    runs.push((b..b + len, HighlightStyle { color: Some(hl), font_weight: Some(FontWeight::BOLD), ..Default::default() }));
                }
            }
            let (name_runs, dir_runs): (Vec<_>, Vec<_>) = runs.into_iter().partition(|(r, _)| r.start >= name_at);
            let name_runs: Vec<_> = name_runs.into_iter().map(|(r, s)| (r.start - name_at..r.end - name_at, s)).collect();
            let dir = label[..name_at].trim_end_matches('/').to_string();
            list = list.child(
                h_flex()
                    .id(("quick-row", row))
                    .px_3()
                    .py_1()
                    .gap_2()
                    .text_sm()
                    .when(row == q.selected, |d| d.bg(sel))
                    .child(StyledText::new(label[name_at..].to_string()).with_highlights(name_runs))
                    .child(div().text_xs().text_color(muted).overflow_hidden().whitespace_nowrap().child(StyledText::new(dir).with_highlights(dir_runs)))
                    .on_hover(cx.listener(|this, h: &bool, _, _| this.quick_hovered = *h))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.quick.selected = row;
                        this.quick_accept(window, cx);
                    })),
            );
        }
        Some(
            div()
                .absolute()
                .top(px(48.))
                .left_0()
                .right_0()
                .flex()
                .justify_center()
                .child(
                    v_flex()
                        .w(px(620.))
                        .max_w(relative(0.9))
                        .bg(cx.theme().popover)
                        .border_1()
                        .border_color(cx.theme().border)
                        .rounded_md()
                        .shadow_lg()
                        .overflow_hidden()
                        .child(div().p_2().child(Input::new(&q.input)))
                        .child(if q.projects {
                            list.id("project-results").max_h(px(360.)).overflow_y_scroll().track_scroll(&q.project_scroll).into_any_element()
                        } else {
                            list.into_any_element()
                        }),
                )
                .into_any_element(),
        )
    }
}
