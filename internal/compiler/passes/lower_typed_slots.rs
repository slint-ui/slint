// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

use crate::diagnostics::BuildDiagnostics;
use crate::element_type::{ElementType, PropertyLookupMode};
use crate::expression_tree::Expression;
use crate::langtype::Type;
use crate::namedreference::NamedReference;
use crate::object_tree::{
    Component, Element, ElementRc, PropertyDeclaration, recurse_elem,
    recurse_elem_including_sub_components, visit_all_expressions, visit_all_named_references,
};
use crate::object_tree::{interfaces, typed_slots};
use crate::parser::normalize_identifier;
use crate::typeregister::TypeRegister;
use by_address::ByAddress;
use smol_str::SmolStr;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::Rc;

pub(super) fn prepare(component: &Rc<Component>, tr: &TypeRegister) {
    recurse_elem(&component.root_element, &(), &mut |element, _| {
        let mut element = element.borrow_mut();
        if element.is_typed_slot {
            let mut declarations = BTreeMap::new();
            let members: Vec<_> = match &element.base_type {
                ElementType::Component(c) if c.is_interface() => {
                    interfaces::declared_members(&c.root_element)
                        .into_iter()
                        .map(|(name, member)| (name, member.declaration))
                        .collect()
                }
                base => {
                    let names = base.property_list().into_iter().map(|(name, _)| name).chain(
                        crate::typeregister::reserved_properties()
                            .map(|(name, ..)| SmolStr::new_static(name)),
                    );
                    names
                        .map(|name| {
                            let member =
                                element.lookup_property(&name, PropertyLookupMode::ComponentLocal);
                            let declaration = PropertyDeclaration {
                                property_type: member.property_type,
                                visibility: member.property_visibility,
                                pure: member.declared_pure,
                                ..Default::default()
                            };
                            (name, declaration)
                        })
                        .collect()
                }
            };
            for (name, mut declaration) in members {
                let internal_name = element
                    .lookup_property(&name, PropertyLookupMode::ComponentLocal)
                    .internal_or_resolved_name();
                if internal_name != name {
                    declaration.shadowed_name = Some(name.clone());
                    element.shadowing_members.insert(name, internal_name.clone());
                }
                declaration.expose_in_public_api = false;
                declarations.insert(internal_name, declaration);
            }
            element.property_declarations = declarations;
            element.base_type = tr.empty_type();
        }
    });
}

pub(super) fn check_content(
    component: &Rc<Component>,
    is_exported_root: bool,
    diag: &mut BuildDiagnostics,
) {
    recurse_elem_including_sub_components(component, &(), &mut |element, _| {
        let element = element.borrow();
        let ElementType::Component(base) = &element.base_type else { return };
        if base.parent_element().is_some() {
            return;
        }
        let enclosing = element.enclosing_component.upgrade().unwrap();
        if std::ptr::eq(&*element, enclosing.root_element.as_ptr())
            && enclosing.parent_element().is_none()
            && !is_exported_root
        {
            return;
        }
        let mut assigned = assigned_slots(&element);
        let mut base = base.clone();
        loop {
            for slot in base.declared_slots.borrow().iter() {
                if slot.is_collection || !slot.is_typed() {
                    continue;
                }
                if assigned.contains(&slot.name)
                    || !base.child_insertion_points.borrow().contains_key(slot.name.as_str())
                {
                    continue;
                }
                let message = typed_slots::missing_typed_slot_message(slot);
                match element.debug.first().and_then(|debug| debug.node.QualifiedName()) {
                    Some(type_name) => diag.push_error(message, &type_name),
                    None => diag.push_error(message, &*element),
                }
                diag.push_note(
                    format!("The slot '{}' is declared here", slot.name),
                    &slot.name_node,
                );
            }
            let next = {
                let root = base.root_element.borrow();
                assigned.extend(assigned_slots(&root));
                match &root.base_type {
                    ElementType::Component(next) => next.clone(),
                    _ => break,
                }
            };
            base = next;
        }
    });
}

fn assigned_slots(element: &Element) -> HashSet<SmolStr> {
    element
        .children
        .iter()
        .filter_map(|child| child.borrow().slot_target.as_deref().map(normalize_identifier))
        .collect()
}

