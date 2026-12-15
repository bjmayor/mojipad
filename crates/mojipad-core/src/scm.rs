//! Source control through the installed `git` / `svn`: the working copy's
//! changes, staging, commits, branches, sync, history, blame, stashes and
//! merge conflicts.
//!
//! Every call blocks (it runs a command); run them in the background.

use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

pub use crate::vcs::Kind;
use crate::vcs::tool;

/// A Git repository or SVN working copy.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Repo {
    pub kind: Kind,
    pub root: PathBuf,
}

/// How a file changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    Modified,
    Added,
    Deleted,
    Renamed,
    Copied,
    TypeChanged,
    Untracked,
    Conflicted,
    /// SVN: under version control but gone from disk.
    Missing,
    /// SVN: deleted and added again.
    Replaced,
}

impl Change {
    /// The letter shown next to a file ("M", "A" …).
    pub fn letter(self) -> &'static str {
        match self {
            Change::Modified => "M",
            Change::Added => "A",
            Change::Deleted => "D",
            Change::Renamed => "R",
            Change::Copied => "C",
            Change::TypeChanged => "T",
            Change::Untracked => "U",
            Change::Conflicted => "!",
            Change::Missing => "!",
            Change::Replaced => "R",
        }
    }
}

/// A changed file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// Absolute path in the working copy (for files of other commits that
    /// aren't in it, where it would be).
    pub path: PathBuf,
    /// Where a renamed / copied file came from.
    pub old: Option<PathBuf>,
    pub change: Change,
    /// SVN history: the path in the repository ("/trunk/src/a.c").
    pub repo_path: Option<String>,
}

impl Entry {
    fn new(path: PathBuf, change: Change) -> Entry {
        Entry { path, old: None, change, repo_path: None }
    }
}

/// An operation in progress that stopped (usually at conflicts).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Operation {
    Merge,
    Rebase,
    CherryPick,
    Revert,
}

/// The state of a working copy.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct State {
    pub branch: Option<String>,
    /// Git: `HEAD` isn't on a branch (`branch` is then the commit).
    pub detached: bool,
    pub upstream: Option<String>,
    pub ahead: u32,
    pub behind: u32,
    /// Git: there is a commit at all (a new repository has none).
    pub has_head: bool,
    pub operation: Option<Operation>,
    pub conflicts: Vec<Entry>,
    /// Git only (SVN has no staging).
    pub staged: Vec<Entry>,
    pub changes: Vec<Entry>,
    pub untracked: Vec<Entry>,
}

impl State {
    /// Every changed path and how (staged changes win), for the file tree.
    pub fn marks(&self) -> HashMap<PathBuf, Change> {
        let mut m = HashMap::new();
        for e in self.untracked.iter().chain(&self.changes).chain(&self.staged).chain(&self.conflicts) {
            m.insert(e.path.clone(), e.change);
        }
        m
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Branch {
    /// "main", or "origin/main" for a remote branch.
    pub name: String,
    pub remote: bool,
    pub current: bool,
    pub upstream: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Commit {
    /// Full hash, or the SVN revision number.
    pub id: String,
    /// Short hash, or "r1234".
    pub short: String,
    pub parents: Vec<String>,
    pub author: String,
    pub email: String,
    /// Unix time.
    pub time: i64,
    pub subject: String,
    /// The rest of the message.
    pub body: String,
    /// Git: branches and tags pointing here ("HEAD -> main, tag: v1").
    pub refs: String,
}

impl Commit {
    /// "2026-12-09".
    pub fn date(&self) -> String {
        ymd(self.time)
    }
}

/// Who last changed a line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlameLine {
    /// Short hash or "r1234"; empty when not committed yet.
    pub rev: String,
    /// Full hash or revision number (for showing the commit).
    pub id: String,
    pub author: String,
    pub time: Option<i64>,
    pub summary: String,
    pub text: String,
}

/// A pull request about to be created.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrDraft {
    pub branch: String,
    pub base: String,
    /// Branches it could go into.
    pub bases: Vec<String>,
    pub title: String,
    pub body: String,
    /// Commits on the branch not in the base.
    pub commits: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stash {
    /// 0 for the newest.
    pub index: usize,
    pub message: String,
    pub time: i64,
}

/// How long ordinary commands, and ones that talk to a server, may take.
const LOCAL: Duration = Duration::from_secs(60);
const NETWORK: Duration = Duration::from_secs(300);

impl Repo {
    /// The repository / working copy `path` is in.
    pub fn of(path: &Path) -> Option<Repo> {
        let mut dir = if path.is_dir() { Some(path) } else { path.parent() };
        let mut svn = None;
        while let Some(d) = dir {
            if d.join(".git").exists() {
                return Some(Repo { kind: Kind::Git, root: d.to_path_buf() });
            }
            // SVN 1.7+ keeps one .svn at the top; older ones had one in
            // every folder: keep the topmost.
            if d.join(".svn").is_dir() {
                svn = Some(d.to_path_buf());
            } else if svn.is_some() {
                break;
            }
            dir = d.parent();
        }
        svn.map(|root| Repo { kind: Kind::Svn, root })
    }

    /// `path` relative to the root, with `/`.
    pub fn rel(&self, path: &Path) -> String {
        let r = path.strip_prefix(&self.root).unwrap_or(path);
        r.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect::<Vec<_>>().join("/")
    }

    fn exec(&self, args: &[&str], limit: Duration) -> Result<Vec<u8>, String> {
        self.exec_env(args, &[], limit)
    }

    fn exec_env(&self, args: &[&str], env: &[(&str, &Path)], limit: Duration) -> Result<Vec<u8>, String> {
        let (name, mut all): (&str, Vec<&str>) = match self.kind {
            Kind::Git => ("git", Vec::new()),
            Kind::Svn => ("svn", vec!["--non-interactive"]),
        };
        let exe = tool(name).ok_or_else(|| format!("{name} isn't installed"))?;
        if self.kind == Kind::Svn {
            // Options go after the subcommand.
            all = Vec::new();
            all.push(args[0]);
            all.push("--non-interactive");
            all.extend(&args[1..]);
        } else {
            all.extend(args);
        }
        let mut cmd = Command::new(exe);
        cmd.args(&all).current_dir(&self.root);
        cmd.env("LC_ALL", "C")
            .env("GIT_PAGER", "cat")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_MERGE_AUTOEDIT", "no")
            .env("GIT_EDITOR", if cfg!(windows) { "cd ." } else { "true" });
        for (k, v) in env {
            cmd.env(k, v);
        }
        // Hooks (husky, pre-commit …) need the user's tools.
        let mut path: Vec<PathBuf> = crate::servers::shell_path().to_vec();
        if let Some(p) = std::env::var_os("PATH") {
            path.extend(std::env::split_paths(&p));
        }
        if let Ok(p) = std::env::join_paths(path) {
            cmd.env("PATH", p);
        }
        let out = run(cmd, limit)?;
        if out.ok {
            Ok(out.stdout)
        } else {
            let msg = if out.stderr.trim().is_empty() { String::from_utf8_lossy(&out.stdout).trim().to_string() } else { out.stderr.trim().to_string() };
            Err(msg)
        }
    }

    fn cmd(&self, args: &[&str]) -> Result<Vec<u8>, String> {
        self.exec(args, LOCAL)
    }

    fn text(&self, args: &[&str]) -> Result<String, String> {
        self.cmd(args).map(|b| String::from_utf8_lossy(&b).into_owned())
    }

    fn with_paths<'a>(&self, head: &[&'a str], rels: &'a [String]) -> Vec<&'a str> {
        let mut v: Vec<&str> = head.to_vec();
        v.push("--");
        v.extend(rels.iter().map(String::as_str));
        v
    }

    fn rels(&self, paths: &[PathBuf]) -> Vec<String> {
        paths.iter().map(|p| self.rel(p)).collect()
    }

    // ---------------------------------------------------------------------
    // Snapshots (the change timeline)

    /// Record the working tree as it is now — tracked files and untracked
    /// ones Git doesn't ignore — and return its tree id. Uses a private
    /// index, so the user's staging area, branches and stashes are untouched.
    pub fn snapshot(&self) -> Result<String, String> {
        if self.kind != Kind::Git {
            return Err("snapshots need Git".into());
        }
        let git_path = |name: &str| -> Result<PathBuf, String> {
            let p = self.text(&["rev-parse", "--git-path", name])?;
            let p = PathBuf::from(p.trim());
            Ok(if p.is_absolute() { p } else { self.root.join(p) })
        };
        // The timeline and an explicit task review can overlap. Never copy
        // the real index over another in-progress snapshot.
        static SNAPSHOT: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _guard = SNAPSHOT.lock().unwrap_or_else(|e| e.into_inner());
        let index = git_path("mojipad-snapshot-index")?;
        // Start from the real index so unchanged files aren't hashed again.
        if let Ok(real) = git_path("index")
            && real.exists()
        {
            let _ = std::fs::copy(&real, &index);
        }
        let env = [("GIT_INDEX_FILE", index.as_path())];
        self.exec_env(&["add", "-A", "--", "."], &env, LOCAL)?;
        let tree = self.exec_env(&["write-tree"], &env, LOCAL)?;
        Ok(String::from_utf8_lossy(&tree).trim().to_string())
    }

    /// Files that differ between two snapshots, with lines added / removed.
    pub fn snapshot_diff(&self, from: &str, to: &str) -> Result<Vec<(Entry, usize, usize)>, String> {
        if from == to {
            return Ok(Vec::new());
        }
        let names = self.cmd(&["diff-tree", "-r", "-z", "--no-renames", "--name-status", from, to])?;
        let stats = self.text(&["diff-tree", "-r", "--no-renames", "--numstat", from, to])?;
        let mut counts: HashMap<String, (usize, usize)> = HashMap::new();
        for line in stats.lines() {
            let mut it = line.splitn(3, '\t');
            let (Some(a), Some(d), Some(path)) = (it.next(), it.next(), it.next()) else { continue };
            counts.insert(path.to_string(), (a.parse().unwrap_or(0), d.parse().unwrap_or(0)));
        }
        let mut out = Vec::new();
        let mut parts = names.split(|b| *b == 0).filter(|p| !p.is_empty());
        while let (Some(status), Some(path)) = (parts.next(), parts.next()) {
            let Some(change) = status.first().copied().and_then(git_change) else { continue };
            let rel = String::from_utf8_lossy(path).into_owned();
            let (a, d) = counts.get(&rel).copied().unwrap_or((0, 0));
            out.push((Entry::new(self.root.join(&rel), change), a, d));
        }
        Ok(out)
    }

    /// A file's contents in a snapshot; `None` when it didn't exist there.
    pub fn snapshot_file(&self, tree: &str, path: &Path) -> Result<Option<Vec<u8>>, String> {
        let spec = format!("{tree}:{}", self.rel(path));
        if self.cmd(&["cat-file", "-e", &spec]).is_err() {
            return Ok(None);
        }
        self.cmd(&["cat-file", "blob", &spec]).map(Some)
    }

    /// Put a file back the way it was in a snapshot (deleting it if it
    /// didn't exist then).
    pub fn restore_from_snapshot(&self, tree: &str, path: &Path) -> Result<(), String> {
        match self.snapshot_file(tree, path)? {
            Some(bytes) => {
                if let Some(dir) = path.parent() {
                    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
                }
                crate::file::write(path, &bytes).map(|_| ()).map_err(|e| e.to_string())
            }
            None => match std::fs::remove_file(path) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
                _ => Ok(()),
            },
        }
    }

