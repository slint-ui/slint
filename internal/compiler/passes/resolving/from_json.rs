// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

//! Implements the `@from-json(...)` compile-time macro: reads a JSON file at compile time
//! and converts a value from it into an [`Expression`] matching the target property's type.

use crate::diagnostics::Spanned;
use crate::expression_tree::Expression;
use crate::expression_types::{ImageReference, Unit};
use crate::langtype::{Struct, StructName, Type};
use crate::lookup::LookupCtx;
use crate::parser::{SyntaxKind, SyntaxNode, SyntaxToken, syntax_nodes};
use crate::source_path::SourcePath;
use smol_str::SmolStr;

/// Resolves a `@from-json(...)` call, a member access, or an index expression.
/// A member access or index expression that doesn't apply to a `@from-json(...)` call
/// resolves as usual.
pub fn resolve(node: SyntaxNode, ctx: &mut LookupCtx) -> Expression {
    if let Some((at_from_json, steps)) = as_chain(&node)
        && let Some(expr) = lower(&at_from_json, &steps, &node, ctx)
    {
        #[cfg(feature = "slint-sc")]
        ctx.diag.slint_sc_error("@from-json() expressions are", &node);
        return expr;
    }
    if node.kind() == SyntaxKind::MemberAccess {
        return Expression::from_member_access_node(node.into(), ctx);
    }
    #[cfg(feature = "slint-sc")]
    ctx.diag.slint_sc_error("Index expressions are", &node);
    Expression::from_index_expression_node(node.into(), ctx)
}

/// One `.member` or `[index]` applied to the value of a `@from-json(...)` call.
pub enum Step {
    Member(SyntaxToken),
    Index(syntax_nodes::Expression),
}

/// If `node` is a chain of `.member` and `[index]` on a `@from-json(...)` call,
/// returns the call and the steps in source order.
fn as_chain(node: &SyntaxNode) -> Option<(syntax_nodes::AtFromJson, Vec<Step>)> {
    let mut steps = Vec::new();
    let mut current = node.clone();
    loop {
        current = match current.kind() {
            SyntaxKind::AtFromJson => break,
            SyntaxKind::MemberAccess => {
                let member = syntax_nodes::MemberAccess::from(current);
                steps.push(Step::Member(member.child_token(SyntaxKind::Identifier)?));
                member.Expression().into()
            }
            SyntaxKind::IndexExpression => {
                let (array, index) = syntax_nodes::IndexExpression::from(current).Expression();
                steps.push(Step::Index(index));
                array.into()
            }
            SyntaxKind::Expression => current.first_child()?,
            _ => return None,
        };
    }
    steps.reverse();
    Some((current.into(), steps))
}

