//! Finding, checking and installing language servers.
//!
//! An app started from the Finder/Dock gets a bare `PATH`, so besides the
//! process's own `PATH` we ask the user's login shell for theirs (that's
//! where nvm, fnm, asdf, gvm, rbenv … put themselves) and look in the usual
//! per-user tool folders. Every candidate is checked (`--version`), so a
//! rustup placeholder for an uninstalled component doesn't count.
//!
//! Servers Mojipad installs itself live in `<data dir>/servers/<name>/<version>/`.

use std::collections::HashSet;
use std::ffi::OsString;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use crate::code::Lang;
use crate::lsp::Server;
use crate::pins::{self, Pinned, Pins, Runtime};

/// How Mojipad can install a server.
#[derive(Debug, PartialEq, Eq)]
pub enum Install {
    /// Not offered (the hint says how).
    None,
    /// `npm install` these packages into Mojipad's folder; the first is the
    /// server itself.
    Npm(&'static [&'static str]),
    /// `rustup component add rust-analyzer`, else the release binary.
    RustAnalyzer,
    /// `go install <module>@latest` into Mojipad's folder.
    Go(&'static str),
    /// Apple's command line tools on macOS, else the release zip.
    Clangd,
    /// A global install command.
    Command(&'static [&'static str]),
}

/// A language server Mojipad knows about.
#[derive(Debug)]
pub struct Spec {
    /// Shown to the user ("pyright").
    pub name: &'static str,
    /// Executable name.
    pub exe: &'static str,
    pub args: &'static [&'static str],
    /// Arguments that print the version (empty: don't run it to ask).
    pub version_args: &'static [&'static str],
    /// The npm package it comes from (its version is read from there).
    pub npm: Option<&'static str>,
    /// Drop candidates whose version check fails (rustup placeholders).
    pub strict: bool,
    pub install: Install,
    /// The command to install it by hand.
    pub hint: &'static str,
}

const fn spec(name: &'static str, exe: &'static str, args: &'static [&'static str]) -> Spec {
    Spec { name, exe, args, version_args: &["--version"], npm: None, strict: false, install: Install::None, hint: "" }
}

static RUST: [Spec; 1] = [Spec {
    strict: true,
    install: Install::RustAnalyzer,
    hint: "rustup component add rust-analyzer",
    ..spec("rust-analyzer", "rust-analyzer", &[])
}];
static GO: [Spec; 1] = [Spec {
    version_args: &["version"],
    install: Install::Go("golang.org/x/tools/gopls"),
    hint: "go install golang.org/x/tools/gopls@latest",
    ..spec("gopls", "gopls", &[])
}];
static C: [Spec; 1] = [Spec {
    install: Install::Clangd,
    hint: if cfg!(target_os = "macos") { "xcode-select --install" } else { "https://clangd.llvm.org/installation" },
    ..spec("clangd", "clangd", &[])
}];
static PYTHON: [Spec; 3] = [
    Spec {
        version_args: &[],
        npm: Some("basedpyright"),
        hint: "npm install -g basedpyright",
        ..spec("basedpyright", "basedpyright-langserver", &["--stdio"])
    },
    Spec {
        version_args: &[],
        npm: Some("pyright"),
        install: Install::Npm(&["pyright"]),
        hint: "npm install -g pyright",
        ..spec("pyright", "pyright-langserver", &["--stdio"])
    },
    Spec { hint: "pipx install python-lsp-server", ..spec("pylsp", "pylsp", &[]) },
];
static JS: [Spec; 1] = [Spec {
    npm: Some("typescript-language-server"),
    install: Install::Npm(&["typescript-language-server", "typescript"]),
    hint: "npm install -g typescript-language-server typescript",
    ..spec("typescript-language-server", "typescript-language-server", &["--stdio"])
}];
static RUBY: [Spec; 2] = [
    Spec { hint: "gem install ruby-lsp", ..spec("ruby-lsp", "ruby-lsp", &[]) },
    Spec { hint: "gem install solargraph", ..spec("solargraph", "solargraph", &["stdio"]) },
];
static PHP: [Spec; 1] = [Spec {
    npm: Some("intelephense"),
    install: Install::Npm(&["intelephense"]),
    hint: "npm install -g intelephense",
    ..spec("intelephense", "intelephense", &["--stdio"])
}];
static CSHARP: [Spec; 1] = [Spec {
    install: Install::Command(&["dotnet", "tool", "install", "--global", "csharp-ls"]),
    hint: "dotnet tool install --global csharp-ls",
    ..spec("csharp-ls", "csharp-ls", &[])
}];
static JAVA: [Spec; 1] = [Spec {
    version_args: &[],
    hint: if cfg!(target_os = "macos") { "brew install jdtls" } else { "https://github.com/eclipse-jdtls/eclipse.jdt.ls" },
    ..spec("jdtls", "jdtls", &[])
}];

/// The servers for `lang`, preferred first.
pub fn specs(lang: Lang) -> &'static [Spec] {
    match lang {
        Lang::Rust => &RUST,
        Lang::Go => &GO,
        Lang::C | Lang::Cpp => &C,
        Lang::Python => &PYTHON,
        Lang::JavaScript | Lang::TypeScript | Lang::Tsx => &JS,
        Lang::Ruby => &RUBY,
        Lang::Php => &PHP,
        Lang::CSharp => &CSHARP,
        Lang::Java => &JAVA,
    }
}

/// The settings key for a language's server ("php"; "js" covers
/// TypeScript, "c" covers C++).
pub fn lang_key(lang: Lang) -> &'static str {
    match lang {
        Lang::Rust => "rust",
        Lang::Go => "go",
        Lang::C | Lang::Cpp => "c",
        Lang::Python => "python",
        Lang::JavaScript | Lang::TypeScript | Lang::Tsx => "js",
        Lang::Ruby => "ruby",
        Lang::Php => "php",
        Lang::CSharp => "csharp",
        Lang::Java => "java",
    }
}

