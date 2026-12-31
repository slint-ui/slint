// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

/*!
 This module contains the intermediate representation of the code in the form of an object tree
*/

use crate::diagnostics::{BuildDiagnostics, Help, SourceLocation, Spanned, Suggestion};
use crate::element_type::{BuiltinElement, ElementType, PropertyLookupMode, PropertyLookupResult};
use crate::expression_tree::{self, BindingExpression, Callable, ConditionLocation, Expression};
use crate::expression_types::{Orientation, Unit};
use crate::generator::accessor_names::DeclarationKind;
use crate::langtype::{
    ConstantExpression, Enumeration, EnumerationValue, Function, Struct, StructName, Type,
};
use crate::layout::LayoutConstraints;
use crate::namedreference::NamedReference;
use crate::native_class::PropertyVisibility;
use crate::parser::{SyntaxKind, SyntaxNode, TextSize, syntax_nodes};
use crate::project_file::SlintEdition;
use crate::property_analysis::PropertyAnalysis;
use crate::source_path::SourcePath;
use crate::typeloader::{ImportKind, ImportedTypes, LibraryInfo};
use crate::typeregister::{self, TypeRegister};
use crate::{ExperimentalFeature, parser, reject_experimental_feature};
use interfaces::ImplementedInterface;
use itertools::Either;
use smol_str::{SmolStr, ToSmolStr, format_smolstr};
use std::cell::{Cell, OnceCell, Ref, RefCell, RefMut};
use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Display;
use std::rc::{Rc, Weak};
use std::sync::Arc;

pub(crate) mod forward_inherited_expression;
pub(crate) mod interfaces;
mod match_element;
mod members;
pub(crate) mod slot_collections;
mod states;
pub(crate) mod typed_slots;

pub use interfaces::{MissingMembers, missing_interface_members};
pub use match_element::{CaseValue, MatchSubjectDomain, missing_case_values};
pub use states::{State, Transition, TransitionDirection, TransitionPropertyAnimation};

/// The full document (a complete file)
#[derive(Default)]
pub struct Document {
    pub node: Option<syntax_nodes::Document>,
    pub inner_components: Vec<Rc<Component>>,
    pub inner_types: Vec<Type>,
    pub local_registry: TypeRegister,
    /// A list of paths to .ttf/.ttc files that are supposed to be registered on
    /// startup for custom font use.
    pub custom_fonts: Vec<(SourcePath, crate::parser::SyntaxToken)>,
    pub exports: Exports,
    pub imports: Vec<ImportedTypes>,
    pub library_exports: HashMap<String, LibraryInfo>,

    /// The paths and URLs that the document's `@image-url()`s resolve to,
    /// also the ones that aren't embedded.
    pub referenced_file_resources: RefCell<HashSet<SourcePath>>,

    /// Resources to embed in the generated code.
    ///
    /// The [`crate::embedded_resources::EmbeddedResourcesIdx`] is the identifier used by code generators.
    /// Each entry's `path` is the absolute path on disk, or `None` for in-memory data URI payloads.
    pub embedded_file_resources: RefCell<
        typed_index_collections::TiVec<
            crate::embedded_resources::EmbeddedResourcesIdx,
            crate::embedded_resources::EmbeddedResources,
        >,
    >,

    #[cfg(feature = "bundle-translations")]
    pub translation_builder: Option<crate::translations::TranslationsBuilder>,

    /// The list of used extra types used recursively.
    pub used_types: RefCell<UsedSubTypes>,

    /// The popup_menu_impl
    pub popup_menu_impl: Option<Rc<Component>>,
}

impl Document {
    pub fn from_node(
        node: syntax_nodes::Document,
        imports: Vec<ImportedTypes>,
        reexports: Exports,
        diag: &mut BuildDiagnostics,
        parent_registry: &Rc<RefCell<TypeRegister>>,
        type_loader: &crate::typeloader::TypeLoader,
    ) -> Self {
        debug_assert_eq!(node.kind(), SyntaxKind::Document);

        let mut local_registry = TypeRegister::new(parent_registry);
        let mut inner_components = Vec::new();
        let mut inner_types = Vec::new();

        // Named imports are part of the subset, the other two forms aren't.
        // The path rules are enforced in the type loader, which is where a
        // path is resolved.
        #[cfg(feature = "slint-sc")]
        for import in &imports {
            match import.import_kind {
                ImportKind::ImportList(_) => {}
                ImportKind::FileImport => {
                    diag.slint_sc_error("File imports are", &import.import_uri_token)
                }
                ImportKind::ModuleReexport(_) => {
                    diag.slint_sc_error("Re-exports are", &import.import_uri_token)
                }
            }
        }

        let mut process_component =
            |n: syntax_nodes::Component,
             diag: &mut BuildDiagnostics,
             local_registry: &mut TypeRegister| {
                let compo = Component::from_node(n, diag, local_registry);
                if !local_registry.add(compo.clone()) {
                    diag.push_warning(format!("Component '{}' is replacing a previously defined component with the same name", compo.id), &compo.node.clone().unwrap().DeclaredIdentifier());
                }
                inner_components.push(compo);
            };
        let process_struct = |n: syntax_nodes::StructDeclaration,
                              diag: &mut BuildDiagnostics,
                              local_registry: &mut TypeRegister,
                              inner_types: &mut Vec<Type>| {
            let ty = type_struct_from_node(
                n.ObjectType(),
                diag,
                local_registry,
                parser::identifier_text(&n.DeclaredIdentifier()),
                Some(type_loader),
            );
            assert!(matches!(ty, Type::Struct(_)));
            if !local_registry.insert_type(ty.clone()) {
                diag.push_warning(
                    format!(
                        "Struct '{ty}' is replacing a previously defined type with the same name"
                    ),
                    &n.DeclaredIdentifier(),
                );
            }
            inner_types.push(ty);
        };
        let process_enum = |n: syntax_nodes::EnumDeclaration,
                            diag: &mut BuildDiagnostics,
                            local_registry: &mut TypeRegister,
                            inner_types: &mut Vec<Type>| {
            let Some(name) = parser::identifier_text(&n.DeclaredIdentifier()) else {
                assert!(diag.has_errors());
                return;
            };
            let mut existing_names = HashSet::new();
            let values = n
                .EnumValue()
                .filter_map(|v| {
                    let value = parser::identifier_text(&v)?;
                    if value == name {
                        diag.push_error(
                            format!("Enum '{value}' can't have a value with the same name"),
                            &v,
                        );
                        None
                    } else if !existing_names.insert(crate::generator::to_pascal_case(&value)) {
                        diag.push_error(format!("Duplicated enum value '{value}'"), &v);
                        None
                    } else {
                        Some(value)
                    }
                })
                .collect();
            let en = Enumeration {
                name: name.clone(),
                values,
                default_value: 0,
                node: Some(n.to_source_location()),
                public: false,
                rust_attributes: n
                    .AtRustAttr()
                    .map(|a| SmolStr::from(a.text().to_string()))
                    .collect(),
            };
            if en.values.is_empty() {
                diag.push_error("Enums must have at least one value".into(), &n);
            }

            let ty = Type::Enumeration(Arc::new(en));
            if !local_registry.insert_type_with_name(ty.clone(), name.clone()) {
                diag.push_warning(
                    format!(
                        "Enum '{name}' is replacing a previously defined type with the same name"
                    ),
                    &n.DeclaredIdentifier(),
                );
            }
            inner_types.push(ty);
        };

        for n in node.children() {
            match n.kind() {
                SyntaxKind::Component => {
                    process_component(n.into(), diag, &mut local_registry);
                }
                SyntaxKind::StructDeclaration => {
                    process_struct(n.into(), diag, &mut local_registry, &mut inner_types)
                }
                SyntaxKind::EnumDeclaration => {
                    process_enum(n.into(), diag, &mut local_registry, &mut inner_types)
                }
                SyntaxKind::ExportsList => {
                    for n in n.children() {
                        match n.kind() {
                            SyntaxKind::Component => {
                                process_component(n.into(), diag, &mut local_registry)
                            }
                            SyntaxKind::StructDeclaration => process_struct(
                                n.into(),
                                diag,
                                &mut local_registry,
                                &mut inner_types,
                            ),
                            SyntaxKind::EnumDeclaration => {
                                process_enum(n.into(), diag, &mut local_registry, &mut inner_types)
                            }
                            _ => {}
                        }
                    }
                }
                _ => {}
            };
        }
        let mut exports = Exports::from_node(&node, &inner_components, &local_registry, diag);
        exports.add_reexports(reexports, diag);

        let custom_fonts = imports
            .iter()
            .filter(|import| matches!(import.import_kind, ImportKind::FileImport))
            .filter_map(|import| {
                if crate::fileaccess::is_font_file(&import.file) {
                    let import_file_path =
                        import.resolved.clone().expect("the TypeLoader resolves font imports");

                    // Assume remote urls are valid, we need to load them at run-time (which we currently don't). For
                    // local paths we should try to verify the existence and let the developer know ASAP.
                    // When the resource URL mapper is set (e.g. remote viewer), fonts are
                    // delivered out-of-band; skip the local existence check.
                    if type_loader.compiler_config.resource_url_mapper.is_some()
                        || matches!(import_file_path, SourcePath::Url(_))
                        || crate::fileaccess::find_file(&import_file_path).is_some()
                    {
                        Some((import_file_path, import.import_uri_token.clone()))
                    } else {
                        diag.push_error(
                            format!("File {} not found", import.import_uri_token.text()),
                            &import.import_uri_token,
                        );
                        None
                    }
                } else if import.file.ends_with(".slint") {
                    diag.push_error("Import names are missing. Please specify which types you would like to import".into(), &import.import_uri_token.parent());
                    None
                } else {
                    diag.push_error(
                        format!("Unsupported foreign import \"{}\"", import.file),
                        &import.import_uri_token,
                    );
                    None
                }
            })
            .collect();

        for local_compo in &inner_components {
            if exports
                .components_or_types
                .iter()
                .filter_map(|(_, exported_compo_or_type)| exported_compo_or_type.as_ref().left())
                .any(|exported_compo| Rc::ptr_eq(exported_compo, local_compo))
            {
                continue;
            }
            // Don't warn about these for now - detecting their use can only be done after the resolve_expressions
            // pass.
            if local_compo.is_global() {
                continue;
            }
            if !local_compo.used.get() {
                diag.push_warning(
                    "Component is neither used nor exported".into(),
                    &local_compo.node.as_ref().map(|n| n.to_source_location()),
                )
            }
        }

        Document {
            node: Some(node),
            inner_components,
            inner_types,
            local_registry,
            custom_fonts,
            imports,
            exports,
            library_exports: Default::default(),
            referenced_file_resources: Default::default(),
            embedded_file_resources: Default::default(),
            #[cfg(feature = "bundle-translations")]
            translation_builder: None,
            used_types: Default::default(),
            popup_menu_impl: None,
        }
    }

    /// The names `component` is exported under, the one it is published as first: its own name
    /// when it is exported under it, and otherwise the first name it is exported as.
    pub fn export_names(&self, component: &Rc<Component>) -> Vec<SmolStr> {
        let mut names: Vec<SmolStr> = self
            .exports
            .iter()
            .filter(|(_, item)| matches!(item, Either::Left(c) if Rc::ptr_eq(c, component)))
            .map(|(export_name, _)| export_name.name.clone())
            .collect();
        if let Some(index) = names.iter().position(|name| *name == component.id) {
            names.swap(0, index);
        }
        names
    }

    /// The exported root components, each one once even when exported under several names.
    pub fn exported_roots(&self) -> impl Iterator<Item = Rc<Component>> + '_ {
        let mut seen = HashSet::new();
        self.exports
            .iter()
            .filter_map(|e| e.1.as_ref().left())
            .filter(|c| !c.is_global() && !c.is_interface())
            .filter(move |c| seen.insert(Rc::as_ptr(c)))
            .cloned()
    }

    /// This is the component that is going to be instantiated by the interpreter
    pub fn last_exported_component(&self) -> Option<Rc<Component>> {
        self.exports
            .iter()
            .filter_map(|e| Some((&e.0.name_ident, e.1.as_ref().left()?)))
            .filter(|(_, c)| !c.is_global())
            .max_by_key(|(n, _)| n.text_range().end())
            .map(|(_, c)| c.clone())
    }

    /// visit all root and used component (including globals)
    pub fn visit_all_used_components(&self, mut v: impl FnMut(&Rc<Component>)) {
        let used_types = self.used_types.borrow();
        for c in &used_types.sub_components {
            v(c);
        }
        for c in self.exported_roots() {
            v(&c);
        }
        for c in &used_types.globals {
            v(c);
        }
        if let Some(c) = &self.popup_menu_impl {
            v(c);
        }
    }
}

/// An element lowered into its own component, which is only instantiated while it's shown in its own window.
/// It can read the properties of the enclosing component.
#[derive(Debug, Clone)]
pub struct SubWindow {
    pub component: Rc<Component>,
    pub parent_element: ElementRc,
    pub kind: SubWindowKind,
}

#[derive(Debug, Clone)]
pub enum SubWindowKind {
    Popup(PopupWindow),
}

impl SubWindow {
    pub fn as_popup(&self) -> Option<&PopupWindow> {
        match &self.kind {
            SubWindowKind::Popup(p) => Some(p),
        }
    }

    /// Visits the references the sub-window holds into its parent component.
    /// It doesn't visit the references inside the sub-window's component.
    pub fn visit_named_references(&mut self, vis: &mut dyn FnMut(&mut NamedReference)) {
        match &mut self.kind {
            SubWindowKind::Popup(p) => {
                vis(&mut p.x);
                vis(&mut p.y);
                if let Some(is_open) = &mut p.is_open {
                    vis(is_open);
                }
            }
        }
    }
}

#[derive(Debug, Clone)]
pub struct PopupWindow {
    pub x: NamedReference,
    pub y: NamedReference,
    pub close_policy: EnumerationValue,
    pub is_tooltip: bool,
    /// A reference to a synthesized property on the *parent* component that the runtime keeps in sync
    /// with the popup's visibility (`true` while shown, `false` once closed). This is `Some` only when
    /// the parent reads the PopupWindow's `is-open` property; see the `lower_sub_windows` pass.
    pub is_open: Option<NamedReference>,
}

#[derive(Debug, Clone)]
pub struct Timer {
    pub interval: NamedReference,
    pub triggered: NamedReference,
    pub running: NamedReference,
    pub element: ElementWeak,
}

/// Key used for the default slot's insertion point and slot-target maps.
/// Not a valid Slint identifier, so it can never collide with a user-declared slot name.
pub const DEFAULT_SLOT_NAME: &str = "@children";

pub fn slot_error_subject(name: &str) -> String {
    if name == DEFAULT_SLOT_NAME {
        "The @children placeholder".into()
    } else {
        format!("The slot '{name}'")
    }
}

pub fn error_on_slot_in_inner_builtin(
    component: &Component,
    builtins: &[&str],
    diag: &mut BuildDiagnostics,
) {
    for (name, cip) in component.child_insertion_points.borrow().iter() {
        if Rc::ptr_eq(&cip.parent, &component.root_element) {
            continue;
        }
        let Some(builtin) = cip.parent.borrow().builtin_type() else { continue };
        if builtins.contains(&builtin.name.as_str()) {
            diag.push_error(
                format!(
                    "{} is not allowed as a child of '{}'",
                    cip.node.error_subject(name),
                    builtin.name
                ),
                &cip.node,
            );
        }
    }
}

/// Walks a chain of `component Sub inherits Base { ... }` steps (as `base_type`s of
/// components collected by a lowering pass in `roots`), skipping empty pass-through
/// subclasses, to check whether some component along the way already declares children.
/// Stops (and returns `false`) as soon as the chain leaves `roots`, e.g. at the
/// style-selected builtin itself.
pub fn base_chain_declares_children(
    base_type: &ElementType,
    roots: &HashSet<*const RefCell<Element>>,
) -> bool {
    let mut base_type = base_type.clone();
    loop {
        let ElementType::Component(c) = &base_type else { return false };
        if !roots.contains(&Rc::as_ptr(&c.root_element)) {
            return false;
        }
        if !c.root_element.borrow().children.is_empty() {
            return true;
        }
        let next = c.root_element.borrow().base_type.clone();
        base_type = next;
    }
}

pub fn error_on_slot_default(element: &ElementRc, container: &str, diag: &mut BuildDiagnostics) {
    let element = element.borrow();
    if let Some(slot) = &element.slot_default {
        diag.push_error(
            format!(
                "Declare the '{}' directly in the '{container}'; it can't be the default content of slot '{slot}'",
                element.base_type
            ),
            &*element,
        );
    }
}

#[derive(Clone, Debug)]
pub enum ChildInsertionPointNode {
    DefaultChildrenPlaceHolder(SyntaxNode),
    ChildrenPlaceHolder(syntax_nodes::ChildrenPlaceholder),
    SlotPlaceholder(syntax_nodes::SubElement),
    SlotForwarding(syntax_nodes::Expression),
    CollectionExpansion { slot_name: SmolStr, node: syntax_nodes::SubElement },
}

impl ChildInsertionPointNode {
    pub fn syntax_node(&self) -> &SyntaxNode {
        match self {
            Self::DefaultChildrenPlaceHolder(node) => node,
            Self::ChildrenPlaceHolder(node) => node,
            Self::SlotPlaceholder(node) => node,
            Self::SlotForwarding(node) => node,
            Self::CollectionExpansion { node, .. } => node,
        }
    }

    pub fn error_subject(&self, name: &str) -> String {
        match self {
            Self::CollectionExpansion { slot_name, .. } => format!("Collection slot '{slot_name}'"),
            _ => slot_error_subject(name),
        }
    }
}

impl Spanned for ChildInsertionPointNode {
    fn span(&self) -> crate::diagnostics::Span {
        self.syntax_node().span()
    }

    fn source_file(&self) -> Option<&crate::diagnostics::SourceFile> {
        self.syntax_node().source_file()
    }
}

#[derive(Clone, Debug)]
pub struct ChildrenInsertionPoint {
    pub parent: ElementRc,
    pub insertion_index: usize,
    pub node: ChildInsertionPointNode,
}

#[derive(Clone, Debug)]
pub struct DeclaredSlot {
    pub is_collection: bool,
    pub is_default: bool,
    pub interface: Option<Rc<Component>>,
    pub component_type: Option<ElementType>,
    pub name: SmolStr,
    pub name_node: syntax_nodes::DeclaredIdentifier,
    pub defaults: Vec<syntax_nodes::SubElement>,
    has_rejected_placeholder: bool,
}

impl DeclaredSlot {
    pub fn constraint_type(&self) -> Option<ElementType> {
        self.interface.clone().map(ElementType::Component).or_else(|| self.component_type.clone())
    }

    pub fn is_typed(&self) -> bool {
        self.interface.is_some() || self.component_type.is_some()
    }

    pub fn insertion_name(&self) -> &str {
        if self.is_default { DEFAULT_SLOT_NAME } else { &self.name }
    }
}

#[derive(Clone, Debug)]
pub struct SlotExpansion {
    pub node: syntax_nodes::RepeatedElement,
    pub slot_name: SmolStr,
    pub entry_id: SmolStr,
    pub index_id: SmolStr,
    pub index_property: SmolStr,
}

#[derive(Clone, Debug)]
pub struct SlotForwarding {
    pub target: SmolStr,
    pub source: SmolStr,
    pub expression_node: syntax_nodes::Expression,
}

/// Used sub types for a root component
#[derive(Debug, Default)]
pub struct UsedSubTypes {
    /// All the globals used by the component and its children.
    pub globals: Vec<Rc<Component>>,
    /// All the structs and enums used by the component and its children.
    pub structs_and_enums: Vec<Type>,
    /// All the sub components use by this components and its children,
    /// and the amount of time it is used
    pub sub_components: Vec<Rc<Component>>,
    /// All types, structs, enums, that originates from an
    /// external library
    pub library_types_imports: Vec<(SmolStr, LibraryInfo)>,
    /// All global components that originates from an
    /// external library
    pub library_global_imports: Vec<(SmolStr, LibraryInfo)>,
    /// `(old_name, new_name)` for types renamed to their export name. The generators emit a
    /// deprecated alias under `old_name` so code that used it keeps compiling.
    pub deprecated_type_aliases: Vec<(SmolStr, SmolStr)>,
    /// The fresh names given to types that collided with another declaration. These names were
    /// never part of the public API, so the generators must not re-export them (deprecated or not).
    pub collision_renamed_names: std::collections::BTreeSet<SmolStr>,
}

#[derive(Debug, Clone)]
pub struct OptimizedElement {
    pub element: ElementRc,
    pub former_parent: ElementWeak,
}

#[derive(Debug, Clone)]
pub struct InitCodeEntry {
    pub owner: ElementWeak,
    pub code: Expression,
}

#[derive(Debug, Default, Clone)]
pub struct InitCode {
    // Code from init callbacks collected from elements
    pub constructor_code: Vec<InitCodeEntry>,
    /// Code to set the initial focus via forward-focus on the Window
    pub focus_setting_code: Vec<Expression>,
    /// Code to register embedded fonts.
    pub font_registration_code: Vec<Expression>,

    /// Code inserted from inlined components, ordered by offset of the place where it was inlined from. This way
    /// we can preserve the order across multiple inlining passes.
    pub inlined_init_code: BTreeMap<usize, Vec<InitCodeEntry>>,
}

