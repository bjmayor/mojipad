//! Saved projects, Project Manager style: save the open folder under a
//! name, edit the list as JSON, import VS Code's list.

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
                .title(tr("存为项目", "Save as Project"))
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
        input.update(cx, |i, cx| i.focus(window, cx));
    }

    pub fn save_project(&mut self, name: &str, root: &std::path::Path, window: &mut Window, cx: &mut Context<Self>) {
        let home = dirs::home_dir();
        let r = {
            let mut s = self.saved.borrow_mut();
            s.reload();
            s.list.save_project(name, root, home.as_deref());
            s.save()
        };
        match r {
            Ok(()) => window.push_notification(Notification::success(format!("{}「{name}」", tr("已存为项目", "Saved as project "))), cx),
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

    /// The first time the switcher opens: VS Code's list, if there is one.
    pub(super) fn import_vscode_projects_once(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !crate::windows::managed(cx) || self.saved.borrow().exists() {
            return;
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
}
