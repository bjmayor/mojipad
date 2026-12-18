//! Claude Code's earlier conversations in a project, read from the transcripts
//! it keeps (`<config>/projects/<folder>/<session>.jsonl`, the config folder
//! being `~/.claude` unless `CLAUDE_CONFIG_DIR` says otherwise): the list for
//! the history menu, and what was said in one, to show when it is continued.
//!
//! The files belong to Claude Code and their format is not a promise, so
//! everything here skips what it does not understand.

use std::fs::File;
use std::io::{BufRead as _, BufReader};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use serde_json::Value;

use crate::agent_host::{Conversation, Past};

/// How many conversations the list holds.
const LIST_MAX: usize = 40;
/// How many things of one conversation are shown (the latest ones).
const PAST_MAX: usize = 300;
/// A tool's output is cut to this many characters.
const OUTPUT_MAX: usize = 4000;

/// The folder name Claude Code gives a project: every character that is not a
/// letter or digit becomes `-`.
pub fn encode_folder(cwd: &Path) -> String {
    cwd.to_string_lossy().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect()
}

/// Claude Code's config folder: `CLAUDE_CONFIG_DIR`, else `~/.claude`.
pub fn config_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("CLAUDE_CONFIG_DIR").filter(|d| !d.is_empty()) {
        return Some(PathBuf::from(dir));
    }
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })?;
    Some(PathBuf::from(home).join(".claude"))
}

/// Where a project's transcripts are, under Claude Code's config folder.
/// Claude Code names the folder after the real path of the project, so a
/// symbolic link in the way is resolved first.
pub fn project_dir(config: &Path, cwd: &Path) -> PathBuf {
    let real = std::fs::canonicalize(cwd).unwrap_or_else(|_| cwd.to_path_buf());
    // Windows' `\\?\C:\…` form is not what Claude Code names it after.
    let real = real.to_string_lossy().strip_prefix("\\\\?\\").map_or(real.clone(), PathBuf::from);
    config.join("projects").join(encode_folder(&real))
}

/// The project's conversations, newest first. Empty ones (nothing was ever
/// asked) and Claude Code's helper sessions are left out.
pub fn conversations(config: &Path, cwd: &Path) -> Vec<Conversation> {
    let Ok(dir) = std::fs::read_dir(project_dir(config, cwd)) else { return Vec::new() };
    let mut files: Vec<(i64, PathBuf)> = dir
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "jsonl"))
        .map(|p| (modified(&p), p))
        .collect();
    files.sort_by_key(|f| std::cmp::Reverse(f.0));
    let mut out = Vec::new();
    for (updated, path) in files {
        let Some(id) = path.file_stem().map(|s| s.to_string_lossy().into_owned()) else { continue };
        let Some(title) = first_question(&path) else { continue };
        out.push(Conversation { id, title, updated: Some(updated) });
        if out.len() == LIST_MAX {
            break;
        }
    }
    out
}

