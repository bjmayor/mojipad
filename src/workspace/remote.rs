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
/// Entries listed of a remote folder.
const MAX_ENTRIES: usize = 50_000;

enum Fetched {
    File(Meta),
    Folder(usize),
}

/// The remote folder's files as a local skeleton: folders, and empty
/// stand-ins for files not copied yet (opening one reads it from the
/// server). Stand-ins of files gone from the server are removed.
fn skeleton(root: &Path, entries: &[String]) -> std::io::Result<()> {
    std::fs::create_dir_all(root)?;
    let mut keep = std::collections::HashSet::new();
    for e in entries {
        if let Some(dir) = e.strip_suffix('/') {
            std::fs::create_dir_all(root.join(dir))?;
            continue;
        }
        let p = root.join(e);
        if let Some(d) = p.parent() {
            std::fs::create_dir_all(d)?;
        }
        if !p.exists() {
            std::fs::File::create(&p)?;
        }
        keep.insert(p);
    }
    // Empty stand-ins only: a copy with content may hold unsent changes.
    for e in mojipad_core::folder::walk(root, "", &std::sync::atomic::AtomicBool::new(false)).unwrap_or_default() {
        if !keep.contains(&e) && std::fs::metadata(&e).is_ok_and(|m| m.len() == 0) {
            let _ = std::fs::remove_file(&e);
        }
    }
    Ok(())
}

/// An ssh process that ends with its owner (following a remote log).
pub(super) struct Follower(pub Child);

impl Drop for Follower {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Workspace {
    /// Where remote files are copied (as resolved paths, the way opened
    /// folders and files are named).
    pub(super) fn remote_root(&self) -> PathBuf {
        self.remote_cache
            .get_or_init(|| {
                let p = self.data_dir.join("remote");
                let _ = std::fs::create_dir_all(&p);
                mojipad_core::file::canonical(&p)
            })
            .clone()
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

    /// Copy the file from its server (in the background), then open it;
    /// a folder opens in the sidebar.
    pub fn open_remote(&mut self, t: Target, window: &mut Window, cx: &mut Context<Self>) {
        self.open_remote_at(t, None, window, cx);
    }

    /// …and select `goto` (0-based line, byte column, length) once open.
    pub(super) fn open_remote_at(&mut self, t: Target, goto: Option<(usize, usize, usize)>, window: &mut Window, cx: &mut Context<Self>) {
        let root = self.remote_root();
        let local = t.cache_path(&root);
        if let Some(ix) = self.docs.iter().position(|d| d.path.as_ref() == Some(&local) || matches!(&d.panel, Some(super::folder::Panel::Big(v)) if v.file.path == local)) {
            self.activate(ix, window, cx);
            self.select_line_range(goto, window, cx);
            return;
        }
        window.push_notification(Notification::info(format!("{} {} …", tr("正在读取", "Reading"), t.url())), cx);
        let (t2, local2) = (t.clone(), local.clone());
        let task = cx.background_executor().spawn(async move {
            let ssh = Ssh::default();
            if ssh.is_dir(&t2)? {
                let entries = ssh.list(&t2, MAX_ENTRIES)?;
                skeleton(&local2, &entries).map_err(|e| e.to_string())?;
                Ok(Fetched::Folder(entries.len()))
            } else {
                ssh.fetch(&t2, &local2, FETCH_MAX).map(Fetched::File)
            }
        });
        cx.spawn_in(window, async move |this, cx| {
            let r = task.await;
            let _ = this.update_in(cx, |w, window, cx| match r {
                Ok(Fetched::File(meta)) => {
                    remote::save_meta(&w.remote_root(), &local, &meta);
                    w.open_path_with(local.clone(), false, window, cx);
                    w.title_remote(&local, &t);
                    w.select_line_range(goto, window, cx);
                    if meta.partial {
                        window.push_notification(
                            Notification::info(format!("{}{}", tr("文件很大，只读取了最后 192 MB：", "A big file: only its last 192 MB were read: "), t.url())),
                            cx,
                        );
                    }
                    cx.notify();
                }
                Ok(Fetched::Folder(n)) => {
                    if n >= MAX_ENTRIES {
                        window.push_notification(Notification::info(format!("{} {MAX_ENTRIES} {}", tr("文件夹很大，只列出了前", "A big folder: only the first"), tr("项。", "entries are listed."))), cx);
                    }
                    w.open_folder(local.clone(), window, cx);
                    w.refresh_tree(cx);
                    cx.notify();
                }
                Err(e) => w.notify_error(format!("{}{}: {e}", tr("打不开 ", "Can't open "), t.url()), window, cx),
            });
        })
        .detach();
    }

    /// Select a line's range in the active editor (after opening a search hit).
    fn select_line_range(&mut self, goto: Option<(usize, usize, usize)>, window: &mut Window, cx: &mut Context<Self>) {
        let Some((line, col, len)) = goto else { return };
        let Some(d) = self.docs.get(self.active) else { return };
        let editor = d.editor.clone();
        editor.update(cx, |e, cx| {
            let text = e.text().to_string();
            let start: usize = text.split_inclusive('\n').take(line).map(str::len).sum();
            let a = (start + col).min(text.len());
            let b = (a + len).min(text.len());
            if text.is_char_boundary(a) && text.is_char_boundary(b) {
                e.set_selected_range(a..b, cx);
            }
            e.focus(window, cx);
        });
    }

    /// The open folder, if it's on a server.
    pub(super) fn remote_folder(&self) -> Option<Target> {
        self.sidebar.root.as_ref().and_then(|r| self.remote_of(r))
    }

    /// Read the remote folder's list of files again.
    pub(super) fn refresh_remote_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(t), Some(root)) = (self.remote_folder(), self.sidebar.root.clone()) else { return };
        let task = cx.background_executor().spawn(async move {
            let entries = Ssh::default().list(&t, MAX_ENTRIES)?;
            skeleton(&root, &entries).map_err(|e| e.to_string())
        });
        cx.spawn_in(window, async move |this, cx| {
            let r = task.await;
            let _ = this.update_in(cx, |w, window, cx| match r {
                Ok(()) => {
                    w.refresh_tree(cx);
                    cx.notify();
                }
                Err(e) => w.notify_error(format!("{}{e}", tr("没能读取服务器上的文件夹：", "Couldn't read the folder on the server: ")), window, cx),
            });
        })
        .detach();
    }

