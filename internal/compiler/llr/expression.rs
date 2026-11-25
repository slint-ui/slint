// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

use super::{
    GlobalIdx, GridLayoutRepeatedElement, LayoutRepeatedElement, LocalMemberIndex,
    LocalMemberReference, MemberReference, RepeatedElementIdx, SubComponentIdx,
    SubComponentInstanceIdx,
};
use crate::builtin_functions::BuiltinFunction;
use crate::expression_types::{
    EasingCurve, ImageReference, MinMaxOp, OperatorClass, Orientation, operator_class,
};
use crate::langtype::{ConstantExpression, Keys, Type};
use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;
use either::Either;
use smol_str::SmolStr;

#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum ArrayOutput {
    Slice,
    Model,
    Vector,
}

pub use crate::expression_types::{GradientColorSpace, MouseCursorInner, RadialGradientShape};

/// Name of the local that carries the known width a measure pass measures a
/// cell at. The generated code binds it around each static measure cell's
/// `LayoutInfo` expression; shared by the flexbox and box layout measure
/// passes.
pub const MEASURE_KNOWN_W_LOCAL: &str = "measure_known_w";

/// Name of the local the generated GridLayout vertical pass binds to the index
/// of the repeated instance it is about to measure.
pub const GRID_MEASURE_REPEATER_INDEX_LOCAL: &str = "grid_measure_repeater_index";

/// Name of the local the generated repeated-Row `layout_item_info` binds to the
/// flattened index of the child it is about to measure.
pub const GRID_MEASURE_CHILD_INDEX_LOCAL: &str = "grid_measure_child_index";

/// Name of the local that carries the cross-axis (container) width into the
/// generated `flexbox_layout_item_info_at_cross_width` and
/// `layout_item_info_at_cross_width` method bodies (the parameter name is
/// derived from it).
pub const CROSS_WIDTH_LOCAL: &str = "cross_width";

/// One cell of a generated flexbox measure callback: how to re-measure it at a
/// taffy-assigned width. See [`Expression::SolveFlexboxLayoutWithMeasure`].
#[derive(Debug, Clone)]
#[allow(clippy::large_enum_variant)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum FlexboxMeasureCell {
    /// A static height-for-width cell, with its vertical `LayoutInfo`-typed
    /// expression reading the `measure_known_w` local as its width constraint.
    Static { v_info: Expression },
    /// A repeater: its instances are only known at run time, so the generated
    /// callback queries the instance directly.
    Repeated(LayoutRepeatedElement),
    /// A cell whose height does not depend on its width: the sizes
    /// pre-resolved from the cell arrays are already correct, so no measure
    /// arm is generated.
    Fixed,
}

/// One cell of a box layout's cross-axis measure pass. See
/// [`Expression::BoxLayoutInfoOrthoWithMeasure`].
#[derive(Debug, Clone)]
#[allow(clippy::large_enum_variant)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum BoxMeasureCell {
    /// A static cell: its vertical `LayoutInfo` expression. A height-for-width
    /// cell reads the `measure_known_w` local as its width constraint; any
    /// other cell just doesn't read it.
    Static { info: Expression },
    /// A repeater: its instances are only known at run time, so the generated
    /// code queries each instance's `layout_item_info_at_cross_width` at its
    /// solved width.
    Repeated(LayoutRepeatedElement),
}

