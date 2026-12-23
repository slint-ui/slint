// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

//! Inline properties that are simple enough to be inlined
//!
//! If an expression does a single property access or less, it can be inlined
//! in the calling expression

use std::collections::HashSet;

use crate::builtin_functions::BuiltinFunction;
use crate::expression_types::ImageReference;
use crate::langtype::Type;
use crate::llr::{
    CompilationUnit, ContextMap, EvaluationContext, EvaluationScope, Expression, LocalMemberIndex,
    MemberReference, MutExpression,
};

const PROPERTY_ACCESS_COST: isize = 1000;
const ALLOC_COST: isize = 700;
const ARRAY_INDEX_COST: isize = 500;
/// The threshold from which we consider an expression to be worth inlining.
/// less than two allocations. (since property access usually cost one allocation)
const INLINE_THRESHOLD: isize = ALLOC_COST * 2 - 10;
/// Property that are used only once should almost always be inlined unless it is really expensive to compute and we want to cache the result
const INLINE_SINGLE_THRESHOLD: isize = ALLOC_COST * 10;

// The cost of an expression.
fn expression_cost(exp: &Expression, ctx: &EvaluationContext) -> isize {
    let mut cost = match exp {
        Expression::StringLiteral(_) => ALLOC_COST,
        Expression::NumberLiteral(_) => 0,
        Expression::BoolLiteral(_) => 0,
        Expression::KeysLiteral(_) => 0,
        Expression::PropertyReference(_) => PROPERTY_ACCESS_COST,
        Expression::FunctionParameterReference { .. } => return isize::MAX,
        Expression::StoreLocalVariable { .. } => 0,
        Expression::ReadLocalVariable { .. } => 1,
        Expression::StructFieldAccess { .. } => 1,
        Expression::ArrayIndex { .. } => ARRAY_INDEX_COST,
        Expression::Cast { .. } => 0,
        Expression::CodeBlock(_) => 0,
        Expression::BuiltinFunctionCall { function, .. } => builtin_function_cost(function),
        Expression::CallBackCall { callback, .. } => callback_cost(callback, ctx),
        Expression::FunctionCall { function, .. } => callback_cost(function, ctx),
        Expression::ExtraBuiltinFunctionCall { .. } => return isize::MAX,
        Expression::PropertyAssignment { .. } => return isize::MAX,
        Expression::ModelDataAssignment { .. } => return isize::MAX,
        Expression::ArrayIndexAssignment { .. } => return isize::MAX,
        Expression::SliceIndexAssignment { .. } => return isize::MAX,
        Expression::BinaryExpression { .. } => 1,
        Expression::UnaryOp { .. } => 1,
        // Avoid inlining calls to load the image from the cache, as in the worst case the image isn't cached
        // and repeated calls will load the image over and over again. It's better to keep the image cached in the
        // `property<image>` of the `Image` element, with the exception of embedded textures.
        Expression::ImageReference {
            resource_ref: ImageReference::EmbeddedTexture { .. }, ..
        } => 1,
        Expression::ImageReference { .. } => return isize::MAX,
        Expression::Condition { condition, true_expr, false_expr } => {
            return expression_cost(condition, ctx)
                .saturating_add(
                    expression_cost(true_expr, ctx).max(expression_cost(false_expr, ctx)),
                )
                .saturating_add(10);
        }
        // Never inline an array because it is a model and when shared it needs to keep its identity
        // (cf #5249)  (otherwise it would be `ALLOC_COST`)
        Expression::Array { .. } => return isize::MAX,
        Expression::Struct { .. } => 1,
        Expression::EasingCurve(_) => 1,
        Expression::MouseCursor(_) => 1,
        Expression::LinearGradient { .. } => ALLOC_COST,
        Expression::RadialGradient { .. } => ALLOC_COST,
        Expression::ConicGradient { .. } => ALLOC_COST,
        Expression::EnumerationValue(_) => 0,
        Expression::LayoutCacheAccess { .. } => PROPERTY_ACCESS_COST,
        Expression::GridRepeaterCacheAccess { .. } => PROPERTY_ACCESS_COST,
        Expression::WithLayoutItemInfo { .. } => return isize::MAX,
        Expression::WithFlexboxLayoutItemInfo { .. } => return isize::MAX,
        Expression::SolveFlexboxLayoutWithMeasure { .. } => return isize::MAX,
        Expression::BoxLayoutInfoOrthoWithMeasure { .. } => return isize::MAX,
        Expression::FlexboxLayoutInfoCrossAxisWithMeasure { .. } => return isize::MAX,
        Expression::WithGridInputData { .. } => return isize::MAX,
        Expression::MinMax { .. } => 10,
        Expression::EmptyComponentFactory => 10,
        Expression::EmptyDataTransfer => 10,
        Expression::TranslationReference { .. } => PROPERTY_ACCESS_COST + 2 * ALLOC_COST,
        // The body cost is added by the visit() walk below; returning the body
        // cost here would double-count it.
        Expression::Closure { .. } => 0,
        Expression::DashArray(_) => ALLOC_COST,
        // Don't inline: that could duplicate or relocate the hook.
        Expression::DebugHook { .. } => return isize::MAX,
    };

    exp.visit(|e| cost = cost.saturating_add(expression_cost(e, ctx)));

    cost
}

