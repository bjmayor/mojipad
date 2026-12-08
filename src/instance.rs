//! Single instance: opening a file while Mojipad runs adds a tab to the
//! running window instead of starting a second app.
//!
//! macOS's LaunchServices already routes Finder opens to the running app,
//! but Windows and Linux start a new process per double-click (several at
//! once when opening a multi-selection), and two processes sharing one
//! session directory would garbage-collect each other's unsaved buffers.
//!
//! The process holding an exclusive lock on `<data dir>/instance.lock` is
//! the primary; it listens on a local socket (Unix socket in the data dir /
//! Windows named pipe). Later processes send their file paths, one per
//! line, and exit.

use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use interprocess::local_socket::{ListenerOptions, Name, Stream, prelude::*};

pub enum Instance {
    /// We are the only instance; call [`Primary::serve`].
    Primary(Primary),
    /// The paths were handed to the running instance; exit.
    Secondary,
}

pub struct Primary {
    _lock: File,
    listener: LocalSocketListener,
}

fn socket_name(data_dir: &Path) -> io::Result<Name<'static>> {
    #[cfg(windows)]
    {
        use interprocess::local_socket::GenericNamespaced;
        use std::hash::{Hash, Hasher};
        // One pipe per data directory (and so per user).
        let mut h = std::collections::hash_map::DefaultHasher::new();
        data_dir.hash(&mut h);
        format!("mojipad-{:016x}", h.finish()).to_ns_name::<GenericNamespaced>()
    }
    #[cfg(not(windows))]
    {
        use interprocess::local_socket::GenericFilePath;
        data_dir.join("instance.sock").to_fs_name::<GenericFilePath>().map(|n| n.into_owned())
    }
}

/// Become the primary instance, or pass `paths` to the running one.
pub fn acquire(data_dir: &Path, paths: &[PathBuf]) -> io::Result<Instance> {
    fs::create_dir_all(data_dir)?;
    let lock = File::options().create(true).truncate(false).write(true).open(data_dir.join("instance.lock"))?;
    match lock.try_lock() {
        Ok(()) => {
            // We hold the lock, so a leftover socket file is stale.
            let listener =
                ListenerOptions::new().name(socket_name(data_dir)?).try_overwrite(true).create_sync()?;
            Ok(Instance::Primary(Primary { _lock: lock, listener }))
        }
        Err(fs::TryLockError::WouldBlock) => {
            send(data_dir, paths)?;
            Ok(Instance::Secondary)
        }
        Err(fs::TryLockError::Error(e)) => Err(e),
    }
}

/// Hand `paths` to the primary. It may still be starting up, so retry for a
/// few seconds.
fn send(data_dir: &Path, paths: &[PathBuf]) -> io::Result<()> {
    let start = Instant::now();
    let mut stream = loop {
        match Stream::connect(socket_name(data_dir)?) {
            Ok(s) => break s,
            Err(e) if start.elapsed() > Duration::from_secs(5) => return Err(e),
            Err(_) => std::thread::sleep(Duration::from_millis(50)),
        }
    };
    let mut msg = String::new();
    for p in paths {
        // The primary has a different working directory.
        let abs = std::path::absolute(p).unwrap_or_else(|_| p.clone());
        msg.push_str(&abs.to_string_lossy());
        msg.push('\n');
    }
    // An empty message just brings the window to the front.
    msg.push('\n');
    stream.write_all(msg.as_bytes())?;
    stream.flush()
}

impl Primary {
    /// Accept other instances on a background thread; `on_open` gets each
    /// request's paths (possibly none: "show the window").
    pub fn serve(self, on_open: impl Fn(Vec<PathBuf>) + Send + 'static) {
        std::thread::Builder::new()
            .name("single-instance".into())
            .spawn(move || {
                let _lock = self._lock;
                for conn in self.listener.incoming().flatten() {
                    let mut paths = Vec::new();
                    for line in BufReader::new(conn).lines() {
                        let Ok(line) = line else { break };
                        if line.is_empty() {
                            break;
                        }
                        paths.push(PathBuf::from(line));
                    }
                    on_open(paths);
                }
            })
            .expect("spawn single-instance thread");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn second_instance_hands_over_paths() {
        let dir = std::env::temp_dir().join(format!("mojipad-instance-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);

        let Instance::Primary(primary) = acquire(&dir, &[]).unwrap() else { panic!("first is primary") };
        let (tx, rx) = mpsc::channel();
        primary.serve(move |p| tx.send(p).unwrap());

        let files = vec![dir.join("a.txt"), dir.join("中文 名.txt")];
        assert!(matches!(acquire(&dir, &files).unwrap(), Instance::Secondary));
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), files);

        assert!(matches!(acquire(&dir, &[]).unwrap(), Instance::Secondary));
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), Vec::<PathBuf>::new());
    }
}
