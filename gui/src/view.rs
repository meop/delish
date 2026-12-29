//! What the window draws: the list, the layouts' bar, and the layout shown, its splits, tab groups and panes.

use delish::layout::{Edit, Kind, Leaf, Node, NodeId, WHOLE};
use gpui_kit::component::menu::ContextMenuExt as _;
use gpui_kit::component::{InteractiveElementExt as _, TitleBar};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::look::{self, Palette};
use crate::menus::{self, item};
use crate::{Carried, Carrying, Dragging, Open, SplitDrag, Workspace, Zone, side, zone_at};

/// the height of a tab bar's row, and of a pane's header
const BAR: f32 = 24.;
/// the height of the window's top row, the list's buttons, the layouts' tabs and the window's own
pub const TOP: f32 = 32.;
/// room for macOS's traffic lights, which sit over the top row's start
const LIGHTS: f32 = 76.;

impl Workspace {
    fn node_el(&self, o: &Open, n: &Node, in_tab: bool, cx: &mut Context<Self>) -> AnyElement {
        match &n.kind {
            Kind::Pane(leaf) => self.pane_el(o, n.id, leaf, in_tab, cx),
            Kind::Split { across, parts, .. } => {
                let p = look::palette(cx);
                let shares = o.shares(n.id).unwrap_or_default();
                let (split, across) = (n.id, *across);
                let mut group = div().id(("split", split)).size_full().flex();
                group = if across {
                    group.flex_row()
                } else {
                    group.flex_col()
                };
                for (i, part) in parts.iter().enumerate() {
                    if i > 0 {
                        group = group.child(divider(split, i - 1, across, p));
                    }
                    let f = shares.get(i).copied().unwrap_or(WHOLE) as f32 / WHOLE as f32;
                    let cell = div()
                        .flex_shrink(1.)
                        .min_w_0()
                        .min_h_0()
                        .overflow_hidden()
                        .child(self.node_el(o, part, false, cx));
                    group = group.child(if across {
                        cell.h_full().w(relative(f))
                    } else {
                        cell.w_full().h(relative(f))
                    });
                }
                group
                    .on_drag_move(cx.listener(move |w, e: &DragMoveEvent<SplitDrag>, _, cx| {
                        let d = *e.drag(cx);
                        if d.split != split {
                            return;
                        }
                        let (pos, b) = (e.event.position, e.bounds);
                        let at = if across {
                            (pos.x - b.origin.x) / b.size.width
                        } else {
                            (pos.y - b.origin.y) / b.size.height
                        };
                        w.dragging(d, at, cx);
                    }))
                    .on_drop(cx.listener(|w, d: &SplitDrag, _, cx| w.dropped(*d, cx)))
                    .into_any_element()
            }
            Kind::Tabs { active, tabs } => {
                let p = look::palette(cx);
                let group = n.id;
                let mut bar = div()
                    .flex()
                    .flex_none()
                    .h(px(BAR))
                    .items_center()
                    .bg(rgb(p.panel))
                    .text_sm()
                    .text_color(rgb(p.dim));
                let ws = cx.entity().downgrade();
                for (i, t) in tabs.iter().enumerate() {
                    let shown = i == *active;
                    let stirred = !shown && self.stirred(o, t, cx);
                    let tab = t.id;
                    let focused = o.focused == Some(tab);
                    let title = match &t.kind {
                        Kind::Pane(leaf) => pane_title(o, tab, leaf, cx),
                        _ => match active_pane(t, o.focused) {
                            Some((id, leaf)) => pane_title(o, id, leaf, cx),
                            None => String::new(),
                        },
                    };
                    let carried = match &t.kind {
                        Kind::Pane(leaf) => Carried::Pane {
                            node: tab,
                            leaf: leaf.clone(),
                            oid: o.id,
                        },
                        _ => Carried::Section {
                            node: t.clone(),
                            from: Some(tab),
                            oid: o.id,
                        },
                    };
                    let label = carried.label();
                    let is_pane = matches!(t.kind, Kind::Pane(_));
                    let ws = ws.clone();
                    bar = bar.child(
                        div()
                            .id(("tab", tab))
                            .test_support()
                            .flex()
                            .items_center()
                            .h_full()
                            .gap_1()
                            .px_2()
                            .min_w_0()
                            .cursor_pointer()
                            .when(shown, |d| d.bg(rgb(p.bg)).text_color(rgb(p.fg)))
                            .when(shown && focused, |d| {
                                d.border_t_2().border_color(rgb(p.accent))
                            })
                            .hover(|s| s.bg(rgb(p.hover)))
                            .when(stirred, |d| {
                                d.child(div().text_color(rgb(p.stirred)).child("•"))
                            })
                            .child(div().truncate().child(title))
                            .on_click(cx.listener(move |w, _, _, cx| {
                                w.edit(Edit::Show {
                                    tabs: group,
                                    index: i as u32,
                                });
                                cx.notify();
                            }))
                            .on_drag(carried, move |_, _, _, cx| {
                                cx.new(|_| Carrying(label.clone()))
                            })
                            .drag_over::<Carried>(move |s, _, _, _| {
                                s.border_l_2().border_color(rgb(p.accent))
                            })
                            .on_drop(cx.listener(move |w, c: &Carried, window, cx| {
                                cx.stop_propagation();
                                w.drop_on_tab(group, i, tab, c, window, cx)
                            }))
                            .context_menu(move |menu, window, cx| {
                                if is_pane {
                                    menus::pane_menu(menu, &ws, tab, window, cx)
                                } else {
                                    menus::group_menu(menu, &ws, tab, window, cx)
                                }
                            }),
                    );
                }
                let body = tabs
                    .get(*active)
                    .map(|t| self.node_el(o, t, true, cx))
                    .unwrap_or_else(|| div().into_any_element());
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .child(bar)
                    .child(div().flex_1().min_h_0().child(body))
                    .into_any_element()
            }
        }
    }