    // ---------------------------------------------------------------------
    // State

    pub fn state(&self) -> Result<State, String> {
        match self.kind {
            Kind::Git => {
                let out = self.cmd(&["status", "--porcelain=v2", "-z", "--branch", "--untracked-files=all"])?;
                let mut st = parse_git_status(&out, &self.root);
                st.operation = self.git_dir().and_then(|d| {
                    if d.join("MERGE_HEAD").exists() {
                        Some(Operation::Merge)
                    } else if d.join("rebase-merge").exists() || d.join("rebase-apply").exists() {
                        Some(Operation::Rebase)
                    } else if d.join("CHERRY_PICK_HEAD").exists() {
                        Some(Operation::CherryPick)
                    } else if d.join("REVERT_HEAD").exists() {
                        Some(Operation::Revert)
                    } else {
                        None
                    }
                });
                Ok(st)
            }
            Kind::Svn => {
                let out = self.text(&["status"])?;
                let mut st = parse_svn_status(&out, &self.root);
                st.has_head = true;
                if let Ok(url) = self.text(&["info", "--show-item", "relative-url"]) {
                    st.branch = Some(svn_branch(url.trim()));
                }
                Ok(st)
            }
        }
    }

    pub fn worktrees(&self) -> Result<Vec<PathBuf>, String> {
        if self.kind != Kind::Git {
            return Err("Git project required".into());
        }
        // Git 2.33 lacks the NUL-delimited variant. Split only on newlines
        // on that version so spaces in checkout paths remain intact.
        let (bytes, delimiter) = match self.cmd(&["worktree", "list", "--porcelain", "-z"]) {
            Ok(bytes) => (bytes, 0),
            Err(_) => (self.cmd(&["worktree", "list", "--porcelain"])?, b'\n'),
        };
        Ok(bytes.split(|b| *b == delimiter)
            .filter_map(|s| std::str::from_utf8(s).ok()?.strip_prefix("worktree ").map(PathBuf::from))
            .collect())
    }

    /// Resolve a linked checkout through Git's commondir file. A submodule
    /// also has a .git file but does not share a worktree's common directory.
    pub fn main_worktree(&self) -> Option<PathBuf> {
        if self.kind != Kind::Git || !self.root.join(".git").is_file() {
            return None;
        }
        let git = self.git_dir()?;
        let common = std::fs::read_to_string(git.join("commondir")).ok()?;
        let common = git.join(common.trim()).canonicalize().ok()?;
        if common.file_name()? != ".git" {
            return None;
        }
        Some(crate::file::canonical(common.parent()?))
    }

    fn git_dir(&self) -> Option<PathBuf> {
        let dot = self.root.join(".git");
        if dot.is_dir() {
            return Some(dot);
        }
        // A worktree or submodule: "gitdir: <path>".
        let s = std::fs::read_to_string(&dot).ok()?;
        let p = PathBuf::from(s.trim().strip_prefix("gitdir:")?.trim());
        Some(if p.is_absolute() { p } else { self.root.join(p) })
    }

    // ---------------------------------------------------------------------
    // Changing the working copy

    /// Stage files (Git) / schedule new files for addition (SVN).
    pub fn stage(&self, paths: &[PathBuf]) -> Result<(), String> {
        let rels = self.rels(paths);
        match self.kind {
            Kind::Git => self.cmd(&self.with_paths(&["add", "-A"], &rels)).map(|_| ()),
            Kind::Svn => self.cmd(&self.with_paths(&["add", "--parents", "--force"], &rels)).map(|_| ()),
        }
    }

    /// Take files out of the staging area, keeping their changes.
    pub fn unstage(&self, paths: &[PathBuf], has_head: bool) -> Result<(), String> {
        let rels = self.rels(paths);
        match (self.kind, has_head) {
            (Kind::Git, true) => self.cmd(&self.with_paths(&["reset", "-q", "HEAD"], &rels)).map(|_| ()),
            (Kind::Git, false) => self.cmd(&self.with_paths(&["rm", "-q", "-r", "--cached"], &rels)).map(|_| ()),
            (Kind::Svn, _) => Ok(()),
        }
    }

    /// Throw away changes: back to the staged / committed version; new
    /// (untracked) files are deleted.
    pub fn discard(&self, entries: &[Entry]) -> Result<(), String> {
        let (new, tracked): (Vec<&Entry>, Vec<&Entry>) = entries.iter().partition(|e| e.change == Change::Untracked);
        if !tracked.is_empty() {
            let rels: Vec<String> = tracked.iter().map(|e| self.rel(&e.path)).collect();
            match self.kind {
                Kind::Git => {
                    self.cmd(&self.with_paths(&["checkout", "-q"], &rels))?;
                }
                Kind::Svn => {
                    self.cmd(&self.with_paths(&["revert", "-R"], &rels))?;
                    // A reverted addition is left behind as an untracked file.
                    for e in tracked.iter().filter(|e| e.change == Change::Added) {
                        remove(&e.path)?;
                    }
                }
            }
        }
        for e in new {
            remove(&e.path)?;
        }
        Ok(())
    }

    /// What a commit would contain, for writing its message: recent
    /// subjects (for style), the changed files and the diff (cut at
    /// `max_diff` bytes). Mirrors [`Repo::commit`]: the staged changes, or
    /// with nothing staged all tracked changes (Git), or all changes (SVN).
    pub fn commit_context(&self, st: &State, amend: bool, max_diff: usize) -> Result<String, String> {
        let mut out = String::new();
        if let Ok(log) = self.log(None, usize::from(amend), 10)
            && !log.is_empty()
        {
            out.push_str("Recent commit subjects:\n");
            for c in &log {
                out.push_str("- ");
                out.push_str(&c.subject);
                out.push('\n');
            }
            out.push('\n');
        }
        let (stat, diff) = match self.kind {
            Kind::Git => {
                let base = ["--no-color", "--no-ext-diff"];
                let args: Vec<&str> = if !st.staged.is_empty() {
                    vec!["diff", "--cached"]
                } else if !st.changes.is_empty() {
                    vec!["diff"]
                } else if amend && st.has_head {
                    vec!["show", "--format=", "HEAD"]
                } else {
                    return Err("nothing to commit".into());
                };
                let with = |extra: &str| {
                    let mut a = args.clone();
                    a.extend(base);
                    a.push(extra);
                    self.text(&a)
                };
                (with("--stat")?, with("-U3")?)
            }
            Kind::Svn => (self.text(&["status", "-q"])?, self.text(&["diff"])?),
        };
        if stat.trim().is_empty() && diff.trim().is_empty() {
            return Err("nothing to commit".into());
        }
        out.push_str("Changed files:\n");
        out.push_str(stat.trim_end());
        out.push_str("\n\nDiff:\n");
        if diff.len() > max_diff {
            let mut cut = max_diff;
            while !diff.is_char_boundary(cut) {
                cut -= 1;
            }
            out.push_str(&diff[..cut]);
            out.push_str("\n[diff cut short]\n");
        } else {
            out.push_str(&diff);
        }
        Ok(out)
    }

    /// The last commit's message (for amending).
    pub fn last_message(&self) -> Option<String> {
        match self.kind {
            Kind::Git => self.text(&["log", "-1", "--format=%B"]).ok().map(|s| s.trim_end().to_string()),
            Kind::Svn => None,
        }
    }

