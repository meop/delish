//! The list beside the layouts: two trees alike. LAYOUTS holds each layout, one open in the window as it is laid out
//! (its splits, tab groups and panes nested), any other by its sessions. SESSIONS holds every session by its host.
//! Each row folds, opens, is dragged into a layout and has a menu of its own.

use std::collections::HashSet;

use delish::layout::{Edit, Kind, Node, NodeId};
use delish::msg::{Key, Msg, Sid, Size};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenu};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, IconName, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::link::Target;
use crate::look::{self, Palette};
use crate::menus::{self, ask_name, confirm, item};
use crate::owner::Want;
use crate::{Carried, Carrying, Listed, Open, Place, Workspace};

/// the narrowest and widest the list is dragged to
pub const WIDTH: (f32, f32) = (160., 640.);
const ROW: f32 = 22.;
const INDENT: f32 = 14.;

/// what the list's edge carries while it is dragged
#[derive(Clone, Copy)]
pub struct SideDrag;

/// how a session is closed: through its pane, or by its sid on its host
#[derive(Clone, Copy)]
pub enum Closing {
    Pane(NodeId),
    Listed(Sid, Key),
}

/// the tab groups to switch, and to which tab, for the pane `id` to be shown
pub fn shows(root: &Node, id: NodeId) -> Vec<(NodeId, u32)> {
    fn go(n: &Node, id: NodeId, out: &mut Vec<(NodeId, u32)>) -> bool {
        if n.id == id {
            return true;
        }
        for (i, c) in n.children().iter().enumerate() {
            if go(c, id, out) {
                if let Kind::Tabs { active, .. } = &n.kind
                    && *active != i
                {
                    out.push((n.id, i as u32));
                }
                return true;
            }
        }
        false
    }
    let mut out = Vec::new();
    go(root, id, &mut out);
    out
}

/// the first pane on the session
pub fn pane_of(root: &Node, sid: Sid) -> Option<NodeId> {
    root.leaves()
        .into_iter()
        .find(|(_, l)| l.sid == sid)
        .map(|(id, _)| id)
}

/// the word a group's row starts with
pub fn kind_word(k: &Kind) -> &'static str {
    match k {
        Kind::Pane(_) => "",
        Kind::Split { across: true, .. } => "across",
        Kind::Split { across: false, .. } => "down",
        Kind::Tabs { .. } => "tabs",
    }
}

pub fn icon_button(id: impl Into<ElementId>, icon: IconName, p: &Palette) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(20.))
        .rounded_sm()
        .cursor_pointer()
        .text_color(rgb(p.dim))
        .hover(|s| s.bg(rgb(p.hover)).text_color(rgb(p.fg)))
        .child(Icon::new(icon).size_3p5())
}

pub fn tip(text: String) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    move |window, cx| Tooltip::new(text.clone()).build(window, cx)
}

impl Workspace {
    fn is_folded(&self, key: &str, default: bool) -> bool {
        self.folded.get(key).copied().unwrap_or(default)
    }

    fn fold(&mut self, key: &str, default: bool, cx: &mut Context<Self>) {
        let now = !self.is_folded(key, default);
        self.folded.insert(key.to_string(), now);
        cx.notify();
    }

    /// a row of a tree: indented by its depth, with a chevron when it holds rows, which folds it
    fn row(
        &self,
        key: &str,
        depth: usize,
        fold: Option<(bool, bool)>,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let chevron = match fold {
            Some((folded, default)) => {
                let k = key.to_string();
                div()
                    .id(SharedString::from(format!("{key}/fold")))
                    .flex()
                    .flex_none()
                    .items_center()
                    .w(px(14.))
                    .text_color(rgb(p.dim))
                    .child(
                        Icon::new(if folded {
                            IconName::ChevronRight
                        } else {
                            IconName::ChevronDown
                        })
                        .size_3(),
                    )
                    .on_click(cx.listener(move |w, _, _, cx| {
                        cx.stop_propagation();
                        w.fold(&k, default, cx)
                    }))
            }
            None => div()
                .id(SharedString::from(format!("{key}/leaf")))
                .flex_none()
                .w(px(14.)),
        };
        div()
            .id(SharedString::from(key.to_string()))
            .flex()
            .flex_none()
            .items_center()
            .h(px(ROW))
            .pl(px(4. + INDENT * depth as f32))
            .pr_1()
            .gap_1()
            .min_w_0()
            .cursor_pointer()
            .hover(|s| s.bg(rgb(p.hover)))
            .child(chevron)
    }

