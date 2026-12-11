//! Binary files (and any file, on request): offset, sixteen bytes in hex,
//! the same bytes as text. Read in place, any size.

use std::cell::Cell;
use std::fs::File;
use std::path::PathBuf;
use std::rc::Rc;

use gpui_kit::component::{
    ActiveTheme as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Copy, SelectAll},
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::Workspace;
use super::folder::Panel;
use crate::i18n::tr;

const WIDTH: u64 = 16;
const SCROLLBAR_W: f32 = 12.0;
/// Most bytes one copy takes.
const COPY_CAP: u64 = 4 << 20;

pub(super) struct HexView {
    pub path: PathBuf,
    file: File,
    len: u64,
    /// First row on screen (rows of 16 bytes).
    top: u64,
    frac: f32,
    /// Selected rows (anchor, head).
    sel: Option<(u64, u64)>,
    dragging: bool,
    focus: FocusHandle,
    bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
}

impl HexView {
    fn rows(&self) -> u64 {
        self.len.div_ceil(WIDTH).max(1)
    }

    fn row_h(font: f32) -> f32 {
        (font * 1.45).round()
    }

    fn visible(&self, row_h: f32) -> u64 {
        let h = self.bounds.get().map_or(800.0, |b| f32::from(b.size.height));
        ((h / row_h).ceil() as u64).max(1)
    }

    fn max_top(&self, row_h: f32) -> u64 {
        self.rows().saturating_sub(self.visible(row_h).saturating_sub(1).max(1))
    }

    fn scroll_rows(&mut self, n: i64, row_h: f32) {
        let max = self.max_top(row_h) as i64;
        self.top = (self.top as i64 + n).clamp(0, max.max(0)) as u64;
    }

    fn read(&self, at: u64, n: usize) -> Vec<u8> {
        let mut buf = vec![0u8; n.min(self.len.saturating_sub(at) as usize)];
        let got = read_at(&self.file, &mut buf, at).unwrap_or(0);
        buf.truncate(got);
        buf
    }
}

#[cfg(unix)]
fn read_at(f: &File, buf: &mut [u8], at: u64) -> std::io::Result<usize> {
    use std::os::unix::fs::FileExt;
    f.read_at(buf, at)
}

#[cfg(windows)]
fn read_at(f: &File, buf: &mut [u8], at: u64) -> std::io::Result<usize> {
    use std::os::windows::fs::FileExt;
    f.seek_read(buf, at)
}

/// One row as text: `00000010  48 65 6c 6c 6f …  Hello…`.
pub fn dump_row(offset: u64, bytes: &[u8]) -> String {
    let mut hex = String::with_capacity(50);
    for i in 0..WIDTH as usize {
        if i == 8 {
            hex.push(' ');
        }
        match bytes.get(i) {
            Some(b) => hex.push_str(&format!("{b:02x} ")),
            None => hex.push_str("   "),
        }
    }
    let text: String = bytes.iter().map(|&b| if (0x20..0x7f).contains(&b) { b as char } else { '.' }).collect();
    format!("{offset:08x}  {hex} {text}")
}

/// Whether a file looks binary (from its first 64 KB).
pub(super) fn looks_binary(path: &std::path::Path) -> bool {
    let Ok(f) = File::open(path) else { return false };
    let mut buf = vec![0u8; 64 << 10];
    let n = read_at(&f, &mut buf, 0).unwrap_or(0);
    n > 0 && mojipad_core::encoding::decode_auto(&buf[..n], None).binary
}

