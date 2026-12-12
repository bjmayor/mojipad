# 小说模式调研 — 2026-12-13

问题：Mojipad 要不要支持「小说模式」？写小说有哪些专门的编辑器，作者真正在用哪些功能？
背景：用户要给《青冥》写配套小说《九灯录》。先写简体中文，再出繁体和英文，分别发在巴哈姆特和 Royal Road。用户亲自执笔，AI 负责准备大纲和设定卡，文件是 `qingming/docs/novel/` 下的 Markdown，放在 git 里。

引用写成 [数字]，来源列在文末。导航站和软文给出的数字只能看大概；没有核实过的地方会注明。

---

## 0. 结论

**建议选 (a) 的轻量版：做一个内置的「写作模式」。它是一层薄壳，只在文件夹里有 `novel.toml` 时才出现，先拿《九灯录》来试用。现在不做插件，不做独立 App；如果试用一两个月觉得好用，再考虑拆成 (c) 独立 App 去争取 star。**

理由：

1. **Mojipad 早就不是「只开单个文件」的记事本了。** `plan.md` 最初写的「不做」清单里有 AI、Markdown 预览、Vim 和插件，现在除了插件都已经做了。它已经有文件树、分屏、Markdown 预览、AI 栏、AI 对话、终端、Git，还有基于 Git 的「时间线快照」。小说模式要用的零件，大部分都现成，新增代码量估计不到 3000 行，相对现在约 4.6 万行的代码不算多。真正的代价是**宣传上**：README 的主打卖点是「不乱码」，不能被冲淡。
2. **市场上确实有空白，但不大。** 西方有 novelWriter（开源、纯文本，但不是标准 Markdown，界面旧）、Obsidian + Longform（Markdown，但没有导出、要折腾）和 Scrivener / Ulysses（收费，前者存 RTF，后者只在苹果平台、要订阅）。中文有橙瓜、墨者（功能堆、社交化、走云端）、作家助手（绑平台），以及一大批 AI 写作工具。「**快、本地、标准 Markdown 加 git、中文字数算对、能一键导出到连载平台**」这个组合，目前没有成熟产品占着。
3. **但「小说模式」不会是 Mojipad 的 star 发动机。** 2026 年 GitHub 上涨 star 快的小说项目几乎都是专门的 AI 写作工具（§3.4）。藏在记事本里的一个模式，不会出现在「novel writing」的搜索结果里。而且 r/writing 这类西方写作社区对 AI 普遍反感（NaNoWriMo 就是在 AI 争议中倒掉的 [21]）。所以它能带来的 star 是小幅加成，不是主力。如果真要靠它拿 star，就得改名、单独开仓库、单独写 README，也就是 (c)。
4. **对《九灯录》本身来说，不做也行。** 只是为了把一本书发出去，Mojipad 现有的功能加一个大约 100 行的导出脚本就够了（§6.4）。所以做不做小说模式，是**产品决定**，不是书能不能写成的前提。

---

## 1. Mojipad 现状（2026-12-13，0.16.1）

- **定位**（README）：「双击任何文本文件：秒开、不乱码、不丢内容」。主卖点是编码检测（真实短文本上约 96% 准确）、乱码修复、原样保存、hot exit 和大文件。
- **实际范围**：已经扩成了能替代 VS Code 的「轻 IDE」，包括 LSP、Git/SVN、AI 栏、AI 对话（能改多个文件、自己跑测试）、FIM 补全、终端（可以直接跑 Claude Code）、多窗口、项目管理、CSV / SQLite / Parquet / .http / Jupyter 视图、Excalidraw / XMind 查看、远程 SSH 文件夹。
- **技术栈**：Rust 2024，界面用 gpui-kit 0.13（gpui + gpui-component），核心逻辑在 `crates/mojipad-core`，和界面无关。全部 Rust 代码约 4.6 万行，45 个提交，从 2026-12-08 开始。
- **成熟度**：发布了三个平台的签名包，有 Homebrew tap，UI 测试由真实按键驱动。GitHub 目前 **1 个 star**。
- **小说模式能直接用的现成零件**：
  - 文件树、⌘P、在文件夹中查找、分屏，可以拿来做章节导航和中英对照。
  - Markdown 编辑：回车续写列表、表格对齐、截图粘贴，还有用 gpui-component `TextView` 做的并排预览。依赖树里已经有 `markdown` crate，可以拿来解析导出。
  - `Repo::snapshot` / `snapshot_diff`：Git 私有 index 快照，加上时间线的逐文件对比和撤回。这几乎就是 Scrivener Snapshots 的现成实现。
  - 文件对比（和磁盘版本、上次提交、剪贴板比较），可以用来比较两稿。
  - AI 栏（润色、改错、精简、翻译、自定义指令；中文按字给出 diff）、AI 对话、终端里的 Claude Code。
  - 状态栏，可以加字数。`.mojipad/settings.json` 已经有「项目级设置」的先例。
  - 编码检测：中文网文圈的 TXT 很多是 GBK，导入旧稿用得上。
- **现在缺的**：字数统计（中英文都没有）、专注或打字机模式、章节顺序和合稿、写作目标、导出。代码里搜不到 word count、zen、typewriter 之类的实现。

---

## 2. 西方小说编辑器

### 2.1 产品一览

