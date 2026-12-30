//! Every host's sessions and neighbors, as announced over gossip, and the shortest route between two hosts. Pure:
//! time is passed in, nothing is sent.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, BinaryHeap};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::msg::{Entry, Key, LayoutEntry};
use crate::names::DISHES;

/// the most hops a route may have
const MAX_HOPS: usize = 8;

/// what a host says of itself: its neighbors with their round trips in ms, its sessions and its layouts
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Announcement {
    pub origin: Key,
    pub seq: u64,
    pub neighbors: Vec<(Key, u32)>,
    pub sessions: Vec<Entry>,
    pub layouts: Vec<LayoutEntry>,
    /// its last layout events, oldest first
    pub events: Vec<Event>,
}

/// a change to a layout, as its owner logged it, carried to every host
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Event {
    /// the run of the owner's `delishd` it was logged in
    pub run: u64,
    /// counted from 1 in each run
    pub n: u64,
    /// unix seconds, by the owner's clock
    pub at: u64,
    pub line: String,
}

#[derive(Debug)]
struct Remote {
    seq: u64,
    neighbors: Vec<(Key, u32)>,
    sessions: Vec<Entry>,
    layouts: Vec<LayoutEntry>,
    heard: Instant,
}

#[derive(Debug)]
pub struct Directory {
    me: Key,
    seq: u64,
    sessions: Vec<Entry>,
    neighbors: Vec<(Key, u32)>,
    layouts: Vec<LayoutEntry>,
    remotes: BTreeMap<Key, Remote>,
}

impl Directory {
    pub fn new(me: Key) -> Directory {
        Directory {
            me,
            seq: 0,
            sessions: Vec::new(),
            neighbors: Vec::new(),
            layouts: Vec::new(),
            remotes: BTreeMap::new(),
        }
    }

    /// announcements numbered on from `seq`: a host started again starts past what its last run announced, so the
    /// others do not take its announcements for old ones
    pub fn starting_at(mut self, seq: u64) -> Directory {
        self.seq = seq;
        self
    }

    /// take another host's announcement, unless it is this host's own or not newer than the last from its origin
    pub fn apply(&mut self, a: Announcement, now: Instant) {
        if a.origin == self.me || self.remotes.get(&a.origin).is_some_and(|r| r.seq >= a.seq) {
            return;
        }
        let mut sessions = a.sessions;
        sessions.retain(|e| e.host == a.origin);
        let mut layouts = a.layouts;
        layouts.retain(|l| l.host == a.origin);
        self.remotes.insert(
            a.origin,
            Remote {
                seq: a.seq,
                neighbors: a.neighbors,
                sessions,
                layouts,
                heard: now,
            },
        );
    }

    /// this host's next announcement, from its sessions and neighbors as they are now
    pub fn mine(&mut self, sessions: Vec<Entry>, neighbors: Vec<(Key, u32)>) -> Announcement {
        self.seq += 1;
        self.sessions = sessions;
        self.neighbors = neighbors;
        Announcement {
            origin: self.me,
            seq: self.seq,
            neighbors: self.neighbors.clone(),
            sessions: self.sessions.clone(),
            layouts: self.layouts.clone(),
            events: Vec::new(),
        }
    }

    /// forget the hosts not heard from for `after`, and say which
    pub fn expire(&mut self, now: Instant, after: Duration) -> Vec<Key> {
        let gone: Vec<Key> = self
            .remotes
            .iter()
            .filter(|(_, r)| now.saturating_duration_since(r.heard) >= after)
            .map(|(k, _)| *k)
            .collect();
        for k in &gone {
            self.remotes.remove(k);
        }
        gone
    }

    /// forget a host known to be gone
    pub fn forget(&mut self, host: &Key) {
        self.remotes.remove(host);
    }

    /// this host's layouts, for its next announcement
    pub fn set_layouts(&mut self, layouts: Vec<LayoutEntry>) {
        self.layouts = layouts;
    }

    /// every other host's layouts
    pub fn layouts(&self) -> Vec<LayoutEntry> {
        self.remotes
            .values()
            .flat_map(|r| r.layouts.clone())
            .collect()
    }

