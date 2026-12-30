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
mod owner;
mod side;
mod tabs;
mod terminal;
mod view;

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::time::Duration;

use delish::layout::{Edit, Kind, Leaf, Node, NodeId, Put, WHOLE};
use delish::msg::{Key, LayoutEntry, Sid, Size};
use gpui_kit::*;

use keys::Action;
use link::Target;
use log::log;
use owner::Want;
use terminal::TerminalView;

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

/// where on a pane a drop goes: beside it on a side, or in a tab of its own in the middle
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Zone {
    Left,
    Right,
    Top,
    Bottom,
    Middle,
}

/// the part of a pane each side's zone takes
const EDGE: f32 = 0.25;

/// the zone at a point in a pane, each a fraction of its width and height: the nearest side within a quarter, else
/// the middle
fn zone_at(x: f32, y: f32) -> Zone {
    let sides = [
        (x, Zone::Left),
        (1. - x, Zone::Right),
        (y, Zone::Top),
        (1. - y, Zone::Bottom),
    ];
    sides
        .into_iter()
        .filter(|(d, _)| *d < EDGE)
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map_or(Zone::Middle, |(_, z)| z)
}

/// a session joined for a pane whose edit is not yet in a view
struct Adopted {
    sid: Sid,
    pane: Entity<TerminalView>,
    /// opened for the pane, so closed if its edit is refused
    made: bool,
}

