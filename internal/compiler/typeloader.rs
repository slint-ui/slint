// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

// cSpell: ignore importident incdir splitn
use smol_str::{SmolStr, ToSmolStr};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};

use crate::diagnostics::{BuildDiagnostics, Diagnostic, Spanned};
use crate::expression_tree::Callable;
use crate::object_tree::{self, Document, ExportedName, Exports};
use crate::parser::{NodeOrToken, SyntaxKind, SyntaxNode, SyntaxToken, syntax_nodes};
use crate::project_file::SlintEdition;
use crate::source_path::SourcePath;
use crate::typeregister::TypeRegister;
use crate::{CompilerConfiguration, expression_tree};
use crate::{element_type, fileaccess, layout, parser};
use core::future::Future;
use itertools::Itertools;

#[allow(clippy::large_enum_variant)]
enum LoadedDocument {
    Document(Document),
    /// A dependency of this file has changed, so we need to re-analyze it.
    /// The file contents have not changed, so we can keep the parsed CST around.
    Invalidated(syntax_nodes::Document),
}

/// Return value of [`TypeLoader::claim_document`].
enum Claim {
    Loaded,
    Invalidated(syntax_nodes::Document, Vec<crate::diagnostics::Diagnostic>),
    Claimed,
}

/// Storage for a cache of all loaded documents
#[derive(Default)]
struct LoadedDocuments {
    /// maps from the canonical file name to the object_tree::Document.
    /// Also contains the error that occurred when parsing the document (and only the parse error, not further semantic errors)
    docs: HashMap<SourcePath, (LoadedDocument, Vec<crate::diagnostics::Diagnostic>)>,
    /// The .slint files that are currently being loaded, potentially asynchronously.
    /// When a task start loading a file, it will add an empty vector to this map, and
    /// the same task will remove the entry from the map when finished, and awake all
    /// wakers.
    currently_loading: HashMap<SourcePath, Vec<std::task::Waker>>,

    /// The dependencies of the currently loaded files.
    /// Maps all the files that depends directly on the key
    dependencies: HashMap<SourcePath, HashSet<SourcePath>>,
}

#[derive(Debug, Clone)]
pub enum ImportKind {
    /// `import {Foo, Bar} from "foo"`
    ImportList(syntax_nodes::ImportIdentifierList),
    /// `import "foo"` without an import list
    FileImport,
    /// re-export types, as per `export ... from "foo"``.
    ModuleReexport(syntax_nodes::ExportsList),
}

#[derive(Debug, Clone)]
pub struct LibraryInfo {
    pub name: String,
    pub package: String,
    #[cfg(feature = "rust")]
    pub module: Option<proc_macro2::TokenStream>,
    pub exports: Vec<ExportedName>,
}

#[derive(Debug, Clone)]
pub struct ImportedTypes {
    pub import_uri_token: SyntaxToken,
    pub import_kind: ImportKind,
    /// The path as written in the import.
    pub file: String,
    /// Where the import was looked up, also when the file wasn't found there.
    pub resolved: Option<SourcePath>,

    /// `import {Foo, Bar} from "@Foo"` where Foo is an external
    /// library located in another crate
    pub library_info: Option<LibraryInfo>,
}

#[derive(Debug)]
pub struct ImportedName {
    // name of export to match in the other file
    pub external_name: SmolStr,
    // name to be used locally
    pub internal_name: SmolStr,
}

impl ImportedName {
    pub fn extract_imported_names(
        import_identifiers: &syntax_nodes::ImportIdentifierList,
    ) -> impl Iterator<Item = ImportedName> + '_ {
        import_identifiers.ImportIdentifier().map(Self::from_node)
    }

    pub fn from_node(importident: syntax_nodes::ImportIdentifier) -> Self {
        let external_name =
            parser::normalize_identifier(importident.ExternalName().text().to_smolstr().trim());

        let internal_name = match importident.InternalName() {
            Some(name_ident) => parser::normalize_identifier(name_ident.text().to_smolstr().trim()),
            None => external_name.clone(),
        };

        ImportedName { internal_name, external_name }
    }
}

/// This function makes a snapshot of the current state of the type loader.
/// This snapshot includes everything: Elements, Components, known types, ...
/// and can be used to roll back to earlier states in the compilation process.
///
/// One way this is used is to create a raw `TypeLoader` for analysis purposes
/// or to load a set of changes, see if those compile and then role back
///
/// The result may be `None` if the `TypeLoader` is actually in the process
/// of loading more documents and is `Some` `TypeLoader` with a copy off all
/// state connected with the original `TypeLoader`.
pub fn snapshot(type_loader: &TypeLoader) -> Option<TypeLoader> {
    let mut snapshotter = Snapshotter {
        component_map: HashMap::new(),
        element_map: HashMap::new(),
        type_register_map: HashMap::new(),
        keep_alive: Vec::new(),
        keep_alive_elements: Vec::new(),
    };
    snapshotter.snapshot_type_loader(type_loader)
}

/// This function makes a snapshot of the current state of the type loader.
/// This snapshot includes everything: Elements, Components, known types, ...
/// and can be used to roll back to earlier states in the compilation process.
///
/// One way this is used is to create a raw `TypeLoader` for analysis purposes
/// or to load a set of changes, see if those compile and then role back
///
/// The result may be `None` if the `TypeLoader` is actually in the process
/// of loading more documents and is `Some` `TypeLoader` with a copy off all
/// state connected with the original `TypeLoader`.
///
/// The Document will be added to the type_loader after it was snapshotted as well.
pub(crate) fn snapshot_with_extra_doc(
    type_loader: &TypeLoader,
    doc: &object_tree::Document,
) -> Option<TypeLoader> {
    let mut snapshotter = Snapshotter {
        component_map: HashMap::new(),
        element_map: HashMap::new(),
        type_register_map: HashMap::new(),
        keep_alive: Vec::new(),
        keep_alive_elements: Vec::new(),
    };
    let mut result = snapshotter.snapshot_type_loader(type_loader);

    snapshotter.create_document(doc);
    let new_doc = snapshotter.snapshot_document(doc);

    snapshotter.finalize();

    if let Some(doc_node) = &new_doc.node {
        let path = doc_node.source_file.path().clone();
        if let Some(r) = &mut result {
            r.all_documents.docs.insert(path, (LoadedDocument::Document(new_doc), Vec::new()));
        }
    }

    result
}

pub(crate) struct Snapshotter {
    component_map:
        HashMap<by_address::ByAddress<Rc<object_tree::Component>>, Weak<object_tree::Component>>,
    element_map:
        HashMap<by_address::ByAddress<object_tree::ElementRc>, Weak<RefCell<object_tree::Element>>>,
    type_register_map:
        HashMap<by_address::ByAddress<Rc<RefCell<TypeRegister>>>, Rc<RefCell<TypeRegister>>>,

    keep_alive: Vec<(Rc<object_tree::Component>, Rc<object_tree::Component>)>,
    keep_alive_elements: Vec<(object_tree::ElementRc, object_tree::ElementRc)>,
}

impl Snapshotter {
    fn snapshot_globals(&mut self, type_loader: &TypeLoader) {
        let registry = type_loader.global_type_registry.clone();
        registry
            .borrow()
            .all_elements()
            .values()
            .filter_map(|ty| match ty {
                element_type::ElementType::Component(c) if c.is_global() => Some(c),
                _ => None,
            })
            .for_each(|c| {
                self.create_component(c);
            });
    }

    fn finalize(&mut self) {
        for (source, target) in &self.keep_alive {
            for (name, point) in source.child_insertion_points.borrow().iter() {
                if let Some(copied) = target.child_insertion_points.borrow_mut().get_mut(name) {
                    copied.parent = self.use_element(&point.parent);
                }
            }
            for (original, copied) in source
                .declared_slots
                .borrow()
                .iter()
                .zip(target.declared_slots.borrow_mut().iter_mut())
            {
                copied.interface =
                    original.interface.as_ref().map(|c| self.use_component(c).upgrade().unwrap());
                copied.component_type = original.component_type.as_ref().map(|ty| match ty {
                    element_type::ElementType::Component(component) => {
                        element_type::ElementType::Component(
                            self.use_component(component).upgrade().unwrap(),
                        )
                    }
                    _ => ty.clone(),
                });
            }
        }
        let mut elements = std::mem::take(&mut self.keep_alive_elements);

        while !elements.is_empty() {
            for (s, t) in elements.iter_mut() {
                self.snapshot_element(s, &mut t.borrow_mut());
            }
            elements = std::mem::take(&mut self.keep_alive_elements);
        }
    }

    fn snapshot_type_loader(&mut self, type_loader: &TypeLoader) -> Option<TypeLoader> {
        self.snapshot_globals(type_loader);

        let all_documents = self.snapshot_loaded_documents(&type_loader.all_documents)?;

        self.finalize();

        Some(TypeLoader {
            all_documents,
            global_type_registry: self.snapshot_type_register(&type_loader.global_type_registry),
            compiler_config: type_loader.compiler_config.clone(),
            resolved_style: type_loader.resolved_style.clone(),
            revision: type_loader.revision,
            // Share the counters so names generated after the snapshot stay unique.
            symbol_counters: type_loader.symbol_counters.clone(),
            json_files: type_loader.json_files.clone(),
            library_projects: type_loader.library_projects.clone(),
            application_projects: type_loader.application_projects.clone(),
            shader_sources: type_loader.shader_sources.clone(),
        })
    }

    pub(crate) fn snapshot_type_register(
        &mut self,
        type_register: &Rc<RefCell<TypeRegister>>,
    ) -> Rc<RefCell<TypeRegister>> {
        if let Some(r) = self.type_register_map.get(&by_address::ByAddress(type_register.clone())) {
            return r.clone();
        }

        let tr = Rc::new(RefCell::new(TypeRegister::default()));
        self.type_register_map.insert(by_address::ByAddress(type_register.clone()), tr.clone());

        *tr.borrow_mut() = self.snapshot_type_register_impl(type_register);

        tr
    }

    fn snapshot_type_register_impl(
        &mut self,
        type_register: &Rc<RefCell<TypeRegister>>,
    ) -> TypeRegister {
        type_register.borrow().snapshot(self)
    }

    fn snapshot_loaded_documents(
        &mut self,
        loaded_documents: &LoadedDocuments,
    ) -> Option<LoadedDocuments> {
        if !loaded_documents.currently_loading.is_empty() {
            return None;
        }

        loaded_documents.docs.values().for_each(|(d, _)| {
            if let LoadedDocument::Document(d) = d {
                self.create_document(d)
            }
        });

        Some(LoadedDocuments {
            docs: loaded_documents
                .docs
                .iter()
                .map(|(p, (d, err))| {
                    (
                        p.clone(),
                        (
                            match d {
                                LoadedDocument::Document(d) => {
                                    LoadedDocument::Document(self.snapshot_document(d))
                                }
                                LoadedDocument::Invalidated(d) => {
                                    LoadedDocument::Invalidated(d.clone())
                                }
                            },
                            err.clone(),
                        ),
                    )
                })
                .collect(),
            currently_loading: Default::default(),
            dependencies: Default::default(),
        })
    }

    fn create_document(&mut self, document: &object_tree::Document) {
        document.inner_components.iter().for_each(|ic| {
            let _ = self.create_component(ic);
        });
        if let Some(popup_menu_impl) = &document.popup_menu_impl {
            let _ = self.create_component(popup_menu_impl);
        }
    }

    fn snapshot_document(&mut self, document: &object_tree::Document) -> object_tree::Document {
        let inner_components = document
            .inner_components
            .iter()
            .map(|ic| {
                Weak::upgrade(&self.use_component(ic))
                    .expect("Components can get upgraded at this point")
            })
            .collect();
        let exports = document.exports.snapshot(self);

        object_tree::Document {
            node: document.node.clone(),
            inner_components,
            inner_types: document.inner_types.clone(),
            local_registry: document.local_registry.snapshot(self),
            custom_fonts: document.custom_fonts.clone(),
            imports: document.imports.clone(),
            exports,
            library_exports: document.library_exports.clone(),
            referenced_file_resources: document.referenced_file_resources.clone(),
            embedded_file_resources: document.embedded_file_resources.clone(),
            #[cfg(feature = "bundle-translations")]
            translation_builder: document.translation_builder.clone(),
            used_types: RefCell::new(self.snapshot_used_sub_types(&document.used_types.borrow())),
            popup_menu_impl: document.popup_menu_impl.as_ref().map(|p| {
                Weak::upgrade(&self.use_component(p))
                    .expect("Components can get upgraded at this point")
            }),
        }
    }

    pub(crate) fn create_component(
        &mut self,
        component: &Rc<object_tree::Component>,
    ) -> Rc<object_tree::Component> {
        let input_address = by_address::ByAddress(component.clone());

        let parent_element = if let Some(pe) = component.parent_element() {
            Rc::downgrade(&self.use_element(&pe))
        } else {
            Weak::default()
        };

        let result = Rc::new_cyclic(|weak| {
            self.component_map.insert(input_address, weak.clone());

            let root_element = self.create_element(&component.root_element);

            let optimized = component.optimized_elements.borrow();
            let elements =
                optimized.iter().map(|o| self.create_element(&o.element)).collect::<Vec<_>>();
            let optimized_elements = RefCell::new(
                optimized
                    .iter()
                    .zip(elements)
                    .map(|(o, element)| object_tree::OptimizedElement {
                        element,
                        former_parent: o
                            .former_parent
                            .upgrade()
                            .and_then(|parent| {
                                self.element_map.get(&by_address::ByAddress(parent)).cloned()
                            })
                            .unwrap_or_default(),
                    })
                    .collect(),
            );

            let child_insertion_points =
                RefCell::new(component.child_insertion_points.borrow().clone());
            let declared_slots = component.declared_slots.clone();

            let sub_windows = RefCell::new(
                component
                    .sub_windows
                    .borrow()
                    .iter()
                    .map(|p| self.snapshot_sub_window(p))
                    .collect(),
            );
            let timers = RefCell::new(
                component.timers.borrow().iter().map(|p| self.snapshot_timer(p)).collect(),
            );
            let root_constraints = RefCell::new(
                self.snapshot_layout_constraints(&component.root_constraints.borrow()),
            );
            let menu_item_tree = component
                .menu_item_tree
                .borrow()
                .iter()
                .map(|it| self.create_component(it))
                .collect::<Vec<_>>()
                .into();
            object_tree::Component {
                node: component.node.clone(),
                id: component.id.clone(),
                child_insertion_points,
                declared_slots,
                exported_global_names: RefCell::new(
                    component.exported_global_names.borrow().clone(),
                ),
                used: component.used.clone(),
                init_code: RefCell::new(component.init_code.borrow().clone()),
                inherits_popup_window: std::cell::Cell::new(component.inherits_popup_window.get()),
                optimized_elements,
                parent_element: RefCell::new(parent_element),
                sub_windows,
                timers,
                menu_item_tree,
                private_properties: RefCell::new(component.private_properties.borrow().clone()),
                root_constraints,
                root_element,
                from_library: core::cell::Cell::new(false),
            }
        });
        self.keep_alive.push((component.clone(), result.clone()));
        result
    }

    pub(crate) fn use_component(
        &self,
        component: &Rc<object_tree::Component>,
    ) -> Weak<object_tree::Component> {
        self.component_map
            .get(&by_address::ByAddress(component.clone()))
            .expect("Component (Weak!) must exist at this point.")
            .clone()
    }

    pub(crate) fn create_element(
        &mut self,
        element: &object_tree::ElementRc,
    ) -> object_tree::ElementRc {
        let enclosing_component = if let Some(ec) = element.borrow().enclosing_component.upgrade() {
            self.use_component(&ec)
        } else {
            Weak::default()
        };

        let elem = element.borrow();

        let r = Rc::new_cyclic(|weak| {
            self.element_map.insert(by_address::ByAddress(element.clone()), weak.clone());

            let children = elem.children.iter().map(|c| self.create_element(c)).collect();

            RefCell::new(object_tree::Element {
                id: elem.id.clone(),
                enclosing_component,
                children,
                debug: elem.debug.clone(),
                ..Default::default()
            })
        });

        self.keep_alive_elements.push((element.clone(), r.clone()));
        r
    }

    fn create_and_snapshot_element(
        &mut self,
        element: &object_tree::ElementRc,
    ) -> object_tree::ElementRc {
        let target = self.create_element(element);
        self.snapshot_element(element, &mut target.borrow_mut());
        target
    }

    pub(crate) fn use_element(&self, element: &object_tree::ElementRc) -> object_tree::ElementRc {
        Weak::upgrade(
            &self
                .element_map
                .get(&by_address::ByAddress(element.clone()))
                .expect("Elements should have been known at this point")
                .clone(),
        )
        .expect("Must be able to upgrade here")
    }

    pub(crate) fn use_element_weak(
        &self,
        element: &object_tree::ElementWeak,
    ) -> object_tree::ElementWeak {
        element.upgrade().map_or_else(Weak::default, |el| Rc::downgrade(&self.use_element(&el)))
    }

    fn snapshot_element(
        &mut self,
        element: &object_tree::ElementRc,
        target_element: &mut object_tree::Element,
    ) {
        let elem = element.borrow();

        target_element.base_type = self.snapshot_element_type(&elem.base_type);
        target_element.slot_target = elem.slot_target.clone();
        target_element.slot_default = elem.slot_default.clone();
        target_element.empty_slot_assignments = elem.empty_slot_assignments.clone();
        target_element.forwarded_slots = elem.forwarded_slots.clone();
        target_element.is_typed_slot = elem.is_typed_slot;
        target_element.slot_collection = elem.slot_collection;
        target_element.from_rejected_slot_assignment = elem.from_rejected_slot_assignment;
        target_element.slot_expansion = elem.slot_expansion.clone();
        target_element.implement_statements =
            elem.implement_statements.iter().map(|statement| statement.snapshot(self)).collect();

        target_element.transitions = elem
            .transitions
            .iter()
            .map(|t| object_tree::Transition {
                direction: t.direction,
                state_id: t.state_id.clone(),
                property_animations: t
                    .property_animations
                    .iter()
                    .map(|(nr, sl, el)| {
                        (nr.snapshot(self), sl.clone(), self.create_and_snapshot_element(el))
                    })
                    .collect(),
                catch_all_property_animation: t
                    .catch_all_property_animation
                    .clone()
                    .map(|(sl, el)| (sl, self.create_and_snapshot_element(&el))),
                node: t.node.clone(),
            })
            .collect();

        target_element.bindings = elem
            .bindings_including_synthetic()
            .map(|(k, v)| {
                let bm = v.borrow();
                let binding = self.snapshot_binding_expression(&bm);
                (k.clone(), RefCell::new(binding))
            })
            .collect();
        target_element.states = elem
            .states
            .iter()
            .map(|s| object_tree::State {
                id: s.id.clone(),
                condition: s.condition.as_ref().map(|c| self.snapshot_expression(c)),
                property_changes: s
                    .property_changes
                    .iter()
                    .map(|(nr, expr, spc)| {
                        let nr = nr.snapshot(self);
                        let expr = self.snapshot_expression(expr);
                        (nr, expr, spc.clone())
                    })
                    .collect(),
                selection: s.selection.clone(),
            })
            .collect();
        target_element.repeated =
            elem.repeated.as_ref().map(|r| object_tree::RepeatedElementInfo {
                model: self.snapshot_expression(&r.model),
                model_location: r.model_location.clone(),
                model_data_id: r.model_data_id.clone(),
                index_id: r.index_id.clone(),
                is_conditional_element: r.is_conditional_element,
                is_listview: r.is_listview.as_ref().map(|lv| object_tree::ListViewInfo {
                    content_y: lv.content_y.snapshot(self),
                    content_height: lv.content_height.as_ref().map(|height| height.snapshot(self)),
                    content_width: lv.content_width.as_ref().map(|width| width.snapshot(self)),
                    listview_height: lv.listview_height.snapshot(self),
                    listview_width: lv.listview_width.snapshot(self),
                    ensure_row_visible: lv.ensure_row_visible.as_ref().map(|e| e.snapshot(self)),
                    row_height: lv.row_height.snapshot(self),
                }),
            });

        target_element.accessibility_props = object_tree::AccessibilityProps(
            elem.accessibility_props.0.iter().map(|(k, v)| (k.clone(), v.snapshot(self))).collect(),
        );
        target_element.geometry_props =
            elem.geometry_props.as_ref().map(|gp| object_tree::GeometryProps {
                x: gp.x.snapshot(self),
                y: gp.y.snapshot(self),
                width: gp.width.snapshot(self),
                height: gp.height.snapshot(self),
            });
        target_element.property_declarations = elem
            .property_declarations
            .iter()
            .map(|(k, v)| {
                let decl = object_tree::PropertyDeclaration {
                    property_type: v.property_type.clone(),
                    node: v.node.clone(),
                    expose_in_public_api: v.expose_in_public_api,
                    is_alias: v.is_alias.as_ref().map(|a| a.snapshot(self)),
                    visibility: v.visibility,
                    pure: v.pure,
                    shadowed_name: v.shadowed_name.clone(),
                    shadowable: v.shadowable,
                    testable: v.testable,
                    moved_from: v.moved_from.clone(),
                    deprecated: v.deprecated.clone(),
                    synthesized: v.synthesized,
                };
                (k.clone(), decl)
            })
            .collect();
        target_element.shadowing_members = elem.shadowing_members.clone();
        target_element.layout_info_prop =
            elem.layout_info_prop.as_ref().map(|(n1, n2)| (n1.snapshot(self), n2.snapshot(self)));
        target_element.property_analysis = RefCell::new(elem.property_analysis.borrow().clone());

        target_element.change_callbacks = elem
            .change_callbacks
            .iter()
            .map(|(k, v)| {
                let exprs = v.borrow().iter().map(|e| self.snapshot_expression(e)).collect();
                (k.clone(), RefCell::new(exprs))
            })
            .collect();
        target_element.child_of_layout = elem.child_of_layout;
        target_element.child_of_flexbox = elem.child_of_flexbox;
        target_element.default_fill_parent = elem.default_fill_parent;
        target_element.has_sub_window_child = elem.has_sub_window_child;
        target_element.inline_depth = elem.inline_depth;
        target_element.is_component_placeholder = elem.is_component_placeholder;
        target_element.is_flickable_content = elem.is_flickable_content;
        target_element.is_legacy_syntax = elem.is_legacy_syntax;
        target_element.item_index = elem.item_index.clone();
        target_element.item_index_of_first_children = elem.item_index_of_first_children.clone();
        target_element.named_references = elem.named_references.snapshot(self);
    }