    /// the sessions a host listed last, if it is heard from
    /// a host's sessions as its last announcement had them, and that announcement's number; this host's own as it
    /// last announced
    pub fn listing_of(&self, host: &Key) -> Option<(u64, &[Entry])> {
        if host == &self.me {
            return Some((self.seq, &self.sessions));
        }
        self.remotes
            .get(host)
            .map(|r| (r.seq, r.sessions.as_slice()))
    }

    /// every host whose listing is held, this one first
    pub fn heard(&self) -> Vec<Key> {
        std::iter::once(self.me)
            .chain(self.remotes.keys().copied())
            .collect()
    }

    pub fn sessions_of(&self, host: &Key) -> Option<&[Entry]> {
        if host == &self.me {
            return Some(&self.sessions);
        }
        self.remotes.get(host).map(|r| r.sessions.as_slice())
    }

    /// every host's sessions, this one's included
    pub fn entries(&self) -> Vec<Entry> {
        let mut all = self.sessions.clone();
        all.extend(self.remotes.values().flat_map(|r| r.sessions.clone()));
        all.sort_by(|a, b| (&a.name, a.host, a.sid).cmp(&(&b.name, b.host, b.sid)));
        all
    }

    /// the sessions called `name`
    pub fn find(&self, name: &str) -> Vec<Entry> {
        let mut found = self.entries();
        found.retain(|e| e.name == name);
        found
    }

    /// a dish no host has a session of, the first from `seed` onward; when every dish is had, the seed's numbered
    pub fn dish(&self, seed: u64) -> String {
        let had = self.names();
        let start = (seed % DISHES.len() as u64) as usize;
        DISHES
            .iter()
            .cycle()
            .skip(start)
            .take(DISHES.len())
            .find(|d| !had.contains(**d))
            .map(|d| d.to_string())
            .unwrap_or_else(|| numbered(DISHES[start], &had))
    }

    /// every name a session has, on any host
    fn names(&self) -> BTreeSet<&str> {
        std::iter::once(&self.sessions)
            .chain(self.remotes.values().map(|r| &r.sessions))
            .flatten()
            .map(|e| e.name.as_str())
            .collect()
    }

    /// the hosts after `from` up to and including `to`: fewest hops, then the lowest sum of round trips. An edge is
    /// used only when both its ends announce it
    pub fn route(&self, from: &Key, to: &Key) -> Option<Vec<Key>> {
        let mut done = BTreeSet::new();
        let mut queue = BinaryHeap::new();
        queue.push(Reverse((0usize, 0u64, vec![*from])));
        while let Some(Reverse((hops, rtt, path))) = queue.pop() {
            let at = *path.last().expect("a path has its start");
            if !done.insert(at) {
                continue;
            }
            if at == *to {
                return Some(path[1..].to_vec());
            }
            if hops == MAX_HOPS {
                continue;
            }
            for (next, ms) in self.neighbors_of(&at) {
                if done.contains(&next) || !self.neighbors_of(&next).iter().any(|(k, _)| k == &at) {
                    continue;
                }
                let mut path = path.clone();
                path.push(next);
                queue.push(Reverse((hops + 1, rtt + u64::from(ms), path)));
            }
        }
        None
    }

    /// what `host` announced of its neighbors; for this host, what it last passed to `mine`
    pub fn neighbors_of(&self, host: &Key) -> Vec<(Key, u32)> {
        if host == &self.me {
            self.neighbors.clone()
        } else {
            self.remotes
                .get(host)
                .map(|r| r.neighbors.clone())
                .unwrap_or_default()
        }
    }
}