/// where a new pane goes beside the focused one
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Place {
    Across,
    Down,
    Tab,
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

/// what an edit of a window's put in a layout or moved in it
#[derive(Clone, Copy, Debug, PartialEq)]
enum Made {
    Session(Sid),
    Node(NodeId),
}

/// a layout open in the window, in a tab of its own
struct Open {
    /// this window's own for it, never used again: an answer about a layout let go finds none
    id: u64,
    /// the layout, while its owner is reached
    held: Option<owner::Held>,
    /// the layout as its owner sent it last; none until it is joined
    view: Option<owner::View>,
    /// why the layout's owner cannot be reached, while it cannot: the last view stays, and edits wait
    away: Option<String>,
    panes: HashMap<NodeId, Entity<TerminalView>>,
    /// panes whose sessions are being joined
    joining: HashSet<NodeId>,
    /// sessions this window joined for a pane, waiting for it to come back in a view
    adopt: Vec<Adopted>,
    focused: Option<NodeId>,
    /// a split's shares as a drag left them, until the owner's view has them
    dragged: HashMap<NodeId, Vec<u16>>,
    /// sessions to put in tabs beside a pane once a view has it
    following: Vec<Following>,
    /// the tab each group shows in this window and where it was, by the group's id: which tab is shown is each window's
    /// own
    shown: HashMap<NodeId, (NodeId, usize)>,
    /// what this window's edits put in or moved, by the edit's number, shown by the view that edit made
    puts: Vec<(u64, Made)>,
    /// how many edits this window has sent
    sent: u64,
    /// the layout closed, so its tabs are let go, not kept
    closed: bool,
    /// the groups holding the focused pane in the last view and their panes, nearest last, to focus one near it once
    /// it is gone
    trail: Vec<(NodeId, Vec<NodeId>)>,
}

impl Open {
    fn new(id: u64) -> Self {
        Open {
            id,
            held: None,
            view: None,
            away: None,
            panes: HashMap::new(),
            joining: HashSet::new(),
            adopt: Vec::new(),
            focused: None,
            dragged: HashMap::new(),
            following: Vec::new(),
            shown: HashMap::new(),
            puts: Vec::new(),
            sent: 0,
            closed: false,
            trail: Vec::new(),
        }
    }

    /// a view from the owner, each group on the tab this window shows there, and what its own edits put in or
    /// moved shown; the last node shown so, if any
    fn take(&mut self, view: owner::View) -> Option<NodeId> {
        let before: HashSet<NodeId> = self.root().map_or_else(HashSet::new, |r| {
            r.leaves().into_iter().map(|(id, _)| id).collect()
        });
        if let (Some(r), Some(f)) = (self.root(), self.focused) {
            self.trail = above(r, f)
                .into_iter()
                .filter_map(|g| r.find(g))
                .map(|g| (g.id, g.leaves().into_iter().map(|(id, _)| id).collect()))
                .collect();
        }
        let seen = self.root().map_or_else(HashSet::new, |r| {
            let hidden = hidden_leaves(r);
            r.leaves()
                .into_iter()
                .map(|(id, _)| id)
                .filter(|id| !hidden.contains(id))
                .collect()
        });
        let done = view.done;
        self.view = Some(view);
        self.keep_shown(&seen);
        self.show_puts(done, &before)
    }

    /// each group of a new view on the tab this window showed. A group whose tab is gone goes to the one in its place;
    /// one new to the window to the tab holding a pane it showed (`seen`), else the owner's
    fn keep_shown(&mut self, seen: &HashSet<NodeId>) {
        fn holds(n: &Node, seen: &HashSet<NodeId>) -> bool {
            n.leaves().iter().any(|(id, _)| seen.contains(id))
        }
        fn go(
            n: &mut Node,
            was: &HashMap<NodeId, (NodeId, usize)>,
            seen: &HashSet<NodeId>,
            shown: &mut HashMap<NodeId, (NodeId, usize)>,
        ) {
            let id = n.id;
            let parts = match &mut n.kind {
                Kind::Pane(_) => return,
                Kind::Split { parts, .. } => parts,
                Kind::Tabs { active, tabs } => {
                    *active = match was.get(&id) {
                        Some(&(t, i)) => tabs
                            .iter()
                            .position(|c| c.id == t)
                            .unwrap_or(i.min(tabs.len().saturating_sub(1))),
                        None => tabs.iter().position(|t| holds(t, seen)).unwrap_or(*active),
                    };
                    if let Some(t) = tabs.get(*active) {
                        shown.insert(id, (t.id, *active));
                    }
                    tabs
                }
            };
            for c in parts {
                go(c, was, seen, shown);
            }
        }
        let was = std::mem::take(&mut self.shown);
        if let Some(r) = self.view.as_mut().and_then(|v| v.root.as_mut()) {
            go(r, &was, seen, &mut self.shown);
        }
    }

    /// what the edits the view answers (`done`, as the owner counts this window's) put in or moved shown: a session
    /// in a pane new to the view, a node moved; the last of them
    fn show_puts(&mut self, done: u64, before: &HashSet<NodeId>) -> Option<NodeId> {
        let (answered, waiting): (Vec<_>, Vec<_>) =
            self.puts.drain(..).partition(|(n, _)| *n <= done);
        self.puts = waiting;
        let r = self.view.as_ref().and_then(|v| v.root.as_ref())?;
        let found: Vec<NodeId> = answered
            .into_iter()
            .filter_map(|(_, m)| match m {
                Made::Session(sid) => r
                    .leaves()
                    .into_iter()
                    .find(|(id, l)| l.sid == sid && !before.contains(id))
                    .map(|(id, _)| id),
                Made::Node(id) => r.find(id).map(|n| n.id),
            })
            .collect();
        for &id in &found {
            self.reveal(id);
        }
        found.last().copied()
    }

    /// `shown` kept on this machine as the window lets the layout go: the window that lets it go last decides what the
    /// next to open it shows
    fn keep_tabs(&mut self, listed: &tabs::Listed) {
        if let Some(v) = &self.view
            && !self.closed
        {
            tabs::keep(&v.lid, v.key, &self.shown, listed);
        }
    }

    /// a tab of a group shown in this window
    fn show(&mut self, tabs: NodeId, index: u32) {
        fn find(n: &mut Node, id: NodeId) -> Option<&mut Node> {
            if n.id == id {
                return Some(n);
            }
            match &mut n.kind {
                Kind::Pane(_) => None,
                Kind::Split { parts: c, .. } | Kind::Tabs { tabs: c, .. } => {
                    c.iter_mut().find_map(|c| find(c, id))
                }
            }
        }
        let group = self
            .view
            .as_mut()
            .and_then(|v| v.root.as_mut())
            .and_then(|r| find(r, tabs));
        if let Some(Node {
            kind: Kind::Tabs { active, tabs: t },
            ..
        }) = group
            && let Some(tab) = t.get(index as usize)
        {
            *active = index as usize;
            self.shown.insert(tabs, (tab.id, *active));
        }
    }

    /// the tabs holding a node shown
    fn reveal(&mut self, id: NodeId) {
        for (tabs, index) in self.root().map(|r| side::shows(r, id)).unwrap_or_default() {
            self.show(tabs, index);
        }
    }

    fn root(&self) -> Option<&Node> {
        self.view.as_ref()?.root.as_ref()
    }

    fn named(&self) -> Option<(String, String)> {
        self.view.as_ref().map(|v| (v.name.clone(), v.host.clone()))
    }

    fn title(&self) -> String {
        self.view
            .as_ref()
            .map_or_else(|| "joining…".into(), |v| format!("{}@{}", v.name, v.host))
    }

    fn unreached(&self) -> String {
        format!(
            "{} cannot be changed while its host is out of reach",
            self.title()
        )
    }

    fn edit(&mut self, e: Edit) -> Result<(), String> {
        match &self.held {
            Some(h) => {
                self.sent += 1;
                let made = match &e {
                    Edit::Split { leaf, .. } | Edit::Tab { leaf, .. } => {
                        Some(Made::Session(leaf.sid))
                    }
                    Edit::Move { node, .. } => Some(Made::Node(*node)),
                    _ => None,
                };
                if let Some(m) = made {
                    self.puts.push((self.sent, m));
                }
                h.edit(e);
                Ok(())
            }
            None => Err(self.unreached()),
        }
    }

    /// its panes leave their sessions, which run on
    fn let_go(&mut self, cx: &mut App, listed: &tabs::Listed) {
        self.keep_tabs(listed);
        self.held = None;
        let adopted = self.adopt.drain(..).map(|a| a.pane);
        for pane in self.panes.drain().map(|(_, p)| p).chain(adopted) {
            pane.update(cx, |p, _| p.leave());
        }
    }

    /// the session in a pane, by name and host, as it is now
    fn pane_session(&self, id: NodeId, cx: &App) -> Option<(String, String)> {
        let p = self.panes.get(&id)?.read(cx);
        Some((p.name.clone(), p.host.clone()))
    }

    /// a split's shares as shown: a drag's, else the owner's
    fn shares(&self, split: NodeId) -> Option<Vec<u16>> {
        if let Some(d) = self.dragged.get(&split) {
            return Some(d.clone());
        }
        match &self.root()?.find(split)?.kind {
            Kind::Split { sizes, .. } => Some(sizes.clone()),
            _ => None,
        }
    }

    /// the panes on a session
    fn on(&self, sid: Sid) -> usize {
        self.root().map_or(0, |r| {
            r.leaves().iter().filter(|(_, l)| l.sid == sid).count()
        })
    }
}

/// the rest of a dropped section's sessions, waiting for its first to be in a view
#[derive(Clone, Debug, PartialEq, Eq)]
struct Following {
    sid: Sid,
    panes: usize,
    rest: Vec<Leaf>,
}

/// the edits that put the rest in tabs after the first's new pane, in their order, once a view has it; none while it
/// does not
fn followed(f: &Following, root: Option<&Node>) -> Option<Vec<Edit>> {
    let ids: Vec<NodeId> = root?
        .leaves()
        .into_iter()
        .filter(|(_, l)| l.sid == f.sid)
        .map(|(id, _)| id)
        .collect();
    if ids.len() <= f.panes {
        return None;
    }
    // ids only grow: the newest pane is the one made for it
    let at = *ids.iter().max()?;
    // each goes right after the pane, so the last goes first
    Some(
        f.rest
            .iter()
            .rev()
            .map(|leaf| Edit::Tab {
                at: Some(at),
                leaf: leaf.clone(),
            })
            .collect(),
    )
}

/// a node moved where `put` says beside `at`. A tab dropped on a pane of its own goes beside its tab group instead;
/// anything else dropped on itself stays where it is, which is no edit
fn moved(root: &Node, node: NodeId, at: NodeId, put: Put) -> Result<Option<Edit>, String> {
    let Some(n) = root.find(node) else {
        return Err("what was dragged is no longer in the layout".into());
    };
    if n.find(at).is_none() {
        return Ok(Some(Edit::Move { node, at, put }));
    }
    if matches!(put, Put::Tab { .. }) {
        return Ok(None);
    }
    Ok(match side::parent_of(root, node) {
        Some(group) if matches!(group.kind, Kind::Tabs { .. }) => Some(Edit::Move {
            node,
            at: group.id,
            put,
        }),
        _ => None,
    })
}

/// a tree on one line for the log: each node's id, a pane's session name, a group's way and its parts, `*` on the
/// tab shown
fn outline(n: &Node) -> String {
    match &n.kind {
        Kind::Pane(leaf) => format!("{}#{}", leaf.label, n.id),
        Kind::Split { across, parts, .. } => {
            let way = if *across { "right" } else { "down" };
            let parts: Vec<String> = parts.iter().map(outline).collect();
            format!("{way}#{}[{}]", n.id, parts.join(" "))
        }
        Kind::Tabs { active, tabs } => {
            let tabs: Vec<String> = tabs
                .iter()
                .enumerate()
                .map(|(i, t)| outline(t) + if i == *active { "*" } else { "" })
                .collect();
            format!("tabs#{}[{}]", n.id, tabs.join(" "))
        }
    }
}

/// what a layout opened takes once joined: a new one made empty takes a login shell here, never left blank
fn filled(want: &Want, then: Vec<Target>) -> Vec<Target> {
    match want {
        Want::New { root: None, .. } if then.is_empty() => vec![Target::New { host: None }],
        _ => then,
    }
}

/// where a node moved onto a pane's zone goes beside it
fn put_in(zone: Zone) -> Put {
    match zone {
        Zone::Left => Put::Split {
            across: true,
            after: false,
        },
        Zone::Right => Put::Split {
            across: true,
            after: true,
        },
        Zone::Top => Put::Split {
            across: false,
            after: false,
        },
        Zone::Bottom => Put::Split {
            across: false,
            after: true,
        },
        Zone::Middle => Put::Tab { after: true },
    }
}

/// the edit that puts a session in a new pane where `put` says beside `at`. A tab goes after the tab before `at`
/// when it is to go before it, as a tab is only ever opened after another; before the first, it goes after it
fn joined(root: &Node, at: NodeId, put: Put, leaf: Leaf) -> Edit {
    match put {
        Put::Split { across, after } => Edit::Split {
            at: Some(at),
            across,
            after,
            leaf,
        },
        Put::Tab { after } => {
            let before = side::parent_of(root, at)
                .filter(|g| matches!(g.kind, Kind::Tabs { .. }))
                .and_then(|g| {
                    let kids = g.children();
                    let i = kids.iter().position(|c| c.id == at)?;
                    i.checked_sub(1).map(|i| kids[i].id)
                });
            let at = if after { at } else { before.unwrap_or(at) };
            Edit::Tab { at: Some(at), leaf }
        }
    }
}

/// an item moved from one place in a row to where another is
fn reorder<T>(v: &mut Vec<T>, from: usize, to: usize) {
    if from < v.len() && to < v.len() && from != to {
        let x = v.remove(from);
        v.insert(to, x);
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

/// the edit that puts a pane beside `at`
fn placed(place: Place, at: Option<NodeId>, leaf: Leaf) -> Edit {
    match place {
        Place::Tab => Edit::Tab { at, leaf },
        Place::Across | Place::Down => Edit::Split {
            at,
            across: place == Place::Across,
            after: true,
            leaf,
        },
    }
}

/// which tab of a group: one some steps from the shown one, round; one by its place; or the last
#[derive(Clone, Copy)]
enum TabPick {
    Step(isize),
    Nth(usize),
    Last,
}

/// the tab group nearest above `at`, and the index of the tab `pick` gives; none past its last tab
fn tab_pick(root: &Node, at: NodeId, pick: TabPick) -> Option<(NodeId, u32)> {
    fn go(n: &Node, at: NodeId, pick: TabPick) -> Result<Option<(NodeId, u32)>, ()> {
        if n.id == at {
            return Err(());
        }
        for c in n.children() {
            match go(c, at, pick) {
                Ok(None) => {}
                Ok(found) => return Ok(found),
                Err(()) => {
                    return match &n.kind {
                        Kind::Tabs { active, tabs } => {
                            let len = tabs.len();
                            let i = match pick {
                                TabPick::Step(step) => {
                                    Some((*active as isize + step).rem_euclid(len as isize) as usize)
                                }
                                TabPick::Nth(i) => (i < len).then_some(i),
                                TabPick::Last => len.checked_sub(1),
                            };
                            Ok(i.map(|i| (n.id, i as u32)))
                        }
                        _ => Err(()),
                    };
                }
            }
        }
        Ok(None)
    }
    go(root, at, pick).ok().flatten()
}

/// each pane shown and where it is in the layout, as fractions of its width and height: x, y, width, height
fn panes_at(root: &Node) -> Vec<(NodeId, [f32; 4])> {
    fn go(n: &Node, r: [f32; 4], out: &mut Vec<(NodeId, [f32; 4])>) {
        match &n.kind {
            Kind::Pane(_) => out.push((n.id, r)),
            Kind::Tabs { active, tabs } => {
                if let Some(t) = tabs.get(*active) {
                    go(t, r, out)
                }
            }
            Kind::Split {
                across,
                parts,
                sizes,
            } => {
                let total: f32 = sizes.iter().map(|&s| f32::from(s)).sum::<f32>().max(1.);
                let mut at = 0.;
                for (p, &s) in parts.iter().zip(sizes) {
                    let share = f32::from(s) / total;
                    let part = if *across {
                        [r[0] + at * r[2], r[1], share * r[2], r[3]]
                    } else {
                        [r[0], r[1] + at * r[3], r[2], share * r[3]]
                    };
                    go(p, part, out);
                    at += share;
                }
            }
        }
    }
    let mut out = Vec::new();
    go(root, [0., 0., 1., 1.], &mut out);
    out
}

/// the pane shown next to the focused one the way `dir` points: the nearest whose side faces it and that shares some
/// of its span, the one sharing most of it first; none past the edge. The first pane with none focused
fn focus_toward(root: &Node, focused: Option<NodeId>, dir: keys::Dir) -> Option<NodeId> {
    const EPS: f32 = 1e-4;
    let panes = panes_at(root);
    let Some(&(_, f)) = focused.and_then(|id| panes.iter().find(|(p, _)| *p == id)) else {
        return panes.first().map(|(id, _)| *id);
    };
    let overlap = |a0: f32, a1: f32, b0: f32, b1: f32| (a1.min(b1) - a0.max(b0)).max(0.);
    panes
        .iter()
        .filter_map(|&(id, c)| {
            let (gap, shared) = match dir {
                keys::Dir::Left => (
                    f[0] - (c[0] + c[2]),
                    overlap(f[1], f[1] + f[3], c[1], c[1] + c[3]),
                ),
                keys::Dir::Right => (
                    c[0] - (f[0] + f[2]),
                    overlap(f[1], f[1] + f[3], c[1], c[1] + c[3]),
                ),
                keys::Dir::Up => (
                    f[1] - (c[1] + c[3]),
                    overlap(f[0], f[0] + f[2], c[0], c[0] + c[2]),
                ),
                keys::Dir::Down => (
                    c[1] - (f[1] + f[3]),
                    overlap(f[0], f[0] + f[2], c[0], c[0] + c[2]),
                ),
            };
            (gap > -EPS && shared > EPS).then_some((id, gap, shared))
        })
        .min_by(|a, b| a.1.total_cmp(&b.1).then(b.2.total_cmp(&a.2)))
        .map(|(id, _, _)| id)
}

/// the session an edit would put in a pane
fn placed_sid(e: &Edit) -> Option<Sid> {
    match e {
        Edit::Split { leaf, .. } | Edit::Tab { leaf, .. } => Some(leaf.sid),
        _ => None,
    }
}

/// a split's shares with the divider after `part` moved to `at`, a fraction of the split: the two parts beside it
/// share their room anew, each keeping at least a little
fn dragged(shares: &[u16], part: usize, at: f32) -> Vec<u16> {
    let mut out = shares.to_vec();
    let before: u32 = shares[..part].iter().map(|&s| s as u32).sum();
    let pair = shares[part] as u32 + shares[part + 1] as u32;
    let least = (MIN_SHARE as u32).min(pair / 2);
    let want = (at.clamp(0., 1.) * WHOLE as f32).round() as u32;
    let first = want.saturating_sub(before).clamp(least, pair - least);
    out[part] = first as u16;
    out[part + 1] = (pair - first) as u16;
    out
}

/// the panes in tabs not shown
fn hidden_leaves(root: &Node) -> HashSet<NodeId> {
    fn go(n: &Node, hidden: bool, out: &mut HashSet<NodeId>) {
        match &n.kind {
            Kind::Pane(_) if hidden => {
                out.insert(n.id);
            }
            Kind::Pane(_) => {}
            Kind::Split { parts, .. } => parts.iter().for_each(|p| go(p, hidden, out)),
            Kind::Tabs { active, tabs } => {
                for (i, t) in tabs.iter().enumerate() {
                    go(t, hidden || i != *active, out);
                }
            }
        }
    }
    let mut out = HashSet::new();
    go(root, false, &mut out);
    out
}

/// the pane to focus in place of `at`, hidden in a tab not shown: the first shown pane of the tab shown in its
/// nearest group, else the first shown anywhere
/// the groups holding `id`, the root first
fn above(root: &Node, id: NodeId) -> Vec<NodeId> {
    fn go(n: &Node, id: NodeId, out: &mut Vec<NodeId>) -> bool {
        if n.id == id {
            return true;
        }
        out.push(n.id);
        if n.children().iter().any(|c| go(c, id, out)) {
            return true;
        }
        out.pop();
        false
    }
    let mut out = Vec::new();
    go(root, id, &mut out);
    out
}

fn focus_instead(root: &Node, at: NodeId) -> Option<NodeId> {
    let hidden = hidden_leaves(root);
    let first = |n: &Node| {
        n.leaves()
            .into_iter()
            .map(|(id, _)| id)
            .find(|id| !hidden.contains(id))
    };
    // the nearest group holding `at` in a tab not shown whose shown tab has a pane shown; Err while `at` is
    // below and none has
    fn group(
        n: &Node,
        at: NodeId,
        first: &dyn Fn(&Node) -> Option<NodeId>,
    ) -> Result<Option<NodeId>, ()> {
        if n.id == at {
            return Err(());
        }
        for c in n.children() {
            match group(c, at, first) {
                Ok(None) => {}
                Ok(found) => return Ok(found),
                Err(()) => {
                    if let Kind::Tabs { active, tabs } = &n.kind
                        && tabs[*active].id != c.id
                        && let Some(id) = first(&tabs[*active])
                    {
                        return Ok(Some(id));
                    }
                    return Err(());
                }
            }
        }
        Ok(None)
    }
    group(root, at, &first)
        .ok()
        .flatten()
        .or_else(|| first(root))
}

/// what the command line asks for: a layout to open, sessions to put in it, and whether to keep the terminal
#[derive(Default)]
struct Asked {
    layout: Option<Want>,
    targets: Vec<Target>,
    foreground: bool,
}

const USAGE: &str = "usage: delish-gui [--layout name[@host]] [name][@host]... [-- command...]

  -l, --layout   the layout to open
  --foreground   keep the terminal until the window closes
  -h, --help     print this
  -V, --version  print the version";

/// what the command line asks for before any window
enum Start {
    Open(Asked),
    Help,
    Version,
}

/// `[--layout name[@host]] [name][@host]...`, each joined in a pane; `-- command...` after the last opens it running
/// the command, its words joined with spaces as `delish join` joins them. Names and hosts are held to what `delish`
/// holds them to
fn asked(args: Vec<String>) -> Result<Start, String> {
    let mut out = Asked::default();
    let mut words = args.into_iter().peekable();
    while let Some(arg) = words.next() {
        match arg.as_str() {
            "-h" | "--help" => return Ok(Start::Help),
            "-V" | "--version" => return Ok(Start::Version),
            "--layout" | "-l" => {}
            "--foreground" => {
                out.foreground = true;
                continue;
            }
            a if a.starts_with('-') => return Err(format!("{a} is not a flag")),
            _ => {}
        }
        if arg == "--layout" || arg == "-l" {
            let Some(l) = words.next() else {
                return Err(format!("{arg} needs a layout's name"));
            };
            let delish::cli::Target { name, host } = delish::cli::target(&l)?;
            let Some(name) = name else {
                return Err(format!("{l:?} names no layout"));
            };
            out.layout = Some(Want::Join { name, host });
            continue;
        }
        let delish::cli::Target { name, host } = delish::cli::target(&arg)?;
        if words.peek().is_some_and(|w| w == "--") {
            words.next();
            let command = words.by_ref().collect::<Vec<_>>().join(" ");
            out.targets.push(Target::Run {
                name,
                host,
                command,
            });
            continue;
        }
        out.targets.push(match name {
            Some(name) => Target::Name { name, host },
            None => Target::New { host },
        });
    }
    Ok(Start::Open(out))
}

/// prints to stdout for code 0, else stderr, and exits without a window
fn say(text: &str, code: i32) -> ! {
    // a windows-subsystem program has no console of its own
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};
        AttachConsole(ATTACH_PARENT_PROCESS);
    }
    if code == 0 {
        println!("{text}");
    } else {
        eprintln!("{text}");
    }
    std::process::exit(code)
}

/// set in a detached window's environment: its stdout is the pipe its terminal waits on
#[cfg(unix)]
const READY: &str = "DELISH_GUI_READY";

/// a detached window's stderr: what a crash below Rust says, as a driver's abort, kept apart from the log, which is
/// rotated by name under a file held open
#[cfg(unix)]
fn err_path() -> std::path::PathBuf {
    delish::sock::dir().join("delish-gui.err")
}

/// started from a terminal, the window runs on in a session of its own and the terminal is let go once it has drawn,
/// as a Windows program's is; one that ends before that says so there
#[cfg(unix)]
fn detach() {
    use std::io::{BufRead, IsTerminal};
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};
    use std::sync::mpsc;
    if !std::io::stdin().is_terminal() {
        return;
    }
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let Ok((ready, told)) = std::io::pipe() else {
        return;
    };
    let path = err_path();
    let _ = std::fs::create_dir_all(delish::sock::dir());
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > 1 << 20) {
        let _ = std::fs::rename(&path, path.with_extension("err.1"));
    }
    let err = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .map_or_else(|_| Stdio::null(), Stdio::from);
    let mut cmd = Command::new(exe);
    cmd.arg("--foreground")
        .args(std::env::args_os().skip(1))
        .env(READY, "1")
        .stdin(Stdio::null())
        .stdout(told)
        .stderr(err);
    // SAFETY: setsid is async-signal-safe
    unsafe {
        cmd.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let Ok(mut child) = cmd.spawn() else {
        return;
    };
    // this end of the pipe let go, its end comes when the window's is
    drop(cmd);
    let (tx, rx) = mpsc::channel();
    // what else a library prints first is let by
    std::thread::spawn(move || {
        let drawn = std::io::BufReader::new(ready)
            .lines()
            .map_while(Result::ok)
            .any(|l| l.trim() == "ready");
        let _ = tx.send(drawn);
    });
    match rx.recv_timeout(std::time::Duration::from_secs(10)) {
        Ok(false) => {
            let ended = child
                .wait()
                .map_or_else(|e| e.to_string(), |s| s.to_string());
            eprintln!(
                "delish-gui: the window ended as it started ({ended}): {}",
                path.display()
            );
            std::process::exit(1)
        }
        _ => std::process::exit(0),
    }
}