/// Lowers `node`, followed by `steps`, to a literal of the expected type.
/// `whole` is the complete expression, used to report a mismatching value.
///
/// Returns `None` if a `.member` step applies to a JSON value that isn't an object,
/// such as `.length` on an array.
/// The caller then resolves `whole` as a regular member access or index expression.
fn lower(
    node: &syntax_nodes::AtFromJson,
    steps: &[Step],
    whole: &SyntaxNode,
    ctx: &mut LookupCtx,
) -> Option<Expression> {
    let Some(path_token) = node.child_token(SyntaxKind::StringLiteral) else {
        debug_assert!(ctx.diag.has_errors());
        return Some(Expression::Invalid);
    };
    let Some(path_str) =
        crate::literals::unescape_string_reporting(Some(&path_token), ctx.diag, node)
    else {
        return Some(Expression::Invalid);
    };

    let resolved = match ctx.type_loader {
        Some(loader) => loader.resolve_from_json_path(node, &path_str),
        None => node
            .source_file
            .path()
            .parent()
            .join(&path_str)
            .unwrap_or_else(|| SourcePath::new(&path_str)),
    };
    let content = ctx
        .type_loader
        .and_then(|loader| loader.from_json_file(&resolved))
        .unwrap_or_else(|| std::rc::Rc::new(resolved.read_to_string()));
    let content = match &*content {
        Ok(content) => content,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            ctx.diag.push_error(format!("Cannot find JSON file {resolved}"), &path_token);
            return Some(Expression::Invalid);
        }
        Err(err) => {
            ctx.diag.push_error(format!("Cannot read JSON file {resolved}: {err}"), &path_token);
            return Some(Expression::Invalid);
        }
    };
    // serde_json rejects the UTF-8 BOM that some editors write.
    let content = content.strip_prefix('\u{feff}').unwrap_or(content);

    let json: serde_json::Value = match serde_json::from_str(content) {
        Ok(v) => v,
        Err(err) => {
            ctx.diag.push_error(format!("Cannot parse JSON file {resolved}: {err}"), &path_token);
            return Some(Expression::Invalid);
        }
    };

    let mut current = &json;
    let mut path = JsonPath::default();
    for step in steps {
        let next = match step {
            Step::Member(token) => member(current.as_object()?, token, &path, &resolved, ctx),
            Step::Index(index) => element(current, index, &path, &resolved, ctx),
        };
        let Some((segment, value)) = next else {
            return Some(Expression::Invalid);
        };
        path.0.push(segment);
        current = value;
    }

    let target_ty = match &ctx.expected_type {
        Type::Invalid
        | Type::Void
        | Type::InferredProperty
        | Type::InferredCallback
        | Type::Model => None,
        _ if !is_converted_to_expected_type(whole) => None,
        ty => Some(ty.clone()),
    };
    let target_ty = target_ty.unwrap_or_else(|| infer_type(current));
    Some(json_to_expression(current, &target_ty, &mut path, &resolved, whole, ctx))
}

/// Whether `node` is converted to the `expected_type` of the lookup context.
/// The operands of these parents aren't, but the context still holds the type of the enclosing binding.
fn is_converted_to_expected_type(node: &SyntaxNode) -> bool {
    let mut node = node.node.clone();
    while let Some(parent) = node.parent() {
        match parent.kind() {
            SyntaxKind::Expression => node = parent,
            SyntaxKind::BinaryExpression
            | SyntaxKind::UnaryOpExpression
            | SyntaxKind::StringTemplate
            | SyntaxKind::MemberAccess
            | SyntaxKind::IndexExpression => return false,
            _ => return true,
        }
    }
    true
}

/// The Slint type for a JSON value: a number is a `float` and an object an anonymous struct.
fn infer_type(value: &serde_json::Value) -> Type {
    match value {
        serde_json::Value::Null => Type::Invalid,
        serde_json::Value::Bool(_) => Type::Bool,
        serde_json::Value::Number(_) => Type::Float32,
        serde_json::Value::String(_) => Type::String,
        serde_json::Value::Array(array) if array.is_empty() => Type::Array(Type::Void.into()),
        serde_json::Value::Array(array) => Type::Array(
            Expression::common_target_type_for_type_list(array.iter().map(infer_type)).into(),
        ),
        serde_json::Value::Object(object) => Type::Struct(
            Struct::new(
                object
                    .iter()
                    .map(|(key, value)| {
                        (crate::parser::normalize_identifier(key), infer_type(value))
                    })
                    .collect(),
                StructName::None,
            )
            .into(),
        ),
    }
}

/// Looks up the key named by `token` in `object`.
fn member<'a>(
    object: &'a serde_json::Map<String, serde_json::Value>,
    token: &SyntaxToken,
    path: &JsonPath,
    file: &SourcePath,
    ctx: &mut LookupCtx,
) -> Option<(Segment, &'a serde_json::Value)> {
    let name = token.text();
    let Some((key, value)) = lookup_key(object, name) else {
        let message = if path.0.is_empty() {
            format!("No key '{name}' at the root of the JSON file {}", file)
        } else {
            format!("No key '{name}' in '{path}' of the JSON file {}", file)
        };
        ctx.diag.push_error(message, token);
        return None;
    };
    Some((Segment::Key(key.into()), value))
}

