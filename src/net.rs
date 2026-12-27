//! This `delishd`'s place in the graph: one iroh endpoint, a QUIC connection to each host it reaches, and routed
//! packets for hosts it does not reach directly.
//!
//! A host not reached directly is reached through the hosts between: a transport of delish's own carries its packets as
//! datagrams on the connection to the next host on the route, so the two ends hold an ordinary iroh connection, keys
//! proved and every byte encrypted between them.
//!
//! Everything here runs on a tokio runtime of its own; the rest of `delishd` is threads, and reaches it through
//! [`Net`]'s blocking calls and its streams' blocking `Read` and `Write`.

use std::collections::{HashMap, HashSet};
use std::io::{self, Read, Write};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, OnceLock};
use std::task::Poll;
use std::time::Duration;

use bytes::Bytes;
use iroh::address_lookup::{AddressLookup, EndpointData, EndpointInfo, Item, MemoryLookup};
use iroh::endpoint::transports::{
    CustomEndpoint, CustomSender, CustomTransport, PathSelection, PathSelectionContext,
    PathSelector, RecvInfo, Transmit,
};
use iroh::endpoint::{AfterHandshakeOutcome, EndpointHooks};
use iroh::endpoint::{Connection, QuicTransportConfig, RecvStream, SendStream, presets};
use iroh::{Endpoint, EndpointAddr, EndpointId, PublicKey, SecretKey, TransportAddr};
use iroh_base::CustomAddr;
use tokio::runtime::{Handle, Runtime};
use tokio::sync::mpsc;

use crate::msg::{ALPN, Key};

/// the custom transport's id in iroh's addresses: a routed address is this and the far end's key
const ROUTED: u64 = 0x7397;
/// the most hosts a routed packet passes
pub const MAX_HOPS: u8 = 8;
const KEEPALIVE: Duration = Duration::from_secs(10);
const IDLE: Duration = Duration::from_secs(30);
const DIAL_EVERY: Duration = Duration::from_secs(5);

/// what the rest of `delishd` decides for the network: who is trusted, which hosts are anchors, and what to do with
/// what arrives
pub trait Policy: Send + Sync + 'static {
    /// a key this host knows (its own or a host's): only these connect, gossip, or are routed for
    fn known(&self, key: &Key) -> bool;
    /// the hosts to keep a connection to
    fn dial(&self) -> Vec<Key>;
    /// the addresses of a host's anchor line in `hosts`, none when it has none or its name does not resolve. It may
    /// block on the system's resolver
    fn anchor(&self, host: &Key) -> Vec<SocketAddr>;
    /// a request from `from`, on a stream of its own
    fn request(&self, from: Key, stream: Stream);
    /// an announcement as it arrived from `from` (a neighbor), to be checked, kept and passed on
    fn announcement(&self, from: Key, bytes: Vec<u8>);
    /// a connection to `to` came up: the host's own announcements, and the others it holds, go to it
    fn link_up(&self, to: Key);
}

pub struct Net {
    handle: Handle,
    pub ep: Endpoint,
    me: Key,
    links: Links,
    /// for each host not reached directly, the next host toward it
    routes: Routes,
    addresses: MemoryLookup,
    forwarded: std::sync::atomic::AtomicU64,
    reassembly: Mutex<crate::route::Reassembly>,
    /// each anchor's addresses, from `hosts`, and each host's that mDNS heard: kept apart, given to iroh together
    anchors: Mutex<HashMap<Key, Vec<SocketAddr>>>,
    heard: Mutex<HashMap<Key, Vec<SocketAddr>>>,
    /// what every connection is served with, whoever made it
    policy: Arc<dyn Policy>,
    inbox: mpsc::Sender<(EndpointId, Bytes)>,
    this: OnceLock<std::sync::Weak<Net>>,
}

/// each held connection with its stable id. No method of a connection is called while this is locked: a routed
/// connection's sender locks it from inside that connection's own lock, so the other order would deadlock
type Links = Arc<Mutex<HashMap<EndpointId, (usize, Arc<Connection>)>>>;

fn link(links: &Links, id: &EndpointId) -> Option<Arc<Connection>> {
    links.lock().unwrap().get(id).map(|(_, c)| c.clone())
}

fn all_links(links: &Links) -> Vec<(EndpointId, Arc<Connection>)> {
    links
        .lock()
        .unwrap()
        .iter()
        .map(|(id, (_, c))| (*id, c.clone()))
        .collect()
}