    /// Commit. Git: what's staged, or with `all` every tracked change;
    /// `amend` replaces the last commit. SVN: `paths` (all changes if
    /// empty).
    pub fn commit(&self, message: &str, amend: bool, all: bool, paths: &[PathBuf]) -> Result<String, String> {
        if message.trim().is_empty() && !amend {
            return Err("empty commit message".into());
        }
        // Through a file: any length, any characters.
        static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let msg = std::env::temp_dir().join(format!("mojipad-commit-{}-{n}.txt", std::process::id()));
        std::fs::write(&msg, message).map_err(|e| e.to_string())?;
        let msg_s = msg.to_string_lossy().into_owned();
        let result = match self.kind {
            Kind::Git => {
                let mut args = vec!["commit", "-q", "--cleanup=strip", "-F", &msg_s];
                if amend {
                    args.push("--amend");
                }
                if all {
                    args.push("-a");
                }
                self.exec(&args, NETWORK) // hooks can be slow
            }
            Kind::Svn => {
                let rels = self.rels(paths);
                self.exec(&self.with_paths(&["commit", "-F", &msg_s], &rels), NETWORK)
            }
        };
        let _ = std::fs::remove_file(&msg);
        result.map(|o| String::from_utf8_lossy(&o).trim().to_string())
    }

    // ---------------------------------------------------------------------
    // Branches and sync

    pub fn branches(&self) -> Result<Vec<Branch>, String> {
        match self.kind {
            Kind::Git => {
                let out = self.text(&["for-each-ref", "--format=%(refname)%00%(HEAD)%00%(upstream:short)", "refs/heads", "refs/remotes"])?;
                Ok(out
                    .lines()
                    .filter_map(|l| {
                        let mut it = l.split('\0');
                        let r = it.next()?;
                        let current = it.next() == Some("*");
                        let upstream = it.next().filter(|u| !u.is_empty()).map(str::to_string);
                        let (name, remote) = match r.strip_prefix("refs/heads/") {
                            Some(n) => (n, false),
                            None => (r.strip_prefix("refs/remotes/")?, true),
                        };
                        (!name.ends_with("/HEAD")).then(|| Branch { name: name.to_string(), remote, current, upstream })
                    })
                    .collect())
            }
            Kind::Svn => Ok(Vec::new()),
        }
    }

    /// Switch to a branch (a remote one gets a local branch tracking it).
    pub fn switch(&self, b: &Branch) -> Result<(), String> {
        match (self.kind, b.remote) {
            (Kind::Git, false) => self.cmd(&["checkout", "-q", &b.name]).map(|_| ()),
            (Kind::Git, true) => {
                let local = b.name.split_once('/').map_or(b.name.as_str(), |(_, n)| n);
                let exists = self.cmd(&["rev-parse", "--verify", "-q", &format!("refs/heads/{local}")]).is_ok();
                if exists {
                    self.cmd(&["checkout", "-q", local]).map(|_| ())
                } else {
                    self.cmd(&["checkout", "-q", "--track", &b.name]).map(|_| ())
                }
            }
            (Kind::Svn, _) => Err("switching SVN branches isn't supported".into()),
        }
    }

    /// Create a branch from the current commit and switch to it.
    pub fn create_branch(&self, name: &str) -> Result<(), String> {
        let name = name.trim();
        if self.cmd(&["check-ref-format", "--branch", name]).is_err() {
            return Err(format!("not a valid branch name: {name}"));
        }
        self.cmd(&["checkout", "-q", "-b", name]).map(|_| ())
    }

    pub fn fetch(&self) -> Result<String, String> {
        match self.kind {
            Kind::Git => self.exec(&["fetch", "--all", "--prune"], NETWORK).map(|_| String::new()),
            Kind::Svn => Ok(String::new()),
        }
    }

    /// Git pull (as the repository is configured: merge or rebase); SVN
    /// update.
    pub fn pull(&self) -> Result<String, String> {
        let out = match self.kind {
            Kind::Git => self.exec(&["pull", "--no-edit"], NETWORK)?,
            Kind::Svn => self.exec(&["update"], NETWORK)?,
        };
        Ok(String::from_utf8_lossy(&out).trim().to_string())
    }

    /// Push the current branch (setting its upstream the first time).
    pub fn push(&self, state: &State) -> Result<String, String> {
        if self.kind == Kind::Svn {
            return Ok(String::new());
        }
        if state.upstream.is_some() {
            return self.exec(&["push"], NETWORK).map(|_| String::new());
        }
        let remotes = self.text(&["remote"])?;
        let remote = remotes.lines().find(|r| *r == "origin").or_else(|| remotes.lines().next()).ok_or("no remote to push to")?.to_string();
        self.exec(&["push", "-u", &remote, "HEAD"], NETWORK).map(|_| String::new())
    }

    // ---------------------------------------------------------------------
    // Pull requests (GitHub, through the gh command)

    /// Whether a remote is on GitHub.
    pub fn is_github(&self) -> bool {
        self.kind == Kind::Git && self.text(&["remote", "-v"]).is_ok_and(|r| r.contains("github.com"))
    }

    /// A pull request for the current branch, as it would start: base
    /// branch, title and description from the branch's commits.
    pub fn pr_draft(&self, state: &State) -> Result<PrDraft, String> {
        let branch = state.branch.clone().filter(|_| !state.detached).ok_or("not on a branch")?;
        let remote_branches: Vec<String> = self
            .text(&["branch", "-r", "--format=%(refname:short)"])
            .unwrap_or_default()
            .lines()
            .filter_map(|b| b.strip_prefix("origin/"))
            .filter(|b| *b != "HEAD" && !b.is_empty())
            .map(str::to_string)
            .collect();
        let default = self
            .text(&["symbolic-ref", "--short", "refs/remotes/origin/HEAD"])
            .ok()
            .and_then(|r| r.trim().strip_prefix("origin/").map(str::to_string))
            .or_else(|| ["main", "master", "develop"].iter().find(|b| remote_branches.iter().any(|r| r == *b)).map(|b| b.to_string()))
            .unwrap_or_else(|| "main".into());
        if branch == default {
            return Err(format!("you're on {default} itself: make a branch for the change first"));
        }
        let range = if remote_branches.contains(&default) { format!("origin/{default}..HEAD") } else { format!("{default}..HEAD") };
        let subjects: Vec<String> = self.text(&["log", "--reverse", "--format=%s", &range]).unwrap_or_default().lines().map(str::to_string).collect();
        let title = match subjects.as_slice() {
            [one] => one.clone(),
            _ => {
                // "feature/login-page" → "Login page"
                let name = branch.rsplit('/').next().unwrap_or(&branch).replace(['-', '_'], " ");
                let mut c = name.chars();
                c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
            }
        };
        let body = if subjects.len() > 1 { subjects.iter().map(|s| format!("- {s}")).collect::<Vec<_>>().join("\n") } else { String::new() };
        let mut bases = remote_branches;
        bases.retain(|b| *b != branch);
        if !bases.contains(&default) {
            bases.insert(0, default.clone());
        }
        Ok(PrDraft { branch, base: default, bases, title, body, commits: subjects.len() })
    }

    /// Create the pull request with `gh` (the branch must be pushed).
    /// The new PR's address.
    pub fn create_pr(&self, title: &str, body: &str, base: &str, draft: bool) -> Result<String, String> {
        let gh = std::env::var_os("MOJIPAD_GH")
            .map(PathBuf::from)
            .or_else(|| crate::vcs::find_tool("gh"))
            .ok_or("needs the GitHub CLI: install gh (brew install gh), then run `gh auth login` once")?;
        let mut cmd = Command::new(gh);
        cmd.args(["pr", "create", "--title", title, "--body", body, "--base", base]).current_dir(&self.root);
        if draft {
            cmd.arg("--draft");
        }
        let out = run(cmd, NETWORK)?;
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        if !out.ok {
            let err = out.stderr.trim().to_string();
            return Err(if err.contains("auth login") || err.contains("not logged") { "gh isn't logged in: run `gh auth login` once in a terminal".into() } else { err });
        }
        text.lines().rev().find(|l| l.starts_with("https://")).map(str::to_string).ok_or_else(|| text.trim().to_string())
    }

    // ---------------------------------------------------------------------
    // History

    /// Commits, newest first: of `path` (following renames) or all.
    pub fn log(&self, path: Option<&Path>, skip: usize, limit: usize) -> Result<Vec<Commit>, String> {
        match self.kind {
            Kind::Git => {
                let (n, s) = (format!("-n{limit}"), format!("--skip={skip}"));
                let mut args = vec!["log", "-z", "--format=%H%x1f%h%x1f%P%x1f%an%x1f%ae%x1f%at%x1f%D%x1f%B", &n, &s];
                let rel = path.map(|p| self.rel(p));
                if let Some(r) = &rel {
                    args.extend(["--follow", "--", r.as_str()]);
                }
                match self.cmd(&args) {
                    Ok(out) => Ok(parse_git_log(&String::from_utf8_lossy(&out))),
                    // A new repository: no commits yet.
                    Err(e) if e.contains("does not have any commits") => Ok(Vec::new()),
                    Err(e) => Err(e),
                }
            }
            Kind::Svn => {
                // SVN can't skip: ask for more and drop the first ones.
                let l = format!("{}", skip + limit);
                let rel = path.map(|p| self.rel(p)).unwrap_or_else(|| ".".into());
                let out = self.exec(&["log", "--xml", "-l", &l, "--", &rel], NETWORK)?;
                Ok(parse_svn_log(&String::from_utf8_lossy(&out)).into_iter().skip(skip).collect())
            }
        }
    }

