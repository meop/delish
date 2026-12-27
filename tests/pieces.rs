//! A routed packet in pieces: every routed datagram held to 500 bytes, well under a QUIC packet, as a path with a
//! small MTU holds it.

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
    fn announcement(&self, _from: Key, _bytes: Vec<u8>) {}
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

#[test]
fn a_host_is_reached_through_another_when_every_routed_datagram_is_small() {
    // read once, by the first routed packet: before any host starts
    unsafe { std::env::set_var("DELISH_ROUTE_PIECE", "500") };
    let (a, ap) = host();
    let (b, bp) = host();
    let (c, cp) = host();
    let (ka, kb, kc) = (a.me(), b.me(), c.me());
    for p in [&ap, &bp, &cp] {
        p.known.lock().unwrap().extend([ka, kb, kc]);
    }
    *ap.dial.lock().unwrap() = vec![(kb, b.bound())];
    *cp.dial.lock().unwrap() = vec![(kb, b.bound())];
    let end = Instant::now() + Duration::from_secs(10);
    while b.neighbors().len() < 2 {
        assert!(Instant::now() < end, "a and c never linked to b");
        std::thread::sleep(Duration::from_millis(20));
    }
    a.set_routes(HashMap::from([(kc, kb)]));
    c.set_routes(HashMap::from([(ka, kb)]));
    let (mut r, mut w) = a.open(&kc).unwrap().split();
    let data: Vec<u8> = (0..300_000).map(|i| (i % 251) as u8).collect();
    let sent = data.clone();
    let writer = std::thread::spawn(move || {
        w.write_all(&sent).unwrap();
        w.finish();
    });
    let mut back = Vec::new();
    r.read_to_end(&mut back).unwrap();
    writer.join().unwrap();
    assert_eq!(back, data);
    assert!(b.forwarded() > 0);
}
