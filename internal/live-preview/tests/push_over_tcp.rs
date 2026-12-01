// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

//! With `SLINT_LIVE_PREVIEW_LISTEN`, an app shows the designs that a host compiles and
//! pushes over TCP, instead of reloading its files. The app keeps running: what it set from
//! native code survives the reload.

#![cfg(all(feature = "live-component", feature = "push"))]

#[path = "live_reload/harness.rs"]
mod harness;

use i_slint_compiler::llr::serialize;
use i_slint_compiler::source_path::SourcePath;
use i_slint_live_preview::live_component::Value;
use i_slint_live_preview::push::{HostSession, Outcome};
use std::net::TcpStream;
use std::path::Path;
use std::time::Duration;

fn app(value: i32) -> String {
    format!(
        r#"
        export component App inherits Window {{
            in property <int> counter;
            out property <int> value: {value} + counter;
        }}"#
    )
}

/// Compiles `file` like a host does, serialized for the app.
fn compile(file: &Path) -> (String, Vec<u8>, Vec<Vec<u8>>) {
    let path = SourcePath::new(file);
    let source = std::fs::read_to_string(file).unwrap();
    let config = i_slint_compiler::CompilerConfiguration::new(
        i_slint_compiler::generator::OutputFormat::Interpreter,
    );
    let (diagnostics, compiled) =
        i_slint_compiler::poll_ready(serialize::compile(&path, source, config));
    let (unit, resources) = compiled.unwrap_or_else(|| {
        let messages = diagnostics.iter().map(|d| d.to_string()).collect::<Vec<_>>();
        panic!("{}", messages.join("\n"))
    });
    let component = unit.public_components.iter().next().unwrap().name.to_string();
    let resources = resources.iter().map(|r| serialize::resource_to_bytes(r).unwrap()).collect();
    (component, serialize::to_bytes(&unit).unwrap(), resources)
}

#[test]
fn the_app_shows_what_the_host_pushes() {
    let dir = harness::TestDir::new("push");
    let file = dir.write("app.slint", &app(1));

    // A port that is free now, for the app to listen on
    let address = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
    // SAFETY: the test binary sets it before it starts any other thread
    unsafe { std::env::set_var("SLINT_LIVE_PREVIEW_LISTEN", address.to_string()) };

    let component = harness::start(&file);
    component.borrow().set_property("counter", Value::Number(10.));
    assert_eq!(component.borrow().get_property("value"), Value::Number(11.));

    // The host compiles a newer design than the file the app started with
    let pushed = dir.write("pushed.slint", &app(100));
    let design = compile(&pushed);
    let host = std::thread::spawn(move || {
        let stream = TcpStream::connect(address).unwrap();
        stream.set_read_timeout(Some(Duration::from_millis(100))).unwrap();
        let mut session = HostSession::connect(stream, &mut |line| println!("{line}")).unwrap();
        let (component, unit, resources) = &design;
        let first = session.show(component, unit, resources, &mut |_| {}).unwrap();
        let again = session.show(component, unit, resources, &mut |_| {}).unwrap();
        (first, again)
    });

    component.borrow_mut().set_post_reload_hook(|_| {
        i_slint_core::api::quit_event_loop().unwrap();
    });
    harness::watchdog();
    slint_interpreter::run_event_loop().unwrap();

    assert_eq!(
        component.borrow().get_property("value"),
        Value::Number(110.),
        "the app should show the pushed design, with the counter it set before"
    );
    let (first, again) = host.join().unwrap();
    assert!(matches!(first, Outcome::Loaded { .. }), "{first:?}");
    assert!(matches!(again, Outcome::Unchanged), "{again:?}");
}
