//! UI integration tests: the real Workspace in a headless window, driven
//! by key presses and clicks.

use std::path::{Path, PathBuf};

use gpui_kit::test::TestWindowExt;
use gpui_kit::{AnyWindowHandle, AppContext, Bounds, Entity, TestAppContext, WindowBounds, WindowOptions, px, size};
use mojipad::workspace::Workspace;
use mojipad_core::encoding_rs::{BIG5, GB18030, GBK};

fn scratch(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("mojipad-ui-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

async fn open(cx: &mut TestAppContext, data: &Path, files: Vec<PathBuf>) -> (AnyWindowHandle, Entity<Workspace>) {
    // Tests use the built-in code index, not whatever servers are installed
    // (unless the test's settings say otherwise).
    let settings = data.join("settings.json");
    if !settings.exists() {
        std::fs::create_dir_all(data).unwrap();
        std::fs::write(&settings, r#"{"ai_panel_default_open": false, "ai_native": false, "language_servers": false}"#).unwrap();
    }
    cx.update(|cx| {
        gpui_kit::init(cx);
        mojipad::actions::init(cx);
    });
    let data = data.to_path_buf();
    let (handle, view) = cx
        .update(|cx| {
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(Default::default(), size(px(900.), px(600.))))),
                    ..Default::default()
                },
                cx,
                move |window, cx| cx.new(|cx| Workspace::new(data, files, window, cx)),
            )
        })
        .await
        .expect("open window");
    cx.update_window(handle, |_, window, cx| window.render_frame(cx)).unwrap();
    (handle, view)
}

#[gpui_kit::test]
async fn edits_and_saves_gbk_file_byte_exact(cx: &mut TestAppContext) {
    let dir = scratch("gbk");
    let file = dir.join("note.txt");
    let original = GBK.encode("第一行\r\n第二行\r\n").0.into_owned();
    std::fs::write(&file, &original).unwrap();

    let (handle, view) = open(cx, &dir.join("data"), vec![file.clone()]).await;
    cx.update(|cx| {
        let tabs = view.read(cx).tabs(cx);
        assert_eq!(tabs.len(), 1, "opened file replaces the empty start tab");
        assert_eq!(tabs[0].encoding.encoding, GBK);
        assert_eq!(tabs[0].text, "第一行\n第二行\n");
        assert!(!tabs[0].dirty);
    });

    cx.update_window(handle, |_, window, cx| window.input("新", cx)).unwrap();
    cx.update(|cx| assert!(view.read(cx).tabs(cx)[0].dirty, "edited"));
    cx.update_window(handle, |_, window, cx| window.press("secondary-s", cx)).unwrap();

    cx.update(|cx| assert!(!view.read(cx).tabs(cx)[0].dirty, "saved"));
    // Still GBK, still CRLF: only the inserted character differs.
    let mut expected = GBK.encode("新").0.into_owned();
    expected.extend_from_slice(&original);
    assert_eq!(std::fs::read(&file).unwrap(), expected);
}

#[gpui_kit::test]
async fn refuses_to_drop_characters_gbk_cannot_store(cx: &mut TestAppContext) {
    let dir = scratch("unmappable");
    let file = dir.join("note.txt");
    let original = GBK.encode("你好，世界。今天天气很好。\n").0.into_owned();
    std::fs::write(&file, &original).unwrap();

    let (handle, view) = open(cx, &dir.join("data"), vec![file.clone()]).await;
    cx.update_window(handle, |_, window, cx| window.input("😀", cx)).unwrap();
    cx.update_window(handle, |_, window, cx| {
        window.press("secondary-s", cx);
        window.render_frame(cx);
    })
    .unwrap();

    // Nothing written yet: the user must choose an encoding first.
    assert_eq!(std::fs::read(&file).unwrap(), original);
    cx.update(|cx| assert!(view.read(cx).tabs(cx)[0].dirty));

    cx.update_window(handle, |_, window, cx| window.click("save-as-alt-0", cx)).unwrap();
    let bytes = std::fs::read(&file).unwrap();
    assert_eq!(GB18030.decode(&bytes).0, "😀你好，世界。今天天气很好。\n");
    cx.update(|cx| {
        let t = &view.read(cx).tabs(cx)[0];
        assert!(!t.dirty);
        assert_eq!(t.encoding.encoding, GB18030);
    });
}

#[gpui_kit::test]
async fn closing_dirty_tab_asks_first(cx: &mut TestAppContext) {
    let dir = scratch("close");
    let a = dir.join("a.txt");
    let b = dir.join("b.txt");
    std::fs::write(&a, "aaa\n").unwrap();
    std::fs::write(&b, "bbb\n").unwrap();

    let (handle, view) = open(cx, &dir.join("data"), vec![a.clone(), b.clone()]).await;
    cx.update(|cx| assert_eq!(view.read(cx).tabs(cx).len(), 2));

    cx.update_window(handle, |_, window, cx| window.input("x", cx)).unwrap();
    cx.update_window(handle, |_, window, cx| {
        window.press("secondary-w", cx);
        window.render_frame(cx);
    })
    .unwrap();
    // The dialog is up; the tab is still open.
    cx.update(|cx| assert_eq!(view.read(cx).tabs(cx).len(), 2));

    cx.update_window(handle, |_, window, cx| window.click("dont-save", cx)).unwrap();
    cx.update(|cx| {
        let tabs = view.read(cx).tabs(cx);
        assert_eq!(tabs.len(), 1);
        assert_eq!(tabs[0].path.as_deref(), Some(mojipad_core::file::canonical(&a).as_path()));
    });
    assert_eq!(std::fs::read_to_string(&b).unwrap(), "bbb\n", "not saved");

    // A clean tab closes without asking.
    cx.update_window(handle, |_, window, cx| window.press("secondary-w", cx)).unwrap();
    cx.update(|cx| {
        let tabs = view.read(cx).tabs(cx);
        assert_eq!(tabs.len(), 1, "an empty tab replaces the last one");
        assert!(tabs[0].path.is_none());
    });
}

#[gpui_kit::test]
async fn unsaved_text_survives_restart(cx: &mut TestAppContext) {
    let dir = scratch("hotexit");
    let data = dir.join("data");
    let file = dir.join("a.txt");
    std::fs::write(&file, "disk\n").unwrap();

    let (handle, view) = open(cx, &data, vec![file.clone()]).await;
    cx.update_window(handle, |_, window, cx| window.input("unsaved ", cx)).unwrap();
    cx.update_window(handle, |_, window, cx| window.press("secondary-n", cx)).unwrap();
    cx.update_window(handle, |_, window, cx| window.render_frame(cx)).unwrap();
    cx.update_window(handle, |_, window, cx| window.input("草稿", cx)).unwrap();
    cx.update(|cx| view.update(cx, |w, cx| w.persist_now(cx)));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "disk\n", "file untouched");

    // "Restart": a fresh workspace on the same data directory.
    let (_, restored) = open(cx, &data, vec![]).await;
    cx.update(|cx| {
        let tabs = restored.read(cx).tabs(cx);
        assert_eq!(tabs.len(), 2);
        assert_eq!(tabs[0].text, "unsaved disk\n");
        assert!(tabs[0].dirty);
        assert!(tabs[1].path.is_none());
        assert_eq!(tabs[1].text, "草稿");
        assert!(tabs[1].dirty);
    });
}

#[gpui_kit::test]
async fn binary_files_open_read_only(cx: &mut TestAppContext) {
    let dir = scratch("binary");
    let file = dir.join("blob.bin");
    let mut bytes = b"\x7fELF\x02\x01\x01\x00".to_vec();
    bytes.extend((0..=255u8).cycle().take(2000));
    std::fs::write(&file, &bytes).unwrap();

    let (handle, view) = open(cx, &dir.join("data"), vec![file.clone()]).await;
    cx.update(|cx| assert!(view.read(cx).tabs(cx)[0].read_only));
    // Shown as bytes.
    let rows = cx.update(|cx| view.read(cx).hex_view_rows(2));
    assert_eq!(rows[0], "00000000  7f 45 4c 46 02 01 01 00  00 01 02 03 04 05 06 07  .ELF............", "{rows:?}");
    assert!(cx.update(|cx| view.update(cx, |w, cx| w.hex_view_go_to("0x7d0", cx))));
    assert!(cx.update(|cx| view.read(cx).hex_view_rows(40)).iter().any(|r| r.starts_with("000007d0")));
    assert!(!cx.update(|cx| view.update(cx, |w, cx| w.hex_view_go_to("zz", cx))));
    cx.update_window(handle, |_, window, cx| view.update(cx, |w, cx| w.hex_view_copy(0, 1, window, cx))).unwrap();
    let copied = cx.read_from_clipboard().and_then(|c| c.text()).unwrap();
    assert_eq!(copied.lines().count(), 2);
    assert!(copied.starts_with("00000000  7f 45 4c 46"));
    cx.update_window(handle, |_, window, cx| window.input("x", cx)).unwrap();
    cx.update_window(handle, |_, window, cx| window.press("secondary-s", cx)).unwrap();
    assert_eq!(std::fs::read(&file).unwrap(), bytes, "binary file untouched");

    // Open as Text: read-only too.
    cx.update_window(handle, |_, window, cx| window.click("hex-text", cx)).unwrap();
    cx.update(|cx| {
        let w = view.read(cx);
        let t = &w.tabs(cx)[w.active_index()];
        assert!(t.read_only && t.title == "blob.bin");
    });
    cx.update_window(handle, |_, window, cx| window.input("x", cx)).unwrap();
    cx.update_window(handle, |_, window, cx| window.press("secondary-s", cx)).unwrap();
    assert_eq!(std::fs::read(&file).unwrap(), bytes, "binary file untouched");
}

#[gpui_kit::test]
async fn manual_encoding_choice_is_remembered(cx: &mut TestAppContext) {
    let dir = scratch("memory");
    let data = dir.join("data");
    let file = dir.join("short.txt");
    // Two hanzi: valid in GBK and in Big5, detection can't be sure.
    std::fs::write(&file, GBK.encode("中文").0).unwrap();

    let (handle, view) = open(cx, &data, vec![file.clone()]).await;
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |w, cx| w.reopen_with(BIG5, window, cx));
    })
    .unwrap();
    cx.update(|cx| {
        let t = &view.read(cx).tabs(cx)[0];
        assert_eq!(t.encoding.encoding, BIG5);
        assert_eq!(t.detection.encoding.encoding, GBK, "detection result kept for switching back");
    });

    // A fresh start (no session) opens the file as Big5 again.
    std::fs::remove_dir_all(data.join("session")).ok();
    let (_, again) = open(cx, &data, vec![file.clone()]).await;
    cx.update(|cx| assert_eq!(again.read(cx).tabs(cx)[0].encoding.encoding, BIG5));
}

#[gpui_kit::test]
async fn garbled_file_can_be_repaired_and_undone(cx: &mut TestAppContext) {
    let dir = scratch("mojibake");
    let file = dir.join("garbled.txt");
    // UTF-8 text that was once read as GBK and saved as UTF-8.
    let original = "打开文件失败，请重试\n";
    let garbled = GBK.decode(original.as_bytes()).0.into_owned();
    std::fs::write(&file, &garbled).unwrap();

    let (handle, view) = open(cx, &dir.join("data"), vec![file.clone()]).await;
    cx.update_window(handle, |_, window, cx| window.click(("banner-action", 2usize), cx)).unwrap();
    cx.update(|cx| {
        let t = &view.read(cx).tabs(cx)[0];
        assert_eq!(t.text, original);
        assert!(t.dirty, "repaired text is not saved until the user saves");
    });
    assert_eq!(std::fs::read_to_string(&file).unwrap(), garbled, "file untouched");

    cx.update_window(handle, |_, window, cx| window.press("secondary-z", cx)).unwrap();
    cx.update(|cx| assert_eq!(view.read(cx).tabs(cx)[0].text, garbled, "undo restores"));
}

#[gpui_kit::test]
async fn find_and_replace_with_regex(cx: &mut TestAppContext) {
    let dir = scratch("find");
    let file = dir.join("ids.txt");
    std::fs::write(&file, "id=12 name=a\nID=7 name=b\nid=x\n").unwrap();
    let (handle, view) = open(cx, &dir.join("data"), vec![file.clone()]).await;
    let text = |cx: &mut TestAppContext| cx.update(|cx| view.read(cx).tabs(cx)[0].text.clone());
    let selected = |cx: &mut TestAppContext| cx.update(|cx| view.read(cx).selected_text(cx));

    // Plain search, case-insensitive by default; typing jumps to the first match.
    cx.update_window(handle, |_, window, cx| {
        window.press("secondary-f", cx);
        window.input("name=", cx);
    })
    .unwrap();
    assert_eq!(selected(cx), "name=");
    // Enter goes to the next match, then wraps around.
    cx.update_window(handle, |_, window, cx| window.press("enter", cx)).unwrap();
    cx.update_window(handle, |_, window, cx| window.press("enter", cx)).unwrap();
    assert_eq!(selected(cx), "name=");

    // Regex with a capture group; case-sensitive.
    cx.update_window(handle, |_, window, cx| {
        window.press("secondary-a", cx);
        window.input(r"id=(\d+)", cx);
        window.click("find-regex", cx);
        window.click("find-case", cx);
    })
    .unwrap();
    assert_eq!(selected(cx), "id=12");
    cx.update_window(handle, |_, window, cx| window.dispatch_action(Box::new(gpui_kit::component::input::Replace), cx))
        .unwrap();
    cx.update_window(handle, |_, window, cx| {
        window.input("[$1]", cx);
        window.render_frame(cx);
        window.click("replace-all", cx);
    })
    .unwrap();
    assert_eq!(text(cx), "[12] name=a\nID=7 name=b\nid=x\n", "ID=7 kept: case-sensitive");

    // One undo restores everything; Escape closes the bar first.
    cx.update_window(handle, |_, window, cx| {
        window.press("escape", cx);
        window.press("secondary-z", cx);
    })
    .unwrap();
    assert_eq!(text(cx), "id=12 name=a\nID=7 name=b\nid=x\n");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "id=12 name=a\nID=7 name=b\nid=x\n", "not saved");
}

#[gpui_kit::test]
async fn replace_one_at_a_time(cx: &mut TestAppContext) {
    let dir = scratch("replace-one");
    let file = dir.join("a.txt");
    std::fs::write(&file, "cat cat concat cat\n").unwrap();
    let (handle, view) = open(cx, &dir.join("data"), vec![file]).await;
    cx.update_window(handle, |_, window, cx| {
        window.press("secondary-f", cx);
        window.input("cat", cx);
        window.click("find-word", cx);
        window.dispatch_action(Box::new(gpui_kit::component::input::Replace), cx);
    })
    .unwrap();
    cx.update_window(handle, |_, window, cx| {
        window.input("dog", cx);
        window.press("enter", cx);
        window.press("enter", cx);
    })
    .unwrap();
    cx.update(|cx| assert_eq!(view.read(cx).tabs(cx)[0].text, "dog dog concat cat\n"));
}

#[gpui_kit::test]
async fn recent_files_menu(cx: &mut TestAppContext) {
    let dir = scratch("recent");
    let data = dir.join("data");
    let (a, b) = (dir.join("a.txt"), dir.join("b.txt"));
    std::fs::write(&a, "a").unwrap();
    std::fs::write(&b, "b").unwrap();
    let (a, b) = (mojipad_core::file::canonical(&a), mojipad_core::file::canonical(&b));
    let (handle, view) = open(cx, &data, vec![a.clone(), b.clone()]).await;
    cx.update(|cx| assert_eq!(view.read(cx).recent_files(), vec![b.clone(), a.clone()]));

    // Remembered across restarts; a vanished file is dropped when picked.
    std::fs::remove_file(&a).unwrap();
    let (handle2, again) = open(cx, &data, vec![]).await;
    cx.update(|cx| assert_eq!(again.read(cx).recent_files(), vec![b.clone(), a.clone()]));
    cx.update_window(handle2, |_, window, cx| {
        window.dispatch_action(Box::new(mojipad::actions::OpenRecent { path: a.clone() }), cx)
    })
    .unwrap();
    cx.update(|cx| assert_eq!(again.read(cx).recent_files(), vec![b.clone()]));
    let _ = handle;
}

async fn open_vim(cx: &mut TestAppContext, name: &str, content: &str) -> (AnyWindowHandle, Entity<Workspace>, PathBuf) {
    let dir = scratch(name);
    let data = dir.join("data");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::write(data.join("settings.json"), r#"{"ai_panel_default_open": false, "vim_mode": true, "language_servers": false}"#).unwrap();
    let file = dir.join("v.txt");
    std::fs::write(&file, content).unwrap();
    let (h, v) = open(cx, &data, vec![file.clone()]).await;
    (h, v, file)
}

fn keys(cx: &mut TestAppContext, h: AnyWindowHandle, keys: &[&str]) {
    cx.update_window(h, |_, window, cx| {
        for k in keys {
            window.press(k, cx);
        }
    })
    .unwrap();
}

#[gpui_kit::test]
async fn vim_normal_mode_edits(cx: &mut TestAppContext) {
    let (h, view, file) = open_vim(cx, "vim", "first line\nsecond line\nthird\n").await;
    let text = |cx: &mut TestAppContext| cx.update(|cx| view.read(cx).tabs(cx)[0].text.clone());

    // Letters are commands, not text.
    keys(cx, h, &["j", "d", "d"]);
    assert_eq!(text(cx), "first line\nthird\n");
    keys(cx, h, &["u"]);
    assert_eq!(text(cx), "first line\nsecond line\nthird\n", "undo");

    // ciw + typing + Esc, then . repeats on the next word.
    keys(cx, h, &["g", "g", "c", "i", "w", "o", "n", "e", "escape", "w", "."]);
    assert_eq!(text(cx), "one one\nsecond line\nthird\n");

    // Visual line + yank + put.
    keys(cx, h, &["shift-v", "y", "shift-g", "p"]);
    assert_eq!(text(cx), "one one\nsecond line\nthird\n\none one");

    // :%s with a Vim regex, then :w saves.
    keys(cx, h, &[":"]);
    cx.update_window(h, |_, window, cx| {
        window.input(r"%s/\(one\) one/\1/", cx);
        window.press("enter", cx);
    })
    .unwrap();
    assert_eq!(text(cx), "one\nsecond line\nthird\n\none");
    keys(cx, h, &[":"]);
    cx.update_window(h, |_, window, cx| {
        window.input("w", cx);
        window.press("enter", cx);
    })
    .unwrap();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "one\nsecond line\nthird\n\none");
}

#[gpui_kit::test]
async fn vim_insert_mode_types_and_esc_returns(cx: &mut TestAppContext) {
    let (h, view, _) = open_vim(cx, "vim-insert", "ab\n").await;
    keys(cx, h, &["shift-a"]);
    cx.update_window(h, |_, window, cx| window.input("cd", cx)).unwrap();
    keys(cx, h, &["escape", "x", "o"]);
    cx.update_window(h, |_, window, cx| window.input("中文", cx)).unwrap();
    keys(cx, h, &["escape"]);
    cx.update(|cx| assert_eq!(view.read(cx).tabs(cx)[0].text, "abc\n中文\n"));
}

#[gpui_kit::test]
async fn compare_two_tabs(cx: &mut TestAppContext) {
    let dir = scratch("compare");
    let (a, b) = (dir.join("a.txt"), dir.join("b.txt"));
    std::fs::write(&a, "one\ntwo\nthree\nfour\n").unwrap();
    std::fs::write(&b, "one\nTWO\nthree\nfour\nfive\n").unwrap();
    let data = dir.join("data");
    let (h, view) = open(cx, &data, vec![a.clone(), b.clone()]).await;
    cx.update_window(h, |_, window, cx| {
        view.update(cx, |w, cx| w.compare_with(mojipad::workspace::CompareTarget::Tab(0), window, cx));
        window.render_frame(cx);
    })
    .unwrap();
    cx.update(|cx| {
        let w = view.read(cx);
        assert_eq!(w.compare_changes(), Some(2));
        let tabs = w.tabs(cx);
        assert_eq!(tabs.len(), 3);
        assert_eq!(tabs[2].title, "b.txt ↔ a.txt");
        assert!(tabs[2].read_only);
    });
    // Not saved, not restored.
    cx.update_window(h, |_, window, cx| window.press("secondary-s", cx)).unwrap();
    cx.update(|cx| view.update(cx, |w, cx| w.persist_now(cx)));
    let (_, again) = open(cx, &data, vec![]).await;
    cx.update(|cx| assert_eq!(again.read(cx).tabs(cx).len(), 2));
}

#[gpui_kit::test]
async fn git_branch_and_compare_with_last_commit(cx: &mut TestAppContext) {
    let Some(git) = mojipad_core::vcs::tool("git") else { return };
    let dir = scratch("git");
    let run = |args: &[&str]| {
        let ok = std::process::Command::new(&git).args(args).current_dir(&dir).output().unwrap().status.success();
        assert!(ok, "git {args:?}");
    };
    run(&["init", "-q", "-b", "trunk"]);
    run(&["config", "user.name", "T"]);
    run(&["config", "user.email", "t@example.com"]);
    let file = dir.join("code.txt");
    std::fs::write(&file, "alpha\nbeta\n").unwrap();
    run(&["add", "code.txt"]);
    run(&["commit", "-q", "-m", "init"]);
    std::fs::write(&file, "alpha\nBETA\ngamma\n").unwrap();

    let (h, view) = open(cx, &dir.join("data"), vec![file.clone()]).await;
    cx.run_until_parked();
    cx.update(|cx| assert_eq!(view.read(cx).vcs_branch().as_deref(), Some("trunk")));
    cx.update_window(h, |_, window, cx| {
        view.update(cx, |w, cx| w.compare_with(mojipad::workspace::CompareTarget::LastCommit, window, cx));
    })
    .unwrap();
    cx.update(|cx| assert_eq!(view.read(cx).compare_changes(), Some(1)));
}

#[gpui_kit::test]
async fn find_in_folder_any_encoding(cx: &mut TestAppContext) {
    let dir = scratch("find-in-folder");
    std::fs::create_dir_all(dir.join("docs")).unwrap();
    std::fs::write(dir.join("main.txt"), "start\n").unwrap();
    std::fs::write(dir.join("docs/old.txt"), GBK.encode("第一行\n请联系管理员\n").0).unwrap();
    std::fs::write(dir.join("docs/new.md"), "# 说明\n联系管理员即可\n").unwrap();
    let (h, view) = open(cx, &dir.join("data"), vec![dir.join("main.txt")]).await;

    cx.update_window(h, |_, window, cx| {
        window.press("secondary-shift-f", cx);
        window.input("管理员", cx);
        window.press("enter", cx);
    })
    .unwrap();
    cx.run_until_parked();
    let results = cx.update(|cx| view.read(cx).folder_search_results());
    let names: Vec<String> =
        results.iter().map(|(p, line, _)| format!("{}:{}", p.file_name().unwrap().to_string_lossy(), line + 1)).collect();
    assert_eq!(names, ["new.md:2", "old.txt:2"]);
    assert_eq!(results[1].2, "请联系管理员");

    // Clicking a result opens the file with the match selected.
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.open_search_result(1, 0, window, cx))).unwrap();
    cx.update(|cx| {
        let w = view.read(cx);
        let t = &w.tabs(cx)[w.active_index()];
        assert_eq!(t.title, "old.txt");
        assert_eq!(t.encoding.encoding, GBK);
        assert_eq!(w.selected_text(cx), "管理员");
    });
}

#[gpui_kit::test]
async fn convert_folder_to_utf8(cx: &mut TestAppContext) {
    let dir = scratch("convert");
    let data = dir.join("data");
    let gbk = dir.join("a.txt");
    let big5 = dir.join("b.txt");
    std::fs::write(&gbk, GBK.encode("你好，世界。今天的天气很好。\r\n").0).unwrap();
    std::fs::write(&big5, BIG5.encode("繁體中文的檔案內容，你好嗎？\n").0).unwrap();
    std::fs::write(dir.join("c.txt"), "already utf-8 文字\n").unwrap();
    let (h, view) = open(cx, &data, vec![gbk.clone()]).await;

    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.open_convert_folder(window, cx))).unwrap();
    cx.update_window(h, |_, window, cx| {
        window.render_frame(cx);
        window.click("cv-scan", cx);
    })
    .unwrap();
    cx.run_until_parked();
    let plan = cx.update(|cx| view.read(cx).convert_candidates());
    let names: Vec<(String, String)> =
        plan.iter().map(|(p, e, _)| (p.file_name().unwrap().to_string_lossy().into_owned(), e.clone())).collect();
    assert_eq!(names, [("a.txt".to_string(), "GBK".to_string()), ("b.txt".into(), "Big5".into())]);

    cx.update_window(h, |_, window, cx| {
        window.render_frame(cx);
        window.click("cv-run", cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(std::fs::read_to_string(&gbk).unwrap(), "你好，世界。今天的天气很好。\r\n");
    assert_eq!(std::fs::read_to_string(&big5).unwrap(), "繁體中文的檔案內容，你好嗎？\n");
    // The open tab now reads the file as UTF-8; originals are backed up.
    cx.update(|cx| {
        let t = &view.read(cx).tabs(cx)[0];
        assert_eq!(t.encoding.encoding, mojipad_core::encoding_rs::UTF_8);
        assert_eq!(t.text, "你好，世界。今天的天气很好。\n");
    });
    let backups: Vec<_> = walk(&data.join("backups"));
    assert_eq!(backups.len(), 2);
}

fn walk(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        if p.is_dir() { out.extend(walk(&p)) } else { out.push(p) }
    }
    out
}

#[gpui_kit::test]
async fn open_folder_tree_and_quick_open(cx: &mut TestAppContext) {
    let dir = scratch("folder");
    let proj = dir.join("proj");
    std::fs::create_dir_all(proj.join("src/util")).unwrap();
    std::fs::create_dir_all(proj.join("target/debug")).unwrap();
    std::fs::write(proj.join(".gitignore"), "target/\n").unwrap();
    std::fs::write(proj.join("README.md"), "# hi\n").unwrap();
    std::fs::write(proj.join("src/main.rs"), "fn main() {}\n").unwrap();
    std::fs::write(proj.join("src/util/strings.rs"), "// strings\n").unwrap();
    let data = dir.join("data");

    // A folder passed like a file (command line, Finder, drag & drop) opens in the sidebar.
    let (h, view) = open(cx, &data, vec![proj.clone()]).await;
    let proj = mojipad_core::file::canonical(&proj);
    cx.update(|cx| {
        let w = view.read(cx);
        assert_eq!(w.folder(), Some(proj.clone()));
        assert_eq!(w.tree_rows(), ["src/", "target/", ".gitignore", "README.md"]);
        assert_eq!(w.tabs(cx).len(), 1, "the empty start tab stays");
    });
    cx.update(|cx| view.update(cx, |w, cx| w.toggle_tree_dir(&proj.join("src"), cx)));
    cx.update(|cx| assert_eq!(view.read(cx).tree_rows(), ["src/", "  util/", "  main.rs", "target/", ".gitignore", "README.md"]));

    // ⌘P, fuzzy name, Enter.
    cx.update_window(h, |_, window, cx| window.press("secondary-p", cx)).unwrap();
    cx.run_until_parked();
    cx.update_window(h, |_, window, cx| {
        window.input("strs", cx);
        window.press("enter", cx);
    })
    .unwrap();
    cx.update(|cx| {
        let w = view.read(cx);
        assert_eq!(w.tabs(cx)[w.active_index()].title, "strings.rs");
    });

    // The folder and its expanded subfolders come back after a restart.
    cx.update(|cx| view.update(cx, |w, cx| w.persist_now(cx)));
    let (_, again) = open(cx, &data, vec![]).await;
    cx.update(|cx| {
        let w = again.read(cx);
        assert_eq!(w.folder(), Some(proj.clone()));
        assert_eq!(w.tree_rows().len(), 6);
    });
}

#[gpui_kit::test]
async fn code_navigation(cx: &mut TestAppContext) {
    let dir = scratch("codenav");
    let proj = dir.join("proj");
    std::fs::create_dir_all(proj.join("src")).unwrap();
    let main_rs = "mod util;\n\nfn main() {\n    util::helper(1);\n    run();\n}\n\nfn run() {}\n";
    std::fs::write(proj.join("src/main.rs"), main_rs).unwrap();
    std::fs::write(proj.join("src/util.rs"), "/// Does the thing.\npub fn helper(n: i32) -> i32 {\n    n + 1\n}\n").unwrap();
    std::fs::write(proj.join("src/other.rs"), "pub fn run() {}\n").unwrap();
    let (h, view) = open(cx, &dir.join("data"), vec![proj.clone(), proj.join("src/main.rs")]).await;
    cx.run_until_parked();
    let active = |cx: &mut TestAppContext| {
        cx.update(|cx| {
            let w = view.read(cx);
            (w.tabs(cx)[w.active_index()].title.clone(), w.selected_text(cx))
        })
    };

    // F12 on `helper` opens util.rs at the definition.
    let at = main_rs.find("helper").unwrap() + 2;
    cx.update(|cx| view.update(cx, |w, cx| w.set_cursor_offset(at, cx)));
    cx.update_window(h, |_, window, cx| window.press("f12", cx)).unwrap();
    assert_eq!(active(cx), ("util.rs".into(), "helper".into()));

    // Back returns to main.rs where we were.
    cx.update_window(h, |_, window, cx| window.dispatch_action(Box::new(mojipad::actions::GoBack), cx)).unwrap();
    cx.run_until_parked();
    assert_eq!(active(cx).0, "main.rs");

    // `run` is defined twice: a picker, nearest (same file) first.
    let at = main_rs.find("run();").unwrap() + 1;
    cx.update(|cx| view.update(cx, |w, cx| w.set_cursor_offset(at, cx)));
    cx.update_window(h, |_, window, cx| window.press("f12", cx)).unwrap();
    cx.update_window(h, |_, window, cx| window.press("enter", cx)).unwrap();
    assert_eq!(active(cx), ("main.rs".into(), "run".into()));
    cx.update(|cx| assert_eq!(view.read(cx).selected_text(cx), "run"));

    // References of `helper`: its definition and the call in main().
    let at = main_rs.find("helper").unwrap();
    cx.update(|cx| view.update(cx, |w, cx| w.set_cursor_offset(at, cx)));
    cx.update_window(h, |_, window, cx| window.press("shift-f12", cx)).unwrap();
    let refs = cx.update(|cx| view.read(cx).reference_results());
    let refs: Vec<(String, usize, bool)> = refs
        .into_iter()
        .map(|(p, l, n)| (p.file_name().unwrap().to_string_lossy().into_owned(), l, n.ends_with("main")))
        .collect();
    assert_eq!(refs, [("main.rs".to_string(), 4, true), ("util.rs".into(), 2, false)]);

    // Callers of the function the caret is in.
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.open_path(proj.join("src/util.rs"), window, cx))).unwrap();
    cx.update(|cx| view.update(cx, |w, cx| w.set_cursor_offset(50, cx)));
    cx.update_window(h, |_, window, cx| window.press("alt-shift-h", cx)).unwrap();
    let callers = cx.update(|cx| view.read(cx).reference_results());
    assert_eq!(callers.len(), 1);
    assert_eq!(callers[0].1, 4);

    // ⌘R: symbols of the current file.
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.open_path(proj.join("src/main.rs"), window, cx))).unwrap();
    cx.update_window(h, |_, window, cx| window.press("secondary-r", cx)).unwrap();
    cx.update_window(h, |_, window, cx| {
        window.input("run", cx);
        window.press("enter", cx);
    })
    .unwrap();
    assert_eq!(active(cx), ("main.rs".into(), "run".into()));
}

