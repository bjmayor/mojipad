//! After an edit, the AI predicts the next one elsewhere in the file: a
//! bar names it, Tab goes there (selecting it), Tab again makes it, Esc
//! or typing drops it.

use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use gpui_kit::component::{ActiveTheme as _, WindowExt as _, h_flex, notification::Notification};
use gpui_kit::*;
use mojipad_core::ai::{self, NextEdit};

use super::Workspace;
use crate::i18n::tr;

/// The pause after typing before asking.
const PAUSE: Duration = Duration::from_millis(900);
/// Bigger documents aren't sent.
const MAX_TEXT: usize = 400_000;

#[derive(Default)]
pub(super) struct State {
    /// The text the last edit is measured from: (doc, text).
    base: Option<(u64, String)>,
    shown: Option<Shown>,
    task: Option<Task<()>>,
    /// Our own edit (applying a prediction) isn't the user's.
    applying: bool,
}

struct Shown {
    doc: u64,
    edit: NextEdit,
    /// Where `old` is, once Tab went there.
    selected: Option<Range<usize>>,
}

/// Where `old` is on line `line` (1-based) of `text`, or a few lines around.
fn locate(text: &str, line: usize, old: &str) -> Option<Range<usize>> {
    let starts: Vec<usize> = std::iter::once(0).chain(text.match_indices('\n').map(|(i, _)| i + 1)).collect();
    for d in [0i64, -1, 1, -2, 2, -3, 3] {
        let l = line as i64 - 1 + d;
        if l < 0 || l as usize >= starts.len() {
            continue;
        }
        let a = starts[l as usize];
        let b = starts.get(l as usize + 1).copied().unwrap_or(text.len());
        if let Some(i) = text[a..b].find(old) {
            return Some(a + i..a + i + old.len());
        }
    }
    // Several lines: anywhere from that line on.
    let a = starts.get(line.saturating_sub(4)).copied().unwrap_or(0);
    text[a..].find(old).map(|i| a + i..a + i + old.len())
}

