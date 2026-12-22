// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

//! Datastructures used to represent layouts in the compiler

use crate::builtin_functions::BuiltinFunction;
use crate::diagnostics::{BuildDiagnostics, DiagnosticLevel, Spanned};
use crate::element_type::{ElementType, PropertyLookupMode, PropertyLookupResult};
use crate::expression_tree::*;
use crate::expression_types::{Orientation, Unit};
use crate::langtype::Type;
use crate::object_tree::{Component, Element, ElementRc, PropertyDeclaration};

use smol_str::{SmolStr, ToSmolStr};

use std::cell::RefCell;
use std::rc::{Rc, Weak};

/// Number of slots a cell occupies in a box layout cache: position and size.
pub const BOX_LAYOUT_CACHE_ENTRIES_PER_CELL: usize = 2;

#[derive(Clone, Debug, Copy, Eq, PartialEq, Default)]
pub enum FlexboxLayoutDirection {
    /// Items are laid out in rows (horizontal primary axis)
    #[default]
    Row,
    /// Items are laid out in rows in reverse order (horizontal primary axis, right to left)
    RowReverse,
    /// Items are laid out in columns (vertical primary axis)
    Column,
    /// Items are laid out in columns in reverse order (vertical primary axis, bottom to top)
    ColumnReverse,
}

/// Relationship between a queried orientation and a FlexboxLayout's direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlexboxAxisRelation {
    /// The queried orientation is the main axis (e.g., Horizontal for a Row flex)
    MainAxis,
    /// The queried orientation is the cross axis (e.g., Vertical for a Row flex)
    CrossAxis,
    /// The flex direction is not known at compile time
    Unknown,
}

#[derive(Clone, Debug, derive_more::From)]
pub enum Layout {
    GridLayout(GridLayout),
    BoxLayout(BoxLayout),
    FlexboxLayout(FlexboxLayout),
}

/// The layout that a builtin layout element, such as `HorizontalLayout`, lays out its children with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LayoutKind {
    Grid,
    Box(Orientation),
    Flexbox,
}

impl LayoutKind {
    /// Returns the kind of the builtin element `name`, or `None` if it isn't a layout.
    pub fn from_builtin_name(name: &str) -> Option<Self> {
        match name {
            "GridLayout" => Some(Self::Grid),
            "HorizontalLayout" => Some(Self::Box(Orientation::Horizontal)),
            "VerticalLayout" => Some(Self::Box(Orientation::Vertical)),
            "FlexboxLayout" => Some(Self::Flexbox),
            _ => None,
        }
    }
}

impl Layout {
    /// Call the visitor for each NamedReference stored in the layout
    pub fn visit_named_references(&mut self, visitor: &mut dyn FnMut(&mut NamedReference)) {
        match self {
            Layout::GridLayout(grid) => grid.visit_named_references(visitor),
            Layout::BoxLayout(l) => l.visit_named_references(visitor),
            Layout::FlexboxLayout(l) => l.visit_named_references(visitor),
        }
    }
}

/// An Item in the layout tree
#[derive(Debug, Default, Clone)]
pub struct LayoutItem {
    pub element: ElementRc,
    pub constraints: LayoutConstraints,
    /// The `cross-axis-self-alignment` property, if set.
    /// Used by box layouts and FlexboxLayout; always `None` in a GridLayout.
    pub cross_axis_self_alignment: Option<NamedReference>,
    /// The `layout-order` property, if set.
    /// Used by box layouts and FlexboxLayout; always `None` in a GridLayout.
    pub layout_order: Option<NamedReference>,
}

/// A child within a repeated Row in a GridLayout.
/// Can be either a static item or a nested repeater (`for y in model: ...`).
#[derive(Debug, Clone)]
pub enum RowChildTemplate {
    Static(LayoutItem),
    Repeated {
        item: LayoutItem,
        /// The repeated element (the `for y in ...` element inside the Row)
        repeated_element: ElementRc,
    },
}

impl RowChildTemplate {
    pub fn layout_item(&self) -> &LayoutItem {
        match self {
            RowChildTemplate::Static(item) => item,
            RowChildTemplate::Repeated { item, .. } => item,
        }
    }

    pub fn layout_item_mut(&mut self) -> &mut LayoutItem {
        match self {
            RowChildTemplate::Static(item) => item,
            RowChildTemplate::Repeated { item, .. } => item,
        }
    }

    pub fn repeated_element(&self) -> Option<&ElementRc> {
        match self {
            RowChildTemplate::Static(_) => None,
            RowChildTemplate::Repeated { repeated_element, .. } => Some(repeated_element),
        }
    }

    pub fn is_repeated(&self) -> bool {
        self.repeated_element().is_some()
    }
}

