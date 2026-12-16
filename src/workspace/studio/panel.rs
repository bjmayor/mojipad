use super::Tool::Search;
use super::Tool::*;
use super::*;
type Cx<'a> = Context<'a, Workspace>;
fn action(
    id: impl Into<ElementId>,
    title: impl Into<SharedString>,
    cx: &mut Cx,
    f: impl Fn(&mut Workspace, &mut Window, &mut Cx) -> Result<(), String> + 'static,
) -> Button {
    Button::new(id)
        .xsmall()
        .ghost()
        .label(title)
        .on_click(cx.listener(move |this, _, w, cx| {
            if let Err(e) = f(this, w, cx) {
                this.notify_error(e, w, cx)
            }
            cx.notify()
        }))
}
fn row() -> Div {
    h_flex().flex_wrap().gap_1().items_center()
}
fn line(label: impl Into<SharedString>) -> Div {
    div()
        .text_xs()
        .whitespace_nowrap()
        .overflow_hidden()
        .text_ellipsis()
        .child(label.into())
}
fn toggle<T: PartialEq>(v: &mut Vec<T>, item: T) {
    if let Some(i) = v.iter().position(|e| e == &item) {
        v.remove(i);
    } else {
        v.push(item)
    }
}
impl Workspace {
    pub(super) fn render_tools(&mut self, tab: Tool, w: &mut Window, cx: &mut Cx) -> AnyElement {
        let p = &self.studio.state.profile;
        let mut bar = h_flex()
            .h(px(32.))
            .px_1()
            .items_center()
            .bg(cx.theme().tab_bar)
            .child(self.tool_menu("studio-tab", cx))
            .child(div().flex_1());
        for (i, label) in ["→", "←", "↓"].into_iter().enumerate() {
            bar = bar.child(
                action(("tool-dock", i), label, cx, move |s, _, _| {
                    s.studio.state.profile.dock = i as u8;
                    s.studio.save(&s.data_dir);
                    Ok(())
                })
                .selected(p.dock == i as u8),
            )
        }
        bar = bar.child(action("tool-close", "×", cx, |s, _, cx| {
            s.set_tool(None, cx);
            Ok(())
        }));
        let panel = v_flex()
            .size_full()
            .border_1()
            .border_color(cx.theme().border)
            .bg(cx.theme().background)
            .child(bar);
        let mut strip = row().px_1();
        for (i, kind) in [Run, Agents, Read, Outline, Diagnostics]
            .into_iter()
            .enumerate()
        {
            let title = [
                tr("运行", "Run"),
                "AI",
                tr("调用", "Calls"),
                tr("结构", "Outline"),
                tr("问题", "Issues"),
            ][i];
            strip = strip.child(
                action(("tool-tab", i), title, cx, move |s, _, cx| {
                    s.set_tool(Some(kind), cx);
                    Ok(())
                })
                .selected(kind == tab),
            );
        }
        let panel = panel.child(strip);
        if tab == Diagnostics {
            return panel
                .child(div().flex_1().min_h_0().child(self.render_problems(cx)))
                .into_any_element();
        }
        if tab == Outline {
            return panel
                .child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .child(self.render_outline_panel(cx)),
                )
                .into_any_element();
        }
        let go_file = self
            .docs
            .get(self.active)
            .and_then(|d| d.path.as_deref())
            .is_some_and(|path| Debugger::for_file(path) == Debugger::Delve);
        let (hint, hint2) = match tab {
            Debug if go_file => ("", ""),
            Run => (tr("命令或终端名称", "Command or terminal name"), ""),
            Debug => (tr("LLDB 可执行文件路径", "LLDB executable path"), ""),
            Git => (
                tr("新分支或比较起点", "New branch or base"),
                tr("工作树路径或比较终点", "Destination path or revision"),
            ),
            Database => (
                tr(
                    "数据库名或 Redis 主机（可选）",
                    "Database or Redis host (optional)",
                ),
                "SQL / Redis",
            ),
            Routes => (
                tr("接口路径，留空识别当前行", "API path or use current line"),
                "",
            ),
            Notes => (
                tr(
                    "留空查看双链，输入文字搜索笔记",
                    "Links if blank, otherwise search notes",
                ),
                "",
            ),
            Search => (tr("搜索所选项目", "Search selected projects"), ""),
            _ => ("", ""),
        };
        let mut body = v_flex().gap_2().p_2().text_sm();
        if !hint.is_empty() {
            let (a, b) = self.studio.inputs.get_or_insert_with(|| {
                (
                    cx.new(|cx| InputState::new(w, cx).placeholder(hint)),
                    cx.new(|cx| InputState::new(w, cx).placeholder(hint2)),
                )
            });
            if matches!(tab, Search | Notes | Routes) && self.studio.enter.is_none() {
                self.studio.enter =
                    Some(
                        cx.subscribe_in(a, w, move |s, _, event: &InputEvent, w, cx| {
                            if matches!(event, InputEvent::PressEnter { .. }) {
                                let mode = match tab {
                                    Notes => Scan::Notes,
                                    Routes => Scan::Routes,
                                    _ => Scan::Search,
                                };
                                if let Err(e) = s.scan_tools(mode, cx) {
                                    s.notify_error(e, w, cx)
                                }
                                cx.notify()
                            }
                        }),
                    );
            }
            body = body.child(Input::new(a).small());
            if !hint2.is_empty() {
                body = body.child(Input::new(b).small())
            }
        }
        if let Some(msg) = &self.studio.confirm {
            body = body.child(
                div()
                    .text_xs()
                    .child(format!(
                        "{} · {msg}",
                        tr("再次点击确认", "Click again to confirm")
                    ))
                    .child(action("dismiss", tr("取消", "Cancel"), cx, |s, _, _| {
                        s.studio.confirm = None;
                        Ok(())
                    })),
            )
        }
        if !self.studio.message.is_empty() {
            body = body.child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(self.studio.message.clone()),
            )
        }
        let test = || tr("全部测试", "Test All");
        match tab {
            Run => {
                let mut commands = row();
                for (i, (label, mode)) in [
                    (tr("运行 F5", "Run F5"), Some(Mode::Run)),
                    (test(), Some(Mode::Test)),
                    (tr("当前测试 F6", "Test Here F6"), Some(Mode::Current)),
                    (tr("重跑 ⇧F5", "Repeat ⇧F5"), None),
                ]
                .into_iter()
                .enumerate()
                {
                    commands = commands.child(action(("runner", i), label, cx, move |s, w, cx| {
                        s.run_task(mode, w, cx);
                        Ok(())
                    }))
                }
                body = body.child(commands).child(
                    row()
                        .child(action(
                            "run-custom",
                            tr("执行命令", "Execute"),
                            cx,
                            |s, w, cx| {
                                let v = s.fields(cx).0;
                                if !v.is_empty() {
                                    s.launch(Job::shell(&s.local_root()?, &v), w, cx)?
                                }
                                Ok(())
                            },
                        ))
                        .child(action(
                            "run-star",
                            tr("收藏", "Favorite"),
                            cx,
                            |s, _, cx| {
                                let v = s.fields(cx).0;
                                if !v.is_empty() {
                                    toggle(&mut s.studio.state.profile.favorites, v);
                                    s.studio.save(&s.data_dir)
                                }
                                Ok(())
                            },
                        ))
                        .child(action(
                            "rename-term",
                            tr("重命名终端", "Rename Terminal"),
                            cx,
                            |s, _, cx| {
                                let v = s.fields(cx).0;
                                let term =
                                    s.terms.views.get(s.terms.active).ok_or("Open a terminal")?;
                                term.update(cx, |t, _| t.alias = (!v.is_empty()).then_some(v));
                                Ok(())
                            },
                        )),
                );
                for (i, v) in p.favorites.iter().enumerate() {
                    let cmd = v.clone();
                    body = body.child(
                        row()
                            .child(
                                action(
                                    ("favorite", i),
                                    format!("▶ {}", v.chars().take(30).collect::<String>()),
                                    cx,
                                    move |s, w, cx| {
                                        s.launch(Job::shell(&s.local_root()?, &cmd), w, cx)
                                    },
                                )
                                .tooltip(v.clone()),
                            )
                            .child(action(("unstar", i), "×", cx, move |s, _, _| {
                                s.studio.state.profile.favorites.remove(i);
                                s.studio.save(&s.data_dir);
                                Ok(())
                            })),
                    )
                }
                for (i, t) in self.terms.views.iter().enumerate() {
                    let v = t.read(cx);
                    body = body.child(
                        action(
                            ("output", i),
                            v.title().chars().take(38).collect::<String>(),
                            cx,
                            move |s, w, cx| {
                                s.terms.open = true;
                                s.select_terminal(i, w, cx);
                                Ok(())
                            },
                        )
                        .selected(i == self.terms.active),
                    )
                }
                if let Some(view) = self.terms.views.get(self.terms.active) {
                    let term = view.read(cx);
                    let dir = term.session.cwd.clone();
                    for (i, link) in term.locations.clone().into_iter().enumerate() {
                        let mojipad_core::terminal::Link::Path {
                            path,
                            line: Some(n),
                            ..
                        } = &link
                        else {
                            continue;
                        };
                        let cwd = dir.clone();
                        body = body.child(action(
                            ("jump-output", i),
                            format!("↗ {path}:{n}"),
                            cx,
                            move |s, w, cx| {
                                s.open_term_link(link.clone(), cwd.clone(), w, cx);
                                Ok(())
                            },
                        ));
                    }
                }
                body = body.child(div().text_xs().child(tr(
                    "按住 ⌘ 点击终端中的文件位置跳转。",
                    "Cmd-click a file location in output to jump.",
                )));
            }
            Debug => {
                if go_file {
                    let view = cx.entity();
                    let label = p
                        .go_root
                        .as_deref()
                        .and_then(Path::file_name)
                        .map(|name| name.to_string_lossy().into_owned())
                        .unwrap_or_else(|| tr("系统默认", "System").into());
                    body = body.child(
                        Button::new("go-toolchain")
                            .ghost()
                            .small()
                            .label(format!("Go · {label} ▾"))
                            .dropdown_menu(move |mut menu: PopupMenu, w, _| {
                                menu = menu.item(
                                    PopupMenuItem::new(tr("系统默认", "System")).on_click(
                                        w.listener_for(&view, |s, _, _, cx| {
                                            s.studio.state.profile.go_root = None;
                                            s.studio.save(&s.data_dir);
                                            cx.notify()
                                        }),
                                    ),
                                );
                                if let Some(home) = dirs::home_dir()
                                    && let Ok(entries) = std::fs::read_dir(home.join(".gvm/gos"))
                                {
                                    let mut versions: Vec<_> = entries
                                        .flatten()
                                        .map(|e| e.path())
                                        .filter(|p| p.join("bin/go").is_file())
                                        .collect();
                                    versions.sort();
                                    for root in versions.into_iter().rev() {
                                        let title = root
                                            .file_name()
                                            .unwrap_or_default()
                                            .to_string_lossy()
                                            .into_owned();
                                        menu = menu.item(PopupMenuItem::new(title).on_click(
                                            w.listener_for(&view, move |s, _, _, cx| {
                                                s.studio.state.profile.go_root = Some(root.clone());
                                                s.studio.save(&s.data_dir);
                                                cx.notify()
                                            }),
                                        ))
                                    }
                                }
                                menu
                            }),
                    );
                }
                body = body.child(action(
                    "start-debug",
                    tr(
                        "启动调试器 · LLDB / Delve / pdb",
                        "Start LLDB / Delve / pdb",
                    ),
                    cx,
                    Self::debug_start,
                ));
                let mut buttons = row();
                for (i, label) in [
                    tr("运行", "Run"),
                    tr("继续", "Continue"),
                    tr("单步", "Next"),
                    tr("进入", "Step"),
                    tr("变量", "Variables"),
                    tr("调用栈", "Stack"),
                    tr("当前行断点", "Break Here"),
                ]
                .into_iter()
                .enumerate()
                {
                    buttons =
                        buttons.child(action(("debug-command", i), label, cx, move |s, w, cx| {
                            s.debug_send(i, w, cx)
                        }))
                }
                body = body.child(buttons).child(div().text_xs().child(tr(
                    "在调试器提示符出现后操作，结果显示在终端。",
                    "Use at the debugger prompt. Results appear in the terminal.",
                )))
            }
            Agents => {
                if self.studio.refresh.is_none() {
                    self.studio.refresh = Some(cx.spawn(async move |this, cx| {
                        loop {
                            cx.background_executor().timer(Duration::from_secs(2)).await;
                            if this.update(cx, |_, cx| cx.notify()).is_err() {
                                break;
                            }
                        }
                    }))
                }
                body = body.child(row().child(action(
                    "open-chat",
                    tr("内置 AI", "Chat"),
                    cx,
                    |s, w, cx| {
                        s.toggle_chat(w, cx);
                        Ok(())
                    },
                )));
                if self.agent_access_root().is_some() {
                    let enabled = self.agent_full_access();
                    let label = if enabled { tr("⚠ 本项目 Full Access 已开启 · 关闭", "⚠ Full Access on · Turn off") }
                        else { tr("开启本项目 Full Access…", "Enable Project Full Access…") };
                    body = body.child(action("agent-access", label, cx, |s,w,cx| {
                        s.toggle_agent_access(w,cx);
                        Ok(())
                    }).selected(enabled));
                }
                let mut agents = row();
                for (i, agent) in [terminal::Agent::Claude, terminal::Agent::Codex]
                    .into_iter()
                    .enumerate()
                {
                    agents = agents.child(action(
                        ("agent-new", i),
                        ["Claude Code", "Codex"][i],
                        cx,
                        move |s, w, cx| {
                            s.new_terminal(Some(agent), w, cx);
                            Ok(())
                        },
                    ));
                }
                body = body.child(agents);
                let mut all = self.agent_rows(cx);
                for view in crate::windows::workspaces(cx) {
                    if view.entity_id() != cx.entity_id() {
                        all.extend(view.read(cx).agent_rows(cx))
                    }
                }
                for (i, (root, label, term)) in all.into_iter().enumerate() {
                    body = body.child(line(root.display().to_string())).child(action(
                        ("agent-task", i),
                        label,
                        cx,
                        move |s, w, cx| {
                            if s.studio.parked.contains_key(&Some(root.clone())) {
                                s.open_project_row(root.clone(), false, w, cx)
                            }
                            if s.folder().as_ref() == Some(&root) {
                                if let Some(id) = term {
                                    if let Some(ix) =
                                        s.terms.views.iter().position(|v| v.entity_id() == id)
                                    {
                                        s.terms.open = true;
                                        s.select_terminal(ix, w, cx)
                                    }
                                } else {
                                    s.chat.open = true
                                }
                            } else if !s.studio.parked.contains_key(&Some(root.clone())) {
                                let path = root.clone();
                                cx.defer(move |cx| crate::windows::route(vec![path], cx))
                            }
                            cx.notify();
                            Ok(())
                        },
                    ))
                }
            }
            Review => {
                body = body
                    .child(
                        row()
                            .child(action(
                                "baseline",
                                tr("记录起点", "Start"),
                                cx,
                                |s, _, cx| s.snapshot_task(true, cx),
                            ))
                            .child(action(
                                "collect",
                                tr("汇总", "Collect"),
                                cx,
                                |s, _, cx| s.snapshot_task(false, cx),
                            ))
                            .child(action("verify", test(), cx, |s, w, cx| {
                                s.run_task(Some(Mode::Test), w, cx);
                                Ok(())
                            })),
                    )
                    .child(div().text_xs().child(tr(
                        "包含两次快照之间所有未忽略的磁盘改动。",
                        "Includes all non-ignored disk edits between snapshots.",
                    )));
                if let Some(r) = &self.studio.state.review {
                    for (i, (e, a, d)) in r.files.iter().enumerate() {
                        let path = e.path.clone();
                        let keep = path.clone();
                        let undo = path.clone();
                        body = body
                            .child(line(format!("{}  +{a} −{d}", r.repo.rel(&path))))
                            .child(
                                row()
                                    .child(action(
                                        ("diff-task", i),
                                        tr("差异", "Diff"),
                                        cx,
                                        move |s, w, cx| s.diff_task(&path, w, cx),
                                    ))
                                    .child(
                                        action(
                                            ("accept", i),
                                            tr("接受", "Keep"),
                                            cx,
                                            move |s, _, _| {
                                                if let Some(r) = &mut s.studio.state.review {
                                                    toggle(&mut r.accepted, keep.clone())
                                                }
                                                Ok(())
                                            },
                                        )
                                        .selected(r.accepted.contains(&e.path)),
                                    )
                                    .child(action(
                                        ("undo-file", i),
                                        tr("拒绝并回滚", "Reject & Restore"),
                                        cx,
                                        move |s, w, cx| s.undo_task(&undo, w, cx),
                                    )),
                            )
                    }
                }
            }
            Read => {
                body = body.child(
                    row()
                        .child(action(
                            "call-tree",
                            tr("调用树", "Call Tree"),
                            cx,
                            |s, _, cx| s.calls(cx),
                        ))
                        .child(action(
                            "mark-line",
                            tr("切换书签", "Bookmark"),
                            cx,
                            |s, _, cx| {
                                let (path, _, line) = s.source(cx);
                                if path.is_file() {
                                    toggle(&mut s.studio.state.profile.marks, (path, line));
                                    s.studio.save(&s.data_dir)
                                }
                                Ok(())
                            },
                        ))
                        .child(action("nav-back", "←", cx, |s, w, cx| {
                            s.go_back(w, cx);
                            Ok(())
                        }))
                        .child(action("nav-fwd", "→", cx, |s, w, cx| {
                            s.go_forward(w, cx);
                            Ok(())
                        })),
                );
                let history = self.recent_jumps();
                if !history.is_empty() {
                    let view = cx.entity();
                    body = body.child(
                        Button::new("jumps")
                            .ghost()
                            .small()
                            .label(tr("导航历史 ▾", "Navigation History ▾"))
                            .dropdown_menu(move |mut menu: PopupMenu, w, _| {
                                for (i, label) in history.iter().enumerate() {
                                    menu = menu.item(PopupMenuItem::new(label.clone()).on_click(
                                        w.listener_for(&view, move |s, _, w, cx| {
                                            for _ in 0..=i {
                                                s.go_back(w, cx)
                                            }
                                        }),
                                    ))
                                }
                                menu
                            }),
                    )
                }
                for (i, (path, n)) in p.marks.iter().enumerate() {
                    let path = path.clone();
                    let n = *n;
                    body = body.child(action(
                        ("mark", i),
                        format!(
                            "★ {} · {}",
                            path.strip_prefix(
                                self.sidebar.root.as_deref().unwrap_or(Path::new(""))
                            )
                            .unwrap_or(&path)
                            .display(),
                            n + 1
                        ),
                        cx,
                        move |s, w, cx| {
                            s.show_location(&path, n, 0, 0, w, cx);
                            Ok(())
                        },
                    ))
                }
            }
            Git => {
                body = body.child(
                    row()
                        .child(action(
                            "worktrees",
                            tr("刷新", "Refresh"),
                            cx,
                            |s, _, _| s.trees(),
                        ))
                        .child(action(
                            "worktree-add",
                            tr("创建", "Create"),
                            cx,
                            |s, w, cx| s.git_tool(None, false, w, cx),
                        ))
                        .child(action(
                            "branch-diff",
                            tr("比较分支", "Compare"),
                            cx,
                            |s, w, cx| s.git_tool(None, true, w, cx),
                        )),
                );
                for (i, path) in self.studio.state.trees.iter().enumerate() {
                    let open = path.clone();
                    let remove = path.clone();
                    body = body.child(line(path.display().to_string())).child(
                        row()
                            .child(action(
                                ("tree-open", i),
                                tr("切换", "Switch"),
                                cx,
                                move |s, w, cx| {
                                    if s.folder().as_ref() != Some(&open) {
                                        s.open_project_row(open.clone(), false, w, cx)
                                    }
                                    Ok(())
                                },
                            ))
                            .when(i > 0 && Some(path) != self.sidebar.root.as_ref(), |r| {
                                r.child(action(
                                    ("tree-clean", i),
                                    tr("清理", "Remove"),
                                    cx,
                                    move |s, w, cx| s.git_tool(Some(&remove), false, w, cx),
                                ))
                            }),
                    )
                }
            }
            Database => {
                let mut dbs = row();
                for (i, db) in ["PostgreSQL", "MySQL", "Redis"].into_iter().enumerate() {
                    dbs = dbs.child(
                        action(("db", i), db, cx, move |s, _, _| {
                            s.studio.state.db = i;
                            s.studio.confirm = None;
                            Ok(())
                        })
                        .selected(self.studio.state.db == i),
                    )
                }
                body = body.child(dbs).child(
                    row()
                        .child(action(
                            "schema",
                            tr("表 / 键", "Tables / Keys"),
                            cx,
                            |s, w, cx| s.query_db(true, w, cx),
                        ))
                        .child(action(
                            "db-run",
                            tr("执行查询", "Execute Query"),
                            cx,
                            |s, w, cx| s.query_db(false, w, cx),
                        )),
                );
                for (i, (db, a, b)) in self.studio.state.history.iter().cloned().enumerate() {
                    body = body.child(action(
                        ("hist", i),
                        b.chars().take(35).collect::<String>(),
                        cx,
                        move |s, w, cx| {
                            s.studio.state.db = db;
                            if let Some((x, y)) = &s.studio.inputs {
                                x.update(cx, |v, cx| v.set_value(a.clone(), w, cx));
                                y.update(cx, |v, cx| v.set_value(b.clone(), w, cx))
                            }
                            Ok(())
                        },
                    ))
                }
            }
            Layout => {
                body = body
                    .child(
                        action(
                            "flip-panels",
                            tr("交换侧栏和聊天位置", "Swap Sidebar and Chat"),
                            cx,
                            |s, _, _| {
                                s.studio.state.profile.reverse = !s.studio.state.profile.reverse;
                                s.studio.save(&s.data_dir);
                                Ok(())
                            },
                        )
                        .selected(p.reverse),
                    )
                    .child(
                        action(
                            "local-style",
                            tr("项目独立字体与主题", "Project Font & Theme"),
                            cx,
                            |s, _, _| {
                                s.local_root()?;
                                if let Some((a, f)) = s.studio.global.take() {
                                    s.settings.appearance = a;
                                    s.settings.font_size = f;
                                    s.studio.state.profile.local = None;
                                    s.appearance_dirty = true;
                                    s.editors_dirty = true
                                } else {
                                    s.studio.state.profile.local =
                                        Some((s.settings.appearance.clone(), s.settings.font_size));
                                    s.use_local_settings()
                                }
                                s.studio.save(&s.data_dir);
                                Ok(())
                            },
                        )
                        .selected(p.local.is_some()),
                    )
                    .child(action(
                        "project-style",
                        tr("打开设置", "Open Settings"),
                        cx,
                        |s, w, cx| {
                            s.open_settings(w, cx);
                            Ok(())
                        },
                    ));
                let mut keys = row().child(tr("运行快捷键", "Run key"));
                for (i, key) in ["", "f7", "f8", "f9"].into_iter().enumerate() {
                    keys = keys.child(
                        action(
                            ("local-key", i),
                            if key.is_empty() {
                                "F5".into()
                            } else {
                                key.to_uppercase()
                            },
                            cx,
                            move |s, _, _| {
                                s.studio.state.profile.hotkey = key.into();
                                s.studio.save(&s.data_dir);
                                Ok(())
                            },
                        )
                        .selected(p.hotkey == key),
                    )
                }
                body = body.child(keys)
            }
            Search | Notes | Routes | Godot | Story => {
                let mode = match tab {
                    Search => Scan::Search,
                    Notes => Scan::Notes,
                    Routes => Scan::Routes,
                    Godot => Scan::Scene,
                    _ => Scan::Story,
                };
                body = body.child(action(
                    "scan-tool",
                    match tab {
                        Godot => tr("场景树与资源", "Scene & Resources"),
                        Story => tr("整理关系、事件和设定", "Scan Story"),
                        _ => tr("查找", "Find"),
                    },
                    cx,
                    move |s, _, cx| s.scan_tools(mode, cx),
                ));
                if tab == Story {
                    body = body.child(
                        div()
                            .text_xs()
                            .child("关系 林 → 陈\n事件 2026-03-01 初遇\n设定 林.故乡=上海"),
                    )
                }
                if tab == Godot {
                    body = body.child(action(
                        "scene-run",
                        tr("运行当前场景", "Run Scene"),
                        cx,
                        |s, w, cx| {
                            s.run_task(Some(Mode::Scene), w, cx);
                            Ok(())
                        },
                    ))
                }
                if tab == Routes {
                    body = body.child(action(
                        "http-run",
                        tr("发送当前 HTTP 请求", "Send Current HTTP Request"),
                        cx,
                        |s, w, cx| {
                            s.http_send(w, cx);
                            Ok(())
                        },
                    ))
                }
                if tab != Godot {
                    let view = cx.entity();
                    let home = dirs::home_dir();
                    let options = self
                        .saved
                        .borrow()
                        .list
                        .projects
                        .iter()
                        .filter(|p| p.enabled)
                        .map(|p| {
                            (
                                p.name.clone(),
                                mojipad_core::projects::expand(&p.root_path, home.as_deref()),
                            )
                        })
                        .filter(|(_, d)| Some(d) != self.sidebar.root.as_ref())
                        .collect::<Vec<_>>();
                    body = body.child(
                        Button::new("related")
                            .ghost()
                            .small()
                            .label(format!(
                                "{} + {} ▾",
                                tr("当前项目", "Current Project"),
                                p.roots.len()
                            ))
                            .dropdown_menu(move |mut menu: PopupMenu, w, _| {
                                menu = menu.scrollable(true).max_h(px(390.));
                                for (name, root) in &options {
                                    let root = root.clone();
                                    menu = menu.item(PopupMenuItem::new(name.clone()).on_click(
                                        w.listener_for(&view, move |s, _, _, cx| {
                                            toggle(&mut s.studio.state.profile.roots, root.clone());
                                            s.studio.save(&s.data_dir);
                                            cx.notify()
                                        }),
                                    ))
                                }
                                menu
                            }),
                    );
                    for (i, r) in p.roots.iter().enumerate() {
                        body = body.child(action(
                            ("related-remove", i),
                            format!("× {}", r.file_name().unwrap_or_default().to_string_lossy()),
                            cx,
                            move |s, _, _| {
                                s.studio.state.profile.roots.remove(i);
                                s.studio.save(&s.data_dir);
                                Ok(())
                            },
                        ))
                    }
                }
            }
            Outline | Diagnostics => unreachable!(),
        }
        if let Some(p) = &self.studio.preview {
            body = body.child(img(p.clone()).max_w(px(240.)).max_h(px(200.)))
        }
        for (i, r) in self.studio.rows.iter().enumerate() {
            let path = r.path.clone();
            let n = r.line;
            body = body.child(
                v_flex()
                    .id(("tool-result", i))
                    .p_1()
                    .cursor_pointer()
                    .hover(|d| d.bg(cx.theme().tab_bar))
                    .child(line(r.label.clone()))
                    .child(
                        line(format!(
                            "{} · {}",
                            path.strip_prefix(
                                self.sidebar.root.as_deref().unwrap_or(Path::new(""))
                            )
                            .unwrap_or(&path)
                            .display(),
                            n + 1
                        ))
                        .text_color(cx.theme().muted_foreground),
                    )
                    .on_click(cx.listener(move |s, _, w, cx| {
                        if tab == Godot
                            && matches!(
                                path.extension().and_then(|s| s.to_str()),
                                Some("png" | "jpg" | "jpeg" | "webp" | "svg")
                            )
                        {
                            s.studio.preview = Some(path.clone());
                            cx.notify()
                        } else {
                            s.show_location(&path, n, 0, 0, w, cx)
                        }
                    })),
            )
        }
        panel
            .child(
                div()
                    .id("tool-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(body),
            )
            .into_any_element()
    }
}
impl Workspace {
    fn agent_rows(&self, cx: &App) -> Vec<(PathBuf, String, Option<EntityId>)> {
        let mut rows = vec![];
        let mut add = |root: &Path, chat: Option<&chat::Chat>, terms: &terminal::Terminals| {
            if let Some(chat) = chat {
                let status = if chat.items.iter().any(|i| {
                    matches!(
                        i,
                        ChatItem::Command {
                            state: ChatCmdState::Asking,
                            ..
                        }
                    )
                }) {
                    tr("等待确认", "Waiting")
                } else if chat.busy {
                    tr("运行中", "Running")
                } else if chat.items.is_empty() {
                    tr("空闲", "Idle")
                } else {
                    tr("已结束", "Finished")
                };
                rows.push((root.to_owned(), format!("AI · {status}"), None));
            }
            for t in &terms.views {
                let v = t.read(cx);
                if matches!(v.name.as_str(), "Claude Code" | "Codex") {
                    let text = v.session.text();
                    let tail = text
                        .lines()
                        .rev()
                        .take(12)
                        .collect::<Vec<_>>()
                        .join(" ")
                        .to_lowercase();
                    let status = if v.session.shared.exit().is_some() {
                        tr("已结束", "Finished")
                    } else if [
                        "would you like to",
                        "allow once",
                        "yes, proceed",
                        "是否允许",
                    ]
                    .iter()
                    .any(|s| tail.contains(s))
                    {
                        tr("可能等待确认", "Likely waiting")
                    } else if tail.contains("esc to interrupt") || tail.contains("esc to cancel") {
                        tr("运行中", "Running")
                    } else {
                        tr("终端已打开", "Terminal open")
                    };
                    rows.push((
                        root.to_owned(),
                        format!("{}{} · {status}", v.name, if v.full_access { " · ⚠ Full Access" } else { "" }),
                        Some(t.entity_id()),
                    ));
                }
            }
        };
        if let Some(root) = self.folder() {
            add(&root, Some(&self.chat), &self.terms)
        }
        for (root, (_, terms)) in &self.studio.parked {
            if let Some(root) = root {
                add(root, self.project_chats.get(root), terms)
            }
        }
        rows
    }
}
