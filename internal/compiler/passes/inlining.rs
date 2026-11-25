// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

//! Inline each object_tree::Component within the main Component

#![allow(clippy::mutable_key_type)] // pass uses identity-based keys backed by interior mutability

use crate::diagnostics::{BuildDiagnostics, SourceLocation, Spanned};
use crate::element_type::{ElementType, PropertyLookupMode};
use crate::expression_tree::{BindingExpression, Expression, NamedReference};
use crate::langtype::Type;
use crate::native_class::PropertyVisibility;
use crate::object_tree::*;
use by_address::ByAddress;
use smol_str::SmolStr;
use std::cell::RefCell;
use std::collections::btree_map::Entry;
use std::collections::{HashMap, HashSet};
use std::rc::{Rc, Weak};

mod named_slots;

#[derive(Copy, Clone, Eq, PartialEq)]
pub enum InlineSelection {
    InlineAllComponents,
    InlineOnlyRequiredComponents,
}

pub fn inline(doc: &Document, inline_selection: InlineSelection, diag: &mut BuildDiagnostics) {
    fn inline_components_recursively(
        component: &Rc<Component>,
        roots: &HashSet<ByAddress<Rc<Component>>>,
        inline_selection: InlineSelection,
        diag: &mut BuildDiagnostics,
    ) {
        recurse_elem_no_borrow(&component.root_element, &(), &mut |elem, _| {
            let base = elem.borrow().base_type.clone();
            if let ElementType::Component(c) = base {
                // First, make sure that the component itself is properly inlined
                inline_components_recursively(&c, roots, inline_selection, diag);

                if c.parent_element().is_some() {
                    // We should not inline a repeated element
                    return;
                }

                // Inline this component.
                if match inline_selection {
                    InlineSelection::InlineAllComponents => true,
                    InlineSelection::InlineOnlyRequiredComponents => {
                        component_requires_inlining(&c)
                            || element_require_inlining(elem)
                            // We always inline the root in case the element that instantiate this component needs full inlining,
                            // except when the root is a repeater component, which are never inlined.
                            || component.parent_element().is_none() && Rc::ptr_eq(elem, &component.root_element)
                            // We always inline other roots as a component can't be both a sub component and a root
                            || roots.contains(&ByAddress(c.clone()))
                    }
                } {
                    inline_element(elem, &c, component, diag);
                }
            }
        });
        component.sub_windows.borrow().iter().for_each(|p| {
            inline_components_recursively(&p.component, roots, inline_selection, diag)
        })
    }
    let mut roots = HashSet::new();
    if inline_selection == InlineSelection::InlineOnlyRequiredComponents {
        for component in doc.exported_roots().chain(doc.popup_menu_impl.iter().cloned()) {
            roots.insert(ByAddress(component.clone()));
        }
    }
    for component in doc.exported_roots().chain(doc.popup_menu_impl.iter().cloned()) {
        inline_components_recursively(&component, &roots, inline_selection, diag);
        let mut init_code = component.init_code.borrow_mut();
        let inlined_init_code = core::mem::take(&mut init_code.inlined_init_code);
        init_code.constructor_code.splice(0..0, inlined_init_code.into_values().flatten());
    }
}

fn element_key(e: ElementRc) -> ByAddress<ElementRc> {
    ByAddress(e)
}

type Mapping = HashMap<ByAddress<ElementRc>, ElementRc>;

pub(super) fn duplicate_element(element: &ElementRc, component: &Rc<Component>) -> ElementRc {
    duplicate_elements(std::slice::from_ref(element), component).remove(0)
}

pub(super) fn duplicate_elements(
    elements: &[ElementRc],
    component: &Rc<Component>,
) -> Vec<ElementRc> {
    let mut mapping = Mapping::new();
    let duplicates = elements
        .iter()
        .map(|element| duplicate_element_with_mapping(element, &mut mapping, component, 0))
        .collect();
    for element in mapping.values() {
        fixup_collection_source(element, &mapping);
        visit_element_expressions(element, |expression, _, _| {
            fixup_element_references(expression, &mapping);
        });
        visit_all_named_references_in_element(element, |reference| {
            fixup_reference(reference, &mapping);
        });
    }
    duplicates
}

