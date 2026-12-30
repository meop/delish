//! a layout open in a window: the view its owner sent, and what is the window's own in it

use std::collections::{HashMap, HashSet};

use delish::layout::{Edit, Kind, Leaf, Node, NodeId};
use delish::msg::Sid;
use gpui_kit::{App, Entity};

use crate::Adopted;
use crate::terminal::TerminalView;
use crate::tree::{above, hidden_leaves};
use crate::{owner, side, tabs};
/// what an edit of a window's put in a layout or moved in it
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Made {
    Session(Sid),
    Node(NodeId),
}

/// a layout open in the window, in a tab of its own
pub struct Open {
    /// this window's own for it, never used again: an answer about a layout let go finds none
    pub id: u64,
    /// the layout, while its owner is reached
    pub held: Option<owner::Held>,
    /// the layout as its owner sent it last; none until it is joined
    pub view: Option<owner::View>,
    /// why the layout's owner cannot be reached, while it cannot: the last view stays, and edits wait
    pub away: Option<String>,
    pub panes: HashMap<NodeId, Entity<TerminalView>>,
    /// panes whose sessions are being joined
    pub joining: HashSet<NodeId>,
    /// sessions this window joined for a pane, waiting for it to come back in a view
    pub adopt: Vec<Adopted>,
    pub focused: Option<NodeId>,
    /// a split's shares as a drag left them, until the owner's view has them
    pub dragged: HashMap<NodeId, Vec<u16>>,
    /// sessions to put in tabs beside a pane once a view has it
    pub following: Vec<Following>,
    /// the tab each group shows in this window and where it was, by the group's id: which tab is shown is each window's
    /// own
    pub shown: HashMap<NodeId, (NodeId, usize)>,
    /// what this window's edits put in or moved, by the edit's number, shown by the view that edit made
    pub puts: Vec<(u64, Made)>,
    /// how many edits this window has sent
    pub sent: u64,
    /// the layout closed, so its tabs are let go, not kept
    pub closed: bool,
    /// the groups holding the focused pane in the last view and their panes, nearest last, to focus one near it once
    /// it is gone
    pub trail: Vec<(NodeId, Vec<NodeId>)>,
}

impl Open {
    pub fn new(id: u64) -> Self {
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
    pub fn take(&mut self, view: owner::View) -> Option<NodeId> {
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
    pub fn keep_tabs(&mut self, listed: &tabs::Listed) {
        if let Some(v) = &self.view
            && !self.closed
        {
            tabs::keep(&v.lid, v.key, &self.shown, listed);
        }
    }

    /// a tab of a group shown in this window
    pub fn show(&mut self, tabs: NodeId, index: u32) {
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
    pub fn reveal(&mut self, id: NodeId) {
        for (tabs, index) in self.root().map(|r| side::shows(r, id)).unwrap_or_default() {
            self.show(tabs, index);
        }
    }

    pub fn root(&self) -> Option<&Node> {
        self.view.as_ref()?.root.as_ref()
    }

    pub fn named(&self) -> Option<(String, String)> {
        self.view.as_ref().map(|v| (v.name.clone(), v.host.clone()))
    }

    pub fn title(&self) -> String {
        self.view
            .as_ref()
            .map_or_else(|| "joining…".into(), |v| format!("{}@{}", v.name, v.host))
    }

    pub fn unreached(&self) -> String {
        format!(
            "{} cannot be changed while its host is out of reach",
            self.title()
        )
    }

    pub fn edit(&mut self, e: Edit) -> Result<(), String> {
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
    pub fn let_go(&mut self, cx: &mut App, listed: &tabs::Listed) {
        self.keep_tabs(listed);
        self.held = None;
        let adopted = self.adopt.drain(..).map(|a| a.pane);
        for pane in self.panes.drain().map(|(_, p)| p).chain(adopted) {
            pane.update(cx, |p, _| p.leave());
        }
    }

    /// the session in a pane, by name and host, as it is now
    pub fn pane_session(&self, id: NodeId, cx: &App) -> Option<(String, String)> {
        let p = self.panes.get(&id)?.read(cx);
        Some((p.name.clone(), p.host.clone()))
    }

    /// a split's shares as shown: a drag's, else the owner's
    pub fn shares(&self, split: NodeId) -> Option<Vec<u16>> {
        if let Some(d) = self.dragged.get(&split) {
            return Some(d.clone());
        }
        match &self.root()?.find(split)?.kind {
            Kind::Split { sizes, .. } => Some(sizes.clone()),
            _ => None,
        }
    }

    /// the panes on a session
    pub fn on(&self, sid: Sid) -> usize {
        self.root().map_or(0, |r| {
            r.leaves().iter().filter(|(_, l)| l.sid == sid).count()
        })
    }
}

/// the rest of a dropped section's sessions, waiting for its first to be in a view
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Following {
    pub sid: Sid,
    pub panes: usize,
    pub rest: Vec<Leaf>,
}

/// the edits that put the rest in tabs after the first's new pane, in their order, once a view has it; none while it
/// does not
pub fn followed(f: &Following, root: Option<&Node>) -> Option<Vec<Edit>> {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tree::tests::leaf;
    use delish::layout::WHOLE;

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
}
