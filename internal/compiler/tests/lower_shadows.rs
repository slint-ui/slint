// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

use core::assert_matches;
use i_slint_compiler::diagnostics::BuildDiagnostics;
use i_slint_compiler::expression_tree::Expression;
use i_slint_compiler::generator::OutputFormat;
use i_slint_compiler::object_tree::{ElementRc, recurse_elem};
use i_slint_compiler::parser::parse;
use i_slint_compiler::{CompilerConfiguration, compile_syntax_node};
use smol_str::ToSmolStr;
use std::rc::Rc;

fn compile_with_diagnostics(source: &str) -> (ElementRc, BuildDiagnostics) {
    let mut diagnostics = BuildDiagnostics::default();
    let syntax_node = parse(source.into(), None, None, &mut diagnostics);
    let compiler_config = CompilerConfiguration::new(OutputFormat::Interpreter);
    let (doc, diagnostics, _) = i_slint_compiler::poll_ready(compile_syntax_node(
        syntax_node,
        diagnostics,
        compiler_config,
    ));
    assert!(!diagnostics.has_errors(), "{:?}", diagnostics.to_string_vec());
    (doc.last_exported_component().unwrap().root_element.clone(), diagnostics)
}

fn compile(source: &str) -> ElementRc {
    compile_with_diagnostics(source).0
}

fn find_by_base_type(root: &ElementRc, base_type: &str) -> ElementRc {
    let mut result = None;
    recurse_elem(root, &(), &mut |element, _| {
        if element.borrow().base_type.to_smolstr() == base_type {
            result = Some(element.clone());
        }
    });
    result.unwrap_or_else(|| panic!("{base_type} element should be generated"))
}

#[test]
fn box_shadow_keeps_per_corner_border_radius_bindings() {
    let root = compile(
        r#"
export component TestCase inherits Window {
    in-out property <length> top-left-radius: 12px;
    in-out property <length> top-right-radius: 24px;
    in-out property <length> bottom-right-radius: 36px;
    in-out property <length> bottom-left-radius: 48px;
    width: 160px;
    height: 120px;

    Rectangle {
        width: 100px;
        height: 80px;
        border-radius: 0px;
        border-top-left-radius: root.top-left-radius;
        border-top-right-radius: root.top-right-radius;
        border-bottom-right-radius: root.bottom-right-radius;
        border-bottom-left-radius: root.bottom-left-radius;
        drop-shadow-blur: 8px;
        drop-shadow-color: red;
    }
}
"#,
    );

    let box_shadow = find_by_base_type(&root, "BoxShadow");

    for property_name in [
        "border-top-left-radius",
        "border-top-right-radius",
        "border-bottom-right-radius",
        "border-bottom-left-radius",
    ] {
        assert!(
            box_shadow.borrow().binding(property_name).is_some(),
            "{property_name} binding missing"
        );
        let box_shadow_ref = box_shadow.borrow();
        let binding = box_shadow_ref.binding(property_name).unwrap();
        assert_matches!(
            binding.expression.ignore_debug_hooks(),
            Expression::PropertyReference(_),
            "{property_name} should reference the source rectangle"
        );
    }
}

#[test]
fn box_shadow_expands_uniform_border_radius_to_corner_bindings() {
    let root = compile(
        r#"
export component TestCase inherits Window {
    in-out property <length> radius: 24px;
    width: 160px;
    height: 120px;

    Rectangle {
        width: 100px;
        height: 80px;
        border-radius: root.radius;
        drop-shadow-blur: 8px;
        drop-shadow-color: red;
    }
}
"#,
    );

    let box_shadow = find_by_base_type(&root, "BoxShadow");

    for property_name in [
        "border-top-left-radius",
        "border-top-right-radius",
        "border-bottom-right-radius",
        "border-bottom-left-radius",
    ] {
        assert!(
            box_shadow.borrow().binding(property_name).is_some(),
            "{property_name} binding missing"
        );
        let box_shadow_ref = box_shadow.borrow();
        let binding = box_shadow_ref.binding(property_name).unwrap();
        assert_matches!(
            binding.expression.ignore_debug_hooks(),
            Expression::PropertyReference(_),
            "{property_name} should reference the source rectangle"
        );
    }
}

// Issue #13301
#[test]
fn box_shadow_is_inside_the_transform_element() {
    let root = compile(
        r#"
export component TestCase inherits Window {
    width: 160px;
    height: 120px;

    Rectangle {
        width: 100px;
        height: 80px;
        background: red;
        drop-shadow-blur: 8px;
        drop-shadow-color: black;
        transform-rotation: 45deg;
    }
}
"#,
    );

    let transform = find_by_base_type(&root, "Transform");
    let child_types = transform
        .borrow()
        .children
        .iter()
        .map(|c| c.borrow().base_type.to_smolstr())
        .collect::<Vec<_>>();
    assert_eq!(child_types, ["BoxShadow", "Rectangle"]);
}

