//! A terminal in a pane: an alacritty_terminal grid fed by a delish session, drawn cell by cell, its keys sent the way a
//! terminal with the kitty keyboard (flags 1 and 4) sends them, which delish's hub makes fit each program.

use std::ops::Range;
use std::sync::{Arc, Mutex};

use alacritty_terminal::event::{Event, EventListener};
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::test::TermSize;
use alacritty_terminal::term::{Config, Osc52, Term, TermMode};
use alacritty_terminal::vte::ansi::{Color, NamedColor, Processor, Rgb, StdSyncHandler};
use delish::msg::{Sid, Size};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::link::{Heard, Joined, Link};
use crate::log::log;
use crate::look::{self, Palette};

/// what the grid is told to put on the clipboard (OSC 52), as the hub copies a selection. Its answers to queries are
/// dropped: the hub answers the program's own, and a frame asks nothing
#[derive(Clone, Default)]
struct Replies(Arc<Mutex<Vec<String>>>);

impl Replies {
    /// the latest copy since the last asked, the others it replaced dropped
    fn last_copied(&self) -> Option<String> {
        self.0.lock().unwrap().drain(..).next_back()
    }
}

impl EventListener for Replies {
    fn send_event(&self, event: Event) {
        if let Event::ClipboardStore(_, text) = event {
            self.0.lock().unwrap().push(text);
        }
    }
}

pub struct TerminalView {
    pub sid: Sid,
    pub name: String,
    pub host: String,
    term: Term<Replies>,
    parser: Processor<StdSyncHandler>,
    replies: Replies,
    link: Link,
    /// the system's mode the session was last told (true: dark)
    told_dark: Option<bool>,
    size: Size,
    /// in a tab not shown
    hidden: bool,
    /// shown again, said to the hub at the next layout, after its size if that fits: the hub sizes the session by the
    /// panes shown
    showing: bool,
    /// the size owed to the session since the pane was shown, sent once one fits
    owed: bool,
    pub ended: Option<String>,
    /// the stream is lost and being picked up again
    down: bool,
    focus: FocusHandle,
    /// the cell's size, and the grid's place, as last painted
    cell: Size2,
    origin: Point<Pixels>,
    /// the mouse button held, for drags
    held: Option<u8>,
    /// the buttons whose press the program was sent, a bit each, so it is sent each one's release
    pressed: u8,
    /// the wheel's turn not yet a whole notch
    scrolled: f32,
    /// what an input method is composing, shown at the cursor until it is committed, and its selection in UTF-16
    marked: Option<Marked>,
    /// the cursor cell an input method was last told of
    ime_at: Option<(i32, usize)>,
    /// the session wrote while the pane was hidden
    pub stirred: bool,
}

struct Marked {
    text: String,
    selected: Range<usize>,
}

fn utf16_len(s: &str) -> usize {
    s.encode_utf16().count()
}

/// the part of `s` a UTF-16 range covers, its ends moved onto characters
fn utf16_slice(s: &str, r: &Range<usize>) -> (String, Range<usize>) {
    let (mut at, mut out, mut start, mut end) = (0, String::new(), None, 0);
    for c in s.chars() {
        let next = at + c.len_utf16();
        if next > r.start
            && at < r.end.max(r.start + 1)
            && (at < r.end || r.is_empty() && at == r.start)
        {
            start.get_or_insert(at);
            if at < r.end {
                out.push(c);
                end = next;
            }
        }
        at = next;
    }
    let start = start.unwrap_or(at.min(r.start));
    (out, start..end.max(start))
}

/// a key that types text, which comes to the pane's input handler instead, so an input method may compose it first
/// the text a held key repeats, unless a composition is under way
fn repeated(e: &KeyDownEvent, composing: bool) -> Option<&str> {
    (e.is_held && !composing && is_text(&e.keystroke))
        .then_some(e.keystroke.key_char.as_deref())
        .flatten()
}

fn is_text(k: &Keystroke) -> bool {
    k.modifiers.is_subset_of(&Modifiers::shift())
        && k.key_char
            .as_deref()
            .is_some_and(|c| !c.is_empty() && !c.chars().any(char::is_control))
}

#[derive(Clone, Copy, Default)]
struct Size2 {
    w: Pixels,
    h: Pixels,
}

fn dims(size: Size) -> TermSize {
    TermSize::new(usize::from(size.cols).max(2), usize::from(size.rows).max(1))
}

const MIN: Size = Size { rows: 4, cols: 20 };