| 工具 | 形态 / 价格 | 存储 | 作者实际在用的功能 | 口碑 / 痛点 |
|---|---|---|---|---|
| **Scrivener** | Mac/Win/iOS，买断 $59.99 [2] | 自有项目包，正文存 RTF | Binder（章节和场景树）、软木板（移动卡片就移动正文）、大纲视图、**Snapshots**（单个文档的版本，可以对比、回滚）[2][9]、Compile（Word、PDF、ePub、Kindle、MultiMarkdown 等）[2] | 功能最全，「复杂多视角小说」首选；**学习曲线陡，Compile 最难用** [2][10]；RTF 不方便用 Markdown 和 git [3]；iOS 版靠 Dropbox 同步 [3]；Snapshots 属于文档，文档删了快照也没了 [9] |
| **Ulysses** | 只有 Mac/iOS，订阅 $39.99/年 [2] | 库，自有 Markdown XL；也能接外部 `.md` 文件夹 [3] | 分组和过滤、**写作目标**（按字符、词、页、阅读时长；至少 / 至多 / 约等于；截止日期会倒推每天要写多少；按天统计）[11]、**打字机模式**（当前行固定在中间、高亮当前句或段）[11]、导出 DOCX/PDF/EPUB/WordPress [2] | 「写起来手感最好」[2]；没有软木板、人物卡和时间线 [3]；要订阅 |
| **novelWriter** | 开源 GPLv3，Python + Qt6，三个平台 [1] | 纯文本文件，能放进 git [1] | 项目树、`#` 到 `####` 分别对应卷、章、场景、小节、`@tag` 人物和地点交叉引用、注释和梗概、对白高亮、Vim 模式、导出 ODT/DOCX/PDF/HTML/MD（据说 2026-09 加了 EPUB，未核实）[1] | 3.3k star（仓库已转到 saga-soft）；**语法不是标准 Markdown**，界面旧，链接语法一直显示在正文里 [3]；**中文字数**：#1657 提出按汉字计数，#2913 要在 26.2 版加「目标按字符计」的开关 [12] |
| **Manuskript** | 开源 GPLv3，Qt [4] | 项目文件夹 | 雪花写作法向导、人物 / 情节 / 世界设定、索引卡和大纲、词频分析（找重复用词）、专注模式里的字数或时间目标，通过 Pandoc 导出 [4] | 2.5k star；**很久没发版**（0.17.0），有 bug、不够精致 [4] |
| **yWriter** | 免费，以 Windows 为主 [13] | 本地 | 场景式组织：人物、地点、物品、每日进度、顺序快照备份 [13] | 界面过时，只能导出 RTF/HTML [13] |
| **bibisco** | 开源社区版加付费支持者版 [13] | 本地 | 人物访谈式塑造、叙事线、地点；付费版有时间线、思维导图、写作目标，以及「每章出现了哪些人物和地点」的分析 [13] | 781 star，2024 年后没再更新；没有 AI [13] |
| **Plottr** | 付费，约 $25/月或 $199 [13] | — | **只做规划**：可视化时间线、情节线、人物弧、系列管理，导出到 Word 或 Scrivener [13] | 不能写正文，需要另配编辑器 [13] |
| **Obsidian + Longform** | 免费插件（969 star）[5] | 一个场景一篇 Markdown 笔记 | 把文件夹排成有序稿件、拖动排序、多稿、字数和单次目标、**Compile**（去掉注释、front matter、删除线，自动加场景标题）[5] | 写了 70 多本书的 P.D. Workman 最看重的是「合稿时去掉 front matter」[5]；**只合成一篇 Markdown，没有导出**，要自己接 Pandoc [5]；结构是平的，于是又出了 Novelr、Quire 等插件 [5] |

Brett Terpstra 2026-12-08 横评了十几款写作 App [3]。他的结论是：**用 Markdown 存储的工具，普遍没有「研究资料区 + 软木板」**，novelWriter 的语法不标准；他最后选了 Finis（用 Markdown 存章节），原因是「编辑器手感」[3]。

### 2.2 西方作者的共同诉求

- **不被锁定**：存纯文本，能用 git 做 diff（Goodreads 讨论 [14]），也是 Terpstra 选 Finis 的原因之一 [3]。
- **版本敢改**：Snapshots 被反复称赞。改大稿前给所有场景一起拍快照，交给编辑前后对比 [9]。2026 年还冒出新需求：**导出修改记录，用来证明是自己改的**，因为大家开始怀疑 AI 代写 [9]。
- **合稿和导出**：几乎每款工具的核心卖点，也是最常被抱怨的地方（Scrivener Compile 难学，Longform 没导出）。
- **AI 态度**：西方写作社区对 AI 普遍反感。NaNoWriMo 2024 年替生成式 AI 辩护，引发风波，2025-03 停止运营 [21]。不过 r/NaNoWriMo 和 r/writing（300 万以上成员）还很活跃 [21]。

---

## 3. 中文小说编辑器

### 3.1 产品一览

