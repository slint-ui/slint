// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

use super::compile;
use slint_interpreter::ComponentHandle;

/// An SVG magnified after it was drawn is rasterized again, like one magnified from the start (#10903).
#[test]
fn svg_rasterized_again_when_magnified() {
    if !crate::init() {
        return;
    }
    let source = r#"
        export component TestCase inherits Window {
            width: 64px;
            height: 64px;
            background: white;
            in property <image> svg;
            in property <float> scale: 1;
            Image {
                x: 0px;
                y: 0px;
                width: 16px;
                height: 8px;
                source: root.svg;
                transform-scale-x: root.scale;
                transform-scale-y: 2 * root.scale;
                transform-origin: { x: 0px, y: 0px };
            }
        }
    "#;
    let definition = compile(source);
    let svg = slint_interpreter::Image::load_from_path(
        &std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../logo/slint-logo-small-light.svg"),
    )
    .unwrap();

    let magnified_from_start = definition.create().unwrap();
    magnified_from_start.set_property("svg", slint_interpreter::Value::Image(svg.clone())).unwrap();
    magnified_from_start.set_property("scale", 4.0.into()).unwrap();
    magnified_from_start.show().unwrap();
    let expected = magnified_from_start.window().take_snapshot().unwrap();

    let magnified_later = definition.create().unwrap();
    magnified_later.set_property("svg", slint_interpreter::Value::Image(svg)).unwrap();
    magnified_later.show().unwrap();
    magnified_later.window().take_snapshot().unwrap();
    magnified_later.set_property("scale", 4.0.into()).unwrap();
    let actual = magnified_later.window().take_snapshot().unwrap();

    assert!(actual.as_bytes() == expected.as_bytes(), "the magnified SVG wasn't rasterized again");
}
