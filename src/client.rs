//! `delish run`, `shell` and `<host>`: asks a `delishd` to run a command in its desktop session, and is that
//! command's terminal here — keys and resizes go there, its output comes back, and its exit code is this one's. The
//! server is always this user's own, on its socket; another host's sessions go over its links.

use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use crate::link::{Request, Resume};
use crate::mux::{self, Frames, Sid};
use crate::proto::{self, Hello, Size, Spawn};
use crate::sock::{self, Stream};
use crate::term;

const FALLBACK: Size = Size { rows: 24, cols: 80 };

/// how much of a remote session's input is kept for a server that takes the session over: more than its server holds
/// unacknowledged, and the socket between them
const KEEP: usize = 4 << 20;

/// what a server older than the hello does with this protocol's spawn: it cannot read it, and hangs up
fn older_server(who: &str) -> i32 {
    eprintln!(
        "delish: {who}delishd hung up without saying its version, so it is older than this delish {}: update delish there, then restart delishd",
        proto::VERSION
    );
    255
}

/// where keys and resizes go. a remote session keeps the input it sent, its last KEEP bytes, so that when its server
/// goes away the next one can give the host what it lacks; meanwhile what is typed waits there. a local session's
/// input ends with its server
struct Up {
    stream: Option<Box<dyn Write + Send>>,
    keep: bool,
    kept: VecDeque<u8>,
    /// the input offset of kept's first byte
    base: u64,
}

impl Up {
    fn new(stream: Box<dyn Write + Send>, keep: bool) -> Sink {
        Arc::new(Mutex::new(Up {
            stream: Some(stream),
            keep,
            kept: VecDeque::new(),
            base: 0,
        }))
    }

    /// the first frame, which says what the connection is for: not part of the session's input
    fn first(&mut self, kind: u8, payload: &[u8]) -> io::Result<()> {
        match self.stream.as_mut() {
            Some(s) => proto::write_frame(s, kind, payload),
            None => Err(io::ErrorKind::NotConnected.into()),
        }
    }

    fn send(&mut self, kind: u8, payload: &[u8]) -> io::Result<()> {
        let mut frame = Vec::with_capacity(payload.len() + 5);
        proto::write_frame(&mut frame, kind, payload)?;
        if self.keep {
            self.kept.extend(&frame);
            if self.kept.len() > KEEP {
                let cut = self.kept.len() - KEEP;
                self.kept.drain(..cut);
                self.base += cut as u64;
            }
        }
        let written = match self.stream.as_mut() {
            Some(s) => s.write_all(&frame).and_then(|()| s.flush()),
            None => Err(io::ErrorKind::NotConnected.into()),
        };
        if written.is_err() && self.keep {
            self.stream = None;
            return Ok(());
        }
        written
    }
}

type Sink = Arc<Mutex<Up>>;

/// the session's output as it arrives: whole frames out of the bytes, and how many bytes, which is the offset a server
/// taking the session over resumes it from. a frame cut by a server going away is finished by the next one
#[derive(Default)]
struct Down {
    frames: Frames,
    received: u64,
}

/// how a connection to a server ended
enum Pumped {
    Exit(i32),
    Failed(String),
    /// with no word from the server: it went away
    Closed,
}

/// the session's output to this terminal until its exit code, an error, or the server going away
fn pump(stream: &mut impl Read, d: &mut Down) -> io::Result<Pumped> {
    let mut stdout = io::stdout().lock();
    let mut buf = [0u8; 16 << 10];
    loop {
        let n = match stream.read(&mut buf) {
            Ok(0) => return Ok(Pumped::Closed),
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return Ok(Pumped::Closed),
        };
        d.received += n as u64;
        for (kind, payload) in d.frames.push(&buf[..n]) {
            match kind {
                proto::OUTPUT => {
                    stdout.write_all(&payload)?;
                    stdout.flush()?;
                }
                proto::STDERR => {
                    let mut stderr = io::stderr().lock();
                    stderr.write_all(&payload)?;
                    stderr.flush()?;
                }
                proto::EXIT if payload.len() >= 4 => {
                    return Ok(Pumped::Exit(i32::from_le_bytes([
                        payload[0], payload[1], payload[2], payload[3],
                    ])));
                }
                proto::ERROR => {
                    return Ok(Pumped::Failed(
                        String::from_utf8_lossy(&payload).into_owned(),
                    ));
                }
                _ => {}
            }
        }
    }
}