    fn snapshot_binding_expression(
        &mut self,
        binding_expression: &expression_tree::BindingExpression,
    ) -> expression_tree::BindingExpression {
        expression_tree::BindingExpression {
            expression: self.snapshot_expression(&binding_expression.expression),
            span: binding_expression.span.clone(),
            priority: binding_expression.priority,
            from_state: binding_expression.from_state,
            from_source: binding_expression.from_source,
            animation: binding_expression.animation.as_ref().map(|pa| match pa {
                object_tree::PropertyAnimation::Static(element) => {
                    object_tree::PropertyAnimation::Static(
                        self.create_and_snapshot_element(element),
                    )
                }
                object_tree::PropertyAnimation::Transition { state_ref, animations } => {
                    object_tree::PropertyAnimation::Transition {
                        state_ref: self.snapshot_expression(state_ref),
                        animations: animations
                            .iter()
                            .map(|tpa| object_tree::TransitionPropertyAnimation {
                                state_id: tpa.state_id,
                                direction: tpa.direction,
                                animation: self.create_and_snapshot_element(&tpa.animation),
                            })
                            .collect(),
                    }
                }
            }),
            analysis: binding_expression.analysis.as_ref().map(|a| {
                expression_tree::BindingAnalysis {
                    is_in_binding_loop: a.is_in_binding_loop.clone(),
                    is_const: a.is_const,
                    no_external_dependencies: a.no_external_dependencies,
                }
            }),
            two_way_bindings: binding_expression
                .two_way_bindings
                .iter()
                .map(|twb| match twb {
                    crate::expression_tree::TwoWayBinding::Property { property, field_access } => {
                        crate::expression_tree::TwoWayBinding::Property {
                            property: property.snapshot(self),
                            field_access: field_access.clone(),
                        }
                    }
                    crate::expression_tree::TwoWayBinding::ModelData {
                        repeated_element,
                        field_access,
                    } => crate::expression_tree::TwoWayBinding::ModelData {
                        repeated_element: self.use_element_weak(repeated_element),
                        field_access: field_access.clone(),
                    },
                })
                .collect(),
        }
    }

    pub(crate) fn snapshot_element_type(
        &mut self,
        element_type: &element_type::ElementType,
    ) -> element_type::ElementType {
        // Components need to get adapted, the rest is fine I think...
        match element_type {
            element_type::ElementType::Component(component) => {
                // Some components that will get compiled out later...
                element_type::ElementType::Component(
                    Weak::upgrade(&self.use_component(component))
                        .expect("I can unwrap at this point"),
                )
            }
            element_type::ElementType::Interface(base) => {
                element_type::ElementType::Interface(base.as_ref().map(|component| {
                    Weak::upgrade(&self.use_component(component))
                        .expect("I can unwrap at this point")
                }))
            }
            _ => element_type.clone(),
        }
    }

    fn snapshot_used_sub_types(
        &mut self,
        used_types: &object_tree::UsedSubTypes,
    ) -> object_tree::UsedSubTypes {
        let globals = used_types
            .globals
            .iter()
            .map(|component| {
                Weak::upgrade(&self.use_component(component)).expect("Looking at a known component")
            })
            .collect();
        let structs_and_enums = used_types.structs_and_enums.clone();
        let sub_components = used_types
            .sub_components
            .iter()
            .map(|component| {
                Weak::upgrade(&self.use_component(component)).expect("Looking at a known component")
            })
            .collect();
        let library_types_imports = used_types.library_types_imports.clone();
        let library_global_imports = used_types.library_global_imports.clone();
        object_tree::UsedSubTypes {
            globals,
            structs_and_enums,
            sub_components,
            library_types_imports,
            library_global_imports,
            deprecated_type_aliases: Vec::new(),
            collision_renamed_names: Default::default(),
        }
    }

    fn snapshot_sub_window(
        &mut self,
        sub_window: &object_tree::SubWindow,
    ) -> object_tree::SubWindow {
        object_tree::SubWindow {
            component: Weak::upgrade(&self.use_component(&sub_window.component))
                .expect("Looking at a known component"),
            parent_element: self.use_element(&sub_window.parent_element),
            kind: match &sub_window.kind {
                object_tree::SubWindowKind::Popup(popup_window) => {
                    object_tree::SubWindowKind::Popup(object_tree::PopupWindow {
                        x: popup_window.x.snapshot(self),
                        y: popup_window.y.snapshot(self),
                        close_policy: popup_window.close_policy.clone(),
                        is_tooltip: popup_window.is_tooltip,
                        is_open: popup_window
                            .is_open
                            .as_ref()
                            .map(|is_open| is_open.snapshot(self)),
                    })
                }
            },
        }
    }

    fn snapshot_timer(&mut self, timer: &object_tree::Timer) -> object_tree::Timer {
        object_tree::Timer {
            interval: timer.interval.snapshot(self),
            running: timer.running.snapshot(self),
            triggered: timer.triggered.snapshot(self),
            element: timer.element.clone(),
        }
    }

    fn snapshot_layout_constraints(
        &mut self,
        layout_constraints: &layout::LayoutConstraints,
    ) -> layout::LayoutConstraints {
        layout::LayoutConstraints {
            min_width: layout_constraints.min_width.as_ref().map(|lc| lc.snapshot(self)),
            max_width: layout_constraints.max_width.as_ref().map(|lc| lc.snapshot(self)),
            min_height: layout_constraints.min_height.as_ref().map(|lc| lc.snapshot(self)),
            max_height: layout_constraints.max_height.as_ref().map(|lc| lc.snapshot(self)),
            preferred_width: layout_constraints
                .preferred_width
                .as_ref()
                .map(|lc| lc.snapshot(self)),
            preferred_height: layout_constraints
                .preferred_height
                .as_ref()
                .map(|lc| lc.snapshot(self)),
            horizontal_stretch: layout_constraints
                .horizontal_stretch
                .as_ref()
                .map(|lc| lc.snapshot(self)),
            vertical_stretch: layout_constraints
                .vertical_stretch
                .as_ref()
                .map(|lc| lc.snapshot(self)),
            fixed_width: layout_constraints.fixed_width,
            fixed_height: layout_constraints.fixed_height,
            local: layout_constraints.local.clone(),
        }
    }

    fn snapshot_expression(
        &mut self,
        expr: &expression_tree::Expression,
    ) -> expression_tree::Expression {
        use expression_tree::Expression;
        match expr {
            Expression::PropertyReference(nr) => Expression::PropertyReference(nr.snapshot(self)),
            Expression::ElementReference(el) => {
                Expression::ElementReference(self.use_element_weak(el))
            }
            Expression::ElementImage { element, source_location } => Expression::ElementImage {
                element: Box::new(self.snapshot_expression(element)),
                source_location: source_location.clone(),
            },
            Expression::RepeaterIndexReference { element } => {
                Expression::RepeaterIndexReference { element: self.use_element_weak(element) }
            }
            Expression::RepeaterModelReference { element } => {
                Expression::RepeaterModelReference { element: self.use_element_weak(element) }
            }
            Expression::StoreLocalVariable { name, value } => Expression::StoreLocalVariable {
                name: name.clone(),
                value: Box::new(self.snapshot_expression(value)),
            },
            Expression::StructFieldAccess { base, name } => Expression::StructFieldAccess {
                base: Box::new(self.snapshot_expression(base)),
                name: name.clone(),
            },
            Expression::ArrayIndex { array, index } => Expression::ArrayIndex {
                array: Box::new(self.snapshot_expression(array)),
                index: Box::new(self.snapshot_expression(index)),
            },
            Expression::Cast { from, to } => {
                Expression::Cast { from: Box::new(self.snapshot_expression(from)), to: to.clone() }
            }
            Expression::CodeBlock(exprs) => {
                Expression::CodeBlock(exprs.iter().map(|e| self.snapshot_expression(e)).collect())
            }
            Expression::FunctionCall { function, arguments, source_location } => {
                Expression::FunctionCall {
                    function: match function {
                        Callable::Callback(nr) => Callable::Callback(nr.snapshot(self)),
                        Callable::Function(nr) => Callable::Function(nr.snapshot(self)),
                        Callable::Builtin(b) => Callable::Builtin(b.clone()),
                    },
                    arguments: arguments.iter().map(|e| self.snapshot_expression(e)).collect(),
                    source_location: source_location.clone(),
                }
            }
            Expression::SelfAssignment { lhs, rhs, op, node } => Expression::SelfAssignment {
                lhs: Box::new(self.snapshot_expression(lhs)),
                rhs: Box::new(self.snapshot_expression(rhs)),
                op: *op,
                node: node.clone(),
            },
            Expression::BinaryExpression { lhs, rhs, op, .. } => Expression::BinaryExpression {
                lhs: Box::new(self.snapshot_expression(lhs)),
                rhs: Box::new(self.snapshot_expression(rhs)),
                op: *op,
                source_location: None,
            },
            Expression::UnaryOp { sub, op } => {
                Expression::UnaryOp { sub: Box::new(self.snapshot_expression(sub)), op: *op }
            }
            Expression::Condition { condition, true_expr, false_expr, .. } => {
                Expression::Condition {
                    condition: Box::new(self.snapshot_expression(condition)),
                    true_expr: Box::new(self.snapshot_expression(true_expr)),
                    false_expr: Box::new(self.snapshot_expression(false_expr)),
                    source_location: None,
                }
            }
            Expression::Array { element_ty, values } => Expression::Array {
                element_ty: element_ty.clone(),
                values: values.iter().map(|e| self.snapshot_expression(e)).collect(),
            },
            Expression::Struct { ty, values } => Expression::Struct {
                ty: ty.clone(),
                values: values
                    .iter()
                    .map(|(k, v)| (k.clone(), self.snapshot_expression(v)))
                    .collect(),
            },
            Expression::PathData(path) => Expression::PathData(match path {
                expression_tree::Path::Elements(path_elements) => expression_tree::Path::Elements(
                    path_elements
                        .iter()
                        .map(|p| {
                            expression_tree::PathElement {
                                element_type: p.element_type.clone(), // builtin should be OK to clone
                                bindings: p
                                    .bindings
                                    .iter()
                                    .map(|(k, v)| {
                                        (
                                            k.clone(),
                                            RefCell::new(
                                                self.snapshot_binding_expression(&v.borrow()),
                                            ),
                                        )
                                    })
                                    .collect(),
                            }
                        })
                        .collect(),
                ),
                expression_tree::Path::Events(ex1, ex2) => expression_tree::Path::Events(
                    ex1.iter().map(|e| self.snapshot_expression(e)).collect(),
                    ex2.iter().map(|e| self.snapshot_expression(e)).collect(),
                ),
                expression_tree::Path::Commands(ex) => {
                    expression_tree::Path::Commands(Box::new(self.snapshot_expression(ex)))
                }
            }),
            Expression::LinearGradient { angle, color_space, stops } => {
                Expression::LinearGradient {
                    angle: Box::new(self.snapshot_expression(angle)),
                    color_space: *color_space,
                    stops: stops
                        .iter()
                        .map(|(e1, e2)| {
                            (self.snapshot_expression(e1), self.snapshot_expression(e2))
                        })
                        .collect(),
                }
            }
            Expression::RadialGradient { center, shape, color_space, stops } => {
                Expression::RadialGradient {
                    center: center.as_ref().map(|(cx, cy)| {
                        (
                            Box::new(self.snapshot_expression(cx)),
                            Box::new(self.snapshot_expression(cy)),
                        )
                    }),
                    shape: shape.map(|r| self.snapshot_expression(r)),
                    color_space: *color_space,
                    stops: stops
                        .iter()
                        .map(|(e1, e2)| {
                            (self.snapshot_expression(e1), self.snapshot_expression(e2))
                        })
                        .collect(),
                }
            }
            Expression::ConicGradient { from_angle, center, color_space, stops } => {
                Expression::ConicGradient {
                    from_angle: Box::new(self.snapshot_expression(from_angle)),
                    center: center.as_ref().map(|(cx, cy)| {
                        (
                            Box::new(self.snapshot_expression(cx)),
                            Box::new(self.snapshot_expression(cy)),
                        )
                    }),
                    color_space: *color_space,
                    stops: stops
                        .iter()
                        .map(|(e1, e2)| {
                            (self.snapshot_expression(e1), self.snapshot_expression(e2))
                        })
                        .collect(),
                }
            }
            Expression::ReturnStatement(expr) => Expression::ReturnStatement(
                expr.as_ref().map(|e| Box::new(self.snapshot_expression(e))),
            ),
            Expression::LayoutCacheAccess {
                layout_cache_prop,
                index,
                repeater_index,
                entries_per_item,
            } => Expression::LayoutCacheAccess {
                layout_cache_prop: layout_cache_prop.snapshot(self),
                index: *index,
                repeater_index: repeater_index
                    .as_ref()
                    .map(|e| Box::new(self.snapshot_expression(e))),
                entries_per_item: *entries_per_item,
            },
            Expression::GridRepeaterCacheAccess {
                layout_cache_prop,
                index,
                repeater_index,
                stride,
                child_offset,
                inner_repeater_index,
                entries_per_item,
            } => Expression::GridRepeaterCacheAccess {
                layout_cache_prop: layout_cache_prop.snapshot(self),
                index: *index,
                repeater_index: Box::new(self.snapshot_expression(repeater_index)),
                stride: Box::new(self.snapshot_expression(stride)),
                child_offset: *child_offset,
                inner_repeater_index: inner_repeater_index
                    .as_ref()
                    .map(|e| Box::new(self.snapshot_expression(e))),
                entries_per_item: *entries_per_item,
            },
            Expression::MinMax { ty, op, lhs, rhs } => Expression::MinMax {
                ty: ty.clone(),
                lhs: Box::new(self.snapshot_expression(lhs)),
                rhs: Box::new(self.snapshot_expression(rhs)),
                op: *op,
            },
            Expression::SlotCollectionMetadata(nr) => {
                Expression::SlotCollectionMetadata(nr.snapshot(self))
            }
            Expression::MouseCursor(cursor) => {
                use crate::expression_types::MouseCursorInner;
                Expression::MouseCursor(match cursor {
                    MouseCursorInner::BuiltIn(e) => {
                        MouseCursorInner::BuiltIn(Box::new(self.snapshot_expression(e)))
                    }
                    MouseCursorInner::CustomMouseCursor { image, hotspot_x, hotspot_y } => {
                        MouseCursorInner::CustomMouseCursor {
                            image: Box::new(self.snapshot_expression(image)),
                            hotspot_x: Box::new(self.snapshot_expression(hotspot_x)),
                            hotspot_y: Box::new(self.snapshot_expression(hotspot_y)),
                        }
                    }
                })
            }
            _ => expr.clone(),
        }
    }
}

/// A library whose entry in `library-paths` names its project file.
struct LibraryProject {
    source_path: SourcePath,
    /// The directory of the project file, which holds the library's files.
    root: SourcePath,
    main: Option<SourcePath>,
    edition: SlintEdition,
    include_paths: Vec<PathBuf>,
    library_paths: HashMap<String, PathBuf>,
    fonts: ProjectFonts,
}

type ProjectFonts = Vec<(crate::project_file::FontEntry, crate::diagnostics::SourceLocation)>;

impl LibraryProject {
    /// Compares the paths as text, since `file` may come from an editor URL.
    fn is_main(&self, file: &SourcePath) -> bool {
        self.main.as_ref().is_some_and(|main| main.to_string() == file.to_string())
    }
}

/// The settings for the files of the application, or of a library with a project file.
struct ProjectSettings<'a> {
    include_paths: &'a [PathBuf],
    library_paths: &'a HashMap<String, PathBuf>,
}

/// Makes the project roots and the library project files of `compiler_config` absolute, like the
/// path of a changed file that an editor passes to `TypeLoader::drop_document`.
fn make_project_paths_absolute(compiler_config: &mut CompilerConfiguration) {
    use crate::project_file::normalize_project_file_path;
    for path in compiler_config.library_paths.values_mut() {
        if crate::project_file::is_project_file(path)
            && let Some(absolute) =
                normalize_project_file_path(SourcePath::new(&*path)).into_native_path()
        {
            *path = absolute;
        }
    }
    for root in &mut compiler_config.project_roots {
        *root = normalize_project_file_path(root.clone());
    }
}

/// Returns whether `file` is in the directory `root`, or below it.
fn is_within(root: &SourcePath, file: &SourcePath) -> bool {
    match (root, file) {
        (SourcePath::File(root), SourcePath::File(file)) => file.starts_with(root),
        (_, SourcePath::Builtin(_)) => false,
        _ => root.to_url().zip(file.to_url()).is_some_and(|(root, file)| {
            file.as_str()
                .strip_prefix(root.as_str().trim_end_matches('/'))
                .is_some_and(|rest| rest.starts_with('/'))
        }),
    }
}

pub struct TypeLoader {
    pub global_type_registry: Rc<RefCell<TypeRegister>>,
    pub compiler_config: CompilerConfiguration,
    /// The style that was specified in the compiler configuration, but resolved. So "native" for example is resolved to the concrete
    /// style.
    pub resolved_style: String,
    /// The revision in the TypeLoader marks changes to the TypeLoader.
    /// Any changes should increase the revision number via [Self::bump_revision]
    revision: u64,
    all_documents: LoadedDocuments,
    /// Counters for the deterministic unique symbol names generated by the
    /// passes. Shared across all documents of the compilation so the names stay
    /// unique even after inlining merges components from different documents.
    pub symbol_counters: Rc<crate::symbol_counters::SymbolCounters>,
    /// The files read by `@from-json(...)` calls, by resolved path.
    json_files: HashMap<SourcePath, Rc<std::io::Result<String>>>,
    /// The library project files by path, or why one failed to load, reported when an import uses
    /// the library.
    library_projects: HashMap<SourcePath, Result<Rc<LibraryProject>, Diagnostic>>,
    /// The fonts of each of the application's project files that loaded.
    application_projects: HashMap<SourcePath, ProjectFonts>,
    /// The contents of the files that `@shader-url` refers to, or why they failed to load.
    pub shader_sources: HashMap<SourcePath, Result<Rc<str>, String>>,
}

