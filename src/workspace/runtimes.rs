//! The versions of Go, Node, Python, PHP and Rust a project uses: what it
//! chose, what its files ask for, what is installed, and putting that to work
//! where programs start (terminals, run and debug tasks) and in the language
//! servers. Only local projects: a project on a server has its own.
//!
//! The choice is kept with the project in Mojipad's own data, never in the
//! repository, and nothing here runs a program from inside a project.

use std::collections::BTreeMap;
use std::sync::Arc;

use super::*;
use mojipad_core::pins::{Pins, Runtime};
use mojipad_core::runtimes::{self, Activation, Install, Layout, Shell};

/// What a project chose for one runtime.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Choice {
    /// What its files ask for (`.nvmrc`, `go.mod` …), when they do.
    Auto,
    /// Leave the shell as the user's own set-up has it.
    System,
    /// This installed version.
    Version(String),
    /// A virtual environment in the project (Python), by its folder's name.
    Venv(String),
}

impl Choice {
    fn parse(s: &str) -> Choice {
        match s {
            "" | "auto" => Choice::Auto,
            "system" => Choice::System,
            _ => match s.strip_prefix("venv:") {
                Some(name) => Choice::Venv(name.to_string()),
                None => Choice::Version(s.to_string()),
            },
        }
    }

    fn setting(&self) -> Option<String> {
        match self {
            Choice::Auto => None,
            Choice::System => Some("system".into()),
            Choice::Version(v) => Some(v.clone()),
            Choice::Venv(n) => Some(format!("venv:{n}")),
        }
    }
}

/// Where a version in use comes from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Source {
    Chosen,
    /// A file asked for it (and only for at least this much, like go.mod).
    Pinned { file: PathBuf, wanted: String, minimum: bool },
}

#[derive(Clone, Debug)]
pub(super) struct Resolved {
    pub install: Install,
    pub source: Source,
}

/// What is known about a project's runtimes, worked out once per change.
#[derive(Default)]
pub(super) struct Snapshot {
    root: Option<PathBuf>,
    choices: BTreeMap<String, String>,
    pins: Pins,
    pub resolved: BTreeMap<u8, Option<Resolved>>,
    /// What each runtime's files ask for, though nothing installed has it.
    pub missing: BTreeMap<u8, String>,
}

/// The cache of the above (the status bar reads it every frame).
#[derive(Default)]
pub(super) struct RuntimeCache(std::cell::RefCell<Option<Arc<Snapshot>>>);

/// Which runtime a language's files run on.
pub(super) fn runtime_of_language(name: &str) -> Option<Runtime> {
    match name.to_lowercase().as_str() {
        "go" => Some(Runtime::Go),
        "rust" => Some(Runtime::Rust),
        "python" => Some(Runtime::Python),
        "php" => Some(Runtime::Php),
        "javascript" | "typescript" | "tsx" | "jsx" | "vue" | "json" => Some(Runtime::Node),
        _ => None,
    }
}

fn key(rt: Runtime) -> u8 {
    rt as u8
}

impl Workspace {
    /// Where installed versions are looked for: this computer.
    fn runtime_layout(&self) -> Option<Layout> {
        match &self.settings.runtime_home {
            Some(home) => Some(Layout::at(home)),
            None => Layout::from_env(),
        }
    }

    /// The local project the choices belong to.
    fn runtime_root(&self) -> Option<PathBuf> {
        let root = self.sidebar.root.clone()?;
        (self.studio.project_root() == Some(root.as_path()) && self.remote_folder().is_none()).then_some(root)
    }

    /// The project's choices as kept: what an earlier Go picker kept is read as the same choice.
    fn runtime_settings(&self) -> BTreeMap<String, String> {
        self.studio.runtime_settings()
    }

    pub(super) fn runtime_choice(&self, rt: Runtime) -> Choice {
        self.runtime_settings().get(rt.key()).map_or(Choice::Auto, |s| Choice::parse(s))
    }

