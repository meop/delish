//! `delishd`: started inside the desktop session, it serves sessions — a command on a pty of its own, with the
//! session's env, display and token — to clients on this machine, over its socket, and on every other host in the
//! graph, over [`crate::net`]. It holds the directory of every host's sessions, announces its own, and answers for the
//! clients of this machine wherever their sessions are, passing their streams on to the session's host.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::io::{self, Read, Write};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use iroh::{PublicKey, SecretKey, Signature};
use serde::{Deserialize, Serialize};

use crate::directory::{Announcement, Directory, Effect, Event};
use crate::hub::{Hub, Shared};
use crate::keys;
use crate::layouts::{Known, Layouts};
use crate::msg::{self, Entry, Key, Msg, Resume, Size, Spawn};
use crate::net::{Net, Policy, Stream};
use crate::sock;

/// how long a name is claimed before a session takes it, for a host that has it to object
const CLAIM_WAIT: Duration = Duration::from_millis(300);
/// how many dishes an open chooses before it gives up, when other hosts keep claiming the same ones
const DISH_TRIES: u32 = 4;
/// how long another host has to answer a request
const ANSWER_WITHIN: Duration = Duration::from_secs(15);
const ANNOUNCE_EVERY: Duration = Duration::from_secs(30);
/// how often the hosts reached directly are looked at, to announce a change in them
const NEIGHBORS_EVERY: Duration = Duration::from_secs(2);
/// a host not heard from for this long is taken for gone
const FORGET_AFTER: Duration = Duration::from_secs(95);

/// the links as the log shows them, by host: `metal dialed [192.168.0.86:7397*, route]`, the path carrying the data
/// starred
fn format_links(links: Vec<(String, crate::net::Link)>) -> BTreeMap<String, String> {
    links
        .into_iter()
        .map(|(name, l)| {
            let paths: Vec<String> = l
                .paths
                .iter()
                .map(|(to, on)| format!("{to}{}", if *on { "*" } else { "" }))
                .collect();
            let how = if l.dialed { "dialed" } else { "accepted" };
            (name, format!("{how} [{}]", paths.join(", ")))
        })
        .collect()
}

/// the links that changed, for the log: each host whose link came, went or changed its path, and nothing more
fn links_changed(
    before: &BTreeMap<String, String>,
    now: &BTreeMap<String, String>,
) -> Option<String> {
    let mut hosts: Vec<&String> = before.keys().chain(now.keys()).collect();
    hosts.sort();
    hosts.dedup();
    let changed: Vec<String> = hosts
        .into_iter()
        .filter(|h| before.get(*h) != now.get(*h))
        .map(|h| match now.get(h) {
            Some(link) => format!("{h} {link}"),
            None => format!("{h} gone"),
        })
        .collect();
    (!changed.is_empty()).then(|| changed.join(", "))
}

/// a session's command as the log shows it: its program, as [`crate::session::program`] says, run by the login shell
/// or not; on pipes or a terminal
fn command(spawn: &Spawn) -> String {
    let shown = match (spawn.login, spawn.argv.as_slice()) {
        (true, []) => "a login shell".to_string(),
        (true, [c, ..]) => {
            let first = c.split_whitespace().next().unwrap_or_default().to_string();
            format!(
                "a login shell running {}",
                crate::session::program(&[first])
            )
        }
        (false, argv) => crate::session::program(argv),
    };
    let on = if spawn.pipes() { "pipes" } else { "a pty" };
    format!("{shown}, on {on}")
}

/// a request that acts, as the log says it was asked for; none for one that only reads
fn summary(m: &Msg) -> Option<String> {
    let at = |host: &Option<String>| host.as_ref().map(|h| format!("@{h}")).unwrap_or_default();
    Some(match m {
        Msg::Open {
            name, host, spawn, ..
        } => format!(
            "open {}{}: {}",
            name.as_deref().unwrap_or("a session"),
            at(host),
            command(spawn)
        ),
        Msg::Attach {
            name,
            host,
            create,
            exclusive,
            resume,
            ..
        } => format!(
            "{} {name}{}{}{}",
            if resume.is_some() { "resume" } else { "attach" },
            at(host),
            if *exclusive { ", alone" } else { "" },
            match create {
                Some((on, spawn)) => format!(", else open it{}: {}", at(on), command(spawn)),
                None => String::new(),
            }
        ),
        Msg::Close { names } => format!("close {}", names.join(", ")),
        Msg::Detach { names } => format!("have every client leave {}", names.join(", ")),
        Msg::Rename { name, host, to } => format!("rename {name}{} to {to}", at(host)),
        Msg::LayoutNew { name, host, root } => format!(
            "new layout {}{}{}",
            name.as_deref().unwrap_or("named for it"),
            at(host),
            if root.is_some() { ", forked" } else { "" }
        ),
        Msg::LayoutClose { name, host } => format!("close layout {name}{}", at(host)),
        Msg::LayoutRename { name, host, to } => format!("rename layout {name}{} to {to}", at(host)),
        Msg::CloseEvery { hosts, detached } => format!(
            "close every {}session{}",
            if *detached { "detached " } else { "" },
            if hosts.is_empty() {
                String::new()
            } else {
                format!(" on {}", hosts.join(", "))
            }
        ),
        _ => return None,
    })
}

/// whether this process is a server, which keeps the log: tests that start pieces of one in-process write nothing to
/// the user's
static LOGGING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn log(msg: &str) {
    if LOGGING.load(std::sync::atomic::Ordering::Relaxed) {
        log_to(&sock::dir().join("delishd.log"), msg);
    }
}

/// a line on the log, whole: one write, and one thread at a time between the rotation and it. What a client named
/// is in it, so its control characters are dropped: no line is two, and none is written by a name
pub fn log_to(path: &std::path::Path, msg: &str) {
    line_to(path, unix_secs(), msg)
}

/// a line on this host's log at another time than now, as an event another host logged then
fn log_at(at: u64, msg: &str) {
    if LOGGING.load(std::sync::atomic::Ordering::Relaxed) {
        line_to(&sock::dir().join("delishd.log"), at, msg);
    }
}

fn line_to(path: &std::path::Path, at: u64, msg: &str) {
    static ONE: Mutex<()> = Mutex::new(());
    let msg: String = msg.chars().filter(|c| !c.is_control()).collect();
    let line = format!("{at} {msg}\n");
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    rotate(path, LOG_LIMIT);
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = f.write_all(line.as_bytes());
    }
}

const LOG_LIMIT: u64 = 1 << 20;

/// how many of its last layout events a host's announcements carry
const EVENTS_KEPT: usize = 32;

/// a log's lines, its rotated part's first; a byte that is no UTF-8 costs its line, never the file
pub fn log_lines(path: &std::path::Path) -> Vec<String> {
    let mut bytes = std::fs::read(path.with_extension("log.1")).unwrap_or_default();
    bytes.extend(std::fs::read(path).unwrap_or_default());
    String::from_utf8_lossy(&bytes)
        .lines()
        .filter(|l| !l.is_empty())
        .map(str::to_string)
        .collect()
}

fn rotate(path: &std::path::Path, limit: u64) {
    if std::fs::metadata(path).is_ok_and(|m| m.len() > limit) {
        let _ = std::fs::rename(path, path.with_extension("log.1"));
    }
}

fn unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn unix_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// an announcement as it travels: its bytes, and its origin's signature over them, so a hop cannot forge another's
#[derive(Serialize, Deserialize)]
struct Signed {
    body: Vec<u8>,
    sig: Vec<u8>,
}

/// who a request came from: a client on this machine, or another host's `delishd` (for a client of its own)
#[derive(Clone, Copy)]
enum Who {
    Local,
    Remote(Key),
}

