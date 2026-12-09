// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

//! This pass turns each element that gets its own window, such as a `PopupWindow`,
//! into a component that is only instantiated while shown.

mod lower_dialog;
mod lower_popup;

pub use lower_dialog::lower_dialog_layout;
pub use lower_popup::is_popup_window;

use crate::diagnostics::{BuildDiagnostics, SourceLocation, Spanned};
use crate::expression_tree::{Expression, NamedReference};
use crate::object_tree::*;
use crate::typeregister::TypeRegister;
use by_address::ByAddress;
use smol_str::SmolStr;
use std::collections::HashSet;
use std::rc::{Rc, Weak};

pub fn lower_sub_windows(
    component: &Rc<Component>,
    type_register: &TypeRegister,
    diag: &mut BuildDiagnostics,
) {
    let window_type = type_register.lookup_builtin_element("Window").unwrap();
    #[allow(clippy::mutable_key_type)]
    let mut lowered = HashSet::new();

    recurse_elem_including_sub_components_no_borrow(
        component,
        &None,
        &mut |elem, parent_element: &Option<ElementRc>| {
            if is_popup_window(elem) && lowered.insert(ByAddress(elem.clone())) {
                lower_popup::lower_popup_window(elem, parent_element.as_ref(), &window_type, diag);
            }
            Some(elem.clone())
        },
    )
}

/// Reports an error for each reference from the enclosing component into the sub-window.
// FIXME: Maybe this should actually be allowed
pub fn check_no_reference_to_sub_window(
    sub_window_element: &ElementRc,
    parent_component: &Rc<Component>,
    new_weak: &Weak<Component>,
    random_valid_ref: &NamedReference,
    diag: &mut BuildDiagnostics,
) {
    let sub_window_span = sub_window_element.borrow().to_source_location();
    #[allow(clippy::mutable_key_type)]
    let mut reported = HashSet::<(ByAddress<ElementRc>, SmolStr)>::new();
    let mut check = |element: &ElementRc, name: &str, span: &SourceLocation| {
        let in_sub_window = Weak::ptr_eq(&element.borrow().enclosing_component, new_weak);
        if in_sub_window && reported.insert((ByAddress(element.clone()), name.into())) {
            report_access(element, diag, sub_window_element, name, span);
        }
        in_sub_window
    };
    recurse_elem_including_sub_components_no_borrow(parent_component, &(), &mut |elem, _| {
        visit_element_expressions_with_location(elem, &sub_window_span, &mut |exp, span| {
            if let Expression::ElementReference(element) = exp {
                let elem = element.upgrade().unwrap();
                if !Rc::ptr_eq(&elem, sub_window_element) {
                    check(&elem, "", span);
                }
            } else if let Some(nr) = exp.referenced_property() {
                check(&nr.element(), nr.name(), span);
            }
        });
    });
    visit_all_named_references(parent_component, &mut |nr| {
        if check(&nr.element(), nr.name(), &sub_window_span) {
            // just set it to whatever is a valid NamedReference, otherwise we'll panic later
            *nr = random_valid_ref.clone();
        }
    });
}

pub fn report_access(
    element: &ElementRc,
    diag: &mut BuildDiagnostics,
    sub_window_element: &ElementRc,
    prop_name: &str,
    span: &SourceLocation,
) {
    let element_name = sub_window_element
        .borrow()
        .builtin_type()
        .map(|t| t.name.clone())
        .unwrap_or_else(|| SmolStr::new_static("PopupWindow"));
    let id = element.borrow().id.clone();
    let what = if prop_name.is_empty() {
        if id.is_empty() { "something".into() } else { format!("element '{id}'") }
    } else if id.is_empty() {
        format!("property or callback '{prop_name}'")
    } else {
        format!("property or callback '{id}.{prop_name}'")
    };

    diag.push_error(
        format!("Cannot access {what} inside of a {element_name} from enclosing component"),
        span,
    );
}
