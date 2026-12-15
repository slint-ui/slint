// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

use by_address::ByAddress;
use itertools::Either;
use std::sync::Arc;

use super::lower_expression::{ExpressionLoweringCtx, ExpressionLoweringCtxInner};
use super::native_class_selection::{dropped_defaults, select_native_class};
use crate::CompilerConfiguration;
use crate::element_type::{ElementType, PropertyLookupMode};
use crate::expression_tree::Expression as tree_Expression;
use crate::langtype::{BuiltinStruct, Struct, StructName, Type};
use crate::llr::item_tree::*;
use crate::namedreference::NamedReference;
use crate::native_class::{NativeClass, PropertyVisibility};
use crate::object_tree::{self, Component, ElementRc};
use crate::property_analysis::PropertyAnalysis;
use smol_str::{SmolStr, format_smolstr};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::rc::Rc;
use typed_index_collections::TiVec;

/// The types the generated module re-exports: every declared struct/enum under its own
/// name (deprecated when not reachable from the public API), the renamed export aliases,
/// and the deprecated pre-rename names. Collision-renamed types are omitted — they were
/// never public.
fn type_exports(
    document: &object_tree::Document,
    exported_roots: &[(Rc<Component>, Vec<SmolStr>)],
) -> Vec<TypeExport> {
    let used_types = document.used_types.borrow();
    let public = public_facing_type_names(document);
    let mut list = Vec::new();
    for ty in &used_types.structs_and_enums {
        let name = match ty {
            Type::Struct(s) => match &s.name {
                StructName::User { name, .. } => Some(name.clone()),
                _ => None,
            },
            Type::Enumeration(en) => Some(en.name.clone()),
            _ => None,
        };
        let Some(name) = name else { continue };
        if used_types.collision_renamed_names.contains(&name) {
            continue;
        }
        let deprecated = !public.contains(&name);
        list.push(TypeExport { exported_name: name.clone(), internal_name: name, deprecated });
    }
    for (internal_name, exported_name) in document.exports.named_type_aliases() {
        list.push(TypeExport { exported_name, internal_name, deprecated: false });
    }
    for (component, names) in exported_roots {
        let (internal_name, aliases) =
            names.split_first().expect("an exported root has at least one export name");
        for exported_name in aliases {
            list.push(TypeExport {
                exported_name: exported_name.clone(),
                internal_name: internal_name.clone(),
                deprecated: false,
            });
        }
        if component.id != *internal_name {
            list.push(TypeExport {
                exported_name: component.id.clone(),
                internal_name: internal_name.clone(),
                deprecated: true,
            });
        }
    }
    for (old_name, new_name) in &used_types.deprecated_type_aliases {
        list.push(TypeExport {
            exported_name: old_name.clone(),
            internal_name: new_name.clone(),
            deprecated: true,
        });
    }
    list
}

/// The names of the structs and enums reachable from the public API: explicitly exported,
/// or used on a public member of an exported component. A type used only privately is not
/// part of the public namespace.
fn public_facing_type_names(
    document: &object_tree::Document,
) -> std::collections::HashSet<SmolStr> {
    let mut public = std::collections::HashSet::new();
    let mut collect = |ty: &Type| {
        crate::langtype::visit_declared_types(ty, &mut |name, _| {
            public.insert(name.clone());
        })
    };
    for (_, export) in document.exports.iter() {
        match export {
            Either::Right(ty) => collect(ty),
            Either::Left(component) => {
                for pd in component.root_element.borrow().property_declarations.values() {
                    if pd.visibility != PropertyVisibility::Private {
                        collect(&pd.property_type);
                    }
                }
            }
        }
    }
    public
}

pub fn lower_to_item_tree(
    document: &crate::object_tree::Document,
    compiler_config: &CompilerConfiguration,
) -> CompilationUnit {
    let mut state = LoweringState::default();

    #[cfg(feature = "bundle-translations")]
    {
        state.translation_builder = document.translation_builder.clone();
    }

    let mut globals = TiVec::new();
    for g in &document.used_types.borrow().globals {
        let count = globals.next_key();
        globals.push(lower_global(g, count, &mut state));
    }
    for (g, l) in document.used_types.borrow().globals.iter().zip(&mut globals) {
        lower_global_expressions(g, &mut state, l);
    }

    for c in &document.used_types.borrow().sub_components {
        let sc = lower_sub_component(c, &mut state, None, compiler_config);
        let idx = state.push_sub_component(sc);
        state.sub_component_mapping.insert(ByAddress(c.clone()), idx);
    }

    let exported_roots: Vec<(Rc<Component>, Vec<SmolStr>)> = document
        .exported_roots()
        .map(|c| {
            let names = document.export_names(&c);
            (c, names)
        })
        .collect();
    let public_components = exported_roots
        .iter()
        .map(|(component, names)| {
            let name = &names[0];
            let top_level_type = if component.inherits_system_tray_icon() {
                TopLevelComponentType::SystemTrayIcon
            } else {
                TopLevelComponentType::Window
            };
            let mut sc = lower_sub_component(component, &mut state, None, compiler_config);
            lower_fixed_size_root_layout_info(component, &mut sc, &mut state);
            let public_properties = public_properties(component, &sc.mapping, &state);
            // For C++ codegen, the root component must have the same name as the public component
            sc.sub_component.name = name.clone();
            let item_tree = ItemTree {
                tree: make_tree(&state, &component.root_element, &sc, &[]),
                root: state.push_sub_component(sc),
            };
            PublicComponent {
                item_tree,
                public_properties,
                private_properties: component.private_properties.borrow().clone(),
                name: name.clone(),
                top_level_type,
            }
        })
        .collect();

    let popup_menu = document.popup_menu_impl.as_ref().map(|c| {
        let sc = lower_sub_component(c, &mut state, None, compiler_config);
        let sub_menu = sc.mapping.map_property_reference(
            &NamedReference::new(&c.root_element, SmolStr::new_static("sub-menu")),
            &state,
        );
        let activated = sc.mapping.map_property_reference(
            &NamedReference::new(&c.root_element, SmolStr::new_static("activated")),
            &state,
        );
        let close = sc.mapping.map_property_reference(
            &NamedReference::new(&c.root_element, SmolStr::new_static("close-popup")),
            &state,
        );
        let entries = sc.mapping.map_property_reference(
            &NamedReference::new(&c.root_element, SmolStr::new_static("entries")),
            &state,
        );
        let item_tree = ItemTree {
            tree: make_tree(&state, &c.root_element, &sc, &[]),
            root: state.push_sub_component(sc),
        };
        PopupMenu { item_tree, sub_menu, activated, close, entries }
    });

    let mut sub_components: TiVec<SubComponentIdx, SubComponent> =
        state.sub_components.into_iter().map(|sc| sc.sub_component).collect();
    make_sub_component_names_unique(&mut sub_components, &public_components);

    let mut root = CompilationUnit {
        public_components,
        globals,
        sub_components,
        used_sub_components: document
            .used_types
            .borrow()
            .sub_components
            .iter()
            .map(|tree_sub_compo| state.sub_component_mapping[&ByAddress(tree_sub_compo.clone())])
            .collect(),
        has_debug_info: compiler_config.debug_info,
        popup_menu,
        type_exports: type_exports(document, &exported_roots),
        #[cfg(feature = "bundle-translations")]
        translations: state.translation_builder.map(|x| x.result()),
        #[cfg(not(feature = "bundle-translations"))]
        translations: None,
        embedded_file_resources: document.embedded_file_resources.borrow().clone(),
    };
    super::optim_passes::run_passes(&mut root);
    root
}

#[derive(Debug, Clone)]
pub enum LoweredElement {
    SubComponent { sub_component_index: SubComponentInstanceIdx },
    NativeItem { item_index: ItemInstanceIdx },
    Repeated { repeated_index: RepeatedElementIdx },
    ComponentPlaceholder { repeated_index: u32 },
}

#[derive(Default, Debug, Clone)]
pub struct LoweredSubComponentMapping {
    pub element_mapping: HashMap<ByAddress<ElementRc>, LoweredElement>,
    pub property_mapping: HashMap<NamedReference, MemberReference>,
    pub repeater_count: u32,
    pub container_count: u32,
}

impl LoweredSubComponentMapping {
    pub fn map_property_reference(
        &self,
        from: &NamedReference,
        state: &LoweringState,
    ) -> MemberReference {
        if let Some(x) = self.property_mapping.get(from) {
            return x.clone();
        }
        if let Some(x) = state.global_properties.get(from) {
            return x.clone();
        }
        let element = from.element();
        if let Some(alias) = element
            .borrow()
            .property_declarations
            .get(from.name())
            .and_then(|x| x.is_alias.as_ref())
        {
            return self.map_property_reference(alias, state);
        }
        match self.element_mapping.get(&element.clone().into()).unwrap() {
            LoweredElement::SubComponent { sub_component_index } => {
                if let ElementType::Component(base) = &element.borrow().base_type {
                    let mut prop_ref = state.map_property_reference(&NamedReference::new(
                        &base.root_element,
                        from.name().clone(),
                    ));
                    if let MemberReference::Relative { parent_level, local_reference } =
                        &mut prop_ref
                    {
                        assert_eq!(*parent_level, 0, "the sub-component had no parents");
                        local_reference.sub_component_path.insert(0, *sub_component_index);
                    }
                    return prop_ref;
                }
                unreachable!()
            }
            LoweredElement::NativeItem { item_index } => {
                // The element's declared property type is authoritative:
                // probing the rtti tables by name at install time would pick
                // the wrong side when a name exists in both the property and
                // callback tables.
                let kind = match element
                    .borrow()
                    .lookup_property(from.name(), PropertyLookupMode::InternalName)
                    .property_type
                {
                    Type::Callback(..) => super::NativeMemberKind::Callback,
                    Type::Function(..) => panic!(
                        "internal error: a builtin function implements {}, not a reference",
                        from.name()
                    ),
                    _ => super::NativeMemberKind::Property,
                };
                MemberReference::Relative {
                    parent_level: 0,
                    local_reference: LocalMemberReference {
                        sub_component_path: Vec::new(),
                        reference: LocalMemberIndex::Native {
                            item_index: *item_index,
                            prop_name: from.name().clone(),
                            kind,
                        },
                    },
                }
            }
            LoweredElement::Repeated { .. } => {
                panic!(
                    "Trying to map property {from:?} on a repeated element {} of type {:?}",
                    element.borrow().id,
                    element.borrow().base_type
                );
            }
            LoweredElement::ComponentPlaceholder { .. } => unreachable!(),
        }
    }
}

pub struct LoweredSubComponent {
    sub_component: SubComponent,
    mapping: LoweredSubComponentMapping,
}

