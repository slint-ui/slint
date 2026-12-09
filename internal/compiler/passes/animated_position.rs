// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

//! Pass that sets `animates-position` on the elements whose `x` or `y` can animate,
//! so that `lower_property_to_element` gives them a `Layer`, which display planes can show.

use crate::diagnostics::BuildDiagnostics;
use crate::element_type::ElementType;
use crate::expression_tree::{Callable, Expression, TwoWayBinding};
use crate::object_tree::{self, Component, Element, ElementRc};
use smol_str::SmolStr;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

pub const ANIMATES_POSITION: &str = "animates-position";

/// With `SLINT_DEBUG_ANIMATES_POSITION` set, it reports each element it marks as a warning.
pub fn mark_animated_positions(component: &Rc<Component>, diag: &mut BuildDiagnostics) {
    let report = std::env::var_os("SLINT_DEBUG_ANIMATES_POSITION").is_some();
    let mut animated = Animated::default();
    object_tree::recurse_elem_including_sub_components_no_borrow(component, &(), &mut |elem, _| {
        // `lower_property_to_element` doesn't wrap these.
        let is_root = elem
            .borrow()
            .enclosing_component
            .upgrade()
            .is_some_and(|component| Rc::ptr_eq(&component.root_element, elem));
        if is_root || elem.borrow().repeated.is_some() {
            return;
        }
        let x = animated.property(elem, "x");
        let y = animated.property(elem, "y");
        if report && (x || y) {
            let what = match (x, y) {
                (true, true) => "'x' and 'y' can",
                (true, false) => "'x' can",
                _ => "'y' can",
            };
            diag.push_warning(
                format!("{what} animate, so this element can go on a display plane while it moves"),
                &*elem.borrow(),
            );
        }
        if x || y {
            elem.borrow_mut().set_binding(
                SmolStr::new_static(ANIMATES_POSITION),
                Expression::BoolLiteral(true).into(),
            );
        }
    });
}

/// Which properties can take their value from an animation,
/// directly or through the properties and functions that their bindings read.
/// Layouts don't count.
#[derive(Default)]
struct Animated(HashMap<(*const RefCell<Element>, SmolStr), bool>);

impl Animated {
    fn property(&mut self, elem: &ElementRc, name: &str) -> bool {
        let key = (Rc::as_ptr(elem), SmolStr::new(name));
        if let Some(animated) = self.0.get(&key) {
            return *animated;
        }
        // Ends dependency cycles.
        self.0.insert(key.clone(), false);
        let animated = self.binding(elem, name);
        self.0.insert(key, animated);
        animated
    }

    fn binding(&mut self, elem: &ElementRc, name: &str) -> bool {
        let mut read: Vec<(ElementRc, SmolStr)> = Vec::new();
        {
            let elem_ref = elem.borrow();
            match elem_ref.binding(name) {
                Some(binding) => {
                    if binding.animation.is_some() {
                        return true;
                    }
                    for two_way in &binding.two_way_bindings {
                        if let TwoWayBinding::Property { property, .. } = two_way {
                            read.push((property.element(), property.name().clone()));
                        }
                    }
                    binding.expression.visit_recursive(&mut |expression| match expression {
                        Expression::PropertyReference(reference)
                        | Expression::FunctionCall {
                            function: Callable::Function(reference),
                            ..
                        } => read.push((reference.element(), reference.name().clone())),
                        _ => {}
                    });
                }
                None => {
                    if let ElementType::Component(base) = &elem_ref.base_type {
                        read.push((base.root_element.clone(), SmolStr::new(name)));
                    }
                }
            }
        }
        read.iter().any(|(elem, name)| self.property(elem, name))
    }
}
