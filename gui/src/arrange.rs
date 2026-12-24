//! Sizes chosen rather than dragged: splits shared evenly again (Auto), or a pane given a share of the room across or
//! down.

use delish::layout::{Edit, Kind, Node, NodeId, WHOLE, fit};

/// the shares a pane is offered
pub const SHARES: &[(&str, u16)] = &[
    ("1/2", WHOLE / 2),
    ("2/3", WHOLE * 2 / 3),
    ("3/4", WHOLE * 3 / 4),
];

/// the edits that share every split under `n` evenly, those already even left out
pub fn even(n: &Node) -> Vec<Edit> {
    let mut out = Vec::new();
    if let Kind::Split { parts, sizes, .. } = &n.kind {
        let even = fit(&[], parts.len());
        if *sizes != even {
            out.push(Edit::Sizes {
                split: n.id,
                sizes: even,
            });
        }
    }
    for c in n.children() {
        out.extend(even(c));
    }
    out
}

/// the edits that share evenly the splits a pane's Height and Width change: the nearest down and across holding it
pub fn even_around(root: &Node, pane: NodeId) -> Vec<Edit> {
    [false, true]
        .into_iter()
        .filter_map(|across| holder(root, pane, across))
        .filter_map(|(split, _)| match &split.kind {
            Kind::Split { parts, sizes, .. } if *sizes != fit(&[], parts.len()) => {
                Some(Edit::Sizes {
                    split: split.id,
                    sizes: fit(&[], parts.len()),
                })
            }
            _ => None,
        })
        .collect()
}

/// the nearest split across (or down) holding `pane`, and which of its parts holds it
fn holder(root: &Node, pane: NodeId, across: bool) -> Option<(&Node, usize)> {
    fn go(n: &Node, pane: NodeId, across: bool) -> Result<Option<(&Node, usize)>, ()> {
        if n.id == pane {
            return Err(());
        }
        for (i, c) in n.children().iter().enumerate() {
            match go(c, pane, across) {
                Ok(None) => {}
                Ok(found) => return Ok(found),
                Err(()) => {
                    return match &n.kind {
                        Kind::Split { across: a, .. } if *a == across => Ok(Some((n, i))),
                        _ => Err(()),
                    };
                }
            }
        }
        Ok(None)
    }
    go(root, pane, across).ok().flatten()
}

/// whether a pane has a split across (or down) to take a share of
pub fn can_share(root: &Node, pane: NodeId, across: bool) -> bool {
    holder(root, pane, across).is_some()
}

/// whether the part holding a pane has `share` of its split across (or down) already, as near as rounding leaves it
pub fn has_share(root: &Node, pane: NodeId, across: bool, share: u16) -> bool {
    holder(root, pane, across).is_some_and(|(split, i)| match &split.kind {
        Kind::Split { sizes, .. } => sizes[i].abs_diff(share) <= 2,
        _ => false,
    })
}

/// the edit giving the part that holds `pane` `share` of its split across (or down), the other parts sharing what is
/// left as they did before
pub fn share(root: &Node, pane: NodeId, across: bool, share: u16) -> Option<Edit> {
    let (split, i) = holder(root, pane, across)?;
    let Kind::Split { sizes, .. } = &split.kind else {
        return None;
    };
    let rest: u32 = sizes
        .iter()
        .enumerate()
        .filter(|(j, _)| *j != i)
        .map(|(_, &s)| s as u32)
        .sum();
    let left = (WHOLE - share) as u32;
    let mut out: Vec<u16> = sizes
        .iter()
        .enumerate()
        .map(|(j, &s)| {
            if j == i {
                share
            } else {
                (s as u32 * left).checked_div(rest).unwrap_or(1).max(1) as u16
            }
        })
        .collect();
    // what rounding left over goes to the pane's part
    let sum: u32 = out.iter().map(|&s| s as u32).sum();
    out[i] = (out[i] as i32 + WHOLE as i32 - sum as i32) as u16;
    Some(Edit::Sizes {
        split: split.id,
        sizes: out,
    })
}

#[cfg(test)]
mod tests {
    use super::{can_share, even, even_around, has_share, share};
    use crate::{Place, placed};
    use delish::layout::{Edit, Kind, Leaf, Tree, WHOLE};

    fn leaf(n: u8) -> Leaf {
        Leaf {
            sid: [n; 16],
            host: [1; 32],
            label: format!("s{n}"),
        }
    }