impl InitCode {
    pub fn iter(&self) -> impl Iterator<Item = &Expression> {
        self.font_registration_code.iter().chain(self.iter_without_font_registration())
    }
    /// The init code without the font registration, which has to run before the property init.
    pub fn iter_without_font_registration(&self) -> impl Iterator<Item = &Expression> {
        self.focus_setting_code
            .iter()
            .chain(self.constructor_code.iter().map(|entry| &entry.code))
            .chain(self.inlined_init_code.values().flatten().map(|entry| &entry.code))
    }
    pub fn iter_mut(&mut self) -> impl Iterator<Item = &mut Expression> {
        self.font_registration_code
            .iter_mut()
            .chain(self.focus_setting_code.iter_mut())
            .chain(self.constructor_code.iter_mut().map(|entry| &mut entry.code))
            .chain(self.inlined_init_code.values_mut().flatten().map(|entry| &mut entry.code))
    }
}

/// A component is a type in the language which can be instantiated,
/// Or is materialized for repeated expression.
#[derive(Default, Debug)]
pub struct Component {
    pub node: Option<syntax_nodes::Component>,
    pub id: SmolStr,
    pub root_element: ElementRc,

    /// The parent element within the parent component if this component represents a repeated element
    pub parent_element: RefCell<ElementWeak>,

    /// List of elements that are not attached to the root anymore because they have been
    /// optimized away, but their properties may still be in use
    pub optimized_elements: RefCell<Vec<OptimizedElement>>,

    /// The layout constraints of the root item
    pub root_constraints: RefCell<LayoutConstraints>,

    /// When creating this component and inserting "children", append them to the children of
    /// the element pointer to by this field.
    pub child_insertion_points: RefCell<BTreeMap<String, ChildrenInsertionPoint>>,

    /// Slots declared in this component, in source order.
    pub declared_slots: RefCell<Vec<DeclaredSlot>>,

    pub init_code: RefCell<InitCode>,

    pub sub_windows: RefCell<Vec<SubWindow>>,
    pub timers: RefCell<Vec<Timer>>,
    pub menu_item_tree: RefCell<Vec<Rc<Component>>>,

    /// This component actually inherits PopupWindow (although that has been changed to a Window by the lower_sub_windows pass)
    pub inherits_popup_window: Cell<bool>,

    /// The names under which this component should be accessible
    /// if it is a global singleton and exported.
    pub exported_global_names: RefCell<Vec<ExportedName>>,

    /// True if this component is used as a sub-component by at least one other component.
    pub used: Cell<bool>,

    /// The list of properties (name and type) declared as private in the component.
    /// This is used to issue better error in the generated code if the property is used.
    pub private_properties: RefCell<Vec<(SmolStr, Type)>>,

    /// True if this component is imported from an external library.
    pub from_library: Cell<bool>,
}

impl Component {
    pub fn from_node(
        node: syntax_nodes::Component,
        diag: &mut BuildDiagnostics,
        tr: &TypeRegister,
    ) -> Rc<Self> {
        let mut child_insertion_points = BTreeMap::new();
        let mut declared_slots = Vec::new();
        let is_legacy_syntax = node.child_token(SyntaxKind::ColonEqual).is_some();
        let c = Component {
            node: Some(node.clone()),
            id: parser::identifier_text(&node.DeclaredIdentifier()).unwrap_or_default(),
            root_element: Element::from_node(
                node.Element(),
                "root".into(),
                match node.child_text(SyntaxKind::Identifier) {
                    Some(t) if t == "global" => {
                        #[cfg(feature = "slint-sc")]
                        diag.slint_sc_error("Globals are", &node.DeclaredIdentifier());
                        ElementType::Global
                    }
                    Some(t) if t == "interface" => {
                        if reject_experimental_feature(
                            diag,
                            tr,
                            ExperimentalFeature::Interfaces,
                            "interface",
                            &node,
                        ) {
                            ElementType::Error
                        } else {
                            ElementType::Interface(None)
                        }
                    }
                    _ => ElementType::Error,
                },
                &mut child_insertion_points,
                &mut declared_slots,
                is_legacy_syntax,
                diag,
                tr,
            ),
            child_insertion_points: RefCell::new(child_insertion_points),
            declared_slots: RefCell::new(declared_slots),
            ..Default::default()
        };
        c.check_slot_validity(diag, tr);
        let c = Rc::new(c);
        // x and y on a Window are meaningless
        if c.root_element
            .borrow()
            .builtin_type()
            .is_some_and(|b| matches!(b.name.as_str(), "Window" | "Dialog"))
        {
            for prop in ["x", "y"] {
                if let Some(b) = c.root_element.borrow().binding_cell_including_synthetic(prop) {
                    #[cfg(feature = "slint-sc")]
                    if diag.slint_sc {
                        diag.slint_sc_error(&format!("The property '{prop}' is"), &*b.borrow());
                        continue;
                    }
                    diag.push_warning(
                        format!(
                            "Setting '{prop}' on a Window is deprecated, it doesn't affect the position of the window"
                        ),
                        &*b.borrow(),
                    );
                }
            }
            // The application gives the window its size, so the size is an
            // output of the component rather than something the file sets.
            #[cfg(feature = "slint-sc")]
            for prop in ["width", "height"] {
                if let Some(b) = c.root_element.borrow().binding_cell_including_synthetic(prop) {
                    diag.slint_sc_error(
                        &format!("Binding the '{prop}' of the root element is"),
                        &*b.borrow(),
                    );
                }
            }
        }
        let weak = Rc::downgrade(&c);
        recurse_elem(&c.root_element, &(), &mut |e, _| {
            e.borrow_mut().enclosing_component = weak.clone();
            if let Some(qualified_id) =
                e.borrow_mut().debug.first_mut().and_then(|x| x.qualified_id.as_mut())
            {
                *qualified_id = format_smolstr!("{}::{}", c.id, qualified_id);
            }
        });
        c
    }

    fn check_slot_validity(&self, diagnostics: &mut BuildDiagnostics, tr: &TypeRegister) {
        if !tr.experimental_features.contains(ExperimentalFeature::NamedSlots) {
            return;
        }
        if self.is_global() || self.is_interface() {
            return;
        }
        let mut declared_slot_nodes = BTreeMap::<SmolStr, syntax_nodes::DeclaredIdentifier>::new();
        let mut declared_names = HashSet::new();
        for slot in self.declared_slots.borrow().iter() {
            if slot.name == "children" && !slot.is_default {
                diagnostics.push_error(
                    format!(
                        "The name '{}' is reserved for the default slot. Use @children instead",
                        slot.name
                    ),
                    &slot.name_node,
                );
                continue;
            }
            declared_slot_nodes.insert(slot.insertion_name().into(), slot.name_node.clone());
            if !declared_names.insert(slot.name.clone()) {
                diagnostics.push_error(
                    format!("Duplicate slot declaration '{}'", slot.name),
                    &slot.name_node,
                );
            }
        }
        for (name, cip) in self.child_insertion_points.borrow().iter() {
            if name == DEFAULT_SLOT_NAME {
                continue;
            }
            if !declared_slot_nodes.contains_key(name.as_str()) {
                diagnostics
                    .push_error(format!("The slot '{name}' is used but not declared"), &cip.node);
            }
        }
        for slot in self.declared_slots.borrow().iter() {
            if let Some(default) = slot.defaults.first()
                && let Some(cip) = self.child_insertion_points.borrow().get(slot.insertion_name())
                && matches!(cip.node, ChildInsertionPointNode::SlotForwarding(_))
                && let Some(forwarding) =
                    cip.parent.borrow().forwarded_slots.iter().find(|f| f.source == slot.name)
            {
                diagnostics.push_error(
                    format!(
                        "Remove the default content of the forwarded slot '{}'; set it on the target slot '{}' instead",
                        slot.name, forwarding.target
                    ),
                    default,
                );
            }
        }
        for (name, node) in declared_slot_nodes.iter() {
            if self
                .declared_slots
                .borrow()
                .iter()
                .any(|slot| slot.is_collection && slot.insertion_name() == name)
            {
                continue;
            }
            let has_rejected_placeholder = self
                .declared_slots
                .borrow()
                .iter()
                .any(|slot| slot.has_rejected_placeholder && slot.insertion_name() == name);
            if !self.child_insertion_points.borrow().contains_key(name.as_str())
                && !has_rejected_placeholder
            {
                diagnostics.push_error(format!("The slot '{name}' is declared but not used"), node);
            }
        }
        for slot in self.declared_slots.borrow().iter().filter(|s| s.is_collection) {
            let mut expanded =
                self.child_insertion_points.borrow().get(slot.insertion_name()).is_some_and(
                    |point| matches!(point.node, ChildInsertionPointNode::SlotForwarding(_)),
                );
            recurse_elem(&self.root_element, &(), &mut |element, _| {
                expanded |= element
                    .borrow()
                    .slot_expansion
                    .as_ref()
                    .is_some_and(|e| e.slot_name == slot.name);
            });
            if !expanded && !slot.has_rejected_placeholder {
                diagnostics.push_error(
                    format!(
                        "Collection slot '{0}' is declared but not used. Expand it with a 'for' loop, such as 'for item in {0}: item {{ }}'",
                        slot.name
                    ),
                    &slot.name_node,
                );
            }
        }
    }

    /// This component is a global component introduced with the "global" keyword
    pub fn is_global(&self) -> bool {
        match &self.root_element.borrow().base_type {
            ElementType::Global => true,
            ElementType::Builtin(c) => c.is_global,
            _ => false,
        }
    }

    /// This is an interface introduced with the "interface" keyword
    pub fn is_interface(&self) -> bool {
        matches!(&self.root_element.borrow().base_type, ElementType::Interface(_))
    }

    /// True if this component's root resolves to the `SystemTrayIcon` builtin.
    pub fn inherits_system_tray_icon(&self) -> bool {
        self.root_element.borrow().builtin_type().is_some_and(|b| b.name == "SystemTrayIcon")
    }

    /// Returns the names of aliases to global singletons, exactly as
    /// specified in the .slint markup (not normalized).
    pub fn global_aliases(&self) -> Vec<SmolStr> {
        self.exported_global_names
            .borrow()
            .iter()
            .filter(|name| name.as_str() != self.root_element.borrow().id)
            .map(|name| name.original_name())
            .collect()
    }

    // Number of repeaters in this component, including sub-components
    pub fn repeater_count(&self) -> u32 {
        let mut count = 0;
        recurse_elem(&self.root_element, &(), &mut |element, _| {
            let element = element.borrow();
            if let Some(sub_component) = element.sub_component() {
                count += sub_component.repeater_count();
            } else if element.repeated.is_some() {
                count += 1;
            }
        });
        count
    }

    /// Convenience accessor to get the parent element if this component is a repeated component, or None otherwise.
    ///
    /// # Panics
    ///
    /// Panics if the Self::parent_element member is currently mutably borrowed
    pub fn parent_element(&self) -> Option<ElementRc> {
        self.parent_element.borrow().upgrade()
    }

    /// Whether a state of this component changes `property_name` on its root element
    pub fn state_changes_root_property(&self, property_name: &str) -> bool {
        let root = &self.root_element;
        let mut found = false;
        recurse_elem(root, &(), &mut |elem, _| {
            found |= elem.borrow().states.iter().any(|state| {
                state.property_changes.iter().any(|(property, ..)| {
                    property.name() == property_name && Rc::ptr_eq(&property.element(), root)
                })
            });
        });
        found
    }
}

#[derive(Clone, Debug, Default)]
pub struct PropertyDeclaration {
    pub property_type: Type,
    pub node: Option<SyntaxNode>,
    /// Tells if getter and setter will be added to expose in the native language API
    pub expose_in_public_api: bool,
    /// Public API property exposed as an alias: it shouldn't be generated but instead forward to the alias.
    pub is_alias: Option<NamedReference>,
    pub visibility: PropertyVisibility,
    /// For function or callback: whether it is declared as `pure` (None for private function for which this has to be deduced)
    pub pure: Option<bool>,
    /// For a declaration that shadows an inherited member: the name as written in the source.
    /// The declaration itself is stored under a mangled name, see [`Element::shadowing_members`].
    pub shadowed_name: Option<SmolStr>,
    /// Declared `@shadowable`, so an inheriting component may shadow it.
    pub shadowable: bool,
    /// Declared `@testable`: the property is guaranteed to appear in the testable-property
    /// introspection channel (see [`crate::llr::TestableProperty`]), regardless of its
    /// visibility or whether the document reads it.
    pub testable: bool,
    /// The name the declaration had on the element it was moved from, when the
    /// move_declarations pass hoisted it onto the root element from another
    /// element of the component, under a name of its own making. What the
    /// component itself declares, in the source or through the component it
    /// inherits from, keeps this `None`.
    pub moved_from: Option<SmolStr>,
    /// Some if the member was declared with `@deprecated`. The string is the message given as
    /// argument, shown after "The property 'xxx' has been deprecated:" in the warning. It is
    /// empty when the declaration gives no advice on a replacement, and the warning then stops
    /// after naming the member.
    pub deprecated: Option<SmolStr>,
    /// Set on a property the source can't name, such as `layoutinfo-h`: one a compiler pass
    /// invented for its own use.
    /// Most come from [`crate::layout::create_new_prop`], which sets this.
    /// A pass that declares one by hand sets it too, unless it exposes the property to the source.
    pub synthesized: bool,
}

impl PropertyDeclaration {
    // For diagnostics: return a node pointing to the type
    pub fn type_node(&self) -> Option<SyntaxNode> {
        let node = self.node.as_ref()?;
        if let Some(x) = syntax_nodes::PropertyDeclaration::new(node.clone()) {
            Some(x.Type().map_or_else(|| x.into(), |x| x.into()))
        } else {
            node.clone().into()
        }
    }

    /// The name the member is declared under, un-mangled, given its internal key.
    pub fn declared_name<'a>(&'a self, internal_name: &'a SmolStr) -> &'a SmolStr {
        self.shadowed_name.as_ref().unwrap_or(internal_name)
    }

    /// A declaration that shadows an inherited member but is private: it is invisible outside its
    /// component, so from there the inherited member stays reachable instead.
    pub fn is_private_shadow(&self) -> bool {
        self.shadowed_name.is_some() && self.visibility == PropertyVisibility::Private
    }
}

/// Whether the declaration is marked `@shadowable` (an experimental feature).
fn shadowable_attribute(
    node: Option<syntax_nodes::ShadowableAttribute>,
    tr: &TypeRegister,
    diag: &mut BuildDiagnostics,
) -> bool {
    node.is_some_and(|node| {
        !reject_experimental_feature(
            diag,
            tr,
            ExperimentalFeature::Shadowable,
            "@shadowable",
            &node,
        )
    })
}

/// The `@testable` attribute (an experimental feature), if the declaration has one.
fn testable_attribute(
    node: Option<syntax_nodes::TestableAttribute>,
    tr: &TypeRegister,
    diag: &mut BuildDiagnostics,
) -> Option<syntax_nodes::TestableAttribute> {
    node.filter(|node| {
        !reject_experimental_feature(diag, tr, ExperimentalFeature::Testable, "@testable", node)
    })
}

/// The message from a `@deprecated` attribute on a member, empty when the declaration gives no
/// advice on a replacement. `None` when the member isn't deprecated.
fn member_deprecation(
    deprecation: Option<syntax_nodes::PropertyDeprecation>,
    diag: &mut BuildDiagnostics,
) -> Option<SmolStr> {
    let deprecation = deprecation?;
    // A missing message is reported by the parser, so don't pile on here.
    let literal = deprecation.child_token(SyntaxKind::StringLiteral)?;
    crate::literals::unescape_string_reporting(Some(&literal), diag, &deprecation)
}

/// Shift the locality flags of a result that came from the element's base rather than itself.
fn from_base(mut r: PropertyLookupResult<'_>) -> PropertyLookupResult<'_> {
    r.is_in_direct_base = r.is_local_to_component;
    r.is_local_to_component = false;
    r
}

/// Every element but a declaration's root sits inside a SubElement.
fn is_component_root(node: &syntax_nodes::Element) -> bool {
    node.parent().is_some_and(|n| n.kind() == SyntaxKind::Component)
}

fn implement_is_allowed(node: &syntax_nodes::Element) -> bool {
    let mut candidate = node.parent();
    while let Some(declaration) = candidate {
        if declaration.kind() == SyntaxKind::Component {
            return !matches!(
                declaration.child_text(SyntaxKind::Identifier).as_deref(),
                Some("global" | "interface")
            );
        }
        candidate = declaration.parent();
    }
    true
}

fn disallow_non_member_content(
    node: &syntax_nodes::Element,
    declaration: &ElementType,
    diag: &mut BuildDiagnostics,
) {
    let mut error_on = |node: &dyn Spanned, what: &str| {
        let element_type = match declaration {
            ElementType::Global => "A global component",
            ElementType::Interface(_) => "An interface",
            _ => "An unexpected type",
        };
        diag.push_error(format!("{element_type} cannot have {what}"), node);
    };
    node.SubElement().for_each(|n| error_on(&n, "sub elements"));
    node.RepeatedElement().for_each(|n| error_on(&n, "sub elements"));
    node.ConditionalElement().for_each(|n| error_on(&n, "sub elements"));
    if let Some(n) = node.ChildrenPlaceholder() {
        error_on(&n, "sub elements");
    }
    node.PropertyAnimation().for_each(|n| error_on(&n, "animations"));
    node.States().for_each(|n| error_on(&n, "states"));
    node.Transitions().for_each(|n| error_on(&n, "transitions"));
    if matches!(declaration, ElementType::Global) {
        node.CallbackDeclaration().for_each(|cb| {
            if parser::identifier_text(&cb.DeclaredIdentifier()).is_some_and(|s| s == "init") {
                error_on(&cb, "an 'init' callback")
            }
        });
    }
    node.CallbackConnection().for_each(|cb| {
        if parser::identifier_text(&cb).is_some_and(|s| s == "init") {
            error_on(&cb, "an 'init' callback")
        }
    });
    node.MatchElement().for_each(|n| error_on(&n, "match elements"));
    node.SlotDeclaration().for_each(|n| error_on(&n, "slots"));

    if matches!(declaration, ElementType::Interface(_)) {
        node.Binding().for_each(|n| error_on(&n, "bindings"));
        node.TwoWayBinding().for_each(|n| error_on(&n, "two-way bindings"));

        node.ImplementStatement().for_each(|stmt| {
            diag.push_error(
                "Interfaces cannot implement another interface, use 'inherits' instead".into(),
                &stmt,
            );
        });
    } else {
        node.ImplementStatement().for_each(|stmt| {
            diag.push_error("Globals cannot implement an interface".into(), &stmt);
        });
    }
}

/// The error for a declaration that collides with a member it may not shadow.
/// `kind` is `None` for a function.
fn cannot_override_message(
    kind: Option<&str>,
    name: &SmolStr,
    declared_in: &Option<Rc<Component>>,
) -> String {
    let kind = kind.map_or_else(String::new, |kind| format!("{kind} "));
    match declared_in {
        Some(base) => format!("Cannot override {kind}'{name}' declared in '{}'", base.id),
        None => format!("Cannot override {kind}'{name}'"),
    }
}

/// How a declaration relates to a member of the same name already reachable from the element.
/// See [`Element::member_declaration`].
enum MemberDeclaration {
    /// No member of that name exists yet
    New,
    /// Shadows an inherited member: the declaration goes under `internal_name`, so the source
    /// name keeps resolving to the shadowed member for the code written against it.
    Shadow {
        internal_name: SmolStr,
        /// Shadowing a member that isn't visible here is silent
        warning: Option<String>,
    },
    /// A member of that name already exists and may not be shadowed
    Conflict {
        existing_type: Type,
        /// The base component declaring it, unless it is declared on this element itself
        declared_in: Option<Rc<Component>>,
    },
}

impl MemberDeclaration {
    /// Record the member on `elem`, warning if it shadows a member visible here.
    /// Returns the name to declare it under, which differs from `source_name` when it shadows.
    fn register(
        self,
        elem: &mut Element,
        source_name: &SmolStr,
        node: &dyn Spanned,
        diag: &mut BuildDiagnostics,
    ) -> SmolStr {
        let Self::Shadow { internal_name, warning } = self else {
            return source_name.clone();
        };
        elem.shadowing_members.insert(source_name.clone(), internal_name.clone());
        if let Some(warning) = warning {
            diag.push_warning(warning, node);
        }
        internal_name
    }
}

impl From<Type> for PropertyDeclaration {
    fn from(ty: Type) -> Self {
        PropertyDeclaration { property_type: ty, ..Self::default() }
    }
}

#[derive(Debug)]
pub enum PropertyAnimation {
    Static(ElementRc),
    Transition { state_ref: Expression, animations: Vec<TransitionPropertyAnimation> },
}

pub fn deep_clone_animation_element(e: &ElementRc) -> ElementRc {
    let e = e.borrow();
    debug_assert!(e.children.is_empty());
    debug_assert!(e.property_declarations.is_empty());
    debug_assert!(e.states.is_empty() && e.transitions.is_empty());
    Rc::new(RefCell::new(Element {
        id: e.id.clone(),
        base_type: e.base_type.clone(),
        bindings: e.bindings.clone(),
        property_analysis: e.property_analysis.clone(),
        enclosing_component: e.enclosing_component.clone(),
        repeated: None,
        debug: e.debug.clone(),
        ..Default::default()
    }))
}

impl Clone for PropertyAnimation {
    fn clone(&self) -> Self {
        match self {
            PropertyAnimation::Static(e) => {
                PropertyAnimation::Static(deep_clone_animation_element(e))
            }
            PropertyAnimation::Transition { state_ref, animations } => {
                PropertyAnimation::Transition {
                    state_ref: state_ref.clone(),
                    animations: animations
                        .iter()
                        .map(|t| TransitionPropertyAnimation {
                            state_id: t.state_id,
                            direction: t.direction,
                            animation: deep_clone_animation_element(&t.animation),
                        })
                        .collect(),
                }
            }
        }
    }
}

/// Map the accessibility property (eg "accessible-role", "accessible-label") to its named reference
#[derive(Default, Clone)]
pub struct AccessibilityProps(pub BTreeMap<String, NamedReference>);

#[derive(Clone, Debug)]
pub struct GeometryProps {
    pub x: NamedReference,
    pub y: NamedReference,
    pub width: NamedReference,
    pub height: NamedReference,
}

/// The z-order of a child element within a parent that has dynamic z-ordering.
#[derive(Clone, Debug)]
pub enum ZOrder {
    /// z is a compile-time constant (used for repeater/conditional children).
    Constant(f32),
    /// z is bound to a runtime expression (NamedReference to the child's z property).
    Dynamic(NamedReference),
    /// The child is a repeated element (`for` or `if`) whose instances each have
    /// their own z value: they are expanded and sorted individually among the
    /// parent's children. The NamedReference is the z property within the repeated
    /// component, evaluated per instance.
    PerInstance(NamedReference),
}

impl GeometryProps {
    pub fn new(element: &ElementRc) -> Self {
        Self {
            x: NamedReference::new(element, SmolStr::new_static("x")),
            y: NamedReference::new(element, SmolStr::new_static("y")),
            width: NamedReference::new(element, SmolStr::new_static("width")),
            height: NamedReference::new(element, SmolStr::new_static("height")),
        }
    }
}

pub type BindingsMap = BTreeMap<SmolStr, RefCell<BindingExpression>>;

/// A sealed wrapper around an element's binding map.
///
/// The inner map is private to the `object_tree` module, so other modules cannot read or mutate
/// it in a hook-unaware way (treating a synthetic debug hook as a real binding). All access from
/// outside goes through the hook-aware accessors on [`Element`]. The field itself can stay public
/// — `Element` struct literals keep compiling — because the seal is on this inner map.
#[derive(Clone, Default)]
pub struct Bindings(BindingsMap);

impl std::iter::FromIterator<(SmolStr, RefCell<BindingExpression>)> for Bindings {
    fn from_iter<T: IntoIterator<Item = (SmolStr, RefCell<BindingExpression>)>>(iter: T) -> Self {
        Bindings(iter.into_iter().collect())
    }
}

impl From<BindingsMap> for Bindings {
    fn from(map: BindingsMap) -> Self {
        Bindings(map)
    }
}

impl Bindings {
    /// The raw binding cell for `name`, including a synthetic debug hook.
    ///
    /// The counterpart of [`Element::binding_cell_including_synthetic`], for code that holds a
    /// `&Bindings` (e.g. an animation element's bindings) rather than a whole `Element`.
    pub fn binding_cell_including_synthetic(
        &self,
        name: &str,
    ) -> Option<&RefCell<BindingExpression>> {
        self.0.get(name)
    }
}

/// The file and the start of an element in the source.
/// It identifies the element through all the compiler passes.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct ElementLocation {
    pub path: SourcePath,
    /// The start of the element's `Element` syntax node, which is its type name,
    /// such as `Rectangle` in `foo := Rectangle { }`.
    /// The root of `component Foo { }` has no type name and starts at its `{`.
    /// The node doesn't include the id, or the `if` or `for` in front of the type name.
    pub offset: TextSize,
}