    /// Worked out again when the project, its choices or its files changed.
    pub(super) fn runtime_snapshot(&self) -> Arc<Snapshot> {
        let root = self.runtime_root();
        let choices = self.runtime_settings();
        if let Some(s) = self.runtime_cache.0.borrow().as_ref()
            && s.root == root
            && s.choices == choices
        {
            return s.clone();
        }
        let mut snap = Snapshot { root: root.clone(), choices: choices.clone(), ..Snapshot::default() };
        if let (Some(root), Some(layout)) = (root, self.runtime_layout()) {
            snap.pins = Pins::read(&root);
            for rt in Runtime::ALL {
                let choice = choices.get(rt.key()).map_or(Choice::Auto, |s| Choice::parse(s));
                let found = match &choice {
                    Choice::System => None,
                    Choice::Version(v) => runtimes::find(&layout, rt, v).map(|install| Resolved { install, source: Source::Chosen }),
                    Choice::Venv(name) => runtimes::venvs(&root).into_iter().find(|i| i.name == *name).map(|install| Resolved { install, source: Source::Chosen }),
                    Choice::Auto => match snap.pins.runtime(rt) {
                        Some(pin) => {
                            let minimum = snap.pins.is_minimum(rt);
                            let install = if minimum { runtimes::find_at_least(&layout, rt, &pin.version) } else { runtimes::find(&layout, rt, &pin.version) };
                            if install.is_none() {
                                snap.missing.insert(key(rt), pin.version.clone());
                            }
                            install.map(|install| Resolved { install, source: Source::Pinned { file: pin.file.clone(), wanted: pin.version.clone(), minimum } })
                        }
                        None => None,
                    },
                };
                snap.resolved.insert(key(rt), found);
            }
        }
        let snap = Arc::new(snap);
        *self.runtime_cache.0.borrow_mut() = Some(snap.clone());
        snap
    }

    /// Forget what was worked out (a file that pins a version changed).
    pub(super) fn runtime_forget(&self) {
        *self.runtime_cache.0.borrow_mut() = None;
    }

    /// The version of `rt` in use, if the project settles on one.
    pub(super) fn runtime_resolved(&self, rt: Runtime) -> Option<Resolved> {
        self.runtime_snapshot().resolved.get(&key(rt)).cloned().flatten()
    }

    /// What to set for the project's programs: one entry for each runtime it settled on.
    pub(super) fn runtime_activations(&self) -> Vec<Activation> {
        let Some(layout) = self.runtime_layout() else { return Vec::new() };
        let snap = self.runtime_snapshot();
        Runtime::ALL.iter().filter_map(|rt| snap.resolved.get(&key(*rt)).cloned().flatten()).map(|r| runtimes::activate(&layout, &r.install)).collect()
    }

    /// Choose a version of `rt` for the project.
    pub(super) fn set_runtime_choice(&mut self, rt: Runtime, choice: Choice, window: &mut Window, cx: &mut Context<Self>) {
        if self.runtime_root().is_none() {
            return;
        }
        let data = self.data_dir.clone();
        self.studio.set_runtime_setting(rt.key(), choice.setting(), &data);
        self.runtime_forget();
        // The language servers run on the runtime too.
        self.lsp_reread_pins(cx);
        let now = self.runtime_resolved(rt).map(|r| r.install.label());
        let msg = match now {
            Some(label) => format!("{} {label}{}", tr("这个项目用", "This project uses"), tr("。新开的终端和运行任务会用它；已经开着的终端需要重新打开。", ". New terminals and run tasks use it; a terminal that is already open has to be opened again.")),
            None => format!("{} {}", rt.name(), tr("不改变环境，按你的 shell 自己的设置。", "is left as your shell sets it up.")),
        };
        window.push_notification(Notification::info(msg), cx);
        cx.notify();
    }