fn hold(links: &Links, id: EndpointId, conn: &Connection) {
    let stable = conn.stable_id();
    let conn = Arc::new(conn.clone());
    links.lock().unwrap().insert(id, (stable, conn));
}
type Routes = Arc<Mutex<HashMap<EndpointId, EndpointId>>>;

/// a held link as the log shows it
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
    pub host: Key,
    /// this host dialed it, rather than accepting it
    pub dialed: bool,
    /// each path's direct address, or `route`, and whether it carries the link's data
    pub paths: Vec<(String, bool)>,
}
type Inbox = Arc<Mutex<Option<mpsc::Receiver<(EndpointId, Bytes)>>>>;

/// the sockets for `listen`: both families when it is IPv6's every address, so that IPv4 has the port too rather than
/// one the endpoint picks, which a firewall opened for the port does not let in
pub fn bind_addrs(listen: SocketAddr) -> Vec<SocketAddr> {
    if listen.is_ipv6() && listen.ip().is_unspecified() {
        vec![listen, SocketAddr::from(([0u8; 4], listen.port()))]
    } else {
        vec![listen]
    }
}

/// the round trip of a link whose data goes directly, from its paths, each (direct, selected, round trip): the
/// selected path when it is direct, or with none selected the quickest direct one; a link with only a route has none.
///
/// iroh can leave a host's new connection with no path selected while its data goes direct
/// (<https://github.com/n0-computer/iroh/issues/4600>): once an iroh with the fix is in, the none-selected case can go
fn direct_rtt(paths: &[(bool, bool, Duration)]) -> Option<Duration> {
    match paths.iter().find(|(_, selected, _)| *selected) {
        Some((direct, _, rtt)) => direct.then_some(*rtt),
        None => paths
            .iter()
            .filter(|(direct, _, _)| *direct)
            .map(|(_, _, rtt)| *rtt)
            .min(),
    }
}

/// how much lower another direct path's round trip has to be for it to take over from the one in use, as iroh's own
/// selector has it, so that jitter does not flip between them
const SWITCH_FOR: Duration = Duration::from_millis(5);

/// the path to a host: a direct one whenever there is one, the route only while there is none. iroh's own selector
/// ranks a custom transport with IP, so it would keep a route taken while a host was starting
#[derive(Debug)]
struct DirectFirst;

impl PathSelector for DirectFirst {
    fn select(&self, ctx: &PathSelectionContext<'_>) -> PathSelection {
        let current = ctx.current();
        let mut best = None;
        let mut now = None;
        for p in ctx.paths() {
            let Some(stats) = p.stats() else { continue };
            let rank = (!p.network_path().is_ip(), stats.rtt);
            if Some(p.network_path()) == current && now.is_none_or(|n| rank < n) {
                now = Some(rank);
            }
            if best.as_ref().is_none_or(|(_, b)| rank < *b) {
                best = Some((p, rank));
            }
        }
        let mut selection = PathSelection::none();
        if let Some((p, rank)) = best
            && switches(now, rank)
        {
            selection.set(&p);
        }
        selection
    }
}

/// whether the best path, ranked (routed, round trip), takes over from the one in use, ranked the same
fn switches(now: Option<(bool, Duration)>, best: (bool, Duration)) -> bool {
    match now {
        None => true,
        Some((routed, _)) if routed != best.0 => !best.0,
        Some((_, rtt)) => best.1 + SWITCH_FOR <= rtt,
    }
}

fn runtime() -> &'static Runtime {
    static RT: OnceLock<Runtime> = OnceLock::new();
    RT.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("delishd-net")
            .enable_all()
            .build()
            .expect("a tokio runtime")
    })
}

