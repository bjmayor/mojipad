//! Several windows, one project each, in one process.
//!
//! Each window keeps its own session (open tabs, unsaved text, folder) in a
//! folder of the data dir: `session`, `session-2` … `windows.json` lists
//! them with their positions, so quitting and starting again brings every
//! window back. Settings, recent files and remembered encodings are shared.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gpui_kit::*;
use mojipad_core::memory::EncodingMemory;
use mojipad_core::recent::RecentFiles;
use serde::{Deserialize, Serialize};

use crate::workspace::Workspace;

/// Started with `MOJIPAD_BACKGROUND` (scripted screenshots / benchmarks):
/// never take the keyboard focus from the app the user is working in.
pub fn background() -> bool {
    std::env::var_os("MOJIPAD_BACKGROUND").is_some()
}

fn bring_to_front(window: &mut Window) {
    if !background() {
        window.activate_window();
    }
}

/// The first window's session folder (also where single-window versions kept it).
pub const FIRST_SLOT: &str = "session";

struct Entry {
    slot: String,
    handle: AnyWindowHandle,
    view: WeakEntity<Workspace>,
    /// When the window was last brought to the front.
    active_at: u64,
    bounds: Option<Bounds<Pixels>>,
}

/// State every window of one data dir shares.
#[derive(Clone)]
pub struct Shared {
    pub recent: Rc<RefCell<RecentFiles>>,
    /// Folders opened, most recent first (Switch Project).
    pub projects: Rc<RefCell<RecentFiles>>,
    /// Saved projects and the Git repositories found for them.
    pub saved: Rc<RefCell<SavedProjects>>,
    pub memory: Rc<RefCell<EncodingMemory>>,
}

/// The saved project list (Project Manager style), re-read when its file
/// changes, and the repositories found under its Git base folders.
pub struct SavedProjects {
    pub file: PathBuf,
    pub list: mojipad_core::projects::ProjectList,
    /// The file couldn't be read (shown, the old list kept).
    pub error: Option<String>,
    stamp: Option<std::time::SystemTime>,
    pub git: Vec<PathBuf>,
    pub git_at: Option<std::time::Instant>,
    pub scanning: bool,
}

impl SavedProjects {
    fn new(file: PathBuf) -> Self {
        let mut s = SavedProjects { file, list: Default::default(), error: None, stamp: None, git: Vec::new(), git_at: None, scanning: false };
        s.reload();
        s
    }

    /// Re-read the file if it changed (the user may edit it).
    pub fn reload(&mut self) {
        let stamp = std::fs::metadata(&self.file).and_then(|m| m.modified()).ok();
        if stamp.is_some() && stamp == self.stamp {
            return;
        }
        self.stamp = stamp;
        match mojipad_core::projects::ProjectList::load(&self.file) {
            Ok(l) => {
                if l.git_base_folders != self.list.git_base_folders || l.git_max_depth != self.list.git_max_depth {
                    self.git_at = None;
                }
                self.list = l;
                self.error = None;
            }
            Err(e) => self.error = Some(e),
        }
    }

    pub fn save(&mut self) -> Result<(), String> {
        self.list.save(&self.file)?;
        self.stamp = std::fs::metadata(&self.file).and_then(|m| m.modified()).ok();
        self.git_at = None;
        Ok(())
    }

    /// Whether the list was ever written (VS Code's is imported once).
    pub fn exists(&self) -> bool {
        self.file.exists()
    }
}

struct Windows {
    data_dir: PathBuf,
    entries: Vec<Entry>,
    clock: u64,
    /// Slots whose window is being created: not in `entries` yet, but not free either.
    opening: Vec<String>,
    /// Start-up is still bringing the last run's windows back.
    restoring: bool,
    /// Files and folders that arrived meanwhile (a second launch, the Finder),
    /// opened once the windows are back.
    queued: Vec<Vec<PathBuf>>,
}

impl Global for Windows {}

/// Shared state per data dir (tests open several in one app).
#[derive(Default)]
struct SharedState(Vec<(PathBuf, Shared)>);

impl Global for SharedState {}

