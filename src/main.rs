// No console window on Windows.
#![cfg_attr(windows, windows_subsystem = "windows")]

use std::path::PathBuf;

use futures::StreamExt;

use mojipad::url::url_to_path;
use mojipad::instance::{self, Instance};
use mojipad::{actions, windows, workspace};

fn main() {
    // `mojipad project …`: the command line, no window.
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("project") {
        #[cfg(windows)]
        unsafe {
            // A GUI-subsystem program: print to the terminal it was run from.
            windows_sys::Win32::System::Console::AttachConsole(windows_sys::Win32::System::Console::ATTACH_PARENT_PROCESS);
        }
        std::process::exit(mojipad::cli::project(&args[1..], &workspace::default_data_dir()));
    }
    mojipad::trace::start();
    let initial: Vec<PathBuf> = std::env::args_os()
        .skip(1)
        .map(PathBuf::from)
        .filter(|p| !p.to_string_lossy().starts_with("-psn_"))
        .collect();
    let data_dir = workspace::default_data_dir();
    // Each message is a batch of files to open; an empty one just shows the
    // window.
    let (tx, mut rx) = futures::channel::mpsc::unbounded::<Vec<PathBuf>>();

    match instance::acquire(&data_dir, &initial) {
        Ok(Instance::Secondary) => return,
        Ok(Instance::Primary(p)) => {
            let tx = tx.clone();
            p.serve(move |paths| {
                let _ = tx.unbounded_send(paths);
            });
        }
        // Can't coordinate (e.g. unwritable data dir): run anyway.
        Err(e) => eprintln!("mojipad: single-instance check failed: {e}"),
    }

    mojipad::trace::mark("single-instance check");
    let app = gpui_kit::application().with_assets(gpui_kit::assets::Assets);
    // Finder "Open With" / double-click, both at launch and while running.
    app.on_open_urls(move |urls| {
        let paths: Vec<PathBuf> = urls.iter().filter_map(|u| url_to_path(u)).collect();
        if !paths.is_empty() {
            let _ = tx.unbounded_send(paths);
        }
    });
    app.run(move |cx| {
        mojipad::trace::mark("app running");
        gpui_kit::init(cx);
        mojipad::trace::mark("components ready");
        actions::init(cx);
        mojipad::trace::mark("actions and menus");
        // MOJIPAD_BACKGROUND: start without taking the focus (scripted
        // screenshots and benchmarks run while the user keeps working).
        if !windows::background() {
            cx.activate(true);
        }
        // Every window of the last run comes back, then `initial` opens.
        // Claude Code's `/ide` connection (before the windows, so their
        // terminals get its address).
        mojipad::ide::start(cx);
        windows::launch(data_dir, initial, cx).detach();
        // Files from a second launch / the Finder.
        cx.spawn(async move |cx| {
            while let Some(paths) = rx.next().await {
                cx.update(|cx| windows::route(paths, cx));
            }
        })
        .detach();
    });
}
