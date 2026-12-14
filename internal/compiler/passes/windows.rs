// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

// cSpell: ignore elemrc
//! Make sure that the top level element of the component is always a Window

use crate::diagnostics::BuildDiagnostics;
use crate::element_type::ElementType;
use crate::expression_tree::{BindingExpression, Expression};
use crate::langtype::Type;
use crate::namedreference::NamedReference;
use crate::object_tree::{Component, Element};
use crate::typeregister::TypeRegister;
use smol_str::SmolStr;
use std::collections::HashSet;
use std::rc::Rc;

pub fn ensure_window(
    component: &Rc<Component>,
    type_register: &TypeRegister,
    style_metrics: &Rc<Component>,
    diag: &mut BuildDiagnostics,
) {
    if component.inherits_popup_window.get() {
        diag.push_error(
            "PopupWindow cannot be the top level".into(),
            &*component.root_element.borrow(),
        );
    }

    if inherits_window(component) {
        return; // already a window, nothing to do
    }

    normalize_root_sizes(component);

    let window_type = type_register.lookup_builtin_element("Window").unwrap();

    let win_elem = component.root_element.clone();

    // the old_root becomes the Window
    let mut win_elem_mut = win_elem.borrow_mut();
    let new_root = Element {
        id: std::mem::replace(&mut win_elem_mut.id, "root_window".into()),
        base_type: std::mem::replace(&mut win_elem_mut.base_type, window_type),
        bindings: Default::default(),
        inherited_struct_bases: Default::default(),
        change_callbacks: Default::default(),
        moved_property_declarations: Default::default(),
        is_component_placeholder: false,
        property_analysis: Default::default(),
        children: std::mem::take(&mut win_elem_mut.children),
        enclosing_component: win_elem_mut.enclosing_component.clone(),
        property_declarations: Default::default(),
        shadowing_members: Default::default(),
        implement_statements: Default::default(),
        named_references: Default::default(),
        repeated: Default::default(),
        states: Default::default(),
        transitions: Default::default(),
        match_elements: Default::default(),
        child_of_layout: false,
        child_of_flexbox: false,
        parent_box_layout_orientation: None,
        has_sub_window_child: false,
        layout_info_prop: Default::default(),
        layout_info_v_with_constraint: Default::default(),
        layout_info_h_at_own_height: Default::default(),
        implicit_layout_info_prop: Default::default(),
        height_is_literal: Default::default(),
        default_fill_parent: Default::default(),
        accessibility_props: Default::default(),
        geometry_props: Default::default(),
        is_flickable_content: false,
        is_tooltip: false,
        z_order: None,
        item_index: Default::default(),
        item_index_of_first_children: Default::default(),
        grid_layout_cell: None,
        debug: std::mem::take(&mut win_elem_mut.debug),

        inline_depth: 0,
        is_legacy_syntax: false,
        slot_target: None,
        from_rejected_slot_assignment: false,
        slot_default: None,
        empty_slot_assignments: Vec::new(),
        is_typed_slot: false,
        slot_collection: false,
        slot_expansion: None,
        forwarded_slots: Vec::new(),
    };
    let new_root = new_root.make_rc();
    win_elem_mut.children.push(new_root.clone());
    drop(win_elem_mut);

    let make_two_way = |name: &'static str| {
        new_root.borrow_mut().set_binding(
            name.into(),
            BindingExpression::new_two_way(
                NamedReference::new(&win_elem, SmolStr::new_static(name)).into(),
            ),
        );
    };
    make_two_way("width");
    make_two_way("height");

    let mut must_update = HashSet::new();

    let mut base_props: HashSet<SmolStr> =
        new_root.borrow().base_type.property_list().into_iter().map(|x| x.0).collect();
    base_props.extend(win_elem.borrow().real_bindings().map(|(name, _)| name.clone()));
    for prop in base_props {
        if prop == "width" || prop == "height" {
            continue;
        }

        if win_elem.borrow().property_declarations.contains_key(&prop) {
            continue;
        }

        must_update.insert(NamedReference::new(&win_elem, prop.clone()));

        if let Some(b) = win_elem.borrow_mut().take_binding_including_synthetic(&prop) {
            new_root.borrow_mut().set_binding(prop.clone(), b);
        }
        if let Some(a) = win_elem.borrow().property_analysis.borrow_mut().remove(&prop) {
            new_root.borrow().property_analysis.borrow_mut().insert(prop.clone(), a);
        }
    }

    crate::object_tree::visit_all_named_references(component, &mut |nr| {
        if must_update.contains(nr) {
            *nr = NamedReference::new(&new_root, nr.name().clone());
        }
    });

    // Fix up any ElementReferences for builtin member function calls, to not refer to the WindowItem,
    // as we swapped out the base_type.
    let fixup_element_reference = |expr: &mut Expression| {
        if let Expression::FunctionCall { arguments, .. } = expr {
            for arg in arguments.iter_mut() {
                if matches!(arg, Expression::ElementReference(elr) if elr.upgrade().is_some_and(|elemrc| Rc::ptr_eq(&elemrc, &win_elem)))
                {
                    *arg = Expression::ElementReference(Rc::downgrade(&new_root))
                }
            }
        }
    };

    crate::object_tree::visit_all_expressions(component, |expr, _| {
        expr.visit_recursive_mut(&mut |expr| fixup_element_reference(expr));
        fixup_element_reference(expr)
    });

    component.root_element.borrow_mut().set_binding_if_not_set("background".into(), || {
        Expression::Cast {
            from: Expression::PropertyReference(NamedReference::new(
                &style_metrics.root_element,
                SmolStr::new_static("window-background"),
            ))
            .into(),
            to: Type::Brush,
        }
    });

    // The element only became a window here, so it missed the defaults that `Element::from_node`
    // gives a window the source writes, such as the title
    crate::object_tree::apply_default_type_properties(&mut component.root_element.borrow_mut());
}

