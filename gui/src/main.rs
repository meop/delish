//! delish's GUI: every session and layout in the graph in a list, beside the layouts open in the window, each in a tab
//! of its own: its splits, tabs and panes kept by the layout's host, and each pane a session.
#![windows_subsystem = "windows"]

mod arrange;
mod icon;
mod keys;
mod link;
mod log;
mod logview;
mod look;
mod menus;
mod open;
mod owner;
mod place;
mod side;
mod start;
mod tabs;
mod terminal;
mod tree;
mod view;

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::time::Duration;

use delish::layout::{Edit, Kind, Leaf, Node, NodeId, Put};
use delish::msg::{Key, LayoutEntry, Sid, Size};
use gpui_kit::*;

use keys::Action;
use link::Target;
use log::log;
use open::{Following, Made, Open, followed};
use owner::Want;
use place::{first_size, keep_place, onto, seen_place};
use start::{Asked, Start, USAGE, asked, say};
#[cfg(unix)]
use start::{PRESENTED, READY, detach, drawn};
use terminal::TerminalView;
use tree::{
    Place, TabPick, Zone, dragged, filled, focus_instead, focus_toward, hidden_leaves, joined,
    moved, outline, placed, placed_sid, put_in, reorder, tab_pick, zone_at,
};

/// the least share of a split a drag leaves a part
const MIN_SHARE: u16 = 50;
/// how long a window waits to join its layout again after its owner was lost
const REJOIN: Duration = Duration::from_secs(2);

/// a session as the list shows it
#[derive(Clone)]
struct Listed {
    name: String,
    host: String,
    command: String,
    sid: Sid,
    key: Key,
}

impl Listed {
    fn leaf(&self) -> Leaf {
        Leaf {
            sid: self.sid,
            host: self.key,
            label: self.name.clone(),
        }
    }
}

/// a layout as the list shows it
#[derive(Clone, Debug, PartialEq, Eq)]
struct ListedLayout {
    name: String,
    host: String,
    apps: u32,
    /// its panes' sessions, by name where the listing has them
    sessions: Vec<String>,
    sids: Vec<Sid>,
}

/// what a drag carries
#[derive(Clone)]
enum Carried {
    /// a session, from the list or a layout not shown: joined where it is dropped
    Session(Leaf),
    /// a pane of an open layout (`oid`): moved where it is dropped in that layout, else its session joined
    Pane { node: NodeId, leaf: Leaf, oid: u64 },
    /// a split or tab group: its sessions joined where it is dropped, the first there and the rest in tabs beside it,
    /// and moved when it is the open layout `oid`'s (`from`) and dropped there. On the layouts' bar, a layout of its
    /// own, as it is
    Section {
        node: Node,
        from: Option<NodeId>,
        oid: u64,
    },
    /// a layout, opened in a tab of the window
    Layout { name: String, host: String },
}

impl Carried {
    /// what it is dropped in the open layout `oid`: one from another layout is its sessions
    fn within(&self, oid: Option<u64>) -> Carried {
        match self {
            Carried::Pane { leaf, oid: o, .. } if Some(*o) != oid => Carried::Session(leaf.clone()),
            Carried::Section { node, oid: o, .. } if Some(*o) != oid => Carried::Section {
                node: node.clone(),
                from: None,
                oid: *o,
            },
            c => c.clone(),
        }
    }

    fn label(&self) -> String {
        match self {
            Carried::Session(l) | Carried::Pane { leaf: l, .. } => l.label.clone(),
            Carried::Section { node, .. } => format!("{} panes", node.leaves().len()),
            Carried::Layout { name, host } => format!("{name}@{host}"),
        }
    }

    /// the layout it makes on its own, dropped on the layouts' bar
    fn wanted(&self) -> Want {
        let root = match self {
            Carried::Layout { name, host } => {
                return Want::Join {
                    name: name.clone(),
                    host: Some(host.clone()),
                };
            }
            Carried::Section { node, .. } => node.clone(),
            Carried::Session(leaf) | Carried::Pane { leaf, .. } => Node {
                id: 0,
                name: leaf.label.clone(),
                kind: Kind::Pane(leaf.clone()),
            },
        };
        Want::New {
            name: None,
            host: None,
            root: Some(root),
        }
    }
}

/// what is drawn under the pointer while something is dragged
struct Carrying(String);

impl Render for Carrying {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = look::palette(cx);
        div()
            .px_2()
            .py_1()
            .bg(rgb(p.raised))
            .text_color(rgb(p.fg))
            .text_sm()
            .child(self.0.clone())
    }
}

/// a session joined for a pane whose edit is not yet in a view
struct Adopted {
    sid: Sid,
    pane: Entity<TerminalView>,
    /// opened for the pane, so closed if its edit is refused
    made: bool,
}

/// what a drag of a split's divider carries: the split, and the part before the divider
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SplitDrag {
    split: NodeId,
    part: usize,
}

/// what is drawn under the pointer while a divider is dragged: nothing, the divider shows it
struct Dragging;