    /// The project's choices laid over what its files pin, for the language servers.
    pub(super) fn apply_runtime_choices(&self, pins: Pins, root: &std::path::Path) -> Pins {
        if self.runtime_root().as_deref() != Some(root) {
            return pins;
        }
        let snap = self.runtime_snapshot();
        let mut pins = pins;
        for rt in [Runtime::Node, Runtime::Python, Runtime::Go, Runtime::Php, Runtime::Ruby, Runtime::Rust] {
            let choice = snap.choices.get(rt.key()).map_or(Choice::Auto, |s| Choice::parse(s));
            pins.set_chosen(rt, match choice {
                Choice::Auto => continue,
                Choice::System => None,
                Choice::Version(v) => Some(v),
                // A virtual environment is not a version a server can run on.
                Choice::Venv(_) => continue,
            });
        }
        pins
    }

    /// The line that makes a new terminal's shell use the project's versions, once the
    /// shell has run its own start-up files. `None` when the project settled on nothing.
    pub(super) fn runtime_shell_line(&self, shell_program: Option<&str>, cwd: Option<&std::path::Path>) -> Option<String> {
        let root = self.runtime_root()?;
        if !cwd.is_some_and(|c| c.starts_with(&root)) {
            return None;
        }
        let acts = self.runtime_activations();
        if acts.is_empty() {
            return None;
        }
        let program = shell_program.map(str::to_string).or_else(|| std::env::var("SHELL").ok()).or_else(|| cfg!(windows).then(|| "powershell".to_string()))?;
        let shell = Shell::of(&program)?;
        let text = runtimes::script(&acts, shell);
        // One file for a project, rewritten when the choices changed.
        let name = {
            use std::hash::{Hash as _, Hasher as _};
            let mut h = std::collections::hash_map::DefaultHasher::new();
            self.runtime_root()?.hash(&mut h);
            format!("{:016x}.{}", h.finish(), shell.extension())
        };
        let file = self.data_dir.join("runtimes").join(name);
        if std::fs::read_to_string(&file).ok().as_deref() != Some(text.as_str()) {
            std::fs::create_dir_all(file.parent()?).ok()?;
            std::fs::write(&file, text).ok()?;
        }
        Some(shell.source(&file))
    }

    /// The menu of versions of `rt`.
    pub(super) fn runtime_menu(&self, rt: Runtime, menu: PopupMenu, window: &mut Window, view: &Entity<Workspace>) -> PopupMenu {
        let choice = self.runtime_choice(rt);
        let snap = self.runtime_snapshot();
        let Some(layout) = self.runtime_layout() else { return menu.label(tr("找不到你的主目录", "Can't find your home folder")) };
        let installed = runtimes::installed(&layout, rt);
        let venvs = if rt == Runtime::Python { self.runtime_root().map(|r| runtimes::venvs(&r)).unwrap_or_default() } else { Vec::new() };
        let pin = snap.pins.runtime(rt).map(|p| {
            let file = p.file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            format!("{file}: {}", p.version)
        });
        let mut menu = menu.label(format!("{} {}", rt.name(), tr("版本", "version")));
        let auto = match &pin {
            Some(p) => format!("{} ({p})", tr("自动", "Automatic")),
            None => format!("{} ({})", tr("自动", "Automatic"), tr("项目没有指定", "the project names none")),
        };
        menu = menu.item(PopupMenuItem::new(auto).checked(choice == Choice::Auto).on_click(window.listener_for(view, move |this, _, window, cx| this.set_runtime_choice(rt, Choice::Auto, window, cx))));
        menu = menu.item(
            PopupMenuItem::new(tr("系统默认（不改环境）", "System (leave the environment)")).checked(choice == Choice::System).on_click(window.listener_for(view, move |this, _, window, cx| this.set_runtime_choice(rt, Choice::System, window, cx))),
        );
        if installed.is_empty() && venvs.is_empty() {
            return menu.separator().label(format!("{} {}", tr("没有找到已安装的", "No installed"), rt.name()));
        }
        menu = menu.separator();
        for v in venvs {
            let name = v.name.clone();
            let label = format!("{} {} ({})", tr("项目里的", "In the project:"), v.name, v.version.split(' ').next().unwrap_or(""));
            menu = menu.item(PopupMenuItem::new(label).checked(choice == Choice::Venv(name.clone())).on_click(window.listener_for(view, move |this, _, window, cx| this.set_runtime_choice(rt, Choice::Venv(name.clone()), window, cx))));
        }
        // The same version from two places (gvm and Go's own download) is one entry.
        let mut seen = std::collections::HashSet::new();
        for i in installed.into_iter().filter(|i| seen.insert(i.version.clone())) {
            let version = i.version.clone();
            let checked = matches!(&choice, Choice::Version(v) if *v == i.version);
            menu = menu.item(PopupMenuItem::new(format!("{}   {}", i.version, i.manager)).checked(checked).on_click(window.listener_for(view, move |this, _, window, cx| this.set_runtime_choice(rt, Choice::Version(version.clone()), window, cx))));
        }
        menu
    }

