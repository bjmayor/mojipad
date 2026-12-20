//! The main window: tabs of documents, status bar, dialogs, hot exit.

use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

use gpui_kit::component::{
    ActiveTheme, IconName, Sizable, WindowExt,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Editor, EditorState, Escape, Input, InputEvent, InputState, Position, Replace, Search, TabSize},
    menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenu, PopupMenuItem},
    notification::Notification,
    status_bar::StatusBar,
    tab::{Tab, TabBar},
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use mojipad_core::encoding_rs;
use mojipad_core::encoding::{self, Confidence, Detection, Evidence, LineEnding, TextEncoding};
use mojipad_core::memory::EncodingMemory;
use std::cell::RefCell;
use std::rc::Rc;
use mojipad_core::recent::RecentFiles;
use mojipad_core::mojibake::{self, Repair};
use mojipad_core::file::{self, DiskStamp};
use mojipad_core::session::{Session, SessionStore, SessionTab};
use serde::{Deserialize, Serialize};

use crate::actions::*;

mod studio;
mod runtimes;
mod ai;
mod appearance;
mod bigedit;
mod bigview;
mod hexview;
mod jsontree;
mod notebookview;
mod httpview;
mod lineblame;
mod mdpaste;
mod nextedit;
mod novel;
mod pr;
mod projects;
mod remote;
mod agent_chat;
mod ai_panel;
mod chat;
mod code;
pub use chat::{CmdAnswer as ChatCmdAnswer, CmdState as ChatCmdState, Item as ChatItem, ToolState as ChatToolState};
mod compare;
mod crumbs;
mod csvview;
mod dataview;
mod drawing;
mod fileops;
mod find;
mod folder;
mod icons;
mod ide;
mod intel;
mod lsp;
mod preview;
mod scm;
mod sidebar;
mod start;
mod tabs;
pub use tabs::CloseWhich;
mod terminal;
mod timeline;
mod vcs;
mod vim;
pub use compare::CompareTarget;
use find::{FindBar, FindOption, Marks};
use crate::i18n::{LOCALE, tr};

/// Files above this size open without syntax highlighting.
const HIGHLIGHT_MAX_BYTES: usize = 8 << 20;
/// The editor takes files up to this size (bigger ones open only in the
/// large-file view).
const MAX_FILE_BYTES: u64 = 1 << 30;
const DEFAULT_FONT_SIZE: f32 = 14.0;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
struct Settings {
    hidden_sidebar_tabs: Vec<sidebar::SideView>,
    soft_wrap: bool,
    line_numbers: bool,
    font_size: f32,
    vim_mode: bool,
    /// Use installed language servers for code navigation.
    language_servers: bool,
    /// The server executable chosen per language ("php" → path).
    language_server_paths: std::collections::BTreeMap<String, PathBuf>,
    /// Languages with their language server turned off.
    language_servers_off: Vec<String>,
    /// Languages not to offer installing a server for.
    no_install_prompt: Vec<String>,
    appearance: appearance::Appearance,
    ai: mojipad_core::ai::Settings,
    /// The terminal's shell; the login shell when unset.
    terminal_shell: Option<String>,
    /// Selecting text in the terminal copies it.
    terminal_copy_on_select: bool,
    /// Continue the most recent CLI conversation in the open project.
    terminal_auto_resume: bool,
    /// Show the AI panel when a project opens.
    ai_panel_default_open: bool,
    /// What the AI panel showed last: "claude", "codex" or "chat" (empty: not chosen yet).
    ai_mode: String,
    /// Draw Claude Code's and Codex's conversations in the panel (off: run them in a terminal).
    ai_native: bool,
    /// Of those, the agents ("claude", "codex") that the user switched to a terminal.
    ai_terminal: Vec<String>,
    /// The `claude` program, when it is not on the usual path.
    claude_command: Option<String>,
    /// The `codex` program, when it is not on the PATH.
    codex_command: Option<String>,
    /// Claude in Chrome: `Some(true)` starts Claude Code with `--chrome`, `Some(false)` with
    /// `--no-chrome`, `None` leaves it to Claude Code's own setting.
    claude_chrome: Option<bool>,
    /// Where to look for installed versions of Go, Node …, instead of the home folder (for tests).
    runtime_home: Option<String>,
    /// DeepSeek Harness's `dsh`, when it is not on the PATH or in its app.
    deepseek_command: Option<String>,
    /// Where Claude Code keeps its files, when not `CLAUDE_CONFIG_DIR` / `~/.claude`.
    claude_config_dir: Option<String>,
    /// Underline AI tells in prose (View → Mark AI Tells).
    tells: bool,
    /// Remove AI Tells sends passages of the book's own chapters as style
    /// samples (`None`: not asked yet).
    style_samples: Option<bool>,
    /// Mark words from the sensitive-word lists (View → Mark Sensitive Words).
    sensitive: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            soft_wrap: false,
            hidden_sidebar_tabs: Vec::new(),
            line_numbers: true,
            font_size: DEFAULT_FONT_SIZE,
            vim_mode: false,
            language_servers: true,
            language_server_paths: Default::default(),
            language_servers_off: Vec::new(),
            no_install_prompt: Vec::new(),
            appearance: Default::default(),
            ai: Default::default(),
            terminal_shell: None,
            terminal_copy_on_select: true,
            terminal_auto_resume: true,
            ai_panel_default_open: true,
            ai_mode: String::new(),
            ai_native: true,
            ai_terminal: Vec::new(),
            claude_command: None,
            codex_command: None,
            claude_chrome: None,
            runtime_home: None,
            deepseek_command: None,
            claude_config_dir: None,
            tells: false,
            style_samples: None,
            sensitive: false,
        }
    }
}

/// Why a document opened read-only.
#[derive(Clone, Copy, PartialEq)]
enum ReadOnly {
    Binary,
    DecodeErrors,
    /// A compare tab.
    Compare,
    /// A folder tool's tab.
    Tool,
}

impl ReadOnly {
    fn message(self) -> &'static str {
        match self {
            ReadOnly::Binary => tr(
                "这看起来是二进制文件，已以只读方式打开，避免保存时损坏它。",
                "This looks like a binary file. It was opened read-only so saving can't damage it.",
            ),
            ReadOnly::DecodeErrors => tr(
                "有些字节不符合当前编码，已以只读方式打开，避免保存时丢失数据。可在右下角换一种编码重新打开。",
                "Some bytes are invalid in this encoding. Opened read-only so no data is lost on save. Try reopening with another encoding (bottom right).",
            ),
            ReadOnly::Compare => tr("对比视图不能编辑或保存。", "A comparison can't be edited or saved."),
            ReadOnly::Tool => tr("这个标签页没有可保存的内容。", "This tab has nothing to save."),
        }
    }
}

/// A snapshot of one tab, see [`Workspace::tabs`].
#[derive(Clone, Debug)]
pub struct TabInfo {
    pub title: String,
    pub path: Option<PathBuf>,
    pub dirty: bool,
    pub encoding: TextEncoding,
    pub line_ending: LineEnding,
    pub read_only: bool,
    pub text: String,
    /// What auto-detection said when the file was opened.
    pub detection: Detection,
}

struct Doc {
    id: u64,
    path: Option<PathBuf>,
    untitled_no: usize,
    editor: Entity<EditorState>,
    encoding: TextEncoding,
    line_ending: LineEnding,
    mixed_eol: bool,
    dirty: bool,
    /// Bumped on every edit; compared with `persisted` for hot exit.
    version: u64,
    persisted: u64,
    stamp: Option<DiskStamp>,
    readonly: Option<ReadOnly>,
    changed_on_disk: bool,
    /// Auto-detection result from opening the file (kept when the user
    /// reopens with another encoding, so they can switch back).
    detection: Detection,
    /// Excerpts decoded with the detected encoding and its alternatives.
    previews: Vec<(&'static encoding_rs::Encoding, String)>,
    /// The user confirmed or chose the encoding; no "unsure" banner.
    encoding_settled: bool,
    /// The text looks garbled by an earlier wrong conversion and can be fixed.
    repair: Option<Repair>,
    /// The text contains "锟斤拷"-style remains of an earlier lossy conversion.
    lost_text: bool,
    /// Search highlights, created when first searched.
    find_marks: Option<Marks>,
    /// Tab title instead of the file name (compare tabs).
    custom_title: Option<String>,
    /// CSV / TSV: the table.
    csv: Option<csvview::CsvView>,
    /// The JSON tree beside the text.
    json: Option<jsontree::JsonView>,
    /// A notebook as last read.
    notebook: Option<notebookview::NbCache>,
    /// Lines of a big file, written back into it on save.
    section: Option<bigedit::Section>,
    /// .http: the last response.
    http: Option<httpview::HttpState>,
    /// Who changed each line (status bar).
    line_blame: Option<lineblame::LineBlame>,
    /// The last AI suggestion at the cursor (shared with its provider).
    ai_shown: std::sync::Arc<std::sync::Mutex<Option<mojipad_core::ai::Shown>>>,
    compare: Option<compare::Compare>,
    /// A change Claude Code proposed (`openDiff`), waiting for an answer.
    ide_diff: Option<ide::IdeDiff>,
    /// The language server's problem counter when last applied.
    diag_version: i64,
    /// Find in Folder / Convert to UTF-8 tab.
    panel: Option<folder::Panel>,
    vcs: Option<vcs::VcsInfo>,
    vcs_marks: Option<gpui_kit::component::input::GutterDecorationCollection>,
    vcs_task: Option<Task<()>>,
    /// Link to the language server, shared with the editor's providers.
    lsp: lsp::LspDocRef,
    lsp_task: Option<Task<()>>,
    /// Vim block cursor.
    vim_block: Option<gpui_kit::component::input::RangeDecorationCollection>,
    vim_block_at: Option<std::ops::Range<usize>>,
    /// Merge conflict blocks in the text.
    conflicts: scm::DocConflicts,
    /// Markdown, HTML, JSON … (from the file name).
    kind: preview::Kind,
    /// Text, preview or both.
    view: preview::View,
    scene: preview::SceneCache,
    /// Zoom and pan of a drawing or mind map.
    viewport: drawing::Viewport,
    /// The matching tags at the caret.
    tag_marks: Option<gpui_kit::component::input::RangeDecorationCollection>,
    tag_at: Option<(u64, usize)>,
    /// Word counts (status bar), cached.
    counts: novel::CountCache,
    _sub: Subscription,
}

impl Doc {
    fn title(&self) -> String {
        if let Some(t) = &self.custom_title {
            return t.clone();
        }
        match &self.path {
            Some(p) => p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
            None => format!("{} {}", tr("未命名", "Untitled"), self.untitled_no),
        }
    }
}

/// Initial contents of a new tab.
struct DocInit {
    path: Option<PathBuf>,
    text: String,
    encoding: TextEncoding,
    line_ending: LineEnding,
    mixed_eol: bool,
    dirty: bool,
    stamp: Option<DiskStamp>,
    readonly: Option<ReadOnly>,
    cursor: Option<(u32, u32)>,
    detection: Detection,
    previews: Vec<(&'static encoding_rs::Encoding, String)>,
    encoding_settled: bool,
    repair: Option<Repair>,
    lost_text: bool,
}

impl DocInit {
    fn empty() -> Self {
        Self {
            path: None,
            text: String::new(),
            encoding: TextEncoding::UTF8,
            line_ending: LineEnding::platform_default(),
            mixed_eol: false,
            dirty: false,
            stamp: None,
            readonly: None,
            cursor: None,
            detection: Detection::user_choice(TextEncoding::UTF8),
            previews: Vec::new(),
            encoding_settled: true,
            repair: None,
            lost_text: false,
        }
    }

    fn from_loaded(path: PathBuf, l: file::Loaded) -> Self {
        let d = l.decoded;
        let readonly = if d.binary {
            Some(ReadOnly::Binary)
        } else if d.had_errors {
            Some(ReadOnly::DecodeErrors)
        } else {
            None
        };
        let repair = if d.binary { None } else { mojibake::find_repair(&d.text) };
        let lost_text = !d.binary && !d.had_errors && mojibake::has_lost_text(&d.text);
        Self {
            repair,
            lost_text,
            path: Some(path),
            text: d.text,
            encoding: d.encoding,
            line_ending: d.line_ending,
            mixed_eol: d.mixed_line_endings,
            dirty: false,
            stamp: Some(l.stamp),
            readonly,
            cursor: None,
            encoding_settled: l.preferred || d.detection.confidence > Confidence::Low,
            detection: d.detection,
            previews: l.previews,
        }
    }
}

pub struct Workspace {
    docs: Vec<Doc>,
    active: usize,
    next_id: u64,
    next_untitled: usize,
    settings: Settings,
    /// Appearance settings changed: apply at the next frame.
    appearance_dirty: bool,
    /// The themes folder is being watched.
    themes_watched: bool,
    /// Editor settings (wrap, line numbers) changed.
    editors_dirty: bool,
    data_dir: PathBuf,
    store: SessionStore,
    /// Encodings the user picked by hand, per file.
    memory: Rc<RefCell<EncodingMemory>>,
    recent: Rc<RefCell<RecentFiles>>,
    projects: Rc<RefCell<RecentFiles>>,
    /// Where files from servers are copied (resolved once).
    remote_cache: std::cell::OnceCell<PathBuf>,
    saved: Rc<RefCell<crate::windows::SavedProjects>>,
    /// The settings as last saved or received, to notice changes.
    settings_json: String,
    /// This window was closed: its session folder is gone, don't write it.
    closed: bool,
    rendered_once: bool,
    /// Picks up problems and server-pushed edits.
    intel_poll: Option<Task<()>>,
    /// Two editors side by side: the other pane's document, and which
    /// side the active one is on.
    split: Option<(u64, bool)>,
    crumbs: crumbs::CrumbCache,
    /// What the last rename / format got back (test failure messages).
    lsp_trace: String,
    /// The selection last reported to Claude Code.
    ide_selection: Option<(PathBuf, std::ops::Range<usize>)>,
    /// Where the window is, for the next launch.
    pub(crate) last_bounds: Option<Bounds<Pixels>>,
    find: FindBar,
    vim: mojipad_core::vim::Vim,
    /// The document vim state belongs to (reset on tab switch).
    vim_doc: u64,
    cmdline: Entity<InputState>,
    cmdline_open: bool,
    sidebar: sidebar::Sidebar,
    code: code::CodeNav,
    lsp: lsp::LspState,
    scm: scm::Scm,
    ai: ai::Ai,
    /// Archify is rendering.
    archify_busy: bool,
    terms: terminal::Terminals,
    /// Claude Code and Codex sessions shown in the AI panel, not in the bottom terminal list.
    ai_agents: Vec<ai_panel::HostedAgent>,
    /// The native Claude Code conversations, one per project.
    agent_chats: Vec<agent_chat::AgentChat>,
    runtime_cache: runtimes::RuntimeCache,
    studio: studio::Studio,
    chat: chat::Chat,
    /// In-window project switches keep conversations and drafts separate.
    project_chats: std::collections::HashMap<PathBuf, chat::Chat>,
    timeline: timeline::Timeline,
    /// Writing mode (`novel.toml`) and focus mode.
    novel: novel::Novel,
    /// How Markdown shows (text, side by side, preview): the last choice,
    /// for every Markdown tab — reading a book stays reading.
    md_view: preview::View,
    quick: sidebar::QuickOpen,
    /// Predict Next Edit.
    next: nextedit::State,
    /// The pointer is over a Quick Open result (don't close on blur).
    quick_hovered: bool,
    persist_task: Option<Task<()>>,
    go_to_line: Entity<InputState>,
    focus: FocusHandle,
    _subs: Vec<Subscription>,
}

/// Where settings and the hot-exit session live. `MOJIPAD_DATA_DIR`
/// overrides it (manual testing).
pub fn default_data_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("MOJIPAD_DATA_DIR") {
        return PathBuf::from(d);
    }
    dirs::data_dir().unwrap_or_else(std::env::temp_dir).join("Mojipad")
}

/// Same file state, at the millisecond precision the session stores.
fn same_stamp(a: &DiskStamp, b: &DiskStamp) -> bool {
    a.len == b.len && mtime_ms(a) == mtime_ms(b)
}

fn tld() -> Option<&'static [u8]> {
    encoding::tld_for_locale(&LOCALE)
}

