//! What a server proves and trusts, in `~/.delish`, the same on every platform: `key`, this machine's private key,
//! made on first use and never sent anywhere; `hosts`, the other machines this one works with, each a name, the key
//! it must prove and, for an anchor, where it is; `config`, where this server listens, whether it looks for hosts on
//! the LAN, what it is called and whether shells get prompt marks. Keys are iroh's Ed25519: a public key is written as iroh shows it, 64 lowercase hex
//! characters, and the private one in `key` as its 32 secret bytes in the same hex.

use std::io;
use std::net::{SocketAddr, ToSocketAddrs, UdpSocket};
use std::path::PathBuf;

use crate::sock;

pub use crate::msg::Key;

pub const DEFAULT_PORT: u16 = 7397;

/// a public key as `delish key` prints it and the files hold it
pub fn show(key: &Key) -> String {
    match iroh::PublicKey::from_bytes(key) {
        Ok(k) => k.to_string(),
        Err(_) => hex(key),
    }
}

/// a public key as shown, and one that is a point on the curve
pub fn parse(s: &str) -> Option<Key> {
    s.parse::<iroh::PublicKey>().ok().map(|k| *k.as_bytes())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn path(name: &str) -> PathBuf {
    sock::dir().join(name)
}

fn private(file: &std::path::Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o600))?;
    }
    let _ = file;
    Ok(())
}

/// this machine's private key, made the first time it is asked for
pub fn mine() -> io::Result<iroh::SecretKey> {
    key_at(&path("key"))
}

fn key_at(file: &std::path::Path) -> io::Result<iroh::SecretKey> {
    match std::fs::read_to_string(file) {
        Ok(s) => {
            let s = s.trim().to_ascii_lowercase();
            let valid = s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit());
            match valid.then(|| s.parse::<iroh::SecretKey>()) {
                Some(Ok(key)) => Ok(key),
                _ => Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!(
                        "{} is not an Ed25519 key (64 hex characters), as an older delish's was not: remove it to make a new one",
                        file.display()
                    ),
                )),
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            let key = iroh::SecretKey::generate();
            if let Some(dir) = file.parent() {
                std::fs::create_dir_all(dir)?;
            }
            let tmp = file.with_extension("new");
            std::fs::write(&tmp, hex(&key.to_bytes()) + "\n")?;
            private(&tmp)?;
            std::fs::rename(&tmp, file)?;
            Ok(key)
        }
        Err(e) => Err(e),
    }
}

/// this machine's public key
pub fn public() -> io::Result<Key> {
    Ok(*mine()?.public().as_bytes())
}

/// another machine this one works with: it may connect, gossip, run sessions here and be routed for, and this one
/// dials and reaches it. mDNS finds it when it is on this machine's network; `address` (`host` or `host:port`) makes
/// it an anchor: a host this machine reaches across networks, where mDNS cannot find it. The anchor is where this
/// machine joins the graph, and the graph's announcements and routes reach the other hosts from there
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Host {
    pub name: String,
    pub key: Key,
    pub address: Option<String>,
}

impl Host {
    /// where it is dialed: `address`, or this host's name in it when it is a domain alone (`.lan`, `.lan:7397`)
    pub fn anchor(&self) -> Option<String> {
        self.address.as_ref().map(|a| {
            if a.starts_with('.') {
                format!("{}{a}", self.name)
            } else {
                a.clone()
            }
        })
    }
}

/// a file of whitespace separated fields, one entry a line; `#` starts a comment
fn lines(name: &str) -> Vec<Vec<String>> {
    read_lines(name).unwrap_or_default()
}

/// as `lines`, but a file that cannot be read, missing or not, is an error and not empty
fn read_lines(name: &str) -> io::Result<Vec<Vec<String>>> {
    Ok(std::fs::read_to_string(path(name))?
        .lines()
        .map(|l| l.split('#').next().unwrap_or(""))
        .map(|l| l.split_whitespace().map(String::from).collect::<Vec<_>>())
        .filter(|f| !f.is_empty())
        .collect())
}