#[allow(clippy::mutable_key_type)]
pub(super) fn lower(component: &Rc<Component>, diag: &mut BuildDiagnostics) {
    fn lower_children(
        parent: &ElementRc,
        mapping: &mut HashMap<NamedReference, NamedReference>,
        replaced: &mut HashMap<ByAddress<ElementRc>, ElementRc>,
        diag: &mut BuildDiagnostics,
    ) {
        let children = std::mem::take(&mut parent.borrow_mut().children);
        let mut result = Vec::new();
        for child in children {
            let base = child.borrow().base_type.clone();
            if let ElementType::Component(base) = base
                && base.parent_element().is_some()
            {
                lower(&base, diag);
            }
            lower_children(&child, mapping, replaced, diag);
            if !child.borrow().is_typed_slot {
                result.push(child);
                continue;
            }
            match replace_typed_slot(&child, mapping, diag) {
                Some(actual) => {
                    replaced.insert(ByAddress(child), actual.clone());
                    result.push(actual);
                }
                None => result.push(child),
            }
        }
        parent.borrow_mut().children = result;
    }

    /// Replace the typed slot `child` with the component supplied for it, or report why it can't be.
    fn replace_typed_slot(
        child: &ElementRc,
        mapping: &mut HashMap<NamedReference, NamedReference>,
        diag: &mut BuildDiagnostics,
    ) -> Option<ElementRc> {
        if child.borrow().children.len() != 1 {
            let name = child.borrow().id.clone();
            diag.push_error(
                format!("Typed slot '{name}' requires exactly one component"),
                &*child.borrow(),
            );
            return None;
        }
        let actual = child.borrow_mut().children.remove(0);
        let declarations = child.borrow().property_declarations.clone();
        for (name, declaration) in declarations {
            let actual_name = actual
                .borrow()
                .lookup_property(
                    declaration.declared_name(&name),
                    PropertyLookupMode::ComponentLocal,
                )
                .internal_or_resolved_name();
            let reference = NamedReference::new(&actual, actual_name.clone());
            mapping.insert(NamedReference::new(child, name.clone()), reference);
            apply_slot_member(child, &name, &actual, actual_name, "typed slot", diag);
        }
        Some(actual)
    }
    let mut mapping = HashMap::new();
    let mut replaced = HashMap::new();
    lower_children(&component.root_element, &mut mapping, &mut replaced, diag);
    visit_all_named_references(component, &mut |reference| {
        if let Some(target) = mapping.get(reference) {
            *reference = target.clone();
        }
    });
    if !replaced.is_empty() {
        visit_all_expressions(component, |expression, _| {
            expression.visit_recursive_mut(&mut |expression| {
                if let Expression::ElementReference(element) = expression
                    && let Some(actual) =
                        element.upgrade().and_then(|e| replaced.get(&ByAddress(e)))
                {
                    *element = Rc::downgrade(actual);
                }
            });
        });
    }
    for sub_window in component.sub_windows.borrow().iter() {
        lower(&sub_window.component, diag);
    }
    for menu in component.menu_item_tree.borrow().iter() {
        lower(menu, diag);
    }
}

pub(super) fn apply_slot_member(
    slot: &ElementRc,
    name: &SmolStr,
    actual: &ElementRc,
    actual_name: SmolStr,
    context: &str,
    diag: &mut BuildDiagnostics,
) {
    let reference = NamedReference::new(actual, actual_name.clone());
    let binding = slot
        .borrow()
        .binding_cell_including_synthetic(name)
        .map(|binding| binding.borrow().clone());
    if let Some(binding) = binding {
        if matches!(reference.ty(), Type::Callback(_))
            && has_callback_handler(&NamedReference::new(slot, name.clone()), &mut HashSet::new())
            && has_callback_handler(&reference, &mut HashSet::new())
        {
            diag.push_error(
                format!(
                    "Callback '{name}' has handlers in both the {context} and its supplied component"
                ),
                &*slot.borrow(),
            );
        }
        let mut target = actual.borrow_mut();
        if let Some(existing) = target.binding_cell_including_synthetic(&actual_name) {
            let mut existing = existing.borrow_mut();
            if binding.priority < existing.priority && binding.has_binding() {
                let mut replacement = binding;
                replacement.merge_with(&existing);
                *existing = replacement;
            } else {
                existing.merge_with(&binding);
            }
        } else {
            target.set_binding(actual_name.clone(), binding);
        }
    }
    if let Some(handlers) = slot.borrow().change_callbacks.get(name) {
        actual
            .borrow_mut()
            .change_callbacks
            .entry(actual_name.clone())
            .or_default()
            .borrow_mut()
            .extend(handlers.borrow().iter().cloned());
    }
    if let Some(analysis) = slot.borrow().property_analysis.borrow().get(name) {
        actual
            .borrow()
            .property_analysis
            .borrow_mut()
            .entry(actual_name)
            .or_default()
            .merge_with_base(analysis);
    }
}