#[derive(Default)]
pub struct LoweringState {
    global_properties: HashMap<NamedReference, MemberReference>,
    sub_components: TiVec<SubComponentIdx, LoweredSubComponent>,
    sub_component_mapping: HashMap<ByAddress<Rc<Component>>, SubComponentIdx>,
    /// The native class selected for each element lowered to an item.
    native_classes: HashMap<ByAddress<ElementRc>, Arc<NativeClass>>,
    #[cfg(feature = "bundle-translations")]
    pub translation_builder: Option<crate::translations::TranslationsBuilder>,
    /// Counter for the unique `struct_assignment{n}` local variable names. Local
    /// to one lowering (a fresh `LoweringState` is created per backend), so the
    /// numbering is deterministic regardless of how many backends run.
    struct_assignment_count: usize,
}

impl LoweringState {
    /// Return a fresh unique name for a temporary used when lowering an
    /// assignment to a struct field.
    pub fn unique_struct_assignment_name(&mut self) -> SmolStr {
        let n = self.struct_assignment_count;
        self.struct_assignment_count += 1;
        format_smolstr!("struct_assignment{n}")
    }

    pub fn map_property_reference(&self, from: &NamedReference) -> MemberReference {
        if let Some(x) = self.global_properties.get(from) {
            return x.clone();
        }

        let element = from.element();
        let sc = self.sub_component(&element.borrow().enclosing_component.upgrade().unwrap());
        sc.mapping.map_property_reference(from, self)
    }

    fn sub_component<'a>(&'a self, component: &Rc<Component>) -> &'a LoweredSubComponent {
        &self.sub_components[self.sub_component_idx(component)]
    }

    /// Returns the `row_child_templates` from an already-lowered sub-component.
    /// Used by the parent's layout expression lowering to read template info
    /// from a repeated Row that was lowered earlier.
    pub fn row_child_templates(
        &self,
        component: &Rc<Component>,
    ) -> Option<Vec<super::RowChildTemplateInfo>> {
        self.sub_components[self.sub_component_idx(component)]
            .sub_component
            .row_child_templates
            .clone()
    }

    fn sub_component_idx(&self, component: &Rc<Component>) -> SubComponentIdx {
        *self.sub_component_mapping.get(&ByAddress(component.clone())).unwrap_or_else(|| {
            debug_assert!(
                false,
                "no entry found for key: component id='{}', available keys: {:?}",
                component.id,
                self.sub_component_mapping.keys().map(|k| k.0.id.clone()).collect::<Vec<_>>()
            );
            unreachable!(
                "component must be registered before querying sub_component_idx: '{}'",
                component.id
            )
        })
    }

    fn push_sub_component(&mut self, sc: LoweredSubComponent) -> SubComponentIdx {
        self.sub_components.push_and_get_key(sc)
    }
}

/// Components with the same name in different files, or nested in such components, get the same
/// name from [`component_id`]: suffix all but the first. The public components keep their name.
fn make_sub_component_names_unique(
    sub_components: &mut TiVec<SubComponentIdx, SubComponent>,
    public_components: &TiVec<PublicComponentIdx, PublicComponent>,
) {
    let public_roots: HashSet<_> = public_components.iter().map(|c| c.item_tree.root).collect();
    let mut seen: HashSet<SmolStr> =
        public_roots.iter().map(|idx| sub_components[*idx].name.clone()).collect();
    for (idx, sc) in sub_components.iter_mut_enumerated() {
        if public_roots.contains(&idx) || seen.insert(sc.name.clone()) {
            continue;
        }
        sc.name = (2..)
            .map(|i| format_smolstr!("{}_{i}", sc.name))
            .find(|name| seen.insert(name.clone()))
            .unwrap();
    }
}

fn component_id(component: &Rc<Component>) -> SmolStr {
    if component.is_global() {
        component.root_element.borrow().id.clone()
    } else if component.from_library.get() {
        component.id.clone()
    } else if component.id.is_empty() {
        let parent =
            component.parent_element().and_then(|e| e.borrow().enclosing_component.upgrade());
        match parent {
            Some(parent) => {
                format_smolstr!("{}_{}", component_id(&parent), component.root_element.borrow().id)
            }
            None => format_smolstr!("Component_{}", component.root_element.borrow().id),
        }
    } else {
        format_smolstr!("{}_{}", component.id, component.root_element.borrow().id)
    }
}

/// Replaces the layout info of a public component's root on each axis whose size is fixed.
/// See `get_fixed_size_root_layout_info`.
fn lower_fixed_size_root_layout_info(
    component: &Rc<Component>,
    sc: &mut LoweredSubComponent,
    state: &mut LoweringState,
) {
    let inner = ExpressionLoweringCtxInner { mapping: &sc.mapping, parent: None, component };
    let mut ctx = ExpressionLoweringCtx { inner, state };
    let constraints = component.root_constraints.borrow();
    for (orientation, layout_info) in [
        (crate::expression_types::Orientation::Horizontal, &mut sc.sub_component.layout_info_h),
        (crate::expression_types::Orientation::Vertical, &mut sc.sub_component.layout_info_v),
    ] {
        if let Some(e) = super::lower_layout_expression::get_fixed_size_root_layout_info(
            &component.root_element,
            &mut ctx,
            &constraints,
            orientation,
        ) {
            *layout_info = e.into();
        }
    }
}

