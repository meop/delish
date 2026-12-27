//! Three endpoints on this machine: a reaches c only through b, and a stranger reaches nobody.

use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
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
    heard: Mutex<Vec<(Key, Vec<u8>)>>,
    lookups: Mutex<usize>,
}

impl Policy for Host {
    fn known(&self, key: &Key) -> bool {
        self.known.lock().unwrap().contains(key)
    }
    fn dial(&self) -> Vec<Key> {
        self.dial.lock().unwrap().iter().map(|(k, _)| *k).collect()
    }
    fn anchor(&self, host: &Key) -> Vec<SocketAddr> {
        *self.lookups.lock().unwrap() += 1;
        let dial = self.dial.lock().unwrap();
        dial.iter()
            .find(|(k, _)| k == host)
            .map(|(_, a)| a.clone())
            .unwrap_or_default()
    }
    fn request(&self, _from: Key, stream: Stream) {
        let (mut r, mut w) = stream.split();
        let mut buf = [0u8; 65536];
        while let Ok(n) = r.read(&mut buf) {
            if n == 0 || w.write_all(&buf[..n]).is_err() {
                break;
            }
        }
        w.finish();
    }
    fn announcement(&self, from: Key, bytes: Vec<u8>) {
        self.heard.lock().unwrap().push((from, bytes));
    }
    fn link_up(&self, _to: Key) {}
}

fn host() -> (Arc<Net>, Arc<Host>) {
    let policy = Arc::new(Host::default());
    let net = Net::start(
        SecretKey::generate(),
        "127.0.0.1:0".parse().unwrap(),
        false,
        policy.clone(),
    )
    .unwrap();
    (net, policy)
}

fn until(what: &str, mut f: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(10);
    while !f() {
        assert!(Instant::now() < end, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn echo(net: &Net, to: &Key, bytes: &[u8]) -> Vec<u8> {
    let (mut r, mut w) = net.open(to).unwrap().split();
    let data = bytes.to_vec();
    let writer = std::thread::spawn(move || {
        w.write_all(&data).unwrap();
        w.finish();
    });
    let mut back = Vec::new();
    r.read_to_end(&mut back).unwrap();
    writer.join().unwrap();
    back
}

#[test]
fn a_host_reaches_another_through_the_one_between() {
    let (a, ap) = host();
    let (b, bp) = host();
    let (c, cp) = host();
    let (ka, kb, kc) = (a.me(), b.me(), c.me());
    for p in [&ap, &bp, &cp] {
        p.known.lock().unwrap().extend([ka, kb, kc]);
    }
    *ap.dial.lock().unwrap() = vec![(kb, b.bound())];
    *cp.dial.lock().unwrap() = vec![(kb, b.bound())];
    until("a and c linked to b", || {
        let n: Vec<Key> = b.neighbors().into_iter().map(|(k, _)| k).collect();
        n.contains(&ka) && n.contains(&kc)
    });
    a.set_routes(HashMap::from([(kc, kb)]));
    c.set_routes(HashMap::from([(ka, kb)]));

    let data: Vec<u8> = (0..1 << 20).map(|i| (i % 251) as u8).collect();
    assert_eq!(echo(&a, &kc, &data), data);
    // on one machine a learns c's address through b and may move to a direct path, as it should: what shows the
    // route is that b carried packets
    assert!(b.forwarded() > 0, "nothing went through b");
}

#[test]
fn a_key_nobody_knows_is_refused() {
    let (a, ap) = host();
    let (s, sp) = host();
    ap.known.lock().unwrap().insert(a.me());
    sp.known.lock().unwrap().insert(a.me());
    *sp.dial.lock().unwrap() = vec![(a.me(), a.bound())];
    std::thread::sleep(Duration::from_secs(1));
    assert!(
        a.neighbors().is_empty(),
        "a kept a connection from a key it does not know"
    );
    s.set_addresses(&a.me(), &a.bound());
    assert!(
        s.open(&a.me())
            .and_then(|st| {
                let (mut r, _w) = st.split();
                let mut b = [0u8; 1];
                r.read(&mut b)
            })
            .is_err()
    );
}

#[test]
fn an_announcement_reaches_every_neighbor_but_the_one_it_came_from() {
    let (a, ap) = host();
    let (b, bp) = host();
    let (c, cp) = host();
    let (ka, kb, kc) = (a.me(), b.me(), c.me());
    for p in [&ap, &bp, &cp] {
        p.known.lock().unwrap().extend([ka, kb, kc]);
    }
    *ap.dial.lock().unwrap() = vec![(kb, b.bound())];
    *cp.dial.lock().unwrap() = vec![(kb, b.bound())];
    until("a and c linked to b", || b.neighbors().len() == 2);
    b.flood(b"news", Some(&ka));
    until("c heard", || !cp.heard.lock().unwrap().is_empty());
    std::thread::sleep(Duration::from_millis(300));
    assert!(ap.heard.lock().unwrap().is_empty());
    assert_eq!(cp.heard.lock().unwrap()[0], (kb, b"news".to_vec()));
}

#[test]
fn every_address_of_ipv6_binds_ipv4_on_the_same_port() {
    if std::net::UdpSocket::bind("[::]:0").is_err() {
        return;
    }
    let port = std::net::UdpSocket::bind("0.0.0.0:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let net = Net::start(
        SecretKey::generate(),
        SocketAddr::from(([0u16; 8], port)),
        false,
        Arc::new(Host::default()),
    )
    .unwrap();
    let bound = net.bound();
    assert!(
        bound.iter().any(|a| a.is_ipv4() && a.port() == port),
        "{bound:?}"
    );
    assert!(
        bound.iter().any(|a| a.is_ipv6() && a.port() == port),
        "{bound:?}"
    );
}

#[test]
fn an_anchor_is_looked_up_only_while_its_host_is_not_connected() {
    let (a, ap) = host();
    let (b, bp) = host();
    for p in [&ap, &bp] {
        p.known.lock().unwrap().extend([a.me(), b.me()]);
    }
    *ap.dial.lock().unwrap() = vec![(b.me(), b.bound())];
    until("a linked to b", || !a.neighbors().is_empty());
    let connected = *ap.lookups.lock().unwrap();
    assert!(connected > 0);
    // longer than a round of dialing
    std::thread::sleep(Duration::from_secs(6));
    assert_eq!(*ap.lookups.lock().unwrap(), connected);
}
