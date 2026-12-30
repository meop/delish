//! The app's icon: built into the program on Windows, given to the window on X11, on Linux put where a desktop
//! finds it by the window's app id, and given to the Dock on macOS, which takes one from an app bundle only.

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
         Exec={}\nIcon={APP_ID}\nTerminal=false\nCategories=System;Utility;\nStartupWMClass={APP_ID}\n",
        quoted(exe)
    )
}

/// a path as an entry's Exec takes it: quoted, with what is special in quotes escaped and `%` doubled
fn quoted(path: &str) -> String {
    let mut out = String::from("\"");
    for c in path.chars() {
        match c {
            '"' | '`' | '$' | '\\' => out.push_str(&format!("\\{c}")),
            '%' => out.push_str("%%"),
            c => out.push(c),
        }
    }
    out.push('"');
    // an entry's values escape backslashes themselves
    out.replace('\\', "\\\\")
}

/// whether a program is a build in a cargo target folder, which never becomes the desktop's
fn built_in_place(exe: &std::path::Path) -> bool {
    exe.components().any(|c| c.as_os_str() == "target")
}

/// the app's icon in the Dock
#[cfg(target_os = "macos")]
fn dock() {
    use objc2::{AllocAnyThread, MainThreadMarker};
    use objc2_app_kit::{NSApplication, NSImage};
    use objc2_foundation::NSData;
    let Some(main) = MainThreadMarker::new() else {
        return;
    };
    let Some(image) = NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(PNG)) else {
        log("the icon: AppKit took no image from it");
        return;
    };
    // SAFETY: on the main thread, as AppKit requires
    unsafe { NSApplication::sharedApplication(main).setApplicationIconImage(Some(&image)) };
}

/// on macOS, the icon given to the Dock; on Linux, the icon and desktop entry written to the user's share, each only
/// when it differs, unless this is a build run from where it was built
pub fn install() {
    #[cfg(target_os = "macos")]
    dock();
    if !cfg!(target_os = "linux") {
        return;
    }
    let (Some(home), Ok(exe)) = (std::env::var_os("HOME"), std::env::current_exe()) else {
        return;
    };
    if built_in_place(&exe) {
        return;
    }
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
    use super::{APP_ID, PNG, built_in_place, entry, quoted};

    #[test]
    fn the_desktop_entry_runs_this_program_and_names_the_windows_app_id() {
        let e = entry("/home/u/.cargo/bin/delish-gui");
        assert!(e.contains("\nExec=\"/home/u/.cargo/bin/delish-gui\"\n"));
        assert!(!e.contains("TerminalEmulator"), "it takes no -e");
        assert!(e.contains(&format!("\nIcon={APP_ID}\n")));
        assert!(e.contains(&format!("\nStartupWMClass={APP_ID}\n")));
    }

    #[test]
    fn the_icon_is_a_256_pixel_png() {
        let i = image::load_from_memory(PNG).unwrap();
        assert_eq!((i.width(), i.height()), (256, 256));
    }

    #[test]
    fn an_exec_path_is_quoted_with_its_specials_escaped() {
        assert_eq!(quoted("/home/a b/x"), r#""/home/a b/x""#);
        assert_eq!(quoted("/a$b%c"), r#""/a\\$b%%c""#);
        assert_eq!(quoted(r#"/a"b"#), r#""/a\\"b""#);
    }

    #[test]
    fn a_build_in_its_target_folder_is_never_the_desktops() {
        assert!(built_in_place(std::path::Path::new(
            "/w/target/debug/delish-gui"
        )));
        assert!(!built_in_place(std::path::Path::new(
            "/home/u/.cargo/bin/delish-gui"
        )));
    }
}