pub struct Server {
    me: Key,
    name: String,
    secret: SecretKey,
    hub: Arc<Hub>,
    dir: Mutex<Directory>,
    layouts: Layouts,
    /// the latest signed announcement from each host, this one's included, with its seq
    signed: Mutex<HashMap<Key, (u64, Vec<u8>)>>,
    /// claims of this host's that another host won
    lost: Mutex<HashSet<msg::Sid>>,
    net: OnceLock<Arc<Net>>,
    wake: (Mutex<bool>, Condvar),
    known: Mutex<(Instant, HashSet<Key>)>,
    routes_shown: Mutex<String>,
    links_shown: Mutex<BTreeMap<String, String>>,
    announcing: Mutex<()>,
    /// this host's last layout events, numbered, which its announcements carry to every host
    events: Mutex<(u64, VecDeque<Event>)>,
    /// the run and number of the last event logged from each other host
    heard: Mutex<HashMap<Key, (u64, u64)>>,
    /// this run of `delishd`, told apart from the others by when it started
    run: u64,
}

pub fn serve() -> io::Result<()> {
    LOGGING.store(true, std::sync::atomic::Ordering::Relaxed);
    session_check()?;
    let secret = keys::mine()?;
    let me = *secret.public().as_bytes();
    let hub = Hub::new(me);
    let name = keys::name().unwrap_or_else(this_name);
    let server = Arc::new(Server {
        me,
        layouts: Layouts::new(me, name.clone()),
        name,
        secret: secret.clone(),
        hub: hub.clone(),
        dir: Mutex::new(Directory::new(me).starting_at(unix_millis())),
        signed: Mutex::default(),
        lost: Mutex::default(),
        net: OnceLock::new(),
        wake: (Mutex::new(false), Condvar::new()),
        known: Mutex::new((Instant::now() - Duration::from_secs(60), HashSet::new())),
        routes_shown: Mutex::default(),
        links_shown: Mutex::default(),
        announcing: Mutex::default(),
        events: Mutex::default(),
        heard: Mutex::default(),
        run: unix_millis(),
    });
    let _ = SELF.set(server.clone());
    #[cfg(unix)]
    stop_on_signal(server.clone())?;
    let listener = sock::listen()?;
    log(&format!(
        "listening on {} (pid {}) as {}",
        sock::path().display(),
        std::process::id(),
        keys::show(&me)
    ));
    // logs whether sessions get scopes of their own
    #[cfg(target_os = "linux")]
    crate::pty::scopes();
    {
        let s = server.clone();
        hub.on_change(Box::new(move || s.announce_soon()));
    }
    match Net::start(secret, keys::listen(), keys::mdns(), server.clone()) {
        Ok(net) => {
            log(&format!("listening on {:?} for other hosts", net.bound()));
            let _ = server.net.set(net);
        }
        Err(e) => log(&format!(
            "cannot listen for other hosts, so this machine serves only itself: {e}"
        )),
    }
    {
        let s = server.clone();
        thread::spawn(move || s.announcer());
    }
    thread::spawn(crate::upgrade::watch);
    for conn in listener.incoming() {
        match conn {
            Ok(stream) => {
                let s = server.clone();
                thread::spawn(move || {
                    let w = match stream.try_clone() {
                        Ok(w) => w,
                        Err(e) => return log(&format!("connection: {e}")),
                    };
                    let pid = crate::peer::pid(&stream);
                    if let Err(e) = s.request(Who::Local, pid, stream, w) {
                        log(&format!("connection: {e}"));
                    }
                });
            }
            Err(e) => log(&format!("accept: {e}")),
        }
    }
    Ok(())
}

/// this machine's name for the others: its host name, as far as the first dot
fn this_name() -> String {
    let raw = {
        #[cfg(unix)]
        {
            let mut buf = [0u8; 256];
            let r = unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len()) };
            if r == 0 {
                let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
                String::from_utf8_lossy(&buf[..end]).into_owned()
            } else {
                String::new()
            }
        }
        #[cfg(windows)]
        {
            std::env::var("COMPUTERNAME").unwrap_or_default()
        }
    };
    let short = raw.split('.').next().unwrap_or("").to_lowercase();
    if short.is_empty() {
        "this machine".into()
    } else {
        short
    }
}