impl Workspace {
    /// Open `path` in the hex view.
    pub(super) fn open_hex(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(ix) = self.docs.iter().position(|d| matches!(&d.panel, Some(Panel::Hex(v)) if v.path == path)) {
            self.activate(ix, window, cx);
            return;
        }
        let file = match File::open(&path) {
            Ok(f) => f,
            Err(e) => {
                self.notify_error(format!("{}{}: {e}", tr("无法打开 ", "Can't open "), path.display()), window, cx);
                return;
            }
        };
        let len = file.metadata().map_or(0, |m| m.len());
        let title = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let view = HexView { path: path.clone(), file, len, top: 0, frac: 0.0, sel: None, dragging: false, focus: cx.focus_handle(), bounds: Default::default() };
        let focus = view.focus.clone();
        self.add_recent(&path, cx);
        let pristine = self.docs.len() == 1 && {
            let d = &self.docs[0];
            d.path.is_none() && !d.dirty && d.panel.is_none() && d.editor.read(cx).text().len() == 0
        };
        self.panel_tab(title, Panel::Hex(Box::new(view)), window, cx);
        if pristine {
            self.docs.remove(0);
            self.active = self.docs.len() - 1;
        }
        window.defer(cx, move |window, cx| focus.focus(window, cx));
        self.schedule_persist(cx);
    }

    /// View → View as Hex: the active file.
    pub(super) fn view_as_hex(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let path = self.docs.get(self.active).and_then(|d| d.path.clone().or_else(|| match &d.panel {
            Some(Panel::Big(v)) => Some(v.file.path.clone()),
            _ => None,
        }));
        match path {
            Some(p) => self.open_hex(p, window, cx),
            None => self.notify_error(tr("先保存文件，才能用十六进制查看。", "Save the file first to view it as hex."), window, cx),
        }
    }

    fn hex(&mut self, id: u64) -> Option<&mut HexView> {
        let ix = self.doc_ix(id)?;
        match self.docs[ix].panel.as_mut()? {
            Panel::Hex(v) => Some(v),
            _ => None,
        }
    }

    pub(super) fn active_hex(&self) -> Option<u64> {
        let d = self.docs.get(self.active)?;
        matches!(d.panel, Some(Panel::Hex(_))).then_some(d.id)
    }

    fn hex_row_h(&self) -> f32 {
        HexView::row_h(self.settings.font_size)
    }

    /// Go to a byte offset (`0x1f00` or decimal).
    pub(super) fn hex_go_to(&mut self, id: u64, q: &str, cx: &mut Context<Self>) -> bool {
        let q = q.trim().replace(['_', ','], "");
        let off = match q.strip_prefix("0x").or_else(|| q.strip_prefix("0X")) {
            Some(h) => u64::from_str_radix(h, 16).ok(),
            None => q.parse::<u64>().ok(),
        };
        let row_h = self.hex_row_h();
        let Some(off) = off else { return false };
        let Some(v) = self.hex(id) else { return false };
        let row = (off / WIDTH).min(v.rows() - 1);
        v.top = row.saturating_sub(v.visible(row_h) / 3);
        v.scroll_rows(0, row_h);
        v.sel = Some((row, row));
        cx.notify();
        true
    }

    fn hex_copy(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(v) = self.hex(id) else { return };
        let Some((a, b)) = v.sel else { return };
        let (a, b) = (a.min(b), a.max(b));
        if (b - a + 1) * WIDTH > COPY_CAP {
            self.notify_error(tr("选中的内容超过 4 MB，太多了，没有复制。", "The selection is over 4 MB: too much to copy."), window, cx);
            return;
        }
        let bytes = v.read(a * WIDTH, ((b - a + 1) * WIDTH) as usize);
        let text: Vec<String> = bytes.chunks(WIDTH as usize).enumerate().map(|(i, c)| dump_row((a + i as u64) * WIDTH, c)).collect();
        cx.write_to_clipboard(ClipboardItem::new_string(text.join("\n")));
    }

