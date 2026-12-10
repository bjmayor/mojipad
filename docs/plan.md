# Mojipad方案 — 2026-12-08

## 定位

**一句话**：双击任何文本文件 —— 秒开、不乱码、不丢内容。

- 主要用户：程序员和技术人员；Mac/Linux 上缺一个免费跨平台的「Notepad++」。
- 场景：快速查看和编辑**单个文件**（日志、配置、JSON/CSV、别人发来的 GBK 文件、几百 MB 的大日志），不做 IDE。
- 学谁：EditPlus/Notepad++（轻、快、实用）、CotEditor（编码处理最严谨）、Sublime（速度）、fresh（大文件技术）、Notepad--（内置对比在国内很受欢迎）。

## 卖点（按优先级）

1. **不乱码**：BOM → UTF-8 校验 → 无 BOM 的 UTF-16 → 文件内声明的编码（`<meta charset>` / `coding:`）→ chardetng + 根据系统语言加权；状态栏显示识别结果、可信度和前 3 个候选，点一下就能预览切换；手动改过的编码按文件记住；能识别并修复「锟斤拷 / 鏂囦欢」这类乱码；短 GBK 文本专门优化。**公开可复现的准确率对比表**（对比 chardet、uchardet、VS Code、Notepad++）。
2. **原样保存**：编码、BOM、换行符原样写回；当前编码写不下的字符先列出来、拒绝静默丢字（学 CotEditor）；GBK 写不下时提示改存 GB18030 或 UTF-8。
3. **大文件秒开**：UTF-8 文件 1GB 以内 1 秒打开（mmap + piece tree + 后台建行索引 + 只排版可见区域，参考 fresh）；非 UTF-8 大文件在后台转码、带进度。
4. **不丢内容**：未保存的标签页在关闭、崩溃、关机后都能恢复。
5. **可信**：不收集使用数据、不需登录、没有 AI、不渲染 Markdown/HTML、更新包签名。

## 功能范围

**v1 必须有**：多标签；新建/打开/保存/另存为；查找替换（正则）；跳转到行；撤销重做；语法高亮；列选择；自动换行；缩放；深色模式；状态栏（行列、编码、换行符，都能点）；文件被外部修改时提醒或自动重载；拖放打开；macOS「打开方式」和双击打开、Windows/Linux 文件关联；单实例（新开的文件进入已开窗口的标签页）。

**v1.1**：文件对比（标签对标签、文件对磁盘版本、文件对剪贴板）；在文件夹中查找；批量把文件夹转成 UTF-8（先预演）。

**不做**：LSP 或 IDE 功能、插件系统、AI、Markdown 预览、Vim 模式、协作、遥测、任何政治或信创相关的定位。

## 技术栈

- **首选：gpui（`gpui-pre` 0.3.16）+ gpui-component 0.13**（Longbridge，Apache-2.0，2.2 万 star，2026-12-07 刚发布）。
  - 编辑器组件基于 rope，带 tree-sitter 和输入法支持。
  - macOS/Windows 用系统原生的文字排版（CoreText/DirectWrite），中日韩文字显示效果最好。
  - 自带 `on_open_urls`，Finder「打开方式」不用自己写。
- **备选：egui 0.38 + 自己写编辑器控件**（只排版可见区域）。还要自己补 winit 不支持的「打开方式」、自己修输入法问题。
- **编码**：`encoding_rs` + `chardetng`。UTF-16 自己编码；不在乎就写 `&#NNNN;` 的那个默认行为要绕开。**已完成，16 个测试通过（`src/encoding.rs`）。**
- **其他**：notify（监视文件变化）、本地 socket（单实例）、memmap2（大文件）。

## 主要风险和对策

| 风险 | 对策 |
|---|---|
| gpui 正式独立发布时 API 会大改 | 版本锁死；把编辑器核心（缓冲区、编码、搜索）写成和 UI 无关的独立 crate |
| 中文输入法 bug（Linux fcitx5/XIM、Windows 搜狗） | 第一天就测；在 macOS 系统拼音、搜狗、微软拼音、fcitx5 上都要过 |
| gpui-component 编辑器只验证过 20 万行 | 大文件走自己写的第二套存储（piece tree + mmap） |
| 读屏软件支持不成熟 | 先如实写进 README |

## 里程碑

0. **技术验证（1–2 天）**：用 gpui-component 写一个最小编辑器，验证：① macOS 系统拼音和搜狗输入；② 打开、滚动、编辑 100MB 文件；③ Finder 双击打开；④ 启动时间和包体积。不通过就换 egui。
1. **M1 核心编辑器**：标签、文件读写、编码、查找替换、状态栏、会话恢复。
2. **M2 大文件**：piece tree + mmap，1GB 文件秒开。
3. **M3 编码卖点**：可信度和候选预览、乱码修复、编码语料库和准确率基准。
4. **M4 发布**：三平台签名打包 + CI、Homebrew tap、winget/Scoop、中英双语 README 和演示 GIF，然后发 Show HN、V2EX、HelloGitHub、阮一峰周刊。

## 技术验证结果（2026-12-08，M1 Mac，release 构建，gpui-kit 0.13 / gpui-pre 0.3.16）

