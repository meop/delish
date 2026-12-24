//! How the window looks: a theme for it and its terminals, light, dark or as the system is, the terminals' font and
//! size, and the side panel's side. They are settings, in `~/.delish/gui`, which the menu writes and anything else
//! may: the window takes an edit to the file as it comes.

use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use gpui_kit::component::{Theme, ThemeMode};
use gpui_kit::*;

use crate::log::log;

/// a theme: the window's colors and the terminal's sixteen
#[derive(Debug, PartialEq, Eq)]
pub struct Palette {
    pub name: &'static str,
    pub dark: bool,
    /// the terminal's background, and the layout's
    pub bg: u32,
    /// the list, the tab bars
    pub panel: u32,
    /// a shown tab, a focused pane's header, the chosen row
    pub raised: u32,
    pub hover: u32,
    /// dividers and borders
    pub line: u32,
    pub fg: u32,
    pub dim: u32,
    /// a divider under the pointer, where a drop goes, a host
    pub accent: u32,
    pub heading: u32,
    /// a session in the layout
    pub good: u32,
    pub bad: u32,
    /// a hidden tab that wrote
    pub stirred: u32,
    pub ansi: [u32; 16],
}

pub const THEMES: &[Palette] = &[
    Palette {
        name: "Tokyo Night",
        dark: true,
        bg: 0x1a1b26,
        panel: 0x16161e,
        raised: 0x292e42,
        hover: 0x232433,
        line: 0x292e42,
        fg: 0xc0caf5,
        dim: 0x565f89,
        accent: 0x7aa2f7,
        heading: 0xbb9af7,
        good: 0x9ece6a,
        bad: 0xf7768e,
        stirred: 0xff9e64,
        ansi: [
            0x15161e, 0xf7768e, 0x9ece6a, 0xe0af68, 0x7aa2f7, 0xbb9af7, 0x7dcfff, 0xa9b1d6,
            0x414868, 0xff899d, 0x9fe044, 0xfaba4a, 0x8db0ff, 0xc7a9ff, 0xa4daff, 0xc0caf5,
        ],
    },
    Palette {
        name: "Tokyo Night Day",
        dark: false,
        bg: 0xe1e2e7,
        panel: 0xd0d5e3,
        raised: 0xc4c8da,
        hover: 0xc8cddc,
        line: 0xb7c1e3,
        fg: 0x3760bf,
        dim: 0x848cb5,
        accent: 0x2e7de9,
        heading: 0x9854f1,
        good: 0x587539,
        bad: 0xf52a65,
        stirred: 0xb15c00,
        ansi: [
            0xe9e9ed, 0xf52a65, 0x587539, 0x8c6c3e, 0x2e7de9, 0x9854f1, 0x007197, 0x6172b0,
            0xa1a6c5, 0xff4774, 0x5c8524, 0xa27629, 0x358aff, 0xa463ff, 0x007ea8, 0x3760bf,
        ],
    },
    Palette {
        name: "Tokyo Night Moon",
        dark: true,
        bg: 0x222436,
        panel: 0x1e2030,
        raised: 0x2f334d,
        hover: 0x2a2d43,
        line: 0x2f334d,
        fg: 0xc8d3f5,
        dim: 0x636da6,
        accent: 0x82aaff,
        heading: 0xc099ff,
        good: 0xc3e88d,
        bad: 0xff757f,
        stirred: 0xff966c,
        ansi: [
            0x1b1d2b, 0xff757f, 0xc3e88d, 0xffc777, 0x82aaff, 0xc099ff, 0x86e1fc, 0x828bb8,
            0x444a73, 0xff8d94, 0xc7fb6d, 0xffd8ab, 0x9ab8ff, 0xcaabff, 0xb2ebff, 0xc8d3f5,
        ],
    },
    Palette {
        name: "Tokyo Night Storm",
        dark: true,
        bg: 0x24283b,
        panel: 0x1f2335,
        raised: 0x292e42,
        hover: 0x2a2f45,
        line: 0x292e42,
        fg: 0xc0caf5,
        dim: 0x565f89,
        accent: 0x7aa2f7,
        heading: 0xbb9af7,
        good: 0x9ece6a,
        bad: 0xf7768e,
        stirred: 0xff9e64,
        ansi: [
            0x1d202f, 0xf7768e, 0x9ece6a, 0xe0af68, 0x7aa2f7, 0xbb9af7, 0x7dcfff, 0xa9b1d6,
            0x414868, 0xff899d, 0x9fe044, 0xfaba4a, 0x8db0ff, 0xc7a9ff, 0xa4daff, 0xc0caf5,
        ],
    },
];