/// Looks up the element at the integer literal `index` in `value`.
fn element<'a>(
    value: &'a serde_json::Value,
    index: &syntax_nodes::Expression,
    path: &JsonPath,
    file: &SourcePath,
    ctx: &mut LookupCtx,
) -> Option<(Segment, &'a serde_json::Value)> {
    let Some(i) = integer_literal(index) else {
        ctx.diag.push_error(
            "The index into a @from-json() value must be an integer literal, such as '[0]'".into(),
            index,
        );
        return None;
    };
    let Some(array) = value.as_array() else {
        ctx.diag.push_error(path.not_an_array(file), index);
        return None;
    };
    let Some(element) = usize::try_from(i).ok().and_then(|i| array.get(i)) else {
        ctx.diag.push_error(
            format!(
                "Index {i} is out of range for the JSON array {}, which has {} elements",
                path.location(file),
                array.len()
            ),
            index,
        );
        return None;
    };
    Some((Segment::Index(i as usize), element))
}

/// The value of `expr` if it's an integer literal, optionally negated.
fn integer_literal(expr: &syntax_nodes::Expression) -> Option<i64> {
    match expr.first_child() {
        None => expr.child_token(SyntaxKind::NumberLiteral)?.text().parse().ok(),
        Some(node) if node.kind() == SyntaxKind::UnaryOpExpression => {
            let unary = syntax_nodes::UnaryOpExpression::from(node);
            unary.child_token(SyntaxKind::Minus)?;
            integer_literal(&unary.Expression()).map(|i| -i)
        }
        Some(_) => None,
    }
}

/// A position inside a JSON document, as the sequence of keys and indices that leads there.
#[derive(Default)]
struct JsonPath(Vec<Segment>);

enum Segment {
    Key(SmolStr),
    Index(usize),
}

impl std::fmt::Display for JsonPath {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for (i, segment) in self.0.iter().enumerate() {
            match segment {
                Segment::Key(key) if i == 0 => write!(f, "{key}")?,
                Segment::Key(key) => write!(f, ".{key}")?,
                Segment::Index(index) => write!(f, "[{index}]")?,
            }
        }
        Ok(())
    }
}

impl JsonPath {
    /// "at 'a.b' in FILE", or "at the root of FILE".
    fn location(&self, file: &SourcePath) -> String {
        if self.0.is_empty() {
            format!("at the root of {}", file)
        } else {
            format!("at '{self}' in {}", file)
        }
    }

    /// The error for a value that isn't an array.
    fn not_an_array(&self, file: &SourcePath) -> String {
        if self.0.is_empty() {
            format!("The root of the JSON file {} is not an array", file)
        } else {
            format!("'{self}' in the JSON file {} is not an array", file)
        }
    }
}

/// Look up `key` in `map`: try an exact match first, then fall back to comparing
/// `normalize_identifier`-normalized (underscore/dash-insensitive) keys.
fn lookup_key<'a>(
    map: &'a serde_json::Map<String, serde_json::Value>,
    key: &str,
) -> Option<(&'a str, &'a serde_json::Value)> {
    if let Some((k, v)) = map.get_key_value(key) {
        return Some((k, v));
    }
    let normalized_key = crate::parser::normalize_identifier(key);
    map.iter()
        .find(|(k, _)| crate::parser::normalize_identifier(k) == normalized_key)
        .map(|(k, v)| (k.as_str(), v))
}

fn json_kind(value: &serde_json::Value) -> &'static str {
    match value {
        serde_json::Value::Null => "null",
        serde_json::Value::Bool(_) => "boolean",
        serde_json::Value::Number(_) => "number",
        serde_json::Value::String(_) => "string",
        serde_json::Value::Array(_) => "array",
        serde_json::Value::Object(_) => "object",
    }
}

