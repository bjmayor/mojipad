//! Files on other machines, over the system's `ssh`: the user's
//! `~/.ssh/config`, keys and agent work as in their terminal, and nothing
//! is installed on the server. A remote file is copied into a cache folder
//! (`<cache>/<host>/<path>`), edited there, and copied back on save — after
//! checking nobody changed it on the server meanwhile.

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

use serde::{Deserialize, Serialize};

/// A file on a server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    /// "host" or "user@host", as ssh takes it (aliases from ~/.ssh/config work).
    pub host: String,
    pub port: Option<u16>,
    /// Absolute, or starting with "~/".
    pub path: String,
}

impl Target {
    /// `ssh://[user@]host[:port]/path` or `[user@]host:/path` (`host:~/x` too).
    pub fn parse(s: &str) -> Option<Target> {
        let s = s.trim();
        if let Some(rest) = s.strip_prefix("ssh://") {
            let (auth, path) = rest.split_once('/')?;
            let (host, port) = match auth.rsplit_once(':') {
                Some((h, p)) if !h.is_empty() => (h, Some(p.parse().ok()?)),
                _ => (auth, None),
            };
            let path = if let Some(home) = path.strip_prefix('~') { format!("~{home}") } else { format!("/{path}") };
            return Target::new(host, port, path);
        }
        // scp style: host:/path — not C:\ or C:/ (Windows drives).
        let (host, path) = s.split_once(':')?;
        if host.len() < 2 || host.contains(['/', '\\', ' ']) || !(path.starts_with('/') || path.starts_with("~/")) {
            return None;
        }
        Target::new(host, None, path.to_string())
    }

    fn new(host: &str, port: Option<u16>, path: String) -> Option<Target> {
        let ok_host = !host.is_empty() && !host.starts_with('-') && host.chars().all(|c| c.is_alphanumeric() || "@.-_".contains(c));
        let ok_path = path.len() > 1 && !path.ends_with('/') && !path.split('/').any(|c| c == "..");
        (ok_host && ok_path).then(|| Target { host: host.into(), port, path })
    }

    /// `ssh://user@host:port/path`.
    pub fn url(&self) -> String {
        let port = self.port.map(|p| format!(":{p}")).unwrap_or_default();
        let path = self.path.strip_prefix('/').unwrap_or(&self.path);
        format!("ssh://{}{port}/{path}", self.host)
    }

    /// "user@host" (and port) as shown.
    pub fn place(&self) -> String {
        match self.port {
            Some(p) => format!("{}:{p}", self.host),
            None => self.host.clone(),
        }
    }

    pub fn file_name(&self) -> &str {
        self.path.rsplit('/').next().unwrap_or(&self.path)
    }

    /// Where the local copy goes under `root`.
    pub fn cache_path(&self, root: &Path) -> PathBuf {
        let host = match self.port {
            Some(p) => format!("{}#{p}", self.host),
            None => self.host.clone(),
        };
        let mut p = root.join(host);
        for c in self.path.split('/').filter(|c| !c.is_empty()) {
            p.push(c);
        }
        p
    }

    /// The remote file a local copy under `root` stands for.
    pub fn from_cache(root: &Path, local: &Path) -> Option<Target> {
        let rel = local.strip_prefix(root).ok()?;
        let mut parts = rel.components().map(|c| c.as_os_str().to_string_lossy().into_owned());
        let host = parts.next()?;
        let rest: Vec<String> = parts.collect();
        if rest.is_empty() {
            return None;
        }
        let (host, port) = match host.split_once('#') {
            Some((h, p)) => (h.to_string(), Some(p.parse().ok()?)),
            None => (host, None),
        };
        let path = if rest[0] == "~" { rest.join("/") } else { format!("/{}", rest.join("/")) };
        Some(Target { host, port, path })
    }
}

