// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

//! A translucent path must be blended once per pixel in a partial repaint,
//! even where the dirty rectangles overlap.

mod common;

use slint::ComponentHandle;
use slint::platform::software_renderer::{PremultipliedRgbaColor, RepaintBufferType};

slint::slint! {
    #[edition = "1.20"]
    export component Scene inherits Window {
        background: black;
        in property <bool> change;
        Path {
            x: 0px; y: 0px; width: 80px; height: 60px;
            viewbox-width: 80; viewbox-height: 60;
            fill: #ff000080;
            commands: "M0 0 H80 V60 H0 Z";
        }
        Rectangle {
            x: 0px; y: 0px; width: 50px; height: 40px;
            background: root.change ? #00ff0080 : #00ff0040;
        }
        Rectangle {
            x: 30px; y: 20px; width: 50px; height: 40px;
            background: root.change ? #0000ff80 : #0000ff40;
        }
    }
}

#[test]
fn partial_repaint_matches_full_repaint() {
    let window = common::setup(80, 60);
    let scene = Scene::new().unwrap();
    scene.show().unwrap();
    let mut buffer = vec![PremultipliedRgbaColor::default(); 80 * 60];
    let mut draw = |kind| {
        window.request_redraw();
        window.draw_if_needed(|renderer| {
            renderer.set_repaint_buffer_type(kind);
            renderer.render(&mut buffer, 80);
        });
        buffer.iter().map(|p| (p.red, p.green, p.blue, p.alpha)).collect::<Vec<_>>()
    };
    draw(RepaintBufferType::ReusedBuffer);
    draw(RepaintBufferType::ReusedBuffer);
    scene.set_change(true);
    let partial = draw(RepaintBufferType::ReusedBuffer);
    let full = draw(RepaintBufferType::NewBuffer);
    assert_eq!(partial[30 * 80 + 40], full[30 * 80 + 40]);
    assert!(partial == full);
}
