//! A session's screen as each client's terminal shows it, from the live screen or as far back in the scrollback as that
//! client has scrolled, and the mouse.
//!
//! A client's terminal is on its alternate screen while it is attached, so what is drawn there never mixes with the
//! terminal's own scrollback.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use alacritty_terminal::event::{Event, EventListener, WindowSize};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Line, Point, Side};
use alacritty_terminal::selection::SelectionType;
use alacritty_terminal::term::cell::{Cell, Flags, Hyperlink};
use alacritty_terminal::term::test::TermSize;
use alacritty_terminal::term::{ClipboardType, Config, Osc52, Term, TermMode};
use alacritty_terminal::vte::ansi::{
    Color, CursorShape, CursorStyle, NamedColor, Processor, Rgb, StdSyncHandler,
};

/// the lines of scrollback a session keeps
pub const SCROLLBACK: usize = 10_000;
/// the lines one notch of the mouse wheel scrolls
pub const WHEEL: usize = 3;
/// two presses this close in time, on the same cell, are a double click (a triple click, a third)
pub const MULTI_CLICK: Duration = Duration::from_millis(400);
/// the size of a cell in pixels, for the programs that ask how big the window is
const CELL: (u16, u16) = (8, 16);

pub use alacritty_terminal::selection::Selection;

/// what the program's events leave in a queue until the screen has been fed
#[derive(Clone, Default)]
struct Events {
    queue: Arc<Mutex<Vec<Event>>>,
    /// whether the program asked to be told when the theme changes (`CSI ? 2031 h`), as of the byte being parsed
    reports: Arc<AtomicBool>,
}

impl EventListener for Events {
    fn send_event(&self, event: Event) {
        match event {
            // alacritty does not have mode 2031, which delish does
            Event::PtyWrite(text) if text == "\x1b[?2031;0$y" => {
                let state = 2 - u8::from(self.reports.load(Ordering::Relaxed));
                let answer = format!("\x1b[?2031;{state}$y");
                self.queue.lock().unwrap().push(Event::PtyWrite(answer));
            }
            // the rest is read off the screen when it is drawn, or has nobody to tell
            Event::Wakeup
            | Event::MouseCursorDirty
            | Event::CursorBlinkingChange
            | Event::Exit
            | Event::ChildExit(_) => {}
            e => self.queue.lock().unwrap().push(e),
        }
    }
}

/// what feeding a screen the program's output asks for
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Heard {
    /// answers to the program's queries, for its input
    pub reply: Vec<u8>,
    /// what every client's terminal is told
    pub tell: Vec<u8>,
}

/// a session's screen: the grid and scrollback, and what the program has set on it
pub struct Screen {
    term: Term<Events>,
    parser: Processor<StdSyncHandler>,
    events: Events,
    title: Option<String>,
    told: Told,
    /// which of the two marks the last prompt had
    prompts: usize,
    /// whether the client that last said is dark, which the program is told when it asks
    dark: Option<bool>,
}

/// The directory a shell says it is in (OSC 9;9), the program's progress (OSC 9;4), its notifications (OSC 9 and
/// OSC 777) and where its prompts begin and end (OSC 133): alacritty drops them, so the output is read for them first.
/// OSC 7 is not read: its host may be another machine, and ConPTY drops it. Theme reports (mode 2031) and the theme
/// asked for (`CSI ? 996 n`) are read too, as alacritty has neither. A sequence split across reads is joined.
#[derive(Default)]
struct Told {
    cwd: Option<String>,
    /// the progress shown, as its OSC's body: none once the program clears it
    progress: Option<String>,
    /// the progress, set or cleared since the clients were last told
    progress_new: bool,
    /// the notifications the program sent since the clients were last told, as each is sent on
    notes: Vec<Vec<u8>>,
    /// what the bytes fed last said that is applied in its place among them, each just past its sequence
    marks: Vec<(usize, Mark)>,
    state: Scan,
    body: Vec<u8>,
}

/// what is applied in its place in the output
#[derive(Debug, Clone, Copy, PartialEq)]
enum Mark {
    /// a prompt begins (true) or ends (false), as OSC 133 says
    Prompt(bool),
    /// theme reports turned on or off (`CSI ? 2031 h` or `l`, or a reset)
    Reports(bool),
    /// which theme it is (`CSI ? 996 n`)
    AskTheme,
}

#[derive(Default, Clone, Copy, PartialEq)]
enum Scan {
    #[default]
    Text,
    Esc,
    Osc,
    OscEsc,
    Csi,
}

/// longer than any path a shell tells; an OSC past it is some other program's and is skipped
const TOLD_MAX: usize = 4096;
/// longer than the parameters of any CSI read here
const CSI_MAX: usize = 64;

/// what a client's terminal sends when it is dark or light, and what a program is told (mode 2031)
pub const DARK: &[u8] = b"\x1b[?997;1n";
pub const LIGHT: &[u8] = b"\x1b[?997;2n";

/// what a program is told of the theme
pub fn theme_report(dark: bool) -> &'static [u8] {
    if dark { DARK } else { LIGHT }
}

impl Told {
    fn feed(&mut self, bytes: &[u8]) {
        self.marks.clear();
        for (i, &b) in bytes.iter().enumerate() {
            self.state = match (self.state, b) {
                (Scan::Text | Scan::Esc | Scan::Csi, 0x1b) => Scan::Esc,
                (Scan::Esc, b']') => {
                    self.body.clear();
                    Scan::Osc
                }
                (Scan::Esc, b'[') => {
                    self.body.clear();
                    Scan::Csi
                }
                (Scan::Esc, b'c') => {
                    self.marks.push((i + 1, Mark::Reports(false)));
                    Scan::Text
                }
                (Scan::Csi, 0x20..=0x3f) => {
                    if self.body.len() <= CSI_MAX {
                        self.body.push(b);
                    }
                    Scan::Csi
                }
                (Scan::Csi, 0x40..=0x7e) => {
                    if let Some(mark) = self.csi(b) {
                        self.marks.push((i + 1, mark));
                    }
                    Scan::Text
                }
                // other controls are carried out inside a CSI, but CAN and SUB end it
                (Scan::Csi, 0x18 | 0x1a) => Scan::Text,
                (Scan::Csi, ..0x20 | 0x7f) => Scan::Csi,
                (Scan::Csi, _) => Scan::Text,
                (Scan::Text | Scan::Esc, _) => Scan::Text,
                (Scan::Osc, 0x07) | (Scan::OscEsc, b'\\') => {
                    if let Some(cwd) = cwd_told(&self.body) {
                        self.cwd = Some(cwd);
                    } else if let Some(progress) = progress_told(&self.body) {
                        self.progress = progress;
                        self.progress_new = true;
                    } else if let Some(note) = note_told(&self.body) {
                        self.notes.push(note);
                    } else if let Some(begins) = prompt_told(&self.body) {
                        self.marks.push((i + 1, Mark::Prompt(begins)));
                    }
                    Scan::Text
                }
                (Scan::Osc, 0x1b) => Scan::OscEsc,
                (Scan::OscEsc, b']') => {
                    self.body.clear();
                    Scan::Osc
                }
                (Scan::OscEsc, _) => Scan::Text,
                (Scan::Osc, _) => {
                    if self.body.len() < TOLD_MAX {
                        self.body.push(b);
                    }
                    Scan::Osc
                }
            };
        }
    }

    /// what a CSI ended by `last`, its parameters in `body`, says of the theme
    fn csi(&self, last: u8) -> Option<Mark> {
        if self.body.len() > CSI_MAX {
            return None;
        }
        let params = self.body.strip_prefix(b"?")?;
        match last {
            b'h' | b'l' if params.split(|&b| b == b';').any(|p| p == b"2031") => {
                Some(Mark::Reports(last == b'h'))
            }
            b'n' if params == b"996" => Some(Mark::AskTheme),
            _ => None,
        }
    }
}

/// the directory in an OSC's body, when it is OSC 9;9; its quotes, when it has both, are not part of it
fn cwd_told(body: &[u8]) -> Option<String> {
    if body.len() >= TOLD_MAX {
        return None;
    }
    let path = std::str::from_utf8(body).ok()?.strip_prefix("9;9;")?;
    let path = match (path.strip_prefix('"'), path.ends_with('"')) {
        (Some(inner), true) => inner.strip_suffix('"')?,
        (None, false) => path,
        _ => return None,
    };
    (!path.is_empty() && !path.chars().any(char::is_control)).then(|| path.to_string())
}

/// the progress in an OSC's body, when it is OSC 9;4: `Some(None)` when it is cleared. Its state is 1 (a percentage),
/// 2 (an error), 3 (busy, with no end known) or 4 (paused), and its percentage, when it has one, at most 100
fn progress_told(body: &[u8]) -> Option<Option<String>> {
    let rest = std::str::from_utf8(body).ok()?.strip_prefix("9;4")?;
    let mut fields = match rest {
        "" => return Some(None),
        _ => rest.strip_prefix(';')?.split(';'),
    };
    let state: u8 = match fields.next()? {
        "" => 0,
        s => s.parse().ok()?,
    };
    let percent: Option<u8> = match fields.next() {
        None | Some("") => None,
        Some(p) => Some(p.parse().ok().filter(|p| *p <= 100)?),
    };
    if fields.next().is_some() {
        return None;
    }
    match (state, percent) {
        (0, _) => Some(None),
        (1..=4, None) => Some(Some(format!("9;4;{state}"))),
        (1..=4, Some(p)) => Some(Some(format!("9;4;{state};{p}"))),
        _ => None,
    }
}