fn inline_element(
    elem: &ElementRc,
    inlined_component: &Rc<Component>,
    root_component: &Rc<Component>,
    diag: &mut BuildDiagnostics,
) {
    // inlined_component must be the base type of this element
    debug_assert_eq!(elem.borrow().base_type, ElementType::Component(inlined_component.clone()));
    debug_assert!(
        inlined_component.root_element.borrow().repeated.is_none(),
        "root element of a component cannot be repeated"
    );
    debug_assert!(inlined_component.parent_element().is_none());

    let mut elem_mut = elem.borrow_mut();
    let priority_delta = 1 + elem_mut.inline_depth;
    debug_assert!(
        elem_mut
            .real_bindings()
            .map(|(_, b)| b.borrow())
            .filter(|b| b.from_source)
            .all(|b| b.priority == 1 + elem_mut.inline_depth),
        "an element's own bindings must have priority 1 + inline_depth"
    );
    elem_mut.base_type = inlined_component.root_element.borrow().base_type.clone();
    let Element { id: elem_id, property_declarations, .. } = &mut *elem_mut;
    for (name, decl) in inlined_component.root_element.borrow().property_declarations.iter() {
        match property_declarations.entry(name.clone()) {
            // Only the functions lowered from `forward-focus` can be declared on both sides,
            // as user code can't declare these reserved names. The derived one overrides.
            Entry::Occupied(_) => debug_assert!(
                crate::typeregister::reserved_member_function(name).is_some(),
                "inlining {} into {} would merge two declarations of the same name",
                inlined_component.id,
                elem_id
            ),
            Entry::Vacant(e) => {
                e.insert(PropertyDeclaration { expose_in_public_api: false, ..decl.clone() });
            }
        }
    }
    // Merge the shadow index, keeping the element's own shadows.
    for (source_name, internal_name) in &inlined_component.root_element.borrow().shadowing_members {
        elem_mut
            .shadowing_members
            .entry(source_name.clone())
            .or_insert_with(|| internal_name.clone());
    }

    for (p, a) in inlined_component.root_element.borrow().property_analysis.borrow().iter() {
        elem_mut.property_analysis.borrow_mut().entry(p.clone()).or_default().merge_with_base(a);
    }

    // states and transitions must be lowered before inlining
    debug_assert!(inlined_component.root_element.borrow().states.is_empty());
    debug_assert!(inlined_component.root_element.borrow().transitions.is_empty());

    // Map the old element to the new
    let mut mapping = HashMap::new();
    mapping.insert(element_key(inlined_component.root_element.clone()), elem.clone());

    let mut new_children = Vec::with_capacity(
        elem_mut.children.len() + inlined_component.root_element.borrow().children.len(),
    );
    new_children.extend(
        inlined_component.root_element.borrow().children.iter().map(|x| {
            duplicate_element_with_mapping(x, &mut mapping, root_component, priority_delta)
        }),
    );

    // Copy insertion points so we can extend/adjust without mutating the source component.
    let inlined_insertion_points_orig = inlined_component.child_insertion_points.borrow();
    let mut inlined_insertion_points = inlined_insertion_points_orig.clone();

    // Ensure @children CIP exists if it's missing but the component is a builtin that accepts children.
    // This preserves the implicit-children behavior for builtins without explicit placeholders.
    // Which children a builtin accepts was checked when the object tree was built, so a builtin
    // restricted to specific child types, such as `Path`, gets the placeholder too.
    if !inlined_insertion_points.contains_key(DEFAULT_SLOT_NAME)
        && let Some(builtin) = inlined_component.root_element.borrow().builtin_type()
        && !builtin.is_non_item_type
    {
        let cip_node = inlined_component
            .node
            .as_ref()
            .map(|n| n.clone().into())
            .or_else(|| {
                inlined_component
                    .root_element
                    .borrow()
                    .debug
                    .first()
                    .map(|debug| debug.node.clone().into())
            })
            .or_else(|| elem_mut.debug.first().map(|debug| debug.node.clone().into()))
            .or_else(|| root_component.node.as_ref().map(|n| n.clone().into()))
            .expect("Missing syntax node for implicit @children insertion point");

        inlined_insertion_points.insert(
            DEFAULT_SLOT_NAME.into(),
            ChildrenInsertionPoint {
                parent: inlined_component.root_element.clone(),
                insertion_index: inlined_component.root_element.borrow().children.len(),
                node: ChildInsertionPointNode::DefaultChildrenPlaceHolder(cip_node),
            },
        );
    }

    let mut default_slot_projections = HashSet::new();
    if inlined_insertion_points.contains_key(DEFAULT_SLOT_NAME) {
        for (name, point) in root_component.child_insertion_points.borrow_mut().iter_mut() {
            if Rc::ptr_eq(&point.parent, elem)
                && matches!(point.node, ChildInsertionPointNode::CollectionProjection { .. })
            {
                default_slot_projections.insert(name.clone());
                point.insertion_index = elem_mut.children[..point.insertion_index]
                    .iter()
                    .filter(|child| child.borrow().slot_target.is_none())
                    .count();
            }
        }
    }

    // Group instance children by slot target (named slot or the default slot).
    // This preserves relative order within each slot and allows named slot validation.
    let mut children_by_slot: HashMap<SmolStr, Vec<ElementRc>> = HashMap::new();
    for child in std::mem::take(&mut elem_mut.children) {
        let slot = child
            .borrow()
            .slot_target
            .as_ref()
            .map(|s| crate::parser::normalize_identifier(s))
            .unwrap_or_else(|| DEFAULT_SLOT_NAME.into());

        children_by_slot.entry(slot).or_default().push(child);
    }
    for slot in std::mem::take(&mut elem_mut.empty_slot_assignments) {
        children_by_slot.entry(crate::parser::normalize_identifier(&slot)).or_default();
    }

    let mut reexported = HashSet::new();
    if Rc::ptr_eq(elem, &root_component.root_element) {
        for slot in inlined_component.declared_slots.borrow().iter() {
            let slot_name = slot.insertion_name();
            if (slot.is_typed() && !slot.is_collection && children_by_slot.contains_key(slot_name))
                || elem_mut.forwarded_slots.iter().any(|f| f.target.as_str() == slot_name)
            {
                continue;
            }
            if let Some(cip) = inlined_insertion_points.get(slot_name)
                && let Some(parent) = mapping.get(&element_key(cip.parent.clone()))
            {
                if let Entry::Vacant(entry) =
                    root_component.child_insertion_points.borrow_mut().entry(slot_name.to_string())
                {
                    entry.insert(ChildrenInsertionPoint {
                        parent: parent.clone(),
                        insertion_index: cip.insertion_index,
                        node: cip.node.clone(),
                    });
                    if !slot.is_typed() || slot.is_collection {
                        reexported.insert(SmolStr::new(slot_name));
                    }
                }
                let mut declarations = root_component.declared_slots.borrow_mut();
                if !declarations.iter().any(|s| s.name == slot.name) {
                    declarations.push(slot.clone());
                }
            }
        }
    }

    // Validate that all referenced slots exist on the inlined component.
    let mut unknown_slots = Vec::new();
    for (slot_name, children) in &children_by_slot {
        if slot_name == DEFAULT_SLOT_NAME {
            // Missing default slot diagnostics are emitted earlier while constructing the object tree.
            // Keep the existing behavior and avoid reporting the default slot as an unknown named slot here.
            continue;
        }
        if !inlined_insertion_points.contains_key(slot_name.as_str()) {
            for child in children {
                diag.push_error(
                    format!("Unknown slot '{slot_name}' in '{}'", inlined_component.id),
                    &*child.borrow(),
                );
            }
            unknown_slots.push(slot_name.clone());
        }
    }
    for slot_name in unknown_slots {
        children_by_slot.remove(&slot_name);
    }

    let mut move_children_into_popup = None;
    let forwarded_sources_by_target: HashMap<SmolStr, Vec<SmolStr>> =
        elem_mut.forwarded_slots.iter().fold(HashMap::new(), |mut map, forwarding| {
            map.entry(crate::parser::normalize_identifier(forwarding.target.as_str()))
                .or_default()
                .push(crate::parser::normalize_identifier(forwarding.source.as_str()));
            map
        });

    struct SlotInsertion {
        slot_name: SmolStr,
        insertion_index: usize,
        node: ChildInsertionPointNode,
        supplied: bool,
        children: Vec<ElementRc>,
    }

    // Collect all insertions per parent element so we can insert in a stable order.
    let mut insertions_by_parent: HashMap<ByAddress<ElementRc>, (ElementRc, Vec<SlotInsertion>)> =
        HashMap::new();

    for (slot_name, inlined_cip) in inlined_insertion_points.iter() {
        let supplied_children = children_by_slot.remove(slot_name.as_str());
        let supplied = supplied_children.is_some();
        let children = supplied_children.unwrap_or_default();
        if matches!(inlined_cip.node, ChildInsertionPointNode::CollectionProjection { .. }) {
            for child in &children {
                child.borrow_mut().slot_target = None;
            }
        }
        if let Some(insertion_element) = mapping.get(&element_key(inlined_cip.parent.clone())) {
            insertions_by_parent
                .entry(element_key(insertion_element.clone()))
                .or_insert_with(|| (insertion_element.clone(), Vec::new()))
                .1
                .push(SlotInsertion {
                    slot_name: slot_name.as_str().into(),
                    insertion_index: inlined_cip.insertion_index,
                    node: inlined_cip.node.clone(),
                    supplied,
                    children,
                });
        } else if !children.is_empty() {
            let enclosing = inlined_cip.parent.borrow().enclosing_component.upgrade().unwrap();
            let in_popup = inlined_component
                .sub_windows
                .borrow()
                .iter()
                .any(|p| Rc::ptr_eq(&p.component, &enclosing));
            if !in_popup {
                debug_assert!(
                    diag.has_errors(),
                    "error_on_slot_in_inner_builtin reports @children in a Menu"
                );
            } else if slot_name == DEFAULT_SLOT_NAME {
                move_children_into_popup = Some(children);
            } else {
                diag.push_error(
                    format!(
                        "{} cannot appear in a PopupWindow",
                        inlined_cip.node.error_subject(slot_name)
                    ),
                    &inlined_cip.node,
                );
            }
        }
    }

    let default_collection = inlined_component
        .declared_slots
        .borrow()
        .iter()
        .find(|slot| slot.is_default)
        .map(|slot| slot.name.clone());
    let mut removed_defaults = named_slots::RemovedDefaults::default();
    for (insertion_element, mut insertions) in insertions_by_parent.into_values() {
        insertions.sort_by(|a, b| {
            a.insertion_index
                .cmp(&b.insertion_index)
                .then_with(|| a.node.span().offset.cmp(&b.node.span().offset))
                .then_with(|| a.slot_name.cmp(&b.slot_name))
        });
        let mut borrowed_parent =
            (!Rc::ptr_eq(elem, &insertion_element)).then(|| insertion_element.borrow_mut());
        let destination = if let Some(parent) = borrowed_parent.as_mut() {
            &mut parent.children
        } else {
            &mut new_children
        };
        let mut offset = 0isize;
        for insertion in insertions {
            let adjusted_index = insertion.insertion_index.checked_add_signed(offset).unwrap();
            let inserted_len = insertion.children.len();
            let append_collection = match &insertion.node {
                ChildInsertionPointNode::CollectionProjection { slot_name, .. } => {
                    default_collection.as_ref() == Some(slot_name)
                }
                _ => default_collection.is_some() && insertion.slot_name == DEFAULT_SLOT_NAME,
            };
            let is_reexported = reexported.contains(&insertion.slot_name);
            let kept_marker = if is_reexported {
                Some(&insertion.slot_name)
            } else {
                forwarded_sources_by_target
                    .get(insertion.slot_name.as_str())
                    .and_then(|sources| sources.first())
            };
            let removed_len = named_slots::take_defaults(
                &destination[adjusted_index..],
                &insertion.slot_name,
                insertion.supplied,
                kept_marker,
                &mut removed_defaults,
            );
            destination.splice(adjusted_index..adjusted_index + removed_len, insertion.children);
            let mut root_points = root_component.child_insertion_points.borrow_mut();
            if is_reexported && let Some(cip) = root_points.get_mut(insertion.slot_name.as_str()) {
                *cip = ChildrenInsertionPoint {
                    parent: insertion_element.clone(),
                    insertion_index: adjusted_index
                        + if append_collection { inserted_len } else { 0 },
                    node: insertion.node.clone(),
                };
            }
            for (name, cip) in root_points.iter_mut() {
                if matches!(cip.node, ChildInsertionPointNode::CollectionProjection { .. }) {
                    if insertion.slot_name == DEFAULT_SLOT_NAME
                        && default_slot_projections.contains(name)
                    {
                        cip.parent = insertion_element.clone();
                        cip.insertion_index += adjusted_index;
                    }
                    continue;
                }
                if Rc::ptr_eq(&cip.parent, elem)
                    && !is_reexported
                    && (name.as_str() == insertion.slot_name.as_str()
                        && !forwarded_sources_by_target.values().any(|sources| {
                            sources.iter().any(|source| source.as_str() == name.as_str())
                        })
                        || forwarded_sources_by_target
                            .get(insertion.slot_name.as_str())
                            .is_some_and(|sources| sources.iter().any(|source| source == name)))
                {
                    *cip = ChildrenInsertionPoint {
                        parent: insertion_element.clone(),
                        insertion_index: adjusted_index
                            + if append_collection { inserted_len } else { cip.insertion_index },
                        node: insertion.node.clone(),
                    };
                }
            }
            if !root_points.contains_key(DEFAULT_SLOT_NAME)
                && Rc::ptr_eq(elem, &root_component.root_element)
                && insertion.slot_name == DEFAULT_SLOT_NAME
            {
                root_points.insert(
                    DEFAULT_SLOT_NAME.into(),
                    ChildrenInsertionPoint {
                        parent: insertion_element.clone(),
                        insertion_index: adjusted_index + inserted_len,
                        node: insertion.node.clone(),
                    },
                );
            }
            offset += inserted_len as isize - removed_len as isize;
        }
    }

    elem_mut.children = new_children;
    elem_mut.debug.extend_from_slice(&inlined_component.root_element.borrow().debug);

    if let ElementType::Component(c) = &mut elem_mut.base_type
        && c.parent_element().is_some()
    {
        debug_assert!(Rc::ptr_eq(elem, &c.parent_element().unwrap()));
        *c = duplicate_sub_component(c, elem, &mut mapping, priority_delta);
    };

    let optimized_elements = duplicate_optimized_elements(
        &inlined_component.optimized_elements.borrow(),
        &mut mapping,
        root_component,
        priority_delta,
    );
    root_component
        .optimized_elements
        .borrow_mut()
        .extend(removed_defaults.retain_optimized(optimized_elements));
    root_component.sub_windows.borrow_mut().extend(
        inlined_component.sub_windows.borrow().iter().filter_map(|p| {
            if removed_defaults.contains_original(&mapping, &p.parent_element)
                || removed_defaults.is_replaced_default(&p.component.root_element)
            {
                return None;
            }
            let sub_window = duplicate_sub_window(p, &mut mapping, priority_delta);
            removed_defaults.remark_kept_default(&sub_window.component.root_element);
            Some(sub_window)
        }),
    );

    root_component.menu_item_tree.borrow_mut().extend(
        inlined_component.menu_item_tree.borrow().iter().filter_map(|it| {
            let parent = it.parent_element().unwrap();
            if removed_defaults.contains_original(&mapping, &parent) {
                return None;
            }
            let new_parent = mapping.get(&element_key(parent)).unwrap_or(elem).clone();
            Some(duplicate_sub_component(it, &new_parent, &mut mapping, priority_delta))
        }),
    );

    root_component.timers.borrow_mut().extend(inlined_component.timers.borrow().iter().filter_map(
        |t| {
            let element = t.element.upgrade().unwrap();
            if removed_defaults.contains_original(&mapping, &element) {
                return None;
            }
            let inlined_element = mapping.get(&element_key(element)).unwrap();
            Some(Timer { element: Rc::downgrade(inlined_element), ..t.clone() })
        },
    ));

    let mut moved_into_popup = HashSet::new();
    if let Some(children) = move_children_into_popup {
        let inlined_insertion_points = inlined_component.child_insertion_points.borrow();
        let inlined_cip = inlined_insertion_points.get(DEFAULT_SLOT_NAME).unwrap();

        let insertion_element = mapping.get(&element_key(inlined_cip.parent.clone())).unwrap();
        debug_assert!(!std::rc::Weak::ptr_eq(
            &insertion_element.borrow().enclosing_component,
            &elem_mut.enclosing_component,
        ));
        debug_assert!(root_component.sub_windows.borrow().iter().any(|p| Rc::ptr_eq(
            &p.component,
            &insertion_element.borrow().enclosing_component.upgrade().unwrap()
        )));
        for c in &children {
            recurse_elem(c, &(), &mut |e, _| {
                e.borrow_mut().enclosing_component =
                    insertion_element.borrow().enclosing_component.clone();
                moved_into_popup.insert(element_key(e.clone()));
            });
        }
        insertion_element
            .borrow_mut()
            .children
            .splice(inlined_cip.insertion_index..inlined_cip.insertion_index, children);
        let mut root_insertion_points = root_component.child_insertion_points.borrow_mut();
        for cip in root_insertion_points.values_mut() {
            if Rc::ptr_eq(&cip.parent, elem) {
                *cip = ChildrenInsertionPoint {
                    parent: insertion_element.clone(),
                    insertion_index: inlined_cip.insertion_index + cip.insertion_index,
                    node: inlined_cip.node.clone(),
                };
            }
        }
        if root_insertion_points.is_empty() {
            root_insertion_points.insert(
                DEFAULT_SLOT_NAME.into(),
                ChildrenInsertionPoint {
                    parent: insertion_element.clone(),
                    insertion_index: inlined_cip.insertion_index,
                    node: inlined_cip.node.clone(),
                },
            );
        };
    }

    for (property, root_binding) in
        inlined_component.root_element.borrow().bindings_including_synthetic()
    {
        match elem_mut.binding_cell_including_synthetic(property) {
            Some(elem_binding) => {
                let mut binding = elem_binding.borrow_mut();
                if binding.merge_with(&root_binding.borrow()) {
                    binding.priority = binding.priority.saturating_add(priority_delta);
                }
            }
            None => {
                let mut elem_binding = root_binding.borrow().clone();
                elem_binding.priority = elem_binding.priority.saturating_add(priority_delta);
                elem_mut.set_binding(property.clone(), elem_binding);
            }
        }
    }
    for (k, val) in inlined_component.root_element.borrow().change_callbacks.iter() {
        match elem_mut.change_callbacks.entry(k.clone()) {
            std::collections::btree_map::Entry::Vacant(entry) => {
                entry.insert(val.clone());
            }
            std::collections::btree_map::Entry::Occupied(mut entry) => {
                entry.get_mut().get_mut().splice(0..0, val.borrow().iter().cloned());
            }
        }
    }

    if let Some(orig) = &inlined_component.root_element.borrow().layout_info_prop {
        if let Some(_new) = &mut elem_mut.layout_info_prop {
            todo!("Merge layout infos");
        } else {
            elem_mut.layout_info_prop = Some(orig.clone());
        }
    }
    if let Some(orig) = &inlined_component.root_element.borrow().layout_info_h_at_own_height {
        if let Some(_new) = &mut elem_mut.layout_info_h_at_own_height {
            todo!("Merge layout infos");
        } else {
            elem_mut.layout_info_h_at_own_height = Some(orig.clone());
        }
    }
    if let Some(orig) = &inlined_component.root_element.borrow().layout_info_v_with_constraint {
        if let Some(_new) = &mut elem_mut.layout_info_v_with_constraint {
            todo!("Merge layout infos");
        } else {
            elem_mut.layout_info_v_with_constraint = Some(orig.clone());
        }
    }
    let orig = inlined_component.root_element.borrow().implicit_layout_info_prop.clone();
    let own = &mut elem_mut.implicit_layout_info_prop;
    own.0 = own.0.take().or(orig.0);
    own.1 = own.1.take().or(orig.1);

    core::mem::drop(elem_mut);

    let fixup_init_entry = |entry: &InitCodeEntry| {
        let mut code = entry.code.clone();
        // Fix up any property references from within already collected init code.
        visit_named_references_in_expression(&mut code, &mut |nr| fixup_reference(nr, &mapping));
        fixup_element_references(&mut code, &mapping);
        let owner = entry
            .owner
            .upgrade()
            .and_then(|owner| mapping.get(&element_key(owner)))
            .unwrap_or(elem);
        InitCodeEntry { owner: Rc::downgrade(owner), code }
    };
    let inlined_init_code = inlined_component
        .init_code
        .borrow()
        .inlined_init_code
        .values()
        .flatten()
        .chain(inlined_component.init_code.borrow().constructor_code.iter())
        .filter(|entry| {
            !entry
                .owner
                .upgrade()
                .is_some_and(|owner| removed_defaults.contains_original(&mapping, &owner))
        })
        .map(fixup_init_entry)
        .collect();

    root_component
        .init_code
        .borrow_mut()
        .inlined_init_code
        .insert(elem.borrow().span().offset, inlined_init_code);

    // Now fixup all bindings and references
    for e in mapping.values() {
        fixup_collection_source(e, &mapping);
        // Must run before visit_all_named_references_in_element to break shared
        // GridLayoutCell Rcs (otherwise NR fixup would modify the original's cells).
        visit_element_expressions(e, |expr, _, _| fixup_element_references(expr, &mapping));
        // Also clone grid cells in the debug layout, which
        // visit_all_named_references_in_element also visits.
        for d in &mut e.borrow_mut().debug {
            if let Some(crate::layout::Layout::GridLayout(grid)) = d.layout.as_mut() {
                grid.clone_cells();
            }
        }
        visit_all_named_references_in_element(e, |nr| fixup_reference(nr, &mapping));
    }
    for p in root_component.sub_windows.borrow_mut().iter_mut() {
        p.visit_named_references(&mut |nr| fixup_reference(nr, &mapping));
    }
    for t in root_component.timers.borrow_mut().iter_mut() {
        fixup_reference(&mut t.interval, &mapping);
        fixup_reference(&mut t.running, &mapping);
        fixup_reference(&mut t.triggered, &mapping);
    }
    // If some element were moved into PopupWindow, we need to report error if they are used outside of the popup window.
    if !moved_into_popup.is_empty() {
        let mut reported = HashSet::new();
        let mut check = |nr: &NamedReference, span: &SourceLocation| {
            if moved_into_popup.contains(&element_key(nr.element())) && reported.insert(nr.clone())
            {
                diag.push_error(format!("Access to property '{nr:?}' which is inlined into a PopupWindow via @children is forbidden"), span);
            }
        };
        recurse_elem_no_borrow(&root_component.root_element.clone(), &(), &mut |e, _| {
            if moved_into_popup.contains(&element_key(e.clone())) {
                return;
            }
            let element_span = e.borrow().to_source_location();
            visit_element_expressions_with_location(e, &element_span, &mut |expr, span| {
                if let Some(nr) = expr.referenced_property() {
                    check(nr, span)
                }
            });
            visit_all_named_references_in_element(e, |nr| check(nr, &element_span));
        });
    }
}

