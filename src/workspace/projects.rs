//! Saved projects, Project Manager style: save the open folder under a
//! name, edit the list as JSON, import VS Code's list.

use std::path::{Path, PathBuf};

use gpui_kit::component::{
    WindowExt as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Input, InputState},
    notification::Notification,
    v_flex,
};
use gpui_kit::*;
use mojipad_core::projects::{self, VsCodeProjects};

use super::Workspace;
use crate::i18n::tr;

/// A proposed project list: the file, its text before and after, and one
/// line per change.
pub(super) type ListChange = (std::path::PathBuf, String, String, Vec<String>);

impl Workspace {
    /// File → Save as Project…: name the open folder.
    pub(super) fn save_project_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(root) = self.sidebar.root.clone() else {
            self.notify_error(tr("先打开一个文件夹，才能把它存为项目。", "Open a folder first to save it as a project."), window, cx);
            return;
        };
        self.saved.borrow_mut().reload();
        let home = dirs::home_dir();
        let initial = self.saved.borrow().list.find(&root, home.as_deref()).map(|p| p.name.clone()).unwrap_or_else(|| root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default());
        self.name_project_dialog(root, initial, false, window, cx);
    }

    pub(super) fn name_project_dialog(&mut self, root: PathBuf, initial: String, rename: bool, window: &mut Window, cx: &mut Context<Self>) {
        let home = dirs::home_dir();
        let input = cx.new(|cx| {
            let mut st = InputState::new(window, cx);
            st.set_value(initial, window, cx);
            st
        });
        let view = cx.entity();
        let input2 = input.clone();
        let path = projects::tilde(&root, home.as_deref());
        window.open_dialog(cx, move |dialog, _, _| {
            let (v, i, root) = (view.clone(), input2.clone(), root.clone());
            dialog
                .title(if rename { tr("重命名项目", "Rename Project") } else { tr("存为项目", "Save as Project") })
                .child(v_flex().gap_2().child(div().text_sm().child(path.clone())).child(Input::new(&input2)))
                .footer(
                    h_flex()
                        .w_full()
                        .gap_2()
                        .justify_end()
                        .child(Button::new("project-cancel").label(tr("取消", "Cancel")).on_click(|_, window, cx| window.close_dialog(cx)))
                        .child(Button::new("project-ok").primary().label(tr("保存", "Save")).on_click(move |_, window, cx| {
                            let name = i.read(cx).value().trim().to_string();
                            if name.is_empty() {
                                return;
                            }
                            window.close_dialog(cx);
                            v.update(cx, |this, cx| this.save_project(&name, &root, window, cx));
                        })),
                )
        });
        input.update(cx, |i, cx| {
            i.focus(window, cx);
            i.select_all(window, cx);
        });
    }

    pub fn save_project(&mut self, name: &str, root: &Path, window: &mut Window, cx: &mut Context<Self>) {
        let home = dirs::home_dir();
        self.change_project(|list| list.save_project(name, root, home.as_deref()),
            format!("{}「{name}」", tr("已存为项目", "Saved as project ")), window, cx);
    }

    pub(super) fn remove_project_dialog(&self, root: PathBuf, name: String, window: &mut Window, cx: &mut Context<Self>) {
        let view = cx.entity();
        let path = projects::tilde(&root, dirs::home_dir().as_deref());
        window.open_dialog(cx, move |dialog, _, _| {
            let (view, root) = (view.clone(), root.clone());
            dialog
                .title(tr("从项目列表移除？", "Remove from project list?"))
                .child(v_flex().gap_2()
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(name.clone()))
                    .child(div().text_sm().child(path.clone()))
                    .child(tr("只移除列表中的项目，保留磁盘上的文件夹和文件。", "The folder and its files will stay on disk.")))
                .footer(h_flex().w_full().gap_2().justify_end()
                    .child(Button::new("project-cancel").label(tr("取消", "Cancel")).on_click(|_, window, cx| window.close_dialog(cx)))
                    .child(Button::new("project-remove").danger().label(tr("从列表移除", "Remove from List")).on_click(move |_, window, cx| {
                        window.close_dialog(cx);
                        view.update(cx, |this, cx| {
                            this.change_project(|list| list.remove_project(&root, dirs::home_dir().as_deref()),
                                tr("已从项目列表移除", "Removed from project list").to_string(), window, cx);
                        });
                    })))
        });
    }

    fn project_in_use(&self, root: &Path, cx: &App) -> bool {
        self.sidebar.root.as_ref().is_some_and(|p| p.starts_with(root))
            || self.docs.iter().any(|d| d.path.as_ref().is_some_and(|p| p.starts_with(root)))
            || self.terms.views.iter().any(|v| {
                let session = &v.read(cx).session;
                session.cwd.as_ref().is_some_and(|p| p.starts_with(root)) && session.shared.exit().is_none()
            })
            || self.has_parked_terminal(root, cx)
    }

    fn check_trash_project(&self, root: &Path, cx: &Context<Self>) -> Result<(), String> {
        use mojipad_core::file::canonical;
        let home = dirs::home_dir();
        let data = canonical(&self.data_dir);
        if !root.is_absolute() || root.parent().is_none() || !root.is_dir() || root.is_symlink() || canonical(root) != root
            || home.as_ref().is_some_and(|h| canonical(h).starts_with(root))
            || data.starts_with(root) || root.starts_with(&data)
        {
            return Err(tr("无法删除此目录，请检查项目路径。", "Cannot delete this directory. Check the project path.").into());
        }
        if self.project_in_use(root, cx) || crate::windows::workspaces(cx).into_iter()
            .any(|v| v.entity_id() != cx.entity_id() && v.read(cx).project_in_use(root, cx))
        {
            return Err(tr("请先关闭该项目及其中打开的文件和终端。", "Close the project, its open files and terminals first.").into());
        }
        let saved = self.saved.borrow();
        if let Some(error) = &saved.error {
            return Err(error.clone());
        }
        let expand = |p: &str| projects::expand(p, home.as_deref());
        if saved.list.git_base_folders.iter().any(|p| canonical(&expand(p)).starts_with(root))
            || saved.list.projects.iter().any(|p| {
                let original = expand(&p.root_path);
                let resolved = canonical(&original);
                resolved.starts_with(root) && (resolved != root || original.is_symlink())
            })
        {
            return Err(tr("该目录涉及其他项目、符号链接或 Git 扫描根目录，请检查项目列表。",
                "Check the project list for nested projects, symlinks or Git scan roots.").into());
        }
        if root.join(".git").is_file() || root.join(".git/worktrees").is_dir() {
            return Err(tr("该项目关联 Git 工作树或子模块，请先在 Git 中处理关联。", "Manage linked worktrees or submodules in Git first.").into());
        }
        Ok(())
    }

    pub(super) fn trash_project_dialog(&self, root: PathBuf, name: String, window: &mut Window, cx: &mut Context<Self>) {
        self.saved.borrow_mut().reload();
        if let Err(e) = self.check_trash_project(&root, cx) {
            self.notify_error(e, window, cx);
            return;
        }
        let Some(folder) = root.file_name().and_then(|s| s.to_str()).map(str::to_owned) else {
            self.notify_error(tr("无法确认文件夹名。", "Cannot confirm this folder name."), window, cx);
            return;
        };
        let input = cx.new(|cx| InputState::new(window, cx));
        let field = input.clone();
        let view = cx.entity();
        window.open_dialog(cx, move |dialog, _, _| {
            let (view, root, input, expected) = (view.clone(), root.clone(), field.clone(), folder.clone());
            dialog.title(tr("删除项目文件夹？", "Delete project folder?"))
                .child(v_flex().gap_2()
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(name.clone()))
                    .child(div().text_sm().child(root.display().to_string()))
                    .child(tr("整个文件夹将移到系统废纸篓，包括未提交的修改和隐藏文件。项目也会从列表移除。",
                        "The entire folder, including uncommitted changes and hidden files, will move to the Trash. The project will also leave the list."))
                    .child(format!("{}「{folder}」", tr("请输入文件夹名确认", "Confirm by typing ")))
                    .child(Input::new(&field)))
                .footer(h_flex().w_full().gap_2().justify_end()
                    .child(Button::new("project-trash-cancel").label(tr("取消", "Cancel")).on_click(|_, window, cx| window.close_dialog(cx)))
                    .child(Button::new("project-trash").danger().label(tr("移到废纸篓", "Move to Trash")).on_click(move |_, window, cx| {
                        if input.read(cx).value().as_ref() != expected.as_str() {
                            window.push_notification(Notification::warning(tr("文件夹名不匹配。", "Folder name does not match.")), cx);
                            return;
                        }
                        window.close_dialog(cx);
                        view.update(cx, |this, cx| this.trash_project(&root, window, cx));
                    })))
        });
        input.update(cx, |i, cx| i.focus(window, cx));
    }

    fn trash_project(&mut self, root: &Path, window: &mut Window, cx: &mut Context<Self>) {
        self.saved.borrow_mut().reload();
        if let Err(e) = self.check_trash_project(root, cx) {
            self.notify_error(e, window, cx);
            return;
        }
        // Resolve aliases before the folder disappears. Commit the list only after Trash succeeds.
        let mut next = self.saved.borrow().list.clone();
        next.remove_project(root, dirs::home_dir().as_deref());
        if let Err(e) = mojipad_core::fileops::trash(root) {
            self.notify_error(e, window, cx);
            return;
        }
        let result = {
            let mut saved = self.saved.borrow_mut();
            saved.git.retain(|p| !p.starts_with(root));
            saved.list = next;
            saved.save()
        };
        self.refresh_project_views(cx);
        self.refresh_tree(cx);
        match result {
            Ok(()) => window.push_notification(Notification::success(tr("项目文件夹已移到废纸篓", "Project folder moved to Trash")), cx),
            Err(e) => self.notify_error(format!("{}{e}", tr("文件夹已移到废纸篓，但列表保存失败。", "Folder moved to Trash, but saving the list failed. ")), window, cx),
        }
    }

    fn change_project(&mut self, edit: impl FnOnce(&mut projects::ProjectList), message: String, window: &mut Window, cx: &mut Context<Self>) {
        let result = {
            let mut saved = self.saved.borrow_mut();
            saved.reload();
            if let Some(error) = &saved.error {
                Err(error.clone())
            } else {
                let previous = saved.list.clone();
                edit(&mut saved.list);
                saved.save().inspect_err(|_| saved.list = previous)
            }
        };
        match result {
            Ok(()) => {
                self.refresh_project_views(cx);
                window.push_notification(Notification::success(message), cx);
            }
            Err(e) => self.notify_error(e, window, cx),
        }
    }

    /// File → Edit Project List: the JSON, in the editor.
    pub(super) fn edit_projects(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let file = {
            let mut s = self.saved.borrow_mut();
            s.reload();
            if !s.exists()
                && let Err(e) = s.save()
            {
                drop(s);
                self.notify_error(e, window, cx);
                return;
            }
            s.file.clone()
        };
        self.open_path(file, window, cx);
    }

    /// File → Import Projects from VS Code.
    pub(super) fn import_vscode_projects(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let found = dirs::home_dir().map(|h| projects::find_vscode(&h)).unwrap_or_default();
        if found.is_empty() {
            window.push_notification(
                Notification::info(tr("没找到 VS Code（或 Cursor 等）的 Project Manager 项目列表。", "Found no Project Manager list from VS Code (or Cursor and the like).")),
                cx,
            );
            return;
        }
        self.import_projects(&found, true, window, cx);
    }

    /// The open list (label, detail), for tests.
    pub fn quick_rows(&self) -> Vec<(String, String)> {
        self.quick_visible_rows()
    }

    pub fn close_folder_for_test(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_folder(window, cx);
    }

    /// The first time the switcher opens: VS Code's list, if there is one.
    pub(super) fn import_vscode_projects_once(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !crate::windows::managed(cx) {
            return;
        }
        {
            let mut s = self.saved.borrow_mut();
            s.reload();
            if s.list.vscode_imported {
                return;
            }
        }
        let found = dirs::home_dir().map(|h| projects::find_vscode(&h)).unwrap_or_default();
        self.import_projects(&found, false, window, cx);
    }

    /// Merge `found` into the saved list and say what came in.
    pub fn import_projects(&mut self, found: &[VsCodeProjects], always_tell: bool, window: &mut Window, cx: &mut Context<Self>) {
        let home = dirs::home_dir();
        let (mut added, mut folders) = (0, 0);
        let r = {
            let mut s = self.saved.borrow_mut();
            s.reload();
            for f in found {
                let (a, b) = s.list.merge(f, home.as_deref());
                added += a;
                folders += b;
            }
            s.list.vscode_imported = true;
            // Written even when empty: the import happens once.
            s.save()
        };
        if let Err(e) = r {
            self.notify_error(e, window, cx);
            return;
        }
        let apps: Vec<&str> = found.iter().map(|f| f.app.as_str()).collect();
        let msg = if added + folders == 0 {
            if !always_tell {
                return;
            }
            tr("VS Code 里的项目都已经导入过了。", "Every project from VS Code is here already.").to_string()
        } else if crate::i18n::is_zh() {
            format!("从 {} 导入了 {added} 个项目{}。", apps.join("、"), if folders > 0 { format!("、{folders} 个 Git 项目目录") } else { String::new() })
        } else {
            format!("Imported {added} projects{} from {}.", if folders > 0 { format!(" and {folders} Git base folders") } else { String::new() }, apps.join(", "))
        };
        window.push_notification(Notification::success(msg), cx);
        if self.quick.open && self.quick.projects {
            self.open_project_switcher(window, cx);
        }
    }

    // ---------------------------------------------------------------------
    // The AI chat's Mojipad tools.

    /// `list_projects`: what's saved, opened, found and in VS Code.
    pub(super) fn ai_list_projects(&mut self, cx: &mut Context<Self>) -> Task<Result<String, String>> {
        let (list, git_known) = {
            let mut s = self.saved.borrow_mut();
            s.reload();
            (s.list.clone(), s.git_at.map(|_| s.git.clone()))
        };
        let history = self.projects.borrow().paths().to_vec();
        // Not in tests: they mustn't depend on the computer's VS Code.
        let with_vscode = crate::windows::managed(cx);
        cx.background_executor().spawn(async move {
            let home = dirs::home_dir();
            let home = home.as_deref();
            let git = git_known.unwrap_or_else(|| {
                let bases: Vec<std::path::PathBuf> = list.git_base_folders.iter().map(|f| projects::expand(f, home)).collect();
                projects::scan_git(&bases, list.git_max_depth, &std::sync::atomic::AtomicBool::new(false))
            });
            let vscode = if with_vscode { home.map(projects::find_vscode).unwrap_or_default() } else { Vec::new() };
            let entries = projects::overview(&list, &history, &git, &vscode, home);
            serde_json::to_string(&serde_json::json!({ "projects": entries, "git_base_folders": list.git_base_folders })).map_err(|e| e.to_string())
        })
    }

    /// `update_projects`: the list file before and after (for the user to
    /// review), and what changes; None when nothing would.
    pub(super) fn ai_project_changes(&mut self, input: &serde_json::Value) -> Result<Option<ListChange>, String> {
        let mut s = self.saved.borrow_mut();
        s.reload();
        if let Some(e) = &s.error {
            return Err(format!("the project list file can't be read ({e}); ask the user to fix it (File → Projects → Edit Project List)"));
        }
        let home = dirs::home_dir();
        let (new, lines) = projects::apply(&s.list, input, home.as_deref())?;
        if new == s.list {
            return Ok(None);
        }
        let old = std::fs::read_to_string(&s.file).unwrap_or_default();
        let text = serde_json::to_string_pretty(&new).map_err(|e| e.to_string())?;
        Ok(Some((s.file.clone(), old, text, lines)))
    }

    /// `open_project`: by saved name or folder.
    pub(super) fn ai_open_project(&mut self, input: &serde_json::Value, window: &mut Window, cx: &mut Context<Self>) -> Result<String, String> {
        let want = input["project"].as_str().ok_or("project is required")?.trim().to_string();
        let home = dirs::home_dir();
        self.saved.borrow_mut().reload();
        let dir = {
            let s = self.saved.borrow();
            let named: Vec<&projects::Project> = s.list.projects.iter().filter(|p| p.name == want).collect();
            match named.as_slice() {
                [p] => projects::expand(&p.root_path, home.as_deref()),
                [] => projects::expand(&want, home.as_deref()),
                _ => return Err(format!("several saved projects are named \"{want}\"; give the path")),
            }
        };
        if !dir.is_dir() {
            return Err(format!("no saved project is named \"{want}\", and it isn't a folder"));
        }
        let shown = projects::tilde(&dir, home.as_deref());
        self.open_folder(dir, window, cx);
        Ok(format!("Opened {shown} in Mojipad."))
    }
}

