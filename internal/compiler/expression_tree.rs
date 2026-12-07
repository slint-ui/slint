// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

use crate::builtin_functions::BuiltinFunction;
use crate::diagnostics::{BuildDiagnostics, Help, SourceLocation, Spanned, Suggestion};
use crate::element_type::{BuiltinElement, PropertyLookupMode};
use crate::expression_types::{
    EasingCurve, GradientColorSpace, ImageReference, MinMaxOp, MouseCursorInner, OperatorClass,
    RadialGradientShape, Unit, operator_class,
};
use crate::langtype::{ConstantExpression, EnumerationValue, Keys, Struct, Type};
use crate::lookup::{LookupCtx, TypeSpecificLookup};
use crate::native_class::{BuiltinPropertyDefault, PropertyVisibility};
use crate::object_tree::*;
use crate::parser::{NodeOrToken, SyntaxKind, SyntaxNode, SyntaxToken};
use crate::symbol_counters::SymbolCounters;
use crate::typeregister;
use core::cell::RefCell;
use smol_str::{SmolStr, format_smolstr};
use std::cell::Cell;
use std::collections::BTreeMap;
use std::rc::{Rc, Weak};
use std::sync::Arc;

// FIXME remove the pub
pub use crate::namedreference::NamedReference;
pub use crate::passes::resolving;

/// It is const if the return value only depends on its argument and has no side effect
fn builtin_function_is_const(
    function: &BuiltinFunction,
    global_analysis: Option<&crate::passes::GlobalAnalysis>,
) -> bool {
    match function {
        BuiltinFunction::GetWindowScaleFactor => {
            global_analysis.is_some_and(|x| x.const_scale_factor.is_some())
        }
        BuiltinFunction::GetWindowDefaultFontSize => {
            global_analysis.is_some_and(|x| x.default_font_size.is_const())
        }
        BuiltinFunction::AnimationTick => false,
        BuiltinFunction::ColorScheme => false,
        BuiltinFunction::AccentColor => false,
        BuiltinFunction::ReducedMotion => false,
        BuiltinFunction::SupportsNativeMenuBar => false,
        BuiltinFunction::SetupMenuBar => false,
        BuiltinFunction::SetupSystemTrayIcon => false,
        BuiltinFunction::MonthDayCount => false,
        BuiltinFunction::MonthOffset => false,
        BuiltinFunction::FormatDate => false,
        BuiltinFunction::DateNow => false,
        BuiltinFunction::ValidDate => false,
        BuiltinFunction::ParseDate => false,
        BuiltinFunction::DecimalSeparator => false,
        BuiltinFunction::DefaultWindowTitle => false,
        // Even if it is not pure, we optimize it away anyway
        BuiltinFunction::Debug => true,
        BuiltinFunction::Mod
        | BuiltinFunction::Round
        | BuiltinFunction::Ceil
        | BuiltinFunction::Floor
        | BuiltinFunction::Abs
        | BuiltinFunction::Sqrt
        | BuiltinFunction::Cos
        | BuiltinFunction::Sin
        | BuiltinFunction::Tan
        | BuiltinFunction::ACos
        | BuiltinFunction::ASin
        | BuiltinFunction::Log
        | BuiltinFunction::Ln
        | BuiltinFunction::Pow
        | BuiltinFunction::Exp
        | BuiltinFunction::ATan
        | BuiltinFunction::ATan2
        | BuiltinFunction::ToStringUnlocalized => true,
        // The result depends on the locale's decimal separator, like DecimalSeparator.
        // The constant propagation folds the locale-independent cases and promotes
        // their binding back to constant.
        BuiltinFunction::ToFixed
        | BuiltinFunction::ToPrecision
        | BuiltinFunction::StringToFloat
        | BuiltinFunction::StringIsFloat => false,
        BuiltinFunction::SetFocusItem | BuiltinFunction::ClearFocusItem => false,
        BuiltinFunction::ShowPopupWindow
        | BuiltinFunction::ClosePopupWindow
        | BuiltinFunction::ShowPopupMenu
        | BuiltinFunction::ShowPopupMenuInternal => false,
        BuiltinFunction::SetSelectionOffsets
        | BuiltinFunction::TextInputSelectAll
        | BuiltinFunction::TextInputClearSelection
        | BuiltinFunction::TextInputCut
        | BuiltinFunction::TextInputCopy
        | BuiltinFunction::TextInputPaste
        | BuiltinFunction::TextInputUndo
        | BuiltinFunction::TextInputRedo
        | BuiltinFunction::StyledTextSetSelectionOffsets
        | BuiltinFunction::StyledTextSelectAll
        | BuiltinFunction::StyledTextClearSelection
        | BuiltinFunction::StyledTextCopy
        | BuiltinFunction::SwipeGestureHandlerCancel
        | BuiltinFunction::ContextMenuClose
        | BuiltinFunction::WindowClose
        | BuiltinFunction::WindowHide => false,
        BuiltinFunction::HasSelection
        | BuiltinFunction::StyledTextHasSelection
        | BuiltinFunction::ContextMenuIsOpen => false,
        BuiltinFunction::ItemFontMetrics => false, // depends also on Window's font properties
        BuiltinFunction::StringIsEmpty
        | BuiltinFunction::StringCharacterCount
        | BuiltinFunction::StringToLowercase
        | BuiltinFunction::StringToUppercase
        | BuiltinFunction::StringStartsWith
        | BuiltinFunction::StringEndsWith
        | BuiltinFunction::StringReplaceAll
        | BuiltinFunction::KeysToString => true,
        BuiltinFunction::ColorRgbaStruct
        | BuiltinFunction::ColorHsvaStruct
        | BuiltinFunction::ColorOklchStruct
        | BuiltinFunction::ColorBrighter
        | BuiltinFunction::ColorDarker
        | BuiltinFunction::ColorTransparentize
        | BuiltinFunction::ColorMix
        | BuiltinFunction::ColorWithAlpha => true,
        // On the web, the browser loads images asynchronously, so the size is initially 0/0
        // and updates once the image is loaded. Calls to this function must stay within a
        // binding so that the property notification kicks in when the code may run on the web.
        BuiltinFunction::ImageSize => global_analysis.is_some_and(|x| x.const_image_sizes),
        BuiltinFunction::ArrayLength => true,
        BuiltinFunction::ArrayPush
        | BuiltinFunction::ArrayRemove
        | BuiltinFunction::ArrayInsert => false,
        BuiltinFunction::Rgb => true,
        BuiltinFunction::Hsv => true,
        BuiltinFunction::Oklch => true,
        BuiltinFunction::SetTextInputFocused => false,
        BuiltinFunction::TextInputFocused => false,
        BuiltinFunction::ImplicitLayoutInfo(_) => false,
        BuiltinFunction::ItemAbsolutePosition => true,
        BuiltinFunction::RegisterCustomFontByPath
        | BuiltinFunction::RegisterCustomFontByMemory
        | BuiltinFunction::RegisterBitmapFont => false,
        BuiltinFunction::Translate => false,
        BuiltinFunction::Use24HourFormat => false,
        BuiltinFunction::UpdateTimers => false,
        BuiltinFunction::DetectOperatingSystem => true,
        BuiltinFunction::StartTimer => false,
        BuiltinFunction::StopTimer => false,
        BuiltinFunction::RestartTimer => false,
        BuiltinFunction::ParseMarkdown => false,
        BuiltinFunction::StringToStyledText => true,
        BuiltinFunction::ColorToStyledText => true,
        BuiltinFunction::OpenUrl => false,
        BuiltinFunction::MacosBringAllWindowsToFront => false,
        BuiltinFunction::PathPointAt => true,
        BuiltinFunction::PathAngleAt => true,
        BuiltinFunction::ArrayAny | BuiltinFunction::ArrayAll | BuiltinFunction::ArrayFindIndex => {
            true
        }
        BuiltinFunction::ScrollTo | BuiltinFunction::EnsureVisible => false,
        BuiltinFunction::ListViewEnsureRowVisible => false,
        BuiltinFunction::ShaderEffectSetSource => false,
    }
}

#[derive(Debug, Clone)]
/// A builtin function which is handled by the compiler pass
///
/// Builtin function expect their arguments in one and a specific type, so that's easier
/// for the generator. Macro however can do some transformation on their argument.
///
pub enum BuiltinMacroFunction {
    /// Transform `min(a, b, c, ..., z)` into a series of conditional expression and comparisons
    Min,
    /// Transform `max(a, b, c, ..., z)` into  a series of conditional expression and comparisons
    Max,
    /// Transforms `clamp(v, min, max)` into a series of min/max calls
    Clamp,
    /// Add the right conversion operations so that the return type is the same as the argument type
    Mod,
    /// Add the right conversion operations so that the return type is the same as the argument type
    Abs,
    /// Equivalent to `x < 0 ? -1 : 1`
    Sign,
    CubicBezier,
    /// The argument can be r,g,b,a or r,g,b and they can be percentages or integer.
    /// transform the argument so it is always rgb(r, g, b, a) with r, g, b between 0 and 255.
    Rgb,
    Hsv,
    Oklch,
    /// transform `debug(a, b, c)` into debug `a + " " + b + " " + c`
    Debug,
    ArrayPush,
    ArrayRemove,
    ArrayInsert,
    /// Transforms `array.index-of(value)` into `array.find-index((x) => x == value)`
    ArrayIndexOf,
    CustomMouseCursor,
    Spring,
}

/// The base of a Expression::FunctionCall
#[derive(Debug, Clone)]
pub enum Callable {
    Callback(NamedReference),
    Function(NamedReference),
    Builtin(BuiltinFunction),
}
impl Callable {
    pub fn ty(&self) -> Type {
        match self {
            Callable::Callback(nr) => nr.ty(),
            Callable::Function(nr) => nr.ty(),
            Callable::Builtin(b) => Type::Function(b.ty()),
        }
    }
}
impl From<BuiltinFunction> for Callable {
    fn from(function: BuiltinFunction) -> Self {
        Self::Builtin(function)
    }
}

/// The three places a `.slint` file writes a conditional.
#[derive(Debug, Clone)]
pub enum ConditionLocation {
    /// The `?` of a `?:`.
    Question(SourceLocation),
    /// A state's name, and the `when` of its condition.
    StateSelection { name: SourceLocation, when: SourceLocation },
    /// The property a state changes.
    StateChange(SourceLocation),
}

/// The Expression is held by properties, so it should not hold any strong references to node from the object_tree
#[derive(Debug, Clone, Default)]
pub enum Expression {
    /// Something went wrong (and an error will be reported)
    #[default]
    Invalid,
    /// We haven't done the lookup yet
    Uncompiled(SyntaxNode),