impl Net {
    /// binds `listen`, and starts accepting, dialing, and passing on routed packets; `mdns` finds hosts on the LAN
    pub fn start(
        secret: SecretKey,
        listen: SocketAddr,
        mdns: bool,
        policy: Arc<dyn Policy>,
    ) -> io::Result<Arc<Net>> {
        let handle = runtime().handle().clone();
        let me = *secret.public().as_bytes();
        let links: Links = Default::default();
        let routes: Routes = Default::default();
        let (tx, rx) = mpsc::channel(4096);
        let transport = Route {
            me: secret.public(),
            links: links.clone(),
            routes: routes.clone(),
            inbox: Arc::new(Mutex::new(Some(rx))),
            addrs: n0_watcher::Watchable::new(vec![routed(secret.public())]),
        };
        let addresses = MemoryLookup::new();
        let ep = handle.block_on(async {
            let mut builder = Endpoint::builder(presets::Minimal);
            for addr in bind_addrs(listen) {
                builder = builder.bind_addr(addr).map_err(io::Error::other)?;
            }
            builder
                .secret_key(secret)
                .alpns(vec![ALPN.to_vec()])
                .transport_config(
                    QuicTransportConfig::builder()
                        .keep_alive_interval(KEEPALIVE)
                        .max_concurrent_bidi_streams(1024u32.into())
                        .max_idle_timeout(Some(IDLE.try_into().expect("30s fits")))
                        .build(),
                )
                .hooks(Gate(policy.clone()))
                .path_selector(Arc::new(DirectFirst))
                .add_custom_transport(Arc::new(transport))
                .address_lookup(addresses.clone())
                .address_lookup(RoutedLookup {
                    policy: policy.clone(),
                })
                .bind()
                .await
                .map_err(io::Error::other)
        })?;
        let net = Arc::new(Net {
            handle,
            ep,
            me,
            links,
            routes,
            addresses,
            forwarded: Default::default(),
            reassembly: Mutex::default(),
            anchors: Mutex::default(),
            heard: Mutex::default(),
            policy: policy.clone(),
            inbox: tx.clone(),
            this: OnceLock::new(),
        });
        let _ = net.this.set(Arc::downgrade(&net));
        net.handle
            .spawn(accept(net.clone(), policy.clone(), tx.clone()));
        net.handle.spawn(dial(net.clone(), policy.clone(), tx));
        net.handle.spawn(watch_sleep(net.ep.clone()));
        if mdns {
            let port = net
                .ep
                .bound_sockets()
                .iter()
                .find(|a| a.is_ipv4())
                .map_or(listen.port(), |a| a.port());
            let found = Arc::downgrade(&net);
            crate::lan::start(
                &net.handle,
                me,
                port,
                Arc::new(move |key, addrs| {
                    if let Some(net) = found.upgrade() {
                        net.found(&key, addrs);
                    }
                }),
            );
        }
        Ok(net)
    }

    pub fn me(&self) -> Key {
        self.me
    }

    /// closes every connection and the endpoint, telling each host; accepting and dialing end with it. A host that
    /// does not answer holds it up a second at most
    pub fn stop(&self) {
        self.handle.block_on(async {
            let _ = tokio::time::timeout(Duration::from_secs(1), self.ep.close()).await;
        });
    }

    /// how many routed packets this host has passed on for others
    pub fn forwarded(&self) -> u64 {
        self.forwarded.load(std::sync::atomic::Ordering::Relaxed)
    }

    pub fn bound(&self) -> Vec<SocketAddr> {
        self.ep.bound_sockets()
    }

    /// the hosts reached directly, each with its round trip in ms
    pub fn neighbors(&self) -> Vec<(Key, u32)> {
        let mut out: Vec<(Key, u32)> = all_links(&self.links)
            .into_iter()
            .filter_map(|(id, c)| {
                let paths: Vec<(bool, bool, Duration)> = c
                    .paths()
                    .iter()
                    .map(|p| (p.is_ip(), p.is_selected(), p.rtt()))
                    .collect();
                let rtt = direct_rtt(&paths)?;
                Some((*id.as_bytes(), rtt.as_millis().min(u32::MAX as u128) as u32))
            })
            .collect();
        out.sort();
        out
    }

    /// each held link, for the log: whether this host dialed it, and its paths, each a direct address or the route
    /// through other hosts, and whether it is the one carrying the link's data
    pub fn links(&self) -> Vec<Link> {
        all_links(&self.links)
            .into_iter()
            .map(|(id, c)| {
                let mut paths: Vec<(String, bool)> = c
                    .paths()
                    .iter()
                    .map(|p| {
                        let to = match p.remote_addr() {
                            TransportAddr::Ip(a) if p.is_ip() => a.to_string(),
                            _ => "route".to_string(),
                        };
                        (to, p.is_selected())
                    })
                    .collect();
                paths.sort();
                Link {
                    host: *id.as_bytes(),
                    dialed: c.side().is_client(),
                    paths,
                }
            })
            .collect()
    }

    /// the next host toward each host not reached directly, from the directory's routes
    pub fn set_routes(&self, next: HashMap<Key, Key>) {
        let table = next
            .into_iter()
            .filter_map(|(to, via)| {
                Some((
                    PublicKey::from_bytes(&to).ok()?,
                    PublicKey::from_bytes(&via).ok()?,
                ))
            })
            .collect();
        *self.routes.lock().unwrap() = table;
    }