fn normalize_root_sizes(component: &Rc<Component>) {
    for property in ["width", "height"] {
        if !component
            .root_element
            .borrow()
            .binding(property)
            .is_some_and(|binding| binding.expression.ty() == Type::Percent)
        {
            continue;
        }
        let mut root_element = component.root_element.borrow_mut();
        let mut binding = root_element.take_binding(property).unwrap();
        if let Expression::DebugHook { expression, synthetic, .. } = &mut binding.expression {
            *expression = Expression::default_value_for_type(&Type::LogicalLength).into();
            *synthetic = true;
            root_element.set_binding(property.into(), binding);
        }
    }
}

pub fn inherits_window(component: &Rc<Component>) -> bool {
    component.root_element.borrow().builtin_type().is_none_or(|b| {
        matches!(
            b.name.as_str(),
            "Window" | "Dialog" | "WindowItem" | "PopupWindow" | "SystemTrayIcon"
        )
    })
}

/// The alpha channel of a color literal, if `expr` is one. A binding whose
/// value is only known at run time, such as a reference to a property the
/// application sets, has none.
#[cfg(feature = "slint-sc")]
fn literal_alpha(expr: &Expression) -> Option<u8> {
    match expr.ignore_debug_hooks() {
        Expression::Cast { from, to: Type::Color | Type::Brush } => literal_alpha(from),
        // A color literal is a number carrying its channels, alpha highest
        Expression::NumberLiteral(value, _) => Some((*value as u32 >> 24) as u8),
        _ => None,
    }
}

/// The window background must be a color literal whose alpha channel is 0xff,
/// so that rendering writes every pixel of the frame buffer. See the
/// `sls.paint.window-opaque` requirement.
///
/// Run this after inlining: a background inherited from a base component only
/// reaches the root element there, and it's the root the generator compiles.
#[cfg(feature = "slint-sc")]
pub fn check_sc_window_background(component: &Rc<Component>, diag: &mut BuildDiagnostics) {
    // A root that isn't a window was already rejected by check_public_api
    if !inherits_window(component) {
        return;
    }
    let root = component.root_element.borrow();
    // Without a binding the background is the opaque black default
    let Some(binding) = root.binding_cell_including_synthetic("background") else { return };
    let binding = binding.borrow();
    match literal_alpha(&binding.expression) {
        Some(0xff) => {}
        Some(_) => diag.slint_sc_error("A Window background that isn't fully opaque is", &*binding),
        None => diag.slint_sc_error("A Window background that isn't a color literal is", &*binding),
    }
}

// Note: This pass must run before lower_sub_windows, as that introduces additional Window elements.
pub fn warn_about_child_windows(doc: &crate::object_tree::Document, diag: &mut BuildDiagnostics) {
    for component in &doc.inner_components {
        crate::object_tree::recurse_elem_including_sub_components(
            component,
            &(),
            &mut |elem, _| {
                // The root element of a component can be a window, but sub-elements should not be!
                if Rc::ptr_eq(&component.root_element, elem) {
                    return;
                }

                let elem = elem.borrow();

                let Some(builtin) = elem.builtin_type() else {
                    return;
                };
                let inheritance_hint = if let ElementType::Component(component) = &elem.base_type {
                    format!("\n(Note: {} inherits {})", component.id, builtin.name)
                } else {
                    "".to_owned()
                };
                if matches!(builtin.name.as_str(), "Window" | "WindowItem") {
                    // The SC generator renders Window only as the root, so
                    // the compatibility warning is a hard error there.
                    #[cfg(feature = "slint-sc")]
                    if diag.slint_sc {
                        diag.push_error(
                            format!(
                                "Instantiating Window as an element is not supported in Slint SC\
                                {inheritance_hint}"
                            ),
                            &*elem,
                        );
                        return;
                    }
                    diag.push_warning(
                        format!(
                            "Window elements as children do not create separate windows (this may change in the future)\n\
                            Consider using a PopupWindow instead\
                            {inheritance_hint}"
                        ),
                        &*elem,
                    );
                } else if builtin.name.as_str() == "SystemTrayIcon" {
                    // Unlike Window children (which become inert sub-windows), a
                    // SystemTrayIcon inside another element has no meaningful lowering:
                    // the platform tray APIs only know how to bind to a top-level
                    // SystemTrayIcon-rooted component. Reject at compile time.
                    diag.push_error(
                        format!(
                            "SystemTrayIcon must be the root of an exported component, not a child element\
                            {inheritance_hint}"
                        ),
                        &*elem,
                    );
                }
            },
        );
    }
}
