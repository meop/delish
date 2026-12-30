//! `delish`'s commands, every one a request to this machine's own `delishd` on its socket. A request that joins a
//! session is followed by the session loop: keys and resizes in, output out. The client never dials anything
//! but its own socket.

use std::collections::VecDeque;
use std::fmt::Write as _;
use std::io::{self, Write};
use std::net::Shutdown;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::cli::{self, Command};
use crate::draw::{DARK, LIGHT};
use crate::keyboard::{self, Got};
use crate::menu::{self, Choice, Item, Menu, Piece};
use crate::msg::{self, Cid, Entry, Key, LayoutEntry, Msg, Resume, Sid, Size, Spawn};
use crate::sock::{self, Stream};
use crate::term;

const FALLBACK: Size = Size { rows: 24, cols: 80 };

/// how much sent input is kept for a server that takes the session back: more than it can hold unacknowledged
const KEEP: usize = 4 << 20;

/// the output acknowledged at the latest after this many bytes, or this long
const ACK_BYTES: u64 = 256 << 10;
const ACK_AFTER: Duration = Duration::from_secs(1);

/// how much typed or piped input waits for the loop before reading stops, so that a slow session pushes back
const PENDING: usize = 1 << 20;

/// the longest a request waits for a server's hello: one that is there says it at once
const HELLO_WITHIN: Duration = Duration::from_secs(10);

/// the code of a client whose session was closed
const CLOSED: i32 = 129;

fn fail(why: impl std::fmt::Display) -> i32 {
    eprintln!("delish: {why}");
    255
}

/// this client's id, made once: what the session counts its input by, the same when it resumes
fn cid() -> Cid {
    static CID: std::sync::OnceLock<Cid> = std::sync::OnceLock::new();
    *CID.get_or_init(|| {
        use std::hash::{BuildHasher, Hasher};
        let mut out = [0u8; 16];
        for (i, half) in out.chunks_mut(8).enumerate() {
            let mut h = std::collections::hash_map::RandomState::new().build_hasher();
            h.write_u128(
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_nanos(),
            );
            h.write_u32(std::process::id());
            h.write_usize(i);
            half.copy_from_slice(&h.finish().to_le_bytes());
        }
        out
    })
}

pub fn run(command: Command) -> i32 {
    match command {
        Command::Run { argv } => open(Msg::Open {
            name: None,
            host: Some(cli::THIS_MACHINE.into()),
            spawn: spawn(false, argv, true),
            client: cid(),
        }),
        Command::Join {
            target,
            command,
            solo,
        } => open(join_request(target.name, target.host, command, solo)),
        Command::List { hosts, json, show } => list(&hosts, json, show),
        Command::LayoutClose { layouts } => layouts
            .into_iter()
            .map(|t| {
                done(Msg::LayoutClose {
                    name: t.name.unwrap_or_default(),
                    host: t.host,
                })
            })
            .max()
            .unwrap_or(0),
        Command::LayoutRename { name, host, to } => done(Msg::LayoutRename { name, host, to }),
        Command::Close { sessions } => done(Msg::Close { sessions }),
        Command::CloseEvery { hosts, detached } => done(Msg::CloseEvery { hosts, detached }),
        Command::Leave { sessions } => done(Msg::Detach { sessions }),
        Command::Route { host } => route(host),
        Command::Status => status(),
        Command::Ping { host } => ping(host),
        Command::Rename { name, host, to } => done(Msg::Rename { name, host, to }),
        Command::Version | Command::Help(_) | Command::Host { .. } => {
            eprintln!("{}", cli::help());
            2
        }
    }
}

/// a name is attached to, and opened where its host says when no host has it; a host alone, or nothing, opens a new
/// session. A command is for a new session: with a name, one in use is refused rather than joined without it
fn join_request(
    name: Option<String>,
    host: Option<String>,
    command: Option<String>,
    solo: bool,
) -> Msg {
    let spawn = spawn(
        true,
        command.into_iter().collect(),
        is_local(host.as_deref()),
    );
    match name {
        Some(name) if spawn.argv.is_empty() => Msg::Attach {
            name,
            host: host.clone(),
            size: term::size().unwrap_or(FALLBACK),
            create: Some((host, spawn)),
            exclusive: solo,
            resume: None,
            client: cid(),
            sid: None,
        },
        name => Msg::Open {
            name,
            host,
            spawn,
            client: cid(),
        },
    }
}

fn is_local(host: Option<&str>) -> bool {
    matches!(host, None | Some(cli::THIS_MACHINE))
}

/// what to run; the cwd means something only on this machine
fn spawn(login: bool, argv: Vec<String>, local: bool) -> Spawn {
    let cwd = if local {
        std::env::current_dir()
            .map(|d| d.to_string_lossy().into_owned())
            .unwrap_or_default()
    } else {
        String::new()
    };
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

/// a connection to the server that has said hello
fn connect() -> Result<Stream, i32> {
    let mut stream = sock::connect().map_err(|e| {
        fail(format!(
            "no delishd in this user's desktop session ({}): {e}",
            sock::path().display()
        ))
    })?;
    let _ = stream.set_read_timeout(Some(HELLO_WITHIN));
    let hello = msg::read(&mut stream).map_err(|e| fail(format!("delishd's hello: {e}")))?;
    msg::check_hello(hello).map_err(fail)?;
    let _ = stream.set_read_timeout(None);
    Ok(stream)
}

/// the answer to a request: an error is said and ends the command
fn ask(request: &Msg) -> Result<(Stream, Msg), i32> {
    let mut stream = connect()?;
    msg::write(&mut stream, request).map_err(fail)?;
    match msg::read(&mut stream).map_err(fail)? {
        Some(Msg::Error(why) | Msg::Lost { why }) => Err(fail(why)),
        Some(answer) => Ok((stream, answer)),
        None => Err(fail("delishd closed the connection before answering")),
    }
}

/// the answer to a request, any failure as a line: for a session's terminal, where nothing is said on stderr
fn try_ask(request: &Msg) -> Result<(Stream, Msg), String> {
    let mut s = sock::connect().map_err(|e| format!("no delishd here: {e}"))?;
    let _ = s.set_read_timeout(Some(HELLO_WITHIN));
    msg::check_hello(msg::read(&mut s).map_err(|e| e.to_string())?)?;
    let _ = s.set_read_timeout(None);
    msg::write(&mut s, request).map_err(|e| e.to_string())?;
    match msg::read(&mut s).map_err(|e| e.to_string())? {
        Some(Msg::Error(why) | Msg::Lost { why }) => Err(why),
        Some(answer) => Ok((s, answer)),
        None => Err("delishd closed the connection before answering".into()),
    }
}

fn answer(request: &Msg) -> Result<Msg, i32> {
    ask(request).map(|(_, a)| a)
}

fn unexpected(m: &Msg) -> i32 {
    fail(format!(
        "delishd answered with {m:?}, which this request does not take"
    ))
}

/// a session's terminal taken for it
fn open(request: Msg) -> i32 {
    let mut keyboard = Keyboard {
        keys: None,
        typed: Vec::new(),
    };
    // raw for the answers alone, so that what the request prints, an error say, is printed as a line. The keys are read
    // from here on: raw first, as a console read already waiting keeps the mode it began in
    if term::stdout_is_tty()
        && let Some(raw) = term::Raw::enter()
    {
        let (tx, rx) = mpsc::channel();
        let pending = Arc::new(AtomicUsize::new(0));
        spawn_keys(tx.clone(), pending.clone());
        let answer = kitty_keyboard(&rx, &pending);
        drop(raw);
        match answer {
            Answer::Kitty(typed) => keyboard.typed = typed,
            Answer::Lacks => return fail(NEEDS_KITTY),
            Answer::Silent => return fail(SILENT),
            Answer::Gone => return fail("the terminal's input ended"),
        }
        keyboard.keys = Some((tx, rx, pending));
    }
    let (stream, first) = match ask(&request) {
        Ok(a) => a,
        Err(code) => return code,
    };
    let Msg::Attached {
        sid,
        name,
        host,
        key,
        pipes,
        ..
    } = first
    else {
        return unexpected(&first);
    };
    session(stream, sid, name, host, key, pipes, keyboard)
}

/// what a session's terminal needs for delish to draw on it: Ctrl+` is told from Ctrl+Space only with the kitty
/// keyboard
pub const NEEDS_KITTY: &str =
    "a session on a terminal needs the kitty keyboard protocol, which this terminal lacks";

/// what is said when the terminal does not answer whether it has the kitty keyboard in time
const SILENT: &str = "the terminal did not say whether it has the kitty keyboard protocol, which a session on it needs";

/// how long a terminal has to answer whether it has the kitty keyboard, a slow link's included
const KITTY_WAIT: Duration = Duration::from_secs(5);

/// what a terminal answered about the kitty keyboard
#[derive(Debug, PartialEq, Eq)]
enum Answer {
    /// it has it; the keys typed while it answered
    Kitty(Vec<u8>),
    Lacks,
    /// no answer in time
    Silent,
    /// the keys ended before it
    Gone,
}

/// what a session's client has of its keyboard before the session: when the terminal was asked about the kitty
/// keyboard, the keys, read on their own thread since, with those typed while it answered
struct Keyboard {
    keys: Option<(Sender<Event>, Receiver<Event>, Arc<AtomicUsize>)>,
    typed: Vec<u8>,
}

/// whether the terminal has the kitty keyboard: it is asked, and its answer read from the keys, ended by the device
/// attributes every terminal gives. The keys typed meanwhile, before the answer or after it, go to the session
fn kitty_keyboard(rx: &Receiver<Event>, pending: &AtomicUsize) -> Answer {
    if write_all(&mut io::stdout().lock(), keyboard::ASK).is_err() {
        return Answer::Gone;
    }
    kitty_answer(rx, pending, Instant::now() + KITTY_WAIT)
}

/// the terminal's answer about the kitty keyboard, read from the keys until `until`
fn kitty_answer(rx: &Receiver<Event>, pending: &AtomicUsize, until: Instant) -> Answer {
    let (mut held, mut typed, mut kitty, mut answered) = (Vec::new(), Vec::new(), false, false);
    while !answered {
        let bytes = match rx.recv_timeout(until.saturating_duration_since(Instant::now())) {
            Ok(Event::Keys(bytes)) => bytes,
            Ok(_) => return Answer::Gone,
            Err(_) => return Answer::Silent,
        };
        pending.fetch_sub(bytes.len(), Ordering::Relaxed);
        for got in keyboard::pane_keys(&mut held, &bytes) {
            match got {
                Got::Kitty(_) if !answered => kitty = true,
                Got::Device(_) if !answered => answered = true,
                Got::Pane => typed.extend_from_slice(keyboard::PANE),
                Got::Keys(k) | Got::Kitty(k) | Got::Device(k) => typed.extend(k),
            }
        }
    }
    typed.extend(held);
    if kitty {
        Answer::Kitty(typed)
    } else {
        Answer::Lacks
    }
}

fn done(request: Msg) -> i32 {
    match answer(&request) {
        Ok(Msg::Done { lines, ok }) => {
            for l in lines {
                println!("{l}");
            }
            if ok { 0 } else { 1 }
        }
        Ok(m) => unexpected(&m),
        Err(code) => code,
    }
}

fn route(host: String) -> i32 {
    match answer(&Msg::Route { host: host.clone() }) {
        Ok(Msg::Routed { hops }) => {
            print!("{}", format_route(&host, &hops));
            0
        }
        Ok(m) => unexpected(&m),
        Err(code) => code,
    }
}

fn ping(host: String) -> i32 {
    match answer(&Msg::Ping { host: host.clone() }) {
        Ok(Msg::Routed { hops }) => match hops.last() {
            Some((name, ms)) => {
                println!("{name} answered in {ms} ms");
                0
            }
            None => fail(format!("{host} is this machine")),
        },
        Ok(m) => unexpected(&m),
        Err(code) => code,
    }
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
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    match msg::read(&mut stream) {
        Ok(Some(Msg::Hello { version, .. })) if msg::daemon(&version) == msg::DAEMON => {
            let running = msg::release(&version);
            if running == msg::VERSION {
                println!("delishd {running} is listening on {}", path.display());
            } else {
                println!(
                    "delishd {running} is listening on {}, the same delishd as this delish {}'s",
                    path.display(),
                    msg::VERSION
                );
            }
            0
        }
        Ok(Some(Msg::Hello { version, .. })) => {
            println!(
                "delishd {} is listening on {}, and this delish is {}: {}",
                msg::release(&version),
                path.display(),
                msg::VERSION,
                crate::upgrade::MOVE_HINT
            );
            3
        }
        _ => {
            println!(
                "a delishd this delish {} cannot read is listening on {}: {}",
                msg::VERSION,
                path.display(),
                crate::upgrade::MOVE_HINT
            );
            3
        }
    }
}

fn route_hint(hops: &[(String, u32)]) -> &'static str {
    if hops.len() == 1 { "  direct" } else { "" }
}

