//! The sessions a `delishd` serves: each one command on its pty (or pipes) with any number of attached clients, the
//! last bytes of its output in a log, and its screen in an alacritty_terminal `Term` (`draw::Screen`). Everything is
//! threads, mutexes and a condvar.

use std::collections::hash_map::RandomState;
use std::collections::{HashMap, VecDeque};
use std::hash::{BuildHasher, Hasher};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, Weak};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::msg::{Cid, Entry, Key, Msg, Sid, Size, Spawn};
use crate::session::{Event, Session, Sink};
use crate::shell;

/// ids for clients attached without one of their own (in tests), apart from any a client makes
static NEXT_CID: AtomicU64 = AtomicU64::new(1);

/// what a pty session's log keeps of its output, at least
pub const LOG_CAP: usize = 4 << 20;
/// how long a session on pipes waits with no client before it is closed
pub const PIPES_GRACE: Duration = Duration::from_secs(600);
/// the most bytes of one `Msg::Output`
const CHUNK: usize = 64 << 10;
/// a log chunk takes the next bytes of the same stream until it is this big
const MERGE: usize = 16 << 10;

/// the sessions of one `delishd`
pub struct Hub {
    me: Key,
    cap: usize,
    grace: Duration,
    sessions: Mutex<Vec<Arc<Shared>>>,
    listeners: Mutex<Vec<Arc<dyn Fn() + Send + Sync>>>,
}

impl Hub {
    pub fn new(me: Key) -> Arc<Hub> {
        Hub::with_limits(me, LOG_CAP, PIPES_GRACE)
    }

    /// a hub whose sessions keep `cap` bytes of log and wait `grace` for a pipes session's client
    pub fn with_limits(me: Key, cap: usize, grace: Duration) -> Arc<Hub> {
        Arc::new(Hub {
            me,
            cap,
            grace,
            sessions: Mutex::new(Vec::new()),
            listeners: Mutex::new(Vec::new()),
        })
    }

    /// the command started under `name`; an error is why it could not be
    pub fn open(self: &Arc<Self>, name: String, spawn: Spawn) -> Result<Arc<Shared>, String> {
        let mut sessions = self.sessions.lock().unwrap();
        if sessions.iter().any(|s| s.name() == name) {
            return Err(format!("{name} is already open here"));
        }
        let pipes = spawn.pipes();
        let mut argv = spawn.argv.clone();
        let mut run = argv.clone();
        let mut env = spawn.env.clone();
        if spawn.login {
            let login = shell::login(argv.first().map(String::as_str), !pipes)?;
            argv = login.argv;
            run = argv.iter().chain(&login.hooks).cloned().collect();
            env.extend(login.env);
        }
        if argv.is_empty() {
            return Err("no command to run".into());
        }
        let size = clean(spawn.size);
        let spawn = Spawn {
            size,
            login: false,
            argv: run,
            env,
            ..spawn
        };
        let shared = Arc::new(Shared {
            sid: new_sid(),
            me: self.me,
            pipes,
            cap: self.cap,
            grace: self.grace,
            command: argv.join(" "),
            cwd: start_dir(&spawn.cwd),
            started: now(),
            hub: Arc::downgrade(self),
            state: Mutex::new(State {
                name,
                log: VecDeque::new(),
                end: 0,
                acked: 0,
                screen: (!pipes).then(|| crate::draw::Screen::new(size.rows, size.cols)),
                early: Vec::new(),
                clients: Vec::new(),
                next_id: 0,
                size,
                exit: None,
                in_flight: 0,
                closed: false,
                idle_since: pipes.then(Instant::now),
            }),
            cv: Condvar::new(),
            input: Mutex::default(),
            session: OnceLock::new(),
        });
        let session = Session::start(spawn, shared.sink())?;
        let _ = shared.session.set(session);
        let early = std::mem::take(&mut shared.state.lock().unwrap().early);
        shared.reply(&early);
        sessions.push(shared.clone());
        drop(sessions);
        if pipes {
            let watched = shared.clone();
            std::thread::spawn(move || watched.watch());
        }
        self.notify();
        Ok(shared)
    }

    pub fn by_name(&self, name: &str) -> Option<Arc<Shared>> {
        let sessions = self.sessions.lock().unwrap();
        sessions.iter().find(|s| s.name() == name).cloned()
    }

    pub fn by_sid(&self, sid: &Sid) -> Option<Arc<Shared>> {
        let sessions = self.sessions.lock().unwrap();
        sessions.iter().find(|s| &s.sid == sid).cloned()
    }

    /// every live session, oldest first
    pub fn entries(&self) -> Vec<Entry> {
        let sessions = self.sessions.lock().unwrap();
        sessions.iter().map(|s| s.entry()).collect()
    }

    /// renamed, and every client told; false when another session has the name
    pub fn rename(&self, sid: &Sid, name: String) -> bool {
        let renamed = {
            let sessions = self.sessions.lock().unwrap();
            let Some(session) = sessions.iter().find(|s| &s.sid == sid) else {
                return false;
            };
            if sessions.iter().any(|s| s.name() == name) {
                return false;
            }
            session.rename(name);
            true
        };
        self.notify();
        renamed
    }

    /// `f` is called, with no lock held, when a session opens, ends or is renamed, or its client count changes
    pub fn on_change(&self, f: Box<dyn Fn() + Send + Sync>) {
        self.listeners.lock().unwrap().push(Arc::from(f));
    }

    fn notify(&self) {
        let listeners = self.listeners.lock().unwrap().clone();
        for f in listeners {
            f();
        }
    }

    fn remove(&self, sid: &Sid) -> bool {
        let mut sessions = self.sessions.lock().unwrap();
        let before = sessions.len();
        sessions.retain(|s| &s.sid != sid);
        sessions.len() != before
    }
}

struct Chunk {
    offset: u64,
    stderr: bool,
    data: Vec<u8>,
}

struct ClientState {
    id: u64,
    size: Size,
    /// the next output offset to send
    next: u64,
    redraw: bool,
    /// what goes first: renames
    ctl: VecDeque<Msg>,
    /// the message that ends this client: it no longer counts as attached
    gone: Option<Msg>,
    woken: bool,
    /// what this client's terminal was last drawn
    frame: Option<crate::draw::Frame>,
    /// how far back into the scrollback this client looks (0: the live screen), and how long the scrollback was when
    /// it was drawn: a view scrolled back stays on the same lines as more come
    back: usize,
    seen: usize,
    /// its view changed (it scrolled or selected) and is drawn again
    dirty: bool,
    /// what it is selecting with the mouse
    pointer: crate::draw::Pointer,
    /// its own id, which its input is counted under
    cid: Cid,
    /// it is not shown: it gets no frames, only word of the first output since it was hidden
    hidden: bool,
    stirred: bool,
}

struct State {
    name: String,
    log: VecDeque<Chunk>,
    /// the offset after the last byte output
    end: u64,
    /// what the client of a session on pipes has acknowledged
    acked: u64,
    screen: Option<crate::draw::Screen>,
    /// answers to the program's queries that came before its session was started
    early: Vec<u8>,
    clients: Vec<ClientState>,
    next_id: u64,
    size: Size,
    exit: Option<i32>,
    /// output a reader holds, waiting its turn to enter the log
    in_flight: usize,
    closed: bool,
    /// since when a session on pipes has had no client
    idle_since: Option<Instant>,
}

impl ClientState {
    /// takes in the output since this client was drawn: a view that is back, and a selection, stay on their lines
    fn catch_up(&mut self, screen: &crate::draw::Screen) {
        let total = screen.scrollback();
        let more = total.saturating_sub(self.seen);
        if more > 0 {
            if self.back > 0 {
                self.back += more;
            }
            if let Some(sel) = self.pointer.selection.take() {
                self.pointer.selection = screen.scrolled(sel, more);
            }
        }
        self.seen = total;
    }
}

impl State {
    fn start(&self) -> u64 {
        self.log.front().map_or(self.end, |c| c.offset)
    }

    fn live(&self) -> usize {
        self.clients.iter().filter(|c| c.gone.is_none()).count()
    }

    /// the command and its output are all done
    fn settled(&self) -> bool {
        self.exit.is_some() && self.in_flight == 0
    }

    fn trim(&mut self, cap: usize, pipes: bool) {
        while let Some(front) = self.log.front() {
            let end = front.offset + front.data.len() as u64;
            let old = if pipes {
                end <= self.acked
            } else {
                self.end - end >= cap as u64
            };
            if !old {
                break;
            }
            self.log.pop_front();
        }
    }

    /// up to a chunk of one stream's bytes from `from`
    fn read(&self, from: u64) -> Option<(bool, Vec<u8>)> {
        let i = self
            .log
            .partition_point(|c| c.offset + c.data.len() as u64 <= from);
        let stderr = self.log.get(i)?.stderr;
        let mut out = Vec::new();
        for c in self.log.iter().skip(i) {
            if c.stderr != stderr || out.len() >= CHUNK {
                break;
            }
            let skip = if out.is_empty() {
                (from.saturating_sub(c.offset) as usize).min(c.data.len())
            } else {
                0
            };
            let take = (c.data.len() - skip).min(CHUNK - out.len());
            out.extend_from_slice(&c.data[skip..skip + take]);
            if skip + take < c.data.len() {
                break;
            }
        }
        Some((stderr, out))
    }
}

/// how much input a client has given a session, and the start of a key it has not finished
#[derive(Default)]
struct Typed {
    at: u64,
    held: Vec<u8>,
    legacy: crate::keyboard::Legacy,
    /// the theme the client's terminal last said it is in (true: dark)
    dark: Option<bool>,
}

/// Shift+PageUp and Shift+PageDown, as a terminal sends them
const PAGE_UP: &[u8] = b"\x1b[5;2~";
const PAGE_DOWN: &[u8] = b"\x1b[6;2~";

/// a move of a client's view that it asked for in its input (true: further back)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Nav {
    /// Shift+PageUp or Shift+PageDown
    Page(bool),
    /// the pane's jump to the prompt before or after the view's top
    Prompt(bool),
    /// the client's terminal is dark (true) or light
    Theme(bool),
}

/// what a client typed, for the program, and the moves of its view it asked for: the page keys when `ours`, the pane's
/// prompt jumps always, and its terminal's theme when the session has a screen (`drawn`). One cut off at the end waits
/// in `held`; a lone ESC, ESC [, ESC [ ? or ESC _ goes on at once
fn keys(held: &mut Vec<u8>, bytes: &[u8], ours: bool, drawn: bool) -> (Vec<u8>, Vec<Nav>) {
    use crate::draw::{DARK, LIGHT};
    use crate::keyboard::{PROMPT_BACK, PROMPT_ON};
    let mut all = std::mem::take(held);
    all.extend_from_slice(bytes);
    let mut found = vec![
        (PROMPT_BACK, Nav::Prompt(true)),
        (PROMPT_ON, Nav::Prompt(false)),
    ];
    if drawn {
        found.extend([(DARK, Nav::Theme(true)), (LIGHT, Nav::Theme(false))]);
    }
    if ours {
        found.extend([(PAGE_UP, Nav::Page(true)), (PAGE_DOWN, Nav::Page(false))]);
    }
    let (mut typed, mut navs) = (Vec::new(), Vec::new());
    let mut i = 0;
    while i < all.len() {
        let rest = &all[i..];
        if let Some((key, nav)) = found.iter().find(|(k, _)| rest.starts_with(k)) {
            navs.push(*nav);
            i += key.len();
        } else if found
            .iter()
            .any(|(k, _)| k.starts_with(rest) && rest.len() > held_from(k))
        {
            *held = rest.to_vec();
            break;
        } else {
            typed.push(all[i]);
            i += 1;
        }
    }
    (typed, navs)
}

/// how much of a key cut off at the end is held for its rest: past `ESC [ ?` for a theme report, as the terminal's other
/// answers begin so too
fn held_from(key: &[u8]) -> usize {
    if key.starts_with(b"\x1b[?") { 3 } else { 2 }
}

/// whether typed bytes are more than the terminal telling the program it was focused or not
fn typing(bytes: &[u8]) -> bool {
    let mut rest = bytes;
    while !rest.is_empty() {
        if rest.starts_with(b"\x1b[I") || rest.starts_with(b"\x1b[O") {
            rest = &rest[3..];
        } else {
            return true;
        }
    }
    false
}

/// `cwd`, or the user's home when it is empty or not a directory here
fn start_dir(cwd: &str) -> String {
    if !cwd.is_empty() && std::path::Path::new(cwd).is_dir() {
        cwd.into()
    } else {
        crate::sock::home().to_string_lossy().into_owned()
    }
}

