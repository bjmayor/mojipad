//! Actions, key bindings and the native menu bar.

use gpui_kit::component::input::{Copy, Cut, Paste, Redo, Replace, Search, SelectAll, Undo};
use gpui_kit::{App, KeyBinding, Menu, MenuItem, OsAction, actions};

use crate::i18n::tr;

actions!(
    mojipad,
    [
        NewFile,
        OpenFile,
        SaveFile,
        SaveFileAs,
        CloseTab,
        NextTab,
        PrevTab,
        GoToLine,
        ToggleSoftWrap,
        ToggleLineNumbers,
        ZoomIn,
        ZoomOut,
        ZoomReset,
        ReloadFromDisk,
        RepairMojibake,
        About,
        Hide,
        HideOthers,
        ShowAll,
        Minimize,
        Quit,
    ]
);

/// Cmd on macOS, Ctrl elsewhere.
macro_rules! k {
    ($key:literal) => {
        if cfg!(target_os = "macos") { concat!("cmd-", $key) } else { concat!("ctrl-", $key) }
    };
}

pub fn init(cx: &mut App) {
    // Bindings first: `set_menus` copies shortcuts from the keymap.
    cx.bind_keys([
        KeyBinding::new(k!("n"), NewFile, None),
        KeyBinding::new(k!("o"), OpenFile, None),
        KeyBinding::new(k!("s"), SaveFile, None),
        KeyBinding::new(k!("shift-s"), SaveFileAs, None),
        KeyBinding::new(k!("w"), CloseTab, None),
        KeyBinding::new("ctrl-tab", NextTab, None),
        KeyBinding::new("ctrl-shift-tab", PrevTab, None),
        KeyBinding::new(k!("shift-]"), NextTab, None),
        KeyBinding::new(k!("shift-["), PrevTab, None),
        #[cfg(target_os = "macos")]
        KeyBinding::new("cmd-l", GoToLine, None),
        #[cfg(not(target_os = "macos"))]
        KeyBinding::new("ctrl-g", GoToLine, None),
        KeyBinding::new("alt-z", ToggleSoftWrap, None),
        KeyBinding::new(k!("="), ZoomIn, None),
        KeyBinding::new(k!("+"), ZoomIn, None),
        KeyBinding::new(k!("-"), ZoomOut, None),
        KeyBinding::new(k!("0"), ZoomReset, None),
        #[cfg(target_os = "macos")]
        KeyBinding::new("cmd-h", Hide, None),
        #[cfg(target_os = "macos")]
        KeyBinding::new("cmd-alt-h", HideOthers, None),
        #[cfg(target_os = "macos")]
        KeyBinding::new("cmd-m", Minimize, None),
        #[cfg(target_os = "macos")]
        KeyBinding::new("cmd-q", Quit, None),
        #[cfg(not(target_os = "macos"))]
        KeyBinding::new("ctrl-q", Quit, None),
    ]);
    set_menus(cx);
}

fn set_menus(cx: &mut App) {
    let mut menus = Vec::new();
    #[cfg(target_os = "macos")]
    menus.push(Menu::new("Mojipad").items([
        MenuItem::action(tr("关于 Mojipad", "About Mojipad"), About),
        MenuItem::separator(),
        MenuItem::action(tr("隐藏 Mojipad", "Hide Mojipad"), Hide),
        MenuItem::action(tr("隐藏其他", "Hide Others"), HideOthers),
        MenuItem::action(tr("全部显示", "Show All"), ShowAll),
        MenuItem::separator(),
        MenuItem::action(tr("退出 Mojipad", "Quit Mojipad"), Quit),
    ]));
    let mut file = vec![
        MenuItem::action(tr("新建", "New"), NewFile),
        MenuItem::action(tr("打开…", "Open…"), OpenFile),
        MenuItem::separator(),
        MenuItem::action(tr("保存", "Save"), SaveFile),
        MenuItem::action(tr("另存为…", "Save As…"), SaveFileAs),
        MenuItem::action(tr("从磁盘重新载入", "Reload from Disk"), ReloadFromDisk),
        MenuItem::separator(),
        MenuItem::action(tr("关闭标签页", "Close Tab"), CloseTab),
    ];
    if !cfg!(target_os = "macos") {
        file.push(MenuItem::separator());
        file.push(MenuItem::action(tr("退出", "Exit"), Quit));
    }
    menus.push(Menu::new(tr("文件", "File")).items(file));
    menus.push(Menu::new(tr("编辑", "Edit")).items([
        MenuItem::os_action(tr("撤销", "Undo"), Undo, OsAction::Undo),
        MenuItem::os_action(tr("重做", "Redo"), Redo, OsAction::Redo),
        MenuItem::separator(),
        MenuItem::os_action(tr("剪切", "Cut"), Cut, OsAction::Cut),
        MenuItem::os_action(tr("拷贝", "Copy"), Copy, OsAction::Copy),
        MenuItem::os_action(tr("粘贴", "Paste"), Paste, OsAction::Paste),
        MenuItem::os_action(tr("全选", "Select All"), SelectAll, OsAction::SelectAll),
        MenuItem::separator(),
        MenuItem::action(tr("查找…", "Find…"), Search),
        MenuItem::action(tr("替换…", "Replace…"), Replace),
        MenuItem::action(tr("跳转到行…", "Go to Line…"), GoToLine),
        MenuItem::separator(),
        MenuItem::action(tr("修复乱码", "Repair Garbled Text"), RepairMojibake),
    ]));
    menus.push(Menu::new(tr("显示", "View")).items([
        MenuItem::action(tr("自动换行", "Word Wrap"), ToggleSoftWrap),
        MenuItem::action(tr("行号", "Line Numbers"), ToggleLineNumbers),
        MenuItem::separator(),
        MenuItem::action(tr("放大", "Zoom In"), ZoomIn),
        MenuItem::action(tr("缩小", "Zoom Out"), ZoomOut),
        MenuItem::action(tr("实际大小", "Actual Size"), ZoomReset),
    ]));
    menus.push(Menu::new(tr("窗口", "Window")).items([
        MenuItem::action(tr("最小化", "Minimize"), Minimize),
        MenuItem::separator(),
        MenuItem::action(tr("下一个标签页", "Next Tab"), NextTab),
        MenuItem::action(tr("上一个标签页", "Previous Tab"), PrevTab),
    ]));
    cx.set_menus(menus);
}
