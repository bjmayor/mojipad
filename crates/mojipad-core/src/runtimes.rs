//! The versions of Go, Node, Python, PHP, Ruby and Rust installed on this
//! computer, found among the tools that install them (gvm, goenv, nvm, fnm,
//! volta, pyenv, uv, phpenv, brew, rustup, asdf, mise …), and what it takes to
//! use one of them: the folders to put in front of `PATH` and the variables to
//! set, as a list for a process or as a script for a terminal's shell.
//!
//! It only looks at folders and reads small files. It never runs a program:
//! not one a version manager provides, and not one from inside a project.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::pins::{self, Runtime};

/// Where to look: the home folder, the places the version managers were told
/// to use (`NVM_DIR`, `PYENV_ROOT` …), and where the system keeps its own.
#[derive(Clone, Debug)]
pub struct Layout {
    pub home: PathBuf,
    vars: BTreeMap<&'static str, PathBuf>,
    /// Homebrew prefixes (`/opt/homebrew`, `/usr/local`).
    brew: Vec<PathBuf>,
    /// Folders a language's own installer uses (`/usr/local/go`).
    system: bool,
}

/// The variables that move a version manager's folder.
const MOVABLE: &[&str] = &[
    "NVM_DIR",
    "FNM_DIR",
    "VOLTA_HOME",
    "PYENV_ROOT",
    "UV_PYTHON_INSTALL_DIR",
    "RBENV_ROOT",
    "ASDF_DATA_DIR",
    "MISE_DATA_DIR",
    "GVM_ROOT",
    "GOENV_ROOT",
    "GOPATH",
    "RUSTUP_HOME",
    "PHPENV_ROOT",
    "PHPBREW_ROOT",
];

impl Layout {
    /// This computer, as the environment describes it.
    pub fn from_env() -> Option<Layout> {
        let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from)?;
        let mut l = Layout::at(home);
        for var in MOVABLE {
            if let Some(v) = std::env::var_os(var).filter(|v| !v.is_empty()) {
                // GOPATH may list several folders: the first is where things are installed.
                let first = std::env::split_paths(&v).next().unwrap_or_default();
                l.vars.insert(var, first);
            }
        }
        l.system = true;
        l.brew = ["/opt/homebrew", "/usr/local", "/home/linuxbrew/.linuxbrew"].iter().map(PathBuf::from).filter(|p| p.join("opt").is_dir()).collect();
        Some(l)
    }

    /// Only what is under `home`: no environment, no system folders.
    pub fn at(home: impl Into<PathBuf>) -> Layout {
        Layout { home: home.into(), vars: BTreeMap::new(), brew: Vec::new(), system: false }
    }

    /// Also look in a Homebrew prefix.
    pub fn with_brew(mut self, prefix: impl Into<PathBuf>) -> Layout {
        self.brew.push(prefix.into());
        self
    }

    fn dir(&self, var: &str, default: &str) -> PathBuf {
        self.vars.get(var).cloned().unwrap_or_else(|| self.home.join(default))
    }

    fn asdf(&self) -> PathBuf {
        self.dir("ASDF_DATA_DIR", ".asdf").join("installs")
    }

    fn mise(&self) -> PathBuf {
        self.dir("MISE_DATA_DIR", ".local/share/mise").join("installs")
    }
}

/// One installed version.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Install {
    pub rt: Runtime,
    /// "1.25.0", "20.11.0", "stable".
    pub version: String,
    /// What put it there: "gvm", "nvm", "pyenv" …
    pub manager: &'static str,
    /// The folder of this version (Go's `GOROOT`, a Node prefix …).
    pub root: PathBuf,
    /// Its programs.
    pub bin: PathBuf,
    /// The name its tool knows it by (a Rust toolchain's full name, a gvm release).
    pub name: String,
}

impl Install {
    /// "Go 1.25.0".
    pub fn label(&self) -> String {
        format!("{} {}", self.rt.name(), self.version)
    }
}

/// A place versions live in: the folder of versions, and the way from a
/// version's folder to its programs. `root_tail` is the way to what the
/// language calls its root, when that is not the version's folder.
struct Place {
    base: PathBuf,
    bin_tail: &'static str,
    root_tail: &'static str,
    manager: &'static str,
    /// A file that must be in the bin folder for it to count (a bare folder is not an install).
    program: &'static str,
}

fn place(base: PathBuf, bin_tail: &'static str, manager: &'static str, program: &'static str) -> Place {
    Place { base, bin_tail, root_tail: "", manager, program }
}

/// The names to try for a program on this system ("go", "go.exe").
fn has_program(bin: &Path, program: &str) -> bool {
    program.is_empty() || bin.join(program).exists() || bin.join(format!("{program}.exe")).exists() || bin.join(format!("{program}.cmd")).exists()
}