struct BorrowedTypeLoader<'a> {
    tl: &'a mut TypeLoader,
    diag: &'a mut BuildDiagnostics,
}

impl TypeLoader {
    pub fn new(mut compiler_config: CompilerConfiguration, diag: &mut BuildDiagnostics) -> Self {
        make_project_paths_absolute(&mut compiler_config);
        let mut style = compiler_config.style.clone().unwrap_or_else(|| "fluent".into());

        if style == "native" {
            style = get_native_style(&mut diag.all_loaded_files);
        }

        let symbol_counters = crate::symbol_counters::SymbolCounters::shared();
        let global_type_registry = crate::typeregister::TypeRegister::builtin();
        global_type_registry
            .borrow_mut()
            .set_experimental_features(compiler_config.experimental_features);
        let myself = Self {
            global_type_registry,
            compiler_config,
            resolved_style: style.clone(),
            revision: 0,
            all_documents: Default::default(),
            symbol_counters,
            json_files: Default::default(),
            library_projects: HashMap::new(),
            application_projects: HashMap::new(),
            shader_sources: HashMap::new(),
        };

        let mut known_styles = fileaccess::styles();
        known_styles.push("native");
        if !known_styles.contains(&style.as_ref())
            && myself
                .find_file_in_include_path(None, &format!("{style}/std-widgets.slint"))
                .is_none()
        {
            diag.push_diagnostic_with_span(
                format!(
                    "Style {} is not known. Use one of the builtin styles [{}] or make sure your custom style is found in the include directories",
                    style,
                    known_styles.join(", ")
                ),
                Default::default(),
                crate::diagnostics::DiagnosticLevel::Error,
            );
        }

        myself
    }

    /// Replaces the compiler configuration, forgets the library projects of the previous one,
    /// and invalidates every document.
    pub fn set_compiler_config(&mut self, mut compiler_config: CompilerConfiguration) {
        make_project_paths_absolute(&mut compiler_config);
        self.compiler_config = compiler_config;
        self.library_projects.clear();
        self.application_projects.clear();
        self.invalidate_all_documents();
    }

    fn bump_revision(&mut self) {
        self.revision = self.revision.wrapping_add(1);
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Drop a document from the TypeLoader and invalidate all of its dependencies.
    /// Returns the list of all (transitive) dependencies.
    ///
    /// This forces the compiler to entirely reload the document from scratch.
    /// To only cause a re-analyze, but not a reparse, use [Self::invalidate_document]
    pub fn drop_document(
        &mut self,
        path: &SourcePath,
    ) -> Result<HashSet<SourcePath>, std::io::Error> {
        let dependencies = if self.library_projects.contains_key(path) {
            // The nested library projects of the changed one may have changed too
            self.library_projects.clear();
            self.invalidate_all_documents()
        } else if self.application_projects.remove(path).is_some() {
            self.invalidate_all_documents()
        } else {
            let dependencies = self.invalidate_document(path);
            self.all_documents.docs.remove(path);
            dependencies
        };
        self.bump_revision();

        if self.all_documents.currently_loading.contains_key(path) {
            Err(std::io::Error::new(ErrorKind::InvalidInput, format!("{path} is still loading")))
        } else {
            Ok(dependencies)
        }
    }

    /// Invalidates every document, and returns their paths and the paths of their dependencies.
    pub fn invalidate_all_documents(&mut self) -> HashSet<SourcePath> {
        let mut dependencies = HashSet::new();
        for document in self.all_files().cloned().collect::<Vec<_>>() {
            dependencies.extend(self.invalidate_document(&document));
            dependencies.insert(document);
        }
        dependencies
    }

    /// Invalidate a document and all its dependencies.
    ///
    /// This will keep the CST of the document in cache, but mark that it needs to be re-analyzed
    /// to reconstruct its types.
    ///
    /// To entirely forget a document and cause a complete re-parse, use [Self::drop_document].
    pub fn invalidate_document(&mut self, path: &SourcePath) -> HashSet<SourcePath> {
        if let Some((d, _)) = self.all_documents.docs.get_mut(path) {
            if let LoadedDocument::Document(doc) = d {
                for dependents in self.all_documents.dependencies.values_mut() {
                    dependents.remove(path);
                }
                match doc.node.take() {
                    None => {
                        self.all_documents.docs.remove(path);
                    }
                    Some(n) => {
                        *d = LoadedDocument::Invalidated(n);
                    }
                };
            } else {
                return HashSet::new();
            }
        } else {
            // If a document is not in the TypeLoader, it may still have dependencies,
            // as another document may have tried to import it, but it failed (e.g. the file didn't exist).
            // So still invalidate all dependencies, even if the file is not in the TypeLoader.
            // (Fallthrough)
        }
        let deps = self.all_documents.dependencies.remove(path).unwrap_or_default();
        let mut extra_deps = HashSet::new();
        for dep in &deps {
            extra_deps.extend(self.invalidate_document(dep));
        }
        extra_deps.extend(deps);
        self.bump_revision();
        extra_deps
    }

    /// Imports of files that don't have the .slint extension are returned.
    pub async fn load_dependencies_recursively<'a>(
        &'a mut self,
        doc: &'a syntax_nodes::Document,
        diag: &'a mut BuildDiagnostics,
        registry_to_populate: &'a Rc<RefCell<TypeRegister>>,
    ) -> (Vec<ImportedTypes>, Exports) {
        let state = RefCell::new(BorrowedTypeLoader { tl: self, diag });
        Self::load_library_projects(&state).await;
        Self::load_dependencies_recursively_impl(
            &state,
            doc,
            registry_to_populate,
            &Default::default(),
        )
        .await
    }

