//! delish's GUI: every session and layout in the graph in a list, and a window that is one layout, its splits, tabs
//! and panes kept by the layout's host and each pane a session.
#![windows_subsystem = "windows"]

mod link;
mod log;
mod menus;
mod owner;
mod side;
mod terminal;

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use delish::layout::{Edit, Kind, Leaf, Node, NodeId, WHOLE};
use delish::msg::{Key, LayoutEntry, Sid, Size};
use gpui_kit::component::menu::AppMenuBar;
use gpui_kit::component::menu::ContextMenuExt as _;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, IconName};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use link::Target;
use log::log;
use menus::item;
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
}

/// what a drag into the layout carries: a listed session, or a pane moved from where it is
#[derive(Clone)]
enum Carried {
    Session(Leaf),
    Pane { node: NodeId, leaf: Leaf },
}

/// what is drawn under the pointer while a session or pane is dragged
struct Carrying(String);

impl Render for Carrying {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_2()
            .py_1()
            .bg(rgb(0x373b41))
            .text_color(rgb(0xc5c8c6))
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

/// the edit that puts a dropped pane in a zone of the pane `at`
fn dropped(zone: Zone, at: NodeId, leaf: Leaf) -> Edit {
    let split = |across, after| Edit::Split {
        at: Some(at),
        across,
        after,
        leaf: leaf.clone(),
    };
    match zone {
        Zone::Left => split(true, false),
        Zone::Right => split(true, true),
        Zone::Top => split(false, false),
        Zone::Bottom => split(false, true),
        Zone::Middle => Edit::Tab { at: Some(at), leaf },
    }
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

struct Workspace {
    listed: Vec<Listed>,
    hosts: Vec<String>,
    layouts: Vec<ListedLayout>,
    /// the layout this window is, while its owner is reached
    held: Option<owner::Held>,
    /// the layout as its owner sent it last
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
    /// counts the layouts this window has been: an answer about an earlier one is let go
    generation: u64,
    /// why the last thing asked failed
    said: Option<String>,
    /// why the sessions cannot be listed, until they can
    unlisted: Option<String>,
    sidebar_w: f32,
    sidebar_shown: bool,
    /// the pane and zone a drag is over
    zone: Option<(NodeId, Zone)>,
    /// the window's own, for its menus' actions while no pane has focus
    focus_handle: FocusHandle,
    /// the menu bar Linux and Windows draw in the window
    bar: Option<Entity<AppMenuBar>>,
    /// panes being moved: each is taken out of its place once a view has its session in one more pane
    moving: Vec<Moving>,
}

/// a pane dragged to a new place, waiting for the owner to put it there
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Moving {
    sid: Sid,
    from: NodeId,
    /// the panes on the session when it was dropped
    panes: usize,
}

/// what a view means for a pane being moved: taken out of where it was, still waited for, or let be as the place it
/// was taken from is gone
#[derive(Debug, PartialEq, Eq)]
enum Moved {
    TakeOut(NodeId),
    Wait,
    Gone,
}

fn moved(m: &Moving, root: Option<&Node>) -> Moved {
    let Some(root) = root else {
        return Moved::Gone;
    };
    if root.find(m.from).is_none() {
        return Moved::Gone;
    }
    let panes = root.leaves().iter().filter(|(_, l)| l.sid == m.sid).count();
    if panes > m.panes {
        Moved::TakeOut(m.from)
    } else {
        Moved::Wait
    }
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
        Workspace {
            listed: Vec::new(),
            hosts: Vec::new(),
            layouts: Vec::new(),
            held: None,
            view: None,
            away: None,
            panes: HashMap::new(),
            joining: HashSet::new(),
            adopt: Vec::new(),
            focused: None,
            dragged: HashMap::new(),
            generation: 0,
            said: None,
            unlisted: None,
            sidebar_w: 240.,
            sidebar_shown: true,
            zone: None,
            focus_handle: cx.focus_handle(),
            bar: (!cfg!(target_os = "macos")).then(|| AppMenuBar::new(cx)),
            moving: Vec::new(),
        }
    }

    fn listed(&mut self, got: std::io::Result<link::Graph>, cx: &mut Context<Self>) {
        let why = got.as_ref().err().map(|e| format!("no delishd here: {e}"));
        if why != self.unlisted {
            log(why.as_deref().unwrap_or("delishd lists the sessions again"));
            self.unlisted = why;
        }
        if let Ok(link::Graph {
            entries,
            names,
            here,
            layouts,
        }) = got
        {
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
            self.layouts = listed_layouts(&layouts, &names, &here, &entries);
        }
        cx.notify();
    }

    /// this window made the layout `want` asks for, its panes and edits the new one's
    fn open_layout(
        &mut self,
        want: Want,
        then: Vec<Target>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.let_go(cx);
        let generation = self.generation;
        cx.spawn_in(window, async move |this, cx| {
            let got = cx
                .background_executor()
                .spawn(async move { owner::join(want) })
                .await;
            let _ = this.update_in(cx, |w, window, cx| {
                if w.generation != generation {
                    return;
                }
                match got {
                    Ok((view, held)) => {
                        w.held_layout(view, held, window, cx);
                        for t in then {
                            w.add(t, Place::Across, window, cx);
                        }
                    }
                    Err(why) => w.said = Some(why),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// the layout this window was, let go: its panes leave their sessions, which run on
    fn let_go(&mut self, cx: &mut Context<Self>) {
        self.generation += 1;
        self.held = None;
        self.view = None;
        self.away = None;
        self.dragged.clear();
        self.joining.clear();
        let adopted = self.adopt.drain(..).map(|a| a.pane);
        for pane in self.panes.drain().map(|(_, p)| p).chain(adopted) {
            pane.update(cx, |p, _| p.leave());
        }
        self.focused = None;
        self.moving.clear();
    }

    fn held_layout(
        &mut self,
        view: owner::View,
        held: owner::Held,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let heard = held.heard.clone();
        self.held = Some(held);
        self.away = None;
        let generation = self.generation;
        cx.spawn_in(window, async move |this, cx| {
            while let Ok(h) = heard.recv().await {
                let gone = this
                    .update_in(cx, |w, window, cx| {
                        w.generation != generation || w.heard(h, window, cx)
                    })
                    .unwrap_or(true);
                if gone {
                    break;
                }
            }
        })
        .detach();
        self.viewed(view, window, cx);
    }

    /// what the layout's owner said; whether this window is done hearing it
    fn heard(&mut self, h: owner::Heard, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let done = match h {
            owner::Heard::View(v) => {
                self.viewed(v, window, cx);
                false
            }
            owner::Heard::Unedited(why, edit) => {
                if let Some(sid) = placed_sid(&edit)
                    && let Some(i) = self.adopt.iter().position(|a| a.sid == sid)
                {
                    let a = self.adopt.remove(i);
                    a.pane
                        .update(cx, |p, _| if a.made { p.close() } else { p.leave() });
                }
                if let Some(sid) = placed_sid(&edit) {
                    self.moving.retain(|m| m.sid != sid);
                }
                self.said = Some(why);
                false
            }
            owner::Heard::Closed(by) => {
                let name = self.title();
                log(&format!("layout {name} closed by {by}"));
                self.let_go(cx);
                self.said = Some(format!("{name} was closed by {by}"));
                true
            }
            owner::Heard::Lost(why) => {
                log(&format!("layout {}: lost: {why}", self.title()));
                self.held = None;
                self.away = Some(why);
                self.rejoin(window, cx);
                true
            }
        };
        cx.notify();
        done
    }

    /// the layout joined again, by its name on its host, until its owner answers or the window is another's
    fn rejoin(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(v) = &self.view else { return };
        let want = Want::Join {
            name: v.name.clone(),
            host: Some(v.host.clone()),
        };
        let generation = self.generation;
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
                        if w.generation != generation {
                            return false;
                        }
                        match got {
                            Ok((view, held))
                                if w.view.as_ref().is_some_and(|v| v.lid == view.lid) =>
                            {
                                log(&format!("layout {}@{}: back", view.name, view.host));
                                w.held_layout(view, held, window, cx);
                                false
                            }
                            Ok((view, _)) => {
                                let why = format!(
                                    "{} is gone: {}@{} is another layout",
                                    w.title(),
                                    view.name,
                                    view.host
                                );
                                log(&why);
                                w.let_go(cx);
                                w.said = Some(why);
                                cx.notify();
                                false
                            }
                            // its host is back without it, as after its delishd restarted
                            Err(why) if why.starts_with("no layout is named") => {
                                let why = format!("{} is gone: {why}", w.title());
                                log(&why);
                                w.let_go(cx);
                                w.said = Some(why);
                                cx.notify();
                                false
                            }
                            Err(why) => {
                                w.away = Some(why);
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

    fn title(&self) -> String {
        self.view
            .as_ref()
            .map_or_else(|| "delish".into(), |v| format!("{}@{}", v.name, v.host))
    }

    /// a view from the owner: a pane for each leaf, joined to its session by sid unless this window opened it already;
    /// panes no leaf has any more leave; panes in tabs not shown are hidden
    fn viewed(&mut self, view: owner::View, window: &mut Window, cx: &mut Context<Self>) {
        window.set_window_title(&format!("{}@{} · delish", view.name, view.host));
        let leaves: Vec<(NodeId, Leaf)> = view.root.as_ref().map_or_else(Vec::new, |r| {
            r.leaves()
                .into_iter()
                .map(|(id, l)| (id, l.clone()))
                .collect()
        });
        let hidden = view.root.as_ref().map_or_else(HashSet::new, hidden_leaves);
        for m in std::mem::take(&mut self.moving) {
            match moved(&m, view.root.as_ref()) {
                Moved::TakeOut(node) => {
                    if let Some(h) = &self.held {
                        h.edit(Edit::Remove { node });
                    }
                }
                Moved::Wait => self.moving.push(m),
                Moved::Gone => {}
            }
        }
        self.view = Some(view);
        self.dragged.clear();
        let ids: HashSet<NodeId> = leaves.iter().map(|(id, _)| *id).collect();
        let sids: HashMap<NodeId, Sid> = leaves.iter().map(|(id, l)| (*id, l.sid)).collect();
        for id in self.panes.keys().copied().collect::<Vec<_>>() {
            if sids.get(&id) != Some(&self.panes[&id].read(cx).sid) {
                let pane = self.panes.remove(&id).expect("listed");
                pane.update(cx, |p, _| {
                    log(&format!("{}@{}: its pane taken out", p.name, p.host));
                    p.leave()
                });
            }
        }
        for (id, leaf) in leaves {
            if self.panes.contains_key(&id) || self.joining.contains(&id) {
                continue;
            }
            if let Some(i) = self.adopt.iter().position(|a| a.sid == leaf.sid) {
                let pane = self.adopt.remove(i).pane;
                let focus = pane.read(cx).focus_handle().clone();
                window.focus(&focus, cx);
                self.focused = Some(id);
                self.panes.insert(id, pane);
                continue;
            }
            self.join_pane(id, leaf, window, cx);
        }
        for (id, pane) in &self.panes {
            let hide = hidden.contains(id);
            pane.update(cx, |p, _| p.hide(hide));
        }
        if self.focused.is_none_or(|f| !ids.contains(&f)) {
            self.focused = leaves_in_order(self.view.as_ref())
                .into_iter()
                .find(|id| !hidden.contains(id));
        }
        cx.notify();
    }

    /// a leaf's session joined into its pane, on another thread, as the answer may come from another host
    fn join_pane(&mut self, id: NodeId, leaf: Leaf, window: &mut Window, cx: &mut Context<Self>) {
        self.joining.insert(id);
        let generation = self.generation;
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
                w.joining.remove(&id);
                let wanted = w.generation == generation
                    && leaves_in_order(w.view.as_ref()).contains(&id)
                    && !w.panes.contains_key(&id);
                match got {
                    Ok(joined) if wanted => {
                        let pane = cx.new(|cx| TerminalView::new(joined, size, cx));
                        cx.observe(&pane, |_, _, cx| cx.notify()).detach();
                        let hidden = w
                            .view
                            .as_ref()
                            .and_then(|v| v.root.as_ref())
                            .is_some_and(|r| hidden_leaves(r).contains(&id));
                        pane.update(cx, |p, _| p.hide(hidden));
                        w.panes.insert(id, pane);
                    }
                    Ok(joined) => joined.link.leave(),
                    Err(why) => w.said = Some(format!("{}: {why}", leaf.label)),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn unreached(&self) -> String {
        format!(
            "{} cannot be changed while its host is out of reach",
            self.title()
        )
    }

    fn edit(&mut self, e: Edit) {
        match &self.held {
            Some(h) => h.edit(e),
            None => self.said = Some(self.unreached()),
        }
    }

    /// a session joined, then put in a pane beside the focused one; the pane is this one once the owner's view has it
    fn add(&mut self, target: Target, place: Place, window: &mut Window, cx: &mut Context<Self>) {
        if self.held.is_none() {
            self.said = Some(self.unreached());
            cx.notify();
            return;
        }
        let size = Size { rows: 24, cols: 80 };
        let (at, generation) = (self.focused, self.generation);
        let made = matches!(target, Target::New { .. } | Target::Run { name: None, .. });
        cx.spawn_in(window, async move |this, cx| {
            let got = cx
                .background_executor()
                .spawn(async move { link::join(target, size) })
                .await;
            let _ = this.update_in(cx, |w, _, cx| {
                match got {
                    Ok(joined) if w.generation == generation => {
                        let leaf = Leaf {
                            sid: joined.sid,
                            host: joined.key,
                            label: joined.name.clone(),
                        };
                        let pane = cx.new(|cx| TerminalView::new(joined, size, cx));
                        cx.observe(&pane, |_, _, cx| cx.notify()).detach();
                        w.adopt.push(Adopted {
                            sid: leaf.sid,
                            pane,
                            made,
                        });
                        w.edit(placed(place, at, leaf));
                        w.said = None;
                    }
                    Ok(joined) => joined.link.leave(),
                    Err(e) => w.said = Some(e),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// a session already running, put in a pane beside the focused one
    fn add_listed(&mut self, s: &Listed, place: Place, cx: &mut Context<Self>) {
        self.edit(placed(place, self.focused, s.leaf()));
        cx.notify();
    }

    /// what a drag carried, dropped on the pane `at`, in the zone the drag was last over; a pane moved leaves where it
    /// was once it is in its new place
    fn drop_on(&mut self, at: NodeId, c: &Carried, cx: &mut Context<Self>) {
        let zone = match self.zone.take() {
            Some((id, z)) if id == at => z,
            _ => Zone::Middle,
        };
        match c.clone() {
            Carried::Session(leaf) => self.edit(dropped(zone, at, leaf)),
            Carried::Pane { node, .. } if node == at => {}
            Carried::Pane { node, leaf } => {
                let panes = self
                    .view
                    .as_ref()
                    .and_then(|v| v.root.as_ref())
                    .map_or(0, |r| {
                        r.leaves().iter().filter(|(_, l)| l.sid == leaf.sid).count()
                    });
                self.moving.push(Moving {
                    sid: leaf.sid,
                    from: node,
                    panes,
                });
                self.edit(dropped(zone, at, leaf));
            }
        }
        cx.notify();
    }

    /// the session in a pane, by name and host, as it is now
    fn pane_session(&self, id: NodeId, cx: &App) -> Option<(String, String)> {
        let p = self.panes.get(&id)?.read(cx);
        Some((p.name.clone(), p.host.clone()))
    }

    fn rename_focused(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((name, host)) = self.focused.and_then(|f| self.pane_session(f, cx)) {
            self.rename_session(name, Some(host), window, cx);
        }
    }

    fn close_focused(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(f) = self.focused
            && let Some((name, host)) = self.pane_session(f, cx)
        {
            self.close_session(name, host, side::Closing::Pane(f), window, cx);
        }
    }

    fn this_layout(&self) -> Option<(String, String)> {
        self.view.as_ref().map(|v| (v.name.clone(), v.host.clone()))
    }

    /// a new login shell on the pane's host, beside it
    fn beside(&mut self, id: NodeId, place: Place, window: &mut Window, cx: &mut Context<Self>) {
        let Some(host) = self.panes.get(&id).map(|p| p.read(cx).host.clone()) else {
            return;
        };
        self.focused = Some(id);
        self.add(Target::New { host: Some(host) }, place, window, cx);
    }

    fn shortcut(&mut self, s: Shortcut, window: &mut Window, cx: &mut Context<Self>) {
        let root = self.view.as_ref().and_then(|v| v.root.clone());
        match s {
            Shortcut::Place(place) => match self.focused {
                Some(f) if self.panes.contains_key(&f) => self.beside(f, place, window, cx),
                _ => self.add(Target::New { host: None }, place, window, cx),
            },
            Shortcut::Remove => {
                if let Some(node) = self.focused {
                    self.edit(Edit::Remove { node });
                }
            }
            Shortcut::Tab(step) => {
                if let Some((tabs, index)) =
                    root.as_ref().and_then(|r| tab_step(r, self.focused?, step))
                {
                    self.edit(Edit::Show { tabs, index });
                }
            }
            Shortcut::Focus(step) => {
                if let Some(id) = root
                    .as_ref()
                    .and_then(|r| focus_step(r, self.focused, step))
                {
                    self.focus(id, window, cx);
                }
            }
        }
        cx.notify();
    }

    fn focus(&mut self, id: NodeId, window: &mut Window, cx: &mut Context<Self>) {
        self.focused = Some(id);
        if let Some(p) = self.panes.get(&id) {
            let handle = p.read(cx).focus_handle().clone();
            window.focus(&handle, cx);
        }
    }

    fn dragging(&mut self, d: SplitDrag, at: f32, cx: &mut Context<Self>) {
        let Some(shares) = self.shares(d.split) else {
            return;
        };
        if d.part + 1 < shares.len() {
            self.dragged.insert(d.split, dragged(&shares, d.part, at));
            cx.notify();
        }
    }

    fn dropped(&mut self, d: SplitDrag, cx: &mut Context<Self>) {
        if let Some(sizes) = self.dragged.get(&d.split).cloned() {
            self.edit(Edit::Sizes {
                split: d.split,
                sizes,
            });
            cx.notify();
        }
    }

    /// a split's shares as shown: a drag's, else the owner's
    fn shares(&self, split: NodeId) -> Option<Vec<u16>> {
        if let Some(d) = self.dragged.get(&split) {
            return Some(d.clone());
        }
        match &self.view.as_ref()?.root.as_ref()?.find(split)?.kind {
            Kind::Split { sizes, .. } => Some(sizes.clone()),
            _ => None,
        }
    }

    fn node_el(&self, n: &Node, cx: &mut Context<Self>) -> AnyElement {
        match &n.kind {
            Kind::Pane(leaf) => self.pane_el(n.id, leaf, cx),
            Kind::Split { across, parts, .. } => {
                let shares = self.shares(n.id).unwrap_or_default();
                let (split, across) = (n.id, *across);
                let mut group = div().id(("split", split)).size_full().flex();
                group = if across {
                    group.flex_row()
                } else {
                    group.flex_col()
                };
                for (i, part) in parts.iter().enumerate() {
                    if i > 0 {
                        group = group.child(divider(split, i - 1, across));
                    }
                    let f = shares.get(i).copied().unwrap_or(WHOLE) as f32 / WHOLE as f32;
                    let cell = div()
                        .flex_shrink(1.)
                        .min_w_0()
                        .min_h_0()
                        .overflow_hidden()
                        .child(self.node_el(part, cx));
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
                let group = n.id;
                let mut bar = div()
                    .flex()
                    .bg(rgb(0x151617))
                    .text_sm()
                    .text_color(rgb(0x969896));
                let ws = cx.entity().downgrade();
                for (i, t) in tabs.iter().enumerate() {
                    let shown = i == *active;
                    let stirred = !shown && self.stirred(t, cx);
                    let tab = t.id;
                    let title = match (&t.kind, self.panes.get(&tab)) {
                        (Kind::Pane(_), Some(p)) => p.read(cx).name.clone(),
                        _ => tab_title(t),
                    };
                    let carried = match &t.kind {
                        Kind::Pane(leaf) => Some(Carried::Pane {
                            node: tab,
                            leaf: leaf.clone(),
                        }),
                        _ => None,
                    };
                    let ws = ws.clone();
                    bar = bar.child(
                        div()
                            .id(("tab", tab))
                            .flex()
                            .gap_1()
                            .px_2()
                            .cursor_pointer()
                            .when(shown, |d| d.bg(rgb(0x282a2e)).text_color(rgb(0xc5c8c6)))
                            .hover(|s| s.bg(rgb(0x2a2c2e)))
                            .when(stirred, |d| {
                                d.child(div().text_color(rgb(0xde935f)).child("•"))
                            })
                            .child(title.clone())
                            .on_click(cx.listener(move |w, _, _, cx| {
                                w.edit(Edit::Show {
                                    tabs: group,
                                    index: i as u32,
                                });
                                cx.notify();
                            }))
                            .when_some(carried, |d, c| {
                                d.on_drag(c, move |_, _, _, cx| cx.new(|_| Carrying(title.clone())))
                            })
                            .context_menu(move |menu, _, _| {
                                menu.item(item("Close tab", &ws, move |w, _, cx| {
                                    w.edit(Edit::Remove { node: tab });
                                    cx.notify();
                                }))
                            }),
                    );
                }
                let body = tabs
                    .get(*active)
                    .map(|t| self.node_el(t, cx))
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
    fn stirred(&self, n: &Node, cx: &App) -> bool {
        n.leaves()
            .iter()
            .any(|(id, _)| self.panes.get(id).is_some_and(|p| p.read(cx).stirred))
    }

    fn pane_el(&self, id: NodeId, leaf: &Leaf, cx: &mut Context<Self>) -> AnyElement {
        let focused = self.focused == Some(id);
        let title = match self.panes.get(&id) {
            Some(p) => {
                let p = p.read(cx);
                format!("{}@{}", p.name, p.host)
            }
            None => format!("{}: joining…", leaf.label),
        };
        let keys = if cfg!(target_os = "macos") {
            "Cmd"
        } else {
            "Ctrl+Shift"
        };
        let button = |name: &'static str, icon: IconName, tip: String| {
            div()
                .id((name, id))
                .px_1()
                .flex()
                .items_center()
                .cursor_pointer()
                .hover(|s| s.bg(rgb(0x3a3c3e)))
                .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                .child(Icon::new(icon).size_3p5())
        };
        let carried = Carried::Pane {
            node: id,
            leaf: leaf.clone(),
        };
        let dragged_title = title.clone();
        let header = div()
            .id(("header", id))
            .flex()
            .justify_between()
            .gap_2()
            .px_2()
            .bg(if focused {
                rgb(0x373b41)
            } else {
                rgb(0x282a2e)
            })
            .text_color(rgb(0xc5c8c6))
            .text_sm()
            .on_drag(carried, move |_, _, _, cx| {
                cx.new(|_| Carrying(dragged_title.clone()))
            })
            .child(div().min_w_0().truncate().child(title))
            .child(
                div()
                    .flex()
                    .flex_none()
                    .gap_1()
                    .child(
                        button(
                            "across",
                            IconName::ArrowRight,
                            format!("split right ({keys}+E)"),
                        )
                        .on_click(cx.listener(move |w, _, window, cx| {
                            w.beside(id, Place::Across, window, cx)
                        })),
                    )
                    .child(
                        button(
                            "down",
                            IconName::ArrowDown,
                            format!("split down ({keys}+O)"),
                        )
                        .on_click(cx.listener(move |w, _, window, cx| {
                            w.beside(id, Place::Down, window, cx)
                        })),
                    )
                    .child(
                        button("tab", IconName::Plus, format!("new tab ({keys}+T)")).on_click(
                            cx.listener(move |w, _, window, cx| {
                                w.beside(id, Place::Tab, window, cx)
                            }),
                        ),
                    )
                    .child(
                        button(
                            "leave",
                            IconName::Close,
                            format!("take out of the layout, the session running on ({keys}+W)"),
                        )
                        .on_click(cx.listener(move |w, _, _, cx| {
                            w.edit(Edit::Remove { node: id });
                            cx.notify();
                        })),
                    ),
            );
        let body = match self.panes.get(&id) {
            Some(p) => div().flex_1().min_h_0().child(p.clone()),
            None => div().flex_1(),
        };
        let zone = self.zone.filter(|(z, _)| *z == id).map(|(_, z)| z);
        let ws = cx.entity().downgrade();
        div()
            .id(("pane", id))
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .capture_any_mouse_down(cx.listener(move |w, _, _, cx| {
                if w.focused != Some(id) {
                    w.focused = Some(id);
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
            .on_drop(cx.listener(move |w, c: &Carried, _, cx| w.drop_on(id, c, cx)))
            .child(header)
            .child(body)
            .when_some(zone, |d, z| d.child(zone_shade(z)))
            .context_menu(move |menu, _, _| {
                menu.item(item("Split right", &ws, move |w, window, cx| {
                    w.beside(id, Place::Across, window, cx)
                }))
                .item(item("Split down", &ws, move |w, window, cx| {
                    w.beside(id, Place::Down, window, cx)
                }))
                .item(item("New tab", &ws, move |w, window, cx| {
                    w.beside(id, Place::Tab, window, cx)
                }))
                .separator()
                .item(item("Rename session…", &ws, move |w, window, cx| {
                    if let Some((name, host)) = w.pane_session(id, cx) {
                        w.rename_session(name, Some(host), window, cx)
                    }
                }))
                .item(item("Take out of the layout", &ws, move |w, _, cx| {
                    w.edit(Edit::Remove { node: id });
                    cx.notify();
                }))
                .item(item("Close session", &ws, move |w, window, cx| {
                    if let Some((name, host)) = w.pane_session(id, cx) {
                        w.close_session(name, host, side::Closing::Pane(id), window, cx)
                    }
                }))
            })
            .into_any_element()
    }
}

/// the part of a pane a drop in its zone would take, shaded
fn zone_shade(z: Zone) -> Div {
    let d = div().absolute().bg(rgba(0x81a2be40));
    match z {
        Zone::Left => d.left_0().top_0().bottom_0().w(relative(0.5)),
        Zone::Right => d.right_0().top_0().bottom_0().w(relative(0.5)),
        Zone::Top => d.left_0().right_0().top_0().h(relative(0.5)),
        Zone::Bottom => d.left_0().right_0().bottom_0().h(relative(0.5)),
        Zone::Middle => d.inset_0(),
    }
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.zone.is_some() && !cx.has_active_drag() {
            self.zone = None;
        }
        if window.focused(cx).is_none() {
            window.focus(&self.focus_handle, cx);
        }
        let root = self.view.as_ref().and_then(|v| v.root.clone());
        let body = match root {
            Some(root) => self.node_el(&root, cx),
            None => div()
                .id("empty")
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .text_color(rgb(0x707880))
                .child(if self.view.is_some() {
                    "choose or drag in a session, or + for a new one"
                } else {
                    "joining a layout…"
                })
                .on_drop(cx.listener(|w, c: &Carried, _, cx| {
                    if let Carried::Session(leaf) = c {
                        w.edit(placed(Place::Tab, None, leaf.clone()));
                        cx.notify();
                    }
                }))
                .into_any_element(),
        };
        let side = self.sidebar_shown.then(|| {
            let edge = div()
                .id("sidebar-edge")
                .flex_none()
                .w(px(4.))
                .h_full()
                .bg(rgb(0x282a2e))
                .hover(|s| s.bg(rgb(0x81a2be)))
                .cursor(CursorStyle::ResizeLeftRight)
                .on_drag(side::SideDrag, |_, _, _, cx| cx.new(|_| Dragging));
            (self.sidebar(cx), edge)
        });
        let main = div()
            .flex()
            .flex_1()
            .min_h_0()
            .on_drag_move(cx.listener(|w, e: &DragMoveEvent<side::SideDrag>, _, cx| {
                let x = f32::from(e.event.position.x - e.bounds.origin.x);
                w.sidebar_w = x.clamp(side::WIDTH.0, side::WIDTH.1);
                cx.notify();
            }))
            .when_some(side, |d, (list, edge)| d.child(list).child(edge))
            .child(div().flex_1().h_full().min_w_0().child(body));
        div()
            .id("workspace")
            .track_focus(&self.focus_handle)
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(0x1d1f21))
            .capture_key_down(cx.listener(|w, e: &KeyDownEvent, window, cx| {
                if let Some(s) = shortcut(&e.keystroke, cfg!(target_os = "macos")) {
                    w.shortcut(s, window, cx);
                    window.prevent_default();
                    cx.stop_propagation();
                }
            }))
            .on_action(cx.listener(|w, _: &menus::NewLayout, window, cx| w.new_layout(window, cx)))
            .on_action(cx.listener(|w, _: &menus::RenameLayout, window, cx| {
                if let Some((name, host)) = w.this_layout() {
                    w.rename_layout(name, host, window, cx)
                }
            }))
            .on_action(cx.listener(|w, _: &menus::CloseLayout, window, cx| {
                if let Some((name, host)) = w.this_layout() {
                    w.close_layout(name, host, window, cx)
                }
            }))
            .on_action(cx.listener(|w, _: &menus::SplitRight, window, cx| {
                w.shortcut(Shortcut::Place(Place::Across), window, cx)
            }))
            .on_action(cx.listener(|w, _: &menus::SplitDown, window, cx| {
                w.shortcut(Shortcut::Place(Place::Down), window, cx)
            }))
            .on_action(cx.listener(|w, _: &menus::NewTab, window, cx| {
                w.shortcut(Shortcut::Place(Place::Tab), window, cx)
            }))
            .on_action(
                cx.listener(|w, _: &menus::RenameSession, window, cx| w.rename_focused(window, cx)),
            )
            .on_action(cx.listener(|w, _: &menus::TakeOut, window, cx| {
                w.shortcut(Shortcut::Remove, window, cx)
            }))
            .on_action(
                cx.listener(|w, _: &menus::CloseSession, window, cx| w.close_focused(window, cx)),
            )
            .on_action(cx.listener(|w, _: &menus::ToggleSidebar, _, cx| {
                w.sidebar_shown = !w.sidebar_shown;
                cx.notify();
            }))
            .when_some(self.bar.clone(), |d, bar| {
                // the bar fills what it is given: a row of its own
                d.child(div().flex_none().h(px(28.)).overflow_hidden().child(bar))
            })
            .child(main)
    }
}

/// a divider between two parts of a split, dragged to share their room differently
fn divider(split: NodeId, part: usize, across: bool) -> impl IntoElement {
    let d = div()
        .id(SharedString::from(format!("divider-{split}-{part}")))
        .flex_none()
        .bg(rgb(0x373b41))
        .hover(|s| s.bg(rgb(0x81a2be)));
    let d = if across {
        d.w(px(4.)).h_full().cursor(CursorStyle::ResizeLeftRight)
    } else {
        d.h(px(4.)).w_full().cursor(CursorStyle::ResizeUpDown)
    };
    d.on_drag(SplitDrag { split, part }, |_, _, _, cx| {
        cx.new(|_| Dragging)
    })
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

/// the layout a window with none named opens: this machine's that no window has, the one left last, else a new one
fn default_layout(layouts: &[LayoutEntry], names: &[(Key, String)], here: &str) -> Want {
    layouts
        .iter()
        .filter(|l| l.apps == 0 && host_name(names, here, &l.host) == here)
        .max_by_key(|l| l.used)
        .map_or(
            Want::New {
                name: None,
                host: None,
                root: None,
            },
            |l| Want::Join {
                name: l.name.clone(),
                host: Some(here.to_string()),
            },
        )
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

/// what a shortcut does: a new shell beside the focused pane, that pane taken out, the tab beside the shown one in the
/// focused pane's group shown, or the pane beside it focused
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Shortcut {
    Place(Place),
    Remove,
    Tab(isize),
    Focus(isize),
}

/// Ctrl+Shift with a key, Cmd on macOS: E a pane across, O one down, T a tab, W the pane out, [ and ] the tab before
/// and after, the arrows the pane before and after
fn shortcut(k: &Keystroke, mac: bool) -> Option<Shortcut> {
    let m = &k.modifiers;
    let primary = if mac {
        m.platform && !m.control
    } else {
        m.control && m.shift && !m.platform
    };
    if !primary || m.alt {
        return None;
    }
    Some(match k.key.as_str() {
        "e" => Shortcut::Place(Place::Across),
        "o" => Shortcut::Place(Place::Down),
        "t" => Shortcut::Place(Place::Tab),
        "w" => Shortcut::Remove,
        "[" | "{" => Shortcut::Tab(-1),
        "]" | "}" => Shortcut::Tab(1),
        "left" | "up" => Shortcut::Focus(-1),
        "right" | "down" => Shortcut::Focus(1),
        _ => return None,
    })
}

/// the tab group nearest above `at`, and the index of its tab `step` from the shown one, round
fn tab_step(root: &Node, at: NodeId, step: isize) -> Option<(NodeId, u32)> {
    fn go(n: &Node, at: NodeId, step: isize) -> Result<Option<(NodeId, u32)>, ()> {
        if n.id == at {
            return Err(());
        }
        for c in n.children() {
            match go(c, at, step) {
                Ok(None) => {}
                Ok(found) => return Ok(found),
                Err(()) => {
                    return match &n.kind {
                        Kind::Tabs { active, tabs } => {
                            let len = tabs.len() as isize;
                            Ok(Some((
                                n.id,
                                (*active as isize + step).rem_euclid(len) as u32,
                            )))
                        }
                        _ => Err(()),
                    };
                }
            }
        }
        Ok(None)
    }
    go(root, at, step).ok().flatten()
}

/// the pane shown `step` from the focused one, in the tree's order, round; the first with none focused
fn focus_step(root: &Node, focused: Option<NodeId>, step: isize) -> Option<NodeId> {
    let hidden = hidden_leaves(root);
    let shown: Vec<NodeId> = root
        .leaves()
        .into_iter()
        .map(|(id, _)| id)
        .filter(|id| !hidden.contains(id))
        .collect();
    let len = shown.len() as isize;
    match focused.and_then(|f| shown.iter().position(|&id| id == f)) {
        Some(i) => shown
            .get((i as isize + step).rem_euclid(len) as usize)
            .copied(),
        None => shown.first().copied(),
    }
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

fn leaves_in_order(view: Option<&owner::View>) -> Vec<NodeId> {
    view.and_then(|v| v.root.as_ref())
        .map_or_else(Vec::new, |r| {
            r.leaves().into_iter().map(|(id, _)| id).collect()
        })
}

/// a tab's name: its pane's session, or the group's own name
fn tab_title(n: &Node) -> String {
    match &n.kind {
        Kind::Pane(l) => l.label.clone(),
        _ => n.name.clone(),
    }
}

/// what the command line asks for: a layout to open, and sessions to put in it
#[derive(Default)]
struct Asked {
    layout: Option<Want>,
    targets: Vec<Target>,
}

/// `[--layout name[@host]] [name][@host]...`, each joined in a pane; `-- command...` after the last opens it running
/// the command, its words joined with spaces as `delish join` joins them. Names and hosts are held to what `delish`
/// holds them to
fn asked(args: Vec<String>) -> Result<Asked, String> {
    let mut out = Asked::default();
    let mut words = args.into_iter().peekable();
    while let Some(arg) = words.next() {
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
    Ok(out)
}

fn main() {
    log::start();
    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(|cx| {
            gpui_kit::init(cx);
            gpui_kit::component::Theme::change(gpui_kit::component::ThemeMode::Dark, None, cx);
            cx.on_action(|_: &menus::Quit, cx| cx.quit());
            if cfg!(target_os = "macos") {
                cx.bind_keys([KeyBinding::new("cmd-q", menus::Quit, None)]);
            }
            gpui_kit::base::GlobalState::global_mut(cx)
                .set_app_menus(menus::menus().into_iter().map(Menu::owned).collect());
            cx.set_menus(menus::menus());
            let bounds = Bounds::centered(None, size(px(1200.), px(760.)), cx);
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    titlebar: Some(TitlebarOptions {
                        title: Some("delish".into()),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                cx,
                |window, cx| {
                    cx.new(|cx| {
                        let mut w = Workspace::new(cx);
                        match asked(std::env::args().skip(1).collect()) {
                            Ok(Asked {
                                layout: Some(want),
                                targets,
                            }) => w.open_layout(want, targets, window, cx),
                            Ok(Asked {
                                layout: None,
                                targets,
                            }) => {
                                // the layout to open is chosen from the listing
                                cx.spawn_in(window, async move |this, cx| {
                                    let got = cx
                                        .background_executor()
                                        .spawn(async { link::list() })
                                        .await;
                                    let want = match got {
                                        Ok(g) => default_layout(&g.layouts, &g.names, &g.here),
                                        Err(_) => Want::New {
                                            name: None,
                                            host: None,
                                            root: None,
                                        },
                                    };
                                    let _ = this.update_in(cx, |w, window, cx| {
                                        w.open_layout(want, targets, window, cx)
                                    });
                                })
                                .detach();
                            }
                            Err(why) => {
                                log(&format!("the command line: {why}"));
                                w.said = Some(why);
                            }
                        }
                        w
                    })
                },
            )
            .detach_and_log_err(cx);
            cx.activate(true);
        });
}

#[cfg(test)]
mod tests {
    use super::{
        Asked, Kind, Leaf, ListedLayout, Node, Place, Shortcut, Target, Want, Zone, asked,
        default_layout, dragged, dropped, focus_step, hidden_leaves, listed_layouts, placed,
        placed_sid, shortcut, tab_step, zone_at,
    };
    use delish::layout::{Edit, Tree, WHOLE};
    use delish::msg::LayoutEntry;
    use gpui_kit::{Keystroke, Modifiers};

    fn shown(args: &[&str]) -> Vec<String> {
        asked(args.iter().map(|a| a.to_string()).collect())
            .unwrap()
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
        for bad in ["@", "-x", "a@b@c", "gumbo@"] {
            let why = asked(vec![bad.into()]).err();
            assert!(why.is_some_and(|w| w.contains("is not a")), "{bad:?} taken");
        }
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
        let a = asked(vec!["--layout".into(), "work@stone".into(), "gumbo".into()]).unwrap();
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
        let Asked { layout, .. } = asked(vec![]).unwrap();
        assert_eq!(layout, None);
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
    fn with_no_layout_named_the_window_takes_this_machines_last_left_free_one_else_a_new_one() {
        let names = vec![([2; 32], "metal".to_string())];
        let layouts = vec![
            entry("old", 1, 0, 10),
            entry("open", 1, 1, 99),
            entry("last", 1, 0, 50),
            entry("away", 2, 0, 90),
        ];
        assert_eq!(
            default_layout(&layouts, &names, "stone"),
            Want::Join {
                name: "last".into(),
                host: Some("stone".into())
            }
        );
        assert!(matches!(
            default_layout(&layouts[1..2], &names, "stone"),
            Want::New { name: None, .. }
        ));
        assert_eq!(
            listed_layouts(&layouts, &names, "stone", &[])[0],
            ListedLayout {
                name: "away".into(),
                host: "metal".into(),
                apps: 0,
                sessions: vec![],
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
    fn a_moved_pane_leaves_its_place_only_once_its_new_one_is_in_a_view() {
        use super::{Moved, Moving, moved};
        let mut t = Tree::default();
        t.apply(placed(Place::Across, None, leaf(1))).unwrap();
        t.apply(placed(Place::Across, None, leaf(2))).unwrap();
        let (s1, s2) = (t.leaves()[0].0, t.leaves()[1].0);
        let m = Moving {
            sid: [1; 16],
            from: s1,
            panes: 1,
        };
        assert_eq!(
            moved(&m, t.root.as_ref()),
            Moved::Wait,
            "refused, or not yet"
        );
        t.apply(dropped(Zone::Middle, s2, leaf(1))).unwrap();
        assert_eq!(moved(&m, t.root.as_ref()), Moved::TakeOut(s1));
        t.apply(Edit::Remove { node: s1 }).unwrap();
        assert_eq!(moved(&m, t.root.as_ref()), Moved::Gone);
        assert_eq!(moved(&m, None), Moved::Gone);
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

    fn leaf(n: u8) -> Leaf {
        Leaf {
            sid: [n; 16],
            host: [1; 32],
            label: format!("s{n}"),
        }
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
        t.apply(Edit::Show { tabs, index: 0 }).unwrap();
        let hidden = hidden_leaves(t.root.as_ref().unwrap());
        assert_eq!(hidden, [ids[1], ids[2]].into_iter().collect());
    }

    fn keyed(key: &str, m: Modifiers) -> Keystroke {
        Keystroke {
            modifiers: m,
            key: key.into(),
            key_char: None,
        }
    }

    #[test]
    fn shortcuts_are_ctrl_shift_and_a_key_or_cmd_and_a_key_on_macos() {
        let ctrl_shift = Modifiers {
            control: true,
            shift: true,
            ..Default::default()
        };
        let cmd = Modifiers {
            platform: true,
            ..Default::default()
        };
        let cmd_shift = Modifiers {
            platform: true,
            shift: true,
            ..Default::default()
        };
        assert_eq!(
            shortcut(&keyed("e", ctrl_shift), false),
            Some(Shortcut::Place(Place::Across))
        );
        assert_eq!(
            shortcut(&keyed("t", cmd), true),
            Some(Shortcut::Place(Place::Tab))
        );
        assert_eq!(
            shortcut(&keyed("}", cmd_shift), true),
            Some(Shortcut::Tab(1))
        );
        assert_eq!(
            shortcut(&keyed("left", ctrl_shift), false),
            Some(Shortcut::Focus(-1))
        );
        assert_eq!(
            shortcut(&keyed("e", cmd), false),
            None,
            "Cmd is not Linux's"
        );
        assert_eq!(
            shortcut(&keyed("e", ctrl_shift), true),
            None,
            "Ctrl is the program's on macOS"
        );
        let ctrl = Modifiers {
            control: true,
            ..Default::default()
        };
        assert_eq!(
            shortcut(&keyed("w", ctrl), false),
            None,
            "Ctrl+W is the shell's"
        );
        assert_eq!(
            shortcut(&keyed("v", ctrl_shift), false),
            None,
            "paste is the pane's"
        );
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
        assert_eq!(
            tab_step(&root, ids[active as usize], 1),
            Some((tabs, (active + 1) % 3))
        );
        assert_eq!(tab_step(&root, ids[0], -1), Some((tabs, (active + 2) % 3)));
        assert_eq!(tab_step(&root, ids[3], 1), None, "not in a tab group");
        let shown = ids[active as usize];
        assert_eq!(focus_step(&root, Some(shown), 1), Some(ids[3]));
        assert_eq!(
            focus_step(&root, Some(ids[3]), 1),
            Some(shown),
            "round, past the hidden"
        );
        assert_eq!(focus_step(&root, None, 1), Some(shown));
    }
}
