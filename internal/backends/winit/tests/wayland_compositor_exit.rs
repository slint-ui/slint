// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

//! After the Wayland compositor exits, the event loop returns an error,
//! and running it again returns the same error instead of losing the event loop (#15782).

// cspell:ignore pixman

#[cfg(not(target_os = "linux"))]
fn main() {}

#[cfg(target_os = "linux")]
fn main() {
    use std::process::Command;
    use std::time::Duration;

    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_secs(60));
        eprintln!("The event loop didn't return within a minute");
        std::process::exit(1);
    });

    let runtime_dir = tempfile::Builder::new().prefix("slint-wayland-").tempdir().unwrap();
    let socket = "wayland-test";
    unsafe {
        std::env::set_var("XDG_RUNTIME_DIR", runtime_dir.path());
        std::env::set_var("WAYLAND_DISPLAY", socket);
        std::env::remove_var("WAYLAND_SOCKET");
        std::env::remove_var("DISPLAY");
    }
    let mut compositor = match Command::new("weston")
        .args(["--backend=headless-backend.so", "--use-pixman", "--no-config"])
        .arg(format!("--socket={socket}"))
        .spawn()
    {
        Ok(compositor) => compositor,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            eprintln!("skipped: Weston isn't installed");
            return;
        }
        Err(err) => panic!("can't start Weston: {err}"),
    };
    while !runtime_dir.path().join(socket).exists() {
        assert!(compositor.try_wait().unwrap().is_none(), "Weston exited before it was ready");
        std::thread::sleep(Duration::from_millis(50));
    }

    slint::BackendSelector::new().backend_name("winit".into()).select().unwrap();
    slint::Timer::single_shot(Duration::ZERO, move || {
        compositor.kill().unwrap();
        compositor.wait().unwrap();
    });

    let first = slint::run_event_loop_until_quit().unwrap_err().to_string();
    let second = slint::run_event_loop_until_quit().unwrap_err().to_string();
    assert_eq!(first, second);
}
