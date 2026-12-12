//! Documents with a picture: Markdown and HTML previews beside (or instead
//! of) the text, Excalidraw drawings, Archify diagrams; formatting (JSON,
//! Markdown tables); matching HTML/XML tags; Markdown lists continuing on
//! Enter.

use std::path::{Path, PathBuf};
use std::rc::Rc;

use gpui_kit::component::{
    ActiveTheme as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{RangeDecoration, RangeDecorationStyle},
    notification::Notification,
    text::TextView,
    WindowExt as _,
};
use gpui_kit::*;
use mojipad_core::diagram::{self, Scene};
use mojipad_core::format::{self, MdEnter};

use super::Workspace;
use crate::actions::{OpenLink, ToggleTask};
use crate::i18n::tr;

/// What kind of document, for previews and formatting.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Markdown,
    Html,
    Excalidraw,
    /// An Archify diagram of this type.
    Archify(String),
    Json,
    /// XML-like markup (not HTML).
    Xml,
    /// CSV / TSV: a table.
    Csv,
    /// .http requests: the response beside.
    Http,
    /// A Jupyter notebook.
    Notebook,
    Other,
}

impl Kind {
    pub fn of(path: Option<&Path>) -> Kind {
        let Some(path) = path else { return Kind::Other };
        let name = path.file_name().map(|n| n.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
        if name.ends_with(".excalidraw") || name.ends_with(".excalidraw.json") {
            return Kind::Excalidraw;
        }
        let ext = name.rsplit_once('.').map_or("", |(_, e)| e);
        match ext {
            "md" | "markdown" | "mdown" | "mkd" | "mdx" => Kind::Markdown,
            "html" | "htm" | "xhtml" => Kind::Html,
            "csv" | "tsv" | "tab" => Kind::Csv,
            "http" | "rest" => Kind::Http,
            "ipynb" => Kind::Notebook,
            "json" | "jsonc" | "json5" | "geojson" | "webmanifest" | "babelrc" | "eslintrc" => {
                let types = diagram::archify_types(diagram::archify_home().as_deref());
                diagram::archify_type(path, &types).map_or(Kind::Json, Kind::Archify)
            }
            "xml" | "svg" | "plist" | "xaml" | "csproj" | "fsproj" | "vbproj" | "props" | "targets" | "resx" | "xsd" | "xsl" | "xslt" | "wsdl" | "rss" | "atom" | "storyboard" | "xib" | "vue" | "kml" | "gpx" => Kind::Xml,
            _ => Kind::Other,
        }
    }

    /// Has a picture to show.
    pub fn previews(&self) -> bool {
        matches!(self, Kind::Markdown | Kind::Html | Kind::Excalidraw | Kind::Csv | Kind::Http | Kind::Json | Kind::Notebook)
    }

    fn tags(&self) -> Option<bool> {
        match self {
            Kind::Html | Kind::Markdown => Some(true),
            Kind::Xml => Some(false),
            _ => None,
        }
    }
}

/// How a previewable document shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum View {
    #[default]
    Edit,
    Split,
    Preview,
}

impl View {
    pub fn initial(kind: &Kind) -> View {
        match kind {
            Kind::Excalidraw | Kind::Csv | Kind::Notebook => View::Preview,
            Kind::Http => View::Split,
            _ => View::Edit,
        }
    }
}

/// The last Excalidraw parse of a document, by version.
pub(super) type SceneCache = Option<(u64, Rc<Result<Scene, String>>)>;

impl Workspace {
    /// Screenshots (`MOJIPAD_DEBUG_VIEW`): "split" or "preview" for the active tab.
    #[cfg(debug_assertions)]
    pub(super) fn debug_view(&mut self, what: &str, cx: &mut Context<Self>) {
        if let Some(q) = what.strip_prefix("big-find:")
            && let Some(id) = self.active_big()
        {
            self.big_search_for(id, q.to_string(), cx);
            return;
        }
        // "chat-pics:<file>,<file>": the chat with these pictures attached.
        if let Some(files) = what.strip_prefix("chat-pics:") {
            self.chat.open = true;
            for f in files.split(',') {
                if let Ok(p) = std::fs::read(f).map_err(|e| e.to_string()).and_then(|b| mojipad_core::ai::image::prepare(&b)) {
                    self.chat_attach(p);
                }
            }
            cx.notify();
            return;
        }
        if what == "projects" {
            if let Some(window) = cx.windows().first().copied() {
                let this = cx.entity();
                cx.defer(move |cx| {
                    let _ = window.update(cx, |_, window, cx| this.update(cx, |w, cx| w.open_project_switcher(window, cx)));
                });
            }
            return;
        }
        if what == "log-errors" {
            self.big_debug_levels(&[mojipad_core::logline::Level::Error, mojipad_core::logline::Level::Warn], cx);
            return;
        }
        if what == "timeline" || what == "problems" {
            self.sidebar.view = if what == "timeline" { super::sidebar::SideView::Timeline } else { super::sidebar::SideView::Problems };
            cx.notify();
            return;
        }
        if let Some(d) = self.docs.get_mut(self.active) {
            d.view = if what == "split" { View::Split } else { View::Preview };
        }
        cx.notify();
    }

