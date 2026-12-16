//! What delish draws over a session on a terminal: its pane, opened with Ctrl+`, and a few lines on the bottom rows
//! until the next key. Each is painted over the session's frame and again after every frame. The pane is drawn with
//! ratatui into a buffer of its own, as the terminal is the session's.

use std::time::Duration;

use ratatui_core::buffer::Buffer;
use ratatui_core::layout::{Constraint, Layout, Rect};
use ratatui_core::style::{Color, Modifier, Style as Look};
use ratatui_core::text::{Line, Span};
use ratatui_core::widgets::{StatefulWidget, Widget};
use ratatui_widgets::block::Block;
use ratatui_widgets::clear::Clear;
use ratatui_widgets::list::{List, ListItem, ListState};
use ratatui_widgets::paragraph::Paragraph;
use unicode_width::UnicodeWidthStr;

use crate::msg::Key;

/// how often the pane asks for the sessions again while it is open
pub const RELIST_EVERY: Duration = Duration::from_secs(2);

/// a piece of a line delish draws over a session: a key, drawn in angle brackets; text; or the bar between one key and
/// what it does and the next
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

/// lines on the bottom rows, the last on the last row, on delish's bar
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

/// a session in the pane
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

/// what a key in the pane asks of the client
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Choice {
    /// the pane goes, nothing else
    Back,
    /// Ctrl+` sent on to the session, for a delish inside it, and the pane goes
    Pass,
    /// the item's session joined, this one left running
    Join(usize),
    /// a new login shell opened on the item's host, and joined
    New(usize),
    /// the session named `name` on the host of `key` given the name typed
    Rename { name: String, key: Key, to: String },
    /// the item's session closed for every client
    Close(usize),
    /// every other client of this session made to leave
    Solo,
    /// this client leaves, the session left running
    Leave,
    /// this client's view shows the prompt before its top (true) or after it, the pane gone
    Prompt(bool),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum K {
    Up,
    Down,
    Enter,
    Esc,
    Back,
    /// Ctrl+` pressed
    Pane,
    Char(u8),
}

/// a key the kitty keyboard reports, from the parameters of its `CSI ... u`: `code[:shifted[:base]]`, then
/// `modifiers[:event]`, then the text. A key let go is none, and so is one with a modifier but shift, but Ctrl-C and
/// Ctrl+` pressed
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
    let event = m.next();
    if event == Some("3") {
        return None;
    }
    // caps lock and num lock are not modifiers here
    let held = mods.saturating_sub(1) & !(64 | 128);
    let shift = held & 1 != 0;
    match (code, held) {
        (99, 4 | 5) => return Some(K::Esc),
        (96, 4) => return (event != Some("2")).then_some(K::Pane),
        (_, 0 | 1) => {}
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

/// the keys in a terminal's bytes that the pane reads; any other sequence is passed over
fn keys(bytes: &[u8]) -> Vec<K> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let rest = &bytes[i..];
        let (k, n) = match rest {
            [0x1b, b'[' | b'O', b'A', ..] => (Some(K::Up), 3),
            [0x1b, b'[' | b'O', b'B', ..] => (Some(K::Down), 3),
            [0x1b, b'[', ..] => {
                // a CSI to its final byte; the kitty keyboard's keys are read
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

/// delish's pane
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
    /// after `/`: the sessions shown are those whose name or host has this in it, whatever the case
    filter: String,
    /// whether the filter is being typed, which takes every key but the arrows
    filtering: bool,
}

impl Menu {
    /// the pane while the sessions are asked for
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
        self.snap();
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

    /// the items the filter lets through
    fn shown(&self) -> Vec<usize> {
        let f = self.filter.to_lowercase();
        (0..self.items.len())
            .filter(|&i| {
                let it = &self.items[i];
                f.is_empty()
                    || it.name.to_lowercase().contains(&f)
                    || it.host.to_lowercase().contains(&f)
            })
            .collect()
    }

    /// the chosen item moved to the first one shown when the filter hides it
    fn snap(&mut self) {
        let shown = self.shown();
        if !shown.contains(&self.at)
            && let Some(&first) = shown.first()
        {
            self.at = first;
        }
        if self.ending != Some(self.at) {
            self.ending = None;
        }
    }

    /// the chosen item one up or down among those shown
    fn step(&mut self, down: bool) {
        let shown = self.shown();
        if let Some(p) = shown.iter().position(|&i| i == self.at) {
            let p = if down {
                (p + 1).min(shown.len() - 1)
            } else {
                p.saturating_sub(1)
            };
            self.at = shown[p];
        }
    }

    pub fn feed(&mut self, bytes: &[u8]) -> Vec<Choice> {
        let mut out = Vec::new();
        for k in keys(bytes) {
            if k == K::Pane {
                out.push(Choice::Back);
                continue;
            }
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
            if self.filtering {
                match k {
                    K::Up | K::Down => self.step(k == K::Down),
                    K::Enter => self.filtering = false,
                    K::Esc => {
                        self.filtering = false;
                        self.filter.clear();
                    }
                    K::Back => {
                        self.filter.pop();
                    }
                    K::Char(c) if c.is_ascii_graphic() || c == b' ' => self.filter.push(c as char),
                    _ => {}
                }
                self.snap();
                continue;
            }
            let ending = self.ending.take();
            let has = self.shown().contains(&self.at);
            match k {
                K::Up | K::Char(b'k') if has => self.step(false),
                K::Down | K::Char(b'j') if has => self.step(true),
                K::Enter if has => out.push(if self.items[self.at].here {
                    Choice::Back
                } else {
                    Choice::Join(self.at)
                }),
                K::Char(b'/') => {
                    self.line.clear();
                    self.filtering = true;
                }
                K::Char(b'n') if has => out.push(Choice::New(self.at)),
                K::Char(b'r') if has => {
                    self.line.clear();
                    let i = &self.items[self.at];
                    self.typing = Some((i.name.clone(), i.key, String::new()));
                }
                K::Char(b'c') if has && ending == Some(self.at) => {
                    self.line.clear();
                    out.push(Choice::Close(self.at));
                }
                K::Char(b'c') if has => {
                    self.line = format!(
                        "c again to close {} for every client",
                        self.items[self.at].name
                    );
                    self.ending = Some(self.at);
                }
                K::Char(b's') => out.push(Choice::Solo),
                K::Char(b'l') => out.push(Choice::Leave),
                K::Char(b'[') => out.push(Choice::Prompt(true)),
                K::Char(b']') => out.push(Choice::Prompt(false)),
                K::Char(b'`') => out.push(Choice::Pass),
                K::Esc if !self.filter.is_empty() => {
                    self.filter.clear();
                    self.snap();
                }
                K::Esc | K::Char(b'q') => out.push(Choice::Back),
                _ => {}
            }
            if ending.is_some() && self.ending.is_none() {
                self.line.clear();
            }
        }
        out
    }

    /// the keys at the foot, for what is being done
    fn pairs(&self) -> &'static [(&'static str, &'static str)] {
        if self.typing.is_some() {
            &[("enter", "rename"), ("esc", "cancel")]
        } else if self.filtering {
            &[("enter", "keep"), ("esc", "clear")]
        } else {
            &[
                ("enter", "join"),
                ("n", "join new"),
                ("l", "leave"),
                ("s", "solo"),
                ("r", "rename"),
                ("c", "close"),
                ("/", "filter"),
                ("[ ]", "prompts"),
                ("esc", "back"),
            ]
        }
    }

    /// the sessions shown, one row each, and which of them is chosen
    fn rows(&self) -> (Vec<String>, Option<usize>) {
        if self.loading {
            return (vec![" asking every host…".into()], None);
        }
        let shown = self.shown();
        if shown.is_empty() {
            let none = if self.items.is_empty() {
                " no sessions"
            } else {
                " no session matches"
            };
            return (vec![none.into()], None);
        }
        let w = |f: fn(&Item) -> usize| shown.iter().map(|&i| f(&self.items[i])).max().unwrap_or(0);
        let (nw, hw, aw) = (
            w(|i| i.name.width()),
            w(|i| i.host.width()),
            w(|i| i.age.width()),
        );
        let rows = shown
            .iter()
            .map(|&n| {
                let i = &self.items[n];
                let mark = if i.here { '*' } else { ' ' };
                format!(
                    " {mark} {:<nw$}  {:<hw$}  {:>aw$}  {}c  {}  {}",
                    i.name, i.host, i.age, i.clients, i.command, i.cwd
                )
            })
            .collect();
        (rows, shown.iter().position(|&i| i == self.at))
    }

    /// the lines under the sessions: a blank, what is being typed or said, and the keys, wrapped to `width`
    fn below(&self, width: usize) -> Vec<Line<'static>> {
        let said = match (&self.typing, self.filtering) {
            (Some((of, _, name)), _) => Some(format!(" rename {of} to: {name}_")),
            (None, true) => Some(format!(" / {}_", self.filter)),
            _ if !self.line.is_empty() => Some(format!(" {}", self.line)),
            _ if !self.filter.is_empty() => Some(format!(" filtered by {}", self.filter)),
            _ => None,
        };
        let mut lines = vec![Line::default()];
        lines.extend(said.map(Line::from));
        let (key, mark) = looks();
        for pieces in wrapped(self.pairs(), width.saturating_sub(1)) {
            let mut spans = vec![Span::raw(" ")];
            for p in pieces {
                match p {
                    Piece::Key(k) => spans.extend([
                        Span::styled("<", mark),
                        Span::styled(k, key),
                        Span::styled(">", mark),
                    ]),
                    Piece::Text(t) => spans.push(Span::raw(t)),
                    Piece::Bar => spans.push(Span::styled("│", mark)),
                }
            }
            lines.push(Line::from(spans));
        }
        lines
    }

    /// the pane in the middle of a terminal of `rows` by `cols`, `title` on its top border, the cursor kept and hidden
    pub fn paint(&self, title: &str, rows: u16, cols: u16) -> String {
        let width = cols.min(100).saturating_sub(4).max(cols.min(20)).max(1);
        let most = rows.saturating_sub(4).max(rows.min(3)).max(1);
        let inner = usize::from(width.saturating_sub(2));
        let (items, chosen) = self.rows();
        let below = self.below(inner);
        let want = 2 + 1 + items.len() + below.len();
        let height = u16::try_from(want).unwrap_or(u16::MAX).min(most);
        let area = Rect::new((cols - width) / 2, (rows - height) / 2, width, height);
        let mut buf = Buffer::empty(area);
        Clear.render(area, &mut buf);
        let block = Block::bordered().title(Line::from(format!(" {title} ")));
        let inside = block.inner(area);
        block.render(area, &mut buf);
        let [_, list, foot] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Min(1),
            Constraint::Length(u16::try_from(below.len()).unwrap_or(u16::MAX)),
        ])
        .areas(inside);
        let mut state = ListState::default().with_selected(chosen);
        StatefulWidget::render(
            List::new(items.into_iter().map(ListItem::new)).highlight_style(Modifier::REVERSED),
            list,
            &mut buf,
            &mut state,
        );
        Paragraph::new(below).render(foot, &mut buf);
        written(&buf)
    }
}