fn write_lines(name: &str, rows: impl Iterator<Item = String>) -> io::Result<()> {
    std::fs::create_dir_all(sock::dir())?;
    let file = path(name);
    let tmp = file.with_extension("new");
    std::fs::write(&tmp, rows.map(|r| r + "\n").collect::<String>())?;
    std::fs::rename(&tmp, &file)
}

/// `<name> <key> [address[:port]]`
pub fn hosts() -> Vec<Host> {
    lines("hosts").iter().filter_map(|f| host_line(f)).collect()
}

/// the hosts file's hosts, or why it cannot be read
pub fn read_hosts() -> io::Result<Vec<Host>> {
    Ok(read_lines("hosts")?
        .iter()
        .filter_map(|f| host_line(f))
        .collect())
}

fn host_line(fields: &[String]) -> Option<Host> {
    match fields {
        [name, key] => Some((name, key, None)),
        [name, key, address] => Some((name, key, Some(address.clone()))),
        _ => None,
    }
    .and_then(|(name, key, address)| {
        Some(Host {
            name: name.clone(),
            key: parse(key)?,
            address,
        })
    })
}

pub fn write_hosts(hosts: &[Host]) -> io::Result<()> {
    write_lines(
        "hosts",
        hosts.iter().map(|p| match &p.address {
            Some(a) => format!("{} {} {a}", p.name, show(&p.key)),
            None => format!("{} {}", p.name, show(&p.key)),
        }),
    )
}

fn config(key: &str) -> Option<String> {
    lines("config")
        .into_iter()
        .find_map(|f| match f.as_slice() {
            [k, v] if k == key => Some(v.clone()),
            _ => None,
        })
}

/// where this server listens for other hosts: config's `listen`, or every address on the default port
pub fn listen() -> SocketAddr {
    config("listen")
        .and_then(|v| v.parse().ok())
        .unwrap_or_else(|| default_listen(UdpSocket::bind("[::]:0").is_ok()))
}

fn default_listen(ipv6: bool) -> SocketAddr {
    if ipv6 {
        SocketAddr::from(([0u16; 8], DEFAULT_PORT))
    } else {
        SocketAddr::from(([0u8; 4], DEFAULT_PORT))
    }
}

/// config's `name`: what this machine calls itself to the others, its host name when unset
pub fn name() -> Option<String> {
    config("name")
}

/// whether this server looks for hosts on the LAN: on, unless config says `mdns off`
pub fn mdns() -> bool {
    config("mdns").is_none_or(|v| !v.eq_ignore_ascii_case("off"))
}

/// whether an interactive zsh or pwsh gets delish's prompt marks: on, unless config says `marks off`
pub fn marks() -> bool {
    config("marks").is_none_or(|v| !v.eq_ignore_ascii_case("off"))
}

/// a host's name or address and its port, the default one when it names none
fn split_port(address: &str) -> (&str, u16) {
    let port = |p: &str| p.parse::<u16>().ok();
    if let Some(rest) = address.strip_prefix('[') {
        return match rest.split_once(']') {
            Some((h, "")) => (h, DEFAULT_PORT),
            Some((h, p)) => (
                h,
                p.strip_prefix(':').and_then(port).unwrap_or(DEFAULT_PORT),
            ),
            None => (address, DEFAULT_PORT),
        };
    }
    match address.rsplit_once(':') {
        Some((h, p)) if !h.contains(':') => port(p).map_or((address, DEFAULT_PORT), |p| (h, p)),
        _ => (address, DEFAULT_PORT),
    }
}

