//! Read-only Git and SVN information for a file, through the installed
//! `git` / `svn` commands: the last committed version (for change marks and
//! "compare with last commit"), the branch, and who last changed a line.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Git,
    Svn,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::Git => "Git",
            Kind::Svn => "SVN",
        }
    }
}

/// The working copy a file is in, found by looking for `.git` / `.svn`.
pub fn kind_of(file: &Path) -> Option<Kind> {
    let mut dir = file.parent();
    while let Some(d) = dir {
        if d.join(".git").exists() {
            return Some(Kind::Git);
        }
        if d.join(".svn").is_dir() {
            return Some(Kind::Svn);
        }
        dir = d.parent();
    }
    None
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Status {
    pub kind: Kind,
    /// Branch name (Git), or branch/tag/trunk (SVN).
    pub branch: Option<String>,
    /// The last committed version (Git `HEAD`, SVN `BASE`); `None` if the
    /// file isn't under version control yet.
    pub base: Option<Vec<u8>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Blame {
    pub rev: String,
    pub author: String,
    /// "YYYY-MM-DD".
    pub date: Option<String>,
    pub summary: Option<String>,
    /// The line has changes not committed yet.
    pub uncommitted: bool,
}

/// Version-control status of `file`, or `None` outside a working copy (or
/// when `git`/`svn` isn't installed).
pub fn status(file: &Path) -> Option<Status> {
    let kind = kind_of(file)?;
    let (dir, name) = split(file)?;
    Some(match kind {
        Kind::Git => {
            let git = tool("git")?;
            let base = run(&git, &["show", &format!("HEAD:./{name}")], dir).ok();
            let branch = run(&git, &["symbolic-ref", "--short", "-q", "HEAD"], dir)
                .or_else(|_| run(&git, &["rev-parse", "--short", "HEAD"], dir))
                .ok()
                .map(|b| String::from_utf8_lossy(&b).trim().to_string())
                .filter(|b| !b.is_empty());
            Status { kind, branch, base }
        }
        Kind::Svn => {
            let svn = tool("svn")?;
            let base = run(&svn, &["cat", "-r", "BASE", "--", &name], dir).ok();
            let url = run(&svn, &["info", "--show-item", "relative-url", "--", &name], dir).ok();
            let branch = url.map(|u| svn_branch(String::from_utf8_lossy(&u).trim()));
            Status { kind, branch, base }
        }
    })
}

/// Who last changed line `line` (0-based) of the file as saved on disk.
pub fn blame(file: &Path, line: usize) -> Result<Option<Blame>, String> {
    let kind = kind_of(file).ok_or("not in a working copy")?;
    let (dir, name) = split(file).ok_or("bad path")?;
    let n = line + 1;
    match kind {
        Kind::Git => {
            let git = tool("git").ok_or("git isn't installed")?;
            let out = run(&git, &["blame", "--porcelain", "-L", &format!("{n},{n}"), "--", &name], dir)?;
            Ok(parse_git_blame(&String::from_utf8_lossy(&out)))
        }
        Kind::Svn => {
            let svn = tool("svn").ok_or("svn isn't installed")?;
            let out = run(&svn, &["blame", "-v", "--", &name], dir)?;
            let text = String::from_utf8_lossy(&out);
            let Some(l) = text.lines().nth(line) else { return Ok(None) };
            let mut it = l.split_whitespace();
            let (Some(rev), Some(author)) = (it.next(), it.next()) else { return Ok(None) };
            let uncommitted = rev == "-";
            Ok(Some(Blame {
                rev: if uncommitted { String::new() } else { format!("r{rev}") },
                author: if uncommitted { String::new() } else { author.to_string() },
                date: if uncommitted { None } else { it.next().map(str::to_string) },
                summary: None,
                uncommitted,
            }))
        }
    }
}

fn parse_git_blame(out: &str) -> Option<Blame> {
    let mut lines = out.lines();
    let sha = lines.next()?.split(' ').next()?.to_string();
    let mut b = Blame {
        uncommitted: sha.bytes().all(|c| c == b'0'),
        rev: sha.chars().take(8).collect(),
        author: String::new(),
        date: None,
        summary: None,
    };
    for l in lines {
        if let Some(a) = l.strip_prefix("author ") {
            b.author = a.to_string();
        } else if let Some(t) = l.strip_prefix("author-time ") {
            b.date = t.trim().parse::<i64>().ok().map(crate::scm::ymd);
        } else if let Some(s) = l.strip_prefix("summary ") {
            b.summary = Some(s.to_string());
        } else if l.starts_with('\t') {
            break;
        }
    }
    Some(b)
}

/// "^/branches/foo/src/x.rs" → "branches/foo"; "^/trunk/x" → "trunk".
fn svn_branch(url: &str) -> String {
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

/// Unix time → "YYYY-MM-DD" (UTC).
#[cfg(test)]
fn ymd(t: i64) -> String {
    // Howard Hinnant's civil_from_days.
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

fn split(file: &Path) -> Option<(&Path, String)> {
    Some((file.parent()?, file.file_name()?.to_string_lossy().into_owned()))
}

fn run(tool: &Path, args: &[&str], dir: &Path) -> Result<Vec<u8>, String> {
    let mut cmd = Command::new(tool);
    cmd.args(args).current_dir(dir).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    // Plain output whatever the user's settings.
    cmd.env("LC_ALL", "C").env("GIT_PAGER", "cat").env("GIT_OPTIONAL_LOCKS", "0");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let out = cmd.output().map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(out.stdout)
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

/// Find `git` / `svn`. Apps started from Finder get a minimal PATH, so the
/// usual install locations are searched too.
pub fn tool(name: &str) -> Option<PathBuf> {
    static GIT: OnceLock<Option<PathBuf>> = OnceLock::new();
    static SVN: OnceLock<Option<PathBuf>> = OnceLock::new();
    let cell = match name {
        "git" => &GIT,
        "svn" => &SVN,
        _ => return find_tool(name),
    };
    cell.get_or_init(|| find_tool(name)).clone()
}

pub fn find_tool(name: &str) -> Option<PathBuf> {
    let exe = if cfg!(windows) { format!("{name}.exe") } else { name.to_string() };
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect()).unwrap_or_default();
    if cfg!(windows) {
        for d in [r"C:\Program Files\Git\cmd", r"C:\Program Files\TortoiseSVN\bin", r"C:\Program Files\SlikSvn\bin"] {
            dirs.push(d.into());
        }
    } else {
        for d in ["/opt/homebrew/bin", "/usr/local/bin", "/opt/local/bin", "/usr/bin"] {
            dirs.push(d.into());
        }
    }
    // Per-user tool folders (language servers live here).
    if let Some(home) = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from) {
        for d in [".cargo/bin", "go/bin", ".local/bin", ".npm-global/bin", ".bun/bin", ".deno/bin"] {
            dirs.push(home.join(d));
        }
    }
    if let Some(appdata) = std::env::var_os("APPDATA").map(PathBuf::from) {
        dirs.push(appdata.join("npm"));
    }
    let cmd = if cfg!(windows) { format!("{name}.cmd") } else { exe.clone() };
    dirs.into_iter().flat_map(|d| [d.join(&exe), d.join(&cmd)]).find(|p| p.is_file() && usable(p))
}

/// macOS's /usr/bin/git is a stub that pops up an "install developer tools"
/// dialog when they're missing; don't run it then.
fn usable(p: &Path) -> bool {
    if cfg!(target_os = "macos") && p.starts_with("/usr/bin") {
        return Path::new("/Library/Developer/CommandLineTools/usr/bin").exists()
            || Path::new("/Applications/Xcode.app").exists();
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn sh(tool: &Path, args: &[&str], dir: &Path) {
        run(tool, args, dir).unwrap_or_else(|e| panic!("{args:?}: {e}"));
    }

    #[test]
    fn dates_and_branch_names() {
        assert_eq!(ymd(0), "1970-01-01");
        assert_eq!(ymd(1_765_152_000), "2025-12-08");
        assert_eq!(svn_branch("^/trunk/src/a.rs"), "trunk");
        assert_eq!(svn_branch("^/project/branches/fix-1/a.rs"), "branches/fix-1");
    }

    #[test]
    fn git_status_and_blame() {
        let Some(git) = tool("git") else { return };
        let dir = std::env::temp_dir().join(format!("mojipad-git-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("sub")).unwrap();
        sh(&git, &["init", "-q", "-b", "main"], &dir);
        sh(&git, &["config", "user.name", "Tester"], &dir);
        sh(&git, &["config", "user.email", "t@example.com"], &dir);
        let file = dir.join("sub/a.txt");
        fs::write(&file, "one\ntwo\n").unwrap();
        sh(&git, &["add", "."], &dir);
        sh(&git, &["commit", "-q", "-m", "first commit"], &dir);
        fs::write(&file, "one\nTWO\nthree\n").unwrap();

        let st = status(&file).unwrap();
        assert_eq!(st.kind, Kind::Git);
        assert_eq!(st.branch.as_deref(), Some("main"));
        assert_eq!(st.base.as_deref(), Some(&b"one\ntwo\n"[..]));

        let b = blame(&file, 0).unwrap().unwrap();
        assert_eq!((b.author.as_str(), b.summary.as_deref(), b.uncommitted), ("Tester", Some("first commit"), false));
        assert!(blame(&file, 1).unwrap().unwrap().uncommitted);

        // Untracked: no base.
        let new = dir.join("new.txt");
        fs::write(&new, "x").unwrap();
        assert_eq!(status(&new).unwrap().base, None);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn svn_status_and_blame() {
        let (Some(svn), Some(admin)) = (tool("svn"), find_tool("svnadmin")) else { return };
        let root = std::env::temp_dir().join(format!("mojipad-svn-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        sh(&admin, &["create", "repo"], &root);
        let url = format!("file://{}/repo", root.display());
        sh(&svn, &["mkdir", "-q", "-m", "layout", &format!("{url}/trunk")], &root);
        sh(&svn, &["checkout", "-q", &format!("{url}/trunk"), "wc"], &root);
        let wc = root.join("wc");
        let file = wc.join("a.txt");
        fs::write(&file, "one\ntwo\n").unwrap();
        sh(&svn, &["add", "-q", "a.txt"], &wc);
        sh(&svn, &["commit", "-q", "-m", "first", "--username", "tester"], &wc);
        fs::write(&file, "one\nTWO\n").unwrap();

        let st = status(&file).unwrap();
        assert_eq!(st.kind, Kind::Svn);
        assert_eq!(st.branch.as_deref(), Some("trunk"));
        assert_eq!(st.base.as_deref(), Some(&b"one\ntwo\n"[..]));
        let b = blame(&file, 0).unwrap().unwrap();
        assert_eq!(b.rev, "r2");
        assert!(blame(&file, 1).unwrap().unwrap().uncommitted);
        let _ = fs::remove_dir_all(&root);
    }
}