| 工具 | 形态 | 核心功能 | 口碑 / 痛点 |
|---|---|---|---|
| **橙瓜码字** | Win/Mac/iOS/Android/Web，云同步，会员制 [15][16] | 大纲、灵感随笔、**多端云同步**、**时光机**（每章 10 个云端备份）、强制锁定（写够才能退出）、**拼字**（在线房间比码字速度，加战队、排行榜）、随机取名、敏感词检测、稿费预测，对接 30 多家小说站 [15][16] | 功能最多；**臃肿、社交化**（知乎作者：「把一个工具软件做成社交软件……臃肿、无用，橙瓜如此，墨者如此」）[15]；很多推荐文像推广稿 [15]；没找到明确的生成式 AI 功能 [16] |
| **墨者写作** | Web/App/桌面 [15] | 创作、拼字、发现三栏；有创作模式 | 简洁，但同样社交化，早期付费会员流失 [15] |
| **大作家** | 桌面 | 设定数据库加**自动生成文章** | 测评认为「单纯原创码字……不好用」[15] |
| **彩云小梦** | Web/iOS/Android，免费加订阅 [17] | **续写**：一次给 3 个走向，可选可改；风格模型（言情、玄幻等）；「后悔药」故事线分支；世界设定（背景 3000 字加角色词条）[17] | 偏娱乐和陪写，不是码字工具 |
| **笔灵 AI 小说** | 网页为主，月付 / 年付 / 终身 [18] | 无限续写、润色（5 种语气）、**去 AI 味**（检测「人物同声、情绪直白、模板句式」）、投稿前预审（敏感词、标点、语病）、拆书、黄金开头评分 [18] | 宣传多于验证；长篇约 50 章后连贯性下降，要人工介入 [18] |
| **番茄作家助手** | Win/Android/iOS，抖音旗下 [19] | 定时发布、多端同步、离线码字、**码字日历打卡**、AI 错别字检测（敏感词检测只有部分来源提到）、作品数据、收益、回复章评和段评 [19] | 和番茄后台打通，平台作者基本都会装 |
| **作家助手（阅文 / 起点）** | Web/App [19] | 存稿同步、大纲、灵感、一键发布到阅文各站、订阅数据 [19] | 阅文作者发书方便 [15] |
| **WPS** | 通用文字处理 | 状态栏实时字数、选区字数、导航窗格、大纲视图 [20] | **不能按章统计字数**，要手动选中 [20]；知乎作者说「要云服务的话 WPS 是首选」[15] |

### 3.2 中文作者的共同诉求

- **字数就是 KPI**：要求日更字数、每章 2000 到 5000 字、打卡日历、拼字。番茄、橙瓜、墨者都把「每天写了多少」放在显眼位置 [15][19]。
- **不丢稿**：时光机、云备份、离线码字 [16][19]。
- **发布前自查**：错别字、敏感词、标点 [18][19]。大陆平台需要敏感词检查，巴哈和 Royal Road 用不着。
- **反感**：工具社交化、臃肿、强制登录和云存储（不少作者更愿意存本地）[15]。
- **字数规则很乱**：Word 的规则是一个汉字算 1，全角标点算 1，半角标点不算，一个英文单词算 1 [22]。起点后台显示的字数据说包含标点，VIP 计费字数据说只算汉字，**都没有官方来源** [22]。不同工具结果不同是常态 [22]。

### 3.3 中文 AI 写作工具在 GitHub 上很火

2026 年冒出一大批 AI 写小说的开源项目，star 涨得很快（`gh search repos`，2026-12-13）：

| 仓库 | star | 说明 |
|---|---|---|
| PenglongHuang/chinese-novelist-skill | 6277 | AI 写中文小说的 agent skill |
| ExplosiveCoderflome/AI-Novel-Writing-Assistant | 3684 | AI Native 长篇系统 |
| EthanYoQ/Pagekin（书童） | 3265 | **2026-06 才创建**；章节蓝图、人物时间线、伏笔追踪、自带模型 |
| saga-soft/novelWriter | 3279 | 传统开源，做了很多年 |
| olivierkes/manuskript | 2505 | 传统开源 |
| hughhowey/neo | 1749 | 2026-08 创建，作者是小说家 Hugh Howey |
| syrizelink/OpenFic | 1330 | AI Native 的「Vibe Writing」工具 |
| kevboh/longform | 969 | Obsidian 插件 |
| heider-x/vela | 592 | 「小说 IDE」，本地 LLM 加 RAG |
| xiaoshengxianjun/51mazi | 520 | 桌面码字软件：取名、地图、关系图、时间线 |
| AndreaFrederica/andrea-novel-helper | 133 | **把 VS Code 改造成小说 IDE**：角色和敏感词库、字数和时间统计 |
| chihumyum/Drifting | 88 | **Rust**，AI 原生，「Markdown 编辑器的轻快加写作工坊」 |

能看出几点：

- 拿 star 的是**专门的、名字直白的**写作工具，而且大多主打 AI 工作流。
- 「把代码编辑器改造成写作工具」这条路确实有人走（andrea-novel-helper 是 VS Code 扩展），但 star 不多。
- 和 Mojipad 最像的 Drifting（Rust、Markdown、AI）只有 88 star。说明光有「Rust + Markdown 写小说」不够，要靠宣传和突出的特色。
- 西方开源工具（novelWriter、Manuskript）的 star 是多年慢慢积累的。

### 3.4 功能矩阵：作者真正用到哪些

