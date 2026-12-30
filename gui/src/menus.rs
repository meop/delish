//! The ☰ menu, the menus a right click opens, and the dialogs they ask with. They say what delish says: a pane, tab
//! or layout is left (`Leave`), its sessions running on; a session is closed (`Close`), its programs ended. Only a
//! close asks first.

use std::cell::Cell;
use std::rc::Rc;

use delish::layout::{Edit, Kind, Node, NodeId, Shape};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{Sizable as _, WindowExt as _};
use gpui_kit::*;

use crate::link::Target;
use crate::look::{self, THEMES};
use crate::{Place, Workspace, arrange, side};

actions!(delish, [Quit]);

/// macOS's menu bar, which every app there has; the window's own menus are the ☰ and right clicks
pub fn menus() -> Vec<Menu> {
    vec![Menu::new("delish").items([MenuItem::action("Quit delish", Quit)])]
}

/// whether a menu is open, while which no tooltip is drawn: one would cover it
#[derive(Default)]
pub struct MenuOpen(pub bool);

impl Global for MenuOpen {}

pub fn is_open(cx: &App) -> bool {
    cx.try_global::<MenuOpen>().is_some_and(|m| m.0)
}

/// a menu opened: tooltips hidden until it is dismissed
pub fn opened(cx: &mut Context<PopupMenu>) {
    cx.set_global(MenuOpen(true));
    cx.subscribe_self(|_, _: &DismissEvent, cx| {
        cx.set_global(MenuOpen(false));
        cx.refresh_windows();
    })
    .detach();
    cx.refresh_windows();
}

/// a menu item that does `f` to the workspace
pub fn item(
    label: &str,
    ws: &WeakEntity<Workspace>,
    f: impl Fn(&mut Workspace, &mut Window, &mut Context<Workspace>) + 'static,
) -> PopupMenuItem {
    let ws = ws.clone();
    PopupMenuItem::new(label.to_string()).on_click(move |_, window, cx| {
        let _ = ws.update(cx, |w, cx| f(w, window, cx));
    })
}

/// the ☰ menu: the theme and its colors, the font, the panel's side, the log and its alerts, and About, each its own
/// section
pub fn main_menu(
    menu: PopupMenu,
    _: &WeakEntity<Workspace>,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    opened(cx);
    let l = look::get(cx).clone();
    let fonts = cx.global::<look::Fonts>().0.clone();
    let (size, family) = (l.size, l.family.to_string());
    let (dark, light, appearance, side) = (l.dark, l.light, l.appearance, l.side);
    let alerts = l.log_alerts;
    menu.submenu("Theme", window, cx, move |mut m, _, _| {
        for (a, label) in look::Appearance::ALL {
            m = m.item(
                PopupMenuItem::new(label)
                    .checked(a == appearance)
                    .on_click(move |_, _, cx| look::set(cx, |l| l.appearance = a)),
            );
        }
        m
    })
    .submenu("Theme dark", window, cx, move |m, _, _| {
        colors(m, dark, |l, i| l.dark = i)
    })
    .submenu("Theme light", window, cx, move |m, _, _| {
        colors(m, light, |l, i| l.light = i)
    })
    .separator()
    .submenu("Font", window, cx, move |mut m, _, _| {
        m = m.max_h(px(420.)).scrollable(true);
        if fonts.is_empty() {
            return m.item(PopupMenuItem::new("finding the fonts…").disabled(true));
        }
        for f in fonts.clone() {
            let chosen = f == family;
            m = m.item(
                PopupMenuItem::new(f.clone())
                    .checked(chosen)
                    .on_click(move |_, _, cx| look::set(cx, |l| l.font = Some(f.clone()))),
            );
        }
        m
    })
    .submenu("Font size", window, cx, move |mut m, window, _| {
        m = m
            .max_h(window.viewport_size().height - px(16.))
            .scrollable(true);
        for s in look::SIZES {
            m = m.item(
                PopupMenuItem::new(s.to_string())
                    .checked(s == size)
                    .on_click(move |_, _, cx| look::set(cx, |l| l.size = s)),
            );
        }
        m
    })
    .separator()
    .submenu("Panel", window, cx, move |mut m, _, _| {
        for (s, label) in [(look::Side::Left, "Left"), (look::Side::Right, "Right")] {
            m = m.item(
                PopupMenuItem::new(label)
                    .checked(s == side)
                    .on_click(move |_, _, cx| look::set(cx, |l| l.side = s)),
            );
        }
        m
    })
    .separator()
    .item(PopupMenuItem::new("Log").on_click(|_, window, cx| crate::logview::open(window, cx)))
    .item(
        PopupMenuItem::element(move |_, _| {
            div()
                .flex()
                .items_center()
                .w_full()
                .gap_4()
                .justify_between()
                .child("Log alerts")
                .child(
                    Switch::new("log-alerts")
                        .checked(alerts)
                        .small()
                        .tab_stop(false),
                )
        })
        .on_click(move |_, _, cx| look::set(cx, |l| l.log_alerts = !alerts)),
    )
    .separator()
    .item(PopupMenuItem::new("About").on_click(|_, window, cx| about(window, cx)))
}

