// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

//! Lowering of the `Dialog` and `DialogLayout` elements.

use super::{check_no_reference_to_sub_window, detach_root_position};
use crate::builtin_functions::BuiltinFunction;
use crate::diagnostics::{BuildDiagnostics, SourceLocation, Spanned};
use crate::element_type::{ElementType, PropertyLookupMode};
use crate::expression_tree::Expression;
use crate::expression_tree::{BindingExpression, Callable, NamedReference, TwoWayBinding};
use crate::expression_types::Orientation;
use crate::langtype::Type;
use crate::layout::{GridLayout, Layout, LayoutGeometry, create_new_prop};
use crate::native_class::PropertyVisibility;
use crate::object_tree::*;
use crate::project_file::SlintEdition;
use crate::typeregister::layout_info_type;
use by_address::ByAddress;
use smol_str::{SmolStr, format_smolstr};
use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

/// Whether the element is a `Dialog`, or a component inheriting from `Dialog`
pub fn is_dialog(element: &ElementRc) -> bool {
    element.borrow().builtin_type().is_some_and(|b| b.name == "Dialog")
}

/// The Dialogs that `show()` or `show-modal()` is called on, within the component.
/// Only these get their own window: a Dialog that is never shown lays out its buttons in place.
#[allow(clippy::mutable_key_type)]
pub(super) fn collect_shown_dialogs(component: &Rc<Component>) -> HashSet<ByAddress<ElementRc>> {
    let mut shown = HashSet::new();
    recurse_elem_including_sub_components_no_borrow(component, &(), &mut |elem, _| {
        visit_element_expressions(elem, |exp, _, _| {
            exp.visit_recursive(&mut |e| {
                if let Expression::FunctionCall { function, arguments, .. } = e
                    && matches!(
                        function,
                        crate::expression_tree::Callable::Builtin(
                            BuiltinFunction::ShowDialog | BuiltinFunction::ShowDialogModal
                        )
                    )
                    && let [Expression::ElementReference(dialog), ..] = arguments.as_slice()
                    && let Some(dialog) = dialog.upgrade()
                {
                    shown.insert(ByAddress(dialog));
                }
            });
        });
    });
    shown
}

/// Lower a `Dialog` declared within another component into its own component,
/// which is only instantiated while shown with `show()` or `show-modal()`.
/// Unlike a PopupWindow, the Dialog stays a Dialog, so that its buttons get laid out.
pub(super) fn lower_dialog(
    dialog_element: &ElementRc,
    parent_element: Option<&ElementRc>,
    diag: &mut BuildDiagnostics,
) {
    let parent_component = dialog_element.borrow().enclosing_component.upgrade().unwrap();
    let Some(parent_element) =
        parent_element.filter(|_| !Rc::ptr_eq(&parent_component.root_element, dialog_element))
    else {
        // The root of a repeated or conditional sub-component
        diag.push_error(
            "'Dialog' cannot be directly repeated or conditional: wrap it in another element"
                .into(),
            &*dialog_element.borrow(),
        );
        return;
    };

    remove_lowered_element(dialog_element, parent_element);
    parent_element.borrow_mut().has_sub_window_child = true;

    let dialog_comp = Rc::new(Component {
        root_element: dialog_element.clone(),
        parent_element: RefCell::new(Rc::downgrade(parent_element)),
        ..Component::default()
    });

    let weak = Rc::downgrade(&dialog_comp);
    recurse_elem(&dialog_comp.root_element, &(), &mut |e, _| {
        e.borrow_mut().enclosing_component = weak.clone()
    });

    let origin = detach_root_position(&dialog_comp, "dialog");

    check_no_reference_to_sub_window(dialog_element, &parent_component, &weak, &origin, diag);
    check_dialog_functions_from_outside(dialog_element, &parent_component, diag);
    check_dialog_not_shown_from_inside(&dialog_comp, diag);

    crate::passes::focus_handling::call_focus_on_init(&dialog_comp);

    parent_component.sub_windows.borrow_mut().push(SubWindow {
        component: dialog_comp,
        parent_element: parent_element.clone(),
        kind: SubWindowKind::Dialog,
    });
}

fn is_dialog_function(f: &crate::expression_tree::Callable) -> bool {
    matches!(
        f,
        crate::expression_tree::Callable::Builtin(
            BuiltinFunction::ShowDialog
                | BuiltinFunction::ShowDialogModal
                | BuiltinFunction::HideDialog
        )
    )
}