/// What the folder name says the version is: `v20.11.0`, `go1.25.0`, `php-8.3.4`, `cpython-3.12.1-macos-…`.
fn version_of(name: &str) -> String {
    let mut n = name;
    for prefix in ["cpython-", "php-", "node-", "go", "ruby-", "python-"] {
        if let Some(rest) = n.strip_prefix(prefix)
            && rest.starts_with(|c: char| c.is_ascii_digit())
        {
            n = rest;
            break;
        }
    }
    let n = n.trim_start_matches('v');
    // uv: "3.12.1-macos-aarch64-none": the version is what comes before the platform.
    if n.starts_with(|c: char| c.is_ascii_digit()) {
        let end = n.find(|c: char| !(c.is_ascii_digit() || c == '.')).unwrap_or(n.len());
        let tail = &n[end..];
        if tail.starts_with("-macos") || tail.starts_with("-linux") || tail.starts_with("-windows") {
            return n[..end].to_string();
        }
    }
    n.to_string()
}

fn scan(rt: Runtime, p: &Place, out: &mut Vec<Install>) {
    let Ok(rd) = std::fs::read_dir(&p.base) else { return };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let dir = e.path();
        let bin = dir.join(p.bin_tail);
        if !dir.is_dir() || !bin.is_dir() || !has_program(&bin, p.program) {
            continue;
        }
        let root = if p.root_tail.is_empty() { dir } else { dir.join(p.root_tail) };
        out.push(Install { rt, version: version_of(&name), manager: p.manager, root, bin, name });
    }
}

/// Homebrew's formulas of a language: `opt/<formula>` is a link to the version in the Cellar.
fn brew(l: &Layout, rt: Runtime, formulas: &[&str], bin_tail: &'static str, program: &'static str, out: &mut Vec<Install>) {
    for prefix in &l.brew {
        let Ok(rd) = std::fs::read_dir(prefix.join("opt")) else { continue };
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let formula = name.split('@').next().unwrap_or("");
            if !formulas.contains(&formula) {
                continue;
            }
            // `python@3.12` also names its minor version; the folder it links to names the whole one.
            let Ok(real) = std::fs::canonicalize(e.path()) else { continue };
            let bin = real.join(bin_tail);
            if !has_program(&bin, program) {
                continue;
            }
            let version = real.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            if !version.starts_with(|c: char| c.is_ascii_digit()) {
                continue;
            }
            let root = if rt == Runtime::Go { real.join("libexec") } else { real.clone() };
            out.push(Install { rt, version, manager: "brew", root, bin: if rt == Runtime::Go { prefix.join("opt").join(&name).join("libexec/bin") } else { bin }, name });
        }
    }
}

/// A language's own `VERSION` file ("go1.25.0\n…").
fn go_version_file(root: &Path) -> Option<String> {
    let s = std::fs::read_to_string(root.join("VERSION")).ok()?;
    let v = s.lines().next()?.trim().trim_start_matches("go");
    v.starts_with(|c: char| c.is_ascii_digit()).then(|| v.to_string())
}