fn callback_cost(_callback: &crate::llr::MemberReference, _ctx: &EvaluationContext) -> isize {
    // TODO: lookup the callback and find out what it does
    isize::MAX
}

fn builtin_function_cost(function: &BuiltinFunction) -> isize {
    match function {
        BuiltinFunction::GetWindowScaleFactor => PROPERTY_ACCESS_COST,
        BuiltinFunction::GetWindowDefaultFontSize => PROPERTY_ACCESS_COST,
        BuiltinFunction::AnimationTick => PROPERTY_ACCESS_COST,
        BuiltinFunction::DecimalSeparator => PROPERTY_ACCESS_COST,
        BuiltinFunction::DefaultWindowTitle => PROPERTY_ACCESS_COST,
        BuiltinFunction::Debug => isize::MAX,
        BuiltinFunction::Mod => 10,
        BuiltinFunction::Round => 10,
        BuiltinFunction::Ceil => 10,
        BuiltinFunction::Floor => 10,
        BuiltinFunction::Abs => 10,
        BuiltinFunction::Sqrt => 10,
        BuiltinFunction::Cos => 10,
        BuiltinFunction::Sin => 10,
        BuiltinFunction::Tan => 10,
        BuiltinFunction::ACos => 10,
        BuiltinFunction::ASin => 10,
        BuiltinFunction::ATan => 10,
        BuiltinFunction::ATan2 => 10,
        BuiltinFunction::Log => 10,
        BuiltinFunction::Ln => 10,
        BuiltinFunction::Pow => 10,
        BuiltinFunction::Exp => 10,
        BuiltinFunction::ToFixed => ALLOC_COST,
        BuiltinFunction::ToPrecision => ALLOC_COST,
        BuiltinFunction::ToStringUnlocalized => ALLOC_COST,
        BuiltinFunction::SetFocusItem | BuiltinFunction::ClearFocusItem => isize::MAX,
        BuiltinFunction::ShowPopupWindow
        | BuiltinFunction::ClosePopupWindow
        | BuiltinFunction::ShowPopupMenu
        | BuiltinFunction::ShowPopupMenuInternal => isize::MAX,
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
        | BuiltinFunction::WindowHide => isize::MAX,
        BuiltinFunction::HasSelection
        | BuiltinFunction::StyledTextHasSelection
        | BuiltinFunction::ContextMenuIsOpen => PROPERTY_ACCESS_COST,
        BuiltinFunction::ItemFontMetrics => PROPERTY_ACCESS_COST,
        BuiltinFunction::StringToFloat => 50,
        BuiltinFunction::StringIsFloat => 50,
        BuiltinFunction::StringIsEmpty => 50,
        BuiltinFunction::StringCharacterCount => 50,
        BuiltinFunction::StringStartsWith | BuiltinFunction::StringEndsWith => 50,
        BuiltinFunction::StringToLowercase | BuiltinFunction::StringToUppercase => ALLOC_COST,
        BuiltinFunction::StringReplaceAll => ALLOC_COST,
        BuiltinFunction::KeysToString => ALLOC_COST,
        BuiltinFunction::ColorRgbaStruct => 50,
        BuiltinFunction::ColorHsvaStruct => 50,
        BuiltinFunction::ColorOklchStruct => 50,
        BuiltinFunction::ColorBrighter => 50,
        BuiltinFunction::ColorDarker => 50,
        BuiltinFunction::ColorTransparentize => 50,
        BuiltinFunction::ColorMix => 50,
        BuiltinFunction::ColorWithAlpha => 50,
        BuiltinFunction::ImageSize => 50,
        BuiltinFunction::ArrayLength => 50,
        BuiltinFunction::ArrayPush
        | BuiltinFunction::ArrayRemove
        | BuiltinFunction::ArrayInsert => ALLOC_COST,
        BuiltinFunction::Rgb => 50,
        BuiltinFunction::Hsv => 50,
        BuiltinFunction::Oklch => 50,
        // Between `INLINE_THRESHOLD` and `INLINE_SINGLE_THRESHOLD` because it can be expensive:
        // a Text lays out its text to measure it, so the call isn't repeated in several readers,
        // but it's inlined into a single one.
        BuiltinFunction::ImplicitLayoutInfo(_) => 3 * PROPERTY_ACCESS_COST,
        BuiltinFunction::ItemAbsolutePosition => isize::MAX,
        BuiltinFunction::RegisterCustomFontByPath => isize::MAX,
        BuiltinFunction::RegisterCustomFontByMemory => isize::MAX,
        BuiltinFunction::RegisterBitmapFont => isize::MAX,
        BuiltinFunction::ColorScheme => PROPERTY_ACCESS_COST,
        BuiltinFunction::AccentColor => PROPERTY_ACCESS_COST,
        BuiltinFunction::ReducedMotion => PROPERTY_ACCESS_COST,
        BuiltinFunction::SupportsNativeMenuBar => 10,
        BuiltinFunction::SetupMenuBar => isize::MAX,
        BuiltinFunction::SetupSystemTrayIcon => isize::MAX,
        BuiltinFunction::MonthDayCount => isize::MAX,
        BuiltinFunction::MonthOffset => isize::MAX,
        BuiltinFunction::FormatDate => isize::MAX,
        BuiltinFunction::DateNow => isize::MAX,
        BuiltinFunction::ValidDate => isize::MAX,
        BuiltinFunction::ParseDate => isize::MAX,
        BuiltinFunction::SetTextInputFocused => PROPERTY_ACCESS_COST,
        BuiltinFunction::TextInputFocused => PROPERTY_ACCESS_COST,
        BuiltinFunction::Translate => 2 * ALLOC_COST + PROPERTY_ACCESS_COST,
        BuiltinFunction::Use24HourFormat => 2 * ALLOC_COST + PROPERTY_ACCESS_COST,
        BuiltinFunction::UpdateTimers => 10,
        BuiltinFunction::DetectOperatingSystem => 10,
        BuiltinFunction::StartTimer => 10,
        BuiltinFunction::StopTimer => 10,
        BuiltinFunction::RestartTimer => 10,
        BuiltinFunction::ParseMarkdown => isize::MAX,
        BuiltinFunction::StringToStyledText => ALLOC_COST,
        BuiltinFunction::ColorToStyledText => ALLOC_COST,
        BuiltinFunction::OpenUrl => isize::MAX,
        BuiltinFunction::MacosBringAllWindowsToFront => isize::MAX,
        BuiltinFunction::PathPointAt => isize::MAX,
        BuiltinFunction::PathAngleAt => isize::MAX,
        // Iterating the model and running the closure is unbounded; never inline.
        BuiltinFunction::ArrayAny | BuiltinFunction::ArrayAll | BuiltinFunction::ArrayFindIndex => {
            isize::MAX
        }
        BuiltinFunction::ScrollTo => isize::MAX,
        BuiltinFunction::EnsureVisible => isize::MAX,
        BuiltinFunction::ListViewEnsureRowVisible => isize::MAX,
    }
}

