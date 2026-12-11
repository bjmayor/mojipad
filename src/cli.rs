//! `mojipad project …`: the saved projects from the command line, for
//! scripts and AI agents. A running Mojipad picks the changes up the next
//! time its project switcher opens.

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use mojipad_core::projects::{self, ProjectList};
use mojipad_core::recent::RecentFiles;
use serde_json::json;

const HELP: &str = "\
mojipad project — saved projects (shown by Switch Project, ⌥⌘P)

  mojipad project list [--all] [--json]
      Saved projects. --all adds folders opened in Mojipad, Git repositories
      under the Git base folders and VS Code's Project Manager list, with
      how recently each was used (opened_rank, git_activity_days).
  mojipad project add <folder> [--name NAME] [--tag TAG]...
      Save a folder as a project (or rename / tag a saved one).
  mojipad project remove <name or folder>
  mojipad project add-git-base <folder>
      Every Git repository under the folder shows up as a project.
  mojipad project import-vscode
      Import VS Code's (Cursor's …) Project Manager list.
  mojipad project path
      Where the list is kept (JSON in Project Manager's format).
";

/// Run `mojipad project <args>`; the exit code.
pub fn project(args: &[String], data_dir: &Path) -> i32 {
    match run(args, data_dir) {
        Ok(out) => {
            if !out.is_empty() {
                println!("{out}");
            }
            0
        }
        Err(e) => {
            eprintln!("mojipad project: {e}");
            1
        }
    }
}

fn file(data_dir: &Path) -> PathBuf {
    data_dir.join("saved-projects.json")
}

fn run(args: &[String], data_dir: &Path) -> Result<String, String> {
    let home = dirs::home_dir();
    let home = home.as_deref();
    let file = file(data_dir);
    let cmd = args.first().map(String::as_str).unwrap_or("help");
    let rest = &args[args.len().min(1)..];
    let flag = |f: &str| rest.iter().any(|a| a == f);
    let positional: Vec<&String> = {
        let mut out = Vec::new();
        let mut i = 0;
        while i < rest.len() {
            if matches!(rest[i].as_str(), "--name" | "--tag") {
                i += 2;
                continue;
            }
            if !rest[i].starts_with("--") {
                out.push(&rest[i]);
            }
            i += 1;
        }
        out
    };
    let values = |f: &str| -> Vec<String> { rest.windows(2).filter(|w| w[0] == f).map(|w| w[1].clone()).collect() };
    let change = |changes: serde_json::Value| -> Result<String, String> {
        let list = ProjectList::load(&file)?;
        let (new, done) = projects::apply(&list, &changes, home)?;
        if new != list {
            new.save(&file)?;
        }
        Ok(if done.is_empty() { "No change.".into() } else { done.join("\n") })
    };
    match cmd {
        "list" | "ls" => {
            let list = ProjectList::load(&file)?;
            let entries = if flag("--all") {
                let history = RecentFiles::load_keeping(data_dir.join("projects.json"), 60).paths().to_vec();
                let bases: Vec<PathBuf> = list.git_base_folders.iter().map(|f| projects::expand(f, home)).collect();
                let git = projects::scan_git(&bases, list.git_max_depth, &AtomicBool::new(false));
                let vscode = home.map(projects::find_vscode).unwrap_or_default();
                projects::overview(&list, &history, &git, &vscode, home)
            } else {
                projects::overview(&list, &[], &[], &[], home)
            };
            if flag("--json") {
                return serde_json::to_string_pretty(&entries).map_err(|e| e.to_string());
            }
            if entries.is_empty() {
                return Ok("No saved projects. Add one with: mojipad project add <folder>".into());
            }
            let w = entries.iter().map(|e| e.name.chars().count()).max().unwrap_or(0);
            Ok(entries
                .iter()
                .map(|e| {
                    let mut line = format!("{:<w$}  {}", e.name, e.path);
                    for t in &e.tags {
                        line.push_str(&format!("  #{t}"));
                    }
                    if e.source != "saved" {
                        line.push_str(&format!("  [{}]", e.source));
                    }
                    if e.missing {
                        line.push_str("  (missing)");
                    }
                    line
                })
                .collect::<Vec<_>>()
                .join("\n"))
        }
        "add" => {
            let path = positional.first().ok_or("which folder? mojipad project add <folder>")?;
            let mut p = json!({ "path": path, "tags": values("--tag") });
            if let Some(n) = values("--name").pop() {
                p["name"] = json!(n);
            }
            change(json!({ "add": [p] }))
        }
        "remove" | "rm" => {
            let what = positional.first().ok_or("which project? mojipad project remove <name or folder>")?;
            change(json!({ "remove": [what] }))
        }
        "add-git-base" => {
            let path = positional.first().ok_or("which folder? mojipad project add-git-base <folder>")?;
            change(json!({ "add_git_base_folders": [path] }))
        }
        "import-vscode" => {
            let found = home.map(projects::find_vscode).unwrap_or_default();
            if found.is_empty() {
                return Err("found no Project Manager list from VS Code, Cursor or the like".into());
            }
            let mut list = ProjectList::load(&file)?;
            let (mut a, mut b) = (0, 0);
            for f in &found {
                let (x, y) = list.merge(f, home);
                a += x;
                b += y;
            }
            list.vscode_imported = true;
            list.save(&file)?;
            let apps: Vec<&str> = found.iter().map(|f| f.app.as_str()).collect();
            Ok(format!("Imported {a} projects and {b} Git base folders from {}.", apps.join(", ")))
        }
        "path" => Ok(file.display().to_string()),
        "help" | "--help" | "-h" => Ok(HELP.trim_end().into()),
        other => Err(format!("unknown command \"{other}\"\n\n{HELP}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn add_list_remove() {
        let d = std::env::temp_dir().join(format!("mojipad-cli-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("work/site")).unwrap();
        let site = d.join("work/site").to_string_lossy().into_owned();
        let data = d.join("data");
        let out = run(&s(&["add", &site, "--name", "Web site", "--tag", "web", "--tag", "work"]), &data).unwrap();
        assert!(out.starts_with("+ Web site"), "{out}");
        let list = run(&s(&["list"]), &data).unwrap();
        assert!(list.contains("Web site") && list.contains("#web  #work"), "{list}");
        let json: serde_json::Value = serde_json::from_str(&run(&s(&["list", "--json"]), &data).unwrap()).unwrap();
        assert_eq!(json[0]["name"], "Web site");
        assert_eq!(json[0]["source"], "saved");
        assert!(run(&s(&["add", &d.join("nope").to_string_lossy()]), &data).is_err());
        assert_eq!(run(&s(&["remove", "Web site"]), &data).unwrap().lines().count(), 1);
        assert!(run(&s(&["list"]), &data).unwrap().starts_with("No saved projects"));
        assert!(run(&s(&["bogus"]), &data).is_err());
        let _ = std::fs::remove_dir_all(&d);
    }
}