#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum Expression {
    /// A string literal. The .0 is the content of the string, without the quotes
    StringLiteral(SmolStr),
    /// Number
    NumberLiteral(f64),
    /// Bool
    BoolLiteral(bool),

    // Keys
    KeysLiteral(Keys),

    /// Reference to a property (which can also be a callback) or an element (property name is empty then).
    PropertyReference(MemberReference),

    /// Reference the parameter at the given index of the current function.
    FunctionParameterReference {
        index: usize,
        //ty: Type,
    },

    /// Should be directly within a CodeBlock expression, and store the value of the expression in a local variable
    StoreLocalVariable {
        name: SmolStr,
        value: Box<Expression>,
    },

    /// a reference to the local variable with the given name. The type system should ensure that a variable has been stored
    /// with this name and this type before in one of the statement of an enclosing codeblock
    ReadLocalVariable {
        name: SmolStr,
        ty: Type,
    },

    /// Access to a field of the given name within a struct.
    StructFieldAccess {
        /// This expression should have [`Type::Struct`] type
        base: Box<Expression>,
        name: SmolStr,
    },

    /// Access to a index within an array.
    ArrayIndex {
        /// This expression should have [`Type::Array`] type
        array: Box<Expression>,
        index: Box<Expression>,
    },

    RepeaterPropertyReference {
        repeater: Box<MemberReference>,
        index: Box<Expression>,
        sub_component: SubComponentIdx,
        property: LocalMemberReference,
        ty: Type,
    },

    /// Cast an expression to the given type
    Cast {
        from: Box<Expression>,
        to: Type,
    },

    /// a code block with different expression
    CodeBlock(Vec<Expression>),

    /// A function call
    BuiltinFunctionCall {
        function: BuiltinFunction,
        arguments: Vec<Expression>,
        /// The location of the call in the .slint source, for run-time diagnostics
        #[cfg(feature = "std")]
        #[cfg_attr(feature = "serde", serde(skip))]
        source_location: Option<crate::diagnostics::SourceLocation>,
    },
    CallBackCall {
        callback: MemberReference,
        arguments: Vec<Expression>,
    },
    FunctionCall {
        function: MemberReference,
        arguments: Vec<Expression>,
    },

    /// A BuiltinFunctionCall, but the function is not yet in the `BuiltinFunction` enum
    /// TODO: merge in BuiltinFunctionCall
    ExtraBuiltinFunctionCall {
        return_ty: Type,
        function: String,
        arguments: Vec<Expression>,
    },

    /// An assignment of a value to a property
    PropertyAssignment {
        property: MemberReference,
        value: Box<Expression>,
    },
    /// an assignment of a value to the model data
    ModelDataAssignment {
        // how deep in the parent hierarchy we go
        level: usize,
        value: Box<Expression>,
    },
    /// An assignment done with the `foo[idx] = ...`
    ArrayIndexAssignment {
        array: Box<Expression>,
        index: Box<Expression>,
        value: Box<Expression>,
    },
    /// An assignment to a mutable slice element: `slice[idx] = value`
    /// Unlike ArrayIndexAssignment, this writes directly to the slice without model semantics
    SliceIndexAssignment {
        /// Name of the slice variable (e.g., "result")
        slice_name: SmolStr,
        index: usize,
        value: Box<Expression>,
    },

    BinaryExpression {
        lhs: Box<Expression>,
        rhs: Box<Expression>,
        /// '+', '-', '/', '*', '=', '!', '<', '>', '≤', '≥', '&', '|'
        op: char,
    },

    UnaryOp {
        sub: Box<Expression>,
        /// '+', '-', '!'
        op: char,
    },

    ImageReference {
        resource_ref: ImageReference,
        nine_slice: Option<[u16; 4]>,
    },

    Condition {
        condition: Box<Expression>,
        true_expr: Box<Expression>,
        false_expr: Box<Expression>,
    },

    Array {
        element_ty: Type,
        values: Vec<Expression>,
        /// Choose what will be generated: a slice, a model, or a vector
        output: ArrayOutput,
    },
    Struct {
        #[cfg_attr(feature = "serde", serde(with = "crate::llr::serialize::structure"))]
        ty: Arc<crate::langtype::Struct>,
        values: BTreeMap<SmolStr, Expression>,
    },

    EasingCurve(EasingCurve),

    MouseCursor(MouseCursorInner<Expression>),

    LinearGradient {
        angle: Box<Expression>,
        color_space: GradientColorSpace,
        /// First expression in the tuple is a color, second expression is the stop position
        stops: Vec<(Expression, Expression)>,
    },

    RadialGradient {
        /// Explicit gradient center in the element's local coordinate space (`at <x> <y>`).
        /// `None` means use the element's bbox centre.
        center: Option<(Box<Expression>, Box<Expression>)>,
        /// Ending shape (`circle` or `ellipse`) with its optional explicit radii.
        shape: RadialGradientShape<Expression>,
        color_space: GradientColorSpace,
        /// First expression in the tuple is a color, second expression is the stop position
        stops: Vec<(Expression, Expression)>,
    },

    ConicGradient {
        /// The starting angle (rotation) of the gradient, corresponding to CSS `from <angle>`
        from_angle: Box<Expression>,
        /// Explicit gradient center in the element's local coordinate space (`at <x> <y>`).
        /// `None` means use the element's bbox centre.
        center: Option<(Box<Expression>, Box<Expression>)>,
        color_space: GradientColorSpace,
        /// First expression in the tuple is a color, second expression is the stop position (normalized angle 0-1)
        stops: Vec<(Expression, Expression)>,
    },

    EnumerationValue(crate::langtype::EnumerationValue),

    /// Standard cache access (box layouts and static grid cells).
    /// See LayoutCacheAccess in expression_tree.rs
    LayoutCacheAccess {
        layout_cache_prop: MemberReference,
        index: usize,
        repeater_index: Option<Box<Expression>>,
        entries_per_item: usize,
    },
    /// Two-level indirection cache access for grid layouts with repeaters.
    /// See GridRepeaterCacheAccess in expression_tree.rs
    GridRepeaterCacheAccess {
        layout_cache_prop: MemberReference,
        index: usize,
        repeater_index: Box<Expression>,
        stride: Box<Expression>,
        child_offset: usize,
        inner_repeater_index: Option<Box<Expression>>,
        entries_per_item: usize,
    },
    /// Will call the sub_expression, with the cells variable set to the
    /// array of LayoutItemInfo from the elements
    WithLayoutItemInfo {
        /// The local variable (as read with [`Self::ReadLocalVariable`]) that contains the cells
        cells_variable: String,
        /// The name for the local variable that contains the repeater indices
        repeater_indices_var_name: Option<SmolStr>,
        /// The name for the local variable that contains the repeater steps
        repeater_steps_var_name: Option<SmolStr>,
        /// Either an expression of type LayoutItemInfo, or information about the repeater
        elements: Vec<Either<Expression, LayoutRepeatedElement>>,
        orientation: Orientation,
        /// Content width of a vertical box layout on its main-axis pass:
        /// passed to each repeated cell's `layout_item_info_at_cross_width` so
        /// a height-for-width instance wraps to the real width instead of its
        /// preferred width. `None` on a horizontal layout's main pass, on the
        /// cross-axis pass, and for grids. Only the plain column-repeater code
        /// path forwards it — box layout repeaters are always step-1 column
        /// repeaters (no `row_child_templates`); the generators assert this.
        repeated_cross_size: Option<Box<Expression>>,
        sub_expression: Box<Expression>,
    },
    /// Will call the sub_expression, with two cells variables (horizontal and vertical)
    /// set to the arrays of LayoutItemInfo from the elements for FlexboxLayout
    WithFlexboxLayoutItemInfo {
        /// The local variable for horizontal cells
        cells_h_variable: String,
        /// The local variable for vertical cells
        cells_v_variable: String,
        /// The local variable for the per-item flex properties. `None` when the
        /// sub-expression does not read them (e.g. `flexbox_layout_unwrapped_main`):
        /// the flex-props expressions are then not evaluated, so the binding does
        /// not depend on a static cell's flex properties. (A repeated cell still
        /// computes its props inside the bundled item-info call, whose constraint
        /// half is needed either way.)
        flex_props_variable: Option<String>,
        /// The name for the local variable that contains the repeater indices
        repeater_indices_var_name: Option<SmolStr>,
        /// Either an expression triple of type (LayoutItemInfo, LayoutItemInfo,
        /// FlexItemProps), or information about the repeater
        elements: Vec<Either<(Expression, Expression, Expression), LayoutRepeatedElement>>,
        /// Container (cross-axis) width for a column flex: passed to each
        /// repeated cell's `flexbox_layout_item_info_at_cross_width` so a
        /// height-for-width instance wraps to the real width instead of its
        /// preferred width. `None` for a row flex (no cross-width to forward).
        repeated_cross_width: Option<Box<Expression>>,
        sub_expression: Box<Expression>,
    },
    /// Calls `solve_flexbox_layout_with_measure` with a generated measure
    /// callback so the height of height-for-width cells is recomputed at the
    /// width taffy actually assigns (rather than the cell's preferred width).
    /// `data` is the `FlexboxLayoutData`. For each static height-for-width
    /// cell, `measure_cells[i]` carries its vertical `LayoutInfo`-typed
    /// expression, which reads `ReadLocalVariable("measure_known_w")` (a
    /// `Float32`) as its width constraint. A repeater cell is measured by
    /// calling `flexbox_layout_item_info_at_cross_width` on the instance taffy
    /// asks for; the callback maps taffy's flat cell index to it with a
    /// runtime cursor, since a repeater expands to a runtime number of cells.
    SolveFlexboxLayoutWithMeasure {
        /// The `FlexboxLayoutData` (built inline with the cell arrays, so its
        /// temporaries live for the duration of the solve call).
        data: Box<Expression>,
        repeater_indices: Box<Expression>,
        measure_cells: Vec<FlexboxMeasureCell>,
    },
    /// Vertical info of a horizontal box layout at a known width: solves the
    /// main axis at that width, then folds the cells' vertical infos with
    /// `box_layout_info_ortho`, measuring each height-for-width cell at its
    /// solved width — the box layout counterpart of
    /// [`Self::FlexboxLayoutInfoCrossAxisWithMeasure`].
    BoxLayoutInfoOrthoWithMeasure {
        /// The `BoxLayoutData` for the main-axis solve; its `size` is the
        /// known width of the info being computed.
        solve_data: Box<Expression>,
        /// The vertical `Padding` for the fold.
        padding_ortho: Box<Expression>,
        measure_cells: Vec<BoxMeasureCell>,
    },
    /// Calls `flexbox_layout_info_cross_axis_with_measure` with the same
    /// generated measure callback as [`Self::SolveFlexboxLayoutWithMeasure`],
    /// so height-for-width cells are measured at the main-axis size taffy
    /// assigns them rather than at the container size the cells in `arguments`
    /// were pre-measured at.
    FlexboxLayoutInfoCrossAxisWithMeasure {
        /// The arguments of `flexbox_layout_info_cross_axis` (without the
        /// trailing measure callback).
        arguments: Vec<Expression>,
        measure_cells: Vec<FlexboxMeasureCell>,
    },
    /// Will call the sub_expression, with the cells variable set to the
    /// array of GridLayoutInputData from the elements
    WithGridInputData {
        /// The local variable (as read with [`Self::ReadLocalVariable`]) that contains the cells
        cells_variable: String,
        /// The name for the local variable that contains the repeater indices
        repeater_indices_var_name: SmolStr,
        /// The name for the local variable that contains the repeater steps
        repeater_steps_var_name: SmolStr,
        /// Either an expression of type GridLayoutInputData, or information about the repeated element
        elements: Vec<Either<Expression, GridLayoutRepeatedElement>>,
        sub_expression: Box<Expression>,
    },

    MinMax {
        ty: Type,
        op: MinMaxOp,
        lhs: Box<Expression>,
        rhs: Box<Expression>,
    },

    EmptyComponentFactory,

    EmptyDataTransfer,

    /// A reference to bundled translated string
    TranslationReference {
        /// An expression of type array of strings
        format_args: Box<Expression>,
        string_index: usize,
        /// The `n` value to use for the plural form if it is a plural form
        plural: Option<Box<Expression>>,
    },

    Closure {
        arg_name: SmolStr,
        expression: Box<Expression>,
    },

    DashArray(Vec<f32>),

    /// Wraps a binding so the live-preview can observe or override its value.
    /// Only present when the `debug_hooks` compiler option is enabled.
    DebugHook {
        expression: Box<Expression>,
        // Not serialized: a reader without `std` has no such field,
        // and the editors, which enable the debug hooks, don't serialize the LLR.
        #[cfg(feature = "std")]
        #[cfg_attr(feature = "serde", serde(skip))]
        id: crate::object_tree::ElementProperty,
    },
}