    fn hex_to_editor(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ix) = self.doc_ix(id) else { return };
        let Some(Panel::Hex(v)) = self.docs[ix].panel.as_ref() else { return };
        let path = v.path.clone();
        self.docs.remove(ix);
        self.active = self.active.min(self.docs.len().saturating_sub(1));
        self.open_path_with(path, true, window, cx);
    }

    fn hex_row_at(v: &HexView, y: Pixels, row_h: f32) -> Option<u64> {
        let b = v.bounds.get()?;
        let dy = f32::from(y - b.origin.y) + v.frac;
        Some((v.top + (dy.max(0.0) / row_h) as u64).min(v.rows() - 1))
    }

    pub(super) fn render_hex(&self, id: u64, v: &HexView, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let font = self.settings.font_size;
        let row_h = HexView::row_h(font);
        let mono = theme.mono_font_family.clone();
        let number_color = super::line_number_colors(cx).0;
        let size = if v.len >= 1 << 20 { format!("{:.1} MB", v.len as f64 / (1u64 << 20) as f64) } else { format!("{} {}", v.len, tr("字节", "bytes")) };
        let header = h_flex()
            .px_3()
            .py_1()
            .gap_2()
            .items_center()
            .border_b_1()
            .border_color(theme.border)
            .child(div().text_xs().text_color(theme.muted_foreground).child(format!("{size} · {}", tr("十六进制查看，只读 · 跳转到偏移：⌃G", "hex view, read-only · go to offset: ⌃G"))))
            .child(div().flex_1())
            .when(v.len <= super::MAX_FILE_BYTES, |d| {
                d.child(Button::new("hex-text").xsmall().ghost().label(tr("以文本打开", "Open as Text")).on_click(cx.listener(move |this, _, w, cx| this.hex_to_editor(id, w, cx))))
            });

        let n = v.visible(row_h) as usize + 1;
        let bytes = v.read(v.top * WIDTH, n * WIDTH as usize);
        let (sel_a, sel_b) = v.sel.map_or((u64::MAX, 0), |(a, b)| (a.min(b), a.max(b)));
        let mut list = gpui_kit::component::v_flex().absolute().left_0().right(px(SCROLLBAR_W)).top(px(-v.frac)).font_family(mono).text_size(px(font));
        for (i, chunk) in bytes.chunks(WIDTH as usize).enumerate() {
            let row = v.top + i as u64;
            let line = dump_row(row * WIDTH, chunk);
            let (off, rest) = line.split_at(8);
            let selected = row >= sel_a && row <= sel_b;
            list = list.child(
                h_flex()
                    .h(px(row_h))
                    .px_3()
                    .when(selected, |d| d.bg(theme.selection))
                    .child(div().text_color(number_color).child(off.to_string()))
                    .child(div().whitespace_nowrap().child(rest.to_string())),
            );
        }

        let max = v.max_top(row_h).max(1);
        let bounds = v.bounds.clone();
        let h_px = bounds.get().map_or(600.0, |b| f32::from(b.size.height));
        let thumb_h = (h_px * v.visible(row_h) as f32 / v.rows() as f32).clamp(24.0, h_px.max(24.0));
        let thumb_y = (h_px - thumb_h) * (v.top as f32 / max as f32).clamp(0.0, 1.0);
        let b2 = bounds.clone();
        div()
            .id(("hex", id))
            .size_full()
            .flex()
            .flex_col()
            .child(header)
            .child(
                div()
                    .id(("hex-body", id))
                    .relative()
                    .flex_1()
                    .overflow_hidden()
                    .track_focus(&v.focus)
                    .key_context("HexView")
                    .child(canvas(move |b, _, _| b2.set(Some(b)), |_, _, _, _| {}).absolute().size_full())
                    .child(list)
                    .child(
                        div()
                            .absolute()
                            .top_0()
                            .bottom_0()
                            .right_0()
                            .w(px(SCROLLBAR_W))
                            .child(div().absolute().left(px(3.)).w(px(SCROLLBAR_W - 6.)).top(px(thumb_y)).h(px(thumb_h)).rounded(px(3.)).bg(theme.muted_foreground.opacity(0.4))),
                    )
                    .on_scroll(cx.listener(move |this, ev: &ScrollEvent, window, cx| {
                        let row_h = this.hex_row_h();
                        let d = ev.delta.pixel_delta(window.line_height());
                        let Some(v) = this.hex(id) else { return };
                        let y = v.frac - f32::from(d.y);
                        let whole = (y / row_h).floor();
                        v.frac = y - whole * row_h;
                        v.scroll_rows(whole as i64, row_h);
                        if v.top == 0 && whole < 0.0 {
                            v.frac = v.frac.max(0.0);
                        }
                        cx.notify();
                    }))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                            let row_h = this.hex_row_h();
                            let Some(v) = this.hex(id) else { return };
                            window.focus(&v.focus, cx);
                            let Some(row) = Self::hex_row_at(v, ev.position.y, row_h) else { return };
                            v.sel = match v.sel {
                                Some((a, _)) if ev.modifiers.shift => Some((a, row)),
                                _ => Some((row, row)),
                            };
                            v.dragging = true;
                            cx.notify();
                        }),
                    )
                    .on_mouse_move(cx.listener(move |this, ev: &MouseMoveEvent, _, cx| {
                        let row_h = this.hex_row_h();
                        let Some(v) = this.hex(id) else { return };
                        if ev.pressed_button != Some(MouseButton::Left) {
                            v.dragging = false;
                            return;
                        }
                        if v.dragging
                            && let Some(row) = Self::hex_row_at(v, ev.position.y, row_h)
                            && let Some((a, _)) = v.sel
                        {
                            v.sel = Some((a, row));
                            cx.notify();
                        }
                    }))
                    .on_action(cx.listener(move |this, _: &Copy, window, cx| this.hex_copy(id, window, cx)))
                    .on_action(cx.listener(move |this, _: &SelectAll, _, cx| {
                        if let Some(v) = this.hex(id) {
                            v.sel = Some((0, v.rows() - 1));
                        }
                        cx.notify();
                    }))
                    .on_key_down(cx.listener(move |this, ev: &KeyDownEvent, window, cx| {
                        let row_h = this.hex_row_h();
                        let k = &ev.keystroke;
                        let cmd = k.modifiers.secondary(cx);
                        if cmd && k.key == "c" {
                            this.hex_copy(id, window, cx);
                            return;
                        }
                        let Some(v) = this.hex(id) else { return };
                        let page = v.visible(row_h).saturating_sub(1).max(1) as i64;
                        match k.key.as_str() {
                            "up" if cmd => v.scroll_rows(i64::MIN / 2, row_h),
                            "down" if cmd => v.scroll_rows(i64::MAX / 2, row_h),
                            "up" => v.scroll_rows(-1, row_h),
                            "down" => v.scroll_rows(1, row_h),
                            "pageup" => v.scroll_rows(-page, row_h),
                            "pagedown" | "space" => v.scroll_rows(page, row_h),
                            "home" => v.scroll_rows(i64::MIN / 2, row_h),
                            "end" => v.scroll_rows(i64::MAX / 2, row_h),
                            "escape" => v.sel = None,
                            _ => return,
                        }
                        v.frac = 0.0;
                        cx.stop_propagation();
                        cx.notify();
                    })),
            )
            .into_any_element()
    }
}