// Duplicate the element elem and all its children. And fill the mapping to point from the old to the new
fn duplicate_element_with_mapping(
    element: &ElementRc,
    mapping: &mut Mapping,
    root_component: &Rc<Component>,
    priority_delta: i32,
) -> ElementRc {
    let elem = element.borrow();
    let new = Rc::new(RefCell::new(Element {
        base_type: elem.base_type.clone(),
        id: elem.id.clone(),
        property_declarations: elem.property_declarations.clone(),
        shadowing_members: elem.shadowing_members.clone(),
        implement_statements: Default::default(),
        moved_property_declarations: elem.moved_property_declarations.clone(),
        // We will do the fixup of the references in bindings later
        bindings: elem
            .bindings_including_synthetic()
            .map(|b| duplicate_binding(b, mapping, root_component, priority_delta))
            .collect(),
        change_callbacks: elem.change_callbacks.clone(),
        property_analysis: elem.property_analysis.clone(),
        children: elem
            .children
            .iter()
            .map(|x| duplicate_element_with_mapping(x, mapping, root_component, priority_delta))
            .collect(),
        repeated: elem.repeated.clone(),
        collection_source: elem.collection_source.clone(),
        is_component_placeholder: elem.is_component_placeholder,
        debug: elem.debug.clone(),
        enclosing_component: Rc::downgrade(root_component),
        states: elem.states.clone(),
        match_elements: Default::default(),
        transitions: elem
            .transitions
            .iter()
            .map(|t| duplicate_transition(t, mapping, root_component, priority_delta))
            .collect(),
        child_of_layout: elem.child_of_layout,
        child_of_flexbox: elem.child_of_flexbox,
        parent_box_layout_orientation: elem.parent_box_layout_orientation,
        layout_info_prop: elem.layout_info_prop.clone(),
        layout_info_v_with_constraint: elem.layout_info_v_with_constraint.clone(),
        layout_info_h_at_own_height: elem.layout_info_h_at_own_height.clone(),
        implicit_layout_info_prop: elem.implicit_layout_info_prop.clone(),
        height_is_literal: elem.height_is_literal,
        default_fill_parent: elem.default_fill_parent,
        accessibility_props: elem.accessibility_props.clone(),
        geometry_props: elem.geometry_props.clone(),
        named_references: Default::default(),
        item_index: Default::default(), // Not determined yet
        item_index_of_first_children: Default::default(),
        is_flickable_content: elem.is_flickable_content,
        has_sub_window_child: elem.has_sub_window_child,
        is_tooltip: elem.is_tooltip,
        z_order: elem.z_order.clone(),
        is_legacy_syntax: elem.is_legacy_syntax,
        inline_depth: elem.inline_depth + priority_delta,
        slot_target: elem.slot_target.clone(),
        from_rejected_slot_assignment: elem.from_rejected_slot_assignment,
        slot_default: elem.slot_default.clone(),
        empty_slot_assignments: elem.empty_slot_assignments.clone(),
        is_typed_slot: elem.is_typed_slot,
        slot_collection: elem.slot_collection,
        slot_expansion: elem.slot_expansion.clone(),
        forwarded_slots: elem.forwarded_slots.clone(),
        // Deep-clone grid_layout_cell to avoid sharing between original and inlined copies.
        // This is important because children_constraints contain NamedReferences that need
        // to be fixed up independently for each inlined copy.
        grid_layout_cell: elem
            .grid_layout_cell
            .as_ref()
            .map(|cell| Rc::new(RefCell::new(cell.borrow().clone()))),
    }));
    mapping.insert(element_key(element.clone()), new.clone());
    if let ElementType::Component(c) = &mut new.borrow_mut().base_type
        && c.parent_element().is_some()
    {
        debug_assert!(Rc::ptr_eq(element, &c.parent_element().unwrap()));
        *c = duplicate_sub_component(c, &new, mapping, priority_delta);
    };

    new
}

