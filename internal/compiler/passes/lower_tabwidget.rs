// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

// cSpell: ignore tabwidget

//! This pass lowers the TabWidget to create the tabbar.
//!
//! Must be done before inlining and many other passes because the lowered code must
//! be further inlined as it may expand to a native widget that needs inlining

use crate::diagnostics::BuildDiagnostics;
use crate::element_type::ElementType;
use crate::expression_tree::{BindingExpression, Expression, NamedReference};
use crate::expression_types::{MinMaxOp, Unit};
use crate::langtype::Type;
use crate::object_tree::*;
use smol_str::{SmolStr, format_smolstr};
use std::collections::HashSet;
use std::rc::Rc;

pub async fn lower_tabwidget(
    doc: &Document,
    type_loader: &mut crate::typeloader::TypeLoader,
    diag: &mut BuildDiagnostics,
) {
    // Collect before lowering: lowering rewrites base_type, which would hide
    // other TabWidget elements from builtin_type() (an instance and the style
    // wrapper both match). Dedup a sub-component root visited more than once.
    // The empty check below also avoids loading std-widgets.slint when unused.
    let mut seen = HashSet::new();
    let mut tab_widgets = Vec::new();
    doc.visit_all_used_components(|component| {
        error_on_slot_in_inner_builtin(component, &["TabWidget"], diag);
        recurse_elem_including_sub_components_no_borrow(component, &(), &mut |elem, _| {
            if matches!(&elem.borrow().builtin_type(), Some(b) if b.name == "TabWidget")
                && seen.insert(Rc::as_ptr(elem))
            {
                tab_widgets.push(elem.clone());
            }
        })
    });

    if tab_widgets.is_empty() {
        return;
    }

    // If an element's base is itself a collected TabWidget that already has its own Tab
    // children (e.g. `component Xyz inherits TabWidget { Tab { ... } }`), it's just
    // instantiating Xyz rather than defining new Tabs, so skip lowering it here. Lowering it
    // too would overwrite its base_type and lose the Tabs already lowered on Xyz (issue
    // #8394); leaving it alone lets inlining pull Xyz's own Tabs in later.
    //
    // Any Tab children or an `orientation` override set directly at such an instantiation
    // site can't be folded into the base, since that would mean moving elements across
    // component boundaries. Diagnose both cases instead of silently dropping or ignoring them.
    let tab_widgets: Vec<_> = tab_widgets
        .into_iter()
        .filter(|elem| {
            if !base_chain_declares_children(&elem.borrow().base_type, &seen) {
                return true;
            }
            if !elem.borrow().children.is_empty() {
                diag.push_error(
                    "Cannot add Tab elements when instantiating a TabWidget subclass that already declares its own Tab; declare them on the subclass instead".to_owned(),
                    &*elem.borrow(),
                );
            }
            if let Some(orientation) = elem.borrow().binding("orientation") {
                diag.push_error(
                    "Cannot set orientation when instantiating a TabWidget subclass that already declares its own Tab; declare it on the subclass instead".to_owned(),
                    &orientation.span,
                );
            }
            false
        })
        .collect();

    // Ignore import errors
    let mut build_diags_to_ignore = BuildDiagnostics::default();
    let tabwidget_impl = type_loader
        .import_component("std-widgets-impl.slint", "TabWidgetImpl", &mut build_diags_to_ignore)
        .await
        .expect("can't load TabWidgetImpl from std-widgets-impl.slint");
    let tab_impl = type_loader
        .import_component("std-widgets-impl.slint", "TabImpl", &mut build_diags_to_ignore)
        .await
        .expect("can't load TabImpl from std-widgets-impl.slint");
    let tabbar_horizontal_impl = type_loader
        .import_component(
            "std-widgets-impl.slint",
            "TabBarHorizontalImpl",
            &mut build_diags_to_ignore,
        )
        .await
        .expect("can't load TabBarHorizontalImpl from std-widgets-impl.slint");
    let tabbar_vertical_impl = type_loader
        .import_component(
            "std-widgets-impl.slint",
            "TabBarVerticalImpl",
            &mut build_diags_to_ignore,
        )
        .await
        .expect("can't load TabBarVerticalImpl from std-widgets-impl.slint");
    let empty_type = type_loader.global_type_registry.borrow().empty_type();

    for elem in &tab_widgets {
        process_tabwidget(
            elem,
            ElementType::Component(tabwidget_impl.clone()),
            ElementType::Component(tab_impl.clone()),
            ElementType::Component(tabbar_horizontal_impl.clone()),
            ElementType::Component(tabbar_vertical_impl.clone()),
            &empty_type,
            diag,
        );
    }
}