    /// s1 | (s2 / s3) | s4, the room dragged uneven
    fn tree() -> Tree {
        let mut t = Tree::default();
        t.apply(placed(Place::Across, None, leaf(1))).unwrap();
        let s1 = t.leaves()[0].0;
        t.apply(placed(Place::Across, Some(s1), leaf(2))).unwrap();
        let s2 = t.leaves()[1].0;
        t.apply(placed(Place::Across, Some(s2), leaf(4))).unwrap();
        t.apply(placed(Place::Down, Some(s2), leaf(3))).unwrap();
        let root = t.root.as_ref().unwrap().id;
        t.apply(Edit::Sizes {
            split: root,
            sizes: vec![100, 600, 300],
        })
        .unwrap();
        t
    }

    fn sizes(t: &Tree, split: delish::layout::NodeId) -> Vec<u16> {
        match &t.root.as_ref().unwrap().find(split).unwrap().kind {
            Kind::Split { sizes, .. } => sizes.clone(),
            k => panic!("{k:?}"),
        }
    }

    #[test]
    fn even_shares_every_split_evenly_and_leaves_out_those_already_even() {
        let mut t = tree();
        let edits = even(t.root.as_ref().unwrap());
        assert_eq!(edits.len(), 1, "the split down is even already");
        for e in edits {
            t.apply(e).unwrap();
        }
        let root = t.root.as_ref().unwrap().id;
        assert_eq!(sizes(&t, root), [333, 333, 334]);
        assert!(even(t.root.as_ref().unwrap()).is_empty());
    }

    #[test]
    fn a_share_is_of_the_nearest_split_that_way_and_the_rest_keep_their_proportions() {
        let mut t = tree();
        let root = t.root.clone().unwrap();
        let ids: Vec<_> = t.leaves().iter().map(|(id, _)| *id).collect();
        let (s1, s3) = (ids[0], ids[2]);
        let e = share(&root, s3, true, WHOLE / 2).unwrap();
        t.apply(e).unwrap();
        assert_eq!(sizes(&t, root.id), [125, 500, 375], "s3's column is half");
        let root = t.root.clone().unwrap();
        let e = share(&root, s3, false, WHOLE / 4).unwrap();
        let Edit::Sizes { split, sizes: s } = &e else {
            panic!("{e:?}")
        };
        assert_ne!(*split, root.id, "down is the inner split");
        assert_eq!(s, &[750, 250]);
        assert!(!can_share(&root, s1, false), "s1 is in no split down");
        assert!(share(&root, s1, false, WHOLE / 2).is_none());
        assert!(can_share(&root, s1, true));
        let sum: u16 = match share(&root, s1, true, WHOLE / 3).unwrap() {
            Edit::Sizes { sizes, .. } => sizes.iter().sum(),
            e => panic!("{e:?}"),
        };
        assert_eq!(sum, WHOLE);
    }

    #[test]
    fn a_panes_even_is_of_the_splits_holding_it_alone() {
        let mut t = tree();
        let ids: Vec<_> = t.leaves().iter().map(|(id, _)| *id).collect();
        let root = t.root.clone().unwrap();
        let e = share(&root, ids[2], false, WHOLE * 3 / 4).unwrap();
        t.apply(e).unwrap();
        let root = t.root.clone().unwrap();
        assert_eq!(
            even_around(&root, ids[0]).len(),
            1,
            "s1 is in the split across only"
        );
        assert_eq!(
            even_around(&root, ids[2]).len(),
            2,
            "s3 in both, each uneven"
        );
        for e in even_around(&root, ids[2]) {
            t.apply(e).unwrap();
        }
        assert!(even_around(t.root.as_ref().unwrap(), ids[1]).is_empty());
    }

    #[test]
    fn a_share_a_pane_has_already_is_known_as_near_as_rounding_leaves_it() {
        let mut t = tree();
        let ids: Vec<_> = t.leaves().iter().map(|(id, _)| *id).collect();
        let root = t.root.clone().unwrap();
        let third = WHOLE * 2 / 3;
        assert!(!has_share(&root, ids[0], true, third));
        t.apply(share(&root, ids[0], true, third).unwrap()).unwrap();
        let root = t.root.clone().unwrap();
        assert!(has_share(&root, ids[0], true, third));
        assert!(!has_share(&root, ids[0], true, WHOLE / 2));
        assert!(!has_share(&root, ids[0], false, WHOLE / 2), "no split down");
        assert!(has_share(&root, ids[2], false, WHOLE / 2), "even down");
    }
}
