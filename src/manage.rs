//! `delish key`, `peer`, `unpeer` and `peers`: what is in `~/.delish`, kept by hand, or by whatever distributes it.

use std::io;

use crate::keys::{self, Peer};

fn word(what: &str, s: &str) -> Result<String, String> {
    if s.is_empty() || s.chars().any(|c| c.is_whitespace() || c == '#') {
        Err(format!("{what} {s:?} cannot be empty or hold spaces or #"))
    } else {
        Ok(s.to_string())
    }
}

/// the peers with this one added, or put in place of the line with its name or its key; an address makes it an anchor,
/// a peer reached across networks where mDNS cannot find it
pub fn peered(
    peers: Vec<Peer>,
    name: &str,
    k: &str,
    address: Option<&str>,
) -> Result<Vec<Peer>, String> {
    crate::names::valid(name)?;
    let key = keys::parse(k)
        .ok_or_else(|| format!("{k:?} is not a delish key: `delish key` on its host prints one"))?;
    let peer = Peer {
        name: name.to_string(),
        key,
        address: address.map(|a| word("an address", a)).transpose()?,
    };
    let mut put = false;
    let mut out = Vec::new();
    for p in peers {
        if p.name != peer.name && p.key != peer.key {
            out.push(p);
        } else if !put {
            out.push(peer.clone());
            put = true;
        }
    }
    if !put {
        out.push(peer);
    }
    Ok(out)
}

/// every peer under that name, or the one with that key
pub fn unpeered(mut peers: Vec<Peer>, which: &str) -> Result<Vec<Peer>, String> {
    let k = keys::parse(which);
    let before = peers.len();
    peers.retain(|p| p.name != which && Some(p.key) != k);
    if peers.len() == before {
        return Err(format!("no peer is named {which}"));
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
        ("peers", []) => {
            for p in keys::peers() {
                match p.address {
                    Some(a) => println!("{} {} {a}", p.name, keys::show(&p.key)),
                    None => println!("{} {}", p.name, keys::show(&p.key)),
                }
            }
            0
        }
        ("peer", [name, k]) => {
            done(peered(keys::peers(), name, k, None).map(|p| keys::write_peers(&p)))
        }
        ("peer", [name, k, address]) => {
            done(peered(keys::peers(), name, k, Some(address)).map(|p| keys::write_peers(&p)))
        }
        ("unpeer", [which]) => done(unpeered(keys::peers(), which).map(|p| keys::write_peers(&p))),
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

    fn listed(peers: &[Peer]) -> Vec<(String, String, Option<String>)> {
        peers
            .iter()
            .map(|p| (p.name.clone(), keys::show(&p.key), p.address.clone()))
            .collect()
    }

    fn line(name: &str, n: u8) -> (String, String, Option<String>) {
        (name.into(), some_key(n), None)
    }

    #[test]
    fn a_peer_is_added_after_the_others() {
        let p = peered(vec![], "glass", &some_key(1), None).unwrap();
        let p = peered(p, "felt", &some_key(2), None).unwrap();
        assert_eq!(listed(&p), vec![line("glass", 1), line("felt", 2)]);
    }

    #[test]
    fn a_peer_with_the_name_of_another_replaces_its_line() {
        let p = peered(vec![], "glass", &some_key(1), None).unwrap();
        let p = peered(p, "felt", &some_key(2), None).unwrap();
        let p = peered(p, "glass", &some_key(3), None).unwrap();
        assert_eq!(listed(&p), vec![line("glass", 3), line("felt", 2)]);
    }

    #[test]
    fn a_peer_with_the_key_of_another_replaces_its_line() {
        let p = peered(vec![], "glass", &some_key(1), None).unwrap();
        let p = peered(p, "felt", &some_key(2), None).unwrap();
        let p = peered(p, "glass-new", &some_key(1), None).unwrap();
        assert_eq!(listed(&p), vec![line("glass-new", 1), line("felt", 2)]);
    }

    #[test]
    fn a_peer_with_one_name_and_another_key_leaves_one_line_for_each() {
        let p = peered(vec![], "glass", &some_key(1), None).unwrap();
        let p = peered(p, "felt", &some_key(2), None).unwrap();
        let p = peered(p, "glass", &some_key(2), None).unwrap();
        assert_eq!(listed(&p), vec![line("glass", 2)]);
    }

    #[test]
    fn a_peer_given_again_without_an_address_is_no_longer_an_anchor() {
        let p = peered(vec![], "stone", &some_key(1), Some("stone.lan:7392")).unwrap();
        assert_eq!(p[0].address.as_deref(), Some("stone.lan:7392"));
        let p = peered(p, "stone", &some_key(1), None).unwrap();
        assert_eq!(p[0].address, None);
    }

    #[test]
    fn a_peer_goes_by_name_or_by_key() {
        let p = peered(vec![], "stone", &some_key(1), None).unwrap();
        let p = peered(p, "glass", &some_key(2), Some("glass.lan")).unwrap();
        let p = peered(p, "felt", &some_key(3), None).unwrap();
        let p = unpeered(p, "glass").unwrap();
        assert_eq!(p.len(), 2);
        let p = unpeered(p, &some_key(1)).unwrap();
        assert_eq!(listed(&p), vec![line("felt", 3)]);
        assert_eq!(unpeered(p, "felt").unwrap(), vec![]);
    }

    #[test]
    fn what_cannot_be_written_back_is_refused() {
        assert!(peered(vec![], "my host", &some_key(1), None).is_err());
        assert!(peered(vec![], "", &some_key(1), None).is_err());
        assert!(peered(vec![], "Glass", &some_key(1), None).is_err());
        assert!(peered(vec![], "gl#ass", &some_key(1), None).is_err());
        assert!(peered(vec![], "glass", &some_key(1), Some("glass.lan#x")).is_err());
        assert!(peered(vec![], "glass", &some_key(1), Some("")).is_err());
        assert!(unpeered(vec![], "glass").is_err());
        let p = peered(vec![], "glass", &some_key(1), None).unwrap();
        assert!(unpeered(p, "felt").is_err(), "no peer by that name");
    }

    #[test]
    fn a_key_that_is_not_one_is_refused() {
        assert!(peered(vec![], "glass", "not-a-key", None).is_err());
        assert!(peered(vec![], "glass", "glass.lan", Some(&some_key(1))).is_err());
        assert!(
            peered(
                vec![],
                "glass",
                "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=",
                None
            )
            .is_err()
        );
    }
}
