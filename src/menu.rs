//! What delish draws over a session on a terminal, from the client: the strip of escapes on the bottom row while the
//! escape character waits for its key, a few lines (`~s`, `~?`) until the next key, and the sessions box (`~m`) to
//! switch to another session, start one, close one, or keep this client alone on its session. Each is painted over
//! the session's frame and painted again after every frame; taking it away is a whole frame drawn again.

use std::time::Duration;

use crate::msg::Key;

/// how long the escape character waits before the strip shows, so that keys typed quickly never see it
pub const HINT_AFTER: Duration = Duration::from_millis(300);

/// a piece of a line delish draws over a session: a key, drawn as one in angle brackets, as zellij draws its keys;
/// text; or the bar between one key and what it does and the next
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Piece {
    Key(String),
    Text(String),
    Bar,
}

/// each key and what it does, a bar between one pair and the next
fn keyed(pairs: &[(&str, &str)]) -> Vec<Piece> {
    let mut out = Vec::new();
    for (i, (key, does)) in pairs.iter().enumerate() {
        if i > 0 {
            out.extend([Piece::Text(" ".into()), Piece::Bar, Piece::Text(" ".into())]);
        }
        out.extend([Piece::Key(key.to_string()), Piece::Text(format!(" {does}"))]);
    }
    out
}

/// a line of pieces as plain text, for a terminal delish does not draw on
pub fn plain(line: &[Piece]) -> String {
    line.iter()
        .map(|p| match p {
            Piece::Key(k) => format!("<{k}>"),
            Piece::Text(t) => t.clone(),
            Piece::Bar => "│".into(),
        })
        .collect()
}

/// the escapes as the strip names them, after the escape character
pub fn strip_line(esc: u8) -> Vec<Piece> {
    let e = (esc as char).to_string();
    let literal = format!("a literal {e}");
    let mut line = vec![Piece::Key(e.clone()), Piece::Text(" then  ".into())];
    line.extend(keyed(&[
        ("d", "detach"),
        (".", "close"),
        ("s", "status"),
        ("m", "sessions"),
        ("?", "help"),
        (&e, &literal),
    ]));
    line
}

/// the strip on the bottom row, the cursor and its attributes kept
pub fn strip(esc: u8, rows: u16, cols: u16) -> String {
    let mut line = vec![Piece::Text(" ".into())];
    line.extend(strip_line(esc));
    let bar = Style::now().bar;
    format!(
        "\x1b7\x1b[{rows};1H{}\x1b[m\x1b8",
        styled(&line, cols as usize, bar)
    )
}

/// lines on the bottom rows, the last on the last row, on the strip's bar
pub fn note(lines: &[Vec<Piece>], rows: u16, cols: u16) -> String {
    let bar = Style::now().bar;
    let n = lines.len().min(rows as usize);
    let mut out = String::from("\x1b7");
    for (i, l) in lines[lines.len() - n..].iter().enumerate() {
        let r = rows as usize - n + i + 1;
        let mut line = vec![Piece::Text(" ".into())];
        line.extend(l.iter().cloned());
        out.push_str(&format!(
            "\x1b[{r};1H{}\x1b[m",
            styled(&line, cols as usize, bar)
        ));
    }
    out.push_str("\x1b8");
    out
}

/// what delish draws its own text in: a bar of its own colours, keys bold in amber, their brackets and the bars between
/// them dimmed; with NO_COLOR set, the bar reversed and the keys bold
struct Style {
    bar: &'static str,
    key: &'static str,
    mark: &'static str,
}

impl Style {
    fn now() -> Style {
        if std::env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty()) {
            Style {
                bar: "\x1b[0;7m",
                key: "\x1b[1m",
                mark: "",
            }
        } else {
            Style {
                bar: "\x1b[0;48;5;236;38;5;252m",
                key: "\x1b[1;38;5;214m",
                mark: "\x1b[38;5;244m",
            }
        }
    }
}