impl ElementLocation {
    pub fn of(node: &syntax_nodes::Element) -> Self {
        Self { path: node.source_file.path().clone(), offset: node.text_range().start() }
    }

    pub fn property(&self, name: &str) -> ElementProperty {
        ElementProperty { element: self.clone(), property: name.into() }
    }
}

/// A property of an element in the source, such as the one that a debug hook observes.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct ElementProperty {
    pub element: ElementLocation,
    pub property: SmolStr,
}

#[derive(Clone, Debug)]
pub struct ElementDebugInfo {
    // The id qualified with the enclosing component name. Given `foo := Bar {}` this is `EnclosingComponent::foo`
    pub qualified_id: Option<SmolStr>,
    pub type_name: String,
    pub node: syntax_nodes::Element,
    // Field to indicate whether this element was a layout that had
    // been lowered into a rectangle in the lower_layouts pass.
    pub layout: Option<crate::layout::Layout>,
    /// Set to true if the ElementDebugInfo following this one in the debug vector
    /// in Element::debug is the last one and the next entry belongs to an other element.
    /// This can happen as a result of rectangle optimization, for example.
    pub element_boundary: bool,
}

impl ElementDebugInfo {
    // Returns a comma separate string that encodes the element type name (`Rectangle`, `MyButton`, etc.),
    // the qualified id (`SurroundingComponent::my-id`), and optionally the layout kind
    // (`h-box`, `v-box`, `grid`, `flex-box`).
    fn encoded_element_info(&self) -> String {
        let mut info = self.type_name.clone();
        info.push(',');
        if let Some(id) = self.qualified_id.as_ref() {
            info.push_str(id);
        }
        info.push(',');
        if let Some(layout) = &self.layout {
            use crate::expression_types::Orientation;
            use crate::layout::Layout;
            match layout {
                Layout::BoxLayout(b) => match b.orientation {
                    Orientation::Horizontal => info.push_str("h-box"),
                    Orientation::Vertical => info.push_str("v-box"),
                },
                Layout::GridLayout(_) => info.push_str("grid"),
                Layout::FlexboxLayout(_) => info.push_str("flex-box"),
            }
        }
        info
    }
}

/// An Element is an instantiation of a Component
#[derive(Default)]
pub struct Element {
    /// The id as named in the original .slint file.
    ///
    /// Note that it can only be used for lookup before inlining.
    /// After inlining there can be duplicated id in the component.
    /// The id are then re-assigned unique id in the assign_id pass
    pub id: SmolStr,
    //pub base: QualifiedTypeName,
    pub base_type: ElementType,
    /// Currently contains also the callbacks. FIXME: should that be changed?
    pub bindings: Bindings,
    pub change_callbacks: BTreeMap<SmolStr, RefCell<Vec<Expression>>>,
    pub property_analysis: RefCell<BTreeMap<SmolStr, PropertyAnalysis>>,

    pub children: Vec<ElementRc>,
    /// The component which contains this element.
    pub enclosing_component: Weak<Component>,

    pub property_declarations: BTreeMap<SmolStr, PropertyDeclaration>,

    /// Members that shadow an inherited one, mapping the source name to the mangled key in
    /// `property_declarations`.
    pub shadowing_members: BTreeMap<SmolStr, SmolStr>,

    /// For each declaration the move_declarations pass hoisted off this element:
    /// the name as declared in the source, and the root-element key it lives under now.
    /// Debug info uses it to attribute a component's properties back to the declaring
    /// element (see `SubComponent::testable_properties` in the LLR).
    pub moved_property_declarations: Vec<(SmolStr, SmolStr)>,

    /// Main owner for a reference to a property.
    pub named_references: crate::namedreference::NamedReferenceContainer,

    /// This element is part of a `for <xxx> in <model>`:
    pub repeated: Option<RepeatedElementInfo>,
    /// This element is a placeholder to embed an Component at
    pub is_component_placeholder: bool,

    /// Z-order of this element within a parent whose children are dynamically z-ordered.
    /// Stored on the child so it remains consistent when the children vector is reordered
    /// or moved to another parent.
    pub z_order: Option<ZOrder>,

    pub states: Vec<State>,
    pub transitions: Vec<Transition>,
    pub match_elements: Vec<MatchElementInfo>,
    /// true when this item's geometry is handled by a layout
    pub child_of_layout: bool,
    /// true when this item is a direct cell of a `FlexboxLayout`. Narrower
    /// than `child_of_layout`: only flexbox cells need the per-repeater
    /// `flexbox_layout_item_info` accessor.
    pub child_of_flexbox: bool,
    /// The orientation of the box layout this element is a repeated cell of.
    /// Only set when the cell also binds `cross-axis-self-alignment`; lets the
    /// generated `layout_item_info` return that value only for the cross axis,
    /// so the main-axis cache stays independent of it.
    pub parent_box_layout_orientation: Option<Orientation>,
    /// The property pointing to the layout info. `(horizontal, vertical)`
    ///
    /// Query it through `Element::effective_layout_info_prop`: the horizontal one
    /// it returns may be `layout_info_h_at_own_height`
    /// instead of `.0`. Use the field itself to copy, move, or write through it,
    /// where the element's own property is the one meant.
    pub layout_info_prop: Option<(NamedReference, NamedReference)>,
    /// `pure function layoutinfo-v-with-constraint(width: length) -> LayoutInfo`
    /// synthesized for elements whose vertical layout info depends on
    /// their width — lets the parent supply the width and avoid the
    /// recursion that would happen via the descendants' width property.
    pub layout_info_v_with_constraint: Option<NamedReference>,
    /// `layoutinfo-h-at-own-height`, the horizontal layout info of a column
    /// direction `FlexboxLayout` computed at its own height instead of an
    /// unbounded one, so a wrapping column counts the columns that fit. Only
    /// read where the height is settled by the source: see
    /// `Element::height_is_literal` and `Element::effective_layout_info_prop`.
    pub layout_info_h_at_own_height: Option<NamedReference>,
    /// The property holding the layout info the item itself reports, without the element's
    /// constraints. `(horizontal, vertical)`
    pub implicit_layout_info_prop: (Option<NamedReference>, Option<NamedReference>),
    /// Whether the effective `height` binding, on the element or a base, is a
    /// length literal that is not a percentage. Such a height can be read while
    /// computing the element's own horizontal layout info without closing a
    /// binding loop. `lower_layouts` computes it once with
    /// `Element::compute_height_is_literal`, which says why the rule is that
    /// narrow, while the bindings are still where the source put them.
    pub height_is_literal: bool,
    /// Whether we have `preferred-{width,height}: 100%`
    pub default_fill_parent: (bool, bool),

    pub accessibility_props: AccessibilityProps,

    pub(crate) implement_statements: Vec<interfaces::ImplementedInterface>,

    /// Reference to the property.
    /// This is always initialized from the element constructor, but is Option because it references itself
    pub geometry_props: Option<GeometryProps>,

    /// true if this Element is the fake Flickable content element
    pub is_flickable_content: bool,

    /// True if a sub-window was lowered out of this element's children.
    /// The sub-window's component keeps this element as its parent, so it can't be optimized away.
    pub has_sub_window_child: bool,

    /// True for compiler-generated tooltip `PopupWindow` instances (see `lower_tooltips`).
    pub is_tooltip: bool,

    /// This is the component-local index of this item in the item tree array.
    /// It is generated after the last pass and before the generators run.
    pub item_index: OnceCell<u32>,
    /// the index of the first children in the tree, set with item_index
    pub item_index_of_first_children: OnceCell<u32>,

    /// True when this element is in a component was declared with the `:=` symbol instead of the `component` keyword
    pub is_legacy_syntax: bool,

    /// How deep the element was inlined. Its own bindings have a
    /// [`BindingExpression::priority`] of `1 + inline_depth`.
    pub inline_depth: i32,

    /// If this element is assigned to a specific slot in its parent component (e.g., `name << ...`)
    pub slot_target: Option<SmolStr>,
    /// Elements from a rejected assignment participate in name lookup, but cannot fill a slot.
    pub from_rejected_slot_assignment: bool,

    /// If this element is the default content of a slot (e.g., `slot name << ...`), which callers can replace.
    /// Also set on a root-level assignment to an inherited untyped slot (`name << ...`).
    pub slot_default: Option<SmolStr>,

    pub empty_slot_assignments: Vec<SmolStr>,

    pub is_typed_slot: bool,
    pub slot_collection: bool,
    pub slot_expansion: Option<SlotExpansion>,

    /// Slot forwarding mappings declared on this element: `target: source;`
    pub forwarded_slots: Vec<SlotForwarding>,

    /// Information about the grid cell containing this element, if applicable
    pub grid_layout_cell: Option<Rc<RefCell<crate::layout::GridLayoutCell>>>,

    /// Debug information about this element.
    ///
    /// There can be several in case of inlining or optimization (child merged into their parent).
    ///
    /// The order in the list is first the parent, and then the removed children.
    pub debug: Vec<ElementDebugInfo>,
}

impl Spanned for Element {
    fn span(&self) -> crate::diagnostics::Span {
        self.debug
            .first()
            .map(|n| {
                // If possible, only span the qualified name of the Element (i.e. the `MyElement`
                // part of `MyElement { ... }`, as otherwise the span can get very large, which
                // isn't useful for showing diagnostics.
                // Only use the full span as the fallback.
                n.node.QualifiedName().as_ref().map(Spanned::span).unwrap_or_else(|| n.node.span())
            })
            .unwrap_or_default()
    }

    fn source_file(&self) -> Option<&crate::diagnostics::SourceFile> {
        self.debug.first().map(|n| &n.node.source_file)
    }

    fn edition_from(&self, edition: SlintEdition) -> bool {
        self.edition() >= Some(edition)
    }
}

impl core::fmt::Debug for Element {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        pretty_print(f, self, 0)
    }
}

pub fn pretty_print(
    f: &mut impl std::fmt::Write,
    e: &Element,
    indentation: usize,
) -> std::fmt::Result {
    if let Some(repeated) = &e.repeated {
        write!(f, "for {}[{}] in ", repeated.model_data_id, repeated.index_id)?;
        expression_tree::pretty_print(f, &repeated.model)?;
        write!(f, ":")?;
        if let ElementType::Component(base) = &e.base_type {
            write!(f, "(base) ")?;
            if base.parent_element().is_some() {
                pretty_print(f, &base.root_element.borrow(), indentation)?;
                return Ok(());
            }
        }
    }
    if e.is_component_placeholder {
        write!(f, "/* Component Placeholder */ ")?;
    }
    writeln!(f, "{} := {} {{  /* {} */", e.id, e.base_type, e.element_infos())?;
    let mut indentation = indentation + 1;
    macro_rules! indent {
        () => {
            for _ in 0..indentation {
                write!(f, "   ")?
            }
        };
    }
    for (name, ty) in &e.property_declarations {
        indent!();
        if let Some(alias) = &ty.is_alias {
            writeln!(f, "alias<{}> {} <=> {:?};", ty.property_type, name, alias)?
        } else {
            writeln!(f, "property<{}> {};", ty.property_type, name)?
        }
    }
    for (name, expr) in &e.bindings.0 {
        indent!();
        write!(f, "{name}: ")?;
        let Ok(expr) = expr.try_borrow() else {
            writeln!(f, "<borrowed>")?;
            continue;
        };
        expression_tree::pretty_print(f, &expr.expression)?;
        if expr.analysis.as_ref().is_some_and(|a| a.is_const) {
            write!(f, "/*const*/")?;
        }
        writeln!(f, ";")?;
        //writeln!(f, "; /*{}*/", expr.priority)?;
        if let Some(anim) = &expr.animation {
            indent!();
            writeln!(f, "animate {name} {anim:?}")?;
        }
        for nr in &expr.two_way_bindings {
            indent!();
            writeln!(f, "{name} <=> {nr:?};")?;
        }
    }
    for (name, ch) in &e.change_callbacks {
        for ex in &*ch.borrow() {
            indent!();
            write!(f, "changed {name} => ")?;
            expression_tree::pretty_print(f, ex)?;
            writeln!(f)?;
        }
    }
    if !e.states.is_empty() {
        indent!();
        writeln!(f, "states {:?}", e.states)?;
    }
    if !e.transitions.is_empty() {
        indent!();
        writeln!(f, "transitions {:?} ", e.transitions)?;
    }
    for c in &e.children {
        indent!();
        pretty_print(f, &c.borrow(), indentation)?
    }
    if let Some(g) = &e.geometry_props {
        indent!();
        writeln!(f, "geometry {g:?} ")?;
    }

    /*if let Type::Component(base) = &e.base_type {
        pretty_print(f, &c.borrow(), indentation)?
    }*/
    indentation -= 1;
    indent!();
    writeln!(f, "}}")
}

#[derive(Debug, Clone)]
pub struct ListViewInfo {
    pub content_y: NamedReference,
    /// `None` when the user explicitly sets `content-height` on the ListView;
    /// `Some` when the ListView computes it from the content.
    pub content_height: Option<NamedReference>,
    /// `None` when the user explicitly sets `content-width` on the ListView;
    /// `Some` when the ListView computes it from the content.
    pub content_width: Option<NamedReference>,
    /// The ListView's inner visible height (not counting eventual scrollbar)
    pub listview_height: NamedReference,
    /// The ListView's inner visible width (not counting eventual scrollbar)
    pub listview_width: NamedReference,
    /// The ListView's `ensure-row-visible` function, if it declares one
    pub ensure_row_visible: Option<NamedReference>,
    /// The row's `height`. Unlike the root's geometry, a wrapper such as the
    /// zero-size Clip of the `visible` pass doesn't replace it.
    pub row_height: NamedReference,
}

#[derive(Debug, Clone)]
/// If the parent element is a repeated element, this has information about the models
pub struct RepeatedElementInfo {
    pub model: Expression,
    /// The `for` model or `if` condition in the source
    pub model_location: Option<SourceLocation>,
    pub model_data_id: SmolStr,
    pub index_id: SmolStr,
    /// A conditional element is just a for whose model is a boolean expression
    ///
    /// When this is true, the model is of type boolean instead of Model
    pub is_conditional_element: bool,
    /// When the for is the delegate of a ListView
    pub is_listview: Option<ListViewInfo>,
}

/// Struct for a match element that later is resolved into standard conditional elements
pub struct MatchElementInfo {
    /// The match element node, used for diagnostics related to the match element as a whole
    pub node: syntax_nodes::MatchElement,
    /// The value that is matched on
    pub subject: Expression,
    /// Each case and the corresponding element
    pub cases: Vec<MatchCaseInfo>,
    /// The `*` case of the match element, if any
    pub wildcard: WildcardMatchCaseInfo,
}

pub enum WildcardMatchCaseInfo {
    None,
    Empty,
    Element(ElementRc),
}

/// One case of a match element
pub struct MatchCaseInfo {
    /// The value the subject is compared against
    pub value: Expression,
    /// The syntax node
    pub node: syntax_nodes::Expression,
    /// The element to potentially show. None for the empty case
    pub element: Option<ElementRc>,
}

impl MatchElementInfo {
    /// The elements of all the cases, skipping the empty cases
    pub fn elements(&self) -> impl Iterator<Item = ElementRc> + '_ {
        self.cases.iter().filter_map(|case| case.element.clone()).chain(match &self.wildcard {
            WildcardMatchCaseInfo::Element(e) => Some(e.clone()),
            WildcardMatchCaseInfo::None | WildcardMatchCaseInfo::Empty => None,
        })
    }

    /// Make every case a conditional element
    pub fn lower_to_conditional_elements(&self) {
        let compare = |value: &Expression, op| Expression::BinaryExpression {
            lhs: Box::new(self.subject.clone()),
            rhs: Box::new(value.clone()),
            op,
            source_location: None,
        };
        let show_when = |element: &ElementRc, condition| {
            element.borrow_mut().repeated = Some(RepeatedElementInfo {
                model: condition,
                model_location: None,
                model_data_id: SmolStr::default(),
                index_id: SmolStr::default(),
                is_conditional_element: true,
                is_listview: None,
            });
        };

        for case in &self.cases {
            if let Some(element) = &case.element {
                show_when(element, compare(&case.value, '='));
            }
        }
        if let WildcardMatchCaseInfo::Element(wildcard) = &self.wildcard {
            let condition = self
                .cases
                .iter()
                .map(|case| compare(&case.value, '!'))
                .reduce(|lhs, rhs| Expression::BinaryExpression {
                    lhs: Box::new(lhs),
                    rhs: Box::new(rhs),
                    op: '&',
                    source_location: None,
                })
                .unwrap_or(Expression::BoolLiteral(true));
            show_when(wildcard, condition);
        }
    }
}

pub type ElementRc = Rc<RefCell<Element>>;
pub type ElementWeak = Weak<RefCell<Element>>;

impl Element {
    pub fn make_rc(self) -> ElementRc {
        let r = ElementRc::new(RefCell::new(self));
        let g = GeometryProps::new(&r);
        r.borrow_mut().geometry_props = Some(g);
        r
    }

    /// The edition of the component that declares the element, which inlining doesn't change.
    /// An element that a pass created takes the edition of its component.
    pub fn edition(&self) -> Option<SlintEdition> {
        if let Some(file) = self.source_file() {
            return file.edition();
        }
        let component = self.enclosing_component.upgrade()?;
        if let Some(node) = &component.node {
            return node.source_file.edition();
        }
        let root = component.root_element.try_borrow().ok()?;
        root.source_file()?.edition()
    }

