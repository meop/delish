//! The window driven as a person would, against a delishd of its own run in this process: what each step does is
//! read back from the layout's tree, `delish list` and the log.

use std::path::PathBuf;
use std::sync::{MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use gpui_kit::test::TestWindowExt;
use gpui_kit::{AnyWindowHandle, App, AppContext, Entity, TestAppContext, px, size};

use delish::layout::{Kind, Node, NodeId};
use gpui_kit::test::{TestEventExt, TestQueryExt};
use gpui_kit::{MouseButton, Pixels, Point, SharedString, Window, point};

use crate::owner::Want;
use crate::{Asked, Workspace, look, outline, workspace};

/// removes the homes of earlier runs whose process has ended: a home outlives its run, as nothing drops a static
fn gone_homes() {
    let Ok(entries) = std::fs::read_dir(std::env::temp_dir()) else {
        return;
    };
    for e in entries.flatten() {
        let name = e.file_name();
        let Some(pid) = name
            .to_str()
            .and_then(|n| n.strip_prefix("delish-gui-e2e-"))
            .and_then(|p| p.parse::<i32>().ok())
        else {
            continue;
        };
        // no such process is the one answer that it ended: one of another user's is there too
        let ended = unsafe { libc::kill(pid, 0) } != 0
            && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH);
        if ended {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}

/// a home of the tests' own with a delishd serving it, started once for every test in this process
fn daemon() -> &'static PathBuf {
    static HOME: OnceLock<PathBuf> = OnceLock::new();
    HOME.get_or_init(|| {
        gone_homes();
        let home = std::env::temp_dir().join(format!("delish-gui-e2e-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(home.join(".delish")).unwrap();
        std::fs::write(
            home.join(".delish/config"),
            "listen 127.0.0.1:0\nmdns off\nname e2e\n",
        )
        .unwrap();
        // SAFETY: set before any thread of this test process reads them, and only here
        unsafe {
            std::env::set_var("HOME", &home);
            std::env::set_var("DELISH_SOCKET", home.join("s.sock"));
            std::env::set_var("SHELL", "/bin/sh");
        }
        let ended = std::thread::spawn(delish::server::serve);
        let sock = home.join("s.sock");
        let until = Instant::now() + Duration::from_secs(10);
        while !sock.exists() {
            if ended.is_finished() {
                panic!("delishd ended: {:?}", ended.join());
            }
            assert!(Instant::now() < until, "delishd did not start");
            std::thread::sleep(Duration::from_millis(20));
        }
        home
    })
}

/// a window as `delish-gui` opens it: with `--layout` and a name no other test uses, or with no arguments. The
/// guard keeps `DELISH_SOCKET` this daemon's until the test ends
fn opened(
    cx: &mut TestAppContext,
    layout: Option<&str>,
) -> (AnyWindowHandle, Entity<Workspace>, MutexGuard<'static, ()>) {
    let one = crate::link::SOCKET
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let home = daemon();
    // SAFETY: tests change it only under SOCKET
    unsafe { std::env::set_var("DELISH_SOCKET", home.join("s.sock")) };
    cx.executor().allow_parking();
    cx.update(|cx| {
        gpui_kit::init(cx);
        look::start(cx);
    });
    let want = layout.map(|n| Want::New {
        name: Some(n.to_string()),
        host: None,
        root: None,
    });
    let (window, ws) = another(cx, want);
    (window, ws, one)
}

/// one more window, on the daemon the first opened
fn another(cx: &mut TestAppContext, layout: Option<Want>) -> (AnyWindowHandle, Entity<Workspace>) {
    let mut ws = None;
    let window = cx.open_window(size(px(1200.), px(760.)), |window, cx| {
        let w = workspace(
            Asked {
                layout,
                targets: Vec::new(),
                foreground: true,
            },
            window,
            cx,
        );
        ws = Some(w.clone());
        gpui_kit::base::Root::new(w, window, cx)
    });
    (window.into(), ws.unwrap())
}

/// the window run until `done` holds, the daemon's threads given real time; false after 10 s
fn until(cx: &mut TestAppContext, done: impl Fn(&mut App) -> bool) -> bool {
    let end = Instant::now() + Duration::from_secs(10);
    loop {
        cx.executor().advance_clock(Duration::from_millis(100));
        cx.run_until_parked();
        if cx.update(|cx| done(cx)) {
            return true;
        }
        if Instant::now() > end {
            return false;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// the window's frame drawn, then `f` run in it
fn win<R>(
    cx: &mut TestAppContext,
    w: AnyWindowHandle,
    f: impl FnOnce(&mut Window, &mut App) -> R,
) -> R {
    cx.update_window(w, |_, window, cx| {
        window.render_frame(cx);
        f(window, cx)
    })
    .unwrap()
}

fn root(ws: &Entity<Workspace>, cx: &mut TestAppContext) -> Option<Node> {
    cx.update(|cx| ws.read(cx).shown_root())
}

fn tree(ws: &Entity<Workspace>, cx: &mut TestAppContext) -> String {
    root(ws, cx).map(|r| outline(&r)).unwrap_or_default()
}

fn panes(ws: &Entity<Workspace>, cx: &mut App) -> usize {
    ws.read(cx).shown_root().map_or(0, |r| r.leaves().len())
}

fn pane_ids(ws: &Entity<Workspace>, cx: &mut TestAppContext) -> Vec<NodeId> {
    root(ws, cx).map_or(Vec::new(), |r| {
        r.leaves().iter().map(|(id, _)| *id).collect()
    })
}

/// the window's steps run until the shown layout has `n` panes
fn panes_come(cx: &mut TestAppContext, ws: &Entity<Workspace>, n: usize) {
    let w = ws.clone();
    let ok = until(cx, move |cx| panes(&w, cx) == n);
    assert!(ok, "not {n} panes: {}", tree(ws, cx));
}

/// a window opened on a layout of its own, its first pane in
fn ready(
    cx: &mut TestAppContext,
    layout: &str,
) -> (AnyWindowHandle, Entity<Workspace>, MutexGuard<'static, ()>) {
    let (w, ws, one) = opened(cx, Some(layout));
    panes_come(cx, &ws, 1);
    (w, ws, one)
}

/// a key as the defaults have it: the first on Linux and Windows, the second on macOS
fn press(cx: &mut TestAppContext, w: AnyWindowHandle, linux: &str, mac: &str) {
    let key = if cfg!(target_os = "macos") {
        mac
    } else {
        linux
    };
    win(cx, w, |window, cx| window.press(key, cx));
    cx.run_until_parked();
}

fn center(window: &Window, label: &str) -> Point<Pixels> {
    window.find_by_label(label).bounds().center()
}

/// the pointer moved onto what is labeled `label`, which opens a submenu
fn hover(cx: &mut TestAppContext, w: AnyWindowHandle, label: &str) {
    win(cx, w, |window, cx| {
        let at = center(window, label);
        window.pointer_move(at, None, cx)
    });
    cx.run_until_parked();
}

/// a left click on what is labeled `label`: a menu's row or a dialog's button
fn pick(cx: &mut TestAppContext, w: AnyWindowHandle, label: &str) {
    win(cx, w, |window, cx| {
        let at = center(window, label);
        window.pointer_move(at, None, cx);
        window.pointer_down(at, MouseButton::Left, cx);
        window.pointer_up(at, MouseButton::Left, cx);
    });
    cx.run_until_parked();
}

fn right_click(cx: &mut TestAppContext, w: AnyWindowHandle, id: impl Into<gpui_kit::ElementId>) {
    win(cx, w, |window, cx| window.right_click(id, cx));
    cx.run_until_parked();
}

/// the sessions delishd has, by name
fn sessions() -> Vec<String> {
    crate::link::list()
        .unwrap()
        .entries
        .into_iter()
        .map(|e| e.name)
        .collect()
}

fn layouts() -> Vec<String> {
    crate::link::list()
        .unwrap()
        .layouts
        .into_iter()
        .map(|l| l.name)
        .collect()
}

fn session_of(ws: &Entity<Workspace>, id: NodeId, cx: &mut TestAppContext) -> String {
    cx.update(|cx| ws.read(cx).cur().unwrap().panes[&id].read(cx).name.clone())
}

fn heard(part: &str) -> bool {
    crate::log::HEARD
        .lock()
        .unwrap()
        .iter()
        .any(|l| l.contains(part))
}

/// the shown tab of the first tab group, and how many it has
fn tabs_at(n: &Node) -> Option<(usize, usize)> {
    match &n.kind {
        Kind::Tabs { active, tabs } => Some((*active, tabs.len())),
        Kind::Split { parts, .. } => parts.iter().find_map(tabs_at),
        Kind::Pane(_) => None,
    }
}

#[gpui_kit::test]
fn a_window_opened_with_nothing_asked_makes_no_layout(cx: &mut TestAppContext) {
    let (_, _ws, _one) = opened(cx, None);
    let before = layouts().len();
    assert!(
        !until_briefly(cx, move |_| layouts().len() > before),
        "{:?}",
        layouts()
    );
}

#[gpui_kit::test]
fn the_new_keys_put_a_shell_beside_under_and_in_a_tab_by_the_focused_pane(cx: &mut TestAppContext) {
    let (w, ws, _one) = ready(cx, "e2e-new-keys");
    press(cx, w, "ctrl-shift-o", "cmd-d");
    panes_come(cx, &ws, 2);
    assert!(tree(&ws, cx).starts_with("right"), "{}", tree(&ws, cx));
    press(cx, w, "ctrl-shift-e", "cmd-shift-d");
    panes_come(cx, &ws, 3);
    assert!(tree(&ws, cx).contains("down"), "{}", tree(&ws, cx));
    press(cx, w, "ctrl-shift-t", "cmd-t");
    panes_come(cx, &ws, 4);
    assert!(tree(&ws, cx).contains("tabs"), "{}", tree(&ws, cx));
    assert_eq!(sessions_in(&ws, cx).len(), 4);
}

/// the shown layout's sessions that delishd has
fn sessions_in(ws: &Entity<Workspace>, cx: &mut TestAppContext) -> Vec<String> {
    let have = sessions();
    pane_ids(ws, cx)
        .into_iter()
        .map(|id| session_of(ws, id, cx))
        .filter(|n| have.contains(n))
        .collect()
}

#[gpui_kit::test]
fn leaving_a_pane_takes_it_out_and_its_session_keeps_running(cx: &mut TestAppContext) {
    let (w, ws, _one) = ready(cx, "e2e-leave-key");
    press(cx, w, "ctrl-shift-o", "cmd-d");
    panes_come(cx, &ws, 2);
    let left = session_of(
        &ws,
        cx.update(|cx| ws.read(cx).cur().unwrap().focused.unwrap()),
        cx,
    );
    press(cx, w, "ctrl-shift-w", "cmd-w");
    panes_come(cx, &ws, 1);
    assert!(sessions().contains(&left), "{left} ended");
}

#[gpui_kit::test]
fn the_tab_keys_go_to_the_next_the_one_before_a_numbered_one_and_the_last(cx: &mut TestAppContext) {
    let (w, ws, _one) = ready(cx, "e2e-tab-keys");
    press(cx, w, "ctrl-shift-t", "cmd-t");
    panes_come(cx, &ws, 2);
    press(cx, w, "ctrl-shift-t", "cmd-t");
    panes_come(cx, &ws, 3);
    let shown = |cx: &mut TestAppContext| root(&ws, cx).as_ref().and_then(tabs_at);
    let wait = |cx: &mut TestAppContext, want: usize| {
        let w = ws.clone();
        let ok = until(cx, move |cx| {
            w.read(cx).shown_root().as_ref().and_then(tabs_at) == Some((want, 3))
        });
        assert!(ok, "tab {want} not shown: {:?}", shown(cx));
    };
    wait(cx, 2);
    press(cx, w, "ctrl-alt-1", "cmd-1");
    wait(cx, 0);
    press(cx, w, "ctrl-tab", "cmd-shift-]");
    wait(cx, 1);
    press(cx, w, "ctrl-alt-9", "cmd-9");
    wait(cx, 2);
    press(cx, w, "ctrl-tab", "cmd-shift-]");
    wait(cx, 0);
    press(cx, w, "ctrl-shift-tab", "cmd-shift-[");
    wait(cx, 2);
}

#[gpui_kit::test]
fn a_tab_switched_is_this_windows_own_and_a_view_from_the_owner_keeps_it(cx: &mut TestAppContext) {
    let (w, ws, _one) = ready(cx, "e2e-tab-own");
    press(cx, w, "ctrl-shift-t", "cmd-t");
    panes_come(cx, &ws, 2);
    press(cx, w, "ctrl-alt-1", "cmd-1");
    let shown =
        |ws: &Entity<Workspace>, cx: &mut App| ws.read(cx).shown_root().as_ref().and_then(tabs_at);
    let w2 = ws.clone();
    assert!(
        until(cx, move |cx| shown(&w2, cx) == Some((0, 2))),
        "{}",
        tree(&ws, cx)
    );
    let (view, _held) = crate::owner::join(Want::Join {
        name: "e2e-tab-own".into(),
        host: None,
    })
    .unwrap();
    assert_eq!(view.root.as_ref().and_then(tabs_at), Some((1, 2)));
    press(cx, w, "ctrl-shift-o", "cmd-d");
    panes_come(cx, &ws, 3);
    assert_eq!(
        cx.update(|cx| shown(&ws, cx)),
        Some((0, 2)),
        "{}",
        tree(&ws, cx)
    );
}

#[gpui_kit::test]
fn two_windows_on_a_layout_show_their_own_tabs_and_one_closed_gives_way_in_the_other(
    cx: &mut TestAppContext,
) {
    let (a, wa, _one) = ready(cx, "e2e-two-windows");
    press(cx, a, "ctrl-shift-t", "cmd-t");
    panes_come(cx, &wa, 2);
    let (b, wb) = another(
        cx,
        Some(Want::Join {
            name: "e2e-two-windows".into(),
            host: None,
        }),
    );
    panes_come(cx, &wb, 2);
    let shown =
        |ws: &Entity<Workspace>, cx: &mut App| ws.read(cx).shown_root().as_ref().and_then(tabs_at);
    let focused = |ws: &Entity<Workspace>, cx: &mut App| ws.read(cx).cur().and_then(|o| o.focused);
    let comes = |cx: &mut TestAppContext, ws: &Entity<Workspace>, want: (usize, usize)| {
        let w = ws.clone();
        assert!(
            until(cx, move |cx| shown(&w, cx) == Some(want)),
            "{}",
            tree(ws, cx)
        );
    };
    comes(cx, &wb, (1, 2));
    press(cx, a, "ctrl-alt-1", "cmd-1");
    comes(cx, &wa, (0, 2));
    assert_eq!(
        cx.update(|cx| shown(&wb, cx)),
        Some((1, 2)),
        "b keeps its tab"
    );
    let wb2 = wb.clone();
    assert!(
        !until_briefly(cx, move |cx| shown(&wb2, cx) != Some((1, 2))),
        "b keeps its tab: {}",
        tree(&wb, cx)
    );
    let ids = pane_ids(&wa, cx);
    press(cx, b, "ctrl-alt-1", "cmd-1");
    comes(cx, &wb, (0, 2));
    press(cx, b, "ctrl-shift-w", "cmd-w");
    panes_come(cx, &wa, 1);
    let wa2 = wa.clone();
    let left = ids[1];
    assert!(
        until(cx, move |cx| focused(&wa2, cx) == Some(left)),
        "a's tab closed by b: a shows and focuses the one left, {:?}",
        cx.update(|cx| focused(&wa, cx))
    );
}

#[gpui_kit::test]
fn a_session_put_in_a_tab_beside_the_focused_pane_is_shown_and_takes_focus(
    cx: &mut TestAppContext,
) {
    let (w, ws, _one) = ready(cx, "e2e-put-shown");
    press(cx, w, "ctrl-shift-t", "cmd-t");
    panes_come(cx, &ws, 2);
    press(cx, w, "ctrl-alt-1", "cmd-1");
    let shown =
        |ws: &Entity<Workspace>, cx: &mut App| ws.read(cx).shown_root().as_ref().and_then(tabs_at);
    let w2 = ws.clone();
    assert!(until(cx, move |cx| shown(&w2, cx) == Some((0, 2))));
    let before = pane_ids(&ws, cx);
    let leaf = cx.update(|cx| {
        let r = ws.read(cx).shown_root().unwrap();
        r.leaves()[0].1.clone()
    });
    ws.update(cx, |w, cx| w.add_listed(leaf, crate::Place::Tab, cx));
    panes_come(cx, &ws, 3);
    let new = *pane_ids(&ws, cx)
        .iter()
        .find(|id| !before.contains(id))
        .unwrap();
    let w2 = ws.clone();
    assert!(
        until(cx, move |cx| shown(&w2, cx) == Some((1, 3))
            && w2.read(cx).cur().and_then(|o| o.focused) == Some(new)),
        "the tab put beside the focused pane shown, and focused: {:?} {}",
        cx.update(|cx| ws.read(cx).cur().and_then(|o| o.focused)),
        tree(&ws, cx)
    );
}

#[gpui_kit::test]
fn a_layout_opened_again_shows_the_tabs_it_showed_on_this_machine(cx: &mut TestAppContext) {
    let (a, wa, _one) = ready(cx, "e2e-tabs-kept");
    press(cx, a, "ctrl-shift-t", "cmd-t");
    panes_come(cx, &wa, 2);
    press(cx, a, "ctrl-alt-1", "cmd-1");
    let shown =
        |ws: &Entity<Workspace>, cx: &mut App| ws.read(cx).shown_root().as_ref().and_then(tabs_at);
    let wa2 = wa.clone();
    assert!(until(cx, move |cx| shown(&wa2, cx) == Some((0, 2))));
    let (view, _held) = crate::owner::join(Want::Join {
        name: "e2e-tabs-kept".into(),
        host: None,
    })
    .unwrap();
    assert_eq!(
        view.root.as_ref().and_then(tabs_at),
        Some((1, 2)),
        "the owner's is the tab put last"
    );
    right_click(cx, a, ("layout-tab", 0usize));
    pick(cx, a, "Leave");
    let wa2 = wa.clone();
    assert!(
        until(cx, move |cx| wa2.read(cx).cur().is_none()),
        "a let it go"
    );
    let (_b, wb) = another(
        cx,
        Some(Want::Join {
            name: "e2e-tabs-kept".into(),
            host: None,
        }),
    );
    panes_come(cx, &wb, 2);
    assert_eq!(
        cx.update(|cx| shown(&wb, cx)),
        Some((0, 2)),
        "{}",
        tree(&wb, cx)
    );
}

#[gpui_kit::test]
fn a_focused_pane_closed_by_another_window_gives_focus_to_what_is_left_of_its_group(
    cx: &mut TestAppContext,
) {
    let (a, wa, _one) = ready(cx, "e2e-focus-near");
    press(cx, a, "ctrl-shift-o", "cmd-d");
    panes_come(cx, &wa, 2);
    press(cx, a, "ctrl-shift-t", "cmd-t");
    panes_come(cx, &wa, 3);
    let ids = pane_ids(&wa, cx);
    let focused = |ws: &Entity<Workspace>, cx: &mut App| ws.read(cx).cur().and_then(|o| o.focused);
    assert_eq!(
        cx.update(|cx| focused(&wa, cx)),
        Some(ids[2]),
        "{}",
        tree(&wa, cx)
    );
    let (b, wb) = another(
        cx,
        Some(Want::Join {
            name: "e2e-focus-near".into(),
            host: None,
        }),
    );
    panes_come(cx, &wb, 3);
    let wb2 = wb.clone();
    let gone = ids[2];
    assert!(until(cx, move |cx| focused(&wb2, cx).is_some()));
    win(cx, b, |window, cx| window.click(("pane", gone), cx));
    let wb2 = wb.clone();
    assert!(until(cx, move |cx| focused(&wb2, cx) == Some(gone)));
    press(cx, b, "ctrl-shift-w", "cmd-w");
    panes_come(cx, &wa, 2);
    let wa2 = wa.clone();
    let near = ids[1];
    assert!(
        until(cx, move |cx| focused(&wa2, cx) == Some(near)),
        "not the pane its group was folded into: {:?} in {}",
        cx.update(|cx| focused(&wa, cx)),
        tree(&wa, cx)
    );
}

#[gpui_kit::test]
fn the_focus_keys_go_to_the_pane_that_way_and_stop_at_the_edge(cx: &mut TestAppContext) {
    let (w, ws, _one) = ready(cx, "e2e-focus-keys");
    let first = pane_ids(&ws, cx)[0];
    press(cx, w, "ctrl-shift-o", "cmd-d");
    panes_come(cx, &ws, 2);
    let focused = |cx: &mut TestAppContext| cx.update(|cx| ws.read(cx).cur().unwrap().focused);
    let second = *pane_ids(&ws, cx).iter().find(|&&id| id != first).unwrap();
    let ws2 = ws.clone();
    assert!(until(cx, move |cx| ws2.read(cx).cur().unwrap().focused
        == Some(second)));
    press(cx, w, "ctrl-alt-left", "cmd-alt-left");
    assert_eq!(focused(cx), Some(first));
    press(cx, w, "ctrl-alt-left", "cmd-alt-left");
    assert_eq!(focused(cx), Some(first));
    press(cx, w, "ctrl-alt-right", "cmd-alt-right");
    assert_eq!(focused(cx), Some(second));
}

#[gpui_kit::test]
fn a_key_changed_in_gui_toml_does_its_action_in_place_of_the_default(cx: &mut TestAppContext) {
    let (w, ws, _one) = ready(cx, "e2e-changed-key");
    cx.update(|cx| {
        let mut l = look::parse("[keys]\nnew_tab = \"ctrl+shift+y\"\n");
        l.family = look::get(cx).family.clone();
        cx.set_global(l);
    });
    press(cx, w, "ctrl-shift-t", "cmd-t");
    let ws2 = ws.clone();
    assert!(
        !until_briefly(cx, move |cx| panes(&ws2, cx) > 1),
        "{}",
        tree(&ws, cx)
    );
    press(cx, w, "ctrl-shift-y", "ctrl-shift-y");
    panes_come(cx, &ws, 2);
    assert!(tree(&ws, cx).starts_with("tabs"), "{}", tree(&ws, cx));
}

/// `until`, for half a second: for what should not happen
fn until_briefly(cx: &mut TestAppContext, done: impl Fn(&mut App) -> bool) -> bool {
    let end = Instant::now() + Duration::from_millis(500);
    while Instant::now() < end {
        cx.executor().advance_clock(Duration::from_millis(100));
        cx.run_until_parked();
        if cx.update(|cx| done(cx)) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    false
}

#[gpui_kit::test]
fn typed_into_a_pane_a_command_runs_in_its_shell(cx: &mut TestAppContext) {
    let (w, ws, _one) = ready(cx, "e2e-typed");
    let id = pane_ids(&ws, cx)[0];
    win(cx, w, |window, cx| window.click(("pane", id), cx));
    cx.run_until_parked();
    win(cx, w, |window, cx| window.input("echo $((6*7))x", cx));
    press(cx, w, "enter", "enter");
    shows(cx, &ws, id, "42x");
}

#[gpui_kit::test]
fn tab_and_shift_tab_go_to_the_shell_in_a_focused_pane(cx: &mut TestAppContext) {
    let (w, ws, _one) = ready(cx, "e2e-tab");
    let id = pane_ids(&ws, cx)[0];
    win(cx, w, |window, cx| window.click(("pane", id), cx));
    cx.run_until_parked();
    win(cx, w, |window, cx| {
        window.input("IFS= read -r x; echo \"${#x}t\"", cx)
    });
    press(cx, w, "enter", "enter");
    win(cx, w, |window, cx| window.input("a", cx));
    press(cx, w, "tab", "tab");
    press(cx, w, "shift-tab", "shift-tab");
    win(cx, w, |window, cx| window.input("b", cx));
    press(cx, w, "enter", "enter");
    // a, a tab, the three bytes of shift-tab, b
    shows(cx, &ws, id, "6t");
}

/// the pane's screen, once a line of it is `line`
fn shows(cx: &mut TestAppContext, ws: &Entity<Workspace>, id: NodeId, line: &str) {
    let text = {
        let ws = ws.clone();
        move |cx: &mut App| ws.read(cx).cur().unwrap().panes[&id].read(cx).text()
    };
    let t = text.clone();
    let want = line.to_string();
    let ok = until(cx, move |cx| t(cx).lines().any(|l| l.trim() == want));
    assert!(ok, "no {line:?} in:\n{}", cx.update(|cx| text(cx)));
}

#[gpui_kit::test]
fn the_paste_key_types_the_clipboard_into_the_focused_pane(cx: &mut TestAppContext) {
    let (w, ws, _one) = ready(cx, "e2e-paste");
    let id = pane_ids(&ws, cx)[0];
    win(cx, w, |window, cx| window.click(("pane", id), cx));
    cx.run_until_parked();
    cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string("echo $((5*5))p".into()));
    press(cx, w, "ctrl-shift-v", "cmd-v");
    press(cx, w, "enter", "enter");
    shows(cx, &ws, id, "25p");
}

#[gpui_kit::test]
fn a_panes_menu_puts_a_shell_under_it_and_makes_its_group_tabs(cx: &mut TestAppContext) {
    let (w, ws, _one) = ready(cx, "e2e-pane-menu");
    let id = pane_ids(&ws, cx)[0];
    right_click(cx, w, ("pane", id));
    pick(cx, w, "New pane down");
    panes_come(cx, &ws, 2);
    assert!(tree(&ws, cx).starts_with("down"), "{}", tree(&ws, cx));
    right_click(cx, w, ("pane", id));
    hover(cx, w, "Arrange");
    pick(cx, w, "Tabs");
    let ws2 = ws.clone();
    let ok = until(cx, move |cx| {
        ws2.read(cx)
            .shown_root()
            .is_some_and(|r| matches!(r.kind, Kind::Tabs { .. }))
    });
    assert!(ok, "{}", tree(&ws, cx));
}

#[gpui_kit::test]
fn closing_a_pane_from_its_menu_asks_first_then_ends_its_session(cx: &mut TestAppContext) {
    let (w, ws, _one) = ready(cx, "e2e-close-pane");
    press(cx, w, "ctrl-shift-o", "cmd-d");
    panes_come(cx, &ws, 2);
    let id = pane_ids(&ws, cx)[1];
    let name = session_of(&ws, id, cx);
    right_click(cx, w, ("pane", id));
    pick(cx, w, "Close");
    assert!(
        sessions().contains(&name),
        "{name} ended before it was confirmed"
    );
    pick(cx, w, "Close");
    panes_come(cx, &ws, 1);
    let gone = name.clone();
    assert!(
        until(cx, move |_| !sessions().contains(&gone)),
        "{name} still runs"
    );
}

#[gpui_kit::test]
fn a_session_renamed_from_its_panes_menu_has_the_new_name(cx: &mut TestAppContext) {
    let (w, ws, _one) = ready(cx, "e2e-rename");
    let id = pane_ids(&ws, cx)[0];
    right_click(cx, w, ("pane", id));
    pick(cx, w, "Rename");
    press(cx, w, "ctrl-a", "cmd-a");
    win(cx, w, |window, cx| window.input("e2e-renamed", cx));
    pick(cx, w, "Rename");
    assert!(
        until(cx, |_| sessions().iter().any(|n| n == "e2e-renamed")),
        "{:?}",
        sessions()
    );
}

#[gpui_kit::test]
fn a_tab_dragged_down_onto_its_own_pane_goes_under_its_group(cx: &mut TestAppContext) {
    let (w, ws, _one) = ready(cx, "e2e-drag");
    press(cx, w, "ctrl-shift-t", "cmd-t");
    panes_come(cx, &ws, 2);
    let r = root(&ws, cx).unwrap();
    let Kind::Tabs { active, tabs } = &r.kind else {
        panic!("{}", outline(&r))
    };
    let (tab, pane) = (tabs[*active].id, tabs[*active].id);
    let (from, to) = win(cx, w, |window, _| {
        let b = window.find(("pane", pane)).bounds();
        let t = window.find(("tab", tab)).bounds();
        (
            t.center(),
            point(b.center().x, b.origin.y + b.size.height * 0.95),
        )
    });
    win(cx, w, |window, cx| window.drag(from, to, cx));
    let ws2 = ws.clone();
    let ok = until(cx, move |cx| {
        ws2.read(cx)
            .shown_root()
            .is_some_and(|r| matches!(r.kind, Kind::Split { across: false, .. }))
    });
    assert!(ok, "{}", tree(&ws, cx));
    assert!(
        heard(&format!("drag: #{tab} onto #{pane}")),
        "no drag on the log"
    );
}

#[gpui_kit::test]
fn a_layout_forked_from_its_tab_is_a_new_one_with_the_same_sessions_and_tabs_and_the_first_kept(
    cx: &mut TestAppContext,
) {
    let (w, ws, _one) = ready(cx, "e2e-fork");
    press(cx, w, "ctrl-shift-t", "cmd-t");
    panes_come(cx, &ws, 2);
    press(cx, w, "ctrl-alt-1", "cmd-1");
    let shown =
        |ws: &Entity<Workspace>, cx: &mut App| ws.read(cx).shown_root().as_ref().and_then(tabs_at);
    let w2 = ws.clone();
    assert!(until(cx, move |cx| shown(&w2, cx) == Some((0, 2))));
    let had: Vec<String> = pane_ids(&ws, cx)
        .into_iter()
        .map(|id| session_of(&ws, id, cx))
        .collect();
    let first = ws.read_with(cx, |w, _| {
        w.cur().and_then(|o| o.view.as_ref()).map(|v| v.lid)
    });
    right_click(cx, w, ("layout-tab", 0usize));
    pick(cx, w, "Fork");
    let ws2 = ws.clone();
    let forked = until(cx, move |cx| {
        let w = ws2.read(cx);
        w.open.len() == 2
            && w.cur()
                .and_then(|o| o.view.as_ref())
                .is_some_and(|v| Some(v.lid) != first)
    });
    assert!(forked, "{}", tree(&ws, cx));
    panes_come(cx, &ws, 2);
    let mut has: Vec<String> = pane_ids(&ws, cx)
        .into_iter()
        .map(|id| session_of(&ws, id, cx))
        .collect();
    let mut had = had;
    had.sort();
    has.sort();
    assert_eq!(has, had);
    assert!(layouts().contains(&"e2e-fork".to_string()));
    assert_eq!(
        cx.update(|cx| shown(&ws, cx)),
        Some((0, 2)),
        "the fork shows the tab this window showed, not the owner's"
    );
}

#[gpui_kit::test]
fn a_layout_not_open_forked_from_its_row_is_a_new_one_with_its_sessions_and_the_first_left(
    cx: &mut TestAppContext,
) {
    let (w, ws, _one) = ready(cx, "e2e-fork-row");
    press(cx, w, "ctrl-shift-o", "cmd-d");
    panes_come(cx, &ws, 2);
    let mut had: Vec<String> = pane_ids(&ws, cx)
        .into_iter()
        .map(|id| session_of(&ws, id, cx))
        .collect();
    right_click(cx, w, ("layout-tab", 0usize));
    pick(cx, w, "Leave");
    let ws2 = ws.clone();
    let host = move |cx: &mut App| {
        let w = ws2.read(cx);
        let l = w.layouts.iter().find(|l| l.name == "e2e-fork-row")?;
        (w.cur().is_none() && l.apps == 0).then(|| l.host.clone())
    };
    let h = host.clone();
    assert!(until(cx, move |cx| h(cx).is_some()), "{}", tree(&ws, cx));
    let host = cx.update(|cx| host(cx)).unwrap();
    right_click(cx, w, SharedString::from(format!("Le2e-fork-row@{host}")));
    pick(cx, w, "Fork");
    panes_come(cx, &ws, 2);
    let mut has: Vec<String> = pane_ids(&ws, cx)
        .into_iter()
        .map(|id| session_of(&ws, id, cx))
        .collect();
    had.sort();
    has.sort();
    assert_eq!(has, had);
    let ws3 = ws.clone();
    let left = until(cx, move |cx| {
        let w = ws3.read(cx);
        w.open.len() == 1
            && w.layouts
                .iter()
                .any(|l| l.name == "e2e-fork-row" && l.apps == 0)
    });
    assert!(left, "the first is not left: {}", tree(&ws, cx));
}

#[gpui_kit::test]
fn leaving_a_layout_from_its_tab_keeps_it_and_its_sessions(cx: &mut TestAppContext) {
    let (w, ws, _one) = ready(cx, "e2e-leave-layout");
    let name = session_of(&ws, pane_ids(&ws, cx)[0], cx);
    right_click(cx, w, ("layout-tab", 0usize));
    pick(cx, w, "Leave");
    let ws2 = ws.clone();
    assert!(
        until(cx, move |cx| ws2.read(cx).cur().is_none()),
        "{}",
        tree(&ws, cx)
    );
    assert!(layouts().contains(&"e2e-leave-layout".to_string()));
    assert!(sessions().contains(&name));
}

#[gpui_kit::test]
fn closing_a_layout_from_its_tab_asks_first_then_ends_it_and_keeps_its_sessions(
    cx: &mut TestAppContext,
) {
    let (w, ws, _one) = ready(cx, "e2e-close-layout");
    let name = session_of(&ws, pane_ids(&ws, cx)[0], cx);
    right_click(cx, w, ("layout-tab", 0usize));
    pick(cx, w, "Close");
    assert!(
        layouts().contains(&"e2e-close-layout".to_string()),
        "closed before it was confirmed"
    );
    pick(cx, w, "Close");
    assert!(
        until(cx, |_| !layouts().contains(&"e2e-close-layout".to_string())),
        "{:?}",
        layouts()
    );
    assert!(sessions().contains(&name), "{name} ended with its layout");
}

#[gpui_kit::test]
fn new_layout_on_the_layouts_heading_opens_one_with_a_shell_in_it(cx: &mut TestAppContext) {
    let (w, ws, _one) = ready(cx, "e2e-new-layout");
    let first = cx.update(|cx| ws.read(cx).cur().unwrap().id);
    right_click(cx, w, "layouts");
    pick(cx, w, "New layout");
    let ws2 = ws.clone();
    let ok = until(cx, move |cx| {
        let w = ws2.read(cx);
        w.open.len() == 2 && w.cur().is_some_and(|o| o.id != first) && panes(&ws2, cx) == 1
    });
    assert!(ok, "{}", tree(&ws, cx));
}

/// gui.toml and gui-state.toml as a test leaves them, put back as they were when it ends
struct Kept(Vec<(PathBuf, Option<String>)>);

impl Kept {
    fn now() -> Kept {
        let dir = daemon().join(".delish");
        Kept(
            ["gui.toml", "gui-state.toml"]
                .into_iter()
                .map(|f| (dir.join(f), std::fs::read_to_string(dir.join(f)).ok()))
                .collect(),
        )
    }
}

impl Drop for Kept {
    fn drop(&mut self) {
        for (path, text) in &self.0 {
            match text {
                Some(t) => std::fs::write(path, t).unwrap(),
                None => {
                    let _ = std::fs::remove_file(path);
                }
            }
        }
    }
}

#[gpui_kit::test]
fn a_setting_picked_from_the_menu_is_kept_in_gui_toml_and_one_written_there_is_drawn(
    cx: &mut TestAppContext,
) {
    let (w, _ws, _one) = ready(cx, "e2e-settings");
    let _kept = Kept::now();
    let dir = daemon().join(".delish");
    std::fs::write(dir.join("gui-state.toml"), "width = 300\n").unwrap();
    win(cx, w, |window, cx| window.click("menu", cx));
    cx.run_until_parked();
    hover(cx, w, "Theme");
    pick(cx, w, "Light");
    let toml = std::fs::read_to_string(dir.join("gui.toml")).unwrap();
    assert!(toml.contains("theme = \"light\""), "{toml}");
    assert_eq!(
        cx.update(|cx| look::get(cx).appearance),
        look::Appearance::Light
    );
    win(cx, w, |window, cx| window.click("menu", cx));
    cx.run_until_parked();
    hover(cx, w, "Panel");
    pick(cx, w, "Right");
    let toml = std::fs::read_to_string(dir.join("gui.toml")).unwrap();
    assert!(
        toml.contains("theme = \"light\"") && toml.contains("side = \"right\""),
        "{toml}"
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("gui-state.toml")).unwrap(),
        "width = 300\n"
    );

    std::thread::sleep(Duration::from_millis(20));
    std::fs::write(dir.join("gui.toml"), "theme = \"dark\"\nsize = 15\n").unwrap();
    cx.executor().advance_clock(Duration::from_secs(3));
    let ok = until(cx, |cx| {
        let l = look::get(cx);
        l.appearance == look::Appearance::Dark && l.size == 15 && l.side == look::Side::Left
    });
    assert!(ok, "gui.toml's edit was not drawn");
}