/// every color, the one in this slot checked
fn colors(mut m: PopupMenu, now: usize, slot: fn(&mut look::Look, usize)) -> PopupMenu {
    for (i, t) in THEMES.iter().enumerate() {
        m = m.item(
            PopupMenuItem::new(t.name)
                .checked(i == now)
                .on_click(move |_, _, cx| look::set(cx, |l| slot(l, i))),
        );
    }
    m
}

/// the `layouts` heading's menu
pub fn layouts_menu(
    menu: PopupMenu,
    ws: &WeakEntity<Workspace>,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    opened(cx);
    menu.item(item("New layout", ws, |w, window, cx| {
        w.new_layout(window, cx)
    }))
}

/// a menu of new login shells on a host, or this machine, beside the focused pane
pub fn new_menu(
    menu: PopupMenu,
    ws: &WeakEntity<Workspace>,
    host: Option<String>,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    opened(cx);
    new_items(menu, ws, host, None)
}

/// New tab, New pane down and New pane right, in the layout `oid` shown first when it is given
fn new_items(
    mut menu: PopupMenu,
    ws: &WeakEntity<Workspace>,
    host: Option<String>,
    oid: Option<u64>,
) -> PopupMenu {
    for (label, place) in NEW {
        let host = host.clone();
        menu = menu.item(item(label, ws, move |w, window, cx| {
            if let Some(oid) = oid {
                w.show_open(oid, window, cx);
            }
            let target = Target::New { host: host.clone() };
            w.add(target, place, window, cx)
        }));
    }
    menu
}

/// the menu of the room where no layout or no pane is: a new shell, or a new layout when none is open
pub fn empty_menu(
    menu: PopupMenu,
    ws: &WeakEntity<Workspace>,
    open: bool,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    if open {
        new_menu(menu, ws, None, cx)
    } else {
        layouts_menu(menu, ws, cx)
    }
}

const NEW: [(&str, Place); 3] = [
    ("New tab", Place::Tab),
    ("New pane down", Place::Down),
    ("New pane right", Place::Across),
];

/// a pane's menu: a new shell beside it, its size, how its group is arranged, and its session renamed, left or
/// closed
pub fn pane_menu(
    menu: PopupMenu,
    ws: &WeakEntity<Workspace>,
    id: NodeId,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    opened(cx);
    let root = ws.upgrade().and_then(|w| w.read(cx).shown_root());
    let group = root.as_ref().and_then(|r| side::parent_of(r, id));
    let mut menu = menu;
    for (label, place) in NEW {
        menu = menu.item(item(label, ws, move |w, window, cx| {
            w.beside(id, place, window, cx)
        }));
    }
    menu = menu.separator();
    if let Some(g) = group {
        let ws = ws.clone();
        menu = menu.submenu("Arrange", window, cx, move |m, _, _| {
            arrange_menu(m, &ws, &g)
        });
    }
    let sized = ws.clone();
    menu = menu.submenu("Size", window, cx, move |m, _, _| {
        size_menu(m, &sized, root.as_ref(), id)
    });
    menu.separator()
        .item(item("Rename", ws, move |w, window, cx| {
            if let Some((name, host)) = w.cur().and_then(|o| o.pane_session(id, cx)) {
                w.rename_session(name, Some(host), window, cx)
            }
        }))
        .item(item("Leave", ws, move |w, _, cx| {
            w.edit(Edit::Remove { node: id });
            cx.notify();
        }))
        .item(item("Close", ws, move |w, window, cx| {
            if let Some((name, host)) = w.cur().and_then(|o| o.pane_session(id, cx)) {
                w.close_session(name, host, side::Closing::Pane(id), window, cx)
            }
        }))
}