fn lower_sub_component(
    component: &Rc<Component>,
    state: &mut LoweringState,
    parent_context: Option<&ExpressionLoweringCtxInner>,
    compiler_config: &CompilerConfiguration,
) -> LoweredSubComponent {
    let mut sub_component = new_sub_component(component, compiler_config);
    let mut mapping = LoweredSubComponentMapping::default();
    let mut repeated = TiVec::new();
    let mut accessible_prop = Vec::new();
    let mut change_callbacks = Vec::new();
    #[allow(clippy::mutable_key_type, reason = "ByAddress<ElementRc> keys hash by pointer")]
    let mut dropped_bindings = HashSet::new();

    if let Some(parent) = component.parent_element() {
        // Add properties for the model data and index
        if parent.borrow().repeated.as_ref().is_some_and(|x| !x.is_conditional_element) {
            sub_component.properties.push(Property {
                name: "model_data".into(),
                ty: crate::expression_tree::Expression::RepeaterModelReference {
                    element: component.parent_element.borrow().clone(),
                }
                .ty(),
                ..Property::default()
            });
            sub_component.properties.push(Property {
                name: "model_index".into(),
                ty: Type::Int32,
                ..Property::default()
            });
        }
    };

    let s: Option<ElementRc> = None;
    let mut repeater_offset = 0;
    crate::object_tree::recurse_elem(&component.root_element, &s, &mut |element, parent| {
        let elem = element.borrow();
        for (p, x) in &elem.property_declarations {
            if x.is_alias.is_some() {
                continue;
            }
            let reference = if let Type::Function(function) = &x.property_type {
                // TODO: Function could wrap the Rc<langtype::Function>
                //       instead of cloning the return type and args?
                let index = sub_component.functions.push_and_get_key(Function {
                    name: p.clone(),
                    ret_ty: function.return_type.clone(),
                    args: function.args.clone(),
                    // will be replaced later
                    code: super::Expression::CodeBlock(Vec::new()).into(),
                    use_count: Default::default(),
                });
                index.into()
            } else if let Type::Callback(callback) = &x.property_type {
                let index = sub_component.callbacks.push_and_get_key(Callback {
                    name: format_smolstr!("{}_{}", elem.id, p),
                    ret_ty: callback.return_type.clone(),
                    args: callback.args.clone(),
                    ty: Type::Callback(callback.clone()),
                    use_count: 0.into(),
                    needs_tracker: x.expose_in_public_api,
                });
                index.into()
            } else {
                let index = sub_component.properties.push_and_get_key(Property {
                    name: format_smolstr!("{}_{}", elem.id, p),
                    ty: x.property_type.clone(),
                    ..Property::default()
                });
                index.into()
            };
            mapping.property_mapping.insert(
                NamedReference::new(element, p.clone()),
                MemberReference::Relative {
                    parent_level: 0,
                    local_reference: LocalMemberReference {
                        sub_component_path: Vec::new(),
                        reference,
                    },
                },
            );
        }
        if elem.repeated.is_some() {
            let parent = if elem.is_component_placeholder { parent.clone() } else { None };
            let repeated_index = repeated.push_and_get_key((element.clone(), parent));

            if let Some(debug_info) = sub_component.debug_info.as_mut() {
                let added_index = debug_info
                    .repeated_elements
                    .push_and_get_key(crate::diagnostics::Spanned::to_source_location(&*elem));
                debug_assert_eq!(added_index, repeated_index);
            }

            mapping
                .element_mapping
                .insert(element.clone().into(), LoweredElement::Repeated { repeated_index });
            mapping.repeater_count += 1;
            return None;
        }
        match &elem.base_type {
            ElementType::Component(comp) => {
                let ty = state.sub_component_idx(comp);
                let sub_component_index =
                    sub_component.sub_components.push_and_get_key(SubComponentInstance {
                        ty,
                        name: elem.id.clone(),
                        index_in_tree: *elem.item_index.get().unwrap(),
                        index_of_first_child_in_tree: *elem
                            .item_index_of_first_children
                            .get()
                            .unwrap(),
                        repeater_offset,
                    });
                if let Some(debug_info) = sub_component.debug_info.as_mut() {
                    let added_index = debug_info
                        .sub_component_use_sites
                        .push_and_get_key(crate::diagnostics::Spanned::to_source_location(&*elem));
                    debug_assert_eq!(added_index, sub_component_index);
                }
                mapping.element_mapping.insert(
                    element.clone().into(),
                    LoweredElement::SubComponent { sub_component_index },
                );
                repeater_offset += comp.repeater_count();
            }

            ElementType::Builtin(b) => {
                let ty = select_native_class(&elem, b);
                dropped_bindings.extend(
                    dropped_defaults(&elem, b, &ty)
                        .map(|p| (ByAddress(element.clone()), p.clone())),
                );
                state.native_classes.insert(ByAddress(element.clone()), ty.clone());
                let item_index = sub_component.items.push_and_get_key(Item {
                    ty,
                    name: elem.id.clone(),
                    index_in_tree: *elem.item_index.get().unwrap(),
                });
                if let Some(debug_info) = sub_component.debug_info.as_mut() {
                    let item_debug_entries = elem
                        .debug
                        .iter()
                        .map(|element_debug_info| {
                            let source_location = element_debug_info
                                .node
                                .QualifiedName()
                                .map(|qualified_name| {
                                    crate::diagnostics::Spanned::to_source_location(&qualified_name)
                                })
                                .or_else(|| {
                                    element_debug_info
                                        .node
                                        .child_token(crate::parser::SyntaxKind::LBrace)
                                        .map(|left_brace| {
                                            crate::diagnostics::Spanned::to_source_location(
                                                &left_brace,
                                            )
                                        })
                                })
                                .unwrap_or_else(|| {
                                    crate::diagnostics::Spanned::to_source_location(
                                        &element_debug_info.node,
                                    )
                                });
                            super::debug_info::ItemDebugInfo {
                                source_location,
                                qualified_id: element_debug_info.qualified_id.clone(),
                            }
                        })
                        .collect();
                    let added_index = debug_info.items.push_and_get_key(item_debug_entries);
                    debug_assert_eq!(added_index, item_index);
                }
                mapping
                    .element_mapping
                    .insert(element.clone().into(), LoweredElement::NativeItem { item_index });
            }
            _ => unreachable!(),
        };
        for (key, nr) in &elem.accessibility_props.0 {
            // TODO: we also want to split by type (role/string/...)
            let enum_value =
                crate::generator::to_pascal_case(key.strip_prefix("accessible-").unwrap());
            accessible_prop.push((*elem.item_index.get().unwrap(), enum_value, nr.clone()));
        }

        for (prop, expr) in &elem.change_callbacks {
            if !has_runtime_property(state, element, prop) {
                continue;
            }
            change_callbacks
                .push((NamedReference::new(element, prop.clone()), expr.borrow().clone()));
        }

        if compiler_config.debug_info {
            let element_infos = elem.element_infos();
            if !element_infos.is_empty() {
                sub_component.element_infos.insert(*elem.item_index.get().unwrap(), element_infos);
            }
        }

        Some(element.clone())
    });

    // Collect after the walk above: resolving a property reference (e.g. an alias
    // target) can reach elements the walk has not mapped yet.
    if compiler_config.debug_info {
        #[allow(clippy::mutable_key_type, reason = "ByAddress<ElementRc> keys hash by pointer")]
        let mut injected = InjectedElements::new();
        crate::object_tree::recurse_elem(&component.root_element, &(), &mut |element, _| {
            if let Some(injected_for) = &element.borrow().injected_for
                && let Some(source) = injected_for.element.upgrade()
                && state.native_classes.contains_key(&ByAddress(element.clone()))
            {
                injected.entry(ByAddress(source)).or_default().push(element.clone());
            }
        });

        let s: Option<ElementRc> = None;
        crate::object_tree::recurse_elem(&component.root_element, &s, &mut |element, _| {
            let elem = element.borrow();
            if elem.repeated.is_some() {
                return None;
            }
            let item_index = *elem.item_index.get().unwrap();
            let (testable, inspectable) =
                collect_element_properties(element, component, &mapping, state, &injected);
            if !testable.is_empty() {
                sub_component.testable_properties.insert(item_index, testable);
            }
            if elem.injected_for.is_none() {
                sub_component.inspectable_properties.insert(item_index, inspectable);
            }
            Some(element.clone())
        });
    }

    let inner = ExpressionLoweringCtxInner { mapping: &mapping, parent: parent_context, component };
    let mut ctx = ExpressionLoweringCtx { inner, state };

    // Lower repeated components first, so their sub-components (e.g. Row) are available
    // when lowering layout expressions that need to read row_child_templates.
    sub_component.repeated = repeated
        .into_iter()
        .map(|(elem, parent)| {
            lower_repeated_component(&elem, parent, &sub_component, &mut ctx, compiler_config)
        })
        .collect();
    for s in &mut sub_component.sub_components {
        s.repeater_offset +=
            (sub_component.repeated.len() + sub_component.component_containers.len()) as u32;
    }

    crate::generator::handle_property_bindings_init(component, |e, p, binding| {
        if dropped_bindings.contains(&(ByAddress(e.clone()), p.clone())) {
            return;
        }
        let nr = NamedReference::new(e, p.clone());
        let prop = ctx.map_property_reference(&nr);

        if let Type::Function { .. } = nr.ty() {
            let MemberReference::Relative { parent_level, local_reference } = prop else {
                unreachable!()
            };
            assert!(parent_level == 0);
            assert!(local_reference.sub_component_path.is_empty());
            let LocalMemberIndex::Function(function_index) = local_reference.reference else {
                unreachable!()
            };

            sub_component.functions[function_index]
                .code
                .replace(super::lower_expression::lower_expression(&binding.expression, &mut ctx));

            return;
        }

        for tw in &binding.two_way_bindings {
            sub_component.two_way_bindings.push(match tw {
                crate::expression_tree::TwoWayBinding::Property { property, field_access } => {
                    let prop1 = prop.clone();
                    let prop2 = ctx.map_property_reference(property);
                    if prop1 == prop2 && field_access.is_empty() {
                        continue;
                    }
                    TwoWayBinding {
                        prop1,
                        prop2,
                        field_access: field_access.clone(),
                        is_model: None,
                    }
                }
                crate::expression_tree::TwoWayBinding::ModelData {
                    repeated_element,
                    field_access,
                } => TwoWayBinding {
                    prop1: prop.clone(),
                    prop2: super::lower_expression::repeater_special_property(
                        repeated_element,
                        component,
                        PropertyIdx::REPEATER_DATA,
                    ),
                    field_access: field_access.clone(),
                    is_model: Some(PropertyIdx::REPEATER_INDEX),
                },
            });
        }
        if !matches!(binding.expression, tree_Expression::Invalid) {
            let expression =
                super::lower_expression::lower_expression(&binding.expression, &mut ctx).into();

            let is_constant = binding.analysis.as_ref().is_some_and(|a| a.is_const);
            let animation = binding
                .animation
                .as_ref()
                .filter(|_| !is_constant)
                .map(|a| super::lower_expression::lower_animation(a, &mut ctx));

            sub_component.prop_analysis.insert(
                prop.clone(),
                PropAnalysis {
                    property_init: Some(sub_component.property_init.len()),
                    analysis: get_property_analysis(e, p),
                },
            );

            let kind = if matches!(
                e.borrow().lookup_property(p, PropertyLookupMode::InternalName).property_type,
                Type::Struct(s) if matches!(s.name, StructName::Builtin(BuiltinStruct::StateInfo))
            ) {
                BindingKind::State
            } else if is_constant {
                BindingKind::Constant
            } else {
                BindingKind::Normal
            };

            sub_component.property_init.push((
                prop.clone(),
                BindingExpression { expression, animation, kind, use_count: 0.into() },
            ));
        }

        if e.borrow()
            .property_analysis
            .borrow()
            .get(p)
            .is_none_or(|a| a.is_set || a.is_set_externally)
            && let Some(anim) = binding.animation.as_ref()
            && let Animation::Static(anim) =
                super::lower_expression::lower_animation(anim, &mut ctx)
        {
            sub_component.animations.insert(prop.local(), anim);
        }
    });

    sub_component.sub_windows = component
        .sub_windows
        .borrow()
        .iter()
        .map(|sub_window| lower_sub_window(sub_window, &mut ctx, compiler_config))
        .collect();

    sub_component.menu_item_trees = component
        .menu_item_tree
        .borrow()
        .iter()
        .map(|c| {
            let sc = lower_sub_component(c, ctx.state, Some(&ctx.inner), compiler_config);
            ItemTree {
                tree: make_tree(ctx.state, &c.root_element, &sc, &[]),
                root: ctx.state.push_sub_component(sc),
            }
        })
        .collect();

    lower_sub_component_tail(
        &mut sub_component,
        &mut ctx,
        component,
        accessible_prop,
        change_callbacks,
    );

    LoweredSubComponent { sub_component, mapping }
}

fn new_sub_component(
    component: &Rc<Component>,
    compiler_config: &CompilerConfiguration,
) -> SubComponent {
    SubComponent {
        name: component_id(component),
        properties: Default::default(),
        callbacks: Default::default(),
        functions: Default::default(),
        items: Default::default(),
        repeated: Default::default(),
        component_containers: Default::default(),
        sub_windows: Default::default(),
        menu_item_trees: Vec::new(),
        timers: Default::default(),
        sub_components: Default::default(),
        property_init: Default::default(),
        change_callbacks: Default::default(),
        animations: Default::default(),
        two_way_bindings: Default::default(),
        const_properties: Default::default(),
        pre_init_code: Default::default(),
        init_code: Default::default(),
        geometries: Default::default(),
        // just initialize to dummy expression right now and it will be set later
        layout_info_h: super::Expression::BoolLiteral(false).into(),
        layout_info_v: super::Expression::BoolLiteral(false).into(),
        child_of_layout: component.root_element.borrow().child_of_layout,
        grid_layout_input_for_repeated: None,
        flexbox_layout_item_info_for_repeated: None,
        cross_axis_self_alignment_for_repeated: None,
        layout_order_for_repeated: None,
        layout_info_v_constrained_for_repeated: None,
        layout_info_v_at_cross_width_for_repeated: None,
        grid_row_child_cross_width: None,
        is_repeated_row: component
            .root_element
            .borrow()
            .grid_layout_cell
            .as_ref()
            .is_some_and(|c| c.borrow().child_items.is_some()),
        grid_layout_children: Default::default(),
        row_child_templates: None,
        accessible_prop: Default::default(),
        element_infos: Default::default(),
        testable_properties: Default::default(),
        inspectable_properties: Default::default(),
        prop_analysis: Default::default(),
        debug_info: compiler_config.debug_info.then(|| super::debug_info::SubComponentDebugInfo {
            source_location: crate::diagnostics::Spanned::to_source_location(
                &*component.root_element.borrow(),
            ),
            items: Default::default(),
            repeated_elements: Default::default(),
            sub_component_use_sites: Default::default(),
        }),
    }
}