fn fixup_collection_source(element: &ElementRc, mapping: &Mapping) {
    if let Some(source) = element.borrow_mut().collection_source.as_mut()
        && let Some(original) = source.upgrade()
        && let Some(mapped) = mapping.get(&element_key(original))
    {
        *source = Rc::downgrade(mapped);
    }
}

fn duplicate_optimized_elements(
    optimized: &[OptimizedElement],
    mapping: &mut Mapping,
    root_component: &Rc<Component>,
    priority_delta: i32,
) -> Vec<OptimizedElement> {
    let elements = optimized
        .iter()
        .map(|o| {
            duplicate_element_with_mapping(&o.element, mapping, root_component, priority_delta)
        })
        .collect::<Vec<_>>();
    optimized
        .iter()
        .zip(elements)
        .map(|(o, element)| OptimizedElement {
            element,
            former_parent: o
                .former_parent
                .upgrade()
                .and_then(|parent| mapping.get(&element_key(parent)))
                .map_or_else(Weak::new, Rc::downgrade),
        })
        .collect()
}

/// Duplicate Component for repeated element or popup window that have a parent_element
fn duplicate_sub_component(
    component_to_duplicate: &Rc<Component>,
    new_parent: &ElementRc,
    mapping: &mut Mapping,
    priority_delta: i32,
) -> Rc<Component> {
    debug_assert!(component_to_duplicate.parent_element().is_some());
    let new_component = Component {
        node: component_to_duplicate.node.clone(),
        id: component_to_duplicate.id.clone(),
        root_element: duplicate_element_with_mapping(
            &component_to_duplicate.root_element,
            mapping,
            component_to_duplicate, // that's the wrong one, but we fixup further
            priority_delta,
        ),
        parent_element: RefCell::new(Rc::downgrade(new_parent)),
        optimized_elements: RefCell::new(duplicate_optimized_elements(
            &component_to_duplicate.optimized_elements.borrow(),
            mapping,
            component_to_duplicate,
            priority_delta,
        )),
        root_constraints: component_to_duplicate.root_constraints.clone(),
        child_insertion_points: component_to_duplicate.child_insertion_points.clone(),
        declared_slots: component_to_duplicate.declared_slots.clone(),
        init_code: component_to_duplicate.init_code.clone(),
        sub_windows: Default::default(),
        timers: component_to_duplicate.timers.clone(),
        menu_item_tree: Default::default(),
        exported_global_names: component_to_duplicate.exported_global_names.clone(),
        used: component_to_duplicate.used.clone(),
        private_properties: Default::default(),
        inherits_popup_window: core::cell::Cell::new(false),
        from_library: core::cell::Cell::new(false),
    };

    let new_component = Rc::new(new_component);
    let weak = Rc::downgrade(&new_component);
    recurse_elem(&new_component.root_element, &(), &mut |e, _| {
        e.borrow_mut().enclosing_component = weak.clone()
    });
    for o in new_component.optimized_elements.borrow().iter() {
        o.element.borrow_mut().enclosing_component = weak.clone()
    }
    *new_component.sub_windows.borrow_mut() = component_to_duplicate
        .sub_windows
        .borrow()
        .iter()
        .map(|p| duplicate_sub_window(p, mapping, priority_delta))
        .collect();
    for p in new_component.sub_windows.borrow_mut().iter_mut() {
        p.visit_named_references(&mut |nr| fixup_reference(nr, mapping));
    }
    for t in new_component.timers.borrow_mut().iter_mut() {
        fixup_reference(&mut t.interval, mapping);
        fixup_reference(&mut t.running, mapping);
        fixup_reference(&mut t.triggered, mapping);
        if let Some(e) = mapping.get(&element_key(t.element.upgrade().unwrap())) {
            t.element = Rc::downgrade(e);
        }
    }
    *new_component.menu_item_tree.borrow_mut() = component_to_duplicate
        .menu_item_tree
        .borrow()
        .iter()
        .map(|it| {
            let new_parent =
                mapping.get(&element_key(it.parent_element().unwrap())).unwrap().clone();
            duplicate_sub_component(it, &new_parent, mapping, priority_delta)
        })
        .collect();
    new_component
        .root_constraints
        .borrow_mut()
        .visit_named_references(&mut |nr| fixup_reference(nr, mapping));
    new_component
}