/// The language's display name for messages ("PHP").
pub fn lang_name(lang: Lang) -> &'static str {
    match lang {
        Lang::Rust => "Rust",
        Lang::Go => "Go",
        Lang::C | Lang::Cpp => "C/C++",
        Lang::Python => "Python",
        Lang::JavaScript | Lang::TypeScript | Lang::Tsx => "JavaScript/TypeScript",
        Lang::Ruby => "Ruby",
        Lang::Php => "PHP",
        Lang::CSharp => "C#",
        Lang::Java => "Java",
    }
}

/// The server Mojipad offers to install for `lang`.
pub fn installable(lang: Lang) -> Option<&'static Spec> {
    specs(lang).iter().find(|s| s.install != Install::None)
}

/// Where a server was found.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Source {
    /// Matches what the project pins (its Rust toolchain, its Node …).
    Pinned,
    /// The user's `PATH` (their shell's).
    Path,
    /// Installed by Mojipad.
    Mojipad,
    /// Another usual folder (an nvm version not in use …).
    Other,
    /// A path the user chose.
    Chosen,
}

/// An installed server that answered its version check.
#[derive(Clone, Debug)]
pub struct Found {
    pub spec: &'static Spec,
    pub exe: PathBuf,
    pub version: Option<String>,
    pub source: Source,
}

impl Found {
    pub fn server(&self) -> Server {
        Server { name: self.spec.name, exe: self.exe.clone(), args: self.spec.args, path_first: Vec::new(), env: Vec::new() }
    }

    /// The server set up as the project wants (its runtime first on `PATH`).
    pub fn server_for(&self, lang: Lang, want: &Want) -> Server {
        let mut s = self.server();
        if let Some(rt) = pins::runtime_for(lang, self.spec.name)
            && let Some((_, _, Some(bin))) = want.runtimes.iter().find(|(r, _, _)| *r == rt)
        {
            s.path_first.push(bin.clone());
        }
        if self.spec.install == Install::RustAnalyzer
            && let Some((_, pin)) = &want.server
            && self.source == Source::Pinned
        {
            // cargo & co. run through rustup proxies: same toolchain.
            s.env.push(("RUSTUP_TOOLCHAIN".into(), pin.version.clone()));
        }
        s
    }

    /// "intelephense 1.14.4".
    pub fn label(&self) -> String {
        match &self.version {
            Some(v) => format!("{} {v}", self.spec.name),
            None => self.spec.name.to_string(),
        }
    }
}

/// What a project wants for one language's server.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Want {
    /// A server version (`.mojipad/settings.json`, with the server it names,
    /// if it names one) or, for Rust, the toolchain channel.
    pub server: Option<(Option<&'static str>, Pinned)>,
    /// Runtimes the language's servers run on, with their `bin` folder when
    /// that version is installed.
    pub runtimes: Vec<(Runtime, Pinned, Option<PathBuf>)>,
}

impl Want {
    /// What `pins` ask of `lang`'s servers.
    pub fn new(lang: Lang, pins: &Pins) -> Want {
        let key = lang_key(lang);
        let mut w = Want::default();
        if lang == Lang::Rust {
            w.server = pins.rust.clone().map(|p| (None, p));
        } else {
            w.server = specs(lang)
                .iter()
                .find_map(|s| pins.servers.get(s.name).map(|p| (Some(s.name), p.clone())))
                .or_else(|| pins.servers.get(key).map(|p| (None, p.clone())));
        }
        for spec in specs(lang) {
            if let Some(rt) = pins::runtime_for(lang, spec.name)
                && !w.runtimes.iter().any(|(r, _, _)| *r == rt)
                && let Some(p) = pins.runtime(rt)
            {
                w.runtimes.push((rt, p.clone(), pins::runtime_bin(rt, &p.version)));
            }
        }
        w
    }
}

/// The server to use, and the project's pin when no installed server meets
/// it.
pub struct Choice<'a> {
    pub found: Option<&'a Found>,
    pub unmet: Option<Pinned>,
}

/// Which of `found` to use: one meeting the project's pin, else the chosen
/// path, else the first.
pub fn pick<'a>(found: &'a [Found], want: &Want, chosen: Option<&Path>) -> Choice<'a> {
    let fallback = choose(found, chosen).or(found.first());
    let Some((name, pin)) = &want.server else { return Choice { found: fallback, unmet: None } };
    match found.iter().find(|f| name.is_none_or(|n| n == f.spec.name) && meets(f, pin)) {
        Some(f) => Choice { found: Some(f), unmet: None },
        None => Choice { found: fallback, unmet: Some(pin.clone()) },
    }
}

/// Does `f` have the pinned version?
pub fn meets(f: &Found, pin: &Pinned) -> bool {
    (f.spec.install == Install::RustAnalyzer && f.source == Source::Pinned) || f.version.as_deref().is_some_and(|v| pins::matches(v, &pin.version))
}