    /// A string literal. The .0 is the content of the string, without the quotes
    StringLiteral(SmolStr),
    /// Number
    NumberLiteral(f64, Unit),
    /// Bool
    BoolLiteral(bool),

    /// Reference to the property
    PropertyReference(NamedReference),

    /// A read of a collection length or expansion index, lowered by `lower_slot_collections`.
    SlotCollectionMetadata(NamedReference),

    /// A reference to a specific element. This isn't possible to create in .slint syntax itself, but intermediate passes may generate this
    /// type of expression.
    ElementReference(Weak<RefCell<Element>>),

    /// Reference to the index variable of a repeater
    ///
    /// Example: `idx`  in `for xxx[idx] in ...`.   The element is the reference to the
    /// element that is repeated
    RepeaterIndexReference {
        element: Weak<RefCell<Element>>,
    },

    /// Reference to the model variable of a repeater
    ///
    /// Example: `xxx`  in `for xxx[idx] in ...`.   The element is the reference to the
    /// element that is repeated
    RepeaterModelReference {
        element: Weak<RefCell<Element>>,
    },

    /// Reference the parameter at the given index of the current function.
    FunctionParameterReference {
        index: usize,
        ty: Type,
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

    /// Cast an expression to the given type
    Cast {
        from: Box<Expression>,
        to: Type,
    },

    /// a code block with different expression
    CodeBlock(Vec<Expression>),

    /// A function call
    FunctionCall {
        function: Callable,
        arguments: Vec<Expression>,
        source_location: Option<SourceLocation>,
    },

    /// A SelfAssignment or an Assignment.  When op is '=' this is a simple assignment.
    SelfAssignment {
        lhs: Box<Expression>,
        rhs: Box<Expression>,
        /// '+', '-', '/', '*', or '='
        op: char,
        node: Option<NodeOrToken>,
    },

    BinaryExpression {
        lhs: Box<Expression>,
        rhs: Box<Expression>,
        /// '+', '-', '/', '*', '=', '!', '<', '>', '≤', '≥', '&', '|'
        op: char,
        /// The operator token, when written in the source.
        source_location: Option<SourceLocation>,
    },

    UnaryOp {
        sub: Box<Expression>,
        /// '+', '-', '!'
        op: char,
    },

    ImageReference {
        resource_ref: ImageReference,
        source_location: Option<SourceLocation>,
        nine_slice: Option<[u16; 4]>,
    },

    Condition {
        condition: Box<Expression>,
        true_expr: Box<Expression>,
        false_expr: Box<Expression>,
        /// Where the source writes the conditional, when it writes one.
        source_location: Option<ConditionLocation>,
    },

    Array {
        element_ty: Type,
        values: Vec<Expression>,
    },
    Struct {
        ty: Arc<Struct>,
        values: BTreeMap<SmolStr, Expression>,
    },

    PathData(Path),

    EasingCurve(EasingCurve),

    EmptyDataTransfer,

    MouseCursor(MouseCursorInner<Expression>),

    LinearGradient {
        angle: Box<Expression>,
        /// The color space stops are interpolated in, corresponding to CSS's `in <space>`.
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
        /// The color space stops are interpolated in, corresponding to CSS's `in <space>`.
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
        /// The color space stops are interpolated in, corresponding to CSS's `in <space>`.
        color_space: GradientColorSpace,
        /// First expression in the tuple is a color, second expression is the stop angle
        stops: Vec<(Expression, Expression)>,
    },

    EnumerationValue(EnumerationValue),

    Keys(Keys),

    ReturnStatement(Option<Box<Expression>>),

    /// Standard cache access (see docs/development/layout-system.md)
    LayoutCacheAccess {
        /// This property holds an array of entries
        layout_cache_prop: NamedReference,
        /// The index into that array. If repeater_index is None, then the code will be `layout_cache_prop[index]`
        index: usize,
        /// When set, this is the index within a repeater, and the index is then the location of another offset.
        /// The code will be `layout_cache_prop[layout_cache_prop[index] + repeater_index * entries_per_item]`
        /// Not used by GridLayout (see GridRepeaterCacheAccess)
        repeater_index: Option<Box<Expression>>,
        /// The number of entries to skip per repeater iteration:
        /// 2 for pos+size, 4 for flex x+y+w+, 4 for grid organized data
        /// This is only used when repeater_index is set
        entries_per_item: usize,
    },

    /// Two-level indirection for grid layouts with repeaters (see docs/development/layout-system.md).
    GridRepeaterCacheAccess {
        /// This property holds an array of entries
        layout_cache_prop: NamedReference,
        /// The index of the jump cell
        index: usize,
        /// The outer repeater index.
        repeater_index: Box<Expression>,
        /// Total cache entries per outer row (= step * entries_per_item).
        /// A compile-time literal for static rows; a runtime cache read for rows
        /// that contain inner repeaters (see lower_layout.rs for construction details).
        stride: Box<Expression>,
        /// Offset within a row's data block (e.g. k*2 for pos, k*2+1 for size).
        child_offset: usize,
        /// For nested repeaters: the inner repeater index.
        inner_repeater_index: Option<Box<Expression>>,
        /// For nested repeaters: stride per inner repeater iteration (2 for coordinate cache, 4 for organized data).
        entries_per_item: usize,
    },

    /// Organize a grid layout, i.e. decide what goes where
    OrganizeGridLayout(crate::layout::GridLayout),

    /// Compute the LayoutInfo for the given box layout.
    /// The orientation is the orientation of the cache, not the orientation of the layout.
    ComputeBoxLayoutInfo {
        layout: crate::layout::BoxLayout,
        orientation: crate::expression_types::Orientation,
        /// only set in `layoutinfo-v-with-constraint`
        cross_axis_size: Option<Box<Expression>>,
    },
    ComputeGridLayoutInfo {
        layout_organized_data_prop: NamedReference,
        layout: crate::layout::GridLayout,
        orientation: crate::expression_types::Orientation,
        /// only set in `layoutinfo-v-with-constraint`
        cross_axis_size: Option<Box<Expression>>,
    },
    /// Determine the coordinates of the items in the given orientation.
    SolveBoxLayout(crate::layout::BoxLayout, crate::expression_types::Orientation),
    SolveGridLayout {
        layout_organized_data_prop: NamedReference,
        layout: crate::layout::GridLayout,
        orientation: crate::expression_types::Orientation,
    },
    /// Solve a FlexboxLayout - returns positions for all items (x, y, width, height per item)
    SolveFlexboxLayout(crate::layout::FlexboxLayout),
    /// Compute the LayoutInfo for the given FlexboxLayout.
    ComputeFlexboxLayoutInfo {
        layout: crate::layout::FlexboxLayout,
        orientation: crate::expression_types::Orientation,
        /// The width parameter in `layoutinfo-v-with-constraint`, the flex's
        /// own height in `layoutinfo-h-at-own-height`
        cross_axis_size: Option<Box<Expression>>,
    },

    MinMax {
        ty: Type,
        op: MinMaxOp,
        lhs: Box<Expression>,
        rhs: Box<Expression>,
    },

    DebugHook {
        expression: Box<Expression>,
        id: ElementProperty,
        /// True if this hook was materialized for a property that had no binding in the source.
        /// Passes should treat a synthetic hook as "no binding" — the same as `Expression::Invalid`.
        synthetic: bool,
    },

    EmptyComponentFactory,

    Closure {
        arg_name: SmolStr,
        expression: Box<Expression>,
    },

    /// A pre-parsed `Path.stroke-dash-array`, packed for `Type::ArrayOfCoord`.
    DashArray(Vec<f32>),

    /// The values, each a number, packed for `Type::ArrayOfCoord`.
    PackedFloats(Vec<Expression>),

    /// The values, each an image, packed for `Type::ArrayOfImage`.
    PackedImages(Vec<Expression>),

    /// `@shader-url("...")`, which `lower_shader_effects` replaces with the file's contents.
    ShaderReference {
        path: crate::source_path::SourcePath,
        source_location: SourceLocation,
    },

    /// `@element-image(element)`, an image of the element and its children.
    /// `lower_shader_effects` turns it into a texture of a `ShaderEffect`.
    ElementImage {
        /// An `Expression::ElementReference`
        element: Box<Expression>,
        source_location: SourceLocation,
    },
}

/// The type of a binary expression with the given operator and operand types
pub fn binary_expression_ty(
    op: char,
    lhs_ty: impl FnOnce() -> Type,
    rhs_ty: impl FnOnce() -> Type,
) -> Type {
    if operator_class(op) != OperatorClass::ArithmeticOp {
        Type::Bool
    } else if op == '+' || op == '-' {
        let (rhs_ty, lhs_ty) = (rhs_ty(), lhs_ty());
        if rhs_ty == lhs_ty { rhs_ty } else { Type::Invalid }
    } else {
        debug_assert!(op == '*' || op == '/');
        let unit_vec = |ty| {
            if let Type::UnitProduct(v) = ty {
                v
            } else if let Some(u) = ty.default_unit() {
                vec![(u, 1)]
            } else {
                Vec::new()
            }
        };
        let mut l_units = unit_vec(lhs_ty());
        let mut r_units = unit_vec(rhs_ty());
        if op == '/' {
            for (_, power) in &mut r_units {
                *power = -*power;
            }
        }
        for (unit, power) in r_units {
            if let Some((_, p)) = l_units.iter_mut().find(|(u, _)| *u == unit) {
                *p += power;
            } else {
                l_units.push((unit, power));
            }
        }

        // normalize the vector by removing empty and sorting
        l_units.retain(|(_, p)| *p != 0);
        l_units.sort_unstable_by(|(u1, p1), (u2, p2)| match p2.cmp(p1) {
            std::cmp::Ordering::Equal => u1.cmp(u2),
            x => x,
        });

        if l_units.is_empty() {
            Type::Float32
        } else if l_units.len() == 1 && l_units[0].1 == 1 {
            l_units[0].0.ty()
        } else {
            Type::UnitProduct(l_units)
        }
    }
}

impl Expression {
    /// The property this expression reads, or the callback or function it calls
    pub fn referenced_property(&self) -> Option<&NamedReference> {
        match self {
            Expression::PropertyReference(nr)
            | Expression::SlotCollectionMetadata(nr)
            | Expression::FunctionCall {
                function: Callable::Callback(nr) | Callable::Function(nr),
                ..
            } => Some(nr),
            _ => None,
        }
    }