    /// One commit by hash / revision.
    pub fn show(&self, id: &str) -> Result<Option<Commit>, String> {
        match self.kind {
            Kind::Git => {
                let out = self.cmd(&["log", "-1", "-z", "--format=%H%x1f%h%x1f%P%x1f%an%x1f%ae%x1f%at%x1f%D%x1f%B", id, "--"])?;
                Ok(parse_git_log(&String::from_utf8_lossy(&out)).into_iter().next())
            }
            Kind::Svn => {
                let out = self.exec(&["log", "--xml", "-r", id], NETWORK)?;
                Ok(parse_svn_log(&String::from_utf8_lossy(&out)).into_iter().next())
            }
        }
    }

    /// The files a commit changed (merges: against their first parent).
    pub fn commit_files(&self, c: &Commit) -> Result<Vec<Entry>, String> {
        match self.kind {
            Kind::Git => {
                let out = match c.parents.first() {
                    Some(p) => self.cmd(&["diff", "-z", "-M", "--name-status", p, &c.id])?,
                    None => self.cmd(&["diff-tree", "-z", "-r", "-M", "--name-status", "--root", "--no-commit-id", &c.id])?,
                };
                Ok(parse_name_status(&out, &self.root))
            }
            Kind::Svn => {
                let out = self.exec(&["log", "--xml", "-v", "-r", &c.id], NETWORK)?;
                let here = self.text(&["info", "--show-item", "relative-url"]).unwrap_or_default();
                let here = here.trim().trim_start_matches('^').to_string();
                Ok(parse_svn_paths(&String::from_utf8_lossy(&out), &here, &self.root))
            }
        }
    }

    /// The revision before `c` (for showing what it changed).
    pub fn parent_of(&self, c: &Commit) -> Option<String> {
        c.parents.first().cloned()
    }

    /// A file's content at a revision; `None` if it didn't exist there.
    pub fn file_at(&self, rev: &str, e: &Entry, old: bool) -> Result<Option<Vec<u8>>, String> {
        let path = if old { e.old.as_ref().unwrap_or(&e.path) } else { &e.path };
        let r = match self.kind {
            Kind::Git => self.cmd(&["show", &format!("{rev}:{}", self.rel(path))]),
            Kind::Svn => match &e.repo_path {
                Some(rp) => self.exec(&["cat", &format!("^{rp}@{rev}")], NETWORK),
                None => self.exec(&["cat", "-r", rev, "--", &self.rel(path)], NETWORK),
            },
        };
        match r {
            Ok(b) => Ok(Some(b)),
            Err(e) if is_missing(&e) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Who last changed each line of `path` (as saved on disk).
    pub fn blame(&self, path: &Path) -> Result<Vec<BlameLine>, String> {
        let rel = self.rel(path);
        match self.kind {
            Kind::Git => {
                let out = self.cmd(&["blame", "--porcelain", "--", &rel])?;
                Ok(parse_git_blame(&String::from_utf8_lossy(&out)))
            }
            Kind::Svn => {
                let out = self.exec(&["blame", "--xml", "--", &rel], NETWORK)?;
                let text = std::fs::read(path).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
                Ok(parse_svn_blame(&String::from_utf8_lossy(&out), &text))
            }
        }
    }

    // ---------------------------------------------------------------------
    // Stashes (Git)

    pub fn stashes(&self) -> Result<Vec<Stash>, String> {
        if self.kind == Kind::Svn {
            return Ok(Vec::new());
        }
        let out = self.text(&["stash", "list", "-z", "--format=%gd%x1f%gs%x1f%at"])?;
        Ok(out
            .split('\0')
            .filter_map(|r| {
                let mut it = r.split('\x1f');
                let name = it.next()?;
                let index = name.strip_prefix("stash@{")?.strip_suffix('}')?.parse().ok()?;
                let message = it.next()?.to_string();
                let time = it.next()?.trim().parse().unwrap_or(0);
                Some(Stash { index, message, time })
            })
            .collect())
    }

    /// Put the changes (and new files) aside.
    pub fn stash_push(&self, message: &str) -> Result<(), String> {
        let mut args = vec!["stash", "push", "-u"];
        if !message.trim().is_empty() {
            args.extend(["-m", message.trim()]);
        }
        self.cmd(&args).map(|_| ())
    }

    /// Bring stashed changes back (`pop`: and drop the stash).
    pub fn stash_apply(&self, index: usize, pop: bool) -> Result<(), String> {
        let s = format!("stash@{{{index}}}");
        self.cmd(&["stash", if pop { "pop" } else { "apply" }, &s]).map(|_| ())
    }

    pub fn stash_drop(&self, index: usize) -> Result<(), String> {
        self.cmd(&["stash", "drop", &format!("stash@{{{index}}}")]).map(|_| ())
    }

    /// The files a stash changed (with untracked files it included).
    pub fn stash_files(&self, index: usize) -> Result<Vec<Entry>, String> {
        let s = format!("stash@{{{index}}}");
        let out = self.cmd(&["stash", "show", "-z", "--name-status", "--include-untracked", &s]).or_else(|_| self.cmd(&["stash", "show", "-z", "--name-status", &s]))?;
        Ok(parse_name_status(&out, &self.root))
    }

    // ---------------------------------------------------------------------
    // Conflicts

    /// Mark conflicted files as resolved (their content as it is now).
    pub fn resolved(&self, paths: &[PathBuf]) -> Result<(), String> {
        let rels = self.rels(paths);
        match self.kind {
            Kind::Git => self.cmd(&self.with_paths(&["add"], &rels)).map(|_| ()),
            Kind::Svn => self.cmd(&self.with_paths(&["resolve", "--accept", "working"], &rels)).map(|_| ()),
        }
    }

    /// Give up the merge / rebase / cherry-pick in progress.
    pub fn abort(&self, op: Operation) -> Result<(), String> {
        let sub = match op {
            Operation::Merge => "merge",
            Operation::Rebase => "rebase",
            Operation::CherryPick => "cherry-pick",
            Operation::Revert => "revert",
        };
        self.cmd(&[sub, "--abort"]).map(|_| ())
    }

    /// Carry on with the rebase / cherry-pick after resolving (a merge is
    /// finished by committing).
    pub fn continue_op(&self, op: Operation) -> Result<(), String> {
        let sub = match op {
            Operation::Merge => return self.exec(&["commit", "--no-edit"], NETWORK).map(|_| ()),
            Operation::Rebase => "rebase",
            Operation::CherryPick => "cherry-pick",
            Operation::Revert => "revert",
        };
        self.exec(&[sub, "--continue"], NETWORK).map(|_| ())
    }
}

/// Make `dir` a new Git repository.
pub fn init(dir: &Path) -> Result<(), String> {
    Repo { kind: Kind::Git, root: dir.to_path_buf() }.cmd(&["init", "-q"]).map(|_| ())
}

fn remove(p: &Path) -> Result<(), String> {
    let r = if p.is_dir() { std::fs::remove_dir_all(p) } else { std::fs::remove_file(p) };
    match r {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("{}: {e}", p.display())),
    }
}

fn is_missing(err: &str) -> bool {
    let e = err.to_ascii_lowercase();
    ["does not exist", "exists on disk, but not in", "path not found", "e160013", "e200009", "unknown revision", "bad revision"].iter().any(|m| e.contains(m))
}

// -------------------------------------------------------------------------
// Running

struct Output {
    ok: bool,
    stdout: Vec<u8>,
    stderr: String,
}

fn run(mut cmd: Command, limit: Duration) -> Result<Output, String> {
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let mut child = cmd.spawn().map_err(|e| e.to_string())?;
    let mut out = child.stdout.take().ok_or("no stdout")?;
    let mut err = child.stderr.take().ok_or("no stderr")?;
    let t_out = std::thread::spawn(move || {
        let mut b = Vec::new();
        let _ = out.read_to_end(&mut b);
        b
    });
    let t_err = std::thread::spawn(move || {
        let mut b = Vec::new();
        let _ = err.read_to_end(&mut b);
        b
    });
    let deadline = Instant::now() + limit;
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(10)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("timed out".into());
            }
        }
    };
    let stdout = t_out.join().unwrap_or_default();
    let stderr = String::from_utf8_lossy(&t_err.join().unwrap_or_default()).into_owned();
    Ok(Output { ok: status.success(), stdout, stderr })
}

// -------------------------------------------------------------------------
// Parsing

fn git_change(c: u8) -> Option<Change> {
    Some(match c {
        b'M' => Change::Modified,
        b'A' => Change::Added,
        b'D' => Change::Deleted,
        b'R' => Change::Renamed,
        b'C' => Change::Copied,
        b'T' => Change::TypeChanged,
        b'U' => Change::Conflicted,
        _ => return None,
    })
}

