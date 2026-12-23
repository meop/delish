//! How the window looks: a theme for it and its terminals, and the terminals' font and size, kept in `~/.delish/gui`
//! from one run to the next.

use std::path::PathBuf;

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
        name: "Tomorrow Night",
        dark: true,
        bg: 0x1d1f21,
        panel: 0x151617,
        raised: 0x282a2e,
        hover: 0x2a2c2e,
        line: 0x373b41,
        fg: 0xc5c8c6,
        dim: 0x707880,
        accent: 0x81a2be,
        heading: 0xb294bb,
        good: 0xb5bd68,
        bad: 0xcc6666,
        stirred: 0xde935f,
        ansi: [
            0x1d1f21, 0xcc6666, 0xb5bd68, 0xf0c674, 0x81a2be, 0xb294bb, 0x8abeb7, 0xc5c8c6,
            0x666666, 0xd54e53, 0xb9ca4a, 0xe7c547, 0x7aa6da, 0xc397d8, 0x70c0b1, 0xeaeaea,
        ],
    },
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
];

/// the sizes the font is offered in
pub const SIZES: std::ops::RangeInclusive<u32> = 10..=22;

/// the families tried, in order, when none is chosen or the chosen one is not on this machine
const FONTS: &[&str] = &[
    "JetBrainsMono Nerd Font Mono",
    "JetBrains Mono",
    "Cascadia Mono",
    "SF Mono",
    "Menlo",
    "Adwaita Mono",
    "DejaVu Sans Mono",
    "Consolas",
];

/// the look as chosen, kept in `~/.delish/gui`
#[derive(Clone, Debug, PartialEq)]
pub struct Look {
    pub theme: usize,
    /// the family chosen, which may not be on this machine
    pub font: Option<String>,
    pub size: f32,
    /// the list's width
    pub width: f32,
    /// the family drawn: the chosen one if this machine has it, else the first of `FONTS` it has
    pub family: SharedString,
}

impl Global for Look {}

impl Default for Look {
    fn default() -> Self {
        Look {
            theme: 0,
            font: None,
            size: 14.,
            width: 320.,
            family: "monospace".into(),
        }
    }
}

/// the monospaced families on this machine, found once the window is up
#[derive(Default)]
pub struct Fonts(pub Vec<String>);

impl Global for Fonts {}

/// `key value` lines; a line that is not one, or a value out of bounds, is let go
pub fn parse(text: &str) -> Look {
    let mut l = Look::default();
    for line in text.lines() {
        let Some((k, v)) = line.trim().split_once(' ') else {
            continue;
        };
        let v = v.trim();
        match k {
            "theme" => {
                if let Some(i) = THEMES.iter().position(|t| t.name == v) {
                    l.theme = i;
                }
            }
            "font" if !v.is_empty() => l.font = Some(v.to_string()),
            "size" => {
                if let Ok(s) = v.parse::<u32>()
                    && SIZES.contains(&s)
                {
                    l.size = s as f32;
                }
            }
            "width" => {
                if let Ok(w) = v.parse::<f32>()
                    && (crate::side::WIDTH.0..=crate::side::WIDTH.1).contains(&w)
                {
                    l.width = w;
                }
            }
            _ => {}
        }
    }
    l
}

pub fn shown(l: &Look) -> String {
    let mut out = format!("theme {}\n", THEMES[l.theme].name);
    if let Some(f) = &l.font {
        out.push_str(&format!("font {f}\n"));
    }
    out.push_str(&format!(
        "size {}\nwidth {}\n",
        l.size as u32,
        l.width.round()
    ));
    out
}

fn path() -> PathBuf {
    delish::sock::dir().join("gui")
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

/// the look kept, its family found among this machine's, and the window's components made to match it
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
}

pub fn get(cx: &App) -> &Look {
    cx.global::<Look>()
}

pub fn palette(cx: &App) -> &'static Palette {
    &THEMES[get(cx).theme]
}

/// the look changed, kept, and every window drawn again with it
pub fn set(cx: &mut App, f: impl FnOnce(&mut Look)) {
    let mut l = get(cx).clone();
    f(&mut l);
    if &l == get(cx) {
        return;
    }
    l.family = family(l.font.as_deref(), &cx.text_system().all_font_names());
    if let Err(e) =
        std::fs::create_dir_all(delish::sock::dir()).and_then(|_| std::fs::write(path(), shown(&l)))
    {
        log(&format!("the look is not kept: {e}"));
    }
    let retheme = l.theme != get(cx).theme;
    cx.set_global(l);
    if retheme {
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
    use super::{Look, THEMES, family, parse, shown};

    #[test]
    fn the_look_kept_is_read_back_and_what_is_out_of_bounds_let_go() {
        let l = Look {
            theme: 2,
            font: Some("JetBrainsMono Nerd Font Mono".into()),
            size: 16.,
            width: 300.,
            ..Look::default()
        };
        assert_eq!(parse(&shown(&l)), l);
        let odd = parse("theme Paisley\nsize 99\nwidth 5\nfont \nnonsense\n");
        assert_eq!(odd, Look::default());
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