pub fn inline_simple_expressions(root: &CompilationUnit) {
    // Counter to give each inlined function's argument locals a unique name.
    let mut counter = 0usize;
    let callable_bodies = callable_bodies(root);
    root.for_each_expression(&mut |e, ctx| {
        let run_per_call = callable_bodies.contains(&std::ptr::from_ref(e));
        inline_simple_expressions_in_expression(
            &mut e.borrow_mut(),
            ctx,
            &mut counter,
            run_per_call,
        )
    })
}

/// The bodies of the functions and of the declared callbacks.
fn callable_bodies(root: &CompilationUnit) -> HashSet<*const MutExpression> {
    let is_callback = |p: &MemberReference| match p {
        MemberReference::Relative { local_reference, .. } => {
            matches!(local_reference.reference, LocalMemberIndex::Callback(_))
        }
        MemberReference::Global { member, .. } => matches!(member, LocalMemberIndex::Callback(_)),
    };
    let in_sub_components = root.sub_components.iter().flat_map(|sc| {
        let callbacks = sc.property_init.iter().filter(|(p, _)| is_callback(p));
        sc.functions.iter().map(|f| &f.code).chain(callbacks.map(|(_, b)| &b.expression))
    });
    let in_globals = root.globals.iter().flat_map(|g| {
        let callbacks =
            g.init_values.iter().filter(|(p, _)| matches!(p, LocalMemberIndex::Callback(_)));
        g.functions.iter().map(|f| &f.code).chain(callbacks.map(|(_, b)| &b.expression))
    });
    in_sub_components.chain(in_globals).map(std::ptr::from_ref).collect()
}