    async fn load_dependencies_recursively_impl<'a: 'b, 'b>(
        state: &'a RefCell<BorrowedTypeLoader<'a>>,
        doc: &'b syntax_nodes::Document,
        registry_to_populate: &'b Rc<RefCell<TypeRegister>>,
        import_stack: &'b HashSet<SourcePath>,
    ) -> (Vec<ImportedTypes>, Exports) {
        Self::load_json_files(state, doc).await;
        Self::load_shader_sources(state, doc).await;

        let mut imports = Vec::new();
        let mut dependencies_futures = Vec::new();
        for mut import in Self::collect_dependencies(state, doc) {
            Self::use_library_project(state, &import);
            let error = state.borrow().tl.library_import_error(
                Some(import.import_uri_token.source_file.path()),
                &import.file,
            );
            if let Some(error) = error {
                state.borrow_mut().diag.push_error(error, &import.import_uri_token);
                continue;
            }
            // The embedded files import each other by that path, so only a
            // document outside them is rejected.
            if SourcePath::new(&import.file).is_builtin()
                && !import.import_uri_token.source_file.path().is_builtin()
            {
                state.borrow_mut().diag.push_error(
                    format!(
                        "Cannot import \"{}\": the files built into the compiler are internal. Import the widgets from \"std-widgets.slint\"",
                        import.file
                    ),
                    &import.import_uri_token,
                );
                continue;
            }

            // The path shapes that don't resolve relative to the importing
            // file. Rejecting them here, before any search path is consulted,
            // keeps the Slint SC error the only diagnostic and leaves the
            // named file unread. No builtin file imports this way, so skipping
            // the load can't leave a builtin document half-loaded.
            #[cfg(feature = "slint-sc")]
            if state.borrow().diag.slint_sc {
                let rejected = if import.file.starts_with('@') {
                    Some("Library imports are")
                } else if crate::source_path::is_absolute(&import.file) {
                    Some("Absolute import paths are")
                } else {
                    None
                };
                if let Some(feature) = rejected {
                    state.borrow_mut().diag.slint_sc_error(feature, &import.import_uri_token);
                    continue;
                }
            }

            if matches!(import.import_kind, ImportKind::FileImport) {
                if let Some(path) = state.borrow().tl.resolve_import_path(
                    Some(&import.import_uri_token.clone().into()),
                    &import.file,
                ) {
                    import.resolved = Some(path);
                } else if crate::fileaccess::is_font_file(&import.file) {
                    let importing_file = import.import_uri_token.source_file.path();
                    // Slint ≤ 1.18 resolved also font files relative to the file itself by accident.
                    let too_deep = importing_file.join(&import.file).filter(SourcePath::exists);
                    let path = if let Some(too_deep) = too_deep {
                        let suggested = import
                            .file
                            .strip_prefix("..")
                            .and_then(|rest| rest.strip_prefix(['/', '\\']))
                            .unwrap_or(&import.file);
                        if import.import_uri_token.source_file.edition_from(SlintEdition::V1_20) {
                            state.borrow_mut().diag.push_error(
                                format!(
                                    "Cannot load \"{}\" relative to the importing file rather than its directory. Import it as \"{}\"",
                                    import.file, suggested
                                ),
                                &import.import_uri_token,
                            );
                        } else {
                            state.borrow_mut().diag.push_warning(
                                format!(
                                    "Loading \"{}\" relative to the importing file rather than its directory is deprecated. \
                                     Files should be imported relative to their import location, as \"{}\"",
                                    import.file, suggested
                                ),
                                &import.import_uri_token,
                            );
                        }
                        too_deep
                    } else {
                        importing_file
                            .parent()
                            .join(&import.file)
                            .unwrap_or_else(|| SourcePath::new(&import.file))
                    };
                    import.resolved = Some(path);
                }
                if crate::fileaccess::is_font_file(&import.file) {
                    let importing_file = import.import_uri_token.source_file.path();
                    let warning = state.borrow().tl.font_import_warning(importing_file, &import);
                    if let Some(warning) = warning {
                        state.borrow_mut().diag.push_warning(warning, &import.import_uri_token);
                    }
                }
                imports.push(import);
                continue;
            }

            dependencies_futures.push(Box::pin(async move {
                #[cfg(feature = "experimental-library-module")]
                let import_file = import.file.clone();
                #[cfg(feature = "experimental-library-module")]
                if let Some(maybe_library_import) = import_file.strip_prefix('@')
                    && let Ok(library_name) = std::env::var(format!(
                        "DEP_{}_SLINT_LIBRARY_NAME",
                        maybe_library_import.to_uppercase()
                    ))
                    && library_name == maybe_library_import
                {
                    let library_slint_source = std::env::var(format!(
                        "DEP_{}_SLINT_LIBRARY_SOURCE",
                        maybe_library_import.to_uppercase()
                    ))
                    .unwrap_or_default();

                    import.file = library_slint_source;

                    if let Ok(library_package) = std::env::var(format!(
                        "DEP_{}_SLINT_LIBRARY_PACKAGE",
                        maybe_library_import.to_uppercase()
                    )) {
                        #[cfg(feature = "rust")]
                        let module = std::env::var(format!(
                            "DEP_{}_SLINT_LIBRARY_MODULE",
                            maybe_library_import.to_uppercase()
                        ))
                        .ok()
                        .as_deref()
                        .map(crate::generator::rust::parse_rust_module)
                        .transpose()
                        .unwrap_or_else(|error| {
                            state.borrow_mut().diag.push_error(
                                error.to_string(),
                                &import.import_uri_token,
                            );
                            None
                        });
                        import.library_info = Some(LibraryInfo {
                            name: library_name,
                            package: library_package,
                            #[cfg(feature = "rust")]
                            module,
                            exports: Vec::new(),
                        });
                    } else {
                        // This should never happen
                        let mut state = state.borrow_mut();
                        state.diag.push_error(
                            format!(
                                "DEP_{}_SLINT_LIBRARY_PACKAGE is missing for external library import",
                                maybe_library_import.to_uppercase()
                            ),
                            &import.import_uri_token.parent(),
                        );
                    }
                }

                let doc_path = Self::ensure_document_loaded(
                    state,
                    import.file.as_str(),
                    Some(import.import_uri_token.clone().into()),
                    import_stack.clone(),
                )
                .await;
                (import, doc_path)
            }));
        }

        let mut reexports = None;
        let mut has_star_reexport = false;
        std::future::poll_fn(|cx| {
            dependencies_futures.retain_mut(|fut| {
                let core::task::Poll::Ready((mut import, doc_path)) = fut.as_mut().poll(cx) else { return true; };
                let doc_path = match doc_path {
                    Ok(doc_path) => doc_path,
                    Err(Some(doc_path)) => {
                        // Even if the import failed (e.g. the file doesn't exist), we need to add it to the document imports so that
                        // the dependency graph is correct and we can retry loading the document if the imported file changes or is created.
                        import.resolved = Some(doc_path);
                        imports.push(import);

                        return false;
                    }
                    Err(None) => return false,
                };
                let mut state = state.borrow_mut();
                let state: &mut BorrowedTypeLoader<'a> = &mut state;
                let Some(doc) = state.tl.get_document(&doc_path) else {
                    panic!("Just loaded document not available")
                };

                // The widget library and the styles are built into the
                // compiler and aren't part of the subset. This catches the
                // "std-widgets.slint" spelling, which only becomes a builtin
                // path here; naming the embedded path is rejected earlier, for
                // every mode. Their own imports reach this too, but the error
                // is suppressed for a builtin referencing file.
                #[cfg(feature = "slint-sc")]
                if doc_path.is_builtin() {
                    state.diag.slint_sc_error(
                        &format!("Importing the builtin file '{}' is", import.file),
                        &import.import_uri_token,
                    );
                }

                match &import.import_kind {
                    ImportKind::ImportList(imported_types) => {
                        let mut imported_types = ImportedName::extract_imported_names(imported_types).peekable();
                        if imported_types.peek().is_some() {
                            Self::register_imported_types(doc, &import, imported_types, registry_to_populate, state.diag);

                            #[cfg(feature = "experimental-library-module")]
                            if let Some(library_info) = import.library_info.as_mut() {
                                library_info.exports =
                                    doc.exports.iter().map(|(exported_name, _compo_or_type)| {
                                        exported_name.clone()
                                    }).collect();
                            }
                        } else {
                            state.diag.push_error("Import names are missing. Please specify which types you would like to import".into(), &import.import_uri_token.parent());
                        }
                    }
                    ImportKind::ModuleReexport(export_module_syntax_node) => {
                        let exports = reexports.get_or_insert_with(Exports::default);
                        if let Some(star_reexport) = export_module_syntax_node.ExportModule().and_then(|x| x.child_token(SyntaxKind::Star))
                        {
                            if has_star_reexport {
                                state.diag.push_error("re-exporting modules is only allowed once per file".into(), &star_reexport);
                                return false;
                            }
                            has_star_reexport = true;
                            exports.add_reexports(
                                doc.exports.iter().map(|(exported_name, compo_or_type)| {
                                    let exported_name = ExportedName {
                                        name: exported_name.name.clone(),
                                        name_ident: (**export_module_syntax_node).clone(),
                                    };
                                    (exported_name, compo_or_type.clone())
                                }),
                                state.diag,
                            );
                        } else if export_module_syntax_node.ExportSpecifier().next().is_none() {
                            state.diag.push_error("Import names are missing. Please specify which types you would like to re-export".into(), export_module_syntax_node);
                        } else {
                            let e = export_module_syntax_node
                                .ExportSpecifier()
                                .filter_map(|e| {
                                    let (imported_name, exported_name) = ExportedName::from_export_specifier(&e);
                                    let Some(r) = doc.exports.find(&imported_name) else {
                                        state.diag.push_error(format!("No exported type called '{imported_name}' found in \"{doc_path}\""), &e);
                                        return None;
                                    };
                                    Some((exported_name, r))
                                })
                                .collect::<Vec<_>>();
                            exports.add_reexports(e, state.diag);
                        }
                    }
                    ImportKind::FileImport => {
                        unreachable!("FileImport should have been handled above")
                    }
                }
                import.resolved = Some(doc_path);
                imports.push(import);
                false
            });
            if dependencies_futures.is_empty() {
                core::task::Poll::Ready(())
            } else {
                core::task::Poll::Pending
            }
        }).await;
        (imports, reexports.unwrap_or_default())
    }

    pub async fn import_component(
        &mut self,
        file_to_import: &str,
        type_name: &str,
        diag: &mut BuildDiagnostics,
    ) -> Option<Rc<object_tree::Component>> {
        let state = RefCell::new(BorrowedTypeLoader { tl: self, diag });
        Self::load_library_projects(&state).await;
        let doc_path =
            match Self::ensure_document_loaded(&state, file_to_import, None, Default::default())
                .await
            {
                Ok(doc_path) => doc_path,
                Err(_) => return None,
            };

        let Some(doc) = self.get_document(&doc_path) else {
            panic!("Just loaded document not available")
        };

        doc.exports.find(type_name).and_then(|compo_or_type| compo_or_type.left())
    }

    /// Append a possibly relative path to a base path.
    pub fn resolve_import_path(
        &self,
        import_token: Option<&NodeOrToken>,
        maybe_relative_path_or_url: &str,
    ) -> Option<SourcePath> {
        let referencing_file = import_token.and_then(|tok| tok.source_file()).map(|f| f.path());
        if let Some(maybe_library_import) = maybe_relative_path_or_url.strip_prefix('@') {
            self.find_file_in_library_path(referencing_file, maybe_library_import)
        } else {
            self.find_file_in_include_path(referencing_file, maybe_relative_path_or_url).or_else(
                || {
                    referencing_file
                        .and_then(|file| file.parent().join(maybe_relative_path_or_url))
                        .filter(SourcePath::exists)
                },
            )
        }
    }

    /// The file that `@from-json(path)` reads, where `node` is the `@from-json(...)` call.
    pub fn resolve_from_json_path(&self, node: &SyntaxNode, path: &str) -> SourcePath {
        Some(path)
            .filter(|path| !crate::source_path::is_absolute(path))
            .and_then(|path| self.resolve_import_path(Some(&node.clone().into()), path))
            .unwrap_or_else(|| {
                node.source_file.path().parent().join(path).unwrap_or_else(|| SourcePath::new(path))
            })
    }

    /// The content of a file read for `@from-json(...)`, as resolved by [`Self::resolve_from_json_path`].
    /// `None` if the file wasn't read while loading the document.
    pub fn from_json_file(&self, path: &SourcePath) -> Option<Rc<std::io::Result<String>>> {
        self.json_files.get(path).cloned()
    }

    /// Reads the files of the `@from-json(...)` calls in `doc` with the `open_import_callback`,
    /// so that the editors and the online playground can provide them.
    async fn load_json_files<'a>(
        state: &'a RefCell<BorrowedTypeLoader<'a>>,
        doc: &syntax_nodes::Document,
    ) {
        let mut read = HashSet::new();
        for node in doc.descendants().filter(|n| n.kind() == SyntaxKind::AtFromJson) {
            let Some(path) = node
                .child_token(SyntaxKind::StringLiteral)
                .and_then(|token| crate::literals::unescape_string(token.text()))
            else {
                continue;
            };
            let path = state.borrow().tl.resolve_from_json_path(&node, &path);
            if !read.insert(path.clone()) {
                continue;
            }
            let content = Self::read_import(state, &path).await;
            let mut state = state.borrow_mut();
            // The build systems only track absolute paths.
            let absolute_path = crate::fileaccess::find_file(&path).unwrap_or_else(|| path.clone());
            if content.is_ok() {
                state.diag.all_loaded_files.insert(absolute_path.clone());
            }
            state
                .tl
                .all_documents
                .dependencies
                .entry(absolute_path)
                .or_default()
                .insert(doc.source_file.path().clone());
            state.tl.json_files.insert(path, Rc::new(content));
        }
    }

    /// The deprecation warning for `import`, a font import in `importing_file`,
    /// if a project file applies to that file.
    fn font_import_warning(
        &self,
        importing_file: &SourcePath,
        import: &ImportedTypes,
    ) -> Option<String> {
        use crate::project_file::normalize_project_file_path as absolute;
        let importing_file = absolute(importing_file.clone());
        let project_directory = match self.library_project_of(&importing_file) {
            Some(library) => library.root.clone(),
            None => self
                .compiler_config
                .project_files
                .iter()
                .map(SourcePath::parent)
                .filter(|directory| is_within(directory, &importing_file))
                .max_by_key(|directory| directory.to_string().len())?,
        };
        let suggestion = import
            .resolved
            .clone()
            .map(absolute)
            .and_then(|font| font.relative_to(&project_directory))
            .map_or_else(|| import.file.clone(), |font| font.to_string().replace('\\', "/"));
        Some(format!(
            "Importing a font is deprecated. Add \"{suggestion}\" to 'fonts' in {} instead",
            crate::project_file::FILE_NAME
        ))
    }

    /// The font files to register: the fonts of the compiler configuration and of the library
    /// projects that `documents` belong to, then the fonts that `documents` import,
    /// each with where to report a problem with it.
    /// A configured font that doesn't exist is reported to `diag` and left out.
    pub fn font_files<'a>(
        &self,
        documents: impl Iterator<Item = &'a Document>,
        diag: &mut BuildDiagnostics,
    ) -> Vec<(SourcePath, crate::diagnostics::SourceLocation)> {
        let documents: Vec<_> = documents.collect();
        let mut fonts = self.configured_fonts(&documents, diag);
        for document in documents {
            for (path, import_token) in &document.custom_fonts {
                fonts.push((path.clone(), import_token.to_source_location()));
            }
        }
        let mut seen = HashSet::new();
        fonts.retain(|(path, _)| seen.insert(path.clone()));
        fonts
    }

    fn configured_fonts(
        &self,
        documents: &[&Document],
        diag: &mut BuildDiagnostics,
    ) -> Vec<(SourcePath, crate::diagnostics::SourceLocation)> {
        let mut fonts = Vec::new();
        for project_file in &self.compiler_config.project_files {
            if let Some(project_fonts) = self.application_projects.get(project_file) {
                fonts.extend(self.resolve_fonts(project_fonts, None, diag));
            }
        }
        let mut libraries: Vec<&LibraryProject> = Vec::new();
        for document in documents {
            let Some(path) = document.node.as_ref().map(|node| node.source_file.path()) else {
                continue;
            };
            if let Some(library) = self.library_project_of(path)
                && !libraries.iter().any(|known| known.source_path == library.source_path)
            {
                libraries.push(library);
            }
        }
        for library in libraries {
            fonts.extend(self.resolve_fonts(&library.fonts, Some(&library.source_path), diag));
        }
        fonts
    }

    /// Resolves the `fonts` of a project file, an `@library` path in the project of
    /// `referencing_file`.
    fn resolve_fonts(
        &self,
        fonts: &ProjectFonts,
        referencing_file: Option<&SourcePath>,
        diag: &mut BuildDiagnostics,
    ) -> Vec<(SourcePath, crate::diagnostics::SourceLocation)> {
        use crate::project_file::FontEntry;
        let mut resolved = Vec::new();
        for (font, location) in fonts {
            let path = match font {
                FontEntry::Library(library_import) => {
                    self.find_file_in_library_path(referencing_file, library_import)
                }
                FontEntry::File(path) => Some(path.clone()),
            };
            let path = path.filter(|path| {
                self.compiler_config.resource_url_mapper.is_some()
                    || matches!(path, SourcePath::Url(_))
                    || crate::fileaccess::find_file(path).is_some()
            });
            match path {
                Some(path) => resolved.push((path, location.clone())),
                None => diag.push_error(
                    format!("Font file '{font}' not found. Correct its path in 'fonts'"),
                    location,
                ),
            }
        }
        resolved
    }

    /// The file that `path`, the string of an `@image-url` or `@shader-url` in `node`, refers to.
    pub fn resolve_resource_path(&self, node: &parser::SyntaxNode, path: &str) -> SourcePath {
        let resolved = if crate::source_path::is_absolute(path) {
            None
        } else {
            self.resolve_import_path(Some(&node.clone().into()), path)
        };
        resolved.unwrap_or_else(|| {
            node.source_file.path().parent().join(path).unwrap_or_else(|| SourcePath::new(path))
        })
    }

    /// Reads the files that the `@shader-url` expressions of `doc` refer to into [`Self::shader_sources`].
    async fn load_shader_sources<'a>(
        state: &'a RefCell<BorrowedTypeLoader<'a>>,
        doc: &syntax_nodes::Document,
    ) {
        let paths = {
            let tl = &state.borrow().tl;
            doc.descendants()
                .filter(|node| node.kind() == SyntaxKind::AtShaderUrl)
                .filter_map(|node| {
                    let token = node.child_token(SyntaxKind::StringLiteral)?;
                    let path = crate::literals::unescape_string(token.text())?;
                    Some(tl.resolve_resource_path(&node, &path))
                })
                .unique()
                .collect::<Vec<_>>()
        };
        for path in paths {
            let source = match Self::read_import(state, &path).await {
                Ok(source) => {
                    state.borrow_mut().diag.all_loaded_files.insert(path.clone());
                    Ok(Rc::from(source))
                }
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                    Err(format!("Cannot find shader file '{path}'"))
                }
                Err(err) => Err(format!("Cannot load shader file '{path}': {err}")),
            };
            state.borrow_mut().tl.shader_sources.insert(path, source);
        }
    }

    /// Returns whether the file was successfully loaded.
    /// If not, the path that was attempted to be loaded is returned (if any).
    #[allow(clippy::await_holding_refcell_ref)] // false positive: explicit drop() before await
    async fn ensure_document_loaded<'a: 'b, 'b>(
        state: &'a RefCell<BorrowedTypeLoader<'a>>,
        file_to_import: &'b str,
        import_token: Option<NodeOrToken>,
        mut import_stack: HashSet<SourcePath>,
    ) -> Result<SourcePath, Option<SourcePath>> {
        let mut borrowed_state = state.borrow_mut();

        let mut resolved = false;
        let mut include_candidates = Vec::new();
        let first_path = match borrowed_state
            .tl
            .resolve_import_path(import_token.as_ref(), file_to_import)
        {
            Some(x) => {
                resolved = true;
                if let Some(file_name) = x.file_name() {
                    let len = file_to_import.len();
                    if !file_to_import.ends_with(file_name)
                        && len >= file_name.len()
                        && file_name.eq_ignore_ascii_case(
                            file_to_import.get(len - file_name.len()..).unwrap_or(""),
                        )
                        && import_token.as_ref().and_then(|x| x.source_file()).is_some()
                    {
                        borrowed_state.diag.push_warning(
                                format!("Loading \"{file_to_import}\" resolved to a file named \"{file_name}\" with different casing. This behavior is not cross platform. Rename the file, or edit the import to use the same casing"),
                                &import_token,
                            );
                    }
                }
                x
            }
            None => {
                let import_path = SourcePath::new(file_to_import);
                if import_path.exists() {
                    if let Some(source_file) = import_token.as_ref().and_then(|x| x.source_file()) {
                        if source_file.edition_from(SlintEdition::V1_20) {
                            borrowed_state.diag.push_error(
                                format!(
                                    "Cannot load \"{file_to_import}\" relative to the work directory. Import it relative to the importing file",
                                ),
                                &import_token,
                            );
                        } else {
                            borrowed_state.diag.push_warning(
                                format!(
                                    "Loading \"{file_to_import}\" relative to the work directory is deprecated. Files should be imported relative to their import location",
                                ),
                                &import_token,
                            );
                        }
                    }
                    import_path
                } else {
                    // We will load using the `open_import_callback`
                    // Simplify the path to remove the ".."
                    let referencing_file =
                        import_token.as_ref().and_then(|tok| tok.source_file()).map(|f| f.path());
                    let base_dir =
                        referencing_file.map_or_else(SourcePath::default, SourcePath::parent);
                    let path = base_dir.join(file_to_import).ok_or(None)?;
                    include_candidates = borrowed_state
                        .tl
                        .include_path_candidates(referencing_file, file_to_import)
                        .into_iter()
                        .filter(|candidate| !candidate.is_builtin() && *candidate != path)
                        .unique()
                        .collect();
                    path
                }
            }
        };

        drop(borrowed_state);

        let mut candidates =
            std::iter::once(first_path.clone()).chain(include_candidates).peekable();
        let (path, doc_node, not_found) = loop {
            let path = candidates.next().unwrap();
            if !import_stack.insert(path.clone()) {
                state
                    .borrow_mut()
                    .diag
                    .push_error(format!("Recursive import of \"{path}\""), &import_token);
                return Err(Some(path));
            }
            let doc_node = match Self::claim_document(state, &path).await {
                Claim::Loaded => return Ok(path),
                Claim::Invalidated(doc_node, errors) => {
                    for e in errors {
                        state.borrow_mut().diag.push_internal_error(e);
                    }
                    Some(doc_node)
                }
                Claim::Claimed => match Self::read_import(state, &path).await {
                    Ok(source) => Some(Self::parse_with_project_edition(state, &path, source)),
                    Err(err) if !resolved && is_not_found(&err) => {
                        if candidates.peek().is_some() {
                            import_stack.remove(&path);
                            Self::release_document(state, &path);
                            continue;
                        }
                        let import_kind =
                            if file_to_import.starts_with('@') { "library" } else { "include" };
                        state.borrow_mut().diag.push_error(
                            format!(
                                "Cannot find requested import \"{file_to_import}\" in the {import_kind} search path",
                            ),
                            &import_token,
                        );
                        break (path, None, true);
                    }
                    Err(err) => {
                        state.borrow_mut().diag.push_error(
                            format!("Error reading requested import \"{path}\": {err}"),
                            &import_token,
                        );
                        None
                    }
                },
            };
            break (path, doc_node, false);
        };

        let ok = if let Some(doc_node) = doc_node {
            Self::load_file_impl(state, &path, doc_node, path.is_builtin(), &import_stack).await;
            state.borrow_mut().diag.all_loaded_files.insert(path.clone());
            true
        } else {
            false
        };

        Self::release_document(state, &path);

        if ok {
            Ok(path)
        } else if not_found {
            Err(Some(first_path))
        } else {
            Err(Some(path))
        }
    }

    /// Loads the fonts of the application's project files.
    async fn load_application_projects<'a>(state: &'a RefCell<BorrowedTypeLoader<'a>>) {
        let pending: Vec<_> = {
            let tl = &state.borrow().tl;
            tl.compiler_config
                .project_files
                .iter()
                .filter(|path| !tl.application_projects.contains_key(path))
                .cloned()
                .collect()
        };
        for path in pending {
            let file_loader = state.borrow().tl.compiler_config.open_import_callback.clone();
            let fonts = crate::project_file::ProjectFile::load_with_file_loader(
                path.clone(),
                file_loader.as_ref(),
            )
            .await
            .map(|project| project.fonts())
            .unwrap_or_default();
            state.borrow_mut().tl.application_projects.insert(path, fonts);
        }
    }

    /// Loads the application's project files, and the project files that the library paths name,
    /// including those of nested libraries.
    async fn load_library_projects<'a>(state: &'a RefCell<BorrowedTypeLoader<'a>>) {
        Self::load_application_projects(state).await;
        loop {
            let pending = {
                let tl = &state.borrow().tl;
                let nested =
                    tl.library_projects.values().flatten().flat_map(|p| p.library_paths.values());
                tl.compiler_config
                    .library_paths
                    .values()
                    .chain(nested)
                    .filter(|path| crate::project_file::is_project_file(path))
                    .map(SourcePath::new)
                    .filter(|path| !tl.library_projects.contains_key(path))
                    .unique()
                    .collect::<Vec<_>>()
            };
            if pending.is_empty() {
                return;
            }
            let file_loader = state.borrow().tl.compiler_config.open_import_callback.clone();
            for path in pending {
                let project = crate::project_file::ProjectFile::load_with_file_loader_diagnostic(
                    path.clone(),
                    file_loader.as_ref(),
                )
                .await;
                let project = project.map(|project| {
                    let data = project.resolved_data();
                    Rc::new(LibraryProject {
                        source_path: project.source_path().clone(),
                        root: project.source_path().parent(),
                        main: project.main(),
                        edition: project.edition(),
                        include_paths: data.include_paths.unwrap_or_default(),
                        library_paths: data.library_paths.unwrap_or_default(),
                        fonts: project.fonts(),
                    })
                });
                state.borrow_mut().tl.library_projects.insert(path, project);
            }
        }
    }

    /// Records the project file of the library that `import` uses as a file of this build,
    /// and reports it if it failed to load.
    fn use_library_project(state: &RefCell<BorrowedTypeLoader<'_>>, import: &ImportedTypes) {
        let state = &mut *state.borrow_mut();
        let referencing_file = import.import_uri_token.source_file.path();
        let Some((_, _, path)) = import
            .file
            .strip_prefix('@')
            .and_then(|import| state.tl.library_import(Some(referencing_file), import))
        else {
            return;
        };
        let path = SourcePath::new(path);
        match state.tl.library_projects.get(&path) {
            Some(Ok(project)) => {
                state.diag.all_loaded_files.insert(project.source_path.clone());
            }
            Some(Err(error)) => {
                let source_path = Spanned::source_file(error).map_or(path, |f| f.path().clone());
                if state.diag.all_loaded_files.insert(source_path) {
                    state.diag.push_compiler_error(error.clone());
                }
            }
            None => {}
        }
    }

    /// The library name, the file, and the library path of `import`, a path such as
    /// `library/file.slint` without its `@`, in the project of `referencing_file`.
    fn library_import<'s, 'i>(
        &'s self,
        referencing_file: Option<&SourcePath>,
        import: &'i str,
    ) -> Option<(&'i str, Option<&'i str>, &'s Path)> {
        let (library, file) = import.split_once('/').map_or((import, None), |(l, f)| (l, Some(f)));
        let path = self.project_settings(referencing_file).library_paths.get(library)?;
        Some((library, file, path))
    }

    /// The loaded library project of the project file at `path`.
    fn library_project(&self, path: &Path) -> Option<&LibraryProject> {
        self.library_projects.get(&SourcePath::new(path))?.as_ref().ok().map(|p| &**p)
    }

    /// The error for `import`, a path such as `@library/file.slint`, when it names a library
    /// with a project file but not the library's main file.
    pub fn library_import_error(
        &self,
        referencing_file: Option<&SourcePath>,
        import: &str,
    ) -> Option<String> {
        let (library, file, path) =
            self.library_import(referencing_file, import.strip_prefix('@')?)?;
        if !crate::project_file::is_project_file(path) {
            return None;
        }
        if file.is_some() {
            return Some(format!(
                "Use what \"@{library}\" exports instead: \"{import}\" is private to a library with a project file"
            ));
        }
        let project = self.library_project(path)?;
        project.main.is_none().then(|| {
            format!(
                "The project file of the library \"@{library}\" has no 'main': add 'main' to {}",
                project.source_path
            )
        })
    }

    /// The library project whose directory holds `file`, unless a nested project root of the
    /// application or another library is closer to `file`.
    fn library_project_of(&self, file: &SourcePath) -> Option<&LibraryProject> {
        if self.library_projects.is_empty() {
            return None;
        }
        let libraries = self.library_projects.values().flatten().map(|p| (&p.root, Some(&**p)));
        let applications = self.compiler_config.project_roots.iter().map(|root| (root, None));
        libraries
            .chain(applications)
            .filter(|(root, _)| is_within(root, file))
            .max_by(|(a, a_project), (b, b_project)| {
                if a == b {
                    // An application root in the same directory is the library's own project file
                    a_project.is_some().cmp(&b_project.is_some())
                } else if is_within(a, b) {
                    core::cmp::Ordering::Less
                } else {
                    core::cmp::Ordering::Greater
                }
            })
            .and_then(|(_, project)| project)
    }

    /// The settings of the library project whose directory holds `file`,
    /// or else of the compiler configuration.
    fn project_settings(&self, file: Option<&SourcePath>) -> ProjectSettings<'_> {
        match file.and_then(|file| self.library_project_of(file)) {
            Some(project) => ProjectSettings {
                include_paths: &project.include_paths,
                library_paths: &project.library_paths,
            },
            None => ProjectSettings {
                include_paths: &self.compiler_config.include_paths,
                library_paths: &self.compiler_config.library_paths,
            },
        }
    }

    /// The edition of the project that the file at `path` belongs to,
    /// or the current edition for a file that ships with the compiler.
    pub fn project_edition(&self, path: &SourcePath) -> Option<SlintEdition> {
        if path.is_builtin() {
            return Some(SlintEdition::current());
        }
        self.library_project_of(path).map_or(self.compiler_config.edition, |p| Some(p.edition))
    }

    /// Waits until no other task loads `path`, and then claims it unless it's loaded.
    /// A `Claim::Invalidated` or `Claim::Claimed` result must be released with `release_document`.
    async fn claim_document<'a>(
        state: &'a RefCell<BorrowedTypeLoader<'a>>,
        path: &SourcePath,
    ) -> Claim {
        core::future::poll_fn(|cx| {
            let mut state = state.borrow_mut();
            let all_documents = &mut state.tl.all_documents;
            match all_documents.currently_loading.entry(path.clone()) {
                std::collections::hash_map::Entry::Occupied(mut e) => {
                    let waker = cx.waker();
                    if !e.get().iter().any(|w| w.will_wake(waker)) {
                        e.get_mut().push(cx.waker().clone());
                    }
                    core::task::Poll::Pending
                }
                std::collections::hash_map::Entry::Vacant(v) => {
                    match all_documents.docs.get(path) {
                        Some((LoadedDocument::Document(_), _)) => {
                            core::task::Poll::Ready(Claim::Loaded)
                        }
                        Some((LoadedDocument::Invalidated(doc), errors)) => {
                            v.insert(Default::default());
                            core::task::Poll::Ready(Claim::Invalidated(doc.clone(), errors.clone()))
                        }
                        None => {
                            v.insert(Default::default());
                            core::task::Poll::Ready(Claim::Claimed)
                        }
                    }
                }
            }
        })
        .await
    }

    fn release_document(state: &RefCell<BorrowedTypeLoader<'_>>, path: &SourcePath) {
        let wakers = state.borrow_mut().tl.all_documents.currently_loading.remove(path).unwrap();
        for waker in wakers {
            waker.wake();
        }
    }

    async fn read_import<'a>(
        state: &'a RefCell<BorrowedTypeLoader<'a>>,
        path: &SourcePath,
    ) -> std::io::Result<String> {
        let callback = state
            .borrow()
            .tl
            .compiler_config
            .open_import_callback
            .clone()
            .filter(|_| !path.is_builtin());
        let loaded = match callback {
            Some(callback) => callback(path.clone()).await,
            None => None,
        };
        loaded.unwrap_or_else(|| path.read_to_string())
    }

    /// Load a file, and its dependency, running only the import passes.
    ///
    /// the path must be the canonical path
    pub async fn load_file(
        &mut self,
        path: &SourcePath,
        source_code: String,
        is_builtin: bool,
        diag: &mut BuildDiagnostics,
    ) {
        let state = RefCell::new(BorrowedTypeLoader { tl: self, diag });
        Self::load_library_projects(&state).await;
        let doc_node = Self::parse_with_project_edition(&state, path, source_code);
        Self::load_file_impl(&state, path, doc_node, is_builtin, &Default::default()).await;
    }

    /// Parses `source_code`, the content of the file at `path`, with the edition of its project.
    pub(crate) async fn parse_file(
        &mut self,
        path: &SourcePath,
        source_code: String,
        diag: &mut BuildDiagnostics,
    ) -> syntax_nodes::Document {
        let state = RefCell::new(BorrowedTypeLoader { tl: self, diag });
        Self::load_library_projects(&state).await;
        Self::parse_with_project_edition(&state, path, source_code)
    }

    /// Parses `source_code` with the edition of the project that `path` belongs to.
    /// The library projects must be loaded.
    fn parse_with_project_edition(
        state: &RefCell<BorrowedTypeLoader<'_>>,
        path: &SourcePath,
        source_code: String,
    ) -> syntax_nodes::Document {
        let mut state = state.borrow_mut();
        let edition = state.tl.project_edition(path);
        crate::parser::parse(source_code, Some(path.clone()), edition, state.diag).into()
    }

    /// Reload a cached file
    ///
    /// The path must be canonical
    pub async fn reload_cached_file(&mut self, path: &SourcePath, diag: &mut BuildDiagnostics) {
        let Some((LoadedDocument::Invalidated(doc_node), errors)) =
            self.all_documents.docs.get(path)
        else {
            return;
        };
        let doc_node = doc_node.clone();
        for e in errors {
            diag.push_internal_error(e.clone());
        }
        let state = RefCell::new(BorrowedTypeLoader { tl: self, diag });
        Self::load_library_projects(&state).await;
        Self::load_file_impl(&state, path, doc_node, false, &Default::default()).await;
    }

    /// Load a file, and its dependency, running the full set of passes.
    ///
    /// the path must be the canonical path
    #[allow(clippy::await_holding_refcell_ref)] // requires mutable typeloader+diag through async pass pipeline
    pub async fn load_root_file(
        &mut self,
        path: &SourcePath,
        source_code: String,
        keep_raw: bool,
        diag: &mut BuildDiagnostics,
    ) -> Option<TypeLoader> {
        let state = RefCell::new(BorrowedTypeLoader { tl: self, diag });
        Self::load_library_projects(&state).await;
        let doc_node = Self::parse_with_project_edition(&state, path, source_code);
        let parse_errors = state.borrow().diag.iter().cloned().collect();
        let (path, mut doc) =
            Self::load_doc_no_pass(&state, path, doc_node, false, &Default::default()).await;

        let mut state = state.borrow_mut();
        let state = &mut *state;
        let raw_type_loader = if !state.diag.has_errors() {
            crate::passes::run_passes(&mut doc, state.tl, keep_raw, state.diag).await
        } else {
            None
        };
        Self::register_document(state, doc, path, parse_errors);
        raw_type_loader
    }

    fn register_document(
        state: &mut BorrowedTypeLoader<'_>,
        doc: Document,
        path: SourcePath,
        parse_errors: Vec<Diagnostic>,
    ) {
        for dep in doc.imports.iter().filter_map(|import| import.resolved.as_ref()) {
            state
                .tl
                .all_documents
                .dependencies
                .entry(dep.clone())
                .or_default()
                .insert(path.clone());
        }
        state.tl.all_documents.docs.insert(path, (LoadedDocument::Document(doc), parse_errors));
        state.tl.bump_revision();
    }

    async fn load_file_impl<'a>(
        state: &'a RefCell<BorrowedTypeLoader<'a>>,
        path: &SourcePath,
        doc_node: syntax_nodes::Document,
        is_builtin: bool,
        import_stack: &HashSet<SourcePath>,
    ) {
        let parse_errors = state
            .borrow()
            .diag
            .iter()
            .filter(|e| Spanned::source_file(*e).is_some_and(|f| f.path() == path))
            .cloned()
            .collect();
        let (path, doc) =
            Self::load_doc_no_pass(state, path, doc_node, is_builtin, import_stack).await;

        let mut state = state.borrow_mut();
        let state = &mut *state;
        if !state.diag.has_errors() {
            crate::passes::run_import_passes(&doc, state.tl, state.diag);
        }
        Self::register_document(state, doc, path, parse_errors);
    }

    async fn load_doc_no_pass<'a>(
        state: &'a RefCell<BorrowedTypeLoader<'a>>,
        path: &SourcePath,
        dependency_doc: syntax_nodes::Document,
        is_builtin: bool,
        import_stack: &HashSet<SourcePath>,
    ) -> (SourcePath, Document) {
        let dependency_registry =
            Rc::new(RefCell::new(TypeRegister::new(&state.borrow().tl.global_type_registry)));
        {
            let mut registry = dependency_registry.borrow_mut();
            if is_builtin {
                registry.experimental_features = crate::ExperimentalFeatures::all();
            }
            registry.expose_internal_types =
                registry.experimental_features.contains(crate::ExperimentalFeature::InternalTypes);
        }
        let (imports, reexports) = Self::load_dependencies_recursively_impl(
            state,
            &dependency_doc,
            &dependency_registry,
            import_stack,
        )
        .await;

        if state.borrow().diag.has_errors() {
            // If there was error (esp parse error) we don't want to report further error in this document.
            // because they might be nonsense (TODO: we should check that the parse error were really in this document).
            // But we still want to create a document to give better error messages in the root document.
            let mut ignore_diag = BuildDiagnostics::discarded();
            let doc = crate::object_tree::Document::from_node(
                dependency_doc,
                imports,
                reexports,
                &mut ignore_diag,
                &dependency_registry,
                state.borrow().tl,
            );
            return (path.to_owned(), doc);
        }
        let mut state = state.borrow_mut();
        let state = &mut *state;
        let doc = crate::object_tree::Document::from_node(
            dependency_doc,
            imports,
            reexports,
            state.diag,
            &dependency_registry,
            state.tl,
        );
        (path.to_owned(), doc)
    }

    fn register_imported_types(
        doc: &Document,
        import: &ImportedTypes,
        imported_types: impl Iterator<Item = ImportedName>,
        registry_to_populate: &Rc<RefCell<TypeRegister>>,
        build_diagnostics: &mut BuildDiagnostics,
    ) {
        for import_name in imported_types {
            let imported_type = doc.exports.find(&import_name.external_name);

            let imported_type = match imported_type {
                Some(ty) => ty,
                None => {
                    build_diagnostics.push_error(
                        format!(
                            "No exported type called '{}' found in \"{}\"",
                            import_name.external_name, import.file
                        ),
                        &import.import_uri_token,
                    );
                    continue;
                }
            };

            #[cfg(feature = "slint-sc")]
            let internal_name = import_name.internal_name.clone();

            #[cfg_attr(not(feature = "slint-sc"), allow(unused_variables))]
            let inserted = match imported_type {
                itertools::Either::Left(c) => {
                    registry_to_populate.borrow_mut().add_with_name(import_name.internal_name, c)
                }
                itertools::Either::Right(ty) => registry_to_populate
                    .borrow_mut()
                    .insert_type_with_name(ty, import_name.internal_name),
            };

            // Regular Slint lets a later import replace an earlier one of the
            // same name; Slint SC requires each name to be introduced once.
            #[cfg(feature = "slint-sc")]
            if !inserted {
                build_diagnostics.slint_sc_error(
                    &format!("Importing the name '{internal_name}' more than once is"),
                    &import.import_uri_token,
                );
            }
        }
    }

    /// Lookup a library and filename and try to find the absolute filename based on the library
    /// paths of the project that `referencing_file` belongs to
    fn find_file_in_library_path(
        &self,
        referencing_file: Option<&SourcePath>,
        maybe_library_import: &str,
    ) -> Option<SourcePath> {
        let (_, file, library_path) =
            self.library_import(referencing_file, maybe_library_import)?;
        let is_project_file = crate::project_file::is_project_file(library_path);
        let path = match file {
            Some(_) if is_project_file => return None,
            // "@library/file.slint" -> "/path/to/library/" + "file.slint"
            Some(file) => SourcePath::new(library_path).join(file)?,
            // "@library" -> the "main" of "/path/to/library/slint-project.json"
            None if is_project_file => self.library_project(library_path)?.main.clone()?,
            // "@library" -> "/path/to/library/lib.slint"
            None => SourcePath::new(library_path),
        };
        Some(crate::fileaccess::find_file(&path).unwrap_or(path))
    }

    /// The import through which the application reaches `file`, such as `@library/file.slint`,
    /// or `@library` for the main file of a library with a project file.
    pub fn library_import_for(&self, file: &SourcePath) -> Option<String> {
        let file_name = file.to_string();
        self.compiler_config.library_paths.iter().find_map(|(name, path)| {
            if crate::project_file::is_project_file(path) {
                return self.library_project(path)?.is_main(file).then(|| format!("@{name}"));
            }
            let rest = file_name.strip_prefix(&SourcePath::new(path).to_string())?;
            match rest.strip_prefix(['/', '\\']) {
                Some(rest) => Some(format!("@{name}/{}", rest.replace('\\', "/"))),
                None => rest.is_empty().then(|| format!("@{name}")),
            }
        })
    }

    /// Returns whether `file` is a file of a library with a project file, other than its main
    /// file, which an application can't import through the library.
    /// The files of a library whose project is also open as an application aren't private.
    pub fn is_private_library_file(&self, file: &SourcePath) -> bool {
        self.library_project_of(file).is_some_and(|project| {
            !self.compiler_config.project_roots.contains(&project.root) && !project.is_main(file)
        })
    }

    /// Lookup a filename and try to find the absolute filename based on the include path or
    /// the current file directory
    pub fn find_file_in_include_path(
        &self,
        referencing_file: Option<&SourcePath>,
        file_to_import: &str,
    ) -> Option<SourcePath> {
        self.include_path_candidates(referencing_file, file_to_import)
            .iter()
            .find_map(crate::fileaccess::find_file)
    }

    fn include_path_candidates(
        &self,
        referencing_file: Option<&SourcePath>,
        file_to_import: &str,
    ) -> Vec<SourcePath> {
        let referencing_dir = referencing_file.map(SourcePath::parent);
        let include_dirs = self.project_settings(referencing_file).include_paths.iter().filter_map(
            |include_path| match (&referencing_dir, include_path.to_str()) {
                (Some(dir), Some(include_path)) => dir.join(include_path),
                _ => Some(SourcePath::new(include_path)),
            },
        );
        let builtin_style = (file_to_import == "std-widgets.slint"
            || (file_to_import == "style-base.slint" && referencing_file.is_none())
            || (file_to_import == "std-widgets-impl.slint" && referencing_file.is_none())
            || referencing_file.is_some_and(SourcePath::is_builtin))
        .then(|| SourcePath::Builtin(self.resolved_style.as_str().into()));
        let is_enabled_widget_interfaces = file_to_import == "std-widget-interfaces.slint"
            && self
                .compiler_config
                .experimental_features
                .contains(crate::ExperimentalFeature::Interfaces);
        let widget_interfaces =
            is_enabled_widget_interfaces.then(|| SourcePath::Builtin("common".into()));

        // The directory of the current file is the first in the list of include directories.
        referencing_dir
            .clone()
            .into_iter()
            .chain(
                referencing_file
                    .and_then(SourcePath::as_native_path)
                    .and_then(maybe_base_directory)
                    .map(SourcePath::File),
            )
            .chain(include_dirs)
            .chain(builtin_style)
            .chain(widget_interfaces)
            .filter_map(|dir| dir.join(file_to_import))
            .collect()
    }

    fn collect_dependencies<'a: 'b, 'b>(
        state: &'a RefCell<BorrowedTypeLoader<'a>>,
        doc: &'b syntax_nodes::Document,
    ) -> impl Iterator<Item = ImportedTypes> + 'a {
        doc.ImportSpecifier()
            .map(|import| {
                let maybe_import_uri = import.child_token(SyntaxKind::StringLiteral);

                let kind = import
                    .ImportIdentifierList()
                    .map(ImportKind::ImportList)
                    .unwrap_or(ImportKind::FileImport);
                (maybe_import_uri, kind)
            })
            .chain(
                // process `export ... from "foo"`
                doc.ExportsList().filter_map(|exports| {
                    exports.ExportModule().map(|reexport| {
                        let maybe_import_uri = reexport.child_token(SyntaxKind::StringLiteral);
                        (maybe_import_uri, ImportKind::ModuleReexport(exports))
                    })
                }),
            )
            .filter_map(|(maybe_import_uri, type_specifier)| {
                let import_uri = match maybe_import_uri {
                    Some(import_uri) => import_uri,
                    None => {
                        debug_assert!(state.borrow().diag.has_errors());
                        return None;
                    }
                };
                // The path is taken verbatim: escape sequences aren't decoded, so a
                // backslash stays a directory separator rather than an escape.
                let path_to_import = import_uri.text().to_string();
                let path_to_import = path_to_import.trim_matches('\"').to_string();

                if path_to_import.is_empty() {
                    state
                        .borrow_mut()
                        .diag
                        .push_error("Unexpected empty import url".to_owned(), &import_uri);
                    return None;
                }

                Some(ImportedTypes {
                    import_uri_token: import_uri,
                    import_kind: type_specifier,
                    file: path_to_import,
                    resolved: None,
                    library_info: None,
                })
            })
    }

    /// Return a document if it was already loaded
    pub fn get_document(&self, path: &SourcePath) -> Option<&object_tree::Document> {
        match self.all_documents.docs.get(path) {
            Some((LoadedDocument::Document(d), _)) => Some(d),
            _ => None,
        }
    }

    /// Return an iterator over all the loaded file path
    pub fn all_files(&self) -> impl Iterator<Item = &SourcePath> {
        self.all_documents.docs.keys()
    }

    /// Returns all file paths whose on-disk changes can affect the current document graph.
    ///
    /// This includes loaded documents, the resources they reference, the files read by
    /// `@from-json(...)`, and unresolved import targets that are kept in the dependency graph
    /// so newly created files can invalidate their dependents.
    pub fn all_files_to_watch(&self) -> HashSet<SourcePath> {
        fn resource_paths(document: &LoadedDocument) -> Vec<SourcePath> {
            match document {
                LoadedDocument::Document(document) => {
                    document.referenced_file_resources.borrow().iter().cloned().collect()
                }
                LoadedDocument::Invalidated(_document) => vec![],
            }
        }

        self.all_documents
            .docs
            .iter()
            .flat_map(|(path, (document, _diagnostics))| {
                std::iter::once(path.clone()).chain(resource_paths(document))
            })
            .chain(self.all_documents.dependencies.keys().cloned())
            .chain(self.library_projects.keys().cloned())
            .chain(
                self.configured_fonts(
                    &self.all_documents().collect::<Vec<_>>(),
                    &mut BuildDiagnostics::discarded(),
                )
                .into_iter()
                .map(|(path, _)| path),
            )
            .collect()
    }

    /// Returns the active built-in style's color scheme binding and its source hook ID.
    pub fn style_color_scheme_binding(
        &self,
    ) -> Option<(object_tree::ElementRc, object_tree::ElementProperty)> {
        let path = fileaccess::find_file(&SourcePath::Builtin(smol_str::format_smolstr!(
            "{}/color-scheme.slint",
            self.resolved_style
        )))?;
        let selector = self.get_document(&path)?.exports.find("ColorSchemeSelector")?.left()?;
        let element = &selector.root_element;
        let id = object_tree::ElementLocation::of(&element.borrow().debug.first()?.node)
            .property("color-scheme");
        Some((element.clone(), id))
    }

    /// Returns an iterator over all the loaded documents
    pub fn all_documents(&self) -> impl Iterator<Item = &object_tree::Document> + '_ {
        self.all_documents.docs.values().filter_map(|(d, _)| match d {
            LoadedDocument::Document(d) => Some(d),
            LoadedDocument::Invalidated(_) => None,
        })
    }

    /// Returns an iterator over all the loaded documents
    pub fn all_file_documents(
        &self,
    ) -> impl Iterator<Item = (&SourcePath, &syntax_nodes::Document)> + '_ {
        self.all_documents.docs.iter().filter_map(|(p, (d, _))| {
            Some((
                p,
                match d {
                    LoadedDocument::Document(d) => d.node.as_ref()?,
                    LoadedDocument::Invalidated(d) => d,
                },
            ))
        })
    }
}

