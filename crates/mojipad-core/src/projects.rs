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
    /// Folders removed from the picker must not reappear via history or Git discovery.
    #[serde(default, rename = "excludedFolders", skip_serializing_if = "Vec::is_empty")]
    pub excluded_folders: Vec<String>,
    /// Every Git repository under these folders is a project too.
    #[serde(default, rename = "gitBaseFolders")]
    pub git_base_folders: Vec<String>,
    /// How deep to look for repositories under a base folder.
    #[serde(default = "default_depth", rename = "gitMaxDepth")]
    pub git_max_depth: usize,
    /// VS Code's list was imported (automatically only once).
    #[serde(default, rename = "importedFromVSCode", skip_serializing_if = "std::ops::Not::not")]
    pub vscode_imported: bool,
}

impl Default for ProjectList {
    fn default() -> Self {
        ProjectList { projects: Vec::new(), excluded_folders: Vec::new(), git_base_folders: Vec::new(), git_max_depth: default_depth(), vscode_imported: false }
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

    pub fn excluded_paths(&self, home: Option<&Path>) -> impl Iterator<Item = PathBuf> {
        self.excluded_folders.iter().map(move |p| crate::file::canonical(&expand(p, home)))
    }

    /// Remove the exact folder, including aliases, without touching its contents.
    pub fn remove_project(&mut self, dir: &Path, home: Option<&Path>) {
        self.projects.retain(|p| !same_dir(&expand(&p.root_path, home), dir));
        if !self.excluded_folders.iter().any(|p| same_dir(&expand(p, home), dir)) {
            self.excluded_folders.push(tilde(dir, home));
        }
    }

    fn include_folder(&mut self, dir: &Path, home: Option<&Path>) {
        self.excluded_folders.retain(|p| !same_dir(&expand(p, home), dir));
    }

    /// Save `dir` as `name` (renaming it if it's saved already).
    pub fn save_project(&mut self, name: &str, dir: &Path, home: Option<&Path>) {
        self.include_folder(dir, home);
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
            self.include_folder(&root, home);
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

/// One project or candidate, as the AI and `mojipad project list --json`
/// see it.
#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Entry {
    pub name: String,
    pub path: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    /// "saved", "opened" (in Mojipad before), "git" (under a base folder)
    /// or "vscode" (in VS Code's list, not imported).
    pub source: &'static str,
    /// 1 = the folder opened most recently in Mojipad.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub opened_rank: Option<usize>,
    /// Days since the last commit / checkout / pull.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub git_activity_days: Option<u64>,
    /// From the files at the top of the folder (go.mod → Go …).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub languages: Vec<&'static str>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub disabled: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub missing: bool,
}

/// Everything known about projects: saved ones first, then folders opened
/// in Mojipad, Git repositories found and VS Code's list (each folder once).
pub fn overview(list: &ProjectList, history: &[PathBuf], git: &[PathBuf], vscode: &[VsCodeProjects], home: Option<&Path>) -> Vec<Entry> {
    let now = std::time::SystemTime::now();
    let history: Vec<PathBuf> = history.iter().map(|p| crate::file::canonical(p)).collect();
    let excluded: Vec<_> = list.excluded_paths(home).collect();
    let mut seen: Vec<PathBuf> = Vec::new();
    let mut out = Vec::new();
    let mut push = |name: String, dir: PathBuf, tags: Vec<String>, source: &'static str, disabled: bool| {
        let dir = crate::file::canonical(&dir);
        if seen.contains(&dir) || (source != "saved" && excluded.contains(&dir)) {
            return;
        }
        let missing = !dir.is_dir();
        out.push(Entry {
            name,
            path: tilde(&dir, home),
            tags,
            source,
            opened_rank: history.iter().position(|h| *h == dir).map(|i| i + 1),
            git_activity_days: if missing { None } else { git_activity_days(&dir, now) },
            languages: if missing { Vec::new() } else { languages(&dir) },
            disabled,
            missing,
        });
        seen.push(dir);
    };
    for p in &list.projects {
        push(p.name.clone(), expand(&p.root_path, home), p.tags.clone(), "saved", !p.enabled);
    }
    for d in &history {
        push(folder_name(d), d.clone(), Vec::new(), "opened", false);
    }
    for d in git {
        push(folder_name(d), d.clone(), Vec::new(), "git", false);
    }
    for v in vscode {
        for p in &v.projects {
            push(p.name.clone(), expand(&p.root_path, home), p.tags.clone(), "vscode", !p.enabled);
        }
    }
    out
}

fn folder_name(d: &Path) -> String {
    d.file_name().map_or_else(|| d.display().to_string(), |n| n.to_string_lossy().into_owned())
}

/// What a project is written in, from the files at its top.
pub fn languages(dir: &Path) -> Vec<&'static str> {
    const MARKERS: [(&str, &str); 18] = [
        ("Cargo.toml", "Rust"),
        ("go.mod", "Go"),
        ("package.json", "JavaScript/TypeScript"),
        ("tsconfig.json", "JavaScript/TypeScript"),
        ("composer.json", "PHP"),
        ("pyproject.toml", "Python"),
        ("requirements.txt", "Python"),
        ("setup.py", "Python"),
        ("pubspec.yaml", "Dart/Flutter"),
        ("pom.xml", "Java"),
        ("build.gradle", "Java/Kotlin"),
        ("build.gradle.kts", "Kotlin"),
        ("Package.swift", "Swift"),
        ("Gemfile", "Ruby"),
        ("CMakeLists.txt", "C/C++"),
        ("mix.exs", "Elixir"),
        ("deno.json", "JavaScript/TypeScript"),
        ("project.godot", "Godot"),
    ];
    fn add(out: &mut Vec<&'static str>, l: &'static str) {
        if !out.contains(&l) {
            out.push(l);
        }
    }
    let mut out: Vec<&'static str> = Vec::new();
    for (f, l) in MARKERS {
        if dir.join(f).exists() {
            add(&mut out, l);
        }
    }
    let marked = !out.is_empty();
    if let Ok(rd) = fs::read_dir(dir) {
        for e in rd.flatten().take(400) {
            let n = e.file_name().to_string_lossy().to_lowercase();
            if n.ends_with(".xcodeproj") || n.ends_with(".xcworkspace") {
                add(&mut out, "Swift/Objective-C");
            } else if n.ends_with(".csproj") || n.ends_with(".sln") {
                add(&mut out, "C#");
            } else if n.ends_with(".php") && !marked {
                add(&mut out, "PHP");
            }
        }
    }
    out
}