    pub fn from_node(
        node: syntax_nodes::Element,
        id: SmolStr,
        parent_type: ElementType,
        component_child_insertion_points: &mut BTreeMap<String, ChildrenInsertionPoint>,
        declared_slots: &mut Vec<DeclaredSlot>,
        is_legacy_syntax: bool,
        diag: &mut BuildDiagnostics,
        tr: &TypeRegister,
    ) -> ElementRc {
        let Some((r, implemented_interfaces, child_implements)) = Self::element_without_children(
            &node,
            id,
            parent_type,
            is_legacy_syntax,
            diag,
            tr,
            None,
        ) else {
            return ElementRc::default();
        };

        let is_component_root = is_component_root(&node);
        Self::apply_slots(&node, &r, component_child_insertion_points, declared_slots, diag, tr);

        let mut assigned_slots: HashSet<SmolStr> = r
            .borrow()
            .children
            .iter()
            .filter_map(|child| child.borrow().slot_target.clone())
            .collect();

        for se in node.children() {
            if se.kind() == SyntaxKind::SubElement {
                if let Some(slot_name) =
                    Self::sub_element_slot_placeholder_name(&se, declared_slots)
                {
                    if typed_slots::create_placeholder(
                        &se,
                        &slot_name,
                        &r,
                        component_child_insertion_points,
                        declared_slots,
                        is_legacy_syntax,
                        diag,
                        tr,
                    ) {
                        continue;
                    }
                    if Self::register_slot_placeholder(
                        &se,
                        slot_name.clone(),
                        &r,
                        component_child_insertion_points,
                        diag,
                        tr,
                    ) {
                        Self::place_slot_default(
                            &slot_name,
                            &r,
                            declared_slots,
                            is_legacy_syntax,
                            diag,
                            tr,
                        );
                    }
                    continue;
                }
                if let Some((slot, name_node, base)) = Self::component_slot_placeholder(&se, &r, tr)
                {
                    let name = &slot.name;
                    let message = if slot.is_default {
                        format!("Supply ordinary children to fill default collection slot '{name}'")
                    } else if is_component_root {
                        format!("Assign to the inherited slot '{name}' with '{name} << ...'")
                    } else {
                        format!("Assign to slot '{name}' of '{}' with '{name} << ...'", base.id)
                    };
                    diag.push_error(message, &name_node);
                    continue;
                }
                let parent_type = r.borrow().base_type.clone();
                r.borrow_mut().children.push(Element::from_sub_element_node(
                    se.into(),
                    parent_type,
                    component_child_insertion_points,
                    declared_slots,
                    is_legacy_syntax,
                    diag,
                    tr,
                ));
            } else if se.kind() == SyntaxKind::RepeatedElement {
                if slot_collections::create_expansion(
                    se.clone().into(),
                    &r,
                    component_child_insertion_points,
                    declared_slots,
                    is_legacy_syntax,
                    diag,
                    tr,
                ) {
                    continue;
                }
                let mut sub_child_insertion_points = BTreeMap::new();
                let rep = Element::from_repeated_node(
                    se.into(),
                    &r,
                    &mut sub_child_insertion_points,
                    declared_slots,
                    is_legacy_syntax,
                    diag,
                    tr,
                );
                Self::reject_slot_placeholders(
                    diag,
                    declared_slots,
                    sub_child_insertion_points,
                    "a repeated element",
                );
                r.borrow_mut().children.push(rep);
            } else if se.kind() == SyntaxKind::ConditionalElement {
                let mut sub_child_insertion_points = BTreeMap::new();
                let rep = Element::from_conditional_node(
                    se.into(),
                    r.borrow().base_type.clone(),
                    &mut sub_child_insertion_points,
                    declared_slots,
                    is_legacy_syntax,
                    diag,
                    tr,
                );
                Self::reject_slot_placeholders(
                    diag,
                    declared_slots,
                    sub_child_insertion_points,
                    "a conditional element",
                );
                r.borrow_mut().children.push(rep);
            } else if se.kind() == SyntaxKind::MatchElement {
                let mut sub_child_insertion_points = BTreeMap::new();
                let match_element = Element::from_match_node(
                    se.into(),
                    r.borrow().base_type.clone(),
                    &mut sub_child_insertion_points,
                    declared_slots,
                    is_legacy_syntax,
                    diag,
                    tr,
                );
                Self::reject_slot_placeholders(
                    diag,
                    declared_slots,
                    sub_child_insertion_points,
                    "a match element",
                );
                let mut r = r.borrow_mut();
                r.children.extend(match_element.elements());
                r.match_elements.push(match_element);
            } else if se.kind() == SyntaxKind::ChildrenPlaceholder {
                Self::add_children_placeholder(se, &r, component_child_insertion_points, diag);
            } else if se.kind() == SyntaxKind::SlotAssignment {
                Self::add_slot_assignment(
                    se,
                    &r,
                    &mut assigned_slots,
                    component_child_insertion_points,
                    declared_slots,
                    is_legacy_syntax,
                    is_component_root,
                    diag,
                    tr,
                );
            }
        }

        Self::apply_states_and_transitions(&node, &r, is_legacy_syntax, diag, tr);
        Self::check_list_view_children(&node, &r, diag);
        interfaces::apply_child_implement_statements(&r, &child_implements, diag);
        r.borrow_mut().implement_statements =
            implemented_interfaces.into_iter().chain(child_implements).collect();

        r
    }

    fn check_list_view_children(
        node: &syntax_nodes::Element,
        r: &ElementRc,
        diag: &mut BuildDiagnostics,
    ) {
        if r.borrow().base_type.to_smolstr() == "ListView" {
            let mut seen_for = false;
            for se in node.children() {
                if se.kind() == SyntaxKind::RepeatedElement && !seen_for {
                    seen_for = true;
                } else if matches!(
                    se.kind(),
                    SyntaxKind::SubElement
                        | SyntaxKind::ConditionalElement
                        | SyntaxKind::RepeatedElement
                        | SyntaxKind::ChildrenPlaceholder
                ) {
                    diag.push_error("A ListView can just have a single 'for' as children. Anything else is not supported".into(), &se)
                }
            }
        }
    }

    fn element_without_children(
        node: &syntax_nodes::Element,
        id: SmolStr,
        parent_type: ElementType,
        is_legacy_syntax: bool,
        diag: &mut BuildDiagnostics,
        tr: &TypeRegister,
        slot_type: Option<ElementType>,
    ) -> Option<(ElementRc, Vec<ImplementedInterface>, Vec<ImplementedInterface>)> {
        let base_type = Self::resolve_base_type(node, parent_type, slot_type, diag, tr)?;
        // This isn't truly qualified yet, the enclosing component is added at the end of Component::from_node
        let qualified_id = (!id.is_empty()).then(|| id.clone());
        if let ElementType::Component(c) | ElementType::Interface(Some(c)) = &base_type {
            c.used.set(true);
        }
        let type_name = base_type
            .type_name()
            .filter(|_| base_type != tr.empty_type())
            .unwrap_or_default()
            .to_string();
        let mut r = Element {
            id,
            base_type,
            debug: vec![ElementDebugInfo {
                qualified_id,
                type_name,
                node: node.clone(),
                layout: None,
                element_boundary: false,
            }],
            is_legacy_syntax,
            ..Default::default()
        };

        let (property_bindings, two_way_bindings) =
            Self::declare_properties(&mut r, node, diag, tr);

        let (implemented_interfaces, child_implements) =
            if matches!(r.base_type, ElementType::Global | ElementType::Interface(_)) {
                // Already rejected in `resolve_base_type`, with a more specific diagnostic.
                (Vec::new(), Vec::new())
            } else if r.id == "root" {
                interfaces::get_implemented_interfaces(node, tr, diag)
            } else {
                interfaces::disallow_implement_in_non_root(node, tr, diag);
                (Vec::new(), Vec::new())
            };

        for (prop_name, csn, source) in property_bindings {
            match r.bindings.0.entry(prop_name.clone()) {
                Entry::Vacant(e) => {
                    e.insert(BindingExpression::new_uncompiled(csn.into()).into());
                }
                Entry::Occupied(_) => {
                    diag.push_error("Duplicated property binding".into(), &source);
                }
            }
        }

        for (prop_name, csn, source) in two_way_bindings {
            if r.bindings
                .0
                .insert(prop_name, BindingExpression::new_uncompiled(csn.into()).into())
                .is_some()
            {
                diag.push_error("Duplicated property binding".into(), &source);
            }
        }

        r.parse_bindings(
            node.Binding().filter_map(|b| {
                Some((b.child_token(SyntaxKind::Identifier)?, b.BindingExpression().into()))
            }),
            is_legacy_syntax,
            diag,
        );
        r.parse_bindings(
            node.TwoWayBinding()
                .filter_map(|b| Some((b.child_token(SyntaxKind::Identifier)?, b.into()))),
            is_legacy_syntax,
            diag,
        );

        apply_default_type_properties(&mut r);

        Self::declare_callbacks(&mut r, node, diag, tr);
        Self::declare_functions(&mut r, node, diag, tr);
        Self::add_callback_handlers(&mut r, node, diag);
        Self::add_property_animations(&mut r, node, diag, tr);
        Self::add_change_callbacks(&mut r, node, diag);

        Some((r.make_rc(), implemented_interfaces, child_implements))
    }

    fn resolve_base_type(
        node: &syntax_nodes::Element,
        parent_type: ElementType,
        slot_type: Option<ElementType>,
        diag: &mut BuildDiagnostics,
        tr: &TypeRegister,
    ) -> Option<ElementType> {
        let is_component_root = is_component_root(node);
        let is_interface_declaration =
            is_component_root && matches!(parent_type, ElementType::Interface(_));
        Some(if let Some(slot_type) = slot_type {
            slot_type
        } else if is_interface_declaration {
            disallow_non_member_content(node, &parent_type, diag);
            match node.QualifiedName() {
                None => ElementType::Interface(None),
                Some(base_node) => {
                    let base = QualifiedTypeName::from_node(base_node.clone());
                    match parent_type.lookup_type_for_child_element(&base.to_smolstr(), tr) {
                        Ok(ElementType::Component(c)) if c.is_interface() => {
                            ElementType::Interface(Some(c))
                        }
                        Ok(_) => {
                            diag.push_error(
                                "An interface can only inherit another interface".into(),
                                &base_node,
                            );
                            ElementType::Interface(None)
                        }
                        Err(err) => {
                            diag.push_error(err, &base_node);
                            ElementType::Interface(None)
                        }
                    }
                }
            }
        } else if let Some(base_node) = node.QualifiedName() {
            let base = QualifiedTypeName::from_node(base_node.clone());
            let base_string = base.to_smolstr();
            match parent_type.lookup_type_for_child_element(&base_string, tr) {
                Ok(ElementType::Component(c)) if c.is_global() => {
                    diag.push_error(
                        "Cannot create an instance of a global component".into(),
                        &base_node,
                    );
                    ElementType::Error
                }
                Ok(ElementType::Component(c)) if c.is_interface() => {
                    if is_component_root {
                        diag.push_error(
                            "Components cannot inherit from interfaces".into(),
                            &base_node,
                        );
                    } else if implement_is_allowed(node) {
                        diag.push_error(
                            format!(
                                "Cannot create an instance of an interface; write 'implement {} <=> self;' to implement it",
                                c.id
                            ),
                            &base_node,
                        );
                    } else {
                        debug_assert!(
                            diag.has_errors(),
                            "`disallow_non_member_content` should have caught the other cases"
                        );
                    }
                    ElementType::Error
                }
                Ok(ty) => {
                    // Window children, including through a component that
                    // inherits Window, error in warn_about_child_windows.
                    #[cfg(feature = "slint-sc")]
                    if let ElementType::Builtin(b) = &ty
                        && !b.slint_sc
                    {
                        diag.slint_sc_error(
                            &format!("The builtin element '{}' is", b.name),
                            &base_node,
                        );
                    }
                    if let ElementType::Builtin(b) = &ty {
                        let builtin = || Some((b.since?, format!("The element '{}'", b.name)));
                        diag.check_since(builtin, &base_node);
                    }
                    ty
                }
                Err(err) => {
                    diag.push_error(err, &base_node);
                    ElementType::Error
                }
            }
        } else if parent_type == ElementType::Global {
            disallow_non_member_content(node, &parent_type, diag);
            parent_type
        } else if parent_type != ElementType::Error {
            // This should normally never happen because the parser does not allow for this
            assert!(diag.has_errors());
            return None;
        } else {
            tr.empty_type()
        })
    }

    fn from_sub_element_node(
        node: syntax_nodes::SubElement,
        parent_type: ElementType,
        component_child_insertion_points: &mut BTreeMap<String, ChildrenInsertionPoint>,
        declared_slots: &mut Vec<DeclaredSlot>,
        is_in_legacy_component: bool,
        diag: &mut BuildDiagnostics,
        tr: &TypeRegister,
    ) -> ElementRc {
        let mut id = parser::identifier_text(&node).unwrap_or_default();
        if matches!(id.as_ref(), "parent" | "self" | "root") {
            diag.push_error(
                format!("'{id}' is a reserved id"),
                &node.child_token(SyntaxKind::Identifier).unwrap(),
            );
            id = SmolStr::default();
        }
        Element::from_node(
            node.Element(),
            id,
            parent_type,
            component_child_insertion_points,
            declared_slots,
            is_in_legacy_component,
            diag,
            tr,
        )
    }

    fn mark_placeholder_rejected(declared_slots: &mut [DeclaredSlot], name: &str) {
        if let Some(slot) = declared_slots
            .iter_mut()
            .find(|slot| slot.name == name || slot.insertion_name() == name)
        {
            slot.has_rejected_placeholder = true;
        }
    }

    pub(crate) fn declares_ensure_row_visible(listview: &Element) -> bool {
        let lookup =
            listview.lookup_property("ensure-row-visible", PropertyLookupMode::InternalName);
        let Type::Function(function) = lookup.property_type else { return false };
        function.return_type == Type::Void
            && function.args
                == [
                    Type::Int32,
                    Type::Enumeration(typeregister::BUILTIN.enums.ScrollBehavior.clone()),
                ]
    }

    fn from_repeated_node(
        node: syntax_nodes::RepeatedElement,
        parent: &ElementRc,
        component_child_insertion_points: &mut BTreeMap<String, ChildrenInsertionPoint>,
        declared_slots: &mut Vec<DeclaredSlot>,
        is_in_legacy_component: bool,
        diag: &mut BuildDiagnostics,
        tr: &TypeRegister,
    ) -> ElementRc {
        #[cfg(feature = "slint-sc")]
        diag.slint_sc_error("Repeated elements (for-in) are", &node);
        let e = Element::from_sub_element_node(
            node.SubElement(),
            parent.borrow().base_type.clone(),
            component_child_insertion_points,
            declared_slots,
            is_in_legacy_component,
            diag,
            tr,
        );
        let parent_is_listview = {
            let parent = parent.borrow();
            parent.base_type.to_string() == "ListView"
                // Custom "ListView" is OK, but it must have these properties
                && [
                    "content-y",
                    "content-height",
                    "content-width",
                    "visible-height",
                    "visible-width",
                ]
                .iter()
                .all(|p| parent.lookup_property(p, PropertyLookupMode::InternalName).property_type == Type::LogicalLength)
        };
        let is_listview = if parent_is_listview
            && let Some(geometry_props) = e.borrow().geometry_props.as_ref()
        {
            let parent_elem = parent.borrow();
            // Check if content-width and content-height are explicitly set by the user,
            // either under their own name or through the deprecated viewport-* aliases.
            let (content_width_is_explicitly_set, content_height_is_explicitly_set) = {
                let has_binding = |name| parent_elem.binding(name).is_some_and(|b| b.has_binding());
                (
                    has_binding("content-width") || has_binding("viewport-width"),
                    has_binding("content-height") || has_binding("viewport-height"),
                )
            };
            let declares_ensure_row_visible = Self::declares_ensure_row_visible(&parent_elem);
            drop(parent_elem); // Drop the borrow before creating NamedReference

            let lvi = ListViewInfo {
                content_y: NamedReference::new(parent, SmolStr::new_static("content-y")),
                content_height: (!content_height_is_explicitly_set)
                    .then(|| NamedReference::new(parent, SmolStr::new_static("content-height"))),
                content_width: (!content_width_is_explicitly_set)
                    .then(|| NamedReference::new(parent, SmolStr::new_static("content-width"))),
                listview_height: NamedReference::new(parent, SmolStr::new_static("visible-height")),
                listview_width: NamedReference::new(parent, SmolStr::new_static("visible-width")),
                ensure_row_visible: declares_ensure_row_visible.then(|| {
                    NamedReference::new(parent, SmolStr::new_static("ensure-row-visible"))
                }),
                row_height: geometry_props.height.clone(),
            };
            // these properties are set by the ListView layouting code
            if let Some(content_height) = &lvi.content_height {
                content_height.mark_as_set();
            }
            if let Some(content_width) = &lvi.content_width {
                content_width.mark_as_set();
            }
            geometry_props.y.mark_as_set();
            Some(lvi)
        } else {
            None
        };
        let rei = RepeatedElementInfo {
            model: Expression::Uncompiled(node.Expression().into()),
            model_location: Some(node.Expression().to_source_location()),
            model_data_id: node
                .DeclaredIdentifier()
                .and_then(|n| parser::identifier_text(&n))
                .unwrap_or_default(),
            index_id: node
                .RepeatedIndex()
                .and_then(|r| parser::identifier_text(&r))
                .unwrap_or_default(),
            is_conditional_element: false,
            is_listview,
        };
        e.borrow_mut().repeated = Some(rei);
        e
    }

    fn from_conditional_node(
        node: syntax_nodes::ConditionalElement,
        parent_type: ElementType,
        component_child_insertion_points: &mut BTreeMap<String, ChildrenInsertionPoint>,
        declared_slots: &mut Vec<DeclaredSlot>,
        is_in_legacy_component: bool,
        diag: &mut BuildDiagnostics,
        tr: &TypeRegister,
    ) -> ElementRc {
        #[cfg(feature = "slint-sc")]
        diag.slint_sc_error("Conditional elements (if) are", &node);
        let rei = RepeatedElementInfo {
            model: Expression::Uncompiled(node.Expression().into()),
            model_location: Some(node.Expression().to_source_location()),
            model_data_id: SmolStr::default(),
            index_id: SmolStr::default(),
            is_conditional_element: true,
            is_listview: None,
        };
        let e = Element::from_sub_element_node(
            node.SubElement(),
            parent_type,
            component_child_insertion_points,
            declared_slots,
            is_in_legacy_component,
            diag,
            tr,
        );
        e.borrow_mut().repeated = Some(rei);
        e
    }

    fn from_match_node(
        node: syntax_nodes::MatchElement,
        parent_type: ElementType,
        component_child_insertion_points: &mut BTreeMap<String, ChildrenInsertionPoint>,
        declared_slots: &mut Vec<DeclaredSlot>,
        is_in_legacy_component: bool,
        diag: &mut BuildDiagnostics,
        tr: &TypeRegister,
    ) -> MatchElementInfo {
        reject_experimental_feature(diag, tr, ExperimentalFeature::Match, "match", &node);
        if node.MatchCase().next().is_none() && node.WildcardMatchCase().is_none() {
            diag.push_error("Expected at least one case".into(), &node);
        }
        if let Some(wildcard) = node.WildcardMatchCase()
            && node.MatchCase().next().is_none()
        {
            diag.push_warning(
                "Unnecessary match statement always matches the '*' case".into(),
                &wildcard,
            );
        }
        let mut element_of = |sub_element| {
            Element::from_sub_element_node(
                sub_element,
                parent_type.clone(),
                component_child_insertion_points,
                declared_slots,
                is_in_legacy_component,
                diag,
                tr,
            )
        };
        // A case without a sub element is an empty case that shows nothing
        let cases = node
            .MatchCase()
            .map(|case| {
                let node = case.Expression();
                MatchCaseInfo {
                    value: Expression::Uncompiled(node.clone().into()),
                    node,
                    element: case.SubElement().map(&mut element_of),
                }
            })
            .collect();
        let wildcard = match node.WildcardMatchCase() {
            None => WildcardMatchCaseInfo::None,
            Some(w) => match w.SubElement().map(&mut element_of) {
                None => WildcardMatchCaseInfo::Empty,
                Some(element) => WildcardMatchCaseInfo::Element(element),
            },
        };
        MatchElementInfo {
            subject: Expression::Uncompiled(node.Expression().into()),
            node,
            cases,
            wildcard,
        }
    }

    /// Whether the member is declared in the source, on this element or on the
    /// root element of a component it inherits from, rather than coming from a
    /// builtin element. Follows the same chain as [`Self::lookup_property`].
    #[cfg(feature = "slint-sc")]
    pub fn is_user_declared_member(&self, name: &str) -> bool {
        match self.declaration(name) {
            Some((_, declaration)) => declaration.node.is_some(),
            None => match &self.base_type {
                ElementType::Component(c) => c.root_element.borrow().is_user_declared_member(name),
                _ => false,
            },
        }
    }

