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
use crate::{Place, Workspace, arrange, side};

actions!(delish, [Quit]);

/// macOS's menu bar, which every app there has; the window's own menus are the ☰ and right clicks
pub fn menus() -> Vec<Menu> {
    vec![Menu::new("delish").items([MenuItem::action("Quit delish", Quit)])]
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

/// the ☰ menu: a new layout, the layout shown evened out, and the look
pub fn main_menu(
    menu: PopupMenu,
    ws: &WeakEntity<Workspace>,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let l = look::get(cx).clone();
    let fonts = cx.global::<look::Fonts>().0.clone();
    let theme = l.theme;
    let size = l.size as u32;
    let family = l.family.to_string();
    menu.item(item("New layout", ws, |w, window, cx| {
        w.new_layout(window, cx)
    }))
    .item(item("Even", ws, |w, _, cx| w.even(None, cx)))
    .separator()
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
        for s in look::SIZES {
            m = m.item(
                PopupMenuItem::new(s.to_string())
                    .checked(s == size)
                    .on_click(move |_, _, cx| look::set(cx, |l| l.size = s as f32)),
            );
        }
        m
    })
}

/// a pane's menu: a new shell beside it, its size, and its session renamed, left or closed
pub fn pane_menu(
    menu: PopupMenu,
    ws: &WeakEntity<Workspace>,
    id: NodeId,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let root = ws.upgrade().and_then(|w| w.read(cx).shown_root());
    let sized = ws.clone();
    menu.item(item("New tab", ws, move |w, window, cx| {
        w.beside(id, Place::Tab, window, cx)
    }))
    .item(item("Split down", ws, move |w, window, cx| {
        w.beside(id, Place::Down, window, cx)
    }))
    .item(item("Split right", ws, move |w, window, cx| {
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

/// Even, then the shares of the room across and down the pane can take
fn size_menu(
    mut m: PopupMenu,
    ws: &WeakEntity<Workspace>,
    root: Option<&Node>,
    id: NodeId,
) -> PopupMenu {
    m = m.item(item("Even", ws, |w, _, cx| w.even(None, cx)));
    for (across, way) in [(true, "Width"), (false, "Height")] {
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

/// a split's or tab group's menu: its name, its splits evened out, and it left or its sessions closed
pub fn group_menu(
    menu: PopupMenu,
    ws: &WeakEntity<Workspace>,
    id: NodeId,
    _: &mut Window,
    _: &mut Context<PopupMenu>,
) -> PopupMenu {
    menu.item(item("Rename", ws, move |w, window, cx| {
        w.rename_node(id, window, cx)
    }))
    .item(item("Even", ws, move |w, _, cx| w.even(Some(id), cx)))
    .separator()
    .item(item("Leave", ws, move |w, _, cx| {
        w.edit(Edit::Remove { node: id });
        cx.notify();
    }))
    .item(item("Close", ws, move |w, window, cx| {
        w.close_group(id, window, cx)
    }))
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
