//! Dockable tools. Only user actions launch processes or modify a checkout.
use self::Tool::Search;
use super::*;
use gpui_kit::component::{Selectable as _, resizable::*};
use mojipad_core::{
    explore::{self, Row, Scan},
    runner::{self, Debugger, Job, Mode},
    scm::Repo,
};
use std::{
    collections::HashMap,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};
mod operations;
mod panel;
mod review;
use review::Review as ReviewState;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
enum Tool {
    #[default]
    Run,
    Debug,
    Agents,
    Review,
    Read,
    Outline,
    Diagnostics,
    Search,
    Routes,
    Git,
    Database,
    Godot,
    Notes,
    Story,
    Layout,
}
use Tool::*;
impl Tool {
    const ALL: [Self; 15] = [
        Run,
        Debug,
        Agents,
        Review,
        Read,
        Outline,
        Search,
        Routes,
        Git,
        Database,
        Godot,
        Notes,
        Story,
        Layout,
        Diagnostics,
    ];
    fn title(self) -> &'static str {
        match self {
            Run => tr("运行与终端", "Run & Terminal"),
            Debug => tr("调试", "Debug"),
            Agents => tr("AI 任务", "AI Tasks"),
            Review => tr("修改审查", "Review"),
            Read => tr("调用与书签", "Calls & Bookmarks"),
            Diagnostics => tr("问题", "Problems"),
            Outline => tr("结构", "Outline"),
            Search => tr("跨项目搜索", "Project Search"),
            Routes => tr("接口联调", "API Routes"),
            Git => tr("工作树", "Worktrees"),
            Database => tr("数据库", "Database"),
            Godot => "Godot",
            Notes => tr("笔记双链", "Note Links"),
            Story => tr("小说设定", "Story"),
            Layout => tr("项目偏好", "Project Preferences"),
        }
    }
}
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct Profile {
    dock: u8,
    reverse: bool,
    tool: Option<Tool>,
    favorites: Vec<String>,
    marks: Vec<(PathBuf, usize)>,
    roots: Vec<PathBuf>,
    local: Option<(appearance::Appearance, f32)>,
    hotkey: String,
    /// What the project chose for each runtime ("go", "node" …): a version, "system", "venv:.venv".
    /// Left out: what its files ask for.
    runtimes: std::collections::BTreeMap<String, String>,
    /// What an earlier Go picker kept: read as the choice for "go" when that has none.
    go_root: Option<PathBuf>,
    full_access_root: Option<PathBuf>,
}
#[derive(Default)]
struct State {
    profile: Profile,
    last: Option<Job>,
    debug: Option<(Debugger, EntityId)>,
    history: Vec<(usize, String, String)>,
    db: usize,
    review: Option<ReviewState>,
    trees: Vec<PathBuf>,
}
#[derive(Default)]
pub(super) struct Studio {
    root: Option<PathBuf>,
    state: State,
    parked: HashMap<Option<PathBuf>, (State, terminal::Terminals)>,
    enter: Option<Subscription>,
    inputs: Option<(Entity<InputState>, Entity<InputState>)>,
    rows: Vec<Row>,
    message: String,
    preview: Option<PathBuf>,
    task: Option<Task<()>>,
    cancel: Arc<AtomicBool>,
    global: Option<(appearance::Appearance, f32)>,
    confirm: Option<String>,
    refresh: Option<Task<()>>,
}
impl Studio {
    /// The project the tools belong to.
    pub(super) fn project_root(&self) -> Option<&Path> {
        self.root.as_deref()
    }

    /// What the project chose for each runtime; what an earlier Go picker kept counts as the choice for Go.
    pub(super) fn runtime_settings(&self) -> std::collections::BTreeMap<String, String> {
        let p = &self.state.profile;
        let mut m = p.runtimes.clone();
        if !m.contains_key("go")
            && let Some(name) = p.go_root.as_deref().and_then(Path::file_name)
        {
            m.insert("go".into(), name.to_string_lossy().trim_start_matches("go").to_string());
        }
        m
    }

    /// Keep a choice for `key` ("go", "node" …), or none (what the project's files ask for), and save it.
    pub(super) fn set_runtime_setting(&mut self, key: &str, value: Option<String>, data: &Path) {
        let p = &mut self.state.profile;
        p.runtimes.retain(|k, _| k != key);
        if let Some(v) = value {
            p.runtimes.insert(key.to_string(), v);
        }
        if key == "go" {
            p.go_root = None;
        }
        self.save(data);
    }

