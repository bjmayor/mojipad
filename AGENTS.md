# Mojipad: notes for AI agents and contributors

Mojipad is a GPUI text editor (UI toolkit: gpui-kit) for macOS, Windows and Linux. Its first job is to open any text file in the right encoding. `README.md` says what it does. `docs/plan.md` is the dated plan and progress log (Chinese).

- `src/`: the app. `src/workspace/` has one module per feature (terminal, sidebar, find …). `src/actions.rs` holds the actions, menus and key bindings.
- `crates/mojipad-core/`: logic without a UI: encoding detection, the terminal session (alacritty_terminal), task runners, source control, and the agent backends (`agent_host.rs`: the `AgentSession` trait and `Event`s every agent speaks, plus Claude Code over stream-json; `claude_history.rs`: a project's earlier conversations from Claude Code's transcripts).
- `tests/ui.rs`: UI tests that drive the real `Workspace` in a headless GPUI window.
- `integrations/raycast/`: the Raycast extension (TypeScript, Node 22). In that folder: `npm install`, then `npm test`, `npm run typecheck`, `npm run lint`, `npm run build`. CI does not run them yet. See its README.
- `scripts/package-macos.sh`, `.github/workflows/`: packaging, CI and release.

## The AI panel's native chat

`src/workspace/agent_chat.rs` draws one conversation per agent and project from `Event`s; it knows nothing about a particular program. A backend implements `AgentSession` and turns its program's protocol into `Event`s (tool calls use the names the chat renders: `Bash` with `command`, `Patch` with `changes[{path, kind, diff}]`, `Read`/`Write`/`Edit` with `file_path`). Test a backend against a fake program script (canned JSON lines, `printf '%s\n'` not `echo`), and keep any test that talks to the real agent `#[ignore]`d and tiny: every real turn spends the user's quota. Tests that need Claude Code's files point `claude_config_dir` at a scratch folder instead of the real `~/.claude`.

## Rules

- Never push to `main` or push a tag unless the owner asked. A pushed `v*` tag publishes a release.
- The repository is public: no credentials, personal data, signing identities or host names in code, commits or docs. AI API keys live in the system keychain or `*_API_KEY` environment variables, not in `settings.json`. The app's data directory still holds personal data (project paths, proxy and endpoint addresses): inspect it by key names, do not print its values.
- The code is formatted by hand. Do not run `cargo fmt`: it rewrites about 100 files.
- Leave untracked files you did not create (such as `.DS_Store`) alone and do not stage them.
- Remove the temporary files, logs and debug code you added before you commit.

## Before you push

CI runs both on macOS, Windows and Ubuntu 24.04. Run them locally first:

    cargo clippy --workspace --all-targets --locked -- -D warnings
    cargo test --workspace --locked

- `--locked`: a version change needs `Cargo.lock` updated (`cargo update --workspace`).
- Tests that start a shell are `#[cfg(unix)]`, and key bindings differ by platform (⌘ on macOS, Ctrl+Shift for terminal copy elsewhere). Write a test that runs everywhere or gate it.
- UI tests: `cargo test --test ui <name filter>`. The helpers `open` and `wait_for` are in `tests/ui.rs`. Cover every way a user reaches a feature (shortcut, menu bar action, mouse), not one path.
- The headless harness cannot see the real macOS layer: key equivalents, input methods, Accessibility, the pasteboard, and other apps reacting to them. Check those in the real app.
- To see a UI change in the real renderer: `cargo build --features shots`, then run the binary with `MOJIPAD_OFFSCREEN=1 MOJIPAD_BACKGROUND=1 MOJIPAD_SHOT=<file.png>:<seconds>`, a throwaway `MOJIPAD_DATA_DIR` and a throwaway `HOME` (so a started agent does not register in your real `~/.claude`). Use a stand-in script as `terminal_shell` instead of a real agent. Layout bugs such as a header that overflows show up here and in no test.
- Performance: `MOJIPAD_TRACE_STARTUP=1` prints how long each startup step took. Help → Performance shows time to first frame and keystroke-to-frame latency (`src/trace.rs`).

## Commits and releases

- Subjects are one line, lower case after the prefix: `feat:`, `fix:`, `test:`, `docs:`, `ci:`, and `release X.Y.Z`.
- A release is two steps, and CI does the rest:
  1. A `release X.Y.Z` commit that changes exactly four files: `version` in `Cargo.toml` and in `crates/mojipad-core/Cargo.toml`, the two matching entries in `Cargo.lock`, and a new `### X.Y.Z` section at the top of the list in `.github/release-notes.md` (an English paragraph, then its Chinese translation indented under it). The whole file becomes the release body.
  2. Push `main` and wait until CI is green on all three platforms. Then tag that commit (`git tag vX.Y.Z`, a lightweight tag) and push the tag. The release workflow does not run tests: it builds every platform (about 30 minutes, macOS is the slowest) and publishes.
- After publishing, check the assets against `SHA256SUMS.txt`.
- `scripts/package-macos.sh` builds the universal app and the DMG. It notarizes and staples the app before the DMG is made, then checks the app inside the DMG. Without `NOTARY_KEY` it only signs. `SIGN_IDENTITY` and `NOTARIZE=0` are its other switches.

## Learned the hard way

- The terminal's selection is exposed to macOS Accessibility (`expose_selection` in `src/workspace/terminal.rs`). Tools such as PopClip read it from there. Without it they press Copy and then put the old clipboard back over copy-on-select. Do not work around that by rewriting the clipboard.
- On macOS keep `accesskit_macos` at 0.27.3 or newer: 0.26.x crashes when a folder is opened on macOS 26. Check with `cargo tree -i accesskit_macos@0.26.3 --target aarch64-apple-darwin`, which should print "nothing to print".
- To see what an Accessibility client sees in the running app, query it with `AXUIElement`. A small Swift script run from a shell works when that shell's app has Accessibility access. Print lengths, not the text.
- `mojipad project list --all` also reads the developer's own VS Code project list, and `MOJIPAD_DATA_DIR` does not redirect that. Never keep its raw output as a fixture or paste it into a commit: filter the `vscode` entries out first.
- `MOJIPAD_DATA_DIR` points the app and the `mojipad project` command at a throwaway data folder. Use it for tests and samples instead of the real one.
- When tracing a problem in the real app, write metadata only (event kinds, lengths, flags) to a file in `/tmp`, and remove the tracing before you commit.