    /// Resolve `name` in the given [`PropertyLookupMode`], following aliases; `Type::Invalid` if absent.
    /// For a shadowing member the result's `internal_name` carries its storage key.
    pub fn lookup_property<'a>(
        &self,
        name: &'a str,
        mode: PropertyLookupMode,
    ) -> PropertyLookupResult<'a> {
        let declaration = match mode {
            PropertyLookupMode::InternalName => self.property_declarations.get_key_value(name),
            PropertyLookupMode::ComponentLocal | PropertyLookupMode::FromOutside => {
                self.declaration(name)
            }
        };
        if let Some((internal_name, decl)) = declaration {
            if mode == PropertyLookupMode::FromOutside && decl.is_private_shadow() {
                return from_base(
                    self.base_type.lookup_property(name, PropertyLookupMode::FromOutside),
                );
            }
            let mut r = self.lookup_result_for_declaration(name.into(), decl);
            if internal_name != name {
                r.internal_name = Some(internal_name.clone());
            }
            return r;
        }
        // A base component's private members are invisible from here.
        let base_mode = match mode {
            PropertyLookupMode::InternalName => PropertyLookupMode::InternalName,
            _ => PropertyLookupMode::FromOutside,
        };
        from_base(self.base_type.lookup_property(name, base_mode))
    }

    /// The declaration for a member written as `name` in `.slint` source, with its internal key.
    /// A mangled key is private: it is reachable only through `shadowing_members`, never as a source
    /// name.
    pub fn declaration(&self, name: &str) -> Option<(&SmolStr, &PropertyDeclaration)> {
        if let Some(internal_name) = self.shadowing_members.get(name) {
            return self.property_declarations.get_key_value(internal_name);
        }
        self.property_declarations
            .get_key_value(name)
            .filter(|(_, d)| d.shadowed_name.is_none() && !d.synthesized)
    }

    /// Source names of shadowing declarations that are visible from outside the component, so they
    /// hide the inherited member of the same name. A private shadow is excluded: it stays transparent
    /// from outside, leaving the inherited member reachable there.
    pub fn visible_shadowing_members(&self) -> impl Iterator<Item = &SmolStr> {
        self.shadowing_members.iter().filter_map(|(source, internal)| {
            self.property_declarations
                .get(internal)
                .filter(|d| !d.is_private_shadow())
                .map(|_| source)
        })
    }

    /// How a declaration of `name` relates to a member of the same name already reachable here.
    /// See [`MemberDeclaration`].
    fn member_declaration(&self, name: &SmolStr) -> MemberDeclaration {
        // A prior shadow's mangled key is private, so this declaration may take the source name and
        // get a fresh key of its own.
        if self.property_declarations.get(name.as_str()).is_some_and(|d| d.shadowed_name.is_some())
        {
            return MemberDeclaration::Shadow {
                internal_name: self.unique_member_name(name),
                warning: None,
            };
        }
        let existing = self.lookup_property(name, PropertyLookupMode::ComponentLocal);
        if !existing.is_valid() {
            return MemberDeclaration::New;
        }
        if existing.is_local_to_component {
            return MemberDeclaration::Conflict {
                existing_type: existing.property_type,
                declared_in: None,
            };
        }
        let declared_in = self.declaring_base_component(name);
        // A private member of a base component isn't visible here, so shadowing it can't
        // surprise anyone. Anything else has to be opted into by the base declaration.
        let private =
            declared_in.is_some() && existing.property_visibility == PropertyVisibility::Private;
        let shadowable = existing.is_shadowable
            || existing.since.is_some_and(|since| {
                let edition = SlintEdition::effective(self.edition());
                (since >= SlintEdition::V1_17 && edition < SlintEdition::V1_20) || edition < since
            });
        if !private && !shadowable {
            return MemberDeclaration::Conflict {
                existing_type: existing.property_type,
                declared_in,
            };
        }
        let origin = if declared_in.is_some() { "inherited" } else { "builtin" };
        MemberDeclaration::Shadow {
            internal_name: self.unique_member_name(name),
            warning: (!private).then(|| {
                let kind = member_kind(&existing.property_type);
                format!("'{name}' shadows the {origin} {kind} of the same name")
            }),
        }
    }

    /// A name derived from `base` that no member reachable from this element uses.
    pub fn unique_member_name(&self, base: &str) -> SmolStr {
        (1..)
            .map(|counter| format_smolstr!("{base}-{counter}"))
            .find(|n| !self.lookup_property(n, PropertyLookupMode::InternalName).is_valid())
            .unwrap()
    }

    /// The base component whose root element declares `name`, if any. `None` when the member comes
    /// from a builtin element or doesn't exist.
    pub(crate) fn declaring_base_component(&self, name: &str) -> Option<Rc<Component>> {
        let mut base = self.base_type.clone();
        loop {
            let (ElementType::Component(c) | ElementType::Interface(Some(c))) = base else {
                return None;
            };
            let declares = {
                let root = c.root_element.borrow();
                root.shadowing_members.contains_key(name)
                    || root.property_declarations.contains_key(name)
            };
            if declares {
                return Some(c);
            }
            base = c.root_element.borrow().base_type.clone();
        }
    }

    /// [`crate::lookup::did_you_mean`] among the properties that a binding can set.
    fn did_you_mean_property(&self, name: &str) -> Option<SmolStr> {
        let declared = self.property_declarations.iter().map(|(k, d)| d.declared_name(k).clone());
        let inherited = self.base_type.property_list().into_iter().map(|(name, _)| name);
        let reserved =
            crate::typeregister::reserved_properties().map(|(name, ..)| SmolStr::new_static(name));
        let candidates = declared.chain(inherited).chain(reserved).filter(|candidate| {
            self.lookup_property(candidate, PropertyLookupMode::ComponentLocal)
                .property_type
                .is_property_type()
        });
        crate::lookup::did_you_mean(name, candidates)
    }

    fn lookup_result_for_declaration<'a>(
        &self,
        resolved_name: std::borrow::Cow<'a, str>,
        p: &PropertyDeclaration,
    ) -> PropertyLookupResult<'a> {
        PropertyLookupResult {
            resolved_name,
            property_type: p.property_type.clone(),
            property_visibility: p.visibility,
            declared_pure: p.pure,
            is_local_to_component: true,
            is_in_direct_base: false,
            is_shadowable: p.shadowable,
            builtin_function: None,
            is_slint_sc: true,
            since: None,
            deprecated: p.deprecated.clone(),
            internal_name: None,
        }
    }

    fn parse_bindings(
        &mut self,
        bindings: impl Iterator<Item = (crate::parser::SyntaxToken, SyntaxNode)>,
        is_in_legacy_component: bool,
        diag: &mut BuildDiagnostics,
    ) {
        for (name_token, b) in bindings {
            let unresolved_name = crate::parser::normalize_identifier(name_token.text());
            let lookup_result =
                self.lookup_property(&unresolved_name, PropertyLookupMode::ComponentLocal);
            #[cfg(feature = "slint-sc")]
            if b.kind() == SyntaxKind::TwoWayBinding {
                diag.slint_sc_error("Two-way bindings are", &b);
            } else {
                lookup_result.check_slint_sc(&unresolved_name, &name_token, diag);
            }
            if !lookup_result.property_type.is_property_type() {
                match lookup_result.property_type {
                        Type::Invalid => {
                            if self.base_type != ElementType::Error {
                                let help = match css_property_suggestion(&unresolved_name, &self.base_type) {
                                    Some(replacement) => Some(Help::new(
                                        format!("Use {replacement} instead of {unresolved_name}"),
                                        [Suggestion::replace(&name_token, replacement)],
                                    )),
                                    None => self
                                        .builtin_type()
                                        .filter(|b| b.name == "ShaderEffect")
                                        .and_then(|_| bound_element(&b))
                                        .map(|id| Help::new(
                                            format!("To pass the element '{id}' to the shader, declare an 'image' property bound to '@element-image({id})'"),
                                            [Suggestion {
                                                span: {
                                                    let (start, end) = (name_token.span(), b.span());
                                                    crate::diagnostics::Span::new(start.offset, end.offset + end.length - start.offset)
                                                },
                                                replacement: format!("in property <image> {unresolved_name}: @element-image({id});"),
                                            }],
                                        ))
                                        .or_else(|| crate::lookup::did_you_mean_help(
                                            &name_token,
                                            self.did_you_mean_property(&unresolved_name),
                                        )),
                                };
                                let msg = if self.base_type.to_smolstr() == "Empty" {
                                    format!("Unknown property {unresolved_name}")
                                } else {
                                    format!("Unknown property {unresolved_name} in {}", self.base_type)
                                };
                                diag.push_error_with_help(msg, &name_token, help);
                            }
                        }
                        Type::Callback { .. } => {
                            diag.push_error(format!("'{unresolved_name}' is a callback. Use `=>` to connect"),
                            &name_token)
                        }
                        _ => diag.push_error(format!(
                            "Cannot assign to {} in {} because it does not have a valid property type",
                            unresolved_name, self.base_type,
                        ),
                        &name_token),
                    }
            } else if !lookup_result.is_local_to_component
                && (lookup_result.property_visibility == PropertyVisibility::Private
                    || lookup_result.property_visibility == PropertyVisibility::Output)
            {
                if is_in_legacy_component
                    && lookup_result.property_visibility == PropertyVisibility::Output
                {
                    diag.push_warning(
                        format!(
                            "Assigning to '{}' property '{unresolved_name}' is deprecated",
                            PropertyVisibility::Output
                        ),
                        &name_token,
                    );
                } else {
                    diag.push_error(
                        format!(
                            "Cannot assign to '{}' property '{}'",
                            lookup_result.property_visibility, unresolved_name
                        ),
                        &name_token,
                    );
                }
            }

            if *lookup_result.resolved_name != *unresolved_name {
                diag.push_property_deprecation_warning(
                    &unresolved_name,
                    &lookup_result.resolved_name,
                    &name_token,
                );
            } else if let Some(message) =
                lookup_result.deprecated.as_ref().filter(|_| !lookup_result.is_local_to_component)
            {
                diag.push_member_deprecation_warning(
                    member_kind(&lookup_result.property_type),
                    &unresolved_name,
                    message,
                    &name_token,
                );
            }
            lookup_result.check_since(&unresolved_name, &name_token, diag);

            match self.bindings.0.entry(lookup_result.internal_or_resolved_name()) {
                Entry::Occupied(_) => {
                    diag.push_error("Duplicated property binding".into(), &name_token);
                }
                Entry::Vacant(entry) => {
                    entry.insert(BindingExpression::new_uncompiled(b).into());
                }
            };
        }
    }

    /// Return the node declaring `name` in this element or one of its bases, if there is one.
    pub fn property_declaration_node(&self, name: &str) -> Option<SyntaxNode> {
        self.property_declarations
            .get(name)
            .and_then(|declaration| declaration.node.clone())
            .or_else(|| self.base_type.property_declaration_node(name))
    }

    /// Return the alias node of a `callback foo <=> ...;` declaration, if `name` is one.
    ///
    /// This lives on the callback declaration itself, which is where the alias of a
    /// global callback that also has a handler ends up (the handler takes the binding
    /// expression slot).
    pub fn callback_alias_declaration_node(
        &self,
        name: &str,
    ) -> Option<syntax_nodes::TwoWayBinding> {
        self.property_declarations
            .get(name)
            .and_then(|d| d.node.clone())
            .and_then(syntax_nodes::CallbackDeclaration::new)
            .and_then(|cb| cb.TwoWayBinding())
    }

    /// Return the two-way-binding syntax node of a `<=>` alias for the given property, if any.
    ///
    /// Usually the alias is the binding's own (uncompiled) expression. But a global
    /// callback may both alias another global's callback (`callback foo <=> Other.foo;`)
    /// and provide a handler (`foo => { ... }`): the handler then occupies the binding
    /// expression slot, so the alias node lives on the callback declaration instead.
    pub fn two_way_binding_node(&self, name: &str) -> Option<syntax_nodes::TwoWayBinding> {
        if let Some(binding) = self.bindings.0.get(name)
            && let Ok(b) = binding.try_borrow()
            && let Expression::Uncompiled(node) = b.value_expression()
            && let Some(twb) = syntax_nodes::TwoWayBinding::new(node.clone())
        {
            return Some(twb);
        }
        self.callback_alias_declaration_node(name)
    }

    pub fn builtin_type(&self) -> Option<Arc<BuiltinElement>> {
        let mut base_type = self.base_type.clone();
        loop {
            match &base_type {
                ElementType::Component(component) => {
                    base_type = component.root_element.clone().borrow().base_type.clone();
                }
                ElementType::Builtin(builtin) => break Some(builtin.clone()),
                _ => break None,
            }
        }
    }

    /// The property holding the layout info for that orientation. For the
    /// horizontal info of a column flex whose height is settled by the source
    /// (see [`Self::height_is_literal`]), that is `layout_info_h_at_own_height`;
    /// never on the root of a component with instances, which decide for themselves.
    pub(crate) fn effective_layout_info_prop(
        &self,
        orientation: Orientation,
    ) -> Option<&NamedReference> {
        let prop = self.layout_info_prop.as_ref()?;
        match orientation {
            Orientation::Horizontal => Some(
                self.layout_info_h_at_own_height
                    .as_ref()
                    .filter(|_| self.height_is_literal)
                    .unwrap_or(&prop.0),
            ),
            Orientation::Vertical => Some(&prop.1),
        }
    }

    /// Whether this element is a *builtin* whose vertical layout info
    /// depends on its width. Returns `false` for user components not based
    /// on such a builtin — even ones whose own bindings derive height from width (e.g.
    /// `component Foo { height: self.width; }`); those don't carry the
    /// information needed to detect the dependency here. The synthesis
    /// pass catches user components by other means (descendant
    /// height-for-width + `layoutinfo-v-with-constraint` propagation).
    pub fn is_builtin_height_for_width(&self) -> bool {
        let Some(builtin) = self.builtin_type() else { return false };
        match builtin.name.as_str() {
            // Conservatively treat any wrap binding (including a literal
            // `no-wrap`) as height-for-width.
            "Text" | "TextInput" => self.is_binding_set("wrap", false),
            // An Image is height-for-width only while its height comes from its
            // width; with an explicit height it is fixed, so it is not.
            "Image" => !self.is_binding_set("height", true),
            // Markdown text always wraps to fill the given width.
            "StyledText" => true,
            _ => false,
        }
    }

    /// Returns the `layoutinfo-v-with-constraint` NamedReference reachable
    /// from `self`, looking through the base-type chain. The NR points to
    /// the element actually carrying the binding.
    pub fn inherited_layout_info_v_with_constraint(&self) -> Option<NamedReference> {
        if let Some(nr) = &self.layout_info_v_with_constraint {
            return Some(nr.clone());
        }
        let mut base = self.base_type.clone();
        while let ElementType::Component(base_comp) = base {
            let root = base_comp.root_element.borrow();
            if let Some(nr) = &root.layout_info_v_with_constraint {
                return Some(nr.clone());
            }
            base = root.base_type.clone();
        }
        None
    }

    /// Whether [`Self::inherited_layout_info_v_with_constraint`] would return
    /// `Some`, without cloning the `NamedReference`.
    pub fn has_inherited_layout_info_v_with_constraint(&self) -> bool {
        if self.layout_info_v_with_constraint.is_some() {
            return true;
        }
        let mut base = self.base_type.clone();
        while let ElementType::Component(base_comp) = base {
            let root = base_comp.root_element.borrow();
            if root.layout_info_v_with_constraint.is_some() {
                return true;
            }
            base = root.base_type.clone();
        }
        false
    }

    /// Whether this element's `layoutinfo-{orientation}` already incorporates its
    /// own explicit min/max/preferred/stretch constraints. True for elements with
    /// a `layoutinfo-*` property (layouts, sub-components) or an inherited
    /// `layoutinfo-v-with-constraint` function (a component forwarding a
    /// height-for-width layout).
    ///
    /// A parent layout must then NOT re-apply the cell's explicit constraints on
    /// top of the measured info — they are already included, and re-reading them
    /// unconstrained can reintroduce a height-for-width binding loop. Only native
    /// items (no `layoutinfo-*`) need their constraints applied separately.
    pub fn layout_info_includes_own_constraints(&self, orientation: Orientation) -> bool {
        self.effective_layout_info_prop(orientation).is_some()
            || (orientation == Orientation::Vertical
                && self.has_inherited_layout_info_v_with_constraint())
    }

    /// Returns the element's name as specified in the markup, not normalized.
    pub fn original_name(&self) -> SmolStr {
        self.debug
            .first()
            .and_then(|n| n.node.child_token(parser::SyntaxKind::Identifier))
            .map(|n| n.to_smolstr())
            .unwrap_or_else(|| self.id.clone())
    }

    /// Whether the children of this element are dynamically sorted by their z value
    pub fn has_dynamic_z_order(&self) -> bool {
        self.children.iter().any(|c| c.borrow().z_order.is_some())
    }

    /// Return true if the binding is set, either on this element or in a base
    ///
    /// If `need_explicit` is true, then only consider binding set in the code, not the ones set
    /// by the compiler later.
    ///
    /// Synthetic debug hooks (materialized for unbound properties) are never considered set
    /// (`has_binding` treats them as "no expression").
    ///
    /// A caller that supplies a default almost always wants
    /// [`Self::is_binding_set_outside_states`]: a state leaves a binding behind whose value while
    /// no state applies is the type default.
    pub fn is_binding_set(self: &Element, property_name: &str, need_explicit: bool) -> bool {
        self.any_in_inheritance_chain(|element| {
            element.bindings.0.get(property_name).is_some_and(|binding| {
                let binding = binding.borrow();
                binding.has_binding() && (!need_explicit || binding.priority > 0)
            })
        })
    }

    /// The layout info property of the base component's root that an instance
    /// reads. For the horizontal one, that is `layoutinfo-h-at-own-height` when
    /// `height_settled`, the instance's [`Self::height_is_literal`], which the
    /// root itself cannot know.
    pub(crate) fn base_layout_info_prop(
        &self,
        orientation: Orientation,
        height_settled: bool,
    ) -> Option<NamedReference> {
        let ElementType::Component(base) = &self.base_type else { return None };
        let root = base.root_element.borrow();
        root.layout_info_h_at_own_height
            .clone()
            .filter(|_| orientation == Orientation::Horizontal && height_settled)
            .or_else(|| root.effective_layout_info_prop(orientation).cloned())
    }

    /// Compute [`Self::height_is_literal`] for `elem`: whether its effective
    /// `height` binding is a length literal that is not a percentage.
    ///
    /// The effective binding is the one [`crate::layout::find_binding`] finds,
    /// the same walk that sets `LayoutConstraints::fixed_height`, so the two
    /// cannot disagree about which binding a height has. Why only a literal
    /// counts is in `docs/development/layout-system.md`, under "Width down,
    /// height up".
    pub(crate) fn compute_height_is_literal(elem: &ElementRc) -> bool {
        // The root of a component that is used elsewhere cannot answer for
        // itself: every instance may override the height, and each is asked
        // separately (see [`Element::base_layout_info_prop`]).
        let overridable_root = elem.borrow().enclosing_component.upgrade().is_some_and(|c| {
            Rc::ptr_eq(&c.root_element, elem)
                && c.used.get()
                && c.parent_element.borrow().upgrade().is_none()
        });
        if overridable_root {
            return false;
        }
        crate::layout::find_binding(elem, "height", |b, _, _| {
            matches!(b.value_expression(), Expression::NumberLiteral(_, unit) if *unit != Unit::Percent)
        })
        .unwrap_or(false)
    }

    /// Returns true if the property is set by a binding or an assignment expression
    ///
    /// Synthetic debug hooks (materialized for unbound properties) are not considered set.
    pub fn is_property_set(self: &Element, property_name: &str) -> bool {
        self.any_in_inheritance_chain(|element| {
            element
                .bindings
                .0
                .get(property_name)
                .is_some_and(|binding| !binding.borrow().expression.is_synthetic_debug_hook())
                || element
                    .property_analysis
                    .borrow()
                    .get(property_name)
                    .is_some_and(|analysis| analysis.is_set || analysis.is_linked)
        })
    }

    pub(crate) fn is_property_target_of_two_way_binding(&self, property_name: &str) -> bool {
        self.any_in_inheritance_chain(|element| {
            element
                .property_analysis
                .borrow()
                .get(property_name)
                .is_some_and(|analysis| analysis.is_linked)
        })
    }

    /// Whether `predicate` holds for this element or the root element of a component it derives from
    pub fn any_in_inheritance_chain(&self, predicate: impl Fn(&Element) -> bool + Copy) -> bool {
        predicate(self)
            || matches!(
                &self.base_type,
                ElementType::Component(base)
                    if base.root_element.borrow().any_in_inheritance_chain(predicate)
            )
    }

    /// The binding for `property_name`, if one exists and is not a synthetic debug hook.
    ///
    /// This is the hook-aware replacement for `self.bindings.get(..)`: a synthetic debug hook
    /// is a materialized placeholder for an *unbound* property and must read as "no binding".
    /// Use this instead of the raw map whenever the question is "did anything bind this
    /// property" or "what is this property's binding".
    pub fn binding(&self, property_name: &str) -> Option<Ref<'_, BindingExpression>> {
        self.bindings
            .0
            .get(property_name)
            .filter(|binding| !binding.borrow().expression.is_synthetic_debug_hook())
            .map(|binding| binding.borrow())
    }

    /// Same as [`Self::binding`], but returns a mutable reference to the binding.
    pub fn binding_mut(&self, property_name: &str) -> Option<RefMut<'_, BindingExpression>> {
        self.bindings
            .0
            .get(property_name)
            .filter(|binding| !binding.borrow().expression.is_synthetic_debug_hook())
            .map(|binding| binding.borrow_mut())
    }

    /// Iterate over the bindings that are not synthetic debug hooks.
    ///
    /// The hook-aware replacement for iterating `self.bindings` directly when enumerating the
    /// properties that are actually set on this element.
    pub fn real_bindings(&self) -> impl Iterator<Item = (&SmolStr, &RefCell<BindingExpression>)> {
        self.bindings
            .0
            .iter()
            .filter(|(_, binding)| !binding.borrow().expression.is_synthetic_debug_hook())
    }

    /// Iterate over every binding entry, including synthetic debug hooks.
    ///
    /// The counterpart to [`Self::real_bindings`]. Use only where synthetic hooks must be lowered
    /// or emitted (codegen, LLR, native-class selection); prefer `real_bindings()` everywhere else.
    pub fn bindings_including_synthetic(
        &self,
    ) -> impl Iterator<Item = (&SmolStr, &RefCell<BindingExpression>)> {
        self.bindings.0.iter()
    }

    /// The raw binding cell for `property_name`, including a synthetic debug hook.
    ///
    /// Returns the `&RefCell` rather than a borrow guard, so callers that need to borrow, drop,
    /// and re-borrow within one scope (reentrant binding analysis) or use `try_borrow` can do so.
    /// Does not filter synthetic hooks — prefer [`Self::binding`] unless synthetic hooks matter.
    pub fn binding_cell_including_synthetic(
        &self,
        property_name: &str,
    ) -> Option<&RefCell<BindingExpression>> {
        self.bindings.0.get(property_name)
    }

    /// Whether a state is what binds `property_name` on this element.
    ///
    /// Unlike [`Self::is_binding_set`] this doesn't look at the base types: inlining copies the
    /// mark onto the instance, and a base's own root fills its fallback when its component is
    /// processed.
    pub fn is_binding_from_state(&self, property_name: &str) -> bool {
        self.binding_cell_including_synthetic(property_name)
            .is_some_and(|cell| cell.borrow().from_state)
    }

    /// Like [`Self::is_binding_set`], except a binding a state created doesn't count.
    pub fn is_binding_set_outside_states(&self, property_name: &str, need_explicit: bool) -> bool {
        self.is_binding_set(property_name, need_explicit)
            && !self.is_binding_from_state(property_name)
    }

    /// Set the property `property_name` of this Element only if it was not set.
    /// the `expression_fn` will only be called if it isn't set.
    ///
    /// If a synthetic debug hook exists for this property, the hook's inner expression is
    /// replaced with the new value (keeping the wrapper and id) and the hook is marked
    /// non-synthetic — so the property becomes live-editable at its real computed value.
    ///
    /// Returns true if the binding was changed.
    pub fn set_binding_if_not_set(
        &mut self,
        property_name: SmolStr,
        expression_fn: impl FnOnce() -> Expression,
    ) -> bool {
        // A state leaves a binding behind whose value while no state applies is the type
        // default, so put the default there instead of skipping the property (#8852).
        if let Some(cell) = self.binding_cell_including_synthetic(&property_name) {
            let cell = cell.borrow_mut();
            if let Ok(mut fallback) =
                RefMut::filter_map(cell, BindingExpression::state_fallback_mut)
            {
                *fallback = expression_fn();
                return true;
            }
        }

        if self.is_binding_set(&property_name, false) {
            return false;
        }

        debug_assert!(
            !self
                .builtin_type()
                .and_then(|b| b.properties.get(&property_name).cloned())
                .is_some_and(|info| matches!(
                    info.default_value,
                    crate::native_class::BuiltinPropertyDefault::None
                ) && matches!(
                    info.property_visibility,
                    PropertyVisibility::Input | PropertyVisibility::InOut
                )),
            "a pass sets the default of {property_name}: mark it `computed` in builtin_elements.rs"
        );

        match self.bindings.0.entry(property_name) {
            Entry::Vacant(vacant_entry) => {
                let mut binding: BindingExpression = expression_fn().into();
                binding.priority = i32::MAX;
                vacant_entry.insert(binding.into());
            }
            Entry::Occupied(mut existing_entry) => {
                let inner = existing_entry.get_mut().get_mut();
                let mut binding: BindingExpression = expression_fn().into();
                binding.priority = i32::MAX;
                // merge_with takes care of overwriting synthetic debug hooks.
                inner.merge_with(&binding);
            }
        };
        true
    }

    /// Unconditionally set the property `property_name` to `new_binding`, but handle a synthetic
    /// debug hook that already occupies the slot specially: instead of replacing it, upgrade it
    /// in-place (replace its inner expression, clear `synthetic`, keep the wrapper+id so the
    /// property stays live-editable).
    ///
    /// Returns the old `BindingExpression` if a *real* (non-synthetic) binding was displaced so
    /// the caller can report a conflict.  Returns `None` if the slot was empty or held only a
    /// synthetic hook (no conflict).
    ///
    /// This is intended for passes like `lower_layout` that must force-set a property and need to
    /// distinguish a genuine conflict from a synthetic placeholder.
    pub fn set_binding(
        &mut self,
        property_name: SmolStr,
        mut new_binding: BindingExpression,
    ) -> Option<BindingExpression> {
        match self.bindings.0.entry(property_name) {
            Entry::Vacant(v) => {
                v.insert(RefCell::new(new_binding));
                None
            }
            Entry::Occupied(mut e) => {
                let existing = e.get_mut().get_mut();
                if let expression_tree::Expression::DebugHook { expression: _, synthetic, id } =
                    &mut existing.expression
                    && *synthetic
                {
                    // Adopt the previous synthetic debug hook into the new binding, which is now no
                    // longer synthetic.
                    let new_debug_hook = expression_tree::Expression::DebugHook {
                        expression: Box::new(new_binding.expression),
                        id: id.clone(),
                        synthetic: false,
                    };
                    new_binding.expression = new_debug_hook;
                    *existing = new_binding;
                    // previously the binding was only a synthetic debug hook - don't report a
                    // conflict
                    return None;
                }
                // Real (non-synthetic) binding exists: replace it and report the conflict.
                Some(std::mem::replace(e.get_mut().get_mut(), new_binding))
            }
        }
    }

    /// Remove the binding for `property_name` and return it.
    ///
    /// The map entry is removed whether it held a real binding or only a synthetic debug hook,
    /// but the result is `Some` only for a real binding — a synthetic-only slot reads as `None`,
    /// matching "nothing was ever bound here". Dropping a leftover synthetic hook is safe for the
    /// lowering passes that consume, rename, or delete a property this way.
    pub fn take_binding(&mut self, property_name: &str) -> Option<BindingExpression> {
        self.take_binding_including_synthetic(property_name)
            .filter(|binding| !binding.expression.is_synthetic_debug_hook())
    }

    /// Remove the binding for `property_name` and return it (including synthetic debug hooks).
    pub fn take_binding_including_synthetic(
        &mut self,
        property_name: &str,
    ) -> Option<BindingExpression> {
        self.bindings.0.remove(property_name).map(RefCell::into_inner)
    }

    /// Remove and return the whole binding map, including synthetic debug hooks.
    ///
    /// For bulk transfers that move an element's bindings wholesale.
    pub(crate) fn take_bindings_including_synthetic(&mut self) -> BindingsMap {
        std::mem::take(&mut self.bindings.0)
    }

    /// Add the given binding entries, including synthetic debug hooks, to this element.
    ///
    /// For bulk transfers; like `BTreeMap::extend`, an entry with the same name is overwritten
    /// (no merge or priority adjustment).
    pub(crate) fn extend_bindings_including_synthetic(
        &mut self,
        bindings: impl IntoIterator<Item = (SmolStr, RefCell<BindingExpression>)>,
    ) {
        self.bindings.0.extend(bindings);
    }

    pub fn sub_component(&self) -> Option<&Rc<Component>> {
        if self.repeated.is_some() {
            None
        } else if let ElementType::Component(sub_component) = &self.base_type {
            Some(sub_component)
        } else {
            None
        }
    }

    pub fn element_infos(&self) -> String {
        let mut debug_infos = self.debug.clone();
        let mut base = self.base_type.clone();
        while let ElementType::Component(b) = base {
            let elem = b.root_element.borrow();
            base = elem.base_type.clone();
            debug_infos.extend(elem.debug.iter().cloned());
        }

        let (infos, _, _) = debug_infos.into_iter().fold(
            (String::new(), false, true),
            |(mut infos, elem_boundary, first), debug_info| {
                if elem_boundary {
                    infos.push('/');
                } else if !first {
                    infos.push(';');
                }

                infos.push_str(&debug_info.encoded_element_info());
                (infos, debug_info.element_boundary, false)
            },
        );
        infos
    }
}

