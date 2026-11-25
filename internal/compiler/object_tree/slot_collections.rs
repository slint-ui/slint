// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

use super::*;

pub(crate) const INDEXED_MEMBER_PREFIX: &str = "$indexed-";

pub(crate) fn indexed_member(metadata: &ElementRc, name: SmolStr, ty: Type) -> NamedReference {
    let name: SmolStr = format!("{INDEXED_MEMBER_PREFIX}{name}").into();
    let existing = metadata
        .borrow()
        .property_declarations
        .get(&name)
        .map(|property| property.is_alias.clone());
    if let Some(alias) = existing {
        return alias.unwrap_or_else(|| NamedReference::new(metadata, name.clone()));
    }
    let function_ty = Type::Function(std::sync::Arc::new(crate::langtype::Function {
        return_type: ty.clone(),
        args: vec![Type::Int32],
        arg_names: vec!["index".into()],
    }));
    metadata.borrow_mut().property_declarations.insert(
        name.clone(),
        PropertyDeclaration { property_type: function_ty, pure: Some(true), ..Default::default() },
    );
    metadata.borrow_mut().set_binding(name.clone(), Expression::default_value_for_type(&ty).into());
    NamedReference::new(metadata, name)
}

pub(crate) fn prepare_indexed_member(
    metadata: &ElementRc,
    reference: &NamedReference,
    symbols: &crate::symbol_counters::SymbolCounters,
) -> NamedReference {
    if !Rc::ptr_eq(&reference.element(), metadata) {
        return reference.clone();
    }
    if let Some(alias) = &metadata.borrow().property_declarations[reference.name()].is_alias {
        return alias.clone();
    }
    let owner = metadata.borrow().enclosing_component.upgrade().unwrap();
    let alias = create_indexed_reader(&owner.root_element, reference.ty(), symbols);
    metadata.borrow_mut().property_declarations.get_mut(reference.name()).unwrap().is_alias =
        Some(alias.clone());
    alias
}

pub(crate) fn create_indexed_reader(
    root: &ElementRc,
    ty: Type,
    symbols: &crate::symbol_counters::SymbolCounters,
) -> NamedReference {
    let Type::Function(function) = &ty else { unreachable!() };
    let alias =
        crate::layout::create_new_prop(root, symbols.generate_name("slot-read-"), ty.clone());
    root.borrow_mut().property_declarations.get_mut(alias.name()).unwrap().pure = Some(true);
    root.borrow_mut().set_binding(
        alias.name().clone(),
        Expression::default_value_for_type(&function.return_type).into(),
    );
    alias
}

pub(crate) fn default_collection(component: &Component) -> Option<DeclaredSlot> {
    component.declared_slots.borrow().iter().find(|s| s.is_default).cloned().or_else(|| {
        if let ElementType::Component(base) = &component.root_element.borrow().base_type {
            default_collection(base)
        } else {
            None
        }
    })
}

impl Element {
    pub(crate) fn is_projection_proxy(&self, child: &Element) -> bool {
        self.slot_expansion.as_ref().and_then(|expansion| expansion.projection_slot.as_ref())
            == Some(&child.id)
    }
}

pub(crate) fn validate_assignments(component: &Component, diag: &mut BuildDiagnostics) {
    recurse_elem(&component.root_element, &(), &mut |parent, _| {
        let parent = parent.borrow();
        for child in &parent.children {
            let element = child.borrow();
            if element.from_rejected_slot_assignment
                || element.slot_collection
                || element.slot_expansion.is_some()
                || parent.is_projection_proxy(&element)
            {
                continue;
            }
            let slot = element
                .slot_default
                .as_ref()
                .and_then(|name| {
                    component
                        .declared_slots
                        .borrow()
                        .iter()
                        .find(|slot| slot.is_collection && slot.insertion_name() == name.as_str())
                        .cloned()
                })
                .or_else(|| {
                    let ElementType::Component(base) = &parent.base_type else { return None };
                    match element.slot_target.as_deref() {
                        Some(name) if name != DEFAULT_SLOT_NAME => {
                            typed_slots::lookup_slot(base, name)
                        }
                        _ => default_collection(base),
                    }
                });
            drop(element);
            if let Some(slot) = slot.filter(|slot| slot.is_collection) {
                validate_children(&slot, std::slice::from_ref(child), diag);
            }
        }
    });
}