fn duplicate_sub_window(p: &SubWindow, mapping: &mut Mapping, priority_delta: i32) -> SubWindow {
    let parent = mapping
        .get(&element_key(p.component.parent_element().expect("must have a parent")))
        .expect("Parent must be in the mapping")
        .clone();
    SubWindow {
        component: duplicate_sub_component(&p.component, &parent, mapping, priority_delta),
        parent_element: mapping
            .get(&element_key(p.parent_element.clone()))
            .expect("Parent element must be in the mapping")
            .clone(),
        kind: p.kind.clone(),
    }
}

/// Clone and increase the priority of a binding
/// and duplicate its animation
fn duplicate_binding(
    (k, b): (&SmolStr, &RefCell<BindingExpression>),
    mapping: &mut Mapping,
    root_component: &Rc<Component>,
    priority_delta: i32,
) -> (SmolStr, RefCell<BindingExpression>) {
    let b = b.borrow();
    let b = BindingExpression {
        expression: b.expression.clone(),
        span: b.span.clone(),
        priority: b.priority.saturating_add(priority_delta),
        from_state: b.from_state,
        from_source: b.from_source,
        animation: b
            .animation
            .as_ref()
            .map(|pa| duplicate_property_animation(pa, mapping, root_component, priority_delta)),
        analysis: b.analysis.clone(),
        two_way_bindings: b.two_way_bindings.clone(),
    };
    (k.clone(), b.into())
}

