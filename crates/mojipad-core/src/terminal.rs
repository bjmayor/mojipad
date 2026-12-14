//! Terminal sessions: a shell on a pseudo-terminal, emulated by
//! [alacritty_terminal](https://github.com/alacritty/alacritty).
//!
//! The UI paints [`Session::term`] and polls [`Shared::take_dirty`]; the
//! pty is read on alacritty's own I/O thread, so nothing here touches the
//! UI's executor.

use std::borrow::Cow;
use std::collections::HashMap;
use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

pub use alacritty_terminal;
use alacritty_terminal::event::{Event, EventListener, WindowSize};
use alacritty_terminal::event_loop::{EventLoop, EventLoopSender, Msg};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Line, Point};
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::{Config, Term, TermMode};
use alacritty_terminal::tty;
use alacritty_terminal::vte::ansi::{Color, Rgb};

/// The grid size in cells, and a cell's size in pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Size {
    pub cols: u16,
    pub rows: u16,
    pub cell_width: u16,
    pub cell_height: u16,
}

impl Default for Size {
    fn default() -> Self {
        Size { cols: 80, rows: 24, cell_width: 8, cell_height: 16 }
    }
}

impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        self.rows as usize
    }
    fn screen_lines(&self) -> usize {
        self.rows as usize
    }
    fn columns(&self) -> usize {
        self.cols as usize
    }
}

impl From<Size> for WindowSize {
    fn from(s: Size) -> Self {
        WindowSize { num_lines: s.rows, num_cols: s.cols, cell_width: s.cell_width, cell_height: s.cell_height }
    }
}

/// Colors for the 16 ANSI colors plus foreground, background and cursor.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Palette {
    pub foreground: Rgb,
    pub background: Rgb,
    pub cursor: Rgb,
    pub ansi: [Rgb; 16],
}

const fn rgb(v: u32) -> Rgb {
    Rgb { r: (v >> 16) as u8, g: (v >> 8) as u8, b: v as u8 }
}

impl Palette {
    pub fn dark() -> Self {
        Palette {
            foreground: rgb(0xd4d4d4),
            background: rgb(0x1e1e1e),
            cursor: rgb(0xd4d4d4),
            ansi: [
                rgb(0x000000),
                rgb(0xf14c4c),
                rgb(0x23d18b),
                rgb(0xf5f543),
                rgb(0x3b8eea),
                rgb(0xd670d6),
                rgb(0x29b8db),
                rgb(0xcccccc),
                rgb(0x666666),
                rgb(0xf14c4c),
                rgb(0x23d18b),
                rgb(0xf5f543),
                rgb(0x3b8eea),
                rgb(0xd670d6),
                rgb(0x29b8db),
                rgb(0xe5e5e5),
            ],
        }
    }

    pub fn light() -> Self {
        Palette {
            foreground: rgb(0x333333),
            background: rgb(0xffffff),
            cursor: rgb(0x333333),
            ansi: [
                rgb(0x000000),
                rgb(0xcd3131),
                rgb(0x00bc00),
                rgb(0x949800),
                rgb(0x0451a5),
                rgb(0xbc05bc),
                rgb(0x0598bc),
                rgb(0x555555),
                rgb(0x666666),
                rgb(0xcd3131),
                rgb(0x14ce14),
                rgb(0xb5ba00),
                rgb(0x0451a5),
                rgb(0xbc05bc),
                rgb(0x0598bc),
                rgb(0xa5a5a5),
            ],
        }
    }

    /// The color at alacritty's color index: 0–255 are the 256 colors,
    /// then foreground, background, cursor and the dim / bright variants.
    pub fn indexed(&self, ix: usize) -> Rgb {
        match ix {
            0..=15 => self.ansi[ix],
            16..=231 => {
                let i = ix - 16;
                let step = |v: usize| if v == 0 { 0 } else { (55 + v * 40) as u8 };
                Rgb { r: step(i / 36), g: step(i / 6 % 6), b: step(i % 6) }
            }
            232..=255 => {
                let v = (8 + (ix - 232) * 10) as u8;
                Rgb { r: v, g: v, b: v }
            }
            256 => self.foreground,
            257 => self.background,
            258 => self.cursor,
            // Dim black … dim white.
            259..=266 => dim(self.ansi[ix - 259]),
            // Bright and dim foreground.
            267 => self.foreground,
            268 => dim(self.foreground),
            _ => self.foreground,
        }
    }