/// `run_per_call` is set in the body of a function, declared callback, or closure:
/// a single read there can be evaluated many times.
fn inline_simple_expressions_in_expression(
    expr: &mut Expression,
    ctx: &EvaluationContext,
    counter: &mut usize,
    run_per_call: bool,
) {
    // Inline a call to a function that is called exactly once: move its body to the call site.
    if let Expression::FunctionCall { function, .. } = expr {
        let inline_target = ctx.function_info(function).and_then(|(f, map)| {
            if f.use_count.get() != 1 || !body_is_inline_safe(&f.code.borrow(), &map) {
                return None;
            }
            f.use_count.set(0);
            // count_property_use counts the body in the function's context; re-home the use
            // counts to the call site, where a reference can resolve to a parent-set binding
            // (e.g. `height: 100%`) that is invisible in the function and so under-counted.
            adjust_use_count(&f.code.borrow(), &map.map_context(ctx), -1);
            // Take the body out so it isn't also inlined in place when
            // `for_each_expression` reaches it, which would double-count uses.
            let body = f.code.replace(Expression::CodeBlock(Vec::new()));
            Some((body, f.args.clone(), map))
        });
        if let Some((mut body, arg_types, map)) = inline_target {
            let Expression::FunctionCall { arguments, .. } =
                std::mem::replace(expr, Expression::CodeBlock(Vec::new()))
            else {
                unreachable!()
            };
            let uid = *counter;
            *counter += 1;
            map.map_expression(&mut body);
            // Re-count in the call-site context (see above).
            adjust_use_count(&body, ctx, 1);
            substitute_function_parameters(&mut body, uid, &arg_types);
            *expr = if arguments.is_empty() {
                body
            } else {
                let mut stmts = arguments
                    .into_iter()
                    .enumerate()
                    .map(|(i, a)| Expression::StoreLocalVariable {
                        name: function_arg_local_name(uid, i),
                        value: Box::new(a),
                    })
                    .collect::<Vec<_>>();
                stmts.push(body);
                Expression::CodeBlock(stmts)
            };
            // Inline further within the freshly inlined body (nested single calls,
            // constant properties now visible at the call site, ...).
            inline_simple_expressions_in_expression(expr, ctx, counter, run_per_call);
            return;
        }
    }

    if let Expression::PropertyReference(prop) = expr {
        let prop_info = ctx.property_info(prop);
        if prop_info.analysis.as_ref().is_some_and(|a| !a.is_set && !a.is_set_externally) {
            if let Some((binding, map)) = prop_info.binding {
                // A binding loop that is only a warning reaches this pass as a cycle. The binding
                // being visited is mutably borrowed by `inline_simple_expressions`: don't inline
                // it into itself.
                if binding.expression.try_borrow().is_ok()
                    && binding.animation.is_none()
                    && binding.kind != super::super::BindingKind::State
                {
                    let mapped_ctx = map.map_context(ctx);
                    let cost = expression_cost(&binding.expression.borrow(), &mapped_ctx);
                    let use_count = binding.use_count.get();
                    debug_assert!(
                        use_count > 0,
                        "We use a property and its count is zero: {}",
                        crate::llr::pretty_print::DisplayPropertyRef(prop, ctx)
                    );
                    // The binding's count includes one for being needed, so use the property's own.
                    // A native item property has none: the item itself reads its binding.
                    let read_once = !run_per_call
                        && is_in_current_scope(prop, ctx)
                        && prop_info.use_count.is_some_and(|c| c.get() == 1);
                    if cost <= INLINE_THRESHOLD || (read_once && cost <= INLINE_SINGLE_THRESHOLD) {
                        // Perform inlining
                        *expr = binding.expression.borrow().clone();
                        map.map_expression(expr);
                        // adjust use count
                        binding.use_count.set(use_count - 1);
                        if let Some(use_count) = prop_info.use_count {
                            use_count.set(use_count.get() - 1);
                        }
                        adjust_use_count(expr, ctx, 1);
                        if read_once {
                            adjust_use_count(&binding.expression.borrow(), &mapped_ctx, -1);
                            binding.expression.replace(Expression::CodeBlock(Vec::new()));
                        }
                    }
                }
            } else if let Some(use_count) = prop_info.use_count
                && let Some(e) = Expression::default_value_for_type(&prop_info.ty)
            {
                use_count.set(use_count.get() - 1);
                *expr = e;
            }
        }
    };

    if let Expression::Condition { .. } = expr {
        // An `else if` chain nests in the false branch: iterate it, so the stack depth stays bounded.
        let mut links = Vec::new();
        let mut node = std::mem::replace(expr, Expression::CodeBlock(Vec::new()));
        while let Expression::Condition { mut condition, mut true_expr, false_expr } = node {
            inline_simple_expressions_in_expression(&mut condition, ctx, counter, run_per_call);
            inline_simple_expressions_in_expression(&mut true_expr, ctx, counter, run_per_call);
            links.push((condition, true_expr));
            node = *false_expr;
        }
        inline_simple_expressions_in_expression(&mut node, ctx, counter, run_per_call);
        for (condition, true_expr) in links.into_iter().rev() {
            node = Expression::Condition { condition, true_expr, false_expr: Box::new(node) };
            fold_constant_expression(&mut node, ctx);
        }
        *expr = node;
        return;
    }

    let run_per_call = run_per_call || matches!(expr, Expression::Closure { .. });
    expr.visit_mut(|e| inline_simple_expressions_in_expression(e, ctx, counter, run_per_call));

    fold_constant_expression(expr, ctx);
}