fn lower_sub_component_tail(
    sub_component: &mut SubComponent,
    ctx: &mut ExpressionLoweringCtx,
    component: &Rc<Component>,
    accessible_prop: Vec<(u32, String, NamedReference)>,
    change_callbacks: Vec<(NamedReference, Vec<tree_Expression>)>,
) {
    sub_component.timers = component.timers.borrow().iter().map(|t| lower_timer(t, ctx)).collect();

    for_each_const_properties(ctx.state, component, |elem, n| {
        let x = ctx.map_property_reference(&NamedReference::new(elem, n.clone()));
        // ensure that all const properties have analysis
        sub_component.prop_analysis.entry(x.clone()).or_insert_with(|| PropAnalysis {
            property_init: None,
            analysis: get_property_analysis(elem, n),
        });
        sub_component.const_properties.push(x.local());
    });

    sub_component.pre_init_code = component
        .init_code
        .borrow()
        .font_registration_code
        .iter()
        .map(|e| super::lower_expression::lower_expression(e, ctx).into())
        .collect();

    sub_component.init_code = component
        .init_code
        .borrow()
        .iter_without_font_registration()
        .map(|e| super::lower_expression::lower_expression(e, ctx).into())
        .collect();

    sub_component.layout_info_h = super::lower_layout_expression::get_layout_info(
        &component.root_element,
        ctx,
        &component.root_constraints.borrow(),
        crate::expression_types::Orientation::Horizontal,
        None,
    )
    .into();
    // A root that isn't in a layout measures at a width (see `get_root_layout_info_v`),
    // or an unsized Image gets an infinite height (#12139).
    // A layout cell reads the width it's given, or a wrapping Text measures one line (#13655).
    let root_elem = &component.root_element;
    let measure_at_root_width = root_elem.borrow().layout_info_v_with_constraint.is_some()
        && !root_elem.borrow().child_of_layout;
    sub_component.layout_info_v = if measure_at_root_width {
        super::lower_layout_expression::get_root_layout_info_v(
            root_elem,
            ctx,
            &component.root_constraints.borrow(),
        )
    } else {
        super::lower_layout_expression::get_layout_info(
            root_elem,
            ctx,
            &component.root_constraints.borrow(),
            crate::expression_types::Orientation::Vertical,
            None,
        )
    }
    .into();
    if root_elem.borrow().child_of_flexbox {
        let has_flex_binding = ["cross-axis-self-alignment", "layout-order"]
            .iter()
            .any(|name| crate::layout::binding_reference(root_elem, name).is_some());
        let v_constrained =
            super::lower_layout_expression::get_layout_info_v_constrained_for_repeated(
                ctx,
                root_elem,
                &component.root_constraints.borrow(),
            );
        // Generate the flex item-info accessor when the element sets flex
        // properties, or when it is a height-for-width instance in a column
        // flex, which needs the constrained vertical info.
        if has_flex_binding || v_constrained.is_some() {
            sub_component.flexbox_layout_item_info_for_repeated = Some(
                super::lower_layout_expression::get_flexbox_layout_item_info_for_repeated(
                    ctx, root_elem,
                )
                .into(),
            );
        }
        sub_component.layout_info_v_constrained_for_repeated = v_constrained.map(Into::into);
        sub_component.layout_info_v_at_cross_width_for_repeated =
            super::lower_layout_expression::get_layout_info_v_at_cross_width_for_repeated(
                ctx,
                root_elem,
                &component.root_constraints.borrow(),
                true,
            )
            .map(Into::into);
    } else if let Some(box_orientation) =
        component.root_element.borrow().parent_box_layout_orientation
    {
        // A repeated element in a box layout returns its `cross-axis-self-alignment`
        // through the generated `layout_item_info`, on the cross axis only, and its
        // `layout-order` on the main axis only.
        if let Some(nr) =
            crate::layout::binding_reference(&component.root_element, "cross-axis-self-alignment")
        {
            sub_component.cross_axis_self_alignment_for_repeated = Some((
                box_orientation.orthogonal(),
                super::Expression::PropertyReference(ctx.map_property_reference(&nr)).into(),
            ));
        }
        if let Some(nr) = crate::layout::binding_reference(&component.root_element, "layout-order")
        {
            sub_component.layout_order_for_repeated = Some((
                box_orientation,
                super::Expression::PropertyReference(ctx.map_property_reference(&nr)).into(),
            ));
        }
        // The parent box layout measures a height-for-width instance at the
        // width it lays it out at, through `layout_item_info_at_cross_width` —
        // the plain `layout_info` measures at the instance's preferred width.
        // A vertical layout queries it from its main-axis pass, a horizontal
        // one from its ortho measure pass.
        sub_component.layout_info_v_at_cross_width_for_repeated =
            super::lower_layout_expression::get_layout_info_v_at_cross_width_for_repeated(
                ctx,
                &component.root_element,
                &component.root_constraints.borrow(),
                false,
            )
            .map(Into::into);
    }

    if component.root_element.borrow().grid_layout_cell.is_some() {
        // A GridLayout measures a height-for-width instance at the column width
        // it assigns, through `layout_item_info_at_cross_width`; the plain
        // `layout_info` measures at the instance's preferred width.
        sub_component.layout_info_v_at_cross_width_for_repeated =
            super::lower_layout_expression::get_layout_info_v_at_cross_width_for_repeated(
                ctx,
                &component.root_element,
                &component.root_constraints.borrow(),
                false,
            )
            .map(Into::into);
    }

    if let Some(grid_layout_cell) = component.root_element.borrow().grid_layout_cell.as_ref() {
        let grid_cell_ref = grid_layout_cell.borrow();
        sub_component.grid_layout_input_for_repeated = Some(
            super::lower_layout_expression::get_grid_layout_input_for_repeated(ctx, &grid_cell_ref)
                .into(),
        );

        // Store constraints for children of the Row
        if let Some(children_constraints) = grid_cell_ref.child_items.as_ref() {
            let mut row_child_templates = Vec::new();
            for child_template in children_constraints.iter() {
                match child_template {
                    crate::layout::RowChildTemplate::Static(layout_item) => {
                        let layout_info_h = super::lower_layout_expression::get_layout_info(
                            &layout_item.element,
                            ctx,
                            &layout_item.constraints,
                            crate::expression_types::Orientation::Horizontal,
                            None,
                        );
                        let layout_info_v = super::lower_layout_expression::get_layout_info(
                            &layout_item.element,
                            ctx,
                            &layout_item.constraints,
                            crate::expression_types::Orientation::Vertical,
                            None,
                        );
                        let child_index = sub_component.grid_layout_children.push_and_get_key(
                            super::GridLayoutChildLayoutInfo {
                                layout_info_h: layout_info_h.into(),
                                layout_info_v: layout_info_v.into(),
                            },
                        );
                        row_child_templates
                            .push(super::RowChildTemplateInfo::Static { child_index });
                    }
                    crate::layout::RowChildTemplate::Repeated { repeated_element, .. } => {
                        // Measure this child at the column width the grid
                        // assigns it. The expression is the same for every
                        // child of the Row, so only the first one that needs
                        // it builds it.
                        let cross_width = super::lower_layout_expression::grid_measure_cross_width(
                            ctx,
                            repeated_element,
                            super::lower_layout_expression::GridMeasureIndex::RowChild,
                        );
                        let measure_at_cross_width = cross_width.is_some();
                        if sub_component.grid_row_child_cross_width.is_none() {
                            sub_component.grid_row_child_cross_width = cross_width.map(Into::into);
                        }
                        // Inner repeater: layout_info is computed at runtime per instance.
                        if let Some(super::lower_to_item_tree::LoweredElement::Repeated {
                            repeated_index,
                        }) =
                            ctx.inner.mapping.element_mapping.get(&repeated_element.clone().into())
                        {
                            row_child_templates.push(super::RowChildTemplateInfo::Repeated {
                                repeater_index: *repeated_index,
                                measure_at_cross_width,
                            });
                        }
                    }
                }
            }
            // Always set row_child_templates (even if empty) to mark this as a Row sub-component.
            // An empty row_child_templates (Some([])) means 0 cells per sub-component — correct for empty Rows.
            // Leaving it as None would incorrectly treat it as a column-repeater (1 cell per sub-component).
            sub_component.row_child_templates = Some(row_child_templates);
        }
    }

    sub_component.accessible_prop = accessible_prop
        .into_iter()
        .map(|(idx, key, nr)| {
            let prop = ctx.map_property_reference(&nr);
            let expr = match nr.ty() {
                Type::Bool => super::Expression::Condition {
                    condition: super::Expression::PropertyReference(prop).into(),
                    true_expr: super::Expression::StringLiteral("true".into()).into(),
                    false_expr: super::Expression::StringLiteral("false".into()).into(),
                },
                Type::Int32 | Type::Float32 => super::Expression::Cast {
                    from: super::Expression::PropertyReference(prop).into(),
                    to: Type::String,
                },
                Type::String => super::Expression::PropertyReference(prop),
                Type::Enumeration(ref e) if e.name == "AccessibleRole" => {
                    super::Expression::PropertyReference(prop)
                }
                Type::Enumeration(_) => super::Expression::Cast {
                    from: super::Expression::PropertyReference(prop).into(),
                    to: Type::String,
                },
                Type::Callback(callback) => super::Expression::CallBackCall {
                    callback: prop,
                    arguments: (0..callback.args.len())
                        .map(|index| super::Expression::FunctionParameterReference { index })
                        .collect(),
                },
                _ => panic!("Invalid type for accessible property"),
            };

            ((idx, key), expr.into())
        })
        .collect();

    sub_component.change_callbacks = change_callbacks
        .into_iter()
        .map(|(nr, exprs)| {
            let prop = ctx.map_property_reference(&nr);
            let expr =
                super::lower_expression::lower_expression(&tree_Expression::CodeBlock(exprs), ctx);
            (prop, expr.into())
        })
        .collect();

    crate::object_tree::recurse_elem(&component.root_element, &(), &mut |element, _| {
        let elem = element.borrow();
        if elem.repeated.is_some() {
            return;
        };
        let Some(geom) = &elem.geometry_props else { return };
        let item_index = *elem.item_index.get().unwrap() as usize;
        if item_index >= sub_component.geometries.len() {
            sub_component.geometries.resize(item_index + 1, Default::default());
        }
        sub_component.geometries[item_index] = Some(lower_geometry(geom, ctx).into());
    });
}

/// The elements injected for each element.
type InjectedElements = HashMap<ByAddress<ElementRc>, Vec<ElementRc>>;

/// Collect the properties an element carries, for debug-info introspection:
/// its own declarations, the properties that elements injected for it implement,
/// the declarations the move_declarations pass hoisted off it,
/// and the declarations of its base component chain.
/// A name declared closer to the element shadows the same name further up the chain.
/// Returns the entries of [`SubComponent::testable_properties`]
/// and [`SubComponent::inspectable_properties`].
#[allow(clippy::mutable_key_type, reason = "ByAddress<ElementRc> keys hash by pointer")]
fn collect_element_properties(
    element: &ElementRc,
    component: &Rc<Component>,
    mapping: &LoweredSubComponentMapping,
    state: &LoweringState,
    injected: &InjectedElements,
) -> (Vec<ElementProperty>, Vec<InspectableProperty>) {
    use crate::object_tree::PropertyDeclaration;

    /// The declarations an element declares itself, shadowing declarations first.
    fn shadowing_first(
        decls: &BTreeMap<SmolStr, PropertyDeclaration>,
    ) -> impl Iterator<Item = (&SmolStr, &PropertyDeclaration)> {
        [true, false].into_iter().flat_map(move |shadowing| {
            decls.iter().filter(move |(_, decl)| {
                decl.shadowed_name.is_some() == shadowing && decl.moved_from.is_none()
            })
        })
    }

    struct Listed {
        ty: Type,
        nr: NamedReference,
        testable: bool,
        inspectable: bool,
        negated: bool,
    }

    let mut seen = HashSet::new();
    let mut testable = Vec::new();
    let mut inspectable = Vec::new();
    // Every member claims its name, so an unlisted one still hides a listed one
    // further up the chain.
    let mut claim = |name: &SmolStr, listed: Option<Listed>| {
        if !seen.insert(name.clone()) {
            return;
        }
        let Some(listed) = listed else { return };
        let property = ElementProperty {
            name: name.clone(),
            ty: listed.ty,
            prop: mapping.map_property_reference(&listed.nr, state),
        };
        if listed.testable {
            testable.push(property.clone());
        }
        if listed.inspectable {
            inspectable.push(InspectableProperty { property, negated: listed.negated });
        }
    };
    let listed = |decl: &PropertyDeclaration, owner: &ElementRc, key: &SmolStr| {
        let testable = decl.testable;
        let inspectable = !decl.synthesized;
        (decl.property_type.is_property_type() && (testable || inspectable)).then(|| Listed {
            ty: decl.property_type.clone(),
            nr: NamedReference::new(owner, key.clone()),
            testable,
            inspectable,
            negated: false,
        })
    };

    let elem = element.borrow();
    for (key, decl) in shadowing_first(&elem.property_declarations) {
        claim(decl.declared_name(key), listed(decl, element, key));
    }
    // A shadowing declaration remove_unused_properties dropped still hides the base one.
    for name in elem.shadowing_members.keys() {
        claim(name, None);
    }

    // Before the moved declarations: `opacity` and the like are also a moved declaration,
    // which the optimizer can remove while the injected element still holds the value.
    for injected_element in injected.get(&ByAddress(element.clone())).into_iter().flatten() {
        let class = &state.native_classes[&ByAddress(injected_element.clone())];
        let injected_element_ref = injected_element.borrow();
        let injected_for = injected_element_ref.injected_for.as_ref().unwrap();
        for property in &injected_for.properties {
            let listed = Listed {
                ty: class.lookup_property(&property.property).unwrap().clone(),
                nr: NamedReference::new(injected_element, property.property.clone()),
                testable: false,
                inspectable: true,
                negated: property.negated,
            };
            claim(&property.source_name, Some(listed));
        }
    }

    if !Rc::ptr_eq(element, &component.root_element) {
        let root = component.root_element.borrow();
        for (source_name, root_key) in &elem.moved_property_declarations {
            let decl = root.property_declarations.get(root_key);
            claim(
                source_name,
                decl.and_then(|decl| listed(decl, &component.root_element, root_key)),
            );
        }
    }

    let mut base = elem.base_type.clone();
    while let ElementType::Component(b) = base {
        let base_root = b.root_element.borrow();
        for (key, decl) in shadowing_first(&base_root.property_declarations) {
            claim(decl.declared_name(key), listed(decl, element, key));
        }
        for name in base_root.shadowing_members.keys() {
            claim(name, None);
        }
        base = base_root.base_type.clone();
    }

    (testable, inspectable)
}