/// What is installed for `rt`, newest first.
pub fn installed(l: &Layout, rt: Runtime) -> Vec<Install> {
    let mut out = Vec::new();
    let asdf = l.asdf();
    let mise = l.mise();
    match rt {
        Runtime::Go => {
            scan(rt, &place(l.dir("GVM_ROOT", ".gvm").join("gos"), "bin", "gvm", "go"), &mut out);
            scan(rt, &place(l.dir("GOENV_ROOT", ".goenv").join("versions"), "bin", "goenv", "go"), &mut out);
            scan(rt, &Place { base: asdf.join("golang"), bin_tail: "go/bin", root_tail: "go", manager: "asdf", program: "go" }, &mut out);
            scan(rt, &place(mise.join("go"), "bin", "mise", "go"), &mut out);
            scan(rt, &place(l.home.join("sdk"), "bin", "go install", "go"), &mut out);
            // Toolchains Go downloaded for itself (`toolchain go1.25.0` in go.mod).
            let modcache = l.vars.get("GOPATH").cloned().unwrap_or_else(|| l.home.join("go")).join("pkg/mod/golang.org");
            if let Ok(rd) = std::fs::read_dir(&modcache) {
                for e in rd.flatten() {
                    let name = e.file_name().to_string_lossy().into_owned();
                    let Some(rest) = name.strip_prefix("toolchain@v0.0.1-go") else { continue };
                    let version = rest.split(".darwin").next().unwrap_or(rest).split(".linux").next().unwrap_or(rest).split(".windows").next().unwrap_or(rest).to_string();
                    let bin = e.path().join("bin");
                    if has_program(&bin, "go") {
                        out.push(Install { rt, version, manager: "go toolchain", root: e.path(), bin, name });
                    }
                }
            }
            if l.system {
                for root in [PathBuf::from("/usr/local/go"), PathBuf::from("/usr/lib/go"), PathBuf::from("C:\\Program Files\\Go")] {
                    if let Some(version) = go_version_file(&root)
                        && has_program(&root.join("bin"), "go")
                    {
                        out.push(Install { rt, name: format!("go{version}"), version, manager: "go.dev", bin: root.join("bin"), root });
                    }
                }
            }
            brew(l, rt, &["go"], "libexec/bin", "go", &mut out);
        }
        Runtime::Node => {
            scan(rt, &place(l.dir("NVM_DIR", ".nvm").join("versions/node"), "bin", "nvm", "node"), &mut out);
            let fnm = l.vars.get("FNM_DIR").cloned();
            for base in [fnm.unwrap_or_else(|| l.home.join("Library/Application Support/fnm")), l.home.join(".local/share/fnm")] {
                scan(rt, &place(base.join("node-versions"), "installation/bin", "fnm", "node"), &mut out);
            }
            scan(rt, &place(l.dir("VOLTA_HOME", ".volta").join("tools/image/node"), "bin", "volta", "node"), &mut out);
            scan(rt, &place(asdf.join("nodejs"), "bin", "asdf", "node"), &mut out);
            scan(rt, &place(mise.join("node"), "bin", "mise", "node"), &mut out);
            if l.system {
                scan(rt, &place(PathBuf::from("/usr/local/n/versions/node"), "bin", "n", "node"), &mut out);
            }
            brew(l, rt, &["node"], "bin", "node", &mut out);
        }
        Runtime::Python => {
            scan(rt, &place(l.dir("PYENV_ROOT", ".pyenv").join("versions"), "bin", "pyenv", "python"), &mut out);
            scan(rt, &place(l.dir("UV_PYTHON_INSTALL_DIR", ".local/share/uv/python"), "bin", "uv", "python3"), &mut out);
            scan(rt, &place(asdf.join("python"), "bin", "asdf", "python"), &mut out);
            scan(rt, &place(mise.join("python"), "bin", "mise", "python"), &mut out);
            brew(l, rt, &["python"], "bin", "python3", &mut out);
            if l.system {
                scan(rt, &place(PathBuf::from("/Library/Frameworks/Python.framework/Versions"), "bin", "python.org", "python3"), &mut out);
            }
        }
        Runtime::Php => {
            scan(rt, &place(l.dir("PHPENV_ROOT", ".phpenv").join("versions"), "bin", "phpenv", "php"), &mut out);
            scan(rt, &place(l.dir("PHPBREW_ROOT", ".phpbrew").join("php"), "bin", "phpbrew", "php"), &mut out);
            scan(rt, &place(asdf.join("php"), "bin", "asdf", "php"), &mut out);
            scan(rt, &place(mise.join("php"), "bin", "mise", "php"), &mut out);
            brew(l, rt, &["php"], "bin", "php", &mut out);
        }
        Runtime::Ruby => {
            scan(rt, &place(l.dir("RBENV_ROOT", ".rbenv").join("versions"), "bin", "rbenv", "ruby"), &mut out);
            scan(rt, &place(l.home.join(".rubies"), "bin", "chruby", "ruby"), &mut out);
            scan(rt, &place(asdf.join("ruby"), "bin", "asdf", "ruby"), &mut out);
            scan(rt, &place(mise.join("ruby"), "bin", "mise", "ruby"), &mut out);
        }
        Runtime::Rust => {
            let base = l.dir("RUSTUP_HOME", ".rustup").join("toolchains");
            let Ok(rd) = std::fs::read_dir(&base) else { return out };
            for e in rd.flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                let bin = e.path().join("bin");
                // The ones for another processor are not what this computer runs.
                if !toolchain_is_for_this_computer(&name) {
                    continue;
                }
                if has_program(&bin, "rustc") {
                    out.push(Install { rt, version: toolchain_short(&name), manager: "rustup", root: e.path(), bin, name });
                }
            }
        }
    }
    // Newest first; one entry for one place.
    out.sort_by(|a, b| version_key(&b.version).cmp(&version_key(&a.version)).then_with(|| a.name.cmp(&b.name)));
    let mut seen = std::collections::HashSet::new();
    let canon = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    out.retain(|i| seen.insert(canon(&i.root)));
    out
}

/// A rustup toolchain's name says which processor it is for (`stable-aarch64-apple-darwin`);
/// one that says nothing (a linked custom toolchain) is kept.
fn toolchain_is_for_this_computer(name: &str) -> bool {
    let others: &[&str] = match std::env::consts::ARCH {
        "aarch64" => &["-x86_64-", "-i686-", "-i586-", "-armv7-", "-arm-", "-riscv64", "-powerpc", "-s390x-"],
        "x86_64" => &["-aarch64-", "-i686-", "-i586-", "-armv7-", "-arm-", "-riscv64", "-powerpc", "-s390x-"],
        _ => &[],
    };
    !others.iter().any(|a| name.contains(a))
}

