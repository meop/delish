//! One pane's stream to its session, through this machine's `delishd`: joined, read on a thread of its own, its
//! output acknowledged, its input counted and kept, and picked up again where it was when the stream is lost.

use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use delish::client::{Incoming, Outgoing, Step};
use delish::msg::{self, Cid, Key, Msg, Resume, Sid, Size, Spawn};
use delish::sock::{self, Stream};

/// the first wait before a resume, and the longest
const RETRY: (Duration, Duration) = (Duration::from_millis(250), Duration::from_secs(2));
/// how long a resume waits for `delishd`'s answers
const ANSWER_WITHIN: Duration = Duration::from_secs(10);

/// what the session sends, for the pane
pub enum Heard {
    Output(Vec<u8>),
    /// the stream is lost, and the pane is trying to pick its session up again
    Down,
    /// the session picked up again where the pane left it
    Back,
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

/// what the pane and its reading thread share: the stream, swapped for a new one on a resume, the input kept for a
/// resend, the size a resume asks for, and whether the pane has left. `order` keeps the pane's messages behind a
/// resend; the reading thread's acknowledgements take only `stream`, so they go on while a resend waits on the session
struct Shared {
    order: Mutex<()>,
    stream: Mutex<Stream>,
    out: Mutex<Outgoing>,
    size: Mutex<Size>,
    client: Cid,
    left: AtomicBool,
}

/// the writing half
pub struct Link {
    shared: Arc<Shared>,
}

impl Link {
    pub fn input(&self, data: &[u8]) {
        let m = self.shared.out.lock().unwrap().input(data);
        self.send(&m);
    }

    pub fn resize(&self, size: Size) {
        *self.shared.size.lock().unwrap() = size;
        self.send(&Msg::Resize(size));
    }

    pub fn mouse(&self, data: Vec<u8>) {
        self.send(&Msg::Mouse { data });
    }

    /// leave the session running; a lost stream is not picked up again after this
    pub fn leave(&self) {
        self.shared.left.store(true, Ordering::SeqCst);
        self.send(&Msg::DetachMe);
    }

    /// a write to a lost stream fails, and what it held is resent from what is kept
    fn send(&self, m: &Msg) {
        let _order = self.shared.order.lock().unwrap();
        let _ = msg::write(&mut *self.shared.stream.lock().unwrap(), m);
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
    let client = cid();
    let request = match target {
        Target::Name { name, host } => Msg::Attach {
            name,
            host: host.clone(),
            size,
            create: Some((host, spawn(size, Vec::new()))),
            exclusive: false,
            resume: None,
            client,
        },
        Target::New { host } => Msg::Open {
            name: None,
            host,
            spawn: spawn(size, Vec::new()),
            client,
        },
        Target::Run {
            name,
            host,
            command,
        } => Msg::Open {
            name,
            host,
            spawn: spawn(size, vec![command]),
            client,
        },
    };
    let mut stream = sock::connect().map_err(|e| format!("no delishd here: {e}"))?;
    msg::check_hello(msg::read(&mut stream).map_err(|e| e.to_string())?)?;
    msg::write(&mut stream, &request).map_err(|e| e.to_string())?;
    let (sid, key, name, host, input) = match msg::read(&mut stream).map_err(|e| e.to_string())? {
        Some(Msg::Attached {
            sid,
            key,
            name,
            host,
            input,
            ..
        }) => (sid, key, name, host, input),
        Some(Msg::Error(why) | Msg::Lost { why }) => return Err(why),
        other => return Err(format!("delishd answered with {other:?}")),
    };
    let reader = stream.try_clone().map_err(|e| e.to_string())?;
    let shared = Arc::new(Shared {
        order: Mutex::new(()),
        stream: Mutex::new(stream),
        out: Mutex::new(Outgoing::starting_at(input)),
        size: Mutex::new(size),
        client,
        left: AtomicBool::new(false),
    });
    let (tx, heard) = smol::channel::unbounded();
    let session = Session {
        sid,
        key,
        shared: shared.clone(),
        tx,
    };
    let first = name.clone();
    std::thread::spawn(move || session.run(reader, first));
    Ok(Joined {
        name,
        host,
        link: Link { shared },
        heard,
    })
}

/// the reading half: the session's output to the pane, and its stream picked up again when lost
struct Session {
    sid: Sid,
    key: Key,
    shared: Arc<Shared>,
    tx: smol::channel::Sender<Heard>,
}

/// how a stream ended
enum Gone {
    /// the session is done with this pane, and why
    Ended(String),
    /// the stream was lost under the session
    Lost,
}

impl Session {
    fn run(self, mut reader: Stream, name: String) {
        let mut inc = Incoming::new(name);
        loop {
            let lost = match self.pump(&mut reader, &mut inc) {
                Gone::Ended(why) => why,
                Gone::Lost if self.shared.left.load(Ordering::SeqCst) => "left".to_string(),
                Gone::Lost => {
                    if self.tx.send_blocking(Heard::Down).is_err() {
                        return;
                    }
                    match self.resume(&mut inc) {
                        Ok(r) => {
                            reader = r;
                            if self.tx.send_blocking(Heard::Back).is_err() {
                                return;
                            }
                            continue;
                        }
                        Err(why) => why,
                    }
                }
            };
            let _ = self.tx.send_blocking(Heard::Ended(lost));
            return;
        }
    }

