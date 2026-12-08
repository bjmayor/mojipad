//! Vim mode (View → Vim Mode): keys go through `mojipad_core::vim` before
//! the editor sees them; its effects are applied to the editor here.

use std::ops::Range;

use gpui_kit::component::{
    ActiveTheme, WindowExt as _,
    h_flex,
    input::{Input, InputEvent, InputState, Position, RangeDecoration, RangeDecorationStyle, Redo, Rope, RopeExt as _, Undo},
    notification::Notification,
};
use gpui_kit::*;
use mojipad_core::vim::{self, Buf, Effect, Ex, Mode};

use super::Workspace;
use crate::i18n::tr;

struct RopeBuf<'a>(&'a Rope);

impl Buf for RopeBuf<'_> {
    fn len(&self) -> usize {
        self.0.len()
    }
    fn line_count(&self) -> usize {
        self.0.lines_len()
    }
    fn line_of(&self, offset: usize) -> usize {
        self.0.offset_to_point(offset.min(self.0.len())).row
    }
    fn line_start(&self, line: usize) -> usize {
        self.0.line_start_offset(line)
    }
    fn line_end(&self, line: usize) -> usize {
        self.0.line_end_offset(line)
    }
    fn char_at(&self, offset: usize) -> Option<char> {
        self.0.char_at(offset)
    }
    fn char_before(&self, offset: usize) -> Option<char> {
        if offset == 0 || offset > self.0.len() {
            return None;
        }
        self.0.char_at(self.0.floor_char_boundary(offset - 1))
    }
    fn slice(&self, range: Range<usize>) -> String {
        self.0.slice(range).to_string()
    }
}

/// The vim meaning of a keystroke, or `None` to leave it to the app
/// (⌘ shortcuts, arrows, Alt-typed characters …).
fn input_for(k: &Keystroke) -> Option<vim::Input> {
    let m = &k.modifiers;
    if m.platform || m.function || m.alt {
        return None;
    }
    if m.control {
        let mut chars = k.key.chars();
        let c = chars.next()?;
        if chars.next().is_some() {
            return None;
        }
        // Elsewhere Ctrl+S, Ctrl+F … are the app's shortcuts.
        let ours = if cfg!(target_os = "macos") { "rdufbc[" } else { "rdu[" };
        return ours.contains(c).then_some(vim::Input::Ctrl(c));
    }
    match k.key.as_str() {
        "escape" => Some(vim::Input::Esc),
        "enter" => Some(vim::Input::Enter),
        "backspace" => Some(vim::Input::Backspace),
        "tab" => Some(vim::Input::Other),
        "space" => Some(vim::Input::Char(' ')),
        "left" | "right" | "up" | "down" | "home" | "end" | "pageup" | "pagedown" | "delete" => None,
        key => {
            let typed = k.key_char.clone().or_else(|| {
                (key.chars().count() == 1).then(|| if m.shift { key.to_uppercase() } else { key.to_string() })
            })?;
            let mut chars = typed.chars();
            let c = chars.next()?;
            chars.next().is_none().then_some(vim::Input::Char(c))
        }
    }
}

impl Workspace {
    pub(super) fn toggle_vim(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settings.vim_mode = !self.settings.vim_mode;
        self.vim.reset();
        let msg = if self.settings.vim_mode {
            tr("已打开 Vim 模式。按 i 输入文字，Esc 回到普通模式。", "Vim mode on. Press i to type, Esc to return to normal mode.")
        } else {
            tr("已关闭 Vim 模式。", "Vim mode off.")
        };
        window.push_notification(Notification::info(msg), cx);
        cx.notify();
    }

    /// Called for every keystroke before key bindings and typing.
    pub(super) fn vim_intercept(&mut self, ev: &KeystrokeEvent, window: &mut Window, cx: &mut Context<Self>) {
        if !self.settings.vim_mode {
            return;
        }
        let Some(doc) = self.docs.get(self.active) else { return };
        if !doc.editor.focus_handle(cx).is_focused(window) {
            return;
        }
        let Some(input) = input_for(&ev.keystroke) else { return };
        if matches!(input, vim::Input::Char('p' | 'P')) && self.vim.mode != Mode::Insert {
            self.vim.sync_clipboard(cx.read_from_clipboard().and_then(|c| c.text()));
        }
        let editor = doc.editor.clone();
        let fx = {
            let ed = editor.read(cx);
            let head = ed.selections().first().map(|(r, rev)| if *rev { r.start } else { r.end }).unwrap_or(0);
            self.vim.key(input, &RopeBuf(ed.text()), head)
        };
        let Some(fx) = fx else { return };
        cx.stop_propagation();
        self.vim_apply(fx, window, cx);
        cx.notify();
    }

