// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

use super::{EvaluationContext, EvaluationScope, Expression, ParentScope};
use crate::langtype::Type;
use crate::native_class::NativeClass;
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::cell::{Cell, RefCell};
use derive_more::{From, Into};
use smol_str::SmolStr;
#[cfg(feature = "std")]
use std::collections::HashMap;
use typed_index_collections::TiVec;

#[derive(Debug, Clone, Copy, Into, From, Hash, PartialEq, Eq, PartialOrd, Ord)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct PropertyIdx(usize);
#[derive(Debug, Clone, Copy, Into, From, Hash, PartialEq, Eq, PartialOrd, Ord)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct FunctionIdx(usize);
#[derive(Debug, Clone, Copy, Into, From, Hash, PartialEq, Eq, PartialOrd, Ord)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct CallbackIdx(usize);
#[derive(Debug, Clone, Copy, Into, From, Hash, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct SubComponentIdx(usize);
#[derive(Debug, Clone, Copy, Into, From, Hash, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct GlobalIdx(usize);
#[derive(Debug, Clone, Copy, Into, From, Hash, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct PublicComponentIdx(usize);
#[derive(Debug, Clone, Copy, Into, From, Hash, PartialEq, Eq, PartialOrd, Ord)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct SubComponentInstanceIdx(usize);
#[derive(Debug, Clone, Copy, Into, From, Hash, PartialEq, Eq, PartialOrd, Ord)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ItemInstanceIdx(usize);
#[derive(Debug, Clone, Copy, Into, From, Hash, PartialEq, Eq, PartialOrd, Ord)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct RepeatedElementIdx(usize);
#[derive(Debug, Clone, Copy, Into, From, Hash, PartialEq, Eq, PartialOrd, Ord)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct TimerIdx(usize);
#[derive(Debug, Clone, Copy, Into, From, Hash, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct GridLayoutChildIdx(usize);

/// Describes one child in a repeated Row template.
/// Used by code generators to handle any number of interleaved static children and
/// inner repeaters within a repeated Row in a GridLayout.
#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum RowChildTemplateInfo {
    /// A static child. `child_index` is an index into `SubComponent::grid_layout_children`.
    Static { child_index: GridLayoutChildIdx },
    /// An inner repeated child.
    Repeated {
        repeater_index: RepeatedElementIdx,
        /// Whether this child's width comes from the grid's horizontal cache,
        /// so `layout_item_info(Vertical, ..)` may measure it at that width
        /// through `SubComponent::grid_row_child_cross_width`. False for a
        /// child that is not height-for-width (nothing to re-measure) or that
        /// has a fixed width (the grid never assigns it one).
        measure_at_cross_width: bool,
    },
}

/// Returns `true` if the optional template list contains at least one inner repeater.
pub fn has_inner_repeaters(templates: &Option<Vec<RowChildTemplateInfo>>) -> bool {
    templates
        .as_ref()
        .is_some_and(|t| t.iter().any(|e| matches!(e, RowChildTemplateInfo::Repeated { .. })))
}

/// Count the static children in a template list.
pub fn static_child_count(templates: &[RowChildTemplateInfo]) -> usize {
    templates.iter().filter(|e| matches!(e, RowChildTemplateInfo::Static { .. })).count()
}

#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct LayoutRepeatedElement {
    pub repeater_index: RepeatedElementIdx,
    /// Template of children for a repeated Row (statics and inner repeaters in declaration order).
    /// `None` means a single child per repeater entry (no Row with multiple children).
    pub row_child_templates: Option<Vec<RowChildTemplateInfo>>,
    /// GridLayout vertical pass only: reads this cell's solved column width out
    /// of the grid's horizontal cache, once per instance with
    /// `GRID_MEASURE_REPEATER_INDEX_LOCAL` bound to the instance index. The
    /// generated code measures each instance through
    /// `layout_item_info_at_cross_width` at that width, so a height-for-width
    /// instance wraps like an equivalent static cell. `None` everywhere else.
    pub cross_width: Option<Expression>,
}

#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct GridLayoutRepeatedElement {
    pub new_row: bool,
    pub repeater_index: RepeatedElementIdx,
    /// Template of children for a repeated Row (statics and inner repeaters in declaration order).
    /// `None` means a single child per repeater entry (no Row with multiple children).
    pub row_child_templates: Option<Vec<RowChildTemplateInfo>>,
}

impl PropertyIdx {
    pub const REPEATER_DATA: Self = Self(0);
    pub const REPEATER_INDEX: Self = Self(1);
}

/// Layout info (constraints) for a direct child of a repeated Row in a GridLayout.
/// Used to generate `layout_item_info` which returns layout info for a specific child.
#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct GridLayoutChildLayoutInfo {
    pub layout_info_h: MutExpression,
    pub layout_info_v: MutExpression,
}

#[derive(Debug, Clone, derive_more::Deref, derive_more::DerefMut)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct MutExpression(RefCell<Expression>);

impl From<Expression> for MutExpression {
    fn from(e: Expression) -> Self {
        Self(e.into())
    }
}

impl MutExpression {
    pub fn ty(&self, ctx: &dyn super::TypeResolutionContext) -> Type {
        self.0.borrow().ty(ctx)
    }
}

