//! The layouts this host owns and the apps joined to each: an edit is applied in the order it came, and the tree goes
//! to every app joined after it. A pane goes only when its session's host says the session ended.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use crate::layout::{Edit, Lid, Node, NodeId, Tree};
use crate::msg::{Key, LayoutEntry, Msg, Sid};

struct App {
    id: u64,
    /// the part of the layout it joined, when not all of it
    at: Option<NodeId>,
    tx: Sender<Msg>,
    /// its edits taken, made or refused
    done: u64,
}

struct Held {
    name: String,
    tree: Tree,
    version: u64,
    used: u64,
    apps: Vec<App>,
    /// the panes' sessions their hosts have listed: one never listed may be too new to be, so is not taken for ended
    seen: HashSet<Sid>,
    /// each pane's session its host has never listed: the first announcement of the host's found without it, and when
    unlisted: HashMap<Sid, (u64, Instant)>,
}

/// how long, and over how many more announcements of its host, a session that host has never listed may go unlisted
/// before its panes go: more than a host's announcements take to bring a session just opened, so a session that ended
/// before it was ever listed does not keep its pane for good
pub const UNLISTED_FOR: Duration = Duration::from_secs(90);
pub const UNLISTED_OVER: u64 = 2;

/// what an app joined to a layout gets: its id, its first view, and every one after
pub struct Joined {
    pub app: u64,
    pub first: Msg,
    pub rx: Receiver<Msg>,
}

/// whether a session is where its host says, as far as is known
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Known {
    There,
    /// not in this host's own hub: ended, if it was there before, else once it has stayed away a while
    Gone,
    /// not in its host's announcement numbered so: ended, if the host has listed it before
    Unlisted(u64),
    /// its host not heard from: nothing is concluded
    Unknown,
}

pub struct Layouts {
    me: Key,
    host: String,
    held: Mutex<HashMap<Lid, Held>>,
    next_app: Mutex<u64>,
}

impl Layouts {
    pub fn new(me: Key, host: String) -> Layouts {
        Layouts {
            me,
            host,
            held: Mutex::default(),
            next_app: Mutex::new(0),
        }
    }

    /// a new layout, named `name` or the first of `name-2`, `name-3`... not in use here, holding a fork's nodes or
    /// nothing
    pub fn create(
        &self,
        lid: Lid,
        name: &str,
        root: Option<Node>,
        now: u64,
    ) -> Result<(Lid, String), String> {
        crate::names::valid(name)?;
        let tree = Tree::from_root(root)?;
        // a fork's panes are of sessions that were: one of this host's its hub has no more ended
        let seen = tree
            .leaves()
            .iter()
            .filter(|(_, l)| l.host == self.me)
            .map(|(_, l)| l.sid)
            .collect();
        let mut held = self.held.lock().unwrap();
        let taken = |n: &str| held.values().any(|h| h.name == n);
        let name = if taken(name) {
            (2..)
                .map(|i| format!("{name}-{i}"))
                .find(|n| !taken(n))
                .expect("a free name")
        } else {
            name.to_string()
        };
        held.insert(
            lid,
            Held {
                name: name.clone(),
                tree,
                version: 0,
                used: now,
                apps: Vec::new(),
                seen,
                unlisted: HashMap::new(),
            },
        );
        Ok((lid, name))
    }

    pub fn by_name(&self, name: &str) -> Option<Lid> {
        let held = self.held.lock().unwrap();
        held.iter().find(|(_, h)| h.name == name).map(|(l, _)| *l)
    }

    pub fn names(&self) -> Vec<String> {
        let held = self.held.lock().unwrap();
        held.values().map(|h| h.name.clone()).collect()
    }

