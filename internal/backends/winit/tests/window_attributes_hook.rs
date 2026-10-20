// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

//! Window attributes set by the window attributes hook stay in effect
//! as long as the `.slint` file doesn't ask for something else (#11001).

use std::time::Duration;

use slint::winit_031::{WinitWindowAccessor, winit};

slint::slint! {
    #[edition = "1.20"]
    export component App inherits Window {
        in property <bool> frameless;
        no-frame: frameless;
        preferred-width: 100px;
        preferred-height: 100px;
    }
}

async fn wait_until(what: &str, mut condition: impl FnMut() -> bool) {
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    std::future::poll_fn(|cx| {
        if condition() {
            return std::task::Poll::Ready(());
        }
        assert!(std::time::Instant::now() < deadline, "timed out waiting until {what}");
        let waker = cx.waker().clone();
        slint::Timer::single_shot(Duration::from_millis(10), move || waker.wake());
        std::task::Poll::Pending
    })
    .await;
}

/// Returns whether the X11 size hints keep the window at a fixed size, or `None` on other platforms.
fn x11_size_is_fixed(window: &dyn winit::window::Window) -> Option<bool> {
    #[cfg(target_os = "linux")]
    {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        use x11rb::properties::WmSizeHints;
        use x11rb::protocol::xproto::AtomEnum;
        let RawWindowHandle::Xlib(handle) = window.window_handle().unwrap().as_raw() else {
            return None;
        };
        let (connection, _) = x11rb::connect(None).unwrap();
        let hints = WmSizeHints::get(
            &connection,
            u32::try_from(handle.window).unwrap(),
            AtomEnum::WM_NORMAL_HINTS,
        )
        .unwrap()
        .reply()
        .unwrap()
        .unwrap_or_default();
        Some(hints.min_size.is_some() && hints.min_size == hints.max_size)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = window;
        None
    }
}

fn main() {
    slint::BackendSelector::new()
        .backend_name("winit".into())
        .with_winit_window_attributes_hook(|attributes| {
            attributes
                .with_decorations(false)
                .with_resizable(false)
                .with_surface_size(winit::dpi::PhysicalSize::new(300, 200))
        })
        .select()
        .unwrap();

    let app = App::new().unwrap();
    app.show().unwrap();

    let app_weak = app.as_weak();
    slint::spawn_local(async move {
        let app = app_weak.unwrap();
        let winit_window = app.window().winit_window().await.unwrap();
        // Let Slint apply the window properties.
        wait_until("the window has a size", || app.window().size().width > 0).await;
        assert!(!winit_window.is_decorated(), "decorations were turned back on");
        assert!(!winit_window.is_resizable(), "the window was made resizable");
        assert_eq!(app.window().size(), slint::PhysicalSize::new(300, 200));

        // A change from `.slint` still reaches the window.
        app.set_frameless(true);
        // The second poll runs after a timer, so after the one that applies the window properties.
        let mut polls = 0;
        wait_until("the timers ran", || {
            polls += 1;
            polls > 1
        })
        .await;
        assert!(!winit_window.is_decorated(), "'no-frame: true' turned the decorations on");
        app.set_frameless(false);
        wait_until("a change of 'no-frame' turns the decorations on", || {
            winit_window.is_decorated()
        })
        .await;
        assert_ne!(x11_size_is_fixed(&*winit_window), Some(false), "the size hints were cleared");
        drop(winit_window);

        // Wayland, and X11 with `SLINT_DESTROY_WINDOW_ON_HIDE`, create a new window when shown again.
        app.hide().unwrap();
        app.show().unwrap();
        let winit_window = app.window().winit_window().await.unwrap();
        assert!(winit_window.is_decorated(), "the shown window lost the decorations");
        assert!(!winit_window.is_resizable(), "the shown window was made resizable");
        drop(winit_window);
        slint::quit_event_loop().unwrap();
    })
    .unwrap();

    slint::run_event_loop_until_quit().unwrap();
}
