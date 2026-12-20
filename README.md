<p align="center"><img src="assets/icon.png" width="128" alt="Mojipad icon"></p>

<h1 align="center">Mojipad</h1>

<p align="center"><b>Open any text file: instantly, never garbled, never lost.</b><br>
A fast, cross-platform replacement for Notepad and TextEdit that gets text encodings right.</p>

<p align="center"><a href="README.zh-CN.md">中文说明</a> ·
<a href="#install">Install</a> ·
<a href="docs/benchmark.md">Benchmark</a></p>

![Mojipad showing a GBK-encoded Chinese novel next to a Rust file and a log](docs/images/hero-en.png)

Double-click a log, a config file, a CSV, or a file someone sent you from a
Chinese, Japanese or Korean Windows machine. Mojipad opens it in a blink, in
the right encoding, and writes it back byte-for-byte the way it came.

## Why Mojipad

**Never garbled.**
- Mojipad detects the encoding of legacy files correctly about 96% of the
  time on short real-world text, whatever your system language
  ([benchmark](docs/benchmark.md)).
- Firefox's detector, given the same locale hint, scores 57–83%: on a
  Chinese system it reads every Big5, Shift_JIS and EUC-KR file as GBK.
- When Mojipad isn't sure, it doesn't guess silently. It shows each
  candidate encoding side by side, and you click the one that reads right.
  Your choice is remembered for that file.

![When unsure, Mojipad shows the candidates side by side](docs/images/unsure-en.png)

**Repairs mojibake.** Text that was garbled by an earlier wrong conversion
can often be fixed in one click (undoable):
- "鏂囦欢" — UTF-8 read as GBK, then saved like that.
- "cafÃ©" — UTF-8 read as Latin-1.
- "ÖÐÎÄ" — GBK read as Latin-1.

In the benchmark, no correct text was ever flagged, and garbled text was
recovered exactly in 89–100% of cases.

![Mojibake detected, with a preview of the repair](docs/images/mojibake-en.png)

**Saves exactly what it opened.**
- Encoding, byte-order mark and line endings (LF/CRLF/CR) are kept.
- If you type a character the file's encoding can't store (say, an emoji
  in a GBK file), Mojipad says so and offers GB18030 or UTF-8 instead of
  silently writing `?`.
- Binary files and files with undecodable bytes open read-only, so saving
  can't damage them.

**Never loses your work.**
- Quitting doesn't ask "Save changes?". Unsaved tabs, including ones never
  saved to a file, come back exactly as you left them after a restart, a
  crash or a reboot.
- Files changed by another program reload automatically, or you're told
  if you have unsaved edits.

**Fast.** A 100 MB log opens in about half a second and stays responsive.
Bigger files (over 64 MB) open in a large-file view: a 1 GB log opens in a
few milliseconds using about 2 MB of memory, with find (regex), go to line,
copy, Follow for logs that keep growing, and editing of selected lines.
Help → Performance shows the numbers on your machine (start-up, keystroke
to frame, memory).

**Next to VS Code** (same Mac, [measured](docs/vs-vscode.md)):

| | Mojipad | VS Code |
|---|---|---|
| Memory, empty | 42 MB | 774 MB |
| 1 GB log | opens, 46 MB | "not displayed … very large" |
| Busy after opening a 100 MB log | 0.7 s | 13 s |
| GBK file | reads right | garbled |

**Reads logs.** Logs (`*.log` over 2 MB, or View → Open in Log View) show
ERROR / WARN in color; "Matching lines only" with an exclude box and level
buttons filters a gigabyte in about a second — stack traces stay with their
error, and it keeps filtering while you Follow. Go to Line also takes a
time: `15:30` or `12-11 09:00`. Files on servers open over SSH (File → Open
Remote File, or `mojipad ssh://host/var/log/app.log`): your ssh config and
keys, nothing installed on the server; edit and save back (with a check
that nobody changed it meanwhile), or follow a remote log live. Binary files
open as hex.

**Writes books.** A `novel.toml` in a folder turns on writing mode: the
sidebar lists chapters with their counts, today's words against a daily goal,
and counts Chinese right (one per character, as Word does). Copy a chapter as
Bahamut BBCode, Royal Road HTML or indented plain text, or export the whole
book. Focus mode leaves only the text, with typewriter scrolling and the other
paragraphs faded. AI tells (stock phrases and patterns of machine prose) are
marked, and Remove AI Tells rewrites in your own voice; sensitive words are
checked against your lists for each site. Plain Markdown files, git-friendly. See
[writing mode](docs/novel-mode.md) (in Chinese).