| 功能 | 西方代表 | 中文代表 | 使用频率 | Mojipad 现在 |
|---|---|---|---|---|
| 章节 / 场景树 | Scrivener、novelWriter、Longform | 橙瓜、作家助手 | **必需** | 有文件树，但没有顺序 |
| 大纲 / 软木板 | Scrivener、Plottr | 橙瓜大纲 | 规划型作者常用 | 没有（XMind 只能看） |
| 人物和世界卡（设定集） | novelWriter `@tag`、bibisco | 51mazi、彩云小梦世界设定 | 长篇常用 | 只是普通 Markdown 文件 |
| 字数、目标、打卡 | Ulysses、Longform | 番茄日历、橙瓜 | **必需**（网文尤其） | 没有 |
| 专注 / 打字机模式 | Ulysses、Manuskript | 橙瓜强制锁定 | 常用 | 没有 |
| 版本快照 | Scrivener Snapshots | 橙瓜时光机 | **必需** | 有（Git 快照和时间线） |
| 导出到出版格式 | Scrivener Compile | 作家助手一键发布 | **必需** | 没有 |
| 云同步 | Ulysses iCloud、Scrivener Dropbox | 橙瓜、番茄 | 多设备作者必需 | 不做，用 git 代替 |
| AI 续写、润色、去 AI 味 | 西方社区反感 | 彩云、笔灵、番茄错字检测 | 中文圈很热 | 有 AI 栏和对话 |
| 取名器 | — | 橙瓜、51mazi | 低频 | 让 AI 起就行 |
| 敏感词 | — | 橙瓜、笔灵、番茄（部分来源） | 只在大陆平台需要 | 没有 |
| 拼字、社交 | — | 橙瓜、墨者 | 争议大 | 不做 |

---

## 4. 市场空白

现在没有一个产品同时做到：

1. **标准 Markdown 纯文本加 git**：novelWriter 语法不标准，Scrivener 存 RTF，Ulysses 和橙瓜都用自己的库或云端；
2. **原生、快、跨平台、开源**：Scrivener 和 Ulysses 闭源，Ulysses 只在苹果平台；novelWriter 是 Python/Qt，界面旧；中文工具多半是 Electron 或闭源；
3. **中文字数算对**：novelWriter 到 2026 年才补 [12]，Scrivener 论坛还有人在要 [12]，WPS 不能按章统计 [20]；
4. **一键导出到连载平台**：巴哈姆特和 Royal Road 的作者现在都靠第三方网页转换器 [6][7][8]；
5. **AI 可选、自带 Key、记录 AI 写了多少**：平台开始强制标注 AI（Royal Road 2026-12 已上线 AI 检测器 [23]，巴哈要求勾选「AI 創作」[24]），可是没有一个编辑器能告诉作者「这一章 AI 写了百分之几」。

第 1 到 4 点是 Mojipad 几乎白捡的，第 5 点是它独有的切入点（它自己的 AI 栏和终端里的 agent 改了什么，它都知道）。
空白的边界也要说清楚：这类用户（会用 git 和 Markdown 的写作者）**人数不多**。大众网文作者要的是云同步、手机码字和平台数据，这些 Mojipad 不该做。

---

## 5. 四个选项

| | 做法 | 优点 | 缺点 | 判断 |
|---|---|---|---|---|
| **(a) 内置写作模式** | 文件夹里有 `novel.toml` 时出现「章节」侧栏、字数、目标、专注模式和导出；字数统计和专注模式对所有 Markdown 都能用 | 复用最多（树、快照、diff、AI、分屏），2 到 3 周能做完；自己马上能用在《九灯录》上 | README 要多讲一个故事；作者搜「小说软件」找不到 Mojipad | **推荐（先做轻量版）** |
| (b) 插件 / 扩展 | 先做插件系统，小说模式作为插件 | 核心保持干净 | **Mojipad 没有插件系统**，`plan.md` 也明确说不做；为一个功能做插件 API（gpui 界面扩展点、稳定 ABI 或脚本运行时），工作量是小说模式本身的好几倍 | 不推荐 |
| (c) 独立 App 共享内核 | 比如单独一个仓库、单独起名的写作 App，复用 `mojipad-core` 和界面组件 | 名字和 README 直接面向写作者，能进「novel writing」搜索和 awesome 列表，**是争取 star 的正路** | 多一份发布、签名、官网和 issue；需求还没验证就分家，很可能做成空壳 | **以后再说**：(a) 用一两个月、确认好用之后再拆 |
| (d) 不做 | 《九灯录》用现有功能加一个导出脚本 | 零成本，核心定位不受影响 | 浪费了「本来就在写书」这个最好的试用机会 | 只是为了写书的话，这个选项也成立 |

**关于臃肿**：Mojipad 已经包含终端、LSP 和 SQLite 查看器，多一个「写作模式」不会改变它的性质。要守住的是两条：
(1) 只在有 `novel.toml` 时才显示写作相关的界面，平时打开 Mojipad 什么都不多；
(2) README 首屏仍然只讲编码，写作模式放进「其他功能」，配一张截图。

**关于 star**：
- 小说模式**放在 Mojipad 里**，带来的 star 增量有限。可以多发一次 V2EX、少数派、r/writing 的帖子，但西方写作社区对「带 AI 的编辑器」本能地警惕，宣传时要强调「默认不联网、没有 AI，除非你自己填 Key」。
- 中文 GitHub 上真正涨得快的，是「AI 写长篇」这类专门工具（§3.3）。如果以后要走这条路，就选 (c)，并且主打「本地 Markdown 加 git 加自带模型，还能告诉你 AI 写了多少」，而不是再做一个 AI 一键成书。

---

## 6. MVP（建议 0.17 前后，约 2 到 3 周）