/// Report that `value` cannot be used for `target`, and return `Expression::Invalid`.
fn mismatch(
    value: &serde_json::Value,
    target: &Type,
    path: &JsonPath,
    file: &SourcePath,
    node: &SyntaxNode,
    ctx: &mut LookupCtx,
) -> Expression {
    if matches!(value, serde_json::Value::Null) && *target == Type::Invalid {
        ctx.diag.push_error(
            format!(
                "The JSON value {} is null, which has no Slint equivalent. Replace it with a value",
                path.location(file)
            ),
            node,
        );
    } else if matches!(value, serde_json::Value::Null) {
        ctx.diag.push_error(
            format!(
                "The JSON value {} is null, which cannot be used for a value of type {target}",
                path.location(file)
            ),
            node,
        );
    } else {
        ctx.diag.push_error(
            format!(
                "Cannot use the JSON {} {} for a value of type {target}",
                json_kind(value),
                path.location(file)
            ),
            node,
        );
    }
    Expression::Invalid
}

fn json_to_expression(
    value: &serde_json::Value,
    target: &Type,
    path: &mut JsonPath,
    file: &SourcePath,
    node: &SyntaxNode,
    ctx: &mut LookupCtx,
) -> Expression {
    match target {
        Type::Bool => match value {
            serde_json::Value::Bool(b) => Expression::BoolLiteral(*b),
            _ => mismatch(value, target, path, file, node, ctx),
        },
        Type::String => match value {
            serde_json::Value::String(s) => Expression::StringLiteral(s.as_str().into()),
            _ => mismatch(value, target, path, file, node, ctx),
        },
        Type::Int32 => match value.as_f64() {
            Some(n) if n.fract() == 0.0 && n >= i32::MIN as f64 && n <= i32::MAX as f64 => {
                Expression::Cast {
                    from: Box::new(Expression::NumberLiteral(n, Unit::None)),
                    to: Type::Int32,
                }
            }
            Some(n) if n.fract() == 0.0 => {
                ctx.diag.push_error(
                    format!(
                        "The JSON number {n} {} is out of range for an int",
                        path.location(file)
                    ),
                    node,
                );
                Expression::Invalid
            }
            Some(n) => {
                ctx.diag.push_error(
                    format!("The JSON number {n} {} is not an integer", path.location(file)),
                    node,
                );
                Expression::Invalid
            }
            None => mismatch(value, target, path, file, node, ctx),
        },
        Type::Float32 => match value.as_f64() {
            Some(n) => Expression::NumberLiteral(n, Unit::None),
            None => mismatch(value, target, path, file, node, ctx),
        },
        Type::Percent => match value.as_f64() {
            Some(n) => Expression::NumberLiteral(n, Unit::Percent),
            None => mismatch(value, target, path, file, node, ctx),
        },
        Type::Duration | Type::PhysicalLength | Type::LogicalLength | Type::Rem | Type::Angle => {
            match value.as_f64() {
                Some(n) => Expression::NumberLiteral(n, target.default_unit().unwrap()),
                None => mismatch(value, target, path, file, node, ctx),
            }
        }
        Type::Color => match value {
            serde_json::Value::String(s) => color_expression(s, path, file, node, ctx),
            _ => mismatch(value, target, path, file, node, ctx),
        },
        Type::Brush => match value {
            serde_json::Value::String(s) => match color_expression(s, path, file, node, ctx) {
                Expression::Invalid => Expression::Invalid,
                color => Expression::Cast { from: Box::new(color), to: Type::Brush },
            },
            _ => mismatch(value, target, path, file, node, ctx),
        },
        Type::Enumeration(e) => match value {
            serde_json::Value::String(s) => {
                let s = s.strip_prefix(&format!("{}.", e.name)).unwrap_or(s.as_str());
                let normalized = crate::parser::normalize_identifier(s);
                match e.values.iter().position(|v| *v == normalized) {
                    Some(idx) => Expression::EnumerationValue(crate::langtype::EnumerationValue {
                        value: idx,
                        enumeration: e.clone(),
                    }),
                    None => {
                        ctx.diag.push_error(
                            format!(
                                "'{s}' is not a value of the enum '{}'. Expected one of: {}",
                                e.name,
                                e.values.join(", ")
                            ),
                            node,
                        );
                        Expression::Invalid
                    }
                }
            }
            _ => mismatch(value, target, path, file, node, ctx),
        },
        Type::Array(elem_ty) => match value.as_array() {
            Some(arr) => {
                let elem_ty = (**elem_ty).clone();
                let mut values = Vec::with_capacity(arr.len());
                for (i, v) in arr.iter().enumerate() {
                    path.0.push(Segment::Index(i));
                    values.push(json_to_expression(v, &elem_ty, path, file, node, ctx));
                    path.0.pop();
                }
                Expression::Array { element_ty: elem_ty, values }
            }
            None => mismatch(value, target, path, file, node, ctx),
        },
        Type::Image => match value {
            serde_json::Value::String(s) => image_expression(s, file, node, ctx),
            _ => mismatch(value, target, path, file, node, ctx),
        },
        Type::Struct(st) => match value.as_object() {
            Some(obj) => {
                let mut values = std::collections::BTreeMap::new();
                for (field_name, field_ty) in &st.fields {
                    let expr = match lookup_key(obj, field_name) {
                        Some((key, v)) => {
                            path.0.push(Segment::Key(key.into()));
                            let e = json_to_expression(v, field_ty, path, file, node, ctx);
                            path.0.pop();
                            e
                        }
                        None => Expression::default_value_for_field(st, field_name),
                    };
                    values.insert(field_name.clone(), expr);
                }
                Expression::Struct { ty: st.clone(), values }
            }
            None => mismatch(value, target, path, file, node, ctx),
        },
        _ => mismatch(value, target, path, file, node, ctx),
    }
}

