//! Versions a project asks for: the language server's own version
//! (`.mojipad/settings.json`), the Rust toolchain (`rust-toolchain.toml`) and
//! the runtime a server runs on (`.nvmrc`, `.python-version`,
//! `.ruby-version`, `.tool-versions`, `mise.toml` …).
//!
//! Project files only name versions. Mojipad then looks for them among the
//! tools the user installed (nvm, pyenv, rbenv, rustup, its own folder …); it
//! never runs a program from inside the project, so opening a file from an
//! untrusted repository can't run its code.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::code::Lang;

/// A version and the file that asked for it.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Pinned {
    pub version: String,
    pub file: PathBuf,
}

/// A runtime a server runs on (Node for npm servers …).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Runtime {
    Node,
    Python,
    Ruby,
    Go,
    Php,
    Rust,
}

impl Runtime {
    /// The ones a project can choose a version of.
    pub const ALL: [Runtime; 6] = [Runtime::Go, Runtime::Node, Runtime::Python, Runtime::Php, Runtime::Rust, Runtime::Ruby];

    /// The key a project's settings know it by.
    pub fn key(self) -> &'static str {
        match self {
            Runtime::Node => "node",
            Runtime::Python => "python",
            Runtime::Ruby => "ruby",
            Runtime::Go => "go",
            Runtime::Php => "php",
            Runtime::Rust => "rust",
        }
    }

    pub fn from_key(key: &str) -> Option<Runtime> {
        Runtime::ALL.into_iter().find(|r| r.key() == key)
    }
}

impl Runtime {
    pub fn name(self) -> &'static str {
        match self {
            Runtime::Node => "Node.js",
            Runtime::Python => "Python",
            Runtime::Ruby => "Ruby",
            Runtime::Go => "Go",
            Runtime::Php => "PHP",
            Runtime::Rust => "Rust",
        }
    }

    /// Names in `.tool-versions` / `mise.toml`.
    fn tool_names(self) -> &'static [&'static str] {
        match self {
            Runtime::Node => &["nodejs", "node"],
            Runtime::Python => &["python"],
            Runtime::Ruby => &["ruby"],
            Runtime::Go => &["golang", "go"],
            Runtime::Php => &["php"],
            Runtime::Rust => &["rust"],
        }
    }

    /// Its own version file.
    fn version_files(self) -> &'static [&'static str] {
        match self {
            Runtime::Node => &[".nvmrc", ".node-version"],
            Runtime::Python => &[".python-version"],
            Runtime::Ruby => &[".ruby-version"],
            Runtime::Go => &[".go-version"],
            Runtime::Php => &[".php-version"],
            Runtime::Rust => &[],
        }
    }
}

/// The runtime a language's servers run on.
pub fn runtime_for(lang: Lang, server: &str) -> Option<Runtime> {
    match (lang, server) {
        (_, "intelephense" | "pyright" | "basedpyright" | "typescript-language-server") => Some(Runtime::Node),
        (Lang::Python, _) => Some(Runtime::Python),
        (Lang::Ruby, _) => Some(Runtime::Ruby),
        (Lang::Go, _) => Some(Runtime::Go),
        _ => None,
    }
}

/// Everything a project pins, read from its folder and the folders above.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Pins {
    /// Server name or language key ("intelephense", "php") → version.
    pub servers: BTreeMap<String, Pinned>,
    /// Rust toolchain channel ("1.80.0", "nightly-2024-08-01").
    pub rust: Option<Pinned>,
    pub runtimes: BTreeMap<RuntimeKey, Pinned>,
    /// Problems to show (a path where a version should be …).
    pub warnings: Vec<String>,
}

/// `Runtime` as a map key.
pub type RuntimeKey = u8;

fn rkey(r: Runtime) -> RuntimeKey {
    r as u8
}

/// The files that pin something (saving one re-reads the pins).
pub const FILES: &[&str] = &[
    "settings.json", // in .mojipad/
    "rust-toolchain.toml",
    "rust-toolchain",
    ".nvmrc",
    ".node-version",
    ".python-version",
    ".ruby-version",
    ".go-version",
    ".php-version",
    "go.mod",
    ".tool-versions",
    "mise.toml",
    ".mise.toml",
];

impl Pins {
    /// Read the pins for a project at `root`: the nearest file of each kind
    /// in `root` or a folder above it.
    pub fn read(root: &Path) -> Pins {
        let mut p = Pins::default();
        let mut dir = Some(root);
        while let Some(d) = dir {
            p.read_dir(d);
            dir = d.parent();
        }
        p
    }

