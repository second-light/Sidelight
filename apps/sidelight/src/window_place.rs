//! The main window opens at the size and place it was left: hidden at first, put there, then shown, so it never
//! jumps. The Mac keeps the place itself (the window's frame autosave); Windows in the settings file, saved when the
//! window closes and at Quit. A place off every screen (one since unplugged) opens in the middle. Linux opens it in
//! the middle at its least size.

use iced::{Task, window};

/// Opens the main window where it was left.
pub(crate) fn open() -> (window::Id, Task<window::Id>) {
    let (id, opened) = window::open(crate::defaults::main_window());
    (id, opened.then(place_and_show))
}

fn place_and_show(id: window::Id) -> Task<window::Id> {
    let place = if kept() {
        window::run(id, restore).discard()
    } else {
        Task::none()
    };
    place
        .chain(window::set_mode(id, window::Mode::Windowed))
        .chain(Task::done(id))
}

/// A test build's pictures (`SIDELIGHT_PREVIEW_*`) open in the middle and keep nothing.
fn kept() -> bool {
    option_env!("SIDELIGHT_TEST_SWITCHES").is_none()
        || !std::env::vars_os()
            .any(|(name, _)| name.to_string_lossy().starts_with("SIDELIGHT_PREVIEW"))
}

#[cfg(target_os = "macos")]
fn restore(window: &dyn window::Window) {
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSScreen, NSView};
    use objc2_foundation::{NSIntersectsRect, NSRectFromString, NSString, NSUserDefaults};
    use window::raw_window_handle::RawWindowHandle;

    let Ok(handle) = window.window_handle() else {
        return;
    };
    let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
        return;
    };
    // SAFETY: the window's own view, alive as long as `window`, on the main thread where windows run.
    let view = unsafe { handle.ns_view.cast::<NSView>().as_ref() };
    let Some(window) = view.window() else {
        return;
    };
    let kept = NSUserDefaults::standardUserDefaults()
        .stringForKey(&NSString::from_str("NSWindow Frame Sidelight"))
        .map(|kept| NSRectFromString(&kept));
    let screens = NSScreen::screens(MainThreadMarker::from(view));
    // Puts the window where it was kept, then keeps it as it changes.
    if !window.setFrameAutosaveName(&NSString::from_str("Sidelight")) {
        log::warn!("The window's size and place can't be kept");
    } else if kept.is_some_and(|kept| {
        !screens
            .iter()
            .any(|screen| NSIntersectsRect(screen.frame(), kept))
    }) {
        // macOS brings a place off every screen back near where it was; as on Windows, it opens in the middle.
        window.center();
    }
}

#[cfg(windows)]
pub(crate) use windows_place::keep;
#[cfg(windows)]
use windows_place::restore;

/// The window's place is kept as it changes, on the Mac, and not at all on Linux.
#[cfg(not(windows))]
pub(crate) fn keep() {}

#[cfg(not(any(target_os = "macos", windows)))]
fn restore(_: &dyn window::Window) {}

#[cfg(windows)]
mod windows_place {
    use std::sync::atomic::{AtomicIsize, Ordering::Relaxed};

    use iced::window::{self, raw_window_handle::RawWindowHandle};
    use sidelight_store::{AccountStore, WindowPlace};
    use windows_sys::Win32::Foundation::{POINT, RECT};
    use windows_sys::Win32::Graphics::Gdi::{MONITOR_DEFAULTTONULL, MonitorFromRect};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetWindowPlacement, SW_HIDE, SW_SHOWMAXIMIZED, SW_SHOWMINIMIZED, SetWindowPlacement,
        WINDOWPLACEMENT, WPF_RESTORETOMAXIMIZED,
    };

    /// The open main window, for `keep`; 0 while there's none.
    static OPEN: AtomicIsize = AtomicIsize::new(0);

    fn store() -> Option<AccountStore> {
        AccountStore::load_sync(&Some(crate::remote::store_path())).ok()
    }

    fn placement() -> WINDOWPLACEMENT {
        WINDOWPLACEMENT {
            length: size_of::<WINDOWPLACEMENT>() as u32,
            flags: 0,
            showCmd: 0,
            ptMinPosition: POINT { x: -1, y: -1 },
            ptMaxPosition: POINT { x: -1, y: -1 },
            rcNormalPosition: RECT {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            },
        }
    }

    pub(super) fn restore(window: &dyn window::Window) {
        let Ok(handle) = window.window_handle() else {
            return;
        };
        let RawWindowHandle::Win32(handle) = handle.as_raw() else {
            return;
        };
        let hwnd = handle.hwnd.get();
        OPEN.store(hwnd, Relaxed);
        let Some(place) = store().and_then(|store| store.window_place()) else {
            return;
        };
        let rect = RECT {
            left: place.left,
            top: place.top,
            right: place.right,
            bottom: place.bottom,
        };
        if unsafe { MonitorFromRect(&rect, MONITOR_DEFAULTTONULL) }.is_null() {
            return;
        }
        // Still hidden unless maximised: it's shown once placed.
        let shown = if place.maximised {
            SW_SHOWMAXIMIZED
        } else {
            SW_HIDE
        };
        let placement = WINDOWPLACEMENT {
            showCmd: shown as u32,
            rcNormalPosition: rect,
            ..placement()
        };
        unsafe { SetWindowPlacement(hwnd as _, &placement) };
    }

    /// Saves where the main window is, if it's open: as it closes, and at Quit.
    pub(crate) fn keep() {
        let hwnd = OPEN.swap(0, Relaxed);
        let mut placement = placement();
        if hwnd == 0 || unsafe { GetWindowPlacement(hwnd as _, &mut placement) } == 0 {
            return;
        }
        let r = placement.rcNormalPosition;
        let place = WindowPlace {
            left: r.left,
            top: r.top,
            right: r.right,
            bottom: r.bottom,
            // Minimised from maximised comes back maximised.
            maximised: placement.showCmd == SW_SHOWMAXIMIZED as u32
                || placement.showCmd == SW_SHOWMINIMIZED as u32
                    && placement.flags & WPF_RESTORETOMAXIMIZED != 0,
        };
        if let Some(Err(e)) = store().map(|mut store| store.set_window_place_sync(place)) {
            log::warn!("The window's place wasn't saved: {e}");
        }
    }
}