/// The id that `binding` names, such as `photo` in `source: photo;` or
/// `source: @element-image(photo);`.
fn bound_element(binding: &SyntaxNode) -> Option<SmolStr> {
    let mut expression = syntax_nodes::BindingExpression::new(binding.clone())?.Expression()?;
    if let Some(element_image) = expression.AtElementImage() {
        expression = element_image.Expression();
    }
    let name = expression.QualifiedName()?;
    let mut identifiers =
        name.children_with_tokens().filter(|t| t.kind() == SyntaxKind::Identifier);
    let id = identifiers.next()?.into_token()?;
    identifiers.next().is_none().then(|| SmolStr::new(id.text()))
}

/// For FlexboxLayout, suggest Slint property names for CSS properties.
fn css_property_suggestion(property_name: &str, base_type: &ElementType) -> Option<&'static str> {
    let base_name = base_type.to_smolstr();
    if base_name != "FlexboxLayout" {
        return None;
    }
    match property_name {
        "gap" => Some("spacing"),
        "row-gap" => Some("spacing-vertical"),
        "column-gap" => Some("spacing-horizontal"),
        "justify-content" => Some("alignment"),
        _ => None,
    }
}

/// Apply the default property values of the builtin element to the element.
pub(crate) fn apply_default_type_properties(element: &mut Element) {
    // Apply default property values on top:
    if let ElementType::Builtin(builtin_base) = &element.base_type {
        for (prop, info) in &builtin_base.properties {
            // A property the element declares under the same name is a different property.
            // `ensure_window` gets here with an element that declared its members before it
            // became a window.
            if element.property_declarations.contains_key(prop) {
                continue;
            }
            if let Some(expr) = Expression::from_builtin_default(&info.default_value, None) {
                element.bindings.0.entry(prop.clone()).or_insert_with(|| {
                    let mut binding = BindingExpression::from(expr);
                    binding.priority = i32::MAX;
                    RefCell::new(binding)
                });
            }
        }
    }
}

/// Create a Type for this node
pub fn type_from_node(
    node: syntax_nodes::Type,
    diag: &mut BuildDiagnostics,
    tr: &TypeRegister,
) -> Type {
    if let Some(qualified_type_node) = node.QualifiedName() {
        let qualified_type = QualifiedTypeName::from_node(qualified_type_node.clone());

        let prop_type = tr.lookup_qualified(&qualified_type.members);

        let builtin = || {
            let since = match &prop_type {
                Type::Enumeration(e) => e.builtin_since(None),
                Type::Struct(s) => s.builtin_since(None),
                _ => None,
            };
            Some((since?, format!("The type '{qualified_type}'")))
        };
        diag.check_since(builtin, &qualified_type_node);

        #[cfg(feature = "slint-sc")]
        if !prop_type.is_slint_sc() {
            diag.slint_sc_error(&format!("The type '{qualified_type}' is"), &qualified_type_node);
        }

        let disabled_feature = (prop_type == Type::Invalid)
            .then(|| {
                tr.lookup_qualified_including_disabled(&qualified_type.members)
                    .experimental_feature()
            })
            .flatten();
        if let Some(feature) = disabled_feature {
            diag.push_error(
                crate::experimental_feature_error(&qualified_type.to_smolstr(), feature),
                &qualified_type_node,
            );
        } else if prop_type == Type::Invalid
            && tr.lookup_element(&qualified_type.to_smolstr()).is_err()
        {
            diag.push_error(format!("Unknown type '{qualified_type}'"), &qualified_type_node);
        } else if !prop_type.is_property_type() {
            diag.push_error(
                format!("'{qualified_type}' is not a valid type"),
                &qualified_type_node,
            );
        }
        prop_type
    } else if let Some(object_node) = node.ObjectType() {
        #[cfg(feature = "slint-sc")]
        diag.slint_sc_error("Inline struct types are", &object_node);
        type_struct_from_node(object_node, diag, tr, None, None)
    } else if let Some(array_node) = node.ArrayType() {
        #[cfg(feature = "slint-sc")]
        diag.slint_sc_error("Array types are", &array_node);
        Type::Array(Arc::new(type_from_node(array_node.Type(), diag, tr)))
    } else {
        assert!(diag.has_errors());
        Type::Invalid
    }
}

/// Create a [`Type::Struct`] from a [`syntax_nodes::ObjectType`]
///
/// `type_loader` is only available for named struct declarations,
/// where field default values (`struct Foo { bar: int = 42 }`) are supported.
pub fn type_struct_from_node(
    object_node: syntax_nodes::ObjectType,
    diag: &mut BuildDiagnostics,
    tr: &TypeRegister,
    name: Option<SmolStr>,
    type_loader: Option<&crate::typeloader::TypeLoader>,
) -> Type {
    let mut field_defaults = BTreeMap::default();
    let mut field_order = Vec::new();
    let fields: BTreeMap<SmolStr, Type> = object_node
        .ObjectTypeMember()
        .map(|member| {
            let field_name = parser::identifier_text(&member).unwrap_or_default();
            field_order.push(field_name.clone());
            let field_ty = type_from_node(member.Type(), diag, tr);
            if let Some(default_value_node) = member.Expression() {
                if name.is_none() {
                    diag.push_error(
                        "Field default values are only supported in named struct declarations"
                            .into(),
                        &default_value_node,
                    );
                } else if let Some(expr) = resolve_struct_field_default_value(
                    default_value_node,
                    &field_ty,
                    diag,
                    tr,
                    type_loader.expect("named struct declarations have a type loader"),
                ) {
                    field_defaults.insert(field_name.clone(), expr);
                }
            }
            (field_name, field_ty)
        })
        .collect();
    // The `@rust-attr` attributes and the declaration node live on the
    // enclosing `StructDeclaration` (the parent of the `ObjectType`).
    let struct_decl = object_node.parent();
    Type::Struct(Arc::new(Struct {
        fields,
        field_defaults,
        name: name.map_or(StructName::None, |name| {
            let rust_attributes = struct_decl
                .as_ref()
                .and_then(|p| syntax_nodes::StructDeclaration::new(p.clone()))
                .map(|d| d.AtRustAttr().map(|a| SmolStr::from(a.text().to_string())).collect())
                .unwrap_or_default();
            let node = struct_decl.as_ref().unwrap_or(&object_node).to_source_location();
            StructName::User { name, node, rust_attributes, field_order }
        }),
    }))
}

/// Resolve, type-check, and constant-fold the default value expression of a struct field.
/// Returns `None` (with a diagnostic) if the expression is not a compile time constant.
fn resolve_struct_field_default_value(
    node: syntax_nodes::Expression,
    field_ty: &Type,
    diag: &mut BuildDiagnostics,
    tr: &TypeRegister,
    type_loader: &crate::typeloader::TypeLoader,
) -> Option<crate::langtype::ConstantExpression> {
    #[cfg(feature = "slint-sc")]
    diag.slint_sc_error("Struct field default values are", &node);
    let mut expr = {
        let mut ctx =
            crate::lookup::LookupCtx::empty_context(tr, diag, type_loader.symbol_counters.clone());
        ctx.type_loader = Some(type_loader);
        ctx.property_type = field_ty.clone();
        ctx.expected_type = field_ty.clone();
        Expression::from_expression_node(node.clone(), &mut ctx).maybe_convert_to(
            field_ty.clone(),
            Some(&node.clone().into()),
            ctx.diag,
            &ctx.symbol_counters,
        )
    };
    crate::passes::const_propagation::fold_const_expression(&mut expr);
    // An error was already reported when a part of the expression failed to resolve
    // or convert; don't report a confusing constant-ness error on top of it
    let mut has_invalid = false;
    expr.visit_recursive(&mut |e| has_invalid |= matches!(e, Expression::Invalid));
    if has_invalid {
        return None;
    }
    let constant = constant_from_expression(&expr);
    if constant.is_none() {
        let reason = non_constant_expression_reason(&expr)
            .map_or_else(Default::default, |reason| format!(": {reason}"));
        diag.push_error(
            format!("The default value of a struct field must be a constant expression{reason}"),
            &node,
        );
    }
    constant
}

fn constant_from_expression(expression: &Expression) -> Option<ConstantExpression> {
    Some(match expression {
        Expression::StringLiteral(s) => ConstantExpression::StringLiteral(s.clone()),
        Expression::NumberLiteral(n, unit) => ConstantExpression::NumberLiteral(*n, *unit),
        Expression::BoolLiteral(b) => ConstantExpression::BoolLiteral(*b),
        Expression::EnumerationValue(e) => ConstantExpression::EnumerationValue(e.clone()),
        Expression::Cast { from, to } => {
            // Converting a number to a string depends on the locale's decimal separator.
            // The constant propagation folds the cases that render the same in every
            // locale into a string literal, so a cast that's still here isn't constant
            // (see `Expression::is_constant`).
            if *to == Type::String {
                return None;
            }
            ConstantExpression::Cast {
                from: Box::new(constant_from_expression(from)?),
                to: to.clone(),
            }
        }
        Expression::UnaryOp { sub, op } => {
            ConstantExpression::UnaryOp { sub: Box::new(constant_from_expression(sub)?), op: *op }
        }
        Expression::Struct { ty, values } => ConstantExpression::Struct {
            ty: ty.clone(),
            values: values
                .iter()
                .map(|(k, v)| Some((k.clone(), constant_from_expression(v)?)))
                .collect::<Option<_>>()?,
        },
        Expression::Array { element_ty, values } => ConstantExpression::Array {
            element_ty: element_ty.clone(),
            values: values.iter().map(constant_from_expression).collect::<Option<_>>()?,
        },
        _ => return None,
    })
}

pub(crate) fn member_kind(ty: &Type) -> &'static str {
    match ty {
        Type::Callback { .. } | Type::InferredCallback => DeclarationKind::Callback,
        Type::Function { .. } => DeclarationKind::Function,
        _ => DeclarationKind::Property,
    }
    .label()
}

/// A user-facing explanation of what makes the expression non-constant, if there is
/// a better one than "it is not in the supported subset"
fn non_constant_expression_reason(expr: &Expression) -> Option<String> {
    use crate::builtin_functions::BuiltinFunction;
    use crate::expression_tree::Callable;
    let mut reason = None;
    expr.visit_recursive(&mut |e| {
        if reason.is_some() {
            return;
        }
        reason = match e {
            Expression::PropertyReference(nr) => {
                Some(format!("it references the property '{}'", nr.name()))
            }
            Expression::FunctionCall { function, .. } => match function {
                Callable::Function(nr) => Some(format!("it calls the function '{}'", nr.name())),
                Callable::Callback(nr) => Some(format!("it calls the callback '{}'", nr.name())),
                Callable::Builtin(BuiltinFunction::GetWindowScaleFactor) => Some(
                    "the conversion to logical pixels depends on the window's scale factor".into(),
                ),
                Callable::Builtin(BuiltinFunction::GetWindowDefaultFontSize) => Some(
                    "the conversion from 'rem' depends on the window's default font size".into(),
                ),
                Callable::Builtin(BuiltinFunction::Translate) => {
                    Some("the translation is selected at run-time".into())
                }
                Callable::Builtin(_) => Some("functions are not evaluated at compile time".into()),
            },
            Expression::Cast { to: Type::String, .. } => {
                Some("the conversion from a number to a string depends on the locale".into())
            }
            _ => None,
        };
    });
    reason
}

fn build_animation_element(
    anim: &syntax_nodes::PropertyAnimation,
    anim_type: ElementType,
    diag: &mut BuildDiagnostics,
) -> ElementRc {
    let mut anim_element = Element { id: "".into(), base_type: anim_type, ..Default::default() };
    anim_element.parse_bindings(
        anim.Binding().filter_map(|b| {
            Some((b.child_token(SyntaxKind::Identifier)?, b.BindingExpression().into()))
        }),
        false,
        diag,
    );

    apply_default_type_properties(&mut anim_element);

    Rc::new(RefCell::new(anim_element))
}

fn animation_element_from_node(
    anim: &syntax_nodes::PropertyAnimation,
    prop_name: &syntax_nodes::QualifiedName,
    prop_type: Type,
    diag: &mut BuildDiagnostics,
    tr: &TypeRegister,
) -> Option<ElementRc> {
    let anim_type = tr.property_animation_type_for_property(prop_type.clone());
    if !matches!(anim_type, ElementType::Builtin(..)) {
        diag.push_error(
            format!(
                "'{}' is not a property that can be animated",
                prop_name.text().to_string().trim()
            ),
            prop_name,
        );
        None
    } else {
        // The `angle-interpolation` property is only meaningful for angle properties
        if prop_type != Type::Angle {
            for binding in anim.Binding() {
                let Some(ident) = binding.child_token(SyntaxKind::Identifier) else {
                    continue;
                };
                if parser::normalize_identifier(ident.text()) == "angle-interpolation" {
                    diag.push_error(
                        "The 'angle-interpolation' property is only allowed when animating angle properties".into(),
                        &ident,
                    );
                }
            }
        }
        Some(build_animation_element(anim, anim_type, diag))
    }
}

