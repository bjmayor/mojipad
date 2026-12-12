# 写作模式

文件夹根目录放一个 `novel.toml`，Mojipad 就把它当成一本书：侧栏多一个「章节」标签，状态栏的字数按书的口径算，可以一键导出到连载平台。没有 `novel.toml` 的文件夹什么都不多。

全部是普通文件：正文是 Markdown，设置是 `novel.toml`，每日记录是 `.mojipad/novel-stats.json`。不用数据库，不联网，git 和 Claude Code 都能直接读写。

![章节侧栏](images/novel.png)

## novel.toml

```toml
title = "九灯录"
lang = "zh-CN"             # 决定默认的计数口径
count = "zh-chars+punct"   # zh-chars | zh-chars+punct | words，见下
chapters = "zh-CN/**/*.md" # 哪些文件是章节；可以写成数组。默认是所有 .md
# order = ["序章.md", "zh-CN/01.md"]   # 显式排序；不写就按文件名自然排序（2 在 10 前面）
notes = ["设定/**", "大纲/**"]         # 设定、大纲：不算章节，不计字数

[goal]
daily = 2000               # 每天目标
chapter = [3000, 5000]     # 每章字数区间，超出或不足时字数标黄
total = 300000             # 全书目标
deadline = "2027-03-01"    # 和 total 一起：按剩余天数算出每天要写多少

[[export]]                 # 每个连载平台一项
name = "巴哈姆特"
source = "zh-TW/**/*.md"   # 这个平台用哪些文件（比如繁体版）
format = "bbcode"          # bbcode | rr-html | txt | md

[[export]]
name = "Royal Road"
source = "en/**/*.md"
format = "rr-html"
```

除了 `title` 都可以不写。默认的 `chapters`（所有 .md）会跳过 `dist/`、隐藏文件夹、`.gitignore` 里的文件、根目录的 README 一类文件，以及被某个 `[[export]]` 的 `source` 认领的译本。

改了 `novel.toml` 并保存，侧栏马上按新设置刷新；写错了，侧栏会显示错在哪里。

## 章节

每章是一个 Markdown 文件。开头可以有 front matter：

```markdown
---
title: 第一章 山门有灯
status: 草稿          # 草稿 / 修改 / 定稿（也认 draft / revising / final）
pov: 沈青灯
synopsis: 沈青灯回到青冥山，发现守山的灯灭了。
note_before: 本章有回忆段落。      # Royal Road 的章前作者注
note_after: 下周三更新。           # 章后作者注
---
# 第一章 山门有灯

青冥山的雪，一下就是三个月。
```

- 标题按 front matter 的 `title`、第一个 `#` 标题、文件名的顺序取。
- 状态显示成侧栏的色点：草稿灰蓝、修改黄、定稿绿。悬停一行能看到 `pov` 和 `synopsis`。
- 章节在不同文件夹里时（比如一卷一个文件夹），侧栏按文件夹分组，每组显示合计。
- 右键一章：专注写作、复制为各平台格式、复制作者注、与上次提交比较、历史版本（Git）。

**一行就是一段。** 网文习惯每段一行、段间不空行；导出时每一行都当成一段。段间空一行也可以，结果一样。

## 字数

状态栏显示当前文件的字数（所有 Markdown 和 .txt 都有，不只是书里的）。选中文字时显示「选中 / 全部」。悬停能看到分项：汉字、全角标点、英文词、字符（含 / 不含空格）。

Markdown 按读者看到的算：front matter、HTML 注释、代码块、链接地址、图片和 Markdown 符号都不算。

| 口径 | 算什么 | 适合 |
|---|---|---|
| `zh-chars` | 只算汉字（假名、谚文音节也各算 1） | 只看汉字的场合 |
| `zh-chars+punct` | 汉字 + 全角标点 + 英文词，**和 Word 的「字数」一致** | 中文默认 |
| `words` | 英文词，每个汉字也算 1 | 英文、Royal Road |

一串数字算一个词，`don't`、`well-known`、`3.14` 各算一个。各平台的口径都以作者后台为准（起点、番茄没有公开规则）。

## 今天写了多少

侧栏顶部显示全书字数、今天的净增字数和目标进度条、连续写作天数、今天写了几分钟，设了 `deadline` 时还有「每天要写多少才能按期写完」。

记录在 `.mojipad/novel-stats.json`，一天一行：

```json
{
  "days": {
    "2026-12-13": {"start":12000,"end":13820,"minutes":75}
  }
}
```

`start` 是当天第一次看到的全书字数，`end` 是最后一次，净增就是两者之差。所以在别的编辑器里写的、`git pull` 来的也算在当天。`minutes` 是有打字的分钟数。这个文件可以提交，也可以写进 `.gitignore`。

## 导出

「文件 → 导出」，或侧栏的「导出」按钮：

- **复制为巴哈姆特 BBCode**：粗体 `[b]`、斜体 `[i]`、删除线 `[s]`、链接 `[url=…]`、图片 `[img=…]`，`#` → `[size=5]`，`##` → `[size=4]`，`***` → `◇ ◇ ◇`，段间空一行。在巴哈的编辑器里切到「原始码」模式再粘贴。
- **复制为 Royal Road HTML**：`<p>`、`<em>`、`<strong>`、`<s>`、`<hr>`。在章节编辑器里点 `<>`（源代码）再粘贴。（系统剪贴板目前只能放纯文本，所以复制的是 HTML 源码。）作者注在右键菜单里单独复制。
- **复制为纯文本**：段首两个全角空格，段间空一行。
- **导出全书**：按每个 `[[export]]` 写进 `dist/`：每章一个文件（`dist/巴哈姆特/01-青冥山/01.bbcode.txt`），全书合成一个（`dist/巴哈姆特.bbcode.txt`）。没有 `[[export]]` 时导出 `dist/markdown.md` 和 `dist/txt.txt`。合稿的 Markdown 可以交给 Pandoc 出 EPUB / DOCX。

复制单章时去掉 front matter；BBCode 和 HTML 还会去掉开头的标题，因为平台有单独的标题栏。选中了文字时只复制选中的部分。

## 专注写作

「显示 → 专注写作」（⇧⌘↩，Windows / Linux 上是 Ctrl+Shift+Enter），或者右键一章。

![专注写作](images/novel-focus.png)

- 只留正文：没有侧栏、标签、状态栏。正文居中，一行约 36 个汉字，字号放大，用宋体（macOS 是 Songti SC，Windows 是 SimSun，Linux 是 Noto Serif CJK SC）。
- 打字机滚动：光标所在行一直停在窗口中间。
- 光标所在段落正常显示，其他段落变淡；底部可以关掉。
- 底部显示本章字数和今天的进度。Esc（Vim 模式下用按钮）或再按一次快捷键退出。
- 所有 Markdown 和文本文件都能用，不只是书里的章节。

## 快照

在书的文件夹里（需要是 Git 仓库），Mojipad 打开时、之后每小时、以及 AI 栏每次替换正文之前，各拍一次快照。改动按时间列在侧栏的「时间线」里，可以逐个文件对比和撤回。更早的版本用右键菜单的「历史版本（Git）」查看。

## 不做的事

云同步（用 git）、手机端、打卡排行和社交、EPUB / PDF 排版（交给 Pandoc）、软木板和时间线可视化、一键 AI 生成整章。
