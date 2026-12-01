#![cfg(unix)]

use std::fs::File;
use std::io::Write;
use std::os::fd::FromRawFd;
use std::path::PathBuf;
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

struct Server {
    child: Child,
    home: PathBuf,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.home);
    }
}

fn server(name: &str) -> Server {
    let home = std::env::temp_dir().join(format!("delish-e2e-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    let child = Command::new(env!("CARGO_BIN_EXE_delishd"))
        .env("HOME", &home)
        .env("DELISH_SOCKET", home.join("s.sock"))
        .spawn()
        .unwrap();
    let end = Instant::now() + Duration::from_secs(5);
    while !home.join("s.sock").exists() && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(20));
    }
    Server { child, home }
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
    let mut child = Command::new(env!("CARGO_BIN_EXE_delish"))
        .arg("run")
        .arg("--")
        .args(argv)
        .env("HOME", &s.home)
        .env("DELISH_SOCKET", s.home.join("s.sock"))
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
    let home = std::env::temp_dir().join(format!("delish-e2e-upgrade-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    let link = home.join("delishd");
    std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_delishd"), &link).unwrap();
    let mut child = Command::new(&link)
        .env("HOME", &home)
        .env("DELISH_SOCKET", home.join("s.sock"))
        .env("DELISH_UPGRADE_CHECK", "1")
        .spawn()
        .unwrap();
    let end = Instant::now() + Duration::from_secs(5);
    while !home.join("s.sock").exists() && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(20));
    }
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
        let mut c = Command::new(env!("CARGO_BIN_EXE_delish"))
            .args(["run", "--", "sh", "-c", script])
            .env("HOME", &s.home)
            .env("DELISH_SOCKET", s.home.join("s.sock"))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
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

    unsafe { libc::kill(s.child.id() as i32, libc::SIGTERM) };
    let status = s.child.wait().unwrap();
    assert_eq!(status.code(), Some(0), "a stop is not a failure");
    let end = Instant::now() + Duration::from_secs(5);
    while (alive(quiet_pid) || alive(stubborn_pid)) && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(
        !alive(quiet_pid),
        "a quiet command on pipes outlived its server"
    );
    assert!(
        !alive(stubborn_pid),
        "a command ignoring the hangup outlived its server"
    );
    let _ = quiet.wait();
    let _ = stubborn.wait();
}
