//! Language servers: one per (server, project) started on demand, told
//! about open files, asked first by code navigation (which falls back to the
//! built-in index when there's no server or no answer).

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gpui_kit::*;
use mojipad_core::code::{self, Lang, Location, Tag};
use mojipad_core::lsp::{self, Client, Server};
use mojipad_core::encoding;
use serde_json::Value;

use super::Workspace;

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

#[derive(Default)]
pub(super) struct LspState {
    servers: HashMap<(String, PathBuf), Slot>,
    found: HashMap<Lang, Option<Server>>,
}

impl Workspace {
    /// Connect a document to its language server (starting it if needed).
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
        let server = self.lsp.found.entry(lang).or_insert_with(|| lsp::server_for(lang)).clone();
        let Some(server) = server else { return };
        let root = lsp::project_root(&path, lang, self.sidebar.root.as_deref());
        let key = (server.name.to_string(), root.clone());
        {
            let mut d = doc.lsp.lock().unwrap();
            d.close();
            *d = LspDoc { path: Some(path), lang: Some(lang), ..Default::default() };
        }
        match self.lsp.servers.get_mut(&key) {
            Some(Slot::Ready(c)) if c.is_alive() => {
                let c = c.clone();
                self.lsp_connect(id, c, cx);
            }
            Some(Slot::Starting(waiting)) => waiting.push(id),
            Some(Slot::Failed) => {}
            _ => {
                self.lsp.servers.insert(key.clone(), Slot::Starting(vec![id]));
                let task = cx.background_executor().spawn(async move { Client::start(server, &root) });
                cx.spawn(async move |this, cx| {
                    let result = task.await;
                    let _ = this.update(cx, |this, cx| {
                        let waiting = match this.lsp.servers.remove(&key) {
                            Some(Slot::Starting(w)) => w,
                            _ => Vec::new(),
                        };
                        match result {
                            Ok(c) => {
                                let c = Arc::new(c);
                                this.lsp.servers.insert(key, Slot::Ready(c.clone()));
                                for id in waiting {
                                    this.lsp_connect(id, c.clone(), cx);
                                }
                                this.watch_lsp_progress(cx);
                            }
                            Err(_) => {
                                this.lsp.servers.insert(key, Slot::Failed);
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

    pub(super) fn lsp_saved(&mut self, id: u64) {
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

    /// "rust-analyzer", "rust-analyzer: Indexing (40%)", "… starting".
    pub(super) fn lsp_status(&self) -> Option<String> {
        let doc = self.docs.get(self.active)?;
        let path = doc.path.as_ref()?;
        let lang = Lang::for_path(path)?;
        let server = self.lsp.found.get(&lang)?.as_ref()?;
        let root = lsp::project_root(path, lang, self.sidebar.root.as_deref());
        match self.lsp.servers.get(&(server.name.to_string(), root))? {
            Slot::Starting(_) => Some(format!("{} {}", server.name, crate::i18n::tr("启动中…", "starting…"))),
            Slot::Ready(c) if c.is_alive() => Some(match c.progress() {
                Some(p) => format!("{}: {p}", server.name),
                None => server.name.to_string(),
            }),
            _ => None,
        }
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
    let path = std::fs::canonicalize(&path).unwrap_or(path);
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
