//! File tree operations: new file / folder, rename, move to the Trash,
//! reveal, copy path, open a terminal there.

use std::path::{Path, PathBuf};

use gpui_kit::component::{
    WindowExt as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Input, InputState},
    menu::{PopupMenu, PopupMenuItem},
    v_flex,
};
use gpui_kit::*;
use mojipad_core::fileops;

use super::Workspace;
use crate::i18n::tr;

type MenuFn = Box<dyn Fn(&mut Workspace, &mut Window, &mut Context<Workspace>)>;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Ask {
    NewFile,
    NewFolder,
    Rename,
}

/// The right-click menu of a tree row.
pub(super) fn tree_menu(menu: PopupMenu, path: &Path, is_dir: bool, view: &Entity<Workspace>, window: &mut Window) -> PopupMenu {
    let dir = if is_dir { path.to_path_buf() } else { path.parent().map(Path::to_path_buf).unwrap_or_default() };
    let item = |label: &'static str, f: MenuFn| {
        PopupMenuItem::new(label).on_click(window.listener_for(view, move |this, _, window, cx| f(this, window, cx)))
    };
    let (d1, d2, d3, p1, p2, p3, p4, p5) = (dir.clone(), dir.clone(), dir.clone(), path.to_path_buf(), path.to_path_buf(), path.to_path_buf(), path.to_path_buf(), path.to_path_buf());
    menu.item(item(tr("新建文件…", "New File…"), Box::new(move |w, win, cx| w.tree_ask(Ask::NewFile, d1.clone(), win, cx))))
        .item(item(tr("新建文件夹…", "New Folder…"), Box::new(move |w, win, cx| w.tree_ask(Ask::NewFolder, d2.clone(), win, cx))))
        .separator()
        .item(item(tr("重命名…", "Rename…"), Box::new(move |w, win, cx| w.tree_ask(Ask::Rename, p1.clone(), win, cx))))
        .item(item(tr("移到废纸篓", "Move to Trash"), Box::new(move |w, win, cx| w.tree_confirm_trash(p2.clone(), win, cx))))
        .separator()
        .item(item(tr("复制路径", "Copy Path"), Box::new(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(p3.to_string_lossy().into_owned())))))
        .item(item(tr("复制相对路径", "Copy Relative Path"), Box::new(move |w, _, cx| {
            let rel = w.sidebar.root.as_ref().and_then(|r| p4.strip_prefix(r).ok()).unwrap_or(&p4).to_string_lossy().into_owned();
            cx.write_to_clipboard(ClipboardItem::new_string(rel));
        })))
        .item(item(
            if cfg!(target_os = "macos") { tr("在访达中显示", "Reveal in Finder") } else { tr("在文件管理器中显示", "Reveal in File Manager") },
            Box::new(move |_, _, _| super::appearance::reveal(&p5)),
        ))
        .item(item(tr("在终端中打开", "Open in Terminal"), Box::new(move |w, win, cx| w.new_terminal_in(Some(d3.clone()), None, win, cx))))
}

impl Workspace {
    /// Ask for a name (new file / folder in `at`, or a new name for `at`).
    pub(super) fn tree_ask(&mut self, ask: Ask, at: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let initial = if ask == Ask::Rename { at.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default() } else { String::new() };
        let input = cx.new(|cx| {
            let mut st = InputState::new(window, cx);
            st.set_value(initial.clone(), window, cx);
            st
        });
        let title = match ask {
            Ask::NewFile => tr("新建文件", "New File"),
            Ask::NewFolder => tr("新建文件夹", "New Folder"),
            Ask::Rename => tr("重命名", "Rename"),
        };
        let hint = match ask {
            Ask::Rename => tr("新的名字：", "New name:"),
            _ => tr("名字（可以带子文件夹，比如 src/main.rs）：", "Name (may include folders, like src/main.rs):"),
        };
        let view = cx.entity();
        let input2 = input.clone();
        window.open_dialog(cx, move |dialog, _, _| {
            let (v, i, at) = (view.clone(), input2.clone(), at.clone());
            dialog.title(title).child(v_flex().gap_2().child(div().text_sm().child(hint)).child(Input::new(&input2))).footer(
                h_flex()
                    .w_full()
                    .gap_2()
                    .justify_end()
                    .child(Button::new("tree-cancel").label(tr("取消", "Cancel")).on_click(|_, window, cx| window.close_dialog(cx)))
                    .child(Button::new("tree-ok").primary().label(tr("确定", "OK")).on_click(move |_, window, cx| {
                        let name = i.read(cx).value().to_string();
                        window.close_dialog(cx);
                        let at = at.clone();
                        v.update(cx, |this, cx| {
                            let r = match ask {
                                Ask::NewFile => this.tree_new(&at, &name, false, window, cx),
                                Ask::NewFolder => this.tree_new(&at, &name, true, window, cx),
                                Ask::Rename => this.tree_rename(&at, &name, window, cx).map(|_| ()),
                            };
                            if let Err(e) = r {
                                this.notify_error(e, window, cx);
                            }
                        });
                    })),
            )
        });
        input.update(cx, |i, cx| i.focus(window, cx));
    }

