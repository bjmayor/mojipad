<p align="center"><img src="assets/icon.png" width="128" alt="Mojipad 图标"></p>

<h1 align="center">Mojipad</h1>

<p align="center"><b>双击任何文本文件：秒开、不乱码、不丢内容。</b><br>
跨平台的记事本 / 文本编辑器替代品，专门把「编码」这件事做对。</p>

<p align="center"><a href="README.md">English</a> ·
<a href="#安装">安装</a> ·
<a href="docs/benchmark.md">准确率测试</a></p>

![Mojipad 打开 GBK 编码的《西游记》，旁边是 Rust 代码和日志](docs/images/hero.png)

日志、配置文件、CSV、同事从 Windows 发来的 GBK 文件、几十上百 MB 的大日志
——双击就开，编码正确，保存时按原样写回。

## 为什么用 Mojipad

**不乱码。**
- 在大量短小的真实文本上，Mojipad 识别旧编码的准确率约 96%，不受系统语言
  影响（[测试方法和数据](docs/benchmark.md)）。
- 同样给出系统语言作为提示，Firefox 的检测器只有 57–83%。在简体中文系统
  上，它会把 Big5、Shift_JIS、EUC-KR 文件全部当成 GBK。
- 拿不准的时候，Mojipad 不会默默乱猜。它把各个候选编码的效果并排显示，
  哪个是正常文字就点哪个，选择会按文件记住。

![编码没把握时，并排显示候选](docs/images/unsure.png)

**能修乱码。** 以前被错误转换过的文字，很多时候一键就能修好（可撤销）：
- 「鏂囦欢」：UTF-8 被当成 GBK 读过，又被保存了下来。
- 「cafÃ©」：UTF-8 被当成 Latin-1。
- 「ÖÐÎÄ」：GBK 被当成 Latin-1。

测试中，正常文字一次也没被误判。被弄乱的文字在没丢字节时，89–100% 能
一字不差地修回。

「锟斤拷」修不回来，原文早在当初转换时就丢了。遇到这种情况，Mojipad 会
直接告诉你。

![发现乱码，并预览修复效果](docs/images/mojibake.png)

**原样保存。**
- 编码、BOM、换行符（LF/CRLF/CR）都保持原样。
- 输入了当前编码存不下的字（比如在 GBK 文件里输入 emoji）时，会先告诉你，
  并建议改存 GB18030 或 UTF-8，绝不悄悄写成「?」。
- 二进制文件和解码出错的文件以只读方式打开，保存时不会把它们弄坏。

**不丢内容。**
- 退出时不问「要不要保存」。没保存的标签页，包括从没存过盘的新文件，重启、
  崩溃、关机之后都原样回来。
- 文件被其他程序修改时，没改过的自动重新载入；你改过的会提醒你。

**快。** 100MB 的日志大约半秒打开，打字、滚动都不卡。超过 64MB 的文件用只读的大文件视图打开：1GB 的日志几毫秒打开、只占约 2MB 内存，能查找（支持正则）、跳到行、复制，还能「跟随末尾」看不断增长的日志。「帮助 → 性能」显示在你电脑上实测的启动时间、按键到画面更新的延迟和内存。

**会看日志。** 日志（超过 2MB 的 `*.log`，或「显示 → 用日志视图打开」）里 ERROR、WARN 自动上色；「只看匹配行」加上排除框和级别按钮，1GB 日志约一秒过滤完，堆栈跟着它所属的错误一起显示，开着「跟随末尾」也照样过滤。「跳转到行」也能输入时间：`15:30` 或 `12-11 09:00`。服务器上的文件用 SSH 打开（「文件 → 打开远程文件」，或 `mojipad ssh://host/var/log/app.log`）：用你自己的 ssh 配置和密钥，服务器上不用装任何东西；可以编辑后存回去（会先检查服务器上的文件有没有被别人改过），也能实时跟随远程日志。二进制文件以十六进制显示。

**可信。** 不收集使用数据、不用登录。除非你主动使用（用自己的 Key 调 AI、Git
拉取/推送、安装语言服务器），否则不联网。macOS 版经过签名和苹果公证。MIT 开源。

### 其他功能