/// the sizes the font is offered in, in points
pub const SIZES: std::ops::RangeInclusive<u32> = 8..=24;

/// a point in pixels: macOS draws 72 points to the inch as it draws pixels, Windows and Linux 96 pixels to the inch
const POINT: f32 = if cfg!(target_os = "macos") {
    1.
} else {
    96. / 72.
};

/// the families tried, in order, when none is chosen or the chosen one is not on this machine
const FONTS: &[&str] = &[
    "Hack Nerd Font Mono",
    "JetBrainsMono Nerd Font Mono",
    "JetBrains Mono",
    "Cascadia Mono",
    "SF Mono",
    "Menlo",
    "Adwaita Mono",
    "DejaVu Sans Mono",
    "Consolas",
];

/// which theme is drawn: the light one, the dark one, or whichever the system is in
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Appearance {
    #[default]
    System,
    Light,
    Dark,
}

impl Appearance {
    pub const ALL: [(Appearance, &str); 3] = [
        (Appearance::System, "System"),
        (Appearance::Light, "Light"),
        (Appearance::Dark, "Dark"),
    ];

    fn word(self) -> &'static str {
        match self {
            Appearance::System => "system",
            Appearance::Light => "light",
            Appearance::Dark => "dark",
        }
    }
}

/// which side of the window the side panel is on
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Side {
    #[default]
    Left,
    Right,
}

/// the look as chosen, the settings in `~/.delish/gui`
#[derive(Clone, Debug, PartialEq)]
pub struct Look {
    pub appearance: Appearance,
    /// the themes drawn in dark and in light, each an index in `THEMES`
    pub dark: usize,
    pub light: usize,
    /// the family chosen, which may not be on this machine
    pub font: Option<String>,
    /// in points
    pub size: u32,
    pub side: Side,
    /// the family drawn: the chosen one if this machine has it, else the first of `FONTS` it has
    pub family: SharedString,
}

impl Global for Look {}

impl Default for Look {
    fn default() -> Self {
        Look {
            appearance: Appearance::System,
            dark: 0,
            light: 1,
            font: None,
            size: if cfg!(target_os = "macos") { 14 } else { 10 },
            side: Side::Left,
            family: "monospace".into(),
        }
    }
}

impl Look {
    /// the font's size in the window's pixels
    pub fn px(&self) -> f32 {
        (self.size as f32 * POINT).round()
    }

    /// the same settings, whatever family each machine draws them in
    fn same(&self, other: &Look) -> bool {
        Look {
            family: other.family.clone(),
            ..self.clone()
        } == *other
    }

    /// the theme drawn, the system being dark or not
    pub fn theme(&self, system_dark: bool) -> usize {
        match self.appearance {
            Appearance::Dark => self.dark,
            Appearance::Light => self.light,
            Appearance::System if system_dark => self.dark,
            Appearance::System => self.light,
        }
    }

    /// a theme chosen: drawn in its own appearance, or the system's when it follows the system
    pub fn choose(&mut self, theme: usize) {
        let dark = THEMES[theme].dark;
        if dark {
            self.dark = theme;
        } else {
            self.light = theme;
        }
        if self.appearance != Appearance::System {
            self.appearance = if dark {
                Appearance::Dark
            } else {
                Appearance::Light
            };
        }
    }
}

/// whether the system draws its windows dark
#[derive(Clone, Copy, Default)]
pub struct SystemDark(pub bool);

impl Global for SystemDark {}

/// the monospaced families on this machine, found once the window is up
#[derive(Default)]
pub struct Fonts(pub Vec<String>);

impl Global for Fonts {}

fn theme_named(name: &str) -> Option<usize> {
    THEMES.iter().position(|t| t.name == name)
}

