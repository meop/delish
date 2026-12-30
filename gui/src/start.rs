//! what the command line asks for, and a window let go of the terminal it was started from

use crate::link::Target;
use crate::owner::Want;

/// what the command line asks for: a layout to open, sessions to put in it, and whether to keep the terminal
#[derive(Default)]
pub struct Asked {
    pub layout: Option<Want>,
    pub targets: Vec<Target>,
    pub foreground: bool,
}

pub const USAGE: &str = "usage: delish-gui [--layout name[@host]] [name][@host]... [-- command...]

  -l, --layout   the layout to open
  --foreground   keep the terminal until the window closes
  -h, --help     print this
  -V, --version  print the version";

/// what the command line asks for before any window
pub enum Start {
    Open(Asked),
    Help,
    Version,
}

/// `[--layout name[@host]] [name][@host]...`, each joined in a pane; `-- command...` after the last opens it running
/// the command, its words joined with spaces as `delish join` joins them. Names and hosts are held to what `delish`
/// holds them to
pub fn asked(args: Vec<String>) -> Result<Start, String> {
    let mut out = Asked::default();
    let mut words = args.into_iter().peekable();
    while let Some(arg) = words.next() {
        match arg.as_str() {
            "-h" | "--help" => return Ok(Start::Help),
            "-V" | "--version" => return Ok(Start::Version),
            "--layout" | "-l" => {}
            "--foreground" => {
                out.foreground = true;
                continue;
            }
            a if a.starts_with('-') => return Err(format!("{a} is not a flag")),
            _ => {}
        }
        if arg == "--layout" || arg == "-l" {
            let Some(l) = words.next() else {
                return Err(format!("{arg} needs a layout's name"));
            };
            let delish::cli::Target { name, host } = delish::cli::target(&l)?;
            let Some(name) = name else {
                return Err(format!("{l:?} names no layout"));
            };
            out.layout = Some(Want::Join { name, host });
            continue;
        }
        let delish::cli::Target { name, host } = delish::cli::target(&arg)?;
        if words.peek().is_some_and(|w| w == "--") {
            words.next();
            let command = words.by_ref().collect::<Vec<_>>().join(" ");
            out.targets.push(Target::Run {
                name,
                host,
                command,
            });
            continue;
        }
        out.targets.push(match name {
            Some(name) => Target::Name { name, host },
            None => Target::New { host },
        });
    }
    Ok(Start::Open(out))
}

/// prints to stdout for code 0, else stderr, and exits without a window
pub fn say(text: &str, code: i32) -> ! {
    // a windows-subsystem program has no console of its own
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};
        AttachConsole(ATTACH_PARENT_PROCESS);
    }
    if code == 0 {
        println!("{text}");
    } else {
        eprintln!("{text}");
    }
    std::process::exit(code)
}

/// set in a detached window's environment: its stdout is the pipe its terminal waits on
#[cfg(unix)]
pub const READY: &str = "DELISH_GUI_READY";

/// a detached window's stderr: what a crash below Rust says, as a driver's abort, kept apart from the log, which is
/// rotated by name under a file held open
#[cfg(unix)]
fn err_path() -> std::path::PathBuf {
    delish::sock::dir().join("delish-gui.err")
}

/// started from a terminal, the window runs on in a session of its own and the terminal is let go once it has drawn,
/// as a Windows program's is; one that ends before that says so there
#[cfg(unix)]
pub fn detach() {
    use std::io::{BufRead, IsTerminal};
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};
    use std::sync::mpsc;
    if !std::io::stdin().is_terminal() {
        return;
    }
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let Ok((ready, told)) = std::io::pipe() else {
        return;
    };
    let path = err_path();
    let _ = std::fs::create_dir_all(delish::sock::dir());
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > 1 << 20) {
        let _ = std::fs::rename(&path, path.with_extension("err.1"));
    }
    let err = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .map_or_else(|_| Stdio::null(), Stdio::from);
    let mut cmd = Command::new(exe);
    // the desktop entry is written by the child from its argv[0], the shim's and not the versioned program's
    if let Some(arg0) = std::env::args_os().next() {
        cmd.arg0(arg0);
    }
    cmd.arg("--foreground")
        .args(std::env::args_os().skip(1))
        .env(READY, "1")
        .stdin(Stdio::null())
        .stdout(told)
        .stderr(err);
    // SAFETY: setsid is async-signal-safe
    unsafe {
        cmd.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let Ok(mut child) = cmd.spawn() else {
        return;
    };
    // this end of the pipe let go, its end comes when the window's is
    drop(cmd);
    let (tx, rx) = mpsc::channel();
    // what else a library prints first is let by
    std::thread::spawn(move || {
        let drawn = std::io::BufReader::new(ready)
            .lines()
            .map_while(Result::ok)
            .any(|l| l.trim() == "ready");
        let _ = tx.send(drawn);
    });
    match rx.recv_timeout(std::time::Duration::from_secs(10)) {
        Ok(false) => {
            let ended = child
                .wait()
                .map_or_else(|e| e.to_string(), |s| s.to_string());
            eprintln!(
                "delish-gui: the window ended as it started ({ended}): {}",
                path.display()
            );
            std::process::exit(1)
        }
        _ => std::process::exit(0),
    }
}

