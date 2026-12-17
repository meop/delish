//! A command on a pseudo terminal: openpty on unix, the console's own ConPTY on windows. What the server needs of it
//! is a reader and a writer for the terminal, and a control to resize, wait on, kill and close it.

use std::io;

use crate::msg::Spawn;

#[cfg(unix)]
mod unix;
#[cfg(unix)]
use unix as os;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows as os;

#[cfg(unix)]
pub use os::hang_up_all;
#[cfg(target_os = "linux")]
pub use os::scopes;
pub use os::{Control, Reader, Writer};

/// `start`, which starts a process, run where no pty or pipe is half opened: a process started by anything other than
/// `spawn` would otherwise keep a session's terminal or pipe it was never given. every process the server starts
/// outside `spawn` goes through here
pub fn starting<T>(start: impl FnOnce() -> T) -> T {
    os::starting(start)
}

/// the command's outputs (the terminal, and stdout when it is a pipe), its input and its control
pub fn spawn(s: &Spawn) -> io::Result<(Vec<Reader>, Writer, Control)> {
    os::spawn(s)
}