fn get_native_style(all_loaded_files: &mut std::collections::BTreeSet<SourcePath>) -> String {
    // Try to get the value written by the i-slint-backend-selector's build script

    // It is in the target/xxx/build directory
    let target_path = std::env::var_os("OUT_DIR")
        .map(|path| {
            // Same logic as in i-slint-backend-selector's build script to get the path
            crate::source_path::clean_path(&Path::new(&path).join("../../SLINT_DEFAULT_STYLE.txt"))
        })
        .or_else(|| {
            // When we are called from a slint!, OUT_DIR is only defined when the crate having the macro has a build.rs script.
            // As a fallback, try to parse the rustc arguments
            // https://stackoverflow.com/questions/60264534/getting-the-target-folder-from-inside-a-rust-proc-macro
            let mut args = std::env::args();
            let mut out_dir = None;
            while let Some(arg) = args.next() {
                if arg == "--out-dir" {
                    out_dir = args.next();
                    break;
                }
            }
            out_dir.map(|od| {
                crate::source_path::clean_path(
                    &Path::new(&od).join("../build/SLINT_DEFAULT_STYLE.txt"),
                )
            })
        });

    if let Some(style) = target_path.and_then(|target_path| {
        std::fs::read_to_string(&target_path)
            .map(|style| {
                all_loaded_files.insert(SourcePath::File(target_path));
                style.trim().into()
            })
            .ok()
    }) {
        return style;
    }
    i_slint_common::get_native_style(false, &std::env::var("TARGET").unwrap_or_default()).into()
}

fn is_not_found(error: &std::io::Error) -> bool {
    matches!(
        error.kind(),
        // A path that can't name a file (e.g. one with a character
        // Windows forbids) can't be found either, so report it the
        // same way rather than leaking the raw OS error.
        ErrorKind::NotFound | ErrorKind::NotADirectory | ErrorKind::InvalidFilename
    )
}

/// For a .rs file, return the manifest directory
///
/// This is for compatibility with `slint!` macro as before rust 1.88,
/// it was not possible for the macro to know the current path and
/// the Cargo.toml file was used instead
fn maybe_base_directory(referencing_file: &Path) -> Option<PathBuf> {
    if referencing_file.extension().is_some_and(|e| e == "rs") {
        // For .rs file, this is a rust macro, and rust macro locates the file relative to the CARGO_MANIFEST_DIR which is the directory that has a Cargo.toml file.
        let mut candidate = referencing_file;
        loop {
            candidate =
                if let Some(c) = candidate.parent() { c } else { break referencing_file.parent() };

            if candidate.join("Cargo.toml").exists() {
                break Some(candidate);
            }
        }
        .map(|x| x.to_path_buf())
    } else {
        None
    }
}

#[test]
fn test_dependency_loading() {
    let test_source_path: PathBuf =
        [env!("CARGO_MANIFEST_DIR"), "tests", "typeloader"].iter().collect();

    let mut incdir = test_source_path.clone();
    incdir.push("incpath");

    let mut compiler_config =
        CompilerConfiguration::new(crate::generator::OutputFormat::Interpreter);
    compiler_config.include_paths = vec![incdir];
    compiler_config.library_paths =
        HashMap::from([("library".into(), test_source_path.join("library").join("lib.slint"))]);
    compiler_config.style = Some("fluent".into());

    let mut main_test_path = test_source_path.clone();
    main_test_path.push("dependency_test_main.slint");

    let mut test_diags = crate::diagnostics::BuildDiagnostics::default();
    let doc_node = crate::parser::parse_file(&main_test_path, &mut test_diags).unwrap();

    let doc_node: syntax_nodes::Document = doc_node.into();

    let mut build_diagnostics = BuildDiagnostics::default();

    let mut loader = TypeLoader::new(compiler_config, &mut build_diagnostics);
    let registry = Rc::new(RefCell::new(TypeRegister::new(&loader.global_type_registry)));

    let (foreign_imports, _) = crate::poll_ready(loader.load_dependencies_recursively(
        &doc_node,
        &mut build_diagnostics,
        &registry,
    ));

    assert!(!test_diags.has_errors());
    assert!(!build_diagnostics.has_errors());
    assert_eq!(foreign_imports.len(), 3);
    assert!(foreign_imports.iter().all(|x| matches!(x.import_kind, ImportKind::ImportList(..))));

    let imported_files: Vec<_> = [
        "incpath/local_helper_type.slint",
        "incpath/dependency_from_incpath.slint",
        "dependency_local.slint",
        "library/lib.slint",
        "library/dependency_from_library.slint",
    ]
    .into_iter()
    .map(|path| SourcePath::new(test_source_path.join(path)))
    .collect();
    for file in &imported_files {
        assert!(loader.get_document(file).is_some());
    }

    // Test Typeloader invalidation/dropping
    // Dropping/invalidating all leaf nodes should invalidate everything.
    let to_drop = SourcePath::new(test_source_path.join("incpath/local_helper_type.slint"));
    loader.drop_document(&to_drop).unwrap();
    let to_invalidate =
        SourcePath::new(test_source_path.join("library/dependency_from_library.slint"));
    loader.invalidate_document(&to_invalidate);

    // Check that the dropped file has indeed been fully dropped.
    assert!(!loader.all_files().contains(&to_drop));
    // But that the invalidated file is still there (even if get_document won't return it anymore)
    assert!(loader.all_files().contains(&to_invalidate));

    for file in imported_files {
        assert!(loader.get_document(&file).is_none(), "{file} is still loaded");
    }
}

