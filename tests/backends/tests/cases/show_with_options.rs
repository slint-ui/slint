// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

//! `Window::show_with_options` with a parent window.

use i_slint_backend_winit::WinitWindowAccessor;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use slint::{ComponentHandle, WindowOptions};

slint::slint! {
    #[edition = "1.20"]
    export component App inherits Window {
        width: 100px;
        height: 100px;
    }
}

/// The native window and its owner, on Windows, where the backend sets the owner window.
#[cfg(target_os = "windows")]
fn native_window_and_parent(handle: RawWindowHandle) -> Option<(usize, Option<usize>)> {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{GW_OWNER, GetWindow};
    let RawWindowHandle::Win32(handle) = handle else { return None };
    let hwnd = HWND(handle.hwnd.get() as _);
    let owner = unsafe { GetWindow(hwnd, GW_OWNER) }.ok();
    Some((hwnd.0 as usize, owner.map(|owner| owner.0 as usize)))
}

/// The native window and its parent, on macOS, where winit adds the window as a child window.
#[cfg(target_os = "macos")]
fn native_window_and_parent(handle: RawWindowHandle) -> Option<(usize, Option<usize>)> {
    use objc2::rc::Retained;
    use objc2_app_kit::NSView;
    let RawWindowHandle::AppKit(handle) = handle else { return None };
    let view = unsafe { handle.ns_view.cast::<NSView>().as_ref() };
    let window = view.window()?;
    let parent = window.parentWindow();
    Some((
        Retained::as_ptr(&window) as usize,
        parent.map(|parent| Retained::as_ptr(&parent) as usize),
    ))
}

/// Other platforms can't report the parent of a window.
#[cfg(not(any(target_os = "windows", target_os = "macos")))]
fn native_window_and_parent(_handle: RawWindowHandle) -> Option<(usize, Option<usize>)> {
    None
}

/// The native handle of a winit window; other backends have none.
async fn native_handle(window: &slint::Window) -> Option<RawWindowHandle> {
    let window = window.winit_window().await.ok()?;
    Some(window.window_handle().ok()?.as_raw())
}

async fn native_parent_check(child: &slint::Window, parent: &slint::Window) {
    let (Some(child), Some(parent)) = (native_handle(child).await, native_handle(parent).await)
    else {
        return;
    };
    if let (Some((parent_window, _)), Some((_, child_parent))) =
        (native_window_and_parent(parent), native_window_and_parent(child))
    {
        assert_eq!(child_parent, Some(parent_window), "the native window has no parent");
    }
}

async fn native_no_parent_check(window: &slint::Window) {
    if let Some((_, parent)) = native_handle(window).await.and_then(native_window_and_parent) {
        assert_eq!(parent, None, "the native window kept its parent");
    }
}

#[satchel::test]
fn show_with_a_parent() {
    slint::spawn_local(async move {
        let parent = App::new().unwrap();
        parent.show().unwrap();

        let child = App::new().unwrap();
        child
            .window()
            .show_with_options(WindowOptions::default().with_parent(parent.window()))
            .unwrap();
        assert!(child.window().is_visible());
        native_parent_check(child.window(), parent.window()).await;

        parent.hide().unwrap();
        assert!(!child.window().is_visible());

        parent.show().unwrap();
        child.show().unwrap();
        native_no_parent_check(child.window()).await;
        parent.hide().unwrap();
        assert!(child.window().is_visible());

        child.hide().unwrap();
        slint::quit_event_loop().unwrap();
    })
    .unwrap();
    slint::run_event_loop_until_quit().unwrap();
}

/// Whether the native window is resizable; `None` for backends without winit windows.
async fn native_resizable(window: &slint::Window) -> Option<bool> {
    Some(window.winit_window().await.ok()?.is_resizable())
}

#[satchel::test]
fn show_again_keeps_the_window_properties() {
    slint::spawn_local(async move {
        let parent = App::new().unwrap();
        parent.show().unwrap();

        // The window has a fixed size, so it isn't resizable.
        let child = App::new().unwrap();
        child
            .window()
            .show_with_options(WindowOptions::default().with_parent(parent.window()))
            .unwrap();
        if let Some(resizable) = native_resizable(child.window()).await {
            assert!(!resizable, "shown with a parent");
        }

        // Without a parent, the window is created again.
        child.hide().unwrap();
        child.show().unwrap();
        if let Some(resizable) = native_resizable(child.window()).await {
            assert!(!resizable, "shown again without a parent");
        }

        child.hide().unwrap();
        parent.hide().unwrap();
        slint::quit_event_loop().unwrap();
    })
    .unwrap();
    slint::run_event_loop_until_quit().unwrap();
}
