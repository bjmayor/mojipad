// No console window on Windows.
#![cfg_attr(windows, windows_subsystem = "windows")]

use std::path::PathBuf;

use futures::StreamExt;
use gpui_kit::*;

use mojipad::url::url_to_path;
use mojipad::instance::{self, Instance};
use mojipad::{actions, workspace::{self, Workspace}};

fn main() {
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

    let app = gpui_kit::application().with_assets(gpui_kit::assets::Assets);
    // Finder "Open With" / double-click, both at launch and while running.
    app.on_open_urls(move |urls| {
        let paths: Vec<PathBuf> = urls.iter().filter_map(|u| url_to_path(u)).collect();
        if !paths.is_empty() {
            let _ = tx.unbounded_send(paths);
        }
    });
    app.run(move |cx| {
        gpui_kit::init(cx);
        actions::init(cx);
        cx.activate(true);

        let options = WindowOptions {
            titlebar: Some(TitlebarOptions { title: Some("Mojipad".into()), ..Default::default() }),
            window_bounds: Some(WindowBounds::centered(None, size(px(1100.), px(760.)), cx)),
            app_id: Some("mojipad".into()),
            ..Default::default()
        };
        let task = gpui_kit::open_window(options, cx, move |window, cx| {
            let view = cx.new(|cx| Workspace::new(data_dir, initial, window, cx));
            // Closing the (only) window quits; the session is saved first.
            let weak = view.downgrade();
            window.on_window_should_close(cx, move |_, cx| {
                if let Some(v) = weak.upgrade() {
                    v.update(cx, |w, cx| w.persist_now(cx));
                }
                cx.quit();
                true
            });
            view
        });
        cx.spawn(async move |cx| {
            let Ok((handle, view)) = task.await else { return };
            // Quit from the Dock, logout, etc.
            let weak = view.downgrade();
            cx.update(|cx| {
                cx.on_app_quit(move |cx| {
                    if let Some(v) = weak.upgrade() {
                        v.update(cx, |w, cx| w.persist_now(cx));
                    }
                    async {}
                })
                .detach();
            });
            while let Some(paths) = rx.next().await {
                let _ = handle.update(cx, |_, window, cx| {
                    window.activate_window();
                    view.update(cx, |w, cx| {
                        for p in paths {
                            w.open_path(p, window, cx);
                        }
                    })
                });
            }
        })
        .detach();
    });
}
