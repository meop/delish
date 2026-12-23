//! The ☰ menu, the menus a right click opens, and the dialogs they ask with. They say what delish says: a pane, tab
//! or layout is left (`Leave`), its sessions running on; a session is closed (`Close`), its programs ended.

use std::cell::Cell;
use std::rc::Rc;

use delish::layout::{Edit, Node, NodeId};
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::*;

use crate::look::{self, THEMES};
use crate::owner::Want;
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

/// the ☰ menu: a new layout, the look, and About
pub fn main_menu(
    menu: PopupMenu,
    ws: &WeakEntity<Workspace>,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    opened(cx);
    let l = look::get(cx).clone();
    let fonts = cx.global::<look::Fonts>().0.clone();
    let theme = l.theme;
    let size = l.size;
    let family = l.family.to_string();
    menu.item(item("New layout", ws, |w, window, cx| {
        w.new_layout(window, cx)
    }))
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
    .submenu("Font size", window, cx, move |mut m, _, _| {
        m = m.max_h(px(420.)).scrollable(true);
        for s in look::SIZES {
            m = m.item(
                PopupMenuItem::new(s.to_string())
                    .checked(s == size)
                    .on_click(move |_, _, cx| look::set(cx, |l| l.size = s)),
            );
        }
        m
    })
    .submenu("Theme", window, cx, move |mut m, _, _| {
        for (i, t) in THEMES.iter().enumerate() {
            m = m.item(
                PopupMenuItem::new(t.name)
                    .checked(i == theme)
                    .on_click(move |_, _, cx| look::set(cx, |l| l.theme = i)),
            );
        }
        m
    })
    .separator()
    .item(PopupMenuItem::new("About").on_click(|_, window, cx| about(window, cx)))
}

/// a pane's menu: a new shell beside it, its size, and its session renamed, left or closed
pub fn pane_menu(
    menu: PopupMenu,
    ws: &WeakEntity<Workspace>,
    id: NodeId,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    opened(cx);
    let root = ws.upgrade().and_then(|w| w.read(cx).shown_root());
    let sized = ws.clone();
    menu.item(item("New tab", ws, move |w, window, cx| {
        w.beside(id, Place::Tab, window, cx)
    }))
    .item(item("New pane down", ws, move |w, window, cx| {
        w.beside(id, Place::Down, window, cx)
    }))
    .item(item("New pane right", ws, move |w, window, cx| {
        w.beside(id, Place::Across, window, cx)
    }))
    .separator()
    .submenu("Size", window, cx, move |m, _, _| {
        size_menu(m, &sized, root.as_ref(), id)
    })
    .separator()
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

/// Even, for the splits holding the pane, then the shares of the room down and across it can take
fn size_menu(
    mut m: PopupMenu,
    ws: &WeakEntity<Workspace>,
    root: Option<&Node>,
    id: NodeId,
) -> PopupMenu {
    let uneven = root.is_some_and(|r| !arrange::even_around(r, id).is_empty());
    m = m.item(item("Even", ws, move |w, _, cx| w.even_around(id, cx)).disabled(!uneven));
    for (across, way) in [(false, "Height"), (true, "Width")] {
        let can = root.is_some_and(|r| arrange::can_share(r, id, across));
        m = m.separator();
        for &(label, share) in arrange::SHARES {
            m = m.item(
                item(&format!("{way} {label}"), ws, move |w, _, cx| {
                    w.share(id, across, share, cx)
                })
                .disabled(!can),
            );
        }
    }
    m
}

/// a split's or tab group's menu: its name when a tab shows it, its splits evened out, and it left or its sessions
/// closed
pub fn group_menu(
    menu: PopupMenu,
    ws: &WeakEntity<Workspace>,
    id: NodeId,
    _: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    opened(cx);
    let tabbed = ws
        .upgrade()
        .and_then(|w| w.read(cx).shown_root())
        .is_some_and(|r| crate::side::in_tabs(&r, id));
    let menu = menu.item(item("Even", ws, move |w, _, cx| w.even(Some(id), cx)));
    let menu = if tabbed {
        menu.item(item("Rename", ws, move |w, window, cx| {
            w.rename_node(id, window, cx)
        }))
    } else {
        menu
    };
    menu.separator()
        .item(item("Leave", ws, move |w, _, cx| {
            w.edit(Edit::Remove { node: id });
            cx.notify();
        }))
        .item(item("Close", ws, move |w, window, cx| {
            w.close_group(id, window, cx)
        }))
}

/// a layout's menu: opened or shown (from the list), evened out when open, renamed, left when open, or closed
pub fn layout_menu(
    menu: PopupMenu,
    ws: &WeakEntity<Workspace>,
    name: &str,
    host: &str,
    open: Option<u64>,
    offer_open: bool,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    opened(cx);
    let (n, h) = (name.to_string(), host.to_string());
    let (n2, h2) = (n.clone(), h.clone());
    let mut menu = menu;
    if offer_open {
        let want = Want::Join {
            name: n.clone(),
            host: Some(h.clone()),
        };
        menu = menu
            .item(item(
                if open.is_some() { "Show" } else { "Open" },
                ws,
                move |w, window, cx| w.open_layout(want.clone(), Vec::new(), window, cx),
            ))
            .separator();
    }
    if let Some(id) = open {
        menu = menu
            .item(item("Even", ws, move |w, _, cx| w.even_layout(id, cx)))
            .separator();
    }
    menu = menu.item(item("Rename", ws, move |w, window, cx| {
        w.rename_layout(n.clone(), h.clone(), window, cx)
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
        alert.title("About").description(
            div()
                .flex()
                .flex_col()
                .gap_3()
                .text_sm()
                .child(row("Product", "delish".into()))
                .child(row(
                    "Description",
                    "Desktop login shells on every machine you own, in a window of layouts".into(),
                ))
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

/// a dialog asking whether to go on with what cannot be undone
pub fn confirm(
    title: String,
    what: String,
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
            .description(what.clone())
            .confirm()
            .ok_text(ok)
            .on_ok(move |_, _, cx| {
                then(cx);
                true
            })
    });
}
