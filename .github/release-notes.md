**Mojipad** — open any text file: instantly, never garbled, never lost.
双击任何文本文件：秒开、不乱码、不丢内容。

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