fn mtime_ms(st: &DiskStamp) -> Option<u128> {
    st.modified.and_then(|m| m.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_millis())
}

/// Syntax for highlighting, as a token syntect understands (usually the
/// file extension).
fn language_for(path: Option<&Path>, len: usize) -> Option<String> {
    if len > HIGHLIGHT_MAX_BYTES {
        return None;
    }
    let path = path?;
    let name = path.file_name()?.to_string_lossy().to_ascii_lowercase();
    let special = match name.as_str() {
        "makefile" | "gnumakefile" => Some("Makefile"),
        "dockerfile" => Some("Dockerfile"),
        "cmakelists.txt" => Some("cmake"),
        ".bashrc" | ".zshrc" | ".profile" | ".bash_profile" => Some("bash"),
        _ => None,
    };
    if let Some(s) = special {
        return Some(s.to_string());
    }
    let ext = path.extension()?.to_string_lossy().to_ascii_lowercase();
    match ext.as_str() {
        "txt" | "text" | "log" => None,
        _ => Some(ext),
    }
}

/// Human name for the status bar.
fn language_label(token: &str) -> String {
    let name = match token.to_ascii_lowercase().as_str() {
        "rs" => "Rust",
        "py" | "pyw" => "Python",
        "js" | "mjs" | "cjs" => "JavaScript",
        "jsx" => "JavaScript (JSX)",
        "ts" | "mts" | "cts" => "TypeScript",
        "tsx" => "TypeScript (TSX)",
        "json" | "jsonc" => "JSON",
        "md" | "markdown" => "Markdown",
        "html" | "htm" => "HTML",
        "css" => "CSS",
        "scss" => "SCSS",
        "c" | "h" => "C",
        "cpp" | "cc" | "cxx" | "hpp" | "hh" => "C++",
        "cs" => "C#",
        "go" => "Go",
        "java" => "Java",
        "kt" | "kts" => "Kotlin",
        "swift" => "Swift",
        "rb" => "Ruby",
        "php" => "PHP",
        "sh" | "bash" | "zsh" => "Shell",
        "ps1" => "PowerShell",
        "bat" | "cmd" => "Batch",
        "yaml" | "yml" => "YAML",
        "toml" => "TOML",
        "xml" | "plist" | "svg" => "XML",
        "sql" => "SQL",
        "lua" => "Lua",
        "ini" | "cfg" | "conf" => "INI",
        "makefile" => "Makefile",
        "dockerfile" => "Dockerfile",
        "cmake" => "CMake",
        "diff" | "patch" => "Diff",
        _ => return token.to_ascii_uppercase(),
    };
    name.to_string()
}

impl Workspace {
    pub fn new(dir: PathBuf, initial: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::new_in(dir, crate::windows::FIRST_SLOT, initial, window, cx)
    }

    /// A window whose session lives in the data dir's `slot` folder.
    pub fn new_in(dir: PathBuf, slot: &str, initial: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        crate::trace::mark("window: workspace starts");
        let store = SessionStore::new(dir.join(slot));
        let settings: Settings = std::fs::read(dir.join("settings.json"))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        let go_to_line = cx.new(|cx| InputState::new(window, cx));
        let focus = cx.focus_handle();

        let subs = vec![
            cx.observe_window_appearance(window, |this, window, cx| this.system_appearance_changed(window, cx)),
            cx.observe_window_activation(window, |this, window, cx| {
                if window.is_window_active() {
                    crate::windows::touched(window.window_handle(), cx);
                    if let Some(root) = &this.sidebar.root {
                        this.projects.borrow_mut().add(root);
                    }
                    this.check_disk(window, cx);
                    this.timeline_snapshot(cx);
                    this.scm_refresh(cx);
                }
            }),
        ];

        let shared = crate::windows::shared(&dir, cx);
        crate::actions::set_menus(cx, shared.recent.borrow().paths());
        let settings_json = serde_json::to_string(&settings).unwrap_or_default();
        let find = FindBar::new(window, cx);
        let (cmdline, cmdline_sub) = Self::new_cmdline(window, cx);
        let quick = sidebar::QuickOpen::new(window, cx);
        let scm = scm::Scm::new(window, cx);
        // Keys go to the system keychain, except for test / portable data
        // folders.
        let default_dir = dirs::data_dir().map(|d| d.join("Mojipad"));
        let key_store = mojipad_core::ai::KeyStore::new(dir.join("ai-keys.json"), default_dir.as_deref() != Some(dir.as_path()));
        let ai = ai::Ai::new(key_store, window, cx);
        let chat = chat::Chat::new(window, cx);
        let weak = cx.weak_entity();
        let intercept = cx.intercept_keystrokes(move |ev, window, cx| {
            crate::trace::key_pressed();
            let _ = weak.update(cx, |this, cx| {
                if !this.studio_key(ev,window,cx) && !this.term_intercept(ev, window, cx) && !this.next_edit_intercept(ev, window, cx) && !this.http_intercept(ev, window, cx) && !this.chat_intercept(ev, window, cx) && !this.quick_intercept(ev, cx) && !this.markdown_intercept(ev, window, cx) {
                    this.vim_intercept(ev, window, cx)
                }
            });
        });
        let mut this = Self {
            docs: Vec::new(),
            active: 0,
            next_id: 1,
            next_untitled: 1,
            settings,
            appearance_dirty: false,
            themes_watched: false,
            editors_dirty: false,
            data_dir: dir,
            store,
            memory: shared.memory,
            recent: shared.recent,
            projects: shared.projects,
            remote_cache: Default::default(),
            saved: shared.saved,
            settings_json,
            closed: false,
            rendered_once: false,
            intel_poll: None,
            split: None,
            crumbs: Default::default(),
            lsp_trace: String::new(),
            ide_selection: None,
            last_bounds: None,
            find,
            vim: mojipad_core::vim::Vim::new(),
            vim_doc: 0,
            cmdline,
            cmdline_open: false,
            sidebar: Default::default(),
            code: Default::default(),
            lsp: Default::default(),
            scm,
            ai,
            archify_busy: false,
            terms: Default::default(),
            ai_agents: Vec::new(),
            agent_chats: Vec::new(),
            runtime_cache: Default::default(),
            studio: Default::default(),
            chat,
            project_chats: Default::default(),
            timeline: Default::default(),
            novel: Default::default(),
            md_view: Default::default(),
            quick,
            next: Default::default(),
            quick_hovered: false,
            persist_task: None,
            go_to_line,
            focus,
            _subs: subs,
        };
        crate::trace::mark("window: parts created");
        this._subs.push(cmdline_sub);
        this._subs.push(intercept);
        this.apply_appearance(window, cx);
        crate::trace::mark("window: theme applied");
        this.watch_themes(cx);
        this.restore_session(window, cx);
        crate::trace::mark("window: session restored");
        // A project from last time is a project opened, as far as the AI panel goes.
        this.ai_panel_on_project(window, cx);
        this.start_index(cx);
        this.novel_load(cx);
        for p in initial {
            this.open_path(p, window, cx);
        }
        if this.docs.is_empty() {
            this.new_file(window, cx);
        }
        this.after_tab_change(window, cx);
        crate::trace::mark("window: files opened");
        // Screenshots: open the find bar with a query (debug builds only;
        // "re:" prefix = regex, "|" separates the replacement).
        // Screenshots: "scm", "history", "file-history" or "blame".
        // Screenshots (`shots` builds, release too): MOJIPAD_PERF_TYPE=1
        // types into the editor, then shows Help → Performance.
        #[cfg(feature = "shots")]
        if std::env::var_os("MOJIPAD_PERF_TYPE").is_some() {
            cx.spawn_in(window, async move |this, cx| {
                cx.background_executor().timer(Duration::from_millis(800)).await;
                for i in 0..40 {
                    let key = if i % 10 == 9 { "enter" } else { "a" };
                    let _ = cx.update(|window, cx| window.dispatch_keystroke(Keystroke::parse(key).unwrap(), cx));
                    cx.background_executor().timer(Duration::from_millis(40)).await;
                }
                let _ = this.update_in(cx, |this, window, cx| this.show_performance(window, cx));
            })
            .detach();
        }
        #[cfg(debug_assertions)]
        if let Ok(what) = std::env::var("MOJIPAD_DEBUG_VIEW") {
            // After the folders given at launch are open.
            cx.spawn_in(window, async move |this, cx| {
                cx.background_executor().timer(Duration::from_millis(800)).await;
                if what == "http-send" {
                    let _ = this.update_in(cx, |this, window, cx| this.http_send(window, cx));
                    return;
                }
                if what == "focus" {
                    let _ = this.update_in(cx, |this, window, cx| this.toggle_focus(window, cx));
                    return;
                }
                let _ = this.update(cx, |this, cx| this.debug_view(&what, cx));
            })
            .detach();
        }
        // Screenshots: ask the chat panel something (after the folder opens).
        #[cfg(debug_assertions)]
        if let Ok(q) = std::env::var("MOJIPAD_DEBUG_CHAT") {
            cx.spawn_in(window, async move |this, cx| {
                cx.background_executor().timer(Duration::from_millis(900)).await;
                let _ = this.update_in(cx, |this, window, cx| this.chat_ask(&q, window, cx));
            })
            .detach();
        }
        // Screenshots: open a terminal and run a command in it.
        #[cfg(debug_assertions)]
        if let Ok(cmd) = std::env::var("MOJIPAD_DEBUG_TERMINAL") {
            // After the folders given at launch are open, so it starts in one.
            cx.spawn_in(window, async move |this, cx| {
                cx.background_executor().timer(Duration::from_millis(800)).await;
                let _ = this.update_in(cx, |this, window, cx| {
                    this.new_terminal(None, window, cx);
                    if let Some(v) = this.terms.views.last() {
                        v.read(cx).session.write(format!("{cmd}\r").into_bytes());
                    }
                });
            })
            .detach();
        }
        #[cfg(debug_assertions)]
        if let Ok(what) = std::env::var("MOJIPAD_DEBUG_AI") {
            cx.defer_in(window, move |this, window, cx| this.ai_debug(&what, window, cx));
        }
        #[cfg(debug_assertions)]
        if let Ok(what) = std::env::var("MOJIPAD_DEBUG_SCM") {
            cx.defer_in(window, move |this, window, cx| match what.as_str() {
                "history" | "file-history" | "blame" => {
                    match what.as_str() {
                        "history" => this.open_history(false, window, cx),
                        "file-history" => this.open_history(true, window, cx),
                        _ => this.open_blame(window, cx),
                    }
                    this.scm_fill_now(cx);
                }
                "files" => {
                    this.scm_refresh_now(cx);
                    if let Some(src) = this.sidebar.root.as_ref().map(|r| r.join("src")).filter(|d| d.is_dir()) {
                        this.toggle_tree_dir(&src, cx);
                    }
                }
                _ => {
                    this.show_source_control(window, cx);
                    this.scm_refresh_now(cx);
                }
            });
        }
        #[cfg(debug_assertions)]
        if std::env::var_os("MOJIPAD_DEBUG_SETTINGS").is_some() {
            cx.defer_in(window, |this, window, cx| this.open_settings(window, cx));
        }
        #[cfg(debug_assertions)]
        if let Ok(q) = std::env::var("MOJIPAD_DEBUG_FIND") {
            cx.defer_in(window, move |this, window, cx| this.debug_find(&q, window, cx));
        }
        #[cfg(debug_assertions)]
        if let Ok(q) = std::env::var("MOJIPAD_DEBUG_CODE") {
            cx.defer_in(window, move |this, window, cx| {
                let (what, name) = q.split_once(':').unwrap_or(("def", q.as_str()));
                this.debug_code(what, name, window, cx);
            });
        }
        #[cfg(debug_assertions)]
        if let Ok(q) = std::env::var("MOJIPAD_DEBUG_QUICK") {
            cx.defer_in(window, move |this, window, cx| this.debug_quick_open(&q, window, cx));
        }
        #[cfg(debug_assertions)]
        if let Ok(q) = std::env::var("MOJIPAD_DEBUG_FOLDER") {
            cx.defer_in(window, move |this, window, cx| {
                if q == "convert" {
                    this.open_convert_folder(window, cx);
                    this.debug_scan_now();
                } else {
                    this.open_find_in_folder(window, cx);
                    if let Some(folder::Panel::Search(p)) = this.docs[this.active].panel.as_ref() {
                        let input = p.query.clone();
                        input.update(cx, |i, cx| i.set_value(q.clone(), window, cx));
                    }
                    let id = this.docs[this.active].id;
                    this.start_search(id, window, cx);
                }
            });
        }
        #[cfg(debug_assertions)]
        if std::env::var_os("MOJIPAD_DEBUG_COMPARE").is_some()
            && let Some(doc) = this.docs.get_mut(this.active)
            && let Some(st) = doc.path.as_deref().and_then(mojipad_core::vcs::status)
        {
            let base = st.base.map(|b| mojipad_core::diff::normalize_newlines(&String::from_utf8_lossy(&b)));
            doc.vcs = Some(vcs::VcsInfo { kind: st.kind, branch: st.branch, base });
            cx.defer_in(window, |this, window, cx| this.compare_with(CompareTarget::LastCommit, window, cx));
        }
        this
    }

    // ---------------------------------------------------------------------
    // Read API (status for embedders and tests)