#[allow(clippy::mutable_key_type)]
pub(crate) fn has_callback_handler(
    reference: &NamedReference,
    visited: &mut HashSet<NamedReference>,
) -> bool {
    if !visited.insert(reference.clone()) {
        return false;
    }
    let element = reference.element();
    let element = element.borrow();
    if let Some(binding) = element.binding(reference.name()) {
        if !matches!(binding.value_expression(), Expression::Invalid) {
            return true;
        }
        for alias in &binding.two_way_bindings {
            if let crate::expression_tree::TwoWayBinding::Property { property, .. } = alias
                && has_callback_handler(property, visited)
            {
                return true;
            }
        }
    }
    if let ElementType::Component(base) = &element.base_type {
        return has_callback_handler(
            &NamedReference::new(&base.root_element, reference.name().clone()),
            visited,
        );
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sub_component_ids(source: &str) -> Vec<SmolStr> {
        let mut compiler_config =
            crate::CompilerConfiguration::new(crate::generator::OutputFormat::Llr);
        compiler_config.experimental_features = crate::ExperimentalFeatures::all();
        compiler_config.inline_all_elements = false;
        let mut diag = BuildDiagnostics::default();
        let doc_node = crate::parser::parse(
            source.into(),
            Some(crate::source_path::SourcePath::new("test.slint")),
            None,
            &mut diag,
        );
        let (doc, diag, _) =
            crate::poll_ready(crate::compile_syntax_node(doc_node, diag, compiler_config));
        assert!(!diag.has_errors(), "compile error: {:?}", diag.to_string_vec());
        doc.used_types.borrow().sub_components.iter().map(|c| c.id.clone()).collect()
    }

    #[test]
    fn filled_typed_host_wrappers_stay_sub_components() {
        let ids = sub_component_ids(
            r#"
interface I { in-out property <int> value; }
component Impl { in-out property <int> value: 1; }

component Host {
    out property <int> seen: control.value;
    slot <I> control;
    Rectangle { control { value: 5; } }
}

component Fwd {
    out property <int> seen: h.seen;
    slot <I> inner;
    h := Host { control << inner; }
}

component X { out property <int> seen: h.seen; h := Host { control << Impl { } } }
component Y { out property <int> seen: f.seen; f := Fwd { inner << Impl { } } }

export component App inherits Window {
    out property <int> a: x1.seen;
    out property <int> b: y1.seen;
    x1 := X { }
    x2 := X { }
    y1 := Y { }
}
"#,
        );
        assert!(ids.iter().any(|id| id == "X"), "{ids:?}");
        assert!(ids.iter().any(|id| id == "Y"), "{ids:?}");
    }

    #[test]
    fn derived_host_filling_its_slot_stays_sub_component() {
        let ids = sub_component_ids(
            r#"
interface I { in-out property <int> value; }
component Impl { in-out property <int> value: 1; }

component Host {
    out property <int> seen: control.value;
    slot <I> control;
    Rectangle { control { value: 5; } }
}

component Filled inherits Host { control << Impl { } }

export component App inherits Window {
    out property <int> a: b.seen;
    b := Filled { }
    c := Filled { }
}
"#,
        );
        assert!(ids.iter().any(|id| id == "Filled"), "{ids:?}");
    }
}