#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum Animation {
    /// The expression is a Struct with the animation fields
    Static(Expression),
    Transition(Expression),
}

/// How a property binding should be installed at runtime.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum BindingKind {
    /// A constant expression — can be evaluated once with `set`.
    Constant,
    /// A normal binding — install with `set_binding`.
    Normal,
    /// A state binding — the expression returns `i32` (the state index)
    /// but the property stores a `StateInfo` struct. Install with
    /// `set_state_binding` which tracks `previous_state` and `change_time`.
    State,
}

#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct BindingExpression {
    pub expression: MutExpression,
    pub animation: Option<Animation>,
    pub kind: BindingKind,

    /// The amount of time this binding is used.
    /// Only valid after the [`count_property_use`](super::optim_passes::count_property_use) pass.
    pub use_count: Cell<usize>,
}

#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct GlobalComponent {
    pub name: SmolStr,
    pub properties: TiVec<PropertyIdx, Property>,
    pub callbacks: TiVec<CallbackIdx, Callback>,
    pub functions: TiVec<FunctionIdx, Function>,
    /// One entry per property
    pub init_values: BTreeMap<LocalMemberIndex, BindingExpression>,
    // maps property to its changed callback
    pub change_callbacks: BTreeMap<PropertyIdx, MutExpression>,
    pub const_properties: TiVec<PropertyIdx, bool>,
    pub public_properties: PublicProperties,
    pub private_properties: PrivateProperties,
    /// true if we should expose the global in the generated API
    pub exported: bool,
    /// The extra names under which this component should be accessible
    /// if it is exported several time.
    pub aliases: Vec<SmolStr>,
    /// True when this is a built-in global that does not need to be generated
    pub is_builtin: bool,
    /// True if this component is imported from an external library
    pub from_library: bool,
    /// Analysis for each properties
    #[cfg_attr(feature = "serde", serde(skip))]
    pub prop_analysis: TiVec<PropertyIdx, crate::property_analysis::PropertyAnalysis>,
}

impl GlobalComponent {
    pub fn must_generate(&self) -> bool {
        !self.from_library
            && (self.exported
                || !self.functions.is_empty()
                || self.properties.iter().any(|p| p.use_count.get() > 0)
                || self.callbacks.iter().any(|c| c.use_count.get() > 0))
    }
}

#[derive(Clone, Debug, Hash, PartialEq, Eq, From, PartialOrd, Ord)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum LocalMemberIndex {
    #[from]
    Property(PropertyIdx),
    #[from]
    Function(FunctionIdx),
    #[from]
    Callback(CallbackIdx),
    /// A `Timer` in [`SubComponent::timers`].
    /// Only valid as the argument of a `RestartTimer` builtin function call.
    #[from]
    Timer(TimerIdx),
    #[from]
    Repeater(RepeatedElementIdx),
    Native {
        item_index: ItemInstanceIdx,
        prop_name: SmolStr,
        /// Disambiguates rtti property bindings from rtti callback handlers.
        /// Lowering resolves this from the element's declared property type;
        /// the code generators and the interpreter dispatch on it rather than
        /// probing the rtti tables by name.
        kind: NativeMemberKind,
    },
}

#[derive(Copy, Clone, Debug, Hash, PartialEq, Eq, PartialOrd, Ord)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum NativeMemberKind {
    /// A regular `Property` on the native item (`TouchArea.pressed`,
    /// `Rectangle.background`, etc.).
    Property,
    /// A `Callback` on the native item (`TouchArea.clicked`,
    /// `Window.close-requested`).
    Callback,
}
impl LocalMemberIndex {
    pub fn property(&self) -> Option<PropertyIdx> {
        if let LocalMemberIndex::Property(p) = self { Some(*p) } else { None }
    }
}

/// A reference to a property, callback, or function, in the context of a SubComponent
#[derive(Clone, Debug, Hash, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum MemberReference {
    /// The property or callback is withing a global
    Global { global_index: GlobalIdx, member: LocalMemberIndex },

    /// A member of the source instance referenced by a repeated collection view.
    Repeated {
        parent_level: usize,
        sub_component_path: Vec<SubComponentInstanceIdx>,
        sub_component: SubComponentIdx,
        local_reference: LocalMemberReference,
    },

    /// The reference is relative to the current SubComponent
    Relative {
        /// Go up so many level to reach the parent
        parent_level: usize,
        local_reference: LocalMemberReference,
    },
}
impl MemberReference {
    /// this is only valid for relative local reference
    #[track_caller]
    pub fn local(&self) -> LocalMemberReference {
        match self {
            MemberReference::Relative { parent_level: 0, local_reference, .. } => {
                local_reference.clone()
            }
            _ => panic!("not a local reference"),
        }
    }

    pub fn is_function(&self) -> bool {
        matches!(
            self,
            MemberReference::Global { member: LocalMemberIndex::Function(..), .. }
                | MemberReference::Relative {
                    local_reference: LocalMemberReference {
                        reference: LocalMemberIndex::Function(..),
                        ..
                    },
                    ..
                }
                | MemberReference::Repeated {
                    local_reference: LocalMemberReference {
                        reference: LocalMemberIndex::Function(..),
                        ..
                    },
                    ..
                }
        )
    }
}