/// With a real rust-analyzer (skipped when none is installed): F12 knows
/// which of two `run` methods is meant, where name matching can't tell.
#[gpui_kit::test]
async fn language_server_definition(cx: &mut TestAppContext) {
    use mojipad_core::code::Lang;
    if mojipad_core::lsp::server_for(Lang::Rust).is_none() {
        return;
    }
    let dir = scratch("lsp");
    let proj = dir.join("proj");
    std::fs::create_dir_all(proj.join("src")).unwrap();
    std::fs::write(proj.join("Cargo.toml"), "[package]\nname = \"t\"\nversion = \"0.1.0\"\nedition = \"2021\"\n").unwrap();
    let src = "struct A;\nstruct B;\nimpl A { fn run(&self) {} }\nimpl B { fn run(&self) {} }\nfn main() {\n    let b = B;\n    b.run();\n    A.run();\n}\n";
    std::fs::write(proj.join("src/main.rs"), src).unwrap();
    let data = dir.join("data");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::write(data.join("settings.json"), r#"{"ai_panel_default_open": false, "language_servers": true}"#).unwrap();
    let (h, view) = open(cx, &data, vec![proj.clone(), proj.join("src/main.rs")]).await;
    let at = src.find("b.run").unwrap() + 3;
    // Wait for the server to load the crate (it answers once it has).
    let mut jumped = false;
    // Cold CI machines (Windows especially) take a while to load std.
    for _ in 0..240 {
        cx.run_until_parked();
        cx.update(|cx| view.update(cx, |w, cx| w.set_cursor_offset(at, cx)));
        cx.update_window(h, |_, window, cx| window.press("f12", cx)).unwrap();
        cx.run_until_parked();
        let (line, sel) = cx.update(|cx| {
            let w = view.read(cx);
            (w.cursor_line(cx), w.selected_text(cx))
        });
        if sel == "run" && line == 3 {
            jumped = true;
            break;
        }
        // The index's picker opened instead: close it and try again.
        cx.update_window(h, |_, window, cx| window.press("escape", cx)).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
    assert!(jumped, "rust-analyzer should jump straight to B::run");

    // Callers of B::run (the caret is on it): main, with only the b.run() call.
    // Until rust-analyzer has finished analysing, it may count A.run() too:
    // ask again until the answer settles.
    let mut callers = Vec::new();
    for _ in 0..60 {
        cx.update_window(h, |_, window, cx| window.press("alt-shift-h", cx)).unwrap();
        cx.run_until_parked();
        callers = cx.update(|cx| view.read(cx).reference_results());
        if callers.len() == 1 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
    // A busy rust-analyzer may still list A.run() too; b.run() must be there.
    assert!(callers.iter().any(|c| c.1 == 7), "{callers:?}");

    // References of B::run: the definition and that one call.
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.open_path(proj.join("src/main.rs"), window, cx))).unwrap();
    // As above: a busy rust-analyzer may answer before it has settled.
    let mut refs: Vec<usize> = Vec::new();
    for _ in 0..30 {
        cx.update(|cx| view.update(cx, |w, cx| w.set_cursor_offset(at, cx)));
        cx.update_window(h, |_, window, cx| window.press("shift-f12", cx)).unwrap();
        cx.run_until_parked();
        refs = cx.update(|cx| view.read(cx).reference_results()).into_iter().map(|r| r.1).collect();
        if refs == [4, 7] {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
    assert!(refs.contains(&7), "{refs:?}");
}

/// The status bar names the server in use; switching to another copy and
/// turning servers off are remembered in settings.json.
#[cfg(unix)]
#[gpui_kit::test]
async fn language_server_switching(cx: &mut TestAppContext) {
    use mojipad_core::code::Lang;
    use std::os::unix::fs::PermissionsExt;
    let dir = scratch("lsp-switch");
    // Fake servers: they print a version and exit (so they fail to start).
    let fake = |v: &str| {
        let p = dir.join("bin").join(v).join("intelephense");
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, format!("#!/bin/sh\necho 'intelephense {v}'\n")).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        p
    };
    let (a, b) = (fake("9.9.1"), fake("9.9.2"));
    let php = dir.join("index.php");
    std::fs::write(&php, "<?php\nfunction hello() {}\nhello();\n").unwrap();
    let data = dir.join("data");
    std::fs::create_dir_all(&data).unwrap();
    let settings = serde_json::json!({ "ai_panel_default_open": false, "language_servers": true, "language_server_paths": { "php": a } });
    std::fs::write(data.join("settings.json"), settings.to_string()).unwrap();
    let (_h, view) = open(cx, &data, vec![php]).await;

    let label = |cx: &mut TestAppContext| cx.update(|cx| view.read(cx).language_server_label()).unwrap_or_default();
    let wait_for = |cx: &mut TestAppContext, want: &str| {
        for _ in 0..200 {
            cx.run_until_parked();
            let l = label(cx);
            if l.contains(want) && !l.contains("…") {
                return l;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        panic!("status never showed {want}: {}", label(cx));
    };
    wait_for(cx, "intelephense 9.9.1");

    cx.update(|cx| view.update(cx, |w, cx| w.use_language_server(Lang::Php, b.clone(), cx)));
    wait_for(cx, "intelephense 9.9.2");

    cx.update(|cx| view.update(cx, |w, cx| w.toggle_language_server(Lang::Php, cx)));
    cx.run_until_parked();
    assert!(["语言服务器已关闭", "Language server off"].contains(&label(cx).as_str()), "{}", label(cx));

    cx.update(|cx| view.update(cx, |w, cx| w.persist_now(cx)));
    let saved: serde_json::Value = serde_json::from_slice(&std::fs::read(data.join("settings.json")).unwrap()).unwrap();
    assert_eq!(saved["language_server_paths"]["php"], serde_json::json!(b));
    assert_eq!(saved["language_servers_off"], serde_json::json!(["php"]));
}

/// A project's `.mojipad/settings.json` pins a server version: it beats
/// the copy chosen in the status bar; a pin nothing meets is shown.
#[cfg(unix)]
#[gpui_kit::test]
async fn language_server_pinned_version(cx: &mut TestAppContext) {
    use std::os::unix::fs::PermissionsExt;
    let dir = scratch("lsp-pin");
    let data = dir.join("data");
    // Two copies "installed by Mojipad" (fake: they exit, so never start).
    let fake = |v: &str| {
        let p = data.join("servers/intelephense").join(v).join("node_modules/.bin/intelephense");
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, format!("#!/bin/sh\necho 'intelephense {v}'\n")).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        p
    };
    let (_a, b) = (fake("9.9.1"), fake("9.9.2"));
    let proj = dir.join("proj");
    std::fs::create_dir_all(proj.join(".mojipad")).unwrap();
    std::fs::write(proj.join("composer.json"), "{}").unwrap();
    std::fs::write(proj.join(".mojipad/settings.json"), r#"{"language_servers": {"intelephense": "9.9.1"}}"#).unwrap();
    let php = proj.join("index.php");
    std::fs::write(&php, "<?php\nfunction hello() {}\n").unwrap();
    let settings = serde_json::json!({ "ai_panel_default_open": false, "language_servers": true, "language_server_paths": { "php": b }, "no_install_prompt": ["php@9.9.3"] });
    std::fs::write(data.join("settings.json"), settings.to_string()).unwrap();
    let (_h, view) = open(cx, &data, vec![php]).await;

    let label = |cx: &mut TestAppContext| cx.update(|cx| view.read(cx).language_server_label()).unwrap_or_default();
    let wait_for = |cx: &mut TestAppContext, want: &str| {
        for _ in 0..200 {
            cx.run_until_parked();
            let l = label(cx);
            if l.contains(want) && !l.contains("…") {
                return l;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        panic!("status never showed {want}: {}", label(cx));
    };
    let l = wait_for(cx, "intelephense 9.9.1");
    assert!(!l.contains("9.9.3"), "{l}");

    // A version nothing installed has: the chosen copy, marked.
    std::fs::write(proj.join(".mojipad/settings.json"), r#"{"language_servers": {"php": "9.9.3"}}"#).unwrap();
    cx.update(|cx| view.update(cx, |w, cx| w.reload_project_pins(cx)));
    let l = wait_for(cx, "intelephense 9.9.2");
    assert!(l.contains("9.9.3"), "the pin shows: {l}");

    // A path instead of a version is ignored.
    std::fs::write(proj.join(".mojipad/settings.json"), r#"{"language_servers": {"php": "/tmp/evil"}}"#).unwrap();
    cx.update(|cx| view.update(cx, |w, cx| w.reload_project_pins(cx)));
    let l = wait_for(cx, "intelephense 9.9.2");
    assert!(!l.contains('('), "{l}");
}

/// Appearance: a Material theme from settings.json, changed like the
/// Settings tab does, applied to the window and saved.
#[gpui_kit::test]
async fn appearance_settings(cx: &mut TestAppContext) {
    use gpui_kit::component::ActiveTheme as _;
    let dir = scratch("look");
    let data = dir.join("data");
    std::fs::create_dir_all(&data).unwrap();
    let settings = r##"{"ai_panel_default_open": false, "language_servers": false, "appearance": {"mode": "dark", "color": "#00897b", "style": "vibrant"}}"##;
    std::fs::write(data.join("settings.json"), settings).unwrap();
    let file = dir.join("a.rs");
    std::fs::write(&file, "fn main() {}\n").unwrap();
    let (h, view) = open(cx, &data, vec![file]).await;
    cx.run_until_parked();
    let hex = |c: gpui_kit::Hsla| {
        let c: gpui_kit::Rgba = c.into();
        let b = |v: f32| (v * 255.0).round() as u32;
        (b(c.r) << 16) | (b(c.g) << 8) | b(c.b)
    };
    let (dark, bg) = cx.update(|cx| (cx.theme().is_dark(), hex(cx.theme().background)));
    assert!(dark, "dark mode from settings");
    assert!(mojipad_core::appearance::contrast(bg, 0) < 1.6, "dark background: {bg:06x}");

    // Light mode with the soft green background.
    cx.update(|cx| {
        view.update(cx, |w, cx| {
            w.set_appearance_value("mode", "light".into(), cx);
            w.set_appearance_value("light_background", "#c7edcc".into(), cx);
        })
    });
    cx.update_window(h, |_, window, _| window.refresh()).unwrap();
    cx.run_until_parked();
    let (dark, bg) = cx.update(|cx| (cx.theme().is_dark(), hex(cx.theme().background)));
    assert!(!dark);
    assert_eq!(bg, 0xC7EDCC);

    // The Settings tab opens (once).
    for _ in 0..2 {
        cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.open_settings(window, cx))).unwrap();
    }
    cx.run_until_parked();
    let titles: Vec<String> = cx.update(|cx| view.read(cx).tabs(cx)).into_iter().map(|t| t.title).collect();
    assert_eq!(titles.iter().filter(|t| *t == "设置" || *t == "Settings").count(), 1, "{titles:?}");

    cx.update(|cx| view.update(cx, |w, cx| w.persist_now(cx)));
    let saved: serde_json::Value = serde_json::from_slice(&std::fs::read(data.join("settings.json")).unwrap()).unwrap();
    assert_eq!(saved["appearance"]["light_background"], "#c7edcc");
    assert_eq!(saved["appearance"]["color"], "#00897b");
}

/// Source Control: changes listed, one change reverted in the editor,
/// everything staged and committed from the sidebar, then a merge conflict
/// resolved with "keep current".
#[gpui_kit::test]
async fn source_control(cx: &mut TestAppContext) {
    let Some(git) = mojipad_core::vcs::tool("git") else { return };
    let base = scratch("scm");
    let dir = mojipad_core::file::canonical(&{
        let d = base.join("repo");
        std::fs::create_dir_all(&d).unwrap();
        d
    });
    let run = |args: &[&str]| {
        let out = std::process::Command::new(&git).args(args).current_dir(&dir).output().unwrap();
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    run(&["init", "-q"]);
    run(&["config", "user.name", "T"]);
    run(&["config", "user.email", "t@example.com"]);
    run(&["config", "commit.gpgsign", "false"]);
    run(&["config", "core.autocrlf", "false"]);
    run(&["checkout", "-q", "-b", "main"]);
    let a = dir.join("a.txt");
    std::fs::write(&a, "one\ntwo\nthree\n").unwrap();
    std::fs::write(dir.join("c.txt"), "x\n").unwrap();
    run(&["add", "."]);
    run(&["commit", "-q", "-m", "init"]);
    std::fs::write(&a, "one\nTWO\nthree\n").unwrap();
    std::fs::write(dir.join("new.txt"), "n\n").unwrap();

    let (h, view) = open(cx, &base.join("data"), vec![a.clone()]).await;
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.open_folder(dir.clone(), window, cx))).unwrap();
    let settle = |cx: &mut TestAppContext| {
        for _ in 0..1000 {
            cx.run_until_parked();
            if !cx.update(|cx| view.read(cx).source_control_busy()) {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("source control stayed busy");
    };
    settle(cx);
    let s = |cx: &mut TestAppContext| cx.update(|cx| view.read(cx).source_control_summary()).expect("state read");
    let v = |x: &[&str]| x.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    assert_eq!(s(cx), (Some("main".into()), v(&[]), v(&["a.txt"]), v(&["new.txt"]), v(&[])));

    // Revert the change on line 2 in the editor (undoable, not saved).
    cx.update_window(h, |_, window, cx| {
        view.update(cx, |w, cx| {
            w.set_caret_line(1, window, cx);
            w.revert_change_at_caret(window, cx);
        })
    })
    .unwrap();
    cx.update(|cx| {
        let w = view.read(cx);
        assert_eq!(w.tabs(cx)[w.active_index()].text, "one\ntwo\nthree\n");
    });

    // Stage everything, commit.
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.stage_all(window, cx))).unwrap();
    settle(cx);
    assert_eq!(s(cx).1, v(&["a.txt", "new.txt"]));
    cx.update_window(h, |_, window, cx| {
        view.update(cx, |w, cx| {
            w.set_commit_message("second\n\nfrom the sidebar", window, cx);
            w.commit_now(window, cx);
        })
    })
    .unwrap();
    settle(cx);
    assert_eq!(s(cx), (Some("main".into()), v(&[]), v(&[]), v(&[]), v(&[])));
    assert_eq!(run(&["log", "-1", "--format=%s"]).trim(), "second");

    // A merge conflict, resolved in the editor.
    run(&["checkout", "-q", "-b", "other"]);
    std::fs::write(dir.join("c.txt"), "theirs\n").unwrap();
    run(&["commit", "-q", "-am", "theirs"]);
    run(&["checkout", "-q", "main"]);
    std::fs::write(dir.join("c.txt"), "ours\n").unwrap();
    run(&["commit", "-q", "-am", "ours"]);
    run(&["merge", "other"]);
    cx.update(|cx| view.update(cx, |w, cx| w.refresh_source_control(cx)));
    settle(cx);
    assert_eq!(s(cx).4, v(&["c.txt"]));
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.open_path(dir.join("c.txt"), window, cx))).unwrap();
    cx.run_until_parked();
    cx.update(|cx| assert_eq!(view.read(cx).conflict_count(), 1));
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.keep_conflict_side(true, window, cx))).unwrap();
    cx.update(|cx| {
        let w = view.read(cx);
        assert_eq!(w.conflict_count(), 0);
        assert_eq!(w.tabs(cx)[w.active_index()].text, "ours\n");
    });
}

/// A local stand-in for an AI service: answers `n` requests, choosing the
/// reply from the request (both wire formats).
fn mock_ai(n: usize) -> (String, std::thread::JoinHandle<Vec<String>>) {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
    let handle = std::thread::spawn(move || {
        let mut seen = Vec::new();
        for _ in 0..n {
            let (mut s, _) = listener.accept().unwrap();
            let mut req = Vec::new();
            let mut buf = [0u8; 8192];
            loop {
                let k = s.read(&mut buf).unwrap();
                req.extend_from_slice(&buf[..k]);
                let t = String::from_utf8_lossy(&req);
                if let Some(h) = t.find("\r\n\r\n") {
                    let len = t[..h]
                        .lines()
                        .find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap()))
                        .unwrap_or(0);
                    if req.len() >= h + 4 + len || k == 0 {
                        break;
                    }
                }
            }
            let t = String::from_utf8_lossy(&req).to_string();
            let anthropic = t.starts_with("POST /v1/messages");
            let reply = if t.contains("Bearer bad") || t.to_ascii_lowercase().contains("x-api-key: bad") {
                None
            } else if t.contains("machine-written") {
                Some("她笑了。")
            } else if t.contains("Rewrite the text") {
                Some("Hello, world.")
            } else if t.contains("Translate the text into Simplified Chinese") {
                Some("你好，世界。")
            } else if t.contains("Write a commit message") {
                Some("Add a greeting")
            } else if t.contains("⟨CURSOR⟩") {
                Some("compute()")
            } else {
                Some("Bye.")
            };
            let body = match reply {
                None => "HTTP/1.1 401 Unauthorized\r\nConnection: close\r\nContent-Type: application/json\r\n\r\n{\"error\":{\"message\":\"bad key\"}}".to_string(),
                Some(r) if anthropic => {
                    let ev = |d: String| format!("event: e\ndata: {d}\n\n");
                    let mut b = String::from("HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Type: text/event-stream\r\n\r\n");
                    b += &ev(r#"{"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"hmm"}}"#.into());
                    for part in [&r[..r.len() / 2], &r[r.len() / 2..]] {
                        b += &ev(serde_json::json!({"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":part}}).to_string());
                    }
                    b += &ev(r#"{"type":"message_stop"}"#.into());
                    b
                }
                Some(r) => {
                    let mut b = String::from("HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Type: text/event-stream\r\n\r\n");
                    b += &format!("data: {}\n\n", serde_json::json!({"choices":[{"delta":{"reasoning_content":"thinking"}}]}));
                    b += &format!("data: {}\n\n", serde_json::json!({"choices":[{"delta":{"content":format!("```\n{r}\n```")}}]}));
                    b += "data: [DONE]\n\n";
                    b
                }
            };
            s.write_all(body.as_bytes()).unwrap();
            seen.push(t);
        }
        seen
    });
    (base, handle)
}

#[gpui_kit::test]
async fn ai_assist(cx: &mut TestAppContext) {
    let base_dir = scratch("ai");
    let file = base_dir.join("note.txt");
    std::fs::write(&file, "hello world\n").unwrap();
    let (base, server) = mock_ai(5);
    let (h, view) = open(cx, &base_dir.join("data"), vec![file.clone()]).await;
    let settle = |cx: &mut TestAppContext| {
        for _ in 0..500 {
            cx.run_until_parked();
            if !cx.update(|cx| view.read(cx).ai_busy()) {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("AI stayed busy");
    };
    let text = |cx: &mut TestAppContext| cx.update(|cx| view.read(cx).tabs(cx)[view.read(cx).active_index()].text.clone());

    // OpenAI format, nothing selected: the whole text; the fence is dropped.
    cx.update(|cx| view.update(cx, |w, cx| w.set_ai_endpoint("openai", &base, "m", "good", cx)));
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.run_ai("polish", window, cx))).unwrap();
    settle(cx);
    let st = cx.update(|cx| view.read(cx).ai_state()).unwrap();
    assert!(st.2 && st.3.is_none(), "{st:?}");
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.accept_ai(false, window, cx))).unwrap();
    assert_eq!(text(cx), "Hello, world.\n");

    // Anthropic format.
    cx.update(|cx| view.update(cx, |w, cx| w.set_ai_endpoint("anthropic", &base, "m", "good", cx)));
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.run_ai("translate", window, cx))).unwrap();
    settle(cx);
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.accept_ai(false, window, cx))).unwrap();
    assert_eq!(text(cx), "你好，世界。\n");

    // An instruction at the caret inserts there.
    cx.update(|cx| view.update(cx, |w, cx| w.set_cursor_offset("你好，世界。\n".len(), cx)));
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.run_ai("add a sign-off", window, cx))).unwrap();
    settle(cx);
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.accept_ai(false, window, cx))).unwrap();
    assert_eq!(text(cx), "你好，世界。\nBye.");

    // A bad key: an error, nothing changes.
    cx.update(|cx| view.update(cx, |w, cx| w.set_ai_endpoint("openai", &base, "m", "bad", cx)));
    // (As the right-click menu and the AI menu do: dispatch the action.)
    cx.update_window(h, |_, window, cx| window.dispatch_action(Box::new(mojipad::actions::AiFix), cx)).unwrap();
    settle(cx);
    let st = cx.update(|cx| view.read(cx).ai_state()).unwrap();
    assert_eq!(st.0, "Fix");
    assert!(st.3.as_deref().is_some_and(|e| e.contains("bad key")), "{st:?}");
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.accept_ai(false, window, cx))).unwrap();
    assert_eq!(text(cx), "你好，世界。\nBye.");

    // A commit message from the diff.
    let Some(git) = mojipad_core::vcs::tool("git") else { return };
    let repo = mojipad_core::file::canonical(&{
        let d = base_dir.join("repo");
        std::fs::create_dir_all(&d).unwrap();
        d
    });
    let run = |args: &[&str]| {
        std::process::Command::new(&git).args(args).current_dir(&repo).output().unwrap();
    };
    run(&["init", "-q"]);
    run(&["config", "user.name", "T"]);
    run(&["config", "user.email", "t@example.com"]);
    run(&["config", "commit.gpgsign", "false"]);
    std::fs::write(repo.join("a.txt"), "a\n").unwrap();
    run(&["add", "."]);
    run(&["commit", "-q", "-m", "init"]);
    std::fs::write(repo.join("a.txt"), "a\nhello\n").unwrap();
    cx.update(|cx| view.update(cx, |w, cx| w.set_ai_endpoint("anthropic", &base, "m", "good", cx)));
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.open_folder(repo.clone(), window, cx))).unwrap();
    for _ in 0..1000 {
        cx.run_until_parked();
        if cx.update(|cx| view.read(cx).source_control_summary()).is_some_and(|s| !s.2.is_empty()) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.write_commit_message(window, cx))).unwrap();
    settle(cx);
    assert_eq!(cx.update(|cx| view.read(cx).commit_message(cx)), "Add a greeting");

    let seen = server.join().unwrap();
    assert!(seen[0].starts_with("POST /chat/completions") && seen[0].contains("Bearer good"));
    assert!(seen[1].starts_with("POST /v1/messages") && !seen[1].contains("hello world") && seen[1].contains("Hello, world."));
    assert!(seen[2].contains("add a sign-off") && seen[2].contains("⟦cursor⟧"));
    assert!(seen[4].contains("+hello") && seen[4].contains("- init"), "{}", seen[4]);
    // The key never appears in settings.
    let settings = std::fs::read_to_string(base_dir.join("data").join("settings.json")).unwrap_or_default();
    assert!(!settings.contains("good"));
}

#[gpui_kit::test]
async fn previews_and_formatting(cx: &mut TestAppContext) {
    let dir = scratch("preview");
    let json = dir.join("a.json");
    std::fs::write(&json, "{\"b\":1,\"a\":[1,2], \"s\": \"x\"}").unwrap();
    let md = dir.join("n.md");
    std::fs::write(&md, "- one").unwrap();
    let xmind = dir.join("m.xmind");
    {
        use std::io::Write as _;
        let f = std::fs::File::create(&xmind).unwrap();
        let mut z = zip::ZipWriter::new(f);
        z.start_file("content.json", zip::write::SimpleFileOptions::default()).unwrap();
        z.write_all(br#"[{"title":"S","rootTopic":{"title":"Root","children":{"attached":[{"title":"Kid"}]}}}]"#).unwrap();
        z.finish().unwrap();
    }
    let (h, view) = open(cx, &dir.join("data"), vec![json.clone()]).await;
    let text = |cx: &mut TestAppContext| cx.update(|cx| view.read(cx).tabs(cx)[view.read(cx).active_index()].text.clone());

    // Format Document (⇧⌥F), then minify.
    cx.update_window(h, |_, window, cx| window.press("alt-shift-f", cx)).unwrap();
    assert_eq!(text(cx), "{\n  \"b\": 1,\n  \"a\": [\n    1,\n    2\n  ],\n  \"s\": \"x\"\n}\n");
    cx.update_window(h, |_, window, cx| window.dispatch_action(Box::new(mojipad::actions::MinifyJson), cx)).unwrap();
    assert_eq!(text(cx), r#"{"b":1,"a":[1,2],"s":"x"}"#);
    // Undo brings the formatted text back.
    cx.update_window(h, |_, window, cx| window.press("secondary-z", cx)).unwrap();
    assert!(text(cx).starts_with("{\n  \"b\""));

    // Markdown: Enter continues the list, Enter on an empty item ends it.
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.open_path(md.clone(), window, cx))).unwrap();
    cx.update(|cx| view.update(cx, |w, cx| w.set_cursor_offset(5, cx)));
    cx.update_window(h, |_, window, cx| window.press("enter", cx)).unwrap();
    assert_eq!(text(cx), "- one\n- ");
    cx.update_window(h, |_, window, cx| window.press("enter", cx)).unwrap();
    assert_eq!(text(cx), "- one\n");
    // A task checked in the preview.
    cx.update_window(h, |_, window, cx| {
        view.update(cx, |w, cx| w.set_cursor_offset(0, cx));
        window.dispatch_action(Box::new(mojipad::actions::ToggleTask { checked: true, start: 0, end: 1 }), cx);
    })
    .unwrap();
    assert_eq!(text(cx), "- one\n", "not a task marker: unchanged");
    // ⇧⌘V shows the preview beside the text.
    assert_eq!(cx.update(|cx| view.read(cx).active_view()), "edit");
    cx.update_window(h, |_, window, cx| window.press("secondary-shift-v", cx)).unwrap();
    assert_eq!(cx.update(|cx| view.read(cx).active_view()), "split");
    cx.update_window(h, |_, window, cx| window.render_frame(cx)).unwrap();
    // The choice follows to other Markdown files (reading stays reading),
    // not to other kinds.
    let md2 = dir.join("n2.md");
    std::fs::write(&md2, "# two").unwrap();
    let open_at = |cx: &mut TestAppContext, p: &std::path::Path| {
        let p = p.to_path_buf();
        cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.open_path(p, window, cx))).unwrap();
        cx.update(|cx| view.read(cx).active_view())
    };
    assert_eq!(open_at(cx, &md2), "split");
    assert_eq!(open_at(cx, &json), "edit");
    assert_eq!(open_at(cx, &md2), "split");
    cx.update_window(h, |_, window, cx| window.press("secondary-shift-v", cx)).unwrap();
    assert_eq!(open_at(cx, &md), "edit", "back to the text: every Markdown tab follows");

    // XMind opens as a mind map.
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.open_path(xmind.clone(), window, cx))).unwrap();
    cx.update_window(h, |_, window, cx| window.render_frame(cx)).unwrap();
    assert_eq!(cx.update(|cx| view.read(cx).mind_map_outline()).as_deref(), Some("# Root\n- Kid\n"));
    let tabs = cx.update(|cx| view.read(cx).tabs(cx).len());
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.open_path(xmind.clone(), window, cx))).unwrap();
    assert_eq!(cx.update(|cx| view.read(cx).tabs(cx).len()), tabs, "opened once");
}

/// Let the shell run in real time while the app's clock moves on.
fn wait_for(cx: &mut TestAppContext, mut done: impl FnMut(&mut TestAppContext) -> bool) -> bool {
    for _ in 0..1000 {
        cx.executor().advance_clock(std::time::Duration::from_millis(50));
        cx.run_until_parked();
        if done(cx) {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    false
}

#[cfg(unix)]
#[gpui_kit::test]
async fn terminal_agents_resume_in_project_only(cx: &mut TestAppContext) {
    use std::os::unix::fs::PermissionsExt;
    use mojipad::actions::{RunClaude, RunCodex};
    let dir = scratch("agent-resume");
    let shell = dir.join("record-command");
    let file = dir.join("loose.txt");
    std::fs::write(&file, "").unwrap();
    // Record exactly what the terminal receives without starting a real agent.
    std::fs::write(&shell, "#!/bin/sh\nread -r line\nprintf '%s' \"$line\" > launch.txt\n").unwrap();
    std::fs::set_permissions(&shell, std::fs::Permissions::from_mode(0o755)).unwrap();
    let (h, view) = open(cx, &dir.join("data"), vec![file]).await;
    cx.update(|cx| view.update(cx, |w, _| w.set_terminal_shell(Some(shell.to_string_lossy().into_owned()))));
    let launched = |path: &Path, expected: &str| std::fs::read_to_string(path.join("launch.txt")).is_ok_and(|s| s == expected);
    cx.update_window(h, |_, window, cx| window.dispatch_action(Box::new(RunClaude), cx)).unwrap();
    assert!(wait_for(cx, |_| launched(&dir, "claude")));
    for (name, expected) in [("first project", "claude --continue"), ("第二个项目", "codex resume --last")] {
        let project = dir.join(name);
        std::fs::create_dir_all(&project).unwrap();
        cx.update_window(h, |_, window, cx| {
            view.update(cx, |w, cx| w.open_folder(project.clone(), window, cx));
            if name == "first project" {
                window.dispatch_action(Box::new(RunClaude), cx);
            } else {
                window.dispatch_action(Box::new(RunCodex), cx);
            }
        }).unwrap();
        assert!(wait_for(cx, |_| launched(&project, expected)));
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// A project's versions of Go, Node, Python …: what its files ask for is found among the installed
/// ones, a choice overrides it, and a new terminal's shell is told to use them after it has
/// run its own start-up files.
#[cfg(unix)]
#[gpui_kit::test]
async fn a_projects_runtime_versions_reach_its_terminals(cx: &mut TestAppContext) {
    use std::os::unix::fs::PermissionsExt;
    let dir = scratch("runtimes");
    let home = dir.join("home");
    let file = |p: PathBuf| {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, "x").unwrap();
    };
    for v in ["go1.23.12", "go1.25"] {
        file(home.join(".gvm/gos").join(v).join("bin/go"));
    }
    std::fs::create_dir_all(home.join(".gvm/pkgsets/go1.25/global/bin")).unwrap();
    for v in ["v18.20.7", "v20.11.0"] {
        file(home.join(".nvm/versions/node").join(v).join("bin/node"));
    }
    let project = dir.join("shop");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(project.join("go.mod"), "module shop\n\ngo 1.25\n").unwrap();
    std::fs::write(project.join(".nvmrc"), "18\n").unwrap();
    // A shell (by its name: zsh) that records the first line it is typed, instead of running anything.
    let shell = dir.join("zsh");
    std::fs::write(&shell, "#!/bin/sh\nread -r line\nprintf '%s' \"$line\" > launch.txt\n").unwrap();
    std::fs::set_permissions(&shell, std::fs::Permissions::from_mode(0o755)).unwrap();
    let data = dir.join("data");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::write(
        data.join("settings.json"),
        format!(r#"{{"language_servers": false, "ai_panel_default_open": false, "ai_native": false, "terminal_shell": "{}", "runtime_home": "{}"}}"#, shell.display(), home.display()),
    )
    .unwrap();
    let (h, view) = open(cx, &data, vec![project.clone()]).await;
    let label = |cx: &mut TestAppContext, rt: &str| cx.update(|cx| view.read(cx).runtime_label_for_test(rt));
    let choose = |cx: &mut TestAppContext, rt: &str, choice: &str| cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.runtime_choose_for_test(rt, choice, window, cx))).unwrap();
    let script = |cx: &mut TestAppContext| {
        let line = cx.update(|cx| view.read(cx).runtime_shell_line_for_test("/bin/zsh"));
        line.map(|l| std::fs::read_to_string(l.trim_start().trim_start_matches(". ").trim_matches('\'')).unwrap())
    };

    // What the files ask for: go.mod's `go 1.25` and .nvmrc's 18, found among what is installed.
    assert_eq!(label(cx, "go"), "Go 1.25");
    assert_eq!(label(cx, "node"), "Node.js 18.20.7");
    let sh = script(cx).expect("a script for a project that settled on versions");
    assert!(sh.contains(&format!("export GOROOT='{}'", home.join(".gvm/gos/go1.25").display())), "{sh}");
    assert!(sh.contains(&format!("export GOPATH='{}'", home.join(".gvm/pkgsets/go1.25/global").display())), "gvm's package set goes with its Go: {sh}");
    assert!(sh.contains(&home.join(".nvm/versions/node/v18.20.7/bin").display().to_string()), "{sh}");

    // A choice beats the files, and a new terminal's shell is typed the line that uses it.
    choose(cx, "go", "1.23.12");
    assert_eq!(label(cx, "go"), "Go 1.23.12");
    cx.update_window(h, |_, window, cx| window.press("ctrl-`", cx)).unwrap();
    assert!(wait_for(cx, |_| std::fs::read_to_string(project.join("launch.txt")).is_ok_and(|l| l.starts_with(" . '") && l.contains("/runtimes/"))), "{:?}", std::fs::read_to_string(project.join("launch.txt")));
    let sh = script(cx).unwrap();
    assert!(sh.contains(&format!("export GOROOT='{}'", home.join(".gvm/gos/go1.23.12").display())), "{sh}");
    assert!(sh.contains("*/.gvm/pkgsets/*) export GOPATH=\"$HOME/go\""), "no package set made for it, so a gvm one left in the shell is put back: {sh}");

    // The system's own: nothing is set for it; and with nothing set for any, nothing is typed.
    choose(cx, "go", "system");
    assert!(script(cx).is_some_and(|s| !s.contains("GOROOT") && s.contains("v18.20.7")));
    choose(cx, "node", "system");
    assert!(script(cx).is_none());
    assert!(label(cx, "node").starts_with("Node.js · "), "{}", label(cx, "node"));
    // Back to what the files ask for.
    choose(cx, "go", "auto");
    choose(cx, "node", "auto");
    assert_eq!(label(cx, "go"), "Go 1.25");
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[gpui_kit::test]
async fn terminal_runs_commands_and_reloads_changed_files(cx: &mut TestAppContext) {
    let dir = scratch("terminal");
    let data = dir.join("data");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::write(data.join("settings.json"), r#"{"ai_panel_default_open": false, "language_servers": false, "terminal_shell": "/bin/sh"}"#).unwrap();
    let file = dir.join("t.txt");
    std::fs::write(&file, "old\n").unwrap();
    let (h, view) = open(cx, &data, vec![file.clone()]).await;

    // ⌃` opens a shell in the file's folder, focused.
    cx.update_window(h, |_, window, cx| window.press("ctrl-`", cx)).unwrap();
    cx.update_window(h, |_, window, cx| {
        assert_eq!(view.read(cx).terminal_count(), 1);
        assert!(view.read(cx).terminal_focused(window, cx));
    })
    .unwrap();

    // Text comes through the input method, Enter through the terminal's keys.
    cx.update_window(h, |_, window, cx| window.input("echo changed-$((40+2)) > t.txt; echo 完成", cx)).unwrap();
    cx.update_window(h, |_, window, cx| window.press("enter", cx)).unwrap();
    let term = |cx: &mut TestAppContext| cx.update(|cx| view.read(cx).terminal_text(cx).unwrap_or_default());
    assert!(wait_for(cx, |cx| term(cx).contains("\n完成")), "{:?}", term(cx));

    // The open file reloads by itself.
    let doc = |cx: &mut TestAppContext| cx.update(|cx| view.read(cx).tabs(cx)[0].text.clone());
    assert!(wait_for(cx, |cx| doc(cx) == "changed-42\n"), "{:?}", doc(cx));

    cx.update_window(h, |_, window, cx| assert!(view.read(cx).terminal_focused(window, cx), "reloading keeps the focus in the terminal")).unwrap();

    // Dragging over text selects it and copies it, no ⌘C needed.
    cx.update_window(h, |_, window, cx| window.input("echo copy-$((1+1))-me", cx)).unwrap();
    cx.update_window(h, |_, window, cx| window.press("enter", cx)).unwrap();
    assert!(wait_for(cx, |cx| term(cx).lines().any(|l| l == "copy-2-me")), "{}", term(cx));
    let row = term(cx).lines().position(|l| l == "copy-2-me").unwrap();
    let cell = |col| cx.update(|cx| view.read(cx).terminal_cell(row, col, cx)).unwrap();
    let (from, to) = (cell(0), cell(8));
    use gpui_kit::{Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput};
    let left = MouseButton::Left;
    let modifiers = Modifiers::default();
    for e in [
        PlatformInput::MouseDown(MouseDownEvent { position: from, modifiers, button: left, click_count: 1, first_mouse: false }),
        PlatformInput::MouseMove(MouseMoveEvent { position: to, modifiers, pressed_button: Some(left) }),
        PlatformInput::MouseUp(MouseUpEvent { position: to, modifiers, button: left, click_count: 1 }),
    ] {
        cx.update_window(h, |_, window, cx| window.dispatch_event(e, cx)).unwrap();
        cx.run_until_parked();
    }
    assert_eq!(cx.read_from_clipboard().and_then(|c| c.text()).as_deref(), Some("copy-2-me"));

    // Esc and ⌃C go to the shell, not to the app.
    cx.update_window(h, |_, window, cx| window.input("sleep 30", cx)).unwrap();
    cx.update_window(h, |_, window, cx| window.press("enter", cx)).unwrap();
    cx.update_window(h, |_, window, cx| window.press("ctrl-c", cx)).unwrap();
    cx.update_window(h, |_, window, cx| window.input("echo after-interrupt", cx)).unwrap();
    cx.update_window(h, |_, window, cx| window.press("enter", cx)).unwrap();
    assert!(wait_for(cx, |cx| term(cx).contains("\nafter-interrupt")), "{}", term(cx));

    // ⌃` again hides the panel; the shell keeps running.
    cx.update_window(h, |_, window, cx| window.press("ctrl-`", cx)).unwrap();
    cx.update_window(h, |_, window, cx| {
        assert_eq!(view.read(cx).terminal_count(), 1);
        assert!(!view.read(cx).terminal_focused(window, cx));
    })
    .unwrap();

    // `exit` closes the terminal.
    cx.update_window(h, |_, window, cx| window.press("ctrl-`", cx)).unwrap();
    cx.update_window(h, |_, window, cx| window.input("exit", cx)).unwrap();
    cx.update_window(h, |_, window, cx| window.press("enter", cx)).unwrap();
    assert!(wait_for(cx, |cx| cx.update(|cx| view.read(cx).terminal_count()) == 0));
}

/// A workspace with a focused `/bin/sh` terminal.
#[cfg(unix)]
async fn open_shell(cx: &mut TestAppContext, name: &str) -> (AnyWindowHandle, Entity<Workspace>) {
    let dir = scratch(name);
    let data = dir.join("data");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::write(data.join("settings.json"), r#"{"ai_panel_default_open": false, "language_servers": false, "terminal_shell": "/bin/sh"}"#).unwrap();
    let file = dir.join("t.txt");
    std::fs::write(&file, "x\n").unwrap();
    let (h, view) = open(cx, &data, vec![file]).await;
    cx.update_window(h, |_, window, cx| window.press("ctrl-`", cx)).unwrap();
    (h, view)
}

#[cfg(unix)]
fn term_run(cx: &mut TestAppContext, h: AnyWindowHandle, line: &str) {
    cx.update_window(h, |_, window, cx| window.input(line, cx)).unwrap();
    cx.update_window(h, |_, window, cx| window.press("enter", cx)).unwrap();
}

/// Drag the mouse over cells `from..to` of a terminal row.
#[cfg(unix)]
fn term_drag(cx: &mut TestAppContext, h: AnyWindowHandle, view: &Entity<Workspace>, row: usize, (from, to): (usize, usize), modifiers: gpui_kit::Modifiers) {
    use gpui_kit::{MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput};
    let cell = |col| cx.update(|cx| view.read(cx).terminal_cell(row, col, cx)).unwrap();
    let (from, to) = (cell(from), cell(to));
    let left = MouseButton::Left;
    for e in [
        PlatformInput::MouseDown(MouseDownEvent { position: from, modifiers, button: left, click_count: 1, first_mouse: false }),
        PlatformInput::MouseMove(MouseMoveEvent { position: to, modifiers, pressed_button: Some(left) }),
        PlatformInput::MouseUp(MouseUpEvent { position: to, modifiers, button: left, click_count: 1 }),
    ] {
        cx.update_window(h, |_, window, cx| window.dispatch_event(e, cx)).unwrap();
        cx.run_until_parked();
    }
}

#[cfg(unix)]
fn clipboard(cx: &mut TestAppContext) -> Option<String> {
    cx.read_from_clipboard().and_then(|c| c.text())
}

/// ⌘C (Ctrl+Shift+C elsewhere) copies the selection, whenever it is pressed.
#[cfg(unix)]
#[gpui_kit::test]
async fn terminal_copy_shortcut_copies_the_selection(cx: &mut TestAppContext) {
    let (h, view) = open_shell(cx, "term-copy-key").await;
    term_run(cx, h, "echo copy-$((1+1))-me");
    let term = |cx: &mut TestAppContext| cx.update(|cx| view.read(cx).terminal_text(cx).unwrap_or_default());
    assert!(wait_for(cx, |cx| term(cx).lines().any(|l| l == "copy-2-me")), "{}", term(cx));
    let row = term(cx).lines().position(|l| l == "copy-2-me").unwrap();

    term_drag(cx, h, &view, row, (0, 8), Default::default());
    // Something else has been copied since.
    cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string("stale".into()));
    let copy = if cfg!(target_os = "macos") { "cmd-c" } else { "ctrl-shift-c" };
    cx.update_window(h, |_, window, cx| window.press(copy, cx)).unwrap();
    cx.run_until_parked();
    assert_eq!(clipboard(cx).as_deref(), Some("copy-2-me"), "{copy} copies the selection");
}

/// Edit → Copy (the standard `Copy` action) copies the terminal's selection too.
#[cfg(unix)]
#[gpui_kit::test]
async fn terminal_edit_menu_copy_copies_the_selection(cx: &mut TestAppContext) {
    let (h, view) = open_shell(cx, "term-copy-menu").await;
    term_run(cx, h, "echo copy-$((1+1))-me");
    let term = |cx: &mut TestAppContext| cx.update(|cx| view.read(cx).terminal_text(cx).unwrap_or_default());
    assert!(wait_for(cx, |cx| term(cx).lines().any(|l| l == "copy-2-me")), "{}", term(cx));
    let row = term(cx).lines().position(|l| l == "copy-2-me").unwrap();

    term_drag(cx, h, &view, row, (0, 8), Default::default());
    cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string("stale".into()));
    cx.update_window(h, |_, window, cx| window.dispatch_action(Box::new(gpui_kit::component::input::Copy), cx)).unwrap();
    cx.run_until_parked();
    assert_eq!(clipboard(cx).as_deref(), Some("copy-2-me"), "Edit → Copy copies the selection");
}

/// Edit → Paste (the standard `Paste` action) pastes into the terminal too.
#[cfg(unix)]
#[gpui_kit::test]
async fn terminal_edit_menu_paste_pastes(cx: &mut TestAppContext) {
    let (h, view) = open_shell(cx, "term-paste-menu").await;
    cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string("echo pasted-$((2+3))".into()));
    cx.update_window(h, |_, window, cx| window.dispatch_action(Box::new(gpui_kit::component::input::Paste), cx)).unwrap();
    cx.update_window(h, |_, window, cx| window.press("enter", cx)).unwrap();
    let term = |cx: &mut TestAppContext| cx.update(|cx| view.read(cx).terminal_text(cx).unwrap_or_default());
    assert!(wait_for(cx, |cx| term(cx).lines().any(|l| l == "pasted-5")), "{}", term(cx));
}

/// Programs that track the mouse (Claude Code, vim, htop) get plain drags;
/// ⇧-drag still selects for the terminal, and ⌘C copies that selection.
#[cfg(unix)]
#[gpui_kit::test]
async fn terminal_selects_with_shift_while_a_program_tracks_the_mouse(cx: &mut TestAppContext) {
    let (h, view) = open_shell(cx, "term-copy-mouse-mode").await;
    // Mouse tracking on (1000), SGR encoding (1006), as Claude Code asks.
    term_run(cx, h, r"printf '\033[?1000h\033[?1006h'; echo copy-$((1+1))-me");
    let term = |cx: &mut TestAppContext| cx.update(|cx| view.read(cx).terminal_text(cx).unwrap_or_default());
    assert!(wait_for(cx, |cx| term(cx).lines().any(|l| l == "copy-2-me")), "{}", term(cx));
    let row = term(cx).lines().position(|l| l == "copy-2-me").unwrap();

    cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string("stale".into()));
    let shift = gpui_kit::Modifiers { shift: true, ..Default::default() };
    term_drag(cx, h, &view, row, (0, 8), shift);
    assert_eq!(clipboard(cx).as_deref(), Some("copy-2-me"), "⇧-drag selects and copies even while the program tracks the mouse");

    cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string("stale".into()));
    let copy = if cfg!(target_os = "macos") { "cmd-c" } else { "ctrl-shift-c" };
    cx.update_window(h, |_, window, cx| window.press(copy, cx)).unwrap();
    cx.run_until_parked();
    assert_eq!(clipboard(cx).as_deref(), Some("copy-2-me"), "{copy} copies the ⇧-selection");
}