原则：全部是普通文件；不引入数据库；不碰网络；所有写作数据都能被 git 和 Claude Code 直接读写。

### 6.1 项目文件

文件夹根目录放 `novel.toml`。有它就进入写作模式，没有就什么都不显示。

```toml
title = "九灯录"
lang = "zh-CN"            # 决定字数规则的默认值
count = "zh-chars"         # zh-chars | zh-chars+punct | words（见 6.2）
chapters = "zh-CN/**/*.md" # 按文件名自然排序（01-、02-…）；也可以用 order = [...] 显式列出
notes = ["设定/**", "大纲/**"]  # 设定和大纲：参与搜索、跳转，不进合稿、不计正文字数

[goal]
daily = 2000               # 每天目标（按 count 规则）
chapter = [3000, 5000]     # 每章字数区间，超出或不足时标黄
deadline = "2027-03-01"    # 可选，按剩余天数倒推每天要写多少（学 Ulysses [11]）

[[export]]                 # 每个连载平台一项
name = "巴哈姆特"
source = "zh-TW/**/*.md"
format = "bbcode"
[[export]]
name = "Royal Road"
source = "en/**/*.md"
format = "rr-html"
```

每章开头可以有 front matter，例如 `title`、`status`（草稿 / 修改 / 定稿）、`pov`、`synopsis`。这些字段只在侧栏显示，合稿时去掉（学 Longform [5]）。

### 6.2 中文字数（P0，所有 Markdown 都能用）

放进 `mojipad-core`，纯函数，带测试。

- **先去掉不算正文的部分**：front matter、HTML 注释 `<!-- -->`、标题和强调用的 Markdown 符号、代码块、链接地址。
- **分类计数**，一次扫描：
  - **汉字**：CJK 统一汉字，包括扩展区和兼容区。假名和谚文音节也各算 1，日韩文同样适用（参考 novelWriter #1657 的讨论 [12]）。
  - **全角标点**：`，。！？「」『』——……` 等。
  - **英文单词**：按空白和标点切分；一串连续数字算 1 个（和常见统计工具一致 [22]）。
  - **字符数**：分含空格和不含空格两种。
- **显示**：状态栏显示「字数 3,214」，悬停后展开「汉字 2,980 · 标点 234 · 英文 12 词 · 字符 3,301」，选中文字时只统计选中部分（WPS 用户最需要这个 [20]）。
- **三种规则**：
  - `zh-chars`：只算汉字，相当于传说中的 VIP 计费口径；
  - `zh-chars+punct`：汉字加全角标点，**接近 Word 和多数后台**；
  - `words`：按英文单词，Royal Road 和英文作者用这个。
  - 文档里写明「各平台口径以作者后台为准」，因为起点和番茄都没有公开规则 [22]。
- **性能**：整章（几千到几万字）每次停止编辑后在后台重新统计，耗时远小于 1 毫秒；大文件视图里不统计。

### 6.3 写作侧栏和统计（P0，只在写作模式里）

- 侧栏多一个「章节」标签：按顺序列出章节，每行显示「标题 · 字数 · 状态色点」，点击打开。**排序先不做拖动**，改文件名前缀或者 `order` 就行，P1 再做拖动。
- 顶部显示「全书 / 本卷字数」「今天 +1,820 / 2,000」，以及连续写作天数。
- **每日记录**：存在 `.mojipad/novel-stats.json`，每天一行：净增字数和写作时长。可以提交进 git，也可以不提交。**不做打卡排行、拼字和社交。**

### 6.4 导出（P0）

用 `markdown` crate（已经在依赖树里）解析成语法树，再按平台输出，结果复制到剪贴板，也可以存到 `dist/`。

| 平台 | 输出 | 规则（依据） |
|---|---|---|
| **巴哈姆特小屋 / 创作** | BBCode 文本，粘进编辑器的「原始码」模式 | 粗体 `[b]`、斜体 `[i]`、删除线 `[s]`、链接 `[url=…]`、图片 `[img=…]`；正文字号是 size=3，标题 `#` → `[size=5]`，`##` → `[size=4]`（社区转换器的做法 [7]）；段落之间空一行；场景分隔 `***` → 一行居中的「◇ ◇ ◇」（**巴哈是否支持 `[hr]` 没有核实**）。可视化模式每按一次回车就多一个 div，所以作者普遍用原始码模式 [7]。小屋规定小说至少 500 字 [24] |
| **Royal Road** | 精简 HTML（`<p>`、`<em>`、`<strong>`、`<hr>`），粘进编辑器的 `<>` 源码模式 | RR 会自己去掉首行缩进、加段间距，读者在自己的设置里选缩进方式 [6]；从 Word 或 Google Docs 粘贴会带进字体和颜色，作者要靠「clean paste」或清除格式补救 [6]；章前、章后的作者注写在单独的字段里，所以 front matter 里的 `note_before` / `note_after` 单独复制 [6] |
| **纯文本（起点、番茄、通用）** | 去掉 Markdown 符号，段首加两个全角空格「　　」，段落之间空一行 | 中文网文常见排版（未找到平台官方要求） |
| 合稿 Markdown | 整卷一篇 `.md`，以后可以接 Pandoc 出 EPUB/DOCX | 学 Longform [5]，Mojipad 自己不做 EPUB |

**剪贴板**：如果 gpui 能写 `text/html`，Royal Road 那一项也可以直接复制成富文本，粘贴即可（**要验证**）。做不到的话，就复制源码，让用户粘进 `<>` 源码框。

