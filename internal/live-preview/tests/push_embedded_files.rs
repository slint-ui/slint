// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

//! A design pushed over TCP brings the files it embeds, its images and imported fonts,
//! since the app can't read them from the host.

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

/// The design the app starts with: neither the image nor the font.
const STARTED: &str = r#"
export component App inherits Window {
    out property <int> image-width: 0;
    out property <length> font-width: 0;
    out property <length> fallback-width: 0;
}"#;

/// The design the host pushes. Plaster is a very wide font, which the system doesn't have.
const PUSHED: &str = r#"
import "plaster.ttf";
export component App inherits Window {
    out property <int> image-width: image.source.width;
    out property <length> font-width: plaster.preferred-width;
    out property <length> fallback-width: fallback.preferred-width;
    image := Image { source: @image-url("dot.svg"); }
    plaster := Text { text: "Embedded"; font-family: "Plaster"; }
    fallback := Text { text: "Embedded"; }
}"#;

/// Compiles `file` like a host does, with its files embedded, serialized for the app.
fn compile(file: &Path) -> (String, Vec<u8>, Vec<Vec<u8>>) {
    let path = SourcePath::new(file);
    let source = std::fs::read_to_string(file).unwrap();
    let mut config = i_slint_compiler::CompilerConfiguration::new(
        i_slint_compiler::generator::OutputFormat::Interpreter,
    );
    config.embed_resources = i_slint_compiler::EmbedResourcesKind::EmbedAllResources;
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
fn a_pushed_design_brings_its_images_and_fonts() {
    let dir = harness::TestDir::new("push-files");
    let file = dir.write("app.slint", STARTED);

    let address = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
    // SAFETY: the test binary sets it before it starts any other thread
    unsafe { std::env::set_var("SLINT_LIVE_PREVIEW_LISTEN", address.to_string()) };

    let component = harness::start(&file);

    // The host's files, in a folder of their own that the app never reads
    let host = harness::TestDir::new("push-files-host");
    host.write(
        "dot.svg",
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="7" height="3"><rect width="7" height="3"/></svg>"#,
    );
    std::fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../examples/slide_puzzle/plaster-font/Plaster-Regular.ttf"),
        host.path().join("plaster.ttf"),
    )
    .unwrap();
    let design = compile(&host.write("pushed.slint", PUSHED));
    drop(host);

    let pusher = std::thread::spawn(move || {
        let stream = TcpStream::connect(address).unwrap();
        stream.set_read_timeout(Some(Duration::from_millis(100))).unwrap();
        let mut session = HostSession::connect(stream, &mut |line| println!("{line}")).unwrap();
        let (component, unit, resources) = &design;
        session.show(component, unit, resources, &mut |_| {}).unwrap()
    });

    component.borrow_mut().set_post_reload_hook(|_| {
        i_slint_core::api::quit_event_loop().unwrap();
    });
    harness::watchdog();
    slint_interpreter::run_event_loop().unwrap();

    let outcome = pusher.join().unwrap();
    assert!(matches!(outcome, Outcome::Loaded { .. }), "{outcome:?}");
    let component = component.borrow();
    assert_eq!(component.get_property("image-width"), Value::Number(7.), "the image shows");
    let (Value::Number(font), Value::Number(fallback)) =
        (component.get_property("font-width"), component.get_property("fallback-width"))
    else {
        panic!("the widths are lengths")
    };
    assert!(font > fallback * 1.2, "the text is in the pushed font: {font} vs. {fallback}");
}