    /// Return the type of this property
    pub fn ty(&self) -> Type {
        match self {
            Expression::Invalid => Type::Invalid,
            Expression::Uncompiled(_) => Type::Invalid,
            Expression::StringLiteral(_) => Type::String,
            Expression::NumberLiteral(_, unit) => unit.ty(),
            Expression::BoolLiteral(_) => Type::Bool,
            Expression::PropertyReference(nr) | Expression::SlotCollectionMetadata(nr) => nr.ty(),
            Expression::ElementReference(_) => Type::ElementReference,
            Expression::RepeaterIndexReference { .. } => Type::Int32,
            Expression::RepeaterModelReference { element } => element
                .upgrade()
                .unwrap()
                .borrow()
                .repeated
                .as_ref()
                .map_or(Type::Invalid, |e| model_inner_type(&e.model)),
            Expression::FunctionParameterReference { ty, .. } => ty.clone(),
            Expression::StructFieldAccess { base, name } => match base.ty() {
                Type::Struct(s) => s.fields.get(name.as_str()).unwrap_or(&Type::Invalid).clone(),
                _ => Type::Invalid,
            },
            Expression::ArrayIndex { array, .. } => match array.ty() {
                Type::Array(ty) => (*ty).clone(),
                _ => Type::Invalid,
            },
            Expression::Cast { to, .. } => to.clone(),
            Expression::CodeBlock(sub) => sub.last().map_or(Type::Void, |e| e.ty()),
            Expression::FunctionCall { function, .. } => match function.ty() {
                Type::Function(f) | Type::Callback(f) => f.return_type.clone(),
                _ => Type::Invalid,
            },
            Expression::SelfAssignment { .. } => Type::Void,
            Expression::ImageReference { .. } => Type::Image,
            Expression::Condition { .. } => {
                // Merging the types is associative, so an `else if` chain merges from
                // the top instead of recursing into its false branches.
                let merge = |a: Type, b: Type| {
                    if a == b || b == Type::Invalid {
                        a
                    } else if a == Type::Invalid {
                        b
                    } else {
                        Type::Void
                    }
                };
                let mut ty = Type::Invalid;
                let mut expr = self;
                while let Expression::Condition { true_expr, false_expr, .. } = expr {
                    ty = merge(ty, true_expr.ty());
                    expr = false_expr;
                }
                merge(ty, expr.ty())
            }
            Expression::BinaryExpression { op, lhs, rhs, .. } => {
                binary_expression_ty(*op, || lhs.ty(), || rhs.ty())
            }
            Expression::UnaryOp { sub, .. } => sub.ty(),
            Expression::Array { element_ty, .. } => Type::Array(Arc::new(element_ty.clone())),
            Expression::Struct { ty, .. } => ty.clone().into(),
            Expression::PathData { .. } => Type::PathData,
            Expression::EmptyDataTransfer => Type::DataTransfer,
            Expression::StoreLocalVariable { .. } => Type::Void,
            Expression::ReadLocalVariable { ty, .. } => ty.clone(),
            Expression::EasingCurve(_) => Type::Easing,
            Expression::MouseCursor(_) => Type::MouseCursor,
            Expression::LinearGradient { .. } => Type::Brush,
            Expression::RadialGradient { .. } => Type::Brush,
            Expression::ConicGradient { .. } => Type::Brush,
            Expression::EnumerationValue(value) => Type::Enumeration(value.enumeration.clone()),
            Expression::Keys(_) => Type::Keys,
            // invalid because the expression is unreachable
            Expression::ReturnStatement(_) => Type::Invalid,
            Expression::LayoutCacheAccess { .. } => Type::LogicalLength,
            Expression::GridRepeaterCacheAccess { .. } => Type::LogicalLength,
            Expression::OrganizeGridLayout(..) => Type::ArrayOfU16,
            Expression::ComputeBoxLayoutInfo { .. } => typeregister::layout_info_type().into(),
            Expression::ComputeGridLayoutInfo { .. } => typeregister::layout_info_type().into(),
            Expression::SolveBoxLayout(..) => Type::ArrayOfCoord,
            Expression::SolveGridLayout { .. } => Type::ArrayOfCoord,
            Expression::SolveFlexboxLayout(..) => Type::ArrayOfCoord,
            Expression::ComputeFlexboxLayoutInfo { .. } => typeregister::layout_info_type().into(),
            Expression::MinMax { ty, .. } => ty.clone(),
            Expression::EmptyComponentFactory => Type::ComponentFactory,
            Expression::DebugHook { expression, .. } => expression.ty(),
            Expression::Closure { .. } => Type::Closure,
            Expression::DashArray(_) => Type::ArrayOfCoord,
            Expression::PackedFloats(_) => Type::ArrayOfCoord,
            Expression::PackedImages(_) => Type::ArrayOfImage,
            Expression::ShaderReference { .. } => Type::Shader,
            Expression::ElementImage { .. } => Type::Image,
        }
    }

    /// Call the visitor for each sub-expression.  (note: this function does not recurse)
    pub fn visit(&self, mut visitor: impl FnMut(&Self)) {
        self.visit_dyn(&mut visitor)
    }

    fn visit_dyn(&self, visitor: &mut dyn FnMut(&Self)) {
        match self {
            Expression::Invalid => {}
            Expression::Uncompiled(_) => {}
            Expression::StringLiteral(_) => {}
            Expression::NumberLiteral(_, _) => {}
            Expression::BoolLiteral(_) => {}
            Expression::PropertyReference(_) | Expression::SlotCollectionMetadata(_) => {}
            Expression::FunctionParameterReference { .. } => {}
            Expression::ElementReference(_) => {}
            Expression::StructFieldAccess { base, .. } => visitor(base),
            Expression::ArrayIndex { array, index } => {
                visitor(array);
                visitor(index);
            }
            Expression::RepeaterIndexReference { .. } => {}
            Expression::RepeaterModelReference { .. } => {}
            Expression::Cast { from, .. } => visitor(from),
            Expression::CodeBlock(sub) => {
                sub.iter().for_each(visitor);
            }
            Expression::FunctionCall { function: _, arguments, source_location: _ } => {
                arguments.iter().for_each(visitor);
            }
            Expression::SelfAssignment { lhs, rhs, .. } => {
                visitor(lhs);
                visitor(rhs);
            }
            Expression::ImageReference { .. } => {}
            Expression::Condition { condition, true_expr, false_expr, .. } => {
                visitor(condition);
                visitor(true_expr);
                visitor(false_expr);
            }
            Expression::BinaryExpression { lhs, rhs, .. } => {
                visitor(lhs);
                visitor(rhs);
            }
            Expression::UnaryOp { sub, .. } => visitor(sub),
            Expression::Array { values, .. } => {
                for x in values {
                    visitor(x);
                }
            }
            Expression::Struct { values, .. } => {
                for x in values.values() {
                    visitor(x);
                }
            }
            Expression::PathData(data) => match data {
                Path::Elements(elements) => {
                    for element in elements {
                        element.bindings.values().for_each(|binding| visitor(&binding.borrow()))
                    }
                }
                Path::Events(events, coordinates) => {
                    events.iter().chain(coordinates.iter()).for_each(visitor);
                }
                Path::Commands(commands) => visitor(commands),
            },
            Expression::EmptyDataTransfer => {}
            Expression::StoreLocalVariable { value, .. } => visitor(value),
            Expression::ReadLocalVariable { .. } => {}
            Expression::EasingCurve(_) => {}
            Expression::MouseCursor(cursor) => match cursor {
                MouseCursorInner::CustomMouseCursor { image, hotspot_x, hotspot_y } => {
                    visitor(image);
                    visitor(hotspot_x);
                    visitor(hotspot_y);
                }
                MouseCursorInner::BuiltIn(e) => visitor(e),
            },
            Expression::LinearGradient { angle, color_space: _, stops } => {
                visitor(angle);
                for (c, s) in stops {
                    visitor(c);
                    visitor(s);
                }
            }
            Expression::RadialGradient { center, shape, color_space: _, stops } => {
                if let Some((cx, cy)) = center {
                    visitor(cx);
                    visitor(cy);
                }
                for r in shape.iter() {
                    visitor(r);
                }
                for (c, s) in stops {
                    visitor(c);
                    visitor(s);
                }
            }
            Expression::ConicGradient { from_angle, center, color_space: _, stops } => {
                visitor(from_angle);
                if let Some((cx, cy)) = center {
                    visitor(cx);
                    visitor(cy);
                }
                for (c, s) in stops {
                    visitor(c);
                    visitor(s);
                }
            }
            Expression::EnumerationValue(_) => {}
            Expression::Keys(_) => {}
            Expression::ReturnStatement(expr) => {
                expr.as_deref().map(visitor);
            }
            Expression::LayoutCacheAccess { repeater_index, .. } => {
                repeater_index.as_deref().map(visitor);
            }
            Expression::GridRepeaterCacheAccess {
                repeater_index,
                stride,
                inner_repeater_index,
                ..
            } => {
                visitor(repeater_index);
                visitor(stride);
                inner_repeater_index.as_deref().map(visitor);
            }
            Expression::OrganizeGridLayout(..) => {}
            Expression::ComputeBoxLayoutInfo { cross_axis_size, .. }
            | Expression::ComputeGridLayoutInfo { cross_axis_size, .. }
            | Expression::ComputeFlexboxLayoutInfo { cross_axis_size, .. } => {
                if let Some(cas) = cross_axis_size {
                    visitor(cas);
                }
            }
            Expression::SolveBoxLayout(..) => {}
            Expression::SolveGridLayout { .. } => {}
            Expression::SolveFlexboxLayout(..) => {}
            Expression::MinMax { lhs, rhs, .. } => {
                visitor(lhs);
                visitor(rhs);
            }
            Expression::EmptyComponentFactory => {}
            Expression::DebugHook { expression, .. } => visitor(expression),
            Expression::Closure { expression, .. } => visitor(expression),
            Expression::DashArray(_) => {}
            Expression::PackedFloats(values) | Expression::PackedImages(values) => {
                values.iter().for_each(visitor)
            }
            Expression::ShaderReference { .. } => {}
            Expression::ElementImage { element, .. } => visitor(element),
        }
    }

    pub fn visit_mut(&mut self, mut visitor: impl FnMut(&mut Self)) {
        self.visit_mut_dyn(&mut visitor)
    }

