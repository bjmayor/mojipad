//! Language servers: one per (server, project) started on demand, told
//! about open files, asked first by code navigation (which falls back to the
//! built-in index when there's no server or no answer).

use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gpui_kit::component::{
    Sizable as _, WindowExt as _,
    button::{Button, ButtonVariants as _},
    menu::{DropdownMenu as _, PopupMenu, PopupMenuItem},
    notification::Notification,
};
use gpui_kit::*;
use mojipad_core::code::{self, Lang, Location, Tag};
use mojipad_core::lsp::{self, Client};
use mojipad_core::pins::{Pinned, Pins};
use mojipad_core::servers::{self, Found, Installed, Source, Spec, Want};
use mojipad_core::encoding;
use serde_json::Value;

use super::Workspace;
use crate::i18n::tr;

/// A document's link to its language server, shared with the editor's
/// providers.
#[derive(Default)]
pub(super) struct LspDoc {
    pub(super) client: Option<Arc<Client>>,
    path: Option<PathBuf>,
    lang: Option<Lang>,
    version: i32,
    sent: u64,
    opened: bool,
}

pub(super) type LspDocRef = Arc<Mutex<LspDoc>>;

fn hash(text: &str) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut h);
    h.finish()
}

impl LspDoc {
    /// Make sure the server has `text` (open the file the first time).
    pub(super) fn sync(&mut self, text: &str) {
        let (Some(c), Some(p), Some(lang)) = (&self.client, &self.path, self.lang) else { return };
        let h = hash(text);
        if !self.opened {
            self.version = 1;
            c.did_open(p, lang, self.version, text);
            self.opened = true;
            self.sent = h;
        } else if h != self.sent {
            self.version += 1;
            c.did_change(p, self.version, text);
            self.sent = h;
        }
    }

    fn close(&mut self) {
        if let (Some(c), Some(p), true) = (&self.client, &self.path, self.opened) {
            c.did_close(p);
        }
        self.opened = false;
    }
}

/// The client for `doc` if the server already has exactly `text` — for
/// requests made after a delay, whose text may be older than what was sent
/// since (sending it would wind the server's copy back).
pub(super) fn client_if_current(doc: &LspDocRef, text: &str) -> Option<(Arc<Client>, PathBuf)> {
    let d = doc.lock().ok()?;
    if !d.opened || d.sent != hash(text) {
        return None;
    }
    Some((d.client.clone()?, d.path.clone()?))
}

/// The client for `doc`, synced with `text`; `None` without a server.
pub(super) fn client_for(doc: &LspDocRef, text: &str) -> Option<(Arc<Client>, PathBuf)> {
    let mut d = doc.lock().ok()?;
    d.sync(text);
    Some((d.client.clone()?, d.path.clone()?))
}

enum Slot {
    Starting(Vec<u64>),
    Ready(Arc<Client>),
    Failed,
}

/// Servers found for a language.
enum Discovery {
    Searching(Vec<u64>),
    Done {
        found: Vec<Found>,
        /// What installing one needs first ("Node.js (npm)"), when none
        /// was found.
        missing: Option<&'static str>,
    },
}

