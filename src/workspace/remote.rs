//! Files on servers (`ssh://host/path`, `host:/path`): copied here with the
//! system's ssh, opened like any file (logs in the log view), saved back.

use std::path::{Path, PathBuf};
use std::process::Child;

use gpui_kit::component::{
    WindowExt as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Input, InputState},
    notification::Notification,
    v_flex,
};
use gpui_kit::*;
use mojipad_core::remote::{self, Meta, Ssh, Stat, Target, Upload};

use super::Workspace;
use crate::i18n::tr;

/// Remote files bigger than this: only their end is copied.
const FETCH_MAX: u64 = 192 << 20;

/// An ssh process that ends with its owner (following a remote log).
pub(super) struct Follower(pub Child);

impl Drop for Follower {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Workspace {
    /// Where remote files are copied.
    pub(super) fn remote_root(&self) -> PathBuf {
        self.data_dir.join("remote")
    }

    /// The server file a local path stands for.
    pub(super) fn remote_of(&self, local: &Path) -> Option<Target> {
        Target::from_cache(&self.remote_root(), local)
    }

    /// File → Open Remote File…
    pub(super) fn open_remote_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("user@host:/var/log/app.log"));
        let view = cx.entity();
        let input2 = input.clone();
        window.open_dialog(cx, move |dialog, _, _| {
            let (v, i) = (view.clone(), input2.clone());
            dialog
                .title(tr("打开远程文件", "Open Remote File"))
                .child(
                    v_flex()
                        .gap_2()
                        .child(div().text_sm().child(tr(
                            "服务器上的文件，比如 web1:/var/log/nginx/error.log 或 ssh://deploy@web1:2222/etc/app.conf。用你的 ssh 配置和密钥登录，服务器上不用装任何东西。",
                            "A file on a server, like web1:/var/log/nginx/error.log or ssh://deploy@web1:2222/etc/app.conf. Logs in with your ssh config and keys; nothing is installed on the server.",
                        )))
                        .child(Input::new(&input2)),
                )
                .footer(
                    h_flex()
                        .w_full()
                        .gap_2()
                        .justify_end()
                        .child(Button::new("remote-cancel").label(tr("取消", "Cancel")).on_click(|_, window, cx| window.close_dialog(cx)))
                        .child(Button::new("remote-open").primary().label(tr("打开", "Open")).on_click(move |_, window, cx| {
                            let q = i.read(cx).value().to_string();
                            match Target::parse(&q) {
                                Some(t) => {
                                    window.close_dialog(cx);
                                    v.update(cx, |this, cx| this.open_remote(t, window, cx));
                                }
                                None => window.push_notification(Notification::error(tr("看不懂这个地址：要像 host:/path/to/file 或 ssh://host/path 这样。", "Not an address like host:/path/to/file or ssh://host/path.")), cx),
                            }
                        })),
                )
        });
        input.update(cx, |i, cx| i.focus(window, cx));
    }

    /// Copy the file from its server (in the background), then open it.
    pub fn open_remote(&mut self, t: Target, window: &mut Window, cx: &mut Context<Self>) {
        let local = t.cache_path(&self.remote_root());
        if let Some(ix) = self.docs.iter().position(|d| d.path.as_ref() == Some(&local) || matches!(&d.panel, Some(super::folder::Panel::Big(v)) if v.file.path == local)) {
            self.activate(ix, window, cx);
            return;
        }
        window.push_notification(Notification::info(format!("{} {} …", tr("正在读取", "Reading"), t.url())), cx);
        let (t2, local2) = (t.clone(), local.clone());
        let task = cx.background_executor().spawn(async move { Ssh::default().fetch(&t2, &local2, FETCH_MAX) });
        cx.spawn_in(window, async move |this, cx| {
            let r = task.await;
            let _ = this.update_in(cx, |w, window, cx| match r {
                Ok(meta) => {
                    w.open_path_with(local.clone(), false, window, cx);
                    w.title_remote(&local, &t);
                    if meta.partial {
                        window.push_notification(
                            Notification::info(format!("{}{}", tr("文件很大，只读取了最后 192 MB：", "A big file: only its last 192 MB were read: "), t.url())),
                            cx,
                        );
                    }
                    cx.notify();
                }
                Err(e) => w.notify_error(format!("{}{}: {e}", tr("打不开 ", "Can't open "), t.url()), window, cx),
            });
        })
        .detach();
    }

    /// "app.log — web1" on the tab.
    fn title_remote(&mut self, local: &Path, t: &Target) {
        for d in &mut self.docs {
            let here = d.path.as_deref() == Some(local) || matches!(&d.panel, Some(super::folder::Panel::Big(v)) if v.file.path == local);
            if here {
                d.custom_title = Some(format!("{} — {}", t.file_name(), t.place()));
            }
        }
    }

    /// After saving a remote file's local copy: send it to the server.
    pub(super) fn upload_remote(&mut self, local: PathBuf, bytes: Vec<u8>, force: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(t) = self.remote_of(&local) else { return };
        let meta = remote::load_meta(&local);
        if meta.is_some_and(|m| m.partial) {
            self.notify_error(
                tr("这只是服务器上那个大文件的末尾部分，不能存回去（会把服务器上的文件截短）。已保存在本地副本里。", "This is only the end of a big file on the server; saving it back would cut that file short. It's saved in the local copy only."),
                window,
                cx,
            );
            return;
        }
        let since: Option<Stat> = if force { None } else { meta.map(|m| m.stat) };
        let (t2, data) = (t.clone(), bytes.clone());
        let task = cx.background_executor().spawn(async move { Ssh::default().upload(&t2, &data, since) });
        cx.spawn_in(window, async move |this, cx| {
            let r = task.await;
            let _ = this.update_in(cx, |w, window, cx| match r {
                Ok(stat) => {
                    remote::save_meta(&local, &Meta { stat, partial: false, local_len: bytes.len() as u64 });
                    window.push_notification(Notification::success(format!("{} {}", tr("已保存到", "Saved to"), t.url())), cx);
                }
                Err(Upload::Conflict(_)) => w.ask_overwrite_remote(local, bytes, t, window, cx),
                Err(Upload::Failed(e)) => w.notify_error(format!("{}{e}", tr("已存在本地副本，但没能传到服务器：", "Saved locally, but not on the server: ")), window, cx),
            });
        })
        .detach();
    }

    fn ask_overwrite_remote(&mut self, local: PathBuf, bytes: Vec<u8>, t: Target, window: &mut Window, cx: &mut Context<Self>) {
        let view = cx.entity();
        window.open_dialog(cx, move |dialog, _, _| {
            let (v, local, bytes) = (view.clone(), local.clone(), bytes.clone());
            dialog
                .title(tr("服务器上的文件被改过了", "Changed on the server"))
                .child(div().text_sm().child(format!(
                    "{} {}",
                    t.url(),
                    tr("在你打开之后被别人（或别的程序）改过。覆盖它，会丢掉那些改动；你的修改已存在本地副本里。", "was changed by someone (or something) else since you opened it. Overwriting loses those changes; yours are saved in the local copy.")
                )))
                .footer(
                    h_flex()
                        .w_full()
                        .gap_2()
                        .justify_end()
                        .child(Button::new("remote-keep").label(tr("先不传", "Don't Upload")).on_click(|_, window, cx| window.close_dialog(cx)))
                        .child(Button::new("remote-overwrite").danger().label(tr("覆盖服务器上的文件", "Overwrite on Server")).on_click(move |_, window, cx| {
                            window.close_dialog(cx);
                            let (l, b) = (local.clone(), bytes.clone());
                            v.update(cx, |this, cx| this.upload_remote(l, b, true, window, cx));
                        })),
                )
        });
    }

    /// Following a remote log: what the server appends comes into the copy.
    pub(super) fn follow_remote(&self, local: &Path) -> Option<Result<Follower, String>> {
        let t = self.remote_of(local)?;
        let meta = remote::load_meta(local).unwrap_or_default();
        let now = std::fs::metadata(local).map(|m| m.len()).unwrap_or(0);
        let from = meta.stat.size + now.saturating_sub(meta.local_len);
        Some(Ssh::default().follow(&t, from, local).map(Follower))
    }
}