/// The path for the remote shell: single-quoted, "~/" left for it to expand.
pub fn quote(path: &str) -> String {
    let q = |s: &str| format!("'{}'", s.replace('\'', r"'\''"));
    match path.strip_prefix("~/") {
        Some(rest) => format!("~/{}", q(rest)),
        None => q(path),
    }
}

/// What the server said about the file when it was copied.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stat {
    pub size: u64,
    /// Seconds since 1970.
    pub mtime: u64,
}

/// Kept next to a local copy (`<copy>.mojipad-remote`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Meta {
    pub stat: Stat,
    /// Only the end of the file was copied.
    pub partial: bool,
    /// Bytes of the local copy then (following a log appends to it).
    pub local_len: u64,
}

fn meta_path(local: &Path) -> PathBuf {
    let mut s = local.as_os_str().to_owned();
    s.push(".mojipad-remote");
    PathBuf::from(s)
}

pub fn load_meta(local: &Path) -> Option<Meta> {
    serde_json::from_slice(&fs::read(meta_path(local)).ok()?).ok()
}

pub fn save_meta(local: &Path, m: &Meta) {
    if let Ok(b) = serde_json::to_vec(m) {
        let _ = fs::write(meta_path(local), b);
    }
}

/// Runs ssh. `MOJIPAD_SSH` replaces the program (tests).
#[derive(Clone, Debug)]
pub struct Ssh {
    program: PathBuf,
}

impl Default for Ssh {
    fn default() -> Self {
        Ssh { program: std::env::var_os("MOJIPAD_SSH").map_or_else(|| PathBuf::from("ssh"), PathBuf::from) }
    }
}