fn process_tabwidget(
    elem: &ElementRc,
    tabwidget_impl: ElementType,
    tab_impl: ElementType,
    tabbar_horizontal_impl: ElementType,
    tabbar_vertical_impl: ElementType,
    empty_type: &ElementType,
    diag: &mut BuildDiagnostics,
) {
    elem.borrow_mut().base_type = tabwidget_impl;
    let (timers, mut children): (Vec<_>, Vec<_>) = std::mem::take(&mut elem.borrow_mut().children)
        .into_iter()
        .partition(|child| {
            matches!(&child.borrow().base_type, ElementType::Builtin(b) if b.name == "Timer")
        });
    let num_tabs = children.len();
    let mut tabs = Vec::new();
    let mut tab_contents = Vec::new();
    for child in &mut children {
        error_on_slot_default(child, "TabWidget", diag);
        if child.borrow().repeated.is_some() {
            diag.push_error(
                "dynamic tabs ('if' or 'for') are currently not supported".into(),
                &*child.borrow(),
            );
            continue;
        }
        if child.borrow().base_type.to_string() != "Tab" {
            assert!(diag.has_errors());
            continue;
        }
        let index = tabs.len();
        {
            let mut child = child.borrow_mut();
            child.base_type = empty_type.clone();
            child.property_declarations.insert(SmolStr::new_static("title"), Type::String.into());
            child.property_declarations.insert(SmolStr::new_static("enabled"), Type::Bool.into());
            child.set_binding_if_not_set(SmolStr::new_static("enabled"), || {
                Expression::BoolLiteral(true)
            });
        }
        set_geometry_prop(elem, child, "x", diag);
        set_geometry_prop(elem, child, "y", diag);
        set_geometry_prop(elem, child, "width", diag);
        set_geometry_prop(elem, child, "height", diag);
        let condition = Expression::BinaryExpression {
            lhs: Expression::PropertyReference(NamedReference::new(
                elem,
                SmolStr::new_static("current-index"),
            ))
            .into(),
            rhs: Expression::NumberLiteral(index as _, Unit::None).into(),
            op: '=',
            source_location: None,
        };
        let old = child.borrow_mut().set_binding(SmolStr::new_static("visible"), condition.into());
        if let Some(old) = old {
            diag.push_error(
                "The property 'visible' cannot be set for Tabs inside a TabWidget".to_owned(),
                &old,
            );
        }
        let role = crate::typeregister::BUILTIN
            .enums
            .AccessibleRole
            .clone()
            .try_value_from_string("tab-panel")
            .unwrap();
        let old = child.borrow_mut().set_binding(
            SmolStr::new_static("accessible-role"),
            Expression::EnumerationValue(role).into(),
        );
        if let Some(old) = old {
            diag.push_error(
                "The property 'accessible-role' cannot be set for Tabs inside a TabWidget"
                    .to_owned(),
                &old,
            );
        }
        let title_ref =
            Expression::PropertyReference(NamedReference::new(child, "title".into())).into();
        let old = child.borrow_mut().set_binding("accessible-label".into(), title_ref);
        if let Some(old) = old {
            diag.push_error(
                "The property 'accessible-label' cannot be set for Tabs inside a TabWidget"
                    .to_owned(),
                &old,
            );
        }

        let mut tab = Element {
            id: format_smolstr!("{}-tab{}", elem.borrow().id, index),
            base_type: tab_impl.clone(),
            enclosing_component: elem.borrow().enclosing_component.clone(),
            ..Default::default()
        };
        tab.set_binding(
            SmolStr::new_static("title"),
            BindingExpression::new_two_way(
                NamedReference::new(child, SmolStr::new_static("title")).into(),
            ),
        );
        tab.set_binding(
            SmolStr::new_static("enabled"),
            Expression::PropertyReference(NamedReference::new(
                child,
                SmolStr::new_static("enabled"),
            ))
            .into(),
        );
        tab.set_binding(
            SmolStr::new_static("current"),
            BindingExpression::new_two_way(
                NamedReference::new(elem, SmolStr::new_static("current-index")).into(),
            ),
        );
        tab.set_binding(
            SmolStr::new_static("current-focused"),
            BindingExpression::new_two_way(
                NamedReference::new(elem, SmolStr::new_static("current-focused")).into(),
            ),
        );
        tab.set_binding(
            SmolStr::new_static("tab-index"),
            Expression::NumberLiteral(index as _, Unit::None).into(),
        );
        tab.set_binding(
            SmolStr::new_static("num-tabs"),
            Expression::NumberLiteral(num_tabs as _, Unit::None).into(),
        );
        tabs.push(Element::make_rc(tab));
        tab_contents.push(child.clone());
    }

    let tab_enabled = |index: usize| {
        Expression::PropertyReference(NamedReference::new(
            &tab_contents[index],
            SmolStr::new_static("enabled"),
        ))
    };
    let enabled_tabs = Expression::Array {
        element_ty: Type::Bool,
        values: (0..tabs.len()).map(tab_enabled).collect(),
    };
    let previous_enabled_tabs =
        closest_enabled_tab(&tabs, "previous-enabled-tab", &tab_enabled, |index| {
            index.checked_sub(1)
        });
    let next_enabled_tabs = closest_enabled_tab(&tabs, "next-enabled-tab", &tab_enabled, |index| {
        Some(index + 1).filter(|next| *next < tabs.len())
    });

    let mut tabbar_impl = tabbar_horizontal_impl;
    if let Some(orientation) = elem.borrow().binding("orientation") {
        if let Expression::EnumerationValue(val) = orientation.value_expression() {
            if val.value == 1 {
                tabbar_impl = tabbar_vertical_impl;
            }
        } else {
            diag.push_error(
                "The orientation property only supports constants at the moment".into(),
                &orientation.span,
            );
        }
    }
    let tabbar = Element {
        id: format_smolstr!("{}-tabbar", elem.borrow().id),
        base_type: tabbar_impl,
        enclosing_component: elem.borrow().enclosing_component.clone(),
        children: tabs,
        ..Default::default()
    };
    let tabbar = Element::make_rc(tabbar);
    set_tabbar_geometry_prop(elem, &tabbar, "x");
    set_tabbar_geometry_prop(elem, &tabbar, "y");
    set_tabbar_geometry_prop(elem, &tabbar, "width");
    set_tabbar_geometry_prop(elem, &tabbar, "height");
    tabbar.borrow_mut().set_binding(
        SmolStr::new_static("num-tabs"),
        Expression::NumberLiteral(num_tabs as _, Unit::None).into(),
    );
    tabbar.borrow_mut().set_binding(SmolStr::new_static("enabled-tabs"), enabled_tabs.into());
    tabbar
        .borrow_mut()
        .set_binding(SmolStr::new_static("previous-enabled-tabs"), previous_enabled_tabs.into());
    tabbar
        .borrow_mut()
        .set_binding(SmolStr::new_static("next-enabled-tabs"), next_enabled_tabs.into());
    tabbar.borrow_mut().set_binding(
        SmolStr::new_static("current"),
        BindingExpression::new_two_way(
            NamedReference::new(elem, SmolStr::new_static("current-index")).into(),
        ),
    );
    elem.borrow_mut().set_binding(
        SmolStr::new_static("current-focused"),
        BindingExpression::new_two_way(
            NamedReference::new(&tabbar, SmolStr::new_static("current-focused")).into(),
        ),
    );
    elem.borrow_mut().set_binding(
        SmolStr::new_static("tabbar-preferred-width"),
        BindingExpression::new_two_way(
            NamedReference::new(&tabbar, SmolStr::new_static("preferred-width")).into(),
        ),
    );
    elem.borrow_mut().set_binding(
        SmolStr::new_static("tabbar-preferred-height"),
        BindingExpression::new_two_way(
            NamedReference::new(&tabbar, SmolStr::new_static("preferred-height")).into(),
        ),
    );

    if let Some(expr) = children
        .iter()
        .map(|x| {
            Expression::PropertyReference(NamedReference::new(x, SmolStr::new_static("min-width")))
        })
        .reduce(|lhs, rhs| crate::builtin_macros::min_max_expression(lhs, rhs, MinMaxOp::Max))
    {
        elem.borrow_mut().set_binding("content-min-width".into(), expr.into());
    };
    if let Some(expr) = children
        .iter()
        .map(|x| {
            Expression::PropertyReference(NamedReference::new(x, SmolStr::new_static("min-height")))
        })
        .reduce(|lhs, rhs| crate::builtin_macros::min_max_expression(lhs, rhs, MinMaxOp::Max))
    {
        elem.borrow_mut().set_binding("content-min-height".into(), expr.into());
    };

    elem.borrow_mut().children = std::iter::once(tabbar).chain(children).chain(timers).collect();
}

