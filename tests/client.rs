#![cfg(unix)]

//! The client against a server of the test's own, which speaks from a script: what the client asks, in
//! what order, and what it does with the answers.

use std::io::Write;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::thread::{self, JoinHandle};

use delish::msg::{self, Msg, Resume, Size};

type Script = Box<dyn FnOnce(&mut UnixStream) + Send>;

struct Fake {
    dir: PathBuf,
    done: JoinHandle<()>,
}

fn script(f: impl FnOnce(&mut UnixStream) + Send + 'static) -> Script {
    Box::new(f)
}

/// a server that answers its connections in turn, each from its script, after its hello
fn fake(name: &str, scripts: Vec<Script>) -> Fake {
    fake_saying(name, Msg::hello(), scripts)
}

fn fake_saying(name: &str, hello: Msg, scripts: Vec<Script>) -> Fake {
    let dir = std::env::temp_dir().join(format!("delish-client-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let listener = UnixListener::bind(dir.join("s.sock")).unwrap();
    let done = thread::spawn(move || {
        for s in scripts {
            let (mut c, _) = listener.accept().unwrap();
            msg::write(&mut c, &hello).unwrap();
            s(&mut c);
        }
    });
    Fake { dir, done }
}

impl Fake {
    fn delish(&self, args: &[&str], input: Option<&[u8]>) -> Output {
        let mut child = Command::new(env!("CARGO_BIN_EXE_delish"))
            .args(args)
            .env("HOME", &self.dir)
            .env("DELISH_SOCKET", self.dir.join("s.sock"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        if let Some(i) = input {
            stdin.write_all(i).unwrap();
        }
        drop(stdin);
        child.wait_with_output().unwrap()
    }

    fn finish(self) {
        self.done.join().unwrap();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn next(c: &mut UnixStream) -> Msg {
    msg::read(c).unwrap().expect("the client hung up")
}

fn attached(c: &mut UnixStream, input: u64) {
    attached_on(c, input, true);
}

/// the session attached to, on pipes or on a pty, which a client on a terminal draws
fn attached_on(c: &mut UnixStream, input: u64, pipes: bool) {
    let m = Msg::Attached {
        sid: [7; 16],
        name: "ramen".into(),
        host: "stone".into(),
        key: [9; 32],
        pipes,
        input,
    };
    msg::write(c, &m).unwrap();
}

fn output(offset: u64, data: &str) -> Msg {
    Msg::Output {
        offset,
        stderr: false,
        data: data.into(),
    }
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

#[test]
fn run_opens_on_this_machine_without_a_login_and_ends_with_the_commands_code() {
    let f = fake(
        "run",
        vec![script(|c| {
            let Msg::Open {
                name, host, spawn, ..
            } = next(c)
            else {
                panic!("not an open")
            };
            assert_eq!((name, host.as_deref()), (None, Some(".")));
            assert!(!spawn.login && spawn.pipes());
            assert_eq!(spawn.argv, ["echo", "hi"]);
            attached(c, 0);
            msg::write(c, &output(0, "hi\n")).unwrap();
            let err = Msg::Output {
                offset: 3,
                stderr: true,
                data: b"oops\n".to_vec(),
            };
            msg::write(c, &err).unwrap();
            assert_eq!(
                next(c),
                Msg::Input {
                    offset: 0,
                    data: b"abc".to_vec()
                }
            );
            assert_eq!(next(c), Msg::Eof);
            msg::write(c, &Msg::Exit { code: 3 }).unwrap();
        })],
    );
    let out = f.delish(&["run", "--", "echo", "hi"], Some(b"abc"));
    assert_eq!(out.status.code(), Some(3));
    assert_eq!(text(&out.stdout), "hi\n");
    assert_eq!(text(&out.stderr), "oops\n");
    f.finish();
}

#[test]
fn join_dashes_is_a_login_here_with_the_command_as_one_argument() {
    let f = fake(
        "join-dashes",
        vec![script(|c| {
            let Msg::Open { spawn, .. } = next(c) else {
                panic!("not an open")
            };
            assert!(spawn.login);
            assert_eq!(spawn.argv, ["ls -l"]);
            attached(c, 0);
            msg::write(c, &Msg::Exit { code: 0 }).unwrap();
        })],
    );
    assert_eq!(
        f.delish(&["join", "--", "ls", "-l"], None).status.code(),
        Some(0)
    );
    f.finish();
}

#[test]
fn join_a_host_alone_opens_a_login_session_there() {
    let f = fake(
        "join-host",
        vec![script(|c| {
            let Msg::Open {
                name, host, spawn, ..
            } = next(c)
            else {
                panic!("not an open")
            };
            assert_eq!((name, host.as_deref()), (None, Some("glass")));
            assert!(spawn.login);
            assert_eq!(spawn.argv, ["top -b"]);
            assert_eq!(spawn.cwd, "", "this machine's cwd means nothing on glass");
            attached(c, 0);
            msg::write(c, &Msg::Exit { code: 0 }).unwrap();
        })],
    );
    let out = f.delish(&["glass", "top", "-b"], None);
    assert_eq!(out.status.code(), Some(0));
    f.finish();
}

#[test]
fn join_a_name_attaches_opening_it_where_its_host_says_when_missing() {
    let f = fake(
        "join",
        vec![script(|c| {
            let Msg::Attach {
                name,
                host,
                create,
                exclusive,
                resume,
                size,
                ..
            } = next(c)
            else {
                panic!("not an attach")
            };
            assert_eq!((name.as_str(), host.as_deref()), ("ramen", Some("glass")));
            assert!(exclusive && resume.is_none());
            assert_eq!(size, Size { rows: 24, cols: 80 });
            let (at, spawn) = create.expect("opened when missing");
            assert_eq!(at.as_deref(), Some("glass"));
            assert!(spawn.login && spawn.argv.is_empty());
            attached(c, 0);
            msg::write(c, &Msg::Detached { why: "x".into() }).unwrap();
        })],
    );
    let out = f.delish(&["join", "-s", "ramen@glass"], None);
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(text(&out.stderr), "left ramen: x\n");
    f.finish();
}

#[test]
fn join_a_name_with_a_command_opens_it_and_a_name_in_use_is_refused() {
    let f = fake(
        "join-command",
        vec![script(|c| {
            let Msg::Open {
                name, host, spawn, ..
            } = next(c)
            else {
                panic!("not an open")
            };
            assert_eq!(
                (name.as_deref(), host.as_deref()),
                (Some("build"), Some("stone"))
            );
            assert_eq!(spawn.argv, ["make"]);
            msg::write(c, &Msg::Error("build is open on stone".into())).unwrap();
        })],
    );
    let out = f.delish(&["join", "build@stone", "--", "make"], None);
    assert_eq!(out.status.code(), Some(255));
    assert_eq!(text(&out.stderr), "delish: build is open on stone\n");
    f.finish();
}

#[test]
fn a_closed_session_exits_129_and_says_by_whom() {
    let f = fake(
        "closed",
        vec![script(|c| {
            next(c);
            attached(c, 0);
            msg::write(c, &Msg::Closed { by: "metal".into() }).unwrap();
        })],
    );
    let out = f.delish(&["run", "x"], None);
    assert_eq!(out.status.code(), Some(129));
    assert_eq!(text(&out.stderr), "ramen was closed by metal\n");
    f.finish();
}

#[test]
fn an_error_answer_is_said_and_exits_255() {
    let f = fake(
        "error",
        vec![script(|c| {
            next(c);
            msg::write(c, &Msg::Error("no session is named ramen".into())).unwrap();
        })],
    );
    let out = f.delish(&["join", "ramen"], None);
    assert_eq!(out.status.code(), Some(255));
    assert_eq!(text(&out.stderr), "delish: no session is named ramen\n");
    f.finish();
}

#[test]
fn a_stream_lost_before_the_answer_is_said_as_its_reason_and_exits_255() {
    let f = fake(
        "lost-unanswered",
        vec![script(|c| {
            next(c);
            msg::write(
                c,
                &Msg::Lost {
                    why: "the stream to metal broke".into(),
                },
            )
            .unwrap();
        })],
    );
    let out = f.delish(&["close", "ramen"], None);
    assert_eq!(out.status.code(), Some(255));
    assert_eq!(text(&out.stderr), "delish: the stream to metal broke\n");
    f.finish();
}

#[test]
fn a_client_with_no_server_says_so_and_exits_255() {
    let out = Command::new(env!("CARGO_BIN_EXE_delish"))
        .args(["list"])
        .env("DELISH_SOCKET", "/nonexistent/delish.sock")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(255));
    assert!(text(&out.stderr).contains("no delishd"), "{:?}", out.stderr);
}

#[test]
fn another_protocol_is_refused_with_what_to_update() {
    let dir = std::env::temp_dir().join(format!("delish-client-proto-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let listener = UnixListener::bind(dir.join("s.sock")).unwrap();
    let server = thread::spawn(move || {
        let (mut c, _) = listener.accept().unwrap();
        let old = Msg::Hello {
            protocol: 6,
            version: "0.8.0".into(),
        };
        msg::write(&mut c, &old).unwrap();
    });
    let out = Command::new(env!("CARGO_BIN_EXE_delish"))
        .arg("list")
        .env("DELISH_SOCKET", dir.join("s.sock"))
        .output()
        .unwrap();
    server.join().unwrap();
    assert_eq!(out.status.code(), Some(255));
    assert!(text(&out.stderr).contains("protocol 6"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_session_whose_stream_drops_is_resumed_with_its_output_and_the_input_it_lacks() {
    let first = script(|c| {
        next(c);
        attached(c, 0);
        msg::write(c, &output(0, "hello")).unwrap();
        assert_eq!(
            next(c),
            Msg::Input {
                offset: 0,
                data: b"abc".to_vec()
            }
        );
    });
    let second = script(|c| {
        let Msg::Attach {
            name,
            host,
            create,
            exclusive,
            resume,
            ..
        } = next(c)
        else {
            panic!("not an attach")
        };
        assert_eq!(
            (name.as_str(), host, create, exclusive),
            ("ramen", None, None, false)
        );
        assert_eq!(
            resume,
            Some(Resume {
                sid: [7; 16],
                host: [9; 32],
                output: 5
            })
        );
        attached(c, 1);
        assert_eq!(
            next(c),
            Msg::Input {
                offset: 1,
                data: b"bc".to_vec()
            }
        );
        assert_eq!(next(c), Msg::Eof);
        msg::write(c, &output(3, "lo world")).unwrap();
        msg::write(c, &Msg::Exit { code: 0 }).unwrap();
    });
    let f = fake("resume", vec![first, second]);
    let out = f.delish(&["run", "x"], Some(b"abc"));
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(text(&out.stdout), "hello world");
    assert_eq!(text(&out.stderr), "reconnecting to stone…\nback\n");
    f.finish();
}

#[test]
fn an_error_while_resuming_ends_the_client_with_255() {
    let first = script(|c| {
        next(c);
        attached(c, 0);
    });
    let second = script(|c| {
        next(c);
        msg::write(c, &Msg::Error("no session is named ramen".into())).unwrap();
    });
    let f = fake("resume-error", vec![first, second]);
    let out = f.delish(&["run", "x"], None);
    assert_eq!(out.status.code(), Some(255));
    assert_eq!(
        text(&out.stderr),
        "reconnecting to stone…\ndelish: no session is named ramen\n"
    );
    f.finish();
}

#[test]
fn a_lost_message_resumes_too() {
    let first = script(|c| {
        next(c);
        attached(c, 0);
        msg::write(
            c,
            &Msg::Lost {
                why: "the link dropped".into(),
            },
        )
        .unwrap();
        let _ = msg::read(c);
    });
    let second = script(|c| {
        next(c);
        attached(c, 0);
        msg::write(c, &Msg::Exit { code: 4 }).unwrap();
    });
    let f = fake("lost", vec![first, second]);
    assert_eq!(f.delish(&["run", "x"], None).status.code(), Some(4));
    f.finish();
}

#[test]
fn close_and_detach_print_the_servers_lines_and_exit_by_whether_all_were_found() {
    for (ok, code) in [(true, 0), (false, 1)] {
        let f = fake(
            "done",
            vec![script(move |c| {
                assert_eq!(
                    next(c),
                    Msg::Close {
                        sessions: vec![("ramen".into(), None), ("x".into(), None)],
                    }
                );
                let lines = vec!["closed ramen".to_string(), "no session x".to_string()];
                msg::write(c, &Msg::Done { lines, ok }).unwrap();
            })],
        );
        let out = f.delish(&["close", "ramen", "x"], None);
        assert_eq!(out.status.code(), Some(code));
        assert_eq!(text(&out.stdout), "closed ramen\nno session x\n");
        f.finish();
    }
}

#[test]
fn list_prints_the_table_and_json_prints_an_array() {
    let sessions = || {
        script(|c| {
            assert_eq!(next(c), Msg::List);
            let e = msg::Entry {
                sid: [1; 16],
                name: "ramen".into(),
                host: [3; 32],
                command: "zsh -l".into(),
                cwd: "/x".into(),
                started: 0,
                clients: 1,
                pipes: false,
            };
            let unreachable = vec![("acrylic".to_string(), "no route".to_string())];
            let m = Msg::Sessions {
                entries: vec![e],
                unreachable,
                here: "stone".into(),
                names: vec![],
                layouts: vec![],
                heard: vec![],
            };
            msg::write(c, &m).unwrap();
        })
    };
    let f = fake("list", vec![sessions(), sessions()]);
    let table = text(&f.delish(&["list"], None).stdout);
    assert!(table.starts_with("NAME"), "{table}");
    assert!(
        table.contains("ramen") && table.contains("zsh -l"),
        "{table}"
    );
    assert!(
        table.ends_with("acrylic  not reachable: no route\n"),
        "{table}"
    );
    let out = f.delish(&["ls", "--json"], None);
    let json = text(&out.stdout);
    assert!(json.starts_with("[{\"name\":\"ramen\",\"host\":"), "{json}");
    assert!(
        json.ends_with("\"clients\":1,\"pipes\":false,\"layouts\":[]}]\n"),
        "{json}"
    );
    assert_eq!(
        text(&out.stderr),
        "delish: acrylic not reachable: no route\n"
    );
    f.finish();
}

#[test]
fn route_and_ping_print_the_hops() {
    let f = fake(
        "route",
        vec![
            script(|c| {
                assert_eq!(
                    next(c),
                    Msg::Route {
                        host: "felt".into()
                    }
                );
                let hops = vec![("metal".to_string(), 3), ("felt".to_string(), 12)];
                msg::write(c, &Msg::Routed { hops }).unwrap();
            }),
            script(|c| {
                assert_eq!(
                    next(c),
                    Msg::Ping {
                        host: "felt".into()
                    }
                );
                let hops = vec![("felt".to_string(), 12)];
                msg::write(c, &Msg::Routed { hops }).unwrap();
            }),
        ],
    );
    assert_eq!(
        text(&f.delish(&["host", "route", "felt"], None).stdout),
        "metal  3 ms\nfelt  12 ms\n"
    );
    assert_eq!(
        text(&f.delish(&["host", "ping", "felt"], None).stdout),
        "felt answered in 12 ms\n"
    );
    f.finish();
}

#[test]
fn status_is_0_for_this_version_and_3_for_another() {
    let f = fake("status", vec![script(|_| {})]);
    let out = f.delish(&["status"], None);
    assert_eq!(out.status.code(), Some(0));
    assert!(text(&out.stdout).contains("is listening on"));
    f.finish();

    let other = Msg::Hello {
        protocol: 7,
        version: "0.0.1".into(),
    };
    let f = fake_saying("status-other", other, vec![script(|_| {})]);
    let out = f.delish(&["status"], None);
    assert_eq!(out.status.code(), Some(3));
    f.finish();
}

/// a client on a terminal: a pty for all three of its streams
struct OnTerminal {
    child: std::process::Child,
    master: std::fs::File,
}

impl Fake {
    fn on_terminal(&self, args: &[&str]) -> OnTerminal {
        use std::os::fd::FromRawFd;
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
        let (master, slave) =
            unsafe { (std::fs::File::from_raw_fd(m), std::fs::File::from_raw_fd(s)) };
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_delish"));
        cmd.args(args)
            .env("HOME", &self.dir)
            .env("DELISH_SOCKET", self.dir.join("s.sock"))
            .stdin(slave.try_clone().unwrap())
            .stdout(slave.try_clone().unwrap())
            .stderr(slave);
        OnTerminal {
            child: cmd.spawn().unwrap(),
            master,
        }
    }
}

impl OnTerminal {
    /// what the terminal shows until `until` is in it, or the client is gone
    fn read_until(&mut self, until: &str) -> String {
        use std::io::Read;
        let mut seen = Vec::new();
        let mut buf = [0u8; 256];
        while !text(&seen).contains(until) {
            match self.master.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    // a terminal with the kitty keyboard, as a client asks before its session
                    if buf[..n].windows(7).any(|w| w == b"\x1b[?u\x1b[c") {
                        use std::io::Write;
                        self.master.write_all(b"\x1b[?0u\x1b[?62;22c").unwrap();
                    }
                    seen.extend_from_slice(&buf[..n]);
                }
            }
        }
        text(&seen)
    }
}

#[test]
fn on_a_terminal_keys_are_input_and_ctrl_backtick_l_leaves_the_session_running() {
    let f = fake(
        "tty-detach",
        vec![script(|c| {
            let Msg::Attach {
                create: Some((_, spawn)),
                ..
            } = next(c)
            else {
                panic!("not a join")
            };
            assert!(!spawn.pipes());
            attached_on(c, 0, false);
            msg::write(c, &output(0, "ready")).unwrap();
            assert_eq!(
                next(c),
                Msg::Input {
                    offset: 0,
                    data: b"ls\r".to_vec()
                }
            );
            assert_eq!(next(c), Msg::DetachMe);
        })],
    );
    let mut t = f.on_terminal(&["join", "ramen"]);
    t.read_until("ready");
    t.master.write_all(b"ls\r").unwrap();
    t.master.write_all(b"\x1b[96;5ul").unwrap();
    let shown = t.read_until("to return");
    assert_eq!(t.child.wait().unwrap().code(), Some(0));
    assert!(
        shown.contains("left ramen; delish join ramen to return"),
        "{shown:?}"
    );
    f.finish();
}

#[test]
fn run_on_a_terminal_has_the_pane_too() {
    let f = fake(
        "tty-run-pane",
        vec![script(|c| {
            let Msg::Open { spawn, .. } = next(c) else {
                panic!("not an open")
            };
            assert!(!spawn.login && !spawn.pipes());
            attached_on(c, 0, false);
            msg::write(c, &output(0, "ready")).unwrap();
            assert_eq!(next(c), Msg::DetachMe);
        })],
    );
    let mut t = f.on_terminal(&["run", "htop"]);
    t.read_until("ready");
    t.master.write_all(b"\x1b[96;5ul").unwrap();
    t.read_until("to return");
    assert_eq!(t.child.wait().unwrap().code(), Some(0));
    f.finish();
}

#[test]
fn piped_input_goes_as_it_comes_even_what_reads_as_ctrl_backtick() {
    let f = fake(
        "piped-pane-key",
        vec![script(|c| {
            next(c);
            attached(c, 0);
            assert_eq!(
                next(c),
                Msg::Input {
                    offset: 0,
                    data: b"\x1b[96;5ud".to_vec()
                }
            );
            assert_eq!(next(c), Msg::Eof);
            msg::write(c, &Msg::Exit { code: 0 }).unwrap();
        })],
    );
    let out = f.delish(&["join", "--", "x"], Some(b"\x1b[96;5ud"));
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    f.finish();
}

#[test]
fn on_a_terminal_reconnecting_shows_busy_progress_until_it_is_back() {
    let first = script(|c| {
        next(c);
        attached_on(c, 0, false);
    });
    let second = script(|c| {
        next(c);
        attached_on(c, 0, false);
        msg::write(c, &output(0, "again")).unwrap();
        msg::write(c, &Msg::Exit { code: 0 }).unwrap();
    });
    let f = fake("tty-progress", vec![first, second]);
    let mut t = f.on_terminal(&["join", "ramen"]);
    let shown = t.read_until("again");
    assert_eq!(t.child.wait().unwrap().code(), Some(0));
    let busy = shown.find("\x1b]9;4;3\x1b\\").expect("busy progress");
    let back = shown.find("back").expect("back");
    let idle = shown[busy..].find("\x1b]9;4;0\x1b\\").expect("cleared") + busy;
    assert!(
        shown.find("reconnecting") < Some(busy) && idle < back,
        "{shown:?}"
    );
    f.finish();
}

#[test]
fn on_a_terminal_ctrl_c_while_reconnecting_detaches() {
    let f = fake(
        "tty-ctrl-c",
        vec![script(|c| {
            next(c);
            attached(c, 0);
            assert_eq!(
                next(c),
                Msg::Input {
                    offset: 0,
                    data: b"x".to_vec()
                }
            );
        })],
    );
    let mut t = f.on_terminal(&["join", "ramen"]);
    t.master.write_all(b"x").unwrap();
    let shown = t.read_until("reconnecting to stone…");
    assert!(shown.contains("reconnecting to stone…"), "{shown:?}");
    t.master.write_all(&[3]).unwrap();
    let shown = t.read_until("to return");
    assert_eq!(t.child.wait().unwrap().code(), Some(0));
    assert!(shown.contains("left ramen"), "{shown:?}");
    f.finish();
}
