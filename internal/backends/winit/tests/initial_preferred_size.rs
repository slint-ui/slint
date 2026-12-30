// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

// A window created with a high scale factor before it's shown keeps its preferred size,
// without waiting for the first resize event (#15837).
#[cfg(target_os = "linux")]
fn main() {
    use slint::ComponentHandle;
    use slint::winit_031::WinitWindowAccessor;

    slint::slint! {
        #[edition = "1.20"]
        export component App inherits Window {
            preferred-width: 480px;
            preferred-height: 320px;
        }
    }

    unsafe { std::env::set_var("WINIT_X11_SCALE_FACTOR", "2") };
    let mut event_loop = slint::winit_031::winit::event_loop::EventLoop::builder();
    slint::winit_031::winit::platform::x11::EventLoopBuilderExtX11::with_x11(&mut event_loop);
    let backend = i_slint_backend_winit::Backend::builder()
        .with_event_loop_builder(event_loop)
        .with_renderer_name("software")
        .build()
        .unwrap();
    slint::platform::set_platform(Box::new(backend)).unwrap();

    slint::spawn_local(async move {
        let app = App::new().unwrap();
        let native = app.window().winit_window().await.unwrap();
        assert_eq!(app.window().scale_factor(), 2.);
        let expected = slint::PhysicalSize::new(960, 640);
        assert_eq!(app.window().size(), expected);
        app.show().unwrap();
        assert_eq!(app.window().size(), expected);
        assert_eq!(native.surface_size(), (960, 640).into());
        app.hide().unwrap();
        slint::quit_event_loop().unwrap();
    })
    .unwrap();
    slint::run_event_loop_until_quit().unwrap();
}

#[cfg(not(target_os = "linux"))]
fn main() {}