    /// whether a pane in the node wrote while hidden
    fn stirred(&self, o: &Open, n: &Node, cx: &App) -> bool {
        n.leaves()
            .iter()
            .any(|(id, _)| o.panes.get(id).is_some_and(|p| p.read(cx).stirred))
    }

    /// a pane: its session, under a header with its name unless it is a tab, whose tab names it
    fn pane_el(
        &self,
        o: &Open,
        id: NodeId,
        leaf: &Leaf,
        in_tab: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = look::palette(cx);
        let focused = o.focused == Some(id);
        let title = pane_title(o, id, leaf, cx);
        let carried = Carried::Pane {
            node: id,
            leaf: leaf.clone(),
            oid: o.id,
        };
        let dragged_title = title.clone();
        let header = (!in_tab).then(|| {
            div()
                .id(("header", id))
                .test_support()
                .flex()
                .flex_none()
                .h(px(BAR))
                .items_center()
                .px_2()
                .bg(rgb(if focused { p.raised } else { p.panel }))
                .text_color(rgb(if focused { p.fg } else { p.dim }))
                .text_sm()
                .on_drag(carried, move |_, _, _, cx| {
                    cx.new(|_| Carrying(dragged_title.clone()))
                })
                .child(div().min_w_0().truncate().child(title))
        });
        let body = match o.panes.get(&id) {
            Some(pane) => div().flex_1().min_h_0().child(pane.clone()),
            None => div().flex_1(),
        };
        let zone = self.zone.filter(|(z, _)| *z == id).map(|(_, z)| z);
        let ws = cx.entity().downgrade();
        div()
            .id(("pane", id))
            .test_support()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .capture_any_mouse_down(cx.listener(move |w, _, _, cx| {
                if let Some(o) = w.cur_mut()
                    && o.focused != Some(id)
                {
                    o.focused = Some(id);
                    cx.notify();
                }
            }))
            .on_drag_move(cx.listener(move |w, e: &DragMoveEvent<Carried>, _, cx| {
                let (pos, b) = (e.event.position, e.bounds);
                let here = if b.contains(&pos) {
                    let x = (pos.x - b.origin.x) / b.size.width;
                    let y = (pos.y - b.origin.y) / b.size.height;
                    Some((id, zone_at(x, y)))
                } else {
                    None
                };
                if here.is_some() && w.zone != here {
                    w.zone = here;
                    cx.notify();
                } else if here.is_none() && w.zone.is_some_and(|(z, _)| z == id) {
                    w.zone = None;
                    cx.notify();
                }
            }))
            .on_drop(cx.listener(move |w, c: &Carried, window, cx| w.drop_on(id, c, window, cx)))
            .children(header)
            .child(body)
            .when_some(zone, |d, z| d.child(zone_shade(z, p)))
            .context_menu(move |menu, window, cx| menus::pane_menu(menu, &ws, id, window, cx))
            .into_any_element()
    }