    /// One entry per tab, in order.
    pub fn tabs(&self, cx: &App) -> Vec<TabInfo> {
        self.docs
            .iter()
            .map(|d| TabInfo {
                title: d.title(),
                path: d.path.clone(),
                dirty: d.dirty,
                encoding: d.encoding,
                line_ending: d.line_ending,
                read_only: d.readonly.is_some(),
                text: d.editor.read(cx).text().to_string(),
                detection: d.detection.clone(),
            })
            .collect()
    }

    /// Select bytes `r` in the active tab (tests).
    pub fn select_range_for_test(&mut self, r: std::ops::Range<usize>, cx: &mut Context<Self>) {
        if let Some(d) = self.docs.get(self.active) {
            d.editor.update(cx, |e, cx| e.set_selected_range(r, cx));
        }
    }

    /// Put the caret at `offset` in the active tab (tests, scripting).
    pub fn set_cursor_offset(&mut self, offset: usize, cx: &mut Context<Self>) {
        if let Some(d) = self.docs.get(self.active) {
            d.editor.update(cx, |e, cx| e.set_selected_range(offset..offset, cx));
        }
    }

    /// 0-based line of the caret in the active tab.
    pub fn cursor_line(&self, cx: &App) -> usize {
        self.docs.get(self.active).map_or(0, |d| d.editor.read(cx).cursor_position().line as usize)
    }

    /// The selected text in the active tab.
    pub fn selected_text(&self, cx: &App) -> String {
        self.docs.get(self.active).map(|d| d.editor.read(cx).selected_text().to_string()).unwrap_or_default()
    }

    /// Branch of the active document's Git/SVN working copy, once known.
    pub fn vcs_branch(&self) -> Option<String> {
        self.docs.get(self.active)?.vcs.as_ref()?.branch.clone()
    }

    pub fn active_index(&self) -> usize {
        self.active
    }

    // ---------------------------------------------------------------------
    // Documents

    fn add_doc(&mut self, di: DocInit, window: &mut Window, cx: &mut Context<Self>) -> usize {
        let id = self.next_id;
        self.next_id += 1;
        let untitled_no = if di.path.is_none() {
            self.next_untitled += 1;
            self.next_untitled - 1
        } else {
            0
        };
        let language = language_for(di.path.as_deref(), di.text.len());
        let kind = preview::Kind::of(di.path.as_deref());
        let s = self.settings.clone();
        let text = di.text;
        let editor = cx.new(|cx| {
            let mut st = EditorState::new(window, cx)
                .line_number(s.line_numbers)
                .soft_wrap(s.soft_wrap)
                .show_whitespaces(s.appearance.show_whitespace)
                .tab_size(TabSize { tab_size: 4, hard_tabs: false })
                // ⌘F opens our find bar (regex support) instead.
                .searchable(false);
            st.set_value(text, window, cx);
            if let Some(lang) = &language {
                st.set_highlighter(lang.clone(), cx);
            }
            if let Some((line, col)) = di.cursor {
                st.set_cursor_position(Position::new(line, col), window, cx);
            }
            st
        });
        let sub = cx.subscribe(&editor, move |this, _, ev: &InputEvent, cx| {
            if matches!(ev, InputEvent::Change)
                && let Some(d) = this.docs.iter_mut().find(|d| d.id == id)
            {
                d.dirty = true;
                d.version += 1;
                this.schedule_persist(cx);
                if this.docs.get(this.active).is_some_and(|d| d.id == id) {
                    this.find_doc_changed(cx);
                }
                this.schedule_vcs_marks(id, cx);
                this.schedule_conflict_scan(id, false, cx);
                this.schedule_lsp_sync(id, cx);
                this.next_edit_changed(id, cx);
                this.novel_doc_changed(id, cx);
            }
            cx.notify();
        });
        self.docs.push(Doc {
            id,
            path: di.path,
            untitled_no,
            editor,
            encoding: di.encoding,
            line_ending: di.line_ending,
            mixed_eol: di.mixed_eol,
            dirty: di.dirty,
            version: 0,
            persisted: if di.dirty { u64::MAX } else { 0 },
            stamp: di.stamp,
            readonly: di.readonly,
            changed_on_disk: false,
            detection: di.detection,
            previews: di.previews,
            encoding_settled: di.encoding_settled,
            repair: di.repair,
            lost_text: di.lost_text,
            find_marks: None,
            custom_title: None,
            ai_shown: Default::default(),
            csv: None,
            json: None,
            notebook: None,
            section: None,
            http: None,
            line_blame: None,
            compare: None,
            ide_diff: None,
            diag_version: 0,
            panel: None,
            vcs: None,
            vcs_marks: None,
            vcs_task: None,
            lsp: Default::default(),
            lsp_task: None,
            vim_block: None,
            vim_block_at: None,
            conflicts: Default::default(),
            kind: kind.clone(),
            view: if kind == preview::Kind::Markdown { self.md_view } else { preview::View::initial(&kind) },
            scene: None,
            viewport: Default::default(),
            tag_marks: None,
            tag_at: None,
            counts: Default::default(),
            _sub: sub,
        });
        let ix = self.docs.len() - 1;
        self.install_code_nav(ix, cx);
        self.install_intel(ix, window, cx);
        self.lsp_attach(id, cx);
        ix
    }

