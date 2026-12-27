//! Hosts that first reach each other through a third become direct neighbors on their own, whichever restarts. Each
//! host dials the others as `delishd` does: the one between at its address, the rest by key alone, through the route.

use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use delish::msg::Key;
use delish::net::{Net, Policy, Stream};
use iroh::SecretKey;

#[derive(Default)]
struct Host {
    known: Mutex<HashSet<Key>>,
    dial: Mutex<Vec<(Key, Vec<SocketAddr>)>>,
}

impl Policy for Host {
    fn known(&self, key: &Key) -> bool {
        self.known.lock().unwrap().contains(key)
    }
    fn dial(&self) -> Vec<Key> {
        self.dial.lock().unwrap().iter().map(|(k, _)| *k).collect()
    }
    fn anchor(&self, host: &Key) -> Vec<SocketAddr> {
        let dial = self.dial.lock().unwrap();
        dial.iter()
            .find(|(k, _)| k == host)
            .map(|(_, a)| a.clone())
            .unwrap_or_default()
    }
    fn request(&self, _from: Key, _stream: Stream) {}
    fn announcement(&self, _from: Key, _bytes: Vec<u8>) {}
    fn link_up(&self, _to: Key) {}
}

/// a host on loopback that knows `known` and dials `dial`
fn host(secret: &SecretKey, known: &[Key], dial: Vec<(Key, Vec<SocketAddr>)>) -> Arc<Net> {
    let policy = Arc::new(Host::default());
    policy.known.lock().unwrap().extend(known);
    *policy.dial.lock().unwrap() = dial;
    Net::start(
        secret.clone(),
        "127.0.0.1:0".parse().unwrap(),
        false,
        policy,
    )
    .unwrap()
}

/// a host reaching `other` through `via`, as the directory would route it, dialing `via` at its address and `other`
/// by key
fn behind(secret: &SecretKey, keys: &[Key], via: &Net, other: Key) -> Arc<Net> {
    let net = host(secret, keys, vec![(via.me(), via.bound()), (other, vec![])]);
    net.set_routes(HashMap::from([(other, via.me())]));
    net
}

fn neighbor(net: &Net, of: &Key) -> bool {
    net.neighbors().iter().any(|(k, _)| k == of)
}

/// both hosts count each other as a direct neighbor, as the directory needs before it drops the route; iroh retries
/// holepunching every 60 s, so up to that and a bit
fn direct(a: &Net, c: &Net, what: &str) -> Duration {
    let start = Instant::now();
    while !(neighbor(a, &c.me()) && neighbor(c, &a.me())) {
        assert!(
            start.elapsed() < Duration::from_secs(75),
            "{what}: not direct both ways\n  a: {:?}\n  c: {:?}",
            a.links()
                .iter()
                .map(|l| (l.dialed, &l.paths))
                .collect::<Vec<_>>(),
            c.links()
                .iter()
                .map(|l| (l.dialed, &l.paths))
                .collect::<Vec<_>>(),
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    start.elapsed()
}

#[test]
fn hosts_routed_at_first_become_direct_neighbors_and_again_after_either_restarts() {
    let (sa, sb, sc) = (
        SecretKey::generate(),
        SecretKey::generate(),
        SecretKey::generate(),
    );
    let keys = [sa.public(), sb.public(), sc.public()].map(|k| *k.as_bytes());
    let (ka, kc) = (keys[0], keys[2]);
    let b = host(&sb, &keys, vec![]);
    let mut a = behind(&sa, &keys, &b, kc);
    let mut c = behind(&sc, &keys, &b, ka);
    eprintln!("direct after {:?}", direct(&a, &c, "at first"));

    for round in 0..6 {
        // the restarted host comes back with the same key and only the route, as after an upgrade; which one
        // alternates, so each is in turn the dialer and the one dialed
        if round % 2 == 0 {
            c.stop();
            c = behind(&sc, &keys, &b, ka);
        } else {
            a.stop();
            a = behind(&sa, &keys, &b, kc);
        }
        let took = direct(&a, &c, &format!("after restart {round}"));
        eprintln!("restart {round}: direct after {took:?}");
    }
}