    /// a new stream to `host`, over the connection there, which is made if there is none
    pub fn open(&self, host: &Key) -> io::Result<Stream> {
        let id = PublicKey::from_bytes(host).map_err(io::Error::other)?;
        let conn = self.connection(id)?;
        let (send, recv) = self
            .handle
            .block_on(async { tokio::time::timeout(Duration::from_secs(10), conn.open_bi()).await })
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "the host takes no more streams"))?
            .map_err(|e| io::Error::new(io::ErrorKind::ConnectionAborted, e))?;
        Ok(Stream::new(self.handle.clone(), id, send, recv))
    }

    /// the connection to a host: the one held, or a new one, direct or routed, whichever iroh finds
    fn connection(&self, id: EndpointId) -> io::Result<Connection> {
        if let Some(c) = link(&self.links, &id).filter(|c| c.close_reason().is_none()) {
            return Ok((*c).clone());
        }
        let conn = self
            .handle
            .block_on(async {
                tokio::time::timeout(
                    Duration::from_secs(10),
                    self.ep.connect(EndpointAddr::from(id), ALPN),
                )
                .await
            })
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "no route to the host"))?
            .map_err(|e| io::Error::new(io::ErrorKind::ConnectionRefused, e))?;
        hold(&self.links, id, &conn);
        if let Some(net) = self.this.get().and_then(|w| w.upgrade()) {
            let (policy, inbox) = (self.policy.clone(), self.inbox.clone());
            self.handle.spawn(serve(net, policy, inbox, conn.clone()));
        }
        Ok(conn)
    }

    /// an announcement to every neighbor but `except`, each on a stream of its own
    pub fn flood(&self, bytes: &[u8], except: Option<&Key>) {
        let targets: Vec<Arc<Connection>> = all_links(&self.links)
            .into_iter()
            .filter(|(id, _)| except != Some(id.as_bytes()))
            .map(|(_, c)| c)
            .collect();
        for c in targets {
            let bytes = bytes.to_vec();
            self.handle.spawn(async move {
                if let Ok(mut s) = c.open_uni().await {
                    let _ = s.write_all(&bytes).await;
                    let _ = s.finish();
                }
            });
        }
    }

    /// announcements to one host
    pub fn send_to(&self, to: &Key, all: Vec<Vec<u8>>) {
        let Some(c) = PublicKey::from_bytes(to)
            .ok()
            .and_then(|id| link(&self.links, &id))
        else {
            return;
        };
        self.handle.spawn(async move {
            for bytes in all {
                if let Ok(mut s) = c.open_uni().await {
                    let _ = s.write_all(&bytes).await;
                    let _ = s.finish();
                }
            }
        });
    }

    /// where an anchor is, from its line in `hosts`
    pub fn set_addresses(&self, host: &Key, addrs: &[SocketAddr]) {
        self.anchors.lock().unwrap().insert(*host, addrs.to_vec());
        self.publish(host);
    }

    /// where mDNS heard a host on this network (none: it went away)
    fn found(&self, host: &Key, addrs: Vec<SocketAddr>) {
        self.heard.lock().unwrap().insert(*host, addrs);
        self.publish(host);
    }

    /// whether mDNS has an address for a host now
    fn hears(&self, host: &Key) -> bool {
        self.heard
            .lock()
            .unwrap()
            .get(host)
            .is_some_and(|a| !a.is_empty())
    }

    /// a host's addresses for iroh: its anchor's and what mDNS heard, together
    fn publish(&self, host: &Key) {
        let Ok(id) = PublicKey::from_bytes(host) else {
            return;
        };
        let mut all: Vec<SocketAddr> = self
            .anchors
            .lock()
            .unwrap()
            .get(host)
            .cloned()
            .unwrap_or_default();
        all.extend(
            self.heard
                .lock()
                .unwrap()
                .get(host)
                .cloned()
                .unwrap_or_default(),
        );
        all.sort();
        all.dedup();
        if all.is_empty() {
            self.addresses.remove_endpoint_info(id);
        } else {
            self.addresses.set_endpoint_info(EndpointAddr::from_parts(
                id,
                all.into_iter().map(TransportAddr::Ip),
            ));
        }
    }

    /// a host's round trip, measured over a new stream; the connection is made if there is none
    pub fn ping(&self, host: &Key) -> io::Result<Duration> {
        let id = PublicKey::from_bytes(host).map_err(io::Error::other)?;
        let start = std::time::Instant::now();
        let conn = self.connection(id)?;
        let paths = conn.paths();
        Ok(paths
            .iter()
            .find(|p| p.is_selected())
            .map_or(start.elapsed(), |p| p.rtt()))
    }
}

