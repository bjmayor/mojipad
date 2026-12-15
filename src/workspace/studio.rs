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
    go_root: Option<PathBuf>,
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
    fn profile_path(&self, data: &Path) -> Option<PathBuf> {
        Some(
            mojipad_core::session::project_layout_file(data, self.root.as_ref()?)
                .with_extension("tools.json"),
        )
    }
    fn save(&self, data: &Path) {
        if let Some(p) = self.profile_path(data)
            && let Ok(b) = serde_json::to_vec_pretty(&self.state.profile)
        {
            if let Some(parent) = p.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            if let Err(e) = file::write(&p, &b) {
                eprintln!("{} {e}", p.display())
            }
        }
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
    pub(super) fn has_parked_terminal(&self, root: &Path, cx: &App) -> bool {
        self.studio.parked.iter().any(|(path, (_, terms))| {
            path.as_ref().is_some_and(|p| p.starts_with(root))
                && terms.views.iter().any(|v| v.read(cx).session.shared.exit().is_none())
        })
    }

    pub(super) fn project_go_root(&self) -> Option<PathBuf> {
        self.studio
            .state
            .profile
            .go_root
            .clone()
            .or_else(|| std::env::var_os("GOROOT").map(PathBuf::from))
            .filter(|path| {
                path.is_absolute()
                    && path
                        .join("bin")
                        .join(if cfg!(windows) { "go.exe" } else { "go" })
                        .is_file()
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
            main = beside("chat-split", main, chat, reverse, 380.)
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
