//! The wire format, the same on the socket between a client and its own `delishd` and on a QUIC stream between two
//! `delishd`s: each message a u32 LE length and the message in postcard. The server's first message is `Hello`; the
//! client's first is its request; a request that opens or attaches a session is followed by the session's messages
//! both ways until either side ends it.
//!
//! A host is named by the client as it is in `hosts` (or `.`, this machine); between `delishd`s, by key.

use std::io::{self, Read, Write};

use serde::{Deserialize, Serialize};

use crate::layout::{Edit, Lid, Node};

/// the protocol's number, a literal so the ALPN is built from it
macro_rules! protocol {
    () => {
        15
    };
}

pub const PROTOCOL: u32 = protocol!();
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
/// what delishd is built from, by build.rs: two releases with the same one have the same delishd
pub const DAEMON: &str = env!("DELISH_DAEMON");

/// delishd's version with its build, as its hello and `--version` give it: `0.20.0+<daemon>`
pub fn daemon_version() -> String {
    format!("{VERSION}+{DAEMON}")
}

/// the release a delishd version names, its build left off
pub fn release(version: &str) -> &str {
    version.split_once('+').map_or(version, |(r, _)| r)
}

/// the build a delishd version names; one from before builds were named is its release
pub fn daemon(version: &str) -> &str {
    version.split_once('+').map_or(version, |(_, d)| d)
}

/// the QUIC ALPN between two `delishd`s: requests on streams, routed packets as datagrams
pub const ALPN: &[u8] = concat!("delish/", protocol!()).as_bytes();

const MAX_MESSAGE: u32 = 16 << 20;

/// a session's id: random, unlike its name never changes
pub type Sid = [u8; 16];
/// a host's Ed25519 public key
pub type Key = [u8; 32];
/// a client's id: random, made once by each `delish`, the same when it resumes; its input is counted apart from
/// every other client's
pub type Cid = [u8; 16];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Size {
    pub rows: u16,
    pub cols: u16,
}

/// what to run, and on what: everything the host needs from the client, which the host never reads from its own env
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Spawn {
    pub size: Size,
    /// the login shell, with `argv[0]` (when there is one) as its `-c` command
    pub login: bool,
    pub stdin_tty: bool,
    pub stdout_tty: bool,
    pub stderr_tty: bool,
    pub cwd: String,
    pub argv: Vec<String>,
    pub env: Vec<(String, String)>,
}

impl Spawn {
    /// a session on pipes: any of the client's streams not a terminal. It has one client, cannot be attached to, and
    /// ends when its client goes
    pub fn pipes(&self) -> bool {
        !(self.stdin_tty && self.stdout_tty && self.stderr_tty)
    }
}

/// a session as the directory lists it
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub sid: Sid,
    pub name: String,
    pub host: Key,
    /// the program and its arguments, joined with spaces
    pub command: String,
    pub cwd: String,
    /// unix seconds
    pub started: u64,
    pub clients: u32,
    pub pipes: bool,
}

/// a layout as the directory lists it
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LayoutEntry {
    pub lid: Lid,
    pub name: String,
    /// its owner
    pub host: Key,
    /// the apps joined to it
    pub apps: u32,
    pub tabs: u32,
    /// its panes' sessions, in order, one for each pane
    pub sids: Vec<Sid>,
    /// unix seconds, when an app last left it or it was made
    pub used: u64,
}