    fn new_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.active = self.add_doc(DocInit::empty(), window, cx);
    }

    pub fn open_path(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        // ssh://host/path (from the command line, Open Recent …).
        if let Some(t) = path.to_str().filter(|s| s.starts_with("ssh://")).and_then(mojipad_core::remote::Target::parse) {
            self.open_remote(t, window, cx);
            return;
        }
        let path = mojipad_core::file::canonical(&path);
        if let Some(ix) = self.docs.iter().position(|d| d.path.as_ref() == Some(&path)) {
            self.activate(ix, window, cx);
            return;
        }
        // A remote file's local copy: read it from the server again.
        if let Some(t) = self.remote_of(&path) {
            self.open_remote(t, window, cx);
            return;
        }
        if path.is_dir() {
            self.open_folder(path, window, cx);
            return;
        }
        if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("xmind")) {
            if let Some(ix) = self.docs.iter().position(|d| matches!(&d.panel, Some(folder::Panel::MindMap(m)) if m.path == path)) {
                self.activate(ix, window, cx);
            } else {
                self.open_xmind(path, window, cx);
            }
            return;
        }
        self.open_path_with(path, false, window, cx);
    }

    /// Open a file; big ones in the large-file view unless `editor`.
    fn open_path_with(&mut self, path: PathBuf, editor: bool, window: &mut Window, cx: &mut Context<Self>) {
        let len = std::fs::metadata(&path).map_or(0, |m| m.len());
        // Databases and Parquet files: tables.
        if !editor && dataview::is_data(&path) {
            self.open_data(path, window, cx);
            return;
        }
        // Binary files: bytes, not garbled text.
        if !editor && hexview::looks_binary(&path) {
            self.open_hex(path, window, cx);
            return;
        }
        if bigview::opens_big(&path, len) && !editor {
            self.open_big(path, 0, window, cx);
            return;
        }
        if len > MAX_FILE_BYTES {
            self.notify_error(tr("超过 1 GB 的文件只能用大文件查看方式打开。", "Files over 1 GB open only in the large-file view."), window, cx);
            return;
        }
        let remembered = self.memory.borrow().get(&path);
        match file::load_preferring(&path, tld(), remembered) {
            Ok(l) => {
                self.add_recent(&path, cx);
                // Replace the pristine empty tab the app starts with.
                let replace = self.docs.len() == 1 && {
                    let d = &self.docs[0];
                    d.path.is_none() && !d.dirty && d.editor.read(cx).text().len() == 0
                };
                let ix = self.add_doc(DocInit::from_loaded(path, l), window, cx);
                let id = self.docs[ix].id;
                self.refresh_vcs(id, cx);
                self.schedule_conflict_scan(id, true, cx);
                if replace {
                    self.docs.remove(0);
                    self.active = ix - 1;
                } else {
                    self.active = ix;
                }
                self.after_tab_change(window, cx);
                self.schedule_persist(cx);
            }
            Err(e) => {
                let msg = format!("{}{}: {e}", tr("无法打开 ", "Can't open "), path.display());
                self.notify_error(msg, window, cx);
            }
        }
    }

    fn doc_ix(&self, id: u64) -> Option<usize> {
        self.docs.iter().position(|d| d.id == id)
    }

    fn activate(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if ix < self.docs.len() {
            // The other pane's document: the panes swap roles.
            if let Some((other, left)) = self.split
                && self.docs[ix].id == other
                && let Some(cur) = self.docs.get(self.active).map(|d| d.id)
            {
                self.split = Some((cur, !left));
            }
            self.active = ix;
            let d = &mut self.docs[ix];
            if d.kind == preview::Kind::Markdown && d.panel.is_none() && d.compare.is_none() {
                d.view = self.md_view;
            }
            self.after_tab_change(window, cx);
        }
    }

    fn after_tab_change(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.next_edit_tab_changed(cx);
        let Some(doc) = self.docs.get(self.active) else { return };
        let title = match self.sidebar.root.as_ref().and_then(|r| r.file_name()) {
            Some(f) => format!("{} — {} — Mojipad", doc.title(), f.to_string_lossy()),
            None => format!("{} — Mojipad", doc.title()),
        };
        window.set_window_title(&title);
        let focus = doc.editor.focus_handle(cx);
        if !self.find.open && doc.panel.is_none() {
            window.defer(cx, move |window, cx| focus.focus(window, cx));
        }
        if doc.id != self.vim_doc {
            self.vim_doc = doc.id;
            self.vim.reset();
        }
        self.find_doc_changed(cx);
        cx.notify();
    }

    fn add_recent(&mut self, path: &Path, cx: &mut Context<Self>) {
        let changed = self.recent.borrow_mut().add(path);
        if changed {
            crate::actions::set_menus(cx, self.recent.borrow().paths());
        }
    }

    /// Recently opened files, most recent first.
    pub fn recent_files(&self) -> Vec<PathBuf> {
        self.recent.borrow().paths().to_vec()
    }

    fn close_tab(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ix) = self.doc_ix(id) else { return };
        if !self.docs[ix].dirty {
            self.remove_tab(id, window, cx);
            return;
        }
        let name = self.docs[ix].title();
        let view = cx.entity();
        window.open_dialog(cx, move |dialog, _, _| {
            let (v1, v2) = (view.clone(), view.clone());
            dialog
                .title(format!("{}「{name}」{}", tr("要保存对", "Save changes to \""), tr("的修改吗？", "\"?")))
                .child(tr("不保存的话，修改会丢失。", "Your changes will be lost if you don't save them."))
                .footer(
                    h_flex()
                        .w_full()
                        .gap_2()
                        .justify_end()
                        .child(Button::new("dont-save").label(tr("不保存", "Don't Save")).on_click(
                            move |_, window, cx| {
                                window.close_dialog(cx);
                                v1.update(cx, |this, cx| this.remove_tab(id, window, cx));
                            },
                        ))
                        .child(
                            Button::new("cancel")
                                .label(tr("取消", "Cancel"))
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(Button::new("save").primary().label(tr("保存", "Save")).on_click(
                            move |_, window, cx| {
                                window.close_dialog(cx);
                                v2.update(cx, |this, cx| this.save(id, false, true, window, cx));
                            },
                        )),
                )
        });
    }

    fn remove_tab(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ix) = self.doc_ix(id) else { return };
        self.detach_doc(ix);
        self.docs.remove(ix);
        if self.docs.is_empty() {
            self.new_file(window, cx);
        } else if self.active >= ix && self.active > 0 {
            self.active -= 1;
        }
        self.after_tab_change(window, cx);
        self.schedule_persist(cx);
    }

    fn detach_doc(&mut self, ix: usize) {
        // Closing Claude's proposal rejects it.
        if let Some(asker) = self.docs[ix].ide_diff.as_mut().and_then(|d| d.call.take()) {
            asker.answer(false);
        }
        self.lsp_closed(ix);
    }

    // ---------------------------------------------------------------------
    // Saving

    /// Save a document. `close_after` closes the tab once saved.
    fn save(&mut self, id: u64, save_as: bool, close_after: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ix) = self.doc_ix(id) else { return };
        let doc = &self.docs[ix];
        if doc.section.is_some() && !save_as {
            return self.save_section(id, window, cx);
        }
        // Writing back a binary file or one with undecodable bytes would
        // corrupt it; only after "Edit Anyway" is that the user's call.
        if let Some(r @ (ReadOnly::Compare | ReadOnly::Tool)) = doc.readonly {
            return self.notify_error(r.message(), window, cx);
        }
        if doc.readonly.is_some() {
            self.notify_error(
                tr(
                    "这个文件以只读方式打开，没有保存。如确实要改，先点上方的「仍要编辑」。",
                    "This file is open read-only and was not saved. Click \"Edit Anyway\" above first.",
                ),
                window,
                cx,
            );
            return;
        }
        match (&doc.path, save_as) {
            (Some(p), false) => {
                let p = p.clone();
                self.write_doc(id, p, close_after, window, cx);
            }
            _ => {
                let dir = doc
                    .path
                    .as_ref()
                    .and_then(|p| p.parent().map(Path::to_path_buf))
                    .or_else(dirs::document_dir)
                    .unwrap_or_else(|| PathBuf::from("."));
                let name = match &doc.path {
                    Some(p) => p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
                    None => format!("{}.txt", doc.title()),
                };
                let rx = cx.prompt_for_new_path(&dir, Some(&name));
                cx.spawn_in(window, async move |this, cx| {
                    if let Ok(Ok(Some(path))) = rx.await {
                        let _ = this.update_in(cx, |this, window, cx| {
                            this.write_doc(id, path, close_after, window, cx)
                        });
                    }
                })
                .detach();
            }
        }
    }

    fn write_doc(&mut self, id: u64, path: PathBuf, close_after: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ix) = self.doc_ix(id) else { return };
        let doc = &self.docs[ix];
        let text = doc.editor.read(cx).text().to_string();
        let out = encoding::encode(&text, doc.encoding, doc.line_ending);
        if !out.unmappable.is_empty() {
            self.confirm_unmappable(id, path, out.unmappable, close_after, window, cx);
            return;
        }
        match file::write(&path, &out.bytes) {
            Ok(st) => {
                if self.remote_of(&path).is_some() {
                    self.upload_remote(path.clone(), out.bytes.clone(), false, window, cx);
                }
                self.add_recent(&path, cx);
                let doc = &mut self.docs[ix];
                let path_changed = doc.path.as_ref() != Some(&path);
                doc.path = Some(path);
                doc.stamp = Some(st);
                doc.dirty = false;
                doc.changed_on_disk = false;
                doc.mixed_eol = false;
                if path_changed {
                    doc.kind = preview::Kind::of(doc.path.as_deref());
                }
                if path_changed && let Some(lang) = language_for(doc.path.as_deref(), text.len()) {
                    doc.editor.update(cx, |e, cx| e.set_highlighter(lang, cx));
                }
                self.refresh_vcs(id, cx);
                if path_changed {
                    self.refresh_tree(cx);
                    if let Some(ix) = self.doc_ix(id) {
                        self.install_code_nav(ix, cx);
                        self.install_intel(ix, window, cx);
                    }
                    self.lsp_attach(id, cx);
                }
                if let Some(p) = self.doc_ix(id).and_then(|ix| self.docs[ix].path.clone()) {
                    self.index_saved(&p, &text);
                    self.novel_saved(&p, cx);
                }
                self.lsp_saved(id, cx);
                self.scm_refresh(cx);
                if close_after {
                    self.remove_tab(id, window, cx);
                } else {
                    self.after_tab_change(window, cx);
                }
                self.schedule_persist(cx);
            }
            Err(e) => {
                let msg = format!("{}{e}", tr("保存失败：", "Save failed: "));
                self.notify_error(msg, window, cx);
            }
        }
    }

    /// The text has characters the file's encoding can't store. Never drop
    /// them silently: say which, and offer an encoding that can.
    fn confirm_unmappable(
        &mut self,
        id: u64,
        path: PathBuf,
        chars: Vec<char>,
        close_after: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ix) = self.doc_ix(id) else { return };
        let enc = self.docs[ix].encoding;
        let shown: String = chars.iter().take(30).flat_map(|c| [*c, ' ']).collect();
        let more = if chars.len() > 30 { "…" } else { "" };
        let gb = enc.encoding == encoding_rs::GBK;
        let view = cx.entity();
        window.open_dialog(cx, move |dialog, _, _| {
            let alts: Vec<(&'static encoding_rs::Encoding, &'static str)> = if gb {
                vec![(encoding_rs::GB18030, "GB18030"), (encoding_rs::UTF_8, "UTF-8")]
            } else {
                vec![(encoding_rs::UTF_8, "UTF-8")]
            };
            let mut footer = h_flex().w_full().gap_2().justify_end().child(
                Button::new("cancel")
                    .label(tr("取消", "Cancel"))
                    .on_click(|_, window, cx| window.close_dialog(cx)),
            );
            for (i, (alt, name)) in alts.into_iter().enumerate() {
                let view = view.clone();
                let path = path.clone();
                footer = footer.child(
                    Button::new(SharedString::from(format!("save-as-alt-{i}")))
                        .when(i == 0, |b| b.primary())
                        .label(format!("{}{name}{}", tr("改用 ", "Save as "), tr(" 保存", "")))
                        .on_click(move |_, window, cx| {
                            window.close_dialog(cx);
                            let path = path.clone();
                            view.update(cx, |this, cx| {
                                if let Some(ix) = this.doc_ix(id) {
                                    this.docs[ix].encoding = TextEncoding::new(alt);
                                }
                                this.write_doc(id, path, close_after, window, cx);
                            });
                        }),
                );
            }
            dialog
                .title(format!(
                    "{} {} {}",
                    tr("编码", "The encoding"),
                    enc.label(),
                    tr("无法保存这些字符", "can't store these characters")
                ))
                .child(
                    v_flex()
                        .gap_2()
                        .child(div().text_lg().child(format!("{shown}{more}")))
                        .child(tr(
                            "为了不丢字，请换一种能表示它们的编码保存。",
                            "To avoid losing them, save with an encoding that can represent them.",
                        )),
                )
                .footer(footer)
        });
    }

    // ---------------------------------------------------------------------
    // Encoding and line endings

    /// Reopen the active file with `enc`, and remember the choice for it.
    pub fn reopen_with(&mut self, enc: &'static encoding_rs::Encoding, window: &mut Window, cx: &mut Context<Self>) {
        let Some(doc) = self.docs.get(self.active) else { return };
        let Some(path) = doc.path.clone() else {
            self.set_save_encoding(enc, window, cx);
            return;
        };
        if doc.dirty {
            self.notify_error(
                tr("请先保存或撤销修改，再换编码重新打开。", "Save or undo your changes before reopening with another encoding."),
                window,
                cx,
            );
            return;
        }
        match file::load_with(&path, TextEncoding::new(enc)) {
            Ok(l) => {
                self.memory.borrow_mut().set(&path, Some(enc));
                let di = DocInit::from_loaded(path, l);
                let doc = &mut self.docs[self.active];
                doc.encoding_settled = true;
                doc.repair = di.repair;
                doc.lost_text = di.lost_text;
                doc.encoding = di.encoding;
                doc.line_ending = di.line_ending;
                doc.mixed_eol = di.mixed_eol;
                doc.stamp = di.stamp;
                doc.readonly = di.readonly;
                doc.dirty = false;
                doc.changed_on_disk = false;
                let text = di.text;
                doc.editor.update(cx, |e, cx| e.set_value(text, window, cx));
                self.schedule_persist(cx);
                cx.notify();
            }
            Err(e) => self.notify_error(e.to_string(), window, cx),
        }
    }

    /// Fix mojibake in the active document (undoable).
    pub fn repair_mojibake(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(doc) = self.docs.get_mut(self.active) else { return };
        let text = doc.editor.read(cx).text().to_string();
        let Some(r) = doc.repair.take().or_else(|| mojibake::find_repair(&text)) else {
            window.push_notification(
                Notification::info(tr("没有发现能修复的乱码。", "Found no garbled text that can be repaired.")),
                cx,
            );
            return;
        };
        let (fixed, lines) = mojibake::repair(&text, r.read_as, r.really);
        if lines == 0 {
            return;
        }
        doc.readonly = None;
        doc.editor.update(cx, |e, cx| e.replace_all(fixed, window, cx));
        let msg = format!(
            "{}{lines}{}",
            tr("已修复 ", "Repaired "),
            tr(" 行乱码，可以撤销。保存后才会写入文件。", " garbled lines (undoable). Save to keep the result.")
        );
        window.push_notification(Notification::success(msg), cx);
        cx.notify();
    }

    fn set_save_encoding(&mut self, enc: &'static encoding_rs::Encoding, window: &mut Window, cx: &mut Context<Self>) {
        let Some(doc) = self.docs.get_mut(self.active) else { return };
        if doc.encoding.encoding == enc {
            return;
        }
        doc.encoding = TextEncoding { encoding: enc, bom: doc.encoding.bom && encoding::is_unicode(enc) };
        doc.dirty = true;
        let msg = format!(
            "{}{}{}",
            tr("保存时将使用 ", "Will be saved as "),
            encoding::display_name(enc),
            tr("。", ".")
        );
        window.push_notification(Notification::info(msg), cx);
        self.schedule_persist(cx);
        cx.notify();
    }

    fn toggle_bom(&mut self, cx: &mut Context<Self>) {
        let Some(doc) = self.docs.get_mut(self.active) else { return };
        if doc.encoding.is_unicode() {
            doc.encoding.bom = !doc.encoding.bom;
            doc.dirty = true;
            self.schedule_persist(cx);
            cx.notify();
        }
    }

    fn set_line_ending(&mut self, le: LineEnding, cx: &mut Context<Self>) {
        let Some(doc) = self.docs.get_mut(self.active) else { return };
        if doc.line_ending != le || doc.mixed_eol {
            doc.line_ending = le;
            doc.mixed_eol = false;
            doc.dirty = true;
            self.schedule_persist(cx);
            cx.notify();
        }
    }

    // ---------------------------------------------------------------------
    // Disk changes

    fn check_disk(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Files may have been added or removed elsewhere.
        self.refresh_tree(cx);
        // Commits happen elsewhere: refresh the change marks too.
        let ids: Vec<u64> = self.docs.iter().filter(|d| d.path.is_some()).map(|d| d.id).collect();
        for id in ids {
            self.refresh_vcs(id, cx);
        }
        self.check_open_docs(window, cx);
    }

    /// Reload open files changed on disk (or warn, when they have edits).
    fn check_open_docs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for ix in 0..self.docs.len() {
            let doc = &self.docs[ix];
            let (Some(path), Some(old)) = (doc.path.clone(), doc.stamp) else { continue };
            let Ok(now) = file::stamp(&path) else { continue };
            if same_stamp(&now, &old) || doc.changed_on_disk {
                continue;
            }
            if doc.dirty {
                self.docs[ix].changed_on_disk = true;
                let msg = format!(
                    "{}{}",
                    self.docs[ix].title(),
                    tr(" 已被其他程序修改。", " was changed by another program.")
                );
                window.push_notification(Notification::warning(msg), cx);
            } else {
                self.reload(ix, window, cx);
            }
        }
        cx.notify();
    }

    fn reload(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let doc = &self.docs[ix];
        let Some(path) = doc.path.clone() else { return };
        let enc = doc.encoding;
        let Ok(l) = file::load_with(&path, enc) else { return };
        let di = DocInit::from_loaded(path, l);
        let doc = &mut self.docs[ix];
        let cursor = doc.editor.read(cx).cursor_position();
        doc.line_ending = di.line_ending;
        doc.mixed_eol = di.mixed_eol;
        doc.stamp = di.stamp;
        doc.readonly = di.readonly;
        doc.dirty = false;
        doc.changed_on_disk = false;
        let text = di.text;
        // Setting the text focuses the editor: keep the focus where it was
        // (a terminal whose program just wrote the file, say).
        let focused = window.focused(cx);
        doc.editor.update(cx, |e, cx| {
            e.set_value(text, window, cx);
            e.set_cursor_position(cursor, window, cx);
        });
        if let Some(f) = focused {
            window.focus(&f, cx);
        }
        let id = doc.id;
        self.schedule_vcs_marks(id, cx);
        self.schedule_conflict_scan(id, true, cx);
        self.schedule_persist(cx);
    }

    // ---------------------------------------------------------------------
    // Hot exit

    fn restore_session(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self.store.load() else { return };
        if let Some(root) = session.folder.clone() {
            self.restore_folder(root, session.expanded.clone(), session.sidebar_hidden);
            self.scm_refresh(cx);
            self.timeline_snapshot(cx);
        }
        for t in &session.tabs {
            self.next_id = self.next_id.max(t.id + 1);
        }
        for t in session.tabs {
            let di = if t.dirty {
                let Some(text) = self.store.buffer(t.id) else { continue };
                DocInit {
                    path: t.path.clone(),
                    text,
                    encoding: t.text_encoding(),
                    line_ending: t.line_ending(),
                    mixed_eol: false,
                    dirty: true,
                    stamp: t.disk_len.map(|len| DiskStamp {
                        len,
                        modified: t.disk_mtime_ms.map(|ms| UNIX_EPOCH + Duration::from_millis(ms as u64)),
                    }),
                    readonly: None,
                    cursor: Some(t.cursor),
                    detection: Detection::user_choice(t.text_encoding()),
                    previews: Vec::new(),
                    encoding_settled: true,
                    repair: None,
                    lost_text: false,
                }
            } else {
                self.reopen_tab(&t, window, cx);
                continue;
            };
            self.add_doc(di, window, cx);
        }
        self.active = session.active.min(self.docs.len().saturating_sub(1));
    }

    /// A saved tab, from its file on disk, at its cursor.
    fn reopen_tab(&mut self, t: &SessionTab, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(path) = t.path.clone() else { return false };
        // A remote file: fresh from its server.
        if let Some(target) = self.remote_of(&path) {
            self.open_remote(target, window, cx);
            return true;
        }
        if std::fs::metadata(&path).is_ok_and(|m| bigview::opens_big(&path, m.len())) {
            self.open_big(path, t.cursor.0 as u64, window, cx);
            return true;
        }
        let remembered = self.memory.borrow().get(&path);
        let Ok(l) = file::load_preferring(&path, tld(), remembered) else { return false };
        let mut di = DocInit::from_loaded(path, l);
        di.cursor = Some(t.cursor);
        self.add_doc(di, window, cx);
        true
    }

    /// Keep this project's layout for the next time it opens (its window
    /// is closing, or the folder is).
    pub(crate) fn remember_project_layout(&mut self, cx: &mut App) {
        if self.sidebar.root.is_none() {
            return;
        }
        let (session, _) = self.snapshot(cx);
        let _ = mojipad_core::session::save_project_layout(&self.data_dir, &session);
    }

    /// A project opening in an empty window: its files from last time.
    pub(super) fn restore_project_layout(&mut self, dir: &Path, window: &mut Window, cx: &mut Context<Self>) {
        let Some(layout) = mojipad_core::session::load_project_layout(&self.data_dir, dir) else { return };
        self.sidebar.expanded = layout.expanded.iter().filter(|p| p.starts_with(dir) && p.is_dir()).cloned().collect();
        self.sidebar.hidden = layout.sidebar_hidden;
        let blank = self.docs.first().map(|d| d.id);
        let before = self.docs.len();
        let mut active = None;
        for (i, t) in layout.tabs.iter().enumerate() {
            if self.reopen_tab(t, window, cx) && i == layout.active {
                active = Some(self.docs.len() - 1);
            }
        }
        if self.docs.len() == before {
            return;
        }
        let target = active.map(|a| self.docs[a].id);
        if let Some(id) = blank {
            self.close_tab(id, window, cx);
        }
        let ix = target.and_then(|id| self.docs.iter().position(|d| d.id == id)).unwrap_or(0);
        self.activate(ix, window, cx);
    }

    fn snapshot(&mut self, cx: &App) -> (Session, Vec<(u64, String)>) {
        let mut tabs = Vec::new();
        let mut buffers = Vec::new();
        for d in &mut self.docs {
            // Large files come back in their view, at the same place.
            if let Some(folder::Panel::Big(v)) = &d.panel {
                tabs.push(SessionTab {
                    id: d.id,
                    path: Some(v.file.path.clone()),
                    encoding: v.file.encoding.name().to_string(),
                    bom: false,
                    line_ending: "LF".into(),
                    dirty: false,
                    cursor: (v.top().min(u32::MAX as u64) as u32, 0),
                    disk_len: None,
                    disk_mtime_ms: None,
                });
                continue;
            }
            let ed = d.editor.read(cx);
            if d.compare.is_some() || d.panel.is_some() || (d.path.is_none() && !d.dirty && ed.text().len() == 0) {
                continue;
            }
            if d.dirty && d.persisted != d.version {
                buffers.push((d.id, ed.text().to_string()));
                d.persisted = d.version;
            }
            let pos = ed.cursor_position();
            tabs.push(SessionTab {
                id: d.id,
                path: d.path.clone(),
                encoding: d.encoding.encoding.name().to_string(),
                bom: d.encoding.bom,
                line_ending: d.line_ending.label().to_string(),
                dirty: d.dirty,
                cursor: (pos.line, pos.character),
                disk_len: d.stamp.map(|s| s.len),
                disk_mtime_ms: d.stamp.as_ref().and_then(mtime_ms),
            });
        }
        let session = Session {
            tabs,
            active: self.active,
            folder: self.sidebar.root.clone(),
            expanded: self.sidebar.expanded.iter().cloned().collect(),
            sidebar_hidden: self.sidebar.hidden,
        };
        (session, buffers)
    }

    fn schedule_persist(&mut self, cx: &mut Context<Self>) {
        if self.closed {
            return;
        }
        self.persist_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(1500)).await;
            let Ok((session, buffers, dir)) = this.update(cx, |this, cx| {
                let (s, b) = this.snapshot(cx);
                (s, b, this.store.dir().to_path_buf())
            }) else {
                return;
            };
            cx.background_executor()
                .spawn(async move {
                    let store = SessionStore::new(dir);
                    for (id, text) in &buffers {
                        let _ = store.save_buffer(*id, text);
                    }
                    let _ = store.save_index(&session);
                })
                .await;
        }));
    }

    /// Write the session synchronously (quitting).
    pub fn persist_now(&mut self, cx: &mut App) {
        self.persist_task = None;
        if self.closed {
            return;
        }
        let (session, buffers) = self.snapshot(cx);
        for (id, text) in &buffers {
            let _ = self.store.save_buffer(*id, text);
        }
        let _ = self.store.save_index(&session);
        if let Ok(json) = serde_json::to_vec_pretty(&self.global_settings()) {
            let _ = std::fs::create_dir_all(&self.data_dir);
            let _ = file::write(&self.data_dir.join("settings.json"), &json);
        }
    }

    // ---------------------------------------------------------------------
    // Windows

    /// Settings changed here: save them and pass them to the other windows.
    fn sync_settings(&mut self, cx: &mut Context<Self>) {
        let Ok(json) = serde_json::to_string(&self.global_settings()) else { return };
        if json == self.settings_json {
            return;
        }
        self.settings_json = json.clone();
        if let Ok(pretty) = serde_json::to_vec_pretty(&self.global_settings()) {
            let _ = std::fs::create_dir_all(&self.data_dir);
            let _ = file::write(&self.data_dir.join("settings.json"), &pretty);
        }
        let from = cx.entity_id();
        cx.defer(move |cx| crate::windows::settings_changed(from, json, cx));
    }

    /// Another window changed the settings.
    pub(crate) fn adopt_settings(&mut self, json: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Ok(s) = serde_json::from_str::<Settings>(json) else { return };
        self.settings = s;
        self.use_local_settings();
        if !self.tab_visible(self.sidebar.view) {
            self.sidebar.view = sidebar::SideView::Files;
        }
        self.settings_json = json.to_string();
        self.appearance_dirty = true;
        self.editors_dirty = true;
        self.apply_appearance(window, cx);
        cx.notify();
    }

    /// How far the active editor is scrolled down (tests).
    pub fn scroll_y(&self, cx: &App) -> f64 {
        self.docs.get(self.active).map_or(0.0, |d| d.editor.read(cx).scroll_y_f64())
    }

    /// Word wrap on (tests).
    pub fn soft_wrap(&self) -> bool {
        self.settings.soft_wrap
    }

    /// The editor font size (tests).
    pub fn font_size(&self) -> f32 {
        self.settings.font_size
    }

    /// Tabs with unsaved changes.
    pub fn unsaved_count(&self) -> usize {
        self.docs.iter().filter(|d| d.dirty && d.panel.is_none() && d.compare.is_none()).count()
    }

    /// Nothing open: no folder, no file, no text.
    pub fn is_blank(&self, cx: &App) -> bool {
        self.sidebar.root.is_none() && self.docs.iter().all(|d| d.path.is_none() && !d.dirty && d.panel.is_none() && d.editor.read(cx).text().len() == 0)
    }

    /// What closing this window does to its state (tests).
    pub fn close_window_for_test(&mut self, cx: &mut App) {
        self.remember_project_layout(cx);
        self.stop_persisting();
    }

    pub(crate) fn stop_persisting(&mut self) {
        self.closed = true;
        self.persist_task = None;
    }

    /// Closing a window with unsaved changes (not the last one: that one
    /// keeps them for next time).
    pub(crate) fn ask_close_window(&mut self, unsaved: usize, window: &mut Window, cx: &mut Context<Self>) {
        window.open_dialog(cx, move |dialog, _, _| {
            dialog
                .title(if crate::i18n::is_zh() {
                    format!("这个窗口里有 {unsaved} 个文件没保存")
                } else {
                    format!("{unsaved} file(s) in this window have unsaved changes")
                })
                .child(tr("关闭窗口会丢掉这些修改。", "Closing the window discards them."))
                .footer(
                    h_flex()
                        .w_full()
                        .gap_2()
                        .justify_end()
                        .child(Button::new("cancel-close-window").label(tr("取消", "Cancel")).on_click(|_, window, cx| window.close_dialog(cx)))
                        .child(Button::new("discard-close-window").danger().label(tr("不保存，关闭窗口", "Discard and Close")).on_click(
                            |_, window, cx| {
                                window.close_dialog(cx);
                                crate::windows::forget(window.window_handle(), cx);
                                window.remove_window();
                            },
                        )),
                )
        });
    }

    // ---------------------------------------------------------------------
    // Split editors

    /// ⌘\: show the previous tab beside this one, or go back to one editor.
    pub fn toggle_split(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.split.take().is_some() {
            cx.notify();
            return;
        }
        let plain = |d: &Doc| d.panel.is_none() && d.compare.is_none();
        let other = (0..self.docs.len()).rev().filter(|&i| i != self.active).find(|&i| plain(&self.docs[i]));
        match other {
            Some(i) if self.docs.get(self.active).is_some_and(plain) => {
                // The current tab moves to the right, as in VS Code.
                self.split = Some((self.docs[i].id, false));
                cx.notify();
            }
            _ => self.notify_error(tr("再打开一个文件，就能左右并排看两个文件。", "Open another file to see two side by side."), window, cx),
        }
    }

    /// The other pane: its editor, and whether the active pane is the left one.
    fn render_other_pane(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<(AnyElement, bool)> {
        let (other, left) = self.split?;
        let active_id = self.docs.get(self.active)?.id;
        let Some(oix) = self.doc_ix(other).filter(|_| other != active_id) else {
            self.split = None;
            return None;
        };
        // Typing in the other pane makes its document the active one.
        if self.docs[oix].editor.focus_handle(cx).is_focused(window) {
            self.split = Some((active_id, !left));
            self.active = oix;
            cx.defer_in(window, |this, window, cx| this.after_tab_change(window, cx));
            return self.render_other_pane(window, cx);
        }
        let d = &self.docs[oix];
        let font_size = px(self.settings.font_size);
        let (ws, pid) = (cx.entity().downgrade(), d.id);
        let editor = Editor::new(&d.editor)
            .on_paste(move |item, window, cx| ws.update(cx, |w, cx| w.md_paste(pid, item, window, cx)).unwrap_or(false))
            .gutter_style(gutter_style(cx))
            .bordered(false)
            .p_0()
            .h(relative(1.))
            .readonly(d.readonly.is_some())
            .font_family(cx.theme().mono_font_family.clone())
            .text_size(font_size)
            .line_height(relative(self.line_height()))
            .into_any_element();
        Some((editor, left))
    }

    /// The two documents side by side, left then right (tests).
    pub fn split_paths(&self) -> Option<(Option<PathBuf>, Option<PathBuf>)> {
        let (other, left) = self.split?;
        let a = self.docs.get(self.active)?.path.clone();
        let b = self.docs.get(self.doc_ix(other)?)?.path.clone();
        Some(if left { (a, b) } else { (b, a) })
    }

    /// Put the focus in the other pane (tests).
    pub fn focus_other_pane(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(ix) = self.split.and_then(|(o, _)| self.doc_ix(o)) {
            let f = self.docs[ix].editor.focus_handle(cx);
            window.focus(&f, cx);
        }
    }

    // ---------------------------------------------------------------------
    // Misc UI helpers

    /// Help → Performance: how fast this copy of Mojipad is, measured.
    fn show_performance(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let r = crate::trace::report();
        let mem = crate::trace::memory_mb();
        let ms = |v: f64| format!("{v:.1} ms");
        let mut lines: Vec<(String, String)> = vec![(
            tr("启动到第一帧画出", "Start to first frame").into(),
            r.first_frame_ms.map_or("—".into(), ms),
        )];
        if r.keys > 0 {
            lines.push((format!("{}（{} {}）", tr("按键到画面更新", "Keystroke to frame"), r.keys, tr("次按键", "keys")), format!("{} {} · p95 {} · {} {}", tr("中位数", "median"), ms(r.median_ms), ms(r.p95_ms), tr("最慢", "max"), ms(r.max_ms))));
        } else {
            lines.push((tr("按键到画面更新", "Keystroke to frame").into(), tr("打几个字再来看", "type a little, then look again").into()));
        }
        if let Some(m) = mem {
            lines.push((tr("内存（整个程序）", "Memory (whole app)").into(), format!("{m:.0} MB")));
        }
        lines.push((tr("打开的标签页", "Open tabs").into(), self.docs.len().to_string()));
        let report: String = std::iter::once(format!("Mojipad {} ({})", env!("CARGO_PKG_VERSION"), std::env::consts::OS))
            .chain(lines.iter().map(|(k, v)| format!("{k}: {v}")))
            .collect::<Vec<_>>()
            .join("\n");
        window.open_dialog(cx, move |dialog, _, cx| {
            let muted = cx.theme().muted_foreground;
            let mut body = v_flex().gap_2();
            for (k, v) in &lines {
                body = body.child(h_flex().gap_4().items_start().child(div().w(px(180.)).flex_none().text_sm().text_color(muted).child(k.clone())).child(div().flex_1().min_w_0().text_sm().child(v.clone())));
            }
            body = body.child(div().text_xs().text_color(muted).child(tr(
                "「按键到画面更新」从按下键算到显示结果的那一帧画完（不含显示器本身的刷新）。",
                "\"Keystroke to frame\" runs from the key press to the end of painting the frame that shows it (the display's own refresh not included).",
            )));
            let report = report.clone();
            dialog.title(tr("性能", "Performance")).w(px(560.)).child(body).footer(
                h_flex()
                    .w_full()
                    .gap_2()
                    .justify_end()
                    .child(Button::new("perf-copy").label(tr("复制报告", "Copy Report")).on_click(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(report.clone()))))
                    .child(Button::new("perf-close").primary().label(tr("关闭", "Close")).on_click(|_, window, cx| window.close_dialog(cx))),
            )
        });
    }

    fn notify_error(&self, msg: impl Into<SharedString>, window: &mut Window, cx: &mut Context<Self>) {
        window.push_notification(Notification::error(msg.into()), cx);
    }

    fn update_all_editors(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let s = self.settings.clone();
        for d in &self.docs {
            // A comparison stays unwrapped so its lines line up.
            let wrap = s.soft_wrap && d.compare.is_none();
            d.editor.update(cx, |e, cx| {
                e.set_soft_wrap(wrap, window, cx);
                e.set_line_number(s.line_numbers, window, cx);
            });
            if let Some(c) = &d.compare {
                c.left.update(cx, |e, cx| e.set_line_number(s.line_numbers, window, cx));
            }
        }
        cx.notify();
    }

    fn open_go_to_line(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.active_hex() {
            let input = self.go_to_line.clone();
            input.update(cx, |st, cx| {
                st.set_value("", window, cx);
                st.set_placeholder(tr("偏移，比如 0x1f00 或 7936", "Offset, like 0x1f00 or 7936"), window, cx);
            });
            let ws = cx.entity().downgrade();
            window.open_dialog(cx, move |dialog, window, cx| {
                input.update(cx, |st, cx| st.focus(window, cx));
                let (input2, ws) = (input.clone(), ws.clone());
                dialog.title(tr("跳转到偏移", "Go to Offset")).child(Input::new(&input)).on_ok(move |_, _, cx| {
                    let q = input2.read(cx).value().to_string();
                    ws.update(cx, |w, cx| w.hex_go_to(id, &q, cx)).unwrap_or(false)
                })
            });
            return;
        }
        if let Some(id) = self.active_big() {
            let input = self.go_to_line.clone();
            input.update(cx, |st, cx| {
                st.set_value("", window, cx);
                st.set_placeholder(tr("行号，或时间（如 15:30、12-11 09:00）", "Line, or a time (15:30, 12-11 09:00)"), window, cx);
            });
            let ws = cx.entity().downgrade();
            window.open_dialog(cx, move |dialog, window, cx| {
                input.update(cx, |st, cx| st.focus(window, cx));
                let (input2, ws) = (input.clone(), ws.clone());
                dialog.title(tr("跳转到行或时间", "Go to Line or Time")).child(Input::new(&input)).on_ok(move |_, _, cx| {
                    let raw = input2.read(cx).value().to_string();
                    if raw.contains(':') {
                        return ws.update(cx, |w, cx| w.big_go_to_time(id, &raw, cx)).unwrap_or(false);
                    }
                    let q = raw.replace([',', ' '], "");
                    let Ok(line) = q.trim().parse::<u64>() else { return false };
                    let _ = ws.update(cx, |w, cx| w.big_go_to(id, line, cx));
                    true
                })
            });
            return;
        }
        let Some(doc) = self.docs.get(self.active) else { return };
        let editor = doc.editor.clone();
        let input = self.go_to_line.clone();
        let pos = editor.read(cx).cursor_position();
        input.update(cx, |st, cx| {
            st.set_value("", window, cx);
            st.set_placeholder(format!("{}:{}", pos.line + 1, pos.character + 1), window, cx);
        });
        window.open_dialog(cx, move |dialog, window, cx| {
            input.update(cx, |st, cx| st.focus(window, cx));
            let editor = editor.clone();
            let input2 = input.clone();
            dialog
                .title(tr("跳转到行", "Go to Line"))
                .child(Input::new(&input))
                .on_ok(move |_, window, cx| {
                    let q = input2.read(cx).value();
                    let mut parts = q.split([':', ',', ' ']).filter_map(|s| s.trim().parse::<u32>().ok());
                    let Some(line) = parts.next() else { return false };
                    let col = parts.next().unwrap_or(1);
                    editor.update(cx, |e, cx| {
                        e.set_cursor_position(Position::new(line.saturating_sub(1), col.saturating_sub(1)), window, cx)
                    });
                    true
                })
        });
    }

    fn about(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.open_dialog(cx, |dialog, _, _| {
            dialog.title("Mojipad").child(
                v_flex()
                    .gap_2()
                    .child(format!("{} {}", tr("版本", "Version"), env!("CARGO_PKG_VERSION")))
                    .child(tr(
                        "双击任何文本文件 —— 秒开、不乱码、不丢内容。",
                        "Open any text file — instantly, never garbled, never lost.",
                    ))
                    .child(tr("不收集任何数据。", "Collects no data.")),
            )
        });
    }

    // ---------------------------------------------------------------------
    // Action handlers

    fn on_new(&mut self, _: &NewFile, window: &mut Window, cx: &mut Context<Self>) {
        self.new_file(window, cx);
        self.after_tab_change(window, cx);
    }

    fn on_open(&mut self, _: &OpenFile, window: &mut Window, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: None,
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await {
                let _ = this.update_in(cx, |this, window, cx| {
                    for p in paths {
                        this.open_path(p, window, cx);
                    }
                });
            }
        })
        .detach();
    }

    fn on_open_folder(&mut self, _: &OpenFolder, window: &mut Window, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: None });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(mut paths))) = rx.await
                && let Some(p) = paths.pop()
            {
                let _ = this.update_in(cx, |this, window, cx| this.open_folder(p, window, cx));
            }
        })
        .detach();
    }

    fn on_save(&mut self, _: &SaveFile, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.docs.get(self.active).map(|d| d.id) {
            self.save(id, false, false, window, cx);
        }
    }

    fn on_save_as(&mut self, _: &SaveFileAs, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.docs.get(self.active).map(|d| d.id) {
            self.save(id, true, false, window, cx);
        }
    }

    fn on_close_tab(&mut self, _: &CloseTab, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.docs.get(self.active).map(|d| d.id) {
            self.close_tab(id, window, cx);
        }
    }

    fn on_next_tab(&mut self, _: &NextTab, window: &mut Window, cx: &mut Context<Self>) {
        let n = self.docs.len();
        self.activate((self.active + 1) % n, window, cx);
    }

    fn on_prev_tab(&mut self, _: &PrevTab, window: &mut Window, cx: &mut Context<Self>) {
        let n = self.docs.len();
        self.activate((self.active + n - 1) % n, window, cx);
    }

    fn on_reload(&mut self, _: &ReloadFromDisk, window: &mut Window, cx: &mut Context<Self>) {
        let ix = self.active;
        if self.docs.get(ix).is_some_and(|d| d.path.is_some()) {
            self.reload(ix, window, cx);
            cx.notify();
        }
    }

    fn on_repair(&mut self, _: &RepairMojibake, window: &mut Window, cx: &mut Context<Self>) {
        self.repair_mojibake(window, cx);
    }

    fn on_search(&mut self, _: &Search, window: &mut Window, cx: &mut Context<Self>) {
        self.open_find(false, window, cx);
    }

    fn on_replace(&mut self, _: &Replace, window: &mut Window, cx: &mut Context<Self>) {
        self.open_find(true, window, cx);
    }

    fn on_find_next(&mut self, _: &FindNext, window: &mut Window, cx: &mut Context<Self>) {
        self.find_step(true, window, cx);
    }

    fn on_find_previous(&mut self, _: &FindPrevious, window: &mut Window, cx: &mut Context<Self>) {
        self.find_step(false, window, cx);
    }

    fn on_escape(&mut self, _: &Escape, window: &mut Window, cx: &mut Context<Self>) {
        if self.quick.open {
            self.close_quick_open(window, cx);
        } else if self.cmdline_open {
            self.close_cmdline(window, cx);
        } else if self.find.open {
            self.close_find(window, cx);
        } else if self.ai_escape(window, cx) {
        } else if self.novel.focus.is_some() && !self.settings.vim_mode {
            self.exit_focus(window, cx);
        } else {
            cx.propagate();
        }
    }

    fn on_open_recent(&mut self, a: &OpenRecent, window: &mut Window, cx: &mut Context<Self>) {
        if a.path.exists() {
            self.open_path(a.path.clone(), window, cx);
        } else {
            self.recent.borrow_mut().remove(&a.path);
            crate::actions::set_menus(cx, self.recent.borrow().paths());
            let msg = format!("{}{}", tr("文件已不存在：", "The file no longer exists: "), a.path.display());
            self.notify_error(msg, window, cx);
        }
    }

    fn on_clear_recent(&mut self, _: &ClearRecent, _: &mut Window, cx: &mut Context<Self>) {
        self.recent.borrow_mut().clear();
        crate::actions::set_menus(cx, &[]);
    }

    fn on_go_to_line(&mut self, _: &GoToLine, window: &mut Window, cx: &mut Context<Self>) {
        self.open_go_to_line(window, cx);
    }

    fn on_toggle_wrap(&mut self, _: &ToggleSoftWrap, window: &mut Window, cx: &mut Context<Self>) {
        self.settings.soft_wrap = !self.settings.soft_wrap;
        self.update_all_editors(window, cx);
    }

    fn on_toggle_line_numbers(&mut self, _: &ToggleLineNumbers, window: &mut Window, cx: &mut Context<Self>) {
        self.settings.line_numbers = !self.settings.line_numbers;
        self.update_all_editors(window, cx);
    }

    fn on_zoom_in(&mut self, _: &ZoomIn, _: &mut Window, cx: &mut Context<Self>) {
        self.settings.font_size = (self.settings.font_size + 1.0).min(48.0);
        cx.notify();
    }

    fn on_zoom_out(&mut self, _: &ZoomOut, _: &mut Window, cx: &mut Context<Self>) {
        self.settings.font_size = (self.settings.font_size - 1.0).max(8.0);
        cx.notify();
    }

    fn on_zoom_reset(&mut self, _: &ZoomReset, _: &mut Window, cx: &mut Context<Self>) {
        self.settings.font_size = DEFAULT_FONT_SIZE;
        cx.notify();
    }

    fn on_about(&mut self, _: &About, window: &mut Window, cx: &mut Context<Self>) {
        self.about(window, cx);
    }

    fn on_minimize(&mut self, _: &Minimize, window: &mut Window, _: &mut Context<Self>) {
        window.minimize_window();
    }

    fn on_quit(&mut self, _: &Quit, _: &mut Window, cx: &mut Context<Self>) {
        if crate::windows::managed(cx) {
            cx.defer(crate::windows::quit);
        } else {
            self.persist_now(cx);
            cx.quit();
        }
    }

    // ---------------------------------------------------------------------
    // Rendering

    fn render_tabs(&self, cx: &mut Context<Self>) -> AnyElement {
        let dark = cx.theme().is_dark();
        let mut bar = TabBar::new("tabs")
            .small()
            .selected_index(self.active)
            .on_click(cx.listener(|this, ix: &usize, window, cx| this.activate(*ix, window, cx)));
        for d in &self.docs {
            let id = d.id;
            let label = if d.dirty { format!("● {}", d.title()) } else { d.title() };
            let badge = d.path.as_ref().and_then(|p| p.file_name()).map(|n| icons::file_badge(&n.to_string_lossy(), dark));
            let (html, has_path) = (d.kind == preview::Kind::Html, d.path.is_some());
            let view = cx.entity();
            // The label carries the right-click menu; middle-click closes.
            let label = div()
                .id(("tab-label", id))
                .child(label)
                .on_mouse_up(MouseButton::Middle, cx.listener(move |this, _, window, cx| this.close_tab(id, window, cx)))
                .context_menu(move |menu, window, _| tabs::tab_menu(menu, id, html, has_path, &view, window));
            let tab = Tab::new().child(label).when_some(badge, |t, b| t.prefix(div().pl_1p5().child(b))).suffix(
                Button::new(("close", id))
                    .ghost()
                    .xsmall()
                    .icon(IconName::Close)
                    .on_click(cx.listener(move |this, _, window, cx| this.close_tab(id, window, cx))),
            );
            bar = bar.child(tab);
        }
        bar.suffix(
            Button::new("new-tab")
                .ghost()
                .xsmall()
                .icon(IconName::Plus)
                .tooltip(tr("新建", "New"))
                .on_click(cx.listener(|this, _, window, cx| {
                    this.new_file(window, cx);
                    this.after_tab_change(window, cx);
                })),
        )
        .into_any_element()
    }

    /// Low-confidence detection: show the candidates side by side.
    fn render_encoding_banner(&self, doc: &Doc, cx: &mut Context<Self>) -> Option<AnyElement> {
        if doc.encoding_settled || doc.previews.len() < 2 || doc.readonly == Some(ReadOnly::Binary) {
            return None;
        }
        let id = doc.id;
        let current = doc.encoding.encoding;
        let mut rows = v_flex().gap_1();
        for (i, (e, text)) in doc.previews.iter().take(4).enumerate() {
            let e = *e;
            let selected = e == current;
            rows = rows.child(
                h_flex()
                    .gap_3()
                    .child(
                        Button::new(("enc-candidate", i))
                            .small()
                            .w(px(120.))
                            .when(selected, |b| b.primary())
                            .label(encoding::display_name(e))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if this.doc_ix(id) == Some(this.active) {
                                    this.reopen_with(e, window, cx);
                                }
                            })),
                    )
                    .child(div().flex_1().overflow_hidden().whitespace_nowrap().child(text.clone())),
            );
        }
        Some(
            v_flex()
                .px_3()
                .py_2()
                .gap_2()
                .text_sm()
                .bg(cx.theme().warning.opacity(0.15))
                .border_b_1()
                .border_color(cx.theme().border)
                .child(
                    h_flex()
                        .gap_3()
                        .child(div().flex_1().child(tr(
                            "没法确定这个文件的编码。哪一行看起来是正常文字，就点哪个：",
                            "Not sure about this file's encoding. Pick the one whose text reads correctly:",
                        )))
                        .child(
                            Button::new("enc-ok")
                                .small()
                                .label(tr("当前的没问题", "Current Is Fine"))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let Some(ix) = this.doc_ix(id) else { return };
                                    let doc = &mut this.docs[ix];
                                    doc.encoding_settled = true;
                                    if let Some(p) = doc.path.clone() {
                                        let enc = doc.encoding.encoding;
                                        this.memory.borrow_mut().set(&p, Some(enc));
                                    }
                                    cx.notify();
                                })),
                        ),
                )
                .child(rows)
                .into_any_element(),
        )
    }

    fn render_banner(&self, doc: &Doc, cx: &mut Context<Self>) -> Option<AnyElement> {
        if doc.compare.is_some() || doc.panel.is_some() {
            return None;
        }
        let (msg, button): (&str, Option<(&str, u8)>) = if let Some(r) = doc.readonly {
            (r.message(), Some((tr("仍要编辑", "Edit Anyway"), 0)))
        } else if doc.changed_on_disk {
            (
                tr("磁盘上的文件已被其他程序修改。", "The file on disk was changed by another program."),
                Some((tr("载入磁盘版本（放弃修改）", "Load Disk Version (discard changes)"), 1)),
            )
        } else if let Some(b) = self.render_encoding_banner(doc, cx) {
            return Some(b);
        } else if let Some(r) = &doc.repair {
            let msg = format!(
                "{}「{}」→「{}」",
                tr("文字看起来是乱码，像是以前被错误转换过。例如：", "The text looks garbled by an earlier wrong conversion, e.g. "),
                excerpt(&r.before),
                excerpt(&r.after),
            );
            return Some(self.banner(doc.id, msg, &[(tr("修复乱码", "Repair"), 2), (tr("忽略", "Ignore"), 3)], cx));
        } else if doc.lost_text {
            let msg = tr(
                "文件里有「锟斤拷」或 � 这样的字符：这部分文字在以前的转换中已经丢失，无法恢复。",
                "The file contains \"锟斤拷\" or � characters: that text was lost in an earlier conversion and can't be recovered.",
            );
            return Some(self.banner(doc.id, msg.to_string(), &[(tr("知道了", "OK"), 4)], cx));
        } else if doc.mixed_eol {
            (
                tr(
                    "这个文件混用了多种换行符，保存时会统一为右下角显示的那种。",
                    "This file mixes line endings; they will be unified on save (see bottom right).",
                ),
                None,
            )
        } else {
            return None;
        };
        let buttons: Vec<(&str, u8)> = button.into_iter().collect();
        Some(self.banner(doc.id, msg.to_string(), &buttons, cx))
    }

    /// A one-line notice above the editor with action buttons; `kind`
    /// selects the action (see `banner_action`).
    fn banner(&self, id: u64, msg: String, buttons: &[(&str, u8)], cx: &mut Context<Self>) -> AnyElement {
        let mut row = h_flex()
            .px_3()
            .py_1p5()
            .gap_3()
            .text_sm()
            .bg(cx.theme().warning.opacity(0.15))
            .border_b_1()
            .border_color(cx.theme().border)
            .child(div().flex_1().child(msg));
        for &(label, kind) in buttons {
            row = row.child(Button::new(("banner-action", kind as usize)).small().label(label.to_string()).on_click(
                cx.listener(move |this, _, window, cx| this.banner_action(id, kind, window, cx)),
            ));
        }
        row.into_any_element()
    }

    fn banner_action(&mut self, id: u64, kind: u8, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ix) = self.doc_ix(id) else { return };
        match kind {
            0 => self.docs[ix].readonly = None,
            1 => self.reload(ix, window, cx),
            2 => {
                self.active = ix;
                self.repair_mojibake(window, cx);
            }
            3 => self.docs[ix].repair = None,
            _ => self.docs[ix].lost_text = false,
        }
        cx.notify();
    }

    fn render_status(&self, doc: &Doc, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        if doc.panel.is_some() {
            return StatusBar::new().left(div().text_xs().child(" ")).into_any_element();
        }
        let blame = { let line = doc.editor.read(cx).cursor_position().line as usize; self.status_blame(doc, line, cx) };
        let ed = doc.editor.read(cx);
        let pos = ed.cursor_position();
        let view = cx.entity();
        let enc = doc.encoding;
        let le = doc.line_ending;
        let has_path = doc.path.is_some();
        let path_label = doc
            .path
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| {
                if doc.compare.is_some() {
                    tr("比较（只读）", "Comparison (read-only)")
                } else if doc.panel.is_some() {
                    ""
                } else {
                    tr("未保存的新文件", "New file")
                }
                    .to_string()
            });
        let lang = ed.language_name();
        let _ = window;

        let unsure = !doc.encoding_settled;
        let detection = doc.detection.clone();
        let previews = doc.previews.clone();
        let encoding_btn = Button::new("encoding")
            .ghost()
            .xsmall()
            .label(if unsure { format!("{} ?", enc.label()) } else { enc.label() })
            .tooltip(tr("编码：换编码重新打开，或改变保存时的编码", "Encoding: reopen or save with another encoding"))
            .dropdown_menu_with_anchor(Anchor::BottomRight, {
                let view = view.clone();
                move |menu: PopupMenu, window, cx| {
                    let view2 = view.clone();
                    let view3 = view.clone();
                    let mut menu = menu.label(format!(
                        "{}{}{}{}{}",
                        tr("自动识别：", "Detected: "),
                        detection.encoding.label(),
                        tr("（把握：", " (confidence: "),
                        confidence_label(detection.confidence),
                        tr("）", ")"),
                    ));
                    menu = menu.label(format!("{}{}", tr("依据：", "Based on: "), evidence_label(detection.evidence)));
                    if !previews.is_empty() && has_path {
                        menu = menu.separator().label(tr("候选（点一下用它重新打开）", "Candidates (click to reopen)"));
                        for (e, text) in previews.iter().cloned() {
                            menu = menu.item(
                                PopupMenuItem::new(format!("{}    {}", encoding::display_name(e), text))
                                    .checked(e == enc.encoding)
                                    .on_click(window.listener_for(&view, move |this, _, window, cx| {
                                        this.reopen_with(e, window, cx)
                                    })),
                            );
                        }
                    }
                    menu = menu.separator();
                    if has_path {
                        menu = menu.submenu(tr("用此编码重新打开", "Reopen with Encoding"), window, cx, move |m, window, _| {
                            encoding_items(m, &view2, window, true)
                        });
                    }
                    menu = menu.submenu(tr("保存时使用此编码", "Save with Encoding"), window, cx, move |m, window, _| {
                        encoding_items(m, &view3, window, false)
                    });
                    if enc.is_unicode() {
                        let view = view.clone();
                        menu = menu.separator().item(
                            PopupMenuItem::new(tr("带 BOM", "With BOM"))
                                .checked(enc.bom)
                                .on_click(window.listener_for(&view, |this, _, _, cx| this.toggle_bom(cx))),
                        );
                    }
                    menu
                }
            });

        let eol_btn = Button::new("eol")
            .ghost()
            .xsmall()
            .label(if doc.mixed_eol { format!("{} *", le.label()) } else { le.label().to_string() })
            .tooltip(tr("换行符", "Line endings"))
            .dropdown_menu_with_anchor(Anchor::BottomRight, {
                let view = view.clone();
                move |mut menu: PopupMenu, window, _| {
                    for (opt, label) in [
                        (LineEnding::Lf, "LF  (macOS / Linux)"),
                        (LineEnding::CrLf, "CRLF  (Windows)"),
                        (LineEnding::Cr, "CR  (Classic Mac)"),
                    ] {
                        menu = menu.item(
                            PopupMenuItem::new(label)
                                .checked(opt == le)
                                .on_click(window.listener_for(&view, move |this, _, _, cx| {
                                    this.set_line_ending(opt, cx)
                                })),
                        );
                    }
                    menu
                }
            });

        let lsp_btn = self.render_lsp_button(cx);
        let runtime_chip = self.render_runtime_chip(doc, cx);
        let index_label = self.index_status().map(|m| div().text_xs().text_color(cx.theme().muted_foreground).child(m));
        let vim_label = self.vim_status().map(|m| {
            div().px_1().text_xs().font_weight(FontWeight::BOLD).text_color(cx.theme().primary).child(m)
        });
        let vcs_btn = doc.vcs.as_ref().map(|v| {
            let view = view.clone();
            let committed = v.base.is_some();
            let base = v.base_label();
            let kind = v.kind.name();
            Button::new("vcs")
                .ghost()
                .xsmall()
                .label(v.label())
                .tooltip(format!("{kind}{}", tr("：查看改动", ": changes")))
                .dropdown_menu_with_anchor(Anchor::BottomRight, move |menu: PopupMenu, window, _| {
                    let mut menu = menu;
                    if committed {
                        menu = menu.item(
                            PopupMenuItem::new(format!("{}（{base}）", tr("与上次提交比较", "Compare with Last Commit")))
                                .on_click(window.listener_for(&view, |this, _, window, cx| {
                                    this.compare_with(CompareTarget::LastCommit, window, cx)
                                })),
                        );
                    } else {
                        menu = menu.label(tr("这个文件还没有提交过", "Not committed yet"));
                    }
                    menu.item(
                        PopupMenuItem::new(tr("这一行最后是谁改的", "Who Changed This Line"))
                            .on_click(window.listener_for(&view, |this, _, window, cx| this.blame_current_line(window, cx))),
                    )
                })
        });
        let problems = self.render_problem_counts(cx);
        let word_count = self.render_word_count(doc, cx);
        StatusBar::new()
            .when_some(vim_label, |bar, l| bar.left(l))
            .when_some(problems, |bar, p| bar.left(p))
            .left(div().text_xs().text_color(cx.theme().muted_foreground).child(path_label))
            .when_some(blame, |bar, b| bar.left(b))
            .when_some(index_label, |bar, l| bar.left(l))
            .when_some(word_count, |bar, w| bar.right(w))
            .right(
                Button::new("cursor")
                    .ghost()
                    .xsmall()
                    .label(format!("{} {}, {} {}", tr("行", "Ln"), pos.line + 1, tr("列", "Col"), pos.character + 1))
                    .on_click(cx.listener(|this, _, window, cx| this.open_go_to_line(window, cx))),
            )
            .right(div().text_xs().text_color(cx.theme().muted_foreground).child(
                if lang.is_empty() || lang.as_ref() == "text" {
                    tr("纯文本", "Plain Text").to_string()
                } else {
                    language_label(&lang)
                },
            ))
            .when_some(runtime_chip, |bar, b| bar.right(b))
            .when_some(lsp_btn, |bar, b| bar.right(b))
            .when_some(vcs_btn, |bar, b| bar.right(b))
            .right(eol_btn)
            .right(encoding_btn)
            .into_any_element()
    }
}