/// The type of a binary expression with the given operator:
/// comparison and logic operators produce a bool,
/// while the arithmetic operators keep the type of the left operand
pub fn binary_expression_ty(op: char, lhs_ty: impl FnOnce() -> Type) -> Type {
    if operator_class(op) != OperatorClass::ArithmeticOp { Type::Bool } else { lhs_ty() }
}

/// Splits the arguments of a call to `function` into the element it takes first, if any,
/// and the other arguments.
pub fn split_element_argument<'a>(
    function: &BuiltinFunction,
    arguments: &'a [Expression],
) -> (Option<&'a MemberReference>, &'a [Expression]) {
    match arguments {
        [Expression::PropertyReference(element), arguments @ ..]
            if function.ty().args.first() == Some(&Type::ElementReference) =>
        {
            (Some(element), arguments)
        }
        _ => (None, arguments),
    }
}

impl Expression {
    /// Lower a constant expression, such as the default value of a struct field
    /// (see [`crate::langtype::Struct::field_defaults`]),
    /// so that the code generators can compile it with their regular expression compilation.
    pub fn from_constant(constant: &ConstantExpression) -> Self {
        match constant {
            ConstantExpression::StringLiteral(s) => Self::StringLiteral(s.clone()),
            ConstantExpression::NumberLiteral(n, _unit) => Self::NumberLiteral(*n),
            ConstantExpression::BoolLiteral(b) => Self::BoolLiteral(*b),
            ConstantExpression::EnumerationValue(e) => Self::EnumerationValue(e.clone()),
            ConstantExpression::Cast { from, to } => {
                Self::Cast { from: Box::new(Self::from_constant(from)), to: to.clone() }
            }
            ConstantExpression::UnaryOp { sub, op } => {
                Self::UnaryOp { sub: Box::new(Self::from_constant(sub)), op: *op }
            }
            ConstantExpression::Struct { ty, values } => Self::Struct {
                ty: ty.clone(),
                values: values.iter().map(|(k, v)| (k.clone(), Self::from_constant(v))).collect(),
            },
            ConstantExpression::Array { element_ty, values } => Self::Array {
                element_ty: element_ty.clone(),
                values: values.iter().map(Self::from_constant).collect(),
                output: ArrayOutput::Model,
            },
        }
    }

    pub fn default_value_for_type(ty: &Type) -> Option<Self> {
        Some(match ty {
            Type::Invalid
            | Type::Callback { .. }
            | Type::Function { .. }
            | Type::Void
            | Type::InferredProperty
            | Type::InferredCallback
            | Type::ElementReference
            | Type::ArrayOfCoord
            | Type::ArrayOfU16
            | Type::Closure => return None,
            Type::Float32
            | Type::Duration
            | Type::Int32
            | Type::Angle
            | Type::PhysicalLength
            | Type::LogicalLength
            | Type::Rem
            | Type::UnitProduct(_) => Expression::NumberLiteral(0.),
            Type::Percent => Expression::NumberLiteral(1.),
            Type::String => Expression::StringLiteral(SmolStr::default()),
            Type::Color => {
                Expression::Cast { from: Box::new(Expression::NumberLiteral(0.)), to: ty.clone() }
            }
            Type::Image => {
                Expression::ImageReference { resource_ref: ImageReference::None, nine_slice: None }
            }
            Type::Bool => Expression::BoolLiteral(false),
            Type::Model => return None,
            Type::PathData => return None,
            Type::Array(element_ty) => Expression::Array {
                element_ty: (**element_ty).clone(),
                values: Vec::new(),
                output: ArrayOutput::Model,
            },
            Type::Struct(s) => Expression::Struct {
                ty: s.clone(),
                values: s
                    .fields
                    .iter()
                    .map(|(k, v)| {
                        let value = match s.field_defaults.get(k) {
                            Some(default_value) => Expression::from_constant(default_value),
                            None => Expression::default_value_for_type(v)?,
                        };
                        Some((k.clone(), value))
                    })
                    .collect::<Option<_>>()?,
            },
            Type::Easing => Expression::EasingCurve(EasingCurve::default()),
            Type::MouseCursor => {
                let e = crate::typeregister::BUILTIN.enums.BuiltInMouseCursor.clone();
                Expression::MouseCursor(MouseCursorInner::BuiltIn(Box::new(
                    Expression::EnumerationValue(e.default_value()),
                )))
            }
            Type::Brush => Expression::Cast {
                from: Box::new(Expression::default_value_for_type(&Type::Color)?),
                to: Type::Brush,
            },
            Type::Enumeration(enumeration) => {
                Expression::EnumerationValue(enumeration.clone().default_value())
            }
            Type::Keys => Expression::KeysLiteral(Keys::default()),
            Type::DataTransfer => Expression::EmptyDataTransfer,
            Type::ComponentFactory => Expression::EmptyComponentFactory,
            Type::StyledText => Expression::BuiltinFunctionCall {
                #[cfg(feature = "std")]
                source_location: None,
                function: BuiltinFunction::StringToStyledText,
                arguments: vec![Expression::StringLiteral(SmolStr::default())],
            },
        })
    }