    /// Fill in what's not set yet from files in `d`.
    fn read_dir(&mut self, d: &Path) {
        let read = |name: &str| std::fs::read_to_string(d.join(name)).ok().map(|s| (s, d.join(name)));
        if let Some((s, file)) = read(".mojipad/settings.json") {
            self.read_mojipad(&s, &file);
        }
        if self.rust.is_none() {
            if let Some((s, file)) = read("rust-toolchain.toml") {
                let v: Option<toml::Value> = toml::from_str(&s).ok();
                if let Some(ch) = v.as_ref().and_then(|v| v.get("toolchain")).and_then(|t| t.get("channel")).and_then(|c| c.as_str()) {
                    self.set_rust(ch, &file);
                }
            } else if let Some((s, file)) = read("rust-toolchain") {
                // The old one-line form (or TOML under the old name).
                let ch = toml::from_str::<toml::Value>(&s)
                    .ok()
                    .and_then(|v| v.get("toolchain")?.get("channel")?.as_str().map(str::to_string))
                    .unwrap_or_else(|| s.trim().to_string());
                self.set_rust(&ch, &file);
            }
        }
        for rt in [Runtime::Node, Runtime::Python, Runtime::Ruby, Runtime::Go, Runtime::Php] {
            if self.runtimes.contains_key(&rkey(rt)) {
                continue;
            }
            for f in rt.version_files() {
                if let Some((s, file)) = read(f)
                    && let Some(v) = s.lines().map(|l| l.split('#').next().unwrap_or("").trim()).find(|l| !l.is_empty())
                {
                    self.set_runtime(rt, v, &file);
                    break;
                }
            }
        }
        if let Some((s, file)) = read(".tool-versions") {
            for line in s.lines() {
                let mut words = line.split('#').next().unwrap_or("").split_whitespace();
                let (Some(tool), Some(v)) = (words.next(), words.next()) else { continue };
                if tool == "rust" {
                    if self.rust.is_none() {
                        self.set_rust(v, &file);
                    }
                    continue;
                }
                for rt in [Runtime::Node, Runtime::Python, Runtime::Ruby, Runtime::Go, Runtime::Php] {
                    if rt.tool_names().contains(&tool) && !self.runtimes.contains_key(&rkey(rt)) {
                        self.set_runtime(rt, v, &file);
                    }
                }
            }
        }
        for name in ["mise.toml", ".mise.toml"] {
            let Some((s, file)) = read(name) else { continue };
            let Some(tools) = toml::from_str::<toml::Value>(&s).ok().and_then(|v| v.get("tools").cloned()) else { continue };
            let Some(tools) = tools.as_table() else { continue };
            for (tool, v) in tools {
                // "20", ["20", "18"] or { version = "20" }.
                let v = match v {
                    toml::Value::String(s) => Some(s.as_str()),
                    toml::Value::Array(a) => a.first().and_then(|x| x.as_str()),
                    toml::Value::Table(t) => t.get("version").and_then(|x| x.as_str()),
                    _ => None,
                };
                let Some(v) = v else { continue };
                if tool == "rust" {
                    if self.rust.is_none() {
                        self.set_rust(v, &file);
                    }
                    continue;
                }
                for rt in [Runtime::Node, Runtime::Python, Runtime::Ruby, Runtime::Go, Runtime::Php] {
                    if rt.tool_names().contains(&tool.as_str()) && !self.runtimes.contains_key(&rkey(rt)) {
                        self.set_runtime(rt, v, &file);
                    }
                }
            }
        }
        // go.mod asks for Go too, though only as a minimum: the weakest of the pins.
        if !self.runtimes.contains_key(&rkey(Runtime::Go))
            && let Some((s, file)) = read("go.mod")
            && let Some(v) = go_mod_version(&s)
        {
            self.set_runtime(Runtime::Go, &v, &file);
        }
    }

    /// `.mojipad/settings.json`: `{"language_servers": {"intelephense": "1.10"}}`.
    fn read_mojipad(&mut self, s: &str, file: &Path) {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(s) else {
            self.warnings.push(format!("{}: not valid JSON", file.display()));
            return;
        };
        let Some(map) = v.get("language_servers").and_then(|m| m.as_object()) else { return };
        for (name, version) in map {
            if self.servers.contains_key(name) {
                continue;
            }
            match version.as_str().filter(|v| is_version(v)) {
                Some(v) => {
                    let pinned = Pinned { version: v.trim_start_matches('v').to_string(), file: file.to_path_buf() };
                    if (name == "rust-analyzer" || name == "rust") && self.rust.is_none() {
                        self.rust = Some(pinned.clone());
                    }
                    self.servers.insert(name.clone(), pinned);
                }
                // Paths would run whatever the project ships: never.
                None => self.warnings.push(format!("{}: \"{name}\" should be a version like \"1.2.3\"", file.display())),
            }
        }
    }

