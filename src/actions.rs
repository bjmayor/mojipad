//! Actions, key bindings and the native menu bar.

use std::path::{Path, PathBuf};

use gpui_kit::component::input::{Copy, Cut, Paste, Redo, Replace, Search, SelectAll, Undo};
use gpui_kit::{Action, App, KeyBinding, Menu, MenuItem, OsAction, actions};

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
        FindNext,
        FindPrevious,
        ToggleFindCase,
        ToggleFindWord,
        ToggleFindRegex,
        ClearRecent,
        ToggleVimMode,
        OpenSettings,
        CompareWith,
        FindInFolder,
        OpenFolder,
        CloseFolder,
        ToggleSidebar,
        QuickOpen,
        SwitchProject,
        PreviousProject,
        ToggleStudio, RunProject, TestCurrent, RepeatTask,
        OpenAsLog,
        ToggleNextEdit,
        ShowPerformance,
        ViewAsHex,
        OpenRemote,
        SaveProject,
        EditProjects,
        ImportProjects,
        GoToDef,
        FindReferences,
        ShowCallers,
        GoBack,
        GoForward,
        OutlineSymbols,
        FolderSymbols,
        ConvertFolder,
        BlameLine,
        ShowSourceControl,
        ScmCommit,
        ScmPull,
        ScmPush,
        ScmFetch,
        ScmStash,
        NewBranch,
        FileHistory,
        RepoHistory,
        BlameFile,
        RevertChange,
        CompareLastCommit,
        AiAsk,
        AiPolish,
        AiFix,
        AiShorten,
        AiTranslate,
        AiExplain,
        AiSummarize,
        AiHumanize,
        ToggleAiTells,
        ToggleSensitive,
        ToggleStyleSamples,
        AiCommitMessage,
        AiSettings,
        TogglePreview,
        FormatDocument,
        MinifyJson,
        OpenInBrowser,
        ToggleTerminal,
        NewWindow,
        RenameSymbol,
        CommandPalette,
        ToggleAiInline,
        ToggleChat,
        NewChat,
        SplitEditor,
        ToggleFocusMode,
        CopyAsBbcode,
        CopyAsRoyalRoad,
        CopyAsPlainText,
        ExportBook,
        CloseOtherTabs,
        CloseSavedTabs,
        CloseAllTabs,
        CopyPath,
        CopyRelativePath,
        RevealInFinder,
        ShowProblems,
        CloseWindow,
        NewTerminal,
        RunClaude,
        RunCodex,
        TermCopy,
        TermPaste,
        TermClear,
        About,
        Hide,
        HideOthers,
        ShowAll,
        Minimize,
        Quit,
    ]
);

/// File → Open Recent → a file.
#[derive(Clone, PartialEq, Debug, Action)]
#[action(namespace = mojipad, no_json)]
pub struct OpenRecent {
    pub path: PathBuf,
}

/// Open a link clicked in a preview.
#[derive(Clone, PartialEq, Debug, Action)]
#[action(namespace = mojipad, no_json)]
pub struct OpenLink {
    pub url: String,
}

/// Check or uncheck a Markdown task clicked in the preview (the `[ ]`
/// marker's byte range in the source).
#[derive(Clone, PartialEq, Debug, Action)]
#[action(namespace = mojipad, no_json)]
pub struct ToggleTask {
    pub checked: bool,
    pub start: usize,
    pub end: usize,
}

/// Cmd on macOS, Ctrl elsewhere.
macro_rules! k {
    ($key:literal) => {
        if cfg!(target_os = "macos") { concat!("cmd-", $key) } else { concat!("ctrl-", $key) }
    };
}

