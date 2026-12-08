**Mojipad** — open any text file: instantly, never garbled, never lost.
双击任何文本文件：秒开、不乱码、不丢内容。

### What's new in 0.2 / 新功能

- **Find & replace with regular expressions**: `$1` groups, match case / whole word, every match highlighted (⌘F, ⌥⌘F).
  支持正则的查找替换，可用 `$1` 引用分组，所有结果高亮。
- **Find in Folder** (⇧⌘F): searches files in **any encoding**, so GBK, Big5 and Shift_JIS files are found too.
  在文件夹中查找：不管文件是什么编码都能搜到。
- **Convert a folder to UTF-8**: dry run with previews first, line endings kept, originals backed up.
  把文件夹批量转成 UTF-8：先预览再转换，换行符不变，原文件自动备份。
- **Compare files** side by side: against the version on disk, the last commit, the clipboard, another tab or any file.
  左右并排的文件对比，可以和磁盘上的版本、上次提交、剪贴板、其他标签页或任意文件比较。
- **Git / SVN (read-only)**: change marks next to the line numbers, the branch in the status bar, and who changed a line.
  Git / SVN（只读）：行号旁标出改动的行，状态栏显示分支，还能查某一行是谁改的。
- **Vim mode** (View → Vim Mode): motions, operators, text objects, `.`, `:w`, `:%s`.
  Vim 模式（显示 → Vim 模式）。
- **Open Recent**, plus column selection and multiple cursors.
  最近打开的文件；列选择和多光标。

### Downloads

| | |
|---|---|
| macOS 11+ (Apple silicon & Intel) | `Mojipad-…-macos-universal.dmg` — signed & notarized |
| Windows 10/11 x64 | `…-windows-x64-setup.exe` (adds "Open with") or `…-portable.zip` |
| Linux x64 | `…-linux-x64.tar.gz` — unpack, run `./install.sh` |

Checksums: `SHA256SUMS.txt`. See the [README](https://github.com/bjmayor/mojipad#readme) and the
[encoding benchmark](https://github.com/bjmayor/mojipad/blob/main/docs/benchmark.md).