/// `line` cut or padded to `width` characters as they show, on `base`, each piece in its own style
fn styled(line: &[Piece], width: usize, base: &str) -> String {
    let st = Style::now();
    let mut out = String::from(base);
    let mut left = width;
    let mut put = |out: &mut String, style: &str, text: &str| {
        let shown: String = text.chars().take(left).collect();
        left -= shown.chars().count();
        if !shown.is_empty() {
            out.push_str(&format!("{style}{shown}\x1b[m{base}"));
        }
    };
    for p in line {
        match p {
            Piece::Key(k) => {
                put(&mut out, st.mark, "<");
                put(&mut out, st.key, k);
                put(&mut out, st.mark, ">");
            }
            Piece::Text(t) => put(&mut out, "", t),
            Piece::Bar => put(&mut out, st.mark, "│"),
        }
    }
    out.extend(std::iter::repeat_n(' ', left));
    out
}

/// `s` cut or padded to `width` characters
fn fit(s: &str, width: usize) -> String {
    let mut out: String = s.chars().take(width).collect();
    let n = out.chars().count();
    out.extend(std::iter::repeat_n(' ', width - n));
    out
}

/// a session in the box
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub name: String,
    pub host: String,
    pub key: Key,
    pub command: String,
    pub cwd: String,
    pub age: String,
    pub clients: u32,
    /// the session this client is on
    pub here: bool,
}

/// what a key in the box asks of the client
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Choice {
    /// the box goes, nothing else
    Close,
    /// to the item's session, this one left running
    Switch(usize),
    /// a new login shell on the item's host, switched to
    New(usize),
    /// the item's session ended for every client
    End(usize),
    /// every other client of this session detached
    Alone,
    /// this client detached
    Detach,
    /// the sessions asked for again
    Refresh,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum K {
    Up,
    Down,
    Enter,
    Esc,
    Char(u8),
}

/// the keys in a terminal's bytes that the box reads; any other sequence is passed over
fn keys(bytes: &[u8]) -> Vec<K> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let rest = &bytes[i..];
        let (k, n) = match rest {
            [0x1b, b'[' | b'O', b'A', ..] => (Some(K::Up), 3),
            [0x1b, b'[' | b'O', b'B', ..] => (Some(K::Down), 3),
            [0x1b, b'[', ..] => {
                // a CSI to its final byte; the kitty keyboard's Escape, Enter and Ctrl-C are read
                let end = rest[2..]
                    .iter()
                    .position(|b| (0x40..=0x7e).contains(b))
                    .map_or(rest.len(), |p| p + 3);
                let k = match &rest[2..end] {
                    b"27u" => Some(K::Esc),
                    b"13u" => Some(K::Enter),
                    b"99;5u" => Some(K::Esc),
                    _ => None,
                };
                (k, end)
            }
            [0x1b, b'O', _, ..] => (None, 3),
            [0x1b] => (Some(K::Esc), 1),
            [0x1b, ..] => (None, 2),
            [b'\r' | b'\n', ..] => (Some(K::Enter), 1),
            [3, ..] => (Some(K::Esc), 1),
            [0x10, ..] => (Some(K::Up), 1),
            [0x0e, ..] => (Some(K::Down), 1),
            [b, ..] => (Some(K::Char(*b)), 1),
            [] => break,
        };
        out.extend(k);
        i += n;
    }
    out
}

/// the sessions box
#[derive(Debug, Default)]
pub struct Menu {
    items: Vec<Item>,
    at: usize,
    loading: bool,
    line: String,
    /// the item `x` was pressed on, to be pressed again to close it
    ending: Option<usize>,
}

impl Menu {
    /// the box while the sessions are asked for
    pub fn loading() -> Menu {
        Menu {
            loading: true,
            ..Menu::default()
        }
    }

    /// the sessions come: the one this client is on is chosen, or the one chosen before when it is still there
    pub fn fill(&mut self, items: Vec<Item>) {
        let was = self.items.get(self.at).map(|i| (i.name.clone(), i.key));
        self.at = was
            .and_then(|(n, k)| items.iter().position(|i| i.name == n && i.key == k))
            .or_else(|| items.iter().position(|i| i.here))
            .unwrap_or(0);
        self.items = items;
        self.loading = false;
        self.ending = None;
    }

