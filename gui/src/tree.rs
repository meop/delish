//! what the window works out from a layout's tree: where a drop or a new pane goes, focus and tab steps, what is hidden

use std::collections::HashSet;

use delish::layout::{Edit, Kind, Leaf, Node, NodeId, Put, WHOLE};
use delish::msg::Sid;

use crate::MIN_SHARE;
use crate::keys::{self};
use crate::link::Target;
use crate::owner::Want;
use crate::side;

/// where on a pane a drop goes: beside it on a side, or in a tab of its own in the middle
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Zone {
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
pub fn zone_at(x: f32, y: f32) -> Zone {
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

/// where a new pane goes beside the focused one
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    Across,
    Down,
    Tab,
}

/// a node moved where `put` says beside `at`. A tab dropped on a pane of its own goes beside its tab group instead;
/// anything else dropped on itself stays where it is, which is no edit
pub fn moved(root: &Node, node: NodeId, at: NodeId, put: Put) -> Result<Option<Edit>, String> {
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
pub fn outline(n: &Node) -> String {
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
pub fn filled(want: &Want, then: Vec<Target>) -> Vec<Target> {
    match want {
        Want::New { root: None, .. } if then.is_empty() => vec![Target::New { host: None }],
        _ => then,
    }
}

/// where a node moved onto a pane's zone goes beside it
pub fn put_in(zone: Zone) -> Put {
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
pub fn joined(root: &Node, at: NodeId, put: Put, leaf: Leaf) -> Edit {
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
pub fn reorder<T>(v: &mut Vec<T>, from: usize, to: usize) {
    if from < v.len() && to < v.len() && from != to {
        let x = v.remove(from);
        v.insert(to, x);
    }
}

/// the edit that puts a pane beside `at`
pub fn placed(place: Place, at: Option<NodeId>, leaf: Leaf) -> Edit {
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
pub enum TabPick {
    Step(isize),
    Nth(usize),
    Last,
}

/// the tab group nearest above `at`, and the index of the tab `pick` gives; none past its last tab
pub fn tab_pick(root: &Node, at: NodeId, pick: TabPick) -> Option<(NodeId, u32)> {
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
pub fn focus_toward(root: &Node, focused: Option<NodeId>, dir: keys::Dir) -> Option<NodeId> {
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
pub fn placed_sid(e: &Edit) -> Option<Sid> {
    match e {
        Edit::Split { leaf, .. } | Edit::Tab { leaf, .. } => Some(leaf.sid),
        _ => None,
    }
}

/// a split's shares with the divider after `part` moved to `at`, a fraction of the split: the two parts beside it
/// share their room anew, each keeping at least a little
pub fn dragged(shares: &[u16], part: usize, at: f32) -> Vec<u16> {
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
pub fn hidden_leaves(root: &Node) -> HashSet<NodeId> {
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
pub fn above(root: &Node, id: NodeId) -> Vec<NodeId> {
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

pub fn focus_instead(root: &Node, at: NodeId) -> Option<NodeId> {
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

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::keys::Dir;
    use delish::layout::Tree;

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
        use crate::open::{Following, followed};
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

    pub fn leaf(n: u8) -> Leaf {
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
}
