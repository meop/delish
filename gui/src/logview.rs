//! The log in a window over the app: `delish-gui.log`, its rotated part first, searched as it is typed.

use std::rc::Rc;

use gpui_kit::component::WindowExt as _;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::*;
use jiff::tz::TimeZone;

use crate::look;

/// the most lines drawn: the last of those found
const SHOWN: usize = 1000;

/// a line of the log: its time, local, and what it says
#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    pub when: String,
    pub what: String,
}

/// the log's lines, oldest first
fn read() -> Vec<Line> {
    let path = crate::log::path();
    let mut bytes = std::fs::read(path.with_extension("log.1")).unwrap_or_default();
    bytes.extend(std::fs::read(&path).unwrap_or_default());
    // a stray byte that is no UTF-8 costs its line, never the file
    let text = String::from_utf8_lossy(&bytes);
    lines(&text, &TimeZone::system())
}

/// each line's seconds since the epoch as a time in `tz`; a line with none is kept whole
fn lines(text: &str, tz: &TimeZone) -> Vec<Line> {
    text.lines()
        .filter(|l| !l.is_empty())
        .map(|l| {
            let when = l.split_once(' ').and_then(|(secs, what)| {
                let t = jiff::Timestamp::from_second(secs.parse().ok()?).ok()?;
                let when = tz.to_datetime(t).strftime("%Y-%m-%d %H:%M:%S");
                Some((when.to_string(), what))
            });
            match when {
                Some((when, what)) => Line {
                    when,
                    what: what.to_string(),
                },
                None => Line {
                    when: String::new(),
                    what: l.to_string(),
                },
            }
        })
        .collect()
}

/// the lines holding every word of `query`, case let go, the last `SHOWN` of them
fn found(lines: &[Line], query: &str) -> Vec<usize> {
    let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    let all: Vec<usize> = lines
        .iter()
        .enumerate()
        .filter(|(_, l)| {
            let text = format!("{} {}", l.when, l.what).to_lowercase();
            words.iter().all(|w| text.contains(w))
        })
        .map(|(i, _)| i)
        .collect();
    all[all.len().saturating_sub(SHOWN)..].to_vec()
}

pub struct LogView {
    lines: Rc<Vec<Line>>,
    shown: Vec<usize>,
    search: Entity<InputState>,
    scroll: ScrollHandle,
}

impl LogView {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search"));
        cx.subscribe(&search, |v, s, e: &InputEvent, cx| {
            if matches!(e, InputEvent::Change) {
                v.shown = found(&v.lines, &s.read(cx).value());
                v.scroll.scroll_to_bottom();
                cx.notify();
            }
        })
        .detach();
        let lines = Rc::new(read());
        let scroll = ScrollHandle::new();
        scroll.scroll_to_bottom();
        LogView {
            shown: found(&lines, ""),
            lines,
            search,
            scroll,
        }
    }
}

impl Render for LogView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = look::palette(cx);
        let family = look::get(cx).family.clone();
        let height = window.viewport_size().height * 0.6;
        let rows = self.shown.iter().map(|&i| {
            let l = &self.lines[i];
            div()
                .flex()
                .gap_3()
                .child(
                    div()
                        .flex_none()
                        .text_color(rgb(p.dim))
                        .child(l.when.clone()),
                )
                .child(div().flex_1().min_w_0().child(l.what.clone()))
        });
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(Input::new(&self.search))
            .child(
                div()
                    .id("log-lines")
                    .h(height)
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .font_family(family)
                    .text_sm()
                    .children(rows),
            )
    }
}

/// the log, centered over the window
pub fn open(window: &mut Window, cx: &mut App) {
    let view = cx.new(|cx| LogView::new(window, cx));
    let search = view.read(cx).search.clone();
    search.update(cx, |s, cx| s.focus(window, cx));
    let width = (window.viewport_size().width * 0.8).min(px(1100.));
    window.open_dialog(cx, move |dialog, _, _| {
        dialog
            .title(div().w_full().text_center().child("Log"))
            .w(width)
            .overlay_closable(true)
            .child(view.clone())
    });
}

#[cfg(test)]
mod tests {
    use super::{Line, SHOWN, found, lines};
    use jiff::tz::TimeZone;

    #[test]
    fn a_lines_seconds_are_its_local_time_and_one_without_is_kept_whole() {
        let got = lines("0 pid 7 started\n\nno time here\n", &TimeZone::UTC);
        assert_eq!(
            got,
            [
                Line {
                    when: "1970-01-01 00:00:00".into(),
                    what: "pid 7 started".into()
                },
                Line {
                    when: String::new(),
                    what: "no time here".into()
                },
            ]
        );
    }

    #[test]
    fn a_search_finds_the_lines_with_every_word_in_any_case_the_last_ones_kept() {
        let ls = lines(
            "1 pid 1 joined gumbo\n2 pid 2 lost gumbo\n3 pid 3 joined okra\n",
            &TimeZone::UTC,
        );
        assert_eq!(found(&ls, ""), [0, 1, 2]);
        assert_eq!(found(&ls, "GUMBO joined"), [0]);
        assert_eq!(found(&ls, "1970-01-01 00:00:03"), [2]);
        let many = lines(&"5 a\n".repeat(SHOWN + 5), &TimeZone::UTC);
        let shown = found(&many, "a");
        assert_eq!((shown.len(), shown[0]), (SHOWN, 5));
    }
}