/// A running server: (language key, executable, project root).
type SlotKey = (&'static str, PathBuf, PathBuf);

/// Servers found for a language, given what a project wants.
type FoundKey = (&'static str, Want);

#[derive(Default)]
pub(super) struct LspState {
    servers: HashMap<SlotKey, Slot>,
    found: HashMap<FoundKey, Discovery>,
    /// Each project's pinned versions.
    pins: HashMap<PathBuf, Arc<Pins>>,
    /// Languages offered an install this session.
    prompted: HashSet<String>,
    installing: HashSet<&'static str>,
    /// Notifications to show at the next render (they need the window).
    notes: Vec<Notification>,
    /// Install prompts to take down at the next render (installed now).
    dismiss: Vec<SharedString>,
}

/// What the status bar says about a document's server.
pub(super) enum ServerState {
    Searching,
    None,
    Off,
    Installing(&'static str),
    Starting(String),
    Ready(String),
    Failed(String),
}

impl Workspace {
    fn servers_dir(&self) -> PathBuf {
        self.data_dir.join("servers")
    }

    /// Connect a document to its language server (finding and starting it
    /// if needed).
    pub(super) fn lsp_attach(&mut self, id: u64, cx: &mut Context<Self>) {
        if !self.settings.language_servers {
            return;
        }
        let Some(ix) = self.doc_ix(id) else { return };
        let doc = &self.docs[ix];
        if doc.compare.is_some() || doc.panel.is_some() {
            return;
        }
        let Some(path) = doc.path.clone() else { return };
        let Some(lang) = Lang::for_path(&path) else { return };
        let key = servers::lang_key(lang);
        {
            let mut d = doc.lsp.lock().unwrap();
            d.close();
            *d = LspDoc { path: Some(path.clone()), lang: Some(lang), ..Default::default() };
        }
        if self.settings.language_servers_off.iter().any(|k| k == key) {
            return;
        }
        let root = lsp::project_root(&path, lang, self.sidebar.root.as_deref());
        // A file in a remote folder: the server's own language server, over ssh.
        if let Some(t) = self.remote_of(&root) {
            let slot_key = (key, PathBuf::from(format!("ssh:{}", t.place())), root.clone());
            return self.lsp_start_slot(id, slot_key, cx, move || Client::start_remote(lang, &t, &root));
        }
        let pins = match self.lsp.pins.get(&root) {
            Some(p) => p.clone(),
            None => {
                // What the project chose for its runtimes goes over what its files pin.
                let p = Arc::new(self.apply_runtime_choices(Pins::read(&root), &root));
                self.lsp.pins.insert(root.clone(), p.clone());
                p
            }
        };
        let want = Want::new(lang, &pins);
        let fkey = (key, want.clone());
        let chosen = self.settings.language_server_paths.get(key).cloned();
        let found = match self.lsp.found.get_mut(&fkey) {
            Some(Discovery::Searching(waiting)) => {
                waiting.push(id);
                return;
            }
            Some(Discovery::Done { found, missing }) => {
                let choice = servers::pick(found, &want, chosen.as_deref());
                let (picked, unmet, none, missing) = (choice.found.cloned(), choice.unmet, found.is_empty(), *missing);
                if let Some(pin) = unmet {
                    self.lsp_offer_pinned(lang, &want, pin, picked.as_ref().map(Found::label), cx);
                }
                if none && want.server.is_none() {
                    self.lsp_offer_install(lang, missing, cx);
                    return;
                }
                picked
            }
            None => {
                self.lsp.found.insert(fkey.clone(), Discovery::Searching(vec![id]));
                let dir = self.servers_dir();
                let want = want.clone();
                let task = cx.background_executor().spawn(async move {
                    let mut found = servers::discover(lang, Some(&dir), &want);
                    if let Some(c) = chosen
                        && servers::choose(&found, Some(&c)).is_none()
                        && let Some(f) = servers::at_path(lang, &c)
                    {
                        found.insert(0, f);
                    }
                    let missing = if found.is_empty() { servers::installable(lang).and_then(servers::missing_tool) } else { None };
                    (found, missing)
                });
                cx.spawn(async move |this, cx| {
                    let (found, missing) = task.await;
                    let _ = this.update(cx, |this, cx| {
                        let waiting = match this.lsp.found.insert(fkey, Discovery::Done { found, missing }) {
                            Some(Discovery::Searching(w)) => w,
                            _ => Vec::new(),
                        };
                        for id in waiting {
                            this.lsp_attach(id, cx);
                        }
                        cx.notify();
                    });
                })
                .detach();
                cx.notify();
                return;
            }
        };
        let Some(found) = found else { return };
        let server = found.server_for(lang, &want);
        let slot_key = (key, server.exe.clone(), root.clone());
        self.lsp_start_slot(id, slot_key, cx, move || Client::start(server, &root));
    }

    /// Connect `id` to the server in `slot_key`, starting it with `start`
    /// if it isn't running.
    fn lsp_start_slot(&mut self, id: u64, slot_key: (&'static str, PathBuf, PathBuf), cx: &mut Context<Self>, start: impl FnOnce() -> Result<Client, String> + Send + 'static) {
        match self.lsp.servers.get_mut(&slot_key) {
            Some(Slot::Ready(c)) if c.is_alive() => {
                let c = c.clone();
                self.lsp_connect(id, c, cx);
            }
            Some(Slot::Starting(waiting)) => waiting.push(id),
            Some(Slot::Failed) => {}
            _ => {
                self.lsp.servers.insert(slot_key.clone(), Slot::Starting(vec![id]));
                let task = cx.background_executor().spawn(async move { start() });
                cx.spawn(async move |this, cx| {
                    let result = task.await;
                    let _ = this.update(cx, |this, cx| {
                        // Gone meanwhile (switched or turned off): let it stop.
                        let Some(Slot::Starting(waiting)) = this.lsp.servers.remove(&slot_key) else { return };
                        match result {
                            Ok(c) => {
                                let c = Arc::new(c);
                                this.lsp.servers.insert(slot_key, Slot::Ready(c.clone()));
                                for id in waiting {
                                    this.lsp_connect(id, c.clone(), cx);
                                }
                                this.watch_lsp_progress(cx);
                            }
                            Err(_) => {
                                this.lsp.servers.insert(slot_key, Slot::Failed);
                            }
                        }
                        cx.notify();
                    });
                })
                .detach();
            }
        }
        cx.notify();
    }

    fn lsp_connect(&mut self, id: u64, client: Arc<Client>, cx: &mut Context<Self>) {
        let Some(ix) = self.doc_ix(id) else { return };
        let text = self.docs[ix].editor.read(cx).text().to_string();
        let mut d = self.docs[ix].lsp.lock().unwrap();
        d.client = Some(client);
        d.sync(&text);
    }

    /// Stop `key`'s servers and reconnect its documents (after a switch).
    fn lsp_restart(&mut self, key: &'static str, cx: &mut Context<Self>) {
        self.lsp.servers.retain(|k, _| k.0 != key);
        let ids: Vec<u64> = self
            .docs
            .iter()
            .filter(|d| d.path.as_deref().and_then(Lang::for_path).is_some_and(|l| servers::lang_key(l) == key))
            .map(|d| d.id)
            .collect();
        for id in ids {
            if let Some(ix) = self.doc_ix(id)
                && let Ok(mut d) = self.docs[ix].lsp.lock()
            {
                d.close();
                d.client = None;
            }
            self.lsp_attach(id, cx);
        }
        cx.notify();
    }

    /// Offer once per session to install a server for `lang`.
    fn lsp_offer_install(&mut self, lang: Lang, missing: Option<&'static str>, cx: &mut Context<Self>) {
        let key = servers::lang_key(lang);
        let Some(spec) = servers::installable(lang) else { return };
        if self.settings.no_install_prompt.iter().any(|k| k == key) || !self.lsp.prompted.insert(key.to_string()) {
            return;
        }
        let view = cx.entity();
        let lang_name = servers::lang_name(lang);
        let message = match missing {
            Some(tool) => format!("{}{tool}{}{}", tr("需要先安装 ", "Install "), tr("，然后才能一键安装 ", " first; then Mojipad can install "), spec.name),
            None => format!(
                "{}{}{}",
                tr("装上 ", "Install "),
                spec.name,
                tr(
                    "，跳转定义、查找引用会按类型精确匹配（现在用的是内置索引）。",
                    " for exact, type-aware definitions and references (now using the built-in index).",
                )
            ),
        };
        let title = format!("{lang_name} {}", tr("语言服务器", "language server"));
        let never = view.clone();
        let mut note = Notification::info(message)
            .title(title)
            .id1::<LspState>(key)
            .autohide(false)
            .content(move |_, _, cx| {
                let never = never.clone();
                let me = cx.entity();
                div()
                    .w_full()
                    .pt_1()
                    .child(Button::new("never").ghost().xsmall().label(tr("不再提示", "Don't ask again")).on_click(
                        move |_, window, cx| {
                            never.update(cx, |this, cx| {
                                this.settings.no_install_prompt.push(key.to_string());
                                this.schedule_persist(cx);
                            });
                            me.update(cx, |n, cx| n.dismiss(window, cx));
                        },
                    ))
                    .into_any_element()
            });
        if missing.is_none() {
            note = note.action(move |_, _, cx| {
                let view = view.clone();
                let me = cx.entity();
                Button::new("install").primary().small().label(tr("安装", "Install")).on_click(move |_, window, cx| {
                    view.update(cx, |this, cx| this.lsp_install(lang, None, None, cx));
                    me.update(cx, |n, cx| n.dismiss(window, cx));
                })
            });
        }
        self.lsp.notes.push(note);
        // Screenshots of the install flow press "Install" by themselves.
        #[cfg(debug_assertions)]
        if missing.is_none() && std::env::var_os("MOJIPAD_DEBUG_INSTALL").is_some() {
            self.lsp_install(lang, None, None, cx);
        }
        cx.notify();
    }

    /// The server a pin asks for (the one it names, else the one Mojipad
    /// installs).
    fn pinned_spec(lang: Lang, want: &Want) -> Option<&'static Spec> {
        match want.server.as_ref()?.0 {
            Some(name) => servers::specs(lang).iter().find(|s| s.name == name),
            None => servers::installable(lang).or(servers::specs(lang).first()),
        }
    }

    /// Tell (once per session) that the project pins a version that isn't
    /// installed, offering to install it.
    fn lsp_offer_pinned(&mut self, lang: Lang, want: &Want, pin: Pinned, current: Option<String>, cx: &mut Context<Self>) {
        let key = servers::lang_key(lang);
        let Some(spec) = Self::pinned_spec(lang, want) else { return };
        let tag = format!("{key}@{}", pin.version);
        if self.settings.no_install_prompt.iter().any(|k| *k == tag || k == key) || !self.lsp.prompted.insert(tag.clone()) {
            return;
        }
        let file = pin_file_name(&pin);
        let what = if lang == Lang::Rust { format!("{} {} {}", tr("Rust 工具链", "the Rust toolchain"), pin.version, tr("的 rust-analyzer", "'s rust-analyzer")) } else { format!("{} {}", spec.name, pin.version) };
        let mut message = format!("{}{what}{}{file}{}", tr("此项目指定 ", "This project wants "), tr("（", " ("), tr("），还没安装。", "), which isn't installed."));
        if let Some(c) = &current {
            message.push_str(&format!("{}{c}{}", tr("现在用的是 ", " Using "), tr("。", " for now.")));
        }
        let can = servers::can_install_version(spec);
        if !can {
            message.push_str(&format!("\n{}{}", tr("手动安装：", "To install: "), spec.hint));
        }
        let view = cx.entity();
        let never = view.clone();
        let never_tag = tag.clone();
        let mut note = Notification::info(message)
            .title(format!("{} {}", servers::lang_name(lang), tr("语言服务器", "language server")))
            .id1::<LspState>(SharedString::from(tag))
            .autohide(false)
            .content(move |_, _, cx| {
                let never = never.clone();
                let tag = never_tag.clone();
                let me = cx.entity();
                div()
                    .w_full()
                    .pt_1()
                    .child(Button::new("never").ghost().xsmall().label(tr("不再提示", "Don't ask again")).on_click(move |_, window, cx| {
                        let tag = tag.clone();
                        never.update(cx, |this, cx| {
                            this.settings.no_install_prompt.push(tag);
                            this.schedule_persist(cx);
                        });
                        me.update(cx, |n, cx| n.dismiss(window, cx));
                    }))
                    .into_any_element()
            });
        if can {
            let version = pin.version.clone();
            note = note.action(move |_, _, cx| {
                let view = view.clone();
                let version = version.clone();
                let me = cx.entity();
                Button::new("install").primary().small().label(format!("{}{version}", tr("安装 ", "Install "))).on_click(move |_, window, cx| {
                    let version = version.clone();
                    view.update(cx, |this, cx| this.lsp_install(lang, Some(spec), Some(version), cx));
                    me.update(cx, |n, cx| n.dismiss(window, cx));
                })
            });
        }
        self.lsp.notes.push(note);
        #[cfg(debug_assertions)]
        if can && std::env::var_os("MOJIPAD_DEBUG_INSTALL").is_some() {
            self.lsp_install(lang, Some(spec), Some(pin.version.clone()), cx);
        }
        cx.notify();
    }

    /// Forget pins and servers found (a pin file changed) and reconnect.
    pub(super) fn lsp_reread_pins(&mut self, cx: &mut Context<Self>) {
        self.lsp.pins.clear();
        let keys: HashSet<&'static str> = self.lsp.found.keys().map(|k| k.0).collect();
        self.lsp.found.clear();
        for key in keys {
            self.lsp_restart(key, cx);
        }
    }

    /// Install `lang`'s server in the background, then use it.
    pub(super) fn lsp_install(&mut self, lang: Lang, spec: Option<&'static Spec>, version: Option<String>, cx: &mut Context<Self>) {
        let key = servers::lang_key(lang);
        let Some(spec) = spec.or_else(|| servers::installable(lang)) else { return };
        if !self.lsp.installing.insert(key) {
            return;
        }
        let dir = self.servers_dir();
        let v = version.clone();
        let task = cx.background_executor().spawn(async move { servers::install(spec, v.as_deref(), &dir, &mut |_| {}) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.lsp.installing.remove(key);
                let note = match result {
                    Ok(Installed::Done) => {
                        // Find it again (it may be the only one) and use it.
                        this.lsp.found.retain(|k, _| k.0 != key);
                        this.settings.language_servers_off.retain(|k| k != key);
                        this.lsp_restart(key, cx);
                        this.lsp.dismiss.push(key.into());
                        if let Some(v) = &version {
                            this.lsp.dismiss.push(format!("{key}@{v}").into());
                        }
                        let name = match &version {
                            Some(v) => format!("{} {v}", spec.name),
                            None => spec.name.to_string(),
                        };
                        Notification::success(format!("{name} {}", tr("已安装，正在启动。", "is installed and starting.")))
                    }
                    Ok(Installed::Started) => Notification::info(tr(
                        "已打开 Apple 的命令行工具安装程序。装好后重新打开文件即可使用 clangd。",
                        "Apple's command line tools installer is open. Reopen the file once it's done to use clangd.",
                    )),
                    Err(e) => Notification::error(format!(
                        "{}{}\n{e}\n{}{}",
                        tr("安装失败：", "Couldn't install "),
                        spec.name,
                        tr("也可以手动安装：", "To install by hand: "),
                        spec.hint
                    ))
                    .autohide(false),
                };
                this.lsp.notes.push(note);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Use the server at `exe` for `key`'s language.
    fn lsp_use(&mut self, key: &'static str, exe: PathBuf, cx: &mut Context<Self>) {
        self.settings.language_servers_off.retain(|k| k != key);
        // Not among those found: look again (that checks the chosen path).
        self.lsp.found.retain(|k, d| k.0 != key || matches!(d, Discovery::Done { found, .. } if servers::choose(found, Some(&exe)).is_some()));
        self.settings.language_server_paths.insert(key.to_string(), exe);
        self.schedule_persist(cx);
        self.lsp_restart(key, cx);
    }

    /// Pick a server executable by hand.
    fn lsp_choose_path(&mut self, lang: Lang, window: &mut Window, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: false, prompt: None });
        let key = servers::lang_key(lang);
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(mut paths))) = rx.await else { return };
            let Some(p) = paths.pop() else { return };
            let check = p.clone();
            let found = cx.background_executor().spawn(async move { servers::at_path(lang, &check) }).await;
            let _ = this.update(cx, |this, cx| {
                let Some(f) = found else { return };
                for (k, d) in this.lsp.found.iter_mut() {
                    if let (true, Discovery::Done { found, .. }) = (k.0 == key, d) {
                        found.retain(|x| x.exe != f.exe);
                        found.insert(0, f.clone());
                    }
                }
                this.lsp_use(key, p, cx);
            });
        })
        .detach();
    }

    fn lsp_toggle_off(&mut self, key: &'static str, cx: &mut Context<Self>) {
        if self.settings.language_servers_off.iter().any(|k| k == key) {
            self.settings.language_servers_off.retain(|k| k != key);
        } else {
            self.settings.language_servers_off.push(key.to_string());
        }
        self.schedule_persist(cx);
        self.lsp_restart(key, cx);
    }

    /// Show queued notifications (called from render).
    pub(super) fn show_lsp_notes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for key in std::mem::take(&mut self.lsp.dismiss) {
            window.remove_notification1::<LspState>(key, cx);
        }
        for note in std::mem::take(&mut self.lsp.notes) {
            window.push_notification(note, cx);
        }
    }

    /// Tell the server about edits, shortly after typing stops.
    pub(super) fn schedule_lsp_sync(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(ix) = self.doc_ix(id) else { return };
        if self.docs[ix].lsp.lock().map_or(true, |d| d.client.is_none()) {
            return;
        }
        self.docs[ix].lsp_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(300)).await;
            let _ = this.update(cx, |this, cx| {
                if let Some(ix) = this.doc_ix(id) {
                    let text = this.docs[ix].editor.read(cx).text().to_string();
                    if let Ok(mut d) = this.docs[ix].lsp.lock() {
                        d.sync(&text);
                    }
                }
            });
        }));
    }

    pub(super) fn lsp_saved(&mut self, id: u64, cx: &mut Context<Self>) {
        if let Some(ix) = self.doc_ix(id)
            && let Some(p) = &self.docs[ix].path
            && let Some(name) = p.file_name().and_then(|n| n.to_str())
            && mojipad_core::pins::FILES.contains(&name)
            && (name != "settings.json" || p.parent().and_then(|d| d.file_name()).is_some_and(|d| d == ".mojipad"))
        {
            self.lsp_reread_pins(cx);
        }
        if let Some(ix) = self.doc_ix(id)
            && let Ok(d) = self.docs[ix].lsp.lock()
            && let (Some(c), Some(p), true) = (&d.client, &d.path, d.opened)
        {
            c.did_save(p);
        }
    }

    pub(super) fn lsp_closed(&mut self, ix: usize) {
        if let Some(doc) = self.docs.get(ix)
            && let Ok(mut d) = doc.lsp.lock()
        {
            d.close();
            d.client = None;
        }
    }

    /// Redraw while a server reports progress (indexing), so the status
    /// bar follows it.
    fn watch_lsp_progress(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(700)).await;
                let Ok(busy) = this.update(cx, |this, cx| {
                    cx.notify();
                    this.lsp.servers.values().any(|s| matches!(s, Slot::Ready(c) if c.progress().is_some()))
                }) else {
                    return;
                };
                if !busy {
                    // Check again in a while: servers start work later too.
                    cx.background_executor().timer(Duration::from_secs(3)).await;
                }
            }
        })
        .detach();
    }

    /// The active document's language, project root and what it wants.
    fn lsp_context(&self) -> Option<(Lang, PathBuf, Want)> {
        let doc = self.docs.get(self.active)?;
        if doc.compare.is_some() || doc.panel.is_some() {
            return None;
        }
        let path = doc.path.as_ref()?;
        let lang = Lang::for_path(path)?;
        let root = lsp::project_root(path, lang, self.sidebar.root.as_deref());
        let want = self.lsp.pins.get(&root).map(|p| Want::new(lang, p)).unwrap_or_default();
        Some((lang, root, want))
    }

    /// The servers found for the active document (empty while searching).
    fn lsp_found(&self) -> Option<(Lang, Want, &Discovery)> {
        let (lang, _, want) = self.lsp_context()?;
        let d = self.lsp.found.get(&(servers::lang_key(lang), want.clone()))?;
        Some((lang, want, d))
    }

    /// The active document's language and the server it uses (if found),
    /// with the pin no installed server meets.
    fn lsp_current(&self) -> Option<(Lang, Option<&Found>, Option<Pinned>)> {
        let (lang, _, _) = self.lsp_context()?;
        let key = servers::lang_key(lang);
        let Some((_, want, Discovery::Done { found, .. })) = self.lsp_found() else { return Some((lang, None, None)) };
        let chosen = self.settings.language_server_paths.get(key);
        let c = servers::pick(found, &want, chosen.map(PathBuf::as_path));
        Some((lang, c.found, c.unmet))
    }

    /// The active document's server, for the status bar.
    pub(super) fn lsp_state(&self) -> Option<(Lang, ServerState)> {
        if !self.settings.language_servers {
            return None;
        }
        let (lang, found, unmet) = self.lsp_current()?;
        let key = servers::lang_key(lang);
        if let Some(spec) = servers::installable(lang).filter(|_| self.lsp.installing.contains(key)) {
            return Some((lang, ServerState::Installing(spec.name)));
        }
        if self.settings.language_servers_off.iter().any(|k| k == key) {
            return Some((lang, ServerState::Off));
        }
        let Some(found) = found else {
            return Some((lang, if matches!(self.lsp_found(), Some((_, _, Discovery::Done { .. }))) { ServerState::None } else { ServerState::Searching }));
        };
        let (_, root, _) = self.lsp_context()?;
        let mut label = found.label();
        if let Some(pin) = unmet {
            label = format!("{label} ({}{})", tr("项目要 ", "project wants "), pin.version);
        }
        Some((
            lang,
            match self.lsp.servers.get(&(key, found.exe.clone(), root)) {
                Some(Slot::Ready(c)) if c.is_alive() => ServerState::Ready(match c.progress() {
                    Some(p) => format!("{}: {p}", found.spec.name),
                    None => label,
                }),
                Some(Slot::Starting(_)) | None => ServerState::Starting(label),
                _ => ServerState::Failed(label),
            },
        ))
    }

    /// What the status bar says about the active document's language
    /// server ("intelephense 1.18.5", "No language server" …).
    pub fn language_server_label(&self) -> Option<String> {
        self.lsp_state().map(|(_, s)| state_label(&s))
    }

    /// Use the server at `exe` for `lang` (as picking it in the status bar
    /// menu does).
    pub fn use_language_server(&mut self, lang: Lang, exe: PathBuf, cx: &mut Context<Self>) {
        self.lsp_use(servers::lang_key(lang), exe, cx);
    }

    /// Read the projects' pinned versions again (as saving a pin file does).
    pub fn reload_project_pins(&mut self, cx: &mut Context<Self>) {
        self.lsp_reread_pins(cx);
    }

    /// Turn `lang`'s language server off or back on.
    pub fn toggle_language_server(&mut self, lang: Lang, cx: &mut Context<Self>) {
        self.lsp_toggle_off(servers::lang_key(lang), cx);
    }

    /// The status bar's server button and its menu.
    pub(super) fn render_lsp_button(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (lang, state) = self.lsp_state()?;
        let key = servers::lang_key(lang);
        let label = state_label(&state);
        let (found, missing, want): (Vec<Found>, Option<&'static str>, Want) = match self.lsp_found() {
            Some((_, want, Discovery::Done { found, missing })) => (found.clone(), *missing, want),
            Some((_, want, _)) => (Vec::new(), None, want),
            None => (Vec::new(), None, Want::default()),
        };
        let current = self.lsp_current().and_then(|(_, f, _)| f.map(|f| f.exe.clone()));
        let pinned = want.server.clone().map(|(_, p)| p);
        let pinned_spec = Self::pinned_spec(lang, &want);
        let met = pinned.as_ref().is_some_and(|p| found.iter().any(|f| servers::meets(f, p)));
        let off = matches!(state, ServerState::Off);
        let installing = matches!(state, ServerState::Installing(_));
        let view = cx.entity();
        let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from);
        Some(
            Button::new("lsp")
                .ghost()
                .xsmall()
                .label(label)
                .tooltip(tr("语言服务器：切换版本、安装或关闭", "Language server: switch, install or turn off"))
                .dropdown_menu_with_anchor(Anchor::BottomRight, move |menu: PopupMenu, window, _| {
                    let mut menu = menu.label(format!("{} {}", servers::lang_name(lang), tr("语言服务器", "language server")));
                    // What the project pins, each opening its file.
                    let mut pin_lines: Vec<(String, PathBuf)> = Vec::new();
                    if let Some(p) = &pinned {
                        let what = if lang == Lang::Rust { format!("{} {}", tr("Rust 工具链", "Rust toolchain"), p.version) } else { format!("{} {}", pinned_spec.map_or("", |s| s.name), p.version) };
                        pin_lines.push((format!("{}{what}  ({})", tr("项目指定：", "Project wants: "), pin_file_name(p)), p.file.clone()));
                    }
                    for (rt, p, bin) in &want.runtimes {
                        let state = if bin.is_some() { "" } else { tr("，未安装", ", not installed") };
                        pin_lines.push((format!("{}{} {}  ({}{state})", tr("项目指定：", "Project wants: "), rt.name(), p.version, pin_file_name(p)), p.file.clone()));
                    }
                    for (text, file) in pin_lines {
                        menu = menu.item(PopupMenuItem::new(text).on_click(window.listener_for(&view, move |this, _, window, cx| {
                            this.open_path(file.clone(), window, cx);
                        })));
                    }
                    for f in &found {
                        let shown = match &home {
                            Some(h) if f.exe.starts_with(h) => format!("~/{}", f.exe.strip_prefix(h).unwrap_or(&f.exe).display()),
                            _ => f.exe.display().to_string(),
                        };
                        let exe = f.exe.clone();
                        // With a pin met, the others can't be picked here.
                        let blocked = met && pinned.as_ref().is_some_and(|p| !servers::meets(f, p));
                        menu = menu.item(
                            PopupMenuItem::new(format!("{}    {shown}", f.label()))
                                .disabled(blocked)
                                .checked(!off && current.as_ref() == Some(&f.exe))
                                .on_click(window.listener_for(&view, move |this, _, _, cx| this.lsp_use(key, exe.clone(), cx))),
                        );
                    }
                    if found.is_empty() {
                        menu = menu.label(tr("没有找到已安装的语言服务器", "None installed"));
                    }
                    menu = menu.separator();
                    if let (Some(p), Some(spec), false, false) = (&pinned, pinned_spec, met, installing)
                        && servers::can_install_version(spec)
                    {
                        let version = p.version.clone();
                        menu = menu.item(
                            PopupMenuItem::new(format!("{}{} {version}", tr("安装项目指定的 ", "Install the Project's "), spec.name))
                                .on_click(window.listener_for(&view, move |this, _, _, cx| this.lsp_install(lang, Some(spec), Some(version.clone()), cx))),
                        );
                    }
                    if let Some(spec) = servers::installable(lang) {
                        let ours = found.iter().any(|f| f.source == Source::Mojipad);
                        if let Some(tool) = missing.filter(|t| !t.is_empty()) {
                            menu = menu.label(format!("{}{}{}{tool}", tr("安装 ", "Installing "), spec.name, tr(" 需要先装 ", " needs ")));
                        } else if !installing {
                            menu = menu.item(
                                PopupMenuItem::new(format!(
                                    "{}{}",
                                    if ours { tr("安装最新版 ", "Install Latest ") } else { tr("安装 ", "Install ") },
                                    spec.name
                                ))
                                .on_click(window.listener_for(&view, move |this, _, _, cx| this.lsp_install(lang, None, None, cx))),
                            );
                        }
                    } else if found.is_empty()
                        && let Some(spec) = servers::specs(lang).first()
                    {
                        menu = menu.label(format!("{}{}", tr("手动安装：", "Install with: "), spec.hint));
                    }
                    menu = menu.item(
                        PopupMenuItem::new(tr("选择其他路径…", "Choose Another Path…"))
                            .on_click(window.listener_for(&view, move |this, _, window, cx| this.lsp_choose_path(lang, window, cx))),
                    );
                    menu.item(
                        PopupMenuItem::new(format!("{}{}", tr("不使用语言服务器（", "Don't Use a Language Server for "), servers::lang_name(lang)) + tr("）", ""))
                            .checked(off)
                            .on_click(window.listener_for(&view, move |this, _, _, cx| this.lsp_toggle_off(key, cx))),
                    )
                })
                .into_any_element(),
        )
    }
}

