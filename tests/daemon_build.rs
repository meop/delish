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
            let text = fs::read_to_string(&p).unwrap();
            // a file's tests are not built into delishd
            let code = text.split("#[cfg(test)]").next().unwrap();
            for m in &modules {
                for used in [
                    format!("crate::{m}::"),
                    format!("crate::{m};"),
                    format!("delish::{m}::"),
                ] {
                    assert!(
                        !code.contains(&used),
                        "{rel} uses {used}, which build.rs leaves out of delishd's id"
                    );
                }
            }
        }
    }
}