/// At most 24 characters of `s`.
fn excerpt(s: &str) -> String {
    let t = s.trim();
    if t.chars().count() > 24 { t.chars().take(24).collect::<String>() + "…" } else { t.to_string() }
}

fn confidence_label(c: Confidence) -> &'static str {
    match c {
        Confidence::Certain => tr("确定", "certain"),
        Confidence::High => tr("高", "high"),
        Confidence::Medium => tr("中", "medium"),
        Confidence::Low => tr("低", "low"),
    }
}

fn evidence_label(e: Evidence) -> &'static str {
    match e {
        Evidence::Empty => tr("空文件", "empty file"),
        Evidence::Bom => tr("文件开头的 BOM 标记", "byte-order mark"),
        Evidence::Utf16Pattern => tr("UTF-16 的字节规律", "UTF-16 byte pattern"),
        Evidence::Ascii => tr("只有英文字符，按 UTF-8 处理", "ASCII only, treated as UTF-8"),
        Evidence::Utf8 => tr("内容是合法的 UTF-8", "valid UTF-8"),
        Evidence::Declared => tr("文件里声明的编码", "encoding declared in the file"),
        Evidence::Statistics => tr("字节和常用字统计", "byte and character statistics"),
        Evidence::UserChoice => tr("你的选择", "your choice"),
    }
}