/// the style of a key at the foot, and of its brackets and the bars between keys: bold in amber and dimmed; with
/// NO_COLOR set, bold and plain
fn looks() -> (Look, Look) {
    let bold = Look::new().add_modifier(Modifier::BOLD);
    if std::env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty()) {
        (bold, Look::new())
    } else {
        (
            bold.fg(Color::Indexed(214)),
            Look::new().fg(Color::Indexed(244)),
        )
    }
}

/// a buffer as the escapes that draw it where it is on the terminal, the cursor kept and hidden
fn written(buf: &Buffer) -> String {
    let a = buf.area;
    let mut out = String::from("\x1b7");
    for y in a.top()..a.bottom() {
        out.push_str(&format!("\x1b[{};{}H", y + 1, a.left() + 1));
        let mut last = None;
        let mut covered = 0;
        for x in a.left()..a.right() {
            if covered > 0 {
                covered -= 1;
                continue;
            }
            let c = &buf[(x, y)];
            let look = (c.fg, c.bg, c.modifier);
            if last != Some(look) {
                out.push_str(&sgr(c.fg, c.bg, c.modifier));
                last = Some(look);
            }
            let s = match c.symbol() {
                "" => " ",
                s => s,
            };
            out.push_str(s);
            covered = s.width().saturating_sub(1);
        }
    }
    out.push_str("\x1b[m\x1b8\x1b[?25l");
    out
}

