**Mojipad** — open any text file: instantly, never garbled, never lost.
双击任何文本文件：秒开、不乱码、不丢内容。

### 0.22.0

- **Versions of Go, Node, Python, PHP and Rust, chosen per project.** The status bar shows the version the project uses for the file you are editing (`Go 1.25.0`, `Node.js 18.20.7` …); click it to choose another installed version, *Automatic* (what the project's files ask for: `go.mod`, `.go-version`, `.nvmrc`, `.python-version`, `.php-version`, `rust-toolchain.toml`, `.tool-versions`, `mise.toml`) or *System*. Project Preferences in the Studio panel has all five. The choice applies to new terminals, run, test and debug tasks, and the language servers. A new terminal's shell is told after it has run your own start-up files, so a default that gvm or nvm sets does not win; for Go that also sets `GOPATH` (gvm's package set for that release). Versions are found in gvm, goenv, asdf, mise, Go's own downloaded toolchains, nvm, fnm, volta, pyenv, uv, phpenv, phpbrew, Homebrew and rustup. The choice is kept in Mojipad's own data, not in your repository.
  **按项目选择 Go、Node、Python、PHP 和 Rust 的版本。** 状态栏显示这个项目为当前文件使用的版本（`Go 1.25.0`、`Node.js 18.20.7` 等），点一下可以换成另一个已安装的版本，选「自动」（按项目文件的要求：`go.mod`、`.go-version`、`.nvmrc`、`.python-version`、`.php-version`、`rust-toolchain.toml`、`.tool-versions`、`mise.toml`）或「系统」。Studio 面板的「项目偏好」里有全部五个。选择对新开的终端、运行、测试和调试任务以及语言服务器都生效。新终端的 shell 在跑完你自己的启动文件之后才被告知，所以 gvm、nvm 设的默认版本不会盖掉；Go 还会同时设置 `GOPATH`（用 gvm 对应那个版本的包集）。版本从 gvm、goenv、asdf、mise、Go 自己下载的工具链、nvm、fnm、volta、pyenv、uv、phpenv、phpbrew、Homebrew 和 rustup 里找。选择保存在 Mojipad 自己的数据里，不写进你的仓库。

### 0.21.0

- **AI panel**. Opening a project, including one that comes back when the app starts, shows a panel with **Claude Code**, **Codex**, **DeepSeek** and Mojipad AI. Claude Code, Codex and DeepSeek Harness are drawn as a chat instead of a terminal, so typing stays smooth. Each shows its replies, the commands it runs with their output, and file changes as diffs; asks before it acts (Allow / Deny); and answers its own questions and plans in the chat. The toolbar switches the model, the reasoning effort and the permission mode (including Full Access, after a confirmation) and shows how much of your limit is used. History lists a project's earlier conversations, and the last one continues with what was said in it on screen. Type `/` for the commands with what they do, `@` for a file of the project, or paste a picture to send it with the message. Installed Claude Code, Codex and DeepSeek Harness are used as they are, with your skills, plugins and settings. Under an error there is **Retry**, and Claude Code has a **Chrome** switch for Claude in Chrome. Conversations started here show up in Claude Code's own `/resume`. A **Terminal** button keeps the terminal version for Claude Code and Codex, and **Chat view** goes back.
  **AI 面板**。打开项目时（包括启动时恢复上次的项目）会出现面板，可在 **Claude Code**、**Codex**、**DeepSeek** 和 Mojipad AI 之间切换。Claude Code、Codex 和 DeepSeek Harness 都以聊天界面呈现，而不是终端，输入始终流畅。每个都会显示回复、运行的命令及输出、以差异形式显示的文件修改；动手之前询问（允许 / 拒绝）；它提出的问题和计划也在聊天里回答。工具栏可切换模型、思考强度和权限模式（含「完全访问」，需确认），并显示额度用了多少。「历史」列出项目以前的对话，打开面板会接上最近一次并显示之前的内容。输入 `/` 查看命令及说明，输入 `@` 引用项目文件，粘贴图片会随消息发出。直接使用你已安装的 Claude Code、Codex 和 DeepSeek Harness，你的 skills、插件和设置照常生效。出错时下面有「重试」，Claude Code 工具栏有连接 Claude in Chrome 的 **Chrome** 开关。在这里开的对话，也会出现在 Claude Code 自己的 `/resume` 里。「终端」按钮保留了 Claude Code 和 Codex 的终端版，「聊天界面」可以切回来。
- **Restoring windows**. Starting the app a second time while it is still bringing back its windows no longer adds a window or loses the session of one of them.
  **恢复窗口**。应用还在恢复上次的窗口时再次启动，不会再多出一个窗口，也不会丢掉其中一个窗口的会话。
- **Raycast extension** (in the repository, not published): search Mojipad's projects and open their files from Raycast.
  **Raycast 扩展**（在仓库里，未发布）：在 Raycast 中搜索 Mojipad 的项目并打开其中的文件。

### 0.20.3

- **Terminal copy** now works alongside selection tools such as PopClip. The terminal reports its selected text to macOS Accessibility, so those tools no longer replace what you just copied with the previous clipboard. **Edit → Copy** and **Paste** also work in the terminal.
  **终端复制**现在可以和 PopClip 等选词工具一起使用。终端会把选中的文字告知 macOS 辅助功能，这些工具不再用旧剪贴板覆盖刚复制的内容。「编辑 → 拷贝」和「粘贴」在终端里也能使用。

### 0.20.2

- **Full Access** is opt-in per local project. Enable it from the terminal ⌄ menu or Tools → AI Tasks. New and resumed Claude Code sessions skip permission checks and Codex bypasses approvals and sandboxing. Both can change files outside the project without asking. Use only in a trusted, isolated environment. Restart running agents after turning it off.
  **Full Access** 默认关闭。可从终端 ⌄ 菜单或「工具 → AI 任务」为当前本地项目开启，确认后本机记住选择。新对话和续聊时，Claude Code 跳过权限检查，Codex 跳过审批并关闭沙箱。两者都能未经确认修改项目外的文件，请仅在可信且隔离的环境中使用。关闭后需重新启动已运行的助手。

### 0.20.1

- In **Projects**, click ⋯ or right-click a project and choose **Delete Project Folder…**. Check the full path and type the actual folder name to move the entire folder, including uncommitted changes, to the system Trash. **Remove from List** still keeps all files on disk.
  在「项目」中点击「⋯」或右键选择「删除项目文件夹…」。核对完整路径并输入实际文件夹名后，整个目录连同未提交的修改会移到系统废纸篓。「从列表移除」仍会保留磁盘文件。

### 0.20.0

- Open **Tools** in the title bar and dock it on either side or below the editor. Save project preferences for layout, font, theme and the run shortcut. Projects now groups related repositories and worktrees. Press ⌘⌥⇧P to return to the previous project.
  从标题栏打开「工具」，可停靠在左右侧或底部。布局、字体、主题和运行快捷键可按项目设置。「项目」支持关联仓库和工作树分组，按 ⌘⌥⇧P 切回上一个项目。
- **F5** runs the project, **F6** filters tests at the cursor and **Shift+F5** repeats the last task. Split terminals, save commands and jump from diagnostics. Debug via LLDB, Delve or pdb.
  **F5** 运行项目，**F6** 筛选当前测试，**Shift+F5** 重跑。支持终端分屏、命令收藏、报错跳转和 LLDB、Delve、pdb 调试。
- **AI Tasks** shows chat activity and estimates CLI agent status from terminal output. **Review** compares two Git snapshots, including manual edits. Inspect, keep or restore each file.
  「AI 任务」汇总内置聊天状态，并根据终端输出估计助手状态。「修改审查」对比两次 Git 快照，包含期间的手动编辑，可逐文件查看差异、接受或回滚。
- Explore definitions, callers, bookmarks and navigation history. Search across projects, match API paths to Go handlers and HTTP files, manage Git worktrees and query PostgreSQL, MySQL or Redis using installed clients.
  新增定义预览、调用树、书签和导航历史。支持跨项目搜索、关联 Go 路由与 HTTP 文件、管理 Git 工作树，以及通过本机客户端查询 PostgreSQL、MySQL 和 Redis。
- Navigate GDScript, inspect and run Godot scenes, follow Markdown backlinks and check story timelines and conflicting facts using structured notes.
  支持 GDScript 导航、Godot 场景查看与运行、Markdown 双链和基于结构化笔记的小说时间线与设定检查。

### 0.19.1

- In **Projects**, click ⋯ or right-click a project to rename it or remove it from the list. Renaming keeps its tags. Removing leaves the folder on disk and keeps it out of recent and Git suggestions. Use Save as Project to add it back.
  在侧栏「项目」里点击「⋯」或右键点击项目，可重命名或从列表移除。改名保留标签，移除保留磁盘文件，最近记录和 Git 扫描也不会再列出该项目。打开文件夹后选择「存为项目」即可重新添加。

### 0.19.0

- **Projects** sits next to Problems in the sidebar. Search by name, path or `#tag` and open a project in this window or a new one.
  侧栏「问题」右边新增「项目」。按名称、路径或 `#标签` 搜索，选择「直接打开」在当前窗口切换，或选择「新窗口打开」。
- **Outline** shows classes, methods and functions in the current file. Click a name to jump to its definition. Navigation now accounts for indentation.
  「结构」按层级列出当前文件中的类、方法和函数，点击名称跳转到定义。修复缩进导致的跳转位置偏差。
- Right-click the sidebar tabs to choose which ones to show. Files stays visible. Preferences sync across windows.
  右键点击侧栏标签行即可选择显示哪些标签。「文件」固定显示，设置在各窗口间同步。

### 0.18.1

- Launch Claude Code or Codex in a project to continue its last conversation in that directory. Choose **New chat** in the terminal menu to start fresh, or set `terminal_auto_resume` to `false`.
  在项目里点击启动 Claude Code 或 Codex，自动继续该工具在当前目录的最近一次对话。可从终端下拉菜单选择「新对话」，或将 `terminal_auto_resume` 设为 `false` 关闭自动续聊。

### 0.18.0

- **Switch Project** now sits beside the tabs and shows the current folder even with the sidebar hidden. Search by name, path or `#tag`, then scroll or use the arrow keys to browse long lists.
  **切换项目**按钮常驻标签页左侧，收起侧栏也能看到当前文件夹。可按名称、路径或 `#标签` 搜索，项目多时可以滚动浏览，列表也会跟随方向键选中的项目。

### 0.17.2

- Terminal: selecting text copies it, no ⌘C needed (setting `terminal_copy_on_select`, on by default). Claude Code and other programs that use the mouse can now select by dragging; hold ⇧ or ⌥ to select in the terminal itself.
  终端：选中即复制，不用再按 ⌘C（设置 `terminal_copy_on_select`，默认开）。Claude Code 等接管鼠标的程序现在可以拖动选择；按住 ⇧ 或 ⌥ 拖动则用终端自己的选择。

### 0.17.1

- Fix: a chapter that opens with a volume heading and then its own (「# 卷一」「## 第一章」) is listed by its own title; copying for a site drops both headings.
  修复：章节开头先写卷名再写章名（「# 卷一」「## 第一章」）时，侧栏显示章名；复制到连载站时两个标题都会去掉。

### What's new in 0.17 / 新功能 — writing mode for serial novels

- **Writing mode**: a `novel.toml` in a folder lists the chapters in a sidebar (in file-name order, grouped by volume, with status dots), counts Chinese right (as Word does) in every Markdown file, and logs today's words against a daily goal, with streaks and the pace to a deadline (`.mojipad/novel-stats.json`).
  写作模式：文件夹里放 `novel.toml`，侧栏按顺序列出章节（按卷分组、带状态色点）；所有 Markdown 的字数按汉字算对（和 Word 一致）；记录今天写了多少、每日目标、连续天数和截止日前每天要写多少。
- **Copy for serial sites**: a chapter as Bahamut BBCode, Royal Road HTML or indented plain text; Export Book writes each site's chapters and a merged book into `dist/`.
  一键复制成巴哈姆特 BBCode、Royal Road HTML 或段首缩进的纯文本；「导出全书」按平台写进 `dist/`，每章一个文件加一个合稿。
- **Focus mode** (⇧⌘↩): only the text, centered in a serif, typewriter scrolling, the other paragraphs faded.
  专注写作（⇧⌘↩）：只留正文，居中宋体，打字机滚动，其他段落变淡。
- **AI tells (AI 腔)**: stock phrases and patterns of machine prose (嘴角勾起一抹, 不是……而是……, delve …) marked locally, no network; **Remove AI Tells** sends what was found — and, if you agree, a passage of your own chapters as a style sample — and shows "12 → 3" before you replace.
  AI 腔：本地标出 AI 写作常见的套话和句式，不联网；「去 AI 味」把查出的问题逐条交给 AI，经你同意还会附上自己章节的一段做文风样本，替换前显示「AI 腔 12 → 3 处」。
- **Sensitive words**: your own lists for the whole book or per site (晋江's list isn't Bahamut's), a small built-in list with no politics, and a check before Export Book. Found, never replaced.
  敏感词：全书或按平台用你自己的词表，内置一份不涉时政的基础词表，「导出全书」前先检查。只找出来，不自动替换。
- Hourly snapshots while writing, and one before AI replaces text. Markdown tabs keep the last view chosen (preview stays preview from one chapter to the next).
  写作时每小时自动快照，AI 替换前也拍一次。Markdown 标签沿用上次选的视图（读下一章还是预览）。
- See [writing mode](https://github.com/bjmayor/mojipad/blob/main/docs/novel-mode.md).
  详见[写作模式](https://github.com/bjmayor/mojipad/blob/main/docs/novel-mode.md)。

### 0.16.1

- Fix: the large-file view's Open in Editor stays in reach (Replace All and Edit Selected Lines moved to the second row).
  修复：大文件视图的「在编辑器中打开」不再被挤出窗口（「全部替换」「编辑选中行」移到第二行）。
- Fix: stopping a command the AI ran also stops what it started (Linux).
  修复：停止 AI 运行的命令时，它启动的子进程也会一起停止（Linux）。

### What's new in 0.16 / 新功能 — data files, big-file edits, an AI that checks its work

- **Data files**: SQLite databases as tables with read-only SQL; Parquet rows and schema; JSON as a tree filtered with jq; Jupyter notebooks with their outputs.
  数据文件：SQLite 数据库以表格打开，可写只读 SQL；Parquet 显示数据和结构；JSON 树 + jq 过滤；Jupyter 笔记本带输出显示。
- **Large files, editable**: select lines in the large-file view → Edit Selected Lines, ⌘S writes them back; Replace All across the whole file. Never written over another program's change.
  大文件也能改：选中几行 →「编辑选中行」，⌘S 写回；「全部替换」作用于整个文件。别的程序改过文件时不会覆盖。
- **AI that checks its work**: the chat runs commands you approve (tests, builds) and reads the language servers' errors, then fixes and checks again; optional Auto-accept for its edits.
  会自己检查的 AI：对话里 AI 可以运行你同意的命令（测试、编译），读语言服务器的错误，改完再检查；可选「自动接受」修改。
- **Merge conflicts**: Keep Current / Incoming for all at once, Side by Side, and AI Merge.
  合并冲突：一次全部保留当前 / 传入、并排比较、AI 合并。
- **Remote folders, complete**: new / rename / delete on the server from the tree; the server's own language server (completion, errors, go to definition).
  远程文件夹更完整：在文件树里新建、改名、删除服务器上的文件；用服务器上的语言服务器（补全、错误、跳转定义）。
- Fix: CSV and `.http` files show the Edit / Split / Table bar again.
  修复：CSV 和 `.http` 文件重新显示「编辑 / 并排 / 表格」切换栏。

### What's new in 0.15 / 新功能 — tables, requests, servers' folders

- **CSV / TSV as a table** (GBK exports too): filter, sort by column (numbers as numbers), double-click to change a cell — only that cell changes in the file, in its own encoding.
  CSV / TSV 表格视图（GBK 导出文件也行）：筛选、按列排序（数字按大小）、双击单元格修改——文件里只改那一格，保持原编码。
- **`.http` request files** (REST Client / JetBrains format, environments from `http-client.env.json`): ⌘↩ sends the request under the cursor; the response (pretty JSON, headers, time) shows beside it.
  `.http` 请求文件（REST Client / JetBrains 格式，环境来自 `http-client.env.json`）：⌘↩ 发送光标处的请求，响应（格式化 JSON、响应头、耗时）显示在旁边。
- **Remote folders over SSH**: `host:/path/` opens a server's folder in the tree; Find in Folder greps on the server; new terminals open there.
  SSH 远程文件夹：`host:/path/` 把服务器上的文件夹打开到文件树；「在文件夹中查找」在服务器上搜；新终端也在服务器上。
- **Screenshots into Markdown**: paste, and the picture is saved in `images/` and linked.
  Markdown 里粘贴截图：自动存到 `images/` 并插入链接。
- **Git**: who last changed the current line in the status bar (click for the commit); Source Control → PR creates a GitHub pull request (via `gh`).
  Git：状态栏显示当前行最后是谁改的（点击看提交）；「版本控制 → PR」创建 GitHub Pull Request（通过 `gh`）。
- Fixes: ⌘S and other shortcuts work in preview-only and table views; a correct GBK file mentioning 谢谢 no longer gets a "garbled text" banner.
  修复：只显示预览或表格时 ⌘S 等快捷键照常可用；含「谢谢」等字的正确 GBK 文件不再误报乱码。

### What's new in 0.14 / 新功能 — logs, servers, and an AI that knows what's next

- **Logs**: ERROR / WARN in color; "Matching lines only" with an exclude box and level buttons (1 GB in about a second, stack traces kept with their error, live while following); Go to Line takes a time (`15:30`). `*.log` files over 2 MB open in the log view; View → Open in Log View for any file.
  日志：ERROR / WARN 上色；「只看匹配行」+ 排除框 + 级别按钮（1GB 约一秒，堆栈跟着所属错误，跟随末尾时实时过滤）；「跳转到行」可输入时间（`15:30`）。超过 2MB 的 `*.log` 用日志视图打开；任何文件都可「显示 → 用日志视图打开」。
- **Files on servers over SSH**: File → Open Remote File, or `mojipad ssh://host/path`. Your ssh config and keys; nothing to install on the server. Edit and save back (checked against changes on the server), follow remote logs live.
  SSH 打开服务器上的文件：「文件 → 打开远程文件」或 `mojipad ssh://host/path`。用你的 ssh 配置和密钥，服务器上不用装东西；编辑后存回（会先检查服务器上有没有被改过），远程日志可实时跟随。
- **Projects remember their files**: close a project window, and next time its tabs, cursors and expanded folders come back.
  项目记住打开的文件：关掉项目窗口，下次打开时标签页、光标和展开的文件夹都会回来。
- **Predict Next Edit** (AI menu): after an edit, the AI names the next place to change; Tab goes there, Tab again changes it.
  预测下一处修改（「AI」菜单）：改完一处，AI 指出下一处要改的地方，Tab 跳过去，再按 Tab 改好。
- **Hex view** for binary files (go to offset, copy), View → View as Hex for any file; **Help → Performance** shows start-up time, keystroke-to-frame latency and memory, measured.
  二进制文件以十六进制显示（跳转偏移、复制），任何文件可「显示 → 以十六进制查看」；「帮助 → 性能」显示实测的启动时间、按键到画面延迟和内存。

### What's new in 0.13.2 / 新功能 — let AI manage your projects

- **`mojipad project` on the command line** — `list [--all] [--json]`, `add <folder> --name … --tag …`, `remove`, `add-git-base`, `import-vscode`: for scripts and AI agents (Claude Code, Codex …). `--all` lists candidates with how recently each was used and their languages.
  命令行 `mojipad project`：`list [--all] [--json]`、`add <文件夹> --name … --tag …`、`remove`、`add-git-base`、`import-vscode`，方便脚本和 AI 助手（Claude Code、Codex 等）调用。`--all` 列出候选项目，附带最近使用情况和语言。
- **The AI chat manages projects**: ask it to "save the projects I worked on this month, tagged by language" — it looks at your folders, Git activity and languages, then shows the change to your project list for you to accept. It can open a project too.
  AI 对话管理项目：比如「把我这个月常用的项目存起来，按语言打标签」——它查看你的文件夹、Git 活动和语言，把对项目列表的修改给你确认后才生效；也能帮你打开项目。

### What's new in 0.13.1 / 新功能 — projects, the Project Manager way

- **Saved projects**: File → Projects → Save as Project… names the open folder; Edit Project List opens the list (VS Code Project Manager's fields: name, rootPath, tags, enabled). Git base folders: every repository under them is a project too.
  保存项目：「文件 → 项目 → 存为项目…」给当前文件夹起名；「编辑项目列表」直接改 JSON（字段和 VS Code Project Manager 一样：name、rootPath、tags、enabled）。Git 根目录下的每个仓库也自动算作项目。
- **Import from VS Code**: the first ⌥⌘P imports Project Manager's projects and Git base folders from VS Code, Cursor, Insiders …; again any time from File → Projects. VS Code's files are only read.
  从 VS Code 导入：第一次按 ⌥⌘P 自动导入 VS Code、Cursor、Insiders 等的 Project Manager 项目和 Git 根目录；之后可随时从「文件 → 项目」再导入。只读，不改 VS Code 的文件。
- **Switch Project** lists open projects, saved projects (most recently used first, with #tags), folders opened before, then repositories found.
  切换项目依次列出：已打开的项目、保存的项目（最近用过的在前，显示 #标签）、打开过的文件夹、自动找到的仓库。

### What's new in 0.13 / 新功能 — huge files, pictures in AI chat, quick project switching

- **Large files**: files over 64 MB open in a read-only large-file view — a 1 GB log in milliseconds with about 2 MB of memory. Find (regex, case), go to line, select and copy lines, **Follow** a log that keeps growing; any ASCII-compatible encoding (GBK too). Open in Editor for full editing up to 1 GB.
  大文件：超过 64MB 的文件用只读大文件视图打开——1GB 日志几毫秒打开、只占约 2MB 内存。支持查找（正则、区分大小写）、跳到行、按行选择复制、「跟随末尾」看实时增长的日志；GBK 等编码都行。需要编辑时点「在编辑器中打开」（1GB 以内）。
- **Pictures in AI chat**: paste a screenshot, a copied image or picture files into the chat box and ask about them (models that read pictures, e.g. Claude, MiniMax). Each reply has a Copy button.
  AI 对话支持图片：截图、复制的图片或图片文件直接粘贴进输入框一起问（需要能看图的模型，比如 Claude、MiniMax）。每条回答都有「复制」按钮。
- **Switch Project** (⌥⌘P, File → Switch Project, or click the project name above the file tree): open projects and every folder you've opened, searchable.
  切换项目（⌥⌘P、「文件 → 切换项目」或点文件树上方的项目名）：开着的项目和打开过的所有文件夹，输入几个字就能切过去。
- **Faster AI completion**: typing along with a suggestion keeps it without a new request; suggestions can use their own provider and model — DeepSeek's fill-in-the-middle API or a local **Ollama** model (free, no key, nothing leaves your computer); MiniMax uses its high-speed model; multi-line suggestions get the right indentation.
  AI 补全更快：照着建议打字，建议跟着走、不再发请求；补全可单独选服务商和模型——DeepSeek 专门的补全接口，或本机 **Ollama**（免费、不要 Key、代码不出电脑）；MiniMax 默认用高速模型；多行建议的缩进修正。
- Fixes: dimmed line numbers (except the current line) in every theme; no more false "repair garbled text" banner on documents that merely quote mojibake; language servers no longer receive older text from delayed inlay-hint requests.
  修复：所有主题的行号变暗（当前行除外）；只是引用了乱码例子的文档不再误报「修复乱码」；延迟的内联提示请求不再把旧文本发给语言服务器。

### What's new in 0.12 / 新功能 — an AI that works on your project, on your own key

- **AI Chat** (⌃⌘I): ask about the whole project; the model lists, searches and reads files itself, and every change it wants to make opens side by side for you to Accept or Reject. DeepSeek, MiniMax, Claude or any OpenAI / Anthropic-style service.
  AI 对话（⌃⌘I）：就整个项目提问，模型自己列文件、搜索、读代码；它要改的每一处都并排显示，由你接受或拒绝。支持 DeepSeek、MiniMax、Claude 及任何兼容 OpenAI / Anthropic 接口的服务。
- **AI completion as you type** (AI → Suggest While Typing): grey suggestions at the cursor, Tab to take; DeepSeek uses its fill-in-the-middle API. Off by default.
  AI 边写边补全（AI → 边写边补全）：光标处灰色建议，Tab 采用；DeepSeek 用专门的补全接口。默认关闭。
- **Replace in folder**: Find in Folder → Replace All, keeping each file's encoding (GBK stays GBK) and line endings.
  在文件夹中替换：「在文件夹中查找」→「全部替换」，每个文件保持原编码（GBK 还是 GBK）和换行符。
- **Path bar** above the editor: folders › file › the function you're in.
  编辑器上方的路径栏：文件夹 › 文件 › 光标所在的函数。

### What's new in 0.11 / 新功能 — the everyday editing of a full IDE

- **Language servers, fully**: completion as you type (⌃Space; words of the file when there's no server), errors and warnings underlined and listed in Problems (⇧⌘M or the status-bar counts), quick fixes (⌘.), rename (F2), Format Document through the server, inlay hints.
  完整的语言服务器功能：边打字边补全（⌃空格；没有语言服务器时用文件里的词）、错误警告波浪线并汇总在「问题」（⇧⌘M 或点状态栏计数）、快速修复（⌘.）、重命名（F2）、用语言服务器格式化、内联类型提示。
- **Command palette** (⇧⌘P / F1, or `>` in Go to File) and **split editors** (⌘\\).
  命令面板（⇧⌘P / F1，或在「转到文件」里输入 `>`）和左右分屏（⌘\\）。
- **Tabs**: right-click for Close Others / to the Right / Saved / All, Copy Path, Reveal, Split Right, Move to New Window; middle-click closes; ⌥⌘T / ⌥⌘C / ⌥⌘R. Tabs with unsaved changes are never closed in bulk.
  标签：右键关闭其他 / 右侧 / 已保存 / 全部、复制路径、在访达中显示、向右拆分、移到新窗口；中键关闭；⌥⌘T / ⌥⌘C / ⌥⌘R。有未保存修改的标签不会被批量关闭。
- **File tree**: right-click for New File / Folder, Rename (open tabs follow), Move to Trash, Copy Path, Open in Terminal.
  文件树右键：新建文件 / 文件夹、重命名（打开的标签跟着改）、移到废纸篓、复制路径、在终端中打开。

### What's new in 0.10 / 新功能 — Claude Code connects, and every agent change is on a timeline

- **Claude Code connects to Mojipad** (`/ide`): run `claude` in Mojipad's terminal and it connects by itself — it sees the file and selection you're on, opens files, and its proposed edits open side by side for you to Accept or Reject.
  Claude Code 直连 Mojipad（`/ide`）：在 Mojipad 的终端里运行 `claude` 就自动连上——它知道你正在看的文件和选中的内容，能打开文件，要改的代码并排显示，由你点「接受 / 拒绝」。
- **Timeline** (sidebar → Timeline, Git folders): every change agents (or any program) make, step by step; each file's diff one click away, any file or whole step revertible. Your staging area and history are never touched.
  时间线（侧边栏 → 时间线，Git 项目）：AI 助手（或任何程序）的每一步改动按时间列出，点开就是对比，单个文件或整步都能撤回；不动暂存区和提交历史。
- **Tabs in the title bar**, file-type badges in the tree and tabs, and a start page with your recent projects in new windows (you can still just start typing).
  标签并入标题栏，文件树和标签显示文件类型徽标；新窗口有启动页（最近项目、常用操作），照样可以直接打字。

### What's new in 0.9 / 新功能 — a terminal for your AI agents, and a window per project

- **Built-in terminal** (⌃\`, View → Terminal): your shell under the editor, in the project folder. Start Claude Code or Codex from the ⌄ next to +. Files they change reload in the editor as you watch (files with unsaved edits are never overwritten), and the file tree and Source Control follow. Full color, Chinese input, mouse selection, ⌘C / ⌘V, ⌘K to clear, ⇧Enter for a new line in agent prompts, ⌘-click a `path:line` or URL in the output to open it.
  内置终端（⌃\`，或「显示 → 终端」）：编辑器下方、项目目录里的 shell。＋ 旁边的 ⌄ 一键启动 Claude Code / Codex。它们改的文件在编辑器里实时刷新（有未保存修改的文件不会被覆盖），文件树和版本控制也跟着更新。全彩色、中文输入法、鼠标选择、⌘C / ⌘V、⌘K 清屏、⇧回车在 Agent 输入框换行，⌘ 点击输出里的 `路径:行号` 或网址直接打开。
- **Several windows, one project each** (File → New Window, ⇧⌘N): opening another folder gives it its own window; files go to the window of their project; every window comes back after quitting, with its tabs and unsaved text. Settings are shared and apply everywhere at once.
  多窗口：「文件 → 新建窗口」（⇧⌘N）；打开另一个项目会开新窗口，文件自动交给所属项目的窗口；退出后所有窗口连同标签页和未保存内容都会恢复。设置所有窗口共用，改一处处处生效。
- Settings are saved as soon as they change (they used to be saved only when quitting).
  设置一改就保存（以前只在退出时保存）。

### What's new in 0.8 / 新功能 — previews, formatting and diagrams

- **Markdown and HTML preview** (⇧⌘V): Edit, Split or Preview above the text. Tables, code blocks and local images render; ticking a task box in the preview updates the source. In Markdown, Enter continues a list and ends it on an empty item.
  Markdown / HTML 预览（⇧⌘V）：编辑、并排、预览三种视图。表格、代码块、本地图片都能显示；在预览里勾选任务框会同步改原文。Markdown 里回车自动续写列表，空项回车结束列表。
- **Format Document** (⇧⌥F, also in the right-click menu) for JSON: keeps key order, numbers and comments; errors point to the line and column. Plus Minify JSON.
  格式化文档（⇧⌥F，右键菜单里也有）：JSON 美化，保留键顺序、数字原样和注释；出错时指出行列。另有压缩 JSON。
- **Matching tags** highlighted in HTML and XML. **Open in Browser** for HTML.
  HTML / XML 里高亮光标所在标签和它的配对标签；HTML 可在浏览器打开。
- **Excalidraw and XMind viewers** (read-only): drag to pan, ⌘-scroll to zoom. XMind (new and XMind 8) opens as a mind map with sheets, an outline and Copy as Markdown.
  Excalidraw 和 XMind 只读查看：拖动平移、⌘ + 滚轮缩放。XMind（新版和 XMind 8）显示为左右展开的思维导图，支持多画布、大纲视图、复制为 Markdown。
- **Archify**: files named `name.<type>.json` get a Render button that runs your installed Archify and opens the result.
  Archify：`名字.<类型>.json` 文件可一键调用你本机安装的 Archify 渲染并在浏览器打开。

### What's new in 0.7 / 新功能 — AI, with your own key

- **AI on the selection** (⌘K, right-click → AI, or the AI menu): improve writing, fix spelling & grammar, make shorter, translate Chinese ⇄ English, explain, summarize, or type any instruction. The reply streams in under the editor; edits show what changed word by word, then Replace (undoable), Insert Below or Copy.
  对选中的文字用 AI（⌘K、右键 → AI 或「AI」菜单）：润色、改错、精简、中英互译、解释、总结，或者输入任意指令。结果在编辑器下方逐字出现，改写会逐词标出改动，然后替换（可撤销）、插入到下方或复制。
- **Write commit messages** (✨ in Source Control) from the changes to commit, in the style of your recent commits.
  在版本控制里点 ✨，根据要提交的改动、按最近几次提交的风格写提交说明。
- **Providers**: DeepSeek, MiniMax, Anthropic (Claude), or any service speaking the OpenAI or Anthropic API (Kimi, Qwen, GLM, OpenAI, a local Ollama …). Keys stay in the system keychain; nothing is sent until you ask, and only the selection (or the document, or the diff).
  服务商：DeepSeek、MiniMax、Anthropic（Claude），或任何兼容 OpenAI / Anthropic 接口的服务（Kimi、通义、智谱、OpenAI、本地 Ollama 等）。Key 存在系统钥匙串里；你不用就不联网，只发送选中的文字（或全文、或要提交的改动）。
- Built-in labels (Cut, Copy, Paste, Search …) now follow the interface language.
  组件自带的文字（剪切、拷贝、粘贴、搜索等）跟随界面语言。

### What's new in 0.6 / 新功能

- **Source Control for Git and SVN** (⌃⇧G): see every change in the sidebar, click for its diff, stage / unstage / discard, commit (⌘↩) or amend, stash; switch and create branches, fetch, pull, push.
  Git / SVN 版本控制（⌃⇧G）：侧边栏列出所有改动，点开看对比；暂存、取消暂存、放弃修改，提交（⌘↩）或修改上次提交，储藏；切换和新建分支，获取、拉取、推送。
- **History and Blame**: the history of the repository or of one file, each commit's files and diffs; who last changed every line.
  历史和逐行追溯：仓库或单个文件的提交历史、每次提交改了哪些文件；每一行最后是谁改的。
- **Merge conflicts**: conflict blocks colored in the editor with Keep Current / Keep Incoming / Keep Both, then mark resolved; continue or abort a merge or rebase.
  合并冲突：编辑器里给冲突块上色，一键保留当前、传入或两者，然后标记已解决；继续或中止合并、变基。
- **Revert Change at Caret** (undoable), and changed files colored in the file tree.
  还原光标处的修改（可撤销），文件树里给有改动的文件上色。
- **Language servers follow the project's versions**: `rust-toolchain.toml`, `.nvmrc`, `.python-version`, `.tool-versions`, `mise.toml` …, or `.mojipad/settings.json` to pin a server version; a missing version installs in one click. Project files can only name versions, never programs to run.
  语言服务器按项目指定的版本：`rust-toolchain.toml`、`.nvmrc`、`.python-version`、`.tool-versions`、`mise.toml` 等，或用 `.mojipad/settings.json` 指定语言服务器版本；没装就一键安装。项目文件只能写版本号，不能指定要运行的程序。

### What's new in 0.5 / 新功能

- **Material 3 themes**: pick one color (14 Material swatches or any color) and Google's dynamic color algorithm generates matching light and dark themes for the whole window and the syntax highlighting, with readable contrast guaranteed.
  Material 3 主题：选一种颜色，用 Google 的动态配色算法生成整套浅色、深色主题和代码高亮，对比度有保证。
- **Settings (⌘,)**: scheme style, contrast, light/dark/system, backgrounds (soft green, parchment, black, any color), editor font, size, line height, current line, indent guides, whitespace, interface size.
  设置页：风格、对比度、浅色/深色/跟随系统、背景（豆沙绿、羊皮纸、纯黑、任意颜色）、字体、字号、行高、当前行、缩进线、空白字符、界面字号。
- **Custom themes**: save the current theme as a JSON file and edit it; theme files reload as soon as they're saved.
  自定义主题：把当前主题存成 JSON 文件随意修改，保存即生效。
- Language servers now work on Windows (file paths were sent in a form servers didn't understand).
  修复：Windows 上的语言服务器现在可以正常工作。

### What's new in 0.4.1 / 新功能

- **Finds your language servers wherever your shell does** (nvm, fnm, asdf, mise, gvm …), and checks each one actually runs.
  像终端一样找到语言服务器（nvm、fnm、asdf、mise、gvm 等），并确认能运行。
- **One-click install** when a server is missing (intelephense, pyright, typescript-language-server, gopls, rust-analyzer, clangd …), into Mojipad's own folder.
  缺语言服务器时一键安装，装在 Mojipad 自己的目录里。
- **Status bar switcher**: see the server and version, switch between installed copies, pick a path, or turn it off per language.
  状态栏显示语言服务器和版本，可切换版本、选择路径、按语言关闭。

### What's new in 0.4 / 新功能 — a code reader

- **Go to Definition** (F12 or ⌘-click) with **Back / Forward** (⌃- / ⌃⇧-), **Find References** (⇧F12) and **Show Callers** (⌥⇧H), each result labelled with the function it sits in.
  转到定义（F12 / ⌘+点击）、后退 / 前进、查找引用、查看调用者，每条结果都标出所在函数。
- **Outline** (⌘R) and **Go to Symbol in Folder** (⌘T); hover a name to see its signature and doc comment.
  文件大纲（⌘R）、文件夹内符号搜索（⌘T）；鼠标悬停显示签名和文档注释。
- Works out of the box for Rust, Python, JS/TS, Go, C/C++, Java, C#, Ruby and PHP via a built-in index. If a language server is installed (rust-analyzer, gopls, clangd, pyright, typescript-language-server, …) Mojipad uses it automatically for exact, type-aware answers.
  内置索引开箱即用，支持 11 种语言；装了语言服务器（rust-analyzer、gopls、clangd、pyright 等）会自动使用，结果按类型精确匹配。

Also: open a folder with a file tree and ⌘P (0.3); regex find & replace, Find in Folder in any encoding, Convert to UTF-8, compare, Git/SVN marks, Vim mode (0.2).
此前已有：文件夹与文件树、⌘P（0.3）；正则查找替换、跨编码文件夹查找、批量转 UTF-8、文件对比、Git/SVN 标记、Vim 模式（0.2）。

### Downloads

| | |
|---|---|
| macOS 11+ (Apple silicon & Intel) | `Mojipad-…-macos-universal.dmg` — signed & notarized |
| Windows 10/11 x64 | `…-windows-x64-setup.exe` (adds "Open with") or `…-portable.zip` |
| Linux x64 | `…-linux-x64.tar.gz` — unpack, run `./install.sh` |

Checksums: `SHA256SUMS.txt`. See the [README](https://github.com/bjmayor/mojipad#readme) and the
[encoding benchmark](https://github.com/bjmayor/mojipad/blob/main/docs/benchmark.md).
