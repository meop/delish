//! What `delish`'s arguments ask for.

pub const USAGE: &str = "usage: delish <command> [arguments]
       delish [-e <char>] <host> [command...]       open @host [command...], as ssh reads

sessions                                                         aliases
  open    [-e <char>] [name][@host] [command...]                 o, op, new
  attach  [-e <char>] [-d] name[@host]                           a, at, join
          [-e <char>] [-d] name[@host] -c [@host] [command...]
  detach  name...                                                d, de, leave
  close   name...                                                c, kill
          --detached [@host...]           every session with no client
          --all [@host...]                every session
  list    [@host...] [--json]                                    l, li, ls

this machine
  run     [--] <command> [args...]                               ru
  shell   [-c <command>]                                         sh
  status                                                         st, stat

hosts
  host    <op>, list when none                                   ho
    list                                  the hosts trusted      l, li, ls
    add     <name> <key> [address[:port]] or changes its line    a, ad
    remove  <name or key>                                        r, rm, rem
    key                                   this machine's key     k
    ping    <host>                                               pi
    route   <host>                                               ro

  -h, --help, help    this help
  -V, --version       the version

-e <char> (or DELISH_ESCAPE) is the escape character, -e none for none. a host of . is this
machine, and a host named like a command is reached as open @host";

/// every command word and its aliases, as the usage lists them
pub const COMMANDS: &[(&str, &[&str])] = &[
    ("open", &["o", "op", "new"]),
    ("attach", &["a", "at", "join"]),
    ("detach", &["d", "de", "leave"]),
    ("close", &["c", "kill"]),
    ("list", &["l", "li", "ls"]),
    ("run", &["ru"]),
    ("shell", &["sh"]),
    ("status", &["st", "stat"]),
    ("host", &["ho"]),
    ("help", &[]),
];

/// `host`'s ops and their aliases, as the usage lists them
pub const HOST_OPS: &[(&str, &[&str])] = &[
    ("list", &["l", "li", "ls"]),
    ("add", &["a", "ad"]),
    ("remove", &["r", "rm", "rem"]),
    ("key", &["k"]),
    ("ping", &["pi"]),
    ("route", &["ro"]),
];

/// the command a word names, through its aliases; any other word as it is
fn command_word(word: &str) -> &str {
    COMMANDS
        .iter()
        .find(|(name, aliases)| *name == word || aliases.contains(&word))
        .map_or(word, |(name, _)| name)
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
    /// `escape` is the byte to escape with, `None` for no escapes
    Open {
        target: Target,
        command: Option<String>,
        escape: Option<u8>,
    },
    /// `create` is `-c`: where (`None`: this machine) and what to run (`None`: the login shell)
    Attach {
        name: String,
        host: Option<String>,
        create: Option<(Option<String>, Option<String>)>,
        exclusive: bool,
        escape: Option<u8>,
    },
    Detach {
        names: Vec<String>,
    },
    Close {
        names: Vec<String>,
    },
    /// `close --detached` (`detached`) or `--all`: on these hosts, or every host when empty
    CloseEvery {
        hosts: Vec<String>,
        detached: bool,
    },
    List {
        hosts: Vec<String>,
        json: bool,
    },
    Route {
        host: String,
    },
    Run {
        argv: Vec<String>,
    },
    Shell {
        command: Option<String>,
    },
    Status,
    Version,
    Help,
    Ping {
        host: String,
    },
    /// `op` is `list`, `add`, `remove` or `key`
    Host {
        op: String,
        args: Vec<String>,
    },
}

const DEFAULT_ESCAPE: u8 = b'~';

/// `args` are the arguments without the program's; `escape_env` is `DELISH_ESCAPE`.
pub fn parse(args: &[String], escape_env: Option<&str>) -> Result<Command, String> {
    parse_words(args, escape_env).map_err(|e| format!("delish: {e}\n{USAGE}"))
}

fn parse_words(args: &[String], escape_env: Option<&str>) -> Result<Command, String> {
    let Some((first, rest)) = args.split_first() else {
        return Ok(Command::Help);
    };
    match command_word(first) {
        "open" => open(rest, escape_env),
        "attach" => attach(rest, escape_env),
        "detach" => Ok(Command::Detach {
            names: names("detach", rest)?,
        }),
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
        "shell" => match rest {
            [] => Ok(Command::Shell { command: None }),
            [c, command] if c == "-c" => Ok(Command::Shell {
                command: Some(command.clone()),
            }),
            _ => Err("shell takes -c <command> or nothing".into()),
        },
        "status" => no_arguments("status", rest, Command::Status),
        "-V" | "--version" => no_arguments("--version", rest, Command::Version),
        "-h" | "--help" | "help" => Ok(Command::Help),
        "host" => host(rest),
        _ => shorthand(args, escape_env),
    }
}

