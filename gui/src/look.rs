//! How the window looks: a theme for it and its terminals, light, dark or as the system is, the terminals' font and
//! size, the side panel's side, and whether what the window says pops up as an alert. They are settings, in
//! `~/.delish/gui.toml`, which the menu writes and anything else may: the window takes an edit to the file as it comes.

use std::collections::BTreeMap;

use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use gpui_kit::component::{Theme, ThemeMode};
use gpui_kit::*;

use crate::keys::{self, Keys};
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
        name: "Tokyo Night Night",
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

/// the look as chosen, the settings in `~/.delish/gui.toml`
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
    /// whether what the window says pops up at its top right, besides going on the log
    pub log_alerts: bool,
    /// the keys `[keys]` changes from their defaults, as written there
    pub changed: BTreeMap<String, Vec<String>>,
    /// the keys in force
    pub keys: Keys,
    /// the family drawn: the chosen one if this machine has it, else the first of `FONTS` it has
    pub family: SharedString,
}

impl Global for Look {}

impl Default for Look {
    fn default() -> Self {
        Look {
            appearance: Appearance::System,
            dark: 2,
            light: 0,
            font: None,
            size: if cfg!(target_os = "macos") { 14 } else { 10 },
            side: Side::Left,
            log_alerts: false,
            changed: BTreeMap::new(),
            keys: Keys::new(&BTreeMap::new(), cfg!(target_os = "macos")),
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

/// a TOML table; a key it does not know, or a value of the wrong kind or out of bounds, is let go, as is a file that
/// is no TOML
pub fn parse(text: &str) -> Look {
    let mut l = Look::default();
    let t = table(text);
    let text_of = |k: &str| t.get(k).and_then(|v| v.as_str());
    if let Some((a, _)) =
        text_of("theme").and_then(|v| Appearance::ALL.iter().find(|(a, _)| a.word() == v))
    {
        l.appearance = *a;
    }
    if let Some(i) = text_of("dark").and_then(theme_named) {
        l.dark = i;
    }
    if let Some(i) = text_of("light").and_then(theme_named) {
        l.light = i;
    }
    if let Some(f) = text_of("font").filter(|f| !f.is_empty()) {
        l.font = Some(f.to_string());
    }
    if let Some(s) = t
        .get("size")
        .and_then(|v| v.as_integer())
        .and_then(|s| u32::try_from(s).ok())
        .filter(|s| SIZES.contains(s))
    {
        l.size = s;
    }
    match text_of("side") {
        Some("left") => l.side = Side::Left,
        Some("right") => l.side = Side::Right,
        _ => {}
    }
    if let Some(n) = t.get("log_alerts").and_then(|v| v.as_bool()) {
        l.log_alerts = n;
    }
    l.changed = keys::changed(t.get("keys"));
    l.keys = Keys::new(&l.changed, cfg!(target_os = "macos"));
    l
}

fn table(text: &str) -> toml::Table {
    text.parse().unwrap_or_default()
}

pub fn shown(l: &Look) -> String {
    let side = match l.side {
        Side::Left => "left",
        Side::Right => "right",
    };
    let mut kv: Vec<(&str, toml::Value)> = vec![
        ("theme", l.appearance.word().into()),
        ("dark", THEMES[l.dark].name.into()),
        ("light", THEMES[l.light].name.into()),
    ];
    if let Some(f) = &l.font {
        kv.push(("font", f.as_str().into()));
    }
    kv.push(("size", i64::from(l.size).into()));
    kv.push(("side", side.into()));
    kv.push(("log_alerts", l.log_alerts.into()));
    let mut out = lines_of(kv);
    if !l.changed.is_empty() {
        let keys = l
            .changed
            .iter()
            .map(|(k, v)| {
                let v: toml::Value = match &v[..] {
                    [one] => one.as_str().into(),
                    _ => v
                        .iter()
                        .map(|k| toml::Value::from(k.as_str()))
                        .collect::<Vec<_>>()
                        .into(),
                };
                (k.as_str(), v)
            })
            .collect();
        out.push_str(&format!("\n[keys]\n{}", lines_of(keys)));
    }
    out
}

/// `key = value` lines in the order given, each value quoted as TOML has it
fn lines_of(kv: Vec<(&str, toml::Value)>) -> String {
    kv.into_iter()
        .map(|(k, v)| format!("{k} = {v}\n"))
        .collect()
}

/// what the window keeps of itself between runs, in `~/.delish/gui-state.toml`, apart from the settings so that moving
/// the window never rewrites them
#[derive(Clone, Debug, Default, PartialEq)]
pub struct State {
    /// the side panel's width as last dragged
    pub width: Option<f32>,
    /// the window's place and size when it is not maximized: x, y, width, height
    pub window: Option<[f32; 4]>,
    /// the display the window was on: macOS places a window against the display it opens on
    pub display_uuid: Option<String>,
    pub maximized: bool,
}

/// the side panel's width when none is kept
pub const WIDTH: f32 = 320.;

pub fn parse_state(text: &str) -> State {
    let t = table(text);
    let number = |v: &toml::Value| v.as_float().or_else(|| v.as_integer().map(|i| i as f64));
    let width = t
        .get("width")
        .and_then(number)
        .map(|w| w as f32)
        .filter(|w| (crate::side::WIDTH.0..=crate::side::WIDTH.1).contains(w));
    let window = t
        .get("window")
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .filter_map(number)
                .map(|n| n as f32)
                .collect::<Vec<_>>()
        })
        .and_then(|n| match n[..] {
            [x, y, w, h] if w >= 200. && h >= 150. => Some([x, y, w, h]),
            _ => None,
        });
    let display_uuid = t
        .get("display_uuid")
        .and_then(|v| v.as_str())
        .map(String::from);
    let maximized = t.get("maximized").and_then(|v| v.as_bool()) == Some(true);
    State {
        width,
        window,
        display_uuid,
        maximized,
    }
}

pub fn shown_state(st: &State) -> String {
    let mut kv: Vec<(&str, toml::Value)> = Vec::new();
    if let Some(w) = st.width {
        kv.push(("width", i64::from(w.round() as i32).into()));
    }
    if let Some(win) = st.window {
        let n: Vec<toml::Value> = win
            .iter()
            .map(|n| i64::from(n.round() as i32).into())
            .collect();
        kv.push(("window", n.into()));
    }
    if let Some(d) = &st.display_uuid {
        kv.push(("display_uuid", d.as_str().into()));
    }
    if st.maximized {
        kv.push(("maximized", true.into()));
    }
    lines_of(kv)
}

fn path() -> PathBuf {
    delish::sock::dir().join("gui.toml")
}

fn state_path() -> PathBuf {
    delish::sock::dir().join("gui-state.toml")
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

/// whether the system draws its windows dark, once a window has said
pub fn system_dark(cx: &App) -> Option<bool> {
    cx.try_global::<SystemDark>().map(|d| d.0)
}

/// the system's appearance, as a window has it; one following it is themed again when it changes, and every window is
/// drawn again, for its panes to tell their sessions
pub fn system(a: WindowAppearance, cx: &mut App) {
    let dark = matches!(a, WindowAppearance::Dark | WindowAppearance::VibrantDark);
    if cx.try_global::<SystemDark>().is_some_and(|d| d.0 == dark) {
        return;
    }
    let was = drawn(cx);
    cx.set_global(SystemDark(dark));
    if drawn(cx) != was {
        themed(cx);
    }
    cx.refresh_windows();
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
            log_alerts: true,
            ..Look::default()
        };
        assert_eq!(parse(&shown(&l)), l);
        let odd = parse(
            "theme = \"dim\"\ndark = \"Paisley\"\nsize = 99\nfont = \"\"\nnonsense = 1\nside = \"up\"\nlog_alerts = \"yes\"\n",
        );
        assert_eq!(odd, Look::default());
        assert_eq!(
            parse("size = \"12\"\n"),
            Look::default(),
            "a number as text"
        );
        assert_eq!(parse("theme dark\n"), Look::default(), "no TOML");
        let crossed = parse("dark = \"Tokyo Night Day\"\nlight = \"Tokyo Night Moon\"\n");
        let named = |i: usize| THEMES[i].name;
        assert_eq!(
            (named(crossed.dark), named(crossed.light)),
            ("Tokyo Night Day", "Tokyo Night Moon"),
            "either slot takes any color"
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
    fn the_keys_changed_are_kept_when_the_menu_writes_the_file() {
        let l = parse(
            "size = 12\n\n[keys]\nnew_tab = \"ctrl+alt+n\"\nleave_pane = []\npaste = [\"ctrl+v\", \"shift+insert\"]\n",
        );
        let again = parse(&shown(&l));
        assert_eq!(again.changed, l.changed);
        assert_eq!(again.changed.len(), 3);
        assert!(
            shown(&Look::default()).find("[keys]").is_none(),
            "nothing changed, no table"
        );
    }

    #[test]
    fn the_settings_are_written_as_toml() {
        assert_eq!(
            shown(&Look {
                font: Some("Hack Nerd Font Mono".into()),
                size: 10,
                ..Look::default()
            }),
            "theme = \"system\"\ndark = \"Tokyo Night Night\"\nlight = \"Tokyo Night Day\"\nfont = \"Hack Nerd Font Mono\"\nsize = 10\nside = \"left\"\nlog_alerts = false\n"
        );
    }

    #[test]
    fn the_windows_state_is_kept_apart_and_only_within_bounds() {
        let st = State {
            width: Some(300.),
            window: Some([-40., 20., 1200., 760.]),
            display_uuid: Some("display-uuid".into()),
            maximized: true,
        };
        assert_eq!(parse_state(&shown_state(&st)), st);
        assert_eq!(
            parse_state("width = 5\nwindow = [1, 2, 3, 4]\n"),
            State::default()
        );
        assert_eq!(parse_state("window = [1, 2]\n"), State::default());
        assert_eq!(
            parse_state("width = 300.5\nmaximized = true\n"),
            State {
                width: Some(300.5),
                window: None,
                display_uuid: None,
                maximized: true
            }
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
    fn the_themes_are_tokyo_nights_four_styles_by_name() {
        let names: Vec<_> = THEMES.iter().map(|t| t.name).collect();
        assert_eq!(
            names,
            [
                "Tokyo Night Day",
                "Tokyo Night Moon",
                "Tokyo Night Night",
                "Tokyo Night Storm"
            ]
        );
        assert_eq!(THEMES[Look::default().dark].name, "Tokyo Night Night");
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
