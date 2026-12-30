// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

//! Pass that create a state property, and change all the binding to depend on that property

use crate::diagnostics::BuildDiagnostics;
use crate::diagnostics::SourceLocation;
use crate::diagnostics::Spanned;
use crate::element_type::{ElementType, PropertyLookupMode};
use crate::expression_tree::*;
use crate::expression_types::Unit;
use crate::langtype::Type;
use crate::object_tree::forward_inherited_expression::{
    ForwardedReferenceCache, InheritedExpression, follow_two_way_bindings,
    forward_inherited_expression, rebase_expression_to_instance,
};
use crate::object_tree::*;
use crate::project_file::SlintEdition;
use crate::symbol_counters::SymbolCounters;
use crate::typeregister::TypeRegister;
use smol_str::SmolStr;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

pub fn lower_states(
    component: &Rc<Component>,
    tr: &TypeRegister,
    symbol_counters: &SymbolCounters,
    forwarded_references: &mut ForwardedReferenceCache,
    diag: &mut BuildDiagnostics,
) {
    // Before edition 1.19, a property that only some states set takes its type's default, such
    // as 0px, while none of them applies (#8852). Marking the binding `from_state` makes the
    // passes that supply a default fill that fallback instead.
    let keep_default_value = component.root_element.borrow().edition_from(SlintEdition::V1_19);
    let state_info_type =
        crate::typeregister::builtin_structs::get(&crate::langtype::BuiltinStruct::StateInfo)
            .into();
    recurse_elem(&component.root_element, &(), &mut |elem, _| {
        lower_state_in_element(
            elem,
            &state_info_type,
            tr,
            symbol_counters,
            forwarded_references,
            keep_default_value,
            diag,
        )
    });
}

fn lower_state_in_element(
    root_element: &ElementRc,
    state_info_type: &Type,
    tr: &TypeRegister,
    symbol_counters: &SymbolCounters,
    forwarded_references: &mut ForwardedReferenceCache,
    keep_default_value: bool,
    diag: &mut BuildDiagnostics,
) {
    if root_element.borrow().states.is_empty() {
        return;
    }
    let has_transitions = !root_element.borrow().transitions.is_empty();
    let state_property_nr = crate::layout::create_new_prop(
        root_element,
        SmolStr::new_static("state"),
        if has_transitions { state_info_type.clone() } else { Type::Int32 },
    );
    let state_property = Expression::PropertyReference(state_property_nr.clone());
    let state_property_ref = if has_transitions {
        Expression::StructFieldAccess {
            base: Box::new(state_property.clone()),
            name: "current-state".into(),
        }
    } else {
        state_property.clone()
    };
    let mut affected_properties = HashSet::new();
    // Maps State name string -> integer id
    let mut states_id = HashMap::new();
    let mut state_properties = HashMap::<i32, HashSet<NamedReference>>::new();
    let mut state_value = Expression::NumberLiteral(0., Unit::None);
    let states = std::mem::take(&mut root_element.borrow_mut().states);
    for (idx, state) in states.into_iter().enumerate().rev() {
        if let Some(condition) = &state.condition {
            state_value = Expression::Condition {
                condition: Box::new(condition.clone()),
                true_expr: Box::new(Expression::NumberLiteral((idx + 1) as _, Unit::None)),
                false_expr: Box::new(std::mem::take(&mut state_value)),
                source_location: state.selection.clone(),
            };
        }
        for (property_reference, expr, node) in state.property_changes {
            let element = property_reference.element();
            let property_expr = match expression_for_property(
                &element,
                property_reference.name(),
                symbol_counters,
                forwarded_references,
            ) {
                ExpressionForProperty::TwoWayBinding => {
                    diag.push_error(
                    format!("Cannot change the property '{}' in a state because it is initialized with a two-way binding", property_reference.name()),
                    &node
                );
                    continue;
                }
                ExpressionForProperty::Expression(e) => e,
            };
            affected_properties.insert(property_reference.clone());
            state_properties.entry(idx as i32 + 1).or_default().insert(property_reference.clone());
            let new_expr = Expression::Condition {
                condition: Box::new(Expression::BinaryExpression {
                    source_location: None,
                    lhs: Box::new(state_property_ref.clone()),
                    rhs: Box::new(Expression::NumberLiteral((idx + 1) as _, Unit::None)),
                    op: '=',
                }),
                true_expr: Box::new(expr),
                false_expr: Box::new(property_expr),
                source_location: Some(ConditionLocation::StateChange(
                    node.QualifiedName().to_source_location(),
                )),
            };

            let name = property_reference.name();
            if let Some(cell) = element.borrow().binding_cell_including_synthetic(name) {
                // A synthetic hook is upgraded in place; a real binding's hook survives inside
                // `property_expr` (the false-branch of `new_expr`), so replacing it is correct.
                let mut cell = cell.borrow_mut();
                if !cell.has_binding() {
                    cell.from_state = keep_default_value;
                    cell.priority = 1;
                    cell.from_source = true;
                }
                cell.set_value_expression(new_expr);
            } else {
                let mut r = BindingExpression::from(new_expr);
                r.priority = 1;
                r.from_state = keep_default_value;
                r.from_source = true;
                element.borrow_mut().set_binding(name.clone(), r);
            }
        }
        states_id.insert(state.id, idx as i32 + 1);
    }

    root_element.borrow_mut().set_binding(state_property_nr.name().clone(), state_value.into());

    lower_transitions_in_element(
        root_element,
        state_property,
        states_id,
        affected_properties,
        state_properties,
        tr,
        diag,
    );
}

