//! Source Control → Create Pull Request: title and description drafted
//! from the branch's commits; the branch is pushed and the PR created with
//! the GitHub CLI (the user's own login).

use gpui_kit::component::{
    WindowExt as _,
    button::{Button, ButtonVariants as _},
    checkbox::Checkbox,
    h_flex,
    input::{Input, InputState, Textarea, TextareaState},
    notification::Notification,
    v_flex,
};
use gpui_kit::*;

use super::Workspace;
use crate::i18n::tr;

impl Workspace {
    pub(super) fn open_pr_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(repo) = self.scm_repo() else { return };
        let task = cx.background_executor().spawn(async move {
            if !repo.is_github() {
                return Err(tr("这个仓库没有 GitHub 上的远程仓库。", "This repository has no remote on GitHub.").to_string());
            }
            let state = repo.state()?;
            repo.pr_draft(&state).map(|d| (repo, d))
        });
        cx.spawn_in(window, async move |this, cx| {
            let r = task.await;
            let _ = this.update_in(cx, |w, window, cx| match r {
                Err(e) => w.notify_error(format!("{}{e}", tr("没法创建 PR：", "Can't create a PR: ")), window, cx),
                Ok((repo, d)) => w.show_pr_dialog(repo, d, window, cx),
            });
        })
        .detach();
    }

    fn show_pr_dialog(&mut self, repo: mojipad_core::scm::Repo, d: mojipad_core::scm::PrDraft, window: &mut Window, cx: &mut Context<Self>) {
        let title = cx.new(|cx| {
            let mut s = InputState::new(window, cx);
            s.set_value(d.title.clone(), window, cx);
            s
        });
        let body = cx.new(|cx| {
            let mut s = TextareaState::new(window, cx).auto_grow(4, 12).placeholder(tr("描述（可以不写）", "Description (optional)"));
            s.set_value(d.body.clone(), window, cx);
            s
        });
        let base = cx.new(|cx| {
            let mut s = InputState::new(window, cx);
            s.set_value(d.base.clone(), window, cx);
            s
        });
        let draft = std::rc::Rc::new(std::cell::Cell::new(false));
        let view = cx.entity();
        let info = format!("{} → ? · {} {}", d.branch, d.commits, tr("个提交", "commits"));
        window.open_dialog(cx, move |dialog, _, _| {
            let (v, t, b, base2, repo, dr) = (view.clone(), title.clone(), body.clone(), base.clone(), repo.clone(), draft.clone());
            let checked = draft.get();
            let dr2 = draft.clone();
            dialog
                .title(tr("创建 Pull Request", "Create Pull Request"))
                .w(px(560.))
                .child(
                    v_flex()
                        .gap_2()
                        .child(div().text_xs().child(info.clone()))
                        .child(h_flex().gap_2().items_center().child(div().text_sm().w(px(60.)).child(tr("合并到", "Into"))).child(div().w(px(200.)).child(Input::new(&base))))
                        .child(Input::new(&title))
                        .child(Textarea::new(&body))
                        .child(Checkbox::new("pr-draft").label(tr("草稿（还不想让人审）", "Draft (not ready for review)")).checked(checked).on_click(move |c, _, _| dr2.set(*c))),
                )
                .footer(
                    h_flex()
                        .w_full()
                        .gap_2()
                        .justify_end()
                        .child(Button::new("pr-cancel").label(tr("取消", "Cancel")).on_click(|_, window, cx| window.close_dialog(cx)))
                        .child(Button::new("pr-create").primary().label(tr("推送并创建", "Push and Create")).on_click(move |_, window, cx| {
                            let (title, body, base) = (t.read(cx).value().trim().to_string(), b.read(cx).value().to_string(), base2.read(cx).value().trim().to_string());
                            if title.is_empty() || base.is_empty() {
                                return;
                            }
                            window.close_dialog(cx);
                            let (repo, draft) = (repo.clone(), dr.get());
                            v.update(cx, |w, cx| w.create_pr(repo, title, body, base, draft, window, cx));
                        })),
                )
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn create_pr(&mut self, repo: mojipad_core::scm::Repo, title: String, body: String, base: String, draft: bool, window: &mut Window, cx: &mut Context<Self>) {
        window.push_notification(Notification::info(tr("正在推送分支并创建 PR…", "Pushing the branch and creating the PR…")), cx);
        let task = cx.background_executor().spawn(async move {
            let state = repo.state()?;
            repo.push(&state)?;
            repo.create_pr(&title, &body, &base, draft)
        });
        cx.spawn_in(window, async move |this, cx| {
            let r = task.await;
            let _ = this.update_in(cx, |w, window, cx| {
                match r {
                    Ok(url) => {
                        window.push_notification(Notification::success(format!("{} {url}", tr("已创建 PR：", "PR created:"))), cx);
                        cx.open_url(&url);
                    }
                    Err(e) => window.push_notification(Notification::error(format!("{}{e}", tr("没能创建 PR：", "Couldn't create the PR: "))).autohide(false), cx),
                }
                w.after_scm_change(window, cx);
            });
        })
        .detach();
    }

    /// Source Control → PR (tests).
    pub fn open_pr_dialog_for_test(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_pr_dialog(window, cx);
    }
}