/// one session
pub struct Shared {
    sid: Sid,
    me: Key,
    pipes: bool,
    cap: usize,
    grace: Duration,
    command: String,
    cwd: String,
    started: u64,
    hub: Weak<Hub>,
    state: Mutex<State>,
    /// signalled on every change to `state`
    cv: Condvar,
    /// how much input the command has had from each client; held while writing it, so that output is never blocked
    /// behind a command that is not reading
    input: Mutex<HashMap<Cid, Typed>>,
    session: OnceLock<Session>,
}

impl Shared {
    pub fn sid(&self) -> Sid {
        self.sid
    }

    pub fn name(&self) -> String {
        self.state.lock().unwrap().name.clone()
    }

    pub fn pipes(&self) -> bool {
        self.pipes
    }

    /// the session's pty size: the smallest of its clients shown
    pub fn size(&self) -> Size {
        self.state.lock().unwrap().size
    }

    /// the offsets the log holds: its oldest byte and the end of its newest
    pub fn window(&self) -> (u64, u64) {
        let s = self.state.lock().unwrap();
        (s.start(), s.end)
    }

    /// a client new to the session: its input counted from its own start
    pub fn attach(
        self: &Arc<Self>,
        size: Size,
        resume: Option<u64>,
        exclusive: bool,
    ) -> Result<Client, String> {
        let mut cid = [0u8; 16];
        cid[..8].copy_from_slice(&NEXT_CID.fetch_add(1, Ordering::Relaxed).to_le_bytes());
        cid[8] = 0xff;
        self.attach_as(cid, size, resume, exclusive)
    }

    /// the command's output from where the client says, or from the screen as it is; `cid` is the client's own,
    /// the same when it resumes, and counts its input apart from every other client's
    pub fn attach_as(
        self: &Arc<Self>,
        cid: Cid,
        size: Size,
        resume: Option<u64>,
        exclusive: bool,
    ) -> Result<Client, String> {
        let size = clean(size);
        let mut s = self.state.lock().unwrap();
        if s.closed {
            return Err(format!("{} is closed", s.name));
        }
        let live = s.live();
        if self.pipes && live > 0 && resume.is_none() {
            return Err(format!("{} already has its client", s.name));
        }
        let (next, redraw) = match resume {
            Some(at) if at > s.end => {
                return Err(format!("{} has not output that far", s.name));
            }
            Some(at) if at >= s.start() => (at, false),
            Some(_) if self.pipes => {
                return Err(format!(
                    "{}'s output is gone and a pipe cannot be redrawn",
                    s.name
                ));
            }
            Some(_) => (s.end, true),
            None if self.pipes && s.start() > 0 => {
                return Err(format!(
                    "{}'s output is gone and a pipe cannot be redrawn",
                    s.name
                ));
            }
            None if self.pipes => (s.start(), false),
            None => (s.end, true),
        };
        if exclusive || self.pipes {
            for c in s.clients.iter_mut().filter(|c| c.gone.is_none()) {
                c.gone = Some(Msg::Detached {
                    why: "another client took the session".into(),
                });
            }
        }
        if self.pipes {
            s.acked = s.acked.max(next);
        }
        let id = s.next_id;
        s.next_id += 1;
        s.clients.push(ClientState {
            id,
            size,
            next,
            redraw,
            ctl: VecDeque::new(),
            gone: None,
            woken: false,
            frame: None,
            back: 0,
            seen: 0,
            dirty: false,
            pointer: crate::draw::Pointer::default(),
            cid,
            hidden: false,
            stirred: false,
        });
        let title = s.screen.as_ref().and_then(|screen| screen.title());
        let progress = s.screen.as_ref().and_then(|screen| screen.progress());
        if title.is_some() || progress.is_some() {
            let mut data = title.map(crate::draw::set_title).unwrap_or_default();
            if progress.is_some() {
                data.extend(crate::draw::set_progress(progress));
            }
            if let Some(c) = s.clients.last_mut() {
                c.ctl.push_back(Msg::Redraw {
                    offset: c.next,
                    data,
                });
            }
        }
        self.changed(&mut s);
        drop(s);
        self.hub_changed();
        Ok(Client {
            shared: self.clone(),
            id,
            cid,
            done: false,
        })
    }

    /// every client is told, and the command gets the hangup of a closed terminal; the session is no longer listed
    pub fn close(&self, by: &str) {
        self.close_when(by, false);
    }

    /// [`Shared::close`] if no client is attached and it is not on pipes, decided under the lock an attach takes, so
    /// one that attaches as it is asked is never closed; whether it was closed
    pub fn close_if_detached(&self, by: &str) -> bool {
        self.close_when(by, true)
    }

    fn close_when(&self, by: &str, detached: bool) -> bool {
        {
            let mut s = self.state.lock().unwrap();
            if s.closed || (detached && (s.live() > 0 || self.pipes)) {
                return false;
            }
            s.closed = true;
            for c in s.clients.iter_mut().filter(|c| c.gone.is_none()) {
                c.gone = Some(Msg::Closed { by: by.into() });
            }
            self.cv.notify_all();
        }
        if let Some(session) = self.session.get() {
            session.hang_up();
        }
        self.leave();
        self.hub_changed();
        true
    }

    /// every client is told; the command goes on
    pub fn detach_all(&self, why: &str) {
        {
            let mut s = self.state.lock().unwrap();
            for c in s.clients.iter_mut().filter(|c| c.gone.is_none()) {
                c.gone = Some(Msg::Detached { why: why.into() });
            }
            self.changed(&mut s);
        }
        self.hub_changed();
    }

    fn entry(&self) -> Entry {
        // asked before the lock is taken, as clients' input and output wait on it; windows cannot tell, so there it is
        // what the shell last told its terminal
        let live = self.session.get().and_then(Session::cwd);
        let s = self.state.lock().unwrap();
        #[cfg(windows)]
        let live = live.or_else(|| {
            let told = s.screen.as_ref().and_then(|screen| screen.told_cwd());
            told.filter(|t| std::path::Path::new(t).is_dir())
                .map(str::to_string)
        });
        let cwd = live.unwrap_or_else(|| self.cwd.clone());
        Entry {
            sid: self.sid,
            name: s.name.clone(),
            host: self.me,
            command: self.command.clone(),
            cwd,
            started: self.started,
            clients: s.live() as u32,
            pipes: self.pipes,
        }
    }

    fn rename(&self, name: String) {
        let mut s = self.state.lock().unwrap();
        s.name = name.clone();
        for c in s.clients.iter_mut().filter(|c| c.gone.is_none()) {
            c.ctl.push_back(Msg::Renamed { name: name.clone() });
        }
        self.cv.notify_all();
    }

    /// the client's input the command has not had yet, from the offset that has all of that client's
    pub fn input(&self, cid: &Cid, offset: u64, data: &[u8]) -> u64 {
        let mut all = self.input.lock().unwrap();
        let typed = all.entry(*cid).or_default();
        if offset > typed.at {
            return typed.at;
        }
        let skip = usize::try_from(typed.at - offset).map_or(data.len(), |n| n.min(data.len()));
        let fresh = &data[skip..];
        if !fresh.is_empty() {
            typed.at += fresh.len() as u64;
            let (bytes, navs) = {
                let s = self.state.lock().unwrap();
                let asked = s
                    .screen
                    .as_ref()
                    .map_or(crate::keyboard::Asked::Alternates, |screen| screen.asked());
                let fresh = typed.legacy.feed(fresh, asked);
                keys(
                    &mut typed.held,
                    &fresh,
                    self.pages_are_ours(&s),
                    s.screen.is_some(),
                )
            };
            let said = navs.iter().any(|n| matches!(n, Nav::Theme(_)));
            for nav in navs {
                match nav {
                    Nav::Page(up) => self.page(cid, up),
                    Nav::Prompt(back) => self.prompt(cid, back),
                    Nav::Theme(dark) => typed.dark = Some(dark),
                }
            }
            // the theme is the one of the client that last typed or said it
            if let Some(dark) = typed.dark
                && (said || typing(&bytes))
            {
                self.theme(dark);
            }
            if typing(&bytes) {
                self.unscroll_cid(cid);
            }
            if !bytes.is_empty()
                && let Some(session) = self.session.get()
            {
                session.input(&bytes);
            }
        }
        typed.at
    }

    /// the theme the program is in, which it is told of if it asked to be
    fn theme(&self, dark: bool) {
        let report = {
            let mut s = self.state.lock().unwrap();
            s.screen
                .as_mut()
                .map_or(&b""[..], |screen| screen.set_theme(dark))
        };
        self.reply(report);
    }

    /// the client counted under `cid`: the newest of them still here
    fn id_of(s: &State, cid: &Cid) -> Option<u64> {
        s.clients
            .iter()
            .rev()
            .find(|c| c.cid == *cid && c.gone.is_none())
            .map(|c| c.id)
    }

    fn unscroll_cid(&self, cid: &Cid) {
        let id = Self::id_of(&self.state.lock().unwrap(), cid);
        if let Some(id) = id {
            self.unscroll(id);
        }
    }

    /// a page of scrollback for a client: the session's rows less two
    fn page(&self, cid: &Cid, up: bool) {
        let (id, rows) = {
            let s = self.state.lock().unwrap();
            (Self::id_of(&s, cid), s.size.rows)
        };
        if let Some(id) = id {
            let page = i32::from(rows.saturating_sub(2).max(1));
            self.scroll(id, if up { page } else { -page });
        }
    }

    /// brings the prompt before a client's view top (`back`), or after it, to the top; with none after, the live screen
    fn prompt(&self, cid: &Cid, back: bool) {
        let mut s = self.state.lock().unwrap();
        let Some(id) = Self::id_of(&s, cid) else {
            return;
        };
        let State {
            screen, clients, ..
        } = &mut *s;
        let (Some(screen), Some(c)) = (screen.as_ref(), clients.iter_mut().find(|c| c.id == id))
        else {
            return;
        };
        // the jump is to a line of the screen as it is now, which the view may not have caught up with
        c.catch_up(screen);
        let top = -(c.back as i32);
        let to = match screen.prompt_from(top, back) {
            Some(line) => usize::try_from(-line).unwrap_or(0),
            None if back => return,
            None => 0,
        };
        if to != c.back {
            c.back = to;
            c.dirty = true;
            self.cv.notify_all();
        }
    }

    fn sink(self: &Arc<Self>) -> Sink {
        let me = self.clone();
        Arc::new(move |event| {
            match event {
                Event::Exit(code) => me.exited(code),
                Event::Output { stderr, bytes } => me.output(stderr, bytes),
            }
            Ok(())
        })
    }

    /// the command's bytes into the log and the screen; a session on pipes holds the reader here while its client is a
    /// whole log behind
    fn output(&self, stderr: bool, data: &[u8]) {
        let mut s = self.state.lock().unwrap();
        s.in_flight += 1;
        while self.pipes && !s.closed && s.end - s.acked >= self.cap as u64 {
            s = self.cv.wait(s).unwrap();
        }
        s.in_flight -= 1;
        let mut reply = Vec::new();
        if !s.closed {
            let st = &mut *s;
            let offset = st.end;
            match st.log.back_mut() {
                Some(c) if c.stderr == stderr && c.data.len() + data.len() <= MERGE => {
                    c.data.extend_from_slice(data);
                }
                _ => st.log.push_back(Chunk {
                    offset,
                    stderr,
                    data: data.to_vec(),
                }),
            }
            st.end += data.len() as u64;
            if let Some(screen) = &mut st.screen {
                let heard = screen.feed(data);
                reply = self.heard(st, heard);
            }
            st.trim(self.cap, self.pipes);
        }
        self.cv.notify_all();
        let done = s.settled() && s.clients.is_empty();
        drop(s);
        self.reply(&reply);
        if done {
            self.leave();
            self.hub_changed();
        }
    }

    /// what the program's output asked for: every client is told what is for them, and what is for the program is
    /// returned to be written to it, after the lock is let go (or kept until its session starts)
    fn heard(&self, st: &mut State, heard: crate::draw::Heard) -> Vec<u8> {
        if !heard.tell.is_empty() {
            for c in st.clients.iter_mut().filter(|c| c.gone.is_none()) {
                c.ctl.push_back(Msg::Redraw {
                    offset: c.next,
                    data: heard.tell.clone(),
                });
            }
        }
        if self.session.get().is_none() {
            st.early.extend(heard.reply);
            return Vec::new();
        }
        heard.reply
    }