/// Every working server for `lang`: by preference, then where it was found
/// (what the project pins, PATH, Mojipad's, elsewhere), newest version first.
pub fn discover(lang: Lang, servers_dir: Option<&Path>, want: &Want) -> Vec<Found> {
    let mut dirs: Vec<(PathBuf, Source)> = want.runtimes.iter().filter_map(|(_, _, b)| b.clone()).map(|b| (b, Source::Pinned)).collect();
    dirs.extend(search_dirs());
    let mut seen_dirs = HashSet::new();
    dirs.retain(|(d, _)| seen_dirs.insert(d.clone()));
    let mut seen = HashSet::new();
    let mut cands: Vec<(usize, Found)> = Vec::new();
    for (i, spec) in specs(lang).iter().enumerate() {
        let mut add = |exe: PathBuf, source: Source, version: Option<String>| {
            let key = std::fs::canonicalize(&exe).unwrap_or_else(|_| exe.clone());
            if seen.insert(key) {
                cands.push((i, Found { spec, exe, version, source }));
            }
        };
        for (dir, source) in &dirs {
            for exe in exe_names(spec.exe) {
                let p = dir.join(&exe);
                if p.is_file() && usable(&p) {
                    add(p, *source, None);
                }
            }
        }
        if let Some(sd) = servers_dir {
            for (exe, version) in managed(sd, spec) {
                add(exe, Source::Mojipad, Some(version));
            }
        }
        if spec.install == Install::RustAnalyzer
            && let Some((_, pin)) = &want.server
            && let Some(exe) = rustup_which(&pin.version)
        {
            add(exe, Source::Pinned, None);
        }
    }
    // Check them all at once (each is a process start).
    let checked: Vec<Option<(usize, Found)>> = std::thread::scope(|s| {
        let handles: Vec<_> = cands
            .into_iter()
            .map(|(i, mut f)| {
                s.spawn(move || {
                    if f.version.is_none() {
                        f.version = check(f.spec, &f.exe).ok()?;
                    }
                    Some((i, f))
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().ok().flatten()).collect()
    });
    let mut found: Vec<(usize, Found)> = checked.into_iter().flatten().collect();
    found.sort_by(|(ia, a), (ib, b)| {
        ia.cmp(ib).then(a.source.cmp(&b.source)).then_with(|| version_key(&b.version).cmp(&version_key(&a.version)))
    });
    found.into_iter().map(|(_, f)| f).collect()
}

/// A server at a path the user chose (its kind guessed from the file name).
pub fn at_path(lang: Lang, exe: &Path) -> Option<Found> {
    if !exe.is_file() {
        return None;
    }
    let stem = exe.file_stem()?.to_string_lossy().to_string();
    let specs = specs(lang);
    let spec = specs.iter().find(|s| s.exe == stem).unwrap_or(&specs[0]);
    let version = check(spec, exe).ok().flatten();
    Some(Found { spec, exe: exe.to_path_buf(), version, source: Source::Chosen })
}

/// Which of `found` to use: the chosen path, else the first.
pub fn choose<'a>(found: &'a [Found], chosen: Option<&Path>) -> Option<&'a Found> {
    match chosen {
        Some(c) => {
            let c = std::fs::canonicalize(c).unwrap_or_else(|_| c.to_path_buf());
            found.iter().find(|f| std::fs::canonicalize(&f.exe).unwrap_or_else(|_| f.exe.clone()) == c)
        }
        None => found.first(),
    }
}

fn version_key(v: &Option<String>) -> Vec<u64> {
    v.as_deref()
        .unwrap_or("")
        .split(|c: char| !c.is_ascii_digit())
        .filter(|s| !s.is_empty())
        .map(|s| s.parse().unwrap_or(0))
        .collect()
}

/// Servers in Mojipad's own folder: `<dir>/<name>/<version>/…/<exe>`.
fn managed(servers_dir: &Path, spec: &Spec) -> Vec<(PathBuf, String)> {
    let Ok(rd) = std::fs::read_dir(servers_dir.join(spec.name)) else { return Vec::new() };
    let mut out = Vec::new();
    for e in rd.flatten() {
        let version = e.file_name().to_string_lossy().to_string();
        if version.starts_with('.') {
            continue; // an install in progress
        }
        for sub in ["node_modules/.bin", "bin", ""] {
            for exe in exe_names(spec.exe) {
                let p = e.path().join(sub).join(exe);
                if p.is_file() {
                    out.push((p, version.clone()));
                }
            }
        }
    }
    out
}

fn exe_names(name: &str) -> Vec<String> {
    if cfg!(windows) { vec![format!("{name}.exe"), format!("{name}.cmd")] } else { vec![name.to_string()] }
}

/// macOS's /usr/bin developer tools are stubs that pop up an installer when
/// the command line tools are missing.
fn usable(p: &Path) -> bool {
    if cfg!(target_os = "macos") && p.starts_with("/usr/bin") {
        return Path::new("/Library/Developer/CommandLineTools/usr/bin").exists()
            || Path::new("/Applications/Xcode.app").exists();
    }
    true
}

/// A server's version; `Err` if it doesn't work (only for strict specs).
fn check(spec: &Spec, exe: &Path) -> Result<Option<String>, ()> {
    if let Some(pkg) = spec.npm
        && let Some(v) = npm_version(exe, pkg)
    {
        return Ok(Some(v));
    }
    if spec.version_args.is_empty() {
        return Ok(None);
    }
    let mut cmd = Command::new(exe);
    cmd.args(spec.version_args).env("PATH", spawn_path(exe));
    match run(cmd, Duration::from_secs(8)) {
        Run::Exited { ok: true, output } => Ok(parse_version(&output)),
        Run::Exited { ok: false, .. } | Run::NotStarted if spec.strict => Err(()),
        Run::NotStarted => Err(()),
        _ => Ok(None),
    }
}

/// The version of npm package `pkg` that `exe` comes from.
fn npm_version(exe: &Path, pkg: &str) -> Option<String> {
    let real = std::fs::canonicalize(exe).unwrap_or_else(|_| exe.to_path_buf());
    for start in [real.as_path(), exe] {
        for dir in start.ancestors().skip(1).take(6) {
            for rel in [PathBuf::from("package.json"), Path::new("node_modules").join(pkg).join("package.json"), Path::new("lib/node_modules").join(pkg).join("package.json")] {
                let Ok(bytes) = std::fs::read(dir.join(&rel)) else { continue };
                let Ok(v) = serde_json::from_slice::<serde_json::Value>(&bytes) else { continue };
                if v.get("name").and_then(|n| n.as_str()) == Some(pkg) {
                    return v.get("version").and_then(|n| n.as_str()).map(str::to_string);
                }
            }
        }
    }
    None
}

/// "1.84.0" from "rust-analyzer 1.84.0 (9fc6b43 2025-01-07)".
pub fn parse_version(out: &str) -> Option<String> {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    let re = RE.get_or_init(|| regex::Regex::new(r"\d+\.\d+(?:\.\d+)?(?:-[0-9A-Za-z.]+)?").unwrap());
    re.find(out).map(|m| m.as_str().to_string())
}

// -------------------------------------------------------------------------
// Where to look

/// The user's `PATH` as their login shell sets it (empty on Windows, where
/// apps get the full `PATH` anyway).
pub fn shell_path() -> &'static [PathBuf] {
    static P: OnceLock<Vec<PathBuf>> = OnceLock::new();
    P.get_or_init(read_shell_path)
}

