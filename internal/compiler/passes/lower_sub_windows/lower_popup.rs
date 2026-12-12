// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

//! Lowering of the `PopupWindow` element.

use super::check_no_reference_to_sub_window;
use crate::diagnostics::{BuildDiagnostics, SourceLocation};
use crate::element_type::ElementType;
use crate::expression_tree::{BindingExpression, Expression, NamedReference};
use crate::langtype::{EnumerationValue, Type};
use crate::native_class::PropertyVisibility;
use crate::object_tree::*;
use smol_str::{SmolStr, format_smolstr};
use std::cell::RefCell;
use std::rc::Rc;

const CLOSE_ON_CLICK: &str = "close-on-click";
const CLOSE_POLICY: &str = "close-policy";
const CLOSED: &str = "closed";

pub fn is_popup_window(element: &ElementRc) -> bool {
    match &element.borrow().base_type {
        ElementType::Builtin(base_type) => base_type.name == "PopupWindow",
        ElementType::Component(base_type) => base_type.inherits_popup_window.get(),
        _ => false,
    }
}

pub(super) fn lower_popup_window(
    popup_window_element: &ElementRc,
    parent_element: Option<&ElementRc>,
    window_type: &ElementType,
    diag: &mut BuildDiagnostics,
) {
    if let Some(binding) = popup_window_element.borrow().binding(CLOSE_ON_CLICK) {
        if popup_window_element.borrow().binding(CLOSE_POLICY).is_some() {
            diag.push_error(
                "close-policy and close-on-click cannot be set at the same time".into(),
                &binding.span,
            );
        } else {
            diag.push_property_deprecation_warning(CLOSE_ON_CLICK, CLOSE_POLICY, &binding.span);
            if !matches!(binding.value_expression(), Expression::BoolLiteral(_)) {
                report_const_error(CLOSE_ON_CLICK, &binding.span, diag);
            }
        }
    } else if let Some(binding) = popup_window_element.borrow().binding(CLOSE_POLICY)
        && !matches!(binding.value_expression(), Expression::EnumerationValue(_))
    {
        report_const_error(CLOSE_POLICY, &binding.span, diag);
    }

    let parent_component = popup_window_element.borrow().enclosing_component.upgrade().unwrap();
    let parent_element = match parent_element {
        None => {
            lower_to_window(popup_window_element, window_type);
            parent_component.inherits_popup_window.set(true);
            return;
        }
        Some(parent_element) => parent_element,
    };

    if Rc::ptr_eq(&parent_component.root_element, popup_window_element) {
        diag.push_error(
            "PopupWindow cannot be directly repeated or conditional".into(),
            &*popup_window_element.borrow(),
        );
        return;
    }

    remove_lowered_element(popup_window_element, parent_element);
    parent_element.borrow_mut().has_sub_window_child = true;

    let map_close_on_click_value = |b: &BindingExpression| {
        let Expression::BoolLiteral(v) = b.expression.ignore_debug_hooks() else {
            assert!(diag.has_errors());
            return None;
        };
        let enum_ty = crate::typeregister::BUILTIN.enums.PopupClosePolicy.clone();
        let s = if *v { "close-on-click" } else { "no-auto-close" };
        Some(EnumerationValue {
            value: enum_ty.values.iter().position(|v| v == s).unwrap(),
            enumeration: enum_ty,
        })
    };

    let close_policy = popup_window_element.borrow_mut().take_binding(CLOSE_POLICY).and_then(|b| {
        if let Expression::EnumerationValue(v) = b.expression.ignore_debug_hooks() {
            Some(v.clone())
        } else {
            assert!(diag.has_errors());
            None
        }
    });
    let close_policy = close_policy
        .or_else(|| {
            popup_window_element
                .borrow_mut()
                .take_binding(CLOSE_ON_CLICK)
                .and_then(|b| map_close_on_click_value(&b))
        })
        .or_else(|| {
            // check bases
            let mut base = popup_window_element.borrow().base_type.clone();
            while let ElementType::Component(b) = base {
                let base_policy = b
                    .root_element
                    .borrow()
                    .binding(CLOSE_POLICY)
                    .and_then(|b| {
                        if let Expression::EnumerationValue(v) = b.value_expression() {
                            return Some(v.clone());
                        }
                        assert!(diag.has_errors());
                        None
                    })
                    .or_else(|| {
                        b.root_element
                            .borrow()
                            .binding(CLOSE_ON_CLICK)
                            .and_then(|b| map_close_on_click_value(&b))
                    });
                if let Some(base_policy) = base_policy {
                    return Some(base_policy);
                }
                base = b.root_element.borrow().base_type.clone();
            }
            None
        })
        .unwrap_or_else(|| EnumerationValue {
            value: 0,
            enumeration: crate::typeregister::BUILTIN.enums.PopupClosePolicy.clone(),
        });

    let popup_comp = Rc::new(Component {
        root_element: popup_window_element.clone(),
        parent_element: RefCell::new(Rc::downgrade(parent_element)),
        ..Component::default()
    });

    let weak = Rc::downgrade(&popup_comp);
    recurse_elem(&popup_comp.root_element, &(), &mut |e, _| {
        e.borrow_mut().enclosing_component = weak.clone()
    });

    // The PopupWindow's `is-open` property is read from the *parent* component (for example to rotate a
    // ComboBox's arrow while the dropdown is shown). Since the popup now lives in its own component and
    // is only instantiated while shown, that read cannot resolve into the popup. Instead, synthesize a
    // property on the parent and redirect every `<popup>.is-open` reference to it. The runtime keeps
    // this property in sync (true on show, false on close); see the generators and window.rs.
    let closed_handler = popup_window_element.borrow_mut().take_binding(CLOSED);
    report_closed_handler_in_base(popup_window_element, diag);

    let is_open = {
        let mut referenced = closed_handler.is_some();
        visit_all_named_references(&parent_component, &mut |nr| {
            if Rc::ptr_eq(&nr.element(), popup_window_element) && nr.name() == "is-open" {
                referenced = true;
            }
        });
        if referenced {
            // A base component may already have a popup with the same id
            let is_open_ref = crate::layout::create_new_prop(
                &parent_component.root_element,
                format_smolstr!("popup-{}-is-open", popup_window_element.borrow().id),
                Type::Bool,
            );
            // The runtime writes this property through a generated setter that the (LLR) optimizer
            // cannot see, so mark it as set to keep it from being constant-folded to its default.
            is_open_ref.mark_as_set();
            let target = is_open_ref.clone();
            visit_all_named_references(&parent_component, &mut |nr| {
                if Rc::ptr_eq(&nr.element(), popup_window_element) && nr.name() == "is-open" {
                    *nr = target.clone();
                }
            });
            if let Some(handler) = closed_handler {
                parent_component
                    .root_element
                    .borrow_mut()
                    .change_callbacks
                    .entry(is_open_ref.name().clone())
                    .or_default()
                    .get_mut()
                    .push(Expression::Condition {
                        condition: Box::new(Expression::UnaryOp {
                            sub: Box::new(Expression::PropertyReference(is_open_ref.clone())),
                            op: '!',
                        }),
                        true_expr: Box::new(handler.expression),
                        false_expr: Box::new(Expression::CodeBlock(Vec::new())),
                        source_location: None,
                    });
            }
            Some(is_open_ref)
        } else {
            None
        }
    };

    // Take a reference to the x/y coordinates, to be read when calling show_popup(), and
    // converted to absolute coordinates in the run-time library.
    let coord_x = NamedReference::new(&popup_comp.root_element, SmolStr::new_static("x"));
    let coord_y = NamedReference::new(&popup_comp.root_element, SmolStr::new_static("y"));

    // Meanwhile, set the geometry x/y to zero, because we'll be shown as a top-level and
    // children should be rendered starting with a (0, 0) offset.
    {
        let mut popup_mut = popup_comp.root_element.borrow_mut();
        let name = format_smolstr!("popup-{}-dummy", popup_mut.id);
        popup_mut.property_declarations.insert(
            name.clone(),
            PropertyDeclaration { synthesized: true, ..Type::LogicalLength.into() },
        );
        drop(popup_mut);
        let dummy1 = NamedReference::new(&popup_comp.root_element, name.clone());
        let dummy2 = NamedReference::new(&popup_comp.root_element, name.clone());
        let mut popup_mut = popup_comp.root_element.borrow_mut();
        popup_mut.geometry_props.as_mut().unwrap().x = dummy1;
        popup_mut.geometry_props.as_mut().unwrap().y = dummy2;
    }

    check_no_reference_to_sub_window(
        popup_window_element,
        &parent_component,
        &weak,
        &coord_x,
        diag,
    );

    lower_to_window(popup_window_element, window_type);

    crate::passes::focus_handling::call_focus_on_init(&popup_comp);

    parent_component.sub_windows.borrow_mut().push(SubWindow {
        component: popup_comp,
        parent_element: parent_element.clone(),
        kind: SubWindowKind::Popup(PopupWindow {
            x: coord_x,
            y: coord_y,
            close_policy,
            is_tooltip: popup_window_element.borrow().is_tooltip,
            is_open,
        }),
    });
}