pub(crate) fn validate_children(
    slot: &DeclaredSlot,
    children: &[ElementRc],
    diag: &mut BuildDiagnostics,
) -> bool {
    let mut valid = true;
    for child in children {
        valid &= typed_slots::validate_child(slot, child, diag);
    }
    valid
}

pub(super) fn declare(slot: &DeclaredSlot, root: &ElementRc, tr: &TypeRegister) {
    let metadata = Element {
        id: slot.name.clone(),
        base_type: tr.empty_type(),
        slot_collection: true,
        debug: root.borrow().debug.clone(),
        ..Default::default()
    }
    .make_rc();
    let length = crate::layout::create_new_prop(root, "slot-length".into(), Type::Int32);
    metadata.borrow_mut().property_declarations.insert(
        "length".into(),
        PropertyDeclaration {
            property_type: Type::Int32,
            visibility: PropertyVisibility::Output,
            is_alias: Some(length),
            ..Default::default()
        },
    );
    root.borrow_mut().children.push(metadata);
}

#[allow(clippy::too_many_arguments)]
pub(super) fn create_expansion(
    node: syntax_nodes::RepeatedElement,
    parent: &ElementRc,
    insertion_points: &mut BTreeMap<String, ChildrenInsertionPoint>,
    slots: &mut Vec<DeclaredSlot>,
    legacy: bool,
    diag: &mut BuildDiagnostics,
    tr: &TypeRegister,
) -> bool {
    let Some(name) = Element::slot_forwarding_expr_identifier(&node.Expression()) else {
        return false;
    };
    let Some(slot) = slots.iter_mut().find(|s| s.is_collection && s.name == name) else {
        return false;
    };
    let mut parent_type = parent.borrow().base_type.clone();
    while let ElementType::Component(component) = parent_type {
        if component.id == "ListView"
            && component.node.as_ref().is_some_and(|node| node.source_file.path().is_builtin())
        {
            diag.push_error(
                "Collection slots cannot be expanded directly in 'ListView'; use a model 'for' loop instead".into(),
                &node.Expression(),
            );
            break;
        }
        parent_type = component.root_element.borrow().base_type.clone();
    }
    let entry_id =
        node.DeclaredIdentifier().and_then(|n| parser::identifier_text(&n)).unwrap_or_default();
    let body = node.SubElement().Element();
    let supplied_name =
        body.QualifiedName().map(QualifiedTypeName::from_node).map(|n| n.to_smolstr());
    if entry_id.is_empty() {
        diag.push_error(
            format!("Expand slot '{name}' with 'for child[index] in {name}: child {{ ... }}'"),
            &node,
        );
        slot.has_rejected_placeholder = true;
        return true;
    }
    if supplied_name.as_ref() != Some(&entry_id) {
        let slot = slot.clone();
        create_projection(node, parent, insertion_points, slots, legacy, diag, tr, slot, entry_id);
        return true;
    }
    if node.SubElement().child_token(SyntaxKind::ColonEqual).is_some() {
        diag.push_error(
            "A collection placement cannot declare an element identifier".into(),
            &node,
        );
        slot.has_rejected_placeholder = true;
        return true;
    }
    let insertion_name = slot.insertion_name();
    if let Some(existing) = insertion_points.get(insertion_name) {
        diag.push_error(format!("The slot '{name}' can only appear once in an element"), &node);
        diag.push_note(format!("The slot '{name}' is already used here"), &existing.node);
        slot.has_rejected_placeholder = true;
        return true;
    }
    for child in body.children() {
        if !matches!(
            child.kind(),
            SyntaxKind::QualifiedName
                | SyntaxKind::Binding
                | SyntaxKind::TwoWayBinding
                | SyntaxKind::CallbackConnection
                | SyntaxKind::PropertyChangedCallback
        ) {
            diag.push_error(
                "Slot expansions only accept property bindings and callback connections".into(),
                &child,
            );
        }
    }
    let base = slot
        .interface
        .clone()
        .map(ElementType::Component)
        .or_else(|| slot.component_type.clone())
        .unwrap_or_else(|| tr.empty_type());
    let Some((template, _, _)) = Element::element_without_children(
        &body,
        SmolStr::default(),
        parent.borrow().base_type.clone(),
        legacy,
        diag,
        tr,
        Some(base),
    ) else {
        slot.has_rejected_placeholder = true;
        return true;
    };
    let index_property =
        crate::layout::create_new_prop(&template, "slot-index".into(), Type::Int32).name().clone();
    template.borrow_mut().property_declarations.get_mut(&index_property).unwrap().visibility =
        PropertyVisibility::Output;
    template.borrow_mut().slot_expansion = Some(SlotExpansion {
        node: node.clone(),
        slot_name: name.clone(),
        entry_id,
        index_id: node
            .RepeatedIndex()
            .and_then(|n| parser::identifier_text(&n))
            .unwrap_or_default(),
        index_property,
        projection_slot: None,
    });
    insertion_points.insert(
        insertion_name.into(),
        ChildrenInsertionPoint {
            parent: parent.clone(),
            insertion_index: parent.borrow().children.len(),
            node: ChildInsertionPointNode::CollectionExpansion {
                slot_name: name.clone(),
                node: node.SubElement(),
            },
        },
    );
    parent.borrow_mut().children.push(template);
    Element::place_slot_default(&name, parent, slots, legacy, diag, tr);
    true
}