/// a host's addresses through the system's resolver, none when it does not resolve
pub fn resolve(address: &str) -> Vec<SocketAddr> {
    let (host, port) = split_port(address);
    (host, port)
        .to_socket_addrs()
        .map(|a| a.collect())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a_key() -> Key {
        *iroh::SecretKey::generate().public().as_bytes()
    }

    #[test]
    fn a_key_shown_parses_back_to_itself() {
        let k = a_key();
        let shown = show(&k);
        assert_eq!(shown.len(), 64);
        assert_eq!(parse(&shown), Some(k));
        assert_eq!(parse(&format!("  {shown}\n")), None, "a key is one word");
    }

    #[test]
    fn what_is_not_a_public_key_is_refused() {
        assert!(parse("not a key").is_none());
        assert!(parse("").is_none());
        assert!(parse(&"ab".repeat(31)).is_none(), "a key is 32 bytes");
        assert!(parse("AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=").is_none());
        // a y coordinate that is on no point of the curve
        assert!(parse(&format!("02{}", "00".repeat(31))).is_none());
    }

    #[test]
    fn a_private_key_is_made_once_kept_in_hex_and_private() {
        let dir = std::env::temp_dir().join(format!("delish-key-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let file = dir.join("key");
        let made = key_at(&file).unwrap();
        let text = std::fs::read_to_string(&file).unwrap();
        assert_eq!(text.trim(), hex(&made.to_bytes()));
        assert_eq!(text.trim().len(), 64);
        assert_eq!(key_at(&file).unwrap().to_bytes(), made.to_bytes());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&file).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_old_noise_key_is_refused_with_how_to_make_a_new_one() {
        let dir = std::env::temp_dir().join(format!("delish-oldkey-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("key");
        let old = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=\n";
        std::fs::write(&file, old).unwrap();
        let e = key_at(&file).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::InvalidData);
        assert!(e.to_string().contains("remove it to make a new one"), "{e}");
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            old,
            "it is not replaced"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_hosts_line_has_a_name_a_key_and_maybe_an_address() {
        let k = show(&a_key());
        let fields = |s: &str| s.split_whitespace().map(String::from).collect::<Vec<_>>();
        let without = host_line(&fields(&format!("glass {k}"))).unwrap();
        assert_eq!((without.name.as_str(), without.address), ("glass", None));
        let with = host_line(&fields(&format!("felt {k} metal.lan:7392"))).unwrap();
        assert_eq!(with.address.as_deref(), Some("metal.lan:7392"));
        assert_eq!(with.key, parse(&k).unwrap());
        assert!(
            host_line(&fields(
                "glass glass.lan AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA="
            ))
            .is_none()
        );
        assert!(host_line(&fields(&format!("glass {k} a b"))).is_none());
        assert!(host_line(&fields("glass")).is_none());
    }

    #[test]
    fn a_domain_alone_is_the_hosts_name_in_it() {
        let k = show(&a_key());
        let anchor = |address: &str| {
            host_line(&["stone".into(), k.clone(), address.into()])
                .unwrap()
                .anchor()
        };
        assert_eq!(anchor(".lan").as_deref(), Some("stone.lan"));
        assert_eq!(anchor(".lan:7392").as_deref(), Some("stone.lan:7392"));
        assert_eq!(anchor("metal.lan").as_deref(), Some("metal.lan"));
        assert_eq!(anchor("10.8.0.2").as_deref(), Some("10.8.0.2"));
        assert_eq!(
            host_line(&["stone".into(), k.clone()]).unwrap().anchor(),
            None
        );
    }

    #[test]
    fn an_address_gets_the_default_port_when_it_names_none() {
        assert_eq!(split_port("glass.lan"), ("glass.lan", 7397));
        assert_eq!(split_port("metal.lan:7392"), ("metal.lan", 7392));
        assert_eq!(split_port("[::1]:9"), ("::1", 9));
        assert_eq!(split_port("[::1]"), ("::1", 7397));
        assert_eq!(split_port("fe80::1"), ("fe80::1", 7397));
        assert_eq!(split_port("192.168.0.30"), ("192.168.0.30", 7397));
        assert_eq!(resolve("127.0.0.1:9"), vec!["127.0.0.1:9".parse().unwrap()]);
        assert_eq!(resolve("127.0.0.1")[0].port(), DEFAULT_PORT);
        assert!(resolve("no-such-host.invalid").is_empty());
    }

    #[test]
    fn it_listens_on_every_address_of_the_family_the_system_has() {
        assert_eq!(default_listen(true).to_string(), "[::]:7397");
        assert_eq!(default_listen(false).to_string(), "0.0.0.0:7397");
    }
}