#[test]
fn test_dependency_loading_from_rust() {
    let test_source_path: PathBuf =
        [env!("CARGO_MANIFEST_DIR"), "tests", "typeloader"].iter().collect();

    let mut incdir = test_source_path.clone();
    incdir.push("incpath");

    let mut compiler_config =
        CompilerConfiguration::new(crate::generator::OutputFormat::Interpreter);
    compiler_config.include_paths = vec![incdir];
    compiler_config.library_paths =
        HashMap::from([("library".into(), test_source_path.join("library").join("lib.slint"))]);
    compiler_config.style = Some("fluent".into());

    let mut main_test_path = test_source_path;
    main_test_path.push("some_rust_file.rs");

    let mut test_diags = crate::diagnostics::BuildDiagnostics::default();
    let doc_node = crate::parser::parse_file(main_test_path, &mut test_diags).unwrap();

    let doc_node: syntax_nodes::Document = doc_node.into();

    let mut build_diagnostics = BuildDiagnostics::default();

    let mut loader = TypeLoader::new(compiler_config, &mut build_diagnostics);
    let registry = Rc::new(RefCell::new(TypeRegister::new(&loader.global_type_registry)));

    let (foreign_imports, _) = crate::poll_ready(loader.load_dependencies_recursively(
        &doc_node,
        &mut build_diagnostics,
        &registry,
    ));

    assert!(!test_diags.has_errors());
    assert!(test_diags.is_empty()); // also no warnings
    assert!(!build_diagnostics.has_errors());
    assert!(build_diagnostics.is_empty()); // also no warnings
    assert_eq!(foreign_imports.len(), 3);
    assert!(foreign_imports.iter().all(|x| matches!(x.import_kind, ImportKind::ImportList(..))));
}

#[test]
fn test_import_path_verbatim() {
    // The import path is taken verbatim, not unescaped: a literal Unicode or emoji
    // file name is used as written, and a backslash is a directory separator rather
    // than an escape, so `sub\comp.slint` names `sub/comp.slint`. An absolute path
    // with a backslash cleans to a different string, so it must be registered and
    // looked up under that cleaned path or the type loader panics (#12798).
    let requested = Rc::new(RefCell::new(Vec::<SourcePath>::new()));
    let requested_ = requested.clone();

    let mut compiler_config =
        CompilerConfiguration::new(crate::generator::OutputFormat::Interpreter);
    compiler_config.style = Some("fluent".into());
    compiler_config.open_import_callback = Some(Rc::new(move |path| {
        let requested_ = requested_.clone();
        Box::pin(async move {
            requested_.borrow_mut().push(path);
            Some(Ok("export component XX inherits Rectangle {} ".to_owned()))
        })
    }));

    let mut test_diags = crate::diagnostics::BuildDiagnostics::default();
    let doc_node = crate::parser::parse(
        r#"
import { XX as A } from "naïve.slint";
import { XX as B } from "party🎉.slint";
import { XX as C } from "sub\comp.slint";
import { XX as D } from "/ddd\dd.slint";
export component X { A {} B {} C {} D {} }
"#
        .into(),
        Some(SourcePath::new("HELLO")),
        None,
        &mut test_diags,
    );

    let doc_node: syntax_nodes::Document = doc_node.into();
    let mut build_diagnostics = BuildDiagnostics::default();
    let mut loader = TypeLoader::new(compiler_config, &mut build_diagnostics);
    let registry = Rc::new(RefCell::new(TypeRegister::new(&loader.global_type_registry)));
    crate::poll_ready(loader.load_dependencies_recursively(
        &doc_node,
        &mut build_diagnostics,
        &registry,
    ));
    assert!(!test_diags.has_errors());
    assert!(!build_diagnostics.has_errors(), "{:?}", build_diagnostics.to_string_vec());
    let mut requested = requested.borrow().clone();
    requested.sort();
    // Unicode names are kept as written; a backslash is a separator.
    let mut expected =
        ["/ddd/dd.slint", "naïve.slint", "party🎉.slint", "sub/comp.slint"].map(SourcePath::new);
    expected.sort();
    assert_eq!(requested, expected);
}

#[test]
fn test_load_from_callback_ok() {
    let ok = Rc::new(core::cell::Cell::new(false));
    let ok_ = ok.clone();

    let mut compiler_config =
        CompilerConfiguration::new(crate::generator::OutputFormat::Interpreter);
    compiler_config.style = Some("fluent".into());
    compiler_config.open_import_callback = Some(Rc::new(move |path| {
        let ok_ = ok_.clone();
        Box::pin(async move {
            assert_eq!(path.to_string().replace('\\', "/"), "../FooBar.slint");
            assert!(!ok_.get());
            ok_.set(true);
            Some(Ok("export component XX inherits Rectangle {} ".to_owned()))
        })
    }));

    let mut test_diags = crate::diagnostics::BuildDiagnostics::default();
    let doc_node = crate::parser::parse(
        r#"
/* ... */
import { XX } from "../Ab/.././FooBar.slint";
component X inherits XX {}
"#
        .into(),
        Some(SourcePath::new("HELLO")),
        None,
        &mut test_diags,
    );

    let doc_node: syntax_nodes::Document = doc_node.into();
    let mut build_diagnostics = BuildDiagnostics::default();
    let mut loader = TypeLoader::new(compiler_config, &mut build_diagnostics);
    let registry = Rc::new(RefCell::new(TypeRegister::new(&loader.global_type_registry)));
    crate::poll_ready(loader.load_dependencies_recursively(
        &doc_node,
        &mut build_diagnostics,
        &registry,
    ));
    assert!(ok.get());
    assert!(!test_diags.has_errors());
    assert!(!build_diagnostics.has_errors());
}

#[test]
fn test_load_from_callback_with_url_base() {
    let requested = Rc::new(RefCell::new(Vec::new()));
    let requested_ = requested.clone();

    let mut compiler_config =
        CompilerConfiguration::new(crate::generator::OutputFormat::Interpreter);
    compiler_config.style = Some("fluent".into());
    compiler_config.open_import_callback = Some(Rc::new(move |path| {
        requested_.borrow_mut().push(path.to_string());
        Box::pin(async move {
            Some(Ok(match path.to_string().as_str() {
                "https://slint.dev/ui/widgets/a%20b.slint" => {
                    "import { YY } from \"../y.slint\"; export component XX { YY {} }"
                }
                _ => "export component YY {}",
            }
            .to_owned()))
        })
    }));

    let mut test_diags = crate::diagnostics::BuildDiagnostics::default();
    let doc_node = crate::parser::parse(
        "import { XX } from \"widgets/a b.slint\"; export component X { XX {} }".into(),
        Some(SourcePath::new("https://slint.dev/ui/main.slint")),
        None,
        &mut test_diags,
    );

    let doc_node: syntax_nodes::Document = doc_node.into();
    let mut build_diagnostics = BuildDiagnostics::default();
    let mut loader = TypeLoader::new(compiler_config, &mut build_diagnostics);
    let registry = Rc::new(RefCell::new(TypeRegister::new(&loader.global_type_registry)));
    crate::poll_ready(loader.load_dependencies_recursively(
        &doc_node,
        &mut build_diagnostics,
        &registry,
    ));
    assert!(!build_diagnostics.has_errors(), "{:?}", build_diagnostics.to_string_vec());
    assert_eq!(
        *requested.borrow(),
        ["https://slint.dev/ui/widgets/a%20b.slint", "https://slint.dev/ui/y.slint"]
    );
    assert!(loader.get_document(&SourcePath::new("https://slint.dev/ui/y.slint")).is_some());
}

#[cfg(test)]
fn load_url_imports_with_include_paths(
    source: &str,
    include_paths: &[&str],
    files: &'static [(&'static str, &'static str)],
) -> (BuildDiagnostics, Vec<String>) {
    let requested = Rc::new(RefCell::new(Vec::new()));
    let requested_ = requested.clone();

    let mut compiler_config =
        CompilerConfiguration::new(crate::generator::OutputFormat::Interpreter);
    compiler_config.style = Some("fluent".into());
    compiler_config.include_paths = include_paths.iter().map(PathBuf::from).collect();
    compiler_config.open_import_callback = Some(Rc::new(move |path| {
        requested_.borrow_mut().push(path.to_string());
        Box::pin(async move {
            // Like a loader that fetches, so that parallel imports interleave.
            let mut yielded = false;
            core::future::poll_fn(|cx| {
                if std::mem::replace(&mut yielded, true) {
                    core::task::Poll::Ready(())
                } else {
                    cx.waker().wake_by_ref();
                    core::task::Poll::Pending
                }
            })
            .await;
            Some(
                files
                    .iter()
                    .find(|(url, _)| *url == path.to_string())
                    .map(|(_, source)| source.to_string())
                    .ok_or_else(|| ErrorKind::NotFound.into()),
            )
        })
    }));

    let mut build_diagnostics = BuildDiagnostics::default();
    let doc_node: syntax_nodes::Document = crate::parser::parse(
        source.into(),
        Some(SourcePath::new("https://slint.dev/project/ui/main.slint")),
        None,
        &mut build_diagnostics,
    )
    .into();
    let mut loader = TypeLoader::new(compiler_config, &mut build_diagnostics);
    let registry = Rc::new(RefCell::new(TypeRegister::new(&loader.global_type_registry)));
    pollster::block_on(loader.load_dependencies_recursively(
        &doc_node,
        &mut build_diagnostics,
        &registry,
    ));
    let requested = requested.borrow().clone();
    (build_diagnostics, requested)
}

#[test]
fn test_load_from_callback_searches_url_include_paths() {
    let (diagnostics, requested) = load_url_imports_with_include_paths(
        "import { Card } from \"card.slint\"; export component X { Card {} }",
        &["https://slint.dev/project/empty", "../shared"],
        &[("https://slint.dev/project/shared/card.slint", "export component Card {}")],
    );
    assert!(!diagnostics.has_errors(), "{:?}", diagnostics.to_string_vec());
    assert_eq!(
        requested,
        [
            "https://slint.dev/project/ui/card.slint",
            "https://slint.dev/project/empty/card.slint",
            "https://slint.dev/project/shared/card.slint",
        ]
    );
}

#[test]
fn test_load_from_callback_prefers_the_importing_directory() {
    let (diagnostics, requested) = load_url_imports_with_include_paths(
        "import { Card } from \"card.slint\"; export component X { Card {} }",
        &["../shared"],
        &[
            ("https://slint.dev/project/ui/card.slint", "export component Card {}"),
            ("https://slint.dev/project/shared/card.slint", "export component Other {}"),
        ],
    );
    assert!(!diagnostics.has_errors(), "{:?}", diagnostics.to_string_vec());
    assert_eq!(requested, ["https://slint.dev/project/ui/card.slint"]);
}

#[test]
fn test_load_from_callback_reads_a_file_found_in_the_include_paths_once() {
    let (diagnostics, requested) = load_url_imports_with_include_paths(
        "import { A } from \"a.slint\"; import { B } from \"b.slint\"; export component X { A {} B {} }",
        &["../shared"],
        &[
            (
                "https://slint.dev/project/ui/a.slint",
                "import { Card } from \"card.slint\"; export component A { Card {} }",
            ),
            (
                "https://slint.dev/project/ui/b.slint",
                "import { Card } from \"card.slint\"; export component B { Card {} }",
            ),
            ("https://slint.dev/project/shared/card.slint", "export component Card {}"),
        ],
    );
    assert!(!diagnostics.has_errors(), "{:?}", diagnostics.to_string_vec());
    assert_eq!(
        requested.iter().filter(|path| path.ends_with("/shared/card.slint")).count(),
        1,
        "{requested:?}"
    );
}

#[test]
fn test_load_from_callback_reports_an_import_missing_from_url_include_paths() {
    let (diagnostics, requested) = load_url_imports_with_include_paths(
        "import { Card } from \"card.slint\"; export component X { Card {} }",
        &["../shared"],
        &[],
    );
    assert_eq!(
        diagnostics.to_string_vec(),
        [
            "https://slint.dev/project/ui/main.slint:1: Cannot find requested import \"card.slint\" in the include search path"
        ]
    );
    assert_eq!(
        requested,
        ["https://slint.dev/project/ui/card.slint", "https://slint.dev/project/shared/card.slint"]
    );
}

#[test]
fn test_load_error_twice() {
    let mut compiler_config =
        CompilerConfiguration::new(crate::generator::OutputFormat::Interpreter);
    compiler_config.style = Some("fluent".into());
    let mut test_diags = crate::diagnostics::BuildDiagnostics::default();

    let doc_node = crate::parser::parse(
        r#"
/* ... */
import { XX } from "error.slint";
component Foo { XX {} }
"#
        .into(),
        Some(SourcePath::new("HELLO")),
        None,
        &mut test_diags,
    );

    let doc_node: syntax_nodes::Document = doc_node.into();
    let mut build_diagnostics = BuildDiagnostics::default();
    let mut loader = TypeLoader::new(compiler_config, &mut build_diagnostics);
    let registry = Rc::new(RefCell::new(TypeRegister::new(&loader.global_type_registry)));
    crate::poll_ready(loader.load_dependencies_recursively(
        &doc_node,
        &mut build_diagnostics,
        &registry,
    ));
    assert!(!test_diags.has_errors());
    assert!(build_diagnostics.has_errors());
    let diags = build_diagnostics.to_string_vec();
    assert_eq!(
        diags,
        &["HELLO:3: Cannot find requested import \"error.slint\" in the include search path"]
    );
    // Try loading another time with the same registry
    let mut build_diagnostics = BuildDiagnostics::default();
    crate::poll_ready(loader.load_dependencies_recursively(
        &doc_node,
        &mut build_diagnostics,
        &registry,
    ));
    assert!(build_diagnostics.has_errors());
    let diags = build_diagnostics.to_string_vec();
    assert_eq!(
        diags,
        &["HELLO:3: Cannot find requested import \"error.slint\" in the include search path"]
    );
}

#[test]
fn test_load_file_watches_missing_imports() {
    let mut compiler_config =
        CompilerConfiguration::new(crate::generator::OutputFormat::Interpreter);
    compiler_config.style = Some("fluent".into());
    compiler_config.embed_resources = crate::EmbedResourcesKind::ListAllResources;
    let mut build_diagnostics = BuildDiagnostics::default();
    let mut loader = TypeLoader::new(compiler_config, &mut build_diagnostics);
    let main_path = SourcePath::new("/tmp/main.slint");

    crate::poll_ready(
        loader.load_file(
            &main_path,
            r#"
/* ... */
import { XX } from "missing/dependency.slint";
component Foo { XX {} }
"#
            .into(),
            false,
            &mut build_diagnostics,
        ),
    );

    assert!(build_diagnostics.has_errors());

    let watch_files = loader.all_files_to_watch();
    assert!(watch_files.contains(&main_path));
    assert!(watch_files.contains(&SourcePath::new("/tmp/missing/dependency.slint")));
}

#[test]
fn test_load_root_file_tracks_missing_imports() {
    let mut compiler_config =
        CompilerConfiguration::new(crate::generator::OutputFormat::Interpreter);
    compiler_config.style = Some("fluent".into());
    compiler_config.embed_resources = crate::EmbedResourcesKind::ListAllResources;
    let mut build_diagnostics = BuildDiagnostics::default();
    let main_path = SourcePath::new(std::env::temp_dir().join("main.slint"));
    let missing_path = SourcePath::new(std::env::temp_dir().join("missing.slint"));
    let mut loader = TypeLoader::new(compiler_config, &mut build_diagnostics);
    crate::poll_ready(
        loader.load_root_file(
            &main_path,
            r#"
import { Missing } from "missing.slint";
export component Main inherits Window {
    Missing { }
}
"#
            .into(),
            false,
            &mut build_diagnostics,
        ),
    );

    assert!(build_diagnostics.has_errors());
    assert!(
        loader.all_files_to_watch().contains(&main_path),
        "watch paths: {:?}",
        loader.all_files_to_watch()
    );
    assert!(
        loader.all_files_to_watch().contains(&missing_path),
        "watch paths: {:?}",
        loader.all_files_to_watch()
    );
}

#[test]
fn test_load_root_file_tracks_missing_resources() {
    for embed_resources in
        [crate::EmbedResourcesKind::Nothing, crate::EmbedResourcesKind::ListAllResources]
    {
        let mut compiler_config =
            CompilerConfiguration::new(crate::generator::OutputFormat::Interpreter);
        compiler_config.style = Some("fluent".into());
        compiler_config.embed_resources = embed_resources;
        let mut build_diagnostics = BuildDiagnostics::default();
        let main_path = SourcePath::new(std::env::temp_dir().join("main.slint"));
        let resource_path = SourcePath::new(std::env::temp_dir().join("icon.svg"));

        let mut loader = TypeLoader::new(compiler_config, &mut build_diagnostics);
        let raw_loader = crate::poll_ready(
            loader.load_root_file(
                &main_path,
                r#"
    export component Main inherits Window {
        Image {
            source: @image-url("icon.svg");
        }
    }
    "#
                .into(),
                true,
                &mut build_diagnostics,
            ),
        );

        // The image is not embedded, so it doesn't cause an error
        assert!(!build_diagnostics.has_errors());
        assert!(
            loader.all_files_to_watch().contains(&main_path),
            "watch paths: {:?}",
            loader.all_files_to_watch()
        );
        assert!(
            loader.all_files_to_watch().contains(&resource_path),
            "watch paths: {:?}",
            loader.all_files_to_watch()
        );
        let raw_loader = raw_loader.unwrap();
        assert!(raw_loader.all_files_to_watch().contains(&main_path));
        assert!(raw_loader.all_files_to_watch().contains(&resource_path));
    }
}

#[test]
fn test_load_file_tracks_missing_resources() {
    let mut compiler_config =
        CompilerConfiguration::new(crate::generator::OutputFormat::Interpreter);
    compiler_config.style = Some("fluent".into());
    let mut build_diagnostics = BuildDiagnostics::default();
    let main_path = SourcePath::new(std::env::temp_dir().join("main.slint"));
    let resource_path = SourcePath::new(std::env::temp_dir().join("icon.svg"));

    let mut loader = TypeLoader::new(compiler_config, &mut build_diagnostics);
    crate::poll_ready(
        loader.load_file(
            &main_path,
            r#"
export component Main inherits Window {
    Image {
        source: @image-url("icon.svg");
    }
}
"#
            .into(),
            false,
            &mut build_diagnostics,
        ),
    );

    assert!(!build_diagnostics.has_errors(), "{:?}", build_diagnostics.to_string_vec());
    let watch_files = loader.all_files_to_watch();
    assert!(watch_files.contains(&resource_path), "watch paths: {watch_files:?}");
    assert!(loader.get_document(&main_path).unwrap().embedded_file_resources.borrow().is_empty());
}

#[test]
fn test_load_file_tracks_missing_shader_sources() {
    let mut compiler_config =
        CompilerConfiguration::new(crate::generator::OutputFormat::Interpreter);
    compiler_config.style = Some("fluent".into());
    compiler_config.experimental_features = crate::ExperimentalFeatures::all();
    let mut build_diagnostics = BuildDiagnostics::default();
    let main_path = SourcePath::new(std::env::temp_dir().join("main.slint"));
    let shader_path = SourcePath::new(std::env::temp_dir().join("effect.wgsl"));

    let mut loader = TypeLoader::new(compiler_config, &mut build_diagnostics);
    crate::poll_ready(
        loader.load_file(
            &main_path,
            r#"
export component Main inherits Window {
    ShaderEffect {
        fragment-shader: @shader-url("effect.wgsl");
    }
}
"#
            .into(),
            false,
            &mut build_diagnostics,
        ),
    );

    let watch_files = loader.all_files_to_watch();
    assert!(watch_files.contains(&shader_path), "watch paths: {watch_files:?}");
}

