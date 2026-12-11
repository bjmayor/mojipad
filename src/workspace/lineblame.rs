//! The status bar names who last changed the line under the cursor, when,
//! and why (the commit's summary); a click shows the commit.

use std::rc::Rc;

use gpui_kit::component::{
    ActiveTheme as _, Sizable as _,
    button::{Button, ButtonVariants as _},
};
use gpui_kit::*;
use mojipad_core::file::DiskStamp;
use mojipad_core::scm::{BlameLine, Repo};

use super::{Doc, Workspace};
use crate::i18n::tr;

/// Files bigger than this aren't blamed as you move.
const MAX_BYTES: usize = 2 << 20;

#[derive(Default)]
pub(super) struct LineBlame {
    /// The saved file the lines are for.
    stamp: Option<DiskStamp>,
    repo: Option<Repo>,
    lines: Rc<Vec<BlameLine>>,
    loading: bool,
}

/// "3 天前", "just now" …
pub(super) fn ago(t: i64) -> String {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
    let s = (now - t).max(0);
    let (n, zh, en) = match s {
        0..60 => return tr("刚刚", "just now").into(),
        60..3600 => (s / 60, "分钟前", "min ago"),
        3600..86_400 => (s / 3600, "小时前", "h ago"),
        86_400..2_592_000 => (s / 86_400, "天前", "days ago"),
        2_592_000..31_536_000 => (s / 2_592_000, "个月前", "months ago"),
        _ => (s / 31_536_000, "年前", "years ago"),
    };
    if crate::i18n::is_zh() { format!("{n} {zh}") } else { format!("{n} {en}") }
}

impl Workspace {
    /// Blame the active file (in the background) when it was opened or saved.
    pub(super) fn ensure_line_blame(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.docs.get(self.active).and_then(|d| d.path.clone()) else { return };
        if self.remote_root_contains(&path) {
            return;
        }
        let Some(d) = self.docs.get_mut(self.active) else { return };
        if d.panel.is_some() || d.dirty || d.editor.read(cx).text().len() > MAX_BYTES {
            return;
        }
        let b = d.line_blame.get_or_insert_with(Default::default);
        if b.loading || (b.stamp.is_some() && b.stamp == d.stamp) {
            return;
        }
        b.loading = true;
        b.stamp = d.stamp;
        let id = d.id;
        let task = cx.background_executor().spawn(async move {
            let repo = Repo::of(&path)?;
            let lines = repo.blame(&path).ok()?;
            Some((repo, lines))
        });
        cx.spawn(async move |this, cx| {
            let r = task.await;
            let _ = this.update(cx, |w, cx| {
                let Some(b) = w.docs.iter_mut().find(|d| d.id == id).and_then(|d| d.line_blame.as_mut()) else { return };
                b.loading = false;
                if let Some((repo, lines)) = r {
                    b.repo = Some(repo);
                    b.lines = Rc::new(lines);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn remote_root_contains(&self, path: &std::path::Path) -> bool {
        self.remote_of(path).is_some()
    }

    /// The status bar item for line `line` (0-based) of `doc`.
    pub(super) fn status_blame(&self, doc: &Doc, line: usize, cx: &mut Context<Self>) -> Option<AnyElement> {
        let b = doc.line_blame.as_ref()?;
        if doc.dirty || b.stamp != doc.stamp {
            return None;
        }
        let l = b.lines.get(line)?;
        let repo = b.repo.clone()?;
        let label = if l.rev.is_empty() || l.id.chars().all(|c| c == '0') {
            tr("这一行还没提交", "Not committed yet").to_string()
        } else {
            let when = l.time.map(ago).unwrap_or_default();
            let mut summary: String = l.summary.chars().take(48).collect();
            if l.summary.chars().count() > 48 {
                summary.push('…');
            }
            format!("{}, {when} · {summary}", l.author)
        };
        let id = l.id.clone();
        let committed = !(l.rev.is_empty() || l.id.chars().all(|c| c == '0'));
        Some(
            Button::new("line-blame")
                .ghost()
                .xsmall()
                .label(label)
                .text_color(cx.theme().muted_foreground)
                .tooltip(tr("这一行最后是谁改的；点一下看那次提交", "Who last changed this line; click for the commit"))
                .on_click(cx.listener(move |this, _, window, cx| {
                    if committed {
                        this.open_commit(repo.clone(), id.clone(), window, cx);
                    }
                }))
                .into_any_element(),
        )
    }

    /// The status bar's blame text (tests).
    pub fn status_blame_text(&self, cx: &App) -> Option<String> {
        let d = self.docs.get(self.active)?;
        let b = d.line_blame.as_ref()?;
        let line = d.editor.read(cx).cursor_position().line as usize;
        let l = b.lines.get(line)?;
        Some(format!("{} · {}", l.author, l.summary))
    }
}

#[cfg(test)]
mod tests {
    use super::ago;

    #[test]
    fn times_ago() {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64;
        assert!(ago(now - 3 * 86_400).starts_with('3'));
        assert!(ago(now - 7200).starts_with('2'));
    }
}