    fn profile_path(&self, data: &Path) -> Option<PathBuf> {
        Some(
            mojipad_core::session::project_layout_file(data, self.root.as_ref()?)
                .with_extension("tools.json"),
        )
    }
    fn save(&self, data: &Path) {
        if let Err(e) = self.write_profile(data) {
            eprintln!("{e}");
        }
    }
    fn write_profile(&self, data: &Path) -> Result<(), String> {
        let Some(path) = self.profile_path(data) else { return Ok(()) };
        let bytes = serde_json::to_vec_pretty(&self.state.profile).map_err(|e| e.to_string())?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        file::write(&path, &bytes).map(|_| ()).map_err(|e| e.to_string())
    }
    fn clear(&mut self) {
        self.inputs = None;
        self.enter = None;
        self.rows.clear();
        self.preview = None;
        self.message.clear();
        self.confirm = None;
        self.task = None;
        self.refresh = None;
        self.cancel.store(true, Ordering::Relaxed);
    }
}
impl Workspace {
    pub(super) fn agent_access_root(&self) -> Option<&Path> {
        let root = self.sidebar.root.as_deref()?;
        (self.studio.root.as_deref() == Some(root) && self.remote_folder().is_none()).then_some(root)
    }

    pub(super) fn agent_full_access(&self) -> bool {
        self.agent_access_root().is_some_and(|root| self.studio.state.profile.full_access_root.as_deref() == Some(root))
    }

    fn set_agent_access(&mut self, root: &Path, enabled: bool, w: &mut Window, cx: &mut Context<Self>) {
        if self.agent_access_root() != Some(root) {
            return;
        }
        let old = std::mem::replace(&mut self.studio.state.profile.full_access_root, enabled.then(|| root.to_owned()));
        if let Err(error) = self.studio.write_profile(&self.data_dir) {
            self.studio.state.profile.full_access_root = old;
            self.notify_error(error, w, cx);
        } else {
            let msg = if enabled {
                tr("本项目下次启动 AI 终端将使用 Full Access", "New agent terminals in this project will use Full Access")
            } else {
                tr("新终端将使用 CLI 默认权限。已运行的助手需重新启动。", "New terminals will use CLI defaults. Restart running agents to apply.")
            };
            w.push_notification(Notification::info(msg), cx);
        }
        cx.notify();
    }

    pub(super) fn toggle_agent_access(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(root) = self.agent_access_root().map(Path::to_owned) else { return };
        if self.agent_full_access() {
            self.set_agent_access(&root, false, w, cx);
            return;
        }
        let view = cx.entity();
        w.open_dialog(cx, move |dialog, _, _| {
            let (view, root) = (view.clone(), root.clone());
            dialog.title(tr("为此项目开启 Full Access？", "Enable Full Access for this project?"))
                .child(v_flex().gap_2()
                    .child(div().text_sm().child(root.display().to_string()))
                    .child(tr("Claude Code 将跳过权限检查，Codex 将跳过审批并关闭沙箱。它们可以在无需确认的情况下执行命令，读写或删除项目以外的文件。",
                        "Claude Code will skip permission checks. Codex will bypass approvals and its sandbox. Both can run commands and read, modify or delete files outside this project without asking."))
                    .child(tr("仅在可信且隔离的环境中使用。此选择会保存在本机，适用于以后启动的新对话和续聊。",
                        "Use only in a trusted, isolated environment. This choice is saved locally for future new and resumed sessions.")))
                .footer(h_flex().w_full().gap_2().justify_end()
                    .child(Button::new("access-cancel").label(tr("取消", "Cancel")).on_click(|_, w, cx| w.close_dialog(cx)))
                    .child(Button::new("access-enable").danger().label(tr("开启并记住", "Enable and Remember")).on_click(move |_, w, cx| {
                        w.close_dialog(cx);
                        view.update(cx, |s, cx| s.set_agent_access(&root, true, w, cx));
                    })))
        });
    }

    pub(super) fn has_parked_terminal(&self, root: &Path, cx: &App) -> bool {
        self.studio.parked.iter().any(|(path, (_, terms))| {
            path.as_ref().is_some_and(|p| p.starts_with(root))
                && terms.views.iter().any(|v| v.read(cx).session.shared.exit().is_none())
        })
    }