impl Ssh {
    fn command(&self, t: &Target, remote: &str) -> Command {
        let mut c = Command::new(&self.program);
        // No prompts: key or agent logins only (a prompt would hang).
        c.args(["-o", "BatchMode=yes", "-o", "ConnectTimeout=10", "-o", "ServerAliveInterval=15", "-C"]);
        // One connection for all of a host's commands.
        if cfg!(unix) {
            let dir = std::env::temp_dir().join("mojipad-ssh");
            let _ = fs::create_dir_all(&dir);
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = fs::set_permissions(&dir, fs::Permissions::from_mode(0o700));
            }
            c.arg("-o").arg("ControlMaster=auto").arg("-o").arg(format!("ControlPath={}/%C", dir.display())).arg("-o").arg("ControlPersist=120");
        }
        if let Some(p) = t.port {
            c.arg("-p").arg(p.to_string());
        }
        c.arg("--").arg(&t.host).arg(remote);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            c.creation_flags(0x0800_0000);
        }
        c
    }

    fn run(&self, t: &Target, remote: &str, input: Option<&[u8]>) -> Result<Vec<u8>, String> {
        let mut c = self.command(t, remote);
        c.stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() }).stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = c.spawn().map_err(|e| format!("ssh: {e}"))?;
        if let (Some(data), Some(mut stdin)) = (input, child.stdin.take()) {
            stdin.write_all(data).map_err(|e| format!("ssh: {e}"))?;
        }
        let out = child.wait_with_output().map_err(|e| format!("ssh: {e}"))?;
        if out.status.success() {
            return Ok(out.stdout);
        }
        Err(explain(&String::from_utf8_lossy(&out.stderr), &t.host))
    }

    /// Size and modification time (GNU or BSD stat).
    pub fn stat(&self, t: &Target) -> Result<Stat, String> {
        let p = quote(&t.path);
        let out = self.run(t, &format!("stat -c '%s %Y' -- {p} 2>/dev/null || stat -f '%z %m' -- {p}"), None)?;
        let s = String::from_utf8_lossy(&out);
        let mut it = s.split_whitespace().map(|x| x.parse::<u64>());
        match (it.next(), it.next()) {
            (Some(Ok(size)), Some(Ok(mtime))) => Ok(Stat { size, mtime }),
            _ => Err(format!("{} isn't a file on {}", t.path, t.place())),
        }
    }

    /// Copy the file to `local` (only its last `max` bytes when bigger).
    pub fn fetch(&self, t: &Target, local: &Path, max: u64) -> Result<Meta, String> {
        let stat = self.stat(t)?;
        let p = quote(&t.path);
        let partial = stat.size > max;
        let cmd = if partial { format!("tail -c {max} -- {p}") } else { format!("cat -- {p}") };
        let bytes = self.run(t, &cmd, None)?;
        if let Some(d) = local.parent() {
            fs::create_dir_all(d).map_err(|e| e.to_string())?;
        }
        crate::file::write(local, &bytes).map_err(|e| e.to_string())?;
        let meta = Meta { stat, partial, local_len: bytes.len() as u64 };
        save_meta(local, &meta);
        Ok(meta)
    }

    /// Write `bytes` to the server's file, unless it changed since `since`
    /// (then `Err(Conflict)`); `since` None overwrites. The new stat.
    pub fn upload(&self, t: &Target, bytes: &[u8], since: Option<Stat>) -> Result<Stat, Upload> {
        if let Some(was) = since {
            match self.stat(t) {
                Ok(now) if now != was => return Err(Upload::Conflict(now)),
                Ok(_) => {}
                Err(e) => return Err(Upload::Failed(e)),
            }
        }
        // In place (keeps the file's owner and permissions).
        self.run(t, &format!("cat > {}", quote(&t.path)), Some(bytes)).map_err(Upload::Failed)?;
        self.stat(t).map_err(Upload::Failed)
    }

    /// Append what's added to the file from byte `from` on to `local`,
    /// until the child is killed (following a log).
    pub fn follow(&self, t: &Target, from: u64, local: &Path) -> Result<Child, String> {
        let mut c = self.command(t, &format!("tail -c +{} -F -- {} 2>/dev/null", from + 1, quote(&t.path)));
        c.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
        let mut child = c.spawn().map_err(|e| format!("ssh: {e}"))?;
        let mut out = child.stdout.take().ok_or("ssh: no output")?;
        let mut file = fs::OpenOptions::new().append(true).open(local).map_err(|e| e.to_string())?;
        std::thread::spawn(move || {
            let mut buf = vec![0u8; 64 << 10];
            while let Ok(n) = out.read(&mut buf) {
                if n == 0 || file.write_all(&buf[..n]).is_err() {
                    break;
                }
            }
        });
        Ok(child)
    }
}

#[derive(Debug, PartialEq)]
pub enum Upload {
    /// Changed on the server since it was copied.
    Conflict(Stat),
    Failed(String),
}

