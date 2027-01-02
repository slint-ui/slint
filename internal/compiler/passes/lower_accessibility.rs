// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

//! Pass that lowers synthetic `accessible-*` properties

use crate::builtin_functions::BuiltinFunction;
use crate::diagnostics::BuildDiagnostics;
use crate::expression_tree::{Callable, Expression, NamedReference};
use crate::langtype::{EnumerationValue, Type};
use crate::object_tree::{Component, ElementRc};

use smol_str::SmolStr;
use std::rc::Rc;

pub fn lower_accessibility_properties(component: &Rc<Component>, diag: &mut BuildDiagnostics) {
    crate::object_tree::recurse_elem_including_sub_components_no_borrow(
        component,
        &(),
        &mut |elem, _| {
            if elem.borrow().repeated.is_some() {
                return;
            };
            apply_builtin(elem);
            let accessible_role_set = match elem.borrow().binding("accessible-role") {
                Some(role) => {
                    if let Expression::EnumerationValue(val) = role.value_expression() {
                        debug_assert_eq!(val.enumeration.name, "AccessibleRole");
                        debug_assert_eq!(val.enumeration.values[0], "none");
                        if val.value == 0 {
                            return;
                        }
                    } else {
                        diag.push_error(
                            "The `accessible-role` property must be a constant expression".into(),
                            &*role,
                        );
                    }
                    true
                }
                // maybe it was set on the parent
                None => {
                    let inherited_none = crate::layout::find_binding(
                        elem,
                        "accessible-role",
                        |b, _, _| matches!(b.value_expression(), Expression::EnumerationValue(v) if v.value == 0),
                    );
                    if inherited_none == Some(true) {
                        return;
                    }
                    elem.borrow().is_binding_set("accessible-role", false)
                }
            };

            for prop_name in crate::typeregister::reserved_accessibility_properties()
                .map(|x| x.0)
                .chain(["accessible-role", "accessible-orientation", "accessible-live-region"])
            {
                if accessible_role_set {
                    if elem.borrow().is_binding_set(prop_name, false) {
                        let nr = NamedReference::new(elem, SmolStr::new_static(prop_name));
                        elem.borrow_mut().accessibility_props.0.insert(prop_name.into(), nr);
                    }
                } else if let Some(b) = elem.borrow().binding(prop_name) {
                    diag.push_error(
                        format!("The `{prop_name}` property can only be set in combination to `accessible-role`"),
                        &*b,
                    );
                }
            }
        },
    )
}

fn apply_builtin(e: &ElementRc) {
    let bty = if let Some(bty) = e.borrow().builtin_type() { bty } else { return };
    if bty.name == "Text" {
        e.borrow_mut().set_binding_if_not_set("accessible-role".into(), || {
            let enum_ty = crate::typeregister::BUILTIN.enums.AccessibleRole.clone();
            Expression::EnumerationValue(EnumerationValue {
                value: enum_ty.values.iter().position(|v| v == "text").unwrap(),
                enumeration: enum_ty,
            })
        });
        let text_prop = NamedReference::new(e, SmolStr::new_static("text"));
        e.borrow_mut().set_binding_if_not_set("accessible-label".into(), || {
            Expression::PropertyReference(text_prop)
        });
    } else if bty.name == "TextInput" {
        e.borrow_mut().set_binding_if_not_set("accessible-role".into(), || {
            let enum_ty = crate::typeregister::BUILTIN.enums.AccessibleRole.clone();
            Expression::EnumerationValue(EnumerationValue {
                value: enum_ty.values.iter().position(|v| v == "text-input").unwrap(),
                enumeration: enum_ty,
            })
        });
        let text_prop = NamedReference::new(e, SmolStr::new_static("text"));
        e.borrow_mut().set_binding_if_not_set("accessible-value".into(), || {
            Expression::PropertyReference(text_prop)
        });
        let enabled_prop = NamedReference::new(e, SmolStr::new_static("enabled"));
        e.borrow_mut().set_binding_if_not_set("accessible-enabled".into(), || {
            Expression::PropertyReference(enabled_prop)
        });
        let read_only_prop = NamedReference::new(e, SmolStr::new_static("read-only"));
        e.borrow_mut().set_binding_if_not_set("accessible-read-only".into(), || {
            Expression::PropertyReference(read_only_prop)
        });
        {
            // Setup callback for accessible-action-set-value
            let text_prop = NamedReference::new(e, SmolStr::new_static("text"));
            let edited_callback = NamedReference::new(e, SmolStr::new_static("edited"));
            e.borrow_mut().set_binding_if_not_set("accessible-action-set-value".into(), || {
                Expression::CodeBlock(vec![
                    Expression::SelfAssignment {
                        lhs: Box::new(Expression::PropertyReference(text_prop.clone())),
                        rhs: Box::new(Expression::FunctionParameterReference {
                            index: 0,
                            ty: Type::String,
                        }),
                        op: '=',
                        node: None,
                    },
                    Expression::FunctionCall {
                        function: Callable::Callback(edited_callback),
                        arguments: vec![],
                        source_location: None,
                    },
                ])
            });
        }
        {
            e.borrow_mut().set_binding_if_not_set(
                "accessible-action-set-selection-offsets".into(),
                || Expression::FunctionCall {
                    function: Callable::Builtin(BuiltinFunction::SetSelectionOffsets),
                    arguments: vec![
                        Expression::ElementReference(Rc::downgrade(e)),
                        Expression::FunctionParameterReference { index: 0, ty: Type::Int32 },
                        Expression::FunctionParameterReference { index: 1, ty: Type::Int32 },
                    ],
                    source_location: None,
                },
            );
        }
    } else if bty.name == "Image" {
        e.borrow_mut().set_binding_if_not_set("accessible-role".into(), || {
            let enum_ty = crate::typeregister::BUILTIN.enums.AccessibleRole.clone();
            Expression::EnumerationValue(EnumerationValue {
                value: enum_ty.values.iter().position(|v| v == "image").unwrap(),
                enumeration: enum_ty,
            })
        });
    }
}