    /// the screen's answers to the program's queries, as its input
    fn reply(&self, bytes: &[u8]) {
        if !bytes.is_empty()
            && let Some(session) = self.session.get()
        {
            session.input(bytes);
        }
    }

    fn exited(&self, code: i32) {
        let mut s = self.state.lock().unwrap();
        crate::server::log(&format!("{} ended: exit {code}", s.name));
        s.exit = Some(code);
        self.cv.notify_all();
        self.leave_if_done(s);
    }

    /// out of the hub once the command is done and nobody is left to hear it
    fn leave_if_done(&self, s: MutexGuard<'_, State>) {
        let done = s.settled() && s.clients.is_empty();
        drop(s);
        if done {
            self.leave();
            self.hub_changed();
        }
    }

    fn leave(&self) {
        if let Some(hub) = self.hub.upgrade() {
            hub.remove(&self.sid);
        }
    }

    fn hub_changed(&self) {
        if let Some(hub) = self.hub.upgrade() {
            hub.notify();
        }
    }

    /// after the set of clients changed: the size, and whether a session on pipes is idle. A hidden client's pane is
    /// not drawn, so it sizes the session only while every client's is hidden
    fn changed(&self, s: &mut State) {
        let size = {
            let shown = s.clients.iter().any(|c| c.gone.is_none() && !c.hidden);
            let mut live = s
                .clients
                .iter()
                .filter(|c| c.gone.is_none() && (!shown || !c.hidden));
            live.next().map(|first| {
                live.fold(first.size, |a, c| Size {
                    rows: a.rows.min(c.size.rows),
                    cols: a.cols.min(c.size.cols),
                })
            })
        };
        if let Some(size) = size
            && size != s.size
        {
            s.size = size;
            // every client is drawn the new size at once, whether or not the program prints after it
            for c in &mut s.clients {
                c.redraw = true;
            }
            self.cv.notify_all();
            if let Some(screen) = &mut s.screen {
                screen.resize(size.rows, size.cols);
            }
            for c in &mut s.clients {
                c.pointer.clear();
            }
            if let Some(session) = self.session.get() {
                session.resize(size);
            }
        }
        if self.pipes {
            s.idle_since = if s.live() == 0 && !s.closed {
                s.idle_since.or_else(|| Some(Instant::now()))
            } else {
                None
            };
        }
        self.cv.notify_all();
    }

    /// a client leaves; `explicit`, a session on pipes goes with it
    fn drop_client(&self, id: u64, explicit: bool) {
        let mut s = self.state.lock().unwrap();
        let Some(i) = s.clients.iter().position(|c| c.id == id) else {
            return;
        };
        s.clients.remove(i);
        self.changed(&mut s);
        let done = s.settled() && s.clients.is_empty();
        drop(s);
        if explicit && self.pipes {
            self.close("its client detached");
        }
        if done {
            self.leave();
        }
        self.hub_changed();
    }

    fn ack(&self, id: u64, output: u64) {
        let mut s = self.state.lock().unwrap();
        let Some(sent) = s.clients.iter().find(|c| c.id == id).map(|c| c.next) else {
            return;
        };
        s.acked = s.acked.max(output.min(sent));
        s.trim(self.cap, self.pipes);
        self.cv.notify_all();
    }

    fn set_size(&self, id: u64, size: Size) {
        let mut s = self.state.lock().unwrap();
        if let Some(c) = s.clients.iter_mut().find(|c| c.id == id) {
            c.size = clean(size);
            // its terminal may have rewrapped what it showed: all of it is drawn again
            c.redraw = true;
            self.changed(&mut s);
            self.cv.notify_all();
        }
    }

    fn hide(&self, id: u64, hidden: bool) {
        let mut s = self.state.lock().unwrap();
        if let Some(c) = s.clients.iter_mut().find(|c| c.id == id) {
            if c.hidden && !hidden {
                c.redraw = true;
            }
            let was = c.hidden;
            (c.hidden, c.stirred) = (hidden, false);
            if was != hidden {
                self.changed(&mut s);
            }
            self.cv.notify_all();
        }
    }

    /// a client's view `lines` further back into the scrollback (fewer, toward the live screen, when negative)
    fn scroll(&self, id: u64, lines: i32) {
        let mut s = self.state.lock().unwrap();
        if let Some(c) = s.clients.iter_mut().find(|c| c.id == id) {
            c.back = c.back.saturating_add_signed(lines as isize);
            c.dirty = true;
            self.cv.notify_all();
        }
    }

    /// a client typed: its view goes back to the live screen
    fn unscroll(&self, id: u64) {
        let mut s = self.state.lock().unwrap();
        if let Some(c) = s
            .clients
            .iter_mut()
            .find(|c| c.id == id && (c.back > 0 || c.pointer.selection.is_some()))
        {
            c.back = 0;
            c.pointer.clear();
            c.dirty = true;
            self.cv.notify_all();
        }
    }

    /// whether the keys a client's terminal sends for a page of scrollback are delish's: the program is not on the
    /// alternate screen, and has not asked for the mouse. Otherwise they are the program's, as any key
    fn pages_are_ours(&self, st: &State) -> bool {
        st.screen.as_ref().is_some_and(|screen| {
            !screen.alternate() && screen.mouse().0 == crate::draw::MouseMode::None
        })
    }

    /// the mouse in a client's terminal: to the program when it asked for the mouse, else the wheel scrolls
    fn mouse(&self, id: u64, data: &[u8]) {
        let (mode, encoding, rows, cols) = {
            let s = self.state.lock().unwrap();
            let Some(screen) = s.screen.as_ref() else {
                return;
            };
            let (mode, encoding) = screen.mouse();
            (mode, encoding, s.size.rows, s.size.cols)
        };
        for m in crate::draw::mice(data) {
            if mode != crate::draw::MouseMode::None {
                if m.col <= cols
                    && m.row <= rows
                    && let Some(bytes) = crate::draw::for_program(&m, mode, encoding)
                    && let Some(session) = self.session.get()
                {
                    session.input(&bytes);
                }
            } else if let Some(up) = m.wheel() {
                let lines = crate::draw::WHEEL as i32;
                self.scroll(id, if up { lines } else { -lines });
            } else if m.left() {
                self.select(id, &m, rows, cols);
            }
        }
    }

    /// the left button when no program asked for the mouse
    fn select(&self, id: u64, m: &crate::draw::Mouse, rows: u16, cols: u16) {
        let mut s = self.state.lock().unwrap();
        let State {
            screen, clients, ..
        } = &mut *s;
        let (Some(screen), Some(c)) = (screen.as_mut(), clients.iter_mut().find(|c| c.id == id))
        else {
            return;
        };
        match (m.press, m.dragging()) {
            (true, false) => {
                c.pointer
                    .press(screen, c.back, m.cell(rows, cols), Instant::now());
            }
            (true, true) => c.back = c.pointer.drag(screen, c.back, m, rows, cols),
            (false, _) => {
                if let Some(text) = c.pointer.release(screen) {
                    c.ctl.push_back(Msg::Redraw {
                        offset: c.next,
                        data: crate::draw::clipboard(&text),
                    });
                }
            }
        }
        c.dirty = true;
        self.cv.notify_all();
    }

    fn wake(&self, id: u64) {
        let mut s = self.state.lock().unwrap();
        if let Some(c) = s.clients.iter_mut().find(|c| c.id == id) {
            c.woken = true;
        }
        self.cv.notify_all();
    }

    /// a session on pipes with no client for the grace is closed
    fn watch(self: Arc<Self>) {
        let mut s = self.state.lock().unwrap();
        loop {
            if s.closed || s.exit.is_some() {
                return;
            }
            match s.idle_since {
                None => s = self.cv.wait(s).unwrap(),
                Some(since) => {
                    let left = (since + self.grace).saturating_duration_since(Instant::now());
                    if left.is_zero() {
                        drop(s);
                        self.close("no client came back in time");
                        return;
                    }
                    s = self.cv.wait_timeout(s, left).unwrap().0;
                }
            }
        }
    }
}

/// one attached client
pub struct Client {
    shared: Arc<Shared>,
    id: u64,
    cid: Cid,
    done: bool,
}

/// what makes a client's blocked `next` return, from another thread
#[derive(Clone)]
pub struct Waker {
    shared: Arc<Shared>,
    id: u64,
    cid: Cid,
}

impl Waker {
    pub fn wake(&self) {
        self.shared.wake(self.id);
    }

    /// what the client's stream reader does while its writer waits in `next`: the same as [`Client`]'s
    pub fn input(&self, offset: u64, data: &[u8]) -> u64 {
        self.shared.input(&self.cid, offset, data)
    }

    pub fn mouse(&self, data: &[u8]) {
        self.shared.mouse(self.id, data);
    }

    pub fn resize(&self, size: Size) {
        self.shared.set_size(self.id, size);
    }

    /// the client's pane hidden or shown again: hidden, it gets no frames; shown, it is drawn whole
    pub fn hide(&self, hidden: bool) {
        self.shared.hide(self.id, hidden);
    }

    pub fn eof(&self) {
        if let Some(session) = self.shared.session.get() {
            session.eof();
        }
    }

    pub fn ack(&self, output: u64) {
        self.shared.ack(self.id, output);
    }
}

impl Client {
    /// the next message for this client, waiting for it; none after the last (`Exit`, `Closed` or `Detached`) or a wake
    #[allow(clippy::should_implement_trait)]
    pub fn next(&mut self) -> Option<Msg> {
        if self.done {
            return None;
        }
        let sh = self.shared.clone();
        let mut s = sh.state.lock().unwrap();
        loop {
            let Some(i) = s.clients.iter().position(|c| c.id == self.id) else {
                self.done = true;
                return None;
            };
            if s.clients[i].woken {
                self.done = true;
                return None;
            }
            if let Some(m) = s.clients[i].ctl.pop_front() {
                return Some(m);
            }
            if let Some(m) = s.clients[i].gone.take() {
                return Some(self.finish(s, m));
            }
            if s.screen.is_some() {
                if let Some(until) = s.screen.as_ref().and_then(|screen| screen.syncing()) {
                    // a synchronized update is drawn whole, or when its time is up
                    let now = Instant::now();
                    if now < until {
                        s = sh.cv.wait_timeout(s, until - now).unwrap().0;
                        continue;
                    }
                    let heard = s.screen.as_mut().expect("a pty session").settle(now);
                    let reply = sh.heard(&mut s, heard);
                    if !reply.is_empty() {
                        // written with the lock let go, as a program that is not reading its input could hold it
                        drop(s);
                        sh.reply(&reply);
                        s = sh.state.lock().unwrap();
                        continue;
                    }
                }
                let settled = s.settled();
                let State {
                    screen,
                    clients,
                    end,
                    exit,
                    ..
                } = &mut *s;
                let (screen, c, end) = (
                    screen.as_mut().expect("a pty session"),
                    &mut clients[i],
                    *end,
                );
                if c.hidden {
                    if settled {
                        let code = exit.unwrap_or(255);
                        return Some(self.finish(s, Msg::Exit { code }));
                    }
                    if c.next < end {
                        c.next = end;
                        if !c.stirred {
                            c.stirred = true;
                            return Some(Msg::Activity);
                        }
                    }
                    s = sh.cv.wait(s).unwrap();
                    continue;
                }
                if c.frame.is_some() && c.next >= end && !c.dirty && !c.redraw {
                    if settled {
                        let code = exit.unwrap_or(255);
                        return Some(self.finish(s, Msg::Exit { code }));
                    }
                    s = sh.cv.wait(s).unwrap();
                    continue;
                }
                c.catch_up(screen);
                let (f, back) = crate::draw::frame(screen, c.back, c.pointer.selection.as_ref());
                let data = match (&c.frame, c.redraw) {
                    (Some(prev), false) => crate::draw::diff(&f, prev),
                    _ => crate::draw::full(&f),
                };
                (c.frame, c.back, c.next, c.dirty, c.redraw) = (Some(f), back, end, false, false);
                if data.is_empty() {
                    continue;
                }
                return Some(Msg::Redraw { offset: end, data });
            }
            let mut next = s.clients[i].next;
            if next < s.start() {
                if sh.pipes {
                    next = s.start();
                    s.clients[i].next = next;
                } else {
                    s.clients[i].redraw = true;
                    continue;
                }
            }
            if next < s.end
                && let Some((stderr, data)) = s.read(next)
            {
                s.clients[i].next += data.len() as u64;
                return Some(Msg::Output {
                    offset: next,
                    stderr,
                    data,
                });
            }
            if s.settled() {
                let code = s.exit.unwrap_or(255);
                return Some(self.finish(s, Msg::Exit { code }));
            }
            s = sh.cv.wait(s).unwrap();
        }
    }