| 项目 | 结果 |
|---|---|
| 启动到首帧 | 冷启动 2.1s（只在第一次），之后 250–620ms |
| 10MB UTF-8 日志 | 读 + 解码 + 载入 24ms |
| 100MB UTF-8 日志（85.8 万行） | 读 28–50ms，解码 65–104ms，载入编辑器 266–331ms，内存约 75MB |
| 跳到末尾 / 中间 | 17–36ms / 8ms |
| 在 100MB 文件末尾 / 中间打字 | 每次约 10–11ms（一帧约 8ms） |
| Finder「打开方式」（未启动 + 已运行） | ✅ `on_open_urls`，需要 .app 里的 `CFBundleDocumentTypes` |
| 中日韩显示 | ✅ 等宽字体 + 中文回退正常 |
| 二进制体积 | 16MB（未带语法高亮） |
| 中文输入法 | ⏳ 等用户实测 |

顺便发现并修复：系统语言为简体中文时，短 Big5 文件被识别成 GBK（chardetng 偏向本地区编码，而 GBK 能“干净”地解码 Big5 字节）。修法：在 CJK 候选里按「可读性」重新排序（汉字是否落在 GB2312 / Big5 一级常用字区，日文编码允许假名、韩文编码允许谚文）。已知局限：EUC-KR 的谚文字节正好落在 GB2312 一级字区，带简体中文偏向时无法区分，留给 M3 用双字组合统计解决。

## M1 进度（2026-12-08）

已完成：多标签；新建/打开/保存/另存为；关闭有修改的标签时询问；退出不询问，未保存内容自动存进会话，重启后恢复（hot exit）；状态栏可点的编码菜单（换编码重新打开 / 改变保存编码 / BOM）和换行符菜单；保存时写不下的字符先列出来，再提供 GB18030 / UTF-8；二进制文件或解码出错的文件只读打开，可点「仍要编辑」；文件被外部修改时，没改过的自动重载，改过的给出提示；跳转到行（⌘L）；自动换行（⌥Z）；行号；缩放（⌘= / ⌘- / ⌘0）；原生菜单；拖放打开；Finder「打开方式」；syntect 语法高亮（8MB 以上关闭）；中英文界面跟随系统。

测试：core 21 个单元测试 + 5 个 UI 集成测试（无窗口环境下用真实按键驱动）。

还没做：最近打开的文件；Windows/Linux 单实例；查找替换的正则（内置搜索面板只支持区分大小写）；未命名文件保存时弹出的系统对话框还没测；正式打包、签名、图标（放到 M4）。

## M3 进度（2026-12-08）

**识别内核**（`crates/mojipad-core`）
- 识别顺序：BOM → 无 BOM 的 UTF-16 → 合法 UTF-8（纯 ASCII 时看文件声明；ISO-2022-JP 靠转义序列识别）→ 文件里声明的编码（`<meta charset>`、`<?xml encoding?>`、`@charset`、`coding:`、`fileencoding=`，且能无错解码才采纳）→ chardetng + 系统语言加权 → 对 GBK/Big5/Shift_JIS/EUC-JP/EUC-KR 按常用字频率重排。
- 每次识别给出：结果、可信度（确定/高/中/低）、依据、最多 4 个能无错解码的候选。
- 字频表：从 Wikipedia 摘要统计（`tools/corpus/fetch.py` + `freq.py`，生成 `lang_data.rs`，约 25KB）；中文另混入一份常用字表，弥补百科里日常用字（我、你、吧、呢）偏少。训练语料和测试语料不重叠。
- 解决了 M1 遗留问题：简体中文系统上 EUC-KR 韩文被认成 GBK。
- GBK 文件里有四字节序列时自动标为 GB18030，保证原样写回。

**界面**
- 状态栏编码菜单：显示自动识别结果、可信度、依据；列出候选编码和各自解码出的一行预览，点一下用它重新打开。
- 可信度低时，编辑区上方直接并排显示各候选的预览，点正确的那个即可；「当前的没问题」会记住。
- 手动选过的编码按文件记住（`encodings.json`，最多 2000 条）。

**乱码修复**（`mojibake.rs`）
- 能修：UTF-8 被当成 GBK/Big5/Shift_JIS/EUC-KR/Latin-1 读过再保存（「鏂囦欢」「cafÃ©」「æ–‡ä»¶」），以及 GBK/Big5/Shift_JIS/EUC-KR 被当成 Latin-1（「ÖÐÎÄ」）。
- 逐行修复，只改明显变得更通顺的行；错误转换时丢掉的末尾字节显示为 �，其余照样修好。
- 打开时自动发现并提示；也可在「编辑 → 修复乱码」手动触发。修复可撤销，不保存就不写盘。
- 「锟斤拷」和 � 无法恢复，只提示原因。

**顺带修复的严重问题**：只读打开的文件（二进制、解码出错）按 ⌘S 仍会写盘。原来的测试是碰巧通过的。现在只读文件拒绝保存，除非先点「仍要编辑」。