/// a desktop notification in an OSC's body: OSC 9's text (its numbered commands, `9;4` and the rest, are not one), or
/// OSC 777's `notify;title;body`. Control characters are dropped, and one cut short at [`TOLD_MAX`] is not sent
fn note_told(body: &[u8]) -> Option<Vec<u8>> {
    if body.len() >= TOLD_MAX {
        return None;
    }
    let body = std::str::from_utf8(body).ok()?;
    if let Some(text) = body.strip_prefix("9;") {
        let numbered = text
            .split(';')
            .next()
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
        let text = clean(text);
        return (!numbered && !text.is_empty())
            .then(|| format!("\x1b]9;{text}\x1b\\").into_bytes());
    }
    let (title, text) = body.strip_prefix("777;notify;")?.split_once(';')?;
    let (title, text) = (clean(title), clean(text));
    (!title.is_empty() || !text.is_empty())
        .then(|| format!("\x1b]777;notify;{title};{text}\x1b\\").into_bytes())
}

/// whether an OSC 133 body begins a prompt (A) or ends it (B, C or D); options after `;` are not read
fn prompt_told(body: &[u8]) -> Option<bool> {
    let rest = body.strip_prefix(b"133;")?;
    let kind = rest.first()?;
    if rest.len() > 1 && rest[1] != b';' {
        return None;
    }
    match kind {
        b'A' => Some(true),
        b'B'..=b'D' => Some(false),
        _ => None,
    }
}

/// the ids of the link that marks a prompt's cells, never drawn: two in turn, so prompts with no line between them stay
/// two
const PROMPT: [&str; 2] = ["delish-prompt-0", "delish-prompt-1"];

/// which of the two marks a link is, if it is one
fn prompt_of(link: &Hyperlink) -> Option<usize> {
    PROMPT
        .iter()
        .position(|id| link.id() == *id)
        .filter(|_| link.uri().is_empty())
}

fn is_prompt(link: &Hyperlink) -> bool {
    prompt_of(link).is_some()
}

/// the terminal's progress set to what an OSC 9;4 body says, or cleared
pub fn set_progress(progress: Option<&str>) -> Vec<u8> {
    format!("\x1b]{}\x1b\\", progress.unwrap_or("9;4;0")).into_bytes()
}

fn dims(rows: u16, cols: u16) -> TermSize {
    TermSize::new(
        usize::from(cols).max(alacritty_terminal::term::MIN_COLUMNS),
        usize::from(rows).max(alacritty_terminal::term::MIN_SCREEN_LINES),
    )
}

impl Screen {
    pub fn new(rows: u16, cols: u16) -> Screen {
        let events = Events::default();
        let config = Config {
            scrolling_history: SCROLLBACK,
            // never a real shape: a program that has not set one leaves the terminal's own (`ESC [ 0 SP q`)
            default_cursor_style: CursorStyle {
                shape: CursorShape::Hidden,
                blinking: false,
            },
            kitty_keyboard: true,
            osc52: Osc52::OnlyCopy,
            ..Config::default()
        };
        Screen {
            term: Term::new(config, &dims(rows, cols), events.clone()),
            parser: Processor::new(),
            events,
            title: None,
            told: Told::default(),
            prompts: 0,
            dark: None,
        }
    }

    pub fn resize(&mut self, rows: u16, cols: u16) {
        self.term.resize(dims(rows, cols));
    }

    pub fn rows(&self) -> u16 {
        self.term.screen_lines() as u16
    }

    pub fn cols(&self) -> u16 {
        self.term.columns() as u16
    }

    /// the lines of scrollback there are now
    pub fn scrollback(&self) -> usize {
        self.term.history_size()
    }

    /// the program's last title, which a client that attaches is told
    pub fn title(&self) -> Option<&str> {
        self.title.as_deref()
    }

    /// the program's progress (OSC 9;4), which a client that attaches is told, while it shows one
    pub fn progress(&self) -> Option<&str> {
        self.told.progress.as_deref()
    }

    /// the directory the shell last said it is in (OSC 9;9), if it says
    pub fn told_cwd(&self) -> Option<&str> {
        self.told.cwd.as_deref()
    }

    /// the theme a client's terminal is in, and what the program is told of it: a change, when it asked to be told
    pub fn set_theme(&mut self, dark: bool) -> &'static [u8] {
        let changed = self.dark.replace(dark) != Some(dark);
        if changed && self.events.reports.load(Ordering::Relaxed) {
            theme_report(dark)
        } else {
            b""
        }
    }

    /// whether the program asked for the kitty keyboard's keys: else its keys are turned back into a terminal's own
    pub fn kitty_keys(&self) -> bool {
        self.term.mode().contains(TermMode::DISAMBIGUATE_ESC_CODES)
    }

    /// what the program asked of the kitty keyboard, which its keys are made to fit
    pub fn asked(&self) -> crate::keyboard::Asked {
        use crate::keyboard::Asked;
        let mode = self.term.mode();
        if !mode.contains(TermMode::DISAMBIGUATE_ESC_CODES) {
            Asked::Nothing
        } else if mode.contains(TermMode::REPORT_ALTERNATE_KEYS) {
            Asked::Alternates
        } else {
            Asked::Kitty
        }
    }

    /// whether the program is on its alternate screen
    pub fn alternate(&self) -> bool {
        self.term.mode().contains(TermMode::ALT_SCREEN)
    }

    /// which mouse events the program asked for, and how it wants them
    pub fn mouse(&self) -> (MouseMode, MouseEncoding) {
        let m = self.term.mode();
        let mode = if m.contains(TermMode::MOUSE_MOTION) {
            MouseMode::AnyMotion
        } else if m.contains(TermMode::MOUSE_DRAG) {
            MouseMode::ButtonMotion
        } else if m.contains(TermMode::MOUSE_REPORT_CLICK) {
            MouseMode::PressRelease
        } else {
            MouseMode::None
        };
        let encoding = if m.contains(TermMode::SGR_MOUSE) {
            MouseEncoding::Sgr
        } else if m.contains(TermMode::UTF8_MOUSE) {
            MouseEncoding::Utf8
        } else {
            MouseEncoding::Default
        };
        (mode, encoding)
    }

    /// when a synchronized update (`ESC [ ? 2026 h`) the program began runs out; until it ends or that time comes the
    /// screen is not drawn
    pub fn syncing(&self) -> Option<Instant> {
        self.parser.sync_timeout().sync_timeout()
    }

    /// the output of the program, applied
    pub fn feed(&mut self, bytes: &[u8]) -> Heard {
        self.told.feed(bytes);
        let mut from = 0;
        for (at, mark) in std::mem::take(&mut self.told.marks) {
            self.parser.advance(&mut self.term, &bytes[from..at]);
            match mark {
                Mark::Prompt(begins) => self.prompt(begins),
                Mark::Reports(on) => self.events.reports.store(on, Ordering::Relaxed),
                Mark::AskTheme => {
                    if let Some(dark) = self.dark {
                        let report = String::from_utf8_lossy(theme_report(dark)).into_owned();
                        self.events.send_event(Event::PtyWrite(report));
                    }
                }
            }
            from = at;
        }
        self.parser.advance(&mut self.term, &bytes[from..]);
        self.heard()
    }

    /// A prompt begins or ends: its cells carry delish's mark as a link, so the mark moves with its line through
    /// scrolls, reflows and the scrollback's end. A link the program set itself is left alone
    fn prompt(&mut self, begins: bool) {
        if self.alternate() {
            return;
        }
        let next = (self.prompts + 1) % PROMPT.len();
        let template = &mut self.term.grid_mut().cursor.template;
        let link = template.hyperlink();
        if begins && link.as_ref().is_none_or(is_prompt) {
            template.set_hyperlink(Some(Hyperlink::new(Some(PROMPT[next]), String::new())));
            self.prompts = next;
        } else if !begins && link.as_ref().is_some_and(is_prompt) {
            template.set_hyperlink(None);
        }
    }

    /// The line where the nearest prompt before `line` begins (`back`), or after it: the first of a run of lines with
    /// the same mark. The scrollback's lines count below zero
    pub fn prompt_from(&self, line: i32, back: bool) -> Option<i32> {
        let grid = self.term.grid();
        let top = grid.topmost_line().0;
        let bottom = grid.bottommost_line().0;
        let mark = |l: i32| {
            (top..=bottom).contains(&l).then(|| {
                grid[Line(l)][..]
                    .iter()
                    .find_map(|c| c.hyperlink().as_ref().and_then(prompt_of))
            })?
        };
        let begins = |l: i32| mark(l).is_some_and(|m| mark(l - 1) != Some(m));
        if back {
            (top..line.min(bottom + 1)).rev().find(|&l| begins(l))
        } else {
            (line.max(top - 1) + 1..=bottom).find(|&l| begins(l))
        }
    }

    /// a synchronized update that ran out of time at `now` is applied as it is
    pub fn settle(&mut self, now: Instant) -> Heard {
        if self.syncing().is_some_and(|until| until <= now) {
            self.parser.stop_sync(&mut self.term);
        }
        self.heard()
    }

    fn heard(&mut self) -> Heard {
        let events = std::mem::take(&mut *self.events.queue.lock().unwrap());
        let mut heard = Heard::default();
        if std::mem::take(&mut self.told.progress_new) {
            heard.tell.extend(set_progress(self.progress()));
        }
        for note in std::mem::take(&mut self.told.notes) {
            heard.tell.extend(note);
        }
        for event in events {
            match event {
                Event::PtyWrite(text) => heard.reply.extend(text.as_bytes()),
                Event::ColorRequest(index, format) => {
                    heard.reply.extend(format(self.color(index)).as_bytes());
                }
                Event::TextAreaSizeRequest(format) => {
                    let size = WindowSize {
                        num_lines: self.rows(),
                        num_cols: self.cols(),
                        cell_width: CELL.0,
                        cell_height: CELL.1,
                    };
                    heard.reply.extend(format(size).as_bytes());
                }
                Event::Title(title) => {
                    let title = clean(&title);
                    heard.tell.extend(set_title(&title));
                    self.title = Some(title);
                }
                Event::ResetTitle => {
                    heard.tell.extend(set_title(""));
                    self.title = None;
                }
                Event::Bell => heard.tell.push(7),
                Event::ClipboardStore(kind, text) => heard.tell.extend(clipboard_for(
                    match kind {
                        ClipboardType::Clipboard => 'c',
                        ClipboardType::Selection => 'p',
                    },
                    &text,
                )),
                // a program reading the clipboard of a client's machine is not something delish gives
                Event::ClipboardLoad(..) => {}
                Event::Wakeup
                | Event::MouseCursorDirty
                | Event::CursorBlinkingChange
                | Event::Exit
                | Event::ChildExit(_) => {}
            }
        }
        heard
    }

    /// the colour a program asked for: the one it set, else the default of delish's own palette
    fn color(&self, index: usize) -> Rgb {
        self.term.colors()[index].unwrap_or_else(|| default_color(index))
    }

    /// `selection`, moved up as the screen scrolled `by` lines
    pub fn scrolled(&self, selection: Selection, by: usize) -> Option<Selection> {
        let range = Line(0)..Line(self.term.screen_lines() as i32);
        selection.rotate(&self.term, &range, by as i32)
    }

    /// the text a selection covers
    pub fn text(&mut self, selection: &Selection) -> String {
        let was = self.term.selection.replace(selection.clone());
        let text = self.term.selection_to_string().unwrap_or_default();
        self.term.selection = was;
        text
    }

    /// the cell at (row, col) of a view `back` lines into the scrollback
    fn point(&self, back: usize, (row, col): (u16, u16)) -> Point {
        let line = i32::from(row) - back as i32;
        let line = Line(line).grid_clamp_to(&self.term);
        Point::new(line, Column(usize::from(col).min(self.term.columns() - 1)))
    }
}