fn catch_all_animation_element_from_node(
    anim: &syntax_nodes::PropertyAnimation,
    diag: &mut BuildDiagnostics,
    tr: &TypeRegister,
) -> ElementRc {
    // `*` has no single property type, and every animatable type maps to the same element
    let anim_type = tr.property_animation_type_for_property(Type::Int32);
    debug_assert!(matches!(anim_type, ElementType::Builtin(..)));
    build_animation_element(anim, anim_type, diag)
}

#[derive(Default, Debug, Clone)]
pub struct QualifiedTypeName {
    pub members: Vec<SmolStr>,
}

impl QualifiedTypeName {
    pub fn from_node(node: syntax_nodes::QualifiedName) -> Self {
        debug_assert_eq!(node.kind(), SyntaxKind::QualifiedName);
        let members = node
            .children_with_tokens()
            .filter(|n| n.kind() == SyntaxKind::Identifier)
            .filter_map(|x| x.as_token().map(|x| crate::parser::normalize_identifier(x.text())))
            .collect();
        Self { members }
    }

    pub fn to_smolstr(&self) -> SmolStr {
        self.members.join(".").into()
    }
}

impl Display for QualifiedTypeName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.members.join("."))
    }
}

/// FIXME: this is duplicated the resolving pass. Also, we should use a hash table
fn find_element_by_id(e: &ElementRc, name: &str) -> Option<ElementRc> {
    if e.borrow().id == name {
        return Some(e.clone());
    }
    for x in &e.borrow().children {
        if x.borrow().repeated.is_some() {
            continue;
        }
        if let Some(x) = find_element_by_id(x, name) {
            return Some(x);
        }
    }

    None
}

/// Find the parent element to a given element.
/// (since there is no parent mapping we need to fo an exhaustive search)
pub fn find_parent_element(e: &ElementRc) -> Option<ElementRc> {
    fn recurse(base: &ElementRc, e: &ElementRc) -> Option<ElementRc> {
        for child in &base.borrow().children {
            if Rc::ptr_eq(child, e) {
                return Some(base.clone());
            }
            if let Some(x) = recurse(child, e) {
                return Some(x);
            }
        }
        None
    }

    let root = e.borrow().enclosing_component.upgrade().unwrap().root_element.clone();
    if Rc::ptr_eq(&root, e) {
        return None;
    }
    recurse(&root, e)
}

/// Call the visitor for each children of the element recursively, starting with the element itself
///
/// The state returned by the visitor is passed to the children
pub fn recurse_elem<State>(
    elem: &ElementRc,
    state: &State,
    vis: &mut impl FnMut(&ElementRc, &State) -> State,
) {
    recurse_elem_dyn(elem, state, vis)
}

fn recurse_elem_dyn<State>(
    elem: &ElementRc,
    state: &State,
    vis: &mut dyn FnMut(&ElementRc, &State) -> State,
) {
    let state = vis(elem, state);
    for sub in &elem.borrow().children {
        recurse_elem_dyn(sub, &state, vis);
    }
}

/// Same as [`recurse_elem`] but include the elements from sub_components
pub fn recurse_elem_including_sub_components<State>(
    component: &Component,
    state: &State,
    vis: &mut impl FnMut(&ElementRc, &State) -> State,
) {
    recurse_elem_including_sub_components_dyn(component, state, vis)
}

fn recurse_elem_including_sub_components_dyn<State>(
    component: &Component,
    state: &State,
    vis: &mut dyn FnMut(&ElementRc, &State) -> State,
) {
    recurse_elem_dyn(&component.root_element, state, &mut |elem, state| {
        debug_assert!(std::ptr::eq(
            component as *const Component,
            (&*elem.borrow().enclosing_component.upgrade().unwrap()) as *const Component
        ));
        if elem.borrow().repeated.is_some()
            && let ElementType::Component(base) = &elem.borrow().base_type
            && base.parent_element().is_some()
        {
            recurse_elem_including_sub_components_dyn(base, state, vis);
        }
        vis(elem, state)
    });
    component
        .sub_windows
        .borrow()
        .iter()
        .for_each(|p| recurse_elem_including_sub_components_dyn(&p.component, state, vis));
    component
        .menu_item_tree
        .borrow()
        .iter()
        .for_each(|c| recurse_elem_including_sub_components_dyn(c, state, vis));
}

/// Same as recurse_elem, but will take the children from the element as to not keep the element borrow
pub fn recurse_elem_no_borrow<State>(
    elem: &ElementRc,
    state: &State,
    vis: &mut impl FnMut(&ElementRc, &State) -> State,
) {
    recurse_elem_no_borrow_dyn(elem, state, vis)
}

fn recurse_elem_no_borrow_dyn<State>(
    elem: &ElementRc,
    state: &State,
    vis: &mut dyn FnMut(&ElementRc, &State) -> State,
) {
    let state = vis(elem, state);
    let children = elem.borrow().children.clone();
    for sub in &children {
        recurse_elem_no_borrow_dyn(sub, &state, vis);
    }
}

/// Same as [`recurse_elem`] but include the elements form sub_components
pub fn recurse_elem_including_sub_components_no_borrow<State>(
    component: &Component,
    state: &State,
    vis: &mut impl FnMut(&ElementRc, &State) -> State,
) {
    recurse_elem_including_sub_components_no_borrow_dyn(component, state, vis)
}

fn recurse_elem_including_sub_components_no_borrow_dyn<State>(
    component: &Component,
    state: &State,
    vis: &mut dyn FnMut(&ElementRc, &State) -> State,
) {
    recurse_elem_no_borrow_dyn(&component.root_element, state, &mut |elem, state| {
        let base = if elem.borrow().repeated.is_some() {
            if let ElementType::Component(base) = &elem.borrow().base_type {
                if base.parent_element().is_some() {
                    Some(base.clone())
                } else {
                    // The process_repeater_components pass was not run yet
                    None
                }
            } else {
                None
            }
        } else {
            None
        };
        if let Some(base) = base {
            recurse_elem_including_sub_components_no_borrow_dyn(&base, state, vis);
        }
        vis(elem, state)
    });
    component.sub_windows.borrow().iter().for_each(|p| {
        recurse_elem_including_sub_components_no_borrow_dyn(&p.component, state, vis)
    });
    component
        .menu_item_tree
        .borrow()
        .iter()
        .for_each(|c| recurse_elem_including_sub_components_no_borrow_dyn(c, state, vis));
}

/// Visit the model expression of `elem`, if `elem` is the body of a `for`.
///
/// The expression is temporarily moved out of `repeated.model` so the visitor
/// can mutate it without holding a borrow on `elem`.
pub fn visit_repeater_model_expression(
    elem: &ElementRc,
    mut vis: impl FnMut(&mut Expression, Option<&str>, &dyn Fn() -> Type),
) {
    let repeated = elem
        .borrow_mut()
        .repeated
        .as_mut()
        .map(|r| (std::mem::take(&mut r.model), r.is_conditional_element));
    if let Some((mut model, is_cond)) = repeated {
        vis(&mut model, None, &|| if is_cond { Type::Bool } else { Type::Model });
        elem.borrow_mut().repeated.as_mut().unwrap().model = model;
    }
}

/// Like [`visit_element_expressions`] but skips the repeater model
/// expression. Use [`visit_repeater_model_expression`] separately for that.
pub fn visit_element_expressions_excluding_repeater_model(
    elem: &ElementRc,
    mut vis: impl FnMut(&mut Expression, Option<&str>, &dyn Fn() -> Type),
) {
    visit_element_expressions_excluding_repeater_model_dyn(elem, &mut vis)
}

fn visit_element_expressions_excluding_repeater_model_dyn(
    elem: &ElementRc,
    vis: &mut dyn FnMut(&mut Expression, Option<&str>, &dyn Fn() -> Type),
) {
    fn visit_element_expressions_simple(
        elem: &ElementRc,
        vis: &mut dyn FnMut(&mut Expression, Option<&str>, &dyn Fn() -> Type),
    ) {
        for (name, expr) in elem.borrow().bindings_including_synthetic() {
            vis(&mut expr.borrow_mut(), Some(name.as_str()), &|| {
                elem.borrow().lookup_property(name, PropertyLookupMode::InternalName).property_type
            });

            for twb in &mut expr.borrow_mut().two_way_bindings {
                if let expression_tree::TwoWayBinding::ModelData { repeated_element, .. } = twb {
                    let mut e =
                        Expression::RepeaterModelReference { element: repeated_element.clone() };
                    vis(&mut e, None, &|| Type::Invalid);
                    if let Expression::RepeaterModelReference { element } = e {
                        *repeated_element = element;
                    }
                }
            }

            match &mut expr.borrow_mut().animation {
                Some(PropertyAnimation::Static(e)) => visit_element_expressions_simple(e, vis),
                Some(PropertyAnimation::Transition { animations, state_ref }) => {
                    vis(state_ref, None, &|| Type::Int32);
                    for a in animations {
                        visit_element_expressions_simple(&a.animation, vis)
                    }
                }
                None => (),
            }
        }
    }

    visit_element_expressions_simple(elem, vis);

    for expr in elem.borrow().change_callbacks.values() {
        for expr in expr.borrow_mut().iter_mut() {
            vis(expr, Some("$change callback$"), &|| Type::Void);
        }
    }

    let mut states = std::mem::take(&mut elem.borrow_mut().states);
    for s in &mut states {
        if let Some(cond) = s.condition.as_mut() {
            vis(cond, None, &|| Type::Bool)
        }
        for (ne, e, _) in &mut s.property_changes {
            vis(e, Some(ne.name()), &|| {
                ne.element()
                    .borrow()
                    .lookup_property(ne.name(), PropertyLookupMode::InternalName)
                    .property_type
            });
        }
    }
    elem.borrow_mut().states = states;

    let mut transitions = std::mem::take(&mut elem.borrow_mut().transitions);
    for t in &mut transitions {
        for (_, _, a) in &mut t.property_animations {
            visit_element_expressions_simple(a, vis);
        }
        if let Some((_, a)) = t.catch_all_property_animation.as_mut() {
            visit_element_expressions_simple(a, vis);
        }
    }
    elem.borrow_mut().transitions = transitions;

    let component = elem.borrow().enclosing_component.upgrade().unwrap();
    if Rc::ptr_eq(&component.root_element, elem) {
        for e in component.init_code.borrow_mut().iter_mut() {
            vis(e, None, &|| Type::Void);
        }
    }
}

pub fn visit_element_expressions(
    elem: &ElementRc,
    mut vis: impl FnMut(&mut Expression, Option<&str>, &dyn Fn() -> Type),
) {
    visit_repeater_model_expression(elem, &mut vis);
    visit_element_expressions_excluding_repeater_model(elem, &mut vis);
}

/// Two-way bindings, and the properties that states and transitions change, come as a
/// `PropertyReference`.
pub fn visit_element_expressions_with_location(
    elem: &ElementRc,
    fallback: &SourceLocation,
    vis: &mut impl FnMut(&Expression, &SourceLocation),
) {
    fn visit(
        expr: &Expression,
        location: &SourceLocation,
        vis: &mut impl FnMut(&Expression, &SourceLocation),
    ) {
        match expr {
            Expression::FunctionCall { source_location: Some(location), .. } => {
                vis(expr, location);
                expr.visit(|sub| visit(sub, location, vis));
            }
            Expression::SelfAssignment { lhs, rhs, node: Some(node), .. } => {
                vis(expr, location);
                match node.as_node().cloned().and_then(syntax_nodes::SelfAssignment::new) {
                    Some(node) => {
                        let (lhs_node, rhs_node) = node.Expression();
                        visit(lhs, &lhs_node.to_source_location(), vis);
                        visit(rhs, &rhs_node.to_source_location(), vis);
                    }
                    None => expr.visit(|sub| visit(sub, location, vis)),
                }
            }
            Expression::Condition { condition, true_expr, false_expr, source_location } => {
                vis(expr, location);
                let (condition_location, true_location) = match source_location {
                    Some(ConditionLocation::StateSelection { name, .. }) => (name, location),
                    Some(ConditionLocation::StateChange(change)) => (location, change),
                    _ => (location, location),
                };
                visit(condition, condition_location, vis);
                visit(true_expr, true_location, vis);
                visit(false_expr, location, vis);
            }
            _ => {
                vis(expr, location);
                expr.visit(|sub| visit(sub, location, vis));
            }
        }
    }
    let property = |nr: &NamedReference| Expression::PropertyReference(nr.clone());

    let elem = elem.borrow();
    if let Some(repeated) = &elem.repeated {
        visit(&repeated.model, repeated.model_location.as_ref().unwrap_or(fallback), vis);
    }
    for (_, binding) in elem.bindings_including_synthetic() {
        let binding = binding.borrow();
        let location = binding.span.as_ref().unwrap_or(fallback);
        visit(&binding.expression, location, vis);
        for nr in binding.two_way_bindings.iter().filter_map(|twb| twb.property()) {
            vis(&property(nr), location);
        }
        match &binding.animation {
            Some(PropertyAnimation::Static(animation)) => {
                visit_element_expressions_with_location(animation, location, vis)
            }
            Some(PropertyAnimation::Transition { animations, state_ref }) => {
                visit(state_ref, location, vis);
                for a in animations {
                    visit_element_expressions_with_location(&a.animation, location, vis)
                }
            }
            None => {}
        }
    }
    for (name, callbacks) in &elem.change_callbacks {
        let node = elem.debug.first().and_then(|debug| {
            debug.node.PropertyChangedCallback().find(|node| {
                parser::identifier_text(&node.DeclaredIdentifier()).is_some_and(|n| {
                    elem.lookup_property(&n, PropertyLookupMode::ComponentLocal)
                        .internal_or_resolved_name()
                        == *name
                })
            })
        });
        let location = node.map(|node| {
            let body = node
                .CodeBlock()
                .map(SyntaxNode::from)
                .or_else(|| node.Expression().map(Into::into));
            body.unwrap_or_else(|| node.into()).to_source_location()
        });
        for expr in callbacks.borrow().iter() {
            visit(expr, location.as_ref().unwrap_or(fallback), vis);
        }
    }
    for state in &elem.states {
        if let Some(condition) = &state.condition {
            let location = match &state.selection {
                Some(ConditionLocation::StateSelection { name, .. }) => name,
                _ => fallback,
            };
            visit(condition, location, vis);
        }
        for (nr, expr, node) in &state.property_changes {
            let location = node.QualifiedName().to_source_location();
            vis(&property(nr), &location);
            visit(expr, &location, vis);
        }
    }
    for transition in &elem.transitions {
        for (nr, location, animation) in &transition.property_animations {
            vis(&property(nr), location);
            visit_element_expressions_with_location(animation, location, vis);
        }
        if let Some((location, animation)) = &transition.catch_all_property_animation {
            visit_element_expressions_with_location(animation, location, vis);
        }
    }
}

pub fn visit_named_references_in_expression(
    expr: &mut Expression,
    vis: &mut impl FnMut(&mut NamedReference),
) {
    visit_named_references_in_expression_dyn(expr, vis)
}

fn visit_named_references_in_expression_dyn(
    expr: &mut Expression,
    vis: &mut dyn FnMut(&mut NamedReference),
) {
    expr.visit_mut(|sub| visit_named_references_in_expression_dyn(sub, vis));
    match expr {
        Expression::PropertyReference(r) | Expression::SlotCollectionMetadata(r) => vis(r),
        Expression::FunctionCall {
            function: Callable::Callback(r) | Callable::Function(r),
            ..
        } => vis(r),
        Expression::LayoutCacheAccess { layout_cache_prop, .. } => vis(layout_cache_prop),
        Expression::GridRepeaterCacheAccess { layout_cache_prop, .. } => vis(layout_cache_prop),
        Expression::OrganizeGridLayout(l) => l.visit_named_references(vis),
        Expression::ComputeBoxLayoutInfo { layout, .. } => layout.visit_named_references(vis),
        Expression::ComputeFlexboxLayoutInfo { layout, .. } => layout.visit_named_references(vis),
        Expression::ComputeGridLayoutInfo { layout_organized_data_prop, layout, .. } => {
            vis(layout_organized_data_prop);
            layout.visit_named_references(vis);
        }
        Expression::SolveBoxLayout(l, _) => l.visit_named_references(vis),
        Expression::SolveFlexboxLayout(l) => l.visit_named_references(vis),
        Expression::SolveGridLayout { layout_organized_data_prop, layout, .. } => {
            vis(layout_organized_data_prop);
            layout.visit_named_references(vis);
        }
        // This is not really a named reference, but the result is the same, it need to be updated
        // FIXME: this should probably be lowered into a PropertyReference
        Expression::RepeaterModelReference { element }
        | Expression::RepeaterIndexReference { element } => {
            // FIXME: this is questionable
            let mut nc =
                NamedReference::new(&element.upgrade().unwrap(), SmolStr::new_static("$model"));
            vis(&mut nc);
            debug_assert!(nc.element().borrow().repeated.is_some());
            *element = Rc::downgrade(&nc.element());
        }
        _ => {}
    }
}

/// Visit all the named reference in an element
/// But does not recurse in sub-elements. (unlike [`visit_all_named_references`] which recurse)
pub fn visit_all_named_references_in_element(
    elem: &ElementRc,
    mut vis: impl FnMut(&mut NamedReference),
) {
    visit_all_named_references_in_element_dyn(elem, &mut vis)
}

fn visit_all_named_references_in_element_dyn(
    elem: &ElementRc,
    mut vis: &mut dyn FnMut(&mut NamedReference),
) {
    visit_element_expressions(elem, |expr, _, _| {
        visit_named_references_in_expression_dyn(expr, vis)
    });
    let mut states = std::mem::take(&mut elem.borrow_mut().states);
    for s in &mut states {
        for (r, _, _) in &mut s.property_changes {
            vis(r);
        }
    }
    elem.borrow_mut().states = states;
    let mut transitions = std::mem::take(&mut elem.borrow_mut().transitions);
    for t in &mut transitions {
        for (r, _, _) in &mut t.property_animations {
            vis(r)
        }
    }
    elem.borrow_mut().transitions = transitions;
    let mut repeated = std::mem::take(&mut elem.borrow_mut().repeated);
    if let Some(r) = &mut repeated
        && let Some(lv) = &mut r.is_listview
    {
        vis(&mut lv.content_y);
        if let Some(content_height) = &mut lv.content_height {
            vis(content_height);
        }
        if let Some(content_width) = &mut lv.content_width {
            vis(content_width);
        }
        vis(&mut lv.listview_height);
        vis(&mut lv.listview_width);
        if let Some(ensure_row_visible) = &mut lv.ensure_row_visible {
            vis(ensure_row_visible);
        }
        vis(&mut lv.row_height);
    }
    elem.borrow_mut().repeated = repeated;
    let mut layout_info_prop = std::mem::take(&mut elem.borrow_mut().layout_info_prop);
    layout_info_prop.as_mut().map(|(h, b)| (vis(h), vis(b)));
    elem.borrow_mut().layout_info_prop = layout_info_prop;
    let mut constrained_v = std::mem::take(&mut elem.borrow_mut().layout_info_v_with_constraint);
    if let Some(nr) = constrained_v.as_mut() {
        vis(nr);
    }
    elem.borrow_mut().layout_info_v_with_constraint = constrained_v;
    let mut at_own_height = std::mem::take(&mut elem.borrow_mut().layout_info_h_at_own_height);
    if let Some(nr) = at_own_height.as_mut() {
        vis(nr);
    }
    elem.borrow_mut().layout_info_h_at_own_height = at_own_height;
    let mut implicit_layout_info = std::mem::take(&mut elem.borrow_mut().implicit_layout_info_prop);
    for nr in [&mut implicit_layout_info.0, &mut implicit_layout_info.1].into_iter().flatten() {
        vis(nr);
    }
    elem.borrow_mut().implicit_layout_info_prop = implicit_layout_info;
    let mut debug = std::mem::take(&mut elem.borrow_mut().debug);
    for d in debug.iter_mut() {
        if let Some(l) = d.layout.as_mut() {
            l.visit_named_references(vis)
        }
    }
    elem.borrow_mut().debug = debug;

    let mut accessibility_props = std::mem::take(&mut elem.borrow_mut().accessibility_props);
    accessibility_props.0.iter_mut().for_each(|(_, x)| vis(x));
    elem.borrow_mut().accessibility_props = accessibility_props;

    let geometry_props = elem.borrow_mut().geometry_props.take();
    if let Some(mut geometry_props) = geometry_props {
        vis(&mut geometry_props.x);
        vis(&mut geometry_props.y);
        vis(&mut geometry_props.width);
        vis(&mut geometry_props.height);
        elem.borrow_mut().geometry_props = Some(geometry_props);
    }

    let z_order = elem.borrow_mut().z_order.take();
    if let Some(mut zo) = z_order {
        if let ZOrder::Dynamic(ref mut nr) | ZOrder::PerInstance(ref mut nr) = zo {
            vis(nr);
        }
        elem.borrow_mut().z_order = Some(zo);
    }

    // visit two way bindings
    for (_, expr) in elem.borrow().real_bindings() {
        for twb in &mut expr.borrow_mut().two_way_bindings {
            if let expression_tree::TwoWayBinding::Property { property, .. } = twb {
                vis(property);
            }
        }
    }

    let mut property_declarations = std::mem::take(&mut elem.borrow_mut().property_declarations);
    for pd in property_declarations.values_mut() {
        pd.is_alias.as_mut().map(&mut vis);
    }
    elem.borrow_mut().property_declarations = property_declarations;

    // Visit grid_layout_cell for repeated Row elements
    let grid_layout_cell = elem.borrow_mut().grid_layout_cell.take();
    if let Some(grid_layout_cell) = grid_layout_cell {
        grid_layout_cell.borrow_mut().visit_named_references(&mut vis);
        elem.borrow_mut().grid_layout_cell = Some(grid_layout_cell);
    }
}