    fn visit_mut_dyn(&mut self, visitor: &mut dyn FnMut(&mut Self)) {
        match self {
            Expression::Invalid => {}
            Expression::Uncompiled(_) => {}
            Expression::StringLiteral(_) => {}
            Expression::NumberLiteral(_, _) => {}
            Expression::BoolLiteral(_) => {}
            Expression::PropertyReference(_) | Expression::SlotCollectionMetadata(_) => {}
            Expression::FunctionParameterReference { .. } => {}
            Expression::ElementReference(_) => {}
            Expression::StructFieldAccess { base, .. } => visitor(base),
            Expression::ArrayIndex { array, index } => {
                visitor(array);
                visitor(index);
            }
            Expression::RepeaterIndexReference { .. } => {}
            Expression::RepeaterModelReference { .. } => {}
            Expression::Cast { from, .. } => visitor(from),
            Expression::CodeBlock(sub) => {
                sub.iter_mut().for_each(visitor);
            }
            Expression::FunctionCall { function: _, arguments, source_location: _ } => {
                arguments.iter_mut().for_each(visitor);
            }
            Expression::SelfAssignment { lhs, rhs, .. } => {
                visitor(lhs);
                visitor(rhs);
            }
            Expression::ImageReference { .. } => {}
            Expression::Condition { condition, true_expr, false_expr, .. } => {
                visitor(condition);
                visitor(true_expr);
                visitor(false_expr);
            }
            Expression::BinaryExpression { lhs, rhs, .. } => {
                visitor(lhs);
                visitor(rhs);
            }
            Expression::UnaryOp { sub, .. } => visitor(sub),
            Expression::Array { values, .. } => {
                for x in values {
                    visitor(x);
                }
            }
            Expression::Struct { values, .. } => {
                for x in values.values_mut() {
                    visitor(x);
                }
            }
            Expression::PathData(data) => match data {
                Path::Elements(elements) => {
                    for element in elements {
                        element
                            .bindings
                            .values_mut()
                            .for_each(|binding| visitor(&mut binding.borrow_mut()))
                    }
                }
                Path::Events(events, coordinates) => {
                    events.iter_mut().chain(coordinates.iter_mut()).for_each(visitor);
                }
                Path::Commands(commands) => visitor(commands),
            },
            Expression::EmptyDataTransfer => {}
            Expression::StoreLocalVariable { value, .. } => visitor(value),
            Expression::ReadLocalVariable { .. } => {}
            Expression::EasingCurve(_) => {}
            Expression::MouseCursor(cursor) => match cursor {
                MouseCursorInner::CustomMouseCursor { image, hotspot_x, hotspot_y } => {
                    visitor(image);
                    visitor(hotspot_x);
                    visitor(hotspot_y);
                }
                MouseCursorInner::BuiltIn(e) => visitor(e),
            },
            Expression::LinearGradient { angle, color_space: _, stops } => {
                visitor(angle);
                for (c, s) in stops {
                    visitor(c);
                    visitor(s);
                }
            }
            Expression::RadialGradient { center, shape, color_space: _, stops } => {
                if let Some((cx, cy)) = center {
                    visitor(cx);
                    visitor(cy);
                }
                for r in shape.iter_mut() {
                    visitor(r);
                }
                for (c, s) in stops {
                    visitor(c);
                    visitor(s);
                }
            }
            Expression::ConicGradient { from_angle, center, color_space: _, stops } => {
                visitor(from_angle);
                if let Some((cx, cy)) = center {
                    visitor(cx);
                    visitor(cy);
                }
                for (c, s) in stops {
                    visitor(c);
                    visitor(s);
                }
            }
            Expression::EnumerationValue(_) => {}
            Expression::Keys(_) => {}
            Expression::ReturnStatement(expr) => {
                expr.as_deref_mut().map(visitor);
            }
            Expression::LayoutCacheAccess { repeater_index, .. } => {
                repeater_index.as_deref_mut().map(visitor);
            }
            Expression::GridRepeaterCacheAccess {
                repeater_index,
                stride,
                inner_repeater_index,
                ..
            } => {
                visitor(repeater_index);
                visitor(stride);
                inner_repeater_index.as_deref_mut().map(visitor);
            }
            Expression::OrganizeGridLayout(..) => {}
            Expression::ComputeBoxLayoutInfo { cross_axis_size, .. }
            | Expression::ComputeGridLayoutInfo { cross_axis_size, .. }
            | Expression::ComputeFlexboxLayoutInfo { cross_axis_size, .. } => {
                if let Some(cas) = cross_axis_size {
                    visitor(cas);
                }
            }
            Expression::SolveBoxLayout(..) => {}
            Expression::SolveGridLayout { .. } => {}
            Expression::SolveFlexboxLayout(..) => {}
            Expression::MinMax { lhs, rhs, .. } => {
                visitor(lhs);
                visitor(rhs);
            }
            Expression::EmptyComponentFactory => {}
            Expression::DebugHook { expression, .. } => visitor(expression),
            Expression::Closure { expression, .. } => visitor(expression),
            Expression::DashArray(_) => {}
            Expression::PackedFloats(values) | Expression::PackedImages(values) => {
                values.iter_mut().for_each(visitor)
            }
            Expression::ShaderReference { .. } => {}
            Expression::ElementImage { element, .. } => visitor(element),
        }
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

    pub fn is_constant(&self, ga: Option<&crate::passes::GlobalAnalysis>) -> bool {
        match self {
            Expression::Invalid => true,
            Expression::Uncompiled(_) => false,
            Expression::StringLiteral(_) => true,
            Expression::NumberLiteral(_, _) => true,
            Expression::BoolLiteral(_) => true,
            Expression::PropertyReference(nr) => nr.is_constant(),
            Expression::ElementReference(_) => false,
            Expression::RepeaterIndexReference { .. } | Expression::SlotCollectionMetadata(_) => {
                false
            }
            Expression::RepeaterModelReference { .. } => false,
            // Allow functions to be marked as const
            Expression::FunctionParameterReference { .. } => true,
            Expression::StructFieldAccess { base, .. } => base.is_constant(ga),
            Expression::ArrayIndex { array, index } => {
                array.is_constant(ga) && index.is_constant(ga)
            }
            Expression::Cast { from, to } => {
                // Converting a float to string depends on the locale's decimal separator,
                // unless the result contains none, like for integer literals.
                // The constant propagation folds the remaining constant cases and
                // promotes their binding back to constant.
                if *to == Type::String
                    && from.ty() == Type::Float32
                    && !matches!(&**from, Expression::NumberLiteral(n, Unit::None)
                        if locale_independent_number_to_string(*n).is_some())
                {
                    return false;
                }
                from.is_constant(ga)
            }
            // This is conservative: the return value is the last expression in the block, but
            // we kind of mean "pure" here too, so ensure the whole body is OK.
            Expression::CodeBlock(sub) => sub.iter().all(|s| s.is_constant(ga)),
            Expression::FunctionCall { function, arguments, .. } => {
                let is_const = match function {
                    Callable::Builtin(b) => builtin_function_is_const(b, ga),
                    Callable::Function(nr) => nr.is_constant(),
                    Callable::Callback(..) => false,
                };
                is_const && arguments.iter().all(|a| a.is_constant(ga))
            }
            Expression::SelfAssignment { .. } => false,
            Expression::ImageReference { .. } => true,
            Expression::Condition { condition, false_expr, true_expr, .. } => {
                condition.is_constant(ga) && false_expr.is_constant(ga) && true_expr.is_constant(ga)
            }
            Expression::BinaryExpression { lhs, rhs, .. } => {
                lhs.is_constant(ga) && rhs.is_constant(ga)
            }
            Expression::UnaryOp { sub, .. } => sub.is_constant(ga),
            // Array will turn into model, and they can't be considered as constant if the model
            // is used and the model is changed. CF issue #5249
            //Expression::Array { values, .. } => values.iter().all(Expression::is_constant),
            Expression::Array { .. } => false,
            Expression::Struct { values, .. } => values.iter().all(|(_, v)| v.is_constant(ga)),
            Expression::PathData(data) => match data {
                Path::Elements(elements) => elements
                    .iter()
                    .all(|element| element.bindings.values().all(|v| v.borrow().is_constant(ga))),
                Path::Events(_, _) => true,
                Path::Commands(_) => false,
            },
            Expression::EmptyDataTransfer => true,
            Expression::StoreLocalVariable { value, .. } => value.is_constant(ga),
            // We only load what we store, and stores are already checked
            Expression::ReadLocalVariable { .. } => true,
            Expression::EasingCurve(_) => true,
            Expression::MouseCursor(cursor) => match cursor {
                MouseCursorInner::BuiltIn(cursor) => cursor.is_constant(ga),
                MouseCursorInner::CustomMouseCursor { image, hotspot_x, hotspot_y } => {
                    image.is_constant(ga) && hotspot_x.is_constant(ga) && hotspot_y.is_constant(ga)
                }
            },
            Expression::LinearGradient { angle, color_space: _, stops } => {
                angle.is_constant(ga)
                    && stops.iter().all(|(c, s)| c.is_constant(ga) && s.is_constant(ga))
            }
            Expression::RadialGradient { center, shape, color_space: _, stops } => {
                center.as_ref().is_none_or(|(cx, cy)| cx.is_constant(ga) && cy.is_constant(ga))
                    && shape.iter().all(|r| r.is_constant(ga))
                    && stops.iter().all(|(c, s)| c.is_constant(ga) && s.is_constant(ga))
            }
            Expression::ConicGradient { from_angle, center, color_space: _, stops } => {
                from_angle.is_constant(ga)
                    && center
                        .as_ref()
                        .is_none_or(|(cx, cy)| cx.is_constant(ga) && cy.is_constant(ga))
                    && stops.iter().all(|(c, s)| c.is_constant(ga) && s.is_constant(ga))
            }
            Expression::EnumerationValue(_) => true,
            Expression::Keys(_) => true,
            Expression::ReturnStatement(expr) => {
                expr.as_ref().is_none_or(|expr| expr.is_constant(ga))
            }
            // TODO:  detect constant property within layouts
            Expression::LayoutCacheAccess { .. } => false,
            Expression::GridRepeaterCacheAccess { .. } => false,
            Expression::OrganizeGridLayout { .. } => false,
            Expression::ComputeBoxLayoutInfo { .. } => false,
            Expression::ComputeGridLayoutInfo { .. } => false,
            Expression::SolveBoxLayout(..) => false,
            Expression::SolveGridLayout { .. } => false,
            Expression::SolveFlexboxLayout(..) => false,
            Expression::ComputeFlexboxLayoutInfo { .. } => false,
            Expression::MinMax { lhs, rhs, .. } => lhs.is_constant(ga) && rhs.is_constant(ga),
            Expression::EmptyComponentFactory => true,
            Expression::DebugHook { .. } => false,
            Expression::Closure { expression, .. } => expression.is_constant(ga),
            Expression::DashArray(_) => true,
            Expression::PackedFloats(values) | Expression::PackedImages(values) => {
                values.iter().all(|v| v.is_constant(ga))
            }
            Expression::ShaderReference { .. } => true,
            Expression::ElementImage { .. } => false,
        }
    }

    /// Create a conversion node if needed, or throw an error if the type is not matching
    #[must_use]
    pub fn maybe_convert_to(
        self,
        target_type: Type,
        node: Option<&NodeOrToken>,
        diag: &mut BuildDiagnostics,
        symbol_counters: &SymbolCounters,
    ) -> Expression {
        let ty = self.ty();

        if let Expression::Condition { .. } = self
            && ty == Type::Void
        {
            // The true and false expressions do not return the same type. So at least one does not match
            // with expected and an error was already added so we don't have to add an additional error here
            self
        } else if ty == target_type
            || target_type == Type::Void
            || target_type == Type::Invalid
            || ty == Type::Invalid
        {
            self
        } else if ty.can_convert(&target_type) {
            let from = match (ty, &target_type) {
                (Type::Brush, Type::Color) => match self {
                    Expression::LinearGradient { .. }
                    | Expression::RadialGradient { .. }
                    | Expression::ConicGradient { .. } => {
                        let message = format!(
                            "Narrowing conversion from {0} to {1}. This can lead to unexpected behavior because the {0} is a gradient",
                            Type::Brush,
                            Type::Color
                        );
                        diag.push_warning(message, &node);
                        self
                    }
                    _ => self,
                },
                (Type::Percent, Type::Float32) => Expression::BinaryExpression {
                    lhs: Box::new(self),
                    rhs: Box::new(Expression::NumberLiteral(0.01, Unit::None)),
                    op: '*',
                    source_location: None,
                },
                (ref from_ty @ Type::Struct(ref left), Type::Struct(right))
                    if left.fields != right.fields =>
                {
                    // Slint SC converts a struct only when the source names
                    // exactly the target's fields: no defaulting of an omitted
                    // field and no dropping of an extra member.
                    #[cfg(feature = "slint-sc")]
                    if diag.slint_sc {
                        for f in left.fields.keys() {
                            if !right.fields.contains_key(f) {
                                diag.slint_sc_error(
                                    &format!("Providing the extra struct member '{f}' is"),
                                    &node,
                                );
                            }
                        }
                        for f in right.fields.keys() {
                            if !left.fields.contains_key(f) {
                                diag.slint_sc_error(
                                    &format!("Omitting the struct field '{f}' is"),
                                    &node,
                                );
                            }
                        }
                    }
                    if !diag.is_slint_sc() {
                        let extra = left
                            .fields
                            .keys()
                            .filter(|f| !right.fields.contains_key(*f))
                            .map(|f| format!("'{f}'"))
                            .collect::<Vec<_>>();
                        if let Some((last, rest)) = extra.split_last() {
                            let (noun, list) = match rest {
                                [] => ("field", last.clone()),
                                _ => ("fields", format!("{} and {last}", rest.join(", "))),
                            };
                            diag.push_warning(
                                format!(
                                    "Conversion to {target_type} ignores the extra {noun} {list}"
                                ),
                                &node,
                            );
                        }
                    }
                    if let Expression::Struct { mut values, .. } = self {
                        let mut new_values = BTreeMap::new();
                        for (key, ty) in &right.fields {
                            let (key, expression) = values.remove_entry(key).map_or_else(
                                || (key.clone(), Expression::default_value_for_field(right, key)),
                                |(k, e)| {
                                    (k, e.maybe_convert_to(ty.clone(), node, diag, symbol_counters))
                                },
                            );
                            new_values.insert(key, expression);
                        }
                        return Expression::Struct { values: new_values, ty: right.clone() };
                    }
                    let var_name = symbol_counters.generate_name("tmpobj_conv_");
                    let mut new_values = BTreeMap::new();
                    for (key, ty) in &right.fields {
                        let expression = if left.fields.contains_key(key) {
                            Expression::StructFieldAccess {
                                base: Box::new(Expression::ReadLocalVariable {
                                    name: var_name.clone(),
                                    ty: from_ty.clone(),
                                }),
                                name: key.clone(),
                            }
                            .maybe_convert_to(
                                ty.clone(),
                                node,
                                diag,
                                symbol_counters,
                            )
                        } else {
                            Expression::default_value_for_field(right, key)
                        };
                        new_values.insert(key.clone(), expression);
                    }
                    return Expression::CodeBlock(vec![
                        Expression::StoreLocalVariable { name: var_name, value: Box::new(self) },
                        Expression::Struct { values: new_values, ty: right.clone() },
                    ]);
                }
                (left, right) => match (left.as_unit_product(), right.as_unit_product()) {
                    (Some(left), Some(right)) => {
                        if let Some(conversion_powers) =
                            crate::langtype::unit_product_length_conversion(&left, &right)
                        {
                            let apply_power =
                                |mut result, power: i8, builtin_fn: BuiltinFunction| {
                                    let op = if power < 0 { '*' } else { '/' };
                                    for _ in 0..power.abs() {
                                        result = Expression::BinaryExpression {
                                            source_location: None,
                                            lhs: Box::new(result),
                                            rhs: Box::new(Expression::FunctionCall {
                                                function: Callable::Builtin(builtin_fn.clone()),
                                                arguments: Vec::new(),
                                                source_location: Some(node.to_source_location()),
                                            }),
                                            op,
                                        }
                                    }
                                    result
                                };

                            let mut result = self;

                            if conversion_powers.rem_to_px_power != 0 {
                                result = apply_power(
                                    result,
                                    conversion_powers.rem_to_px_power,
                                    BuiltinFunction::GetWindowDefaultFontSize,
                                )
                            }
                            if conversion_powers.px_to_phx_power != 0 {
                                result = apply_power(
                                    result,
                                    conversion_powers.px_to_phx_power,
                                    BuiltinFunction::GetWindowScaleFactor,
                                )
                            }

                            result
                        } else {
                            self
                        }
                    }
                    _ => self,
                },
            };
            Expression::Cast { from: Box::new(from), to: target_type }
        } else if matches!(
            (&ty, &target_type, &self),
            (Type::Array(_), Type::Array(_), Expression::Array { .. })
        ) {
            // Special case for converting array literals
            match (self, target_type) {
                (Expression::Array { values, .. }, Type::Array(target_type)) => Expression::Array {
                    values: values
                        .into_iter()
                        .map(|e| {
                            e.maybe_convert_to((*target_type).clone(), node, diag, symbol_counters)
                        })
                        .take_while(|e| !matches!(e, Expression::Invalid))
                        .collect(),
                    element_ty: (*target_type).clone(),
                },
                _ => unreachable!(),
            }
        } else if let (Type::Struct(target_struct_type), Expression::Struct { values, .. }) =
            (&target_type, &self)
        {
            // Also special case struct literal in case they contain array literal
            let mut target_fields = target_struct_type.fields.clone();
            let mut new_values = BTreeMap::new();
            for (f, v) in values {
                if let Some(t) = target_fields.remove(f) {
                    new_values.insert(
                        f.clone(),
                        v.clone().maybe_convert_to(t, node, diag, symbol_counters),
                    );
                } else {
                    let available_fields_message = if target_struct_type.name.slint_name().is_some()
                    {
                        let available_fields = target_struct_type
                            .fields
                            .keys()
                            .map(SmolStr::as_str)
                            .collect::<Vec<_>>()
                            .join("', '");
                        format!(". Available fields: '{available_fields}'")
                    } else {
                        String::new()
                    };
                    diag.push_error(
                        format!("Cannot convert {ty} to {target_type}: Field '{f}' not found{available_fields_message}"),
                        &node,
                    );
                    return self;
                }
            }
            for f in target_fields.into_keys() {
                let default_value = Expression::default_value_for_field(target_struct_type, &f);
                new_values.insert(f, default_value);
            }
            Expression::Struct { ty: target_struct_type.clone(), values: new_values }
        } else if let Expression::Condition { condition, true_expr, false_expr, source_location } =
            self
        {
            // Recursive try to convert the conditional expressions to the target_type
            // true_expr and false_expr are equal this is handled with the condition at the beginning
            // of this function so if one fails to convert, we should not try to convert the false case
            // as well
            let true_expr_converted = true_expr.clone().maybe_convert_to(
                target_type.clone(),
                node,
                diag,
                symbol_counters,
            );
            if true_expr_converted.ty() != target_type.clone() {
                // Failed to convert so we don't have to try to convert the false expr as well
                Expression::Condition { condition, true_expr, false_expr, source_location }
            } else {
                Expression::Condition {
                    condition,
                    source_location,
                    true_expr: Box::new(true_expr_converted),
                    false_expr: Box::new(false_expr.maybe_convert_to(
                        target_type,
                        node,
                        diag,
                        symbol_counters,
                    )),
                }
            }
        } else {
            let message = format!("Cannot convert {ty} to {target_type}");
            let mut help = None;
            // Explicit error message for unit conversion
            if let Some(from_unit) = ty.default_unit() {
                if matches!(&target_type, Type::Int32 | Type::Float32 | Type::String) {
                    help = Some(Help::new(
                        format!("Divide by 1{from_unit} to convert to a plain number"),
                        [],
                    ));
                }
            } else if matches!(target_type, Type::StyledText) && ty.can_convert(&Type::String) {
                help = Some(Help::new(
                    "Wrap the expression in `@markdown(\"\\{...}\")` to convert it explicitly",
                    [],
                ));
            } else if let Some(to_unit) = target_type.default_unit()
                && matches!(ty, Type::Int32 | Type::Float32)
            {
                if let Expression::NumberLiteral(value, Unit::None) = self
                    && value == 0.
                {
                    // Allow conversion from literal 0 to any unit
                    return Expression::NumberLiteral(0., to_unit);
                }
                let suggestion = single_token(node)
                    .filter(|literal| literal.kind() == SyntaxKind::NumberLiteral)
                    .map(|literal| {
                        Suggestion::replace(&literal, format!("{}{to_unit}", literal.text()))
                    });
                help = Some(Help::new(
                    format!("Use a unit, or multiply by 1{to_unit} to convert explicitly"),
                    suggestion,
                ));
            }
            if let Some((identifier, qualified)) = shadowed_value(&target_type, node, diag) {
                help = crate::lookup::did_you_mean_help(&identifier, [qualified]);
            }
            diag.push_error_with_help(message, &node, help);
            self
        }
    }

    /// Return the default value for the given type
    pub fn default_value_for_type(ty: &Type) -> Expression {
        match ty {
            Type::Invalid
            | Type::Callback { .. }
            | Type::Function { .. }
            | Type::InferredProperty
            | Type::InferredCallback
            | Type::ElementReference
            | Type::ArrayOfCoord
            | Type::ArrayOfImage
            | Type::ArrayOfU16 => Expression::Invalid,
            Type::Void => Expression::CodeBlock(Vec::new()),
            Type::DataTransfer => Expression::EmptyDataTransfer,
            Type::Float32 => Expression::NumberLiteral(0., Unit::None),
            Type::String | Type::Shader => Expression::StringLiteral(SmolStr::default()),
            Type::Int32 | Type::Color | Type::UnitProduct(_) => Expression::Cast {
                from: Box::new(Expression::NumberLiteral(0., Unit::None)),
                to: ty.clone(),
            },
            Type::Duration => Expression::NumberLiteral(0., Unit::Ms),
            Type::Angle => Expression::NumberLiteral(0., Unit::Deg),
            Type::PhysicalLength => Expression::NumberLiteral(0., Unit::Phx),
            Type::LogicalLength => Expression::NumberLiteral(0., Unit::Px),
            Type::Rem => Expression::NumberLiteral(0., Unit::Rem),
            Type::Percent => Expression::NumberLiteral(100., Unit::Percent),
            Type::Image => Expression::ImageReference {
                resource_ref: ImageReference::None,
                source_location: None,
                nine_slice: None,
            },
            Type::Bool => Expression::BoolLiteral(false),
            Type::Model => Expression::Invalid,
            Type::PathData => Expression::PathData(Path::Elements(Vec::new())),
            Type::Array(element_ty) => {
                Expression::Array { element_ty: (**element_ty).clone(), values: Vec::new() }
            }
            Type::Struct(s) => Expression::Struct {
                ty: s.clone(),
                values: s
                    .fields
                    .keys()
                    .map(|k| (k.clone(), Expression::default_value_for_field(s, k)))
                    .collect(),
            },
            Type::Easing => Expression::EasingCurve(EasingCurve::default()),
            Type::MouseCursor => {
                let e = crate::typeregister::BUILTIN.enums.BuiltInMouseCursor.clone();
                Expression::MouseCursor(MouseCursorInner::BuiltIn(Box::new(
                    Expression::EnumerationValue(e.default_value()),
                )))
            }
            Type::Brush => Expression::Cast {
                from: Box::new(Expression::default_value_for_type(&Type::Color)),
                to: Type::Brush,
            },
            Type::Enumeration(enumeration) => {
                Expression::EnumerationValue(enumeration.clone().default_value())
            }
            Type::Keys => Expression::Keys(Keys::default()),
            Type::ComponentFactory => Expression::EmptyComponentFactory,
            Type::StyledText => Expression::FunctionCall {
                function: Callable::Builtin(BuiltinFunction::StringToStyledText),
                arguments: vec![Self::default_value_for_type(&Type::String)],
                source_location: None,
            },
            Type::Closure => Expression::Invalid,
        }
    }

    pub fn default_value_for_field(ty: &Struct, name: &SmolStr) -> Expression {
        ty.field_defaults.get(name).map(Expression::from_constant).unwrap_or_else(|| {
            Expression::default_value_for_type(
                ty.fields.get(name).expect("default value requested for unknown struct field"),
            )
        })
    }

    pub fn from_constant(constant: &ConstantExpression) -> Expression {
        match constant {
            ConstantExpression::StringLiteral(s) => Expression::StringLiteral(s.clone()),
            ConstantExpression::NumberLiteral(n, unit) => Expression::NumberLiteral(*n, *unit),
            ConstantExpression::BoolLiteral(b) => Expression::BoolLiteral(*b),
            ConstantExpression::EnumerationValue(e) => Expression::EnumerationValue(e.clone()),
            ConstantExpression::Cast { from, to } => {
                Expression::Cast { from: Box::new(Self::from_constant(from)), to: to.clone() }
            }
            ConstantExpression::UnaryOp { sub, op } => {
                Expression::UnaryOp { sub: Box::new(Self::from_constant(sub)), op: *op }
            }
            ConstantExpression::Struct { ty, values } => Expression::Struct {
                ty: ty.clone(),
                values: values.iter().map(|(k, v)| (k.clone(), Self::from_constant(v))).collect(),
            },
            ConstantExpression::Array { element_ty, values } => Expression::Array {
                element_ty: element_ty.clone(),
                values: values.iter().map(Self::from_constant).collect(),
            },
        }
    }

    pub fn from_builtin_default(
        default: &BuiltinPropertyDefault,
        elem: Option<&ElementRc>,
    ) -> Option<Expression> {
        match default {
            BuiltinPropertyDefault::None | BuiltinPropertyDefault::Computed => None,
            BuiltinPropertyDefault::Expr(constant) => Some(Self::from_constant(constant)),
            BuiltinPropertyDefault::RuntimeValue(function) => Some(Expression::FunctionCall {
                function: function.clone().into(),
                arguments: Vec::new(),
                source_location: None,
            }),
            BuiltinPropertyDefault::ElementFunction(function) => Some(Expression::FunctionCall {
                function: function.clone().into(),
                arguments: vec![Expression::ElementReference(Rc::downgrade(elem?))],
                source_location: None,
            }),
            BuiltinPropertyDefault::BuiltinFunction(..) => None,
        }
    }

    /// Try to mark this expression to a lvalue that can be assigned to.
    ///
    /// Return true if the expression is a "lvalue" that can be used as the left hand side of a `=` or `+=` or similar
    pub fn try_set_rw(
        &mut self,
        ctx: &mut LookupCtx,
        what: &'static str,
        node: &dyn Spanned,
    ) -> bool {
        match self {
            Expression::SlotCollectionMetadata(_) => {
                ctx.diag.push_error(
                    "Collection metadata is read-only; \
                     bind a property on the supplied component instead"
                        .into(),
                    node,
                );
                false
            }
            Expression::PropertyReference(nr) => {
                nr.mark_as_set();
                let mut lookup = nr
                    .element()
                    .borrow()
                    .lookup_property(nr.name(), PropertyLookupMode::InternalName);
                lookup.is_local_to_component &= ctx.is_local_element(&nr.element());
                if lookup.property_visibility == PropertyVisibility::Constexpr {
                    ctx.diag.push_error(
                        "The property must be known at compile time and cannot be changed at runtime"
                            .into(),
                        node,
                    );
                    false
                } else if lookup.is_valid_for_assignment() {
                    if !nr
                        .element()
                        .borrow()
                        .property_analysis
                        .borrow()
                        .get(nr.name())
                        .is_some_and(|d| d.is_linked_to_read_only)
                    {
                        true
                    } else if ctx.is_legacy_component() {
                        ctx.diag.push_warning("Modifying a property that is linked to a read-only property is deprecated".into(), node);
                        true
                    } else {
                        ctx.diag.push_error(
                            "Cannot modify a property that is linked to a read-only property"
                                .into(),
                            node,
                        );
                        false
                    }
                } else if ctx.is_legacy_component()
                    && lookup.property_visibility == PropertyVisibility::Output
                {
                    ctx.diag.push_warning(
                        format!(
                            "{what} on an '{}' property is deprecated",
                            PropertyVisibility::Output
                        ),
                        node,
                    );
                    true
                } else {
                    ctx.diag.push_error(
                        format!("{what} on an '{}' property", lookup.property_visibility),
                        node,
                    );
                    false
                }
            }
            Expression::StructFieldAccess { base, .. } => base.try_set_rw(ctx, what, node),
            Expression::RepeaterModelReference { .. } => true,
            Expression::ArrayIndex { array, .. } => array.try_set_rw(ctx, what, node),
            _ => {
                ctx.diag.push_error(format!("{what} needs to be done on a property"), node);
                false
            }
        }
    }

    /// Anything that isn't a literal compares as different
    pub(crate) fn same_literal(&self, other: &Expression) -> bool {
        match (self, other) {
            (Expression::NumberLiteral(a, a_unit), Expression::NumberLiteral(b, b_unit)) => {
                a == b && a_unit == b_unit
            }
            (Expression::BoolLiteral(a), Expression::BoolLiteral(b)) => a == b,
            (Expression::StringLiteral(a), Expression::StringLiteral(b)) => a == b,
            (Expression::EnumerationValue(a), Expression::EnumerationValue(b)) => a == b,
            // Colors and other converted literals arrive wrapped in a cast.
            (
                Expression::Cast { from: a, to: a_type },
                Expression::Cast { from: b, to: b_type },
            ) => a_type == b_type && a.same_literal(b),
            (
                Expression::MouseCursor(MouseCursorInner::BuiltIn(a)),
                Expression::MouseCursor(MouseCursorInner::BuiltIn(b)),
            ) => a.same_literal(b),
            _ => false,
        }
    }

    /// Unwrap DebugHook expressions to their contained sub-expression
    pub fn ignore_debug_hooks(&self) -> &Expression {
        match self {
            Expression::DebugHook { expression, .. } => expression.as_ref(),
            _ => self,
        }
    }

    pub fn ignore_debug_hooks_mut(&mut self) -> &mut Expression {
        match self {
            Expression::DebugHook { expression, .. } => expression.as_mut(),
            _ => self,
        }
    }

    /// Returns true if this is a synthetic debug hook — i.e. a hook materialized for a property
    /// that had no binding in the source. Passes should treat this like `Expression::Invalid`.
    pub fn is_synthetic_debug_hook(&self) -> bool {
        matches!(self, Expression::DebugHook { synthetic: true, .. })
    }
}

fn model_inner_type(model: &Expression) -> Type {
    match model {
        Expression::Cast { from, to: Type::Model } => model_inner_type(from),
        Expression::CodeBlock(cb) => cb.last().map_or(Type::Invalid, model_inner_type),
        _ => match model.ty() {
            Type::Float32 | Type::Int32 => Type::Int32,
            Type::Array(elem) => (*elem).clone(),
            _ => Type::Invalid,
        },
    }
}

/// Converts a float to a string when the result contains no decimal separator,
/// and is therefore the same in every locale.
pub fn locale_independent_number_to_string(n: f64) -> Option<SmolStr> {
    let string = format_smolstr!("{}", i_slint_common::FormattedNumber(n));
    (!string.contains('.')).then_some(string)
}

/// The right hand side of a two way binding
#[derive(Clone, Debug)]
pub enum TwoWayBinding {
    Property {
        /// The property being linked
        property: NamedReference,
        /// If property is a struct, this is the fields.
        /// So if you have `foo <=> element.property.baz.xyz`, then `field_access` is `vec!["baz", "xyz"]`
        field_access: Vec<SmolStr>,
    },
    ModelData {
        /// The model being linked
        repeated_element: ElementWeak,
        /// same as `Self::Property::field_access`
        field_access: Vec<SmolStr>,
    },
}
impl TwoWayBinding {
    pub fn ty(&self) -> Type {
        let (mut ty, field_access) = match self {
            Self::Property { property, field_access } => (property.ty(), field_access),
            Self::ModelData { repeated_element, field_access } => {
                let ty =
                    Expression::RepeaterModelReference { element: repeated_element.clone() }.ty();
                (ty, field_access)
            }
        };
        for x in field_access {
            ty = match ty {
                Type::InferredProperty | Type::InferredCallback => return ty,
                Type::Struct(s) => s.fields.get(x).cloned().unwrap_or_default(),
                _ => return Type::Invalid,
            };
        }
        ty
    }