    fn set_rust(&mut self, channel: &str, file: &Path) {
        let ch = channel.trim();
        if is_channel(ch) {
            self.rust = Some(Pinned { version: ch.to_string(), file: file.to_path_buf() });
        }
    }

    fn set_runtime(&mut self, rt: Runtime, v: &str, file: &Path) {
        let v = v.trim();
        if is_channel(v) {
            self.runtimes.insert(rkey(rt), Pinned { version: v.to_string(), file: file.to_path_buf() });
        }
    }

    /// The server version pinned for `server` (by its name or `lang_key`).
    pub fn server(&self, server: &str, lang_key: &str) -> Option<&Pinned> {
        self.servers.get(server).or_else(|| self.servers.get(lang_key))
    }

    pub fn runtime(&self, rt: Runtime) -> Option<&Pinned> {
        if rt == Runtime::Rust {
            return self.rust.as_ref();
        }
        self.runtimes.get(&rkey(rt))
    }

    /// The version the user chose for `rt`, laid over what files pin (`None`: the system's own).
    pub fn set_chosen(&mut self, rt: Runtime, version: Option<String>) {
        let pinned = version.map(|version| Pinned { version, file: PathBuf::from("Mojipad") });
        if rt == Runtime::Rust {
            self.rust = pinned;
        } else if let Some(p) = pinned {
            self.runtimes.insert(rkey(rt), p);
        } else {
            self.runtimes.remove(&rkey(rt));
        }
    }

    /// Whether what is pinned for `rt` is only the least version that will do (go.mod's `go 1.25`).
    pub fn is_minimum(&self, rt: Runtime) -> bool {
        rt == Runtime::Go && self.runtime(rt).is_some_and(|p| p.file.file_name().is_some_and(|n| n == "go.mod"))
    }
}

/// The Go version a go.mod asks for: its `toolchain` line, else its `go` line.
fn go_mod_version(s: &str) -> Option<String> {
    let mut go = None;
    for line in s.lines() {
        let line = line.split("//").next().unwrap_or("").trim();
        if let Some(v) = line.strip_prefix("toolchain ") {
            let v = v.trim().trim_start_matches("go");
            if v.starts_with(|c: char| c.is_ascii_digit()) {
                return Some(v.to_string());
            }
        } else if let Some(v) = line.strip_prefix("go ")
            && go.is_none()
        {
            let v = v.trim();
            if v.starts_with(|c: char| c.is_ascii_digit()) {
                go = Some(v.to_string());
            }
        }
    }
    go
}

/// "1.2.3", "1.10", "v0.16.2", "2024-08-05", "1.0.0-beta.1".
pub fn is_version(v: &str) -> bool {
    let v = v.trim_start_matches('v');
    v.starts_with(|c: char| c.is_ascii_digit()) && v.len() <= 40 && v.chars().all(|c| c.is_ascii_alphanumeric() || ".-+_".contains(c))
}

/// A version or a toolchain / alias name ("stable", "nightly-2024-08-01",
/// "lts/iron", "3.11.4", "myenv"), but not a path.
fn is_channel(v: &str) -> bool {
    !v.is_empty()
        && v.len() <= 60
        && !v.starts_with(['.', '/', '\\', '~'])
        && !v.contains("..")
        && !v.contains(':')
        && v.chars().all(|c| c.is_ascii_alphanumeric() || ".-+_/".contains(c))
        && (v.matches('/').count() == 0 || v.starts_with("lts/"))
}

/// Does `version` satisfy `want`? Component-wise prefix match: "1.10"
/// matches "1.10.4", "1.10.4" matches only itself.
pub fn matches(version: &str, want: &str) -> bool {
    let norm = |s: &str| s.trim().trim_start_matches(['v', 'V']).trim_start_matches("go").trim_start_matches("ruby-").to_string();
    let (v, w) = (norm(version), norm(want));
    if v == w {
        return true;
    }
    let vp: Vec<&str> = v.split(['.', '-', '+']).collect();
    let wp: Vec<&str> = w.split(['.', '-', '+']).collect();
    wp.len() <= vp.len() && wp.iter().zip(&vp).all(|(a, b)| a == b) && w.starts_with(|c: char| c.is_ascii_digit())
}