/// Auto, for the splits holding the pane, then the shares of the room down and across it can take; each one done
/// already is greyed
fn size_menu(
    mut m: PopupMenu,
    ws: &WeakEntity<Workspace>,
    root: Option<&Node>,
    id: NodeId,
) -> PopupMenu {
    let uneven = root.is_some_and(|r| !arrange::even_around(r, id).is_empty());
    m = m.item(item("Auto", ws, move |w, _, cx| w.even_around(id, cx)).disabled(!uneven));
    for (across, way) in [(false, "Height"), (true, "Width")] {
        let can = root.is_some_and(|r| arrange::can_share(r, id, across));
        m = m.separator();
        for &(label, share) in arrange::SHARES {
            let has = root.is_some_and(|r| arrange::has_share(r, id, across, share));
            m = m.item(
                item(&format!("{way} {label}"), ws, move |w, _, cx| {
                    w.share(id, across, share, cx)
                })
                .disabled(!can || has),
            );
        }
    }
    m
}

/// Auto alone, for every split in a group or layout; greyed when they are even already
fn auto_menu(
    m: PopupMenu,
    ws: &WeakEntity<Workspace>,
    even: bool,
    f: impl Fn(&mut Workspace, &mut Context<Workspace>) + 'static,
) -> PopupMenu {
    m.item(item("Auto", ws, move |w, _, cx| f(w, cx)).disabled(even))
}

/// a group made tabs, or panes right or down, the way it is checked
fn arrange_menu(mut m: PopupMenu, ws: &WeakEntity<Workspace>, group: &Node) -> PopupMenu {
    let now = match group.kind {
        Kind::Split { across: true, .. } => Some(Shape::Across),
        Kind::Split { across: false, .. } => Some(Shape::Down),
        Kind::Tabs { .. } => Some(Shape::Tabs),
        Kind::Pane(_) => None,
    };
    let id = group.id;
    for (shape, label) in [
        (Shape::Tabs, "Tabs"),
        (Shape::Across, "Panes right"),
        (Shape::Down, "Panes down"),
    ] {
        m = m.item(
            item(label, ws, move |w, _, cx| {
                w.edit(Edit::Reshape { node: id, shape });
                cx.notify();
            })
            .checked(now == Some(shape)),
        );
    }
    m
}

/// a split's or tab group's menu: how it is arranged, its splits evened out, and it left or its sessions closed
pub fn group_menu(
    menu: PopupMenu,
    ws: &WeakEntity<Workspace>,
    id: NodeId,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    opened(cx);
    let root = ws.upgrade().and_then(|w| w.read(cx).shown_root());
    let Some(n) = root.as_ref().and_then(|r| r.find(id)).cloned() else {
        return menu;
    };
    let even = arrange::even(&n).is_empty();
    let (a, s) = (ws.clone(), ws.clone());
    let menu = menu
        .submenu("Arrange", window, cx, move |m, _, _| {
            arrange_menu(m, &a, &n)
        })
        .submenu("Size", window, cx, move |m, _, _| {
            auto_menu(m, &s, even, move |w, cx| w.even(Some(id), cx))
        })
        .separator();
    menu.item(item("Leave", ws, move |w, _, cx| {
        w.edit(Edit::Remove { node: id });
        cx.notify();
    }))
    .item(item("Close", ws, move |w, window, cx| {
        w.close_group(id, window, cx)
    }))
}

