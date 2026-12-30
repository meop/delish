//! One pane's stream to its session, through this machine's `delishd`: joined, read on a thread of its own, its
//! output acknowledged, its input counted and kept, and picked up again where it was when the stream is lost.

use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use delish::client::{Incoming, Outgoing, Step};
use delish::msg::{self, Cid, Key, Msg, Resume, Sid, Size, Spawn};
use delish::sock::{self, Stream};

use crate::log::{log, short};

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
    /// output came while the pane was hidden
    Activity,
    /// the session is called this now
    Renamed(String),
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
    /// a layout's pane: its session by sid on its host, its name for show
    Sid {
        sid: Sid,
        host: Key,
        label: String,
    },
}

impl Target {
    /// as the log shows it: a command by its size only
    fn shown(&self) -> String {
        let at = |h: &Option<String>| h.as_ref().map(|h| format!("@{h}")).unwrap_or_default();
        match self {
            Target::Name { name, host } => format!("{name}{}", at(host)),
            Target::New { host } => format!("a new login shell{}", at(host)),
            Target::Run {
                name,
                host,
                command,
            } => format!(
                "{}{}, running a command of {} bytes",
                name.as_deref().unwrap_or("a new session"),
                at(host),
                command.len()
            ),
            Target::Sid { sid, label, .. } => format!("{label}, session {}", short(sid)),
        }
    }
}

pub struct Joined {
    pub name: String,
    pub host: String,
    pub sid: Sid,
    pub key: Key,
    pub link: Link,
    pub heard: smol::channel::Receiver<Heard>,
}

/// what goes to the session, in order, through the pane's writing thread
enum Out {
    Input(Vec<u8>),
    Msg(Box<Msg>),
    /// the session has this much of the input
    Acked(u64),
    Leave,
    /// a resumed stream to write to from now on, the session having this much input: the input it lacks and the
    /// pane's size go first. The answer says whether it is used, or the pane left and it was left too
    Swap {
        stream: Stream,
        input: u64,
        used: std::sync::mpsc::Sender<bool>,
    },
}

/// the writing half: what the pane sends goes on a queue, so the pane never waits on the session
pub struct Link {
    out: std::sync::mpsc::Sender<Out>,
    size: Arc<Mutex<Size>>,
    hidden: Arc<AtomicBool>,
}

impl Link {
    pub fn input(&self, data: &[u8]) {
        let _ = self.out.send(Out::Input(data.to_vec()));
    }

    pub fn resize(&self, size: Size) {
        *self.size.lock().unwrap() = size;
        let _ = self.out.send(Out::Msg(Box::new(Msg::Resize(size))));
    }

    /// the pane hidden, a tab not shown, or shown again; a resumed stream is told again
    pub fn hide(&self, hidden: bool) {
        if self.hidden.swap(hidden, Ordering::SeqCst) != hidden {
            let _ = self.out.send(Out::Msg(Box::new(Msg::Hidden(hidden))));
        }
    }

    pub fn mouse(&self, data: Vec<u8>) {
        let _ = self.out.send(Out::Msg(Box::new(Msg::Mouse { data })));
    }

    /// end the session, for every client
    pub fn close(&self) {
        let _ = self.out.send(Out::Msg(Box::new(Msg::CloseIt)));
    }

    /// leave the session running; a lost stream is not picked up again after this
    pub fn leave(&self) {
        let _ = self.out.send(Out::Leave);
    }
}