    pub fn is_constant(&self) -> bool {
        match self {
            Self::Property { property, .. } => property.is_constant(),
            Self::ModelData { .. } => false,
        }
    }

    pub fn property(&self) -> Option<&NamedReference> {
        match self {
            Self::Property { property, .. } => Some(property),
            Self::ModelData { .. } => None,
        }
    }
}

impl From<NamedReference> for TwoWayBinding {
    fn from(nr: NamedReference) -> Self {
        Self::Property { property: nr, field_access: Vec::new() }
    }
}

/// The expression in the Element::binding hash table
#[derive(Debug, Clone, derive_more::Deref, derive_more::DerefMut)]
pub struct BindingExpression {
    #[deref]
    #[deref_mut]
    pub expression: Expression,
    /// The location of this expression in the source code
    pub span: Option<SourceLocation>,
    /// How deep is this binding declared in the hierarchy. When two bindings are conflicting
    /// for the same priority (because of a two way binding), the lower priority wins.
    /// The priority starts at 1, and grows by one for each level of components that inlining
    /// nests the binding in.
    /// 0 means the expression was added by some passes and it is not explicit in the source code
    pub priority: i32,

    /// Whether a state created this binding. The passes that supply a default then fill in the
    /// value it takes while no state applies. Only set with edition 1.19 or newer.
    pub from_state: bool,

