//! Every host's sessions and neighbors, as announced over gossip; the names they hold; the shortest route between two
//! hosts. Pure: time is passed in, nothing is sent.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, BinaryHeap};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::msg::{Entry, Key, LayoutEntry, Sid};
use crate::names::DISHES;

/// the most hops a route may have
const MAX_HOPS: usize = 8;

/// what a host says of itself: its neighbors with their round trips in ms, its sessions, and the names it is claiming
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Announcement {
    pub origin: Key,
    pub seq: u64,
    pub neighbors: Vec<(Key, u32)>,
    pub sessions: Vec<Entry>,
    pub claims: Vec<Claim>,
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

/// a name a host is about to give a session
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Claim {
    pub name: String,
    pub sid: Sid,
    /// unix seconds
    pub started: u64,
}

/// what this host must do about a name another host holds and wins
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Effect {
    /// the session `sid` is now called `to`
    Rename { sid: Sid, from: String, to: String },
    /// the claim for `name` is dropped: `to` has it
    ClaimLost { sid: Sid, name: String, to: Key },
}

#[derive(Debug)]
struct Remote {
    seq: u64,
    neighbors: Vec<(Key, u32)>,
    sessions: Vec<Entry>,
    claims: Vec<Claim>,
    layouts: Vec<LayoutEntry>,
    heard: Instant,
}

#[derive(Debug)]
pub struct Directory {
    me: Key,
    seq: u64,
    sessions: Vec<Entry>,
    neighbors: Vec<(Key, u32)>,
    pending: Vec<Claim>,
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
            pending: Vec::new(),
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
    pub fn apply(&mut self, a: Announcement, now: Instant) -> Vec<Effect> {
        if a.origin == self.me || self.remotes.get(&a.origin).is_some_and(|r| r.seq >= a.seq) {
            return Vec::new();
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
                claims: a.claims,
                layouts,
                heard: now,
            },
        );
        self.settle_clashes()
    }

    /// this host's next announcement, from its sessions and neighbors as they are now. A session that loses a name is
    /// renamed in it already, and the effect says so
    pub fn mine(
        &mut self,
        sessions: Vec<Entry>,
        neighbors: Vec<(Key, u32)>,
        _now: Instant,
    ) -> (Announcement, Vec<Effect>) {
        self.seq += 1;
        self.sessions = sessions;
        self.neighbors = neighbors;
        let effects = self.settle_clashes();
        let a = Announcement {
            origin: self.me,
            seq: self.seq,
            neighbors: self.neighbors.clone(),
            sessions: self.sessions.clone(),
            claims: self.pending.clone(),
            layouts: self.layouts.clone(),
            events: Vec::new(),
        };
        (a, effects)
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

    /// the host that holds `name`, as a session or a claim, other than by this host's own pending claim
    pub fn taken(&self, name: &str) -> Option<Key> {
        self.holders(name, false)
            .into_iter()
            .min()
            .map(|(_, host)| host)
    }

    /// claim `name` for the session `sid`, or the host that holds it
    pub fn claim(&mut self, name: &str, sid: Sid, started: u64, _now: Instant) -> Result<(), Key> {
        if let Some(host) = self.taken(name) {
            return Err(host);
        }
        if self.pending.iter().any(|c| c.name == name && c.sid != sid) {
            return Err(self.me);
        }
        self.pending.retain(|c| c.sid != sid);
        self.pending.push(Claim {
            name: name.to_string(),
            sid,
            started,
        });
        Ok(())
    }

    /// the claim for `sid` became a session
    pub fn settle(&mut self, sid: &Sid) {
        self.pending.retain(|c| &c.sid != sid);
    }

    /// `base` if nobody holds it, else `base-2`, `base-3`, ...
    pub fn free_name(&self, base: &str) -> String {
        let free = |n: &str| self.holders(n, true).is_empty();
        if free(base) {
            return base.to_string();
        }
        (2u64..)
            .map(|i| {
                let suffix = format!("-{i}");
                // a name is at most 32 characters, all ascii, so the base is cut to leave room for the number
                let keep = base.len().min(32usize.saturating_sub(suffix.len()));
                format!("{}{suffix}", &base[..keep])
            })
            .find(|n| free(n))
            .expect("fewer names than numbers")
    }

    /// a dish nobody holds, the first from `seed` onward; when every dish is held, a numbered one
    pub fn dish(&self, seed: u64) -> String {
        let start = (seed % DISHES.len() as u64) as usize;
        DISHES
            .iter()
            .cycle()
            .skip(start)
            .take(DISHES.len())
            .find(|d| self.holders(d, true).is_empty())
            .map(|d| d.to_string())
            .unwrap_or_else(|| self.free_name(DISHES[start]))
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

    /// every (started, host) holding `name`: this host's sessions, other hosts' sessions and claims, and with
    /// `pending` this host's own pending claims
    fn holders(&self, name: &str, pending: bool) -> Vec<(u64, Key)> {
        let mut held = self.rivals(name);
        held.extend(
            self.sessions
                .iter()
                .filter(|e| e.name == name)
                .map(|e| (e.started, self.me)),
        );
        if pending {
            held.extend(
                self.pending
                    .iter()
                    .filter(|c| c.name == name)
                    .map(|c| (c.started, self.me)),
            );
        }
        held
    }

    /// every (started, host) on other hosts holding `name`
    fn rivals(&self, name: &str) -> Vec<(u64, Key)> {
        let mut held = Vec::new();
        for (host, r) in &self.remotes {
            let sessions = r
                .sessions
                .iter()
                .filter(|e| e.name == name)
                .map(|e| e.started);
            let claims = r
                .claims
                .iter()
                .filter(|c| c.name == name)
                .map(|c| c.started);
            held.extend(sessions.chain(claims).map(|started| (started, *host)));
        }
        held
    }

    /// the earlier `started`, then the lower host key, wins a name: what this host's sessions and pending claims lose
    /// to another host is renamed or dropped
    fn settle_clashes(&mut self) -> Vec<Effect> {
        let mut effects = Vec::new();
        for i in 0..self.sessions.len() {
            let (name, ours) = (
                self.sessions[i].name.clone(),
                (self.sessions[i].started, self.me),
            );
            if self
                .rivals(&name)
                .into_iter()
                .min()
                .is_some_and(|w| w < ours)
            {
                let to = self.free_name(&name);
                self.sessions[i].name.clone_from(&to);
                effects.push(Effect::Rename {
                    sid: self.sessions[i].sid,
                    from: name,
                    to,
                });
            }
        }
        let pending = std::mem::take(&mut self.pending);
        for c in pending {
            let ours = (c.started, self.me);
            let settled = self.sessions.iter().any(|e| e.sid == c.sid);
            match self.rivals(&c.name).into_iter().min() {
                Some((started, to)) if !settled && (started, to) < ours => {
                    effects.push(Effect::ClaimLost {
                        sid: c.sid,
                        name: c.name,
                        to,
                    });
                }
                _ => self.pending.push(c),
            }
        }
        effects
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
            claims: Vec::new(),
            layouts: Vec::new(),
            events: Vec::new(),
        }
    }

    fn claim(name: &str, n: u8, started: u64) -> Claim {
        Claim {
            name: name.into(),
            sid: sid(n),
            started,
        }
    }

    /// a directory for host B, with the time
    fn dir() -> (Directory, Instant) {
        (Directory::new(B), Instant::now())
    }

    #[test]
    fn the_session_started_first_keeps_the_name() {
        let (mut d, now) = dir();
        d.mine(vec![entry(B, "gumbo", 100, 1)], vec![], now);
        let fx = d.apply(ann(A, 1, &[], vec![entry(A, "gumbo", 200, 2)]), now);
        assert_eq!(fx, vec![]);
        assert_eq!(d.find("gumbo").len(), 2);

        let (mut d, now) = dir();
        d.mine(vec![entry(B, "gumbo", 300, 1)], vec![], now);
        let fx = d.apply(ann(A, 1, &[], vec![entry(A, "gumbo", 200, 2)]), now);
        assert_eq!(
            fx,
            vec![Effect::Rename {
                sid: sid(1),
                from: "gumbo".into(),
                to: "gumbo-2".into()
            }]
        );
    }

    #[test]
    fn the_lower_host_key_wins_a_tie_on_start_time() {
        let (mut d, now) = dir();
        d.mine(vec![entry(B, "gumbo", 100, 1)], vec![], now);
        let fx = d.apply(ann(A, 1, &[], vec![entry(A, "gumbo", 100, 2)]), now);
        assert_eq!(fx.len(), 1);

        let (mut d, now) = dir();
        d.mine(vec![entry(B, "gumbo", 100, 1)], vec![], now);
        let fx = d.apply(ann(C, 1, &[], vec![entry(C, "gumbo", 100, 2)]), now);
        assert_eq!(fx, vec![]);
    }

    #[test]
    fn a_clash_found_when_this_host_announces_renames_too() {
        let (mut d, now) = dir();
        d.apply(ann(A, 1, &[], vec![entry(A, "gumbo", 100, 2)]), now);
        let (a, fx) = d.mine(vec![entry(B, "gumbo", 200, 1)], vec![], now);
        assert_eq!(
            fx,
            vec![Effect::Rename {
                sid: sid(1),
                from: "gumbo".into(),
                to: "gumbo-2".into()
            }]
        );
        assert_eq!(a.sessions[0].name, "gumbo-2");
    }

    #[test]
    fn the_new_name_skips_names_every_host_holds() {
        let (mut d, now) = dir();
        d.apply(
            ann(
                A,
                1,
                &[],
                vec![
                    entry(A, "gumbo", 100, 2),
                    entry(A, "gumbo-2", 100, 3),
                    entry(A, "gumbo-3", 100, 4),
                ],
            ),
            now,
        );
        d.apply(ann(C, 1, &[], vec![entry(C, "gumbo-4", 100, 5)]), now);
        let (_, fx) = d.mine(vec![entry(B, "gumbo", 200, 1)], vec![], now);
        assert_eq!(
            fx,
            vec![Effect::Rename {
                sid: sid(1),
                from: "gumbo".into(),
                to: "gumbo-5".into()
            }]
        );
    }

    #[test]
    fn a_rename_is_told_once() {
        let (mut d, now) = dir();
        d.mine(vec![entry(B, "gumbo", 200, 1)], vec![], now);
        let a = ann(A, 1, &[], vec![entry(A, "gumbo", 100, 2)]);
        assert_eq!(d.apply(a.clone(), now).len(), 1);
        let mut again = a;
        again.seq = 2;
        assert_eq!(d.apply(again, now), vec![]);
    }

    #[test]
    fn a_pending_claim_that_loses_to_a_session_is_lost() {
        let (mut d, now) = dir();
        d.claim("gumbo", sid(1), 200, now).unwrap();
        let fx = d.apply(ann(A, 1, &[], vec![entry(A, "gumbo", 100, 2)]), now);
        assert_eq!(
            fx,
            vec![Effect::ClaimLost {
                sid: sid(1),
                name: "gumbo".into(),
                to: A
            }]
        );
        assert_eq!(d.mine(vec![], vec![], now).0.claims, vec![]);
    }

    #[test]
    fn a_pending_claim_that_loses_to_another_claim_is_lost() {
        let (mut d, now) = dir();
        d.claim("gumbo", sid(1), 200, now).unwrap();
        let mut a = ann(A, 1, &[], vec![]);
        a.claims = vec![claim("gumbo", 2, 100)];
        assert_eq!(d.apply(a, now).len(), 1);
    }

    #[test]
    fn a_pending_claim_that_wins_has_no_effect_and_stays() {
        let (mut d, now) = dir();
        d.claim("gumbo", sid(1), 100, now).unwrap();
        let fx = d.apply(ann(A, 1, &[], vec![entry(A, "gumbo", 200, 2)]), now);
        assert_eq!(fx, vec![]);
        assert_eq!(
            d.mine(vec![], vec![], now).0.claims,
            vec![claim("gumbo", 1, 100)]
        );
    }

    #[test]
    fn a_session_that_loses_to_a_claim_is_renamed() {
        let (mut d, now) = dir();
        d.mine(vec![entry(B, "gumbo", 200, 1)], vec![], now);
        let mut a = ann(A, 1, &[], vec![]);
        a.claims = vec![claim("gumbo", 2, 100)];
        assert_eq!(d.apply(a, now).len(), 1);
    }

    #[test]
    fn a_claim_that_became_a_session_is_not_lost_twice() {
        let (mut d, now) = dir();
        d.claim("gumbo", sid(1), 200, now).unwrap();
        let (_, fx) = d.mine(vec![entry(B, "gumbo", 200, 1)], vec![], now);
        assert_eq!(fx, vec![]);
        let fx = d.apply(ann(A, 1, &[], vec![entry(A, "gumbo", 100, 2)]), now);
        assert_eq!(fx.len(), 1);
        assert!(matches!(fx[0], Effect::Rename { .. }));
    }

    #[test]
    fn two_sessions_on_one_host_with_one_name_are_not_a_clash() {
        let (mut d, now) = dir();
        let fx = d.apply(
            ann(A, 1, &[], vec![entry(A, "x", 1, 1), entry(A, "x", 2, 2)]),
            now,
        );
        assert_eq!(fx, vec![]);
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
    fn mine_numbers_its_announcements_and_carries_pending_claims() {
        let (mut d, now) = dir();
        d.claim("gumbo", sid(1), 100, now).unwrap();
        let (a, fx) = d.mine(vec![entry(B, "ramen", 50, 2)], vec![(A, 7)], now);
        assert_eq!(fx, vec![]);
        assert_eq!(a.origin, B);
        assert_eq!(a.seq, 1);
        assert_eq!(a.neighbors, vec![(A, 7)]);
        assert_eq!(a.sessions, vec![entry(B, "ramen", 50, 2)]);
        assert_eq!(a.claims, vec![claim("gumbo", 1, 100)]);
        assert_eq!(d.mine(vec![], vec![], now).0.seq, 2);
    }

    #[test]
    fn a_name_this_host_is_claiming_cannot_be_claimed_again_here() {
        let now = Instant::now();
        let mut d = Directory::new(A);
        assert!(d.claim("pho", sid(1), 1, now).is_ok());
        assert_eq!(d.claim("pho", sid(2), 1, now), Err(A));
        assert!(
            d.claim("pho", sid(1), 1, now).is_ok(),
            "the same claim again is not a clash"
        );
    }

    #[test]
    fn a_numbered_name_is_cut_to_fit_in_32_characters() {
        let now = Instant::now();
        let long = "abcdefghijklmnopqrstuvwxyz012345";
        let mut d = Directory::new(A);
        d.apply(ann(B, 1, &[], vec![entry(B, long, 1, 1)]), now);
        let next = d.free_name(long);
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
            other.apply(first.mine(vec![], vec![], now).0, now);
        }
        let mut again = Directory::new(A).starting_at(200);
        let a = again.mine(vec![entry(A, "ramen", 1, 1)], vec![], now).0;
        other.apply(a, now);
        assert_eq!(other.find("ramen").len(), 1);
    }

    #[test]
    fn a_settled_claim_is_no_longer_announced() {
        let (mut d, now) = dir();
        d.claim("gumbo", sid(1), 100, now).unwrap();
        d.settle(&sid(1));
        assert_eq!(d.mine(vec![], vec![], now).0.claims, vec![]);
    }

    #[test]
    fn entries_are_every_hosts_with_this_ones_from_the_last_mine() {
        let (mut d, now) = dir();
        d.apply(ann(A, 1, &[], vec![entry(A, "alpha", 1, 1)]), now);
        d.mine(vec![entry(B, "bravo", 1, 2)], vec![], now);
        d.mine(vec![entry(B, "charlie", 1, 2)], vec![], now);
        let names: Vec<_> = d.entries().into_iter().map(|e| e.name).collect();
        assert_eq!(names, vec!["alpha", "charlie"]);
        assert_eq!(d.find("charlie")[0].host, B);
        assert_eq!(d.find("bravo"), vec![]);
    }

    #[test]
    fn a_name_is_taken_by_a_session_or_a_claim_on_any_host() {
        let (mut d, now) = dir();
        let mut a = ann(A, 1, &[], vec![entry(A, "alpha", 1, 1)]);
        a.claims = vec![claim("bravo", 2, 1)];
        d.apply(a, now);
        d.mine(vec![entry(B, "charlie", 1, 3)], vec![], now);
        assert_eq!(d.taken("alpha"), Some(A));
        assert_eq!(d.taken("bravo"), Some(A));
        assert_eq!(d.taken("charlie"), Some(B));
        assert_eq!(d.taken("delta"), None);
    }

    #[test]
    fn this_hosts_own_pending_claim_does_not_take_a_name() {
        let (mut d, now) = dir();
        d.claim("gumbo", sid(1), 1, now).unwrap();
        assert_eq!(d.taken("gumbo"), None);
        assert_eq!(d.claim("gumbo", sid(1), 1, now), Ok(()));
    }

    #[test]
    fn a_claim_for_a_name_another_host_has_is_refused_with_that_host() {
        let (mut d, now) = dir();
        d.apply(ann(A, 1, &[], vec![entry(A, "gumbo", 1, 1)]), now);
        assert_eq!(d.claim("gumbo", sid(2), 5, now), Err(A));
        assert_eq!(d.mine(vec![], vec![], now).0.claims, vec![]);
    }

    #[test]
    fn a_claim_for_a_name_this_host_has_is_refused() {
        let (mut d, now) = dir();
        d.mine(vec![entry(B, "gumbo", 1, 1)], vec![], now);
        assert_eq!(d.claim("gumbo", sid(2), 5, now), Err(B));
    }

    #[test]
    fn the_host_with_the_winning_claim_is_the_one_named_when_several_hold_a_name() {
        let (mut d, now) = dir();
        d.apply(ann(C, 1, &[], vec![entry(C, "gumbo", 1, 1)]), now);
        d.apply(ann(A, 1, &[], vec![entry(A, "gumbo", 1, 2)]), now);
        assert_eq!(d.taken("gumbo"), Some(A));
    }

    #[test]
    fn a_free_name_is_the_base_and_a_taken_one_gets_the_next_number() {
        let (mut d, now) = dir();
        assert_eq!(d.free_name("gumbo"), "gumbo");
        d.apply(ann(A, 1, &[], vec![entry(A, "gumbo", 1, 1)]), now);
        assert_eq!(d.free_name("gumbo"), "gumbo-2");
        d.mine(vec![entry(B, "gumbo-2", 1, 2)], vec![], now);
        assert_eq!(d.free_name("gumbo"), "gumbo-3");
        d.claim("gumbo-3", sid(3), 1, now).unwrap();
        assert_eq!(d.free_name("gumbo"), "gumbo-4");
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
        d.mine(vec![entry(B, DISHES[4], 1, 2)], vec![], now);
        d.claim(DISHES[5], sid(3), 1, now).unwrap();
        assert_eq!(d.dish(3), DISHES[6]);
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
                d.mine(vec![], n, now);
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
        d.mine(vec![], vec![(A, 1)], now);
        d.apply(ann(A, 1, &[], vec![]), now);
        assert_eq!(d.route(&B, &A), None);
        d.apply(ann(A, 2, &[(B, 1)], vec![]), now);
        assert_eq!(d.route(&B, &A), Some(vec![A]));

        d.apply(ann(C, 1, &[(A, 1)], vec![]), now);
        assert_eq!(d.route(&B, &C), None);
    }

    #[test]
    fn a_route_starts_from_what_this_host_last_passed_to_mine() {
        let (mut d, now) = graph(&[(B, A, 1)]);
        d.mine(vec![], vec![], now);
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
    fn expiring_drops_the_hosts_sessions_claims_and_edges() {
        let (mut d, now) = dir();
        let mut a = ann(A, 1, &[(B, 1)], vec![entry(A, "alpha", 1, 1)]);
        a.claims = vec![claim("bravo", 2, 1)];
        d.apply(a, now);
        d.mine(vec![], vec![(A, 1)], now);
        assert_eq!(d.route(&B, &A), Some(vec![A]));

        let secs = Duration::from_secs;
        d.expire(now + secs(29), secs(30));
        assert_eq!(d.find("alpha").len(), 1);
        d.expire(now + secs(30), secs(30));
        assert_eq!(d.entries(), vec![]);
        assert_eq!(d.taken("bravo"), None);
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
    fn forgetting_drops_the_hosts_sessions_claims_and_edges() {
        let (mut d, now) = dir();
        let mut a = ann(A, 1, &[(B, 1)], vec![entry(A, "alpha", 1, 1)]);
        a.claims = vec![claim("bravo", 2, 1)];
        d.apply(a, now);
        d.mine(vec![], vec![(A, 1)], now);
        d.forget(&A);
        assert_eq!(d.entries(), vec![]);
        assert_eq!(d.taken("bravo"), None);
        assert_eq!(d.route(&B, &A), None);
    }

    #[test]
    fn an_announcement_survives_postcard() {
        let mut a = ann(A, 42, &[(B, 7), (C, 9)], vec![entry(A, "gumbo", 100, 1)]);
        a.claims = vec![claim("ramen", 2, 101)];
        let bytes = postcard::to_allocvec(&a).unwrap();
        assert_eq!(postcard::from_bytes::<Announcement>(&bytes).unwrap(), a);
    }
}