/// `stable-aarch64-apple-darwin` → `stable`, `1.85.0-x86_64-unknown-linux-gnu` → `1.85.0`.
fn toolchain_short(name: &str) -> String {
    for arch in ["-aarch64-", "-x86_64-", "-i686-", "-i586-", "-arm-", "-armv7-", "-riscv64", "-powerpc", "-s390x-"] {
        if let Some(at) = name.find(arch) {
            return name[..at].to_string();
        }
    }
    name.to_string()
}

fn version_key(s: &str) -> Vec<u64> {
    s.split(|c: char| !c.is_ascii_digit()).filter(|p| !p.is_empty()).map(|p| p.parse().unwrap_or(0)).collect()
}

/// The newest install of `rt` that is `want`: its version, a prefix of it
/// ("1.25" for "1.25.3"), or a name the tool gives it ("stable", "myenv").
pub fn find(l: &Layout, rt: Runtime, want: &str) -> Option<Install> {
    installed(l, rt).into_iter().find(|i| i.version == want || i.name == want || pins::matches(&i.version, want))
}

/// The oldest install of `rt` that is at least `min` (what a `go 1.25` line in
/// go.mod asks for: that version or a newer one), the same minor version first.
pub fn find_at_least(l: &Layout, rt: Runtime, min: &str) -> Option<Install> {
    if let Some(same) = find(l, rt, min) {
        return Some(same);
    }
    let floor = version_key(min);
    installed(l, rt).into_iter().rfind(|i| version_key(&i.version) >= floor)
}

/// Virtual environments in a project (`.venv`, `venv`): what the user chooses
/// by name; they hold programs of the project's own, so nothing picks one by itself.
pub fn venvs(project: &Path) -> Vec<Install> {
    let mut out = Vec::new();
    for name in [".venv", "venv", "env"] {
        let root = project.join(name);
        let cfg = root.join("pyvenv.cfg");
        let Ok(text) = std::fs::read_to_string(&cfg) else { continue };
        let version = text
            .lines()
            .find_map(|l| {
                let (k, v) = l.split_once('=')?;
                (k.trim() == "version" || k.trim() == "version_info").then(|| v.trim().to_string())
            })
            .unwrap_or_default();
        let bin = root.join(if cfg!(windows) { "Scripts" } else { "bin" });
        out.push(Install { rt: Runtime::Python, version: if version.is_empty() { name.to_string() } else { format!("{version} ({name})") }, manager: "venv", root, bin, name: name.to_string() });
    }
    out
}

/// What it takes to use one version.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Activation {
    /// Folders for the front of `PATH`, the first one first.
    pub path: Vec<PathBuf>,
    pub vars: Vec<(String, String)>,
    /// "Go 1.25.0".
    pub label: String,
    /// Go from a place other than gvm: a `GOPATH` that points into a gvm package
    /// set (what a shell gvm started leaves behind) is put back to `~/go`.
    pub leave_gvm_gopath: bool,
}

/// How to use `inst`.
pub fn activate(l: &Layout, inst: &Install) -> Activation {
    let mut a = Activation { label: inst.label(), ..Activation::default() };
    let root = inst.root.to_string_lossy().into_owned();
    match inst.rt {
        Runtime::Go => {
            a.vars.push(("GOROOT".into(), root));
            if inst.manager == "gvm" {
                // gvm keeps packages per release, in a package set.
                let global = l.dir("GVM_ROOT", ".gvm").join("pkgsets").join(&inst.name).join("global");
                if global.is_dir() {
                    a.path.push(global.join("bin"));
                    a.vars.push(("GOPATH".into(), global.to_string_lossy().into_owned()));
                } else {
                    a.leave_gvm_gopath = true;
                }
            } else {
                a.leave_gvm_gopath = true;
            }
            a.path.push(inst.bin.clone());
        }
        Runtime::Rust => {
            a.vars.push(("RUSTUP_TOOLCHAIN".into(), inst.name.clone()));
            a.path.push(inst.bin.clone());
        }
        Runtime::Python if inst.manager == "venv" => {
            a.vars.push(("VIRTUAL_ENV".into(), root));
            a.path.push(inst.bin.clone());
        }
        _ => a.path.push(inst.bin.clone()),
    }
    a
}

impl Activation {
    /// The variables to give a process (without `PATH`): `gopath` is the
    /// `GOPATH` it would otherwise have.
    pub fn process_vars(&self, home: &Path, gopath: Option<&str>) -> Vec<(String, String)> {
        let mut vars = self.vars.clone();
        if self.leave_gvm_gopath && gopath.is_some_and(|g| g.contains("/.gvm/pkgsets/")) {
            vars.push(("GOPATH".into(), home.join("go").to_string_lossy().into_owned()));
        }
        vars
    }