    pub fn entries(&self) -> Vec<LayoutEntry> {
        let held = self.held.lock().unwrap();
        let mut out: Vec<LayoutEntry> = held
            .iter()
            .map(|(lid, h)| LayoutEntry {
                lid: *lid,
                name: h.name.clone(),
                host: self.me,
                apps: h.apps.len() as u32,
                tabs: h.tree.root.as_ref().map_or(0, Node::tab_groups) as u32,
                sids: h.tree.leaves().iter().map(|(_, l)| l.sid).collect(),
                used: h.used,
            })
            .collect();
        out.sort_by(|a, b| a.name.cmp(&b.name));
        out
    }

    /// an app joined to the layout, or to the part of it `path` names
    pub fn join(&self, lid: &Lid, path: &[String]) -> Result<Joined, String> {
        let app = {
            let mut next = self.next_app.lock().unwrap();
            *next += 1;
            *next
        };
        let mut held = self.held.lock().unwrap();
        let h = held.get_mut(lid).ok_or("no such layout")?;
        let at = if path.is_empty() {
            None
        } else {
            let root = h.tree.root.as_ref();
            Some(
                root.and_then(|r| r.at_path(path))
                    .ok_or_else(|| format!("{} has no {}", h.name, path.join("/")))?
                    .id,
            )
        };
        let (tx, rx) = channel();
        let first = self.view(lid, h, at, 0).expect("the part just found");
        h.apps.push(App {
            id: app,
            at,
            tx,
            done: 0,
        });
        Ok(Joined { app, first, rx })
    }

    /// the layout, or the part of it at `at`, as an app sees it; none when that part is gone
    fn view(&self, lid: &Lid, h: &Held, at: Option<NodeId>, done: u64) -> Option<Msg> {
        let root = match at {
            None => h.tree.root.clone(),
            Some(id) => Some(h.tree.find(id)?.clone()),
        };
        Some(Msg::Layout {
            lid: *lid,
            name: h.name.clone(),
            host: self.host.clone(),
            key: self.me,
            version: h.version,
            root,
            done,
        })
    }

    /// every app's view sent on; an app whose part is gone is told so and let go
    fn push(&self, lid: &Lid, h: &mut Held) {
        h.version += 1;
        let moved = h.tree.moved();
        for a in &mut h.apps {
            a.at = a.at.map(&moved);
        }
        let views: Vec<Option<Msg>> = h
            .apps
            .iter()
            .map(|a| self.view(lid, h, a.at, a.done))
            .collect();
        let mut keep = Vec::new();
        for (app, view) in std::mem::take(&mut h.apps).into_iter().zip(views) {
            let sent = match view {
                Some(v) => app.tx.send(v).is_ok(),
                None => {
                    let _ = app.tx.send(Msg::Closed {
                        by: format!("its part of {} was taken out", h.name),
                    });
                    false
                }
            };
            if sent {
                keep.push(app);
            }
        }
        h.apps = keep;
    }

    /// an app's edit applied and sent to every app joined, the layout's name then; or why not, sent to the app alone
    pub fn edit(&self, lid: &Lid, app: u64, edit: Edit) -> Result<String, String> {
        let mut held = self.held.lock().unwrap();
        let Some(h) = held.get_mut(lid) else {
            return Err("the layout is gone".into());
        };
        if let Some(a) = h.apps.iter_mut().find(|a| a.id == app) {
            a.done += 1;
        }
        match h.tree.apply(edit.clone()) {
            Ok(()) => {
                self.push(lid, h);
                Ok(h.name.clone())
            }
            Err(why) => {
                if let Some(a) = h.apps.iter().find(|a| a.id == app) {
                    let _ = a.tx.send(Msg::Unedited {
                        why: why.clone(),
                        edit,
                    });
                }
                Err(why)
            }
        }
    }

    /// a layout's name now
    pub fn name(&self, lid: &Lid) -> Option<String> {
        self.held.lock().unwrap().get(lid).map(|h| h.name.clone())
    }