fn lower_geometry(
    geom: &crate::object_tree::GeometryProps,
    ctx: &ExpressionLoweringCtx<'_>,
) -> super::Expression {
    let mut fields = BTreeMap::default();
    let mut values = BTreeMap::default();
    for (f, v) in [("x", &geom.x), ("y", &geom.y), ("width", &geom.width), ("height", &geom.height)]
    {
        fields.insert(f.into(), Type::LogicalLength);
        values
            .insert(f.into(), super::Expression::PropertyReference(ctx.map_property_reference(v)));
    }
    super::Expression::Struct { ty: Arc::new(Struct::new(fields, StructName::None)), values }
}

/// Call the given function for each constant property in the Component so one can set
/// `set_constant` on it.
fn for_each_const_properties(
    state: &LoweringState,
    component: &Rc<Component>,
    mut f: impl FnMut(&ElementRc, &SmolStr),
) {
    object_tree::recurse_elem(&component.root_element, &(), &mut |elem: &ElementRc, ()| {
        if elem.borrow().repeated.is_some() {
            return;
        }
        let mut e = elem.clone();
        let mut all_prop = BTreeSet::new();
        loop {
            all_prop.extend(
                e.borrow()
                    .property_declarations
                    .iter()
                    .filter(|(_, x)| {
                        x.property_type.is_property_type() &&
                            !matches!( &x.property_type, Type::Struct(s) if matches!(s.name, StructName::Builtin(BuiltinStruct::StateInfo)))
                    })
                    .map(|(k, _)| k.clone()),
            );
            let base_type = e.borrow().base_type.clone();
            match base_type {
                ElementType::Component(c) => {
                    e = c.root_element.clone();
                }
                ElementType::Builtin(_) => {
                    let mut n = &state.native_classes[&ByAddress(e.clone())];
                    loop {
                        all_prop.extend(
                            n.properties
                                .iter()
                                .filter(|(k, x)| {
                                    x.ty.is_property_type()
                                        && (n.class_name != "Flickable"
                                            || !k.starts_with("content-"))
                                        && k.as_str() != "commands"
                                })
                                .map(|(k, _)| k.clone()),
                        );
                        match n.parent.as_ref() {
                            Some(p) => n = p,
                            None => break,
                        }
                    }
                    break;
                }
                ElementType::Global | ElementType::Interface(_) | ElementType::Error => break,
            }
        }
        for c in all_prop {
            if NamedReference::new(elem, c.clone()).is_constant() {
                f(elem, &c);
            }
        }
    });
}

/// Whether `prop` exists at runtime on `elem`: declared, or in the native class selected for it.
fn has_runtime_property(state: &LoweringState, elem: &ElementRc, prop: &str) -> bool {
    let mut e = elem.clone();
    loop {
        if e.borrow().property_declarations.contains_key(prop) {
            return true;
        }
        let base_type = e.borrow().base_type.clone();
        match base_type {
            ElementType::Component(c) => e = c.root_element.clone(),
            ElementType::Builtin(_) => {
                return state.native_classes[&ByAddress(e)].lookup_property(prop).is_some();
            }
            ElementType::Global | ElementType::Interface(_) | ElementType::Error => return false,
        }
    }
}

fn get_property_analysis(elem: &ElementRc, p: &str) -> crate::property_analysis::PropertyAnalysis {
    let mut a = elem.borrow().property_analysis.borrow().get(p).cloned().unwrap_or_default();
    let mut elem = elem.clone();
    loop {
        if let Some(d) = elem.borrow().property_declarations.get(p) {
            if let Some(nr) = &d.is_alias {
                a.merge(&get_property_analysis(&nr.element(), nr.name()));
            }
            return a;
        }
        let base = elem.borrow().base_type.clone();
        match base {
            ElementType::Builtin(b)
                if b.properties.get(p).is_some_and(|p| p.is_native_output()) =>
            {
                a.is_set = true;
            }
            ElementType::Component(c) => {
                elem = c.root_element.clone();
                if let Some(a2) = elem.borrow().property_analysis.borrow().get(p) {
                    a.merge_with_base(a2);
                }
                continue;
            }
            _ => (),
        };
        return a;
    }
}

fn lower_repeated_component(
    elem: &ElementRc,
    parent_component_container: Option<ElementRc>,
    sub_component: &SubComponent,
    ctx: &mut ExpressionLoweringCtx,
    compiler_config: &CompilerConfiguration,
) -> RepeatedElement {
    let component = elem.borrow().base_type.as_component().clone();
    let sc = lower_sub_component(&component, ctx.state, Some(&ctx.inner), compiler_config);
    lower_repeated_component_body(
        elem,
        parent_component_container,
        sub_component,
        ctx,
        component,
        sc,
    )
}

fn lower_repeated_component_body(
    elem: &ElementRc,
    parent_component_container: Option<ElementRc>,
    sub_component: &SubComponent,
    ctx: &mut ExpressionLoweringCtx,
    component: Rc<Component>,
    sc: LoweredSubComponent,
) -> RepeatedElement {
    let e = elem.borrow();
    let repeated = e.repeated.as_ref().unwrap();

    let listview = repeated.is_listview.as_ref().map(|lv| {
        let geom = component.root_element.borrow().geometry_props.clone().unwrap();
        ListViewInfo {
            content_y: ctx.map_property_reference(&lv.content_y),
            content_height: lv
                .content_height
                .as_ref()
                .map(|content_height| ctx.map_property_reference(content_height)),
            content_width: lv
                .content_width
                .as_ref()
                .map(|content_width| ctx.map_property_reference(content_width)),
            listview_height: ctx.map_property_reference(&lv.listview_height),
            listview_width: ctx.map_property_reference(&lv.listview_width),
            prop_y: sc.mapping.map_property_reference(&geom.y, ctx.state),
            prop_height: sc.mapping.map_property_reference(&lv.row_height, ctx.state),
        }
    });

    let parent_index = parent_component_container.map(|p| *p.borrow().item_index.get().unwrap());
    let container_item_index =
        parent_index.and_then(|pii| sub_component.items.position(|i| i.index_in_tree == pii));

    let dynamic_z = match &e.z_order {
        Some(object_tree::ZOrder::PerInstance(nr)) => {
            Some(sc.mapping.map_property_reference(nr, ctx.state))
        }
        _ => None,
    };

    let tree = make_tree(ctx.state, &component.root_element, &sc, &[]);
    let root = ctx.state.push_sub_component(sc);
    // Register the repeated component in the mapping so it can be looked up
    ctx.state.sub_component_mapping.insert(ByAddress(component.clone()), root);

    RepeatedElement {
        model: super::lower_expression::lower_expression(&repeated.model, ctx).into(),
        sub_tree: ItemTree { tree, root },
        index_prop: (!repeated.is_conditional_element).then_some(PropertyIdx::REPEATER_INDEX),
        data_prop: (!repeated.is_conditional_element).then_some(PropertyIdx::REPEATER_DATA),
        dynamic_z,
        index_in_tree: *e.item_index.get().unwrap(),
        listview,
        container_item_index,
    }
}

fn lower_sub_window(
    sub_window: &object_tree::SubWindow,
    ctx: &mut ExpressionLoweringCtx,
    compiler_config: &CompilerConfiguration,
) -> SubWindow {
    let sc =
        lower_sub_component(&sub_window.component, ctx.state, Some(&ctx.inner), compiler_config);
    let kind = match &sub_window.kind {
        object_tree::SubWindowKind::Popup(popup) => {
            use super::Expression::PropertyReference as PR;
            let position = super::lower_expression::make_struct(
                BuiltinStruct::LogicalPosition,
                [
                    ("x", PR(sc.mapping.map_property_reference(&popup.x, ctx.state))),
                    ("y", PR(sc.mapping.map_property_reference(&popup.y, ctx.state))),
                ],
            );
            SubWindowKind::Popup { position: position.into(), is_tooltip: popup.is_tooltip }
        }
    };
    let item_tree = ItemTree {
        tree: make_tree(ctx.state, &sub_window.component.root_element, &sc, &[]),
        root: ctx.state.push_sub_component(sc),
    };
    SubWindow { item_tree, kind }
}

fn lower_timer(timer: &object_tree::Timer, ctx: &ExpressionLoweringCtx) -> Timer {
    Timer {
        interval: super::Expression::PropertyReference(ctx.map_property_reference(&timer.interval))
            .into(),
        running: super::Expression::PropertyReference(ctx.map_property_reference(&timer.running))
            .into(),
        // TODO: this calls a callback instead of inlining the callback code directly
        triggered: super::Expression::CallBackCall {
            callback: ctx.map_property_reference(&timer.triggered),
            arguments: Vec::new(),
        }
        .into(),
    }
}