    /// the session's messages until the stream ends
    fn pump(&self, reader: &mut Stream, inc: &mut Incoming) -> Gone {
        let mut said = Vec::new();
        loop {
            let m = match msg::read(reader) {
                Ok(Some(m)) => m,
                Ok(None) | Err(_) => return Gone::Lost,
            };
            let now = Instant::now();
            let mut end = None;
            for step in inc.handle(m, now) {
                match step {
                    Step::Stdout(data) | Step::Stderr(data) => {
                        if self.tx.send_blocking(Heard::Output(data)).is_err() {
                            return Gone::Ended("the pane is gone".into());
                        }
                    }
                    Step::Say(s) | Step::Tell(s) => said.push(s),
                    Step::Lost => return Gone::Lost,
                    Step::Done(code) => end = Some(format!("ended with {code}")),
                    Step::Acked(input) => self.shared.out.lock().unwrap().acked(input),
                }
            }
            if let Some(ack) = inc.ack_due(now) {
                let _ = msg::write(&mut *self.shared.stream.lock().unwrap(), &ack);
            }
            if let Some(e) = end {
                return Gone::Ended(if said.is_empty() { e } else { said.join("; ") });
            }
        }
    }

    /// tries until the session is back, from the output the pane has, or `delishd` says it cannot be: the new stream
    /// replaces the lost one, and the input the session lacks is sent again on it before anything newer
    fn resume(&self, inc: &mut Incoming) -> Result<Stream, String> {
        let mut wait = RETRY.0;
        loop {
            std::thread::sleep(wait);
            if self.shared.left.load(Ordering::SeqCst) {
                return Err("left".into());
            }
            if self.tx.is_closed() {
                return Err("the pane is gone".into());
            }
            match self.dial(inc) {
                Ok(Some((mut stream, input))) => {
                    let reader = match stream.try_clone() {
                        Ok(r) => r,
                        Err(e) => {
                            let _ = msg::write(&mut stream, &Msg::DetachMe);
                            return Err(e.to_string());
                        }
                    };
                    // the pane's messages wait until the resend is out; it goes from a thread of its own, as the
                    // session may not read it until its output is read here
                    let order = self.shared.clone();
                    let (swapped, on_new) = std::sync::mpsc::channel();
                    std::thread::spawn(move || {
                        let _order = order.order.lock().unwrap();
                        *order.stream.lock().unwrap() = stream;
                        let _ = swapped.send(());
                        let resend = order.out.lock().unwrap().resend(input);
                        for m in resend {
                            if msg::write(&mut *order.stream.lock().unwrap(), &m).is_err() {
                                break;
                            }
                        }
                    });
                    let _ = on_new.recv();
                    // a pane that left while this resume was dialing leaves the session it got back; one that leaves
                    // from now on sends its own leave on the new stream
                    if self.shared.left.load(Ordering::SeqCst) {
                        let _order = self.shared.order.lock().unwrap();
                        let _ =
                            msg::write(&mut *self.shared.stream.lock().unwrap(), &Msg::DetachMe);
                        return Err("left".into());
                    }
                    inc.resumed();
                    return Ok(reader);
                }
                Ok(None) => wait = (wait * 2).min(RETRY.1),
                Err(why) => return Err(why),
            }
        }
    }

    /// one try at `delishd`, which may be a new one: none when it cannot be reached yet
    fn dial(&self, inc: &Incoming) -> Result<Option<(Stream, u64)>, String> {
        let Ok(mut s) = sock::connect() else {
            return Ok(None);
        };
        let _ = s.set_read_timeout(Some(ANSWER_WITHIN));
        match msg::read(&mut s) {
            Ok(Some(hello @ Msg::Hello { .. })) => msg::check_hello(Some(hello))?,
            _ => return Ok(None),
        };
        let request = Msg::Attach {
            name: inc.name().to_string(),
            host: None,
            size: *self.shared.size.lock().unwrap(),
            create: None,
            exclusive: false,
            resume: Some(Resume {
                sid: self.sid,
                host: self.key,
                output: inc.output(),
            }),
            client: self.shared.client,
        };
        if msg::write(&mut s, &request).is_err() {
            return Ok(None);
        }
        match msg::read(&mut s) {
            Ok(Some(Msg::Attached { input, .. })) => {
                let _ = s.set_read_timeout(None);
                Ok(Some((s, input)))
            }
            Ok(Some(Msg::Error(why))) => Err(why),
            _ => Ok(None),
        }
    }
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

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;