fn duplicate_property_animation(
    v: &PropertyAnimation,
    mapping: &mut Mapping,
    root_component: &Rc<Component>,
    priority_delta: i32,
) -> PropertyAnimation {
    match v {
        PropertyAnimation::Static(a) => PropertyAnimation::Static(duplicate_element_with_mapping(
            a,
            mapping,
            root_component,
            priority_delta,
        )),
        PropertyAnimation::Transition { state_ref, animations } => PropertyAnimation::Transition {
            state_ref: state_ref.clone(),
            animations: animations
                .iter()
                .map(|a| TransitionPropertyAnimation {
                    state_id: a.state_id,
                    direction: a.direction,
                    animation: duplicate_element_with_mapping(
                        &a.animation,
                        mapping,
                        root_component,
                        priority_delta,
                    ),
                })
                .collect(),
        },
    }
}

fn fixup_reference(nr: &mut NamedReference, mapping: &Mapping) {
    if let Some(e) = mapping.get(&element_key(nr.element())) {
        *nr = NamedReference::new(e, nr.name().clone());
    }
}

/// Remap all the element references stored in a grid layout (the cell items and
/// the repeated-row child templates) through the inlining `mapping`.
fn fixup_grid_layout(layout: &mut crate::layout::GridLayout, fxe: &impl Fn(&mut ElementRc)) {
    for e in &mut layout.elems {
        fxe(&mut e.item.element);
    }
    // Break the cell Rc sharing with the original before remapping the elements
    // stored inside the repeated-row cells.
    layout.clone_cells();
    for elem in &mut layout.elems {
        let mut cell = elem.cell.borrow_mut();
        let Some(child_items) = &mut cell.child_items else { continue };
        for child in child_items.iter_mut() {
            fxe(&mut child.layout_item_mut().element);
            if let crate::layout::RowChildTemplate::Repeated { repeated_element, .. } = child {
                fxe(repeated_element);
            }
        }
    }
}