impl Server {
    fn net(&self) -> io::Result<&Arc<Net>> {
        self.net.get().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotConnected,
                "this delishd is not listening for other hosts",
            )
        })
    }

    /// a host's name: as `hosts` names it, this machine's own, or the start of its key
    fn name_of(&self, key: &Key) -> String {
        if *key == self.me {
            return self.name.clone();
        }
        if let Some(p) = keys::hosts().into_iter().find(|p| p.key == *key) {
            return p.name;
        }
        keys::show(key).chars().take(10).collect()
    }

    /// a host as a client names it: `.`, this machine's name, a host's name, or a host's key
    fn host_key(&self, host: Option<&str>) -> Result<Key, String> {
        match host {
            None | Some(".") => Ok(self.me),
            Some(h) if h == self.name => Ok(self.me),
            Some(h) => keys::hosts()
                .into_iter()
                .find(|x| x.name == h)
                .map(|x| x.key)
                .or_else(|| keys::parse(h))
                .ok_or_else(|| format!("no host named {h} (delish host lists them)")),
        }
    }

    /// whether a request is from a client here or a host: the gate lets only hosts connect, and a host taken out of
    /// `hosts` since is no host of a connection still up
    fn trusted(&self, who: Who) -> bool {
        match who {
            Who::Local => true,
            Who::Remote(k) => keys::hosts().iter().any(|p| p.key == k),
        }
    }

    fn by(&self, who: Who) -> String {
        match who {
            Who::Local => self.name.clone(),
            Who::Remote(k) => self.name_of(&k),
        }
    }

    /// one request, from a client here or another host's `delishd`, and for a session, its stream to the end
    fn request<R: Read + Send + 'static, W: Write + Send + 'static>(
        self: &Arc<Self>,
        who: Who,
        pid: Option<u32>,
        mut r: R,
        mut w: W,
    ) -> io::Result<()> {
        msg::write(&mut w, &Msg::hello())?;
        let Some(first) = msg::read(&mut r)? else {
            return Ok(());
        };
        // who asked, for an action: the process here, or the host it came from. what only reads is not logged
        let asked = summary(&first);
        // a join is retried every few seconds while its owner is out of reach, so its owner alone logs it, once in
        let named = asked.is_some() || matches!(first, Msg::LayoutJoin { .. });
        let from = match (named, who) {
            (false, _) => String::new(),
            (true, Who::Local) => crate::peer::describe(pid),
            (true, Who::Remote(k)) => self.name_of(&k),
        };
        if let Some(asked) = &asked {
            log(&format!("{from} asks: {asked}"));
        }
        let refuse = |w: &mut W, why: String| msg::write(w, &Msg::Error(why));
        match first {
            Msg::Open { .. }
            | Msg::Attach { .. }
            | Msg::Close { .. }
            | Msg::Detach { .. }
            | Msg::Rename { .. }
            | Msg::CloseEvery { .. }
            | Msg::LayoutJoin { .. }
            | Msg::LayoutNew { .. }
            | Msg::LayoutClose { .. }
            | Msg::LayoutRename { .. }
                if !self.trusted(who) =>
            {
                refuse(
                    &mut w,
                    format!("{} is not one of {}'s hosts", self.by(who), self.name),
                )
            }
            Msg::Open {
                name,
                host,
                spawn,
                client,
            } => {
                let target = match who {
                    Who::Local => match self.host_key(host.as_deref()) {
                        Ok(k) => k,
                        Err(e) => return refuse(&mut w, e),
                    },
                    Who::Remote(_) => self.me,
                };
                if target != self.me {
                    return self.pass_on(
                        target,
                        Msg::Open {
                            name,
                            host: None,
                            spawn,
                            client,
                        },
                        false,
                        r,
                        w,
                    );
                }
                match self.open_here(name, spawn.clone()) {
                    Ok(shared) => {
                        self.attached(who, &from, shared, client, spawn.size, None, false, r, w)
                    }
                    Err(e) => refuse(&mut w, e),
                }
            }
            Msg::Attach {
                name,
                host,
                size,
                create,
                exclusive,
                resume,
                client,
                sid,
            } => {
                if let Some((sid, key)) = sid {
                    if let Who::Local = who
                        && key != self.me
                    {
                        let m = Msg::Attach {
                            name,
                            host: None,
                            size,
                            create: None,
                            exclusive,
                            resume: None,
                            client,
                            sid: Some((sid, key)),
                        };
                        return self.pass_on(key, m, false, r, w);
                    }
                    return match self.hub.by_sid(&sid) {
                        Some(shared) => {
                            self.attached(who, &from, shared, client, size, None, exclusive, r, w)
                        }
                        None => refuse(&mut w, format!("{name} is no longer on {}", self.name)),
                    };
                }
                if let (Who::Local, Some(back)) = (who, resume)
                    && back.host != self.me
                {
                    let m = Msg::Attach {
                        name,
                        host: None,
                        size,
                        create: None,
                        exclusive,
                        resume,
                        client,
                        sid: None,
                    };
                    return self.pass_on(back.host, m, true, r, w);
                }
                if let (Who::Local, None) = (who, resume) {
                    match self.find(&name, host.as_deref(), None) {
                        Ok(Some(e)) if e.host != self.me => {
                            let m = Msg::Attach {
                                name,
                                host: None,
                                size,
                                create: None,
                                exclusive,
                                resume,
                                client,
                                sid: None,
                            };
                            return self.pass_on(e.host, m, false, r, w);
                        }
                        Ok(Some(_)) => {}
                        Ok(None) => match create {
                            // a host out of reach may have the name: a second session is opened only where asked
                            Some(_) if host.is_none() && !self.unreachable().is_empty() => {
                                let out: Vec<String> =
                                    self.unreachable().into_iter().map(|(n, _)| n).collect();
                                return refuse(
                                    &mut w,
                                    format!(
                                        "no host reached has {name}, and {} cannot be reached: join {name}@. opens it here",
                                        out.join(", ")
                                    ),
                                );
                            }
                            Some((on, spawn)) => {
                                let target = match self.host_key(on.as_deref()) {
                                    Ok(k) => k,
                                    Err(e) => return refuse(&mut w, e),
                                };
                                if target != self.me {
                                    let m = Msg::Open {
                                        name: Some(name),
                                        host: None,
                                        spawn,
                                        client,
                                    };
                                    return self.pass_on(target, m, false, r, w);
                                }
                                return match self.open_here(Some(name), spawn.clone()) {
                                    Ok(shared) => self.attached(
                                        who, &from, shared, client, spawn.size, None, false, r, w,
                                    ),
                                    Err(e) => refuse(&mut w, e),
                                };
                            }
                            None => {
                                return refuse(
                                    &mut w,
                                    format!("no session is named {name} (delish list shows them)"),
                                );
                            }
                        },
                        Err(e) => return refuse(&mut w, e),
                    }
                }
                let shared = match resume {
                    Some(r) => self.hub.by_sid(&r.sid),
                    None => self.hub.by_name(&name),
                };
                match (shared, create) {
                    (Some(shared), _) => self.attached(
                        who,
                        &from,
                        shared,
                        client,
                        size,
                        resume.map(|r| r.output),
                        exclusive,
                        r,
                        w,
                    ),
                    (None, Some((_, spawn))) if resume.is_none() => {
                        match self.open_here(Some(name), spawn.clone()) {
                            Ok(shared) => self.attached(
                                who, &from, shared, client, spawn.size, None, false, r, w,
                            ),
                            Err(e) => refuse(&mut w, e),
                        }
                    }
                    (None, _) => refuse(
                        &mut w,
                        format!("no session is named {name} on {}", self.name),
                    ),
                }
            }
            Msg::List => {
                // this host's own sessions as they are now, so a cwd moved since the last announcement shows
                // one look at the directory, so a host heard is listed with its layouts
                let (mut entries, layouts, heard) = {
                    let dir = self.dir.lock().unwrap();
                    (dir.entries(), dir.layouts(), dir.heard())
                };
                let layouts = self.with_own_layouts(layouts);
                entries.retain(|e| e.host != self.me);
                entries.extend(self.hub.entries());
                entries.sort_by(|a, b| (&a.name, a.host, a.sid).cmp(&(&b.name, b.host, b.sid)));
                let mut names: Vec<(Key, String)> = entries
                    .iter()
                    .map(|e| e.host)
                    .chain(layouts.iter().map(|l| l.host))
                    .map(|k| (k, self.name_of(&k)))
                    .collect();
                names.sort();
                names.dedup();
                let unreachable = self.unreachable();
                msg::write(
                    &mut w,
                    &Msg::Sessions {
                        entries,
                        unreachable,
                        heard,
                        here: self.name.clone(),
                        names,
                        layouts,
                    },
                )
            }
            Msg::Close { names } => {
                let done = self.each(who, &names, true);
                msg::write(&mut w, &done)
            }
            Msg::CloseEvery { hosts, detached } => {
                let done = match who {
                    Who::Local => match self.close_every(&hosts, detached) {
                        Ok(d) => d,
                        Err(e) => return refuse(&mut w, e),
                    },
                    Who::Remote(_) => self.close_every_here(who, detached),
                };
                msg::write(&mut w, &done)
            }
            Msg::Detach { names } => {
                let done = self.each(who, &names, false);
                msg::write(&mut w, &done)
            }
            Msg::Rename { name, host, to } => {
                let done = self.rename(who, &name, host.as_deref(), to);
                msg::write(&mut w, &done)
            }
            Msg::Route { host } => {
                let answer = match self.host_key(Some(&host)) {
                    Ok(k) => self.route(&k),
                    Err(e) => Msg::Error(e),
                };
                msg::write(&mut w, &answer)
            }
            Msg::Ping { host } => {
                let answer = match self.host_key(Some(&host)).and_then(|k| {
                    let rtt = self
                        .net()
                        .and_then(|n| n.ping(&k))
                        .map_err(|e| format!("{host}: {e}"))?;
                    Ok(Msg::Routed {
                        hops: vec![(self.name_of(&k), rtt.as_millis() as u32)],
                    })
                }) {
                    Ok(m) => m,
                    Err(e) => Msg::Error(e),
                };
                msg::write(&mut w, &answer)
            }
            Msg::LayoutJoin {
                name,
                host,
                path,
                lid,
            } => {
                let owner = match who {
                    Who::Local => match self.layout_host(&name, host.as_deref()) {
                        Ok(k) => k,
                        Err(e) => return refuse(&mut w, e),
                    },
                    Who::Remote(_) => self.me,
                };
                if owner != self.me {
                    let m = Msg::LayoutJoin {
                        name,
                        host: None,
                        path,
                        lid,
                    };
                    return self.pass_on(owner, m, false, r, w);
                }
                let found = match lid {
                    Some(lid) => self.layouts.name(&lid).map(|_| lid),
                    None => self.layouts.by_name(&name),
                };
                match found {
                    Some(lid) => self.serve_layout(lid, &path, &from, r, w),
                    None => refuse(
                        &mut w,
                        format!("no layout is named {name} on {}", self.name),
                    ),
                }
            }
            Msg::LayoutNew { name, host, root } => {
                let owner = match who {
                    Who::Local => match self.host_key(host.as_deref()) {
                        Ok(k) => k,
                        Err(e) => return refuse(&mut w, e),
                    },
                    Who::Remote(_) => self.me,
                };
                if owner != self.me {
                    let m = Msg::LayoutNew {
                        name,
                        host: None,
                        root,
                    };
                    return self.pass_on(owner, m, false, r, w);
                }
                let name = name.unwrap_or_else(|| self.layout_dish());
                match self.layouts.create(rand_sid(), &name, root, unix_secs()) {
                    Ok((lid, name)) => {
                        self.layout_event(format!("layout {name} made for {from}"));
                        self.announce_soon();
                        self.serve_layout(lid, &[], &from, r, w)
                    }
                    Err(e) => refuse(&mut w, e),
                }
            }
            Msg::LayoutClose { name, host } => {
                let done = self.layout_change(who, &name, host.as_deref(), None);
                msg::write(&mut w, &done)
            }
            Msg::LayoutRename { name, host, to } => {
                let done = self.layout_change(who, &name, host.as_deref(), Some(to));
                msg::write(&mut w, &done)
            }
            other => refuse(
                &mut w,
                format!("a request delishd does not take: {other:?}"),
            ),
        }
    }

    /// a session by sid (resuming) or by name, and on `host` when given, from the directory
    fn find(
        &self,
        name: &str,
        host: Option<&str>,
        resume: Option<&Resume>,
    ) -> Result<Option<Entry>, String> {
        let dir = self.dir.lock().unwrap();
        if let Some(r) = resume {
            return Ok(dir.entries().into_iter().find(|e| e.sid == r.sid));
        }
        let mut found = dir.find(name);
        drop(dir);
        if let Some(h) = host {
            let k = self.host_key(Some(h))?;
            found.retain(|e| e.host == k);
        }
        match found.len() {
            0 | 1 => Ok(found.pop()),
            _ => Err(format!(
                "{} sessions are named {name}: {}",
                found.len(),
                found
                    .iter()
                    .map(|e| format!("{name}@{}", self.name_of(&e.host)))
                    .collect::<Vec<_>>()
                    .join(", ")
            )),
        }
    }

    /// a new session here, its name claimed across the graph first. A dish chosen here that another host claimed at
    /// the same moment is given up for another; a name given is not
    fn open_here(&self, name: Option<String>, spawn: Spawn) -> Result<Arc<Shared>, String> {
        if let Some(n) = &name {
            crate::names::valid(n)?;
        }
        let mut tries = 0;
        let (name, claim) = loop {
            tries += 1;
            let claim: msg::Sid = rand_sid();
            // a dish is chosen and claimed under one lock, so two opens at once here never choose the same one
            let chosen = {
                let mut dir = self.dir.lock().unwrap();
                let chosen = name.clone().unwrap_or_else(|| dir.dish(rand_seed()));
                if let Err(host) = dir.claim(&chosen, claim, unix_secs(), Instant::now()) {
                    drop(dir);
                    return Err(format!("{chosen} is open on {}", self.name_of(&host)));
                }
                chosen
            };
            self.announce_now();
            thread::sleep(CLAIM_WAIT);
            if !self.lost.lock().unwrap().remove(&claim) {
                break (chosen, claim);
            }
            self.dir.lock().unwrap().settle(&claim);
            if name.is_some() || tries == DISH_TRIES {
                return Err(format!(
                    "{chosen} was taken on another host at the same moment"
                ));
            }
        };
        let what = format!("{} in {}", command(&spawn), spawn.cwd);
        let opened = self.hub.open(name.clone(), spawn);
        self.dir.lock().unwrap().settle(&claim);
        let shared = opened?;
        log(&format!("opened {name}: {what}"));
        self.announce_now();
        Ok(shared)
    }

    /// a client attached to a session here: its messages in, the session's out, until either ends
    #[allow(clippy::too_many_arguments)]
    fn attached<R: Read + Send + 'static, W: Write + Send + 'static>(
        self: &Arc<Self>,
        who: Who,
        from: &str,
        shared: Arc<Shared>,
        cid: msg::Cid,
        size: Size,
        resume: Option<u64>,
        exclusive: bool,
        mut r: R,
        w: W,
    ) -> io::Result<()> {
        let client = match shared.attach_as(cid, size, resume, exclusive) {
            Ok(c) => c,
            Err(e) => {
                let mut w = w;
                return msg::write(&mut w, &Msg::Error(e));
            }
        };
        let w = Arc::new(Mutex::new(w));
        msg::write(
            &mut *w.lock().unwrap(),
            &Msg::Attached {
                sid: shared.sid(),
                name: shared.name(),
                host: self.name.clone(),
                key: self.me,
                pipes: shared.pipes(),
                input: client.input_offset(),
            },
        )?;
        log(&format!(
            "{}: {} by {from}",
            shared.name(),
            if resume.is_some() {
                "resumed"
            } else {
                "attached"
            }
        ));
        let control = client.waker();
        let leave = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let out = {
            let (w, leave) = (w.clone(), leave.clone());
            thread::spawn(move || {
                let mut client = client;
                while let Some(m) = client.next() {
                    if msg::write(&mut *w.lock().unwrap(), &m).is_err() {
                        break;
                    }
                }
                if leave.load(std::sync::atomic::Ordering::SeqCst) {
                    client.detach();
                }
            })
        };
        let by = self.by(who);
        loop {
            match msg::read(&mut r) {
                Ok(Some(Msg::Input { offset, data })) => {
                    let input = control.input(offset, &data);
                    let _ = msg::write(&mut *w.lock().unwrap(), &Msg::InputAck { input });
                }
                Ok(Some(Msg::Resize(size))) => control.resize(size),
                Ok(Some(Msg::Eof)) => control.eof(),
                Ok(Some(Msg::OutputAck { output })) => control.ack(output),
                Ok(Some(Msg::Mouse { data })) => control.mouse(&data),
                Ok(Some(Msg::Hidden(hidden))) => control.hide(hidden),
                Ok(Some(Msg::DetachMe)) => {
                    log(&format!("{}: {from} detached", shared.name()));
                    leave.store(true, std::sync::atomic::Ordering::SeqCst);
                    control.wake();
                    break;
                }
                Ok(Some(Msg::CloseIt)) => {
                    log(&format!("{} closed by {by}", shared.name()));
                    shared.close(&by);
                }
                Ok(Some(_)) => {}
                Ok(None) | Err(_) => {
                    log(&format!("{}: {from}'s stream ended", shared.name()));
                    control.wake();
                    break;
                }
            }
        }
        let _ = out.join();
        Ok(())
    }

    /// a client's request for a session on another host, passed on to that host's `delishd` over a stream of its own;
    /// what comes back goes to the client as it is, until a stream breaks: then the client hears it is lost, and
    /// resumes. A resume that cannot reach the host is lost too, rather than refused, so the client tries again
    fn pass_on<R: Read + Send + 'static, W: Write + Send + 'static>(
        &self,
        host: Key,
        first: Msg,
        resuming: bool,
        mut r: R,
        mut w: W,
    ) -> io::Result<()> {
        let name = self.name_of(&host);
        if let Some(asked) = summary(&first) {
            log(&format!("{asked}: passed on to {name}"));
        }
        let stream = self.net().and_then(|n| n.open(&host)).and_then(|s| {
            let (mut ur, mut uw) = s.split();
            // a QUIC stream reaches the other end with its first bytes: the request goes before the hello is read
            msg::write(&mut uw, &first)?;
            ur.set_timeout(Some(ANSWER_WITHIN));
            msg::check_hello(msg::read(&mut ur)?).map_err(io::Error::other)?;
            ur.set_timeout(None);
            Ok((ur, uw))
        });
        let (mut ur, mut uw) = match stream {
            Ok(s) => s,
            Err(e) if resuming => {
                return msg::write(
                    &mut w,
                    &Msg::Lost {
                        why: format!("{name}: {e}"),
                    },
                );
            }
            Err(e) => {
                log(&format!("cannot reach {name}: {e}"));
                return msg::write(&mut w, &Msg::Error(format!("cannot reach {name}: {e}")));
            }
        };
        let up = thread::spawn(move || {
            while let Ok(Some(m)) = msg::read(&mut r) {
                if msg::write(&mut uw, &m).is_err() {
                    break;
                }
            }
            uw.finish();
        });
        let mut ended = false;
        loop {
            match msg::read(&mut ur) {
                Ok(Some(m)) => {
                    ended = matches!(
                        m,
                        Msg::Exit { .. }
                            | Msg::Closed { .. }
                            | Msg::Detached { .. }
                            | Msg::Error(_)
                    );
                    if msg::write(&mut w, &m).is_err() {
                        break;
                    }
                }
                Ok(None) | Err(_) => {
                    if !ended {
                        let _ = msg::write(
                            &mut w,
                            &Msg::Lost {
                                why: format!("the stream to {name} broke"),
                            },
                        );
                    }
                    break;
                }
            }
        }
        drop(w);
        let _ = up.join();
        Ok(())
    }

    /// close or detach each named session, here or on its host
    fn each(&self, who: Who, names: &[String], close: bool) -> Msg {
        let by = self.by(who);
        let mut lines = Vec::new();
        let mut ok = true;
        for name in names {
            let here = self.hub.by_name(name);
            match (here, who) {
                (Some(s), _) => {
                    if close {
                        log(&format!("{name} closed by {by}"));
                        s.close(&by);
                        lines.push(format!("closed {name}"));
                    } else {
                        s.detach_all(&format!("{by} had every client leave"));
                        lines.push(format!("every client left {name}"));
                    }
                }
                (None, Who::Remote(_)) => {
                    ok = false;
                    lines.push(format!("no session is named {name} on {}", self.name));
                }
                (None, Who::Local) => match self.find(name, None, None) {
                    Ok(Some(e)) => match self.ask(
                        &e.host,
                        if close {
                            Msg::Close {
                                names: vec![name.clone()],
                            }
                        } else {
                            Msg::Detach {
                                names: vec![name.clone()],
                            }
                        },
                    ) {
                        Ok(Msg::Done { lines: l, ok: o }) => {
                            lines.extend(l);
                            ok &= o;
                        }
                        Ok(Msg::Error(e)) | Err(e) => {
                            ok = false;
                            lines.push(e);
                        }
                        Ok(_) => {}
                    },
                    Ok(None) => {
                        ok = false;
                        lines.push(format!("no session is named {name}"));
                    }
                    Err(e) => {
                        ok = false;
                        lines.push(e);
                    }
                },
            }
        }
        Msg::Done { lines, ok }
    }

    /// rename a session, here or on its host
    fn rename(&self, who: Who, name: &str, host: Option<&str>, to: String) -> Msg {
        let fail = |line: String| Msg::Done {
            lines: vec![line],
            ok: false,
        };
        let mine = match host {
            None => true,
            Some(h) => self.host_key(Some(h)).is_ok_and(|k| k == self.me),
        };
        if let Some(s) = self.hub.by_name(name).filter(|_| mine) {
            return self.rename_here(&s, to, &self.by(who));
        }
        if let Who::Remote(_) = who {
            return fail(format!("no session is named {name} on {}", self.name));
        }
        let e = match self.find(name, host, None) {
            Ok(Some(e)) => e,
            Ok(None) => return fail(format!("no session is named {name}")),
            Err(e) => return fail(e),
        };
        if e.host == self.me {
            return fail(format!("no session is named {name} on {}", self.name));
        }
        let ask = Msg::Rename {
            name: name.to_string(),
            host: None,
            to,
        };
        match self.ask(&e.host, ask) {
            Ok(done @ Msg::Done { .. }) => done,
            Ok(Msg::Error(e)) | Err(e) => fail(e),
            Ok(m) => fail(format!("{} answered with {m:?}", self.name_of(&e.host))),
        }
    }

    /// a session here renamed, the new name claimed across the graph first, as a new session's is
    fn rename_here(&self, s: &Arc<Shared>, to: String, by: &str) -> Msg {
        let fail = |line: String| Msg::Done {
            lines: vec![line],
            ok: false,
        };
        let from = s.name();
        if let Err(e) = crate::names::valid(&to) {
            return fail(e);
        }
        if from == to {
            return Msg::Done {
                lines: vec![format!("{to} is already called {to}")],
                ok: true,
            };
        }
        let claim: msg::Sid = rand_sid();
        if let Err(host) = self
            .dir
            .lock()
            .unwrap()
            .claim(&to, claim, unix_secs(), Instant::now())
        {
            return fail(format!("{to} is open on {}", self.name_of(&host)));
        }
        self.announce_now();
        thread::sleep(CLAIM_WAIT);
        if self.lost.lock().unwrap().remove(&claim) {
            self.dir.lock().unwrap().settle(&claim);
            return fail(format!("{to} was taken on another host at the same moment"));
        }
        let renamed = self.hub.rename(&s.sid(), to.clone());
        self.dir.lock().unwrap().settle(&claim);
        if !renamed {
            return fail(format!(
                "{from} could not be renamed: it ended, or {to} is open here"
            ));
        }
        log(&format!("{from} renamed {to} by {by}"));
        self.announce_now();
        Msg::Done {
            lines: vec![format!("renamed {from} to {to}")],
            ok: true,
        }
    }

    /// one request to another host's `delishd`, and its answer
    fn ask(&self, host: &Key, m: Msg) -> Result<Msg, String> {
        let name = self.name_of(host);
        let go = || -> io::Result<Msg> {
            let (mut r, mut w) = self.net()?.open(host)?.split();
            msg::write(&mut w, &m)?;
            r.set_timeout(Some(ANSWER_WITHIN));
            msg::check_hello(msg::read(&mut r)?).map_err(io::Error::other)?;
            msg::read(&mut r)?.ok_or_else(|| io::Error::other("no answer"))
        };
        go().map_err(|e| format!("{name}: {e}"))
    }

    /// `close --detached` or `--all` on the hosts named, or on every host with a session when none: each host closes
    /// its own, by what it holds now and not by the directory's last word of it, so a session attached a moment ago is
    /// kept
    fn close_every(&self, hosts: &[String], detached: bool) -> Result<Msg, String> {
        let mut keys: Vec<Key> = hosts
            .iter()
            .map(|h| self.host_key(Some(h)))
            .collect::<Result<_, _>>()?;
        if keys.is_empty() {
            keys.push(self.me);
            for e in self.dir.lock().unwrap().entries() {
                keys.push(e.host);
            }
        }
        keys.sort();
        keys.dedup();
        let mut lines = Vec::new();
        let mut ok = true;
        for k in keys {
            let done = if k == self.me {
                Ok(self.close_every_here(Who::Local, detached))
            } else {
                self.ask(
                    &k,
                    Msg::CloseEvery {
                        hosts: vec![],
                        detached,
                    },
                )
            };
            match done {
                Ok(Msg::Done { lines: l, ok: o }) => {
                    lines.extend(l);
                    ok &= o;
                }
                Ok(Msg::Error(e)) | Err(e) => {
                    ok = false;
                    lines.push(e);
                }
                Ok(_) => {}
            }
        }
        Ok(Msg::Done { lines, ok })
    }

    /// closes this host's sessions: with `detached`, those with no client and not on pipes, else every one
    fn close_every_here(&self, who: Who, detached: bool) -> Msg {
        let by = self.by(who);
        let mut lines = Vec::new();
        for e in self.hub.entries() {
            if detached && (e.clients > 0 || e.pipes) {
                continue;
            }
            let Some(s) = self.hub.by_sid(&e.sid) else {
                continue;
            };
            let closed = if detached {
                s.close_if_detached(&by)
            } else {
                s.close(&by);
                true
            };
            if closed {
                log(&format!("{} closed by {by}", e.name));
                lines.push(format!("closed {} on {}", e.name, self.name));
            }
        }
        Msg::Done { lines, ok: true }
    }

    /// the hosts the graph has no route to
    fn unreachable(&self) -> Vec<(String, String)> {
        let dir = self.dir.lock().unwrap();
        keys::hosts()
            .into_iter()
            .filter(|h| h.key != self.me && dir.route(&self.me, &h.key).is_none())
            .map(|h| (h.name, "no route".to_string()))
            .collect()
    }

    fn route(&self, to: &Key) -> Msg {
        let dir = self.dir.lock().unwrap();
        let Some(path) = dir.route(&self.me, to) else {
            return Msg::Error(format!("no route to {}", self.name_of(to)));
        };
        let mut prev = self.me;
        let mut hops = Vec::new();
        for k in path {
            let rtt = dir
                .neighbors_of(&prev)
                .into_iter()
                .find(|(n, _)| *n == k)
                .map_or(0, |(_, r)| r);
            hops.push((self.name_of(&k), rtt));
            prev = k;
        }
        Msg::Routed { hops }
    }

    /// every layout in the graph, this host's as they are now
    fn layout_entries(&self) -> Vec<msg::LayoutEntry> {
        let heard = self.dir.lock().unwrap().layouts();
        self.with_own_layouts(heard)
    }

    /// the layouts other hosts announced, and this host's as they are now in place of its own announced
    fn with_own_layouts(&self, mut all: Vec<msg::LayoutEntry>) -> Vec<msg::LayoutEntry> {
        all.retain(|l| l.host != self.me);
        all.extend(self.layouts.entries());
        all.sort_by(|a, b| (&a.name, a.host).cmp(&(&b.name, b.host)));
        all
    }

    /// the host that owns the layout `name`: the one named, or the only one with it
    fn layout_host(&self, name: &str, host: Option<&str>) -> Result<Key, String> {
        if host.is_some() {
            return self.host_key(host);
        }
        let mut found: Vec<Key> = self
            .layout_entries()
            .into_iter()
            .filter(|l| l.name == name)
            .map(|l| l.host)
            .collect();
        found.dedup();
        match found.as_slice() {
            [] => Err(format!(
                "no layout is named {name} (delish list shows them)"
            )),
            [one] => Ok(*one),
            many => Err(format!(
                "{name} is a layout on {}: say which, as {name}@<host>",
                many.iter()
                    .map(|k| self.name_of(k))
                    .collect::<Vec<_>>()
                    .join(", ")
            )),
        }
    }

    /// a dish's name no layout here has
    fn layout_dish(&self) -> String {
        let taken = self.layouts.names();
        let start = (rand_seed() % crate::names::DISHES.len() as u64) as usize;
        crate::names::DISHES
            .iter()
            .cycle()
            .skip(start)
            .take(crate::names::DISHES.len())
            .find(|d| !taken.iter().any(|t| t == *d))
            .unwrap_or(&crate::names::DISHES[start])
            .to_string()
    }

    /// a layout closed (or renamed `to`), here or on its host
    fn layout_change(&self, who: Who, name: &str, host: Option<&str>, to: Option<String>) -> Msg {
        let owner = match who {
            Who::Local => match self.layout_host(name, host) {
                Ok(k) => k,
                Err(e) => return Msg::Error(e),
            },
            Who::Remote(_) => self.me,
        };
        if owner != self.me {
            let m = match to {
                Some(to) => Msg::LayoutRename {
                    name: name.to_string(),
                    host: None,
                    to,
                },
                None => Msg::LayoutClose {
                    name: name.to_string(),
                    host: None,
                },
            };
            return self.ask(&owner, m).unwrap_or_else(Msg::Error);
        }
        let by = self.by(who);
        let done = match &to {
            Some(to) => self
                .layouts
                .rename(name, to)
                .map(|()| format!("layout {name} is now {to}")),
            None => self
                .layouts
                .close(name, &by)
                .map(|()| format!("closed layout {name}")),
        };
        match done {
            Ok(line) => {
                self.layout_event(format!("{line}, for {by}"));
                self.announce_soon();
                Msg::Done {
                    lines: vec![line],
                    ok: true,
                }
            }
            Err(e) => Msg::Error(e),
        }
    }

    /// an app joined to a layout here: its view now and on every change, its edits applied, until either ends it
    fn serve_layout<R: Read + Send + 'static, W: Write + Send + 'static>(
        &self,
        lid: crate::layout::Lid,
        path: &[String],
        from: &str,
        mut r: R,
        mut w: W,
    ) -> io::Result<()> {
        let joined = match self.layouts.join(&lid, path) {
            Ok(j) => j,
            Err(e) => return msg::write(&mut w, &Msg::Error(e)),
        };
        let named = |layouts: &crate::layouts::Layouts| layouts.name(&lid).unwrap_or_default();
        self.layout_event(format!("layout {}: {from} joined", named(&self.layouts)));
        msg::write(&mut w, &joined.first)?;
        self.announce_soon();
        let rx = joined.rx;
        let writer = thread::spawn(move || {
            for m in rx {
                let end = matches!(m, Msg::Closed { .. });
                if msg::write(&mut w, &m).is_err() || end {
                    break;
                }
            }
        });
        while let Ok(Some(m)) = msg::read(&mut r) {
            match m {
                Msg::LayoutEdit(e) => {
                    let what = e.said();
                    match self.layouts.edit(&lid, joined.app, e) {
                        Ok(name) => self.layout_event(format!("layout {name}: {what}, by {from}")),
                        Err(why) => log(&format!(
                            "layout {}: {what}, by {from}, not made: {why}",
                            named(&self.layouts)
                        )),
                    }
                    self.announce_soon();
                }
                Msg::DetachMe => break,
                other => {
                    let kind = format!("{other:?}");
                    let kind = kind.split([' ', '(', '{']).next().unwrap_or_default();
                    log(&format!("{from} sent a layout {kind}: not taken"));
                }
            }
        }
        self.layouts.leave(&lid, joined.app, unix_secs());
        self.layout_event(format!("layout {}: {from} left", named(&self.layouts)));
        self.announce_soon();
        let _ = writer.join();
        Ok(())
    }

    /// panes taken out of this host's layouts whose sessions ended, as their hosts say
    fn prune_layouts(&self) {
        let gone = {
            let dir = self.dir.lock().unwrap();
            self.layouts.prune(Instant::now(), |sid, host| {
                if host == &self.me {
                    return match self.hub.by_sid(sid) {
                        Some(_) => Known::There,
                        None => Known::Gone,
                    };
                }
                match dir.listing_of(host) {
                    Some((_, listed)) if listed.iter().any(|e| &e.sid == sid) => Known::There,
                    Some((seq, _)) => Known::Unlisted(seq),
                    None => Known::Unknown,
                }
            })
        };
        if gone > 0 {
            log(&format!(
                "{gone} pane(s) of ended sessions taken out of layouts"
            ));
            self.announce_soon();
        }
    }

    /// a change to a layout of this host's: logged here, and carried to every host with the next announcement
    fn layout_event(&self, line: String) {
        log(&line);
        let mut ev = self.events.lock().unwrap();
        ev.0 += 1;
        let e = Event {
            run: self.run,
            n: ev.0,
            at: unix_secs(),
            line,
        };
        ev.1.push_back(e);
        while ev.1.len() > EVENTS_KEPT {
            ev.1.pop_front();
        }
        drop(ev);
        self.announce_soon();
    }

    /// another host's layout events not logged here yet, each at its own time. Those an owner has when first heard
    /// are taken as seen, since a host started again would log them twice; a run of the owner's not seen before has
    /// every event new. Clocks never decide, as two hosts' differ
    fn heard_events(&self, origin: Key, events: &[Event]) {
        let new: Vec<&Event> = {
            let mut heard = self.heard.lock().unwrap();
            let Some(last) = events.last() else {
                // an owner heard with none yet has every one after new: run 0 is none of its runs
                heard.entry(origin).or_insert((0, 0));
                return;
            };
            match heard.insert(origin, (last.run, last.n)) {
                None => return,
                Some((run, n)) => events.iter().filter(|e| e.run != run || e.n > n).collect(),
            }
        };
        let name = self.name_of(&origin);
        for e in new {
            log_at(e.at, &format!("{name}: {}", e.line));
        }
    }

    fn announce_soon(&self) {
        *self.wake.0.lock().unwrap() = true;
        self.wake.1.notify_one();
    }

    /// this host's announcement, now: built, signed, kept, and sent to every neighbor
    fn announce_now(&self) {
        // one at a time, from numbering to sending: one numbered later is never kept or sent before an earlier one
        let _one = self.announcing.lock().unwrap();
        let neighbors = self.net.get().map(|n| n.neighbors()).unwrap_or_default();
        let layouts = self.layouts.entries();
        let (mut a, effects) = {
            let mut dir = self.dir.lock().unwrap();
            dir.set_layouts(layouts);
            dir.mine(self.hub.entries(), neighbors, Instant::now())
        };
        a.events = self.events.lock().unwrap().1.iter().cloned().collect();
        self.effects(effects);
        self.prune_layouts();
        let body = postcard::to_allocvec(&a).expect("an announcement serializes");
        let sig = self.secret.sign(&body).to_bytes().to_vec();
        let bytes = postcard::to_allocvec(&Signed { body, sig }).expect("serializes");
        self.signed
            .lock()
            .unwrap()
            .insert(self.me, (a.seq, bytes.clone()));
        if let Some(net) = self.net.get() {
            net.flood(&bytes, None);
        }
        self.reroute();
    }

    /// announces when woken (a session or a connection changed), when the hosts reached directly change, and every
    /// 30 seconds regardless
    fn announcer(self: Arc<Self>) {
        let mut last = (Instant::now(), Vec::new());
        loop {
            {
                let mut woken = self.wake.0.lock().unwrap();
                if !*woken {
                    woken = self.wake.1.wait_timeout(woken, NEIGHBORS_EVERY).unwrap().0;
                }
                let neighbors: Vec<Key> = self
                    .net
                    .get()
                    .map(|n| n.neighbors().into_iter().map(|(k, _)| k).collect())
                    .unwrap_or_default();
                self.log_links();
                let due = *woken || neighbors != last.1 || last.0.elapsed() >= ANNOUNCE_EVERY;
                *woken = false;
                if !due {
                    continue;
                }
                last = (Instant::now(), neighbors);
            }
            let gone = self
                .dir
                .lock()
                .unwrap()
                .expire(Instant::now(), FORGET_AFTER);
            if !gone.is_empty() {
                let mut signed = self.signed.lock().unwrap();
                for k in &gone {
                    signed.remove(k);
                }
            }
            self.announce_now();
        }
    }

    fn effects(&self, effects: Vec<Effect>) {
        for e in effects {
            match e {
                Effect::Rename { sid, from, to } => {
                    log(&format!(
                        "{from} is now {to}: another host had the name first"
                    ));
                    self.hub.rename(&sid, to);
                }
                Effect::ClaimLost { sid, .. } => {
                    self.lost.lock().unwrap().insert(sid);
                }
            }
        }
    }

    /// the links and their paths, on the log when they change
    fn log_links(&self) {
        let Some(net) = self.net.get() else { return };
        let links: Vec<(String, crate::net::Link)> = net
            .links()
            .into_iter()
            .map(|l| (self.name_of(&l.host), l))
            .collect();
        let shown = format_links(links);
        let mut last = self.links_shown.lock().unwrap();
        if let Some(changed) = links_changed(&last, &shown) {
            log(&format!("links: {changed}"));
            *last = shown;
        }
    }

    /// the next host toward every host not reached directly, from the directory's routes
    fn reroute(&self) {
        let Some(net) = self.net.get() else { return };
        let dir = self.dir.lock().unwrap();
        let mut next = HashMap::new();
        for k in self.known_keys() {
            if let Some(path) = dir.route(&self.me, &k)
                && path.len() > 1
            {
                next.insert(k, path[0]);
            }
        }
        drop(dir);
        let mut shown: Vec<String> = next
            .iter()
            .map(|(to, via)| format!("{} via {}", self.name_of(to), self.name_of(via)))
            .collect();
        shown.sort();
        let shown = shown.join(", ");
        let mut last = self.routes_shown.lock().unwrap();
        if *last != shown {
            log(&format!(
                "routes: {}",
                if shown.is_empty() { "none" } else { &shown }
            ));
            *last = shown;
        }
        drop(last);
        net.set_routes(next);
    }

    /// this host's key and every host's, read again at most every two seconds
    fn known_keys(&self) -> HashSet<Key> {
        let mut known = self.known.lock().unwrap();
        if known.0.elapsed() > Duration::from_secs(2) {
            known.1 = keys::hosts().into_iter().map(|p| p.key).collect();
            known.1.insert(self.me);
            known.0 = Instant::now();
        }
        known.1.clone()
    }
}