/// A program asking to copy through OSC 52 (what Claude Code, tmux and vim
/// do) fills the clipboard.
#[cfg(unix)]
#[gpui_kit::test]
async fn terminal_program_copies_through_osc52(cx: &mut TestAppContext) {
    let (h, _view) = open_shell(cx, "term-copy-osc52").await;
    cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string("stale".into()));
    // "hello" in base64.
    term_run(cx, h, r"printf '\033]52;c;aGVsbG8=\007'");
    assert!(wait_for(cx, |cx| clipboard(cx).as_deref() == Some("hello")), "{:?}", clipboard(cx));
}

/// A "shell" that logs each line the terminal sends it to `panel.log` in the
/// folder it runs in, and stays alive like an agent would.
#[cfg(unix)]
fn recording_shell(dir: &Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let shell = dir.join("record-lines");
    std::fs::write(&shell, "#!/bin/sh\nwhile read -r line; do printf '%s\\n' \"$line\" >> panel.log; done\n").unwrap();
    std::fs::set_permissions(&shell, std::fs::Permissions::from_mode(0o755)).unwrap();
    shell
}

/// A project window whose terminals run `recording_shell`, with the AI panel
/// left alone until the test asks for it.
#[cfg(unix)]
async fn open_ai_project(cx: &mut TestAppContext, name: &str) -> (AnyWindowHandle, Entity<Workspace>, PathBuf) {
    let dir = scratch(name);
    let project = dir.join("shop");
    std::fs::create_dir_all(&project).unwrap();
    let shell = recording_shell(&dir);
    // Claude Code in a terminal here (the native chat has its own tests).
    std::fs::create_dir_all(dir.join("data")).unwrap();
    std::fs::write(dir.join("data/settings.json"), r#"{"language_servers": false, "ai_panel_default_open": false, "ai_native": false}"#).unwrap();
    let (h, view) = open(cx, &dir.join("data"), vec![project.clone()]).await;
    cx.update(|cx| view.update(cx, |w, _| w.set_terminal_shell(Some(shell.to_string_lossy().into_owned()))));
    (h, view, project)
}

#[cfg(unix)]
fn panel_log(project: &Path) -> String {
    std::fs::read_to_string(project.join("panel.log")).unwrap_or_default()
}

/// With "ai_panel_default_open" on, opening a project shows the AI panel by
/// itself, on what was chosen last.
#[gpui_kit::test]
async fn ai_panel_opens_by_itself_in_a_project(cx: &mut TestAppContext) {
    let dir = scratch("ai-panel-default");
    let data = dir.join("data");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::write(data.join("settings.json"), r#"{"language_servers": false, "ai_panel_default_open": true, "ai_mode": "chat"}"#).unwrap();
    let project = dir.join("shop");
    std::fs::create_dir_all(&project).unwrap();
    let (_h, view) = open(cx, &data, vec![project]).await;
    cx.update(|cx| {
        assert!(view.read(cx).ai_panel_open(), "a project opens with the AI panel");
        assert_eq!(view.read(cx).ai_panel_mode(), "chat");
        assert_eq!(view.read(cx).ai_panel_agent_count(), 0, "the built-in chat starts no program");
    });
}

/// The way most people get to a project is the app starting with it already
/// open from last time, not choosing the folder: the panel opens then too.
#[gpui_kit::test]
async fn ai_panel_opens_when_the_last_project_comes_back(cx: &mut TestAppContext) {
    let dir = scratch("ai-panel-relaunch");
    let data = dir.join("data");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::write(data.join("settings.json"), r#"{"language_servers": false, "ai_panel_default_open": true, "ai_mode": "chat"}"#).unwrap();
    let project = dir.join("shop");
    std::fs::create_dir_all(&project).unwrap();
    let (_h, view) = open(cx, &data, vec![project.clone()]).await;
    cx.update(|cx| view.update(cx, |w, cx| w.persist_now(cx)));

    // "Restart": a fresh workspace on the same data directory, nothing asked for.
    let (_h, restored) = open(cx, &data, vec![]).await;
    cx.update(|cx| {
        assert_eq!(restored.read(cx).folder(), Some(mojipad_core::file::canonical(&project)));
        assert!(restored.read(cx).ai_panel_open(), "the project came back with the AI panel");
    });
}

/// Double-clicking a text file must not bring up an AI panel (or an agent):
/// Mojipad stays a light editor.
#[gpui_kit::test]
async fn ai_panel_stays_closed_for_a_lone_file(cx: &mut TestAppContext) {
    let dir = scratch("ai-panel-lone");
    let data = dir.join("data");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::write(data.join("settings.json"), r#"{"language_servers": false, "ai_panel_default_open": true, "ai_mode": "claude"}"#).unwrap();
    let file = dir.join("note.txt");
    std::fs::write(&file, "hello\n").unwrap();
    let (_h, view) = open(cx, &data, vec![file]).await;
    cx.update(|cx| {
        assert!(!view.read(cx).ai_panel_open());
        assert_eq!(view.read(cx).ai_panel_agent_count(), 0);
    });
}

/// Claude Code and Codex run in the panel; switching keeps both sessions.
#[cfg(unix)]
#[gpui_kit::test]
async fn ai_panel_switches_between_claude_code_and_codex(cx: &mut TestAppContext) {
    let (h, view, project) = open_ai_project(cx, "ai-panel-switch").await;
    cx.update(|cx| assert!(!view.read(cx).ai_panel_open(), "nothing opens it here"));

    // Claude Code: the project's last conversation continues.
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.set_ai_panel_mode("claude", window, cx))).unwrap();
    assert!(wait_for(cx, |_| panel_log(&project) == "claude --continue\n"), "{:?}", panel_log(&project));
    cx.update(|cx| {
        assert!(view.read(cx).ai_panel_open());
        assert_eq!(view.read(cx).ai_panel_mode(), "claude");
        assert_eq!(view.read(cx).ai_panel_agent_count(), 1);
    });

    // Codex next to it; Claude Code keeps running.
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.set_ai_panel_mode("codex", window, cx))).unwrap();
    assert!(wait_for(cx, |_| panel_log(&project) == "claude --continue\ncodex resume --last\n"), "{:?}", panel_log(&project));
    cx.update(|cx| assert_eq!(view.read(cx).ai_panel_agent_count(), 2));

    // Back to Claude Code, and to the built-in chat: nothing new starts.
    for id in ["claude", "chat", "claude"] {
        cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.set_ai_panel_mode(id, window, cx))).unwrap();
    }
    cx.run_until_parked();
    cx.update(|cx| {
        assert_eq!(view.read(cx).ai_panel_mode(), "claude");
        assert_eq!(view.read(cx).ai_panel_agent_count(), 2, "switching back reuses the sessions");
    });
    assert_eq!(panel_log(&project), "claude --continue\ncodex resume --last\n");
}

/// What is typed while the panel has the focus reaches the agent.
#[cfg(unix)]
#[gpui_kit::test]
async fn ai_panel_sends_typing_to_the_agent(cx: &mut TestAppContext) {
    let (h, view, project) = open_ai_project(cx, "ai-panel-typing").await;
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.set_ai_panel_mode("claude", window, cx))).unwrap();
    assert!(wait_for(cx, |_| panel_log(&project).starts_with("claude --continue\n")));
    cx.update_window(h, |_, window, cx| window.input("fix the failing test", cx)).unwrap();
    cx.update_window(h, |_, window, cx| window.press("enter", cx)).unwrap();
    assert!(wait_for(cx, |_| panel_log(&project) == "claude --continue\nfix the failing test\n"), "{:?}", panel_log(&project));
}

/// Restart ends the session and starts one that does not resume.
#[cfg(unix)]
#[gpui_kit::test]
async fn ai_panel_restart_starts_a_fresh_conversation(cx: &mut TestAppContext) {
    let (h, view, project) = open_ai_project(cx, "ai-panel-restart").await;
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.set_ai_panel_mode("claude", window, cx))).unwrap();
    assert!(wait_for(cx, |_| panel_log(&project) == "claude --continue\n"));
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.restart_ai_panel_agent("claude", window, cx))).unwrap();
    assert!(wait_for(cx, |_| panel_log(&project) == "claude --continue\nclaude\n"), "{:?}", panel_log(&project));
    cx.update(|cx| assert_eq!(view.read(cx).ai_panel_agent_count(), 1, "the old session is replaced"));
}

/// An agent that exits (`/exit`) leaves the panel ready to start it again.
#[cfg(unix)]
#[gpui_kit::test]
async fn ai_panel_forgets_an_agent_that_exited(cx: &mut TestAppContext) {
    use std::os::unix::fs::PermissionsExt;
    let dir = scratch("ai-panel-exit");
    let project = dir.join("shop");
    std::fs::create_dir_all(&project).unwrap();
    let shell = dir.join("one-line");
    std::fs::write(&shell, "#!/bin/sh\nread -r line\nprintf '%s\\n' \"$line\" >> panel.log\n").unwrap();
    std::fs::set_permissions(&shell, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::create_dir_all(dir.join("data")).unwrap();
    std::fs::write(dir.join("data/settings.json"), r#"{"language_servers": false, "ai_panel_default_open": false, "ai_native": false}"#).unwrap();
    let (h, view) = open(cx, &dir.join("data"), vec![project.clone()]).await;
    cx.update(|cx| view.update(cx, |w, _| w.set_terminal_shell(Some(shell.to_string_lossy().into_owned()))));
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.set_ai_panel_mode("codex", window, cx))).unwrap();
    assert!(wait_for(cx, |_| panel_log(&project) == "codex resume --last\n"));
    assert!(wait_for(cx, |cx| cx.update(|cx| view.read(cx).ai_panel_agent_count()) == 0), "the ended session is dropped");
    cx.update(|cx| assert!(view.read(cx).ai_panel_open(), "the panel stays, offering to start again"));
}

/// A `claude` that speaks stream-json: it answers the requests Mojipad makes
/// and records what it is told to change.
#[cfg(unix)]
const FAKE_CLAUDE: &str = r#"#!/bin/sh
printf '%s\n' "$@" > args.txt
printf '%s' "$CLAUDE_CODE_ENTRYPOINT" > entrypoint.txt
echo '{"type":"system","subtype":"init","session_id":"s1","model":"claude-fake","slash_commands":["compact","review"],"terminal_slash_commands":["doctor"]}'
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"request_id":"\([^"]*\)".*/\1/p')
  case "$line" in *'"type":"user"'*) printf '%s\n' "$line" >> messages.log ;; esac
  case "$line" in
    *'"initialize"'*)
      echo '{"type":"control_response","response":{"subtype":"success","request_id":"'"$id"'","response":{"commands":[{"name":"compact","description":"Free up context","argumentHint":"<how>"},{"name":"context","description":"Show context usage","argumentHint":""},{"name":"model","description":"Set the model","argumentHint":"<model>"},{"name":"effort","description":"Set the effort","argumentHint":"<level>"},{"name":"doctor","description":"Check health","argumentHint":""},{"name":"review","description":"Review code","argumentHint":""}]}}}' ;;
    *'"list_models"'*)
      echo '{"type":"control_response","response":{"subtype":"success","request_id":"'"$id"'","response":{"models":[{"value":"sonnet","displayName":"Sonnet","description":"Efficient","supportedEffortLevels":["low","high"]},{"value":"haiku","displayName":"Haiku","description":"Fast"}]}}}' ;;
    *'"get_usage"'*)
      echo '{"type":"control_response","response":{"subtype":"success","request_id":"'"$id"'","response":{"subscription_type":"max","rate_limits":{"seven_day":{"utilization":98,"resets_at":"2099-01-01T00:00:00Z"}}}}}' ;;
    *'"apply_flag_settings"'*)
      printf '%s\n' "$line" >> settings.log
      printf '%s\n' "$line" | sed -n 's/.*"effortLevel":"\([a-z]*\)".*/\1/p' > effort.txt ;;
    *'"set_model"'*|*'"set_permission_mode"'*)
      printf '%s\n' "$line" >> settings.log ;;
    *'"get_settings"'*)
      e=$(cat effort.txt 2>/dev/null); e=${e:-xhigh}
      echo '{"type":"control_response","response":{"subtype":"success","request_id":"'"$id"'","response":{"applied":{"effort":"'"$e"'","model":"claude-fake"}}}}' ;;
    *'/effort '*)
      printf '%s\n' "$line" | sed -n 's|.*/effort \([a-z]*\).*|\1|p' > effort.txt
      echo '{"type":"assistant","parent_tool_use_id":null,"message":{"content":[{"type":"text","text":"Set effort level (this session only)"}]}}'
      echo '{"type":"result","subtype":"success","is_error":false,"result":"ok","session_id":"s1"}' ;;
    *'"interrupt"'*)
      echo '{"type":"result","subtype":"error_during_execution","is_error":true,"result":"","session_id":"s1"}' ;;
    *'"control_response"'*)
      printf '%s\n' "$line" >> responses.log
      echo '{"type":"user","parent_tool_use_id":null,"message":{"content":[{"type":"tool_result","tool_use_id":"t1","content":"a.txt"}]}}'
      echo '{"type":"stream_event","parent_tool_use_id":null,"event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"It lists a.txt."}}}'
      echo '{"type":"result","subtype":"success","is_error":false,"result":"ok","session_id":"s1"}' ;;
    *'run ls'*)
      echo '{"type":"stream_event","parent_tool_use_id":null,"event":{"type":"content_block_delta","delta":{"type":"thinking_delta","thinking":"hm"}}}'
      echo '{"type":"assistant","parent_tool_use_id":null,"message":{"content":[{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"ls","description":"List files"}}]}}'
      echo '{"type":"control_request","request_id":"r1","request":{"subtype":"can_use_tool","tool_name":"Bash","input":{"command":"ls","description":"List files"}}}' ;;
    *'ask me'*)
      echo '{"type":"control_request","request_id":"q1","request":{"subtype":"can_use_tool","tool_name":"AskUserQuestion","input":{"questions":[{"question":"Which color?","header":"Color","multiSelect":false,"options":[{"label":"Red","description":"warm"},{"label":"Blue","description":"cool"}]}]}}}' ;;
    *'ask myself'*)
      echo '{"type":"control_request","request_id":"q3","request":{"subtype":"can_use_tool","tool_name":"AskUserQuestion","input":{"questions":[{"question":"Which name?","header":"Name","multiSelect":false,"options":[{"label":"A","description":"","preview":"sample A"},{"label":"B","description":""}]}]}}}' ;;
    *'ask two'*)
      echo '{"type":"control_request","request_id":"q2","request":{"subtype":"can_use_tool","tool_name":"AskUserQuestion","input":{"questions":[{"question":"Which size?","header":"Size","multiSelect":false,"options":[{"label":"S","description":""},{"label":"L","description":""}]},{"question":"Which extras?","header":"Extras","multiSelect":true,"options":[{"label":"Tax","description":""},{"label":"Gift","description":""},{"label":"Rush","description":""}]}]}}}' ;;
    *'make a plan'*)
      echo '{"type":"control_request","request_id":"p1","request":{"subtype":"can_use_tool","tool_name":"ExitPlanMode","input":{"plan":"1. Do the thing"}}}' ;;
    *'crash once'*)
      if [ -e crashed ]; then
        echo '{"type":"stream_event","parent_tool_use_id":null,"event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"back again"}}}'
        echo '{"type":"result","subtype":"success","is_error":false,"result":"ok","session_id":"s1"}'
      else
        : > crashed
        exit 1
      fi ;;
    *'fail once'*)
      if [ -e failed ]; then
        echo '{"type":"stream_event","parent_tool_use_id":null,"event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"second time lucky"}}}'
        echo '{"type":"result","subtype":"success","is_error":false,"result":"ok","session_id":"s1"}'
      else
        : > failed
        echo '{"type":"system","subtype":"api_retry","attempt":1,"max_retries":3,"retry_delay_ms":2000,"error_status":529,"error":"overloaded"}'
        echo '{"type":"result","subtype":"error_during_execution","is_error":true,"result":"Overloaded","session_id":"s1"}'
      fi ;;
    *'wait forever'*) ;;
    *'"type":"user"'*)
      echo '{"type":"stream_event","parent_tool_use_id":null,"event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"hello back"}}}'
      echo '{"type":"result","subtype":"success","is_error":false,"result":"ok","session_id":"s1"}' ;;
  esac
done
"#;

/// A project window whose Claude Code is `FAKE_CLAUDE`, panel closed until asked.
#[cfg(unix)]
async fn open_native_project(cx: &mut TestAppContext, name: &str) -> (AnyWindowHandle, Entity<Workspace>, PathBuf) {
    let dir = scratch(name);
    let project = dir.join("shop");
    std::fs::create_dir_all(&project).unwrap();
    open_native_project_in(cx, dir, project).await
}

/// The same, in a scratch folder and project the test has prepared.
#[cfg(unix)]
async fn open_native_project_in(cx: &mut TestAppContext, dir: PathBuf, project: PathBuf) -> (AnyWindowHandle, Entity<Workspace>, PathBuf) {
    use std::os::unix::fs::PermissionsExt;
    // A real program on its own threads wakes the chat: not the deterministic
    // kind of test the scheduler checks for by default.
    cx.executor().allow_parking();
    let claude = dir.join("fake-claude");
    std::fs::write(&claude, FAKE_CLAUDE).unwrap();
    std::fs::set_permissions(&claude, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::create_dir_all(dir.join("data")).unwrap();
    std::fs::write(
        dir.join("data/settings.json"),
        // Claude Code's files are in the scratch folder, not the real ~/.claude.
        format!(
            r#"{{"language_servers": false, "ai_panel_default_open": false, "ai_native": true, "claude_command": "{}", "claude_config_dir": "{}"}}"#,
            claude.display(),
            dir.join("claude-config").display()
        ),
    )
    .unwrap();
    let (h, view) = open(cx, &dir.join("data"), vec![project.clone()]).await;
    (h, view, project)
}

/// Claude Code in the panel as a conversation: replies, tools and their cards,
/// permission questions, stop, the models and the limits.
#[cfg(unix)]
#[gpui_kit::test]
async fn native_claude_chat_converses_asks_and_obeys(cx: &mut TestAppContext) {
    let (h, view, project) = open_native_project(cx, "native-claude").await;
    let entries = |cx: &mut TestAppContext| cx.update(|cx| view.read(cx).native_entries());
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.set_ai_panel_mode("claude", window, cx))).unwrap();

    // It starts in the project (a new conversation: there is none to continue); the models and the limits come in.
    assert!(wait_for(cx, |cx| cx.update(|cx| view.read(cx).native_model_names()) == ["Sonnet", "Haiku"]), "the models are listed");
    let args = std::fs::read_to_string(project.join("args.txt")).unwrap();
    assert!(args.contains("--permission-prompt-tool=stdio") && !args.contains("--resume") && !args.contains("--continue"), "{args}");
    // Under its own name, not `sdk-cli`: the terminal's /resume lists conversations started this way.
    assert_eq!(std::fs::read_to_string(project.join("entrypoint.txt")).unwrap(), "mojipad");
    assert!(args.contains("--allow-dangerously-skip-permissions") && !args.lines().any(|l| l == "--dangerously-skip-permissions"), "Full Access is allowed, not on: {args}");
    assert!(wait_for(cx, |cx| cx.update(|cx| view.read(cx).native_limits()) == [("seven_day".to_string(), 98)]));
    assert_eq!(cx.update(|cx| view.read(cx).native_warning()).as_deref(), Some("seven_day"), "98% of the weekly limit is a warning");

    // An ordinary turn. Enter in the box sends it.
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.native_draft("hello", window, cx))).unwrap();
    cx.update_window(h, |_, window, cx| window.press("enter", cx)).unwrap();
    assert!(wait_for(cx, |cx| entries(cx) == ["you: hello", "agent: hello back"] && !cx.update(|cx| view.read(cx).native_busy())), "{:?}", entries(cx));

    // A tool that needs permission: it thinks, uses the tool, and waits for yes or no.
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.native_draft("please run ls", window, cx))).unwrap();
    cx.update_window(h, |_, window, cx| window.press("enter", cx)).unwrap();
    assert!(wait_for(cx, |cx| entries(cx).last().is_some_and(|e| e == "ask: Bash None")), "{:?}", entries(cx));
    let now = entries(cx);
    assert_eq!(&now[2..], ["you: please run ls", "thought: true", "tool: Bash Running", "ask: Bash None"]);
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.native_answer_for_test(true, window, cx))).unwrap();
    assert!(wait_for(cx, |cx| entries(cx).last().is_some_and(|e| e == "agent: It lists a.txt.")), "{:?}", entries(cx));
    let now = entries(cx);
    assert!(now.contains(&"ask: Bash Some(true)".to_string()) && now.contains(&"tool: Bash Done".to_string()), "{now:?}");

    // The model and the permission mode change in the running session.
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.native_set_model_for_test("haiku", window, cx))).unwrap();
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.native_set_mode_for_test("acceptEdits", window, cx))).unwrap();
    assert!(wait_for(cx, |_| std::fs::read_to_string(project.join("settings.log")).is_ok_and(|l| l.contains(r#""model":"haiku""#) && l.contains(r#""mode":"acceptEdits""#))));
    assert_eq!(cx.update(|cx| view.read(cx).native_model_label()), "Haiku");

    // Full Access is in the menu but asks first: choosing it changes nothing until confirmed.
    use gpui_kit::component::WindowExt as _;
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.native_choose_mode_for_test("full-access", window, cx))).unwrap();
    assert_eq!(cx.update(|cx| view.read(cx).native_mode()), "acceptEdits");
    assert!(cx.update_window(h, |_, window, cx| window.has_active_dialog(cx)).unwrap(), "the confirmation is showing");
    cx.update_window(h, |_, window, cx| window.close_dialog(cx)).unwrap();
    assert_eq!(cx.update(|cx| view.read(cx).native_mode()), "acceptEdits", "cancelled");
    // Confirmed: Claude Code is told, with no restart.
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.native_set_mode_for_test("full-access", window, cx))).unwrap();
    assert!(wait_for(cx, |_| std::fs::read_to_string(project.join("settings.log")).is_ok_and(|l| l.contains(r#""mode":"bypassPermissions""#))));
    assert_eq!(cx.update(|cx| view.read(cx).native_mode()), "full-access");

    // Stopping a turn that does not end by itself.
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.native_draft("wait forever", window, cx))).unwrap();
    cx.update_window(h, |_, window, cx| window.press("enter", cx)).unwrap();
    assert!(wait_for(cx, |cx| cx.update(|cx| view.read(cx).native_busy())));
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.native_stop_for_test(window, cx))).unwrap();
    assert!(wait_for(cx, |cx| !cx.update(|cx| view.read(cx).native_busy())), "the turn ended");
    assert!(entries(cx).last().is_some_and(|e| e.starts_with("note:")), "a stop is a note, not an error: {:?}", entries(cx));
    // Esc in the box stops it too.
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.native_draft("wait forever", window, cx))).unwrap();
    cx.update_window(h, |_, window, cx| window.press("enter", cx)).unwrap();
    assert!(wait_for(cx, |cx| cx.update(|cx| view.read(cx).native_busy())));
    cx.update_window(h, |_, window, cx| window.press("escape", cx)).unwrap();
    assert!(wait_for(cx, |cx| !cx.update(|cx| view.read(cx).native_busy())), "Esc ended the turn");
    let _ = std::fs::remove_dir_all(project.parent().unwrap());
}

/// The panel continues the project's last conversation and shows what was said
/// in it; the history menu lists only this project's conversations and switches.
#[cfg(unix)]
#[gpui_kit::test]
async fn native_claude_chat_shows_the_projects_history(cx: &mut TestAppContext) {
    use mojipad_core::claude_history::encode_folder;
    let dir = scratch("native-claude-history");
    let project = dir.join("shop");
    let elsewhere = dir.join("blog");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::create_dir_all(&elsewhere).unwrap();
    // Claude Code's transcripts: two conversations of this project, one of another.
    let config = dir.join("claude-config");
    let write = |cwd: &Path, id: &str, lines: &[serde_json::Value]| {
        let d = config.join("projects").join(encode_folder(&mojipad_core::file::canonical(cwd)));
        std::fs::create_dir_all(&d).unwrap();
        let text: Vec<String> = lines.iter().map(|l| l.to_string()).collect();
        std::fs::write(d.join(format!("{id}.jsonl")), text.join("\n") + "\n").unwrap();
    };
    let ask = |t: &str| serde_json::json!({"type":"user","message":{"role":"user","content":t}});
    let say = |t: &str| serde_json::json!({"type":"assistant","message":{"role":"assistant","content":[{"type":"text","text":t}]}});
    write(&project, "older", &[ask("How do I build this?"), say("Run cargo build.")]);
    std::thread::sleep(std::time::Duration::from_millis(1100));
    write(&project, "latest", &[
        ask("Explain main.rs"),
        serde_json::json!({"type":"assistant","message":{"role":"assistant","content":[{"type":"tool_use","id":"t9","name":"Read","input":{"file_path":"/p/main.rs"}}]}}),
        serde_json::json!({"type":"user","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"t9","content":"fn main() {}"}]}}),
        say("It starts the app."),
    ]);
    write(&elsewhere, "not-ours", &[ask("A question about the blog")]);

    let (h, view, project) = open_native_project_in(cx, dir.clone(), project).await;
    let entries = |cx: &mut TestAppContext| cx.update(|cx| view.read(cx).native_entries());
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.set_ai_panel_mode("claude", window, cx))).unwrap();

    // The latest conversation is continued, and its messages are on screen.
    assert!(wait_for(cx, |cx| entries(cx) == ["you: Explain main.rs", "tool: Read Done", "agent: It starts the app."]), "{:?}", entries(cx));
    assert!(wait_for(cx, |_| std::fs::read_to_string(project.join("args.txt")).is_ok_and(|a| a.lines().any(|l| l == "--resume") && a.lines().any(|l| l == "latest"))), "it resumes that one");
    assert_eq!(cx.update(|cx| view.read(cx).native_current()).as_deref(), Some("latest"));
    // Only this project's conversations are listed, newest first.
    let ids = |cx: &mut TestAppContext| cx.update(|cx| view.read(cx).native_conversations().into_iter().map(|(id, _)| id).collect::<Vec<_>>());
    assert!(wait_for(cx, |cx| ids(cx) == ["latest", "older"]), "{:?}", ids(cx));
    assert_eq!(cx.update(|cx| view.read(cx).native_conversations())[0].1, "Explain main.rs");

    // Choosing the older one shows it instead and resumes it.
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.native_open_conversation_for_test("older", window, cx))).unwrap();
    assert!(wait_for(cx, |cx| entries(cx) == ["you: How do I build this?", "agent: Run cargo build."]), "{:?}", entries(cx));
    assert!(wait_for(cx, |_| std::fs::read_to_string(project.join("args.txt")).is_ok_and(|a| a.lines().any(|l| l == "older"))));
    assert_eq!(cx.update(|cx| view.read(cx).native_current()).as_deref(), Some("older"));

    // The effort level in force is shown, and choosing another changes it in the
    // running session: no restart, and the conversation stays as it is.
    assert!(wait_for(cx, |cx| cx.update(|cx| view.read(cx).native_efforts()) == ["low", "high"]));
    assert!(wait_for(cx, |cx| cx.update(|cx| view.read(cx).native_effort()).as_deref() == Some("xhigh")), "what the agent reports");
    let starts = std::fs::read_to_string(project.join("args.txt")).unwrap();
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.native_set_effort_for_test("high", window, cx))).unwrap();
    assert!(wait_for(cx, |_| std::fs::read_to_string(project.join("settings.log")).is_ok_and(|l| l.contains(r#""effortLevel":"high""#))), "Claude Code is told");
    // An answer to an earlier question about the level may still be on its way; the last one is the truth.
    assert!(wait_for(cx, |cx| cx.update(|cx| view.read(cx).native_effort()).as_deref() == Some("high")));
    assert_eq!(std::fs::read_to_string(project.join("args.txt")).unwrap(), starts, "it was not restarted");
    assert_eq!(entries(cx), ["you: How do I build this?", "agent: Run cargo build."]);
    // Typing /effort in the box works as in the terminal, and the chip follows.
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.native_draft("/effort low", window, cx))).unwrap();
    cx.update_window(h, |_, window, cx| window.press("enter", cx)).unwrap();
    assert!(wait_for(cx, |cx| cx.update(|cx| view.read(cx).native_effort()).as_deref() == Some("low") && !cx.update(|cx| view.read(cx).native_busy())), "{:?}", cx.update(|cx| view.read(cx).native_effort()));

    // New: nothing is continued.
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.ensure_native_for_test(true, window, cx))).unwrap();
    assert!(wait_for(cx, |_| std::fs::read_to_string(project.join("args.txt")).is_ok_and(|a| !a.contains("--resume"))));
    assert!(entries(cx).is_empty(), "{:?}", entries(cx));
    let _ = std::fs::remove_dir_all(&dir);
}