/// how long after its first frame a detached window is taken to be drawn
#[cfg(unix)]
pub const PRESENTED: std::time::Duration = std::time::Duration::from_secs(1);

/// a detached window drawn: its terminal is told and let go
#[cfg(unix)]
pub fn drawn() {
    use std::io::Write;
    use std::os::fd::AsRawFd;
    let mut out = std::io::stdout();
    let _ = writeln!(out, "ready").and_then(|_| out.flush());
    if let Ok(null) = std::fs::File::open("/dev/null") {
        // SAFETY: both descriptors are open, and stdout is written nowhere else
        unsafe { libc::dup2(null.as_raw_fd(), 1) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opened(args: &[&str]) -> Asked {
        match asked(args.iter().map(|a| a.to_string()).collect()) {
            Ok(Start::Open(a)) => a,
            _ => panic!("{args:?} opens no window"),
        }
    }

    fn shown(args: &[&str]) -> Vec<String> {
        opened(args)
            .targets
            .into_iter()
            .map(|t| match t {
                Target::Name { name, host } => format!("name {name} {host:?}"),
                Target::New { host } => format!("new {host:?}"),
                Target::Run {
                    name,
                    host,
                    command,
                } => format!("run {name:?} {host:?} {command}"),
                Target::Sid { label, .. } => format!("sid {label}"),
            })
            .collect()
    }

    #[test]
    fn names_and_hosts_are_each_a_pane() {
        assert_eq!(
            shown(&["gumbo", "@felt", "okra@glass"]),
            [
                "name gumbo None",
                "new Some(\"felt\")",
                "name okra Some(\"glass\")"
            ]
        );
    }

    #[test]
    fn a_name_or_host_delish_would_refuse_is_refused_with_its_reason() {
        for bad in ["@", "-x", "--verbose", "--", "a@b@c", "gumbo@"] {
            let why = asked(vec![bad.into()]).err();
            assert!(why.is_some_and(|w| w.contains("is not a")), "{bad:?} taken");
        }
    }

    #[test]
    fn help_and_version_open_no_window_wherever_they_are() {
        for args in [&["-h"][..], &["--help"], &["gumbo", "--help", "-x"]] {
            assert!(matches!(
                asked(args.iter().map(|a| a.to_string()).collect()),
                Ok(Start::Help)
            ));
        }
        for args in [&["-V"][..], &["--version"], &["-l", "work", "-V"]] {
            assert!(matches!(
                asked(args.iter().map(|a| a.to_string()).collect()),
                Ok(Start::Version)
            ));
        }
        assert_eq!(
            shown(&["gumbo", "--", "ls", "--help"]),
            ["run Some(\"gumbo\") None ls --help"]
        );
    }

    #[test]
    fn foreground_is_a_flag_before_a_command_and_a_word_of_it_after() {
        assert!(opened(&["--foreground", "gumbo"]).foreground);
        assert!(!opened(&["gumbo"]).foreground);
        let after = opened(&["gumbo", "--", "fg", "--foreground"]);
        assert!(!after.foreground);
        assert_eq!(
            shown(&["--foreground", "gumbo", "--", "fg", "--foreground"]),
            ["run Some(\"gumbo\") None fg --foreground"]
        );
    }

    #[test]
    fn a_command_after_the_last_opening_is_run_there_its_words_joined() {
        assert_eq!(
            shown(&["gumbo", "@felt", "--", "make", "-j", "4"]),
            ["name gumbo None", "run None Some(\"felt\") make -j 4"]
        );
        assert_eq!(shown(&["b@m", "--"]), ["run Some(\"b\") Some(\"m\") "]);
    }

    #[test]
    fn no_arguments_open_nothing() {
        assert!(shown(&[]).is_empty());
    }

    #[test]
    fn a_layout_is_named_with_layout() {
        let a = opened(&["--layout", "work@stone", "gumbo"]);
        assert_eq!(
            a.layout,
            Some(Want::Join {
                name: "work".into(),
                host: Some("stone".into())
            })
        );
        assert_eq!(a.targets.len(), 1);
        assert!(
            asked(vec!["-l".into()])
                .err()
                .unwrap()
                .contains("needs a layout")
        );
        assert!(
            asked(vec!["-l".into(), "@stone".into()])
                .err()
                .unwrap()
                .contains("names no layout")
        );
        assert_eq!(opened(&[]).layout, None);
    }
}