/// "rust-toolchain.toml", ".mojipad/settings.json".
fn pin_file_name(p: &Pinned) -> String {
    let name = p.file.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    match p.file.parent().and_then(|d| d.file_name()) {
        Some(d) if d == ".mojipad" => format!(".mojipad/{name}"),
        _ => name,
    }
}

fn state_label(state: &ServerState) -> String {
    match state {
        ServerState::Searching => tr("正在查找语言服务器…", "Finding language server…").to_string(),
        ServerState::None => tr("无语言服务器", "No language server").to_string(),
        ServerState::Off => tr("语言服务器已关闭", "Language server off").to_string(),
        ServerState::Installing(n) => format!("{}{n}…", tr("正在安装 ", "Installing ")),
        ServerState::Starting(l) => format!("{l} {}", tr("启动中…", "starting…")),
        ServerState::Ready(l) => l.clone(),
        ServerState::Failed(l) => format!("{l} {}", tr("启动失败", "failed to start")),
    }
}

// -------------------------------------------------------------------------
// Turning server answers into places

/// The lines of files read from disk (or given), for showing results.
#[derive(Default)]
pub(super) struct Lines {
    files: HashMap<PathBuf, Vec<String>>,
}

impl Lines {
    pub(super) fn with(path: &Path, text: &str) -> Self {
        let mut l = Lines::default();
        l.files.insert(path.to_path_buf(), text.split('\n').map(str::to_string).collect());
        l
    }