pub fn format_route(host: &str, hops: &[(String, u32)]) -> String {
    if hops.is_empty() {
        return format!("{host} is this machine\n");
    }
    hops.iter().fold(String::new(), |mut out, (name, ms)| {
        let _ = writeln!(out, "{name}  {ms} ms{}", route_hint(hops));
        out
    })
}

// the list

/// what a list needs to know about this machine and the clock
pub struct Where<'a> {
    /// every host in `hosts`, by its key
    pub known: &'a [(String, Key)],
    /// this machine's name, for an entry whose host is not in `hosts`
    pub me: &'a str,
    pub home: &'a str,
    /// unix seconds
    pub now: u64,
}

impl Where<'_> {
    fn host(&self, key: &Key) -> &str {
        self.known
            .iter()
            .find(|(_, k)| k == key)
            .map_or(self.me, |(name, _)| name)
    }

    fn wanted(&self, host: &str, wanted: &[String]) -> bool {
        wanted.is_empty()
            || wanted
                .iter()
                .any(|w| w == host || (w == cli::THIS_MACHINE && host == self.me))
    }

    fn age(&self, e: &Entry) -> u64 {
        self.now.saturating_sub(e.started)
    }
}

/// `hosts` is `list`'s filter: no hosts, no filter
pub fn filter(
    entries: Vec<Entry>,
    unreachable: Vec<(String, String)>,
    hosts: &[String],
    w: &Where,
) -> (Vec<Entry>, Vec<(String, String)>) {
    (
        entries
            .into_iter()
            .filter(|e| w.wanted(w.host(&e.host), hosts))
            .collect(),
        unreachable
            .into_iter()
            .filter(|(h, _)| w.wanted(h, hosts))
            .collect(),
    )
}

/// `45s`, `10m`, `2h`, `1d`
pub fn format_age(secs: u64) -> String {
    match secs {
        0..60 => format!("{secs}s"),
        60..3600 => format!("{}m", secs / 60),
        3600..86400 => format!("{}h", secs / 3600),
        _ => format!("{}d", secs / 86400),
    }
}

/// the home directory as `~`, when the path is in it
pub fn tilde(cwd: &str, home: &str) -> String {
    let home = home.trim_end_matches(['/', '\\']);
    match cwd.strip_prefix(home) {
        Some("") if !home.is_empty() => "~".into(),
        Some(rest) if !home.is_empty() && rest.starts_with(['/', '\\']) => format!("~{rest}"),
        _ => cwd.into(),
    }
}

/// the sessions, with the layouts each is in when any is in one
/// rows as columns two spaces apart, the last not padded
fn columns(rows: &[Vec<String>]) -> String {
    let n = rows.first().map_or(0, Vec::len);
    let widths: Vec<usize> = (0..n.saturating_sub(1))
        .map(|c| rows.iter().map(|r| r[c].chars().count()).max().unwrap_or(0) + 2)
        .collect();
    let mut out = String::new();
    for r in rows {
        for (cell, width) in r.iter().zip(&widths) {
            let _ = write!(out, "{cell:<width$}");
        }
        out.push_str(&r[n - 1]);
        out.push('\n');
    }
    out
}

/// the layouts: each one's apps joined, tab groups, panes, and the sessions in them
pub fn format_layouts(layouts: &[LayoutEntry], w: &Where) -> String {
    if layouts.is_empty() {
        return "no layouts\n".into();
    }
    let mut rows = vec![
        ["LAYOUT", "HOST", "APPS", "TABS", "PANES", "SESSIONS"]
            .map(String::from)
            .to_vec(),
    ];
    for l in layouts {
        let mut sessions = l.sids.clone();
        sessions.sort();
        sessions.dedup();
        rows.push(vec![
            l.name.clone(),
            w.host(&l.host).into(),
            l.apps.to_string(),
            l.tabs.to_string(),
            l.sids.len().to_string(),
            sessions.len().to_string(),
        ]);
    }
    columns(&rows)
}

pub fn format_list(
    entries: &[Entry],
    in_layouts: &[Vec<String>],
    unreachable: &[(String, String)],
    w: &Where,
) -> String {
    let mut rows = vec![["NAME", "HOST", "COMMAND", "CWD", "AGE", "CLIENTS"].map(String::from)];
    let with_layouts = in_layouts.iter().any(|l| !l.is_empty());
    for e in entries {
        let command = if e.pipes {
            format!("{} (pipes)", e.command)
        } else {
            e.command.clone()
        };
        rows.push([
            e.name.clone(),
            w.host(&e.host).into(),
            command,
            tilde(&e.cwd, w.home),
            format_age(w.age(e)),
            e.clients.to_string(),
        ]);
    }
    let rows: Vec<Vec<String>> = rows
        .into_iter()
        .enumerate()
        .map(|(i, r)| {
            let mut r = r.to_vec();
            if with_layouts {
                r.push(match i {
                    0 => "LAYOUTS".into(),
                    i => in_layouts
                        .get(i - 1)
                        .map(|l| l.join(", "))
                        .unwrap_or_default(),
                });
            }
            r
        })
        .collect();
    let mut out = columns(&rows);
    let first = rows.iter().map(|r| r[0].chars().count()).max().unwrap_or(0) + 2;
    for (host, why) in unreachable {
        let _ = writeln!(
            out,
            "{host:<0$}not reachable: {why}",
            first.max(host.chars().count() + 2)
        );
    }
    out
}