/// where a client that lost its stream picks its session up again
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Resume {
    pub sid: Sid,
    /// the session's host, as `Attached` gave it: a resume goes there, whether or not the directory still lists it
    pub host: Key,
    /// how much output (stdout and stderr counted together) the client has
    pub output: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Msg {
    /// the server's first message
    Hello {
        protocol: u32,
        version: String,
    },

    // requests: a client's first message
    /// a new session named `name` (a dish's when none) on `host` (this machine when none), attached
    Open {
        name: Option<String>,
        host: Option<String>,
        spawn: Spawn,
        client: Cid,
    },
    /// a running session, found by name (or, resuming, by sid) wherever it is
    Attach {
        name: String,
        host: Option<String>,
        size: Size,
        /// open it with this if no session has the name (`attach -c`)
        create: Option<(Option<String>, Spawn)>,
        /// detach every other client first
        exclusive: bool,
        resume: Option<Resume>,
        client: Cid,
        /// the session by its sid on its host, as a layout's pane holds it, in place of its name
        sid: Option<(Sid, Key)>,
    },
    List,
    /// each session by its name, on its host when given
    Close {
        sessions: Vec<(String, Option<String>)>,
    },
    Detach {
        sessions: Vec<(String, Option<String>)>,
    },
    /// the session `name` (on `host` when given) called `to`, a name no other session on its host has
    Rename {
        name: String,
        host: Option<String>,
        to: String,
    },
    /// close the sessions with no client (`detached`), or every session: from a client, on these hosts (every host
    /// with a session when empty); from another `delishd`, on this one, `hosts` empty
    CloseEvery {
        hosts: Vec<String>,
        detached: bool,
    },
    Route {
        host: String,
    },
    Ping {
        host: String,
    },
    /// the layout `name` (on `host` when given), or the part of it `path` names, joined: its tree now and on every
    /// change, until either side ends it. `lid` names it whatever it is called now, as a window that had it joins it
    /// again
    LayoutJoin {
        name: String,
        host: Option<String>,
        path: Vec<String>,
        lid: Option<Lid>,
    },
    /// a new layout named `name` (a dish's when none) on `host` (this machine when none), holding `root` (a fork's)
    /// or nothing, joined
    LayoutNew {
        name: Option<String>,
        host: Option<String>,
        root: Option<Node>,
    },
    LayoutClose {
        name: String,
        host: Option<String>,
    },
    /// the layout `name` (on `host` when given) called `to`, unique on its host
    LayoutRename {
        name: String,
        host: Option<String>,
        to: String,
    },

    // answers to requests
    Error(String),
    Sessions {
        entries: Vec<Entry>,
        unreachable: Vec<(String, String)>,
        /// the answering host's own name, for its own sessions
        here: String,
        /// each entry's host, by key, as the answering host names it
        names: Vec<(Key, String)>,
        layouts: Vec<LayoutEntry>,
        /// the hosts whose sessions and layouts the answering host holds, its own among them
        heard: Vec<Key>,
    },
    /// what a close or detach did, one line each, and whether everything named was found
    Done {
        lines: Vec<String>,
        ok: bool,
    },
    /// a route's hosts after this one, each with its round trip in ms
    Routed {
        hops: Vec<(String, u32)>,
    },

    // a session, server to client
    /// the session the client is now attached to, and how much of the client's input it has
    Attached {
        sid: Sid,
        name: String,
        host: String,
        key: Key,
        pipes: bool,
        input: u64,
    },
    Output {
        offset: u64,
        stderr: bool,
        data: Vec<u8>,
    },
    /// the screen as it is, at `offset`: what a client too far behind (or new) gets instead of what it missed
    Redraw {
        offset: u64,
        data: Vec<u8>,
    },
    /// the session has this much of the client's input
    InputAck {
        input: u64,
    },
    Exit {
        code: i32,
    },
    Closed {
        by: String,
    },
    Detached {
        why: String,
    },
    Renamed {
        name: String,
    },
    /// output came while the client's pane was hidden: once, until it is hidden again
    Activity,
    /// the client's own `delishd` lost the stream to the session's host: resume
    Lost {
        why: String,
    },

    // a layout, owner to app
    /// the layout joined, or the part of it, as it is now: the first answer to a join, and every change after
    Layout {
        lid: Lid,
        name: String,
        host: String,
        key: Key,
        /// how many changes it has had
        version: u64,
        root: Option<Node>,
        /// how many of this app's edits the owner has taken, made or refused, so the app knows the view its edit made
        done: u64,
    },
    /// an edit of this app's that could not be made, and why
    Unedited {
        why: String,
        edit: Edit,
    },

    // a layout, app to owner
    LayoutEdit(Edit),

    // a session, client to server
    Input {
        offset: u64,
        data: Vec<u8>,
    },
    Resize(Size),
    Eof,
    OutputAck {
        output: u64,
    },
    /// the client's pane hidden (a tab not shown) or shown again
    Hidden(bool),
    /// mouse events from this client's terminal, as it reports them (SGR)
    Mouse {
        data: Vec<u8>,
    },
    DetachMe,
    CloseIt,
}

impl Msg {
    pub fn hello() -> Msg {
        Msg::Hello {
            protocol: PROTOCOL,
            version: daemon_version(),
        }
    }

    pub fn encode(&self) -> Vec<u8> {
        let body = postcard::to_allocvec(self).expect("a message always serializes");
        let mut out = Vec::with_capacity(4 + body.len());
        out.extend_from_slice(&(body.len() as u32).to_le_bytes());
        out.extend_from_slice(&body);
        out
    }

    pub fn decode(body: &[u8]) -> io::Result<Msg> {
        postcard::from_bytes(body).map_err(|e| bad(&format!("a message that does not decode: {e}")))
    }
}

pub fn write(w: &mut impl Write, m: &Msg) -> io::Result<()> {
    w.write_all(&m.encode())?;
    w.flush()
}

/// the next message, or none at a clean end between messages
pub fn read(r: &mut impl Read) -> io::Result<Option<Msg>> {
    let mut head = [0u8; 4];
    match r.read_exact(&mut head) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    }
    let len = u32::from_le_bytes(head);
    if len > MAX_MESSAGE {
        return Err(bad("message too large"));
    }
    let mut body = vec![0u8; len as usize];
    r.read_exact(&mut body)?;
    Msg::decode(&body).map(Some)
}

