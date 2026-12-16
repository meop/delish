//! The user's login shell: on unix the account's, started with `-l` so the whole profile loads; on windows pwsh 7,
//! which loads its profile as it is. An interactive zsh or pwsh gets delish's prompt marks (OSC 133), set up the way
//! ghostty and VS Code set up theirs, and nushell its own marks turned on, unless `config` says `marks off`.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

#[cfg_attr(windows, allow(dead_code))]
const ZSHENV: &str = include_str!("zshenv");
#[cfg_attr(windows, allow(dead_code))]
const MARKS_ZSH: &str = include_str!("marks.zsh");
const MARKS_PS1: &str = include_str!("marks.ps1");

/// the login shell as it is started: `hooks` go after `argv` and `env` on top of delishd's; the session is listed as
/// `argv` alone
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Login {
    pub argv: Vec<String>,
    pub hooks: Vec<String>,
    pub env: Vec<(String, String)>,
}

/// the login shell, interactive (with marks, when `interactive` and config allow) or running `cmd`
pub fn login(cmd: Option<&str>, interactive: bool) -> Result<Login, String> {
    let marks = cmd.is_none() && interactive && crate::keys::marks();
    #[cfg(unix)]
    {
        let shell = account_shell();
        let kind = if marks { kind(&shell) } else { None };
        let marks = match kind {
            Some(Kind::Zsh) => install("zsh", &[(".zshenv", ZSHENV), ("marks.zsh", MARKS_ZSH)])
                .map(|zdotdir| Marks::Zsh {
                    zdotdir,
                    users: std::env::var("ZDOTDIR").ok(),
                }),
            Some(Kind::Pwsh) => {
                pwsh_marks(&crate::sock::dir().join("shell").join("pwsh")).map(Marks::Pwsh)
            }
            Some(Kind::Nu) => Some(Marks::Nu),
            None => None,
        };
        Ok(unix_login(&shell, cmd, marks.unwrap_or(Marks::None)))
    }
    #[cfg(windows)]
    {
        let pwsh = pwsh().ok_or_else(|| {
            format!(
                "no pwsh 7 to start: neither {} nor {}",
                gitbin_pwsh().display(),
                winget_pwsh().display()
            )
        })?;
        let script = marks
            .then(|| pwsh_marks(&crate::sock::dir().join("shell").join("pwsh")))
            .flatten();
        Ok(windows_login(&pwsh, cmd, script.as_deref()))
    }
}

/// the shells delish marks the prompts of
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Zsh,
    Pwsh,
    Nu,
}

pub fn kind(shell: &str) -> Option<Kind> {
    match Path::new(shell).file_name()?.to_str()? {
        "zsh" => Some(Kind::Zsh),
        "pwsh" => Some(Kind::Pwsh),
        "nu" => Some(Kind::Nu),
        _ => None,
    }
}

/// how a unix login shell gets its marks
#[derive(Debug, PartialEq, Eq)]
pub enum Marks {
    None,
    /// zsh reads delish's `.zshenv` in `zdotdir` first, which puts the user's ZDOTDIR (or none) back
    Zsh {
        zdotdir: PathBuf,
        users: Option<String>,
    },
    /// pwsh's script, run after the profile
    Pwsh(PathBuf),
    /// nushell marks its prompts itself, once its config says so: turned on after the user's config
    Nu,
}

pub fn unix_login(shell: &str, cmd: Option<&str>, marks: Marks) -> Login {
    // pwsh takes -l only as its first argument
    let mut argv = vec![shell.to_string(), "-l".to_string()];
    if kind(shell) == Some(Kind::Pwsh) {
        argv.push("-NoLogo".into());
    }
    if let Some(c) = cmd {
        argv.push("-c".into());
        argv.push(c.into());
    }
    let mut env = Vec::new();
    let mut hooks = Vec::new();
    match marks {
        Marks::None => {}
        Marks::Zsh { zdotdir, users } => {
            env.push(("ZDOTDIR".into(), zdotdir.to_string_lossy().into_owned()));
            if let Some(u) = users {
                env.push(("DELISH_ZSH_ZDOTDIR".into(), u));
            }
        }
        Marks::Pwsh(script) => hooks = pwsh_hooks(&script),
        Marks::Nu => {
            hooks = vec![
                "--execute".into(),
                "$env.config.shell_integration.osc133 = true".into(),
            ]
        }
    }
    Login { argv, hooks, env }
}