    pub fn ty(&self, ctx: &dyn TypeResolutionContext) -> Type {
        match self {
            Self::StringLiteral(_) => Type::String,
            Self::NumberLiteral(_) => Type::Float32,
            Self::BoolLiteral(_) => Type::Bool,
            Self::PropertyReference(prop) => ctx.property_ty(prop).clone(),
            Self::FunctionParameterReference { index } => ctx.arg_type(*index).clone(),
            Self::StoreLocalVariable { .. } => Type::Void,
            Self::ReadLocalVariable { ty, .. } => ty.clone(),
            Self::StructFieldAccess { base, name } => match base.ty(ctx) {
                Type::Struct(s) => s.fields[name].clone(),
                _ => unreachable!(),
            },
            Self::ArrayIndex { array, .. } => match array.ty(ctx) {
                Type::Array(ty) => (*ty).clone(),
                _ => unreachable!(),
            },
            Self::RepeaterPropertyReference { ty, .. } => ty.clone(),
            Self::Cast { to, .. } => to.clone(),
            Self::CodeBlock(sub) => sub.last().map_or(Type::Void, |e| e.ty(ctx)),
            Self::BuiltinFunctionCall { function, .. } => function.ty().return_type.clone(),
            Self::CallBackCall { callback, .. } => match ctx.property_ty(callback) {
                Type::Callback(callback) => callback.return_type.clone(),
                _ => Type::Invalid,
            },
            Self::FunctionCall { function, .. } => ctx.property_ty(function).clone(),
            Self::ExtraBuiltinFunctionCall { return_ty, .. } => return_ty.clone(),
            Self::PropertyAssignment { .. } => Type::Void,
            Self::ModelDataAssignment { .. } => Type::Void,
            Self::ArrayIndexAssignment { .. } => Type::Void,
            Self::SliceIndexAssignment { .. } => Type::Void,
            Self::BinaryExpression { lhs, rhs: _, op } => binary_expression_ty(*op, || lhs.ty(ctx)),
            Self::UnaryOp { sub, .. } => sub.ty(ctx),
            Self::ImageReference { .. } => Type::Image,
            Self::Condition { false_expr, .. } => {
                // A condition has the type of its false branch: loop through `else if` chains.
                let mut expr = &**false_expr;
                while let Self::Condition { false_expr, .. } = expr {
                    expr = false_expr;
                }
                expr.ty(ctx)
            }
            Self::Array { element_ty, .. } => Type::Array(element_ty.clone().into()),
            Self::Struct { ty, .. } => ty.clone().into(),
            Self::EasingCurve(_) => Type::Easing,
            Self::MouseCursor(_) => Type::MouseCursor,
            Self::LinearGradient { .. } => Type::Brush,
            Self::RadialGradient { .. } => Type::Brush,
            Self::ConicGradient { .. } => Type::Brush,
            Self::EnumerationValue(e) => Type::Enumeration(e.enumeration.clone()),
            Self::KeysLiteral(_) => Type::Keys,
            Self::LayoutCacheAccess { .. } => Type::LogicalLength,
            Self::GridRepeaterCacheAccess { .. } => Type::LogicalLength,
            Self::WithLayoutItemInfo { sub_expression, .. } => sub_expression.ty(ctx),
            Self::WithFlexboxLayoutItemInfo { sub_expression, .. } => sub_expression.ty(ctx),
            Self::SolveFlexboxLayoutWithMeasure { .. } => Type::ArrayOfCoord,
            Self::BoxLayoutInfoOrthoWithMeasure { .. } => {
                crate::typeregister::layout_info_type().into()
            }
            Self::FlexboxLayoutInfoCrossAxisWithMeasure { .. } => {
                crate::typeregister::layout_info_type().into()
            }
            Self::WithGridInputData { sub_expression, .. } => sub_expression.ty(ctx),
            Self::MinMax { ty, .. } => ty.clone(),
            Self::EmptyComponentFactory => Type::ComponentFactory,
            Self::EmptyDataTransfer => Type::DataTransfer,
            Self::TranslationReference { .. } => Type::String,
            Self::Closure { .. } => Type::Closure,
            Self::DashArray(_) => Type::ArrayOfCoord,
            Self::DebugHook { expression, .. } => expression.ty(ctx),
        }
    }
}