    /// the layouts open in the window, a tab each, dragged to reorder them; a layout, section or session dropped on
    /// the bar is opened in a tab of its own
    fn layouts_bar(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let p = look::palette(cx);
        let ws = cx.entity().downgrade();
        let mut bar = div()
            .id("layouts-bar")
            .flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .items_center()
            .when(self.over_bar, |d| d.bg(rgb(p.raised)))
            .text_sm()
            .text_color(rgb(p.dim));
        for (i, o) in self.open.iter().enumerate() {
            let shown = i == self.shown;
            let id = o.id;
            let named = o.named();
            let ws = ws.clone();
            let title = o.title();
            let carried = named
                .clone()
                .map(|(name, host)| Carried::Layout { name, host });
            bar = bar.child(
                div()
                    .id(("layout-tab", id as usize))
                    .test_support()
                    .flex()
                    .items_center()
                    .h_full()
                    .gap_2()
                    .px_3()
                    .min_w_0()
                    .cursor_pointer()
                    .when(shown, |d| {
                        d.bg(rgb(p.bg))
                            .text_color(rgb(p.fg))
                            .border_b_2()
                            .border_color(rgb(p.accent))
                    })
                    .hover(|s| s.bg(rgb(p.hover)))
                    .child(div().truncate().child(o.title()))
                    .when(o.away.is_some(), |d| {
                        d.child(div().text_color(rgb(p.bad)).child("•"))
                    })
                    .on_click(cx.listener(move |w, _, window, cx| w.show_layout(i, window, cx)))
                    .when_some(carried, |d, c| {
                        d.on_drag(c, move |_, _, _, cx| cx.new(|_| Carrying(title.clone())))
                    })
                    .drag_over::<Carried>(move |s, _, _, _| {
                        s.border_l_2().border_color(rgb(p.accent))
                    })
                    .on_drop(cx.listener(move |w, c: &Carried, window, cx| {
                        cx.stop_propagation();
                        w.over_bar = false;
                        let open = match c {
                            Carried::Layout { name, host } => w
                                .open
                                .iter()
                                .find(|o| o.named() == Some((name.clone(), host.clone())))
                                .map(|o| o.id),
                            _ => None,
                        };
                        match open {
                            Some(oid) => w.move_layout(oid, i, cx),
                            None => w.open_layout(c.wanted(), Vec::new(), window, cx),
                        }
                    }))
                    .context_menu(move |menu, window, cx| match named.clone() {
                        Some((name, host)) => {
                            menus::layout_menu(menu, &ws, &name, &host, Some(id), window, cx)
                        }
                        None => {
                            menus::opened(cx);
                            menu.item(item("Leave", &ws, move |w, window, cx| {
                                w.leave_layout(id, window, cx)
                            }))
                        }
                    }),
            );
        }
        bar.child(self.drag_strip("drag-tabs", cx))
            .on_drag_move(cx.listener(|w, e: &DragMoveEvent<Carried>, _, cx| {
                let over = e.bounds.contains(&e.event.position);
                if over != w.over_bar {
                    w.over_bar = over;
                    cx.notify();
                }
            }))
            .on_drop(cx.listener(|w, c: &Carried, window, cx| {
                w.over_bar = false;
                w.open_layout(c.wanted(), Vec::new(), window, cx)
            }))
    }

    /// what went wrong, last: a line under the layout, gone when clicked
    fn status(&self, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        let p = look::palette(cx);
        let away = self.cur().and_then(|o| {
            o.away
                .as_ref()
                .map(|why| format!("{} is out of reach, its last view shown: {why}", o.title()))
        });
        let lines: Vec<String> = self
            .unlisted
            .iter()
            .chain(&away)
            .chain(&self.said)
            .cloned()
            .collect();
        (!lines.is_empty()).then(|| {
            div()
                .id("status")
                .flex_none()
                .px_2()
                .py_1()
                .bg(rgb(p.panel))
                .border_t_1()
                .border_color(rgb(p.line))
                .text_sm()
                .text_color(rgb(p.bad))
                .cursor_pointer()
                .children(lines.into_iter().map(|l| div().truncate().child(l)))
                .on_click(cx.listener(|w, _, _, cx| {
                    w.said = None;
                    cx.notify();
                }))
        })
    }
}

/// minimize, maximize and close, drawn by the window on Windows and Linux; macOS has its traffic lights
fn window_controls() -> Option<impl IntoElement> {
    (!cfg!(target_os = "macos")).then(|| {
        TitleBar::new()
            .pl(px(0.))
            .h(px(TOP))
            .border_b(px(0.))
            .bg(gpui_kit::transparent_black())
            // on Linux the drawn close button closes the window without asking it first
            .on_close_window(|_, window, cx| {
                crate::keep_place(window, cx);
                window.remove_window();
            })
    })
}

