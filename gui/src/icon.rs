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
/// the program as it was started: a shim's path, which outlives the versioned program it runs. Started by its own path,
/// as an entry written before there was a shim does, it is the program of its name on PATH, a shim's when there is one;
/// else this program's
fn started(exe: &std::path::Path) -> std::path::PathBuf {
    let path = std::env::var_os("PATH");
    launcher(std::env::args_os().next().as_deref(), path.as_deref(), exe)
}

fn launcher(
    arg0: Option<&std::ffi::OsStr>,
    path: Option<&std::ffi::OsStr>,
    exe: &std::path::Path,
) -> std::path::PathBuf {
    let Some(arg0) = arg0.map(std::path::Path::new) else {
        return exe.to_path_buf();
    };
    let on_path = |name: &std::ffi::OsStr| {
        path.into_iter()
            .flat_map(std::env::split_paths)
            .map(|d| d.join(name))
            .find(|p| p.is_file())
    };
    let itself =
        |p: &std::path::Path| std::fs::canonicalize(p).ok() == std::fs::canonicalize(exe).ok();
    let found = if arg0.is_absolute() && !itself(arg0) {
        Some(arg0.to_path_buf())
    } else if arg0.is_absolute() || arg0.components().count() == 1 {
        arg0.file_name().and_then(on_path)
    } else {
        None
    };
    found
        .filter(|p| p.is_file())
        .unwrap_or_else(|| exe.to_path_buf())
}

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
            entry(&started(&exe).to_string_lossy()).into_bytes(),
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
    use super::{APP_ID, PNG, built_in_place, entry, launcher, quoted};

    #[test]
    fn the_desktop_entry_runs_this_program_and_names_the_windows_app_id() {
        let e = entry("/home/u/.cargo/bin/delish-gui");
        assert!(e.contains("\nExec=\"/home/u/.cargo/bin/delish-gui\"\n"));
        assert!(!e.contains("TerminalEmulator"), "it takes no -e");
        assert!(e.contains(&format!("\nIcon={APP_ID}\n")));
        assert!(e.contains(&format!("\nStartupWMClass={APP_ID}\n")));
    }

    #[test]
    fn the_entry_runs_the_program_as_it_was_started_a_shim_by_name_or_path_else_this_one() {
        let dir = std::env::temp_dir().join(format!("delish-launcher-{}", std::process::id()));
        let bin = dir.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let shim = bin.join("delish-gui");
        std::fs::write(&shim, "").unwrap();
        let exe = dir.join("0.26.0/delish-gui");
        std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
        std::fs::write(&exe, "").unwrap();
        let path = std::env::join_paths([dir.join("none"), bin.clone()]).unwrap();
        let by = |arg0: &str| launcher(Some(arg0.as_ref()), Some(&path), &exe);
        assert_eq!(by("delish-gui"), shim, "by name, found on PATH");
        assert_eq!(by(shim.to_str().unwrap()), shim, "by its path");
        assert_eq!(
            by("./delish-gui"),
            exe,
            "a relative path names no place to come back to"
        );
        assert_eq!(by("/nowhere/delish-gui"), exe);
        assert_eq!(
            by(exe.to_str().unwrap()),
            shim,
            "started by its own path, as an older entry does, it takes the one on PATH"
        );
        let bare = std::env::join_paths([dir.join("none")]).unwrap();
        assert_eq!(launcher(Some(exe.as_os_str()), Some(&bare), &exe), exe);
        assert_eq!(launcher(None, Some(&path), &exe), exe);
        std::fs::remove_dir_all(&dir).unwrap();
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
