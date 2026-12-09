//! What delish draws over a session on a terminal, from the client: the strip of escapes on the bottom row while the
//! escape character waits for its key, a few lines (`~s`, `~?`) until the next key, and the sessions box (`~m`) to
//! switch to another session, start, rename or close one, or keep this client alone on its session. Each is painted
//! over the session's frame and painted again after every frame; taking it away is a whole frame drawn again.

use std::time::Duration;

use crate::msg::Key;

/// how long the escape character waits before the strip shows, so that keys typed quickly never see it
pub const HINT_AFTER: Duration = Duration::from_millis(300);

/// how often the sessions box asks for the sessions again while it is open
pub const RELIST_EVERY: Duration = Duration::from_secs(2);

/// the escapes after the escape character, in the order the strip and `~?` show them
pub const ESCAPES: &[(char, &str, &str)] = &[
    (
        'd',
        "detach",
        "the session keeps running, this client exits",
    ),
    (
        'm',
        "sessions",
        "a box to switch, start, rename or close them; a list on a session not drawn",
    ),
    ('s', "status", "this session's name, host and size"),
    ('.', "close", "the session ends for every client"),
];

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
    let mut line = vec![Piece::Key(e), Piece::Text(" then  ".into())];
    let keys: Vec<(String, &str)> = ESCAPES
        .iter()
        .map(|(k, name, _)| (k.to_string(), *name))
        .collect();
    let pairs: Vec<(&str, &str)> = keys.iter().map(|(k, n)| (k.as_str(), *n)).collect();
    line.extend(keyed(&pairs));
    line
}