    /// Whether the source wrote this binding, as opposed to a compiler pass making it up.
    /// [`Self::priority`] doesn't tell the two apart, because inlining raises a pass's
    /// binding to 1 as well.
    pub from_source: bool,

    pub animation: Option<PropertyAnimation>,

    /// The analysis information. None before it is computed
    pub analysis: Option<BindingAnalysis>,

    /// The properties this expression is aliased with using two way bindings
    pub two_way_bindings: Vec<TwoWayBinding>,
}

impl std::convert::From<Expression> for BindingExpression {
    fn from(expression: Expression) -> Self {
        Self {
            expression,
            span: None,
            priority: 0,
            from_state: false,
            from_source: false,
            animation: Default::default(),
            analysis: Default::default(),
            two_way_bindings: Default::default(),
        }
    }
}

impl BindingExpression {
    pub fn new_uncompiled(node: SyntaxNode) -> Self {
        Self {
            expression: Expression::Uncompiled(node.clone()),
            span: Some(node.to_source_location()),
            priority: 1,
            from_state: false,
            from_source: true,
            animation: Default::default(),
            analysis: Default::default(),
            two_way_bindings: Default::default(),
        }
    }
    pub fn new_with_span(expression: Expression, span: SourceLocation) -> Self {
        Self {
            expression,
            span: Some(span),
            priority: 0,
            from_state: false,
            from_source: false,
            animation: Default::default(),
            analysis: Default::default(),
            two_way_bindings: Default::default(),
        }
    }