/// connections from other hosts, and each connection's streams and datagrams
async fn accept(net: Arc<Net>, policy: Arc<dyn Policy>, tx: mpsc::Sender<(EndpointId, Bytes)>) {
    while let Some(incoming) = net.ep.accept().await {
        let (net, policy, tx) = (net.clone(), policy.clone(), tx.clone());
        tokio::spawn(async move {
            let Ok(conn) = incoming.await else { return };
            serve(net, policy, tx, conn).await;
        });
    }
}

async fn dial(net: Arc<Net>, policy: Arc<dyn Policy>, tx: mpsc::Sender<(EndpointId, Bytes)>) {
    // a lookup can outlast a round, and only one runs for a host at a time
    let resolving: Arc<Mutex<HashSet<Key>>> = Arc::default();
    while !net.ep.is_closed() {
        // `dial` reads a file, which blocks: not on the runtime's few threads
        let hosts = {
            let policy = policy.clone();
            tokio::task::spawn_blocking(move || policy.dial())
                .await
                .unwrap_or_default()
        };
        for key in hosts {
            let Ok(id) = PublicKey::from_bytes(&key) else {
                continue;
            };
            if id == net.ep.id()
                || link(&net.links, &id).is_some_and(|c| c.close_reason().is_none())
            {
                continue;
            }
            let (net, policy, tx) = (net.clone(), policy.clone(), tx.clone());
            let resolving = resolving.clone();
            tokio::spawn(async move {
                // the anchor is for a host mDNS does not hear: at home its name is never looked up
                if net.hears(&key) {
                    net.set_addresses(&key, &[]);
                } else if resolving.lock().unwrap().insert(key) {
                    let policy = policy.clone();
                    let addrs = tokio::task::spawn_blocking(move || policy.anchor(&key))
                        .await
                        .unwrap_or_default();
                    resolving.lock().unwrap().remove(&key);
                    net.set_addresses(&key, &addrs);
                }
                let connecting = net.ep.connect(EndpointAddr::from(id), ALPN);
                if let Ok(Ok(conn)) = tokio::time::timeout(DIAL_EVERY, connecting).await {
                    serve(net, policy, tx, conn).await;
                }
            });
        }
        tokio::time::sleep(DIAL_EVERY).await;
    }
}

/// a connection's life: held as the link to its host, its datagrams routed, its streams served
async fn serve(
    net: Arc<Net>,
    policy: Arc<dyn Policy>,
    tx: mpsc::Sender<(EndpointId, Bytes)>,
    conn: Connection,
) {
    let id = conn.remote_id();
    let how = if conn.paths().iter().any(|p| p.is_selected() && p.is_ip()) {
        "directly"
    } else {
        "by route"
    };
    crate::server::log(&format!("a connection with {} up, {how}", id.fmt_short()));
    hold(&net.links, id, &conn);
    policy.link_up(*id.as_bytes());
    let datagrams = {
        let (conn, net, policy) = (conn.clone(), net.clone(), policy.clone());
        tokio::spawn(async move {
            while let Ok(d) = conn.read_datagram().await {
                forward(&net, &*policy, &tx, d);
            }
        })
    };
    let announcements = {
        let (conn, policy) = (conn.clone(), policy.clone());
        tokio::spawn(async move {
            while let Ok(mut s) = conn.accept_uni().await {
                let policy = policy.clone();
                tokio::spawn(async move {
                    if let Ok(bytes) = s.read_to_end(1 << 20).await {
                        policy.announcement(*id.as_bytes(), bytes);
                    }
                });
            }
        })
    };
    let handle = net.handle.clone();
    while let Ok((send, recv)) = conn.accept_bi().await {
        let policy = policy.clone();
        let stream = Stream::new(handle.clone(), id, send, recv);
        std::thread::spawn(move || policy.request(*id.as_bytes(), stream));
    }
    datagrams.abort();
    announcements.abort();
    crate::server::log(&format!(
        "the connection with {} ended: {}",
        id.fmt_short(),
        conn.close_reason()
            .map_or("no reason".to_string(), |r| r.to_string())
    ));
    let stable = conn.stable_id();
    let mut links = net.links.lock().unwrap();
    if links.get(&id).is_some_and(|(s, _)| *s == stable) {
        links.remove(&id);
    }
}