/// Declares `name` on each tab: the index of the closest enabled tab in the direction of
/// `neighbor`, or -1 if there's none. Returns the array of these properties.
fn closest_enabled_tab(
    tabs: &[ElementRc],
    name: &'static str,
    tab_enabled: &impl Fn(usize) -> Expression,
    neighbor: impl Fn(usize) -> Option<usize>,
) -> Expression {
    let int = |value: f64| Expression::Cast {
        from: Expression::NumberLiteral(value, Unit::None).into(),
        to: Type::Int32,
    };
    for index in 0..tabs.len() {
        let value = match neighbor(index) {
            Some(neighbor) => Expression::Condition {
                condition: tab_enabled(neighbor).into(),
                true_expr: int(neighbor as _).into(),
                false_expr: Expression::PropertyReference(NamedReference::new(
                    &tabs[neighbor],
                    SmolStr::new_static(name),
                ))
                .into(),
                source_location: None,
            },
            None => int(-1.),
        };
        let mut tab = tabs[index].borrow_mut();
        tab.property_declarations.insert(SmolStr::new_static(name), Type::Int32.into());
        tab.set_binding(SmolStr::new_static(name), value.into());
    }
    Expression::Array {
        element_ty: Type::Int32,
        values: tabs
            .iter()
            .map(|tab| {
                Expression::PropertyReference(NamedReference::new(tab, SmolStr::new_static(name)))
            })
            .collect(),
    }
}

fn set_geometry_prop(
    tab_widget: &ElementRc,
    content: &ElementRc,
    prop: &str,
    diag: &mut BuildDiagnostics,
) {
    let old = content.borrow_mut().set_binding(
        prop.into(),
        Expression::PropertyReference(NamedReference::new(
            tab_widget,
            format_smolstr!("content-{}", prop),
        ))
        .into(),
    );
    if let Some(old) = old {
        diag.push_error(
            format!("The property '{prop}' cannot be set for Tabs inside a TabWidget"),
            &old,
        );
    }
}

fn set_tabbar_geometry_prop(tab_widget: &ElementRc, tabbar: &ElementRc, prop: &str) {
    tabbar.borrow_mut().set_binding(
        prop.into(),
        Expression::PropertyReference(NamedReference::new(
            tab_widget,
            format_smolstr!("tabbar-{}", prop),
        ))
        .into(),
    );
}