/// pwsh dot-sources the marks script after its profile, and stays at the prompt
fn pwsh_hooks(script: &Path) -> Vec<String> {
    vec![
        "-NoExit".into(),
        "-Command".into(),
        format!(". '{}'", script.to_string_lossy().replace('\'', "''")),
    ]
}

/// `-NoExit -Command` runs the marks after the profile and stays at the prompt
pub fn windows_login(pwsh: &Path, cmd: Option<&str>, script: Option<&Path>) -> Login {
    let mut argv = vec![pwsh.to_string_lossy().into_owned(), "-NoLogo".to_string()];
    if let Some(c) = cmd {
        argv.push("-c".into());
        argv.push(c.into());
    }
    let hooks = script.map(pwsh_hooks).unwrap_or_default();
    Login {
        argv,
        hooks,
        env: Vec::new(),
    }
}

/// the scripts for `shell` in `~/.delish/shell/<shell>`, written when they differ from this delish's; the folder, or
/// none when it cannot be written
#[cfg(unix)]
fn install(shell: &str, files: &[(&str, &str)]) -> Option<PathBuf> {
    install_in(&crate::sock::dir().join("shell").join(shell), files)
}

/// pwsh's marks written in `dir`: the script itself, which pwsh dot-sources, not its folder
fn pwsh_marks(dir: &Path) -> Option<PathBuf> {
    install_in(dir, &[("marks.ps1", MARKS_PS1)]).map(|d| d.join("marks.ps1"))
}

fn install_in(dir: &Path, files: &[(&str, &str)]) -> Option<PathBuf> {
    static N: AtomicU64 = AtomicU64::new(0);
    std::fs::create_dir_all(dir).ok()?;
    for (name, body) in files {
        let file = dir.join(name);
        if std::fs::read_to_string(&file).is_ok_and(|b| b == *body) {
            continue;
        }
        // its own temporary file, as two sessions can start at once
        let n = N.fetch_add(1, Ordering::Relaxed);
        let tmp = dir.join(format!("{name}.{}.{n}", std::process::id()));
        std::fs::write(&tmp, body).ok()?;
        std::fs::rename(&tmp, &file).ok()?;
    }
    Some(dir.to_path_buf())
}

/// the account's entry, then SHELL, then sh
#[cfg(unix)]
fn account_shell() -> String {
    let pw = unsafe { libc::getpwuid(libc::getuid()) };
    if !pw.is_null() {
        let shell = unsafe { (*pw).pw_shell };
        if !shell.is_null() {
            let s = unsafe { std::ffi::CStr::from_ptr(shell) }
                .to_string_lossy()
                .into_owned();
            if !s.is_empty() {
                return s;
            }
        }
    }
    std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into())
}

#[cfg(windows)]
fn gitbin_pwsh() -> PathBuf {
    crate::sock::home().join(".bin").join("pwsh.exe")
}

#[cfg(windows)]
fn winget_pwsh() -> PathBuf {
    let programs = std::env::var_os("ProgramFiles").unwrap_or_else(|| r"C:\Program Files".into());
    PathBuf::from(programs)
        .join("PowerShell")
        .join("7")
        .join("pwsh.exe")
}