const MARK: &str = "_MOJIPAD_PATH_";

fn read_shell_path() -> Vec<PathBuf> {
    if cfg!(windows) || std::env::var_os("MOJIPAD_NO_SHELL_PATH").is_some() {
        return Vec::new();
    }
    let shell = std::env::var_os("SHELL").unwrap_or_else(|| if cfg!(target_os = "macos") { "/bin/zsh".into() } else { "/bin/sh".into() });
    let mut cmd = Command::new(shell);
    // Interactive too: nvm & co. usually set themselves up in ~/.zshrc.
    cmd.args(["-ilc", &format!("printf '\\n{MARK}%s{MARK}\\n' \"$PATH\"")]);
    match run(cmd, Duration::from_secs(6)) {
        Run::Exited { output, .. } => parse_shell_path(&output),
        _ => Vec::new(),
    }
}

fn parse_shell_path(out: &str) -> Vec<PathBuf> {
    let Some(start) = out.find(MARK) else { return Vec::new() };
    let rest = &out[start + MARK.len()..];
    let Some(end) = rest.find(MARK) else { return Vec::new() };
    std::env::split_paths(&rest[..end]).filter(|p| p.is_absolute()).collect()
}

/// Folders to look in, with where they count as.
fn search_dirs() -> Vec<(PathBuf, Source)> {
    let mut dirs: Vec<(PathBuf, Source)> = Vec::new();
    for d in shell_path().iter().cloned().chain(std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect::<Vec<_>>()).unwrap_or_default()) {
        dirs.push((d, Source::Path));
    }
    for d in other_dirs() {
        dirs.push((d, Source::Other));
    }
    let mut seen = HashSet::new();
    dirs.retain(|(d, _)| seen.insert(d.clone()));
    dirs
}

/// Usual tool folders, newest versions first for version managers.
fn other_dirs() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from);
    if !cfg!(windows) {
        for d in ["/opt/homebrew/bin", "/usr/local/bin", "/opt/local/bin", "/usr/bin"] {
            dirs.push(d.into());
        }
        if cfg!(target_os = "macos") {
            dirs.push("/Library/Developer/CommandLineTools/usr/bin".into());
        }
    }
    if let Some(home) = &home {
        for d in [".cargo/bin", "go/bin", ".local/bin", ".npm-global/bin", ".volta/bin", ".bun/bin", ".deno/bin", ".yarn/bin", ".dotnet/tools", ".asdf/shims", ".local/share/mise/shims", ".rbenv/shims", ".pyenv/shims", "Library/pnpm", ".local/share/pnpm"] {
            dirs.push(home.join(d));
        }
        let fnm = std::env::var_os("FNM_DIR").map(PathBuf::from);
        for (base, tail) in [
            (home.join(".nvm/versions/node"), "bin"),
            (fnm.clone().unwrap_or_else(|| home.join("Library/Application Support/fnm")).join("node-versions"), "installation/bin"),
            (home.join(".local/share/fnm/node-versions"), "installation/bin"),
            (home.join(".gvm/gos"), "bin"),
            (home.join(".gvm/pkgsets"), "global/bin"),
        ] {
            dirs.extend(versions_in(&base).into_iter().map(|v| v.join(tail)));
        }
    }
    if let Some(appdata) = std::env::var_os("APPDATA").map(PathBuf::from) {
        dirs.push(appdata.join("npm"));
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA").map(PathBuf::from) {
        dirs.push(local.join("Volta").join("bin"));
    }
    dirs
}

/// Subfolders of `base`, newest version first.
fn versions_in(base: &Path) -> Vec<PathBuf> {
    let Ok(rd) = std::fs::read_dir(base) else { return Vec::new() };
    let mut v: Vec<PathBuf> = rd.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
    v.sort_by_key(|p| std::cmp::Reverse(version_key(&Some(p.file_name().unwrap_or_default().to_string_lossy().to_string()))));
    v
}

/// A tool (npm, go, rustup …) anywhere we look.
pub fn which(name: &str) -> Option<PathBuf> {
    search_dirs()
        .into_iter()
        .flat_map(|(d, _)| exe_names(name).into_iter().map(move |n| d.join(n)))
        .find(|p| p.is_file() && usable(p))
}

/// rust-analyzer of an installed toolchain (without installing anything).
fn rustup_which(channel: &str) -> Option<PathBuf> {
    let mut cmd = Command::new(which("rustup")?);
    cmd.args(["which", "rust-analyzer", "--toolchain", channel]).env("RUSTUP_AUTO_INSTALL", "0");
    match run(cmd, Duration::from_secs(8)) {
        Run::Exited { ok: true, output } => {
            let p = PathBuf::from(output.lines().map(str::trim).find(|l| !l.is_empty())?);
            p.is_file().then_some(p)
        }
        _ => None,
    }
}

/// `PATH` for running `exe`: its own folder first (so `#!/usr/bin/env node`
/// finds the node next to it), then node's, then the user's.
pub fn spawn_path(exe: &Path) -> OsString {
    spawn_path_with(&[], exe)
}

/// [`spawn_path`] with `first` (a pinned runtime) ahead of everything.
pub fn spawn_path_with(first: &[PathBuf], exe: &Path) -> OsString {
    let mut dirs: Vec<PathBuf> = first.to_vec();
    if let Some(d) = exe.parent() {
        dirs.push(d.to_path_buf());
        if let Ok(real) = std::fs::canonicalize(exe).map(|p| crate::file::simplify(&p))
            && let Some(rd) = real.parent()
        {
            dirs.push(rd.to_path_buf());
        }
    }
    if !dirs.iter().any(|d| exe_names("node").iter().any(|n| d.join(n).is_file()))
        && let Some(node) = which("node")
        && let Some(d) = node.parent()
    {
        dirs.push(d.to_path_buf());
    }
    dirs.extend(shell_path().iter().cloned());
    if let Some(p) = std::env::var_os("PATH") {
        dirs.extend(std::env::split_paths(&p));
    }
    let mut seen = HashSet::new();
    dirs.retain(|d| seen.insert(d.clone()));
    std::env::join_paths(dirs).unwrap_or_default()
}