/// What was said in one conversation, oldest first: your questions, its
/// answers, where it thought, and the tools it used with what they gave back.
/// Only the latest [`PAST_MAX`] things are kept.
pub fn history(config: &Path, cwd: &Path, id: &str) -> Vec<Past> {
    // The id becomes part of a path: keep it to a file name.
    if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        return Vec::new();
    }
    let Ok(file) = File::open(project_dir(config, cwd).join(format!("{id}.jsonl"))) else { return Vec::new() };
    let mut out: Vec<Past> = Vec::new();
    for line in BufReader::new(file).lines().map_while(Result::ok) {
        let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
        if v["isSidechain"] == true || v["isMeta"] == true {
            continue;
        }
        let role = match v["type"].as_str() {
            Some("user") => true,
            Some("assistant") => false,
            _ => continue,
        };
        match &v["message"]["content"] {
            Value::String(text) => {
                if role && let Some(t) = question(text) {
                    out.push(Past::User(t));
                } else if !role && !text.trim().is_empty() {
                    out.push(Past::Assistant(text.clone()));
                }
            }
            Value::Array(blocks) => {
                for b in blocks {
                    match b["type"].as_str() {
                        Some("text") => {
                            let text = b["text"].as_str().unwrap_or("");
                            if role {
                                if let Some(t) = question(text) {
                                    out.push(Past::User(t));
                                }
                            } else if !text.trim().is_empty() {
                                out.push(Past::Assistant(text.to_string()));
                            }
                        }
                        Some("thinking") if !role => {
                            if !matches!(out.last(), Some(Past::Thought)) {
                                out.push(Past::Thought);
                            }
                        }
                        Some("tool_use") if !role => out.push(Past::Tool {
                            id: b["id"].as_str().unwrap_or("").to_string(),
                            name: b["name"].as_str().unwrap_or("").to_string(),
                            input: b["input"].clone(),
                            output: None,
                            error: false,
                        }),
                        Some("tool_result") if role => {
                            let want = b["tool_use_id"].as_str().unwrap_or("");
                            let text = cut(&result_text(&b["content"]));
                            let failed = b["is_error"] == true;
                            if let Some(Past::Tool { output, error, .. }) = out.iter_mut().rev().find(|p| matches!(p, Past::Tool { id, .. } if id == want)) {
                                *output = Some(text);
                                *error = failed;
                            }
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    if out.len() > PAST_MAX {
        out.drain(..out.len() - PAST_MAX);
    }
    out
}

/// What the user asked, without the notes Mojipad puts before a message: which file
/// is open, and what is selected in it (a fenced block, then a blank line).
pub fn without_context(text: &str) -> &str {
    let mut rest = text.trim_start();
    loop {
        if rest.starts_with("[The user has ") {
            let Some(end) = rest.find("]\n") else { break };
            rest = rest[end + 2..].trim_start_matches('\n');
        } else if rest.starts_with("[Selected, lines ") {
            let Some(open) = rest.find("```\n") else { break };
            let after = &rest[open + 4..];
            let Some(close) = after.find("\n```\n\n") else { break };
            rest = after[close + 6..].trim_start_matches('\n');
        } else {
            break;
        }
    }
    rest
}

/// A user's message as a question, or nothing for what Claude Code writes
/// into the transcript on its own (slash-command and hook wrappers, notes).
fn question(text: &str) -> Option<String> {
    let t = without_context(text).trim();
    if t.is_empty() || t.starts_with('<') || t.starts_with("Caveat:") || t.starts_with("[Request interrupted") {
        return None;
    }
    Some(t.to_string())
}

/// The first question of a transcript, as a title (one line, short). Reads
/// only as far as it must.
fn first_question(path: &Path) -> Option<String> {
    let file = File::open(path).ok()?;
    for line in BufReader::new(file).lines().map_while(Result::ok) {
        let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
        if v["type"] != "user" || v["isSidechain"] == true || v["isMeta"] == true {
            continue;
        }
        let text = match &v["message"]["content"] {
            Value::String(s) => s.clone(),
            Value::Array(blocks) => blocks.iter().filter(|b| b["type"] == "text").filter_map(|b| b["text"].as_str()).collect::<Vec<_>>().join("\n"),
            _ => continue,
        };
        if let Some(q) = question(&text) {
            let line = q.lines().next().unwrap_or("").trim();
            let mut title: String = line.chars().take(80).collect();
            if line.chars().count() > 80 {
                title.push('…');
            }
            return Some(title);
        }
    }
    None
}

fn modified(path: &Path) -> i64 {
    std::fs::metadata(path).and_then(|m| m.modified()).ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs() as i64)
}

fn result_text(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(blocks) => blocks.iter().filter_map(|b| b["text"].as_str()).collect::<Vec<_>>().join("\n"),
        _ => String::new(),
    }
}

fn cut(text: &str) -> String {
    if text.chars().count() <= OUTPUT_MAX {
        return text.to_string();
    }
    let mut s: String = text.chars().take(OUTPUT_MAX).collect();
    s.push('…');
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::io::Write as _;

    fn home(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("mojipad-claude-history-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn write(home: &Path, cwd: &Path, id: &str, lines: &[Value]) {
        let dir = project_dir(home, cwd);
        std::fs::create_dir_all(&dir).unwrap();
        let mut f = File::create(dir.join(format!("{id}.jsonl"))).unwrap();
        for l in lines {
            writeln!(f, "{l}").unwrap();
        }
    }

    #[test]
    fn a_folder_name_keeps_letters_and_digits_only() {
        assert_eq!(encode_folder(Path::new("/Users/me/data/my_proj.v2")), "-Users-me-data-my-proj-v2");
        assert_eq!(encode_folder(Path::new("/tmp/项目")), "-tmp---");
    }

    fn sample() -> Vec<Value> {
        vec![
            json!({"type":"permission-mode","permissionMode":"default"}),
            json!({"type":"user","isMeta":true,"message":{"role":"user","content":"<local-command-caveat>Caveat: ignore</local-command-caveat>"}}),
            json!({"type":"user","message":{"role":"user","content":"<command-name>/clear</command-name>"}}),
            json!({"type":"user","message":{"role":"user","content":"What does main.rs do?"}}),
            json!({"type":"assistant","message":{"role":"assistant","content":[{"type":"thinking","thinking":"..."}]}}),
            json!({"type":"assistant","message":{"role":"assistant","content":[{"type":"thinking","thinking":"more"}]}}),
            json!({"type":"assistant","message":{"role":"assistant","content":[{"type":"tool_use","id":"t1","name":"Read","input":{"file_path":"/p/main.rs"}}]}}),
            json!({"type":"user","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"t1","content":"fn main() {}"}]}}),
            json!({"type":"assistant","message":{"role":"assistant","content":[{"type":"text","text":"It starts the app."}]}}),
            json!({"type":"assistant","isSidechain":true,"message":{"role":"assistant","content":[{"type":"text","text":"a sub-agent's words"}]}}),
            json!({"type":"user","message":{"role":"user","content":[{"type":"text","text":"Thanks"}]}}),
        ]
    }

    #[test]
    fn a_conversation_reads_back_as_questions_answers_and_tools() {
        let (h, cwd) = (home("past"), PathBuf::from("/work/shop"));
        write(&h, &cwd, "s-1", &sample());
        assert_eq!(
            history(&h, &cwd, "s-1"),
            vec![
                Past::User("What does main.rs do?".into()),
                Past::Thought,
                Past::Tool { id: "t1".into(), name: "Read".into(), input: json!({"file_path":"/p/main.rs"}), output: Some("fn main() {}".into()), error: false },
                Past::Assistant("It starts the app.".into()),
                Past::User("Thanks".into()),
            ]
        );
        let _ = std::fs::remove_dir_all(&h);
    }

    #[test]
    fn the_list_is_newest_first_with_the_first_question_as_title() {
        let (h, cwd) = (home("list"), PathBuf::from("/work/shop"));
        write(&h, &cwd, "old", &[json!({"type":"user","message":{"role":"user","content":"First thing\nsecond line"}})]);
        std::thread::sleep(std::time::Duration::from_millis(1100));
        write(&h, &cwd, "new", &sample());
        // Nothing was ever asked: not listed.
        write(&h, &cwd, "empty", &[json!({"type":"permission-mode","permissionMode":"default"})]);
        let list = conversations(&h, &cwd);
        let ids: Vec<&str> = list.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids, ["new", "old"]);
        assert_eq!(list[0].title, "What does main.rs do?");
        assert_eq!(list[1].title, "First thing");
        assert!(list.iter().all(|c| c.updated.is_some_and(|t| t > 0)));
        let _ = std::fs::remove_dir_all(&h);
    }

    #[test]
    fn the_notes_mojipad_puts_before_a_message_are_not_the_question() {
        assert_eq!(without_context("[The user has src/main.rs open.]\n\nWhy does it fail?"), "Why does it fail?");
        let selected = "[The user has a.md open.]\n[Selected, lines 3–5 of a.md:]\n```\nfn x() {}\n```text inside\n```\n\nExplain this";
        assert_eq!(without_context(selected), "Explain this");
        assert_eq!(without_context("No notes here"), "No notes here");
        assert_eq!(without_context("[The user has a.md open.]\n\n"), "");
        // In the list and in the conversation, it is the question that shows.
        let (h, cwd) = (home("context"), PathBuf::from("/work/shop"));
        write(&h, &cwd, "s", &[json!({"type":"user","message":{"role":"user","content":"[The user has a.md open.]\n\nHow do I build this?"}})]);
        assert_eq!(conversations(&h, &cwd)[0].title, "How do I build this?");
        assert_eq!(history(&h, &cwd, "s"), vec![Past::User("How do I build this?".into())]);
        let _ = std::fs::remove_dir_all(&h);
    }

    #[test]
    fn each_project_sees_only_its_own_conversations() {
        let h = home("scoped");
        let (shop, blog, shop2) = (PathBuf::from("/work/shop"), PathBuf::from("/work/blog"), PathBuf::from("/work/shop2"));
        write(&h, &shop, "in-shop", &sample());
        write(&h, &blog, "in-blog", &sample());
        write(&h, &shop2, "in-shop2", &sample());
        let ids = |cwd: &Path| conversations(&h, cwd).into_iter().map(|c| c.id).collect::<Vec<_>>();
        assert_eq!(ids(&shop), ["in-shop"]);
        assert_eq!(ids(&blog), ["in-blog"]);
        assert_eq!(ids(&shop2), ["in-shop2"], "a folder whose name starts with another's is another project");
        // Nor can one project read another's conversation by its id.
        assert!(history(&h, &blog, "in-shop").is_empty());
        let _ = std::fs::remove_dir_all(&h);
    }

    #[test]
    fn what_is_not_a_file_name_or_not_there_gives_nothing() {
        let (h, cwd) = (home("none"), PathBuf::from("/work/shop"));
        assert!(conversations(&h, &cwd).is_empty());
        assert!(history(&h, &cwd, "../../etc/passwd").is_empty());
        assert!(history(&h, &cwd, "missing").is_empty());
        let _ = std::fs::remove_dir_all(&h);
    }

    /// Against the transcripts of this very repository on the developer's machine
    /// (the real format, not ours): only counts are printed.
    #[test]
    #[ignore = "reads the real ~/.claude of whoever runs it"]
    fn real_transcripts_read_without_trouble() {
        let (Some(config), Ok(cwd)) = (config_dir(), std::env::current_dir()) else { return };
        let cwd = cwd.ancestors().find(|p| p.join("Cargo.lock").exists()).unwrap_or(&cwd).to_path_buf();
        let list = conversations(&config, &cwd);
        println!("{} conversations", list.len());
        for c in list.iter().take(3) {
            let past = history(&config, &cwd, &c.id);
            let kinds = |f: fn(&Past) -> bool| past.iter().filter(|p| f(p)).count();
            println!(
                "{}: {} things ({} questions, {} answers, {} tools), title {} chars",
                &c.id[..8.min(c.id.len())],
                past.len(),
                kinds(|p| matches!(p, Past::User(_))),
                kinds(|p| matches!(p, Past::Assistant(_))),
                kinds(|p| matches!(p, Past::Tool { .. })),
                c.title.chars().count()
            );
        }
    }

    #[test]
    fn only_the_latest_things_are_kept() {
        let (h, cwd) = (home("long"), PathBuf::from("/work/shop"));
        let lines: Vec<Value> = (0..PAST_MAX + 20).map(|i| json!({"type":"user","message":{"role":"user","content":format!("q{i}")}})).collect();
        write(&h, &cwd, "s", &lines);
        let past = history(&h, &cwd, "s");
        assert_eq!(past.len(), PAST_MAX);
        assert_eq!(past[0], Past::User("q20".into()));
        let _ = std::fs::remove_dir_all(&h);
    }
}
