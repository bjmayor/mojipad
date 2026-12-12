# Mojipad and VS Code, measured

Same Mac, same files, both apps launched the same way. Medians; every run
listed in the table's last column.

| | Mojipad 0.16 | VS Code 1.149 |
|---|---|---|
| **Empty start:** window shows | 0.41 s | 0.66 s |
| Empty start: busy until | 0.7 s | 9.2 s |
| Empty start: memory | **42 MB** (1 process) | **774 MB** (9 processes) |
| **100 MB log:** window shows | 0.49 s | 0.67 s |
| 100 MB log: busy until | 0.7 s | 13.0 s |
| 100 MB log: memory | **43 MB** | **990 MB** |
| 100 MB log: what you get | the log view: levels colored, filter, find, follow | text, with highlighting, folding and word wrap turned off for the size |
| **1 GB log:** window shows | 0.54 s | 0.72 s |
| 1 GB log: busy until | 1.1 s (all 11 million lines indexed) | 7.8 s |
| 1 GB log: memory | **46 MB** | 874 MB |
| 1 GB log: what you get | the log view, scroll anywhere, find, edit selected lines | "The file is not displayed in the text editor because it is very large" — Open Anyway |
| **GBK file** (Chinese, from Windows) | reads right, status bar says GBK | garbled, read as UTF-8 |

![A GBK file: Mojipad reads it, VS Code shows garbage](images/vs-vscode-gbk.png)

![A 1 GB log: Mojipad shows it, VS Code asks first](images/vs-vscode-1g.png)

## How it was measured

- Apple M3 Max, 36 GB, macOS 26.7. Mojipad 0.16.1 as installed from
  Homebrew; VS Code 1.149 with a fresh profile (no extensions, no welcome
  page, telemetry and updates off).
- Both launched with `open -g -j -n -a <app>`: hidden, in the background,
  each with a throwaway settings folder.
- **Window shows:** from `open` until the app has a window
  ([`winwait.swift`](vs-vscode/winwait.swift) polls the window list).
- **Busy until:** until the app and all its helper processes together use
  less than 20 ms of CPU per 250 ms, four times in a row. VS Code is usable
  before that; this is how long it keeps working in the background.
- **Memory:** `phys_footprint` (what Activity Monitor shows as Memory) of
  the app and all its helper processes, once it has gone quiet.
- Runs: empty start 3 (after one warm-up run each), 100 MB 3, 1 GB 2,
  GBK 2. Files: a log line repeated to 100 MB and 1 GB; a three-line GBK
  text file.
- Script: [`bench.py`](vs-vscode/bench.py). Screenshots of Mojipad come
  from its screenshot build (a hidden window isn't redrawn), of VS Code
  from its hidden window.

VS Code does far more than Mojipad out of the box — extensions, a
debugger, remote development — and much of its memory goes to that. The
point here is narrower: for opening files, big ones and ones in older
encodings, Mojipad is the faster and lighter tool.
