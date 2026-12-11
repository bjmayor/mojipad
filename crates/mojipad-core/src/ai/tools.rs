//! The chat's tools: look around the project and propose changes. Paths
//! are relative to the project folder and never leave it. Edits aren't
//! written here: they come back as proposals for the user to accept.

use std::path::{Component, Path, PathBuf};
use std::sync::atomic::AtomicBool;

use serde_json::{Value, json};

use super::agent::Tool;
use crate::{file, find, folder};

pub fn defs() -> Vec<Tool> {
    vec![
        Tool {
            name: "list_files",
            description: "List the project's files (ignored files are skipped). Optionally only under a folder and/or matching a glob like \"*.rs\".",
            schema: json!({ "type": "object", "properties": {
                "folder": { "type": "string", "description": "Folder relative to the project root; empty for all" },
                "glob": { "type": "string", "description": "e.g. *.rs or src/**/*.ts" }
            } }),
        },
        Tool {
            name: "read_file",
            description: "Read a text file of the project, with line numbers. For big files, read a range of lines.",
            schema: json!({ "type": "object", "properties": {
                "path": { "type": "string", "description": "Path relative to the project root" },
                "start_line": { "type": "integer", "description": "1-based, optional" },
                "end_line": { "type": "integer", "description": "1-based, inclusive, optional" }
            }, "required": ["path"] }),
        },
        Tool {
            name: "search",
            description: "Search the project's files for text (or a regular expression). Returns matching lines with their file and line number.",
            schema: json!({ "type": "object", "properties": {
                "query": { "type": "string" },
                "regex": { "type": "boolean" },
                "glob": { "type": "string", "description": "Only files matching this glob, e.g. *.py" }
            }, "required": ["query"] }),
        },
        Tool {
            name: "edit_file",
            description: "Change a file by replacing an exact piece of its text (which must occur exactly once) with new text. The user reviews the change and may reject it.",
            schema: json!({ "type": "object", "properties": {
                "path": { "type": "string" },
                "old_text": { "type": "string", "description": "Exact text to replace, including indentation; enough of it to be unique" },
                "new_text": { "type": "string" }
            }, "required": ["path", "old_text", "new_text"] }),
        },
        Tool {
            name: "write_file",
            description: "Create a file, or replace a whole file, with this content. The user reviews the change and may reject it.",
            schema: json!({ "type": "object", "properties": {
                "path": { "type": "string" },
                "content": { "type": "string" }
            }, "required": ["path", "content"] }),
        },
    ]
}

/// `rel` inside `root`, or why not.
pub fn resolve(root: &Path, rel: &str) -> Result<PathBuf, String> {
    let rel = rel.trim().trim_start_matches("./");
    let p = Path::new(rel);
    let joined = if p.is_absolute() { p.to_path_buf() } else { root.join(p) };
    // Normalize without touching the disk (the file may not exist yet).
    let mut out = PathBuf::new();
    for c in joined.components() {
        match c {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            c => out.push(c),
        }
    }
    let root = file::canonical(root);
    // Compare through the existing part, so symlinked folders count as inside.
    let mut existing = out.clone();
    let mut rest = Vec::new();
    while !existing.exists() {
        match (existing.file_name().map(|n| n.to_os_string()), existing.parent()) {
            (Some(n), Some(parent)) => {
                rest.push(n);
                existing = parent.to_path_buf();
            }
            _ => break,
        }
    }
    let mut full = file::canonical(&existing);
    for n in rest.into_iter().rev() {
        full.push(n);
    }
    if !full.starts_with(&root) {
        return Err(format!("{rel} is outside the project folder"));
    }
    Ok(full)
}

fn rel_to(root: &Path, p: &Path) -> String {
    let root = file::canonical(root);
    p.strip_prefix(&root).unwrap_or(p).to_string_lossy().replace('\\', "/")
}