    fn line(&mut self, path: &Path, n: usize) -> String {
        let lines = self.files.entry(path.to_path_buf()).or_insert_with(|| {
            std::fs::read(path)
                .map(|b| encoding::decode_auto(&b, None).text.split('\n').map(str::to_string).collect())
                .unwrap_or_default()
        });
        lines.get(n).cloned().unwrap_or_default()
    }
}

/// A server range on `path` as a [`Location`] (columns turned into
/// characters, the line's text attached).
pub(super) fn location(lines: &mut Lines, path: PathBuf, range: &Value, kind: &str) -> Option<Location> {
    let line = range.pointer("/start/line")?.as_u64()? as usize;
    let c0 = range.pointer("/start/character")?.as_u64()? as u32;
    let c1 = range.pointer("/end/character").and_then(Value::as_u64).unwrap_or(c0 as u64) as u32;
    let end_line = range.pointer("/end/line").and_then(Value::as_u64).unwrap_or(line as u64) as usize;
    let text = lines.line(&path, line);
    let col = lsp::utf16_to_char_col(&text, c0);
    let end = if end_line == line { lsp::utf16_to_char_col(&text, c1) } else { text.chars().count() };
    let name: String = text.chars().skip(col).take(end.saturating_sub(col)).collect();
    let path = mojipad_core::file::canonical(&path);
    Some(Location {
        path,
        tag: Tag {
            len: name.chars().count(),
            name,
            kind: kind.to_string(),
            is_definition: false,
            name_range: 0..0,
            range: 0..0,
            line,
            end_line: line,
            col,
            text: text.trim().chars().take(200).collect(),
            docs: None,
            container: None,
        },
    })
}