/// A `codex app-server` that answers like the real one (canned replies, and it
/// records what it is sent in `received.log`).
#[cfg(unix)]
const FAKE_CODEX: &str = r#"printf '%s\n' "$@" > args.txt
note() { printf '%s\n' "{\"method\":\"$1\",\"params\":$2}"; }
item() { note "$1" '{"threadId":"th-5","turnId":"turn-1","item":'"$2"'}'; }
finish() { note turn/completed '{"threadId":"th-5","turn":{"id":"turn-1","items":[],"status":"'"$1"'","error":null}}'; }
while IFS= read -r line; do
  printf '%s\n' "$line" >> received.log
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  tid=$(printf '%s' "$line" | sed -n 's/.*"threadId":"\([^"]*\)".*/\1/p')
  case "$line" in
    *'"method":"initialize"'*)
      printf '%s\n' '{"id":'"$id"',"result":{"userAgent":"fake","codexHome":"/h","platformFamily":"unix","platformOs":"linux"}}' ;;
    *'"method":"thread/start"'*)
      printf '%s\n' '{"id":'"$id"',"result":{"thread":{"id":"th-5","turns":[]},"model":"fake-model"}}' ;;
    *'"method":"thread/resume"'*)
      printf '%s\n' '{"id":'"$id"',"result":{"thread":{"id":"'"$tid"'","turns":[{"id":"t0","status":"completed","items":[{"type":"userMessage","id":"u1","content":[{"type":"text","text":"earlier question","text_elements":[]}]},{"type":"agentMessage","id":"a1","text":"earlier answer"}]}]},"model":"fake-model"}}' ;;
    *'"method":"thread/list"'*)
      printf '%s\n' '{"id":'"$id"',"result":{"data":[{"id":"th-5","name":null,"preview":"first question","updatedAt":1700000000}],"nextCursor":null}}' ;;
    *'"method":"model/list"'*)
      printf '%s\n' '{"id":'"$id"',"result":{"data":[{"id":"fake-model","model":"fake-model","displayName":"Fake","description":"A fake","hidden":false,"supportedReasoningEfforts":[{"reasoningEffort":"low"},{"reasoningEffort":"high"}]}],"nextCursor":null}}' ;;
    *'"method":"account/rateLimits/read"'*)
      printf '%s\n' '{"id":'"$id"',"result":{"rateLimits":{"primary":{"usedPercent":42,"windowDurationMins":300,"resetsAt":3600},"secondary":null,"planType":"pro"}}}' ;;
    *'"method":"turn/start"'*)
      printf '%s\n' '{"id":'"$id"',"result":{"turn":{"id":"turn-1","items":[],"status":"inProgress"}}}'
      note turn/started '{"threadId":"th-5","turn":{"id":"turn-1","items":[],"status":"inProgress"}}'
      case "$line" in
        *'say hello'*)
          item item/started '{"type":"agentMessage","id":"m1","text":"","phase":"final_answer"}'
          note item/agentMessage/delta '{"threadId":"th-5","turnId":"turn-1","itemId":"m1","delta":"hel"}'
          note item/agentMessage/delta '{"threadId":"th-5","turnId":"turn-1","itemId":"m1","delta":"lo"}'
          item item/completed '{"type":"agentMessage","id":"m1","text":"hello","phase":"final_answer"}'
          finish completed ;;
        *'run ls'*)
          echo ls > scenario.txt
          item item/started '{"type":"commandExecution","id":"c1","command":"/bin/sh -lc \u0027ls\u0027","cwd":"/w","status":"inProgress","commandActions":[],"aggregatedOutput":null,"exitCode":null}'
          printf '%s\n' '{"method":"item/commandExecution/requestApproval","id":0,"params":{"threadId":"th-5","turnId":"turn-1","itemId":"c1","startedAtMs":1,"command":"/bin/sh -lc \u0027ls\u0027","cwd":"/w","reason":"outside the sandbox"}}' ;;
        *'run rm'*)
          echo ls > scenario.txt
          item item/started '{"type":"commandExecution","id":"c1","command":"rm x","cwd":"/w","status":"inProgress","commandActions":[],"aggregatedOutput":null,"exitCode":null}'
          printf '%s\n' '{"method":"item/commandExecution/requestApproval","id":"req-2","params":{"threadId":"th-5","turnId":"turn-1","itemId":"c1","startedAtMs":1,"command":"rm x"}}' ;;
        *'write a.txt'*)
          echo patch > scenario.txt
          item item/started '{"type":"fileChange","id":"f1","status":"inProgress","changes":[{"path":"/w/a.txt","kind":{"type":"add"},"diff":"hi\n"}]}'
          printf '%s\n' '{"method":"item/fileChange/requestApproval","id":7,"params":{"threadId":"th-5","turnId":"turn-1","itemId":"f1","startedAtMs":1,"reason":null,"grantRoot":null}}' ;;
        *'wait forever'*) ;;
        *) finish completed ;;
      esac ;;
    *'"decision":"accept"'*|*'"decision":"decline"'*)
      case "$line" in *'"accept"'*) yes=1 ;; *) yes=0 ;; esac
      if [ "$(cat scenario.txt)" = patch ]; then
        if [ $yes = 1 ]; then st=completed; else st=declined; fi
        item item/completed '{"type":"fileChange","id":"f1","status":"'"$st"'","changes":[{"path":"/w/a.txt","kind":{"type":"add"},"diff":"hi\n"}]}'
      elif [ $yes = 1 ]; then
        item item/completed '{"type":"commandExecution","id":"c1","command":"ls","status":"completed","aggregatedOutput":"files\n","exitCode":0,"commandActions":[]}'
      else
        item item/completed '{"type":"commandExecution","id":"c1","command":"rm x","status":"declined","aggregatedOutput":null,"exitCode":null,"commandActions":[]}'
      fi
      finish completed ;;
    *'"method":"turn/interrupt"'*)
      printf '%s\n' '{"id":'"$id"',"result":{}}'
      finish interrupted ;;
  esac
done
"#;

/// Codex in the panel as a conversation, through the same chat as Claude Code:
/// its own history, replies, a command that asks, a file change that is refused,
/// its models and limits, and a mode that reaches the next turn.
#[cfg(unix)]
#[gpui_kit::test]
async fn native_codex_chat_converses_asks_and_obeys(cx: &mut TestAppContext) {
    use std::os::unix::fs::PermissionsExt;
    cx.executor().allow_parking();
    let dir = scratch("native-codex");
    let project = dir.join("shop");
    std::fs::create_dir_all(&project).unwrap();
    let codex = dir.join("fake-codex");
    std::fs::write(&codex, format!("#!/bin/sh\n{FAKE_CODEX}")).unwrap();
    std::fs::set_permissions(&codex, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::create_dir_all(dir.join("data")).unwrap();
    std::fs::write(
        dir.join("data/settings.json"),
        format!(r#"{{"language_servers": false, "ai_panel_default_open": false, "ai_native": true, "codex_command": "{}"}}"#, codex.display()),
    )
    .unwrap();
    let (h, view) = open(cx, &dir.join("data"), vec![project.clone()]).await;
    let entries = |cx: &mut TestAppContext| cx.update(|cx| view.read(cx).native_entries());
    let idle = |cx: &mut TestAppContext| !cx.update(|cx| view.read(cx).native_busy());
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.set_ai_panel_mode("codex", window, cx))).unwrap();

    // It continues the project's latest conversation: what was said in it is shown,
    // and the models, the limits and the history menu come from Codex itself.
    assert!(wait_for(cx, |cx| entries(cx) == ["you: earlier question", "agent: earlier answer"]), "{:?}", entries(cx));
    assert!(wait_for(cx, |cx| cx.update(|cx| view.read(cx).native_model_names()) == ["Fake"]));
    assert!(wait_for(cx, |cx| cx.update(|cx| view.read(cx).native_limits()) == [("five_hour".to_string(), 42)]));
    assert!(wait_for(cx, |cx| cx.update(|cx| view.read(cx).native_conversations()) == [("th-5".to_string(), "first question".to_string())]));
    assert_eq!(cx.update(|cx| view.read(cx).native_efforts()), ["low", "high"]);
    assert_eq!(cx.update(|cx| view.read(cx).native_mode()), "default");

    // An ordinary turn.
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.native_draft("say hello", window, cx))).unwrap();
    cx.update_window(h, |_, window, cx| window.press("enter", cx)).unwrap();
    assert!(wait_for(cx, |cx| entries(cx).last().is_some_and(|e| e == "agent: hello") && idle(cx)), "{:?}", entries(cx));

    // A command that asks: allowed, it runs and its output is shown.
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.native_draft("run ls", window, cx))).unwrap();
    cx.update_window(h, |_, window, cx| window.press("enter", cx)).unwrap();
    assert!(wait_for(cx, |cx| entries(cx).last().is_some_and(|e| e == "ask: Bash None")), "{:?}", entries(cx));
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.native_answer_for_test(true, window, cx))).unwrap();
    assert!(wait_for(cx, |cx| entries(cx).contains(&"tool: Bash Done".to_string()) && idle(cx)), "{:?}", entries(cx));

    // A file change that asks: refused.
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.native_draft("write a.txt", window, cx))).unwrap();
    cx.update_window(h, |_, window, cx| window.press("enter", cx)).unwrap();
    assert!(wait_for(cx, |cx| entries(cx).last().is_some_and(|e| e == "ask: Patch None")), "{:?}", entries(cx));
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.native_answer_for_test(false, window, cx))).unwrap();
    assert!(wait_for(cx, |cx| entries(cx).iter().any(|e| e == "ask: Patch Some(false)") && idle(cx)), "{:?}", entries(cx));

    // A mode and an effort level reach the next turn.
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.native_set_mode_for_test("read-only", window, cx))).unwrap();
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.native_set_effort_for_test("high", window, cx))).unwrap();
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.native_draft("say hello", window, cx))).unwrap();
    cx.update_window(h, |_, window, cx| window.press("enter", cx)).unwrap();
    assert!(wait_for(cx, |_| std::fs::read_to_string(project.join("received.log")).is_ok_and(|l| l.lines().rfind(|l| l.contains("turn/start")).is_some_and(|l| l.contains("readOnly") && l.contains(r#""effort":"high""#)))));

    // Full Access asks first, as for Claude Code.
    use gpui_kit::component::WindowExt as _;
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.native_choose_mode_for_test("full-access", window, cx))).unwrap();
    assert_eq!(cx.update(|cx| view.read(cx).native_mode()), "read-only");
    assert!(cx.update_window(h, |_, window, cx| window.has_active_dialog(cx)).unwrap());
    cx.update_window(h, |_, window, cx| window.close_dialog(cx)).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

/// The agent's questions are answered in the chat: a lone single-choice question
/// at one click, several with Submit; a plan is approved or sent back.
#[cfg(unix)]
#[gpui_kit::test]
async fn native_claude_chat_answers_questions_and_plans(cx: &mut TestAppContext) {
    let (h, view, project) = open_native_project(cx, "native-claude-questions").await;
    let entries = |cx: &mut TestAppContext| cx.update(|cx| view.read(cx).native_entries());
    let responses = || std::fs::read_to_string(project.join("responses.log")).unwrap_or_default();
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.set_ai_panel_mode("claude", window, cx))).unwrap();
    let say = |cx: &mut TestAppContext, text: &str| {
        cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.native_draft(text, window, cx))).unwrap();
        cx.update_window(h, |_, window, cx| window.press("enter", cx)).unwrap();
    };

    // One question, one choice: clicking an option answers it.
    say(cx, "ask me");
    assert!(wait_for(cx, |cx| entries(cx).last().is_some_and(|e| e == "ask: AskUserQuestion None")), "{:?}", entries(cx));
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.native_pick_for_test(0, 1, window, cx))).unwrap();
    assert!(wait_for(cx, |_| responses().contains(r#""answers":{"Which color?":"Blue"}"#) && responses().contains(r#""behavior":"allow""#)), "{}", responses());
    assert!(wait_for(cx, |cx| !cx.update(|cx| view.read(cx).native_busy())));
    assert_eq!(entries(cx).iter().filter(|e| *e == "ask: AskUserQuestion Some(true)").count(), 1);

    // Two questions, one of them multiple choice: answers wait for Submit, which waits for every question.
    say(cx, "ask two");
    assert!(wait_for(cx, |cx| entries(cx).last().is_some_and(|e| e == "ask: AskUserQuestion None")), "{:?}", entries(cx));
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.native_pick_for_test(0, 0, window, cx))).unwrap();
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.native_submit_for_test(window, cx))).unwrap();
    assert!(!responses().contains("Which size?"), "not answered while a question has no choice");
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.native_pick_for_test(1, 0, window, cx))).unwrap();
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.native_pick_for_test(1, 2, window, cx))).unwrap();
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.native_submit_for_test(window, cx))).unwrap();
    assert!(wait_for(cx, |_| responses().contains(r#""Which extras?":"Tax, Rush""#) && responses().contains(r#""Which size?":"S""#)), "{}", responses());
    assert!(wait_for(cx, |cx| !cx.update(|cx| view.read(cx).native_busy())));

    // "Answer myself": the question is set aside, and the agent is told to wait for the box.
    say(cx, "ask myself");
    assert!(wait_for(cx, |cx| entries(cx).last().is_some_and(|e| e == "ask: AskUserQuestion None")), "{:?}", entries(cx));
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.native_reply_in_chat_for_test(window, cx))).unwrap();
    assert!(wait_for(cx, |_| responses().contains(r#""request_id":"q3""#) && responses().lines().any(|l| l.contains(r#""request_id":"q3""#) && l.contains(r#""behavior":"deny""#))), "{}", responses());
    assert_eq!(entries(cx).iter().filter(|e| *e == "ask: AskUserQuestion Some(false)").count(), 1);
    assert!(wait_for(cx, |cx| !cx.update(|cx| view.read(cx).native_busy())));

    // A plan: approved, and the chat goes on in the mode chosen with it.
    say(cx, "make a plan");
    assert!(wait_for(cx, |cx| entries(cx).last().is_some_and(|e| e == "ask: ExitPlanMode None")), "{:?}", entries(cx));
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.native_approve_plan_for_test("acceptEdits", window, cx))).unwrap();
    assert!(wait_for(cx, |_| responses().contains(r#""request_id":"p1""#) && responses().contains(r#""behavior":"allow""#)), "{}", responses());
    assert_eq!(cx.update(|cx| view.read(cx).native_mode()), "acceptEdits");
    assert!(wait_for(cx, |_| std::fs::read_to_string(project.join("settings.log")).is_ok_and(|l| l.contains(r#""mode":"acceptEdits""#))));
    assert!(wait_for(cx, |cx| !cx.update(|cx| view.read(cx).native_busy())));

    // A plan sent back: the agent is told to keep working on it.
    say(cx, "make a plan");
    assert!(wait_for(cx, |cx| entries(cx).last().is_some_and(|e| e == "ask: ExitPlanMode None")), "{:?}", entries(cx));
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.native_answer_for_test(false, window, cx))).unwrap();
    assert!(wait_for(cx, |_| responses().contains("keep refining the plan") || responses().contains("继续完善")), "{}", responses());
    let _ = std::fs::remove_dir_all(project.parent().unwrap());
}

/// What typing in the box does: `/` lists the commands with what they do, `@` the
/// project's files, commands with a screen in a terminal get a list here, and a
/// pasted picture goes with the message.
#[cfg(unix)]
#[gpui_kit::test]
async fn native_claude_chat_box_menus_commands_and_pictures(cx: &mut TestAppContext) {
    let dir = scratch("native-claude-box");
    let project = dir.join("shop");
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::write(project.join("src/main.rs"), "fn main() {}\n").unwrap();
    std::fs::write(project.join("README.md"), "# shop\n").unwrap();
    let (h, view, project) = open_native_project_in(cx, dir.clone(), project).await;
    let entries = |cx: &mut TestAppContext| cx.update(|cx| view.read(cx).native_entries());
    let value = |cx: &mut TestAppContext| cx.update(|cx| view.read(cx).native_input_value(cx));
    let menu = |cx: &mut TestAppContext| cx.update(|cx| view.read(cx).native_menu(cx));
    let messages = || std::fs::read_to_string(project.join("messages.log")).unwrap_or_default();
    let key = |cx: &mut TestAppContext, k: &str| cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.native_menu_key_for_test(k, window, cx))).unwrap();
    let draft = |cx: &mut TestAppContext, t: &str| cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.native_draft(t, window, cx))).unwrap();
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.set_ai_panel_mode("claude", window, cx))).unwrap();

    // The commands come with what they do before anything is said; typing / lists them.
    assert!(wait_for(cx, |cx| cx.update(|cx| view.read(cx).native_slash_names()).contains(&"context".to_string())));
    draft(cx, "/co");
    assert_eq!(menu(cx)[..2], ["/compact <how>", "/context"], "the ones that start with it come first");
    assert!(key(cx, "down") && key(cx, "tab"), "the menu takes the arrow and Tab");
    assert_eq!(value(cx), "/context ", "Tab took the row the arrow chose");
    // A command typed out in full is sent, not completed again.
    draft(cx, "/context");
    assert!(!key(cx, "enter"));
    draft(cx, "/mod");
    assert!(key(cx, "enter"));
    assert_eq!(value(cx), "/model ");
    draft(cx, "plain words");
    assert!(menu(cx).is_empty() && !key(cx, "down"), "no menu, so the keys are left alone");
    draft(cx, "/co");
    assert!(key(cx, "escape"));
    assert!(menu(cx).is_empty(), "Esc closes it");

    // Files after @: found by fuzzy match, taken with Tab, and they go with the message.
    // (The fake program writes files of its own into the project, so the list may hold more than two.)
    assert!(wait_for(cx, |cx| {
        let files = cx.update(|cx| view.read(cx).native_files());
        files.iter().any(|f| f == "src/main.rs") && files.iter().any(|f| f == "README.md")
    }));
    draft(cx, "explain @mai");
    assert_eq!(menu(cx)[0], "src/main.rs", "the best match comes first");
    assert!(key(cx, "tab"));
    assert_eq!(value(cx), "explain @src/main.rs ");
    // A file open in the editor is told to the agent before a message, but never before a command.
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.open_path(project.join("README.md"), window, cx))).unwrap();
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.focus_native_input_for_test(window, cx))).unwrap();
    cx.update_window(h, |_, window, cx| window.press("enter", cx)).unwrap();
    assert!(wait_for(cx, |_| messages().contains("@src/main.rs") && messages().contains("[The user has README.md open.]")), "{}", messages());
    assert!(wait_for(cx, |cx| !cx.update(|cx| view.read(cx).native_busy())));
    draft(cx, "/context");
    cx.update_window(h, |_, window, cx| window.press("enter", cx)).unwrap();
    assert!(wait_for(cx, |_| messages().lines().any(|l| l.contains(r#""text":"/context""#))), "{}", messages());

    // /model, /effort and /resume have no screen here: a list opens in the chat.
    draft(cx, "/model");
    cx.update_window(h, |_, window, cx| window.press("enter", cx)).unwrap();
    assert_eq!(entries(cx).last().unwrap(), "choose: Model false");
    assert!(wait_for(cx, |cx| cx.update(|cx| view.read(cx).native_model_names()) == ["Sonnet", "Haiku"]));
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.native_choose_for_test("haiku", window, cx))).unwrap();
    assert!(wait_for(cx, |_| std::fs::read_to_string(project.join("settings.log")).is_ok_and(|l| l.contains(r#""model":"haiku""#))));
    assert_eq!(entries(cx).last().unwrap(), "choose: Model true");
    draft(cx, "/effort");
    cx.update_window(h, |_, window, cx| window.press("enter", cx)).unwrap();
    assert_eq!(entries(cx).last().unwrap(), "choose: Effort false");
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.native_choose_for_test("low", window, cx))).unwrap();
    assert!(wait_for(cx, |_| std::fs::read_to_string(project.join("settings.log")).is_ok_and(|l| l.contains(r#""effortLevel":"low""#))));
    // With a value it is the same as the list's choice.
    draft(cx, "/model sonnet");
    cx.update_window(h, |_, window, cx| window.press("enter", cx)).unwrap();
    assert!(wait_for(cx, |_| std::fs::read_to_string(project.join("settings.log")).is_ok_and(|l| l.contains(r#""model":"sonnet""#))));

    // A command that opens a screen in a terminal, and one that does not exist: said here, not sent.
    let sent = messages().lines().count();
    draft(cx, "/doctor");
    cx.update_window(h, |_, window, cx| window.press("enter", cx)).unwrap();
    assert!(entries(cx).last().unwrap().starts_with("note: /doctor"), "{:?}", entries(cx));
    draft(cx, "/nonsense");
    cx.update_window(h, |_, window, cx| window.press("enter", cx)).unwrap();
    assert!(entries(cx).last().unwrap().starts_with("note: ") && entries(cx).last().unwrap().contains("nonsense"), "{:?}", entries(cx));
    assert_eq!(messages().lines().count(), sent, "neither was sent");

    // A picture pasted into the box goes with the next message.
    const PNG: [u8; 68] = [137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 4, 0, 0, 0, 181, 28, 12, 2, 0, 0, 0, 11, 73, 68, 65, 84, 120, 218, 99, 100, 96, 0, 0, 0, 6, 0, 2, 48, 129, 208, 47, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130];
    cx.write_to_clipboard(gpui_kit::ClipboardItem::new_image(&gpui_kit::Image::from_bytes(gpui_kit::ImageFormat::Png, PNG.to_vec())));
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.focus_native_input_for_test(window, cx))).unwrap();
    cx.update_window(h, |_, window, cx| window.press("secondary-v", cx)).unwrap();
    assert!(wait_for(cx, |cx| cx.update(|cx| view.read(cx).native_pictures()) == 1), "pasted");
    draft(cx, "what is this?");
    cx.update_window(h, |_, window, cx| window.press("enter", cx)).unwrap();
    assert!(wait_for(cx, |_| messages().lines().any(|l| l.contains(r#""type":"image""#) && l.contains(r#""media_type":"image/png""#) && l.contains("what is this?"))), "{}", messages());
    assert!(entries(cx).iter().any(|e| e == "pictures: 1"));
    assert_eq!(cx.update(|cx| view.read(cx).native_pictures()), 0, "they were sent");

    // /clear is New.
    draft(cx, "/clear");
    cx.update_window(h, |_, window, cx| window.press("enter", cx)).unwrap();
    assert!(wait_for(cx, |cx| entries(cx).is_empty()), "{:?}", entries(cx));
    let _ = std::fs::remove_dir_all(&dir);
}

/// A DeepSeek Harness `--profile acp` that answers like the real one (canned replies;
/// it records what it is sent in `log.txt` and its permission mode in `mode.txt`).
#[cfg(unix)]
const FAKE_ACP: &str = r#"printf '%s' "${DSH_PERMISSION_MODE:-}" > mode.txt
printf '%s\n' "$@" > args.txt
printf '\377\376 not text\nWarning: noise on stdout\n\n'
OPTIONS='[{"id":"model","name":"Model","category":"model","type":"select","currentValue":"m1","options":[{"group":"Group","name":"Group","options":[{"value":"m1","name":"Model One"},{"value":"m2","name":"Model Two","description":"Bigger"}]}]},{"id":"reasoning_effort","name":"Effort","category":"thought_level","type":"select","currentValue":"high","options":[{"value":"low","name":"Low"},{"value":"high","name":"High"}]}]'
ONLY_M2='[{"id":"model","name":"Model","category":"model","type":"select","currentValue":"m2","options":[{"value":"m2","name":"Model Two"}]},{"id":"reasoning_effort","name":"Effort","category":"thought_level","type":"select","currentValue":"high","options":[{"value":"low","name":"Low"},{"value":"high","name":"High"}]}]'
LOW='[{"id":"model","name":"Model","category":"model","type":"select","currentValue":"m2","options":[{"value":"m2","name":"Model Two"}]},{"id":"reasoning_effort","name":"Effort","category":"thought_level","type":"select","currentValue":"low","options":[{"value":"low","name":"Low"},{"value":"high","name":"High"}]}]'
SESSIONS='{"sessions":[]}'
SID=s-1
pid=0
tool=none
upd() { printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"'"$SID"'","update":'"$1"'}}'; }
finish() { printf '%s\n' '{"jsonrpc":"2.0","id":'"$1"',"result":{"stopReason":"'"$2"'"}}'; }
ask() { printf '%s\n' '{"jsonrpc":"2.0","id":100,"method":"session/request_permission","params":{"sessionId":"'"$SID"'","toolCall":'"$1"',"options":[{"optionId":"always","name":"Always","kind":"allow_always"},{"optionId":"yes","name":"Yes","kind":"allow_once"},{"optionId":"no","name":"No","kind":"reject_once"}]}}'; }
while IFS= read -r line; do
  printf '%s\n' "$line" >> log.txt
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  case "$line" in
    *'"result":{"outcome"'*)
      printf '%s\n' "$line" >> answers.log
      case "$line" in
        *'"optionId":"yes"'*)
          upd '{"sessionUpdate":"tool_call_update","toolCallId":"'"$tool"'","status":"completed","content":[{"type":"content","content":{"type":"text","text":"files"}}]}'
          finish "$pid" end_turn ;;
        *'"optionId":"no"'*)
          upd '{"sessionUpdate":"tool_call_update","toolCallId":"'"$tool"'","status":"failed","content":[{"type":"content","content":{"type":"text","text":"rejected"}}]}'
          finish "$pid" end_turn ;;
      esac ;;
    *'"method":"session/cancel"'*)
      if [ "$tool" != none ]; then
        upd '{"sessionUpdate":"tool_call_update","toolCallId":"'"$tool"'","status":"failed","content":[{"type":"content","content":{"type":"text","text":"Error: tool call aborted"}}]}'
      fi
      finish "$pid" cancelled ;;
    *'"method":"initialize"'*)
      printf '%s\n' '{"jsonrpc":"2.0","id":'"$id"',"result":{"protocolVersion":1,"agentInfo":{"name":"fake-acp"},"agentCapabilities":{"promptCapabilities":{"image":true},"sessionCapabilities":{"list":{},"resume":{}}},"authMethods":[]}}' ;;
    *'"method":"session/new"'*)
      printf '%s\n' '{"jsonrpc":"2.0","id":'"$id"',"result":{"sessionId":"s-1","configOptions":'"$OPTIONS"'}}'
      upd '{"sessionUpdate":"available_commands_update","availableCommands":[{"name":"compact","description":"Shrink","input":{"hint":"<how>"}}]}' ;;
    *'"method":"session/resume"'*|*'"method":"session/load"'*)
      SID=$(printf '%s' "$line" | sed -n 's/.*"sessionId":"\([^"]*\)".*/\1/p')
      if [ "$SID" = gone ]; then
        printf '%s\n' '{"jsonrpc":"2.0","id":'"$id"',"error":{"code":-32602,"message":"Invalid params: session is not resumable: gone"}}'
      else
        case "$line" in
          *'"method":"session/load"'*)
            upd '{"sessionUpdate":"user_message_chunk","messageId":"u1","content":{"type":"text","text":"Earlier question"}}'
            upd '{"sessionUpdate":"agent_thought_chunk","messageId":"a1","content":{"type":"text","text":"hm"}}'
            upd '{"sessionUpdate":"tool_call","toolCallId":"p1","title":"bash","kind":"other","rawInput":{"command":"echo hi"}}'
            upd '{"sessionUpdate":"tool_call_update","toolCallId":"p1","status":"completed","content":[{"type":"content","content":{"type":"text","text":"hi"}}]}'
            upd '{"sessionUpdate":"agent_message_chunk","messageId":"a2","content":{"type":"text","text":"Earlier "}}'
            upd '{"sessionUpdate":"agent_message_chunk","messageId":"a2","content":{"type":"text","text":"answer"}}'
            printf '%s\n' '{"jsonrpc":"2.0","id":'"$id"',"result":{"configOptions":'"$OPTIONS"'}}' ;;
          *) printf '%s\n' '{"jsonrpc":"2.0","id":'"$id"',"result":{"configOptions":'"$OPTIONS"'}}' ;;
        esac
      fi ;;
    *'"method":"session/list"'*)
      printf '%s\n' '{"jsonrpc":"2.0","id":'"$id"',"result":'"$SESSIONS"'}' ;;
    *'"method":"session/set_config_option"'*)
      case "$line" in
        *'"configId":"reasoning_effort"'*'"value":"low"'*) answer="$LOW" ;;
        *) answer="$ONLY_M2" ;;
      esac
      printf '%s\n' '{"jsonrpc":"2.0","id":'"$id"',"result":{"configOptions":'"$answer"'}}' ;;
    *'"method":"session/prompt"'*)
      pid=$id
      case "$line" in
        *'say hello'*)
          upd '{"sessionUpdate":"agent_thought_chunk","content":{"type":"text","text":"hmm"}}'
          upd '{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"hel"}}'
          upd '{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"lo"}}'
          upd '{"sessionUpdate":"usage_update","used":250,"size":1000}'
          finish "$id" end_turn ;;
        *'run ls'*)
          tool=t1
          upd '{"sessionUpdate":"tool_call","toolCallId":"t1","title":"ls","kind":"execute","status":"pending","rawInput":{"command":"ls"}}'
          ask '{"toolCallId":"t1"}' ;;
        *'run rm'*)
          tool=t2
          upd '{"sessionUpdate":"tool_call","toolCallId":"t2","title":"rm","kind":"execute","status":"pending","rawInput":{"command":"rm -rf build"}}'
          ask '{"toolCallId":"t2"}' ;;
        *'edit it'*)
          upd '{"sessionUpdate":"tool_call","toolCallId":"e1","title":"Edit a.txt","kind":"edit","status":"pending","content":[{"type":"diff","path":"/p/a.txt","oldText":"one\ntwo\nthree\n","newText":"one\n2\nthree\n"}]}'
          upd '{"sessionUpdate":"tool_call_update","toolCallId":"e1","status":"completed"}'
          finish "$id" end_turn ;;
        *'ask edit'*)
          tool=e2
          ask '{"toolCallId":"e2","title":"Write b.txt","kind":"edit","content":[{"type":"diff","path":"/p/b.txt","oldText":null,"newText":"new\n"}]}' ;;
        *'ask forever'*)
          tool=t3
          upd '{"sessionUpdate":"tool_call","toolCallId":"t3","title":"ls","kind":"execute","status":"pending","rawInput":{"command":"ls"}}'
          ask '{"toolCallId":"t3"}' ;;
        *'wait forever'*) ;;
        *'refuse'*) finish "$id" refusal ;;
        *'fail'*)
          printf '%s\n' '{"jsonrpc":"2.0","id":'"$id"',"error":{"code":-32603,"message":"Internal error: no API key"}}' ;;
        *) finish "$id" end_turn ;;
      esac ;;
  esac
done
"#;

