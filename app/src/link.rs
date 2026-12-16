//! One pane's stream to its session, through this machine's `delishd`: joined, read on a thread of its own, its
//! output acknowledged, its input counted.

use std::io;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use delish::client::{Incoming, Outgoing, Step};
use delish::msg::{self, Cid, Msg, Size, Spawn};
use delish::sock::{self, Stream};

/// what the session sends, for the pane
pub enum Heard {
    Output(Vec<u8>),
    /// the session is gone from this pane, and why
    Ended(String),
}

/// what a pane joins: a session by name, or a new login shell on a host
pub enum Target {
    Name {
        name: String,
        host: Option<String>,
    },
    New {
        host: Option<String>,
    },
    /// a new session running a command, by the login shell
    Run {
        name: Option<String>,
        host: Option<String>,
        command: String,
    },
}

pub struct Joined {
    pub name: String,
    pub host: String,
    pub link: Link,
    pub heard: smol::channel::Receiver<Heard>,
}

/// the writing half, and the input sent so far
pub struct Link {
    stream: Arc<Mutex<Stream>>,
    out: Outgoing,
}

impl Link {
    pub fn input(&mut self, data: &[u8]) {
        let m = self.out.input(data);
        self.send(&m);
    }

    pub fn send(&self, m: &Msg) {
        let _ = msg::write(&mut *self.stream.lock().unwrap(), m);
    }
}

/// a client id of the pane's own: each pane is a client of its session
fn cid() -> Cid {
    use std::hash::{BuildHasher, Hasher};
    let mut out = [0u8; 16];
    for half in out.chunks_mut(8) {
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u8(0);
        half.copy_from_slice(&h.finish().to_le_bytes());
    }
    out
}

fn spawn(size: Size, argv: Vec<String>) -> Spawn {
    Spawn {
        size,
        login: true,
        stdin_tty: true,
        stdout_tty: true,
        stderr_tty: true,
        cwd: String::new(),
        argv,
        env: vec![
            ("TERM".into(), "xterm-256color".into()),
            ("COLORTERM".into(), "truecolor".into()),
        ],
    }
}

pub fn join(target: Target, size: Size) -> Result<Joined, String> {
    let request = match target {
        Target::Name { name, host } => Msg::Attach {
            name,
            host: host.clone(),
            size,
            create: Some((host, spawn(size, Vec::new()))),
            exclusive: false,
            resume: None,
            client: cid(),
        },
        Target::New { host } => Msg::Open {
            name: None,
            host,
            spawn: spawn(size, Vec::new()),
            client: cid(),
        },
        Target::Run {
            name,
            host,
            command,
        } => Msg::Open {
            name,
            host,
            spawn: spawn(size, vec![command]),
            client: cid(),
        },
    };
    let mut stream = sock::connect().map_err(|e| format!("no delishd here: {e}"))?;
    msg::check_hello(msg::read(&mut stream).map_err(|e| e.to_string())?)?;
    msg::write(&mut stream, &request).map_err(|e| e.to_string())?;
    let (name, host, input) = match msg::read(&mut stream).map_err(|e| e.to_string())? {
        Some(Msg::Attached {
            name, host, input, ..
        }) => (name, host, input),
        Some(Msg::Error(why) | Msg::Lost { why }) => return Err(why),
        other => return Err(format!("delishd answered with {other:?}")),
    };
    let reader = stream.try_clone().map_err(|e| e.to_string())?;
    let stream = Arc::new(Mutex::new(stream));
    let (tx, heard) = smol::channel::unbounded();
    let acks = stream.clone();
    let session = name.clone();
    std::thread::spawn(move || read(reader, session, acks, tx));
    Ok(Joined {
        name,
        host,
        link: Link {
            stream,
            out: Outgoing::starting_at(input),
        },
        heard,
    })
}

fn read(
    mut reader: Stream,
    name: String,
    acks: Arc<Mutex<Stream>>,
    tx: smol::channel::Sender<Heard>,
) {
    let mut inc = Incoming::new(name);
    let mut said = Vec::new();
    let why = loop {
        let m = match msg::read(&mut reader) {
            Ok(Some(m)) => m,
            Ok(None) => break "delishd closed the stream".to_string(),
            Err(e) => break e.to_string(),
        };
        let now = Instant::now();
        let mut end = None;
        for step in inc.handle(m, now) {
            match step {
                Step::Stdout(data) | Step::Stderr(data) => {
                    let _ = tx.send_blocking(Heard::Output(data));
                }
                Step::Say(s) | Step::Tell(s) => said.push(s),
                Step::Lost => end = Some("lost the stream".to_string()),
                Step::Done(code) => end = Some(format!("ended with {code}")),
                Step::Acked(_) => {}
            }
        }
        if let Some(ack) = inc.ack_due(now) {
            let _ = msg::write(&mut *acks.lock().unwrap(), &ack);
        }
        if let Some(e) = end {
            break if said.is_empty() { e } else { said.join("; ") };
        }
    };
    let _ = tx.send_blocking(Heard::Ended(why));
}

/// every session in the graph, as `list` asks for them
pub struct Graph {
    pub entries: Vec<msg::Entry>,
    /// each entry's host, by key
    pub names: Vec<(msg::Key, String)>,
    /// the answering host's own name
    pub here: String,
}

pub fn list() -> io::Result<Graph> {
    let mut stream = sock::connect()?;
    msg::check_hello(msg::read(&mut stream)?).map_err(io::Error::other)?;
    msg::write(&mut stream, &Msg::List)?;
    match msg::read(&mut stream)? {
        Some(Msg::Sessions {
            entries,
            names,
            here,
            ..
        }) => Ok(Graph {
            entries,
            names,
            here,
        }),
        other => Err(io::Error::other(format!("delishd answered with {other:?}"))),
    }
}