    /// The value this binding takes while none of the states apply, if a state created it.
    pub fn state_fallback_mut(&mut self) -> Option<&mut Expression> {
        if !self.from_state {
            return None;
        }
        let mut current = self.expression.ignore_debug_hooks_mut();
        let mut in_state_chain = false;
        while let Expression::Condition {
            false_expr,
            source_location: Some(ConditionLocation::StateChange(_)),
            ..
        } = current
        {
            current = false_expr.ignore_debug_hooks_mut();
            in_state_chain = true;
        }
        in_state_chain.then_some(current)
    }

    /// Where a state changes the property, if a state's change is what this binding is.
    ///
    /// Such a binding also carries the value the property has while no state applies, at the end
    /// of its chain of conditions. Unlike [`Self::state_fallback_mut`], this doesn't say that
    /// value is still a placeholder: something else may bind the property too.
    pub fn state_change(&self) -> Option<&SourceLocation> {
        match self.value_expression() {
            Expression::Condition {
                source_location: Some(ConditionLocation::StateChange(location)),
                ..
            } => Some(location),
            _ => None,
        }
    }

    /// Create an expression binding that simply is a two way binding to the other
    pub fn new_two_way(other: TwoWayBinding) -> Self {
        Self {
            expression: Expression::Invalid,
            span: None,
            priority: 0,
            from_state: false,
            from_source: false,
            animation: Default::default(),
            analysis: Default::default(),
            two_way_bindings: vec![other],
        }
    }

    /// Merge the other into this one. Normally, &self is kept intact (has priority)
    /// unless the expression is invalid or a synthetic debug hook, in which case the
    /// other one is taken.
    ///
    /// Also the animation is taken if the other don't have one, and the two ways binding
    /// are taken into account.
    ///
    /// Returns true if the other expression was taken
    pub fn merge_with(&mut self, other: &Self) -> bool {
        if self.animation.is_none() {
            self.animation.clone_from(&other.animation);
        }
        let has_binding = self.has_binding();
        self.two_way_bindings.extend_from_slice(&other.two_way_bindings);
        if has_binding {
            return false;
        }
        // A synthetic debug hook is equivalent to "no binding", but the hook wrapper (and
        // its id) must survive the merge so the property stays live-editable on this
        // element: upgrade the hook in place with the other side's real expression.
        if let Expression::DebugHook { expression, synthetic, .. } = &mut self.expression {
            debug_assert!(*synthetic, "has_binding() returned false for a non-synthetic hook");
            if !matches!(other.expression, Expression::Invalid)
                && !other.expression.is_synthetic_debug_hook()
            {
                **expression = other.expression.clone();
                *synthetic = false;
                self.priority = other.priority;
                self.from_state = other.from_state;
                self.from_source = other.from_source;
                return true;
            }
            if self.two_way_bindings.is_empty() {
                // Nothing real to adopt from the other side: keep the synthetic placeholder.
                return false;
            }
            // Two-way bindings now drive this property. The synthetic default must not
            // become the two-way's initial value, so the hook is dropped (the property is
            // then edited through the two-way target instead).
            self.expression = Expression::Invalid;
            self.priority = other.priority;
            self.from_source = other.from_source;
            return true;
        }
        self.priority = other.priority;
        self.from_state = other.from_state;
        self.from_source = other.from_source;
        self.expression = other.expression.clone();
        true
    }

    /// returns false if there is no expression or two way binding
    ///
    /// A synthetic debug hook (a materialized placeholder for an unbound property) counts
    /// as "no expression".
    pub fn has_binding(&self) -> bool {
        (!matches!(self.expression, Expression::Invalid)
            && !self.expression.is_synthetic_debug_hook())
            || !self.two_way_bindings.is_empty()
    }

    /// The bound expression with any debug-hook wrapper removed.
    /// Use before matching on the expression variant.
    pub fn value_expression(&self) -> &Expression {
        self.expression.ignore_debug_hooks()
    }

    /// Replace the bound value, leaving priority, animation and two-way bindings untouched.
    ///
    /// A synthetic debug hook is upgraded in place — its wrapper and id are kept and it becomes
    /// real — so the property stays live-editable. Any other expression (including a real,
    /// non-synthetic hook) is replaced wholesale.
    pub fn set_value_expression(&mut self, expr: Expression) {
        match &mut self.expression {
            Expression::DebugHook { expression, synthetic, .. } if *synthetic => {
                **expression = expr;
                *synthetic = false;
            }
            expression => *expression = expr,
        }
    }
}

impl Spanned for BindingExpression {
    fn span(&self) -> crate::diagnostics::Span {
        self.span.as_ref().map(|x| x.span()).unwrap_or_default()
    }
    fn source_file(&self) -> Option<&crate::diagnostics::SourceFile> {
        self.span.as_ref().and_then(|x| x.source_file())
    }
}

#[derive(Default, Debug, Clone)]
pub struct BindingAnalysis {
    /// true if that binding is part of a binding loop that already has been reported.
    pub is_in_binding_loop: Cell<bool>,

    /// true if the binding is a constant value that can be set without creating a binding at runtime
    pub is_const: bool,