impl From<LocalMemberReference> for MemberReference {
    fn from(local_reference: LocalMemberReference) -> Self {
        MemberReference::Relative { parent_level: 0, local_reference }
    }
}

/// A reference to something within an ItemTree
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct LocalMemberReference {
    pub sub_component_path: Vec<SubComponentInstanceIdx>,
    pub reference: LocalMemberIndex,
}

impl<T: Into<LocalMemberIndex>> From<T> for LocalMemberReference {
    fn from(reference: T) -> Self {
        Self { sub_component_path: Vec::new(), reference: reference.into() }
    }
}

#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct TwoWayBinding {
    pub prop1: MemberReference,
    pub prop2: MemberReference,
    /// `Some` when the binding targets a model row. `prop2` is then the
    /// `model_data` property of the enclosing `for`'s body sub-component,
    /// and this index is the `model_index` property in the same sub-component.
    pub is_model: Option<PropertyIdx>,
    /// Field path applied to `prop2`, when `prop2` is a struct.
    pub field_access: Vec<SmolStr>,
}

/// Resolved view of a model two-way binding, used by code generators to
/// avoid re-deriving the parent walk and the data/index/repeater references.
pub struct ResolvedModelTwoWayBinding<'a> {
    /// Number of `parent` hops up to the body sub-component.
    pub parent_level: usize,
    pub body_sub_component: SubComponentIdx,
    pub data_prop: PropertyIdx,
    /// Type of `data_prop`, i.e. the starting type of [`TwoWayBinding::field_access`].
    pub data_prop_ty: &'a Type,
    pub index_prop: PropertyIdx,
    pub parent_sub_component: SubComponentIdx,
    pub repeater_index: RepeatedElementIdx,
}

impl TwoWayBinding {
    /// Resolve the parent walk and the data/index/repeater references of a
    /// model two-way binding. Returns `None` for regular property bindings.
    pub fn resolve_model<'a, T>(
        &self,
        ctx: &EvaluationContext<'a, T>,
    ) -> Option<ResolvedModelTwoWayBinding<'a>> {
        let index_prop = self.is_model?;
        let MemberReference::Relative { parent_level, local_reference } = &self.prop2 else {
            unreachable!("model two-way binding's prop2 is always a Relative reference")
        };
        debug_assert!(local_reference.sub_component_path.is_empty());
        let LocalMemberIndex::Property(data_prop) = local_reference.reference else {
            unreachable!("model two-way binding's prop2 always references a property")
        };
        let super::EvaluationScope::SubComponent(mut sc, mut par) = ctx.current_scope else {
            unreachable!("model two-way binding cannot be in a global")
        };
        for _ in 0..*parent_level {
            let x = par.expect("parent_level should be valid");
            par = x.parent;
            sc = x.sub_component;
        }
        let par = par.expect("repeated item_tree must have a parent");
        let data_prop_ty = &ctx.compilation_unit.sub_components[sc].properties[data_prop].ty;
        Some(ResolvedModelTwoWayBinding {
            parent_level: *parent_level,
            body_sub_component: sc,
            data_prop,
            data_prop_ty,
            index_prop,
            parent_sub_component: par.sub_component,
            repeater_index: par.repeater_index.expect("repeated parent has a repeater_index"),
        })
    }
}

#[derive(Debug, Default, Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Property {
    pub name: SmolStr,
    pub ty: Type,
    /// The amount of time this property is used of another property
    /// This property is only valid after the [`count_property_use`](super::optim_passes::count_property_use) pass
    pub use_count: Cell<usize>,
}

/// One entry of [`SubComponent::testable_properties`]:
/// a property declared on an element, under its source name,
/// with the reference to read its value in the sub-component's scope.
#[derive(Debug, Clone)]
pub struct TestableProperty {
    pub name: SmolStr,
    pub ty: Type,
    pub prop: MemberReference,
}

#[derive(Debug, Default, Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Callback {
    pub name: SmolStr,
    pub ret_ty: Type,
    pub args: Vec<Type>,

    /// The Type::Callback
    /// (This shouldn't be needed but it is because we call property_ty that returns a &Type)
    pub ty: Type,

    /// Same as for Property::use_count
    pub use_count: Cell<usize>,

    /// Whether this callback needs a change tracker `Property<()>` so that
    /// setting a new handler from native code triggers re-evaluation of
    /// property bindings that invoke this callback.
    pub needs_tracker: bool,
}

#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Function {
    pub name: SmolStr,
    pub ret_ty: Type,
    pub args: Vec<Type>,
    pub code: MutExpression,
    /// The number of times this function is called.
    /// Only valid after the [`count_property_use`](super::optim_passes::count_property_use) pass.
    pub use_count: Cell<usize>,
}

#[derive(Debug, Clone)]
/// The property references might be either in the parent context, or in the
/// repeated's component context
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ListViewInfo {
    pub content_y: MemberReference,
    /// `None` when the user explicitly sets `content-height` on the ListView;
    /// `Some` when the ListView computes it from the content.
    pub content_height: Option<MemberReference>,
    /// `None` when the user explicitly sets `content-width` on the ListView;
    /// `Some` when the ListView computes it from the content.
    pub content_width: Option<MemberReference>,
    /// The ListView's inner visible height (not counting eventual scrollbar)
    pub listview_height: MemberReference,
    /// The ListView's inner visible width (not counting eventual scrollbar)
    pub listview_width: MemberReference,

    // In the repeated component context
    pub prop_y: MemberReference,
    // In the repeated component context
    pub prop_height: MemberReference,
}