    fn vim_apply(&mut self, fx: Vec<Effect>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(doc) = self.docs.get(self.active) else { return };
        let editor = doc.editor.clone();
        let readonly = doc.readonly.is_some();
        for e in fx {
            match e {
                Effect::Move(o) => editor.update(cx, |e, cx| e.set_selected_range(o..o, cx)),
                Effect::Select { range, reversed } => {
                    editor.update(cx, |e, cx| e.set_selected_range_with_direction(range, reversed, cx))
                }
                Effect::Edit { range, text } => {
                    if readonly {
                        self.vim.reset();
                        self.notify_error(tr("文件以只读方式打开，不能修改。", "The file is open read-only."), window, cx);
                        return;
                    }
                    editor.update(cx, |e, cx| {
                        e.set_selected_range(range, cx);
                        e.replace(text, window, cx);
                    });
                }
                Effect::Mode(_) => {}
                Effect::Undo => window.dispatch_action(Box::new(Undo), cx),
                Effect::Redo => window.dispatch_action(Box::new(Redo), cx),
                Effect::Yank(text) => cx.write_to_clipboard(ClipboardItem::new_string(text)),
                Effect::SearchPrompt { .. } => {
                    self.find.regex = true;
                    self.open_find(false, window, cx);
                }
                Effect::SearchNext { forward } => {
                    self.find_step(forward, window, cx);
                    self.collapse_to_start(cx);
                }
                Effect::SearchWord { word, forward } => {
                    self.search_word(&word, window, cx);
                    self.find_step(forward, window, cx);
                    self.collapse_to_start(cx);
                }
                Effect::CommandLine => self.open_cmdline(window, cx),
            }
        }
    }

    /// Normal mode has a caret, not a selection.
    fn collapse_to_start(&self, cx: &mut Context<Self>) {
        if let Some(doc) = self.docs.get(self.active) {
            doc.editor.update(cx, |e, cx| {
                let s = e.selected_range().start;
                e.set_selected_range(s..s, cx);
            });
        }
    }

    /// Keep the block cursor (a box over the character under the caret) in
    /// step; called while rendering.
    pub(super) fn sync_vim_cursor(&mut self, cx: &mut Context<Self>) {
        let show = self.settings.vim_mode && self.vim.mode != Mode::Insert;
        let active = self.active;
        let color = cx.theme().foreground;
        for (i, doc) in self.docs.iter_mut().enumerate() {
            let want: Option<Range<usize>> = if show && i == active {
                let ed = doc.editor.read(cx);
                let head = match self.vim.mode {
                    Mode::Visual | Mode::VisualLine => self.vim.head(),
                    _ => ed.selected_range().start,
                };
                let text = ed.text();
                let c = (head < text.len()).then(|| text.char_at(head)).flatten();
                match c {
                    Some(c) if c != '\n' => Some(head..head + c.len_utf8()),
                    _ => None,
                }
            } else {
                None
            };
            if doc.vim_block_at == want {
                continue;
            }
            doc.vim_block_at = want.clone();
            let decos: Vec<RangeDecoration> = want
                .into_iter()
                .map(|r| RangeDecoration::new(r).with_style(RangeDecorationStyle::Fill).with_color(color.opacity(0.3)))
                .collect();
            match &doc.vim_block {
                Some(c) => c.set(decos, cx),
                None => {
                    let c = doc.editor.update(cx, |e, cx| e.create_range_decorations_collection(decos, cx));
                    doc.vim_block = Some(c);
                }
            }
        }
    }

    /// "NORMAL" etc. for the status bar.
    pub(super) fn vim_status(&self) -> Option<String> {
        if !self.settings.vim_mode {
            return None;
        }
        let mode = match self.vim.mode {
            Mode::Normal => "NORMAL",
            Mode::Insert => "INSERT",
            Mode::Visual => "VISUAL",
            Mode::VisualLine => "V-LINE",
        };
        let keys = self.vim.pending_keys();
        Some(if keys.is_empty() { mode.to_string() } else { format!("{mode}  {keys}") })
    }