/// Folds a comparison of two literals, and a condition on a literal,
/// such as `vertical == vertical ? 200 : 32` once inlining replaced a constant property.
/// clang rejects the C++ `Vertical == Vertical` with `-Wtautological-compare`.
fn fold_constant_expression(expr: &mut Expression, ctx: &EvaluationContext) {
    match expr {
        Expression::BinaryExpression { lhs, rhs, op } => {
            if let Some(value) = fold_literal_comparison(lhs, *op, rhs) {
                *expr = Expression::BoolLiteral(value);
            }
        }
        Expression::Condition { condition, true_expr, false_expr } => {
            let Expression::BoolLiteral(take_true) = **condition else { return };
            if true_expr.ty(ctx) != false_expr.ty(ctx) {
                return;
            }
            let taken = if take_true { true_expr } else { false_expr };
            *expr = std::mem::replace(&mut **taken, Expression::CodeBlock(Vec::new()));
        }
        _ => {}
    }
}

fn fold_literal_comparison(lhs: &Expression, op: char, rhs: &Expression) -> Option<bool> {
    if let (Some(a), Some(b)) = (number_literal(lhs), number_literal(rhs)) {
        let ordering = a.partial_cmp(&b)?;
        return match op {
            '=' => Some(ordering.is_eq()),
            '!' => Some(ordering.is_ne()),
            '<' => Some(ordering.is_lt()),
            '>' => Some(ordering.is_gt()),
            '≤' => Some(ordering.is_le()),
            '≥' => Some(ordering.is_ge()),
            _ => None,
        };
    }
    let equal = match (lhs, rhs) {
        (Expression::BoolLiteral(a), Expression::BoolLiteral(b)) => a == b,
        (Expression::EnumerationValue(a), Expression::EnumerationValue(b)) => a == b,
        _ => return None,
    };
    match op {
        '=' => Some(equal),
        '!' => Some(!equal),
        _ => None,
    }
}

/// The value of a number literal, seen through the casts that int properties add.
fn number_literal(expr: &Expression) -> Option<f64> {
    match expr {
        Expression::NumberLiteral(n) => Some(*n),
        Expression::Cast { from, to: Type::Float32 } => number_literal(from),
        // The generators convert with a saturating truncation, like `as i32`.
        Expression::Cast { from, to: Type::Int32 } => number_literal(from).map(|n| n as i32 as f64),
        _ => None,
    }
}