#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct RepeatedElement {
    pub model: MutExpression,
    /// Within the sub_tree's root component. None for `if`
    pub index_prop: Option<PropertyIdx>,
    /// Within the sub_tree's root component. None for `if`
    pub data_prop: Option<PropertyIdx>,
    /// The z of each instance, evaluated in the context of the repeated component.
    /// When set, the instances are expanded and sorted individually among the
    /// siblings of the repeated element during item tree traversal.
    pub dynamic_z: Option<MemberReference>,
    pub sub_tree: ItemTree,
    /// The index of the item node in the parent tree
    pub index_in_tree: u32,

    pub listview: Option<ListViewInfo>,

    /// Access through this in case of the element being a `is_component_placeholder`
    pub container_item_index: Option<ItemInstanceIdx>,
}

#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ComponentContainerElement {
    /// The index of the `ComponentContainer` in the enclosing components `item_tree` array
    pub component_container_item_tree_index: u32,
    /// The index of the `ComponentContainer` item in the enclosing components `items` array
    pub component_container_items_index: ItemInstanceIdx,
    /// The index to a dynamic tree node where the component is supposed to be embedded at
    pub component_placeholder_item_tree_index: u32,
}

#[derive(Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Item {
    #[cfg_attr(feature = "serde", serde(with = "crate::llr::serialize::native_class"))]
    pub ty: Arc<NativeClass>,
    pub name: SmolStr,
    /// Index in the item tree array
    pub index_in_tree: u32,
}

impl core::fmt::Debug for Item {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Item")
            .field("ty", &self.ty.class_name)
            .field("name", &self.name)
            .field("index_in_tree", &self.index_in_tree)
            .finish()
    }
}

#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct TreeNode {
    pub sub_component_path: Vec<SubComponentInstanceIdx>,
    /// Either an index in the items, or the local dynamic index for repeater or component container
    pub item_index: either::Either<ItemInstanceIdx, u32>,
    pub children: Vec<TreeNode>,
    pub is_accessible: bool,
    /// If set, this node's children have dynamic z-ordering.
    /// Each entry corresponds to a child (by index) and gives its z value.
    /// The code generator will evaluate these on every children visit and sort the
    /// children accordingly.
    pub z_sort_order_property: Option<Vec<ZSource>>,
}

/// The z value of a child in a dynamically z-ordered parent
#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum ZSource {
    /// The z value of the child. The expression must be side-effect free and only
    /// reference globals or properties of the item tree root's sub-component
    /// (never a parent item tree).
    Expression(MutExpression),
    /// The child is a repeated element whose instances are expanded and sorted
    /// individually, each by its own z value. The repeater is the matching child
    /// node (`parent.children[child_offset]`, a `DynamicTree` node).
    RepeaterInstances,
}

impl TreeNode {
    fn children_count(&self) -> usize {
        let mut count = self.children.len();
        for c in &self.children {
            count += c.children_count();
        }
        count
    }

    /// Visit this, and the children.
    /// `children_offset` must be set to `1` for the root
    pub fn visit_in_array<'a>(
        &'a self,
        visitor: &mut dyn FnMut(
            &'a TreeNode,
            /*children_offset: */ usize,
            /*parent_index: */ usize,
        ),
    ) {
        visitor(self, 1, 0);
        visit_in_array_recursive(self, 1, 0, visitor);

        fn visit_in_array_recursive<'a>(
            node: &'a TreeNode,
            children_offset: usize,
            current_index: usize,
            visitor: &mut dyn FnMut(&'a TreeNode, usize, usize),
        ) {
            let mut offset = children_offset + node.children.len();
            for c in &node.children {
                visitor(c, offset, current_index);
                offset += c.children_count();
            }

            let mut offset = children_offset + node.children.len();
            for (i, c) in node.children.iter().enumerate() {
                visit_in_array_recursive(c, offset, children_offset + i, visitor);
                offset += c.children_count();
            }
        }
    }
}

#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct CollectionSource {
    pub parent_level: usize,
    pub repeater_index: RepeatedElementIdx,
    pub sub_component: SubComponentIdx,
}