/// The handler is moved out of the popup where it's used, so one set in a base component wouldn't run.
fn report_closed_handler_in_base(popup_window_element: &ElementRc, diag: &mut BuildDiagnostics) {
    let mut base = popup_window_element.borrow().base_type.clone();
    while let ElementType::Component(b) = base {
        if let Some(binding) = b.root_element.borrow().binding(CLOSED) {
            diag.push_error(
                "Set the 'closed' handler where the PopupWindow is used, not in the component that inherits it".into(),
                &binding.span,
            );
            return;
        }
        base = b.root_element.borrow().base_type.clone();
    }
}

/// Make a PopupWindow inherit from Window instead.
/// The popup is only instantiated while shown, so its own `is-open` is constantly true.
fn lower_to_window(popup_window_element: &ElementRc, window_type: &ElementType) {
    let mut popup = popup_window_element.borrow_mut();
    if !matches!(popup.base_type, ElementType::Builtin(_)) {
        return;
    }
    let popup_type = popup.base_type.clone();
    let closed_type = popup_type.as_builtin().properties[CLOSED].ty.clone();
    popup.base_type = window_type.clone();
    popup.property_declarations.insert(
        SmolStr::new_static(CLOSED),
        PropertyDeclaration { synthesized: true, ..closed_type.into() },
    );
    let is_open = SmolStr::new_static("is-open");
    popup.property_declarations.insert(
        is_open.clone(),
        PropertyDeclaration {
            visibility: PropertyVisibility::Output,
            synthesized: true,
            ..Type::Bool.into()
        },
    );
    popup.set_binding_if_not_set(is_open, || Expression::BoolLiteral(true));
    #[cfg(debug_assertions)]
    for (prop, info) in &popup_type.as_builtin().properties {
        let lowered = [CLOSE_ON_CLICK, CLOSE_POLICY].contains(&prop.as_str())
            || matches!(info.ty, Type::Function(_));
        if lowered {
            continue;
        }
        assert!(
            popup
                .lookup_property(prop, crate::element_type::PropertyLookupMode::InternalName)
                .is_valid(),
            "PopupWindow property '{prop}' is missing after lowering to Window"
        );
    }
}

fn report_const_error(prop: &str, span: &Option<SourceLocation>, diag: &mut BuildDiagnostics) {
    diag.push_error(format!("The {prop} property only supports constants at the moment"), span);
}
