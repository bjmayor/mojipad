//! Code navigation: go to definition (F12, ⌘-click), back/forward,
//! references and callers, outline (⌘R), symbols in the folder (⌘T), hover.
//!
//! Answers come from the built-in index (`mojipad_core::code`): the open
//! folder is indexed in the background, the current file from its live text.

use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, RwLock};

use gpui_kit::component::{
    ActiveTheme, WindowExt as _, h_flex,
    input::{DefinitionProvider, HoverProvider, Position, Rope, RopeExt as _},
    notification::Notification,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use mojipad_core::code::{self, Index, Location, Tag};

use super::folder::Panel;
use super::lsp::{self as wlsp, Lines, LspDocRef};
use mojipad_core::lsp::Client;
use serde_json::{Value, json};
use super::sidebar::QuickTarget;
use super::{DocInit, ReadOnly, Workspace};
use crate::i18n::tr;
use crate::url::{path_to_url, url_to_path};

type SharedIndex = Arc<RwLock<Option<Index>>>;

#[derive(Clone)]
struct NavPoint {
    doc: u64,
    path: Option<PathBuf>,
    offset: usize,
}

#[derive(Default)]
pub(super) struct CodeNav {
    pub(super) index: SharedIndex,
    pub(super) indexing: bool,
    back: Vec<NavPoint>,
    fwd: Vec<NavPoint>,
    _task: Option<Task<()>>,
}

/// References or callers, listed in a tab.
pub(super) struct RefsPanel {
    rows: Vec<RefRow>,
    summary: String,
}

#[derive(Clone)]
enum RefRow {
    Header(String),
    Item { path: PathBuf, tag: Box<Tag>, note: String },
}

/// What a lookup at a position found.
struct Lookup {
    name: String,
    /// The name under the caret, as bytes of the text.
    word: Range<usize>,
    defs: Vec<Location>,
    /// The caret is on a definition of the name itself.
    on_definition: bool,
}

fn lookup(index: &SharedIndex, path: Option<&Path>, text: &str, offset: usize) -> Option<Lookup> {
    let (word, name) = code::word_at(text, offset)?;
    let name = name.to_string();
    let fresh = path.and_then(|p| code::file_tags(p, text));
    let mut defs: Vec<Location> = Vec::new();
    let mut on_definition = false;
    if let (Some(p), Some(f)) = (path, &fresh) {
        for t in f.defs.iter().filter(|t| t.name == name) {
            if t.name_range.contains(&word.start) {
                on_definition = true;
            } else {
                defs.push(Location { path: p.to_path_buf(), tag: t.clone() });
            }
        }
    }
    if let Ok(g) = index.try_read()
        && let Some(idx) = g.as_ref()
    {
        // This file's entries come from its live text above.
        defs.extend(idx.definitions(&name, path).into_iter().filter(|l| Some(l.path.as_path()) != path));
    }
    Some(Lookup { name, word, defs, on_definition })
}

/// A language server's answer, with what it was asked about.
struct Answer {
    value: Value,
    path: PathBuf,
    text: String,
    offset: usize,
}

/// documentSymbol results (nested DocumentSymbol or flat SymbolInformation)
/// as Quick Open entries, nested ones indented.
fn flatten_symbols(v: &Value, lines: &[&str], depth: usize, out: &mut Vec<(String, String, QuickTarget)>) {
    for s in v.as_array().into_iter().flatten() {
        let name = s.get("name").and_then(Value::as_str).unwrap_or("").to_string();
        let kind = wlsp::symbol_kind(s.get("kind").and_then(Value::as_u64).unwrap_or(0));
        let range = s.get("selectionRange").or_else(|| s.pointer("/location/range"));
        if let Some(r) = range {
            let line = r.pointer("/start/line").and_then(Value::as_u64).unwrap_or(0) as usize;
            let c0 = r.pointer("/start/character").and_then(Value::as_u64).unwrap_or(0) as u32;
            let text = lines.get(line).copied().unwrap_or("");
            let col = mojipad_core::lsp::utf16_to_char_col(text, c0);
            let detail = format!("{}{kind} · {} {}", "  ".repeat(depth), tr("第", "line"), line + 1);
            out.push((name.clone(), detail, QuickTarget::Here { line, col, len: name.chars().count() }));
        }
        if let Some(children) = s.get("children") {
            flatten_symbols(children, lines, depth + 1, out);
        }
    }
}

fn rel(root: Option<&Path>, p: &Path) -> String {
    root.and_then(|r| p.strip_prefix(r).ok()).unwrap_or(p).to_string_lossy().replace('\\', "/")
}

fn lsp_pos(line: usize, col: usize) -> lsp_types::Position {
    lsp_types::Position { line: line as u32, character: col as u32 }
}

/// ⌘-click / ⌘-hover in the editor.
struct DefNav {
    index: SharedIndex,
    path: PathBuf,
    lsp: LspDocRef,
}

fn links(defs: &[Location], origin: lsp_types::Range) -> Vec<lsp_types::LocationLink> {
    defs.iter()
        .filter_map(|d| {
            let uri: lsp_types::Uri = path_to_url(&d.path).parse().ok()?;
            let r = lsp_types::Range { start: lsp_pos(d.tag.line, d.tag.col), end: lsp_pos(d.tag.line, d.tag.col + d.tag.len) };
            Some(lsp_types::LocationLink { origin_selection_range: Some(origin), target_uri: uri, target_range: r, target_selection_range: r })
        })
        .collect()
}

impl DefinitionProvider for DefNav {
    fn definitions(&self, text: &Rope, offset: usize, _: &mut Window, cx: &mut App) -> Task<anyhow::Result<Vec<lsp_types::LocationLink>>> {
        let s = text.to_string();
        let Some(l) = lookup(&self.index, Some(&self.path), &s, offset) else { return Task::ready(Ok(Vec::new())) };
        let a = text.offset_to_position(l.word.start);
        let b = text.offset_to_position(l.word.end);
        let origin = lsp_types::Range { start: lsp_pos(a.line as usize, a.character as usize), end: lsp_pos(b.line as usize, b.character as usize) };
        let fallback = links(&l.defs, origin);
        // Ask the language server when there is one; the index otherwise.
        let Some((client, path)) = wlsp::client_for(&self.lsp, &s) else { return Task::ready(Ok(fallback)) };
        let params = Client::position_params(&path, &s, offset);
        cx.background_executor().spawn(async move {
            let found = client
                .request("textDocument/definition", params)
                .ok()
                .map(|v| wlsp::locations(&v, &mut Lines::with(&path, &s)))
                .unwrap_or_default();
            // Pointing at the definition itself isn't a jump.
            let found: Vec<Location> = found.into_iter().filter(|d| !(d.path == path && d.tag.line == a.line as usize && d.tag.col <= a.character as usize && a.character as usize <= d.tag.col + d.tag.len)).collect();
            Ok(if found.is_empty() { fallback } else { links(&found, origin) })
        })
    }
}

/// Hovering a name shows its definition line and doc comment.
struct HoverNav {
    index: SharedIndex,
    path: PathBuf,
    lsp: LspDocRef,
}

impl HoverProvider for HoverNav {
    fn hover(&self, text: &Rope, offset: usize, _: &mut Window, cx: &mut App) -> Task<anyhow::Result<Option<lsp_types::Hover>>> {
        let s = text.to_string();
        if let Some((client, path)) = wlsp::client_for(&self.lsp, &s) {
            let params = Client::position_params(&path, &s, offset);
            let fallback = self.index_hover(&s, offset);
            return cx.background_executor().spawn(async move {
                let hover = client
                    .request("textDocument/hover", params)
                    .ok()
                    .filter(|v| !v.is_null())
                    .and_then(|v| serde_json::from_value::<lsp_types::Hover>(v).ok());
                let mut hover=hover;
                if let (Some(h),Some(f))=(&mut hover,&fallback)
                    && let (lsp_types::HoverContents::Markup(a),lsp_types::HoverContents::Markup(b))=(&mut h.contents,&f.contents) {
                    a.value.push_str("\n\n");
                    a.value.push_str(&b.value);
                }
                Ok(hover.or(fallback))
            });
        }
        Task::ready(Ok(self.index_hover(&s, offset)))
    }
}

impl HoverNav {
    fn index_hover(&self, s: &str, offset: usize) -> Option<lsp_types::Hover> {
        lookup(&self.index, Some(&self.path), s, offset).and_then(|l| {
            let d = l.defs.into_iter().next()?;
            let body = if d.path == self.path {
                Some(s.to_owned())
            } else {
                std::fs::metadata(&d.path).ok().filter(|m| m.len() < 1_000_000).and_then(|_| std::fs::read_to_string(&d.path).ok())
            };
            let snippet = body
                .as_deref()
                .map(|b| {
                    b.lines()
                        .skip(d.tag.line)
                        .take((d.tag.end_line + 1 - d.tag.line).min(8))
                        .map(|l| l.chars().take(160).collect::<String>())
                        .collect::<Vec<_>>()
                        .join("\n")
                })
                .unwrap_or(d.tag.text);
            let mut md = format!("~~~\n{snippet}\n~~~");
            if let Some(doc) = &d.tag.docs {
                md.push_str(&format!("\n\n{doc}"));
            }
            let root = self.index.try_read().ok().and_then(|g| g.as_ref().map(|i| i.root.clone()));
            md.push_str(&format!("\n\n*{}:{}*", rel(root.as_deref(), &d.path), d.tag.line + 1));
            Some(lsp_types::Hover {
                contents: lsp_types::HoverContents::Markup(lsp_types::MarkupContent { kind: lsp_types::MarkupKind::Markdown, value: md }),
                range: None,
            })
        })
    }
}

impl Workspace {
    /// Hook the editor of a code file up to navigation.
    pub(super) fn install_code_nav(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(doc) = self.docs.get(ix) else { return };
        let Some(path) = doc.path.clone().filter(|p| code::supported(p)) else { return };
        let index = self.code.index.clone();
        let ws = cx.weak_entity();
        let doc_lsp = doc.lsp.clone();
        doc.editor.update(cx, |e, _| {
            let lsp = e.lsp_mut();
            lsp.definition_provider = Some(Rc::new(DefNav { index: index.clone(), path: path.clone(), lsp: doc_lsp.clone() }));
            lsp.hover_provider = Some(Rc::new(HoverNav { index, path, lsp: doc_lsp }));
            lsp.show_document = Some(Rc::new(move |params: &lsp_types::ShowDocumentParams, window: &mut Window, cx: &mut App| {
                let Some(path) = url_to_path(params.uri.as_str()) else { return false };
                let (line, col, len) = params.selection.map_or((0, 0, 0), |r| {
                    (r.start.line as usize, r.start.character as usize, r.end.character.saturating_sub(r.start.character) as usize)
                });
                let ws = ws.clone();
                // The editor is busy handling the click: navigate afterwards.
                window.defer(cx, move |window, cx| {
                    let _ = ws.update(cx, |w, cx| w.show_location(&path, line, col, len, window, cx));
                });
                true
            }));
        });
    }

    /// Index the open folder in the background (or pick up changes).
    pub(super) fn start_index(&mut self, cx: &mut Context<Self>) {
        let Some(root) = self.sidebar.root.clone() else {
            if let Ok(mut g) = self.code.index.write() {
                *g = None;
            }
            return;
        };
        if self.code.indexing {
            return;
        }
        self.code.indexing = true;
        let index = self.code.index.clone();
        let task = cx.background_executor().spawn(async move {
            let cancel = AtomicBool::new(false);
            let same_root = index.read().ok().is_some_and(|g| g.as_ref().is_some_and(|i| i.root == root));
            if same_root {
                if let Ok(mut g) = index.write()
                    && let Some(i) = g.as_mut()
                {
                    i.refresh(&cancel);
                }
            } else {
                // Build without holding the lock, then swap in.
                let fresh = Index::build(&root, &cancel);
                if let Ok(mut g) = index.write() {
                    *g = Some(fresh);
                }
            }
        });
        self.code._task = Some(cx.spawn(async move |this, cx| {
            task.await;
            let _ = this.update(cx, |this, cx| {
                this.code.indexing = false;
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// Re-index a file just saved.
    pub(super) fn index_saved(&mut self, path: &Path, text: &str) {
        if let Ok(mut g) = self.code.index.write()
            && let Some(idx) = g.as_mut()
            && path.starts_with(&idx.root)
        {
            idx.update(path, text);
        }
    }

    pub(super) fn index_status(&self) -> Option<String> {
        if self.code.indexing {
            return Some(tr("正在建立代码索引…", "Indexing code…").to_string());
        }
        None
    }

    /// Screenshots: index now, put the caret on `name` and run `what`
    /// ("refs" / "callers" / "def").
    #[cfg(debug_assertions)]
    pub(super) fn debug_code(&mut self, what: &str, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(root) = self.sidebar.root.clone()
            && let Ok(mut g) = self.code.index.write()
        {
            *g = Some(Index::build(&root, &AtomicBool::new(false)));
        }
        let Some(doc) = self.docs.get(self.active) else { return };
        let at = doc.editor.read(cx).text().to_string().find(name);
        if let Some(at) = at {
            // On the last word of `name` ("fn open_path" → open_path).
            self.set_cursor_offset(at + name.rfind(' ').map_or(0, |i| i + 1), cx);
        }
        match what {
            "refs" => self.find_references(window, cx),
            "callers" => self.show_callers(window, cx),
            _ => self.go_to_definition(window, cx),
        }
    }

    // ---------------------------------------------------------------------
    // History

    fn here(&self, cx: &App) -> Option<NavPoint> {
        let d = self.docs.get(self.active)?;
        Some(NavPoint { doc: d.id, path: d.path.clone(), offset: d.editor.read(cx).selected_range().start })
    }

    fn push_history(&mut self, cx: &App) {
        if let Some(p) = self.here(cx) {
            self.code.back.push(p);
            if self.code.back.len() > 200 {
                self.code.back.remove(0);
            }
            self.code.fwd.clear();
        }
    }

    fn restore_point(&mut self, p: NavPoint, window: &mut Window, cx: &mut Context<Self>) {
        let ix = self.doc_ix(p.doc).or_else(|| {
            let path = p.path.clone()?;
            self.open_path(path.clone(), window, cx);
            self.docs.iter().position(|d| d.path.as_ref() == Some(&path))
        });
        let Some(ix) = ix else { return };
        self.activate(ix, window, cx);
        let editor = self.docs[ix].editor.clone();
        editor.update(cx, |e, cx| {
            let o = p.offset.min(e.text().len());
            e.set_selected_range(o..o, cx);
            e.focus(window, cx);
        });
    }

    pub(super) fn recent_jumps(&self) -> Vec<String> {
        self.code
            .back
            .iter()
            .rev()
            .take(12)
            .map(|point| {
                let name = point.path.as_deref().and_then(Path::file_name).unwrap_or_default().to_string_lossy();
                format!("{name} · @{}", point.offset)
            })
            .collect()
    }

    pub fn go_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(p) = self.code.back.pop() else { return };
        if let Some(h) = self.here(cx) {
            self.code.fwd.push(h);
        }
        self.restore_point(p, window, cx);
    }

    pub fn go_forward(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(p) = self.code.fwd.pop() else { return };
        if let Some(h) = self.here(cx) {
            self.code.back.push(h);
        }
        self.restore_point(p, window, cx);
    }

    // ---------------------------------------------------------------------
    // Jumping

    /// Open `path` with the name at line/col (characters) selected.
    pub(super) fn show_location(&mut self, path: &Path, line: usize, col: usize, len: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.push_history(cx);
        let same = self.docs.get(self.active).and_then(|d| d.path.as_deref()).is_some_and(|p| p == path);
        if !same {
            self.open_path(path.to_path_buf(), window, cx);
        }
        let Some(doc) = self.docs.get(self.active).filter(|d| d.path.as_deref() == Some(path)) else { return };
        select_chars(&doc.editor.clone(), line, col, len, window, cx);
    }

    /// Same, in the active document.
    pub(super) fn show_here(&mut self, line: usize, col: usize, len: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.push_history(cx);
        if let Some(doc) = self.docs.get(self.active) {
            select_chars(&doc.editor.clone(), line, col, len, window, cx);
        }
    }

    fn lookup_at_cursor(&self, cx: &App) -> Option<Lookup> {
        let doc = self.docs.get(self.active)?;
        let ed = doc.editor.read(cx);
        let text = ed.text().to_string();
        lookup(&self.code.index, doc.path.as_deref(), &text, ed.selected_range().start)
    }

    /// Ask the active document's language server in the background; `done`
    /// gets the answer, or `None` (no server, error, empty) to fall back.
    fn ask_server(
        &mut self,
        work: impl FnOnce(&Client, &Path, &str, usize) -> Option<Value> + Send + 'static,
        done: impl FnOnce(&mut Self, Option<Answer>, &mut Window, &mut Context<Self>) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(doc) = self.docs.get(self.active) else { return };
        let ed = doc.editor.read(cx);
        let text = ed.text().to_string();
        let offset = ed.selected_range().start;
        let Some((client, path)) = wlsp::client_for(&doc.lsp, &text) else { return done(self, None, window, cx) };
        let bg = cx.background_executor().spawn(async move {
            let v = work(&client, &path, &text, offset).filter(|v| !v.is_null() && v.as_array().is_none_or(|a| !a.is_empty()));
            v.map(|value| Answer { value, path, text, offset })
        });
        cx.spawn_in(window, async move |this, cx| {
            let a = bg.await;
            let _ = this.update_in(cx, |this, window, cx| done(this, a, window, cx));
        })
        .detach();
    }

    /// F12: jump to the definition; several candidates → pick one.
    pub fn go_to_definition(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.ask_server(
            |c, path, text, offset| c.request("textDocument/definition", Client::position_params(path, text, offset)).ok(),
            |this, a, window, cx| {
                let Some(mut l) = this.lookup_at_cursor(cx) else { return };
                if let Some(a) = a {
                    let (line, col) = mojipad_core::lsp::utf16_position(&a.text, a.offset);
                    let mut lines = Lines::with(&a.path, &a.text);
                    let found = wlsp::locations(&a.value, &mut lines);
                    let here = |d: &Location| d.path == a.path && d.tag.line == line as usize && (d.tag.col..=d.tag.col + d.tag.len).contains(&(col as usize));
                    if !found.is_empty() {
                        l.on_definition = found.iter().all(here);
                        l.defs = found.into_iter().filter(|d| !here(d)).collect();
                        let idx = this.code.index.clone();
                        wlsp::add_kinds(&idx, &mut l.defs);
                    }
                }
                this.show_definitions(l, window, cx);
            },
            window,
            cx,
        );
    }

    fn show_definitions(&mut self, l: Lookup, window: &mut Window, cx: &mut Context<Self>) {
        match l.defs.len() {
            0 if l.on_definition => self.find_references(window, cx),
            0 => {
                let msg = format!("{}「{}」{}", tr("找不到", "No definition found for \""), l.name, tr("的定义。", "\"."));
                window.push_notification(Notification::info(msg), cx);
            }
            1 => {
                let d = &l.defs[0];
                self.show_location(&d.path.clone(), d.tag.line, d.tag.col, d.tag.len, window, cx);
            }
            n => {
                let root = self.sidebar.root.clone();
                let items = l
                    .defs
                    .iter()
                    .map(|d| {
                        let detail = format!("{} · {}:{} · {}", d.tag.kind, rel(root.as_deref(), &d.path), d.tag.line + 1, d.tag.text);
                        let t = QuickTarget::Loc { path: d.path.clone(), line: d.tag.line, col: d.tag.col, len: d.tag.len };
                        (d.tag.name.clone(), detail, t)
                    })
                    .collect();
                let title = format!("{}「{}」{} {n} {}", tr("", ""), l.name, tr("有", "has"), tr("处定义", "definitions"));
                self.open_quick_list(&title, items, window, cx);
            }
        }
    }

    /// ⌘R: the symbols of the current file (from the server if there is one).
    pub fn outline(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.ask_server(
            |c, path, _, _| c.request("textDocument/documentSymbol", json!({ "textDocument": { "uri": mojipad_core::lsp::file_uri(path) } })).ok(),
            |this, a, window, cx| match a {
                Some(a) => {
                    let lines: Vec<&str> = a.text.split('\n').collect();
                    let mut items = Vec::new();
                    flatten_symbols(&a.value, &lines, 0, &mut items);
                    this.open_quick_list(tr("转到当前文件里的符号", "Go to symbol in file"), items, window, cx);
                }
                None => this.outline_index(window, cx),
            },
            window,
            cx,
        );
    }

    fn outline_index(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(doc) = self.docs.get(self.active) else { return };
        let text = doc.editor.read(cx).text().to_string();
        let Some(tags) = doc.path.as_deref().and_then(|p| code::file_tags(p, &text)) else {
            let msg = tr("这种文件还不支持列出符号。", "Symbols aren't available for this kind of file.");
            window.push_notification(Notification::info(msg), cx);
            return;
        };
        let items = tags
            .defs
            .iter()
            .map(|t| {
                let detail = format!("{} · {} {}", t.kind, tr("第", "line"), t.line + 1);
                (t.name.clone(), detail, QuickTarget::Here { line: t.line, col: t.col, len: t.len })
            })
            .collect();
        self.open_quick_list(tr("转到当前文件里的符号", "Go to symbol in file"), items, window, cx);
    }

    /// ⌘T: symbols anywhere in the folder.
    pub fn project_symbols(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let root = self.sidebar.root.clone();
        let syms = match self.code.index.try_read() {
            Ok(g) => g.as_ref().map(|i| i.symbols()).unwrap_or_default(),
            Err(_) => Vec::new(),
        };
        if syms.is_empty() {
            if root.is_none() {
                return self.outline(window, cx);
            }
            let msg = if self.code.indexing { tr("正在建立代码索引，请稍候。", "Still indexing, try again in a moment.") } else { tr("文件夹里没有找到符号。", "No symbols found in the folder.") };
            window.push_notification(Notification::info(msg), cx);
            return;
        }
        let items = syms
            .into_iter()
            .map(|l| {
                let detail = format!("{} · {}:{}", l.tag.kind, rel(root.as_deref(), &l.path), l.tag.line + 1);
                let t = QuickTarget::Loc { path: l.path.clone(), line: l.tag.line, col: l.tag.col, len: l.tag.len };
                (l.tag.name, detail, t)
            })
            .collect();
        self.open_quick_list(tr("转到文件夹里的符号", "Go to symbol in folder"), items, window, cx);
    }

    /// References of `name`, this file's from its live text.
    fn refs_of(&self, name: &str, cx: &App) -> Vec<Location> {
        let doc = self.docs.get(self.active);
        let path = doc.and_then(|d| d.path.clone());
        let mut out: Vec<Location> = match self.code.index.try_read() {
            Ok(g) => g.as_ref().map(|i| i.references(name)).unwrap_or_default(),
            Err(_) => Vec::new(),
        };
        if let (Some(d), Some(p)) = (doc, &path) {
            let text = d.editor.read(cx).text().to_string();
            if let Some(f) = code::file_tags(p, &text) {
                out.retain(|l| &l.path != p);
                out.extend(f.refs.into_iter().filter(|t| t.name == name).map(|t| Location { path: p.clone(), tag: t }));
            }
        }
        out.sort_by(|a, b| a.path.cmp(&b.path).then(a.tag.name_range.start.cmp(&b.tag.name_range.start)));
        out
    }

    /// ⇧F12: where the name under the caret is used (and defined).
    pub fn find_references(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.ask_server(
            |c, path, text, offset| {
                let mut p = Client::position_params(path, text, offset);
                p["context"] = json!({ "includeDeclaration": true });
                c.request("textDocument/references", p).ok()
            },
            |this, a, window, cx| match a {
                Some(a) => {
                    let name = code::word_at(&a.text, a.offset).map(|w| w.1.to_string()).unwrap_or_default();
                    let mut locs = wlsp::locations(&a.value, &mut Lines::with(&a.path, &a.text));
                    let idx = this.code.index.clone();
                    wlsp::add_containers(&idx, &mut locs);
                    let defs = wlsp::definition_flags(&idx, &locs);
                    let notes = locs
                        .iter()
                        .zip(defs)
                        .map(|(l, def)| {
                            if def {
                                tr("定义", "definition").to_string()
                            } else {
                                l.tag.container.clone().map(|c| format!("{} {c}", tr("在", "in"))).unwrap_or_default()
                            }
                        })
                        .collect();
                    this.show_reference_rows(&name, locs, notes, window, cx);
                }
                None => this.find_references_index(window, cx),
            },
            window,
            cx,
        );
    }

    fn show_reference_rows(&mut self, name: &str, locs: Vec<Location>, notes: Vec<String>, window: &mut Window, cx: &mut Context<Self>) {
        let root = self.sidebar.root.clone();
        let mut all: Vec<(Location, String)> = locs.into_iter().zip(notes).collect();
        all.sort_by(|a, b| a.0.path.cmp(&b.0.path).then(a.0.tag.line.cmp(&b.0.tag.line)));
        let n = all.len();
        let mut rows = Vec::new();
        let mut last: Option<PathBuf> = None;
        for (loc, note) in all {
            if last.as_ref() != Some(&loc.path) {
                rows.push(RefRow::Header(rel(root.as_deref(), &loc.path)));
                last = Some(loc.path.clone());
            }
            rows.push(RefRow::Item { path: loc.path, tag: Box::new(loc.tag), note });
        }
        let summary = format!("「{name}」{} {n} {}", tr("共", ":"), tr("处", "places"));
        self.open_refs_tab(format!("{}{name}", tr("引用：", "References: ")), RefsPanel { rows, summary }, window, cx);
    }

    fn find_references_index(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(l) = self.lookup_at_cursor(cx) else { return };
        let root = self.sidebar.root.clone();
        let mut rows = Vec::new();
        let mut last: Option<PathBuf> = None;
        let mut defs = l.defs.clone();
        if l.on_definition
            && let Some(doc) = self.docs.get(self.active)
            && let Some(p) = doc.path.clone()
        {
            let text = doc.editor.read(cx).text().to_string();
            if let Some(f) = code::file_tags(&p, &text) {
                defs.extend(f.defs.into_iter().filter(|t| t.name == l.name && t.name_range.contains(&l.word.start)).map(|t| Location { path: p.clone(), tag: t }));
            }
        }
        let refs = self.refs_of(&l.name, cx);
        let mut all: Vec<(Location, String)> = defs.into_iter().map(|d| (d, tr("定义", "definition").to_string())).collect();
        all.extend(refs.into_iter().map(|r| {
            let note = r.tag.container.clone().map(|c| format!("{} {c}", tr("在", "in"))).unwrap_or_default();
            (r, note)
        }));
        all.sort_by(|a, b| a.0.path.cmp(&b.0.path).then(a.0.tag.line.cmp(&b.0.tag.line)));
        let n = all.len();
        for (loc, note) in all {
            if last.as_ref() != Some(&loc.path) {
                rows.push(RefRow::Header(rel(root.as_deref(), &loc.path)));
                last = Some(loc.path.clone());
            }
            rows.push(RefRow::Item { path: loc.path, tag: Box::new(loc.tag), note });
        }
        let summary = format!("「{}」{} {n} {}", l.name, tr("共", ":"), tr("处", "places"));
        self.open_refs_tab(format!("{}{}", tr("引用：", "References: "), l.name), RefsPanel { rows, summary }, window, cx);
    }

    /// ⌥⇧H: the functions that call the function under (or around) the
    /// caret: the server's call hierarchy, or the index.
    pub fn show_callers(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Ask about the function's name: under the caret, or the one around it.
        let target = self.docs.get(self.active).and_then(|doc| {
            let ed = doc.editor.read(cx);
            let text = ed.text().to_string();
            let offset = ed.selected_range().start;
            let tags = doc.path.as_deref().and_then(|p| code::file_tags(p, &text))?;
            let on_name = tags.defs.iter().chain(tags.refs.iter()).any(|t| t.name_range.contains(&offset));
            if on_name {
                return Some(offset);
            }
            let is_fn = |k: &str| matches!(k, "function" | "method" | "macro");
            tags.defs.iter().filter(|d| is_fn(&d.kind) && d.range.contains(&offset)).min_by_key(|d| d.range.len()).map(|d| d.name_range.start)
        });
        self.ask_server(
            move |c, path, text, offset| {
                let at = target.unwrap_or(offset);
                let items = c.request("textDocument/prepareCallHierarchy", Client::position_params(path, text, at)).ok()?;
                let item = items.as_array()?.first()?.clone();
                let calls = c.request("callHierarchy/incomingCalls", json!({ "item": item })).ok()?;
                Some(json!({ "name": item.get("name").cloned().unwrap_or(Value::Null), "calls": calls }))
            },
            |this, a, window, cx| match a {
                Some(a) => this.show_server_callers(a, window, cx),
                None => this.show_callers_index(window, cx),
            },
            window,
            cx,
        );
    }

    fn show_server_callers(&mut self, a: Answer, window: &mut Window, cx: &mut Context<Self>) {
        let root = self.sidebar.root.clone();
        let name = a.value.get("name").and_then(Value::as_str).unwrap_or("").to_string();
        let mut lines = Lines::with(&a.path, &a.text);
        let mut rows = Vec::new();
        let calls = a.value.get("calls").and_then(Value::as_array).cloned().unwrap_or_default();
        for call in &calls {
            let Some(from) = call.get("from") else { continue };
            let Some(path) = from.get("uri").and_then(Value::as_str).and_then(mojipad_core::lsp::uri_path) else { continue };
            let caller = from.get("name").and_then(Value::as_str).unwrap_or("?");
            rows.push(RefRow::Header(format!("{caller} — {}", rel(root.as_deref(), &mojipad_core::file::canonical(&path)))));
            for r in call.get("fromRanges").and_then(Value::as_array).into_iter().flatten() {
                if let Some(l) = wlsp::location(&mut lines, path.clone(), r, "call") {
                    rows.push(RefRow::Item { path: l.path, tag: Box::new(l.tag), note: String::new() });
                }
            }
        }
        let n = calls.len();
        let summary = format!("{} {n} {}「{name}」", tr("有", ""), tr("个函数调用了", if n == 1 { "function calls" } else { "functions call" }));
        self.open_refs_tab(format!("{}{name}", tr("调用者：", "Callers: ")), RefsPanel { rows, summary }, window, cx);
    }

    fn show_callers_index(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(doc) = self.docs.get(self.active) else { return };
        let ed = doc.editor.read(cx);
        let text = ed.text().to_string();
        let offset = ed.selected_range().start;
        let path = doc.path.clone();
        let tags = path.as_deref().and_then(|p| code::file_tags(p, &text));
        // The name under the caret if it's a function, else the function the caret is in.
        let l = lookup(&self.code.index, path.as_deref(), &text, offset);
        let is_fn = |k: &str| matches!(k, "function" | "method" | "macro");
        let name = match &l {
            Some(l) if l.on_definition || l.defs.iter().any(|d| is_fn(&d.tag.kind)) => Some(l.name.clone()),
            _ => tags.as_ref().and_then(|t| {
                t.defs.iter().filter(|d| is_fn(&d.kind) && d.range.contains(&offset)).min_by_key(|d| d.range.len()).map(|d| d.name.clone())
            }),
        };
        let Some(name) = name else {
            let msg = tr("把光标放在一个函数名上或函数里面。", "Put the caret on a function name or inside a function.");
            window.push_notification(Notification::info(msg), cx);
            return;
        };
        let root = self.sidebar.root.clone();
        let calls: Vec<Location> = self.refs_of(&name, cx).into_iter().filter(|r| r.tag.kind == "call").collect();
        // Group by calling function.
        let mut groups: Vec<(String, Vec<Location>)> = Vec::new();
        for c in calls {
            let key = format!(
                "{} — {}",
                c.tag.container.clone().unwrap_or_else(|| tr("（顶层）", "(top level)").to_string()),
                rel(root.as_deref(), &c.path)
            );
            match groups.iter_mut().find(|g| g.0 == key) {
                Some(g) => g.1.push(c),
                None => groups.push((key, vec![c])),
            }
        }
        let n = groups.len();
        let mut rows = Vec::new();
        for (key, calls) in groups {
            rows.push(RefRow::Header(key));
            for c in calls {
                rows.push(RefRow::Item { path: c.path, tag: Box::new(c.tag), note: String::new() });
            }
        }
        let summary = format!("{} {n} {}「{name}」", tr("有", ""), tr("个函数调用了", if n == 1 { "function calls" } else { "functions call" }));
        self.open_refs_tab(format!("{}{name}", tr("调用者：", "Callers: ")), RefsPanel { rows, summary }, window, cx);
    }

    fn open_refs_tab(&mut self, title: String, panel: RefsPanel, window: &mut Window, cx: &mut Context<Self>) {
        // One results tab, reused.
        if let Some(ix) = self.docs.iter().position(|d| matches!(d.panel, Some(Panel::Refs(_)))) {
            self.docs[ix].panel = Some(Panel::Refs(panel));
            self.docs[ix].custom_title = Some(title);
            self.activate(ix, window, cx);
            return;
        }
        let mut di = DocInit::empty();
        di.readonly = Some(ReadOnly::Tool);
        let ix = self.add_doc(di, window, cx);
        self.docs[ix].custom_title = Some(title);
        self.docs[ix].panel = Some(Panel::Refs(panel));
        self.active = ix;
        self.after_tab_change(window, cx);
    }

    /// The active results tab's entries: (file, 1-based line, note).
    pub fn reference_results(&self) -> Vec<(PathBuf, usize, String)> {
        let Some(Panel::Refs(p)) = self.docs.get(self.active).and_then(|d| d.panel.as_ref()) else { return Vec::new() };
        p.rows
            .iter()
            .filter_map(|r| match r {
                RefRow::Item { path, tag, note } => Some((path.clone(), tag.line + 1, note.clone())),
                RefRow::Header(_) => None,
            })
            .collect()
    }

    pub(super) fn render_refs(&self, id: u64, p: &RefsPanel, cx: &mut Context<Self>) -> AnyElement {
        let header = div()
            .px_3()
            .py_2()
            .text_sm()
            .text_color(cx.theme().muted_foreground)
            .border_b_1()
            .border_color(cx.theme().border)
            .child(p.summary.clone());
        let list = uniform_list(
            "refs",
            p.rows.len(),
            cx.processor(move |this: &mut Workspace, range: Range<usize>, _window, cx| {
                let Some(ix) = this.doc_ix(id) else { return Vec::new() };
                let Some(Panel::Refs(p)) = this.docs[ix].panel.as_ref() else { return Vec::new() };
                let (muted, hover, hl) = (cx.theme().muted_foreground, cx.theme().list_hover, cx.theme().warning.opacity(0.35));
                range
                    .filter_map(|i| p.rows.get(i).cloned().map(|r| (i, r)))
                    .map(|(i, row)| match row {
                        RefRow::Header(h) => div()
                            .id(("refs-row", i))
                            .h(px(24.))
                            .px_3()
                            .flex()
                            .items_center()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(h)
                            .into_any_element(),
                        RefRow::Item { path, tag, note } => {
                            // Highlight the name within its line.
                            let mut runs = Vec::new();
                            if let Some(at) = tag.text.find(&tag.name) {
                                runs.push((at..at + tag.name.len(), HighlightStyle { background_color: Some(hl), ..Default::default() }));
                            }
                            h_flex()
                                .id(("refs-row", i))
                                .w_full()
                                .h(px(24.))
                                .pl(px(28.))
                                .pr_3()
                                .gap_3()
                                .text_sm()
                                .hover(|s| s.bg(hover))
                                .child(div().w(px(48.)).text_xs().text_color(muted).child(format!("{}", tag.line + 1)))
                                .child(
                                    div()
                                        .flex_1()
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .font_family(cx.theme().mono_font_family.clone())
                                        .child(StyledText::new(tag.text.clone()).with_highlights(runs)),
                                )
                                .when(!note.is_empty(), |d| d.child(div().text_xs().text_color(muted).child(note)))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.show_location(&path, tag.line, tag.col, tag.len, window, cx)
                                }))
                                .into_any_element()
                        }
                    })
                    .collect()
            }),
        )
        .flex_1();
        v_flex().size_full().child(header).child(list).into_any_element()
    }
}

/// Select `len` characters at line/col and scroll there.
fn select_chars(editor: &Entity<gpui_kit::component::input::EditorState>, line: usize, col: usize, len: usize, window: &mut Window, cx: &mut App) {
    editor.update(cx, |e, cx| {
        let text = e.text();
        let start = text.position_to_offset(&Position::new(line as u32, col as u32));
        let end = text.position_to_offset(&Position::new(line as u32, (col + len) as u32));
        e.set_cursor_position(Position::new(line as u32, col as u32), window, cx);
        e.set_selected_range(start..end, cx);
        e.focus(window, cx);
    });
}

#[cfg(test)]
mod tests {
    use super::{Index, SharedIndex, lookup, path_to_url, url_to_path};
    use std::sync::atomic::AtomicBool;
    use std::sync::{Arc, RwLock};

    #[test]
    fn definition_links_point_at_the_name() {
        let dir = std::env::temp_dir().join(format!("mojipad-defnav-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("中 文")).unwrap();
        let lib = dir.join("中 文/lib.rs");
        std::fs::write(&lib, "// 注释\npub fn 计算() {}\n").unwrap();
        let index: SharedIndex = Arc::new(RwLock::new(Some(Index::build(&dir, &AtomicBool::new(false)))));
        let main = dir.join("main.rs");
        let text = "fn main() { 计算(); }";
        let l = lookup(&index, Some(&main), text, text.find("计算").unwrap() + 3).unwrap();
        assert_eq!(l.name, "计算");
        assert!(!l.on_definition);
        let d = &l.defs[0];
        assert_eq!(d.path, lib);
        assert_eq!((d.tag.line, d.tag.col, d.tag.len), (1, 7, 2));
        assert_eq!(url_to_path(&path_to_url(&d.path)), Some(lib.clone()));
        // On the definition itself: nothing to jump to.
        let src = "pub fn 计算() {}\n";
        let l = lookup(&index, Some(&lib), src, src.find("计算").unwrap()).unwrap();
        assert!(l.on_definition && l.defs.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
