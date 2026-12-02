//! `delish key`, `hosts`, `trust`, `forget`, `peers`, `authorize` and `revoke`: what is in `~/.delish`, kept by hand,
//! or by whatever distributes it.

use std::io;

use crate::keys::{self, Host, Key, Peer};

fn word(what: &str, s: &str) -> Result<String, String> {
    if s.is_empty() || s.chars().any(|c| c.is_whitespace() || c == '#') {
        Err(format!("{what} {s:?} cannot be empty or hold spaces or #"))
    } else {
        Ok(s.to_string())
    }
}

fn key(s: &str) -> Result<Key, String> {
    keys::parse(s)
        .ok_or_else(|| format!("{s:?} is not a delish key: `delish key` on its host prints one"))
}

/// the hosts with this one added, or put in place of the one by its name; its address is only for a host mDNS does
/// not find
pub fn trusted(
    mut hosts: Vec<Host>,
    name: &str,
    k: &str,
    address: Option<&str>,
) -> Result<Vec<Host>, String> {
    crate::names::valid(name)?;
    let host = Host {
        name: name.to_string(),
        key: key(k)?,
        address: address.map(|a| word("an address", a)).transpose()?,
    };
    match hosts.iter_mut().find(|h| h.name == host.name) {
        Some(h) => *h = host,
        None => hosts.push(host),
    }
    Ok(hosts)
}

pub fn forgotten(mut hosts: Vec<Host>, name: &str) -> Result<Vec<Host>, String> {
    let before = hosts.len();
    hosts.retain(|h| h.name != name);
    if hosts.len() == before {
        return Err(format!("no host is named {name}"));
    }
    Ok(hosts)
}

/// the peers with this key added under its name; a key is authorized once, under its latest name
pub fn authorized(mut peers: Vec<Peer>, k: &str, name: &str) -> Result<Vec<Peer>, String> {
    let peer = Peer {
        key: key(k)?,
        name: word("a name", name)?,
    };
    peers.retain(|p| p.key != peer.key);
    peers.push(peer);
    Ok(peers)
}

/// every key under that name, or the one key it names
pub fn revoked(mut peers: Vec<Peer>, which: &str) -> Result<Vec<Peer>, String> {
    let k = keys::parse(which);
    let before = peers.len();
    peers.retain(|p| p.name != which && Some(p.key) != k);
    if peers.len() == before {
        return Err(format!("no authorized key is named {which}"));
    }
    Ok(peers)
}

fn done(r: Result<io::Result<()>, String>) -> i32 {
    match r {
        Ok(Ok(())) => 0,
        Ok(Err(e)) => {
            eprintln!("delish: {e}");
            1
        }
        Err(e) => {
            eprintln!("delish: {e}");
            2
        }
    }
}

pub fn run(command: &str, args: &[String]) -> i32 {
    let a: Vec<&str> = args.iter().map(String::as_str).collect();
    match (command, a.as_slice()) {
        ("key", []) => match keys::public() {
            Ok(public) => {
                println!("{}", keys::show(&public));
                0
            }
            Err(e) => {
                eprintln!("delish: {e}");
                1
            }
        },
        ("hosts", []) => {
            for h in keys::hosts() {
                match h.address {
                    Some(a) => println!("{} {} {a}", h.name, keys::show(&h.key)),
                    None => println!("{} {}", h.name, keys::show(&h.key)),
                }
            }
            0
        }
        ("peers", []) => {
            for p in keys::authorized() {
                println!("{} {}", keys::show(&p.key), p.name);
            }
            0
        }
        ("trust", [name, k]) => {
            done(trusted(keys::hosts(), name, k, None).map(|h| keys::write_hosts(&h)))
        }
        ("trust", [name, k, address]) => {
            done(trusted(keys::hosts(), name, k, Some(address)).map(|h| keys::write_hosts(&h)))
        }
        ("forget", [name]) => done(forgotten(keys::hosts(), name).map(|h| keys::write_hosts(&h))),
        ("authorize", [k, name]) => {
            done(authorized(keys::authorized(), k, name).map(|p| keys::write_authorized(&p)))
        }
        ("revoke", [which]) => {
            done(revoked(keys::authorized(), which).map(|p| keys::write_authorized(&p)))
        }
        _ => {
            eprintln!("{}", crate::cli::USAGE);
            2
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn some_key(n: u8) -> String {
        keys::show(iroh::SecretKey::from_bytes(&[n; 32]).public().as_bytes())
    }

    #[test]
    fn trusting_a_name_again_replaces_its_key_and_address() {
        let h = trusted(vec![], "glass", &some_key(1), Some("glass.lan")).unwrap();
        let h = trusted(h, "felt", &some_key(2), Some("metal.lan:7392")).unwrap();
        let h = trusted(h, "glass", &some_key(3), None).unwrap();
        assert_eq!(h.len(), 2);
        assert_eq!(h[0].address, None);
        assert_eq!(keys::show(&h[0].key), some_key(3));
        assert_eq!(h[1].address.as_deref(), Some("metal.lan:7392"));
        assert_eq!(forgotten(h, "glass").unwrap().len(), 1);
    }

    #[test]
    fn what_cannot_be_written_back_is_refused() {
        assert!(trusted(vec![], "my host", &some_key(1), None).is_err());
        assert!(trusted(vec![], "", &some_key(1), None).is_err());
        assert!(trusted(vec![], "glass", &some_key(1), Some("glass.lan#x")).is_err());
        assert!(trusted(vec![], "glass", &some_key(1), Some("")).is_err());
        assert!(forgotten(vec![], "glass").is_err());
        assert!(revoked(vec![], "glass").is_err());
    }

    #[test]
    fn a_key_that_is_not_one_is_refused() {
        assert!(trusted(vec![], "glass", "not-a-key", None).is_err());
        assert!(trusted(vec![], "glass", "glass.lan", Some(&some_key(1))).is_err());
        assert!(
            trusted(
                vec![],
                "glass",
                "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=",
                None
            )
            .is_err()
        );
        assert!(authorized(vec![], "not-a-key", "stone").is_err());
    }

    #[test]
    fn a_key_is_authorized_once_and_revoked_by_name_or_key() {
        let p = authorized(vec![], &some_key(1), "stone").unwrap();
        let p = authorized(p, &some_key(1), "stone-new").unwrap();
        let p = authorized(p, &some_key(2), "glass").unwrap();
        assert_eq!(p.len(), 2);
        assert_eq!(p[0].name, "stone-new");
        let p = revoked(p, &some_key(2)).unwrap();
        assert_eq!(revoked(p, "stone-new").unwrap(), vec![]);
    }
}