pub fn shared(data_dir: &Path, cx: &mut App) -> Shared {
    if !cx.has_global::<SharedState>() {
        cx.set_global(SharedState::default());
    }
    let state = cx.global_mut::<SharedState>();
    if let Some((_, s)) = state.0.iter().find(|(d, _)| d == data_dir) {
        return s.clone();
    }
    let recent = RecentFiles::load(data_dir.join("recent.json"));
    let mut projects = RecentFiles::load_keeping(data_dir.join("projects.json"), 60);
    if projects.is_new() {
        // Start from the folders in Open Recent.
        for p in recent.paths().iter().rev().filter(|p| p.is_dir()) {
            projects.add(p);
        }
    }
    let s = Shared {
        recent: Rc::new(RefCell::new(recent)),
        projects: Rc::new(RefCell::new(projects)),
        saved: Rc::new(RefCell::new(SavedProjects::new(data_dir.join("saved-projects.json")))),
        memory: Rc::new(RefCell::new(EncodingMemory::load(data_dir.join("encodings.json")))),
    };
    state.0.push((data_dir.to_path_buf(), s.clone()));
    s
}

#[derive(Serialize, Deserialize, Default)]
struct SavedList {
    windows: Vec<SavedWindow>,
}

#[derive(Serialize, Deserialize, Clone)]
struct SavedWindow {
    slot: String,
    /// x, y, width, height.
    #[serde(default)]
    bounds: Option<[f32; 4]>,
}

fn list_file(data_dir: &Path) -> PathBuf {
    data_dir.join("windows.json")
}