/// DeepSeek Harness in the panel through the same chat: replies, a command that asks,
/// the context filling up, a picture, and Full Access as a way of starting it.
#[cfg(unix)]
#[gpui_kit::test]
async fn native_deepseek_chat_converses_asks_and_restarts_for_full_access(cx: &mut TestAppContext) {
    use std::os::unix::fs::PermissionsExt;
    cx.executor().allow_parking();
    let dir = scratch("native-deepseek");
    let project = dir.join("shop");
    std::fs::create_dir_all(&project).unwrap();
    let dsh = dir.join("fake-dsh");
    std::fs::write(&dsh, format!("#!/bin/sh\n{FAKE_ACP}")).unwrap();
    std::fs::set_permissions(&dsh, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::create_dir_all(dir.join("data")).unwrap();
    std::fs::write(dir.join("data/settings.json"), format!(r#"{{"language_servers": false, "ai_panel_default_open": false, "deepseek_command": "{}"}}"#, dsh.display())).unwrap();
    let (h, view) = open(cx, &dir.join("data"), vec![project.clone()]).await;
    let entries = |cx: &mut TestAppContext| cx.update(|cx| view.read(cx).native_entries());
    let idle = |cx: &mut TestAppContext| !cx.update(|cx| view.read(cx).native_busy());
    let say = |cx: &mut TestAppContext, text: &str| {
        cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.native_draft(text, window, cx))).unwrap();
        cx.update_window(h, |_, window, cx| window.press("enter", cx)).unwrap();
    };
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.set_ai_panel_mode("deepseek", window, cx))).unwrap();

    // It starts in the project, in `--profile acp`; its models and the effort levels come in.
    assert!(wait_for(cx, |_| std::fs::read_to_string(project.join("args.txt")).is_ok_and(|a| a.contains("--profile") && a.contains("acp"))));
    assert!(wait_for(cx, |cx| !cx.update(|cx| view.read(cx).native_model_names()).is_empty()), "the models are listed");
    assert!(wait_for(cx, |cx| !cx.update(|cx| view.read(cx).native_efforts()).is_empty()));
    assert_eq!(cx.update(|cx| view.read(cx).native_mode()), "default");

    // An ordinary turn; the context filling up is the one "limit" it has.
    say(cx, "say hello");
    assert!(wait_for(cx, |cx| entries(cx).last().is_some_and(|e| e == "agent: hello") && idle(cx)), "{:?}", entries(cx));
    assert!(wait_for(cx, |cx| cx.update(|cx| view.read(cx).native_limits()) == [("context".to_string(), 25)]));

    // A command that asks.
    say(cx, "run ls");
    assert!(wait_for(cx, |cx| entries(cx).last().is_some_and(|e| e == "ask: Bash None")), "{:?}", entries(cx));
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.native_answer_for_test(true, window, cx))).unwrap();
    assert!(wait_for(cx, |cx| entries(cx).contains(&"tool: Bash Done".to_string()) && idle(cx)), "{:?}", entries(cx));

    // A picture goes with the message, as an image block, when the agent says it reads them.
    const PNG: [u8; 68] = [137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 4, 0, 0, 0, 181, 28, 12, 2, 0, 0, 0, 11, 73, 68, 65, 84, 120, 218, 99, 100, 96, 0, 0, 0, 6, 0, 2, 48, 129, 208, 47, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130];
    cx.write_to_clipboard(gpui_kit::ClipboardItem::new_image(&gpui_kit::Image::from_bytes(gpui_kit::ImageFormat::Png, PNG.to_vec())));
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.focus_native_input_for_test(window, cx))).unwrap();
    cx.update_window(h, |_, window, cx| window.press("secondary-v", cx)).unwrap();
    assert!(wait_for(cx, |cx| cx.update(|cx| view.read(cx).native_pictures()) == 1), "pasted");
    say(cx, "what is this?");
    assert!(wait_for(cx, |_| std::fs::read_to_string(project.join("log.txt")).is_ok_and(|l| l.contains(r#""type":"image""#) && l.contains("what is this?"))));
    assert!(wait_for(cx, |cx| idle(cx)));

    // Full Access is a way of starting dsh: it asks first, then starts it again on the same
    // conversation, with what was said left on screen.
    use gpui_kit::component::WindowExt as _;
    let before = entries(cx);
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.native_choose_mode_for_test("full-access", window, cx))).unwrap();
    assert_eq!(cx.update(|cx| view.read(cx).native_mode()), "default");
    assert!(cx.update_window(h, |_, window, cx| window.has_active_dialog(cx)).unwrap());
    cx.update_window(h, |_, window, cx| window.close_dialog(cx)).unwrap();
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.native_set_mode_for_test("full-access", window, cx))).unwrap();
    assert!(wait_for(cx, |_| std::fs::read_to_string(project.join("mode.txt")).is_ok_and(|m| m == "danger-full-access")), "started with it");
    assert_eq!(entries(cx), before, "the conversation on screen stays");
    assert_eq!(cx.update(|cx| view.read(cx).native_mode()), "full-access");
    // The terminal is not offered for it: there is none.
    let _ = std::fs::remove_dir_all(&dir);
}

/// A turn that ends in an error, or a program that goes away in the middle of
/// one, can be tried again from the error: the same conversation, the same message.
#[cfg(unix)]
#[gpui_kit::test]
async fn native_claude_chat_retries_what_did_not_get_through(cx: &mut TestAppContext) {
    let (h, view, project) = open_native_project(cx, "native-claude-retry").await;
    let entries = |cx: &mut TestAppContext| cx.update(|cx| view.read(cx).native_entries());
    let sent = |text: &str| std::fs::read_to_string(project.join("messages.log")).unwrap_or_default().lines().filter(|l| l.contains(text)).count();
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.set_ai_panel_mode("claude", window, cx))).unwrap();
    let say = |cx: &mut TestAppContext, text: &str| {
        cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.native_draft(text, window, cx))).unwrap();
        cx.update_window(h, |_, window, cx| window.press("enter", cx)).unwrap();
    };

    // The turn ends with an error (the agent's own tries are over): Retry sends the message again.
    say(cx, "fail once");
    assert!(wait_for(cx, |cx| entries(cx) == ["you: fail once", "error: Overloaded"]), "{:?}", entries(cx));
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.native_retry_for_test(window, cx))).unwrap();
    assert!(wait_for(cx, |cx| entries(cx) == ["you: fail once", "agent: second time lucky"] && !cx.update(|cx| view.read(cx).native_busy())), "{:?}", entries(cx));
    assert_eq!(sent("fail once"), 2, "the same message went again");

    // The program dies in the middle of a turn: one error says so, and Retry starts it again on the same conversation.
    say(cx, "crash once");
    assert!(wait_for(cx, |cx| entries(cx).len() == 4 && entries(cx)[3].starts_with("error: ") && !cx.update(|cx| view.read(cx).native_busy())), "{:?}", entries(cx));
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.native_retry_for_test(window, cx))).unwrap();
    assert!(wait_for(cx, |cx| entries(cx).last().is_some_and(|e| e == "agent: back again") && !cx.update(|cx| view.read(cx).native_busy())), "{:?}", entries(cx));
    assert_eq!(entries(cx).iter().filter(|e| e.starts_with("error:")).count(), 0, "the error is gone");
    assert_eq!(sent("crash once"), 2);
    assert!(std::fs::read_to_string(project.join("args.txt")).is_ok_and(|a| a.lines().any(|l| l == "--resume")), "the new process continued the conversation");
    let _ = std::fs::remove_dir_all(project.parent().unwrap());
}

/// Claude in Chrome is a way of starting Claude Code (`--chrome`): the toolbar's switch
/// and `/chrome` start it again on the same conversation, with what is on screen left as it is.
#[cfg(unix)]
#[gpui_kit::test]
async fn native_claude_chat_connects_to_chrome_by_restarting(cx: &mut TestAppContext) {
    let (h, view, project) = open_native_project(cx, "native-claude-chrome").await;
    let entries = |cx: &mut TestAppContext| cx.update(|cx| view.read(cx).native_entries());
    let args = || std::fs::read_to_string(project.join("args.txt")).unwrap_or_default().lines().map(String::from).collect::<Vec<_>>();
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.set_ai_panel_mode("claude", window, cx))).unwrap();
    assert!(wait_for(cx, |_| !args().is_empty()));
    assert!(!args().iter().any(|a| a.contains("chrome")), "left to Claude Code's own setting: {:?}", args());
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.native_draft("hello", window, cx))).unwrap();
    cx.update_window(h, |_, window, cx| window.press("enter", cx)).unwrap();
    assert!(wait_for(cx, |cx| entries(cx) == ["you: hello", "agent: hello back"] && !cx.update(|cx| view.read(cx).native_busy())));
    let before = entries(cx);

    // On: started again with the flag, on the same conversation.
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.native_toggle_chrome_for_test(window, cx))).unwrap();
    assert_eq!(cx.update(|cx| view.read(cx).native_chrome()), Some(true));
    assert!(wait_for(cx, |_| args().iter().any(|a| a == "--chrome") && args().iter().any(|a| a == "--resume")), "{:?}", args());
    assert_eq!(entries(cx), before, "what was said stays on screen");

    // Off again: the flag that says so.
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.native_toggle_chrome_for_test(window, cx))).unwrap();
    assert!(wait_for(cx, |_| args().iter().any(|a| a == "--no-chrome")), "{:?}", args());
    assert_eq!(cx.update(|cx| view.read(cx).native_chrome()), Some(false));

    // /chrome in the box turns it on, and says what it needs.
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.native_draft("/chrome", window, cx))).unwrap();
    cx.update_window(h, |_, window, cx| window.press("enter", cx)).unwrap();
    assert!(wait_for(cx, |_| args().iter().any(|a| a == "--chrome")), "{:?}", args());
    assert_eq!(cx.update(|cx| view.read(cx).native_chrome()), Some(true));
    assert!(entries(cx).last().unwrap().starts_with("note: "), "{:?}", entries(cx));
    let _ = std::fs::remove_dir_all(project.parent().unwrap());
}

/// No `claude` to run: say so in the conversation instead of hanging.
#[cfg(unix)]
#[gpui_kit::test]
async fn native_claude_chat_says_when_claude_code_cannot_start(cx: &mut TestAppContext) {
    let dir = scratch("native-claude-missing");
    let project = dir.join("shop");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::create_dir_all(dir.join("data")).unwrap();
    std::fs::write(dir.join("data/settings.json"), r#"{"language_servers": false, "ai_panel_default_open": false, "ai_native": true, "claude_command": "/nonexistent/claude"}"#).unwrap();
    let (h, view) = open(cx, &dir.join("data"), vec![project]).await;
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.set_ai_panel_mode("claude", window, cx))).unwrap();
    assert!(wait_for(cx, |cx| cx.update(|cx| view.read(cx).native_entries()).iter().any(|e| e.starts_with("error:"))), "{:?}", cx.update(|cx| view.read(cx).native_entries()));
}

/// The app starting twice at once (a Dock click or `open` while the first
/// start is still bringing the windows back) must not add windows: the second
/// start just asks to show a window, and there is none yet only because the
/// first is still opening its own.
#[gpui_kit::test]
async fn a_second_start_while_windows_come_back_adds_no_window(cx: &mut TestAppContext) {
    use mojipad::windows;
    let dir = scratch("windows-twice");
    let data = dir.join("data");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::write(data.join("settings.json"), r#"{"ai_panel_default_open": false, "ai_native": false, "language_servers": false}"#).unwrap();
    let a = dir.join("proj-a");
    std::fs::create_dir_all(&a).unwrap();
    std::fs::write(a.join("x.txt"), "in a").unwrap();
    let a = mojipad_core::file::canonical(&a);
    cx.update(|cx| {
        gpui_kit::init(cx);
        mojipad::actions::init(cx);
    });
    let launch = cx.update(|cx| windows::launch(data.clone(), vec![a.clone()], cx));
    launch.await;
    cx.run_until_parked();
    cx.update(windows::persist_all);
    for w in cx.update(|cx| windows::workspaces(cx)) {
        let h = cx.update(|cx| windows::window_of(&w, cx)).unwrap();
        cx.update_window(h, |_, window, _| window.remove_window()).unwrap();
    }
    cx.run_until_parked();

    // Start again; before its window is up, a second start asks to show a window.
    let launch = cx.update(|cx| windows::launch(data.clone(), vec![], cx));
    cx.update(|cx| windows::route(vec![], cx));
    launch.await;
    cx.run_until_parked();
    assert_eq!(cx.update(|cx| windows::count(cx)), 1, "one window came back, none was added");
    let folders: Vec<Option<PathBuf>> = cx.update(|cx| windows::workspaces(cx).iter().map(|w| w.read(cx).folder()).collect());
    assert_eq!(folders, vec![Some(a.clone())], "and it still has its project");
}

#[gpui_kit::test]
async fn several_windows_one_project_each(cx: &mut TestAppContext) {
    use mojipad::windows;
    let dir = scratch("windows");
    let data = dir.join("data");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::write(data.join("settings.json"), r#"{"ai_panel_default_open": false, "ai_native": false, "language_servers": false}"#).unwrap();
    let (a, b) = (dir.join("proj-a"), dir.join("proj-b"));
    std::fs::create_dir_all(&a).unwrap();
    std::fs::create_dir_all(&b).unwrap();
    std::fs::write(a.join("x.txt"), "in a").unwrap();
    std::fs::write(b.join("y.txt"), "in b").unwrap();
    let (a, b) = (mojipad_core::file::canonical(&a), mojipad_core::file::canonical(&b));
    cx.update(|cx| {
        gpui_kit::init(cx);
        mojipad::actions::init(cx);
    });

    // First launch with folder A: the empty first window takes it.
    let launch = cx.update(|cx| windows::launch(data.clone(), vec![a.clone()], cx));
    launch.await;
    cx.run_until_parked();
    let all = |cx: &mut TestAppContext| cx.update(|cx| windows::workspaces(cx));
    let folders = |cx: &mut TestAppContext| {
        let mut f: Vec<Option<PathBuf>> = cx.update(|cx| windows::workspaces(cx).iter().map(|w| w.read(cx).folder()).collect());
        f.sort();
        f
    };
    assert_eq!(folders(cx), vec![Some(a.clone())]);

    // Another project opens in its own window; opening A again doesn't.
    cx.update(|cx| windows::route(vec![b.clone()], cx));
    cx.run_until_parked();
    cx.update(|cx| windows::route(vec![a.clone()], cx));
    cx.run_until_parked();
    assert_eq!(folders(cx), vec![Some(a.clone()), Some(b.clone())]);

    // Files go to the window of their project.
    cx.update(|cx| windows::route(vec![a.join("x.txt"), b.join("y.txt")], cx));
    cx.run_until_parked();
    let tabs_of = |cx: &mut TestAppContext, root: &Path| -> Vec<String> {
        cx.update(|cx| {
            let w = windows::workspaces(cx).into_iter().find(|w| w.read(cx).folder().as_deref() == Some(root)).unwrap();
            w.read(cx).tabs(cx).iter().filter_map(|t| t.path.as_ref()?.file_name().map(|n| n.to_string_lossy().into_owned())).collect()
        })
    };
    assert_eq!(tabs_of(cx, &a), vec!["x.txt"]);
    assert_eq!(tabs_of(cx, &b), vec!["y.txt"]);

    // Opening another folder from a window with a project: a new window.
    let c = dir.join("proj-c");
    std::fs::create_dir_all(&c).unwrap();
    let c = mojipad_core::file::canonical(&c);
    let wa = all(cx).into_iter().find(|w| cx.update(|cx| w.read(cx).folder()) == Some(a.clone())).unwrap();
    let ha = cx.update(|cx| windows::window_of(&wa, cx)).unwrap();
    cx.update_window(ha, |_, window, cx| wa.update(cx, |w, cx| w.open_folder(c.clone(), window, cx))).unwrap();
    cx.run_until_parked();
    assert_eq!(folders(cx), vec![Some(a.clone()), Some(b.clone()), Some(c.clone())]);

    // Settings changed in one window reach the others.
    let before = cx.update(|cx| wa.read(cx).font_size());
    cx.update_window(ha, |_, window, cx| window.dispatch_action(Box::new(mojipad::actions::ZoomIn), cx)).unwrap();
    cx.run_until_parked();
    let sizes: Vec<f32> = cx.update(|cx| windows::workspaces(cx).iter().map(|w| w.read(cx).font_size()).collect());
    assert!(sizes.iter().all(|s| *s == before + 1.0), "{sizes:?}");

    // Closing a window without unsaved changes forgets it.
    let wc = all(cx).into_iter().find(|w| cx.update(|cx| w.read(cx).folder()) == Some(c.clone())).unwrap();
    let hc = cx.update(|cx| windows::window_of(&wc, cx)).unwrap();
    cx.update_window(hc, |_, window, cx| window.dispatch_action(Box::new(mojipad::actions::CloseWindow), cx)).unwrap();
    cx.run_until_parked();
    assert_eq!(folders(cx), vec![Some(a.clone()), Some(b.clone())]);

    // A window with unsaved text asks before closing.
    let wb = all(cx).into_iter().find(|w| cx.update(|cx| w.read(cx).folder()) == Some(b.clone())).unwrap();
    let hb = cx.update(|cx| windows::window_of(&wb, cx)).unwrap();
    cx.update_window(hb, |_, window, cx| window.input("edited ", cx)).unwrap();
    cx.update_window(hb, |_, window, cx| window.dispatch_action(Box::new(mojipad::actions::CloseWindow), cx)).unwrap();
    cx.run_until_parked();
    assert_eq!(all(cx).len(), 2, "still open: it asked");
    cx.update_window(hb, |_, window, cx| window.click("cancel-close-window", cx)).unwrap();

    // Quit and launch again: both windows come back with their tabs and edits.
    cx.update(windows::persist_all);
    for w in all(cx) {
        let h = cx.update(|cx| windows::window_of(&w, cx)).unwrap();
        cx.update_window(h, |_, window, _| window.remove_window()).unwrap();
    }
    cx.run_until_parked();
    let launch = cx.update(|cx| windows::launch(data.clone(), vec![], cx));
    launch.await;
    cx.run_until_parked();
    assert_eq!(folders(cx), vec![Some(a.clone()), Some(b.clone())]);
    assert_eq!(tabs_of(cx, &a), vec!["x.txt"]);
    let b_text: String = cx.update(|cx| {
        let w = windows::workspaces(cx).into_iter().find(|w| w.read(cx).folder().as_deref() == Some(b.as_path())).unwrap();
        w.read(cx).tabs(cx).iter().find(|t| t.path.as_ref().is_some_and(|p| p.ends_with("y.txt"))).unwrap().text.clone()
    });
    assert!(b_text.contains("edited "), "{b_text:?}");
}

#[gpui_kit::test]
async fn big_file_opens_at_the_top(cx: &mut TestAppContext) {
    let dir = scratch("bigtop");
    let file = dir.join("big.log");
    let line = "2026-12-10T10:00:00Z INFO request handled in 12 ms 中文日志\n";
    std::fs::write(&file, line.repeat(100_000)).unwrap();
    let (h, view) = open(cx, &dir.join("data"), vec![file]).await;
    for _ in 0..3 {
        cx.update_window(h, |_, window, cx| window.render_frame(cx)).unwrap();
        cx.run_until_parked();
    }
    assert_eq!(cx.update(|cx| view.read(cx).scroll_y(cx)), 0.0);
}

#[gpui_kit::test]
async fn timeline_records_and_reverts_agent_changes(cx: &mut TestAppContext) {
    let dir = scratch("timeline");
    let proj = dir.join("proj");
    std::fs::create_dir_all(&proj).unwrap();
    let git = |args: &[&str]| {
        let ok = std::process::Command::new("git").args(args).current_dir(&proj).output().map(|o| o.status.success()).unwrap_or(false);
        assert!(ok, "git {args:?}");
    };
    if std::process::Command::new("git").arg("--version").output().is_err() {
        return;
    }
    git(&["init", "-q"]);
    git(&["config", "user.name", "T"]);
    git(&["config", "user.email", "t@example.com"]);
    git(&["config", "core.autocrlf", "false"]);
    std::fs::write(proj.join("a.txt"), "one\n").unwrap();
    git(&["add", "-A"]);
    git(&["-c", "commit.gpgsign=false", "commit", "-qm", "init"]);
    let proj = mojipad_core::file::canonical(&proj);
    let a = proj.join("a.txt");

    let (h, view) = open(cx, &dir.join("data"), vec![a.clone()]).await;
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.open_folder(proj.clone(), window, cx))).unwrap();
    cx.run_until_parked();

    // An agent edits a.txt and creates b.txt.
    std::fs::write(&a, "one\ntwo\n").unwrap();
    std::fs::write(proj.join("b.txt"), "new\n").unwrap();
    cx.update(|cx| view.update(cx, |w, cx| w.timeline_snapshot_now(cx)));
    cx.run_until_parked();
    let steps = |cx: &mut TestAppContext| cx.update(|cx| view.read(cx).timeline_steps());
    assert_eq!(steps(cx), vec![vec!["a.txt".to_string(), "b.txt".to_string()]]);

    // Nothing changed: no new step.
    cx.update(|cx| view.update(cx, |w, cx| w.timeline_snapshot_now(cx)));
    cx.run_until_parked();
    assert_eq!(steps(cx).len(), 1);

    // Revert a.txt: the file and its open tab go back; the revert is a step too.
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.timeline_revert_file(0, a.clone(), window, cx))).unwrap();
    cx.run_until_parked();
    assert_eq!(std::fs::read_to_string(&a).unwrap(), "one\n");
    assert!(proj.join("b.txt").exists(), "only a.txt was reverted");
    let tab = cx.update(|cx| view.read(cx).tabs(cx).into_iter().find(|t| t.path.as_deref() == Some(a.as_path())).unwrap().text);
    assert_eq!(tab, "one\n");
    assert_eq!(steps(cx), vec![vec!["a.txt".to_string(), "b.txt".to_string()], vec!["a.txt".to_string()]]);
}

#[gpui_kit::test]
async fn start_page_until_you_type(cx: &mut TestAppContext) {
    let dir = scratch("start");
    let (h, view) = open(cx, &dir.join("data"), vec![]).await;
    assert!(cx.update(|cx| view.read(cx).shows_start(cx)));
    cx.update_window(h, |_, window, cx| window.input("hello", cx)).unwrap();
    assert!(!cx.update(|cx| view.read(cx).shows_start(cx)), "typing goes into the editor and hides the start page");
    assert_eq!(cx.update(|cx| view.read(cx).tabs(cx)[0].text.clone()), "hello");
}

#[gpui_kit::test]
async fn claude_code_tools(cx: &mut TestAppContext) {
    use mojipad_core::ide::Call;
    use serde_json::json;
    let dir = scratch("ide");
    let proj = mojipad_core::file::canonical(&dir);
    let a = proj.join("a.txt");
    std::fs::write(&a, "hello world\n").unwrap();
    let (h, view) = open(cx, &dir.join("data"), vec![]).await;
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.open_folder(proj.clone(), window, cx))).unwrap();
    let call = |cx: &mut TestAppContext, tool: &str, args: serde_json::Value| {
        let (c, rx) = Call::local(tool, args);
        cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.ide_call(c, window, cx))).unwrap();
        cx.run_until_parked();
        rx
    };
    let text_of = |r: Result<serde_json::Value, String>| r.unwrap()["content"][0]["text"].as_str().unwrap().to_string();

    // Open a file with a range selected; the selection is what Claude reads back.
    let r = call(cx, "openFile", json!({ "filePath": a.to_string_lossy(), "startText": "world" }));
    assert!(text_of(r.try_recv().unwrap()).starts_with("Opened file"));
    let sel: serde_json::Value = serde_json::from_str(&text_of(call(cx, "getCurrentSelection", json!({})).try_recv().unwrap())).unwrap();
    assert_eq!(sel["text"], "world");
    assert_eq!(sel["selection"]["start"]["character"], 6);
    let tabs: serde_json::Value = serde_json::from_str(&text_of(call(cx, "getOpenEditors", json!({})).try_recv().unwrap())).unwrap();
    assert_eq!(tabs["tabs"][0]["isActive"], true);
    assert_eq!(tabs["tabs"][0]["label"], "a.txt");

    // A proposed change, rejected: the file stays.
    let diff = |cx: &mut TestAppContext, name: &str| {
        call(cx, "openDiff", json!({ "old_file_path": a.to_string_lossy(), "new_file_path": a.to_string_lossy(), "new_file_contents": "hello mojipad\n", "tab_name": name }))
    };
    let pending = diff(cx, "t1");
    assert!(pending.try_recv().is_err(), "waits for the user");
    cx.update_window(h, |_, window, cx| window.click("ide-reject", cx)).unwrap();
    cx.run_until_parked();
    assert_eq!(text_of(pending.try_recv().unwrap()), "DIFF_REJECTED");
    assert_eq!(std::fs::read_to_string(&a).unwrap(), "hello world\n");

    // Accepted: written, and the open tab shows it.
    let pending = diff(cx, "t2");
    cx.update_window(h, |_, window, cx| window.click("ide-accept", cx)).unwrap();
    cx.run_until_parked();
    assert_eq!(text_of(pending.try_recv().unwrap()), "FILE_SAVED");
    assert_eq!(std::fs::read_to_string(&a).unwrap(), "hello mojipad\n");
    let tab = cx.update(|cx| view.read(cx).tabs(cx).into_iter().find(|t| t.path.as_deref() == Some(a.as_path())).unwrap().text);
    assert_eq!(tab, "hello mojipad\n");

    // Claude closes a diff it no longer needs: rejected, tab gone.
    let pending = diff(cx, "t3");
    let n = cx.update(|cx| view.read(cx).tabs(cx).len());
    assert_eq!(text_of(call(cx, "close_tab", json!({ "tab_name": "t3" })).try_recv().unwrap()), "TAB_CLOSED");
    assert_eq!(text_of(pending.try_recv().unwrap()), "DIFF_REJECTED");
    assert_eq!(cx.update(|cx| view.read(cx).tabs(cx).len()), n - 1);
}

/// The scripted language server (`tests/support/mock_lsp.rs`).
fn mock_lsp() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_mojipad-mock-lsp"))
}

#[gpui_kit::test]
async fn language_server_intelligence(cx: &mut TestAppContext) {
    let server = mock_lsp();
    assert!(server.exists(), "build the example first: {}", server.display());
    let dir = scratch("intel");
    let data = dir.join("data");
    std::fs::create_dir_all(&data).unwrap();
    let settings = serde_json::json!({ "ai_panel_default_open": false, "language_servers": true, "language_server_paths": { "rust": server } });
    std::fs::write(data.join("settings.json"), settings.to_string()).unwrap();
    let file = dir.join("a.rs");
    std::fs::write(&file, "let x = 1;   \nTODO_ERR here\nfoo(foo)\n").unwrap();
    let (h, view) = open(cx, &data, vec![file.clone()]).await;
    let text = |cx: &mut TestAppContext| cx.update(|cx| view.read(cx).tabs(cx)[view.read(cx).active_index()].text.clone());

    // Problems arrive from the server.
    assert!(wait_for(cx, |cx| !cx.update(|cx| view.read(cx).problems()).is_empty()), "no problems reported");
    let p = cx.update(|cx| view.read(cx).problems());
    assert_eq!((p[0].line, p[0].col, p[0].error), (1, 0, true));
    assert_eq!(p[0].message, "TODO_ERR is not allowed");

    // Quick fix (⌘.) on that line, first action.
    cx.update(|cx| view.update(cx, |w, cx| w.set_cursor_offset(16, cx)));
    let focus = |cx: &mut TestAppContext| assert!(cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.focus_active_editor(window, cx))).unwrap(), "the editor lost the focus");
    let debug = |cx: &mut TestAppContext| {
        let state = cx.update_window(h, |_, window, cx| view.read(cx).editor_debug(window, cx)).unwrap();
        let log = std::fs::read_to_string(dir.join("mock-lsp.log")).unwrap_or_default();
        format!("{state}\nserver saw:\n{log}")
    };
    // On CI the menu's answer is now and then dropped (headless windows);
    // asking again is what a user would do.
    let mut opened = false;
    for _ in 0..3 {
        focus(cx);
        cx.update_window(h, |_, window, cx| window.press("secondary-.", cx)).unwrap();
        if wait_for(cx, |cx| cx.update(|cx| view.read(cx).menus_open(cx)).1) {
            opened = true;
            break;
        }
    }
    assert!(opened, "no quick-fix menu: {}", debug(cx));
    cx.update_window(h, |_, window, cx| window.press("enter", cx)).unwrap();
    assert!(wait_for(cx, |cx| text(cx).contains("fixed here")), "quick fix not applied: {:?}", text(cx));
    assert!(wait_for(cx, |cx| cx.update(|cx| view.read(cx).problems()).is_empty()), "the fix clears the problem");

    // Rename foo → bar everywhere in the file.
    let at = text(cx).find("foo").unwrap() + 1;
    let mut renamed = false;
    for _ in 0..3 {
        cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.rename_to(at, "bar", window, cx))).unwrap();
        if wait_for(cx, |cx| text(cx).contains("bar(bar)")) {
            renamed = true;
            break;
        }
    }
    assert!(renamed, "{:?} {}", text(cx), debug(cx));

    // Format Document through the server: trailing spaces go.
    let mut formatted = false;
    for _ in 0..3 {
        cx.update_window(h, |_, window, cx| window.press("alt-shift-f", cx)).unwrap();
        if wait_for(cx, |cx| text(cx).starts_with("let x = 1;\n")) {
            formatted = true;
            break;
        }
    }
    assert!(formatted, "{:?} {}", text(cx), debug(cx));

    // Completion while typing: "al" offers alpha; Enter takes it.
    let end = text(cx).len();
    cx.update(|cx| view.update(cx, |w, cx| w.set_cursor_offset(end, cx)));
    focus(cx);
    cx.update_window(h, |_, window, cx| window.input("al", cx)).unwrap();
    assert!(text(cx).ends_with("al"), "typing reached the editor: {:?}", text(cx));
    let mut shown = wait_for(cx, |cx| cx.update(|cx| view.read(cx).menus_open(cx)).0);
    for _ in 0..2 {
        if shown {
            break;
        }
        focus(cx);
        cx.update_window(h, |_, window, cx| window.press("ctrl-space", cx)).unwrap();
        shown = wait_for(cx, |cx| cx.update(|cx| view.read(cx).menus_open(cx)).0);
    }
    assert!(shown, "no completion menu: {}", debug(cx));
    cx.update_window(h, |_, window, cx| window.press("enter", cx)).unwrap();
    assert!(wait_for(cx, |cx| text(cx).ends_with("alpha")), "completion not accepted: {:?}", text(cx));
}

#[gpui_kit::test]
async fn file_tree_operations(cx: &mut TestAppContext) {
    let dir = scratch("treeops");
    let proj = mojipad_core::file::canonical(&dir.join("proj"));
    std::fs::create_dir_all(&proj).unwrap();
    let proj = mojipad_core::file::canonical(&proj);
    let (h, view) = open(cx, &dir.join("data"), vec![]).await;
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.open_folder(proj.clone(), window, cx))).unwrap();

    // New file (with a folder in its name): created and opened.
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.tree_new(&proj, "src/new.rs", false, window, cx))).unwrap().unwrap();
    assert!(proj.join("src/new.rs").is_file());
    let active = |cx: &mut TestAppContext| cx.update(|cx| view.read(cx).tabs(cx)[view.read(cx).active_index()].path.clone());
    assert_eq!(active(cx), Some(proj.join("src/new.rs")));
    // Existing names and escapes are refused.
    let dup = cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.tree_new(&proj, "src/new.rs", false, window, cx))).unwrap();
    assert!(dup.is_err());
    let esc = cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.tree_new(&proj, "../out.txt", false, window, cx))).unwrap();
    assert!(esc.is_err() && !dir.join("out.txt").exists());

    // New folder.
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.tree_new(&proj, "docs", true, window, cx))).unwrap().unwrap();
    assert!(proj.join("docs").is_dir());

    // Rename the folder of the open file: the tab follows, and saves there.
    let new = cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.tree_rename(&proj.join("src"), "code", window, cx))).unwrap().unwrap();
    assert_eq!(new, proj.join("code"));
    assert_eq!(active(cx), Some(proj.join("code/new.rs")));
    cx.update_window(h, |_, window, cx| window.input("fn main() {}", cx)).unwrap();
    cx.update_window(h, |_, window, cx| window.press("secondary-s", cx)).unwrap();
    cx.run_until_parked();
    assert_eq!(std::fs::read_to_string(proj.join("code/new.rs")).unwrap(), "fn main() {}");
    assert!(!proj.join("src").exists());
}

#[gpui_kit::test]
async fn command_palette(cx: &mut TestAppContext) {
    let dir = scratch("palette");
    let (h, view) = open(cx, &dir.join("data"), vec![]).await;
    let wrap = |cx: &mut TestAppContext| cx.update(|cx| view.read(cx).soft_wrap());
    let before = wrap(cx);
    // The label the palette shows for Word Wrap.
    let label = mojipad::actions::commands().into_iter().find(|(_, a)| a.partial_eq(&mojipad::actions::ToggleSoftWrap)).unwrap().0;

    cx.update_window(h, |_, window, cx| window.press("secondary-shift-p", cx)).unwrap();
    cx.update_window(h, |_, window, cx| window.input(&label, cx)).unwrap();
    cx.update_window(h, |_, window, cx| window.press("enter", cx)).unwrap();
    cx.run_until_parked();
    assert_ne!(wrap(cx), before, "Word Wrap ran from the palette");

    // ">" in Go to File switches to commands.
    cx.update_window(h, |_, window, cx| window.press("secondary-p", cx)).unwrap();
    cx.update_window(h, |_, window, cx| window.input(&format!(">{label}"), cx)).unwrap();
    cx.update_window(h, |_, window, cx| window.press("enter", cx)).unwrap();
    cx.run_until_parked();
    assert_eq!(wrap(cx), before, "and back again");
}

#[gpui_kit::test]
async fn split_editors(cx: &mut TestAppContext) {
    let dir = scratch("split");
    let (a, b) = (dir.join("a.txt"), dir.join("b.txt"));
    std::fs::write(&a, "aaa").unwrap();
    std::fs::write(&b, "bbb").unwrap();
    let (a, b) = (mojipad_core::file::canonical(&a), mojipad_core::file::canonical(&b));
    let (h, view) = open(cx, &dir.join("data"), vec![a.clone(), b.clone()]).await;
    let split = |cx: &mut TestAppContext| cx.update(|cx| view.read(cx).split_paths());
    let active = |cx: &mut TestAppContext| cx.update(|cx| view.read(cx).tabs(cx)[view.read(cx).active_index()].path.clone());

    // ⌘\: b (active) moves right, a shows on the left.
    cx.update_window(h, |_, window, cx| window.press("secondary-\\", cx)).unwrap();
    assert_eq!(split(cx), Some((Some(a.clone()), Some(b.clone()))));
    assert_eq!(active(cx), Some(b.clone()));

    // Click into the left pane: a becomes the active document; typing and
    // saving go to it, and the panes stay where they are.
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.focus_other_pane(window, cx))).unwrap();
    cx.update_window(h, |_, window, cx| window.render_frame(cx)).unwrap();
    cx.run_until_parked();
    assert_eq!(active(cx), Some(a.clone()));
    assert_eq!(split(cx), Some((Some(a.clone()), Some(b.clone()))));
    cx.update(|cx| view.update(cx, |w, cx| w.set_cursor_offset(3, cx)));
    cx.update_window(h, |_, window, cx| window.input("!", cx)).unwrap();
    cx.update_window(h, |_, window, cx| window.press("secondary-s", cx)).unwrap();
    cx.run_until_parked();
    assert_eq!(std::fs::read_to_string(&a).unwrap(), "aaa!");
    assert_eq!(std::fs::read_to_string(&b).unwrap(), "bbb");

    // ⌘\ again: one editor.
    cx.update_window(h, |_, window, cx| window.press("secondary-\\", cx)).unwrap();
    assert_eq!(split(cx), None);
}