/// `git status --porcelain=v2 -z --branch`.
fn parse_git_status(out: &[u8], root: &Path) -> State {
    let mut st = State { has_head: true, ..Default::default() };
    let recs: Vec<&[u8]> = out.split(|b| *b == 0).collect();
    let mut i = 0;
    while i < recs.len() {
        let r = String::from_utf8_lossy(recs[i]).into_owned();
        i += 1;
        if let Some(h) = r.strip_prefix("# ") {
            let (k, v) = h.split_once(' ').unwrap_or((h, ""));
            match k {
                "branch.oid" => st.has_head = v != "(initial)",
                "branch.head" => {
                    if v == "(detached)" {
                        st.detached = true;
                    } else {
                        st.branch = Some(v.to_string());
                    }
                }
                "branch.upstream" => st.upstream = Some(v.to_string()),
                "branch.ab" => {
                    for p in v.split(' ') {
                        if let Some(a) = p.strip_prefix('+') {
                            st.ahead = a.parse().unwrap_or(0);
                        } else if let Some(b) = p.strip_prefix('-') {
                            st.behind = b.parse().unwrap_or(0);
                        }
                    }
                }
                _ => {}
            }
            continue;
        }
        let kind = r.chars().next();
        match kind {
            Some('1') | Some('2') => {
                let fields: Vec<&str> = r.splitn(if kind == Some('1') { 9 } else { 10 }, ' ').collect();
                let Some(path) = fields.last() else { continue };
                let xy = fields.get(1).map(|s| s.as_bytes()).unwrap_or(b"..");
                let old = if kind == Some('2') {
                    let o = recs.get(i).map(|o| root.join(String::from_utf8_lossy(o).as_ref()));
                    i += 1;
                    o
                } else {
                    None
                };
                let path = root.join(path);
                if let Some(c) = git_change(xy[0]) {
                    st.staged.push(Entry { path: path.clone(), old: old.clone(), change: c, repo_path: None });
                }
                if let Some(c) = xy.get(1).copied().and_then(git_change) {
                    st.changes.push(Entry { path, old: None, change: c, repo_path: None });
                }
            }
            Some('u') => {
                if let Some(path) = r.splitn(11, ' ').nth(10) {
                    st.conflicts.push(Entry::new(root.join(path), Change::Conflicted));
                }
            }
            Some('?') => st.untracked.push(Entry::new(root.join(&r[2..]), Change::Untracked)),
            _ => {}
        }
    }
    if st.detached {
        st.branch = None;
    }
    st
}

/// `svn status`: seven status columns, a space, the path.
fn parse_svn_status(out: &str, root: &Path) -> State {
    let mut st = State::default();
    for l in out.lines() {
        if l.len() < 9 || l.starts_with("Performing") || l.starts_with("Summary") || l.starts_with("  >") {
            continue;
        }
        let cols: Vec<char> = l.chars().take(7).collect();
        let path = root.join(l.chars().skip(8).collect::<String>().trim());
        if cols[0] == 'C' || cols[1] == 'C' || cols.get(6) == Some(&'C') {
            st.conflicts.push(Entry::new(path, Change::Conflicted));
            continue;
        }
        let change = match cols[0] {
            'M' => Change::Modified,
            'A' => Change::Added,
            'D' => Change::Deleted,
            'R' => Change::Replaced,
            '!' => Change::Missing,
            '~' => Change::TypeChanged,
            '?' => {
                st.untracked.push(Entry::new(path, Change::Untracked));
                continue;
            }
            _ if cols[1] == 'M' => Change::Modified, // properties only
            _ => continue,
        };
        st.changes.push(Entry::new(path, change));
    }
    st
}

/// `git log -z --format=%H %h %P %an %ae %at %D %B` (fields split by 0x1f).
fn parse_git_log(out: &str) -> Vec<Commit> {
    out.split('\0')
        .filter_map(|rec| {
            let rec = rec.trim_start_matches('\n');
            let f: Vec<&str> = rec.splitn(8, '\x1f').collect();
            if f.len() < 8 {
                return None;
            }
            let msg = f[7].trim();
            let (subject, body) = msg.split_once('\n').map_or((msg, ""), |(s, b)| (s, b.trim()));
            Some(Commit {
                id: f[0].to_string(),
                short: f[1].to_string(),
                parents: f[2].split_whitespace().map(str::to_string).collect(),
                author: f[3].to_string(),
                email: f[4].to_string(),
                time: f[5].parse().unwrap_or(0),
                refs: f[6].to_string(),
                subject: subject.to_string(),
                body: body.to_string(),
            })
        })
        .collect()
}

/// `git diff --name-status -z` (renames: status, old, new).
fn parse_name_status(out: &[u8], root: &Path) -> Vec<Entry> {
    let recs: Vec<String> = out.split(|b| *b == 0).map(|r| String::from_utf8_lossy(r).into_owned()).collect();
    let mut v = Vec::new();
    let mut i = 0;
    while i + 1 < recs.len() {
        let st = recs[i].as_bytes();
        i += 1;
        let Some(c) = st.first().copied().and_then(git_change) else { continue };
        if matches!(c, Change::Renamed | Change::Copied) && i + 1 < recs.len() {
            let (old, new) = (&recs[i], &recs[i + 1]);
            i += 2;
            v.push(Entry { path: root.join(new), old: Some(root.join(old)), change: c, repo_path: None });
        } else {
            v.push(Entry::new(root.join(&recs[i]), c));
            i += 1;
        }
    }
    v
}

fn xml_unescape(s: &str) -> String {
    s.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'").replace("&amp;", "&")
}

/// The text of `<tag>…</tag>` inside `s`.
fn xml_tag<'a>(s: &'a str, tag: &str) -> Option<&'a str> {
    let open = format!("<{tag}>");
    let start = s.find(&open)? + open.len();
    let end = s[start..].find(&format!("</{tag}>"))? + start;
    Some(&s[start..end])
}

fn xml_attr<'a>(s: &'a str, name: &str) -> Option<&'a str> {
    let key = format!("{name}=\"");
    let start = s.find(&key)? + key.len();
    let end = s[start..].find('"')? + start;
    Some(&s[start..end])
}

/// "2024-08-01T10:20:30.123456Z" → Unix time.
fn parse_iso(s: &str) -> i64 {
    let n = |r: std::ops::Range<usize>| s.get(r).and_then(|x| x.parse::<i64>().ok()).unwrap_or(0);
    let (y, m, d, hh, mm, ss) = (n(0..4), n(5..7), n(8..10), n(11..13), n(14..16), n(17..19));
    // Days from civil (Howard Hinnant).
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    days * 86_400 + hh * 3600 + mm * 60 + ss
}

fn parse_svn_log(xml: &str) -> Vec<Commit> {
    xml.split("<logentry")
        .skip(1)
        .filter_map(|e| {
            let rev: u64 = xml_attr(e, "revision")?.parse().ok()?;
            let msg = xml_unescape(xml_tag(e, "msg").unwrap_or("").trim());
            let (subject, body) = msg.split_once('\n').map_or((msg.as_str(), ""), |(s, b)| (s, b.trim()));
            Some(Commit {
                id: rev.to_string(),
                short: format!("r{rev}"),
                parents: if rev > 1 { vec![(rev - 1).to_string()] } else { Vec::new() },
                author: xml_unescape(xml_tag(e, "author").unwrap_or("")),
                email: String::new(),
                time: xml_tag(e, "date").map(parse_iso).unwrap_or(0),
                subject: subject.to_string(),
                body: body.to_string(),
                refs: String::new(),
            })
        })
        .collect()
}

/// Changed paths of `svn log -v --xml`, placed in the working copy when
/// they're under `here` (its repository path, "/trunk").
fn parse_svn_paths(xml: &str, here: &str, root: &Path) -> Vec<Entry> {
    xml.split("<path").skip(1).filter_map(|p| {
        let action = xml_attr(p, "action")?;
        if xml_attr(p, "kind") == Some("dir") {
            return None;
        }
        let start = p.find('>')? + 1;
        let end = p.find("</path>")?;
        let rp = xml_unescape(&p[start..end]);
        let local = rp.strip_prefix(here).map(|r| r.trim_start_matches('/')).unwrap_or(rp.trim_start_matches('/'));
        let change = match action {
            "A" => Change::Added,
            "D" => Change::Deleted,
            "R" => Change::Replaced,
            _ => Change::Modified,
        };
        Some(Entry { path: root.join(local), old: None, change, repo_path: Some(rp) })
    })
    .collect()
}

fn parse_svn_blame(xml: &str, text: &str) -> Vec<BlameLine> {
    let mut lines = text.split('\n').map(|l| l.trim_end_matches('\r'));
    xml.split("<entry").skip(1).map(|e| {
        let rev = xml_attr(e, "revision");
        BlameLine {
            rev: rev.map(|r| format!("r{r}")).unwrap_or_default(),
            id: rev.unwrap_or("").to_string(),
            author: xml_unescape(xml_tag(e, "author").unwrap_or("")),
            time: xml_tag(e, "date").map(parse_iso),
            summary: String::new(),
            text: lines.next().unwrap_or("").to_string(),
        }
    })
    .collect()
}