impl LayoutItem {
    pub fn rect(&self) -> LayoutRect {
        let p = |unresolved_name: &str| {
            let PropertyLookupResult { resolved_name, property_type, .. } = self
                .element
                .borrow()
                .lookup_property(unresolved_name, PropertyLookupMode::ComponentLocal);
            if property_type == Type::LogicalLength {
                Some(NamedReference::new(&self.element, resolved_name.to_smolstr()))
            } else {
                None
            }
        };
        LayoutRect {
            x_reference: p("x"),
            y_reference: p("y"),
            width_reference: if !self.constraints.fixed_width { p("width") } else { None },
            height_reference: if !self.constraints.fixed_height { p("height") } else { None },
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct LayoutRect {
    pub width_reference: Option<NamedReference>,
    pub height_reference: Option<NamedReference>,
    pub x_reference: Option<NamedReference>,
    pub y_reference: Option<NamedReference>,
}

impl LayoutRect {
    pub fn install_on_element(element: &ElementRc) -> Self {
        let install_prop =
            |name: &'static str| Some(NamedReference::new(element, SmolStr::new_static(name)));

        Self {
            x_reference: install_prop("x"),
            y_reference: install_prop("y"),
            width_reference: install_prop("width"),
            height_reference: install_prop("height"),
        }
    }

    fn visit_named_references(&mut self, mut visitor: &mut dyn FnMut(&mut NamedReference)) {
        self.width_reference.as_mut().map(&mut visitor);
        self.height_reference.as_mut().map(&mut visitor);
        self.x_reference.as_mut().map(&mut visitor);
        self.y_reference.as_mut().map(&mut visitor);
    }

    pub fn size_reference(&self, orientation: Orientation) -> Option<&NamedReference> {
        match orientation {
            Orientation::Horizontal => self.width_reference.as_ref(),
            Orientation::Vertical => self.height_reference.as_ref(),
        }
    }
}

#[derive(Debug, Default, Clone)]
pub struct LayoutConstraints {
    pub min_width: Option<NamedReference>,
    pub max_width: Option<NamedReference>,
    pub min_height: Option<NamedReference>,
    pub max_height: Option<NamedReference>,
    pub preferred_width: Option<NamedReference>,
    pub preferred_height: Option<NamedReference>,
    pub horizontal_stretch: Option<NamedReference>,
    pub vertical_stretch: Option<NamedReference>,
    pub fixed_width: bool,
    pub fixed_height: bool,
    /// For each constraint, whether it is set directly on the element (an
    /// override) rather than inherited from a base component. Inherited layout
    /// constraints are already baked into an element's own `layoutinfo-*`, so a
    /// parent layout that measured the cell through its layout-info must not
    /// re-apply them (double-count / height-for-width loop); locally-set ones
    /// must be applied. See [`Self::to_apply`].
    pub local: LayoutConstraintLocality,
}

/// Which [`LayoutConstraints`] are set directly on the element (depth 0) rather
/// than inherited from a base component.
#[derive(Debug, Default, Clone)]
pub struct LayoutConstraintLocality {
    pub min_width: bool,
    pub max_width: bool,
    pub min_height: bool,
    pub max_height: bool,
    pub preferred_width: bool,
    pub preferred_height: bool,
    pub horizontal_stretch: bool,
    pub vertical_stretch: bool,
}

/// The [`LayoutConstraints`] fields along one orientation.
pub struct OrientationConstraints<'a> {
    pub min: &'a Option<NamedReference>,
    pub max: &'a Option<NamedReference>,
    pub preferred: &'a Option<NamedReference>,
    pub stretch: &'a Option<NamedReference>,
    /// The size is set by an explicit `width`/`height` binding.
    pub fixed: bool,
}

impl LayoutConstraints {
    /// Build the constraints for the given element.
    ///
    /// When `diag` is `Some`, a redundant size constraint (e.g. both `width` and `min-width`) is
    /// reported at the given level; pass `None` to compute the constraints without reporting (e.g.
    /// when another pass owns that diagnostic).
    pub fn new(
        element: &ElementRc,
        diag: Option<(&mut BuildDiagnostics, DiagnosticLevel)>,
    ) -> Self {
        Self::build(element, diag, MergedFixedSize::Constrains)
    }

    /// Builds the constraints, with `fixed_size` deciding whether a `width`/`height`
    /// binding also becomes a min/max constraint.
    ///
    /// `diag` reports a redundant size constraint, as in [`Self::new`]; a caller that
    /// builds the same element's constraints several times passes `None`, so that a
    /// conflict isn't reported that many times.
    pub(crate) fn build(
        element: &ElementRc,
        mut diag: Option<(&mut BuildDiagnostics, DiagnosticLevel)>,
        fixed_size: MergedFixedSize,
    ) -> Self {
        let fixed_size_is_constraint = fixed_size == MergedFixedSize::Constrains;
        let width_constrains = fixed_size_is_constraint && is_local_binding(element, "width");
        let height_constrains = fixed_size_is_constraint && is_local_binding(element, "height");
        let mut constraints = Self {
            min_width: binding_reference(element, "min-width"),
            max_width: binding_reference(element, "max-width"),
            min_height: binding_reference(element, "min-height"),
            max_height: binding_reference(element, "max-height"),
            preferred_width: binding_reference(element, "preferred-width"),
            preferred_height: binding_reference(element, "preferred-height"),
            horizontal_stretch: binding_reference(element, "horizontal-stretch"),
            vertical_stretch: binding_reference(element, "vertical-stretch"),
            fixed_width: false,
            fixed_height: false,
            local: LayoutConstraintLocality {
                // Under `MergedFixedSize::Constrains`, min/max-{width,height} may be
                // derived from a local fixed `width`/`height` binding (see below),
                // which is just as local an override as an explicit min/max constraint.
                min_width: is_local_binding(element, "min-width") || width_constrains,
                max_width: is_local_binding(element, "max-width") || width_constrains,
                min_height: is_local_binding(element, "min-height") || height_constrains,
                max_height: is_local_binding(element, "max-height") || height_constrains,
                preferred_width: is_local_binding(element, "preferred-width"),
                preferred_height: is_local_binding(element, "preferred-height"),
                horizontal_stretch: is_local_binding(element, "horizontal-stretch"),
                vertical_stretch: is_local_binding(element, "vertical-stretch"),
            },
        };
        let mut apply_size_constraint =
            |prop: &'static str,
             binding: &BindingExpression,
             enclosing1: &Weak<Component>,
             depth,
             op: &mut Option<NamedReference>| {
                if let Some(other_prop) = op {
                    find_binding(
                        &other_prop.element(),
                        other_prop.name(),
                        |old, enclosing2, d2| {
                            if let Some((diag, level)) = &mut diag
                                && Weak::ptr_eq(enclosing1, enclosing2)
                                && old.priority.saturating_add(d2)
                                    <= binding.priority.saturating_add(depth)
                            {
                                diag.push_diagnostic_with_span(
                                    format!(
                                        "Cannot specify both '{prop}' and '{}'",
                                        other_prop.name()
                                    ),
                                    binding.to_source_location(),
                                    *level,
                                );
                            }
                        },
                    );
                }
                *op = Some(NamedReference::new(element, SmolStr::new_static(prop)))
            };
        find_binding(element, "height", |s, enclosing, depth| {
            constraints.fixed_height = true;
            if fixed_size_is_constraint {
                apply_size_constraint("height", s, enclosing, depth, &mut constraints.min_height);
                apply_size_constraint("height", s, enclosing, depth, &mut constraints.max_height);
            }
        });
        find_binding(element, "width", |s, enclosing, depth| {
            constraints.fixed_width = true;
            if !fixed_size_is_constraint {
                return;
            }
            if s.expression.ty() == Type::Percent {
                apply_size_constraint("width", s, enclosing, depth, &mut constraints.min_width);
            } else {
                apply_size_constraint("width", s, enclosing, depth, &mut constraints.min_width);
                apply_size_constraint("width", s, enclosing, depth, &mut constraints.max_width);
            }
        });

        constraints
    }

    pub fn has_explicit_restrictions(&self, orientation: Orientation) -> bool {
        match orientation {
            Orientation::Horizontal => {
                self.min_width.is_some()
                    || self.max_width.is_some()
                    || self.preferred_width.is_some()
                    || self.horizontal_stretch.is_some()
            }
            Orientation::Vertical => {
                self.min_height.is_some()
                    || self.max_height.is_some()
                    || self.preferred_height.is_some()
                    || self.vertical_stretch.is_some()
            }
        }
    }

    /// The constraints a parent layout should apply on top of a cell's measured
    /// layout-info for `orientation`. Native items (whose layout-info doesn't
    /// merge their constraints) keep everything. For elements whose `layoutinfo-*`
    /// already includes their intrinsic constraints, only locally-set overrides
    /// are kept — inherited constraints are already in the measured value, and
    /// re-reading them unconstrained can reintroduce a height-for-width loop.
    pub fn to_apply(&self, element: &ElementRc, orientation: Orientation) -> Self {
        if !element.borrow().layout_info_includes_own_constraints(orientation) {
            return self.clone();
        }
        let mut c = self.clone();
        match orientation {
            Orientation::Horizontal => {
                if !self.local.min_width {
                    c.min_width = None;
                }
                if !self.local.max_width {
                    c.max_width = None;
                }
                if !self.local.preferred_width {
                    c.preferred_width = None;
                }
                if !self.local.horizontal_stretch {
                    c.horizontal_stretch = None;
                }
            }
            Orientation::Vertical => {
                if !self.local.min_height {
                    c.min_height = None;
                }
                if !self.local.max_height {
                    c.max_height = None;
                }
                if !self.local.preferred_height {
                    c.preferred_height = None;
                }
                if !self.local.vertical_stretch {
                    c.vertical_stretch = None;
                }
            }
        }
        c
    }

    pub fn for_orientation(&self, orientation: Orientation) -> OrientationConstraints<'_> {
        match orientation {
            Orientation::Horizontal => OrientationConstraints {
                min: &self.min_width,
                max: &self.max_width,
                preferred: &self.preferred_width,
                stretch: &self.horizontal_stretch,
                fixed: self.fixed_width,
            },
            Orientation::Vertical => OrientationConstraints {
                min: &self.min_height,
                max: &self.max_height,
                preferred: &self.preferred_height,
                stretch: &self.vertical_stretch,
                fixed: self.fixed_height,
            },
        }
    }

    // Iterate over the constraint with a reference to a property, and the corresponding member in the i_slint_core::layout::LayoutInfo struct
    pub fn for_each_restrictions(
        &self,
        orientation: Orientation,
    ) -> impl Iterator<Item = (&NamedReference, &'static str)> {
        let c = self.for_orientation(orientation);
        std::iter::empty()
            .chain(c.min.as_ref().map(|x| {
                if Expression::PropertyReference(x.clone()).ty() != Type::Percent {
                    (x, "min")
                } else {
                    (x, "min_percent")
                }
            }))
            .chain(c.max.as_ref().map(|x| {
                if Expression::PropertyReference(x.clone()).ty() != Type::Percent {
                    (x, "max")
                } else {
                    (x, "max_percent")
                }
            }))
            .chain(c.preferred.as_ref().map(|x| (x, "preferred")))
            .chain(c.stretch.as_ref().map(|x| (x, "stretch")))
    }

    pub fn visit_named_references(&mut self, visitor: &mut dyn FnMut(&mut NamedReference)) {
        if let Some(e) = self.max_width.as_mut() {
            visitor(&mut *e);
        }
        if let Some(e) = self.min_width.as_mut() {
            visitor(&mut *e);
        }
        if let Some(e) = self.max_height.as_mut() {
            visitor(&mut *e);
        }
        if let Some(e) = self.min_height.as_mut() {
            visitor(&mut *e);
        }
        if let Some(e) = self.preferred_width.as_mut() {
            visitor(&mut *e);
        }
        if let Some(e) = self.preferred_height.as_mut() {
            visitor(&mut *e);
        }
        if let Some(e) = self.horizontal_stretch.as_mut() {
            visitor(&mut *e);
        }
        if let Some(e) = self.vertical_stretch.as_mut() {
            visitor(&mut *e);
        }
    }
}

#[derive(Debug, Clone)]
pub enum RowColExpr {
    Named(NamedReference),
    Literal(u16),
    Auto,
}

#[derive(Debug, Clone)]
pub struct GridLayoutCell {
    pub new_row: bool,
    pub col_expr: RowColExpr,
    pub row_expr: RowColExpr,
    pub colspan_expr: RowColExpr,
    pub rowspan_expr: RowColExpr,
    pub child_items: Option<Vec<RowChildTemplate>>, // for repeated rows
}

impl GridLayoutCell {
    pub fn visit_named_references(&mut self, visitor: &mut dyn FnMut(&mut NamedReference)) {
        if let RowColExpr::Named(ref mut e) = self.col_expr {
            visitor(e);
        }
        if let RowColExpr::Named(ref mut e) = self.row_expr {
            visitor(e);
        }
        if let RowColExpr::Named(ref mut e) = self.colspan_expr {
            visitor(e);
        }
        if let RowColExpr::Named(ref mut e) = self.rowspan_expr {
            visitor(e);
        }
        if let Some(children) = &mut self.child_items {
            for child in children {
                child.layout_item_mut().constraints.visit_named_references(visitor);
            }
        }
    }
}

/// An element in a GridLayout
#[derive(Debug, Clone)]
pub struct GridLayoutElement {
    /// `Rc<RefCell<GridLayoutCell>>` because shared with the repeated component's element
    pub cell: Rc<RefCell<GridLayoutCell>>,
    pub item: LayoutItem,
}

impl GridLayoutElement {
    pub fn span(&self, orientation: Orientation) -> RowColExpr {
        let cell = self.cell.borrow();
        match orientation {
            Orientation::Horizontal => cell.colspan_expr.clone(),
            Orientation::Vertical => cell.rowspan_expr.clone(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Padding {
    pub left: Option<NamedReference>,
    pub right: Option<NamedReference>,
    pub top: Option<NamedReference>,
    pub bottom: Option<NamedReference>,
}

impl Padding {
    fn visit_named_references(&mut self, visitor: &mut dyn FnMut(&mut NamedReference)) {
        if let Some(e) = self.left.as_mut() {
            visitor(&mut *e)
        }
        if let Some(e) = self.right.as_mut() {
            visitor(&mut *e)
        }
        if let Some(e) = self.top.as_mut() {
            visitor(&mut *e)
        }
        if let Some(e) = self.bottom.as_mut() {
            visitor(&mut *e)
        }
    }

    // Return reference to the begin and end padding for a given orientation
    pub fn begin_end(&self, o: Orientation) -> (Option<&NamedReference>, Option<&NamedReference>) {
        match o {
            Orientation::Horizontal => (self.left.as_ref(), self.right.as_ref()),
            Orientation::Vertical => (self.top.as_ref(), self.bottom.as_ref()),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Spacing {
    pub horizontal: Option<NamedReference>,
    pub vertical: Option<NamedReference>,
}

impl Spacing {
    fn visit_named_references(&mut self, visitor: &mut dyn FnMut(&mut NamedReference)) {
        if let Some(e) = self.horizontal.as_mut() {
            visitor(&mut *e);
        }
        if let Some(e) = self.vertical.as_mut() {
            visitor(&mut *e);
        }
    }

    pub fn orientation(&self, o: Orientation) -> Option<&NamedReference> {
        match o {
            Orientation::Horizontal => self.horizontal.as_ref(),
            Orientation::Vertical => self.vertical.as_ref(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct LayoutGeometry {
    pub rect: LayoutRect,
    pub spacing: Spacing,
    pub alignment: Option<NamedReference>,
    pub padding: Padding,
}

impl LayoutGeometry {
    pub fn visit_named_references(&mut self, visitor: &mut dyn FnMut(&mut NamedReference)) {
        self.rect.visit_named_references(visitor);
        if let Some(e) = self.alignment.as_mut() {
            visitor(&mut *e)
        }
        self.spacing.visit_named_references(visitor);
        self.padding.visit_named_references(visitor);
    }

    pub fn new(layout_element: &ElementRc) -> Self {
        let spacing_ref = || set_property_reference(layout_element, "spacing");
        let alignment = set_property_reference(layout_element, "alignment");
        let padding_ref = || set_property_reference(layout_element, "padding");

        let padding = Padding {
            left: set_property_reference(layout_element, "padding-left").or_else(padding_ref),
            right: set_property_reference(layout_element, "padding-right").or_else(padding_ref),
            top: set_property_reference(layout_element, "padding-top").or_else(padding_ref),
            bottom: set_property_reference(layout_element, "padding-bottom").or_else(padding_ref),
        };

        let spacing = Spacing {
            horizontal: set_property_reference(layout_element, "spacing-horizontal")
                .or_else(spacing_ref),
            vertical: set_property_reference(layout_element, "spacing-vertical")
                .or_else(spacing_ref),
        };

        // After building `padding` and `spacing`, so that the layout doesn't depend on the
        // fake properties: they then cost nothing unless read.
        init_fake_property(layout_element, "spacing-horizontal", spacing_ref);
        init_fake_property(layout_element, "spacing-vertical", spacing_ref);
        init_fake_property(layout_element, "padding-left", padding_ref);
        init_fake_property(layout_element, "padding-right", padding_ref);
        init_fake_property(layout_element, "padding-top", padding_ref);
        init_fake_property(layout_element, "padding-bottom", padding_ref);

        let rect = LayoutRect::install_on_element(layout_element);

        Self { rect, spacing, padding, alignment }
    }
}

/// If this element or any of the parent has a binding to the property, call the functor with that binding, and the depth.
/// Return None if the binding does not exist in any of the sub component, or Some with the result of the functor otherwise
pub(crate) fn find_binding<R>(
    element: &ElementRc,
    name: &str,
    f: impl FnOnce(&BindingExpression, &Weak<Component>, i32) -> R,
) -> Option<R> {
    let mut element = element.clone();
    let mut depth = 0;
    loop {
        if let Some(b) = element.borrow().binding(name)
            && b.has_binding()
        {
            return Some(f(&b, &element.borrow().enclosing_component, depth));
        }
        let e = match &element.borrow().base_type {
            ElementType::Component(base) => base.root_element.clone(),
            _ => return None,
        };
        element = e;
        depth += 1;
    }
}

/// Return a named reference to a property if a binding is set on that property
pub fn binding_reference(element: &ElementRc, name: &'static str) -> Option<NamedReference> {
    find_binding(element, name, |_, _, _| NamedReference::new(element, SmolStr::new_static(name)))
}

/// Return a named reference to a property if it is set by a binding, an assignment,
/// or a two-way binding, from this component or from outside of it
pub(crate) fn set_property_reference(
    element: &ElementRc,
    name: &'static str,
) -> Option<NamedReference> {
    let elem = element.borrow();
    let set_externally =
        elem.property_analysis.borrow().get(name).is_some_and(|a| a.is_set_externally);
    (set_externally || elem.is_property_set(name))
        .then(|| NamedReference::new(element, SmolStr::new_static(name)))
}

/// Whether `name`'s binding is set directly on `element` (depth 0) rather than
/// inherited from a base component. Must be evaluated while the binding is still
/// present (i.e. when building [`LayoutConstraints`]); later passes may move it.
fn is_local_binding(element: &ElementRc, name: &str) -> bool {
    find_binding(element, name, |_, _, depth| depth == 0) == Some(true)
}

fn init_fake_property(
    grid_layout_element: &ElementRc,
    name: &str,
    lazy_default: impl Fn() -> Option<NamedReference>,
) {
    if grid_layout_element
        .borrow()
        .lookup_property(name, PropertyLookupMode::ComponentLocal)
        .is_valid()
        && grid_layout_element.borrow().binding(name).is_none()
        && let Some(e) = lazy_default()
    {
        if e.name() == name && Rc::ptr_eq(&e.element(), grid_layout_element) {
            // Don't reference self
            return;
        }
        grid_layout_element
            .borrow_mut()
            .set_binding(name.into(), Expression::PropertyReference(e).into());
    }
}

/// Internal representation of a grid layout
#[derive(Debug, Clone)]
pub struct GridLayout {
    /// All the elements which will be laid out within that element.
    pub elems: Vec<GridLayoutElement>,

    pub geometry: LayoutGeometry,

    /// When this GridLayout is actually the layout of a Dialog, then the cells start with all the buttons,
    /// and this variable contains their roles. The string is actually one of the values from the i_slint_core::layout::DialogButtonRole
    pub dialog_button_roles: Option<Vec<SmolStr>>,

    /// Whether any of the row/column expressions use 'auto'
    pub uses_auto: bool,

    /// The number of columns at which auto-placed cells wrap to the next row
    pub column_count: Option<NamedReference>,
}

impl GridLayout {
    /// Clone each element's cell into a new Rc, breaking any Rc sharing with the original.
    pub fn clone_cells(&mut self) {
        for e in &mut self.elems {
            let cloned = Rc::new(RefCell::new(e.cell.borrow().clone()));
            e.cell = cloned;
        }
    }

    pub fn visit_rowcol_named_references(&mut self, visitor: &mut dyn FnMut(&mut NamedReference)) {
        if let Some(column_count) = &mut self.column_count {
            visitor(column_count);
        }
        for elem in &mut self.elems {
            let mut cell = elem.cell.borrow_mut();
            if let RowColExpr::Named(ref mut e) = cell.col_expr {
                visitor(e);
            }
            if let RowColExpr::Named(ref mut e) = cell.row_expr {
                visitor(e);
            }
            if let RowColExpr::Named(ref mut e) = cell.colspan_expr {
                visitor(e);
            }
            if let RowColExpr::Named(ref mut e) = cell.rowspan_expr {
                visitor(e);
            }
        }
    }

    pub fn visit_named_references(&mut self, visitor: &mut dyn FnMut(&mut NamedReference)) {
        self.visit_rowcol_named_references(visitor);
        for layout_elem in &mut self.elems {
            layout_elem.item.constraints.visit_named_references(visitor);
            if let Some(child_items) = &mut layout_elem.cell.borrow_mut().child_items {
                for child in child_items {
                    child.layout_item_mut().constraints.visit_named_references(visitor);
                }
            }
        }
        self.geometry.visit_named_references(visitor);
    }
}

/// Internal representation of a BoxLayout
#[derive(Debug, Clone)]
pub struct BoxLayout {
    /// Whether this is a HorizontalLayout or a VerticalLayout
    pub orientation: Orientation,
    pub elems: Vec<LayoutItem>,
    pub geometry: LayoutGeometry,
    /// The `cross-axis-alignment` property, if set.
    pub cross_alignment: Option<NamedReference>,
    /// Whether this is the one-cell wrapper [`repeated_element_layout_info`]
    /// synthesizes to merge a repeated element's constraints, rather than a real
    /// layout solving positions and sizes.
    ///
    /// `binding_analysis` skips a repeated cell's *model* expression for it: the
    /// merge's consumer tracks the repeater's instantiated row count
    /// (`Repeater::track_instance_changes`) rather than the model property, so the
    /// model doesn't need to be a static dependency to stay reactive. Counting it
    /// reports a binding loop for a model that reads an enclosing size — a
    /// breakpoint picking a UI variant, say.
    pub is_synthesized_repeated_merge: bool,
}

impl BoxLayout {
    pub fn visit_named_references(&mut self, visitor: &mut dyn FnMut(&mut NamedReference)) {
        for cell in &mut self.elems {
            cell.constraints.visit_named_references(visitor);
            if let Some(e) = cell.cross_axis_self_alignment.as_mut() {
                visitor(&mut *e);
            }
            if let Some(e) = cell.layout_order.as_mut() {
                visitor(&mut *e);
            }
        }
        self.geometry.visit_named_references(visitor);
        if let Some(e) = self.cross_alignment.as_mut() {
            visitor(&mut *e);
        }
    }
}

/// Internal representation of a FlexboxLayout (row or column direction with wrapping)
#[derive(Debug, Clone)]
pub struct FlexboxLayout {
    pub elems: Vec<LayoutItem>,
    pub geometry: LayoutGeometry,
    pub direction: Option<NamedReference>,
    pub cross_axis_line_alignment: Option<NamedReference>,
    pub cross_axis_alignment: Option<NamedReference>,
    pub flex_wrap: Option<NamedReference>,
}

impl FlexboxLayout {
    /// If `elem` is a (lowered, inline) FlexboxLayout, return its layout
    /// description. The struct is embedded in the synthesized
    /// `layoutinfo-{h,v}` / `layout-cache` bindings on the element.
    pub fn from_element(elem: &ElementRc) -> Option<FlexboxLayout> {
        use crate::expression_tree::Expression;
        // The `layoutinfo-{h,v}` property's binding (on this element or its
        // base component's root) holds a `ComputeFlexboxLayoutInfo` with the
        // layout when the element is a FlexboxLayout.
        let nr = {
            let eb = elem.borrow();
            eb.effective_layout_info_prop(Orientation::Vertical)
                .or_else(|| eb.effective_layout_info_prop(Orientation::Horizontal))
                .cloned()
        }?;
        let target = nr.element();
        let target = target.borrow();
        let binding = target.binding(nr.name())?;
        match binding.value_expression() {
            Expression::ComputeFlexboxLayoutInfo { layout, .. } => Some(layout.clone()),
            _ => None,
        }
    }

    /// Try to determine the flex direction at compile time from a constant binding.
    /// Returns None if the direction is set at runtime.
    fn compile_time_direction(&self) -> Option<FlexboxLayoutDirection> {
        match self.direction.as_ref() {
            None => Some(FlexboxLayoutDirection::Row),
            Some(nr) => nr.element().borrow().binding(nr.name()).and_then(|binding| {
                if let crate::expression_tree::Expression::EnumerationValue(ev) =
                    binding.value_expression()
                {
                    match ev.enumeration.values[ev.value].as_str() {
                        "row" => Some(FlexboxLayoutDirection::Row),
                        "row-reverse" => Some(FlexboxLayoutDirection::RowReverse),
                        "column" => Some(FlexboxLayoutDirection::Column),
                        "column-reverse" => Some(FlexboxLayoutDirection::ColumnReverse),
                        _ => None,
                    }
                } else {
                    None
                }
            }),
        }
    }

    /// Determine the relationship between a queried orientation and this flex's direction.
    pub fn axis_relation(&self, orientation: Orientation) -> FlexboxAxisRelation {
        match self.compile_time_direction() {
            None => FlexboxAxisRelation::Unknown,
            Some(dir) => {
                let is_main = matches!(
                    (dir, orientation),
                    (
                        FlexboxLayoutDirection::Row | FlexboxLayoutDirection::RowReverse,
                        Orientation::Horizontal
                    ) | (
                        FlexboxLayoutDirection::Column | FlexboxLayoutDirection::ColumnReverse,
                        Orientation::Vertical
                    )
                );
                if is_main { FlexboxAxisRelation::MainAxis } else { FlexboxAxisRelation::CrossAxis }
            }
        }
    }

    pub fn visit_named_references(&mut self, visitor: &mut dyn FnMut(&mut NamedReference)) {
        for cell in &mut self.elems {
            cell.constraints.visit_named_references(visitor);
            if let Some(e) = cell.cross_axis_self_alignment.as_mut() {
                visitor(&mut *e)
            }
            if let Some(e) = cell.layout_order.as_mut() {
                visitor(&mut *e)
            }
        }
        self.geometry.visit_named_references(visitor);
        if let Some(e) = self.direction.as_mut() {
            visitor(&mut *e)
        }
        if let Some(e) = self.cross_axis_line_alignment.as_mut() {
            visitor(&mut *e)
        }
        if let Some(e) = self.cross_axis_alignment.as_mut() {
            visitor(&mut *e)
        }
        if let Some(e) = self.flex_wrap.as_mut() {
            visitor(&mut *e)
        }
    }
}

/// Controls whether `implicit_layout_info_call` returns layout info for builtins
/// that don't have an intrinsic size.
#[derive(Clone, Copy, PartialEq)]
pub enum BuiltinFilter {
    /// Return layout info for all builtins (existing behavior).
    All,
    /// Skip builtins whose `default_size_binding` is not `ImplicitSize`.
    SkipNonImplicit,
}

/// The `cross_axis_constraint` argument of `ImplicitLayoutInfo` when the caller
/// has none: the item then reads its own perpendicular size.
pub(crate) fn unconstrained_layout_info_arg() -> Expression {
    Expression::NumberLiteral(-1., Unit::None)
}

pub(crate) fn is_unconstrained_layout_info_arg(e: &Expression) -> bool {
    matches!(e, Expression::NumberLiteral(v, Unit::None) if *v == -1.)
}

/// Get the implicit layout info of a particular element.
/// When `constraint` is `Some`, it's passed as the `cross_axis_constraint`
/// parameter to `Item::layout_info` for height-for-width support.
pub fn implicit_layout_info_call(
    elem: &ElementRc,
    orientation: Orientation,
    filter: BuiltinFilter,
    constraint: Option<Expression>,
) -> Option<Expression> {
    let mut elem_it = elem.clone();
    // The instance decides, not the base it walks down to: a base cannot see a
    // height the instance sets. Loop-invariant, so read it once.
    let height_settled = elem.borrow().height_is_literal;
    loop {
        return match &elem_it.clone().borrow().base_type {
            ElementType::Component(base_comp) => {
                // Flexbox supplies a width constraint to break its
                // h/v cache cycle; call the base component's parametrized
                // layout-info function when present.
                let parametrized_nr =
                    constraint.as_ref().filter(|_| orientation == Orientation::Vertical).and_then(
                        |_| base_comp.root_element.borrow().layout_info_v_with_constraint.clone(),
                    );
                if let Some(nr) = parametrized_nr
                    && let Some(c) = &constraint
                {
                    debug_assert!(Rc::ptr_eq(&nr.element(), &base_comp.root_element));
                    return Some(Expression::FunctionCall {
                        function: crate::expression_tree::Callable::Function(NamedReference::new(
                            elem,
                            nr.name().clone(),
                        )),
                        arguments: vec![c.clone()],
                        source_location: None,
                    });
                }
                let base_prop = elem_it.borrow().base_layout_info_prop(orientation, height_settled);
                match base_prop {
                    Some(nr) => {
                        // We cannot take nr as is because it is relative to the elem's component. We therefore need to
                        // use `elem` as an element for the PropertyReference, not `root` within the base of elem
                        debug_assert!(Rc::ptr_eq(&nr.element(), &base_comp.root_element));
                        Some(Expression::PropertyReference(NamedReference::new(
                            elem,
                            nr.name().clone(),
                        )))
                    }
                    None => {
                        elem_it = base_comp.root_element.clone();
                        continue;
                    }
                }
            }
            ElementType::Builtin(base_type)
                if filter == BuiltinFilter::SkipNonImplicit
                    && base_type.default_size_binding
                        != crate::element_type::DefaultSizeBinding::ImplicitSize =>
            {
                None
            }
            ElementType::Builtin(base_type)
                if let Some(stretch) = base_type.constant_layout_info_stretch =>
            {
                Some(Expression::Struct {
                    ty: crate::typeregister::layout_info_type(),
                    values: [
                        ("min", 0., Unit::Px),
                        ("max", f32::MAX as f64, Unit::Px),
                        ("preferred", 0., Unit::Px),
                        ("min_percent", 0., Unit::None),
                        ("max_percent", 100., Unit::None),
                        ("stretch", stretch, Unit::None),
                    ]
                    .into_iter()
                    .map(|(s, v, unit)| {
                        (SmolStr::new_static(s), Expression::NumberLiteral(v, unit))
                    })
                    .collect(),
                })
            }
            _ => Some(Expression::FunctionCall {
                function: BuiltinFunction::ImplicitLayoutInfo(orientation).into(),
                arguments: vec![
                    Expression::ElementReference(Rc::downgrade(elem)),
                    constraint.unwrap_or_else(unconstrained_layout_info_arg),
                ],
                source_location: None,
            }),
        };
    }
}

/// Whether `elem`'s builtin computes its vertical layout info from its width.
///
/// The binding analysis records that width read, and the box layout lowering
/// only forwards the layout's width to a repeated cell when this holds: a read
/// the analysis doesn't see can close a loop that panics at runtime.
/// `Element::is_builtin_height_for_width` is the variant for synthesis,
/// which runs before `property_analysis` is filled.
pub fn builtin_height_depends_on_width(elem: &Element) -> bool {
    let Some(b) = elem.builtin_type() else { return false };
    match b.name.as_str() {
        "Image" | "StyledText" => true,
        "Text" | "TextInput" => {
            elem.is_binding_set("wrap", false)
                || elem
                    .property_analysis
                    .borrow()
                    .get("wrap")
                    .is_some_and(|a| a.is_set || a.is_set_externally)
        }
        _ => false,
    }
}

/// Whether the vertical layout info of `elem` depends on its width,
/// so a layout must measure it at a given width.
/// This holds for a wrapping Text, an Image sized by its aspect ratio,
/// and a component whose layout contains such a cell.
pub fn is_height_for_width_cell(elem: &ElementRc) -> bool {
    let elem_b = elem.borrow();

    // Component path: `layoutinfo-v-with-constraint` may live on `elem`
    // itself or on the base component's root_element.
    let has_constrained_layoutinfo_v = elem_b.layout_info_v_with_constraint.is_some()
        || matches!(
            &elem_b.base_type,
            ElementType::Component(base_comp)
                if base_comp.root_element.borrow().layout_info_v_with_constraint.is_some()
        );
    if has_constrained_layoutinfo_v {
        return true;
    }

    if elem_b.effective_layout_info_prop(Orientation::Vertical).is_some() {
        return false;
    }
    drop(elem_b);

    // Builtin path.
    matches!(
        implicit_layout_info_call(elem, Orientation::Vertical, BuiltinFilter::All, None),
        Some(Expression::FunctionCall { .. })
    )
}

/// The property that fixes the size of a cell along `orientation`, if any.
pub fn fixed_size_property(
    constraints: &LayoutConstraints,
    orientation: Orientation,
) -> Option<&NamedReference> {
    let c = constraints.for_orientation(orientation);
    c.min
        .as_ref()
        .filter(|min| c.fixed && c.max.as_ref() == Some(*min) && min.ty() == Type::LogicalLength)
}

/// The width a box layout measures the height-for-width cell `elem` at
/// instead of the width it was given, if the cell fixes its own width.
pub fn fixed_cell_width<'a>(
    elem: &ElementRc,
    constraints: &'a LayoutConstraints,
) -> Option<&'a NamedReference> {
    fixed_size_property(constraints, Orientation::Horizontal)
        .filter(|_| elem.borrow().edition_from(crate::project_file::SlintEdition::V1_19))
}

/// The stretch factor of elements based on text or image items, which never
/// stretch: their `layout_info` always reports stretch 0, and a layoutinfo
/// property synthesized later can only merge it with smaller values.
pub fn static_native_stretch(elem: &ElementRc) -> Option<Expression> {
    elem.borrow()
        .builtin_type()
        .filter(|b| matches!(b.name.as_str(), "Text" | "StyledText" | "TextInput" | "Image"))
        .map(|_| Expression::NumberLiteral(0., Unit::None))
}

/// The property holding the layout info `elem` reports itself, if one was created.
/// It may be the property of the root of a base component, which is the same item.
pub fn implicit_layout_info_prop(
    elem: &ElementRc,
    orientation: Orientation,
) -> Option<NamedReference> {
    let own_prop = |elem: &Element| match orientation {
        Orientation::Horizontal => elem.implicit_layout_info_prop.0.clone(),
        Orientation::Vertical => elem.implicit_layout_info_prop.1.clone(),
    };
    if let Some(prop) = own_prop(&elem.borrow()) {
        return Some(prop);
    }
    let mut base = elem.borrow().base_type.clone();
    while let ElementType::Component(c) = base {
        let root = c.root_element.borrow();
        if let Some(prop) = own_prop(&root) {
            return Some(NamedReference::new(elem, prop.name().clone()));
        }
        base = root.base_type.clone();
    }
    None
}

/// The implicit layout info of `elem`, shared with its other readers when an earlier pass
/// created [`implicit_layout_info_prop`], otherwise computed in place.
/// It never creates that property: unlike [`implicit_layout_info`], it is for a single reader.
pub fn existing_implicit_layout_info(
    elem: &ElementRc,
    orientation: Orientation,
    constraint: Option<Expression>,
) -> Option<Expression> {
    if constraint.is_none()
        && let Some(prop) = implicit_layout_info_prop(elem, orientation)
    {
        return Some(Expression::PropertyReference(prop));
    }
    implicit_layout_info_call(elem, orientation, BuiltinFilter::All, constraint)
}

/// Like [`implicit_layout_info_call`] without a constraint, but a call to the item is read from
/// [`implicit_layout_info_prop`], created on first use, so that its readers share one call.
pub fn implicit_layout_info(
    elem: &ElementRc,
    orientation: Orientation,
    filter: BuiltinFilter,
) -> Option<Expression> {
    let call = implicit_layout_info_call(elem, orientation, filter, None)?;
    let calls_item = matches!(
        call,
        Expression::FunctionCall {
            function: Callable::Builtin(BuiltinFunction::ImplicitLayoutInfo(_)),
            ..
        }
    );
    if !calls_item || elem.borrow().repeated.is_some() {
        return Some(call);
    }
    let prop = implicit_layout_info_prop(elem, orientation).unwrap_or_else(|| {
        let name = match orientation {
            Orientation::Horizontal => "implicit-layoutinfo-h",
            Orientation::Vertical => "implicit-layoutinfo-v",
        };
        let prop = create_new_prop(elem, SmolStr::new_static(name), call.ty());
        let mut elem = elem.borrow_mut();
        let mut binding = BindingExpression::new_with_span(call, elem.to_source_location());
        binding.priority = i32::MAX;
        elem.set_binding(prop.name().clone(), binding);
        match orientation {
            Orientation::Horizontal => elem.implicit_layout_info_prop.0 = Some(prop.clone()),
            Orientation::Vertical => elem.implicit_layout_info_prop.1 = Some(prop.clone()),
        }
        prop
    });
    Some(Expression::PropertyReference(prop))
}

/// Create a new property based on the name. (it might get a different name if that property exist)
pub fn create_new_prop(elem: &ElementRc, tentative_name: SmolStr, ty: Type) -> NamedReference {
    let mut e = elem.borrow_mut();
    let name = if e.lookup_property(&tentative_name, PropertyLookupMode::InternalName).is_valid() {
        e.unique_member_name(&tentative_name)
    } else {
        tentative_name
    };
    e.property_declarations
        .insert(name.clone(), PropertyDeclaration { synthesized: true, ..ty.into() });
    drop(e);
    NamedReference::new(elem, name)
}

/// Return true if this type is a layout that has constraints,
/// also for a component whose root layout was already lowered
pub fn is_layout(base_type: &ElementType) -> bool {
    match base_type {
        ElementType::Component(c) => {
            let root = c.root_element.borrow();
            // `lower_layouts` replaces a layout's base with `Empty`,
            // or a `DialogLayout`'s with `BackgroundRectangle`.
            // A lowered `Dialog` keeps its base and isn't a layout here.
            let is_lowered_layout = matches!(
                &root.base_type,
                ElementType::Builtin(b) if matches!(b.name.as_str(), "Empty" | "BackgroundRectangle")
            ) && root.debug.iter().any(|d| d.layout.is_some());
            is_lowered_layout || is_layout(&root.base_type)
        }
        ElementType::Builtin(be) => {
            LayoutKind::from_builtin_name(&be.name).is_some() || be.name == "DialogLayout"
        }
        _ => false,
    }
}

/// Whether an element's own `width`/`height` binding is one of its layout constraints,
/// in [`LayoutConstraints`] and the [`repeated_element_layout_info`] that derives a
/// repeated body's from it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MergedFixedSize {
    /// Turn the fixed size into a min and a max, as a layout cell needs.
    /// The layout assigns the cell its size, and a Flickable's scroll extent covers a
    /// body that sizes itself.
    Constrains,
    /// Leave the fixed size out, as `explicit_layout_info` does for a static child
    /// without layout info of its own.
    /// A non-layout parent then reads the same off a fixed-size child that has
    /// layout info of its own, and off a merged repeated child.
    /// Such a child keeps its own size, so folding that size into the parent's layout
    /// info would feed the parent back into itself.
    Ignored,
}

/// The merged `LayoutInfo` of every instance of a repeated (`if`/`for`) element,
/// along `orientation`.
///
/// A repeated element has no single width/height: it exists as N runtime
/// instances. This synthesizes a one-cell orthogonal `BoxLayout` over `elem`
/// and computes its layout info, which reuses the existing box-layout-info
/// runtime machinery (`WithLayoutItemInfo` + `box_layout_info_ortho`) to
/// enumerate the repeater's instances and fold their `LayoutInfo` together —
/// close to the merge two static siblings get. See issue #407.
///
/// Also populates the repeated body's `root_constraints` — the same thing
/// `lower_layout.rs`'s `create_layout_item` does for a repeated cell of a
/// *real* layout, and for the same reason: without it, the generated
/// `layout_info`/`layout_item_info` never applies an explicit
/// `min-height`/`preferred-width`/etc. set directly on the body's root, and
/// silently drops it. For a [`MergedFixedSize::Constrains`] caller this must happen
/// here, at the point of use, rather than in a later pass over the whole tree:
/// `flickable.rs` runs *before* `default_geometry` visits this same
/// element's own root and gives it a default-fill `height`/`width` binding
/// (every lowered layout but `DialogLayout` has `default_fill_parent = (true, true)`) — computed
/// any later, that synthesized binding would look like an explicit `height`
/// conflicting with the user's `min-height`, a false positive.
///
/// `fixed_size` says whether the body's own `width`/`height` binding is one of those
/// constraints; see [`MergedFixedSize`]. It decides what every consumer of the body's
/// `root_constraints` sees, the component's own `layout_info_h`/`layout_info_v` included,
/// so each repeated element must be merged by one call site only: an element belongs to a
/// single parent, and `gen_layout_info_prop` never descends into a Flickable's viewport.
pub fn repeated_element_layout_info(
    elem: &ElementRc,
    orientation: Orientation,
    fixed_size: MergedFixedSize,
) -> Expression {
    debug_assert!(elem.borrow().repeated.is_some());
    let ElementType::Component(base) = elem.borrow().base_type.clone() else {
        unreachable!("a repeated element's base_type is always Component")
    };
    *base.root_constraints.borrow_mut() =
        LayoutConstraints::build(&base.root_element, None, fixed_size);
    let layout = BoxLayout {
        // `ComputeBoxLayoutInfo` only folds cells via `box_layout_info_ortho` (the
        // merge, not the sum) when queried for the axis orthogonal to the box's own
        // orientation.
        orientation: orientation.orthogonal(),
        elems: vec![LayoutItem {
            element: elem.clone(),
            constraints: LayoutConstraints::default(),
            cross_axis_self_alignment: None,
            layout_order: None,
        }],
        geometry: LayoutGeometry {
            rect: LayoutRect::default(),
            spacing: Spacing { horizontal: None, vertical: None },
            alignment: None,
            padding: Padding { left: None, right: None, top: None, bottom: None },
        },
        cross_alignment: None,
        is_synthesized_repeated_merge: true,
    };
    Expression::ComputeBoxLayoutInfo { layout, orientation, cross_axis_size: None }
}

/// Mark the inner root of every repeated cell of a `ComputeBoxLayoutInfo` as
/// `child_of_layout`, which is what makes the Rust generator emit a
/// `layout_item_info` override for it. Without one,
/// `RepeatedItemTree::layout_item_info`'s default returns a zero `LayoutItemInfo`
/// and the merge silently contributes nothing. The C++ generator emits it
/// unconditionally and doesn't need this.
///
/// Cells of a real layout already have the flag from `create_layout_item`, so
/// matching every `ComputeBoxLayoutInfo` rather than only the synthesized merges
/// costs nothing.
///
/// Runs after `default_geometry`: a cell merged only to propagate constraints is
/// still positioned normally, so `default_geometry`'s own `child_of_layout` checks
/// (default sizing, centering) must see the pre-merge value.
pub fn mark_repeated_cells_child_of_layout(component: &Rc<Component>) {
    crate::object_tree::visit_all_expressions(component, |expr, _| {
        expr.visit_recursive_mut(&mut |e| {
            if let Expression::ComputeBoxLayoutInfo { layout, .. } = e {
                for item in &layout.elems {
                    if item.element.borrow().repeated.is_some()
                        && let ElementType::Component(base) = &item.element.borrow().base_type
                    {
                        base.root_element.borrow_mut().child_of_layout = true;
                    }
                }
            }
        });
    });
}