/// the server's hello: None when it speaks this protocol, else the code to stop with, said why. `who` names the
/// server's host in what it says
fn hello(stream: &mut impl Read, who: &str) -> io::Result<Option<i32>> {
    match proto::read_frame(stream)? {
        Some((proto::HELLO, payload)) => {
            let hello = Hello::decode(&payload)?;
            if hello.protocol != proto::PROTOCOL {
                eprintln!(
                    "delish: {who}delishd is {} and speaks protocol {}, this delish {} protocol {}: update delish on both machines, then restart delishd",
                    hello.version,
                    hello.protocol,
                    proto::VERSION,
                    proto::PROTOCOL
                );
                return Ok(Some(255));
            }
            Ok(None)
        }
        Some((proto::ERROR, msg)) => {
            eprintln!("delish: {who}{}", String::from_utf8_lossy(&msg));
            Ok(Some(255))
        }
        // a server older than the hello runs the command and answers with its output
        Some(_) => {
            eprintln!(
                "delish: {who}delishd is older than this delish {} and says no version: update delish there, then restart delishd",
                proto::VERSION
            );
            Ok(Some(255))
        }
        None => Ok(Some(older_server(who))),
    }
}

/// `login` runs the user's login shell, interactive or with the one command in argv
pub fn run(argv: Vec<String>, login: bool) -> i32 {
    let mut stream = match sock::connect() {
        Ok(s) => s,
        Err(e) => {
            eprintln!(
                "delish: no delishd in this user's desktop session ({}): {e}",
                sock::path().display()
            );
            return 255;
        }
    };
    let cwd = std::env::current_dir()
        .map(|d| d.to_string_lossy().into_owned())
        .unwrap_or_default();
    let s = spawn(argv, login, cwd);
    let ran = (|| -> io::Result<i32> {
        let up = Up::new(Box::new(stream.try_clone()?), false);
        up.lock().unwrap().first(proto::SPAWN, &s.encode())?;
        if let Some(code) = hello(&mut stream, "")? {
            return Ok(code);
        }
        let raw = take_over(&up, s.size);
        let pumped = pump(&mut stream, &mut Down::default())?;
        drop(raw);
        Ok(match pumped {
            Pumped::Exit(code) => code,
            Pumped::Failed(msg) => {
                eprintln!("delish: {msg}");
                255
            }
            Pumped::Closed => {
                eprintln!("delish: delishd closed the connection before the command exited");
                255
            }
        })
    })();
    ran.unwrap_or_else(|e| {
        eprintln!("delish: {e}");
        255
    })
}

/// whether this user's server is listening, and is this delish's version: 0 when it is, 1 with no server, 3 with
/// another version, so a script can tell that a restart is due
pub fn status() -> i32 {
    let path = sock::path();
    let mut stream = match sock::connect() {
        Ok(s) => s,
        Err(e) => {
            println!("no delishd on {}: {e}", path.display());
            return 1;
        }
    };
    // a server older than the hello says nothing until it is sent a spawn
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let hello = match proto::read_frame(&mut stream) {
        Ok(Some((proto::HELLO, payload))) => Hello::decode(&payload).ok(),
        _ => None,
    };
    match hello {
        Some(h) if h.version == proto::VERSION => {
            println!("delishd {} is listening on {}", h.version, path.display());
            0
        }
        Some(h) => {
            println!(
                "delishd {} is listening on {}, and this delish is {}: {}",
                h.version,
                path.display(),
                proto::VERSION,
                crate::upgrade::MOVE_HINT
            );
            3
        }
        None => {
            println!(
                "a delishd older than this delish {} is listening on {}: {}",
                proto::VERSION,
                path.display(),
                crate::upgrade::MOVE_HINT
            );
            3
        }
    }
}

/// the host's login shell, run by the host's server: interactive, or running the command. the cwd here means nothing
/// there, so the command starts in the user's home. it goes over this user's own server's link to the host, which
/// holds this machine's key. the session outlives that server: one that goes away (its desktop session ended, or it
/// was restarted) while the host keeps the session is waited for, and the next one takes the session back
pub fn remote(host: String, command: Option<String>) -> i32 {
    let mut stream = match sock::connect() {
        Ok(s) => s,
        Err(e) => {
            eprintln!(
                "delish: no delishd in this user's desktop session ({}) to reach {host} through: {e}",
                sock::path().display()
            );
            return 255;
        }
    };
    let s = spawn(command.into_iter().collect(), true, String::new());
    let sid = mux::new_sid();
    let ran = (|| -> io::Result<i32> {
        let up = Up::new(Box::new(stream.try_clone()?), true);
        let req = Request {
            sid,
            host: host.clone(),
            spawn: s.encode(),
        };
        up.lock().unwrap().first(proto::REMOTE, &req.encode())?;
        if let Some(code) = hello(&mut stream, "")? {
            return Ok(code);
        }
        let raw = take_over(&up, s.size);
        let nl = if raw.is_some() { "\r\n" } else { "\n" };
        let mut d = Down::default();
        loop {
            match pump(&mut stream, &mut d)? {
                Pumped::Exit(code) => return Ok(code),
                Pumped::Failed(msg) => {
                    drop(raw);
                    eprintln!("delish: {msg}");
                    return Ok(255);
                }
                Pumped::Closed => {
                    eprint!(
                        "{nl}delish: this machine's delishd went away; waiting for it to come back, to take the session on {host} back{nl}"
                    );
                    match resume(&host, sid, &d, &up) {
                        Ok(next) => {
                            stream = next;
                            eprint!("delish: the session on {host} is back{nl}");
                        }
                        Err(msg) => {
                            drop(raw);
                            eprintln!("delish: {msg}");
                            return Ok(255);
                        }
                    }
                }
            }
        }
    })();
    ran.unwrap_or_else(|e| {
        eprintln!("delish: {e}");
        255
    })
}