    /// Resolve a cell color, preferring colors the program set (OSC 4/10/11).
    pub fn resolve(&self, c: Color, overrides: &alacritty_terminal::term::color::Colors) -> Rgb {
        let ix = match c {
            Color::Spec(rgb) => return rgb,
            Color::Indexed(i) => i as usize,
            Color::Named(n) => n as usize,
        };
        overrides[ix].unwrap_or_else(|| self.indexed(ix))
    }
}

fn dim(c: Rgb) -> Rgb {
    Rgb { r: (c.r as f32 * 0.66) as u8, g: (c.g as f32 * 0.66) as u8, b: (c.b as f32 * 0.66) as u8 }
}

/// State the I/O thread writes and the UI reads.
pub struct Shared {
    dirty: AtomicBool,
    /// Counts output wake-ups, so the UI can tell a terminal was busy.
    output: AtomicU64,
    title: Mutex<Option<String>>,
    exit: Mutex<Option<Option<i32>>>,
    bell: AtomicBool,
    clipboard: Mutex<Option<String>>,
    palette: Mutex<Palette>,
    size: Mutex<Size>,
    sender: OnceLock<EventLoopSender>,
}

impl Shared {
    fn new(palette: Palette, size: Size) -> Self {
        Shared {
            dirty: AtomicBool::new(true),
            output: AtomicU64::new(0),
            title: Mutex::new(None),
            exit: Mutex::new(None),
            bell: AtomicBool::new(false),
            clipboard: Mutex::new(None),
            palette: Mutex::new(palette),
            size: Mutex::new(size),
            sender: OnceLock::new(),
        }
    }

    /// Whether the screen changed since the last call.
    pub fn take_dirty(&self) -> bool {
        self.dirty.swap(false, Ordering::AcqRel)
    }

    /// A counter that moves whenever the program printed something.
    pub fn output_count(&self) -> u64 {
        self.output.load(Ordering::Acquire)
    }

    /// The title the program set (OSC 0/2).
    pub fn title(&self) -> Option<String> {
        self.title.lock().unwrap().clone()
    }

    /// `Some(code)` once the shell exited (`code` is `None` when killed by a signal).
    pub fn exit(&self) -> Option<Option<i32>> {
        *self.exit.lock().unwrap()
    }

    pub fn take_bell(&self) -> bool {
        self.bell.swap(false, Ordering::AcqRel)
    }

    /// Text a program asked to copy (OSC 52).
    pub fn take_clipboard(&self) -> Option<String> {
        self.clipboard.lock().unwrap().take()
    }

    fn write(&self, bytes: impl Into<Cow<'static, [u8]>>) {
        if let Some(s) = self.sender.get() {
            let bytes = bytes.into();
            if !bytes.is_empty() {
                let _ = s.send(Msg::Input(bytes));
            }
        }
    }
}

/// Forwards terminal events to [`Shared`].
#[derive(Clone)]
pub struct Listener(Arc<Shared>);

impl EventListener for Listener {
    fn send_event(&self, event: Event) {
        let s = &self.0;
        match event {
            Event::Wakeup => {
                s.output.fetch_add(1, Ordering::AcqRel);
                s.dirty.store(true, Ordering::Release);
            }
            Event::Title(t) => {
                *s.title.lock().unwrap() = Some(t);
                s.dirty.store(true, Ordering::Release);
            }
            Event::ResetTitle => *s.title.lock().unwrap() = None,
            Event::Bell => s.bell.store(true, Ordering::Release),
            Event::ChildExit(status) => {
                *s.exit.lock().unwrap() = Some(status.code());
                s.dirty.store(true, Ordering::Release);
            }
            Event::Exit => {
                let mut e = s.exit.lock().unwrap();
                if e.is_none() {
                    *e = Some(None);
                }
                s.dirty.store(true, Ordering::Release);
            }
            Event::PtyWrite(text) => s.write(text.into_bytes()),
            Event::ColorRequest(ix, reply) => {
                let c = s.palette.lock().unwrap().indexed(ix);
                s.write(reply(c).into_bytes());
            }
            Event::TextAreaSizeRequest(reply) => {
                let size = *s.size.lock().unwrap();
                s.write(reply(size.into()).into_bytes());
            }
            Event::ClipboardStore(_, text) => *s.clipboard.lock().unwrap() = Some(text),
            // Programs reading the clipboard could leak it: refuse.
            Event::ClipboardLoad(..) => {}
            Event::MouseCursorDirty | Event::CursorBlinkingChange => {}
        }
    }
}