#[test]
fn test_manual_import() {
    let mut compiler_config =
        CompilerConfiguration::new(crate::generator::OutputFormat::Interpreter);
    compiler_config.style = Some("fluent".into());
    let mut build_diagnostics = BuildDiagnostics::default();
    let mut loader = TypeLoader::new(compiler_config, &mut build_diagnostics);

    let maybe_button_type = crate::poll_ready(loader.import_component(
        "std-widgets.slint",
        "Button",
        &mut build_diagnostics,
    ));

    assert!(!build_diagnostics.has_errors());
    assert!(maybe_button_type.is_some());
}

#[test]
fn component_container_requires_its_feature() {
    let source = "export component Test { in property <component-factory> f; ComponentContainer { component-factory: f; } }";
    let mut compiler_config =
        CompilerConfiguration::new(crate::generator::OutputFormat::Interpreter);
    compiler_config.style = Some("fluent".into());
    compiler_config.experimental_features = crate::ExperimentalFeatures::default();
    let mut diag = BuildDiagnostics::default();
    let node = crate::parser::parse(source.into(), None, None, &mut diag);
    let (_, diag, _) = crate::poll_ready(crate::compile_syntax_node(node, diag, compiler_config));
    let errors = diag.iter().filter(|d| d.level() == crate::diagnostics::DiagnosticLevel::Error);
    let messages = errors.map(|d| d.message().to_string()).collect::<Vec<_>>();
    assert_eq!(messages.len(), 2, "{messages:?}");
    for what in ["component-factory", "ComponentContainer"] {
        let expected = format!("'{what}' is experimental. Add 'component-container'");
        assert!(messages.iter().any(|m| m.starts_with(&expected)), "{messages:?}");
    }
}

#[test]
fn test_import_widget_interfaces() {
    for enable_experimental in [false, true] {
        let mut compiler_config =
            CompilerConfiguration::new(crate::generator::OutputFormat::Interpreter);
        compiler_config.style = Some("fluent".into());
        compiler_config.experimental_features = if enable_experimental {
            crate::ExperimentalFeature::Interfaces.into()
        } else {
            crate::ExperimentalFeatures::default()
        };
        let mut build_diagnostics = BuildDiagnostics::default();
        let mut loader = TypeLoader::new(compiler_config, &mut build_diagnostics);

        let interface = crate::poll_ready(loader.import_component(
            "std-widget-interfaces.slint",
            "ButtonInterface",
            &mut build_diagnostics,
        ));

        assert_eq!(interface.is_some(), enable_experimental);
        assert_eq!(build_diagnostics.has_errors(), !enable_experimental);
    }
}

#[test]
fn slot_collections_requires_its_feature() {
    let source = r#"
        interface Entry { in property <int> value; }
        component Group {
            default slot <[Entry]> items;
            for item[index] in items: item { value: index; }
        }
        component Item { in property <int> value; }
        export component Test inherits Window { Group { Item { } } }
    "#;
    for enabled in [false, true] {
        let mut config = CompilerConfiguration::new(crate::generator::OutputFormat::Interpreter);
        config.experimental_features = if enabled {
            [crate::ExperimentalFeature::Interfaces, crate::ExperimentalFeature::NamedSlots]
                .into_iter()
                .collect()
        } else {
            crate::ExperimentalFeature::Interfaces.into()
        };
        let mut diag = BuildDiagnostics::default();
        let node = crate::parser::parse(source.into(), None, None, &mut diag);
        let (_, diag, _) = crate::poll_ready(crate::compile_syntax_node(node, diag, config));
        assert_eq!(diag.has_errors(), !enabled, "{:?}", diag.to_string_vec());
    }
}

#[test]
fn component_collection_types_without_interfaces() {
    let source = r#"
        component Entry { in property <int> value; }
        component Group {
            default slot <[Entry]> items;
            for item[index] in items: item { value: index; }
        }
        component AnyGroup {
            default slot <[*]> items;
            for item in items: item { }
        }
        export component Test inherits Window {
            Group { Entry { } }
            AnyGroup { Rectangle { } Text { } }
        }
    "#;
    let mut config = CompilerConfiguration::new(crate::generator::OutputFormat::Interpreter);
    config.experimental_features = crate::ExperimentalFeature::NamedSlots.into();
    let mut diag = BuildDiagnostics::default();
    let node = crate::parser::parse(source.into(), None, None, &mut diag);
    let (_, diag, _) = crate::poll_ready(crate::compile_syntax_node(node, diag, config));
    assert!(!diag.has_errors(), "{:?}", diag.to_string_vec());
}

#[test]
fn test_builtin_style() {
    let test_source_path: PathBuf =
        [env!("CARGO_MANIFEST_DIR"), "tests", "typeloader"].iter().collect();

    let incdir = test_source_path.join("custom_style");

    let mut compiler_config =
        CompilerConfiguration::new(crate::generator::OutputFormat::Interpreter);
    compiler_config.include_paths = vec![incdir];
    compiler_config.style = Some("fluent".into());

    let mut build_diagnostics = BuildDiagnostics::default();
    let _loader = TypeLoader::new(compiler_config, &mut build_diagnostics);

    assert!(!build_diagnostics.has_errors());
}

#[test]
fn test_user_style() {
    let test_source_path: PathBuf =
        [env!("CARGO_MANIFEST_DIR"), "tests", "typeloader"].iter().collect();

    let incdir = test_source_path.join("custom_style");

    let mut compiler_config =
        CompilerConfiguration::new(crate::generator::OutputFormat::Interpreter);
    compiler_config.include_paths = vec![incdir];
    compiler_config.style = Some("TestStyle".into());

    let mut build_diagnostics = BuildDiagnostics::default();
    let _loader = TypeLoader::new(compiler_config, &mut build_diagnostics);

    assert!(!build_diagnostics.has_errors());
}

#[test]
fn test_unknown_style() {
    let test_source_path: PathBuf =
        [env!("CARGO_MANIFEST_DIR"), "tests", "typeloader"].iter().collect();

    let incdir = test_source_path.join("custom_style");

    let mut compiler_config =
        CompilerConfiguration::new(crate::generator::OutputFormat::Interpreter);
    compiler_config.include_paths = vec![incdir];
    compiler_config.style = Some("FooBar".into());

    let mut build_diagnostics = BuildDiagnostics::default();
    let _loader = TypeLoader::new(compiler_config, &mut build_diagnostics);

    assert!(build_diagnostics.has_errors());
    let diags = build_diagnostics.to_string_vec();
    assert_eq!(diags.len(), 1);
    assert!(diags[0].starts_with("Style FooBar is not known. Use one of the builtin styles ["));
}

#[test]
fn test_library_import() {
    let test_source_path: PathBuf =
        [env!("CARGO_MANIFEST_DIR"), "tests", "typeloader", "library"].iter().collect();

    let library_paths = HashMap::from([
        ("libdir".into(), test_source_path.clone()),
        ("libfile.slint".into(), test_source_path.join("lib.slint")),
    ]);

    let mut compiler_config =
        CompilerConfiguration::new(crate::generator::OutputFormat::Interpreter);
    compiler_config.library_paths = library_paths;
    compiler_config.style = Some("fluent".into());
    let mut test_diags = crate::diagnostics::BuildDiagnostics::default();

    let doc_node = crate::parser::parse(
        r#"
/* ... */
import { LibraryType } from "@libfile.slint";
import { LibraryHelperType } from "@libdir/library_helper_type.slint";
"#
        .into(),
        Some(SourcePath::new("HELLO")),
        None,
        &mut test_diags,
    );

    let doc_node: syntax_nodes::Document = doc_node.into();
    let mut build_diagnostics = BuildDiagnostics::default();
    let mut loader = TypeLoader::new(compiler_config, &mut build_diagnostics);
    let registry = Rc::new(RefCell::new(TypeRegister::new(&loader.global_type_registry)));
    crate::poll_ready(loader.load_dependencies_recursively(
        &doc_node,
        &mut build_diagnostics,
        &registry,
    ));
    assert!(!test_diags.has_errors());
    assert!(!build_diagnostics.has_errors());
}

#[test]
fn test_library_import_of_resources() {
    // The library prefix resolves an image and a font too, not just a `.slint` file (#7086).
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));

    let compile = |source: &str| {
        let mut compiler_config =
            CompilerConfiguration::new(crate::generator::OutputFormat::Interpreter);
        compiler_config.library_paths = HashMap::from([
            ("images".into(), manifest_dir.join("../../logo")),
            ("fonts".into(), manifest_dir.join("../common/sharedfontique")),
        ]);
        compiler_config.style = Some("fluent".into());
        // Embed the image, so that a path that didn't resolve is reported rather than carried
        // as a string nothing reads.
        compiler_config.embed_resources = crate::EmbedResourcesKind::EmbedAllResources;

        let mut test_diags = crate::diagnostics::BuildDiagnostics::default();
        let doc_node = crate::parser::parse(
            source.into(),
            Some(SourcePath::new(manifest_dir.join("test.slint"))),
            None,
            &mut test_diags,
        );
        assert!(!test_diags.has_errors());
        crate::poll_ready(crate::compile_syntax_node(doc_node, test_diags, compiler_config))
    };

    let (document, diagnostics, _) = compile(
        r#"
import "@fonts/Inter-VariableFont.ttf";

export component Test inherits Window {
    Image { source: @image-url("@images/slint-logo-square-light.png"); }
}
"#,
    );
    assert!(!diagnostics.has_errors(), "{:?}", diagnostics.to_string_vec());
    let font = document.custom_fonts.first().expect("the font is imported");
    let font_path = font.0.as_native_path().unwrap();
    assert_eq!(font_path.file_name(), Some("Inter-VariableFont.ttf".as_ref()), "{}", font.0);
    assert_eq!(
        font_path.parent().and_then(std::path::Path::file_name),
        Some("sharedfontique".as_ref()),
        "the font kept the library path: {}",
        font.0
    );

    // A file the library doesn't provide is reported, so the two assertions above say the
    // prefix resolved rather than that nothing ever looked.
    let (_, diagnostics, _) = compile(
        r#"
export component Test inherits Window {
    Image { source: @image-url("@images/no-such-image.png"); }
}
"#,
    );
    let errors = diagnostics.to_string_vec();
    assert!(
        errors.iter().any(|e| e.contains("Cannot find image file") && e.contains("logo")),
        "{errors:?}"
    );

    let (_, diagnostics, _) = compile(
        r#"
import "@fonts/no-such-font.ttf";

export component Test inherits Window { }
"#,
    );
    let errors = diagnostics.to_string_vec();
    assert!(
        errors.iter().any(|e| e.contains("no-such-font.ttf") && e.contains("not found")),
        "{errors:?}"
    );
}

#[test]
fn configured_fonts_are_registered_with_the_imported_ones() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let fonts_dir = manifest_dir.join("../common/sharedfontique");
    let project_file = SourcePath::new(manifest_dir.join(crate::project_file::FILE_NAME));

    let compile = |fonts: Vec<PathBuf>| {
        let mut compiler_config =
            CompilerConfiguration::new(crate::generator::OutputFormat::Interpreter);
        compiler_config.library_paths = HashMap::from([("fonts".into(), fonts_dir.clone())]);
        compiler_config.style = Some("fluent".into());
        compiler_config.embed_resources = crate::EmbedResourcesKind::EmbedAllResources;
        let project_source = serde_json::json!({ "edition": "1.20", "fonts": fonts }).to_string();
        let served_project_file = project_file.clone();
        compiler_config.open_import_callback = Some(Rc::new(move |path| {
            let source = (path == served_project_file).then(|| Ok(project_source.clone()));
            Box::pin(async move { source })
        }));
        compiler_config.project_files = vec![project_file.clone()];

        let mut test_diags = crate::diagnostics::BuildDiagnostics::default();
        let doc_node = crate::parser::parse(
            r#"
import "@fonts/Inter-VariableFont.ttf";
export component Test inherits Window { }
"#
            .into(),
            Some(SourcePath::new(manifest_dir.join("test.slint"))),
            None,
            &mut test_diags,
        );
        crate::poll_ready(crate::compile_syntax_node(doc_node, test_diags, compiler_config))
    };

    let configured = manifest_dir.join("../../demos/printerdemo/ui/fonts/Inter-24pt-Regular.ttf");
    let (document, diagnostics, loader) =
        compile(vec![configured.clone(), "@fonts/Inter-VariableFont.ttf".into()]);
    assert!(!diagnostics.has_errors(), "{:?}", diagnostics.to_string_vec());
    let font_files = loader.font_files(
        std::iter::once(&document).chain(loader.all_documents()),
        &mut BuildDiagnostics::discarded(),
    );
    let file_names: Vec<_> = font_files
        .iter()
        .map(|(path, _)| path.as_native_path().unwrap().file_name().unwrap().to_owned())
        .collect();
    assert_eq!(file_names, ["Inter-24pt-Regular.ttf", "Inter-VariableFont.ttf"]);
    let embedded: Vec<_> = document
        .embedded_file_resources
        .borrow()
        .iter()
        .filter_map(|resource| resource.path.clone())
        .collect();
    assert_eq!(embedded.len(), 2, "{embedded:?}");
    assert!(embedded.contains(&SourcePath::new(&configured)), "{embedded:?}");
    assert!(loader.all_files_to_watch().contains(&SourcePath::new(&configured)));

    let (_, diagnostics, _) = compile(vec![fonts_dir.join("no-such-font.ttf")]);
    let error = diagnostics
        .iter()
        .find(|d| d.message().contains("no-such-font.ttf"))
        .expect("the missing font is reported");
    assert!(error.message().contains("not found"), "{}", error.message());
    assert_eq!(error.source_file(), project_file.as_native_path());
}