    /// the client's last message: it leaves the session
    fn finish(&mut self, mut s: MutexGuard<'_, State>, last: Msg) -> Msg {
        self.done = true;
        if let Some(i) = s.clients.iter().position(|c| c.id == self.id) {
            s.clients.remove(i);
        }
        self.shared.changed(&mut s);
        self.shared.leave_if_done(s);
        self.shared.hub_changed();
        last
    }

    /// the session's input offset after the bytes of `data` from `offset` on that it did not have are applied
    pub fn input(&self, offset: u64, data: &[u8]) -> u64 {
        self.shared.input(&self.cid, offset, data)
    }

    pub fn mouse(&self, data: &[u8]) {
        self.shared.mouse(self.id, data);
    }

    pub fn resize(&self, size: Size) {
        self.shared.set_size(self.id, size);
    }

    pub fn eof(&self) {
        if let Some(session) = self.shared.session.get() {
            session.eof();
        }
    }

    pub fn hide(&self, hidden: bool) {
        self.shared.hide(self.id, hidden);
    }

    /// the client has this much output; a session on pipes may drop it from its log, and run on
    pub fn ack(&self, output: u64) {
        self.shared.ack(self.id, output);
    }

    /// this client leaves; a session on pipes ends with it
    pub fn detach(self) {
        self.shared.drop_client(self.id, true);
    }

    pub fn input_offset(&self) -> u64 {
        self.shared
            .input
            .lock()
            .unwrap()
            .get(&self.cid)
            .map_or(0, |t| t.at)
    }

    pub fn shared(&self) -> &Arc<Shared> {
        &self.shared
    }

    /// makes a blocked `next` return none; for another thread, once this client's stream is dead
    pub fn wake(&self) {
        self.shared.wake(self.id);
    }

    pub fn waker(&self) -> Waker {
        Waker {
            shared: self.shared.clone(),
            id: self.id,
            cid: self.cid,
        }
    }
}

impl Drop for Client {
    /// the session runs on; one on pipes waits out its grace
    fn drop(&mut self) {
        self.shared.drop_client(self.id, false);
    }
}

