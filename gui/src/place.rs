//! a window's place, size and display, kept for its next start

use std::cell::RefCell;
use std::collections::HashMap;

use gpui_kit::{App, Bounds, Pixels, Window, WindowBounds, WindowId, point, px, size};

use crate::look;

/// where a window was last while neither maximized nor full screen, and on which display
struct Windowed {
    bounds: Bounds<Pixels>,
    display_uuid: Option<String>,
}

/// what a window was last while not full screen: its place, none until it is first neither maximized nor full
/// screen, and whether it was maximized
#[derive(Default)]
struct Seen {
    windowed: Option<Windowed>,
    maximized: bool,
}

fn display_uuid(window: &Window, cx: &App) -> Option<String> {
    window
        .display(cx)
        .and_then(|d| d.uuid().ok())
        .map(|u| u.to_string())
}

/// the window moved or resized: a maximized or full screen window's own place is the one it had before
pub fn seen_place(window: &Window, cx: &App) {
    let id = window.window_handle().window_id();
    let bounds = window.window_bounds();
    let fullscreen = matches!(bounds, WindowBounds::Fullscreen(_));
    let windowed = match bounds {
        WindowBounds::Windowed(bounds) => Some(Windowed {
            bounds,
            display_uuid: display_uuid(window, cx),
        }),
        _ => None,
    };
    let maximized = maximized(window);
    WINDOWED.with_borrow_mut(|w| {
        let seen = w.entry(id).or_default();
        if windowed.is_some() {
            seen.windowed = windowed;
        }
        if !fullscreen {
            seen.maximized = maximized;
        }
    });
}

/// whether the window is maximized, or will be when it is restored from the taskbar
#[cfg(windows)]
fn maximized(window: &Window) -> bool {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetWindowPlacement, SW_SHOWMAXIMIZED, SW_SHOWMINIMIZED, WINDOWPLACEMENT,
        WPF_RESTORETOMAXIMIZED,
    };
    let Ok(RawWindowHandle::Win32(h)) = HasWindowHandle::window_handle(window).map(|h| h.as_raw())
    else {
        return window.is_maximized();
    };
    let mut p = WINDOWPLACEMENT {
        length: size_of::<WINDOWPLACEMENT>() as u32,
        // SAFETY: WINDOWPLACEMENT is plain data, valid all zeros
        ..unsafe { std::mem::zeroed() }
    };
    // SAFETY: the handle is this live window's, and p is sized as the call requires
    if unsafe { GetWindowPlacement(h.hwnd.get() as _, &mut p) } == 0 {
        return window.is_maximized();
    }
    p.showCmd == SW_SHOWMAXIMIZED as u32
        || (p.showCmd == SW_SHOWMINIMIZED as u32 && p.flags & WPF_RESTORETOMAXIMIZED != 0)
}

#[cfg(not(windows))]
fn maximized(window: &Window) -> bool {
    window.is_maximized()
}

/// the window's place, size, display and whether it is maximized, kept for the next run, once
pub fn keep_place(window: &Window, cx: &App) {
    let id = window.window_handle().window_id();
    // a window not followed is one already kept, as the quit after its close asks again
    if WINDOWED.with_borrow(|w| !w.contains_key(&id)) {
        return;
    }
    seen_place(window, cx);
    let Seen {
        windowed,
        maximized,
    } = WINDOWED
        .with_borrow_mut(|w| w.remove(&id))
        .unwrap_or_default();
    let now = display_uuid(window, cx);
    look::keep(|st| {
        if let Some(Windowed {
            bounds: b,
            display_uuid,
        }) = windowed
        {
            st.window = Some([
                b.origin.x.into(),
                b.origin.y.into(),
                b.size.width.into(),
                b.size.height.into(),
            ]);
            st.display_uuid = display_uuid;
        }
        if maximized && let Some(u) = now {
            // a window's place is kept against its display, so another display's is of no use
            if st.display_uuid.as_ref() != Some(&u) {
                st.window = None;
            }
            st.display_uuid = Some(u);
        }
        // full screen is not kept: a window closed full screen keeps what it came from
        st.maximized = maximized;
    })
}

/// a kept place moved wholly onto its display, if it is on it at all and fits it
pub fn onto(b: Bounds<Pixels>, d: Bounds<Pixels>) -> Option<Bounds<Pixels>> {
    if !d.intersects(&b) || b.size.width > d.size.width || b.size.height > d.size.height {
        return None;
    }
    let x = b
        .origin
        .x
        .clamp(d.origin.x, d.origin.x + d.size.width - b.size.width);
    let y = b
        .origin
        .y
        .clamp(d.origin.y, d.origin.y + d.size.height - b.size.height);
    Some(Bounds::new(point(x, y), b.size))
}

/// the window's size when it has no place kept: the largest 16:9 size within 80% of the display, and at least 720p
pub fn first_size(work: Option<gpui_kit::Size<Pixels>>) -> gpui_kit::Size<Pixels> {
    const SIZES: [(f32, f32); 3] = [(1920., 1080.), (1600., 900.), (1280., 720.)];
    let fits = |(w, h): (f32, f32)| {
        work.is_some_and(|a| w <= f32::from(a.width) * 0.8 && h <= f32::from(a.height) * 0.8)
    };
    let (w, h) = SIZES
        .into_iter()
        .find(|s| fits(*s))
        .unwrap_or(SIZES[SIZES.len() - 1]);
    size(px(w), px(h))
}

thread_local! {
    /// each open window's place as it moves, written to disk only when it closes
    static WINDOWED: RefCell<HashMap<WindowId, Seen>> = RefCell::default();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_first_window_is_the_largest_16_9_size_within_80_percent_of_the_display() {
        use gpui_kit::{px, size};
        let on = |w: f32, h: f32| first_size(Some(size(px(w), px(h))));
        assert_eq!(on(2560., 1400.), size(px(1920.), px(1080.)));
        assert_eq!(on(1920., 1040.), size(px(1280.), px(720.)));
        assert_eq!(on(2048., 1130.), size(px(1600.), px(900.)));
        assert_eq!(on(1280., 680.), size(px(1280.), px(720.)));
        assert_eq!(first_size(None), size(px(1280.), px(720.)));
    }

    #[test]
    fn a_kept_place_is_moved_onto_its_display_and_let_go_when_it_is_off_it_or_too_big() {
        use gpui_kit::{Bounds, point, px, size};
        let b =
            |x: f32, y: f32, w: f32, h: f32| Bounds::new(point(px(x), px(y)), size(px(w), px(h)));
        let d = b(0., 0., 1920., 1080.);
        assert_eq!(
            onto(b(100., 50., 1200., 760.), d),
            Some(b(100., 50., 1200., 760.))
        );
        assert_eq!(
            onto(b(1000., -200., 1200., 760.), d),
            Some(b(720., 0., 1200., 760.))
        );
        assert_eq!(onto(b(3000., 50., 1200., 760.), d), None);
        assert_eq!(onto(b(0., 0., 2560., 1440.), d), None);
    }
}