#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct SubComponent {
    pub name: SmolStr,
    pub collection_source: Option<CollectionSource>,
    pub properties: TiVec<PropertyIdx, Property>,
    pub callbacks: TiVec<CallbackIdx, Callback>,
    pub functions: TiVec<FunctionIdx, Function>,
    pub items: TiVec<ItemInstanceIdx, Item>,
    pub repeated: TiVec<RepeatedElementIdx, RepeatedElement>,
    pub component_containers: Vec<ComponentContainerElement>,
    pub sub_windows: Vec<SubWindow>,
    /// The MenuItem trees. The index is stored in a Expression::NumberLiteral in the arguments of BuiltinFunction::ShowPopupMenu and BuiltinFunction::SetupMenuBar
    pub menu_item_trees: Vec<ItemTree>,
    pub timers: TiVec<TimerIdx, Timer>,
    pub sub_components: TiVec<SubComponentInstanceIdx, SubComponentInstance>,
    /// The initial value or binding for properties.
    /// This is ordered in the order they must be set.
    pub property_init: Vec<(MemberReference, BindingExpression)>,
    /// Set up for the whole item tree before any `init_code` runs, so that the changes `init_code` makes are reported.
    pub change_callbacks: Vec<(MemberReference, MutExpression)>,
    /// The animation for properties which are animated
    pub animations: BTreeMap<LocalMemberReference, Expression>,
    /// The two way bindings that map the first property to the second wih optional field access
    pub two_way_bindings: Vec<TwoWayBinding>,
    pub const_properties: Vec<LocalMemberReference>,
    /// Code run at the start of the constructor, before the property initialization.
    /// Custom font registration uses this, so fonts are ready before a property needs them.
    pub pre_init_code: Vec<MutExpression>,
    /// Code that is run in the sub component constructor, after property initializations
    pub init_code: Vec<MutExpression>,

    /// For each node, an expression that returns a `{x: length, y: length, width: length, height: length}`
    pub geometries: Vec<Option<MutExpression>>,

    pub layout_info_h: MutExpression,
    pub layout_info_v: MutExpression,
    pub child_of_layout: bool,
    pub grid_layout_input_for_repeated: Option<MutExpression>,
    /// Expression that builds a FlexboxLayoutItemInfo for a repeated element in a FlexboxLayout.
    /// Contains property references to cross-axis-self-alignment and layout-order.
    pub flexbox_layout_item_info_for_repeated: Option<MutExpression>,
    /// The root's `cross-axis-self-alignment` for a repeated element in a box
    /// layout, returned by the generated `layout_item_info` for the given
    /// (cross-axis) orientation only, so the main-axis cache stays independent
    /// of it. The cross-axis layout-info pass shares that accessor and so also
    /// evaluates it, unlike static cells (`box_layout_info_ortho` ignores it).
    pub cross_axis_self_alignment_for_repeated:
        Option<(crate::expression_types::Orientation, MutExpression)>,
    /// The root's `layout-order` for a repeated element in a box layout,
    /// returned by the generated `layout_item_info` for the given (main-axis)
    /// orientation only, so the cross-axis cache stays independent of it. The
    /// main-axis layout-info pass shares that accessor and so also evaluates
    /// it, unlike static cells (`box_layout_info` ignores the field).
    pub layout_order_for_repeated: Option<(crate::expression_types::Orientation, MutExpression)>,
    /// Vertical `LayoutInfo` for a repeated element, computed with a width
    /// constraint (its preferred width) so a height-for-width instance in a
    /// column FlexboxLayout doesn't read `self.width` and recurse through the
    /// parent flex cache. `Some` only when the element carries a
    /// `layoutinfo-v-with-constraint`. See `flexbox_layout_item_info`.
    pub layout_info_v_constrained_for_repeated: Option<MutExpression>,
    /// Same as `layout_info_v_constrained_for_repeated`, but measured at the
    /// width passed in the `cross_width` local instead of the preferred
    /// width. Drives the generated `flexbox_layout_item_info_at_cross_width` method,
    /// which a column FlexboxLayout calls with its real container width so a
    /// repeated cell wraps to the same height as an equivalent static cell.
    pub layout_info_v_at_cross_width_for_repeated: Option<MutExpression>,
    /// GridLayout repeated Row only: reads the solved column width of the child
    /// at `GRID_MEASURE_CHILD_INDEX_LOCAL` out of the grid's horizontal cache.
    /// `layout_item_info(Vertical, Some(i))` measures an inner repeated child at
    /// that width, so it wraps like a static one — which reads its own width
    /// through its geometry binding. A Row child's cache slot is addressed by
    /// its flattened index, so this one expression serves every child; which
    /// children it applies to is `RowChildTemplateInfo::Repeated`'s
    /// `measure_at_cross_width`. `Some` when at least one of them sets it.
    pub grid_row_child_cross_width: Option<MutExpression>,
    /// True when this is a repeated Row in a GridLayout, meaning layout_item_info
    /// needs to be able to return layout info for individual children
    pub is_repeated_row: bool,
    /// The list of direct grid layout children for a repeated Row.
    /// Used to generate `layout_item_info` which returns layout info for a specific child.
    pub grid_layout_children: TiVec<GridLayoutChildIdx, GridLayoutChildLayoutInfo>,
    /// For repeated Rows with children: template of children in declaration order
    /// (statics and inner repeaters). Used by code generators to produce
    /// `grid_layout_input_data` and `layout_item_info`.
    pub row_child_templates: Option<Vec<RowChildTemplateInfo>>,

    /// Maps (item_index, property) to an expression
    pub accessible_prop: BTreeMap<(u32, String), MutExpression>,

    /// Maps item index to a list of encoded element infos of the element  (type name, qualified ids).
    #[cfg_attr(feature = "serde", serde(skip))]
    pub element_infos: BTreeMap<u32, String>,

    /// Maps item index to the `@testable` properties declared on the element and its base
    /// components, for debug-info introspection.
    /// [`count_property_use`](super::optim_passes::count_property_use) reads every entry,
    /// so a listed property and its binding survive even when nothing else reads them.
    /// Populated only when `CompilerConfiguration::debug_info` is set;
    /// see `ItemTreeVTable::element_testable_property_value`.
    #[cfg_attr(feature = "serde", serde(skip))]
    pub testable_properties: BTreeMap<u32, Vec<TestableProperty>>,

    #[cfg(feature = "std")]
    #[cfg_attr(feature = "serde", serde(skip))]
    pub prop_analysis: HashMap<MemberReference, PropAnalysis>,

    /// Populated when `CompilerConfiguration::debug_info` is set.
    /// The interpreter uses it for highlighting and live preview.
    #[cfg(feature = "std")]
    #[cfg_attr(feature = "serde", serde(skip))]
    pub debug_info: Option<super::debug_info::SubComponentDebugInfo>,
}