**准确率基准**（详见 [benchmark.md](benchmark.md)）：15 种语言 17 种编码，5100 个 10–1000 字的真实文本片段；对比 chardetng（Firefox）、chardet、charset-normalizer、uchardet（Notepad++）、jschardet（VS Code）。
- 不给系统语言：Mojipad 96.4%，和 chardetng 持平；chardet/jschardet 94.6%，uchardet 88.6%，charset-normalizer 71.1%。
- 在简中/繁中/日文/韩文系统上：Mojipad 96.1%，chardetng 加同样的语言提示只有 57–83%（例如简中系统下 Big5、Shift_JIS、EUC-KR 全错，德语被读成「黚er」）。
- 乱码修复：5100 段正常文本 0 误报；故意弄乱的文本（UTF-8 当 GBK、UTF-8 当 Latin-1、GBK/Big5/日文/韩文当 Latin-1）在没丢字节时 89–100% 一字不差修回，修错 ≤0.3%。
- 跑基准时发现并修好两个问题：① ASCII 文本末尾单个 Latin-1 字节（「rediffusé」）被误当成截断的 UTF-8；② 东亚系统下西欧文本被系统语言偏向拉成 GBK，现在 CJK 读法不通顺时改用无偏向的判断。

**测试**：core 47 个单元测试，UI 集成测试 7 个（新增：手动编码被记住、乱码修复和撤销）。

## v1 收尾（2026-12-08）

- **查找替换**：自己的查找栏，替换掉 gpui-kit 内置面板（只支持纯文本）。
  - 支持正则、区分大小写、全字匹配；替换支持 `$1`、`$&`、`\n`。
  - 所有结果都高亮，当前结果加深并加框，滚动条上有标记。
  - ⌘G / F3 查找下一个；全部替换一次就能撤销。
  - 匹配逻辑在 `mojipad-core/src/find.rs`。
- **最近打开的文件**：文件 → 打开最近，最多 20 个，保存在 `recent.json`。文件已不存在的，点击后从列表移除。
- **列选择**：gpui-kit 已经支持，写进 README：⌥⇧ 拖动、⌥ 点击、⌘⌥↑↓。

v1 计划里的功能都做完了。下一步是 v1.1：文件对比、在文件夹中查找、文件夹批量转 UTF-8。

## Vim 模式（2026-12-08）

用户要求加 Vim 模式和 Git/SVN（只看不改，用户 2026-12-08 选定）。顺序：Vim → 文件对比 + Git/SVN → 在文件夹中查找、批量转码。

Vim 模式在「显示」菜单打开，默认关闭。
- **引擎**：`mojipad-core/src/vim.rs`，纯逻辑。它只通过 `Buf` 读取文本，按键后返回一串 Effect（移动、选择、编辑、切换模式……），由界面按顺序执行。
- **按键拦截**：在 app 层用 `intercept_keystrokes`，按键先给 Vim 引擎处理，再轮到编辑器的快捷键。引擎处理了的按键会停止传递，不会被当成文字输入。
- **界面**：块状光标是一个覆盖光标下字符的范围装饰；状态栏显示当前模式；`:` 命令行放在状态栏上方。
- **复用查找栏**：`/` 打开查找栏（正则模式），`n` 和 `*` 用的也是查找栏的匹配。
- **支持范围**：模式、移动、操作符和文本对象、`.` 重复、`:w/:q/:wq/:N/:s`（Vim 正则会转成 Rust 正则）。
- **还没做**：寄存器（只有一个无名寄存器，并且和系统剪贴板同步）、宏、标记（mark）、`Ctrl-V` 块选择、H/M/L。

## 文件对比和 Git/SVN（2026-12-08）

- **对比算法**：`mojipad-core/src/diff.rs`，基于 similar crate。行级用 Patience 算法并设 2 秒超时，行内用逐字符 Myers。
- **对比视图**：左右两个只读编辑器。
  - **对齐**：用 gpui-kit 的 Spacer 在较短的一侧补空行，两侧都关闭自动换行。
  - **着色**：改动的行用 LineDecoration 着色，改动的字词用 RangeDecoration 高亮。
  - **同步滚动**：每帧比较两侧的滚动位置，哪一侧变了就让另一侧跟上。
  - 对比标签页不保存，也不写入会话。
- **Git/SVN**：`mojipad-core/src/vcs.rs` 调用 git/svn 命令，只读。
  - **取上次提交的版本**：`git show HEAD:./name`、`svn cat -r BASE`。
  - **分支**：`symbolic-ref`、`svn info --show-item relative-url`。
  - **逐行追溯**：`git blame --porcelain -L`、`svn blame -v`。
  - **找命令**：从 Finder 启动的 app 拿到的 PATH 很短，所以还会到 Homebrew 的目录里找。没装 Xcode 命令行工具时不运行 /usr/bin/git，因为它会弹出安装对话框。
  - **何时刷新**：打开文件、保存、窗口切回前台时在后台刷新。编辑后 250ms 重新算行号旁的标记。超过 4MB 的文件不标记。
- **还没做**：恢复某一处改动、在分支之间比较、对比视图里直接编辑。

## 文件夹工具（2026-12-08）

