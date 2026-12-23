//! The list beside the layout: this window's layout as it is laid out, the other layouts and what is in them, and every
//! session by its host, each to be opened, dragged into the layout, renamed or closed.

use delish::layout::{Kind, Node, NodeId};
use delish::msg::{Key, Msg, Sid, Size};
use gpui_kit::component::menu::ContextMenuExt as _;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::link::Target;
use crate::menus::{ask_name, confirm, item};
use crate::owner::Want;
use crate::{Carried, Carrying, Listed, ListedLayout, Place, Workspace, hidden_leaves};

/// the narrowest and widest the list is dragged to
pub const WIDTH: (f32, f32) = (160., 640.);

/// what the list's edge carries while it is dragged
#[derive(Clone, Copy)]
pub struct SideDrag;

/// how a session is closed: through its pane, or by its sid on its host
#[derive(Clone, Copy)]
pub enum Closing {
    Pane(NodeId),
    Listed(Sid, Key),
}

/// a line of a layout's outline
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Row {
    /// a tab holding more than one pane: its title, and its panes below it
    Tab {
        depth: usize,
        tabs: NodeId,
        index: u32,
        title: String,
        shown: bool,
    },
    Pane {
        depth: usize,
        id: NodeId,
        label: String,
        shown: bool,
    },
}

/// a layout's panes in order, each tab of more than one pane a line above its panes
pub fn outline(root: &Node) -> Vec<Row> {
    fn go(n: &Node, depth: usize, hidden: &std::collections::HashSet<NodeId>, out: &mut Vec<Row>) {
        match &n.kind {
            Kind::Pane(l) => out.push(Row::Pane {
                depth,
                id: n.id,
                label: l.label.clone(),
                shown: !hidden.contains(&n.id),
            }),
            Kind::Split { parts, .. } => parts.iter().for_each(|p| go(p, depth, hidden, out)),
            Kind::Tabs { active, tabs } => {
                for (i, t) in tabs.iter().enumerate() {
                    if matches!(t.kind, Kind::Pane(_)) {
                        go(t, depth, hidden, out);
                        continue;
                    }
                    out.push(Row::Tab {
                        depth,
                        tabs: n.id,
                        index: i as u32,
                        title: crate::tab_title(t),
                        shown: i == *active
                            && !t.leaves().iter().all(|(id, _)| hidden.contains(id)),
                    });
                    go(t, depth + 1, hidden, out);
                }
            }
        }
    }
    let mut out = Vec::new();
    go(root, 0, &hidden_leaves(root), &mut out);
    out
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

const DIM: u32 = 0x707880;
const HOVER: u32 = 0x2a2c2e;

fn plus(id: SharedString) -> Stateful<Div> {
    div()
        .id(id)
        .px_1()
        .cursor_pointer()
        .hover(|s| s.bg(rgb(HOVER)))
        .child(gpui_kit::component::Icon::new(gpui_kit::component::IconName::Plus).size_3p5())
}

fn tip(text: String) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    move |window, cx| Tooltip::new(text.clone()).build(window, cx)
}

