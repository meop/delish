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

/// whether the user's systemd starts scopes for this process: probed once, as `delishd` may run without one
#[cfg(target_os = "linux")]
pub fn scopes() -> bool {
    static ABLE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ABLE.get_or_init(|| {
        let mut probe = Command::new(SYSTEMD_RUN);
        probe
            .args(SCOPE)
            .arg("true")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        starting(|| probe.status()).is_ok_and(|s| s.success())
    })
}

#[cfg(target_os = "linux")]
const SYSTEMD_RUN: &str = "systemd-run";
/// a scope of its own under `delish.slice`, removed once it ends however it ended; the command as given, as
/// systemd-run would otherwise expand `$` in it
#[cfg(target_os = "linux")]
const SCOPE: [&str; 7] = [
    "--user",
    "--scope",
    "--quiet",
    "--collect",
    "--slice=delish",
    "--expand-environment=no",
    "--",
];

/// whether the session's PATH finds the program: one not found is not wrapped, so it fails as it would alone
#[cfg(target_os = "linux")]
fn found(program: &str, path: Option<&str>) -> bool {
    if program.contains('/') {
        return Path::new(program).is_file();
    }
    path.unwrap_or_default()
        .split(':')
        .filter(|d| !d.is_empty())
        .any(|d| Path::new(d).join(program).is_file())
}

/// the argv to start: on linux, through systemd-run into a scope of its own when it can be, so memory pressure that
/// kills a session's cgroup kills that session alone. systemd-run's scope execs the command in place: the pid, its
/// session and its terminal are the command's
fn argv(s: &Spawn, scoped: bool) -> Vec<String> {
    #[cfg(target_os = "linux")]
    if scoped {
        let path = s
            .env
            .iter()
            .rev()
            .find(|(k, _)| k == "PATH")
            .map(|(_, v)| v.clone())
            .or_else(|| std::env::var("PATH").ok());
        if found(&s.argv[0], path.as_deref()) {
            let mut out = vec![SYSTEMD_RUN.to_string()];
            out.extend(SCOPE.map(String::from));
            out.extend(s.argv.iter().cloned());
            return out;
        }
    }
    let _ = scoped;
    s.argv.clone()
}

/// a pty for the streams the client has a terminal for, and none when it has none; a pipe for each of the others
pub fn spawn(s: &Spawn) -> io::Result<(Vec<Reader>, Writer, Control)> {
    let ttys = [s.stdin_tty, s.stdout_tty, s.stderr_tty];
    let pty = if ttys.contains(&true) {
        Some(openpty(s.size).map_err(|e| io::Error::new(e.kind(), format!("no pty for it: {e}")))?)
    } else {
        None
    };

    #[cfg(target_os = "linux")]
    let scoped = scopes();
    #[cfg(not(target_os = "linux"))]
    let scoped = false;
    let argv = argv(s, scoped);
    let mut cmd = Command::new(&argv[0]);
    cmd.args(&argv[1..]);
    let cwd = if !s.cwd.is_empty() && Path::new(&s.cwd).is_dir() {
        s.cwd.clone().into()
    } else {
        crate::sock::home()
    };
    cmd.current_dir(cwd);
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
            Ok(())
        });
    }
    let child = starting(|| cmd.spawn())?;
    // the slave's copies go with the command: once the child's are gone too, a read of the master ends
    drop(cmd);
    let master = pty.map(|(master, _slave)| File::from(master));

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
    Ok((
        readers,
        writer,
        Control {
            master,
            pid,
            child: Mutex::new(Some(child)),
            done,
            stop,
        },
    ))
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
    fn a_program_is_found_by_its_path_or_the_sessions_path() {
        assert!(found("/bin/sh", None));
        assert!(!found("/no/such/program", None));
        assert!(found("sh", Some("/nowhere::/bin")));
        assert!(!found("sh", Some("/nowhere")));
        assert!(!found("sh", None));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_session_is_wrapped_in_a_scope_only_when_scopes_can_be_made_and_its_program_is_there() {
        let s = on_pipes(
            &["sh", "-c", "x"],
            &[("PATH", "/nowhere"), ("PATH", "/bin")],
        );
        assert_eq!(argv(&s, false), ["sh", "-c", "x"]);
        let wrapped = argv(&s, true);
        assert_eq!(wrapped[0], "systemd-run");
        assert_eq!(&wrapped[1..8], SCOPE);
        assert_eq!(
            &wrapped[8..],
            ["sh", "-c", "x"],
            "the session's last PATH is the one it gets"
        );
        let missing = on_pipes(&["no-such-program"], &[]);
        assert_eq!(
            argv(&missing, true),
            ["no-such-program"],
            "a program not there fails as it would alone"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_session_runs_in_a_scope_of_its_own_where_systemd_makes_them() {
        if !scopes() {
            eprintln!("no user systemd to make scopes here: nothing to check");
            return;
        }
        let read = |s: &Spawn| {
            let (readers, _w, control) = spawn(s).unwrap();
            let mut out = String::new();
            for mut r in readers.into_iter().filter(|r| !r.stderr) {
                r.read_to_string(&mut out).unwrap();
            }
            (out, control.wait().unwrap())
        };
        let cgroup = on_pipes(
            &["/bin/sh", "-c", "cat /proc/self/cgroup; echo '$$ %n ${X}'"],
            &[],
        );
        let (one, code) = read(&cgroup);
        assert_eq!(code, 0);
        assert!(one.contains("/delish.slice/run-"), "{one:?}");
        assert!(
            one.ends_with("\n$$ %n ${X}\n"),
            "the command changed: {one:?}"
        );
        let (two, _) = read(&cgroup);
        let unit = |o: &str| o.lines().next().unwrap_or_default().to_string();
        assert_ne!(unit(&one), unit(&two), "each its own scope");
        let missing = on_pipes(&["no-such-program"], &[]);
        assert_eq!(
            spawn(&missing).err().map(|e| e.kind()),
            Some(io::ErrorKind::NotFound)
        );
    }

    /// the terminals a process holds beyond its stdin, stdout and stderr, from /proc
    fn others(pid: i32) -> Vec<String> {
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
