//! Which tab each group of a layout showed, kept on this machine so a layout opened again shows what it showed: which
//! tab is shown is each window's own, never the owner's. Nothing here grows for good: a layout's entry holds only the
//! groups it had when kept, and at each write a layout is let go once its host is listed without it, or is neither
//! listed nor one of this machine's hosts any more.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use delish::layout::{Lid, NodeId};
use delish::msg::Key;

use crate::log::log;

/// a group's id, and the tab it showed with its place among the group's tabs
pub type Shown = HashMap<NodeId, (NodeId, usize)>;

/// what the listing says: the hosts whose layouts it holds, none or some, and those layouts, as of when it was asked
/// for
#[derive(Default)]
pub struct Listed {
    pub asked: u64,
    pub hosts: HashSet<Key>,
    pub layouts: HashSet<Lid>,
}

/// a layout's entry: when it was kept, its host, and its groups
struct Kept {
    at: u64,
    host: Key,
    shown: Shown,
}

fn path() -> PathBuf {
    delish::sock::dir().join("gui-tabs.toml")
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex<const N: usize>(s: &str) -> Option<[u8; N]> {
    let mut out = [0; N];
    if s.len() != N * 2 {
        return None;
    }
    for (i, b) in out.iter_mut().enumerate() {
        *b = u8::from_str_radix(s.get(i * 2..i * 2 + 2)?, 16).ok()?;
    }
    Some(out)
}

/// what the layout's groups showed when it was last let go here
pub fn kept(lid: &Lid) -> Shown {
    read(&path())
        .remove(lid)
        .map(|k| k.shown)
        .unwrap_or_default()
}

/// what the layout's groups show, kept, and what the listing and the hosts rule out let go
pub fn keep(lid: &Lid, host: Key, shown: &Shown, listed: &Listed) {
    let p = path();
    let mut all = read(&p);
    let k = Kept {
        at: now(),
        host,
        shown: shown.clone(),
    };
    all.insert(*lid, k);
    if let Err(e) = write(&p, tidy(all, listed, hosts().as_ref())) {
        log(&format!("which tabs are shown is not kept: {e}"));
    }
}

/// a layout closed, its tabs let go
pub fn forget(lid: &Lid, listed: &Listed) {
    let p = path();
    let mut all = read(&p);
    let had = all.remove(lid).is_some();
    if had && let Err(e) = write(&p, tidy(all, listed, hosts().as_ref())) {
        log(&format!("a closed layout's tabs are not let go: {e}"));
    }
}

/// milliseconds since the epoch: a clock stepped back only keeps a closed layout's entry till a later listing
pub fn now() -> u64 {
    let since = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    since.map_or(0, |d| d.as_millis() as u64)
}

/// how long a layout kept may be missing from a listing before it is taken as closed: a layout new on another host
/// reaches the listing with that host's next announcement
const LISTED_WITHIN: u64 = 120_000;

/// this machine and its hosts, from its hosts file, none when it is missing, unless it cannot be read
fn hosts() -> Option<HashSet<Key>> {
    let file = match delish::keys::read_hosts() {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        got => got.ok()?,
    };
    let hosts = file.into_iter().map(|h| h.key);
    Some(hosts.chain(delish::keys::public().ok()).collect())
}

/// every layout let go whose host is listed without it (closed, or gone with its host's restart) by a listing asked
/// for well after it was kept, or whose host is neither listed nor one of `hosts` (taken from them). A host of `hosts`
/// not listed is out of reach, and with no `hosts` to go by every host not listed is: their layouts stay
fn tidy(
    mut all: HashMap<Lid, Kept>,
    listed: &Listed,
    hosts: Option<&HashSet<Key>>,
) -> HashMap<Lid, Kept> {
    all.retain(|lid, k| match listed.hosts.contains(&k.host) {
        true => listed.layouts.contains(lid) || k.at + LISTED_WITHIN >= listed.asked,
        false => hosts.is_none_or(|h| h.contains(&k.host)),
    });
    all
}

fn read(p: &Path) -> HashMap<Lid, Kept> {
    let Ok(t) = std::fs::read_to_string(p) else {
        return HashMap::new();
    };
    let Ok(table) = t.parse::<toml::Table>() else {
        return HashMap::new();
    };
    let num = |v: &toml::Value| v.as_integer().and_then(|n| u32::try_from(n).ok());
    table
        .into_iter()
        .filter_map(|(k, v)| {
            let lid = unhex(&k)?;
            let v = v.as_table()?;
            let at = v.get("at")?.as_integer()? as u64;
            let host = unhex(v.get("host")?.as_str()?)?;
            let shown = v
                .iter()
                .filter_map(|(g, t)| {
                    let g = g.strip_prefix('g')?.parse().ok()?;
                    let [tab, i] = t.as_array()?.as_slice() else {
                        return None;
                    };
                    Some((g, (num(tab)?, num(i)? as usize)))
                })
                .collect();
            Some((lid, Kept { at, host, shown }))
        })
        .collect()
}

fn write(p: &Path, all: HashMap<Lid, Kept>) -> std::io::Result<()> {
    let mut table = toml::Table::new();
    for (lid, k) in all {
        let mut t = toml::Table::new();
        t.insert("at".into(), (k.at as i64).into());
        t.insert("host".into(), hex(&k.host).into());
        for (g, (tab, i)) in k.shown {
            t.insert(format!("g{g}"), vec![i64::from(tab), i as i64].into());
        }
        table.insert(hex(&lid), t.into());
    }
    if let Some(dir) = p.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = p.with_extension("toml.new");
    std::fs::write(
        &tmp,
        toml::to_string(&table).expect("a table always serializes"),
    )?;
    std::fs::rename(&tmp, p)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tabs_kept_come_back() {
        let dir = std::env::temp_dir().join(format!("delish-tabs-{}", std::process::id()));
        let p = dir.join("gui-tabs.toml");
        let shown: Shown = [(3, (7, 1)), (9, (12, 0))].into();
        let k = Kept {
            at: 9,
            host: [1; 32],
            shown: shown.clone(),
        };
        write(&p, [([5; 16], k)].into()).unwrap();
        let back = read(&p);
        assert_eq!(back[&[5; 16]].shown, shown);
        assert_eq!((back[&[5; 16]].at, back[&[5; 16]].host), (9, [1; 32]));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_layout_is_let_go_once_its_host_lists_it_no_more_or_is_no_host_and_kept_while_its_host_is_out_of_reach()
     {
        let asked = 1_000_000;
        let kept = |host: u8| Kept {
            at: asked - LISTED_WITHIN - 1,
            host: [host; 32],
            shown: Shown::new(),
        };
        let all = || -> HashMap<Lid, Kept> {
            [
                ([1; 16], kept(1)),
                ([2; 16], kept(1)),
                ([3; 16], kept(2)),
                ([4; 16], kept(3)),
                (
                    [5; 16],
                    Kept {
                        at: asked - LISTED_WITHIN,
                        ..kept(1)
                    },
                ),
            ]
            .into()
        };
        let listed = Listed {
            asked,
            hosts: [[1; 32]].into(),
            layouts: [[1; 16]].into(),
        };
        let left = |hosts: Option<&HashSet<Key>>| {
            let mut left: Vec<_> = tidy(all(), &listed, hosts).into_keys().collect();
            left.sort();
            left
        };
        assert_eq!(
            left(Some(&[[1; 32], [2; 32]].into())),
            [[1; 16], [3; 16], [5; 16]],
            "2 closed on a host listed, 4 on a host taken from the hosts, 5 too new to be listed yet"
        );
        assert_eq!(
            left(None),
            [[1; 16], [3; 16], [4; 16], [5; 16]],
            "with no hosts file to go by, a host not listed may only be out of reach"
        );
    }
}