impl Workspace {
    /// empty room in the top row, which moves the window, and maximizes it when clicked twice
    pub fn drag_strip(&self, id: &'static str, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id(id)
            .flex_1()
            .min_w(px(24.))
            .h_full()
            .window_control_area(WindowControlArea::Drag)
            .on_double_click(|_, window, _| {
                if cfg!(target_os = "macos") {
                    window.titlebar_double_click()
                } else if cfg!(target_os = "linux") {
                    window.zoom_window()
                }
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|w, _, _, _| w.moving_window = true),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|w, _, _, _| w.moving_window = false),
            )
            .on_mouse_move(cx.listener(|w, e: &MouseMoveEvent, window, _| {
                if e.pressed_button != Some(MouseButton::Left) {
                    w.moving_window = false;
                } else if std::mem::take(&mut w.moving_window) && !cfg!(target_os = "windows") {
                    window.start_window_move();
                }
            }))
    }

    /// the side panel's buttons, as wide as the panel when it is shown on the left; on the right, they sit by the
    /// window's own buttons
    fn toolbar(&self, right: bool, cx: &mut Context<Self>) -> Div {
        let bar = div()
            .flex()
            .flex_none()
            .h_full()
            .items_center()
            .gap_1()
            .px_1()
            .when(cfg!(target_os = "macos") && !right, |d| d.pl(px(LIGHTS)))
            .children(self.list_buttons(cx));
        if self.sidebar_shown && !right {
            bar.w(px(self.sidebar_w + 4.))
                .border_r_1()
                .border_color(rgb(look::palette(cx).line))
                .child(self.drag_strip("drag-list", cx))
        } else {
            bar
        }
    }
}

/// a pane's name as it is now, and its host
fn pane_title(o: &Open, id: NodeId, leaf: &Leaf, cx: &App) -> String {
    match o.panes.get(&id) {
        Some(p) => {
            let p = p.read(cx);
            format!("{}@{}", p.name, p.host)
        }
        None => format!("{}: joining…", leaf.label),
    }
}

/// the pane a group's tab is named for: the focused one when it is in the group, else the first shown
fn active_pane(n: &Node, focused: Option<NodeId>) -> Option<(NodeId, &Leaf)> {
    let leaves = n.leaves();
    if let Some(hit) = leaves.iter().find(|(id, _)| Some(*id) == focused) {
        return Some(*hit);
    }
    fn shown(n: &Node) -> Option<(NodeId, &Leaf)> {
        match &n.kind {
            Kind::Pane(leaf) => Some((n.id, leaf)),
            Kind::Split { parts, .. } => parts.first().and_then(shown),
            Kind::Tabs { active, tabs } => tabs.get(*active).and_then(shown),
        }
    }
    shown(n)
}

/// the part of a pane a drop in its zone would take, shaded
fn zone_shade(z: Zone, p: &Palette) -> Div {
    let d = div().absolute().bg(look::hsla(p.accent).opacity(0.25));
    match z {
        Zone::Left => d.left_0().top_0().bottom_0().w(relative(0.5)),
        Zone::Right => d.right_0().top_0().bottom_0().w(relative(0.5)),
        Zone::Top => d.left_0().right_0().top_0().h(relative(0.5)),
        Zone::Bottom => d.left_0().right_0().bottom_0().h(relative(0.5)),
        Zone::Middle => d.inset_0(),
    }
}