/// The enclosing component can only call `show()`, `show-modal()` and `hide()` on a Dialog it declares,
/// because the Dialog only exists while it's shown.
fn check_dialog_functions_from_outside(
    dialog_element: &ElementRc,
    parent_component: &Rc<Component>,
    diag: &mut BuildDiagnostics,
) {
    fn check(
        expr: &Expression,
        dialog_element: &ElementRc,
        span: &SourceLocation,
        diag: &mut BuildDiagnostics,
    ) {
        let is_dialog =
            |e: &ElementWeak| e.upgrade().is_some_and(|e| Rc::ptr_eq(&e, dialog_element));
        match expr {
            Expression::FunctionCall { function, arguments, .. }
                if is_dialog_function(function)
                    && matches!(arguments.as_slice(), [Expression::ElementReference(e), ..] if is_dialog(e)) =>
            {
                arguments[1..].iter().for_each(|a| check(a, dialog_element, span, diag))
            }
            Expression::ElementReference(e) if is_dialog(e) => {
                diag.push_error(
                    "Only show(), show-modal() and hide() can be called on a Dialog from the enclosing component".into(),
                    span,
                );
            }
            Expression::FunctionCall { source_location: Some(location), .. } => {
                expr.visit(|e| check(e, dialog_element, location, diag))
            }
            _ => expr.visit(|e| check(e, dialog_element, span, diag)),
        }
    }
    recurse_elem_including_sub_components_no_borrow(parent_component, &(), &mut |elem, _| {
        let span = elem.borrow().to_source_location();
        visit_element_expressions(elem, |exp, _, _| check(exp, dialog_element, &span, diag));
    });
}

/// A Dialog can't show itself: it only exists while it's shown.
pub(super) fn check_dialog_not_shown_from_inside(
    dialog_component: &Rc<Component>,
    diag: &mut BuildDiagnostics,
) {
    let root = &dialog_component.root_element;
    recurse_elem_no_borrow(root, &(), &mut |elem, _| {
        visit_element_expressions(elem, |exp, _, _| {
            exp.visit_recursive(&mut |e| {
                if let Expression::FunctionCall { function, arguments, source_location } = e
                    && matches!(
                        function,
                        crate::expression_tree::Callable::Builtin(
                            BuiltinFunction::ShowDialog | BuiltinFunction::ShowDialogModal
                        )
                    )
                    && matches!(arguments.as_slice(), [Expression::ElementReference(e), ..] if e.upgrade().is_some_and(|e| Rc::ptr_eq(&e, root)))
                {
                    diag.push_error(
                        "A Dialog cannot show itself, call 'show()' or 'show-modal()' from the component that declares it".into(),
                        source_location,
                    );
                }
            });
        });
    });
}

/// Makes the button's `clicked` call the dialog's `forward_to` callback.
/// With `hide`, it then hides the dialog, like `QDialog::accept()` and `QDialog::reject()`.
fn connect_clicked(
    dialog_element: &ElementRc,
    button: &ElementRc,
    forward_to: Option<SmolStr>,
    hide: bool,
) {
    if forward_to.is_none() && !hide {
        return;
    }
    let clicked = SmolStr::new_static("clicked");
    if !matches!(
        button.borrow().lookup_property(&clicked, PropertyLookupMode::ComponentLocal).property_type,
        Type::Callback(_)
    ) {
        return;
    }
    let make_code = |old: Expression| {
        let mut code = vec![];
        if !matches!(old, Expression::Invalid) {
            code.push(old);
        }
        if let Some(forward_to) = forward_to {
            code.push(Expression::FunctionCall {
                function: Callable::Callback(NamedReference::new(dialog_element, forward_to)),
                arguments: vec![],
                source_location: None,
            });
        }
        if hide {
            code.push(Expression::FunctionCall {
                function: Callable::Builtin(BuiltinFunction::HideDialog),
                arguments: vec![Expression::ElementReference(Rc::downgrade(dialog_element))],
                source_location: None,
            });
        }
        Expression::CodeBlock(code)
    };
    let code = make_code(handler_expression(button, &clicked).unwrap_or_default());
    let mut button = button.borrow_mut();
    if let Some(mut binding) = button.binding_mut(&clicked) {
        binding.expression = code;
    } else {
        button.set_binding(clicked, code.into());
    }
}