/// Menu items listing the common encodings.
fn encoding_items(mut menu: PopupMenu, view: &Entity<Workspace>, window: &mut Window, reopen: bool) -> PopupMenu {
    menu = menu.scrollable(true).max_h(px(420.));
    for enc in encoding::common_encodings() {
        let item = PopupMenuItem::new(encoding::display_name(enc)).on_click(window.listener_for(
            view,
            move |this: &mut Workspace, _, window, cx| {
                if reopen {
                    this.reopen_with(enc, window, cx);
                } else {
                    this.set_save_encoding(enc, window, cx);
                }
            },
        ));
        menu = menu.item(item);
    }
    menu
}

/// The editor's right-click menu: the usual edit items, then AI.
fn editor_menu(menu: gpui_kit::component::native_menu::NativeMenu, state: &Entity<EditorState>, cx: &App) -> gpui_kit::component::native_menu::NativeMenu {
    use gpui_kit::component::native_menu::NativeMenu;
    let caps = state.read(cx).context_menu_capabilities();
    let editable = !caps.is_disabled() && !caps.is_readonly();
    let menu = gpui_kit::component::input::default_context_menu(menu, caps);
    let ai = NativeMenu::new()
        .menu(tr("问 AI…", "Ask AI…"), Box::new(AiAsk))
        .separator()
        .menu_with_disabled(tr("润色", "Improve Writing"), !editable, Box::new(AiPolish))
        .menu_with_disabled(tr("改错（错别字和语法）", "Fix Spelling & Grammar"), !editable, Box::new(AiFix))
        .menu_with_disabled(tr("精简", "Make Shorter"), !editable, Box::new(AiShorten))
        .menu_with_disabled(tr("翻译（中⇄英）", "Translate (Chinese ⇄ English)"), !editable, Box::new(AiTranslate))
        .menu_with_disabled(tr("去 AI 味", "Remove AI Tells"), !editable, Box::new(AiHumanize))
        .separator()
        .menu(tr("解释", "Explain"), Box::new(AiExplain))
        .menu(tr("总结", "Summarize"), Box::new(AiSummarize));
    menu.separator()
        .menu_with_disabled(tr("格式化文档", "Format Document"), !editable, Box::new(FormatDocument))
        .separator()
        .submenu("AI", ai)
}