    fn hello(s: &mut impl io::Write) {
        msg::write(
            s,
            &Msg::Hello {
                protocol: msg::PROTOCOL,
                version: "test".into(),
            },
        )
        .unwrap();
    }

    fn attached(s: &mut impl io::Write, input: u64) {
        msg::write(
            s,
            &Msg::Attached {
                sid: [7; 16],
                name: "gumbo".into(),
                host: "here".into(),
                key: [9; 32],
                pipes: false,
                input,
            },
        )
        .unwrap();
    }

    /// the next input, past the acknowledgements a pane sends between
    fn next_input(s: &mut Stream) -> (u64, Vec<u8>) {
        loop {
            if let Some(Msg::Input { offset, data }) = msg::read(s).unwrap() {
                return (offset, data);
            }
        }
    }

    fn output(s: &mut impl io::Write, offset: u64, data: &[u8]) {
        msg::write(
            s,
            &Msg::Output {
                offset,
                stderr: false,
                data: data.to_vec(),
            },
        )
        .unwrap();
    }

    #[test]
    fn a_lost_stream_is_picked_up_where_it_was_unless_the_pane_left() {
        let dir = std::env::temp_dir().join(format!("delish-gui-link-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("s.sock");
        // SAFETY: the only test in this binary that reads or writes the environment
        unsafe { std::env::set_var("DELISH_SOCKET", &path) };
        let listener = UnixListener::bind(&path).unwrap();
        let server = std::thread::spawn(move || {
            let (mut a, _) = listener.accept().unwrap();
            hello(&mut a);
            let Some(Msg::Attach {
                resume: None,
                client,
                ..
            }) = msg::read(&mut a).unwrap()
            else {
                panic!("a first attach, not a resume");
            };
            attached(&mut a, 0);
            output(&mut a, 0, b"one");
            assert_eq!(next_input(&mut a), (0, b"ab".to_vec()));
            drop(a);

            let (mut b, _) = listener.accept().unwrap();
            hello(&mut b);
            let Some(Msg::Attach {
                resume: Some(r),
                client: again,
                ..
            }) = msg::read(&mut b).unwrap()
            else {
                panic!("a resume");
            };
            assert_eq!((r.sid, r.host, r.output), ([7; 16], [9; 32], 3));
            assert_eq!(
                again, client,
                "the same client, which the session counts input by"
            );
            attached(&mut b, 1);
            assert_eq!(
                next_input(&mut b),
                (1, b"b".to_vec()),
                "only what the session lacks, at its offset"
            );
            output(&mut b, 3, b"two");
            msg::write(&mut b, &Msg::Exit { code: 0 }).unwrap();
        });

        let j = join(
            Target::Name {
                name: "gumbo".into(),
                host: None,
            },
            Size { rows: 24, cols: 80 },
        )
        .unwrap();
        j.link.input(b"ab");
        let mut heard = Vec::new();
        while let Ok(h) = j.heard.recv_blocking() {
            heard.push(match h {
                Heard::Output(d) => String::from_utf8(d).unwrap(),
                Heard::Down => "down".into(),
                Heard::Back => "back".into(),
                Heard::Ended(why) => format!("ended: {why}"),
            });
            if heard.last().is_some_and(|l| l.starts_with("ended")) {
                break;
            }
        }
        server.join().unwrap();
        assert_eq!(heard, ["one", "down", "back", "two", "ended: ended with 0"]);

        // a pane that leaves while its stream is lost ends there, and its session is not joined again
        let listener = UnixListener::bind(dir.join("s2.sock")).unwrap();
        // SAFETY: as above
        unsafe { std::env::set_var("DELISH_SOCKET", dir.join("s2.sock")) };
        let server = std::thread::spawn(move || {
            let (mut a, _) = listener.accept().unwrap();
            hello(&mut a);
            let _ = msg::read(&mut a).unwrap();
            attached(&mut a, 0);
            drop(a);
            listener.set_nonblocking(true).unwrap();
            std::thread::sleep(Duration::from_secs(1));
            assert!(listener.accept().is_err(), "no resume after the pane left");
        });
        let j = join(
            Target::Name {
                name: "gumbo".into(),
                host: None,
            },
            Size { rows: 24, cols: 80 },
        )
        .unwrap();
        assert!(matches!(j.heard.recv_blocking(), Ok(Heard::Down)));
        j.link.leave();
        assert!(matches!(j.heard.recv_blocking(), Ok(Heard::Ended(why)) if why == "left"));
        server.join().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