/// a layout's menu: when open, a new shell in it and it evened out; it renamed, left when open, or closed
pub fn layout_menu(
    menu: PopupMenu,
    ws: &WeakEntity<Workspace>,
    name: &str,
    host: &str,
    open: Option<u64>,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    opened(cx);
    let (n, h) = (name.to_string(), host.to_string());
    let (n2, h2) = (n.clone(), h.clone());
    let mut menu = menu;
    if open.is_some() {
        menu = new_items(menu, ws, None, open).separator();
    }
    if let Some(id) = open {
        let even = ws
            .upgrade()
            .and_then(|w| {
                let w = w.read(cx);
                let o = w.open.iter().find(|o| o.id == id)?;
                o.root().map(|r| arrange::even(r).is_empty())
            })
            .unwrap_or(true);
        let s = ws.clone();
        menu = menu
            .submenu("Size", window, cx, move |m, _, _| {
                auto_menu(m, &s, even, move |w, cx| w.even_layout(id, cx))
            })
            .separator();
    }
    menu = menu.item(item("Rename", ws, move |w, window, cx| {
        w.rename_layout(n.clone(), h.clone(), window, cx)
    }));
    let (n3, h3) = (n2.clone(), h2.clone());
    menu = menu.item(item("Fork", ws, move |w, window, cx| match open {
        Some(id) => w.fork_layout(id, window, cx),
        None => w.fork_listed(n3.clone(), h3.clone(), window, cx),
    }));
    if let Some(id) = open {
        menu = menu.item(item("Leave", ws, move |w, window, cx| {
            w.leave_layout(id, window, cx)
        }));
    }
    menu.item(item("Close", ws, move |w, window, cx| {
        w.close_layout(n2.clone(), h2.clone(), window, cx)
    }))
}

/// what this is, in the middle of the window
pub fn about(window: &mut Window, cx: &mut App) {
    window.open_alert_dialog(cx, |alert, _, cx| {
        let p = look::palette(cx);
        let row = |label: &'static str, value: String| {
            div()
                .flex()
                .gap_4()
                .child(
                    div()
                        .w(px(96.))
                        .flex_none()
                        .text_color(rgb(p.dim))
                        .child(label),
                )
                .child(div().flex_1().child(value))
        };
        alert
            .title(div().w_full().text_center().child("About"))
            .ok_text("Close")
            .description(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .text_sm()
                    .child(row("Product", "delish".into()))
                    .child(row("Description", "Desktop Login Shell".into()))
                    .child(row(
                        "Version",
                        format!(
                            "{} (delish {}, protocol {})",
                            env!("CARGO_PKG_VERSION"),
                            delish::msg::VERSION,
                            delish::msg::PROTOCOL
                        ),
                    ))
                    .child(row("Credit", "Developed with help from Claude".into())),
            )
    });
}

/// a dialog asking for a new name in place of `now`; `then` is given it unless it is empty or unchanged
pub fn ask_name(
    title: String,
    now: String,
    then: impl Fn(String, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) {
    let input = cx.new(|cx| InputState::new(window, cx).default_value(now.clone()));
    let first = Cell::new(true);
    let then = Rc::new(then);
    window.open_alert_dialog(cx, move |alert, window, cx| {
        if first.replace(false) {
            input.focus_handle(cx).focus(window, cx);
        }
        let (input, then, now) = (input.clone(), then.clone(), now.clone());
        alert
            .title(title.clone())
            .description(Input::new(&input))
            .confirm()
            .ok_text("Rename")
            .on_ok(move |_, _, cx| {
                let to = input.read(cx).value().trim().to_string();
                if !to.is_empty() && to != now {
                    then(to, cx);
                }
                true
            })
    });
}

/// a dialog asking whether to go on with what cannot be undone: its title alone, a guard against a slip
pub fn confirm(
    title: String,
    ok: &'static str,
    then: impl Fn(&mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) {
    let then = Rc::new(then);
    window.open_alert_dialog(cx, move |alert, _, _| {
        let then = then.clone();
        alert
            .title(title.clone())
            .confirm()
            .ok_text(ok)
            .on_ok(move |_, _, cx| {
                then(cx);
                true
            })
    });
}