/// A simple glob: `*` within a name, `**` across folders, `?` one character.
fn glob_match(glob: &str, path: &str) -> bool {
    fn m(g: &[u8], p: &[u8]) -> bool {
        match (g.first(), p.first()) {
            (None, None) => true,
            (Some(b'*'), _) if g.get(1) == Some(&b'*') => {
                let rest = if g.get(2) == Some(&b'/') { &g[3..] } else { &g[2..] };
                (0..=p.len()).any(|i| m(rest, &p[i..]))
            }
            (Some(b'*'), _) => (0..=p.len()).take_while(|&i| i == 0 || p[i - 1] != b'/').any(|i| m(&g[1..], &p[i..])),
            (Some(b'?'), Some(c)) if *c != b'/' => m(&g[1..], &p[1..]),
            (Some(a), Some(b)) if a == b => m(&g[1..], &p[1..]),
            _ => false,
        }
    }
    let glob = glob.trim();
    if glob.is_empty() {
        return true;
    }
    // "*.rs" matches in any folder.
    if !glob.contains('/') {
        let name = path.rsplit('/').next().unwrap_or(path);
        return m(glob.as_bytes(), name.as_bytes());
    }
    m(glob.as_bytes(), path.as_bytes())
}

const MAX_LIST: usize = 500;
const MAX_LINES: usize = 1500;
const MAX_HITS: usize = 200;

pub fn list_files(root: &Path, args: &Value) -> Result<String, String> {
    let folder_rel = args["folder"].as_str().unwrap_or("");
    let base = if folder_rel.trim().is_empty() { file::canonical(root) } else { resolve(root, folder_rel)? };
    let glob = args["glob"].as_str().unwrap_or("");
    let files = folder::walk(&base, "", &AtomicBool::new(false))?;
    let rels: Vec<String> = files.iter().map(|p| rel_to(root, p)).filter(|r| glob_match(glob, r)).collect();
    let mut out = rels.iter().take(MAX_LIST).cloned().collect::<Vec<_>>().join("\n");
    if rels.len() > MAX_LIST {
        out.push_str(&format!("\n… and {} more (narrow it with folder or glob)", rels.len() - MAX_LIST));
    }
    if out.is_empty() {
        out = "(no files)".into();
    }
    Ok(out)
}

pub fn read_file(root: &Path, args: &Value) -> Result<String, String> {
    let p = resolve(root, args["path"].as_str().ok_or("path is required")?)?;
    if p.is_dir() {
        return Err(format!("{} is a folder; use list_files", rel_to(root, &p)));
    }
    let loaded = file::load(&p, None).map_err(|e| format!("{}: {e}", rel_to(root, &p)))?;
    let text = loaded.decoded.text;
    let lines: Vec<&str> = text.lines().collect();
    let start = args["start_line"].as_u64().map_or(1, |n| n.max(1) as usize);
    let end = args["end_line"].as_u64().map_or(lines.len(), |n| (n as usize).min(lines.len()));
    if start > lines.len().max(1) {
        return Ok(format!("(the file has {} lines)", lines.len()));
    }
    let end = end.min(start + MAX_LINES - 1);
    let width = end.to_string().len();
    let mut out: String = lines.get(start - 1..end).unwrap_or(&[]).iter().enumerate().map(|(i, l)| format!("{:>width$}| {l}\n", start + i)).collect();
    if end < lines.len() {
        out.push_str(&format!("… ({} lines in all; read more with start_line {})\n", lines.len(), end + 1));
    }
    Ok(out)
}

pub fn search(root: &Path, args: &Value) -> Result<String, String> {
    let q = find::Query { pattern: args["query"].as_str().ok_or("query is required")?.to_string(), regex: args["regex"].as_bool().unwrap_or(false), case_sensitive: false, whole_word: false };
    let glob = args["glob"].as_str().unwrap_or("").to_string();
    let root_c = file::canonical(root);
    let mut out = Vec::new();
    let mut n = 0;
    folder::search(&root_c, "", &q, None, &AtomicBool::new(false), |fh| {
        let rel = rel_to(&root_c, &fh.path);
        if !glob_match(&glob, &rel) {
            return;
        }
        for h in fh.hits {
            if n < MAX_HITS {
                out.push(format!("{rel}:{}: {}", h.line + 1, h.text.trim_end()));
            }
            n += 1;
        }
    })?;
    if n > MAX_HITS {
        out.push(format!("… and {} more matches", n - MAX_HITS));
    }
    Ok(if out.is_empty() { "(no matches)".into() } else { out.join("\n") })
}