trait ClampLine {
    fn grid_clamp_to<D: Dimensions>(self, d: &D) -> Line;
}

impl ClampLine for Line {
    fn grid_clamp_to<D: Dimensions>(self, d: &D) -> Line {
        Line(self.0.clamp(d.topmost_line().0, d.bottommost_line().0))
    }
}

/// the colours of xterm's palette, and delish's dark foreground and background
fn default_color(index: usize) -> Rgb {
    const ANSI: [(u8, u8, u8); 16] = [
        (0x00, 0x00, 0x00),
        (0xcd, 0x00, 0x00),
        (0x00, 0xcd, 0x00),
        (0xcd, 0xcd, 0x00),
        (0x00, 0x00, 0xee),
        (0xcd, 0x00, 0xcd),
        (0x00, 0xcd, 0xcd),
        (0xe5, 0xe5, 0xe5),
        (0x7f, 0x7f, 0x7f),
        (0xff, 0x00, 0x00),
        (0x00, 0xff, 0x00),
        (0xff, 0xff, 0x00),
        (0x5c, 0x5c, 0xff),
        (0xff, 0x00, 0xff),
        (0x00, 0xff, 0xff),
        (0xff, 0xff, 0xff),
    ];
    let (r, g, b) = match index {
        0..16 => ANSI[index],
        16..232 => {
            let n = index - 16;
            let level = |i: usize| [0, 0x5f, 0x87, 0xaf, 0xd7, 0xff][i];
            (level(n / 36), level(n / 6 % 6), level(n % 6))
        }
        232..=255 => {
            let v = 8 + 10 * (index - 232) as u8;
            (v, v, v)
        }
        257 => (0, 0, 0),
        _ => (0xd8, 0xd8, 0xd8),
    };
    Rgb { r, g, b }
}

/// a string that goes inside an escape sequence: no control characters
fn clean(s: &str) -> String {
    s.chars().filter(|c| !c.is_control()).collect()
}

pub fn set_title(title: &str) -> Vec<u8> {
    format!("\x1b]2;{title}\x1b\\").into_bytes()
}

/// what changed on the screen at a client: what was last drawn
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Frame {
    rows: Vec<String>,
    cursor: Option<(u16, u16)>,
    modes: String,
}

/// the screen at `back` lines into the scrollback (0: live), as a frame, with any selection shown reversed; `back` is
/// clamped to what the scrollback holds and returned as it was drawn
pub fn frame(screen: &mut Screen, back: usize, selection: Option<&Selection>) -> (Frame, usize) {
    let term = &mut screen.term;
    let back = back.min(term.history_size());
    term.grid_mut().scroll_display(Scroll::Bottom);
    term.grid_mut().scroll_display(Scroll::Delta(back as i32));
    term.selection = selection.cloned();
    let cols = term.columns();
    let n = term.screen_lines();
    let content = term.renderable_content();
    let (range, at) = (content.selection, content.cursor.point);
    let mut rows = Vec::with_capacity(n);
    for r in 0..n {
        let line = Line(r as i32 - back as i32);
        let mut row = Row::default();
        let mut c = 0;
        while c < cols {
            let point = Point::new(line, Column(c));
            let cell = &term.grid()[point];
            let mut selected = range.is_some_and(|s| s.contains(point));
            if cell.flags.contains(Flags::WIDE_CHAR) {
                selected |= range.is_some_and(|s| s.contains(Point::new(line, Column(c + 1))));
            }
            row.cell(cell, selected);
            c += 1;
        }
        rows.push(row.finish());
    }
    let cursor = (back == 0 && term.mode().contains(TermMode::SHOW_CURSOR))
        .then_some((at.line.0 as u16, at.column.0 as u16));
    let style = term.cursor_style();
    let mode = *term.mode();
    term.selection = None;
    term.grid_mut().scroll_display(Scroll::Bottom);
    if back > 0 {
        let total = screen.term.history_size();
        // where the view is, in the box's top right corner, reversed
        let mark = format!(" {back}/{total} ");
        let at = cols.saturating_sub(mark.chars().count()) + 1;
        if let Some(first) = rows.first_mut() {
            first.push_str(&format!("\x1b[1;{at}H\x1b[7m{mark}\x1b[m"));
        }
    }
    let kitty = [
        (TermMode::DISAMBIGUATE_ESC_CODES, 1),
        (TermMode::REPORT_EVENT_TYPES, 2),
        (TermMode::REPORT_ALTERNATE_KEYS, 4),
        (TermMode::REPORT_ALL_KEYS_AS_ESC, 8),
        (TermMode::REPORT_ASSOCIATED_TEXT, 16),
    ]
    .iter()
    .filter(|(m, _)| mode.contains(*m))
    .fold(1 | 4, |a, (_, bit)| a | bit);
    let shape = match (style.shape, style.blinking) {
        (CursorShape::Hidden, _) => 0,
        (CursorShape::Block | CursorShape::HollowBlock, true) => 1,
        (CursorShape::Block | CursorShape::HollowBlock, false) => 2,
        (CursorShape::Underline, true) => 3,
        (CursorShape::Underline, false) => 4,
        (CursorShape::Beam, true) => 5,
        (CursorShape::Beam, false) => 6,
    };
    let on = |m, h, l| if mode.contains(m) { h } else { l };
    let modes = format!(
        "{}{}{}{}\x1b[={kitty};1u\x1b[{shape} q",
        on(TermMode::APP_KEYPAD, "\x1b=", "\x1b>"),
        on(TermMode::APP_CURSOR, "\x1b[?1h", "\x1b[?1l"),
        on(TermMode::BRACKETED_PASTE, "\x1b[?2004h", "\x1b[?2004l"),
        on(TermMode::FOCUS_IN_OUT, "\x1b[?1004h", "\x1b[?1004l"),
    );
    (
        Frame {
            rows,
            cursor,
            modes,
        },
        back,
    )
}

/// what a cell looks like, apart from what it says
#[derive(Clone, Copy, PartialEq, Eq)]
struct Style {
    fg: Color,
    bg: Color,
    flags: Flags,
    underline: Option<Color>,
}

const SHOWN: Flags = Flags::BOLD
    .union(Flags::DIM)
    .union(Flags::ITALIC)
    .union(Flags::INVERSE)
    .union(Flags::HIDDEN)
    .union(Flags::STRIKEOUT)
    .union(Flags::ALL_UNDERLINES);