**Trustworthy.** No telemetry, no account. Nothing goes online unless you
ask for it (AI with your own key, Git fetch/push, installing a language
server). Signed and notarized on macOS. MIT licensed.

### Also

Tabs · open a folder (file tree, ⌘P) · find & replace with regular expressions (`$1` groups), every match
highlighted · column selection and multiple cursors · Vim mode · compare files ·
Markdown and HTML preview side by side · format JSON (comments kept) and Markdown tables · matching HTML/XML tags highlighted · Excalidraw and XMind viewer · Archify diagrams · Git/SVN source control · AI with your own key (DeepSeek, MiniMax, Claude …) · find in folder · convert a folder to UTF-8 · recent files · go to line · syntax highlighting for ~200 languages ·
word wrap · zoom · light/dark mode following the system · drag & drop ·
"Open With" integration · English and Chinese UI · encoding declared in the
file (`<meta charset>`, `# coding:`) respected.

## Project tools

Choose **Tools** in the title bar and dock the panel left, right or below the editor. Quick tabs switch between Run, AI, Calls, Outline and Issues. Project Preferences can swap the sidebar and chat, add a run shortcut and keep a local font and theme. The active window determines the app theme. Preferences and command favorites live in local app data.

- **Run & Terminal** uses nearby Cargo, Go, frontend, Flutter, Swift, Python, PHP and Godot manifests. Save first. F5 runs, F6 filters tests by the preceding test declaration and Shift+F5 repeats. Filters depend on the test framework. Godot runs tests/run.gd if present and falls back to a headless editor check. Click a diagnostic to jump, save commands, rename terminals or split with ◫. Switching projects keeps terminal sessions separate.
- **Debug** starts pdb for Python, Delve for Go or LLDB for a built executable. The Go version used for running, testing and debugging is the project's (see *Versions of Go, Node, Python, PHP and Rust* below). At the debugger prompt use the panel for breakpoints, stepping, locals and stack traces.
- **AI Tasks and Review** lists built-in chat activity and estimates Claude Code and Codex status from terminal output. In a Git project choose Start before a task and Collect afterwards. Review includes all intervening working tree edits and non-ignored new files. Compare, mark as kept or confirm a restore. Restoring a new file deletes it. Later edits block restoration. Reviews last for the window session.
- **Navigation and APIs** adds definition previews, current function signatures, name-based caller trees, bookmarks and jump history. Pick related repositories to search up to 500 results. Match a URL on the current line to Go routes, handlers and HTTP files. Open a request and send it manually to inspect its response.
- **Worktrees and Database** accepts a branch and destination to create a checkout or two branches to compare. Refresh to switch or remove without force. Database uses installed psql, mysql and redis-cli clients and their local connection defaults. Enter a database or Redis host for column or key discovery. Confirm queries twice. History stays in memory. Keep passwords out of queries and command favorites.
- **Godot and writing** adds basic GDScript navigation, scene nodes, image previews and scene launch. Leave Notes blank for Markdown and [[wiki]] links or enter a search term. Story scans Markdown and text lines such as “关系 林 → 陈”, “事件 2026-03-01 初遇” and “设定 林.故乡=上海”, sorting dates lexically and flagging conflicting values.

## Install