/// What to run and where.
#[derive(Clone, Debug, Default)]
pub struct Spawn {
    pub cwd: Option<PathBuf>,
    /// The program and its arguments; the user's login shell when `None`.
    pub program: Option<(String, Vec<String>)>,
    pub env: Vec<(String, String)>,
    pub size: Size,
    pub palette: Option<Palette>,
}

/// A running terminal.
pub struct Session {
    pub term: Arc<FairMutex<Term<Listener>>>,
    pub shared: Arc<Shared>,
    sender: EventLoopSender,
    pub cwd: Option<PathBuf>,
}

impl Session {
    pub fn spawn(opts: Spawn) -> io::Result<Session> {
        let palette = opts.palette.unwrap_or_else(Palette::dark);
        let shared = Arc::new(Shared::new(palette, opts.size));
        let listener = Listener(shared.clone());
        let config = Config { scrolling_history: 10_000, ..Config::default() };
        let term = Arc::new(FairMutex::new(Term::new(config, &opts.size, listener.clone())));

        let mut env: HashMap<String, String> = HashMap::new();
        env.insert("TERM".into(), "xterm-256color".into());
        env.insert("COLORTERM".into(), "truecolor".into());
        env.insert("TERM_PROGRAM".into(), "Mojipad".into());
        env.insert("TERM_PROGRAM_VERSION".into(), env!("CARGO_PKG_VERSION").into());
        // Apps started from the Finder get no locale: programs would then
        // print non-ASCII text as escapes.
        if std::env::var_os("LANG").is_none() && std::env::var_os("LC_ALL").is_none() && std::env::var_os("LC_CTYPE").is_none() {
            env.insert("LANG".into(), "en_US.UTF-8".into());
        }
        for (k, v) in &opts.env {
            env.insert(k.clone(), v.clone());
        }
        let options = tty::Options {
            shell: opts.program.clone().map(|(p, args)| tty::Shell::new(p, args)),
            working_directory: opts.cwd.clone(),
            drain_on_exit: true,
            env,
            #[cfg(windows)]
            escape_args: true,
        };
        static NEXT_ID: AtomicU64 = AtomicU64::new(1);
        let pty = tty::new(&options, opts.size.into(), NEXT_ID.fetch_add(1, Ordering::Relaxed))?;
        let event_loop = EventLoop::new(term.clone(), listener, pty, true, false)?;
        let sender = event_loop.channel();
        let _ = shared.sender.set(sender.clone());
        event_loop.spawn();
        Ok(Session { term, shared, sender, cwd: opts.cwd })
    }

    /// Send bytes to the program, as if typed.
    pub fn write(&self, bytes: impl Into<Cow<'static, [u8]>>) {
        self.shared.write(bytes);
    }

    /// Type `text` and jump back to the bottom.
    pub fn input(&self, bytes: impl Into<Cow<'static, [u8]>>) {
        {
            let mut t = self.term.lock();
            t.scroll_display(Scroll::Bottom);
            t.selection = None;
        }
        self.write(bytes);
        self.shared.dirty.store(true, Ordering::Release);
    }

    /// Paste text, bracketed when the program asked for it.
    pub fn paste(&self, text: &str) {
        let bracketed = self.mode().contains(TermMode::BRACKETED_PASTE);
        self.input(paste_bytes(text, bracketed));
    }

    pub fn mode(&self) -> TermMode {
        *self.term.lock().mode()
    }

    pub fn size(&self) -> Size {
        *self.shared.size.lock().unwrap()
    }

    pub fn resize(&self, size: Size) {
        if size.cols == 0 || size.rows == 0 {
            return;
        }
        {
            let mut cur = self.shared.size.lock().unwrap();
            if *cur == size {
                return;
            }
            *cur = size;
        }
        self.term.lock().resize(size);
        let _ = self.sender.send(Msg::Resize(size.into()));
        self.shared.dirty.store(true, Ordering::Release);
    }

    pub fn set_palette(&self, p: Palette) {
        *self.shared.palette.lock().unwrap() = p;
    }

