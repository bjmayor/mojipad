//! The start page: shown over an empty, untitled editor in a window with
//! no folder. Typing still goes straight into the editor.

use gpui_kit::component::{
    ActiveTheme as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::Workspace;
use crate::actions::{NewWindow, OpenFile, OpenFolder, ToggleTerminal};
use crate::i18n::tr;

impl Workspace {
    /// Whether the active tab is the empty page a new window starts with.
    pub fn shows_start(&self, cx: &App) -> bool {
        let Some(d) = self.docs.get(self.active) else { return false };
        self.sidebar.root.is_none() && self.docs.len() == 1 && d.path.is_none() && !d.dirty && d.panel.is_none() && d.compare.is_none() && d.editor.read(cx).text().len() == 0
    }

    pub(super) fn render_start(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let action = |id: &'static str, label: &'static str, key: &'static str, act: Box<dyn Action>| {
            h_flex()
                .id(id)
                .w_full()
                .px_2()
                .py_1()
                .rounded(px(6.))
                .gap_2()
                .text_sm()
                .hover(|s| s.bg(theme.list_hover))
                .child(div().flex_1().text_color(theme.foreground).child(label))
                .child(div().text_xs().text_color(theme.muted_foreground).child(key))
                .on_click(move |_, window, cx| window.dispatch_action(act.boxed_clone(), cx))
        };
        let mut recent = v_flex().w_full().gap_0p5();
        let home = dirs::home_dir();
        for (i, p) in self.recent.borrow().paths().iter().filter(|p| p.exists()).take(7).enumerate() {
            let p = p.clone();
            let name = p.file_name().map_or_else(|| p.display().to_string(), |n| n.to_string_lossy().into_owned());
            let dir = p.parent().map(|d| match home.as_ref().and_then(|h| d.strip_prefix(h).ok()) {
                Some(rel) => format!("~/{}", rel.display()),
                None => d.display().to_string(),
            });
            let icon = if p.is_dir() {
                gpui_kit::component::Icon::new(gpui_kit::component::IconName::Folder).xsmall().text_color(Hsla::from(rgb(super::icons::FOLDER))).into_any_element()
            } else {
                super::icons::file_badge(&name, theme.is_dark())
            };
            recent = recent.child(
                h_flex()
                    .id(("start-recent", i))
                    .w_full()
                    .px_2()
                    .py_1()
                    .rounded(px(6.))
                    .gap_2()
                    .text_sm()
                    .hover(|s| s.bg(theme.list_hover))
                    .child(icon)
                    .child(div().flex_shrink_0().child(name))
                    .child(div().flex_1().min_w_0().overflow_hidden().whitespace_nowrap().text_xs().text_color(theme.muted_foreground).children(dir))
                    .on_click(cx.listener(move |this, _, window, cx| this.open_path(p.clone(), window, cx))),
            );
        }
        let has_recent = !self.recent.borrow().paths().is_empty();
        div()
            .absolute()
            .top(relative(0.18))
            .left_0()
            .right_0()
            .flex()
            .justify_center()
            .child(
                v_flex()
                    .w(px(440.))
                    .p_5()
                    .gap_4()
                    .rounded(px(12.))
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.background.opacity(0.92))
                    .shadow_md()
                    .child(
                        v_flex()
                            .gap_1()
                            .child(div().text_xl().font_weight(FontWeight::SEMIBOLD).child("Mojipad"))
                            .child(div().text_sm().text_color(theme.muted_foreground).child(tr("直接开始输入，或者：", "Start typing, or:"))),
                    )
                    .child(
                        v_flex()
                            .gap_0p5()
                            .child(action("start-folder", tr("打开文件夹…", "Open Folder…"), if cfg!(target_os = "macos") { "⇧⌘O" } else { "Ctrl+Shift+O" }, Box::new(OpenFolder)))
                            .child(action("start-file", tr("打开文件…", "Open File…"), if cfg!(target_os = "macos") { "⌘O" } else { "Ctrl+O" }, Box::new(OpenFile)))
                            .child(action("start-terminal", tr("终端（跑 Claude Code / Codex）", "Terminal (Claude Code, Codex …)"), if cfg!(target_os = "macos") { "⌃`" } else { "Ctrl+`" }, Box::new(ToggleTerminal)))
                            .child(action("start-window", tr("新建窗口", "New Window"), if cfg!(target_os = "macos") { "⇧⌘N" } else { "Ctrl+Shift+N" }, Box::new(NewWindow))),
                    )
                    .when(has_recent, |d| {
                        d.child(v_flex().gap_1().child(div().px_2().text_xs().font_weight(FontWeight::SEMIBOLD).text_color(theme.muted_foreground).child(tr("最近", "Recent"))).child(recent))
                    })
                    .child(
                        Button::new("start-dismiss").ghost().xsmall().label(tr("开始写", "Start Writing")).on_click(cx.listener(|this, _, window, cx| {
                            if let Some(d) = this.docs.get(this.active) {
                                let f = d.editor.focus_handle(cx);
                                window.focus(&f, cx);
                            }
                        })),
                    ),
            )
            .into_any_element()
    }
}