/// `key value` lines; a line that is not one, or a value out of bounds, is let go
pub fn parse(text: &str) -> Look {
    let mut l = Look::default();
    for (k, v) in lines(text) {
        match k {
            "appearance" => {
                if let Some((a, _)) = Appearance::ALL.iter().find(|(a, _)| a.word() == v) {
                    l.appearance = *a;
                }
            }
            "dark" => {
                if let Some(i) = theme_named(v).filter(|&i| THEMES[i].dark) {
                    l.dark = i;
                }
            }
            "light" => {
                if let Some(i) = theme_named(v).filter(|&i| !THEMES[i].dark) {
                    l.light = i;
                }
            }
            "font" if !v.is_empty() => l.font = Some(v.to_string()),
            "size" => {
                if let Ok(s) = v.parse::<u32>()
                    && SIZES.contains(&s)
                {
                    l.size = s;
                }
            }
            "side" => match v {
                "left" => l.side = Side::Left,
                "right" => l.side = Side::Right,
                _ => {}
            },
            _ => {}
        }
    }
    l
}

fn lines(text: &str) -> impl Iterator<Item = (&str, &str)> {
    text.lines()
        .filter_map(|line| line.trim().split_once(' '))
        .map(|(k, v)| (k, v.trim()))
}

pub fn shown(l: &Look) -> String {
    let mut out = format!(
        "appearance {}\ndark {}\nlight {}\n",
        l.appearance.word(),
        THEMES[l.dark].name,
        THEMES[l.light].name
    );
    if let Some(f) = &l.font {
        out.push_str(&format!("font {f}\n"));
    }
    out.push_str(&format!("size {}\n", l.size));
    if l.side == Side::Right {
        out.push_str("side right\n");
    }
    out
}

/// what the window keeps of itself between runs, in `~/.delish/gui-state`, apart from the settings so that moving
/// the window never rewrites them
#[derive(Clone, Debug, Default, PartialEq)]
pub struct State {
    /// the side panel's width as last dragged
    pub width: Option<f32>,
    /// the window's place and size when it is not maximized: x, y, width, height
    pub window: Option<[f32; 4]>,
    pub maximized: bool,
}

/// the side panel's width when none is kept
pub const WIDTH: f32 = 320.;

pub fn parse_state(text: &str) -> State {
    let mut st = State::default();
    for (k, v) in lines(text) {
        match k {
            "width" => {
                st.width = v
                    .parse::<f32>()
                    .ok()
                    .filter(|w| (crate::side::WIDTH.0..=crate::side::WIDTH.1).contains(w))
            }
            "window" => {
                let n: Vec<f32> = v.split(' ').filter_map(|n| n.parse().ok()).collect();
                if let [x, y, w, h] = n[..]
                    && w >= 200.
                    && h >= 150.
                {
                    st.window = Some([x, y, w, h]);
                }
            }
            "maximized" => st.maximized = v == "yes",
            _ => {}
        }
    }
    st
}

pub fn shown_state(st: &State) -> String {
    let mut out = String::new();
    if let Some(w) = st.width {
        out.push_str(&format!("width {}\n", w.round()));
    }
    if let Some([x, y, w, h]) = st.window {
        out.push_str(&format!(
            "window {} {} {} {}\n",
            x.round(),
            y.round(),
            w.round(),
            h.round()
        ));
    }
    if st.maximized {
        out.push_str("maximized yes\n");
    }
    out
}

fn path() -> PathBuf {
    delish::sock::dir().join("gui")
}

fn state_path() -> PathBuf {
    delish::sock::dir().join("gui-state")
}

/// what the window kept of itself last
pub fn kept() -> State {
    std::fs::read_to_string(state_path())
        .map(|t| parse_state(&t))
        .unwrap_or_default()
}

/// what the window keeps of itself changed, and written when it differs
pub fn keep(f: impl FnOnce(&mut State)) {
    let was = kept();
    let mut st = was.clone();
    f(&mut st);
    if st == was {
        return;
    }
    let kept = std::fs::create_dir_all(delish::sock::dir())
        .and_then(|_| std::fs::write(state_path(), shown_state(&st)));
    if let Err(e) = kept {
        log(&format!("the window's place is not kept: {e}"));
    }
}

/// the family drawn, of those this machine has
pub fn family(chosen: Option<&str>, have: &[String]) -> SharedString {
    chosen
        .into_iter()
        .chain(FONTS.iter().copied())
        .find(|f| have.iter().any(|n| n == f))
        .unwrap_or("monospace")
        .to_string()
        .into()
}

fn modified() -> Option<SystemTime> {
    std::fs::metadata(path()).and_then(|m| m.modified()).ok()
}

