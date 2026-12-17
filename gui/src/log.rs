//! The GUI's log, `delish-gui.log` beside `delishd`'s and rotated as it is: what each pane joined, lost, picked up
//! again and ended with, and why. Names and hosts are on it; commands, input and copied text are not, only sizes.

use std::sync::atomic::{AtomicBool, Ordering};

/// set by the GUI as it starts: a test writes nothing to the user's log
static ON: AtomicBool = AtomicBool::new(false);

#[cfg(test)]
pub static HEARD: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

pub fn path() -> std::path::PathBuf {
    delish::sock::dir().join("delish-gui.log")
}

pub fn log(msg: &str) {
    #[cfg(test)]
    HEARD.lock().unwrap().push(msg.to_string());
    if ON.load(Ordering::Relaxed) {
        line(&path(), msg);
    }
}

/// one line, with the process it came from: windows share the log
fn line(path: &std::path::Path, msg: &str) {
    delish::server::log_to(path, &format!("pid {} {msg}", std::process::id()));
}

/// the log turned on, and a panic put on it before the process ends
pub fn start() {
    ON.store(true, Ordering::Relaxed);
    let before = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        log(&format!("panic: {info}"));
        before(info);
    }));
    log(&format!("started, version {}", env!("CARGO_PKG_VERSION")));
}

/// the first bytes of an id, enough to tell sessions and panes apart on the log
pub fn short(id: &[u8]) -> String {
    id.iter().take(4).map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_line_names_its_process_and_is_one_line() {
        let dir = std::env::temp_dir().join(format!("delish-gui-log-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("delish-gui.log");
        super::line(&path, "gumbo@here: lost\nforged");
        let text = std::fs::read_to_string(&path).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(text.lines().count(), 1, "{text:?}");
        let pid = format!(" pid {} gumbo@here: lostforged", std::process::id());
        assert!(text.trim_end().ends_with(&pid), "{text:?}");
    }

    #[test]
    fn an_id_is_shown_by_its_first_four_bytes() {
        assert_eq!(super::short(&[0xab, 1, 0, 0xff, 9, 9]), "ab0100ff");
    }
}
