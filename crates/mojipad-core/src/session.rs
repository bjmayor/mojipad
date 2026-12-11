//! Hot exit: the open tabs, including unsaved text, survive quitting,
//! crashes and reboots.
//!
//! Layout of the session directory:
//! - `session.json` — the tab list (written last, atomically)
//! - `buf-<id>.txt` — UTF-8 contents of each tab with unsaved changes

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::encoding::{LineEnding, TextEncoding};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Session {
    pub tabs: Vec<SessionTab>,
    pub active: usize,
    /// The folder open in the sidebar.
    #[serde(default)]
    pub folder: Option<PathBuf>,
    /// Its expanded subfolders.
    #[serde(default)]
    pub expanded: Vec<PathBuf>,
    #[serde(default)]
    pub sidebar_hidden: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SessionTab {
    /// Stable id; also names the buffer file.
    pub id: u64,
    pub path: Option<PathBuf>,
    /// WHATWG encoding name, e.g. "GBK".
    pub encoding: String,
    #[serde(default)]
    pub bom: bool,
    /// "LF" / "CRLF" / "CR".
    pub line_ending: String,
    /// Unsaved changes are stored in `buf-<id>.txt`.
    pub dirty: bool,
    /// Cursor (0-based line, column).
    #[serde(default)]
    pub cursor: (u32, u32),
    /// Size/mtime of the file when it was last loaded or saved, to tell on
    /// restore whether the file changed underneath an unsaved buffer.
    #[serde(default)]
    pub disk_len: Option<u64>,
    #[serde(default)]
    pub disk_mtime_ms: Option<u128>,
}

impl SessionTab {
    pub fn text_encoding(&self) -> TextEncoding {
        TextEncoding {
            encoding: encoding_rs::Encoding::for_label(self.encoding.as_bytes()).unwrap_or(encoding_rs::UTF_8),
            bom: self.bom,
        }
    }

    pub fn line_ending(&self) -> LineEnding {
        match self.line_ending.as_str() {
            "CRLF" => LineEnding::CrLf,
            "CR" => LineEnding::Cr,
            _ => LineEnding::Lf,
        }
    }
}

/// Where a project's layout is kept once its window closes.
pub fn project_layout_file(data_dir: &Path, folder: &Path) -> PathBuf {
    // FNV-1a of the path: stable across runs and platforms.
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in folder.to_string_lossy().as_bytes() {
        h = (h ^ *b as u64).wrapping_mul(0x0100_0000_01b3);
    }
    let name: String = folder
        .file_name()
        .map(|n| n.to_string_lossy().chars().map(|c| if c.is_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).take(40).collect())
        .unwrap_or_default();
    data_dir.join("project-layouts").join(format!("{name}-{h:016x}.json"))
}

/// Keep a project's layout (its files, cursors, expanded folders) for the
/// next time it opens. Unsaved text isn't kept: the files reopen from disk.
pub fn save_project_layout(data_dir: &Path, session: &Session) -> io::Result<()> {
    let Some(folder) = session.folder.as_ref() else { return Ok(()) };
    let mut tabs = Vec::new();
    let mut active = 0;
    for (i, t) in session.tabs.iter().enumerate() {
        if t.path.is_none() {
            continue;
        }
        if i == session.active {
            active = tabs.len();
        }
        tabs.push(SessionTab { dirty: false, disk_len: None, disk_mtime_ms: None, ..t.clone() });
    }
    let layout = Session { tabs, active, ..session.clone() };
    let file = project_layout_file(data_dir, folder);
    if let Some(d) = file.parent() {
        fs::create_dir_all(d)?;
    }
    let json = serde_json::to_vec_pretty(&layout).map_err(io::Error::other)?;
    crate::file::write(&file, &json).map(|_| ())
}

/// The layout `folder` had when its window last closed.
pub fn load_project_layout(data_dir: &Path, folder: &Path) -> Option<Session> {
    let data = fs::read(project_layout_file(data_dir, folder)).ok()?;
    serde_json::from_slice::<Session>(&data).ok().filter(|s| s.folder.as_deref() == Some(folder))
}

pub struct SessionStore {
    dir: PathBuf,
}

impl SessionStore {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn index(&self) -> PathBuf {
        self.dir.join("session.json")
    }

    fn buffer_path(&self, id: u64) -> PathBuf {
        self.dir.join(format!("buf-{id}.txt"))
    }

    pub fn load(&self) -> Option<Session> {
        let data = fs::read(self.index()).ok()?;
        serde_json::from_slice(&data).ok()
    }

    /// Unsaved text of a tab, if it was stored.
    pub fn buffer(&self, id: u64) -> Option<String> {
        fs::read_to_string(self.buffer_path(id)).ok()
    }

    /// Store the text of one dirty tab. Call before [`Self::save_index`].
    pub fn save_buffer(&self, id: u64, text: &str) -> io::Result<()> {
        fs::create_dir_all(&self.dir)?;
        crate::file::write(&self.buffer_path(id), text.as_bytes()).map(|_| ())
    }

    /// Write the tab list and delete buffer files no dirty tab refers to.
    pub fn save_index(&self, session: &Session) -> io::Result<()> {
        fs::create_dir_all(&self.dir)?;
        let json = serde_json::to_vec_pretty(session).map_err(io::Error::other)?;
        crate::file::write(&self.index(), &json)?;
        let keep: Vec<String> =
            session.tabs.iter().filter(|t| t.dirty).map(|t| format!("buf-{}.txt", t.id)).collect();
        if let Ok(entries) = fs::read_dir(&self.dir) {
            for e in entries.flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                if name.starts_with("buf-") && name.ends_with(".txt") && !keep.contains(&name) {
                    let _ = fs::remove_file(e.path());
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_layouts_keep_files_not_unsaved_text() {
        let dir = std::env::temp_dir().join(format!("mojipad-layout-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let tab = |id: u64, path: Option<&str>, dirty: bool| SessionTab {
            id,
            path: path.map(PathBuf::from),
            encoding: "UTF-8".into(),
            bom: false,
            line_ending: "LF".into(),
            dirty,
            cursor: (id as u32, 1),
            disk_len: Some(3),
            disk_mtime_ms: Some(5),
        };
        let folder = PathBuf::from("/work/shop");
        let s = Session {
            tabs: vec![tab(1, None, true), tab(2, Some("/work/shop/a.rs"), true), tab(3, Some("/work/shop/b.rs"), false)],
            active: 2,
            folder: Some(folder.clone()),
            expanded: vec![PathBuf::from("/work/shop/src")],
            sidebar_hidden: false,
        };
        save_project_layout(&dir, &s).unwrap();
        let l = load_project_layout(&dir, &folder).unwrap();
        assert_eq!(l.tabs.iter().map(|t| t.id).collect::<Vec<_>>(), [2, 3], "untitled tabs aren't kept");
        assert!(l.tabs.iter().all(|t| !t.dirty && t.disk_len.is_none()));
        assert_eq!((l.active, l.tabs[1].cursor), (1, (3, 1)));
        assert_eq!(l.expanded, s.expanded);
        assert!(load_project_layout(&dir, Path::new("/work/other")).is_none());
        assert_ne!(project_layout_file(&dir, &folder), project_layout_file(&dir, Path::new("/elsewhere/shop")));
        let _ = fs::remove_dir_all(&dir);
    }

    fn tab(id: u64, dirty: bool) -> SessionTab {
        SessionTab {
            id,
            path: Some(PathBuf::from(format!("/tmp/{id}.txt"))),
            encoding: "GBK".into(),
            bom: false,
            line_ending: "CRLF".into(),
            dirty,
            cursor: (3, 4),
            disk_len: Some(10),
            disk_mtime_ms: Some(1),
        }
    }

    #[test]
    fn roundtrip_and_gc() {
        let dir = std::env::temp_dir().join(format!("mojipad-session-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let store = SessionStore::new(&dir);
        assert!(store.load().is_none());

        store.save_buffer(1, "未保存的内容").unwrap();
        store.save_buffer(2, "stale").unwrap();
        let s = Session { tabs: vec![tab(1, true), tab(3, false)], active: 1, ..Default::default() };
        store.save_index(&s).unwrap();

        assert_eq!(store.load().unwrap(), s);
        assert_eq!(store.buffer(1).unwrap(), "未保存的内容");
        assert!(store.buffer(2).is_none(), "orphan buffer removed");
        let t = &s.tabs[0];
        assert_eq!(t.text_encoding().encoding, encoding_rs::GBK);
        assert_eq!(t.line_ending(), LineEnding::CrLf);
        fs::remove_dir_all(dir).unwrap();
    }
}