impl Default for Style {
    fn default() -> Style {
        Style {
            fg: Color::Named(NamedColor::Foreground),
            bg: Color::Named(NamedColor::Background),
            flags: Flags::empty(),
            underline: None,
        }
    }
}

impl Style {
    /// the escape that makes it so, from any other
    fn sgr(&self) -> String {
        let mut p = String::from("0");
        let f = self.flags;
        for (flag, code) in [
            (Flags::BOLD, "1"),
            (Flags::DIM, "2"),
            (Flags::ITALIC, "3"),
            (Flags::INVERSE, "7"),
            (Flags::HIDDEN, "8"),
            (Flags::STRIKEOUT, "9"),
        ] {
            if f.contains(flag) {
                p.push(';');
                p.push_str(code);
            }
        }
        for (flag, code) in [
            (Flags::UNDERCURL, "4:3"),
            (Flags::DOTTED_UNDERLINE, "4:4"),
            (Flags::DASHED_UNDERLINE, "4:5"),
            (Flags::DOUBLE_UNDERLINE, "4:2"),
            (Flags::UNDERLINE, "4"),
        ] {
            if f.contains(flag) {
                p.push(';');
                p.push_str(code);
                break;
            }
        }
        color(&mut p, self.fg, 30, 90, "38");
        color(&mut p, self.bg, 40, 100, "48");
        match self.underline {
            Some(Color::Spec(c)) => p.push_str(&format!(";58:2::{}:{}:{}", c.r, c.g, c.b)),
            Some(Color::Indexed(i)) => p.push_str(&format!(";58:5:{i}")),
            Some(Color::Named(n)) if (n as usize) < 16 => {
                p.push_str(&format!(";58:5:{}", n as usize))
            }
            _ => {}
        }
        format!("\x1b[{p}m").replace("[0m", "[m")
    }
}

/// a colour as SGR parameters; the terminal's own foreground and background are none
fn color(p: &mut String, c: Color, base: u8, bright: u8, extended: &str) {
    let named = |n: usize| match n {
        0..8 => Some(format!(";{}", usize::from(base) + n)),
        8..16 => Some(format!(";{}", usize::from(bright) + n - 8)),
        // the dim colours stand for the plain ones; foreground, background and cursor are the terminal's own
        259..267 => named_dim(base, n - 259),
        _ => None,
    };
    fn named_dim(base: u8, n: usize) -> Option<String> {
        Some(format!(";{}", usize::from(base) + n))
    }
    match c {
        Color::Named(n) => p.push_str(&named(n as usize).unwrap_or_default()),
        Color::Indexed(i) => p.push_str(&format!(";{extended};5;{i}")),
        Color::Spec(c) => p.push_str(&format!(";{extended};2;{};{};{}", c.r, c.g, c.b)),
    }
}

fn open_link(link: &Hyperlink) -> String {
    format!(
        "\x1b]8;id={};{}\x1b\\",
        clean(link.id()).replace([';', ':'], "_"),
        clean(link.uri())
    )
}

const CLOSE_LINK: &str = "\x1b]8;;\x1b\\";

/// one row of cells as a string of text, SGR and OSC 8
#[derive(Default)]
struct Row {
    out: String,
    style: Style,
    link: Option<Hyperlink>,
    /// blank cells not written yet: the row ends in as many as the terminal's own clear gives
    blanks: usize,
}

impl Row {
    fn cell(&mut self, cell: &Cell, selected: bool) {
        if cell
            .flags
            .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
        {
            if cell.flags.contains(Flags::LEADING_WIDE_CHAR_SPACER) {
                self.blanks += 1;
            }
            return;
        }
        let mut flags = cell.flags & SHOWN;
        if selected {
            flags ^= Flags::INVERSE;
        }
        let style = Style {
            fg: cell.fg,
            bg: cell.bg,
            flags,
            underline: cell.underline_color(),
        };
        let link = cell.hyperlink().filter(|l| !is_prompt(l));
        let blank = cell.c == ' '
            && cell.zerowidth().is_none_or(<[char]>::is_empty)
            && style == Style::default()
            && link.is_none();
        if blank {
            self.blanks += 1;
            return;
        }
        if self.blanks > 0 {
            self.set(Style::default(), None);
            self.out.extend(std::iter::repeat_n(' ', self.blanks));
            self.blanks = 0;
        }
        self.set(style, link);
        self.out.push(cell.c);
        for c in cell.zerowidth().into_iter().flatten() {
            self.out.push(*c);
        }
    }

    fn set(&mut self, style: Style, link: Option<Hyperlink>) {
        if link != self.link {
            if self.link.is_some() {
                self.out.push_str(CLOSE_LINK);
            }
            if let Some(l) = &link {
                self.out.push_str(&open_link(l));
            }
            self.link = link;
        }
        if style != self.style {
            self.out.push_str(&style.sgr());
            self.style = style;
        }
    }

    fn finish(mut self) -> String {
        self.set(Style::default(), None);
        self.out
    }
}

/// text for a clipboard: OSC 52, which the terminal puts on the clipboard of the machine it runs on
pub fn clipboard_for(clipboard: char, text: &str) -> Vec<u8> {
    format!("\x1b]52;{clipboard};{}\x07", base64(text.as_bytes())).into_bytes()
}

/// text for the client's clipboard
pub fn clipboard(text: &str) -> Vec<u8> {
    clipboard_for('c', text)
}

fn base64(bytes: &[u8]) -> String {
    const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = u32::from(b[0]) << 16 | u32::from(b[1]) << 8 | u32::from(b[2]);
        for i in 0..4 {
            out.push(if i <= chunk.len() {
                char::from(ABC[(n >> (18 - 6 * i) & 63) as usize])
            } else {
                '='
            });
        }
    }
    out
}

/// all of a frame, the terminal cleared first
pub fn full(f: &Frame) -> Vec<u8> {
    let mut out = String::from("\x1b[m\x1b[H\x1b[2J");
    for (r, row) in f.rows.iter().enumerate() {
        out.push_str(&row_at(r, row));
    }
    out.push_str(&f.modes);
    out.push_str(&cursor(f));
    out.into_bytes()
}

/// what changed from `prev` to `f`: the rows, then the modes and the cursor; nothing when nothing did
pub fn diff(f: &Frame, prev: &Frame) -> Vec<u8> {
    if f.rows.len() != prev.rows.len() {
        return full(f);
    }
    let mut out = String::new();
    for (r, (row, was)) in f.rows.iter().zip(&prev.rows).enumerate() {
        if row != was {
            out.push_str(&row_at(r, row));
        }
    }
    if f.modes != prev.modes {
        out.push_str(&f.modes);
    }
    if !out.is_empty() || f.cursor != prev.cursor {
        out.push_str(&cursor(f));
    }
    out.into_bytes()
}

fn row_at(r: usize, row: &str) -> String {
    format!("\x1b[{};1H\x1b[m\x1b[2K{row}", r + 1)
}

fn cursor(f: &Frame) -> String {
    match f.cursor {
        Some((r, c)) => format!("\x1b[m\x1b[{};{}H\x1b[?25h", r + 1, c + 1),
        None => "\x1b[m\x1b[?25l".into(),
    }
}

/// what one client is selecting with the mouse, and the presses that began it
#[derive(Default)]
pub struct Pointer {
    pub selection: Option<Selection>,
    down: bool,
    moved: bool,
    last: Option<(Instant, (u16, u16), u8)>,
}

impl Pointer {
    pub fn clear(&mut self) {
        self.selection = None;
        self.down = false;
    }

    /// the left button pressed at a cell of a view `back` lines back: a click starts a selection, a second press on
    /// the same cell in time takes the word, a third the line
    pub fn press(&mut self, screen: &Screen, back: usize, at: (u16, u16), now: Instant) {
        let count = match self.last {
            Some((when, cell, n))
                if cell == at && now.duration_since(when) <= MULTI_CLICK && n < 3 =>
            {
                n + 1
            }
            _ => 1,
        };
        self.last = Some((now, at, count));
        let kind = match count {
            1 => SelectionType::Simple,
            2 => SelectionType::Semantic,
            _ => SelectionType::Lines,
        };
        let mut sel = Selection::new(kind, screen.point(back, at), Side::Left);
        sel.include_all();
        self.selection = Some(sel);
        self.down = true;
        self.moved = false;
    }

    /// the mouse dragged with the button down to a cell of a box of `rows` rows: the selection reaches it. On the
    /// box's first or last row the view scrolls a line further, as the mouse goes on past the edge; the view's new
    /// distance back is returned
    pub fn drag(&mut self, screen: &Screen, back: usize, m: &Mouse, rows: u16, cols: u16) -> usize {
        let Some(sel) = self.down.then_some(self.selection.as_mut()).flatten() else {
            return back;
        };
        let history = screen.scrollback();
        let back = if m.row <= 1 {
            (back + 1).min(history)
        } else if m.row >= rows && rows > 1 {
            back.saturating_sub(1)
        } else {
            back
        };
        let at = m.cell(rows, cols);
        let to = screen.point(back, at);
        sel.update(to, Side::Left);
        sel.include_all();
        self.moved = true;
        back
    }

