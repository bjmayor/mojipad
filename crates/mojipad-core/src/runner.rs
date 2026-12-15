//! Explicit, argument-vector based launches. Detection never executes a project script.
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Job {
    pub dir: PathBuf,
    pub program: String,
    pub args: Vec<String>,
}
impl Job {
    pub fn new(dir: &Path, program: &str, args: &[&str]) -> Self {
        Self {
            dir: dir.into(),
            program: program.into(),
            args: args.iter().map(|s| s.to_string()).collect(),
        }
    }
    pub fn label(&self) -> String {
        std::iter::once(&self.program)
            .chain(&self.args)
            .map(|s| {
                if s.contains(' ') {
                    format!("{s:?}")
                } else {
                    s.clone()
                }
            })
            .collect::<Vec<_>>()
            .join(" ")
    }
    pub fn resolve(&self) -> Result<PathBuf, String> {
        let name = &self.program;
        if name == "godot" && cfg!(target_os = "macos") {
            let path = PathBuf::from("/Applications/Godot.app/Contents/MacOS/Godot");
            if path.is_file() {
                return Ok(path);
            }
        }
        crate::vcs::find_tool(name)
            .or_else(|| {
                crate::servers::shell_path()
                    .iter()
                    .filter(|p| p.is_absolute())
                    .map(|p| p.join(name))
                    .find(|p| p.is_file())
            })
            .ok_or_else(|| format!("{name} · executable not found"))
    }
    pub fn shell(dir: &Path, command: &str) -> Self {
        if cfg!(windows) {
            Self::new(dir, "cmd", &["/C", command])
        } else {
            Self::new(dir, "sh", &["-c", command])
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Run,
    Test,
    Current,
    Scene,
}
fn test_name(text: &str, line: usize, ext: &str) -> Option<String> {
    let re = regex::Regex::new(match ext {
        "swift" => r"^\s*func\s+(test\w*)\s*\(",
        "go" => r"^\s*func\s+((?:Test|Example|Fuzz)\w*)\s*\(",
        "rs" => r"^\s*(?:pub\s+)?(?:async\s+)?fn\s+(\w+)\s*\(",
        "py" => r"^\s*(?:async\s+)?def\s+(test\w*)\s*\(",
        "php" => r"^\s*(?:public\s+)?function\s+(test\w*)\s*\(",
        _ => r#"^\s*(?:test|it)(?:\.only)?\s*\(\s*['"]([^'"]+)"#,
    })
    .ok()?;
    let mut name = None;
    let mut indent = 0;
    let mut attr = false;
    for l in text.lines().take(line + 1) {
        let leading = l.len() - l.trim_start().len();
        if !l.trim().is_empty()
            && leading <= indent
            && (l.trim_start().starts_with('}') || ext == "py" && !l.trim().starts_with('#'))
        {
            name = None;
        }
        if let Some(m) = re.captures(l) {
            indent = leading;
            name = (ext != "rs" || attr).then(|| m[1].to_string());
            attr = false;
        } else if l.trim_start().starts_with("#[") && l.contains("test") {
            attr = true
        }
    }
    name
}

pub fn detect(
    root: &Path,
    file: Option<&Path>,
    text: &str,
    line: usize,
    mode: Mode,
) -> Result<Job, String> {
    let ext = file
        .and_then(Path::extension)
        .and_then(|v| v.to_str())
        .unwrap_or("");
    let file_path = file.and_then(Path::to_str).unwrap_or("");
    if mode != Mode::Test && file.is_some_and(|f| !f.starts_with(root)) {
        return Err("Select a file in this project".into());
    }
    let file_dir = file
        .and_then(Path::parent)
        .filter(|d| d.starts_with(root))
        .unwrap_or(root);
    let manifests = [
        "project.godot",
        "Cargo.toml",
        "go.mod",
        "pubspec.yaml",
        "Package.swift",
        "package.json",
        "pyproject.toml",
        "composer.json",
    ];
    let (dir, kind) = file_dir
        .ancestors()
        .take_while(|d| d.starts_with(root))
        .find_map(|d| {
            manifests
                .iter()
                .find(|m| d.join(m).is_file())
                .map(|m| (d, *m))
        })
        .unwrap_or((root, ""));
    let run = mode == Mode::Run;
    let current = mode == Mode::Current;
    let test = if current {
        test_name(text, line, ext).ok_or("No test found at the cursor")?
    } else {
        String::new()
    };
    let job = |p: &str, a: &[&str]| Job::new(dir, p, a);
    let godot = || Job::new(dir, "godot", &["--path", &dir.to_string_lossy()]);
    if mode == Mode::Scene {
        if ext != "tscn" || kind != "project.godot" {
            return Err("Open a .tscn scene in a Godot project".into());
        }
        let mut j = godot();
        j.args.push(file_path.into());
        return Ok(j);
    }
    Ok(match kind {
        "Cargo.toml" if run => job("cargo", &["run"]),
        "Cargo.toml" if current => job("cargo", &["test", &test]),
        "Cargo.toml" => job("cargo", &["test"]),
        "go.mod" if run => job("go", &["run", "."]),
        "go.mod" if current => {
            Job::new(file_dir, "go", &["test", "-run", &format!("^{test}$"), "."])
        }
        "go.mod" => job("go", &["test", "./..."]),
        "project.godot" if run => godot(),
        "project.godot" if !current && dir.join("tests/run.gd").is_file() => {
            job("godot", &["--headless", "--script", "res://tests/run.gd"])
        }
        "project.godot" if !current => job("godot", &["--headless", "--editor", "--quit"]),
        "Package.swift" if run => job("swift", &["run"]),
        "Package.swift" if current => job("swift", &["test", "--filter", &test]),
        "Package.swift" => job("swift", &["test"]),
        "pubspec.yaml" if run => job("flutter", &["run"]),
        "pubspec.yaml" if current => job("flutter", &["test", file_path, "--plain-name", &test]),
        "pubspec.yaml" => job("flutter", &["test"]),
        "package.json" => {
            let mgr = if dir.join("pnpm-lock.yaml").exists() {
                "pnpm"
            } else if dir.join("yarn.lock").exists() {
                "yarn"
            } else {
                "npm"
            };
            let scripts: serde_json::Value = serde_json::from_slice(
                &std::fs::read(dir.join("package.json")).map_err(|e| e.to_string())?,
            )
            .map_err(|e| e.to_string())?;
            let script = if !run {
                "test"
            } else if scripts["scripts"]["dev"].is_string() {
                "dev"
            } else {
                "start"
            };
            if current {
                job(mgr, &["run", "test", "--", "-t", &regex::escape(&test)])
            } else {
                job(mgr, &["run", script])
            }
        }
        _ if ext == "py" || kind == "pyproject.toml" => {
            if run && ext == "py" {
                job("python3", &[file_path])
            } else if current {
                job("python3", &["-m", "pytest", file_path, "-k", &test])
            } else if !run {
                job("python3", &["-m", "pytest"])
            } else {
                return Err("Open a Python file".into());
            }
        }
        _ if ext == "php" || kind == "composer.json" => {
            if run && ext == "php" {
                job("php", &[file_path])
            } else if current {
                job("php", &["vendor/bin/phpunit", "--filter", &test])
            } else if !run {
                job("php", &["vendor/bin/phpunit"])
            } else {
                return Err("Open a PHP file".into());
            }
        }
        _ if ext == "js" && run => job("node", &[file_path]),
        _ => return Err("No matching task. Use a custom command.".into()),
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Debugger {
    Lldb,
    Delve,
    Python,
}
impl Debugger {
    pub fn for_file(path: &Path) -> Self {
        match path.extension().and_then(|s| s.to_str()) {
            Some("go") => Self::Delve,
            Some("py") => Self::Python,
            _ => Self::Lldb,
        }
    }
    pub fn commands(self) -> [&'static str; 6] {
        match self {
            Self::Lldb => ["run", "continue", "next", "step", "frame variable", "bt"],
            Self::Delve => ["continue", "continue", "next", "step", "locals", "stack"],
            Self::Python => [
                "continue",
                "continue",
                "next",
                "step",
                "p locals()",
                "where",
            ],
        }
    }
    pub fn breakpoint(self, file: &Path, line: usize) -> Result<String, String> {
        let f = file.to_str().ok_or("Invalid path")?;
        if f.chars().any(char::is_control) {
            return Err("Invalid file name".into());
        }
        Ok(match self {
            Self::Lldb => format!("breakpoint set -f {:?} -l {line}", f),
            Self::Delve => format!("break {f}:{line}"),
            Self::Python => format!("break {f}:{line}"),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn nested_project() {
        let root = std::env::temp_dir().join(format!("moji-run-tool-{}", std::process::id()));
        let pkg = root.join("service/pkg");
        std::fs::create_dir_all(&pkg).unwrap();
        std::fs::write(root.join("Cargo.toml"), "").unwrap();
        std::fs::write(root.join("service/go.mod"), "").unwrap();
        let f = pkg.join("calc_test.go");
        let job = detect(
            &root,
            Some(&f),
            "func TestCalc(t *testing.T) {\n    sum()\n}",
            1,
            Mode::Current,
        )
        .unwrap();
        assert_eq!(job.dir, pkg);
        assert_eq!(job.args, ["test", "-run", "^TestCalc$", "."]);
        assert_eq!(
            detect(&root, None, "", 0, Mode::Run).unwrap().program,
            "cargo"
        );
        assert!(
            detect(
                &root,
                Some(&f),
                "func TestCalc() {\n}\nfunc other(){",
                2,
                Mode::Current
            )
            .is_err()
        );
        let _ = std::fs::remove_dir_all(root);
    }
    #[test]
    fn test_filter() {
        assert_eq!(
            test_name("#[test]\nfn happy() {\n    pass();\n}", 2, "rs").as_deref(),
            Some("happy")
        );
        assert_eq!(test_name("fn main() {}", 0, "rs"), None);
        assert_eq!(
            test_name("func TestCart(t *testing.T) {}", 0, "go").unwrap(),
            "TestCart"
        );
        assert_eq!(
            test_name("it('a button', () => {})", 0, "ts").unwrap(),
            "a button"
        );
    }
}

/// Rust/Go/JS diagnostics and Python tracebacks, in output order.
pub fn locations(text: &str) -> Vec<crate::terminal::Link> {
    use crate::terminal::Link;
    use std::sync::LazyLock;
    static LOCATION: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(
            r#"(?m)(?:File "([^"\n]+)", line (\d+)|([^\s()\[\]"']+\.\w+):(\d+)(?::(\d+))?)"#,
        )
        .unwrap()
    });
    let mut links = Vec::new();
    for cap in LOCATION.captures_iter(text).take(200) {
        let path = cap.get(1).or_else(|| cap.get(3)).unwrap().as_str();
        let line = cap
            .get(2)
            .or_else(|| cap.get(4))
            .and_then(|v| v.as_str().parse().ok());
        let col = cap.get(5).and_then(|v| v.as_str().parse().ok());
        if line.is_some() {
            links.push(Link::Path {
                path: path.into(),
                line,
                col,
            })
        }
    }
    links
}
#[test]
fn output_links() {
    let links = locations(" --> src/lib.rs:4:9\n  File \"path with spaces.py\", line 3, in main");
    assert_eq!(links.len(), 2);
    assert!(matches!(
        links[0],
        crate::terminal::Link::Path {
            line: Some(4),
            col: Some(9),
            ..
        }
    ));
}
