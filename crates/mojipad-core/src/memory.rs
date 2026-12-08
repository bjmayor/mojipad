//! Remembers the encoding the user picked by hand for a file, so the next
//! time it opens the same way (detection can't be right for every file).

use std::fs;
use std::path::{Path, PathBuf};

use encoding_rs::Encoding;
use serde::{Deserialize, Serialize};

/// Oldest entries are forgotten beyond this.
const MAX_ENTRIES: usize = 2000;

#[derive(Debug, Default, Serialize, Deserialize)]
struct Entry {
    path: PathBuf,
    encoding: String,
}

pub struct EncodingMemory {
    file: PathBuf,
    /// Most recent last.
    entries: Vec<Entry>,
}

impl EncodingMemory {
    /// Load from `file` (a JSON list); a missing or broken file is empty.
    pub fn load(file: impl Into<PathBuf>) -> Self {
        let file = file.into();
        let entries = fs::read(&file).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        Self { file, entries }
    }

    pub fn get(&self, path: &Path) -> Option<&'static Encoding> {
        let e = self.entries.iter().rev().find(|e| e.path == path)?;
        Encoding::for_label(e.encoding.as_bytes())
    }

    /// Remember `enc` for `path` (`None` forgets it) and write to disk.
    pub fn set(&mut self, path: &Path, enc: Option<&'static Encoding>) {
        self.entries.retain(|e| e.path != path);
        if let Some(enc) = enc {
            self.entries.push(Entry { path: path.to_path_buf(), encoding: enc.name().to_string() });
        }
        let excess = self.entries.len().saturating_sub(MAX_ENTRIES);
        self.entries.drain(..excess);
        if let Some(dir) = self.file.parent() {
            let _ = fs::create_dir_all(dir);
        }
        if let Ok(json) = serde_json::to_vec_pretty(&self.entries) {
            let _ = crate::file::write(&self.file, &json);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use encoding_rs::*;

    #[test]
    fn remembers_and_forgets() {
        let dir = std::env::temp_dir().join(format!("mojipad-memory-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let file = dir.join("encodings.json");
        let a = Path::new("/x/a.txt");
        let b = Path::new("/x/b.txt");

        let mut m = EncodingMemory::load(&file);
        assert_eq!(m.get(a), None);
        m.set(a, Some(BIG5));
        m.set(b, Some(EUC_KR));
        m.set(a, Some(SHIFT_JIS));

        let mut m = EncodingMemory::load(&file);
        assert_eq!(m.get(a), Some(SHIFT_JIS));
        assert_eq!(m.get(b), Some(EUC_KR));
        m.set(b, None);
        assert_eq!(EncodingMemory::load(&file).get(b), None);
        fs::remove_dir_all(dir).unwrap();
    }
}