/// Locations in a definition/references answer (Location, Location[] or
/// LocationLink[]).
pub(super) fn locations(v: &Value, lines: &mut Lines) -> Vec<Location> {
    let items: Vec<&Value> = match v {
        Value::Array(a) => a.iter().collect(),
        Value::Null => Vec::new(),
        one => vec![one],
    };
    items
        .into_iter()
        .filter_map(|it| {
            let uri = it.get("targetUri").or_else(|| it.get("uri"))?.as_str()?;
            let range = it.get("targetSelectionRange").or_else(|| it.get("range"))?;
            location(lines, lsp::uri_path(uri)?, range, "")
        })
        .collect()
}

/// The innermost definition around each location, from the built-in index
/// (for "in main" notes).
pub(super) fn add_containers(index: &Arc<std::sync::RwLock<Option<code::Index>>>, locs: &mut [Location]) {
    let Ok(g) = index.try_read() else { return };
    let Some(idx) = g.as_ref() else { return };
    for l in locs {
        if let Some(f) = idx.file(&l.path) {
            l.tag.container = f
                .defs
                .iter()
                .filter(|d| d.line <= l.tag.line && l.tag.line <= d.end_line && !(d.line == l.tag.line && d.col == l.tag.col))
                .min_by_key(|d| d.end_line - d.line)
                .map(|d| d.name.clone());
        }
    }
}

