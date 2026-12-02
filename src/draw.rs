//! A session's screen as each client's terminal shows it: every row placed where it belongs, so a terminal of any size
//! shows the session's box cell for cell, from the live screen or from as far back in its scrollback as that client
//! has scrolled; and the mouse, which goes to the program when it asked for it, and otherwise scrolls.
//!
//! A client's terminal is on its alternate screen for as long as it is attached: what is drawn there never mixes with
//! the terminal's own scrollback, and the terminal shows what it had before once the client leaves.

use vt100::{MouseProtocolEncoding, MouseProtocolMode};

/// the lines of scrollback a session keeps
pub const SCROLLBACK: usize = 10_000;
/// the lines one notch of the mouse wheel scrolls
pub const WHEEL: usize = 3;

/// what one client was last drawn
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Frame {
    rows: Vec<String>,
    cursor: Option<(u16, u16)>,
    modes: String,
}

/// text a client is selecting with the mouse: from the cell pressed to the cell the mouse is on, (row, col) in its view
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Selection {
    pub from: (u16, u16),
    pub to: (u16, u16),
}

impl Selection {
    /// first and last cell, in reading order
    fn span(&self) -> ((u16, u16), (u16, u16)) {
        if self.from <= self.to {
            (self.from, self.to)
        } else {
            (self.to, self.from)
        }
    }
}

/// the screen at `back` lines into the scrollback (0: live), as a frame, with any selection shown reversed; `back` is
/// clamped to what the scrollback holds and returned as it was drawn
pub fn frame(
    parser: &mut vt100::Parser,
    back: usize,
    selection: Option<Selection>,
) -> (Frame, usize) {
    let screen = parser.screen_mut();
    screen.set_scrollback(back);
    let back = screen.scrollback();
    let total = screen.scrollback_len();
    let (_, cols) = screen.size();
    let cols = cols.get();
    let mut rows: Vec<String> = screen.rows_formatted(0, cols).collect();
    if let Some(sel) = selection {
        let ((r0, c0), (r1, c1)) = sel.span();
        for r in r0..=r1.min(rows.len().saturating_sub(1) as u16) {
            let (from, to) = (
                if r == r0 { c0 } else { 0 },
                if r == r1 { c1 } else { cols - 1 },
            );
            let text = screen.contents_between(r, from, r, to + 1);
            rows[usize::from(r)].push_str(&format!(
                "\x1b[{};{}H\x1b[7m{text}\x1b[m",
                r + 1,
                from + 1
            ));
        }
    }
    if back > 0
        && let Some(first) = rows.first_mut()
    {
        // where the view is, in the box's top right corner, reversed
        let mark = format!(" {back}/{total} ");
        let at = usize::from(cols).saturating_sub(mark.chars().count()) + 1;
        first.push_str(&format!("\x1b[1;{at}H\x1b[7m{mark}\x1b[m"));
    }
    let cursor = (back == 0 && !screen.hide_cursor()).then(|| screen.cursor_position());
    let modes = format!(
        "{}{}{}",
        if screen.application_keypad() {
            "\x1b="
        } else {
            "\x1b>"
        },
        if screen.application_cursor() {
            "\x1b[?1h"
        } else {
            "\x1b[?1l"
        },
        if screen.bracketed_paste() {
            "\x1b[?2004h"
        } else {
            "\x1b[?2004l"
        },
    );
    screen.set_scrollback(0);
    (
        Frame {
            rows,
            cursor,
            modes,
        },
        back,
    )
}

/// the selected text, as the client's view shows it
pub fn selected(parser: &mut vt100::Parser, back: usize, selection: Selection) -> String {
    let screen = parser.screen_mut();
    screen.set_scrollback(back);
    let ((r0, c0), (r1, c1)) = selection.span();
    let text = screen.contents_between(r0, c0, r1, c1 + 1);
    screen.set_scrollback(0);
    text
}