/// each key and what it does, as many pairs to a line as fit in `width` with the space before them
fn wrapped(pairs: &[(&str, &str)], width: usize) -> Vec<Vec<Piece>> {
    let mut lines: Vec<Vec<Piece>> = Vec::new();
    let mut from = 0;
    for to in 1..=pairs.len() {
        let fits = plain(&keyed(&pairs[from..to])).chars().count() < width;
        if !fits && to - 1 > from {
            lines.push(keyed(&pairs[from..to - 1]));
            from = to - 1;
        }
    }
    if from < pairs.len() {
        lines.push(keyed(&pairs[from..]));
    }
    lines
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
    /// the session named `name` on the host of `key` given the name typed
    Rename { name: String, key: Key, to: String },
    /// the item's session ended for every client
    End(usize),
    /// every other client of this session detached
    Alone,
    /// this client detached
    Detach,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum K {
    Up,
    Down,
    Enter,
    Esc,
    Back,
    Char(u8),
}

/// a key the kitty keyboard reports, from the parameters of its `CSI ... u`: `code[:shifted[:base]]`, then
/// `modifiers[:event]`, then the text. A key let go is none, and so is one with a modifier but shift, but Ctrl-C
fn kitty(params: &str) -> Option<K> {
    let mut fields = params.split(';');
    let mut codes = fields.next()?.split(':');
    let code: u32 = codes.next()?.parse().ok()?;
    let shifted: Option<u32> = codes.next().and_then(|c| c.parse().ok());
    let mut m = fields.next().unwrap_or("1").split(':');
    let mods = m
        .next()
        .filter(|s| !s.is_empty())
        .map_or(Some(1), |s| s.parse::<u32>().ok())?;
    if m.next() == Some("3") {
        return None;
    }
    // caps lock and num lock are not modifiers here
    let held = mods.saturating_sub(1) & !(64 | 128);
    let shift = held & 1 != 0;
    match (code, held & !1) {
        (99, 4) => return Some(K::Esc),
        (_, 0) => {}
        _ => return None,
    }
    Some(match code {
        27 => K::Esc,
        13 => K::Enter,
        127 | 8 => K::Back,
        _ => {
            let c = match shifted {
                Some(s) if shift => s,
                _ if shift => u8::try_from(code).ok()?.to_ascii_uppercase() as u32,
                _ => code,
            };
            let c = u8::try_from(c).ok().filter(u8::is_ascii_graphic)?;
            K::Char(c)
        }
    })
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
                let k = std::str::from_utf8(&rest[2..end])
                    .ok()
                    .and_then(|p| p.strip_suffix('u'))
                    .and_then(kitty);
                (k, end)
            }
            [0x1b, b'O', _, ..] => (None, 3),
            [0x1b] => (Some(K::Esc), 1),
            [0x1b, ..] => (None, 2),
            [b'\r' | b'\n', ..] => (Some(K::Enter), 1),
            [0x7f | 0x08, ..] => (Some(K::Back), 1),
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
    /// after `r`: the session being renamed, and the name typed so far, kept until Enter or Esc whatever the list
    typing: Option<(String, Key, String)>,
    /// the session renamed last, under its new name, to be chosen again when the list has it
    follow: Option<(String, Key)>,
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
        let find = |(n, k): &(String, Key)| items.iter().position(|i| &i.name == n && &i.key == k);
        let followed = self.follow.as_ref().and_then(find);
        if followed.is_some() {
            self.follow = None;
        }
        let was = self.items.get(self.at).map(|i| (i.name.clone(), i.key));
        let kept = was.as_ref().and_then(find);
        self.at = followed
            .or(kept)
            .or_else(|| items.iter().position(|i| i.here))
            .unwrap_or(0);
        self.ending = match kept {
            Some(at) if followed.is_none() => self.ending.map(|_| at),
            _ => None,
        };
        self.items = items;
        self.loading = false;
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

    /// whether a new name is being typed, which takes every key
    pub fn typing(&self) -> bool {
        self.typing.is_some()
    }

    pub fn feed(&mut self, bytes: &[u8]) -> Vec<Choice> {
        let mut out = Vec::new();
        for k in keys(bytes) {
            if let Some((of, key, name)) = &mut self.typing {
                match k {
                    K::Enter if !name.is_empty() => {
                        self.follow = Some((name.clone(), *key));
                        out.push(Choice::Rename {
                            name: std::mem::take(of),
                            key: *key,
                            to: std::mem::take(name),
                        });
                        self.typing = None;
                    }
                    K::Enter | K::Esc => self.typing = None,
                    K::Back => {
                        name.pop();
                    }
                    K::Char(c) if c.is_ascii_graphic() && c != b'@' => name.push(c as char),
                    _ => {}
                }
                continue;
            }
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
                K::Char(b'r') if has => {
                    self.line.clear();
                    let i = &self.items[self.at];
                    self.typing = Some((i.name.clone(), i.key, String::new()));
                }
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
        let pairs: &[(&str, &str)] = if self.typing.is_some() {
            &[("enter", "rename"), ("esc", "cancel")]
        } else {
            &[
                ("d", "detach"),
                ("o", "detach others"),
                ("enter", "switch"),
                ("n", "new"),
                ("r", "rename"),
                ("x", "close"),
                ("esc", "back"),
            ]
        };
        let foot = wrapped(pairs, width);
        let line = match &self.typing {
            Some((of, _, name)) => Some(format!("rename {of} to: {name}_")),
            None => (!self.line.is_empty()).then(|| self.line.clone()),
        };
        let fixed = 1 + 1 + usize::from(line.is_some()) + foot.len();
        let room = height.saturating_sub(fixed).max(1);
        let mut rows = vec![String::new()];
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
        rows.push(String::new());
        rows.extend(line);
        let mut rows: Vec<String> = rows.iter().map(|r| fit(&format!(" {r}"), width)).collect();
        rows.extend(foot.into_iter().map(|f| {
            let mut line = vec![Piece::Text(" ".into())];
            line.extend(f);
            styled(&line, width, "\x1b[0m")
        }));
        rows.truncate(height);
        (rows, chosen.filter(|&c| c < height))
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
            m.feed(b"jnod"),
            [Choice::New(1), Choice::Alone, Choice::Detach]
        );
    }

    fn renamed(name: &str, to: &str) -> Choice {
        Choice::Rename {
            name: name.into(),
            key: [1; 32],
            to: to.into(),
        }
    }

    #[test]
    fn r_takes_a_new_name_until_enter_and_esc_lets_it_go() {
        let mut m = menu(&["kugel", "ramen"], 0);
        assert_eq!(m.feed(b"jrokrz\x7f\x08a@ q"), [], "every key is the name's");
        assert!(m.typing());
        let rows = shown(24, 80, &m.paint(24, 80));
        assert!(
            rows.iter().any(|r| r.contains("rename ramen to: okaq_")),
            "{rows:#?}"
        );
        assert!(
            rows.iter()
                .any(|r| r.contains("<enter> rename │ <esc> cancel"))
        );
        assert_eq!(m.feed(b"\r"), [renamed("ramen", "okaq")]);
        assert!(!m.typing());
        assert_eq!(m.feed(b"r"), []);
        assert_eq!(m.feed(b"\x1b"), []);
        assert_eq!(
            m.feed(b"q"),
            [Choice::Close],
            "esc leaves the name, not the box"
        );
        assert_eq!(m.feed(b"r\r"), [], "enter on no name is nothing");
    }

    #[test]
    fn the_kitty_keyboards_keys_are_typed_as_their_characters_shift_included() {
        let mut m = menu(&["kugel"], 0);
        m.feed(b"r");
        // o; shift-k with and without its shifted key; a press and a repeat; a release; ctrl-a; backspace
        m.feed(
            b"\x1b[111u\x1b[107:75:107;2u\x1b[114;2u\x1b[97;1:1u\x1b[98;1:2u\x1b[99;1:3u\x1b[97;5u",
        );
        m.feed(b"\x1b[120u\x1b[127u");
        assert_eq!(m.feed(b"\x1b[13u"), [renamed("kugel", "oKRab")]);
        m.feed(b"r");
        assert_eq!(m.feed(b"\x1b[27;1:1u"), [], "escape lets the name go");
        assert!(!m.typing());
        assert_eq!(
            m.feed(b"\x1b[99;5u"),
            [Choice::Close],
            "ctrl-c closes the box"
        );
    }

    #[test]
    fn a_name_being_typed_outlives_a_list_without_its_session() {
        let mut m = menu(&["kugel", "ramen"], 0);
        m.feed(b"jrok");
        m.fill(vec![item("kugel", true)]);
        assert!(m.typing(), "ramen's host missed a listing");
        let rows = shown(24, 80, &m.paint(24, 80));
        assert!(rows.iter().any(|r| r.contains("rename ramen to: ok_")));
        assert_eq!(m.feed(b"dx\r"), [renamed("ramen", "okdx")]);
    }

    #[test]
    fn a_renamed_session_stays_chosen_under_its_new_name() {
        let mut m = menu(&["kugel", "ramen"], 0);
        m.feed(b"jrbisque\r");
        m.fill(vec![item("kugel", true), item("ramen", false)]);
        m.fill(vec![item("bisque", false), item("kugel", true)]);
        assert_eq!(m.chosen(), 0);
        assert_eq!(m.item(0).unwrap().name, "bisque");
    }

    #[test]
    fn a_refill_keeps_a_pending_x_on_the_same_session_and_drops_it_when_gone() {
        let mut m = menu(&["kugel", "ramen"], 0);
        m.feed(b"x");
        m.fill(vec![item("taco", false), item("kugel", true)]);
        assert_eq!(m.feed(b"x"), [Choice::End(1)]);
        m.feed(b"x");
        m.fill(vec![item("taco", false)]);
        assert_eq!(m.feed(b"x"), [], "a first x again, on taco");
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
        let foot: String = rows
            .iter()
            .map(|r| r.trim_matches(|c| c == '│' || c == ' '))
            .collect::<Vec<_>>()
            .join(" │ ");
        for pair in [
            "<d> detach",
            "<o> detach others",
            "<enter> switch",
            "<n> new",
            "<r> rename",
            "<x> close",
            "<esc> back",
        ] {
            assert!(foot.contains(pair), "{pair}: {rows:#?}");
        }
        let narrow = shown(24, 40, &m.paint(24, 40));
        assert!(
            narrow.iter().any(|r| r.contains("<esc> back")),
            "the keys wrap: {narrow:#?}"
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
        assert_eq!(
            rows[9].trim_end(),
            " <~> then  <d> detach │ <m> sessions │ <s> status │ <.> close"
        );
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
