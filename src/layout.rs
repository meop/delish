//! A layout: a tree of splits and tabs whose leaves are sessions, as its owner keeps it. Pure: the owner applies edits
//! in the order they come and sends the tree on; an edit about a node that is gone does nothing.

use serde::{Deserialize, Serialize};

use crate::msg::{Key, Sid};

/// a layout's id: random, unlike its name never changes
pub type Lid = [u8; 16];
/// a node's id, unique in its layout
pub type NodeId = u32;

/// what a size share is out of
pub const WHOLE: u16 = 1000;
/// the most nodes a layout holds
const MAX_NODES: usize = 1000;

/// a session in a pane: its sid and host, its name for show only
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Leaf {
    pub sid: Sid,
    pub host: Key,
    pub label: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Kind {
    Pane(Leaf),
    /// parts side by side (`across`) or one above the other, each its share of `WHOLE`
    Split {
        across: bool,
        parts: Vec<Node>,
        sizes: Vec<u16>,
    },
    Tabs {
        active: usize,
        tabs: Vec<Node>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Node {
    pub id: NodeId,
    pub name: String,
    pub kind: Kind,
}

impl Node {
    pub fn children(&self) -> &[Node] {
        match &self.kind {
            Kind::Pane(_) => &[],
            Kind::Split { parts, .. } => parts,
            Kind::Tabs { tabs, .. } => tabs,
        }
    }

    fn children_mut(&mut self) -> Option<&mut Vec<Node>> {
        match &mut self.kind {
            Kind::Pane(_) => None,
            Kind::Split { parts, .. } => Some(parts),
            Kind::Tabs { tabs, .. } => Some(tabs),
        }
    }

    pub fn find(&self, id: NodeId) -> Option<&Node> {
        if self.id == id {
            return Some(self);
        }
        self.children().iter().find_map(|c| c.find(id))
    }

    /// the node a path of names reaches from here, each name a child's
    pub fn at_path(&self, path: &[String]) -> Option<&Node> {
        match path.split_first() {
            None => Some(self),
            Some((first, rest)) => self
                .children()
                .iter()
                .find(|c| &c.name == first)?
                .at_path(rest),
        }
    }

    /// every pane under here, in order
    pub fn leaves(&self) -> Vec<(NodeId, &Leaf)> {
        let mut out = Vec::new();
        self.walk(&mut |n| {
            if let Kind::Pane(l) = &n.kind {
                out.push((n.id, l));
            }
        });
        out
    }

    fn walk<'a>(&'a self, f: &mut impl FnMut(&'a Node)) {
        f(self);
        for c in self.children() {
            c.walk(f);
        }
    }

    fn count(&self) -> usize {
        1 + self.children().iter().map(Node::count).sum::<usize>()
    }

    /// the tab groups under here
    pub fn tab_groups(&self) -> usize {
        let mut n = 0;
        self.walk(&mut |node| n += matches!(node.kind, Kind::Tabs { .. }) as usize);
        n
    }
}

/// what an app asks of a layout's owner
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Edit {
    /// a pane beside `at` (after it, or before), splitting it across or down; with no `at`, beside the whole tree, or
    /// the first pane of an empty layout
    Split {
        at: Option<NodeId>,
        across: bool,
        after: bool,
        leaf: Leaf,
    },
    /// a pane in a tab of its own after `at`, shown; in `at`, last, when it is a tab group that is no tab itself
    Tab { at: Option<NodeId>, leaf: Leaf },
    /// a node out of the tree, and what is in it; a group left with one part is that part
    Remove { node: NodeId },
    /// a node's name, unique among its siblings
    Rename { node: NodeId, name: String },
    /// a split's shares, one for each part
    Sizes { split: NodeId, sizes: Vec<u16> },
    /// the tab shown in a tab group
    Show { tabs: NodeId, index: u32 },
    /// every pane on the session out: it ended
    Ended { sid: Sid },
    /// a node, and what is in it, moved beside `at`, its ids kept; never into itself
    Move { node: NodeId, at: NodeId, put: Put },
    /// a group made a split across or down, or tabs, its parts kept
    Reshape { node: NodeId, shape: Shape },
}

impl Edit {
    /// the edit in a few words, as a log line has it: nodes by id, panes by their session's label
    pub fn said(&self) -> String {
        let at = |at: &Option<NodeId>| at.map_or("the layout".to_string(), |n| format!("node {n}"));
        match self {
            Edit::Split {
                at: a,
                across,
                leaf,
                ..
            } => format!(
                "{} put {} {}",
                leaf.label,
                if *across { "beside" } else { "under" },
                at(a)
            ),
            Edit::Tab { at: a, leaf } => format!("{} put in a tab by {}", leaf.label, at(a)),
            Edit::Remove { node } => format!("node {node} taken out"),
            Edit::Rename { node, name } => format!("node {node} named {name}"),
            Edit::Sizes { split, sizes } => format!("node {split} sized {sizes:?}"),
            Edit::Show { tabs, index } => format!("tab {index} of node {tabs} shown"),
            Edit::Ended { sid } => format!(
                "the panes of session {} taken out as it ended",
                sid[..4]
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect::<String>()
            ),
            Edit::Move { node, at, put } => format!(
                "node {node} moved {} node {at}",
                match put {
                    Put::Split { across: true, .. } => "beside",
                    Put::Split { across: false, .. } => "under",
                    Put::Tab { .. } => "into a tab by",
                }
            ),
            Edit::Reshape { node, shape } => format!(
                "node {node} made {}",
                match shape {
                    Shape::Across => "panes across",
                    Shape::Down => "panes down",
                    Shape::Tabs => "tabs",
                }
            ),
        }
    }
}

/// where a moved node goes beside the node it is put at
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Put {
    /// a part before or after it, splitting it across or down
    Split { across: bool, after: bool },
    /// a tab before or after it; in it, first or last, when it is a tab group not in tabs itself
    Tab { after: bool },
}

/// what a group is made by `Reshape`
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Shape {
    Across,
    Down,
    Tabs,
}

/// a layout's tree, as its owner keeps it
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tree {
    pub root: Option<Node>,
    next: NodeId,
    /// groups of one that became their one node, each a group's id and its node's, until taken
    #[serde(skip)]
    collapsed: Vec<(NodeId, NodeId)>,
}

impl Tree {
    /// a tree from another's nodes, a fork's: ids made anew, names and shares held to what an edit would make
    pub fn from_root(root: Option<Node>) -> Result<Tree, String> {
        let mut t = Tree::default();
        if let Some(root) = root {
            if root.count() > MAX_NODES {
                return Err(format!("a layout holds at most {MAX_NODES} nodes"));
            }
            t.root = Some(t.renumbered(root));
        }
        Ok(t)
    }

    fn renumbered(&mut self, mut n: Node) -> Node {
        n.id = self.id();
        if let Kind::Split { parts, sizes, .. } = &mut n.kind {
            *sizes = fit(sizes, parts.len());
        }
        if let Kind::Tabs { active, tabs } = &mut n.kind {
            *active = (*active).min(tabs.len().saturating_sub(1));
        }
        if let Some(children) = n.children_mut() {
            let taken = std::mem::take(children);
            let mut out: Vec<Node> = Vec::with_capacity(taken.len());
            for c in taken {
                let mut c = self.renumbered(c);
                c.name = unique(&out, &c.name);
                out.push(c);
            }
            *n.children_mut().expect("a group") = out;
        }
        n
    }

    fn id(&mut self) -> NodeId {
        self.next += 1;
        self.next
    }

    pub fn find(&self, id: NodeId) -> Option<&Node> {
        self.root.as_ref()?.find(id)
    }

    /// every pane, in order
    pub fn leaves(&self) -> Vec<(NodeId, &Leaf)> {
        self.root.as_ref().map_or_else(Vec::new, Node::leaves)
    }

    /// the edit applied, or why it cannot be. One about a node that is gone does nothing, and says so
    /// where a node now is: itself, or the node a group it was collapsed into; the groups collapsed since the last call
    /// are forgotten
    pub fn moved(&mut self) -> impl Fn(NodeId) -> NodeId + use<> {
        let collapsed = std::mem::take(&mut self.collapsed);
        move |mut id| {
            for (group, only) in &collapsed {
                if *group == id {
                    id = *only;
                }
            }
            id
        }
    }

    pub fn apply(&mut self, edit: Edit) -> Result<(), String> {
        let full = self.root.as_ref().map_or(0, Node::count) + 2 > MAX_NODES;
        match edit {
            Edit::Split { .. } | Edit::Tab { .. } | Edit::Move { .. } if full => {
                Err(format!("a layout holds at most {MAX_NODES} nodes"))
            }
            Edit::Split {
                at,
                across,
                after,
                leaf,
            } => self.split(at, across, after, leaf),
            Edit::Tab { at, leaf } => self.tab(at, leaf),
            Edit::Remove { node } => self.remove(node),
            Edit::Rename { node, name } => self.rename(node, name),
            Edit::Sizes { split, sizes } => match self.node_mut(split).map(|n| &mut n.kind) {
                Some(Kind::Split {
                    parts, sizes: s, ..
                }) => {
                    *s = fit(&sizes, parts.len());
                    Ok(())
                }
                _ => Err(gone(split)),
            },
            Edit::Show { tabs, index } => match self.node_mut(tabs).map(|n| &mut n.kind) {
                Some(Kind::Tabs { active, tabs: t }) if (index as usize) < t.len() => {
                    *active = index as usize;
                    Ok(())
                }
                Some(Kind::Tabs { .. }) => Err(format!("no tab {index}")),
                _ => Err(gone(tabs)),
            },
            Edit::Ended { sid } => {
                let ids: Vec<NodeId> = self
                    .leaves()
                    .into_iter()
                    .filter(|(_, l)| l.sid == sid)
                    .map(|(id, _)| id)
                    .collect();
                for id in ids {
                    self.remove(id)?;
                }
                Ok(())
            }
            Edit::Move { node, at, put } => self.move_node(node, at, put),
            Edit::Reshape { node, shape } => self.reshape(node, shape),
        }
    }

    fn move_node(&mut self, node: NodeId, at: NodeId, put: Put) -> Result<(), String> {
        let held = self.find(node).ok_or_else(|| gone(node))?.clone();
        if self.find(at).is_none() {
            return Err(gone(at));
        }
        if held.find(at).is_some() {
            return Err("a node cannot go inside itself".into());
        }
        if self.reordered(node, at, put) {
            return Ok(());
        }
        let before = self.collapsed.len();
        self.remove(node)?;
        // the group it left may have become `at`'s part, or `at` itself its one part
        let at = self.collapsed[before..].iter().fold(
            at,
            |at, (group, only)| if *group == at { *only } else { at },
        );
        match put {
            Put::Split { across, after } => self.split_with(at, across, after, held),
            Put::Tab { after } => {
                let in_tabs = matches!(
                    self.parent_mut(at).map(|p| &p.kind),
                    Some(Kind::Tabs { .. })
                );
                if in_tabs {
                    self.tab_beside(at, after, held)
                } else {
                    self.tab_with(at, after, held)
                }
            }
        }
    }

    /// a node put beside another of its group the way the group goes, moved within it: the group, its id and its
    /// shares as they were; false when they are not of one group so
    fn reordered(&mut self, node: NodeId, at: NodeId, put: Put) -> bool {
        let Some(parent) = self.parent_mut(node) else {
            return false;
        };
        if !parent.children().iter().any(|c| c.id == at) {
            return false;
        }
        let after = match put {
            Put::Split { after, .. } | Put::Tab { after } => after,
        };
        let pos =
            |kids: &[Node], id: NodeId| kids.iter().position(|c| c.id == id).expect("a child");
        match (&mut parent.kind, put) {
            (
                Kind::Split {
                    across: a,
                    parts,
                    sizes,
                },
                Put::Split { across, .. },
            ) if *a == across => {
                let i = pos(parts, node);
                let (n, size) = (parts.remove(i), sizes.remove(i));
                let j = pos(parts, at) + after as usize;
                parts.insert(j, n);
                sizes.insert(j, size);
            }
            (Kind::Tabs { active, tabs }, Put::Tab { .. }) => {
                let i = pos(tabs, node);
                let n = tabs.remove(i);
                let j = pos(tabs, at) + after as usize;
                tabs.insert(j, n);
                *active = j;
            }
            _ => return false,
        }
        true
    }

    fn reshape(&mut self, id: NodeId, shape: Shape) -> Result<(), String> {
        let n = self.node_mut(id).ok_or_else(|| gone(id))?;
        let kids = match &mut n.kind {
            Kind::Pane(_) => return Err("a pane is no group".into()),
            Kind::Split { across, .. } if shape != Shape::Tabs => {
                *across = shape == Shape::Across;
                return Ok(());
            }
            Kind::Tabs { .. } if shape == Shape::Tabs => return Ok(()),
            Kind::Split { parts, .. } => std::mem::take(parts),
            Kind::Tabs { tabs, .. } => std::mem::take(tabs),
        };
        n.kind = match shape {
            Shape::Tabs => Kind::Tabs {
                active: 0,
                tabs: kids,
            },
            _ => Kind::Split {
                across: shape == Shape::Across,
                sizes: fit(&[], kids.len()),
                parts: kids,
            },
        };
        Ok(())
    }

    fn pane(&mut self, leaf: Leaf) -> Node {
        Node {
            id: self.id(),
            name: leaf.label.clone(),
            kind: Kind::Pane(leaf),
        }
    }

    fn split(
        &mut self,
        at: Option<NodeId>,
        across: bool,
        after: bool,
        leaf: Leaf,
    ) -> Result<(), String> {
        let pane = self.pane(leaf);
        let Some(root) = &self.root else {
            self.root = Some(pane);
            return Ok(());
        };
        let at = at.unwrap_or(root.id);
        self.split_with(at, across, after, pane)
    }

    fn split_with(
        &mut self,
        at: NodeId,
        across: bool,
        after: bool,
        pane: Node,
    ) -> Result<(), String> {
        // beside a part of a split the same way: one more part, sharing the part's room
        if let Some(Node {
            kind:
                Kind::Split {
                    across: a,
                    parts,
                    sizes,
                },
            ..
        }) = self.parent_mut(at)
            && *a == across
        {
            let i = parts.iter().position(|p| p.id == at).expect("a child");
            let half = sizes[i] / 2;
            sizes[i] -= half;
            let (i, name) = (i + after as usize, unique(parts, &pane.name));
            parts.insert(i, Node { name, ..pane });
            sizes.insert(i, half);
            *sizes = fit(sizes, parts.len());
            return Ok(());
        }
        let id = self.id();
        self.replace(at, |old| {
            let (old_name, mut parts) = (old.name.clone(), vec![old]);
            let pane = Node {
                name: unique(&parts, &pane.name),
                ..pane
            };
            parts.insert(after as usize, pane);
            Node {
                id,
                // the group takes the place, and the name, of the node it splits: a path to it reaches both
                name: old_name,
                kind: Kind::Split {
                    across,
                    sizes: fit(&[], parts.len()),
                    parts,
                },
            }
        })
    }

    fn tab(&mut self, at: Option<NodeId>, leaf: Leaf) -> Result<(), String> {
        let pane = self.pane(leaf);
        let Some(root) = &self.root else {
            self.root = Some(pane);
            return Ok(());
        };
        let at = at.unwrap_or(root.id);
        let in_tabs = matches!(
            self.parent_mut(at).map(|p| &p.kind),
            Some(Kind::Tabs { .. })
        );
        if in_tabs {
            self.tab_beside(at, true, pane)
        } else {
            self.tab_with(at, true, pane)
        }
    }

    /// a tab before or after `at`, which is a tab, shown
    fn tab_beside(&mut self, at: NodeId, after: bool, node: Node) -> Result<(), String> {
        let Some(Node {
            kind: Kind::Tabs { active, tabs },
            ..
        }) = self.parent_mut(at)
        else {
            return Err(gone(at));
        };
        let i = tabs.iter().position(|t| t.id == at).expect("a child") + after as usize;
        let name = unique(tabs, &node.name);
        tabs.insert(i, Node { name, ..node });
        *active = i;
        Ok(())
    }

    /// a tab in `at` when it is a tab group, first or last, else `at` and it made tabs; shown
    fn tab_with(&mut self, at: NodeId, after: bool, node: Node) -> Result<(), String> {
        if let Some(Node {
            kind: Kind::Tabs { active, tabs },
            ..
        }) = self.node_mut(at)
        {
            let i = if after { tabs.len() } else { 0 };
            let name = unique(tabs, &node.name);
            tabs.insert(i, Node { name, ..node });
            *active = i;
            return Ok(());
        }
        let id = self.id();
        self.replace(at, |old| {
            let old_name = old.name.clone();
            let mut tabs = vec![old];
            let node = Node {
                name: unique(&tabs, &node.name),
                ..node
            };
            let i = after as usize;
            tabs.insert(i, node);
            Node {
                id,
                name: old_name,
                kind: Kind::Tabs { active: i, tabs },
            }
        })
    }

    fn remove(&mut self, id: NodeId) -> Result<(), String> {
        if self.root.as_ref().is_some_and(|r| r.id == id) {
            self.root = None;
            return Ok(());
        }
        let Some(parent) = self.parent_mut(id) else {
            return Err(gone(id));
        };
        let (parent_id, parent_name) = (parent.id, parent.name.clone());
        match &mut parent.kind {
            Kind::Split { parts, sizes, .. } => {
                let i = parts.iter().position(|p| p.id == id).expect("a child");
                parts.remove(i);
                let freed = sizes.remove(i);
                // the room goes to the part that was beside it
                if let Some(s) = sizes.get_mut(i.min(parts.len().saturating_sub(1))) {
                    *s += freed;
                }
            }
            Kind::Tabs { active, tabs } => {
                let i = tabs.iter().position(|t| t.id == id).expect("a child");
                tabs.remove(i);
                if *active > i || *active >= tabs.len() {
                    *active = active.saturating_sub(1);
                }
            }
            Kind::Pane(_) => unreachable!("a pane has no children"),
        }
        let only = match &parent.kind {
            Kind::Split { parts, .. } if parts.len() == 1 => Some(parts[0].clone()),
            Kind::Tabs { tabs, .. } if tabs.len() == 1 => Some(tabs[0].clone()),
            _ => None,
        };
        // a group of one is that one, under the group's name
        if let Some(only) = only {
            self.collapsed.push((parent_id, only.id));
            self.replace(parent_id, |_| Node {
                name: parent_name,
                ..only
            })?;
        }
        Ok(())
    }

    fn rename(&mut self, id: NodeId, name: String) -> Result<(), String> {
        crate::names::valid(&name)?;
        if let Some(parent) = self.parent_mut(id)
            && parent
                .children()
                .iter()
                .any(|c| c.id != id && c.name == name)
        {
            return Err(format!("another node beside it is named {name}"));
        }
        let n = self.node_mut(id).ok_or_else(|| gone(id))?;
        n.name = name;
        Ok(())
    }

    fn node_mut(&mut self, id: NodeId) -> Option<&mut Node> {
        fn go(n: &mut Node, id: NodeId) -> Option<&mut Node> {
            if n.id == id {
                return Some(n);
            }
            n.children_mut()?.iter_mut().find_map(|c| go(c, id))
        }
        go(self.root.as_mut()?, id)
    }

    fn parent_mut(&mut self, id: NodeId) -> Option<&mut Node> {
        fn go(n: &mut Node, id: NodeId) -> Option<&mut Node> {
            if n.children().iter().any(|c| c.id == id) {
                return Some(n);
            }
            n.children_mut()?.iter_mut().find_map(|c| go(c, id))
        }
        go(self.root.as_mut()?, id)
    }

    /// the node `id` made into another, in its place
    fn replace(&mut self, id: NodeId, f: impl FnOnce(Node) -> Node) -> Result<(), String> {
        let slot: &mut Node = if self.root.as_ref().is_some_and(|r| r.id == id) {
            self.root.as_mut().expect("a root")
        } else {
            let parent = self.parent_mut(id).ok_or_else(|| gone(id))?;
            let children = parent.children_mut().expect("a group");
            children.iter_mut().find(|c| c.id == id).expect("a child")
        };
        let old = std::mem::replace(
            slot,
            Node {
                id: 0,
                name: String::new(),
                kind: Kind::Tabs {
                    active: 0,
                    tabs: Vec::new(),
                },
            },
        );
        *slot = f(old);
        Ok(())
    }
}

fn gone(id: NodeId) -> String {
    format!("no node {id} in the layout")
}

/// `name`, or the first of `name-2`, `name-3`... that no node in `beside` has
fn unique(beside: &[Node], name: &str) -> String {
    let taken = |n: &str| beside.iter().any(|b| b.name == n);
    if !taken(name) {
        return name.to_string();
    }
    (2..)
        .map(|i| format!("{name}-{i}"))
        .find(|n| !taken(n))
        .expect("a free name")
}

/// shares for `n` parts that add up to `WHOLE`: the ones given, scaled, or equal ones when they do not fit
pub fn fit(sizes: &[u16], n: usize) -> Vec<u16> {
    if n == 0 {
        return Vec::new();
    }
    let total: u32 = sizes.iter().map(|&s| s as u32).sum();
    let mut out: Vec<u16> = if sizes.len() == n && total > 0 && sizes.iter().all(|&s| s > 0) {
        sizes
            .iter()
            .map(|&s| ((s as u32 * WHOLE as u32) / total).max(1) as u16)
            .collect()
    } else {
        vec![WHOLE / n as u16; n]
    };
    let sum: u16 = out.iter().sum();
    let last = out.last_mut().expect("a part");
    *last = (*last + WHOLE).saturating_sub(sum).max(1);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn leaf(n: u8) -> Leaf {
        Leaf {
            sid: [n; 16],
            host: [1; 32],
            label: format!("s{n}"),
        }
    }

    /// the tree in short: panes by label, splits as `|(..)` across or `-(..)` down, tabs as `[..]` with `*` on the one
    /// shown
    fn shape(t: &Tree) -> String {
        fn go(n: &Node) -> String {
            match &n.kind {
                Kind::Pane(l) => l.label.clone(),
                Kind::Split { across, parts, .. } => format!(
                    "{}({})",
                    if *across { "|" } else { "-" },
                    parts.iter().map(go).collect::<Vec<_>>().join(" ")
                ),
                Kind::Tabs { active, tabs } => format!(
                    "[{}]",
                    tabs.iter()
                        .enumerate()
                        .map(|(i, t)| format!("{}{}", go(t), if i == *active { "*" } else { "" }))
                        .collect::<Vec<_>>()
                        .join(" ")
                ),
            }
        }
        t.root.as_ref().map_or("empty".into(), go)
    }

    fn id_of(t: &Tree, label: &str) -> NodeId {
        t.leaves()
            .into_iter()
            .find(|(_, l)| l.label == label)
            .unwrap()
            .0
    }

    fn split(t: &mut Tree, at: Option<&str>, across: bool, n: u8) {
        let at = at.map(|l| id_of(t, l));
        t.apply(Edit::Split {
            at,
            across,
            after: true,
            leaf: leaf(n),
        })
        .unwrap();
    }

    #[test]
    fn the_first_pane_is_the_tree_and_splits_the_same_way_share_one_group() {
        let mut t = Tree::default();
        split(&mut t, None, true, 1);
        assert_eq!(shape(&t), "s1");
        split(&mut t, Some("s1"), true, 2);
        split(&mut t, Some("s1"), true, 3);
        assert_eq!(shape(&t), "|(s1 s3 s2)");
        let Some(Node {
            kind: Kind::Split { sizes, .. },
            ..
        }) = &t.root
        else {
            panic!()
        };
        assert_eq!(
            sizes,
            &[250, 250, 500],
            "the new part shares the room of the one split"
        );
        split(&mut t, Some("s3"), false, 4);
        assert_eq!(shape(&t), "|(s1 -(s3 s4) s2)");
    }

    #[test]
    fn a_pane_goes_before_when_asked() {
        let mut t = Tree::default();
        split(&mut t, None, true, 1);
        t.apply(Edit::Split {
            at: None,
            across: false,
            after: false,
            leaf: leaf(2),
        })
        .unwrap();
        assert_eq!(shape(&t), "-(s2 s1)");
    }

    #[test]
    fn tabs_gather_beside_the_tab_they_were_opened_from_and_show_the_new_one() {
        let mut t = Tree::default();
        split(&mut t, None, true, 1);
        let s1 = id_of(&t, "s1");
        t.apply(Edit::Tab {
            at: Some(s1),
            leaf: leaf(2),
        })
        .unwrap();
        t.apply(Edit::Tab {
            at: Some(s1),
            leaf: leaf(3),
        })
        .unwrap();
        assert_eq!(shape(&t), "[s1 s3* s2]");
        let tabs = t.root.as_ref().unwrap().id;
        t.apply(Edit::Tab {
            at: Some(tabs),
            leaf: leaf(4),
        })
        .unwrap();
        assert_eq!(
            shape(&t),
            "[s1 s3 s2 s4*]",
            "a tab group given gets one more"
        );
        t.apply(Edit::Show { tabs, index: 0 }).unwrap();
        assert_eq!(shape(&t), "[s1* s3 s2 s4]");
        assert!(t.apply(Edit::Show { tabs, index: 9 }).is_err());
    }

    fn tabs_of(t: &mut Tree, n: u8) {
        for i in 1..=n {
            let at = (i > 1).then(|| id_of(t, &format!("s{}", i - 1)));
            t.apply(Edit::Tab { at, leaf: leaf(i) }).unwrap();
        }
    }

    #[test]
    fn a_tab_moved_goes_before_or_after_another_keeping_its_id() {
        let mut t = Tree::default();
        tabs_of(&mut t, 3);
        assert_eq!(shape(&t), "[s1 s2 s3*]");
        let s3 = id_of(&t, "s3");
        let s1 = id_of(&t, "s1");
        let put = Put::Tab { after: false };
        t.apply(Edit::Move {
            node: s3,
            at: s1,
            put,
        })
        .unwrap();
        assert_eq!(shape(&t), "[s3* s1 s2]");
        assert_eq!(id_of(&t, "s3"), s3, "the same node");
        let put = Put::Tab { after: true };
        t.apply(Edit::Move {
            node: s3,
            at: id_of(&t, "s2"),
            put,
        })
        .unwrap();
        assert_eq!(shape(&t), "[s1 s2 s3*]");
    }

    #[test]
    fn a_pane_moved_out_of_a_group_of_two_leaves_the_other_in_its_place() {
        let mut t = Tree::default();
        split(&mut t, None, true, 1);
        split(&mut t, Some("s1"), true, 2);
        split(&mut t, Some("s2"), false, 3);
        assert_eq!(shape(&t), "|(s1 -(s2 s3))");
        let down = t.root.as_ref().unwrap().children()[1].id;
        let put = Put::Split {
            across: true,
            after: false,
        };
        t.apply(Edit::Move {
            node: id_of(&t, "s3"),
            at: id_of(&t, "s1"),
            put,
        })
        .unwrap();
        assert_eq!(shape(&t), "|(s3 s1 s2)");
        assert!(t.find(down).is_none(), "the group of one is its one part");
    }

    #[test]
    fn a_node_moved_beside_the_group_it_leaves_goes_beside_what_took_the_groups_place() {
        let mut t = Tree::default();
        split(&mut t, None, true, 1);
        split(&mut t, Some("s1"), false, 2);
        split(&mut t, None, true, 3);
        assert_eq!(shape(&t), "|(-(s1 s2) s3)");
        let down = t.root.as_ref().unwrap().children()[0].id;
        let put = Put::Tab { after: true };
        t.apply(Edit::Move {
            node: id_of(&t, "s2"),
            at: down,
            put,
        })
        .unwrap();
        assert_eq!(shape(&t), "|([s1 s2*] s3)");
    }

    #[test]
    fn a_group_moved_takes_what_is_in_it_and_never_goes_inside_itself() {
        let mut t = Tree::default();
        split(&mut t, None, true, 1);
        split(&mut t, Some("s1"), false, 2);
        split(&mut t, None, true, 3);
        split(&mut t, Some("s3"), true, 4);
        assert_eq!(shape(&t), "|(-(s1 s2) s3 s4)");
        let down = t.root.as_ref().unwrap().children()[0].id;
        let put = Put::Split {
            across: true,
            after: true,
        };
        let inside = Edit::Move {
            node: down,
            at: id_of(&t, "s2"),
            put,
        };
        assert!(t.apply(inside).is_err());
        let root = t.root.as_ref().unwrap().id;
        let whole = Edit::Move {
            node: root,
            at: id_of(&t, "s4"),
            put,
        };
        assert!(t.apply(whole).is_err(), "the root holds every node");
        t.apply(Edit::Move {
            node: down,
            at: id_of(&t, "s4"),
            put,
        })
        .unwrap();
        assert_eq!(shape(&t), "|(s3 s4 -(s1 s2))");
        assert!(
            t.apply(Edit::Move {
                node: 99,
                at: down,
                put
            })
            .is_err()
        );
    }

    #[test]
    fn a_part_moved_within_its_group_keeps_the_group_and_its_shares() {
        let mut t = Tree::default();
        split(&mut t, None, true, 1);
        split(&mut t, Some("s1"), true, 2);
        let root = t.root.as_ref().unwrap().id;
        t.apply(Edit::Sizes {
            split: root,
            sizes: vec![300, 700],
        })
        .unwrap();
        let put = Put::Split {
            across: true,
            after: false,
        };
        t.apply(Edit::Move {
            node: id_of(&t, "s2"),
            at: id_of(&t, "s1"),
            put,
        })
        .unwrap();
        assert_eq!(shape(&t), "|(s2 s1)");
        let r = t.root.as_ref().unwrap();
        assert_eq!(r.id, root, "the same group");
        let Kind::Split { sizes, .. } = &r.kind else {
            panic!()
        };
        assert_eq!(sizes, &[700, 300], "each part's share went with it");
    }

    #[test]
    fn a_tab_moved_within_a_group_of_two_in_tabs_stays_in_it() {
        let mut t = Tree::default();
        tabs_of(&mut t, 3);
        let s3 = id_of(&t, "s3");
        t.apply(Edit::Split {
            at: Some(s3),
            across: true,
            after: true,
            leaf: leaf(4),
        })
        .unwrap();
        let group = t.root.as_ref().unwrap().children()[2].id;
        t.apply(Edit::Reshape {
            node: group,
            shape: Shape::Tabs,
        })
        .unwrap();
        assert_eq!(shape(&t), "[s1 s2 [s3* s4]*]");
        t.apply(Edit::Move {
            node: id_of(&t, "s4"),
            at: s3,
            put: Put::Tab { after: false },
        })
        .unwrap();
        assert_eq!(shape(&t), "[s1 s2 [s4* s3]*]", "the inner group stays");
    }

    #[test]
    fn a_tab_opened_after_a_tab_group_in_tabs_goes_beside_it() {
        let mut t = Tree::default();
        tabs_of(&mut t, 3);
        let s1 = id_of(&t, "s1");
        t.apply(Edit::Split {
            at: Some(s1),
            across: true,
            after: true,
            leaf: leaf(4),
        })
        .unwrap();
        let inner = t.root.as_ref().unwrap().children()[0].id;
        t.apply(Edit::Reshape {
            node: inner,
            shape: Shape::Tabs,
        })
        .unwrap();
        assert_eq!(shape(&t), "[[s1* s4] s2 s3*]");
        t.apply(Edit::Tab {
            at: Some(inner),
            leaf: leaf(5),
        })
        .unwrap();
        assert_eq!(shape(&t), "[[s1* s4] s5* s2 s3]", "beside, not inside");
        let root = t.root.as_ref().unwrap().id;
        t.apply(Edit::Tab {
            at: Some(root),
            leaf: leaf(6),
        })
        .unwrap();
        assert_eq!(
            shape(&t),
            "[[s1* s4] s5 s2 s3 s6*]",
            "the root tab group takes it last"
        );
    }

    #[test]
    fn a_tab_group_given_takes_a_moved_node_first_or_last() {
        let mut t = Tree::default();
        split(&mut t, None, true, 1);
        split(&mut t, Some("s1"), true, 2);
        t.apply(Edit::Tab {
            at: Some(id_of(&t, "s2")),
            leaf: leaf(3),
        })
        .unwrap();
        assert_eq!(shape(&t), "|(s1 [s2 s3*])");
        let tabs = t.root.as_ref().unwrap().children()[1].id;
        t.apply(Edit::Move {
            node: id_of(&t, "s1"),
            at: tabs,
            put: Put::Tab { after: false },
        })
        .unwrap();
        assert_eq!(shape(&t), "[s1* s2 s3]");
    }

    #[test]
    fn a_group_reshaped_keeps_its_parts_and_shares_when_it_stays_a_split() {
        let mut t = Tree::default();
        split(&mut t, None, true, 1);
        split(&mut t, Some("s1"), true, 2);
        let root = t.root.as_ref().unwrap().id;
        t.apply(Edit::Sizes {
            split: root,
            sizes: vec![300, 700],
        })
        .unwrap();
        t.apply(Edit::Reshape {
            node: root,
            shape: Shape::Down,
        })
        .unwrap();
        assert_eq!(shape(&t), "-(s1 s2)");
        let Some(Kind::Split { sizes, .. }) = t.root.as_ref().map(|r| &r.kind) else {
            panic!()
        };
        assert_eq!(sizes, &[300, 700]);
        t.apply(Edit::Reshape {
            node: root,
            shape: Shape::Tabs,
        })
        .unwrap();
        assert_eq!(shape(&t), "[s1* s2]");
        t.apply(Edit::Reshape {
            node: root,
            shape: Shape::Across,
        })
        .unwrap();
        assert_eq!(shape(&t), "|(s1 s2)");
        let Some(Kind::Split { sizes, .. }) = t.root.as_ref().map(|r| &r.kind) else {
            panic!()
        };
        assert_eq!(sizes, &[500, 500], "tabs had no shares");
        let pane = Edit::Reshape {
            node: id_of(&t, "s1"),
            shape: Shape::Tabs,
        };
        assert!(t.apply(pane).is_err());
    }

    #[test]
    fn a_group_left_with_one_part_is_that_part_and_its_room_goes_beside() {
        let mut t = Tree::default();
        split(&mut t, None, true, 1);
        split(&mut t, Some("s1"), true, 2);
        split(&mut t, Some("s2"), true, 3);
        split(&mut t, Some("s3"), false, 4);
        assert_eq!(shape(&t), "|(s1 s2 -(s3 s4))");
        t.apply(Edit::Remove {
            node: id_of(&t, "s2"),
        })
        .unwrap();
        let Some(Node {
            kind: Kind::Split { sizes, .. },
            ..
        }) = &t.root
        else {
            panic!()
        };
        assert_eq!(sizes, &[500, 500]);
        t.apply(Edit::Remove {
            node: id_of(&t, "s4"),
        })
        .unwrap();
        assert_eq!(shape(&t), "|(s1 s3)");
        t.apply(Edit::Remove {
            node: id_of(&t, "s1"),
        })
        .unwrap();
        assert_eq!(shape(&t), "s3");
        t.apply(Edit::Remove {
            node: id_of(&t, "s3"),
        })
        .unwrap();
        assert_eq!(shape(&t), "empty");
    }

    #[test]
    fn removing_a_tab_keeps_the_one_shown_where_it_can() {
        let mut t = Tree::default();
        split(&mut t, None, true, 1);
        for n in 2..=4 {
            let at = t.leaves().last().unwrap().0;
            t.apply(Edit::Tab {
                at: Some(at),
                leaf: leaf(n),
            })
            .unwrap();
        }
        let tabs = t.root.as_ref().unwrap().id;
        t.apply(Edit::Show { tabs, index: 2 }).unwrap();
        t.apply(Edit::Remove {
            node: id_of(&t, "s1"),
        })
        .unwrap();
        assert_eq!(
            shape(&t),
            "[s2 s3* s4]",
            "the same tab, now one to the left"
        );
        t.apply(Edit::Remove {
            node: id_of(&t, "s3"),
        })
        .unwrap();
        assert_eq!(
            shape(&t),
            "[s2 s4*]",
            "the shown tab gone, the one after it"
        );
    }

    #[test]
    fn a_session_that_ended_leaves_every_pane_it_was_in() {
        let mut t = Tree::default();
        split(&mut t, None, true, 1);
        split(&mut t, Some("s1"), true, 2);
        let s1 = id_of(&t, "s1");
        t.apply(Edit::Tab {
            at: Some(s1),
            leaf: leaf(2),
        })
        .unwrap();
        assert_eq!(shape(&t), "|([s1 s2*] s2)");
        t.apply(Edit::Ended { sid: [2; 16] }).unwrap();
        assert_eq!(shape(&t), "s1");
        assert_eq!(
            t.apply(Edit::Ended { sid: [9; 16] }),
            Ok(()),
            "none is nothing"
        );
    }

    #[test]
    fn an_edit_about_a_node_that_is_gone_does_nothing_and_says_so() {
        let mut t = Tree::default();
        split(&mut t, None, true, 1);
        let before = t.clone();
        for e in [
            Edit::Remove { node: 77 },
            Edit::Rename {
                node: 77,
                name: "x".into(),
            },
            Edit::Sizes {
                split: 77,
                sizes: vec![1],
            },
            Edit::Show { tabs: 77, index: 0 },
            Edit::Split {
                at: Some(77),
                across: true,
                after: true,
                leaf: leaf(2),
            },
        ] {
            assert!(t.apply(e.clone()).is_err(), "{e:?}");
        }
        assert_eq!(shape(&t), shape(&before));
    }

    #[test]
    fn names_are_unique_beside_each_other_and_a_path_finds_a_node() {
        let mut t = Tree::default();
        split(&mut t, None, true, 1);
        let s1 = id_of(&t, "s1");
        let mut same = leaf(2);
        same.label = "s1".into();
        t.apply(Edit::Split {
            at: Some(s1),
            across: true,
            after: true,
            leaf: same,
        })
        .unwrap();
        let root = t.root.as_ref().unwrap();
        let names: Vec<&str> = root.children().iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["s1", "s1-2"]);
        assert_eq!(
            root.at_path(&["s1-2".into()]).map(|n| n.id),
            Some(root.children()[1].id)
        );
        assert!(root.at_path(&["nope".into()]).is_none());
        assert!(
            t.apply(Edit::Rename {
                node: s1,
                name: "s1-2".into()
            })
            .is_err()
        );
        t.apply(Edit::Rename {
            node: s1,
            name: "left".into(),
        })
        .unwrap();
        assert!(t.root.as_ref().unwrap().at_path(&["left".into()]).is_some());
        assert!(
            t.apply(Edit::Rename {
                node: s1,
                name: "a b".into()
            })
            .is_err(),
            "held to a session name's rules"
        );
    }

    #[test]
    fn a_fork_gets_ids_of_its_own_and_shares_that_fit() {
        let mut t = Tree::default();
        split(&mut t, None, true, 1);
        split(&mut t, Some("s1"), true, 2);
        let mut root = t.root.clone().unwrap();
        if let Kind::Split { sizes, .. } = &mut root.kind {
            *sizes = vec![3, 1, 9];
        }
        let f = Tree::from_root(Some(root)).unwrap();
        assert_eq!(shape(&f), "|(s1 s2)");
        let Some(Node {
            kind: Kind::Split { sizes, .. },
            ..
        }) = &f.root
        else {
            panic!()
        };
        assert_eq!(sizes, &[500, 500], "shares that do not fit are made equal");
        let mut f = f;
        split(&mut f, Some("s2"), false, 3);
        let ids: Vec<NodeId> = f.leaves().iter().map(|(id, _)| *id).collect();
        let mut sorted = ids.clone();
        sorted.dedup();
        assert_eq!(ids.len(), sorted.len());
    }

    #[test]
    fn shares_always_add_up_to_the_whole() {
        assert_eq!(fit(&[1, 1, 1], 3), [333, 333, 334]);
        assert_eq!(fit(&[300, 100], 2), [750, 250]);
        assert_eq!(fit(&[0, 5], 2), [500, 500], "a part with no room");
        assert_eq!(fit(&[], 0), Vec::<u16>::new());
        for n in 1..12 {
            assert_eq!(fit(&[], n).iter().sum::<u16>(), WHOLE);
        }
    }

    #[test]
    fn a_layout_has_a_limit() {
        let mut t = Tree::default();
        split(&mut t, None, true, 0);
        let mut last = Ok(());
        for i in 0..MAX_NODES {
            last = t.apply(Edit::Tab {
                at: None,
                leaf: leaf(i as u8),
            });
            if last.is_err() {
                break;
            }
        }
        assert!(last.is_err());
        assert!(t.root.as_ref().unwrap().count() <= MAX_NODES);
    }
    #[test]
    fn an_edit_is_said_in_a_few_words_for_the_log() {
        let leaf = Leaf {
            sid: [0xab; 16],
            host: [0; 32],
            label: "gumbo@stone".into(),
        };
        let said = |e: Edit| e.said();
        assert_eq!(
            said(Edit::Split {
                at: Some(3),
                across: true,
                after: true,
                leaf: leaf.clone()
            }),
            "gumbo@stone put beside node 3"
        );
        assert_eq!(
            said(Edit::Tab { at: None, leaf }),
            "gumbo@stone put in a tab by the layout"
        );
        assert_eq!(
            said(Edit::Ended { sid: [0xab; 16] }),
            "the panes of session abababab taken out as it ended"
        );
        assert_eq!(
            said(Edit::Reshape {
                node: 2,
                shape: Shape::Tabs
            }),
            "node 2 made tabs"
        );
    }
}