/// how long after its first frame a detached window is taken to be drawn
#[cfg(unix)]
const PRESENTED: std::time::Duration = std::time::Duration::from_secs(1);

/// a detached window drawn: its terminal is told and let go
#[cfg(unix)]
fn drawn() {
    use std::io::Write;
    use std::os::fd::AsRawFd;
    let mut out = std::io::stdout();
    let _ = writeln!(out, "ready").and_then(|_| out.flush());
    if let Ok(null) = std::fs::File::open("/dev/null") {
        // SAFETY: both descriptors are open, and stdout is written nowhere else
        unsafe { libc::dup2(null.as_raw_fd(), 1) };
    }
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

/// where a window was last while neither maximized nor full screen, and on which display
struct Windowed {
    bounds: Bounds<Pixels>,
    display_uuid: Option<String>,
}

/// what a window was last while not full screen: its place, none until it is first neither maximized nor full
/// screen, and whether it was maximized
#[derive(Default)]
struct Seen {
    windowed: Option<Windowed>,
    maximized: bool,
}

thread_local! {
    /// each open window's place as it moves, written to disk only when it closes
    static WINDOWED: RefCell<HashMap<WindowId, Seen>> = RefCell::default();
    /// every window's workspace, for what it keeps as the app quits
    static WORKSPACES: RefCell<Vec<WeakEntity<Workspace>>> = RefCell::default();
}

fn display_uuid(window: &Window, cx: &App) -> Option<String> {
    window
        .display(cx)
        .and_then(|d| d.uuid().ok())
        .map(|u| u.to_string())
}

/// the window moved or resized: a maximized or full screen window's own place is the one it had before
fn seen_place(window: &Window, cx: &App) {
    let id = window.window_handle().window_id();
    let bounds = window.window_bounds();
    let fullscreen = matches!(bounds, WindowBounds::Fullscreen(_));
    let windowed = match bounds {
        WindowBounds::Windowed(bounds) => Some(Windowed {
            bounds,
            display_uuid: display_uuid(window, cx),
        }),
        _ => None,
    };
    let maximized = maximized(window);
    WINDOWED.with_borrow_mut(|w| {
        let seen = w.entry(id).or_default();
        if windowed.is_some() {
            seen.windowed = windowed;
        }
        if !fullscreen {
            seen.maximized = maximized;
        }
    });
}

/// whether the window is maximized, or will be when it is restored from the taskbar
#[cfg(windows)]
fn maximized(window: &Window) -> bool {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetWindowPlacement, SW_SHOWMAXIMIZED, SW_SHOWMINIMIZED, WINDOWPLACEMENT,
        WPF_RESTORETOMAXIMIZED,
    };
    let Ok(RawWindowHandle::Win32(h)) = HasWindowHandle::window_handle(window).map(|h| h.as_raw())
    else {
        return window.is_maximized();
    };
    let mut p = WINDOWPLACEMENT {
        length: size_of::<WINDOWPLACEMENT>() as u32,
        // SAFETY: WINDOWPLACEMENT is plain data, valid all zeros
        ..unsafe { std::mem::zeroed() }
    };
    // SAFETY: the handle is this live window's, and p is sized as the call requires
    if unsafe { GetWindowPlacement(h.hwnd.get() as _, &mut p) } == 0 {
        return window.is_maximized();
    }
    p.showCmd == SW_SHOWMAXIMIZED as u32
        || (p.showCmd == SW_SHOWMINIMIZED as u32 && p.flags & WPF_RESTORETOMAXIMIZED != 0)
}