- **核心代码**：`mojipad-core/src/folder.rs`。
  - 用 `ignore` crate 遍历文件夹（就是 ripgrep 用的那个），遵守 .gitignore，跳过隐藏文件和 node_modules/target 等目录，单个文件不超过 64MB。
  - **查找**：每个文件先自动识别编码再搜索，所以 GBK/Big5 文件也能搜到。每个文件一有结果就推送给界面，总数到 10000 条为止。
  - **转 UTF-8**：分两步。
    1. `plan_utf8` 预演：列出非 UTF-8、非 ASCII、解码无错误的文件，附上编码、把握程度和预览。
    2. `convert_to_utf8` 逐个转换：直接对原始字节转码（换行符不动），解码有任何错误就拒绝。转换前先把原文件备份到 `<数据目录>/backups/<时间>/`。
- **界面**：两个工具各占一个标签页（`Doc.panel`），结果列表用 uniform_list 显示。
  - 转换时跳过已打开且有未保存修改的文件。已打开但没修改的文件，转换后按 UTF-8 重新载入，并清掉为它记住的编码。
- **快捷键调整**：⇧⌘F 改为「在文件夹中查找」，和 VS Code、Sublime 一致；替换改为 ⌥⌘F。Windows 上是 Ctrl+Shift+F 和 Ctrl+H。
- **截图注意**：窗口在后台被遮住时，macOS 上的 gpui 不重绘。所以截图用的调试钩子要同步准备好数据。

## 打开文件夹（2026-12-09）

- **打开方式**：「文件 → 打开文件夹」（⇧⌘O），或者把文件夹拖进窗口，或者运行 `mojipad .`，或者在 Finder 里用「打开方式」。
  - Finder：Info.plist 声明了 public.folder（Viewer，Alternate）。
  - Windows：注册表 Directory\shell 和 Directory\Background\shell。
  - Linux：.desktop 文件声明了 inode/directory。
  - 实现上，`open_path` 遇到目录时就打开文件夹。
- **侧边栏文件树**：自己用 uniform_list 实现。gpui-kit 自带的 Tree 要一次给出整棵树，而且没有子项的目录会被当成文件。
  - 每个目录展开时才读取，列目录在 `mojipad-core/src/tree.rs`。
  - .gitignore 忽略的文件变灰：用 `ignore` 的 max_depth(1) 遍历一次，不在结果里的就是被忽略的。
  - 排序：目录在前，名字按自然顺序。
  - 窗口重新激活、保存为新路径时刷新。宽度可以拖动调整（gpui-kit 的 resizable）。
- **⌘P 快速打开**：模糊匹配算法在 `mojipad-core/src/fuzzy.rs`，文件名里的匹配、词首、连续字符加分。
  - 有文件夹时，候选是文件夹里的全部文件（遵守 .gitignore，最多 10 万个）；没有文件夹时，候选是打开的标签页和最近打开的文件。
  - 上下键由 app 层的按键拦截处理。
- **会话**：Session 新增 folder、expanded、sidebar_hidden 三项，都设了 serde 默认值，旧的会话文件照样能读。
- 「在文件夹中查找」和「转 UTF-8」默认使用打开的文件夹。

## 代码阅读（2026-12-09）

定位从「什么文本文件都能打开」扩展成「也能当代码阅读器用」（用户 2026-12-09 决定）。内置索引和 LSP 两种来源都要做；第一批功能：定义、前进后退、引用和调用者、符号大纲和符号搜索、悬停。

第一步（内置索引）已完成：
- **核心代码**：`mojipad-core/src/code.rs`，用 tree-sitter-tags 0.27 加各语言自带的 tags.scm 查询，支持 11 种语言。
  - 补充了查询：Rust 补了 `a::b()`、泛型调用和结构体字面量；C# 的查询里有一个不合法的 `@module` 捕获，已去掉。
  - 定义的注释：取 tags 的 doc 捕获，没有的话就用定义上方的连续注释行。
  - 每个引用都记下它所在的最内层定义，「调用者」就靠这个分组。
  - **索引**：多线程建立，按修改时间增量刷新。gpui-base（229 个文件）约 0.16 秒。
  - 已知限制：宏参数里的调用看不到（tree-sitter 不会把宏参数当代码解析）；按名字匹配，所以同名符号会列出多个候选。
- **界面**：`src/workspace/code.rs`。
  - **⌘ 点击和悬停**：接入编辑器自带的 DefinitionProvider 和 HoverProvider（类型是 lsp_types 0.97），所以以后换成 LSP 也是同一套接口。跳到别的文件走 show_document 回调，回调里先 defer 再导航，因为这时编辑器还在处理点击。
  - **F12 有多个候选时**，复用快速打开浮层列出来选（QuickTarget/QuickMode 已改成通用的）。
  - **前进后退**：栈里记录标签页 id、路径和偏移，最多 200 条。
  - **引用和调用者**：在一个结果标签页里显示，标签页可复用（Panel::Refs）。
  - **大纲和符号搜索**：⌘R 是当前文件（用实时文本），⌘T 是整个文件夹。
  - **索引的生命周期**：打开或恢复文件夹时建立，窗口切回前台时增量刷新，保存文件时更新这个文件。