/// the look kept, its family found among this machine's, and the window's components made to match it; the
/// settings read again whenever their file changes
pub fn start(cx: &mut App) {
    let mut l = std::fs::read_to_string(path())
        .map(|t| parse(&t))
        .unwrap_or_default();
    l.family = family(l.font.as_deref(), &cx.text_system().all_font_names());
    cx.set_global(l);
    cx.set_global(Fonts::default());
    themed(cx);
    let ts = cx.text_system().clone();
    let found = cx
        .background_executor()
        .spawn(async move { monospaced(&ts) });
    cx.spawn(async move |cx: &mut AsyncApp| {
        let found = found.await;
        cx.update(|cx| cx.set_global(Fonts(found)));
    })
    .detach();
    cx.spawn(async move |cx: &mut AsyncApp| {
        let mut seen = modified();
        loop {
            cx.background_executor().timer(Duration::from_secs(2)).await;
            let now = modified();
            if now == seen {
                continue;
            }
            seen = now;
            let Ok(text) = std::fs::read_to_string(path()) else {
                continue;
            };
            cx.update(|cx| apply(cx, parse(&text)));
        }
    })
    .detach();
}

pub fn get(cx: &App) -> &Look {
    cx.global::<Look>()
}

fn drawn(cx: &App) -> usize {
    let dark = cx.try_global::<SystemDark>().is_some_and(|d| d.0);
    get(cx).theme(dark)
}

pub fn palette(cx: &App) -> &'static Palette {
    &THEMES[drawn(cx)]
}

/// the system's appearance, as a window has it; one following it is themed again when it changes
pub fn system(a: WindowAppearance, cx: &mut App) {
    let dark = matches!(a, WindowAppearance::Dark | WindowAppearance::VibrantDark);
    if cx.try_global::<SystemDark>().is_some_and(|d| d.0 == dark) {
        return;
    }
    let was = drawn(cx);
    cx.set_global(SystemDark(dark));
    if drawn(cx) != was {
        themed(cx);
        cx.refresh_windows();
    }
}

/// a setting changed, kept, and every window drawn again with it
pub fn set(cx: &mut App, f: impl FnOnce(&mut Look)) {
    let mut l = get(cx).clone();
    f(&mut l);
    if l.same(get(cx)) {
        return;
    }
    if let Err(e) =
        std::fs::create_dir_all(delish::sock::dir()).and_then(|_| std::fs::write(path(), shown(&l)))
    {
        log(&format!("the settings are not kept: {e}"));
    }
    apply(cx, l);
}

/// settings drawn with, unless they are those drawn already
fn apply(cx: &mut App, mut l: Look) {
    if l.same(get(cx)) {
        return;
    }
    l.family = family(l.font.as_deref(), &cx.text_system().all_font_names());
    let was = drawn(cx);
    cx.set_global(l);
    if drawn(cx) != was {
        themed(cx);
    }
    cx.refresh_windows();
}

pub fn hsla(c: u32) -> Hsla {
    rgb(c).into()
}

/// the components' theme made the palette's
fn themed(cx: &mut App) {
    let p = palette(cx);
    Theme::change(
        if p.dark {
            ThemeMode::Dark
        } else {
            ThemeMode::Light
        },
        None,
        cx,
    );
    Theme::update(cx, |t| {
        t.background = hsla(p.bg);
        t.foreground = hsla(p.fg);
        t.popover = hsla(p.panel);
        t.popover_foreground = hsla(p.fg);
        t.border = hsla(p.line);
        t.input = hsla(p.line);
        t.accent = hsla(p.raised);
        t.accent_foreground = hsla(p.fg);
        t.muted = hsla(p.panel);
        t.muted_foreground = hsla(p.dim);
        t.primary = hsla(p.accent);
        t.primary_hover = hsla(p.accent);
        t.primary_active = hsla(p.accent);
        t.primary_foreground = hsla(p.bg);
        t.secondary = hsla(p.raised);
        t.secondary_hover = hsla(p.hover);
        t.secondary_foreground = hsla(p.fg);
        t.danger = hsla(p.bad);
        t.danger_foreground = hsla(p.bg);
        t.ring = hsla(p.accent);
        t.caret = hsla(p.fg);
        t.selection = hsla(p.accent).opacity(0.3);
        t.overlay = hsla(p.bg).opacity(0.6);
    });
}