#[gpui_kit::test]
async fn closing_tabs_in_bulk(cx: &mut TestAppContext) {
    use mojipad::workspace::CloseWhich;
    let dir = scratch("tabsbulk");
    let files: Vec<PathBuf> = ["a", "b", "c", "d", "e"].iter().map(|n| {
        let p = dir.join(format!("{n}.txt"));
        std::fs::write(&p, n).unwrap();
        mojipad_core::file::canonical(&p)
    }).collect();
    let (h, view) = open(cx, &dir.join("data"), files.clone()).await;
    let names = |cx: &mut TestAppContext| -> Vec<String> {
        cx.update(|cx| view.read(cx).tabs(cx).iter().map(|t| t.title.trim_start_matches("● ").to_string()).collect())
    };
    let id_of = |cx: &mut TestAppContext, name: &str| cx.update(|cx| view.read(cx).tab_id(name).unwrap());
    // d has unsaved changes.
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.open_path(files[3].clone(), window, cx))).unwrap();
    cx.update_window(h, |_, window, cx| window.input("!", cx)).unwrap();

    let close = |cx: &mut TestAppContext, name: &str, which: CloseWhich| {
        let id = id_of(cx, name);
        cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.close_tabs(id, which, window, cx))).unwrap();
    };
    close(cx, "c.txt", CloseWhich::Right);
    assert_eq!(names(cx), ["a.txt", "b.txt", "c.txt", "d.txt"], "e closed, d kept (unsaved)");
    close(cx, "b.txt", CloseWhich::Others);
    assert_eq!(names(cx), ["b.txt", "d.txt"]);
    close(cx, "b.txt", CloseWhich::Saved);
    assert_eq!(names(cx), ["d.txt"]);
    // ⌥⌘T on the active tab.
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.open_path(files[0].clone(), window, cx))).unwrap();
    cx.update_window(h, |_, window, cx| window.press("secondary-alt-t", cx)).unwrap();
    assert_eq!(names(cx), ["d.txt", "a.txt"], "the unsaved tab stays");
}

#[gpui_kit::test]
async fn ai_predicts_the_next_edit(cx: &mut TestAppContext) {
    let dir = scratch("next-edit");
    let file = dir.join("a.rs");
    std::fs::write(&file, "fn save(user_id: u32) {\n    check(1);\n    store(user_id);\n}\n").unwrap();
    let (h, view) = open(cx, &dir.join("data"), vec![file.clone()]).await;
    let d = |v: serde_json::Value| format!("data: {v}\n\n");
    let answer = r#"{"line": 3, "old": "user_id", "new": "account_id"}"#;
    let (base, server) = mock_model(vec![d(serde_json::json!({"choices":[{"delta":{"content": answer},"finish_reason":"stop"}]})) + "data: [DONE]\n\n"]);
    cx.update(|cx| view.update(cx, |w, cx| {
        w.set_ai_endpoint("openai", &base, "m", "good", cx);
        w.set_ai_next_edit(true, cx);
    }));
    // Rename the parameter: select "user_id" on line 1, type the new name.
    cx.update(|cx| view.update(cx, |w, cx| w.select_range_for_test(8..15, cx)));
    cx.update_window(h, |_, window, cx| window.input("account_id", cx)).unwrap();
    assert!(wait_for(cx, |cx| cx.update(|cx| view.read(cx).next_edit_shown()).is_some()), "no prediction");
    assert_eq!(cx.update(|cx| view.read(cx).next_edit_shown()), Some((3, "user_id".into(), "account_id".into(), false)));
    let seen = server.join().unwrap();
    assert!(seen[0].contains("fn save(account_id: u32)") && seen[0].contains("user_id"), "{}", seen[0]);

    // Tab goes there (selects it), Tab again makes it.
    cx.update_window(h, |_, window, cx| window.press("tab", cx)).unwrap();
    assert_eq!(cx.update(|cx| view.read(cx).selected_text(cx)), "user_id");
    assert!(cx.update(|cx| view.read(cx).next_edit_shown()).is_some_and(|s| s.3));
    cx.update_window(h, |_, window, cx| window.press("tab", cx)).unwrap();
    let text = cx.update(|cx| view.read(cx).tabs(cx)[0].text.clone());
    assert_eq!(text, "fn save(account_id: u32) {\n    check(1);\n    store(account_id);\n}\n");
    assert!(cx.update(|cx| view.read(cx).next_edit_shown()).is_none());
    // One undo takes the predicted change back.
    cx.update_window(h, |_, window, cx| window.press("secondary-z", cx)).unwrap();
    assert!(cx.update(|cx| view.read(cx).tabs(cx)[0].text.clone()).contains("store(user_id)"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui_kit::test]
async fn ai_suggests_while_typing(cx: &mut TestAppContext) {
    let dir = scratch("inline-ai");
    let file = dir.join("a.rs");
    std::fs::write(&file, "fn main() {\n    \n}\n").unwrap();
    let (h, view) = open(cx, &dir.join("data"), vec![file.clone()]).await;
    let (base, server) = mock_ai(1);
    cx.update(|cx| view.update(cx, |w, cx| {
        w.set_ai_endpoint("openai", &base, "m", "good", cx);
        w.set_ai_inline(true);
        w.set_cursor_offset(16, cx);
    }));
    cx.update_window(h, |_, window, cx| window.input("let x = ", cx)).unwrap();
    // After the pause, one request; its answer shows at the cursor.
    assert!(wait_for(cx, |_| server.is_finished()), "no completion request");
    let seen = server.join().unwrap();
    assert!(seen[0].contains("let x = ⟨CURSOR⟩"), "{}", seen[0]);
    for _ in 0..20 {
        cx.executor().advance_clock(std::time::Duration::from_millis(50));
        cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    // Typing along with it keeps the rest on screen: no second request
    // (the server is gone), and Tab takes what's left.
    cx.update_window(h, |_, window, cx| window.input("co", cx)).unwrap();
    for _ in 0..5 {
        cx.executor().advance_clock(std::time::Duration::from_millis(20));
        cx.run_until_parked();
    }
    cx.update_window(h, |_, window, cx| window.press("tab", cx)).unwrap();
    let text = cx.update(|cx| view.read(cx).tabs(cx)[0].text.clone());
    assert_eq!(text, "fn main() {\n    let x = compute()\n}\n");
}

/// A model server answering each request with the next reply (SSE bodies);
/// returns the request bodies.
fn mock_model(replies: Vec<String>) -> (String, std::thread::JoinHandle<Vec<String>>) {
    use std::io::{Read, Write};
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://127.0.0.1:{}", l.local_addr().unwrap().port());
    let h = std::thread::spawn(move || {
        let mut seen = Vec::new();
        for r in replies {
            let (mut s, _) = l.accept().unwrap();
            let mut req = Vec::new();
            let mut buf = [0u8; 16384];
            loop {
                let n = s.read(&mut buf).unwrap();
                req.extend_from_slice(&buf[..n]);
                let t = String::from_utf8_lossy(&req);
                if let Some(h) = t.find("\r\n\r\n") {
                    let len = t[..h].lines().find_map(|x| x.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap())).unwrap_or(0);
                    if req.len() >= h + 4 + len || n == 0 {
                        break;
                    }
                }
            }
            let t = String::from_utf8_lossy(&req).to_string();
            seen.push(t.split_once("\r\n\r\n").map(|x| x.1.to_string()).unwrap_or_default());
            s.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n{r}").as_bytes()).unwrap();
        }
        seen
    });
    (base, h)
}

#[gpui_kit::test]
async fn status_bar_says_who_changed_the_line(cx: &mut TestAppContext) {
    if std::process::Command::new("git").arg("--version").output().is_err() {
        return;
    }
    let dir = scratch("lineblame");
    let proj = dir.join("proj");
    std::fs::create_dir_all(&proj).unwrap();
    let git = |args: &[&str], who: &str| {
        let ok = std::process::Command::new("git")
            .args(["-c", &format!("user.name={who}"), "-c", "user.email=t@example.com"])
            .args(args)
            .current_dir(&proj)
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
        assert!(ok, "git {args:?}");
    };
    git(&["init", "-q"], "x");
    std::fs::write(proj.join("a.rs"), "fn one() {}\n").unwrap();
    git(&["add", "-A"], "x");
    git(&["commit", "-qm", "Add one"], "Ann");
    std::fs::write(proj.join("a.rs"), "fn one() {}\nfn two() {}\n").unwrap();
    git(&["commit", "-qam", "Add two"], "Bo");
    let (_h, view) = open(cx, &dir.join("data"), vec![proj.join("a.rs")]).await;
    assert!(wait_for(cx, |cx| cx.update(|cx| view.read(cx).status_blame_text(cx)).is_some()), "no blame");
    assert_eq!(cx.update(|cx| view.read(cx).status_blame_text(cx)).unwrap(), "Ann · Add one");
    cx.update(|cx| view.update(cx, |w, cx| w.set_cursor_offset(14, cx)));
    assert_eq!(cx.update(|cx| view.read(cx).status_blame_text(cx)).unwrap(), "Bo · Add two");
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[gpui_kit::test]
async fn pull_request_from_source_control(cx: &mut TestAppContext) {
    use gpui_kit::component::WindowExt as _;
    use std::os::unix::fs::PermissionsExt;
    if std::process::Command::new("git").arg("--version").output().is_err() {
        return;
    }
    let dir = scratch("pr");
    let proj = dir.join("proj");
    std::fs::create_dir_all(&proj).unwrap();
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git").args(["-c", "user.name=T", "-c", "user.email=t@example.com"]).args(args).current_dir(&proj).output().unwrap();
        assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    };
    git(&["init", "-q", "-b", "main"]);
    std::fs::write(proj.join("a.txt"), "a\n").unwrap();
    git(&["add", "-A"]);
    git(&["commit", "-qm", "Start"]);
    let origin = dir.join("origin.git");
    git(&["init", "-q", "--bare", origin.to_str().unwrap()]);
    git(&["remote", "add", "origin", origin.to_str().unwrap()]);
    git(&["remote", "add", "upstream", "https://github.com/someone/proj.git"]);
    git(&["push", "-q", "-u", "origin", "main"]);
    git(&["checkout", "-q", "-b", "fix-typo"]);
    std::fs::write(proj.join("a.txt"), "b\n").unwrap();
    git(&["commit", "-qam", "Fix the typo in a.txt"]);
    let gh = dir.join("gh");
    std::fs::write(&gh, "#!/bin/sh\necho \"$@\" > \"$0.args\"\necho https://github.com/someone/proj/pull/3\n").unwrap();
    std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();
    // SAFETY: only this test runs gh.
    unsafe { std::env::set_var("MOJIPAD_GH", &gh) };

    let (h, view) = open(cx, &dir.join("data"), vec![proj.clone()]).await;
    assert!(
        wait_for(cx, |cx| cx.update(|cx| view.read(cx).source_control_summary()).is_some_and(|s| s.0.as_deref() == Some("fix-typo"))),
        "repo not read"
    );
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.open_pr_dialog_for_test(window, cx))).unwrap();
    assert!(wait_for(cx, |cx| cx.update_window(h, |_, window, cx| window.has_active_dialog(cx)).unwrap()), "no PR dialog");
    cx.update_window(h, |_, window, cx| window.click("pr-create", cx)).unwrap();
    let args_file = dir.join("gh.args");
    assert!(wait_for(cx, |_| args_file.exists()), "gh not run");
    let args = std::fs::read_to_string(&args_file).unwrap();
    assert!(args.starts_with("pr create --title Fix the typo in a.txt --body  --base main"), "{args}");
    // The branch was pushed first.
    let pushed = std::process::Command::new("git").args(["branch", "--list", "fix-typo"]).current_dir(&origin).output().unwrap();
    assert!(String::from_utf8_lossy(&pushed.stdout).contains("fix-typo"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui_kit::test]
async fn http_files_send_requests(cx: &mut TestAppContext) {
    use std::io::{Read, Write};
    let dir = scratch("http");
    std::fs::create_dir_all(&dir).unwrap();
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let server = std::thread::spawn(move || {
        let (mut s, _) = l.accept().unwrap();
        let mut req = Vec::new();
        let mut buf = [0u8; 8192];
        loop {
            let n = s.read(&mut buf).unwrap();
            req.extend_from_slice(&buf[..n]);
            let t = String::from_utf8_lossy(&req);
            if let Some(h) = t.find("\r\n\r\n") {
                let len = t[..h].lines().find_map(|x| x.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap())).unwrap_or(0);
                if req.len() >= h + 4 + len {
                    break;
                }
            }
        }
        s.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{\"ok\":true,\"user\":{\"name\":\"Ann\"}}").unwrap();
        String::from_utf8_lossy(&req).to_string()
    });
    std::fs::write(dir.join("http-client.env.json"), format!(r#"{{"dev": {{"base": "http://127.0.0.1:{port}"}}}}"#)).unwrap();
    let file = dir.join("api.http");
    std::fs::write(&file, "@token = abc\n\n### Who am I\nGET {{base}}/me\nAuthorization: Bearer {{token}}\n").unwrap();
    let (h, view) = open(cx, &dir.join("data"), vec![file.clone()]).await;
    cx.update(|cx| view.update(cx, |w, cx| w.set_cursor_offset(30, cx)));
    cx.update_window(h, |_, window, cx| window.press("secondary-enter", cx)).unwrap();
    assert!(wait_for(cx, |cx| cx.update(|cx| view.read(cx).http_last()).is_some()), "no response");
    let (status, body) = cx.update(|cx| view.read(cx).http_last()).unwrap().unwrap();
    assert_eq!(status, 200);
    assert!(body.contains("\"name\": \"Ann\""), "pretty JSON: {body}");
    let seen = server.join().unwrap();
    assert!(seen.starts_with("GET /me HTTP/1.1") && seen.contains("Authorization: Bearer abc"), "{seen}");
    // The text is untouched (⌘↩ didn't type a line break).
    assert!(!cx.update(|cx| view.read(cx).tabs(cx)[0].dirty));
    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui_kit::test]
async fn csv_files_open_as_a_table(cx: &mut TestAppContext) {
    let dir = scratch("csv");
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("城市.csv");
    let text = "城市,人口（万）,备注\r\n北京,2189,首都\r\n上海,2487,\"经济, 金融中心\"\r\n深圳,1768,\r\n";
    let (gbk, _, _) = GBK.encode(text);
    std::fs::write(&file, &gbk).unwrap();
    let (h, view) = open(cx, &dir.join("data"), vec![file.clone()]).await;
    let table = |cx: &mut TestAppContext| cx.update(|cx| view.read(cx).csv_table(cx));
    assert!(wait_for(cx, |cx| table(cx).is_some_and(|(_, rows)| rows.len() == 3)), "{:?}", table(cx));
    let (header, rows) = table(cx).unwrap();
    assert_eq!(header, ["城市", "人口（万）", "备注"]);
    assert_eq!(rows[1], ["上海", "2487", "经济, 金融中心"]);

    // Filter; sort by population (as numbers), largest first.
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.csv_filter_sort("圳", None, window, cx))).unwrap();
    assert_eq!(table(cx).unwrap().1, [["深圳", "1768", ""]]);
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.csv_filter_sort("", Some((1, false)), window, cx))).unwrap();
    let firsts: Vec<String> = table(cx).unwrap().1.iter().map(|r| r[0].clone()).collect();
    assert_eq!(firsts, ["上海", "北京", "深圳"]);

    // Change a cell (the shown first row is 上海): only that row is rewritten.
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.csv_change_shown(0, 2, "金融中心", window, cx))).unwrap();
    assert!(wait_for(cx, |cx| table(cx).is_some_and(|(_, rows)| rows.iter().any(|r| r[2] == "金融中心"))));
    // The text is hidden: the keyboard isn't left with it (⌘S works).
    assert_eq!(cx.update_window(h, |_, window, cx| view.read(cx).focus_owner(window, cx)).unwrap(), "workspace");
    cx.update_window(h, |_, window, cx| window.press("secondary-s", cx)).unwrap();
    let saved = std::fs::read(&file).unwrap();
    let (back, _, bad) = GBK.decode(&saved);
    assert!(!bad);
    assert_eq!(back, "城市,人口（万）,备注\r\n北京,2189,首都\r\n上海,2487,金融中心\r\n深圳,1768,\r\n", "still GBK, still CRLF, one cell changed");
    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui_kit::test]
async fn pasting_a_screenshot_into_markdown(cx: &mut TestAppContext) {
    let dir = scratch("mdpaste");
    std::fs::create_dir_all(&dir).unwrap();
    let md = dir.join("notes.md");
    std::fs::write(&md, "# Notes\n\n").unwrap();
    let (h, view) = open(cx, &dir.join("data"), vec![md.clone()]).await;
    cx.update(|cx| view.update(cx, |w, cx| w.set_cursor_offset(9, cx)));
    const PNG: [u8; 68] = [137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 4, 0, 0, 0, 181, 28, 12, 2, 0, 0, 0, 11, 73, 68, 65, 84, 120, 218, 99, 100, 96, 0, 0, 0, 6, 0, 2, 48, 129, 208, 47, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130];
    cx.write_to_clipboard(gpui_kit::ClipboardItem::new_image(&gpui_kit::Image::from_bytes(gpui_kit::ImageFormat::Png, PNG.to_vec())));
    cx.update_window(h, |_, window, cx| window.press("secondary-v", cx)).unwrap();
    cx.run_until_parked();
    let text = cx.update(|cx| view.read(cx).tabs(cx)[0].text.clone());
    let link = text.lines().find(|l| l.starts_with("![notes-")).unwrap_or_else(|| panic!("{text:?}")).to_string();
    let file = link.split("](").nth(1).unwrap().trim_end_matches(')');
    assert!(file.starts_with("images/notes-") && file.ends_with(".png"), "{link}");
    assert_eq!(std::fs::read(dir.join(file)).unwrap(), PNG);
    // Text still pastes as text.
    cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string("plain words".into()));
    cx.update_window(h, |_, window, cx| window.press("secondary-v", cx)).unwrap();
    assert!(cx.update(|cx| view.read(cx).tabs(cx)[0].text.clone()).contains("plain words"));
    // Not Markdown: no picture saved.
    let txt = dir.join("a.txt");
    std::fs::write(&txt, "x").unwrap();
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.open_path(txt.clone(), window, cx))).unwrap();
    cx.write_to_clipboard(gpui_kit::ClipboardItem::new_image(&gpui_kit::Image::from_bytes(gpui_kit::ImageFormat::Png, PNG.to_vec())));
    cx.update_window(h, |_, window, cx| window.press("secondary-v", cx)).unwrap();
    cx.run_until_parked();
    assert_eq!(std::fs::read_dir(dir.join("images")).unwrap().count(), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui_kit::test]
async fn chat_box_takes_paste(cx: &mut TestAppContext) {
    let dir = scratch("chatpaste");
    let (h, view) = open(cx, &dir.join("data"), vec![]).await;
    cx.update_window(h, |_, window, cx| window.dispatch_action(Box::new(mojipad::actions::ToggleChat), cx)).unwrap();
    cx.run_until_parked();
    cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string("pasted words".into()));
    cx.update_window(h, |_, window, cx| window.press("secondary-v", cx)).unwrap();
    cx.run_until_parked();
    assert_eq!(cx.update(|cx| view.read(cx).chat_draft(cx)), "pasted words");
    cx.update_window(h, |_, window, cx| {
        window.press("secondary-a", cx);
        window.press("secondary-c", cx);
    })
    .unwrap();
    assert_eq!(cx.read_from_clipboard().and_then(|c| c.text()).as_deref(), Some("pasted words"));

    // A picture (a screenshot, say) is attached, not pasted as text …
    const PNG: [u8; 68] = [137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 4, 0, 0, 0, 181, 28, 12, 2, 0, 0, 0, 11, 73, 68, 65, 84, 120, 218, 99, 100, 96, 0, 0, 0, 6, 0, 2, 48, 129, 208, 47, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130];
    cx.write_to_clipboard(gpui_kit::ClipboardItem::new_image(&gpui_kit::Image::from_bytes(gpui_kit::ImageFormat::Png, PNG.to_vec())));
    cx.update_window(h, |_, window, cx| window.press("secondary-v", cx)).unwrap();
    assert!(wait_for(cx, |cx| cx.update(|cx| view.read(cx).chat_pictures()) == 1), "picture not attached");
    assert_eq!(cx.update(|cx| view.read(cx).chat_draft(cx)), "pasted words");
    // … and so is a picture file copied in the Finder.
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("shot.png");
    std::fs::write(&file, PNG).unwrap();
    cx.write_to_clipboard(gpui_kit::ClipboardItem { entries: vec![gpui_kit::ClipboardEntry::ExternalPaths(gpui_kit::ExternalPaths(vec![file].into()))] });
    cx.update_window(h, |_, window, cx| window.press("secondary-v", cx)).unwrap();
    assert!(wait_for(cx, |cx| cx.update(|cx| view.read(cx).chat_pictures()) == 2), "picture file not attached");

    // Sent with the question, as an image part.
    let d = |v: serde_json::Value| format!("data: {v}\n\n");
    let (base, server) = mock_model(vec![d(serde_json::json!({"choices":[{"delta":{"content":"A dot."},"finish_reason":"stop"}]})) + "data: [DONE]\n\n"]);
    cx.update(|cx| view.update(cx, |w, cx| w.set_ai_endpoint("openai", &base, "m", "good", cx)));
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.chat_ask("What is this?", window, cx))).unwrap();
    assert!(wait_for(cx, |cx| !cx.update(|cx| view.read(cx).chat_busy())), "chat didn't finish");
    let seen = server.join().unwrap();
    assert_eq!(seen[0].matches("data:image/png;base64,").count(), 2, "{}", &seen[0][..seen[0].len().min(600)]);
    assert_eq!(cx.update(|cx| view.read(cx).chat_pictures()), 0, "attachments go with the message");
    let items = cx.update(|cx| view.read(cx).chat_items());
    assert!(matches!(&items[0], mojipad::workspace::ChatItem::Pictures(p) if p.len() == 2), "{items:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Files on a server, with a stand-in for ssh that runs commands here.
#[cfg(unix)]
#[gpui_kit::test]
async fn remote_files_over_ssh(cx: &mut TestAppContext) {
    use gpui_kit::component::WindowExt as _;
    use std::os::unix::fs::PermissionsExt;
    let dir = scratch("remote");
    let server = dir.join("server");
    std::fs::create_dir_all(&server).unwrap();
    let fake = dir.join("fake-ssh");
    std::fs::write(&fake, "#!/bin/sh\nSHELL=/bin/sh; export SHELL\nwhile [ \"$1\" != \"--\" ]; do shift; done\nshift 2\nexec sh -c \"$1\"\n").unwrap();
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
    // SAFETY: only this test runs ssh.
    unsafe {
        std::env::set_var("MOJIPAD_SSH", &fake);
        std::env::set_var("MOJIPAD_REMOTE_LSP", mock_lsp());
    }
    let conf = server.join("app.conf");
    std::fs::write(&conf, "port = 80\n").unwrap();
    let (h, view) = open(cx, &dir.join("data"), vec![]).await;

    // Open ssh://web1/…: read from the server, the tab says where from.
    let url = format!("ssh://web1{}", conf.display());
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.open_path(PathBuf::from(&url), window, cx))).unwrap();
    assert!(wait_for(cx, |cx| cx.update(|cx| view.read(cx).tabs(cx).iter().any(|t| t.title == "app.conf — web1"))), "{:?}", cx.update(|cx| view.read(cx).tabs(cx).iter().map(|t| t.title.clone()).collect::<Vec<_>>()));
    // Edit and save: it goes back to the server.
    cx.update_window(h, |_, window, cx| {
        window.press("secondary-a", cx);
        window.input("port = 8080\n", cx);
        window.press("secondary-s", cx);
    })
    .unwrap();
    assert!(wait_for(cx, |cx| { cx.run_until_parked(); std::fs::read_to_string(&conf).unwrap() == "port = 8080\n" }), "not uploaded: {:?}", std::fs::read_to_string(&conf));

    // Someone changes it on the server: saving asks before overwriting.
    std::thread::sleep(std::time::Duration::from_millis(1100));
    std::fs::write(&conf, "port = 9090\n").unwrap();
    cx.update_window(h, |_, window, cx| {
        window.input("# mine\n", cx);
        window.press("secondary-s", cx);
    })
    .unwrap();
    assert!(wait_for(cx, |cx| cx.update_window(h, |_, window, cx| window.has_active_dialog(cx)).unwrap()), "no conflict question");
    assert_eq!(std::fs::read_to_string(&conf).unwrap(), "port = 9090\n", "the server's change is kept");
    cx.update_window(h, |_, window, cx| window.click("remote-overwrite", cx)).unwrap();
    assert!(wait_for(cx, |cx| { cx.run_until_parked(); std::fs::read_to_string(&conf).unwrap().contains("# mine") }), "overwrite didn't happen");

    // A log on the server: the log view, and following it streams new lines.
    let log = server.join("app.log");
    let body: String = (0..60_000).map(|i| format!("2026-12-11 10:00:00 INFO request {i} handled\n")).collect();
    std::fs::write(&log, &body).unwrap();
    let url = format!("ssh://web1{}", log.display());
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.open_path(PathBuf::from(&url), window, cx))).unwrap();
    assert!(wait_for(cx, |cx| cx.update(|cx| view.read(cx).big_view_state()).is_some_and(|(_, rows, _)| rows > 60_000)), "remote log not in the log view");
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.big_view_toggle_follow(window, cx))).unwrap();
    {
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new().append(true).open(&log).unwrap();
        writeln!(f, "2026-12-11 10:00:01 ERROR from the server").unwrap();
    }
    assert!(
        wait_for(cx, |cx| cx.update(|cx| view.read(cx).big_view_rows(80)).iter().any(|t| t.contains("from the server"))),
        "{:?}",
        cx.update(|cx| view.read(cx).big_view_rows(80)).last()
    );
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.big_view_toggle_follow(window, cx))).unwrap();

    // A folder on the server: its files in the tree (no .git), search runs
    // there, a hit opens the file at its line.
    std::fs::create_dir_all(server.join("site/.git")).unwrap();
    std::fs::create_dir_all(server.join("site/src")).unwrap();
    std::fs::write(server.join("site/src/user.php"), "<?php\n// users\n$user_id = get_user();\n").unwrap();
    std::fs::write(server.join("site/index.php"), "<?php require 'src/user.php';\n").unwrap();
    let url = format!("ssh://web1{}/", server.join("site").display());
    std::fs::create_dir_all(dir.join("data2")).unwrap();
    std::fs::write(dir.join("data2/settings.json"), r#"{"ai_panel_default_open": false, "language_servers": true}"#).unwrap();
    let (h2, view2) = open(cx, &dir.join("data2"), vec![]).await;
    cx.update_window(h2, |_, window, cx| view2.update(cx, |w, cx| w.open_path(PathBuf::from(&url), window, cx))).unwrap();
    assert!(wait_for(cx, |cx| cx.update(|cx| view2.read(cx).tree_rows()) == ["src/", "index.php"]), "{:?}", cx.update(|cx| view2.read(cx).tree_rows()));
    let root = cx.update(|cx| view2.read(cx).folder()).unwrap();
    cx.update_window(h2, |_, window, cx| {
        window.press("secondary-shift-f", cx);
        window.input("USER_ID", cx);
        window.press("enter", cx);
    })
    .unwrap();
    assert!(wait_for(cx, |cx| !cx.update(|cx| view2.read(cx).folder_search_results()).is_empty()), "no remote search results");
    assert_eq!(cx.update(|cx| view2.read(cx).folder_search_results()), [(root.join("src/user.php"), 2, "$user_id = get_user();".to_string())]);
    cx.update_window(h2, |_, window, cx| view2.update(cx, |w, cx| w.open_search_result(0, 0, window, cx))).unwrap();
    assert!(wait_for(cx, |cx| cx.update(|cx| view2.read(cx).selected_text(cx)) == "user_id"), "{:?}", cx.update(|cx| view2.read(cx).selected_text(cx)));
    // New, rename and delete happen on the server, and the tree follows.
    cx.update_window(h2, |_, window, cx| view2.update(cx, |w, cx| w.tree_new(&root, "notes.md", false, window, cx))).unwrap().unwrap();
    assert!(server.join("site/notes.md").is_file());
    let r = cx.update_window(h2, |_, window, cx| view2.update(cx, |w, cx| w.tree_new(&root, "a/b.md", false, window, cx))).unwrap();
    assert!(r.is_err(), "one level at a time on a server");
    cx.update_window(h2, |_, window, cx| view2.update(cx, |w, cx| w.tree_rename(&root.join("src"), "lib", window, cx))).unwrap().unwrap();
    assert!(server.join("site/lib/user.php").is_file() && !server.join("site/src").exists());
    assert!(root.join("lib/user.php").exists(), "the copy follows");
    // The tab of user.php followed too, and still saves to the server.
    assert!(cx.update(|cx| view2.read(cx).tabs(cx).iter().any(|t| t.path.as_deref() == Some(root.join("lib/user.php").as_path()))));
    let r = cx.update_window(h2, |_, window, cx| view2.update(cx, |w, cx| w.tree_rename(&root.join("index.php"), "lib", window, cx))).unwrap();
    assert!(r.is_err(), "not over a folder");
    cx.update_window(h2, |_, window, cx| view2.update(cx, |w, cx| w.delete_remote_for_test(root.join("index.php"), window, cx))).unwrap();
    assert!(wait_for(cx, |_| !server.join("site/index.php").exists()), "not deleted on the server");
    assert!(wait_for(cx, |cx| cx.update(|cx| view2.read(cx).tree_rows()).iter().all(|r| r != "index.php")), "{:?}", cx.update(|cx| view2.read(cx).tree_rows()));

    // The server's language server works on its files: problems come back
    // for the copy here (paths translated both ways).
    std::fs::write(server.join("site/lib/Cargo.toml"), "[package]\n").unwrap();
    std::fs::write(server.join("site/lib/main.rs"), "fn main() {}\nTODO_ERR here\n").unwrap();
    cx.update_window(h2, |_, window, cx| view2.update(cx, |w, cx| w.refresh_remote_folder_for_test(window, cx))).unwrap();
    assert!(wait_for(cx, |_| root.join("lib/main.rs").exists()), "listed");
    cx.update_window(h2, |_, window, cx| view2.update(cx, |w, cx| w.open_path(root.join("lib/main.rs"), window, cx))).unwrap();
    assert!(wait_for(cx, |cx| !cx.update(|cx| view2.read(cx).problems()).is_empty()), "no problems from the server's language server");
    let p = cx.update(|cx| view2.read(cx).problems());
    assert_eq!(p[0].path, root.join("lib/main.rs"), "reported for the local copy");
    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui_kit::test]
async fn logs_filter_by_level_and_jump_to_a_time(cx: &mut TestAppContext) {
    use mojipad_core::logline::Level;
    let dir = scratch("logview");
    std::fs::create_dir_all(&dir).unwrap();
    // ~3 MB: a log this size opens in the log view (other files wait for 64 MB).
    let mut body = String::new();
    for i in 0..50_000u32 {
        let (h, m, s) = (8 + i / 3600, (i / 60) % 60, i % 60);
        let level = match i % 100 {
            7 => "ERROR",
            20 | 21 => "WARN",
            50 => "DEBUG",
            _ => "INFO",
        };
        body.push_str(&format!("2026-12-11 {h:02}:{m:02}:{s:02} {level} request {i} {}\n", if i % 200 == 7 { "healthcheck" } else { "served" }));
        if level == "ERROR" {
            body.push_str("    at handler(app.rs:42)\n");
        }
    }
    let log = dir.join("app.log");
    std::fs::write(&log, &body).unwrap();
    assert!(body.len() > 2 << 20);
    let (h, view) = open(cx, &dir.join("data"), vec![log.clone()]).await;
    let lines = |cx: &mut TestAppContext, n: usize| cx.update(|cx| view.read(cx).big_view_lines(n));
    assert!(wait_for(cx, |cx| cx.update(|cx| view.read(cx).big_view_state()).is_some_and(|(_, rows, _)| rows > 50_000)), "not in the log view");

    // Errors only, without the health checks: each error with its stack line.
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.big_view_filter("", "healthcheck", &[Level::Error], window, cx))).unwrap();
    assert!(wait_for(cx, |cx| !cx.update(|cx| view.read(cx).big_view_filtering())), "filter didn't finish");
    let shown = lines(cx, 4);
    assert_eq!(shown[0].1, "2026-12-11 08:01:47 ERROR request 107 served", "{shown:?}");
    assert_eq!(shown[1], (shown[0].0 + 1, "    at handler(app.rs:42)".to_string()), "line numbers are the file's");
    let (_, total, _) = cx.update(|cx| view.read(cx).big_view_state()).unwrap();
    assert_eq!(total, 250 * 2, "500 errors, half of them health checks, two lines each");

    // Matching text, and back to everything.
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.big_view_filter("request 3999", "", &[], window, cx))).unwrap();
    assert!(wait_for(cx, |cx| !cx.update(|cx| view.read(cx).big_view_filtering())));
    // "request 3999" and "request 39990" … "request 39999".
    let (_, total, _) = cx.update(|cx| view.read(cx).big_view_state()).unwrap();
    assert_eq!(total, 11);
    assert!(lines(cx, 1)[0].1.contains("request 3999 "), "{:?}", lines(cx, 1));

    // Jump to a time (the date comes from the log).
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.big_view_filter("", "", &[], window, cx))).unwrap();
    assert!(cx.update(|cx| view.update(cx, |w, cx| w.big_view_go_to_time("10:00", cx))));
    cx.run_until_parked();
    let at = lines(cx, 40);
    assert!(at.iter().any(|(_, t)| t.starts_with("2026-12-11 10:00:00")), "{:?}", &at[..3]);
    assert!(!cx.update(|cx| view.update(cx, |w, cx| w.big_view_go_to_time("not a time", cx))));

    // Following the end with a filter: new errors show up.
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.big_view_filter("", "", &[Level::Error], window, cx))).unwrap();
    assert!(wait_for(cx, |cx| !cx.update(|cx| view.read(cx).big_view_filtering())));
    cx.update(|cx| view.update(cx, |w, cx| w.big_view_follow(true, cx)));
    {
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new().append(true).open(&log).unwrap();
        writeln!(f, "2026-12-11 23:59:59 ERROR the newest failure").unwrap();
    }
    assert!(
        wait_for(cx, |cx| lines(cx, 400).iter().any(|(_, t)| t.contains("the newest failure"))),
        "{:?}",
        lines(cx, 400).last()
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui_kit::test]
async fn projects_reopen_with_their_files(cx: &mut TestAppContext) {
    let dir = scratch("layout");
    let proj = dir.join("shop");
    std::fs::create_dir_all(proj.join("src")).unwrap();
    std::fs::write(proj.join("src/a.rs"), "fn a() {}\n").unwrap();
    std::fs::write(proj.join("b.txt"), "one\ntwo\nthree\nfour\n").unwrap();
    let proj = mojipad_core::file::canonical(&proj);
    let data = dir.join("data");

    let (h, view) = open(cx, &data, vec![]).await;
    cx.update_window(h, |_, window, cx| {
        view.update(cx, |w, cx| {
            w.open_folder(proj.clone(), window, cx);
            w.toggle_tree_dir(&proj.join("src"), cx);
            w.open_path(proj.join("src/a.rs"), window, cx);
            w.open_path(proj.join("b.txt"), window, cx);
            w.set_cursor_offset(8, cx);
        })
    })
    .unwrap();
    // Unsaved text isn't kept with the project.
    cx.update_window(h, |_, window, cx| window.input("draft ", cx)).unwrap();
    cx.run_until_parked();
    // The window closes (its own session goes with it) …
    cx.update(|cx| view.update(cx, |w, cx| w.close_window_for_test(cx)));
    let _ = std::fs::remove_dir_all(data.join("session"));

    // … and the project opens again in a new one: its files come back.
    let (_, again) = open(cx, &data, vec![proj.clone()]).await;
    cx.run_until_parked();
    cx.update(|cx| {
        let w = again.read(cx);
        let titles: Vec<String> = w.tabs(cx).iter().map(|t| t.title.clone()).collect();
        assert_eq!(titles, ["a.rs", "b.txt"], "the empty start tab makes way");
        assert_eq!(w.tabs(cx)[w.active_index()].title, "b.txt");
        assert_eq!(w.cursor_line(cx), 2);
        assert!(!w.tabs(cx)[1].text.contains("draft"), "unsaved text isn't brought back");
        assert_eq!(w.tree_rows(), ["src/", "  a.rs", "b.txt"], "expanded folders too");
    });
    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui_kit::test]