fn load_list(data_dir: &Path) -> Vec<SavedWindow> {
    let list: SavedList = std::fs::read(list_file(data_dir)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    let mut out: Vec<SavedWindow> = Vec::new();
    for w in list.windows {
        let valid = !w.slot.is_empty() && w.slot.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
        if valid && !out.iter().any(|o| o.slot == w.slot) {
            out.push(w);
        }
    }
    if out.is_empty() {
        out.push(SavedWindow { slot: FIRST_SLOT.into(), bounds: None });
    }
    out
}

fn reg(cx: &mut App) -> Option<&mut Windows> {
    if cx.has_global::<Windows>() { Some(cx.global_mut::<Windows>()) } else { None }
}

fn live(cx: &App) -> Vec<(String, AnyWindowHandle, Entity<Workspace>)> {
    let Some(w) = cx.try_global::<Windows>() else { return Vec::new() };
    w.entries.iter().filter_map(|e| Some((e.slot.clone(), e.handle, e.view.upgrade()?))).collect()
}

fn prune(cx: &mut App) {
    if let Some(w) = reg(cx) {
        w.entries.retain(|e| e.view.upgrade().is_some());
    }
}

/// Whether windows are managed here (the app), not opened by hand (tests).
pub fn managed(cx: &App) -> bool {
    cx.has_global::<Windows>()
}

/// How many windows are open.
pub fn count(cx: &App) -> usize {
    live(cx).len()
}

/// The open windows' workspaces, front-most first.
pub fn workspaces(cx: &App) -> Vec<Entity<Workspace>> {
    let Some(w) = cx.try_global::<Windows>() else { return Vec::new() };
    let mut v: Vec<_> = w.entries.iter().filter_map(|e| Some((e.active_at, e.view.upgrade()?))).collect();
    v.sort_by_key(|e| std::cmp::Reverse(e.0));
    v.into_iter().map(|(_, v)| v).collect()
}

fn save_list(cx: &mut App) {
    prune(cx);
    crate::ide::folders_changed(cx);
    let Some(w) = cx.try_global::<Windows>() else { return };
    let list = SavedList {
        windows: w
            .entries
            .iter()
            .map(|e| SavedWindow {
                slot: e.slot.clone(),
                bounds: e.bounds.map(|b| [f32::from(b.origin.x), f32::from(b.origin.y), f32::from(b.size.width), f32::from(b.size.height)]),
            })
            .collect(),
    };
    if let Ok(json) = serde_json::to_vec_pretty(&list) {
        let _ = std::fs::create_dir_all(&w.data_dir);
        let _ = mojipad_core::file::write(&list_file(&w.data_dir), &json);
    }
}

/// Note the window came to the front (files from elsewhere go to the latest one).
pub fn touched(handle: AnyWindowHandle, cx: &mut App) {
    if let Some(w) = reg(cx) {
        w.clock += 1;
        let t = w.clock;
        if let Some(e) = w.entries.iter_mut().find(|e| e.handle == handle) {
            e.active_at = t;
        }
    }
}

/// Start up: bring back the windows of the last run, then open `initial`.
pub fn launch(data_dir: PathBuf, initial: Vec<PathBuf>, cx: &mut App) -> Task<()> {
    let saved = load_list(&data_dir);
    cx.set_global(Windows { data_dir, entries: Vec::new(), clock: 0, opening: Vec::new(), restoring: true, queued: Vec::new() });
    cx.on_app_quit(|cx| {
        persist_all(cx);
        crate::ide::stop(cx);
        async {}
    })
    .detach();
    cx.spawn(async move |cx| {
        for w in saved {
            let bounds = w.bounds.map(|[x, y, wd, h]| Bounds::new(point(px(x), px(y)), size(px(wd.max(400.)), px(h.max(300.)))));
            let task = cx.update(|cx| open_slot(w.slot, bounds, Vec::new(), cx));
            task.await;
        }
        cx.update(|cx| {
            let queued = reg(cx).map(|w| {
                w.restoring = false;
                std::mem::take(&mut w.queued)
            });
            if count(cx) == 0 {
                open_new(Vec::new(), cx).detach();
            }
            if !initial.is_empty() {
                route(initial, cx);
            }
            for paths in queued.unwrap_or_default() {
                route(paths, cx);
            }
        });
    })
}

fn next_slot(cx: &App) -> String {
    let w = cx.global::<Windows>();
    let taken = |s: &str| w.opening.iter().any(|o| o == s) || w.entries.iter().any(|e| e.slot == s && e.view.upgrade().is_some());
    if !taken(FIRST_SLOT) {
        return FIRST_SLOT.into();
    }
    (2..).map(|n| format!("{FIRST_SLOT}-{n}")).find(|s| !taken(s)).unwrap_or_default()
}

/// Open a new window, its session empty, showing `paths`.
pub fn open_new(paths: Vec<PathBuf>, cx: &mut App) -> Task<Option<Entity<Workspace>>> {
    if !managed(cx) {
        return Task::ready(None);
    }
    let slot = next_slot(cx);
    // Leftovers of a window closed while its files were being written.
    let dir = cx.global::<Windows>().data_dir.join(&slot);
    let _ = std::fs::remove_dir_all(&dir);
    open_slot(slot, None, paths, cx)
}

/// Where a new window goes: offset from the front window, or centered.
fn cascade(cx: &mut App) -> Bounds<Pixels> {
    if let Some(b) = workspaces(cx).first().and_then(|v| v.read(cx).last_bounds) {
        return Bounds::new(point(b.origin.x + px(28.), b.origin.y + px(28.)), b.size);
    }
    Bounds::centered(None, size(px(1100.), px(760.)), cx)
}

fn open_slot(slot: String, bounds: Option<Bounds<Pixels>>, paths: Vec<PathBuf>, cx: &mut App) -> Task<Option<Entity<Workspace>>> {
    let data_dir = cx.global::<Windows>().data_dir.clone();
    cx.global_mut::<Windows>().opening.push(slot.clone());
    let mut bounds = bounds.unwrap_or_else(|| cascade(cx));
    // MOJIPAD_OFFSCREEN (with the `shots` feature): nobody sees the window.
    if cfg!(feature = "shots") && std::env::var_os("MOJIPAD_OFFSCREEN").is_some() {
        bounds.origin = point(px(-10000.), px(-10000.));
    }
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        app_id: Some("mojipad".into()),
        focus: !background(),
        // Tabs in the title bar.
        ..gpui_kit::component::TitleBar::window_options()
    };
    let s = slot.clone();
    let task = gpui_kit::open_window(options, cx, move |window, cx| {
        let view = cx.new(|cx| Workspace::new_in(data_dir, &s, paths, window, cx));
        let weak = view.downgrade();
        window.on_window_should_close(cx, move |window, cx| should_close(&weak, window, cx));
        view
    });
    cx.spawn(async move |cx| {
        let opened = task.await.ok();
        let (handle, view) = match opened {
            Some(opened) => opened,
            None => {
                cx.update(|cx| {
                    if let Some(w) = reg(cx) {
                        w.opening.retain(|s| s != &slot);
                    }
                });
                return None;
            }
        };
        cx.update(|cx| {
            let w = cx.global_mut::<Windows>();
            w.opening.retain(|s| s != &slot);
            w.clock += 1;
            let t = w.clock;
            w.entries.push(Entry { slot, handle, view: view.downgrade(), active_at: t, bounds: Some(bounds) });
            save_list(cx);
            #[cfg(feature = "shots")]
            shot(handle, cx);
        });
        Some(view)
    })
}