#[test]
fn box_shadow_tracks_a_background_set_from_a_state() {
    let root = compile(
        r#"
export component TestCase inherits Window {
    in-out property <bool> active;
    width: 160px;
    height: 120px;

    Rectangle {
        width: 100px;
        height: 80px;
        drop-shadow-blur: 8px;
        drop-shadow-color: red;
        states [
            on when root.active: { background: green; }
        ]
    }
}
"#,
    );

    let box_shadow = find_by_base_type(&root, "BoxShadow");
    let box_shadow = box_shadow.borrow();
    assert!(box_shadow.is_binding_set("background", false));
}

#[test]
fn box_shadow_omits_the_paint_the_rectangle_never_sets() {
    let root = compile(
        r#"
export component TestCase inherits Window {
    width: 160px;
    height: 120px;

    Rectangle {
        width: 100px;
        height: 80px;
        background: green;
        drop-shadow-blur: 8px;
        drop-shadow-color: red;
    }
}
"#,
    );

    let box_shadow = find_by_base_type(&root, "BoxShadow");
    let box_shadow = box_shadow.borrow();
    assert!(box_shadow.is_binding_set("background", false));
    assert!(!box_shadow.is_binding_set("border-color", false));
    assert!(!box_shadow.is_binding_set("border-width", false));
}

#[test]
fn box_shadow_tracks_a_background_set_through_the_color_alias() {
    let root = compile(
        r#"
export component TestCase inherits Window {
    width: 160px;
    height: 120px;

    Rectangle {
        width: 100px;
        height: 80px;
        color: green;
        drop-shadow-blur: 8px;
        drop-shadow-color: red;
    }
}
"#,
    );

    let box_shadow = find_by_base_type(&root, "BoxShadow");
    let box_shadow = box_shadow.borrow();
    assert!(box_shadow.is_binding_set("background", false));
}

/// The shadow follows a paint that no binding sets, and still omits the paint that's never set.
#[test]
fn box_shadow_tracks_an_assigned_paint() {
    let paints = ["background", "border-color", "border-width"];
    for (assigned, alias, expected) in [
        ("rect.background = green;", "", &paints[..1]),
        ("rect.border-color = green; rect.border-width = 1px;", "", &paints[1..]),
        ("", "in-out property <brush> fill <=> rect.background;", &paints[..1]),
    ] {
        let root = compile(&format!(
            r#"
export component TestCase inherits Window {{
    {alias}
    public function assign() {{ {assigned} }}

    rect := Rectangle {{
        drop-shadow-blur: 8px;
        drop-shadow-color: red;
    }}
}}
"#
        ));

        let box_shadow = find_by_base_type(&root, "BoxShadow");
        let bound = paints
            .into_iter()
            .filter(|name| box_shadow.borrow().is_binding_set(name, false))
            .collect::<Vec<_>>();
        assert_eq!(bound, expected, "{assigned}{alias}");
    }
}

/// The shadow follows a radius that no binding sets, but that changes at run time.
#[test]
fn box_shadow_tracks_an_assigned_border_radius() {
    for (assigned, alias, top_left, top_right) in [
        ("rect.border-radius = 20px;", "", Some("border-radius"), Some("border-radius")),
        ("rect.border-top-left-radius = 20px;", "", Some("border-top-left-radius"), None),
        (
            "rect.border-radius = 20px; rect.border-top-left-radius = 4px;",
            "",
            Some("border-top-left-radius"),
            Some("border-top-right-radius"),
        ),
        (
            "",
            "in-out property <length> radius <=> rect.border-radius;",
            Some("border-radius"),
            Some("border-radius"),
        ),
    ] {
        let root = compile(&format!(
            r#"
export component TestCase inherits Window {{
    {alias}
    public function assign() {{ {assigned} }}

    rect := Rectangle {{
        background: green;
        drop-shadow-blur: 8px;
        drop-shadow-color: red;
    }}
}}
"#
        ));

        let box_shadow = find_by_base_type(&root, "BoxShadow");
        let rectangle = find_by_base_type(&root, "Rectangle");
        let source_property = |corner: &str| {
            let box_shadow = box_shadow.borrow();
            let binding = box_shadow.binding(corner)?;
            let Expression::PropertyReference(source) = binding.expression.ignore_debug_hooks()
            else {
                panic!("{corner}: {:?}", binding.expression);
            };
            assert!(Rc::ptr_eq(&source.element(), &rectangle), "{assigned}{alias}");
            Some(source.name().to_string())
        };
        assert_eq!(
            source_property("border-top-left-radius").as_deref(),
            top_left,
            "{assigned}{alias}"
        );
        assert_eq!(
            source_property("border-top-right-radius").as_deref(),
            top_right,
            "{assigned}{alias}"
        );
    }
}