/// the server's hello, checked: another protocol is refused with which side to update
pub fn check_hello(m: Option<Msg>) -> Result<String, String> {
    match m {
        Some(Msg::Hello { protocol, version }) if protocol == PROTOCOL => Ok(version),
        Some(Msg::Hello { protocol, version }) => Err(format!(
            "delishd is {} and speaks protocol {protocol}, this delish is {VERSION} and speaks {PROTOCOL}: update delish on every machine, then restart delishd",
            release(&version)
        )),
        Some(_) => Err("delishd did not say hello".into()),
        None => Err("delishd closed the connection before answering".into()),
    }
}

pub fn bad(msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spawn() -> Spawn {
        Spawn {
            size: Size {
                rows: 40,
                cols: 120,
            },
            login: false,
            stdin_tty: true,
            stdout_tty: true,
            stderr_tty: false,
            cwd: "/home/x".into(),
            argv: vec!["nu".into(), "-c".into(), "print ünï".into()],
            env: vec![("TERM".into(), "xterm-256color".into())],
        }
    }

    #[test]
    fn the_alpn_names_the_protocol() {
        assert_eq!(ALPN, format!("delish/{PROTOCOL}").as_bytes());
    }

    #[test]
    fn messages_round_trip_through_a_stream() {
        let msgs = vec![
            Msg::hello(),
            Msg::Open {
                name: Some("gumbo".into()),
                host: Some("stone".into()),
                spawn: spawn(),
                client: [3; 16],
            },
            Msg::Output {
                offset: 1 << 40,
                stderr: true,
                data: vec![0, 255, 10],
            },
            Msg::Exit { code: -1 },
        ];
        let mut wire = Vec::new();
        for m in &msgs {
            write(&mut wire, m).unwrap();
        }
        let mut r = &wire[..];
        for m in &msgs {
            assert_eq!(read(&mut r).unwrap().as_ref(), Some(m));
        }
        assert_eq!(read(&mut r).unwrap(), None);
    }

    #[test]
    fn a_stream_cut_inside_a_message_is_an_error_not_an_end() {
        let wire = Msg::Exit { code: 3 }.encode();
        assert!(read(&mut &wire[..wire.len() - 1]).is_err());
    }

    #[test]
    fn a_session_is_on_pipes_unless_every_stream_is_a_terminal() {
        let mut s = spawn();
        assert!(s.pipes());
        s.stderr_tty = true;
        assert!(!s.pipes());
    }

    #[test]
    fn another_protocol_is_refused_with_both_versions() {
        let e = check_hello(Some(Msg::Hello {
            protocol: 6,
            version: "0.8.0".into(),
        }))
        .unwrap_err();
        assert!(e.contains("0.8.0") && e.contains(VERSION), "{e}");
        assert_eq!(check_hello(Some(Msg::hello())).unwrap(), daemon_version());
    }

    #[test]
    fn a_delishd_version_names_its_release_and_its_build() {
        assert_eq!(release("0.20.0+0123abcd"), "0.20.0");
        assert_eq!(daemon("0.20.0+0123abcd"), "0123abcd");
        assert_eq!((release("0.19.0"), daemon("0.19.0")), ("0.19.0", "0.19.0"));
        assert_eq!(daemon(&daemon_version()), DAEMON);
    }
}