/// the pane's writing thread: every message to the session in the order it was sent, the input counted and kept for
/// a resend. A write to a lost stream fails, and what it held is resent from what is kept
fn write(
    who: String,
    mut stream: Stream,
    input: u64,
    size: Arc<Mutex<Size>>,
    left: Arc<AtomicBool>,
    hidden: Arc<AtomicBool>,
    rx: std::sync::mpsc::Receiver<Out>,
) {
    let mut out = Outgoing::starting_at(input);
    // a stream's writes fail together once it is lost: the first is enough on the log
    let mut failed = false;
    let send = |stream: &mut Stream, m: &Msg, failed: &mut bool| {
        let r = msg::write(stream, m);
        if let Err(e) = &r
            && !std::mem::replace(failed, true)
        {
            log(&format!("{who}: a write failed: {e}"));
        }
        r.is_ok()
    };
    for o in rx {
        match o {
            Out::Input(data) => {
                let m = out.input(&data);
                send(&mut stream, &m, &mut failed);
            }
            Out::Msg(m) => {
                send(&mut stream, &m, &mut failed);
            }
            Out::Acked(input) => out.acked(input),
            Out::Leave => {
                left.store(true, Ordering::SeqCst);
                log(&format!("{who}: left"));
                send(&mut stream, &Msg::DetachMe, &mut failed);
            }
            Out::Swap {
                stream: new,
                input,
                used,
            } => {
                stream = new;
                failed = false;
                if left.load(Ordering::SeqCst) {
                    log(&format!("{who}: back after leaving, so left again"));
                    send(&mut stream, &Msg::DetachMe, &mut failed);
                    let _ = used.send(false);
                    continue;
                }
                let _ = used.send(true);
                let resend = out.resend(input);
                let bytes: usize = resend
                    .iter()
                    .map(|m| match m {
                        Msg::Input { data, .. } => data.len(),
                        _ => 0,
                    })
                    .sum();
                let size = *size.lock().unwrap();
                log(&format!(
                    "{who}: the session has input to {input}, {bytes} bytes sent again, size {}x{}",
                    size.cols, size.rows
                ));
                for m in resend {
                    if !send(&mut stream, &m, &mut failed) {
                        break;
                    }
                }
                send(&mut stream, &Msg::Resize(size), &mut failed);
                if hidden.load(Ordering::SeqCst) {
                    send(&mut stream, &Msg::Hidden(true), &mut failed);
                }
            }
        }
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
    let shown = target.shown();
    log(&format!("joining {shown}"));
    let r = joining(target, size);
    if let Err(why) = &r {
        log(&format!("joining {shown} failed: {why}"));
    }
    r
}

fn joining(target: Target, size: Size) -> Result<Joined, String> {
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
            sid: None,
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
        Target::Sid { sid, host, label } => Msg::Attach {
            name: label,
            host: None,
            size,
            create: None,
            exclusive: false,
            resume: None,
            client,
            sid: Some((sid, host)),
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
        other => return Err(format!("delishd answered with {}", said(Ok(other)))),
    };
    let reader = stream.try_clone().map_err(|e| e.to_string())?;
    let who = format!("{name}@{host}");
    log(&format!(
        "{who}: joined, session {} by client {}, the session having input to {input}",
        short(&sid),
        short(&client)
    ));
    let size = Arc::new(Mutex::new(size));
    let left = Arc::new(AtomicBool::new(false));
    let hidden = Arc::new(AtomicBool::new(false));
    let (out, queue) = std::sync::mpsc::channel();
    {
        let (who, size, left, hidden) = (who.clone(), size.clone(), left.clone(), hidden.clone());
        std::thread::spawn(move || write(who, stream, input, size, left, hidden, queue));
    }
    let (tx, heard) = smol::channel::unbounded();
    let session = Session {
        who,
        sid,
        key,
        client,
        size: size.clone(),
        left,
        out: out.clone(),
        tx,
    };
    let first = name.clone();
    std::thread::spawn(move || session.run(reader, first));
    Ok(Joined {
        name,
        host,
        sid,
        key,
        link: Link { out, size, hidden },
        heard,
    })
}

/// the reading half: the session's output to the pane, and its stream picked up again when lost
struct Session {
    who: String,
    sid: Sid,
    key: Key,
    client: Cid,
    size: Arc<Mutex<Size>>,
    left: Arc<AtomicBool>,
    out: std::sync::mpsc::Sender<Out>,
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
                Gone::Lost if self.left.load(Ordering::SeqCst) => "left".to_string(),
                Gone::Lost => {
                    log(&format!(
                        "{}: the stream is lost at output {}, picking it up again",
                        self.who,
                        inc.output()
                    ));
                    // delishd keeps its side of a stream it called lost until this side closes it
                    let _ = reader.shutdown(std::net::Shutdown::Both);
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
            log(&format!("{}: ended: {lost}", self.who));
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
                Ok(None) => {
                    log(&format!("{}: delishd closed the stream", self.who));
                    return Gone::Lost;
                }
                Err(e) => {
                    log(&format!("{}: the stream failed: {e}", self.who));
                    return Gone::Lost;
                }
            };
            if let Msg::Lost { why } = &m {
                log(&format!(
                    "{}: delishd says the stream is lost: {why}",
                    self.who
                ));
            }
            let now = Instant::now();
            let mut end = None;
            let was = inc.name().to_string();
            let steps = inc.handle(m, now);
            if inc.name() != was {
                let _ = self
                    .tx
                    .send_blocking(Heard::Renamed(inc.name().to_string()));
            }
            for step in steps {
                match step {
                    Step::Stdout(data) | Step::Stderr(data) => {
                        if self.tx.send_blocking(Heard::Output(data)).is_err() {
                            return Gone::Ended("the pane is gone".into());
                        }
                    }
                    Step::Say(s) | Step::Tell(s) => {
                        log(&format!("{}: told: {s}", self.who));
                        said.push(s)
                    }
                    Step::Lost => return Gone::Lost,
                    Step::Activity => {
                        let _ = self.tx.send_blocking(Heard::Activity);
                    }
                    Step::Done(code) => end = Some(format!("ended with {code}")),
                    Step::Acked(input) => {
                        let _ = self.out.send(Out::Acked(input));
                    }
                }
            }
            if let Some(ack) = inc.ack_due(now) {
                let _ = self.out.send(Out::Msg(Box::new(ack)));
            }
            if let Some(e) = end {
                return Gone::Ended(if said.is_empty() { e } else { said.join("; ") });
            }
        }
    }

    /// tries until the session is back, from the output the pane has, or `delishd` says it cannot be: the new stream
    /// goes to the writing thread, which sends the input the session lacks on it before anything newer
    fn resume(&self, inc: &mut Incoming) -> Result<Stream, String> {
        let mut wait = RETRY.0;
        let (since, mut tries, mut last) = (Instant::now(), 0u32, String::new());
        loop {
            tries += 1;
            std::thread::sleep(wait);
            if self.left.load(Ordering::SeqCst) {
                return Err("left".into());
            }
            if self.tx.is_closed() {
                return Err("the pane is gone".into());
            }
            match self.dial(inc) {
                Ok(Ok((mut stream, input))) => {
                    let reader = match stream.try_clone() {
                        Ok(r) => r,
                        Err(e) => {
                            let _ = msg::write(&mut stream, &Msg::DetachMe);
                            return Err(e.to_string());
                        }
                    };
                    let (used, answer) = std::sync::mpsc::channel();
                    let swap = Out::Swap {
                        stream,
                        input,
                        used,
                    };
                    if self.out.send(swap).is_err() || answer.recv() != Ok(true) {
                        return Err("left".into());
                    }
                    inc.resumed();
                    log(&format!(
                        "{}: back after {tries} tries in {:.1}s",
                        self.who,
                        since.elapsed().as_secs_f32()
                    ));
                    return Ok(reader);
                }
                Ok(Err(why)) => {
                    if why != last {
                        log(&format!("{}: try {tries} failed: {why}", self.who));
                        last = why;
                    }
                    wait = (wait * 2).min(RETRY.1)
                }
                Err(why) => return Err(why),
            }
        }
    }

    /// one try at `delishd`, which may be a new one: why not, when it cannot be reached yet
    fn dial(&self, inc: &Incoming) -> Result<Result<(Stream, u64), String>, String> {
        let mut s = match sock::connect() {
            Ok(s) => s,
            Err(e) => return Ok(Err(format!("no delishd here: {e}"))),
        };
        let _ = s.set_read_timeout(Some(ANSWER_WITHIN));
        match msg::read(&mut s) {
            Ok(Some(hello @ Msg::Hello { .. })) => msg::check_hello(Some(hello))?,
            other => return Ok(Err(format!("delishd said no hello: {}", said(other)))),
        };
        let request = Msg::Attach {
            name: inc.name().to_string(),
            host: None,
            size: *self.size.lock().unwrap(),
            create: None,
            exclusive: false,
            resume: Some(Resume {
                sid: self.sid,
                host: self.key,
                output: inc.output(),
            }),
            client: self.client,
            sid: None,
        };
        if let Err(e) = msg::write(&mut s, &request) {
            return Ok(Err(format!("the resume could not be asked: {e}")));
        }
        match msg::read(&mut s) {
            Ok(Some(Msg::Attached { input, .. })) => {
                let _ = s.set_read_timeout(None);
                Ok(Ok((s, input)))
            }
            Ok(Some(Msg::Error(why))) => Err(why),
            other => Ok(Err(said(other))),
        }
    }
}