// -------------------------------------------------------------------------
// Running things

enum Run {
    Exited { ok: bool, output: String },
    NotStarted,
    TimedOut,
}

/// Run `cmd` with stdout+stderr captured, killing it after `limit`.
fn run(mut cmd: Command, limit: Duration) -> Run {
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let Ok(mut child) = cmd.spawn() else { return Run::NotStarted };
    let (tx, rx) = mpsc::channel();
    for pipe in [child.stdout.take().map(|p| Box::new(p) as Box<dyn Read + Send>), child.stderr.take().map(|p| Box::new(p) as Box<dyn Read + Send>)].into_iter().flatten() {
        let tx = tx.clone();
        std::thread::spawn(move || {
            let mut pipe = pipe;
            let mut buf = Vec::new();
            let _ = pipe.read_to_end(&mut buf);
            let _ = tx.send(buf);
        });
    }
    drop(tx);
    let deadline = Instant::now() + limit;
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Run::TimedOut;
            }
        }
    };
    // A grandchild may hold the pipes open: don't wait for it long.
    let mut output = String::new();
    for _ in 0..2 {
        match rx.recv_timeout(Duration::from_secs(2)) {
            Ok(b) => output.push_str(&String::from_utf8_lossy(&b)),
            Err(_) => break,
        }
    }
    Run::Exited { ok: status.success(), output }
}

/// Run an install step; on failure the error carries the last lines of
/// its output.
fn step(mut cmd: Command, what: &str, log: &mut dyn FnMut(&str)) -> Result<String, String> {
    let shown = format!("{cmd:?}").replace('"', "");
    log(&shown);
    if let Some(prog) = cmd.get_program().to_str().map(PathBuf::from) {
        cmd.env("PATH", spawn_path(&prog));
    }
    match run(cmd, Duration::from_secs(15 * 60)) {
        Run::Exited { ok: true, output } => Ok(output),
        Run::Exited { ok: false, output } => {
            let tail: Vec<&str> = output.lines().filter(|l| !l.trim().is_empty()).collect();
            let tail = tail[tail.len().saturating_sub(6)..].join("\n");
            Err(format!("{what} failed:\n{tail}"))
        }
        Run::NotStarted => Err(format!("{what}: couldn't run {shown}")),
        Run::TimedOut => Err(format!("{what}: timed out")),
    }
}

// -------------------------------------------------------------------------
// Installing

/// What installing `spec` needs that's missing ("Node.js"), if anything.
pub fn missing_tool(spec: &Spec) -> Option<&'static str> {
    match &spec.install {
        Install::None => Some(""),
        Install::Npm(_) => which("npm").is_none().then_some("Node.js (npm)"),
        Install::Go(_) => which("go").is_none().then_some("Go"),
        Install::RustAnalyzer | Install::Clangd => None,
        Install::Command(c) => which(c[0]).is_none().then_some(match c[0] {
            "dotnet" => ".NET SDK",
            other => other,
        }),
    }
}

/// How an install ended.
#[derive(Debug, PartialEq, Eq)]
pub enum Installed {
    /// Ready to use.
    Done,
    /// Another installer took over (Apple's command line tools).
    Started,
}

/// Can Mojipad install a given version of `spec`?
pub fn can_install_version(spec: &Spec) -> bool {
    match &spec.install {
        Install::Npm(_) | Install::Go(_) => true,
        Install::RustAnalyzer => which("rustup").is_some(),
        Install::Clangd => !cfg!(target_os = "macos"),
        Install::Command(c) => c[0] == "dotnet",
        Install::None => false,
    }
}