/// the next server, once one is listening, asked for the session back. the host keeps a session without its link for
/// its grace, so a server that comes back later than that is not waited for. a socket that is not there costs a
/// failed connect, a few a second at first, then one every two seconds
fn resume(host: &str, sid: Sid, d: &Down, up: &Sink) -> Result<Stream, String> {
    let until = Instant::now() + crate::hosted::grace();
    let mut wait = Duration::from_millis(250);
    while Instant::now() < until {
        thread::sleep(wait);
        wait = (wait * 2).min(Duration::from_secs(2));
        let Ok(mut stream) = sock::connect() else {
            continue;
        };
        match proto::read_frame(&mut stream) {
            Ok(Some((proto::HELLO, payload))) => match Hello::decode(&payload) {
                Ok(h) if h.protocol == proto::PROTOCOL => {}
                Ok(h) => {
                    return Err(format!(
                        "the delishd that came back is {} and speaks protocol {}, this delish {} protocol {}, so it cannot take the session on {host} back",
                        h.version,
                        h.protocol,
                        proto::VERSION,
                        proto::PROTOCOL
                    ));
                }
                Err(_) => continue,
            },
            _ => continue,
        }
        let mut u = up.lock().unwrap();
        let r = Resume {
            sid,
            host: host.to_string(),
            received: d.received,
            base: u.base,
            kept: u.kept.iter().copied().collect(),
        };
        let Ok(writer) = stream.try_clone() else {
            continue;
        };
        if proto::write_frame(&mut stream, proto::RESUME, &r.encode()).is_err() {
            continue;
        }
        u.stream = Some(Box::new(writer));
        return Ok(stream);
    }
    Err(format!(
        "no delishd came back within the {}s the session on {host} is kept for",
        crate::hosted::grace().as_secs()
    ))
}

fn spawn(argv: Vec<String>, login: bool, cwd: String) -> Spawn {
    let env = ["TERM", "COLORTERM"]
        .iter()
        .filter_map(|k| std::env::var(k).ok().map(|v| (k.to_string(), v)))
        .collect();
    Spawn {
        size: term::size().unwrap_or(FALLBACK),
        login,
        stdin_tty: term::is_tty(),
        stdout_tty: term::stdout_is_tty(),
        stderr_tty: term::stderr_is_tty(),
        cwd,
        argv,
        env,
    }
}

/// raw mode when stdin is a terminal, and the threads that send its keys and its resizes. the guard is Some only for
/// a terminal; for anything else there is nothing to put back
fn take_over(up: &Sink, size: Size) -> Option<term::Raw> {
    let tty = term::is_tty();
    let raw = if tty { term::Raw::enter() } else { None };

    let keys = up.clone();
    thread::spawn(move || {
        let mut stdin = io::stdin().lock();
        let mut buf = [0u8; 4096];
        loop {
            match stdin.read(&mut buf) {
                Ok(0) | Err(_) => {
                    if !tty {
                        let _ = keys.lock().unwrap().send(proto::EOF, &[]);
                    }
                    break;
                }
                Ok(n) => {
                    if keys.lock().unwrap().send(proto::INPUT, &buf[..n]).is_err() {
                        break;
                    }
                }
            }
        }
    });

    // a resize has no portable signal to wait on, so the size is looked at a few times a second
    if tty {
        let resizes = up.clone();
        thread::spawn(move || {
            let mut last = size;
            loop {
                thread::sleep(Duration::from_millis(250));
                if let Some(now) = term::size()
                    && now != last
                {
                    last = now;
                    if resizes
                        .lock()
                        .unwrap()
                        .send(proto::RESIZE, &now.encode())
                        .is_err()
                    {
                        break;
                    }
                }
            }
        });
    }
    raw
}