    /// the button let go: the text selected, or none (and no selection) for a click that did not move
    pub fn release(&mut self, screen: &mut Screen) -> Option<String> {
        if !std::mem::take(&mut self.down) {
            return None;
        }
        let sel = self.selection.clone()?;
        if sel.ty == SelectionType::Simple && !self.moved {
            self.selection = None;
            return None;
        }
        let text = screen.text(&sel);
        if text.is_empty() {
            self.selection = None;
            return None;
        }
        Some(text)
    }
}

/// which mouse events a program asked its terminal for
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseMode {
    None,
    /// buttons pressed and let go
    PressRelease,
    /// and the mouse moved with a button down
    ButtonMotion,
    /// and the mouse moved
    AnyMotion,
}

/// how a program asked for them to be written
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseEncoding {
    Default,
    Utf8,
    Sgr,
}

/// a mouse event as the client's terminal reports it, in SGR's encoding
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mouse {
    pub button: u16,
    pub col: u16,
    pub row: u16,
    pub press: bool,
}

impl Mouse {
    /// a wheel notch: up (back into the scrollback) or down
    pub fn wheel(&self) -> Option<bool> {
        (self.button & 64 != 0).then_some(self.button & 1 == 0)
    }

    fn motion(&self) -> bool {
        self.button & 32 != 0
    }

    /// the left button: pressed, dragged with, or let go
    pub fn left(&self) -> bool {
        self.button & (64 | 3) == 0
    }

    pub fn dragging(&self) -> bool {
        self.motion()
    }

    /// the cell it is on, (row, col) from 0, kept inside a box of `rows` x `cols`
    pub fn cell(&self, rows: u16, cols: u16) -> (u16, u16) {
        (
            self.row.clamp(1, rows.max(1)) - 1,
            self.col.clamp(1, cols.max(1)) - 1,
        )
    }
}

/// the SGR mouse events in a client's input (`ESC [ < b ; x ; y M` or `m`), in order
pub fn mice(data: &[u8]) -> Vec<Mouse> {
    let text = String::from_utf8_lossy(data);
    let mut out = Vec::new();
    for part in text.split("\x1b[<").skip(1) {
        let Some(end) = part.find(['M', 'm']) else {
            continue;
        };
        let fields: Vec<u16> = part[..end]
            .split(';')
            .filter_map(|f| f.parse().ok())
            .collect();
        if let [button, col, row] = fields[..] {
            out.push(Mouse {
                button,
                col,
                row,
                press: &part[end..end + 1] == "M",
            });
        }
    }
    out
}