fn lower_transitions_in_element(
    elem: &ElementRc,
    state_property: Expression,
    states_id: HashMap<SmolStr, i32>,
    affected_properties: HashSet<NamedReference>,
    state_properties: HashMap<i32, HashSet<NamedReference>>,
    tr: &TypeRegister,
    diag: &mut BuildDiagnostics,
) {
    let transitions = std::mem::take(&mut elem.borrow_mut().transitions);
    let mut props =
        HashMap::<NamedReference, (SourceLocation, Vec<TransitionPropertyAnimation>)>::new();
    let mut catch_alls = Vec::new();
    for transition in transitions {
        let state = *states_id.get(&transition.state_id).unwrap_or_else(|| {
            diag.push_error(
                format!("State '{}' does not exist", transition.state_id),
                transition
                    .node
                    .DeclaredIdentifier()
                    .as_ref()
                    .map(|x| x as &dyn Spanned)
                    .unwrap_or(&transition.node as &dyn Spanned),
            );
            &0
        });

        for (p, span, animation) in transition.property_animations {
            if !affected_properties.contains(&p) {
                diag.push_error(
                    "The property is not changed as part of this transition".into(),
                    &span,
                );
                continue;
            }

            let t = TransitionPropertyAnimation {
                state_id: state,
                direction: transition.direction,
                animation,
            };
            props.entry(p).or_insert_with(|| (span.clone(), Vec::new())).1.push(t);
        }

        if let Some((span, animation)) = transition.catch_all_property_animation {
            catch_alls.push((state, transition.direction, span, animation));
        }
    }

    // Appended after all named animations, because the first matching animation wins
    for (state, direction, span, animation) in catch_alls {
        let Some(changed_properties) = state_properties.get(&state) else { continue };
        for p in changed_properties {
            if !matches!(tr.property_animation_type_for_property(p.ty()), ElementType::Builtin(..))
                || p.element().borrow().binding(p.name()).is_some_and(|b| b.animation.is_some())
            {
                continue;
            }
            let (_, animations) =
                props.entry(p.clone()).or_insert_with(|| (span.clone(), Vec::new()));
            let covered = animations.iter().any(|a| {
                a.state_id == state
                    && (a.direction == direction || a.direction == TransitionDirection::InOut)
            });
            if !covered {
                animations.push(TransitionPropertyAnimation {
                    state_id: state,
                    direction,
                    animation: deep_clone_animation_element(&animation),
                });
            }
        }
    }
    for (ne, (span, animations)) in props {
        let e = ne.element();
        // We check earlier that the property is in the set of changed properties, so a binding bust have been assigned
        let old_anim = e.borrow().binding_mut(ne.name()).unwrap().animation.replace(
            PropertyAnimation::Transition {
                state_ref: Box::new(state_property.clone()),
                animations,
            },
        );
        if old_anim.is_some() {
            diag.push_error(
                format!(
                    "The property '{}' cannot have transition because it already has an animation",
                    ne.name()
                ),
                &span,
            );
        }
    }
}

enum ExpressionForProperty {
    TwoWayBinding,
    Expression(Expression),
}

/// Return the expression binding currently associated to the given property
fn expression_for_property(
    element: &ElementRc,
    name: &str,
    symbol_counters: &SymbolCounters,
    forwarded_references: &mut ForwardedReferenceCache,
) -> ExpressionForProperty {
    let local_binding = element
        .borrow()
        .binding(name)
        .map(|binding| (!binding.two_way_bindings.is_empty(), binding.expression.clone()));
    if let Some((is_two_way_binding, expression)) = local_binding {
        if !matches!(expression, Expression::Invalid) {
            return ExpressionForProperty::Expression(expression);
        }
        if is_two_way_binding {
            return linked_expression(
                element,
                element,
                name,
                symbol_counters,
                forwarded_references,
            );
        }
    }

    match forward_inherited_expression(element, name, symbol_counters, forwarded_references) {
        InheritedExpression::Expression(expression) => {
            return ExpressionForProperty::Expression(expression);
        }
        InheritedExpression::TwoWayBinding(base_root) => {
            return linked_expression(
                element,
                &base_root,
                name,
                symbol_counters,
                forwarded_references,
            );
        }
        InheritedExpression::Unbound => {}
    }

    let expression =
        super::materialize_fake_properties::initialize(element, name).unwrap_or_else(|| {
            Expression::default_value_for_type(
                &element
                    .borrow()
                    .lookup_property(name, PropertyLookupMode::InternalName)
                    .property_type,
            )
        });

    ExpressionForProperty::Expression(expression)
}

/// The value of a property that a two-way binding on `source` initializes.
///
/// The two ends of the binding become one property, so that value is what the other end is bound
/// to (#1950). `source` is the element the binding is on: the element itself, or the root of a
/// base component, whose expression is then rebased onto `element`.
fn linked_expression(
    element: &ElementRc,
    source: &ElementRc,
    name: &str,
    symbol_counters: &SymbolCounters,
    forwarded_references: &mut ForwardedReferenceCache,
) -> ExpressionForProperty {
    let Some(linked) = follow_two_way_bindings(source, name) else {
        return ExpressionForProperty::TwoWayBinding;
    };
    let ExpressionForProperty::Expression(mut expression) = expression_for_property(
        &linked.element(),
        linked.name(),
        symbol_counters,
        forwarded_references,
    ) else {
        return ExpressionForProperty::TwoWayBinding;
    };
    if !Rc::ptr_eq(source, element) {
        rebase_expression_to_instance(
            &mut expression,
            source,
            element,
            symbol_counters,
            forwarded_references,
        );
    }
    ExpressionForProperty::Expression(expression)
}
