//! Hosts on the same network, found by mDNS: this host advertises its key and port, and hears the others', on every
//! IPv4 interface it has, so a host on two networks (metal, on the LAN and its guests' network) finds the hosts on both.
//! The interfaces are looked at again every few seconds, and the advertising starts again when they change.

use std::collections::BTreeSet;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use swarm_discovery::{Discoverer, IpClass};
use tokio::runtime::Handle;

use crate::msg::Key;

/// the mDNS service name: `_delish._udp.local`
const SERVICE: &str = "delish";
const LOOK_EVERY: Duration = Duration::from_secs(5);
/// how often the hosts on a network, between them, ask who is there: no more talkative than other cluster tools' own
/// heartbeats. swarm-discovery's `new_interactive` asks every 0.7 seconds
const CADENCE: Duration = Duration::from_secs(5);
/// the answers a second the hosts on a network aim for, between them
const RESPONSE_RATE: f32 = 1.0;

/// what was heard: a host's key and the addresses it advertised, or that it went away (no addresses)
pub type Found = Arc<dyn Fn(Key, Vec<SocketAddr>) + Send + Sync>;

/// advertises `me` on `port` and tells `found` of every host heard, for as long as the runtime runs
pub fn start(handle: &Handle, me: Key, port: u16, found: Found) {
    let h = handle.clone();
    handle.spawn(async move {
        let mut running: Option<(BTreeSet<Ipv4Addr>, swarm_discovery::DropGuard)> = None;
        loop {
            let now = interfaces();
            if running.as_ref().is_none_or(|(had, _)| *had != now) {
                // the old one is stopped first: two would answer for the same name
                running = None;
                if !now.is_empty() {
                    match spawn(&h, &me, port, &now, found.clone()) {
                        Ok(guard) => running = Some((now, guard)),
                        Err(e) => crate::server::log(&format!("mdns: {e}")),
                    }
                }
            }
            tokio::time::sleep(LOOK_EVERY).await;
        }
    });
}

fn spawn(
    handle: &Handle,
    me: &Key,
    port: u16,
    on: &BTreeSet<Ipv4Addr>,
    found: Found,
) -> Result<swarm_discovery::DropGuard, String> {
    // a DNS label holds 63 characters: the key in hex is 64, so the name is its z-base-32, as iroh writes it
    let mine = iroh::PublicKey::from_bytes(me)
        .map_err(|e| e.to_string())?
        .to_z32();
    Discoverer::new(SERVICE.into(), mine.clone())
        .with_cadence(CADENCE)
        .with_response_rate(RESPONSE_RATE)
        .with_addrs(port, on.iter().map(|a| IpAddr::V4(*a)))
        .with_multicast_interfaces_v4(on.iter().copied().collect())
        .with_ip_class(IpClass::V4Only)
        .with_callback(move |id: &str, peer: &swarm_discovery::Peer| {
            if id == mine {
                return;
            }
            let Ok(key) = iroh::PublicKey::from_z32(id) else {
                return;
            };
            let key = *key.as_bytes();
            let addrs = if peer.is_expiry() {
                Vec::new()
            } else {
                peer.addrs()
                    .iter()
                    .map(|(ip, port)| SocketAddr::new(*ip, *port))
                    .collect()
            };
            found(key, addrs);
        })
        .spawn(handle)
        .map_err(|e| format!("cannot advertise on {on:?}: {e}"))
}

/// every IPv4 address of every interface that is up, but loopback
fn interfaces() -> BTreeSet<Ipv4Addr> {
    netdev::get_interfaces()
        .into_iter()
        .filter(|i| i.is_up() && !i.is_loopback())
        .flat_map(|i| i.ipv4.into_iter().map(|n| n.addr()))
        .filter(|a| !a.is_loopback() && !a.is_link_local())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    // swarm-discovery's rate limiting works only when the cadence in seconds times the response rate is over 1
    #[test]
    fn cadence_and_response_rate_suit_the_rate_limiting() {
        assert!(CADENCE.as_secs_f32() * RESPONSE_RATE > 1.0);
    }
}