Download from the [latest release](https://github.com/bjmayor/mojipad/releases/latest):

| Platform | File | Notes |
|---|---|---|
| macOS 11+ (Apple silicon & Intel) | `Mojipad-…-macos-universal.dmg` | Signed and notarized. Drag to Applications, then right-click a text file → Open With → Mojipad. |
| Windows 10/11 (x64) | `Mojipad-…-windows-x64-setup.exe` or `…-portable.zip` | The installer adds Mojipad to "Open with" for common text files; no admin rights needed. |
| Linux (x64, glibc 2.35+) | `mojipad-…-linux-x64.tar.gz` | Unpack and run `./install.sh` (installs to `~/.local`). Needs Vulkan. |

On macOS you can also use Homebrew, which adds a `mojipad FILE…` command too:

```sh
brew tap bjmayor/tap
brew trust --cask bjmayor/tap/mojipad   # Homebrew 7+: trust the tap once
brew install --cask bjmayor/tap/mojipad
```

Windows and Linux builds are produced by CI and have seen less real-world
use than the macOS build. Please [report problems](https://github.com/bjmayor/mojipad/issues).

### Build from source

Rust 1.100 or newer:

```sh
git clone https://github.com/bjmayor/mojipad && cd mojipad
cargo run --release -- some-file.txt
```

On Linux, install the system libraries first (Ubuntu/Debian):
`sudo apt install gcc g++ clang libfontconfig-dev libwayland-dev libxkbcommon-x11-dev libx11-xcb-dev libssl-dev libzstd-dev libvulkan1`.

## Keyboard shortcuts

Ctrl instead of ⌘ on Windows and Linux.

| | |
|---|---|
| New / Open / Save / Save As | ⌘N / ⌘O / ⌘S / ⇧⌘S |
| Open folder / Go to file / Sidebar | ⇧⌘O / ⌘P / ⌘B |
| Switch project | ⌥⌘P |
| New window / close window | ⇧⌘N / ⇧⌘W |
| Command palette / split editor | ⇧⌘P (F1) / ⌘\\ |
| Close other tabs / copy path / reveal in Finder | ⌥⌘T / ⌥⌘C / ⌥⌘R |
| Rename symbol / quick fix / problems / suggest | F2 / ⌘. / ⇧⌘M / ⌃Space |
| AI chat | ⌃⌘I (Ctrl+Alt+I) |
| Source Control / commit from the message box | ⌃⇧G / ⌘↩ |
| Ask AI (on the selection) / accept the result | ⌘K / ⌘↩ |
| Markdown / HTML preview beside the text | ⇧⌘V |
| Focus mode (writing) | ⇧⌘↩ |
| Format document (JSON, Markdown tables) | ⇧⌥F |
| Terminal: show / hide, new | ⌃\` / ⌃⇧\` |
| Definition / references / callers | F12 or ⌘-click / ⇧F12 / ⌥⇧H |
| Symbol in file / in folder | ⌘R / ⌘T |
| Back / forward | ⌃- / ⌃⇧- (Alt+← / Alt+→) |
| Close tab / next / previous | ⌘W / ⌃Tab / ⌃⇧Tab |
| Find / Replace | ⌘F / ⌥⌘F (Ctrl+F / Ctrl+H) |
| Find in folder | ⇧⌘F (Ctrl+Shift+F) |
| Find next / previous | ⌘G / ⇧⌘G, Enter / ⇧Enter in the find bar (F3 / ⇧F3) |
| Match case / whole word / regex | ⌥⌘C / ⌥⌘W / ⌥⌘R in the find bar |
| Column selection | ⌥⇧ + drag; ⌥-click adds a cursor; ⌘⌥↑ / ⌘⌥↓ add cursors above / below |
| Go to line | ⌘L (Ctrl+G) |
| Word wrap | ⌥Z |
| Zoom in / out / reset | ⌘= / ⌘- / ⌘0 |

**Compare files** (File → Compare With…): the current tab against the version
saved on disk, the last Git/SVN commit, the clipboard, another tab or any file.
Side by side, lines aligned, changed words highlighted, ↑/↓ to step through
differences.

**Git and SVN** (Source Control menu, ⌃⇧G; uses the `git` / `svn` you have
installed):
- *Source Control* in the sidebar: conflicts, staged changes, changes and
  untracked files; click one to see its diff. Stage, unstage, discard (asks
  first), commit (or amend), stash and bring stashes back.
- Branch menu: switch to a local or remote branch, create one, fetch, pull,
  push (setting the upstream the first time); ahead/behind counts. SVN:
  update and commit.
- *History* of the repository or the current file: commits with their
  message, author and files; click a file for what that commit changed.
- *Blame*: who last changed every line; click to see the commit.
- *Merge conflicts*: blocks tinted in the editor, with Keep Current / Keep
  Incoming / Keep Both, then Save and Mark Resolved; Continue or Abort the
  merge or rebase from the sidebar.
- In the editor: added/changed/deleted lines marked in the gutter, *Revert
  Change at Caret* (undoable), compare with the last commit. Changed files
  are colored in the file tree.

**AI** (right-click → AI, the AI menu or ⌘K; off until you add a key in Settings → AI):
- Select text, then *Improve Writing*, *Fix Spelling & Grammar*, *Make
  Shorter*, *Translate* (Chinese ⇄ English), *Explain* or *Summarize* — or
  type your own instruction. Nothing selected: the whole text, or for an
  instruction, new text at the caret.
- The reply streams in under the editor; edits show what changed word by
  word. *Replace* (undoable), *Insert Below*, *Copy* or *Discard*.
- *Write Commit Message* (✨ in Source Control) from the staged changes, in
  the style of your recent commits.
- Providers: DeepSeek, MiniMax, Anthropic (Claude), or any service speaking
  the OpenAI (`/chat/completions`) or Anthropic (`/v1/messages`) API — Kimi,
  Qwen, GLM, OpenAI, a local Ollama. Keys are kept in the system keychain
  (or read from `DEEPSEEK_API_KEY`, `MINIMAX_API_KEY`, `ANTHROPIC_API_KEY`).
  Only the selection (or the document, or the diff) is sent, and only when
  you ask.

**Windows, one project each**: File → New Window (⇧⌘N); opening another
folder — from a window that already has one, from the Finder, or with
`mojipad ~/other-project` — gives it its own window (or brings back the one
that has it). Files go to the window whose folder holds them. Quitting keeps
every window, with its tabs and unsaved text, for next time; settings are
shared and change everywhere at once.

**Agent permissions**. Choose **Enable Project Full Access…** from the terminal ⌄ menu or Tools → AI Tasks. Confirmation saves the choice locally for this project. New and resumed Claude Code sessions skip permission checks, and Codex bypasses approvals and sandboxing. Both can modify or delete files outside the project without asking. Use only in a trusted, isolated environment. A warning stays on the terminal tab. Restart running agents after turning this off. By default Mojipad uses CLI permissions. Built-in chat, remote folders and loose files are unaffected.

**Terminal** (⌃\`, View → Terminal): your shell in a panel under the editor,
in the folder you opened — run Claude Code, Codex or any CLI there (the ⌄
next to + starts one). In an open project, launching Claude Code or Codex
continues its latest conversation in that directory. Choose New chat in
the ⌄ menu to start fresh or set `terminal_auto_resume` to `false` to
disable automatic resume. Files they change reload in the editor while you
watch (unless you have unsaved edits there), and the file tree and Source
Control follow. Full colors, Chinese input, mouse selection that copies as
you select (⌘V pastes, ⌘K clears; in programs that use the mouse, such as
Claude Code, hold ⇧ or ⌥ to select in the terminal itself), scrollback,
⇧Enter for a new line in agent prompts; ⌘-click a `path:line` or a URL in
the output to open it. Esc, ⌃C and the other control keys go to the
program; ⌘ shortcuts stay with Mojipad.

**AI panel** (⌃⌘I): opens by itself when you open a project (not for a lone
file). Its header switches between **Claude Code**, **Codex** and **Mojipad AI**
(the chat below). **Claude Code is a native chat** (no terminal): it runs your
installed `claude` in the project's folder over its stream-json protocol, shows
the reply, the thinking time, and each tool as a card (Bash input and output,
a file's name and a preview of what is written, edits as red and green lines),
asks before it changes anything (Allow / Deny), and continues the project's
last conversation, with what was said in it on screen. **History** in the header
lists this project's earlier conversations (only this project's, read from Claude
Code's own transcripts, so those started in a terminal or VS Code in the same
folder are there too) and opens one; New starts a fresh one. The toolbar switches the
model and the permission mode (Ask, Accept edits, Plan, and Full Access, which
asks you to confirm and then never asks again for that conversation; New
returns to asking), shows how much of the
5-hour and weekly limits you have used, and a banner appears when you are close
to a limit. Type while it works and the message is sent when the turn ends; ⎋
or Stop interrupts. Type `/` for Claude Code's own commands (`/effort high` works like in the
terminal). Its conversations are recorded under Mojipad's own name, so Claude Code's own `/resume` in a
terminal lists them too (conversations started by earlier builds were recorded as SDK sessions, which that
list hides; `claude --resume <id>` and Mojipad's History still open them). The command list is there from the start, with what each command does; arrows, Tab and Enter
pick from it. Type `@` and a file name to attach a file from the project; paste a screenshot or
a picture file to send it with the message (Claude Code and Codex). `/model`, `/effort` and `/resume` open a
list in the chat where a terminal would open a screen, `/clear` is New, and commands that only work in
a terminal (such as `/doctor`) say so. A **Chrome** switch in the toolbar connects Claude in Chrome
(it starts Claude Code with `--chrome`, on the same conversation; `/chrome` does the same, and
`"claude_chrome": true` makes it the default; the Chrome extension must be installed). When Claude Code
retries a failed request itself, the working line says which try it is on; when a turn ends in an
error or the connection is lost, **Retry** under the error sends the message again. In a terminal version,
**Chat view** goes back to the chat, and the choice is kept per agent. When it asks you a question with options (`AskUserQuestion`) the options are
buttons, and a plan (plan mode) can be approved or sent back, in the chat. **Terminal** in the
header shows the real Claude Code terminal instead (set `"ai_native": false` to
make that the default; `"claude_command"` names a `claude` that is not on your
PATH). **Codex is the same chat**: it runs `codex app-server`, so you get its replies, commands
with their output, file changes as diffs, Allow / Deny before it acts, its models and reasoning
effort, its weekly limit, and its own history list (`"codex_command"` names a `codex` that is
not on your PATH). Its permission modes are Ask first, Read only and Full Access.
**DeepSeek** is the third agent in the switch: it runs DeepSeek Harness (`dsh --profile acp`, installed with
the DeepSeek Harness app; `"deepseek_command"` names a `dsh` elsewhere) through the Agent Client Protocol,
with the same chat. Its replies, commands, file changes as diffs, Allow / Deny, models and reasoning effort
work as above; it reports how full its context is instead of a limit. Full Access restarts it on the same
conversation. Pictures go with the message only when Harness says its model reads them (it decides from the
model in its own settings, so a text-only default such as a local Ollama model turns them off). Harness's
modes (Standard, Chat, PTC, Minimal, Creative) are chosen by its own app and cannot be chosen over this
protocol yet. DeepSeek has no terminal version, and Harness keeps no titles or history for the list. Each project keeps its
own sessions, and switching never ends one. New starts a fresh conversation.
The panel remembers your last choice; the first time it picks the first agent
it finds installed. To stop it opening by itself, set
`"ai_panel_default_open": false` in `settings.json`.

**AI chat** (⌃⌘I, AI → AI Chat; Mojipad AI in the panel): ask about the project — the model lists,
searches and reads files itself, and every change it wants to make opens
side by side for you to Accept or Reject (nothing is written before you
do). Paste screenshots or pictures into the box to ask about them (models
that read pictures, such as Claude or MiniMax). Works with DeepSeek, MiniMax,
Claude or any OpenAI / Anthropic-style service, on your own key.

**AI completion as you type** (AI → Suggest While Typing): pause and a grey
suggestion appears at the cursor; Tab takes it, and typing along with it
keeps it without a new request. Suggestions can come from a different
provider than chat — DeepSeek's fill-in-the-middle API, or a local Ollama
model (free, nothing leaves your computer). Off by default, since each
suggestion is a request.

**Sidebar** Right-click the tab strip to choose which tabs to show. Files
stays visible. Your choices apply across windows. Outline lists the current
file’s classes, functions and other definitions. Click a name to jump to it
while keeping AI chat open on the right.

**Projects** Select Projects next to Problems in the sidebar. Search by
name, path or `#tag`, then choose Open to switch in place or New Window to
keep your current window. Click ⋯ or right-click a project to rename it
or remove it from the list. Both actions leave the folder untouched.
To remove local files too, choose **Delete Project Folder…**, check the full
path and type the actual folder name. Confirm to move the entire folder,
including uncommitted changes, to the system Trash.
Removed folders stay out of Git and recent project suggestions until you
add them back with Save as Project. For quick switching, press ⌥⌘P or click the
project name above the file tree. As in VS Code's Project Manager, save the open
folder under a name (File → Projects → Save as Project…), edit the list as
JSON with tags, and give Git base folders whose repositories all count as
projects. Opening the switcher for the first time imports Project Manager's list from VS Code, Cursor
and the like. The switcher shows open projects, saved ones (most recently
used first), folders opened before and the repositories found; pick one and
its window comes up (or it opens).

Projects that share a name prefix up to the last `/` form a collapsible group.
Search includes collapsed projects. Git worktrees are grouped by repository.
Expand a group to check branches and changed file counts. An AI terminal
label means a terminal launched for that assistant is still open. Press
⌥⇧⌘P to return to the previous project, activating its window if open.

A project's window remembers its files: close it, and the next time the
project opens its tabs, cursors and expanded folders come back.

**CSV / TSV as a table** (any encoding — a GBK export from Excel too):
filter rows, sort by a column (numbers as numbers), double-click a cell to
change it; the file keeps its encoding, line endings and every other byte.

**`.http` files**: requests in the REST Client / JetBrains format (`###`
between them, `@host = …`, `{{host}}`, environments from
`http-client.env.json`); ⌘↩ sends the one under the cursor, the response
(pretty JSON, headers, timing) shows beside it.

**Markdown**: paste a screenshot and it's saved in `images/` next to the file
and linked. **Git**: the status bar names who last changed the line under the
cursor, when and why (click for the commit); Source Control → PR pushes the
branch and opens a GitHub pull request (title and description drafted from
the commits; uses your `gh` login). **Remote folders**: `host:/var/www/`
opens a server's folder in the tree — Find in Folder greps on the server,
new terminals open there, new / rename / delete happen on the server, and
the server's own language server (rust-analyzer, gopls, pyright … if
installed there) gives completion, errors and go-to-definition.

**Data files**: SQLite databases open as tables (tables on the left, any SQL
above — read-only, nothing can be changed by accident); Parquet files show
their rows and schema; JSON gets a tree beside the text (View → Preview),
filtered with jq (`.items[] | select(.price > 10)`); Jupyter notebooks show
their cells with outputs, pictures and errors.

**Merge conflicts**: tinted in the editor with Keep Current / Incoming /
Both for each, or for all at once; Side by Side shows the two versions; AI
Merge combines both sides (undoable).

**Large files, editable**: in the large-file view, select lines and Edit
Selected Lines opens them in a tab of their own — ⌘S puts them back; Replace
All runs through the whole file. The file is rewritten beside itself and
swapped in, and nothing is written if another program changed it meanwhile.

**AI that checks its work**: in the AI chat, the AI can run commands (tests,
a build — you approve each one, or all of them for that chat) and read the
language servers' errors, then fix and check again. Auto-accept writes its
edits without the side-by-side review (Git has them).

**Predict Next Edit** (AI menu, off by default): after an edit, pause and
the AI names the next place that has to change (a renamed field's other
uses …); Tab goes there, Tab again makes the change.

Projects from the command line, for scripts and AI agents:

```
mojipad project list [--all] [--json]   # --all: candidates, with how recently each was used
mojipad project add ~/code/shop --name "go/shop" --tag work
mojipad project remove go/shop
mojipad project add-git-base ~/code     # every repository under it is a project
mojipad project import-vscode
```

Raycast users can search these projects and open files in Mojipad with the
extension in [`integrations/raycast`](integrations/raycast).

The AI chat can manage them too: ask it to "save the projects I've worked on
this month" and it looks at your folders and Git activity, then shows the
change to your project list for you to accept.

**Replace in folder**: Find in Folder (⇧⌘F) → Replace All; files keep their
encoding (GBK stays GBK) and line endings, open files change in their
editor (undoable). A path bar above the editor shows folders › file › the
function you're in.

**Language servers, fully**: completion as you type (words of the file when
there's no server), errors and warnings underlined and listed (Problems,
⇧⌘M, or click the counts in the status bar), quick fixes (⌘.), rename
(F2), Format Document through the server, inlay hints.

**Everyday editing**: command palette (⇧⌘P, or `>` in Go to File) with every
command and its shortcut; two editors side by side (⌘\\); right-click a tab
for Close Others / to the Right / Saved / All, Copy Path, Reveal, Split,
Move to New Window (unsaved tabs are never closed in bulk); middle-click
closes a tab; right-click the file tree for New File / Folder, Rename, Move
to Trash, Copy Path, Open in Terminal.

**Claude Code connects to Mojipad** (`/ide`): run `claude` in Mojipad's
terminal and it connects by itself — it sees the file and selection you're
on, opens files, and its proposed edits open side by side with Accept /
Reject.

**Timeline** (sidebar → Timeline, Git folders): every change agents (or any
program) make to the project, step by step — each file's diff one click
away, any file or step revertible. Snapshots use a private Git index, so
your staging area and history are untouched.

**Previews and formats**:
- *Markdown* and *HTML*: Edit / Split / Preview above the text (⇧⌘V);
  tables, task lists (click to check them), code blocks, images next to the
  file. Enter continues a list; Format Document aligns tables.
- *JSON*: Format Document (⇧⌥F) keeps key order, numbers and comments
  (JSONC), and points at the line of an error; Edit → Minify JSON.
- *HTML/XML*: the tag at the caret and its partner are highlighted; Open in
  Browser.
- *Excalidraw* (`.excalidraw`) drawings and *XMind* (`.xmind`) mind maps
  open as pictures you can pan and zoom; XMind also as an outline, copyable
  as Markdown.
- *Archify* diagrams (`name.workflow.json`, `.architecture.json` …): Render
  and Open in Browser, with the Archify you installed.

**Open a folder** (File → Open Folder, drag a folder onto the window,
`mojipad .`, or "Open With" on a folder): a file tree in a resizable sidebar,
`.gitignore`d files dimmed, ⌘P to jump to any file by a few letters of its
name. The folder comes back after a restart.

**Read code** (Go menu), built in for Rust, Python, JavaScript, TypeScript, Go,
C, C++, Java, C#, Ruby and PHP, nothing to install:
- *Go to definition*: F12 or ⌘-click; a short list when a name is defined in
  several places. *Back / forward*: ⌃- / ⌃⇧- (Alt+←/→).
- *Find references* (⇧F12), grouped by file, each with the function it's in;
  *Show callers* (⌥⇧H): the functions that call the current one.
- *Symbols*: ⌘R in the current file, ⌘T across the folder.
- *Hover* a name to see its definition line and doc comment.

It indexes the open folder in the background with tree-sitter (about 0.2 s
for 200 files) and matches by name, like GitHub's code navigation. When a
**language server** is installed (rust-analyzer, gopls, clangd, pyright,
typescript-language-server, intelephense, ruby-lsp …), Mojipad starts it and
uses its exact answers (types, real call hierarchy) instead, falling back to
the index otherwise.

- It finds servers wherever your shell would: your login shell's `PATH`
  (nvm, fnm, asdf, mise, gvm, rbenv …) plus the usual tool folders, and checks
  each one runs.
- Missing one? Mojipad offers to **install it with one click**: npm servers
  (intelephense, pyright, typescript-language-server) and gopls go into
  Mojipad's own folder, rust-analyzer via rustup, clangd via Apple's command
  line tools or the official release.
- The server's name and version sit in the status bar; click it to **switch
  between installed copies**, pick another path, or turn servers off for that
  language. Choices are saved in `settings.json`
  (`"language_server_paths": {"php": "…"}`, `"language_servers_off": ["php"]`;
  `"language_servers": false` turns them all off).
- **Follows the project's versions.** If a project pins a version, Mojipad
  uses the matching installed copy; if none is installed, it offers to
  install exactly that one:
  - `rust-toolchain.toml` → that toolchain's rust-analyzer (installed with
    rustup).
  - `.nvmrc`, `.node-version`, `.python-version`, `.ruby-version`,
    `.tool-versions`, `mise.toml` → servers run on that Node/Python/Ruby/Go
    (from nvm, fnm, volta, pyenv, rbenv, asdf, mise …).
  - `.mojipad/settings.json` pins a server version:
    `{"language_servers": {"intelephense": "1.10"}}`.

  Project files can only name *versions*. Mojipad never runs a program
  that comes inside the project, so opening a file from an untrusted
  repository can't run its code.