#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct SubWindow {
    pub item_tree: ItemTree,
    pub kind: SubWindowKind,
}

#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum SubWindowKind {
    Popup { position: MutExpression, is_tooltip: bool },
}

#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct PopupMenu {
    pub item_tree: ItemTree,
    pub sub_menu: MemberReference,
    pub activated: MemberReference,
    pub close: MemberReference,
    pub entries: MemberReference,
}

#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Timer {
    pub interval: MutExpression,
    pub running: MutExpression,
    pub triggered: MutExpression,
}

#[derive(Debug, Clone)]
pub struct PropAnalysis {
    /// Index in SubComponent::property_init for this property
    pub property_init: Option<usize>,
    pub analysis: crate::property_analysis::PropertyAnalysis,
}

impl SubComponent {
    /// total count of repeater, including in sub components
    pub fn repeater_count(&self, cu: &CompilationUnit) -> u32 {
        let mut count = (self.repeated.len() + self.component_containers.len()) as u32;
        for x in self.sub_components.iter() {
            count += cu.sub_components[x.ty].repeater_count(cu);
        }
        count
    }

    /// Whether `pred` holds for this sub-component or any sub-component nested in it
    pub fn any_in_tree(&self, cu: &CompilationUnit, pred: &dyn Fn(&SubComponent) -> bool) -> bool {
        pred(self)
            || self.sub_components.iter().any(|x| cu.sub_components[x.ty].any_in_tree(cu, pred))
    }

    pub fn has_repeaters(&self, cu: &CompilationUnit) -> bool {
        self.any_in_tree(cu, &|sc| !sc.repeated.is_empty() || !sc.component_containers.is_empty())
    }

    pub fn has_accessibility(&self, cu: &CompilationUnit) -> bool {
        self.any_in_tree(cu, &|sc| !sc.accessible_prop.is_empty())
    }

    pub fn has_element_infos(&self, cu: &CompilationUnit) -> bool {
        cu.has_debug_info && self.any_in_tree(cu, &|sc| !sc.element_infos.is_empty())
    }

    pub fn has_testable_properties(&self, cu: &CompilationUnit) -> bool {
        cu.has_debug_info && self.any_in_tree(cu, &|sc| !sc.testable_properties.is_empty())
    }

    pub fn needs_user_init(&self, cu: &CompilationUnit) -> bool {
        self.any_in_tree(cu, &|sc| {
            !sc.init_code.is_empty()
                || !sc.timers.is_empty()
                || sc.collection_source.is_some()
                || sc
                    .two_way_bindings
                    .iter()
                    .any(|binding| matches!(binding.prop2, MemberReference::Repeated { .. }))
        })
    }

    pub fn needs_change_trackers_init(&self, cu: &CompilationUnit) -> bool {
        self.any_in_tree(cu, &|sc| !sc.change_callbacks.is_empty())
    }

    /// total count of items, including in sub components
    pub fn child_item_count(&self, cu: &CompilationUnit) -> u32 {
        let mut count = self.items.len() as u32;
        for x in self.sub_components.iter() {
            count += cu.sub_components[x.ty].child_item_count(cu);
        }
        count
    }
}

#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct SubComponentInstance {
    pub ty: SubComponentIdx,
    pub name: SmolStr,
    pub index_in_tree: u32,
    pub index_of_first_child_in_tree: u32,
    pub repeater_offset: u32,
}

#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ItemTree {
    pub root: SubComponentIdx,
    pub tree: TreeNode,
}

/// What top-level role an exported component plays. Drives whether the
/// generated public API is `slint::Window`-shaped (a `ComponentHandle` impl
/// with `show`/`hide`/`run`/`window`) or something else.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum TopLevelComponentType {
    Window,
    SystemTrayIcon,
}

#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct PublicComponent {
    pub public_properties: PublicProperties,
    pub private_properties: PrivateProperties,
    pub item_tree: ItemTree,
    pub name: SmolStr,
    pub top_level_type: TopLevelComponentType,
}

/// One name the generated module exposes for a declared type (or a component alias):
/// its own name, a renamed export, or a name kept only for backward compatibility.
#[derive(Debug, Clone)]
pub struct TypeExport {
    /// The name users write.
    pub exported_name: SmolStr,
    /// The generated declaration it points at. Equal to `exported_name` for a type
    /// re-exported under its own name.
    pub internal_name: SmolStr,
    /// When set, `exported_name` warns on use: the type is not part of the public API,
    /// or was renamed on export.
    pub deprecated: bool,
}

impl TypeExport {
    /// True when the type is exposed under a name other than its own — a renamed export,
    /// or the pre-rename name kept for compatibility. False for a type re-exported under
    /// its own name.
    pub fn is_alias(&self) -> bool {
        self.exported_name != self.internal_name
    }