/// an answer that was not the one waited for, as the log shows it: by its kind, never what it carries
fn said(m: io::Result<Option<Msg>>) -> String {
    match m {
        Ok(Some(Msg::Lost { why })) => format!("lost: {why}"),
        Ok(Some(m)) => {
            let shown = format!("{m:?}");
            let kind = shown.split([' ', '(', '{']).next().unwrap_or_default();
            format!("a {kind}")
        }
        Ok(None) => "the stream closed".into(),
        Err(e) => e.to_string(),
    }
}

/// every session in the graph, as `list` asks for them
pub struct Graph {
    pub entries: Vec<msg::Entry>,
    /// each entry's host, by key
    pub names: Vec<(msg::Key, String)>,
    /// the answering host's own name
    pub here: String,
    pub layouts: Vec<msg::LayoutEntry>,
    /// the hosts whose sessions and layouts are listed
    pub heard: Vec<msg::Key>,
    /// the hosts out of reach, by name
    pub away: Vec<String>,
    /// when it was asked for, in milliseconds since the epoch
    pub asked: u64,
}

pub fn list() -> io::Result<Graph> {
    let mut stream = sock::connect()?;
    msg::check_hello(msg::read(&mut stream)?).map_err(io::Error::other)?;
    let asked = crate::tabs::now();
    msg::write(&mut stream, &Msg::List)?;
    match msg::read(&mut stream)? {
        Some(Msg::Sessions {
            entries,
            names,
            here,
            layouts,
            heard,
            unreachable,
        }) => Ok(Graph {
            away: unreachable.into_iter().map(|(name, _)| name).collect(),
            entries,
            names,
            here,
            layouts,
            heard,
            asked,
        }),
        other => Err(io::Error::other(format!("delishd answered with {other:?}"))),
    }
}