多标签 · 打开文件夹（文件树、⌘P）· 查找替换（支持正则表达式和 `$1` 分组引用，所有结果高亮）·
列选择和多光标 · Vim 模式 · 文件对比 · Markdown、HTML 并排预览 · JSON 格式化（保留注释）和 Markdown 表格对齐 · HTML/XML 标签配对高亮 · Excalidraw、XMind 查看 · Archify 架构图 · Git/SVN 版本控制 · AI（自带 Key：DeepSeek、MiniMax、Claude 等）· 在文件夹中查找 · 文件夹批量转 UTF-8 · 最近打开的文件 · 跳转到行 · 约 200 种语言的语法高亮 · 自动换行 · 缩放 ·
跟随系统的深浅色 · 拖放打开 · 系统「打开方式」集成 · 中英文界面 ·
识别文件里声明的编码（`<meta charset>`、`# coding:`）。

## 安装

从 [最新版本](https://github.com/bjmayor/mojipad/releases/latest) 下载：

| 平台 | 文件 | 说明 |
|---|---|---|
| macOS 11+（Apple 芯片和 Intel） | `Mojipad-…-macos-universal.dmg` | 已签名和公证。拖进「应用程序」，然后在文本文件上右键 →「打开方式」→ Mojipad。 |
| Windows 10/11（x64） | `Mojipad-…-windows-x64-setup.exe` 或 `…-portable.zip` | 安装程序会把 Mojipad 加进常见文本文件的「打开方式」，不需要管理员权限。 |
| Linux（x64，glibc 2.35+） | `mojipad-…-linux-x64.tar.gz` | 解压后运行 `./install.sh`（装到 `~/.local`）。需要 Vulkan。 |

macOS 也可以用 Homebrew 安装，同时会装上命令行的 `mojipad 文件…`：

```sh
brew tap bjmayor/tap
brew trust --cask bjmayor/tap/mojipad   # Homebrew 7 及以上：先信任这个源
brew install --cask bjmayor/tap/mojipad
```

Windows 和 Linux 版由 CI 自动构建，实际使用得比 macOS 版少，遇到问题欢迎
[反馈](https://github.com/bjmayor/mojipad/issues)。

### 从源码构建

需要 Rust 1.100 或更新版本：

```sh
git clone https://github.com/bjmayor/mojipad && cd mojipad
cargo run --release -- 某个文件.txt
```

Linux（Ubuntu/Debian）先装系统库：
`sudo apt install gcc g++ clang libfontconfig-dev libwayland-dev libxkbcommon-x11-dev libx11-xcb-dev libssl-dev libzstd-dev libvulkan1`。

## 快捷键

Windows 和 Linux 上用 Ctrl 代替 ⌘。

| | |
|---|---|
| 新建 / 打开 / 保存 / 另存为 | ⌘N / ⌘O / ⌘S / ⇧⌘S |
| 打开文件夹 / 转到文件 / 侧边栏 | ⇧⌘O / ⌘P / ⌘B |
| 切换项目 | ⌥⌘P |
| 新建窗口 / 关闭窗口 | ⇧⌘N / ⇧⌘W |
| 命令面板 / 左右分屏 | ⇧⌘P（F1）/ ⌘\\ |
| 关闭其他标签页 / 复制路径 / 在访达中显示 | ⌥⌘T / ⌥⌘C / ⌥⌘R |
| 重命名符号 / 快速修复 / 问题列表 / 补全 | F2 / ⌘. / ⇧⌘M / ⌃空格 |
| AI 对话 | ⌃⌘I（Ctrl+Alt+I） |
| 版本控制 / 在提交说明里提交 | ⌃⇧G / ⌘↩ |
| 问 AI（针对选中的文字）/ 采用结果 | ⌘K / ⌘↩ |
| Markdown / HTML 并排预览 | ⇧⌘V |
| 格式化文档（JSON、Markdown 表格） | ⇧⌥F |
| 终端：显示 / 隐藏、新建 | ⌃\` / ⌃⇧\` |
| 定义 / 引用 / 调用者 | F12 或 ⌘ 点击 / ⇧F12 / ⌥⇧H |
| 当前文件 / 文件夹里的符号 | ⌘R / ⌘T |
| 后退 / 前进 | ⌃- / ⌃⇧-（Alt+← / Alt+→） |
| 关闭标签 / 下一个 / 上一个 | ⌘W / ⌃Tab / ⌃⇧Tab |
| 查找 / 替换 | ⌘F / ⌥⌘F（Ctrl+F / Ctrl+H） |
| 在文件夹中查找 | ⇧⌘F（Ctrl+Shift+F） |
| 下一个 / 上一个 | ⌘G / ⇧⌘G，查找框里回车 / ⇧回车（F3 / ⇧F3） |
| 区分大小写 / 全字匹配 / 正则 | 查找框里 ⌥⌘C / ⌥⌘W / ⌥⌘R |
| 列选择 | ⌥⇧ 拖动；⌥ 点击添加光标；⌘⌥↑ / ⌘⌥↓ 在上 / 下一行添加光标 |
| 跳转到行 | ⌘L（Ctrl+G） |
| 自动换行 | ⌥Z |
| 放大 / 缩小 / 还原 | ⌘= / ⌘- / ⌘0 |

**文件对比**（文件 → 比较…）：当前标签可以和这些内容比较：
- 磁盘上保存的版本
- Git/SVN 上次提交的版本
- 剪贴板
- 其他标签页
- 任意文件

左右并排显示，行对齐，改动的字词会高亮，用 ↑/↓ 逐处跳转。

**Git 和 SVN**（「版本控制」菜单，⌃⇧G；调用你已经安装的 `git` / `svn`）：
- 侧边栏「版本控制」：合并冲突、已暂存、更改、未跟踪的文件，点一下看改动对比。可以暂存、取消暂存、放弃修改（会先确认）、提交（或修改上次提交）、储藏和恢复储藏。
- 分支菜单：切换本地或远程分支、新建分支、获取、拉取、推送（第一次会自动设置上游），显示领先/落后几个提交。SVN：更新和提交。
- 「历史」：整个仓库或当前文件的提交记录，含说明、作者和改动的文件，点文件看那次提交改了什么。
- 「逐行追溯」：每一行最后是谁改的，点一下看那次提交。
- 合并冲突：编辑器里给冲突块上色，可以「保留当前」「保留传入」「保留两者」，然后「保存并标记为已解决」；在侧边栏继续或中止合并、变基。
- 编辑器里：行号旁标出新增、修改、删除的行，「还原光标处的修改」（可撤销），与上次提交比较。文件树里给有改动的文件上色。

**AI**（右键 → AI、「AI」菜单或 ⌘K；在 设置 → AI 里填好 Key 之前不会联网）：
- 选中文字，然后「润色」「改错」「精简」「翻译（中⇄英）」「解释」「总结」，也可以自己输入指令。没选中时处理全文；输入指令时则在光标处写新内容。
- 结果在编辑器下方逐字出现；修改类操作会逐词标出改了哪里。可以「替换」（能撤销）、「插入到下方」、「复制」或「放弃」。
- 版本控制里点 ✨ 「写提交说明」：根据要提交的改动，按你最近几次提交的风格来写。
- 服务商：DeepSeek、MiniMax、Anthropic（Claude），或任何兼容 OpenAI（`/chat/completions`）或 Anthropic（`/v1/messages`）接口的服务，比如 Kimi、通义、智谱、OpenAI、本地 Ollama。Key 存在系统钥匙串里（也可以用环境变量 `DEEPSEEK_API_KEY`、`MINIMAX_API_KEY`、`ANTHROPIC_API_KEY`）。只有你主动使用时，才会发送选中的文字（或全文、或要提交的改动）。

**多窗口，一个项目一个窗口**：「文件 → 新建窗口」（⇧⌘N）；在已经打开了文件夹的窗口里再打开别的文件夹、从访达打开、或在终端运行 `mojipad ~/另一个项目`，都会给它单独开一个窗口（已经开着就切过去）。文件自动交给包含它的那个项目窗口。退出时所有窗口连同标签页和未保存的内容都会保留，下次启动全部恢复；设置在所有窗口间共用，改一处处处生效。

**终端**（⌃\`，或「显示 → 终端」）：编辑器下方的终端面板，在你打开的文件夹里启动你自己的 shell，可以直接跑 Claude Code、Codex 或任何命令行工具（＋ 旁边的 ⌄ 一键启动）。它们改了的文件在编辑器里实时刷新（有未保存修改的文件只提示，不覆盖），文件树和版本控制也跟着更新。支持全彩色、中文输入法、鼠标选择（⌘C / ⌘V，⌘K 清屏）、回滚历史、⇧回车在 Agent 输入框里换行；⌘ 点击输出里的 `路径:行号` 或网址直接打开。Esc、⌃C 等控制键交给程序，⌘ 快捷键仍归 Mojipad。

**AI 对话**（⌃⌘I，或「AI → AI 对话」）：就整个项目提问——模型自己列文件、搜索、读代码；它要改的每一处都会并排显示，由你点「接受 / 拒绝」（接受之前一个字都不写）。截图、图片可以直接粘贴进输入框一起问（需要能看图的模型，比如 Claude、MiniMax）。DeepSeek、MiniMax、Claude 或任何兼容 OpenAI / Anthropic 接口的服务都能用，用你自己的 Key。

**AI 边写边补全**（「AI → 边写边补全」）：写代码时停顿一下，光标处出现灰色建议，按 Tab 采用；照着建议往下打字，建议跟着走，不再发请求。补全可以单独选服务商：DeepSeek 的专门补全接口，或本机 Ollama 模型（免费，代码不出电脑）。默认关闭，因为每次建议都是一次请求。

**项目**（⌥⌘P、「文件 → 切换项目」，或点文件树上方的项目名），用法和 VS Code 的 Project Manager 一样：把当前文件夹起名保存（「文件 → 项目 → 存为项目…」），项目列表可以直接当 JSON 编辑、加标签；还能指定 Git 根目录，下面的仓库都自动算作项目。第一次按 ⌥⌘P 会从 VS Code、Cursor 等导入 Project Manager 的项目列表。切换列表依次是：开着的项目、保存的项目（最近用过的在前）、打开过的文件夹、找到的仓库；选中后切到它的窗口（没开就打开）。

每个项目记得自己打开的文件：关掉项目窗口，下次打开这个项目时，标签页、光标位置和展开的文件夹都会回来。

**CSV / TSV 表格视图**（任何编码，Excel 导出的 GBK 文件也行）：筛选行、按列排序（数字按大小）、双击单元格修改；保存后编码、换行符和其他内容一个字节都不变。

**`.http` 请求文件**：和 VS Code REST Client / JetBrains 一样的写法（请求之间用 `###`，`@host = …` 定义变量，`{{host}}` 使用，环境写在 `http-client.env.json`）；⌘↩ 发送光标处的请求，响应（格式化的 JSON、响应头、耗时）显示在旁边。

**Markdown**：粘贴截图会自动存到文件旁边的 `images/` 并插入链接。**Git**：状态栏显示光标所在行最后是谁、什么时候、为什么改的（点击看那次提交）；「版本控制 → PR」推送分支并创建 GitHub Pull Request（标题和描述按提交自动起草，用你自己的 `gh` 登录）。**远程文件夹**：`host:/var/www/` 把服务器上的整个文件夹打开到文件树，「在文件夹中查找」在服务器上搜，新开的终端也在服务器上。

**预测下一处修改**（「AI」菜单，默认关闭）：改完一处停一下，AI 指出接下来要改的地方（比如改名字段的其他用处），按 Tab 跳过去，再按 Tab 改好。

项目也能用命令行管理，方便脚本和 AI 助手调用：

```
mojipad project list [--all] [--json]   # --all：连同候选项目，附带最近使用情况
mojipad project add ~/code/shop --name "go/shop" --tag work
mojipad project remove go/shop
mojipad project add-git-base ~/code     # 下面的每个仓库都算项目
mojipad project import-vscode
```

AI 对话也能管理项目：比如说「把我这个月改过代码的项目存起来」，它会看你的文件夹和 Git 活动，把对项目列表的修改并排给你看，你接受后才生效。

**在文件夹中替换**：「在文件夹中查找」（⇧⌘F）→「全部替换」；文件保持原来的编码（GBK 还是 GBK）和换行符，打开着的文件改在编辑器里（可撤销）。编辑器上方的路径栏显示 文件夹 › 文件 › 光标所在的函数。

**完整的语言服务器功能**：边打字边补全（没有语言服务器时用文件里的词）、错误和警告波浪线并汇总在「问题」里（⇧⌘M，或点状态栏的计数）、快速修复（⌘.）、重命名（F2）、用语言服务器格式化文档、内联类型提示。

**日常编辑**：命令面板（⇧⌘P，或在「转到文件」里输入 `>`）列出所有命令和快捷键；左右分屏（⌘\\）；标签右键：关闭其他 / 右侧 / 已保存 / 全部、复制路径、在访达中显示、向右拆分、移到新窗口（有未保存修改的标签不会被批量关闭）；鼠标中键关闭标签；文件树右键：新建文件 / 文件夹、重命名、移到废纸篓、复制路径、在终端中打开。

**Claude Code 直连 Mojipad**（`/ide`）：在 Mojipad 的终端里运行 `claude` 就会自动连上——它知道你正在看的文件和选中的内容，能打开文件，它要改的代码会在 Mojipad 里并排显示，由你点「接受 / 拒绝」。

**时间线**（侧边栏 → 时间线，Git 项目）：AI 助手（或任何程序）对项目的每一步改动都按时间列出，点开就是对比，单个文件或整步都能撤回。快照用的是独立的 Git 索引，不会动你的暂存区和提交历史。

**预览和格式化**：
- Markdown 和 HTML：文本上方可切换「编辑 / 并排 / 预览」（⇧⌘V）；支持表格、任务列表（点一下就能勾选）、代码块、文件旁边的图片。列表里按回车自动续上；「格式化文档」会对齐表格。
- JSON：「格式化文档」（⇧⌥F）保持键的顺序、数字原样和注释（JSONC），出错时指出第几行；「编辑 → 压缩 JSON」。
- HTML/XML：高亮光标所在的标签和与它配对的标签；「在浏览器打开」。
- Excalidraw（`.excalidraw`）画图和 XMind（`.xmind`）脑图直接显示成图，可以拖动、缩放；XMind 还能切换成大纲，复制为 Markdown。
- Archify 架构图（`名字.workflow.json`、`.architecture.json` 等）：一键用你安装的 Archify 渲染，在浏览器里打开。

**打开文件夹**（四种方式：文件 → 打开文件夹、把文件夹拖进窗口、在终端里运行 `mojipad .`、在文件夹上右键「打开方式」）：
- 左侧显示文件树，侧边栏宽度可以拖动调整。
- `.gitignore` 忽略的文件显示为灰色。
- ⌘P 输入文件名的几个字母，就能跳到对应的文件。
- 重启后文件夹和展开状态都会恢复。

**读代码**（「转到」菜单）：内置支持 Rust、Python、JavaScript、TypeScript、Go、C、C++、Java、C#、Ruby、PHP，不用另外安装任何东西。
- **转到定义**：按 F12 或 ⌘ 点击。同名的定义有好几处时，会列出来让你选。
- **后退 / 前进**：⌃- / ⌃⇧-（Windows/Linux 上是 Alt+← / Alt+→）。
- **查找引用**（⇧F12）：按文件分组，每处都注明它在哪个函数里。
- **显示调用者**（⌥⇧H）：列出调用当前函数的那些函数。
- **符号**：⌘R 查当前文件，⌘T 查整个文件夹。
- **悬停**：鼠标停在名字上，会显示它的定义行和注释。

打开文件夹后，Mojipad 在后台用 tree-sitter 建立索引（200 个文件约 0.2 秒），然后按名字匹配，和 GitHub 的代码导航是同一个思路。

如果装了**语言服务器**（rust-analyzer、gopls、clangd、pyright、typescript-language-server、intelephense、ruby-lsp 等），Mojipad 会自动启动它，改用它给出的精确结果（知道类型，调用关系也是真实的）。没装的话，仍然用内置索引。

- **找得到**：和你的终端一样，读取登录 shell 的 `PATH`（nvm、fnm、asdf、mise、gvm、rbenv 等都能找到），再加上常见的工具目录；每个都会先检查能不能运行。
- **没装？一键安装**：打开文件时会提示。npm 类（intelephense、pyright、typescript-language-server）和 gopls 装在 Mojipad 自己的目录里，不碰全局环境；rust-analyzer 用 rustup 安装；clangd 用 Apple 命令行工具或官方发布包。
- **可切换**：状态栏显示当前语言服务器和版本，点一下可以在已安装的多个版本之间切换、选择其他路径，或者关闭这个语言的语言服务器。选择保存在 `settings.json`（`"language_server_paths": {"php": "…"}`、`"language_servers_off": ["php"]`；`"language_servers": false` 全部关闭）。
- **跟随项目指定的版本**：项目写明了版本，就用已安装的对应版本；没装就提示，一键安装正好那个版本。
  - `rust-toolchain.toml` → 用该工具链的 rust-analyzer（通过 rustup 安装）。
  - `.nvmrc`、`.node-version`、`.python-version`、`.ruby-version`、`.tool-versions`、`mise.toml` → 语言服务器跑在指定版本的 Node/Python/Ruby/Go 上（从 nvm、fnm、volta、pyenv、rbenv、asdf、mise 等找）。
  - `.mojipad/settings.json` 指定语言服务器版本：`{"language_servers": {"intelephense": "1.10"}}`。

  项目里的文件只能写**版本号**。Mojipad 从不运行项目里自带的程序，所以打开不可信仓库里的文件不会执行它的代码。

**文件夹工具**（文件菜单）：
- **在文件夹中查找**（⇧⌘F）：
  - 搜索文件夹里的所有文本文件，**不管它们是什么编码**，GBK、Shift_JIS 文件和 UTF-8 文件一样能搜到。
  - 支持普通文字和正则。
  - 遵守 `.gitignore`。
  - 点击结果直接打开到那一行。
- **把文件夹转为 UTF-8**：
  - 先列出不是 UTF-8 的文件，附上识别出的编码和预览。没把握的默认不勾选。
  - 转换时换行符和内容保持不变，原文件都会先备份。

**Vim 模式**（显示 → Vim 模式，默认关闭）：
- 支持普通、插入、可视、可视行四种模式。
- 移动：`hjkl w b e 0 ^ $ gg G f t % { }` 等，可以带数字。
- 操作符 `d c y > < gu gU` 可以配合文本对象（`iw a" i( i{ ip` 等）。
- 编辑：`x r J ~ p P u Ctrl-R .`。
- 搜索：`/ ? n N * #`。
- 命令：`:w :q :wq :42 :%s/\(a\)/\1/g`。
- 复制的内容会进系统剪贴板。
- 在普通模式下请把输入法切换到英文。

**外观**（设置，⌘,）：主题用 Google **Material 3** 的动态配色算法生成。
- 选 14 种 Material 颜色之一（或任意颜色），自动生成整套浅色和深色主题，包括窗口和代码高亮；每种组合的文字对比度都经过检查。
- 风格（柔和、鲜艳、表现力、中性、单色等）、对比度（标准、中、高）、跟随系统或固定浅色/深色。
- 背景：豆沙绿（护眼）、羊皮纸、纯黑，或任意颜色。
- 编辑器字体（只列等宽字体）、字号、行高、高亮当前行、缩进参考线、显示空白字符，以及界面字号。
- 「把当前主题存为文件」会在主题文件夹里生成 JSON 主题，改完保存立即生效；也可以放入任何 gpui-component 格式的主题。

右下角的编码和换行符都可以点：
- 换一种编码重新打开
- 改变保存时用的编码
- 打开或关闭 BOM
- 转换换行符

界面语言默认跟随系统，可以用环境变量 `MOJIPAD_LANG=en` 或 `MOJIPAD_LANG=zh`
指定。

## 进度

0.14 版。接下来：
- **大文件也能编辑**：目前超过 64MB 的文件以只读方式打开（「在编辑器中打开」支持到 1GB）。
- **远程文件夹更完整**：在文件树里直接改名、删除服务器上的文件。


不做：插件、调试/编译/运行代码。

## 原理

- **编辑器**：基于 [gpui-kit](https://github.com/longbridge/gpui-component)（Zed
  编辑器的 UI 框架 GPUI）。
- **编码识别**（[`crates/mojipad-core`](crates/mojipad-core)）：
  1. BOM、UTF-16 特征、UTF-8 校验。
  2. 文件自己声明的编码。
  3. Firefox 的 [chardetng](https://github.com/hsivonen/chardetng)。
  4. Mojipad 自己按常用字频率给互相重叠的中日韩编码重新排序，并防止被系统
     语言带偏。
- **编解码**：[encoding_rs](https://github.com/hsivonen/encoding_rs)。

字频表和测试工具在 [`tools/`](tools)。

## 致谢

- [gpui-kit / gpui-component](https://github.com/longbridge/gpui-component)（Apache-2.0）。
- Henri Sivonen 的 [encoding_rs](https://github.com/hsivonen/encoding_rs) 和
  [chardetng](https://github.com/hsivonen/chardetng)。
- **字频表**：由 Wikipedia 文本统计而来（CC BY-SA）。
- **图标**：「字」取自 Noto Sans SC（SIL Open Font License）。

## 许可证

[MIT](LICENSE)