    /// Tell the program whether the terminal has focus, if it asked.
    pub fn focus_changed(&self, focused: bool) {
        let report = {
            let mut t = self.term.lock();
            t.is_focused = focused;
            t.mode().contains(TermMode::FOCUS_IN_OUT)
        };
        if report {
            self.write(if focused { &b"\x1b[I"[..] } else { &b"\x1b[O"[..] });
        }
    }

    pub fn scroll(&self, lines: i32) {
        self.term.lock().scroll_display(Scroll::Delta(lines));
        self.shared.dirty.store(true, Ordering::Release);
    }

    pub fn clear(&self) {
        // Like Terminal.app's ⌘K: drop the history, then let the shell redraw.
        self.term.lock().grid_mut().clear_history();
        self.write(&b"\x0c"[..]);
        self.shared.dirty.store(true, Ordering::Release);
    }

    /// The screen and its history as text, trailing blanks trimmed.
    pub fn text(&self) -> String {
        let t = self.term.lock();
        let grid = t.grid();
        let top = -(grid.history_size() as i32);
        let bottom = grid.screen_lines() as i32 - 1;
        let last = Column(grid.columns() - 1);
        let mut out = t.bounds_to_string(Point::new(Line(top), Column(0)), Point::new(Line(bottom), last));
        let trimmed: Vec<&str> = out.lines().map(|l| l.trim_end()).collect();
        out = trimmed.join("\n");
        out.trim_end().to_string()
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.sender.send(Msg::Shutdown);
    }
}

/// The bytes a paste sends.
pub fn paste_bytes(text: &str, bracketed: bool) -> Vec<u8> {
    if bracketed {
        // A pasted end marker would let the text run as typed commands.
        let clean = text.replace('\x1b', "");
        format!("\x1b[200~{clean}\x1b[201~").into_bytes()
    } else {
        text.replace("\r\n", "\r").replace('\n', "\r").into_bytes()
    }
}

/// A key press, in the UI's terms.
#[derive(Clone, Copy, Debug, Default)]
pub struct Key<'a> {
    /// The key's name: "a", "enter", "up", "f5" …
    pub key: &'a str,
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    /// ⌘ / the Windows key: always left to the app.
    pub cmd: bool,
}

/// The bytes a key sends, or `None` for keys the terminal leaves alone:
/// plain text (typed through the input method) and ⌘ shortcuts.
pub fn encode_key(k: Key, mode: TermMode) -> Option<Vec<u8>> {
    if k.cmd {
        return None;
    }
    let app_cursor = mode.contains(TermMode::APP_CURSOR);
    let m = 1 + k.shift as u8 + 2 * k.alt as u8 + 4 * k.ctrl as u8;
    let esc = |s: &str| -> Option<Vec<u8>> { Some(format!("\x1b{s}").into_bytes()) };
    // Cursor keys: CSI A, SS3 A in application mode, CSI 1;m A modified.
    let cursor = |c: char| {
        if m > 1 {
            esc(&format!("[1;{m}{c}"))
        } else if app_cursor {
            esc(&format!("O{c}"))
        } else {
            esc(&format!("[{c}"))
        }
    };
    let tilde = |n: u8| if m > 1 { esc(&format!("[{n};{m}~")) } else { esc(&format!("[{n}~")) };
    let meta = |b: &[u8]| -> Option<Vec<u8>> {
        let mut v = if k.alt { vec![0x1b] } else { Vec::new() };
        v.extend_from_slice(b);
        Some(v)
    };
    match k.key {
        "enter" => {
            // Shift-Enter: a new line in Claude Code / Codex instead of sending.
            if k.shift || k.alt { Some(b"\x1b\r".to_vec()) } else { Some(b"\r".to_vec()) }
        }
        "backspace" => {
            if k.ctrl {
                meta(b"\x08")
            } else {
                meta(b"\x7f")
            }
        }
        "tab" => {
            if k.shift {
                esc("[Z")
            } else {
                meta(b"\t")
            }
        }
        "escape" => meta(b"\x1b"),
        "up" => cursor('A'),
        "down" => cursor('B'),
        "right" => cursor('C'),
        "left" => cursor('D'),
        "home" => cursor('H'),
        "end" => cursor('F'),
        "insert" => tilde(2),
        "delete" => tilde(3),
        "pageup" => tilde(5),
        "pagedown" => tilde(6),
        "f1" | "f2" | "f3" | "f4" => {
            let c = (b'P' + k.key.as_bytes()[1] - b'1') as char;
            if m > 1 { esc(&format!("[1;{m}{c}")) } else { esc(&format!("O{c}")) }
        }
        f if f.len() >= 2 && f.starts_with('f') && f[1..].parse::<u8>().is_ok() => {
            let n = match f[1..].parse::<u8>().ok()? {
                5 => 15,
                6 => 17,
                7 => 18,
                8 => 19,
                9 => 20,
                10 => 21,
                11 => 23,
                12 => 24,
                _ => return None,
            };
            tilde(n)
        }
        "space" => {
            if k.ctrl {
                meta(b"\0")
            } else if k.alt {
                meta(b" ")
            } else {
                None
            }
        }
        key => {
            let mut chars = key.chars();
            let (Some(c), None) = (chars.next(), chars.next()) else { return None };
            if k.ctrl {
                let b = match c.to_ascii_lowercase() {
                    c @ 'a'..='z' => c as u8 - b'a' + 1,
                    '@' | '2' | ' ' => 0,
                    '[' | '3' => 27,
                    '\\' | '4' => 28,
                    ']' | '5' => 29,
                    '^' | '6' => 30,
                    '_' | '-' | '7' | '/' => 31,
                    '8' | '?' => 127,
                    _ => return None,
                };
                meta(&[b])
            } else if k.alt && c.is_ascii() {
                // Option as Meta: ESC, then the key.
                let c = if k.shift { c.to_ascii_uppercase() } else { c };
                meta(c.to_string().as_bytes())
            } else {
                None
            }
        }
    }
}