/// a routed packet that arrived: this host's own goes to iroh (once all its pieces have), another's on toward its
/// host, while both ends are known here and it has hops left
fn forward(net: &Net, policy: &dyn Policy, tx: &mpsc::Sender<(EndpointId, Bytes)>, d: Bytes) {
    let Some(p) = crate::route::parse(&d) else {
        return;
    };
    if !policy.known(&p.from) || !policy.known(&p.to) {
        return;
    }
    let (Ok(to), Ok(from)) = (PublicKey::from_bytes(&p.to), PublicKey::from_bytes(&p.from)) else {
        return;
    };
    if to == net.ep.id() {
        if let Some(packet) = net
            .reassembly
            .lock()
            .unwrap()
            .add(&p, std::time::Instant::now())
        {
            let _ = tx.try_send((from, packet.into()));
        }
        return;
    }
    if p.hops == 0 {
        return;
    }
    net.forwarded
        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let next = crate::route::Piece {
        hops: p.hops - 1,
        ..p
    };
    send_toward(&net.links, &net.routes, to, &next, false);
}

/// a routed packet on to the next host toward `to`, in pieces if the connection there carries only smaller datagrams.
/// At the host it starts from, a packet is never sent on the connection to `to` itself: with no route to it, iroh's
/// routed path to it is dead, and iroh uses another
fn send_toward(
    links: &Links,
    routes: &Routes,
    to: EndpointId,
    piece: &crate::route::Piece,
    starts_here: bool,
) {
    let next = routes.lock().unwrap().get(&to).copied().unwrap_or(to);
    if starts_here && next == to {
        return;
    }
    let Some(c) = link(links, &next) else { return };
    let max = c.max_datagram_size().unwrap_or(1200).min(piece_limit());
    for d in piece.cut(max) {
        let _ = c.send_datagram(d.into());
    }
}

/// the largest routed datagram, for a test to force packets into pieces: DELISH_ROUTE_PIECE
fn piece_limit() -> usize {
    static LIMIT: OnceLock<usize> = OnceLock::new();
    *LIMIT.get_or_init(|| {
        std::env::var("DELISH_ROUTE_PIECE")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(usize::MAX)
    })
}

fn routed(id: EndpointId) -> CustomAddr {
    CustomAddr::from_parts(ROUTED, id.as_bytes())
}

fn routed_key(a: &CustomAddr) -> io::Result<EndpointId> {
    let bytes: &[u8; 32] = a
        .data()
        .try_into()
        .map_err(|_| io::Error::other("not a routed address"))?;
    PublicKey::from_bytes(bytes).map_err(io::Error::other)
}

/// a connection from a key this host does not know is closed as soon as its key is proved
#[derive(Clone)]
struct Gate(Arc<dyn Policy>);

impl std::fmt::Debug for Gate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Gate")
    }
}

impl EndpointHooks for Gate {
    async fn after_handshake(&self, conn: &Connection) -> AfterHandshakeOutcome {
        if self.0.known(conn.remote_id().as_bytes()) {
            AfterHandshakeOutcome::accept()
        } else {
            AfterHandshakeOutcome::Reject {
                error_code: 1u32.into(),
                reason: b"unknown key".to_vec(),
            }
        }
    }
}

/// every known host can be tried by route, beside any address mDNS finds or an anchor gives
#[derive(Clone)]
struct RoutedLookup {
    policy: Arc<dyn Policy>,
}

impl std::fmt::Debug for RoutedLookup {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("RoutedLookup")
    }
}

impl AddressLookup for RoutedLookup {
    fn publish(&self, _data: &EndpointData) {}

    fn resolve(
        &self,
        id: EndpointId,
    ) -> Option<n0_future::stream::Boxed<Result<Item, iroh::address_lookup::Error>>> {
        if !self.policy.known(id.as_bytes()) {
            return None;
        }
        let info = EndpointInfo {
            endpoint_id: id,
            data: EndpointData::from_iter([TransportAddr::Custom(routed(id))]),
        };
        Some(Box::pin(n0_future::stream::once(Ok(Item::new(
            info, "route", None,
        )))))
    }
}

#[derive(Debug, Clone)]
struct Route {
    me: EndpointId,
    links: Links,
    routes: Routes,
    inbox: Inbox,
    addrs: n0_watcher::Watchable<Vec<CustomAddr>>,
}

impl CustomTransport for Route {
    fn bind(&self) -> io::Result<Box<dyn CustomEndpoint>> {
        let rx = self
            .inbox
            .lock()
            .unwrap()
            .take()
            .ok_or_else(|| io::Error::other("the route transport is bound once"))?;
        Ok(Box::new(RouteEndpoint {
            me: self.me,
            rx,
            addrs: self.addrs.clone(),
            links: self.links.clone(),
            routes: self.routes.clone(),
        }))
    }
}

struct RouteEndpoint {
    me: EndpointId,
    rx: mpsc::Receiver<(EndpointId, Bytes)>,
    addrs: n0_watcher::Watchable<Vec<CustomAddr>>,
    links: Links,
    routes: Routes,
}