/// The window is about to close. The last one quits (its tabs are kept
/// for next time); another one with unsaved changes asks first.
fn should_close(view: &WeakEntity<Workspace>, window: &mut Window, cx: &mut App) -> bool {
    let Some(view) = view.upgrade() else { return true };
    if count(cx) <= 1 {
        persist_all(cx);
        cx.quit();
        return true;
    }
    let unsaved = view.read(cx).unsaved_count();
    if unsaved > 0 {
        view.update(cx, |w, cx| w.ask_close_window(unsaved, window, cx));
        return false;
    }
    forget(window.window_handle(), cx);
    true
}

/// Drop a closed window and its session.
pub fn forget(handle: AnyWindowHandle, cx: &mut App) {
    let Some(w) = reg(cx) else { return };
    if let Some(ix) = w.entries.iter().position(|e| e.handle == handle) {
        let e = w.entries.remove(ix);
        if let Some(v) = e.view.upgrade() {
            v.update(cx, |w, cx| {
                w.remember_project_layout(cx);
                w.stop_persisting();
            });
        }
        let dir = cx.global::<Windows>().data_dir.join(&e.slot);
        let _ = std::fs::remove_dir_all(dir);
    }
    save_list(cx);
}

/// Close a window as its close button would.
pub fn close(window: &mut Window, cx: &mut App) {
    let handle = window.window_handle();
    let Some(view) = live(cx).into_iter().find(|(_, h, _)| *h == handle).map(|(_, _, v)| v) else {
        window.remove_window();
        return;
    };
    if should_close(&view.downgrade(), window, cx) {
        window.remove_window();
    }
}

/// Save every window's session and the window list (quitting).
pub fn persist_all(cx: &mut App) {
    let wins = live(cx);
    for (_, handle, view) in &wins {
        let bounds = view.read(cx).last_bounds;
        if let Some(b) = bounds
            && let Some(w) = reg(cx)
            && let Some(e) = w.entries.iter_mut().find(|e| e.handle == *handle)
        {
            e.bounds = Some(b);
        }
        view.update(cx, |w, cx| w.persist_now(cx));
    }
    save_list(cx);
}

/// Quit, keeping every window for next time.
pub fn quit(cx: &mut App) {
    persist_all(cx);
    cx.quit();
}

fn is_within(path: &Path, root: &Path) -> bool {
    path.starts_with(root)
}