/// `git blame --porcelain`.
fn parse_git_blame(out: &str) -> Vec<BlameLine> {
    struct Info {
        author: String,
        time: Option<i64>,
        summary: String,
    }
    let mut infos: HashMap<String, Info> = HashMap::new();
    let mut lines = Vec::new();
    let mut sha = String::new();
    for l in out.lines() {
        if let Some(text) = l.strip_prefix('\t') {
            let uncommitted = sha.bytes().all(|c| c == b'0');
            let info = infos.get(&sha);
            lines.push(BlameLine {
                rev: if uncommitted { String::new() } else { sha.chars().take(8).collect() },
                id: if uncommitted { String::new() } else { sha.clone() },
                author: if uncommitted { String::new() } else { info.map(|i| i.author.clone()).unwrap_or_default() },
                time: if uncommitted { None } else { info.and_then(|i| i.time) },
                summary: info.map(|i| i.summary.clone()).unwrap_or_default(),
                text: text.to_string(),
            });
            continue;
        }
        let first = l.split(' ').next().unwrap_or("");
        if first.len() == 40 && first.bytes().all(|c| c.is_ascii_hexdigit()) {
            sha = first.to_string();
            infos.entry(sha.clone()).or_insert(Info { author: String::new(), time: None, summary: String::new() });
        } else if let Some(i) = infos.get_mut(&sha) {
            if let Some(a) = l.strip_prefix("author ") {
                i.author = a.to_string();
            } else if let Some(t) = l.strip_prefix("author-time ") {
                i.time = t.trim().parse().ok();
            } else if let Some(s) = l.strip_prefix("summary ") {
                i.summary = s.to_string();
            }
        }
    }
    lines
}

/// "^/branches/foo/src" → "branches/foo"; "^/trunk" → "trunk".
pub fn svn_branch(url: &str) -> String {
    let parts: Vec<&str> = url.trim_start_matches('^').split('/').filter(|p| !p.is_empty()).collect();
    for (i, p) in parts.iter().enumerate() {
        match *p {
            "trunk" => return "trunk".into(),
            "branches" | "tags" if i + 1 < parts.len() => return format!("{p}/{}", parts[i + 1]),
            _ => {}
        }
    }
    parts.first().map_or_else(|| "/".into(), |p| p.to_string())
}

/// Unix time → "YYYY-MM-DD" in the local time zone.
pub fn ymd(t: i64) -> String {
    match jiff::Timestamp::from_second(t) {
        Ok(ts) => ts.to_zoned(jiff::tz::TimeZone::system()).date().to_string(),
        Err(_) => ymd_utc(t),
    }
}

/// The local time now, "HH:MM:SS".
pub fn clock_now() -> String {
    jiff::Zoned::now().strftime("%H:%M:%S").to_string()
}

/// Unix time → "YYYY-MM-DD" (UTC).
fn ymd_utc(t: i64) -> String {
    let z = t.div_euclid(86_400) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

// -------------------------------------------------------------------------
// Merge conflicts in a file's text

/// A conflict block: line numbers (0-based) of its markers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Conflict {
    /// `<<<<<<<`
    pub start: usize,
    /// `|||||||` (diff3 style), if present.
    pub base: Option<usize>,
    /// `=======`
    pub mid: usize,
    /// `>>>>>>>`
    pub end: usize,
}

impl Conflict {
    /// Lines of our side (current branch), theirs (incoming).
    pub fn ours(&self) -> std::ops::Range<usize> {
        self.start + 1..self.base.unwrap_or(self.mid)
    }

    pub fn theirs(&self) -> std::ops::Range<usize> {
        self.mid + 1..self.end
    }
}

/// The conflict blocks in `text`.
pub fn conflicts(text: &str) -> Vec<Conflict> {
    let mut out = Vec::new();
    let mut cur: Option<(usize, Option<usize>, Option<usize>)> = None;
    for (i, l) in text.split('\n').enumerate() {
        let l = l.trim_end_matches('\r');
        if l.starts_with("<<<<<<<") && (l.len() == 7 || l.as_bytes()[7] == b' ') {
            cur = Some((i, None, None));
        } else if l.starts_with("|||||||") {
            if let Some(c) = cur.as_mut().filter(|c| c.2.is_none()) {
                c.1 = Some(i);
            }
        } else if l == "=======" {
            if let Some(c) = cur.as_mut().filter(|c| c.2.is_none()) {
                c.2 = Some(i);
            }
        } else if l.starts_with(">>>>>>>")
            && (l.len() == 7 || l.as_bytes()[7] == b' ')
            && let Some((start, base, Some(mid))) = cur.take()
        {
            out.push(Conflict { start, base, mid, end: i });
        }
    }
    out
}

/// Which side of a conflict to keep.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Keep {
    Ours,
    Theirs,
    Both,
}

/// The lines replacing a conflict block (`start..=end`), with their line
/// endings, for keeping `keep`.
pub fn resolution(text: &str, c: &Conflict, keep: Keep) -> String {
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let take = |r: std::ops::Range<usize>| -> String { lines.get(r).map(|l| l.concat()).unwrap_or_default() };
    let mut s = match keep {
        Keep::Ours => take(c.ours()),
        Keep::Theirs => take(c.theirs()),
        Keep::Both => take(c.ours()) + &take(c.theirs()),
    };
    // The block's last line had no newline (end of file): neither does this.
    if !lines.get(c.end).is_some_and(|l| l.ends_with('\n')) && s.ends_with('\n') {
        s.pop();
        if s.ends_with('\r') {
            s.pop();
        }
    }
    s
}

/// `text` with every conflict resolved the same way.
pub fn resolve_all(text: &str, keep: Keep) -> String {
    let mut out = text.to_string();
    for c in conflicts(text).iter().rev() {
        let span = line_span(&out, c.start, c.end);
        let with = resolution(&out, c, keep);
        out.replace_range(span, &with);
    }
    out
}

/// The text of lines `r` (with their line endings).
pub fn lines_of(text: &str, r: std::ops::Range<usize>) -> String {
    text.split_inclusive('\n').skip(r.start).take(r.len()).collect()
}

/// Byte range of lines `start..=end` in `text`.
pub fn line_span(text: &str, start: usize, end: usize) -> std::ops::Range<usize> {
    let mut offs = vec![0];
    offs.extend(text.match_indices('\n').map(|(i, _)| i + 1));
    let a = offs.get(start).copied().unwrap_or(text.len());
    let b = offs.get(end + 1).copied().unwrap_or(text.len());
    a..b
}

#[cfg(test)]
mod tests {
    use super::*;