/// the SGR that sets a cell's colours and attributes, from nothing
fn sgr(fg: Color, bg: Color, m: Modifier) -> String {
    let mut p = vec!["0".to_string()];
    for (bit, n) in [
        (Modifier::BOLD, "1"),
        (Modifier::DIM, "2"),
        (Modifier::ITALIC, "3"),
        (Modifier::UNDERLINED, "4"),
        (Modifier::REVERSED, "7"),
        (Modifier::CROSSED_OUT, "9"),
    ] {
        if m.contains(bit) {
            p.push(n.into());
        }
    }
    for (c, base) in [(fg, 30), (bg, 40)] {
        let named = |n: u8| {
            if n < 8 {
                base + n as u32
            } else {
                base + 60 + n as u32 - 8
            }
        };
        match c {
            Color::Reset => {}
            Color::Indexed(i) => p.push(format!("{};5;{i}", base + 8)),
            Color::Rgb(r, g, b) => p.push(format!("{};2;{r};{g};{b}", base + 8)),
            Color::Black => p.push(named(0).to_string()),
            Color::Red => p.push(named(1).to_string()),
            Color::Green => p.push(named(2).to_string()),
            Color::Yellow => p.push(named(3).to_string()),
            Color::Blue => p.push(named(4).to_string()),
            Color::Magenta => p.push(named(5).to_string()),
            Color::Cyan => p.push(named(6).to_string()),
            Color::Gray => p.push(named(7).to_string()),
            Color::DarkGray => p.push(named(8).to_string()),
            Color::LightRed => p.push(named(9).to_string()),
            Color::LightGreen => p.push(named(10).to_string()),
            Color::LightYellow => p.push(named(11).to_string()),
            Color::LightBlue => p.push(named(12).to_string()),
            Color::LightMagenta => p.push(named(13).to_string()),
            Color::LightCyan => p.push(named(14).to_string()),
            Color::White => p.push(named(15).to_string()),
        }
    }
    format!("\x1b[{}m", p.join(";"))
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

    const TITLE: &str = "ramen on stone · 80x24";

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
    fn the_pane_opens_on_the_session_this_client_is_on() {
        let m = menu(&["kugel", "ramen", "taco"], 1);
        assert_eq!(m.chosen(), 1);
    }

    #[test]
    fn arrows_and_j_k_move_within_the_sessions_and_enter_joins() {
        let mut m = menu(&["kugel", "ramen", "taco"], 0);
        assert_eq!(m.feed(b"\x1b[B\x1bOBj"), []);
        assert_eq!(m.chosen(), 2, "stops at the last");
        assert_eq!(m.feed(b"k\r"), [Choice::Join(1)]);
        assert_eq!(
            m.feed(b"\x1b[A\x1b[A\x1b[A\r"),
            [Choice::Back],
            "enter on this client's own session only closes the pane"
        );
    }

    #[test]
    fn escape_q_ctrl_c_ctrl_backtick_and_the_kitty_keyboards_escape_close_the_pane() {
        for keys in [
            &b"\x1b"[..],
            b"q",
            b"\x03",
            b"\x1b[27u",
            b"\x1b[99;5u",
            b"\x1b[96;5u",
        ] {
            assert_eq!(menu(&["kugel"], 0).feed(keys), [Choice::Back], "{keys:?}");
        }
    }

    #[test]
    fn a_session_is_closed_only_on_c_pressed_twice_on_it() {
        let mut m = menu(&["kugel", "ramen"], 0);
        assert_eq!(m.feed(b"c"), []);
        assert!(m.line.contains("kugel"));
        assert_eq!(m.feed(b"c"), [Choice::Close(0)]);
        assert_eq!(m.feed(b"cjc"), [], "moving away forgets the first c");
        assert!(m.line.contains("ramen"));
        assert_eq!(m.feed(b"k"), []);
        assert!(m.line.is_empty(), "and its line");
    }

    #[test]
    fn the_other_keys_are_their_choices() {
        let mut m = menu(&["kugel", "ramen"], 0);
        assert_eq!(
            m.feed(b"jnsl"),
            [Choice::New(1), Choice::Solo, Choice::Leave]
        );
        assert_eq!(m.feed(b"[]"), [Choice::Prompt(true), Choice::Prompt(false)]);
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
        let rows = shown(24, 80, &m.paint(TITLE, 24, 80));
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
            [Choice::Back],
            "esc leaves the name, not the pane"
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
            [Choice::Back],
            "ctrl-c closes the pane"
        );
    }

    #[test]
    fn a_name_being_typed_outlives_a_list_without_its_session() {
        let mut m = menu(&["kugel", "ramen"], 0);
        m.feed(b"jrok");
        m.fill(vec![item("kugel", true)]);
        assert!(m.typing(), "ramen's host missed a listing");
        let rows = shown(24, 80, &m.paint(TITLE, 24, 80));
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
    fn a_refill_keeps_a_pending_c_on_the_same_session_and_drops_it_when_gone() {
        let mut m = menu(&["kugel", "ramen"], 0);
        m.feed(b"c");
        m.fill(vec![item("taco", false), item("kugel", true)]);
        assert_eq!(m.feed(b"c"), [Choice::Close(1)]);
        m.feed(b"c");
        m.fill(vec![item("taco", false)]);
        assert_eq!(m.feed(b"c"), [], "a first c again, on taco");
    }

    #[test]
    fn a_refill_keeps_the_session_chosen_where_it_moved() {
        let mut m = menu(&["kugel", "ramen", "taco"], 0);
        m.feed(b"jj");
        m.fill(vec![item("taco", false), item("kugel", true)]);
        assert_eq!(m.chosen(), 0);
    }

    #[test]
    fn the_pane_is_drawn_in_the_middle_over_the_session_and_fits_any_terminal() {
        let m = menu(&["kugel", "ramen"], 1);
        let rows = shown(24, 80, &m.paint(TITLE, 24, 80));
        assert_eq!(
            rows[0], "session text",
            "outside the pane the session shows"
        );
        let top = rows
            .iter()
            .position(|r| r.contains("┌ ramen on stone · 80x24 "))
            .unwrap();
        assert!(rows[top + 2].contains("kugel") && rows[top + 3].contains("* ramen"));
        let foot: String = rows
            .iter()
            .map(|r| r.trim_matches(|c| c == '│' || c == ' '))
            .collect::<Vec<_>>()
            .join(" │ ");
        for pair in [
            "<enter> join",
            "<n> join new",
            "<l> leave",
            "<s> solo",
            "<r> rename",
            "<c> close",
            "</> filter",
            "<[ ]> prompts",
            "<esc> back",
        ] {
            assert!(foot.contains(pair), "{pair}: {rows:#?}");
        }
        let narrow = shown(24, 40, &m.paint(TITLE, 24, 40));
        assert!(
            narrow.iter().any(|r| r.contains("<esc> back")),
            "the keys wrap: {narrow:#?}"
        );
        for (r, c) in [(5, 10), (3, 20), (1, 1), (50, 300)] {
            for row in shown(r, c, &m.paint(TITLE, r, c)) {
                assert!(row.chars().count() <= c as usize);
            }
        }
    }

    #[test]
    fn the_chosen_session_stays_in_a_pane_too_short_for_all_of_them() {
        let names: Vec<String> = (0..30).map(|i| format!("s{i}")).collect();
        let mut m = menu(&names.iter().map(String::as_str).collect::<Vec<_>>(), 0);
        m.feed(&[b'j'; 25]);
        let rows = shown(12, 80, &m.paint(TITLE, 12, 80));
        assert!(rows.iter().any(|r| r.contains(" s25 ")), "{rows:#?}");
    }

    #[test]
    fn a_backtick_sends_ctrl_backtick_on_and_its_repeat_or_release_is_nothing() {
        let mut m = menu(&["kugel"], 0);
        assert_eq!(m.feed(b"`"), [Choice::Pass]);
        assert_eq!(m.feed(b"\x1b[96;5:2u\x1b[96;5:3u"), []);
    }

    #[test]
    fn slash_filters_the_sessions_by_name_or_host_and_esc_clears_it() {
        let mut m = menu(&["kugel", "ramen", "taco"], 0);
        assert_eq!(m.feed(b"/RA"), [], "every key is the filter's");
        assert_eq!(m.chosen(), 1, "the chosen one moves to what is shown");
        let rows = shown(24, 80, &m.paint(TITLE, 24, 80));
        assert!(rows.iter().any(|r| r.contains("/ RA_")), "{rows:#?}");
        assert!(
            !rows
                .iter()
                .any(|r| r.contains("kugel") || r.contains("taco")),
            "{rows:#?}"
        );
        assert_eq!(
            m.feed(b"\r\r"),
            [Choice::Join(1)],
            "enter keeps the filter, then joins"
        );
        let rows = shown(24, 80, &m.paint(TITLE, 24, 80));
        assert!(
            rows.iter().any(|r| r.contains("filtered by RA")),
            "{rows:#?}"
        );
        assert_eq!(m.feed(b"jk"), [], "moving stays within what is shown");
        assert_eq!(m.chosen(), 1);
        assert_eq!(m.feed(b"\x1b"), [], "esc clears the filter first");
        assert_eq!(m.feed(b"j\x1b"), [Choice::Back]);
        assert_eq!(m.chosen(), 2);
        let mut m = menu(&["kugel"], 0);
        m.feed(b"/zz");
        let rows = shown(24, 80, &m.paint(TITLE, 24, 80));
        assert!(
            rows.iter().any(|r| r.contains("no session matches")),
            "{rows:#?}"
        );
        assert_eq!(m.feed(b"\rnrx\r"), [], "nothing to act on");
        let mut m = menu(&["kugel", "stone"], 0);
        m.items[1].host = "glass".into();
        m.feed(b"/glass\r");
        assert_eq!(m.chosen(), 1, "a host matches too");
    }

    #[test]
    fn the_pane_draws_keys_bold_and_the_chosen_session_reversed() {
        let m = menu(&["kugel", "ramen"], 1);
        let mut t = vt100::Parser::new(nz(24), nz(80), 0);
        t.process(m.paint(TITLE, 24, 80).as_bytes());
        let s = t.screen();
        let rows: Vec<String> = s.rows(0, 80).collect();
        let (r, _) = rows
            .iter()
            .enumerate()
            .find(|(_, r)| r.contains("* ramen"))
            .unwrap();
        let col = |row: &str, text: &str| row[..row.find(text).unwrap()].chars().count() as u16;
        let c = col(&rows[r], "* ramen");
        assert!(s.cell(r as u16, c).unwrap().inverse());
        let (f, _) = rows
            .iter()
            .enumerate()
            .find(|(_, r)| r.contains("<l> leave"))
            .unwrap();
        let d = col(&rows[f], "<l>") + 1;
        assert!(s.cell(f as u16, d).unwrap().bold());
        assert!(!s.cell(f as u16, d - 1).unwrap().bold());
        assert!(s.hide_cursor(), "the cursor is hidden under the pane");
    }

    #[test]
    fn notes_are_on_the_bottom_rows_and_the_cursor_is_kept() {
        let text = |t: &str| vec![Piece::Text(t.into())];
        let rows = shown(10, 40, &note(&[text("one"), text("two")], 10, 40));
        assert_eq!((rows[8].trim(), rows[9].trim()), ("one", "two"));
        // a key is a key whatever its character, and text is text whatever it holds
        let mut t = vt100::Parser::new(nz(10), nz(40), 0);
        t.process(b"\x1b[3;5H");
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
        assert_eq!(t.screen().cursor_position(), (2, 4));
        for c in [1, 7, 12, 30] {
            assert!(
                shown(10, c, &note(&[text("a long line of text")], 10, c))[9]
                    .chars()
                    .count()
                    <= c as usize
            );
        }
    }
}