macro_rules! visit_impl {
    ($self:ident, $visitor:ident, $as_ref:ident, $iter:ident, $values:ident) => {
        match $self {
            Expression::StringLiteral(_) => {}
            Expression::NumberLiteral(_) => {}
            Expression::BoolLiteral(_) => {}
            Expression::PropertyReference(_) => {}
            Expression::FunctionParameterReference { .. } => {}
            Expression::StoreLocalVariable { value, .. } => $visitor(value),
            Expression::ReadLocalVariable { .. } => {}
            Expression::StructFieldAccess { base, .. } => $visitor(base),
            Expression::ArrayIndex { array, index } => {
                $visitor(array);
                $visitor(index);
            }
            Expression::RepeaterPropertyReference { index, .. } => $visitor(index),
            Expression::Cast { from, .. } => $visitor(from),
            Expression::CodeBlock(b) => b.$iter().for_each($visitor),
            Expression::BuiltinFunctionCall { arguments, .. }
            | Expression::CallBackCall { arguments, .. }
            | Expression::FunctionCall { arguments, .. } => arguments.$iter().for_each($visitor),
            Expression::ExtraBuiltinFunctionCall { arguments, .. } => {
                arguments.$iter().for_each($visitor)
            }
            Expression::PropertyAssignment { value, .. } => $visitor(value),
            Expression::ModelDataAssignment { value, .. } => $visitor(value),
            Expression::ArrayIndexAssignment { array, index, value } => {
                $visitor(array);
                $visitor(index);
                $visitor(value);
            }
            Expression::SliceIndexAssignment { value, .. } => {
                $visitor(value);
            }
            Expression::BinaryExpression { lhs, rhs, .. } => {
                $visitor(lhs);
                $visitor(rhs);
            }
            Expression::UnaryOp { sub, .. } => {
                $visitor(sub);
            }
            Expression::ImageReference { .. } => {}
            Expression::Condition { condition, true_expr, false_expr } => {
                $visitor(condition);
                $visitor(true_expr);
                $visitor(false_expr);
            }
            Expression::Array { values, .. } => values.$iter().for_each($visitor),
            Expression::Struct { values, .. } => values.$values().for_each($visitor),
            Expression::EasingCurve(_) => {}
            Expression::MouseCursor(cursor) => match cursor {
                MouseCursorInner::CustomMouseCursor { image, hotspot_x, hotspot_y } => {
                    $visitor(image);
                    $visitor(hotspot_x);
                    $visitor(hotspot_y);
                }
                MouseCursorInner::BuiltIn(e) => {
                    $visitor(e);
                }
            },
            Expression::LinearGradient { angle, color_space: _, stops } => {
                $visitor(angle);
                for (a, b) in stops {
                    $visitor(a);
                    $visitor(b);
                }
            }
            Expression::RadialGradient { center, shape, color_space: _, stops } => {
                if let Some((cx, cy)) = center {
                    $visitor(cx);
                    $visitor(cy);
                }
                for r in shape.$iter() {
                    $visitor(r);
                }
                for (a, b) in stops {
                    $visitor(a);
                    $visitor(b);
                }
            }
            Expression::ConicGradient { from_angle, center, color_space: _, stops } => {
                $visitor(from_angle);
                if let Some((cx, cy)) = center {
                    $visitor(cx);
                    $visitor(cy);
                }
                for (a, b) in stops {
                    $visitor(a);
                    $visitor(b);
                }
            }
            Expression::EnumerationValue(_) => {}
            Expression::KeysLiteral(_) => {}
            Expression::LayoutCacheAccess { repeater_index, .. } => {
                if let Some(repeater_index) = repeater_index {
                    $visitor(repeater_index);
                }
            }
            Expression::GridRepeaterCacheAccess {
                repeater_index,
                stride,
                inner_repeater_index,
                ..
            } => {
                $visitor(repeater_index);
                $visitor(stride);
                if let Some(inner_repeater_index) = inner_repeater_index {
                    $visitor(inner_repeater_index);
                }
            }
            Expression::WithLayoutItemInfo {
                elements,
                repeated_cross_size,
                sub_expression,
                ..
            } => {
                $visitor(sub_expression);
                if let Some(s) = repeated_cross_size {
                    $visitor(s);
                }
                elements.$iter().for_each(|x| match x.$as_ref() {
                    Either::Left(e) => $visitor(e),
                    Either::Right(r) => {
                        if let Some(w) = r.cross_width.$as_ref() {
                            $visitor(w);
                        }
                    }
                });
            }
            Expression::WithFlexboxLayoutItemInfo {
                elements,
                repeated_cross_width,
                sub_expression,
                ..
            } => {
                $visitor(sub_expression);
                if let Some(w) = repeated_cross_width {
                    $visitor(w);
                }
                elements.$iter().for_each(|x| match x.$as_ref() {
                    Either::Left((h, v, f)) => {
                        $visitor(h);
                        $visitor(v);
                        // Visited even when `flex_props_variable` is `None` and the
                        // generators skip `f`: this only over-counts property use,
                        // and the layout's solve binding reads the same properties.
                        $visitor(f);
                    }
                    Either::Right(r) => {
                        if let Some(w) = r.cross_width.$as_ref() {
                            $visitor(w);
                        }
                    }
                });
            }
            Expression::SolveFlexboxLayoutWithMeasure { data, repeater_indices, measure_cells } => {
                $visitor(data);
                $visitor(repeater_indices);
                measure_cells.$iter().for_each(|x| match x {
                    FlexboxMeasureCell::Static { v_info } => $visitor(v_info),
                    FlexboxMeasureCell::Repeated(r) => {
                        if let Some(w) = r.cross_width.$as_ref() {
                            $visitor(w);
                        }
                    }
                    FlexboxMeasureCell::Fixed => {}
                });
            }
            Expression::BoxLayoutInfoOrthoWithMeasure {
                solve_data,
                padding_ortho,
                measure_cells,
            } => {
                $visitor(solve_data);
                $visitor(padding_ortho);
                measure_cells.$iter().for_each(|x| match x {
                    BoxMeasureCell::Static { info } => $visitor(info),
                    BoxMeasureCell::Repeated(r) => {
                        if let Some(w) = r.cross_width.$as_ref() {
                            $visitor(w);
                        }
                    }
                });
            }
            Expression::FlexboxLayoutInfoCrossAxisWithMeasure { arguments, measure_cells } => {
                arguments.$iter().for_each(&mut $visitor);
                measure_cells.$iter().for_each(|x| {
                    if let FlexboxMeasureCell::Static { v_info } = x {
                        $visitor(v_info);
                    }
                });
            }
            Expression::WithGridInputData { elements, sub_expression, .. } => {
                $visitor(sub_expression);
                elements.$iter().filter_map(|x| x.$as_ref().left()).for_each($visitor);
            }
            Expression::MinMax { ty: _, op: _, lhs, rhs } => {
                $visitor(lhs);
                $visitor(rhs);
            }
            Expression::EmptyComponentFactory => {}
            Expression::EmptyDataTransfer => {}
            Expression::TranslationReference { format_args, plural, string_index: _ } => {
                $visitor(format_args);
                if let Some(plural) = plural {
                    $visitor(plural);
                }
            }
            Expression::Closure { expression, .. } => {
                $visitor(expression);
            }
            Expression::DashArray(_) => {}
            Expression::DebugHook { expression, .. } => $visitor(expression),
        }
    };
}

impl Expression {
    /// Call the visitor for each sub-expression (not recursive)
    pub fn visit(&self, mut visitor: impl FnMut(&Self)) {
        visit_impl!(self, visitor, as_ref, iter, values)
    }

    /// Call the visitor for each sub-expression (not recursive)
    pub fn visit_mut(&mut self, mut visitor: impl FnMut(&mut Self)) {
        visit_impl!(self, visitor, as_mut, iter_mut, values_mut)
    }

    /// Visit itself and each sub expression recursively
    pub fn visit_recursive(&self, visitor: &mut dyn FnMut(&Self)) {
        visitor(self);
        self.visit(|e| e.visit_recursive(visitor));
    }

    /// Visit itself and each sub expression recursively
    pub fn visit_recursive_mut(&mut self, visitor: &mut dyn FnMut(&mut Self)) {
        visitor(self);
        self.visit_mut(|e| e.visit_recursive_mut(visitor));
    }

    #[cfg(feature = "std")]
    pub fn visit_property_references(
        &self,
        ctx: &EvaluationContext,
        visitor: &mut dyn FnMut(&MemberReference, &EvaluationContext),
    ) {
        self.visit_recursive(&mut |expr| {
            if let Expression::RepeaterPropertyReference {
                repeater, property, sub_component, ..
            } = expr
            {
                visitor(repeater, ctx);
                let MemberReference::Relative { parent_level, local_reference } = repeater.as_ref()
                else {
                    unreachable!()
                };
                let super::LocalMemberIndex::Repeater(repeater_index) = local_reference.reference
                else {
                    unreachable!()
                };
                ctx.with_reference_scope(
                    *parent_level,
                    &local_reference.sub_component_path,
                    |mut owner| {
                        owner.repeater_index = Some(repeater_index);
                        let child_ctx = EvaluationContext::new_sub_component(
                            ctx.compilation_unit,
                            *sub_component,
                            (),
                            Some(&owner),
                        );
                        visitor(&property.clone().into(), &child_ctx);
                    },
                );
                return;
            }
            let p = match expr {
                Expression::PropertyReference(p) => p,
                Expression::CallBackCall { callback, .. } => callback,
                // The `function` of a call is also a member reference. `property_info`
                // returns nothing for it, so callers that only care about properties
                // ignore it, while callers that track function use can act on it.
                Expression::FunctionCall { function, .. } => function,
                Expression::PropertyAssignment { property, .. } => {
                    if let Some((a, map)) = &ctx.property_info(property).animation {
                        let ctx2 = map.map_context(ctx);
                        a.visit_property_references(&ctx2, visitor);
                    }
                    property
                }
                // FIXME  (should be fine anyway because we mark these as not optimizable)
                Expression::ModelDataAssignment { .. } => return,
                Expression::LayoutCacheAccess { layout_cache_prop, .. } => layout_cache_prop,
                Expression::GridRepeaterCacheAccess { layout_cache_prop, .. } => layout_cache_prop,
                _ => return,
            };
            visitor(p, ctx)
        });
    }
}

