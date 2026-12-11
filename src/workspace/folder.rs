//! Folder tools, each in a tab of its own: Find in Folder (in any encoding)
//! and Convert Folder to UTF-8 (with a dry run and backups).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use futures::StreamExt as _;
use gpui_kit::component::{
    Disableable as _,
    ActiveTheme, IconName, Selectable as _, Sizable, WindowExt as _,
    button::{Button, ButtonVariants as _},
    checkbox::Checkbox,
    h_flex,
    input::{Input, InputEvent, InputState},
    notification::Notification,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use mojipad_core::encoding::{self, Confidence, TextEncoding};
use mojipad_core::encoding_rs;
use mojipad_core::find::Query;
use mojipad_core::folder::{self, Candidate, FileHits, SearchStats};

use super::{DocInit, ReadOnly, Workspace, tld};
use crate::i18n::tr;

pub(super) enum Panel {
    Search(SearchPanel),
    Convert(ConvertPanel),
    /// References / callers.
    Refs(super::code::RefsPanel),
    Settings(super::appearance::SettingsPanel),
    History(super::scm::HistoryPanel),
    Blame(super::scm::BlamePanel),
    MindMap(super::drawing::MindMap),
    /// A file too big for the editor.
    Big(Box<super::bigview::BigView>),
    Hex(Box<super::hexview::HexView>),
    /// A SQLite database or Parquet file.
    Data(Box<super::dataview::DataView>),
}

#[derive(Clone, Copy)]
enum Row {
    File(usize),
    Hit(usize, usize),
}

pub(super) struct SearchPanel {
    root: Option<PathBuf>,
    pub(super) query: Entity<InputState>,
    replace: Entity<InputState>,
    include: Entity<InputState>,
    regex: bool,
    case_sensitive: bool,
    whole_word: bool,
    results: Vec<FileHits>,
    rows: Vec<Row>,
    stats: Option<SearchStats>,
    error: Option<String>,
    running: bool,
    cancel: Arc<AtomicBool>,
    _task: Option<Task<()>>,
    _subs: Vec<Subscription>,
}

pub(super) struct ConvertPanel {
    root: Option<PathBuf>,
    include: Entity<InputState>,
    items: Vec<(Candidate, bool)>,
    scanned: bool,
    running: bool,
    bom: bool,
    done: Option<Converted>,
    cancel: Arc<AtomicBool>,
    _task: Option<Task<()>>,
}

/// (files converted, failures with reasons, backup folder)
type Converted = (usize, Vec<(PathBuf, String)>, PathBuf);

#[derive(Clone, Copy)]
enum Toggle {
    Regex,
    Case,
    Word,
}

/// "2026-12-08_183005" (UTC), for backup folder names.
fn stamp() -> String {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    // Days → civil date (Howard Hinnant).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}_{:02}{:02}{:02}", rem / 3600, rem / 60 % 60, rem % 60)
}

fn rel(root: Option<&Path>, p: &Path) -> String {
    root.and_then(|r| p.strip_prefix(r).ok()).unwrap_or(p).display().to_string()
}

impl Workspace {
    /// Where folder tools start: the open folder, or the active file's.
    pub(super) fn default_root(&self) -> Option<PathBuf> {
        if let Some(r) = &self.sidebar.root {
            return Some(r.clone());
        }
        self.docs.get(self.active)?.path.as_ref()?.parent().map(Path::to_path_buf)
    }

    pub(super) fn panel_tab(&mut self, title: String, panel: Panel, window: &mut Window, cx: &mut Context<Self>) -> u64 {
        let mut di = DocInit::empty();
        di.readonly = Some(ReadOnly::Tool);
        let ix = self.add_doc(di, window, cx);
        let doc = &mut self.docs[ix];
        doc.custom_title = Some(title);
        doc.panel = Some(panel);
        self.active = ix;
        self.after_tab_change(window, cx);
        doc_id(self, ix)
    }

    /// File → Find in Folder (⇧⌘F).
    pub fn open_find_in_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let seed = self
            .docs
            .get(self.active)
            .filter(|d| d.panel.is_none())
            .map(|d| d.editor.read(cx).selected_text().to_string())
            .filter(|s| !s.is_empty() && !s.contains('\n'));
        // One search tab is enough: reuse it.
        if let Some(ix) = self.docs.iter().position(|d| matches!(d.panel, Some(Panel::Search(_)))) {
            self.activate(ix, window, cx);
        } else {
            let root = self.default_root();
            let query = cx.new(|cx| InputState::new(window, cx).placeholder(tr("要查找的文字", "Text to find")));
            let include = cx.new(|cx| InputState::new(window, cx).placeholder(tr("文件，例如 *.rs, *.txt（留空 = 全部）", "Files, e.g. *.rs, *.txt (empty = all)")));
            let replace = cx.new(|cx| InputState::new(window, cx).placeholder(tr("替换为（正则可用 $1）", "Replace with ($1 with regex)")));
            let id_slot = Arc::new(std::sync::Mutex::new(0u64));
            let subs = [&query, &include]
                .into_iter()
                .map(|input| {
                    let slot = id_slot.clone();
                    cx.subscribe_in(input, window, move |this, _, ev: &InputEvent, window, cx| {
                        if let InputEvent::PressEnter { .. } = ev {
                            let id = *slot.lock().unwrap();
                            this.start_search(id, window, cx);
                        }
                    })
                })
                .collect();
            let panel = SearchPanel {
                root,
                query,
                replace,
                include,
                regex: false,
                case_sensitive: false,
                whole_word: false,
                results: Vec::new(),
                rows: Vec::new(),
                stats: None,
                error: None,
                running: false,
                cancel: Arc::new(AtomicBool::new(false)),
                _task: None,
                _subs: subs,
            };
            let id = self.panel_tab(tr("在文件夹中查找", "Find in Folder").into(), Panel::Search(panel), window, cx);
            *id_slot.lock().unwrap() = id;
        }
        if let Some(Panel::Search(p)) = self.docs.get(self.active).and_then(|d| d.panel.as_ref()) {
            let q = p.query.clone();
            q.update(cx, |q, cx| {
                if let Some(s) = seed {
                    q.set_value(s, window, cx);
                }
                q.focus(window, cx);
                q.select_all(window, cx);
            });
        }
    }

    /// File → Convert Folder to UTF-8.
    pub fn open_convert_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(ix) = self.docs.iter().position(|d| matches!(d.panel, Some(Panel::Convert(_)))) {
            return self.activate(ix, window, cx);
        }
        let include = cx.new(|cx| InputState::new(window, cx).placeholder(tr("文件，例如 *.txt, *.csv（留空 = 全部）", "Files, e.g. *.txt, *.csv (empty = all)")));
        let panel = ConvertPanel {
            root: self.default_root(),
            include,
            items: Vec::new(),
            scanned: false,
            running: false,
            bom: false,
            done: None,
            cancel: Arc::new(AtomicBool::new(false)),
            _task: None,
        };
        self.panel_tab(tr("转换为 UTF-8", "Convert to UTF-8").into(), Panel::Convert(panel), window, cx);
    }

    fn pick_root(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: None });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(mut paths))) = rx.await
                && let Some(p) = paths.pop()
            {
                let _ = this.update_in(cx, |this, window, cx| this.set_folder_root(id, p, window, cx));
            }
        })
        .detach();
    }

    /// Point a folder tool at `root` (and rescan the convert list).
    pub fn set_folder_root(&mut self, id: u64, root: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ix) = self.doc_ix(id) else { return };
        match self.docs[ix].panel.as_mut() {
            Some(Panel::Search(p)) => p.root = Some(root),
            Some(Panel::Refs(_) | Panel::Settings(_) | Panel::History(_) | Panel::Blame(_) | Panel::MindMap(_) | Panel::Big(_) | Panel::Hex(_) | Panel::Data(_)) => {}
            Some(Panel::Convert(p)) => {
                p.root = Some(root);
                p.items.clear();
                p.scanned = false;
                p.done = None;
            }
            None => {}
        }
        if matches!(self.docs[ix].panel, Some(Panel::Convert(_))) {
            self.scan_convert(id, window, cx);
        }
        cx.notify();
    }

    // ---------------------------------------------------------------------
    // Find in folder

    pub fn start_search(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let remote_root = self.remote_root();
        let Some(ix) = self.doc_ix(id) else { return };
        let Some(Panel::Search(p)) = self.docs[ix].panel.as_mut() else { return };
        let pattern = p.query.read(cx).value().to_string();
        if pattern.is_empty() {
            return;
        }
        let Some(root) = p.root.clone() else {
            return self.notify_error(tr("先选择一个文件夹。", "Choose a folder first."), window, cx);
        };
        p.cancel.store(true, Ordering::Relaxed);
        p.cancel = Arc::new(AtomicBool::new(false));
        p.results.clear();
        p.rows.clear();
        p.stats = None;
        p.error = None;
        p.running = true;
        let q = Query { pattern, regex: p.regex, case_sensitive: p.case_sensitive, whole_word: p.whole_word };
        let include = p.include.read(cx).value().to_string();
        let cancel = p.cancel.clone();
        let (tx, mut rx) = futures::channel::mpsc::unbounded::<FileHits>();
        let remote = mojipad_core::remote::Target::from_cache(&remote_root, &root);
        let bg = cx.background_executor().spawn(async move {
            match remote {
                // A folder on a server: grep there.
                Some(t) => super::remote::search_remote(&t, &root, &q, |f| {
                    let _ = tx.unbounded_send(f);
                }),
                None => folder::search(&root, &include, &q, tld(), &cancel, |f| {
                    let _ = tx.unbounded_send(f);
                }),
            }
        });
        p._task = Some(cx.spawn(async move |this, cx| {
            while let Some(f) = rx.next().await {
                let ok = this.update(cx, |this, cx| {
                    if let Some(Panel::Search(p)) = this.doc_ix(id).and_then(|ix| this.docs[ix].panel.as_mut()) {
                        let i = p.results.len();
                        p.rows.push(Row::File(i));
                        p.rows.extend((0..f.hits.len()).map(|j| Row::Hit(i, j)));
                        p.results.push(f);
                        cx.notify();
                    }
                });
                if ok.is_err() {
                    return;
                }
            }
            let res = bg.await;
            let _ = this.update(cx, |this, cx| {
                if let Some(Panel::Search(p)) = this.doc_ix(id).and_then(|ix| this.docs[ix].panel.as_mut()) {
                    p.running = false;
                    match res {
                        Ok(s) => p.stats = Some(s),
                        Err(e) => p.error = Some(e),
                    }
                    cx.notify();
                }
            });
        }));
        cx.notify();
    }

    /// Replace All, after saying how much will change.
    fn confirm_folder_replace(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Panel::Search(p)) = self.doc_ix(id).and_then(|ix| self.docs[ix].panel.as_ref()) else { return };
        if p.running || p.results.is_empty() {
            return self.notify_error(tr("先查找，再替换。", "Find first, then replace."), window, cx);
        }
        let (files, hits) = (p.results.len(), p.results.iter().map(|f| f.hits.len()).sum::<usize>());
        let with = p.replace.read(cx).value().to_string();
        let view = cx.entity();
        window.open_dialog(cx, move |dialog, _, _| {
            let v = view.clone();
            let msg = if crate::i18n::is_zh() { format!("在 {files} 个文件里替换 {hits} 处为「{with}」？") } else { format!("Replace {hits} matches in {files} files with \"{with}\"?") };
            dialog
                .title(msg)
                .child(tr("打开着的文件改在编辑器里（可撤销，需保存）；其他文件直接写回，保持原来的编码。时间线里可以撤回。", "Open files change in their editor (undoable, then save); others are written back in their own encoding. The Timeline can revert them."))
                .footer(
                    h_flex()
                        .w_full()
                        .gap_2()
                        .justify_end()
                        .child(Button::new("ff-replace-cancel").label(tr("取消", "Cancel")).on_click(|_, window, cx| window.close_dialog(cx)))
                        .child(Button::new("ff-replace-ok").primary().label(tr("替换", "Replace")).on_click(move |_, window, cx| {
                            window.close_dialog(cx);
                            v.update(cx, |this, cx| this.folder_replace_all(id, window, cx));
                        })),
                )
        });
    }

    /// Replace every match found: in the editor for open files, on disk
    /// (same encoding) for the others; then search again.
    pub fn folder_replace_all(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Panel::Search(p)) = self.doc_ix(id).and_then(|ix| self.docs[ix].panel.as_ref()) else { return };
        let q = Query { pattern: p.query.read(cx).value().to_string(), regex: p.regex, case_sensitive: p.case_sensitive, whole_word: p.whole_word };
        let with = p.replace.read(cx).value().to_string();
        let targets: Vec<(PathBuf, &'static encoding_rs::Encoding)> = p.results.iter().map(|f| (f.path.clone(), f.encoding)).collect();
        let Ok(Some(finder)) = mojipad_core::find::Finder::new(&q) else { return };
        let (mut files, mut total, mut errors) = (0, 0, Vec::new());
        for (path, enc) in targets {
            let path = mojipad_core::file::canonical(&path);
            if let Some(d) = self.docs.iter().find(|d| d.path.as_ref() == Some(&path) && d.panel.is_none() && d.compare.is_none()) {
                let editor = d.editor.clone();
                let text = editor.read(cx).text().to_string();
                let (new, n) = finder.replace_all(&text, &with);
                if n > 0 {
                    editor.update(cx, |e, cx| {
                        let cursor = e.cursor_position();
                        e.replace_all(new, window, cx);
                        e.set_cursor_position(cursor, window, cx);
                    });
                    files += 1;
                    total += n;
                }
            } else {
                match folder::replace_in_file(&path, mojipad_core::encoding::TextEncoding { encoding: enc, bom: false }, &q, &with) {
                    Ok(0) => {}
                    Ok(n) => {
                        files += 1;
                        total += n;
                    }
                    Err(e) => errors.push(e),
                }
            }
        }
        let msg = if crate::i18n::is_zh() { format!("在 {files} 个文件里替换了 {total} 处。") } else { format!("Replaced {total} matches in {files} files.") };
        window.push_notification(gpui_kit::component::notification::Notification::info(msg), cx);
        if !errors.is_empty() {
            self.notify_error(errors.join("\n"), window, cx);
        }
        self.check_open_docs(window, cx);
        self.start_search(id, window, cx);
    }

    /// Type the replacement and Replace All in the active Find in Folder tab (tests).
    pub fn replace_in_folder(&mut self, with: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.docs.get(self.active).map(|d| d.id) else { return };
        if let Some(Panel::Search(p)) = self.docs.get(self.active).and_then(|d| d.panel.as_ref()) {
            let r = p.replace.clone();
            r.update(cx, |i, cx| i.set_value(with.to_string(), window, cx));
        }
        self.folder_replace_all(id, window, cx);
    }

    /// Results of the active Find in Folder tab: (file, line, text) per hit.
    pub fn folder_search_results(&self) -> Vec<(PathBuf, usize, String)> {
        let Some(Panel::Search(p)) = self.docs.get(self.active).and_then(|d| d.panel.as_ref()) else { return Vec::new() };
        p.results.iter().flat_map(|f| f.hits.iter().map(|h| (f.path.clone(), h.line, h.text.clone()))).collect()
    }

    /// Whether the active folder tool is still working.
    pub fn folder_busy(&self) -> bool {
        match self.docs.get(self.active).and_then(|d| d.panel.as_ref()) {
            Some(Panel::Search(p)) => p.running,
            Some(Panel::Convert(p)) => p.running,
            Some(Panel::Refs(_) | Panel::Settings(_) | Panel::History(_) | Panel::Blame(_) | Panel::MindMap(_) | Panel::Big(_) | Panel::Hex(_) | Panel::Data(_)) | None => false,
        }
    }

    fn toggle_search_option(&mut self, id: u64, t: Toggle, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ix) = self.doc_ix(id) else { return };
        if let Some(Panel::Search(p)) = self.docs[ix].panel.as_mut() {
            match t {
                Toggle::Regex => p.regex = !p.regex,
                Toggle::Case => p.case_sensitive = !p.case_sensitive,
                Toggle::Word => p.whole_word = !p.whole_word,
            }
            if !p.query.read(cx).value().is_empty() {
                self.start_search(id, window, cx);
            }
        }
        cx.notify();
    }

    /// Open hit `hit` of file `file` in the active Find in Folder tab.
    pub fn open_search_result(&mut self, file: usize, hit: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.docs.get(self.active).filter(|d| d.panel.is_some()).map(|d| d.id) {
            self.open_hit(id, file, Some(hit), window, cx);
        }
    }

    /// Open a result: the file, with the match selected.
    fn open_hit(&mut self, id: u64, file: usize, hit: Option<usize>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ix) = self.doc_ix(id) else { return };
        let Some(Panel::Search(p)) = self.docs[ix].panel.as_ref() else { return };
        let Some(f) = p.results.get(file) else { return };
        let path = f.path.clone();
        let range = hit.and_then(|j| f.hits.get(j)).map(|h| h.offset..h.offset + h.len);
        // A file on a server: read it, then go to the line.
        if let Some(t) = self.remote_of(&path) {
            let goto = hit.and_then(|j| f.hits.get(j)).map(|h| (h.line, h.ranges.first().map_or(0, |r| r.start), h.len));
            self.open_remote_at(t, goto, window, cx);
            return;
        }
        self.open_path(path.clone(), window, cx);
        let Some(doc) = self.docs.get(self.active).filter(|d| d.path.as_deref().is_some_and(|p| same_file(p, &path))) else {
            return;
        };
        let editor = doc.editor.clone();
        editor.update(cx, |e, cx| {
            if let Some(r) = range.filter(|r| r.end <= e.text().len()) {
                e.set_selected_range(r, cx);
            }
            e.focus(window, cx);
        });
    }

    // ---------------------------------------------------------------------
    // Convert to UTF-8

    pub fn scan_convert(&mut self, id: u64, _window: &mut Window, cx: &mut Context<Self>) {
        let Some(ix) = self.doc_ix(id) else { return };
        let Some(Panel::Convert(p)) = self.docs[ix].panel.as_mut() else { return };
        let Some(root) = p.root.clone() else { return };
        p.cancel.store(true, Ordering::Relaxed);
        p.cancel = Arc::new(AtomicBool::new(false));
        p.running = true;
        p.done = None;
        let include = p.include.read(cx).value().to_string();
        let cancel = p.cancel.clone();
        let bg = cx.background_executor().spawn(async move { folder::plan_utf8(&root, &include, tld(), &cancel) });
        p._task = Some(cx.spawn(async move |this, cx| {
            let res = bg.await;
            let _ = this.update(cx, |this, cx| {
                let Some(ix) = this.doc_ix(id) else { return };
                if let Some(Panel::Convert(p)) = this.docs[ix].panel.as_mut() {
                    p.running = false;
                    p.scanned = true;
                    // Unsure guesses start unticked: check them first.
                    p.items = res.unwrap_or_default().into_iter().map(|c| (c.confidence >= Confidence::Medium, c)).map(|(on, c)| (c, on)).collect();
                    cx.notify();
                }
            });
        }));
        cx.notify();
    }

    /// Screenshots: fill the convert list before the first frame.
    #[cfg(debug_assertions)]
    pub(super) fn debug_scan_now(&mut self) {
        let Some(Panel::Convert(p)) = self.docs.get_mut(self.active).and_then(|d| d.panel.as_mut()) else { return };
        let Some(root) = p.root.clone() else { return };
        let items = folder::plan_utf8(&root, "", tld(), &AtomicBool::new(false)).unwrap_or_default();
        p.items = items.into_iter().map(|c| (c.confidence >= Confidence::Medium, c)).map(|(on, c)| (c, on)).collect();
        p.scanned = true;
    }

    /// The files the active convert tab would change: (path, encoding, ticked).
    pub fn convert_candidates(&self) -> Vec<(PathBuf, String, bool)> {
        let Some(Panel::Convert(p)) = self.docs.get(self.active).and_then(|d| d.panel.as_ref()) else { return Vec::new() };
        p.items.iter().map(|(c, on)| (c.path.clone(), c.encoding.name().to_string(), *on)).collect()
    }

    pub fn run_convert(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ix) = self.doc_ix(id) else { return };
        // Files open with unsaved edits are left alone.
        let dirty: Vec<PathBuf> = self.docs.iter().filter(|d| d.dirty).filter_map(|d| d.path.clone()).collect();
        let backup_root = self.data_dir.join("backups").join(stamp());
        let Some(Panel::Convert(p)) = self.docs[ix].panel.as_mut() else { return };
        let root = p.root.clone();
        let bom = p.bom;
        let jobs: Vec<(PathBuf, &'static encoding_rs::Encoding)> =
            p.items.iter().filter(|(_, on)| *on).map(|(c, _)| (c.path.clone(), c.encoding)).collect();
        if jobs.is_empty() {
            return;
        }
        p.running = true;
        let backups = backup_root.clone();
        let bg = cx.background_executor().spawn(async move {
            let mut ok = Vec::new();
            let mut failed = Vec::new();
            for (path, enc) in jobs {
                if dirty.iter().any(|d| same_file(d, &path)) {
                    failed.push((path, tr("文件已打开且有未保存的修改", "open with unsaved changes").to_string()));
                    continue;
                }
                let rel = root.as_deref().and_then(|r| path.strip_prefix(r).ok()).map_or_else(
                    || PathBuf::from(path.file_name().unwrap_or_default()),
                    Path::to_path_buf,
                );
                match folder::convert_to_utf8(&path, enc, bom, Some(&backups.join(rel))) {
                    Ok(()) => ok.push(path),
                    Err(e) => failed.push((path, e)),
                }
            }
            (ok, failed)
        });
        let _ = window;
        p._task = Some(cx.spawn_in(window, async move |this, cx| {
            let (ok, failed) = bg.await;
            let _ = this.update_in(cx, |this, window, cx| {
                // Open tabs of converted files: reload them as UTF-8 and
                // forget any encoding remembered for them.
                for path in &ok {
                    this.memory.borrow_mut().set(path, None);
                    if let Some(i) = this.docs.iter().position(|d| d.path.as_deref().is_some_and(|p| same_file(p, path))) {
                        this.docs[i].encoding = TextEncoding { encoding: encoding_rs::UTF_8, bom };
                        this.reload(i, window, cx);
                    }
                }
                let Some(ix) = this.doc_ix(id) else { return };
                if let Some(Panel::Convert(p)) = this.docs[ix].panel.as_mut() {
                    p.running = false;
                    p.items.retain(|(c, _)| !ok.contains(&c.path));
                    p.done = Some((ok.len(), failed, backup_root));
                }
                let msg = format!("{}{}{}", tr("已转换 ", "Converted "), ok.len(), tr(" 个文件为 UTF-8。", " files to UTF-8."));
                window.push_notification(Notification::success(msg), cx);
                cx.notify();
            });
        }));
        cx.notify();
    }

    // ---------------------------------------------------------------------
    // Rendering

    pub(super) fn render_panel(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let doc = self.docs.get(self.active)?;
        let id = doc.id;
        Some(match doc.panel.as_ref()? {
            Panel::Search(p) => self.render_search(id, p, cx),
            Panel::Convert(p) => self.render_convert(id, p, cx),
            Panel::Refs(p) => self.render_refs(id, p, cx),
            Panel::Settings(p) => self.render_settings(p, cx),
            Panel::History(p) => self.render_history(id, p, cx),
            Panel::Blame(p) => self.render_blame(id, p, cx),
            Panel::MindMap(m) => self.render_mind_map(id, m, cx),
            Panel::Big(v) => self.render_big(id, v, cx),
            Panel::Hex(v) => self.render_hex(id, v, cx),
            Panel::Data(v) => self.render_data(id, v, cx),
        })
    }

    fn folder_row(&self, id: u64, root: Option<&Path>, cx: &mut Context<Self>) -> Div {
        h_flex()
            .gap_2()
            .child(div().text_sm().text_color(cx.theme().muted_foreground).child(tr("文件夹：", "Folder: ")))
            .child(
                div()
                    .text_sm()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .child(root.map_or_else(|| tr("（未选择）", "(none)").to_string(), |r| r.display().to_string())),
            )
            .child(
                Button::new("folder-pick")
                    .xsmall()
                    .label(tr("选择…", "Choose…"))
                    .on_click(cx.listener(move |this, _, window, cx| this.pick_root(id, window, cx))),
            )
    }

    fn render_search(&self, id: u64, p: &SearchPanel, cx: &mut Context<Self>) -> AnyElement {
        let folder_row = self.folder_row(id, p.root.as_deref(), cx);
        let toggle = |name: &'static str, label: &'static str, tip: &'static str, on: bool, t: Toggle| {
            Button::new(name)
                .ghost()
                .xsmall()
                .selected(on)
                .label(label)
                .tooltip(tip)
                .on_click(cx.listener(move |this, _, window, cx| this.toggle_search_option(id, t, window, cx)))
        };
        let status = if let Some(e) = &p.error {
            div().text_color(cx.theme().danger).child(e.clone())
        } else if p.running {
            div().child(format!("{}{}", tr("正在查找… 已找到 ", "Searching… "), p.rows.len() - p.results.len()))
        } else if let Some(s) = &p.stats {
            let more = if s.truncated { tr("（结果太多，只显示前面的）", " (too many, showing the first)") } else { "" };
            div().child(format!(
                "{} {} {} {} {}{more}",
                s.hits,
                tr("处，在", "matches in"),
                s.files_matched,
                tr("个文件里；共查了", "files; searched"),
                format_args!("{} {}", s.files_searched, tr("个文件", "files")),
            ))
        } else {
            div()
        };
        let form = v_flex()
            .gap_2()
            .p_3()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(folder_row)
            .child(
                h_flex()
                    .gap_1()
                    .child(div().w(px(360.)).child(Input::new(&p.query).small()))
                    .child(toggle("ff-case", "Aa", tr("区分大小写", "Match case"), p.case_sensitive, Toggle::Case))
                    .child(toggle("ff-word", "ab", tr("全字匹配", "Whole word"), p.whole_word, Toggle::Word))
                    .child(toggle("ff-regex", ".*", tr("正则表达式", "Regular expression"), p.regex, Toggle::Regex))
                    .child(div().w(px(260.)).child(Input::new(&p.include).small()))
                    .child(div().w(px(220.)).child(Input::new(&p.replace).small()))
                    .child(
                        Button::new("ff-replace-all")
                            .small()
                            .label(tr("全部替换", "Replace All"))
                            .on_click(cx.listener(move |this, _, window, cx| this.confirm_folder_replace(id, window, cx))),
                    )
                    .child(
                        Button::new("ff-go")
                            .small()
                            .primary()
                            .icon(IconName::Search)
                            .label(tr("查找", "Find"))
                            .on_click(cx.listener(move |this, _, window, cx| this.start_search(id, window, cx))),
                    ),
            )
            .child(div().text_xs().text_color(cx.theme().muted_foreground).child(status));
        let root = p.root.clone();
        let list = uniform_list(
            "ff-results",
            p.rows.len(),
            cx.processor(move |this: &mut Workspace, range: std::ops::Range<usize>, _window, cx| {
                let Some(ix) = this.doc_ix(id) else { return Vec::new() };
                let Some(Panel::Search(p)) = this.docs[ix].panel.as_ref() else { return Vec::new() };
                let (muted, hl, hover) = (cx.theme().muted_foreground, cx.theme().warning.opacity(0.35), cx.theme().accent);
                range
                    .filter_map(|i| p.rows.get(i).copied().map(|r| (i, r)))
                    .map(|(i, row)| match row {
                        Row::File(f) => {
                            let fh = &p.results[f];
                            h_flex()
                                .id(("ff-row", i))
                                .h(px(24.))
                                .px_3()
                                .gap_2()
                                .text_sm()
                                .font_weight(FontWeight::SEMIBOLD)
                                .hover(|s| s.bg(hover))
                                .child(rel(root.as_deref(), &fh.path))
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(FontWeight::NORMAL)
                                        .text_color(muted)
                                        .child(format!("{} · {}", encoding::display_name(fh.encoding), fh.hits.len())),
                                )
                                .on_click(cx.listener(move |this, _, window, cx| this.open_hit(id, f, None, window, cx)))
                                .into_any_element()
                        }
                        Row::Hit(f, j) => {
                            let h = &p.results[f].hits[j];
                            let highlights: Vec<(std::ops::Range<usize>, HighlightStyle)> = h
                                .ranges
                                .iter()
                                .filter(|r| r.end <= h.text.len())
                                .map(|r| (r.clone(), HighlightStyle { background_color: Some(hl), ..Default::default() }))
                                .collect();
                            h_flex()
                                .id(("ff-row", i))
                                .h(px(24.))
                                .pl(px(28.))
                                .pr_3()
                                .gap_3()
                                .text_sm()
                                .hover(|s| s.bg(hover))
                                .child(div().w(px(48.)).text_xs().text_color(muted).child(format!("{}", h.line + 1)))
                                .child(
                                    div()
                                        .flex_1()
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .child(StyledText::new(h.text.clone()).with_highlights(highlights)),
                                )
                                .on_click(cx.listener(move |this, _, window, cx| this.open_hit(id, f, Some(j), window, cx)))
                                .into_any_element()
                        }
                    })
                    .collect()
            }),
        )
        .flex_1()
        .font_family(cx.theme().mono_font_family.clone());
        v_flex().size_full().child(form).child(list).into_any_element()
    }

    fn render_convert(&self, id: u64, p: &ConvertPanel, cx: &mut Context<Self>) -> AnyElement {
        let ticked = p.items.iter().filter(|(_, on)| *on).count();
        let explain = tr(
            "找出文件夹里不是 UTF-8 的文本文件（GBK、Big5、Shift_JIS……），转换成 UTF-8。换行符和内容保持不变；原文件先备份到下面的文件夹。没把握的识别结果默认不勾选，请先看预览确认。",
            "Finds the text files in a folder that aren't UTF-8 yet (GBK, Big5, Shift_JIS …) and converts them. Line endings and content stay the same; originals are backed up first. Unsure guesses start unticked: check their preview.",
        );
        let status: AnyElement = if p.running {
            div().child(tr("正在处理…", "Working…")).into_any_element()
        } else if let Some((n, failed, backup)) = &p.done {
            let backup = backup.clone();
            v_flex()
                .gap_1()
                .child(format!("{}{n}{}", tr("已转换 ", "Converted "), tr(" 个文件。", " files.")))
                .children(failed.iter().take(20).map(|(f, e)| {
                    div().text_color(cx.theme().danger).child(format!("{}: {e}", rel(p.root.as_deref(), f)))
                }))
                .child(
                    h_flex()
                        .gap_2()
                        .child(format!("{}{}", tr("原文件备份在：", "Originals backed up to: "), backup.display()))
                        .child(Button::new("cv-backup").xsmall().label(tr("打开", "Show")).on_click(move |_, _, cx| cx.reveal_path(&backup))),
                )
                .into_any_element()
        } else if p.scanned && p.items.is_empty() {
            div().child(tr("没有需要转换的文件。", "Nothing to convert.")).into_any_element()
        } else if p.scanned {
            div().child(format!("{} {}", p.items.len(), tr("个文件不是 UTF-8：", "files aren't UTF-8:"))).into_any_element()
        } else {
            div().into_any_element()
        };
        let form = v_flex()
            .gap_2()
            .p_3()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(div().text_sm().text_color(cx.theme().muted_foreground).child(explain))
            .child(self.folder_row(id, p.root.as_deref(), cx))
            .child(
                h_flex()
                    .gap_2()
                    .child(div().w(px(300.)).child(Input::new(&p.include).small()))
                    .child(
                        Button::new("cv-scan")
                            .small()
                            .label(tr("扫描", "Scan"))
                            .on_click(cx.listener(move |this, _, window, cx| this.scan_convert(id, window, cx))),
                    )
                    .child(Checkbox::new("cv-bom").label(tr("带 BOM", "With BOM")).checked(p.bom).on_click(cx.listener(
                        move |this, on: &bool, _, cx| {
                            if let Some(Panel::Convert(p)) = this.doc_ix(id).and_then(|ix| this.docs[ix].panel.as_mut()) {
                                p.bom = *on;
                            }
                            cx.notify();
                        },
                    )))
                    .child(div().flex_1())
                    .child(
                        Button::new("cv-run")
                            .small()
                            .primary()
                            .disabled(ticked == 0 || p.running)
                            .label(format!("{} {ticked} {}", tr("转换", "Convert"), tr("个文件", "files")))
                            .on_click(cx.listener(move |this, _, window, cx| this.run_convert(id, window, cx))),
                    ),
            )
            .child(div().text_sm().child(status));
        let root = p.root.clone();
        let list = uniform_list(
            "cv-items",
            p.items.len(),
            cx.processor(move |this: &mut Workspace, range: std::ops::Range<usize>, _window, cx| {
                let Some(ix) = this.doc_ix(id) else { return Vec::new() };
                let Some(Panel::Convert(p)) = this.docs[ix].panel.as_ref() else { return Vec::new() };
                let muted = cx.theme().muted_foreground;
                let warn = cx.theme().warning;
                range
                    .filter_map(|i| p.items.get(i).map(|it| (i, it)))
                    .map(|(i, (c, on))| {
                        let sure = c.confidence >= Confidence::Medium;
                        h_flex()
                            .h(px(26.))
                            .px_3()
                            .gap_3()
                            .text_sm()
                            .child(Checkbox::new(("cv-item", i)).checked(*on).on_click(cx.listener(move |this, on: &bool, _, cx| {
                                if let Some(Panel::Convert(p)) = this.doc_ix(id).and_then(|ix| this.docs[ix].panel.as_mut())
                                    && let Some(it) = p.items.get_mut(i)
                                {
                                    it.1 = *on;
                                }
                                cx.notify();
                            })))
                            .child(div().w(px(320.)).overflow_hidden().whitespace_nowrap().child(rel(root.as_deref(), &c.path)))
                            .child(
                                div()
                                    .w(px(130.))
                                    .text_xs()
                                    .when(!sure, |d| d.text_color(warn))
                                    .when(sure, |d| d.text_color(muted))
                                    .child(format!(
                                        "{}{}",
                                        encoding::display_name(c.encoding),
                                        if sure { "" } else { tr("（没把握）", " (unsure)") }
                                    )),
                            )
                            .child(div().flex_1().overflow_hidden().whitespace_nowrap().child(c.preview.clone()))
                            .into_any_element()
                    })
                    .collect()
            }),
        )
        .flex_1();
        v_flex().size_full().child(form).child(list).into_any_element()
    }
}

fn doc_id(w: &Workspace, ix: usize) -> u64 {
    w.docs[ix].id
}

fn same_file(a: &Path, b: &Path) -> bool {
    a == b || std::fs::canonicalize(a).ok().zip(std::fs::canonicalize(b).ok()).is_some_and(|(x, y)| x == y)
}
