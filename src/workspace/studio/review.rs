use super::*;
use mojipad_core::scm::{Change, Entry};
pub(super) struct Review {
    pub repo: Repo,
    pub before: String,
    pub after: String,
    pub files: Vec<(Entry, usize, usize)>,
    pub accepted: Vec<PathBuf>,
}
impl Workspace {
    pub fn review_file_count(&self) -> Option<usize> {
        self.studio.state.review.as_ref().map(|r| r.files.len())
    }

    pub(super) fn snapshot_task(
        &mut self,
        start: bool,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let repo = Repo::of(&self.local_root()?).ok_or("Git project required")?;
        if self.unsaved_count() > 0 {
            return Err(tr("请先保存修改", "Save your edits first").into());
        }
        if start
            && self.studio.state.review.is_some()
            && !self.confirm_tool(tr("替换上一次审查记录", "Replace previous review").into())
        {
            return Ok(());
        }
        let prev = if start {
            None
        } else {
            Some(
                self.studio
                    .state
                    .review
                    .as_ref()
                    .ok_or("Start a review first")?
                    .before
                    .clone(),
            )
        };
        self.studio.message = tr("正在记录工作区…", "Taking snapshot…").into();
        let task = cx.background_executor().spawn(async move {
            let after = repo.snapshot()?;
            let before = prev.unwrap_or_else(|| after.clone());
            let files = repo.snapshot_diff(&before, &after)?;
            Ok::<_, String>(Review {
                repo,
                before,
                after,
                files,
                accepted: vec![],
            })
        });
        self.studio.task = Some(cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Err(e) => this.studio.message = e,
                    Ok(r) => {
                        this.studio.message = if start {
                            tr(
                                "已记录起点，任务结束后点「汇总」。",
                                "Baseline ready. Collect after the task.",
                            )
                            .into()
                        } else {
                            format!("{} {}", r.files.len(), tr("个文件", "files"))
                        };
                        this.studio.state.review = Some(r)
                    }
                }
                cx.notify()
            });
        }));
        Ok(())
    }
    pub(super) fn diff_task(
        &mut self,
        path: &Path,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let r = self.studio.state.review.as_ref().ok_or("No review")?;
        let text = |id: &str| {
            String::from_utf8(r.repo.snapshot_file(id, path)?.unwrap_or_default())
                .map_err(|_| "Binary or non UTF-8 file".to_string())
        };
        let name = r.repo.rel(path);
        self.open_compare(
            format!("− {name}"),
            text(&r.before)?,
            format!("+ {name}"),
            text(&r.after)?,
            None,
            w,
            cx,
        );
        Ok(())
    }
    pub(super) fn undo_task(
        &mut self,
        path: &Path,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        if !self.confirm_tool(format!(
            "{} {}",
            tr(
                "回滚文件（新增文件将被删除）",
                "Restore file (new files will be deleted)"
            ),
            path.display()
        )) {
            return Ok(());
        }
        let r = self.studio.state.review.as_mut().ok_or("No review")?;
        let changed = "File changed or unsupported. Collect again.";
        let change = r
            .files
            .iter()
            .find(|f| f.0.path == path)
            .ok_or(changed)?
            .0
            .change;
        if !matches!(change, Change::Modified | Change::Added | Change::Deleted)
            || self
                .docs
                .iter()
                .any(|d| d.dirty && d.path.as_deref() == Some(path))
        {
            return Err(changed.into());
        }
        for p in path.ancestors().take_while(|p| *p != r.repo.root) {
            if p.is_symlink() {
                return Err(changed.into());
            }
        }
        let current = match std::fs::read(path) {
            Ok(b) => Some(b),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(e.to_string()),
        };
        if current != r.repo.snapshot_file(&r.after, path)?
            || current.is_none() != (change == Change::Deleted)
        {
            return Err(changed.into());
        }
        if change == Change::Added {
            std::fs::remove_file(path).map_err(|e| e.to_string())?
        } else {
            let bytes = r.repo.snapshot_file(&r.before, path)?.ok_or(changed)?;
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir).map_err(|e| e.to_string())?
            }
            file::write(path, &bytes).map_err(|e| e.to_string())?;
        }
        r.files.retain(|f| f.0.path != path);
        self.check_open_docs(w, cx);
        self.refresh_tree(cx);
        self.scm_refresh(cx);
        Ok(())
    }
}