/// Mouse wheel / button reports for programs that track the mouse.
pub fn mouse_report(button: u8, col: usize, line: usize, pressed: bool, mode: TermMode) -> Option<Vec<u8>> {
    if !mode.intersects(TermMode::MOUSE_MODE) {
        return None;
    }
    if mode.contains(TermMode::SGR_MOUSE) {
        let c = if pressed { 'M' } else { 'm' };
        Some(format!("\x1b[<{button};{};{}{c}", col + 1, line + 1).into_bytes())
    } else {
        let b = if pressed { button } else { 3 };
        let enc = |v: usize| (32 + 1 + v).min(255) as u8;
        Some(vec![0x1b, b'[', b'M', 32 + b, enc(col), enc(line)])
    }
}

/// A mouse move for programs that track it: with the left button held when
/// they asked for drags (1002) or any motion (1003), with no button only
/// for any motion. Programs like Claude Code select text this way.
pub fn mouse_motion_report(col: usize, line: usize, held: bool, mode: TermMode) -> Option<Vec<u8>> {
    let wanted = if held { TermMode::MOUSE_DRAG | TermMode::MOUSE_MOTION } else { TermMode::MOUSE_MOTION };
    if !mode.intersects(wanted) {
        return None;
    }
    mouse_report(if held { 32 } else { 35 }, col, line, true, mode)
}

/// How to draw a box-drawing or block character on the grid, so lines
/// join between cells whatever the font does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BoxGlyph {
    /// Arms from the cell's center (up, down, left, right); heavy lines are thicker.
    Lines { up: bool, down: bool, left: bool, right: bool, heavy: bool, round: bool },
    /// The filled part of the cell in eighths: x0, y0, x1, y1 (0–8), and
    /// the opacity in quarters (shades ░▒▓).
    Block { x0: u8, y0: u8, x1: u8, y1: u8, alpha: u8 },
    /// Quadrants filled: upper left, upper right, lower left, lower right.
    Quads(bool, bool, bool, bool),
}