/// ssh's complaint, in a sentence (with what to do about it).
fn explain(stderr: &str, host: &str) -> String {
    let e = stderr.trim();
    let last = e.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("").trim().to_string();
    if e.contains("Permission denied (publickey") || e.contains("Host key verification failed") || e.contains("password") {
        format!("{last} — log in once with `ssh {host}` in a terminal (Mojipad uses keys and the ssh agent, not passwords)")
    } else if e.contains("No such file") {
        "no such file on the server".into()
    } else if last.is_empty() {
        "ssh failed".into()
    } else {
        last
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn targets() {
        let t = Target::parse("ssh://deploy@web1:2222/var/log/app.log").unwrap();
        assert_eq!((t.host.as_str(), t.port, t.path.as_str()), ("deploy@web1", Some(2222), "/var/log/app.log"));
        assert_eq!(t.url(), "ssh://deploy@web1:2222/var/log/app.log");
        assert_eq!(t.place(), "deploy@web1:2222");
        assert_eq!(Target::parse("web1:/etc/nginx/nginx.conf").unwrap().path, "/etc/nginx/nginx.conf");
        assert_eq!(Target::parse("web1:~/notes.txt").unwrap().path, "~/notes.txt");
        assert_eq!(Target::parse("ssh://web1/~/notes.txt").unwrap().path, "~/notes.txt");
        for bad in ["C:/Users/x.txt", r"C:\x.txt", "web1:relative.txt", "-oProxyCommand=x:/etc/passwd", "web1:/etc/", "web1:/a/../b", "ssh://web1"] {
            assert!(Target::parse(bad).is_none(), "{bad}");
        }
        let root = Path::new("/data/remote");
        for t in [t.clone(), Target::parse("web1:~/a b/c.txt").unwrap()] {
            assert_eq!(Target::from_cache(root, &t.cache_path(root)), Some(t));
        }
        assert!(Target::from_cache(root, Path::new("/elsewhere/x")).is_none());
        assert_eq!(quote("/it's here.txt"), r"'/it'\''s here.txt'");
        assert_eq!(quote("~/a b"), "~/'a b'");
    }

    /// A stand-in for ssh: runs the remote command here.
    #[cfg(unix)]
    fn fake_ssh(dir: &Path) -> Ssh {
        use std::os::unix::fs::PermissionsExt;
        let p = dir.join("fake-ssh");
        fs::write(&p, "#!/bin/sh\n# ssh [options] -- host command\nwhile [ \"$1\" != \"--\" ]; do shift; done\nshift 2\nexec sh -c \"$1\"\n").unwrap();
        fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
        Ssh { program: p }
    }

    #[cfg(unix)]
    #[test]
    fn copy_edit_save_back() {
        let d = std::env::temp_dir().join(format!("mojipad-remote-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(d.join("server/it's dir")).unwrap();
        let remote = d.join("server/it's dir/app.log");
        fs::write(&remote, "line 1\nline 2\nline 3\n").unwrap();
        let ssh = fake_ssh(&d);
        let t = Target { host: "web1".into(), port: None, path: remote.to_string_lossy().into_owned() };
        let local = t.cache_path(&d.join("cache"));

        let m = ssh.fetch(&t, &local, 1 << 20).unwrap();
        assert_eq!(fs::read_to_string(&local).unwrap(), "line 1\nline 2\nline 3\n");
        assert_eq!((m.stat.size, m.partial), (21, false));
        assert_eq!(load_meta(&local), Some(m));
        // Only the end of a big file.
        let tail = ssh.fetch(&t, &d.join("tail.log"), 7).unwrap();
        assert!(tail.partial);
        assert_eq!(fs::read_to_string(d.join("tail.log")).unwrap(), "line 3\n");

        // Saved back; refused when the server's copy changed meanwhile.
        let st = ssh.upload(&t, b"edited\n", Some(m.stat)).unwrap();
        assert_eq!(fs::read_to_string(&remote).unwrap(), "edited\n");
        std::thread::sleep(std::time::Duration::from_millis(1100));
        fs::write(&remote, "someone else\n").unwrap();
        assert!(matches!(ssh.upload(&t, b"mine\n", Some(st)), Err(Upload::Conflict(_))));
        assert_eq!(fs::read_to_string(&remote).unwrap(), "someone else\n");
        ssh.upload(&t, b"mine\n", None).unwrap();
        assert_eq!(fs::read_to_string(&remote).unwrap(), "mine\n");

        // Following: what's appended on the server arrives here.
        fs::write(&local, "mine\n").unwrap();
        let mut child = ssh.follow(&t, 5, &local).unwrap();
        fs::OpenOptions::new().append(true).open(&remote).unwrap().write_all(b"new line\n").unwrap();
        let mut ok = false;
        for _ in 0..50 {
            std::thread::sleep(std::time::Duration::from_millis(100));
            if fs::read_to_string(&local).unwrap() == "mine\nnew line\n" {
                ok = true;
                break;
            }
        }
        let _ = child.kill();
        let _ = child.wait();
        assert!(ok, "{:?}", fs::read_to_string(&local));
        assert!(ssh.stat(&Target { path: "/nope/none".into(), ..t.clone() }).is_err());
        let _ = fs::remove_dir_all(&d);
    }
}