impl Workspace {
    /// AI → Predict Next Edit.
    pub(super) fn toggle_next_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settings.ai.next_edit = !self.settings.ai.next_edit;
        if self.settings.ai.next_edit && self.ai_completion_endpoint().is_none() {
            self.settings.ai.next_edit = false;
            window.push_notification(
                Notification::info(tr(
                    "预测下一处修改还没设置好：在 设置 → AI 里选好补全用的服务商，并给它填上 API Key（Ollama 不需要）。",
                    "Predict Next Edit isn't set up: in Settings → AI, pick the provider for suggestions and add its API key (Ollama needs none).",
                )),
                cx,
            );
            self.open_ai_settings(window, cx);
            return;
        }
        self.next.shown = None;
        self.next.base = None;
        let msg = if self.settings.ai.next_edit {
            tr("已打开预测下一处修改：改完一处停一下，AI 会指出接下来要改的地方，按 Tab 跳过去，再按 Tab 改好。每次预测都会用你的 API Key 发一次请求。", "Predict Next Edit is on: after an edit, pause and the AI points at the next place to change; Tab goes there, Tab again makes the change. Each prediction is one request on your API key.")
        } else {
            tr("已关闭预测下一处修改。", "Predict Next Edit is off.")
        };
        window.push_notification(Notification::info(msg), cx);
        self.schedule_persist(cx);
        cx.notify();
    }

    /// The active document changed (or another one became active): what
    /// the next edit is measured from.
    pub(super) fn next_edit_tab_changed(&mut self, cx: &App) {
        if !self.settings.ai.next_edit {
            return;
        }
        let Some(d) = self.docs.get(self.active).filter(|d| d.panel.is_none() && d.compare.is_none()) else { return };
        if self.next.base.as_ref().is_some_and(|(id, _)| *id == d.id) {
            return;
        }
        let text = d.editor.read(cx).text().to_string();
        self.next.base = (text.len() <= MAX_TEXT).then_some((d.id, text));
        self.next.shown = None;
    }

    /// The user typed in `id`: drop what's shown, ask again after a pause.
    pub(super) fn next_edit_changed(&mut self, id: u64, cx: &mut Context<Self>) {
        if !self.settings.ai.next_edit || self.next.applying {
            return;
        }
        if self.next.shown.as_ref().is_some_and(|s| s.doc == id) {
            self.next.shown = None;
        }
        if self.next.base.as_ref().is_none_or(|(d, _)| *d != id) {
            return;
        }
        self.next.task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PAUSE).await;
            let Ok(Some((ep, name, text, changed, version))) = this.update(cx, |w, cx| {
                let d = w.docs.iter().find(|d| d.id == id)?;
                let text = d.editor.read(cx).text().to_string();
                let (_, base) = w.next.base.replace((id, text.clone()))?;
                let changed = ai::edit_region(&base, &text)?;
                // A paste of a whole file isn't an edit to follow up on.
                if changed.1.len() + changed.2.len() > 4000 {
                    return None;
                }
                let name = d.path.as_ref().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                Some((w.ai_completion_endpoint()?, name, text, changed, d.version))
            }) else {
                return;
            };
            let cancel = Arc::new(AtomicBool::new(false));
            let r = cx.background_executor().spawn(async move { ai::next_edit(&ep, &name, &text, &changed, &cancel) }).await;
            let _ = this.update(cx, |w, cx| {
                // Only if nothing changed meanwhile.
                let current = w.docs.iter().find(|d| d.id == id).is_some_and(|d| d.version == version);
                if let (Ok(Some(edit)), true) = (r, current) {
                    w.next.shown = Some(Shown { doc: id, edit, selected: None });
                    cx.notify();
                }
            });
        }));
    }

    /// Tab: go to the predicted edit, then make it. Esc: drop it.
    pub(super) fn next_edit_intercept(&mut self, ev: &KeystrokeEvent, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(shown) = self.next.shown.as_ref() else { return false };
        let Some(ix) = self.docs.iter().position(|d| d.id == shown.doc) else { return false };
        if ix != self.active || !self.docs[ix].editor.focus_handle(cx).is_focused(window) {
            return false;
        }
        // A grey suggestion at the cursor: Tab takes that.
        let ed = self.docs[ix].editor.read(cx);
        let (cursor, rope) = (ed.cursor(), ed.text().clone());
        let ghost = self.docs[ix].ai_shown.lock().ok().and_then(|s| s.clone()).and_then(|s| {
            s.follow(cursor, &|a, b| (a <= b && b <= rope.len() && rope.is_char_boundary(a) && rope.is_char_boundary(b)).then(|| rope.slice(a..b).to_string()))
        });
        if ghost.is_some_and(|g| !g.is_empty()) && ev.keystroke.key == "tab" {
            return false;
        }
        let k = &ev.keystroke;
        let plain = !k.modifiers.control && !k.modifiers.alt && !k.modifiers.shift && !k.modifiers.platform;
        match (k.key.as_str(), plain) {
            ("escape", _) => {
                self.next.shown = None;
            }
            ("tab", true) => self.next_edit_step(ix, window, cx),
            _ => return false,
        }
        cx.stop_propagation();
        cx.notify();
        true
    }

    fn next_edit_step(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let editor = self.docs[ix].editor.clone();
        let Some(shown) = self.next.shown.as_mut() else { return };
        let text = editor.read(cx).text().to_string();
        match shown.selected.clone() {
            // At it (and still selected): make the change.
            Some(r) if editor.read(cx).selected_range() == r && text.get(r.clone()) == Some(shown.edit.old.as_str()) => {
                let new = shown.edit.new.clone();
                self.next.shown = None;
                self.next.applying = true;
                editor.update(cx, |e, cx| e.replace(new, window, cx));
                self.next.applying = false;
                // The next prediction follows from this edit too.
                let id = self.docs[ix].id;
                self.next_edit_changed_after_apply(id, &text, cx);
            }
            _ => match locate(&text, shown.edit.line, &shown.edit.old) {
                Some(r) => {
                    shown.selected = Some(r.clone());
                    editor.update(cx, |e, cx| e.set_selected_range(r, cx));
                }
                None => self.next.shown = None,
            },
        }
    }

    /// After applying: measure the next edit from before it, and ask again.
    fn next_edit_changed_after_apply(&mut self, id: u64, before: &str, cx: &mut Context<Self>) {
        self.next.base = Some((id, before.to_string()));
        self.next_edit_changed(id, cx);
    }

    /// The bar above the editor naming the predicted edit.
    pub(super) fn render_next_edit(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let shown = self.next.shown.as_ref()?;
        let d = self.docs.get(self.active).filter(|d| d.id == shown.doc)?;
        let _ = d;
        let theme = cx.theme().clone();
        let short = |s: &str| {
            let one: String = s.replace('\n', "⏎");
            if one.chars().count() > 60 { format!("{}…", one.chars().take(60).collect::<String>()) } else { one }
        };
        let action = if shown.selected.is_some() { tr("Tab 改好", "Tab to change") } else { tr("Tab 跳过去", "Tab to go there") };
        Some(
            h_flex()
                .px_3()
                .py_0p5()
                .gap_2()
                .text_xs()
                .bg(theme.accent)
                .child(div().text_color(theme.muted_foreground).child(format!("{} {}", tr("下一处：第", "Next edit: line"), shown.edit.line) + tr(" 行", "")))
                .child(div().font_family(theme.mono_font_family.clone()).text_color(theme.danger).line_through().child(short(&shown.edit.old)))
                .child(div().child("→"))
                .child(div().font_family(theme.mono_font_family.clone()).text_color(theme.success).child(short(&shown.edit.new)))
                .child(div().flex_1())
                .child(div().text_color(theme.muted_foreground).child(format!("{action} · {}", tr("Esc 忽略", "Esc to dismiss"))))
                .into_any_element(),
        )
    }

    /// What the bar says (tests): (line, old, new, gone there).
    pub fn next_edit_shown(&self) -> Option<(usize, String, String, bool)> {
        self.next.shown.as_ref().map(|s| (s.edit.line, s.edit.old.clone(), s.edit.new.clone(), s.selected.is_some()))
    }
}

#[cfg(test)]
mod tests {
    use super::locate;

    #[test]
    fn finding_the_edit() {
        let t = "fn f(a: u32) {\n    g(a);\n    h(user_id);\n}\n";
        let r = locate(t, 3, "user_id").unwrap();
        assert_eq!(&t[r], "user_id");
        assert_eq!(locate(t, 2, "user_id").map(|r| &t[r]), Some("user_id"), "a line off is fine");
        assert!(locate(t, 1, "nowhere").is_none());
    }
}