pub fn box_glyph(c: char) -> Option<BoxGlyph> {
    let l = |up, down, left, right, heavy| Some(BoxGlyph::Lines { up, down, left, right, heavy, round: false });
    let r = |up, down, left, right| Some(BoxGlyph::Lines { up, down, left, right, heavy: false, round: true });
    let b = |x0, y0, x1, y1| Some(BoxGlyph::Block { x0, y0, x1, y1, alpha: 4 });
    let (t, f) = (true, false);
    match c {
        '─' | '┄' | '┈' | '╌' => l(f, f, t, t, f),
        '━' | '┅' | '┉' | '╍' => l(f, f, t, t, t),
        '│' | '┆' | '┊' | '╎' => l(t, t, f, f, f),
        '┃' | '┇' | '┋' | '╏' => l(t, t, f, f, t),
        '┌' => l(f, t, f, t, f),
        '┏' => l(f, t, f, t, t),
        '┐' => l(f, t, t, f, f),
        '┓' => l(f, t, t, f, t),
        '└' => l(t, f, f, t, f),
        '┗' => l(t, f, f, t, t),
        '┘' => l(t, f, t, f, f),
        '┛' => l(t, f, t, f, t),
        '├' => l(t, t, f, t, f),
        '┣' => l(t, t, f, t, t),
        '┤' => l(t, t, t, f, f),
        '┫' => l(t, t, t, f, t),
        '┬' => l(f, t, t, t, f),
        '┳' => l(f, t, t, t, t),
        '┴' => l(t, f, t, t, f),
        '┻' => l(t, f, t, t, t),
        '┼' => l(t, t, t, t, f),
        '╋' => l(t, t, t, t, t),
        '╴' => l(f, f, t, f, f),
        '╵' => l(t, f, f, f, f),
        '╶' => l(f, f, f, t, f),
        '╷' => l(f, t, f, f, f),
        '╸' => l(f, f, t, f, t),
        '╹' => l(t, f, f, f, t),
        '╺' => l(f, f, f, t, t),
        '╻' => l(f, t, f, f, t),
        '╭' => r(f, t, f, t),
        '╮' => r(f, t, t, f),
        '╯' => r(t, f, t, f),
        '╰' => r(t, f, f, t),
        '█' => b(0, 0, 8, 8),
        '▀' => b(0, 0, 8, 4),
        '▔' => b(0, 0, 8, 1),
        '▕' => b(7, 0, 8, 8),
        '▐' => b(4, 0, 8, 8),
        // ▁ … ▇: lower eighths.
        '\u{2581}'..='\u{2588}' => b(0, 8 - (c as u32 - 0x2580) as u8, 8, 8),
        // ▉ … ▏: left eighths.
        '\u{2589}'..='\u{258f}' => b(0, 0, 8 - (c as u32 - 0x2588) as u8, 8),
        '░' => Some(BoxGlyph::Block { x0: 0, y0: 0, x1: 8, y1: 8, alpha: 1 }),
        '▒' => Some(BoxGlyph::Block { x0: 0, y0: 0, x1: 8, y1: 8, alpha: 2 }),
        '▓' => Some(BoxGlyph::Block { x0: 0, y0: 0, x1: 8, y1: 8, alpha: 3 }),
        '▖' => Some(BoxGlyph::Quads(f, f, t, f)),
        '▗' => Some(BoxGlyph::Quads(f, f, f, t)),
        '▘' => Some(BoxGlyph::Quads(t, f, f, f)),
        '▙' => Some(BoxGlyph::Quads(t, f, t, t)),
        '▚' => Some(BoxGlyph::Quads(t, f, f, t)),
        '▛' => Some(BoxGlyph::Quads(t, t, t, f)),
        '▜' => Some(BoxGlyph::Quads(t, t, f, t)),
        '▝' => Some(BoxGlyph::Quads(f, t, f, f)),
        '▞' => Some(BoxGlyph::Quads(f, t, t, f)),
        '▟' => Some(BoxGlyph::Quads(f, t, t, t)),
        _ => None,
    }
}

/// Something clickable in terminal output.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Link {
    Url(String),
    /// A file path, maybe with a 1-based line and column (`src/a.rs:12:5`).
    Path { path: String, line: Option<usize>, col: Option<usize> },
}

fn link_stop(c: char) -> bool {
    c.is_whitespace() || matches!(c, '"' | '\'' | '`' | '<' | '>' | '(' | ')' | '[' | ']' | '{' | '}' | '|' | ',' | ';') || ('\u{2500}'..='\u{259f}').contains(&c)
}

