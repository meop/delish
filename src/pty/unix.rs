use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::time::{Duration, Instant};

use crate::msg::{Size, Spawn};

pub struct Reader {
    file: File,
    stop: Arc<AtomicBool>,
    /// what it reads is the command's stderr alone, rather than its terminal or its stdout
    pub stderr: bool,
}

pub struct Writer(Option<File>);

pub struct Control {
    master: Option<File>,
    pid: i32,
    child: Mutex<Option<Child>>,
    done: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
}

/// held to write while a pty or a pipe is opened and its fds made close-on-exec, and to read while a command is
/// started: openpty, and std's pipe on macos, cannot open them close-on-exec at once, and a command started in between
/// would keep another session's terminal or pipe. a start that hangs holds up the next open, but a terminal kept open
/// forever is worse
static OPENING: RwLock<()> = RwLock::new(());

/// every command not yet waited on, by the pid that leads its session
static LIVE: Mutex<Vec<(i32, Arc<AtomicBool>)>> = Mutex::new(Vec::new());

/// what the server's stop does to every command it still runs: the hangup a closed terminal gives, to a command on a
/// pty and to one on pipes alike, which no terminal hangs up; then, after `wait`, a kill for those that ignore it.
/// one already waited on is left alone: its pid may be another process's by then
pub fn hang_up_all(wait: Duration) {
    let live = |sig| {
        let mut left = 0;
        for (pid, done) in LIVE.lock().unwrap().iter() {
            if !done.load(Ordering::SeqCst) {
                if let Some(sig) = sig {
                    unsafe { libc::kill(-pid, sig) };
                }
                left += 1;
            }
        }
        left
    };
    live(Some(libc::SIGHUP));
    let until = Instant::now() + wait;
    while live(None) > 0 && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(20));
    }
    live(Some(libc::SIGKILL));
}

/// none for a directory since removed, which linux names with " (deleted)" after it
#[cfg(target_os = "linux")]
fn cwd_of(pid: i32) -> Option<String> {
    std::fs::read_link(format!("/proc/{pid}/cwd"))
        .ok()
        .map(|p| p.to_string_lossy().into_owned())
        .filter(|p| !p.ends_with(" (deleted)"))
}

#[cfg(target_os = "macos")]
fn cwd_of(pid: i32) -> Option<String> {
    let mut info: libc::proc_vnodepathinfo = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<libc::proc_vnodepathinfo>() as i32;
    let got = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDVNODEPATHINFO,
            0,
            std::ptr::addr_of_mut!(info).cast(),
            size,
        )
    };
    if got != size {
        return None;
    }
    let path = info.pvi_cdir.vip_path.as_flattened();
    let bytes: Vec<u8> = path
        .iter()
        .take_while(|&&c| c != 0)
        .map(|&c| c as u8)
        .collect();
    (!bytes.is_empty()).then(|| String::from_utf8_lossy(&bytes).into_owned())
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn cwd_of(_pid: i32) -> Option<String> {
    None
}

fn winsize(size: Size) -> libc::winsize {
    libc::winsize {
        ws_row: size.rows,
        ws_col: size.cols,
        ws_xpixel: 0,
        ws_ypixel: 0,
    }
}