impl Render for Dragging {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

struct Workspace {
    listed: Vec<Listed>,
    hosts: Vec<String>,
    /// the hosts out of reach, by name
    away: HashSet<String>,
    layouts: Vec<ListedLayout>,
    open: Vec<Open>,
    /// the index in `open` of the layout shown
    shown: usize,
    next: u64,
    /// what the window has to say and has not shown yet: each goes on the log, and pops up if alerts are on
    said: Vec<String>,
    /// why the sessions cannot be listed, until they can
    unlisted: Option<String>,
    /// the hosts the listing has, and their layouts, to let go the tabs kept of layouts gone
    known: tabs::Listed,
    sidebar_w: f32,
    /// a press on the top row's empty room, which moves the window once the pointer moves
    moving_window: bool,
    sidebar_shown: bool,
    /// the pane and zone a drag is over
    zone: Option<(NodeId, Zone)>,
    /// the row of the tree a drag is over
    row_drop: Option<side::RowDrop>,
    /// whether a drag is over the layouts' bar
    over_bar: bool,
    /// the window's own, for its keys while no pane has focus
    focus_handle: FocusHandle,
    /// the list's rows folded, or unfolded where a row starts folded
    folded: HashMap<String, bool>,
}

impl Workspace {
    fn new(cx: &mut Context<Self>) -> Self {
        cx.spawn(async move |this, cx| {
            loop {
                let got = cx.background_executor().spawn(async { link::list() }).await;
                if this.update(cx, |w, cx| w.listed(got, cx)).is_err() {
                    break;
                }
                cx.background_executor().timer(Duration::from_secs(2)).await;
            }
        })
        .detach();
        // the window's own bindings, such as tab to the next control, would take keys meant for the shell
        let this = cx.weak_entity();
        cx.intercept_keystrokes(move |e, window, cx| {
            if look::get(cx).keys.action(&e.keystroke).is_some() {
                return;
            }
            let Some(ws) = this.upgrade() else { return };
            let pane = ws
                .read(cx)
                .cur()
                .and_then(|o| o.panes.get(&o.focused?).cloned());
            if let Some(p) = pane.filter(|p| p.read(cx).focus_handle().is_focused(window))
                && p.update(cx, |p, cx| p.send_key(&e.keystroke, cx))
            {
                cx.stop_propagation();
            }
        })
        .detach();
        Workspace {
            listed: Vec::new(),
            hosts: Vec::new(),
            away: HashSet::new(),
            layouts: Vec::new(),
            open: Vec::new(),
            shown: 0,
            next: 0,
            said: Vec::new(),
            unlisted: None,
            known: tabs::Listed::default(),
            sidebar_w: look::kept().width.unwrap_or(look::WIDTH),
            moving_window: false,
            sidebar_shown: true,
            zone: None,
            row_drop: None,
            over_bar: false,
            focus_handle: cx.focus_handle(),
            folded: HashMap::new(),
        }
    }

    fn cur(&self) -> Option<&Open> {
        self.open.get(self.shown)
    }

    fn cur_mut(&mut self) -> Option<&mut Open> {
        self.open.get_mut(self.shown)
    }

    fn by(&mut self, id: u64) -> Option<&mut Open> {
        self.open.iter_mut().find(|o| o.id == id)
    }

    /// each open layout's tabs kept on this machine
    fn keep_tabs(&mut self) {
        for o in &mut self.open {
            o.keep_tabs(&self.known);
        }
    }

    fn shown_root(&self) -> Option<Node> {
        self.cur().and_then(|o| o.root().cloned())
    }

    fn listed(&mut self, got: std::io::Result<link::Graph>, cx: &mut Context<Self>) {
        let why = got.as_ref().err().map(|e| format!("no delishd here: {e}"));
        if why != self.unlisted {
            self.tell(
                why.clone()
                    .unwrap_or_else(|| "delishd lists the sessions again".into()),
            );
            self.unlisted = why;
        }
        if let Ok(link::Graph {
            entries,
            names,
            here,
            layouts,
            heard,
            away,
            asked,
        }) = got
        {
            self.known = tabs::Listed {
                asked,
                hosts: heard.into_iter().collect(),
                layouts: layouts.iter().map(|l| l.lid).collect(),
            };
            let host_of = |k: &Key| host_name(&names, &here, k);
            let mut l: Vec<Listed> = entries
                .iter()
                .filter(|e| !e.pipes)
                .map(|e| Listed {
                    name: e.name.clone(),
                    host: host_of(&e.host),
                    command: e.command.clone(),
                    sid: e.sid,
                    key: e.host,
                })
                .collect();
            l.sort_by(|a, b| (&a.host, &a.name).cmp(&(&b.host, &b.name)));
            // a host the listing names but `hosts` does not, by a part of its key, still has its sessions shown
            let mut hosts: Vec<String> =
                delish::keys::hosts().into_iter().map(|h| h.name).collect();
            hosts.extend(l.iter().map(|s| s.host.clone()));
            hosts.push(here.clone());
            hosts.sort();
            hosts.dedup();
            self.listed = l;
            self.hosts = hosts;
            self.away = away.into_iter().collect();
            self.layouts = listed_layouts(&layouts, &names, &here, &entries);
        }
        cx.notify();
    }