impl Focusable for Workspace {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.show_lsp_notes(window, cx);
        self.sync_studio(window,cx);
        self.sync_settings(cx);
        self.sync_ide_selection(cx);
        if !self.rendered_once {
            self.rendered_once = true;
            crate::trace::mark("window: first render");
            cx.on_next_frame(window, |_, _, _| crate::trace::mark("window: first frame drawn"));
        }
        // Opening a window sizes its content; the frame adds the title bar.
        let frame = window.window_bounds().get_bounds();
        self.last_bounds = Some(Bounds::new(frame.origin, window.viewport_size()));
        self.sync_appearance(window, cx);
        if std::mem::take(&mut self.editors_dirty) {
            cx.defer_in(window, |this, window, cx| this.update_all_editors(window, cx));
        }
        self.sync_vim_cursor(cx);
        self.sync_tag_match(cx);
        self.sync_marks(cx);
        let focus = self.render_focus(window, cx);
        self.sync_compare_scroll(cx);
        self.ensure_csv(window, cx);
        self.ensure_json(window, cx);
        self.ensure_line_blame(cx);
        // The text is hidden (only a preview or table shows) yet holds the
        // keyboard: the workspace takes it, so ⌘S and the other shortcuts
        // still work.
        let hidden_editor_focused = self.docs.get(self.active).is_some_and(|d| {
            d.view == preview::View::Preview && d.kind.previews() && d.panel.is_none() && d.compare.is_none() && d.editor.focus_handle(cx).is_focused(window)
        });
        if hidden_editor_focused {
            let f = self.focus.clone();
            window.defer(cx, move |window, cx| {
                f.focus(window, cx);
            });
        }
        let preview_pane = self.render_preview(cx);
        let doc_bar = self.render_doc_bar(cx);
        let ide_bar = self.render_ide_bar(cx);
        let crumbs = self.render_crumbs(cx);
        let next_edit = self.render_next_edit(cx);
        // Before anything reads the active document: focus may have moved
        // to the other pane.
        let other_pane = self.render_other_pane(window, cx);
        let active = self.active.min(self.docs.len().saturating_sub(1));
        let font_size = px(self.settings.font_size);
        let mono = cx.theme().mono_font_family.clone();
        let doc = &self.docs[active];
        let banner = self.render_banner(doc, cx);
        let find_bar = self.render_find_bar(cx);
        let conflict_bar = self.render_conflict_bar(cx);
        let cmdline = self.render_cmdline(cx);
        let ai_bar = self.render_ai_bar(cx);
        let status = self.render_status(doc, window, cx);
        let menu_state = doc.editor.clone();
        let (ws, pid) = (cx.entity().downgrade(), doc.id);
        let editor = Editor::new(&doc.editor)
            .on_paste(move |item, window, cx| ws.update(cx, |w, cx| w.md_paste(pid, item, window, cx)).unwrap_or(false))
            .gutter_style(gutter_style(cx))
            .context_menu(move |menu, _, cx| editor_menu(menu, &menu_state, cx))
            .bordered(false)
            .p_0()
            .h(relative(1.))
            .readonly(doc.readonly.is_some())
            .font_family(mono.clone())
            .text_size(font_size)
            .line_height(relative(self.line_height()))
            .into_any_element();
        let doc_id = doc.id;
        let body = if doc.panel.is_some() {
            self.render_panel(cx).unwrap_or_else(|| div().into_any_element())
        } else if doc.compare.is_some() {
            self.render_compare(editor, (mono, font_size), cx).unwrap_or_else(|| div().into_any_element())
        } else if let Some(p) = preview_pane {
            if doc.view == preview::View::Split {
                gpui_kit::component::resizable::h_resizable(("split", doc_id))
                    .child(gpui_kit::component::resizable::resizable_panel().child(editor))
                    .child(gpui_kit::component::resizable::resizable_panel().child(div().size_full().border_l_1().border_color(cx.theme().border).child(p)))
                    .into_any_element()
            } else {
                p
            }
        } else if self.shows_start(cx) {
            div().relative().size_full().child(editor).child(self.render_start(cx)).into_any_element()
        } else {
            editor
        };

        let body = match other_pane {
            Some((other, active_left)) => {
                let (a, b) = (div().size_full().child(body).into_any_element(), div().size_full().border_l_1().border_color(cx.theme().border).child(other).into_any_element());
                let (l, r) = if active_left { (a, b) } else { (b.into_any_element(), a) };
                gpui_kit::component::resizable::h_resizable("editor-split")
                    .child(gpui_kit::component::resizable::resizable_panel().child(l))
                    .child(gpui_kit::component::resizable::resizable_panel().child(r))
                    .into_any_element()
            }
            None => body,
        };
        let editor_part = v_flex().size_full().child(div().id(("doc", doc_id)).flex_1().min_h_0().child(body)).children(ai_bar).children(cmdline);
        let lower = match self.render_terminal_panel(cx) {
            Some(panel) => gpui_kit::component::resizable::v_resizable("terminal-split")
                .child(gpui_kit::component::resizable::resizable_panel().child(editor_part))
                .child(gpui_kit::component::resizable::resizable_panel().size(px(280.)).size_range(px(90.)..px(4000.)).child(panel))
                .into_any_element(),
            None => editor_part.into_any_element(),
        };
        let tabs = self.render_tabs(cx);
        let column = v_flex()
            .size_full()
            .children(crumbs)
            .children(next_edit)
            .children(banner)
            .children(doc_bar)
            .children(ide_bar)
            .children(find_bar)
            .children(conflict_bar)
            .child(div().flex_1().min_h_0().child(lower));
        let quick = self.render_quick_open(cx);
        let main_area=self.studio_area(column.into_any_element(),window,cx);
        let tools=self.tool_menu("studio-menu",cx);