impl Workspace {
    pub fn sidebar(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let ws = cx.entity().downgrade();
        let mut list = div()
            .id("sessions")
            .flex()
            .flex_col()
            .flex_none()
            .w(px(self.sidebar_w))
            .h_full()
            .overflow_y_scroll()
            .bg(rgb(0x151617))
            .text_color(rgb(0xc5c8c6))
            .text_sm()
            .p_2()
            .gap_px();
        list = list.child(
            div()
                .flex()
                .justify_between()
                .text_color(rgb(0xb294bb))
                .child("LAYOUTS")
                .child(
                    plus("new-layout".into())
                        .tooltip(tip("a new layout, in this window".into()))
                        .on_click(cx.listener(|w, _, window, cx| w.new_layout(window, cx))),
                ),
        );
        let current = self.view.as_ref().map(|v| (v.name.clone(), v.host.clone()));
        let root = self.view.as_ref().and_then(|v| v.root.clone());
        for l in self.layouts.clone() {
            let this = current.as_ref() == Some(&(l.name.clone(), l.host.clone()));
            list = list.child(self.layout_row(&l, this, &ws, cx));
            if this {
                for row in root.as_ref().map(outline).unwrap_or_default() {
                    list = list.child(self.outline_row(row, cx));
                }
            } else {
                for s in &l.sessions {
                    list = list.child(
                        div()
                            .pl(px(20.))
                            .text_xs()
                            .text_color(rgb(DIM))
                            .truncate()
                            .child(s.clone()),
                    );
                }
            }
        }
        list = list.child(div().mt_3().text_color(rgb(0xb294bb)).child("SESSIONS"));
        let mine: std::collections::HashSet<Sid> = root
            .as_ref()
            .map(|r| r.leaves().iter().map(|(_, l)| l.sid).collect())
            .unwrap_or_default();
        for host in self.hosts.clone() {
            let h = host.clone();
            list = list.child(
                div()
                    .flex()
                    .justify_between()
                    .mt_2()
                    .text_color(rgb(0x81a2be))
                    .child(host.clone())
                    .child(
                        plus(format!("new-{host}").into())
                            .tooltip(tip(format!("a new login shell on {host}, in a tab")))
                            .on_click(cx.listener(move |w, _, window, cx| {
                                let host = Some(h.clone());
                                w.add(Target::New { host }, Place::Tab, window, cx)
                            })),
                    ),
            );
            for s in self.listed.iter().filter(|s| s.host == host).cloned() {
                list = list.child(self.session_row(s.clone(), mine.contains(&s.sid), &ws, cx));
            }
        }
        let away = self.away.as_ref().map(|why| {
            format!(
                "{} is out of reach, its last view shown: {why}",
                self.title()
            )
        });
        for said in self.unlisted.iter().chain(&away).chain(&self.said) {
            list = list.child(div().mt_4().text_color(rgb(0xcc6666)).child(said.clone()));
        }
        list
    }