/// Lower the globals (but not their expressions as we first need to lower all the global to get proper mapping in the state)
fn lower_global(
    global: &Rc<Component>,
    global_index: GlobalIdx,
    state: &mut LoweringState,
) -> GlobalComponent {
    let mut properties = TiVec::new();
    let mut callbacks = TiVec::new();
    let mut const_properties = TiVec::new();
    let mut prop_analysis = TiVec::new();
    let mut functions = TiVec::new();

    for (p, x) in &global.root_element.borrow().property_declarations {
        if x.is_alias.is_some() {
            continue;
        }
        let nr = NamedReference::new(&global.root_element, p.clone());

        if let Type::Function(function) = &x.property_type {
            // TODO: wrap the Rc<langtype::Function> instead of cloning
            let function_index: FunctionIdx = functions.push_and_get_key(Function {
                name: p.clone(),
                ret_ty: function.return_type.clone(),
                args: function.args.clone(),
                // will be replaced later
                code: super::Expression::CodeBlock(Vec::new()).into(),
                use_count: Default::default(),
            });
            state.global_properties.insert(
                nr.clone(),
                MemberReference::Global { global_index, member: function_index.into() },
            );
            continue;
        } else if let Type::Callback(cb) = &x.property_type {
            let callback_index: CallbackIdx = callbacks.push_and_get_key(Callback {
                name: p.clone(),
                ret_ty: cb.return_type.clone(),
                args: cb.args.clone(),
                ty: x.property_type.clone(),
                use_count: 0.into(),
                needs_tracker: x.expose_in_public_api,
            });
            state.global_properties.insert(
                nr.clone(),
                MemberReference::Global { global_index, member: callback_index.into() },
            );
            continue;
        }

        let property_index: PropertyIdx = properties.push_and_get_key(Property {
            name: p.clone(),
            ty: x.property_type.clone(),
            ..Property::default()
        });

        const_properties.push(nr.is_constant());

        prop_analysis.push(
            global
                .root_element
                .borrow()
                .property_analysis
                .borrow()
                .get(p)
                .cloned()
                .unwrap_or_default(),
        );
        state.global_properties.insert(
            nr.clone(),
            MemberReference::Global { global_index, member: property_index.into() },
        );
    }

    let is_builtin = if let Some(builtin) = global.root_element.borrow().builtin_type() {
        let builtin = &builtin.native_class;
        // We just generate the property so we know how to address them
        for (p, x) in &builtin.properties {
            let property_index = properties.push_and_get_key(Property {
                name: p.clone(),
                ty: x.ty.clone(),
                ..Property::default()
            });
            let nr = NamedReference::new(&global.root_element, p.clone());
            state.global_properties.insert(
                nr,
                MemberReference::Global { global_index, member: property_index.into() },
            );
            prop_analysis.push(PropertyAnalysis {
                // Assume that a builtin global property can always be set from the builtin code
                is_set_externally: true,
                ..global
                    .root_element
                    .borrow()
                    .property_analysis
                    .borrow()
                    .get(p)
                    .cloned()
                    .unwrap_or_default()
            });
        }
        true
    } else {
        false
    };

    GlobalComponent {
        name: global.root_element.borrow().id.clone(),
        init_values: BTreeMap::new(),
        properties,
        callbacks,
        functions,
        change_callbacks: BTreeMap::new(),
        const_properties,
        public_properties: Default::default(),
        private_properties: global.private_properties.borrow().clone(),
        exported: !global.exported_global_names.borrow().is_empty(),
        aliases: global.global_aliases(),
        is_builtin,
        from_library: global.from_library.get(),
        prop_analysis,
    }
}

fn lower_global_expressions(
    global: &Rc<Component>,
    state: &mut LoweringState,
    lowered: &mut GlobalComponent,
) {
    // Note that this mapping doesn't contain anything useful, everything is in the state
    let mapping = LoweredSubComponentMapping::default();
    let inner = ExpressionLoweringCtxInner { mapping: &mapping, parent: None, component: global };
    let mut ctx = ExpressionLoweringCtx { inner, state };

    for (prop, binding) in global.root_element.borrow().bindings_including_synthetic() {
        assert!(binding.borrow().two_way_bindings.is_empty());
        assert!(binding.borrow().animation.is_none());
        let expression =
            super::lower_expression::lower_expression(&binding.borrow().expression, &mut ctx);

        let nr = NamedReference::new(&global.root_element, prop.clone());
        let member_index = match &ctx.state.global_properties[&nr] {
            MemberReference::Global {
                member: LocalMemberIndex::Function(function_index), ..
            } => {
                lowered.functions[*function_index].code.replace(expression);
                continue;
            }
            MemberReference::Global { member, .. } => member.clone(),
            _ => unreachable!(),
        };
        let is_constant = binding.borrow().analysis.as_ref().is_some_and(|a| a.is_const);
        lowered.init_values.insert(
            member_index,
            BindingExpression {
                expression: expression.into(),
                animation: None,
                kind: if is_constant { BindingKind::Constant } else { BindingKind::Normal },
                use_count: 0.into(),
            },
        );
    }

    for (prop, expr) in &global.root_element.borrow().change_callbacks {
        let nr = NamedReference::new(&global.root_element, prop.clone());
        let MemberReference::Global { member: LocalMemberIndex::Property(property_index), .. } =
            ctx.state.global_properties[&nr]
        else {
            unreachable!()
        };
        let expression = super::lower_expression::lower_expression(
            &tree_Expression::CodeBlock(expr.borrow().clone()),
            &mut ctx,
        );
        lowered.change_callbacks.insert(property_index, expression.into());
    }

    if let Some(builtin) = global.root_element.borrow().builtin_type() {
        let builtin = &builtin.native_class;
        if lowered.exported {
            lowered.public_properties = builtin
                .properties
                .iter()
                .map(|(p, c)| {
                    let property_reference = mapping.map_property_reference(
                        &NamedReference::new(&global.root_element, p.clone()),
                        state,
                    );
                    (
                        p.clone(),
                        PublicProperty {
                            display_name: p.clone(),
                            ty: c.ty.clone(),
                            prop: property_reference,
                            visibility: c.property_visibility,
                        },
                    )
                })
                .collect()
        }
    } else {
        lowered.public_properties = public_properties(global, &mapping, state);
    }
}

fn make_tree(
    state: &LoweringState,
    element: &ElementRc,
    component: &LoweredSubComponent,
    sub_component_path: &[SubComponentInstanceIdx],
) -> TreeNode {
    let e = element.borrow();
    let children = e.children.iter().map(|c| make_tree(state, c, component, sub_component_path));
    let repeater_count = component.mapping.repeater_count;

    let zero = || ZSource::Expression(super::Expression::NumberLiteral(0.).into());
    let z_sort_order_property = if e.has_dynamic_z_order() {
        use crate::object_tree::ZOrder;
        let mut z_sources: Vec<ZSource> = Vec::with_capacity(e.children.len());
        for child in e.children.iter() {
            let child_z = child.borrow().z_order.clone();
            match child_z {
                Some(ZOrder::Constant(val)) => {
                    z_sources.push(ZSource::Expression(
                        super::Expression::NumberLiteral(val as f64).into(),
                    ));
                }
                Some(ZOrder::PerInstance(_)) => z_sources.push(ZSource::RepeaterInstances),
                Some(ZOrder::Dynamic(ref nr)) => {
                    match component.mapping.map_property_reference(nr, state) {
                        MemberReference::Relative { parent_level, local_reference } => {
                            // The per-visit sort evaluates in this item tree's own context.
                            debug_assert_eq!(
                                parent_level, 0,
                                "z reference resolved outside the item tree"
                            );
                            // Store the path from the tree root so that consumers don't
                            // need the node's sub_component_path to resolve the reference.
                            let mut full_path = sub_component_path.to_vec();
                            full_path.extend_from_slice(&local_reference.sub_component_path);
                            z_sources.push(ZSource::Expression(
                                super::Expression::PropertyReference(
                                    LocalMemberReference {
                                        sub_component_path: full_path,
                                        reference: local_reference.reference,
                                    }
                                    .into(),
                                )
                                .into(),
                            ));
                        }
                        global @ MemberReference::Global { .. } => {
                            z_sources.push(ZSource::Expression(
                                super::Expression::PropertyReference(global).into(),
                            ));
                        }
                    }
                }
                None => z_sources.push(zero()),
            }
        }
        Some(z_sources)
    } else {
        None
    };

    match component.mapping.element_mapping.get(&ByAddress(element.clone())).unwrap() {
        LoweredElement::SubComponent { sub_component_index } => {
            let sub_component = e.sub_component().unwrap();
            let new_sub_component_path = sub_component_path
                .iter()
                .copied()
                .chain(std::iter::once(*sub_component_index))
                .collect::<Vec<_>>();
            let mut tree_node = make_tree(
                state,
                &sub_component.root_element,
                state.sub_component(sub_component),
                &new_sub_component_path,
            );
            // The children are the sub-component's own plus the instantiating element's,
            // and either side may z-sort, so merge the z sources, padding the other with 0.
            let inner_count = tree_node.children.len();
            tree_node.children.extend(children);
            if z_sort_order_property.is_some() || tree_node.z_sort_order_property.is_some() {
                let mut merged = tree_node
                    .z_sort_order_property
                    .take()
                    .unwrap_or_else(|| (0..inner_count).map(|_| zero()).collect());
                let outer_count = tree_node.children.len() - inner_count;
                merged.extend(
                    z_sort_order_property
                        .unwrap_or_else(|| (0..outer_count).map(|_| zero()).collect()),
                );
                tree_node.z_sort_order_property = Some(merged);
            }
            tree_node.is_accessible |= !e.accessibility_props.0.is_empty();
            tree_node
        }
        LoweredElement::NativeItem { item_index } => TreeNode {
            is_accessible: !e.accessibility_props.0.is_empty(),
            sub_component_path: sub_component_path.into(),
            item_index: itertools::Either::Left(*item_index),
            children: children.collect(),
            z_sort_order_property,
        },
        LoweredElement::Repeated { repeated_index } => TreeNode {
            is_accessible: false,
            sub_component_path: sub_component_path.into(),
            item_index: itertools::Either::Right(usize::from(*repeated_index) as u32),
            children: Vec::new(),
            z_sort_order_property: None,
        },
        LoweredElement::ComponentPlaceholder { repeated_index } => TreeNode {
            is_accessible: false,
            sub_component_path: sub_component_path.into(),
            item_index: itertools::Either::Right(*repeated_index + repeater_count),
            children: Vec::new(),
            z_sort_order_property: None,
        },
    }
}

