//! The user's login shell: on unix the account's, started with `-l` so the whole profile loads; on windows pwsh 7,
//! which loads its profile as it is. An interactive zsh or pwsh gets delish's prompt marks (OSC 133), set up the way
//! ghostty and VS Code set up theirs, unless `config` says `marks off`; nushell marks its own prompts.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

#[cfg_attr(windows, allow(dead_code))]
const ZSHENV: &str = include_str!("zshenv");
#[cfg_attr(windows, allow(dead_code))]
const MARKS_ZSH: &str = include_str!("marks.zsh");
#[cfg_attr(unix, allow(dead_code))]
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
        let zdotdir = (marks && is_zsh(&shell))
            .then(|| install("zsh", &[(".zshenv", ZSHENV), ("marks.zsh", MARKS_ZSH)]))
            .flatten();
        Ok(unix_login(
            &shell,
            cmd,
            zdotdir.as_deref(),
            std::env::var("ZDOTDIR").ok(),
        ))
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

pub fn is_zsh(shell: &str) -> bool {
    Path::new(shell).file_name().is_some_and(|n| n == "zsh")
}

/// with `zdotdir`, zsh reads delish's `.zshenv` first, which puts the user's ZDOTDIR (or none) back
pub fn unix_login(
    shell: &str,
    cmd: Option<&str>,
    zdotdir: Option<&Path>,
    users: Option<String>,
) -> Login {
    let mut argv = vec![shell.to_string(), "-l".to_string()];
    if let Some(c) = cmd {
        argv.push("-c".into());
        argv.push(c.into());
    }
    let mut env = Vec::new();
    if let Some(dir) = zdotdir {
        env.push(("ZDOTDIR".into(), dir.to_string_lossy().into_owned()));
        if let Some(u) = users {
            env.push(("DELISH_ZSH_ZDOTDIR".into(), u));
        }
    }
    Login {
        argv,
        hooks: Vec::new(),
        env,
    }
}

/// `-NoExit -Command` runs the marks after the profile and stays at the prompt
pub fn windows_login(pwsh: &Path, cmd: Option<&str>, script: Option<&Path>) -> Login {
    let mut argv = vec![pwsh.to_string_lossy().into_owned(), "-NoLogo".to_string()];
    if let Some(c) = cmd {
        argv.push("-c".into());
        argv.push(c.into());
    }
    let hooks = match script {
        Some(s) => vec![
            "-NoExit".into(),
            "-Command".into(),
            format!(". '{}'", s.to_string_lossy().replace('\'', "''")),
        ],
        None => Vec::new(),
    };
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
#[cfg(any(windows, test))]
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
            unix_login("/bin/zsh", None, None, None).argv,
            ["/bin/zsh", "-l"]
        );
        assert_eq!(
            unix_login("/bin/zsh", Some("git status"), None, None).argv,
            ["/bin/zsh", "-l", "-c", "git status"]
        );
    }

    #[test]
    fn zsh_with_marks_starts_in_delishs_zdotdir_and_keeps_the_users() {
        let dir = Path::new("/home/u/.delish/shell/zsh");
        let l = unix_login("/bin/zsh", None, Some(dir), None);
        assert_eq!(l.env, [("ZDOTDIR".to_string(), dir.display().to_string())]);
        assert!(l.hooks.is_empty());
        let l = unix_login(
            "/bin/zsh",
            None,
            Some(dir),
            Some("/home/u/.config/zsh".into()),
        );
        assert_eq!(
            l.env[1],
            ("DELISH_ZSH_ZDOTDIR".into(), "/home/u/.config/zsh".into())
        );
        assert!(
            unix_login("/bin/zsh", None, None, Some("x".into()))
                .env
                .is_empty()
        );
    }

    #[test]
    fn only_zsh_is_zsh() {
        assert!(is_zsh("/usr/bin/zsh") && is_zsh("zsh"));
        assert!(!is_zsh("/bin/bash") && !is_zsh("/usr/bin/zsh5") && !is_zsh("/usr/bin/nu"));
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
