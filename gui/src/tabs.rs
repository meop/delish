//! Which tab each group of a layout showed, kept on this machine so a layout opened again shows what it showed: which
//! tab is shown is each window's own, never the owner's. The layouts used last are kept, the others let go.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use delish::layout::{Lid, NodeId};

use crate::log::log;

/// a group's id, and the tab it showed with its place among the group's tabs
pub type Shown = HashMap<NodeId, (NodeId, usize)>;

const LAYOUTS_KEPT: usize = 64;

fn path() -> PathBuf {
    delish::sock::dir().join("gui-tabs.toml")
}

fn key(lid: &Lid) -> String {
    lid.iter().map(|b| format!("{b:02x}")).collect()
}

/// what the layout's groups showed when it was last open here
pub fn kept(lid: &Lid) -> Shown {
    read(&path())
        .remove(&key(lid))
        .map(|(_, s)| s)
        .unwrap_or_default()
}

/// what the layout's groups show, kept
pub fn keep(lid: &Lid, shown: &Shown) {
    let p = path();
    let mut all = read(&p);
    let at = all.values().map(|(at, _)| *at).max().unwrap_or(0) + 1;
    all.insert(key(lid), (at, shown.clone()));
    let kept = std::fs::create_dir_all(delish::sock::dir()).and_then(|_| write(&p, all));
    if let Err(e) = kept {
        log(&format!("which tabs are shown is not kept: {e}"));
    }
}

/// a layout closed, its tabs let go
pub fn forget(lid: &Lid) {
    let p = path();
    let mut all = read(&p);
    if all.remove(&key(lid)).is_some()
        && let Err(e) = write(&p, all)
    {
        log(&format!("a closed layout's tabs are not let go: {e}"));
    }
}

/// each layout by its key: when it was kept, as a count, and its groups
fn read(p: &Path) -> HashMap<String, (i64, Shown)> {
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
            let v = v.as_table()?;
            let at = v.get("at")?.as_integer()?;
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
            Some((k, (at, shown)))
        })
        .collect()
}

/// the layouts kept last, written
fn write(p: &Path, all: HashMap<String, (i64, Shown)>) -> std::io::Result<()> {
    let mut all: Vec<_> = all.into_iter().collect();
    all.sort_by_key(|(_, (at, _))| std::cmp::Reverse(*at));
    all.truncate(LAYOUTS_KEPT);
    let mut table = toml::Table::new();
    for (k, (at, shown)) in all {
        let mut t = toml::Table::new();
        t.insert("at".into(), at.into());
        for (g, (tab, i)) in shown {
            t.insert(format!("g{g}"), vec![i64::from(tab), i as i64].into());
        }
        table.insert(k, t.into());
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
    fn the_tabs_kept_come_back_and_only_the_layouts_used_last_stay() {
        let dir = std::env::temp_dir().join(format!("delish-tabs-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("gui-tabs.toml");
        let shown: Shown = [(3, (7, 1)), (9, (12, 0))].into();
        let all: HashMap<_, _> = (0..LAYOUTS_KEPT as i64 + 2)
            .map(|i| (format!("l{i}"), (i, shown.clone())))
            .collect();
        write(&p, all).unwrap();
        let back = read(&p);
        assert_eq!(back.len(), LAYOUTS_KEPT);
        assert!(
            !back.contains_key("l0") && !back.contains_key("l1"),
            "the oldest let go"
        );
        assert_eq!(back["l5"].1, shown);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