fn fixup_element_references(expr: &mut Expression, mapping: &Mapping) {
    let fx = |element: &mut std::rc::Weak<RefCell<Element>>| {
        if let Some(e) = element.upgrade().and_then(|e| mapping.get(&element_key(e))) {
            *element = Rc::downgrade(e);
        }
    };
    let fxe = |element: &mut ElementRc| {
        if let Some(e) = mapping.get(&element_key(element.clone())) {
            *element = e.clone();
        }
    };
    match expr {
        Expression::ElementReference(element) => fx(element),
        Expression::SolveBoxLayout(layout, _) => {
            for e in &mut layout.elems {
                fxe(&mut e.element);
            }
        }
        Expression::ComputeBoxLayoutInfo { layout, cross_axis_size, .. } => {
            for e in &mut layout.elems {
                fxe(&mut e.element);
            }
            if let Some(cas) = cross_axis_size {
                fixup_element_references(cas, mapping);
            }
        }
        Expression::SolveGridLayout { layout, .. } | Expression::OrganizeGridLayout(layout) => {
            fixup_grid_layout(layout, &fxe);
        }
        Expression::ComputeGridLayoutInfo { layout, cross_axis_size, .. } => {
            fixup_grid_layout(layout, &fxe);
            if let Some(cas) = cross_axis_size {
                fixup_element_references(cas, mapping);
            }
        }
        Expression::SolveFlexboxLayout(layout) => {
            for e in &mut layout.elems {
                fxe(&mut e.element);
            }
        }
        Expression::ComputeFlexboxLayoutInfo { layout, cross_axis_size, .. } => {
            for e in &mut layout.elems {
                fxe(&mut e.element);
            }
            if let Some(cas) = cross_axis_size {
                fixup_element_references(cas, mapping);
            }
        }
        Expression::RepeaterModelReference { element }
        | Expression::RepeaterIndexReference { element } => fx(element),
        _ => expr.visit_mut(|e| fixup_element_references(e, mapping)),
    }
}

