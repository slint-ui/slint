// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

use super::compile;
use slint_interpreter::{Brush, Color, ComponentHandle, Value};

fn brush(a: u8, r: u8, g: u8, b: u8) -> Value {
    Brush::from(Color::from_argb_u8(a, r, g, b)).into()
}

/// A shadow follows the fill, border color, and border width of the Rectangle that casts it.
#[test]
fn shadow_tracks_source_paint() {
    if !crate::init() {
        return;
    }
    let component = compile(
        r#"
        export component TestCase inherits Window {
            width: 130px;
            height: 70px;
            background: white;
            in-out property<brush> fill: transparent;
            in-out property<brush> stroke: black;
            in-out property<length> border-size: 4px;
            Rectangle {
                x: 10px;
                y: 10px;
                width: 40px;
                height: 40px;
                background: root.fill;
                border-color: root.stroke;
                border-width: root.border-size;
                drop-shadow-color: red;
                drop-shadow-offset-x: 60px;
            }
        }
        "#,
    )
    .create()
    .unwrap();
    component.show().unwrap();
    let sample = |x: usize| {
        let image = component.window().take_snapshot().unwrap();
        let pixel = image.as_slice()[30 * image.width() as usize + x];
        (pixel.r, pixel.g, pixel.b)
    };
    assert_eq!(sample(90), (255, 255, 255));
    assert_eq!(sample(72), (255, 0, 0));
    component.set_property("fill", brush(128, 0, 128, 0)).unwrap();
    let (r, g, b) = sample(90);
    assert_eq!(r, 255);
    assert!((126..=128).contains(&g) && (126..=128).contains(&b));
    component.set_property("fill", brush(255, 0, 128, 0)).unwrap();
    assert_eq!(sample(90), (255, 0, 0));
    component.set_property("fill", Brush::default().into()).unwrap();
    component.set_property("stroke", Brush::default().into()).unwrap();
    assert_eq!(sample(72), (255, 255, 255));
    component.set_property("stroke", brush(255, 0, 0, 0)).unwrap();
    component.set_property("border-size", 0.into()).unwrap();
    assert_eq!(sample(72), (255, 255, 255));
    component.set_property("border-size", 4.into()).unwrap();
    assert_eq!(sample(72), (255, 0, 0));
}

/// A shadow has the shape of its Rectangle, also when no binding sets the properties of that shape.
#[test]
fn shadow_tracks_assigned_properties() {
    if !crate::init() {
        return;
    }
    for (elements, assignments) in [
        ("rect := Box { background: red; }", "rect.border-radius = 16px;"),
        (
            "rect := Box { background: red; border-top-left-radius: 4px; }",
            "rect.border-radius = 16px;",
        ),
        (
            "rect := Box { background: red; }",
            "rect.border-radius = 16px; rect.border-top-left-radius = 4px;",
        ),
        (
            "rect := Box { background: red; } Box { x: 200px; border-top-left-radius: 4px; }",
            "rect.border-radius = 16px;",
        ),
        ("rect := Box { border-radius: 16px; }", "rect.background = red;"),
        (
            "rect := Box { border-radius: 16px; }",
            "rect.border-color = red; rect.border-width = 6px;",
        ),
    ] {
        let component = compile(&format!(
            r#"
            component Box inherits Rectangle {{
                x: 5px;
                y: 5px;
                width: 40px;
                height: 40px;
                drop-shadow-color: red;
                drop-shadow-offset-x: 50px;
            }}
            export component TestCase inherits Window {{
                width: 100px;
                height: 50px;
                background: white;
                {elements}
                public function assign() {{ {assignments} }}
            }}
            "#
        ))
        .create()
        .unwrap();
        component.show().unwrap();
        component.window().take_snapshot().unwrap();
        component.invoke("assign", &[]).unwrap();
        let image = component.window().take_snapshot().unwrap();
        let pixel = |x: usize, y: usize| image.as_slice()[y * image.width() as usize + x];
        for (x, y) in (0..50).flat_map(|x| (0..50).map(move |y| (x, y))) {
            let (rect, shadow) = (pixel(x, y), pixel(x + 50, y));
            // Skia anti-aliases the two shapes slightly differently.
            assert!(
                rect.g.abs_diff(shadow.g) <= 10,
                "{elements} {assignments} at {x},{y}: {rect:?} vs {shadow:?}"
            );
        }
        let red = slint_interpreter::Rgba8Pixel::new(255, 0, 0, 255);
        assert_eq!(pixel(25, 6), red, "{elements} {assignments}");
        assert_ne!(pixel(44, 44), red, "{elements} {assignments}");
    }
}

/// Corner radii that paint the same shape cast the same shadow, at any spread.
#[test]
fn shadow_spread_preserves_adjusted_corner_radii() {
    if !crate::init() {
        return;
    }
    let component = compile(
        r#"
        export component TestCase inherits Window {
            width: 160px;
            height: 90px;
            background: white;
            in-out property<length> radius: 1px;
            in-out property<length> spread: 2px;
            in-out property<color> stroke: #0000ff80;
            in-out property<brush> fill: #00800080;
            Rectangle {
                x: 10px;
                y: 15px;
                width: 50px;
                height: 50px;
                background: root.fill;
                border-width: 20px;
                border-color: root.stroke;
                border-top-left-radius: root.radius;
                border-bottom-right-radius: root.radius;
                drop-shadow-color: red;
                drop-shadow-offset-x: 75px;
                drop-shadow-spread: root.spread;
            }
        }
        "#,
    )
    .create()
    .unwrap();
    component.show().unwrap();
    for (fill_alpha, alpha) in [(128, 128), (128, 255), (255, 128), (255, 255)] {
        component.set_property("fill", brush(fill_alpha, 0, 128, 0)).unwrap();
        component.set_property("stroke", brush(alpha, 0, 0, 255)).unwrap();
        for spread in [-2., 0., 2.] {
            component.set_property("spread", spread.into()).unwrap();
            component.set_property("radius", 1.into()).unwrap();
            let small_radius = component.window().take_snapshot().unwrap();
            // Both radii produce the same painted corners: the border renderer raises
            // positive radii below half the border width to 10.01px.
            component.set_property("radius", 10.01.into()).unwrap();
            let adjusted_radius = component.window().take_snapshot().unwrap();
            let differences = small_radius
                .as_bytes()
                .iter()
                .zip(adjusted_radius.as_bytes())
                .filter(|(a, b)| a != b)
                .count();
            assert_eq!(
                differences, 0,
                "equal painted shapes must cast equal shadows at spread {spread}"
            );
        }
    }
}
