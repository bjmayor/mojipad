//! Tab commands: close others / to the right / saved / all, copy the
//! path, reveal, split, move to a new window … and the tab's right-click
//! menu with them.

use std::path::PathBuf;

use gpui_kit::component::{
    WindowExt as _,
    menu::{PopupMenu, PopupMenuItem},
    notification::Notification,
};
use gpui_kit::*;

use super::Workspace;
use crate::actions::{CloseAllTabs, CloseOtherTabs, CloseSavedTabs, CloseTab, CopyPath, CopyRelativePath, RevealInFinder, SplitEditor};
use crate::i18n::tr;

type MenuFn = Box<dyn Fn(&mut Workspace, &mut Window, &mut Context<Workspace>)>;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum CloseWhich {
    Others,
    Right,
    Saved,
    All,
}

/// The tab's right-click menu (`id`: the tab right-clicked).
pub(super) fn tab_menu(menu: PopupMenu, id: u64, html: bool, has_path: bool, view: &Entity<Workspace>, window: &mut Window) -> PopupMenu {
    let item = |label: &'static str, f: MenuFn| {
        PopupMenuItem::new(label).on_click(window.listener_for(view, move |this, _, window, cx| f(this, window, cx)))
    };
    // Shortcuts shown as in the menus (they act on the active tab).
    let keyed = |label: &'static str, action: Box<dyn Action>, f: MenuFn| {
        PopupMenuItem::new(label).action(action).on_click(window.listener_for(view, move |this, _, window, cx| f(this, window, cx)))
    };
    let mut m = menu
        .item(keyed(tr("关闭", "Close"), Box::new(CloseTab), Box::new(move |w, win, cx| w.close_tab_by_id(id, win, cx))))
        .item(keyed(tr("关闭其他", "Close Others"), Box::new(CloseOtherTabs), Box::new(move |w, win, cx| w.close_tabs(id, CloseWhich::Others, win, cx))))
        .item(item(tr("关闭右侧标签页", "Close to the Right"), Box::new(move |w, win, cx| w.close_tabs(id, CloseWhich::Right, win, cx))))
        .item(keyed(tr("关闭已保存", "Close Saved"), Box::new(CloseSavedTabs), Box::new(move |w, win, cx| w.close_tabs(id, CloseWhich::Saved, win, cx))))
        .item(keyed(tr("全部关闭", "Close All"), Box::new(CloseAllTabs), Box::new(move |w, win, cx| w.close_tabs(id, CloseWhich::All, win, cx))));
    if has_path {
        m = m
            .separator()
            .item(keyed(tr("复制路径", "Copy Path"), Box::new(CopyPath), Box::new(move |w, _, cx| w.copy_tab_path(id, false, cx))))
            .item(keyed(tr("复制相对路径", "Copy Relative Path"), Box::new(CopyRelativePath), Box::new(move |w, _, cx| w.copy_tab_path(id, true, cx))))
            .separator()
            .item(keyed(
                if cfg!(target_os = "macos") { tr("在访达中显示", "Reveal in Finder") } else { tr("在文件管理器中显示", "Reveal in File Manager") },
                Box::new(RevealInFinder),
                Box::new(move |w, _, _| w.reveal_tab(id)),
            ))
            .item(item(tr("在文件树中显示", "Reveal in File Tree"), Box::new(move |w, _, cx| w.reveal_in_tree(id, cx))));
    }
    m = m.separator().item(keyed(tr("向右拆分", "Split Right"), Box::new(SplitEditor), Box::new(move |w, win, cx| w.split_right(id, win, cx))));
    if has_path {
        m = m
            .item(item(tr("移到新窗口", "Move to New Window"), Box::new(move |w, win, cx| w.move_to_new_window(id, win, cx))))
            .separator()
            .item(item(tr("文件历史", "File History"), Box::new(move |w, win, cx| {
                if let Some(ix) = w.doc_ix(id) {
                    w.activate(ix, win, cx);
                    w.open_history(true, win, cx);
                }
            })));
    }
    if html {
        m = m.item(item(tr("在浏览器中打开", "Open in Browser"), Box::new(move |w, win, cx| {
            if let Some(ix) = w.doc_ix(id) {
                w.activate(ix, win, cx);
                w.open_in_browser(win, cx);
            }
        })));
    }
    m
}

impl Workspace {
    /// The id of the tab with this title (tests).
    pub fn tab_id(&self, title: &str) -> Option<u64> {
        self.docs.iter().find(|d| d.title() == title).map(|d| d.id)
    }