    /// a tree's head: its name, folding it, and what it adds
    fn heading(
        &self,
        key: &'static str,
        label: &'static str,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> (Stateful<Div>, bool) {
        let folded = self.is_folded(key, false);
        let row = self
            .row(key, 0, Some((folded, false)), p, cx)
            .mt_2()
            .text_xs()
            .font_weight(FontWeight::BOLD)
            .text_color(rgb(p.heading))
            .child(div().flex_1().child(label))
            .on_click(cx.listener(move |w, _, _, cx| w.fold(key, false, cx)));
        (row, folded)
    }

    /// the list: its bar, then the two trees
    pub fn sidebar(&self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let p = look::palette(cx);
        let mut list = div()
            .id("list")
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .pb_2();
        let (head, folded) = self.heading("layouts", "LAYOUTS", p, cx);
        list = list.child(
            head.child(
                icon_button("new-layout", IconName::Plus, p)
                    .tooltip(tip("New layout".into()))
                    .on_click(cx.listener(|w, _, window, cx| {
                        cx.stop_propagation();
                        w.new_layout(window, cx)
                    })),
            ),
        );
        if !folded {
            for l in self.layouts.clone() {
                list = list.children(self.layout_rows(&l, p, cx));
            }
        }
        let (head, folded) = self.heading("sessions", "SESSIONS", p, cx);
        list = list.child(head);
        if !folded {
            let mine: HashSet<Sid> = self
                .shown_root()
                .map(|r| r.leaves().iter().map(|(_, l)| l.sid).collect())
                .unwrap_or_default();
            for host in self.hosts.clone() {
                list = list.child(self.host_row(&host, p, cx));
                if self.is_folded(&format!("H{host}"), false) {
                    continue;
                }
                for s in self.listed.iter().filter(|s| s.host == host).cloned() {
                    let here = mine.contains(&s.sid);
                    list = list.child(self.session_row(s, &format!("H{host}"), 2, here, p, cx));
                }
            }
        }
        div()
            .flex()
            .flex_col()
            .flex_none()
            .w(px(self.sidebar_w))
            .h_full()
            .bg(rgb(p.panel))
            .text_color(rgb(p.fg))
            .text_sm()
            .child(self.toolbar(false, window, cx))
            .child(list)
    }

    /// the list folded away: its bar alone, standing
    pub fn folded_sidebar(&self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let p = look::palette(cx);
        div()
            .flex_none()
            .w(px(28.))
            .h_full()
            .bg(rgb(p.panel))
            .child(self.toolbar(true, window, cx))
    }

    /// the list's bar: the button folding it away or back, then ☰
    fn toolbar(&self, folded: bool, _: &mut Window, cx: &mut Context<Self>) -> Div {
        let p = look::palette(cx);
        let ws = cx.entity().downgrade();
        let toggle = icon_button(
            "toggle-list",
            if folded {
                IconName::PanelLeftOpen
            } else {
                IconName::PanelLeftClose
            },
            p,
        )
        .tooltip(tip(if folded {
            "Show the list"
        } else {
            "Hide the list"
        }
        .into()))
        .on_click(cx.listener(|w, _, _, cx| {
            w.sidebar_shown = !w.sidebar_shown;
            cx.notify();
        }));
        let menu = Button::new("menu")
            .icon(IconName::Menu)
            .ghost()
            .xsmall()
            .dropdown_menu(move |menu, window, cx| menus::main_menu(menu, &ws, window, cx));
        let bar = div().flex().flex_none().items_center().gap_1().p_1();
        if folded {
            bar.flex_col().child(toggle).child(menu)
        } else {
            bar.h(px(28.)).child(toggle).child(menu)
        }
    }