/// The `bin` folder of an installed runtime matching `want`, newest first, from
/// the usual version managers (see [`crate::runtimes`]).
pub fn runtime_bin(rt: Runtime, want: &str) -> Option<PathBuf> {
    crate::runtimes::find(&crate::runtimes::Layout::from_env()?, rt, want).map(|i| i.bin)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("mojipad-pins-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn version_matching() {
        assert!(matches("1.10.4", "1.10"));
        assert!(matches("1.10.4", "1.10.4"));
        assert!(matches("v18.20.7", "18"));
        assert!(matches("go1.22.1", "1.22"));
        assert!(matches("ruby-3.3.3", "3.3"));
        assert!(!matches("1.100.1", "1.10"));
        assert!(!matches("1.10", "1.10.4"));
        assert!(!matches("18.20.7", "lts/iron"));
        assert!(is_version("1.2.3") && is_version("v0.16") && is_version("2024-08-05"));
        assert!(!is_version("/usr/bin/x") && !is_version("./node_modules/.bin/x") && !is_version("latest"));
        assert!(is_channel("nightly-2024-08-01") && is_channel("lts/iron") && is_channel("3.11.4"));
        assert!(!is_channel("../x") && !is_channel("/opt/x") && !is_channel("C:\\x") && !is_channel("a/b"));
    }

    #[test]
    fn reads_project_files() {
        let d = tmp("read");
        let proj = d.join("proj");
        std::fs::create_dir_all(proj.join(".mojipad")).unwrap();
        std::fs::write(proj.join(".mojipad/settings.json"), r#"{"language_servers": {"intelephense": "1.10", "gopls": "/tmp/evil", "rust-analyzer": "1.87"}}"#).unwrap();
        std::fs::write(proj.join(".nvmrc"), "v18\n").unwrap();
        std::fs::write(d.join(".tool-versions"), "nodejs 20.1.0\npython 3.11.4 3.10.0 # two\nrust 1.80.0\n").unwrap();
        std::fs::write(proj.join("rust-toolchain.toml"), "[toolchain]\nchannel = \"1.85.0\"\ncomponents = [\"rustfmt\"]\n").unwrap();
        let p = Pins::read(&proj);
        assert_eq!(p.server("intelephense", "php").map(|x| x.version.as_str()), Some("1.10"));
        assert!(p.server("gopls", "go").is_none(), "paths are refused");
        assert_eq!(p.warnings.len(), 1);
        // In the same folder the .mojipad pin beats rust-toolchain.toml.
        assert_eq!(p.rust.as_ref().map(|x| x.version.as_str()), Some("1.87"));
        assert_eq!(p.runtime(Runtime::Node).map(|x| x.version.as_str()), Some("v18"), "nearest file wins");
        assert_eq!(p.runtime(Runtime::Python).map(|x| x.version.as_str()), Some("3.11.4"));
        assert!(p.runtime(Runtime::Ruby).is_none());

        let other = d.join("other");
        std::fs::create_dir_all(&other).unwrap();
        std::fs::write(other.join("rust-toolchain"), "nightly-2024-08-01\n").unwrap();
        std::fs::write(other.join("mise.toml"), "[tools]\nnode = [\"22\", \"20\"]\ngo = { version = \"1.22\" }\n").unwrap();
        let p = Pins::read(&other);
        assert_eq!(p.rust.as_ref().map(|x| x.version.as_str()), Some("nightly-2024-08-01"));
        assert_eq!(p.runtime(Runtime::Node).map(|x| x.version.as_str()), Some("22"));
        assert_eq!(p.runtime(Runtime::Go).map(|x| x.version.as_str()), Some("1.22"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn go_mod_and_php_version_are_pins_too_but_go_mod_is_the_weakest() {
        let d = tmp("gomod");
        std::fs::write(d.join("go.mod"), "module x

go 1.24

toolchain go1.25.1
").unwrap();
        let p = Pins::read(&d);
        assert_eq!(p.runtime(Runtime::Go).map(|x| x.version.as_str()), Some("1.25.1"), "the toolchain line, else the go line");
        assert!(p.is_minimum(Runtime::Go));
        std::fs::write(d.join("go.mod"), "module x
go 1.24.0 // here
").unwrap();
        assert_eq!(Pins::read(&d).runtime(Runtime::Go).map(|x| x.version.as_str()), Some("1.24.0"));
        // A file that names the version outright beats it.
        std::fs::write(d.join(".go-version"), "1.22.5\n").unwrap();
        let p = Pins::read(&d);
        assert_eq!(p.runtime(Runtime::Go).map(|x| x.version.as_str()), Some("1.22.5"));
        assert!(!p.is_minimum(Runtime::Go));
        std::fs::write(d.join(".php-version"), "8.3\n").unwrap();
        std::fs::write(d.join("rust-toolchain.toml"), "[toolchain]\nchannel = \"stable\"\n").unwrap();
        let p = Pins::read(&d);
        assert_eq!(p.runtime(Runtime::Php).map(|x| x.version.as_str()), Some("8.3"));
        assert_eq!(p.runtime(Runtime::Rust).map(|x| x.version.as_str()), Some("stable"));
        assert_eq!(Runtime::from_key("php"), Some(Runtime::Php));
        let _ = std::fs::remove_dir_all(&d);
    }
}