/// Fill in kinds (function, class …) of server locations from the index.
pub(super) fn add_kinds(index: &Arc<std::sync::RwLock<Option<code::Index>>>, locs: &mut [Location]) {
    let Ok(g) = index.try_read() else { return };
    let Some(idx) = g.as_ref() else { return };
    for l in locs {
        if let Some(d) = idx.file(&l.path).and_then(|f| f.defs.iter().find(|d| d.line == l.tag.line && d.col == l.tag.col)) {
            l.tag.kind = d.kind.clone();
            l.tag.docs = d.docs.clone();
        }
    }
}

/// Which server locations are definitions (per the index).
pub(super) fn definition_flags(index: &Arc<std::sync::RwLock<Option<code::Index>>>, locs: &[Location]) -> Vec<bool> {
    let g = index.try_read().ok();
    let idx = g.as_ref().and_then(|g| g.as_ref());
    locs.iter()
        .map(|l| idx.and_then(|i| i.file(&l.path)).is_some_and(|f| f.defs.iter().any(|d| d.line == l.tag.line && d.col == l.tag.col)))
        .collect()
}

/// LSP `SymbolKind` number → our kind words.
pub(super) fn symbol_kind(n: u64) -> &'static str {
    match n {
        2 => "module",
        3 => "namespace",
        5 => "class",
        6 => "method",
        8 => "field",
        9 => "constructor",
        10 => "enum",
        11 => "interface",
        12 => "function",
        13 => "variable",
        14 => "constant",
        22 => "enum member",
        23 => "struct",
        26 => "type parameter",
        _ => "symbol",
    }
}
