//! Recently opened files, most recent first (File → Open Recent).

use std::fs;
use std::path::{Path, PathBuf};

const MAX_ENTRIES: usize = 20;

pub struct RecentFiles {
    file: PathBuf,
    paths: Vec<PathBuf>,
    limit: usize,
}

impl RecentFiles {
    /// Load from `file` (a JSON list); a missing or broken file is empty.
    pub fn load(file: impl Into<PathBuf>) -> Self {
        Self::load_keeping(file, MAX_ENTRIES)
    }

    /// Like `load`, keeping at most `limit` entries.
    pub fn load_keeping(file: impl Into<PathBuf>, limit: usize) -> Self {
        let file = file.into();
        let paths = fs::read(&file).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        Self { file, paths, limit }
    }

    /// Whether the list has never been saved.
    pub fn is_new(&self) -> bool {
        !self.file.exists()
    }

    pub fn paths(&self) -> &[PathBuf] {
        &self.paths
    }

    /// Move `path` to the top; returns whether the list changed.
    pub fn add(&mut self, path: &Path) -> bool {
        if self.paths.first().is_some_and(|p| p == path) {
            return false;
        }
        self.paths.retain(|p| p != path);
        self.paths.insert(0, path.to_path_buf());
        self.paths.truncate(self.limit);
        self.save();
        true
    }

    pub fn remove(&mut self, path: &Path) {
        let n = self.paths.len();
        self.paths.retain(|p| p != path);
        if self.paths.len() != n {
            self.save();
        }
    }

    pub fn clear(&mut self) {
        self.paths.clear();
        self.save();
    }

    fn save(&self) {
        if let Some(dir) = self.file.parent() {
            let _ = fs::create_dir_all(dir);
        }
        if let Ok(json) = serde_json::to_vec_pretty(&self.paths) {
            let _ = crate::file::write(&self.file, &json);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn most_recent_first_without_duplicates() {
        let dir = std::env::temp_dir().join(format!("mojipad-recent-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let file = dir.join("recent.json");
        let mut r = RecentFiles::load(&file);
        assert!(r.add(Path::new("/a")));
        assert!(r.add(Path::new("/b")));
        assert!(r.add(Path::new("/a")));
        assert!(!r.add(Path::new("/a")));
        for i in 0..30 {
            r.add(Path::new(&format!("/f{i}")));
        }
        r.add(Path::new("/a"));
        let r = RecentFiles::load(&file);
        assert_eq!(r.paths().len(), MAX_ENTRIES);
        assert_eq!(r.paths()[0], Path::new("/a"));
        assert_eq!(r.paths()[1], Path::new("/f29"));
        let mut r = r;
        r.remove(Path::new("/a"));
        r.clear();
        assert!(RecentFiles::load(&file).paths().is_empty());
        let _ = fs::remove_dir_all(&dir);
    }
}