pub fn init(cx: &mut App) {
    // The components' own words (Cut, Copy, Search…) in the UI language.
    gpui_kit::component::set_locale(tr("zh-CN", "en"));
    // Bindings first: `set_menus` copies shortcuts from the keymap.
    cx.bind_keys([
        KeyBinding::new(k!("n"), NewFile, None),
        KeyBinding::new(k!("shift-n"), NewWindow, None),
        KeyBinding::new(k!("shift-w"), CloseWindow, None),
        KeyBinding::new(k!(","), OpenSettings, None),
        KeyBinding::new(k!("o"), OpenFile, None),
        KeyBinding::new(k!("shift-o"), OpenFolder, None),
        KeyBinding::new(k!("p"), QuickOpen, None),
        KeyBinding::new("f5", RunProject, None),
        KeyBinding::new("f6", TestCurrent, None),
        KeyBinding::new("shift-f5", RepeatTask, None),
        KeyBinding::new(k!("alt-shift-p"), PreviousProject, None),
        KeyBinding::new(k!("alt-shift-p"), PreviousProject, Some("Input")),
        KeyBinding::new(k!("alt-p"), SwitchProject, None),
        KeyBinding::new(k!("alt-p"), SwitchProject, Some("Input")),
        KeyBinding::new(k!("shift-p"), CommandPalette, None),
        KeyBinding::new(k!("\\"), SplitEditor, None),
        KeyBinding::new(k!("shift-enter"), ToggleFocusMode, None),
        KeyBinding::new(k!("shift-enter"), ToggleFocusMode, Some("Input")),
        KeyBinding::new(k!("\\"), SplitEditor, Some("Input")),
        KeyBinding::new(k!("shift-p"), CommandPalette, Some("Input")),
        KeyBinding::new("f1", CommandPalette, None),
        KeyBinding::new(k!("b"), ToggleSidebar, None),
        KeyBinding::new("ctrl-shift-g", ShowSourceControl, None),
        // Also in the editor, over its own Ctrl+K (delete to line end).
        KeyBinding::new(k!("k"), AiAsk, None),
        #[cfg(target_os = "macos")]
        KeyBinding::new("cmd-ctrl-i", ToggleChat, None),
        #[cfg(target_os = "macos")]
        KeyBinding::new("cmd-ctrl-i", ToggleChat, Some("Input")),
        #[cfg(not(target_os = "macos"))]
        KeyBinding::new("ctrl-alt-i", ToggleChat, None),
        #[cfg(not(target_os = "macos"))]
        KeyBinding::new("ctrl-alt-i", ToggleChat, Some("Input")),
        KeyBinding::new(k!("k"), AiAsk, Some("Input")),
        KeyBinding::new(k!("shift-v"), TogglePreview, None),
        KeyBinding::new(k!("shift-v"), TogglePreview, Some("Input")),
        KeyBinding::new("alt-shift-f", FormatDocument, None),
        KeyBinding::new("alt-shift-f", FormatDocument, Some("Input")),
        KeyBinding::new("ctrl-`", ToggleTerminal, None),
        KeyBinding::new("ctrl-shift-`", NewTerminal, None),
        #[cfg(target_os = "macos")]
        KeyBinding::new("cmd-c", TermCopy, Some("Terminal")),
        #[cfg(target_os = "macos")]
        KeyBinding::new("cmd-v", TermPaste, Some("Terminal")),
        #[cfg(target_os = "macos")]
        KeyBinding::new("cmd-k", TermClear, Some("Terminal")),
        #[cfg(not(target_os = "macos"))]
        KeyBinding::new("ctrl-shift-c", TermCopy, Some("Terminal")),
        #[cfg(not(target_os = "macos"))]
        KeyBinding::new("ctrl-shift-v", TermPaste, Some("Terminal")),
        // Code navigation.
        KeyBinding::new("f12", GoToDef, None),
        KeyBinding::new("f2", RenameSymbol, None),
        KeyBinding::new("f2", RenameSymbol, Some("Input")),
        KeyBinding::new("ctrl-space", gpui_kit::component::input::ShowCompletions, Some("Input")),
        KeyBinding::new(k!("shift-m"), ShowProblems, None),
        KeyBinding::new("shift-f12", FindReferences, None),
        KeyBinding::new("alt-shift-h", ShowCallers, None),
        KeyBinding::new(k!("r"), OutlineSymbols, None),
        KeyBinding::new(k!("t"), FolderSymbols, None),
        #[cfg(target_os = "macos")]
        KeyBinding::new("ctrl--", GoBack, None),
        #[cfg(target_os = "macos")]
        KeyBinding::new("ctrl-shift--", GoForward, None),
        #[cfg(not(target_os = "macos"))]
        KeyBinding::new("alt-left", GoBack, None),
        #[cfg(not(target_os = "macos"))]
        KeyBinding::new("alt-right", GoForward, None),
        KeyBinding::new(k!("s"), SaveFile, None),
        KeyBinding::new(k!("shift-s"), SaveFileAs, None),
        KeyBinding::new(k!("w"), CloseTab, None),
        KeyBinding::new(k!("alt-t"), CloseOtherTabs, None),
        KeyBinding::new(k!("alt-c"), CopyPath, None),
        KeyBinding::new(k!("alt-shift-c"), CopyRelativePath, None),
        KeyBinding::new(k!("alt-r"), RevealInFinder, None),
        KeyBinding::new("ctrl-tab", NextTab, None),
        KeyBinding::new("ctrl-shift-tab", PrevTab, None),
        KeyBinding::new(k!("shift-]"), NextTab, None),
        KeyBinding::new(k!("shift-["), PrevTab, None),
        #[cfg(target_os = "macos")]
        KeyBinding::new("cmd-l", GoToLine, None),
        #[cfg(not(target_os = "macos"))]
        KeyBinding::new("ctrl-g", GoToLine, None),
        KeyBinding::new("alt-z", ToggleSoftWrap, None),
        // Find bar (the editor's own bindings only work while it has focus).
        KeyBinding::new(k!("f"), Search, None),
        // ⇧⌘F finds in folder (as in VS Code / Sublime); ⌥⌘F replaces. Also
        // in the editor's context, overriding its own ⇧⌘F = Replace.
        #[cfg(target_os = "macos")]
        KeyBinding::new("cmd-alt-f", Replace, None),
        #[cfg(target_os = "macos")]
        KeyBinding::new("cmd-alt-f", Replace, Some("Input")),
        KeyBinding::new(k!("shift-f"), FindInFolder, None),
        KeyBinding::new(k!("shift-f"), FindInFolder, Some("Input")),
        #[cfg(not(target_os = "macos"))]
        KeyBinding::new("ctrl-h", Replace, None),
        #[cfg(target_os = "macos")]
        KeyBinding::new("cmd-g", FindNext, None),
        #[cfg(target_os = "macos")]
        KeyBinding::new("cmd-shift-g", FindPrevious, None),
        KeyBinding::new("f3", FindNext, None),
        KeyBinding::new("shift-f3", FindPrevious, None),
        KeyBinding::new(k!("alt-c"), ToggleFindCase, Some("FindBar")),
        KeyBinding::new(k!("alt-w"), ToggleFindWord, Some("FindBar")),
        KeyBinding::new(k!("alt-r"), ToggleFindRegex, Some("FindBar")),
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
    set_menus(cx, &[]);
}

/// "name — ~/parent/dir" for the Open Recent menu.
fn recent_label(p: &Path) -> String {
    let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.display().to_string());
    let Some(dir) = p.parent() else { return name };
    let dir = match dirs::home_dir().and_then(|h| dir.strip_prefix(&h).ok().map(Path::to_path_buf)) {
        Some(rel) if rel.as_os_str().is_empty() => "~".to_string(),
        Some(rel) => format!("~{}{}", std::path::MAIN_SEPARATOR, rel.display()),
        None => dir.display().to_string(),
    };
    format!("{name} — {dir}")
}

/// Build the menu bar; `recent` fills File → Open Recent.
pub fn set_menus(cx: &mut App, recent: &[PathBuf]) {
    cx.set_menus(menu_bar(recent));
}

/// Every menu command, "Menu: Item", for the command palette.
pub fn commands() -> Vec<(String, Box<dyn Action>)> {
    fn walk(prefix: &str, items: Vec<MenuItem>, out: &mut Vec<(String, Box<dyn Action>)>) {
        for item in items {
            match item {
                MenuItem::Action { name, action, .. } => {
                    if !out.iter().any(|(_, a)| a.partial_eq(&*action)) {
                        out.push((format!("{prefix}{name}"), action));
                    }
                }
                // Open Recent lists files; Quick Open covers them.
                MenuItem::Submenu(m) if m.name.as_ref() != tr("打开最近", "Open Recent") => walk(&format!("{prefix}{}{}", m.name, tr("：", ": ")), m.items, out),
                _ => {}
            }
        }
    }
    let mut out = Vec::new();
    for m in menu_bar(&[]) {
        let prefix = format!("{}{}", m.name, tr("：", ": "));
        walk(&prefix, m.items, &mut out);
    }
    out
}

/// The menu bar; `recent` fills File → Open Recent.
fn menu_bar(recent: &[PathBuf]) -> Vec<Menu> {
    let mut menus = Vec::new();
    #[cfg(target_os = "macos")]
    menus.push(Menu::new("Mojipad").items([
        MenuItem::action(tr("关于 Mojipad", "About Mojipad"), About),
        MenuItem::separator(),
        MenuItem::action(tr("设置…", "Settings…"), OpenSettings),
        MenuItem::separator(),
        MenuItem::action(tr("隐藏 Mojipad", "Hide Mojipad"), Hide),
        MenuItem::action(tr("隐藏其他", "Hide Others"), HideOthers),
        MenuItem::action(tr("全部显示", "Show All"), ShowAll),
        MenuItem::separator(),
        MenuItem::action(tr("退出 Mojipad", "Quit Mojipad"), Quit),
    ]));
    let mut file = vec![
        MenuItem::action(tr("新建", "New"), NewFile),
        MenuItem::action(tr("新建窗口", "New Window"), NewWindow),
        MenuItem::action(tr("打开…", "Open…"), OpenFile),
        MenuItem::action(tr("打开文件夹…", "Open Folder…"), OpenFolder),
        MenuItem::action(tr("打开远程文件（SSH）…", "Open Remote File (SSH)…"), OpenRemote),
        MenuItem::submenu(Menu::new(tr("打开最近", "Open Recent")).items({
            let mut items: Vec<MenuItem> = recent
                .iter()
                .map(|p| MenuItem::action(recent_label(p), OpenRecent { path: p.clone() }))
                .collect();
            if !items.is_empty() {
                items.push(MenuItem::separator());
            }
            items.push(MenuItem::action(tr("清除列表", "Clear Menu"), ClearRecent));
            items
        })),
        MenuItem::action(tr("切换项目…", "Switch Project…"), SwitchProject),
        MenuItem::action(tr("工具面板","Tools Panel"), ToggleStudio),
        MenuItem::action(tr("运行项目","Run Project"), RunProject),
        MenuItem::action(tr("测试当前函数","Test Current Function"), TestCurrent),
        MenuItem::action(tr("重跑任务","Repeat Task"), RepeatTask),
        MenuItem::action(tr("切回上一个项目", "Previous Project"), PreviousProject),
        MenuItem::submenu(Menu::new(tr("项目", "Projects")).items([
            MenuItem::action(tr("存为项目…", "Save as Project…"), SaveProject),
            MenuItem::action(tr("编辑项目列表", "Edit Project List"), EditProjects),
            MenuItem::separator(),
            MenuItem::action(tr("从 VS Code 导入项目", "Import Projects from VS Code"), ImportProjects),
        ])),
        MenuItem::separator(),
        MenuItem::action(tr("保存", "Save"), SaveFile),
        MenuItem::action(tr("另存为…", "Save As…"), SaveFileAs),
        MenuItem::action(tr("从磁盘重新载入", "Reload from Disk"), ReloadFromDisk),
        MenuItem::action(tr("比较…", "Compare With…"), CompareWith),
        MenuItem::submenu(Menu::new(tr("导出", "Export")).items([
            MenuItem::action(tr("复制为巴哈姆特 BBCode", "Copy as Bahamut BBCode"), CopyAsBbcode),
            MenuItem::action(tr("复制为 Royal Road HTML", "Copy as Royal Road HTML"), CopyAsRoyalRoad),
            MenuItem::action(tr("复制为纯文本（段首缩进）", "Copy as Plain Text (Indented)"), CopyAsPlainText),
            MenuItem::separator(),
            MenuItem::action(tr("导出全书（novel.toml）", "Export Book (novel.toml)"), ExportBook),
        ])),
        MenuItem::separator(),
        MenuItem::action(tr("在文件夹中查找…", "Find in Folder…"), FindInFolder),
        MenuItem::action(tr("把文件夹转为 UTF-8…", "Convert Folder to UTF-8…"), ConvertFolder),
        MenuItem::separator(),
        MenuItem::action(tr("关闭标签页", "Close Tab"), CloseTab),
        MenuItem::action(tr("关闭其他标签页", "Close Other Tabs"), CloseOtherTabs),
        MenuItem::action(tr("关闭已保存的标签页", "Close Saved Tabs"), CloseSavedTabs),
        MenuItem::action(tr("关闭全部标签页", "Close All Tabs"), CloseAllTabs),
        MenuItem::action(tr("关闭窗口", "Close Window"), CloseWindow),
        MenuItem::action(tr("关闭文件夹", "Close Folder"), CloseFolder),
    ];
    if !cfg!(target_os = "macos") {
        file.push(MenuItem::separator());
        file.push(MenuItem::action(tr("设置…", "Settings…"), OpenSettings));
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
        MenuItem::action(tr("查找下一个", "Find Next"), FindNext),
        MenuItem::action(tr("查找上一个", "Find Previous"), FindPrevious),
        MenuItem::action(tr("跳转到行…", "Go to Line…"), GoToLine),
        MenuItem::separator(),
        MenuItem::action(tr("格式化文档", "Format Document"), FormatDocument),
        MenuItem::action(tr("压缩 JSON", "Minify JSON"), MinifyJson),
        MenuItem::separator(),
        MenuItem::action(tr("修复乱码", "Repair Garbled Text"), RepairMojibake),
    ]));
    menus.push(Menu::new(tr("转到", "Go")).items([
        MenuItem::action(tr("后退", "Back"), GoBack),
        MenuItem::action(tr("前进", "Forward"), GoForward),
        MenuItem::separator(),
        MenuItem::action(tr("转到文件…", "Go to File…"), QuickOpen),
        MenuItem::action(tr("转到当前文件里的符号…", "Go to Symbol in File…"), OutlineSymbols),
        MenuItem::action(tr("转到文件夹里的符号…", "Go to Symbol in Folder…"), FolderSymbols),
        MenuItem::separator(),
        MenuItem::action(tr("转到定义", "Go to Definition"), GoToDef),
        MenuItem::action(tr("查找引用", "Find References"), FindReferences),
        MenuItem::action(tr("显示调用者", "Show Callers"), ShowCallers),
        MenuItem::separator(),
        MenuItem::action(tr("重命名符号…", "Rename Symbol…"), RenameSymbol),
        MenuItem::action(tr("快速修复…", "Quick Fix…"), gpui_kit::component::input::ToggleCodeActions),
        MenuItem::action(tr("问题", "Problems"), ShowProblems),
    ]));
    menus.push(Menu::new(tr("版本控制", "Source Control")).items([
        MenuItem::action(tr("显示版本控制", "Show Source Control"), ShowSourceControl),
        MenuItem::action(tr("提交", "Commit"), ScmCommit),
        MenuItem::separator(),
        MenuItem::action(tr("拉取 / 更新", "Pull / Update"), ScmPull),
        MenuItem::action(tr("推送", "Push"), ScmPush),
        MenuItem::action(tr("获取", "Fetch"), ScmFetch),
        MenuItem::separator(),
        MenuItem::action(tr("新建分支…", "New Branch…"), NewBranch),
        MenuItem::action(tr("储藏全部修改", "Stash All Changes"), ScmStash),
        MenuItem::separator(),
        MenuItem::action(tr("文件历史", "File History"), FileHistory),
        MenuItem::action(tr("仓库历史", "Repository History"), RepoHistory),
        MenuItem::action(tr("逐行追溯（谁改的）", "Blame"), BlameFile),
        MenuItem::action(tr("这一行最后是谁改的", "Who Changed This Line"), BlameLine),
        MenuItem::separator(),
        MenuItem::action(tr("与上次提交比较", "Compare with Last Commit"), CompareLastCommit),
        MenuItem::action(tr("还原光标处的修改", "Revert Change at Caret"), RevertChange),
    ]));
    menus.push(Menu::new("AI").items([
        MenuItem::action(tr("问 AI…", "Ask AI…"), AiAsk),
        MenuItem::separator(),
        MenuItem::action(tr("润色", "Improve Writing"), AiPolish),
        MenuItem::action(tr("改错（错别字和语法）", "Fix Spelling & Grammar"), AiFix),
        MenuItem::action(tr("精简", "Make Shorter"), AiShorten),
        MenuItem::action(tr("翻译（中⇄英）", "Translate (Chinese ⇄ English)"), AiTranslate),
        MenuItem::action(tr("去 AI 味", "Remove AI Tells"), AiHumanize),
        MenuItem::separator(),
        MenuItem::action(tr("解释", "Explain"), AiExplain),
        MenuItem::action(tr("总结", "Summarize"), AiSummarize),
        MenuItem::separator(),
        MenuItem::action(tr("写提交说明", "Write Commit Message"), AiCommitMessage),
        MenuItem::separator(),
        MenuItem::action(tr("AI 对话", "AI Chat"), ToggleChat),
        MenuItem::action(tr("新对话", "New Chat"), NewChat),
        MenuItem::action(tr("边写边补全（代码）", "Suggest While Typing (Code)"), ToggleAiInline),
        MenuItem::action(tr("预测下一处修改", "Predict Next Edit"), ToggleNextEdit),
        MenuItem::action(tr("去 AI 味时附上我的文风样本", "Send My Style Samples with Remove AI Tells"), ToggleStyleSamples),
        MenuItem::separator(),
        MenuItem::action(tr("AI 设置…", "AI Settings…"), AiSettings),
    ]));
    menus.push(Menu::new(tr("显示", "View")).items([
        MenuItem::action(tr("命令面板…", "Command Palette…"), CommandPalette),
        MenuItem::action(tr("左右分屏", "Split Editor"), SplitEditor),
        MenuItem::action(tr("侧边栏", "Sidebar"), ToggleSidebar),
        MenuItem::action(tr("预览（Markdown / HTML）", "Preview (Markdown / HTML)"), TogglePreview),
        MenuItem::action(tr("专注写作", "Focus Mode"), ToggleFocusMode),
        MenuItem::action(tr("标出 AI 腔", "Mark AI Tells"), ToggleAiTells),
        MenuItem::action(tr("标出敏感词", "Mark Sensitive Words"), ToggleSensitive),
        MenuItem::action(tr("用日志视图打开", "Open in Log View"), OpenAsLog),
        MenuItem::action(tr("以十六进制查看", "View as Hex"), ViewAsHex),
        MenuItem::action(tr("在浏览器中打开", "Open in Browser"), OpenInBrowser),
        MenuItem::separator(),
        MenuItem::action(tr("终端", "Terminal"), ToggleTerminal),
        MenuItem::action(tr("新终端", "New Terminal"), NewTerminal),
        MenuItem::action(tr("在终端运行 Claude Code", "Run Claude Code in Terminal"), RunClaude),
        MenuItem::action(tr("在终端运行 Codex", "Run Codex in Terminal"), RunCodex),
        MenuItem::separator(),
        MenuItem::action(tr("自动换行", "Word Wrap"), ToggleSoftWrap),
        MenuItem::action(tr("行号", "Line Numbers"), ToggleLineNumbers),
        MenuItem::action(tr("Vim 模式", "Vim Mode"), ToggleVimMode),
        MenuItem::separator(),
        MenuItem::action(tr("放大", "Zoom In"), ZoomIn),
        MenuItem::action(tr("缩小", "Zoom Out"), ZoomOut),
        MenuItem::action(tr("实际大小", "Actual Size"), ZoomReset),
    ]));
    menus.push(Menu::new(tr("帮助", "Help")).items([MenuItem::action(tr("性能…", "Performance…"), ShowPerformance)]));
    menus.push(Menu::new(tr("窗口", "Window")).items([
        MenuItem::action(tr("最小化", "Minimize"), Minimize),
        MenuItem::separator(),
        MenuItem::action(tr("下一个标签页", "Next Tab"), NextTab),
        MenuItem::action(tr("上一个标签页", "Previous Tab"), PrevTab),
    ]));
    menus
}
