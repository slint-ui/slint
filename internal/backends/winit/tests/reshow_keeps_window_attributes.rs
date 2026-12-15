// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

//! A window that is recreated after hide() and show(), as on Wayland, keeps its size constraints
//! and the attributes set by the window attributes hook.

#[cfg(target_os = "linux")]
fn main() {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use slint::ComponentHandle;
    use slint::winit_031::WinitWindowAccessor;
    use slint::winit_031::winit::dpi::PhysicalSize;
    use x11rb::properties::WmSizeHints;

    slint::slint! {
        #[edition = "1.20"]
        export component App inherits Window {
            width: 260px;
            height: 220px;
        }
    }

    // Recreate the native window on X11, as the backend does on Wayland.
    unsafe { std::env::set_var("SLINT_DESTROY_WINDOW_ON_HIDE", "1") };
    let mut event_loop = slint::winit_031::winit::event_loop::EventLoop::builder();
    slint::winit_031::winit::platform::x11::EventLoopBuilderExtX11::with_x11(&mut event_loop);
    let backend = i_slint_backend_winit::Backend::builder()
        .with_event_loop_builder(event_loop)
        .with_renderer_name("software")
        .with_window_attributes_hook(|attributes| {
            attributes.with_surface_resize_increments(PhysicalSize::new(2, 2))
        })
        .build()
        .unwrap();
    slint::platform::set_platform(Box::new(backend)).unwrap();

    slint::spawn_local(async move {
        let (connection, _) = x11rb::connect(None).unwrap();
        let app = App::new().unwrap();
        let check_window = |native: &dyn slint::winit_031::winit::window::Window| {
            let RawWindowHandle::Xlib(handle) = native.window_handle().unwrap().as_raw() else {
                panic!("expected an X11 window");
            };
            let window = u32::try_from(handle.window).unwrap();
            let hints = WmSizeHints::get_normal_hints(&connection, window)
                .unwrap()
                .reply()
                .unwrap()
                .expect("the native window has no WM_NORMAL_HINTS");
            let scale_factor = app.window().scale_factor();
            let size = ((260. * scale_factor).round() as i32, (220. * scale_factor).round() as i32);
            assert!(!native.is_resizable(), "the fixed-size window is resizable");
            assert_eq!(hints.min_size, Some(size), "the native window has no correct minimum size");
            assert_eq!(hints.max_size, Some(size), "the native window has no correct maximum size");
            assert_eq!(
                native.surface_resize_increments(),
                Some(PhysicalSize::new(2, 2)),
                "the native window lost the attributes set by the hook"
            );
        };

        app.show().unwrap();
        let native = app.window().winit_window().await.unwrap();
        check_window(&*native);
        let initial_id = native.id();
        drop(native);

        app.hide().unwrap();
        app.show().unwrap();
        let native = app.window().winit_window().await.unwrap();
        assert_ne!(native.id(), initial_id, "the native window was not recreated");
        check_window(&*native);
        drop(native);

        app.hide().unwrap();
        slint::quit_event_loop().unwrap();
    })
    .unwrap();
    slint::run_event_loop_until_quit().unwrap();
}

#[cfg(not(target_os = "linux"))]
fn main() {}