/// An image for `reference`, which is a `data:` URI, a URL, an `@library` path,
/// or a path relative to the JSON `file`.
/// An empty `reference` is no image.
fn image_expression(
    reference: &str,
    file: &SourcePath,
    node: &SyntaxNode,
    ctx: &LookupCtx,
) -> Expression {
    let resource_ref = if reference.is_empty() {
        ImageReference::None
    } else if reference.starts_with("data:") {
        ImageReference::DataUri(reference.into())
    } else {
        let library_path = Some(reference)
            .filter(|reference| reference.starts_with('@'))
            .and_then(|reference| ctx.type_loader?.resolve_import_path(None, reference));
        let path = library_path.unwrap_or_else(|| {
            file.parent().join(reference).unwrap_or_else(|| SourcePath::new(reference))
        });
        ImageReference::Source { path, header: None }
    };
    Expression::ImageReference {
        resource_ref: Box::new(resource_ref),
        source_location: Some(node.to_source_location()),
        nine_slice: None,
    }
}

fn color_from_str(s: &str) -> Option<u32> {
    i_slint_common::color_parsing::parse_color_literal(s)
        .or_else(|| i_slint_common::color_parsing::named_colors().get(s).copied())
}

/// Parse `s` as a color and return a `Type::Color`-typed expression for it, or report a
/// diagnostic and return `Expression::Invalid` if `s` isn't a valid color.
fn color_expression(
    s: &str,
    path: &JsonPath,
    file: &SourcePath,
    node: &SyntaxNode,
    ctx: &mut LookupCtx,
) -> Expression {
    match color_from_str(s) {
        Some(argb) => Expression::Cast {
            from: Box::new(Expression::NumberLiteral(argb as f64, Unit::None)),
            to: Type::Color,
        },
        None => {
            ctx.diag.push_error(
                format!("Cannot parse '{s}' as a color, {}", path.location(file)),
                node,
            );
            Expression::Invalid
        }
    }
}