### 6.5 专注 / 打字机模式（P0 基础版，所有 Markdown 都能用）

- ⇧⌘F11 或「显示 → 专注写作」：隐藏侧栏、标签、状态栏和工具条，正文居中，最大宽度约 36 个汉字，字号可以放大，用衬线中文字体（只在这个模式里生效）。
- **打字机滚动**：当前行固定在窗口中间偏上，学 Ulysses [11]。
- **弱化非当前段落**：要看 gpui-component 编辑器的区间装饰能不能改文字颜色（标签配对已经在用 range decoration）。做不到就只做前两项。
- 不做「写够才能退出」的强制锁定。

### 6.6 快照（P0，几乎是现成的）

- 写作模式下，以下时机自动调用 `Repo::snapshot`：打开项目时、每小时一次、每次 AI 替换前、每次 agent 外部写入前（时间线已经在做）。
- 「章节」右键菜单 →「历史版本」：列出这一章的各个快照，用现有的 diff 视图对比，一键回滚。
- 文件夹不是 git 仓库时，提示「建议 `git init`」；P1 再做不依赖 git 的副本快照。

### 6.7 P1：设定集链接和 AI 用量记录（MVP 之后，差异化在这里）

- **设定卡跳转**：`设定/人物/沈青灯.md` 的文件名和 front matter 里的 `aliases` 自动组成「名词表」。正文里出现这些名字时加下划线，⌘ 点击跳到设定卡，悬停显示梗概（学 novelWriter 的 `@tag` [1]，但不需要特殊语法）。在 core 里做成一个 Aho-Corasick 匹配器，比照 `tags` 索引的做法。
- **AI 用量记录**：
  - 记录 Mojipad 自己的 AI 栏「替换」和「插入」写进了哪些文字，以及 AI 对话里接受过的修改；终端里 agent 的外部写入从时间线快照 diff 中提取。
  - 每章显示「AI 生成约 X% · AI 修改约 Y%」。
  - 帮作者判断该打哪个标签：
    - Royal Road：AI 写了正文，打 AI-Generated；只用 AI 润色校对，打 AI-Assisted；AI 翻译，打 2026 年新增的 AI-Translated；只用 AI 头脑风暴或列大纲，不用打标签 [23]。
    - 巴哈：「全部或大部分」由 AI 生成才勾「AI 創作」，勾了之后不能开赞助 [24]。
  - 这是**估算，不是证明**。人工再修改之后，比例会越来越模糊，文档里要写清楚。
  - Scrivener 论坛 2026 年有人要求「导出修改对比，证明是自己改的」[9]，这个功能正好回应了这个需求。
- **对照模式**：左右分屏打开同一章的 zh-CN 和 en（或 zh-TW）版本，按段落对齐滚动，翻译稿审校时用。

### 6.8 明确不做

云同步（用 git）、手机端、拼字和社交、稿费预测、平台数据看板、取名器（让 AI 起名就行）、敏感词库（目标平台不需要，而且维护词库本身有争议）、EPUB 和 PDF 排版（交给 Pandoc）、软木板和时间线可视化（Plottr 和 Scrivener 的地盘，成本高；P2 以后再看）、一键 AI 生成整章。

### 6.9 工作量粗估

| 项目 | 估计 |
|---|---|
| 字数统计（core 加状态栏）和测试 | 2 天 |
| `novel.toml` 解析、章节侧栏、每日统计 | 3 到 4 天 |
| 导出：BBCode、RR HTML、TXT、合稿，加测试 | 3 天 |
| 专注和打字机模式 | 2 到 3 天（弱化段落另算） |
| 快照接入写作模式 | 1 天 |
| 文档、截图、UI 测试 | 2 天 |
| **合计** | **约 2.5 到 3 周** |

---

## 7. 《九灯录》怎么用

按游戏仓库的 `docs/plans/2026-12-13-novel-ip.md`：九州九盏灯，每盏一篇 2 到 4 万字；每周 1 到 2 章，每章 3 到 5 千字；**用户亲自执笔、AI 打辅助**；英文发 Royal Road，繁体发巴哈，都不签独家。

### 7.1 目录

```
qingming/docs/novel/
  novel.toml
  设定/  人物/ 地理/ 法宝/ 灯/      ← AI 先整理的设定卡（从 lore 文档抽取）
  大纲/  01-青冥山.md …             ← AI 起草、用户改
  zh-CN/ 01-青冥山/01.md 02.md …    ← 正文，用户写
  zh-TW/ 01-青冥山/01.md …          ← 繁体
  en/    01-qingming-shan/01.md …   ← 英文
  dist/                             ← 导出结果（可以不提交）
```

### 7.2 一章的流程