    fn active_kind(&self) -> Kind {
        self.docs.get(self.active).filter(|d| d.panel.is_none() && d.compare.is_none()).map_or(Kind::Other, |d| d.kind.clone())
    }

    /// View → Preview (⇧⌘V): side by side, or back to the text.
    pub(super) fn toggle_preview(&mut self, cx: &mut Context<Self>) {
        let kind = self.active_kind();
        let Some(d) = self.docs.get_mut(self.active) else { return };
        if !kind.previews() {
            return;
        }
        d.view = if d.view == View::Edit { View::Split } else { View::Edit };
        if kind == Kind::Markdown {
            self.md_view = d.view;
        }
        cx.notify();
    }

    fn set_view(&mut self, id: u64, v: View, cx: &mut Context<Self>) {
        if let Some(ix) = self.doc_ix(id) {
            self.docs[ix].view = v;
            if self.docs[ix].kind == Kind::Markdown {
                self.md_view = v;
            }
        }
        cx.notify();
    }

    /// The bar above a document that has a preview or a renderer.
    pub(super) fn render_doc_bar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let d = self.docs.get(self.active)?;
        if d.panel.is_some() || d.compare.is_some() {
            return None;
        }
        let id = d.id;
        let theme = cx.theme().clone();
        let label = match &d.kind {
            Kind::Markdown => "Markdown".to_string(),
            Kind::Html => "HTML".to_string(),
            Kind::Excalidraw => "Excalidraw".to_string(),
            Kind::Archify(t) => format!("Archify · {t}"),
            Kind::Csv => "CSV".to_string(),
            Kind::Http => "HTTP".to_string(),
            Kind::Json => "JSON".to_string(),
            Kind::Notebook => "Jupyter".to_string(),
            _ => return None,
        };
        let mut bar = h_flex()
            .px_3()
            .py_1()
            .gap_2()
            .items_center()
            .border_b_1()
            .border_color(theme.border)
            .child(div().text_xs().text_color(theme.muted_foreground).child(label))
            .child(div().flex_1());
        if d.kind.previews() {
            let shown = match d.kind {
                Kind::Csv => tr("表格", "Table"),
                Kind::Http => tr("响应", "Response"),
                Kind::Json => tr("树", "Tree"),
                Kind::Notebook => tr("笔记本", "Notebook"),
                _ => tr("预览", "Preview"),
            };
            for (v, l, key) in [(View::Edit, tr("编辑", "Edit"), "v-edit"), (View::Split, tr("并排", "Split"), "v-split"), (View::Preview, shown, "v-preview")] {
                let b = Button::new(key).xsmall().label(l).on_click(cx.listener(move |this, _, _, cx| this.set_view(id, v, cx)));
                bar = bar.child(if d.view == v { b.primary() } else { b.ghost() });
            }
        }
        if d.kind == Kind::Html {
            bar = bar.child(Button::new("in-browser").xsmall().ghost().label(tr("在浏览器打开", "Open in Browser")).on_click(cx.listener(|this, _, w, cx| this.open_in_browser(w, cx))));
        }
        if let Kind::Archify(_) = &d.kind {
            let busy = self.archify_busy;
            bar = bar.child(
                Button::new("archify")
                    .xsmall()
                    .primary()
                    .label(if busy { tr("正在渲染…", "Rendering…") } else { tr("渲染并在浏览器打开", "Render and Open in Browser") })
                    .on_click(cx.listener(|this, _, w, cx| this.render_archify(w, cx))),
            );
        }
        Some(bar.into_any_element())
    }

    /// The preview of the active document, if it has one and shows it.
    pub(super) fn render_preview(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let ix = self.active;
        let d = self.docs.get(ix)?;
        if d.view == View::Edit || !d.kind.previews() || d.panel.is_some() || d.compare.is_some() {
            return None;
        }
        let id = d.id;
        if d.kind == Kind::Csv {
            return self.render_csv(ix, cx);
        }
        if d.kind == Kind::Http {
            return self.render_http(ix, cx);
        }
        if d.kind == Kind::Json {
            return self.render_json(ix, cx);
        }
        if d.kind == Kind::Notebook {
            return self.render_notebook(ix, cx);
        }
        let text = d.editor.read(cx).text().to_string();
        let base = d.path.as_ref().and_then(|p| p.parent()).map(Path::to_path_buf);
        Some(match d.kind {
            Kind::Markdown | Kind::Html => {
                let view = if d.kind == Kind::Markdown { TextView::markdown(("preview", id), text) } else { TextView::html(("preview", id), text) };
                let base2 = base.clone();
                view.scrollable(true)
                    .selectable(true)
                    .image_source(move |uri| {
                        let s = uri.to_string();
                        if s.contains("://") || s.starts_with("data:") {
                            return ImageSource::from(s);
                        }
                        match &base2 {
                            Some(b) => ImageSource::from(b.join(s.split(['?', '#']).next().unwrap_or(&s))),
                            None => ImageSource::from(s),
                        }
                    })
                    .on_link_click(|url, _, window, cx| window.dispatch_action(Box::new(OpenLink { url: url.to_string() }), cx))
                    .on_task_toggle(|ev, window, cx| {
                        let r = ev.marker_range();
                        window.dispatch_action(Box::new(ToggleTask { checked: ev.checked(), start: r.start, end: r.end }), cx)
                    })
                    .px_6()
                    .py_4()
                    .size_full()
                    .into_any_element()
            }
            Kind::Excalidraw => {
                let version = d.version;
                let fresh = d.scene.as_ref().filter(|(v, _)| *v == version).map(|(_, s)| s.clone());
                let scene = fresh.unwrap_or_else(|| {
                    let s = Rc::new(diagram::excalidraw(&text));
                    self.docs[ix].scene = Some((version, s.clone()));
                    s
                });
                match &*scene {
                    Ok(s) if !s.elements.is_empty() => {
                        let vp = self.docs[ix].viewport.clone();
                        let inner = super::drawing::scene_canvas(Rc::new(s.clone()), &vp, cx);
                        self.pan_zoom(id, inner, None, cx)
                    }
                    Ok(_) => centered(tr("这张画是空的。", "The drawing is empty."), cx),
                    Err(e) => centered(&format!("{}{e}", tr("读不懂这个 Excalidraw 文件：", "Can't read this Excalidraw file: ")), cx),
                }
            }
            _ => return None,
        })
    }

    // -----------------------------------------------------------------
    // Links and task lists in the preview

    pub(super) fn open_link(&mut self, url: &str, window: &mut Window, cx: &mut Context<Self>) {
        if url.starts_with('#') {
            return;
        }
        if url.contains("://") || url.starts_with("mailto:") {
            return cx.open_url(url);
        }
        let Some(base) = self.docs.get(self.active).and_then(|d| d.path.as_ref()).and_then(|p| p.parent()).map(Path::to_path_buf) else { return };
        let rel = url.split(['#', '?']).next().unwrap_or(url);
        let rel = rel.replace("%20", " ");
        let path = base.join(rel);
        if path.exists() {
            self.open_path(path, window, cx);
        } else {
            self.notify_error(format!("{}{}", tr("找不到：", "Not found: "), path.display()), window, cx);
        }
    }

    pub(super) fn toggle_task(&mut self, a: &ToggleTask, window: &mut Window, cx: &mut Context<Self>) {
        let Some(d) = self.docs.get(self.active) else { return };
        if d.readonly.is_some() {
            return;
        }
        let editor = d.editor.clone();
        let text = editor.read(cx).text().to_string();
        let Some(marker) = text.get(a.start..a.end) else { return };
        if !matches!(marker, "[ ]" | "[x]" | "[X]") {
            return;
        }
        let new = if a.checked { "[x]" } else { "[ ]" };
        editor.update(cx, |e, cx| {
            let keep = e.selected_range();
            e.set_selected_range(a.start..a.end, cx);
            e.replace(new, window, cx);
            e.set_selected_range(keep, cx);
        });
    }

    // -----------------------------------------------------------------
    // Browser, Archify

    fn saved_path(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<PathBuf> {
        let d = self.docs.get(self.active)?;
        let Some(p) = d.path.clone() else {
            self.notify_error(tr("先把文件存下来。", "Save the file first."), window, cx);
            return None;
        };
        if d.dirty {
            let id = d.id;
            self.save(id, false, false, window, cx);
        }
        Some(p)
    }

    pub(super) fn open_in_browser(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(p) = self.saved_path(window, cx) {
            cx.open_with_system(&p);
        }
    }

    /// Render the active Archify JSON with the installed Archify and open it.
    pub(super) fn render_archify(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.archify_busy {
            return;
        }
        let Kind::Archify(kind) = self.active_kind() else { return };
        let Some(home) = diagram::archify_home() else {
            window.push_notification(
                Notification::warning(tr(
                    "没找到 Archify。请先安装：npx -y skills@latest add https://archify.si --skill archify（会装到 ~/.agents/skills/archify），或设置环境变量 ARCHIFY_HOME。",
                    "Archify isn't installed. Install it with: npx -y skills@latest add https://archify.si --skill archify (into ~/.agents/skills/archify), or set ARCHIFY_HOME.",
                ))
                .autohide(false),
                cx,
            );
            return;
        };
        let Some(node) = mojipad_core::servers::which("node") else {
            return self.notify_error(tr("Archify 需要 Node.js，但没找到 node。", "Archify needs Node.js, but node wasn't found."), window, cx);
        };
        let Some(input) = self.saved_path(window, cx) else { return };
        let stem = input.file_name().map(|n| n.to_string_lossy().trim_end_matches(".json").to_string()).unwrap_or_else(|| "diagram".into());
        let out = std::env::temp_dir().join("mojipad-archify").join(format!("{stem}.html"));
        let _ = std::fs::create_dir_all(out.parent().unwrap_or(Path::new(".")));
        self.archify_busy = true;
        let out2 = out.clone();
        let task = cx.background_executor().spawn(async move { diagram::archify_render(&home, &node, &kind, &input, &out2) });
        cx.spawn_in(window, async move |this, cx| {
            let res = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.archify_busy = false;
                match res {
                    Ok(()) => cx.open_with_system(&out),
                    Err(e) => window.push_notification(Notification::error(format!("{}\n{e}", tr("Archify 渲染失败：", "Archify couldn't render it:"))).autohide(false), cx),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    // -----------------------------------------------------------------
    // Formatting

    /// Edit → Format Document (⇧⌥F): JSON pretty-printed, Markdown tables
    /// aligned. `minify` puts JSON on one line.
    pub(super) fn format_document(&mut self, minify: bool, window: &mut Window, cx: &mut Context<Self>) {
        // The language server formats code it knows.
        let editable = self.docs.get(self.active).is_some_and(|d| d.panel.is_none() && d.compare.is_none() && d.readonly.is_none());
        if !minify && editable && self.lsp_format(window, cx) {
            return;
        }
        let Some(d) = self.docs.get(self.active) else { return };
        if d.panel.is_some() || d.compare.is_some() {
            return;
        }
        if d.readonly.is_some() {
            return self.notify_error(tr("这个文件是只读的。", "This file is read-only."), window, cx);
        }
        let kind = d.kind.clone();
        let editor = d.editor.clone();
        let text = editor.read(cx).text().to_string();
        let json_like = matches!(kind, Kind::Json | Kind::Excalidraw | Kind::Archify(_))
            || (kind == Kind::Other && matches!(text.trim_start().chars().next(), Some('{' | '[')) && format::json_check(&text).is_ok());
        let result = if json_like {
            if minify { format::json_minify(&text) } else { format::json_pretty(&text, &detect_indent(&text)) }
        } else if kind == Kind::Markdown && !minify {
            Ok(format::markdown_tables(&text))
        } else {
            return self.notify_error(
                if minify { tr("只能压缩 JSON。", "Only JSON can be minified.") } else { tr("暂时只能格式化 JSON 和 Markdown 表格。", "Only JSON and Markdown tables can be formatted for now.") },
                window,
                cx,
            );
        };
        match result {
            Ok(new) if new != text => {
                let line = editor.read(cx).cursor_position().line;
                editor.update(cx, |e, cx| {
                    e.set_selected_range(0..text.len(), cx);
                    e.replace(&new, window, cx);
                    e.set_cursor_position(gpui_kit::component::input::Position::new(line, 0), window, cx);
                });
            }
            Ok(_) => {}
            Err(e) => self.notify_error(format!("{}{} {}{}", tr("JSON 有错误：第 ", "JSON error at line "), e.line, tr("行，", ""), e.message), window, cx),
        }
    }

    // -----------------------------------------------------------------
    // Matching tags

    /// Frame the tag at the caret and its partner (HTML/XML).
    pub(super) fn sync_tag_match(&mut self, cx: &mut Context<Self>) {
        let active = self.active;
        let color = cx.theme().primary;
        let Some(d) = self.docs.get_mut(active) else { return };
        let Some(html) = d.kind.tags() else { return };
        let ed = d.editor.read(cx);
        let at = ed.selected_range();
        let key = (d.version, at.start);
        if d.tag_at == Some(key) {
            return;
        }
        d.tag_at = Some(key);
        let want = if at.is_empty() && ed.text().len() <= 4 << 20 {
            let text = ed.text().to_string();
            format::matching_tag(&text, at.start, html).map(|(a, b)| vec![a, b]).unwrap_or_default()
        } else {
            Vec::new()
        };
        let decos: Vec<RangeDecoration> =
            want.into_iter().map(|r| RangeDecoration::new(r).with_style(RangeDecorationStyle::Fill).with_color(color.opacity(0.22))).collect();
        match &d.tag_marks {
            Some(c) => c.set(decos, cx),
            None if !decos.is_empty() => {
                let c = d.editor.update(cx, |e, cx| e.create_range_decorations_collection(decos, cx));
                d.tag_marks = Some(c);
            }
            None => {}
        }
    }

    // -----------------------------------------------------------------
    // Markdown lists

    /// Enter in a Markdown list item: start the next item (or end the list).
    pub(super) fn markdown_intercept(&mut self, ev: &KeystrokeEvent, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let k = &ev.keystroke;
        if k.key != "enter" || k.modifiers.modified() || self.settings.vim_mode && self.vim.mode != mojipad_core::vim::Mode::Insert {
            return false;
        }
        let Some(d) = self.docs.get(self.active) else { return false };
        if d.kind != Kind::Markdown || d.readonly.is_some() || d.view == View::Preview || !d.editor.focus_handle(cx).is_focused(window) {
            return false;
        }
        let editor = d.editor.clone();
        let (line, col, line_start) = {
            let ed = editor.read(cx);
            let r = ed.selected_range();
            if !r.is_empty() || ed.selections().len() > 1 {
                return false;
            }
            let text = ed.text().to_string();
            let start = text[..r.start].rfind('\n').map_or(0, |i| i + 1);
            // Inside a code fence, Enter is plain.
            let fences = text[..start].lines().filter(|l| l.trim_start().starts_with("```") || l.trim_start().starts_with("~~~")).count();
            if fences % 2 == 1 {
                return false;
            }
            let end = text[r.start..].find('\n').map_or(text.len(), |i| r.start + i);
            (text[start..end].to_string(), r.start - start, start)
        };
        let Some(act) = format::markdown_enter(&line, col) else { return false };
        cx.stop_propagation();
        editor.update(cx, |e, cx| match act {
            MdEnter::Insert(s) => e.replace(&s, window, cx),
            MdEnter::EndList(len) => {
                e.set_selected_range(line_start..line_start + len, cx);
                e.replace("", window, cx);
            }
        });
        true
    }
}

fn centered(msg: &str, cx: &App) -> AnyElement {
    div().size_full().flex().items_center().justify_center().p_6().text_sm().text_color(cx.theme().muted_foreground).child(msg.to_string()).into_any_element()
}

/// The indent the text already uses (two spaces if none).
fn detect_indent(text: &str) -> String {
    for line in text.lines().skip(1).take(200) {
        if line.starts_with('\t') {
            return "\t".into();
        }
        let n = line.len() - line.trim_start_matches(' ').len();
        if n > 0 && !line.trim().is_empty() {
            return " ".repeat(n.min(8));
        }
    }
    "  ".into()
}

// Tests.
impl Workspace {
    /// "edit", "split" or "preview" for the active tab.
    pub fn active_view(&self) -> &'static str {
        match self.docs.get(self.active).map(|d| d.view) {
            Some(View::Split) => "split",
            Some(View::Preview) => "preview",
            _ => "edit",
        }
    }

    /// The active mind map as a Markdown outline.
    pub fn mind_map_outline(&self) -> Option<String> {
        match self.docs.get(self.active)?.panel.as_ref()? {
            super::folder::Panel::MindMap(m) => m.sheets.get(m.sheet).map(|s| s.root.outline()),
            _ => None,
        }
    }
}
