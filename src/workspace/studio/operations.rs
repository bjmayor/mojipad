use super::*;

impl Workspace {
    pub(in crate::workspace) fn show_debug(&mut self, cx: &mut Context<Self>) {
        self.set_tool(Some(Debug), cx)
    }
    pub(in crate::workspace) fn run_task(
        &mut self,
        mode: Option<Mode>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let job = if let Some(mode) = mode {
            self.local_root().and_then(|root| {
                let doc = self.docs.get(self.active);
                let (text, line) = if mode == Mode::Current {
                    let (_, text, line) = self.source(cx);
                    (text, line)
                } else {
                    Default::default()
                };
                runner::detect(
                    &root,
                    doc.and_then(|d| d.path.as_deref()),
                    &text,
                    line,
                    mode,
                )
            })
        } else {
            self.studio
                .state
                .last
                .clone()
                .ok_or_else(|| tr("还没有任务", "No previous task").to_string())
        };
        if let Err(e) = job.and_then(|j| self.launch(j, w, cx)) {
            self.notify_error(e, w, cx)
        }
    }
    pub(super) fn launch(
        &mut self,
        j: Job,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let label = j.label();
        self.start_job(&j, label.chars().take(40).collect(), w, cx)?;
        self.studio.state.last = Some(j);
        self.studio.message = label;
        Ok(())
    }
    pub(super) fn source(&self, cx: &App) -> (PathBuf, String, usize) {
        let Some(d) = self.docs.get(self.active) else {
            return Default::default();
        };
        let e = d.editor.read(cx);
        (
            d.path.clone().unwrap_or_default(),
            e.text().to_string(),
            e.cursor_position().line as usize,
        )
    }
    pub(super) fn local_root(&self) -> Result<PathBuf, String> {
        self.folder()
            .filter(|_| self.remote_shell().is_none())
            .ok_or_else(|| tr("请打开本地项目", "Open a local project").into())
    }
    pub(super) fn fields(&self, cx: &App) -> (String, String) {
        self.studio
            .inputs
            .as_ref()
            .map(|(a, b)| {
                (
                    a.read(cx).value().trim().to_string(),
                    b.read(cx).value().trim().to_string(),
                )
            })
            .unwrap_or_default()
    }
    pub(super) fn scan_tools(&mut self, mode: Scan, cx: &mut Context<Self>) -> Result<(), String> {
        let mut roots = vec![self.local_root()?];
        if mode != Scan::Scene {
            roots.extend(self.studio.state.profile.roots.clone())
        }
        let (file, text, line) = self.source(cx);
        let mut query = self.fields(cx).0;
        if mode == Scan::Routes && query.is_empty() {
            query = explore::endpoint_at(text.lines().nth(line).unwrap_or_default())
                .ok_or("Enter an API path")?
        }
        if mode == Scan::Search && query.is_empty() {
            return Err("Enter search text".into());
        }
        self.studio.cancel.store(true, Ordering::Relaxed);
        self.studio.cancel = Arc::default();
        let stop = self.studio.cancel.clone();
        self.studio.message = tr("搜索中…", "Searching…").into();
        self.studio.rows.clear();
        self.studio.preview = None;
        let task = cx
            .background_executor()
            .spawn(async move { explore::scan(&roots, mode, &query, &file, &text, &stop) });
        self.studio.task = Some(cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.studio.message = match result {
                    Ok(rows) => {
                        this.studio.rows = rows;
                        format!("{} / 500", this.studio.rows.len())
                    }
                    Err(e) => e,
                };
                cx.notify()
            });
        }));
        Ok(())
    }
    pub(super) fn calls(&mut self, cx: &App) -> Result<(), String> {
        let d = &self.docs[self.active];
        let ed = d.editor.read(cx);
        let text = ed.text().to_string();
        let (_, name) = mojipad_core::code::word_at(&text, ed.selected_range().start)
            .ok_or("Select a function name")?;
        let index = self.code.index.try_read().map_err(|_| "Indexing…")?;
        self.studio.rows = explore::callers(index.as_ref().ok_or("Index unavailable")?, name);
        self.studio.message = format!("{} → {name}", self.studio.rows.len());
        Ok(())
    }
    pub(super) fn debug_start(
        &mut self,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let root = self.local_root()?;
        let file = self.docs[self.active]
            .path
            .as_deref()
            .ok_or("Open a source file")?;
        let dbg = Debugger::for_file(file);
        let exe = self.fields(cx).0;
        let job = match dbg {
            Debugger::Python => Job::new(&root, "python3", &["-m", "pdb", &file.to_string_lossy()]),
            Debugger::Delve => Job::new(file.parent().unwrap_or(&root), "dlv", &["debug", "."]),
            Debugger::Lldb => {
                let target = root.join(exe);
                if !target.is_file() {
                    return Err("Enter a built executable path".into());
                }
                Job::new(&root, "lldb", &["--", &target.to_string_lossy()])
            }
        };
        let view = self.start_job(&job, format!("{dbg:?}"), w, cx)?;
        self.studio.state.debug = Some((dbg, view.entity_id()));
        Ok(())
    }
    pub(super) fn debug_send(
        &mut self,
        i: usize,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let (dbg, id) = self.studio.state.debug.ok_or("Start debugger first")?;
        let ix = self
            .terms
            .views
            .iter()
            .position(|v| v.entity_id() == id && v.read(cx).session.shared.exit().is_none())
            .ok_or("Debugger closed")?;
        let cmd = if i == 6 {
            let d = &self.docs[self.active];
            dbg.breakpoint(
                d.path.as_deref().ok_or("Open a source file")?,
                d.editor.read(cx).cursor_position().line as usize + 1,
            )?
        } else {
            dbg.commands()[i].to_string()
        };
        self.terms.views[ix]
            .read(cx)
            .session
            .input(format!("{cmd}\r").into_bytes());
        self.terms.open = true;
        self.select_terminal(ix, w, cx);
        Ok(())
    }
    pub(super) fn confirm_tool(&mut self, msg: String) -> bool {
        if self.studio.confirm.as_ref() == Some(&msg) {
            self.studio.confirm = None;
            true
        } else {
            self.studio.confirm = Some(msg);
            false
        }
    }
    pub(super) fn query_db(
        &mut self,
        schema: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let root = self.local_root()?;
        let (target, q) = self.fields(cx);
        let db = self.studio.state.db;
        if target.starts_with('-')
            || !target
                .chars()
                .all(|c| c.is_alphanumeric() || "._-".contains(c))
        {
            return Err("Use a database name or Redis hostname".into());
        }
        let sql = if schema {
            [
                "SELECT table_schema, table_name, column_name, data_type FROM information_schema.columns WHERE table_schema NOT IN ('pg_catalog','information_schema') ORDER BY 1,2,ordinal_position",
                "SELECT TABLE_NAME,COLUMN_NAME,COLUMN_TYPE FROM information_schema.COLUMNS WHERE TABLE_SCHEMA=DATABASE() ORDER BY TABLE_NAME,ORDINAL_POSITION",
                "SCAN 0",
            ][db]
        } else {
            &q
        };
        if sql.is_empty() {
            return Err("Enter a query".into());
        }
        let mut j = match db {
            0 => Job::new(&root, "psql", &["-X", "-P", "pager=off", "-c", sql]),
            1 => Job::new(&root, "mysql", &["--table", "--execute", sql]),
            _ => Job::new(&root, "redis-cli", &[]),
        };
        if !target.is_empty() {
            j.args
                .extend([["-d", "-D", "-h"][db].into(), target.clone()])
        }
        if db == 2 {
            j.args.extend(sql.split_whitespace().map(String::from))
        }
        if !schema && !self.confirm_tool(j.label()) {
            return Ok(());
        }
        self.start_job(&j, j.program.clone(), w, cx)?;
        if !schema {
            let h = &mut self.studio.state.history;
            h.insert(0, (db, target, q));
            h.truncate(30)
        }
        Ok(())
    }
    pub(super) fn trees(&mut self) -> Result<(), String> {
        self.studio.state.trees = Repo::of(&self.local_root()?)
            .ok_or("No repository")?
            .worktrees()?;
        Ok(())
    }
    pub(super) fn git_tool(
        &mut self,
        remove: Option<&Path>,
        compare: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let root = self.local_root()?;
        let (a, b) = self.fields(cx);
        let valid = |s: &str| {
            !s.is_empty()
                && !s.starts_with('-')
                && !s.contains("..")
                && s.chars().all(|c| c.is_alphanumeric() || "_./-".contains(c))
        };
        let job = if let Some(path) = remove {
            if path == root
                || root.starts_with(path)
                || crate::windows::workspaces(cx).into_iter().any(|v| {
                    v.entity_id() != cx.entity_id()
                        && v.read(cx).folder().is_some_and(|dir| dir.starts_with(path))
                })
                || self
                    .docs
                    .iter()
                    .any(|d| d.dirty && d.path.as_ref().is_some_and(|p| p.starts_with(path)))
            {
                return Err("Worktree in use".into());
            }
            let job = Job::new(
                &root,
                "git",
                &["worktree", "remove", "--", &path.to_string_lossy()],
            );
            if !self.confirm_tool(job.label()) {
                return Ok(());
            }
            job
        } else if compare {
            if !valid(&a) || !valid(&b) {
                return Err("Enter two branch names".into());
            }
            Job::new(
                &root,
                "git",
                &["--no-pager", "diff", "--no-ext-diff", &a, &b, "--"],
            )
        } else {
            if !valid(&a) || b.is_empty() {
                return Err("Enter a new branch and destination".into());
            }
            Job::new(&root, "git", &["worktree", "add", "-b", &a, "--", &b])
        };
        self.start_job(&job, job.label(), w, cx)?;
        Ok(())
    }
}