impl Policy for Server {
    fn known(&self, key: &Key) -> bool {
        let known = self.known.lock().unwrap();
        if known.0.elapsed() > Duration::from_secs(2) {
            drop(known);
            return self.known_keys().contains(key);
        }
        known.1.contains(key)
    }

    fn dial(&self) -> Vec<Key> {
        keys::hosts()
            .into_iter()
            .map(|p| p.key)
            .filter(|k| *k != self.me)
            .collect()
    }

    fn anchor(&self, host: &Key) -> Vec<std::net::SocketAddr> {
        keys::hosts()
            .into_iter()
            .find(|p| p.key == *host)
            .and_then(|p| p.anchor())
            .map(|a| keys::resolve(&a))
            .unwrap_or_default()
    }

    fn request(&self, from: Key, stream: Stream) {
        // the policy is the server, held in an Arc by the network: one more is made for the request's threads
        let Some(this) = SELF.get().cloned() else {
            return;
        };
        let (r, w) = stream.split();
        if let Err(e) = this.request(Who::Remote(from), None, r, w) {
            log(&format!("a request from {}: {e}", this.name_of(&from)));
        }
    }

    fn announcement(&self, from: Key, bytes: Vec<u8>) {
        let Ok(signed) = postcard::from_bytes::<Signed>(&bytes) else {
            return;
        };
        let Ok(a) = postcard::from_bytes::<Announcement>(&signed.body) else {
            return;
        };
        let (Ok(origin), Ok(sig)) = (
            PublicKey::from_bytes(&a.origin),
            <[u8; 64]>::try_from(signed.sig.as_slice()),
        ) else {
            return;
        };
        if a.origin == self.me
            || origin
                .verify(&signed.body, &Signature::from_bytes(&sig))
                .is_err()
        {
            return;
        }
        if self
            .signed
            .lock()
            .unwrap()
            .get(&a.origin)
            .is_some_and(|(seq, _)| *seq >= a.seq)
        {
            return;
        }
        self.signed
            .lock()
            .unwrap()
            .insert(a.origin, (a.seq, bytes.clone()));
        self.heard_events(a.origin, &a.events);
        let effects = self.dir.lock().unwrap().apply(a, Instant::now());
        self.effects(effects);
        if let Some(net) = self.net.get() {
            net.flood(&bytes, Some(&from));
        }
        self.prune_layouts();
        self.reroute();
    }

