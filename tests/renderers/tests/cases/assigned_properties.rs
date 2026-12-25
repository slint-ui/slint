// Copyright © Klarälvdalens Datakonsult AB, a KDAB Group company, info@kdab.com, author Robin Cramer <robin.cramer@kdab.com>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

//! The compiler lowers some properties to elements of their own.
//! They must look the same whether a binding or an assignment sets them.

use super::compile;
use slint_interpreter::{ComponentHandle, Rgba8Pixel, SharedPixelBuffer};

const ASSIGNED_FROM_OUTSIDE: &str = "
    rect := Rectangle { GEOMETRY BINDING CHILD }
    public function assign() { rect.ASSIGNMENT }
";

const ASSIGNED_IN_REPEATED_ELEMENT: &str = "
    if true: Rectangle {
        GEOMETRY BINDING CHILD
        init => { self.ASSIGNMENT }
    }
    public function assign() { }
";

fn render(source: &str, assign: bool) -> SharedPixelBuffer<Rgba8Pixel> {
    let component = compile(source).create().unwrap();
    component.show().unwrap();
    // The change must also repaint what an earlier frame drew.
    component.window().take_snapshot().unwrap();
    if assign {
        component.invoke("assign", &[]).unwrap();
    }
    component.window().take_snapshot().unwrap()
}

/// Checks that assigning `value` to `property` looks like binding it.
/// `initial` holds the bindings that the element has before the assignment.
fn check(components: &str, elements: &str, initial: &str, property: &str, value: &str) {
    let source = |binding: &str, assignment: &str| {
        let fill_in = |template: &str| {
            let template = template
                .replace(
                    "GEOMETRY",
                    "x: 20px; y: 20px; width: 30px; height: 30px; background: orange;",
                )
                .replace("CHILD", "Rectangle { x: 8px; y: -4px; width: 40px; background: red; }")
                .replace("BINDING", binding);
            // Without an assignment,
            // only the bindings may tell the compiler that the property is used.
            if assignment.is_empty() {
                template.replace("rect.ASSIGNMENT", "").replace("self.ASSIGNMENT", "")
            } else {
                template.replace("ASSIGNMENT", assignment)
            }
        };
        let (components, elements) = (fill_in(components), fill_in(elements));
        format!(
            "{components}
            export component TestCase inherits Window {{
                width: 80px;
                height: 80px;
                background: white;
                Rectangle {{ x: 5px; y: 25px; width: 60px; height: 10px; background: blue; }}
                {elements}
            }}"
        )
    };
    let assignment = format!("{property} = {value};");
    let assigned = render(&source(initial, &assignment), true);
    // An element can't bind a property twice.
    let initial_without_property = initial
        .split_inclusive(';')
        .filter(|binding| !binding.trim().starts_with(&format!("{property}:")))
        .collect::<String>();
    let bound =
        render(&source(&format!("{initial_without_property} {property}: {value};"), ""), false);
    let unset = render(&source(initial, ""), false);
    assert!(assigned.as_bytes() == bound.as_bytes(), "{property} in {components} {elements}");
    assert!(
        assigned.as_bytes() != unset.as_bytes(),
        "{property} has no effect in {components} {elements}"
    );
}

fn check_all(cases: &[(&str, &str, &str)]) {
    if !crate::init() {
        return;
    }
    for elements in [ASSIGNED_FROM_OUTSIDE, ASSIGNED_IN_REPEATED_ELEMENT] {
        for (initial, property, value) in cases {
            check("", elements, initial, property, value);
        }
    }
}

/// Children are clipped to the rounded corners and to the inside of the border.
#[test]
fn clip_follows_assigned_border() {
    check_all(&[
        ("clip: true;", "border-radius", "10px"),
        ("clip: true; border-radius: 4px;", "border-top-right-radius", "12px"),
        ("clip: true; border-color: #00ff0080;", "border-width", "6px"),
    ]);
}

/// An assignment creates a missing shadow, and replaces the value of a binding.
#[test]
fn shadows_follow_assigned_properties() {
    check_all(&[
        ("drop-shadow-offset-x: 9px;", "drop-shadow-color", "green"),
        ("drop-shadow-color: black; drop-shadow-offset-x: 9px;", "drop-shadow-color", "green"),
        ("drop-shadow-color: green;", "drop-shadow-offset-x", "9px"),
        ("drop-shadow-color: green;", "drop-shadow-blur", "9px"),
        ("inner-shadow-offset-x: 9px;", "inner-shadow-color", "green"),
        ("inner-shadow-color: green;", "inner-shadow-blur", "9px"),
    ]);
}

/// `transform-scale` applies to each axis that has no scale of its own.
#[test]
fn transform_follows_assigned_scale() {
    check_all(&[
        ("", "transform-scale", "2"),
        ("transform-scale-x: 0.5;", "transform-scale", "2"),
        ("transform-rotation: 45deg;", "transform-scale", "2"),
    ]);
}

/// The element moves above or below a sibling that has no `z`.
#[test]
fn stacking_order_follows_assigned_z() {
    check_all(&[("", "z", "-1"), ("z: 2;", "z", "-1"), ("z: -1;", "z", "2")]);
}

/// These properties are lowered to elements around or inside the root of a component.
#[test]
fn component_instances_follow_assigned_properties() {
    if !crate::init() {
        return;
    }
    let assigned_in_root = (
        "component Box inherits Rectangle {
            BINDING CHILD
            public function assign-root() { self.ASSIGNMENT }
        }",
        "rect := Box { GEOMETRY }
        public function assign() { rect.assign-root(); }",
    );
    let assigned_on_instance = (
        "component Box inherits Rectangle { CHILD }",
        "rect := Box { GEOMETRY BINDING }
        public function assign() { rect.ASSIGNMENT }",
    );
    for (components, elements) in [assigned_in_root, assigned_on_instance] {
        for (initial, property, value) in [
            ("", "opacity", "0.4"),
            ("", "visible", "false"),
            ("", "clip", "true"),
            ("drop-shadow-color: green;", "drop-shadow-offset-x", "9px"),
            ("inner-shadow-color: green;", "inner-shadow-offset-x", "9px"),
        ] {
            check(components, elements, initial, property, value);
        }
    }
}