fn public_properties(
    component: &Component,
    mapping: &LoweredSubComponentMapping,
    state: &LoweringState,
) -> PublicProperties {
    component
        .root_element
        .borrow()
        .property_declarations
        .iter()
        .filter(|(_, c)| c.expose_in_public_api)
        .map(|(p, c)| {
            let property_reference = mapping.map_property_reference(
                &NamedReference::new(&component.root_element, p.clone()),
                state,
            );
            // Recover the source-form identifier from the declaration node
            // (preserves dashes and the original casing). Fall back to the
            // normalized key if no node is attached.
            let display_name = c
                .node
                .as_ref()
                .and_then(|n| {
                    n.child_node(crate::parser::SyntaxKind::DeclaredIdentifier)
                        .and_then(|n| n.child_token(crate::parser::SyntaxKind::Identifier))
                })
                .map(|tok| SmolStr::new(tok.text()))
                .unwrap_or_else(|| c.declared_name(p).clone());
            (
                // A shadowing declaration is exposed under the name it was written with,
                // not the internal name it is stored under
                c.declared_name(p).clone(),
                PublicProperty {
                    display_name,
                    ty: c.property_type.clone(),
                    prop: property_reference,
                    visibility: c.visibility,
                },
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diagnostics::BuildDiagnostics;
    use crate::generator::OutputFormat;
    use crate::parser::parse;
    use crate::source_path::SourcePath;

    fn compile_with_debug_info(
        source: &str,
        inline_all_elements: bool,
        debug_hooks: bool,
    ) -> (crate::object_tree::Document, CompilerConfiguration) {
        let mut diagnostics = BuildDiagnostics::default();
        let syntax_node =
            parse(source.into(), Some(SourcePath::new("test.slint")), None, &mut diagnostics);
        let mut compiler_config = CompilerConfiguration::new(OutputFormat::Interpreter);
        compiler_config.debug_info = true;
        compiler_config.inline_all_elements = inline_all_elements;
        compiler_config.debug_hooks = debug_hooks;
        let (document, diagnostics, type_loader) = crate::poll_ready(crate::compile_syntax_node(
            syntax_node,
            diagnostics,
            compiler_config,
        ));
        assert!(!diagnostics.has_errors(), "{:?}", diagnostics.to_string_vec());
        (document, type_loader.compiler_config)
    }

    fn item_debug_entries(
        compilation_unit: &CompilationUnit,
    ) -> impl Iterator<Item = &[super::super::debug_info::ItemDebugInfo]> {
        compilation_unit.sub_components.iter().flat_map(|sub_component| {
            sub_component
                .debug_info
                .iter()
                .flat_map(|debug_info| debug_info.items.iter().map(Vec::as_slice))
        })
    }

    #[test]
    fn preserves_inlined_item_debug_entries() {
        let source = r#"
component Inner inherits Rectangle { }
export component TestCase inherits Window {
    instance := Inner { }
}
"#;
        let (document, compiler_config) = compile_with_debug_info(source, true, true);
        let mut expected_identities = None;
        for component in document.exported_roots() {
            crate::object_tree::recurse_elem(&component.root_element, &(), &mut |element, &()| {
                let element = element.borrow();
                if element
                    .debug
                    .iter()
                    .any(|entry| entry.qualified_id.as_deref() == Some("TestCase::instance"))
                {
                    expected_identities = Some(
                        element
                            .debug
                            .iter()
                            .map(|entry| entry.qualified_id.clone())
                            .collect::<Vec<_>>(),
                    );
                }
            });
        }
        let compilation_unit = lower_to_item_tree(&document, &compiler_config);
        let entries = item_debug_entries(&compilation_unit)
            .find(|entries| {
                entries
                    .iter()
                    .any(|entry| entry.qualified_id.as_deref() == Some("TestCase::instance"))
                    && entries.len() > 1
            })
            .expect("inlined item debug entries");

        assert_eq!(
            entries.iter().map(|entry| entry.qualified_id.clone()).collect::<Vec<_>>(),
            expected_identities.unwrap()
        );
        let instance_entry = entries
            .iter()
            .find(|entry| entry.qualified_id.as_deref() == Some("TestCase::instance"))
            .unwrap();
        assert_eq!(instance_entry.source_location.span.offset, source.rfind("Inner { }").unwrap());
    }

    #[test]
    fn preserves_optimized_rectangle_debug_entries() {
        let source = r#"
export component TestCase inherits Window {
    container := Rectangle {
        background: red;
        redundant := Rectangle { }
    }
}
"#;
        let (document, compiler_config) = compile_with_debug_info(source, false, false);
        for component in document.exported_roots() {
            crate::passes::optimize_useless_rectangles(&component);
        }
        let compilation_unit = lower_to_item_tree(&document, &compiler_config);
        let entries = item_debug_entries(&compilation_unit)
            .find(|entries| {
                ["TestCase::container", "TestCase::redundant"].into_iter().all(|qualified_id| {
                    entries.iter().any(|entry| entry.qualified_id.as_deref() == Some(qualified_id))
                })
            })
            .expect("optimized rectangle debug entries");

        assert_eq!(entries.len(), 2);
    }

    #[test]
    fn synthetic_wrappers_have_no_item_debug_entries() {
        let source = r#"
export component TestCase inherits Window {
    target := Rectangle {
        opacity: 0.5;
        visible: false;
        transform-rotation: 45deg;
        cache-rendering-hint: true;
    }
}
"#;
        let (document, compiler_config) = compile_with_debug_info(source, false, false);
        let compilation_unit = lower_to_item_tree(&document, &compiler_config);
        let empty_debug_item_classes = compilation_unit
            .sub_components
            .iter()
            .flat_map(|sub_component| {
                sub_component.debug_info.iter().flat_map(|debug_info| {
                    sub_component.items.iter().zip(&debug_info.items).filter_map(
                        |(item, item_debug_entries)| {
                            item_debug_entries.is_empty().then_some(item.ty.class_name.as_str())
                        },
                    )
                })
            })
            .collect::<std::collections::HashSet<_>>();

        for class_name in ["Transform", "Opacity", "Layer", "Clip"] {
            assert!(empty_debug_item_classes.contains(class_name), "missing {class_name}");
        }
    }

    #[test]
    fn repeated_element_debug_entries_follow_repeated_element_indices() {
        let source = r#"
component Entry inherits Rectangle { }
export component TestCase inherits Window {
    for value in 2: first := Entry { }
    for value in 2: second := Entry { }
    if true: conditional := Entry { }
}
"#;
        let (document, compiler_config) = compile_with_debug_info(source, false, false);
        let compilation_unit = lower_to_item_tree(&document, &compiler_config);
        let root_sub_component_index =
            compilation_unit.public_components.first().unwrap().item_tree.root;
        let root_sub_component = &compilation_unit.sub_components[root_sub_component_index];
        let repeated_element_locations =
            &root_sub_component.debug_info.as_ref().unwrap().repeated_elements;
        let expected_offsets =
            source.match_indices("Entry { }").map(|(offset, _)| offset).collect::<Vec<_>>();

        assert_eq!(repeated_element_locations.len(), root_sub_component.repeated.len());
        assert_eq!(expected_offsets.len(), 3);
        for ((repeated_element, source_location), (expected_offset, is_conditional)) in
            root_sub_component
                .repeated
                .iter()
                .zip(repeated_element_locations)
                .zip(expected_offsets.into_iter().zip([false, false, true]))
        {
            assert_eq!(
                source_location.source_file.as_ref().unwrap().path(),
                &SourcePath::new("test.slint")
            );
            assert_eq!(source_location.span.offset, expected_offset);
            assert_eq!(repeated_element.index_prop.is_none(), is_conditional);
            assert_eq!(repeated_element.data_prop.is_none(), is_conditional);
        }
    }
    /// The layout info of the lowered public component's root sub-component, `(horizontal, vertical)`,
    /// in their debug representation.
    fn root_layout_info(source: &str) -> (String, String) {
        let unit = crate::llr::lower_test_source(source);
        let root =
            &unit.sub_components[unit.public_components.iter().next().unwrap().item_tree.root];
        (format!("{:?}", root.layout_info_h.borrow()), format!("{:?}", root.layout_info_v.borrow()))
    }

    #[test]
    fn fixed_size_root_does_not_fold_children() {
        let children = "Rectangle { Rectangle { min-width: 17px; min-height: 23px; } }";
        let folds = |size: &str| {
            let (h, v) = root_layout_info(&format!(
                "export component Main inherits Window {{ {size} {children} }}"
            ));
            (h.contains("NumberLiteral(17.0)"), v.contains("NumberLiteral(23.0)"))
        };
        assert_eq!(folds(""), (true, true));
        assert_eq!(folds("width: 300px; height: 300px;"), (false, false));
        assert_eq!(folds("width: 300px;"), (false, true));
        assert_eq!(folds("height: 300px;"), (true, false));
    }

    #[test]
    fn fixed_width_root_measures_height_without_folding_width() {
        let (h, v) = root_layout_info(
            "export component Main inherits Window { width: 300px; \
             VerticalLayout { Text { wrap: word-wrap; text: \"a b\"; } } }",
        );
        assert!(!h.contains("ImplicitLayoutInfo") && !h.contains("reference: Property("), "{h}");
        // The text is measured at the fixed width, not at the children's horizontal fold.
        assert!(
            v.contains("ImplicitLayoutInfo(Vertical)") && v.contains("NumberLiteral(300.0)"),
            "{v}"
        );
        assert!(
            !v.contains("ImplicitLayoutInfo(Horizontal)") && !v.contains("reference: Property("),
            "{v}"
        );
    }

    /// A shadowing declaration and the `@shadowable` base declaration share a source name;
    /// the introspection table must report the shadowing one,
    /// whichever side of inlining the two declarations end up on.
    #[test]
    fn testable_properties_prefer_the_shadowing_declaration() {
        let source = r#"
component Base inherits Rectangle {
    @shadowable @testable in-out property <string> name: "base";
    Text { text: root.name; }
}
component Derived inherits Base {
    @testable in-out property <int> name: 42;
}
export component TestCase inherits Window {
    d := Derived { }
}
"#;
        assert_eq!(testable_types(source, "name"), [crate::langtype::Type::Int32]);
    }

    #[test]
    fn testable_properties_follow_a_shadowing_chain() {
        let source = r#"
component Base inherits Rectangle {
    @shadowable @testable in-out property <string> name: "base";
    Text { text: root.name; }
}
component Mid inherits Base {
    @shadowable @testable in-out property <int> name: 42;
}
component Derived inherits Mid {
    @testable in-out property <bool> name: true;
}
export component TestCase inherits Window {
    m := Mid { }
    d := Derived { }
}
"#;
        assert_eq!(
            testable_types(source, "name"),
            [crate::langtype::Type::Int32, crate::langtype::Type::Bool]
        );
    }

    /// The types of all listed properties called `name`, in item order.
    fn testable_types(source: &str, name: &str) -> Vec<crate::langtype::Type> {
        let (doc, config) = compile_for_test(source, true);
        let unit = crate::llr::lower_to_item_tree::lower_to_item_tree(&doc, &config);
        unit.sub_components
            .iter()
            .flat_map(|sc| sc.testable_properties.values().flatten())
            .filter(|p| p.name == name)
            .map(|p| p.ty.clone())
            .collect()
    }

    fn compile_for_test(
        source: &str,
        debug_info: bool,
    ) -> (crate::object_tree::Document, crate::CompilerConfiguration) {
        compile_for_test_with(source, debug_info, |_| {})
    }

    fn compile_for_test_with(
        source: &str,
        debug_info: bool,
        configure: impl FnOnce(&mut crate::CompilerConfiguration),
    ) -> (crate::object_tree::Document, crate::CompilerConfiguration) {
        let mut config =
            crate::CompilerConfiguration::new(crate::generator::OutputFormat::Interpreter);
        config.style = Some("fluent".into());
        config.debug_info = debug_info;
        config.experimental_features =
            [crate::ExperimentalFeature::Testable, crate::ExperimentalFeature::Shadowable]
                .into_iter()
                .collect();
        configure(&mut config);
        let mut diags = crate::diagnostics::BuildDiagnostics::default();
        let doc_node = crate::parser::parse(
            source.into(),
            Some(SourcePath::new("testable.slint")),
            None,
            &mut diags,
        );
        let (doc, diag, _) =
            crate::poll_ready(crate::compile_syntax_node(doc_node, diags, config.clone()));
        assert!(!diag.has_errors(), "compile error: {:#?}", diag.to_string_vec());
        (doc, config)
    }

    /// Only `@testable` declarations are listed, whatever their visibility: an unmarked
    /// `in-out` property stays unlisted even though it is public and read, and so does an
    /// unmarked private one that nothing reads (it never survives to the LLR).
    #[test]
    fn only_testable_properties_are_listed() {
        let source = r#"
export component TestCase inherits Window {
    @testable property <int> secret: 42;
    in-out property <int> public: 2;
    property <int> other: 1;
    Text { text: root.public; }
}
"#;
        let (doc, config) = compile_for_test(source, true);
        let unit = crate::llr::lower_to_item_tree::lower_to_item_tree(&doc, &config);
        let names: Vec<_> = unit
            .sub_components
            .iter()
            .flat_map(|sc| sc.testable_properties.values())
            .flatten()
            .map(|p| p.name.clone())
            .collect();
        assert!(names.iter().any(|n| n == "secret"), "'secret' not listed: {names:?}");
        assert!(!names.iter().any(|n| n == "public"), "'public' unexpectedly listed: {names:?}");
        assert!(!names.iter().any(|n| n == "other"), "'other' unexpectedly listed: {names:?}");
    }

    #[test]
    fn testable_property_keeps_its_bound_value() {
        let source = r#"
export component TestCase inherits Window {
    @testable property <int> secret: 42;
}
"#;
        let (doc, config) = compile_for_test(source, true);
        let unit = crate::llr::lower_to_item_tree::lower_to_item_tree(&doc, &config);
        let (sub_component, prop) = unit
            .sub_components
            .iter_enumerated()
            .find_map(|(idx, sc)| {
                sc.testable_properties
                    .values()
                    .flatten()
                    .find(|p| p.name == "secret")
                    .map(|p| (idx, p))
            })
            .expect("no 'secret' entry in testable_properties");
        let ctx = crate::llr::EvaluationContext::new_sub_component(&unit, sub_component, (), None);
        let binding =
            ctx.property_info(&prop.prop).binding.map(|(b, _)| b).expect("no binding for 'secret'");
        assert!(
            !matches!(
                &*binding.expression.borrow(),
                crate::llr::Expression::CodeBlock(v) if v.is_empty()
            ),
            "the binding was blanked out despite the read"
        );
    }

    #[test]
    fn testable_property_removed_without_debug_info() {
        let source = r#"
export component TestCase inherits Window {
    @testable property <int> secret: 42;
}
"#;
        let (doc, _config) = compile_for_test(source, false);
        let test_case = doc
            .inner_components
            .iter()
            .find(|c| c.id == "TestCase")
            .expect("no TestCase component");
        assert!(
            !test_case.root_element.borrow().property_declarations.contains_key("secret"),
            "the unused '@testable' property survived without debug info"
        );
    }

    #[test]
    fn testable_attribute_on_shadowed_base_does_not_leak() {
        let source = r#"
component Base inherits Rectangle {
    @shadowable @testable private property <string> secret: "base";
}
component Derived inherits Base {
    @testable in-out property <int> secret: 42;
}
export component TestCase inherits Window {
    d := Derived { }
}
"#;
        assert_eq!(testable_types(source, "secret"), [crate::langtype::Type::Int32]);
    }

    #[test]
    fn unmarked_shadowing_declaration_hides_a_testable_base() {
        let source = r#"
component Base inherits Rectangle {
    @shadowable @testable in-out property <string> name: "base";
    Text { text: root.name; }
}
component Derived inherits Base {
    in-out property <int> name: 42;
}
export component TestCase inherits Window {
    d := Derived { }
    out property <int> read: d.name;
}
"#;
        assert_eq!(testable_types(source, "name"), []);
    }

    /// The names listed in `inspectable_properties` for the item at `item_index`
    /// of the sub-component called `sub_component`.
    fn inspectable_names(
        source: &str,
        inline_all_elements: bool,
        sub_component: &str,
        item_index: u32,
    ) -> Vec<SmolStr> {
        let (doc, config) = compile_for_test_with(source, true, |config| {
            config.inline_all_elements = inline_all_elements;
        });
        let unit = crate::llr::lower_to_item_tree::lower_to_item_tree(&doc, &config);
        let sc = unit
            .sub_components
            .iter()
            .find(|sc| sc.name == sub_component)
            .unwrap_or_else(|| panic!("no sub-component '{sub_component}'"));
        sc.inspectable_properties
            .get(&item_index)
            .into_iter()
            .flatten()
            .map(|p| p.property.name.clone())
            .collect()
    }

    #[test]
    fn inspectable_properties_list_surviving_declarations() {
        let source = r#"
export component TestCase inherits Window {
    in-out property <int> public: 2;
    property <int> unused: 1;
    t := Text { text: root.public; }
}
"#;
        let names = inspectable_names(source, true, "TestCase", 0);
        assert!(names.iter().any(|n| n == "public"), "'public' not listed: {names:?}");
        assert!(!names.iter().any(|n| n == "unused"), "'unused' listed: {names:?}");
        assert!(
            !names.iter().any(|n| n.starts_with("layoutinfo")),
            "synthesized declarations listed: {names:?}"
        );
    }

    #[test]
    fn inspectable_properties_drop_properties_inlined_in_the_llr() {
        let source = r#"
export component TestCase inherits Window {
    in-out property <int> n;
    property <int> doubled: root.n * 2;
    t := Text { text: root.doubled; }
}
"#;
        let (doc, config) = compile_for_test(source, true);
        let test_case = doc
            .inner_components
            .iter()
            .find(|c| c.id == "TestCase")
            .expect("no TestCase component");
        assert!(
            test_case.root_element.borrow().property_declarations.contains_key("doubled"),
            "'doubled' must reach the LLR for this test to exercise the LLR pruning"
        );
        let unit = crate::llr::lower_to_item_tree::lower_to_item_tree(&doc, &config);
        let names: Vec<_> = unit
            .sub_components
            .iter()
            .flat_map(|sc| sc.inspectable_properties.values().flatten())
            .map(|p| p.property.name.clone())
            .collect();
        assert!(names.iter().any(|n| n == "n"), "'n' not listed: {names:?}");
        assert!(
            !names.iter().any(|n| n == "doubled"),
            "the inlined 'doubled' is listed: {names:?}"
        );
    }

    #[test]
    fn inspectable_properties_of_a_sub_component_instance() {
        let source = r#"
component Bar inherits Rectangle {
    in-out property <int> count: 3;
    Text { text: root.count; }
}
export component TestCase inherits Window {
    in-out property <int> n;
    b := Bar { count: root.n; background: blue; }
}
"#;
        let names = inspectable_names(source, false, "TestCase", 1);
        assert!(names.iter().any(|n| n == "count"), "'count' not listed: {names:?}");
    }

    #[test]
    fn inspectable_properties_attribute_injected_elements_to_their_source() {
        // `Card` gets inlined with `inline_all_elements`, which duplicates `r` and the
        // elements injected for it.
        let source = r#"
component Card inherits Rectangle {
    in-out property <bool> v: true;
    in-out property <float> o: 0.5;
    in-out property <angle> a: 10deg;
    in-out property <bool> c: true;
    r := Rectangle {
        background: blue;
        opacity: root.o;
        visible: root.v;
        drop-shadow-blur: 3px;
        inner-shadow-blur: 2px;
        transform-rotation: root.a;
        clip: root.c;
        cache-rendering-hint: true;
        backdrop-blur: 4px;
    }
}
export component TestCase inherits Window {
    Card { }
}
"#;
        for inline_all_elements in [false, true] {
            let (doc, config) = compile_for_test_with(source, true, |config| {
                config.inline_all_elements = inline_all_elements;
            });
            let unit = crate::llr::lower_to_item_tree::lower_to_item_tree(&doc, &config);
            let lists: Vec<Vec<SmolStr>> = unit
                .sub_components
                .iter()
                .flat_map(|sc| sc.inspectable_properties.values())
                .map(|props| props.iter().map(|p| p.property.name.clone()).collect())
                .collect();
            let r = lists
                .iter()
                .find(|names| names.iter().any(|n| n == "opacity"))
                .unwrap_or_else(|| panic!("no element lists 'opacity': {lists:?}"));
            for name in [
                "visible",
                "drop-shadow-blur",
                "inner-shadow-blur",
                "transform-rotation",
                "clip",
                "cache-rendering-hint",
                "backdrop-blur",
            ] {
                assert!(r.iter().any(|n| n == name), "'{name}' not listed on 'r': {r:?}");
            }
            let negated: Vec<_> = unit
                .sub_components
                .iter()
                .flat_map(|sc| sc.inspectable_properties.values().flatten())
                .filter(|p| p.negated)
                .map(|p| p.property.name.clone())
                .collect();
            assert_eq!(negated, ["visible"]);
        }
    }

    #[test]
    fn inspectable_properties_list_declarations_moved_off_an_element() {
        let source = r#"
export component TestCase inherits Window {
    t := Text { property <int> extra: 1; text: self.extra; }
    TouchArea { clicked => { t.extra += 1; } }
}
"#;
        let (doc, _) = compile_for_test(source, true);
        let test_case = doc.inner_components.iter().find(|c| c.id == "TestCase").unwrap();
        let text = test_case.root_element.borrow().children[0].clone();
        assert!(
            !text.borrow().moved_property_declarations.is_empty(),
            "'extra' must be moved off 't' for this test to exercise moved declarations"
        );
        let text_index = *text.borrow().item_index.get().unwrap();
        let names = inspectable_names(source, true, "TestCase", text_index);
        assert!(names.iter().any(|n| n == "extra"), "'extra' not listed on 't': {names:?}");
    }

    #[test]
    fn inspectable_properties_need_debug_info() {
        let source = r#"
export component TestCase inherits Window {
    t := Text { text: "hi"; }
}
"#;
        let (doc, config) = compile_for_test(source, false);
        let unit = crate::llr::lower_to_item_tree::lower_to_item_tree(&doc, &config);
        assert!(unit.sub_components.iter().all(|sc| sc.inspectable_properties.is_empty()));
    }
}