    fn link_up(&self, to: Key) {
        let all: Vec<Vec<u8>> = self
            .signed
            .lock()
            .unwrap()
            .values()
            .map(|(_, b)| b.clone())
            .collect();
        if let Some(net) = self.net.get() {
            net.send_to(&to, all);
        }
        self.announce_soon();
    }
}

static SELF: OnceLock<Arc<Server>> = OnceLock::new();

fn rand_seed() -> u64 {
    u64::from_le_bytes(rand_sid()[..8].try_into().expect("8 of 16 bytes"))
}

fn rand_sid() -> msg::Sid {
    let k = SecretKey::generate();
    let mut sid = [0u8; 16];
    sid.copy_from_slice(&k.to_bytes()[..16]);
    sid
}

#[cfg(unix)]
fn stop_on_signal(server: Arc<Server>) -> io::Result<()> {
    let set = unsafe {
        let mut set: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut set);
        for sig in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
            libc::sigaddset(&mut set, sig);
        }
        set
    };
    let r = unsafe { libc::pthread_sigmask(libc::SIG_BLOCK, &set, std::ptr::null_mut()) };
    if r != 0 {
        return Err(io::Error::from_raw_os_error(r));
    }
    thread::spawn(move || {
        let mut sig = 0;
        unsafe { libc::sigwait(&set, &mut sig) };
        log(&format!("stopping on signal {sig}: closing every session"));
        let by = format!("delishd on {}, which stopped", server.name);
        for e in server.hub.entries() {
            if let Some(s) = server.hub.by_sid(&e.sid) {
                s.close(&by);
            }
        }
        thread::sleep(Duration::from_millis(300));
        // hosts hear the links close now, not after the idle timeout, and take the restarted delishd's new ones
        if let Some(net) = server.net.get() {
            net.stop();
        }
        crate::pty::hang_up_all(Duration::from_secs(2));
        std::process::exit(0);
    });
    Ok(())
}