    fn layout_row(
        &self,
        l: &ListedLayout,
        this: bool,
        ws: &WeakEntity<Workspace>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let want = Want::Join {
            name: l.name.clone(),
            host: Some(l.host.clone()),
        };
        let (name, host) = (l.name.clone(), l.host.clone());
        let ws = ws.clone();
        div()
            .id(SharedString::from(format!("layout-{}@{}", l.name, l.host)))
            .flex()
            .justify_between()
            .gap_2()
            .px_1()
            .cursor_pointer()
            .when(this, |d| d.bg(rgb(0x282a2e)).font_weight(FontWeight::BOLD))
            .hover(|st| st.bg(rgb(HOVER)))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .child(format!("{}@{}", l.name, l.host)),
            )
            .child(
                div()
                    .flex_none()
                    .text_xs()
                    .text_color(rgb(DIM))
                    .child(crate::apps_shown(l.apps)),
            )
            .on_click(cx.listener(move |w, _, window, cx| {
                if !this {
                    w.open_layout(want.clone(), Vec::new(), window, cx)
                }
            }))
            .context_menu(move |menu, _, _| {
                let (n, h) = (name.clone(), host.clone());
                let (n2, h2) = (name.clone(), host.clone());
                let open = Want::Join {
                    name: name.clone(),
                    host: Some(host.clone()),
                };
                menu.item(item("Open in this window", &ws, move |w, window, cx| {
                    w.open_layout(open.clone(), Vec::new(), window, cx)
                }))
                .separator()
                .item(item("Rename…", &ws, move |w, window, cx| {
                    w.rename_layout(n.clone(), h.clone(), window, cx)
                }))
                .item(item("Close layout", &ws, move |w, window, cx| {
                    w.close_layout(n2.clone(), h2.clone(), window, cx)
                }))
            })
    }

    fn outline_row(&self, row: Row, cx: &mut Context<Self>) -> AnyElement {
        match row {
            Row::Tab {
                depth,
                tabs,
                index,
                title,
                shown,
            } => div()
                .id(SharedString::from(format!("outline-tab-{tabs}-{index}")))
                .pl(px(12. + 12. * depth as f32))
                .cursor_pointer()
                .truncate()
                .text_color(rgb(if shown { 0xc5c8c6 } else { DIM }))
                .hover(|st| st.bg(rgb(HOVER)))
                .child(format!("▸ {title}"))
                .on_click(cx.listener(move |w, _, _, cx| {
                    w.edit(delish::layout::Edit::Show { tabs, index });
                    cx.notify();
                }))
                .into_any_element(),
            Row::Pane {
                depth,
                id,
                label,
                shown,
            } => {
                let focused = self.focused == Some(id);
                let label = self
                    .panes
                    .get(&id)
                    .map_or(label, |p| p.read(cx).name.clone());
                div()
                    .id(SharedString::from(format!("outline-pane-{id}")))
                    .pl(px(12. + 12. * depth as f32))
                    .cursor_pointer()
                    .truncate()
                    .text_color(rgb(if shown { 0xc5c8c6 } else { DIM }))
                    .when(focused, |d| d.bg(rgb(0x373b41)))
                    .hover(|st| st.bg(rgb(HOVER)))
                    .child(label)
                    .on_click(cx.listener(move |w, _, window, cx| w.show_pane(id, window, cx)))
                    .into_any_element()
            }
        }
    }

    fn session_row(
        &self,
        s: Listed,
        mine: bool,
        ws: &WeakEntity<Workspace>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let ws = ws.clone();
        let carried = Carried::Session(s.leaf());
        let label = s.name.clone();
        let full = if s.command.is_empty() {
            format!("{}@{}", s.name, s.host)
        } else {
            format!("{}@{}\n{}", s.name, s.host, s.command)
        };
        let clicked = s.clone();
        div()
            .id(SharedString::from(format!("{}@{}", s.name, s.host)))
            .pl_3()
            .pr_1()
            .cursor_pointer()
            .hover(|st| st.bg(rgb(HOVER)))
            .tooltip(tip(full))
            .child(
                div()
                    .flex()
                    .gap_1()
                    .child(div().min_w_0().truncate().child(s.name.clone()))
                    .when(mine, |d| {
                        d.child(div().flex_none().text_color(rgb(0x8c9440)).child("•"))
                    }),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(DIM))
                    .truncate()
                    .child(s.command.clone()),
            )
            .on_click(cx.listener(move |w, _, window, cx| w.open_listed(&clicked, window, cx)))
            .on_drag(carried, move |_, _, _, cx| {
                cx.new(|_| Carrying(label.clone()))
            })
            .context_menu(move |menu, _, _| {
                let place = |p: Place| {
                    let s = s.clone();
                    move |w: &mut Workspace, _: &mut Window, cx: &mut Context<Workspace>| {
                        w.add_listed(&s, p, cx)
                    }
                };
                let (r, c) = (s.clone(), s.clone());
                menu.item(item("Open in a tab", &ws, place(Place::Tab)))
                    .item(item("Open split right", &ws, place(Place::Across)))
                    .item(item("Open split down", &ws, place(Place::Down)))
                    .separator()
                    .item(item("Rename…", &ws, move |w, window, cx| {
                        w.rename_session(r.name.clone(), Some(r.host.clone()), window, cx)
                    }))
                    .item(item("Close session", &ws, move |w, window, cx| {
                        let how = Closing::Listed(c.sid, c.key);
                        w.close_session(c.name.clone(), c.host.clone(), how, window, cx)
                    }))
            })
    }

    /// a listed session: its pane shown if this layout has it, else opened in a tab
    pub fn open_listed(&mut self, s: &Listed, window: &mut Window, cx: &mut Context<Self>) {
        let root = self.view.as_ref().and_then(|v| v.root.clone());
        match root.as_ref().and_then(|r| pane_of(r, s.sid)) {
            Some(id) => self.show_pane(id, window, cx),
            None => self.add_listed(s, Place::Tab, cx),
        }
    }

    /// the pane shown, its tabs switched to as it needs, and focused
    pub fn show_pane(&mut self, id: NodeId, window: &mut Window, cx: &mut Context<Self>) {
        let root = self.view.as_ref().and_then(|v| v.root.clone());
        for (tabs, index) in root.as_ref().map(|r| shows(r, id)).unwrap_or_default() {
            self.edit(delish::layout::Edit::Show { tabs, index });
        }
        self.focus(id, window, cx);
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
                        if let Some(p) = w.panes.get(&id) {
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
            "Every window on it closes it; its sessions run on.".into(),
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

#[cfg(test)]
mod tests {
    use super::{Row, outline, pane_of, shows};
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
    fn the_outline_is_every_pane_in_order_and_a_tab_of_several_panes_heads_them() {
        let t = tree();
        let rows = outline(t.root.as_ref().unwrap());
        let shown: Vec<String> = rows
            .iter()
            .map(|r| match r {
                Row::Tab { depth, shown, .. } => format!("{depth} tab {shown}"),
                Row::Pane {
                    depth,
                    label,
                    shown,
                    ..
                } => format!("{depth} {label} {shown}"),
            })
            .collect();
        assert_eq!(
            shown,
            [
                "0 s1 true",
                "0 s2 false",
                "0 tab true",
                "1 s3 true",
                "1 s4 true"
            ]
        );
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