    /// What the chip and the panel say for `rt`.
    pub(super) fn runtime_label(&self, rt: Runtime) -> (String, bool) {
        let snap = self.runtime_snapshot();
        match snap.resolved.get(&key(rt)).cloned().flatten() {
            Some(r) => (r.install.label(), false),
            None => match (snap.missing.get(&key(rt)), self.runtime_choice(rt)) {
                (Some(wanted), Choice::Auto) => (format!("{} {wanted} {}", rt.name(), tr("未安装", "not installed")), true),
                (_, Choice::Version(v)) => (format!("{} {v} {}", rt.name(), tr("未安装", "not installed")), true),
                _ => (format!("{} · {}", rt.name(), tr("系统", "system")), false),
            },
        }
    }

    /// The status bar's chip for the runtime of the file in the editor.
    pub(super) fn render_runtime_chip(&self, doc: &Doc, cx: &mut Context<Self>) -> Option<AnyElement> {
        self.runtime_root()?;
        let rt = runtime_of_language(&doc.editor.read(cx).language_name())?;
        let (label, warn) = self.runtime_label(rt);
        let view = cx.entity();
        // Why this version: the user chose it, or a file asked for it.
        let why = match self.runtime_resolved(rt).map(|r| r.source) {
            Some(Source::Chosen) => tr("你选的", "chosen by you").to_string(),
            Some(Source::Pinned { file, wanted, minimum }) => {
                let name = file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                format!("{name}: {wanted}{}", if minimum { tr("（至少）", " (at least)") } else { "" })
            }
            None => tr("没有改动环境", "the environment is left as it is").to_string(),
        };
        let button = Button::new("runtime")
            .ghost()
            .xsmall()
            .label(label)
            .tooltip(format!("{} {} · {why}", rt.name(), tr("版本：用于这个项目的终端、运行任务和语言服务器", "version: for this project's terminals, run tasks and language servers")));
        let button = if warn { button.text_color(cx.theme().warning) } else { button };
        Some(button.dropdown_menu_with_anchor(Anchor::BottomRight, move |menu: PopupMenu, window, cx| view.read(cx).runtime_menu(rt, menu, window, &view)).into_any_element())
    }

    /// A button for `rt` in a panel.
    pub(super) fn runtime_button(&self, rt: Runtime, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let (label, _) = self.runtime_label(rt);
        let view = cx.entity();
        Button::new(("runtime-pick", ix)).ghost().small().label(format!("{label} ▾")).dropdown_menu(move |menu: PopupMenu, window, cx| view.read(cx).runtime_menu(rt, menu, window, &view)).into_any_element()
    }

    // Test helpers.

    pub fn runtime_label_for_test(&self, rt: &str) -> String {
        Runtime::from_key(rt).map(|rt| self.runtime_label(rt).0).unwrap_or_default()
    }

    pub fn runtime_choose_for_test(&mut self, rt: &str, choice: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(rt) = Runtime::from_key(rt) {
            self.set_runtime_choice(rt, Choice::parse(choice), window, cx);
        }
    }

    pub fn runtime_shell_line_for_test(&self, shell: &str) -> Option<String> {
        self.runtime_shell_line(Some(shell), self.sidebar.root.as_deref())
    }
}