fn remove_child_element(elem: &ElementRc, parent: &ElementRc) -> Rc<Component> {
    let component = elem.borrow().enclosing_component.upgrade().unwrap();
    let index = parent
        .borrow()
        .children
        .iter()
        .position(|child| Rc::ptr_eq(child, elem))
        .expect("elem must be a child of parent");
    parent.borrow_mut().children.remove(index);
    for cip in component.child_insertion_points.borrow_mut().values_mut() {
        if Rc::ptr_eq(&cip.parent, parent) && cip.insertion_index > index {
            cip.insertion_index -= 1;
        }
    }
    component
}

pub fn remove_lowered_element(elem: &ElementRc, parent: &ElementRc) -> Rc<Component> {
    let component = remove_child_element(elem, parent);
    if let Some(slot) = elem.borrow().slot_target.clone() {
        parent.borrow_mut().empty_slot_assignments.push(slot);
    }
    component
}

pub fn move_to_optimized_elements(elem: &ElementRc, parent: &ElementRc) {
    remove_lowered_element(elem, parent)
        .optimized_elements
        .borrow_mut()
        .push(OptimizedElement { element: elem.clone(), former_parent: Rc::downgrade(parent) });
}

/// Visit all named reference in this component and sub component
pub fn visit_all_named_references(
    component: &Component,
    vis: &mut impl FnMut(&mut NamedReference),
) {
    visit_all_named_references_dyn(component, vis)
}

fn visit_all_named_references_dyn(component: &Component, vis: &mut dyn FnMut(&mut NamedReference)) {
    recurse_elem_including_sub_components_no_borrow_dyn(
        component,
        &Weak::new(),
        &mut |elem, parent_compo| {
            visit_all_named_references_in_element_dyn(elem, vis);
            let compo = elem.borrow().enclosing_component.clone();
            if !Weak::ptr_eq(parent_compo, &compo) {
                let compo = compo.upgrade().unwrap();
                compo.root_constraints.borrow_mut().visit_named_references(vis);
                compo
                    .sub_windows
                    .borrow_mut()
                    .iter_mut()
                    .for_each(|p| p.visit_named_references(vis));
                compo.timers.borrow_mut().iter_mut().for_each(|t| {
                    vis(&mut t.interval);
                    vis(&mut t.triggered);
                    vis(&mut t.running);
                });
                for o in compo.optimized_elements.borrow().iter() {
                    visit_element_expressions(&o.element, |expr, _, _| {
                        visit_named_references_in_expression_dyn(expr, vis)
                    });
                }
            }
            compo
        },
    );
}

/// Visit all expression in this component and sub components
///
/// Does not recurse in the expression itself
pub fn visit_all_expressions(
    component: &Component,
    mut vis: impl FnMut(&mut Expression, &dyn Fn() -> Type),
) {
    visit_all_expressions_dyn(component, &mut vis)
}

fn visit_all_expressions_dyn(
    component: &Component,
    vis: &mut dyn FnMut(&mut Expression, &dyn Fn() -> Type),
) {
    recurse_elem_including_sub_components_dyn(component, &Weak::new(), &mut |elem, parent_compo| {
        visit_element_expressions(elem, |expr, _, ty| vis(expr, ty));
        let compo = elem.borrow().enclosing_component.clone();
        if !Weak::ptr_eq(parent_compo, &compo) {
            let compo = compo.upgrade().unwrap();
            for o in compo.optimized_elements.borrow().iter() {
                visit_element_expressions(&o.element, |expr, _, ty| vis(expr, ty));
            }
        }
        compo
    })
}

#[derive(Clone, Debug, derive_more::Deref)]
pub struct ExportedName {
    #[deref]
    pub name: SmolStr, // normalized
    pub name_ident: SyntaxNode,
}

impl ExportedName {
    pub fn original_name(&self) -> SmolStr {
        self.name_ident
            .child_token(parser::SyntaxKind::Identifier)
            .map(|n| n.to_smolstr())
            .unwrap_or_else(|| self.name.clone())
    }

    pub fn from_export_specifier(
        export_specifier: &syntax_nodes::ExportSpecifier,
    ) -> (SmolStr, ExportedName) {
        let internal_name =
            parser::identifier_text(&export_specifier.ExportIdentifier()).unwrap_or_default();

        let (name, name_ident): (SmolStr, SyntaxNode) = export_specifier
            .ExportName()
            .and_then(|ident| {
                parser::identifier_text(&ident).map(|text| (text, ident.clone().into()))
            })
            .unwrap_or_else(|| (internal_name.clone(), export_specifier.ExportIdentifier().into()));
        (internal_name, ExportedName { name, name_ident })
    }
}

#[derive(Default, Debug, derive_more::Deref)]
pub struct Exports {
    #[deref]
    components_or_types: Vec<(ExportedName, Either<Rc<Component>, Type>)>,
}

impl Exports {
    pub fn from_node(
        doc: &syntax_nodes::Document,
        inner_components: &[Rc<Component>],
        type_registry: &TypeRegister,
        diag: &mut BuildDiagnostics,
    ) -> Self {
        let resolve_export_to_inner_component_or_import =
            |internal_name: &str, internal_name_node: &dyn Spanned, diag: &mut BuildDiagnostics| {
                if let Ok(ElementType::Component(c)) = type_registry.lookup_element(internal_name) {
                    Some(Either::Left(c))
                } else if let ty @ Type::Struct { .. } | ty @ Type::Enumeration(_) =
                    type_registry.lookup(internal_name)
                {
                    Some(Either::Right(ty))
                } else if type_registry.lookup_element(internal_name).is_ok()
                    || type_registry.lookup(internal_name) != Type::Invalid
                {
                    diag.push_error(
                        format!("Cannot export '{internal_name}' because it is not a component",),
                        internal_name_node,
                    );
                    None
                } else {
                    diag.push_error(format!("'{internal_name}' not found",), internal_name_node);
                    None
                }
            };

        // Collect all exports from the three sources, then sort once (O(n log n))
        // instead of insertion sort (O(n²))
        let mut exports_with_duplicates: Vec<(ExportedName, Either<Rc<Component>, Type>)> =
            Vec::new();

        // Source 1: ExportSpecifiers
        exports_with_duplicates.extend(
            doc.ExportsList()
                // re-export are handled in the TypeLoader::load_dependencies_recursively_impl
                .filter(|exports| exports.ExportModule().is_none())
                .flat_map(|exports| exports.ExportSpecifier())
                .filter_map(|export_specifier| {
                    let (internal_name, exported_name) =
                        ExportedName::from_export_specifier(&export_specifier);
                    Some((
                        exported_name,
                        resolve_export_to_inner_component_or_import(
                            &internal_name,
                            &export_specifier.ExportIdentifier(),
                            diag,
                        )?,
                    ))
                }),
        );

        // Source 2: Exported components
        exports_with_duplicates.extend(
            doc.ExportsList().flat_map(|exports| exports.Component()).filter_map(|component| {
                let name_ident: SyntaxNode = component.DeclaredIdentifier().into();
                let name =
                    parser::identifier_text(&component.DeclaredIdentifier()).unwrap_or_else(|| {
                        debug_assert!(diag.has_errors());
                        SmolStr::default()
                    });

                let compo_or_type =
                    resolve_export_to_inner_component_or_import(&name, &name_ident, diag)?;

                Some((ExportedName { name, name_ident }, compo_or_type))
            }),
        );

        // Source 3: Exported structs and enums
        exports_with_duplicates.extend(
            doc.ExportsList()
                .flat_map(|exports| {
                    exports
                        .StructDeclaration()
                        .map(|st| st.DeclaredIdentifier())
                        .chain(exports.EnumDeclaration().map(|en| en.DeclaredIdentifier()))
                })
                .filter_map(|name_ident| {
                    let name = parser::identifier_text(&name_ident).unwrap_or_else(|| {
                        debug_assert!(diag.has_errors());
                        SmolStr::default()
                    });

                    let name_ident = name_ident.into();

                    let compo_or_type =
                        resolve_export_to_inner_component_or_import(&name, &name_ident, diag)?;

                    Some((ExportedName { name, name_ident }, compo_or_type))
                }),
        );

        exports_with_duplicates.sort_by(|(a, _), (b, _)| a.name.cmp(&b.name));

        let mut sorted_deduped_exports = Vec::with_capacity(exports_with_duplicates.len());
        let mut it = exports_with_duplicates.into_iter().peekable();
        while let Some((exported_name, compo_or_type)) = it.next() {
            let mut warning_issued_on_first_occurrence = false;

            // Skip over duplicates and issue warnings
            while it.peek().map(|(name, _)| &name.name) == Some(&exported_name.name) {
                let message = format!("Duplicated export '{}'", exported_name.name);

                if !warning_issued_on_first_occurrence {
                    diag.push_error(message.clone(), &exported_name.name_ident);
                    warning_issued_on_first_occurrence = true;
                }

                let duplicate_loc = it.next().unwrap().0.name_ident;
                diag.push_error(message.clone(), &duplicate_loc);
            }

            sorted_deduped_exports.push((exported_name, compo_or_type));
        }

        if let Some(last_compo) = inner_components.last() {
            let name = last_compo.id.clone();
            if last_compo.is_global() {
                if sorted_deduped_exports.is_empty() {
                    diag.push_warning("Global singleton is implicitly marked for export. This is deprecated and it should be explicitly exported".into(), &last_compo.node.as_ref().map(|n| n.to_source_location()));
                    sorted_deduped_exports.push((
                        ExportedName { name, name_ident: doc.clone().into() },
                        Either::Left(last_compo.clone()),
                    ))
                }
            } else if !sorted_deduped_exports
                .iter()
                .any(|e| e.1.as_ref().left().is_some_and(|c| !c.is_global()))
            {
                diag.push_warning("Component is implicitly marked for export. This is deprecated and it should be explicitly exported".into(), &last_compo.node.as_ref().map(|n| n.to_source_location()));
                let insert_pos = sorted_deduped_exports
                    .partition_point(|(existing_export, _)| existing_export.name <= name);
                sorted_deduped_exports.insert(
                    insert_pos,
                    (
                        ExportedName { name, name_ident: doc.clone().into() },
                        Either::Left(last_compo.clone()),
                    ),
                )
            }
        }
        Self { components_or_types: sorted_deduped_exports }
    }

    pub fn add_reexports(
        &mut self,
        other_exports: impl IntoIterator<Item = (ExportedName, Either<Rc<Component>, Type>)>,
        diag: &mut BuildDiagnostics,
    ) {
        for export in other_exports {
            match self.components_or_types.binary_search_by(|entry| entry.0.cmp(&export.0)) {
                Ok(_) => {
                    diag.push_warning(
                        format!(
                            "'{}' is already exported in this file; it will not be re-exported",
                            *export.0
                        ),
                        &export.0.name_ident,
                    );
                }
                Err(insert_pos) => {
                    self.components_or_types.insert(insert_pos, export);
                }
            }
        }
    }

    pub fn find(&self, name: &str) -> Option<Either<Rc<Component>, Type>> {
        self.components_or_types
            .binary_search_by(|(exported_name, _)| exported_name.as_str().cmp(name))
            .ok()
            .map(|index| self.components_or_types[index].1.clone())
    }

    /// The types exported under a name other than their own, as (declared name, export name).
    pub fn named_type_aliases(&self) -> Vec<(SmolStr, SmolStr)> {
        self.iter()
            .filter_map(|(exported, item)| match item {
                Either::Right(ty) => match ty {
                    Type::Struct(s) if s.node().is_some() => match &s.name {
                        StructName::User { name, .. } => {
                            Some((name.clone(), exported.name.clone()))
                        }
                        _ => None,
                    },
                    Type::Enumeration(en) => Some((en.name.clone(), exported.name.clone())),
                    _ => None,
                },
                _ => None,
            })
            .filter(|(original, alias)| original != alias)
            .collect()
    }

    pub fn retain(
        &mut self,
        func: impl FnMut(&mut (ExportedName, Either<Rc<Component>, Type>)) -> bool,
    ) {
        self.components_or_types.retain_mut(func)
    }

    pub(crate) fn snapshot(&self, snapshotter: &mut crate::typeloader::Snapshotter) -> Self {
        let components_or_types = self
            .components_or_types
            .iter()
            .map(|(en, either)| {
                let en = en.clone();
                let either = match either {
                    itertools::Either::Left(l) => itertools::Either::Left({
                        Weak::upgrade(&snapshotter.use_component(l))
                            .expect("Component should cleanly upgrade here")
                    }),
                    itertools::Either::Right(r) => itertools::Either::Right(r.clone()),
                };
                (en, either)
            })
            .collect();

        Self { components_or_types }
    }
}

impl std::iter::IntoIterator for Exports {
    type Item = (ExportedName, Either<Rc<Component>, Type>);

    type IntoIter = std::vec::IntoIter<Self::Item>;

    fn into_iter(self) -> Self::IntoIter {
        self.components_or_types.into_iter()
    }
}

/// Re-declare constrained layout info on an injected wrapper.
///
/// Forward an existing function when the child has one. A builtin root may depend
/// on width without a synthetic function, so rebuild its implicit vertical info
/// with the wrapper's width parameter.
fn forward_layout_info_with_constraint(new_root: &ElementRc, old_root: &ElementRc) {
    let width = Expression::FunctionParameterReference { index: 0, ty: Type::LogicalLength };
    let body = if let Some(nr) = old_root.borrow().inherited_layout_info_v_with_constraint() {
        Some(Expression::FunctionCall {
            function: Callable::Function(NamedReference::new(old_root, nr.name().clone())),
            arguments: vec![width],
            source_location: None,
        })
    } else if old_root.borrow().is_builtin_height_for_width() {
        crate::layout::implicit_layout_info_call(
            old_root,
            Orientation::Vertical,
            crate::layout::BuiltinFilter::All,
            Some(width),
        )
    } else {
        None
    };
    if let Some(body) = body {
        crate::passes::lower_layout::synthesize_layoutinfo_v_with_constraint_on(
            new_root,
            old_root.borrow().to_source_location(),
            body,
        );
    }
}

/// This function replace the root element of a repeated element. the previous root becomes the only
/// child of the new root element.
/// Note that no reference to the base component must exist outside of repeated_element.base_type
pub fn inject_element_as_repeated_element(repeated_element: &ElementRc, new_root: ElementRc) {
    let component = repeated_element.borrow().base_type.as_component().clone();
    // Since we're going to replace the repeated element's component, we need to assert that
    // outside this function no strong reference exists to it. Then we can unwrap and
    // replace the root element.
    debug_assert_eq!(Rc::strong_count(&component), 2);
    let old_root = &component.root_element;

    adjust_geometry_for_injected_parent(&new_root, old_root);

    // Any elements with a weak reference to the repeater's component will need fixing later.
    let mut elements_with_enclosing_component_reference = Vec::new();
    recurse_elem(old_root, &(), &mut |element: &ElementRc, _| {
        if let Some(enclosing_component) = element.borrow().enclosing_component.upgrade()
            && Rc::ptr_eq(&enclosing_component, &component)
        {
            elements_with_enclosing_component_reference.push(element.clone());
        }
    });
    elements_with_enclosing_component_reference
        .extend(component.optimized_elements.borrow().iter().map(|o| o.element.clone()));
    elements_with_enclosing_component_reference.push(new_root.clone());

    new_root.borrow_mut().child_of_layout =
        std::mem::replace(&mut old_root.borrow_mut().child_of_layout, false);
    // The injected parent becomes the repeated element, so it takes over the grid cell role.
    new_root.borrow_mut().grid_layout_cell = old_root.borrow_mut().grid_layout_cell.take();
    // Likewise it takes over the flexbox cell role, so the flex item-info accessor is
    // generated on the wrapper the layout actually calls it on.
    if old_root.borrow().child_of_flexbox {
        new_root.borrow_mut().child_of_flexbox = true;
    }
    new_root.borrow_mut().parent_box_layout_orientation =
        old_root.borrow().parent_box_layout_orientation;
    // The item-info accessors read the per-item layout properties from the repeated
    // root (now the wrapper). Link them to the inner element that still carries the
    // bindings (and the layout's captured references keeping them alive), rather
    // than moving them, which would leave those references dangling.
    for prop in ["layout-order", "cross-axis-self-alignment"].iter() {
        if old_root.borrow().binding(prop).is_some() {
            new_root.borrow_mut().set_binding(
                SmolStr::new_static(prop),
                BindingExpression::new_two_way(
                    NamedReference::new(old_root, SmolStr::new_static(prop)).into(),
                ),
            );
        }
    }
    // Resolved through the accessor: the wrapper has no height binding of its
    // own, so it must inherit the choice the wrapped flex made.
    let layout_info_prop = {
        let old = old_root.borrow();
        old.effective_layout_info_prop(Orientation::Horizontal)
            .cloned()
            .zip(old.effective_layout_info_prop(Orientation::Vertical).cloned())
    }
    .or_else(|| {
        // generate the layout_info_prop that forward to the implicit layout for that item
        let li_v = crate::layout::create_new_prop(
            &new_root,
            SmolStr::new_static("layoutinfo-v"),
            crate::typeregister::layout_info_type().into(),
        );
        let li_h = crate::layout::create_new_prop(
            &new_root,
            SmolStr::new_static("layoutinfo-h"),
            crate::typeregister::layout_info_type().into(),
        );
        let expr_h = crate::layout::implicit_layout_info_call(
            old_root,
            Orientation::Horizontal,
            crate::layout::BuiltinFilter::All,
            None,
        )
        .unwrap();
        let expr_v = crate::layout::implicit_layout_info_call(
            old_root,
            Orientation::Vertical,
            crate::layout::BuiltinFilter::All,
            None,
        )
        .unwrap();
        let expr_v =
            BindingExpression::new_with_span(expr_v, old_root.borrow().to_source_location());
        li_v.element().borrow_mut().set_binding(li_v.name().clone(), expr_v);
        let expr_h =
            BindingExpression::new_with_span(expr_h, old_root.borrow().to_source_location());
        li_h.element().borrow_mut().set_binding(li_h.name().clone(), expr_h);
        Some((li_h.clone(), li_v.clone()))
    });
    new_root.borrow_mut().layout_info_prop = layout_info_prop;
    forward_layout_info_with_constraint(&new_root, old_root);

    // Replace the repeated component's element with our shadow element. That requires a bit of reference counting
    // surgery and relies on nobody having a strong reference left to the component, which we take out of the Rc.
    drop(std::mem::take(&mut repeated_element.borrow_mut().base_type));

    debug_assert_eq!(Rc::strong_count(&component), 1);

    let mut component = Rc::try_unwrap(component).expect("internal compiler error: more than one strong reference left to repeated component when lowering shadow properties");

    let old_root = std::mem::replace(&mut component.root_element, new_root.clone());
    new_root.borrow_mut().children.push(old_root);

    let component = Rc::new(component);
    repeated_element.borrow_mut().base_type = ElementType::Component(component.clone());

    for elem in elements_with_enclosing_component_reference {
        elem.borrow_mut().enclosing_component = Rc::downgrade(&component);
    }
}

/// Make the geometry of the `injected_parent` that of the old_elem. And the old_elem
/// will cover the `injected_parent`
pub fn adjust_geometry_for_injected_parent(injected_parent: &ElementRc, old_elem: &ElementRc) {
    let mut injected_parent_mut = injected_parent.borrow_mut();
    injected_parent_mut.set_binding(
        "z".into(),
        BindingExpression::new_two_way(
            NamedReference::new(old_elem, SmolStr::new_static("z")).into(),
        ),
    );
    // (should be removed by const propagation in the llr)
    injected_parent_mut.property_declarations.insert(
        "dummy".into(),
        PropertyDeclaration {
            property_type: Type::LogicalLength,
            synthesized: true,
            ..Default::default()
        },
    );
    let mut old_elem_mut = old_elem.borrow_mut();
    injected_parent_mut.default_fill_parent = std::mem::take(&mut old_elem_mut.default_fill_parent);
    injected_parent_mut.geometry_props.clone_from(&old_elem_mut.geometry_props);
    // The injected element takes the old element's place among the z-sorted siblings
    injected_parent_mut.z_order = old_elem_mut.z_order.take();
    drop(injected_parent_mut);
    old_elem_mut.geometry_props.as_mut().unwrap().x =
        NamedReference::new(injected_parent, SmolStr::new_static("dummy"));
    old_elem_mut.geometry_props.as_mut().unwrap().y =
        NamedReference::new(injected_parent, SmolStr::new_static("dummy"));
}