/// `base-2`, `base-3`, ..., the first not in `had`
fn numbered(base: &str, had: &BTreeSet<&str>) -> String {
    (2u64..)
        .map(|i| {
            let suffix = format!("-{i}");
            // a name is at most 32 characters, all ascii, so the base is cut to leave room for the number
            let keep = base.len().min(32usize.saturating_sub(suffix.len()));
            format!("{}{suffix}", &base[..keep])
        })
        .find(|n| !had.contains(n.as_str()))
        .expect("fewer names than numbers")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::msg::Sid;

    const A: Key = [1; 32];
    const B: Key = [2; 32];
    const C: Key = [3; 32];
    const D: Key = [4; 32];

    fn sid(n: u8) -> Sid {
        [n; 16]
    }

    fn entry(host: Key, name: &str, started: u64, n: u8) -> Entry {
        Entry {
            sid: sid(n),
            name: name.into(),
            host,
            command: "sh".into(),
            cwd: "/".into(),
            started,
            clients: 0,
            pipes: false,
        }
    }

    fn ann(origin: Key, seq: u64, neighbors: &[(Key, u32)], sessions: Vec<Entry>) -> Announcement {
        Announcement {
            origin,
            seq,
            neighbors: neighbors.to_vec(),
            sessions,
            layouts: Vec::new(),
            events: Vec::new(),
        }
    }

    /// a directory for host B, with the time
    fn dir() -> (Directory, Instant) {
        (Directory::new(B), Instant::now())
    }

    #[test]
    fn two_hosts_may_each_have_a_session_of_one_name() {
        let (mut d, now) = dir();
        d.apply(ann(A, 1, &[], vec![entry(A, "gumbo", 1, 1)]), now);
        d.mine(vec![entry(B, "gumbo", 2, 2)], vec![]);
        let hosts: Vec<_> = d.find("gumbo").into_iter().map(|e| e.host).collect();
        assert_eq!(hosts, vec![A, B]);
    }

    #[test]
    fn an_announcement_not_newer_than_the_last_is_ignored() {
        let (mut d, now) = dir();
        d.apply(ann(A, 5, &[], vec![entry(A, "one", 1, 1)]), now);
        d.apply(ann(A, 5, &[], vec![entry(A, "two", 1, 1)]), now);
        d.apply(ann(A, 4, &[], vec![entry(A, "three", 1, 1)]), now);
        assert_eq!(d.entries()[0].name, "one");
        d.apply(ann(A, 6, &[], vec![entry(A, "four", 1, 1)]), now);
        assert_eq!(d.entries()[0].name, "four");
    }

    #[test]
    fn an_announcement_from_this_host_is_ignored() {
        let (mut d, now) = dir();
        d.apply(ann(B, 9, &[(A, 1)], vec![entry(B, "echo", 1, 1)]), now);
        assert_eq!(d.entries(), vec![]);
        assert_eq!(d.neighbors_of(&B), vec![]);
    }

    #[test]
    fn a_session_another_host_lists_under_a_third_host_is_dropped() {
        let (mut d, now) = dir();
        d.apply(ann(A, 1, &[], vec![entry(C, "forged", 1, 1)]), now);
        assert_eq!(d.entries(), vec![]);
    }

    #[test]
    fn mine_numbers_its_announcements() {
        let (mut d, _) = dir();
        let a = d.mine(vec![entry(B, "ramen", 50, 2)], vec![(A, 7)]);
        assert_eq!(a.origin, B);
        assert_eq!(a.seq, 1);
        assert_eq!(a.neighbors, vec![(A, 7)]);
        assert_eq!(a.sessions, vec![entry(B, "ramen", 50, 2)]);
        assert_eq!(d.mine(vec![], vec![]).seq, 2);
    }

    #[test]
    fn a_numbered_name_is_cut_to_fit_in_32_characters() {
        let long = "abcdefghijklmnopqrstuvwxyz012345";
        let next = numbered(long, &BTreeSet::new());
        assert_eq!(next.len(), 32);
        assert!(next.ends_with("-2"));
        assert!(crate::names::valid(&next).is_ok());
    }

    #[test]
    fn expiring_says_which_hosts_were_forgotten() {
        let now = Instant::now();
        let mut d = Directory::new(A);
        d.apply(ann(B, 1, &[], vec![]), now);
        assert_eq!(
            d.expire(now + Duration::from_secs(100), Duration::from_secs(95)),
            vec![B]
        );
        assert!(
            d.expire(now + Duration::from_secs(100), Duration::from_secs(95))
                .is_empty()
        );
    }

    #[test]
    fn a_host_started_again_is_heard_past_what_it_announced_before() {
        let now = Instant::now();
        let mut other = Directory::new(B);
        let mut first = Directory::new(A).starting_at(100);
        for _ in 0..5 {
            other.apply(first.mine(vec![], vec![]), now);
        }
        let mut again = Directory::new(A).starting_at(200);
        let a = again.mine(vec![entry(A, "ramen", 1, 1)], vec![]);
        other.apply(a, now);
        assert_eq!(other.find("ramen").len(), 1);
    }

    #[test]
    fn entries_are_every_hosts_with_this_ones_from_the_last_mine() {
        let (mut d, now) = dir();
        d.apply(ann(A, 1, &[], vec![entry(A, "alpha", 1, 1)]), now);
        d.mine(vec![entry(B, "bravo", 1, 2)], vec![]);
        d.mine(vec![entry(B, "charlie", 1, 2)], vec![]);
        let names: Vec<_> = d.entries().into_iter().map(|e| e.name).collect();
        assert_eq!(names, vec!["alpha", "charlie"]);
        assert_eq!(d.find("charlie")[0].host, B);
        assert_eq!(d.find("bravo"), vec![]);
    }

    #[test]
    fn a_dish_is_chosen_by_the_seed() {
        let (d, _) = dir();
        assert_eq!(d.dish(0), DISHES[0]);
        assert_eq!(d.dish(3), DISHES[3]);
        assert_eq!(d.dish(DISHES.len() as u64 + 3), DISHES[3]);
    }

    #[test]
    fn a_dish_taken_on_any_host_is_skipped_for_the_next() {
        let (mut d, now) = dir();
        d.apply(ann(A, 1, &[], vec![entry(A, DISHES[3], 1, 1)]), now);
        d.mine(vec![entry(B, DISHES[4], 1, 2)], vec![]);
        assert_eq!(d.dish(3), DISHES[5]);
    }

    #[test]
    fn the_dishes_wrap_around_the_end() {
        let (mut d, now) = dir();
        let last = DISHES.len() - 1;
        d.apply(ann(A, 1, &[], vec![entry(A, DISHES[last], 1, 1)]), now);
        assert_eq!(d.dish(last as u64), DISHES[0]);
    }

    #[test]
    fn when_every_dish_is_taken_the_seeds_dish_is_numbered() {
        let (mut d, now) = dir();
        let all = DISHES
            .iter()
            .enumerate()
            .map(|(i, n)| entry(A, n, 1, i as u8))
            .collect();
        d.apply(ann(A, 1, &[], all), now);
        assert_eq!(d.dish(2), format!("{}-2", DISHES[2]));
    }

    fn graph(edges: &[(Key, Key, u32)]) -> (Directory, Instant) {
        let (mut d, now) = dir();
        let mut hosts: BTreeMap<Key, Vec<(Key, u32)>> = BTreeMap::new();
        for &(x, y, ms) in edges {
            hosts.entry(x).or_default().push((y, ms));
            hosts.entry(y).or_default().push((x, ms));
        }
        for (h, n) in hosts {
            if h == B {
                d.mine(vec![], n);
            } else {
                d.apply(ann(h, 1, &n, vec![]), now);
            }
        }
        (d, now)
    }

    #[test]
    fn a_route_to_oneself_is_empty() {
        let (d, _) = graph(&[]);
        assert_eq!(d.route(&A, &A), Some(vec![]));
    }

    #[test]
    fn a_neighbor_is_one_hop() {
        let (d, _) = graph(&[(B, A, 5)]);
        assert_eq!(d.route(&B, &A), Some(vec![A]));
        assert_eq!(d.route(&A, &B), Some(vec![B]));
    }

    #[test]
    fn a_route_lists_every_host_after_the_start_up_to_the_end() {
        let (d, _) = graph(&[(B, A, 5), (A, C, 5), (C, D, 5)]);
        assert_eq!(d.route(&B, &D), Some(vec![A, C, D]));
    }

    #[test]
    fn fewer_hops_beat_a_lower_round_trip() {
        let (d, _) = graph(&[(B, A, 1), (A, C, 1), (C, D, 1), (B, D, 500)]);
        assert_eq!(d.route(&B, &D), Some(vec![D]));
    }

    #[test]
    fn of_equal_hops_the_lower_sum_of_round_trips_wins() {
        let (d, _) = graph(&[(B, A, 10), (A, D, 10), (B, C, 3), (C, D, 4)]);
        assert_eq!(d.route(&B, &D), Some(vec![C, D]));
    }

    #[test]
    fn a_tie_in_hops_and_round_trips_goes_to_the_lower_host_key() {
        let (d, _) = graph(&[(B, C, 5), (C, D, 5), (B, A, 5), (A, D, 5)]);
        assert_eq!(d.route(&B, &D), Some(vec![A, D]));
    }

    #[test]
    fn an_edge_only_one_end_announces_is_not_used() {
        let (mut d, now) = dir();
        d.mine(vec![], vec![(A, 1)]);
        d.apply(ann(A, 1, &[], vec![]), now);
        assert_eq!(d.route(&B, &A), None);
        d.apply(ann(A, 2, &[(B, 1)], vec![]), now);
        assert_eq!(d.route(&B, &A), Some(vec![A]));

        d.apply(ann(C, 1, &[(A, 1)], vec![]), now);
        assert_eq!(d.route(&B, &C), None);
    }

    #[test]
    fn a_route_starts_from_what_this_host_last_passed_to_mine() {
        let (mut d, _) = graph(&[(B, A, 1)]);
        d.mine(vec![], vec![]);
        assert_eq!(d.route(&B, &A), None);
        assert_eq!(d.neighbors_of(&B), vec![]);
        assert_eq!(d.neighbors_of(&A), vec![(B, 1)]);
    }

    #[test]
    fn a_host_nobody_connects_has_no_route() {
        let (d, _) = graph(&[(B, A, 1), (C, D, 1)]);
        assert_eq!(d.route(&B, &D), None);
        assert_eq!(d.route(&B, &[9; 32]), None);
    }

    #[test]
    fn a_route_has_at_most_eight_hops() {
        let key = |i: u8| [i + 10; 32];
        let chain = |n: u8| -> Vec<(Key, Key, u32)> {
            (0..n)
                .map(|i| (if i == 0 { B } else { key(i) }, key(i + 1), 1))
                .collect()
        };
        let (d, _) = graph(&chain(8));
        assert_eq!(d.route(&B, &key(8)).map(|r| r.len()), Some(8));
        let (d, _) = graph(&chain(9));
        assert_eq!(d.route(&B, &key(9)), None);
    }

    #[test]
    fn expiring_drops_the_hosts_sessions_and_edges() {
        let (mut d, now) = dir();
        d.apply(ann(A, 1, &[(B, 1)], vec![entry(A, "alpha", 1, 1)]), now);
        d.mine(vec![], vec![(A, 1)]);
        assert_eq!(d.route(&B, &A), Some(vec![A]));

        let secs = Duration::from_secs;
        d.expire(now + secs(29), secs(30));
        assert_eq!(d.find("alpha").len(), 1);
        d.expire(now + secs(30), secs(30));
        assert_eq!(d.entries(), vec![]);
        assert_eq!(d.route(&B, &A), None);
        assert_eq!(d.neighbors_of(&A), vec![]);
    }

    #[test]
    fn a_host_heard_again_is_not_expired() {
        let (mut d, now) = dir();
        let secs = Duration::from_secs;
        d.apply(ann(A, 1, &[], vec![entry(A, "alpha", 1, 1)]), now);
        d.apply(
            ann(A, 2, &[], vec![entry(A, "alpha", 1, 1)]),
            now + secs(20),
        );
        d.expire(now + secs(40), secs(30));
        assert_eq!(d.entries().len(), 1);
    }

    #[test]
    fn forgetting_drops_the_hosts_sessions_and_edges() {
        let (mut d, now) = dir();
        d.apply(ann(A, 1, &[(B, 1)], vec![entry(A, "alpha", 1, 1)]), now);
        d.mine(vec![], vec![(A, 1)]);
        d.forget(&A);
        assert_eq!(d.entries(), vec![]);
        assert_eq!(d.route(&B, &A), None);
    }

    #[test]
    fn an_announcement_survives_postcard() {
        let a = ann(A, 42, &[(B, 7), (C, 9)], vec![entry(A, "gumbo", 100, 1)]);
        let bytes = postcard::to_allocvec(&a).unwrap();
        assert_eq!(postcard::from_bytes::<Announcement>(&bytes).unwrap(), a);
    }
}