pub trait TypeResolutionContext {
    /// The type of the property.
    ///
    /// For reference to function, this is the return type
    fn property_ty(&self, _: &MemberReference) -> &Type;

    // The type of the specified argument when evaluating a callback
    fn arg_type(&self, _index: usize) -> &Type {
        unimplemented!()
    }
}

/// The parent context of the current context when the current context is repeated
#[derive(Clone, Copy)]
pub struct ParentScope<'a> {
    /// The parent sub component
    pub sub_component: SubComponentIdx,
    /// Index of the repeater within the ctx.current_sub_component
    pub repeater_index: Option<RepeatedElementIdx>,
    /// A further parent context when the parent context is itself in a repeater
    pub parent: Option<&'a ParentScope<'a>>,
}

impl<'a> ParentScope<'a> {
    pub fn new<T>(
        ctx: &'a EvaluationContext<'a, T>,
        repeater_index: Option<RepeatedElementIdx>,
    ) -> Self {
        let EvaluationScope::SubComponent(sub_component, parent) = ctx.current_scope else {
            unreachable!()
        };
        Self { sub_component, repeater_index, parent }
    }
}

#[derive(Clone, Copy)]
pub enum EvaluationScope<'a> {
    /// The evaluation context is in a sub component, optionally with information about the repeater parent
    SubComponent(SubComponentIdx, Option<&'a ParentScope<'a>>),
    /// The evaluation context is in a global
    Global(GlobalIdx),
    /// The evaluation context is a constant expression that cannot reference any
    /// properties or elements, such as the default value of a struct field
    Const,
}

#[derive(Clone)]
pub struct EvaluationContext<'a, T = ()> {
    pub compilation_unit: &'a super::CompilationUnit,
    pub current_scope: EvaluationScope<'a>,
    pub generator_state: T,

    /// The callback argument types
    pub argument_types: &'a [Type],
}

impl<'a, T> EvaluationContext<'a, T> {
    pub fn new_sub_component(
        compilation_unit: &'a super::CompilationUnit,
        sub_component: SubComponentIdx,
        generator_state: T,
        parent: Option<&'a ParentScope<'a>>,
    ) -> Self {
        Self {
            compilation_unit,
            current_scope: EvaluationScope::SubComponent(sub_component, parent),
            generator_state,
            argument_types: &[],
        }
    }

    pub fn new_global(
        compilation_unit: &'a super::CompilationUnit,
        global: GlobalIdx,
        generator_state: T,
    ) -> Self {
        Self {
            compilation_unit,
            current_scope: EvaluationScope::Global(global),
            generator_state,
            argument_types: &[],
        }
    }

    /// A context for compiling a constant expression that cannot reference any
    /// properties or elements, such as the default value of a struct field
    /// (see [`crate::langtype::Struct::field_defaults`])
    pub fn new_const(compilation_unit: &'a super::CompilationUnit, generator_state: T) -> Self {
        Self {
            compilation_unit,
            current_scope: EvaluationScope::Const,
            generator_state,
            argument_types: &[],
        }
    }