/// The code that runs the handler of `element`'s callback `name`, wherever it's set:
/// on the element, on a callback it's linked to, or within the element's base component.
fn handler_expression(element: &ElementRc, name: &SmolStr) -> Option<Expression> {
    let linked = match element.borrow().binding(name) {
        Some(binding) if !matches!(binding.value_expression(), Expression::Invalid) => {
            return Some(binding.expression.clone());
        }
        Some(binding) => binding
            .two_way_bindings
            .iter()
            .filter_map(|link| match link {
                TwoWayBinding::Property { property, .. } => Some(property.clone()),
                TwoWayBinding::ModelData { .. } => None,
            })
            .collect(),
        None => Vec::new(),
    };
    if let Some(handler) =
        linked.iter().find_map(|link| handler_expression(&link.element(), link.name()))
    {
        return Some(handler);
    }

    let ElementType::Component(base) = element.borrow().base_type.clone() else { return None };
    let base_root = base.root_element.clone();
    let handler = handler_expression(&base_root, name)?;
    // The handler refers to the elements of the base component, so it needs a callback there.
    let ty =
        base_root.borrow().lookup_property(name, PropertyLookupMode::InternalName).property_type;
    let Type::Callback(signature) = &ty else { return None };
    let arguments = signature
        .args
        .iter()
        .enumerate()
        .map(|(index, ty)| Expression::FunctionParameterReference { index, ty: ty.clone() })
        .collect();
    let inherited = create_new_prop(&base_root, format_smolstr!("inherited-{name}"), ty.clone());
    base_root.borrow_mut().set_binding(inherited.name().clone(), handler.into());
    Some(Expression::FunctionCall {
        function: Callable::Callback(NamedReference::new(element, inherited.name().clone())),
        arguments,
        source_location: None,
    })
}