/// Open files and folders from outside (Finder, the command line, a second
/// launch): a folder already open is brought to the front, another one
/// gets its own window; a file goes to the window whose folder holds it,
/// or the front window.
pub fn route(paths: Vec<PathBuf>, cx: &mut App) {
    // The windows of the last run are still opening: there is no window to
    // show or to match yet, and adding one now would be a duplicate.
    if let Some(w) = reg(cx).filter(|w| w.restoring) {
        w.queued.push(paths);
        return;
    }
    let wins = workspaces(cx);
    let handle_of = |v: &Entity<Workspace>, cx: &App| {
        let id = v.entity_id();
        cx.global::<Windows>().entries.iter().find(|e| e.view.entity_id() == id).map(|e| e.handle)
    };
    if paths.is_empty() {
        match wins.first() {
            Some(v) => {
                if let Some(h) = handle_of(v, cx) {
                    let _ = h.update(cx, |_, window, _| bring_to_front(window));
                }
            }
            None => open_new(Vec::new(), cx).detach(),
        }
        return;
    }
    let mut new_folders: Vec<PathBuf> = Vec::new();
    for p in paths {
        // ssh://host/path: the front window reads it from the server.
        if p.to_str().is_some_and(|s| s.starts_with("ssh://")) {
            match wins.first().and_then(|v| Some((v.clone(), handle_of(v, cx)?))) {
                Some((v, h)) => {
                    let _ = h.update(cx, |_, window, cx| {
                        bring_to_front(window);
                        v.update(cx, |w, cx| w.open_path(p, window, cx));
                    });
                }
                None => open_new(vec![p], cx).detach(),
            }
            continue;
        }
        let p = mojipad_core::file::canonical(&p);
        let target = if p.is_dir() {
            wins.iter().find(|v| v.read(cx).folder().as_ref() == Some(&p)).or_else(|| wins.iter().find(|v| v.read(cx).is_blank(cx)))
        } else {
            wins.iter()
                .filter_map(|v| Some((v.read(cx).folder()?, v)))
                .filter(|(root, _)| is_within(&p, root))
                .max_by_key(|(root, _)| root.components().count())
                .map(|(_, v)| v)
                .or(wins.first())
        };
        match target {
            Some(v) => {
                let Some(h) = handle_of(v, cx) else { continue };
                let v = v.clone();
                let _ = h.update(cx, |_, window, cx| {
                    bring_to_front(window);
                    v.update(cx, |w, cx| w.open_path(p, window, cx));
                });
            }
            None if p.is_dir() => {
                if !new_folders.contains(&p) {
                    new_folders.push(p);
                }
            }
            None => open_new(vec![p], cx).detach(),
        }
    }
    for dir in new_folders {
        open_new(vec![dir], cx).detach();
    }
}

/// A window took new settings: the others follow, and they are saved.
pub fn settings_changed(from: EntityId, json: String, cx: &mut App) {
    for (_, handle, view) in live(cx) {
        if view.entity_id() == from {
            continue;
        }
        let json = json.clone();
        let _ = handle.update(cx, |_, window, cx| view.update(cx, |w, cx| w.adopt_settings(&json, window, cx)));
    }
}

/// The window showing a workspace.
pub fn window_of(view: &Entity<Workspace>, cx: &App) -> Option<AnyWindowHandle> {
    let id = view.entity_id();
    cx.try_global::<Windows>()?.entries.iter().find(|e| e.view.entity_id() == id).map(|e| e.handle)
}

/// `MOJIPAD_SHOT=<file.png>:<seconds>`: after that long, draw the window,
/// save it as a PNG and quit (screenshots without disturbing anyone).
#[cfg(feature = "shots")]
fn shot(handle: AnyWindowHandle, cx: &mut App) {
    let Ok(spec) = std::env::var("MOJIPAD_SHOT") else { return };
    let (path, secs) = spec.rsplit_once(':').map_or((spec.as_str(), 5.0), |(p, s)| (p, s.parse().unwrap_or(5.0)));
    let path = PathBuf::from(path);
    cx.spawn(async move |cx| {
        cx.background_executor().timer(std::time::Duration::from_secs_f64(secs)).await;
        cx.update(|cx| {
            let r = handle.update(cx, |_, window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
                window.render_to_image()
            });
            match r {
                Ok(Ok(img)) => {
                    if let Err(e) = img.save(&path) {
                        eprintln!("mojipad: can't save {}: {e}", path.display());
                    }
                }
                Ok(Err(e)) => eprintln!("mojipad: render failed: {e}"),
                Err(e) => eprintln!("mojipad: no window: {e}"),
            }
            quit(cx);
        });
    })
    .detach();
}