/// what the program gets for a mouse event, as it asked for them; none when it did not ask for this kind
pub fn for_program(m: &Mouse, mode: MouseMode, encoding: MouseEncoding) -> Option<Vec<u8>> {
    let wanted = match mode {
        MouseMode::None => false,
        MouseMode::PressRelease => !m.motion(),
        MouseMode::ButtonMotion => !m.motion() || m.button & 3 != 3,
        MouseMode::AnyMotion => true,
    };
    if !wanted {
        return None;
    }
    Some(match encoding {
        MouseEncoding::Sgr => format!(
            "\x1b[<{};{};{}{}",
            m.button,
            m.col,
            m.row,
            if m.press { 'M' } else { 'm' }
        )
        .into_bytes(),
        MouseEncoding::Default | MouseEncoding::Utf8 => {
            // the old encoding has no release of a particular button: a release is button 3
            let button = if m.press {
                m.button
            } else {
                (m.button & !3) | 3
            };
            let byte = |n: u16| (32 + n.min(223)) as u8;
            vec![0x1b, b'[', b'M', byte(button), byte(m.col), byte(m.row)]
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::num::NonZeroU16;

    fn nz(n: u16) -> NonZeroU16 {
        NonZeroU16::new(n).unwrap()
    }

    /// what a terminal of `rows` x `cols` shows after `bytes`
    fn shown(rows: u16, cols: u16, bytes: &[u8]) -> vt100::Parser {
        let mut t = vt100::Parser::new(nz(rows), nz(cols), SCROLLBACK);
        t.process(bytes);
        t
    }

    fn lines(t: &vt100::Parser, n: usize, cols: u16) -> Vec<String> {
        t.screen().rows(0, cols).take(n).collect()
    }

    fn screen_with(rows: u16, cols: u16, bytes: &[u8]) -> Screen {
        let mut s = Screen::new(rows, cols);
        s.feed(bytes);
        s
    }

    /// the bytes that draw the screen as it is, whole
    fn drawn(s: &mut Screen) -> String {
        String::from_utf8(full(&frame(s, 0, None).0)).unwrap()
    }

    fn drag_to(row: u16, col: u16) -> Mouse {
        Mouse {
            button: 32,
            col,
            row,
            press: true,
        }
    }

    #[test]
    fn a_larger_terminal_shows_a_wrapped_line_as_the_session_wraps_it() {
        let mut s = screen_with(4, 10, "a".repeat(25).as_bytes());
        let (f, _) = frame(&mut s, 0, None);
        let big = shown(10, 40, &full(&f));
        assert_eq!(
            lines(&big, 3, 40),
            ["a".repeat(10), "a".repeat(10), "a".repeat(5)]
        );
        assert_eq!(big.screen().cursor_position(), (2, 5));
    }

    #[test]
    fn what_changed_is_drawn_and_leaves_the_terminal_as_a_full_draw_would() {
        let mut s = screen_with(4, 10, b"one\r\ntwo");
        let (a, _) = frame(&mut s, 0, None);
        s.feed(b"\r\nthree\x1b[1;1Hx");
        let (b, _) = frame(&mut s, 0, None);
        let mut bytes = full(&a);
        let d = diff(&b, &a);
        assert!(d.len() < full(&b).len());
        bytes.extend(d);
        let (t, want) = (shown(6, 20, &bytes), shown(6, 20, &full(&b)));
        assert_eq!(lines(&t, 4, 20), lines(&want, 4, 20));
        assert_eq!(
            t.screen().cursor_position(),
            want.screen().cursor_position()
        );
        assert!(diff(&b, &b).is_empty());
    }

    #[test]
    fn scrolled_back_the_view_shows_older_lines_and_where_it_is() {
        let mut s = Screen::new(3, 20);
        for i in 0..10 {
            s.feed(format!("line {i}\r\n").as_bytes());
        }
        let (f, back) = frame(&mut s, 2, None);
        assert_eq!(back, 2);
        let t = shown(3, 20, &full(&f));
        let rows = lines(&t, 3, 20);
        assert!(rows[0].starts_with("line 6"), "{rows:?}");
        assert!(rows[0].ends_with(" 2/8 "), "{rows:?}");
        assert_eq!(rows[1], "line 7");
        assert!(t.screen().hide_cursor());
        assert_eq!(
            s.term.grid().display_offset(),
            0,
            "the shared screen is left live"
        );
    }

    #[test]
    fn scrolling_past_the_oldest_line_stops_there() {
        let mut s = Screen::new(3, 20);
        for i in 0..5 {
            s.feed(format!("line {i}\r\n").as_bytes());
        }
        assert_eq!(frame(&mut s, 1000, None).1, 3);
    }

    #[test]
    fn the_programs_modes_reach_the_terminal_but_not_the_mouse_or_alternate_screen() {
        let mut s = screen_with(
            3,
            20,
            b"\x1b[?1049h\x1b[?1000h\x1b[?1006h\x1b[?2004h\x1b[?1h\x1b[?1004h",
        );
        let bytes = drawn(&mut s);
        assert!(bytes.contains("\x1b[?2004h") && bytes.contains("\x1b[?1h"));
        assert!(bytes.contains("\x1b[?1004h"), "focus reporting is passed");
        assert!(!bytes.contains("1000h") && !bytes.contains("1006h") && !bytes.contains("1049"));
        s.feed(b"\x1b[?1004l");
        assert!(drawn(&mut s).contains("\x1b[?1004l"));
    }

    #[test]
    fn the_cursor_shape_comes_out_as_the_program_set_it() {
        let mut s = Screen::new(3, 20);
        assert!(drawn(&mut s).contains("\x1b[0 q"), "the terminal's own");
        for (set, want) in [
            ("\x1b[1 q", "\x1b[1 q"),
            ("\x1b[2 q", "\x1b[2 q"),
            ("\x1b[3 q", "\x1b[3 q"),
            ("\x1b[4 q", "\x1b[4 q"),
            ("\x1b[5 q", "\x1b[5 q"),
            ("\x1b[6 q", "\x1b[6 q"),
            ("\x1b[0 q", "\x1b[0 q"),
        ] {
            s.feed(set.as_bytes());
            assert!(drawn(&mut s).contains(want), "{set:?}");
        }
        let before = frame(&mut s, 0, None).0;
        s.feed(b"\x1b[5 q");
        let d = diff(&frame(&mut s, 0, None).0, &before);
        assert!(String::from_utf8(d).unwrap().contains("\x1b[5 q"));
    }

    #[test]
    fn the_kitty_keyboard_flags_the_program_enabled_come_out_as_modes_always_disambiguating_with_alternates()
     {
        use crate::keyboard::Asked;
        let mut s = Screen::new(3, 20);
        assert!(
            drawn(&mut s).contains("\x1b[=5;1u"),
            "for the pane's key and shifted keys"
        );
        assert_eq!(s.asked(), Asked::Nothing);
        s.feed(b"\x1b[>1u");
        assert!(drawn(&mut s).contains("\x1b[=5;1u"));
        assert_eq!(s.asked(), Asked::Kitty);
        s.feed(b"\x1b[>8u");
        assert!(drawn(&mut s).contains("\x1b[=13;1u"));
        s.feed(b"\x1b[>5u");
        assert_eq!(s.asked(), Asked::Alternates);
        s.feed(b"\x1b[<3u");
        assert!(drawn(&mut s).contains("\x1b[=5;1u"));
        assert_eq!(s.asked(), Asked::Nothing);
    }

    #[test]
    fn a_hyperlink_comes_out_as_osc_8_around_its_cells_and_no_others() {
        let mut s = screen_with(
            3,
            30,
            b"a \x1b]8;id=k;http://e.com/x\x1b\\link\x1b]8;;\x1b\\ b",
        );
        let bytes = drawn(&mut s);
        assert!(
            bytes.contains("a \x1b]8;id=k;http://e.com/x\x1b\\link\x1b]8;;\x1b\\ b"),
            "{bytes:?}"
        );
        assert_eq!(bytes.matches("\x1b]8;").count(), 2);
        let t = shown(3, 30, bytes.as_bytes());
        assert_eq!(lines(&t, 1, 30), ["a link b"]);
        // one the program gave no id for gets one of its own, and ends at the row's end
        let mut s = screen_with(3, 30, b"\x1b]8;;http://e.com/y\x1b\\go\r\nnext");
        let bytes = drawn(&mut s);
        assert!(
            bytes.contains("http://e.com/y\x1b\\go\x1b]8;;\x1b\\"),
            "{bytes:?}"
        );
        assert!(bytes.contains("\x1b]8;id="), "{bytes:?}");
    }

    /// a two-line prompt as a shell marks it, the command typed and its output
    fn prompted(cmd: &str, output: &str) -> String {
        format!(
            "\x1b]133;A\x07~/code\r\n$ \x1b]133;B\x07{cmd}\r\n\x1b]133;C\x07{output}\x1b]133;D;0\x07"
        )
    }

    #[test]
    fn a_prompt_is_found_at_its_first_line_back_and_on_and_never_drawn() {
        let mut s = screen_with(4, 30, b"");
        let mut out = String::new();
        // the second command has no output, so the third prompt comes on the very next line
        for (i, n) in [3, 0, 6].iter().enumerate() {
            let lines: String = (0..*n).map(|k| format!("out{i}.{k}\r\n")).collect();
            out += &prompted(&format!("cmd{i}"), &lines);
        }
        out += "\x1b]133;A\x07~/code\r\n$ \x1b]133;B\x07";
        s.feed(out.as_bytes());
        // prompts begin at 0, 5, 7 and 15 counted from the first line; the screen is the last four
        let first = -(s.scrollback() as i32);
        let at = |l: i32| l - first;
        assert_eq!(s.prompt_from(0, true).map(at), Some(7));
        assert_eq!(s.prompt_from(first + 7, true).map(at), Some(5));
        assert_eq!(s.prompt_from(first + 5, true).map(at), Some(0));
        assert_eq!(s.prompt_from(first, true), None);
        assert_eq!(s.prompt_from(first, false).map(at), Some(5));
        assert_eq!(s.prompt_from(first + 5, false).map(at), Some(7));
        assert_eq!(s.prompt_from(first + 7, false).map(at), Some(15));
        assert_eq!(s.prompt_from(first + 15, false), None);
        // the output, the commands and the lines between are not a prompt's
        assert_eq!(s.prompt_from(first + 4, false).map(at), Some(5));
        // the mark is delish's: no link reaches a client
        let back = s.scrollback();
        let bytes = String::from_utf8(full(&frame(&mut s, back, None).0)).unwrap();
        assert!(!bytes.contains("\x1b]8;"), "{bytes:?}");
        assert!(bytes.contains("~/code"), "{bytes:?}");
    }

    #[test]
    fn prompt_marks_split_across_reads_keep_to_their_lines_and_a_programs_own_link_is_kept() {
        let mut s = screen_with(4, 30, b"");
        let all = prompted("ls", "a\r\nb\r\n") + "\x1b]133;A\x07$ ";
        for chunk in all.as_bytes().chunks(3) {
            s.feed(chunk);
        }
        let found: Vec<i32> = std::iter::successors(s.prompt_from(i32::MIN / 2, false), |&l| {
            s.prompt_from(l, false)
        })
        .collect();
        assert_eq!(found.len(), 2, "{found:?}");
        // a prompt that is a link already keeps it, and is not delish's
        let mut s = screen_with(
            3,
            30,
            b"\x1b]8;id=k;http://e.com\x1b\\\x1b]133;A\x07$ \x1b]133;B\x07\x1b]8;;\x1b\\",
        );
        assert_eq!(s.prompt_from(3, true), None);
        assert!(drawn(&mut s).contains("http://e.com"));
        // nor does the alternate screen keep one
        let s = screen_with(3, 30, b"\x1b[?1049h\x1b]133;A\x07$ \x1b]133;B\x07");
        assert_eq!(s.prompt_from(3, true), None);
        assert_eq!(prompt_told(b"133;A;cl=line"), Some(true));
        assert_eq!(prompt_told(b"133;D;1"), Some(false));
        assert_eq!(prompt_told(b"133;AB"), None);
        assert_eq!(prompt_told(b"1330;A"), None);
    }

    #[test]
    fn colours_weights_wide_and_combining_characters_are_drawn_cell_for_cell() {
        let mut s = screen_with(
            3,
            30,
            "\x1b[1;31;48;2;1;2;3mX\x1b[m\x1b[38;5;200mY\x1b[m\x1b[94mB\x1b[m\x1b[3;7mI\x1b[m 漢字e\u{301}x"
                .as_bytes(),
        );
        let t = shown(3, 30, drawn(&mut s).as_bytes());
        let cell = |c| t.screen().cell(0, c).unwrap();
        assert!(cell(0).bold());
        assert_eq!(cell(0).fgcolor(), vt100::Color::Idx(1));
        assert_eq!(cell(0).bgcolor(), vt100::Color::Rgb(1, 2, 3));
        assert_eq!(cell(1).fgcolor(), vt100::Color::Idx(200));
        assert_eq!(cell(2).fgcolor(), vt100::Color::Idx(12));
        assert!(cell(3).italic() && cell(3).inverse());
        assert_eq!(cell(5).contents(), "漢");
        assert_eq!(cell(7).contents(), "字");
        assert_eq!(cell(9).contents(), "e\u{301}");
        assert_eq!(cell(10).contents(), "x");
        assert_eq!(t.screen().cursor_position(), (0, 11));
    }

    #[test]
    fn underline_styles_and_their_colours_come_out_as_sgr_4_and_58() {
        let mut s = screen_with(
            3,
            40,
            b"\x1b[4mA\x1b[m\x1b[4:2mB\x1b[m\x1b[4:3mC\x1b[m\x1b[4:4mD\x1b[m\x1b[4:5mE\x1b[m\x1b[4:3;58:2::9:8:7mF\x1b[m\x1b[4;58:5:99mG",
        );
        let bytes = drawn(&mut s);
        for want in [
            "\x1b[0;4mA",
            "\x1b[0;4:2mB",
            "\x1b[0;4:3mC",
            "\x1b[0;4:4mD",
            "\x1b[0;4:5mE",
            "\x1b[0;4:3;58:2::9:8:7mF",
            "\x1b[0;4;58:5:99mG",
        ] {
            assert!(bytes.contains(want), "{want:?} in {bytes:?}");
        }
    }

    #[test]
    fn a_synchronized_update_is_on_the_screen_whole_when_it_ends_or_when_its_time_is_up() {
        let mut s = screen_with(3, 20, b"before");
        s.feed(b"\x1b[?2026h\x1b[2J\x1b[Hone\r\ntwo");
        assert!(s.syncing().is_some());
        let mid = drawn(&mut s);
        assert!(mid.contains("before") && !mid.contains("one"), "{mid:?}");
        s.feed(b"\r\nthree\x1b[?2026l");
        assert!(s.syncing().is_none());
        let after = shown(3, 20, drawn(&mut s).as_bytes());
        assert_eq!(lines(&after, 3, 20), ["one", "two", "three"]);
        // an update the program never ends is applied once its time is up
        s.feed(b"\x1b[?2026h\x1b[2J\x1b[Hlost");
        let until = s.syncing().unwrap();
        s.settle(until - Duration::from_millis(1));
        assert!(!drawn(&mut s).contains("lost"));
        s.settle(until);
        assert!(s.syncing().is_none());
        assert!(drawn(&mut s).contains("lost"));
    }

    #[test]
    fn the_cursor_is_hidden_while_scrolled_back_and_where_the_program_left_it_live() {
        let mut s = Screen::new(3, 20);
        for i in 0..6 {
            s.feed(format!("line {i}\r\n").as_bytes());
        }
        let live = shown(3, 20, drawn(&mut s).as_bytes());
        assert!(!live.screen().hide_cursor());
        assert_eq!(live.screen().cursor_position(), (2, 0));
        let back = shown(3, 20, &full(&frame(&mut s, 1, None).0));
        assert!(back.screen().hide_cursor());
        s.feed(b"\x1b[?25l");
        assert!(
            shown(3, 20, drawn(&mut s).as_bytes())
                .screen()
                .hide_cursor()
        );
    }

    #[test]
    fn a_selection_is_shown_reversed_and_its_text_is_what_the_view_shows() {
        let mut s = screen_with(4, 20, b"hello world\r\nsecond line");
        let mut p = Pointer::default();
        p.press(&s, 0, (1, 3), Instant::now());
        assert_eq!(p.drag(&s, 0, &drag_to(1, 7), 4, 20), 0);
        assert_eq!(p.release(&mut s).as_deref(), Some("world\nseco"));
        let sel = p.selection.clone();
        let t = shown(4, 20, &full(&frame(&mut s, 0, sel.as_ref()).0));
        assert!(!t.screen().cell(0, 5).unwrap().inverse());
        assert!(t.screen().cell(0, 6).unwrap().inverse());
        assert!(t.screen().cell(1, 3).unwrap().inverse());
        assert!(!t.screen().cell(1, 4).unwrap().inverse());
        // the reversed blanks to the row's end are cells too, like a terminal's own selection
        let rows: Vec<_> = lines(&t, 2, 20)
            .iter()
            .map(|l| l.trim_end().to_string())
            .collect();
        assert_eq!(rows, ["hello world", "second line"]);
    }

    #[test]
    fn a_click_that_does_not_move_selects_nothing() {
        let mut s = screen_with(4, 20, b"hello world");
        let mut p = Pointer::default();
        p.press(&s, 0, (0, 3), Instant::now());
        assert_eq!(p.release(&mut s), None);
        assert!(p.selection.is_none());
    }

    #[test]
    fn a_double_click_selects_the_word_and_a_triple_click_the_line() {
        let mut s = screen_with(4, 30, b"foo bar-baz qux\r\nsecond line");
        let mut p = Pointer::default();
        let t0 = Instant::now();
        let at = (0, 5);
        p.press(&s, 0, at, t0);
        assert_eq!(p.release(&mut s), None);
        p.press(&s, 0, at, t0 + Duration::from_millis(100));
        assert_eq!(p.release(&mut s).as_deref(), Some("bar-baz"));
        p.press(&s, 0, at, t0 + Duration::from_millis(200));
        assert_eq!(p.release(&mut s).as_deref(), Some("foo bar-baz qux\n"));
        // a fourth begins again
        p.press(&s, 0, at, t0 + Duration::from_millis(300));
        assert_eq!(p.release(&mut s), None);
        // too slow, or on another cell, is a click
        p.press(&s, 0, at, t0 + Duration::from_millis(300) + MULTI_CLICK * 2);
        assert_eq!(p.release(&mut s), None);
        p.press(
            &s,
            0,
            (0, 6),
            t0 + Duration::from_millis(300) + MULTI_CLICK * 2,
        );
        assert_eq!(p.release(&mut s), None);
        // the word under the double click is drawn reversed while it is held
        p.press(&s, 0, (1, 8), t0 + Duration::from_secs(10));
        p.release(&mut s);
        p.press(
            &s,
            0,
            (1, 8),
            t0 + Duration::from_secs(10) + Duration::from_millis(50),
        );
        let t = shown(4, 30, &full(&frame(&mut s, 0, p.selection.as_ref()).0));
        assert!(t.screen().cell(1, 7).unwrap().inverse());
        assert!(!t.screen().cell(1, 6).unwrap().inverse());
    }

    #[test]
    fn dragging_past_the_top_scrolls_the_view_and_the_selection_goes_with_it() {
        let mut s = Screen::new(4, 20);
        for i in 0..10 {
            s.feed(format!("line {i}\r\n").as_bytes());
        }
        let mut p = Pointer::default();
        p.press(&s, 0, (2, 0), Instant::now());
        let mut back = 0;
        back = p.drag(&s, back, &drag_to(1, 3), 4, 20);
        assert_eq!(back, 1);
        back = p.drag(&s, back, &drag_to(0, 3), 4, 20);
        assert_eq!(back, 2);
        let text = p.release(&mut s).unwrap();
        assert!(text.starts_with("ne 5\nline 6\nline 7"), "{text:?}");
        // and back down, past the bottom
        p.press(&s, back, (1, 0), Instant::now());
        assert_eq!(p.drag(&s, back, &drag_to(4, 3), 4, 20), 1);
        assert_eq!(p.drag(&s, 0, &drag_to(4, 3), 4, 20), 0);
    }

    #[test]
    fn a_selection_stays_on_its_lines_as_the_screen_scrolls() {
        let mut s = Screen::new(4, 20);
        for i in 0..10 {
            s.feed(format!("line {i}\r\n").as_bytes());
        }
        let mut p = Pointer::default();
        p.press(&s, 0, (1, 0), Instant::now());
        p.drag(&s, 0, &drag_to(3, 5), 4, 20);
        p.release(&mut s);
        let before = s.scrollback();
        s.feed(b"more\r\nmore\r\n");
        let moved = s.scrolled(p.selection.clone().unwrap(), s.scrollback() - before);
        assert_eq!(s.text(&moved.unwrap()), "line 8\nline ");
    }

    #[test]
    fn the_theme_is_told_once_it_changes_when_the_program_asked_and_given_when_it_asks() {
        let mut s = Screen::new(10, 40);
        let ask = |s: &mut Screen, q: &str| String::from_utf8(s.feed(q.as_bytes()).reply).unwrap();
        assert_eq!(ask(&mut s, "\x1b[?996n"), "", "no client has said yet");
        assert_eq!(ask(&mut s, "\x1b[?2031$p"), "\x1b[?2031;2$y");
        assert_eq!(s.set_theme(true), b"", "not asked to be told");
        assert_eq!(ask(&mut s, "\x1b[?996n"), "\x1b[?997;1n");
        assert_eq!(ask(&mut s, "\x1b[?1049;20"), "");
        assert_eq!(ask(&mut s, "31h"), "", "a CSI split across reads is joined");
        assert_eq!(ask(&mut s, "\x1b[?2031$p"), "\x1b[?2031;1$y");
        assert_eq!(s.set_theme(true), b"", "no change");
        assert_eq!(s.set_theme(false), LIGHT);
        assert_eq!(s.set_theme(true), DARK);
        ask(&mut s, "\x1b[?2031l");
        assert_eq!(s.set_theme(false), b"");
        ask(&mut s, "\x1b[?2031h\x1bc");
        assert_eq!(s.set_theme(true), b"", "a reset ends the reports");
        ask(&mut s, "\x1b[?20315h");
        assert_eq!(s.set_theme(false), b"", "another mode");
    }

    #[test]
    fn the_theme_and_its_mode_are_answered_in_their_place_among_the_programs_queries() {
        let mut s = Screen::new(10, 40);
        s.set_theme(true);
        let ask = |s: &mut Screen, q: &str| String::from_utf8(s.feed(q.as_bytes()).reply).unwrap();
        assert_eq!(ask(&mut s, "\x1b[?996n\x1b[c"), "\x1b[?997;1n\x1b[?6c");
        assert_eq!(
            ask(
                &mut s,
                "\x1b[?2031$p\x1b[?2031h\x1b[?2031$p\x1bc\x1b[?2031$p"
            ),
            "\x1b[?2031;2$y\x1b[?2031;1$y\x1b[?2031;2$y"
        );
    }

    #[test]
    fn the_programs_queries_are_answered_for_its_input() {
        let mut s = Screen::new(10, 40);
        let ask = |s: &mut Screen, q: &str| String::from_utf8(s.feed(q.as_bytes()).reply).unwrap();
        assert_eq!(ask(&mut s, "\x1b[3;7H\x1b[6n"), "\x1b[3;7R");
        assert_eq!(ask(&mut s, "\x1b[c"), "\x1b[?6c");
        assert_eq!(ask(&mut s, "\x1b[5n"), "\x1b[0n");
        assert_eq!(ask(&mut s, "\x1b[14t"), "\x1b[4;160;320t");
        assert_eq!(ask(&mut s, "\x1b[18t"), "\x1b[8;10;40t");
        assert_eq!(
            ask(&mut s, "\x1b]11;?\x1b\\"),
            "\x1b]11;rgb:0000/0000/0000\x1b\\"
        );
        assert_eq!(
            ask(&mut s, "\x1b]10;?\x07"),
            "\x1b]10;rgb:d8d8/d8d8/d8d8\x07"
        );
        assert_eq!(
            ask(&mut s, "\x1b]4;1;?\x1b\\"),
            "\x1b]4;1;rgb:cdcd/0000/0000\x1b\\"
        );
        assert_eq!(
            ask(&mut s, "\x1b]4;196;?\x1b\\"),
            "\x1b]4;196;rgb:ffff/0000/0000\x1b\\"
        );
        assert_eq!(
            ask(&mut s, "\x1b]4;244;?\x1b\\"),
            "\x1b]4;244;rgb:8080/8080/8080\x1b\\"
        );
        // a colour the program set is the one it gets back
        s.feed(b"\x1b]11;rgb:12/34/56\x1b\\");
        assert_eq!(
            ask(&mut s, "\x1b]11;?\x1b\\"),
            "\x1b]11;rgb:1212/3434/5656\x1b\\"
        );
        assert_eq!(ask(&mut s, "\x1b[?u"), "\x1b[?0u");
    }

    #[test]
    fn what_the_program_says_to_its_terminal_is_told_to_every_client() {
        let mut s = Screen::new(10, 40);
        let tell = |s: &mut Screen, b: &str| s.feed(b.as_bytes());
        let h = tell(&mut s, "\x1b]2;my title\x07");
        assert_eq!(h.tell, b"\x1b]2;my title\x1b\\");
        assert!(h.reply.is_empty());
        assert_eq!(s.title(), Some("my title"));
        assert_eq!(tell(&mut s, "\x07").tell, b"\x07");
        assert_eq!(
            tell(&mut s, "\x1b]52;c;aGkgdGhlcmU=\x07").tell,
            b"\x1b]52;c;aGkgdGhlcmU=\x07"
        );
        assert_eq!(
            tell(&mut s, "\x1b]52;p;aGk=\x1b\\").tell,
            b"\x1b]52;p;aGk=\x07"
        );
        assert!(
            tell(&mut s, "\x1b]52;c;?\x07").tell.is_empty(),
            "a client's clipboard is not the program's to read"
        );
        // a title pushed and popped is the one before again
        tell(&mut s, "\x1b[22;0t\x1b]2;other\x07");
        assert_eq!(s.title(), Some("other"));
        let h = tell(&mut s, "\x1b[23;0t");
        assert_eq!(h.tell, b"\x1b]2;my title\x1b\\");
        assert_eq!(s.title(), Some("my title"));
        // control characters stay out of what is forwarded
        let h = tell(&mut s, "\x1b]2;a\x01b\x07");
        assert_eq!(h.tell, b"\x1b]2;ab\x1b\\");
    }

    #[test]
    fn the_cwd_a_shell_tells_in_osc_9_9_is_kept_and_the_last_one_wins() {
        let mut s = Screen::new(5, 40);
        assert_eq!(s.told_cwd(), None);
        s.feed(b"\x1b]9;9;\"C:\\Users\\me\\code\"\x1b\\PS> ");
        assert_eq!(s.told_cwd(), Some(r"C:\Users\me\code"));
        s.feed(b"\x1b]9;9;C:\\bare\x07");
        assert_eq!(s.told_cwd(), Some(r"C:\bare"));
        // split across reads, and the title and other OSCs pass it by
        s.feed(b"\x1b]2;title\x07\x1b]9;9;D:\\");
        s.feed(b"work\x1b");
        s.feed(b"\\");
        assert_eq!(s.told_cwd(), Some(r"D:\work"));
        assert_eq!(s.title(), Some("title"));
        for other in [
            &b"\x1b]9;4;1;50\x07"[..],
            b"\x1b]9;4;0\x07",
            b"\x1b]7;file://stone/home/me\x07",
            b"\x1b]9;9;\"C:\\half\x07",
            b"\x1b]9;9;\x07",
        ] {
            s.feed(other);
            assert_eq!(s.told_cwd(), Some(r"D:\work"), "{other:?}");
        }
        let mut long = b"\x1b]9;9;".to_vec();
        long.extend(std::iter::repeat_n(b'a', TOLD_MAX + 10));
        long.push(7);
        s.feed(&long);
        assert_eq!(s.told_cwd(), Some(r"D:\work"));
    }

    #[test]
    fn the_progress_a_program_shows_is_told_to_every_client_until_it_clears_it() {
        let mut s = Screen::new(5, 40);
        let tell = |s: &mut Screen, b: &[u8]| s.feed(b).tell;
        assert_eq!(s.progress(), None);
        assert_eq!(tell(&mut s, b"\x1b]9;4;1;42\x07"), b"\x1b]9;4;1;42\x1b\\");
        assert_eq!(s.progress(), Some("9;4;1;42"));
        // split across reads
        assert!(tell(&mut s, b"x\x1b]9;4;3").is_empty());
        assert_eq!(tell(&mut s, b";\x1b\\"), b"\x1b]9;4;3\x1b\\");
        assert_eq!(s.progress(), Some("9;4;3"));
        for bad in [
            &b"\x1b]9;4;9;10\x07"[..],
            b"\x1b]9;4;1;101\x07",
            b"\x1b]9;4;1;5;6\x07",
            b"\x1b]9;4;x\x07",
            b"\x1b]9;9;C:\\x\x07",
        ] {
            assert!(tell(&mut s, bad).is_empty(), "{bad:?}");
            assert_eq!(s.progress(), Some("9;4;3"), "{bad:?}");
        }
        assert_eq!(tell(&mut s, b"\x1b]9;4;2\x07"), b"\x1b]9;4;2\x1b\\");
        assert_eq!(tell(&mut s, b"\x1b]9;4;0;0\x07"), b"\x1b]9;4;0\x1b\\");
        assert_eq!(s.progress(), None);
        assert_eq!(tell(&mut s, b"\x1b]9;4;4;7\x07"), b"\x1b]9;4;4;7\x1b\\");
        assert_eq!(tell(&mut s, b"\x1b]9;4\x07"), b"\x1b]9;4;0\x1b\\");
    }

    #[test]
    fn a_notification_the_program_sends_is_told_to_every_client_once() {
        let mut s = Screen::new(5, 40);
        let tell = |s: &mut Screen, b: &[u8]| s.feed(b).tell;
        assert_eq!(
            tell(&mut s, b"\x1b]9;build done\x07"),
            b"\x1b]9;build done\x1b\\"
        );
        assert_eq!(
            tell(&mut s, b"\x1b]777;notify;make;all; 3 targets\x1b\\"),
            b"\x1b]777;notify;make;all; 3 targets\x1b\\"
        );
        // split across reads, control characters dropped
        assert!(tell(&mut s, b"\x1b]9;a\x01").is_empty());
        assert_eq!(tell(&mut s, b"b\x07"), b"\x1b]9;ab\x1b\\");
        for not in [
            &b"\x1b]9;9;C:\\x\x07"[..],
            b"\x1b]9;12\x07",
            b"\x1b]9;4;x\x07",
            b"\x1b]9;\x07",
            b"\x1b]777;notify;no body\x07",
            b"\x1b]777;other;a;b\x07",
        ] {
            assert!(tell(&mut s, not).is_empty(), "{not:?}");
        }
        let mut long = b"\x1b]9;".to_vec();
        long.extend(std::iter::repeat_n(b'a', TOLD_MAX + 10));
        long.push(7);
        assert!(tell(&mut s, &long).is_empty());
        assert!(
            tell(&mut s, b"x").is_empty(),
            "a notification is told once, never again"
        );
    }

    #[test]
    fn the_clipboard_gets_the_text_in_osc_52() {
        assert_eq!(clipboard("hi there"), b"\x1b]52;c;aGkgdGhlcmU=\x07");
        assert_eq!(base64(b"ab"), "YWI=");
        assert_eq!(base64(b"abc"), "YWJj");
    }

    #[test]
    fn the_mouse_and_alternate_screen_the_program_asked_for_are_known() {
        let mut s = Screen::new(3, 20);
        assert_eq!(s.mouse(), (MouseMode::None, MouseEncoding::Default));
        assert!(!s.alternate());
        s.feed(b"\x1b[?1049h\x1b[?1000h\x1b[?1006h");
        assert_eq!(s.mouse(), (MouseMode::PressRelease, MouseEncoding::Sgr));
        assert!(s.alternate());
        s.feed(b"\x1b[?1002h");
        assert_eq!(s.mouse().0, MouseMode::ButtonMotion);
        s.feed(b"\x1b[?1003h");
        assert_eq!(s.mouse().0, MouseMode::AnyMotion);
    }

    #[test]
    fn mouse_events_are_read_from_input_in_order() {
        let m = mice(b"\x1b[<64;10;5M\x1b[<0;3;4M\x1b[<0;3;4m");
        assert_eq!(m.len(), 3);
        assert_eq!(m[0].wheel(), Some(true));
        assert_eq!(
            m[1],
            Mouse {
                button: 0,
                col: 3,
                row: 4,
                press: true
            }
        );
        assert!(!m[2].press && m[2].wheel().is_none());
        assert_eq!(mice(b"\x1b[<65;1;1M")[0].wheel(), Some(false));
    }

    #[test]
    fn a_program_gets_the_mouse_only_as_it_asked_and_in_its_encoding() {
        let press = Mouse {
            button: 0,
            col: 3,
            row: 4,
            press: true,
        };
        let release = Mouse {
            press: false,
            ..press
        };
        let drag = Mouse {
            button: 32,
            ..press
        };
        use MouseEncoding as E;
        use MouseMode as M;
        assert_eq!(for_program(&press, M::None, E::Sgr), None);
        assert_eq!(
            for_program(&press, M::PressRelease, E::Sgr).unwrap(),
            b"\x1b[<0;3;4M"
        );
        assert_eq!(for_program(&drag, M::PressRelease, E::Sgr), None);
        assert!(for_program(&drag, M::ButtonMotion, E::Sgr).is_some());
        assert_eq!(
            for_program(&press, M::PressRelease, E::Default).unwrap(),
            [0x1b, b'[', b'M', 32, 35, 36]
        );
        assert_eq!(
            for_program(&release, M::PressRelease, E::Default).unwrap()[3],
            32 + 3
        );
    }
}