    fn active_id(&self) -> Option<u64> {
        self.docs.get(self.active).map(|d| d.id)
    }

    pub(super) fn close_tab_by_id(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        self.close_tab(id, window, cx);
    }

    /// Close several tabs; ones with unsaved changes stay (and say so).
    pub fn close_tabs(&mut self, id: u64, which: CloseWhich, window: &mut Window, cx: &mut Context<Self>) {
        let Some(pos) = self.doc_ix(id) else { return };
        let targets: Vec<(u64, bool)> = self
            .docs
            .iter()
            .enumerate()
            .filter(|(i, d)| match which {
                CloseWhich::Others => d.id != id,
                CloseWhich::Right => *i > pos,
                CloseWhich::Saved => !d.dirty,
                CloseWhich::All => true,
            })
            .map(|(_, d)| (d.id, d.dirty))
            .collect();
        let mut kept = 0;
        for (tid, dirty) in targets {
            if dirty {
                kept += 1;
            } else {
                self.remove_tab(tid, window, cx);
            }
        }
        if let Some(ix) = self.doc_ix(id).filter(|_| which != CloseWhich::All && which != CloseWhich::Saved) {
            self.activate(ix, window, cx);
        }
        if kept > 0 {
            let msg = if crate::i18n::is_zh() { format!("{kept} 个有未保存修改的标签页没有关闭。") } else { format!("Kept {kept} tab(s) with unsaved changes.") };
            window.push_notification(Notification::info(msg), cx);
        }
        self.schedule_persist(cx);
        cx.notify();
    }

    pub(super) fn copy_tab_path(&mut self, id: u64, relative: bool, cx: &mut Context<Self>) {
        let Some(p) = self.doc_ix(id).and_then(|ix| self.docs[ix].path.clone()) else { return };
        let text = if relative { self.sidebar.root.as_ref().and_then(|r| p.strip_prefix(r).ok()).unwrap_or(&p).to_string_lossy().into_owned() } else { p.to_string_lossy().into_owned() };
        cx.write_to_clipboard(ClipboardItem::new_string(text));
    }

    pub(super) fn reveal_tab(&mut self, id: u64) {
        if let Some(p) = self.doc_ix(id).and_then(|ix| self.docs[ix].path.clone()) {
            super::appearance::reveal(&p);
        }
    }

    /// Show the file in the sidebar's tree (opening the folders above it).
    pub(super) fn reveal_in_tree(&mut self, id: u64, cx: &mut Context<Self>) {
        let (Some(p), Some(root)) = (self.doc_ix(id).and_then(|ix| self.docs[ix].path.clone()), self.sidebar.root.clone()) else { return };
        let mut d = p.parent();
        while let Some(x) = d.filter(|x| x.starts_with(&root) && *x != root) {
            self.sidebar.expanded.insert(x.to_path_buf());
            d = x.parent();
        }
        self.sidebar.view = super::sidebar::SideView::Files;
        self.sidebar.hidden = false;
        self.refresh_tree(cx);
        cx.notify();
    }

    /// This tab on the right, the active one on the left.
    pub(super) fn split_right(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ix) = self.doc_ix(id) else { return };
        let current = self.active_id();
        match current.filter(|c| *c != id) {
            Some(cur) => {
                self.split = Some((cur, false));
                self.activate(ix, window, cx);
                self.split = Some((cur, false));
            }
            None => {
                self.split = None;
                self.toggle_split(window, cx);
            }
        }
        cx.notify();
    }

    pub(super) fn move_to_new_window(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ix) = self.doc_ix(id) else { return };
        let (Some(path), dirty) = (self.docs[ix].path.clone(), self.docs[ix].dirty) else { return };
        if dirty {
            return self.notify_error(tr("先保存这个文件，再移到新窗口。", "Save the file first, then move it."), window, cx);
        }
        self.remove_tab(id, window, cx);
        let paths: Vec<PathBuf> = vec![path];
        cx.defer(move |cx| crate::windows::open_new(paths, cx).detach());
    }

    // Actions on the active tab.

    pub(super) fn on_tab_action(&mut self, which: CloseWhich, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.active_id() {
            self.close_tabs(id, which, window, cx);
        }
    }

    pub(super) fn on_copy_path(&mut self, relative: bool, cx: &mut Context<Self>) {
        if let Some(id) = self.active_id() {
            self.copy_tab_path(id, relative, cx);
        }
    }

    pub(super) fn on_reveal(&mut self) {
        if let Some(id) = self.active_id() {
            self.reveal_tab(id);
        }
    }
}