/// A change for the user to review.
#[derive(Clone, Debug, PartialEq)]
pub struct Proposal {
    pub path: PathBuf,
    pub old: String,
    pub new: String,
    /// The file doesn't exist yet.
    pub created: bool,
}

/// What `edit_file` / `write_file` would do.
pub fn propose(root: &Path, tool: &str, args: &Value) -> Result<Proposal, String> {
    let p = resolve(root, args["path"].as_str().ok_or("path is required")?)?;
    let exists = p.is_file();
    let old = if exists { file::load(&p, None).map_err(|e| e.to_string())?.decoded.text } else { String::new() };
    match tool {
        "write_file" => {
            let content = args["content"].as_str().ok_or("content is required")?;
            Ok(Proposal { path: p, old, new: content.to_string(), created: !exists })
        }
        _ => {
            if !exists {
                return Err(format!("{} doesn't exist; use write_file to create it", rel_to(root, &p)));
            }
            let from = args["old_text"].as_str().ok_or("old_text is required")?;
            let to = args["new_text"].as_str().ok_or("new_text is required")?;
            if from.is_empty() {
                return Err("old_text is empty".into());
            }
            // The editor keeps LF; the model may have been shown CRLF-free text.
            let n = old.matches(from).count();
            match n {
                1 => Ok(Proposal { new: old.replacen(from, to, 1), path: p, old, created: false }),
                0 => Err("old_text was not found in the file (it must match exactly, including indentation); read the file again".into()),
                n => Err(format!("old_text occurs {n} times; include more surrounding text so it is unique")),
            }
        }
    }
}

/// Run a look-around tool (not the editing ones).
pub fn run(root: &Path, tool: &str, args: &Value) -> Result<String, String> {
    if args.get("__invalid_json").is_some() {
        return Err("the tool input was not valid JSON (it may have been cut off); try again".into());
    }
    match tool {
        "list_files" => list_files(root, args),
        "read_file" => read_file(root, args),
        "search" => search(root, args),
        _ => Err(format!("unknown tool {tool}")),
    }
}

/// Tools that act on Mojipad itself (its project list), available with or
/// without an open folder. Changes are shown to the user to accept.
pub fn app_defs() -> Vec<Tool> {
    vec![
        Tool {
            name: "list_projects",
            description: "List the user's Mojipad projects and candidates: saved projects (source \"saved\"), folders opened in Mojipad (\"opened\", opened_rank 1 = most recent), Git repositories under the Git base folders (\"git\") and VS Code Project Manager entries not imported (\"vscode\"). git_activity_days is how long ago the repository last had a commit, checkout or pull; languages comes from files like go.mod or package.json. Use these to judge which projects the user works on.",
            schema: json!({ "type": "object", "properties": {} }),
        },
        Tool {
            name: "update_projects",
            description: "Change the user's saved Mojipad projects (what Switch Project lists first). The user sees the change to the project list file and may reject it. Adding a folder that is saved already renames it (if a name is given) and adds the tags.",
            schema: json!({ "type": "object", "properties": {
                "add": { "type": "array", "items": { "type": "object", "properties": {
                    "path": { "type": "string", "description": "Folder; ~ for the home folder" },
                    "name": { "type": "string", "description": "Optional; e.g. \"go/api\". Defaults to the folder name" },
                    "tags": { "type": "array", "items": { "type": "string" } }
                }, "required": ["path"] } },
                "remove": { "type": "array", "items": { "type": "string" }, "description": "Saved projects to remove, by name or path" },
                "add_git_base_folders": { "type": "array", "items": { "type": "string" }, "description": "Folders whose Git repositories all count as projects" }
            } }),
        },
        Tool {
            name: "open_project",
            description: "Open a project in Mojipad (its window comes to the front, or a new window opens).",
            schema: json!({ "type": "object", "properties": {
                "project": { "type": "string", "description": "A saved project's name, or a folder path" }
            }, "required": ["project"] }),
        },
    ]
}