/// The URL or path around character `col` of a line of output.
pub fn link_at(line: &str, col: usize) -> Option<Link> {
    let chars: Vec<char> = line.chars().collect();
    if col >= chars.len() || link_stop(chars[col]) {
        return None;
    }
    let mut s = col;
    while s > 0 && !link_stop(chars[s - 1]) {
        s -= 1;
    }
    let mut e = col + 1;
    while e < chars.len() && !link_stop(chars[e]) {
        e += 1;
    }
    let mut tok: String = chars[s..e].iter().collect();
    while tok.ends_with(['.', ':', '!', '?']) {
        tok.pop();
    }
    if tok.is_empty() {
        return None;
    }
    if tok.starts_with("http://") || tok.starts_with("https://") || tok.starts_with("file://") {
        return Some(Link::Url(tok));
    }
    // path:line:col, path:line
    let mut nums = Vec::new();
    let mut path = tok.as_str();
    while nums.len() < 2 {
        match path.rsplit_once(':') {
            Some((p, n)) if !p.is_empty() && !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) => {
                nums.push(n.parse::<usize>().ok()?);
                path = p;
            }
            _ => break,
        }
    }
    nums.reverse();
    Some(Link::Path { path: path.to_string(), line: nums.first().copied(), col: nums.get(1).copied() })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use std::time::{Duration, Instant};

    fn key(key: &str) -> Key<'_> {
        Key { key, ..Key::default() }
    }

    fn enc(k: Key) -> Option<String> {
        encode_key(k, TermMode::default()).map(|b| String::from_utf8(b).unwrap())
    }

    #[test]
    fn keys() {
        assert_eq!(enc(key("a")), None, "plain text goes through the input method");
        assert_eq!(enc(Key { ctrl: true, ..key("c") }).as_deref(), Some("\x03"));
        assert_eq!(enc(Key { ctrl: true, ..key("[") }).as_deref(), Some("\x1b"));
        assert_eq!(enc(Key { cmd: true, ..key("c") }), None);
        assert_eq!(enc(Key { alt: true, ..key("b") }).as_deref(), Some("\x1bb"));
        assert_eq!(enc(key("enter")).as_deref(), Some("\r"));
        assert_eq!(enc(Key { shift: true, ..key("enter") }).as_deref(), Some("\x1b\r"));
        assert_eq!(enc(key("escape")).as_deref(), Some("\x1b"));
        assert_eq!(enc(key("backspace")).as_deref(), Some("\x7f"));
        assert_eq!(enc(Key { shift: true, ..key("tab") }).as_deref(), Some("\x1b[Z"));
        assert_eq!(enc(key("up")).as_deref(), Some("\x1b[A"));
        assert_eq!(enc(Key { ctrl: true, ..key("left") }).as_deref(), Some("\x1b[1;5D"));
        assert_eq!(enc(key("pageup")).as_deref(), Some("\x1b[5~"));
        assert_eq!(enc(key("f1")).as_deref(), Some("\x1bOP"));
        assert_eq!(enc(key("f5")).as_deref(), Some("\x1b[15~"));
        assert_eq!(enc(key("space")), None);
        let app = TermMode::default() | TermMode::APP_CURSOR;
        assert_eq!(encode_key(key("up"), app).unwrap(), b"\x1bOA");
    }


    #[test]
    fn links() {
        let p = |path: &str, line, col| Some(Link::Path { path: path.into(), line, col });
        assert_eq!(link_at("error: src/main.rs:12:5: oops", 10), p("src/main.rs", Some(12), Some(5)));
        assert_eq!(link_at("⏺ Update(src/lib.rs)", 12), p("src/lib.rs", None, None));
        assert_eq!(link_at("see https://example.com/a?b=1.", 6), Some(Link::Url("https://example.com/a?b=1".into())));
        assert_eq!(link_at("│ foo.txt:3 │", 3), p("foo.txt", Some(3), None));
        assert_eq!(link_at("a  b", 1), None);
        assert_eq!(link_at("C:\\x\\y.rs:4", 2), p("C:\\x\\y.rs", Some(4), None));
    }

    #[test]
    fn mouse_motion() {
        let s = |m: TermMode| mouse_motion_report(4, 2, true, m | TermMode::SGR_MOUSE).map(|b| String::from_utf8(b).unwrap());
        assert_eq!(s(TermMode::MOUSE_REPORT_CLICK), None, "clicks only: no drags");
        assert_eq!(s(TermMode::MOUSE_DRAG).as_deref(), Some("\x1b[<32;5;3M"));
        assert_eq!(s(TermMode::MOUSE_MOTION).as_deref(), Some("\x1b[<32;5;3M"));
        assert_eq!(mouse_motion_report(4, 2, false, TermMode::MOUSE_DRAG), None, "drags only: no hover");
        assert_eq!(mouse_motion_report(4, 2, false, TermMode::MOUSE_MOTION | TermMode::SGR_MOUSE), Some(b"\x1b[<35;5;3M".to_vec()));
        assert_eq!(mouse_motion_report(4, 2, true, TermMode::MOUSE_DRAG), Some(vec![0x1b, b'[', b'M', 64, 37, 35]));
    }

    #[test]
    fn box_glyphs() {
        assert_eq!(box_glyph('▄'), Some(BoxGlyph::Block { x0: 0, y0: 4, x1: 8, y1: 8, alpha: 4 }));
        assert_eq!(box_glyph('▌'), Some(BoxGlyph::Block { x0: 0, y0: 0, x1: 4, y1: 8, alpha: 4 }));
        assert_eq!(box_glyph('▁'), Some(BoxGlyph::Block { x0: 0, y0: 7, x1: 8, y1: 8, alpha: 4 }));
        assert!(matches!(box_glyph('╭'), Some(BoxGlyph::Lines { down: true, right: true, round: true, .. })));
        assert_eq!(box_glyph('a'), None);
        assert_eq!(box_glyph('═'), None, "double lines are left to the font");
    }

    #[test]
    fn paste() {
        assert_eq!(paste_bytes("a\nb", false), b"a\rb");
        assert_eq!(paste_bytes("a\x1b[201~b", true), b"\x1b[200~a[201~b\x1b[201~");
    }

    #[test]
    fn colors() {
        let p = Palette::dark();
        assert_eq!(p.indexed(16), Rgb { r: 0, g: 0, b: 0 });
        assert_eq!(p.indexed(231), Rgb { r: 255, g: 255, b: 255 });
        assert_eq!(p.indexed(232), Rgb { r: 8, g: 8, b: 8 });
        assert_eq!(p.indexed(257), p.background);
    }

    #[cfg(unix)]
    fn wait(s: &Session, what: impl Fn(&str) -> bool) -> String {
        let start = Instant::now();
        loop {
            let text = s.text();
            if what(&text) || start.elapsed() > Duration::from_secs(10) {
                return text;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[cfg(unix)]
    fn sh(script: &str) -> Spawn {
        Spawn { program: Some(("/bin/sh".into(), vec!["-c".into(), script.into()])), ..Spawn::default() }
    }

    #[cfg(unix)]
    #[test]
    fn runs_a_program() {
        let dir = std::env::temp_dir();
        let s = Session::spawn(Spawn { cwd: Some(dir.clone()), ..sh("printf 'hello\\n'; pwd; printf '\\033]0;my title\\007'; read line; echo \"got $line\"; exit 3") }).unwrap();
        let text = wait(&s, |t| t.contains("hello"));
        assert!(text.contains("hello"), "{text}");
        let canonical = dir.canonicalize().unwrap();
        let text = wait(&s, |t| t.contains(canonical.to_str().unwrap()) || t.contains(dir.to_str().unwrap().trim_end_matches('/')));
        assert!(text.lines().count() >= 2, "{text}");
        s.input(&b"typed\r"[..]);
        let text = wait(&s, |t| t.contains("got typed"));
        assert!(text.contains("got typed"), "{text}");
        let start = Instant::now();
        while s.shared.exit().is_none() && start.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(s.shared.exit(), Some(Some(3)));
        assert_eq!(s.shared.title().as_deref(), Some("my title"));
        assert!(s.shared.output_count() > 0);
    }

    #[cfg(unix)]
    #[test]
    fn resizes_and_answers_queries() {
        let script = "sleep 0.3; stty size; printf '\\033]11;?\\007'; IFS= read -rs -t 2 -d $'\\a' r; [ -n \"$r\" ] && echo answered; sleep 2";
        let s = Session::spawn(Spawn { program: Some(("/bin/bash".into(), vec!["-c".into(), script.into()])), ..Spawn::default() }).unwrap();
        s.resize(Size { cols: 100, rows: 30, cell_width: 8, cell_height: 16 });
        let text = wait(&s, |t| t.contains("30 100"));
        assert!(text.contains("30 100"), "{text}");
        let text = wait(&s, |t| t.contains("answered"));
        assert!(text.contains("answered"), "the background color query got a reply: {text}");
    }
}