fn json_string(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// one array: each session's name, host, command, cwd as it is there, age in seconds, clients, whether it is on
/// pipes, and the layouts it is in
pub fn json(entries: &[Entry], in_layouts: &[Vec<String>], w: &Where) -> String {
    let objects: Vec<String> = entries
        .iter()
        .enumerate()
        .map(|(i, e)| {
            let layouts: Vec<String> = in_layouts
                .get(i)
                .map(|l| l.iter().map(|n| json_string(n)).collect())
                .unwrap_or_default();
            format!(
                "{{\"name\":{},\"host\":{},\"command\":{},\"cwd\":{},\"age\":{},\"clients\":{},\"pipes\":{},\"layouts\":[{}]}}",
                json_string(&e.name),
                json_string(w.host(&e.host)),
                json_string(&e.command),
                json_string(&e.cwd),
                w.age(e),
                e.clients,
                e.pipes,
                layouts.join(",")
            )
        })
        .collect();
    format!("[{}]", objects.join(","))
}

/// one array: each layout's name, host, apps joined, tab groups, panes and distinct sessions
pub fn json_layouts(layouts: &[LayoutEntry], w: &Where) -> String {
    let objects: Vec<String> = layouts
        .iter()
        .map(|l| {
            let mut sessions = l.sids.clone();
            sessions.sort();
            sessions.dedup();
            format!(
                "{{\"name\":{},\"host\":{},\"apps\":{},\"tabs\":{},\"panes\":{},\"sessions\":{}}}",
                json_string(&l.name),
                json_string(w.host(&l.host)),
                l.apps,
                l.tabs,
                l.sids.len(),
                sessions.len()
            )
        })
        .collect();
    format!("[{}]", objects.join(","))
}

fn list(hosts: &[String], as_json: bool, show: cli::Show) -> i32 {
    let (entries, unreachable, here, names, layouts) = match answer(&Msg::List) {
        Ok(Msg::Sessions {
            entries,
            unreachable,
            here,
            names,
            layouts,
            ..
        }) => (entries, unreachable, here, names, layouts),
        Ok(m) => return unexpected(&m),
        Err(code) => return code,
    };
    // the hosts as this machine's delishd names them, whether or not they are in `hosts`
    let known: Vec<(String, Key)> = names.into_iter().map(|(k, n)| (n, k)).collect();
    let (me, home) = (here, sock::home().to_string_lossy().into_owned());
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let w = Where {
        known: &known,
        me: &me,
        home: &home,
        now,
    };
    let in_layouts = |e: &Entry| -> Vec<String> {
        layouts
            .iter()
            .filter(|l| l.sids.contains(&e.sid))
            .map(|l| format!("{}@{}", l.name, w.host(&l.host)))
            .collect()
    };
    let (entries, unreachable) = filter(entries, unreachable, hosts, &w);
    let named: Vec<Vec<String>> = entries.iter().map(in_layouts).collect();
    let mut layouts = layouts;
    layouts.retain(|l| w.wanted(w.host(&l.host), hosts));
    if as_json {
        match show {
            cli::Show::Layouts => println!("{}", json_layouts(&layouts, &w)),
            _ => println!("{}", json(&entries, &named, &w)),
        }
        for (host, why) in &unreachable {
            eprintln!("delish: {host} not reachable: {why}");
        }
        return 0;
    }
    let mut out = String::new();
    if show != cli::Show::Layouts {
        out.push_str(&format_list(&entries, &named, &unreachable, &w));
    }
    if show == cli::Show::Layouts || (show == cli::Show::Both && !layouts.is_empty()) {
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(&format_layouts(&layouts, &w));
    }
    print!("{out}");
    0
}

// a session's messages

/// the input this client has sent, by offset, and the last of it kept until the session says it has it
pub struct Outgoing {
    sent: u64,
    kept: VecDeque<u8>,
}

impl Outgoing {
    pub fn new() -> Outgoing {
        Outgoing::starting_at(0)
    }

    /// for a session that already has this much of this client's input, from an attach before
    pub fn starting_at(sent: u64) -> Outgoing {
        Outgoing {
            sent,
            kept: VecDeque::new(),
        }
    }

    /// the offset of the first byte kept
    fn base(&self) -> u64 {
        self.sent - self.kept.len() as u64
    }

    /// input to send: every byte is counted, and the last KEEP of them are kept
    pub fn input(&mut self, data: &[u8]) -> Msg {
        let offset = self.sent;
        self.sent += data.len() as u64;
        self.kept.extend(data);
        if self.kept.len() > KEEP {
            let cut = self.kept.len() - KEEP;
            self.kept.drain(..cut);
        }
        Msg::Input {
            offset,
            data: data.to_vec(),
        }
    }

    /// the session has all input before `input`
    pub fn acked(&mut self, input: u64) {
        let drop = input
            .saturating_sub(self.base())
            .min(self.kept.len() as u64);
        self.kept.drain(..drop as usize);
    }

    /// the kept input from `from` on, at the offsets it had, for a session that has less than was sent
    pub fn resend(&self, from: u64) -> Vec<Msg> {
        let from = from.max(self.base());
        let skip = (from - self.base()) as usize;
        let bytes: Vec<u8> = self.kept.iter().skip(skip).copied().collect();
        bytes
            .chunks(64 << 10)
            .enumerate()
            .map(|(i, c)| Msg::Input {
                offset: from + (i * (64 << 10)) as u64,
                data: c.to_vec(),
            })
            .collect()
    }

    pub fn kept(&self) -> usize {
        self.kept.len()
    }
}

impl Default for Outgoing {
    fn default() -> Self {
        Outgoing::new()
    }
}

/// what the loop does for a message
#[derive(Debug, PartialEq, Eq)]
pub enum Step {
    Stdout(Vec<u8>),
    Stderr(Vec<u8>),
    /// a line for the user, on stderr
    Say(String),
    /// a line for the user as the session goes on: over a drawn session, so as not to write into its screen, else on
    /// stderr
    Tell(String),
    /// the session has this much of the input
    Acked(u64),
    /// the stream is lost: resume
    Lost,
    /// the client ends with this code
    Done(i32),
    /// output came while the client was hidden
    Activity,
}

/// the session's messages as they arrive: the output this client has, so that a resume gets what it lacks and a
/// repeat is not written twice, and when it is acknowledged
pub struct Incoming {
    name: String,
    output: u64,
    acked: u64,
    unacked_since: Option<Instant>,
}

impl Incoming {
    pub fn new(name: String) -> Incoming {
        Incoming {
            name,
            output: 0,
            acked: 0,
            unacked_since: None,
        }
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn output(&self) -> u64 {
        self.output
    }

    pub fn handle(&mut self, m: Msg, now: Instant) -> Vec<Step> {
        match m {
            Msg::Output {
                offset,
                stderr,
                data,
            } => {
                let skip = self.output.saturating_sub(offset).min(data.len() as u64) as usize;
                self.output = self.output.max(offset + data.len() as u64);
                if self.output > self.acked {
                    self.unacked_since.get_or_insert(now);
                }
                match (&data[skip..], stderr) {
                    ([], _) => vec![],
                    (fresh, true) => vec![Step::Stderr(fresh.to_vec())],
                    (fresh, false) => vec![Step::Stdout(fresh.to_vec())],
                }
            }
            Msg::Redraw { offset, data } => {
                self.output = offset;
                self.acked = offset;
                self.unacked_since = None;
                vec![Step::Stdout(data)]
            }
            Msg::InputAck { input } => vec![Step::Acked(input)],
            Msg::Exit { code } => vec![Step::Done(code)],
            Msg::Closed { by } => vec![
                Step::Say(format!("{} was closed by {by}", self.name)),
                Step::Done(CLOSED),
            ],
            Msg::Detached { why } => vec![
                Step::Say(format!("left {}: {why}", self.name)),
                Step::Done(0),
            ],
            Msg::Renamed { name } => {
                let say = format!("this session is now {name}");
                self.name = name;
                vec![Step::Tell(say)]
            }
            Msg::Lost { .. } => vec![Step::Lost],
            Msg::Activity => vec![Step::Activity],
            Msg::Error(why) => vec![Step::Say(format!("delish: {why}")), Step::Done(255)],
            _ => vec![],
        }
    }

    /// the acknowledgement to send now, if the output not yet acknowledged has come to ACK_BYTES, or has waited
    /// ACK_AFTER
    pub fn ack_due(&mut self, now: Instant) -> Option<Msg> {
        let waited = self.unacked_since.is_some_and(|s| now >= s + ACK_AFTER);
        if self.output > self.acked && (self.output - self.acked >= ACK_BYTES || waited) {
            self.acked = self.output;
            self.unacked_since = None;
            return Some(Msg::OutputAck {
                output: self.output,
            });
        }
        None
    }

    /// when `ack_due` will be true for what has come so far
    pub fn ack_by(&self) -> Option<Instant> {
        self.unacked_since.map(|s| s + ACK_AFTER)
    }

    /// a resume tells the server what this client has, which acknowledges it
    pub fn resumed(&mut self) {
        self.acked = self.output;
        self.unacked_since = None;
    }
}

pub fn left(name: &str) -> String {
    format!("left {name}; delish join {name} to return")
}

/// the sessions a list answered, as the sessions box shows them: those on pipes left out, as a terminal cannot be
/// switched to one, and `sid`'s marked as this client's
pub fn items(l: Listing, sid: &Sid, home: &str, now: u64) -> Vec<Item> {
    let known: Vec<(String, Key)> = l.names.into_iter().map(|(k, n)| (n, k)).collect();
    let w = Where {
        known: &known,
        me: &l.here,
        home,
        now,
    };
    let mut items: Vec<Item> = l
        .entries
        .iter()
        .filter(|e| !e.pipes)
        .map(|e| Item {
            name: e.name.clone(),
            host: w.host(&e.host).into(),
            key: e.host,
            command: e.command.clone(),
            cwd: tilde(&e.cwd, home),
            age: format_age(w.age(e)),
            clients: e.clients,
            here: e.sid == *sid,
        })
        .collect();
    items.sort_by(|a, b| (&a.host, &a.name).cmp(&(&b.host, &b.name)));
    items
}

/// a list's answer as `delish list` prints it
fn listed(l: Listing) -> String {
    let known: Vec<(String, Key)> = l.names.into_iter().map(|(k, n)| (n, k)).collect();
    let home = sock::home().to_string_lossy().into_owned();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let w = Where {
        known: &known,
        me: &l.here,
        home: &home,
        now,
    };
    format_list(&l.entries, &[], &l.unreachable, &w)
}

/// a list's answer
pub struct Listing {
    pub entries: Vec<Entry>,
    pub unreachable: Vec<(String, String)>,
    pub names: Vec<(Key, String)>,
    pub here: String,
}

// the session loop

/// the terminal, taken over for a session: raw, and for a session drawn on it (a pty, shown on a terminal), on its
/// alternate screen with the mouse reported, so the session's scrollback is delish's and the wheel reaches it; all of
/// it given back on drop, before anything is said
struct Taken {
    _raw: term::Raw,
    drawn: bool,
}

/// the terminal's title kept (to be given back), the alternate screen, the mouse reported (buttons, drags with one
/// held, in SGR's encoding), and its theme reported as it changes
const TAKE: &str = "\x1b[22;0t\x1b[?1049h\x1b[?1000h\x1b[?1002h\x1b[?1006h\x1b[?2031h";
/// which theme the terminal is in, for the session attached
const ASK_THEME: &[u8] = b"\x1b[?996n";
/// everything the session's frames may have set on the terminal, undone: the mouse, focus reports, the cursor's shape,
/// the keyboard's extended keys, the title, the progress shown, theme reports; then the alternate screen is left
const GIVE: &str = "\x1b]9;4;0\x1b\\\x1b[?2031l\x1b[?1006l\x1b[?1002l\x1b[?1000l\x1b[?1004l\x1b[0 q\x1b[=0;1u\x1b[?2004l\x1b[?1l\x1b>\x1b[23;0t\x1b[?1049l";

impl Taken {
    fn new(raw: term::Raw, drawn: bool) -> Taken {
        if drawn {
            let mut out = io::stdout().lock();
            let _ =
                write_all(&mut out, TAKE.as_bytes()).and_then(|_| write_all(&mut out, ASK_THEME));
        }
        Taken { _raw: raw, drawn }
    }
}

impl Drop for Taken {
    fn drop(&mut self) {
        if self.drawn {
            let _ = write_all(&mut io::stdout().lock(), GIVE.as_bytes());
        }
    }
}

/// what came of the keyboard, read for what delish itself takes from it
#[derive(Debug, PartialEq, Eq)]
enum Pressed {
    /// keys for the session
    Typed(Vec<u8>),
    /// a mouse report (`ESC [ < b ; x ; y M` or `m`)
    Mouse(Vec<u8>),
    /// the terminal's theme report, for the session even while the pane is open
    Theme(Vec<u8>),
}

/// whether bytes from the terminal hold a key typed, and not only: the terminal reporting its focus (`ESC [ I`,
/// `ESC [ O`); a key let go (kitty's keyboard: event type 3, after the modifiers); or an answer to what a program
/// asked the terminal (a CSI that starts with `?` or `>`, or ends in `t` or `$y`; an OSC, DCS or APC string)
fn key_typed(bytes: &[u8]) -> bool {
    let mut rest = bytes;
    while !rest.is_empty() {
        if rest.starts_with(b"\x1b[I") || rest.starts_with(b"\x1b[O") {
            rest = &rest[3..];
            continue;
        }
        if let [0x1b, b']' | b'P' | b'_', ..] = rest {
            // a string, to BEL or ESC backslash
            let bel = rest.iter().position(|&b| b == 7).map(|i| i + 1);
            let st = rest.windows(2).position(|w| w == b"\x1b\\").map(|i| i + 2);
            match bel.into_iter().chain(st).min() {
                Some(end) => {
                    rest = &rest[end..];
                    continue;
                }
                None => return false,
            }
        }
        if rest.starts_with(b"\x1b[")
            && let Some(end) = rest[2..].iter().position(|b| (0x40..=0x7e).contains(b))
        {
            let (params, last) = (&rest[2..2 + end], rest[2 + end]);
            let released = params
                .split(|&b| b == b';')
                .nth(1)
                .and_then(|mods| mods.split(|&b| b == b':').nth(1))
                == Some(&b"3"[..]);
            let answer = matches!(params.first(), Some(b'?' | b'>'))
                || last == b't'
                || (params.ends_with(b"$") && last == b'y');
            if released || answer {
                rest = &rest[3 + end..];
                continue;
            }
        }
        return true;
    }
    false
}

/// the keyboard's bytes as keys and mouse reports; a report cut off at the end waits in `held` for the rest
fn split_keys(held: &mut Vec<u8>, bytes: &[u8]) -> Vec<Pressed> {
    let mut all = std::mem::take(held);
    all.extend_from_slice(bytes);
    let mut out = Vec::new();
    let mut typed = Vec::new();
    let mut i = 0;
    while i < all.len() {
        let rest = &all[i..];
        if rest.starts_with(b"\x1b[<") {
            match rest.iter().position(|&b| b == b'M' || b == b'm') {
                Some(end) => {
                    if !typed.is_empty() {
                        out.push(Pressed::Typed(std::mem::take(&mut typed)));
                    }
                    out.push(Pressed::Mouse(rest[..=end].to_vec()));
                    i += end + 1;
                }
                None => {
                    *held = rest.to_vec();
                    break;
                }
            }
            continue;
        }
        if let Some(report) = [DARK, LIGHT].into_iter().find(|r| rest.starts_with(r)) {
            if !typed.is_empty() {
                out.push(Pressed::Typed(std::mem::take(&mut typed)));
            }
            out.push(Pressed::Theme(report.to_vec()));
            i += report.len();
            continue;
        }
        if rest.len() > 3 && (DARK.starts_with(rest) || LIGHT.starts_with(rest)) {
            *held = rest.to_vec();
            break;
        }
        typed.push(all[i]);
        i += 1;
    }
    if !typed.is_empty() {
        out.push(Pressed::Typed(typed));
    }
    out
}

#[allow(clippy::large_enum_variant)]
enum Event {
    /// from the connection of this generation: a message, a clean end, or an error
    Net(u64, io::Result<Option<Msg>>),
    Keys(Vec<u8>),
    KeysEnd,
    Resized(Size),
    /// the sessions, for the box, and what a request made before asking for them came to, and whether it was done
    Listed(Result<Listing, String>, Option<(String, bool)>),
}

/// what is drawn over the session
enum Overlay {
    None,
    Note(Vec<Vec<Piece>>),
    Menu(Box<Menu>),
}

fn read_loop(generation: u64, mut stream: Stream, tx: Sender<Event>) {
    loop {
        let m = msg::read(&mut stream);
        let last = !matches!(m, Ok(Some(_)));
        if tx.send(Event::Net(generation, m)).is_err() || last {
            break;
        }
    }
}

struct Retry {
    at: Instant,
    wait: Duration,
}

enum Dial {
    Up(Stream, u64),
    Again,
    Fatal(i32),
}

struct Live {
    sid: Sid,
    host: String,
    /// the session's host, where a resume goes
    key: Key,
    size: Size,
    out: Outgoing,
    inc: Incoming,
    raw: Option<Taken>,
    /// whether the keys come from a terminal
    tty: bool,
    /// what came of the keyboard that was not yet a whole key, once the mouse is taken out
    pane_held: Vec<u8>,
    /// what came of the keyboard that was not yet a whole mouse report or key
    held: Vec<u8>,
    /// the server's stream: none while the client waits to resume
    conn: Option<Stream>,
    generation: u64,
    down: Option<Retry>,
    eof: bool,
    closing: bool,
    pending: Arc<AtomicUsize>,
    tx: Sender<Event>,
    overlay: Overlay,
    /// when the sessions box asks for the sessions again
    relist_at: Option<Instant>,
    /// the name this client is renaming its own session to: the box says how that went, so delishd's word that the
    /// session has it is not said over it
    renaming: Option<String>,
}

fn session(
    stream: Stream,
    sid: Sid,
    name: String,
    host: String,
    key: Key,
    pipes: bool,
    keyboard: Keyboard,
) -> i32 {
    let tty = term::is_tty();
    let Keyboard { keys, typed } = keyboard;
    let raw = if tty {
        term::Raw::enter().map(|r| Taken::new(r, !pipes && term::stdout_is_tty()))
    } else {
        None
    };
    // the keys are read once raw, unless they have been since the terminal was asked
    let (tx, rx, pending) = keys.unwrap_or_else(|| {
        let (tx, rx) = mpsc::channel();
        let pending = Arc::new(AtomicUsize::new(0));
        spawn_keys(tx.clone(), pending.clone());
        (tx, rx, pending)
    });
    let size = term::size().unwrap_or(FALLBACK);
    let mut live = Live {
        sid,
        host,
        key,
        size,
        out: Outgoing::new(),
        inc: Incoming::new(name),
        raw,
        tty,
        pane_held: Vec::new(),
        held: Vec::new(),
        conn: None,
        generation: 0,
        down: None,
        eof: false,
        closing: false,
        pending: pending.clone(),
        tx: tx.clone(),
        overlay: Overlay::None,
        relist_at: None,
        renaming: None,
    };
    live.connected(stream);
    if !typed.is_empty()
        && let Some(code) = live.keys(&typed)
    {
        return code;
    }
    if tty {
        spawn_resizes(tx, size);
    }
    loop {
        let now = Instant::now();
        let by = [
            live.inc.ack_by(),
            live.down.as_ref().map(|r| r.at),
            live.relist_at,
        ]
        .into_iter()
        .flatten()
        .min();
        let wait = by.map_or(ACK_AFTER, |t| t.saturating_duration_since(now));
        let end = match rx.recv_timeout(wait) {
            Ok(ev) => live.event(ev),
            Err(_) => None,
        };
        if let Some(code) = end {
            return code;
        }
        if live.down.as_ref().is_some_and(|r| Instant::now() >= r.at)
            && let Some(code) = live.resume()
        {
            return code;
        }
        if let Some(ack) = live.inc.ack_due(Instant::now()) {
            live.send(&ack);
        }
        live.relist_due();
    }
}

fn spawn_keys(tx: Sender<Event>, pending: Arc<AtomicUsize>) {
    thread::spawn(move || {
        let mut stdin = io::stdin().lock();
        let mut buf = [0u8; 4096];
        loop {
            while pending.load(Ordering::Relaxed) > PENDING {
                thread::sleep(Duration::from_millis(2));
            }
            match io::Read::read(&mut stdin, &mut buf) {
                Ok(0) | Err(_) => {
                    let _ = tx.send(Event::KeysEnd);
                    break;
                }
                Ok(n) => {
                    pending.fetch_add(n, Ordering::Relaxed);
                    if tx.send(Event::Keys(buf[..n].to_vec())).is_err() {
                        break;
                    }
                }
            }
        }
    });
}

/// a resize has no portable signal to wait on, so the size is looked at a few times a second
fn spawn_resizes(tx: Sender<Event>, mut last: Size) {
    thread::spawn(move || {
        loop {
            thread::sleep(Duration::from_millis(250));
            if let Some(now) = term::size()
                && now != last
            {
                last = now;
                if tx.send(Event::Resized(now)).is_err() {
                    break;
                }
            }
        }
    });
}

/// the terminal's progress, busy for as long as it takes: shown while the client reconnects
const BUSY: &str = "\x1b]9;4;3\x1b\\";
/// the terminal's progress, cleared
const IDLE: &str = "\x1b]9;4;0\x1b\\";

impl Live {
    /// a line on stderr, ended as the terminal needs: raw mode does not turn `\n` into a return
    fn say(&self, line: &str) {
        let nl = if self.raw.is_some() { "\r\n" } else { "\n" };
        let mut e = io::stderr().lock();
        let _ = write!(e, "{line}{nl}");
        let _ = e.flush();
    }

    /// the terminal put back, then why this client ends
    fn die(&mut self, why: impl std::fmt::Display) -> i32 {
        self.raw = None;
        fail(why)
    }

    fn connected(&mut self, stream: Stream) {
        self.generation += 1;
        if let Ok(reader) = stream.try_clone() {
            let (g, tx) = (self.generation, self.tx.clone());
            thread::spawn(move || read_loop(g, reader, tx));
            self.conn = Some(stream);
        }
    }

    /// a write that fails is not acted on: the stream's reader says it ended, after whatever the server sent before
    /// it did, which may be the very message that ends this client
    fn send(&mut self, m: &Msg) {
        if let Some(conn) = self.conn.as_mut() {
            let _ = msg::write(conn, m);
        }
    }

    fn lose(&mut self) {
        if let Some(conn) = self.conn.take() {
            let _ = conn.shutdown(Shutdown::Both);
        }
        self.generation += 1;
        if self.down.is_none() {
            self.say(&format!("reconnecting to {}…", self.host));
            self.progress(BUSY);
        }
        self.down = Some(Retry {
            at: Instant::now() + RETRY.0,
            wait: RETRY.0,
        });
    }

    fn event(&mut self, ev: Event) -> Option<i32> {
        match ev {
            Event::Net(g, _) if g != self.generation => None,
            Event::Net(_, Ok(Some(m))) => {
                let steps = self.inc.handle(m, Instant::now());
                self.apply(steps)
            }
            Event::Net(..) => {
                self.lose();
                None
            }
            Event::Resized(size) => {
                self.size = size;
                self.send(&Msg::Resize(size));
                None
            }
            Event::Keys(bytes) => {
                self.pending.fetch_sub(bytes.len(), Ordering::Relaxed);
                self.keys(&bytes)
            }
            Event::Listed(got, said) if !self.drawn() => {
                if said.is_some_and(|(_, done)| !done) {
                    self.renaming = None;
                }
                match got {
                    Ok(l) => {
                        for line in listed(l).lines() {
                            self.say(line);
                        }
                    }
                    Err(e) => self.say(&format!("delish: {e}")),
                }
                None
            }
            Event::Listed(got, said) => {
                if said.as_ref().is_some_and(|(_, done)| !done) {
                    self.renaming = None;
                }
                if let Overlay::Menu(m) = &mut self.overlay {
                    self.relist_at = Some(Instant::now() + menu::RELIST_EVERY);
                    match got {
                        Ok(l) => {
                            let home = sock::home().to_string_lossy().into_owned();
                            let now = SystemTime::now()
                                .duration_since(UNIX_EPOCH)
                                .map_or(0, |d| d.as_secs());
                            m.fill(items(l, &self.sid, &home, now));
                        }
                        Err(e) => m.say(e),
                    }
                    if let Some((said, _)) = said {
                        m.say(said);
                    }
                    self.paint();
                }
                None
            }
            Event::KeysEnd => {
                if self.tty {
                    return Some(self.leave());
                }
                self.eof = true;
                self.send(&Msg::Eof);
                None
            }
        }
    }

    fn apply(&mut self, steps: Vec<Step>) -> Option<i32> {
        if steps.iter().any(|s| matches!(s, Step::Done(_))) {
            self.raw = None;
        }
        for step in steps {
            let wrote = match step {
                Step::Stdout(mut d) => {
                    // a frame draws over what is shown over it, which is drawn again after it
                    d.extend(self.overlay_paint().into_bytes());
                    write_all(&mut io::stdout().lock(), &d)
                }
                Step::Stderr(d) => write_all(&mut io::stderr().lock(), &d),
                Step::Say(s) => {
                    self.say(&s);
                    Ok(())
                }
                Step::Tell(s) => {
                    let own = self.renaming.take_if(|to| *to == self.inc.name).is_some();
                    if !self.drawn() {
                        self.say(&s);
                    } else if let Overlay::Menu(m) = &mut self.overlay {
                        if !own {
                            m.say(s);
                            self.paint();
                        }
                    } else {
                        self.show(Overlay::Note(vec![vec![Piece::Text(s)]]));
                    }
                    Ok(())
                }
                Step::Acked(n) => {
                    self.out.acked(n);
                    Ok(())
                }
                Step::Lost => {
                    self.lose();
                    Ok(())
                }
                Step::Done(code) => return Some(code),
                // the CLI never hides its session
                Step::Activity => Ok(()),
            };
            if let Err(e) = wrote {
                return Some(self.die(e));
            }
        }
        None
    }

    fn keys(&mut self, bytes: &[u8]) -> Option<i32> {
        if matches!(self.overlay, Overlay::Menu(_)) {
            let mut typed = Vec::new();
            for piece in split_keys(&mut self.held, bytes) {
                match piece {
                    Pressed::Typed(b) => typed.extend(b),
                    Pressed::Theme(b) => {
                        let m = self.out.input(&b);
                        self.send(&m);
                    }
                    Pressed::Mouse(_) => {}
                }
            }
            return self.menu_keys(&typed);
        }
        if self.raw.is_some() && self.down.is_some() && keyboard::ctrl_c(bytes) {
            return Some(self.leave());
        }
        if !self.drawn() {
            let m = self.out.input(bytes);
            self.send(&m);
            return None;
        }
        let pieces = split_keys(&mut self.held, bytes);
        // a note stays until a key is typed: a mouse report, a focus report or a key let go is no key
        let pressed = |p: &Pressed| matches!(p, Pressed::Typed(b) if key_typed(b));
        if matches!(self.overlay, Overlay::Note(_)) && pieces.iter().any(pressed) {
            self.unshow();
        }
        let mut typed = Vec::new();
        for piece in pieces {
            match piece {
                Pressed::Typed(b) => typed.extend(b),
                Pressed::Mouse(data) => self.send(&Msg::Mouse { data }),
                // never the pane's, even with Ctrl+` in the same read
                Pressed::Theme(b) => {
                    let m = self.out.input(&b);
                    self.send(&m);
                }
            }
        }
        // Ctrl+` opens the pane only over a session drawn here: piped keys go as they come
        if !self.drawn() {
            let m = self.out.input(&typed);
            self.send(&m);
            return None;
        }
        for got in keyboard::pane_keys(&mut self.pane_held, &typed) {
            match got {
                // the keys after Ctrl+`, read together with it, are the pane's
                Got::Keys(b) if matches!(self.overlay, Overlay::Menu(_)) => {
                    if let Some(code) = self.menu_keys(&b) {
                        return Some(code);
                    }
                }
                Got::Pane => {
                    self.show(Overlay::Menu(Box::new(Menu::loading())));
                    self.list(None);
                }
                Got::Keys(b) | Got::Kitty(b) | Got::Device(b) => {
                    let m = self.out.input(&b);
                    self.send(&m);
                }
            }
        }
        None
    }

    /// the terminal's progress (OSC 9;4), for a session drawn on it
    fn progress(&self, osc: &str) {
        if self.drawn() {
            let _ = write_all(&mut io::stdout().lock(), osc.as_bytes());
        }
    }

    fn drawn(&self) -> bool {
        self.raw.as_ref().is_some_and(|r| r.drawn)
    }

    /// the sessions asked for again, while the box is open, so it shows them as they are
    fn relist_due(&mut self) {
        if self.relist_at.is_some_and(|t| Instant::now() >= t) {
            self.relist_at = None;
            if matches!(self.overlay, Overlay::Menu(_)) {
                self.list(None);
            }
        }
    }

    fn overlay_paint(&self) -> String {
        let (rows, cols) = (self.size.rows, self.size.cols);
        match &self.overlay {
            Overlay::None => String::new(),
            Overlay::Note(lines) => menu::note(lines, rows, cols),
            Overlay::Menu(m) => {
                let title = format!("{} on {} · {cols}x{rows}", self.inc.name(), self.host);
                m.paint(&title, rows, cols)
            }
        }
    }

    fn paint(&self) {
        let p = self.overlay_paint();
        if !p.is_empty() {
            let _ = write_all(&mut io::stdout().lock(), p.as_bytes());
        }
    }

    /// `o` drawn over the session, in place of whatever was
    fn show(&mut self, o: Overlay) {
        let was = std::mem::replace(&mut self.overlay, o);
        if !matches!(was, Overlay::None) {
            self.redraw();
        }
        self.paint();
    }

    /// nothing over the session any more
    fn unshow(&mut self) {
        if !matches!(self.overlay, Overlay::None) {
            self.overlay = Overlay::None;
            self.redraw();
        }
    }

    /// the session's whole frame drawn again: a resize to the size it is draws one
    fn redraw(&mut self) {
        let m = Msg::Resize(self.size);
        self.send(&m);
    }

    /// the sessions asked for on a thread of their own, as every host is asked; `first`, a request made before asking
    fn list(&self, first: Option<Msg>) {
        let tx = self.tx.clone();
        thread::spawn(move || {
            let said = first.map(|req| match try_ask(&req) {
                Ok((_, Msg::Done { lines, ok })) => (lines.join("; "), ok),
                Ok((_, m)) => (format!("delishd answered with {m:?}"), false),
                Err(e) => (e, false),
            });
            let got = match try_ask(&Msg::List) {
                Ok((
                    _,
                    Msg::Sessions {
                        entries,
                        unreachable,
                        names,
                        here,
                        ..
                    },
                )) => Ok(Listing {
                    entries,
                    unreachable,
                    names,
                    here,
                }),
                Ok((_, m)) => Err(format!("delishd answered with {m:?}")),
                Err(e) => Err(e),
            };
            let _ = tx.send(Event::Listed(got, said));
        });
    }

    fn menu_say(&mut self, line: impl Into<String>) {
        if let Overlay::Menu(m) = &mut self.overlay {
            m.say(line);
        }
        self.paint();
    }

    fn menu_keys(&mut self, bytes: &[u8]) -> Option<i32> {
        let Overlay::Menu(m) = &mut self.overlay else {
            return None;
        };
        let choices = m.feed(bytes);
        let item = |live: &Live, i: usize| match &live.overlay {
            Overlay::Menu(m) => m.item(i).cloned(),
            _ => None,
        };
        for c in choices {
            match c {
                Choice::Back => {
                    self.unshow();
                    return None;
                }
                Choice::Pass => {
                    self.unshow();
                    let m = self.out.input(keyboard::PANE);
                    self.send(&m);
                    return None;
                }
                Choice::Leave => return Some(self.leave()),
                Choice::Prompt(back) => {
                    self.unshow();
                    let jump = if back {
                        keyboard::PROMPT_BACK
                    } else {
                        keyboard::PROMPT_ON
                    };
                    let m = self.out.input(jump);
                    self.send(&m);
                    return None;
                }
                Choice::Solo => {
                    let request = Msg::Attach {
                        name: self.inc.name().to_string(),
                        host: Some(crate::keys::show(&self.key)),
                        size: self.size,
                        create: None,
                        exclusive: true,
                        resume: None,
                        client: cid(),
                        sid: None,
                    };
                    self.go(&request, "having the other clients leave…");
                }
                Choice::Join(i) => {
                    if let Some(it) = item(self, i) {
                        let request = Msg::Attach {
                            name: it.name.clone(),
                            host: Some(crate::keys::show(&it.key)),
                            size: self.size,
                            create: None,
                            exclusive: false,
                            resume: None,
                            client: cid(),
                            sid: None,
                        };
                        self.go(&request, format!("joining {}…", it.name));
                    }
                }
                Choice::New(i) => {
                    if let Some(it) = item(self, i) {
                        let request = Msg::Open {
                            name: None,
                            host: Some(crate::keys::show(&it.key)),
                            spawn: spawn(true, Vec::new(), false),
                            client: cid(),
                        };
                        self.go(&request, format!("opening a session on {}…", it.host));
                    }
                }
                Choice::Rename { name, key, to } => {
                    if key == self.key && name == self.inc.name && to != name {
                        self.renaming = Some(to.clone());
                    }
                    self.menu_say(format!("renaming {name} to {to}…"));
                    self.list(Some(Msg::Rename {
                        name,
                        host: Some(crate::keys::show(&key)),
                        to,
                    }));
                }
                Choice::Close(i) => match item(self, i) {
                    Some(it) if it.here => {
                        self.closing = true;
                        self.send(&Msg::CloseIt);
                    }
                    Some(it) => {
                        self.menu_say(format!("closing {}…", it.name));
                        self.list(Some(Msg::Close {
                            sessions: vec![(it.name, Some(crate::keys::show(&it.key)))],
                        }));
                    }
                    None => {}
                },
            }
        }
        if matches!(self.overlay, Overlay::Menu(_)) {
            self.paint();
        }
        None
    }

    /// this client on the session the request joins, once it has: the one it was on keeps running
    fn go(&mut self, request: &Msg, doing: impl Into<String>) {
        self.menu_say(doing);
        let (stream, attached) = match try_ask(request) {
            Ok(a) => a,
            Err(e) => return self.menu_say(e),
        };
        let Msg::Attached {
            sid,
            name,
            host,
            key,
            pipes,
            input,
        } = attached
        else {
            return self.menu_say(format!("delishd answered with {attached:?}"));
        };
        if pipes {
            // let go without a word, so that the session waits out its grace rather than ending
            drop(stream);
            return self.menu_say(format!("{name} is on pipes, which a terminal cannot show"));
        }
        if let Some(mut old) = self.conn.take() {
            let _ = msg::write(&mut old, &Msg::DetachMe);
            let _ = old.shutdown(Shutdown::Write);
        }
        self.sid = sid;
        self.host = host;
        self.key = key;
        self.inc = Incoming::new(name);
        self.out = Outgoing::starting_at(input);
        self.down = None;
        self.eof = false;
        self.closing = false;
        self.held.clear();
        self.pane_held.clear();
        self.overlay = Overlay::None;
        if self.drawn() {
            let mut out = io::stdout().lock();
            let _ = write_all(&mut out, b"\x1b]9;4;0\x1b\\")
                .and_then(|_| write_all(&mut out, ASK_THEME));
        }
        self.connected(stream);
    }

    /// leave the session running, and say how to come back
    fn leave(&mut self) -> i32 {
        self.send(&Msg::DetachMe);
        self.raw = None;
        eprintln!("{}", left(self.inc.name()));
        0
    }

    /// one try at the server, which may be a new one: the same session, from the output this client has
    fn dial(&self) -> Dial {
        let Ok(mut s) = sock::connect() else {
            return Dial::Again;
        };
        let _ = s.set_read_timeout(Some(HELLO_WITHIN));
        match msg::read(&mut s) {
            Ok(Some(hello @ Msg::Hello { .. })) => {
                if let Err(e) = msg::check_hello(Some(hello)) {
                    return Dial::Fatal(fail(e));
                }
            }
            _ => return Dial::Again,
        }
        let request = Msg::Attach {
            name: self.inc.name().to_string(),
            host: None,
            size: self.size,
            create: None,
            exclusive: false,
            resume: Some(Resume {
                sid: self.sid,
                host: self.key,
                output: self.inc.output(),
            }),
            client: cid(),
            sid: None,
        };
        if msg::write(&mut s, &request).is_err() {
            return Dial::Again;
        }
        match msg::read(&mut s) {
            Ok(Some(Msg::Attached { input, .. })) => {
                let _ = s.set_read_timeout(None);
                Dial::Up(s, input)
            }
            Ok(Some(Msg::Error(why))) => Dial::Fatal(fail(why)),
            _ => Dial::Again,
        }
    }

    /// the retry that is due
    fn resume(&mut self) -> Option<i32> {
        match self.dial() {
            Dial::Fatal(code) => {
                self.raw = None;
                Some(code)
            }
            Dial::Again => {
                if let Some(r) = self.down.as_mut() {
                    r.wait = (r.wait * 2).min(RETRY.1);
                    r.at = Instant::now() + r.wait;
                }
                None
            }
            Dial::Up(stream, input) => {
                self.connected(stream);
                self.inc.resumed();
                for m in self.out.resend(input) {
                    self.send(&m);
                }
                if self.eof {
                    self.send(&Msg::Eof);
                }
                if self.closing {
                    self.send(&Msg::CloseIt);
                }
                self.down = None;
                self.progress(IDLE);
                self.say("back");
                None
            }
        }
    }
}

/// the first wait before a retry, and the longest
const RETRY: (Duration, Duration) = (Duration::from_millis(250), Duration::from_secs(2));

fn write_all(w: &mut impl Write, data: &[u8]) -> io::Result<()> {
    w.write_all(data)?;
    w.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_go_on_as_they_are_and_mouse_reports_are_taken_out_in_order() {
        let mut held = Vec::new();
        let got = split_keys(&mut held, b"ab\x1b[<64;3;4Mc\x1b[5;2~d\x1b[6;2~\x1b[I");
        assert_eq!(
            got,
            [
                Pressed::Typed(b"ab".to_vec()),
                Pressed::Mouse(b"\x1b[<64;3;4M".to_vec()),
                Pressed::Typed(b"c\x1b[5;2~d\x1b[6;2~\x1b[I".to_vec()),
            ],
            "the page keys and the terminal's focus reports are the session's to read"
        );
        assert!(held.is_empty());
    }

    #[test]
    fn the_terminals_theme_report_is_apart_from_the_keys_and_waits_when_cut_in_two() {
        let mut held = Vec::new();
        assert_eq!(
            split_keys(&mut held, b"a\x1b[?997;2nb\x1b[?99"),
            [
                Pressed::Typed(b"a".to_vec()),
                Pressed::Theme(LIGHT.to_vec()),
                Pressed::Typed(b"b".to_vec()),
            ]
        );
        assert_eq!(
            split_keys(&mut held, b"7;1n"),
            [Pressed::Theme(DARK.to_vec())]
        );
        assert!(held.is_empty());
        assert!(TAKE.contains("\x1b[?2031h") && GIVE.contains("\x1b[?2031l"));
    }

    #[test]
    fn the_terminal_is_taken_with_its_title_kept_and_given_back_with_all_the_frames_set_undone() {
        assert!(TAKE.starts_with("\x1b[22;0t\x1b[?1049h"));
        for undo in [
            "\x1b[?1004l",
            "\x1b[0 q",
            "\x1b[=0;1u",
            "\x1b[23;0t",
            "\x1b[?1000l",
            "\x1b]9;4;0\x1b\\",
        ] {
            assert!(GIVE.contains(undo), "{undo:?}");
        }
        assert!(
            GIVE.ends_with("\x1b[?1049l"),
            "the alternate screen is left last"
        );
        assert!(GIVE.find("\x1b[23;0t") < GIVE.find("\x1b[?1049l"));
    }

    #[test]
    fn a_mouse_report_cut_off_waits_for_its_rest() {
        let mut held = Vec::new();
        assert_eq!(
            split_keys(&mut held, b"x\x1b[<0;1"),
            [Pressed::Typed(b"x".to_vec())]
        );
        assert_eq!(
            split_keys(&mut held, b";2m"),
            [Pressed::Mouse(b"\x1b[<0;1;2m".to_vec())]
        );
    }

    #[test]
    fn a_lone_escape_and_other_sequences_go_on_at_once() {
        let mut held = Vec::new();
        assert_eq!(
            split_keys(&mut held, b"\x1b"),
            [Pressed::Typed(b"\x1b".to_vec())]
        );
        assert_eq!(
            split_keys(&mut held, b"\x1b[5~\x1b[A"),
            [Pressed::Typed(b"\x1b[5~\x1b[A".to_vec())]
        );
        assert!(held.is_empty());
    }

    fn input(offset: u64, data: &str) -> Msg {
        Msg::Input {
            offset,
            data: data.as_bytes().to_vec(),
        }
    }

    fn output(offset: u64, data: &str) -> Msg {
        Msg::Output {
            offset,
            stderr: false,
            data: data.as_bytes().to_vec(),
        }
    }

    fn stdout(data: &str) -> Step {
        Step::Stdout(data.as_bytes().to_vec())
    }

    #[test]
    fn input_is_numbered_by_every_byte_sent() {
        let mut o = Outgoing::new();
        assert_eq!(o.input(b"ab"), input(0, "ab"));
        assert_eq!(o.input(b"cde"), input(2, "cde"));
        assert_eq!(o.input(b"f"), input(5, "f"));
    }

    #[test]
    fn acknowledged_input_is_dropped_and_the_rest_resent_at_its_offsets() {
        let mut o = Outgoing::new();
        for s in ["ab", "cde", "f"] {
            o.input(s.as_bytes());
        }
        o.acked(2);
        assert_eq!(o.kept(), 4);
        assert_eq!(o.resend(2), vec![input(2, "cdef")]);
        assert_eq!(o.resend(4), vec![input(4, "ef")]);
        assert_eq!(o.resend(6), vec![]);
    }

    #[test]
    fn an_acknowledgement_past_what_was_sent_or_behind_what_was_dropped_changes_nothing_wrong() {
        let mut o = Outgoing::new();
        o.input(b"abc");
        o.acked(1);
        o.acked(0);
        assert_eq!(o.resend(0), vec![input(1, "bc")]);
        o.acked(99);
        assert_eq!(o.kept(), 0);
        assert_eq!(o.resend(0), vec![]);
    }

    #[test]
    fn input_is_kept_to_the_last_four_megabytes_and_offsets_go_on_counting() {
        let mut o = Outgoing::new();
        let chunk = vec![7u8; 1 << 20];
        for _ in 0..5 {
            o.input(&chunk);
        }
        assert_eq!(o.kept(), KEEP);
        let Msg::Input { offset, .. } = &o.resend(0)[0] else {
            panic!()
        };
        assert_eq!(*offset, 1 << 20);
        assert_eq!(o.input(b"x"), input(5 << 20, "x"));
    }

    #[test]
    fn a_resend_is_cut_into_chunks_whose_offsets_add_up() {
        let mut o = Outgoing::new();
        o.input(&vec![1u8; 150 << 10]);
        let msgs = o.resend(0);
        assert_eq!(msgs.len(), 3);
        let mut next = 0;
        for m in msgs {
            let Msg::Input { offset, data } = m else {
                panic!()
            };
            assert_eq!(offset, next);
            next += data.len() as u64;
        }
        assert_eq!(next, 150 << 10);
    }

    #[test]
    fn output_is_written_where_it_came_from_and_counted() {
        let mut i = Incoming::new("ramen".into());
        let now = Instant::now();
        assert_eq!(i.handle(output(0, "hello"), now), vec![stdout("hello")]);
        let err = Msg::Output {
            offset: 5,
            stderr: true,
            data: b"oops".to_vec(),
        };
        assert_eq!(i.handle(err, now), vec![Step::Stderr(b"oops".to_vec())]);
        assert_eq!(i.output(), 9);
    }

    #[test]
    fn output_already_had_is_skipped_whole_or_in_part() {
        let mut i = Incoming::new("ramen".into());
        let now = Instant::now();
        i.handle(output(0, "hello"), now);
        assert_eq!(i.handle(output(0, "hel"), now), vec![]);
        assert_eq!(i.handle(output(0, "hello"), now), vec![]);
        assert_eq!(i.handle(output(3, "lo world"), now), vec![stdout(" world")]);
        assert_eq!(i.output(), 11);
    }

    #[test]
    fn a_redraw_is_written_and_sets_the_count_to_its_offset() {
        let mut i = Incoming::new("ramen".into());
        let now = Instant::now();
        i.handle(output(0, "hello"), now);
        let redraw = Msg::Redraw {
            offset: 1000,
            data: b"screen".to_vec(),
        };
        assert_eq!(i.handle(redraw, now), vec![stdout("screen")]);
        assert_eq!(i.output(), 1000);
        assert_eq!(i.handle(output(1000, "x"), now), vec![stdout("x")]);
    }

    #[test]
    fn output_is_acknowledged_after_a_second_with_some_unacknowledged() {
        let mut i = Incoming::new("ramen".into());
        let t = Instant::now();
        assert_eq!(i.ack_due(t), None);
        i.handle(output(0, "hello"), t);
        assert_eq!(i.ack_due(t + Duration::from_millis(999)), None);
        assert_eq!(i.ack_by(), Some(t + ACK_AFTER));
        assert_eq!(i.ack_due(t + ACK_AFTER), Some(Msg::OutputAck { output: 5 }));
        assert_eq!(i.ack_due(t + ACK_AFTER * 5), None);
        assert_eq!(i.ack_by(), None);
    }

    #[test]
    fn output_is_acknowledged_at_once_at_256_kb_unacknowledged() {
        let mut i = Incoming::new("ramen".into());
        let t = Instant::now();
        let big = |offset, n| Msg::Output {
            offset,
            stderr: false,
            data: vec![0; n],
        };
        i.handle(big(0, 200 << 10), t);
        assert_eq!(i.ack_due(t), None);
        i.handle(big(200 << 10, 60 << 10), t);
        assert_eq!(i.ack_due(t), Some(Msg::OutputAck { output: 260 << 10 }));
    }

    #[test]
    fn a_duplicate_is_not_unacknowledged_output() {
        let mut i = Incoming::new("ramen".into());
        let t = Instant::now();
        i.handle(output(0, "hello"), t);
        i.ack_due(t + ACK_AFTER);
        i.handle(output(0, "hello"), t + ACK_AFTER);
        assert_eq!(i.ack_by(), None);
    }

    #[test]
    fn a_resume_counts_as_an_acknowledgement() {
        let mut i = Incoming::new("ramen".into());
        let t = Instant::now();
        i.handle(output(0, "hello"), t);
        i.resumed();
        assert_eq!(i.ack_due(t + ACK_AFTER * 2), None);
    }

    #[test]
    fn the_command_exiting_ends_the_client_with_its_code_and_no_words() {
        let mut i = Incoming::new("ramen".into());
        assert_eq!(
            i.handle(Msg::Exit { code: 7 }, Instant::now()),
            vec![Step::Done(7)]
        );
    }

    #[test]
    fn a_closed_session_says_by_whom_and_ends_with_129() {
        let mut i = Incoming::new("ramen".into());
        let closed = Msg::Closed { by: "metal".into() };
        assert_eq!(
            i.handle(closed, Instant::now()),
            vec![
                Step::Say("ramen was closed by metal".into()),
                Step::Done(129)
            ]
        );
    }

    #[test]
    fn a_detached_client_says_why_and_ends_with_0() {
        let mut i = Incoming::new("ramen".into());
        let detached = Msg::Detached {
            why: "attached with -d from metal".into(),
        };
        assert_eq!(
            i.handle(detached, Instant::now()),
            vec![
                Step::Say("left ramen: attached with -d from metal".into()),
                Step::Done(0)
            ]
        );
    }

    #[test]
    fn a_renamed_session_goes_on_under_its_new_name() {
        let mut i = Incoming::new("gumbo".into());
        let now = Instant::now();
        let renamed = Msg::Renamed {
            name: "gumbo-2".into(),
        };
        assert_eq!(
            i.handle(renamed, now),
            vec![Step::Tell("this session is now gumbo-2".into())]
        );
        assert_eq!(i.name(), "gumbo-2");
        let closed = Msg::Closed { by: "metal".into() };
        assert_eq!(
            i.handle(closed, now)[0],
            Step::Say("gumbo-2 was closed by metal".into())
        );
    }

    #[test]
    fn a_lost_stream_is_a_step_to_resume_and_an_error_ends_with_255() {
        let mut i = Incoming::new("ramen".into());
        let now = Instant::now();
        assert_eq!(
            i.handle(Msg::Lost { why: "x".into() }, now),
            vec![Step::Lost]
        );
        assert_eq!(
            i.handle(Msg::Error("no such session".into()), now),
            vec![Step::Say("delish: no such session".into()), Step::Done(255)]
        );
    }

    #[test]
    fn an_input_acknowledgement_is_a_step_and_other_messages_are_ignored() {
        let mut i = Incoming::new("ramen".into());
        let now = Instant::now();
        assert_eq!(
            i.handle(Msg::InputAck { input: 9 }, now),
            vec![Step::Acked(9)]
        );
        assert_eq!(i.handle(Msg::Eof, now), vec![]);
    }

    #[test]
    fn ages_are_seconds_minutes_hours_and_days() {
        for (secs, age) in [
            (0, "0s"),
            (45, "45s"),
            (59, "59s"),
            (60, "1m"),
            (600, "10m"),
            (3599, "59m"),
            (3600, "1h"),
            (7200, "2h"),
            (86399, "23h"),
            (86400, "1d"),
            (200_000, "2d"),
        ] {
            assert_eq!(format_age(secs), age, "{secs}");
        }
    }

    #[test]
    fn a_path_in_the_home_directory_is_shortened_to_a_tilde() {
        assert_eq!(tilde("/home/m", "/home/m"), "~");
        assert_eq!(tilde("/home/m/code", "/home/m"), "~/code");
        assert_eq!(tilde("/home/m/code", "/home/m/"), "~/code");
        assert_eq!(tilde("C:\\Users\\m\\x", "C:\\Users\\m"), "~\\x");
        assert_eq!(tilde("/home/mike", "/home/m"), "/home/mike");
        assert_eq!(tilde("/srv/x", "/home/m"), "/srv/x");
        assert_eq!(tilde("/srv/x", ""), "/srv/x");
    }

    fn entry(name: &str, host: u8, command: &str, cwd: &str, started: u64, clients: u32) -> Entry {
        Entry {
            sid: [0; 16],
            name: name.into(),
            host: [host; 32],
            command: command.into(),
            cwd: cwd.into(),
            started,
            clients,
            pipes: false,
        }
    }

    const NOW: u64 = 1_000_000;

    #[test]
    fn the_sessions_box_leaves_out_pipes_marks_this_clients_session_and_sorts_by_host() {
        let mut piped = entry("pipe", 2, "make", "/home/m", NOW, 1);
        piped.pipes = true;
        let mut mine = entry("kugel", 2, "zsh", "/home/m/x", NOW - 7200, 2);
        mine.sid = [9; 16];
        let l = Listing {
            entries: vec![mine, piped, entry("ramen", 1, "zsh", "/tmp", NOW - 30, 1)],
            unreachable: Vec::new(),
            names: vec![([1; 32], "metal".into()), ([2; 32], "felt".into())],
            here: "stone".into(),
        };
        let got = items(l, &[9; 16], "/home/m", NOW);
        let shown: Vec<_> = got
            .iter()
            .map(|i| {
                (
                    i.name.as_str(),
                    i.host.as_str(),
                    i.cwd.as_str(),
                    i.age.as_str(),
                    i.here,
                )
            })
            .collect();
        assert_eq!(
            shown,
            [
                ("kugel", "felt", "~/x", "2h", true),
                ("ramen", "metal", "/tmp", "30s", false)
            ]
        );
    }

    #[test]
    fn input_to_a_session_switched_back_to_goes_on_from_what_it_has() {
        let mut o = Outgoing::starting_at(40);
        assert_eq!(
            o.input(b"ab"),
            input(40, "ab"),
            "from 0, the session would take it for input it had"
        );
        o.acked(41);
        assert_eq!(o.resend(0), [input(41, "b")]);
    }

    fn known() -> Vec<(String, Key)> {
        vec![("stone".into(), [1; 32]), ("glass".into(), [2; 32])]
    }

    fn w(known: &[(String, Key)]) -> Where<'_> {
        Where {
            known,
            me: "metal",
            home: "/home/m",
            now: NOW,
        }
    }

    fn sessions() -> Vec<Entry> {
        let mut taco = entry("taco", 9, "cargo test", "/home/m/x", NOW - 60, 1);
        taco.pipes = true;
        vec![
            entry(
                "main",
                1,
                "zellij attach -c main",
                "/home/m/code",
                NOW - 7200,
                2,
            ),
            entry("ramen", 1, "zsh -l", "/home/m", NOW - 600, 0),
            entry("gumbo", 2, "pwsh", "C:\\Users\\m", NOW - 86400, 1),
            taco,
        ]
    }

    #[test]
    fn the_list_is_a_table_of_name_host_command_cwd_age_and_clients() {
        let k = known();
        let unreachable = vec![("acrylic".to_string(), "no route".to_string())];
        let got = format_list(&sessions(), &[], &unreachable, &w(&k));
        let want = "\
NAME   HOST   COMMAND                CWD         AGE  CLIENTS
main   stone  zellij attach -c main  ~/code      2h   2
ramen  stone  zsh -l                 ~           10m  0
gumbo  glass  pwsh                   C:\\Users\\m  1d   1
taco   metal  cargo test (pipes)     ~/x         1m   1
acrylic  not reachable: no route
";
        assert_eq!(got, want);
    }

    #[test]
    fn a_host_not_in_hosts_is_this_machine() {
        let k = known();
        let list = format_list(&sessions()[3..], &[], &[], &w(&k));
        assert!(list.lines().nth(1).unwrap().contains("metal"), "{list}");
    }

    #[test]
    fn an_empty_list_is_its_header() {
        let k = known();
        assert_eq!(
            format_list(&[], &[], &[], &w(&k)),
            "NAME  HOST  COMMAND  CWD  AGE  CLIENTS\n"
        );
    }

    #[test]
    fn a_session_in_the_future_is_new() {
        let k = known();
        let e = entry("a", 1, "x", "/", NOW + 5, 0);
        assert!(format_list(&[e], &[], &[], &w(&k)).contains("0s"));
    }

    #[test]
    fn the_list_is_filtered_by_host_names_and_a_dot_is_this_machine() {
        let k = known();
        let unreachable = vec![
            ("acrylic".to_string(), "no route".to_string()),
            ("glass".to_string(), "down".to_string()),
        ];
        let names = |hosts: &[&str]| {
            let hosts: Vec<String> = hosts.iter().map(|h| h.to_string()).collect();
            let (e, u) = filter(sessions(), unreachable.clone(), &hosts, &w(&k));
            (
                e.into_iter().map(|e| e.name).collect::<Vec<_>>(),
                u.into_iter().map(|u| u.0).collect::<Vec<_>>(),
            )
        };
        assert_eq!(names(&[]).0.len(), 4);
        assert_eq!(names(&[]).1.len(), 2);
        assert_eq!(
            names(&["glass"]),
            (vec!["gumbo".into()], vec!["glass".into()])
        );
        assert_eq!(names(&["."]), (vec!["taco".into()], vec![]));
        assert_eq!(names(&["stone", "."]).0, ["main", "ramen", "taco"]);
        assert_eq!(names(&["acrylic"]), (vec![], vec!["acrylic".into()]));
    }

    #[test]
    fn json_is_one_array_of_objects_with_the_cwd_as_it_is_and_the_age_in_seconds() {
        let k = known();
        let got = json(&sessions()[1..2], &[], &w(&k));
        assert_eq!(
            got,
            r#"[{"name":"ramen","host":"stone","command":"zsh -l","cwd":"/home/m","age":600,"clients":0,"pipes":false,"layouts":[]}]"#
        );
        assert_eq!(json(&[], &[], &w(&k)), "[]");
    }

    #[test]
    fn json_strings_are_escaped() {
        assert_eq!(
            json_string("a\"b\\c\nd\te\r\u{1}é"),
            "\"a\\\"b\\\\c\\nd\\te\\r\\u0001é\""
        );
        let k = known();
        let e = entry("a", 1, "echo \"hi\"", "C:\\x", NOW, 0);
        let got = json(&[e], &[], &w(&k));
        assert!(got.contains(r#""command":"echo \"hi\"""#), "{got}");
        assert!(got.contains(r#""cwd":"C:\\x""#), "{got}");
    }

    #[test]
    fn a_route_is_each_hop_with_its_round_trip_and_one_hop_is_direct() {
        let hops = vec![("metal".to_string(), 3), ("felt".to_string(), 12)];
        assert_eq!(format_route("felt", &hops), "metal  3 ms\nfelt  12 ms\n");
        assert_eq!(format_route("metal", &hops[..1]), "metal  3 ms  direct\n");
        assert_eq!(format_route("x", &[]), "x is this machine\n");
    }

    #[test]
    fn the_kitty_answer_keeps_the_keys_typed_around_it_and_says_why_it_failed() {
        let ask = |reads: &[&[u8]], end: bool| {
            let (tx, rx) = mpsc::channel();
            let pending = AtomicUsize::new(reads.iter().map(|r| r.len()).sum());
            for r in reads {
                tx.send(Event::Keys(r.to_vec())).unwrap();
            }
            if end {
                tx.send(Event::KeysEnd).unwrap();
            }
            let got = kitty_answer(&rx, &pending, Instant::now() + Duration::from_millis(50));
            assert_eq!(pending.load(Ordering::Relaxed), 0);
            got
        };
        assert_eq!(
            ask(&[b"a\x1b[?0u\x1b[?62;22cls\r"], false),
            Answer::Kitty(b"als\r".to_vec())
        );
        assert_eq!(
            ask(&[b"\x1b[?1u", b"\x1b[?62", b"c\x1b[96;5u\x1b[1"], false),
            Answer::Kitty(b"\x1b[96;5u\x1b[1".to_vec()),
            "split anywhere, Ctrl+` and a key cut short kept"
        );
        assert_eq!(ask(&[b"x\x1b[?62;22c"], false), Answer::Lacks);
        assert_eq!(ask(&[b"\x1b[?0u"], false), Answer::Silent);
        assert_eq!(ask(&[b"x"], true), Answer::Gone);
    }

    #[test]
    fn a_key_is_typed_but_not_by_the_mouse_focus_a_key_let_go_or_the_terminals_answers() {
        for typed in [
            &b"q"[..],
            b"\x1b[A",
            b"\x1b[113u",
            b"\x1b[I q",
            b"\x1b[113;1:2u",
            b"\x1b[51:35;2u",
            b"\x1b[1;5:1A",
            b"\x1b",
        ] {
            assert!(key_typed(typed), "{typed:?}");
        }
        for not in [
            &b"\x1b[I"[..],
            b"\x1b[O\x1b[I",
            b"\x1b[113;1:3u",
            b"\x1b[?997;1n",
            b"\x1b[?62;22c",
            b"\x1b[?2026;2$y",
            b"\x1b[1;5:3A",
            b"\x1b[>1;10;0c",
            b"\x1b[?1u",
            b"\x1b[4;600;800t",
            b"\x1b]11;rgb:1e1e/1e1e/1e1e\x1b\\",
            b"\x1b]10;rgb:ffff/ffff/ffff\x07",
            b"\x1bP>|xterm(390)\x1b\\",
            b"",
        ] {
            assert!(!key_typed(not), "{not:?}");
        }
    }

    #[test]
    fn leaving_says_how_to_come_back() {
        assert_eq!(left("ramen"), "left ramen; delish join ramen to return");
    }
}