fn no_arguments(what: &str, rest: &[String], command: Command) -> Result<Command, String> {
    if rest.is_empty() {
        Ok(command)
    } else {
        Err(format!("{what} takes no arguments"))
    }
}

fn open(args: &[String], escape_env: Option<&str>) -> Result<Command, String> {
    let (escape, rest) = escape_flags(args)?;
    let (target, command) = match rest.split_first() {
        None => (
            Target {
                name: None,
                host: None,
            },
            &[][..],
        ),
        Some((t, command)) => (target(t)?, command),
    };
    Ok(Command::Open {
        target,
        command: joined(command),
        escape: resolve_escape(escape, escape_env)?,
    })
}

/// `delish [-e <char>] [--] <host> [command...]`
fn shorthand(args: &[String], escape_env: Option<&str>) -> Result<Command, String> {
    let (escape, flagged) = escape_flags(args)?;
    let dashes = flagged.starts_with(&["--".to_string()]);
    let rest = if dashes { &flagged[1..] } else { flagged };
    let Some((host, command)) = rest.split_first() else {
        return Err("a host is needed".into());
    };
    if host.starts_with('-') && !dashes {
        return Err(format!("unknown option {host}"));
    }
    Ok(Command::Open {
        target: Target {
            name: None,
            host: Some(host_word(host.strip_prefix('@').unwrap_or(host))?),
        },
        command: joined(command),
        escape: resolve_escape(escape, escape_env)?,
    })
}

fn attach(args: &[String], escape_env: Option<&str>) -> Result<Command, String> {
    let mut escape = None;
    let mut exclusive = false;
    let mut create: Option<Option<String>> = None;
    let mut name: Option<Target> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-e" => {
                i += 1;
                escape = Some(escape_value(args.get(i))?);
            }
            "-d" => exclusive = true,
            "-c" => {
                let host = match args.get(i + 1) {
                    Some(h) if h.starts_with('@') => {
                        i += 1;
                        Some(host_word(&h[1..])?)
                    }
                    _ => None,
                };
                create = Some(host);
            }
            a if name.is_none() && a.starts_with('-') => return Err(format!("unknown option {a}")),
            a if name.is_none() => name = Some(target(a)?),
            _ => break,
        }
        i += 1;
    }
    let command = joined(&args[i..]);
    let Some(Target {
        name: Some(name),
        host,
    }) = name
    else {
        return Err("attach needs a name".into());
    };
    if command.is_some() && create.is_none() {
        return Err("attach takes a command only with -c".into());
    }
    Ok(Command::Attach {
        name,
        host,
        create: create.map(|h| (h, command)),
        exclusive,
        escape: resolve_escape(escape, escape_env)?,
    })
}

