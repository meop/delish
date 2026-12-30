//! The log in a window over the app: this machine's `delish-gui.log` and `delishd.log`, which holds every host's layout
//! events, merged by time, each source shown or not, searched as it is typed. The files are read off the main thread.

use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{Sizable as _, WindowExt as _};
use gpui_kit::*;
use jiff::tz::TimeZone;

use crate::look;

/// the most lines drawn: the last of those found
const SHOWN: usize = 1000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Gui,
    Daemon,
}

impl Source {
    const ALL: [(Source, &'static str); 2] =
        [(Source::Gui, "delish-gui"), (Source::Daemon, "delishd")];
}

/// a line of a log: when, as seconds and as local time, what it says, and its text in lower case, for a search
#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    pub source: Source,
    pub at: u64,
    pub when: String,
    pub what: String,
    lower: String,
}

/// both logs' lines, oldest first
fn read() -> Vec<Line> {
    let tz = TimeZone::system();
    let mut all = lines(
        Source::Gui,
        &delish::server::log_lines(&crate::log::path()),
        &tz,
    );
    all.extend(lines(
        Source::Daemon,
        &delish::server::log_lines(&delish::sock::dir().join("delishd.log")),
        &tz,
    ));
    // stable, so the lines of one second keep their order; another host's event is logged as heard, at its own time
    all.sort_by_key(|l| l.at);
    all
}

/// each line's seconds since the epoch as a time in `tz`; a line with none is kept whole, at its line before's
fn lines(source: Source, raw: &[String], tz: &TimeZone) -> Vec<Line> {
    let mut at = 0;
    raw.iter()
        .map(|l| {
            let timed = l.split_once(' ').and_then(|(secs, what)| {
                let s: u64 = secs.parse().ok()?;
                let t = jiff::Timestamp::from_second(i64::try_from(s).ok()?).ok()?;
                let when = tz.to_datetime(t).strftime("%Y-%m-%d %H:%M:%S").to_string();
                Some((s, when, what))
            });
            let (when, what) = match timed {
                Some((s, when, what)) => {
                    at = s;
                    (when, what.to_string())
                }
                None => (String::new(), l.clone()),
            };
            Line {
                source,
                at,
                lower: format!("{when} {what}").to_lowercase(),
                when,
                what,
            }
        })
        .collect()
}

/// the lines of the sources shown holding every word of `query`, case let go, the last `SHOWN` of them
fn found(lines: &[Line], shown: &[Source], query: &str) -> Vec<usize> {
    let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    let all: Vec<usize> = lines
        .iter()
        .enumerate()
        .filter(|(_, l)| shown.contains(&l.source) && words.iter().all(|w| l.lower.contains(w)))
        .map(|(i, _)| i)
        .collect();
    all[all.len().saturating_sub(SHOWN)..].to_vec()
}

pub struct LogView {
    lines: Option<Arc<Vec<Line>>>,
    sources: Vec<Source>,
    found: Rc<Vec<usize>>,
    search: Entity<InputState>,
    scroll: ScrollHandle,
}

impl LogView {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search"));
        cx.subscribe(&search, |v, _, e: &InputEvent, cx| {
            if matches!(e, InputEvent::Change) {
                v.refind(cx);
            }
        })
        .detach();
        cx.spawn(async |this, cx| {
            let lines = cx.background_executor().spawn(async { read() }).await;
            let _ = this.update(cx, |v, cx| {
                v.lines = Some(Arc::new(lines));
                v.refind(cx);
            });
        })
        .detach();
        LogView {
            lines: None,
            sources: Source::ALL.iter().map(|(s, _)| *s).collect(),
            found: Rc::default(),
            search,
            scroll: ScrollHandle::new(),
        }
    }

    fn refind(&mut self, cx: &mut Context<Self>) {
        let Some(lines) = &self.lines else { return };
        let query = self.search.read(cx).value();
        self.found = Rc::new(found(lines, &self.sources, &query));
        self.scroll.scroll_to_bottom();
        cx.notify();
    }
}

impl Render for LogView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = look::palette(cx);
        let family = look::get(cx).family.clone();
        let height = window.viewport_size().height * 0.6;
        let sources: Vec<_> = Source::ALL
            .iter()
            .map(|&(s, label)| {
                Checkbox::new(label)
                    .label(label)
                    .small()
                    .checked(self.sources.contains(&s))
                    .on_click(cx.listener(move |v, _, _, cx| {
                        match v.sources.iter().position(|x| *x == s) {
                            Some(i) => {
                                v.sources.remove(i);
                            }
                            None => v.sources.push(s),
                        }
                        v.refind(cx);
                    }))
            })
            .collect();
        let rows: Vec<_> = self
            .lines
            .iter()
            .flat_map(|lines| {
                self.found.iter().map(|&i| {
                    let l = &lines[i];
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
                })
            })
            .collect();
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .gap_4()
                    .items_center()
                    .child(
                        div()
                            .flex_1()
                            .child(Input::new(&self.search).focus_bordered(false)),
                    )
                    .children(sources),
            )
            .child(
                div()
                    .id("log-lines")
                    .h(height)
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .vertical_scrollbar(&self.scroll)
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
    use super::{Line, SHOWN, Source, found, lines};
    use jiff::tz::TimeZone;

    fn raw(text: &str) -> Vec<String> {
        text.lines().map(str::to_string).collect()
    }

    #[test]
    fn a_lines_seconds_are_its_local_time_and_one_without_is_kept_whole() {
        let got = lines(
            Source::Gui,
            &raw("0 pid 7 started\nno time here"),
            &TimeZone::UTC,
        );
        assert_eq!(
            got.iter()
                .map(|l: &Line| (l.at, l.when.as_str(), l.what.as_str()))
                .collect::<Vec<_>>(),
            [
                (0, "1970-01-01 00:00:00", "pid 7 started"),
                (0, "", "no time here"),
            ]
        );
    }

    #[test]
    fn a_search_finds_the_lines_of_the_sources_shown_with_every_word_in_any_case() {
        let mut ls = lines(
            Source::Gui,
            &raw("1 pid 1 joined gumbo\n2 pid 2 lost gumbo"),
            &TimeZone::UTC,
        );
        ls.extend(lines(
            Source::Daemon,
            &raw("3 metal: layout work: okra@metal joined"),
            &TimeZone::UTC,
        ));
        let both = [Source::Gui, Source::Daemon];
        assert_eq!(found(&ls, &both, ""), [0, 1, 2]);
        assert_eq!(found(&ls, &both, "GUMBO joined"), [0]);
        assert_eq!(found(&ls, &both, "1970-01-01 00:00:03"), [2]);
        assert_eq!(found(&ls, &[Source::Daemon], "joined"), [2]);
        let many = lines(
            Source::Gui,
            &raw(&"5 a\n".repeat(SHOWN + 5)),
            &TimeZone::UTC,
        );
        let shown = found(&many, &both, "a");
        assert_eq!((shown.len(), shown[0]), (SHOWN, 5));
    }
}