- **Versions of Go, Node, Python, PHP and Rust.** The status bar shows the
  version the project uses for the file you are editing (`Go 1.25.0`, `Node.js
  18.20.7` …); click it to choose another, or *Automatic* (what the project's
  files ask for: `go.mod`'s `go` / `toolchain` line, `.go-version`, `.nvmrc`,
  `.python-version`, `.php-version`, `rust-toolchain.toml`, `.tool-versions`,
  `mise.toml`) or *System* (change nothing). *Project Preferences* in the Studio
  panel has all five. The choice is kept in Mojipad's own data for the project,
  not in your repository, and it is used everywhere a program starts: **new
  terminals** (the shell is typed one line after it has run your own start-up
  files, so gvm or nvm setting another default does not win; for Go that also sets
  `GOPATH`, using gvm's package set for that release), **run, test and debug
  tasks**, and the **language servers**. Versions are found in gvm, goenv, asdf,
  mise, `~/sdk` and Go's own downloaded toolchains for Go; nvm, fnm, volta, asdf,
  mise and Homebrew for Node; pyenv, uv, asdf, mise, Homebrew and python.org for
  Python (and a `.venv` in the project, when you choose it); phpenv, phpbrew,
  asdf, mise and Homebrew's `php@8.x` for PHP; rustup toolchains for Rust. A terminal that is already
  open keeps what it had.

**Folder tools** (File menu):
- *Find in Folder* (⇧⌘F) searches every text file in a folder **whatever its
  encoding**: a GBK or Shift_JIS file is found just like a UTF-8 one. Plain
  text or regex, `.gitignore` honoured, click a result to open it there.
- *Convert Folder to UTF-8* lists the files that aren't UTF-8 yet with their
  detected encoding and a preview; unsure guesses start unticked. Converting
  keeps line endings and content, and backs up every original first.

**Vim mode** (View → Vim Mode, off by default): normal, insert, visual and
visual-line modes; motions (`hjkl w b e 0 ^ $ gg G f t % { }` …) with counts;
operators `d c y > < gu gU` with text objects (`iw a" i( i{ ip` …); `x r J ~ p P
u Ctrl-R .`; `/ ? n N * #`; `:w :q :wq :42 :%s/\(a\)/\1/g`. Yanks go to the
system clipboard. Switch the input method to English in normal mode.

**Appearance** (Settings, ⌘,): themes are generated with Google's
**Material 3** dynamic color: pick one of 14 Material colors (or any color)
and get a full light and dark theme, window and syntax highlighting, with
readable contrast checked for every combination. Choose the scheme style
(tonal, vibrant, expressive, neutral, monochrome …), contrast (standard,
medium, high), follow the system's light/dark or fix one, and a background:
soft green or parchment for long reading, pure black, or any color. Editor
font (monospace fonts listed), size, line height, current-line highlight,
indent guides, whitespace, and the interface text size are there too.
*Save Current Theme as File* writes a JSON theme to the themes folder: edit
it and it reloads on save; any theme in the gpui-component format works.

The encoding and line-ending indicators at the bottom right are menus:
reopen with another encoding, change the encoding used for saving, toggle
the BOM, convert line endings.

## Status

Version 0.16. Planned next:
- **Large files, edited in place:** today the large-file view changes
  selected lines and replaces all; typing straight into a gigabyte file is
  next.
- **Notebooks that run:** today notebooks are shown, not run.


Not planned: plugins, debugging/building/running code.

## How it works

- **Editor:** built on [gpui-kit](https://github.com/longbridge/gpui-component)
  (GPUI, the UI framework behind the Zed editor).
- **Encoding detection** ([`crates/mojipad-core`](crates/mojipad-core)):
  1. BOM, UTF-16 patterns, UTF-8 validity.
  2. The encoding declared in the file.
  3. Firefox's [chardetng](https://github.com/hsivonen/chardetng).
  4. Mojipad's own re-ranking of overlapping CJK encodings by character
     frequency, plus a guard against locale bias.
- **Decoding and encoding:** [encoding_rs](https://github.com/hsivonen/encoding_rs).

Frequency tables and benchmark tooling are in [`tools/`](tools).

## Credits

- [gpui-kit / gpui-component](https://github.com/longbridge/gpui-component)
  (Apache-2.0).
- [material-colors](https://github.com/Aiving/material-colors), a port of
  Google's [material-color-utilities](https://github.com/material-foundation/material-color-utilities)
  (Apache-2.0).
- [encoding_rs](https://github.com/hsivonen/encoding_rs) and
  [chardetng](https://github.com/hsivonen/chardetng) by Henri Sivonen.
- **Character frequency tables:** derived from Wikipedia text (CC BY-SA).
- **Icon:** the 字 glyph is from Noto Sans SC (SIL Open Font License).

## License

[MIT](LICENSE)