/// a rename or a close, asked of this machine's `delishd`: what it did, or why it did not
pub fn ask(request: Msg) -> Result<String, String> {
    let asked = || -> io::Result<Option<Msg>> {
        let mut stream = sock::connect()?;
        msg::check_hello(msg::read(&mut stream)?).map_err(io::Error::other)?;
        msg::write(&mut stream, &request)?;
        msg::read(&mut stream)
    };
    done(asked().map_err(|e| format!("no delishd here: {e}"))?)
}

fn done(answer: Option<Msg>) -> Result<String, String> {
    match answer {
        Some(Msg::Done { lines, ok: true }) => Ok(lines.join("; ")),
        Some(Msg::Done { lines, ok: false }) => Err(lines.join("; ")),
        Some(Msg::Error(why)) => Err(why),
        other => Err(format!("delishd answered with {}", said(Ok(other)))),
    }
}

#[cfg(test)]
mod shown {
    use super::*;

    #[test]
    fn the_log_shows_a_target_by_name_and_host_and_a_command_by_its_size() {
        let name = Target::Name {
            name: "gumbo".into(),
            host: Some("felt".into()),
        };
        assert_eq!(name.shown(), "gumbo@felt");
        assert_eq!(Target::New { host: None }.shown(), "a new login shell");
        let run = Target::Run {
            name: None,
            host: Some("glass".into()),
            command: "curl -H 'token: secret'".into(),
        };
        assert_eq!(
            run.shown(),
            "a new session@glass, running a command of 23 bytes"
        );
    }

    #[test]
    fn what_a_rename_or_close_did_is_its_lines_and_a_refusal_is_why() {
        let lines = |ok| {
            Some(Msg::Done {
                lines: vec!["closed a".into(), "closed b".into()],
                ok,
            })
        };
        assert_eq!(done(lines(true)), Ok("closed a; closed b".into()));
        assert_eq!(done(lines(false)), Err("closed a; closed b".into()));
        assert_eq!(done(Some(Msg::Error("no".into()))), Err("no".into()));
        assert_eq!(
            done(None),
            Err("delishd answered with the stream closed".into())
        );
    }

    #[test]
    fn an_unexpected_answer_is_shown_short() {
        assert_eq!(said(Ok(None)), "the stream closed");
        assert_eq!(
            said(Ok(Some(Msg::Lost { why: "gone".into() }))),
            "lost: gone"
        );
        let output = Msg::Output {
            offset: 0,
            stderr: false,
            data: b"secret".to_vec(),
        };
        assert_eq!(said(Ok(Some(output))), "a Output");
        assert_eq!(said(Ok(Some(Msg::DetachMe))), "a DetachMe");
    }
}