impl TerminalView {
    pub fn new(joined: Joined, size: Size, cx: &mut Context<Self>) -> Self {
        let replies = Replies::default();
        let config = Config {
            kitty_keyboard: true,
            osc52: Osc52::OnlyCopy,
            ..Config::default()
        };
        let heard = joined.heard;
        cx.spawn(async move |this, cx| {
            while let Ok(h) = heard.recv().await {
                if this.update(cx, |v, cx| v.heard(h, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        TerminalView {
            sid: joined.sid,
            name: joined.name,
            host: joined.host,
            term: Term::new(config, &dims(size), replies.clone()),
            parser: Processor::new(),
            replies,
            link: joined.link,
            told_dark: None,
            size,
            hidden: false,
            showing: false,
            owed: false,
            ended: None,
            down: false,
            focus: cx.focus_handle(),
            cell: Size2::default(),
            origin: Point::default(),
            marked: None,
            ime_at: None,
            stirred: false,
            held: None,
            pressed: 0,
            scrolled: 0.,
        }
    }

    pub fn focus_handle(&self) -> &FocusHandle {
        &self.focus
    }

    fn heard(&mut self, h: Heard, cx: &mut Context<Self>) {
        match h {
            Heard::Output(data) => {
                self.parser.advance(&mut self.term, &data);
                if let Some(text) = self.replies.last_copied() {
                    log(&format!(
                        "{}@{}: {} characters copied to the clipboard",
                        self.name,
                        self.host,
                        text.chars().count()
                    ));
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                }
            }
            Heard::Down => self.down = true,
            Heard::Back => self.down = false,
            Heard::Ended(why) => {
                self.down = false;
                self.ended = Some(why);
            }
            Heard::Activity => self.stirred |= self.hidden,
            Heard::Renamed(name) => self.name = name,
        }
        cx.notify();
    }

    /// the pane hidden, in a tab not shown, or shown again: shown once its size fits, which clears what it stirred
    pub fn hide(&mut self, hidden: bool) {
        if hidden == std::mem::replace(&mut self.hidden, hidden) {
            return;
        }
        if hidden {
            self.showing = false;
            self.link.hide(true);
        } else {
            self.showing = true;
            self.owed = true;
        }
    }

    /// the session sized to the pane, unless the pane is too small to be anyone's terminal: the session is as small as
    /// its smallest client, every other client's too
    fn resize(&mut self, size: Size) {
        let fits = size.rows >= MIN.rows && size.cols >= MIN.cols;
        if fits && (size != self.size || self.owed) {
            self.owed = false;
            self.size = size;
            self.term.resize(dims(size));
            self.link.resize(size);
        }
        if std::mem::take(&mut self.showing) {
            self.stirred = false;
            self.link.hide(false);
        }
    }

    pub fn leave(&mut self) {
        self.link.leave();
    }

    pub fn close(&mut self) {
        self.link.close();
    }

    fn key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let k = &e.keystroke;
        if is_text(k) {
            // a held key repeats: macOS would otherwise offer its accents in place of the repeats
            if let Some(text) = repeated(e, self.marked.is_some()) {
                self.link.input(text.as_bytes());
                window.prevent_default();
                cx.stop_propagation();
            }
            return;
        }
        if self.send_key(k, cx) {
            window.prevent_default();
            cx.stop_propagation();
        }
    }

    /// sends a key that is not text to the shell, if it has bytes there
    pub fn send_key(&mut self, k: &Keystroke, cx: &mut Context<Self>) -> bool {
        if is_text(k) {
            return false;
        }
        if self.marked.take().is_some() {
            cx.notify();
        }
        let app_cursor = self.term.mode().contains(TermMode::APP_CURSOR);
        let Some(bytes) = encode(k, app_cursor) else {
            return false;
        };
        self.link.input(&bytes);
        true
    }

    /// the screen's rows as text, trailing blanks dropped
    #[cfg(all(test, unix))]
    pub fn text(&self) -> String {
        use alacritty_terminal::index::{Column, Line};
        let grid = self.term.grid();
        (0..self.term.screen_lines() as i32)
            .map(|l| {
                let row: String = (0..self.term.columns())
                    .map(|c| grid[Line(l)][Column(c)].c)
                    .collect();
                row.trim_end().to_string()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// the clipboard's text typed into the session, as a paste
    pub fn paste_clipboard(&mut self, cx: &mut Context<Self>) {
        match cx.read_from_clipboard().and_then(|c| c.text()) {
            Some(text) => {
                log(&format!(
                    "{}@{}: {} characters pasted",
                    self.name,
                    self.host,
                    text.chars().count()
                ));
                self.paste(&text);
            }
            None => log(&format!("{}@{}: no text to paste", self.name, self.host)),
        }
    }

    fn paste(&mut self, text: &str) {
        if self.term.mode().contains(TermMode::BRACKETED_PASTE) {
            let clean = text.replace("\x1b[201~", "");
            self.link
                .input(format!("\x1b[200~{clean}\x1b[201~").as_bytes());
        } else {
            self.link
                .input(text.replace("\r\n", "\r").replace('\n', "\r").as_bytes());
        }
    }

    /// the cell under a point, 1-based, as SGR mouse reports count
    fn cell_at(&self, p: Point<Pixels>) -> (u16, u16) {
        if self.cell.w <= px(0.) || self.cell.h <= px(0.) {
            return (1, 1);
        }
        let x = ((p.x - self.origin.x) / self.cell.w).floor().max(0.) as u16;
        let y = ((p.y - self.origin.y) / self.cell.h).floor().max(0.) as u16;
        (
            x.min(self.size.cols.saturating_sub(1)) + 1,
            y.min(self.size.rows.saturating_sub(1)) + 1,
        )
    }

    fn up(&mut self, e: &MouseUpEvent, _: &mut Window, _: &mut Context<Self>) {
        if let Some(b) = button_code(e.button)
            && self.pressed & (1 << b) != 0
        {
            self.pressed &= !(1 << b);
            if self.held == Some(b) {
                self.held = None;
            }
            self.mouse(b, &e.modifiers, e.position, false);
        }
    }

    /// the wheel's notches, each a line of a mouse wheel; a trackpad's pixels added up until they make one
    fn scroll(&mut self, e: &ScrollEvent, _: &mut Window, _: &mut Context<Self>) {
        let lines = match e.delta {
            ScrollDelta::Lines(d) => d.y,
            ScrollDelta::Pixels(d) => f32::from(d.y) / f32::from(self.cell.h.max(px(1.))),
        };
        self.scrolled += lines;
        let notches = self.scrolled.trunc();
        self.scrolled -= notches;
        let b = if notches > 0. { 64 } else { 65 };
        for _ in 0..(notches.abs() as usize).min(10) {
            self.mouse(b, &e.modifiers, e.position, true);
        }
    }

    fn mouse(&mut self, button: u8, mods: &Modifiers, at: Point<Pixels>, pressed: bool) {
        let (col, row) = self.cell_at(at);
        let mut b = button;
        if mods.shift {
            b += 4;
        }
        if mods.alt {
            b += 8;
        }
        if mods.control {
            b += 16;
        }
        let end = if pressed { 'M' } else { 'm' };
        let data = format!("\x1b[<{b};{col};{row}{end}").into_bytes();
        self.link.mouse(data);
    }
}

/// whether a right click goes to the program: it asked for the mouse, and Shift is not held
fn wants_right(mode: &TermMode, m: &Modifiers) -> bool {
    mode.intersects(TermMode::MOUSE_MODE) && !m.shift
}

fn button_code(b: MouseButton) -> Option<u8> {
    match b {
        MouseButton::Left => Some(0),
        MouseButton::Middle => Some(1),
        MouseButton::Right => Some(2),
        _ => None,
    }
}

/// the kitty modifiers parameter: 1 plus shift 1, alt 2, ctrl 4, super 8
fn mods(m: &Modifiers) -> u8 {
    1 + u8::from(m.shift) + 2 * u8::from(m.alt) + 4 * u8::from(m.control) + 8 * u8::from(m.platform)
}

/// a key as a terminal with the kitty keyboard's flags 1 and 4 sends it; arrows, Home and End as SS3 in the
/// program's application cursor mode. On macOS a key with Cmd is the GUI's
pub fn encode(k: &Keystroke, app_cursor: bool) -> Option<Vec<u8>> {
    if cfg!(target_os = "macos") && k.modifiers.platform {
        return None;
    }
    let m = mods(&k.modifiers);
    let plain = m == 1;
    let csi = |code: u32, end: char| -> Vec<u8> {
        if plain {
            format!("\x1b[{code}{end}")
        } else {
            format!("\x1b[{code};{m}{end}")
        }
        .into_bytes()
    };
    let letter = |end: char| -> Vec<u8> {
        if plain && app_cursor {
            format!("\x1bO{end}")
        } else if plain {
            format!("\x1b[{end}")
        } else {
            format!("\x1b[1;{m}{end}")
        }
        .into_bytes()
    };
    let named = match k.key.as_str() {
        "enter" if plain => Some(b"\r".to_vec()),
        "enter" => Some(csi(13, 'u')),
        "tab" if plain => Some(b"\t".to_vec()),
        "tab" => Some(csi(9, 'u')),
        "backspace" if plain => Some(b"\x7f".to_vec()),
        "backspace" => Some(csi(127, 'u')),
        "escape" => Some(csi(27, 'u')),
        "up" => Some(letter('A')),
        "down" => Some(letter('B')),
        "right" => Some(letter('C')),
        "left" => Some(letter('D')),
        "home" => Some(letter('H')),
        "end" => Some(letter('F')),
        "insert" => Some(csi(2, '~')),
        "delete" => Some(csi(3, '~')),
        "pageup" => Some(csi(5, '~')),
        "pagedown" => Some(csi(6, '~')),
        "f1" if plain => Some(b"\x1bOP".to_vec()),
        "f2" if plain => Some(b"\x1bOQ".to_vec()),
        "f3" if plain => Some(b"\x1bOR".to_vec()),
        "f4" if plain => Some(b"\x1bOS".to_vec()),
        "f1" => Some(letter('P')),
        "f2" => Some(letter('Q')),
        "f3" => Some(letter('R')),
        "f4" => Some(letter('S')),
        "f5" => Some(csi(15, '~')),
        "f6" => Some(csi(17, '~')),
        "f7" => Some(csi(18, '~')),
        "f8" => Some(csi(19, '~')),
        "f9" => Some(csi(20, '~')),
        "f10" => Some(csi(21, '~')),
        "f11" => Some(csi(23, '~')),
        "f12" => Some(csi(24, '~')),
        _ => None,
    };
    if named.is_some() {
        return named;
    }
    let key = if k.key == "space" {
        " "
    } else {
        k.key.as_str()
    };
    let mut chars = key.chars();
    let (Some(c), None) = (chars.next(), chars.next()) else {
        return None;
    };
    let typed = k.key_char.as_deref();
    let m = &k.modifiers;
    if !m.control && !m.alt && !m.platform {
        return Some(typed.unwrap_or(key).as_bytes().to_vec());
    }
    let code = c.to_ascii_lowercase() as u32;
    let shifted = typed
        .filter(|_| m.shift)
        .and_then(|t| t.chars().next())
        .filter(|s| *s != c.to_ascii_lowercase());
    let mods = self::mods(m);
    Some(
        match shifted {
            Some(s) => format!("\x1b[{code}:{};{mods}u", s as u32),
            None => format!("\x1b[{code};{mods}u"),
        }
        .into_bytes(),
    )
}

/// typed text and an input method's composing: what is committed goes to the session as typed, what is composed is
/// only shown. The terminal has no text of its own to offer an input method, only the cursor's place
impl EntityInputHandler for TerminalView {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let m = self.marked.as_ref()?;
        let (text, r) = utf16_slice(&m.text, &range);
        *adjusted = Some(r);
        Some(text)
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let range = self.marked.as_ref().map_or(0..0, |m| m.selected.clone());
        Some(UTF16Selection {
            range,
            reversed: false,
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked.as_ref().map(|m| 0..utf16_len(&m.text))
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.marked = None;
        cx.notify();
    }

    fn paste(&mut self, item: ClipboardItem, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = item.text() {
            self.paste(&text);
            cx.notify();
        }
    }

    fn replace_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.marked.take().is_some() {
            cx.notify();
        }
        if !text.is_empty() {
            self.link.input(text.as_bytes());
        }
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        selected: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.invalidate_character_coordinates();
        let end = utf16_len(text);
        self.marked = (!text.is_empty()).then(|| Marked {
            text: text.to_string(),
            selected: selected.unwrap_or(end..end),
        });
        cx.notify();
    }

    /// the cursor's cell, where an input method puts its candidates
    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        element: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let at = self.term.grid().cursor.point;
        let origin = element.origin
            + point(
                self.cell.w * at.column.0 as f32,
                self.cell.h * at.line.0 as f32,
            );
        Some(Bounds::new(origin, size(self.cell.w, self.cell.h)))
    }

    fn character_index_for_point(
        &mut self,
        _: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }
}

impl Focusable for TerminalView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for TerminalView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (look, p) = (look::get(cx).clone(), look::palette(cx));
        let view = cx.entity();
        // the system's mode, as a terminal tells it, whatever theme is drawn for it; a change draws every window again
        if let Some(dark) = look::system_dark(cx)
            && self.told_dark.replace(dark) != Some(dark)
        {
            self.link.input(delish::draw::theme_report(dark));
        }
        if self.focus.is_focused(window) {
            let at = self.term.grid().cursor.point;
            let at = Some((at.line.0, at.column.0));
            if self.ime_at != at {
                self.ime_at = at;
                window.invalidate_character_coordinates();
            }
        } else {
            // a composition belongs to the focused pane: what the input method commits goes there
            self.marked = None;
            self.ime_at = None;
        }
        let composing = self.marked.as_ref().map(|m| {
            let at = self.term.grid().cursor.point;
            let (x, y) = (
                self.cell.w * at.column.0 as f32,
                self.cell.h * at.line.0 as f32,
            );
            div()
                .absolute()
                .left(x)
                .top(y)
                .h(self.cell.h)
                .bg(rgb(p.raised))
                .text_color(rgb(p.fg))
                .font(font(look.family.clone()))
                .text_size(px(look.px()))
                .underline()
                .child(m.text.clone())
        });
        div()
            .size_full()
            .bg(rgb(p.bg))
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|v, e: &MouseDownEvent, w, cx| {
                    w.focus(&v.focus, cx);
                    v.held = Some(0);
                    v.pressed |= 1;
                    v.mouse(0, &e.modifiers, e.position, true);
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|v, e: &MouseDownEvent, _, cx| {
                    // the program's, if it asked for the mouse; else the pane's menu, as with Shift
                    if wants_right(v.term.mode(), &e.modifiers) {
                        v.held = Some(2);
                        v.pressed |= 1 << 2;
                        v.mouse(2, &e.modifiers, e.position, true);
                        cx.stop_propagation();
                    }
                }),
            )
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(|v, e: &MouseDownEvent, _, _| {
                    v.held = Some(1);
                    v.pressed |= 1 << 1;
                    v.mouse(1, &e.modifiers, e.position, true);
                }),
            )
            .on_mouse_up(MouseButton::Left, cx.listener(Self::up))
            .on_mouse_up(MouseButton::Right, cx.listener(Self::up))
            .on_mouse_up(MouseButton::Middle, cx.listener(Self::up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::up))
            .on_mouse_up_out(MouseButton::Right, cx.listener(Self::up))
            .on_mouse_up_out(MouseButton::Middle, cx.listener(Self::up))
            .on_mouse_move(cx.listener(|v, e: &MouseMoveEvent, _, _| {
                if let Some(b) = v.held
                    && e.pressed_button.is_some()
                {
                    v.mouse(b + 32, &e.modifiers, e.position, true);
                }
            }))
            .on_scroll(cx.listener(Self::scroll))
            .child(TerminalElement { view })
            .children(composing)
            .when(self.down && self.ended.is_none(), |d| {
                d.child(
                    div()
                        .absolute()
                        .bottom_0()
                        .left_0()
                        .right_0()
                        .p_2()
                        .bg(rgb(p.raised))
                        .text_color(rgb(p.stirred))
                        .child(format!(
                            "{}: lost the stream, picking it up again",
                            self.name
                        )),
                )
            })
            .when_some(self.ended.clone(), |d, why| {
                d.child(
                    div()
                        .absolute()
                        .bottom_0()
                        .left_0()
                        .right_0()
                        .p_2()
                        .bg(rgb(p.raised))
                        .text_color(rgb(p.bad))
                        .child(format!("{}: {why}", self.name)),
                )
            })
    }
}

struct TerminalElement {
    view: Entity<TerminalView>,
}

/// a cell as drawn: its column, character, colors and look
type Cell = (usize, char, Rgb, Rgb, Flags);

/// one row's runs of cells that look alike, and the backgrounds to fill
#[derive(Default)]
struct Painted {
    runs: Vec<(usize, usize, ShapedLine)>,
    fills: Vec<PaintQuad>,
    cursor: Option<PaintQuad>,
}

fn rgb_of(c: Rgb) -> Hsla {
    Rgba {
        r: c.r as f32 / 255.,
        g: c.g as f32 / 255.,
        b: c.b as f32 / 255.,
        a: 1.,
    }
    .into()
}

fn rgb8(v: u32) -> Rgb {
    Rgb {
        r: (v >> 16) as u8,
        g: (v >> 8) as u8,
        b: v as u8,
    }
}

/// the 256 colors: the theme's sixteen, then xterm's
fn indexed(i: u8, ansi: &[u32; 16]) -> Rgb {
    match i {
        0..16 => rgb8(ansi[i as usize]),
        16..232 => {
            let i = i - 16;
            let step = |v: u8| if v == 0 { 0 } else { 55 + v * 40 };
            Rgb {
                r: step(i / 36),
                g: step((i / 6) % 6),
                b: step(i % 6),
            }
        }
        _ => {
            let v = 8 + (i - 232) * 10;
            Rgb { r: v, g: v, b: v }
        }
    }
}

fn resolve(term: &Term<Replies>, c: Color, fg: bool, p: &Palette) -> Rgb {
    let (fore, back) = (rgb8(p.fg), rgb8(p.bg));
    match c {
        Color::Spec(rgb) => rgb,
        Color::Indexed(i) => term.colors()[i as usize].unwrap_or_else(|| indexed(i, &p.ansi)),
        Color::Named(n) => {
            if let Some(set) = term.colors()[n] {
                return set;
            }
            match n {
                NamedColor::Foreground | NamedColor::BrightForeground => fore,
                NamedColor::Background => back,
                NamedColor::Cursor => fore,
                NamedColor::DimForeground => fore,
                n if (n as usize) < 16 => indexed(n as u8, &p.ansi),
                n if (NamedColor::DimBlack as usize..=NamedColor::DimWhite as usize)
                    .contains(&(n as usize)) =>
                {
                    indexed((n as usize - NamedColor::DimBlack as usize) as u8, &p.ansi)
                }
                _ if fg => fore,
                _ => back,
            }
        }
    }
}

impl Element for TerminalElement {
    type RequestLayoutState = ();
    type PrepaintState = Vec<Painted>;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = relative(1.).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Vec<Painted> {
        let look = look::get(cx);
        let (font, size, p) = (font(look.family.clone()), px(look.px()), look::palette(cx));
        let ts = window.text_system().clone();
        let id = ts.resolve_font(&font);
        let w = ts.advance(id, size, 'm').map(|s| s.width).unwrap_or(px(8.));
        let h = (size * 1.3).round();
        let cols = (bounds.size.width / w).floor().max(2.) as u16;
        let rows = (bounds.size.height / h).floor().max(1.) as u16;
        let focused = self.view.read(cx).focus.is_focused(window);
        self.view.update(cx, |v, _| {
            v.cell = Size2 { w, h };
            v.origin = bounds.origin;
            v.resize(Size { rows, cols });
        });
        let v = self.view.read(cx);
        let term = &v.term;
        let content = term.renderable_content();
        let mut painted: Vec<Painted> = (0..term.screen_lines())
            .map(|_| Painted::default())
            .collect();
        let offset = content.display_offset as i32;
        // each row's cells, grouped as they look
        let mut row_cells: Vec<Vec<Cell>> = vec![Vec::new(); painted.len()];
        for cell in content.display_iter {
            let line = cell.point.line.0 + offset;
            if line < 0 || line as usize >= row_cells.len() {
                continue;
            }
            if cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
                continue;
            }
            let mut fg = resolve(term, cell.fg, true, p);
            let mut bg = resolve(term, cell.bg, false, p);
            if cell.flags.contains(Flags::INVERSE) {
                std::mem::swap(&mut fg, &mut bg);
            }
            let c = if cell.flags.contains(Flags::HIDDEN) {
                ' '
            } else {
                cell.c
            };
            row_cells[line as usize].push((cell.point.column.0, c, fg, bg, cell.flags));
        }
        for (row, cells) in row_cells.into_iter().enumerate() {
            let y = bounds.origin.y + h * row as f32;
            let mut i = 0;
            while i < cells.len() {
                let (col, _, fg, bg, flags) = cells[i];
                let mut text = String::new();
                let mut j = i;
                let mut next_col = col;
                while j < cells.len() {
                    let (c2, ch, f2, b2, fl2) = cells[j];
                    let same = f2 == fg
                        && b2 == bg
                        && (fl2 & (Flags::BOLD | Flags::ITALIC | Flags::UNDERLINE))
                            == (flags & (Flags::BOLD | Flags::ITALIC | Flags::UNDERLINE))
                        && c2 == next_col
                        && !fl2.contains(Flags::WIDE_CHAR);
                    if j > i && !same {
                        break;
                    }
                    text.push(ch);
                    next_col = c2 + if fl2.contains(Flags::WIDE_CHAR) { 2 } else { 1 };
                    j += 1;
                    if fl2.contains(Flags::WIDE_CHAR) {
                        break;
                    }
                }
                let width = next_col - col;
                if bg != rgb8(p.bg) {
                    painted[row].fills.push(fill(
                        Bounds::new(
                            point(bounds.origin.x + w * col as f32, y),
                            gpui_kit::size(w * width as f32, h),
                        ),
                        rgb_of(bg),
                    ));
                }
                if text.trim().is_empty() {
                    i = j;
                    continue;
                }
                let mut f = font.clone();
                if flags.contains(Flags::BOLD) {
                    f.weight = FontWeight::BOLD;
                }
                if flags.contains(Flags::ITALIC) {
                    f.style = FontStyle::Italic;
                }
                let run = TextRun {
                    len: text.len(),
                    font: f,
                    color: rgb_of(fg),
                    background_color: None,
                    underline: flags.contains(Flags::UNDERLINE).then(|| UnderlineStyle {
                        color: Some(rgb_of(fg)),
                        thickness: px(1.),
                        wavy: false,
                    }),
                    strikethrough: None,
                };
                let shaped = ts.shape_line(text.into(), size, &[run], None);
                painted[row].runs.push((col, row, shaped));
                i = j;
            }
        }
        let cursor = content.cursor;
        let line = cursor.point.line.0 + offset;
        if line >= 0
            && (line as usize) < painted.len()
            && cursor.shape != alacritty_terminal::vte::ansi::CursorShape::Hidden
        {
            let x = bounds.origin.x + w * cursor.point.column.0 as f32;
            let y = bounds.origin.y + h * line as f32;
            let color = rgb_of(rgb8(p.fg));
            let quad = if focused {
                fill(
                    Bounds::new(point(x, y), gpui_kit::size(w, h)),
                    color.opacity(0.5),
                )
            } else {
                outline(
                    Bounds::new(point(x, y), gpui_kit::size(w, h)),
                    color,
                    BorderStyle::Solid,
                )
            };
            painted[line as usize].cursor = Some(quad);
        }
        painted
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        painted: &mut Vec<Painted>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let (w, h, focus) = {
            let v = self.view.read(cx);
            (v.cell.w, v.cell.h, v.focus.clone())
        };
        window.handle_input(
            &focus,
            ElementInputHandler::new(bounds, self.view.clone()),
            cx,
        );
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            for row in painted.iter_mut() {
                for f in row.fills.drain(..) {
                    window.paint_quad(f);
                }
            }
            for row in painted.iter_mut() {
                for (col, r, line) in row.runs.drain(..) {
                    let origin = point(
                        bounds.origin.x + w * col as f32,
                        bounds.origin.y + h * r as f32,
                    );
                    let _ = line.paint(origin, h, TextAlign::Left, None, window, cx);
                }
                if let Some(c) = row.cursor.take() {
                    window.paint_quad(c);
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::{Replies, dims, encode};
    use alacritty_terminal::event::{Event, EventListener};
    use alacritty_terminal::term::{Config, Osc52, Term};
    use alacritty_terminal::vte::ansi::{Processor, StdSyncHandler};
    use delish::msg::Size;
    use gpui_kit::{Keystroke, Modifiers};

    #[test]
    fn a_right_click_is_the_programs_only_when_it_asked_for_the_mouse_and_shift_is_up() {
        use super::wants_right;
        use alacritty_terminal::term::TermMode;
        let up = Modifiers::default();
        assert!(!wants_right(&TermMode::empty(), &up), "the menu's");
        assert!(wants_right(&TermMode::MOUSE_REPORT_CLICK, &up));
        assert!(wants_right(&TermMode::MOUSE_DRAG, &up));
        assert!(!wants_right(
            &TermMode::MOUSE_REPORT_CLICK,
            &Modifiers::shift()
        ));
    }

    #[test]
    fn typed_text_goes_to_the_input_method_and_keys_that_are_not_text_do_not() {
        use super::is_text;
        let shift = Modifiers::shift();
        assert!(is_text(&key("a", Some("a"), Modifiers::default())));
        assert!(is_text(&key("a", Some("A"), shift)));
        assert!(is_text(&key("space", Some(" "), Modifiers::default())));
        assert!(is_text(&key("e", Some("é"), Modifiers::default())));
        assert!(
            !is_text(&key("a", Some("a"), CTRL)),
            "ctrl keys are the terminal's"
        );
        assert!(
            !is_text(&key(
                "a",
                Some("a"),
                Modifiers {
                    alt: true,
                    ..Default::default()
                }
            )),
            "alt keys are the terminal's"
        );
        assert!(!is_text(&key("enter", Some("\n"), Modifiers::default())));
        assert!(!is_text(&key("tab", Some("\t"), shift)));
        assert!(!is_text(&key("up", None, Modifiers::default())));
        assert!(!is_text(&key(
            "escape",
            Some("\u{1b}"),
            Modifiers::default()
        )));
    }

    #[test]
    fn a_held_key_repeats_its_text_unless_composing() {
        use super::repeated;
        let held = |k: Keystroke, is_held| gpui_kit::KeyDownEvent {
            keystroke: k,
            is_held,
            prefer_character_input: false,
        };
        let x = || key("x", Some("x"), Modifiers::default());
        assert_eq!(repeated(&held(x(), true), false), Some("x"));
        assert_eq!(repeated(&held(x(), false), false), None, "not held");
        assert_eq!(repeated(&held(x(), true), true), None, "composing");
        let ctrl = Modifiers {
            control: true,
            ..Modifiers::default()
        };
        assert_eq!(
            repeated(&held(key("x", Some("x"), ctrl), true), false),
            None,
            "not text"
        );
    }

    #[test]
    fn composed_text_is_sliced_by_utf16_onto_whole_characters() {
        use super::utf16_slice;
        let s = "aé😀b";
        assert_eq!(super::utf16_len(s), 5);
        assert_eq!(utf16_slice(s, &(0..5)), (s.to_string(), 0..5));
        assert_eq!(utf16_slice(s, &(1..2)), ("é".to_string(), 1..2));
        assert_eq!(utf16_slice(s, &(2..4)), ("😀".to_string(), 2..4));
        assert_eq!(
            utf16_slice(s, &(3..4)),
            ("😀".to_string(), 2..4),
            "half a pair takes the whole"
        );
        assert_eq!(utf16_slice(s, &(5..5)), (String::new(), 5..5));
        assert_eq!(utf16_slice(s, &(2..2)), (String::new(), 2..2));
        assert_eq!(
            utf16_slice(s, &(9..12)),
            (String::new(), 5..5),
            "past the end"
        );
    }

    #[test]
    fn of_many_copies_in_one_output_the_last_is_taken_and_none_kept() {
        let r = Replies::default();
        for t in ["one", "two", "three"] {
            r.send_event(Event::ClipboardStore(
                alacritty_terminal::term::ClipboardType::Clipboard,
                t.into(),
            ));
        }
        r.send_event(Event::Bell);
        assert_eq!(r.last_copied().as_deref(), Some("three"));
        assert_eq!(r.last_copied(), None);
    }

    #[test]
    fn a_copy_made_by_the_output_reaches_the_replies() {
        let r = Replies::default();
        let config = Config {
            osc52: Osc52::OnlyCopy,
            ..Config::default()
        };
        let mut term = Term::new(config, &dims(Size { rows: 4, cols: 10 }), r.clone());
        let mut p: Processor<StdSyncHandler> = Processor::new();
        p.advance(&mut term, b"x\x1b]52;c;aGVsbG8=\x07y");
        assert_eq!(r.last_copied().as_deref(), Some("hello"));
    }

    fn key(key: &str, typed: Option<&str>, m: Modifiers) -> Keystroke {
        Keystroke {
            modifiers: m,
            key: key.into(),
            key_char: typed.map(String::from),
        }
    }

    fn sent(k: Keystroke) -> String {
        String::from_utf8(encode(&k, false).unwrap()).unwrap()
    }

    const CTRL: Modifiers = Modifiers {
        control: true,
        alt: false,
        shift: false,
        platform: false,
        function: false,
    };

    #[test]
    fn typed_text_goes_as_it_is_typed() {
        assert_eq!(sent(key("a", Some("a"), Modifiers::none())), "a");
        let shift = Modifiers {
            shift: true,
            ..Modifiers::none()
        };
        assert_eq!(sent(key("a", Some("A"), shift)), "A");
        assert_eq!(sent(key("space", Some(" "), Modifiers::none())), " ");
    }

    #[test]
    fn enter_tab_and_backspace_are_plain_unless_modified() {
        assert_eq!(sent(key("enter", None, Modifiers::none())), "\r");
        assert_eq!(sent(key("tab", None, Modifiers::none())), "\t");
        assert_eq!(sent(key("backspace", None, Modifiers::none())), "\x7f");
        let shift = Modifiers {
            shift: true,
            ..Modifiers::none()
        };
        assert_eq!(sent(key("tab", None, shift)), "\x1b[9;2u");
        assert_eq!(sent(key("enter", None, CTRL)), "\x1b[13;5u");
    }

    #[test]
    fn escape_is_told_apart_as_the_kitty_keyboard_does() {
        assert_eq!(sent(key("escape", None, Modifiers::none())), "\x1b[27u");
    }

    #[test]
    fn ctrl_and_alt_keys_are_kitty_keys_which_the_hub_makes_fit() {
        assert_eq!(sent(key("c", Some("c"), CTRL)), "\x1b[99;5u");
        assert_eq!(sent(key("`", Some("`"), CTRL)), "\x1b[96;5u");
        let alt = Modifiers {
            alt: true,
            ..Modifiers::none()
        };
        assert_eq!(sent(key("b", Some("b"), alt)), "\x1b[98;3u");
        let ctrl_shift = Modifiers {
            shift: true,
            ..CTRL
        };
        assert_eq!(sent(key("a", Some("A"), ctrl_shift)), "\x1b[97:65;6u");
    }

    #[test]
    fn arrows_and_function_keys_are_xterms() {
        assert_eq!(sent(key("up", None, Modifiers::none())), "\x1b[A");
        assert_eq!(sent(key("left", None, CTRL)), "\x1b[1;5D");
        assert_eq!(sent(key("f1", None, Modifiers::none())), "\x1bOP");
        assert_eq!(sent(key("f5", None, Modifiers::none())), "\x1b[15~");
        assert_eq!(sent(key("pagedown", None, CTRL)), "\x1b[6;5~");
    }

    #[test]
    fn arrows_are_ss3_in_application_cursor_mode_unless_modified() {
        let up = |m| String::from_utf8(encode(&key("up", None, m), true).unwrap()).unwrap();
        assert_eq!(up(Modifiers::none()), "\x1bOA");
        assert_eq!(up(CTRL), "\x1b[1;5A");
    }

    #[test]
    fn a_key_with_no_bytes_sends_nothing() {
        assert!(encode(&key("shift", None, Modifiers::none()), false).is_none());
    }
}