    #[cfg(feature = "std")]
    pub(crate) fn property_info<'b>(&'b self, prop: &MemberReference) -> PropertyInfoResult<'b> {
        fn match_in_sub_component<'b>(
            cu: &'b super::CompilationUnit,
            sc: &'b super::SubComponent,
            prop: &LocalMemberReference,
            map: ContextMap,
        ) -> PropertyInfoResult<'b> {
            let use_count_and_ty = || {
                let mut sc = sc;
                for i in &prop.sub_component_path {
                    sc = &cu.sub_components[sc.sub_components[*i].ty];
                }
                match &prop.reference {
                    LocalMemberIndex::Property(property_index) => {
                        sc.properties.get(*property_index).map(|x| (&x.use_count, &x.ty))
                    }
                    LocalMemberIndex::Callback(callback_index) => {
                        sc.callbacks.get(*callback_index).map(|x| (&x.use_count, &x.ty))
                    }
                    _ => None,
                }
            };

            let animation = sc.animations.get(prop).map(|a| (a, map.clone()));
            let analysis = sc.prop_analysis.get(&prop.clone().into());
            if let Some(a) = &analysis
                && let Some(init) = a.property_init
            {
                let u = use_count_and_ty();
                return PropertyInfoResult {
                    analysis: Some(&a.analysis),
                    binding: Some((&sc.property_init[init].1, map)),
                    animation,
                    ty: u.map_or(Type::Invalid, |x| x.1.clone()),
                    use_count: u.map(|x| x.0),
                };
            }
            let mut r = if let &[idx, ref rest @ ..] = prop.sub_component_path.as_slice() {
                let prop2 = LocalMemberReference {
                    sub_component_path: rest.to_vec(),
                    reference: prop.reference.clone(),
                };
                match_in_sub_component(
                    cu,
                    &cu.sub_components[sc.sub_components[idx].ty],
                    &prop2,
                    map.deeper_in_sub_component(idx),
                )
            } else {
                let u = use_count_and_ty();
                PropertyInfoResult {
                    ty: u.map_or(Type::Invalid, |x| x.1.clone()),
                    use_count: u.map(|x| x.0),
                    ..Default::default()
                }
            };

            if animation.is_some() {
                r.animation = animation
            };
            if let Some(a) = analysis {
                r.analysis = Some(&a.analysis);
            }
            r
        }

        fn in_global<'a>(
            g: &'a super::GlobalComponent,
            r: &'_ LocalMemberIndex,
            map: ContextMap,
        ) -> PropertyInfoResult<'a> {
            let binding = g.init_values.get(r).map(|b| (b, map));
            match r {
                LocalMemberIndex::Property(index) => {
                    let property_decl = &g.properties[*index];
                    PropertyInfoResult {
                        analysis: Some(&g.prop_analysis[*index]),
                        binding,
                        animation: None,
                        ty: property_decl.ty.clone(),
                        use_count: Some(&property_decl.use_count),
                    }
                }
                LocalMemberIndex::Callback(index) => {
                    let callback_decl = &g.callbacks[*index];
                    PropertyInfoResult {
                        analysis: None,
                        binding,
                        animation: None,
                        ty: callback_decl.ty.clone(),
                        use_count: Some(&callback_decl.use_count),
                    }
                }
                _ => PropertyInfoResult::default(),
            }
        }

        match prop {
            MemberReference::Repeated { .. } => {
                PropertyInfoResult { ty: self.property_ty(prop).clone(), ..Default::default() }
            }
            MemberReference::Relative { parent_level, local_reference } => {
                match self.current_scope {
                    EvaluationScope::Global(g) => {
                        let g = &self.compilation_unit.globals[g];
                        in_global(g, &local_reference.reference, ContextMap::Identity)
                    }
                    EvaluationScope::SubComponent(..) => {
                        // A severed parent chain leaves the reference unresolvable,
                        // like `function_info` also reports.
                        let Some((sc, _)) = self.scope_at_parent_level(*parent_level) else {
                            return PropertyInfoResult::default();
                        };
                        match_in_sub_component(
                            self.compilation_unit,
                            &self.compilation_unit.sub_components[sc],
                            local_reference,
                            ContextMap::from_parent_level(*parent_level),
                        )
                    }
                    EvaluationScope::Const => {
                        panic!("property reference in a constant expression")
                    }
                }
            }
            MemberReference::Global { global_index, member } => {
                let g = &self.compilation_unit.globals[*global_index];
                in_global(g, member, ContextMap::InGlobal(*global_index))
            }
        }
    }

    /// Resolve a reference to a user function, returning the function and the
    /// [`ContextMap`] to evaluate its body in the current context.
    #[cfg(feature = "std")]
    pub(crate) fn function_info<'b>(
        &'b self,
        reference: &MemberReference,
    ) -> Option<(&'b super::Function, ContextMap)> {
        let cu = self.compilation_unit;
        match reference {
            MemberReference::Repeated { .. } => None,
            MemberReference::Relative { parent_level, local_reference } => {
                // Cheap check before walking the scope: most references are not functions.
                let LocalMemberIndex::Function(idx) = local_reference.reference else {
                    return None;
                };
                let (mut sc, _) = self.scope_at_parent_level(*parent_level)?;
                for i in &local_reference.sub_component_path {
                    sc = cu.sub_components[sc].sub_components[*i].ty;
                }
                Some((
                    cu.sub_components[sc].functions.get(idx)?,
                    ContextMap::from_parent_level(*parent_level)
                        .deeper_by_path(&local_reference.sub_component_path),
                ))
            }
            MemberReference::Global { global_index, member } => {
                let LocalMemberIndex::Function(idx) = member else { return None };
                Some((
                    cu.globals[*global_index].functions.get(*idx)?,
                    ContextMap::InGlobal(*global_index),
                ))
            }
        }
    }

    /// Resolve the component that a [`MemberReference::Relative`]
    /// with the given `parent_level` and `sub_component_path` refers to,
    /// and call `f` with a [`ParentScope`] for it,
    /// suitable as the parent scope of e.g. a popup declared there.
    /// Continuation style because the parent chain of a descended sub-component
    /// borrows from the stack.
    pub fn with_reference_scope<R>(
        &self,
        parent_level: usize,
        sub_component_path: &[SubComponentInstanceIdx],
        f: impl FnOnce(ParentScope<'_>) -> R,
    ) -> R {
        fn descend<R>(
            cu: &super::CompilationUnit,
            sc: SubComponentIdx,
            parent: Option<&ParentScope<'_>>,
            path: &[SubComponentInstanceIdx],
            f: impl FnOnce(ParentScope<'_>) -> R,
        ) -> R {
            if let [first, rest @ ..] = path {
                let ps = ParentScope { sub_component: sc, repeater_index: None, parent };
                let child = cu.sub_components[sc].sub_components[*first].ty;
                descend(cu, child, Some(&ps), rest, f)
            } else {
                f(ParentScope { sub_component: sc, repeater_index: None, parent })
            }
        }
        let (sc, parent) =
            self.scope_at_parent_level(parent_level).expect("invalid parent reference");
        descend(self.compilation_unit, sc, parent, sub_component_path, f)
    }

    pub fn current_sub_component(&self) -> Option<&super::SubComponent> {
        let EvaluationScope::SubComponent(i, _) = self.current_scope else { return None };
        self.compilation_unit.sub_components.get(i)
    }

    pub fn with_repeated_scope<R>(
        &self,
        reference: &MemberReference,
        f: impl FnOnce(EvaluationContext<'_, T>) -> R,
    ) -> R
    where
        T: Clone,
    {
        let MemberReference::Repeated { parent_level, sub_component_path, .. } = reference else {
            unreachable!()
        };
        self.with_reference_scope(*parent_level, sub_component_path, |view| {
            let source = self.compilation_unit.sub_components[view.sub_component]
                .collection_source
                .as_ref()
                .unwrap();
            let view_ctx = EvaluationContext::new_sub_component(
                self.compilation_unit,
                view.sub_component,
                (),
                view.parent,
            );
            view_ctx.with_reference_scope(source.parent_level, &[], |mut parent| {
                parent.repeater_index = Some(source.repeater_index);
                f(EvaluationContext::new_sub_component(
                    self.compilation_unit,
                    source.sub_component,
                    self.generator_state.clone(),
                    Some(&parent),
                ))
            })
        })
    }

    pub fn current_global(&self) -> Option<&super::GlobalComponent> {
        let EvaluationScope::Global(i) = self.current_scope else { return None };
        self.compilation_unit.globals.get(i)
    }

    /// The sub-component `parent_level` frames up, with the chain left above it.
    /// `None` if the scope is not a sub-component, or the chain is shorter than that.
    pub fn scope_at_parent_level(
        &self,
        parent_level: usize,
    ) -> Option<(SubComponentIdx, Option<&'a ParentScope<'a>>)> {
        let EvaluationScope::SubComponent(mut sc, mut parent) = self.current_scope else {
            return None;
        };
        for _ in 0..parent_level {
            let p = parent?;
            sc = p.sub_component;
            parent = p.parent;
        }
        Some((sc, parent))
    }

    pub fn parent_sub_component_idx(&self, parent: usize) -> Option<SubComponentIdx> {
        self.scope_at_parent_level(parent).map(|(sc, _)| sc)
    }

    pub fn relative_property_ty(
        &self,
        local_reference: &LocalMemberReference,
        parent_level: usize,
    ) -> &Type {
        if let Some(g) = self.current_global() {
            return match &local_reference.reference {
                LocalMemberIndex::Property(property_idx) => &g.properties[*property_idx].ty,
                LocalMemberIndex::Function(function_idx) => &g.functions[*function_idx].ret_ty,
                LocalMemberIndex::Callback(callback_idx) => &g.callbacks[*callback_idx].ty,
                LocalMemberIndex::Native { .. }
                | LocalMemberIndex::Timer(_)
                | LocalMemberIndex::Repeater(_) => unreachable!(),
            };
        }

        self.sub_component_property_ty(
            self.parent_sub_component_idx(parent_level).unwrap(),
            local_reference,
        )
    }

    pub fn sub_component_property_ty(
        &self,
        sub_component: SubComponentIdx,
        local_reference: &LocalMemberReference,
    ) -> &Type {
        let mut sc = &self.compilation_unit.sub_components[sub_component];
        for i in &local_reference.sub_component_path {
            sc = &self.compilation_unit.sub_components[sc.sub_components[*i].ty];
        }
        match &local_reference.reference {
            LocalMemberIndex::Property(property_index) => &sc.properties[*property_index].ty,
            LocalMemberIndex::Function(function_index) => &sc.functions[*function_index].ret_ty,
            LocalMemberIndex::Callback(callback_index) => &sc.callbacks[*callback_index].ty,
            LocalMemberIndex::Timer(_) => unreachable!("a timer reference has no type"),
            LocalMemberIndex::Repeater(_) => unreachable!("a repeater reference has no type"),
            LocalMemberIndex::Native { item_index, prop_name, .. } => {
                if prop_name.is_empty() {
                    return &Type::ElementReference;
                }
                if prop_name == "elements" {
                    // The `Path::elements` property is not in the NativeClass
                    return &Type::PathData;
                }
                if prop_name == "stroke-dash-array" {
                    return &Type::ArrayOfCoord;
                }
                let item = &sc.items[*item_index];
                item.ty.lookup_property(prop_name).unwrap_or_else(|| {
                    panic!("Failed to lookup property '{prop_name}' for '{}'", item.name)
                })
            }
        }
    }
}

impl<T> TypeResolutionContext for EvaluationContext<'_, T> {
    fn property_ty(&self, prop: &MemberReference) -> &Type {
        match prop {
            MemberReference::Repeated { sub_component, local_reference, .. } => {
                self.sub_component_property_ty(*sub_component, local_reference)
            }
            MemberReference::Relative { parent_level, local_reference } => {
                self.relative_property_ty(local_reference, *parent_level)
            }
            MemberReference::Global { global_index, member } => {
                let g = &self.compilation_unit.globals[*global_index];
                match member {
                    LocalMemberIndex::Property(property_idx) => &g.properties[*property_idx].ty,
                    LocalMemberIndex::Function(function_idx) => &g.functions[*function_idx].ret_ty,
                    LocalMemberIndex::Callback(callback_idx) => &g.callbacks[*callback_idx].ty,
                    LocalMemberIndex::Native { .. }
                    | LocalMemberIndex::Timer(_)
                    | LocalMemberIndex::Repeater(_) => unreachable!(),
                }
            }
        }
    }

    fn arg_type(&self, index: usize) -> &Type {
        &self.argument_types[index]
    }
}

#[cfg(feature = "std")]
#[derive(Default, Debug)]
pub(crate) struct PropertyInfoResult<'a> {
    pub analysis: Option<&'a crate::property_analysis::PropertyAnalysis>,
    pub binding: Option<(&'a super::BindingExpression, ContextMap)>,
    pub animation: Option<(&'a Expression, ContextMap)>,
    pub ty: Type,
    pub use_count: Option<&'a core::cell::Cell<usize>>,
}

/// Maps between two evaluation context.
/// This allows to go from the current subcomponents context, to the context
/// relative to the binding we want to inline
#[cfg(feature = "std")]
#[derive(Debug, Clone)]
pub(crate) enum ContextMap {
    Identity,
    InSubElement { path: Vec<SubComponentInstanceIdx>, parent: usize },
    InGlobal(GlobalIdx),
}

#[cfg(feature = "std")]
impl ContextMap {
    fn from_parent_level(parent_level: usize) -> Self {
        if parent_level == 0 {
            ContextMap::Identity
        } else {
            ContextMap::InSubElement { parent: parent_level, path: Vec::new() }
        }
    }

    fn deeper_in_sub_component(self, sub: SubComponentInstanceIdx) -> Self {
        match self {
            ContextMap::Identity => ContextMap::InSubElement { parent: 0, path: vec![sub] },
            ContextMap::InSubElement { mut path, parent } => {
                path.push(sub);
                ContextMap::InSubElement { path, parent }
            }
            ContextMap::InGlobal(_) => panic!(),
        }
    }

    fn deeper_by_path(self, path: &[SubComponentInstanceIdx]) -> Self {
        path.iter().fold(self, |m, sub| m.deeper_in_sub_component(*sub))
    }

    pub fn map_property_reference(&self, p: &MemberReference) -> MemberReference {
        match self {
            ContextMap::Identity => p.clone(),
            ContextMap::InSubElement { path, parent } => match p {
                MemberReference::Repeated {
                    parent_level,
                    sub_component_path,
                    sub_component,
                    local_reference,
                } => MemberReference::Repeated {
                    parent_level: *parent_level + *parent,
                    sub_component_path: path.iter().chain(sub_component_path).copied().collect(),
                    sub_component: *sub_component,
                    local_reference: local_reference.clone(),
                },
                MemberReference::Relative { parent_level, local_reference } => {
                    MemberReference::Relative {
                        parent_level: *parent_level + *parent,
                        local_reference: LocalMemberReference {
                            sub_component_path: path
                                .iter()
                                .chain(local_reference.sub_component_path.iter())
                                .copied()
                                .collect(),
                            reference: local_reference.reference.clone(),
                        },
                    }
                }
                MemberReference::Global { .. } => p.clone(),
            },
            ContextMap::InGlobal(global_index) => match p {
                MemberReference::Repeated { .. } => {
                    unreachable!("a global cannot contain a repeated component reference")
                }
                MemberReference::Relative { parent_level, local_reference } => {
                    assert!(local_reference.sub_component_path.is_empty());
                    assert_eq!(*parent_level, 0);
                    MemberReference::Global {
                        global_index: *global_index,
                        member: local_reference.reference.clone(),
                    }
                }
                g @ MemberReference::Global { .. } => g.clone(),
            },
        }
    }

    pub fn map_expression(&self, e: &mut Expression) {
        match e {
            Expression::RepeaterPropertyReference { repeater, .. } => {
                **repeater = self.map_property_reference(repeater);
            }
            Expression::PropertyReference(p)
            | Expression::CallBackCall { callback: p, .. }
            | Expression::FunctionCall { function: p, .. }
            | Expression::PropertyAssignment { property: p, .. }
            | Expression::LayoutCacheAccess { layout_cache_prop: p, .. }
            | Expression::GridRepeaterCacheAccess { layout_cache_prop: p, .. } => {
                *p = self.map_property_reference(p);
            }
            Expression::ModelDataAssignment { level, .. } => match self {
                ContextMap::Identity => (),
                ContextMap::InSubElement { path, parent } => {
                    assert!(path.is_empty());
                    *level += *parent;
                }
                ContextMap::InGlobal(_) => unreachable!(),
            },
            _ => (),
        }
        e.visit_mut(|e| self.map_expression(e))
    }

    pub fn map_context<'a>(&self, ctx: &EvaluationContext<'a>) -> EvaluationContext<'a> {
        match self {
            ContextMap::Identity => ctx.clone(),
            ContextMap::InSubElement { path, parent } => {
                // Keep the parent chain of the frame we land on: an expression there may
                // itself have `parent_level > 0` references, and they resolve in that frame.
                let (mut sc, parent_scope) =
                    ctx.scope_at_parent_level(*parent).expect("invalid parent reference");
                for i in path {
                    sc = ctx.compilation_unit.sub_components[sc].sub_components[*i].ty;
                }
                EvaluationContext::new_sub_component(ctx.compilation_unit, sc, (), parent_scope)
            }
            ContextMap::InGlobal(g) => EvaluationContext::new_global(ctx.compilation_unit, *g, ()),
        }
    }
}
