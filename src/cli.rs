//! What `delish`'s arguments ask for, and its help.

/// a command or a `host` op, as its help shows it
pub struct Cmd {
    pub name: &'static str,
    pub aliases: &'static [&'static str],
    /// one line, for the list of commands and the top of its own help
    pub short: &'static str,
    /// each way to call it, after `delish `
    pub usage: &'static [&'static str],
    /// what more there is to say, under the line above its usage
    pub long: &'static str,
    pub flags: &'static [(&'static str, &'static str)],
}

/// every command, in the groups the help lists them in
pub const GROUPS: &[(&str, &[Cmd])] = &[
    (
        "Sessions",
        &[
            Cmd {
                name: "join",
                aliases: &["j", "jo"],
                short: "Join a session or open a new one",
                usage: &[
                    "join [-s] [name][@host]",
                    "join [-s] [name][@host] -- <command...>",
                ],
                long: "A name is looked for on every host, or on the host given, and opened there (or here) when no
session has it. A host alone opens a new session there, and nothing at all opens one here (a host
of . is this machine too); a new session runs the login shell. A command after -- always opens a
new session, and a name in use is refused. On a terminal, Ctrl+` opens delish's pane.",
                flags: &[
                    (
                        "-s, --solo",
                        "Detach the other clients first",
                    ),
                ],
            },
            Cmd {
                name: "list",
                aliases: &["l", "li", "ls"],
                short: "List the sessions and layouts on every host",
                usage: &["list [sessions|layouts] [@host...] [--json]"],
                long: "A layout is a GUI's panes and tabs, kept by the host that owns it.",
                flags: &[(
                    "--json",
                    "One JSON object per line",
                )],
            },
            Cmd {
                name: "leave",
                aliases: &["le", "lv"],
                short: "Leave sessions running",
                usage: &["leave name[@host]..."],
                long: "",
                flags: &[],
            },
            Cmd {
                name: "rename",
                aliases: &["rn", "ren", "mv"],
                short: "Rename a session or layout",
                usage: &[
                    "rename name[@host] new-name",
                    "rename --layout name[@host] new-name",
                ],
                long: "Session and layout names are unique per host.",
                flags: &[("--layout", "Rename a layout")],
            },
            Cmd {
                name: "close",
                aliases: &["c", "kill"],
                short: "End sessions",
                usage: &[
                    "close name[@host]...",
                    "close --detached [@host...]",
                    "close --all [@host...]",
                    "close --layout name[@host]...",
                ],
                long: "",
                flags: &[
                    ("--layout", "Close layouts"),
                    (
                        "--detached",
                        "Sessions with no client",
                    ),
                    ("--all", "Every session"),
                ],
            },
        ],
    ),
    (
        "This machine",
        &[
            Cmd {
                name: "run",
                aliases: &["ru"],
                short: "Run a program here without a shell",
                usage: &["run [--] <command> [args...]"],
                long: "",
                flags: &[],
            },
            Cmd {
                name: "status",
                aliases: &["st", "stat"],
                short: "Show whether delishd runs and its version",
                usage: &["status"],
                long: "Exits 0 when delishd is this delish's version, 1 with none and 3 with another.",
                flags: &[],
            },
        ],
    ),
    (
        "Hosts",
        &[Cmd {
            name: "host",
            aliases: &["ho"],
            short: "List and change the hosts this one trusts",
            usage: &["host [op]"],
            long: "With no op it lists them.",
            flags: &[],
        }],
    ),
];

/// `host`'s ops
pub const HOST_OPS: &[Cmd] = &[
    Cmd {
        name: "list",
        aliases: &["l", "li", "ls"],
        short: "List the hosts this one trusts",
        usage: &["host list"],
        long: "",
        flags: &[],
    },
    Cmd {
        name: "add",
        aliases: &["a", "ad"],
        short: "Trust a host or change its address",
        usage: &["host add <name> <key> [address[:port]]"],
        long: "",
        flags: &[],
    },
    Cmd {
        name: "remove",
        aliases: &["r", "rm", "rem"],
        short: "Stop trusting a host",
        usage: &["host remove <name or key>"],
        long: "",
        flags: &[],
    },
    Cmd {
        name: "key",
        aliases: &["k"],
        short: "Print this machine's key",
        usage: &["host key"],
        long: "",
        flags: &[],
    },
    Cmd {
        name: "ping",
        aliases: &["pi"],
        short: "Time a verified connection to a host",
        usage: &["host ping <host>"],
        long: "",
        flags: &[],
    },
    Cmd {
        name: "route",
        aliases: &["ro"],
        short: "Show the path to a host and each hop's time",
        usage: &["host route <host>"],
        long: "",
        flags: &[],
    },
];

/// every command
pub fn commands() -> impl Iterator<Item = &'static Cmd> {
    GROUPS.iter().flat_map(|(_, cmds)| cmds.iter())
}

fn find<'a>(cmds: impl IntoIterator<Item = &'a Cmd>, word: &str) -> Option<&'a Cmd> {
    cmds.into_iter()
        .find(|c| c.name == word || c.aliases.contains(&word))
}

/// the command a word names, through its aliases; any other word as it is
fn command_word(word: &str) -> &str {
    find(commands(), word).map_or(word, |c| c.name)
}

fn is_help_flag(word: &str) -> bool {
    matches!(word, "-h" | "--help")
}

/// a block of two columns, the first padded to the longest
fn table(out: &mut String, rows: &[(&str, &str)]) {
    let w = rows.iter().map(|(a, _)| a.len()).max().unwrap_or(0);
    table_at(out, rows, w);
}

/// a block of two columns, the first padded to `w`
fn table_at(out: &mut String, rows: &[(&str, &str)], w: usize) {
    for (a, b) in rows {
        out.push_str(format!("  {a:<w$}  {b}").trim_end());
        out.push('\n');
    }
}

/// `delish`'s help: every command, grouped
pub fn help() -> String {
    let mut out = String::from(
        "Sessions on this machine and the hosts it trusts, kept by delishd

Usage:
  delish <command> [arguments]
  delish <host> [command...]    join @host -- [command...], as ssh reads
",
    );
    let w = commands().map(|c| c.name.len()).max().unwrap_or(0);
    for (group, cmds) in GROUPS {
        out.push_str(&format!("\n{group}:\n"));
        let rows: Vec<_> = cmds.iter().map(|c| (c.name, c.short)).collect();
        table_at(&mut out, &rows, w);
    }
    out.push_str("\nFlags:\n");
    table(
        &mut out,
        &[
            ("-h, --help", "Help for delish"),
            ("-V, --version", "Print delish's version"),
        ],
    );
    out.push_str("\nUse \"delish <command> --help\" for more about a command.");
    out
}

/// a command's help, or a `host` op's under `host`
pub fn help_for(cmd: &Cmd, under_host: bool) -> String {
    let mut out = format!("{}\n", cmd.short);
    if !cmd.long.is_empty() {
        out.push_str(&format!("\n{}\n", cmd.long));
    }
    out.push_str("\nUsage:\n");
    for u in cmd.usage {
        out.push_str(&format!("  delish {u}\n"));
    }
    out.push_str("\nAliases:\n");
    let names: Vec<&str> = std::iter::once(cmd.name)
        .chain(cmd.aliases.iter().copied())
        .collect();
    out.push_str(&format!("  {}\n", names.join(", ")));
    if cmd.name == "host" && !under_host {
        out.push_str("\nOps:\n");
        table(
            &mut out,
            &HOST_OPS
                .iter()
                .map(|c| (c.name, c.short))
                .collect::<Vec<_>>(),
        );
    }
    let mut flags = cmd.flags.to_vec();
    flags.push(("-h, --help", "Help for this command"));
    out.push_str("\nFlags:\n");
    table(&mut out, &flags);
    if cmd.name == "host" && !under_host {
        out.push_str("\nUse \"delish host <op> --help\" for more about an op.");
    }
    out.trim_end().to_string()
}

/// the help that a line of arguments is about: a command's, a host op's, or delish's
fn help_about(args: &[String]) -> String {
    let Some(cmd) = args.first().and_then(|w| find(commands(), w)) else {
        return help();
    };
    if cmd.name == "host"
        && let Some(op) = args.get(1).and_then(|w| find(HOST_OPS, w))
    {
        return help_for(op, true);
    }
    help_for(cmd, false)
}

/// A host of this name is this machine.
pub const THIS_MACHINE: &str = ".";

/// `name`, `name@host` or `@host`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub name: Option<String>,
    pub host: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// `command` runs in a new session
    Join {
        target: Target,
        command: Option<String>,
        solo: bool,
    },
    Leave {
        sessions: Vec<(String, Option<String>)>,
    },
    Rename {
        name: String,
        host: Option<String>,
        to: String,
    },
    Close {
        sessions: Vec<(String, Option<String>)>,
    },
    /// `close --detached` (`detached`) or `--all`: on these hosts, or every host when empty
    CloseEvery {
        hosts: Vec<String>,
        detached: bool,
    },
    List {
        hosts: Vec<String>,
        json: bool,
        show: Show,
    },
    LayoutClose {
        layouts: Vec<Target>,
    },
    LayoutRename {
        name: String,
        host: Option<String>,
        to: String,
    },
    Route {
        host: String,
    },
    Run {
        argv: Vec<String>,
    },
    Status,
    Version,
    /// the help asked for, as it prints
    Help(String),
    Ping {
        host: String,
    },
    /// `op` is `list`, `add`, `remove` or `key`
    Host {
        op: String,
        args: Vec<String>,
    },
}

/// what `list` shows
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Show {
    Both,
    Sessions,
    Layouts,
}

/// `args` are the arguments without the program's
pub fn parse(args: &[String]) -> Result<Command, String> {
    parse_words(args).map_err(|e| format!("delish: {e}\n\n{}", help_about(args)))
}

fn parse_words(args: &[String]) -> Result<Command, String> {
    let Some((first, rest)) = args.split_first() else {
        return Ok(Command::Help(help()));
    };
    if let Some(cmd) = find(commands(), first) {
        let op_help = cmd.name == "host"
            && rest.first().is_some_and(|op| find(HOST_OPS, op).is_some())
            && rest.get(1).is_some_and(|w| is_help_flag(w));
        if rest.first().is_some_and(|w| is_help_flag(w)) || op_help {
            return Ok(Command::Help(help_about(args)));
        }
    }
    match command_word(first) {
        "join" => join(rest),
        "leave" => Ok(Command::Leave {
            sessions: sessions("leave", rest)?,
        }),
        "rename" => rename(rest),
        "close" => close(rest),
        "list" => list(rest),
        "run" => {
            let argv = rest.strip_prefix(&["--".to_string()]).unwrap_or(rest);
            if argv.is_empty() {
                Err("run needs a command".into())
            } else {
                Ok(Command::Run {
                    argv: argv.to_vec(),
                })
            }
        }
        "status" => no_arguments("status", rest, Command::Status),
        "-V" | "--version" => no_arguments("--version", rest, Command::Version),
        "-h" | "--help" => no_arguments(first, rest, Command::Help(help())),
        "help" => match rest {
            [] => Ok(Command::Help(help())),
            [h] if is_help_flag(h) => Ok(Command::Help(help())),
            [cmd, ..] if find(commands(), cmd).is_none() => {
                Err(format!("no command is named {cmd}"))
            }
            [_, op, ..] if command_word(&rest[0]) == "host" && find(HOST_OPS, op).is_none() => {
                Err(format!("{op:?} is not a host op"))
            }
            [_] | [_, _] => Ok(Command::Help(help_about(rest))),
            _ => Err("help takes a command, and an op for host".into()),
        },
        "host" => host(rest),
        _ => shorthand(args),
    }
}

fn no_arguments(what: &str, rest: &[String], command: Command) -> Result<Command, String> {
    if rest.is_empty() {
        Ok(command)
    } else {
        Err(format!("{what} takes no arguments"))
    }
}

fn join(args: &[String]) -> Result<Command, String> {
    let (mut solo, mut found) = (false, None);
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--" => break,
            "-s" | "--solo" => solo = true,
            a if a.starts_with('-') => return Err(format!("unknown option {a}")),
            _ if found.is_some() => return Err("join takes one session".into()),
            a => found = Some(target(a)?),
        }
        i += 1;
    }
    let command = match args.get(i) {
        Some(_) if i + 1 == args.len() => return Err("join -- needs a command".into()),
        Some(_) => joined(&args[i + 1..]),
        None => None,
    };
    Ok(Command::Join {
        target: found.unwrap_or(Target {
            name: None,
            host: None,
        }),
        command,
        solo,
    })
}

/// `delish [--] <host> [command...]`
fn shorthand(args: &[String]) -> Result<Command, String> {
    let dashes = args.starts_with(&["--".to_string()]);
    let rest = if dashes { &args[1..] } else { args };
    let Some((host, command)) = rest.split_first() else {
        return Err("a host is needed".into());
    };
    if host.starts_with('-') && !dashes {
        return Err(format!("unknown option {host}"));
    }
    Ok(Command::Join {
        target: Target {
            name: None,
            host: Some(host_word(host.strip_prefix('@').unwrap_or(host))?),
        },
        command: joined(command),
        solo: false,
    })
}

fn rename(args: &[String]) -> Result<Command, String> {
    if let Some(rest) = args.strip_prefix(&["--layout".to_string()]) {
        let [from, to] = rest else {
            return Err("rename --layout takes a layout and its new name".into());
        };
        let Target {
            name: Some(name),
            host,
        } = target(from)?
        else {
            return Err("rename needs the layout's name".into());
        };
        return Ok(Command::LayoutRename {
            name,
            host,
            to: name_word(to)?,
        });
    }
    let [from, to] = args else {
        return Err("rename takes a session and its new name".into());
    };
    let Target {
        name: Some(name),
        host,
    } = target(from)?
    else {
        return Err("rename needs the session's name".into());
    };
    Ok(Command::Rename {
        name,
        host,
        to: name_word(to)?,
    })
}

fn close(args: &[String]) -> Result<Command, String> {
    if let Some(rest) = args.strip_prefix(&["--layout".to_string()]) {
        if rest.is_empty() {
            return Err("close --layout needs a layout's name".into());
        }
        let layouts = rest
            .iter()
            .map(|a| match target(a)? {
                Target { name: None, .. } => Err(format!("{a:?} names no layout")),
                t => Ok(t),
            })
            .collect::<Result<_, _>>()?;
        return Ok(Command::LayoutClose { layouts });
    }
    let (flags, rest): (Vec<&String>, Vec<&String>) = args
        .iter()
        .partition(|a| matches!(a.as_str(), "--detached" | "--all"));
    let detached = match flags.as_slice() {
        [] => {
            return Ok(Command::Close {
                sessions: sessions("close", args)?,
            });
        }
        [f] => f.as_str() == "--detached",
        _ => return Err("close takes one of --detached and --all".into()),
    };
    let hosts = rest
        .into_iter()
        .map(|h| match h.strip_prefix('@') {
            Some(host) => host_word(host),
            None => Err(format!("{h:?} is not a host: hosts are @host")),
        })
        .collect::<Result<_, _>>()?;
    Ok(Command::CloseEvery { hosts, detached })
}

fn host(args: &[String]) -> Result<Command, String> {
    let Some((op, args)) = args.split_first() else {
        return Ok(Command::Host {
            op: "list".into(),
            args: vec![],
        });
    };
    let Some(Cmd { name: op, .. }) = find(HOST_OPS, op) else {
        return Err(format!(
            "{op:?} is not a host op: list, add, remove, key, ping or route"
        ));
    };
    let one_host = |what: &str| match args {
        [h] => host_word(h.strip_prefix('@').unwrap_or(h)),
        _ => Err(format!("host {what} takes one host")),
    };
    Ok(match *op {
        "ping" => Command::Ping {
            host: one_host("ping")?,
        },
        "route" => Command::Route {
            host: one_host("route")?,
        },
        _ => Command::Host {
            op: op.to_string(),
            args: args.to_vec(),
        },
    })
}

fn list(args: &[String]) -> Result<Command, String> {
    let mut json = false;
    let mut hosts = Vec::new();
    let mut show = Show::Both;
    for (i, a) in args.iter().enumerate() {
        match a.strip_prefix('@') {
            _ if a == "--json" => json = true,
            _ if i == 0 && a == "sessions" => show = Show::Sessions,
            _ if i == 0 && a == "layouts" => show = Show::Layouts,
            Some(host) => hosts.push(host_word(host)?),
            None => return Err(format!("{a:?} is not a host: hosts are @host")),
        }
    }
    Ok(Command::List { hosts, json, show })
}

/// each a session's name, and its host when given
fn sessions(what: &str, args: &[String]) -> Result<Vec<(String, Option<String>)>, String> {
    if args.is_empty() {
        return Err(format!("{what} needs a name"));
    }
    args.iter()
        .map(|a| match target(a)? {
            Target {
                name: Some(name),
                host,
            } => Ok((name, host)),
            Target { name: None, .. } => Err(format!("{a:?} names no session")),
        })
        .collect()
}

pub fn target(s: &str) -> Result<Target, String> {
    match s.split_once('@') {
        None => Ok(Target {
            name: Some(name_word(s)?),
            host: None,
        }),
        Some((name, host)) => Ok(Target {
            name: (!name.is_empty()).then(|| name_word(name)).transpose()?,
            host: Some(host_word(host)?),
        }),
    }
}

fn name_word(s: &str) -> Result<String, String> {
    if s.is_empty() || s.starts_with('-') || s.contains('@') || s.chars().any(char::is_whitespace) {
        Err(format!(
            "{s:?} is not a session name: a name is not empty and has no @ or spaces, and does not start with -"
        ))
    } else {
        Ok(s.to_string())
    }
}

fn host_word(s: &str) -> Result<String, String> {
    if s.is_empty() || s.contains('@') || s.chars().any(char::is_whitespace) {
        Err(format!(
            "{s:?} is not a host: a host is not empty and has no @ or spaces"
        ))
    } else {
        Ok(s.to_string())
    }
}

/// the words of a command, as ssh sends them: joined with spaces
fn joined(words: &[String]) -> Option<String> {
    (!words.is_empty()).then(|| words.join(" "))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(line: &str) -> Vec<String> {
        line.split_whitespace().map(String::from).collect()
    }

    fn ok(line: &str) -> Command {
        parse(&words(line)).unwrap_or_else(|e| panic!("{line:?}: {e}"))
    }

    fn err(line: &str) -> String {
        match parse(&words(line)) {
            Ok(c) => panic!("{line:?} parsed: {c:?}"),
            Err(e) => e,
        }
    }

    fn target(name: Option<&str>, host: Option<&str>) -> Target {
        Target {
            name: name.map(String::from),
            host: host.map(String::from),
        }
    }

    fn open(name: Option<&str>, host: Option<&str>, command: Option<&str>) -> Command {
        Command::Join {
            target: target(name, host),
            command: command.map(String::from),
            solo: false,
        }
    }

    fn strings(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn no_arguments_and_help_flags_are_help() {
        for line in ["", "-h", "--help", "help", "help -h"] {
            assert_eq!(ok(line), Command::Help(help()), "{line:?}");
        }
    }

    fn help_of(line: &str) -> String {
        match ok(line) {
            Command::Help(h) => h,
            other => panic!("{line:?}: {other:?}"),
        }
    }

    #[test]
    fn a_commands_help_is_asked_after_it_or_of_help_and_names_its_aliases() {
        let h = help_of("join --help");
        assert!(h.starts_with("Join a session or open a new one\n"), "{h}");
        assert!(h.contains("\nAliases:\n  join, j, jo\n"), "{h}");
        assert!(
            h.contains("\nUsage:\n  delish join [-s] [name][@host]\n"),
            "{h}"
        );
        for line in ["j -h", "help join", "help jo"] {
            assert_eq!(help_of(line), h, "{line:?}");
        }
        let op = help_of("host rm --help");
        assert!(op.contains("\nAliases:\n  remove, r, rm, rem\n"), "{op}");
        assert_eq!(help_of("help host remove"), op);
        assert!(help_of("host -h").contains("\nOps:\n  list "));
        assert!(err("help nope").contains("no command is named nope"));
        assert!(err("help host nope").contains("not a host op"));
    }

    #[test]
    fn delishs_help_lists_each_command_once_without_its_aliases() {
        let h = help();
        for c in commands() {
            let lines: Vec<&str> = h
                .lines()
                .filter(|l| l.split_whitespace().next() == Some(c.name))
                .collect();
            assert_eq!(lines.len(), 1, "{}: {lines:?}", c.name);
            assert!(lines[0].ends_with(c.short), "{lines:?}");
        }
        assert!(!h.contains("Aliases"));
    }

    #[test]
    fn every_alias_is_its_command_and_no_word_is_two_commands() {
        for cmds in [commands().collect::<Vec<_>>(), HOST_OPS.iter().collect()] {
            let mut seen = std::collections::HashSet::new();
            for c in cmds {
                assert!(seen.insert(c.name), "{} twice", c.name);
                for a in c.aliases {
                    assert!(seen.insert(*a), "{a} twice");
                }
            }
        }
        for c in commands() {
            for a in c.aliases {
                assert_eq!(command_word(a), c.name);
            }
        }
        assert_eq!(ok("j gumbo@stone"), ok("join gumbo@stone"));
        assert_eq!(ok("kill gumbo"), ok("close gumbo"));
        assert_eq!(ok("c --all"), ok("close --all"));
        assert_eq!(ok("le gumbo"), ok("leave gumbo"));
        assert_eq!(ok("mv gumbo okra"), ok("rename gumbo okra"));
        assert_eq!(ok("ho rem stone"), ok("host remove stone"));
        assert_eq!(ok("ho pi stone"), ok("host ping stone"));
    }

    #[test]
    fn every_help_fits_a_terminal_100_columns_wide() {
        let mut all = vec![help()];
        all.extend(commands().map(|c| help_for(c, false)));
        all.extend(HOST_OPS.iter().map(|c| help_for(c, true)));
        for h in all {
            for l in h.lines() {
                assert!(l.chars().count() <= 100, "{l:?}");
            }
        }
    }

    #[test]
    fn an_error_is_followed_by_its_commands_help() {
        assert!(err("leave").ends_with(&help_for(find(commands(), "leave").unwrap(), false)));
        assert!(err("host ping").ends_with(&help_for(&HOST_OPS[4], true)));
        assert!(err("-x").ends_with(&help()));
    }

    #[test]
    fn rename_takes_a_session_and_a_new_name() {
        assert_eq!(
            ok("rename gumbo@stone okra"),
            Command::Rename {
                name: "gumbo".into(),
                host: Some("stone".into()),
                to: "okra".into()
            }
        );
        assert!(err("rename gumbo").contains("rename takes"));
        assert!(err("rename @stone okra").contains("needs the session's name"));
        assert!(err("rename gumbo ok@ra").contains("not a session name"));
    }

    #[test]
    fn version_flags_are_version_and_take_nothing_more() {
        assert_eq!(ok("--version"), Command::Version);
        assert_eq!(ok("-V"), Command::Version);
        assert!(err("--version x").contains("takes no arguments"));
    }

    #[test]
    fn status_takes_no_arguments() {
        assert_eq!(ok("status"), Command::Status);
        assert!(err("status x").contains("takes no arguments"));
    }

    #[test]
    fn a_bare_word_after_join_is_a_name_and_at_host_is_a_host() {
        for (line, name, host) in [
            ("join gumbo", Some("gumbo"), None),
            ("join @stone", None, Some("stone")),
            ("join gumbo@stone", Some("gumbo"), Some("stone")),
            ("join @.", None, Some(".")),
            ("join gumbo@.", Some("gumbo"), Some(".")),
        ] {
            assert_eq!(ok(line), open(name, host, None), "{line:?}");
        }
        assert_eq!(ok("join"), open(None, None, None));
        assert!(err("join gumbo okra").contains("join takes one session"));
    }

    #[test]
    fn the_words_after_dashes_are_joined_into_the_command_for_one_session() {
        assert_eq!(
            ok("join gumbo@stone -- zellij attach -c main"),
            open(Some("gumbo"), Some("stone"), Some("zellij attach -c main"))
        );
        assert_eq!(ok("join @. -- ls"), open(None, Some("."), Some("ls")));
        assert_eq!(ok("join -- ls -l"), open(None, None, Some("ls -l")));
        assert!(err("join --").contains("join -- needs a command"));
    }

    #[test]
    fn join_s_is_solo_before_or_after_the_session() {
        for line in ["join -s gumbo", "join gumbo --solo"] {
            assert_eq!(
                ok(line),
                Command::Join {
                    target: target(Some("gumbo"), None),
                    command: None,
                    solo: true,
                },
                "{line:?}"
            );
        }
    }

    #[test]
    fn join_refuses_a_target_that_is_not_a_name_or_a_host() {
        for line in ["join a@b@c", "join @", "join gumbo@", "join -x", "join -e"] {
            assert!(err(line).starts_with("delish: "), "{line:?}");
        }
        let empty = vec!["join".to_string(), "".to_string()];
        assert!(parse(&empty).is_err());
        let spaced = vec!["join".to_string(), "a b".to_string()];
        assert!(parse(&spaced).is_err());
    }

    #[test]
    fn the_words_that_were_commands_are_gone() {
        for gone in ["open", "attach", "detach", "o", "new", "at"] {
            assert!(find(commands(), gone).is_none(), "{gone}");
        }
    }

    #[test]
    fn a_word_that_is_not_a_command_is_a_host_to_open_on() {
        assert_eq!(ok("stone"), open(None, Some("stone"), None));
        assert_eq!(ok("@stone"), open(None, Some("stone"), None));
        assert_eq!(ok("."), open(None, Some("."), None));
    }

    #[test]
    fn the_words_after_a_host_are_joined_into_the_command_as_ssh_joins_them() {
        assert_eq!(
            ok("stone ls -l /tmp"),
            open(None, Some("stone"), Some("ls -l /tmp"))
        );
        let args = strings(&["stone", "echo", "a b"]);
        assert_eq!(
            parse(&args).unwrap(),
            open(None, Some("stone"), Some("echo a b"))
        );
    }

    #[test]
    fn a_double_dash_lets_a_host_be_named_like_a_command() {
        assert_eq!(ok("-- list"), open(None, Some("list"), None));
        assert_eq!(ok("-- join ls"), open(None, Some("join"), Some("ls")));
        assert_eq!(ok("-- status"), open(None, Some("status"), None));
    }

    #[test]
    fn a_host_shorthand_has_no_name_or_second_at() {
        assert!(err("gumbo@stone").contains("not a host"));
        assert!(err("--").contains("a host is needed"));
        assert!(matches!(
            parse(&strings(&["--", "-weird"])),
            Ok(Command::Join { target, .. }) if target.host.as_deref() == Some("-weird")
        ));
        assert!(err("-x").contains("unknown option"));
    }

    #[test]
    fn leave_takes_names_each_on_its_host_when_given() {
        assert_eq!(
            ok("leave a b@stone"),
            Command::Leave {
                sessions: vec![("a".into(), None), ("b".into(), Some("stone".into()))],
            }
        );
        assert!(err("leave").contains("leave needs a name"));
        assert!(err("leave @stone").contains("names no session"));
    }

    #[test]
    fn close_takes_names_each_on_its_host_when_given() {
        assert_eq!(
            ok("close a@stone b"),
            Command::Close {
                sessions: vec![("a".into(), Some("stone".into())), ("b".into(), None)],
            }
        );
        assert!(err("close").contains("close needs a name"));
        assert!(err("close @stone").contains("names no session"));
    }

    #[test]
    fn close_detached_or_all_is_on_every_host_unless_told_hosts() {
        for (line, hosts, detached) in [
            ("close --detached", vec![], true),
            ("close --all", vec![], false),
            (
                "close --detached @stone @glass",
                strings(&["stone", "glass"]),
                true,
            ),
            ("close @stone --all", strings(&["stone"]), false),
        ] {
            assert_eq!(ok(line), Command::CloseEvery { hosts, detached }, "{line}");
        }
        assert!(err("close --all gumbo").contains("not a host"));
        assert!(err("close --all --detached").contains("one of"));
    }

    #[test]
    fn list_takes_hosts_and_json_and_ls_is_its_alias() {
        for (line, hosts, json) in [
            ("list", vec![], false),
            ("list --json", vec![], true),
            ("list @stone @glass", vec!["stone", "glass"], false),
            ("list @stone --json", vec!["stone"], true),
            ("list --json @stone", vec!["stone"], true),
        ] {
            let want = Command::List {
                hosts: strings(&hosts),
                json,
                show: Show::Both,
            };
            assert_eq!(ok(line), want, "{line:?}");
            assert_eq!(ok(&line.replacen("list", "ls", 1)), want, "{line:?}");
        }
        assert!(err("list stone").contains("is not a host"));
        for (line, show) in [
            ("list sessions", Show::Sessions),
            ("ls layouts @stone --json", Show::Layouts),
        ] {
            assert!(
                matches!(ok(line), Command::List { show: s, .. } if s == show),
                "{line}"
            );
        }
        assert!(
            err("list @stone layouts").contains("is not a host"),
            "what to list comes first"
        );
    }

    #[test]
    fn a_layout_is_closed_or_renamed_with_layout() {
        assert_eq!(
            ok("close --layout work@stone home"),
            Command::LayoutClose {
                layouts: vec![
                    Target {
                        name: Some("work".into()),
                        host: Some("stone".into())
                    },
                    Target {
                        name: Some("home".into()),
                        host: None
                    },
                ]
            }
        );
        assert!(err("close --layout").contains("needs a layout"));
        assert!(err("close --layout @stone").contains("names no layout"));
        assert_eq!(
            ok("rename --layout work@stone play"),
            Command::LayoutRename {
                name: "work".into(),
                host: Some("stone".into()),
                to: "play".into()
            }
        );
        assert!(err("rename --layout work").contains("its new name"));
    }

    #[test]
    fn host_ping_and_route_take_one_host() {
        for op in ["ping", "route"] {
            let want = |host: &str| match op {
                "ping" => Command::Ping { host: host.into() },
                _ => Command::Route { host: host.into() },
            };
            assert_eq!(ok(&format!("host {op} stone")), want("stone"));
            assert_eq!(ok(&format!("host {op} @stone")), want("stone"));
            assert!(err(&format!("host {op}")).contains("one host"));
            assert!(err(&format!("host {op} a b")).contains("one host"));
        }
    }

    #[test]
    fn run_keeps_its_argv_as_given_after_an_optional_double_dash() {
        let argv = strings(&["echo", "a b", "--", "-x"]);
        let with = [vec!["run".to_string(), "--".to_string()], argv.clone()].concat();
        let without = [vec!["run".to_string()], argv.clone()].concat();
        assert_eq!(parse(&with).unwrap(), Command::Run { argv: argv.clone() });
        assert_eq!(parse(&without).unwrap(), Command::Run { argv });
        assert!(err("run").contains("run needs a command"));
        assert!(err("run --").contains("run needs a command"));
    }

    #[test]
    fn host_takes_an_op_by_name_or_alias_and_is_list_alone() {
        let host = |op: &str, args: &[&str]| Command::Host {
            op: op.into(),
            args: strings(args),
        };
        assert_eq!(ok("host"), host("list", &[]));
        assert_eq!(ok("ho ls"), host("list", &[]));
        assert_eq!(
            ok("host add glass k1 glass.lan"),
            host("add", &["glass", "k1", "glass.lan"])
        );
        assert_eq!(ok("host ad glass k1"), host("add", &["glass", "k1"]));
        for rm in ["remove", "r", "rm", "rem"] {
            assert_eq!(ok(&format!("host {rm} glass")), host("remove", &["glass"]));
        }
        assert_eq!(ok("host k"), host("key", &[]));
        assert!(err("host glass k1").contains("not a host op"));
    }

    #[test]
    fn the_words_now_under_host_are_not_commands() {
        for gone in ["peer", "peers", "unpeer", "key", "ping", "route", "tidy"] {
            assert!(find(commands(), gone).is_none(), "{gone}");
        }
    }

    #[test]
    fn there_is_no_escape_flag_any_more() {
        for line in ["join -e ^ gumbo@stone", "-e none stone"] {
            assert!(parse(&words(line)).is_err(), "{line:?}");
        }
    }
}