/// the families whose narrowest and widest letters are as wide
fn monospaced(ts: &TextSystem) -> Vec<String> {
    let size = px(16.);
    let mut out: Vec<String> = ts
        .all_font_names()
        .into_iter()
        .filter(|name| !name.starts_with('.'))
        .filter(|name| {
            let id = ts.resolve_font(&font(name.clone()));
            let wide = |c| ts.advance(id, size, c).map(|s| s.width).ok();
            matches!((wide('i'), wide('M')), (Some(i), Some(m)) if i > px(0.) && i == m)
        })
        .collect();
    out.sort();
    out.dedup();
    out
}

#[cfg(test)]
mod tests {
    use super::{
        Appearance, Look, Side, State, THEMES, family, parse, parse_state, shown, shown_state,
    };

    #[test]
    fn the_settings_kept_are_read_back_and_what_is_out_of_bounds_let_go() {
        let l = Look {
            appearance: Appearance::Dark,
            dark: 2,
            light: 1,
            font: Some("Hack Nerd Font Mono".into()),
            size: 16,
            side: Side::Right,
            ..Look::default()
        };
        assert_eq!(parse(&shown(&l)), l);
        let odd =
            parse("appearance dim\ndark Paisley\nsize 99\nfont \nnonsense\nwidth 300\nside up\n");
        assert_eq!(odd, Look::default());
        let crossed = parse("dark Tokyo Night Day\nlight Tokyo Night Moon\n");
        assert_eq!(
            (crossed.dark, crossed.light),
            (0, 1),
            "a light theme is never the dark one"
        );
    }

    #[test]
    fn the_theme_drawn_is_the_appearances_or_the_systems() {
        let mut l = Look {
            dark: 3,
            light: 1,
            ..Look::default()
        };
        assert_eq!(l.theme(true), 3);
        assert_eq!(l.theme(false), 1, "the system is light");
        l.appearance = Appearance::Light;
        assert_eq!(l.theme(true), 1);
        l.appearance = Appearance::Dark;
        assert_eq!(l.theme(false), 3);
    }

    #[test]
    fn a_theme_chosen_takes_its_appearances_place_and_switches_to_it_unless_following_the_system() {
        let mut l = Look::default();
        l.choose(2);
        assert_eq!((l.dark, l.appearance), (2, Appearance::System));
        l.appearance = Appearance::Dark;
        l.choose(1);
        assert_eq!((l.light, l.dark, l.appearance), (1, 2, Appearance::Light));
    }

    #[test]
    fn the_windows_state_is_kept_apart_and_only_within_bounds() {
        let st = State {
            width: Some(300.),
            window: Some([-40., 20., 1200., 760.]),
            maximized: true,
        };
        assert_eq!(parse_state(&shown_state(&st)), st);
        assert_eq!(parse_state("width 5\nwindow 1 2 3 4\n"), State::default());
        assert_eq!(
            parse_state("theme Tokyo Night\nwindow 1 2\n"),
            State::default()
        );
    }

    #[test]
    fn a_size_is_in_points_as_other_terminals_take_it() {
        let l = Look {
            size: 12,
            ..Look::default()
        };
        let want = if cfg!(target_os = "macos") { 12. } else { 16. };
        assert_eq!(l.px(), want);
    }

    #[test]
    fn the_themes_are_tokyo_night_and_its_day_moon_and_storm_in_that_order() {
        let names: Vec<_> = THEMES.iter().map(|t| t.name).collect();
        assert_eq!(
            names,
            [
                "Tokyo Night",
                "Tokyo Night Day",
                "Tokyo Night Moon",
                "Tokyo Night Storm"
            ]
        );
        let l = Look::default();
        assert!(THEMES[l.dark].dark && !THEMES[l.light].dark);
    }

    #[test]
    fn the_family_drawn_is_the_chosen_one_if_here_else_the_first_known_here() {
        let have = vec!["Menlo".to_string(), "Iosevka Term".to_string()];
        assert_eq!(family(Some("Iosevka Term"), &have), "Iosevka Term");
        assert_eq!(family(Some("Gone Mono"), &have), "Menlo");
        assert_eq!(family(None, &[]), "monospace");
    }

    #[test]
    fn every_theme_is_named_once() {
        let mut names: Vec<_> = THEMES.iter().map(|t| t.name).collect();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), THEMES.len());
    }
}