    // ---------------------------------------------------------------------
    // `:` command line

    pub(super) fn new_cmdline(window: &mut Window, cx: &mut Context<Self>) -> (Entity<InputState>, Subscription) {
        let input = cx.new(|cx| InputState::new(window, cx));
        let sub = cx.subscribe_in(&input, window, |this, input, ev: &InputEvent, window, cx| {
            if let InputEvent::PressEnter { .. } = ev {
                let cmd = input.read(cx).value().to_string();
                this.close_cmdline(window, cx);
                this.run_ex(&cmd, window, cx);
            }
        });
        (input, sub)
    }

    fn open_cmdline(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.cmdline_open = true;
        self.cmdline.update(cx, |i, cx| {
            i.set_value("", window, cx);
            i.focus(window, cx);
        });
        cx.notify();
    }

    pub(super) fn close_cmdline(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.cmdline_open = false;
        if let Some(doc) = self.docs.get(self.active) {
            let f = doc.editor.focus_handle(cx);
            f.focus(window, cx);
        }
        cx.notify();
    }

    pub(super) fn render_cmdline(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        self.cmdline_open.then(|| {
            h_flex()
                .px_2()
                .py_1()
                .gap_1()
                .border_t_1()
                .border_color(cx.theme().border)
                .font_family(cx.theme().mono_font_family.clone())
                .child(":")
                .child(div().flex_1().child(Input::new(&self.cmdline).appearance(false)))
                .into_any_element()
        })
    }

    pub fn run_ex(&mut self, cmd: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(doc) = self.docs.get(self.active) else { return };
        let id = doc.id;
        match vim::parse_ex(cmd) {
            Ex::Write => self.save(id, false, false, window, cx),
            Ex::WriteQuit => self.save(id, false, true, window, cx),
            Ex::Quit { force: false } => self.close_tab(id, window, cx),
            Ex::Quit { force: true } => self.remove_tab(id, window, cx),
            Ex::NoHighlight => {
                if self.find.open {
                    self.close_find(window, cx);
                }
            }
            Ex::Goto(n) => {
                let editor = doc.editor.clone();
                editor.update(cx, |e, cx| {
                    e.set_cursor_position(Position::new(n.saturating_sub(1) as u32, 0), window, cx)
                });
            }
            Ex::Substitute(s) => {
                if doc.readonly.is_some() {
                    self.notify_error(tr("文件以只读方式打开，不能修改。", "The file is open read-only."), window, cx);
                    return;
                }
                let editor = doc.editor.clone();
                let (range, text) = {
                    let ed = editor.read(cx);
                    let b = RopeBuf(ed.text());
                    let cur_line = b.line_of(ed.selected_range().start);
                    let last = b.line_count() - 1;
                    let (a, z) = if s.whole {
                        (0, last)
                    } else {
                        s.lines.map_or((cur_line, cur_line), |(a, z)| (a.min(last), z.min(last)))
                    };
                    let range = b.line_start(a)..b.line_end(z);
                    (range.clone(), b.slice(range))
                };
                match vim::substitute(&text, &s) {
                    Ok((_, 0)) => {
                        let msg = format!("{}{}", tr("找不到：", "Pattern not found: "), s.pattern);
                        self.notify_error(msg, window, cx);
                    }
                    Ok((new, n)) => {
                        editor.update(cx, |e, cx| {
                            let at = range.start;
                            e.set_selected_range(range, cx);
                            e.replace(new, window, cx);
                            e.set_selected_range(at..at, cx);
                        });
                        let msg = format!("{}{n}{}", tr("已替换 ", "Replaced "), tr(" 处，可以撤销。", " matches (undoable)."));
                        window.push_notification(Notification::success(msg), cx);
                    }
                    Err(e) => self.notify_error(format!("{}{e}", tr("正则有误：", "Invalid regex: ")), window, cx),
                }
            }
            Ex::Unknown(c) => {
                if !c.is_empty() {
                    self.notify_error(format!("{}{c}", tr("不支持的命令：", "Not a supported command: ")), window, cx);
                }
            }
        }
        cx.notify();
    }
}
