//! Which program asked `delishd` for something on its socket, for the log: the process at the other end, the `delish`
//! that was run, and the processes that started it, so that an action shows whose it was (a shell, an agent, a
//! script). The kernel says the process; its parents are read as they are when it asks. A parent that has ended since
//! ends the chain, and on windows a parent's id may by then be another process's.

use crate::sock::Stream;

/// the most processes shown, the asking one first
const CHAIN: usize = 6;

/// the asking process's id, if the system says
pub fn pid(s: &Stream) -> Option<u32> {
    peer_pid(s)
}

/// the process `pid` and its parents, as `pid 41 delish < zsh < claude`
pub fn describe(pid: Option<u32>) -> String {
    match pid {
        Some(pid) => format!("pid {pid} {}", chain(pid, process).join(" < ")),
        None => "a process delishd cannot see".into(),
    }
}

/// the names of `pid` and its parents, as `lookup` gives each name and parent, up to the first it cannot, or init
fn chain(pid: u32, lookup: impl Fn(u32) -> Option<(String, u32)>) -> Vec<String> {
    let mut names = Vec::new();
    let mut at = pid;
    while names.len() < CHAIN {
        let Some((name, parent)) = lookup(at) else {
            break;
        };
        names.push(name);
        if parent <= 1 || parent == at {
            break;
        }
        at = parent;
    }
    if names.is_empty() {
        names.push("(ended)".into());
    }
    names
}

#[cfg(target_os = "linux")]
fn peer_pid(s: &Stream) -> Option<u32> {
    use std::os::fd::AsRawFd;
    let mut cred = libc::ucred {
        pid: 0,
        uid: 0,
        gid: 0,
    };
    let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    let r = unsafe {
        libc::getsockopt(
            s.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&raw mut cred).cast(),
            &mut len,
        )
    };
    (r == 0 && cred.pid > 0).then_some(cred.pid as u32)
}

/// its name and its parent, from `/proc/<pid>/stat`: `pid (name) state ppid ...`, the name in parentheses that may
/// hold any character, a `)` too
#[cfg(target_os = "linux")]
fn process(pid: u32) -> Option<(String, u32)> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    parse_stat(&stat)
}

#[cfg(any(target_os = "linux", test))]
fn parse_stat(stat: &str) -> Option<(String, u32)> {
    let (open, close) = (stat.find('(')?, stat.rfind(')')?);
    let name = stat.get(open + 1..close)?.to_string();
    let parent = stat
        .get(close + 1..)?
        .split_whitespace()
        .nth(1)?
        .parse()
        .ok()?;
    Some((name, parent))
}

#[cfg(target_os = "macos")]
fn peer_pid(s: &Stream) -> Option<u32> {
    use std::os::fd::AsRawFd;
    let mut pid: libc::pid_t = 0;
    let mut len = std::mem::size_of::<libc::pid_t>() as libc::socklen_t;
    let r = unsafe {
        libc::getsockopt(
            s.as_raw_fd(),
            libc::SOL_LOCAL,
            libc::LOCAL_PEERPID,
            (&raw mut pid).cast(),
            &mut len,
        )
    };
    (r == 0 && pid > 0).then_some(pid as u32)
}

#[cfg(target_os = "macos")]
fn process(pid: u32) -> Option<(String, u32)> {
    let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
    let got = unsafe {
        libc::proc_pidinfo(
            pid as libc::c_int,
            libc::PROC_PIDTBSDINFO,
            0,
            (&raw mut info).cast(),
            size,
        )
    };
    if got != size {
        return None;
    }
    let text = |chars: &[libc::c_char]| {
        let bytes: Vec<u8> = chars
            .iter()
            .take_while(|&&c| c != 0)
            .map(|&c| c as u8)
            .collect();
        String::from_utf8_lossy(&bytes).into_owned()
    };
    let name = Some(text(&info.pbi_name))
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| text(&info.pbi_comm));
    Some((name, info.pbi_ppid))
}

#[cfg(windows)]
fn peer_pid(s: &Stream) -> Option<u32> {
    use std::os::windows::io::AsRawSocket;
    use windows_sys::Win32::Networking::WinSock::{SIO_AF_UNIX_GETPEERPID, WSAIoctl};
    let mut pid: u32 = 0;
    let mut returned: u32 = 0;
    let r = unsafe {
        WSAIoctl(
            s.as_raw_socket() as usize,
            SIO_AF_UNIX_GETPEERPID,
            std::ptr::null(),
            0,
            (&raw mut pid).cast(),
            std::mem::size_of::<u32>() as u32,
            &mut returned,
            std::ptr::null_mut(),
            None,
        )
    };
    (r == 0 && pid > 0).then_some(pid)
}

/// its name and its parent, from a snapshot of every process: windows has no lookup of one
#[cfg(windows)]
fn process(pid: u32) -> Option<(String, u32)> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };
    let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snap == INVALID_HANDLE_VALUE {
        return None;
    }
    let mut entry: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
    entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
    let mut found = None;
    let mut more = unsafe { Process32FirstW(snap, &mut entry) } != 0;
    while more {
        if entry.th32ProcessID == pid {
            let end = entry
                .szExeFile
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(entry.szExeFile.len());
            let name = String::from_utf16_lossy(&entry.szExeFile[..end]);
            let name = name.strip_suffix(".exe").unwrap_or(&name).to_string();
            found = Some((name, entry.th32ParentProcessID));
            break;
        }
        more = unsafe { Process32NextW(snap, &mut entry) } != 0;
    }
    unsafe { CloseHandle(snap) };
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_chain_runs_from_the_asking_process_up_to_init_or_the_first_parent_gone() {
        let table = |pid| match pid {
            40 => Some(("delish".to_string(), 30)),
            30 => Some(("zsh".to_string(), 20)),
            20 => Some(("claude".to_string(), 1)),
            7 => Some(("loop".to_string(), 7)),
            9 => Some(("orphan".to_string(), 99)),
            _ => None,
        };
        assert_eq!(chain(40, table), ["delish", "zsh", "claude"]);
        assert_eq!(chain(7, table), ["loop"]);
        assert_eq!(chain(9, table), ["orphan"]);
        assert_eq!(chain(5, table), ["(ended)"]);
        let deep = |pid: u32| Some((format!("p{pid}"), pid + 1));
        assert_eq!(chain(10, deep).len(), CHAIN);
    }

    #[test]
    fn a_stat_line_gives_the_name_in_its_parentheses_and_the_parent_after_the_state() {
        assert_eq!(
            parse_stat("41 (delish) S 30 41 30 0 -1"),
            Some(("delish".into(), 30))
        );
        assert_eq!(
            parse_stat("41 (a (b) c) R 7 41"),
            Some(("a (b) c".into(), 7))
        );
        assert_eq!(parse_stat("41 delish S 30"), None);
    }

    #[test]
    fn the_process_at_the_other_end_of_a_socket_is_this_one() {
        let dir = std::env::temp_dir().join(format!("delish-peer-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("p.sock");
        let _ = std::fs::remove_file(&path);
        let listener = crate::sock::Listener::bind(&path).unwrap();
        let _client = Stream::connect(&path).unwrap();
        let (server, _) = listener.accept().unwrap();
        assert_eq!(pid(&server), Some(std::process::id()));
        let said = describe(pid(&server));
        assert!(
            said.starts_with(&format!("pid {} ", std::process::id())),
            "{said}"
        );
        assert!(!said.contains("(ended)"), "{said}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