/// Lay out the main widget of a `Dialog` or `DialogLayout` and its buttons, in the platform's button order.
/// Only the root `Dialog` of a component forwards its buttons to `<kind>-clicked` callbacks and hides on accept or reject.
/// Before edition 1.20, one shown from native code doesn't hide.
pub fn lower_dialog_layout(
    dialog_element: &ElementRc,
    style_metrics: &Rc<Component>,
    is_dialog_layout: bool,
    diag: &mut BuildDiagnostics,
) {
    let element_name = if is_dialog_layout { "DialogLayout" } else { "Dialog" };
    const ACCEPT: &str = "accept";
    const REJECT: &str = "reject";
    const APPLY: &str = "apply";
    const RESET: &str = "reset";
    const HELP: &str = "help";
    let mut grid = GridLayout {
        elems: Default::default(),
        geometry: Box::new(LayoutGeometry::new(dialog_element)),
        dialog_button_roles: None,
        uses_auto: true,
        column_count: None,
    };
    let metrics = &style_metrics.root_element;
    grid.geometry
        .padding
        .bottom
        .get_or_insert(NamedReference::new(metrics, SmolStr::new_static("layout-padding")));
    grid.geometry
        .padding
        .top
        .get_or_insert(NamedReference::new(metrics, SmolStr::new_static("layout-padding")));
    grid.geometry
        .padding
        .left
        .get_or_insert(NamedReference::new(metrics, SmolStr::new_static("layout-padding")));
    grid.geometry
        .padding
        .right
        .get_or_insert(NamedReference::new(metrics, SmolStr::new_static("layout-padding")));
    grid.geometry
        .spacing
        .horizontal
        .get_or_insert(NamedReference::new(metrics, SmolStr::new_static("layout-spacing")));
    grid.geometry
        .spacing
        .vertical
        .get_or_insert(NamedReference::new(metrics, SmolStr::new_static("layout-spacing")));

    let layout_organized_data_prop = create_new_prop(
        dialog_element,
        SmolStr::new_static("layout-organized-data"),
        Type::ArrayOfU16,
    );
    let layout_cache_prop_h =
        create_new_prop(dialog_element, SmolStr::new_static("layout-cache-h"), Type::ArrayOfCoord);
    let layout_cache_prop_v =
        create_new_prop(dialog_element, SmolStr::new_static("layout-cache-v"), Type::ArrayOfCoord);
    let layout_info_prop_h = create_new_prop(
        dialog_element,
        SmolStr::new_static("layoutinfo-h"),
        layout_info_type().into(),
    );
    let layout_info_prop_v = create_new_prop(
        dialog_element,
        SmolStr::new_static("layoutinfo-v"),
        layout_info_type().into(),
    );

    let enclosing_component = dialog_element.borrow().enclosing_component.upgrade().unwrap();
    let is_root =
        !is_dialog_layout && Rc::ptr_eq(dialog_element, &enclosing_component.root_element);
    let buttons_hide = is_root
        && (enclosing_component.is_dialog_sub_window()
            || dialog_element.borrow().edition_from(SlintEdition::V1_20));
    let mut main_widget = None;
    let mut reject_buttons = Vec::new();
    let mut cancel_button = None;
    let mut button_roles = Vec::new();
    let mut seen_buttons = HashSet::new();
    let mut num_cached_items: usize = 0;
    let layout_children = std::mem::take(&mut dialog_element.borrow_mut().children);
    for layout_child in &layout_children {
        let is_tooltip = layout_child
            .borrow()
            .builtin_type()
            .is_some_and(|b| matches!(b.name.as_str(), "Tooltip" | "TooltipArea"));
        if is_tooltip {
            continue;
        }
        // The dialog's `<kind>-clicked` callback that the button's `clicked` calls
        let mut forward_clicked = None;
        let dialog_button_role_binding =
            layout_child.borrow_mut().take_binding("dialog-button-role");
        let is_button = if let Some(role_binding) = dialog_button_role_binding {
            if let Expression::EnumerationValue(val) = role_binding.expression.ignore_debug_hooks()
            {
                let en = &val.enumeration;
                debug_assert_eq!(en.name, "DialogButtonRole");
                button_roles.push(en.values[val.value].clone());
                if val.value == 0 {
                    diag.push_error(
                        "The `dialog-button-role` cannot be set explicitly to none".into(),
                        &role_binding,
                    );
                }
            } else {
                diag.push_error(
                    "The `dialog-button-role` property must be known at compile-time".into(),
                    &role_binding,
                );
            }
            if crate::passes::lower_layout::is_standard_button(&layout_child.borrow()) {
                diag.push_warning(
                    "'dialog-button-role' overrides the role that a 'StandardButton' gets from its 'kind': remove it, or use a 'Button' for a custom role".into(),
                    &role_binding,
                );
            }
            true
        } else if crate::passes::lower_layout::is_standard_button(&layout_child.borrow()) {
            // layout_child is a StandardButton
            match layout_child.borrow().binding("kind") {
                None => diag.push_error(
                    format!(
                        "The `kind` property of the StandardButton in a {element_name} must be set"
                    ),
                    &*layout_child.borrow(),
                ),
                Some(binding) => {
                    if let Expression::EnumerationValue(val) =
                        binding.expression.ignore_debug_hooks()
                    {
                        let en = &val.enumeration;
                        debug_assert_eq!(en.name, "StandardButtonKind");
                        let kind = &en.values[val.value];
                        let role = match kind.as_str() {
                            "ok" | "yes" | "retry" | "ignore" => ACCEPT,
                            "cancel" | "close" | "no" | "abort" => REJECT,
                            "apply" => APPLY,
                            "reset" => RESET,
                            "help" => HELP,
                            _ => unreachable!(),
                        };
                        button_roles.push(role.into());
                        if kind == "cancel" {
                            cancel_button = Some(layout_child.clone());
                        }
                        if !seen_buttons.insert(val.value) {
                            diag.push_error(format!("Duplicated `kind`: There are two StandardButton in this {element_name} with the same kind"), &*binding);
                        } else if is_root {
                            let clicked_ty = layout_child
                                .borrow()
                                .lookup_property("clicked", PropertyLookupMode::ComponentLocal)
                                .property_type;
                            if matches!(&clicked_ty, Type::Callback { .. })
                                && layout_child.borrow().binding("clicked").is_none_or(|c| {
                                    matches!(c.value_expression(), Expression::Invalid)
                                })
                            {
                                let name = format_smolstr!("{}-clicked", kind);
                                dialog_element
                                    .borrow_mut()
                                    .property_declarations
                                    .entry(name.clone())
                                    .or_insert_with(|| PropertyDeclaration {
                                        property_type: clicked_ty,
                                        node: None,
                                        expose_in_public_api: true,
                                        is_alias: None,
                                        visibility: PropertyVisibility::InOut,
                                        pure: None,
                                        shadowed_name: None,
                                        shadowable: false,
                                        testable: false,
                                        moved_from: None,
                                        deprecated: None,
                                        synthesized: false,
                                    });
                                forward_clicked = Some(name);
                            }
                        }
                    } else {
                        diag.push_error(
                            format!("The `kind` property of the StandardButton in a {element_name} must be known at compile-time"),
                            &*binding,
                        );
                    }
                }
            }
            true
        } else {
            false
        };

        if is_button {
            connect_clicked(
                dialog_element,
                layout_child,
                forward_clicked,
                buttons_hide && button_roles.last().is_some_and(|r| r == ACCEPT || r == REJECT),
            );
        }
        if is_button && button_roles.last().is_some_and(|r| r == REJECT) {
            reject_buttons.push(layout_child.clone());
        }
        if is_button {
            grid.add_element_with_coord(
                layout_child,
                (1, button_roles.len() as u16),
                (1, 1),
                &layout_cache_prop_h,
                &layout_cache_prop_v,
                &layout_organized_data_prop,
                diag,
                &mut num_cached_items,
            );
        } else if main_widget.is_some() {
            diag.push_error(
                format!(
                    "A {element_name} can have only one child element that is not a StandardButton"
                ),
                &*layout_child.borrow(),
            );
        } else {
            main_widget = Some(layout_child.clone())
        }
    }
    dialog_element.borrow_mut().children = layout_children;

    // Like QMessageBox, don't guess between several buttons.
    let reject_button =
        cancel_button.or_else(|| reject_buttons.pop().filter(|_| reject_buttons.is_empty()));
    if buttons_hide
        && let Some(reject_button) = reject_button
        && matches!(
            reject_button
                .borrow()
                .lookup_property("clicked", PropertyLookupMode::ComponentLocal)
                .property_type,
            Type::Callback(_)
        )
        && !dialog_element.borrow().is_binding_set("rejected", false)
    {
        let click = Expression::CodeBlock(vec![Expression::FunctionCall {
            function: Callable::Callback(NamedReference::new(
                &reject_button,
                SmolStr::new_static("clicked"),
            )),
            arguments: vec![],
            source_location: None,
        }]);
        dialog_element.borrow_mut().set_binding(SmolStr::new_static("rejected"), click.into());

        let enabled = SmolStr::new_static("enabled");
        let has_enabled = reject_button
            .borrow()
            .lookup_property(&enabled, PropertyLookupMode::ComponentLocal)
            .property_type
            == Type::Bool;
        if has_enabled {
            let disabled = Expression::UnaryOp {
                sub: Box::new(Expression::PropertyReference(NamedReference::new(
                    &reject_button,
                    enabled,
                ))),
                op: '!',
            };
            dialog_element
                .borrow_mut()
                .set_binding(SmolStr::new_static("reject-disabled"), disabled.into());
        }
    }

    if let Some(main_widget) = main_widget {
        grid.add_element_with_coord(
            &main_widget,
            (0, 0),
            (1, button_roles.len() as u16 + 1),
            &layout_cache_prop_h,
            &layout_cache_prop_v,
            &layout_organized_data_prop,
            diag,
            &mut num_cached_items,
        );
    } else {
        diag.push_error(
            format!("A {element_name} must have a single child element that is not StandardButton"),
            &*dialog_element.borrow(),
        );
    }
    grid.dialog_button_roles = Some(button_roles);

    let span = dialog_element.borrow().to_source_location();
    layout_organized_data_prop.element().borrow_mut().set_binding(
        layout_organized_data_prop.name().clone(),
        BindingExpression::new_with_span(
            Expression::OrganizeGridLayout(grid.clone()),
            span.clone(),
        ),
    );
    layout_cache_prop_h.element().borrow_mut().set_binding(
        layout_cache_prop_h.name().clone(),
        BindingExpression::new_with_span(
            Expression::SolveGridLayout {
                layout_organized_data_prop: layout_organized_data_prop.clone(),
                layout: grid.clone(),
                orientation: Orientation::Horizontal,
            },
            span.clone(),
        ),
    );
    layout_cache_prop_v.element().borrow_mut().set_binding(
        layout_cache_prop_v.name().clone(),
        BindingExpression::new_with_span(
            Expression::SolveGridLayout {
                layout_organized_data_prop: layout_organized_data_prop.clone(),
                layout: grid.clone(),
                orientation: Orientation::Vertical,
            },
            span.clone(),
        ),
    );
    layout_info_prop_h.element().borrow_mut().set_binding(
        layout_info_prop_h.name().clone(),
        BindingExpression::new_with_span(
            Expression::ComputeGridLayoutInfo {
                layout_organized_data_prop: layout_organized_data_prop.clone(),
                layout: grid.clone(),
                orientation: Orientation::Horizontal,
                cross_axis_size: None,
            },
            span.clone(),
        ),
    );
    layout_info_prop_v.element().borrow_mut().set_binding(
        layout_info_prop_v.name().clone(),
        BindingExpression::new_with_span(
            Expression::ComputeGridLayoutInfo {
                layout_organized_data_prop: layout_organized_data_prop.clone(),
                layout: grid.clone(),
                orientation: Orientation::Vertical,
                cross_axis_size: None,
            },
            span,
        ),
    );
    dialog_element.borrow_mut().layout_info_prop = Some((layout_info_prop_h, layout_info_prop_v));
    for d in dialog_element.borrow_mut().debug.iter_mut() {
        d.layout = Some(Layout::GridLayout(grid.clone()));
    }
}