    pub fn leave(&self, lid: &Lid, app: u64, now: u64) {
        let mut held = self.held.lock().unwrap();
        if let Some(h) = held.get_mut(lid) {
            h.apps.retain(|a| a.id != app);
            h.used = now;
        }
    }

    /// the layout gone, its apps told who closed it
    pub fn close(&self, name: &str, by: &str) -> Result<(), String> {
        let mut held = self.held.lock().unwrap();
        let lid = held
            .iter()
            .find(|(_, h)| h.name == name)
            .map(|(l, _)| *l)
            .ok_or_else(|| format!("no layout is named {name} on {}", self.host))?;
        let h = held.remove(&lid).expect("found");
        for a in h.apps {
            let _ = a.tx.send(Msg::Closed { by: by.to_string() });
        }
        Ok(())
    }

    pub fn rename(&self, name: &str, to: &str) -> Result<(), String> {
        crate::names::valid(to)?;
        let mut held = self.held.lock().unwrap();
        if held.values().any(|h| h.name == to) {
            return Err(format!("{} already has a layout named {to}", self.host));
        }
        let (lid, h) = held
            .iter_mut()
            .find(|(_, h)| h.name == name)
            .ok_or_else(|| format!("no layout is named {name} on {}", self.host))?;
        h.name = to.to_string();
        let lid = *lid;
        let h = held.get_mut(&lid).expect("found");
        self.push(&lid, h);
        Ok(())
    }