    /// a layout's row, and below it, unless folded, its tree when it is open in the window, else its sessions
    fn layout_rows(
        &self,
        l: &crate::ListedLayout,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let open = self
            .open
            .iter()
            .position(|o| o.named() == Some((l.name.clone(), l.host.clone())));
        let shown = open == Some(self.shown) && open.is_some();
        let key = format!("L{}@{}", l.name, l.host);
        let folded = self.is_folded(&key, open.is_none());
        let has = open.is_some_and(|i| self.open[i].root().is_some()) || !l.sids.is_empty();
        let (name, host) = (l.name.clone(), l.host.clone());
        let ws = cx.entity().downgrade();
        let carried = Carried::Layout {
            name: name.clone(),
            host: host.clone(),
        };
        let label = carried.label();
        let default = open.is_none();
        let open_id = open.map(|i| self.open[i].id);
        let mut out = vec![
            self.row(&key, 1, has.then_some((folded, default)), p, cx)
                .when(shown, |d| d.bg(rgb(p.raised)))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .when(open.is_some(), |d| d.font_weight(FontWeight::BOLD))
                        .child(label.clone()),
                )
                .child(
                    div()
                        .flex_none()
                        .text_xs()
                        .text_color(rgb(p.dim))
                        .child(crate::apps_shown(l.apps)),
                )
                .on_click(cx.listener(move |w, _, window, cx| {
                    let want = Want::Join {
                        name: name.clone(),
                        host: Some(host.clone()),
                    };
                    w.open_layout(want, Vec::new(), window, cx)
                }))
                .on_drag(carried, move |_, _, _, cx| {
                    cx.new(|_| Carrying(label.clone()))
                })
                .context_menu({
                    let (name, host) = (l.name.clone(), l.host.clone());
                    move |menu, _, _| layout_menu(menu, &ws, &name, &host, open_id)
                })
                .into_any_element(),
        ];
        if folded {
            return out;
        }
        match open {
            Some(i) => {
                let o = &self.open[i];
                if let Some(root) = o.root().cloned() {
                    self.node_rows(o, i == self.shown, &root, 2, p, cx, &mut out);
                }
            }
            None => {
                let mut seen = HashSet::new();
                for sid in l.sids.iter().filter(|s| seen.insert(**s)) {
                    if let Some(s) = self.listed.iter().find(|s| s.sid == *sid).cloned() {
                        let row = self.session_row(s, &key, 2, false, p, cx);
                        out.push(row.into_any_element());
                    }
                }
            }
        }
        out
    }

    /// a node of an open layout's tree, and what it holds unless folded
    #[allow(clippy::too_many_arguments)]
    fn node_rows(
        &self,
        o: &Open,
        shown: bool,
        n: &Node,
        depth: usize,
        p: &Palette,
        cx: &mut Context<Self>,
        out: &mut Vec<AnyElement>,
    ) {
        let key = format!("N{}-{}", o.id, n.id);
        let ws = cx.entity().downgrade();
        let id = n.id;
        let oid = o.id;
        let hidden = o.root().map(crate::hidden_leaves).unwrap_or_default();
        match &n.kind {
            Kind::Pane(leaf) => {
                let name = o
                    .panes
                    .get(&id)
                    .map_or_else(|| leaf.label.clone(), |pane| pane.read(cx).name.clone());
                let visible = shown && !hidden.contains(&id);
                let focused = shown && o.focused == Some(id);
                let carried = if shown {
                    Carried::Pane {
                        node: id,
                        leaf: leaf.clone(),
                    }
                } else {
                    Carried::Session(leaf.clone())
                };
                let label = name.clone();
                out.push(
                    self.row(&key, depth, None, p, cx)
                        .text_color(rgb(if visible { p.fg } else { p.dim }))
                        .when(focused, |d| d.bg(rgb(p.raised)))
                        .child(div().flex_1().min_w_0().truncate().child(name))
                        .on_click(
                            cx.listener(move |w, _, window, cx| w.show_in(oid, id, window, cx)),
                        )
                        .on_drag(carried, move |_, _, _, cx| {
                            cx.new(|_| Carrying(label.clone()))
                        })
                        .context_menu(move |menu, window, cx| {
                            if shown {
                                menus::pane_menu(menu, &ws, id, window, cx)
                            } else {
                                show_menu(menu, &ws, oid, id)
                            }
                        })
                        .into_any_element(),
                );
            }
            Kind::Split { parts: kids, .. } | Kind::Tabs { tabs: kids, .. } => {
                let folded = self.is_folded(&key, false);
                let carried = Carried::Section {
                    node: n.clone(),
                    from: shown.then_some(id),
                };
                let label = carried.label();
                let k = key.clone();
                out.push(
                    self.row(&key, depth, Some((folded, false)), p, cx)
                        .child(
                            div()
                                .flex_none()
                                .text_xs()
                                .text_color(rgb(p.dim))
                                .child(kind_word(&n.kind)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_color(rgb(p.dim))
                                .child(n.name.clone()),
                        )
                        .on_click(cx.listener(move |w, _, _, cx| w.fold(&k, false, cx)))
                        .on_drag(carried, move |_, _, _, cx| {
                            cx.new(|_| Carrying(label.clone()))
                        })
                        .context_menu(move |menu, window, cx| {
                            if shown {
                                menus::group_menu(menu, &ws, id, window, cx)
                            } else {
                                show_menu(menu, &ws, oid, id)
                            }
                        })
                        .into_any_element(),
                );
                if !folded {
                    for c in kids {
                        self.node_rows(o, shown, c, depth + 1, p, cx, out);
                    }
                }
            }
        }
    }

    fn host_row(&self, host: &str, p: &Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let key = format!("H{host}");
        let folded = self.is_folded(&key, false);
        let has = self.listed.iter().any(|s| s.host == host);
        let ws = cx.entity().downgrade();
        let (h, h2, k) = (host.to_string(), host.to_string(), key.clone());
        self.row(&key, 1, has.then_some((folded, false)), p, cx)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(rgb(p.accent))
                    .child(host.to_string()),
            )
            .child(
                icon_button(SharedString::from(format!("new-{host}")), IconName::Plus, p)
                    .tooltip(tip(format!("New tab on {host}")))
                    .on_click(cx.listener(move |w, _, window, cx| {
                        cx.stop_propagation();
                        w.add(
                            Target::New {
                                host: Some(h.clone()),
                            },
                            Place::Tab,
                            window,
                            cx,
                        )
                    })),
            )
            .on_click(cx.listener(move |w, _, _, cx| w.fold(&k, false, cx)))
            .context_menu(move |mut menu, _, _| {
                for (label, place) in [
                    ("New tab", Place::Tab),
                    ("Split down", Place::Down),
                    ("Split right", Place::Across),
                ] {
                    let h = h2.clone();
                    menu = menu.item(item(label, &ws, move |w, window, cx| {
                        w.add(
                            Target::New {
                                host: Some(h.clone()),
                            },
                            place,
                            window,
                            cx,
                        )
                    }));
                }
                menu
            })
    }

    /// a session's row: its name, marked when the layout shown has it, and its command, cut to the row
    fn session_row(
        &self,
        s: Listed,
        under: &str,
        depth: usize,
        here: bool,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let ws = cx.entity().downgrade();
        let carried = Carried::Session(s.leaf());
        let label = s.name.clone();
        let full = if s.command.is_empty() {
            format!("{}@{}", s.name, s.host)
        } else {
            format!("{}@{}\n{}", s.name, s.host, s.command)
        };
        let clicked = s.clone();
        let key = format!("{under}/{}", crate::log::short(&s.sid));
        self.row(&key, depth, None, p, cx)
            .tooltip(tip(full))
            .child(
                div()
                    .flex_none()
                    .max_w(relative(0.6))
                    .truncate()
                    .child(s.name.clone()),
            )
            .when(here, |d| {
                d.child(div().flex_none().text_color(rgb(p.good)).child("•"))
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_xs()
                    .text_color(rgb(p.dim))
                    .child(s.command.clone()),
            )
            .on_click(cx.listener(move |w, _, window, cx| w.open_listed(&clicked, window, cx)))
            .on_drag(carried, move |_, _, _, cx| {
                cx.new(|_| Carrying(label.clone()))
            })
            .context_menu(move |menu, _, _| session_menu(menu, &ws, &s, here))
    }

    /// a listed session: its pane shown if the layout shown has it, else joined in a tab
    pub fn open_listed(&mut self, s: &Listed, window: &mut Window, cx: &mut Context<Self>) {
        match self.shown_root().and_then(|r| pane_of(&r, s.sid)) {
            Some(id) => self.show_pane(id, window, cx),
            None => self.add_listed(s.leaf(), Place::Tab, cx),
        }
    }

    /// a pane of an open layout shown: its layout, then its tabs
    pub fn show_in(&mut self, oid: u64, id: NodeId, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(i) = self.open.iter().position(|o| o.id == oid)
            && i != self.shown
        {
            self.show_layout(i, window, cx);
        }
        self.show_pane(id, window, cx);
    }

    /// the pane shown, its tabs switched to as it needs, and focused
    pub fn show_pane(&mut self, id: NodeId, window: &mut Window, cx: &mut Context<Self>) {
        for (tabs, index) in self.shown_root().map(|r| shows(&r, id)).unwrap_or_default() {
            self.edit(Edit::Show { tabs, index });
        }
        self.focus(id, window, cx);
        cx.notify();
    }

    /// every pane on the session out of the layout shown, the session running on
    pub fn leave_session(&mut self, sid: Sid, cx: &mut Context<Self>) {
        let panes: Vec<NodeId> = self
            .shown_root()
            .map(|r| {
                r.leaves()
                    .into_iter()
                    .filter(|(_, l)| l.sid == sid)
                    .map(|(id, _)| id)
                    .collect()
            })
            .unwrap_or_default();
        for node in panes {
            self.edit(Edit::Remove { node });
        }
        cx.notify();
    }

    /// a request to `delishd`, its refusal shown
    pub fn request(&mut self, m: Msg, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let got = cx
                .background_executor()
                .spawn(async move { crate::link::ask(m) })
                .await;
            let _ = this.update(cx, |w, cx| {
                w.said = got.err();
                cx.notify();
            });
        })
        .detach();
    }

    pub fn rename_session(
        &mut self,
        name: String,
        host: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ws = cx.entity().downgrade();
        let title = format!("Rename {name}");
        ask_name(
            title,
            name.clone(),
            move |to, cx| {
                let m = Msg::Rename {
                    name: name.clone(),
                    host: host.clone(),
                    to,
                };
                let _ = ws.update(cx, |w, cx| w.request(m, cx));
            },
            window,
            cx,
        );
    }

    /// a split's or tab group's name, which its tab shows
    pub fn rename_node(&mut self, id: NodeId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(now) = self
            .shown_root()
            .and_then(|r| r.find(id).map(|n| n.name.clone()))
        else {
            return;
        };
        let ws = cx.entity().downgrade();
        ask_name(
            format!("Rename {now}"),
            now,
            move |name, cx| {
                let _ = ws.update(cx, |w, cx| {
                    w.edit(Edit::Rename { node: id, name });
                    cx.notify();
                });
            },
            window,
            cx,
        );
    }

    /// a session ended, for every client, once asked: through its pane when there is one, else through a stream of
    /// its own to it by sid, which no other session's name can mistake
    pub fn close_session(
        &mut self,
        name: String,
        host: String,
        how: Closing,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ws = cx.entity().downgrade();
        confirm(
            format!("Close {name}@{host}?"),
            "Its programs are ended, in every window and terminal that has it.".into(),
            "Close",
            move |cx| {
                let label = name.clone();
                let _ = ws.update(cx, |w, cx| match how {
                    Closing::Pane(id) => {
                        if let Some(p) = w.cur().and_then(|o| o.panes.get(&id)) {
                            p.update(cx, |p, _| p.close())
                        }
                    }
                    Closing::Listed(sid, host) => w.close_listed(sid, host, label, cx),
                });
            },
            window,
            cx,
        );
    }

    /// every session in a split or tab group of the layout shown ended, once asked
    pub fn close_group(&mut self, id: NodeId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(o) = self.cur() else { return };
        let Some(n) = o.root().and_then(|r| r.find(id)) else {
            return;
        };
        let panes: Vec<_> = n
            .leaves()
            .iter()
            .filter_map(|(id, _)| o.panes.get(id).cloned())
            .collect();
        let count = panes.len();
        confirm(
            format!("Close the {count} sessions in {}?", n.name),
            "Their programs are ended, in every window and terminal that has them.".into(),
            "Close",
            move |cx| {
                for p in &panes {
                    p.update(cx, |p, _| p.close());
                }
            },
            window,
            cx,
        );
    }

    fn close_listed(&mut self, sid: Sid, host: Key, label: String, cx: &mut Context<Self>) {
        // as large as a terminal gets: the session is as small as its smallest client, and this one must not shrink it
        let size = Size {
            rows: 1000,
            cols: 1000,
        };
        cx.spawn(async move |this, cx| {
            let target = Target::Sid { sid, host, label };
            let got = cx
                .background_executor()
                .spawn(async move { crate::link::join(target, size) })
                .await;
            let _ = this.update(cx, |w, cx| {
                match got {
                    Ok(joined) => joined.link.close(),
                    Err(why) => w.said = Some(why),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn rename_layout(
        &mut self,
        name: String,
        host: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ws = cx.entity().downgrade();
        ask_name(
            format!("Rename the layout {name}@{host}"),
            name.clone(),
            move |to, cx| {
                let m = Msg::LayoutRename {
                    name: name.clone(),
                    host: Some(host.clone()),
                    to,
                };
                let _ = ws.update(cx, |w, cx| w.request(m, cx));
            },
            window,
            cx,
        );
    }

    pub fn close_layout(
        &mut self,
        name: String,
        host: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ws = cx.entity().downgrade();
        confirm(
            format!("Close the layout {name}@{host}?"),
            "Every window leaves it; its sessions run on.".into(),
            "Close",
            move |cx| {
                let m = Msg::LayoutClose {
                    name: name.clone(),
                    host: Some(host.clone()),
                };
                let _ = ws.update(cx, |w, cx| w.request(m, cx));
            },
            window,
            cx,
        );
    }

    pub fn new_layout(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let want = Want::New {
            name: None,
            host: None,
            root: None,
        };
        self.open_layout(want, Vec::new(), window, cx)
    }
}

/// a layout's menu: shown, renamed, left when the window has it, or closed
fn layout_menu(
    menu: PopupMenu,
    ws: &WeakEntity<Workspace>,
    name: &str,
    host: &str,
    open: Option<u64>,
) -> PopupMenu {
    let want = Want::Join {
        name: name.to_string(),
        host: Some(host.to_string()),
    };
    let (n, h) = (name.to_string(), host.to_string());
    let (n2, h2) = (n.clone(), h.clone());
    let menu = menu
        .item(item(
            if open.is_some() { "Show" } else { "Open" },
            ws,
            move |w, window, cx| w.open_layout(want.clone(), Vec::new(), window, cx),
        ))
        .separator()
        .item(item("Rename", ws, move |w, window, cx| {
            w.rename_layout(n.clone(), h.clone(), window, cx)
        }));
    let menu = match open {
        Some(id) => menu.item(item("Leave", ws, move |w, window, cx| {
            w.leave_layout(id, window, cx)
        })),
        None => menu,
    };
    menu.item(item("Close", ws, move |w, window, cx| {
        w.close_layout(n2.clone(), h2.clone(), window, cx)
    }))
}

/// a row of an open layout not shown: its layout shown, there
fn show_menu(menu: PopupMenu, ws: &WeakEntity<Workspace>, oid: u64, id: NodeId) -> PopupMenu {
    menu.item(item("Show", ws, move |w, window, cx| {
        w.show_in(oid, id, window, cx)
    }))
}

/// a session's menu: joined in the layout shown, renamed, left when the layout has it, or closed
fn session_menu(menu: PopupMenu, ws: &WeakEntity<Workspace>, s: &Listed, here: bool) -> PopupMenu {
    let mut menu = menu;
    for (label, place) in [
        ("Join in a tab", Place::Tab),
        ("Join split down", Place::Down),
        ("Join split right", Place::Across),
    ] {
        let leaf = s.leaf();
        menu = menu.item(item(label, ws, move |w, _, cx| {
            w.add_listed(leaf.clone(), place, cx)
        }));
    }
    let (r, c) = (s.clone(), s.clone());
    let sid = s.sid;
    menu = menu
        .separator()
        .item(item("Rename", ws, move |w, window, cx| {
            w.rename_session(r.name.clone(), Some(r.host.clone()), window, cx)
        }));
    if here {
        menu = menu.item(item("Leave", ws, move |w, _, cx| w.leave_session(sid, cx)));
    }
    menu.item(item("Close", ws, move |w, window, cx| {
        let how = Closing::Listed(c.sid, c.key);
        w.close_session(c.name.clone(), c.host.clone(), how, window, cx)
    }))
}

#[cfg(test)]
mod tests {
    use super::{kind_word, pane_of, shows};
    use crate::{Place, placed};
    use delish::layout::{Edit, Leaf, Tree};

    fn leaf(n: u8) -> Leaf {
        Leaf {
            sid: [n; 16],
            host: [1; 32],
            label: format!("s{n}"),
        }
    }

    /// s1 | tabs[ s2, s3 | s4 ], the second tab shown
    fn tree() -> Tree {
        let mut t = Tree::default();
        t.apply(placed(Place::Across, None, leaf(1))).unwrap();
        let s1 = t.leaves()[0].0;
        t.apply(placed(Place::Across, Some(s1), leaf(2))).unwrap();
        let s2 = t.leaves()[1].0;
        t.apply(placed(Place::Tab, Some(s2), leaf(3))).unwrap();
        let s3 = t.leaves()[2].0;
        t.apply(placed(Place::Across, Some(s3), leaf(4))).unwrap();
        t
    }

    #[test]
    fn a_group_row_says_which_way_it_splits_or_that_it_is_tabs() {
        let t = tree();
        let root = t.root.as_ref().unwrap();
        assert_eq!(kind_word(&root.kind), "across");
        let tabs = &root.children()[1];
        assert_eq!(kind_word(&tabs.kind), "tabs");
        assert_eq!(kind_word(&tabs.children()[1].kind), "across");
        assert_eq!(kind_word(&root.children()[0].kind), "");
    }

    #[test]
    fn a_hidden_pane_is_shown_by_switching_each_tab_group_above_it() {
        let mut t = tree();
        let ids: Vec<_> = t.leaves().iter().map(|(id, _)| *id).collect();
        let root = t.root.clone().unwrap();
        assert!(shows(&root, ids[0]).is_empty(), "shown already");
        assert!(shows(&root, ids[3]).is_empty());
        let wanted = shows(&root, ids[1]);
        assert_eq!(wanted.len(), 1);
        let (tabs, index) = wanted[0];
        t.apply(Edit::Show { tabs, index }).unwrap();
        assert!(shows(t.root.as_ref().unwrap(), ids[1]).is_empty());
        assert_eq!(shows(t.root.as_ref().unwrap(), ids[2]).len(), 1);
    }

    #[test]
    fn a_session_is_found_by_its_first_pane() {
        let t = tree();
        let root = t.root.as_ref().unwrap();
        assert_eq!(pane_of(root, [4; 16]), Some(t.leaves()[3].0));
        assert_eq!(pane_of(root, [9; 16]), None);
    }
}