/// held while `DELISH_SOCKET` is a test's own
#[cfg(all(test, unix))]
pub static SOCKET: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;
    use std::sync::MutexGuard;

    /// `DELISH_SOCKET` is the process's: one test at a time listens on it
    use super::SOCKET;

    struct Fake {
        _one: MutexGuard<'static, ()>,
        dir: std::path::PathBuf,
    }

    impl Drop for Fake {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    /// a listener in `delishd`'s place
    fn fake(test: &str) -> (Fake, UnixListener) {
        let one = SOCKET.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("delish-gui-{test}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("s.sock");
        // SAFETY: tests read and write it only under SOCKET
        unsafe { std::env::set_var("DELISH_SOCKET", &path) };
        let listener = UnixListener::bind(&path).unwrap();
        (Fake { _one: one, dir }, listener)
    }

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

    fn attached(s: &mut impl io::Write, name: &str, input: u64) {
        msg::write(
            s,
            &Msg::Attached {
                sid: [7; 16],
                name: name.into(),
                host: "here".into(),
                key: [9; 32],
                pipes: false,
                input,
            },
        )
        .unwrap();
    }

    /// a first attach answered
    fn first(l: &UnixListener, name: &str) -> (Stream, Cid) {
        let (mut a, _) = l.accept().unwrap();
        hello(&mut a);
        let Some(Msg::Attach {
            resume: None,
            client,
            ..
        }) = msg::read(&mut a).unwrap()
        else {
            panic!("a first attach, not a resume");
        };
        attached(&mut a, name, 0);
        (a, client)
    }

    /// a resume's request, the stream left to answer
    fn resumed(l: &UnixListener) -> (Stream, Msg) {
        let (mut b, _) = l.accept().unwrap();
        hello(&mut b);
        let m = msg::read(&mut b).unwrap().unwrap();
        (b, m)
    }

    /// the next input, past the acknowledgements a pane sends between
    fn next_input(s: &mut Stream) -> (u64, Vec<u8>) {
        loop {
            if let Some(Msg::Input { offset, data }) = msg::read(s).unwrap() {
                return (offset, data);
            }
        }
    }

    fn next_resize(s: &mut Stream) -> Size {
        loop {
            if let Some(Msg::Resize(size)) = msg::read(s).unwrap() {
                return size;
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

    fn joined(name: &str) -> Joined {
        join(
            Target::Name {
                name: name.into(),
                host: None,
            },
            Size { rows: 24, cols: 80 },
        )
        .unwrap()
    }

    /// what the pane hears until its session ends
    fn heard_all(j: &Joined) -> Vec<String> {
        let mut heard = Vec::new();
        while let Ok(h) = j.heard.recv_blocking() {
            heard.push(match h {
                Heard::Output(d) => String::from_utf8(d).unwrap(),
                Heard::Down => "down".into(),
                Heard::Back => "back".into(),
                Heard::Activity => "activity".into(),
                Heard::Renamed(name) => format!("renamed {name}"),
                Heard::Ended(why) => format!("ended: {why}"),
            });
            if heard.last().is_some_and(|l| l.starts_with("ended")) {
                break;
            }
        }
        heard
    }

    /// the log's lines about one session
    fn logged(who: &str) -> Vec<String> {
        let at = format!("{who}@here: ");
        crate::log::HEARD
            .lock()
            .unwrap()
            .iter()
            .filter_map(|l| l.strip_prefix(&at).map(String::from))
            .collect()
    }

    #[test]
    fn a_lost_stream_is_picked_up_where_it_was() {
        let (_f, l) = fake("resume");
        let server = std::thread::spawn(move || {
            let (mut a, client) = first(&l, "gumbo");
            output(&mut a, 0, b"one");
            assert_eq!(next_input(&mut a), (0, b"ab".to_vec()));
            drop(a);

            let (mut b, m) = resumed(&l);
            let Msg::Attach {
                resume: Some(r),
                client: again,
                ..
            } = m
            else {
                panic!("a resume");
            };
            assert_eq!((r.sid, r.host, r.output), ([7; 16], [9; 32], 3));
            assert_eq!(
                again, client,
                "the same client, which the session counts input by"
            );
            attached(&mut b, "gumbo", 1);
            assert_eq!(
                next_input(&mut b),
                (1, b"b".to_vec()),
                "only what the session lacks, at its offset"
            );
            output(&mut b, 3, b"two");
            msg::write(&mut b, &Msg::Exit { code: 0 }).unwrap();
        });
        let j = joined("gumbo");
        j.link.input(b"ab");
        let heard = heard_all(&j);
        server.join().unwrap();
        assert_eq!(heard, ["one", "down", "back", "two", "ended: ended with 0"]);
        let log = logged("gumbo");
        let has = |part: &str| log.iter().any(|l| l.contains(part));
        assert!(has("joined, session 07070707"), "{log:?}");
        assert!(has("delishd closed the stream"), "{log:?}");
        assert!(has("the stream is lost at output 3"), "{log:?}");
        assert!(
            has("the session has input to 1, 1 bytes sent again"),
            "{log:?}"
        );
        assert!(has("back after 1 tries"), "{log:?}");
        assert!(has("ended: ended with 0"), "{log:?}");
    }

    #[test]
    fn a_pane_that_leaves_while_its_stream_is_lost_is_not_joined_again() {
        let (_f, l) = fake("leave");
        let server = std::thread::spawn(move || {
            let (a, _) = first(&l, "leek");
            drop(a);
            l.set_nonblocking(true).unwrap();
            std::thread::sleep(Duration::from_secs(1));
            assert!(l.accept().is_err(), "no resume after the pane left");
        });
        let j = joined("leek");
        assert!(matches!(j.heard.recv_blocking(), Ok(Heard::Down)));
        j.link.leave();
        assert!(matches!(j.heard.recv_blocking(), Ok(Heard::Ended(why)) if why == "left"));
        server.join().unwrap();
        assert!(logged("leek").iter().any(|l| l == "left"));
    }

    #[test]
    fn a_resize_while_down_reaches_the_resumed_stream() {
        let (_f, l) = fake("resize");
        let big = Size {
            rows: 50,
            cols: 132,
        };
        let server = std::thread::spawn(move || {
            let (a, _) = first(&l, "okra");
            drop(a);
            // delishd away for a try: no hello, then the stream closed
            drop(l.accept().unwrap());
            let (mut b, m) = resumed(&l);
            let Msg::Attach { size, .. } = m else {
                panic!("a resume");
            };
            assert_eq!(size, big, "asked at the size the pane is now");
            attached(&mut b, "okra", 0);
            assert_eq!(next_resize(&mut b), big);
            msg::write(&mut b, &Msg::Exit { code: 3 }).unwrap();
        });
        let j = joined("okra");
        assert!(matches!(j.heard.recv_blocking(), Ok(Heard::Down)));
        j.link.resize(big);
        let heard = heard_all(&j);
        server.join().unwrap();
        assert_eq!(heard, ["back", "ended: ended with 3"]);
        let log = logged("okra");
        assert!(
            log.iter()
                .any(|l| l == "try 1 failed: delishd said no hello: the stream closed"),
            "{log:?}"
        );
        assert!(log.iter().any(|l| l.contains("size 132x50")), "{log:?}");
        assert!(
            log.iter().any(|l| l.starts_with("back after 2 tries")),
            "{log:?}"
        );
    }

    #[test]
    fn a_session_that_cannot_be_resumed_ends_with_delishds_reason() {
        let (_f, l) = fake("refused");
        let server = std::thread::spawn(move || {
            let (a, _) = first(&l, "kale");
            drop(a);
            let (mut b, _) = resumed(&l);
            msg::write(&mut b, &Msg::Error("no session kale".into())).unwrap();
        });
        let j = joined("kale");
        let heard = heard_all(&j);
        server.join().unwrap();
        assert_eq!(heard, ["down", "ended: no session kale"]);
        assert!(logged("kale").iter().any(|l| l == "ended: no session kale"));
    }

    #[test]
    fn a_join_refused_is_logged_with_its_reason() {
        let (_f, l) = fake("join");
        let server = std::thread::spawn(move || {
            let (mut a, _) = l.accept().unwrap();
            hello(&mut a);
            let _ = msg::read(&mut a).unwrap();
            msg::write(&mut a, &Msg::Error("no host nowhere".into())).unwrap();
        });
        let got = join(
            Target::New {
                host: Some("nowhere".into()),
            },
            Size { rows: 24, cols: 80 },
        );
        server.join().unwrap();
        assert_eq!(got.err().as_deref(), Some("no host nowhere"));
        let log = crate::log::HEARD.lock().unwrap().clone();
        assert!(
            log.iter()
                .any(|l| l == "joining a new login shell@nowhere failed: no host nowhere"),
            "{log:?}"
        );
    }
}
