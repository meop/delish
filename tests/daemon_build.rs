//! build.rs leaves the client's sources out of delishd's build id: none of delishd's own code may use them, or a change
//! to one would change delishd without changing its id.

use std::fs;
use std::path::Path;

fn client_files() -> Vec<String> {
    let build = fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("build.rs")).unwrap();
    let list = &build[build.find("const CLIENT").unwrap()..];
    let list = &list[..list.find("];").unwrap()];
    list.lines()
        .filter_map(|l| l.trim().strip_prefix('"'))
        .filter_map(|l| l.split('"').next())
        .map(String::from)
        .collect()
}

/// whether `code` names module `m` by a path from the crate, from its parent, or in a `use crate::{..}` group
fn uses(code: &str, m: &str) -> bool {
    let word = |s: &str| {
        s.split(|c: char| !(c.is_alphanumeric() || c == '_'))
            .any(|w| w == m)
    };
    let paths = ["crate::", "delish::", "super::"].iter().any(|p| {
        code.match_indices(&format!("{p}{m}")).any(|(i, _)| {
            !code[i + p.len() + m.len()..].starts_with(|c: char| c.is_alphanumeric() || c == '_')
        })
    });
    let groups = ["crate::{", "delish::{"].iter().any(|p| {
        code.match_indices(p).any(|(i, _)| {
            let rest = &code[i + p.len()..];
            word(&rest[..rest.find("};").unwrap_or(rest.len())])
        })
    });
    paths || groups
}

#[test]
fn the_guard_sees_each_way_of_naming_a_module() {
    assert!(uses("use crate::term::size;", "term"));
    assert!(uses("use crate::{msg, term};", "term"));
    assert!(uses(
        "use crate::{\n    msg,\n    term::{self},\n};",
        "term"
    ));
    assert!(uses("super::term::size()", "term"));
    assert!(uses("use delish::term as t;", "term"));
    assert!(!uses("use crate::terminal::x;", "term"));
    assert!(!uses("alacritty_terminal::term::Term", "term"));
    assert!(!uses("use crate::{msg, keys};", "term"));
}

#[test]
fn delishds_code_uses_none_of_the_clients_sources() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let client = client_files();
    assert!(client.iter().any(|f| f == "src/client.rs"), "{client:?}");
    let modules: Vec<String> = client
        .iter()
        .filter_map(|f| f.strip_prefix("src/")?.strip_suffix(".rs"))
        .filter(|m| !m.contains('/'))
        .map(String::from)
        .collect();
    let mut todo = vec![root.join("src")];
    while let Some(dir) = todo.pop() {
        for e in fs::read_dir(&dir).unwrap().flatten() {
            let p = e.path();
            if p.is_dir() {
                todo.push(p);
                continue;
            }
            let rel = p
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            if client.contains(&rel) || rel == "src/lib.rs" {
                continue;
            }
            let text = fs::read_to_string(&p).unwrap().replace("\r\n", "\n");
            // a file's tests are not built into delishd
            let code = text.split("#[cfg(test)]\nmod tests").next().unwrap();
            for m in &modules {
                assert!(
                    !uses(code, m),
                    "{rel} uses {m}, which build.rs leaves out of delishd's id"
                );
            }
        }
    }
}