#[cfg(not(windows))]
fn maximized(window: &Window) -> bool {
    window.is_maximized()
}

/// the window's place, size, display and whether it is maximized, kept for the next run, once
pub fn keep_place(window: &Window, cx: &App) {
    let id = window.window_handle().window_id();
    // a window not followed is one already kept, as the quit after its close asks again
    if WINDOWED.with_borrow(|w| !w.contains_key(&id)) {
        return;
    }
    seen_place(window, cx);
    let Seen {
        windowed,
        maximized,
    } = WINDOWED
        .with_borrow_mut(|w| w.remove(&id))
        .unwrap_or_default();
    let now = display_uuid(window, cx);
    look::keep(|st| {
        if let Some(Windowed {
            bounds: b,
            display_uuid,
        }) = windowed
        {
            st.window = Some([
                b.origin.x.into(),
                b.origin.y.into(),
                b.size.width.into(),
                b.size.height.into(),
            ]);
            st.display_uuid = display_uuid;
        }
        if maximized && let Some(u) = now {
            // a window's place is kept against its display, so another display's is of no use
            if st.display_uuid.as_ref() != Some(&u) {
                st.window = None;
            }
            st.display_uuid = Some(u);
        }
        // full screen is not kept: a window closed full screen keeps what it came from
        st.maximized = maximized;
    })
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

/// a kept place moved wholly onto its display, if it is on it at all and fits it
fn onto(b: Bounds<Pixels>, d: Bounds<Pixels>) -> Option<Bounds<Pixels>> {
    if !d.intersects(&b) || b.size.width > d.size.width || b.size.height > d.size.height {
        return None;
    }
    let x = b
        .origin
        .x
        .clamp(d.origin.x, d.origin.x + d.size.width - b.size.width);
    let y = b
        .origin
        .y
        .clamp(d.origin.y, d.origin.y + d.size.height - b.size.height);
    Some(Bounds::new(point(x, y), b.size))
}

/// the window's size when it has no place kept: the largest 16:9 size within 80% of the display, and at least 720p
fn first_size(work: Option<gpui_kit::Size<Pixels>>) -> gpui_kit::Size<Pixels> {
    const SIZES: [(f32, f32); 3] = [(1920., 1080.), (1600., 900.), (1280., 720.)];
    let fits = |(w, h): (f32, f32)| {
        work.is_some_and(|a| w <= f32::from(a.width) * 0.8 && h <= f32::from(a.height) * 0.8)
    };
    let (w, h) = SIZES
        .into_iter()
        .find(|s| fits(*s))
        .unwrap_or(SIZES[SIZES.len() - 1]);
    size(px(w), px(h))
}

#[cfg(test)]
mod tests {
    use super::{
        Asked, Kind, Leaf, ListedLayout, Node, Place, Start, TabPick, Target, Want, Zone, asked,
        default_layout, dragged, filled, first_size, focus_instead, focus_toward, hidden_leaves,
        joined, listed_layouts, moved, onto, outline, placed, placed_sid, put_in, reorder,
        tab_pick, zone_at,
    };
    use crate::keys::Dir;
    use delish::layout::{Edit, NodeId, Put, Tree, WHOLE};
    use delish::msg::LayoutEntry;

    fn opened(args: &[&str]) -> Asked {
        match asked(args.iter().map(|a| a.to_string()).collect()) {
            Ok(Start::Open(a)) => a,
            _ => panic!("{args:?} opens no window"),
        }
    }

    fn shown(args: &[&str]) -> Vec<String> {
        opened(args)
            .targets
            .into_iter()
            .map(|t| match t {
                Target::Name { name, host } => format!("name {name} {host:?}"),
                Target::New { host } => format!("new {host:?}"),
                Target::Run {
                    name,
                    host,
                    command,
                } => format!("run {name:?} {host:?} {command}"),
                Target::Sid { label, .. } => format!("sid {label}"),
            })
            .collect()
    }

    #[test]
    fn names_and_hosts_are_each_a_pane() {
        assert_eq!(
            shown(&["gumbo", "@felt", "okra@glass"]),
            [
                "name gumbo None",
                "new Some(\"felt\")",
                "name okra Some(\"glass\")"
            ]
        );
    }

    #[test]
    fn a_name_or_host_delish_would_refuse_is_refused_with_its_reason() {
        for bad in ["@", "-x", "--verbose", "--", "a@b@c", "gumbo@"] {
            let why = asked(vec![bad.into()]).err();
            assert!(why.is_some_and(|w| w.contains("is not a")), "{bad:?} taken");
        }
    }

    #[test]
    fn help_and_version_open_no_window_wherever_they_are() {
        for args in [&["-h"][..], &["--help"], &["gumbo", "--help", "-x"]] {
            assert!(matches!(
                asked(args.iter().map(|a| a.to_string()).collect()),
                Ok(Start::Help)
            ));
        }
        for args in [&["-V"][..], &["--version"], &["-l", "work", "-V"]] {
            assert!(matches!(
                asked(args.iter().map(|a| a.to_string()).collect()),
                Ok(Start::Version)
            ));
        }
        assert_eq!(
            shown(&["gumbo", "--", "ls", "--help"]),
            ["run Some(\"gumbo\") None ls --help"]
        );
    }

    #[test]
    fn foreground_is_a_flag_before_a_command_and_a_word_of_it_after() {
        assert!(opened(&["--foreground", "gumbo"]).foreground);
        assert!(!opened(&["gumbo"]).foreground);
        let after = opened(&["gumbo", "--", "fg", "--foreground"]);
        assert!(!after.foreground);
        assert_eq!(
            shown(&["--foreground", "gumbo", "--", "fg", "--foreground"]),
            ["run Some(\"gumbo\") None fg --foreground"]
        );
    }

    #[test]
    fn a_command_after_the_last_opening_is_run_there_its_words_joined() {
        assert_eq!(
            shown(&["gumbo", "@felt", "--", "make", "-j", "4"]),
            ["name gumbo None", "run None Some(\"felt\") make -j 4"]
        );
        assert_eq!(shown(&["b@m", "--"]), ["run Some(\"b\") Some(\"m\") "]);
    }

    #[test]
    fn no_arguments_open_nothing() {
        assert!(shown(&[]).is_empty());
    }

    #[test]
    fn a_layout_is_named_with_layout() {
        let a = opened(&["--layout", "work@stone", "gumbo"]);
        assert_eq!(
            a.layout,
            Some(Want::Join {
                name: "work".into(),
                host: Some("stone".into())
            })
        );
        assert_eq!(a.targets.len(), 1);
        assert!(
            asked(vec!["-l".into()])
                .err()
                .unwrap()
                .contains("needs a layout")
        );
        assert!(
            asked(vec!["-l".into(), "@stone".into()])
                .err()
                .unwrap()
                .contains("names no layout")
        );
        assert_eq!(opened(&[]).layout, None);
    }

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
    fn a_drop_near_a_side_goes_beside_the_pane_there_and_in_the_middle_in_a_tab() {
        assert_eq!(zone_at(0.1, 0.5), Zone::Left);
        assert_eq!(zone_at(0.9, 0.5), Zone::Right);
        assert_eq!(zone_at(0.5, 0.05), Zone::Top);
        assert_eq!(zone_at(0.5, 0.8), Zone::Bottom);
        assert_eq!(zone_at(0.5, 0.5), Zone::Middle);
        assert_eq!(zone_at(0.1, 0.05), Zone::Top, "the nearer side");
        let mut t = Tree::default();
        t.apply(placed(Place::Across, None, leaf(1))).unwrap();
        let s1 = t.leaves()[0].0;
        t.apply(dropped(Zone::Left, s1, leaf(2))).unwrap();
        t.apply(dropped(Zone::Bottom, s1, leaf(3))).unwrap();
        let labels: Vec<_> = t.leaves().iter().map(|(_, l)| l.label.clone()).collect();
        assert_eq!(labels, ["s2", "s1", "s3"]);
        let Some(Node {
            kind: Kind::Split { across, .. },
            ..
        }) = &t.root
        else {
            panic!("{:?}", t.root)
        };
        assert!(*across);
        assert!(matches!(
            dropped(Zone::Middle, s1, leaf(4)),
            Edit::Tab { at: Some(a), .. } if a == s1
        ));
        assert!(matches!(
            dropped(Zone::Top, s1, leaf(4)),
            Edit::Split {
                across: false,
                after: false,
                ..
            }
        ));
    }

    #[test]
    fn a_sections_other_sessions_follow_its_first_in_tabs_after_its_new_pane_in_order() {
        use super::{Following, followed};
        let mut t = Tree::default();
        t.apply(placed(Place::Across, None, leaf(1))).unwrap();
        let f = Following {
            sid: [2; 16],
            panes: 0,
            rest: vec![leaf(3), leaf(4)],
        };
        assert_eq!(followed(&f, t.root.as_ref()), None, "not in a view yet");
        assert_eq!(followed(&f, None), None);
        let s1 = t.leaves()[0].0;
        t.apply(dropped(Zone::Right, s1, leaf(2))).unwrap();
        for e in followed(&f, t.root.as_ref()).unwrap() {
            t.apply(e).unwrap();
        }
        let labels: Vec<_> = t.leaves().iter().map(|(_, l)| l.label.clone()).collect();
        assert_eq!(labels, ["s1", "s2", "s3", "s4"]);
        let root = t.root.as_ref().unwrap();
        assert!(matches!(root.children()[1].kind, Kind::Tabs { .. }));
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
    fn a_divider_dragged_shares_the_room_of_the_two_beside_it_and_leaves_each_a_little() {
        let shares = [250, 250, 500];
        assert_eq!(dragged(&shares, 0, 0.1), [100, 400, 500]);
        assert_eq!(dragged(&shares, 1, 0.75), [250, 500, 250]);
        assert_eq!(dragged(&shares, 0, -3.), [50, 450, 500], "past the edge");
        assert_eq!(dragged(&shares, 1, 2.), [250, 700, 50]);
        let d = dragged(&shares, 1, 0.6);
        assert_eq!(d.iter().sum::<u16>(), WHOLE);
    }

    #[test]
    fn nested_groups_keep_their_own_tabs_as_others_close_and_fold_them() {
        let pane = |id: NodeId| Node {
            name: String::new(),
            id,
            kind: Kind::Pane(leaf(id as u8)),
        };
        let tabs = |id: NodeId, active: usize, tabs: Vec<Node>| Node {
            name: String::new(),
            id,
            kind: Kind::Tabs { active, tabs },
        };
        let split = |id: NodeId, parts: Vec<Node>| Node {
            name: String::new(),
            id,
            kind: Kind::Split {
                across: true,
                sizes: vec![WHOLE / parts.len() as u16; parts.len()],
                parts,
            },
        };
        let view = |root: Node| crate::owner::View {
            lid: [0; 16],
            name: "l".into(),
            host: "h".into(),
            key: [0; 32],
            root: Some(root),
            done: 0,
        };
        let shown = |o: &crate::Open| {
            let r = o.root().unwrap();
            let hidden = hidden_leaves(r);
            let mut s: Vec<_> = r
                .leaves()
                .into_iter()
                .map(|(id, _)| id)
                .filter(|id| !hidden.contains(id))
                .collect();
            s.sort();
            s
        };
        let inner = |active, ps: Vec<Node>| tabs(20, active, ps);
        let mut o = crate::Open::new(1);
        o.take(view(tabs(
            9,
            0,
            vec![
                split(30, vec![pane(1), inner(0, vec![pane(2), pane(3)])]),
                pane(4),
            ],
        )));
        o.show(20, 1);
        assert_eq!(shown(&o), [1, 3]);
        o.take(view(tabs(
            9,
            1,
            vec![
                pane(5),
                split(30, vec![pane(1), inner(0, vec![pane(2), pane(3)])]),
                pane(4),
            ],
        )));
        assert_eq!(
            shown(&o),
            [1, 3],
            "a tab put before the one shown, by another, moves nothing"
        );
        o.take(view(tabs(
            9,
            0,
            vec![split(30, vec![pane(1), inner(0, vec![pane(3)])]), pane(4)],
        )));
        assert_eq!(
            shown(&o),
            [1, 3],
            "a tab not shown here closed, both groups keep theirs"
        );
        o.take(view(tabs(
            9,
            0,
            vec![split(30, vec![pane(1), pane(3)]), pane(4)],
        )));
        assert_eq!(shown(&o), [1, 3], "a group of one folded into its pane");
        o.take(view(tabs(9, 0, vec![pane(4)])));
        assert_eq!(shown(&o), [4], "the tab shown closed: the one in its place");
    }

    #[test]
    fn the_groups_above_a_pane_go_from_the_root_down() {
        let pane = |id: NodeId| Node {
            name: String::new(),
            id,
            kind: Kind::Pane(leaf(id as u8)),
        };
        let inner = Node {
            name: String::new(),
            id: 20,
            kind: Kind::Tabs {
                active: 0,
                tabs: vec![pane(3), pane(4)],
            },
        };
        let root = Node {
            name: String::new(),
            id: 10,
            kind: Kind::Split {
                across: true,
                parts: vec![pane(1), inner],
                sizes: vec![WHOLE / 2; 2],
            },
        };
        assert_eq!(super::above(&root, 4), [10, 20]);
        assert_eq!(super::above(&root, 1), [10]);
        assert!(super::above(&root, 99).is_empty());
    }

    #[test]
    fn a_windows_tabs_are_its_own_and_follow_only_its_own_edits() {
        let pane = |id: NodeId| Node {
            name: String::new(),
            id,
            kind: Kind::Pane(leaf(id as u8)),
        };
        let tabs = |active: usize, tabs: Vec<Node>| Node {
            name: String::new(),
            id: 9,
            kind: Kind::Tabs { active, tabs },
        };
        let view = |root: Node, done: u64| crate::owner::View {
            lid: [0; 16],
            name: "l".into(),
            host: "h".into(),
            key: [0; 32],
            root: Some(root),
            done,
        };
        let shown = |o: &crate::Open| match &o.root().unwrap().kind {
            Kind::Tabs { active, .. } => Some(*active),
            _ => None,
        };
        let mut o = crate::Open::new(1);
        o.take(view(pane(1), 0));
        o.take(view(tabs(1, vec![pane(1), pane(2)]), 0));
        assert_eq!(
            shown(&o),
            Some(0),
            "a group made around a pane shown shows it"
        );
        o.show(9, 1);
        o.take(view(tabs(2, vec![pane(1), pane(2), pane(3)]), 0));
        assert_eq!(shown(&o), Some(1), "another's new tab leaves it be");
        o.take(view(tabs(2, vec![pane(1), pane(3)]), 0));
        assert_eq!(shown(&o), Some(1), "its tab gone, the one in its place");
        o.puts.push((1, crate::Made::Session(leaf(4).sid)));
        o.take(view(tabs(0, vec![pane(1), pane(3), pane(4)]), 1));
        assert_eq!(
            shown(&o),
            Some(2),
            "its own edit's new tab shown, whatever the owner shows"
        );
        o.show(9, 0);
        o.puts.push((2, crate::Made::Node(3)));
        o.take(view(tabs(1, vec![pane(1), pane(4), pane(3)]), 1));
        assert_eq!(
            shown(&o),
            Some(0),
            "another's move, before its own is taken, is not taken for it"
        );
        o.take(view(tabs(1, vec![pane(1), pane(4), pane(3)]), 2));
        assert_eq!(shown(&o), Some(2), "the view its move made shows it");
        o.show(9, 0);
        o.take(view(tabs(1, vec![pane(1), pane(4), pane(3)]), 2));
        assert_eq!(
            shown(&o),
            Some(0),
            "shown once, then the window's own again"
        );
        assert!(o.puts.is_empty());
    }

    fn leaf(n: u8) -> Leaf {
        Leaf {
            sid: [n; 16],
            host: [1; 32],
            label: format!("s{n}"),
        }
    }

    /// the edit a session dropped on a zone of the pane `at` makes; a zone never puts a tab before
    fn dropped(zone: Zone, at: delish::layout::NodeId, l: Leaf) -> Edit {
        let root = Node {
            id: at,
            name: String::new(),
            kind: Kind::Pane(leaf(0)),
        };
        joined(&root, at, put_in(zone), l)
    }

    /// the tabs s1 to s4 dragged from one place onto another, in the order they end in
    fn dragged_tab(from: usize, to: usize) -> Vec<String> {
        let mut t = Tree::default();
        t.apply(placed(Place::Tab, None, leaf(1))).unwrap();
        for n in 2..=4 {
            let last = t.leaves().last().unwrap().0;
            t.apply(placed(Place::Tab, Some(last), leaf(n))).unwrap();
        }
        let ids: Vec<_> = t.leaves().iter().map(|(id, _)| *id).collect();
        let put = Put::Tab { after: from < to };
        t.apply(Edit::Move {
            node: ids[from],
            at: ids[to],
            put,
        })
        .unwrap();
        t.leaves().iter().map(|(_, l)| l.label.clone()).collect()
    }

    #[test]
    fn a_tab_dragged_onto_another_takes_its_place() {
        assert_eq!(dragged_tab(0, 2), ["s2", "s3", "s1", "s4"]);
        assert_eq!(dragged_tab(3, 1), ["s1", "s4", "s2", "s3"]);
        assert_eq!(dragged_tab(2, 0), ["s3", "s1", "s2", "s4"]);
        assert_eq!(dragged_tab(3, 0), ["s4", "s1", "s2", "s3"]);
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

    #[test]
    fn a_layouts_tab_dragged_onto_another_takes_its_place() {
        let mut v = vec![1, 2, 3, 4];
        reorder(&mut v, 0, 2);
        assert_eq!(v, [2, 3, 1, 4]);
        reorder(&mut v, 3, 0);
        assert_eq!(v, [4, 2, 3, 1]);
        reorder(&mut v, 1, 9);
        assert_eq!(v, [4, 2, 3, 1], "past the end, nothing");
    }

    /// two tabs, s1 and s2, s2 shown
    fn two_tabs() -> Tree {
        let mut t = Tree::default();
        t.apply(placed(Place::Tab, None, leaf(1))).unwrap();
        let s1 = t.leaves()[0].0;
        t.apply(placed(Place::Tab, Some(s1), leaf(2))).unwrap();
        t
    }

    #[test]
    fn a_new_layout_made_empty_takes_a_shell_here_and_any_other_is_as_asked() {
        let new = Want::New {
            name: None,
            host: None,
            root: None,
        };
        assert!(matches!(
            filled(&new, Vec::new()).as_slice(),
            [Target::New { host: None }]
        ));
        let asked = vec![Target::New {
            host: Some("metal".into()),
        }];
        assert!(matches!(
            filled(&new, asked).as_slice(),
            [Target::New { host: Some(h) }] if h == "metal"
        ));
        let join = Want::Join {
            name: "a".into(),
            host: None,
        };
        assert!(filled(&join, Vec::new()).is_empty());
    }

    #[test]
    fn a_tab_dropped_down_on_its_own_pane_goes_under_its_group() {
        let mut t = two_tabs();
        let root = t.root.clone().unwrap();
        let s2 = t.leaves()[1].0;
        let down = put_in(Zone::Bottom);
        let e = moved(&root, s2, s2, down).unwrap().unwrap();
        assert_eq!(
            e,
            Edit::Move {
                node: s2,
                at: root.id,
                put: down
            }
        );
        t.apply(e).unwrap();
        let root = t.root.clone().unwrap();
        assert!(matches!(root.kind, Kind::Split { across: false, .. }));
        let names: Vec<_> = t.leaves().iter().map(|(_, l)| l.label.clone()).collect();
        assert_eq!(names, ["s1", "s2"], "s2 under s1");
    }

    #[test]
    fn a_tab_dropped_on_another_pane_goes_beside_that_pane() {
        let t = two_tabs();
        let root = t.root.clone().unwrap();
        let (s1, s2) = (t.leaves()[0].0, t.leaves()[1].0);
        let right = put_in(Zone::Right);
        assert_eq!(
            moved(&root, s1, s2, right),
            Ok(Some(Edit::Move {
                node: s1,
                at: s2,
                put: right
            }))
        );
    }

    #[test]
    fn a_drop_that_would_change_nothing_does_nothing_and_a_gone_node_says_so() {
        let t = two_tabs();
        let root = t.root.clone().unwrap();
        let s2 = t.leaves()[1].0;
        assert_eq!(moved(&root, s2, s2, put_in(Zone::Middle)), Ok(None));
        assert_eq!(moved(&root, root.id, s2, put_in(Zone::Left)), Ok(None));
        assert!(moved(&root, 999, s2, put_in(Zone::Left)).is_err());
        let mut t = Tree::default();
        t.apply(placed(Place::Tab, None, leaf(1))).unwrap();
        let s1 = t.leaves()[0].0;
        t.apply(placed(Place::Across, Some(s1), leaf(2))).unwrap();
        let root = t.root.clone().unwrap();
        assert_eq!(
            moved(&root, s1, s1, put_in(Zone::Right)),
            Ok(None),
            "a part of a split dropped on itself"
        );
    }

    #[test]
    fn the_log_has_a_tree_on_one_line() {
        let t = two_tabs();
        let root = t.root.clone().unwrap();
        let (s1, s2) = (t.leaves()[0].0, t.leaves()[1].0);
        assert_eq!(
            outline(&root),
            format!("tabs#{}[s1#{s1} s2#{s2}*]", root.id)
        );
    }

    #[test]
    fn a_node_moved_onto_a_panes_side_goes_beside_it_that_way_and_in_its_middle_in_a_tab() {
        assert_eq!(
            put_in(Zone::Left),
            Put::Split {
                across: true,
                after: false
            }
        );
        assert_eq!(
            put_in(Zone::Bottom),
            Put::Split {
                across: false,
                after: true
            }
        );
        assert_eq!(put_in(Zone::Middle), Put::Tab { after: true });
    }

    #[test]
    fn a_session_joined_before_a_tab_goes_after_the_one_before_it() {
        let mut t = Tree::default();
        t.apply(placed(Place::Tab, None, leaf(1))).unwrap();
        let s1 = t.leaves()[0].0;
        t.apply(placed(Place::Tab, Some(s1), leaf(2))).unwrap();
        let s2 = t.leaves()[1].0;
        let root = t.root.clone().unwrap();
        let e = joined(&root, s2, Put::Tab { after: false }, leaf(3));
        assert_eq!(
            e,
            Edit::Tab {
                at: Some(s1),
                leaf: leaf(3)
            }
        );
        t.apply(e).unwrap();
        let order: Vec<_> = t.leaves().iter().map(|(_, l)| l.label.clone()).collect();
        assert_eq!(order, ["s1", "s3", "s2"]);
        let root = t.root.clone().unwrap();
        let first = joined(&root, s1, Put::Tab { after: false }, leaf(4));
        assert_eq!(
            first,
            Edit::Tab {
                at: Some(s1),
                leaf: leaf(4)
            },
            "none before the first"
        );
        let split = Put::Split {
            across: false,
            after: true,
        };
        assert!(matches!(
            joined(&root, s1, split, leaf(4)),
            Edit::Split {
                across: false,
                after: true,
                ..
            }
        ));
    }

    #[test]
    fn a_new_pane_goes_across_down_or_in_a_tab_beside_the_focused_one() {
        let mut t = Tree::default();
        t.apply(placed(Place::Across, None, leaf(1))).unwrap();
        let s1 = t.leaves()[0].0;
        t.apply(placed(Place::Down, Some(s1), leaf(2))).unwrap();
        t.apply(placed(Place::Tab, Some(s1), leaf(3))).unwrap();
        let root = t.root.as_ref().unwrap();
        let Kind::Split { across, parts, .. } = &root.kind else {
            panic!("{root:?}")
        };
        assert!(!across);
        assert!(matches!(parts[0].kind, Kind::Tabs { active: 1, .. }));
        assert!(matches!(
            placed(Place::Tab, Some(9), leaf(4)),
            Edit::Tab { at: Some(9), .. }
        ));
        for place in [Place::Across, Place::Down, Place::Tab] {
            assert_eq!(placed_sid(&placed(place, None, leaf(5))), Some([5; 16]));
        }
        assert_eq!(placed_sid(&Edit::Remove { node: 1 }), None);
    }

    #[test]
    fn a_focused_pane_hidden_by_its_tabs_gives_focus_to_the_tab_shown_there() {
        let mut t = Tree::default();
        t.apply(placed(Place::Across, None, leaf(1))).unwrap();
        let one = t.leaves()[0].0;
        t.apply(placed(Place::Across, Some(one), leaf(2))).unwrap();
        let two = t.leaves()[1].0;
        t.apply(placed(Place::Tab, Some(two), leaf(3))).unwrap();
        let three = t.leaves()[2].0;
        let root = t.root.clone().unwrap();
        assert_eq!(focus_instead(&root, two), Some(three));
        let Kind::Split { parts, .. } = &root.kind else {
            panic!("{root:?}")
        };
        t.show(parts[1].id, 0).unwrap();
        assert_eq!(focus_instead(t.root.as_ref().unwrap(), three), Some(two));

        let pane = |id: NodeId| Node {
            name: String::new(),
            id,
            kind: Kind::Pane(leaf(id as u8)),
        };
        let tabs = |id: NodeId, active: usize, tabs: Vec<Node>| Node {
            name: String::new(),
            id,
            kind: Kind::Tabs { active, tabs },
        };
        let inner = tabs(20, 1, vec![pane(3), pane(4)]);
        let root = Node {
            name: String::new(),
            id: 10,
            kind: Kind::Split {
                across: true,
                parts: vec![pane(1), tabs(30, 0, vec![pane(2), inner])],
                sizes: vec![WHOLE / 2; 2],
            },
        };
        assert_eq!(
            focus_instead(&root, 3),
            Some(2),
            "the inner group is hidden too"
        );
    }

    #[test]
    fn panes_in_tabs_not_shown_are_hidden_however_deep() {
        let mut t = Tree::default();
        t.apply(placed(Place::Across, None, leaf(1))).unwrap();
        let s1 = t.leaves()[0].0;
        t.apply(placed(Place::Tab, Some(s1), leaf(2))).unwrap();
        let s2 = t.leaves()[1].0;
        t.apply(placed(Place::Across, Some(s2), leaf(3))).unwrap();
        let root: &Node = t.root.as_ref().unwrap();
        let ids: Vec<_> = t.leaves().iter().map(|(id, _)| *id).collect();
        assert_eq!(hidden_leaves(root), [ids[0]].into_iter().collect());
        let tabs = root.id;
        t.show(tabs, 0).unwrap();
        let hidden = hidden_leaves(t.root.as_ref().unwrap());
        assert_eq!(hidden, [ids[1], ids[2]].into_iter().collect());
    }

    #[test]
    fn tab_and_focus_steps_go_round_and_skip_what_is_hidden() {
        let mut t = Tree::default();
        t.apply(placed(Place::Across, None, leaf(1))).unwrap();
        let s1 = t.leaves()[0].0;
        t.apply(placed(Place::Tab, Some(s1), leaf(2))).unwrap();
        t.apply(placed(Place::Tab, Some(s1), leaf(3))).unwrap();
        let tabs = t.root.as_ref().unwrap().id;
        t.apply(placed(Place::Across, Some(tabs), leaf(4))).unwrap();
        let root = t.root.clone().unwrap();
        let ids: Vec<_> = root.leaves().iter().map(|(id, _)| *id).collect();
        let Some(Kind::Tabs { active, .. }) = root.find(tabs).map(|n| &n.kind) else {
            panic!("{root:?}")
        };
        let active = *active as u32;
        let step = |at, n| tab_pick(&root, at, TabPick::Step(n));
        assert_eq!(
            step(ids[active as usize], 1),
            Some((tabs, (active + 1) % 3))
        );
        assert_eq!(step(ids[0], -1), Some((tabs, (active + 2) % 3)));
        assert_eq!(step(ids[3], 1), None, "not in a tab group");
        assert_eq!(tab_pick(&root, ids[0], TabPick::Nth(1)), Some((tabs, 1)));
        assert_eq!(
            tab_pick(&root, ids[0], TabPick::Nth(5)),
            None,
            "no sixth tab"
        );
        assert_eq!(tab_pick(&root, ids[0], TabPick::Last), Some((tabs, 2)));
        let shown = ids[active as usize];
        assert_eq!(focus_toward(&root, Some(shown), Dir::Right), Some(ids[3]));
        assert_eq!(
            focus_toward(&root, Some(ids[3]), Dir::Left),
            Some(shown),
            "the tab shown"
        );
        assert_eq!(
            focus_toward(&root, Some(ids[3]), Dir::Right),
            None,
            "the edge"
        );
        assert_eq!(focus_toward(&root, None, Dir::Right), Some(shown));
    }

    #[test]
    fn focus_goes_by_direction_in_a_grid_of_four() {
        let mut t = Tree::default();
        t.apply(placed(Place::Across, None, leaf(1))).unwrap();
        let tl = t.leaves()[0].0;
        t.apply(placed(Place::Across, Some(tl), leaf(2))).unwrap();
        let tr = t.leaves()[1].0;
        t.apply(placed(Place::Down, Some(tl), leaf(3))).unwrap();
        t.apply(placed(Place::Down, Some(tr), leaf(4))).unwrap();
        let root = t.root.clone().unwrap();
        let id = |n: u8| {
            root.leaves()
                .iter()
                .find(|(_, l)| l.sid == [n; 16])
                .map(|(id, _)| *id)
                .unwrap()
        };
        let (tl, tr, bl, br) = (id(1), id(2), id(3), id(4));
        assert_eq!(focus_toward(&root, Some(tl), Dir::Right), Some(tr));
        assert_eq!(focus_toward(&root, Some(tl), Dir::Down), Some(bl));
        assert_eq!(focus_toward(&root, Some(br), Dir::Up), Some(tr));
        assert_eq!(focus_toward(&root, Some(br), Dir::Left), Some(bl));
        assert_eq!(focus_toward(&root, Some(bl), Dir::Down), None);
    }

    #[test]
    fn a_first_window_is_the_largest_16_9_size_within_80_percent_of_the_display() {
        use gpui_kit::{px, size};
        let on = |w: f32, h: f32| first_size(Some(size(px(w), px(h))));
        assert_eq!(on(2560., 1400.), size(px(1920.), px(1080.)));
        assert_eq!(on(1920., 1040.), size(px(1280.), px(720.)));
        assert_eq!(on(2048., 1130.), size(px(1600.), px(900.)));
        assert_eq!(on(1280., 680.), size(px(1280.), px(720.)));
        assert_eq!(first_size(None), size(px(1280.), px(720.)));
    }

    #[test]
    fn a_kept_place_is_moved_onto_its_display_and_let_go_when_it_is_off_it_or_too_big() {
        use gpui_kit::{Bounds, point, px, size};
        let b =
            |x: f32, y: f32, w: f32, h: f32| Bounds::new(point(px(x), px(y)), size(px(w), px(h)));
        let d = b(0., 0., 1920., 1080.);
        assert_eq!(
            onto(b(100., 50., 1200., 760.), d),
            Some(b(100., 50., 1200., 760.))
        );
        assert_eq!(
            onto(b(1000., -200., 1200., 760.), d),
            Some(b(720., 0., 1200., 760.))
        );
        assert_eq!(onto(b(3000., 50., 1200., 760.), d), None);
        assert_eq!(onto(b(0., 0., 2560., 1440.), d), None);
    }
}