fn duplicate_transition(
    t: &Transition,
    mapping: &mut HashMap<ByAddress<ElementRc>, Rc<RefCell<Element>>>,
    root_component: &Rc<Component>,
    priority_delta: i32,
) -> Transition {
    Transition {
        direction: t.direction,
        state_id: t.state_id.clone(),
        property_animations: t
            .property_animations
            .iter()
            .map(|(r, loc, anim)| {
                (
                    r.clone(),
                    loc.clone(),
                    duplicate_element_with_mapping(anim, mapping, root_component, priority_delta),
                )
            })
            .collect(),
        catch_all_property_animation: t.catch_all_property_animation.clone().map(|(loc, anim)| {
            (loc, duplicate_element_with_mapping(&anim, mapping, root_component, priority_delta))
        }),
        node: t.node.clone(),
    }
}

// Some components need to be inlined to avoid increased complexity in handling them
// in the code generators and subsequent passes.
fn component_requires_inlining(component: &Rc<Component>) -> bool {
    let root_element = &component.root_element;
    if super::flickable::is_flickable_element(root_element) {
        return true;
    }

    for (prop, binding) in root_element.borrow().real_bindings() {
        let binding = binding.borrow();
        // The passes that dp the drop shadow or the opacity currently won't allow this property
        // on the top level of a component. This could be changed in the future.
        if prop.starts_with("drop-shadow-")
            || prop.starts_with("inner-shadow-")
            || prop == "backdrop-blur"
            || prop == "opacity"
            || prop == "cache-rendering-hint"
            || prop == "visible"
        {
            return true;
        }
        if (prop == "height" || prop == "width") && binding.expression.ty() == Type::Percent {
            // percentage size in the root element might not make sense anyway.
            return true;
        }
        if binding.animation.is_some() {
            let lookup_result =
                root_element.borrow().lookup_property(prop, PropertyLookupMode::InternalName);
            if !lookup_result.is_valid()
                || !lookup_result.is_local_to_component
                || !matches!(
                    lookup_result.property_visibility,
                    PropertyVisibility::Private | PropertyVisibility::Output
                )
            {
                // If there is an animation, we currently inline so that if this property
                // is set with a binding, it is merged
                return true;
            }
        }
    }

    false
}

fn element_require_inlining(elem: &ElementRc) -> bool {
    if !elem.borrow().children.is_empty() {
        // the generators assume that the children list is complete, which sub-components may break
        return true;
    }

    if !elem.borrow().empty_slot_assignments.is_empty() {
        return true;
    }

    if !elem.borrow().forwarded_slots.is_empty() {
        // Slot forwarding relies on slot insertion points being materialized in this element's
        // subtree, which currently only happens through inlining.
        return true;
    }

    // Popup windows need to be inlined for root.close() to work properly.
    if super::lower_sub_windows::is_popup_window(elem) {
        return true;
    }

    for (prop, binding) in elem.borrow().real_bindings() {
        if prop == "clip" || prop.starts_with("inner-shadow-") {
            // These are lowered to a child of this element, which sub-components don't support
            return true;
        }

        if (prop == "padding"
            || prop == "spacing"
            || prop.starts_with("padding-")
            || prop.starts_with("spacing-")
            || prop == "alignment")
            && let ElementType::Component(base) = &elem.borrow().base_type
            && crate::layout::is_layout(&base.root_element.borrow().base_type)
            && !base.root_element.borrow().is_binding_set(prop, false)
        {
            // The layout pass need to know that this property is set
            return true;
        }

        let binding = binding.borrow();
        if binding.animation.is_some() && matches!(binding.expression, Expression::Invalid) {
            // If there is an animation but no binding, we must merge the binding with its animation.
            return true;
        }
    }

    false
}