    /// The message shown when `exported_name` is used, or `None` when it is not deprecated.
    /// Shared by the generators so the wording stays identical across languages.
    pub fn deprecation_note(&self) -> Option<String> {
        self.deprecated.then(|| {
            if self.is_alias() {
                format!(
                    "`{0}` was renamed to `{1}` on export. Use `{1}`.",
                    self.exported_name, self.internal_name
                )
            } else {
                format!(
                    "`{}` is not part of the public API. Re-export it from your main .slint file to make it public.",
                    self.exported_name
                )
            }
        })
    }
}

#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct CompilationUnit {
    pub public_components: TiVec<PublicComponentIdx, PublicComponent>,
    /// Storage for all sub-components
    pub sub_components: TiVec<SubComponentIdx, SubComponent>,
    /// The sub-components that are not item-tree root
    pub used_sub_components: Vec<SubComponentIdx>,
    pub globals: TiVec<GlobalIdx, GlobalComponent>,
    pub popup_menu: Option<PopupMenu>,
    #[cfg_attr(feature = "serde", serde(skip))]
    pub has_debug_info: bool,
    /// Every name the generated module re-exports for a declared type, plus the
    /// renamed `export { Original as Alias }` aliases of components. Types renamed to
    /// resolve a same-name collision are absent: they were never public. (Global
    /// aliases are on [`GlobalComponent::aliases`].)
    #[cfg_attr(feature = "serde", serde(skip))]
    pub type_exports: Vec<TypeExport>,
    pub translations: Option<crate::translations::Translations>,
    /// Embedded resources referenced by this compilation unit after LLR optimization passes prune
    /// unused entries. Indices here are remapped and differ from
    /// [`crate::object_tree::Document::embedded_file_resources`], which `slint-sc` and depfile
    /// generation continue to use.
    #[cfg_attr(feature = "serde", serde(skip))]
    pub embedded_file_resources: TiVec<
        crate::embedded_resources::EmbeddedResourcesIdx,
        crate::embedded_resources::EmbeddedResources,
    >,
}

// The code generators may run on another thread, so the LLR must not reference the object tree.
const _: () = {
    const fn assert_send<T: Send>() {}
    assert_send::<CompilationUnit>();
};

impl CompilationUnit {
    pub fn needs_window_adapter(&self) -> bool {
        self.public_components.iter().any(|p| p.top_level_type == TopLevelComponentType::Window)
            || self.popup_menu.is_some()
    }