/// Whether a function body can be moved to its single call site through `map`.
///
/// Unsafe when it references state that only exists in the declaring component
/// and cannot be remapped by `ContextMap::map_expression`:
/// the menu item tree of a popup menu, and `UpdateTimers`,
/// refer to the enclosing component implicitly,
/// so they can only move within the same component.
/// A `ModelDataAssignment` reaches its repeater by parent depth alone,
/// so `map` must not have a sub-component path.
/// Also unsafe when it reads a parameter more than once:
/// a real call clones each read (`args.N.clone()`),
/// but the inlined body reads a local that a second read would move.
fn body_is_inline_safe(exp: &Expression, map: &ContextMap) -> bool {
    let mut params = std::collections::HashSet::new();
    let mut safe = true;
    exp.visit_recursive(&mut |e| match e {
        Expression::FunctionParameterReference { index } => safe &= params.insert(*index),
        Expression::BuiltinFunctionCall { function, .. } => {
            safe &= match function {
                BuiltinFunction::ShowPopupMenu
                | BuiltinFunction::ShowPopupMenuInternal
                | BuiltinFunction::UpdateTimers => matches!(map, ContextMap::Identity),
                _ => true,
            }
        }
        Expression::ModelDataAssignment { .. } => {
            safe &= match map {
                ContextMap::Identity => true,
                ContextMap::InSubElement { path, .. } => path.is_empty(),
                ContextMap::InGlobal(_) => false,
            }
        }
        _ => {}
    });
    safe
}

/// The local variable name holding argument `index` of the function inlined with `uid`.
fn function_arg_local_name(uid: usize, index: usize) -> smol_str::SmolStr {
    smol_str::format_smolstr!("inlined_fn_arg_{uid}_{index}")
}

/// Replace `FunctionParameterReference` with a read of the local that holds the argument.
fn substitute_function_parameters(expr: &mut Expression, uid: usize, arg_types: &[Type]) {
    expr.visit_recursive_mut(&mut |e| {
        if let Expression::FunctionParameterReference { index } = e {
            let index = *index;
            *e = Expression::ReadLocalVariable {
                name: function_arg_local_name(uid, index),
                ty: arg_types[index].clone(),
            };
        }
    });
}

/// Whether `prop` belongs to the component instance or global that `ctx` evaluates in.
fn is_in_current_scope(prop: &MemberReference, ctx: &EvaluationContext) -> bool {
    match prop {
        MemberReference::Relative { parent_level, .. } => *parent_level == 0,
        MemberReference::Global { global_index, .. } => {
            matches!(ctx.current_scope, EvaluationScope::Global(g) if g == *global_index)
        }
    }
}