    /// Create a file (opened) or a folder.
    pub fn tree_new(&mut self, dir: &Path, name: &str, folder: bool, window: &mut Window, cx: &mut Context<Self>) -> Result<(), String> {
        let p = if folder { fileops::create_dir(dir, name)? } else { fileops::create_file(dir, name)? };
        // Show it: open the folders on the way.
        if let Some(root) = self.sidebar.root.clone() {
            let mut d = p.parent();
            while let Some(x) = d.filter(|x| x.starts_with(&root) && *x != root) {
                self.sidebar.expanded.insert(x.to_path_buf());
                d = x.parent();
            }
            if folder {
                self.sidebar.expanded.insert(p.clone());
            }
        }
        self.refresh_tree(cx);
        if !folder {
            self.open_path(p, window, cx);
        }
        Ok(())
    }

    /// Rename; open tabs inside follow it.
    pub fn tree_rename(&mut self, path: &Path, name: &str, window: &mut Window, cx: &mut Context<Self>) -> Result<PathBuf, String> {
        if self.remote_of(path).is_some() {
            return Err(tr("服务器上的文件请在终端里改名（「在服务器上打开终端」）。", "Rename files on a server in its terminal (a new terminal opens there).").into());
        }
        let new = fileops::rename(path, name)?;
        let mut moved_ids = Vec::new();
        for d in &mut self.docs {
            if let Some(np) = d.path.as_deref().and_then(|p| fileops::moved(p, path, &new)) {
                d.path = Some(np);
                d.kind = super::preview::Kind::of(d.path.as_deref());
                moved_ids.push(d.id);
            }
        }
        let expanded: Vec<PathBuf> = self.sidebar.expanded.iter().cloned().collect();
        for e in expanded {
            if let Some(n) = fileops::moved(&e, path, &new) {
                self.sidebar.expanded.remove(&e);
                self.sidebar.expanded.insert(n);
            }
        }
        for id in moved_ids {
            self.lsp_attach(id, cx);
        }
        self.refresh_tree(cx);
        self.after_tab_change(window, cx);
        self.schedule_persist(cx);
        Ok(new)
    }

    pub(super) fn tree_confirm_trash(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if self.remote_of(&path).is_some() {
            self.notify_error(tr("服务器上的文件请在终端里删除（新开的终端就在服务器上）。", "Delete files on a server in its terminal (a new terminal opens there)."), window, cx);
            return;
        }
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let view = cx.entity();
        window.open_dialog(cx, move |dialog, _, _| {
            let (v, p) = (view.clone(), path.clone());
            dialog
                .title(format!("{}「{name}」{}", tr("把", "Move \""), tr("移到废纸篓？", "\" to the Trash?")))
                .child(tr("可以从废纸篓里恢复。", "You can restore it from the Trash."))
                .footer(
                    h_flex()
                        .w_full()
                        .gap_2()
                        .justify_end()
                        .child(Button::new("trash-cancel").label(tr("取消", "Cancel")).on_click(|_, window, cx| window.close_dialog(cx)))
                        .child(Button::new("trash-ok").danger().label(tr("移到废纸篓", "Move to Trash")).on_click(move |_, window, cx| {
                            window.close_dialog(cx);
                            let p = p.clone();
                            v.update(cx, |this, cx| {
                                match fileops::trash(&p) {
                                    Ok(()) => this.refresh_tree(cx),
                                    Err(e) => this.notify_error(e, window, cx),
                                }
                            });
                        })),
                )
        });
    }
}
