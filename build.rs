//! `DELISH_DAEMON`: a hash of what delishd is built from, so that a release that leaves delishd as it was is known not
//! to need it restarted. The sources the client alone uses, the package's version and the lockfile's packages outside
//! delish's own dependencies are left out of it.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

/// the client's alone: delishd never uses them
const CLIENT: &[&str] = &[
    "src/bin/delish.rs",
    "src/cli.rs",
    "src/client.rs",
    "src/manage.rs",
    "src/menu.rs",
    "src/term.rs",
];

/// FNV-1a, 64 bits: the same on every toolchain, as std's hashers are not promised to be
struct Fnv(u64);

impl Fnv {
    fn write(&mut self, bytes: &[u8]) {
        for b in bytes {
            self.0 ^= u64::from(*b);
            self.0 = self.0.wrapping_mul(0x100_0000_01b3);
        }
    }

    /// text with its line ends as `\n`, whatever the checkout made of them, and a separator after it
    fn text(&mut self, s: &str) {
        self.write(s.replace("\r\n", "\n").as_bytes());
        self.write(&[0]);
    }
}

fn files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let p = e.path();
        if p.is_dir() {
            files(&p, out);
        } else {
            out.push(p);
        }
    }
}

/// the lockfile's packages: each one's text, by name and version
fn packages(lock: &str) -> BTreeMap<(String, String), String> {
    let mut out = BTreeMap::new();
    for block in lock.split("[[package]]").skip(1) {
        let field = |key: &str| {
            block
                .lines()
                .find_map(|l| l.strip_prefix(&format!("{key} = \"")))
                .and_then(|r| r.strip_suffix('"'))
                .map(String::from)
        };
        if let (Some(name), Some(version)) = (field("name"), field("version")) {
            out.insert((name, version), block.to_string());
        }
    }
    out
}

/// a package's dependencies as the lockfile names them: `name`, or `name version` where several versions are locked
fn dependencies(block: &str) -> Vec<(String, Option<String>)> {
    let Some(start) = block.find("dependencies = [") else {
        return Vec::new();
    };
    let list = &block[start..];
    let list = &list[..list.find(']').unwrap_or(list.len())];
    list.lines()
        .filter_map(|l| l.trim().strip_prefix('"'))
        .filter_map(|l| l.split('"').next())
        .map(|d| {
            let mut words = d.split(' ');
            let name = words.next().unwrap_or_default().to_string();
            (name, words.next().map(String::from))
        })
        .collect()
}

/// every package delish depends on, however deep, its own entry left out
fn closure(lock: &str) -> Vec<String> {
    let all = packages(lock);
    let find = |name: &str, version: Option<&str>| {
        all.iter()
            .find(|((n, v), _)| n == name && version.is_none_or(|w| w == v))
            .map(|(k, _)| k.clone())
    };
    let mut seen = BTreeSet::new();
    let mut todo = vec![find("delish", None).expect("Cargo.lock has no delish")];
    while let Some(k) = todo.pop() {
        for (name, version) in dependencies(&all[&k]) {
            let d = find(&name, version.as_deref()).unwrap_or_else(|| {
                panic!("Cargo.lock has no {name} {version:?}, which {} needs", k.0)
            });
            if seen.insert(d.clone()) {
                todo.push(d);
            }
        }
    }
    seen.into_iter().map(|k| all[&k].clone()).collect()
}

fn main() {
    let root = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let mut h = Fnv(0xcbf2_9ce4_8422_2325);

    let mut sources = Vec::new();
    files(&root.join("src"), &mut sources);
    let mut sources: Vec<(String, PathBuf)> = sources
        .into_iter()
        .filter_map(|p| {
            let rel = p
                .strip_prefix(&root)
                .ok()?
                .to_string_lossy()
                .replace('\\', "/");
            (!CLIENT.contains(&rel.as_str())).then_some((rel, p))
        })
        .collect();
    sources.sort();
    for (rel, p) in &sources {
        h.text(rel);
        h.text(&String::from_utf8_lossy(&fs::read(p).unwrap_or_default()));
    }

    // the manifest without the version, the package's or its workspace's, which a release bumps whatever it changes
    let manifest = fs::read_to_string(root.join("Cargo.toml")).unwrap_or_default();
    let mut in_package = false;
    for line in manifest.lines() {
        if line.starts_with('[') {
            in_package = matches!(line.trim(), "[package]" | "[workspace.package]");
        }
        if !(in_package && line.trim_start().starts_with("version")) {
            h.text(line);
        }
    }

    // the toolchain and its flags make another binary of the same sources
    for file in ["rust-toolchain.toml", ".cargo/config.toml"] {
        h.text(&fs::read_to_string(root.join(file)).unwrap_or_default());
    }
    let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".into());
    let rustc = std::process::Command::new(&rustc)
        .arg("-vV")
        .output()
        .unwrap_or_else(|e| panic!("{rustc} -vV: {e}"));
    h.text(&String::from_utf8_lossy(&rustc.stdout));
    for var in ["TARGET", "PROFILE", "CARGO_ENCODED_RUSTFLAGS"] {
        h.text(&std::env::var(var).unwrap_or_default());
    }

    let lock =
        fs::read_to_string(root.join("Cargo.lock")).expect("delishd's build id needs Cargo.lock");
    for package in closure(&lock) {
        h.text(&package);
    }

    println!("cargo:rustc-env=DELISH_DAEMON={:016x}", h.0);
    println!("cargo:rerun-if-changed=src");
    println!("cargo:rerun-if-changed=Cargo.toml");
    println!("cargo:rerun-if-changed=Cargo.lock");
    println!("cargo:rerun-if-changed=rust-toolchain.toml");
    println!("cargo:rerun-if-changed=.cargo/config.toml");
    println!("cargo:rerun-if-env-changed=RUSTC");
    println!("cargo:rerun-if-env-changed=CARGO_ENCODED_RUSTFLAGS");
}