    /// a line under the sessions: what went wrong, or what is happening
    pub fn say(&mut self, line: impl Into<String>) {
        self.line = line.into();
        self.loading = false;
    }

    pub fn item(&self, i: usize) -> Option<&Item> {
        self.items.get(i)
    }

    pub fn chosen(&self) -> usize {
        self.at
    }

    pub fn feed(&mut self, bytes: &[u8]) -> Vec<Choice> {
        let mut out = Vec::new();
        for k in keys(bytes) {
            let ending = self.ending.take();
            let has = !self.items.is_empty();
            match k {
                K::Up | K::Char(b'k') if has => self.at = self.at.saturating_sub(1),
                K::Down | K::Char(b'j') if has => self.at = (self.at + 1).min(self.items.len() - 1),
                K::Enter if has => out.push(if self.items[self.at].here {
                    Choice::Close
                } else {
                    Choice::Switch(self.at)
                }),
                K::Char(b'n') if has => out.push(Choice::New(self.at)),
                K::Char(b'x') if has && ending == Some(self.at) => {
                    self.line.clear();
                    out.push(Choice::End(self.at));
                }
                K::Char(b'x') if has => {
                    self.line = format!(
                        "x again to close {} for every client",
                        self.items[self.at].name
                    );
                    self.ending = Some(self.at);
                }
                K::Char(b'o') => out.push(Choice::Alone),
                K::Char(b'd') => out.push(Choice::Detach),
                K::Char(b'r') => out.push(Choice::Refresh),
                K::Esc | K::Char(b'q' | b'm') => out.push(Choice::Close),
                _ => {}
            }
            if ending.is_some() && self.ending.is_none() {
                self.line.clear();
            }
        }
        out
    }

    /// the box's rows, each the text between its borders, the chosen one marked; `height` rows at most
    fn rows(&self, width: usize, height: usize) -> (Vec<String>, Option<usize>) {
        let mut rows = Vec::new();
        let foot = keyed(&[
            ("enter", "switch"),
            ("n", "new on its host"),
            ("x", "close"),
            ("o", "only me"),
            ("d", "detach"),
            ("r", "refresh"),
            ("esc", "back"),
        ]);
        let foot_text = plain(&foot);
        let line = (!self.line.is_empty()).then(|| self.line.clone());
        let fixed = 1 + 1 + usize::from(line.is_some()) + 1;
        let room = height.saturating_sub(fixed).max(1);
        let mut chosen = None;
        if self.loading {
            rows.push("asking every host…".to_string());
        } else if self.items.is_empty() {
            rows.push("no sessions".to_string());
        } else {
            let w = |f: fn(&Item) -> usize| self.items.iter().map(f).max().unwrap_or(0);
            let (nw, hw, aw) = (
                w(|i| i.name.chars().count()),
                w(|i| i.host.chars().count()),
                w(|i| i.age.chars().count()),
            );
            let first = self
                .at
                .saturating_sub(room - 1)
                .min(self.items.len().saturating_sub(room));
            for (n, i) in self.items.iter().enumerate().skip(first).take(room) {
                if n == self.at {
                    chosen = Some(rows.len());
                }
                let mark = if i.here { '*' } else { ' ' };
                rows.push(format!(
                    "{mark} {:<nw$}  {:<hw$}  {:>aw$}  {}c  {}  {}",
                    i.name, i.host, i.age, i.clients, i.command, i.cwd
                ));
            }
        }
        rows.insert(0, String::new());
        if let Some(c) = chosen.as_mut() {
            *c += 1;
        }
        rows.push(String::new());
        if let Some(l) = line {
            rows.push(l);
        }
        rows.push(foot_text.clone());
        rows.truncate(height);
        (
            rows.into_iter()
                .map(|r| {
                    if r == foot_text {
                        let mut line = vec![Piece::Text(" ".into())];
                        line.extend(foot.iter().cloned());
                        styled(&line, width, "\x1b[0m")
                    } else {
                        fit(&format!(" {r}"), width)
                    }
                })
                .collect(),
            chosen,
        )
    }

