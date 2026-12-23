//! The app's menus, the menus a right click opens, and the dialogs they ask with.

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::component::WindowExt as _;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::menu::PopupMenuItem;
use gpui_kit::*;

use crate::Workspace;

actions!(
    delish,
    [
        Quit,
        NewLayout,
        RenameLayout,
        CloseLayout,
        SplitRight,
        SplitDown,
        NewTab,
        RenameSession,
        TakeOut,
        CloseSession,
        ToggleSidebar,
    ]
);

/// the menu bar: macOS draws it, and on Linux and Windows the window draws it from the same list
pub fn menus() -> Vec<Menu> {
    vec![
        Menu::new("delish").items([MenuItem::action("Quit", Quit)]),
        Menu::new("Layout").items([
            MenuItem::action("New layout", NewLayout),
            MenuItem::action("Rename layout…", RenameLayout),
            MenuItem::action("Close layout", CloseLayout),
        ]),
        Menu::new("Pane").items([
            MenuItem::action("Split right", SplitRight),
            MenuItem::action("Split down", SplitDown),
            MenuItem::action("New tab", NewTab),
            MenuItem::separator(),
            MenuItem::action("Rename session…", RenameSession),
            MenuItem::action("Take out of the layout", TakeOut),
            MenuItem::action("Close session", CloseSession),
        ]),
        Menu::new("View").items([MenuItem::action("Sessions list", ToggleSidebar)]),
    ]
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
