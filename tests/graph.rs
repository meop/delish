//! Real `delishd`s on this machine, each in a home of its own, hosts of each other through the CLI: sessions opened
//! on another host, found by name across the graph, routed through a host between, and closed from anywhere.
#![cfg(unix)]

use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

struct Graph {
    root: PathBuf,
    servers: Vec<(String, Child)>,
}

impl Drop for Graph {
    fn drop(&mut self) {
        if std::thread::panicking() {
            for (n, _) in &self.servers {
                let log = std::fs::read_to_string(self.home(n).join(".delish/delishd.log"))
                    .unwrap_or_default();
                eprintln!("--- {n}'s log\n{log}");
            }
        }
        for (_, c) in &mut self.servers {
            let _ = c.kill();
            let _ = c.wait();
        }
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// a client a test spawned itself, killed when the test ends, a failed one too: a client whose delishd is gone keeps
/// reconnecting, so one left behind would run on
struct Kill(Child);

impl Drop for Kill {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn bin(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_delish")).with_file_name(name)
}

fn until(what: &str, secs: u64, mut f: impl FnMut() -> bool) {
    let start = Instant::now();
    while !f() {
        assert!(
            start.elapsed() < Duration::from_secs(secs),
            "timed out waiting for {what}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    // shown with --nocapture, or under a failure: how near each wait comes to its limit
    eprintln!("{what}: {:.1?} of {secs}s", start.elapsed());
}

impl Graph {
    /// hosts named as given, each listening on a port of its own, none trusting any other yet
    fn new(test: &str, names: &[&str]) -> Graph {
        let root = std::env::temp_dir().join(format!("delish-graph-{test}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let mut g = Graph {
            root,
            servers: Vec::new(),
        };
        for n in names {
            let home = g.home(n);
            std::fs::create_dir_all(home.join(".delish")).unwrap();
            std::fs::write(
                home.join(".delish/config"),
                format!("listen 127.0.0.1:0\nmdns off\nname {n}\n"),
            )
            .unwrap();
            let child = Command::new(bin("delishd"))
                .env("HOME", &home)
                .env("DELISH_SOCKET", home.join("s.sock"))
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap();
            g.servers.push((n.to_string(), child));
        }
        for n in names {
            until(&format!("{n} listening"), 10, || g.port(n).is_some());
        }
        g
    }

    fn home(&self, n: &str) -> PathBuf {
        self.root.join(n)
    }

    fn port(&self, n: &str) -> Option<SocketAddr> {
        let log = std::fs::read_to_string(self.home(n).join(".delish/delishd.log")).ok()?;
        // the last start's: a host restarted in the test listens on a new port
        let line = log.lines().rfind(|l| l.contains("for other hosts"))?;
        let at = line.find("127.0.0.1:")?;
        line[at..]
            .split(|c: char| c == ']' || c == ',' || c.is_whitespace())
            .next()?
            .parse()
            .ok()
    }

    fn delish(&self, n: &str, args: &[&str]) -> Output {
        self.run(n, args, None)
    }

    /// `run`, ended with a panic (and so the hosts' logs) if it takes longer than `secs`
    fn run_within(&self, secs: u64, n: &str, args: &[&str]) -> Output {
        let home = self.home(n);
        let mut c = Command::new(bin("delish"))
            .args(args)
            .env("HOME", &home)
            .env("DELISH_SOCKET", home.join("s.sock"))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let end = Instant::now() + Duration::from_secs(secs);
        while c.try_wait().unwrap().is_none() {
            if Instant::now() > end {
                let _ = c.kill();
                let out = c.wait_with_output().unwrap();
                panic!("delish {args:?} took over {secs}s: {}", text(&out));
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        c.wait_with_output().unwrap()
    }

    fn run(&self, n: &str, args: &[&str], stdin: Option<&[u8]>) -> Output {
        let home = self.home(n);
        let mut c = Command::new(bin("delish"))
            .args(args)
            .env("HOME", &home)
            .env("DELISH_SOCKET", home.join("s.sock"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        {
            use std::io::Write;
            let mut i = c.stdin.take().unwrap();
            if let Some(b) = stdin {
                i.write_all(b).unwrap();
            }
        }
        c.wait_with_output().unwrap()
    }

    fn key(&self, n: &str) -> String {
        let out = self.delish(n, &["host", "key"]);
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap().trim().to_string()
    }

    /// `on` lists `other` as a host, with its address when `anchor`. mDNS is off, as on one machine every host would
    /// find every other, so hosts reach each other directly only by an anchor
    fn trust(&self, on: &str, other: &str, anchor: bool) {
        let key = self.key(other);
        let addr = self.port(other).unwrap().to_string();
        let mut args = vec!["host", "add", other, &key];
        if anchor {
            args.push(&addr);
        }
        let out = self.delish(on, &args);
        assert!(
            out.status.success(),
            "host add: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    /// `x` and `y` each list the other, each an anchor for the other
    fn trust_both(&self, x: &str, y: &str) {
        self.trust(x, y, true);
        self.trust(y, x, true);
    }

    fn list(&self, n: &str) -> String {
        String::from_utf8_lossy(&self.delish(n, &["list"]).stdout).into_owned()
    }
}

fn text(o: &Output) -> String {
    format!(
        "exit {:?}\nstdout: {}\nstderr: {}",
        o.status.code(),
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

#[test]
fn a_command_runs_on_another_host_and_its_output_and_code_come_back() {
    let g = Graph::new("remote", &["a", "b"]);
    g.trust_both("a", "b");
    let out = g.run(
        "a",
        &[
            "join",
            "@b",
            "--",
            "printf 'hello from'; printf ' b'; exit 3",
        ],
        Some(b""),
    );
    assert_eq!(out.status.code(), Some(3), "{}", text(&out));
    assert_eq!(String::from_utf8_lossy(&out.stdout), "hello from b");
}

#[test]
fn each_host_logs_who_asked_where_it_went_and_how_the_session_went() {
    let g = Graph::new("audit", &["a", "b"]);
    g.trust_both("a", "b");
    let out = g.run("a", &["join", "soup@b", "--", "exit 4"], Some(b""));
    assert_eq!(out.status.code(), Some(4), "{}", text(&out));
    let log = |n: &str| std::fs::read_to_string(g.home(n).join(".delish/delishd.log")).unwrap();
    let asked = "open soup@b: a login shell running exit, on pipes";
    // the test's own process ran delish, and is its parent in the chain
    let a = log("a");
    assert!(
        a.contains("open soup: a login shell running exit, on pipes: passed on to b"),
        "{a}"
    );
    let here = a
        .lines()
        .find(|l| l.ends_with(&format!("asks: {asked}")))
        .expect(&a);
    assert!(
        here.contains(" pid ") && here.contains("delish < "),
        "{here}"
    );
    until("b's log has the session's end", 10, || {
        log("b").contains("soup ended: exit 4")
    });
    let b = log("b");
    for line in [
        "a asks: open soup: a login shell running exit, on pipes",
        "opened soup: a login shell running exit, on pipes in ",
        "soup: attached by a",
    ] {
        assert!(b.contains(line), "{line:?} not in {b}");
    }
}

#[test]
fn piped_input_reaches_a_command_on_another_host_and_ends_with_it() {
    let g = Graph::new("stdin", &["a", "b"]);
    g.trust_both("a", "b");
    let input: Vec<u8> = (0..200_000u32)
        .flat_map(|i| format!("{i}\n").into_bytes())
        .collect();
    let out = g.run("a", &["join", "@b", "--", "wc -l"], Some(&input));
    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "200000");
}

#[test]
fn a_session_is_listed_on_every_host_and_its_name_is_its_hosts_alone() {
    let g = Graph::new("names", &["a", "b", "c"]);
    for (x, y) in [("a", "b"), ("b", "c"), ("a", "c")] {
        g.trust_both(x, y);
    }
    let home = g.home("a");
    let mut long: Vec<Kill> = ["gumbo@b", "gumbo@c"]
        .iter()
        .map(|t| {
            Kill(
                Command::new(bin("delish"))
                    .args(["join", t, "--", "sleep 30"])
                    .env("HOME", &home)
                    .env("DELISH_SOCKET", home.join("s.sock"))
                    .stdin(Stdio::piped())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
                    .unwrap(),
            )
        })
        .collect();
    until("gumbo on b and on c listed on a", 15, || {
        let l = g.list("a");
        [" b ", " c "]
            .iter()
            .all(|h| l.lines().any(|l| l.starts_with("gumbo") && l.contains(h)))
    });
    let which = g.delish("a", &["close", "gumbo"]);
    assert_eq!(which.status.code(), Some(1), "{}", text(&which));
    assert!(
        text(&which).contains("gumbo is a session on b, c: say which, as gumbo@<host>"),
        "{}",
        text(&which)
    );

    let closed = g.delish("a", &["close", "gumbo@b"]);
    assert!(closed.status.success(), "{}", text(&closed));
    let mut status = None;
    until("the client of the closed session to end", 15, || {
        status = long[0].0.try_wait().unwrap();
        status.is_some()
    });
    assert_eq!(status.unwrap().code(), Some(129));
    until("only c's gumbo left on a's list", 15, || {
        let l = g.list("a");
        let gumbos: Vec<&str> = l.lines().filter(|l| l.starts_with("gumbo")).collect();
        gumbos.len() == 1 && gumbos[0].contains(" c ")
    });
    assert!(long[1].0.try_wait().unwrap().is_none(), "c's gumbo runs on");
}

#[test]
fn sessions_opened_unnamed_on_several_hosts_at_once_all_open() {
    let g = Graph::new("dishes", &["a", "b", "c"]);
    for (x, y) in [("a", "b"), ("b", "c"), ("a", "c")] {
        g.trust_both(x, y);
    }
    until("every host linked directly to every other", 15, || {
        [
            ("a", "b"),
            ("b", "c"),
            ("a", "c"),
            ("b", "a"),
            ("c", "b"),
            ("c", "a"),
        ]
        .iter()
        .all(|(x, y)| direct(&g, x, y))
    });
    for _ in 0..5 {
        let g = &g;
        let outs: Vec<Output> = std::thread::scope(|s| {
            let ts: Vec<_> = ["a", "b", "c"]
                .into_iter()
                .map(|n| {
                    s.spawn(move || g.run(n, &["join", &format!("@{n}"), "--", "true"], Some(b"")))
                })
                .collect();
            ts.into_iter().map(|t| t.join().unwrap()).collect()
        });
        for o in &outs {
            assert!(o.status.success(), "{}", text(o));
        }
    }
}

#[test]
fn a_session_on_another_host_is_renamed_to_a_name_another_host_has() {
    let g = Graph::new("rename", &["a", "b", "c"]);
    for (x, y) in [("a", "b"), ("b", "c"), ("a", "c")] {
        g.trust_both(x, y);
    }
    let home = g.home("a");
    let _opened: Vec<_> = ["gumbo@b", "okra@c"]
        .iter()
        .map(|t| {
            Kill(
                Command::new(bin("delish"))
                    .args(["join", t, "--", "sleep 30"])
                    .env("HOME", &home)
                    .env("DELISH_SOCKET", home.join("s.sock"))
                    .stdin(Stdio::piped())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
                    .unwrap(),
            )
        })
        .collect();
    // the renames are asked of a, so its own directory must hold both: b's settling first proves nothing
    until("both listed on a", 15, || {
        let l = g.list("a");
        l.contains("gumbo") && l.contains("okra")
    });
    let renamed = g.delish("a", &["rename", "gumbo", "okra"]);
    assert!(renamed.status.success(), "{}", text(&renamed));
    until("okra on b and on c listed on a", 15, || {
        let l = g.list("a");
        [" b ", " c "]
            .iter()
            .all(|h| l.lines().any(|l| l.starts_with("okra") && l.contains(h)))
    });
    let which = g.delish("a", &["rename", "okra", "bisque"]);
    assert_eq!(which.status.code(), Some(1), "{}", text(&which));
    assert!(
        text(&which).contains("say which, as okra@<host>"),
        "{}",
        text(&which)
    );
    let renamed = g.delish("a", &["rename", "okra@b", "bisque"]);
    assert!(renamed.status.success(), "{}", text(&renamed));
    until("bisque listed on c in b's okra's place", 15, || {
        let l = g.list("c");
        l.lines()
            .any(|l| l.starts_with("bisque") && l.contains(" b "))
            && l.lines().filter(|l| l.starts_with("okra")).count() == 1
    });
}

#[test]
fn a_host_is_reached_through_the_one_between_when_it_has_no_address() {
    let g = Graph::new("route", &["a", "b", "c"]);
    // a and c are away from home, each anchored on b; b needs no address for either
    g.trust("a", "b", true);
    g.trust("c", "b", true);
    g.trust("b", "a", false);
    g.trust("b", "c", false);
    // a and c list each other, and neither knows where the other is
    g.trust("a", "c", false);
    g.trust("c", "a", false);
    until("a has a route to c", 20, || {
        let out = g.delish("a", &["host", "route", "c"]);
        out.status.success() && String::from_utf8_lossy(&out.stdout).contains('b')
    });
    let out = g.run_within(30, "a", &["join", "@c", "--", "printf routed"]);
    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(String::from_utf8_lossy(&out.stdout), "routed");
}

#[test]
fn a_host_that_does_not_list_another_refuses_its_connection_and_its_sessions() {
    let g = Graph::new("refused", &["a", "b"]);
    // a lists b and where it is; b does not list a
    g.trust("a", "b", true);
    let out = g.run_within(30, "a", &["join", "@b", "--", "true"]);
    assert_eq!(out.status.code(), Some(255), "{}", text(&out));
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("b:"),
        "{}",
        text(&out)
    );
    assert!(!g.list("b").contains("true"), "{}", g.list("b"));
    let log = std::fs::read_to_string(g.home("b").join(".delish/delishd.log")).unwrap();
    assert!(!log.contains("up, directly"), "b kept a connection:\n{log}");
}

#[test]
fn a_host_taken_from_the_hosts_may_no_longer_run_sessions() {
    let g = Graph::new("removed", &["a", "b"]);
    g.trust_both("a", "b");
    let out = g.run_within(30, "a", &["join", "@b", "--", "printf here"]);
    assert!(out.status.success(), "{}", text(&out));
    let out = g.delish("b", &["host", "remove", "a"]);
    assert!(out.status.success(), "{}", text(&out));
    let out = g.run_within(30, "a", &["join", "@b", "--", "printf here"]);
    assert_eq!(out.status.code(), Some(255), "{}", text(&out));
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("is not one of b's hosts"),
        "{}",
        text(&out)
    );
}

/// a client on a terminal of its own: a pty for its three streams, read as it comes by a thread of its own, as macOS
/// drops what a pty holds once the last process on it closes it
struct Terminal {
    child: Kill,
    master: std::fs::File,
    shown: std::sync::Arc<std::sync::Mutex<Vec<u8>>>,
    from: usize,
}

impl Graph {
    fn on_terminal(&self, n: &str, args: &[&str]) -> Terminal {
        use std::os::fd::FromRawFd;
        let (mut m, mut s) = (-1, -1);
        let size = libc::winsize {
            ws_row: 24,
            ws_col: 80,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        assert_eq!(
            unsafe {
                libc::openpty(
                    &mut m,
                    &mut s,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::addr_of!(size).cast_mut(),
                )
            },
            0
        );
        let (master, slave) =
            unsafe { (std::fs::File::from_raw_fd(m), std::fs::File::from_raw_fd(s)) };
        let shown = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        {
            use std::io::Read;
            use std::io::Write;
            let (mut r, shown) = (master.try_clone().unwrap(), shown.clone());
            let mut w = master.try_clone().unwrap();
            std::thread::spawn(move || {
                let mut buf = [0u8; 4096];
                while let Ok(n) = r.read(&mut buf) {
                    if n == 0 {
                        break;
                    }
                    // a terminal with the kitty keyboard, as a client asks before its session
                    if buf[..n].windows(KITTY_ASK.len()).any(|w| w == KITTY_ASK) {
                        let _ = w.write_all(KITTY_ANSWER);
                    }
                    shown.lock().unwrap().extend_from_slice(&buf[..n]);
                }
            });
        }
        let home = self.home(n);
        let child = Command::new(bin("delish"))
            .args(args)
            .env("HOME", &home)
            .env("DELISH_SOCKET", home.join("s.sock"))
            .env("TERM", "xterm-256color")
            .stdin(slave.try_clone().unwrap())
            .stdout(slave.try_clone().unwrap())
            .stderr(slave)
            .spawn()
            .unwrap();
        Terminal {
            child: Kill(child),
            master,
            shown,
            from: 0,
        }
    }
}

impl Terminal {
    /// waits until the terminal has shown `what` since the last wait, and forgets what came before it
    fn wait_for(&mut self, what: &str) {
        let end = Instant::now() + Duration::from_secs(20);
        loop {
            {
                let shown = self.shown.lock().unwrap();
                let since = &shown[self.from.min(shown.len())..];
                if let Some(at) = since.windows(what.len()).position(|w| w == what.as_bytes()) {
                    self.from += at + what.len();
                    return;
                }
                assert!(
                    Instant::now() < end,
                    "the terminal never showed {what:?}; it showed {:?}",
                    String::from_utf8_lossy(since)
                );
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn type_in(&mut self, keys: &str) {
        use std::io::Write;
        self.master.write_all(keys.as_bytes()).unwrap();
    }

    /// this client detached, from delish's pane
    fn leave(&mut self) {
        self.type_in("\x1b[96;5ul");
    }

    /// the session this client is on, `name`, closed from delish's pane: `c` twice on it, once the pane lists it
    fn close_here(&mut self, name: &str) {
        self.type_in("\x1b[96;5u");
        self.wait_for(&format!("* {name} "));
        self.type_in("cc");
    }

    fn exit(&mut self) -> Option<i32> {
        let mut status = None;
        until("the client to end", 20, || {
            status = self.child.0.try_wait().unwrap();
            status.is_some()
        });
        status.unwrap().code()
    }
}

/// what a client asks its terminal before a session, and what a terminal with the kitty keyboard answers
const KITTY_ASK: &[u8] = b"\x1b[?u\x1b[c";
const KITTY_ANSWER: &[u8] = b"\x1b[?0u\x1b[?62;22c";

/// a session that answers each line it is given, on a terminal
const ECHOER: &str = "stty -echo; echo ready; while read l; do echo \"got:$l\"; done";

#[test]
fn a_terminal_session_is_shared_by_clients_on_two_hosts_detached_and_closed() {
    let g = Graph::new("shared", &["a", "b"]);
    g.trust_both("a", "b");
    let mut first = g.on_terminal("a", &["join", "soup@b", "--", ECHOER]);
    first.wait_for("ready");
    first.type_in("one\r");
    first.wait_for("got:one");

    let mut second = g.on_terminal("b", &["join", "soup"]);
    second.wait_for("got:one");
    second.type_in("two\r");
    second.wait_for("got:two");
    first.wait_for("got:two");

    first.leave();
    first.wait_for("left soup");
    assert_eq!(first.exit(), Some(0));
    until("soup listed with one client", 15, || {
        g.list("a")
            .lines()
            .any(|l| l.starts_with("soup") && l.trim_end().ends_with('1'))
    });

    let mut again = g.on_terminal("a", &["join", "soup"]);
    again.wait_for("got:two");
    second.close_here("soup");
    assert_eq!(second.exit(), Some(129));
    again.wait_for("was closed by");
    assert_eq!(again.exit(), Some(129));
    until("soup gone", 15, || !g.list("a").contains("soup"));
}

#[test]
fn close_detached_closes_the_sessions_nobody_is_attached_to_and_close_all_every_one() {
    let g = Graph::new("close-every", &["a", "b"]);
    g.trust_both("a", "b");
    let mut left = g.on_terminal("a", &["join", "left@b", "--", ECHOER]);
    left.wait_for("ready");
    left.leave();
    left.wait_for("left left");
    assert_eq!(left.exit(), Some(0));
    let mut kept = g.on_terminal("a", &["join", "kept@b", "--", ECHOER]);
    kept.wait_for("ready");
    until("left listed with no client", 15, || {
        g.list("a")
            .lines()
            .any(|l| l.starts_with("left") && l.trim_end().ends_with('0'))
    });

    // b decides by what it holds now, so kept is kept however a's directory lists it
    let tidy = g.delish("a", &["close", "--detached"]);
    assert!(tidy.status.success(), "{}", text(&tidy));
    assert_eq!(
        String::from_utf8_lossy(&tidy.stdout),
        "closed left on b\n",
        "{}",
        text(&tidy)
    );
    until("left gone", 15, || !g.list("a").contains("left"));
    assert!(g.list("a").contains("kept"));

    let all = g.delish("a", &["c", "--all", "@b"]);
    assert!(all.status.success(), "{}", text(&all));
    kept.wait_for("was closed by");
    assert_eq!(kept.exit(), Some(129));
    until("kept gone", 15, || !g.list("a").contains("kept"));
}

#[test]
fn a_terminal_session_survives_its_clients_own_delishd_and_is_taken_back() {
    let mut g = Graph::new("resume", &["a", "b"]);
    g.trust_both("a", "b");
    let mut t = g.on_terminal("a", &["join", "stew@b", "--", ECHOER]);
    t.wait_for("ready");
    t.type_in("before\r");
    t.wait_for("got:before");

    // a's delishd dies without a word, and another starts in its place
    let (_, child) = g.servers.iter_mut().find(|(n, _)| n == "a").unwrap();
    child.kill().unwrap();
    child.wait().unwrap();
    t.wait_for("reconnecting");
    t.type_in("during\r");
    let home = g.home("a");
    let next = Command::new(bin("delishd"))
        .env("HOME", &home)
        .env("DELISH_SOCKET", home.join("s.sock"))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    g.servers.push(("a".into(), next));
    t.wait_for("back");
    t.wait_for("got:during");
    t.type_in("after\r");
    t.wait_for("got:after");
    t.close_here("stew");
    assert_eq!(t.exit(), Some(129));
}

#[test]
fn a_delish_inside_a_delish_session_gets_the_mouse_and_sends_its_copies_through_both_layers() {
    let g = Graph::new("nesting", &["a", "b"]);
    g.trust_both("a", "b");
    // the outer session runs on b, its command the delish client of b's own delishd opening the inner session on a
    let inner = "stty -echo; seq 1 60; echo INNER-END; cat > /dev/null";
    let home = g.home("b");
    let command = format!(
        "env HOME={} DELISH_SOCKET={} {} join inner@a -- '{inner}'",
        home.display(),
        home.join("s.sock").display(),
        bin("delish").display(),
    );
    let mut t = g.on_terminal("a", &["join", "outer@b", "--", &command]);
    // the inner program's output shows on the outer terminal
    t.wait_for("INNER-END");
    t.wait_for("\x1b[?25h");

    // the inner client asked for the mouse, so the outer passes a selection down, and the copy comes back up as the
    // outer program's own OSC 52. INNER-END is on the screen's second last row
    t.type_in("\x1b[<0;1;23M\x1b[<32;5;23M\x1b[<0;5;23m");
    t.wait_for("\x1b]52;c;SU5ORVI=\x07");

    // a wheel notch on the outer terminal scrolls the inner view, which shows on the outer one as its marker
    t.type_in("\x1b[<64;1;1M");
    t.wait_for(" 3/");

    // Ctrl+` is the outer client's: its pane, over the inner layer, closes the outer session
    t.close_here("outer");
    assert_eq!(t.exit(), Some(129));
}

/// what `n` last logged of its link to `host`: the log says each link as it changes
fn last_link(g: &Graph, n: &str, host: &str) -> String {
    let start = format!("{host} ");
    std::fs::read_to_string(g.home(n).join(".delish/delishd.log"))
        .unwrap_or_default()
        .lines()
        .rev()
        .filter_map(|l| l.split_once("links: ").map(|(_, s)| s.to_string()))
        .find_map(|links| {
            let at = if links.starts_with(&start) {
                0
            } else {
                links.find(&format!(", {start}"))? + 2
            };
            let rest = &links[at..];
            let end = rest.find("], ").map_or(rest.len(), |i| i + 1);
            let end = if rest.starts_with(&format!("{start}gone")) {
                start.len() + "gone".len()
            } else {
                end
            };
            Some(rest[..end].to_string())
        })
        .unwrap_or_default()
}

#[test]
fn a_stopped_delishd_closes_its_links_so_its_hosts_drop_them_at_once() {
    let mut g = Graph::new("stop", &["a", "b"]);
    g.trust_both("a", "b");
    until("b linked to a", 20, || {
        last_link(&g, "b", "a").starts_with("a ") && last_link(&g, "b", "a") != "a gone"
    });
    let (_, a) = g.servers.iter_mut().find(|(n, _)| n == "a").unwrap();
    unsafe { libc::kill(a.id() as i32, libc::SIGTERM) };
    let _ = a.wait();
    // well inside the 30 s a link with no close takes to time out
    until("b dropped its link to a", 5, || {
        last_link(&g, "b", "a") == "a gone"
    });
}

/// the ports `n` listens on for other hosts, from its last start's line in the log
fn listening(g: &Graph, n: &str) -> Vec<u16> {
    let log = std::fs::read_to_string(g.home(n).join(".delish/delishd.log")).unwrap_or_default();
    let Some(line) = log.lines().rfind(|l| l.contains("for other hosts")) else {
        return Vec::new();
    };
    let (Some(start), Some(end)) = (line.find("on ["), line.rfind("] for other hosts")) else {
        return Vec::new();
    };
    line[start + 4..end]
        .split(", ")
        .filter_map(|a| a.parse::<SocketAddr>().ok())
        .map(|a| a.port())
        .collect()
}

/// the ports of the direct paths in `host`'s entry of a `links:` line, as `format_links` writes it: `a dialed
/// [[::1]:5000*, route], c accepted [127.0.0.1:6000]`
fn link_ports(links: &str, host: &str) -> Vec<u16> {
    let Some(start) = [format!("{host} dialed ["), format!("{host} accepted [")]
        .iter()
        .filter_map(|p| links.find(p.as_str()).map(|i| i + p.len()))
        .min()
    else {
        return Vec::new();
    };
    let rest = &links[start..];
    let paths = &rest[..rest.find("], ").unwrap_or(rest.len().saturating_sub(1))];
    paths
        .split(", ")
        .filter_map(|p| p.trim_end_matches('*').parse::<SocketAddr>().ok())
        .map(|a| a.port())
        .collect()
}

#[test]
fn a_links_line_gives_each_hosts_direct_ports() {
    let links = "a dialed [[2600::1]:44045*, 127.0.0.1:46929, route], c accepted [127.0.0.1:6000]";
    assert_eq!(link_ports(links, "a"), vec![44045, 46929]);
    assert_eq!(link_ports(links, "c"), vec![6000]);
    assert_eq!(link_ports("c accepted [route*]", "c"), Vec::<u16>::new());
    assert_eq!(link_ports("none", "a"), Vec::<u16>::new());
}

/// whether `from`'s route to `to` is direct
fn direct(g: &Graph, from: &str, to: &str) -> bool {
    let out = g.delish(from, &["host", "route", to]);
    out.status.success()
        && String::from_utf8_lossy(&out.stdout)
            .trim_end()
            .ends_with("direct")
}

#[test]
fn hosts_known_only_through_another_go_direct_and_again_after_either_is_killed_and_restarted() {
    let mut g = Graph::new("killed", &["a", "b", "c"]);
    // a and c know only b's address
    g.trust("a", "b", true);
    g.trust("c", "b", true);
    g.trust("b", "a", false);
    g.trust("b", "c", false);
    g.trust("a", "c", false);
    g.trust("c", "a", false);
    until("a and c direct both ways", 90, || {
        direct(&g, "a", "c") && direct(&g, "c", "a")
    });
    for (round, n) in ["c", "a", "c", "a"].into_iter().enumerate() {
        // killed, as a forced stop on windows does: no close reaches the others, whose links to it time out
        let old_ports = listening(&g, n);
        let i = g.servers.iter().position(|(s, _)| s == n).unwrap();
        let (_, mut old) = g.servers.remove(i);
        old.kill().unwrap();
        old.wait().unwrap();
        let home = g.home(n);
        let child = Command::new(bin("delishd"))
            .env("HOME", &home)
            .env("DELISH_SOCKET", home.join("s.sock"))
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        g.servers.push((n.to_string(), child));
        until(&format!("{n} listening again"), 10, || {
            let now = listening(&g, n);
            !now.is_empty() && now != old_ports
        });
        let ports = listening(&g, n);
        let other = if n == "a" { "c" } else { "a" };
        // the other still holds the killed one's link, direct, until it times out: what counts is the new one's, on
        // any socket the restarted host listens on
        until(
            &format!("a and c direct both ways after {n} restarted, round {round}"),
            90,
            || {
                link_ports(&last_link(&g, other, n), n)
                    .iter()
                    .any(|p| ports.contains(p))
                    && direct(&g, "a", "c")
                    && direct(&g, "c", "a")
            },
        );
    }
}

/// an app's connection to a host's delishd, speaking to it as the GUI does
struct App(std::os::unix::net::UnixStream);

impl App {
    fn on(g: &Graph, n: &str, first: &delish::msg::Msg) -> App {
        let s = std::os::unix::net::UnixStream::connect(g.home(n).join("s.sock")).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(15))).unwrap();
        let mut app = App(s);
        delish::msg::check_hello(app.next()).unwrap();
        app.send(first);
        app
    }

    fn send(&mut self, m: &delish::msg::Msg) {
        delish::msg::write(&mut self.0, m).unwrap();
    }

    fn next(&mut self) -> Option<delish::msg::Msg> {
        delish::msg::read(&mut self.0).unwrap()
    }

    /// the panes' labels of the next message, a view
    fn view(&mut self) -> Vec<String> {
        match self.next() {
            Some(delish::msg::Msg::Layout { root, .. }) => root.map_or_else(Vec::new, |r| {
                r.leaves().iter().map(|(_, l)| l.label.clone()).collect()
            }),
            other => panic!("not a layout: {other:?}"),
        }
    }
}

#[test]
fn a_layout_lives_on_its_host_is_joined_from_anywhere_and_loses_a_pane_when_its_session_ends() {
    use delish::layout::{Edit, Leaf};
    use delish::msg::Msg;
    let g = Graph::new("layouts", &["a", "b"]);
    g.trust_both("a", "b");
    let home = g.home("a");
    let _gumbo = Kill(
        Command::new(bin("delish"))
            .args(["join", "gumbo@b", "--", "sleep 60"])
            .env("HOME", &home)
            .env("DELISH_SOCKET", home.join("s.sock"))
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let mut gumbo = None;
    until("gumbo listed on a", 15, || {
        let mut ask = App::on(&g, "a", &Msg::List);
        if let Some(Msg::Sessions { entries, .. }) = ask.next() {
            gumbo = entries.into_iter().find(|e| e.name == "gumbo");
        }
        gumbo.is_some()
    });
    let gumbo = gumbo.unwrap();

    let mut from_a = App::on(
        &g,
        "a",
        &Msg::LayoutNew {
            name: Some("work".into()),
            host: Some("b".into()),
            root: None,
        },
    );
    match from_a.next() {
        Some(Msg::Layout {
            name, host, root, ..
        }) => assert_eq!((name.as_str(), host.as_str(), root), ("work", "b", None)),
        other => panic!("{other:?}"),
    }
    from_a.send(&Msg::LayoutEdit(Edit::Split {
        at: None,
        across: true,
        after: true,
        leaf: Leaf {
            sid: gumbo.sid,
            host: gumbo.host,
            label: "gumbo".into(),
        },
    }));
    assert_eq!(from_a.view(), ["gumbo"]);
    // the owner logs who changed its layout, and its announcements carry the line to every host's log
    let log = |n: &str| {
        std::fs::read_to_string(g.home(n).join(".delish/delishd.log")).unwrap_or_default()
    };
    assert!(
        log("b").contains(" layout work made for a\n"),
        "{}",
        log("b")
    );
    until("b's layout events on a's log", 15, || {
        let a = log("a");
        a.contains(" b: layout work made for a\n")
            && a.contains(" b: layout work: gumbo put beside the layout, by a\n")
    });
    from_a.send(&Msg::LayoutEdit(Edit::Remove { node: 999 }));
    assert!(
        matches!(from_a.next(), Some(Msg::Unedited { .. })),
        "an edit about no node is refused to its app"
    );

    let mut from_b = App::on(
        &g,
        "b",
        &Msg::LayoutJoin {
            name: "work".into(),
            host: None,
            path: vec![],
            lid: None,
        },
    );
    assert_eq!(from_b.view(), ["gumbo"]);
    until("the layout and its session listed on a", 15, || {
        let l = g.list("a");
        l.lines()
            .any(|l| l.starts_with("gumbo") && l.ends_with("work@b"))
            && l.lines()
                .any(|l| l.starts_with("work ") && l.contains(" b "))
    });
    let renamed = g.delish("a", &["rename", "--layout", "work", "home"]);
    assert!(renamed.status.success(), "{}", text(&renamed));
    assert_eq!(from_a.view(), ["gumbo"], "a rename is a change too");
    assert_eq!(from_b.view(), ["gumbo"]);

    let closed = g.delish("a", &["close", "gumbo"]);
    assert!(closed.status.success(), "{}", text(&closed));
    assert_eq!(
        from_a.view(),
        Vec::<String>::new(),
        "the ended session's pane goes"
    );
    assert_eq!(from_b.view(), Vec::<String>::new());

    let gone = g.delish("a", &["close", "--layout", "home@b"]);
    assert!(gone.status.success(), "{}", text(&gone));
    for app in [&mut from_a, &mut from_b] {
        assert!(matches!(app.next(), Some(Msg::Closed { .. })));
    }
    until("no layout listed", 15, || {
        g.delish("a", &["list", "layouts"]).stdout == b"no layouts\n"
    });
}

#[test]
fn edits_sent_from_two_hosts_at_once_all_land_and_both_see_one_layout() {
    use delish::layout::{Edit, Leaf};
    use delish::msg::Msg;
    let g = Graph::new("layout-race", &["a", "b"]);
    g.trust_both("a", "b");
    let home = g.home("a");
    let _okra = Kill(
        Command::new(bin("delish"))
            .args(["join", "okra@b", "--", "sleep 60"])
            .env("HOME", &home)
            .env("DELISH_SOCKET", home.join("s.sock"))
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let mut okra = None;
    until("okra listed on a", 15, || {
        let mut ask = App::on(&g, "a", &Msg::List);
        if let Some(Msg::Sessions { entries, .. }) = ask.next() {
            okra = entries.into_iter().find(|e| e.name == "okra");
        }
        okra.is_some()
    });
    let okra = okra.unwrap();
    let leaf = |label: String| Leaf {
        sid: okra.sid,
        host: okra.host,
        label,
    };
    let mut from_a = App::on(
        &g,
        "a",
        &Msg::LayoutNew {
            name: Some("race".into()),
            host: Some("b".into()),
            root: None,
        },
    );
    let Some(Msg::Layout { lid, .. }) = from_a.next() else {
        panic!("not a layout")
    };
    from_a.send(&Msg::LayoutEdit(Edit::Split {
        at: None,
        across: true,
        after: true,
        leaf: leaf("first".into()),
    }));
    assert_eq!(from_a.view(), ["first"]);
    let mut from_b = App::on(
        &g,
        "b",
        &Msg::LayoutJoin {
            name: "race".into(),
            host: None,
            path: vec![],
            lid: None,
        },
    );
    assert_eq!(from_b.view(), ["first"]);
    for i in 0..5 {
        from_a.send(&Msg::LayoutEdit(Edit::Tab {
            at: None,
            leaf: leaf(format!("a{i}")),
        }));
        from_b.send(&Msg::LayoutEdit(Edit::Tab {
            at: None,
            leaf: leaf(format!("b{i}")),
        }));
    }
    let last = |app: &mut App| loop {
        let v = app.view();
        if v.len() == 11 {
            return v;
        }
    };
    let (a, b) = (last(&mut from_a), last(&mut from_b));
    assert_eq!(a, b, "every joiner sees the one layout the owner made");
    for i in 0..5 {
        assert!(
            a.contains(&format!("a{i}")) && a.contains(&format!("b{i}")),
            "{a:?}"
        );
    }
    let order = |p: char| {
        a.iter()
            .filter(|l| l.starts_with(p))
            .cloned()
            .collect::<Vec<_>>()
    };
    assert_eq!(
        order('a'),
        ["a0", "a1", "a2", "a3", "a4"],
        "each host's edits in the order it sent them"
    );
    assert_eq!(order('b'), ["b0", "b1", "b2", "b3", "b4"]);

    let renamed = g.delish("a", &["rename", "--layout", "race", "raced"]);
    assert!(renamed.status.success(), "{}", text(&renamed));
    let again = |lid| {
        App::on(
            &g,
            "a",
            &Msg::LayoutJoin {
                name: "race".into(),
                host: Some("b".into()),
                path: vec![],
                lid: Some(lid),
            },
        )
        .next()
    };
    assert!(
        matches!(again(lid), Some(Msg::Layout { name, .. }) if name == "raced"),
        "joined again by its id, renamed meanwhile"
    );
    assert!(
        matches!(again([9; 16]), Some(Msg::Error(why)) if why.starts_with("no layout is named race"))
    );
}