    fn git(dir: &Path, args: &[&str]) -> String {
        let out = Command::new(tool("git").unwrap()).args(args).current_dir(dir).env("LC_ALL", "C").output().unwrap();
        assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    fn new_repo(name: &str) -> Option<Repo> {
        tool("git")?;
        let dir = std::env::temp_dir().join(format!("mojipad-scm-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let dir = crate::file::canonical(&dir);
        git(&dir, &["init", "-q"]);
        git(&dir, &["config", "user.name", "Tester"]);
        git(&dir, &["config", "user.email", "t@example.com"]);
        git(&dir, &["config", "commit.gpgsign", "false"]);
        // Windows runners convert line endings on checkout.
        git(&dir, &["config", "core.autocrlf", "false"]);
        git(&dir, &["checkout", "-q", "-b", "main"]);
        Some(Repo::of(&dir).unwrap())
    }

    #[cfg(unix)]
    #[test]
    fn pull_request_drafts() {
        let Some(repo) = new_repo("pr") else { return };
        let dir = repo.root.clone();
        std::fs::write(dir.join("a.txt"), "a\n").unwrap();
        git(&dir, &["add", "-A"]);
        git(&dir, &["commit", "-qm", "Start"]);
        let origin = dir.with_extension("origin");
        let _ = std::fs::remove_dir_all(&origin);
        git(&dir, &["init", "-q", "--bare", origin.to_str().unwrap()]);
        git(&dir, &["remote", "add", "origin", origin.to_str().unwrap()]);
        git(&dir, &["push", "-q", "-u", "origin", "main"]);
        git(&dir, &["checkout", "-q", "-b", "feature/login-page"]);
        for (f, m) in [("b.txt", "Add the form"), ("c.txt", "Check the password")] {
            std::fs::write(dir.join(f), "x\n").unwrap();
            git(&dir, &["add", "-A"]);
            git(&dir, &["commit", "-qm", m]);
        }
        let state = repo.state().unwrap();
        let d = repo.pr_draft(&state).unwrap();
        assert_eq!((d.base.as_str(), d.title.as_str(), d.commits), ("main", "Login page", 2));
        assert_eq!(d.body, "- Add the form\n- Check the password");
        assert!(d.bases.contains(&"main".to_string()));
        assert!(!repo.is_github());

        // gh creates it (a stand-in here, printing what it was asked).
        use std::os::unix::fs::PermissionsExt;
        let gh = dir.with_extension("gh");
        std::fs::write(&gh, "#!/bin/sh\necho \"$@\" > \"$0.args\"\necho https://github.com/o/r/pull/7\n").unwrap();
        std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();
        // SAFETY: only this test runs gh.
        unsafe { std::env::set_var("MOJIPAD_GH", &gh) };
        let url = repo.create_pr("Login page", "- Add the form", "main", true).unwrap();
        assert_eq!(url, "https://github.com/o/r/pull/7");
        let args = std::fs::read_to_string(dir.with_extension("gh.args")).unwrap();
        assert!(args.starts_with("pr create --title Login page --body - Add the form --base main --draft"), "{args}");

        // On the base branch itself: no PR.
        git(&dir, &["checkout", "-q", "main"]);
        assert!(repo.pr_draft(&repo.state().unwrap()).is_err());
        for p in [origin, gh.clone(), dir.with_extension("gh.args"), dir] {
            let _ = std::fs::remove_dir_all(&p);
            let _ = std::fs::remove_file(&p);
        }
    }

    #[test]
    fn snapshots() {
        let Some(repo) = new_repo("snap") else { return };
        let dir = repo.root.clone();
        std::fs::write(dir.join("a.txt"), "one\n").unwrap();
        std::fs::write(dir.join(".gitignore"), "build/\n").unwrap();
        git(&dir, &["add", "-A"]);
        git(&dir, &["commit", "-qm", "init"]);
        std::fs::write(dir.join("staged.txt"), "staged\n").unwrap();
        git(&dir, &["add", "staged.txt"]);
        let before_status = git(&dir, &["status", "--porcelain"]);

        let t0 = repo.snapshot().unwrap();
        // An agent edits, creates and deletes files.
        std::fs::write(dir.join("a.txt"), "one\ntwo\nthree\n").unwrap();
        std::fs::write(dir.join("new.txt"), "fresh\n").unwrap();
        std::fs::remove_file(dir.join("staged.txt")).unwrap();
        std::fs::create_dir_all(dir.join("build")).unwrap();
        std::fs::write(dir.join("build/out.bin"), "ignored").unwrap();
        let t1 = repo.snapshot().unwrap();
        assert_ne!(t0, t1);
        assert_eq!(repo.snapshot().unwrap(), t1, "same tree, same id");

        let mut d = repo.snapshot_diff(&t0, &t1).unwrap();
        d.sort_by(|a, b| a.0.path.cmp(&b.0.path));
        let got: Vec<(String, Change, usize, usize)> =
            d.iter().map(|(e, a, r)| (repo.rel(&e.path), e.change, *a, *r)).collect();
        assert_eq!(
            got,
            vec![
                ("a.txt".into(), Change::Modified, 2, 0),
                ("new.txt".into(), Change::Added, 1, 0),
                ("staged.txt".into(), Change::Deleted, 0, 1),
            ]
        );
        // The user's staging area is as it was (plus the agent's working-tree edits).
        let after_status = git(&dir, &["diff", "--cached", "--name-only"]);
        assert_eq!(after_status.trim(), "staged.txt", "index untouched: {before_status:?}");

        // Put things back.
        repo.restore_from_snapshot(&t0, &dir.join("a.txt")).unwrap();
        repo.restore_from_snapshot(&t0, &dir.join("new.txt")).unwrap();
        repo.restore_from_snapshot(&t0, &dir.join("staged.txt")).unwrap();
        assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "one\n");
        assert!(!dir.join("new.txt").exists());
        assert_eq!(std::fs::read_to_string(dir.join("staged.txt")).unwrap(), "staged\n");
        assert_eq!(repo.snapshot().unwrap(), t0);
    }

    #[test]
    fn linked_checkout_resolves_main_worktree() {
        let Some(repo) = new_repo("worktree") else { return };
        let root = &repo.root;
        assert!(repo.main_worktree().is_none());
        git(root, &["commit", "--allow-empty", "-qm", "base"]);
        git(root, &["worktree", "add", "-q", "-b", "review", "--", "second checkout"]);
        let linked = Repo::of(&root.join("second checkout")).unwrap();
        assert_eq!(linked.main_worktree().as_ref(), Some(root));
        assert_eq!(repo.worktrees().unwrap(), vec![root.clone(), linked.root.clone()]);
        std::fs::write(linked.root.join("new.txt"), "draft").unwrap();
        let state = linked.state().unwrap();
        assert_eq!(state.branch.as_deref(), Some("review"));
        assert_eq!(state.marks().len(), 1);
        assert!(repo.cmd(&["worktree","remove","--","second checkout"]).is_err());
        std::fs::remove_file(linked.root.join("new.txt")).unwrap();
        git(root, &["worktree","remove","--","second checkout"]);
        assert_eq!(repo.worktrees().unwrap(), vec![root.clone()]);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn git_workflow() {
        let Some(repo) = new_repo("flow") else { return };
        let r = &repo.root;
        let st = repo.state().unwrap();
        assert!(!st.has_head);
        assert_eq!(repo.log(None, 0, 10).unwrap(), Vec::new());

        std::fs::write(r.join("a.txt"), "one\ntwo\n").unwrap();
        std::fs::create_dir_all(r.join("sub dir")).unwrap();
        std::fs::write(r.join("sub dir/b.txt"), "b\n").unwrap();
        let st = repo.state().unwrap();
        assert_eq!(st.untracked.len(), 2);
        assert_eq!(st.branch.as_deref(), Some("main"));
        repo.stage(&[r.join("a.txt"), r.join("sub dir/b.txt")]).unwrap();
        let st = repo.state().unwrap();
        assert_eq!(st.staged.iter().map(|e| e.change).collect::<Vec<_>>(), [Change::Added, Change::Added]);
        repo.unstage(&[r.join("sub dir/b.txt")], st.has_head).unwrap();
        assert_eq!(repo.state().unwrap().untracked.len(), 1);
        repo.commit("first\n\nmore words", false, false, &[]).unwrap();
        let st = repo.state().unwrap();
        assert!(st.has_head && st.staged.is_empty());
        assert_eq!(st.untracked[0].path, r.join("sub dir/b.txt"));

        // Change, commit all tracked changes.
        std::fs::write(r.join("a.txt"), "one\nTWO\n").unwrap();
        assert_eq!(repo.state().unwrap().changes[0].change, Change::Modified);
        let ctx = repo.commit_context(&repo.state().unwrap(), false, 10_000).unwrap();
        assert!(ctx.starts_with("Recent commit subjects:\n- first\n"), "{ctx}");
        assert!(ctx.contains("a.txt") && ctx.contains("-two\n+TWO"), "{ctx}");
        assert!(repo.commit_context(&repo.state().unwrap(), false, 5).unwrap().ends_with("[diff cut short]\n"));
        repo.commit("second", false, true, &[]).unwrap();
        assert!(repo.commit_context(&repo.state().unwrap(), false, 10_000).is_err());
        let log = repo.log(None, 0, 10).unwrap();
        assert_eq!(log.iter().map(|c| c.subject.as_str()).collect::<Vec<_>>(), ["second", "first"]);
        assert_eq!(log[1].body, "more words");
        assert!(log[0].refs.contains("main"));
        assert_eq!(repo.log(Some(&r.join("a.txt")), 1, 10).unwrap().len(), 1, "skip");
        let files = repo.commit_files(&log[0]).unwrap();
        assert_eq!(files, [Entry::new(r.join("a.txt"), Change::Modified)]);
        assert_eq!(repo.commit_files(&log[1]).unwrap().len(), 1, "root commit");
        let parent = repo.parent_of(&log[0]).unwrap();
        assert_eq!(repo.file_at(&parent, &files[0], true).unwrap().as_deref(), Some(&b"one\ntwo\n"[..]));
        assert_eq!(repo.file_at(&parent, &Entry::new(r.join("nope"), Change::Added), false).unwrap(), None);
        assert_eq!(repo.last_message().as_deref(), Some("second"));
        assert_eq!(repo.show(&log[1].id).unwrap().map(|c| c.subject), Some("first".into()));
        repo.commit("second, amended", true, false, &[]).unwrap();
        assert_eq!(repo.log(None, 0, 10).unwrap().len(), 2);

        // Blame.
        std::fs::write(r.join("a.txt"), "one\nTWO\nthree\n").unwrap();
        let b = repo.blame(&r.join("a.txt")).unwrap();
        assert_eq!(b.len(), 3);
        assert_eq!((b[0].summary.as_str(), b[0].author.as_str()), ("first", "Tester"));
        assert_eq!(b[1].summary, "second, amended");
        assert_eq!(b[2].rev, "", "not committed yet");

        // Discard: tracked change and the untracked file.
        let st = repo.state().unwrap();
        let all: Vec<Entry> = st.changes.iter().chain(&st.untracked).cloned().collect();
        repo.discard(&all).unwrap();
        assert_eq!(std::fs::read_to_string(r.join("a.txt")).unwrap(), "one\nTWO\n");
        assert!(!r.join("sub dir/b.txt").exists());
        assert_eq!(repo.state().unwrap(), State { branch: Some("main".into()), has_head: true, ..Default::default() });

        // Branches.
        repo.create_branch("feature/x").unwrap();
        assert!(repo.create_branch("bad name..").is_err());
        let bs = repo.branches().unwrap();
        assert_eq!(bs.iter().find(|b| b.current).map(|b| b.name.as_str()), Some("feature/x"));
        repo.switch(bs.iter().find(|b| b.name == "main").unwrap()).unwrap();
        assert_eq!(repo.state().unwrap().branch.as_deref(), Some("main"));

        // Stash.
        std::fs::write(r.join("a.txt"), "stashed\n").unwrap();
        std::fs::write(r.join("new.txt"), "new\n").unwrap();
        repo.stash_push("wip").unwrap();
        assert!(repo.state().unwrap().changes.is_empty());
        let s = repo.stashes().unwrap();
        assert_eq!(s.len(), 1);
        assert!(s[0].message.contains("wip"), "{}", s[0].message);
        let files = repo.stash_files(0).unwrap();
        assert!(files.iter().any(|e| e.path == r.join("a.txt")), "{files:?}");
        repo.stash_apply(0, true).unwrap();
        assert_eq!(std::fs::read_to_string(r.join("a.txt")).unwrap(), "stashed\n");
        assert!(repo.stashes().unwrap().is_empty());
        let _ = std::fs::remove_dir_all(r);
    }

    #[test]
    fn git_conflicts_and_sync() {
        let Some(repo) = new_repo("merge") else { return };
        let r = &repo.root;
        std::fs::write(r.join("f.txt"), "a\nb\nc\n").unwrap();
        repo.stage(&[r.join("f.txt")]).unwrap();
        repo.commit("base", false, false, &[]).unwrap();
        repo.create_branch("other").unwrap();
        std::fs::write(r.join("f.txt"), "a\nTHEIRS\nc\n").unwrap();
        repo.commit("theirs", false, true, &[]).unwrap();
        repo.switch(&Branch { name: "main".into(), remote: false, current: false, upstream: None }).unwrap();
        std::fs::write(r.join("f.txt"), "a\nOURS\nc\n").unwrap();
        repo.commit("ours", false, true, &[]).unwrap();
        assert!(repo.cmd(&["merge", "other"]).is_err());
        let st = repo.state().unwrap();
        assert_eq!(st.operation, Some(Operation::Merge));
        assert_eq!(st.conflicts, [Entry::new(r.join("f.txt"), Change::Conflicted)]);
        let text = std::fs::read_to_string(r.join("f.txt")).unwrap();
        let c = conflicts(&text);
        assert_eq!(c.len(), 1);
        let span = line_span(&text, c[0].start, c[0].end);
        let fixed = format!("{}{}{}", &text[..span.start], resolution(&text, &c[0], Keep::Both), &text[span.end..]);
        assert_eq!(fixed, "a\nOURS\nTHEIRS\nc\n");
        std::fs::write(r.join("f.txt"), fixed).unwrap();
        repo.resolved(&[r.join("f.txt")]).unwrap();
        repo.continue_op(Operation::Merge).unwrap();
        let st = repo.state().unwrap();
        assert_eq!((st.operation, st.conflicts.len()), (None, 0));
        assert_eq!(repo.log(None, 0, 1).unwrap()[0].parents.len(), 2);

        // Push to and pull from a "remote" (a bare repository).
        let bare = r.with_file_name(format!("{}-bare", r.file_name().unwrap().to_string_lossy()));
        let _ = std::fs::remove_dir_all(&bare);
        git(r, &["init", "-q", "--bare", bare.to_str().unwrap()]);
        git(r, &["remote", "add", "origin", bare.to_str().unwrap()]);
        let st = repo.state().unwrap();
        assert!(st.upstream.is_none());
        repo.push(&st).unwrap();
        let st = repo.state().unwrap();
        assert_eq!(st.upstream.as_deref(), Some("origin/main"));
        std::fs::write(r.join("f.txt"), "local\n").unwrap();
        repo.commit("ahead", false, true, &[]).unwrap();
        repo.fetch().unwrap();
        assert_eq!(repo.state().unwrap().ahead, 1);
        repo.push(&repo.state().unwrap()).unwrap();
        assert_eq!(repo.state().unwrap().ahead, 0);
        assert_eq!(repo.pull().map(|_| ()), Ok(()));
        assert!(repo.branches().unwrap().iter().any(|b| b.remote && b.name == "origin/main"));
        let _ = std::fs::remove_dir_all(r);
        let _ = std::fs::remove_dir_all(&bare);
    }

    #[test]
    fn svn_workflow() {
        let (Some(_), Some(admin)) = (tool("svn"), crate::vcs::find_tool("svnadmin")) else { return };
        let base = std::env::temp_dir().join(format!("mojipad-scm-svn-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let base = crate::file::canonical(&base);
        let server = base.join("server");
        assert!(Command::new(admin).arg("create").arg(&server).status().unwrap().success());
        let url = format!("file://{}", server.to_string_lossy().replace('\\', "/"));
        let url = if cfg!(windows) { url.replacen("file://", "file:///", 1) } else { url };
        let svn = |args: &[&str], dir: &Path| {
            let out = Command::new(tool("svn").unwrap()).args(args).current_dir(dir).output().unwrap();
            assert!(out.status.success(), "svn {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        };
        svn(&["mkdir", "-q", "-m", "layout", &format!("{url}/trunk")], &base);
        svn(&["checkout", "-q", &format!("{url}/trunk"), "wc"], &base);
        let wc = base.join("wc");
        let repo = Repo::of(&wc.join("x.txt")).unwrap();
        assert_eq!((repo.kind, &repo.root), (Kind::Svn, &wc));
        std::fs::write(wc.join("x.txt"), "1\n2\n").unwrap();
        let st = repo.state().unwrap();
        assert_eq!(st.branch.as_deref(), Some("trunk"));
        assert_eq!(st.untracked.len(), 1);
        repo.stage(&[wc.join("x.txt")]).unwrap();
        assert_eq!(repo.state().unwrap().changes[0].change, Change::Added);
        repo.commit("add x", false, false, &[]).unwrap();
        std::fs::write(wc.join("x.txt"), "1\nTWO\n").unwrap();
        repo.commit("change x", false, false, &[wc.join("x.txt")]).unwrap();
        repo.pull().unwrap();
        let log = repo.log(None, 0, 10).unwrap();
        assert_eq!(log.iter().map(|c| c.subject.as_str()).collect::<Vec<_>>(), ["change x", "add x", "layout"]);
        assert!(log[0].time > 1_600_000_000);
        let files = repo.commit_files(&log[0]).unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].path, wc.join("x.txt"));
        let old = repo.file_at(&repo.parent_of(&log[0]).unwrap(), &files[0], true).unwrap();
        assert_eq!(old.as_deref(), Some(&b"1\n2\n"[..]));
        let b = repo.blame(&wc.join("x.txt")).unwrap();
        assert_eq!(b.iter().map(|l| l.rev.as_str()).collect::<Vec<_>>(), ["r2", "r3"]);
        std::fs::write(wc.join("x.txt"), "changed\n").unwrap();
        std::fs::write(wc.join("y.txt"), "new\n").unwrap();
        let st = repo.state().unwrap();
        let all: Vec<Entry> = st.changes.iter().chain(&st.untracked).cloned().collect();
        repo.discard(&all).unwrap();
        assert_eq!(std::fs::read_to_string(wc.join("x.txt")).unwrap(), "1\nTWO\n");
        assert!(!wc.join("y.txt").exists());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn parsing() {
        let root = Path::new("/r");
        let out = b"# branch.oid abc\0# branch.head main\0# branch.upstream origin/main\0# branch.ab +2 -1\0\
1 .M N... 100644 100644 100644 a a src/x y.rs\0\
2 R. N... 100644 100644 100644 a a R100 new.rs\0old.rs\0\
u UU N... 100644 100644 100644 100644 a b c both.rs\0\
? new file.txt\0";
        let st = parse_git_status(out, root);
        assert_eq!((st.branch.as_deref(), st.upstream.as_deref(), st.ahead, st.behind), (Some("main"), Some("origin/main"), 2, 1));
        assert_eq!(st.changes, [Entry::new(root.join("src/x y.rs"), Change::Modified)]);
        assert_eq!(st.staged[0].old, Some(root.join("old.rs")));
        assert_eq!(st.conflicts[0].path, root.join("both.rs"));
        assert_eq!(st.untracked[0].path, root.join("new file.txt"));
        assert_eq!(st.marks().len(), 4);

        let svn = "M       a.c\n?       b.c\nC       c.c\n      C d.c\n      >   local edit, incoming delete\nA  +    e.c\n";
        let st = parse_svn_status(svn, root);
        assert_eq!(st.changes.iter().map(|e| e.change).collect::<Vec<_>>(), [Change::Modified, Change::Added]);
        assert_eq!(st.conflicts.len(), 2);
        assert_eq!(st.untracked.len(), 1);

        assert_eq!(parse_iso("1970-01-02T00:00:01.5Z"), 86_401);
        assert_eq!(ymd_utc(parse_iso("2024-02-29T23:59:59Z")), "2024-02-29");
        assert_eq!(svn_branch("^/branches/foo/src"), "branches/foo");
    }

    #[test]
    fn resolving_every_conflict() {
        let t = "a\n<<<<<<< HEAD\nx1\n=======\ny1\n>>>>>>> b\nmid\n<<<<<<< HEAD\nx2\n||||||| base\nz\n=======\ny2\n>>>>>>> b";
        assert_eq!(resolve_all(t, Keep::Ours), "a\nx1\nmid\nx2");
        assert_eq!(resolve_all(t, Keep::Theirs), "a\ny1\nmid\ny2");
        let c = conflicts(t);
        assert_eq!(lines_of(t, c[1].ours()), "x2\n");
        assert_eq!(lines_of(t, c[0].theirs()), "y1\n");
    }

    #[test]
    fn conflict_blocks() {
        let t = "x\n<<<<<<< HEAD\nmine\n||||||| base\norig\n=======\ntheirs\n>>>>>>> other\ny";
        let c = conflicts(t);
        assert_eq!(c, [Conflict { start: 1, base: Some(3), mid: 5, end: 7 }]);
        assert_eq!(resolution(t, &c[0], Keep::Ours), "mine\n");
        assert_eq!(resolution(t, &c[0], Keep::Theirs), "theirs\n");
        let t2 = "<<<<<<< a\r\nm\r\n=======\r\nt\r\n>>>>>>> b";
        let c2 = conflicts(t2);
        assert_eq!(resolution(t2, &c2[0], Keep::Both), "m\r\nt", "no newline at the end of the file");
        assert_eq!(line_span(t2, c2[0].start, c2[0].end), 0..t2.len());
        assert!(conflicts("<<<<<<<< not\n=======\n").is_empty());
    }
}