async fn sidebar_project_rename_and_remove(cx: &mut TestAppContext) {
    let dir = scratch("project-edit");
    let (data, current, repo) = (dir.join("data"), dir.join("current"), dir.join("code/shop"));
    std::fs::create_dir_all(&data).unwrap();
    std::fs::create_dir_all(&current).unwrap();
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    std::fs::write(repo.join("note.txt"), "keep me").unwrap();
    let file = data.join("saved-projects.json");
    let saved = serde_json::json!({"projects":[{"name":"Shop","rootPath":repo,"tags":["work"]}],"gitBaseFolders":[dir.join("code")]});
    std::fs::write(&file, saved.to_string()).unwrap();
    let (h, view) = open(cx, &data, vec![current]).await;
    cx.update_window(h, |_, window, cx| {
        window.click("side-projects", cx);
        window.click(("project-actions", 0usize), cx);
    }).unwrap();
    cx.run_until_parked();
    cx.update_window(h, |_, window, cx| {
        window.press("down", cx);
        window.press("enter", cx);
    }).unwrap();
    cx.run_until_parked();
    cx.update_window(h, |_, window, cx| {
        window.press("secondary-a", cx);
        window.input("新名称", cx);
        window.click("project-ok", cx);
    }).unwrap();
    let read = || mojipad_core::projects::ProjectList::load(&file).unwrap();
    assert_eq!(read().projects[0].name, "新名称");
    assert_eq!(read().projects[0].tags, ["work"]);
    // A display name is not confirmation of the directory name.
    cx.update_window(h, |_, window, cx| window.click(("project-actions", 0usize), cx)).unwrap();
    cx.run_until_parked();
    cx.update_window(h, |_, window, cx| {
        window.press("up", cx);
        window.press("enter", cx);
    }).unwrap();
    cx.run_until_parked();
    cx.update_window(h, |_, window, cx| {
        window.input("新名称", cx);
        window.click("project-trash", cx);
        window.click("project-trash-cancel", cx);
    }).unwrap();
    assert_eq!(read().projects.len(), 1);
    assert!(repo.join("note.txt").is_file());
    for action in ["project-cancel", "project-remove"] {
        assert_eq!(read().projects.len(), 1);
        cx.update_window(h, |_, window, cx| window.right_click(("project-row", 0usize), cx)).unwrap();
        cx.run_until_parked();
        cx.update_window(h, |_, window, cx| {
            window.press("up", cx);
            window.press("up", cx);
            window.press("enter", cx);
        }).unwrap();
        cx.run_until_parked();
        cx.update_window(h, |_, window, cx| window.click(action, cx)).unwrap();
    }
    assert!(read().projects.is_empty());
    assert_eq!(std::fs::read_to_string(repo.join("note.txt")).unwrap(), "keep me");
    cx.update_window(h, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find(("project-row", 0usize)).is_none());
        view.update(cx, |w, cx| w.open_project_switcher(window, cx));
    }).unwrap();
    assert!(cx.update(|cx| view.read(cx).quick_rows()).is_empty());
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.save_project("Back", &repo, window, cx))).unwrap();
    assert_eq!(cx.update(|cx| view.read(cx).quick_rows())[0].0, "Back");
    assert!(read().excluded_folders.is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui_kit::test]
async fn sidebar_groups_and_previous_project(cx: &mut TestAppContext) {
    let dir = scratch("project-group");
    let data = dir.join("data");
    let (current, api, web) = (dir.join("current"), dir.join("api"), dir.join("web"));
    for path in [&data, &current, &api, &web] {
        std::fs::create_dir_all(path).unwrap();
    }
    let saved = serde_json::json!({"projects":[{"name":"rust/camp/api","rootPath":api},{"name":"rust/camp/web","rootPath":web}]});
    std::fs::write(data.join("saved-projects.json"), saved.to_string()).unwrap();
    let (h, view) = open(cx, &data, vec![current.clone()]).await;
    cx.update_window(h, |_, window, cx| {
        window.click("side-projects", cx);
        window.click(("project-group", 0usize), cx);
        window.render_frame(cx);
        assert!(window.try_find(("project-row", 2usize)).is_some());
        window.click(("project-group", 0usize), cx);
        window.click("side-projects", cx);
        window.input("camp/web", cx);
    }).unwrap();
    cx.update_window(h, |_, window, cx| window.click(("project-here", 0usize), cx)).unwrap();
    assert_eq!(cx.update(|cx| view.read(cx).folder()), Some(mojipad_core::file::canonical(&web)));
    for target in [current, web] {
        cx.update_window(h, |_, window, cx| window.press("secondary-alt-shift-p", cx)).unwrap();
        assert_eq!(cx.update(|cx| view.read(cx).folder()), Some(mojipad_core::file::canonical(&target)));
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui_kit::test]
async fn sidebar_projects_and_outline(cx: &mut TestAppContext) {
    use mojipad::windows;
    let dir = scratch("side-projects");
    let (a, b, c) = (dir.join("alpha"), dir.join("beta"), dir.join("gamma"));
    for path in [&a, &b, &c] {
        std::fs::create_dir_all(path).unwrap();
    }
    std::fs::write(a.join("main.py"), "class Shop:\n    def cart(self):\n        return 1\n").unwrap();
    let data = dir.join("data");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::write(data.join("settings.json"), r#"{"ai_panel_default_open": false, "language_servers":false}"#).unwrap();
    let saved = serde_json::json!({"importedFromVSCode":true,"projects":[
        {"name":"Beta","rootPath":b,"tags":["work"]},
        {"name":"Gamma","rootPath":c}
    ]});
    std::fs::write(data.join("saved-projects.json"), saved.to_string()).unwrap();
    cx.update(|cx| {
        gpui_kit::init(cx);
        mojipad::actions::init(cx);
    });
    cx.update(|cx| windows::launch(data, vec![a.clone()], cx)).await;
    cx.run_until_parked();
    let view = cx.update(|cx| windows::workspaces(cx).remove(0));
    let h = cx.update(|cx| windows::window_of(&view, cx)).unwrap();
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.open_path(a.join("main.py"), window, cx))).unwrap();
    cx.update_window(h, |_, window, cx| {
        window.click("side-outline", cx);
        window.click(("outline-row", 1usize), cx);
        assert_eq!(view.read(cx).selected_text(cx), "cart");
        window.click("side-projects", cx);
        window.render_frame(cx);
        window.input("gamma", cx);
    }).unwrap();
    cx.update_window(h, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find(("project-new", 1usize)).is_none());
        window.click(("project-new", 0usize), cx);
    }).unwrap();
    cx.run_until_parked();
    assert_eq!(cx.update(|cx| windows::count(cx)), 2);
    assert_eq!(cx.update(|cx| view.read(cx).folder()), Some(mojipad_core::file::canonical(&a)));
    assert!(cx.update(|cx| windows::workspaces(cx).iter().any(|v| v.read(cx).folder() == Some(mojipad_core::file::canonical(&c)))));
    cx.update_window(h, |_, window, cx| {
        window.click("side-projects", cx);
        window.press("secondary-a", cx);
        window.input("#work", cx);
    }).unwrap();
    cx.update_window(h, |_, window, cx| {
        window.click(("project-here", 0usize), cx);
    }).unwrap();
    cx.run_until_parked();
    assert_eq!(cx.update(|cx| windows::count(cx)), 2);
    assert_eq!(cx.update(|cx| view.read(cx).folder()), Some(mojipad_core::file::canonical(&b)));
    cx.update_window(h, |_, window, cx| {
        window.click("side-projects", cx);
        window.input("alpha", cx);
    }).unwrap();
    cx.update_window(h, |_, window, cx| {
        window.click(("project-here", 0usize), cx);
    }).unwrap();
    assert_eq!(cx.update(|cx| view.read(cx).tabs(cx)[0].path.clone()), Some(mojipad_core::file::canonical(&a.join("main.py"))));
    cx.update_window(h, |_, window, cx| window.input("draft", cx)).unwrap();
    cx.update_window(h, |_, window, cx| {
        window.click("side-projects", cx);
        window.click(("project-here", 0usize), cx);
    }).unwrap();
    assert_eq!(cx.update(|cx| view.read(cx).folder()), Some(mojipad_core::file::canonical(&a)));
    assert_eq!(cx.update(|cx| view.read(cx).unsaved_count()), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui_kit::test]
async fn sidebar_tab_visibility(cx: &mut TestAppContext) {
    let dir = scratch("side-visibility");
    let root = dir.join("code");
    std::fs::create_dir_all(&root).unwrap();
    let (h, _) = open(cx, &dir.join("data"), vec![root]).await;
    cx.update_window(h, |_, window, cx| window.right_click("side-files", cx)).unwrap();
    cx.run_until_parked();
    cx.update_window(h, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("popup-menu").is_some());
        window.press("up", cx);
        window.press("enter", cx);
        window.render_frame(cx);
        assert!(window.try_find("side-outline").is_none());
        assert!(window.try_find("side-files").is_some());
    }).unwrap();
    let settings: serde_json::Value = serde_json::from_slice(&std::fs::read(dir.join("data/settings.json")).unwrap()).unwrap();
    assert_eq!(settings["hidden_sidebar_tabs"], serde_json::json!(["outline"]));
    cx.update_window(h, |_, window, cx| window.right_click("side-problems", cx)).unwrap();
    cx.run_until_parked();
    cx.update_window(h, |_, window, cx| {
        window.press("up", cx);
        window.press("enter", cx);
        window.render_frame(cx);
        assert!(window.try_find("side-outline").is_some());
    }).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui_kit::test]
async fn switch_project_long_list(cx: &mut TestAppContext) {
    let dir = scratch("many-projects");
    let projects: Vec<_> = (0..25).map(|i| {
        let name = format!("project-{i:02}");
        let root = dir.join(&name);
        std::fs::create_dir_all(&root).unwrap();
        serde_json::json!({"name": name, "rootPath": root})
    }).collect();
    std::fs::write(dir.join("saved-projects.json"), serde_json::json!({"projects": projects}).to_string()).unwrap();
    let (h, view) = open(cx, &dir, vec![]).await;
    cx.update_window(h, |_, window, cx| {
        window.click("switch-project", cx);
        window.press("up", cx);
        window.render_frame(cx);
        window.click(("quick-row", 24usize), cx);
    }).unwrap();
    assert_eq!(cx.update(|cx| view.read(cx).folder()), Some(mojipad_core::file::canonical(&dir.join("project-24"))));
    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui_kit::test]
async fn switch_project(cx: &mut TestAppContext) {
    let dir = scratch("projects");
    let code = dir.join("code");
    for p in ["alpha-site", "beta-app", "group/gamma/.git", "group/delta/.git", "vscode-api"] {
        std::fs::create_dir_all(code.join(p)).unwrap();
    }
    let c = |p: &str| mojipad_core::file::canonical(&code.join(p));
    let (a, b) = (c("alpha-site"), c("beta-app"));
    let (h, view) = open(cx, &dir.join("data"), vec![]).await;
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.open_folder(a.clone(), window, cx))).unwrap();
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.open_folder(b.clone(), window, cx))).unwrap();
    assert_eq!(cx.update(|cx| view.read(cx).folder()), Some(b.clone()));

    // Save the open folder under a name; import a VS Code Project Manager list
    // with a project and a Git base folder.
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.save_project("Beta (work)", &b, window, cx))).unwrap();
    let user = dir.join("vscode/User");
    let store = user.join("globalStorage/alefragnani.project-manager");
    std::fs::create_dir_all(&store).unwrap();
    let api = c("vscode-api").to_string_lossy().replace('\\', "/");
    std::fs::write(store.join("projects.json"), format!(r#"[{{"name":"go/api","rootPath":"{api}","paths":[],"tags":["work"],"enabled":true}}]"#)).unwrap();
    let base = code.join("group").to_string_lossy().replace('\\', "\\\\");
    std::fs::write(user.join("settings.json"), format!("{{ \"projectManager.git.baseFolders\": [\"{base}\"] }}")).unwrap();
    let found = mojipad_core::projects::read_vscode("VS Code", &user).unwrap();
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.import_projects(&[found], true, window, cx))).unwrap();

    cx.update_window(h, |_, window, cx| window.press("secondary-alt-p", cx)).unwrap();
    let names = |cx: &mut TestAppContext| cx.update(|cx| view.read(cx).quick_rows()).into_iter().map(|r| r.0).collect::<Vec<_>>();
    // Saved projects, then folders opened before, then repositories found (in the background).
    assert!(wait_for(cx, |cx| names(cx).len() == 4), "{:?}", names(cx));
    assert_eq!(names(cx), ["go/api", "alpha-site", "delta", "gamma"], "the current project isn't listed");
    let rows = cx.update(|cx| view.read(cx).quick_rows());
    assert!(rows[0].1.contains("#work"), "{rows:?}");
    assert!(rows[2].1.ends_with("· Git"), "{rows:?}");

    cx.update_window(h, |_, window, cx| window.input("#work", cx)).unwrap();
    assert_eq!(names(cx), ["go/api"]);
    cx.update_window(h, |_, window, cx| {
        window.press("escape", cx);
        window.press("secondary-alt-p", cx);
        window.input("vscode-api", cx);
    }).unwrap();
    assert_eq!(names(cx), ["go/api"]);
    cx.update_window(h, |_, window, cx| {
        window.press("escape", cx);
        window.press("secondary-alt-p", cx);
    }).unwrap();

    cx.update_window(h, |_, window, cx| {
        window.input("gam", cx);
        window.press("enter", cx);
    })
    .unwrap();
    assert_eq!(cx.update(|cx| view.read(cx).folder()), Some(c("group/gamma")));
    // Now Beta is a saved project that isn't open: listed by its name.
    cx.update_window(h, |_, window, cx| window.press("secondary-alt-p", cx)).unwrap();
    assert!(wait_for(cx, |cx| names(cx).contains(&"Beta (work)".to_string())), "{:?}", names(cx));
    let saved = std::fs::read_to_string(dir.join("data/saved-projects.json")).unwrap();
    assert!(saved.contains("\"Beta (work)\"") && saved.contains("\"go/api\"") && saved.contains("gitBaseFolders"), "{saved}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui_kit::test]
async fn ai_chat_manages_projects(cx: &mut TestAppContext) {
    let dir = scratch("aiprojects");
    for p in ["code/shop/.git/logs", "code/blog"] {
        std::fs::create_dir_all(dir.join(p)).unwrap();
    }
    std::fs::write(dir.join("code/shop/.git/logs/HEAD"), "x").unwrap();
    let shop = mojipad_core::file::canonical(&dir.join("code/shop"));
    let blog = mojipad_core::file::canonical(&dir.join("code/blog"));
    let (h, view) = open(cx, &dir.join("data"), vec![]).await;
    // No folder open: the Mojipad tools work anyway.
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.open_folder(blog.clone(), window, cx))).unwrap();
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.close_folder_for_test(window, cx))).unwrap();

    let d = |v: serde_json::Value| format!("data: {v}\n\n");
    let call = |id: &str, name: &str, args: serde_json::Value| {
        d(serde_json::json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":id,"function":{"name":name,"arguments":args.to_string()}}]},"finish_reason":"tool_calls"}]})) + "data: [DONE]\n\n"
    };
    let shop_s = shop.to_string_lossy().to_string();
    let (base, server) = mock_model(vec![
        call("c1", "list_projects", serde_json::json!({})),
        call("c2", "update_projects", serde_json::json!({"add":[{"path": shop_s, "name":"Shop", "tags":["work"]}]})),
        d(serde_json::json!({"choices":[{"delta":{"content":"Saved Shop."},"finish_reason":"stop"}]})) + "data: [DONE]\n\n",
    ]);
    cx.update(|cx| view.update(cx, |w, cx| w.set_ai_endpoint("openai", &base, "m", "good", cx)));
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.chat_ask("Save the project I use", window, cx))).unwrap();
    assert!(wait_for(cx, |cx| cx.update(|cx| view.read(cx).tabs(cx).iter().any(|t| t.title.starts_with("✻")))), "no proposed change");
    let file = dir.join("data/saved-projects.json");
    assert!(!file.exists(), "nothing written before accepting");
    cx.update_window(h, |_, window, cx| window.click("ide-accept", cx)).unwrap();
    assert!(wait_for(cx, |cx| !cx.update(|cx| view.read(cx).chat_busy())), "chat didn't finish");
    let saved = std::fs::read_to_string(&file).unwrap();
    assert!(saved.contains("\"Shop\"") && saved.contains("work"), "{saved}");

    let seen = server.join().unwrap();
    assert!(seen[0].contains("\"list_projects\"") && seen[0].contains("\"update_projects\""), "the tools are offered without a folder");
    // What list_projects told the model: the opened folder and the repository's activity.
    let listed: serde_json::Value = serde_json::from_str(&seen[1]).unwrap();
    let result = listed["messages"].as_array().unwrap().iter().find(|m| m["role"] == "tool").unwrap()["content"].as_str().unwrap().to_string();
    assert!(result.contains("\"source\":\"opened\"") && result.contains("blog"), "{result}");
    assert!(seen[2].contains("accepted"), "{}", seen[2]);

    // The switcher has it, by name.
    cx.update_window(h, |_, window, cx| window.press("secondary-alt-p", cx)).unwrap();
    assert!(wait_for(cx, |cx| cx.update(|cx| view.read(cx).quick_rows()).iter().any(|r| r.0 == "Shop" && r.1.contains("#work"))), "{:?}", cx.update(|cx| view.read(cx).quick_rows()));
    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui_kit::test]
async fn ai_chat_reads_and_edits_with_approval(cx: &mut TestAppContext) {
    use mojipad::workspace::{ChatItem, ChatToolState};
    let dir = scratch("chat");
    let proj = mojipad_core::file::canonical(&dir.join("proj"));
    std::fs::create_dir_all(&proj).unwrap();
    let proj = mojipad_core::file::canonical(&proj);
    std::fs::write(proj.join("a.txt"), "hello\n").unwrap();
    let (h, view) = open(cx, &dir.join("data"), vec![]).await;
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.open_folder(proj.clone(), window, cx))).unwrap();

    let d = |v: serde_json::Value| format!("data: {v}\n\n");
    let call = |id: &str, name: &str, args: serde_json::Value| {
        d(serde_json::json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":id,"function":{"name":name,"arguments":args.to_string()}}]},"finish_reason":"tool_calls"}]})) + "data: [DONE]\n\n"
    };
    let (base, server) = mock_model(vec![
        call("c1", "read_file", serde_json::json!({"path":"a.txt"})),
        call("c2", "edit_file", serde_json::json!({"path":"a.txt","old_text":"hello","new_text":"hello world"})),
        d(serde_json::json!({"choices":[{"delta":{"content":"Done: it now says **hello world**."},"finish_reason":"stop"}]})) + "data: [DONE]\n\n",
    ]);
    cx.update(|cx| view.update(cx, |w, cx| w.set_ai_endpoint("openai", &base, "m", "good", cx)));
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.chat_ask("Say hello world in a.txt", window, cx))).unwrap();

    // The edit waits for the user: accept it.
    assert!(wait_for(cx, |cx| cx.update(|cx| view.read(cx).tabs(cx).iter().any(|t| t.title.starts_with("✻")))), "no proposed change");
    assert_eq!(std::fs::read_to_string(proj.join("a.txt")).unwrap(), "hello\n", "nothing written before accepting");
    cx.update_window(h, |_, window, cx| window.click("ide-accept", cx)).unwrap();
    assert!(wait_for(cx, |cx| !cx.update(|cx| view.read(cx).chat_busy())), "chat didn't finish");

    assert_eq!(std::fs::read_to_string(proj.join("a.txt")).unwrap(), "hello world\n");
    let items = cx.update(|cx| view.read(cx).chat_items());
    assert!(items.contains(&ChatItem::Tool { label: if mojipad::i18n::is_zh() { "读取 a.txt" } else { "Read a.txt" }.into(), state: ChatToolState::Done }), "{items:?}");
    assert!(items.iter().any(|i| matches!(i, ChatItem::Tool { state: ChatToolState::Accepted, .. })), "{items:?}");
    assert_eq!(items.last(), Some(&ChatItem::Assistant("Done: it now says **hello world**.".into())));
    let seen = server.join().unwrap();
    assert!(seen[1].contains("1| hello"), "the file went back to the model: {}", seen[1]);
    assert!(seen[2].contains("accepted"), "{}", seen[2]);
}

#[gpui_kit::test]
async fn replace_in_folder_keeps_encodings(cx: &mut TestAppContext) {
    let dir = scratch("replace-folder");
    std::fs::write(dir.join("a.txt"), "联系管理员\n").unwrap();
    std::fs::write(dir.join("b.txt"), GBK.encode("请联系管理员\r\n").0).unwrap();
    std::fs::write(dir.join("c.txt"), "管理员在\n").unwrap();
    let dir = mojipad_core::file::canonical(&dir);
    let (h, view) = open(cx, &dir.join("data"), vec![dir.join("c.txt")]).await;
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.open_folder(dir.clone(), window, cx))).unwrap();
    cx.update_window(h, |_, window, cx| {
        window.press("secondary-shift-f", cx);
        window.input("管理员", cx);
        window.press("enter", cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(cx.update(|cx| view.read(cx).folder_search_results()).len(), 3);
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.replace_in_folder("老师", window, cx))).unwrap();
    cx.run_until_parked();
    assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "联系老师\n");
    assert_eq!(std::fs::read(dir.join("b.txt")).unwrap(), GBK.encode("请联系老师\r\n").0.to_vec(), "still GBK with CRLF");
    // The open file changed in its editor (unsaved), not on disk.
    assert_eq!(std::fs::read_to_string(dir.join("c.txt")).unwrap(), "管理员在\n");
    let c = cx.update(|cx| view.read(cx).tabs(cx).into_iter().find(|t| t.title == "c.txt").unwrap());
    assert_eq!((c.text.as_str(), c.dirty), ("老师在\n", true));
    // Searching again (on disk): only the unsaved file still has it.
    let left: Vec<PathBuf> = cx.update(|cx| view.read(cx).folder_search_results()).into_iter().map(|r| r.0).collect();
    assert_eq!(left, vec![dir.join("c.txt")]);
}

#[gpui_kit::test]
async fn path_bar_symbols(cx: &mut TestAppContext) {
    let dir = scratch("crumbs");
    let file = dir.join("a.rs");
    let src = "struct Cart;\n\nimpl Cart {\n    fn total(&self) -> u32 {\n        let x = 1;\n        x\n    }\n}\n\nfn main() {}\n";
    std::fs::write(&file, src).unwrap();
    let (_h, view) = open(cx, &dir.join("data"), vec![file]).await;
    let at = src.find("let x").unwrap();
    cx.update(|cx| view.update(cx, |w, cx| w.set_cursor_offset(at, cx)));
    let syms = cx.update(|cx| view.update(cx, |w, cx| w.crumb_symbols(cx)));
    assert_eq!(syms.last().map(String::as_str), Some("total"), "{syms:?}");
    let at = src.find("fn main").unwrap() + 4;
    cx.update(|cx| view.update(cx, |w, cx| w.set_cursor_offset(at, cx)));
    assert_eq!(cx.update(|cx| view.update(cx, |w, cx| w.crumb_symbols(cx))), vec!["main"]);
}


#[gpui_kit::test]
async fn large_files_open_in_their_own_view(cx: &mut TestAppContext) {
    let dir = scratch("bigview");
    let file = dir.join("server.log");
    // ~70 MB: over the editor's limit.
    let line = "2026-12-10T10:00:00Z INFO request handled in 12 ms 中文日志\n";
    let n = 70 * 1024 * 1024 / line.len();
    let mut body = String::with_capacity(n * line.len());
    for i in 0..n {
        if i % 250_000 == 123 {
            body.push_str("2026-12-10T10:00:01Z ERROR disk full\n");
        } else {
            body.push_str(line);
        }
    }
    std::fs::write(&file, &body).unwrap();
    drop(body);
    let (h, view) = open(cx, &dir.join("data"), vec![file.clone()]).await;
    let state = |cx: &mut TestAppContext| cx.update(|cx| view.read(cx).big_view_state());
    assert!(state(cx).is_some(), "not in the large-file view");
    assert!(wait_for(cx, |cx| state(cx).is_some_and(|s| s.1 == n as u64 + 1)), "indexing didn't finish: {:?}", state(cx));
    let rows = cx.update(|cx| view.read(cx).big_view_rows(2));
    assert_eq!(rows[0], line.trim_end());
    cx.update_window(h, |_, window, cx| window.render_frame(cx)).unwrap();

    // Go to a line deep in the file.
    cx.update(|cx| view.update(cx, |w, cx| w.big_view_go_to(1_000_000, cx)));
    let top = state(cx).unwrap().0;
    assert!(top > 900_000 && top < 1_000_000, "{top}");
    cx.update_window(h, |_, window, cx| window.render_frame(cx)).unwrap();

    // Find: every ERROR, the view jumps to the first.
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.big_view_find("error", window, cx))).unwrap();
    let errors = n.div_ceil(250_000) as u64;
    assert!(wait_for(cx, |cx| state(cx).is_some_and(|s| s.2 == errors)), "{:?}", state(cx));
    assert!(wait_for(cx, |cx| state(cx).is_some_and(|s| s.0 <= 123)), "didn't jump to the first match: {:?}", state(cx));
    cx.update_window(h, |_, window, cx| window.render_frame(cx)).unwrap();

    // Copy two rows.
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.big_view_copy(123, 124, window, cx))).unwrap();
    let copied = cx.update(|cx| cx.read_from_clipboard().and_then(|c| c.text())).unwrap_or_default();
    assert_eq!(copied, format!("2026-12-10T10:00:01Z ERROR disk full\n{}", line.trim_end()));

    // Follow the end while the log grows.
    cx.update_window(h, |_, window, cx| window.click("big-follow", cx)).unwrap();
    std::fs::OpenOptions::new().append(true).open(&file).and_then(|mut f| std::io::Write::write_all(&mut f, b"appended 1\nappended 2\n")).unwrap();
    assert!(wait_for(cx, |cx| state(cx).is_some_and(|s| s.1 == n as u64 + 3)), "growth not seen: {:?}", state(cx));
    assert!(wait_for(cx, |cx| cx.update(|cx| view.read(cx).big_view_rows(60)).iter().any(|r| r == "appended 2")), "not at the end");

    // Open in the editor after all.
    cx.update_window(h, |_, window, cx| window.click("big-edit", cx)).unwrap();
    assert!(state(cx).is_none());
    let text_len = cx.update(|cx| view.read(cx).tabs(cx).last().map(|t| t.text.len()).unwrap_or(0));
    assert_eq!(text_len as u64, std::fs::metadata(&file).unwrap().len());
    let _ = std::fs::remove_dir_all(&dir);
}

/// Bytes the allocator has handed out and not got back (macOS).
#[cfg(target_os = "macos")]
fn heap_mb() -> i64 {
    #[repr(C)]
    #[derive(Default)]
    struct Stats {
        blocks_in_use: u32,
        size_in_use: usize,
        max_size_in_use: usize,
        size_allocated: usize,
    }
    unsafe extern "C" {
        fn malloc_zone_statistics(zone: *mut std::ffi::c_void, stats: *mut Stats);
    }
    let mut st = Stats::default();
    // SAFETY: a null zone means all zones; `st` is a valid out-pointer.
    unsafe { malloc_zone_statistics(std::ptr::null_mut(), &mut st) };
    (st.size_in_use / (1 << 20)) as i64
}

#[cfg(target_os = "macos")]
/// Memory and time to open a big file (run by hand:
/// `cargo test --release --test ui big_file_cost -- --ignored --nocapture`).
#[gpui_kit::test]
#[ignore]
async fn big_file_cost(cx: &mut TestAppContext) {
    let rss = heap_mb;
    let mb: usize = std::env::var("MOJIPAD_BIG_MB").ok().and_then(|v| v.parse().ok()).unwrap_or(100);
    let dir = scratch("bigcost");
    let file = dir.join("big.log");
    let line = "2026-12-10T10:00:00Z INFO request handled in 12 ms 中文日志 some more text here\n";
    std::fs::write(&file, line.repeat(mb * 1024 * 1024 / line.len())).unwrap();
    let (h, view) = open(cx, &dir.join("data"), vec![]).await;
    let base = rss();
    let t = std::time::Instant::now();
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.open_path(file.clone(), window, cx))).unwrap();
    let opened = t.elapsed();
    let after_open = rss();
    for _ in 0..3 {
        cx.update_window(h, |_, window, cx| window.render_frame(cx)).unwrap();
        cx.run_until_parked();
    }
    let first_frame = t.elapsed();
    let after_frame = rss();
    for _ in 0..20 {
        cx.executor().advance_clock(std::time::Duration::from_millis(200));
        cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    println!("file {mb} MB: open {opened:?}, first frame {first_frame:?}; heap base {base} MB, +{} after open, +{} after frame, +{} settled", after_open - base, after_frame - base, rss() - base);
    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui_kit::test]
async fn merge_conflicts_all_at_once_side_by_side_and_by_ai(cx: &mut TestAppContext) {
    let dir = scratch("conflicts-more");
    let file = dir.join("m.rs");
    let text = "fn a() {\n<<<<<<< HEAD\n    one(1);\n=======\n    one(2);\n>>>>>>> topic\n}\nfn b() {\n<<<<<<< HEAD\n    two(x);\n=======\n    two(y);\n    log();\n>>>>>>> topic\n}\n";
    std::fs::write(&file, text).unwrap();
    let (h, view) = open(cx, &dir.join("data"), vec![file.clone()]).await;
    cx.run_until_parked();
    cx.update(|cx| assert_eq!(view.read(cx).conflict_count(), 2));

    // All incoming, one undo step.
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.keep_all_conflicts(false, window, cx))).unwrap();
    cx.update(|cx| {
        let w = view.read(cx);
        assert_eq!(w.conflict_count(), 0);
        assert_eq!(w.tabs(cx)[0].text, "fn a() {\n    one(2);\n}\nfn b() {\n    two(y);\n    log();\n}\n");
    });
    cx.update_window(h, |_, window, cx| window.press("secondary-z", cx)).unwrap();
    cx.run_until_parked();
    cx.update(|cx| assert_eq!(view.read(cx).tabs(cx)[0].text, text));
    assert!(wait_for(cx, |cx| cx.update(|cx| view.read(cx).conflict_count()) == 2), "conflicts not found again");

    // The second conflict side by side.
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.set_caret_line(9, window, cx))).unwrap();
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.compare_conflict(window, cx))).unwrap();
    cx.update(|cx| {
        let w = view.read(cx);
        assert_eq!(w.compare_changes(), Some(1));
        assert_eq!(w.tabs(cx)[w.active_index()].text, "    two(y);\n    log();\n");
        assert!(w.tabs(cx)[w.active_index()].title.contains("topic"), "{}", w.tabs(cx)[w.active_index()].title);
    });
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.activate_tab(0, window, cx))).unwrap();

    // The AI merges the second one.
    let d = |v: serde_json::Value| format!("data: {v}\n\n");
    let merged = "```rust\n    two(x, y);\n    log();\n```";
    let (base, server) = mock_model(vec![d(serde_json::json!({"choices":[{"delta":{"content": merged},"finish_reason":"stop"}]})) + "data: [DONE]\n\n"]);
    cx.update(|cx| view.update(cx, |w, cx| w.set_ai_endpoint("openai", &base, "m", "good", cx)));
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.set_caret_line(9, window, cx))).unwrap();
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.ai_merge_conflict(window, cx))).unwrap();
    assert!(wait_for(cx, |cx| cx.update(|cx| view.read(cx).conflict_count()) == 1), "not merged");
    cx.update(|cx| assert_eq!(view.read(cx).tabs(cx)[0].text, "fn a() {\n<<<<<<< HEAD\n    one(1);\n=======\n    one(2);\n>>>>>>> topic\n}\nfn b() {\n    two(x, y);\n    log();\n}\n"));
    let seen = server.join().unwrap();
    assert!(seen[0].contains("two(x)") && seen[0].contains("two(y)") && seen[0].contains("fn b()"), "{}", seen[0]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui_kit::test]
async fn sqlite_databases_open_as_tables(cx: &mut TestAppContext) {
    let dir = scratch("sqlite");
    std::fs::create_dir_all(&dir).unwrap();
    let db = dir.join("shop.db");
    {
        let c = mojipad_core::rusqlite::Connection::open(&db).unwrap();
        c.execute_batch("CREATE TABLE orders(id INTEGER PRIMARY KEY, city TEXT, total REAL); INSERT INTO orders(city, total) VALUES ('北京', 120.5), ('上海', 99), ('深圳', NULL); CREATE TABLE notes(t TEXT);").unwrap();
    }
    let (h, view) = open(cx, &dir.join("data"), vec![db.clone()]).await;
    let state = |cx: &mut TestAppContext| cx.update(|cx| view.read(cx).data_state(cx));
    assert!(wait_for(cx, |cx| cx.update(|cx| !view.read(cx).data_busy())), "never loaded");
    let (tables, header, rows, err) = state(cx).expect("a data tab");
    assert_eq!((tables, err), (vec!["notes".to_string(), "orders".to_string()], None));
    // The first table with rows is shown; run SQL on it.
    assert_eq!((header, rows.len()), (vec!["id".to_string(), "city".to_string(), "total".to_string()], 3));
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.data_query("SELECT city, total FROM orders ORDER BY total DESC", window, cx))).unwrap();
    assert!(wait_for(cx, |cx| state(cx).is_some_and(|s| s.2.len() == 3)), "{:?}", state(cx));
    assert_eq!(state(cx).unwrap().2, [["北京", "120.5"], ["上海", "99"], ["深圳", "NULL"]]);
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.data_filter("上", window, cx))).unwrap();
    assert_eq!(state(cx).unwrap().2, [["上海", "99"]]);
    // Read-only: a change is refused, the file is untouched.
    let before = std::fs::read(&db).unwrap();
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.data_query("DELETE FROM orders", window, cx))).unwrap();
    assert!(wait_for(cx, |cx| state(cx).is_some_and(|s| s.3.is_some())), "no error shown");
    assert_eq!(std::fs::read(&db).unwrap(), before);
    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui_kit::test]