fn close(args: &[String]) -> Result<Command, String> {
    let (flags, rest): (Vec<&String>, Vec<&String>) = args
        .iter()
        .partition(|a| matches!(a.as_str(), "--detached" | "--all"));
    let detached = match flags.as_slice() {
        [] => {
            return Ok(Command::Close {
                names: names("close", args)?,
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
    let Some((op, _)) = HOST_OPS
        .iter()
        .find(|(name, aliases)| name == op || aliases.contains(&op.as_str()))
    else {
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
    for a in args {
        match a.strip_prefix('@') {
            _ if a == "--json" => json = true,
            Some(host) => hosts.push(host_word(host)?),
            None => return Err(format!("{a:?} is not a host: hosts are @host")),
        }
    }
    Ok(Command::List { hosts, json })
}

fn names(what: &str, args: &[String]) -> Result<Vec<String>, String> {
    if args.is_empty() {
        return Err(format!("{what} needs a name"));
    }
    args.iter().map(|a| name_word(a)).collect()
}

fn target(s: &str) -> Result<Target, String> {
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

/// leading `-e <char>` flags, and the rest; the last one wins
fn escape_flags(args: &[String]) -> Result<(Option<Option<u8>>, &[String]), String> {
    let mut escape = None;
    let mut rest = args;
    while let Some((flag, tail)) = rest.split_first() {
        if flag != "-e" {
            break;
        }
        escape = Some(escape_value(tail.first())?);
        rest = &tail[1..];
    }
    Ok((escape, rest))
}

fn escape_value(value: Option<&String>) -> Result<Option<u8>, String> {
    match value {
        None => Err("-e needs a character or none".into()),
        Some(v) => escape_char("-e", v),
    }
}

fn escape_char(from: &str, s: &str) -> Result<Option<u8>, String> {
    let mut chars = s.chars();
    match (chars.next(), chars.next()) {
        _ if s == "none" => Ok(None),
        (Some(c), None) if c.is_ascii() => Ok(Some(c as u8)),
        _ => Err(format!(
            "{from} {s:?} is not an escape: one ASCII character, or none"
        )),
    }
}

/// the flag if there was one, else the environment's, else `~`
fn resolve_escape(flag: Option<Option<u8>>, env: Option<&str>) -> Result<Option<u8>, String> {
    match (flag, env) {
        (Some(e), _) => Ok(e),
        (None, Some(v)) if !v.is_empty() => escape_char("DELISH_ESCAPE", v),
        (None, _) => Ok(Some(DEFAULT_ESCAPE)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(line: &str) -> Vec<String> {
        line.split_whitespace().map(String::from).collect()
    }

    fn ok(line: &str) -> Command {
        parse(&words(line), None).unwrap_or_else(|e| panic!("{line:?}: {e}"))
    }

    fn err(line: &str) -> String {
        match parse(&words(line), None) {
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
        Command::Open {
            target: target(name, host),
            command: command.map(String::from),
            escape: Some(b'~'),
        }
    }

    fn strings(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn no_arguments_and_help_flags_are_help() {
        for line in ["", "-h", "--help", "help"] {
            assert_eq!(ok(line), Command::Help, "{line:?}");
        }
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
    fn every_alias_is_its_command_and_the_usage_lists_it_on_the_commands_line() {
        let mut seen = std::collections::HashSet::new();
        for (name, aliases) in COMMANDS {
            assert!(seen.insert(*name), "{name} twice");
            for a in *aliases {
                assert!(seen.insert(*a), "{a} twice");
                assert_eq!(command_word(a), *name);
            }
            if *name == "help" {
                continue;
            }
            let line = USAGE
                .lines()
                .find(|l| l.split_whitespace().next() == Some(name))
                .unwrap_or_else(|| panic!("{name} is not in the usage"));
            if !aliases.is_empty() {
                assert!(line.ends_with(&aliases.join(", ")), "{line:?}");
            }
        }
        assert_eq!(ok("o gumbo@stone"), ok("open gumbo@stone"));
        assert_eq!(ok("join gumbo"), ok("attach gumbo"));
        assert_eq!(ok("kill gumbo"), ok("close gumbo"));
        assert_eq!(ok("c --all"), ok("close --all"));
        assert_eq!(ok("leave gumbo"), ok("detach gumbo"));
        assert_eq!(ok("ho rem stone"), ok("host remove stone"));
        assert_eq!(ok("ho pi stone"), ok("host ping stone"));
    }

    #[test]
    fn the_usage_fits_a_terminal_100_columns_wide() {
        for l in USAGE.lines() {
            assert!(l.chars().count() <= 100, "{l:?}");
        }
    }

    #[test]
    fn an_error_ends_with_the_usage() {
        assert!(err("attach").ends_with(USAGE));
    }

    #[test]
    fn a_bare_word_after_open_is_a_name_and_at_host_is_a_host() {
        for (line, name, host) in [
            ("open", None, None),
            ("open gumbo", Some("gumbo"), None),
            ("open @stone", None, Some("stone")),
            ("open gumbo@stone", Some("gumbo"), Some("stone")),
            ("open @.", None, Some(".")),
            ("open gumbo@.", Some("gumbo"), Some(".")),
        ] {
            assert_eq!(ok(line), open(name, host, None), "{line:?}");
        }
    }

    #[test]
    fn the_words_after_the_target_of_open_are_joined_into_the_command() {
        assert_eq!(
            ok("open gumbo@stone zellij attach -c main"),
            open(Some("gumbo"), Some("stone"), Some("zellij attach -c main"))
        );
        assert_eq!(ok("open @. ls"), open(None, Some("."), Some("ls")));
    }

    #[test]
    fn a_command_word_after_the_target_of_open_is_not_a_flag() {
        assert_eq!(
            ok("open gumbo -e none -d"),
            open(Some("gumbo"), None, Some("-e none -d"))
        );
    }

    #[test]
    fn open_refuses_a_target_that_is_not_a_name_or_a_host() {
        for line in ["open a@b@c", "open @", "open gumbo@", "open -x", "open -e"] {
            assert!(err(line).starts_with("delish: "), "{line:?}");
        }
        let empty = vec!["open".to_string(), "".to_string()];
        assert!(parse(&empty, None).is_err());
        let spaced = vec!["open".to_string(), "a b".to_string()];
        assert!(parse(&spaced, None).is_err());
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
            parse(&args, None).unwrap(),
            open(None, Some("stone"), Some("echo a b"))
        );
    }

    #[test]
    fn a_double_dash_lets_a_host_be_named_like_a_command() {
        assert_eq!(ok("-- list"), open(None, Some("list"), None));
        assert_eq!(ok("-- open ls"), open(None, Some("open"), Some("ls")));
        assert_eq!(
            ok("-e none -- status"),
            Command::Open {
                target: target(None, Some("status")),
                command: None,
                escape: None
            }
        );
    }

    #[test]
    fn a_host_shorthand_has_no_name_or_second_at() {
        assert!(err("gumbo@stone").contains("not a host"));
        assert!(err("--").contains("a host is needed"));
        assert!(matches!(
            parse(&strings(&["-e", "none", "--", "-weird"]), None),
            Ok(Command::Open { target: Target { host: Some(h), .. }, .. }) if h == "-weird"
        ));
        assert!(err("-x").contains("unknown option"));
    }

    #[test]
    fn attach_takes_a_name_with_or_without_a_host() {
        for (line, name, host) in [
            ("attach gumbo", "gumbo", None),
            ("attach gumbo@stone", "gumbo", Some("stone")),
        ] {
            assert_eq!(
                ok(line),
                Command::Attach {
                    name: name.into(),
                    host: host.map(String::from),
                    create: None,
                    exclusive: false,
                    escape: Some(b'~'),
                },
                "{line:?}"
            );
        }
    }

    #[test]
    fn attach_needs_a_name() {
        for line in ["attach", "attach -d", "attach @stone", "attach -c @stone"] {
            assert!(err(line).contains("attach needs a name"), "{line:?}");
        }
    }

    #[test]
    fn attach_d_is_exclusive_before_or_after_the_name() {
        for line in ["attach -d gumbo", "attach gumbo -d"] {
            assert!(
                matches!(
                    ok(line),
                    Command::Attach {
                        exclusive: true,
                        ..
                    }
                ),
                "{line:?}"
            );
        }
    }

    #[test]
    fn attach_c_creates_where_given_and_runs_the_joined_command() {
        let create = |c: Option<(Option<&str>, Option<&str>)>| {
            c.map(|(h, cmd)| (h.map(String::from), cmd.map(String::from)))
        };
        for (line, want) in [
            ("attach gumbo -c", (None, None)),
            ("attach gumbo -c @stone", (Some("stone"), None)),
            ("attach gumbo -c zsh -l", (None, Some("zsh -l"))),
            (
                "attach gumbo -c @stone zellij attach -c main",
                (Some("stone"), Some("zellij attach -c main")),
            ),
            ("attach -c @glass gumbo pwsh", (Some("glass"), Some("pwsh"))),
        ] {
            match ok(line) {
                Command::Attach {
                    name, create: c, ..
                } => {
                    assert_eq!(name, "gumbo", "{line:?}");
                    assert_eq!(c, create(Some(want)), "{line:?}");
                }
                other => panic!("{line:?}: {other:?}"),
            }
        }
    }

    #[test]
    fn attach_c_and_d_and_a_host_together() {
        assert_eq!(
            ok("attach -d gumbo@glass -c @stone pwsh"),
            Command::Attach {
                name: "gumbo".into(),
                host: Some("glass".into()),
                create: Some((Some("stone".into()), Some("pwsh".into()))),
                exclusive: true,
                escape: Some(b'~'),
            }
        );
    }

    #[test]
    fn attach_takes_a_command_only_with_c() {
        assert!(err("attach gumbo zsh").contains("only with -c"));
    }

    #[test]
    fn detach_takes_names() {
        assert_eq!(
            ok("detach a b"),
            Command::Detach {
                names: strings(&["a", "b"])
            }
        );
        assert!(err("detach").contains("detach needs a name"));
        assert!(err("detach a@stone").contains("not a session name"));
    }

    #[test]
    fn close_takes_names() {
        assert_eq!(
            ok("close a b"),
            Command::Close {
                names: strings(&["a", "b"]),
            }
        );
        assert!(err("close").contains("close needs a name"));
        assert!(err("close @stone").contains("not a session name"));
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
            };
            assert_eq!(ok(line), want, "{line:?}");
            assert_eq!(ok(&line.replacen("list", "ls", 1)), want, "{line:?}");
        }
        assert!(err("list stone").contains("is not a host"));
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
        assert_eq!(
            parse(&with, None).unwrap(),
            Command::Run { argv: argv.clone() }
        );
        assert_eq!(parse(&without, None).unwrap(), Command::Run { argv });
        assert!(err("run").contains("run needs a command"));
        assert!(err("run --").contains("run needs a command"));
    }

    #[test]
    fn shell_takes_c_and_a_command_or_nothing() {
        assert_eq!(ok("shell"), Command::Shell { command: None });
        let args = strings(&["shell", "-c", "ls -l"]);
        assert_eq!(
            parse(&args, None).unwrap(),
            Command::Shell {
                command: Some("ls -l".into())
            }
        );
        assert!(err("shell -c").contains("shell takes"));
        assert!(err("shell ls").contains("shell takes"));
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
    fn every_host_op_and_alias_is_listed_under_host() {
        let block: Vec<&str> = USAGE
            .lines()
            .skip_while(|l| l.split_whitespace().next() != Some("host"))
            .skip(1)
            .take(HOST_OPS.len())
            .collect();
        let mut seen = std::collections::HashSet::new();
        for ((name, aliases), line) in HOST_OPS.iter().zip(&block) {
            assert!(seen.insert(*name), "{name} twice");
            for a in *aliases {
                assert!(seen.insert(*a), "{a} twice");
            }
            assert_eq!(line.split_whitespace().next(), Some(*name), "{line:?}");
            assert!(line.ends_with(&aliases.join(", ")), "{line:?}");
        }
    }

    #[test]
    fn the_words_now_under_host_are_not_commands() {
        for gone in ["peer", "peers", "unpeer", "key", "ping", "route", "tidy"] {
            assert!(
                !COMMANDS
                    .iter()
                    .any(|(n, a)| *n == gone || a.contains(&gone)),
                "{gone}"
            );
        }
    }

    fn escape_of(line: &str, env: Option<&str>) -> Result<Option<u8>, String> {
        match parse(&words(line), env)? {
            Command::Open { escape, .. } | Command::Attach { escape, .. } => Ok(escape),
            other => panic!("{line:?}: {other:?}"),
        }
    }

    #[test]
    fn the_escape_is_a_tilde_without_a_flag_or_the_environment() {
        for line in ["open", "attach gumbo", "stone"] {
            assert_eq!(escape_of(line, None), Ok(Some(b'~')), "{line:?}");
        }
    }

    #[test]
    fn the_escape_flag_goes_before_the_target_of_open_attach_and_the_host_shorthand() {
        for line in [
            "open -e ^ gumbo@stone",
            "attach -e ^ gumbo",
            "attach gumbo -e ^",
            "-e ^ stone",
            "-e ^ stone ls",
        ] {
            assert_eq!(escape_of(line, None), Ok(Some(b'^')), "{line:?}");
        }
    }

    #[test]
    fn the_escape_none_is_no_escape() {
        assert_eq!(escape_of("open -e none gumbo@stone", None), Ok(None));
        assert_eq!(escape_of("-e none stone", None), Ok(None));
    }

    #[test]
    fn the_environment_sets_the_escape_when_there_is_no_flag() {
        assert_eq!(escape_of("open", Some("^")), Ok(Some(b'^')));
        assert_eq!(escape_of("open", Some("none")), Ok(None));
        assert_eq!(escape_of("stone", Some("^")), Ok(Some(b'^')));
        assert_eq!(escape_of("open", Some("")), Ok(Some(b'~')));
    }

    #[test]
    fn the_escape_flag_wins_over_the_environment() {
        assert_eq!(escape_of("open -e # x", Some("^")), Ok(Some(b'#')));
        assert_eq!(escape_of("open -e none x", Some("^")), Ok(None));
        assert_eq!(escape_of("open -e ^ x", Some("none")), Ok(Some(b'^')));
    }

    #[test]
    fn the_last_escape_flag_wins() {
        assert_eq!(escape_of("open -e ^ -e # x", None), Ok(Some(b'#')));
    }

    #[test]
    fn an_escape_of_more_than_one_character_is_an_error_unless_it_is_none() {
        for line in [
            "open -e ab x",
            "attach -e ab x",
            "-e ab stone",
            "open -e é x",
        ] {
            assert!(err(line).contains("not an escape"), "{line:?}");
        }
        assert!(err("open -e").contains("-e needs"));
        let bad = parse(&words("open"), Some("ab")).unwrap_err();
        assert!(bad.contains("DELISH_ESCAPE"));
    }

    #[test]
    fn a_bad_environment_escape_does_not_stop_commands_that_have_no_escape() {
        assert_eq!(
            parse(&words("list"), Some("ab")),
            Ok(Command::List {
                hosts: vec![],
                json: false
            })
        );
        assert!(parse(&words("open -e ^"), Some("ab")).is_ok());
    }
}