/// text for the client's clipboard: OSC 52, which the terminal puts on the clipboard of the machine it runs on
pub fn clipboard(text: &str) -> Vec<u8> {
    format!("\x1b]52;c;{}\x07", base64(text.as_bytes())).into_bytes()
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
pub fn for_program(
    m: &Mouse,
    mode: MouseProtocolMode,
    encoding: MouseProtocolEncoding,
) -> Option<Vec<u8>> {
    let wanted = match mode {
        MouseProtocolMode::None => false,
        MouseProtocolMode::Press => m.press && !m.motion(),
        MouseProtocolMode::PressRelease => !m.motion(),
        MouseProtocolMode::ButtonMotion => !m.motion() || m.button & 3 != 3,
        MouseProtocolMode::AnyMotion => true,
    };
    if !wanted {
        return None;
    }
    Some(match encoding {
        MouseProtocolEncoding::Sgr => format!(
            "\x1b[<{};{};{}{}",
            m.button,
            m.col,
            m.row,
            if m.press { 'M' } else { 'm' }
        )
        .into_bytes(),
        MouseProtocolEncoding::Default | MouseProtocolEncoding::Utf8 => {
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

    fn parser(rows: u16, cols: u16) -> vt100::Parser {
        let nz = |n| std::num::NonZeroU16::new(n).unwrap();
        vt100::Parser::new(nz(rows), nz(cols), SCROLLBACK)
    }

    /// what a terminal of `rows` x `cols` shows after `bytes`
    fn shown(rows: u16, cols: u16, bytes: &[u8]) -> vt100::Parser {
        let mut t = parser(rows, cols);
        t.process(bytes);
        t
    }

    fn lines(t: &vt100::Parser, n: usize, cols: u16) -> Vec<String> {
        t.screen().rows(0, cols).take(n).collect()
    }

    #[test]
    fn a_larger_terminal_shows_a_wrapped_line_as_the_session_wraps_it() {
        let mut p = parser(4, 10);
        p.process("a".repeat(25).as_bytes());
        let (f, _) = frame(&mut p, 0, None);
        let big = shown(10, 40, &full(&f));
        assert_eq!(
            lines(&big, 3, 40),
            ["a".repeat(10), "a".repeat(10), "a".repeat(5)]
        );
        assert_eq!(big.screen().cursor_position(), (2, 5));
    }

    #[test]
    fn what_changed_is_drawn_and_leaves_the_terminal_as_a_full_draw_would() {
        let mut p = parser(4, 10);
        p.process(b"one\r\ntwo");
        let (a, _) = frame(&mut p, 0, None);
        p.process(b"\r\nthree\x1b[1;1Hx");
        let (b, _) = frame(&mut p, 0, None);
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
        let mut p = parser(3, 20);
        for i in 0..10 {
            p.process(format!("line {i}\r\n").as_bytes());
        }
        let (f, back) = frame(&mut p, 2, None);
        assert_eq!(back, 2);
        let t = shown(3, 20, &full(&f));
        let rows = lines(&t, 3, 20);
        assert!(rows[0].starts_with("line 6"), "{rows:?}");
        assert!(rows[0].ends_with(" 2/8 "), "{rows:?}");
        assert_eq!(rows[1], "line 7");
        assert!(t.screen().hide_cursor());
        assert_eq!(p.screen().scrollback(), 0, "the shared screen is left live");
    }

    #[test]
    fn scrolling_past_the_oldest_line_stops_there() {
        let mut p = parser(3, 20);
        for i in 0..5 {
            p.process(format!("line {i}\r\n").as_bytes());
        }
        assert_eq!(frame(&mut p, 1000, None).1, 3);
    }

    #[test]
    fn the_programs_modes_reach_the_terminal_but_not_the_mouse_or_alternate_screen() {
        let mut p = parser(3, 20);
        p.process(b"\x1b[?1049h\x1b[?1000h\x1b[?1006h\x1b[?2004h\x1b[?1h");
        let bytes = String::from_utf8(full(&frame(&mut p, 0, None).0)).unwrap();
        assert!(bytes.contains("\x1b[?2004h") && bytes.contains("\x1b[?1h"));
        assert!(!bytes.contains("1000h") && !bytes.contains("1006h") && !bytes.contains("1049"));
    }

    #[test]
    fn a_selection_is_shown_reversed_and_its_text_is_what_the_view_shows() {
        let mut p = parser(3, 20);
        p.process(b"hello world\r\nsecond line");
        let sel = Selection {
            from: (1, 3),
            to: (0, 6),
        };
        assert_eq!(selected(&mut p, 0, sel), "world\nseco");
        let t = shown(3, 20, &full(&frame(&mut p, 0, Some(sel)).0));
        assert!(!t.screen().cell(0, 5).unwrap().inverse());
        assert!(t.screen().cell(0, 6).unwrap().inverse());
        assert!(t.screen().cell(1, 3).unwrap().inverse());
        assert!(!t.screen().cell(1, 4).unwrap().inverse());
        assert_eq!(lines(&t, 2, 20), ["hello world", "second line"]);
    }

    #[test]
    fn the_clipboard_gets_the_text_in_osc_52() {
        assert_eq!(clipboard("hi there"), b"\x1b]52;c;aGkgdGhlcmU=\x07");
        assert_eq!(base64(b"ab"), "YWI=");
        assert_eq!(base64(b"abc"), "YWJj");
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
        use MouseProtocolEncoding as E;
        use MouseProtocolMode as M;
        assert_eq!(for_program(&press, M::None, E::Sgr), None);
        assert_eq!(
            for_program(&press, M::PressRelease, E::Sgr).unwrap(),
            b"\x1b[<0;3;4M"
        );
        assert_eq!(for_program(&release, M::Press, E::Sgr), None);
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