/// For tests.
impl Workspace {
    /// The active hex view's rows on screen.
    pub fn hex_view_rows(&self, n: usize) -> Vec<String> {
        let Some(id) = self.active_hex() else { return Vec::new() };
        let Some(ix) = self.doc_ix(id) else { return Vec::new() };
        let Some(Panel::Hex(v)) = self.docs[ix].panel.as_ref() else { return Vec::new() };
        v.read(v.top * WIDTH, n * WIDTH as usize).chunks(WIDTH as usize).enumerate().map(|(i, c)| dump_row((v.top + i as u64) * WIDTH, c)).collect()
    }

    pub fn hex_view_go_to(&mut self, q: &str, cx: &mut Context<Self>) -> bool {
        let Some(id) = self.active_hex() else { return false };
        self.hex_go_to(id, q, cx)
    }

    pub fn hex_view_copy(&mut self, a: u64, b: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.active_hex() else { return };
        if let Some(v) = self.hex(id) {
            v.sel = Some((a, b));
        }
        self.hex_copy(id, window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::dump_row;

    #[test]
    fn rows_dump() {
        assert_eq!(dump_row(0x10, b"Hello, world!\n\x00\xff"), "00000010  48 65 6c 6c 6f 2c 20 77  6f 72 6c 64 21 0a 00 ff  Hello, world!...");
        assert_eq!(dump_row(0, b"ab"), format!("00000000  61 62 {} ab", " ".repeat(3 * 14 + 1)));
    }
}
