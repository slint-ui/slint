// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

//! This pass lowers the access to the properties of the global TextInputInterface to builtin function calls.

use crate::builtin_functions::BuiltinFunction;
use crate::expression_tree::Expression;
use crate::namedreference::NamedReference;
use crate::object_tree::{Component, visit_all_expressions};
use std::rc::Rc;

pub fn lower_text_input_interface(component: &Rc<Component>) {
    visit_all_expressions(component, |e, _| {
        e.visit_recursive_mut(&mut |e| match e {
            Expression::PropertyReference(nr) if is_text_input_interface_prop(nr) => {
                let function = match nr.name().as_str() {
                    "text-input-focused" => BuiltinFunction::TextInputFocused,
                    "input-type" => BuiltinFunction::TextInputType,
                    "input-method-hints" => BuiltinFunction::TextInputMethodHints,
                    "keyboard-modifiers" => BuiltinFunction::KeyboardModifiers,
                    name => unreachable!("Unknown TextInputInterface property {name}"),
                };
                *e = Expression::FunctionCall {
                    function: function.into(),
                    arguments: Vec::new(),
                    source_location: None,
                };
            }
            Expression::SelfAssignment{ lhs, rhs, .. } => {
                if matches!(&**lhs, Expression::PropertyReference(nr) if is_text_input_interface_prop(nr) && nr.name() == "text-input-focused") {
                    let rhs = std::mem::take(&mut **rhs);
                    *e = Expression::FunctionCall {
                        function: BuiltinFunction::SetTextInputFocused.into(),
                        arguments: vec![rhs],
                        source_location: None,
                    };
                }

            }
            _ => {}
        })
    })
}

fn is_text_input_interface_prop(nr: &NamedReference) -> bool {
    nr.element().borrow().builtin_type().is_some_and(|bt| bt.name == "TextInputInterface")
}