    /// Read the remote folder's list again (tests).
    pub fn refresh_remote_folder_for_test(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.refresh_remote_folder(window, cx);
    }

    /// The shell on the server, in the remote folder (for a terminal).
    pub(super) fn remote_shell(&self) -> Option<(String, Vec<String>)> {
        let t = self.remote_folder()?;
        let mut args = vec!["-t".to_string()];
        if let Some(p) = t.port {
            args.extend(["-p".to_string(), p.to_string()]);
        }
        args.extend(["--".to_string(), t.host.clone(), format!("cd {} && exec \"$SHELL\" -l", remote::quote(&t.path))]);
        Some((std::env::var("MOJIPAD_SSH").unwrap_or_else(|_| "ssh".into()), args))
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
        let meta = remote::load_meta(&self.remote_root(), &local);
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
                    remote::save_meta(&w.remote_root(), &local, &Meta { stat, partial: false, local_len: bytes.len() as u64 });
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
        let meta = remote::load_meta(&self.remote_root(), local).unwrap_or_default();
        let now = std::fs::metadata(local).map(|m| m.len()).unwrap_or(0);
        let from = meta.stat.size + now.saturating_sub(meta.local_len);
        Some(Ssh::default().follow(&t, from, local).map(Follower))
    }
}

/// Find in Folder for a folder on a server: grep runs there; the hits come
/// back as for a local folder (paths are the local stand-ins).
pub(super) fn search_remote(
    t: &Target,
    root: &Path,
    q: &mojipad_core::find::Query,
    mut on_file: impl FnMut(mojipad_core::folder::FileHits),
) -> Result<mojipad_core::folder::SearchStats, String> {
    use mojipad_core::folder::{FileHits, Hit, SearchStats};
    const MAX: usize = 5000;
    let pattern = if q.whole_word && !q.regex { format!("\\b{}\\b", mojipad_core::find::escape(&q.pattern)) } else { q.pattern.clone() };
    let regex = q.regex || q.whole_word;
    let lines = Ssh::default().grep(t, &pattern, regex, q.case_sensitive, MAX)?;
    let finder = mojipad_core::find::Finder::new(q).ok().flatten();
    let mut stats = SearchStats { truncated: lines.len() >= MAX, ..Default::default() };
    let mut current: Option<FileHits> = None;
    for (rel, n, text) in lines {
        let path = root.join(&rel);
        if current.as_ref().is_some_and(|f| f.path != path) {
            stats.files_matched += 1;
            on_file(current.take().unwrap());
        }
        let ranges = finder.as_ref().map(|f| f.find_all(&text).ranges).unwrap_or_default();
        let len = ranges.first().map_or(0, |r| r.len());
        let f = current.get_or_insert_with(|| FileHits { path, encoding: mojipad_core::encoding_rs::UTF_8, hits: Vec::new() });
        f.hits.push(Hit { line: n.saturating_sub(1), text, ranges, offset: 0, len });
        stats.hits += 1;
    }
    if let Some(f) = current {
        stats.files_matched += 1;
        on_file(f);
    }
    stats.files_searched = stats.files_matched;
    Ok(stats)
}