    /// the layout `want` asks for, in a tab of its own and shown, the sessions `then` names added to it; one open
    /// already is shown
    fn open_layout(
        &mut self,
        want: Want,
        then: Vec<Target>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Want::Join {
            name,
            host: Some(host),
        } = &want
            && let Some(i) = self
                .open
                .iter()
                .position(|o| o.named() == Some((name.clone(), host.clone())))
        {
            self.show_layout(i, window, cx);
            for t in then {
                self.add(t, Place::Across, window, cx);
            }
            return;
        }
        let then = filled(&want, then);
        let id = self.next;
        self.next += 1;
        self.open.push(Open::new(id));
        self.show_layout(self.open.len() - 1, window, cx);
        cx.spawn_in(window, async move |this, cx| {
            let got = cx
                .background_executor()
                .spawn(async move { owner::join(want) })
                .await;
            let _ = this.update_in(cx, |w, window, cx| {
                match got {
                    Ok((view, held)) => {
                        if w.by(id).is_none() {
                            return;
                        }
                        // the same layout opened twice at once, as by two clicks: the first keeps it
                        let twin = w
                            .open
                            .iter()
                            .find(|o| {
                                o.id != id && o.view.as_ref().is_some_and(|v| v.lid == view.lid)
                            })
                            .map(|o| o.id);
                        if let Some(keep) = twin {
                            w.drop_layout(id, cx);
                            let i = w.open.iter().position(|o| o.id == keep).unwrap_or(0);
                            w.show_layout(i, window, cx);
                            return;
                        }
                        w.held_layout(id, view, held, window, cx);
                        for t in then {
                            w.add_to(Some(id), t, Place::Across, window, cx);
                        }
                    }
                    Err(why) => {
                        w.drop_layout(id, cx);
                        w.tell(why);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// the layout `idx` shown, the others' panes hidden
    fn show_layout(&mut self, idx: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.shown = idx.min(self.open.len().saturating_sub(1));
        self.zone = None;
        self.hidden(cx);
        let title = self
            .cur()
            .map_or_else(|| "delish".into(), |o| format!("{} · delish", o.title()));
        window.set_window_title(&title);
        if let Some(f) = self.cur().and_then(|o| o.focused) {
            self.focus(f, window, cx);
        }
        cx.notify();
    }

    /// each pane told whether it is hidden: every pane of a layout not shown, and those in tabs not shown
    fn hidden(&self, cx: &mut App) {
        for (i, o) in self.open.iter().enumerate() {
            let hidden = o.root().map_or_else(HashSet::new, hidden_leaves);
            for (id, pane) in &o.panes {
                let hide = i != self.shown || hidden.contains(id);
                pane.update(cx, |p, _| p.hide(hide));
            }
        }
    }

    /// the layout's tab gone from the window, its panes leaving their sessions; the layout stays on its host
    fn drop_layout(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(i) = self.open.iter().position(|o| o.id == id) else {
            return;
        };
        let mut o = self.open.remove(i);
        o.let_go(cx, &self.known);
        if self.shown > i || self.shown >= self.open.len() {
            self.shown = self.shown.saturating_sub(1);
        }
        self.hidden(cx);
        cx.notify();
    }

    /// the layout left: this window no longer has it, and it runs on for every other
    /// a layout of this machine's made from the view shown, its owner in reach or not, and opened; the panes are of the
    /// same sessions
    pub fn fork_layout(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some((title, root)) = self
            .by(id)
            .and_then(|o| Some((o.title(), o.root()?.clone())))
        else {
            self.tell("the layout holds nothing to fork".into());
            cx.notify();
            return;
        };
        self.fork(&title, root, window, cx);
    }

    /// a layout not open here forked as `fork_layout` forks one open: joined for its tree, and left
    pub fn fork_listed(
        &mut self,
        name: String,
        host: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let want = Want::Join {
            name: name.clone(),
            host: Some(host.clone()),
        };
        cx.spawn_in(window, async move |this, cx| {
            let got = cx
                .background_executor()
                .spawn(async move { owner::join(want).map(|(view, _left)| view.root) })
                .await;
            let _ = this.update_in(cx, |w, window, cx| match got {
                Ok(Some(root)) => w.fork(&format!("{name}@{host}"), root, window, cx),
                Ok(None) => {
                    w.tell(format!("{name}@{host} holds nothing to fork"));
                    cx.notify();
                }
                Err(why) => {
                    w.tell(format!("{name}@{host} is not forked: {why}"));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn fork(&mut self, title: &str, root: Node, window: &mut Window, cx: &mut Context<Self>) {
        log(&format!("layout {title}: forked"));
        let want = Want::New {
            name: None,
            host: None,
            root: Some(root),
        };
        self.open_layout(want, Vec::new(), window, cx);
    }

    fn leave_layout(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(o) = self.by(id) {
            log(&format!("layout {}: left", o.title()));
        }
        self.drop_layout(id, cx);
        self.show_layout(self.shown, window, cx);
    }

    fn held_layout(
        &mut self,
        id: u64,
        view: owner::View,
        held: owner::Held,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let heard = held.heard.clone();
        let Some(o) = self.by(id) else { return };
        o.held = Some(held);
        (o.sent, o.puts) = (0, Vec::new());
        if o.away.take().is_some() {
            let back = format!("{} is back", o.title());
            self.tell(back);
        }
        cx.spawn_in(window, async move |this, cx| {
            while let Ok(h) = heard.recv().await {
                let gone = this
                    .update_in(cx, |w, window, cx| {
                        w.by(id).is_none() || w.heard(id, h, window, cx)
                    })
                    .unwrap_or(true);
                if gone {
                    break;
                }
            }
        })
        .detach();
        self.viewed(id, view, window, cx);
    }

    /// what the layout's owner said; whether this window is done hearing it
    fn heard(
        &mut self,
        id: u64,
        h: owner::Heard,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let done = match h {
            owner::Heard::View(v) => {
                self.viewed(id, v, window, cx);
                false
            }
            owner::Heard::Unedited(why, edit) => {
                log(&format!("an edit was refused: {why}: {edit:?}"));
                if let Some(o) = self.by(id) {
                    o.puts.retain(|(_, p)| match (*p, &edit) {
                        (Made::Session(sid), Edit::Split { leaf, .. } | Edit::Tab { leaf, .. }) => {
                            sid != leaf.sid
                        }
                        (Made::Node(n), Edit::Move { node, .. }) => n != *node,
                        _ => true,
                    });
                }
                if let Some(o) = self.by(id)
                    && let Some(sid) = placed_sid(&edit)
                {
                    if let Some(i) = o.adopt.iter().position(|a| a.sid == sid) {
                        let a = o.adopt.remove(i);
                        a.pane
                            .update(cx, |p, _| if a.made { p.close() } else { p.leave() });
                    }
                    o.following.retain(|f| f.sid != sid);
                }
                self.tell(why);
                false
            }
            owner::Heard::Closed(by) => {
                let name = self.by(id).map(|o| o.title()).unwrap_or_default();
                log(&format!("layout {name} closed by {by}"));
                if let Some(o) = self.open.iter_mut().find(|o| o.id == id) {
                    if let Some(v) = &o.view {
                        tabs::forget(&v.lid, &self.known);
                    }
                    o.closed = true;
                }
                self.drop_layout(id, cx);
                self.show_layout(self.shown, window, cx);
                self.tell(format!("{name} was closed by {by}"));
                true
            }
            owner::Heard::Lost(why) => {
                if let Some(o) = self.by(id) {
                    log(&format!("layout {}: lost: {why}", o.title()));
                    o.held = None;
                    let lost = format!("{} is out of reach, its last view shown: {why}", o.title());
                    o.away = Some(why);
                    self.said.push(lost);
                }
                self.rejoin(id, window, cx);
                true
            }
        };
        cx.notify();
        done
    }

    /// the layout joined again, by its name on its host, until its owner answers or the window lets it go
    fn rejoin(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(v) = self.by(id).and_then(|o| o.view.clone()) else {
            return;
        };
        let want = Want::Again {
            name: v.name.clone(),
            host: v.host.clone(),
            lid: v.lid,
        };
        cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(REJOIN).await;
                let want = want.clone();
                let got = cx
                    .background_executor()
                    .spawn(async move { owner::join(want) })
                    .await;
                let again = this
                    .update_in(cx, |w, window, cx| {
                        let Some(title) = w.by(id).map(|o| o.title()) else {
                            return false;
                        };
                        let gone =
                            |w: &mut Workspace,
                             why: String,
                             window: &mut Window,
                             cx: &mut Context<Workspace>| {
                                log(&why);
                                w.drop_layout(id, cx);
                                w.show_layout(w.shown, window, cx);
                                w.tell(why);
                            };
                        match got {
                            Ok((view, held)) if view.lid == v.lid => {
                                log(&format!("layout {}@{}: back", view.name, view.host));
                                w.held_layout(id, view, held, window, cx);
                                false
                            }
                            Ok((view, _)) => {
                                let why = format!(
                                    "{title} is gone: {}@{} is another layout",
                                    view.name, view.host
                                );
                                gone(w, why, window, cx);
                                false
                            }
                            // its host is back without it, as after its delishd restarted
                            Err(why) if why.starts_with("no layout is named") => {
                                gone(w, format!("{title} is gone: {why}"), window, cx);
                                false
                            }
                            Err(why) => {
                                if let Some(o) = w.by(id) {
                                    o.away = Some(why);
                                }
                                cx.notify();
                                true
                            }
                        }
                    })
                    .unwrap_or(false);
                if !again {
                    break;
                }
            }
        })
        .detach();
    }

    /// a view from the owner: a pane for each leaf, joined to its session by sid unless this window opened it already;
    /// panes no leaf has any more leave; panes in tabs not shown are hidden
    fn viewed(&mut self, id: u64, view: owner::View, window: &mut Window, cx: &mut Context<Self>) {
        let shown = self.cur().is_some_and(|o| o.id == id);
        if shown {
            window.set_window_title(&format!("{}@{} · delish", view.name, view.host));
        }
        let Some(o) = self.by(id) else { return };
        let leaves: Vec<(NodeId, Leaf)> = view.root.as_ref().map_or_else(Vec::new, |r| {
            r.leaves()
                .into_iter()
                .map(|(id, l)| (id, l.clone()))
                .collect()
        });
        for f in std::mem::take(&mut o.following) {
            match followed(&f, view.root.as_ref()) {
                Some(edits) => {
                    for e in edits {
                        let _ = o.edit(e);
                    }
                }
                None if view.root.is_some() => o.following.push(f),
                None => {}
            }
        }
        if o.view.is_none() {
            o.shown = tabs::kept(&view.lid);
        }
        let made = o.take(view);
        o.dragged.clear();
        let sids: HashMap<NodeId, Sid> = leaves.iter().map(|(id, l)| (*id, l.sid)).collect();
        for node in o.panes.keys().copied().collect::<Vec<_>>() {
            if sids.get(&node) != Some(&o.panes[&node].read(cx).sid) {
                let pane = o.panes.remove(&node).expect("listed");
                pane.update(cx, |p, _| {
                    log(&format!("{}@{}: its pane taken out", p.name, p.host));
                    p.leave()
                });
            }
        }
        let mut join = Vec::new();
        for (node, leaf) in leaves {
            if o.panes.contains_key(&node) || o.joining.contains(&node) {
                continue;
            }
            if let Some(i) = o.adopt.iter().position(|a| a.sid == leaf.sid) {
                let pane = o.adopt.remove(i).pane;
                o.focused = Some(node);
                o.panes.insert(node, pane);
                continue;
            }
            join.push((node, leaf));
        }
        // a node this window put in or moved takes focus from a pane its tab now hides
        if let (Some(m), Some(r)) = (made, o.root()) {
            let hidden = hidden_leaves(r);
            if o.focused.is_none_or(|f| hidden.contains(&f)) {
                o.focused = r.find(m).and_then(|n| {
                    n.leaves()
                        .into_iter()
                        .map(|(id, _)| id)
                        .find(|id| !hidden.contains(id))
                });
            }
        }
        if let Some(f) = o.focused {
            o.reveal(f);
        }
        self.settle(id, join, window, cx);
    }

    /// panes in tabs not shown hidden, and the focus on one shown; `join`'s leaves joined into panes
    fn settle(
        &mut self,
        id: u64,
        join: Vec<(NodeId, Leaf)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let shown = self.cur().is_some_and(|o| o.id == id);
        let Some(o) = self.by(id) else { return };
        let ids: HashSet<NodeId> = o.root().map_or_else(HashSet::new, |r| {
            r.leaves().into_iter().map(|(id, _)| id).collect()
        });
        let hidden = o.root().map_or_else(HashSet::new, hidden_leaves);
        if let Some(r) = o.root() {
            match o.focused {
                Some(f) if ids.contains(&f) && !hidden.contains(&f) => {}
                Some(f) if ids.contains(&f) => o.focused = focus_instead(r, f),
                _ => {
                    let first = |n: &Node| {
                        n.leaves()
                            .into_iter()
                            .map(|(id, _)| id)
                            .find(|id| !hidden.contains(id))
                    };
                    // a group gone was folded into what was left of it
                    o.focused = o
                        .trail
                        .iter()
                        .rev()
                        .find_map(|(g, panes)| match r.find(*g) {
                            Some(g) => first(g),
                            None => panes
                                .iter()
                                .copied()
                                .find(|id| ids.contains(id) && !hidden.contains(id)),
                        })
                        .or_else(|| first(r))
                }
            }
        } else {
            o.focused = None;
        }
        let focused = o.focused;
        for (node, leaf) in join {
            self.join_pane(id, node, leaf, window, cx);
        }
        self.hidden(cx);
        if shown && let Some(f) = focused {
            self.focus(f, window, cx);
        }
        cx.notify();
    }

    /// a leaf's session joined into its pane, on another thread, as the answer may come from another host
    fn join_pane(
        &mut self,
        id: u64,
        node: NodeId,
        leaf: Leaf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(o) = self.by(id) else { return };
        o.joining.insert(node);
        let size = Size { rows: 24, cols: 80 };
        let target = Target::Sid {
            sid: leaf.sid,
            host: leaf.host,
            label: leaf.label.clone(),
        };
        cx.spawn_in(window, async move |this, cx| {
            let got = cx
                .background_executor()
                .spawn(async move { link::join(target, size) })
                .await;
            let _ = this.update_in(cx, |w, _, cx| {
                let Some(o) = w.by(id) else {
                    if let Ok(joined) = got {
                        joined.link.leave();
                    }
                    return;
                };
                o.joining.remove(&node);
                let wanted =
                    o.root().and_then(|r| r.find(node)).is_some() && !o.panes.contains_key(&node);
                match got {
                    Ok(joined) if wanted => {
                        let pane = cx.new(|cx| TerminalView::new(joined, size, cx));
                        cx.observe(&pane, |_, _, cx| cx.notify()).detach();
                        o.panes.insert(node, pane);
                        w.hidden(cx);
                    }
                    Ok(joined) => joined.link.leave(),
                    Err(why) => w.tell(format!("{}: {why}", leaf.label)),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// something the window has to say, put on the log and shown once drawn
    fn tell(&mut self, what: String) {
        log(&what);
        self.said.push(what);
    }

    /// an edit of the layout shown
    fn edit(&mut self, e: Edit) {
        match self.cur_mut().map(|o| o.edit(e)) {
            Some(Ok(())) => {}
            Some(Err(why)) => self.tell(why),
            None => self.tell("no layout is open".into()),
        }
    }

    /// a session joined, then put in a pane beside the focused one; the pane is this one once the owner's view has it
    fn add(&mut self, target: Target, place: Place, window: &mut Window, cx: &mut Context<Self>) {
        let oid = self.cur().map(|o| o.id);
        self.add_to(oid, target, place, window, cx)
    }

    /// a session joined, then put in a pane of the layout `oid` beside its focused one
    fn add_to(
        &mut self,
        oid: Option<u64>,
        target: Target,
        place: Place,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(o) = oid.and_then(|id| self.open.iter().find(|o| o.id == id)) else {
            // a window with no layout makes one for what is asked
            if oid.is_none() {
                let want = Want::New {
                    name: None,
                    host: None,
                    root: None,
                };
                return self.open_layout(want, vec![target], window, cx);
            }
            self.tell("no layout is open".into());
            cx.notify();
            return;
        };
        if o.held.is_none() {
            self.tell(o.unreached());
            cx.notify();
            return;
        }
        let size = Size { rows: 24, cols: 80 };
        let (at, id) = (o.focused, o.id);
        let made = matches!(target, Target::New { .. } | Target::Run { name: None, .. });
        cx.spawn_in(window, async move |this, cx| {
            let got = cx
                .background_executor()
                .spawn(async move { link::join(target, size) })
                .await;
            let _ = this.update_in(cx, |w, _, cx| {
                match got {
                    Ok(joined) => {
                        let Some(o) = w.by(id) else {
                            joined.link.leave();
                            return;
                        };
                        let leaf = Leaf {
                            sid: joined.sid,
                            host: joined.key,
                            label: joined.name.clone(),
                        };
                        let pane = cx.new(|cx| TerminalView::new(joined, size, cx));
                        cx.observe(&pane, |_, _, cx| cx.notify()).detach();
                        o.adopt.push(Adopted {
                            sid: leaf.sid,
                            pane,
                            made,
                        });
                        if let Err(why) = o.edit(placed(place, at, leaf)) {
                            w.tell(why);
                        }
                    }
                    Err(e) => w.tell(e),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// a session already running, put in a pane beside the focused one
    fn add_listed(&mut self, leaf: Leaf, place: Place, cx: &mut Context<Self>) {
        let at = self.cur().and_then(|o| o.focused);
        self.edit(placed(place, at, leaf));
        cx.notify();
    }

    /// another layout's section's sessions put in, the first by `first` and the rest in tabs after it once it is in a
    /// view
    fn put_section(&mut self, node: &Node, first: impl FnOnce(Leaf) -> Edit) {
        let leaves: Vec<Leaf> = node.leaves().into_iter().map(|(_, l)| l.clone()).collect();
        let Some((head, rest)) = leaves.split_first() else {
            return;
        };
        let Some(o) = self.cur_mut() else { return };
        let panes = o.on(head.sid);
        if !rest.is_empty() {
            o.following.push(Following {
                sid: head.sid,
                panes,
                rest: rest.to_vec(),
            });
        }
        self.edit(first(head.clone()));
    }

    /// a node of the layout shown moved beside `at`, its panes kept as they are; onto itself, beside its group
    fn move_to(&mut self, node: NodeId, at: NodeId, put: Put, cx: &mut Context<Self>) {
        let Some(root) = self.shown_root() else {
            return;
        };
        let got = moved(&root, node, at, put);
        log(&format!(
            "drag: #{node} onto #{at} {put:?} in {}: {}",
            outline(&root),
            match &got {
                Ok(Some(e)) => format!("{e:?}"),
                Ok(None) => "stays where it is".into(),
                Err(why) => why.clone(),
            }
        ));
        match got {
            Ok(Some(e)) => self.edit(e),
            Ok(None) => {}
            Err(why) => self.tell(why),
        }
        cx.notify();
    }

    /// what a drag carried put where `put` says beside `at`: moved when it is the shown layout's, else joined
    fn put_at(
        &mut self,
        at: NodeId,
        put: Put,
        c: &Carried,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(root) = self.shown_root() else {
            return;
        };
        log(&format!("drop: {} onto #{at} {put:?}", c.label()));
        match c.within(self.cur().map(|o| o.id)) {
            Carried::Session(leaf) => self.edit(joined(&root, at, put, leaf)),
            Carried::Pane { node, .. }
            | Carried::Section {
                from: Some(node), ..
            } => return self.move_to(node, at, put, cx),
            Carried::Section {
                node, from: None, ..
            } => self.put_section(&node, |leaf| joined(&root, at, put, leaf)),
            Carried::Layout { .. } => self.open_layout(c.wanted(), Vec::new(), window, cx),
        }
        cx.notify();
    }

    /// what a drag carried, dropped on the pane `at`, in the zone the drag was last over
    fn drop_on(&mut self, at: NodeId, c: &Carried, window: &mut Window, cx: &mut Context<Self>) {
        let zone = match self.zone.take() {
            Some((id, z)) if id == at => z,
            _ => Zone::Middle,
        };
        self.put_at(at, put_in(zone), c, window, cx)
    }

    /// what a drag carried, dropped on a row of the shown layout's tree, before or after its node
    fn drop_on_row(
        &mut self,
        at: NodeId,
        after: bool,
        c: &Carried,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(root) = self.shown_root() else {
            return;
        };
        let (at, put) = side::row_place(&root, at, after);
        self.put_at(at, put, c, window, cx)
    }

    /// what a drag carried, dropped on the tab `to` of a group: a tab of the group takes its place, anything else goes
    /// in a tab after it
    fn drop_on_tab(
        &mut self,
        group: NodeId,
        to: usize,
        tab: NodeId,
        c: &Carried,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let node = match c.within(self.cur().map(|o| o.id)) {
            Carried::Pane { node, .. } => Some(node),
            Carried::Section { from, .. } => from,
            _ => None,
        };
        let from = node.and_then(|node| {
            let g = self.shown_root()?.find(group)?.clone();
            g.children().iter().position(|t| t.id == node)
        });
        if let (Some(node), Some(from)) = (node, from) {
            if from != to {
                let put = Put::Tab { after: from < to };
                self.move_to(node, tab, put, cx);
            }
            return;
        }
        self.zone = None;
        self.drop_on(tab, c, window, cx)
    }

    /// an open layout's tab moved to where the tab `to` is, the layout shown staying shown
    fn move_layout(&mut self, oid: u64, to: usize, cx: &mut Context<Self>) {
        let Some(from) = self.open.iter().position(|o| o.id == oid) else {
            return;
        };
        let shown = self.cur().map(|o| o.id);
        reorder(&mut self.open, from, to);
        self.shown = shown
            .and_then(|id| self.open.iter().position(|o| o.id == id))
            .unwrap_or(0);
        cx.notify();
    }

    /// what a drag carried, dropped on a layout with no panes
    fn drop_in_empty(&mut self, c: &Carried, window: &mut Window, cx: &mut Context<Self>) {
        // with no layout open, what is dropped is one of its own, as on the layouts' bar
        if self.cur().is_none() {
            return self.open_layout(c.wanted(), Vec::new(), window, cx);
        }
        match c.clone() {
            Carried::Session(leaf) | Carried::Pane { leaf, .. } => {
                self.edit(placed(Place::Tab, None, leaf))
            }
            Carried::Section { node, .. } => {
                self.put_section(&node, |leaf| placed(Place::Tab, None, leaf))
            }
            Carried::Layout { .. } => self.open_layout(c.wanted(), Vec::new(), window, cx),
        }
        cx.notify();
    }

    /// a new login shell on the pane's host, beside it
    fn beside(&mut self, id: NodeId, place: Place, window: &mut Window, cx: &mut Context<Self>) {
        let Some(o) = self.cur_mut() else { return };
        let Some(host) = o.panes.get(&id).map(|p| p.read(cx).host.clone()) else {
            return;
        };
        o.focused = Some(id);
        self.add(Target::New { host: Some(host) }, place, window, cx);
    }

    /// every split under `node` shared evenly, or every split of the layout shown
    fn even(&mut self, node: Option<NodeId>, cx: &mut Context<Self>) {
        let Some(root) = self.shown_root() else {
            return;
        };
        let Some(n) = node.map_or(Some(&root), |id| root.find(id)) else {
            return;
        };
        for e in arrange::even(n) {
            self.edit(e);
        }
        cx.notify();
    }

    /// the splits holding a pane shared evenly
    fn even_around(&mut self, id: NodeId, cx: &mut Context<Self>) {
        let Some(root) = self.shown_root() else {
            return;
        };
        for e in arrange::even_around(&root, id) {
            self.edit(e);
        }
        cx.notify();
    }

    /// every split of an open layout shared evenly
    fn even_layout(&mut self, oid: u64, cx: &mut Context<Self>) {
        let Some(o) = self.open.iter_mut().find(|o| o.id == oid) else {
            return;
        };
        let edits = o.root().map(arrange::even).unwrap_or_default();
        for e in edits {
            if let Err(why) = o.edit(e) {
                self.tell(why);
                break;
            }
        }
        cx.notify();
    }

    /// the part holding a pane given a share of its split across or down
    fn share(&mut self, id: NodeId, across: bool, share: u16, cx: &mut Context<Self>) {
        if let Some(e) = self
            .shown_root()
            .and_then(|r| arrange::share(&r, id, across, share))
        {
            self.edit(e);
            cx.notify();
        }
    }

    fn shortcut(&mut self, a: Action, window: &mut Window, cx: &mut Context<Self>) {
        let root = self.shown_root();
        let focused = self.cur().and_then(|o| o.focused);
        let place = match a {
            Action::NewTab => Some(Place::Tab),
            Action::NewPaneRight => Some(Place::Across),
            Action::NewPaneDown => Some(Place::Down),
            _ => None,
        };
        if let Some(place) = place {
            match focused {
                Some(f) if self.cur().is_some_and(|o| o.panes.contains_key(&f)) => {
                    self.beside(f, place, window, cx)
                }
                _ => self.add(Target::New { host: None }, place, window, cx),
            }
            return cx.notify();
        }
        let tab = |pick: TabPick| root.as_ref().and_then(|r| tab_pick(r, focused?, pick));
        match a {
            Action::LeavePane => {
                if let Some(node) = focused {
                    self.edit(Edit::Remove { node });
                }
            }
            Action::NextTab | Action::PreviousTab | Action::Tab(_) | Action::LastTab => {
                let pick = match a {
                    Action::NextTab => TabPick::Step(1),
                    Action::PreviousTab => TabPick::Step(-1),
                    Action::Tab(n) => TabPick::Nth(usize::from(n) - 1),
                    _ => TabPick::Last,
                };
                if let Some((tabs, index)) = tab(pick) {
                    self.show_tab(tabs, index, window, cx);
                }
            }
            Action::Focus(dir) => {
                if let Some(id) = root.as_ref().and_then(|r| focus_toward(r, focused, dir)) {
                    self.focus(id, window, cx);
                }
            }
            Action::Paste => {
                let pane = focused.and_then(|f| self.cur()?.panes.get(&f).cloned());
                if let Some(pane) = pane.filter(|p| p.read(cx).focus_handle().is_focused(window)) {
                    pane.update(cx, |p, cx| p.paste_clipboard(cx));
                }
            }
            _ => {}
        }
        cx.notify();
    }

    /// a tab shown in this window, the others on the layout showing what they showed
    fn show_tab(&mut self, tabs: NodeId, index: u32, window: &mut Window, cx: &mut Context<Self>) {
        let Some(o) = self.cur_mut() else { return };
        o.show(tabs, index);
        let id = o.id;
        self.settle(id, Vec::new(), window, cx);
    }

    fn focus(&mut self, id: NodeId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(o) = self.cur_mut() else { return };
        o.focused = Some(id);
        if let Some(p) = o.panes.get(&id) {
            let handle = p.read(cx).focus_handle().clone();
            window.focus(&handle, cx);
        }
    }

    fn dragging(&mut self, d: SplitDrag, at: f32, cx: &mut Context<Self>) {
        let Some(o) = self.cur_mut() else { return };
        let Some(shares) = o.shares(d.split) else {
            return;
        };
        if d.part + 1 < shares.len() {
            o.dragged.insert(d.split, dragged(&shares, d.part, at));
            cx.notify();
        }
    }

    fn dropped(&mut self, d: SplitDrag, cx: &mut Context<Self>) {
        if let Some(sizes) = self.cur().and_then(|o| o.dragged.get(&d.split).cloned()) {
            self.edit(Edit::Sizes {
                split: d.split,
                sizes,
            });
            cx.notify();
        }
    }
}

fn host_name(names: &[(Key, String)], here: &str, k: &Key) -> String {
    names
        .iter()
        .find(|(n, _)| n == k)
        .map_or_else(|| here.to_string(), |(_, s)| s.clone())
}

fn listed_layouts(
    layouts: &[LayoutEntry],
    names: &[(Key, String)],
    here: &str,
    entries: &[delish::msg::Entry],
) -> Vec<ListedLayout> {
    let named = |sid: &Sid| {
        entries
            .iter()
            .find(|e| e.sid == *sid)
            .map_or_else(|| "a session not listed".into(), |e| e.name.clone())
    };
    let mut out: Vec<ListedLayout> = layouts
        .iter()
        .map(|l| ListedLayout {
            name: l.name.clone(),
            host: host_name(names, here, &l.host),
            apps: l.apps,
            sessions: l.sids.iter().map(named).collect(),
            sids: l.sids.clone(),
        })
        .collect();
    out.sort_by(|a, b| (&a.host, &a.name).cmp(&(&b.host, &b.name)));
    out
}

fn apps_shown(apps: u32) -> String {
    match apps {
        0 => "no window".into(),
        1 => "1 window".into(),
        n => format!("{n} windows"),
    }
}

/// the layout a window with none named opens: this machine's that no window has, the one left last
fn default_layout(layouts: &[LayoutEntry], names: &[(Key, String)], here: &str) -> Option<Want> {
    layouts
        .iter()
        .filter(|l| l.apps == 0 && host_name(names, here, &l.host) == here)
        .max_by_key(|l| l.used)
        .map(|l| Want::Join {
            name: l.name.clone(),
            host: Some(here.to_string()),
        })
}

fn main() {
    let asked = match asked(std::env::args().skip(1).collect()) {
        Ok(Start::Open(a)) => a,
        Ok(Start::Help) => say(USAGE, 0),
        Ok(Start::Version) => say(
            &format!(
                "delish-gui {} (delish {})",
                env!("CARGO_PKG_VERSION"),
                delish::msg::VERSION
            ),
            0,
        ),
        Err(why) => say(&format!("delish-gui: {why}\n{USAGE}"), 2),
    };
    #[cfg(unix)]
    if !asked.foreground {
        detach();
    }
    #[cfg(unix)]
    let detached = std::env::var_os(READY).is_some();
    #[cfg(unix)]
    // SAFETY: no other thread has started yet
    unsafe {
        std::env::remove_var(READY)
    };
    log::start();
    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        // macOS would otherwise keep the app running with no window
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run(move |cx| {
            gpui_kit::init(cx);
            look::start(cx);
            icon::install();
            cx.on_action(|_: &menus::Quit, cx| cx.quit());
            // quitting closes no window, so the close that keeps its place never comes
            cx.on_app_quit(|cx| {
                for w in cx.windows() {
                    let _ = w.update(cx, |_, window, cx| keep_place(window, cx));
                }
                keep_every_windows_tabs(cx);
                async {}
            })
            .detach();
            if cfg!(target_os = "macos") {
                cx.bind_keys([KeyBinding::new("cmd-q", menus::Quit, None)]);
                cx.set_menus(menus::menus());
            }
            let kept = look::kept();
            let displays = cx.displays();
            let display = kept.display_uuid.as_ref().and_then(|u| {
                displays
                    .iter()
                    .find(|d| d.uuid().is_ok_and(|id| id.to_string() == *u))
            });
            let restored = kept
                .window
                .map(|[x, y, w, h]| Bounds::new(point(px(x), px(y)), size(px(w), px(h))))
                .and_then(|b| match (&kept.display_uuid, display) {
                    (Some(_), Some(d)) => onto(b, d.bounds()),
                    (Some(_), None) => None,
                    (None, _) => displays.iter().find_map(|d| onto(b, d.bounds())),
                });
            let display_id = display.map(|d| d.id());
            let bounds = restored.unwrap_or_else(|| {
                let work = display
                    .cloned()
                    .or_else(|| cx.primary_display())
                    .or_else(|| displays.first().cloned())
                    .map(|d| d.visible_bounds().size);
                Bounds::centered(display_id, first_size(work), cx)
            });
            gpui_kit::open_window(
                WindowOptions {
                    display_id,
                    window_bounds: Some(if kept.maximized {
                        WindowBounds::Maximized(bounds)
                    } else {
                        WindowBounds::Windowed(bounds)
                    }),
                    // the top row is the title bar: it moves the window and holds its buttons
                    titlebar: Some(TitlebarOptions {
                        title: Some("delish".into()),
                        appears_transparent: true,
                        traffic_light_position: Some(point(px(10.), px(10.))),
                    }),
                    app_owns_titlebar_drag: true,
                    window_decorations: Some(WindowDecorations::Client),
                    app_id: Some(icon::APP_ID.into()),
                    icon: icon::image(),
                    ..Default::default()
                },
                cx,
                move |window, cx| {
                    look::system(window.appearance(), cx);
                    // a GPU that cannot draw fails as its first frames are presented, which is after they are drawn
                    #[cfg(unix)]
                    if detached {
                        window.on_next_frame(|window, cx| {
                            window
                                .spawn(cx, async |cx| {
                                    cx.background_executor().timer(PRESENTED).await;
                                    drawn();
                                })
                                .detach();
                        });
                    }
                    workspace(asked, window, cx)
                },
            )
            .detach_and_log_err(cx);
            cx.activate(true);
        });
}

thread_local! {
    /// every window's workspace, for what it keeps as the app quits
    static WORKSPACES: RefCell<Vec<WeakEntity<Workspace>>> = RefCell::default();
}

/// the window's content: a workspace that opens what the command line asked, or a layout the listing picks
fn workspace(asked: Asked, window: &mut Window, cx: &mut App) -> Entity<Workspace> {
    seen_place(window, cx);
    let ws = cx.new(|cx| {
        cx.observe_window_bounds(window, |_, window, cx| seen_place(window, cx))
            .detach();
        cx.observe_window_appearance(window, |_, window, cx| {
            look::system(window.appearance(), cx)
        })
        .detach();
        let mut w = Workspace::new(cx);
        match asked {
            Asked {
                layout: Some(want),
                targets,
                ..
            } => w.open_layout(want, targets, window, cx),
            Asked {
                layout: None,
                targets,
                ..
            } => {
                // the layout to open is chosen from the listing
                cx.spawn_in(window, async move |this, cx| {
                    let got = cx.background_executor().spawn(async { link::list() }).await;
                    // a delishd out of reach is the status row's already, from the side panel's listing
                    let want = got
                        .ok()
                        .and_then(|g| default_layout(&g.layouts, &g.names, &g.here));
                    // sessions named need a layout to hold them; with none named the window opens empty
                    let want = match want {
                        Some(w) => w,
                        None if targets.is_empty() => return,
                        None => Want::New {
                            name: None,
                            host: None,
                            root: None,
                        },
                    };
                    let _ = this
                        .update_in(cx, |w, window, cx| w.open_layout(want, targets, window, cx));
                })
                .detach();
            }
        }
        w
    });
    let weak = ws.downgrade();
    window.on_window_should_close(cx, move |window, cx| {
        keep_place(window, cx);
        let _ = weak.update(cx, |w, _| w.keep_tabs());
        true
    });
    WORKSPACES.with(|all| all.borrow_mut().push(ws.downgrade()));
    ws
}

/// every window's layouts' tabs kept, as the app quits and closes no window
fn keep_every_windows_tabs(cx: &mut App) {
    for w in WORKSPACES.with(|all| all.borrow().clone()) {
        let _ = w.update(cx, |w, _| w.keep_tabs());
    }
}

#[cfg(all(test, unix))]
mod e2e;

#[cfg(test)]
mod tests {
    use super::{Kind, ListedLayout, Node, Place, Want, default_layout, listed_layouts, placed};
    use delish::layout::Tree;
    use delish::msg::LayoutEntry;

    use crate::tree::tests::leaf;

    fn entry(name: &str, host: u8, apps: u32, used: u64) -> LayoutEntry {
        LayoutEntry {
            lid: [host; 16],
            name: name.into(),
            host: [host; 32],
            apps,
            tabs: 0,
            sids: vec![],
            used,
        }
    }

    #[test]
    fn with_no_layout_named_the_window_takes_this_machines_last_left_free_one_else_none() {
        let names = vec![([2; 32], "metal".to_string())];
        let layouts = vec![
            entry("old", 1, 0, 10),
            entry("open", 1, 1, 99),
            entry("last", 1, 0, 50),
            entry("away", 2, 0, 90),
        ];
        assert_eq!(
            default_layout(&layouts, &names, "stone"),
            Some(Want::Join {
                name: "last".into(),
                host: Some("stone".into())
            })
        );
        assert_eq!(default_layout(&layouts[1..2], &names, "stone"), None);
        assert_eq!(
            listed_layouts(&layouts, &names, "stone", &[])[0],
            ListedLayout {
                name: "away".into(),
                host: "metal".into(),
                apps: 0,
                sessions: vec![],
                sids: vec![],
            }
        );
    }

    #[test]
    fn dropped_on_the_layouts_bar_a_layout_is_opened_and_anything_else_is_a_new_layout_as_it_is() {
        use super::Carried;
        let named = Carried::Layout {
            name: "work".into(),
            host: "stone".into(),
        };
        assert_eq!(
            named.wanted(),
            Want::Join {
                name: "work".into(),
                host: Some("stone".into())
            }
        );
        let mut t = Tree::default();
        t.apply(placed(Place::Across, None, leaf(1))).unwrap();
        let s1 = t.leaves()[0].0;
        t.apply(placed(Place::Down, Some(s1), leaf(2))).unwrap();
        let section = Carried::Section {
            node: t.root.clone().unwrap(),
            from: None,
            oid: 0,
        };
        assert_eq!(section.label(), "2 panes");
        let Want::New {
            root: Some(root), ..
        } = section.wanted()
        else {
            panic!("a new layout")
        };
        assert_eq!(root.leaves().len(), 2);
        let Want::New {
            root: Some(one), ..
        } = Carried::Session(leaf(5)).wanted()
        else {
            panic!("a new layout")
        };
        assert!(matches!(&one.kind, Kind::Pane(l) if l.sid == [5; 16]));
    }

    #[test]
    fn a_pane_or_group_dropped_in_another_layout_is_its_sessions_there() {
        use super::Carried;
        let pane = Carried::Pane {
            node: 5,
            leaf: leaf(1),
            oid: 7,
        };
        assert!(matches!(
            pane.within(Some(7)),
            Carried::Pane { node: 5, .. }
        ));
        assert!(matches!(pane.within(Some(8)), Carried::Session(l) if l == leaf(1)));
        assert!(matches!(pane.within(None), Carried::Session(_)));
        let group = Carried::Section {
            node: Node {
                id: 5,
                name: "g".into(),
                kind: Kind::Pane(leaf(1)),
            },
            from: Some(5),
            oid: 7,
        };
        assert!(matches!(
            group.within(Some(7)),
            Carried::Section { from: Some(5), .. }
        ));
        assert!(matches!(
            group.within(Some(8)),
            Carried::Section { from: None, .. }
        ));
    }
}