1. **准备**（AI，不需要标注）：在 Mojipad 终端里让 Claude Code 根据 lore 生成或更新设定卡和本章大纲。时间线会记录它改了哪些文件，用户逐个接受或撤回。按 Royal Road 规则，头脑风暴和大纲不用打标签 [23]。
2. **写正文**（用户）：打开专注模式，状态栏显示本章字数和今天的进度，正文里的人名、地名可以 ⌘ 点击跳到设定卡。
3. **修改**（AI 辅助）：⌘K 选中段落「润色」「改错」，逐字 diff，自己决定替换哪些。AI 替换前会自动拍快照，AI 用量记录会累计「AI 修改」的比例。
4. **定稿**：front matter 改成 `status: 定稿`，git 提交（AI 可以帮写提交说明）。
5. **繁体**：先用 OpenCC 转换（如果用户装了 `opencc` 命令行，就像 Archify 那样调用外部程序；MVP 不内置），再手改两岸用语，比如「视频 → 影片」「质量 → 品質」。用分屏对照模式核对。
6. **英文**：AI 翻译初稿，用户改。**按 Royal Road 2026-11 以后的规则，要打 AI-Translated 标签** [23]。正文如果主要是人写的，不需要 AI-Generated。
7. **发布**：
   - 「导出 → 巴哈姆特」复制 BBCode，粘进原始码模式。正文以人写为主时，不用勾「AI 創作」，也就保住了赞助资格 [24]。
   - 「导出 → Royal Road」复制 HTML 加作者注（章末放 TestFlight / 预约链接），粘进源码模式。
   - 同时贴到 apps.dailygearpicks.com/qingming/。
8. **复盘**：每周看 `novel-stats.json`，确认每周 1 到 2 章的节奏有没有掉。

### 7.3 不等 Mojipad 的最低方案

如果小说模式还没做完就要开写：现在的 Mojipad（或 VS Code）配上游戏仓库里的一个脚本 `tools/novel_export.py`（约 100 行：去 front matter、Markdown 转 BBCode / RR HTML / TXT、按 6.2 的规则统计字数）就能开工。等 Mojipad 的导出做好，删掉脚本就行。两边的格式规则写在这一份文档里，保持一致。

---

## 8. 待验证

- gpui 剪贴板能不能写 `text/html`（决定 Royal Road 能不能直接粘贴富文本）。
- gpui-component 编辑器的区间装饰能不能改文字颜色和透明度（决定专注模式能不能弱化非当前段落）。
- 巴哈创作编辑器现在是否支持 `[hr]`、`[center]`（资料大多是 2013 到 2017 年的 [7]）。
- Royal Road 的 AI 检测器对「人写、AI 润色」的稿件会不会误判 [23]。实测前几章再决定要不要提前打 AI-Assisted。
- 起点和番茄的字数口径（只影响以后可能的大陆发布；目前不在计划里）。

---

## 来源