/// Install `spec` (`version`, else the latest) into `servers_dir` where
/// it's ours, reporting steps to `log`. Blocks; run it in the background.
pub fn install(spec: &'static Spec, version: Option<&str>, servers_dir: &Path, log: &mut dyn FnMut(&str)) -> Result<Installed, String> {
    if version.is_some_and(|v| !pins::is_version(v) && !(spec.install == Install::RustAnalyzer)) {
        return Err(format!("not a version: {}", version.unwrap_or_default()));
    }
    let base = servers_dir.join(spec.name);
    let tmp = base.join(format!(".installing-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let result = install_into(spec, version, &tmp, log);
    if result.is_err() {
        let _ = std::fs::remove_dir_all(&tmp);
    }
    let version = match result? {
        Some(v) => v,
        None => return Ok(if matches!(spec.install, Install::Clangd) { Installed::Started } else { Installed::Done }),
    };
    let dest = base.join(&version);
    let _ = std::fs::remove_dir_all(&dest);
    std::fs::rename(&tmp, &dest).map_err(|e| format!("{}: {e}", dest.display()))?;
    Ok(Installed::Done)
}

/// Install into `tmp`; the version if it went there, `None` if installed
/// elsewhere (globally, or by another installer).
fn install_into(spec: &'static Spec, version: Option<&str>, tmp: &Path, log: &mut dyn FnMut(&str)) -> Result<Option<String>, String> {
    let mkdir = |p: &Path| std::fs::create_dir_all(p).map_err(|e| format!("{}: {e}", p.display()));
    match &spec.install {
        Install::None => Err(format!("install {} by hand: {}", spec.name, spec.hint)),
        Install::Npm(pkgs) => {
            let npm = which("npm").ok_or("npm (Node.js) not found")?;
            mkdir(tmp)?;
            let mut cmd = Command::new(npm);
            cmd.args(["install", "--prefix"]).arg(tmp).args(["--no-fund", "--no-audit", "--loglevel=error"]);
            match version {
                Some(v) => cmd.arg(format!("{}@{v}", pkgs[0])).args(&pkgs[1..]),
                None => cmd.args(*pkgs),
            };
            step(cmd, "npm install", log)?;
            let pj = tmp.join("node_modules").join(pkgs[0]).join("package.json");
            let v: serde_json::Value = std::fs::read(&pj).ok().and_then(|b| serde_json::from_slice(&b).ok()).ok_or("npm installed nothing")?;
            Ok(Some(v.get("version").and_then(|v| v.as_str()).unwrap_or("latest").to_string()))
        }
        Install::Go(module) => {
            let go = which("go").ok_or("go not found")?;
            mkdir(&tmp.join("bin"))?;
            let mut cmd = Command::new(go);
            let at = version.map(|v| format!("v{}", v.trim_start_matches('v'))).unwrap_or_else(|| "latest".into());
            cmd.args(["install", &format!("{module}@{at}")]).env("GOBIN", tmp.join("bin"));
            step(cmd, "go install", log)?;
            let exe = exe_names(spec.exe).into_iter().map(|n| tmp.join("bin").join(n)).find(|p| p.is_file()).ok_or("go installed nothing")?;
            Ok(Some(check(spec, &exe).ok().flatten().unwrap_or_else(|| "latest".into())))
        }
        Install::RustAnalyzer => {
            if let Some(channel) = version {
                // The project's toolchain, with its rust-analyzer (adds the
                // component when the toolchain is there already).
                let rustup = which("rustup").ok_or("rustup not found (https://rustup.rs)")?;
                let mut cmd = Command::new(rustup);
                cmd.args(["toolchain", "install", channel, "--profile", "minimal", "--component", "rust-analyzer"]);
                step(cmd, "rustup", log)?;
                return Ok(None);
            }
            if let Some(rustup) = which("rustup") {
                let mut cmd = Command::new(rustup);
                cmd.args(["component", "add", "rust-analyzer"]);
                step(cmd, "rustup", log)?;
                return Ok(None);
            }
            let triple = match (std::env::consts::OS, std::env::consts::ARCH) {
                ("macos", "aarch64") => "aarch64-apple-darwin",
                ("macos", _) => "x86_64-apple-darwin",
                ("linux", "aarch64") => "aarch64-unknown-linux-gnu",
                ("linux", _) => "x86_64-unknown-linux-gnu",
                ("windows", "aarch64") => "aarch64-pc-windows-msvc",
                _ => "x86_64-pc-windows-msvc",
            };
            let bin = tmp.join("bin");
            mkdir(&bin)?;
            let ext = if cfg!(windows) { "zip" } else { "gz" };
            let file = tmp.join(format!("rust-analyzer.{ext}"));
            download(&format!("https://github.com/rust-lang/rust-analyzer/releases/latest/download/rust-analyzer-{triple}.{ext}"), &file, log)?;
            if cfg!(windows) {
                unzip(&file, &bin, log)?;
            } else {
                let mut cmd = Command::new("gzip");
                cmd.arg("-d").arg(&file);
                step(cmd, "gzip", log)?;
                std::fs::rename(tmp.join("rust-analyzer"), bin.join("rust-analyzer")).map_err(|e| e.to_string())?;
                make_executable(&bin.join("rust-analyzer"));
            }
            let _ = std::fs::remove_file(&file);
            let exe = exe_names("rust-analyzer").into_iter().map(|n| bin.join(n)).find(|p| p.is_file()).ok_or("download had no rust-analyzer")?;
            Ok(Some(check(spec, &exe).map_err(|_| "the downloaded rust-analyzer doesn't run")?.unwrap_or_else(|| "latest".into())))
        }
        Install::Clangd => {
            if cfg!(target_os = "macos") {
                let mut cmd = Command::new("xcode-select");
                cmd.arg("--install");
                // Apple's own installer takes over (it errors if already installed).
                let _ = step(cmd, "xcode-select", log);
                return Ok(None);
            }
            if let Some(v) = version
                && cfg!(target_os = "macos")
            {
                let major = v.split('.').next().unwrap_or(v);
                return Err(format!("brew install llvm@{major}"));
            }
            let rel = match version {
                Some(v) => fetch(&format!("https://api.github.com/repos/clangd/clangd/releases/tags/{v}"), log)?,
                None => fetch("https://api.github.com/repos/clangd/clangd/releases/latest", log)?,
            };
            let rel: serde_json::Value = serde_json::from_str(&rel).map_err(|e| e.to_string())?;
            let os = if cfg!(windows) { "windows" } else { "linux" };
            let asset = rel["assets"]
                .as_array()
                .and_then(|a| a.iter().find(|x| x["name"].as_str().is_some_and(|n| n.starts_with(&format!("clangd-{os}-")) && n.ends_with(".zip"))))
                .ok_or("no clangd download for this system")?;
            let url = asset["browser_download_url"].as_str().ok_or("bad release")?;
            mkdir(tmp)?;
            let zip = tmp.join("clangd.zip");
            download(url, &zip, log)?;
            unzip(&zip, tmp, log)?;
            let _ = std::fs::remove_file(&zip);
            // clangd_<version>/bin/clangd → bin/clangd
            let inner = std::fs::read_dir(tmp).map_err(|e| e.to_string())?.flatten().map(|e| e.path()).find(|p| p.join("bin").is_dir()).ok_or("unexpected clangd zip")?;
            for e in std::fs::read_dir(&inner).map_err(|e| e.to_string())?.flatten() {
                std::fs::rename(e.path(), tmp.join(e.file_name())).map_err(|e| e.to_string())?;
            }
            let _ = std::fs::remove_dir(&inner);
            let version = inner.file_name().and_then(|n| n.to_str()).and_then(parse_version).unwrap_or_else(|| "latest".into());
            Ok(Some(version))
        }
        Install::Command(c) => {
            let prog = which(c[0]).ok_or_else(|| format!("{} not found", c[0]))?;
            let mut cmd = Command::new(prog);
            cmd.args(&c[1..]);
            if let Some(v) = version {
                cmd.args(["--version", v]);
            }
            step(cmd, c[0], log)?;
            Ok(None)
        }
    }
}

fn download(url: &str, to: &Path, log: &mut dyn FnMut(&str)) -> Result<(), String> {
    let mut cmd = Command::new(if cfg!(windows) { "curl.exe" } else { "curl" });
    cmd.args(["-fsSL", "--retry", "2", "-o"]).arg(to).arg(url);
    step(cmd, "download", log).map(|_| ())
}

fn fetch(url: &str, log: &mut dyn FnMut(&str)) -> Result<String, String> {
    let mut cmd = Command::new(if cfg!(windows) { "curl.exe" } else { "curl" });
    cmd.args(["-fsSL", "--retry", "2", "-H", "User-Agent: Mojipad"]).arg(url);
    step(cmd, "download", log)
}

fn unzip(zip: &Path, into: &Path, log: &mut dyn FnMut(&str)) -> Result<(), String> {
    // Windows 10+ and macOS tar read zips; most Linux systems have unzip.
    let mut cmd = if cfg!(target_os = "linux") {
        let mut c = Command::new("unzip");
        c.args(["-q", "-o"]).arg(zip).arg("-d").arg(into);
        c
    } else {
        let mut c = Command::new("tar");
        c.arg("-xf").arg(zip).arg("-C").arg(into);
        c
    };
    let _ = &mut cmd;
    step(cmd, "unzip", log).map(|_| ())
}

fn make_executable(p: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o755));
    }
    let _ = p;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions() {
        assert_eq!(parse_version("rust-analyzer 1.84.0 (9fc6b43 2025-01-07)").as_deref(), Some("1.84.0"));
        assert_eq!(parse_version("golang.org/x/tools/gopls v0.16.2\n").as_deref(), Some("0.16.2"));
        assert_eq!(parse_version("Apple clangd version 16.0.0 (clang-1600.0.26.6)").as_deref(), Some("16.0.0"));
        assert_eq!(parse_version("0.3.2299-standalone").as_deref(), Some("0.3.2299-standalone"));
        assert_eq!(parse_version("no version"), None);
        assert!(version_key(&Some("1.10.0".into())) > version_key(&Some("1.9.3".into())));
        assert!(version_key(&Some("v22.20.0".into())) > version_key(&Some("v20.11.1".into())));
    }

    #[test]
    fn shell_path_output() {
        let out = format!("zsh: no job control\nwelcome!\n\n{MARK}/a/bin:/b/bin:relative{MARK}\n");
        let p = parse_shell_path(&out);
        if cfg!(windows) {
            return;
        }
        assert_eq!(p, [PathBuf::from("/a/bin"), PathBuf::from("/b/bin")]);
        assert!(parse_shell_path("nothing").is_empty());
    }

    #[test]
    fn mojipad_installs_and_npm_versions() {
        let dir = std::env::temp_dir().join(format!("mojipad-servers-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let spec = &PHP[0];
        let ver = dir.join("intelephense/1.14.4");
        let bin = ver.join("node_modules/.bin");
        let pkg = ver.join("node_modules/intelephense");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(&pkg).unwrap();
        std::fs::create_dir_all(dir.join("intelephense/.installing-1")).unwrap();
        let exe = bin.join(exe_names("intelephense").remove(0));
        std::fs::write(&exe, "").unwrap();
        std::fs::write(pkg.join("package.json"), r#"{"name":"intelephense","version":"1.14.4"}"#).unwrap();
        assert_eq!(managed(&dir, spec), [(exe.clone(), "1.14.4".to_string())]);
        assert_eq!(npm_version(&exe, "intelephense").as_deref(), Some("1.14.4"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn choosing() {
        let f = |exe: &str, source| Found { spec: &PHP[0], exe: exe.into(), version: None, source };
        let found = [f("/a/intelephense", Source::Path), f("/b/intelephense", Source::Mojipad)];
        assert_eq!(choose(&found, None).unwrap().exe, Path::new("/a/intelephense"));
        assert_eq!(choose(&found, Some(Path::new("/b/intelephense"))).unwrap().exe, Path::new("/b/intelephense"));
        assert!(choose(&found, Some(Path::new("/c/intelephense"))).is_none());
    }

    #[test]
    fn pinned_versions() {
        let f = |exe: &str, v: &str, source| Found { spec: &PHP[0], exe: exe.into(), version: Some(v.into()), source };
        let found = [f("/a/intelephense", "1.18.5", Source::Path), f("/b/intelephense", "1.10.4", Source::Mojipad)];
        let pin = |v: &str| Pinned { version: v.into(), file: "/p/.mojipad/settings.json".into() };
        let want = |name, v| Want { server: Some((name, pin(v))), runtimes: Vec::new() };
        let c = pick(&found, &want(None, "1.10"), Some(Path::new("/a/intelephense")));
        assert_eq!((c.found.unwrap().exe.to_str(), c.unmet), (Some("/b/intelephense"), None), "the pin beats the chosen path");
        let c = pick(&found, &want(Some("intelephense"), "1.9"), Some(Path::new("/a/intelephense")));
        assert_eq!((c.found.unwrap().exe.to_str(), c.unmet.map(|p| p.version)), (Some("/a/intelephense"), Some("1.9".into())));
        let c = pick(&found, &want(Some("other"), "1.10.4"), None);
        assert!(c.unmet.is_some(), "a pin for another server isn't met by this one");
        // Rust: the pinned toolchain's own copy meets "stable".
        let ra = Found { spec: &RUST[0], exe: "/t/rust-analyzer".into(), version: Some("1.87.0".into()), source: Source::Pinned };
        assert!(meets(&ra, &pin("stable")) && meets(&ra, &pin("1.87")));
        assert!(!meets(&Found { source: Source::Path, ..ra.clone() }, &pin("stable")));
        // What a project's files ask for.
        let pins = Pins { rust: Some(pin("1.87")), servers: [("php".to_string(), pin("1.10"))].into(), ..Default::default() };
        assert_eq!(Want::new(Lang::Rust, &pins).server.map(|s| s.1.version), Some("1.87".into()));
        assert_eq!(Want::new(Lang::Php, &pins).server.map(|s| (s.0, s.1.version)), Some((None, "1.10".into())));
        assert!(Want::new(Lang::Go, &pins).server.is_none());
    }

    /// A rustup placeholder (the component isn't installed) doesn't count.
    #[cfg(unix)]
    #[test]
    fn broken_servers_are_skipped() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("mojipad-strict-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("rust-analyzer");
        std::fs::write(&exe, "#!/bin/sh\necho \"error: Unknown binary 'rust-analyzer'\" >&2\nexit 1\n").unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(check(&RUST[0], &exe), Err(()));
        std::fs::write(&exe, "#!/bin/sh\necho 'rust-analyzer 1.91.0 (f8297e3 2025-10-28)'\n").unwrap();
        assert_eq!(check(&RUST[0], &exe), Ok(Some("1.91.0".into())));
        assert_eq!(at_path(Lang::Rust, &exe).unwrap().label(), "rust-analyzer 1.91.0");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Prints what's found here (`cargo test -p mojipad-core list_servers -- --ignored --nocapture`).
    #[test]
    #[ignore]
    fn list_servers() {
        let t = Instant::now();
        println!("shell PATH: {} entries in {:?}", shell_path().len(), t.elapsed());
        for lang in [Lang::Rust, Lang::Go, Lang::C, Lang::Python, Lang::TypeScript, Lang::Ruby, Lang::Php, Lang::CSharp, Lang::Java] {
            let t = Instant::now();
            let found = discover(lang, None, &Want::default());
            println!("{lang:?} ({:?}):", t.elapsed());
            for f in found {
                println!("  {} {:?} {}", f.label(), f.source, f.exe.display());
            }
        }
    }

    /// A project pinned to a toolchain uses that toolchain's rust-analyzer,
    /// which answers (`MOJIPAD_TEST_TOOLCHAIN=1.87 … -- --ignored`).
    #[test]
    #[ignore]
    fn pinned_rust_toolchain() {
        let channel = std::env::var("MOJIPAD_TEST_TOOLCHAIN").unwrap_or_else(|_| "stable".into());
        let proj = std::env::temp_dir().join(format!("mojipad-pinned-rs-{}", std::process::id()));
        std::fs::create_dir_all(proj.join("src")).unwrap();
        std::fs::write(proj.join("Cargo.toml"), "[package]\nname = \"p\"\nversion = \"0.1.0\"\nedition = \"2021\"\n").unwrap();
        std::fs::write(proj.join("rust-toolchain.toml"), format!("[toolchain]\nchannel = \"{channel}\"\n")).unwrap();
        let src = "fn greet() -> u8 {\n    1\n}\n\nfn main() {\n    greet();\n}\n";
        let file = proj.join("src/main.rs");
        std::fs::write(&file, src).unwrap();
        let want = Want::new(Lang::Rust, &Pins::read(&proj));
        let found = discover(Lang::Rust, None, &want);
        let c = pick(&found, &want, None);
        let f = c.found.expect("a rust-analyzer");
        println!("{} {:?} {}", f.label(), f.source, f.exe.display());
        assert!(c.unmet.is_none(), "toolchain {channel}'s rust-analyzer is installed");
        assert_eq!(f.source, Source::Pinned);
        let client = crate::lsp::Client::start(f.server_for(Lang::Rust, &want), &proj).expect("starts");
        client.did_open(&file, Lang::Rust, 1, src);
        let at = src.rfind("greet").unwrap() + 1;
        let mut line = None;
        for _ in 0..120 {
            if let Ok(v) = client.request("textDocument/definition", crate::lsp::Client::position_params(&file, src, at)) {
                let v = if v.is_array() { v[0].clone() } else { v };
                if let Some(l) = v.pointer("/targetSelectionRange/start/line").or(v.pointer("/range/start/line")).and_then(|l| l.as_u64()) {
                    line = Some(l);
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(500));
        }
        assert_eq!(line, Some(0));
        drop(client);
        let _ = std::fs::remove_dir_all(&proj);
    }

    /// Installs intelephense with npm into a temp folder and checks it's
    /// found (network; `-- --ignored`).
    #[test]
    #[ignore]
    fn install_intelephense() {
        let dir = std::env::temp_dir().join(format!("mojipad-install-{}", std::process::id()));
        let r = install(&PHP[0], None, &dir, &mut |l| println!("{l}"));
        assert_eq!(r, Ok(Installed::Done));
        let found = discover(Lang::Php, Some(&dir), &Want::default());
        let ours = found.iter().find(|f| f.source == Source::Mojipad).expect("installed server found");
        println!("{} at {}", ours.label(), ours.exe.display());
        assert!(ours.version.is_some());
        // It runs (node found next to it) and answers a definition request.
        let proj = dir.join("proj");
        std::fs::create_dir_all(&proj).unwrap();
        let src = "<?php\nfunction greet($n) { return $n; }\necho greet('x');\n";
        let file = proj.join("index.php");
        std::fs::write(&file, src).unwrap();
        let c = crate::lsp::Client::start(ours.server(), &proj).expect("intelephense starts");
        c.did_open(&file, Lang::Php, 1, src);
        let at = src.rfind("greet").unwrap() + 1;
        let mut line = None;
        for _ in 0..20 {
            if let Ok(v) = c.request("textDocument/definition", crate::lsp::Client::position_params(&file, src, at)) {
                let v = if v.is_array() { v[0].clone() } else { v };
                if let Some(l) = v.pointer("/range/start/line").or(v.pointer("/targetSelectionRange/start/line")).and_then(|l| l.as_u64()) {
                    line = Some(l);
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(500));
        }
        assert_eq!(line, Some(1));
        drop(c);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