    pub(super) fn global_settings(&self) -> Settings {
        let mut settings = self.settings.clone();
        if let Some((a, f)) = &self.studio.global {
            settings.appearance = a.clone();
            settings.font_size = *f;
        }
        settings
    }
    pub(super) fn use_local_settings(&mut self) {
        if let Some((a, f)) = &self.studio.state.profile.local {
            self.studio.global = Some((self.settings.appearance.clone(), self.settings.font_size));
            self.settings.appearance = a.clone();
            self.settings.font_size = *f;
            self.appearance_dirty = true;
            self.editors_dirty = true;
        }
    }
    pub(super) fn sync_studio(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let s = &mut self.studio;
        if let Some(local) = &mut s.state.profile.local {
            let next = (self.settings.appearance.clone(), self.settings.font_size);
            if *local != next {
                *local = next;
                s.save(&self.data_dir)
            }
        }
        if s.root != self.sidebar.root {
            if let Some((a, f)) = s.global.take() {
                self.settings.appearance = a;
                self.settings.font_size = f;
                self.appearance_dirty = true;
                self.editors_dirty = true;
            }
            s.clear();
            self.terms.poll = None;
            let prev = std::mem::replace(&mut s.root, self.sidebar.root.clone());
            s.parked.insert(
                prev,
                (
                    std::mem::take(&mut s.state),
                    std::mem::take(&mut self.terms),
                ),
            );
            if let Some((state, terms)) = s.parked.remove(&s.root) {
                s.state = state;
                self.terms = terms
            } else if let Some(path) = s.profile_path(&self.data_dir)
                && let Ok(data) = std::fs::read(path)
            {
                s.state.profile = serde_json::from_slice(&data).unwrap_or_default()
            }
            if !self.terms.views.is_empty() {
                self.start_term_poll(w, cx)
            }
            self.use_local_settings();
        }
    }
    fn set_tool(&mut self, tool: Option<Tool>, cx: &mut Context<Self>) {
        self.studio.clear();
        self.studio.state.profile.tool = tool;
        self.studio.save(&self.data_dir);
        cx.notify()
    }
    pub(super) fn toggle_tools(&mut self, cx: &mut Context<Self>) {
        let next = self.studio.state.profile.tool.is_none().then_some(Run);
        self.set_tool(next, cx)
    }
    pub(super) fn studio_key(
        &mut self,
        ev: &KeystrokeEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let k = &ev.keystroke;
        let m = &k.modifiers;
        if m.platform
            || m.control
            || m.alt
            || m.shift
            || self.studio.state.profile.hotkey.is_empty()
            || k.key != self.studio.state.profile.hotkey
        {
            return false;
        }
        self.run_task(Some(Mode::Run), w, cx);
        cx.stop_propagation();
        true
    }
    pub(super) fn tool_menu(
        &self,
        id: &'static str,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let view = cx.entity();
        let label = if id == "studio-tab" {
            self.studio.state.profile.tool.unwrap_or(Run).title()
        } else {
            tr("工具", "Tools")
        };
        Button::new(id)
            .ghost()
            .small()
            .label(format!("{label} ▾"))
            .dropdown_menu(move |mut menu: PopupMenu, w, _| {
                for tab in Tool::ALL {
                    menu = menu.item(PopupMenuItem::new(tab.title()).on_click(
                        w.listener_for(&view, move |this, _, _, cx| this.set_tool(Some(tab), cx)),
                    ));
                }
                menu
            })
    }
    pub(super) fn studio_area(
        &mut self,
        mut main: AnyElement,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = &self.studio.state.profile;
        let (reverse, dock, tool) = (p.reverse, p.dock, p.tool);
        let side = self.render_sidebar(cx);
        let chat = self.render_chat(cx);
        if let Some(chat) = chat {
            main = if self.ai_mode().agent().is_some() {
                beside("agent-split", main, chat, reverse, 480.)
            } else {
                beside("chat-split", main, chat, reverse, 380.)
            }
        }
        if let Some(tool) = tool {
            let panel = self.render_tools(tool, w, cx);
            main = if dock == 2 {
                v_resizable("studio-bottom")
                    .child(resizable_panel().child(main))
                    .child(
                        resizable_panel()
                            .size(px(230.))
                            .size_range(px(100.)..px(700.))
                            .child(panel),
                    )
                    .into_any_element()
            } else {
                beside("studio-area", main, panel, dock == 1, 340.)
            }
        }
        if let Some(side) = side {
            main = beside("main", main, side, !reverse, 240.)
        }
        main
    }
}
fn beside(
    id: &'static str,
    main: AnyElement,
    panel: AnyElement,
    left: bool,
    size: f32,
) -> AnyElement {
    let tool = resizable_panel()
        .size(px(size))
        .size_range(px(if size == 240. { 140. } else { 240. })..px(900.))
        .child(panel);
    let editor = resizable_panel().child(main);
    let (a, b) = if left { (tool, editor) } else { (editor, tool) };
    h_resizable(id).child(a).child(b).into_any_element()
}
