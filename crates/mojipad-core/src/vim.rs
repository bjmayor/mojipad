//! Vim keys: the common subset of normal, insert and visual mode.
//!
//! The engine only reads the text (through [`Buf`]) and answers each key with
//! [`Effect`]s the editor applies in order; offsets in an effect are valid
//! after the effects before it. Keys it doesn't handle (`None`) go to the
//! editor as usual (typing in insert mode, arrow keys, shortcuts).

use std::ops::Range;

/// Read access to the text. Offsets are UTF-8 bytes; lines end with `\n`.
pub trait Buf {
    fn len(&self) -> usize;
    fn is_empty(&self) -> bool {
        self.len() == 0
    }
    /// Number of lines; text ending in `\n` has an empty last line.
    fn line_count(&self) -> usize;
    fn line_of(&self, offset: usize) -> usize;
    fn line_start(&self, line: usize) -> usize;
    /// Offset of the line's `\n` (or the end of the text).
    fn line_end(&self, line: usize) -> usize;
    fn char_at(&self, offset: usize) -> Option<char>;
    fn char_before(&self, offset: usize) -> Option<char>;
    fn slice(&self, range: Range<usize>) -> String;
}

impl Buf for str {
    fn len(&self) -> usize {
        str::len(self)
    }
    fn line_count(&self) -> usize {
        self.matches('\n').count() + 1
    }
    fn line_of(&self, offset: usize) -> usize {
        self[..offset.min(self.len())].matches('\n').count()
    }
    fn line_start(&self, line: usize) -> usize {
        if line == 0 {
            return 0;
        }
        self.match_indices('\n').nth(line - 1).map_or(self.len(), |(i, _)| i + 1)
    }
    fn line_end(&self, line: usize) -> usize {
        let s = Buf::line_start(self, line);
        self[s..].find('\n').map_or(self.len(), |i| s + i)
    }
    fn char_at(&self, offset: usize) -> Option<char> {
        self.get(offset..)?.chars().next()
    }
    fn char_before(&self, offset: usize) -> Option<char> {
        self.get(..offset)?.chars().next_back()
    }
    fn slice(&self, range: Range<usize>) -> String {
        self[range].to_string()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Normal,
    Insert,
    Visual,
    VisualLine,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Input {
    Char(char),
    Ctrl(char),
    Esc,
    Enter,
    Backspace,
    /// A key with no meaning here (Tab …): swallowed outside insert mode.
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Effect {
    /// Collapse the selection to a caret.
    Move(usize),
    Select { range: Range<usize>, reversed: bool },
    Edit { range: Range<usize>, text: String },
    Mode(Mode),
    Undo,
    Redo,
    /// Yanked or deleted text, for the system clipboard.
    Yank(String),
    /// `/` or `?`: ask for a pattern.
    SearchPrompt { forward: bool },
    /// `n` / `N`.
    SearchNext { forward: bool },
    /// `*` / `#`.
    SearchWord { word: String, forward: bool },
    /// `:`
    CommandLine,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Op {
    Delete,
    Change,
    Yank,
    Indent,
    Outdent,
    Lower,
    Upper,
    ToggleCase,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FindKind {
    F,
    BigF,
    T,
    BigT,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pending {
    None,
    G,
    Find(FindKind),
    Replace,
    /// `i` or `a` after an operator / in visual mode: a text object.
    Object { around: bool },
    /// `>` or `<` waiting for its second key.
    Shift(Op),
}

#[derive(Clone, Copy, Debug)]
enum Motion {
    Left,
    Right,
    Up,
    Down,
    NextLineStart,
    WordStart(bool),
    WordEnd(bool),
    WordBack(bool),
    LineStart,
    FirstNonBlank,
    LineEnd,
    /// `gg` (count: that line).
    Top,
    /// `G` (count: that line).
    Bottom,
    ParagraphFwd,
    ParagraphBack,
    Find(FindKind, char),
    RepeatFind(bool),
    MatchBracket,
    Lines(isize),
}

struct Target {
    pos: usize,
    linewise: bool,
    inclusive: bool,
}

#[derive(Clone, Debug, Default)]
struct Register {
    text: String,
    linewise: bool,
}

#[derive(Clone, Debug)]
struct Change {
    keys: Vec<Input>,
    inserted: Option<String>,
}

pub struct Vim {
    pub mode: Mode,
    count: Option<usize>,
    op: Option<(Op, usize)>,
    pending: Pending,
    want_col: Option<usize>,
    last_find: Option<(FindKind, char)>,
    search_forward: bool,
    register: Register,
    anchor: usize,
    head: usize,
    /// Keys of the command being typed, for `.`.
    keys: Vec<Input>,
    /// A change that entered insert mode, waiting for the inserted text.
    open_change: Option<(Vec<Input>, usize)>,
    last_change: Option<Change>,
    replaying: bool,
}

impl Default for Vim {
    fn default() -> Self {
        Self::new()
    }
}

/// Lines moved by Ctrl-D / Ctrl-U (half a typical window).
const HALF_PAGE: isize = 20;

fn class(c: char, big: bool) -> u8 {
    if c.is_whitespace() {
        0
    } else if big || c.is_alphanumeric() || c == '_' {
        1
    } else {
        2
    }
}

fn next<B: Buf + ?Sized>(b: &B, o: usize) -> usize {
    b.char_at(o).map_or(o, |c| o + c.len_utf8())
}

fn prev<B: Buf + ?Sized>(b: &B, o: usize) -> usize {
    b.char_before(o).map_or(o, |c| o - c.len_utf8())
}

fn first_non_blank<B: Buf + ?Sized>(b: &B, line: usize) -> usize {
    let (mut o, end) = (b.line_start(line), b.line_end(line));
    while o < end && b.char_at(o).is_some_and(|c| c == ' ' || c == '\t') {
        o = next(b, o);
    }
    o
}

fn indent_of<B: Buf + ?Sized>(b: &B, line: usize) -> String {
    b.slice(b.line_start(line)..first_non_blank(b, line))
}

fn col_of<B: Buf + ?Sized>(b: &B, o: usize) -> usize {
    let mut p = b.line_start(b.line_of(o));
    let mut n = 0;
    while p < o {
        p = next(b, p);
        n += 1;
    }
    n
}

/// The caret can't rest on a line's `\n` in normal mode (unless the line is empty).
fn clamp_normal<B: Buf + ?Sized>(b: &B, o: usize) -> usize {
    let line = b.line_of(o);
    let (start, end) = (b.line_start(line), b.line_end(line));
    if o >= end && end > start { prev(b, end) } else { o.min(b.len()) }
}

fn at_col<B: Buf + ?Sized>(b: &B, line: usize, col: usize) -> usize {
    let (mut o, end) = (b.line_start(line), b.line_end(line));
    let mut c = 0;
    while c < col && o < end {
        o = next(b, o);
        c += 1;
    }
    clamp_normal(b, o)
}

fn is_blank_line<B: Buf + ?Sized>(b: &B, line: usize) -> bool {
    first_non_blank(b, line) == b.line_end(line)
}

fn word_fwd<B: Buf + ?Sized>(b: &B, mut o: usize, big: bool) -> usize {
    if let Some(c) = b.char_at(o) {
        let k = class(c, big);
        if k != 0 {
            while b.char_at(o).is_some_and(|c| class(c, big) == k) {
                o = next(b, o);
            }
        }
    }
    while let Some(c) = b.char_at(o) {
        if c == '\n' {
            o += 1;
            if b.char_at(o) == Some('\n') {
                return o;
            }
        } else if c.is_whitespace() {
            o = next(b, o);
        } else {
            break;
        }
    }
    o
}

fn word_end<B: Buf + ?Sized>(b: &B, o: usize, big: bool) -> usize {
    let mut o = next(b, o);
    while b.char_at(o).is_some_and(char::is_whitespace) {
        o = next(b, o);
    }
    let Some(c) = b.char_at(o) else { return prev(b, o) };
    let k = class(c, big);
    loop {
        let n = next(b, o);
        if b.char_at(n).is_some_and(|c| class(c, big) == k) {
            o = n;
        } else {
            return o;
        }
    }
}

fn word_back<B: Buf + ?Sized>(b: &B, mut o: usize, big: bool) -> usize {
    while b.char_before(o).is_some_and(char::is_whitespace) {
        o = prev(b, o);
    }
    let Some(c) = b.char_before(o) else { return o };
    let k = class(c, big);
    while b.char_before(o).is_some_and(|c| class(c, big) == k) {
        o = prev(b, o);
    }
    o
}

const PAIRS: [(char, char); 4] = [('(', ')'), ('[', ']'), ('{', '}'), ('<', '>')];

/// The bracket matching the one at `o`.
fn match_bracket<B: Buf + ?Sized>(b: &B, o: usize) -> Option<usize> {
    let c = b.char_at(o)?;
    if let Some(&(open, close)) = PAIRS[..3].iter().find(|p| p.0 == c) {
        scan_close(b, next(b, o), open, close)
    } else if let Some(&(open, close)) = PAIRS[..3].iter().find(|p| p.1 == c) {
        scan_open(b, o, open, close)
    } else {
        None
    }
}

/// The unmatched `close` at or after `o`.
fn scan_close<B: Buf + ?Sized>(b: &B, mut o: usize, open: char, close: char) -> Option<usize> {
    let mut depth = 0;
    while let Some(c) = b.char_at(o) {
        if c == open {
            depth += 1;
        } else if c == close {
            if depth == 0 {
                return Some(o);
            }
            depth -= 1;
        }
        o = next(b, o);
    }
    None
}

/// The unmatched `open` before `o`.
fn scan_open<B: Buf + ?Sized>(b: &B, mut o: usize, open: char, close: char) -> Option<usize> {
    let mut depth = 0;
    while let Some(c) = b.char_before(o) {
        o = prev(b, o);
        if c == close {
            depth += 1;
        } else if c == open {
            if depth == 0 {
                return Some(o);
            }
            depth -= 1;
        }
    }
    None
}

/// The range of a text object at `o` (`iw`, `a"`, `i(` …); linewise for `ip`/`ap`.
fn text_object<B: Buf + ?Sized>(b: &B, o: usize, around: bool, ch: char) -> Option<(Range<usize>, bool)> {
    match ch {
        'w' | 'W' => {
            let big = ch == 'W';
            let c = b.char_at(o).filter(|c| *c != '\n')?;
            let k = class(c, big);
            let (mut s, mut e) = (o, next(b, o));
            while b.char_before(s).is_some_and(|c| c != '\n' && class(c, big) == k) {
                s = prev(b, s);
            }
            while b.char_at(e).is_some_and(|c| c != '\n' && class(c, big) == k) {
                e = next(b, e);
            }
            if around {
                let blank = |c: char| c == ' ' || c == '\t';
                let mut e2 = e;
                while b.char_at(e2).is_some_and(blank) {
                    e2 = next(b, e2);
                }
                if e2 > e {
                    e = e2;
                } else {
                    while b.char_before(s).is_some_and(blank) {
                        s = prev(b, s);
                    }
                }
            }
            Some((s..e, false))
        }
        '"' | '\'' | '`' => {
            let line = b.line_of(o);
            let (start, end) = (b.line_start(line), b.line_end(line));
            let mut quotes = Vec::new();
            let mut p = start;
            while p < end {
                if b.char_at(p) == Some(ch) && b.char_before(p) != Some('\\') {
                    quotes.push(p);
                }
                p = next(b, p);
            }
            let pairs = quotes.as_chunks::<2>().0;
            let pair = pairs.iter().find(|q| q[0] <= o && o <= q[1]).or_else(|| pairs.iter().find(|q| q[0] > o))?;
            let (q1, q2) = (pair[0], pair[1]);
            Some(if around { (q1..q2 + ch.len_utf8(), false) } else { (q1 + ch.len_utf8()..q2, false) })
        }
        'p' => {
            let line = b.line_of(o);
            let blank = is_blank_line(b, line);
            let (mut a, mut z) = (line, line);
            while a > 0 && is_blank_line(b, a - 1) == blank {
                a -= 1;
            }
            while z + 1 < b.line_count() && is_blank_line(b, z + 1) == blank {
                z += 1;
            }
            if around {
                while z + 1 < b.line_count() && is_blank_line(b, z + 1) != blank {
                    z += 1;
                }
            }
            Some((b.line_start(a)..b.line_start(z), true))
        }
        _ => {
            let &(open, close) = match ch {
                'b' | '(' | ')' => &PAIRS[0],
                '[' | ']' => &PAIRS[1],
                'B' | '{' | '}' => &PAIRS[2],
                '<' | '>' => &PAIRS[3],
                _ => return None,
            };
            let start = if b.char_at(o) == Some(open) { o } else { scan_open(b, o, open, close)? };
            let end = scan_close(b, start + open.len_utf8(), open, close)?;
            if around {
                return Some((start..end + close.len_utf8(), false));
            }
            let mut s = start + open.len_utf8();
            let mut e = end;
            // A block over several lines: keep the brackets' own lines.
            if b.char_at(s) == Some('\n') {
                s += 1;
                let close_line = b.line_of(end);
                if first_non_blank(b, close_line) == end && b.line_of(s) <= close_line {
                    e = b.line_start(close_line);
                }
            }
            Some((s..e.max(s), false))
        }
    }
}

/// Byte range of whole lines `a..=z`, plus the text a linewise register holds.
fn line_span<B: Buf + ?Sized>(b: &B, a: usize, z: usize) -> (Range<usize>, String) {
    let text = b.slice(b.line_start(a)..b.line_end(z)) + "\n";
    let range = if z + 1 < b.line_count() {
        b.line_start(a)..b.line_start(z + 1)
    } else if a > 0 {
        // Last line(s): take the newline before them instead.
        b.line_end(a - 1)..b.len()
    } else {
        0..b.len()
    };
    (range, text)
}

fn toggle_case(s: &str) -> String {
    s.chars()
        .flat_map(|c| -> Box<dyn Iterator<Item = char>> {
            if c.is_lowercase() { Box::new(c.to_uppercase()) } else { Box::new(c.to_lowercase()) }
        })
        .collect()
}

impl Vim {
    pub fn new() -> Self {
        Self {
            mode: Mode::Normal,
            count: None,
            op: None,
            pending: Pending::None,
            want_col: None,
            last_find: None,
            search_forward: true,
            register: Register::default(),
            anchor: 0,
            head: 0,
            keys: Vec::new(),
            open_change: None,
            last_change: None,
            replaying: false,
        }
    }

    /// Forget a half-typed command (tab switch, mouse click …) and return to
    /// normal mode.
    pub fn reset(&mut self) {
        self.mode = Mode::Normal;
        self.clear_pending();
        self.open_change = None;
    }

    fn clear_pending(&mut self) {
        self.count = None;
        self.op = None;
        self.pending = Pending::None;
    }

    /// The moving end of the visual selection.
    pub fn head(&self) -> usize {
        self.head
    }

    /// What's typed so far of a multi-key command (shown in the status bar).
    pub fn pending_keys(&self) -> String {
        let mut s = String::new();
        if self.mode == Mode::Insert {
            return s;
        }
        for k in &self.keys {
            if let Input::Char(c) = k {
                s.push(*c);
            }
        }
        s
    }

    /// The system clipboard's text, so `p` pastes what was copied elsewhere.
    pub fn sync_clipboard(&mut self, text: Option<String>) {
        if let Some(t) = text
            && t != self.register.text
        {
            self.register = Register { linewise: t.ends_with('\n'), text: t };
        }
    }

    /// Handle one key. `cursor` is the editor caret (in visual mode the
    /// engine tracks its own head). `None`: not a vim key, let the editor
    /// have it.
    pub fn key<B: Buf + ?Sized>(&mut self, input: Input, b: &B, cursor: usize) -> Option<Vec<Effect>> {
        let mut fx = Vec::new();
        match self.mode {
            Mode::Insert => {
                if !matches!(input, Input::Esc | Input::Ctrl('[') | Input::Ctrl('c')) {
                    return None;
                }
                self.leave_insert(b, cursor, &mut fx);
                return Some(fx);
            }
            Mode::Visual | Mode::VisualLine => {
                self.visual_key(input, b, &mut fx);
                return Some(fx);
            }
            Mode::Normal => {}
        }
        let idle = self.count.is_none() && self.op.is_none() && self.pending == Pending::None;
        if idle {
            self.keys.clear();
        }
        // Esc with nothing pending isn't ours (closes the find bar …).
        if input == Input::Esc && idle {
            return None;
        }
        self.keys.push(input.clone());
        let cursor = cursor.min(b.len());
        self.normal_key(input, b, cursor, &mut fx);
        let done = self.count.is_none() && self.op.is_none() && self.pending == Pending::None;
        if done && !self.replaying {
            let edited = fx.iter().any(|e| matches!(e, Effect::Edit { .. }));
            if self.mode == Mode::Insert {
                let at = fx.iter().rev().find_map(|e| match e {
                    Effect::Move(o) => Some(*o),
                    _ => None,
                });
                self.open_change = Some((self.keys.clone(), at.unwrap_or(cursor)));
            } else if edited && self.keys.first() != Some(&Input::Char('.')) {
                self.last_change = Some(Change { keys: self.keys.clone(), inserted: None });
            }
        }
        Some(fx)
    }

    fn leave_insert<B: Buf + ?Sized>(&mut self, b: &B, cursor: usize, fx: &mut Vec<Effect>) {
        self.mode = Mode::Normal;
        if let Some((keys, start)) = self.open_change.take()
            && !self.replaying
        {
            let inserted = if cursor >= start { b.slice(start..cursor.min(b.len())) } else { String::new() };
            self.last_change = Some(Change { keys, inserted: Some(inserted) });
        }
        let line_start = b.line_start(b.line_of(cursor));
        let to = if cursor > line_start { prev(b, cursor) } else { cursor };
        fx.push(Effect::Mode(Mode::Normal));
        fx.push(Effect::Move(clamp_normal(b, to)));
    }

    fn take_count(&mut self) -> usize {
        self.count.take().unwrap_or(1)
    }

    fn normal_key<B: Buf + ?Sized>(&mut self, input: Input, b: &B, cur: usize, fx: &mut Vec<Effect>) {
        // Multi-key commands.
        match self.pending {
            Pending::None => {}
            Pending::G => {
                self.pending = Pending::None;
                match input {
                    Input::Char('g') => self.motion_key(Motion::Top, b, cur, fx),
                    Input::Char('u') => self.start_op(Op::Lower, b, cur, fx),
                    Input::Char('U') => self.start_op(Op::Upper, b, cur, fx),
                    Input::Char('~') => self.start_op(Op::ToggleCase, b, cur, fx),
                    _ => self.clear_pending(),
                }
                return;
            }
            Pending::Find(kind) => {
                self.pending = Pending::None;
                match input {
                    Input::Char(c) => self.motion_key(Motion::Find(kind, c), b, cur, fx),
                    _ => self.clear_pending(),
                }
                return;
            }
            Pending::Replace => {
                self.pending = Pending::None;
                if let Input::Char(c) = input {
                    let n = self.take_count();
                    let end = b.line_end(b.line_of(cur));
                    let mut e = cur;
                    let mut k = 0;
                    while k < n && e < end {
                        e = next(b, e);
                        k += 1;
                    }
                    if k == n {
                        fx.push(Effect::Edit { range: cur..e, text: c.to_string().repeat(n) });
                        fx.push(Effect::Move(cur + c.len_utf8() * (n - 1)));
                    }
                }
                self.clear_pending();
                return;
            }
            Pending::Object { around } => {
                self.pending = Pending::None;
                let Input::Char(c) = input else { return self.clear_pending() };
                let Some((op, _)) = self.op.take() else { return self.clear_pending() };
                self.count = None;
                if let Some((range, linewise)) = text_object(b, cur, around, c) {
                    if linewise {
                        let (a, z) = (b.line_of(range.start), b.line_of(range.end));
                        self.apply_lines(op, b, cur, a, z, fx);
                    } else {
                        self.apply_op(op, b, range, fx);
                    }
                }
                return;
            }
            Pending::Shift(op) => {
                self.pending = Pending::None;
                let same = matches!((op, &input), (Op::Indent, Input::Char('>')) | (Op::Outdent, Input::Char('<')));
                if same {
                    let n = self.take_count();
                    let l = b.line_of(cur);
                    self.apply_lines(op, b, cur, l, (l + n - 1).min(b.line_count() - 1), fx);
                } else {
                    self.op = Some((op, self.count.take().unwrap_or(1)));
                    self.normal_key(input, b, cur, fx);
                }
                return;
            }
        }

        let c = match input {
            Input::Char(c) => c,
            Input::Esc => return self.clear_pending(),
            Input::Enter => return self.motion_key(Motion::NextLineStart, b, cur, fx),
            Input::Backspace => return self.motion_key(Motion::Left, b, cur, fx),
            Input::Ctrl('r') => {
                let n = self.take_count();
                fx.extend(std::iter::repeat_n(Effect::Redo, n));
                return;
            }
            Input::Ctrl('d') | Input::Ctrl('f') => {
                let n = if input == Input::Ctrl('f') { 2 * HALF_PAGE } else { HALF_PAGE };
                return self.motion_key(Motion::Lines(n), b, cur, fx);
            }
            Input::Ctrl('u') | Input::Ctrl('b') => {
                let n = if input == Input::Ctrl('b') { 2 * HALF_PAGE } else { HALF_PAGE };
                return self.motion_key(Motion::Lines(-n), b, cur, fx);
            }
            _ => return self.clear_pending(),
        };

        // Counts ("0" alone is a motion).
        if c.is_ascii_digit() && (c != '0' || self.count.is_some()) {
            let d = c as usize - '0' as usize;
            self.count = Some(self.count.unwrap_or(0).saturating_mul(10).saturating_add(d).min(100_000));
            return;
        }

        // Operators and their doubled forms (dd, yy, cc, gUU …).
        let op = match c {
            'd' => Some(Op::Delete),
            'c' => Some(Op::Change),
            'y' => Some(Op::Yank),
            _ => None,
        };
        if let Some(op) = op {
            return self.start_op(op, b, cur, fx);
        }
        if (c == 'i' || c == 'a') && self.op.is_some() {
            self.pending = Pending::Object { around: c == 'a' };
            return;
        }
        if let Some(m) = self.motion_for(c) {
            return self.motion_key(m, b, cur, fx);
        }
        if self.op.is_some() {
            // An operator followed by something that isn't a motion.
            return self.clear_pending();
        }

        let n = self.take_count();
        let line = b.line_of(cur);
        let (ls, le) = (b.line_start(line), b.line_end(line));
        match c {
            'g' => {
                self.count = (n > 1).then_some(n);
                self.pending = Pending::G;
            }
            'f' | 'F' | 't' | 'T' => {
                self.count = (n > 1).then_some(n);
                let k = match c {
                    'f' => FindKind::F,
                    'F' => FindKind::BigF,
                    't' => FindKind::T,
                    _ => FindKind::BigT,
                };
                self.pending = Pending::Find(k);
            }
            'r' => {
                self.count = Some(n);
                self.pending = Pending::Replace;
            }
            '>' | '<' => {
                self.count = Some(n);
                self.pending = Pending::Shift(if c == '>' { Op::Indent } else { Op::Outdent });
            }
            'i' => self.insert_at(cur, fx),
            'a' => self.insert_at(if cur < le { next(b, cur) } else { cur }, fx),
            'I' => self.insert_at(first_non_blank(b, line), fx),
            'A' => self.insert_at(le, fx),
            'o' => {
                let indent = indent_of(b, line);
                fx.push(Effect::Edit { range: le..le, text: format!("\n{indent}") });
                self.insert_at(le + 1 + indent.len(), fx);
            }
            'O' => {
                let indent = indent_of(b, line);
                fx.push(Effect::Edit { range: ls..ls, text: format!("{indent}\n") });
                self.insert_at(ls + indent.len(), fx);
            }
            'x' | 's' => {
                let mut e = cur;
                for _ in 0..n {
                    if e < le {
                        e = next(b, e);
                    }
                }
                let op = if c == 'x' { Op::Delete } else { Op::Change };
                if e > cur || op == Op::Change {
                    self.apply_op(op, b, cur..e, fx);
                }
            }
            'X' => {
                let mut s = cur;
                for _ in 0..n {
                    if s > ls {
                        s = prev(b, s);
                    }
                }
                if s < cur {
                    self.apply_op(Op::Delete, b, s..cur, fx);
                }
            }
            'D' | 'C' => {
                let op = if c == 'D' { Op::Delete } else { Op::Change };
                let z = (line + n - 1).min(b.line_count() - 1);
                self.apply_op(op, b, cur..b.line_end(z), fx);
            }
            'S' => self.apply_lines(Op::Change, b, cur, line, (line + n - 1).min(b.line_count() - 1), fx),
            'Y' => self.apply_lines(Op::Yank, b, cur, line, (line + n - 1).min(b.line_count() - 1), fx),
            'p' | 'P' => self.paste(c == 'p', n, b, cur, fx),
            'J' => {
                let z = (line + n.max(2) - 1).min(b.line_count() - 1);
                if z > line {
                    let mut out = String::new();
                    let mut at = 0;
                    for l in line..=z {
                        let s = b.slice(b.line_start(l)..b.line_end(l));
                        if l == line {
                            out.push_str(s.trim_end());
                        } else {
                            let t = s.trim_start();
                            at = out.len();
                            if !t.is_empty() && !out.is_empty() && !t.starts_with(')') {
                                out.push(' ');
                            }
                            out.push_str(t);
                        }
                    }
                    fx.push(Effect::Edit { range: ls..b.line_end(z), text: out });
                    fx.push(Effect::Move(ls + at));
                }
            }
            '~' => {
                let mut e = cur;
                for _ in 0..n {
                    if e < le {
                        e = next(b, e);
                    }
                }
                if e > cur {
                    fx.push(Effect::Edit { range: cur..e, text: toggle_case(&b.slice(cur..e)) });
                    fx.push(Effect::Move(if e < le { e } else { prev(b, e) }));
                }
            }
            'u' => fx.extend(std::iter::repeat_n(Effect::Undo, n)),
            '.' => self.repeat(b, cur, fx),
            'v' | 'V' => {
                self.mode = if c == 'v' { Mode::Visual } else { Mode::VisualLine };
                self.anchor = cur;
                self.head = cur;
                fx.push(Effect::Mode(self.mode));
                fx.push(self.visual_selection(b));
            }
            '/' | '?' => {
                self.search_forward = c == '/';
                fx.push(Effect::SearchPrompt { forward: c == '/' });
            }
            'n' => fx.push(Effect::SearchNext { forward: self.search_forward }),
            'N' => fx.push(Effect::SearchNext { forward: !self.search_forward }),
            '*' | '#' => {
                if let Some((r, _)) = text_object(b, cur, false, 'w') {
                    let word = b.slice(r);
                    if word.chars().next().is_some_and(|c| class(c, false) == 1) {
                        self.search_forward = c == '*';
                        fx.push(Effect::SearchWord { word, forward: c == '*' });
                    }
                }
            }
            ':' => fx.push(Effect::CommandLine),
            _ => {}
        }
    }

    fn start_op<B: Buf + ?Sized>(&mut self, op: Op, b: &B, cur: usize, fx: &mut Vec<Effect>) {
        let n = self.take_count();
        match self.op {
            // Doubled: dd, cc, yy, gUU / gUgU …
            Some((o, n0)) if o == op => {
                self.op = None;
                let l = b.line_of(cur);
                let z = (l + n * n0 - 1).min(b.line_count() - 1);
                self.apply_lines(op, b, cur, l, z, fx);
            }
            Some(_) => self.clear_pending(),
            None => self.op = Some((op, n)),
        }
    }

    fn motion_for(&self, c: char) -> Option<Motion> {
        Some(match c {
            'h' => Motion::Left,
            'l' | ' ' => Motion::Right,
            'j' => Motion::Down,
            'k' => Motion::Up,
            '+' => Motion::NextLineStart,
            'w' => Motion::WordStart(false),
            'W' => Motion::WordStart(true),
            'e' => Motion::WordEnd(false),
            'E' => Motion::WordEnd(true),
            'b' => Motion::WordBack(false),
            'B' => Motion::WordBack(true),
            '0' => Motion::LineStart,
            '^' => Motion::FirstNonBlank,
            '$' => Motion::LineEnd,
            'G' => Motion::Bottom,
            '}' => Motion::ParagraphFwd,
            '{' => Motion::ParagraphBack,
            ';' => Motion::RepeatFind(false),
            ',' => Motion::RepeatFind(true),
            '%' => Motion::MatchBracket,
            _ => return None,
        })
    }

    /// Where `m` goes from `cur`, `n` times.
    fn target<B: Buf + ?Sized>(&mut self, m: Motion, n: usize, explicit: bool, b: &B, cur: usize) -> Option<Target> {
        let line = b.line_of(cur);
        let last = b.line_count() - 1;
        let excl = |pos| Some(Target { pos, linewise: false, inclusive: false });
        let incl = |pos| Some(Target { pos, linewise: false, inclusive: true });
        if !matches!(m, Motion::Up | Motion::Down | Motion::Lines(_)) {
            self.want_col = None;
        }
        match m {
            Motion::Left => {
                let ls = b.line_start(line);
                let mut o = cur;
                for _ in 0..n {
                    if o > ls {
                        o = prev(b, o);
                    }
                }
                excl(o)
            }
            Motion::Right => {
                let le = b.line_end(line);
                let mut o = cur;
                for _ in 0..n {
                    if o < le {
                        o = next(b, o);
                    }
                }
                excl(o)
            }
            Motion::Up | Motion::Down | Motion::Lines(_) => {
                let delta = match m {
                    Motion::Up => -(n as isize),
                    Motion::Down => n as isize,
                    Motion::Lines(d) => d,
                    _ => 0,
                };
                let to = (line as isize + delta).clamp(0, last as isize) as usize;
                let col = *self.want_col.get_or_insert_with(|| col_of(b, cur));
                Some(Target { pos: at_col(b, to, col), linewise: true, inclusive: false })
            }
            Motion::NextLineStart => {
                let to = (line + n).min(last);
                Some(Target { pos: first_non_blank(b, to), linewise: true, inclusive: false })
            }
            Motion::WordStart(big) => {
                let mut o = cur;
                for _ in 0..n {
                    o = word_fwd(b, o, big);
                }
                excl(o)
            }
            Motion::WordEnd(big) => {
                let mut o = cur;
                for _ in 0..n {
                    o = word_end(b, o, big);
                }
                incl(o)
            }
            Motion::WordBack(big) => {
                let mut o = cur;
                for _ in 0..n {
                    o = word_back(b, o, big);
                }
                excl(o)
            }
            Motion::LineStart => excl(b.line_start(line)),
            Motion::FirstNonBlank => excl(first_non_blank(b, line)),
            Motion::LineEnd => {
                self.want_col = Some(usize::MAX);
                let z = (line + n - 1).min(last);
                let (s, e) = (b.line_start(z), b.line_end(z));
                incl(if e > s { prev(b, e) } else { e })
            }
            Motion::Top | Motion::Bottom => {
                let to = if explicit { n.clamp(1, last + 1) - 1 } else if matches!(m, Motion::Top) { 0 } else { last };
                Some(Target { pos: first_non_blank(b, to), linewise: true, inclusive: false })
            }
            Motion::ParagraphFwd | Motion::ParagraphBack => {
                let fwd = matches!(m, Motion::ParagraphFwd);
                let mut l = line;
                for _ in 0..n {
                    // Skip blank lines, then the paragraph, stop on the next blank.
                    loop {
                        let next_l = if fwd { l + 1 } else { l.wrapping_sub(1) };
                        if next_l > last {
                            l = if fwd { last } else { 0 };
                            break;
                        }
                        l = next_l;
                        if is_blank_line(b, l) && !is_blank_line(b, if fwd { l - 1 } else { l + 1 }) {
                            break;
                        }
                    }
                }
                let pos = if l == last && !is_blank_line(b, l) && fwd {
                    let (s, e) = (b.line_start(l), b.line_end(l));
                    if e > s { prev(b, e) } else { e }
                } else {
                    b.line_start(l)
                };
                excl(pos)
            }
            Motion::Find(kind, c) => {
                self.last_find = Some((kind, c));
                self.find_char(kind, c, n, b, cur, false)
            }
            Motion::RepeatFind(reverse) => {
                let (kind, c) = self.last_find?;
                let kind = if reverse {
                    match kind {
                        FindKind::F => FindKind::BigF,
                        FindKind::BigF => FindKind::F,
                        FindKind::T => FindKind::BigT,
                        FindKind::BigT => FindKind::T,
                    }
                } else {
                    kind
                };
                self.find_char(kind, c, n, b, cur, true)
            }
            Motion::MatchBracket => {
                let le = b.line_end(line);
                let mut o = cur;
                while o < le && !b.char_at(o).is_some_and(|c| "()[]{}".contains(c)) {
                    o = next(b, o);
                }
                incl(match_bracket(b, o)?)
            }
        }
    }

    fn find_char<B: Buf + ?Sized>(
        &self,
        kind: FindKind,
        c: char,
        n: usize,
        b: &B,
        cur: usize,
        repeat: bool,
    ) -> Option<Target> {
        let line = b.line_of(cur);
        let (ls, le) = (b.line_start(line), b.line_end(line));
        let mut o = cur;
        let fwd = matches!(kind, FindKind::F | FindKind::T);
        let till = matches!(kind, FindKind::T | FindKind::BigT);
        // `;` after `t` must not stick on the character it stopped before.
        if repeat && till {
            o = if fwd { next(b, o) } else { prev(b, o) };
        }
        for _ in 0..n {
            loop {
                o = if fwd { next(b, o) } else { prev(b, o) };
                if (fwd && o >= le) || (!fwd && (o < ls || o == ls && b.char_at(o) != Some(c))) {
                    return None;
                }
                if b.char_at(o) == Some(c) {
                    break;
                }
                if !fwd && o == ls {
                    return None;
                }
            }
        }
        let pos = if till { if fwd { prev(b, o) } else { next(b, o) } } else { o };
        Some(Target { pos, linewise: false, inclusive: fwd })
    }

    fn motion_key<B: Buf + ?Sized>(&mut self, m: Motion, b: &B, cur: usize, fx: &mut Vec<Effect>) {
        let explicit = self.count.is_some();
        let n = self.take_count();
        let Some((op, n0)) = self.op.take() else {
            if let Some(t) = self.target(m, n, explicit, b, cur) {
                fx.push(Effect::Move(clamp_normal(b, t.pos)));
            }
            return;
        };
        let explicit = explicit || n0 > 1;
        let n = n * n0;
        // `cw` on a word changes to its end, like `ce`.
        let m = match (op, m) {
            (Op::Change, Motion::WordStart(big)) if b.char_at(cur).is_some_and(|c| !c.is_whitespace()) => {
                Motion::WordEnd(big)
            }
            _ => m,
        };
        let m = match (op, m) {
            // `ce` from the last character of a word must not take the next.
            (Op::Change, Motion::WordEnd(big)) => {
                let end_here = b.char_at(next(b, cur)).is_none_or(|c| class(c, big) != class(b.char_at(cur).unwrap_or(' '), big));
                if end_here && n == 1 {
                    return self.apply_op(op, b, cur..next(b, cur), fx);
                }
                Motion::WordEnd(big)
            }
            _ => m,
        };
        let Some(t) = self.target(m, n, explicit, b, cur) else { return };
        if t.linewise {
            let (a, z) = (b.line_of(cur.min(t.pos)), b.line_of(cur.max(t.pos)));
            return self.apply_lines(op, b, cur, a, z, fx);
        }
        let (s, mut e) = (cur.min(t.pos), cur.max(t.pos));
        if t.inclusive {
            e = next(b, e);
        }
        // `dw` on a line's last word stops at the line end.
        if matches!(m, Motion::WordStart(_)) && b.line_of(e) > b.line_of(s) {
            e = b.line_end(b.line_of(s)).max(s);
        }
        if e > s || op == Op::Change {
            self.apply_op(op, b, s..e, fx);
        }
    }

    fn insert_at(&mut self, o: usize, fx: &mut Vec<Effect>) {
        self.mode = Mode::Insert;
        fx.push(Effect::Move(o));
        fx.push(Effect::Mode(Mode::Insert));
    }

    fn set_register(&mut self, text: String, linewise: bool, fx: &mut Vec<Effect>) {
        fx.push(Effect::Yank(text.clone()));
        self.register = Register { text, linewise };
    }

    /// A characterwise operator on `range`.
    fn apply_op<B: Buf + ?Sized>(&mut self, op: Op, b: &B, range: Range<usize>, fx: &mut Vec<Effect>) {
        let text = b.slice(range.clone());
        let s = range.start;
        match op {
            Op::Delete => {
                self.set_register(text, false, fx);
                fx.push(Effect::Edit { range: range.clone(), text: String::new() });
                // The character after the deletion lands at `s`.
                let line_start = b.line_start(b.line_of(s));
                let at_end = b.char_at(range.end).is_none_or(|c| c == '\n');
                fx.push(Effect::Move(if at_end && s > line_start { prev(b, s) } else { s }));
            }
            Op::Change => {
                self.set_register(text, false, fx);
                fx.push(Effect::Edit { range, text: String::new() });
                self.insert_at(s, fx);
            }
            Op::Yank => {
                self.set_register(text, false, fx);
                fx.push(Effect::Move(s));
            }
            Op::Lower | Op::Upper | Op::ToggleCase => {
                let new = match op {
                    Op::Lower => text.to_lowercase(),
                    Op::Upper => text.to_uppercase(),
                    _ => toggle_case(&text),
                };
                fx.push(Effect::Edit { range, text: new });
                fx.push(Effect::Move(s));
            }
            Op::Indent | Op::Outdent => {
                let (a, z) = (b.line_of(s), b.line_of(range.end.max(s)));
                self.apply_lines(op, b, s, a, z, fx);
            }
        }
    }

    /// A linewise operator on lines `a..=z`.
    fn apply_lines<B: Buf + ?Sized>(&mut self, op: Op, b: &B, cur: usize, a: usize, z: usize, fx: &mut Vec<Effect>) {
        let (span, text) = line_span(b, a, z);
        match op {
            Op::Delete => {
                self.set_register(text, true, fx);
                // Where the caret goes: first non-blank of the line that
                // moves up into place (or of the line above, at the end).
                let to = if z + 1 < b.line_count() {
                    span.start + (first_non_blank(b, z + 1) - b.line_start(z + 1))
                } else if a > 0 {
                    first_non_blank(b, a - 1)
                } else {
                    0
                };
                fx.push(Effect::Edit { range: span, text: String::new() });
                fx.push(Effect::Move(to));
            }
            Op::Change => {
                self.set_register(text, true, fx);
                let indent = indent_of(b, a);
                let start = b.line_start(a);
                fx.push(Effect::Edit { range: start..b.line_end(z), text: indent.clone() });
                self.insert_at(start + indent.len(), fx);
            }
            Op::Yank => {
                self.set_register(text, true, fx);
                if b.line_of(cur) != a {
                    fx.push(Effect::Move(at_col(b, a, col_of(b, cur))));
                }
            }
            Op::Indent | Op::Outdent => {
                let start = b.line_start(a);
                let mut out = String::new();
                for l in a..=z {
                    let s = b.slice(b.line_start(l)..b.line_end(l));
                    if l > a {
                        out.push('\n');
                    }
                    if op == Op::Indent {
                        if !s.is_empty() {
                            out.push_str("    ");
                        }
                        out.push_str(&s);
                    } else {
                        let cut = if s.starts_with('\t') {
                            1
                        } else {
                            s.bytes().take(4).take_while(|c| *c == b' ').count()
                        };
                        out.push_str(&s[cut..]);
                    }
                }
                let fnb = out.len() - out.trim_start_matches([' ', '\t']).len();
                fx.push(Effect::Edit { range: start..b.line_end(z), text: out });
                fx.push(Effect::Move(start + fnb));
            }
            Op::Lower | Op::Upper | Op::ToggleCase => {
                let r = b.line_start(a)..b.line_end(z);
                self.apply_op(op, b, r, fx);
                fx.push(Effect::Move(cur));
            }
        }
    }

    fn paste<B: Buf + ?Sized>(&mut self, after: bool, n: usize, b: &B, cur: usize, fx: &mut Vec<Effect>) {
        if self.register.text.is_empty() {
            return;
        }
        let line = b.line_of(cur);
        if self.register.linewise {
            let body = self.register.text.repeat(n);
            let indent = body.len() - body.trim_start_matches([' ', '\t']).len();
            if after {
                let le = b.line_end(line);
                let text = format!("\n{}", body.strip_suffix('\n').unwrap_or(&body));
                fx.push(Effect::Edit { range: le..le, text });
                fx.push(Effect::Move(le + 1 + indent));
            } else {
                let ls = b.line_start(line);
                fx.push(Effect::Edit { range: ls..ls, text: body });
                fx.push(Effect::Move(ls + indent));
            }
        } else {
            let body = self.register.text.repeat(n);
            let at = if after && b.char_at(cur).is_some_and(|c| c != '\n') { next(b, cur) } else { cur };
            let last = body.chars().next_back().map_or(0, char::len_utf8);
            fx.push(Effect::Edit { range: at..at, text: body.clone() });
            fx.push(Effect::Move(at + body.len() - last));
        }
    }

    /// `.`: replay the last change (and the text typed with it).
    fn repeat<B: Buf + ?Sized>(&mut self, b: &B, cur: usize, fx: &mut Vec<Effect>) {
        let Some(change) = self.last_change.clone() else { return };
        self.replaying = true;
        self.clear_pending();
        let mut sub = Vec::new();
        for k in &change.keys {
            if let Some(more) = self.key(k.clone(), b, cur) {
                sub.extend(more);
            }
        }
        if let Some(text) = change.inserted {
            // After the replayed keys the caret is where typing started.
            let at = sub.iter().rev().find_map(|e| match e {
                Effect::Move(o) => Some(*o),
                _ => None,
            });
            let at = at.unwrap_or(cur);
            if !text.is_empty() {
                sub.push(Effect::Edit { range: at..at, text: text.clone() });
            }
            self.mode = Mode::Normal;
            sub.push(Effect::Mode(Mode::Normal));
            let end = at + text.len();
            // Back onto the last typed character, as Esc does.
            let back = text.chars().next_back().map_or(0, char::len_utf8);
            sub.push(Effect::Move(end - back));
        }
        self.open_change = None;
        self.replaying = false;
        fx.extend(sub);
    }

    // -------------------------------------------------------------------
    // Visual mode

    fn visual_range<B: Buf + ?Sized>(&self, b: &B) -> Range<usize> {
        let (s, e) = (self.anchor.min(self.head), self.anchor.max(self.head));
        if self.mode == Mode::VisualLine {
            b.line_start(b.line_of(s))..b.line_end(b.line_of(e))
        } else {
            s..next(b, e).min(b.len())
        }
    }

    fn visual_selection<B: Buf + ?Sized>(&self, b: &B) -> Effect {
        Effect::Select { range: self.visual_range(b), reversed: self.head < self.anchor }
    }

    fn visual_key<B: Buf + ?Sized>(&mut self, input: Input, b: &B, fx: &mut Vec<Effect>) {
        self.anchor = self.anchor.min(b.len());
        self.head = self.head.min(b.len());
        let head = self.head;
        match self.pending {
            Pending::G => {
                self.pending = Pending::None;
                match input {
                    Input::Char('g') => self.visual_motion(Motion::Top, b, fx),
                    Input::Char('u') => self.visual_op(Op::Lower, b, fx),
                    Input::Char('U') => self.visual_op(Op::Upper, b, fx),
                    _ => self.count = None,
                }
                return;
            }
            Pending::Find(kind) => {
                self.pending = Pending::None;
                if let Input::Char(c) = input {
                    self.visual_motion(Motion::Find(kind, c), b, fx);
                }
                return;
            }
            Pending::Object { around } => {
                self.pending = Pending::None;
                if let Input::Char(c) = input
                    && let Some((r, _)) = text_object(b, head, around, c)
                    && r.end > r.start
                {
                    self.anchor = r.start;
                    self.head = prev(b, r.end);
                    fx.push(self.visual_selection(b));
                }
                return;
            }
            _ => {}
        }
        let c = match input {
            Input::Char(c) => c,
            Input::Esc | Input::Ctrl('[') | Input::Ctrl('c') => return self.exit_visual(b, head, fx),
            Input::Ctrl('d') => return self.visual_motion(Motion::Lines(HALF_PAGE), b, fx),
            Input::Ctrl('u') => return self.visual_motion(Motion::Lines(-HALF_PAGE), b, fx),
            Input::Enter => return self.visual_motion(Motion::NextLineStart, b, fx),
            _ => return,
        };
        if c.is_ascii_digit() && (c != '0' || self.count.is_some()) {
            self.count = Some(self.count.unwrap_or(0) * 10 + (c as usize - '0' as usize));
            return;
        }
        if let Some(m) = self.motion_for(c) {
            return self.visual_motion(m, b, fx);
        }
        match c {
            'g' => self.pending = Pending::G,
            'f' | 'F' | 't' | 'T' => {
                self.pending = Pending::Find(match c {
                    'f' => FindKind::F,
                    'F' => FindKind::BigF,
                    't' => FindKind::T,
                    _ => FindKind::BigT,
                })
            }
            'i' | 'a' => self.pending = Pending::Object { around: c == 'a' },
            'o' => {
                std::mem::swap(&mut self.anchor, &mut self.head);
                fx.push(self.visual_selection(b));
            }
            'v' | 'V' => {
                let m = if c == 'v' { Mode::Visual } else { Mode::VisualLine };
                if self.mode == m {
                    return self.exit_visual(b, head, fx);
                }
                self.mode = m;
                fx.push(Effect::Mode(m));
                fx.push(self.visual_selection(b));
            }
            'd' | 'x' | 'X' | 'D' => self.visual_op(Op::Delete, b, fx),
            'c' | 's' => self.visual_op(Op::Change, b, fx),
            'y' => self.visual_op(Op::Yank, b, fx),
            '>' => self.visual_op(Op::Indent, b, fx),
            '<' => self.visual_op(Op::Outdent, b, fx),
            '~' => self.visual_op(Op::ToggleCase, b, fx),
            'u' => self.visual_op(Op::Lower, b, fx),
            'U' => self.visual_op(Op::Upper, b, fx),
            'J' => {
                let (a, z) = (b.line_of(self.anchor.min(head)), b.line_of(self.anchor.max(head)));
                self.exit_visual(b, b.line_start(a), fx);
                self.count = Some((z - a + 1).max(2));
                self.normal_key(Input::Char('J'), b, b.line_start(a), fx);
            }
            'p' | 'P' => {
                let r = self.visual_range(b);
                let range = if self.mode == Mode::VisualLine { line_span(b, b.line_of(r.start), b.line_of(r.end)).0 } else { r };
                let reg = self.register.clone();
                let mut text = reg.text.clone();
                if self.mode == Mode::VisualLine && !reg.linewise {
                    text.push('\n');
                }
                if self.mode == Mode::Visual && reg.linewise {
                    text = format!("\n{}", text);
                }
                let start = range.start;
                if self.mode == Mode::VisualLine && range.end == b.len() && start > 0 && b.char_at(start) == Some('\n') {
                    text = format!("\n{}", text.strip_suffix('\n').unwrap_or(&text));
                }
                fx.push(Effect::Edit { range, text });
                self.mode = Mode::Normal;
                fx.push(Effect::Mode(Mode::Normal));
                fx.push(Effect::Move(start));
            }
            ':' => {
                self.exit_visual(b, head, fx);
                fx.push(Effect::CommandLine);
            }
            _ => {}
        }
    }

    fn visual_motion<B: Buf + ?Sized>(&mut self, m: Motion, b: &B, fx: &mut Vec<Effect>) {
        let explicit = self.count.is_some();
        let n = self.take_count();
        if let Some(t) = self.target(m, n, explicit, b, self.head) {
            self.head = clamp_normal(b, t.pos);
            fx.push(self.visual_selection(b));
        }
    }

    fn visual_op<B: Buf + ?Sized>(&mut self, op: Op, b: &B, fx: &mut Vec<Effect>) {
        let r = self.visual_range(b);
        let linewise = self.mode == Mode::VisualLine;
        self.mode = Mode::Normal;
        self.count = None;
        fx.push(Effect::Mode(Mode::Normal));
        if linewise || matches!(op, Op::Indent | Op::Outdent) {
            let (a, z) = (b.line_of(r.start), b.line_of(r.end));
            self.apply_lines(op, b, r.start, a, z, fx);
        } else {
            self.apply_op(op, b, r, fx);
        }
    }

    fn exit_visual<B: Buf + ?Sized>(&mut self, b: &B, at: usize, fx: &mut Vec<Effect>) {
        self.mode = Mode::Normal;
        self.clear_pending();
        fx.push(Effect::Mode(Mode::Normal));
        fx.push(Effect::Move(clamp_normal(b, at)));
    }
}

// -----------------------------------------------------------------------
// Ex commands

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ex {
    Write,
    Quit { force: bool },
    WriteQuit,
    /// `:42`: go to line 42 (1-based).
    Goto(usize),
    Substitute(Substitute),
    /// `:noh`
    NoHighlight,
    Unknown(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Substitute {
    /// 0-based inclusive line range; `None` = the current line.
    pub lines: Option<(usize, usize)>,
    /// Every line (`%`).
    pub whole: bool,
    /// Rust regex syntax (translated from Vim's).
    pub pattern: String,
    /// Replacement in `$1` syntax.
    pub replacement: String,
    pub global: bool,
    pub ignore_case: bool,
}

pub fn parse_ex(cmd: &str) -> Ex {
    let cmd = cmd.trim().trim_start_matches(':').trim();
    match cmd {
        "w" | "write" => return Ex::Write,
        "q" | "quit" | "close" => return Ex::Quit { force: false },
        "q!" | "quit!" => return Ex::Quit { force: true },
        "wq" | "x" | "xit" | "exit" => return Ex::WriteQuit,
        "noh" | "nohl" | "nohlsearch" => return Ex::NoHighlight,
        _ => {}
    }
    if let Ok(n) = cmd.parse::<usize>() {
        return Ex::Goto(n);
    }
    // [range]s/pat/rep/[flags]
    let (range, rest) = split_range(cmd);
    if let Some(rest) = rest.strip_prefix("substitute").or_else(|| rest.strip_prefix('s'))
        && let Some(delim) = rest.chars().next()
        && !delim.is_alphanumeric()
        && !delim.is_whitespace()
    {
        let parts = split_unescaped(&rest[delim.len_utf8()..], delim);
        let pattern = parts.first().cloned().unwrap_or_default();
        let replacement = parts.get(1).cloned().unwrap_or_default();
        let flags = parts.get(2).cloned().unwrap_or_default();
        let (lines, whole) = match range {
            Range_::Current => (None, false),
            Range_::All => (None, true),
            Range_::Lines(a, z) => (Some((a.min(z), a.max(z))), false),
        };
        return Ex::Substitute(Substitute {
            lines,
            whole,
            pattern: vim_regex(&pattern),
            replacement: vim_replacement(&replacement),
            global: flags.contains('g'),
            ignore_case: flags.contains('i'),
        });
    }
    Ex::Unknown(cmd.to_string())
}

enum Range_ {
    Current,
    All,
    Lines(usize, usize),
}

fn split_range(cmd: &str) -> (Range_, &str) {
    if let Some(rest) = cmd.strip_prefix('%') {
        return (Range_::All, rest);
    }
    let digits = |s: &str| s.bytes().take_while(u8::is_ascii_digit).count();
    let n = digits(cmd);
    if n == 0 {
        return (Range_::Current, cmd);
    }
    let a: usize = cmd[..n].parse().unwrap_or(1);
    let rest = &cmd[n..];
    if let Some(r) = rest.strip_prefix(',') {
        let m = digits(r);
        if m > 0 {
            let z: usize = r[..m].parse().unwrap_or(a);
            return (Range_::Lines(a.saturating_sub(1), z.saturating_sub(1)), &r[m..]);
        }
    }
    (Range_::Lines(a.saturating_sub(1), a.saturating_sub(1)), rest)
}

fn split_unescaped(s: &str, delim: char) -> Vec<String> {
    let mut parts = vec![String::new()];
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c == '\\' {
            match it.next() {
                Some(n) if n == delim => parts.last_mut().unwrap().push(n),
                Some(n) => {
                    parts.last_mut().unwrap().push('\\');
                    parts.last_mut().unwrap().push(n);
                }
                None => parts.last_mut().unwrap().push('\\'),
            }
        } else if c == delim {
            parts.push(String::new());
        } else {
            parts.last_mut().unwrap().push(c);
        }
    }
    parts
}

/// Vim's "magic" regex → Rust: `\(` `\)` `\|` `\+` `\?` `\{` group and
/// repeat, bare `( ) | + ? {` are literal, `\<` `\>` are word boundaries.
fn vim_regex(p: &str) -> String {
    let mut out = String::new();
    let mut it = p.chars();
    while let Some(c) = it.next() {
        match c {
            '\\' => match it.next() {
                Some(c @ ('(' | ')' | '|' | '+' | '?' | '{' | '}')) => out.push(c),
                Some('<') | Some('>') => out.push_str(r"\b"),
                Some(c) => {
                    out.push('\\');
                    out.push(c);
                }
                None => out.push_str(r"\\"),
            },
            '(' | ')' | '|' | '+' | '?' | '{' | '}' => {
                out.push('\\');
                out.push(c);
            }
            c => out.push(c),
        }
    }
    out
}

/// Vim replacement → `$1` syntax: `\1` → group 1, `&` → whole match,
/// `\&` → "&", `\n` newline.
fn vim_replacement(r: &str) -> String {
    let mut out = String::new();
    let mut it = r.chars();
    while let Some(c) = it.next() {
        match c {
            '\\' => match it.next() {
                Some(d) if d.is_ascii_digit() => out.push_str(&format!("${{{d}}}")),
                Some('n') | Some('r') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some(c) => out.push(c),
                None => out.push('\\'),
            },
            '&' => out.push_str("${0}"),
            '$' => out.push_str("$$"),
            c => out.push(c),
        }
    }
    out
}

/// Run a substitution over `text` (the lines it applies to). Returns the
/// new text and the number of replacements.
pub fn substitute(text: &str, s: &Substitute) -> Result<(String, usize), String> {
    let re = regex::RegexBuilder::new(&s.pattern)
        .case_insensitive(s.ignore_case)
        .build()
        .map_err(|e| e.to_string().lines().last().unwrap_or("").trim_start_matches("error: ").to_string())?;
    let mut out = String::with_capacity(text.len());
    let mut n = 0;
    for (i, line) in text.split('\n').enumerate() {
        if i > 0 {
            out.push('\n');
        }
        let limit = if s.global { 0 } else { 1 };
        let count = re.find_iter(line).take(if s.global { usize::MAX } else { 1 }).count();
        n += count;
        out.push_str(&re.replacen(line, limit, s.replacement.as_str()));
    }
    Ok((out, n))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Apply keys to `text` with the caret at `|`; returns the text with the
    /// caret (or `[`selection`]`) marked again.
    fn run(start: &str, keys: &str) -> String {
        run_with(&mut Vim::new(), start, keys)
    }

    fn run_with(vim: &mut Vim, start: &str, keys: &str) -> String {
        let mut cur = start.find('|').unwrap();
        let mut text = start.replacen('|', "", 1);
        let mut sel: Option<Range<usize>> = None;
        let mut it = keys.chars().peekable();
        while let Some(c) = it.next() {
            let input = match c {
                '⎋' => Input::Esc,
                '⏎' => Input::Enter,
                '^' if it.peek().is_some_and(|c| c.is_ascii_lowercase()) => Input::Ctrl(it.next().unwrap()),
                c => Input::Char(c),
            };
            let fx = vim.key(input.clone(), text.as_str(), cur);
            let Some(fx) = fx else {
                // Insert mode: type it.
                if let Input::Char(c) = input {
                    text.insert(cur, c);
                    cur += c.len_utf8();
                }
                continue;
            };
            for e in fx {
                match e {
                    Effect::Move(o) => {
                        cur = o;
                        sel = None;
                    }
                    Effect::Select { range, .. } => sel = Some(range),
                    Effect::Edit { range, text: t } => {
                        text.replace_range(range.clone(), &t);
                        cur = range.start + t.len();
                        sel = None;
                    }
                    _ => {}
                }
            }
        }
        match sel {
            Some(r) => format!("{}[{}]{}", &text[..r.start], &text[r.clone()], &text[r.end..]),
            None => format!("{}|{}", &text[..cur], &text[cur..]),
        }
    }

    #[test]
    fn motions() {
        assert_eq!(run("|hello world", "w"), "hello |world");
        assert_eq!(run("|hello world", "2l"), "he|llo world");
        assert_eq!(run("|hello world", "$"), "hello worl|d");
        assert_eq!(run("hello wor|ld", "0"), "|hello world");
        assert_eq!(run("  |x", "^"), "  |x");
        assert_eq!(run("|a.b c", "e"), "a|.b c");
        assert_eq!(run("|ab.cd ef", "e"), "a|b.cd ef");
        assert_eq!(run("|ab.cd ef", "W"), "ab.cd |ef");
        assert_eq!(run("ab cd |ef", "b"), "ab |cd ef");
        assert_eq!(run("ab cd |ef", "2b"), "|ab cd ef");
        assert_eq!(run("|a b(c)d", "fc"), "a b(|c)d");
        assert_eq!(run("|a b(c)d", "tc"), "a b|(c)d");
        assert_eq!(run("|a,b,c", "f,;"), "a,b|,c");
        assert_eq!(run("|(a [b] c)", "%"), "(a [b] c|)");
    }

    #[test]
    fn vertical_motion_keeps_column() {
        assert_eq!(run("abc|d\nx\nabcdef", "jj"), "abcd\nx\nabc|def");
        assert_eq!(run("|a\nb\nc\nd", "G"), "a\nb\nc\n|d");
        assert_eq!(run("a\nb\n|c\nd", "gg"), "|a\nb\nc\nd");
        assert_eq!(run("|a\nb\nc\nd", "3G"), "a\nb\n|c\nd");
        assert_eq!(run("中|文\n英文字", "j"), "中文\n英|文字");
    }

    #[test]
    fn delete_change_yank() {
        assert_eq!(run("|hello world", "dw"), "|world");
        assert_eq!(run("hello |world", "dw"), "hello| ");
        assert_eq!(run("a\n|b\nc", "dd"), "a\n|c");
        assert_eq!(run("a\nb\n|c", "dd"), "a\n|b");
        assert_eq!(run("|a\nb\nc", "2dd"), "|c");
        assert_eq!(run("|a\nb\nc", "dj"), "|c");
        assert_eq!(run("he|llo world", "D"), "h|e");
        assert_eq!(run("he|llo", "x"), "he|lo");
        assert_eq!(run("hel|lo", "3x"), "he|l");
        assert_eq!(run("he|llo world", "ciwX⎋"), "|X world");
        assert_eq!(run("foo b|ar baz", "cwqux⎋"), "foo bqu|x baz");
        assert_eq!(run("foo |bar baz", "cwqux⎋"), "foo qu|x baz");
        assert_eq!(run("say \"he|llo\" ok", "ci\"hi⎋"), "say \"h|i\" ok");
        assert_eq!(run("f(a, |b)", "da("), "|f");
        assert_eq!(run("f(a, |b)", "di("), "f(|)");
        assert_eq!(run("fn x() {\n    |a;\n}", "di{"), "fn x() {\n|}");
        assert_eq!(run("one |two three", "daw"), "one |three");
        assert_eq!(run("|ab cd", "yeP"), "a|bab cd");
    }

    #[test]
    fn put_lines_and_chars() {
        assert_eq!(run("|a\nb", "yyp"), "a\n|a\nb");
        assert_eq!(run("a\n|b", "yyP"), "a\n|b\nb");
        assert_eq!(run("|a\nb", "ddp"), "b\n|a");
        assert_eq!(run("|ab", "xp"), "b|a");
        assert_eq!(run("    |x\ny", "yyjp"), "    x\ny\n    |x");
    }

    #[test]
    fn insert_commands() {
        assert_eq!(run("|ab", "iX⎋"), "|Xab");
        assert_eq!(run("|ab", "aX⎋"), "a|Xb");
        assert_eq!(run("  a|b", "IX⎋"), "  |Xab");
        assert_eq!(run("a|b", "AX⎋"), "ab|X");
        assert_eq!(run("  |a\nb", "oX⎋"), "  a\n  |X\nb");
        assert_eq!(run("a\n|b", "OX⎋"), "a\n|X\nb");
    }

    #[test]
    fn small_edits() {
        assert_eq!(run("|abc", "rX"), "|Xbc");
        assert_eq!(run("|abc", "~~"), "AB|c");
        assert_eq!(run("|a\n  b\nc", "J"), "a| b\nc");
        assert_eq!(run("|a\nb\nc", "3J"), "a b| c");
        assert_eq!(run("|a\nb", ">>"), "    |a\nb");
        assert_eq!(run("    |a", "<<"), "|a");
        assert_eq!(run("|hello", "gUiw"), "|HELLO");
        assert_eq!(run("|Hello\nWorld", "guj"), "|hello\nworld");
    }

    #[test]
    fn dot_repeats() {
        assert_eq!(run("|a b c d", "dw."), "|c d");
        assert_eq!(run("|x\ny\nz", "dd."), "|z");
        assert_eq!(run("|foo foo foo", "cwbar⎋w."), "bar ba|r foo");
        assert_eq!(run("|a\nb", "A;⎋j."), "a;\nb|;");
    }

    #[test]
    fn visual_mode() {
        assert_eq!(run("|hello world", "ve"), "[hello] world");
        assert_eq!(run("|hello world", "vey"), "|hello world");
        assert_eq!(run("|hello world", "ved"), "| world");
        assert_eq!(run("a\n|b\nc\nd", "Vjd"), "a\n|d");
        assert_eq!(run("|abc", "vlU"), "|ABc");
        assert_eq!(run("x (a|bc) y", "vi(d"), "x (|) y");
        assert_eq!(run("|ab cd", "yiwwviwp"), "ab |ab");
        assert_eq!(run("|a\nb", "Vj>"), "    |a\n    b");
    }

    #[test]
    fn insert_mode_passes_keys_through() {
        let mut v = Vim::new();
        let fx = v.key(Input::Char('i'), "ab", 0).unwrap();
        assert!(fx.contains(&Effect::Mode(Mode::Insert)));
        assert_eq!(v.key(Input::Char('x'), "ab", 0), None);
        assert_eq!(v.key(Input::Backspace, "ab", 0), None);
        // Esc with nothing pending in normal mode isn't swallowed.
        v.key(Input::Esc, "xab", 1);
        assert_eq!(v.mode, Mode::Normal);
        assert_eq!(v.key(Input::Esc, "xab", 0), None);
    }

    #[test]
    fn search_and_command_keys() {
        let mut v = Vim::new();
        assert_eq!(v.key(Input::Char('*'), "foo bar foo", 1), Some(vec![Effect::SearchWord { word: "foo".into(), forward: true }]));
        assert_eq!(v.key(Input::Char('N'), "foo", 0), Some(vec![Effect::SearchNext { forward: false }]));
        assert_eq!(v.key(Input::Char(':'), "foo", 0), Some(vec![Effect::CommandLine]));
    }

    #[test]
    fn ex_commands() {
        assert_eq!(parse_ex(":w"), Ex::Write);
        assert_eq!(parse_ex("q!"), Ex::Quit { force: true });
        assert_eq!(parse_ex("wq"), Ex::WriteQuit);
        assert_eq!(parse_ex("42"), Ex::Goto(42));
        let Ex::Substitute(s) = parse_ex(r"%s/\(foo\)+/[\1&]/g") else { panic!() };
        assert!(s.whole && s.global);
        assert_eq!(s.pattern, r"(foo)\+");
        assert_eq!(s.replacement, "[${1}${0}]");
        let Ex::Substitute(s) = parse_ex("2,3s#a#b#") else { panic!() };
        assert_eq!(s.lines, Some((1, 2)));
        assert!(!s.global);
    }

    #[test]
    fn substitution() {
        let Ex::Substitute(s) = parse_ex(r"%s/\<a\>/X/") else { panic!() };
        assert_eq!(substitute("a a\nba a", &s).unwrap(), ("X a\nba X".to_string(), 2));
        let Ex::Substitute(s) = parse_ex(r"s/\(\d\+\)/<\1>/g") else { panic!() };
        assert_eq!(substitute("1 22 x", &s).unwrap().0, "<1> <22> x");
        let Ex::Substitute(s) = parse_ex(r"s/(/[/g") else { panic!() };
        assert_eq!(substitute("f(x)", &s).unwrap().0, "f[x)");
    }
}