    /// the box in the middle of a terminal of `rows` by `cols`, the cursor kept and hidden
    pub fn paint(&self, rows: u16, cols: u16) -> String {
        let (rows, cols) = (rows as usize, cols as usize);
        let width = cols
            .min(100)
            .saturating_sub(4)
            .max(cols.min(20))
            .saturating_sub(2)
            .max(1);
        let height = rows
            .saturating_sub(4)
            .max(rows.min(3))
            .saturating_sub(2)
            .max(1);
        let (body, chosen) = self.rows(width, height);
        let top = (rows.saturating_sub(body.len() + 2)) / 2 + 1;
        let left = (cols.saturating_sub(width + 2)) / 2 + 1;
        let title =
            fit(" sessions ", width)
                .replace(' ', "─")
                .replacen("─sessions─", " sessions ", 1);
        let mut out = format!("\x1b7\x1b[{top};{left}H\x1b[m┌{title}┐");
        for (n, r) in body.iter().enumerate() {
            let style = if Some(n) == chosen { "\x1b[7m" } else { "" };
            out.push_str(&format!(
                "\x1b[{};{left}H\x1b[m│{style}{r}\x1b[m│",
                top + 1 + n
            ));
        }
        out.push_str(&format!(
            "\x1b[{};{left}H\x1b[m└{}┘\x1b8\x1b[?25l",
            top + 1 + body.len(),
            "─".repeat(width)
        ));
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(name: &str, here: bool) -> Item {
        Item {
            name: name.into(),
            host: "stone".into(),
            key: [1; 32],
            command: "/bin/zsh -l".into(),
            cwd: "~".into(),
            age: "3h".into(),
            clients: 1,
            here,
        }
    }

    fn menu(names: &[&str], here: usize) -> Menu {
        let mut m = Menu::loading();
        m.fill(
            names
                .iter()
                .enumerate()
                .map(|(i, n)| item(n, i == here))
                .collect(),
        );
        m
    }

    fn nz(n: u16) -> std::num::NonZeroU16 {
        std::num::NonZeroU16::new(n).unwrap()
    }

    /// what a terminal of `rows` by `cols` shows after the session's screen and `paint`
    fn shown(rows: u16, cols: u16, paint: &str) -> Vec<String> {
        let mut t = vt100::Parser::new(nz(rows), nz(cols), 0);
        t.process(b"\x1b[2J\x1b[Hsession text");
        t.process(paint.as_bytes());
        t.screen().rows(0, cols).collect()
    }

    #[test]
    fn the_box_opens_on_the_session_this_client_is_on() {
        let m = menu(&["kugel", "ramen", "taco"], 1);
        assert_eq!(m.chosen(), 1);
    }

    #[test]
    fn arrows_and_j_k_move_within_the_sessions_and_enter_switches() {
        let mut m = menu(&["kugel", "ramen", "taco"], 0);
        assert_eq!(m.feed(b"\x1b[B\x1bOBj"), []);
        assert_eq!(m.chosen(), 2, "stops at the last");
        assert_eq!(m.feed(b"k\r"), [Choice::Switch(1)]);
        assert_eq!(
            m.feed(b"\x1b[A\x1b[A\x1b[A\r"),
            [Choice::Close],
            "enter on this client's own session only closes the box"
        );
    }

    #[test]
    fn escape_q_ctrl_c_and_the_kitty_keyboards_escape_close_the_box() {
        for keys in [
            &b"\x1b"[..],
            b"q",
            b"\x03",
            b"\x1b[27u",
            b"\x1b[99;5u",
            b"m",
        ] {
            assert_eq!(menu(&["kugel"], 0).feed(keys), [Choice::Close], "{keys:?}");
        }
    }

    #[test]
    fn a_session_is_closed_only_on_x_pressed_twice_on_it() {
        let mut m = menu(&["kugel", "ramen"], 0);
        assert_eq!(m.feed(b"x"), []);
        assert!(m.line.contains("kugel"));
        assert_eq!(m.feed(b"x"), [Choice::End(0)]);
        assert_eq!(m.feed(b"xjx"), [], "moving away forgets the first x");
        assert!(m.line.contains("ramen"));
        assert_eq!(m.feed(b"k"), []);
        assert!(m.line.is_empty(), "and its line");
    }

    #[test]
    fn the_other_keys_are_their_choices() {
        let mut m = menu(&["kugel", "ramen"], 0);
        assert_eq!(
            m.feed(b"jnodr"),
            [
                Choice::New(1),
                Choice::Alone,
                Choice::Detach,
                Choice::Refresh
            ]
        );
    }

    #[test]
    fn a_refill_keeps_the_session_chosen_where_it_moved() {
        let mut m = menu(&["kugel", "ramen", "taco"], 0);
        m.feed(b"jj");
        m.fill(vec![item("taco", false), item("kugel", true)]);
        assert_eq!(m.chosen(), 0);
    }

    #[test]
    fn the_box_is_drawn_in_the_middle_over_the_session_and_fits_any_terminal() {
        let m = menu(&["kugel", "ramen"], 1);
        let rows = shown(24, 80, &m.paint(24, 80));
        assert_eq!(rows[0], "session text", "outside the box the session shows");
        let top = rows.iter().position(|r| r.contains("┌ sessions ")).unwrap();
        assert!(rows[top + 2].contains("kugel") && rows[top + 3].contains("* ramen"));
        assert!(
            rows.iter()
                .any(|r| r.contains("<enter> switch │ <n> new on its host"))
        );
        for (r, c) in [(5, 10), (3, 20), (1, 1), (50, 300)] {
            for row in shown(r, c, &m.paint(r, c)) {
                assert!(row.chars().count() <= c as usize);
            }
        }
    }

    #[test]
    fn the_chosen_session_stays_in_a_box_too_short_for_all_of_them() {
        let names: Vec<String> = (0..30).map(|i| format!("s{i}")).collect();
        let mut m = menu(&names.iter().map(String::as_str).collect::<Vec<_>>(), 0);
        m.feed(&[b'j'; 25]);
        let rows = shown(12, 80, &m.paint(12, 80));
        assert!(rows.iter().any(|r| r.contains(" s25 ")), "{rows:#?}");
    }

    #[test]
    fn the_strip_and_notes_are_on_the_bottom_rows_and_the_cursor_is_kept() {
        let rows = shown(10, 100, &strip(b'~', 10, 100));
        assert!(rows[9].contains("<~> then  <d> detach │") && rows[9].contains("<m> sessions"));
        let text = |t: &str| vec![Piece::Text(t.into())];
        let rows = shown(10, 40, &note(&[text("one"), text("two")], 10, 40));
        // a key is a key whatever its character, and text is text whatever it holds
        let mut t = vt100::Parser::new(nz(10), nz(40), 0);
        t.process(
            note(
                &[vec![Piece::Key(">".into()), Piece::Text(" <prod>".into())]],
                10,
                40,
            )
            .as_bytes(),
        );
        let bold: Vec<bool> = (1..9)
            .map(|c| t.screen().cell(9, c).unwrap().bold())
            .collect();
        assert_eq!(t.screen().rows(0, 40).nth(9).unwrap().trim(), "<>> <prod>");
        assert_eq!(
            bold,
            [false, true, false, false, false, false, false, false]
        );
        assert_eq!((rows[8].trim(), rows[9].trim()), ("one", "two"));
        // a key is drawn in its own style, and its brackets, and each piece of a line cut short still fits
        let key =
            |s: &vt100::Screen, col| s.cell(9, col).map(|c| (c.contents().to_string(), c.bold()));
        let mut t = vt100::Parser::new(nz(10), nz(100), 0);
        t.process(strip(b'~', 10, 100).as_bytes());
        assert_eq!(key(t.screen(), 2), Some(("~".into(), true)));
        assert_eq!(key(t.screen(), 5), Some(("t".into(), false)));
        for c in [1, 7, 12, 30] {
            assert!(shown(10, c, &strip(b'~', 10, c))[9].chars().count() <= c as usize);
        }
        let mut t = vt100::Parser::new(nz(10), nz(40), 0);
        t.process(b"\x1b[3;5H");
        t.process(strip(b'~', 10, 40).as_bytes());
        assert_eq!(t.screen().cursor_position(), (2, 4));
    }
}