/// Tools for checking work: run a command (the user approves each one),
/// read the language servers' errors.
pub fn check_defs() -> Vec<Tool> {
    vec![
        Tool {
            name: "run_command",
            description: "Run a shell command in the project folder (tests, a build, a linter, git status …) and get its output and exit code. \
The user sees the command and must approve it first; they may refuse. Use it to check your changes. No interactive commands; it stops after 5 minutes.",
            schema: json!({ "type": "object", "properties": {
                "command": { "type": "string", "description": "e.g. cargo test -q, npm test, pytest -x" }
            }, "required": ["command"] }),
        },
        Tool {
            name: "get_problems",
            description: "The errors and warnings the language servers currently report for files open in Mojipad (file:line: message).",
            schema: json!({ "type": "object", "properties": {} }),
        },
    ]
}

/// What a command did.
#[derive(Clone, Debug, PartialEq)]
pub struct CmdResult {
    /// The exit code; None when it was stopped.
    pub code: Option<i32>,
    /// stdout and stderr together, the middle cut out when long.
    pub output: String,
    pub timed_out: bool,
}

/// Output kept for the model: the start and (mostly) the end.
const CMD_HEAD: usize = 3_000;
const CMD_TAIL: usize = 17_000;

fn keep_ends(s: &str) -> String {
    if s.len() <= CMD_HEAD + CMD_TAIL {
        return s.to_string();
    }
    let mut a = CMD_HEAD;
    while !s.is_char_boundary(a) {
        a -= 1;
    }
    let mut b = s.len() - CMD_TAIL;
    while !s.is_char_boundary(b) {
        b += 1;
    }
    format!("{}\n… ({} bytes left out) …\n{}", &s[..a], b - a, &s[b..])
}

/// Run `cmd` with the system shell in `root`; stopped after `max_secs` or
/// when `cancel` is set.
pub fn run_command(root: &Path, cmd: &str, max_secs: u64, cancel: &AtomicBool) -> Result<CmdResult, String> {
    use std::io::Read as _;
    use std::process::{Command, Stdio};
    use std::sync::atomic::Ordering;
    let mut c = if cfg!(windows) {
        let mut c = Command::new("cmd");
        c.arg("/C").arg(format!("{cmd} 2>&1"));
        c
    } else {
        let mut c = Command::new("/bin/sh");
        c.arg("-c").arg(format!("exec 2>&1\n{cmd}"));
        c
    };
    c.current_dir(root).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    c.env("TERM", "dumb").env("NO_COLOR", "1").env("CI", "1");
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        c.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000);
    }
    let mut child = c.spawn().map_err(|e| e.to_string())?;
    let mut out = child.stdout.take().ok_or("no output")?;
    // Output in pieces, so a stopped command's leftovers can't hold us up.
    let (tx, rx) = std::sync::mpsc::channel::<Vec<u8>>();
    std::thread::spawn(move || {
        let mut buf = [0u8; 64 << 10];
        while let Ok(n) = out.read(&mut buf) {
            if n == 0 || tx.send(buf[..n].to_vec()).is_err() {
                break;
            }
        }
    });
    let start = std::time::Instant::now();
    let mut timed_out = false;
    let status = loop {
        if let Some(st) = child.try_wait().map_err(|e| e.to_string())? {
            break Some(st);
        }
        let late = start.elapsed().as_secs() >= max_secs;
        if late || cancel.load(Ordering::Relaxed) {
            timed_out = late;
            #[cfg(unix)]
            {
                // The whole group: the shell and what it started.
                let group = format!("-{}", child.id());
                let _ = Command::new("kill").args(["-s", "TERM", "--", &group]).stderr(Stdio::null()).status();
                std::thread::sleep(std::time::Duration::from_millis(200));
                let _ = Command::new("kill").args(["-s", "KILL", "--", &group]).stderr(Stdio::null()).status();
            }
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    };
    // What's left: until the pipe closes, or briefly when stopped.
    let mut bytes = Vec::new();
    let patience = std::time::Duration::from_secs(if status.is_some() { 30 } else { 2 });
    let until = std::time::Instant::now() + patience;
    loop {
        let left = until.saturating_duration_since(std::time::Instant::now());
        match rx.recv_timeout(left) {
            Ok(b) => bytes.extend_from_slice(&b),
            Err(_) => break,
        }
    }
    let text = crate::encoding::decode_auto(&bytes, None).text;
    Ok(CmdResult { code: status.and_then(|s| s.code()), output: keep_ends(&text), timed_out })
}