/// Days since the repository last moved (its reflog changed), if it is one.
pub fn git_activity_days(dir: &Path, now: std::time::SystemTime) -> Option<u64> {
    let git = dir.join(".git");
    let t = [git.join("logs/HEAD"), git.join("HEAD")].iter().find_map(|f| fs::metadata(f).and_then(|m| m.modified()).ok())?;
    Some(now.duration_since(t).map_or(0, |d| d.as_secs() / 86_400))
}

/// Changes asked for by the AI or the command line:
/// `{"add": [{"name", "path", "tags"}], "remove": ["name or path"],
///   "add_git_base_folders": ["~/code"]}`.
/// Returns the new list and one line per change.
pub fn apply(list: &ProjectList, changes: &serde_json::Value, home: Option<&Path>) -> Result<(ProjectList, Vec<String>), String> {
    let mut list = list.clone();
    let mut done = Vec::new();
    let strs = |v: &serde_json::Value| -> Vec<String> { v.as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default() };
    for r in strs(&changes["remove"]) {
        let by_path = crate::file::canonical(&expand(&r, home));
        let hits: Vec<usize> = list
            .projects
            .iter()
            .enumerate()
            .filter(|(_, p)| p.name == r || same_dir(&expand(&p.root_path, home), &by_path))
            .map(|(i, _)| i)
            .collect();
        match hits.len() {
            0 => return Err(format!("no saved project is named or at \"{r}\"")),
            1 => {
                let p = &list.projects[hits[0]];
                let dir = expand(&p.root_path, home);
                done.push(format!("- {} ({})", p.name, p.root_path));
                list.remove_project(&dir, home);
            }
            n => return Err(format!("{n} saved projects are named \"{r}\"; remove by path instead")),
        }
    }
    if let Some(adds) = changes["add"].as_array() {
        for a in adds {
            let path = a["path"].as_str().ok_or("each project to add needs a path")?;
            let dir = expand(path, home);
            if !dir.is_dir() {
                return Err(format!("{path} is not a folder"));
            }
            let dir = crate::file::canonical(&dir);
            list.include_folder(&dir, home);
            let given = a["name"].as_str().map(str::trim).filter(|n| !n.is_empty()).map(str::to_string);
            let tags = strs(&a["tags"]);
            match list.projects.iter_mut().find(|p| same_dir(&expand(&p.root_path, home), &dir)) {
                Some(p) => {
                    if let Some(n) = given {
                        p.name = n;
                    }
                    let name = p.name.clone();
                    p.enabled = true;
                    for t in tags {
                        if !p.tags.contains(&t) {
                            p.tags.push(t);
                        }
                    }
                    done.push(format!("~ {name} ({})", tilde(&dir, home)));
                }
                None => {
                    let name = given.unwrap_or_else(|| folder_name(&dir));
                    list.projects.push(Project { name: name.clone(), root_path: dir.to_string_lossy().into_owned(), tags, enabled: true });
                    done.push(format!("+ {name} ({})", tilde(&dir, home)));
                }
            }
        }
    }
    for f in strs(&changes["add_git_base_folders"]) {
        let dir = expand(&f, home);
        if !dir.is_dir() {
            return Err(format!("{f} is not a folder"));
        }
        if !list.git_base_folders.iter().any(|g| same_dir(&expand(g, home), &dir)) {
            list.git_base_folders.push(f.clone());
            done.push(format!("+ Git base folder {f}"));
        }
    }
    Ok((list, done))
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
    fn overview_and_changes() {
        let d = scratch("apply");
        let home = d.as_path();
        for p in ["code/a/.git/logs", "code/b", "code/c/.git"] {
            fs::create_dir_all(d.join(p)).unwrap();
        }
        fs::write(d.join("code/a/go.mod"), "module a\n").unwrap();
        fs::write(d.join("code/b/index.php"), "<?php\n").unwrap();
        fs::write(d.join("code/a/.git/logs/HEAD"), "x").unwrap();
        fs::write(d.join("code/c/.git/HEAD"), "ref").unwrap();
        let mut list = ProjectList::default();
        list.save_project("A", &d.join("code/a"), Some(home));
        let (list, done) = apply(&list, &serde_json::json!({ "add": [{ "name": "Bee", "path": "~/code/b", "tags": ["web"] }, { "path": "~/code/a", "tags": ["go"] }], "add_git_base_folders": ["~/code"] }), Some(home)).unwrap();
        assert_eq!(done.len(), 3, "{done:?}");
        assert_eq!(list.projects.len(), 2);
        assert_eq!((list.projects[0].name.as_str(), list.projects[0].tags.clone()), ("A", vec!["go".to_string()]), "a path saved already: tags added, name kept");
        assert_eq!(list.git_base_folders, ["~/code"]);
        assert!(apply(&list, &serde_json::json!({ "add": [{ "path": "~/nope" }] }), Some(home)).is_err());
        assert!(apply(&list, &serde_json::json!({ "remove": ["Zed"] }), Some(home)).is_err());
        let (gone, _) = apply(&list, &serde_json::json!({ "remove": ["Bee"] }), Some(home)).unwrap();
        assert_eq!(gone.projects.len(), 1);

        let c = crate::file::canonical(&d.join("code/c"));
        let all = overview(&list, std::slice::from_ref(&c), std::slice::from_ref(&c), &[], Some(home));
        let rows: Vec<(&str, &str, Option<usize>, Option<u64>)> = all.iter().map(|e| (e.name.as_str(), e.source, e.opened_rank, e.git_activity_days)).collect();
        assert_eq!(rows, [("A", "saved", None, Some(0)), ("Bee", "saved", None, None), ("c", "opened", Some(1), Some(0))], "each folder once");
        assert_eq!((all[0].languages.clone(), all[1].languages.clone(), all[2].languages.clone()), (vec!["Go"], vec!["PHP"], vec![]));
        let json = serde_json::to_string(&all[1]).unwrap();
        assert!(json.contains("\"tags\":[\"web\"]") && !json.contains("missing"), "{json}");
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn removal_survives_discovery_and_readding_by_path() {
        let home = scratch("excluded");
        let roots = [home.join("one/shop"), home.join("two/shop")];
        for root in &roots {
            fs::create_dir_all(root.join(".git")).unwrap();
        }
        let mut list = ProjectList::default();
        list.save_project("Shop", &roots[1], Some(&home));
        // The first repo is only a candidate. Removing it must not affect the other.
        list.remove_project(&roots[0], Some(&home));
        let file = home.join("projects.json");
        list.save(&file).unwrap();
        let list = ProjectList::load(&file).unwrap();
        let git = scan_git(std::slice::from_ref(&home), 3, &AtomicBool::new(false));
        assert_eq!(git.len(), 2);
        let rows = overview(&list, &roots, &git, &[], Some(&home));
        assert_eq!(rows.len(), 1);
        assert!(Path::new(&rows[0].path).ends_with("two/shop"));
        let (restored, _) = apply(&list, &serde_json::json!({"add":[{"path":"~/one/shop"}]}), Some(&home)).unwrap();
        assert!(restored.excluded_folders.is_empty());
        assert_eq!(restored.projects.len(), 2);
        let _ = fs::remove_dir_all(home);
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