下一步：LSP 客户端。检测已安装的语言服务器（rust-analyzer、pyright、gopls、typescript-language-server、clangd 等），用 JSON-RPC 通信，同一套界面优先用 LSP 的结果，没有服务器时回到内置索引。

第三步（LSP 客户端）已完成：
- **核心代码**：`mojipad-core/src/lsp.rs`，自己写的精简客户端，没有用框架。
  - 与服务器通信：Content-Length 分帧的 JSON-RPC；读线程负责分发响应，服务器发来的请求（workspace/configuration 等）也回答。
  - $/progress 记成进度文字，显示在状态栏。
  - 请求是阻塞的，在后台线程里发，超时 20 秒；initialize 最多等 60 秒。
  - 位置用 UTF-16，在客户端和 UTF-8 之间互相转换。
  - **找服务器**：rust-analyzer、gopls、clangd、basedpyright/pyright/pylsp、typescript-language-server、ruby-lsp/solargraph、intelephense、csharp-ls、jdtls。也会去 ~/.cargo/bin、~/go/bin、~/.local/bin 和 npm 的全局目录里找。
  - **项目根目录**：从文件往上找项目标志文件（Rust/Go 取最外层的那个）。
- **界面**：`src/workspace/lsp.rs`。
  - 每个（服务器，项目根）启动一个实例，在后台启动；启动期间打开的文档先排队，启动好后一起发 didOpen。
  - **同步**：编辑停下 300ms 后发 didChange（全量文本，内容哈希变了才发）。保存发 didSave，关闭发 didClose。
  - **导航优先问服务器**：F12、⌘ 点击、悬停、引用、调用者（prepareCallHierarchy 加 incomingCalls）、⌘R（documentSymbol）都先问服务器。没有服务器、出错或答案为空时，回到内置索引。⌘T 仍然只用索引。
  - **补充信息**：服务器返回的位置，再从内置索引补上种类（函数、类……）和「在哪个函数里」。为此索引的 Tag 新增了 end_line。
  - 设置 `language_servers`（默认开）。UI 测试里关掉，只有专门的测试会打开它，用真实的 rust-analyzer。
- **测试**：
  - 核心测试实测了 rust-analyzer、clangd、gopls 三个服务器。
  - UI 测试：B::run 和 A::run 同名时，F12 直接跳到正确的那个；调用者只列出真实的那一次调用。

0.4.1（语言服务器好用性）：
- `mojipad-core::servers`：读取登录 shell 的 PATH（`$SHELL -ilc`，一次、后台）+ nvm/fnm/gvm/volta/asdf/mise/Homebrew/CLT 等目录；每个候选跑 `--version`（npm 包读 package.json），rustup 占位符这类跑不起来的剔除；启动时把服务器自己的目录和 node 的目录放到 PATH 前面。
- 一键安装：npm / go install 装到 `<数据目录>/servers/<名字>/<版本>/`；rust-analyzer 用 rustup（没有就下官方二进制）；clangd 在 macOS 调 `xcode-select --install`，其他系统下官方 zip；C# 用 `dotnet tool install`。
- 状态栏按钮：显示服务器和版本；菜单可切换、安装、选路径、按语言关闭；首次缺服务器时弹通知（安装 / 不再提示）。
- 下一步（0.4.2）：项目里的版本文件（rust-toolchain.toml、.nvmrc、.tool-versions、go.mod toolchain、.python-version）和 `.mojipad/settings.json` 固定版本；项目文件只能指定版本、不能指定路径（安全）。