impl std::fmt::Debug for RouteEndpoint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("RouteEndpoint")
    }
}

impl CustomEndpoint for RouteEndpoint {
    fn watch_local_addrs(&self) -> n0_watcher::Direct<Vec<CustomAddr>> {
        self.addrs.watch()
    }

    fn create_sender(&self) -> Arc<dyn CustomSender> {
        Arc::new(RouteSender {
            me: self.me,
            links: self.links.clone(),
            routes: self.routes.clone(),
            next: Default::default(),
        })
    }

    fn poll_recv(
        &mut self,
        cx: &mut std::task::Context,
        bufs: &mut [io::IoSliceMut<'_>],
        metas: &mut [noq_udp::RecvMeta],
        infos: &mut [RecvInfo],
    ) -> Poll<io::Result<usize>> {
        let mut got = Vec::new();
        match self.rx.poll_recv_many(cx, &mut got, bufs.len()) {
            Poll::Pending => return Poll::Pending,
            Poll::Ready(0) => {
                return Poll::Ready(Err(io::Error::other("the route transport closed")));
            }
            Poll::Ready(_) => {}
        }
        let mut n = 0;
        for (i, (from, data)) in got.into_iter().enumerate() {
            if bufs[i].len() < data.len() {
                break;
            }
            bufs[i][..data.len()].copy_from_slice(&data);
            infos[i] = RecvInfo::new(routed(from), Some(routed(self.me)));
            metas[i].len = data.len();
            metas[i].stride = data.len();
            n += 1;
        }
        Poll::Ready(Ok(n))
    }
}

#[derive(Debug)]
struct RouteSender {
    me: EndpointId,
    links: Links,
    routes: Routes,
    next: std::sync::atomic::AtomicU32,
}

impl CustomSender for RouteSender {
    fn is_valid_send_addr(&self, a: &CustomAddr) -> bool {
        a.id() == ROUTED
    }

    fn poll_send(
        &self,
        _cx: &mut std::task::Context,
        dst: &CustomAddr,
        _src: Option<&CustomAddr>,
        t: &Transmit<'_>,
    ) -> Poll<io::Result<()>> {
        let to = routed_key(dst)?;
        let segment = t.segment_size.unwrap_or(t.contents.len());
        for s in t.contents.chunks(segment) {
            let piece = crate::route::Piece {
                to: *to.as_bytes(),
                from: *self.me.as_bytes(),
                hops: MAX_HOPS - 1,
                id: self.next.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
                offset: 0,
                total: s.len() as u16,
                data: s,
            };
            send_toward(&self.links, &self.routes, to, &piece, true);
        }
        Poll::Ready(Ok(()))
    }
}

/// a machine that slept wakes with connections that are gone: iroh is told the network changed, rather than waiting
/// out the idle timeout. The boot-time clock counts the sleep; the monotonic one does not
async fn watch_sleep(ep: Endpoint) {
    let mut last = clocks();
    loop {
        tokio::time::sleep(Duration::from_secs(2)).await;
        let now = clocks();
        let slept = (now.1.saturating_sub(last.1)).saturating_sub(now.0.saturating_sub(last.0));
        if slept > Duration::from_secs(3) {
            ep.network_change().await;
        }
        last = now;
    }
}

/// (monotonic, boot time)
fn clocks() -> (Duration, Duration) {
    #[cfg(target_os = "linux")]
    {
        fn read(clock: libc::clockid_t) -> Duration {
            let mut t = libc::timespec {
                tv_sec: 0,
                tv_nsec: 0,
            };
            unsafe { libc::clock_gettime(clock, &mut t) };
            Duration::new(t.tv_sec as u64, t.tv_nsec as u32)
        }
        (read(libc::CLOCK_MONOTONIC), read(libc::CLOCK_BOOTTIME))
    }
    // elsewhere the wall clock counts the sleep, and a jump in it that a clock which stops in sleep did not see is
    // taken for one: on macOS std's Instant (CLOCK_UPTIME_RAW) stops; on Windows, QueryUnbiasedInterruptTime does
    #[cfg(not(target_os = "linux"))]
    {
        static START: OnceLock<(Duration, std::time::SystemTime)> = OnceLock::new();
        let (awake_at, wall_at) = START.get_or_init(|| (awake(), std::time::SystemTime::now()));
        (
            awake().saturating_sub(*awake_at),
            wall_at.elapsed().unwrap_or_default(),
        )
    }
}

/// time that stops while the machine sleeps
#[cfg(not(target_os = "linux"))]
fn awake() -> Duration {
    #[cfg(windows)]
    {
        let mut hundreds: u64 = 0;
        unsafe {
            windows_sys::Win32::System::WindowsProgramming::QueryUnbiasedInterruptTime(
                &mut hundreds,
            )
        };
        Duration::from_nanos(hundreds.saturating_mul(100))
    }
    #[cfg(not(windows))]
    {
        static START: OnceLock<std::time::Instant> = OnceLock::new();
        START.get_or_init(std::time::Instant::now).elapsed()
    }
}

/// a QUIC stream, read and written from a thread
pub struct Stream {
    handle: Handle,
    pub peer: EndpointId,
    send: SendStream,
    recv: RecvStream,
}

impl Stream {
    fn new(handle: Handle, peer: EndpointId, send: SendStream, recv: RecvStream) -> Stream {
        Stream {
            handle,
            peer,
            send,
            recv,
        }
    }