/// a divider between two parts of a split, dragged to share their room differently
fn divider(split: NodeId, part: usize, across: bool, p: &Palette) -> impl IntoElement {
    let d = div()
        .id(SharedString::from(format!("divider-{split}-{part}")))
        .flex_none()
        .bg(rgb(p.line))
        .hover(|s| s.bg(rgb(p.accent)));
    let d = if across {
        d.w(px(4.)).h_full().cursor(CursorStyle::ResizeLeftRight)
    } else {
        d.h(px(4.)).w_full().cursor(CursorStyle::ResizeUpDown)
    };
    d.on_drag(SplitDrag { split, part }, |_, _, _, cx| {
        cx.new(|_| Dragging)
    })
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !cx.has_active_drag() {
            self.zone = None;
            self.over_bar = false;
            self.row_drop = None;
        }
        let right = look::get(cx).side == look::Side::Right;
        if window.focused(cx).is_none() {
            window.focus(&self.focus_handle, cx);
        }
        let p = look::palette(cx);
        let body = match self.cur() {
            Some(o) if o.root().is_some() => {
                let root = o.root().cloned().expect("a root");
                self.node_el(o, &root, false, cx)
            }
            cur => div()
                .id("empty")
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .text_color(rgb(p.dim))
                .child(match cur {
                    Some(o) if o.view.is_some() => "",
                    Some(_) => "joining a layout…",
                    None => "right-click for a new layout",
                })
                .on_drop(cx.listener(|w, c: &Carried, window, cx| w.drop_in_empty(c, window, cx)))
                .context_menu({
                    let (ws, open) = (cx.entity().downgrade(), cur.is_some());
                    move |menu, _, cx| menus::empty_menu(menu, &ws, open, cx)
                })
                .into_any_element(),
        };
        let side = self.sidebar_shown.then(|| {
            let edge = div()
                .id("sidebar-edge")
                .flex_none()
                .w(px(4.))
                .h_full()
                .bg(rgb(p.line))
                .hover(|s| s.bg(rgb(p.accent)))
                .cursor(CursorStyle::ResizeLeftRight)
                .on_drag(side::SideDrag, |_, _, _, cx| cx.new(|_| Dragging))
                .on_double_click(cx.listener(|w, _, _, cx| {
                    w.sidebar_w = look::WIDTH;
                    look::keep(|st| st.width = None);
                    cx.notify();
                }));
            let panel = div().flex().flex_none().h_full();
            if right {
                panel.child(edge).child(self.sidebar(window, cx))
            } else {
                panel.child(self.sidebar(window, cx)).child(edge)
            }
        });
        let layout = div()
            .flex()
            .flex_col()
            .flex_1()
            .h_full()
            .min_w_0()
            .child(div().flex_1().min_h_0().child(body))
            .children(self.status(cx));
        let top = div()
            .flex()
            .flex_none()
            .h(px(TOP))
            .items_center()
            .bg(rgb(p.panel))
            .border_b_1()
            .border_color(rgb(p.line))
            .when(!right, |d| d.child(self.toolbar(false, cx)))
            .child(
                self.layouts_bar(cx)
                    .when(cfg!(target_os = "macos") && right, |d| d.pl(px(LIGHTS))),
            )
            .when(right, |d| d.child(self.toolbar(true, cx)))
            .children(window_controls());
        div()
            .id("workspace")
            .track_focus(&self.focus_handle)
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(p.bg))
            .text_color(rgb(p.fg))
            .capture_key_down(cx.listener(|w, e: &KeyDownEvent, window, cx| {
                if let Some(a) = look::get(cx).keys.action(&e.keystroke) {
                    w.shortcut(a, window, cx);
                    window.prevent_default();
                    cx.stop_propagation();
                }
            }))
            .on_drag_move(
                cx.listener(move |w, e: &DragMoveEvent<side::SideDrag>, _, cx| {
                    let (b, x) = (e.bounds, e.event.position.x);
                    let width = if right {
                        b.origin.x + b.size.width - x
                    } else {
                        x - b.origin.x
                    };
                    w.sidebar_w = f32::from(width).clamp(side::WIDTH.0, side::WIDTH.1);
                    cx.notify();
                }),
            )
            .on_drop(cx.listener(|w, _: &side::SideDrag, _, _| {
                let width = w.sidebar_w;
                look::keep(|st| st.width = Some(width))
            }))
            .child(top)
            .child(if right {
                div().flex().flex_1().min_h_0().child(layout).children(side)
            } else {
                div().flex().flex_1().min_h_0().children(side).child(layout)
            })
    }
}

#[cfg(test)]
mod tests {
    use super::active_pane;
    use delish::layout::{Kind, Leaf, Node};

    fn pane(id: u32, n: u8) -> Node {
        Node {
            id,
            name: String::new(),
            kind: Kind::Pane(Leaf {
                sid: [n; 16],
                host: [1; 32],
                label: format!("s{n}"),
            }),
        }
    }

    #[test]
    fn a_groups_tab_is_named_for_its_focused_pane_else_the_first_shown() {
        let group = Node {
            id: 9,
            name: String::new(),
            kind: Kind::Split {
                across: true,
                parts: vec![
                    Node {
                        id: 8,
                        name: String::new(),
                        kind: Kind::Tabs {
                            active: 1,
                            tabs: vec![pane(1, 1), pane(2, 2)],
                        },
                    },
                    pane(3, 3),
                ],
                sizes: vec![500, 500],
            },
        };
        let label = |f| active_pane(&group, f).map(|(_, l)| l.label.clone());
        assert_eq!(label(Some(3)).as_deref(), Some("s3"));
        assert_eq!(label(None).as_deref(), Some("s2"), "the tab shown");
        assert_eq!(label(Some(77)).as_deref(), Some("s2"), "focus elsewhere");
    }
}