0.5（外观，Material 3）：
- `mojipad-core::appearance`：material-colors（Google material-color-utilities 移植）从一个种子色生成 DynamicScheme，映射到 gpui-component 主题 JSON 的约 100 个界面颜色 + 编辑器/语法高亮；语法色从主色色相起每 60° 一种，按实际背景调整明暗保证 WCAG 对比度（测试覆盖 14 色 × 8 风格 × 6 背景 × 2 对比度）。
- 设置页（⌘,，标签页，gpui-component Settings）：主题（Material / 经典 / 主题文件）、跟随系统/浅/深、颜色色块 + 取色器、风格、对比度、浅色/深色背景（豆沙绿、羊皮纸、纯白、纯黑、自定义）、编辑器字体（等宽字体检测：i/M/W 等宽）、字号、行高、换行、行号、当前行、缩进线、空白字符、界面字号。
- 主题文件：`<数据目录>/themes/*.json`，存在时才监听（测试里不起文件监听线程）；「存为文件」导出当前浅/深两套。
- 修复 Windows 路径：canonicalize 的 `\\?\` 前缀导致 file URI 错误（语言服务器在 Windows 上找不到文档），统一用 `file::canonical`。


## 项目指定版本（2026-12-09）

- `mojipad-core::pins`：从项目根往上找最近的 `.mojipad/settings.json`（`language_servers` 里按服务器名或语言键写版本）、`rust-toolchain(.toml)`、`.nvmrc`/`.node-version`/`.python-version`/`.ruby-version`/`.go-version`、`.tool-versions`、`mise.toml`。
- 安全：项目文件只能给版本（路径会被拒绝并警告）；不执行项目里的 `.venv/bin`、`node_modules/.bin` 等程序。运行时只在用户自己装的版本管理器目录里找（nvm/fnm/volta/asdf/mise/pyenv/rbenv/chruby/gvm/~/sdk）。
- `servers::Want`：语言的服务器版本 pin + 运行时；`discover` 先看指定运行时的 bin（Source::Pinned），Rust 用 `rustup which --toolchain`（RUSTUP_AUTO_INSTALL=0）；`pick`：满足 pin 的 > 用户选的路径 > 第一个。启动时指定运行时排在 PATH 最前，Rust 设 RUSTUP_TOOLCHAIN。
- 缺版本：通知（每会话每个版本一次，可"不再提示"），一键 `install(spec, Some(version))`：npm `pkg@ver`、`go install …@vX`、`rustup toolchain install X --profile minimal --component rust-analyzer`、clangd 按 tag（macOS 提示 brew llvm@N）、dotnet `--version`。状态栏写"（项目要 X）"，菜单列出指定来源（点开文件），pin 满足时其他副本不可选。保存 pin 文件会重读。
- 验证：rust-toolchain 1.87 → 一键装上 1.87 的 rust-analyzer，跳转定义正确（ignored 测试 `pinned_rust_toolchain`）；`.mojipad` 指定 intelephense 1.10 → npm 装上 1.10.4 并启动。
- 未做：项目自带 `.venv` / `node_modules` 里的服务器（需要"信任此项目"机制）；运行时缺失只在菜单显示，不提供安装。

## Git/SVN 版本控制（2026-12-09）

用户选了最全的方案 C（之前只读）。
- `mojipad-core::scm`：`Repo::of`（找 .git / 最上层 .svn）；`state()`（git `status --porcelain=v2 -z --branch`，SVN `svn status`），stage/unstage/discard（未跟踪文件删除）、commit（消息走临时文件，-a / --amend；SVN 指定路径）、branches/switch/create_branch、fetch/pull/push（无上游时 `push -u`）、log（--follow，分页）/show/commit_files/file_at、blame（porcelain / svn --xml）、stash 列表/push -u/apply/pop/drop/show、resolved/abort/continue；冲突块解析 `conflicts` + `resolution` + `line_span`。所有命令：LC_ALL=C、GIT_TERMINAL_PROMPT=0、svn --non-interactive、PATH 带上登录 shell 的（hooks 要用）、超时（本地 60s，网络 5min）。日期用 jiff 转本地时区。
- 测试：真实临时仓库跑完整流程（含合并冲突、bare 远程 push/pull、svnadmin 建的 SVN 仓库）。
- 界面 `src/workspace/scm.rs`：侧边栏「文件 | 版本控制 n」两个标签；分组列表（悬停显示 + − ↶ ✓ 按钮）、分支菜单、拉取/推送、提交框（⌘↩，Textarea 的 PressEnter secondary 事件，不能用 "Input" 上下文的快捷键，否则编辑器里也会触发）、修改上次、正在合并/变基条（继续/中止）、储藏区。历史标签页（左列表右详情，点文件看对比）、追溯标签页、冲突条（保留当前/传入/两者，上下跳转，保存并标记已解决）、还原光标处的修改。文件树按状态上色。刷新时机：打开文件夹、窗口激活、保存、命令完成后。
- 截图：调试钩子 `MOJIPAD_DEBUG_SCM=scm|files|history|file-history|blame`（同步读取，因为后台窗口不重绘）。
- 未做：按行/块暂存（hunk staging）、提交图（graph）、rebase 交互、SVN 切换分支、凭据输入（依赖 ssh-agent / credential helper，不弹密码框）。

## AI（2026-12-09）

用户要内置 AI，先 DeepSeek，再加 MiniMax，Anthropic 也要。设计成「两种接口格式 + 预设」，以后加服务商只是加一个预设。
- `mojipad-core::ai`：`Format::{OpenAi, Anthropic}`；预设 DeepSeek（OpenAI 格式，deepseek-flash）、MiniMax 国内/海外（Anthropic 格式，api.minimaxi.com / api.minimax.io 的 `/anthropic`，MiniMax-M4）、Anthropic（claude-opus-5-5）、自定义（选格式、填地址）。`Settings`（provider + 每个服务商的覆盖项 + 代理）存在 settings.json，不含 Key。
- 请求走系统 curl（和装语言服务器一样，不引网络库）：配置从 stdin 传（`--config -`），Key 不出现在命令行；`write-out` 带状态码；取消时杀进程。流式解析：OpenAI 的 `delta.content` / `reasoning_content`，`<think>…</think>` 拆成思考；Anthropic 的 `text_delta` / `thinking_delta` / `error` / `stop_reason`（max_tokens、refusal）。不流式的整段回复也能解析。
- 按服务商的额外参数：DeepSeek 快速任务关思考（`thinking: disabled`）；Anthropic 官方 + 新 Claude：快速任务 `effort: low`，其他 `thinking: adaptive`（显示摘要），Opus 5 / Fable 5 / Sonnet 5.5 加 `fallbacks: "default"`（拒绝时换模型）；兼容端点只发标准字段，`anthropic-version: 2023-06-01`。
- Key：macOS 钥匙串 / Windows 凭据管理器（keyring 3.6），Linux 和测试/便携数据目录用 0600 的 `ai-keys.json`；没存就读 `DEEPSEEK_API_KEY` / `MINIMAX_API_KEY` / `ANTHROPIC_API_KEY` / `MOJIPAD_AI_KEY`。
- 任务：润色、改错、精简、翻译（看中文多还是英文多决定方向）、解释、总结（用界面语言回答）、自定义指令（没选中 → 在光标处插入，带光标前后 12K 字作上下文）、写提交说明（`Repo::commit_context`：最近 10 条提交标题 + stat + diff，最多 60KB）。`clean_reply` 去掉多余的代码块围栏 / `<text>` 标签，保留原文末尾换行和缩进。
- 界面 `src/workspace/ai.rs`：编辑器下方的 AI 栏（⌘K，也绑在 Input 上下文以覆盖 Ctrl+K）：指令框 + 快捷按钮；结果流式显示，修改类逐词对比（中文按字、英文按词，`word_diff`），替换（可撤销，先核对原文没变，变了就再找一次）/ 插入到下方 / 复制 / 重试 / 放弃，思考过程可展开。版本控制提交框旁 ✨。菜单「AI」。设置页「AI」：服务商、格式（仅自定义）、地址、模型、获取模型列表、Key（保存/删除/获取 Key 链接）、测试连接、代理。
- 测试：核心 13 个（含本机假服务器 + 真 curl 跑两种格式）；UI 测试 `ai_assist`（润色、翻译、光标处插入、错误 Key、提交说明）。真实服务验证：MiniMax 国内 Anthropic 格式和 OpenAI 格式都通（思考拆分正确，模型列表有 M2–M4）。DeepSeek / Claude 没有 Key，未实测。
- 调试钩子 `MOJIPAD_DEBUG_AI=bar|diff|answer|settings`。
- 右键菜单：`Editor::context_menu` 构建器（系统原生菜单），默认的剪切/拷贝/粘贴/全选 + 「AI」子菜单（只读文件里改写类禁用）。顺带 `gpui_kit::component::set_locale` 跟随界面语言，组件自带文字（剪切、搜索…）不再固定英文。
- 未做：侧边栏对话、边打字边补全。

## 预览、格式化和图（2026-12-10）

用户要 Markdown 预览/编辑、JSON 美化、HTML 预览、标签配对、Excalidraw、XMind、Archify；图类选了只读预览，Archify 选了调用户自己装的 CLI。
- `mojipad-core::format`：JSON 按 token 格式化（保持键序、数字原样、注释位置、最多保留一个空行，支持尾逗号），严格校验给出行列；压缩（有注释时拒绝）。HTML/XML 标签扫描（跳过注释、CDATA、`<?`、script/style 内容，HTML 空元素），`matching_tag`。Markdown：`markdown_enter`（列表/任务/引用续行，空项结束列表），`markdown_tables`（按显示宽度对齐，跳过代码块）。
- `mojipad-core::diagram`：Excalidraw 场景解析（矩形/椭圆/菱形/线/箭头/手绘/文字/图片占位/框架，旋转、虚线、箭头样式）；XMind 读取（zip，content.json 或 XMind 8 的 content.xml），`layout` 左右平衡的脑图布局，`outline`；Archify：`archify_home`（ARCHIFY_HOME 或 ~/.agents|.claude|.codex|.cursor|.gemini/skills/archify）、类型来自 schemas/、`<名字>.<类型>.json` 识别、`node bin/archify.mjs render` 渲染到临时目录，错误只保留 Node 的 Error 消息。
- 界面：`src/workspace/preview.rs`（Kind/View、文档上方的条：编辑/并排/预览、在浏览器打开、Archify 渲染；gpui-component TextView 渲染 Markdown/HTML，图片按文件目录解析，链接/任务勾选通过 action 回到工作区；格式化 ⇧⌥F、压缩 JSON；标签配对用 range decoration；Markdown 回车拦截，代码块内不拦）。`src/workspace/drawing.rs`（canvas + PathBuilder 画 Excalidraw 和脑图，拖动平移、⌘/Ctrl+滚轮缩放、适应窗口；XMind 标签页：画布切换、大纲、复制为 Markdown）。右键菜单加「格式化文档」。
- 测试：核心 format 7 个、diagram 6 个（+ ignored `live_archify` 实测用户装的 Archify）；UI 测试 `previews_and_formatting`。截图检查了 Markdown 并排、HTML 并排、Excalidraw、XMind。
- 未做：XML/HTML 美化（空白敏感，风险高）、Excalidraw 手绘风格和图片、XMind 编辑、Mermaid、预览和编辑器滚动同步、XMind 标签页不进会话恢复。

## 替代 VS Code（用户 2026-12-10：VS Code 主要用 AI，偶尔看代码；三种 AI 都用）

路线（用户确认）：内置终端 → AI 对话侧栏（读项目、按确认改多个文件）→ 代码补全（FIM）→ 命令面板 ⇧⌘P、分屏。

### 终端（0.8 之后完成）

- 核心 `mojipad-core::terminal`：alacritty_terminal 0.26 做模拟和 pty（macOS 用 login 包装的登录 shell；设置 `terminal_shell` 可换）；按键编码（xterm 序列、⇧回车 = ESC CR 给 Claude Code 换行、Option 当 Meta）、括号粘贴、OSC 颜色查询 / 窗口大小查询的回答、OSC 52 写剪贴板（不允许读）、`path:line:col` / 网址识别、框线和方块字符表。
- 界面 `src/workspace/terminal.rs`：自绘网格（背景合并、ASCII 连续成段、非 ASCII 逐格贴格子、框线和方块自己画）、光标形状、输入法（EntityInputHandler，候选窗跟随光标）、鼠标选择（单击 / 双击词 / 三击行）、滚轮（鼠标模式上报、备用屏转方向键、否则滚历史）、⌘ 点击链接。
- 按键：拦截器先于快捷键，⌘ 和 ⌃⇧ 组合、⌃\`、⌃Tab 留给应用，其余控制键给程序；纯文本走输入法。
- 轮询（16ms 忙 / 50ms 闲）：重绘、标题、退出即关闭标签；每秒检查打开的文件，输出停 0.8s 后刷新文件树和版本控制。重新载入文件时焦点留在原处（修了：以前会抢到编辑器里）。
- 不做（暂时）：重启后恢复终端、分屏终端、kitty 键盘协议、双线框线自绘。

### 多窗口（用户 2026-12-10 要求：像 VS Code 一样同时开多个项目）

- `src/windows.rs`：一个进程多个窗口的登记表（gpui Global）。每个窗口的会话放在数据目录的 `session`、`session-2`… 里，`windows.json` 记录列表和位置（存内容区大小 + 外框原点：gpui 打开时按内容区算，外框多出标题栏，直接存外框会每次长 32px）。
- 路由 `route`：文件夹已开 → 切过去；空白窗口 → 用它；否则新窗口。文件 → 文件夹包含它的窗口（最深的），否则最前面的窗口。第二次启动 / 访达打开都走这里。已有文件夹的窗口里「打开文件夹」→ 新窗口。
- 关窗口：最后一个 = 退出并保留；其他窗口有未保存内容先问（不保存并关闭 / 取消），关掉后删它的会话目录。
- 共享：最近打开、编码记忆是同一个 Rc<RefCell>；设置在 render 里比对 JSON，变了立即写 settings.json 并推给其他窗口（以前只在退出时写）。
- 注意：在 Workspace 的 action 里调用登记表要 defer（登记表会读所有 workspace，包括正在 update 的这个，gpui 会 panic）。

## 超越 VS Code：性能、美观、特性（研究 2026-12-10）

实测（M3 Max，VS Code 1.149 用一次性配置 + 禁用扩展，Mojipad 0.9.0 正式版，均 `open -g`）：

| | Mojipad | VS Code |
|---|---|---|
| 窗口出现（热启动，小文件） | 0.68s | 0.63s（窗口先出，内容稍后） |
| 首次启动 | 2.55s | 1.38s |
| 内存（小文件） | 60 MB，1 个进程 | 1231 MB，9 个进程 |
| 内存（100 MB 日志） | 500 MB（文件的 5 倍） | 1627 MB |

发现的问题：打开 100 MB 文件时视图停在文件末尾，状态栏却显示第 1 行。

路线（按收益排）：
- 性能：启动 <300ms 出内容（剖析首启；语法定义懒加载）；大文件内存 ≤2× 文件大小、1 GB 秒开；空闲 0 唤醒（终端轮询改事件驱动）；内置延迟/帧率测量（按键→上屏）。
- 美观：标签并入标题栏；文件图标；默认深色主题精修；内置中英 2:1 等宽字体（如 Maple Mono CN / 更纱）；平滑滚动、光标动画；欢迎页（最近项目）。
- 进度（2026-12-10）：时间线、Claude Code /ide 直连、标签并入标题栏、文件类型徽标、启动页已完成；启动实测 0.2–0.3s 出首帧（首启慢是系统）；「大文件停在末尾」未复现（疑为测试窗口抢焦点后用户输入所致），加了回归测试。开发截图改为 `--features shots` + MOJIPAD_OFFSCREEN 离屏渲染。待办：README 自身的乱码示例触发了「修复乱码」横幅（误报）。
- 进度（2026-12-10 晚）：补齐 VS Code 日常差距——LSP 补全/诊断+问题面板/快速修复/重命名/格式化/inlay hints（测试用 tests/support/mock_lsp.rs 脚本化服务器）、文件树增删改（trash 走 NSFileManager 免 Finder 授权）、命令面板（命令表从菜单生成）、左右分屏（焦点跟随窗格）、标签右键菜单+批量关闭（未保存的不批量关）+中键关闭。
- 特性：Agent 改动时间线（外部写入前自动快照，逐文件 diff / 撤回）；接入 Claude Code `/ide` 协议（WebSocket MCP + ~/.claude/ide/<port>.lock，社区文档 coder/claudecode.nvim PROTOCOL.md，非官方）；命令面板；分屏；AI 对话面板；FIM 补全；问题面板。
