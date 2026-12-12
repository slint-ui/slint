// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

//! Leaving and re-entering fullscreen in one go keeps the window fullscreen (#11267).
//! The bug shows only on Wayland and macOS,
//! where winit reports the new fullscreen state once the windowing system applied it.

use std::cell::Cell;
use std::time::{Duration, Instant};

use slint::winit_031::WinitWindowAccessor;

slint::slint! {
    #[edition = "1.20"]
    export component App inherits Window {
        preferred-width: 100px;
        preferred-height: 100px;
    }
}

fn main() {
    slint::BackendSelector::new().backend_name("winit".into()).select().unwrap();

    let app = App::new().unwrap();
    app.show().unwrap();

    let app_weak = app.as_weak();
    let toggled_at = Cell::new(None::<Instant>);
    let started = Instant::now();
    let timer = slint::Timer::default();
    timer.start(slint::TimerMode::Repeated, Duration::from_millis(20), move || {
        let app = app_weak.unwrap();
        let window = app.window();
        assert!(started.elapsed() < Duration::from_secs(20), "the test timed out");
        let Some(winit_fullscreen) = window.with_winit_window(|w| w.fullscreen().is_some()) else {
            return;
        };
        match toggled_at.get() {
            None if !window.is_fullscreen() => window.set_fullscreen(true),
            None if winit_fullscreen => {
                window.set_fullscreen(false);
                window.set_fullscreen(true);
                toggled_at.set(Some(Instant::now()));
            }
            None => {}
            // Long enough for the fullscreen animations on macOS.
            Some(toggled_at) if toggled_at.elapsed() > Duration::from_secs(3) => {
                assert!(winit_fullscreen, "the window left fullscreen");
                assert!(window.is_fullscreen());
                slint::quit_event_loop().unwrap();
            }
            Some(_) => {}
        }
    });

    slint::run_event_loop_until_quit().unwrap();
}