fn adjust_use_count(expr: &Expression, ctx: &EvaluationContext, adjust: isize) {
    expr.visit_property_references(ctx, &mut |p, ctx| {
        let prop_info = ctx.property_info(p);
        if let Some(use_count) = prop_info.use_count {
            use_count.set(use_count.get().checked_add_signed(adjust).unwrap());
        }
        if let Some((binding, _)) = prop_info.binding {
            let use_count = binding.use_count.get().checked_add_signed(adjust).unwrap();
            binding.use_count.set(use_count);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Compile `source`, lower it to the LLR (which runs this pass),
    /// and return the comparisons and conditions left: those on literals, and the others.
    /// The runtime ones come with their operator, `?` for a condition.
    fn comparisons_left(source: &str) -> (Vec<String>, Vec<(char, String)>) {
        let unit = crate::llr::lower_test_source(source);
        fn is_literal(e: &Expression) -> bool {
            match e {
                Expression::Cast { from, .. } => is_literal(from),
                _ => matches!(
                    e,
                    Expression::NumberLiteral(_)
                        | Expression::BoolLiteral(_)
                        | Expression::EnumerationValue(_)
                ),
            }
        }
        let (mut constant, mut runtime) = (Vec::new(), Vec::new());
        unit.for_each_expression(&mut |e, ctx| {
            e.borrow().visit_recursive(&mut |e| {
                let text = || crate::llr::pretty_print::DisplayExpression(e, ctx).to_string();
                match e {
                    Expression::BinaryExpression { lhs, rhs, op } if "=!<>≤≥".contains(*op) => {
                        if is_literal(lhs) && is_literal(rhs) {
                            constant.push(text());
                        } else {
                            runtime.push((*op, text()));
                        }
                    }
                    Expression::Condition { condition, .. } => {
                        if matches!(**condition, Expression::BoolLiteral(_)) {
                            constant.push(text());
                        } else {
                            runtime.push(('?', text()));
                        }
                    }
                    _ => {}
                }
            })
        });
        (constant, runtime)
    }

    /// Compile `source`, lower it to the LLR (which runs this pass),
    /// and return the names of the properties left in the public component's root sub-component.
    fn property_names(source: &str) -> Vec<String> {
        let unit = crate::llr::lower_test_source(source);
        let root = unit.public_components.iter().next().unwrap().item_tree.root;
        unit.sub_components[root].properties.iter().map(|p| p.name.to_string()).collect()
    }

    #[test]
    fn inlines_a_property_read_once() {
        // Both bindings cost more than `INLINE_THRESHOLD`, so only the single read is inlined.
        let names = property_names(
            r#"
export component Foo {
    in property <int> a;
    in property <int> b;
    in property <int> c;
    property <int> once: (root.a + root.b) * root.c;
    property <int> twice: (root.a + root.b) * root.c;
    out property <int> r1: root.once + 1;
    out property <int> r2: root.twice + 1;
    out property <int> r3: root.twice + 2;
}
"#,
        );
        assert!(!names.iter().any(|n| n.ends_with("_once")), "{names:?}");
        assert!(names.iter().any(|n| n.ends_with("_twice")), "{names:?}");
    }

    #[test]
    fn inlines_an_item_layout_info_read_once() {
        // With a fixed size and position, only the out properties read the text's layout info.
        let names = |reads: &str| {
            property_names(&format!(
                "export component Foo {{ t := Text {{ text: \"x\"; x: 0; y: 0; width: 10px; height: 10px; }} {reads} }}"
            ))
        };
        let once = names("out property <length> w: t.preferred-width;");
        assert!(!once.iter().any(|n| n.contains("implicit-layoutinfo")), "{once:?}");
        let twice = names(
            "out property <length> w: t.preferred-width; out property <length> m: t.min-width;",
        );
        assert!(twice.iter().any(|n| n.contains("implicit-layoutinfo-h")), "{twice:?}");
    }

    /// A property read once from a `for` delegate, or from another component through a global,
    /// stays a property, so that its binding is evaluated once and not by every instance.
    #[test]
    fn keeps_a_property_read_by_other_instances() {
        let source = r#"
global Glob {
    in property <int> a;
    in property <int> b;
    in property <int> c;
    out property <int> from-global: (self.a + self.b) * self.c;
    property <int> local: (self.a + self.b) * self.c;
    out property <int> r: self.local * self.a + self.b;
}
export component Foo {
    in property <int> a;
    in property <int> b;
    in property <int> c;
    property <int> from-row: (root.a + root.b) * root.c;
    for i in 3: Rectangle { x: root.from-row * 1px; }
    t := Text { text: "x"; x: 0; y: 0; width: 10px; height: 10px; }
    for i in 3: Rectangle { width: t.preferred-width; }
    // Set the inputs, so that the bindings of the global aren't constant.
    init => { Glob.a = root.a; Glob.b = root.b; Glob.c = root.c; }
    out property <int> r1: Glob.from-global + 1;
    out property <int> r2: Glob.r + 1;
}
"#;
        let names = property_names(source);
        assert!(names.iter().any(|n| n.ends_with("_from-row")), "{names:?}");
        assert!(
            names.iter().any(|n| n.contains("t-") && n.contains("preferred-width")),
            "{names:?}"
        );

        let unit = crate::llr::lower_test_source(source);
        let globals: Vec<_> =
            unit.globals.iter().flat_map(|g| &g.properties).map(|p| p.name.as_str()).collect();
        assert!(globals.iter().any(|n| n.ends_with("from-global")), "{globals:?}");
        assert!(!globals.contains(&"local"), "{globals:?}");
    }

    /// A property read once in a function, callback, or closure stays a property,
    /// because the body can run many times, such as for each row of a `for`.
    #[test]
    fn keeps_a_property_read_by_a_callable() {
        let mut config =
            crate::CompilerConfiguration::new(crate::generator::OutputFormat::Interpreter);
        config.experimental_features = crate::ExperimentalFeature::Closures.into();
        let keeps_heavy = |global_code: &str, code: &str| {
            let heavy = "in property <int> a; in property <int> b; in property <int> c;
                property <int> heavy: (self.a + self.b) * self.c;";
            let source = format!(
                r#"
global Glob {{
    {heavy}
    {global_code}
}}
export component Foo {{
    {heavy}
    in property <[int]> m;
    init => {{ Glob.a = root.a; Glob.b = root.b; Glob.c = root.c; }}
    {code}
}}
"#
            );
            let unit = crate::llr::lower_test_source_with_config(&source, config.clone());
            let root = unit.public_components.first().unwrap().item_tree.root;
            let in_global = unit.globals.iter().flat_map(|g| &g.properties);
            unit.sub_components[root]
                .properties
                .iter()
                .chain(in_global)
                .any(|p| p.name == "heavy" || p.name.ends_with("_heavy"))
        };
        let function = "public pure function f(i: int) -> int { return self.heavy + i; }";
        let callback = "pure callback f(int) -> int; f(i) => { self.heavy + i }";
        let one_call = "for i in 3: Rectangle { x: root.f(i) * 1px; }";
        let two_calls = "for i in 3: Rectangle { x: root.f(i) * 1px; y: root.f(i + 1) * 1px; }";
        let global_call = "for i in 3: Rectangle { x: Glob.f(i) * 1px; }";
        let two_global_calls =
            "for i in 3: Rectangle { x: Glob.f(i) * 1px; y: Glob.f(i + 1) * 1px; }";
        let not_kept: Vec<_> = [
            ("", format!("{function} {one_call}")),
            ("", format!("{function} {two_calls}")),
            ("", format!("{callback} {one_call}")),
            (function, global_call.into()),
            (function, two_global_calls.into()),
            (callback, global_call.into()),
            ("", "out property <bool> r: root.m.any((x) => x == root.heavy);".into()),
        ]
        .into_iter()
        .filter(|(global_code, code)| !keeps_heavy(global_code, code))
        .collect();
        assert!(not_kept.is_empty(), "{not_kept:#?}");

        assert!(!keeps_heavy("", "out property <int> r: root.heavy + 1;"));
    }

    /// Without edition 1.19 or newer, a binding loop through the window layout is only
    /// a warning, and it hides the inner loop.
    #[test]
    fn leaves_a_binding_loop_in_place() {
        let unit = crate::llr::lower_test_source(
            r#"
export component TestCase inherits Window {
    HorizontalLayout {
        Rectangle {
            VerticalLayout {
                Rectangle { width: parent.width; }
            }
        }
    }
}
"#,
        );
        // The loop is left as a binding that reads its own property.
        let reads_itself = unit.sub_components.iter().any(|sc| {
            sc.property_init.iter().any(|(prop, binding)| {
                let mut found = false;
                binding.expression.borrow().visit_recursive(&mut |e| {
                    found |= matches!(e, Expression::PropertyReference(p) if p == prop);
                });
                found
            })
        });
        assert!(reads_itself);
    }

    #[test]
    fn folds_inlined_constants() {
        // The parent sets the inputs of `upright` and `flat` to constants,
        // which are inlined into the bindings of `Item`, and those of `live` to runtime values.
        let source = r#"
component Item {
    in property <Orientation> orientation: horizontal;
    in property <int> level: 1;
    in property <bool> flag;
    preferred-height: root.orientation == Orientation.vertical ? 200px : 32px;
    out property <bool> is-horizontal: root.orientation != Orientation.vertical;
    out property <bool> above-two: root.level > 2;
    out property <bool> below-two: root.level < 2;
    out property <bool> at-least-two: root.level >= 2;
    out property <bool> at-most-two: root.level <= 2;
    out property <bool> is-two: root.level == 2;
    out property <bool> not-two: root.level != 2;
    out property <bool> unflagged: root.flag != true;
}

export component Foo {
    in property <Orientation> live-orientation;
    in property <int> live-level;
    in property <bool> live-flag;
    VerticalLayout {
        upright := Item { orientation: vertical; level: 2; flag: true; }
        flat := Item { level: 5; }
        live := Item { orientation: root.live-orientation; level: root.live-level; flag: root.live-flag; }
    }
    out property <bool> result: !upright.is-horizontal && flat.is-horizontal
        && !upright.above-two && flat.above-two && !upright.below-two && !flat.below-two
        && upright.at-least-two && flat.at-least-two && upright.at-most-two && !flat.at-most-two
        && upright.is-two && !flat.is-two && !upright.not-two && flat.not-two
        && !upright.unflagged && flat.unflagged;
    out property <bool> live-result: live.is-horizontal && live.above-two && live.below-two
        && live.at-least-two && live.at-most-two && live.is-two && live.not-two && live.unflagged;
}
"#;
        let (constant, runtime) = comparisons_left(source);
        assert!(constant.is_empty(), "{constant:#?}");
        for kept in ['=', '!', '<', '>', '≤', '≥', '?'] {
            assert!(
                runtime.iter().any(|(op, text)| *op == kept && text.contains("live-")),
                "no '{kept}' on a `live` input left: {runtime:#?}"
            );
        }
    }
}