async fn json_files_show_a_tree_filtered_with_jq(cx: &mut TestAppContext) {
    let dir = scratch("jsontree");
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("shop.json");
    std::fs::write(&file, "{\n  // JSONC is fine\n  \"name\": \"小店\",\n  \"items\": [\n    {\"id\": 1, \"price\": 5},\n    {\"id\": 2, \"price\": 12.5},\n  ],\n  \"open\": true\n}\n").unwrap();
    let (h, view) = open(cx, &dir.join("data"), vec![file.clone()]).await;
    // Text only at first; ⇧⌘V shows the tree beside it.
    cx.update(|cx| assert!(view.read(cx).json_rows().is_none()));
    cx.update_window(h, |_, window, cx| window.press("secondary-shift-v", cx)).unwrap();
    let rows = |cx: &mut TestAppContext| cx.update(|cx| view.read(cx).json_rows());
    assert!(wait_for(cx, |cx| rows(cx).is_some_and(|r| !r.is_empty())), "{:?}", rows(cx));
    assert_eq!(rows(cx).unwrap(), ["{3}", "  name: \"小店\"", "  items: [2]", "  open: true"]);
    cx.update(|cx| view.update(cx, |w, cx| w.json_toggle_path(".items", cx)));
    assert_eq!(rows(cx).unwrap()[3..5], ["    0: {2}".to_string(), "    1: {2}".to_string()]);
    // jq.
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.json_set_filter(".items[] | select(.price > 10) | .id", window, cx))).unwrap();
    assert!(wait_for(cx, |cx| rows(cx).is_some_and(|r| r == ["2"])), "{:?}", rows(cx));
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.json_set_filter(".items[", window, cx))).unwrap();
    assert!(wait_for(cx, |cx| rows(cx).is_some_and(|r| r.len() == 1 && r[0].starts_with("error: jq"))), "{:?}", rows(cx));
    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui_kit::test]
async fn jupyter_notebooks_show_cells_and_outputs(cx: &mut TestAppContext) {
    let dir = scratch("notebook");
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("分析.ipynb");
    let nb = serde_json::json!({
        "cells": [
            {"cell_type": "markdown", "metadata": {}, "source": ["# 销量分析\n", "按城市。"]},
            {"cell_type": "code", "execution_count": 1, "metadata": {}, "source": ["import pandas as pd\n", "df.head()"],
             "outputs": [{"output_type": "stream", "name": "stdout", "text": ["ok\n"]}, {"output_type": "display_data", "metadata": {}, "data": {"image/png": "iVBORw0KGgo="}}]}
        ],
        "metadata": {"language_info": {"name": "python"}}, "nbformat": 4, "nbformat_minor": 5
    });
    std::fs::write(&file, serde_json::to_string_pretty(&nb).unwrap()).unwrap();
    let (_h, view) = open(cx, &dir.join("data"), vec![file.clone()]).await;
    assert!(wait_for(cx, |cx| cx.update(|cx| view.read(cx).notebook_summary()).is_some()), "not shown as a notebook");
    assert_eq!(cx.update(|cx| view.read(cx).notebook_summary()).unwrap(), ["md: # 销量分析 (0 out)", "code: import pandas as pd (2 out)"]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui_kit::test]
async fn ai_chat_runs_checks_and_fixes_in_a_loop(cx: &mut TestAppContext) {
    use mojipad::workspace::{ChatCmdAnswer, ChatCmdState, ChatItem};
    let dir = scratch("chat-loop");
    let proj = dir.join("proj");
    std::fs::create_dir_all(&proj).unwrap();
    let proj = mojipad_core::file::canonical(&proj);
    std::fs::write(proj.join("v.txt"), "1\n").unwrap();
    let (h, view) = open(cx, &dir.join("data"), vec![]).await;
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.open_folder(proj.clone(), window, cx))).unwrap();

    let d = |v: serde_json::Value| format!("data: {v}\n\n");
    let call = |id: &str, name: &str, args: serde_json::Value| {
        d(serde_json::json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":id,"function":{"name":name,"arguments":args.to_string()}}]},"finish_reason":"tool_calls"}]})) + "data: [DONE]\n\n"
    };
    // The "test": v.txt must say 2.
    let check = if cfg!(windows) { "findstr /x 2 v.txt" } else { "grep -qx 2 v.txt && echo PASS || { echo FAIL: v is $(cat v.txt); exit 1; }" };
    let (base, server) = mock_model(vec![
        call("c1", "run_command", serde_json::json!({"command": check})),
        call("c2", "edit_file", serde_json::json!({"path":"v.txt","old_text":"1","new_text":"2"})),
        call("c3", "run_command", serde_json::json!({"command": check})),
        call("c4", "run_command", serde_json::json!({"command": "echo never"})),
        d(serde_json::json!({"choices":[{"delta":{"content":"Fixed; the check passes."},"finish_reason":"stop"}]})) + "data: [DONE]\n\n",
    ]);
    cx.update(|cx| view.update(cx, |w, cx| {
        w.set_ai_endpoint("openai", &base, "m", "good", cx);
        w.set_chat_auto_accept(true);
    }));
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.chat_ask("Make the check pass", window, cx))).unwrap();
    let asking = |cx: &mut TestAppContext| cx.update(|cx| view.read(cx).chat_items()).iter().any(|i| matches!(i, ChatItem::Command { state: ChatCmdState::Asking, .. }));
    // The first command waits for the go-ahead; nothing runs before.
    assert!(wait_for(cx, asking), "no question about the command");
    cx.update(|cx| view.update(cx, |w, cx| w.chat_command_answer(ChatCmdAnswer::RunAll, cx)));
    // The edit is written without asking (auto-accept), the second command
    // runs without asking (allowed for this chat); the third is stopped by
    // nothing but runs too.
    assert!(wait_for(cx, |cx| !cx.update(|cx| view.read(cx).chat_busy())), "chat didn't finish: {:?}", cx.update(|cx| view.read(cx).chat_items()));
    assert_eq!(std::fs::read_to_string(proj.join("v.txt")).unwrap(), "2\n");
    let seen = server.join().unwrap();
    assert!(seen[0].contains("\"run_command\"") && seen[0].contains("\"get_problems\""), "the tools are offered");
    if cfg!(unix) {
        assert!(seen[1].contains("Exit code 1") && seen[1].contains("FAIL: v is 1"), "{}", seen[1]);
        assert!(seen[3].contains("Exit code 0") && seen[3].contains("PASS"), "{}", seen[3]);
    }
    assert!(seen[2].contains("auto-accept"), "{}", seen[2]);
    let items = cx.update(|cx| view.read(cx).chat_items());
    assert_eq!(items.iter().filter(|i| matches!(i, ChatItem::Command { .. })).count(), 3, "{items:?}");
    assert_eq!(items.last(), Some(&ChatItem::Assistant("Fixed; the check passes.".into())));

    // A new chat asks again; refusing tells the model.
    let (base, server) = mock_model(vec![
        call("c1", "run_command", serde_json::json!({"command": "echo hi"})),
        d(serde_json::json!({"choices":[{"delta":{"content":"OK, not running it."},"finish_reason":"stop"}]})) + "data: [DONE]\n\n",
    ]);
    cx.update(|cx| view.update(cx, |w, cx| {
        w.new_chat_for_test(cx);
        w.set_ai_endpoint("openai", &base, "m", "good", cx);
    }));
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.chat_ask("Say hi", window, cx))).unwrap();
    assert!(wait_for(cx, asking), "a new chat asks again");
    cx.update(|cx| view.update(cx, |w, cx| w.chat_command_answer(ChatCmdAnswer::Deny, cx)));
    assert!(wait_for(cx, |cx| !cx.update(|cx| view.read(cx).chat_busy())));
    let seen = server.join().unwrap();
    assert!(seen[1].contains("declined"), "{}", seen[1]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui_kit::test]
async fn big_files_change_by_lines_and_replace_all(cx: &mut TestAppContext) {
    let dir = scratch("bigedit");
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("app.log");
    // ~3 MB: opens in the log view, not the editor.
    let body: String = (0..60_000).map(|i| format!("2026-12-11 10:00:00 INFO request {i} user=alice\r\n")).collect();
    std::fs::write(&file, &body).unwrap();
    let (h, view) = open(cx, &dir.join("data"), vec![file.clone()]).await;
    assert!(wait_for(cx, |cx| cx.update(|cx| view.read(cx).big_view_state()).is_some_and(|(_, rows, _)| rows >= 60_000)), "not indexed");

    // Lines 2–3 in a tab of their own; change them; ⌘S puts them back.
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.big_edit_rows_for_test(1, 2, window, cx))).unwrap();
    let tab = cx.update(|cx| { let w = view.read(cx); w.tabs(cx)[w.active_index()].clone() });
    assert_eq!(tab.text, "2026-12-11 10:00:00 INFO request 1 user=alice\n2026-12-11 10:00:00 INFO request 2 user=alice\n");
    assert!(tab.title.contains("2") && tab.title.contains("3"), "{}", tab.title);
    cx.update_window(h, |_, window, cx| {
        window.press("secondary-a", cx);
        window.input("one line instead\n", cx);
        window.press("secondary-s", cx);
    })
    .unwrap();
    assert!(wait_for(cx, |cx| { cx.run_until_parked(); !cx.update(|cx| view.read(cx).section_saving()) && std::fs::read_to_string(&file).unwrap().contains("one line instead") }), "not written back");
    let now = std::fs::read_to_string(&file).unwrap();
    assert!(now.starts_with("2026-12-11 10:00:00 INFO request 0 user=alice\r\none line instead\r\n2026-12-11 10:00:00 INFO request 3 user=alice\r\n"), "{}", &now[..200]);
    assert_eq!(now.lines().count(), 59_999);
    // Saved again: the place has moved with the change.
    cx.update_window(h, |_, window, cx| {
        window.press("secondary-a", cx);
        window.input("first\nsecond\n", cx);
        window.press("secondary-s", cx);
    })
    .unwrap();
    assert!(wait_for(cx, |cx| { cx.run_until_parked(); std::fs::read_to_string(&file).unwrap().contains("first\r\nsecond\r\n2026-12-11 10:00:00 INFO request 3") }), "second save");
    // Changed by someone else meanwhile: refused.
    std::thread::sleep(std::time::Duration::from_millis(1100));
    let mut other = std::fs::read_to_string(&file).unwrap();
    other.push_str("appended\r\n");
    std::fs::write(&file, &other).unwrap();
    cx.update_window(h, |_, window, cx| {
        window.input("x", cx);
        window.press("secondary-s", cx);
    })
    .unwrap();
    assert!(wait_for(cx, |cx| { cx.run_until_parked(); !cx.update(|cx| view.read(cx).section_saving()) }));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), other, "nothing written over another program's change");

    // Replace All, in the log view.
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.open_path(file.clone(), window, cx))).unwrap();
    assert!(wait_for(cx, |cx| cx.update(|cx| view.read(cx).big_view_state()).is_some()));
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.big_replace_for_test("user=alice", "user=bob", window, cx))).unwrap();
    assert!(wait_for(cx, |cx| { cx.run_until_parked(); !std::fs::read_to_string(&file).unwrap().contains("alice") }), "not replaced");
    let now = std::fs::read_to_string(&file).unwrap();
    assert_eq!(now.matches("user=bob\r\n").count(), 59_998);
    assert!(wait_for(cx, |cx| cx.update(|cx| view.read(cx).big_view_rows(3)).first().is_some_and(|r| r.ends_with("user=bob"))), "the view shows the new file: {:?}", cx.update(|cx| view.read(cx).big_view_rows(3)));
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// Writing mode

fn write_book(dir: &Path) {
    let files = [
        ("novel.toml", "title = \"九灯录\"\nlang = \"zh-CN\"\nchapters = \"zh-CN/**/*.md\"\nnotes = [\"设定/**\"]\n\n[goal]\ndaily = 100\nchapter = [5, 50]\n\n[[export]]\nname = \"巴哈姆特\"\nsource = \"zh-TW/**/*.md\"\nformat = \"bbcode\"\n"),
        ("zh-CN/01-青冥山/01.md", "---\ntitle: 第一章 灯\nstatus: 草稿\n---\n# 第一章 灯\n\n他推开门，看见**一盏灯**。\n"),
        ("zh-CN/01-青冥山/02.md", "第二章没有标题。\n"),
        ("zh-TW/01.md", "# 第一章 燈\n\n他推開門，看見**一盞燈**。\n"),
        ("设定/人物.md", "沈青灯：主角。\n"),
        ("README.md", "# 说明\n"),
    ];
    for (rel, text) in files {
        let p = dir.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
}

#[gpui_kit::test]
async fn book_folder_lists_chapters_and_logs_todays_words(cx: &mut TestAppContext) {
    let base = scratch("novel");
    let book = base.join("book");
    write_book(&book);
    let (h, view) = open(cx, &base.join("data"), vec![book.clone()]).await;
    assert!(wait_for(cx, |cx| cx.update(|cx| view.read(cx).chapters(cx).len()) == 2));
    cx.update(|cx| {
        let w = view.read(cx);
        assert!(w.shows_chapters(), "a book opens on its chapters");
        // Han characters + full-width punctuation; front matter and markup left out.
        assert_eq!(w.chapters(cx), [("第一章 灯".to_string(), 4 + 11), ("02".to_string(), 8)]);
    });
    // The log starts the day where the book is.
    let stats = book.join(".mojipad/novel-stats.json");
    assert!(wait_for(cx, |_| stats.exists()));

    // Open the first chapter and write.
    let ch1 = book.join("zh-CN/01-青冥山/01.md");
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.open_path(ch1.clone(), window, cx))).unwrap();
    cx.update(|cx| assert_eq!(view.read(cx).word_count(cx), Some(15)));
    cx.update_window(h, |_, window, cx| {
        view.update(cx, |w, cx| w.set_cursor_offset(w.tabs(cx)[w.active_index()].text.len(), cx));
        window.input("灯下有人。", cx);
        window.render_frame(cx);
    })
    .unwrap();
    cx.update(|cx| {
        let w = view.read(cx);
        assert_eq!(w.word_count(cx), Some(20), "counted as typed");
        assert_eq!(w.chapters(cx)[0].1, 20, "the sidebar follows unsaved text");
        assert_eq!(w.written_today(cx), 5);
    });
    // After a pause the log has today's words.
    assert!(wait_for(cx, |_| std::fs::read_to_string(&stats).is_ok_and(|s| s.contains("\"start\":23") && s.contains("\"end\":28"))), "{:?}", std::fs::read_to_string(&stats));

    // Not a book any more: the Chapters tab goes.
    std::fs::remove_file(book.join("novel.toml")).unwrap();
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.open_folder(book.clone(), window, cx))).unwrap();
    cx.update(|cx| assert!(!view.read(cx).shows_chapters()));
}

#[gpui_kit::test]
async fn copy_as_site_formats_and_export_book(cx: &mut TestAppContext) {
    let base = scratch("novel-export");
    let book = base.join("book");
    write_book(&book);
    let (h, view) = open(cx, &base.join("data"), vec![book.join("zh-TW/01.md")]).await;
    cx.update(|cx| assert_eq!(view.read(cx).word_count(cx), Some(4 + 11), "any Markdown file is counted"));
    let copy = |cx: &mut TestAppContext, action: Box<dyn gpui_kit::Action>| {
        cx.update_window(h, |_, window, cx| window.dispatch_action(action, cx)).unwrap();
        cx.read_from_clipboard().and_then(|c| c.text()).unwrap()
    };
    assert_eq!(copy(cx, Box::new(mojipad::actions::CopyAsBbcode)), "他推開門，看見[b]一盞燈[/b]。\n");
    assert_eq!(copy(cx, Box::new(mojipad::actions::CopyAsRoyalRoad)), "<p>他推開門，看見<strong>一盞燈</strong>。</p>\n");
    assert_eq!(copy(cx, Box::new(mojipad::actions::CopyAsPlainText)), "第一章 燈\n\n\u{3000}\u{3000}他推開門，看見一盞燈。\n");

    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.open_folder(book.clone(), window, cx))).unwrap();
    cx.update_window(h, |_, window, cx| window.dispatch_action(Box::new(mojipad::actions::ExportBook), cx)).unwrap();
    let merged = book.join("dist/巴哈姆特.bbcode.txt");
    assert!(wait_for(cx, |_| merged.exists()));
    assert_eq!(std::fs::read_to_string(&merged).unwrap(), "[size=5]第一章 燈[/size]\n\n他推開門，看見[b]一盞燈[/b]。\n");
    assert_eq!(std::fs::read_to_string(book.join("dist/巴哈姆特/01.bbcode.txt")).unwrap(), "他推開門，看見[b]一盞燈[/b]。\n");
}

#[gpui_kit::test]
async fn focus_mode_shows_only_the_text(cx: &mut TestAppContext) {
    let dir = scratch("focus");
    let file = dir.join("chapter.md");
    std::fs::write(&file, "第一段。\n第二段。\n第三段。\n").unwrap();
    let (h, view) = open(cx, &dir.join("data"), vec![file.clone()]).await;
    cx.update_window(h, |_, window, cx| {
        window.press("secondary-shift-enter", cx);
        window.render_frame(cx);
    })
    .unwrap();
    cx.update(|cx| assert!(view.read(cx).focus_mode()));
    // Typing still goes into the text.
    cx.update_window(h, |_, window, cx| {
        window.input("好", cx);
        window.render_frame(cx);
    })
    .unwrap();
    cx.update(|cx| assert!(view.read(cx).tabs(cx)[0].text.starts_with("好第一段")));
    // Esc leaves it.
    cx.update_window(h, |_, window, cx| window.press("escape", cx)).unwrap();
    cx.update(|cx| assert!(!view.read(cx).focus_mode()));
    // …and so does its button.
    cx.update_window(h, |_, window, cx| {
        window.dispatch_action(Box::new(mojipad::actions::ToggleFocusMode), cx);
        window.render_frame(cx);
    })
    .unwrap();
    cx.update(|cx| assert!(view.read(cx).focus_mode()));
    cx.update_window(h, |_, window, cx| window.click("focus-exit", cx)).unwrap();
    cx.update(|cx| assert!(!view.read(cx).focus_mode()));
}

#[gpui_kit::test]
async fn ai_tells_are_marked_and_removed_with_style_samples(cx: &mut TestAppContext) {
    let base = scratch("tells");
    let book = base.join("book");
    let prose = "雨下到第三天，镇上的狗都不叫了。\n沈青灯把伞靠在门边，鞋底在门槛上蹭了两下，泥没蹭掉。屋里有股霉味，混着灶膛里没烧透的湿柴。\n老周没回头，手里的刨子还在推，木花一卷一卷落在脚边。\n“账本呢？”她问。\n老周用下巴指了指柜子。柜门坏了一边，用麻绳拴着。她解了半天，指甲里全是木刺。\n账本比她想的薄。翻到最后一页，只有一行字，墨迹洇开了，写字的人手在抖。\n她把那一页撕下来，折了两折，塞进袖子里。外头的雨小了些，屋檐还在滴水，一滴，又一滴。\n";
    let files = [
        ("novel.toml", "title = \"灯\"\n".to_string()),
        ("01.md", format!("---\nstatus: 定稿\n---\n{}", prose.repeat(2))),
        ("02.md", "---\nstatus: 草稿\n---\n他深吸一口气。\n".to_string()),
    ];
    for (rel, text) in files {
        std::fs::create_dir_all(&book).unwrap();
        std::fs::write(book.join(rel), text).unwrap();
    }
    let (h, view) = open(cx, &base.join("data"), vec![book.clone()]).await;
    assert!(wait_for(cx, |cx| cx.update(|cx| view.read(cx).chapters(cx).len()) == 2));
    let marks = |cx: &mut TestAppContext| {
        cx.update_window(h, |_, window, cx| window.render_frame(cx)).unwrap();
        cx.update(|cx| view.read(cx).tell_marks(cx))
    };

    // Marked as typed; not when turned off.
    cx.update(|cx| view.update(cx, |w, cx| w.set_tells(true, None, cx)));
    let ch2 = book.join("02.md");
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.open_path(ch2.clone(), window, cx))).unwrap();
    assert_eq!(marks(cx), ["深吸一口气"]);
    cx.update_window(h, |_, window, cx| {
        view.update(cx, |w, cx| w.set_cursor_offset(w.tabs(cx)[w.active_index()].text.len(), cx));
        window.input("她嘴角勾起一抹笑。", cx);
    })
    .unwrap();
    assert_eq!(marks(cx), ["深吸一口气", "嘴角勾起一抹"]);
    cx.update(|cx| view.update(cx, |w, cx| w.set_tells(false, None, cx)));
    assert!(marks(cx).is_empty());

    // Remove AI Tells: asks once about style samples, then sends what the
    // rules found and a passage of the final chapter — not the front matter.
    let (base_url, server) = mock_ai(1);
    cx.update(|cx| view.update(cx, |w, cx| w.set_ai_endpoint("openai", &base_url, "m", "good", cx)));
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.run_ai("humanize", window, cx))).unwrap();
    assert!(cx.update(|cx| view.read(cx).ai_state()).is_none(), "asking first");
    cx.update_window(h, |_, window, cx| {
        window.render_frame(cx);
        window.click("samples-yes", cx);
    })
    .unwrap();
    for _ in 0..500 {
        cx.run_until_parked();
        if cx.update(|cx| view.read(cx).ai_state()).is_some_and(|s| s.2) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let st = cx.update(|cx| view.read(cx).ai_state()).unwrap();
    assert!(st.2 && st.3.is_none(), "{st:?}");
    let req = server.join().unwrap().remove(0);
    assert!(req.contains("Problems found") && req.contains("深吸一口气") && req.contains("嘴角勾起一抹"), "{req}");
    assert!(req.contains("<samples>") && req.contains("账本比她想的薄"), "a passage of the final chapter");
    assert!(!req.contains("status: 草稿"), "the front matter stays home");
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.accept_ai(false, window, cx))).unwrap();
    cx.update(|cx| {
        let w = view.read(cx);
        assert_eq!(w.tabs(cx)[w.active_index()].text, "---\nstatus: 草稿\n---\n她笑了。");
    });
}

#[gpui_kit::test]
async fn sensitive_words_per_site_and_before_export(cx: &mut TestAppContext) {
    let base = scratch("sensitive");
    let book = base.join("book");
    let files = [
        ("novel.toml", "title = \"灯\"\n[sensitive]\nlists = [\"词表/通用.txt\"]\n[[export]]\nname = \"晋江\"\nsource = \"zh-CN/**/*.md\"\nformat = \"txt\"\nsensitive = [\"词表/晋江.txt\"]\n"),
        ("zh-CN/01.md", "他走进赌场。网吧里很吵。\n"),
        ("词表/晋江.txt", "网吧 => 网咖\n"),
        ("词表/通用.txt", "# 自己的词\n"),
    ];
    for (rel, text) in files {
        let p = book.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
    let (h, view) = open(cx, &base.join("data"), vec![book.clone()]).await;
    assert!(wait_for(cx, |cx| cx.update(|cx| view.read(cx).chapters(cx).len()) == 1));
    let marks = |cx: &mut TestAppContext| {
        cx.update_window(h, |_, window, cx| window.render_frame(cx)).unwrap();
        cx.update(|cx| view.read(cx).tell_marks(cx))
    };

    // The built-in list and the site's own.
    cx.update(|cx| view.update(cx, |w, cx| w.set_sensitive(true, cx)));
    let ch = book.join("zh-CN/01.md");
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.open_path(ch.clone(), window, cx))).unwrap();
    assert_eq!(marks(cx), ["赌场", "网吧"]);
    // A word list isn't checked against itself.
    let list = book.join("词表/晋江.txt");
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.open_path(list.clone(), window, cx))).unwrap();
    assert!(marks(cx).is_empty());

    // Export Book stops to say where; nothing is written until asked.
    cx.update_window(h, |_, window, cx| window.dispatch_action(Box::new(mojipad::actions::ExportBook), cx)).unwrap();
    cx.run_until_parked();
    assert!(!book.join("dist").exists());
    cx.update_window(h, |_, window, cx| {
        window.render_frame(cx);
        window.click("export-anyway", cx);
    })
    .unwrap();
    assert!(wait_for(cx, |_| book.join("dist/晋江.txt").exists()));

    // Changing a list (saved in Mojipad) changes what's marked.
    cx.update_window(h, |_, window, cx| {
        window.press("secondary-a", cx);
        window.input("吵\n", cx);
        window.press("secondary-s", cx);
    })
    .unwrap();
    cx.update_window(h, |_, window, cx| view.update(cx, |w, cx| w.open_path(ch.clone(), window, cx))).unwrap();
    assert!(wait_for(cx, |cx| marks(cx) == ["赌场", "吵"]));
}

#[cfg(unix)]
#[gpui_kit::test]
async fn studio_run_repeat_and_isolate_projects(cx: &mut TestAppContext) {
    use mojipad::actions::{RepeatTask, ToggleStudio};
    let dir = scratch("studio-run");
    let data = dir.join("data");
    let root = dir.join("python");
    let other = dir.join("other");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::create_dir_all(&other).unwrap();
    let file = root.join("hello.py");
    std::fs::write(&file, "print('studio output')\n").unwrap();
    let (h, view) = open(cx, &data, vec![root.clone()]).await;
    cx.update_window(h, |_, window, cx| {
        view.update(cx, |w, cx| w.open_path(file, window, cx));
        window.dispatch_action(Box::new(ToggleStudio), cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(h, |_, window, cx| window.click("studio-run", cx)).unwrap();
    assert!(wait_for(cx, |cx| cx.update(|cx| view.read(cx).terminal_text(cx).is_some_and(|s| s.contains("studio output")))));
    cx.update_window(h, |_, window, cx| window.dispatch_action(Box::new(RepeatTask), cx)).unwrap();
    assert!(wait_for(cx, |cx| cx
        .update(|cx| view.read(cx).terminal_count() == 2 && view.read(cx).terminal_text(cx).is_some_and(|s| s.contains("studio output")))));
    cx.update_window(h, |_, window, cx| {
        window.click("term-split", cx);
        view.update(cx, |w, cx| w.open_folder(other, window, cx));
        assert_eq!(view.read(cx).terminal_count(), 0);
        view.update(cx, |w, cx| w.open_folder(root, window, cx));
        assert_eq!(view.read(cx).terminal_count(), 2);
        window.render_frame(cx);
    })
    .unwrap();
}

#[gpui_kit::test]
async fn studio_project_docks_and_local_font(cx: &mut TestAppContext) {
    let dir = scratch("studio-profile");
    let data = dir.join("data");
    let first = dir.join("first");
    let second = dir.join("second");
    for (path, tool) in [(&first, "Layout"), (&second, "Debug")] {
        std::fs::create_dir_all(path).unwrap();
        let profile = mojipad_core::session::project_layout_file(&data, &mojipad_core::file::canonical(path)).with_extension("tools.json");
        std::fs::create_dir_all(profile.parent().unwrap()).unwrap();
        std::fs::write(profile, serde_json::json!({"tool":tool,"dock":2}).to_string()).unwrap();
    }
    let (h, view) = open(cx, &data, vec![first.clone()]).await;
    cx.update_window(h, |_, window, cx| {
        window.click("local-style", cx);
        window.click("flip-panels", cx);
        window.click(("local-key", 1usize), cx);
        window.render_frame(cx);
        view.update(cx, |w, cx| w.open_folder(second, window, cx));
        window.render_frame(cx);
        view.update(cx, |w, cx| w.open_folder(first.clone(), window, cx));
        window.render_frame(cx);
    })
    .unwrap();
    let path = mojipad_core::session::project_layout_file(&data, &mojipad_core::file::canonical(&first)).with_extension("tools.json");
    let profile: serde_json::Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    assert_eq!(profile["hotkey"], "f7");
    assert_eq!(profile["reverse"], true);
    assert!(profile["local"].is_array());
}

#[gpui_kit::test]
async fn studio_review_restores_only_unchanged_snapshot(cx: &mut TestAppContext) {
    let dir = scratch("studio-review");
    let root = dir.join("repo");
    let data = dir.join("data");
    if !std::process::Command::new("git").arg("init").arg("-q").arg(&root).status().is_ok_and(|s| s.success()) {
        return;
    }
    let file = root.join("file.txt");
    std::fs::write(&file, "original").unwrap();
    let profile = mojipad_core::session::project_layout_file(&data, &mojipad_core::file::canonical(&root)).with_extension("tools.json");
    std::fs::create_dir_all(profile.parent().unwrap()).unwrap();
    std::fs::write(profile, r#"{"tool":"Review"}"#).unwrap();
    let (h, view) = open(cx, &data, vec![root.clone()]).await;
    let count = |cx: &mut TestAppContext| cx.update(|cx| view.read(cx).review_file_count());
    cx.update_window(h, |_, w, cx| w.click("baseline", cx)).unwrap();
    assert!(wait_for(cx, |cx| count(cx) == Some(0)));
    std::fs::write(&file, "AI change").unwrap();
    cx.update_window(h, |_, w, cx| w.click("collect", cx)).unwrap();
    assert!(wait_for(cx, |cx| count(cx) == Some(1)));
    let undo = |cx: &mut TestAppContext| {
        cx.update_window(h, |_, w, cx| {
            w.render_frame(cx);
            w.click(("undo-file", 0usize), cx);
            w.render_frame(cx);
            w.click(("undo-file", 0usize), cx);
        })
        .unwrap()
    };
    std::fs::write(&file, "later edit").unwrap();
    undo(cx);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "later edit");
    std::fs::write(&file, "AI change").unwrap();
    undo(cx);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "original");
    assert_eq!(count(cx), Some(0));
}

#[gpui_kit::test]
#[ignore = "moves a disposable test folder to the OS Trash"]
async fn sidebar_project_trash(cx: &mut TestAppContext) {
    let dir = scratch("project-trash");
    let data = dir.join("data");
    let current = dir.join("current");
    let name = format!("mojipad-trash-test-{}", std::process::id());
    let repo = dir.join(&name);
    std::fs::create_dir_all(&current).unwrap();
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::write(repo.join("file.txt"), "disposable").unwrap();
    let (h, view) = open(cx, &data, vec![current.clone()]).await;
    cx.update_window(h, |_, w, cx| {
        view.update(cx, |v, cx| v.save_project("Alias", &repo, w, cx));
        w.click("side-projects", cx);
        w.right_click(("project-row", 0usize), cx);
    }).unwrap();
    cx.run_until_parked();
    cx.update_window(h, |_, w, cx| {
        w.press("up", cx);
        w.press("enter", cx);
    }).unwrap();
    cx.run_until_parked();
    cx.update_window(h, |_, w, cx| {
        w.input(&name, cx);
        w.click("project-trash", cx);
        w.render_frame(cx);
        assert!(w.try_find(("project-row", 0usize)).is_none());
    }).unwrap();
    assert!(!repo.exists());
    assert!(current.is_dir());
    let list = mojipad_core::projects::ProjectList::load(&data.join("saved-projects.json")).unwrap();
    assert!(list.projects.is_empty());
    assert_eq!(list.excluded_folders.len(), 1);
}

#[cfg(unix)]
#[gpui_kit::test]
async fn terminal_agents_full_access_is_opt_in_per_project(cx: &mut TestAppContext) {
    use mojipad::actions::{RunClaude, RunCodex, ToggleStudio};
    use std::os::unix::fs::PermissionsExt;
    let dir = scratch("agent-access");
    let data = dir.join("data");
    let project = dir.join("trusted");
    let other = dir.join("other");
    for root in [&project, &other] {
        std::fs::create_dir_all(root).unwrap();
    }
    let shell = dir.join("record-command");
    std::fs::write(&shell, "#!/bin/sh\nread -r line\nprintf '%s' \"$line\" > launch.txt\n").unwrap();
    std::fs::set_permissions(&shell, std::fs::Permissions::from_mode(0o755)).unwrap();
    let (h, view) = open(cx, &data, vec![project.clone()]).await;
    cx.update(|cx| view.update(cx, |w, _| w.set_terminal_shell(Some(shell.to_string_lossy().into_owned()))));
    let launched = |root: &Path, expected: &str| std::fs::read_to_string(root.join("launch.txt")).is_ok_and(|s| s == expected);
    cx.update_window(h, |_, w, cx| w.dispatch_action(Box::new(ToggleStudio), cx)).unwrap();
    cx.run_until_parked();
    cx.update_window(h, |_, w, cx| w.click(("tool-tab", 1usize), cx)).unwrap();
    cx.run_until_parked();
    for button in ["access-cancel", "access-enable"] {
        cx.update_window(h, |_, w, cx| w.click("agent-access", cx)).unwrap();
        cx.run_until_parked();
        cx.update_window(h, |_, w, cx| {
            w.click(button, cx);
            w.dispatch_action(Box::new(RunClaude), cx);
        }).unwrap();
        let expected = if button == "access-enable" { "claude --continue --dangerously-skip-permissions" } else { "claude --continue" };
        assert!(wait_for(cx, |_| launched(&project, expected)));
    }
    let profile = mojipad_core::session::project_layout_file(&data, &mojipad_core::file::canonical(&project)).with_extension("tools.json");
    let read = || serde_json::from_slice::<serde_json::Value>(&std::fs::read(&profile).unwrap()).unwrap();
    assert_eq!(read()["full_access_root"], serde_json::json!(mojipad_core::file::canonical(&project)));
    for (root, expected) in [
        (&other, "codex resume --last"),
        (&project, "codex resume --last --dangerously-bypass-approvals-and-sandbox"),
    ] {
        cx.update_window(h, |_, w, cx| {
            view.update(cx, |s, cx| s.open_folder(root.clone(), w, cx));
            w.dispatch_action(Box::new(RunCodex), cx);
        }).unwrap();
        assert!(wait_for(cx, |_| launched(root, expected)));
    }
    cx.update_window(h, |_, w, cx| {
        w.render_frame(cx);
        w.click("agent-access", cx);
        w.dispatch_action(Box::new(RunCodex), cx);
    }).unwrap();
    assert!(wait_for(cx, |_| launched(&project, "codex resume --last")));
    assert!(read()["full_access_root"].is_null());
}