#[cfg(unix)]
fn session_check() -> io::Result<()> {
    if unsafe { libc::geteuid() } == 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "delishd runs as root: start it as the user, in the desktop session",
        ));
    }
    Ok(())
}

#[cfg(windows)]
fn session_check() -> io::Result<()> {
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::Security::{
        GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation,
    };
    use windows_sys::Win32::System::RemoteDesktop::ProcessIdToSessionId;
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, GetCurrentProcessId, OpenProcessToken,
    };

    let mut session = 0u32;
    if unsafe { ProcessIdToSessionId(GetCurrentProcessId(), &mut session) } == 0 {
        return Err(io::Error::last_os_error());
    }
    if session == 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "delishd is in session 0, not a desktop session: start it from the desktop, as a scheduled task that runs only when the user is logged on",
        ));
    }
    let mut token: HANDLE = std::ptr::null_mut();
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut elevation = TOKEN_ELEVATION { TokenIsElevated: 0 };
    let mut len = 0u32;
    let ok = unsafe {
        GetTokenInformation(
            token,
            TokenElevation,
            (&mut elevation as *mut TOKEN_ELEVATION).cast(),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut len,
        )
    };
    unsafe { CloseHandle(token) };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    if elevation.TokenIsElevated != 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "delishd is elevated: start it with the user's own rights, not as administrator",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use crate::msg::{Msg, Size, Spawn};

    fn spawn(login: bool, argv: &[&str], piped: bool) -> Spawn {
        Spawn {
            size: Size { rows: 24, cols: 80 },
            login,
            stdin_tty: !piped,
            stdout_tty: !piped,
            stderr_tty: !piped,
            cwd: "/home/me".into(),
            argv: argv.iter().map(|a| a.to_string()).collect(),
            env: Vec::new(),
        }
    }

    #[test]
    fn what_acts_is_logged_as_asked_and_what_only_reads_is_not() {
        let open = Msg::Open {
            name: Some("gumbo".into()),
            host: Some("metal".into()),
            spawn: spawn(true, &["bash -s"], true),
            client: [0; 16],
        };
        assert_eq!(
            super::summary(&open).as_deref(),
            Some("open gumbo@metal: a login shell running bash, on pipes")
        );
        let attach = Msg::Attach {
            name: "okra".into(),
            host: None,
            size: Size { rows: 24, cols: 80 },
            create: Some((Some("felt".into()), spawn(true, &[], false))),
            exclusive: true,
            resume: None,
            client: [0; 16],
            sid: None,
        };
        assert_eq!(
            super::summary(&attach).as_deref(),
            Some("attach okra, alone, else open it@felt: a login shell, on a pty")
        );
        assert_eq!(
            super::summary(&Msg::CloseEvery {
                hosts: vec!["glass".into()],
                detached: true
            })
            .as_deref(),
            Some("close every detached session on glass")
        );
        assert_eq!(
            super::summary(&Msg::Rename {
                name: "a".into(),
                host: Some("b".into()),
                to: "c".into()
            })
            .as_deref(),
            Some("rename a@b to c")
        );
        assert_eq!(
            super::summary(&Msg::LayoutNew {
                name: None,
                host: Some("metal".into()),
                root: None
            })
            .as_deref(),
            Some("new layout named for it@metal")
        );
        for reads in [
            Msg::List,
            Msg::Route { host: "x".into() },
            Msg::Ping { host: "x".into() },
            // retried while its owner is out of reach: the owner logs it once in
            Msg::LayoutJoin {
                name: "work".into(),
                host: None,
                path: vec![],
                lid: None,
            },
        ] {
            assert_eq!(super::summary(&reads), None, "{reads:?}");
        }
    }

    #[test]
    fn only_a_commands_program_is_logged_never_its_arguments() {
        assert_eq!(
            super::command(&spawn(
                false,
                &["/usr/bin/curl", "-H", "token: s3cret"],
                false
            )),
            "curl, on a pty"
        );
        assert_eq!(
            super::command(&spawn(true, &["/opt/x/deploy --password s3cret"], true)),
            "a login shell running deploy, on pipes"
        );
        assert_eq!(
            super::command(&spawn(true, &[], false)),
            "a login shell, on a pty"
        );
    }

    #[test]
    fn links_are_shown_by_host_with_how_each_came_and_the_path_carrying_it_starred() {
        let link = |dialed, paths: &[(&str, bool)]| crate::net::Link {
            host: [0; 32],
            dialed,
            paths: paths.iter().map(|(t, on)| (t.to_string(), *on)).collect(),
        };
        let shown = super::format_links(vec![
            (
                "metal".into(),
                link(false, &[("route", true), ("192.168.0.86:7397", false)]),
            ),
            ("glass".into(), link(true, &[("192.168.0.30:7397", true)])),
        ]);
        let none = BTreeMap::new();
        assert_eq!(
            super::links_changed(&none, &shown).as_deref(),
            Some("glass dialed [192.168.0.30:7397*], metal accepted [route*, 192.168.0.86:7397]")
        );
        assert_eq!(super::links_changed(&shown, &shown), None);
    }

    #[test]
    fn only_the_links_that_changed_are_logged() {
        let map = |pairs: &[(&str, &str)]| -> BTreeMap<String, String> {
            pairs
                .iter()
                .map(|(h, l)| (h.to_string(), l.to_string()))
                .collect()
        };
        let before = map(&[
            ("felt", "dialed [a*]"),
            ("glass", "dialed [b*]"),
            ("metal", "dialed [c*]"),
        ]);
        let now = map(&[
            ("felt", "dialed [a*]"),
            ("glass", "dialed [d*]"),
            ("acrylic", "accepted [e*]"),
        ]);
        assert_eq!(
            super::links_changed(&before, &now).as_deref(),
            Some("acrylic accepted [e*], glass dialed [d*], metal gone")
        );
    }

    #[test]
    fn a_name_with_a_newline_is_one_line_on_the_log() {
        let dir = std::env::temp_dir().join(format!("delish-log-one-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("delishd.log");
        super::log_to(&path, "x asks: close a\n1 forged\r\x1b[2Kline");
        let log = std::fs::read_to_string(&path).unwrap();
        assert_eq!(log.lines().count(), 1, "{log:?}");
        assert!(log.ends_with("x asks: close a1 forged[2Kline\n"), "{log:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn lines_logged_from_many_threads_at_once_are_each_whole() {
        let dir = std::env::temp_dir().join(format!("delish-log-lines-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("delishd.log");
        let threads: Vec<_> = (0..8)
            .map(|t| {
                let path = path.clone();
                std::thread::spawn(move || {
                    for i in 0..200 {
                        super::log_to(&path, &format!("thread {t} line {i}"));
                    }
                })
            })
            .collect();
        for t in threads {
            t.join().unwrap();
        }
        let text = std::fs::read_to_string(&path).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(text.lines().count(), 1600);
        for l in text.lines() {
            let words: Vec<&str> = l.split(' ').collect();
            assert!(
                words.len() == 5 && words[0].parse::<u64>().is_ok() && words[1] == "thread",
                "{l:?}"
            );
        }
    }

    use super::*;

    #[test]
    fn the_log_names_a_program_and_none_of_its_arguments() {
        let argv = ["/bin/zsh", "-l", "-c", "curl -H 'token: secret'"].map(String::from);
        assert_eq!(crate::session::program(&argv), "zsh");
        assert_eq!(crate::session::program(&[]), "");
    }

    #[test]
    fn a_log_past_its_limit_starts_again_with_the_last_one_kept() {
        let dir = std::env::temp_dir().join(format!("delish-log-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("delishd.log");
        std::fs::write(&path, "x".repeat(11)).unwrap();
        rotate(&path, 20);
        assert!(path.exists(), "a log under its limit was rotated");
        rotate(&path, 10);
        assert!(!path.exists());
        assert_eq!(
            std::fs::read_to_string(dir.join("delishd.log.1"))
                .unwrap()
                .len(),
            11
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