    /// panes taken out whose sessions' hosts say they ended: this host's own hub at once, another host once it has
    /// listed the session, or has gone `UNLISTED_OVER` more announcements and `UNLISTED_FOR` without; returns how many
    pub fn prune(&self, now: Instant, known: impl Fn(&Sid, &Key) -> Known) -> usize {
        let mut held = self.held.lock().unwrap();
        let mut gone = 0;
        let lids: Vec<Lid> = held.keys().copied().collect();
        for lid in lids {
            let h = held.get_mut(&lid).expect("listed");
            let mut ended = Vec::new();
            for (_, l) in h.tree.leaves() {
                match known(&l.sid, &l.host) {
                    Known::There => {
                        h.seen.insert(l.sid);
                        h.unlisted.remove(&l.sid);
                    }
                    Known::Gone | Known::Unlisted(_) if h.seen.contains(&l.sid) => {
                        ended.push(l.sid)
                    }
                    Known::Gone => {
                        let (_, since) = *h.unlisted.entry(l.sid).or_insert((0, now));
                        if now.duration_since(since) >= UNLISTED_FOR {
                            ended.push(l.sid);
                        }
                    }
                    Known::Unlisted(seq) => {
                        let (first, since) = *h.unlisted.entry(l.sid).or_insert((seq, now));
                        if seq >= first + UNLISTED_OVER && now.duration_since(since) >= UNLISTED_FOR
                        {
                            ended.push(l.sid);
                        }
                    }
                    Known::Unknown => {
                        h.unlisted.remove(&l.sid);
                    }
                }
            }
            let sids: HashSet<Sid> = h.tree.leaves().iter().map(|(_, l)| l.sid).collect();
            h.unlisted.retain(|sid, _| sids.contains(sid));
            if ended.is_empty() {
                continue;
            }
            ended.dedup();
            for sid in &ended {
                let _ = h.tree.apply(Edit::Ended { sid: *sid });
                h.seen.remove(sid);
                h.unlisted.remove(sid);
            }
            gone += ended.len();
            self.push(&lid, h);
        }
        gone
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::{Kind, Leaf};

    fn leaf(n: u8) -> Leaf {
        Leaf {
            sid: [n; 16],
            host: [7; 32],
            label: format!("s{n}"),
        }
    }

    fn split(at: Option<NodeId>, n: u8) -> Edit {
        Edit::Split {
            at,
            across: true,
            after: true,
            leaf: leaf(n),
        }
    }

    fn root(m: &Msg) -> Option<Node> {
        match m {
            Msg::Layout { root, .. } => root.clone(),
            other => panic!("{other:?}"),
        }
    }

    fn labels(m: &Msg) -> Vec<String> {
        root(m).map_or_else(Vec::new, |r| {
            r.leaves().iter().map(|(_, l)| l.label.clone()).collect()
        })
    }

    fn made(ls: &Layouts, name: &str) -> Lid {
        ls.create([name.len() as u8; 16], name, None, 1).unwrap().0
    }

    #[test]
    fn every_app_joined_gets_each_edit_in_order_and_only_the_editor_hears_a_refusal() {
        let ls = Layouts::new([7; 32], "stone".into());
        let lid = made(&ls, "work");
        let a = ls.join(&lid, &[]).unwrap();
        let b = ls.join(&lid, &[]).unwrap();
        assert_eq!(root(&a.first), None);
        let _ = ls.edit(&lid, a.app, split(None, 1));
        let _ = ls.edit(&lid, b.app, split(None, 2));
        for app in [&a, &b] {
            assert_eq!(labels(&app.rx.recv().unwrap()), ["s1"]);
            assert_eq!(labels(&app.rx.recv().unwrap()), ["s1", "s2"]);
        }
        assert!(ls.edit(&lid, b.app, Edit::Remove { node: 99 }).is_err());
        assert!(matches!(b.rx.try_recv(), Ok(Msg::Unedited { .. })));
        assert!(
            a.rx.try_recv().is_err(),
            "the other app hears nothing of it"
        );
        let entry = &ls.entries()[0];
        assert_eq!((entry.apps, entry.sids.len()), (2, 2));
        ls.leave(&lid, a.app, 5);
        assert_eq!((ls.entries()[0].apps, ls.entries()[0].used), (1, 5));
    }

    #[test]
    fn each_apps_view_counts_the_edits_of_its_own_taken() {
        let ls = Layouts::new([7; 32], "stone".into());
        let lid = made(&ls, "work");
        let a = ls.join(&lid, &[]).unwrap();
        let b = ls.join(&lid, &[]).unwrap();
        let done = |m: Msg| match m {
            Msg::Layout { done, .. } => Some(done),
            _ => None,
        };
        let _ = ls.edit(&lid, a.app, split(None, 1));
        let _ = ls.edit(&lid, a.app, Edit::Remove { node: 99 });
        let _ = ls.edit(&lid, b.app, split(None, 2));
        let seen = |rx: &Receiver<Msg>| {
            std::iter::from_fn(|| rx.try_recv().ok())
                .filter_map(done)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            seen(&a.rx),
            [1, 2],
            "its refused edit is counted by the next view"
        );
        assert_eq!(seen(&b.rx), [0, 1]);
    }

    #[test]
    fn a_name_is_unique_on_its_host() {
        let ls = Layouts::new([7; 32], "stone".into());
        assert_eq!(ls.create([1; 16], "work", None, 1).unwrap().1, "work");
        assert_eq!(ls.create([2; 16], "work", None, 1).unwrap().1, "work-2");
        assert!(ls.rename("work-2", "work").is_err());
        ls.rename("work-2", "home").unwrap();
        assert_eq!(ls.by_name("home"), Some([2; 16]));
        assert!(ls.create([3; 16], "a b", None, 1).is_err());
    }

    #[test]
    fn an_app_joined_to_a_group_keeps_it_when_the_group_collapses_into_its_last_node() {
        let ls = Layouts::new([7; 32], "stone".into());
        let lid = made(&ls, "work");
        let all = ls.join(&lid, &[]).unwrap();
        let _ = ls.edit(&lid, all.app, split(None, 1));
        let s1 = root(&all.rx.recv().unwrap()).unwrap().id;
        let _ = ls.edit(
            &lid,
            all.app,
            Edit::Tab {
                at: Some(s1),
                leaf: leaf(2),
            },
        );
        let tabs = root(&all.rx.recv().unwrap()).unwrap().id;
        let _ = ls.edit(
            &lid,
            all.app,
            Edit::Split {
                at: Some(tabs),
                across: false,
                after: true,
                leaf: leaf(3),
            },
        );
        let _ = all.rx.recv().unwrap();
        let part = ls.join(&lid, &["s1".into()]).unwrap();
        assert_eq!(labels(&part.first), ["s1", "s2"]);
        let _ = ls.edit(&lid, all.app, Edit::Ended { sid: [1; 16] });
        assert_eq!(labels(&part.rx.recv().unwrap()), ["s2"]);
        let _ = ls.edit(&lid, all.app, split(None, 4));
        assert!(matches!(part.rx.recv().unwrap(), Msg::Layout { .. }));
        assert_eq!(ls.entries()[0].apps, 2);
    }

    #[test]
    fn an_app_joined_to_a_part_sees_that_part_and_is_let_go_when_it_is_taken_out() {
        let ls = Layouts::new([7; 32], "stone".into());
        let lid = made(&ls, "work");
        let all = ls.join(&lid, &[]).unwrap();
        let _ = ls.edit(&lid, all.app, split(None, 1));
        let _ = ls.edit(&lid, all.app, split(None, 2));
        let tree = root(&all.rx.recv().unwrap());
        let tree = root(&all.rx.recv().unwrap()).or(tree).unwrap();
        let s2 = tree.leaves()[1].0;
        assert!(ls.join(&lid, &["nope".into()]).is_err());
        let part = ls.join(&lid, &["s2".into()]).unwrap();
        assert_eq!(labels(&part.first), ["s2"]);
        let _ = ls.edit(&lid, all.app, split(None, 3));
        assert_eq!(labels(&part.rx.recv().unwrap()), ["s2"]);
        let _ = ls.edit(&lid, all.app, Edit::Remove { node: s2 });
        loop {
            match part.rx.recv().unwrap() {
                Msg::Closed { by } => {
                    assert!(by.contains("taken out"), "{by}");
                    break;
                }
                Msg::Layout { .. } => {}
                other => panic!("{other:?}"),
            }
        }
        assert_eq!(ls.entries()[0].apps, 1);
    }

    #[test]
    fn a_pane_goes_only_once_its_sessions_host_listed_it_and_then_says_it_ended() {
        let ls = Layouts::new([7; 32], "stone".into());
        let lid = made(&ls, "work");
        let app = ls.join(&lid, &[]).unwrap();
        let _ = ls.edit(&lid, app.app, split(None, 1));
        let _ = ls.edit(&lid, app.app, split(None, 2));
        let now = Instant::now();
        assert_eq!(
            ls.prune(now, |_, _| Known::Unlisted(1)),
            0,
            "never listed: maybe too new"
        );
        assert_eq!(ls.prune(now, |_, _| Known::Unknown), 0);
        assert_eq!(ls.prune(now, |_, _| Known::There), 0);
        assert_eq!(
            ls.prune(now, |_, _| Known::Unknown),
            0,
            "out of reach is not ended"
        );
        assert_eq!(
            ls.prune(now, |sid, _| if sid[0] == 1 {
                Known::Unlisted(2)
            } else {
                Known::There
            }),
            1
        );
        let last = std::iter::from_fn(|| app.rx.try_recv().ok())
            .last()
            .unwrap();
        assert_eq!(labels(&last), ["s2"]);
        let _ = ls.edit(&lid, app.app, split(None, 3));
        assert_eq!(
            ls.prune(now, |sid, _| if sid[0] == 3 {
                Known::Gone
            } else {
                Known::There
            }),
            0,
            "a session this host's hub never had may be on its way"
        );
        let later = now + UNLISTED_FOR;
        assert_eq!(
            ls.prune(later, |sid, _| if sid[0] == 3 {
                Known::Gone
            } else {
                Known::There
            }),
            1,
            "nor once it has stayed away a while"
        );
        let _ = ls.edit(&lid, app.app, split(None, 4));
        assert_eq!(ls.prune(later, |_, _| Known::There), 0);
        assert_eq!(
            ls.prune(later, |sid, _| if sid[0] == 4 {
                Known::Gone
            } else {
                Known::There
            }),
            1,
            "a session gone from this host's hub after it was there ended"
        );
    }

    #[test]
    fn a_pane_whose_session_its_host_never_lists_goes_after_a_while_and_a_few_announcements() {
        let ls = Layouts::new([7; 32], "stone".into());
        let lid = made(&ls, "work");
        let app = ls.join(&lid, &[]).unwrap();
        let _ = ls.edit(&lid, app.app, split(None, 1));
        let _ = ls.edit(&lid, app.app, split(None, 2));
        let t = Instant::now();
        let only_2 = |seq| {
            move |sid: &Sid, _: &Key| {
                if sid[0] == 2 {
                    Known::There
                } else {
                    Known::Unlisted(seq)
                }
            }
        };
        assert_eq!(ls.prune(t, only_2(10)), 0, "maybe too new to be listed");
        assert_eq!(
            ls.prune(t + UNLISTED_FOR, only_2(11)),
            0,
            "long enough, but one announcement on"
        );
        assert_eq!(
            ls.prune(t + Duration::from_secs(10), only_2(12)),
            0,
            "announcements enough, but not long"
        );
        assert_eq!(
            ls.prune(t, |_, _| Known::Unknown),
            0,
            "its host not heard: the wait starts again"
        );
        let t = t + Duration::from_secs(1);
        assert_eq!(ls.prune(t, only_2(12)), 0);
        assert_eq!(ls.prune(t + UNLISTED_FOR, only_2(14)), 1);
        let last = std::iter::from_fn(|| app.rx.try_recv().ok())
            .last()
            .unwrap();
        assert_eq!(labels(&last), ["s2"]);
    }

    #[test]
    fn closing_a_layout_tells_its_apps_who_closed_it() {
        let ls = Layouts::new([7; 32], "stone".into());
        let lid = made(&ls, "work");
        let app = ls.join(&lid, &[]).unwrap();
        ls.close("work", "metal").unwrap();
        assert_eq!(app.rx.recv().unwrap(), Msg::Closed { by: "metal".into() });
        assert!(ls.close("work", "metal").is_err());
        assert!(ls.entries().is_empty());
    }

    #[test]
    fn a_fork_is_a_layout_of_its_own_from_the_nodes_given() {
        let ls = Layouts::new([7; 32], "stone".into());
        let lid = made(&ls, "work");
        let app = ls.join(&lid, &[]).unwrap();
        let _ = ls.edit(&lid, app.app, split(None, 1));
        let _ = ls.edit(&lid, app.app, split(None, 2));
        let _ = app.rx.recv();
        let tree = root(&app.rx.recv().unwrap()).unwrap();
        let (fork, name) = ls.create([9; 16], "work", Some(tree), 2).unwrap();
        assert_eq!(name, "work-2");
        let f = ls.join(&fork, &[]).unwrap();
        assert_eq!(labels(&f.first), ["s1", "s2"]);
        let _ = ls.edit(&lid, app.app, Edit::Ended { sid: [1; 16] });
        assert_eq!(labels(&f.first), ["s1", "s2"]);
        assert!(
            f.rx.try_recv().is_err(),
            "the fork follows the original no more"
        );
        assert!(matches!(root(&f.first).unwrap().kind, Kind::Split { .. }));
        let at = Instant::now();
        assert_eq!(
            ls.prune(at, |sid, _| if sid[0] == 2 {
                Known::Gone
            } else {
                Known::There
            }),
            1,
            "a fork's pane of a session this host's hub had and has no more goes at once, the first's never seen waits"
        );
    }
}