1. novelWriter：[GitHub saga-soft/novelWriter](https://github.com/vkbo/novelWriter)、[官方文档](https://novelwriter.io/docs/)、[LinuxLinks 介绍](https://www.linuxlinks.com/novelwriter-plain-text-editor-novels/)、[chapter.pub 2026 评测](https://blog.chapter.pub/novelwriter-review/)
2. Scrivener vs Ulysses：[Setapp 2026 对比](https://setapp.com/app-reviews/scrivener-vs-ulysses)、[Laterpress 对比](https://www.laterpress.com/comparisons/writing-software-compared/)、[publishing.co.uk](https://publishing.co.uk/guides/scrivener-vs-ulysses/)、[CreativeWriting-Prompts](https://www.creativewriting-prompts.com/scrivener-vs-ulysses/)
3. [Brett Terpstra：Novel writing apps, compared（2026-12-08）](https://brettterpstra.com/2026/12/08/novel-writing-apps-compared/)
4. Manuskript：[官方站点](https://www.theologeek.ch/manuskript/)、[It's FOSS 写作工具列表](https://itsfoss.com/open-source-tools-writers/)、[XDA](https://www.xda-developers.com/free-open-source-writing-tool-is-perfect-writing-environment/)、[Linux Magazine 教程](https://www.linux-magazine.com/Issues/2022/262/Tutorial-Manuskript)
5. Obsidian Longform：[Deckle Studio wiki](https://deckle.studio/wiki/workflow/software/obsidian-longform-plugin/)、[P.D. Workman：Writing a Novel in Markdown](https://pdworkman.com/writing-a-novel-in-markdown/)、[obsidianstats](https://www.obsidianstats.com/plugins/longform)、[Novelr](https://community.obsidian.md/plugins/novelr)、[Quire](https://github.com/Dromena-xyz/quire)
6. Royal Road 编辑器：[论坛：Pasting directly from google docs](https://www.royalroad.com/forums/thread/145507)、[Formatting Fiction submissions](https://www.royalroad.com/forums/thread/67941)、[Issues moving novel from Word](https://www.royalroad.com/forums/thread/56798)、[LoreClerk Royal Road formatter](https://loreclerk.com/tools/royal-road-formatter/)、[WriteIDE tools](https://writeide.com/tools)
7. 巴哈姆特编辑器：[Markdown to BBCode 转换器（哈啦板）](https://forum.gamer.com.tw/C.php?bsn=60292&snA=8840)、[巴哈发文原始码语法整理](https://home.gamer.com.tw/creationDetail.php?sn=3067679)、[哈啦区编辑器改版公告](https://forum.gamer.com.tw/C.php?bsn=60404&snA=6482)、[会员中心 FAQ：发表创作](https://user.gamer.com.tw/help/detail.php?sn=258)
8. [md2bbc-web](https://holi0317.github.io/md2bbc-web/)（巴哈作者推荐的另一个转换器）
9. Scrivener Snapshots：[Literature & Latte 知识库：Revising in Scrivener](https://scrivener.tenderapp.com/help/kb/general/revising-in-scrivener)、[Monalisa Foster：Why I Love Scrivener's Snapshots](https://monalisafostertheauthor.substack.com/p/why-i-love-scriveners-snapshots)、[BookBaby 三年评测](https://blog.bookbaby.com/how-to-write/writing-tools-and-software/scrivener-review)、[L&L 论坛 wishlist](https://forum.literatureandlatte.com/t/misc-wishlist-items/154733)
10. [SaaSHub：iA Writer vs Scrivener](https://www.saashub.com/compare-ia-writer-vs-scrivener)
11. Ulysses：[官方博客：Writing Goals](https://blog.ulysses.app/writing-goals/)、[Ulysses 新功能](https://ulysses.app/releases/)、[Kindlepreneur 评测](https://kindlepreneur.com/ulysses-review/)
12. CJK 字数：[novelWriter #1657](https://github.com/vkbo/novelWriter/issues/1657)、[novelWriter #2913](https://github.com/saga-soft/novelWriter/issues/2913)、[neo #600](https://github.com/hughhowey/neo/issues/600)、[Scrivener 论坛：CJK word count](https://forum.literatureandlatte.com/t/live-counts-show-provide-characters-no-spaces-or-a-new-cjk-word-count-algorithm/152243)
13. yWriter / bibisco / Plottr：[noveling.dev 2026 对比](https://noveling.dev/guide/en/blog/novel-writing-software-comparison-2026)、[novelos.studio：yWriter alternatives](https://novelos.studio/blog/best-modern-ywriter-alternatives/)、[bibisco 博客（厂商自写）](https://bibisco.com/blog/story-planning-software/)
14. [Goodreads：Markdown for writing fiction](https://www.goodreads.com/topic/show/18140383-markdown-for-writing-fiction?tab=author)
15. 中文码字软件对比：[知乎：21 款写作软件体验](https://zhuanlan.zhihu.com/p/191592743)、[知乎：如何看待橙瓜码字](https://www.zhihu.com/question/434018007)、[新浪：网络写手常用码字软件](https://k.sina.cn/article_5061214872_12dac029800100mvgt.html?from=digit)、[网易：十大码字软件](https://www.163.com/dy/article/G9GHSSG00521KU7N.html)
16. 橙瓜：[橙瓜拼字上线（官方新闻）](https://news.chenggua.com/detail/21865.html)、[weaky.cn 介绍](https://www.weaky.cn/tools/165)、[App Store](https://apps.apple.com/mz/app/%E6%A9%99%E7%93%9C-%E7%A0%81%E5%AD%97%E7%A5%9E%E5%99%A8-%E8%AE%A9%E5%86%99%E4%BD%9C%E5%88%9B%E4%BD%9C%E5%A5%87%E8%BF%B9/id1042545642)、[联想应用商店](https://lestore.lenovo.com/detail/25928)
17. 彩云小梦：[百度百科](https://baike.baidu.com/item/%E5%BD%A9%E4%BA%91%E5%B0%8F%E6%A2%A6/59403428)、[三文阁教程](https://www.sanwenge.com/post/933.html)、[AI 入口](https://www.airukou.cn/tool/caiyun-xiaomeng)
18. 笔灵 AI 小说：[官网编辑器](https://ibiling.cn/novel-editor)、[ai-bot.cn](https://ai-bot.cn/sites/22626.html)、[三文阁](https://www.sanwenge.com/post/959.html)
19. 番茄 / 作家助手：[番茄作家助手（360 应用）](https://app.so.com/detail/index?id=4589411&pt=oauth)、[脚本之家](https://www.jb51.net/softs/787050.html)、[weaky.cn](https://www.weaky.cn/tools/162)
20. WPS 字数：[起点问答：WPS 每章字数](https://m.qidian.com/ask/qqbiqosxanjur)、[WPS 官方博客](https://plus.wps.cn/blog/p120628.html)、[搜狐：WPS 字数统计](https://m.sohu.com/a/900124153_121924584)
21. NaNoWriMo 停办：[TechCrunch 2025-04-01](https://techcrunch.com/2025/04/01/nanowrimo-shut-down-after-ai-content-moderation-scandals)、[Gizmodo](https://gizmodo.com/longtime-writing-community-nanowrimo-shuts-down-after-ai-drama-2000583619)、[howtostopprocrastinating：where the challenge went](https://howtostopprocrastinating.org/communities/nanowrimo/)
22. 中文字数口径：[起点问答：小说字数算符号吗](https://m.qidian.com/ask/qqbkghvpetuen)、[ZOL 问答](https://ask.zol.com.cn/x/21217568.html)、[宝塔：字数统计规则](https://t.bt.cn/help/2254.html)、[知乎：Word 统计方法](https://zhuanlan.zhihu.com/p/54174498)
23. Royal Road AI 政策：[官方 AI-text policy](https://www.royalroad.com/blog/57/royal-road-ai-text-policy)、[novelmage 2026 解读](https://novelmage.com/blog/royal-road-ai-policy-2026-assisted-vs-generated-tags)、[plotwrite 解读](https://www.plotwrite.ink/royal-road-ai-policy)
24. 巴哈姆特 AI 规定：[站务公告：AI 生成创作相关服务及设定调整](https://forum.gamer.com.tw/C.php?bsn=60404&snA=39421)、[AI 生成创作相关规定整理](https://home.gamer.com.tw/artwork.php?sn=5871818)

GitHub star 数据：`gh api` / `gh search repos`，2026-12-13 查询。
