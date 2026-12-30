#![cfg(unix)]

use std::fs::File;
use std::io::Write;
use std::os::fd::FromRawFd;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::time::{Duration, Instant};

struct Server {
    child: Child,
    home: PathBuf,
}

impl Drop for Server {
    fn drop(&mut self) {
        if std::thread::panicking() {
            let log =
                std::fs::read_to_string(self.home.join(".delish/delishd.log")).unwrap_or_default();
            eprintln!("--- delishd's log\n{log}");
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.home);
    }
}

fn until(what: &str, secs: u64, mut f: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(secs);
    while !f() {
        assert!(Instant::now() < end, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// a home of its own, with a config that keeps its `delishd` off the network
fn home(name: &str) -> PathBuf {
    let home = std::env::temp_dir().join(format!("delish-e2e-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(home.join(".delish")).unwrap();
    std::fs::write(
        home.join(".delish/config"),
        format!("listen 127.0.0.1:0\nmdns off\nname {name}\n"),
    )
    .unwrap();
    home
}

/// `delishd` started and answering on its socket
fn start(program: &Path, home: &Path, extra: &[(&str, &str)]) -> Child {
    let mut cmd = Command::new(program);
    cmd.env("HOME", home)
        .env("DELISH_SOCKET", home.join("s.sock"))
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    for (k, v) in extra {
        cmd.env(k, v);
    }
    let child = cmd.spawn().unwrap();
    until("delishd listening", 10, || {
        home.join("s.sock").exists()
            && std::fs::read_to_string(home.join(".delish/delishd.log"))
                .is_ok_and(|log| log.contains("for other hosts"))
    });
    child
}

fn server(name: &str) -> Server {
    let home = home(name);
    let child = start(Path::new(env!("CARGO_BIN_EXE_delishd")), &home, &[]);
    Server { child, home }
}

fn delish(s: &Server) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_delish"));
    c.env("HOME", &s.home)
        .env("DELISH_SOCKET", s.home.join("s.sock"));
    c
}

fn list(s: &Server) -> String {
    let out = delish(s).arg("list").stdin(Stdio::null()).output().unwrap();
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn text(o: &Output) -> String {
    format!(
        "exit {:?}\nstdout: {}\nstderr: {}",
        o.status.code(),
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

/// a client that ends on its own, or fails the test
fn finish(c: &mut Child, what: &str) -> ExitStatus {
    let mut status = None;
    until(what, 15, || {
        status = c.try_wait().unwrap();
        status.is_some()
    });
    status.unwrap()
}

/// a terminal, for a client stream that is one
fn terminal() -> (File, File) {
    let (mut m, mut s) = (-1, -1);
    let made = unsafe {
        libc::openpty(
            &mut m,
            &mut s,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    assert_eq!(made, 0);
    unsafe { (File::from_raw_fd(m), File::from_raw_fd(s)) }
}

fn run(s: &Server, input: Option<&[u8]>, stderr: Stdio, argv: &[&str]) -> (Output, Duration) {
    let started = Instant::now();
    let mut child = delish(s)
        .arg("run")
        .arg("--")
        .args(argv)
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(stderr)
        .spawn()
        .unwrap();
    if let Some(bytes) = input {
        child.stdin.take().unwrap().write_all(bytes).unwrap();
    }
    let out = child.wait_with_output().unwrap();
    (out, started.elapsed())
}

#[test]
fn piped_stdin_reaches_its_end_and_is_not_echoed() {
    let s = server("stdin");
    let (out, took) = run(&s, Some(b"one\ntwo"), Stdio::piped(), &["cat"]);
    assert!(
        took < Duration::from_secs(10),
        "the command never saw the end of its input"
    );
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(out.stdout, b"one\ntwo");
}

#[test]
fn output_to_a_pipe_is_byte_for_byte_and_the_exit_code_comes_back() {
    let s = server("stdout");
    let (out, _) = run(
        &s,
        None,
        Stdio::piped(),
        &["sh", "-c", "printf 'x\\ny\\n\\377'; exit 9"],
    );
    assert_eq!(out.status.code(), Some(9));
    assert_eq!(out.stdout, b"x\ny\n\xff");
}

#[test]
fn stderr_comes_back_on_the_clients_stderr() {
    let s = server("stderr");
    let (out, _) = run(
        &s,
        None,
        Stdio::piped(),
        &["sh", "-c", "echo out; echo err >&2; exit 4"],
    );
    assert_eq!(out.status.code(), Some(4));
    assert_eq!(out.stdout, b"out\n");
    assert_eq!(out.stderr, b"err\n");
}

#[test]
fn a_client_with_no_terminal_gives_the_command_none() {
    let s = server("noterminal");
    let (out, _) = run(
        &s,
        None,
        Stdio::piped(),
        &[
            "sh",
            "-c",
            "[ -t 0 ] || [ -t 1 ] || [ -t 2 ] || echo none; tty",
        ],
    );
    assert_eq!(out.stdout, b"none\nnot a tty\n");
}

#[test]
fn a_stream_on_a_terminal_puts_the_command_on_one_and_the_rest_on_pipes() {
    let s = server("someterminal");
    let (_master, slave) = terminal();
    let (out, _) = run(
        &s,
        None,
        Stdio::from(slave),
        &[
            "sh",
            "-c",
            "[ -t 2 ] && [ ! -t 1 ] && echo stderr-on-a-terminal",
        ],
    );
    assert_eq!(out.stdout, b"stderr-on-a-terminal\n");
}

#[test]
fn a_background_job_holding_the_terminal_neither_keeps_the_session_nor_survives_it() {
    let s = server("background");
    let pid_file = s.home.join("bg.pid");
    let script = format!(
        "sleep 60 2>&1 & echo $! > {}; echo started",
        pid_file.display()
    );
    let (_master, slave) = terminal();
    let (out, took) = run(&s, None, Stdio::from(slave), &["sh", "-c", &script]);
    assert_eq!(out.stdout, b"started\n");
    assert!(
        took < Duration::from_secs(8),
        "the session waited {took:?} on a background job"
    );
    let pid: i32 = std::fs::read_to_string(&pid_file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let end = Instant::now() + Duration::from_secs(5);
    while unsafe { libc::kill(pid, 0) } == 0 && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(
        unsafe { libc::kill(pid, 0) } != 0,
        "the background job outlived its terminal"
    );
}

#[test]
fn with_stdout_redirected_the_terminals_bytes_go_to_the_clients_stderr() {
    let s = server("redirected");
    let (mut master, slave) = terminal();
    // read while the client runs: macOS drops what a pty holds once its last user closes it
    let seen = std::thread::spawn(move || {
        use std::io::Read;
        let mut seen = Vec::new();
        let mut buf = [0u8; 64];
        while let Ok(n) = master.read(&mut buf) {
            if n == 0 {
                break;
            }
            seen.extend_from_slice(&buf[..n]);
            if String::from_utf8_lossy(&seen).contains("err") {
                break;
            }
        }
        seen
    });
    let (out, _) = run(
        &s,
        None,
        Stdio::from(slave),
        &["sh", "-c", "echo out; echo err >&2"],
    );
    assert_eq!(out.stdout, b"out\n");
    assert!(
        String::from_utf8_lossy(&seen.join().unwrap()).contains("err"),
        "stderr did not reach the client's terminal"
    );
}

/// a delishd started through a link, the way a service starts it through the shim on PATH: once the link names a
/// program of another version, it logs that once, with what moves it, and keeps running
#[test]
fn a_delishd_says_once_that_another_version_is_installed_and_keeps_running() {
    let home = home("upgrade");
    let link = home.join("delishd");
    std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_delishd"), &link).unwrap();
    let mut child = start(&link, &home, &[("DELISH_UPGRADE_CHECK", "1")]);
    let newer = home.join("newer");
    std::fs::write(&newer, "#!/bin/sh\necho 99.0.0\n").unwrap();
    std::fs::set_permissions(&newer, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    std::fs::remove_file(&link).unwrap();
    std::os::unix::fs::symlink(&newer, &link).unwrap();

    let log = home.join(".delish").join("delishd.log");
    let said = |log: &std::path::Path| {
        std::fs::read_to_string(log)
            .unwrap_or_default()
            .matches("delishd 99.0.0 is installed")
            .count()
    };
    let end = Instant::now() + Duration::from_secs(10);
    while said(&log) == 0 {
        assert!(
            Instant::now() < end,
            "it did not say a new version is installed"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    std::thread::sleep(Duration::from_millis(2500));
    assert_eq!(said(&log), 1, "it said so more than once");
    assert!(child.try_wait().unwrap().is_none(), "it stopped running");
    let _ = child.kill();
    let _ = child.wait();
    let _ = std::fs::remove_dir_all(&home);
}

fn alive(pid: i32) -> bool {
    // a zombie still answers kill: one that is a zombie has ended all the same
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok();
    match stat {
        Some(s) => !s
            .rsplit(')')
            .next()
            .unwrap_or("")
            .trim_start()
            .starts_with('Z'),
        None => (unsafe { libc::kill(pid, 0) }) == 0,
    }
}

#[test]
fn a_stopped_server_hangs_up_a_command_on_pipes_and_one_that_ignores_the_hangup() {
    use std::io::{BufRead, BufReader};
    let mut s = server("stop");
    let client = |script: &str| {
        let mut c = delish(&s)
            .args(["run", "--", "sh", "-c", script])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        BufReader::new(c.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        (c, line.trim().parse::<i32>().unwrap())
    };
    // no terminal anywhere, so nothing but the server can end them
    let (mut quiet, quiet_pid) = client("echo $$; exec sleep 300");
    let (mut stubborn, stubborn_pid) = client("trap '' HUP; echo $$; while :; do sleep 1; done");
    assert!(alive(quiet_pid) && alive(stubborn_pid));

    let stopped = Instant::now();
    unsafe { libc::kill(s.child.id() as i32, libc::SIGTERM) };
    let status = s.child.wait().unwrap();
    assert_eq!(status.code(), Some(0), "a stop is not a failure");
    until("both commands to end", 10, || {
        !alive(quiet_pid) && !alive(stubborn_pid)
    });
    assert!(
        stopped.elapsed() >= Duration::from_secs(2),
        "the command that ignores the hangup ended before the kill"
    );
    assert_eq!(finish(&mut quiet, "the quiet client").code(), Some(129));
    assert_eq!(
        finish(&mut stubborn, "the stubborn client").code(),
        Some(129)
    );
}

#[test]
fn a_running_local_session_is_listed_with_its_name_and_pipes() {
    let s = server("listed");
    let mut c = delish(&s)
        .args(["join", "gumbo", "--", "sleep 300"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    until("gumbo listed", 10, || {
        list(&s)
            .lines()
            .any(|l| l.starts_with("gumbo") && l.contains("sleep 300") && l.contains("(pipes)"))
    });
    let _ = c.kill();
    let _ = c.wait();
}

#[test]
fn close_ends_a_session_and_its_client_exits_129() {
    let s = server("close");
    let mut c = delish(&s)
        .args(["join", "gumbo", "--", "sleep 300"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    until("gumbo listed", 10, || list(&s).contains("gumbo"));
    let closed = delish(&s)
        .args(["close", "gumbo"])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(closed.status.success(), "{}", text(&closed));
    assert_eq!(finish(&mut c, "the client to end").code(), Some(129));
    let mut said = String::new();
    std::io::Read::read_to_string(&mut c.stderr.take().unwrap(), &mut said).unwrap();
    assert!(said.contains("gumbo was closed"), "{said}");
    until("gumbo gone", 10, || !list(&s).contains("gumbo"));
}

#[test]
fn a_name_already_taken_is_refused_with_a_command_and_joined_without_one() {
    let s = server("taken");
    let mut first = delish(&s)
        .args(["join", "gumbo", "--", "sleep 300"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    until("gumbo listed", 10, || list(&s).contains("gumbo"));
    let second = delish(&s)
        .args(["join", "gumbo", "--", "true"])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(second.status.code(), Some(255), "{}", text(&second));
    let said = String::from_utf8_lossy(&second.stderr);
    assert!(said.contains("gumbo is open on taken"), "{}", text(&second));
    let joined = delish(&s)
        .args(["join", "gumbo"])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(joined.status.code(), Some(255), "{}", text(&joined));
    assert!(
        String::from_utf8_lossy(&joined.stderr).contains("gumbo already has its client"),
        "joined, and a session on pipes takes one client: {}",
        text(&joined)
    );
    assert_eq!(list(&s).matches("gumbo").count(), 1, "no second gumbo");
    let _ = first.kill();
    let _ = first.wait();
}

#[test]
fn rename_refuses_a_name_in_use_and_renames_to_a_free_one() {
    let s = server("rename");
    let mut opened: Vec<_> = ["gumbo", "okra"]
        .iter()
        .map(|n| {
            delish(&s)
                .args(["join", n, "--", "sleep 300"])
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap()
        })
        .collect();
    until("both listed", 10, || {
        let l = list(&s);
        l.contains("gumbo") && l.contains("okra")
    });
    let rename = |args: &[&str]| {
        delish(&s)
            .arg("rename")
            .args(args)
            .stdin(Stdio::null())
            .output()
            .unwrap()
    };
    let taken = rename(&["gumbo", "okra"]);
    assert_eq!(taken.status.code(), Some(1), "{}", text(&taken));
    assert!(
        text(&taken).contains("okra is open on rename"),
        "{}",
        text(&taken)
    );
    let missing = rename(&["bisque", "chowder"]);
    assert_eq!(missing.status.code(), Some(1), "{}", text(&missing));
    let renamed = rename(&["gumbo@.", "bisque"]);
    assert!(renamed.status.success(), "{}", text(&renamed));
    assert!(
        text(&renamed).contains("renamed gumbo to bisque"),
        "{}",
        text(&renamed)
    );
    until("bisque listed in gumbo's place", 10, || {
        let l = list(&s);
        l.contains("bisque") && !l.contains("gumbo")
    });
    for c in &mut opened {
        let _ = c.kill();
        let _ = c.wait();
    }
}

#[test]
fn the_login_shell_runs_a_command_with_its_exact_output_and_exit_code() {
    let s = server("shell");
    let out = delish(&s)
        .args(["join", "--", "printf 'a\\nb\\n'; echo err >&2; exit 5"])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(5), "{}", text(&out));
    assert_eq!(out.stdout, b"a\nb\n");
    assert_eq!(out.stderr, b"err\n");
}

fn hosts_of(s: &Server) -> String {
    let out = delish(s).args(["host", "list"]).output().unwrap();
    assert!(out.status.success(), "{}", text(&out));
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[test]
fn host_add_adds_and_replaces_by_name_or_key_and_host_remove_removes_by_name_or_key() {
    let s = server("hostfile");
    let key = |n: u8| iroh::SecretKey::from_bytes(&[n; 32]).public().to_string();
    let add = |args: &[&str]| {
        delish(&s)
            .args(["host", "add"])
            .args(args)
            .output()
            .unwrap()
    };
    let remove = |which: &str| delish(&s).args(["host", "rem", which]).output().unwrap();
    assert_eq!(hosts_of(&s), "");
    assert!(add(&["glass", &key(1)]).status.success());
    assert!(add(&["felt", &key(2), "felt.lan:7392"]).status.success());
    assert_eq!(
        hosts_of(&s),
        format!("glass {}\nfelt {} felt.lan:7392\n", key(1), key(2))
    );
    assert!(add(&["glass", &key(3)]).status.success(), "same name");
    assert!(add(&["metal", &key(2)]).status.success(), "same key");
    assert_eq!(
        hosts_of(&s),
        format!("glass {}\nmetal {}\n", key(3), key(2))
    );
    let bad = add(&["my host", &key(4)]);
    assert_eq!(bad.status.code(), Some(2), "{}", text(&bad));
    let bad = add(&["wood", &key(4), "a b"]);
    assert_eq!(bad.status.code(), Some(2), "{}", text(&bad));
    let bad = add(&["wood", "not-a-key"]);
    assert_eq!(bad.status.code(), Some(2), "{}", text(&bad));
    assert!(remove("glass").status.success(), "by name");
    assert!(remove(&key(2)).status.success(), "by key");
    assert_eq!(hosts_of(&s), "");
    assert_eq!(remove("glass").status.code(), Some(2));
    for gone in [
        "hosts",
        "trust",
        "forget",
        "authorize",
        "revoke",
        "unpeer",
        "key",
        "peer",
        "tidy",
    ] {
        let out = delish(&s).arg(gone).stdin(Stdio::null()).output().unwrap();
        assert!(!out.status.success(), "{gone} is still a command");
    }
}

/// what a client on `master` has drawn, read on a thread into a screen the test can look at
fn screen_of(
    master: &File,
    rows: u16,
    cols: u16,
) -> std::sync::Arc<std::sync::Mutex<vt100::Parser>> {
    screen_answering(master, rows, cols, true)
}

/// what a client asks its terminal before a session
const KITTY_ASK: &[u8] = b"\x1b[?u\x1b[c";

/// a terminal of `rows` by `cols` on `master`, which answers the device attributes a client asks for, with the kitty
/// keyboard's flags before them when it has `kitty`
fn screen_answering(
    master: &File,
    rows: u16,
    cols: u16,
    kitty: bool,
) -> std::sync::Arc<std::sync::Mutex<vt100::Parser>> {
    let size = libc::winsize {
        ws_row: rows,
        ws_col: cols,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    unsafe {
        libc::ioctl(
            std::os::fd::AsRawFd::as_raw_fd(master),
            libc::TIOCSWINSZ,
            &size,
        )
    };
    let parser = std::sync::Arc::new(std::sync::Mutex::new(vt100::Parser::new(
        std::num::NonZeroU16::new(rows).unwrap(),
        std::num::NonZeroU16::new(cols).unwrap(),
        0,
    )));
    let (mut reader, shared) = (master.try_clone().unwrap(), parser.clone());
    let mut writer = master.try_clone().unwrap();
    std::thread::spawn(move || {
        let mut buf = [0u8; 16 * 1024];
        while let Ok(n) = std::io::Read::read(&mut reader, &mut buf) {
            if n == 0 {
                break;
            }
            if buf[..n].windows(KITTY_ASK.len()).any(|w| w == KITTY_ASK) {
                let answer: &[u8] = if kitty {
                    b"\x1b[?0u\x1b[?62;22c"
                } else {
                    b"\x1b[?62;22c"
                };
                let _ = writer.write_all(answer);
            }
            shared.lock().unwrap().process(&buf[..n]);
        }
    });
    parser
}

#[test]
fn a_session_on_a_terminal_without_the_kitty_keyboard_is_refused_before_it_is_opened() {
    let s = server("no-kitty");
    let (master, slave) = terminal();
    let screen = screen_answering(&master, 30, 120, false);
    let mut client = delish(&s)
        .args(["join", "nokitty", "--", "sleep 60"])
        .stdin(Stdio::from(slave.try_clone().unwrap()))
        .stdout(Stdio::from(slave.try_clone().unwrap()))
        .stderr(Stdio::from(slave))
        .spawn()
        .unwrap();
    let mut status = None;
    until("the client to end", 10, || {
        status = client.try_wait().unwrap();
        status.is_some()
    });
    assert_eq!(status.unwrap().code(), Some(255));
    let shown = screen.lock().unwrap().screen().contents();
    assert!(
        shown.contains("needs the kitty keyboard protocol"),
        "{shown}"
    );
    assert!(!list(&s).contains("nokitty"), "no session was opened");
    // a session not drawn on a terminal has no pane, so it needs no kitty keyboard
    let out = delish(&s)
        .args(["join", "--", "echo shell-ran"])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(text(&out).contains("shell-ran"), "{}", text(&out));
}

#[test]
fn the_pane_renames_the_session_this_client_is_on_and_names_it_in_its_title() {
    let s = server("box-rename");
    let (mut master, slave) = terminal();
    let screen = screen_of(&master, 30, 120);
    let mut client = delish(&s)
        .args(["join", "gumbo", "--", "sleep 60"])
        .stdin(Stdio::from(slave.try_clone().unwrap()))
        .stdout(Stdio::from(slave.try_clone().unwrap()))
        .stderr(Stdio::from(slave))
        .spawn()
        .unwrap();
    let shows = |what: &str| screen.lock().unwrap().screen().contents().contains(what);
    until("the session listed", 10, || list(&s).contains("gumbo"));
    std::thread::sleep(Duration::from_millis(500));
    master.write_all(b"\x1b[96;5u").unwrap();
    until("the pane", 5, || shows("<r> rename"));
    assert!(shows("gumbo on box-rename"), "the title names the session");
    master.write_all(b"r").unwrap();
    until("the name asked for", 5, || shows("rename gumbo to: _"));
    master.write_all(b"bisque\r").unwrap();
    until("renamed", 10, || {
        let l = list(&s);
        l.contains("bisque") && !l.contains("gumbo")
    });
    until("the pane says so", 5, || shows("renamed gumbo to bisque"));
    master.write_all(b"\x1b[96;5u").unwrap();
    until("Ctrl+` closes the pane", 5, || !shows("<r> rename"));
    master.write_all(b"\x1b[96;5u").unwrap();
    until("the client goes on under the new name", 5, || {
        shows("bisque on box-rename")
    });
    let _ = delish(&s).args(["close", "bisque"]).output();
    finish(&mut client, "the client ends with its session");
}

#[test]
fn zsh_in_delishs_zdotdir_reads_the_users_files_and_marks_its_prompts() {
    if Command::new("zsh").arg("-fc").arg("true").status().is_err() {
        eprintln!("no zsh here: not tested");
        return;
    }
    let root = std::env::temp_dir().join(format!("delish-zsh-{}", std::process::id()));
    let (dir, user) = (root.join("delish"), root.join("home"));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::create_dir_all(&user).unwrap();
    std::fs::write(dir.join(".zshenv"), include_str!("../src/shell/zshenv")).unwrap();
    std::fs::write(
        dir.join("marks.zsh"),
        include_str!("../src/shell/marks.zsh"),
    )
    .unwrap();
    std::fs::write(user.join(".zshenv"), "export FROM_ZSHENV=1\n").unwrap();
    std::fs::write(user.join(".zshrc"), "PS1='mine> '\n").unwrap();
    // the prompt goes to stderr, the marks of a command to stdout: one stream, in the order they were written
    let mut zsh = Command::new("sh")
        .args(["-c", "exec zsh -i 2>&1"])
        .env("HOME", &user)
        .env("ZDOTDIR", &dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    zsh.stdin
        .take()
        .unwrap()
        .write_all(b"echo $FROM_ZSHENV ${ZDOTDIR-unset}\ntrue\nfalse\nexit\n")
        .unwrap();
    let out = zsh.wait_with_output().unwrap();
    let _ = std::fs::remove_dir_all(&root);
    let all = String::from_utf8_lossy(&out.stdout);
    assert!(all.contains("1 unset"), "{all:?}");
    let marks: Vec<&str> = all
        .match_indices("\x1b]133;")
        .map(|(i, _)| {
            let rest = &all[i + 6..];
            &rest[..rest.find('\x07').unwrap()]
        })
        .collect();
    assert_eq!(
        marks,
        [
            "A", "B", "C", "D;0", "A", "B", "C", "D;0", "A", "B", "C", "D;1", "A", "B", "C"
        ],
        "{all:?}"
    );
    assert!(
        all.contains("\x1b]133;A\x07mine> \x1b]133;B\x07"),
        "{all:?}"
    );
}

#[test]
fn a_name_no_host_reached_has_is_opened_only_where_asked_while_a_host_is_out_of_reach() {
    let s = server("unreached");
    // a real key whose host never runs
    let elsewhere = home("unreached-ghost");
    let key = Command::new(env!("CARGO_BIN_EXE_delish"))
        .args(["host", "key"])
        .env("HOME", &elsewhere)
        .output()
        .unwrap();
    let ghost = String::from_utf8_lossy(&key.stdout).trim().to_string();
    let added = delish(&s)
        .args(["host", "add", "ghost", &ghost])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(added.status.success(), "{}", text(&added));
    let refused = delish(&s)
        .args(["join", "gumbo"])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(refused.status.code(), Some(255), "{}", text(&refused));
    let said = String::from_utf8_lossy(&refused.stderr);
    assert!(
        said.contains(
            "no host reached has gumbo, and ghost cannot be reached: join gumbo@. opens it here"
        ),
        "{}",
        text(&refused)
    );
    let here = delish(&s)
        .args(["join", "gumbo@.", "--", "printf here"])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&here.stdout),
        "here",
        "{}",
        text(&here)
    );
    let _ = std::fs::remove_dir_all(&elsewhere);
}

#[test]
fn unnamed_sessions_opened_at_once_on_one_host_all_open() {
    let s = server("dishes");
    let outs: Vec<Output> = std::thread::scope(|t| {
        let opens: Vec<_> = (0..8)
            .map(|_| {
                t.spawn(|| {
                    delish(&s)
                        .args(["join", "@.", "--", "sleep 1"])
                        .stdin(Stdio::null())
                        .output()
                        .unwrap()
                })
            })
            .collect();
        opens.into_iter().map(|o| o.join().unwrap()).collect()
    });
    for o in &outs {
        assert!(o.status.success(), "{}", text(o));
    }
}