/// gitbin's, linked into `~\.bin`, else winget's
#[cfg(windows)]
fn pwsh() -> Option<PathBuf> {
    [gitbin_pwsh(), winget_pwsh()]
        .into_iter()
        .find(|p| p.exists())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_unix_login_shell_takes_l_and_a_command_after_c() {
        assert_eq!(
            unix_login("/bin/zsh", None, Marks::None).argv,
            ["/bin/zsh", "-l"]
        );
        assert_eq!(
            unix_login("/bin/zsh", Some("git status"), Marks::None).argv,
            ["/bin/zsh", "-l", "-c", "git status"]
        );
        assert_eq!(
            unix_login("/usr/bin/pwsh", Some("ls"), Marks::None).argv,
            ["/usr/bin/pwsh", "-l", "-NoLogo", "-c", "ls"]
        );
    }

    #[test]
    fn zsh_with_marks_starts_in_delishs_zdotdir_and_keeps_the_users() {
        let dir = PathBuf::from("/home/u/.delish/shell/zsh");
        let zsh = |users| Marks::Zsh {
            zdotdir: dir.clone(),
            users,
        };
        let l = unix_login("/bin/zsh", None, zsh(None));
        assert_eq!(l.env, [("ZDOTDIR".to_string(), dir.display().to_string())]);
        assert!(l.hooks.is_empty());
        let l = unix_login("/bin/zsh", None, zsh(Some("/home/u/.config/zsh".into())));
        assert_eq!(
            l.env[1],
            ("DELISH_ZSH_ZDOTDIR".into(), "/home/u/.config/zsh".into())
        );
    }

    #[test]
    fn pwsh_on_unix_runs_its_marks_after_the_profile_as_on_windows() {
        let l = unix_login(
            "/usr/bin/pwsh",
            None,
            Marks::Pwsh("/home/u/.delish/shell/pwsh/marks.ps1".into()),
        );
        assert_eq!(l.argv, ["/usr/bin/pwsh", "-l", "-NoLogo"]);
        assert_eq!(
            l.hooks,
            [
                "-NoExit",
                "-Command",
                ". '/home/u/.delish/shell/pwsh/marks.ps1'"
            ]
        );
    }

    #[test]
    fn nushell_has_its_own_marks_turned_on_after_the_users_config() {
        let l = unix_login("/usr/bin/nu", None, Marks::Nu);
        assert_eq!(l.argv, ["/usr/bin/nu", "-l"]);
        assert_eq!(
            l.hooks,
            ["--execute", "$env.config.shell_integration.osc133 = true"]
        );
    }

    #[test]
    fn zsh_pwsh_and_nushell_are_marked_and_nothing_else() {
        assert_eq!(kind("/usr/bin/zsh"), Some(Kind::Zsh));
        assert_eq!(kind("zsh"), Some(Kind::Zsh));
        assert_eq!(kind("/home/u/.gitbin/bin/pwsh"), Some(Kind::Pwsh));
        assert_eq!(kind("/usr/bin/nu"), Some(Kind::Nu));
        for other in ["/bin/bash", "/usr/bin/zsh5", "/usr/bin/fish", ""] {
            assert_eq!(kind(other), None, "{other}");
        }
    }

    #[test]
    fn pwsh_takes_nologo_a_command_after_c_and_its_marks_after_the_profile() {
        let pwsh = Path::new(r"C:\Users\u\.bin\pwsh.exe");
        let pwsh_s = pwsh.to_string_lossy().into_owned();
        assert_eq!(
            windows_login(pwsh, None, None).argv,
            [pwsh_s.as_str(), "-NoLogo"]
        );
        assert_eq!(
            windows_login(pwsh, Some("git status"), None).argv,
            [pwsh_s.as_str(), "-NoLogo", "-c", "git status"]
        );
        let l = windows_login(pwsh, None, Some(Path::new(r"C:\Users\o'b\marks.ps1")));
        assert_eq!(
            l.hooks,
            ["-NoExit", "-Command", r". 'C:\Users\o''b\marks.ps1'"]
        );
    }

    #[test]
    fn pwsh_is_given_its_marks_script_not_the_folder() {
        let home = std::env::temp_dir().join(format!("delish-pwsh-{}", std::process::id()));
        let script = pwsh_marks(&home.join("pwsh")).unwrap();
        assert!(script.ends_with("marks.ps1"), "{}", script.display());
        assert_eq!(std::fs::read_to_string(&script).unwrap(), MARKS_PS1);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn the_scripts_are_written_once_and_again_when_they_differ() {
        let home = std::env::temp_dir().join(format!("delish-shell-{}", std::process::id()));
        let dir = home.join("zsh");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("marks.zsh"), "old").unwrap();
        let wrote = install_in(&dir, &[("marks.zsh", MARKS_ZSH), (".zshenv", ZSHENV)]).unwrap();
        assert_eq!(
            std::fs::read_to_string(wrote.join("marks.zsh")).unwrap(),
            MARKS_ZSH
        );
        assert_eq!(
            std::fs::read_to_string(wrote.join(".zshenv")).unwrap(),
            ZSHENV
        );
        assert_eq!(
            std::fs::read_dir(&dir).unwrap().count(),
            2,
            "no temporary files left"
        );
        let _ = std::fs::remove_dir_all(&home);
    }
}