fn cloexec(fd: i32) -> io::Result<()> {
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
    if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// a pipe, its ends close-on-exec before any command can start
fn pipe() -> io::Result<(std::io::PipeReader, std::io::PipeWriter)> {
    let _opening = OPENING.write().unwrap_or_else(PoisonError::into_inner);
    std::io::pipe()
}

/// see `pty::starting`
pub fn starting<T>(start: impl FnOnce() -> T) -> T {
    let _starting = OPENING.read().unwrap_or_else(PoisonError::into_inner);
    start()
}

fn openpty(size: Size) -> io::Result<(OwnedFd, OwnedFd)> {
    let mut ws = winsize(size);
    let (mut m, mut sl) = (-1, -1);
    let _opening = OPENING.write().unwrap_or_else(PoisonError::into_inner);
    if unsafe {
        libc::openpty(
            &mut m,
            &mut sl,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            // linux takes the size as const, macos as mut
            std::ptr::addr_of_mut!(ws) as _,
        )
    } != 0
    {
        return Err(io::Error::last_os_error());
    }
    let (master, slave) = unsafe { (OwnedFd::from_raw_fd(m), OwnedFd::from_raw_fd(sl)) };
    cloexec(m)?;
    cloexec(sl)?;
    Ok((master, slave))
}

/// what is known of scopes here: the systemd-run arguments that start one, or none where none can be made, when that
/// was found, and whether a check is under way. None is checked again after `RECHECK`, off any request's way, as the
/// user's manager may be back
#[cfg(target_os = "linux")]
struct Known {
    args: Option<Vec<String>>,
    at: Instant,
    checking: bool,
}

#[cfg(target_os = "linux")]
static SCOPES: Mutex<Option<Known>> = Mutex::new(None);

/// whether scopes could be made at the last check, as logged
#[cfg(target_os = "linux")]
static SAID: Mutex<Option<bool>> = Mutex::new(None);

#[cfg(target_os = "linux")]
const RECHECK: Duration = Duration::from_secs(300);
/// how long a check's systemd-run may take
#[cfg(target_os = "linux")]
const PROBE_WITHIN: Duration = Duration::from_secs(5);

/// a scope's start that says, on fd 3, that the command is in it, and execs it in place only once told to go on fd 4
#[cfg(target_os = "linux")]
const IN_SCOPE: &str = "printf x >&3 && read -r go <&4 && exec \"$@\" 3>&- 4<&-";

/// whether sessions start in scopes of their own here, checked now
#[cfg(target_os = "linux")]
pub fn scopes() -> bool {
    let (args, why) = match probe() {
        Ok(args) => (Some(args), None),
        Err(why) => (None, Some(why)),
    };
    let able = args.is_some();
    let mut said = SAID.lock().unwrap_or_else(PoisonError::into_inner);
    if *said != Some(able) {
        crate::server::log(&match &why {
            None => {
                "each session starts in a systemd scope of its own, under delish.slice".to_string()
            }
            Some(why) => format!("sessions share delishd's cgroup, as no scope can be made: {why}"),
        });
        *said = Some(able);
    }
    *SCOPES.lock().unwrap_or_else(PoisonError::into_inner) = Some(Known {
        args,
        at: Instant::now(),
        checking: false,
    });
    able
}

/// the arguments for a session's scope, as last known: never waits on systemd. One not known yet, or none for a while,
/// is checked again on a thread of its own, for the sessions after
#[cfg(target_os = "linux")]
fn scope_args() -> Option<Vec<String>> {
    let mut known = SCOPES.lock().unwrap_or_else(PoisonError::into_inner);
    if stale(&known) {
        let args = known.as_ref().and_then(|k| k.args.clone());
        *known = Some(Known {
            args,
            at: Instant::now(),
            checking: true,
        });
        std::thread::spawn(scopes);
    }
    known.as_ref().and_then(|k| k.args.clone())
}

/// whether scopes are to be checked again: never yet, or none found a while ago and no check under way
#[cfg(target_os = "linux")]
fn stale(known: &Option<Known>) -> bool {
    match known {
        None => true,
        Some(k) => k.args.is_none() && !k.checking && k.at.elapsed() >= RECHECK,
    }
}

/// no scopes for the sessions after, until checked again
#[cfg(target_os = "linux")]
fn scope_failed(why: &str) {
    crate::server::log(&format!(
        "a session's scope failed to start, so it shares delishd's cgroup: {why}"
    ));
    *SAID.lock().unwrap_or_else(PoisonError::into_inner) = Some(false);
    *SCOPES.lock().unwrap_or_else(PoisonError::into_inner) = Some(Known {
        args: None,
        at: Instant::now(),
        checking: false,
    });
}

/// a scope of its own under `delish.slice`, removed once it ends however it ended. From systemd 254 systemd-run
/// expands `$` in the command unless told not to; before, it has no such option
#[cfg(target_os = "linux")]
fn scope_flags(version: u32) -> Vec<String> {
    let mut args = [
        "--user",
        "--scope",
        "--quiet",
        "--collect",
        "--slice=delish",
    ]
    .map(String::from)
    .to_vec();
    if version >= 254 {
        args.push("--expand-environment=no".into());
    }
    args
}

/// systemd's version from `systemd-run --version`: `systemd 262 (262.2-1-arch)`
#[cfg(target_os = "linux")]
fn systemd_version(said: &str) -> Option<u32> {
    said.lines()
        .next()?
        .strip_prefix("systemd ")?
        .split_whitespace()
        .next()?
        .parse()
        .ok()
}

#[cfg(target_os = "linux")]
fn probe() -> Result<Vec<String>, String> {
    let run = |args: &[String]| {
        let mut c = Command::new("systemd-run");
        c.args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = starting(|| c.spawn()).map_err(|e| format!("no systemd-run: {e}"))?;
        let until = Instant::now() + PROBE_WITHIN;
        while child.try_wait().map_err(|e| e.to_string())?.is_none() {
            if Instant::now() >= until {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("systemd-run took over {}s", PROBE_WITHIN.as_secs()));
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        child.wait_with_output().map_err(|e| e.to_string())
    };
    let said = run(&["--version".into()])?;
    let version = systemd_version(&String::from_utf8_lossy(&said.stdout))
        .ok_or("systemd-run --version named no version")?;
    let args = scope_flags(version);
    let tried = run(&[args.clone(), vec!["--".into(), "true".into()]].concat())?;
    if tried.status.success() {
        Ok(args)
    } else {
        Err(String::from_utf8_lossy(&tried.stderr).trim().to_string())
    }
}

/// whether the session's PATH finds the program, executable: one that is not is not wrapped, so it fails as it would
/// alone, as an error at its start rather than an exit code
#[cfg(target_os = "linux")]
fn found(program: &str, path: Option<&str>, cwd: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let runnable = |p: &Path| {
        p.is_file()
            && std::ffi::CString::new(p.as_os_str().as_bytes())
                .is_ok_and(|c| unsafe { libc::access(c.as_ptr(), libc::X_OK) } == 0)
    };
    if program.contains('/') {
        return runnable(&cwd.join(program));
    }
    path.unwrap_or_default()
        .split(':')
        .filter(|d| !d.is_empty())
        .any(|d| runnable(&Path::new(d).join(program)))
}

/// the argv to start, and whether it goes into a scope: on linux, through systemd-run into a scope of its own when it
/// can be, so memory pressure that kills a session's cgroup kills that session alone. The scope's start execs the
/// command in place: the pid, its session and its terminal are the command's
fn argv(s: &Spawn, scope: Option<&[String]>, cwd: &Path) -> (Vec<String>, bool) {
    #[cfg(target_os = "linux")]
    if let Some(flags) = scope {
        let path = s
            .env
            .iter()
            .rev()
            .find(|(k, _)| k == "PATH")
            .map(|(_, v)| v.clone())
            .or_else(|| std::env::var("PATH").ok());
        if found(&s.argv[0], path.as_deref(), cwd) {
            let mut out = vec!["systemd-run".to_string()];
            out.extend(flags.iter().cloned());
            out.extend(["--", "/bin/sh", "-c", IN_SCOPE, "sh"].map(String::from));
            out.extend(s.argv.iter().cloned());
            return (out, true);
        }
    }
    let _ = (scope, cwd);
    (s.argv.clone(), false)
}

/// the command in a scope of its own where one can be made, else as it is
pub fn spawn(s: &Spawn) -> io::Result<(Vec<Reader>, Writer, Control)> {
    #[cfg(target_os = "linux")]
    if let Some(flags) = scope_args() {
        match start(s, Some(&flags))? {
            Started::Yes(r) => return Ok(r),
            Started::NoScope { why, slow: false } => scope_failed(&why),
            Started::NoScope { why, slow: true } => crate::server::log(&format!(
                "a session's scope was slow to start, so it shares delishd's cgroup: {why}"
            )),
        }
    }
    match start(s, None)? {
        Started::Yes(r) => Ok(r),
        Started::NoScope { why, .. } => Err(io::Error::other(why)),
    }
}

/// how long a scope may take to start before the command starts without one
#[cfg(target_os = "linux")]
const SCOPE_WITHIN: Duration = Duration::from_secs(2);

enum Started {
    Yes((Vec<Reader>, Writer, Control)),
    /// the scope failed to start, or was slow to, and why: nothing of the command ran
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    NoScope {
        why: String,
        slow: bool,
    },
}

/// a pty for the streams the client has a terminal for, and none when it has none; a pipe for each of the others
fn start(s: &Spawn, scope: Option<&[String]>) -> io::Result<Started> {
    let ttys = [s.stdin_tty, s.stdout_tty, s.stderr_tty];
    let pty = if ttys.contains(&true) {
        Some(openpty(s.size).map_err(|e| io::Error::new(e.kind(), format!("no pty for it: {e}")))?)
    } else {
        None
    };

    let cwd = if !s.cwd.is_empty() && Path::new(&s.cwd).is_dir() {
        s.cwd.clone().into()
    } else {
        crate::sock::home()
    };
    let (argv, scoped) = argv(s, scope, &cwd);
    // the scope's start says on one pipe that the command is in it, and waits on the other to exec it
    let status = if scoped {
        Some((pipe()?, pipe()?))
    } else {
        None
    };
    let fds = status
        .as_ref()
        .map(|((_, said), (go, _))| (said.as_raw_fd(), go.as_raw_fd()));
    let mut cmd = Command::new(&argv[0]);
    cmd.args(&argv[1..]);
    cmd.current_dir(&cwd);
    cmd.envs(s.env.iter().map(|(k, v)| (k, v)));
    if pty.is_some() {
        // the terminal the command sees is delish's own screen, whatever the client's terminal is
        cmd.env("TERM", "xterm-256color")
            .env("COLORTERM", "truecolor");
    }

    let slave = |pty: &Option<(OwnedFd, OwnedFd)>| -> io::Result<Stdio> {
        Ok(Stdio::from(
            pty.as_ref()
                .expect("a pty for a terminal stream")
                .1
                .try_clone()?,
        ))
    };
    let mut input = None;
    if s.stdin_tty {
        cmd.stdin(slave(&pty)?);
    } else {
        let (read, write) = pipe()?;
        cmd.stdin(read);
        input = Some(File::from(OwnedFd::from(write)));
    }
    let (mut out_pipe, mut err_pipe) = (None, None);
    if s.stdout_tty {
        cmd.stdout(slave(&pty)?);
    } else {
        let (read, write) = pipe()?;
        cmd.stdout(write);
        out_pipe = Some(File::from(OwnedFd::from(read)));
    }
    if s.stderr_tty {
        cmd.stderr(slave(&pty)?);
    } else {
        let (read, write) = pipe()?;
        cmd.stderr(write);
        err_pipe = Some(File::from(OwnedFd::from(read)));
    }
    // its own session, so it and what it starts end together, and with a pty, that as its controlling terminal: job
    // control, ^C and SIGWINCH reach it as they would from a terminal window. the fd is the first stream on the pty
    let ctty = ttys.iter().position(|&t| t).map(|fd| fd as i32);
    unsafe {
        cmd.pre_exec(move || {
            // the server blocks its stop signals for the thread that takes them: a command starts with none blocked,
            // so a closed terminal's hangup reaches it
            let mut none: libc::sigset_t = std::mem::zeroed();
            libc::sigemptyset(&mut none);
            libc::sigprocmask(libc::SIG_SETMASK, &none, std::ptr::null_mut());
            if libc::setsid() < 0 {
                return Err(io::Error::last_os_error());
            }
            if let Some(fd) = ctty
                && libc::ioctl(fd, libc::TIOCSCTTY as _, 0) < 0
            {
                return Err(io::Error::last_os_error());
            }
            // copied above 4 first, so neither is overwritten by the other's dup2 whatever fds they had
            if let Some((said, go)) = fds {
                let said = libc::fcntl(said, libc::F_DUPFD, 10);
                let go = libc::fcntl(go, libc::F_DUPFD, 10);
                if said < 0 || go < 0 || libc::dup2(said, 3) < 0 || libc::dup2(go, 4) < 0 {
                    return Err(io::Error::last_os_error());
                }
                libc::close(said);
                libc::close(go);
            }
            Ok(())
        });
    }
    #[cfg_attr(not(target_os = "linux"), allow(unused_mut))]
    let mut child = starting(|| cmd.spawn())?;
    // the slave's copies go with the command: once the child's are gone too, a read of the master ends
    drop(cmd);
    let master = pty.map(|(master, _slave)| File::from(master));
    #[cfg(target_os = "linux")]
    if let Some(((read, said), (go_read, mut go))) = status {
        drop((said, go_read));
        let word = in_scope(read);
        if word == Word::Said && go.write_all(b"\n").is_ok() {
            drop(go);
        } else {
            drop(go);
            let _ = child.kill();
            let _ = child.wait();
            let stderr = if s.stderr_tty {
                master.as_ref()
            } else {
                err_pipe.as_ref()
            };
            let said = stderr.map(said_already).unwrap_or_default();
            let why = match word {
                Word::Late => format!("no word within {}s", SCOPE_WITHIN.as_secs()),
                _ if said.is_empty() => "systemd-run said nothing".into(),
                _ => said,
            };
            return Ok(Started::NoScope {
                why,
                slow: word == Word::Late,
            });
        }
    }
    #[cfg(not(target_os = "linux"))]
    let _ = status;

    let stop = Arc::new(AtomicBool::new(false));
    let reader = |file, stderr| Reader {
        file,
        stop: stop.clone(),
        stderr,
    };
    let mut readers = Vec::new();
    // the terminal's bytes go back on the client's terminal: its stdout when that is one, else its stderr
    if let Some(m) = &master {
        readers.push(reader(m.try_clone()?, !s.stdout_tty));
    }
    readers.extend(out_pipe.map(|f| reader(f, false)));
    readers.extend(err_pipe.map(|f| reader(f, true)));
    let writer = Writer(match input {
        Some(pipe) => Some(pipe),
        None => master.as_ref().map(File::try_clone).transpose()?,
    });
    let pid = child.id() as i32;
    let done = Arc::new(AtomicBool::new(false));
    LIVE.lock().unwrap().push((pid, done.clone()));
    Ok(Started::Yes((
        readers,
        writer,
        Control {
            master,
            pid,
            child: Mutex::new(Some(child)),
            done,
            stop,
        },
    )))
}

#[cfg(target_os = "linux")]
#[derive(Debug, PartialEq)]
enum Word {
    /// the command is in its scope
    Said,
    /// the scope's start ended without saying so
    Ended,
    /// nothing within `SCOPE_WITHIN`
    Late,
}

/// what the scope's start said within `SCOPE_WITHIN`
#[cfg(target_os = "linux")]
fn in_scope(read: std::io::PipeReader) -> Word {
    let mut fd = libc::pollfd {
        fd: read.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    let until = Instant::now() + SCOPE_WITHIN;
    loop {
        let left = until.saturating_duration_since(Instant::now()).as_millis() as i32;
        match unsafe { libc::poll(&mut fd, 1, left) } {
            0 => return Word::Late,
            n if n < 0 && io::Error::last_os_error().kind() == io::ErrorKind::Interrupted => {
                continue;
            }
            n if n < 0 => return Word::Ended,
            _ => break,
        }
    }
    let mut byte = [0u8];
    match (&read).read(&mut byte) {
        Ok(1) => Word::Said,
        _ => Word::Ended,
    }
}

/// what a command that ended at its start wrote, for the log: one line of what is there to read now
#[cfg(target_os = "linux")]
fn said_already(f: &File) -> String {
    let mut fd = libc::pollfd {
        fd: f.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    if unsafe { libc::poll(&mut fd, 1, 100) } <= 0 {
        return String::new();
    }
    let mut buf = [0u8; 512];
    let n = (&*f).read(&mut buf).unwrap_or(0);
    let text = String::from_utf8_lossy(&buf[..n]);
    text.lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or_default()
        .trim()
        .to_string()
}

impl Read for Reader {
    /// a read that waits a tenth of a second at a time, so a stop ends it even with nothing to read
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            if self.stop.load(Ordering::SeqCst) {
                return Ok(0);
            }
            let mut fd = libc::pollfd {
                fd: self.file.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            if unsafe { libc::poll(&mut fd, 1, 100) } == 0 {
                continue;
            }
            return match self.file.read(buf) {
                // linux ends a master whose slave is closed with EIO rather than a 0
                Err(e) if e.raw_os_error() == Some(libc::EIO) => Ok(0),
                r => r,
            };
        }
    }
}

impl Writer {
    /// the end of the command's stdin, when it is a pipe; a pty's has no end but its close
    pub fn close(&mut self) {
        self.0 = None;
    }
}

impl Write for Writer {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self.0.as_mut() {
            Some(f) => f.write(buf),
            None => Err(io::ErrorKind::BrokenPipe.into()),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.as_mut().map_or(Ok(()), |f| f.flush())
    }
}

impl Control {
    pub fn resize(&self, size: Size) -> io::Result<()> {
        let Some(master) = &self.master else {
            return Ok(());
        };
        let ws = winsize(size);
        if unsafe { libc::ioctl(master.as_raw_fd(), libc::TIOCSWINSZ as _, &ws) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    /// the directory of the terminal's foreground process group, or of the command itself on pipes; none once it is
    /// gone or where the system will not say
    pub fn cwd(&self) -> Option<String> {
        if self.done.load(Ordering::SeqCst) {
            return None;
        }
        let front = self
            .master
            .as_ref()
            .map(|m| unsafe { libc::tcgetpgrp(m.as_raw_fd()) })
            .filter(|p| *p > 0)
            .unwrap_or(self.pid);
        cwd_of(front).or_else(|| cwd_of(self.pid))
    }

    /// the exit code, or 128 + the signal that ended it, as a shell reports one
    pub fn wait(&self) -> io::Result<i32> {
        let mut child = self
            .child
            .lock()
            .unwrap()
            .take()
            .ok_or_else(|| io::Error::other("already waited"))?;
        // done is said while the child is still a zombie, before the wait frees its pid for another process: what
        // reads the pid after (its cwd, a kill) never reaches one that is not this command
        let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
        while unsafe {
            libc::waitid(
                libc::P_PID,
                self.pid as libc::id_t,
                &mut info,
                libc::WEXITED | libc::WNOWAIT,
            )
        } < 0
            && io::Error::last_os_error().kind() == io::ErrorKind::Interrupted
        {}
        self.done.store(true, Ordering::SeqCst);
        let status = child.wait()?;
        LIVE.lock().unwrap().retain(|(pid, _)| *pid != self.pid);
        Ok(status
            .code()
            .unwrap_or_else(|| 128 + status.signal().unwrap_or(0)))
    }

    /// what a closed terminal does: a hangup to its session, then a kill for one that ignores it
    pub fn kill(&self) {
        unsafe { libc::kill(-self.pid, libc::SIGHUP) };
        let pid = self.pid;
        let done = self.done.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(2));
            if !done.load(Ordering::SeqCst) {
                unsafe { libc::kill(-pid, libc::SIGKILL) };
            }
        });
    }

    /// a unix pty has nothing to close beyond its fds
    pub fn close(&self) {}

    /// the readers end, though something the command left behind still holds the terminal: once they and the server
    /// let go of the master, that holder gets the hangup a closed terminal gives
    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    fn on_pipes(argv: &[&str], env: &[(&str, &str)]) -> Spawn {
        Spawn {
            size: Size { rows: 24, cols: 80 },
            login: false,
            stdin_tty: false,
            stdout_tty: false,
            stderr_tty: false,
            cwd: "/".into(),
            argv: argv.iter().map(|a| a.to_string()).collect(),
            env: env
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
        }
    }

    #[test]
    fn a_program_is_found_by_its_path_or_the_sessions_path_when_it_can_run() {
        let root = Path::new("/");
        assert!(
            found("./sh", None, Path::new("/bin")),
            "by the session's directory"
        );
        assert!(!found("./sh", None, Path::new("/etc")));
        assert!(found("bin/sh", None, Path::new("/usr")));
        assert!(found("/bin/sh", None, root));
        assert!(!found("/no/such/program", None, root));
        assert!(
            !found("/etc/hostname", None, root),
            "a file that cannot run"
        );
        assert!(!found("/bin", None, root), "a directory");
        assert!(found("sh", Some("/nowhere::/bin"), root));
        assert!(!found("sh", Some("/nowhere"), root));
        assert!(!found("sh", None, root));
    }

    #[test]
    fn a_scope_that_failed_is_not_checked_again_until_later_nor_twice_at_once() {
        let known = |args: Option<Vec<String>>, ago: Duration, checking| {
            Some(Known {
                args,
                at: Instant::now() - ago,
                checking,
            })
        };
        assert!(stale(&None), "never checked");
        assert!(!stale(&known(None, Duration::ZERO, false)), "just failed");
        assert!(stale(&known(None, RECHECK, false)));
        assert!(!stale(&known(None, RECHECK, true)), "a check under way");
        assert!(!stale(&known(Some(vec![]), RECHECK, false)), "found");
    }

    #[test]
    fn systemd_before_254_is_not_told_to_leave_dollars_alone_as_it_cannot_be() {
        assert_eq!(
            systemd_version("systemd 262 (262.2-1-arch)\n+PAM +AUDIT"),
            Some(262)
        );
        assert_eq!(systemd_version("systemd 252 (252.33-1~deb12u1)"), Some(252));
        assert_eq!(systemd_version("something else"), None);
        assert!(scope_flags(254).contains(&"--expand-environment=no".to_string()));
        assert!(!scope_flags(253).iter().any(|a| a.starts_with("--expand")));
        assert!(scope_flags(249).contains(&"--slice=delish".to_string()));
    }

    #[test]
    fn a_session_is_wrapped_only_with_a_scope_to_go_in_and_a_program_that_runs() {
        let root = Path::new("/");
        let s = on_pipes(
            &["sh", "-c", "x"],
            &[("PATH", "/nowhere"), ("PATH", "/bin")],
        );
        assert_eq!(
            argv(&s, None, root),
            (vec!["sh".into(), "-c".into(), "x".into()], false)
        );
        let flags = scope_flags(262);
        let (wrapped, scoped) = argv(&s, Some(&flags), root);
        assert!(scoped);
        assert_eq!(wrapped[0], "systemd-run");
        assert_eq!(&wrapped[1..=flags.len()], &flags[..]);
        assert_eq!(
            &wrapped[flags.len() + 1..],
            ["--", "/bin/sh", "-c", IN_SCOPE, "sh", "sh", "-c", "x"],
            "the session's last PATH is the one it gets"
        );
        let missing = on_pipes(&["no-such-program"], &[]);
        assert!(
            !argv(&missing, Some(&flags), root).1,
            "a program not there fails as it would alone"
        );
    }

    /// what a session on pipes writes to stdout, and its exit code
    fn ran(started: Started) -> (String, i32) {
        let Started::Yes((readers, _w, control)) = started else {
            panic!("it did not start");
        };
        let mut out = String::new();
        for mut r in readers.into_iter().filter(|r| !r.stderr) {
            r.read_to_string(&mut out).unwrap();
        }
        (out, control.wait().unwrap())
    }

    #[test]
    fn a_session_runs_in_a_scope_of_its_own_as_given_where_systemd_makes_them() {
        let Ok(flags) = probe() else {
            eprintln!("no user systemd to make scopes here: nothing to check");
            return;
        };
        let cgroup = on_pipes(
            &[
                "/bin/sh",
                "-c",
                "cat /proc/self/cgroup; echo '$$ %n ${X}'; for fd in 3 4; do if (true >&$fd) 2>/dev/null; then echo $fd open; else echo $fd closed; fi; done",
            ],
            &[],
        );
        let (one, code) = ran(start(&cgroup, Some(&flags)).unwrap());
        assert_eq!(code, 0);
        assert!(one.contains("/delish.slice/run-"), "{one:?}");
        assert!(
            one.contains("\n$$ %n ${X}\n"),
            "the command changed: {one:?}"
        );
        assert!(
            one.ends_with("\n3 closed\n4 closed\n"),
            "the scope's pipes left open in the command: {one:?}"
        );
        let (two, _) = ran(start(&cgroup, Some(&flags)).unwrap());
        let unit = |o: &str| o.lines().next().unwrap_or_default().to_string();
        assert_ne!(unit(&one), unit(&two), "each its own scope");
        let missing = on_pipes(&["no-such-program"], &[]);
        assert_eq!(
            spawn(&missing).err().map(|e| e.kind()),
            Some(io::ErrorKind::NotFound)
        );
    }

    #[test]
    fn a_scope_that_fails_to_start_says_why_and_nothing_of_the_command_runs() {
        let Ok(mut flags) = probe() else {
            eprintln!("no user systemd to make scopes here: nothing to check");
            return;
        };
        let dir = std::env::temp_dir().join(format!("delish-scope-fail-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mark = dir.join("ran");
        flags.push("--property=NoSuchProperty=1".into());
        let touch = on_pipes(&["/bin/touch", mark.to_str().unwrap()], &[]);
        let Started::NoScope { why, slow: false } = start(&touch, Some(&flags)).unwrap() else {
            panic!("it started in a scope that cannot be made");
        };
        assert!(why.contains("NoSuchProperty"), "{why:?}");
        assert!(!mark.exists(), "the command ran though its scope failed");
        let (_, code) = ran(start(&touch, None).unwrap());
        assert_eq!(code, 0);
        assert!(mark.exists(), "without a scope it runs");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// the terminals a process holds beyond its stdin, stdout and stderr, from /proc
    fn others(pid: i32) -> Vec<String> {
        // a scope's start is a shell until it execs the command, and its `read <&4` has the terminal on fd 10 meanwhile
        let until = Instant::now() + Duration::from_secs(10);
        // comm, not exe: a multi-call coreutils or busybox is one binary for every command
        while !std::fs::read_to_string(format!("/proc/{pid}/comm"))
            .is_ok_and(|c| c.trim() == "sleep")
        {
            assert!(Instant::now() < until, "command {pid} never became sleep");
            std::thread::sleep(Duration::from_millis(10));
        }
        let dir = std::fs::read_dir(format!("/proc/{pid}/fd")).unwrap_or_else(|e| {
            panic!("command {pid} ended before its fds were read, though it sleeps a minute: {e}")
        });
        dir.flatten()
            .filter(|e| {
                e.file_name()
                    .to_str()
                    .and_then(|n| n.parse::<u32>().ok())
                    .is_some_and(|n| n > 2)
            })
            .filter_map(|e| std::fs::read_link(e.path()).ok())
            .map(|l| l.to_string_lossy().into_owned())
            .filter(|l| l.starts_with("/dev/ptmx") || l.starts_with("/dev/pts/"))
            .collect()
    }

    #[test]
    fn a_command_started_beside_others_holds_no_other_sessions_terminal() {
        let spawn_on_pty = Spawn {
            size: Size { rows: 24, cols: 80 },
            login: false,
            stdin_tty: true,
            stdout_tty: true,
            stderr_tty: true,
            cwd: "/".into(),
            // outlives the starting, so each is still there to look at; killed at the end
            argv: vec!["sleep".into(), "60".into()],
            env: Vec::new(),
        };
        /// kills and reaps every command started, the test passing or failing
        struct Started(Vec<(Vec<Reader>, Writer, Control)>);
        impl Drop for Started {
            fn drop(&mut self) {
                for (_, _, c) in &self.0 {
                    c.kill();
                }
                for (_, _, c) in &self.0 {
                    let _ = c.wait();
                }
            }
        }
        let mut started = Started(Vec::new());
        let mut failed = Vec::new();
        let threads: Vec<_> = (0..8)
            .map(|_| {
                let s = spawn_on_pty.clone();
                std::thread::spawn(move || (0..25).map(|_| spawn(&s)).collect::<Vec<_>>())
            })
            .collect();
        // every thread joined before anything is asserted, so what each started is killed whatever happened
        let mut panicked = 0;
        for t in threads {
            match t.join() {
                Ok(results) => {
                    for r in results {
                        match r {
                            Ok(c) => started.0.push(c),
                            Err(e) => failed.push(e.to_string()),
                        }
                    }
                }
                Err(_) => panicked += 1,
            }
        }
        assert_eq!(panicked, 0, "threads that panicked starting commands");
        assert!(
            failed.is_empty(),
            "{} commands did not start: {failed:?}",
            failed.len()
        );
        let held: Vec<(i32, Vec<String>)> = started
            .0
            .iter()
            .map(|(_, _, c)| (c.pid, others(c.pid)))
            .filter(|(_, o)| !o.is_empty())
            .collect();
        let started = started.0.len();
        assert!(
            held.is_empty(),
            "{} of {} commands hold another session's terminal: {held:?}",
            held.len(),
            started
        );
    }
}