/// The tools of `app_defs`.
pub fn is_app(tool: &str) -> bool {
    matches!(tool, "list_projects" | "update_projects" | "open_project")
}

/// The edit tools, which need the user's go-ahead.
pub fn is_edit(tool: &str) -> bool {
    matches!(tool, "edit_file" | "write_file")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project() -> PathBuf {
        let d = std::env::temp_dir().join(format!("mojipad-tools-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("src")).unwrap();
        std::fs::write(d.join("src/main.rs"), "fn main() {\n    let total = 1 + 2;\n    println!(\"{total}\");\n}\n").unwrap();
        std::fs::write(d.join("README.md"), "# Demo\n中文说明\n").unwrap();
        file::canonical(&d)
    }

    #[test]
    fn tools() {
        let root = project();
        assert!(resolve(&root, "../x").is_err());
        assert!(resolve(&root, "/etc/passwd").is_err());
        assert!(resolve(&root, "src/new/deep.rs").is_ok(), "new files inside are fine");

        let list = list_files(&root, &json!({})).unwrap();
        assert_eq!(list, "README.md\nsrc/main.rs");
        assert_eq!(list_files(&root, &json!({ "glob": "*.rs" })).unwrap(), "src/main.rs");

        let r = read_file(&root, &json!({ "path": "src/main.rs", "start_line": 2, "end_line": 3 })).unwrap();
        assert_eq!(r, "2|     let total = 1 + 2;\n3|     println!(\"{total}\");\n… (4 lines in all; read more with start_line 4)\n");
        assert!(read_file(&root, &json!({ "path": "README.md" })).unwrap().contains("中文说明"));

        assert_eq!(search(&root, &json!({ "query": "total" })).unwrap(), "src/main.rs:2:     let total = 1 + 2;\nsrc/main.rs:3:     println!(\"{total}\");");
        assert_eq!(search(&root, &json!({ "query": "total", "glob": "*.md" })).unwrap(), "(no matches)");

        let p = propose(&root, "edit_file", &json!({ "path": "src/main.rs", "old_text": "1 + 2", "new_text": "40 + 2" })).unwrap();
        assert!(p.new.contains("40 + 2") && !p.created);
        assert!(propose(&root, "edit_file", &json!({ "path": "src/main.rs", "old_text": "total", "new_text": "x" })).unwrap_err().contains("2 times"));
        assert!(propose(&root, "edit_file", &json!({ "path": "src/main.rs", "old_text": "nope", "new_text": "x" })).unwrap_err().contains("not found"));
        let w = propose(&root, "write_file", &json!({ "path": "src/lib.rs", "content": "pub fn f() {}\n" })).unwrap();
        assert!(w.created && w.old.is_empty());
        assert!(run(&root, "read_file", &json!({ "__invalid_json": "{\"pa" })).unwrap_err().contains("not valid JSON"));

        // Commands, in the project folder, output and exit code.
        let never = AtomicBool::new(false);
        let cmd = if cfg!(windows) { "type README.md && exit 3" } else { "cat README.md; echo oops >&2; exit 3" };
        let r = run_command(&root, cmd, 30, &never).unwrap();
        assert_eq!(r.code, Some(3));
        assert!(r.output.contains("中文说明"), "{}", r.output);
        if cfg!(unix) {
            assert!(r.output.contains("oops"), "stderr too: {}", r.output);
            let t0 = std::time::Instant::now();
            let r = run_command(&root, "sleep 30 & sleep 30\necho never", 1, &never).unwrap();
            assert!(r.timed_out && r.code.is_none() && t0.elapsed().as_secs() < 10);
        }
        let long = "x".repeat(50_000);
        assert!(keep_ends(&long).len() < 21_000);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn globs() {
        assert!(glob_match("*.rs", "src/a.rs"));
        assert!(glob_match("src/**/*.ts", "src/a/b/c.ts"));
        assert!(glob_match("src/**/*.ts", "src/c.ts"));
        assert!(!glob_match("src/*.ts", "src/a/c.ts"));
    }
}