    /// The variables to give a process, `PATH` included: `path` is the `PATH`
    /// it would otherwise have, `gopath` the `GOPATH` it would otherwise have.
    pub fn env(&self, home: &Path, path: Option<&std::ffi::OsStr>, gopath: Option<&str>) -> Vec<(String, String)> {
        let mut vars = self.process_vars(home, gopath);
        let mut dirs: Vec<PathBuf> = self.path.clone();
        if let Some(p) = path {
            dirs.extend(std::env::split_paths(p));
        }
        vars.push(("PATH".into(), std::env::join_paths(dirs).unwrap_or_default().to_string_lossy().into_owned()));
        vars
    }
}

/// The shells a terminal can run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shell {
    /// sh, bash, zsh, dash, ksh.
    Posix,
    Fish,
    PowerShell,
    Cmd,
}

impl Shell {
    /// The shell a program is, from its name.
    pub fn of(program: &str) -> Option<Shell> {
        // Either kind of separator: the program may be a Windows path.
        let name = program.rsplit(['/', '\\']).next()?.to_lowercase();
        let name = name.trim_end_matches(".exe");
        match name {
            "sh" | "bash" | "zsh" | "dash" | "ksh" | "ash" => Some(Shell::Posix),
            "fish" => Some(Shell::Fish),
            "pwsh" | "powershell" => Some(Shell::PowerShell),
            "cmd" => Some(Shell::Cmd),
            _ => None,
        }
    }

    /// The extension of a script for it.
    pub fn extension(self) -> &'static str {
        match self {
            Shell::Posix => "sh",
            Shell::Fish => "fish",
            Shell::PowerShell => "ps1",
            Shell::Cmd => "cmd",
        }
    }

    /// The line that runs the script `file` in the shell it is typed into.
    pub fn source(self, file: &Path) -> String {
        let f = file.to_string_lossy();
        match self {
            // A leading space keeps it out of the history of shells set up to do that.
            Shell::Posix => format!(" . {}", quote_posix(&f)),
            Shell::Fish => format!(" source {}", quote_posix(&f)),
            Shell::PowerShell => format!(" . '{}'", f.replace('\'', "''")),
            Shell::Cmd => format!("call \"{f}\""),
        }
    }
}