#[allow(clippy::too_many_arguments)]
fn create_projection(
    node: syntax_nodes::RepeatedElement,
    parent: &ElementRc,
    insertion_points: &mut BTreeMap<String, ChildrenInsertionPoint>,
    slots: &mut Vec<DeclaredSlot>,
    legacy: bool,
    diag: &mut BuildDiagnostics,
    tr: &TypeRegister,
    slot: DeclaredSlot,
    entry_id: SmolStr,
) {
    let name = slot.name.clone();
    let mut points = BTreeMap::new();
    let mut projection_slots = slots.to_vec();
    let template = Element::from_sub_element_node(
        node.SubElement(),
        parent.borrow().base_type.clone(),
        &mut points,
        &mut projection_slots,
        legacy,
        diag,
        tr,
    );
    Element::reject_slot_placeholders(
        diag,
        &mut projection_slots,
        points,
        "a collection projection",
    );
    for (slot, parsed_slot) in slots.iter_mut().zip(projection_slots) {
        slot.has_rejected_placeholder |= parsed_slot.has_rejected_placeholder;
    }
    let projection_slot: SmolStr = format!("$projection-{name}-{}", insertion_points.len()).into();
    let proxy = Element {
        id: projection_slot.clone(),
        base_type: slot
            .interface
            .clone()
            .map(ElementType::Component)
            .or_else(|| slot.component_type.clone())
            .unwrap_or_else(|| tr.empty_type()),
        debug: template.borrow().debug.clone(),
        ..Default::default()
    }
    .make_rc();
    template.borrow_mut().children.push(proxy);
    let index_property =
        crate::layout::create_new_prop(&template, "slot-index".into(), Type::Int32).name().clone();
    let mut declaration = slot;
    declaration.name = projection_slot.clone();
    declaration.is_collection = false;
    declaration.is_default = false;
    declaration.interface = None;
    declaration.component_type = None;
    declaration.defaults.clear();
    slots.push(declaration);
    template.borrow_mut().slot_expansion = Some(SlotExpansion {
        node: node.clone(),
        slot_name: name.clone(),
        entry_id,
        index_id: node
            .RepeatedIndex()
            .and_then(|n| parser::identifier_text(&n))
            .unwrap_or_default(),
        index_property,
        projection_slot: Some(projection_slot.clone()),
    });
    insertion_points.insert(
        projection_slot.to_string(),
        ChildrenInsertionPoint {
            parent: parent.clone(),
            insertion_index: parent.borrow().children.len(),
            node: ChildInsertionPointNode::CollectionProjection {
                slot_name: name,
                node: node.SubElement(),
            },
        },
    );
    parent.borrow_mut().children.push(template);
}