    /// true if this binding does not depends on the value of property that are set externally.
    /// When true, this binding cannot be part of a binding loop involving external components
    pub no_external_dependencies: bool,
}

#[derive(Debug, Clone)]
pub enum Path {
    Elements(Vec<PathElement>),
    Events(Vec<Expression>, Vec<Expression>),
    Commands(Box<Expression>), // expr must evaluate to string
}

#[derive(Debug, Clone)]
pub struct PathElement {
    pub element_type: Arc<BuiltinElement>,
    pub bindings: BindingsMap,
}

/// Print the expression as a .slint code (not necessarily valid .slint)
pub fn pretty_print(f: &mut dyn std::fmt::Write, expression: &Expression) -> std::fmt::Result {
    match expression {
        Expression::Invalid => write!(f, "<invalid>"),
        Expression::Uncompiled(u) => write!(f, "{u:?}"),
        Expression::StringLiteral(s) => write!(f, "{s:?}"),
        Expression::NumberLiteral(vl, unit) => write!(f, "{vl}{unit}"),
        Expression::BoolLiteral(b) => write!(f, "{b:?}"),
        Expression::PropertyReference(a) => write!(f, "{a:?}"),
        Expression::SlotCollectionMetadata(a) => write!(f, "collection-metadata({a:?})"),
        Expression::ElementReference(a) => write!(f, "{a:?}"),
        Expression::RepeaterIndexReference { element } => {
            crate::namedreference::pretty_print_element_ref(f, element)
        }
        Expression::RepeaterModelReference { element } => {
            crate::namedreference::pretty_print_element_ref(f, element)?;
            write!(f, ".@model")
        }
        Expression::FunctionParameterReference { index, ty: _ } => write!(f, "_arg_{index}"),
        Expression::StoreLocalVariable { name, value } => {
            write!(f, "{name} = ")?;
            pretty_print(f, value)
        }
        Expression::ReadLocalVariable { name, ty: _ } => write!(f, "{name}"),
        Expression::StructFieldAccess { base, name } => {
            pretty_print(f, base)?;
            write!(f, ".{name}")
        }
        Expression::ArrayIndex { array, index } => {
            pretty_print(f, array)?;
            write!(f, "[")?;
            pretty_print(f, index)?;
            write!(f, "]")
        }
        Expression::Cast { from, to } => {
            write!(f, "(")?;
            pretty_print(f, from)?;
            write!(f, "/* as {to} */)")
        }
        Expression::CodeBlock(c) => {
            write!(f, "{{ ")?;
            for e in c {
                pretty_print(f, e)?;
                write!(f, "; ")?;
            }
            write!(f, "}}")
        }
        Expression::FunctionCall { function, arguments, source_location: _ } => {
            match function {
                Callable::Builtin(b) => write!(f, "{b:?}")?,
                Callable::Callback(nr) | Callable::Function(nr) => write!(f, "{nr:?}")?,
            }
            write!(f, "(")?;
            for e in arguments {
                pretty_print(f, e)?;
                write!(f, ", ")?;
            }
            write!(f, ")")
        }
        Expression::SelfAssignment { lhs, rhs, op, .. } => {
            pretty_print(f, lhs)?;
            write!(f, " {}= ", if *op == '=' { ' ' } else { *op })?;
            pretty_print(f, rhs)
        }
        Expression::BinaryExpression { lhs, rhs, op, .. } => {
            write!(f, "(")?;
            pretty_print(f, lhs)?;
            match *op {
                '=' | '!' => write!(f, " {op}= ")?,
                _ => write!(f, " {op} ")?,
            };
            pretty_print(f, rhs)?;
            write!(f, ")")
        }
        Expression::UnaryOp { sub, op } => {
            write!(f, "{op}")?;
            pretty_print(f, sub)
        }
        Expression::ImageReference { resource_ref, .. } => write!(f, "{resource_ref:?}"),
        Expression::Condition { condition, true_expr, false_expr, .. } => {
            write!(f, "if (")?;
            pretty_print(f, condition)?;
            write!(f, ") {{ ")?;
            pretty_print(f, true_expr)?;
            write!(f, " }} else {{ ")?;
            pretty_print(f, false_expr)?;
            write!(f, " }}")
        }
        Expression::Array { element_ty: _, values } => {
            write!(f, "[")?;
            for e in values {
                pretty_print(f, e)?;
                write!(f, ", ")?;
            }
            write!(f, "]")
        }
        Expression::Struct { ty: _, values } => {
            write!(f, "{{ ")?;
            for (name, e) in values {
                write!(f, "{name}: ")?;
                pretty_print(f, e)?;
                write!(f, ", ")?;
            }
            write!(f, " }}")
        }
        Expression::PathData(data) => write!(f, "{data:?}"),
        Expression::EmptyDataTransfer => write!(f, "{{ }}"),
        Expression::EasingCurve(e) => write!(f, "{e:?}"),
        Expression::MouseCursor(m) => write!(f, "{m:?}"),
        Expression::LinearGradient { angle, color_space, stops } => {
            write!(f, "@linear-gradient(")?;
            pretty_print(f, angle)?;
            write!(f, "{}", color_space.css_suffix())?;
            for (c, s) in stops {
                write!(f, ", ")?;
                pretty_print(f, c)?;
                write!(f, "  ")?;
                pretty_print(f, s)?;
            }
            write!(f, ")")
        }
        Expression::RadialGradient { center, shape, color_space, stops } => {
            write!(f, "@radial-gradient(")?;
            match shape {
                RadialGradientShape::Circle(r) => {
                    write!(f, "circle")?;
                    if let Some(r) = r {
                        write!(f, " ")?;
                        pretty_print(f, r)?;
                    }
                }
                RadialGradientShape::Ellipse(r) => {
                    write!(f, "ellipse")?;
                    if let Some((rx, ry)) = r {
                        write!(f, " ")?;
                        pretty_print(f, rx)?;
                        write!(f, " ")?;
                        pretty_print(f, ry)?;
                    }
                }
            }
            if let Some((cx, cy)) = center {
                write!(f, " at ")?;
                pretty_print(f, cx)?;
                write!(f, " ")?;
                pretty_print(f, cy)?;
            }
            write!(f, "{}", color_space.css_suffix())?;
            for (c, s) in stops {
                write!(f, ", ")?;
                pretty_print(f, c)?;
                write!(f, "  ")?;
                pretty_print(f, s)?;
            }
            write!(f, ")")
        }
        Expression::ConicGradient { from_angle, center, color_space, stops } => {
            write!(f, "@conic-gradient(")?;
            write!(f, "from ")?;
            pretty_print(f, from_angle)?;
            if let Some((cx, cy)) = center {
                write!(f, " at ")?;
                pretty_print(f, cx)?;
                write!(f, " ")?;
                pretty_print(f, cy)?;
            }
            write!(f, "{}", color_space.css_suffix())?;
            for (c, s) in stops {
                write!(f, ", ")?;
                pretty_print(f, c)?;
                write!(f, " ")?;
                pretty_print(f, s)?;
            }
            write!(f, ")")
        }
        Expression::EnumerationValue(e) => match e.enumeration.values.get(e.value) {
            Some(val) => write!(f, "{}.{}", e.enumeration.name, val),
            None => write!(f, "{}.{}", e.enumeration.name, e.value),
        },
        Expression::Keys(keys) => {
            write!(f, "@keys({keys})")
        }
        Expression::ReturnStatement(e) => {
            write!(f, "return ")?;
            e.as_ref().map(|e| pretty_print(f, e)).unwrap_or(Ok(()))
        }
        Expression::LayoutCacheAccess {
            layout_cache_prop,
            index,
            repeater_index,
            entries_per_item,
        } => {
            if repeater_index.is_some() {
                write!(
                    f,
                    "{:?}[{:?}[{}] + $repeater_index * {}]",
                    layout_cache_prop, layout_cache_prop, index, entries_per_item
                )
            } else {
                write!(f, "{:?}[{}]", layout_cache_prop, index)
            }
        }
        Expression::GridRepeaterCacheAccess {
            layout_cache_prop,
            index,
            repeater_index: _,
            stride: _,
            child_offset,
            inner_repeater_index,
            entries_per_item,
        } => {
            if inner_repeater_index.is_some() {
                write!(
                    f,
                    "{0:?}[{0:?}[{1}] + $repeater_index * $stride + {2} + $inner_repeater_index * {3}]",
                    layout_cache_prop, index, child_offset, entries_per_item
                )
            } else {
                write!(
                    f,
                    "{0:?}[{0:?}[{1}] + $repeater_index * $stride + {2}]",
                    layout_cache_prop, index, child_offset
                )
            }
        }
        Expression::OrganizeGridLayout(..) => write!(f, "organize_grid_layout(..)"),
        Expression::ComputeBoxLayoutInfo { .. } => write!(f, "layout_info(..)"),
        Expression::ComputeGridLayoutInfo { .. } => write!(f, "grid_layout_info(..)"),
        Expression::SolveBoxLayout(..) => write!(f, "solve_box_layout(..)"),
        Expression::SolveGridLayout { .. } => write!(f, "solve_grid_layout(..)"),
        Expression::SolveFlexboxLayout(..) => write!(f, "solve_flexbox_layout(..)"),
        Expression::ComputeFlexboxLayoutInfo { .. } => write!(f, "flexbox_layout_info(..)"),
        Expression::MinMax { ty: _, op, lhs, rhs } => {
            match op {
                MinMaxOp::Min => write!(f, "min(")?,
                MinMaxOp::Max => write!(f, "max(")?,
            }
            pretty_print(f, lhs)?;
            write!(f, ", ")?;
            pretty_print(f, rhs)?;
            write!(f, ")")
        }
        Expression::EmptyComponentFactory => write!(f, "<empty-component-factory>"),
        Expression::DebugHook { expression, id, synthetic } => {
            write!(f, "debug-hook(")?;
            pretty_print(f, expression)?;
            if *synthetic {
                write!(f, " SYNTHETIC")?;
            }
            write!(f, " {id:?})")
        }
        Expression::Closure { arg_name, expression } => {
            let display_name = arg_name.strip_prefix("local_").unwrap_or(arg_name);
            write!(f, "({display_name}) => ")?;
            pretty_print(f, expression)
        }
        Expression::DashArray(v) => write!(f, "dash-array({v:?})"),
        Expression::PackedFloats(values) | Expression::PackedImages(values) => {
            let name =
                if matches!(expression, Expression::PackedFloats(_)) { "floats" } else { "images" };
            write!(f, "packed-{name}(")?;
            for (i, value) in values.iter().enumerate() {
                if i > 0 {
                    write!(f, ", ")?;
                }
                pretty_print(f, value)?;
            }
            write!(f, ")")
        }
        Expression::ShaderReference { path, .. } => write!(f, "@shader-url({path:?})"),
        Expression::ElementImage { element, .. } => {
            write!(f, "@element-image(")?;
            pretty_print(f, element)?;
            write!(f, ")")
        }
    }
}

/// The token that `node` consists of, if it's just one, ignoring trivia and braces.
fn single_token(node: Option<&NodeOrToken>) -> Option<SyntaxToken> {
    let node = node?.as_node()?;
    let mut tokens = node.descendants_with_tokens().filter_map(|n| n.into_token()).filter(|t| {
        !matches!(
            t.kind(),
            SyntaxKind::Whitespace
                | SyntaxKind::Comment
                | SyntaxKind::Semicolon
                | SyntaxKind::LBrace
                | SyntaxKind::RBrace
        )
    });
    let (Some(token), None) = (tokens.next(), tokens.next()) else { return None };
    Some(SyntaxToken { token, source_file: node.source_file.clone() })
}

/// The identifier that `node` is, with the qualified value of `target_type` it names,
/// such as `MouseCursor.text` for `text;` or `{ text }`.
fn shadowed_value(
    target_type: &Type,
    node: Option<&NodeOrToken>,
    diag: &mut BuildDiagnostics,
) -> Option<(SyntaxToken, SmolStr)> {
    let identifier = single_token(node)?;
    if identifier.kind() != SyntaxKind::Identifier {
        return None;
    }
    let register = typeregister::TypeRegister::default();
    let mut ctx = LookupCtx::empty_context(&register, diag, Default::default());
    ctx.expected_type = target_type.clone();
    let qualified = TypeSpecificLookup::qualified_name(
        &ctx,
        &crate::parser::normalize_identifier(identifier.text()),
    )?;
    Some((identifier, qualified))
}