    /// the two halves, to read on one thread and write on another
    pub fn split(self) -> (StreamReader, StreamWriter) {
        (
            StreamReader {
                handle: self.handle.clone(),
                recv: self.recv,
                timeout: None,
            },
            StreamWriter {
                handle: self.handle,
                send: self.send,
            },
        )
    }
}

pub struct StreamReader {
    handle: Handle,
    recv: RecvStream,
    timeout: Option<Duration>,
}

pub struct StreamWriter {
    handle: Handle,
    send: SendStream,
}

impl StreamReader {
    /// how long a read waits before it fails, none for as long as it takes
    pub fn set_timeout(&mut self, timeout: Option<Duration>) {
        self.timeout = timeout;
    }
}

impl Read for StreamReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let read = self.recv.read(buf);
        let got = match self.timeout {
            None => self.handle.block_on(read),
            Some(t) => self
                .handle
                .block_on(async { tokio::time::timeout(t, read).await })
                .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "no answer"))?,
        };
        match got {
            Ok(Some(n)) => Ok(n),
            Ok(None) => Ok(0),
            Err(e) => Err(io::Error::new(io::ErrorKind::ConnectionAborted, e)),
        }
    }
}

impl Write for StreamWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.handle
            .block_on(self.send.write(buf))
            .map_err(|e| io::Error::new(io::ErrorKind::ConnectionAborted, e))
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl StreamWriter {
    /// no more from this side
    pub fn finish(&mut self) {
        let _ = self.send.finish();
    }
}

impl Read for Stream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self.handle.block_on(self.recv.read(buf)) {
            Ok(Some(n)) => Ok(n),
            Ok(None) => Ok(0),
            Err(e) => Err(io::Error::new(io::ErrorKind::ConnectionAborted, e)),
        }
    }
}

impl Write for Stream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.handle
            .block_on(self.send.write(buf))
            .map_err(|e| io::Error::new(io::ErrorKind::ConnectionAborted, e))
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn a_direct_path_takes_over_from_a_route_however_close_their_round_trips() {
        assert!(switches(Some((true, ms(3))), (false, ms(2))));
        assert!(
            switches(Some((true, ms(3))), (false, ms(7))),
            "a slower direct path too: the route is through hosts that may go"
        );
    }

    #[test]
    fn a_route_never_takes_over_from_a_direct_path() {
        assert!(!switches(Some((false, ms(50))), (true, ms(1))));
    }

    #[test]
    fn between_direct_paths_only_one_5_ms_quicker_takes_over() {
        assert!(!switches(Some((false, ms(8))), (false, ms(4))));
        assert!(switches(Some((false, ms(9))), (false, ms(4))));
    }

    #[test]
    fn a_link_is_direct_on_its_selected_path_or_with_none_selected_on_a_direct_one() {
        assert_eq!(
            direct_rtt(&[(true, true, ms(2)), (false, false, ms(1))]),
            Some(ms(2))
        );
        assert_eq!(
            direct_rtt(&[(false, true, ms(9)), (true, false, ms(2))]),
            None,
            "the route carries it"
        );
        assert_eq!(
            direct_rtt(&[
                (true, false, ms(4)),
                (true, false, ms(3)),
                (false, false, ms(1))
            ]),
            Some(ms(3)),
            "nothing selected: glass's link with metal after metal restarted"
        );
        assert_eq!(direct_rtt(&[(false, false, ms(1))]), None);
        assert_eq!(direct_rtt(&[]), None);
    }

    #[test]
    fn with_no_path_in_use_the_best_is_taken() {
        assert!(switches(None, (true, ms(9))));
    }
}