    pub fn for_each_sub_components<'a>(
        &'a self,
        visitor: &mut dyn FnMut(SubComponentIdx, &'a SubComponent, &EvaluationContext<'_>),
    ) {
        fn visit_component<'a>(
            root: &'a CompilationUnit,
            c: SubComponentIdx,
            visitor: &mut dyn FnMut(SubComponentIdx, &'a SubComponent, &EvaluationContext<'_>),
            parent: Option<&ParentScope<'_>>,
        ) {
            let ctx = EvaluationContext::new_sub_component(root, c, (), parent);
            let sc = &root.sub_components[c];
            visitor(c, sc, &ctx);
            for (idx, r) in sc.repeated.iter_enumerated() {
                visit_component(
                    root,
                    r.sub_tree.root,
                    visitor,
                    Some(&ParentScope::new(&ctx, Some(idx))),
                );
            }
            for sub_window in &sc.sub_windows {
                visit_component(
                    root,
                    sub_window.item_tree.root,
                    visitor,
                    Some(&ParentScope::new(&ctx, None)),
                );
            }
            for menu_tree in &sc.menu_item_trees {
                visit_component(root, menu_tree.root, visitor, Some(&ParentScope::new(&ctx, None)));
            }
        }
        for c in &self.used_sub_components {
            visit_component(self, *c, visitor, None);
        }
        for p in &self.public_components {
            visit_component(self, p.item_tree.root, visitor, None);
        }
        if let Some(p) = &self.popup_menu {
            visit_component(self, p.item_tree.root, visitor, None);
        }
    }

    pub fn for_each_expression<'a>(
        &'a self,
        visitor: &mut dyn FnMut(&'a super::MutExpression, &EvaluationContext<'_>),
    ) {
        self.for_each_sub_components(&mut |_, sc, ctx| {
            for e in &sc.pre_init_code {
                visitor(e, ctx);
            }
            for e in &sc.init_code {
                visitor(e, ctx);
            }
            for (_, e) in &sc.property_init {
                visitor(&e.expression, ctx);
            }
            visitor(&sc.layout_info_h, ctx);
            visitor(&sc.layout_info_v, ctx);
            if let Some(e) = &sc.grid_layout_input_for_repeated {
                visitor(e, ctx);
            }
            if let Some(e) = &sc.flexbox_layout_item_info_for_repeated {
                visitor(e, ctx);
            }
            if let Some((_, e)) = &sc.cross_axis_self_alignment_for_repeated {
                visitor(e, ctx);
            }
            if let Some((_, e)) = &sc.layout_order_for_repeated {
                visitor(e, ctx);
            }
            if let Some(e) = &sc.layout_info_v_constrained_for_repeated {
                visitor(e, ctx);
            }
            if let Some(e) = &sc.layout_info_v_at_cross_width_for_repeated {
                visitor(e, ctx);
            }
            if let Some(e) = &sc.grid_row_child_cross_width {
                visitor(e, ctx);
            }
            for e in sc.accessible_prop.values() {
                visitor(e, ctx);
            }
            for i in sc.geometries.iter().flatten() {
                visitor(i, ctx);
            }
            for (_, e) in sc.change_callbacks.iter() {
                visitor(e, ctx);
            }
            for child in &sc.grid_layout_children {
                visitor(&child.layout_info_h, ctx);
                visitor(&child.layout_info_v, ctx);
            }
            for r in sc.repeated.iter() {
                visitor(&r.model, ctx);
            }
            for t in sc.timers.iter() {
                visitor(&t.interval, ctx);
                visitor(&t.running, ctx);
                visitor(&t.triggered, ctx);
            }
            if let EvaluationScope::SubComponent(idx, _) = ctx.current_scope {
                // A parent-less context, so the inliner only rewrites the
                // `parent_level == 0` references of a body. It may then leave a use
                // count higher than needed, which only keeps a property alive.
                let fn_ctx = EvaluationContext::new_sub_component(self, idx, (), None);
                visit_function_bodies(&sc.functions, &fn_ctx, visitor);
            }
            // Popup positions are intentionally not visited: they are evaluated in a
            // nested context, so inlining into them would corrupt the parent levels
            // of their property references.
        });
        for (idx, g) in self.globals.iter_enumerated() {
            let ctx = EvaluationContext::new_global(self, idx, ());
            for e in g.init_values.values() {
                visitor(&e.expression, &ctx)
            }
            for e in g.change_callbacks.values() {
                visitor(e, &ctx)
            }
            visit_function_bodies(&g.functions, &ctx, visitor);
        }
        self.for_each_z_order_expression(visitor);
    }

    /// Visit the z-order expressions of all item tree nodes.
    /// The context passed to the visitor is the one of the item tree's root sub-component,
    /// which is the frame the expressions are resolved in.
    pub fn for_each_z_order_expression<'a>(
        &'a self,
        visitor: &mut dyn FnMut(&'a MutExpression, &EvaluationContext<'_>),
    ) {
        fn visit_tree<'a>(
            node: &'a TreeNode,
            ctx: &EvaluationContext<'_>,
            visitor: &mut dyn FnMut(&'a MutExpression, &EvaluationContext<'_>),
        ) {
            for e in node.z_sort_order_property.iter().flatten() {
                if let ZSource::Expression(e) = e {
                    visitor(e, ctx);
                }
            }
            for child in &node.children {
                visit_tree(child, ctx, visitor);
            }
        }
        // Every item tree, by its root sub-component
        let mut trees: TiVec<SubComponentIdx, Option<&TreeNode>> =
            self.sub_components.iter().map(|_| None).collect();
        for c in &self.public_components {
            trees[c.item_tree.root] = Some(&c.item_tree.tree);
        }
        if let Some(p) = &self.popup_menu {
            trees[p.item_tree.root] = Some(&p.item_tree.tree);
        }
        for sc in self.sub_components.iter() {
            for r in &sc.repeated {
                trees[r.sub_tree.root] = Some(&r.sub_tree.tree);
            }
            for p in &sc.sub_windows {
                trees[p.item_tree.root] = Some(&p.item_tree.tree);
            }
        }
        // Visit with the context from `for_each_sub_components` because it has the
        // repeater parent scopes set up, which is needed to resolve expressions that
        // are inlined into the z expressions
        self.for_each_sub_components(&mut |idx, _, ctx| {
            if let Some(tree) = trees[idx] {
                visit_tree(tree, ctx, visitor);
            }
        });
    }
}

/// Visit the body of each reachable function in `ctx` (which must have no parents,
/// see [`CompilationUnit::for_each_expression`]) with `argument_types` set.
///
/// Only functions with a non-zero use count: `count_property_use` visits exactly
/// those bodies, so visiting an unreachable one would inline references it never
/// counted and underflow the use counts.
fn visit_function_bodies<'a>(
    functions: &'a TiVec<FunctionIdx, Function>,
    ctx: &EvaluationContext<'a>,
    visitor: &mut dyn FnMut(&'a super::MutExpression, &EvaluationContext<'_>),
) {
    for f in functions {
        if f.use_count.get() > 0 {
            let mut fn_ctx = ctx.clone();
            fn_ctx.argument_types = &f.args;
            visitor(&f.code, &fn_ctx);
        }
    }
}

/// Depending on the type, this can also be a Callback or a Function
#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct PublicProperty {
    /// The identifier as written in the `.slint` source, preserving any
    /// hyphens and the original casing. The interpreter's public API
    /// returns this form in the property list so that callers see the same
    /// name they wrote.
    pub display_name: SmolStr,
    pub ty: Type,
    pub prop: MemberReference,
    pub visibility: crate::native_class::PropertyVisibility,
}

impl PublicProperty {
    pub fn read_only(&self) -> bool {
        self.visibility == crate::native_class::PropertyVisibility::Output
    }
}
/// Public properties of a component or global, keyed by the normalized
/// identifier (underscores). Iteration order is by sorted key.
pub type PublicProperties = BTreeMap<SmolStr, PublicProperty>;
pub type PrivateProperties = Vec<(SmolStr, Type)>;