fn quote_posix(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// The script that makes a shell use `acts`: the variables, `PATH` with the
/// folders in front. It is what runs after the user's own start-up files, so
/// that what they set (gvm, nvm …) does not win.
pub fn script(acts: &[Activation], shell: Shell) -> String {
    let labels: Vec<&str> = acts.iter().map(|a| a.label.as_str()).collect();
    let mut out = String::new();
    let mut dirs: Vec<String> = Vec::new();
    for a in acts {
        dirs.extend(a.path.iter().map(|p| p.to_string_lossy().into_owned()));
    }
    match shell {
        Shell::Posix => {
            out.push_str(&format!("# Mojipad: {}\n", labels.join(", ")));
            for a in acts {
                for (k, v) in &a.vars {
                    out.push_str(&format!("export {k}={}\n", quote_posix(v)));
                }
                if a.leave_gvm_gopath {
                    out.push_str("case \"$GOPATH\" in */.gvm/pkgsets/*) export GOPATH=\"$HOME/go\";; esac\n");
                }
            }
            if !dirs.is_empty() {
                let list: Vec<String> = dirs.iter().map(|d| quote_posix(d)).collect();
                out.push_str(&format!("export PATH={}:\"$PATH\"\n", list.join(":")));
            }
            out.push_str(&format!("printf 'Mojipad: %s\\n' {}\n", quote_posix(&labels.join(" · "))));
        }
        Shell::Fish => {
            out.push_str(&format!("# Mojipad: {}\n", labels.join(", ")));
            for a in acts {
                for (k, v) in &a.vars {
                    out.push_str(&format!("set -gx {k} {}\n", quote_posix(v)));
                }
                if a.leave_gvm_gopath {
                    out.push_str("if string match -q '*/.gvm/pkgsets/*' -- $GOPATH; set -gx GOPATH $HOME/go; end\n");
                }
            }
            if !dirs.is_empty() {
                let list: Vec<String> = dirs.iter().map(|d| quote_posix(d)).collect();
                out.push_str(&format!("set -gx PATH {} $PATH\n", list.join(" ")));
            }
            out.push_str(&format!("echo {}\n", quote_posix(&format!("Mojipad: {}", labels.join(" · ")))));
        }
        Shell::PowerShell => {
            let q = |s: &str| format!("'{}'", s.replace('\'', "''"));
            out.push_str(&format!("# Mojipad: {}\n", labels.join(", ")));
            for a in acts {
                for (k, v) in &a.vars {
                    out.push_str(&format!("$env:{k} = {}\n", q(v)));
                }
                if a.leave_gvm_gopath {
                    out.push_str("if ($env:GOPATH -like '*/.gvm/pkgsets/*') { $env:GOPATH = \"$HOME/go\" }\n");
                }
            }
            if !dirs.is_empty() {
                let list: Vec<String> = dirs.iter().map(|d| q(d)).collect();
                out.push_str(&format!("$env:PATH = (@({}) -join [IO.Path]::PathSeparator) + [IO.Path]::PathSeparator + $env:PATH\n", list.join(", ")));
            }
            out.push_str(&format!("Write-Host {}\n", q(&format!("Mojipad: {}", labels.join(" · ")))));
        }
        Shell::Cmd => {
            out.push_str(&format!("@echo off\r\nrem Mojipad: {}\r\n", labels.join(", ")));
            for a in acts {
                for (k, v) in &a.vars {
                    out.push_str(&format!("set \"{k}={v}\"\r\n"));
                }
            }
            if !dirs.is_empty() {
                out.push_str(&format!("set \"PATH={};%PATH%\"\r\n", dirs.join(";")));
            }
            out.push_str(&format!("echo Mojipad: {}\r\n@echo on\r\n", labels.join(" · ")));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn home(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("mojipad-runtimes-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn file(path: &Path) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, "x").unwrap();
    }

    fn versions(l: &Layout, rt: Runtime) -> Vec<(String, &'static str)> {
        installed(l, rt).into_iter().map(|i| (i.version, i.manager)).collect()
    }

    #[test]
    fn go_comes_from_gvm_goenv_asdf_mise_and_sdk_newest_first() {
        let h = home("go");
        for v in ["go1.23.12", "go1.25"] {
            file(&h.join(".gvm/gos").join(v).join("bin/go"));
        }
        file(&h.join(".goenv/versions/1.24.1/bin/go"));
        file(&h.join(".asdf/installs/golang/1.22.5/go/bin/go"));
        file(&h.join(".local/share/mise/installs/go/1.21.0/bin/go"));
        file(&h.join("sdk/go1.20.14/bin/go"));
        // A folder without the program is not an install.
        std::fs::create_dir_all(h.join(".gvm/gos/go1.19/bin")).unwrap();
        let l = Layout::at(&h);
        assert_eq!(
            versions(&l, Runtime::Go),
            [("1.25".into(), "gvm"), ("1.24.1".into(), "goenv"), ("1.23.12".into(), "gvm"), ("1.22.5".into(), "asdf"), ("1.21.0".into(), "mise"), ("1.20.14".into(), "go install")]
        );
        let asdf = installed(&l, Runtime::Go).into_iter().find(|i| i.manager == "asdf").unwrap();
        assert_eq!(asdf.root, h.join(".asdf/installs/golang/1.22.5/go"), "its root is the go folder inside");
        assert_eq!(asdf.bin, h.join(".asdf/installs/golang/1.22.5/go/bin"));
        let _ = std::fs::remove_dir_all(&h);
    }

    #[test]
    fn a_version_is_found_by_its_name_a_prefix_or_at_least() {
        let h = home("find");
        for v in ["go1.23.12", "go1.25.0", "go1.25.3"] {
            file(&h.join(".gvm/gos").join(v).join("bin/go"));
        }
        let l = Layout::at(&h);
        assert_eq!(find(&l, Runtime::Go, "1.25").unwrap().version, "1.25.3", "the newest of the minor version");
        assert_eq!(find(&l, Runtime::Go, "1.25.0").unwrap().version, "1.25.0");
        assert_eq!(find(&l, Runtime::Go, "go1.23.12").unwrap().version, "1.23.12", "by the tool's own name");
        assert!(find(&l, Runtime::Go, "1.2").is_none());
        // go.mod's `go 1.24` asks for 1.24 or newer: the oldest that does.
        assert_eq!(find_at_least(&l, Runtime::Go, "1.24").unwrap().version, "1.25.0");
        assert_eq!(find_at_least(&l, Runtime::Go, "1.23").unwrap().version, "1.23.12");
        assert!(find_at_least(&l, Runtime::Go, "1.26").is_none());
        let _ = std::fs::remove_dir_all(&h);
    }

    // gvm is a tool of unix shells: its paths here are written with `/`.
    #[cfg(unix)]
    #[test]
    fn go_under_gvm_gets_its_own_package_set_and_others_leave_a_gvm_one() {
        let h = home("gopath");
        file(&h.join(".gvm/gos/go1.25/bin/go"));
        std::fs::create_dir_all(h.join(".gvm/pkgsets/go1.25/global/bin")).unwrap();
        file(&h.join(".goenv/versions/1.24.1/bin/go"));
        let l = Layout::at(&h);
        let gvm = activate(&l, &find(&l, Runtime::Go, "1.25").unwrap());
        assert_eq!(gvm.vars, [("GOROOT".to_string(), h.join(".gvm/gos/go1.25").to_string_lossy().into_owned()), ("GOPATH".to_string(), h.join(".gvm/pkgsets/go1.25/global").to_string_lossy().into_owned())]);
        assert_eq!(gvm.path, [h.join(".gvm/pkgsets/go1.25/global/bin"), h.join(".gvm/gos/go1.25/bin")]);
        let other = activate(&l, &find(&l, Runtime::Go, "1.24").unwrap());
        assert!(other.leave_gvm_gopath && other.vars.iter().all(|(k, _)| k != "GOPATH"));
        // For a process: a GOPATH that a gvm shell left is put back, one of the user's own is not.
        let env = other.env(&h, Some(std::ffi::OsStr::new("/usr/bin")), Some("/x/.gvm/pkgsets/go1.23.12/global"));
        assert!(env.contains(&("GOPATH".to_string(), h.join("go").to_string_lossy().into_owned())), "{env:?}");
        let env = other.env(&h, Some(std::ffi::OsStr::new("/usr/bin")), Some("/work/gopath"));
        assert!(env.iter().all(|(k, _)| k != "GOPATH"));
        let path = env.iter().find(|(k, _)| k == "PATH").unwrap().1.clone();
        assert!(path.starts_with(&h.join(".goenv/versions/1.24.1/bin").to_string_lossy().into_owned()) && path.ends_with("/usr/bin"), "{path}");
        let _ = std::fs::remove_dir_all(&h);
    }

    #[test]
    fn node_python_php_and_rust_are_found_where_their_managers_keep_them() {
        let h = home("others");
        for v in ["v18.20.7", "v20.11.0"] {
            file(&h.join(".nvm/versions/node").join(v).join("bin/node"));
        }
        file(&h.join("Library/Application Support/fnm/node-versions/v22.1.0/installation/bin/node"));
        file(&h.join(".volta/tools/image/node/21.0.0/bin/node"));
        file(&h.join(".pyenv/versions/3.12.1/bin/python"));
        file(&h.join(".local/share/uv/python/cpython-3.13.0-macos-aarch64-none/bin/python3"));
        file(&h.join(".phpenv/versions/8.2.10/bin/php"));
        file(&h.join(".phpbrew/php/php-8.3.4/bin/php"));
        let host = if std::env::consts::ARCH == "aarch64" { "aarch64-apple-darwin" } else { "x86_64-apple-darwin" };
        let other = if std::env::consts::ARCH == "aarch64" { "x86_64-apple-darwin" } else { "aarch64-apple-darwin" };
        file(&h.join(format!(".rustup/toolchains/stable-{host}/bin/rustc")));
        file(&h.join(format!(".rustup/toolchains/1.85.0-{host}/bin/rustc")));
        file(&h.join(format!(".rustup/toolchains/nightly-2024-08-01-{host}/bin/rustc")));
        // One for the other processor is left out.
        file(&h.join(format!(".rustup/toolchains/beta-{other}/bin/rustc")));
        let l = Layout::at(&h);
        assert_eq!(versions(&l, Runtime::Node), [("22.1.0".into(), "fnm"), ("21.0.0".into(), "volta"), ("20.11.0".into(), "nvm"), ("18.20.7".into(), "nvm")]);
        assert_eq!(versions(&l, Runtime::Python), [("3.13.0".into(), "uv"), ("3.12.1".into(), "pyenv")]);
        assert_eq!(versions(&l, Runtime::Php), [("8.3.4".into(), "phpbrew"), ("8.2.10".into(), "phpenv")]);
        let rust = versions(&l, Runtime::Rust);
        assert!(rust.contains(&("1.85.0".into(), "rustup")) && rust.contains(&("nightly-2024-08-01".into(), "rustup")) && !rust.iter().any(|(v, _)| v == "beta"), "{rust:?}");
        let r = activate(&l, &find(&l, Runtime::Rust, "1.85").unwrap());
        assert_eq!(r.vars, [("RUSTUP_TOOLCHAIN".to_string(), format!("1.85.0-{host}"))]);
        let n = activate(&l, &find(&l, Runtime::Node, "20").unwrap());
        assert_eq!(n.path, [h.join(".nvm/versions/node/v20.11.0/bin")]);
        assert_eq!(n.label, "Node.js 20.11.0");
        let _ = std::fs::remove_dir_all(&h);
    }

    #[cfg(unix)]
    #[test]
    fn brew_versions_are_named_by_the_folder_they_link_to() {
        let h = home("brew");
        let prefix = h.join("brew");
        file(&prefix.join("Cellar/php@8.3/8.3.14/bin/php"));
        file(&prefix.join("Cellar/php/8.4.1/bin/php"));
        std::fs::create_dir_all(prefix.join("opt")).unwrap();
        std::os::unix::fs::symlink(prefix.join("Cellar/php@8.3/8.3.14"), prefix.join("opt/php@8.3")).unwrap();
        std::os::unix::fs::symlink(prefix.join("Cellar/php/8.4.1"), prefix.join("opt/php")).unwrap();
        let l = Layout::at(&h).with_brew(&prefix);
        assert_eq!(versions(&l, Runtime::Php), [("8.4.1".into(), "brew"), ("8.3.14".into(), "brew")]);
        assert_eq!(find(&l, Runtime::Php, "8.3").unwrap().version, "8.3.14");
        let _ = std::fs::remove_dir_all(&h);
    }

    #[test]
    fn a_projects_virtual_environment_is_offered_but_never_chosen_for_it() {
        let h = home("venv");
        let proj = h.join("proj");
        file(&proj.join(".venv/bin/python"));
        std::fs::write(proj.join(".venv/pyvenv.cfg"), "home = /usr/bin\nversion = 3.12.1\n").unwrap();
        let v = venvs(&proj);
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].version, "3.12.1 (.venv)");
        let a = activate(&Layout::at(&h), &v[0]);
        assert_eq!(a.vars, [("VIRTUAL_ENV".to_string(), proj.join(".venv").to_string_lossy().into_owned())]);
        assert!(venvs(&h).is_empty());
        let _ = std::fs::remove_dir_all(&h);
    }

    /// What this computer has installed, as the developer's own setup shows it (versions only).
    #[test]
    #[ignore = "looks at the real home folder of whoever runs it"]
    fn the_real_computer_lists_its_versions() {
        let Some(l) = Layout::from_env() else { return };
        for rt in Runtime::ALL {
            let all = installed(&l, rt);
            println!("{}: {}", rt.name(), all.iter().map(|i| format!("{} ({})", i.version, i.manager)).collect::<Vec<_>>().join(", "));
        }
    }

    #[test]
    fn a_shell_is_known_by_its_program() {
        assert_eq!(Shell::of("/bin/zsh"), Some(Shell::Posix));
        assert_eq!(Shell::of("/opt/homebrew/bin/fish"), Some(Shell::Fish));
        assert_eq!(Shell::of("C:\\Program Files\\PowerShell\\7\\pwsh.exe"), Some(Shell::PowerShell));
        assert_eq!(Shell::of("cmd.exe"), Some(Shell::Cmd));
        assert_eq!(Shell::of("/usr/bin/xonsh"), None);
        assert_eq!(Shell::Posix.source(Path::new("/tmp/it's here.sh")), " . '/tmp/it'\\''s here.sh'");
    }

    #[test]
    fn the_script_puts_the_folders_in_front_after_the_users_own_start_up() {
        let a = Activation {
            path: vec![PathBuf::from("/g/pkg/bin"), PathBuf::from("/g/bin")],
            vars: vec![("GOROOT".into(), "/g".into())],
            label: "Go 1.25".into(),
            leave_gvm_gopath: false,
        };
        let b = Activation { path: vec![PathBuf::from("/n/bin")], label: "Node.js 20".into(), leave_gvm_gopath: true, ..Activation::default() };
        let sh = script(&[a.clone(), b.clone()], Shell::Posix);
        assert!(sh.contains("export GOROOT='/g'\n"), "{sh}");
        assert!(sh.contains("export PATH='/g/pkg/bin':'/g/bin':'/n/bin':\"$PATH\"\n"), "{sh}");
        assert!(sh.contains("*/.gvm/pkgsets/*) export GOPATH=\"$HOME/go\""), "{sh}");
        assert!(sh.contains("'Go 1.25 · Node.js 20'"), "{sh}");
        let fish = script(std::slice::from_ref(&a), Shell::Fish);
        assert!(fish.contains("set -gx GOROOT '/g'") && fish.contains("set -gx PATH '/g/pkg/bin' '/g/bin' $PATH"), "{fish}");
        let ps = script(std::slice::from_ref(&a), Shell::PowerShell);
        assert!(ps.contains("$env:GOROOT = '/g'"), "{ps}");
        let cmd = script(&[a], Shell::Cmd);
        assert!(cmd.contains("set \"GOROOT=/g\"") && cmd.contains("set \"PATH=/g/pkg/bin;/g/bin;%PATH%\""), "{cmd}");
        assert_eq!(script(&[], Shell::Posix).lines().count(), 2, "nothing chosen is a comment and a message");
    }
}
