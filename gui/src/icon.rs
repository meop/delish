//! The app's icon: built into the program on Windows, given to the window on X11, and on Linux put where a desktop
//! finds it by the window's app id.

use std::sync::Arc;

use crate::log::log;

pub const APP_ID: &str = "delish-gui";

const PNG: &[u8] = include_bytes!("../assets/icon.png");

/// the icon as X11 takes it
pub fn image() -> Option<Arc<image::RgbaImage>> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    match image::load_from_memory_with_format(PNG, image::ImageFormat::Png) {
        Ok(i) => Some(Arc::new(i.to_rgba8())),
        Err(e) => {
            log(&format!("the icon: {e}"));
            None
        }
    }
}

/// the desktop entry naming this program and its icon, which a Wayland desktop shows its window with
pub fn entry(exe: &str) -> String {
    format!(
        "[Desktop Entry]\nType=Application\nName=delish\nComment=Desktop login shells in a window of layouts\n\
         Exec={exe}\nIcon={APP_ID}\nTerminal=false\nCategories=System;TerminalEmulator;\nStartupWMClass={APP_ID}\n"
    )
}

/// on Linux, the icon and desktop entry written to the user's share, each only when it differs
pub fn install() {
    if !cfg!(target_os = "linux") {
        return;
    }
    let (Some(home), Ok(exe)) = (std::env::var_os("HOME"), std::env::current_exe()) else {
        return;
    };
    let share = std::path::Path::new(&home).join(".local/share");
    let files = [
        (
            share.join(format!("icons/hicolor/256x256/apps/{APP_ID}.png")),
            PNG.to_vec(),
        ),
        (
            share.join(format!("applications/{APP_ID}.desktop")),
            entry(&exe.to_string_lossy()).into_bytes(),
        ),
    ];
    for (path, bytes) in files {
        if std::fs::read(&path).is_ok_and(|now| now == bytes) {
            continue;
        }
        let written = path
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|_| std::fs::write(&path, &bytes));
        if let Err(e) = written {
            log(&format!("{}: {e}", path.display()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{APP_ID, PNG, entry};

    #[test]
    fn the_desktop_entry_runs_this_program_and_names_the_windows_app_id() {
        let e = entry("/home/u/.cargo/bin/delish-gui");
        assert!(e.contains("\nExec=/home/u/.cargo/bin/delish-gui\n"));
        assert!(e.contains(&format!("\nIcon={APP_ID}\n")));
        assert!(e.contains(&format!("\nStartupWMClass={APP_ID}\n")));
    }

    #[test]
    fn the_icon_is_a_256_pixel_png() {
        let i = image::load_from_memory(PNG).unwrap();
        assert_eq!((i.width(), i.height()), (256, 256));
    }
}