#[test]
fn the_fonts_of_a_used_library_project_are_registered() {
    let root = std::env::temp_dir().join(format!(
        "slint-library-fonts-{}-{}",
        std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
    ));
    let write = |path: &str, contents: &str| {
        let path = root.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, contents).unwrap();
        path
    };
    write(
        "lib/slint-project.json",
        r#"{ "edition": "1.20", "main": "lib.slint", "fonts": ["Lib.ttf", "Missing.ttf"] }"#,
    );
    write("lib/lib.slint", "export component Button { }");
    let library_font = write("lib/Lib.ttf", "");
    write(
        "unused/slint-project.json",
        r#"{ "edition": "1.20", "main": "unused.slint", "fonts": ["Unused.ttf"] }"#,
    );
    write("unused/unused.slint", "export component Unused { }");
    write("unused/Unused.ttf", "");
    let main = write(
        "app/main.slint",
        r#"import { Button } from "@lib"; export component Main inherits Window { Button { } }"#,
    );

    let mut compiler_config =
        CompilerConfiguration::new(crate::generator::OutputFormat::Interpreter);
    compiler_config.style = Some("fluent".into());
    compiler_config.project_roots = vec![SourcePath::new(root.join("app"))];
    compiler_config.library_paths = HashMap::from([
        ("lib".into(), root.join("lib/slint-project.json")),
        ("unused".into(), root.join("unused/slint-project.json")),
    ]);
    let main = SourcePath::new(&main);
    let source = std::fs::read_to_string(main.as_native_path().unwrap()).unwrap();
    let (diagnostics, loader, _) = crate::poll_ready(crate::load_root_file(
        &main,
        source,
        BuildDiagnostics::default(),
        compiler_config,
        false,
    ));

    let errors: Vec<_> = diagnostics
        .iter()
        .filter(|d| d.level() == crate::diagnostics::DiagnosticLevel::Error)
        .collect();
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(errors[0].message().contains("Missing.ttf"), "{errors:?}");
    assert_eq!(errors[0].source_file(), Some(root.join("lib/slint-project.json").as_path()));
    assert_eq!(errors[0].line_column(), (1, 64));

    let font_files: Vec<_> = loader
        .font_files(loader.all_documents(), &mut BuildDiagnostics::discarded())
        .into_iter()
        .map(|(path, _)| path)
        .collect();
    assert_eq!(font_files, [SourcePath::new(&library_font)]);

    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn font_imports_are_deprecated_where_a_project_file_applies() {
    let root = std::env::temp_dir().join(format!(
        "slint-font-import-warning-{}-{}",
        std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
    ));
    let write = |path: &str, contents: &str| {
        let path = root.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, contents).unwrap();
        path
    };
    write("app/slint-project.json", r#"{ "edition": "1.20", "main": "main.slint" }"#);
    write("app/fonts/App.ttf", "");
    let main = write(
        "app/main.slint",
        r#"import "fonts/App.ttf";
import { Button } from "@lib";
export component Main inherits Window { Button { } }"#,
    );
    write("lib/slint-project.json", r#"{ "edition": "1.20", "main": "lib.slint" }"#);
    write("lib/lib.slint", r#"import "../shared/Shared.ttf"; export component Button { }"#);
    write("shared/Shared.ttf", "");

    let warnings = |project_files: bool, main: &SourcePath| {
        let mut compiler_config =
            CompilerConfiguration::new(crate::generator::OutputFormat::Interpreter);
        compiler_config.style = Some("fluent".into());
        let library = if project_files { "lib/slint-project.json" } else { "lib/lib.slint" };
        compiler_config.library_paths = HashMap::from([("lib".into(), root.join(library))]);
        if project_files {
            compiler_config.project_roots = vec![SourcePath::new(root.join("app"))];
            compiler_config.project_files =
                vec![SourcePath::new(root.join("app/slint-project.json"))];
        }
        let source = std::fs::read_to_string(main.as_native_path().unwrap()).unwrap();
        let (diagnostics, _, _) = crate::poll_ready(crate::load_root_file(
            main,
            source,
            BuildDiagnostics::default(),
            compiler_config,
            false,
        ));
        assert!(!diagnostics.has_errors(), "{:?}", diagnostics.to_string_vec());
        diagnostics
            .iter()
            .filter(|d| d.message().contains("deprecated"))
            .map(|d| d.message().to_owned())
            .collect::<Vec<_>>()
    };

    let main = SourcePath::new(&main);
    // A tool may pass the root file relative to the working directory.
    let relative_main =
        main.relative_to(&SourcePath::new(std::env::current_dir().unwrap())).unwrap();
    for main in [&main, &relative_main] {
        let mut with_project_files = warnings(true, main);
        with_project_files.sort();
        assert_eq!(
            with_project_files,
            [
                r#"Importing a font is deprecated. Add "../shared/Shared.ttf" to 'fonts' in slint-project.json instead"#,
                r#"Importing a font is deprecated. Add "fonts/App.ttf" to 'fonts' in slint-project.json instead"#,
            ],
            "{main}"
        );
        assert_eq!(warnings(false, main), Vec::<String>::new());
    }

    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn test_library_project_files() {
    let cwd = std::env::current_dir().unwrap();
    let files = HashMap::from([
        (
            SourcePath::new("/lib/slint-project.json"),
            r#"{ "edition": "1.18", "main": "lib.slint" }"#,
        ),
        (SourcePath::new("/lib/lib.slint"), r#"export { Button } from "button.slint";"#),
        (SourcePath::new("/lib/button.slint"), "export component Button { }"),
        (
            SourcePath::new(cwd.join("rel/slint-project.json")),
            r#"{ "edition": "1.20", "main": "rel.slint" }"#,
        ),
        (SourcePath::new(cwd.join("rel/rel.slint")), "export component Rel { }"),
    ]);
    let mut compiler_config =
        CompilerConfiguration::new(crate::generator::OutputFormat::Interpreter);
    compiler_config.style = Some("fluent".into());
    compiler_config.edition = Some(SlintEdition::V1_19);
    // An example of the library, with a project file of its own in the library's directory,
    // and the library's project file, as in an editor where both are open
    compiler_config.project_roots = vec![SourcePath::new("/lib/example"), SourcePath::new("/lib")];
    compiler_config.library_paths = HashMap::from([
        ("lib".into(), PathBuf::from("/lib/slint-project.json")),
        ("rel".into(), PathBuf::from("rel/slint-project.json")),
    ]);
    compiler_config.open_import_callback = Some(Rc::new(move |path| {
        let source = files.get(&path).map(|source| Ok(source.to_string()));
        Box::pin(async move { source })
    }));
    let mut without_project_file = compiler_config.clone();
    without_project_file.project_roots.clear();

    let main = SourcePath::new("/lib/example/main.slint");
    let main_source = r#"
import { Button } from "@lib";
import { Rel } from "@rel";
import { VerticalBox } from "std-widgets.slint";
export component Main { Button { } Rel { } }
"#;
    let mut test_diags = crate::diagnostics::BuildDiagnostics::default();
    let doc_node = crate::parser::parse(
        main_source.into(),
        Some(main.clone()),
        compiler_config.edition,
        &mut test_diags,
    );
    let doc_node: syntax_nodes::Document = doc_node.into();
    let mut build_diagnostics = BuildDiagnostics::default();
    let mut loader = TypeLoader::new(compiler_config, &mut build_diagnostics);
    let registry = Rc::new(RefCell::new(TypeRegister::new(&loader.global_type_registry)));
    crate::poll_ready(loader.load_dependencies_recursively(
        &doc_node,
        &mut build_diagnostics,
        &registry,
    ));
    assert!(!build_diagnostics.has_errors(), "{:?}", build_diagnostics.to_string_vec());

    assert_eq!(
        loader.library_import_for(&SourcePath::new("/lib/lib.slint")).as_deref(),
        Some("@lib")
    );
    assert_eq!(loader.library_import_for(&SourcePath::new("/lib/button.slint")), None);
    // The library's own project is open, so its files aren't private
    assert!(!loader.is_private_library_file(&SourcePath::new("/lib/button.slint")));

    assert_eq!(loader.project_edition(&main), Some(SlintEdition::V1_19));
    assert_eq!(loader.project_edition(&SourcePath::new("/lib/button.slint")), Some((1, 18).into()));
    let builtin_editions = loader
        .all_file_documents()
        .filter(|(path, _)| path.is_builtin())
        .map(|(_, node)| node.source_file.edition())
        .unique()
        .collect::<Vec<_>>();
    assert_eq!(builtin_editions, [Some(SlintEdition::current())]);

    let relative_project_file = SourcePath::new(cwd.join("rel/slint-project.json"));
    assert!(!loader.drop_document(&relative_project_file).unwrap().is_empty());
    assert_eq!(loader.resolve_import_path(None, "@lib"), None);
    assert_eq!(loader.resolve_import_path(None, "@rel"), None);

    // Without a project file, the directory of the root file holds the application's files
    let (build_diagnostics, loader, _) = crate::poll_ready(crate::load_root_file(
        &main,
        main_source.into(),
        BuildDiagnostics::default(),
        without_project_file.clone(),
        false,
    ));
    assert!(!build_diagnostics.has_errors(), "{:?}", build_diagnostics.to_string_vec());
    assert!(loader.is_private_library_file(&SourcePath::new("/lib/button.slint")));
    assert!(!loader.is_private_library_file(&SourcePath::new("/lib/lib.slint")));
    assert!(!loader.is_private_library_file(&main));

    let mut build_diagnostics = BuildDiagnostics::default();
    let doc_node = crate::parser::parse(
        main_source.into(),
        Some(main),
        without_project_file.edition,
        &mut build_diagnostics,
    );
    let (_, build_diagnostics, _) = crate::poll_ready(crate::compile_syntax_node(
        doc_node,
        build_diagnostics,
        without_project_file,
    ));
    assert!(!build_diagnostics.has_errors(), "{:?}", build_diagnostics.to_string_vec());
}

#[cfg(test)]
fn load_legacy_declarations(lib_minor_edition: u32, minor_edition: u32) -> Vec<String> {
    let files = HashMap::from([
        (
            SourcePath::new("/lib/slint-project.json"),
            format!(r#"{{ "edition": "1.{lib_minor_edition}", "main": "lib.slint" }}"#),
        ),
        (
            SourcePath::new("/lib/lib.slint"),
            "export global Settings := { }\nexport Old := Rectangle { }\nexport struct Point := { }"
                .into(),
        ),
    ]);
    let mut compiler_config =
        CompilerConfiguration::new(crate::generator::OutputFormat::Interpreter);
    compiler_config.style = Some("fluent".into());
    compiler_config.edition = Some(SlintEdition { major: 1, minor: minor_edition });
    compiler_config.library_paths =
        HashMap::from([("lib".into(), PathBuf::from("/lib/slint-project.json"))]);
    compiler_config.open_import_callback = Some(Rc::new(move |path| {
        let source = files.get(&path).cloned().map(Ok);
        Box::pin(async move { source })
    }));

    let main = SourcePath::new("/app/main.slint");
    let main_source = r#"
import { Settings, Old, Point } from "@lib";
global Local := { }
Legacy := Rectangle { }
export struct Size := { }
export component Main { Legacy { } }
"#;
    let (build_diagnostics, _, _) = crate::poll_ready(crate::load_root_file(
        &main,
        main_source.into(),
        BuildDiagnostics::default(),
        compiler_config,
        false,
    ));
    build_diagnostics.to_string_vec()
}

#[cfg(test)]
fn assert_legacy_declarations(diagnostics: &[String], file: &str, message: &str) {
    for kind in ["global", "component", "struct"] {
        let message = format!("':=' to declare a {kind} {message}");
        assert!(
            diagnostics
                .iter()
                .any(|d| d.replace('\\', "/").starts_with(file) && d.contains(&message)),
            "{diagnostics:?}"
        );
    }
}

#[test]
fn test_legacy_declarations_use_the_edition_of_their_file() {
    let diagnostics = load_legacy_declarations(19, 20);
    assert_eq!(diagnostics.len(), 6, "{diagnostics:?}");
    assert_legacy_declarations(&diagnostics, "/lib/lib.slint", "is deprecated");
    assert_legacy_declarations(
        &diagnostics,
        "/app/main.slint",
        "isn't supported from edition 1.20",
    );

    let diagnostics = load_legacy_declarations(20, 19);
    assert_eq!(diagnostics.len(), 6, "{diagnostics:?}");
    assert_legacy_declarations(&diagnostics, "/lib/lib.slint", "isn't supported from edition 1.20");
    assert_legacy_declarations(&diagnostics, "/app/main.slint", "is deprecated");
}

#[test]
fn test_library_project_file_without_main() {
    let project_file = SourcePath::new("/lib/slint-project.json");
    let mut compiler_config =
        CompilerConfiguration::new(crate::generator::OutputFormat::Interpreter);
    compiler_config.style = Some("fluent".into());
    compiler_config.library_paths =
        HashMap::from([("lib".into(), PathBuf::from("/lib/slint-project.json"))]);
    let project_file_ = project_file.clone();
    compiler_config.open_import_callback = Some(Rc::new(move |path| {
        let is_project_file = path == project_file_;
        Box::pin(async move { is_project_file.then(|| Ok(r#"{ "edition": "1.20" }"#.to_owned())) })
    }));

    let mut test_diags = crate::diagnostics::BuildDiagnostics::default();
    let doc_node = crate::parser::parse(
        r#"import { A } from "@lib";"#.into(),
        Some(SourcePath::new("/app/main.slint")),
        None,
        &mut test_diags,
    );
    let doc_node: syntax_nodes::Document = doc_node.into();
    let mut build_diagnostics = BuildDiagnostics::default();
    let mut loader = TypeLoader::new(compiler_config.clone(), &mut build_diagnostics);
    let registry = Rc::new(RefCell::new(TypeRegister::new(&loader.global_type_registry)));
    crate::poll_ready(loader.load_dependencies_recursively(
        &doc_node,
        &mut build_diagnostics,
        &registry,
    ));
    assert!(build_diagnostics.has_errors());
    // Adding 'main' to the project file must trigger a new build
    assert!(build_diagnostics.all_loaded_files.contains(&project_file));
    assert!(loader.is_private_library_file(&SourcePath::new("/lib/x.slint")));

    compiler_config.library_paths.clear();
    loader.set_compiler_config(compiler_config);
    assert!(!loader.is_private_library_file(&SourcePath::new("/lib/x.slint")));
}

#[test]
fn test_library_import_errors() {
    let test_source_path: PathBuf =
        [env!("CARGO_MANIFEST_DIR"), "tests", "typeloader", "library"].iter().collect();

    let library_paths = HashMap::from([
        ("libdir".into(), test_source_path.clone()),
        ("libfile.slint".into(), test_source_path.join("lib.slint")),
    ]);

    let mut compiler_config =
        CompilerConfiguration::new(crate::generator::OutputFormat::Interpreter);
    compiler_config.library_paths = library_paths;
    compiler_config.style = Some("fluent".into());
    let mut test_diags = crate::diagnostics::BuildDiagnostics::default();

    let doc_node = crate::parser::parse(
        r#"
/* ... */
import { A } from "@libdir";
import { B } from "@libdir/unknown.slint";
import { C } from "@libfile.slint/unknown.slint";
import { D } from "@unknown";
import { E } from "@unknown/lib.slint";
"#
        .into(),
        Some(SourcePath::new("HELLO")),
        None,
        &mut test_diags,
    );

    let doc_node: syntax_nodes::Document = doc_node.into();
    let mut build_diagnostics = BuildDiagnostics::default();
    let mut loader = TypeLoader::new(compiler_config, &mut build_diagnostics);
    let registry = Rc::new(RefCell::new(TypeRegister::new(&loader.global_type_registry)));
    crate::poll_ready(loader.load_dependencies_recursively(
        &doc_node,
        &mut build_diagnostics,
        &registry,
    ));
    assert!(!test_diags.has_errors());
    assert!(build_diagnostics.has_errors());
    let diags = build_diagnostics.to_string_vec();
    assert_eq!(diags.len(), 5);
    assert_starts_with(
        &diags[0],
        &format!(
            "HELLO:3: Error reading requested import \"{}\": ",
            test_source_path.to_string_lossy()
        ),
    );
    assert_starts_with(
        &diags[1],
        &format!(
            "HELLO:4: Error reading requested import \"{}\": ",
            test_source_path.join("unknown.slint").to_string_lossy(),
        ),
    );
    assert_starts_with(
        &diags[2],
        &format!(
            "HELLO:5: Error reading requested import \"{}\": ",
            test_source_path.join("lib.slint").join("unknown.slint").to_string_lossy()
        ),
    );
    assert_eq!(
        &diags[3],
        "HELLO:6: Cannot find requested import \"@unknown\" in the library search path"
    );
    assert_eq!(
        &diags[4],
        "HELLO:7: Cannot find requested import \"@unknown/lib.slint\" in the library search path"
    );

    #[track_caller]
    fn assert_starts_with(actual: &str, start: &str) {
        assert!(actual.starts_with(start), "{actual:?} does not start with {start:?}");
    }
}

#[test]
fn test_snapshotting() {
    let mut type_loader = TypeLoader::new(
        crate::CompilerConfiguration::new(crate::generator::OutputFormat::Interpreter),
        &mut BuildDiagnostics::default(),
    );

    let path = SourcePath::new("/tmp/test.slint");
    let mut diag = BuildDiagnostics::default();
    crate::poll_ready(type_loader.load_file(
        &path,
        "export component Foobar inherits Rectangle { }".to_string(),
        false,
        &mut diag,
    ));

    assert!(!diag.has_errors());

    let doc = type_loader.get_document(&path).unwrap();
    let c = doc.inner_components.first().unwrap();
    assert_eq!(c.id, "Foobar");
    let root_element = c.root_element.clone();
    assert_eq!(root_element.borrow().base_type.to_string(), "Rectangle");

    let copy = snapshot(&type_loader).unwrap();
    assert_eq!(copy.revision(), type_loader.revision());

    let doc = copy.get_document(&path).unwrap();
    let c = doc.inner_components.first().unwrap();
    assert_eq!(c.id, "Foobar");
    let root_element = c.root_element.clone();
    assert_eq!(root_element.borrow().base_type.to_string(), "Rectangle");
}

#[test]
fn test_snapshotting_typed_slot_implementations() {
    let mut config = crate::CompilerConfiguration::new(crate::generator::OutputFormat::Interpreter);
    config.experimental_features = crate::ExperimentalFeatures::all();
    let mut type_loader = TypeLoader::new(config, &mut BuildDiagnostics::default());
    let library_path = SourcePath::new("/tmp/typed-slot-implementations.slint");
    let mut diag = BuildDiagnostics::default();
    crate::poll_ready(
        type_loader.load_file(
            &library_path,
            r#"
            interface ValueControl { in-out property <int> value; }
            export component SelfImplementation {
                implement ValueControl <=> self;
                in-out property <int> value;
            }
            export component ChildImplementation {
                implement ValueControl <=> child;
                child := SelfImplementation { }
            }
            export component InheritedImplementation inherits SelfImplementation { }
            export component Host {
                slot <ValueControl> control;
                control { value: 42; }
            }
        "#
            .into(),
            false,
            &mut diag,
        ),
    );
    assert!(!diag.has_errors(), "{:?}", diag.to_string_vec());

    let mut copy = snapshot(&type_loader).unwrap();
    drop(type_loader);
    let application_path = SourcePath::new("/tmp/typed-slot-application.slint");
    crate::poll_ready(
        copy.load_file(
            &application_path,
            r#"
            import { SelfImplementation, ChildImplementation, InheritedImplementation, Host }
                from "typed-slot-implementations.slint";
            export component TestCase {
                Host { control << SelfImplementation { } }
                Host { control << ChildImplementation { } }
                Host { control << InheritedImplementation { } }
            }
        "#
            .into(),
            false,
            &mut diag,
        ),
    );
    assert!(!diag.has_errors(), "{:?}", diag.to_string_vec());
}

#[test]
fn test_snapshotting_popup_with_children() {
    let mut config = crate::CompilerConfiguration::new(crate::generator::OutputFormat::Interpreter);
    config.inline_all_elements = false;
    let mut type_loader = TypeLoader::new(config.clone(), &mut BuildDiagnostics::default());
    let library_path = SourcePath::new("/tmp/popup-children-library.slint");
    let mut diag = BuildDiagnostics::default();
    crate::poll_ready(
        type_loader.load_file(
            &library_path,
            r#"
        export component Menu {
            popup := PopupWindow { VerticalLayout { @children } }
            TouchArea { clicked => { popup.show(); } }
        }
        "#
            .into(),
            false,
            &mut diag,
        ),
    );
    assert!(!diag.has_errors(), "{:?}", diag.to_string_vec());

    let mut copy = snapshot(&type_loader).unwrap();
    drop(type_loader);
    let application_path = SourcePath::new("/tmp/popup-children-application.slint");
    crate::poll_ready(
        copy.load_root_file(
            &application_path,
            r#"
        import { Menu } from "popup-children-library.slint";
        export component Host inherits Window { Menu { Text { text: "x"; } } }
        "#
            .into(),
            false,
            &mut diag,
        ),
    );
    assert!(!diag.has_errors(), "{:?}", diag.to_string_vec());
    let doc = copy.get_document(&application_path).unwrap();
    crate::llr::lower_to_item_tree::lower_to_item_tree(doc, &config);
}

/// Compiling a component from a snapshot finds the element of its `@element-image` in the snapshot,
/// after the original is gone.
#[cfg(feature = "shader-effects")]
#[test]
fn test_snapshotting_element_image() {
    let mut config = crate::CompilerConfiguration::new(crate::generator::OutputFormat::Interpreter);
    config.inline_all_elements = false;
    config.experimental_features = crate::ExperimentalFeatures::all();
    let mut type_loader = TypeLoader::new(config.clone(), &mut BuildDiagnostics::default());
    let library_path = SourcePath::new("/tmp/element-image-library.slint");
    let mut diag = BuildDiagnostics::default();
    crate::poll_ready(
        type_loader.load_file(
            &library_path,
            r#"
        export component Effect {
            photo := Rectangle { }
            ShaderEffect {
                in property <image> source: @element-image(photo);
                fragment-shader: "@group(0) @binding(1) var source: texture_2d<f32>; @fragment fn main() -> @location(0) vec4<f32> { return textureLoad(source, vec2(0), 0); }";
            }
        }
        "#
            .into(),
            false,
            &mut diag,
        ),
    );
    assert!(!diag.has_errors(), "{:?}", diag.to_string_vec());

    let mut copy = snapshot(&type_loader).unwrap();
    drop(type_loader);
    let application_path = SourcePath::new("/tmp/element-image-application.slint");
    crate::poll_ready(
        copy.load_root_file(
            &application_path,
            r#"
        import { Effect } from "element-image-library.slint";
        export component Host inherits Window { Effect { } }
        "#
            .into(),
            false,
            &mut diag,
        ),
    );
    assert!(!diag.has_errors(), "{:?}", diag.to_string_vec());
    let doc = copy.get_document(&application_path).unwrap();
    crate::llr::lower_to_item_tree::lower_to_item_tree(doc, &config);
}

#[test]
fn test_watch_paths_revision_bumps_on_mutations() {
    let mut type_loader = TypeLoader::new(
        crate::CompilerConfiguration::new(crate::generator::OutputFormat::Interpreter),
        &mut BuildDiagnostics::default(),
    );

    assert_eq!(type_loader.revision(), 0);

    let path = SourcePath::new("/tmp/test-revision.slint");
    let mut diag = BuildDiagnostics::default();
    crate::poll_ready(type_loader.load_file(
        &path,
        "export component Foobar inherits Rectangle { }".to_string(),
        false,
        &mut diag,
    ));
    assert!(!diag.has_errors());
    let after_load = type_loader.revision();
    assert_ne!(after_load, 0);

    type_loader.invalidate_document(&path);
    let after_invalidate = type_loader.revision();
    assert_ne!(after_invalidate, after_load);

    type_loader.drop_document(&path).unwrap();
    let after_drop = type_loader.revision();
    assert_ne!(after_drop, after_invalidate);
}

#[test]
fn test_from_json_uses_open_import_callback() {
    let mut compiler_config =
        CompilerConfiguration::new(crate::generator::OutputFormat::Interpreter);
    compiler_config.style = Some("fluent".into());
    compiler_config.open_import_callback = Some(Rc::new(move |path: SourcePath| {
        Box::pin(async move {
            (path.to_string() == "https://example.com/project/data.json")
                .then(|| Ok(r#"{ "greeting": "from the callback" }"#.to_owned()))
        })
    }));

    let mut diagnostics = BuildDiagnostics::default();
    let doc_node = crate::parser::parse(
        r#"export component X { out property <string> greeting: @from-json("data.json").greeting; }"#
            .into(),
        Some(SourcePath::new("https://example.com/project/main.slint")),
        None,
        &mut diagnostics,
    );
    let (doc, diagnostics, _loader) =
        pollster::block_on(crate::compile_syntax_node(doc_node, diagnostics, compiler_config));
    assert!(!diagnostics.has_errors(), "{:?}", diagnostics.to_string_vec());

    let component = doc.inner_components.last().unwrap();
    let root_element = component.root_element.borrow();
    let binding = root_element.binding("greeting").unwrap();
    assert!(
        matches!(
            binding.expression.ignore_debug_hooks(),
            expression_tree::Expression::StringLiteral(s) if s.as_str() == "from the callback"
        ),
        "{:?}",
        binding.expression
    );
}

#[test]
fn test_from_json_files_are_dependencies() {
    let dir = tempfile::TempDir::new().unwrap();
    let dir = dir.path();
    let main_path = SourcePath::new(dir.join("main.slint"));
    let json_path = SourcePath::new(dir.join("data.json"));
    let missing_path = SourcePath::new(dir.join("missing.json"));
    std::fs::write(json_path.as_native_path().unwrap(), r#"{ "greeting": "hello" }"#).unwrap();

    let mut compiler_config =
        CompilerConfiguration::new(crate::generator::OutputFormat::Interpreter);
    compiler_config.style = Some("fluent".into());
    let (diagnostics, mut loader, _) = pollster::block_on(crate::load_root_file(
        &main_path,
        r#"
export component Main {
    property <string> greeting: @from-json("data.json").greeting;
    property <string> missing: @from-json("missing.json").greeting;
}
"#
        .into(),
        BuildDiagnostics::default(),
        compiler_config,
        false,
    ));

    assert!(diagnostics.all_loaded_files.contains(&json_path));
    assert!(!diagnostics.all_loaded_files.contains(&missing_path));
    let watch_files = loader.all_files_to_watch();
    assert!(watch_files.contains(&json_path), "{watch_files:?}");
    assert!(watch_files.contains(&missing_path), "{watch_files:?}");
    assert!(loader.drop_document(&json_path).unwrap().contains(&main_path));
}
