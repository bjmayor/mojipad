//! Saved projects, the way VS Code's Project Manager keeps them: a list of
//! named folders with tags, plus base folders whose Git repositories count
//! as projects too. Stored as JSON the user may edit; VS Code's list can be
//! imported.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Project {
    pub name: String,
    /// The folder; "~" or "$home" stand for the home folder.
    #[serde(rename = "rootPath")]
    pub root_path: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    #[serde(default = "yes")]
    pub enabled: bool,
}

fn yes() -> bool {
    true
}

fn default_depth() -> usize {
    4
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct ProjectList {
    #[serde(default)]
    pub projects: Vec<Project>,
    /// Every Git repository under these folders is a project too.
    #[serde(default, rename = "gitBaseFolders")]
    pub git_base_folders: Vec<String>,
    /// How deep to look for repositories under a base folder.
    #[serde(default = "default_depth", rename = "gitMaxDepth")]
    pub git_max_depth: usize,
}

impl Default for ProjectList {
    fn default() -> Self {
        ProjectList { projects: Vec::new(), git_base_folders: Vec::new(), git_max_depth: default_depth() }
    }
}

impl ProjectList {
    /// Read `file`; a missing file is an empty list, a broken one an error.
    pub fn load(file: &Path) -> Result<ProjectList, String> {
        match fs::read(file) {
            Ok(b) if b.iter().all(u8::is_ascii_whitespace) => Ok(ProjectList::default()),
            Ok(b) => serde_json::from_slice(&b).map_err(|e| e.to_string()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(ProjectList::default()),
            Err(e) => Err(e.to_string()),
        }
    }

    pub fn save(&self, file: &Path) -> Result<(), String> {
        if let Some(d) = file.parent() {
            fs::create_dir_all(d).map_err(|e| e.to_string())?;
        }
        let json = serde_json::to_vec_pretty(self).map_err(|e| e.to_string())?;
        crate::file::write(file, &json).map(|_| ()).map_err(|e| e.to_string())
    }

    /// The saved project for `dir`, if any.
    pub fn find(&self, dir: &Path, home: Option<&Path>) -> Option<&Project> {
        self.projects.iter().find(|p| same_dir(&expand(&p.root_path, home), dir))
    }

    /// Save `dir` as `name` (renaming it if it's saved already).
    pub fn save_project(&mut self, name: &str, dir: &Path, home: Option<&Path>) {
        let name = name.trim().to_string();
        if let Some(p) = self.projects.iter_mut().find(|p| same_dir(&expand(&p.root_path, home), dir)) {
            p.name = name;
            p.enabled = true;
            return;
        }
        self.projects.push(Project { name, root_path: dir.to_string_lossy().into_owned(), tags: Vec::new(), enabled: true });
    }

    /// Add what VS Code has that this list hasn't: (projects, base folders) added.
    pub fn merge(&mut self, other: &VsCodeProjects, home: Option<&Path>) -> (usize, usize) {
        let mut added = 0;
        for p in &other.projects {
            let root = expand(&p.root_path, home);
            if self.projects.iter().any(|q| same_dir(&expand(&q.root_path, home), &root)) {
                continue;
            }
            self.projects.push(p.clone());
            added += 1;
        }
        let mut folders = 0;
        for f in &other.git_base_folders {
            let root = expand(f, home);
            if self.git_base_folders.iter().any(|g| same_dir(&expand(g, home), &root)) {
                continue;
            }
            self.git_base_folders.push(f.clone());
            folders += 1;
        }
        if let Some(d) = other.git_max_depth
            && folders > 0
        {
            self.git_max_depth = self.git_max_depth.max(d);
        }
        (added, folders)
    }
}

fn same_dir(a: &Path, b: &Path) -> bool {
    a == b || crate::file::canonical(a) == crate::file::canonical(b)
}

/// "~/x", "$home/x" → the home folder joined with x.
pub fn expand(path: &str, home: Option<&Path>) -> PathBuf {
    let path = path.trim();
    for prefix in ["~", "$home", "$HOME"] {
        if let Some(rest) = path.strip_prefix(prefix)
            && (rest.is_empty() || rest.starts_with('/') || rest.starts_with('\\'))
            && let Some(h) = home
        {
            let rest = rest.trim_start_matches(['/', '\\']);
            return if rest.is_empty() { h.to_path_buf() } else { h.join(rest) };
        }
    }
    PathBuf::from(path)
}

/// The home folder written as "~".
pub fn tilde(p: &Path, home: Option<&Path>) -> String {
    match home.and_then(|h| p.strip_prefix(h).ok()) {
        Some(rel) if rel.as_os_str().is_empty() => "~".into(),
        Some(rel) => format!("~/{}", rel.to_string_lossy().replace('\\', "/")),
        None => p.display().to_string(),
    }
}

/// What one VS Code (or Cursor …) install's Project Manager has.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct VsCodeProjects {
    /// "VS Code", "Cursor" …
    pub app: String,
    pub projects: Vec<Project>,
    pub git_base_folders: Vec<String>,
    pub git_max_depth: Option<usize>,
}

/// The editors whose Project Manager lists are looked for.
const APPS: [(&str, &str); 6] =
    [("Code", "VS Code"), ("Code - Insiders", "VS Code Insiders"), ("Cursor", "Cursor"), ("VSCodium", "VSCodium"), ("Windsurf", "Windsurf"), ("Trae", "Trae")];

/// Each editor's "User" settings folder.
fn user_dirs(home: &Path) -> Vec<(String, PathBuf)> {
    let base = if cfg!(target_os = "macos") {
        home.join("Library/Application Support")
    } else if cfg!(windows) {
        std::env::var_os("APPDATA").map_or_else(|| home.join("AppData/Roaming"), PathBuf::from)
    } else {
        std::env::var_os("XDG_CONFIG_HOME").map_or_else(|| home.join(".config"), PathBuf::from)
    };
    APPS.iter().map(|(dir, name)| (name.to_string(), base.join(dir).join("User"))).collect()
}

/// Project Manager lists found on this computer.
pub fn find_vscode(home: &Path) -> Vec<VsCodeProjects> {
    user_dirs(home).into_iter().filter_map(|(app, user)| read_vscode(&app, &user)).collect()
}

/// One editor's list: `user` is its "User" folder (settings.json and
/// globalStorage/alefragnani.project-manager/projects.json).
pub fn read_vscode(app: &str, user: &Path) -> Option<VsCodeProjects> {
    let list = user.join("globalStorage/alefragnani.project-manager/projects.json");
    let projects: Vec<Project> = fs::read(&list).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    let settings = fs::read_to_string(user.join("settings.json")).unwrap_or_default();
    let git_base_folders = setting_strings(&settings, "projectManager.git.baseFolders");
    let git_max_depth = setting_number(&settings, "projectManager.git.maxDepthRecursion");
    if projects.is_empty() && git_base_folders.is_empty() {
        return None;
    }
    Some(VsCodeProjects { app: app.into(), projects, git_base_folders, git_max_depth })
}

/// `"key": ["a", "b"]` in a settings file (JSON with comments).
fn setting_strings(settings: &str, key: &str) -> Vec<String> {
    let re = regex::Regex::new(&format!(r#""{}"\s*:\s*\[([^\]]*)\]"#, regex::escape(key))).unwrap();
    let Some(c) = re.captures(settings) else { return Vec::new() };
    let item = regex::Regex::new(r#""((?:[^"\\]|\\.)*)""#).unwrap();
    item.captures_iter(&c[1]).filter_map(|m| serde_json::from_str::<String>(&format!("\"{}\"", &m[1])).ok()).collect()
}

fn setting_number(settings: &str, key: &str) -> Option<usize> {
    let re = regex::Regex::new(&format!(r#""{}"\s*:\s*(\d+)"#, regex::escape(key))).unwrap();
    re.captures(settings).and_then(|c| c[1].parse().ok())
}

/// Folders skipped when looking for repositories.
const SKIP: [&str; 6] = ["node_modules", "vendor", "target", "dist", "build", "Pods"];

/// Git repositories under `bases`, at most `depth` levels down (a
/// repository's own subfolders aren't searched).
pub fn scan_git(bases: &[PathBuf], depth: usize, cancel: &AtomicBool) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for b in bases {
        walk(b, depth, cancel, &mut out);
    }
    out.sort_by_key(|p| p.file_name().map(|n| n.to_string_lossy().to_lowercase()));
    out.dedup();
    out
}

fn walk(dir: &Path, depth: usize, cancel: &AtomicBool, out: &mut Vec<PathBuf>) {
    if cancel.load(Ordering::Relaxed) {
        return;
    }
    if dir.join(".git").exists() {
        out.push(dir.to_path_buf());
        return;
    }
    if depth == 0 {
        return;
    }
    let Ok(rd) = fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let name = e.file_name();
        let name = name.to_string_lossy();
        if name.starts_with('.') || SKIP.contains(&name.as_ref()) {
            continue;
        }
        // Not through symlinks (loops).
        if e.file_type().is_ok_and(|t| t.is_dir()) {
            walk(&e.path(), depth - 1, cancel, out);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("mojipad-projects-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn home_in_paths() {
        let h = Path::new("/home/u");
        assert_eq!(expand("~/code/a", Some(h)), Path::new("/home/u/code/a"));
        assert_eq!(expand("$home/code", Some(h)), Path::new("/home/u/code"));
        assert_eq!(expand("~", Some(h)), Path::new("/home/u"));
        assert_eq!(expand("~other/x", Some(h)), Path::new("~other/x"));
        assert_eq!(expand("/srv/x", Some(h)), Path::new("/srv/x"));
        assert_eq!(tilde(Path::new("/home/u/code/a"), Some(h)), "~/code/a");
        assert_eq!(tilde(Path::new("/srv/x"), Some(h)), "/srv/x");
    }

    #[test]
    fn imports_vscode_project_manager() {
        let d = scratch("vscode");
        let user = d.join("Code/User");
        let store = user.join("globalStorage/alefragnani.project-manager");
        fs::create_dir_all(&store).unwrap();
        fs::write(
            store.join("projects.json"),
            r#"[{"name":"go/api","rootPath":"$home/src/api","paths":[],"tags":["work"],"enabled":true,"profile":""},
                {"name":"site","rootPath":"/srv/site","paths":[],"tags":[],"enabled":false}]"#,
        )
        .unwrap();
        fs::write(
            user.join("settings.json"),
            "{\n  // comments are fine\n  \"projectManager.git.baseFolders\": [\n    \"~/src\", \"/opt/re\\\"pos\",\n  ],\n  \"projectManager.git.maxDepthRecursion\": 6,\n}\n",
        )
        .unwrap();
        let v = read_vscode("VS Code", &user).unwrap();
        assert_eq!(v.projects.len(), 2);
        assert_eq!(v.projects[0].tags, ["work"]);
        assert!(!v.projects[1].enabled);
        assert_eq!(v.git_base_folders, ["~/src", "/opt/re\"pos"]);
        assert_eq!(v.git_max_depth, Some(6));
        assert!(read_vscode("Cursor", &d.join("Cursor/User")).is_none());

        // Merging twice adds nothing the second time; one already saved by path.
        let home = Path::new("/home/u");
        let mut list = ProjectList::default();
        list.save_project("API", Path::new("/home/u/src/api"), Some(home));
        assert_eq!(list.merge(&v, Some(home)), (1, 2));
        assert_eq!(list.merge(&v, Some(home)), (0, 0));
        assert_eq!(list.projects.len(), 2);
        assert_eq!(list.projects[0].name, "API", "the user's own name is kept");
        assert_eq!(list.git_max_depth, 6);

        // Round trip through the file, in VS Code's field names.
        let file = d.join("data/saved-projects.json");
        list.save(&file).unwrap();
        let text = fs::read_to_string(&file).unwrap();
        assert!(text.contains("\"rootPath\"") && text.contains("\"gitBaseFolders\""), "{text}");
        assert_eq!(ProjectList::load(&file).unwrap(), list);
        assert_eq!(ProjectList::load(&d.join("none.json")).unwrap(), ProjectList::default());
        fs::write(&file, "{ broken").unwrap();
        assert!(ProjectList::load(&file).is_err());
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn saving_renames_an_existing_project() {
        let mut list = ProjectList::default();
        list.save_project("a", Path::new("/x/a"), None);
        list.save_project(" Alpha ", Path::new("/x/a"), None);
        assert_eq!(list.projects.len(), 1);
        assert_eq!(list.projects[0].name, "Alpha");
        assert!(list.find(Path::new("/x/a"), None).is_some());
    }

    #[test]
    fn finds_git_repositories() {
        let d = scratch("git");
        for p in ["a/.git", "group/b/.git", "group/b/sub/c/.git", "deep/1/2/3/4/5/.git", "node_modules/x/.git", ".hidden/y/.git"] {
            fs::create_dir_all(d.join(p)).unwrap();
        }
        fs::create_dir_all(d.join("wt")).unwrap();
        fs::write(d.join("wt/.git"), "gitdir: elsewhere\n").unwrap();
        let found = scan_git(std::slice::from_ref(&d), 4, &AtomicBool::new(false));
        let names: Vec<_> = found.iter().map(|p| p.strip_prefix(&d).unwrap().to_string_lossy().replace('\\', "/")).collect();
        assert_eq!(names, ["a", "group/b", "wt"]);
        let _ = fs::remove_dir_all(&d);
    }
}