        v_flex()
            .id("workspace")
            .key_context("Workspace")
            .track_focus(&self.focus)
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .on_action(cx.listener(Self::on_new))
            .on_action(cx.listener(Self::on_open))
            .on_action(cx.listener(Self::on_save))
            .on_action(cx.listener(Self::on_save_as))
            .on_action(cx.listener(Self::on_close_tab))
            .on_action(cx.listener(Self::on_next_tab))
            .on_action(cx.listener(Self::on_prev_tab))
            .on_action(cx.listener(Self::on_reload))
            .on_action(cx.listener(Self::on_go_to_line))
            .on_action(cx.listener(Self::on_repair))
            .on_action(cx.listener(Self::on_search))
            .on_action(cx.listener(Self::on_replace))
            .on_action(cx.listener(Self::on_find_next))
            .on_action(cx.listener(Self::on_find_previous))
            .on_action(cx.listener(Self::on_escape))
            .on_action(cx.listener(|this, _: &ToggleFindCase, w, cx| this.toggle_find_option(FindOption::CaseSensitive, w, cx)))
            .on_action(cx.listener(|this, _: &ToggleFindWord, w, cx| this.toggle_find_option(FindOption::WholeWord, w, cx)))
            .on_action(cx.listener(|this, _: &ToggleFindRegex, w, cx| this.toggle_find_option(FindOption::Regex, w, cx)))
            .on_action(cx.listener(|this, _: &ToggleVimMode, w, cx| this.toggle_vim(w, cx)))
            .on_action(cx.listener(|this, _: &OpenSettings, w, cx| this.open_settings(w, cx)))
            .on_action(cx.listener(|this, _: &CompareWith, w, cx| this.open_compare_picker(w, cx)))
            .on_action(cx.listener(|this, _: &FindInFolder, w, cx| this.open_find_in_folder(w, cx)))
            .on_action(cx.listener(Self::on_open_folder))
            .on_action(cx.listener(|this, _: &CloseFolder, w, cx| this.close_folder(w, cx)))
            .on_action(cx.listener(|this, _: &ToggleSidebar, _, cx| this.toggle_sidebar(cx)))
            .on_action(cx.listener(|this, _: &QuickOpen, w, cx| this.open_quick_open(w, cx)))
            .on_action(cx.listener(|this, _: &ToggleStudio, _, cx| this.toggle_tools(cx)))
            .on_action(cx.listener(|this, _: &RunProject, w, cx| this.run_task(Some(mojipad_core::runner::Mode::Run),w,cx)))
            .on_action(cx.listener(|this, _: &TestCurrent, w, cx| this.run_task(Some(mojipad_core::runner::Mode::Current),w,cx)))
            .on_action(cx.listener(|this, _: &RepeatTask, w, cx| this.run_task(None,w,cx)))
            .on_action(cx.listener(|this, _: &PreviousProject, w, cx| this.previous_project(w, cx)))
            .on_action(cx.listener(|this, _: &SwitchProject, w, cx| this.open_project_switcher(w, cx)))
            .on_action(cx.listener(|this, _: &OpenAsLog, w, cx| this.open_as_log(w, cx)))
            .on_action(cx.listener(|this, _: &ToggleNextEdit, w, cx| this.toggle_next_edit(w, cx)))
            .on_action(cx.listener(|this, _: &ShowPerformance, w, cx| this.show_performance(w, cx)))
            .on_action(cx.listener(|this, _: &ViewAsHex, w, cx| this.view_as_hex(w, cx)))
            .on_action(cx.listener(|this, _: &OpenRemote, w, cx| this.open_remote_dialog(w, cx)))
            .on_action(cx.listener(|this, _: &SaveProject, w, cx| this.save_project_dialog(w, cx)))
            .on_action(cx.listener(|this, _: &EditProjects, w, cx| this.edit_projects(w, cx)))
            .on_action(cx.listener(|this, _: &ImportProjects, w, cx| this.import_vscode_projects(w, cx)))
            .on_action(cx.listener(|this, _: &GoToDef, w, cx| this.go_to_definition(w, cx)))
            .on_action(cx.listener(|this, _: &FindReferences, w, cx| this.find_references(w, cx)))
            .on_action(cx.listener(|this, _: &ShowCallers, w, cx| this.show_callers(w, cx)))
            .on_action(cx.listener(|this, _: &GoBack, w, cx| this.go_back(w, cx)))
            .on_action(cx.listener(|this, _: &GoForward, w, cx| this.go_forward(w, cx)))
            .on_action(cx.listener(|this, _: &OutlineSymbols, w, cx| this.outline(w, cx)))
            .on_action(cx.listener(|this, _: &FolderSymbols, w, cx| this.project_symbols(w, cx)))
            .on_action(cx.listener(|this, _: &ConvertFolder, w, cx| this.open_convert_folder(w, cx)))
            .on_action(cx.listener(|this, _: &BlameLine, w, cx| this.blame_current_line(w, cx)))
            .on_action(cx.listener(|this, _: &ShowSourceControl, w, cx| this.show_source_control(w, cx)))
            .on_action(cx.listener(|this, _: &ScmCommit, w, cx| this.scm_commit(w, cx)))
            .on_action(cx.listener(|this, _: &ScmPull, w, cx| this.scm_pull(w, cx)))
            .on_action(cx.listener(|this, _: &ScmPush, w, cx| this.scm_push(w, cx)))
            .on_action(cx.listener(|this, _: &ScmFetch, w, cx| this.scm_fetch(w, cx)))
            .on_action(cx.listener(|this, _: &ScmStash, w, cx| this.scm_stash(w, cx)))
            .on_action(cx.listener(|this, _: &NewBranch, w, cx| this.scm_new_branch(w, cx)))
            .on_action(cx.listener(|this, _: &FileHistory, w, cx| this.open_history(true, w, cx)))
            .on_action(cx.listener(|this, _: &RepoHistory, w, cx| this.open_history(false, w, cx)))
            .on_action(cx.listener(|this, _: &BlameFile, w, cx| this.open_blame(w, cx)))
            .on_action(cx.listener(|this, _: &RevertChange, w, cx| this.revert_change(w, cx)))
            .on_action(cx.listener(|this, _: &CompareLastCommit, w, cx| this.compare_with(CompareTarget::LastCommit, w, cx)))
            .on_action(cx.listener(|this, _: &AiAsk, w, cx| this.ai_open_prompt(w, cx)))
            .on_action(cx.listener(|this, _: &AiPolish, w, cx| this.ai_start(mojipad_core::ai::Task::Polish, String::new(), w, cx)))
            .on_action(cx.listener(|this, _: &AiFix, w, cx| this.ai_start(mojipad_core::ai::Task::Fix, String::new(), w, cx)))
            .on_action(cx.listener(|this, _: &AiShorten, w, cx| this.ai_start(mojipad_core::ai::Task::Shorten, String::new(), w, cx)))
            .on_action(cx.listener(|this, _: &AiTranslate, w, cx| this.ai_start(mojipad_core::ai::Task::Translate, String::new(), w, cx)))
            .on_action(cx.listener(|this, _: &AiExplain, w, cx| this.ai_start(mojipad_core::ai::Task::Explain, String::new(), w, cx)))
            .on_action(cx.listener(|this, _: &AiSummarize, w, cx| this.ai_start(mojipad_core::ai::Task::Summarize, String::new(), w, cx)))
            .on_action(cx.listener(|this, _: &AiHumanize, w, cx| this.ai_start(mojipad_core::ai::Task::Humanize, String::new(), w, cx)))
            .on_action(cx.listener(|this, _: &ToggleAiTells, w, cx| this.toggle_tells(w, cx)))
            .on_action(cx.listener(|this, _: &ToggleSensitive, w, cx| this.toggle_sensitive(w, cx)))
            .on_action(cx.listener(|this, _: &ToggleStyleSamples, w, cx| this.toggle_style_samples(w, cx)))
            .on_action(cx.listener(|this, _: &AiCommitMessage, w, cx| this.scm_ai_message(w, cx)))
            .on_action(cx.listener(|this, _: &AiSettings, w, cx| this.open_ai_settings(w, cx)))
            .on_action(cx.listener(|this, _: &TogglePreview, _, cx| this.toggle_preview(cx)))
            .on_action(cx.listener(|this, _: &FormatDocument, w, cx| this.format_document(false, w, cx)))
            .on_action(cx.listener(|this, _: &MinifyJson, w, cx| this.format_document(true, w, cx)))
            .on_action(cx.listener(|this, _: &OpenInBrowser, w, cx| this.open_in_browser(w, cx)))
            .on_action(cx.listener(|this, _: &ToggleTerminal, w, cx| this.toggle_terminal(w, cx)))
            .on_action(cx.listener(|this, _: &RenameSymbol, w, cx| this.rename_symbol(w, cx)))
            .on_action(cx.listener(|this, _: &CommandPalette, w, cx| this.open_command_palette(w, cx)))
            .on_action(cx.listener(|this, _: &ToggleAiInline, w, cx| this.toggle_ai_inline(w, cx)))
            .on_action(cx.listener(|this, _: &ToggleChat, w, cx| this.toggle_chat(w, cx)))
            .on_action(cx.listener(|this, _: &NewChat, _, cx| this.new_chat(cx)))
            .on_action(cx.listener(|this, _: &SplitEditor, w, cx| this.toggle_split(w, cx)))
            .on_action(cx.listener(|this, _: &ToggleFocusMode, w, cx| this.toggle_focus(w, cx)))
            .on_action(cx.listener(|this, _: &CopyAsBbcode, w, cx| this.copy_as(mojipad_core::novel::Format::Bbcode, w, cx)))
            .on_action(cx.listener(|this, _: &CopyAsRoyalRoad, w, cx| this.copy_as(mojipad_core::novel::Format::RrHtml, w, cx)))
            .on_action(cx.listener(|this, _: &CopyAsPlainText, w, cx| this.copy_as(mojipad_core::novel::Format::Text, w, cx)))
            .on_action(cx.listener(|this, _: &ExportBook, w, cx| this.export_book(w, cx)))
            .on_action(cx.listener(|this, _: &CloseOtherTabs, w, cx| this.on_tab_action(CloseWhich::Others, w, cx)))
            .on_action(cx.listener(|this, _: &CloseSavedTabs, w, cx| this.on_tab_action(CloseWhich::Saved, w, cx)))
            .on_action(cx.listener(|this, _: &CloseAllTabs, w, cx| this.on_tab_action(CloseWhich::All, w, cx)))
            .on_action(cx.listener(|this, _: &CopyPath, _, cx| this.on_copy_path(false, cx)))
            .on_action(cx.listener(|this, _: &CopyRelativePath, _, cx| this.on_copy_path(true, cx)))
            .on_action(cx.listener(|this, _: &RevealInFinder, _, _| this.on_reveal()))
            .on_action(cx.listener(|this, _: &ShowProblems, _, cx| {
                this.sidebar.view = sidebar::SideView::Problems;
                this.sidebar.hidden = false;
                cx.notify();
            }))
            // Deferred: the window list reads every workspace, this one included.
            .on_action(cx.listener(|_, _: &NewWindow, _, cx| cx.defer(|cx| crate::windows::open_new(Vec::new(), cx).detach())))
            .on_action(cx.listener(|_, _: &CloseWindow, w, cx| w.defer(cx, crate::windows::close)))
            .on_action(cx.listener(|this, _: &NewTerminal, w, cx| this.new_terminal(None, w, cx)))
            .on_action(cx.listener(|this, _: &RunClaude, w, cx| this.new_terminal(Some(terminal::Agent::Claude), w, cx)))
            .on_action(cx.listener(|this, _: &RunCodex, w, cx| this.new_terminal(Some(terminal::Agent::Codex), w, cx)))
            .on_action(cx.listener(|this, a: &OpenLink, w, cx| this.open_link(&a.url, w, cx)))
            .on_action(cx.listener(|this, a: &ToggleTask, w, cx| this.toggle_task(a, w, cx)))
            .on_action(cx.listener(Self::on_open_recent))
            .on_action(cx.listener(Self::on_clear_recent))
            .on_action(cx.listener(Self::on_toggle_wrap))
            .on_action(cx.listener(Self::on_toggle_line_numbers))
            .on_action(cx.listener(Self::on_zoom_in))
            .on_action(cx.listener(Self::on_zoom_out))
            .on_action(cx.listener(Self::on_zoom_reset))
            .on_action(cx.listener(Self::on_about))
            .on_action(cx.listener(Self::on_minimize))
            .on_action(cx.listener(Self::on_quit))
            .on_action(|_: &Hide, _, cx| cx.hide())
            .on_action(|_: &HideOthers, _, cx| cx.hide_other_apps())
            .on_action(|_: &ShowAll, _, cx| cx.unhide_other_apps())
            .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                for p in paths.paths() {
                    this.open_path(p.clone(), window, cx);
                }
            }))
            .relative()
            // The tabs share the row with the traffic lights / window buttons.
            .map(|d| match focus {
                // Focus mode: the text alone.
                Some(f) => d.child(div().flex_1().min_h_0().child(f)),
                None => d
                    .child(gpui_kit::component::TitleBar::new()
                        .when(self.sidebar.root.is_none() || self.sidebar.hidden, |bar| bar.child(h_flex().px_1().flex_none().child(self.project_button(cx))))
                        .child(div().flex_1().min_w_0().h_full().child(tabs))
                        .child(Button::new("studio-run").ghost().small().label("▶").tooltip(tr("运行项目","Run Project")).on_click(cx.listener(|this,_,w,cx|this.run_task(Some(mojipad_core::runner::Mode::Run),w,cx))))
                        .child(Button::new("studio-debug").ghost().small().label(tr("调试","Debug")).on_click(cx.listener(|this,_,_,cx|this.show_debug(cx))))
                        .child(tools))
                    .child(div().flex_1().min_h_0().child(main_area))
                    .child(status),
            })
            .children(quick)
            // Painted last: the frame is done (Help → Performance).
            .child(canvas(|_, _, _| {}, |_, _, _, _| crate::trace::painted()).absolute().size_0())
    }
}

/// Line numbers dimmer than the code, the current one as bright. (The
/// editor would use the UI's muted text, nearly as bright as the code in
/// dark themes; gpui-kit 0.13 drops the themes' `editor.line_number`.)
pub(crate) fn gutter_style(cx: &App) -> gpui_kit::component::input::GutterStyle {
    let (dim, active) = line_number_colors(cx);
    gpui_kit::component::input::GutterStyle::default().with_line_number_color(dim).with_active_line_number_color(active)
}

/// (Other lines', current line's) number colors.
pub(crate) fn line_number_colors(cx: &App) -> (Hsla, Hsla) {
    let theme = cx.theme();
    let style = &theme.highlight_theme.style;
    let bg = style.editor_background.unwrap_or(theme.background);
    let fg = style.editor_foreground.unwrap_or(theme.foreground);
    let dim = style.editor_line_number.unwrap_or_else(|| bg.blend(theme.muted_foreground.opacity(0.6)));
    (dim, style.editor_active_line_number.unwrap_or(fg))
}