fn clean(size: Size) -> Size {
    Size {
        rows: size.rows.max(1),
        cols: size.cols.max(1),
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// two hashes of a counter and the clock, each under a key drawn from the OS
fn new_sid() -> Sid {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let mut sid = [0u8; 16];
    for half in sid.chunks_mut(8) {
        let mut h = RandomState::new().build_hasher();
        h.write_u64(n);
        h.write_u128(nanos);
        half.copy_from_slice(&h.finish().to_le_bytes());
    }
    sid
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::num::NonZeroU16;
    use std::sync::atomic::AtomicUsize;

    fn nz(n: u16) -> NonZeroU16 {
        NonZeroU16::new(n).unwrap_or(NonZeroU16::MIN)
    }

    /// the rows a terminal of `size` shows after these bytes
    fn shown_bytes(size: Size, bytes: &[u8]) -> Vec<String> {
        let mut t = vt100::Parser::new(nz(size.rows), nz(size.cols), 0);
        t.process(bytes);
        t.screen().rows(0, size.cols).collect()
    }

    const ME: Key = [7; 32];
    const SMALL: Size = Size { rows: 24, cols: 80 };

    /// closes its sessions when the test ends, passed or failed
    struct TestHub(Arc<Hub>);

    impl std::ops::Deref for TestHub {
        type Target = Arc<Hub>;
        fn deref(&self) -> &Arc<Hub> {
            &self.0
        }
    }

    impl Drop for TestHub {
        fn drop(&mut self) {
            for e in self.0.entries() {
                if let Some(s) = self.0.by_sid(&e.sid) {
                    s.close("the test");
                }
            }
        }
    }

    fn hub() -> TestHub {
        TestHub(Hub::new(ME))
    }

    fn small_hub(cap: usize) -> TestHub {
        TestHub(Hub::with_limits(ME, cap, PIPES_GRACE))
    }

    fn spawn(argv: &[&str], pipes: bool) -> Spawn {
        Spawn {
            size: SMALL,
            login: false,
            stdin_tty: !pipes,
            stdout_tty: !pipes,
            stderr_tty: !pipes,
            cwd: "/".into(),
            argv: argv.iter().map(|a| a.to_string()).collect(),
            env: Vec::new(),
        }
    }

    /// on a pty with exact bytes: prints `R`, waits for a line, then runs `script`
    fn gated(script: &str) -> Spawn {
        let sh = format!("stty raw -echo; printf R; read g; {script}");
        spawn(&["sh", "-c", &sh], false)
    }

    fn pipes(script: &str) -> Spawn {
        spawn(&["sh", "-c", script], true)
    }

    fn attach(s: &Arc<Shared>) -> Client {
        s.attach(SMALL, None, false).unwrap()
    }

    /// stops a test that would otherwise wait forever, until the guard it gives is dropped
    #[must_use]
    fn watchdog(c: &Client) -> std::sync::mpsc::Sender<()> {
        let w = c.waker();
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        std::thread::spawn(move || {
            if rx.recv_timeout(Duration::from_secs(20))
                == Err(std::sync::mpsc::RecvTimeoutError::Timeout)
            {
                w.wake();
            }
        });
        tx
    }

    fn until(what: &str, mut f: impl FnMut() -> bool) {
        let end = Instant::now() + Duration::from_secs(10);
        while !f() {
            assert!(Instant::now() < end, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn data(m: &Msg) -> &[u8] {
        match m {
            Msg::Output { data, .. } | Msg::Redraw { data, .. } => data,
            _ => &[],
        }
    }

    /// messages until one of them has `needle` in its bytes
    fn until_has(c: &mut Client, needle: &[u8]) -> Vec<Msg> {
        let _watchdog = watchdog(c);
        let mut seen = Vec::new();
        while let Some(m) = c.next() {
            let found = data(&m).windows(needle.len()).any(|w| w == needle);
            seen.push(m);
            if found {
                return seen;
            }
        }
        panic!("the stream ended without {:?}: {seen:?}", needle);
    }

    /// the client's messages up to the prompt `R`
    fn ready(c: &mut Client) -> Vec<Msg> {
        until_has(c, b"R")
    }

    fn drain(c: &mut Client) -> Vec<Msg> {
        let _watchdog = watchdog(c);
        let mut seen = Vec::new();
        while let Some(m) = c.next() {
            seen.push(m);
        }
        seen
    }

    /// what a client's messages add up to: where its bytes start, the bytes, and how it ended
    #[derive(Debug, Default)]
    struct Got {
        start: u64,
        bytes: Vec<u8>,
        exit: Option<i32>,
    }

    fn got(msgs: &[Msg]) -> Got {
        let mut g = Got::default();
        let mut first = true;
        for m in msgs {
            assert!(g.exit.is_none(), "{m:?} after the exit");
            match m {
                Msg::Redraw { offset, .. } => {
                    g.start = *offset;
                    g.bytes.clear();
                    first = false;
                }
                Msg::Output { offset, data, .. } => {
                    if first {
                        g.start = *offset;
                        first = false;
                    }
                    assert_eq!(*offset, g.start + g.bytes.len() as u64, "a gap in {msgs:?}");
                    g.bytes.extend_from_slice(data);
                }
                Msg::Exit { code } => g.exit = Some(*code),
                _ => {}
            }
        }
        g
    }

    /// what a terminal of `size` shows after these messages
    fn shown(size: Size, msgs: &[Msg]) -> vt100::Parser {
        let mut t = vt100::Parser::new(nz(size.rows), nz(size.cols), 0);
        for m in msgs {
            t.process(data(m));
        }
        t
    }

    /// a terminal of `size` that has shown nothing yet
    fn term(size: Size) -> vt100::Parser {
        vt100::Parser::new(nz(size.rows), nz(size.cols), 0)
    }

    /// the rows of a terminal's screen, each as the text it shows
    fn rows(t: &vt100::Parser) -> Vec<String> {
        let (_, cols) = t.screen().size();
        t.screen().rows(0, cols.into()).collect()
    }

    /// the client's messages, each drawn on `t`, up to the one after which `t` shows `needle`
    fn until_shows(c: &mut Client, t: &mut vt100::Parser, needle: &str) -> Vec<Msg> {
        let _watchdog = watchdog(c);
        let mut seen = Vec::new();
        while !t.screen().contents().contains(needle) {
            let Some(m) = c.next() else {
                panic!(
                    "the stream ended without {needle:?} on screen: {seen:?}\n{}",
                    t.screen().contents()
                );
            };
            t.process(data(&m));
            seen.push(m);
        }
        seen
    }

    /// the client's next message, which must be a redraw, drawn on `t`
    fn redraw(c: &mut Client, t: &mut vt100::Parser) {
        let _watchdog = watchdog(c);
        let Some(m @ Msg::Redraw { .. }) = c.next() else {
            panic!("no redraw");
        };
        t.process(data(&m));
    }

    #[test]
    fn a_larger_terminal_shows_the_screen_cell_for_cell_as_the_session_wraps_it() {
        let h = hub();
        let line = "a".repeat(200);
        let s = h
            .open(
                "a".into(),
                gated(&format!(
                    "printf '{line}Z'; read g; printf '{}Y'; read h",
                    "b".repeat(100)
                )),
            )
            .unwrap();
        let big_size = Size {
            rows: 30,
            cols: 120,
        };
        let mut small = attach(&s);
        let mut big = s.attach(big_size, None, false).unwrap();
        let mut small_seen = ready(&mut small);
        small.input(0, b"\n");
        small_seen.extend(until_has(&mut small, b"Z"));
        let big_seen = until_has(&mut big, b"Z");
        let (small_t, big_t) = (shown(SMALL, &small_seen), shown(big_size, &big_seen));
        let rows =
            |t: &vt100::Parser, cols: u16| t.screen().rows(0, cols).take(4).collect::<Vec<_>>();
        // the gate's "R", then the 200 a's, wrapped at 80
        let want = vec![
            "R".to_string() + &"a".repeat(79),
            "a".repeat(80),
            "a".repeat(41) + "Z",
            String::new(),
        ];
        assert_eq!(rows(&small_t, 80), want);
        assert_eq!(
            rows(&big_t, 120),
            want,
            "the larger terminal wrapped differently"
        );
        // more output, which the larger terminal gets as the rows that changed
        small.input(1, b"\n");
        small_seen.extend(until_has(&mut small, b"Y"));
        let mut big_all = big_seen;
        big_all.extend(until_has(&mut big, b"Y"));
        let (small_t, big_t) = (shown(SMALL, &small_seen), shown(big_size, &big_all));
        let rows =
            |t: &vt100::Parser, cols: u16| t.screen().rows(0, cols).take(5).collect::<Vec<_>>();
        assert_eq!(rows(&big_t, 120), rows(&small_t, 80));
        // the b's go on from the Z, wrapped at 80 too
        assert_eq!(rows(&small_t, 80)[3], "b".repeat(62) + "Y");
        s.close("test");
    }

    #[test]
    fn a_client_whose_terminal_changes_size_is_drawn_again_at_the_new_size() {
        let h = hub();
        let s = h
            .open(
                "a".into(),
                gated("printf first; read x; printf second; read y"),
            )
            .unwrap();
        let mut c = attach(&s);
        let mut t = term(SMALL);
        until_shows(&mut c, &mut t, "R");
        c.input(0, b"\n");
        until_shows(&mut c, &mut t, "first");
        let small = Size { rows: 10, cols: 40 };
        c.resize(small);
        assert_eq!(s.size(), small);
        c.input(1, b"\n");
        let mut t = term(small);
        let msgs = until_shows(&mut c, &mut t, "second");
        assert!(
            data(&msgs[0]).starts_with(b"\x1b[m\x1b[H\x1b[2J"),
            "{msgs:?}"
        );
        assert_eq!(rows(&t).len(), 10);
        assert_eq!(rows(&t)[0], "Rfirstsecond");
        s.close("test");
    }

    #[test]
    fn a_client_of_a_larger_terminal_sees_the_sessions_box_and_nothing_around_it() {
        let h = hub();
        let line = "a".repeat(100);
        let s = h
            .open(
                "a".into(),
                gated(&format!(
                    "printf '\\033[1;31m{line}\\033[mZ\\r\\nbelow'; read x"
                )),
            )
            .unwrap();
        let big = Size {
            rows: 30,
            cols: 120,
        };
        let small = attach(&s);
        let mut c = s.attach(big, None, false).unwrap();
        let mut t = term(big);
        until_shows(&mut c, &mut t, "R");
        small.input(0, b"\n");
        until_shows(&mut c, &mut t, "below");
        assert_eq!(s.size(), SMALL);
        let session: Vec<String> = {
            let mut st = s.state.lock().unwrap();
            let screen = st.screen.as_mut().unwrap();
            let bytes = crate::draw::full(&crate::draw::frame(screen, 0, None).0);
            shown_bytes(SMALL, &bytes)
        };
        let have = rows(&t);
        assert_eq!(have[..24], session[..]);
        assert!(have[24..].iter().all(String::is_empty), "{have:?}");
        assert_eq!(have[1], "a".repeat(21) + "Z");
        assert_eq!(have[2], "below");
        s.close("test");
    }

    #[test]
    fn two_clients_each_get_every_byte_of_output() {
        let h = hub();
        let s = h.open("a".into(), gated("printf hello")).unwrap();
        let (mut a, mut b) = (attach(&s), attach(&s));
        let (mut ma, mut mb) = (ready(&mut a), ready(&mut b));
        a.input(0, b"\n");
        ma.extend(drain(&mut a));
        mb.extend(drain(&mut b));
        for m in [ma, mb] {
            let g = got(&m);
            assert_eq!(g.bytes, b"Rhello"[g.start as usize..]);
            assert_eq!(g.exit, Some(0));
        }
    }

    #[test]
    fn output_counts_stdout_and_stderr_in_one_offset_space() {
        let h = hub();
        let s = h
            .open("a".into(), pipes("printf out; printf err >&2"))
            .unwrap();
        let msgs = drain(&mut attach(&s));
        let g = got(&msgs);
        assert!(g.bytes == b"outerr" || g.bytes == b"errout", "{g:?}");
        for m in &msgs {
            if let Msg::Output { stderr, data, .. } = m {
                assert_eq!(*stderr, data == b"err", "{m:?}");
            }
        }
    }

    #[test]
    fn exit_comes_after_all_output_and_then_next_is_none() {
        let h = hub();
        let s = h.open("a".into(), pipes("printf x; exit 3")).unwrap();
        let mut c = attach(&s);
        let msgs = drain(&mut c);
        assert!(
            matches!(msgs.last(), Some(Msg::Exit { code: 3 })),
            "{msgs:?}"
        );
        assert_eq!(got(&msgs).bytes, b"x");
        assert_eq!(c.next(), None);
    }

    #[test]
    fn output_comes_in_chunks_of_at_most_64k() {
        let h = hub();
        let s = h
            .open("a".into(), pipes("head -c 300000 /dev/zero"))
            .unwrap();
        let msgs = drain(&mut attach(&s));
        assert_eq!(got(&msgs).bytes.len(), 300000);
        assert!(msgs.iter().all(|m| data(m).len() <= 64 << 10));
    }

    #[test]
    fn a_pty_session_drops_its_oldest_output_rather_than_pause() {
        let cap = 64 << 10;
        let h = small_hub(cap);
        let s = h
            .open("a".into(), gated("head -c 1000000 /dev/zero; read h"))
            .unwrap();
        let mut c = attach(&s);
        ready(&mut c);
        c.input(0, b"\n");
        until("the whole output", || s.window().1 == 1_000_001);
        let (tail, head) = s.window();
        assert!(tail > 0);
        assert!(
            (cap as u64..=cap as u64 + MERGE as u64).contains(&(head - tail)),
            "{tail}..{head}"
        );
        s.close("test");
    }

    #[test]
    fn a_client_that_attaches_after_more_output_than_the_log_keeps_gets_the_latest_screen() {
        let h = small_hub(64 << 10);
        let s = h
            .open(
                "a".into(),
                spawn(
                    &[
                        "sh",
                        "-c",
                        "stty -echo; seq 1 30000; printf END; read h; printf F",
                    ],
                    false,
                ),
            )
            .unwrap();
        let mut a = attach(&s);
        until_shows(&mut a, &mut term(SMALL), "END");
        assert!(s.window().0 > 0);
        let mut b = s.attach(SMALL, Some(0), false).unwrap();
        let mut t = term(SMALL);
        let Some(m @ Msg::Redraw { offset, .. }) = b.next() else {
            panic!("no redraw first");
        };
        t.process(data(&m));
        assert_eq!(offset, s.window().1);
        let rows = rows(&t);
        assert_eq!(rows[22], "30000");
        assert_eq!(rows[23], "END");
        b.input(0, b"\n");
        until_shows(&mut b, &mut t, "ENDF");
        s.close("test");
    }

    #[test]
    fn a_new_client_gets_a_redraw_first_then_live_output() {
        let h = hub();
        let s = h.open("a".into(), gated("printf hello")).unwrap();
        let mut c = attach(&s);
        let mut t = term(SMALL);
        redraw(&mut c, &mut t);
        until_shows(&mut c, &mut t, "R");
        c.input(0, b"\n");
        until_shows(&mut c, &mut t, "hello");
        assert_eq!(rows(&t)[0], "Rhello");
        s.close("test");
    }

    #[test]
    fn a_redraw_reproduces_the_alternate_screen_and_the_modes() {
        let h = hub();
        let shown = "\x1b[?1049h\x1b[1;1H\x1b[?2004h\x1b[?1000h\x1b[?1h\x1b[?25l\x1b[1;31mhello\x1b[0m\x1b[3;5Hthere";
        let s = h
            .open("a".into(), gated(&format!("printf '{shown}'; read h")))
            .unwrap();
        let mut a = attach(&s);
        ready(&mut a);
        a.input(0, b"\n");
        until("the output", || s.window().1 == 1 + shown.len() as u64);
        let mut b = attach(&s);
        let Some(Msg::Redraw { data, .. }) = b.next() else {
            panic!("no redraw first");
        };
        let mut want = vt100::Parser::new(nz(24), nz(80), 0);
        want.process(shown.as_bytes());
        let mut have = vt100::Parser::new(nz(24), nz(80), 0);
        have.process(&data);
        let (want, have) = (want.screen(), have.screen());
        assert_eq!(have.contents(), want.contents());
        assert_eq!(have.cell(0, 0), want.cell(0, 0));
        assert_eq!(have.hide_cursor(), want.hide_cursor());
        assert_eq!(have.bracketed_paste(), want.bracketed_paste());
        assert_eq!(have.application_cursor(), want.application_cursor());
        // the client's terminal is on its own alternate screen, and its mouse is the client's
        assert!(!have.alternate_screen());
        assert_eq!(have.mouse_protocol_mode(), vt100::MouseProtocolMode::None);
        s.close("test");
    }

    #[test]
    fn a_client_resuming_a_pty_session_gets_the_screen_as_it_is() {
        let h = hub();
        let s = h.open("a".into(), gated("printf hello; read h")).unwrap();
        let mut a = attach(&s);
        ready(&mut a);
        a.input(0, b"\n");
        until("the output", || s.window().1 == 6);
        let mut b = s.attach(SMALL, Some(2), false).unwrap();
        let Some(m @ Msg::Redraw { offset: 6, .. }) = b.next() else {
            panic!("no redraw of the whole output first");
        };
        assert!(data(&m).starts_with(b"\x1b[m\x1b[H\x1b[2J"));
        let t = shown(SMALL, &[m]);
        assert_eq!(t.screen().contents(), "Rhello");
        assert_eq!(t.screen().cursor_position(), (0, 6));
        s.close("test");
    }

    #[test]
    fn a_client_resuming_a_pipes_session_gets_exactly_the_missing_bytes() {
        let h = hub();
        let s = h.open("a".into(), pipes("printf hello; sleep 30")).unwrap();
        until("the output", || s.window().1 == 5);
        let mut b = s.attach(SMALL, Some(2), false).unwrap();
        assert_eq!(
            b.next(),
            Some(Msg::Output {
                offset: 2,
                stderr: false,
                data: b"llo".to_vec()
            })
        );
        s.close("test");
    }

    #[test]
    fn a_resume_past_the_end_is_refused() {
        let h = hub();
        let s = h.open("a".into(), gated("read h")).unwrap();
        assert!(s.attach(SMALL, Some(99), false).is_err());
        s.close("test");
    }

    #[test]
    fn exclusive_detaches_every_other_client() {
        let h = hub();
        let s = h.open("a".into(), pipes_or_sleep(false)).unwrap();
        let (mut a, mut b) = (attach(&s), attach(&s));
        let c = s.attach(SMALL, None, true).unwrap();
        for old in [&mut a, &mut b] {
            let msgs = drain(old);
            assert!(
                matches!(msgs.last(), Some(Msg::Detached { why }) if why == "another client took the session"),
                "{msgs:?}"
            );
        }
        assert_eq!(s.entry().clients, 1);
        c.wake();
        s.close("test");
    }

    fn pipes_or_sleep(pipes: bool) -> Spawn {
        spawn(&["sleep", "30"], pipes)
    }

    #[test]
    fn a_pipes_session_refuses_a_second_client_that_is_not_a_resume() {
        let h = hub();
        let s = h.open("a".into(), pipes_or_sleep(true)).unwrap();
        let mut a = attach(&s);
        assert!(s.attach(SMALL, None, false).is_err());
        let b = s.attach(SMALL, Some(0), false).unwrap();
        assert!(matches!(drain(&mut a).last(), Some(Msg::Detached { .. })));
        assert_eq!(s.entry().clients, 1);
        drop(b);
        s.close("test");
    }

    #[test]
    fn a_pipes_session_refuses_a_resume_from_output_it_no_longer_has() {
        let h = small_hub(32 << 10);
        let s = h
            .open("a".into(), pipes("head -c 200000 /dev/zero"))
            .unwrap();
        let mut c = attach(&s);
        let mut got = 0;
        while got < 200_000 {
            let Some(Msg::Output { offset, data, .. }) = c.next() else {
                panic!("the output ended early");
            };
            got = offset + data.len() as u64;
            c.ack(got);
        }
        drop(c);
        let (tail, _) = s.window();
        assert!(tail > 0);
        assert!(s.attach(SMALL, Some(0), false).is_err());
        assert!(s.attach(SMALL, None, false).is_err());
        assert!(s.attach(SMALL, Some(tail), false).is_ok());
    }

    #[test]
    fn a_pipes_session_holds_its_command_while_its_client_is_a_log_behind() {
        let cap = 32 << 10;
        let h = small_hub(cap);
        let s = h
            .open("a".into(), pipes("head -c 300000 /dev/zero"))
            .unwrap();
        let mut c = attach(&s);
        until("the log full", || s.window().1 >= cap as u64);
        std::thread::sleep(Duration::from_millis(150));
        let (tail, head) = s.window();
        assert_eq!(tail, 0);
        assert!(head < (cap + MERGE) as u64, "{head}");
        let mut total = 0;
        let _watchdog = watchdog(&c);
        while let Some(m) = c.next() {
            if let Msg::Output { offset, data, .. } = &m {
                total = offset + data.len() as u64;
                c.ack(total);
            }
        }
        assert_eq!(total, 300_000);
    }

    #[test]
    fn a_pipes_session_trims_its_log_only_below_what_was_acknowledged() {
        let cap = 32 << 10;
        let h = small_hub(cap);
        let s = h
            .open("a".into(), pipes("head -c 300000 /dev/zero"))
            .unwrap();
        let mut c = attach(&s);
        let mut total = 0;
        while total < 30_000 {
            let Some(Msg::Output { offset, data, .. }) = c.next() else {
                panic!("the output ended early");
            };
            total = offset + data.len() as u64;
        }
        assert_eq!(s.window().0, 0);
        c.ack(total);
        let (tail, _) = s.window();
        assert!(tail > 0 && tail <= total, "{tail}");
        drop(c);
        s.close("test");
    }

    #[test]
    fn a_pipes_session_with_no_client_is_closed_after_the_grace() {
        let h = TestHub(Hub::with_limits(ME, LOG_CAP, Duration::from_millis(300)));
        let s = h.open("a".into(), pipes_or_sleep(true)).unwrap();
        let c = attach(&s);
        drop(c);
        assert!(h.by_name("a").is_some());
        until("the grace", || h.by_name("a").is_none());
        until("the hangup", || s.session.get().unwrap().has_ended());
    }

    #[test]
    fn a_pipes_session_nobody_ever_attaches_to_is_closed_after_the_grace() {
        let h = TestHub(Hub::with_limits(ME, LOG_CAP, Duration::from_millis(200)));
        let s = h.open("a".into(), pipes_or_sleep(true)).unwrap();
        until("the grace", || h.by_name("a").is_none());
        until("the hangup", || s.session.get().unwrap().has_ended());
    }

    #[test]
    fn a_pipes_client_that_resumes_within_the_grace_keeps_the_session() {
        let h = TestHub(Hub::with_limits(ME, LOG_CAP, Duration::from_millis(400)));
        let s = h.open("a".into(), pipes_or_sleep(true)).unwrap();
        drop(attach(&s));
        let c = s.attach(SMALL, Some(0), false).unwrap();
        std::thread::sleep(Duration::from_millis(900));
        assert!(h.by_name("a").is_some());
        drop(c);
        s.close("test");
    }

    #[test]
    fn a_pipes_client_that_detaches_hangs_up_the_session_at_once() {
        let h = hub();
        let s = h.open("a".into(), pipes_or_sleep(true)).unwrap();
        attach(&s).detach();
        assert!(h.by_name("a").is_none());
        until("the hangup", || s.session.get().unwrap().has_ended());
    }

    #[test]
    fn a_pty_client_that_detaches_leaves_the_session_running() {
        let h = hub();
        let s = h.open("a".into(), pipes_or_sleep(false)).unwrap();
        attach(&s).detach();
        assert!(h.by_name("a").is_some());
        assert_eq!(s.entry().clients, 0);
        s.close("test");
    }

    #[test]
    fn a_pty_session_with_no_client_keeps_running_and_is_never_paused() {
        let h = small_hub(64 << 10);
        let s = h
            .open(
                "a".into(),
                spawn(&["sh", "-c", "head -c 500000 /dev/zero; sleep 30"], false),
            )
            .unwrap();
        until("the whole output", || s.window().1 == 500_000);
        assert!(h.by_name("a").is_some());
        assert!(!s.session.get().unwrap().has_ended());
        s.close("test");
    }

    #[test]
    fn a_hidden_client_sizes_the_session_only_while_every_client_is_hidden() {
        let h = hub();
        let s = h.open("a".into(), pipes_or_sleep(false)).unwrap();
        let big = Size {
            rows: 40,
            cols: 120,
        };
        let a = s.attach(big, None, false).unwrap();
        let b = s.attach(TEN, None, false).unwrap();
        assert_eq!(s.size(), TEN);
        b.hide(true);
        assert_eq!(
            s.size(),
            big,
            "a pane not drawn leaves the session to the one shown"
        );
        a.hide(true);
        assert_eq!(s.size(), TEN, "every one hidden: all of them");
        a.hide(false);
        assert_eq!(s.size(), big);
        b.hide(false);
        assert_eq!(s.size(), TEN);
    }

    #[test]
    fn the_size_is_the_smallest_rows_and_the_smallest_cols_of_the_clients() {
        let h = hub();
        let s = h.open("a".into(), pipes_or_sleep(false)).unwrap();
        let a = s
            .attach(
                Size {
                    rows: 30,
                    cols: 100,
                },
                None,
                false,
            )
            .unwrap();
        assert_eq!(
            s.size(),
            Size {
                rows: 30,
                cols: 100
            }
        );
        let b = s.attach(Size { rows: 40, cols: 90 }, None, false).unwrap();
        assert_eq!(s.size(), Size { rows: 30, cols: 90 });
        b.resize(Size {
            rows: 20,
            cols: 200,
        });
        assert_eq!(
            s.size(),
            Size {
                rows: 20,
                cols: 100
            }
        );
        drop(b);
        assert_eq!(
            s.size(),
            Size {
                rows: 30,
                cols: 100
            }
        );
        drop(a);
        assert_eq!(
            s.size(),
            Size {
                rows: 30,
                cols: 100
            }
        );
        s.close("test");
    }

    #[test]
    fn the_pty_and_the_screen_take_the_smallest_size() {
        let h = hub();
        let s = h
            .open("a".into(), gated("stty size; read h; stty size; read h"))
            .unwrap();
        let mut a = s
            .attach(
                Size {
                    rows: 30,
                    cols: 100,
                },
                None,
                false,
            )
            .unwrap();
        let b = s
            .attach(
                Size {
                    rows: 20,
                    cols: 120,
                },
                None,
                false,
            )
            .unwrap();
        ready(&mut a);
        a.input(0, b"\n");
        until_has(&mut a, b"20 100");
        drop(b);
        a.input(1, b"\n");
        until_has(&mut a, b"30 100");
        let mut c = attach(&s);
        let Some(Msg::Redraw { data, .. }) = c.next() else {
            panic!("no redraw first");
        };
        let mut screen = vt100::Parser::new(nz(24), nz(80), 0);
        screen.process(&data);
        assert!(screen.screen().contents().contains("30 100"));
        s.close("test");
    }

    #[test]
    fn input_applies_only_what_is_past_the_clients_offset() {
        let h = hub();
        let s = h
            .open(
                "a".into(),
                spawn(&["sh", "-c", "stty raw -echo; printf R; exec cat"], false),
            )
            .unwrap();
        let mut a = attach(&s);
        let mut t = term(SMALL);
        until_shows(&mut a, &mut t, "R");
        assert_eq!(a.input(0, b"abc"), 3);
        assert_eq!(a.input(1, b"bcdef"), 6);
        assert_eq!(a.input(0, b"abc"), 6);
        assert_eq!(a.input(10, b"zzz"), 6);
        assert_eq!(a.input_offset(), 6);
        assert_eq!(a.input(6, b"!"), 7);
        until_shows(&mut a, &mut t, "Rabcdef!");
        s.close("test");
    }

    #[test]
    fn each_clients_input_counts_from_its_own_start_and_all_of_it_reaches_the_command() {
        let h = hub();
        let s = h
            .open(
                "a".into(),
                spawn(&["sh", "-c", "stty raw -echo; printf R; exec cat"], false),
            )
            .unwrap();
        let (mut a, b) = (attach(&s), attach(&s));
        let mut t = term(SMALL);
        until_shows(&mut a, &mut t, "R");
        assert_eq!(a.input(0, b"ab"), 2);
        assert_eq!(b.input(0, b"cd"), 2);
        assert_eq!(a.input(1, b"b"), 2);
        assert_eq!(a.input_offset(), 2);
        until_shows(&mut a, &mut t, "Rabcd");
        s.close("test");
    }

    const TEN: Size = Size { rows: 10, cols: 40 };

    /// a pty session that prints 50 numbered lines and `END`, then waits for a line before printing 10 more
    fn numbered() -> Spawn {
        let sh = "stty -echo; seq 1 50; echo END; read g; seq 51 60; read h";
        let mut sp = spawn(&["sh", "-c", sh], false);
        sp.size = TEN;
        sp
    }

    /// the number a row of `seq` output starts with
    fn number(row: &str) -> u32 {
        let digits: String = row.chars().take_while(char::is_ascii_digit).collect();
        digits
            .parse()
            .unwrap_or_else(|_| panic!("no number in {row:?}"))
    }

    #[test]
    fn a_resize_redraws_every_client_at_once_without_waiting_for_output() {
        let h = hub();
        let s = h.open("a".into(), gated("printf hello; read h")).unwrap();
        let mut a = attach(&s);
        ready(&mut a);
        a.input(0, b"\n");
        until_has(&mut a, b"hello");
        a.resize(Size { rows: 10, cols: 40 });
        let m = a.next();
        assert!(
            matches!(&m, Some(Msg::Redraw { data, .. }) if data.starts_with(b"\x1b[m\x1b[H\x1b[2J")),
            "{m:?}"
        );
        s.close("test");
    }

    #[test]
    fn a_hidden_client_hears_of_output_once_and_is_drawn_whole_when_shown() {
        let h = hub();
        let s = h
            .open(
                "a".into(),
                gated("printf hello; read x; printf there; read y"),
            )
            .unwrap();
        let mut a = attach(&s);
        ready(&mut a);
        a.hide(true);
        a.input(0, b"\n");
        assert_eq!(a.next(), Some(Msg::Activity));
        a.input(1, b"\n");
        std::thread::sleep(std::time::Duration::from_millis(200));
        a.hide(false);
        let m = a.next();
        assert!(
            matches!(&m, Some(Msg::Redraw { data, .. })
                if data.starts_with(b"\x1b[m\x1b[H\x1b[2J") && data.windows(5).any(|w| w == b"there")),
            "word once, then the screen whole with what came meanwhile: {m:?}"
        );
        s.close("test");
    }

    #[test]
    fn scrolling_back_shows_older_lines_and_typing_returns_to_the_live_screen() {
        let h = hub();
        let s = h.open("a".into(), numbered()).unwrap();
        let mut c = s.attach(TEN, None, false).unwrap();
        let mut t = term(TEN);
        until_shows(&mut c, &mut t, "END");
        let live = rows(&t);
        let top = number(&live[0]);
        assert!(top > 1 && !live[0].contains('/'), "{live:?}");
        // Shift+PageUp: a page is the rows less two
        c.input(0, PAGE_UP);
        redraw(&mut c, &mut t);
        let back = rows(&t);
        assert!(back[0].contains(" 8/"), "{back:?}");
        assert_eq!(number(&back[0]), top - 8);
        for (i, row) in back.iter().enumerate().skip(1) {
            assert_eq!(number(row), top - 8 + i as u32, "{back:?}");
        }
        assert!(!t.screen().contents().contains("END"));
        assert!(t.screen().hide_cursor());
        c.input(PAGE_UP.len() as u64, b"x");
        redraw(&mut c, &mut t);
        assert_eq!(rows(&t), live);
        assert!(!t.screen().hide_cursor());
        s.close("test");
    }

    #[test]
    fn the_panes_jumps_bring_each_prompt_to_the_top_and_past_the_last_the_live_screen() {
        use crate::keyboard::{PROMPT_BACK, PROMPT_ON};
        let h = hub();
        // three prompts, as a shell marks them, each with twelve lines of output, then a fourth waiting
        let sh = "stty -echo; for p in 1 2 3; do printf '\\033]133;A\\007prompt%s\\033]133;B\\007 cmd\\n\\033]133;C\\007' $p; \
                  seq 1 12; printf '\\033]133;D;0\\007'; done; printf '\\033]133;A\\007promptEND\\033]133;B\\007'; read g";
        let mut sp = spawn(&["sh", "-c", sh], false);
        sp.size = TEN;
        let s = h.open("p".into(), sp).unwrap();
        let mut c = s.attach(TEN, None, false).unwrap();
        // one attached all along that has read nothing, so the screen has scrolled on since it was drawn
        let mut late = s.attach(TEN, None, false).unwrap();
        let mut t = term(TEN);
        until_shows(&mut c, &mut t, "promptEND");
        let mut late_t = term(TEN);
        assert!(jump(&mut late, &mut late_t, &mut 0, PROMPT_BACK).starts_with("prompt3 cmd"));
        let mut at = 0;
        fn jump(c: &mut Client, t: &mut vt100::Parser, at: &mut u64, key: &[u8]) -> String {
            *at = c.input(*at, key);
            redraw(c, t);
            rows(t)[0].clone()
        }
        assert!(jump(&mut c, &mut t, &mut at, PROMPT_BACK).starts_with("prompt3 cmd"));
        assert!(jump(&mut c, &mut t, &mut at, PROMPT_BACK).starts_with("prompt2 cmd"));
        assert!(jump(&mut c, &mut t, &mut at, PROMPT_BACK).starts_with("prompt1 cmd"));
        // none before the first: the view stays, so the next one on is the second
        at = c.input(at, PROMPT_BACK);
        assert!(jump(&mut c, &mut t, &mut at, PROMPT_ON).starts_with("prompt2 cmd"));
        jump(&mut c, &mut t, &mut at, PROMPT_ON);
        // after the third, the one waiting is on the live screen
        jump(&mut c, &mut t, &mut at, PROMPT_ON);
        assert!(t.screen().contents().contains("promptEND"));
        assert!(!t.screen().contents().contains('\u{1b}'));
        s.close("test");
    }

    #[test]
    fn a_scrolled_view_stays_on_its_lines_as_more_output_comes() {
        let h = hub();
        let s = h.open("a".into(), numbered()).unwrap();
        let mut c = s.attach(TEN, None, false).unwrap();
        let other = s.attach(TEN, None, false).unwrap();
        let mut t = term(TEN);
        until_shows(&mut c, &mut t, "END");
        c.input(0, PAGE_UP);
        redraw(&mut c, &mut t);
        let before = rows(&t);
        let top = number(&before[0]);
        assert!(before[0].contains(" 8/"), "{before:?}");
        other.input(0, b"\n");
        let _watchdog = watchdog(&c);
        while !rows(&t)[0].contains(" 18/") {
            let Some(m) = c.next() else {
                panic!("the stream ended: {before:?}");
            };
            t.process(data(&m));
        }
        let after = rows(&t);
        assert_eq!(number(&after[0]), top);
        assert_eq!(after[1..], before[1..]);
        s.close("test");
    }

    #[test]
    fn the_wheel_scrolls_when_the_program_has_not_asked_for_the_mouse() {
        let h = hub();
        let s = h.open("a".into(), numbered()).unwrap();
        let mut c = s.attach(TEN, None, false).unwrap();
        let mut t = term(TEN);
        until_shows(&mut c, &mut t, "END");
        let top = number(&rows(&t)[0]);
        c.mouse(b"\x1b[<64;1;1M");
        redraw(&mut c, &mut t);
        let back = rows(&t);
        assert!(back[0].contains(" 3/"), "{back:?}");
        assert_eq!(number(&back[0]), top - 3);
        c.mouse(b"\x1b[<65;1;1M");
        redraw(&mut c, &mut t);
        assert_eq!(number(&rows(&t)[0]), top);
        assert!(!rows(&t)[0].contains('/'));
        s.close("test");
    }

    #[test]
    fn the_mouse_goes_to_the_program_when_it_asked_for_it() {
        let h = hub();
        let sh = "stty raw -echo; printf '\\033[?1000h\\033[?1006h'; printf R; exec cat -v";
        let s = h.open("a".into(), spawn(&["sh", "-c", sh], false)).unwrap();
        let mut c = attach(&s);
        let mut t = term(SMALL);
        until_shows(&mut c, &mut t, "R");
        c.mouse(b"\x1b[<0;5;3M\x1b[<0;5;3m\x1b[<64;1;1M");
        until_shows(&mut c, &mut t, "R^[[<0;5;3M^[[<0;5;3m^[[<64;1;1M");
        assert!(!rows(&t)[0].contains('/'));
        s.close("test");
    }

    /// a pty session that asks its terminal `ask` (raw, no echo), reads `n` bytes of the answer and prints them as
    /// `got <answer>`, ESC as `^[`, then waits
    fn asking(ask: &str, n: usize) -> Spawn {
        let sh = format!(
            "stty raw -echo; printf '{ask}'; a=$(dd bs=1 count={n} 2>/dev/null | cat -v); printf \"got $a\"; read h"
        );
        spawn(&["sh", "-c", &sh], false)
    }

    #[test]
    fn the_cursor_position_the_program_asks_for_is_written_to_its_input() {
        let h = hub();
        let s = h.open("a".into(), asking("\\033[6n", 6)).unwrap();
        let mut c = attach(&s);
        let mut t = term(SMALL);
        until_shows(&mut c, &mut t, "got ^[[1;1R");
        s.close("test");
    }

    #[test]
    fn a_colour_the_program_asks_for_is_answered() {
        let h = hub();
        let s = h
            .open("a".into(), asking("\\033]11;?\\033\\\\", 25))
            .unwrap();
        let mut c = attach(&s);
        let mut t = term(SMALL);
        until_shows(&mut c, &mut t, "got ^[]11;rgb:0000/0000/0000^[\\");
        s.close("test");
    }

    #[test]
    fn a_title_the_program_sets_reaches_every_client_and_one_that_attaches_later() {
        let h = hub();
        let s = h
            .open("a".into(), gated("printf '\\033]2;my title\\007'; read h"))
            .unwrap();
        let (mut a, b) = (attach(&s), attach(&s));
        ready(&mut a);
        a.input(0, b"\n");
        until_has(&mut a, b"\x1b]2;my title\x1b\\");
        let mut b = b;
        until_has(&mut b, b"\x1b]2;my title\x1b\\");
        let mut late = attach(&s);
        let first = late.next().unwrap();
        assert_eq!(data(&first), b"\x1b]2;my title\x1b\\");
        s.close("test");
    }

    #[test]
    fn the_progress_the_program_shows_reaches_a_client_that_attaches_later_with_its_title() {
        let h = hub();
        let s = h
            .open(
                "a".into(),
                gated("printf '\\033]2;t\\007\\033]9;4;1;30\\007'; read h"),
            )
            .unwrap();
        let mut a = attach(&s);
        ready(&mut a);
        a.input(0, b"\n");
        until_has(&mut a, b"\x1b]9;4;1;30\x1b\\");
        let mut late = attach(&s);
        let first = late.next().unwrap();
        assert_eq!(data(&first), b"\x1b]2;t\x1b\\\x1b]9;4;1;30\x1b\\");
        s.close("test");
    }

    #[test]
    fn the_bell_the_programs_clipboard_copy_and_its_cursor_shape_reach_the_client() {
        let h = hub();
        let s = h
            .open(
                "a".into(),
                gated("printf '\\007\\033]52;c;aGk=\\007\\033[5 q'; read h"),
            )
            .unwrap();
        let mut c = attach(&s);
        ready(&mut c);
        c.input(0, b"\n");
        let mut seen = until_has(&mut c, b"\x1b[5 q");
        let all: Vec<u8> = seen.drain(..).flat_map(|m| data(&m).to_vec()).collect();
        let has = |needle: &[u8]| all.windows(needle.len()).any(|w| w == needle);
        assert!(has(b"\x07"), "{all:?}");
        assert!(has(b"\x1b]52;c;aGk=\x07"), "{all:?}");
        s.close("test");
    }

    #[test]
    fn a_synchronized_update_the_program_never_ends_is_drawn_when_its_time_is_up() {
        let h = hub();
        let s = h
            .open("a".into(), gated("printf '\\033[?2026hhalf'; read h"))
            .unwrap();
        let mut c = attach(&s);
        ready(&mut c);
        c.input(0, b"\n");
        until_has(&mut c, b"half");
        s.close("test");
    }

    #[test]
    fn a_double_click_copies_the_word_and_a_triple_click_the_line() {
        let h = hub();
        let s = h
            .open("a".into(), gated("printf 'foo bar baz'; read h"))
            .unwrap();
        let mut c = attach(&s);
        let mut t = term(SMALL);
        until_shows(&mut c, &mut t, "R");
        c.input(0, b"\n");
        until_shows(&mut c, &mut t, "foo bar baz");
        // "Rfoo bar baz": column 6 (1 from the left) is the b
        let click = b"\x1b[<0;6;1M\x1b[<0;6;1m";
        c.mouse(click);
        c.mouse(click);
        until_has(&mut c, &crate::draw::clipboard("bar"));
        c.mouse(click);
        until_has(&mut c, &crate::draw::clipboard("Rfoo bar baz\n"));
        s.close("test");
    }

    #[test]
    fn dragging_past_the_top_scrolls_that_clients_view() {
        let h = hub();
        let s = h.open("a".into(), numbered()).unwrap();
        let mut c = s.attach(TEN, None, false).unwrap();
        let mut t = term(TEN);
        until_shows(&mut c, &mut t, "END");
        assert!(!rows(&t)[0].contains('/'));
        c.mouse(b"\x1b[<0;3;5M\x1b[<32;3;1M");
        redraw(&mut c, &mut t);
        assert!(rows(&t)[0].contains(" 1/"), "{:?}", rows(&t));
        c.mouse(b"\x1b[<32;3;1M");
        let mut shown = rows(&t);
        while !shown[0].contains(" 2/") {
            redraw(&mut c, &mut t);
            shown = rows(&t);
        }
        c.mouse(b"\x1b[<0;3;1m");
        until_has(&mut c, b"\x1b]52;c;");
        s.close("test");
    }

    #[test]
    fn shift_page_up_is_the_clients_scroll_unless_the_program_has_the_mouse_or_the_screen() {
        let h = hub();
        let plain = "stty raw -echo; printf R; exec cat -v";
        let mouse = "stty raw -echo; printf '\\033[?1000hR'; exec cat -v";
        let alt = "stty raw -echo; printf '\\033[?1049hR'; exec cat -v";
        for (sh, ours) in [(plain, true), (mouse, false), (alt, false)] {
            let s = h
                .open(sh.len().to_string(), spawn(&["sh", "-c", sh], false))
                .unwrap();
            let mut c = attach(&s);
            let mut t = term(SMALL);
            until_shows(&mut c, &mut t, "R");
            let at = c.input(0, PAGE_UP);
            assert_eq!(at, PAGE_UP.len() as u64);
            c.input(at, b"z");
            until_shows(&mut c, &mut t, if ours { "Rz" } else { "R^[[5;2~z" });
            s.close("test");
        }
    }

    #[test]
    fn a_page_key_cut_in_two_is_still_one_key() {
        let mut held = Vec::new();
        assert_eq!(
            keys(&mut held, b"a\x1b[5", true, true),
            (b"a".to_vec(), vec![])
        );
        assert_eq!(
            keys(&mut held, b";2~b\x1b[6;2~", true, true),
            (b"b".to_vec(), vec![Nav::Page(true), Nav::Page(false)])
        );
        assert!(held.is_empty());
        // a lone ESC or ESC [ is a key of its own, at once
        assert_eq!(
            keys(&mut held, b"\x1b[", true, true),
            (b"\x1b[".to_vec(), vec![])
        );
        // held bytes go on to the program once the keys are not ours
        keys(&mut held, b"\x1b[5", true, true);
        assert_eq!(
            keys(&mut held, b"x", false, true),
            (b"\x1b[5x".to_vec(), vec![])
        );
        assert_eq!(keys(&mut held, b"\x1b[5;2~", false, true).0, b"\x1b[5;2~");
    }

    #[test]
    fn the_panes_prompt_jumps_are_delishs_whatever_the_program_asked_and_cut_in_two_still_one() {
        use crate::keyboard::{PROMPT_BACK, PROMPT_ON};
        let mut held = Vec::new();
        for ours in [true, false] {
            let mut typed = b"a".to_vec();
            typed.extend(PROMPT_BACK);
            typed.push(b'b');
            typed.extend(PROMPT_ON);
            assert_eq!(
                keys(&mut held, &typed, ours, true),
                (b"ab".to_vec(), vec![Nav::Prompt(true), Nav::Prompt(false)])
            );
        }
        let (start, end) = PROMPT_BACK.split_at(6);
        assert_eq!(keys(&mut held, start, false, true), (vec![], vec![]));
        assert_eq!(
            keys(&mut held, end, false, true),
            (vec![], vec![Nav::Prompt(true)])
        );
        // an APC that is not delish's goes to the program as it came
        assert_eq!(
            keys(&mut held, b"\x1b_other\x1b\\", true, true).0,
            b"\x1b_other\x1b\\"
        );
    }

    #[test]
    fn the_program_is_told_the_theme_of_the_client_that_last_said_or_typed_once_it_changes() {
        let h = hub();
        let sh = "stty raw -echo; printf '\\033[?2031hR'; exec cat -v";
        let s = h.open("a".into(), spawn(&["sh", "-c", sh], false)).unwrap();
        let (mut a, b) = (attach(&s), attach(&s));
        let mut t = term(SMALL);
        until_shows(&mut a, &mut t, "R");
        a.input(0, b"\x1b[?997;1n");
        b.input(0, b"\x1b[?997;2n");
        a.input(9, b"x");
        b.input(9, b"\x1b[?997;2");
        b.input(17, b"n");
        until_shows(&mut a, &mut t, "R^[[?997;1n^[[?997;2n^[[?997;1nx^[[?997;2n");
        s.close("test");
    }

    #[test]
    fn a_theme_report_cut_in_two_is_still_one_and_never_reaches_the_program_as_keys() {
        let mut held = Vec::new();
        assert_eq!(
            keys(&mut held, b"a\x1b[?99", false, true),
            (b"a".to_vec(), vec![])
        );
        assert_eq!(
            keys(&mut held, b"7;2nb", false, true),
            (b"b".to_vec(), vec![Nav::Theme(false)])
        );
        assert_eq!(
            keys(&mut held, b"\x1b[?997;1n", true, true),
            (vec![], vec![Nav::Theme(true)])
        );
        assert_eq!(
            keys(&mut held, b"\x1b[?", true, true),
            (b"\x1b[?".to_vec(), vec![]),
            "the start of any of the terminal's answers goes on at once"
        );
        assert_eq!(
            keys(&mut held, b"\x1b[?997;1n\x1b[?9", false, false),
            (b"\x1b[?997;1n\x1b[?9".to_vec(), vec![]),
            "a session on pipes gets its input byte for byte"
        );
    }

    #[test]
    fn only_typing_brings_the_view_back_not_the_terminal_reporting_its_focus() {
        assert!(typing(b"x"));
        assert!(typing(b"\x1b[Ix"));
        assert!(!typing(b""));
        assert!(!typing(b"\x1b[I\x1b[O"));
    }

    #[test]
    fn a_pty_session_has_delishs_own_terminal_and_a_pipes_session_the_clients() {
        let h = hub();
        let env = vec![
            ("TERM".to_string(), "xterm-ghostty".to_string()),
            ("COLORTERM".to_string(), "24bit".to_string()),
        ];
        let mut tty = gated("echo $TERM $COLORTERM; read h");
        tty.env = env.clone();
        let s = h.open("a".into(), tty).unwrap();
        let mut c = attach(&s);
        ready(&mut c);
        c.input(0, b"\n");
        let mut t = term(SMALL);
        until_shows(&mut c, &mut t, "xterm-256color truecolor");
        s.close("test");
        let mut p = pipes("echo $TERM $COLORTERM");
        p.env = env;
        let s = h.open("b".into(), p).unwrap();
        let g = got(&drain(&mut attach(&s)));
        assert_eq!(g.bytes, b"xterm-ghostty 24bit\n");
    }

    #[test]
    fn eof_ends_a_pipes_commands_stdin() {
        let h = hub();
        let s = h.open("a".into(), spawn(&["cat"], true)).unwrap();
        let mut c = attach(&s);
        c.input(0, b"hi");
        c.eof();
        let g = got(&drain(&mut c));
        assert_eq!(g.bytes, b"hi");
        assert_eq!(g.exit, Some(0));
    }

    #[test]
    fn a_session_whose_command_ends_with_no_client_leaves_at_once() {
        let h = hub();
        let s = h.open("a".into(), spawn(&["true"], false)).unwrap();
        until("it to leave", || h.by_name("a").is_none());
        assert!(h.by_sid(&s.sid()).is_none());
        assert!(h.entries().is_empty());
    }

    #[test]
    fn a_session_whose_command_ends_stays_until_its_clients_have_the_exit() {
        let h = hub();
        let s = h.open("a".into(), gated("exit 5")).unwrap();
        let (mut a, mut b) = (attach(&s), attach(&s));
        ready(&mut a);
        ready(&mut b);
        a.input(0, b"\n");
        assert!(matches!(drain(&mut a).last(), Some(Msg::Exit { code: 5 })));
        assert!(h.by_name("a").is_some());
        assert!(matches!(drain(&mut b).last(), Some(Msg::Exit { code: 5 })));
        assert!(h.by_name("a").is_none());
    }

    #[cfg(unix)]
    #[test]
    fn a_sessions_cwd_is_where_its_program_is_now_and_the_home_when_a_client_elsewhere_started_it()
    {
        let h = hub();
        let dir = std::env::temp_dir().canonicalize().unwrap();
        let dir = dir.to_string_lossy().into_owned();
        let moves = format!("cd '{dir}' && exec sleep 30");
        h.open("pty".into(), spawn(&["sh", "-c", &moves], false))
            .unwrap();
        h.open("pipes".into(), pipes(&moves)).unwrap();
        until(
            "both sessions say the directory their program moved to",
            || h.entries().iter().all(|e| e.cwd == dir),
        );
        let elsewhere = Spawn {
            cwd: String::new(),
            ..spawn(&["sleep", "30"], true)
        };
        let s = h.open("elsewhere".into(), elsewhere).unwrap();
        let home = crate::sock::home().canonicalize().unwrap();
        let cwd = h
            .entries()
            .into_iter()
            .find(|e| e.sid == s.sid())
            .unwrap()
            .cwd;
        assert_eq!(std::path::Path::new(&cwd).canonicalize().unwrap(), home);
    }

    #[test]
    fn close_if_detached_keeps_a_session_with_a_client_or_on_pipes_and_closes_the_rest() {
        let h = hub();
        let attached = h.open("attached".into(), pipes_or_sleep(false)).unwrap();
        let _client = attach(&attached);
        let alone = h.open("alone".into(), pipes_or_sleep(false)).unwrap();
        let piped = h.open("piped".into(), pipes_or_sleep(true)).unwrap();
        assert!(!attached.close_if_detached("t"));
        assert!(!piped.close_if_detached("t"));
        assert!(alone.close_if_detached("t"));
        assert!(!alone.close_if_detached("t"), "closed already");
        let names: Vec<String> = h.entries().into_iter().map(|e| e.name).collect();
        assert_eq!(names, ["attached", "piped"]);
    }

    #[test]
    fn a_session_is_said_to_start_where_it_was_asked_to_and_else_in_the_home() {
        let home = crate::sock::home().to_string_lossy().into_owned();
        assert_eq!(start_dir("/"), "/");
        assert_eq!(start_dir(""), home, "a client elsewhere sends no cwd");
        assert_eq!(start_dir("/no/such/dir/here"), home);
    }

    #[test]
    fn entries_say_what_each_session_runs_and_who_is_attached() {
        let h = hub();
        let before = now();
        let s = h.open("a".into(), pipes_or_sleep(true)).unwrap();
        let e = h.entries();
        assert_eq!(e.len(), 1);
        assert_eq!(e[0].sid, s.sid());
        assert_eq!(e[0].name, "a");
        assert_eq!(e[0].host, ME);
        assert_eq!(e[0].command, "sleep 30");
        assert_eq!(e[0].cwd, "/");
        assert!(e[0].started >= before && e[0].started <= now());
        assert_eq!((e[0].clients, e[0].pipes), (0, true));
        let c = attach(&s);
        assert_eq!(h.entries()[0].clients, 1);
        drop(c);
        assert_eq!(h.entries()[0].clients, 0);
        s.close("test");
        assert!(h.entries().is_empty());
    }

    #[test]
    fn a_login_session_lists_the_login_shells_command() {
        let h = hub();
        let mut sp = spawn(&["true"], false);
        sp.login = true;
        let want = shell::login(Some("true"), false).unwrap().argv.join(" ");
        let s = h.open("a".into(), sp).unwrap();
        assert_eq!(s.entry().command, want);
    }

    #[test]
    fn a_rename_reaches_every_attached_client() {
        let h = hub();
        let s = h.open("a".into(), pipes_or_sleep(false)).unwrap();
        let (mut a, mut b) = (attach(&s), attach(&s));
        assert!(h.rename(&s.sid(), "b".into()));
        for c in [&mut a, &mut b] {
            let _watchdog = watchdog(c);
            let mut seen = Vec::new();
            while let Some(m) = c.next() {
                seen.push(m);
                if seen.last() == Some(&Msg::Renamed { name: "b".into() }) {
                    break;
                }
            }
            assert_eq!(seen.last(), Some(&Msg::Renamed { name: "b".into() }));
        }
        assert_eq!(s.name(), "b");
        assert!(h.by_name("a").is_none());
        assert!(h.by_name("b").is_some());
        s.close("test");
    }

    #[test]
    fn a_rename_to_a_name_in_use_changes_nothing() {
        let h = hub();
        let a = h.open("a".into(), pipes_or_sleep(false)).unwrap();
        let b = h.open("b".into(), pipes_or_sleep(false)).unwrap();
        assert!(!h.rename(&a.sid(), "b".into()));
        assert_eq!(a.name(), "a");
        a.close("test");
        b.close("test");
    }

    #[test]
    fn a_name_in_use_cannot_be_opened_again() {
        let h = hub();
        let s = h.open("a".into(), pipes_or_sleep(false)).unwrap();
        assert_eq!(
            h.open("a".into(), pipes_or_sleep(false)).err().unwrap(),
            "a is already open here"
        );
        s.close("test");
        assert!(h.open("a".into(), pipes_or_sleep(false)).is_ok_and(|s| {
            s.close("test");
            true
        }));
    }

    #[test]
    fn a_command_that_cannot_start_is_an_error_and_leaves_no_session() {
        let h = hub();
        let e = h
            .open("a".into(), spawn(&["/no/such/program"], false))
            .err()
            .unwrap();
        assert!(e.contains("could not run"), "{e}");
        assert!(h.entries().is_empty());
        assert!(h.open("a".into(), spawn(&[], false)).is_err());
    }

    #[test]
    fn sids_are_sixteen_bytes_no_two_sessions_share() {
        let sids: std::collections::HashSet<Sid> = (0..1000).map(|_| new_sid()).collect();
        assert_eq!(sids.len(), 1000);
    }

    #[test]
    fn close_tells_every_client_and_hangs_up_the_command() {
        let h = hub();
        let s = h.open("a".into(), pipes_or_sleep(false)).unwrap();
        let (mut a, mut b) = (attach(&s), attach(&s));
        s.close("metal");
        for c in [&mut a, &mut b] {
            let msgs = drain(c);
            assert_eq!(msgs.last(), Some(&Msg::Closed { by: "metal".into() }));
        }
        assert!(h.by_name("a").is_none());
        until("the hangup", || s.session.get().unwrap().has_ended());
        assert!(s.attach(SMALL, None, false).is_err());
    }

    #[test]
    fn detach_all_tells_every_client_and_the_command_goes_on() {
        let h = hub();
        let s = h.open("a".into(), pipes_or_sleep(false)).unwrap();
        let (mut a, mut b) = (attach(&s), attach(&s));
        s.detach_all("the owner said so");
        for c in [&mut a, &mut b] {
            let msgs = drain(c);
            assert_eq!(
                msgs.last(),
                Some(&Msg::Detached {
                    why: "the owner said so".into()
                })
            );
        }
        assert!(h.by_name("a").is_some());
        assert_eq!(s.entry().clients, 0);
        assert!(!s.session.get().unwrap().has_ended());
        s.close("test");
    }

    #[test]
    fn a_woken_client_stops_waiting() {
        let h = hub();
        let s = h.open("a".into(), pipes_or_sleep(false)).unwrap();
        let mut c = attach(&s);
        assert!(matches!(c.next(), Some(Msg::Redraw { .. })));
        let w = c.waker();
        let t = std::thread::spawn(move || (c.next(), c.next()));
        std::thread::sleep(Duration::from_millis(50));
        w.wake();
        assert_eq!(t.join().unwrap(), (None, None));
        s.close("test");
    }

    #[test]
    fn on_change_fires_when_a_session_opens_changes_or_ends() {
        let h = hub();
        let count = Arc::new(AtomicUsize::new(0));
        let c = count.clone();
        h.on_change(Box::new(move || {
            c.fetch_add(1, Ordering::SeqCst);
        }));
        let seen = |at_least: usize| count.load(Ordering::SeqCst) >= at_least;
        let s = h.open("a".into(), pipes_or_sleep(false)).unwrap();
        assert!(seen(1));
        let client = attach(&s);
        assert!(seen(2));
        h.rename(&s.sid(), "b".into());
        assert!(seen(3));
        drop(client);
        assert!(seen(4));
        s.close("test");
        assert!(seen(5));
        let n = count.load(Ordering::SeqCst);
        h.open("c".into(), spawn(&["true"], false)).unwrap();
        until("the end", || count.load(Ordering::SeqCst) >= n + 2);
    }
}

#[cfg(all(test, windows))]
mod windows_tests {
    use super::*;

    /// closes the session when the test ends, passed or failed
    struct Closing(Arc<Shared>);

    impl Drop for Closing {
        fn drop(&mut self) {
            self.0.close("the test");
        }
    }

    #[test]
    fn a_sessions_cwd_on_windows_is_the_one_its_shell_last_told() {
        let h = Hub::new([7; 32]);
        let told =
            r#"[Console]::Write([char]27 + ']9;9;"C:\Windows"' + [char]27 + '\'); Start-Sleep 30"#;
        let s = h
            .open(
                "told".into(),
                Spawn {
                    size: Size { rows: 24, cols: 80 },
                    login: false,
                    stdin_tty: true,
                    stdout_tty: true,
                    stderr_tty: true,
                    cwd: String::new(),
                    argv: ["powershell.exe", "-NoProfile", "-Command", told]
                        .map(String::from)
                        .to_vec(),
                    env: Vec::new(),
                },
            )
            .unwrap();
        let _closing = Closing(s);
        let end = Instant::now() + Duration::from_secs(20);
        loop {
            let cwd = h.entries()[0].cwd.clone();
            if cwd == r"C:\Windows" {
                break;
            }
            assert!(Instant::now() < end, "the cwd is still {cwd:?}");
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}
