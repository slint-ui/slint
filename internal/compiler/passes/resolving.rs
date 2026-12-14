// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

// cSpell: ignore depr descr idents shiftbehavior unaryop Unshiftable uppercased
//! This pass resolves the property binding expressions.
//!
//! Before this pass, all the expression are of type Expression::Uncompiled,
//! and there should no longer be Uncompiled expression after this pass.
//!
//! Most of the code for the resolving actually lies in the expression_tree module

use crate::builtin_functions::BuiltinFunction;
use crate::diagnostics::{BuildDiagnostics, Help, Spanned, Suggestion};
use crate::element_type::{ElementType, PropertyLookupMode};
use crate::experimental_features::ExperimentalFeature;
use crate::expression_tree::*;
use crate::expression_types::{
    GradientColorSpace, ImageReference, OperatorClass, RadialGradientShape, Unit, operator_class,
};
use crate::langtype::{self, KeyboardModifiers, Struct, StructName, Type};
use crate::lookup::{LookupCtx, LookupObject, LookupResult, LookupResultCallable};
use crate::native_class::PropertyVisibility;
use crate::object_tree::*;
use crate::parser::{
    NodeOrToken, SyntaxKind, SyntaxNode, TextRange, identifier_text, struct_field_path,
    syntax_nodes,
};
use crate::source_path::SourcePath;
use crate::symbol_counters::SymbolCounters;
use crate::typeregister::TypeRegister;
use core::num::IntErrorKind;
use smol_str::{SmolStr, ToSmolStr};
use std::collections::{BTreeMap, HashSet};
use std::rc::Rc;
use std::str::FromStr;
use std::sync::Arc;
use strum::IntoEnumIterator;
use unicode_segmentation::UnicodeSegmentation;

mod remove_noop;

#[derive(Default)]
struct StructOverrides(BTreeMap<SmolStr, StructOverride>);

enum StructOverride {
    Value(Expression),
    Nested(StructOverrides),
}

impl StructOverrides {
    fn insert(&mut self, path: &[SmolStr], value: Expression) -> Result<(), &'static str> {
        use std::collections::btree_map::Entry;
        let (field, rest) = path.split_first().unwrap();
        let entry = self.0.entry(field.clone());
        if rest.is_empty() {
            return match entry {
                Entry::Vacant(entry) => {
                    entry.insert(StructOverride::Value(value));
                    Ok(())
                }
                Entry::Occupied(entry) => Err(match entry.get() {
                    StructOverride::Value(_) => "is overridden more than once",
                    StructOverride::Nested(_) => "overlaps another override",
                }),
            };
        }
        match entry.or_insert_with(|| StructOverride::Nested(Self::default())) {
            StructOverride::Nested(fields) => fields.insert(rest, value),
            StructOverride::Value(_) => Err("overlaps another override"),
        }
    }

    fn apply(
        mut self,
        ty: Arc<Struct>,
        base_name: SmolStr,
        statements: &mut Vec<Expression>,
        symbols: &SymbolCounters,
    ) -> Expression {
        let values = ty
            .fields
            .iter()
            .map(|(field, field_ty)| {
                let override_value = self.0.remove(field);
                if let Some(StructOverride::Value(value)) = override_value {
                    return (field.clone(), value);
                }
                let access = Expression::StructFieldAccess {
                    base: Box::new(Expression::ReadLocalVariable {
                        name: base_name.clone(),
                        ty: Type::Struct(ty.clone()),
                    }),
                    name: field.clone(),
                };
                let Some(StructOverride::Nested(fields)) = override_value else {
                    return (field.clone(), access);
                };
                let Type::Struct(field_ty) = field_ty else { unreachable!() };
                let name = symbols.generate_name("struct_update_");
                statements.push(Expression::StoreLocalVariable {
                    name: name.clone(),
                    value: Box::new(access),
                });
                (field.clone(), fields.apply(field_ty.clone(), name, statements, symbols))
            })
            .collect();
        Expression::Struct { ty, values }
    }
}

/// This represents a scope for the Component, where Component is the repeated component, but
/// does not represent a component in the .slint file
#[derive(Clone)]
struct ComponentScope(Vec<ElementRc>);

fn struct_override_type(
    ty: &Type,
    path: &[SmolStr],
    node: &SyntaxNode,
    diag: &mut BuildDiagnostics,
) -> Option<Type> {
    if path.is_empty() {
        // The parser already reported the missing identifier.
        return None;
    }
    let mut field_ty = ty;
    for field in path {
        let Type::Struct(fields) = field_ty else {
            diag.push_error(
                format!("Cannot follow '{}' through a non-struct field", path.join(".")),
                node,
            );
            return None;
        };
        let Some(next_ty) = fields.fields.get(field) else {
            diag.push_error(format!("Unknown field '{field}' in struct update"), node);
            return None;
        };
        field_ty = next_ty;
    }
    Some(field_ty.clone())
}

fn lower_struct_update(
    ty: Arc<Struct>,
    base: Expression,
    fields: Vec<(Vec<SmolStr>, Type, Expression, SyntaxNode)>,
    symbols: &SymbolCounters,
    diag: &mut BuildDiagnostics,
) -> Expression {
    if fields.is_empty() {
        return base;
    }

    let name = symbols.generate_name("struct_update_");
    let mut statements =
        vec![Expression::StoreLocalVariable { name: name.clone(), value: Box::new(base) }];
    let mut overrides = StructOverrides::default();
    for (path, ty, value, node) in fields {
        let override_name = symbols.generate_name("struct_override_");
        statements.push(Expression::StoreLocalVariable {
            name: override_name.clone(),
            value: Box::new(value),
        });
        let value = Expression::ReadLocalVariable { name: override_name, ty };
        if let Err(reason) = overrides.insert(&path, value) {
            diag.push_error(format!("Field '{}' {reason}", path.join(".")), &node);
        }
    }
    let result = overrides.apply(ty, name, &mut statements, symbols);
    statements.push(result);
    Expression::CodeBlock(statements)
}

fn resolve_expression(
    elem: &ElementRc,
    expr: &mut Expression,
    property_name: Option<&str>,
    property_type: Type,
    scope: &[ElementRc],
    type_register: &TypeRegister,
    type_loader: &crate::typeloader::TypeLoader,
    diag: &mut BuildDiagnostics,
) {
    if let Expression::Uncompiled(node) = expr.ignore_debug_hooks() {
        let mut lookup_ctx = LookupCtx {
            property_name,
            property_type,
            expected_type: Type::default(),
            component_scope: scope,
            diag,
            symbol_counters: type_loader.symbol_counters.clone(),
            arguments: Vec::new(),
            type_register,
            type_loader: Some(type_loader),
            current_token: None,
            local_variables: Vec::new(),
            expected_type_probe: None,
            value_discarded: false,
        };
        lookup_ctx.expected_type = lookup_ctx.return_type().clone();

        let new_expr = match node.kind() {
            SyntaxKind::CallbackConnection => {
                let node = syntax_nodes::CallbackConnection::from(node.clone());
                if let Some(property_name) = property_name {
                    check_callback_alias_validity(&node, elem, property_name, lookup_ctx.diag);
                }
                let expr = Expression::from_callback_connection(node.clone(), &mut lookup_ctx);
                #[cfg(feature = "slint-sc")]
                check_slint_sc_handler_body(&expr, &node, &mut lookup_ctx);
                expr
            }
            SyntaxKind::Function => Expression::from_function(node.clone().into(), &mut lookup_ctx),
            SyntaxKind::Expression => {
                //FIXME again: this happen for non-binding expression (i.e: model)
                Expression::from_expression_node(node.clone().into(), &mut lookup_ctx)
                    .maybe_convert_to(
                        lookup_ctx.property_type.clone(),
                        Some(&node.clone().into()),
                        lookup_ctx.diag,
                        &lookup_ctx.symbol_counters,
                    )
            }
            SyntaxKind::BindingExpression => {
                Expression::from_binding_expression_node(node.clone(), &mut lookup_ctx)
            }
            SyntaxKind::PropertyChangedCallback => {
                let node = syntax_nodes::PropertyChangedCallback::from(node.clone());
                if let Some(code_block_node) = node.CodeBlock() {
                    Expression::from_codeblock_node(code_block_node, &mut lookup_ctx)
                } else if let Some(expr_node) = node.Expression() {
                    Expression::from_expression_node(expr_node, &mut lookup_ctx)
                } else {
                    assert!(diag.has_errors());
                    Expression::Invalid
                }
            }
            SyntaxKind::TwoWayBinding => {
                assert!(
                    diag.has_errors(),
                    "Two way binding should have been resolved already  (property: {property_name:?})"
                );
                Expression::Invalid
            }
            SyntaxKind::AtKeys => {
                Expression::from_at_keys_node(node.clone().into(), &mut lookup_ctx)
            }
            _ => {
                debug_assert!(diag.has_errors());
                Expression::Invalid
            }
        };
        match expr {
            Expression::DebugHook { expression, .. } => **expression = new_expr,
            _ => *expr = new_expr,
        }
    }
}

/// Resolve the subject and the case values to create a standard conditional element
fn resolve_match_elements(
    elem: &ElementRc,
    scope: &[ElementRc],
    type_register: &TypeRegister,
    type_loader: &crate::typeloader::TypeLoader,
    diag: &mut BuildDiagnostics,
) {
    let mut match_elements = std::mem::take(&mut elem.borrow_mut().match_elements);
    for match_element in &mut match_elements {
        if match_element.cases.is_empty()
            && matches!(match_element.wildcard, WildcardMatchCaseInfo::None)
        {
            continue;
        }
        resolve_expression(
            elem,
            &mut match_element.subject,
            None,
            Type::Invalid,
            scope,
            type_register,
            type_loader,
            diag,
        );
        let case_type = match_element.subject.ty();
        let domain = MatchSubjectDomain::of(&case_type);
        if matches!(domain, MatchSubjectDomain::Unsupported) {
            diag.push_error(
                format!(
                    "Cannot match on '{case_type}'. Match on a value with a literal syntax, such as an 'int', 'string', 'color', or enum value"
                ),
                &match_element.node.Expression(),
            );
            continue;
        }
        if CaseValue::new(&match_element.subject).is_some() {
            diag.push_warning(
                "Match subject is a literal, so the same case always applies".into(),
                &match_element.node.Expression(),
            );
        } else if is_literal_only(&match_element.subject) {
            diag.push_warning(
                "Match subject is a constant expression, so the same case always applies".into(),
                &match_element.node.Expression(),
            );
        }
        for case in &mut match_element.cases {
            resolve_expression(
                elem,
                &mut case.value,
                None,
                case_type.clone(),
                scope,
                type_register,
                type_loader,
                diag,
            );
            check_case_value(&case.value, &case.node, diag);
        }
        let values: Vec<Option<CaseValue>> =
            match_element.cases.iter().map(|case| CaseValue::new(&case.value)).collect();
        check_duplicate_cases(&match_element.cases, &values, diag);
        check_case_coverage(match_element, domain, &values, diag);

        let subject_ref = crate::layout::create_new_prop(elem, "match-subject".into(), case_type);
        let subject = std::mem::replace(
            &mut match_element.subject,
            Expression::PropertyReference(subject_ref.clone()),
        );
        let subject_location = match_element.node.Expression().to_source_location();
        elem.borrow_mut().set_binding(
            subject_ref.name().clone(),
            BindingExpression::new_with_span(subject, subject_location),
        );

        match_element.lower_to_conditional_elements();
    }
}

/// Confirms that each case is a literal value and matches the type of the subject
fn check_case_value(value: &Expression, node: &SyntaxNode, diag: &mut BuildDiagnostics) {
    let is_literal = as_number_literal(value).is_some()
        || matches!(
            value,
            Expression::StringLiteral(..)
                | Expression::BoolLiteral(..)
                | Expression::EnumerationValue(..)
        );
    let is_valid_cast = match value {
        Expression::Cast { from, to: Type::Brush } => is_color_literal(from),
        Expression::Cast { from, to: Type::Color | Type::Int32 } => {
            as_number_literal(from).is_some()
        }
        _ => false,
    };

    if let Expression::Cast { from, to: Type::Int32, .. } = value
        && let Some((number, _)) = as_number_literal(from)
        && number.fract() != 0.0
    {
        diag.push_error(
            format!("'{number}' is not an integer, so it never matches an 'int' subject"),
            node,
        );
    } else if is_literal || is_valid_cast {
        // pass
    } else if matches!(value, Expression::Cast { .. }) {
        diag.push_error("Cannot perform type conversion".into(), node);
    } else {
        diag.push_error("Cases must be literal values".into(), node);
    }
}

fn as_number_literal(value: &Expression) -> Option<(f64, Unit)> {
    match value {
        Expression::NumberLiteral(number, unit) => Some((*number, *unit)),
        Expression::UnaryOp { sub, op: '-' } => as_number_literal(sub).map(|(n, u)| (-n, u)),
        _ => None,
    }
}

fn is_color_literal(value: &Expression) -> bool {
    matches!(value, Expression::Cast { from, to: Type::Color } if as_number_literal(from).is_some())
}

fn is_literal_only(expr: &Expression) -> bool {
    match expr {
        Expression::NumberLiteral(..)
        | Expression::StringLiteral(..)
        | Expression::BoolLiteral(..)
        | Expression::EnumerationValue(..) => true,
        Expression::Cast { from, .. } => is_literal_only(from),
        Expression::UnaryOp { sub, .. } => is_literal_only(sub),
        Expression::BinaryExpression { lhs, rhs, .. } => {
            is_literal_only(lhs) && is_literal_only(rhs)
        }
        Expression::Condition { condition, true_expr, false_expr, .. } => {
            is_literal_only(condition) && is_literal_only(true_expr) && is_literal_only(false_expr)
        }
        _ => false,
    }
}

/// Reports every case whose value is already covered by an earlier case
fn check_duplicate_cases(
    cases: &[MatchCaseInfo],
    values: &[Option<CaseValue>],
    diag: &mut BuildDiagnostics,
) {
    #[allow(
        clippy::mutable_key_type,
        reason = "CaseValue's Enumeration variant has interior mutability, but Eq/Hash only use its Arc pointer and index, never the Enumeration's contents"
    )]
    let mut seen = HashSet::with_capacity(values.len());
    for (case, value) in cases.iter().zip(values) {
        let Some(value) = value else {
            continue; // not a valid literal
        };
        if !seen.insert(value) {
            diag.push_error("Duplicate case value".into(), &case.node);
        }
    }
}

fn check_case_coverage(
    match_element: &MatchElementInfo,
    domain: MatchSubjectDomain,
    values: &[Option<CaseValue>],
    diag: &mut BuildDiagnostics,
) {
    let wildcard_star = match_element
        .node
        .WildcardMatchCase()
        .and_then(|wildcard| wildcard.child_token(SyntaxKind::Star));
    let mut covered: Vec<&CaseValue> = Vec::with_capacity(values.len());
    for value in values {
        let Some(value) = value else {
            return;
        };
        covered.push(value);
    }
    let subject_node = match_element.node.Expression();
    let subject_type = match_element.subject.ty();
    let expected = match domain {
        MatchSubjectDomain::Unknown | MatchSubjectDomain::Unsupported => return,
        MatchSubjectDomain::Exhaustive(case_values) => case_values,
        MatchSubjectDomain::Unbounded => {
            if wildcard_star.is_none() {
                diag.push_error(
                    format!("Non-exhaustive match on {subject_type}: a '*' case is required"),
                    &subject_node,
                );
            }
            return;
        }
    };

    let missing = missing_case_values(&expected, covered);
    if wildcard_star.is_some() {
        if missing.is_empty() {
            diag.push_warning(
                format!(
                    "The '*' case is never hit because every '{subject_type}' value has a case. Remove it"
                ),
                &wildcard_star,
            );
        }
    } else if !missing.is_empty() {
        let missing =
            missing.iter().map(|value| format!("'{value}'")).collect::<Vec<_>>().join(", ");
        diag.push_error(
            format!("Non-exhaustive match on {subject_type}: missing {missing}"),
            &subject_node,
        );
    }
}

/// Call the visitor for each children of the element recursively, starting with the element itself
///
/// The item that is being visited will be pushed to the scope and popped once visitation is over.
fn recurse_elem_with_scope(
    elem: &ElementRc,
    mut scope: ComponentScope,
    vis: &mut impl FnMut(&ElementRc, &ComponentScope),
) -> ComponentScope {
    scope.0.push(elem.clone());
    vis(elem, &scope);
    for sub in &elem.borrow().children {
        scope = recurse_elem_with_scope(sub, scope, vis);
    }
    scope.0.pop();
    scope
}

pub fn resolve_expressions(
    doc: &Document,
    type_loader: &crate::typeloader::TypeLoader,
    diag: &mut BuildDiagnostics,
) {
    let mut dotted_bindings = Vec::new();
    for component in doc.inner_components.iter() {
        recurse_elem_with_scope(
            &component.root_element,
            ComponentScope(Vec::new()),
            &mut |elem, scope| {
                // Resolve the model expression (of a `for`) with the parent
                // scope, and before the two-way bindings below so they can
                // type-check field accesses against the model row type.
                if elem.borrow().repeated.is_some() {
                    debug_assert!(scope.0.len() > 1);
                    let parent_scope = &scope.0[..scope.0.len() - 1];
                    visit_repeater_model_expression(elem, |expr, property_name, property_type| {
                        resolve_expression(
                            elem,
                            expr,
                            property_name,
                            property_type(),
                            parent_scope,
                            &doc.local_registry,
                            type_loader,
                            diag,
                        );
                    });
                }

                resolve_match_elements(elem, &scope.0, &doc.local_registry, type_loader, diag);

                resolve_two_way_bindings_for_element(elem, &scope.0, &doc.local_registry, diag);

                visit_element_expressions_excluding_repeater_model(
                    elem,
                    |expr, property_name, property_type| {
                        resolve_expression(
                            elem,
                            expr,
                            property_name,
                            property_type(),
                            &scope.0,
                            &doc.local_registry,
                            type_loader,
                            diag,
                        );
                    },
                );

                let element = elem.borrow();
                let dotted: Vec<_> = element
                    .debug
                    .first()
                    .into_iter()
                    .flat_map(|source| source.node.DottedBinding())
                    .collect();
                if !dotted.is_empty() {
                    let mut depth = 0;
                    let mut base = element.base_type.clone();
                    while let ElementType::Component(component) = base {
                        depth += 1;
                        base = component.root_element.borrow().base_type.clone();
                    }
                    dotted_bindings.push((depth, scope.clone(), dotted));
                }
            },
        );
    }

    // An inherited base can itself have field overrides.
    dotted_bindings.sort_by_key(|(depth, _, _)| *depth);
    for (_, scope, bindings) in dotted_bindings {
        resolve_dotted_bindings(&scope.0, bindings, doc, type_loader, diag);
    }
    for component in &doc.inner_components {
        visit_all_expressions(component, |expression, _| {
            expression.visit_recursive(&mut |expression| {
                if let Expression::ImageReference {
                    resource_ref: ImageReference::Source(path),
                    ..
                } = expression
                {
                    doc.referenced_file_resources.borrow_mut().insert(path.clone());
                }
            });
        });
    }
}

fn resolve_dotted_bindings(
    scope: &[ElementRc],
    bindings: Vec<syntax_nodes::DottedBinding>,
    doc: &Document,
    type_loader: &crate::typeloader::TypeLoader,
    diag: &mut BuildDiagnostics,
) {
    let elem = scope.last().unwrap();
    let mut groups = BTreeMap::<_, (_, Vec<(Vec<SmolStr>, SyntaxNode, SyntaxNode)>)>::new();
    for node in bindings {
        if crate::reject_experimental_feature(
            diag,
            &doc.local_registry,
            ExperimentalFeature::StructUpdates,
            "struct field overrides",
            &node,
        ) {
            continue;
        }
        let path = struct_field_path(&node.QualifiedName());
        let Some((property, prefix)) = path.split_first().filter(|(_, fields)| !fields.is_empty())
        else {
            continue;
        };
        let (_, group) = groups
            .entry(property.clone())
            .or_insert_with(|| (SyntaxNode::from(node.clone()), Vec::new()));
        if let Some(binding) = node.BindingExpression() {
            group.push((prefix.to_vec(), node.into(), binding.into()));
        } else if let Some(object) = node.ObjectLiteral() {
            if let Some(update) = object.ObjectUpdate() {
                diag.push_error(
                    "Remove '..base' from a grouped override; it always starts from the inherited value".into(),
                    &update,
                );
                continue;
            }
            if object.ObjectMember().next().is_none() {
                diag.push_error("Expected a field override inside the group".into(), &object);
                continue;
            }
            for member in object.ObjectMember() {
                let path = prefix.iter().cloned().chain(struct_field_path(&member)).collect();
                let value = member.Expression().into();
                group.push((path, member.into(), value));
            }
        }
    }

    for (name, (location, group)) in groups {
        if group.is_empty() {
            continue;
        }
        #[cfg(feature = "slint-sc")]
        diag.slint_sc_error("Dotted property bindings are", &location);
        let property = elem.borrow().lookup_property(&name, PropertyLookupMode::ComponentLocal);
        let property_name = property.internal_or_resolved_name();
        if property.property_type == Type::Invalid {
            diag.push_error(format!("Unknown property '{name}'"), &location);
            continue;
        }
        let Type::Struct(ty) = &property.property_type else {
            diag.push_error(
                format!("Dotted overrides require a struct property: '{name}'"),
                &location,
            );
            continue;
        };
        if !property.is_local_to_component
            && matches!(
                property.property_visibility,
                PropertyVisibility::Private | PropertyVisibility::Output
            )
        {
            diag.push_error(
                format!("Cannot assign to '{}' property '{name}'", property.property_visibility),
                &location,
            );
            continue;
        }
        if elem.borrow().binding(&property_name).is_some_and(|binding| binding.has_binding()) {
            diag.push_error(
                format!("Cannot combine a binding for '{name}' with dotted overrides on the same element"),
                &location,
            );
            continue;
        }
        let Some(base) = inherited_struct_base(
            elem,
            &property_name,
            &property.property_type,
            &type_loader.symbol_counters,
            &location,
            diag,
        ) else {
            continue;
        };
        let mut fields = Vec::new();
        for (path, node, source) in group {
            let Some(field_ty) = struct_override_type(&property.property_type, &path, &node, diag)
            else {
                continue;
            };
            let mut value = Expression::Uncompiled(source);
            resolve_expression(
                elem,
                &mut value,
                None,
                field_ty.clone(),
                scope,
                &doc.local_registry,
                type_loader,
                diag,
            );
            fields.push((path, field_ty, value, node));
        }
        let expression =
            lower_struct_update(ty.clone(), base, fields, &type_loader.symbol_counters, diag);
        let mut binding =
            BindingExpression::new_with_span(expression, location.to_source_location());
        binding.priority = 1;
        binding.from_source = true;
        elem.borrow_mut().set_binding(property_name, binding);
    }
}

fn inherited_struct_base(
    elem: &ElementRc,
    property: &SmolStr,
    ty: &Type,
    symbols: &SymbolCounters,
    location: &dyn Spanned,
    diag: &mut BuildDiagnostics,
) -> Option<Expression> {
    let mut base = elem.borrow().base_type.clone();
    while let ElementType::Component(component) = base {
        let owner = &component.root_element;
        let inherited = owner
            .borrow()
            .binding(property)
            .filter(|binding| binding.has_binding())
            .map(|binding| !binding.two_way_bindings.is_empty());
        if let Some(two_way) = inherited {
            if two_way {
                diag.push_error(
                    format!("Cannot update '{property}' using an inherited two-way binding"),
                    location,
                );
                return None;
            }
            let name = symbols.generate_name("-struct-update-base-");
            let backing = crate::layout::create_new_prop(elem, name, ty.clone());
            elem.borrow_mut()
                .inherited_struct_bases
                .insert(property.clone(), backing.name().clone());
            return Some(Expression::PropertyReference(backing));
        }
        if owner.borrow().property_declarations.contains_key(property) {
            break;
        }
        base = owner.borrow().base_type.clone();
    }
    Some(Expression::default_value_for_type(ty))
}

/// To be used in [`Expression::from_qualified_name_node`] to specify if the lookup is performed
/// for two ways binding (which happens before the models and other expressions are resolved),
/// or after that.
#[derive(Default)]
enum LookupPhase {
    #[default]
    UnspecifiedPhase,
    ResolvingTwoWayBindings,
}

/// LSP probe: record the expected type for `node`, if it contains the probed offset.
/// Its range covers any blank space before it, so a cursor there
/// (like the empty rhs of `x ==  `) still resolves to this node.
/// The innermost node containing the offset wins (depth-first descent).
fn record_expected_type_probe(node: &SyntaxNode, ctx: &mut LookupCtx) {
    if ctx.expected_type_probe.is_none() {
        return;
    }
    let range = node.text_range();
    let mut start = range.start();
    let mut prev = node.node.prev_sibling_or_token();
    while let Some(rowan::NodeOrToken::Token(t)) = &prev {
        if !matches!(t.kind(), SyntaxKind::Whitespace | SyntaxKind::Comment) {
            break;
        }
        start = t.text_range().start();
        prev = t.prev_sibling_or_token();
    }
    let ty = ctx.expected_type.clone();
    ctx.record_expected_type_probe(TextRange::new(start, range.end()), &ty);
}

impl Expression {
    pub fn from_binding_expression_node(node: SyntaxNode, ctx: &mut LookupCtx) -> Self {
        debug_assert_eq!(node.kind(), SyntaxKind::BindingExpression);
        let e = node
            .children()
            .find_map(|n| match n.kind() {
                SyntaxKind::Expression => Some(Self::from_expression_node(n.into(), ctx)),
                SyntaxKind::CodeBlock => Some(Self::from_codeblock_node(n.into(), ctx)),
                _ => None,
            })
            .unwrap_or(Self::Invalid);
        if ctx.property_type == Type::LogicalLength && e.ty() == Type::Percent {
            // See if a conversion from percentage to length is allowed
            const RELATIVE_TO_PARENT_PROPERTIES: &[&str] =
                &["width", "height", "preferred-width", "preferred-height"];
            let property_name = ctx.property_name.unwrap_or_default();
            if RELATIVE_TO_PARENT_PROPERTIES.contains(&property_name) {
                return e;
            } else {
                ctx.diag.push_error(
                    format!(
                        "Automatic conversion from percentage to length is only possible for the following properties: {}",
                        RELATIVE_TO_PARENT_PROPERTIES.join(", ")
                    ),
                    &node
                );
                return Expression::Invalid;
            }
        };
        if !matches!(ctx.property_type, Type::Callback { .. } | Type::Function { .. }) {
            e.maybe_convert_to(
                ctx.property_type.clone(),
                Some(&node.into()),
                ctx.diag,
                &ctx.symbol_counters,
            )
        } else {
            // Binding to a callback or function shouldn't happen
            assert!(ctx.diag.has_errors());
            e
        }
    }

    fn from_codeblock_node(node: syntax_nodes::CodeBlock, ctx: &mut LookupCtx) -> Expression {
        debug_assert_eq!(node.kind(), SyntaxKind::CodeBlock);

        let value_discarded = std::mem::take(&mut ctx.value_discarded);

        // new scope for locals
        ctx.local_variables.push(Vec::new());

        let mut statement_nodes = node
            .children()
            .filter(|n| {
                matches!(
                    n.kind(),
                    SyntaxKind::Expression | SyntaxKind::ReturnStatement | SyntaxKind::LetStatement
                )
            })
            .peekable();
        let mut statements_or_exprs = Vec::new();
        while let Some(n) = statement_nodes.next() {
            let expr = match n.kind() {
                SyntaxKind::Expression => {
                    ctx.value_discarded = value_discarded || statement_nodes.peek().is_some();
                    Self::from_expression_node(n.clone().into(), ctx)
                }
                SyntaxKind::ReturnStatement => Self::from_return_statement(n.clone().into(), ctx),
                _ => Self::from_let_statement(n.clone().into(), ctx),
            };
            statements_or_exprs.push((n, expr));
        }

        remove_noop::remove_from_codeblock(&mut statements_or_exprs, value_discarded, ctx.diag);

        let mut statements_or_exprs = statements_or_exprs
            .into_iter()
            .map(|(_node, statement_or_expr)| statement_or_expr)
            .collect::<Vec<_>>();

        let exit_points_and_return_types = statements_or_exprs
            .iter()
            .enumerate()
            .filter_map(|(index, statement_or_expr)| {
                if index == statements_or_exprs.len()
                    || matches!(statement_or_expr, Expression::ReturnStatement(..))
                {
                    Some((index, statement_or_expr.ty()))
                } else {
                    None
                }
            })
            .collect::<Vec<_>>();

        let common_return_type = Self::common_target_type_for_type_list(
            exit_points_and_return_types.iter().map(|(_, ty)| ty.clone()),
        );

        exit_points_and_return_types.into_iter().for_each(|(index, _)| {
            let mut expr = std::mem::replace(&mut statements_or_exprs[index], Expression::Invalid);
            expr = expr.maybe_convert_to(
                common_return_type.clone(),
                Some(&node.clone().into()),
                ctx.diag,
                &ctx.symbol_counters,
            );
            statements_or_exprs[index] = expr;
        });

        // pop local scope
        ctx.local_variables.pop();

        Expression::CodeBlock(statements_or_exprs)
    }

    fn from_let_statement(node: syntax_nodes::LetStatement, ctx: &mut LookupCtx) -> Expression {
        let name = identifier_text(&node.DeclaredIdentifier()).unwrap_or_default();

        let global_lookup = crate::lookup::global_lookup();
        if let Some(LookupResult::Expression {
            expression:
                Expression::ReadLocalVariable { .. } | Expression::FunctionParameterReference { .. },
            ..
        }) = global_lookup.lookup(ctx, &name)
        {
            ctx.diag
                .push_error("Redeclaration of local variables is not allowed".to_string(), &node);
            return Expression::Invalid;
        }

        // prefix with "local_" to avoid conflicts
        let name: SmolStr = format!("local_{name}",).into();

        let declared_ty = node.Type().map(|ty| type_from_node(ty, ctx.diag, ctx.type_register));
        let value = match &declared_ty {
            Some(t) => ctx.with_expected_type(t.clone(), |ctx| {
                Self::from_expression_node(node.Expression(), ctx)
            }),
            None => {
                ctx.without_expected_type(|ctx| Self::from_expression_node(node.Expression(), ctx))
            }
        };
        let ty = declared_ty.unwrap_or_else(|| value.ty());

        // we can get the last scope exists, because each codeblock creates a new scope and we are inside a codeblock here by necessity
        ctx.local_variables.last_mut().unwrap().push((name.clone(), ty.clone()));

        let value = Box::new(value.maybe_convert_to(
            ty.clone(),
            Some(&node.into()),
            ctx.diag,
            &ctx.symbol_counters,
        ));

        Expression::StoreLocalVariable { name, value }
    }

    fn from_return_statement(
        node: syntax_nodes::ReturnStatement,
        ctx: &mut LookupCtx,
    ) -> Expression {
        let return_type = ctx.return_type().clone();
        let e = node.Expression();
        if e.is_none() && !matches!(return_type, Type::Void | Type::Invalid) {
            ctx.diag.push_error(format!("Must return a value of type '{return_type}'"), &node);
        }
        Expression::ReturnStatement(e.map(|n| {
            let e = ctx
                .with_expected_type(return_type.clone(), |ctx| Self::from_expression_node(n, ctx));
            Box::new(e.maybe_convert_to(
                return_type,
                Some(&node.into()),
                ctx.diag,
                &ctx.symbol_counters,
            ))
        }))
    }

    fn from_callback_connection(
        node: syntax_nodes::CallbackConnection,
        ctx: &mut LookupCtx,
    ) -> Expression {
        ctx.arguments =
            node.DeclaredIdentifier().map(|x| identifier_text(&x).unwrap_or_default()).collect();
        if let Some(code_block_node) = node.CodeBlock() {
            Self::from_codeblock_node(code_block_node.clone(), ctx).maybe_convert_to(
                ctx.return_type().clone(),
                Some(&code_block_node.into()),
                ctx.diag,
                &ctx.symbol_counters,
            )
        } else if let Some(expr_node) = node.Expression() {
            Self::from_expression_node(expr_node.clone(), ctx).maybe_convert_to(
                ctx.return_type().clone(),
                Some(&expr_node.into()),
                ctx.diag,
                &ctx.symbol_counters,
            )
        } else {
            Expression::Invalid
        }
    }

    fn from_function(node: syntax_nodes::Function, ctx: &mut LookupCtx) -> Expression {
        ctx.arguments = node
            .ArgumentDeclaration()
            .map(|x| identifier_text(&x.DeclaredIdentifier()).unwrap_or_default())
            .collect();
        let Some(code_block) = node.CodeBlock() else {
            debug_assert!(ctx.diag.has_errors());
            return Expression::Invalid;
        };
        Self::from_codeblock_node(code_block.clone(), ctx).maybe_convert_to(
            ctx.return_type().clone(),
            Some(&code_block.into()),
            ctx.diag,
            &ctx.symbol_counters,
        )
    }

    /// Resolve `node` as a value of type `ty`, converting it to that type.
    fn from_expression_node_as(
        node: syntax_nodes::Expression,
        ty: Type,
        ctx: &mut LookupCtx,
    ) -> Self {
        ctx.with_expected_type(ty.clone(), |ctx| Self::from_expression_node(node.clone(), ctx))
            .maybe_convert_to(ty, Some(&node.into()), ctx.diag, &ctx.symbol_counters)
    }

    pub fn from_expression_node(node: syntax_nodes::Expression, ctx: &mut LookupCtx) -> Self {
        record_expected_type_probe(&node, ctx);

        let value_discarded = std::mem::take(&mut ctx.value_discarded);

        // This function recurses for nested expressions. Dispatch with early returns
        // instead of a `find_map` closure: in unoptimized builds, every arm of a match
        // producing a value gets its own stack slot for the resulting `Expression`,
        // adding up to a frame so large that deeply nested expressions overflow the
        // stack. A `return` writes directly into the return slot instead.
        for child in node.children_with_tokens() {
            match child {
                NodeOrToken::Node(node) => match node.kind() {
                    SyntaxKind::Expression => {
                        ctx.value_discarded = value_discarded;
                        return Self::from_expression_node(node.into(), ctx);
                    }
                    SyntaxKind::AtImageUrl => {
                        return Self::from_at_image_url_node(node.into(), ctx);
                    }
                    SyntaxKind::AtGradient => {
                        #[cfg(feature = "slint-sc")]
                        ctx.diag.slint_sc_error("@gradient expressions are", &node);
                        return Self::from_at_gradient(node.into(), ctx);
                    }
                    SyntaxKind::AtTr => {
                        #[cfg(feature = "slint-sc")]
                        ctx.diag.slint_sc_error("@tr() expressions are", &node);
                        return Self::from_at_tr(node.into(), ctx);
                    }
                    SyntaxKind::AtMarkdown => {
                        #[cfg(feature = "slint-sc")]
                        ctx.diag.slint_sc_error("@markdown() expressions are", &node);
                        return Self::from_at_markdown(node.into(), ctx);
                    }
                    SyntaxKind::AtKeys => {
                        #[cfg(feature = "slint-sc")]
                        ctx.diag.slint_sc_error("@keys() expressions are", &node);
                        return Self::from_at_keys_node(node.into(), ctx);
                    }
                    SyntaxKind::QualifiedName => {
                        return Self::from_qualified_name_node(node.into(), ctx);
                    }
                    SyntaxKind::FunctionCallExpression => {
                        let expr = Self::from_function_call_node(node.clone().into(), ctx);
                        // Invoking a callback from a handler is the one call the
                        // Slint SC subset has.
                        #[cfg(feature = "slint-sc")]
                        if !matches!(
                            (&expr, &ctx.property_type),
                            (Expression::Invalid, _)
                                | (
                                    Expression::FunctionCall {
                                        function: Callable::Callback(..),
                                        ..
                                    },
                                    Type::Callback(..)
                                )
                        ) {
                            ctx.diag.slint_sc_error("Function calls are", &node);
                        }
                        return expr;
                    }
                    SyntaxKind::MemberAccess => {
                        return Self::from_member_access_node(node.into(), ctx);
                    }
                    SyntaxKind::IndexExpression => {
                        #[cfg(feature = "slint-sc")]
                        ctx.diag.slint_sc_error("Index expressions are", &node);
                        return Self::from_index_expression_node(node.into(), ctx);
                    }
                    SyntaxKind::SelfAssignment => {
                        #[cfg(feature = "slint-sc")]
                        ctx.diag.slint_sc_error("Self-assignment expressions are", &node);
                        return Self::from_self_assignment_node(node.into(), ctx);
                    }
                    SyntaxKind::BinaryExpression => {
                        return Self::from_binary_expression_node(node.into(), ctx);
                    }
                    SyntaxKind::UnaryOpExpression => {
                        // Every unary operator (`+`, `-`, `!`) is in the Slint SC
                        // subset, so there is nothing to reject here.
                        return Self::from_unaryop_expression_node(node.into(), ctx);
                    }
                    SyntaxKind::ConditionalExpression => {
                        // A conditional is in the Slint SC subset; its condition,
                        // branches, and result type are each restricted on their own.
                        ctx.value_discarded = value_discarded;
                        return Self::from_conditional_expression_node(node.into(), ctx);
                    }
                    SyntaxKind::ObjectLiteral => {
                        return Self::from_object_literal_node(node.into(), ctx);
                    }
                    SyntaxKind::Array => {
                        #[cfg(feature = "slint-sc")]
                        ctx.diag.slint_sc_error("Array expressions are", &node);
                        return Self::from_array_node(node.into(), ctx);
                    }
                    SyntaxKind::CodeBlock => {
                        #[cfg(feature = "slint-sc")]
                        ctx.diag.slint_sc_error("Code blocks are", &node);
                        ctx.value_discarded = value_discarded;
                        return Self::from_codeblock_node(node.into(), ctx);
                    }
                    SyntaxKind::StringTemplate => {
                        #[cfg(feature = "slint-sc")]
                        ctx.diag.slint_sc_error("String interpolation expressions are", &node);
                        return Self::from_string_template_node(node.into(), ctx);
                    }
                    SyntaxKind::Closure => {
                        return Self::from_closure_node(node.into(), ctx, None);
                    }
                    _ => {}
                },
                NodeOrToken::Token(token) => match token.kind() {
                    SyntaxKind::StringLiteral => {
                        #[cfg(feature = "slint-sc")]
                        ctx.diag.slint_sc_error("String literals are", &token);
                        return crate::literals::unescape_string_reporting(
                            Some(&token),
                            ctx.diag,
                            &token,
                        )
                        .map(Self::StringLiteral)
                        .unwrap_or(Self::Invalid);
                    }
                    SyntaxKind::NumberLiteral => {
                        return match crate::literals::parse_number_literal(token.text().into()) {
                            Ok((value, unit)) => {
                                #[cfg(feature = "slint-sc")]
                                {
                                    use crate::expression_types::WrittenUnit;
                                    match unit {
                                        WrittenUnit::Px if value.fract() != 0. => ctx
                                            .diag
                                            .slint_sc_error("Non-integral lengths are", &token),
                                        WrittenUnit::Px => {}
                                        // A unit-less integer is an `int` literal; a
                                        // fractional one would be a `float`.
                                        WrittenUnit::None if value.fract() != 0. => ctx
                                            .diag
                                            .slint_sc_error("Non-integral numbers are", &token),
                                        WrittenUnit::None => {}
                                        _ => ctx.diag.slint_sc_error(
                                            &format!("Number literals with the unit '{unit}' are"),
                                            &token,
                                        ),
                                    }
                                }
                                let (value, unit) = unit.normalize(value);
                                Expression::NumberLiteral(value, unit)
                            }
                            Err(e) => {
                                ctx.diag.push_error(e.to_string(), &node);
                                Self::Invalid
                            }
                        };
                    }
                    SyntaxKind::ColorLiteral => {
                        return i_slint_common::color_parsing::parse_color_literal(token.text())
                            .map(|i| Expression::Cast {
                                from: Box::new(Expression::NumberLiteral(i as _, Unit::None)),
                                to: Type::Color,
                            })
                            .unwrap_or_else(|| {
                                ctx.diag.push_error("Invalid color literal".into(), &node);
                                Self::Invalid
                            });
                    }

                    _ => {}
                },
            }
        }
        Self::Invalid
    }

    fn from_at_image_url_node(node: syntax_nodes::AtImageUrl, ctx: &mut LookupCtx) -> Self {
        let Some(s) = crate::literals::unescape_string_reporting(
            node.child_token(SyntaxKind::StringLiteral).as_ref(),
            ctx.diag,
            &node,
        ) else {
            return Self::Invalid;
        };

        if s.is_empty() {
            return Expression::ImageReference {
                resource_ref: ImageReference::None,
                source_location: Some(node.to_source_location()),
                nine_slice: None,
            };
        }

        let resource_ref = if s.starts_with("data:") {
            ImageReference::DataUri(s)
        } else {
            let is_absolute = crate::source_path::is_absolute(&s);
            if let Some(error) = ctx
                .type_loader
                .and_then(|loader| loader.library_import_error(Some(node.source_file.path()), &s))
            {
                ctx.diag.push_error(error, &node);
                return Self::Invalid;
            }
            let resolved = ctx
                .type_loader
                .filter(|_| !is_absolute)
                .and_then(|loader| loader.resolve_import_path(Some(&(*node).clone().into()), &s));
            let path = match resolved {
                Some(path) => path,
                None => {
                    node.source_file.path().parent().join(&s).unwrap_or_else(|| SourcePath::new(&s))
                }
            };
            ImageReference::Source(path)
        };

        // Slint SC decodes the image at compile time, so only a file on disk
        // can be referenced.
        #[cfg(feature = "slint-sc")]
        match &resource_ref {
            ImageReference::DataUri(_) => {
                ctx.diag.slint_sc_error("Data URIs in @image-url() are", &node)
            }
            ImageReference::Source(path) if path.as_native_path().is_none() => {
                ctx.diag.slint_sc_error("URLs in @image-url() are", &node)
            }
            _ => {}
        }

        let nine_slice = node
            .children_with_tokens()
            .filter_map(|n| n.into_token())
            .filter(|t| t.kind() == SyntaxKind::NumberLiteral)
            .map(|arg| {
                arg.text().parse().unwrap_or_else(|err: std::num::ParseIntError| {
                    match err.kind() {
                        IntErrorKind::PosOverflow | IntErrorKind::NegOverflow => {
                            ctx.diag.push_error("Number too big".into(), &arg)
                        }
                        IntErrorKind::InvalidDigit => ctx.diag.push_error(
                            "Border widths of a nine-slice can't have units".into(),
                            &arg,
                        ),
                        _ => ctx.diag.push_error("Cannot parse number literal".into(), &arg),
                    };
                    0u16
                })
            })
            .collect::<Vec<u16>>();

        let nine_slice = match nine_slice.as_slice() {
            [x] => Some([*x, *x, *x, *x]),
            [x, y] => Some([*x, *y, *x, *y]),
            [x, y, z, w] => Some([*x, *y, *z, *w]),
            [] => None,
            _ => {
                assert!(ctx.diag.has_errors());
                None
            }
        };

        #[cfg(feature = "slint-sc")]
        if nine_slice.is_some() {
            ctx.diag.slint_sc_error("Nine-slice borders in @image-url() are", &node);
        }

        Expression::ImageReference {
            resource_ref,
            source_location: Some(node.to_source_location()),
            nine_slice,
        }
    }

    pub fn from_at_gradient(node: syntax_nodes::AtGradient, ctx: &mut LookupCtx) -> Self {
        enum GradKind {
            Linear {
                angle: Box<Expression>,
            },
            Radial {
                center: Option<(Box<Expression>, Box<Expression>)>,
                shape: RadialGradientShape<Expression>,
            },
            Conic {
                from_angle: Box<Expression>,
                center: Option<(Box<Expression>, Box<Expression>)>,
            },
        }

        let all_subs: Vec<_> = node
            .children_with_tokens()
            .filter(|n| matches!(n.kind(), SyntaxKind::Comma | SyntaxKind::Expression))
            .collect();

        let grad_token = node.child_token(SyntaxKind::Identifier).unwrap();
        let grad_text = grad_token.text();

        let header_len =
            all_subs.iter().position(|n| n.kind() == SyntaxKind::Comma).unwrap_or(all_subs.len());
        let mut color_space = GradientColorSpace::Srgb;
        let mut had_color_space_clause = false;
        for clause in node.ColorInterpolation() {
            if had_color_space_clause {
                ctx.diag.push_error("Only one 'in <color-space>' is allowed".into(), &clause);
                return Expression::Invalid;
            }
            had_color_space_clause = true;
            if header_len < all_subs.len()
                && clause.text_range().start() > all_subs[header_len].text_range().start()
            {
                ctx.diag.push_error(
                    "'in <color-space>' must be in the gradient header, before the first comma"
                        .into(),
                    &clause,
                );
                return Expression::Invalid;
            }
            // CSS joins the header and the color space with `||`, so it goes first or last.
            let header_before = all_subs
                .iter()
                .take(header_len)
                .filter(|n| n.text_range().end() <= clause.text_range().start())
                .count();
            if header_before != 0 && header_before != header_len {
                ctx.diag.push_error(
                    "'in <color-space>' must be at the start or the end of the gradient header, which ends at the first comma"
                        .into(),
                    &clause,
                );
                return Expression::Invalid;
            }
            let Some(space_token) =
                clause.children_with_tokens().filter(|t| t.kind() == SyntaxKind::Identifier).nth(1)
            else {
                ctx.diag.push_error("Expected a color space after 'in'".into(), &clause);
                return Expression::Invalid;
            };
            let space_text = space_token.as_token().unwrap().text();
            color_space = match GradientColorSpace::from_str(space_text) {
                Ok(space) => space,
                Err(()) => {
                    let expected = GradientColorSpace::iter()
                        .map(|space| format!("'{space}'"))
                        .collect::<Vec<_>>();
                    ctx.diag.push_error(
                        format!(
                            "'{space_text}' is not a valid color space, expected one of {}",
                            expected.join(", ")
                        ),
                        &space_token,
                    );
                    return Expression::Invalid;
                }
            };
        }

        // Helper: parse two consecutive length expressions at positions idx and idx+1
        let parse_at_center = |idx: usize,
                               ctx: &mut LookupCtx|
         -> Option<(Box<Expression>, Box<Expression>)> {
            let cx_node = all_subs.get(idx)?;
            let cy_node = all_subs.get(idx + 1)?;
            if cx_node.kind() != SyntaxKind::Expression || cy_node.kind() != SyntaxKind::Expression
            {
                return None;
            }
            let cx_syn = syntax_nodes::Expression::from(cx_node.as_node().unwrap().clone());
            let cy_syn = syntax_nodes::Expression::from(cy_node.as_node().unwrap().clone());
            let cx =
                Box::new(Expression::from_expression_node_as(cx_syn, Type::LogicalLength, ctx));
            let cy =
                Box::new(Expression::from_expression_node_as(cy_syn, Type::LogicalLength, ctx));
            Some((cx, cy))
        };

        let (grad_kind, stops_start_idx) = if grad_text.starts_with("linear") {
            if had_color_space_clause
                && all_subs.first().is_some_and(|s| s.kind() == SyntaxKind::Comma)
            {
                // CSS allows omitting the angle when `in <space>` is given; it then
                // defaults to "to bottom" (180deg), same as when the whole header is omitted.
                (
                    GradKind::Linear {
                        angle: Box::new(Expression::NumberLiteral(180., Unit::Deg)),
                    },
                    1,
                )
            } else {
                let angle_expr = match all_subs.first() {
                    Some(e) if e.kind() == SyntaxKind::Expression => {
                        syntax_nodes::Expression::from(e.as_node().unwrap().clone())
                    }
                    _ => {
                        ctx.diag.push_error("Expected angle expression".into(), &node);
                        return Expression::Invalid;
                    }
                };
                if all_subs.get(1).is_none_or(|s| s.kind() != SyntaxKind::Comma) {
                    ctx.diag.push_error(
                        "Angle expression must be an angle followed by a comma".into(),
                        &node,
                    );
                    return Expression::Invalid;
                }
                let angle =
                    Box::new(Expression::from_expression_node_as(angle_expr, Type::Angle, ctx));
                (GradKind::Linear { angle }, 2)
            }
        } else if grad_text.starts_with("radial") {
            let is_ellipse = match all_subs.first() {
                Some(NodeOrToken::Node(node)) if node.text().to_string().trim() == "ellipse" => {
                    true
                }
                Some(NodeOrToken::Node(node)) if node.text().to_string().trim() == "circle" => {
                    false
                }
                _ => {
                    ctx.diag.push_error("Expected 'circle' or 'ellipse'".into(), &node);
                    return Expression::Invalid;
                }
            };
            // CSS syntax: `circle [<radius>] [at <x> <y>]` or `ellipse [<rx> <ry>] [at <x> <y>]`
            // — radius before center, no keyword.
            let mut idx = 1;

            let is_radius_node = |idx: usize| {
                all_subs.get(idx).is_some_and(|n| {
                    n.kind() == SyntaxKind::Expression
                        && !matches!(n, NodeOrToken::Node(node) if node.text().to_string().trim() == "at")
                })
            };
            let percent_error = if is_ellipse {
                "'ellipse' radii must be lengths such as '50px', not percentages"
            } else {
                "'circle' radius must be a length such as '50px', not a percentage"
            };
            // With `lenient`, a value that isn't a length, like `#00f`, isn't consumed.
            // `Err` is a value that didn't resolve, which the lookup already reported.
            let parse_radius = |idx: usize, ctx: &mut LookupCtx, lenient: bool| {
                if !is_radius_node(idx) {
                    return None;
                }
                let n_syn =
                    syntax_nodes::Expression::from(all_subs[idx].as_node().unwrap().clone());
                let expr = ctx.with_expected_type(Type::LogicalLength, |ctx| {
                    Expression::from_expression_node(n_syn.clone(), ctx)
                });
                let expr = match expr.ty() {
                    Type::Invalid => return Some(Err(())),
                    Type::Percent => {
                        ctx.diag.push_error(percent_error.into(), &n_syn);
                        Expression::Invalid
                    }
                    ty if lenient
                        && !matches!(ty, Type::LogicalLength | Type::Float32 | Type::Int32) =>
                    {
                        return None;
                    }
                    _ => expr.maybe_convert_to(
                        Type::LogicalLength,
                        Some(&n_syn.into()),
                        ctx.diag,
                        &ctx.symbol_counters,
                    ),
                };
                Some(Ok(Box::new(expr)))
            };

            let radius = match parse_radius(idx, ctx, true) {
                Some(Err(())) => return Expression::Invalid,
                Some(Ok(radius)) => {
                    idx += 1;
                    Some(radius)
                }
                None => None,
            };
            let shape = if is_ellipse {
                match radius {
                    Some(rx) => {
                        let ry = match parse_radius(idx, ctx, false) {
                            Some(Ok(ry)) => ry,
                            Some(Err(())) => return Expression::Invalid,
                            None => {
                                ctx.diag.push_error(
                                    "'ellipse' needs a horizontal and a vertical radius, use 'circle' for a single radius".into(),
                                    &all_subs[idx - 1],
                                );
                                return Expression::Invalid;
                            }
                        };
                        idx += 1;
                        RadialGradientShape::Ellipse(Some((rx, ry)))
                    }
                    None => RadialGradientShape::Ellipse(None),
                }
            } else {
                if radius.is_some() && is_radius_node(idx) {
                    ctx.diag.push_error(
                        "'circle' takes a single radius, use 'ellipse' for a horizontal and a vertical radius".into(),
                        &all_subs[idx],
                    );
                    return Expression::Invalid;
                }
                RadialGradientShape::Circle(radius)
            };

            // Parse optional "at <x> <y>".
            let center = if all_subs.get(idx).is_some_and(
                |n| matches!(n, NodeOrToken::Node(node) if node.text().to_string().trim() == "at"),
            ) {
                let center = parse_at_center(idx + 1, ctx);
                if center.is_none() {
                    ctx.diag.push_error(
                        "Expected two length values after 'at'".into(),
                        all_subs.get(idx).unwrap(),
                    );
                    return Expression::Invalid;
                }
                idx += 3; // consumed "at x y"
                center
            } else {
                None
            };

            let stops_start = if all_subs.get(idx).is_none() {
                idx
            } else if all_subs.get(idx).is_some_and(|s| s.kind() == SyntaxKind::Comma) {
                idx + 1
            } else {
                if idx == 1 {
                    let shape_text = if is_ellipse { "ellipse" } else { "circle" };
                    let radius_text = if is_ellipse { "two radii" } else { "a radius" };
                    let message = format!(
                        "'{shape_text}' must be followed by a comma, {radius_text}, or 'at'"
                    );
                    if let Some(error_node) = all_subs.get(idx) {
                        ctx.diag.push_error(message, error_node);
                    } else {
                        ctx.diag.push_error(message, &node);
                    }
                } else {
                    ctx.diag
                        .push_error("gradient header must be followed by a comma".into(), &node);
                }
                return Expression::Invalid;
            };
            (GradKind::Radial { center, shape }, stops_start)
        } else if grad_text.starts_with("conic") {
            // Parse optional "from <angle>" and/or "at <x> <y>" before the comma
            let mut idx = 0usize;
            let from_angle = if all_subs.first().is_some_and(|n| {
                matches!(n, NodeOrToken::Node(node) if node.text().to_string().trim() == "from")
            }) {
                // Parse "from <angle>" syntax
                let angle_expr = match all_subs.get(1) {
                    Some(e) if e.kind() == SyntaxKind::Expression => {
                        syntax_nodes::Expression::from(e.as_node().unwrap().clone())
                    }
                    _ => {
                        ctx.diag.push_error("Expected angle expression after 'from'".into(), &node);
                        return Expression::Invalid;
                    }
                };
                let angle =
                    Box::new(Expression::from_expression_node_as(angle_expr, Type::Angle, ctx));
                idx = 2; // consumed "from" and angle
                angle
            } else {
                // Default to 0deg when "from" is omitted
                Box::new(Expression::NumberLiteral(0., Unit::Deg))
            };

            // Parse optional "at <x> <y>" after the optional "from <angle>"
            let center = if all_subs.get(idx).is_some_and(
                |n| matches!(n, NodeOrToken::Node(node) if node.text().to_string().trim() == "at"),
            ) {
                let center = parse_at_center(idx + 1, ctx);
                if center.is_none() {
                    ctx.diag.push_error(
                        "Expected two length values after 'at'".into(),
                        all_subs.get(idx).unwrap(),
                    );
                    return Expression::Invalid;
                }
                idx += 3; // consumed "at", x, y
                center
            } else {
                None
            };

            // Expect a comma after the header (if any header elements were present)
            let header_present = had_color_space_clause || idx > 0;
            if header_present && all_subs.get(idx).is_none_or(|s| s.kind() != SyntaxKind::Comma) {
                ctx.diag.push_error("gradient header must be followed by a comma".into(), &node);
                return Expression::Invalid;
            }
            let stops_start = if header_present { idx + 1 } else { 0 };
            (GradKind::Conic { from_angle, center }, stops_start)
        } else {
            // Parser should have ensured we have one of the linear, radial or conic gradient
            panic!("Not a gradient {grad_text:?}");
        };

        let mut stops = Vec::new();
        enum Stop {
            Empty,
            Color(Expression),
            Finished,
        }
        let stop_type = match &grad_kind {
            GradKind::Conic { .. } => Type::Angle,
            _ => Type::Float32,
        };
        let mut current_stop = Stop::Empty;
        for n in all_subs.iter().skip(stops_start_idx) {
            if n.kind() == SyntaxKind::Comma {
                match std::mem::replace(&mut current_stop, Stop::Empty) {
                    Stop::Empty => {
                        ctx.diag.push_error("Expected expression".into(), n);
                        break;
                    }
                    Stop::Finished => {}
                    Stop::Color(col) => stops.push((
                        col,
                        if stops.is_empty() {
                            Expression::NumberLiteral(0., Unit::None)
                        } else {
                            Expression::Invalid
                        },
                    )),
                }
            } else {
                let expected_type = match current_stop {
                    Stop::Color(_) => stop_type.clone(),
                    _ => Type::Color,
                };
                let e = ctx.with_expected_type(expected_type, |ctx| {
                    Expression::from_expression_node(n.as_node().unwrap().clone().into(), ctx)
                });
                match std::mem::replace(&mut current_stop, Stop::Finished) {
                    Stop::Empty => {
                        current_stop = Stop::Color(e.maybe_convert_to(
                            Type::Color,
                            Some(n),
                            ctx.diag,
                            &ctx.symbol_counters,
                        ))
                    }
                    Stop::Finished => {
                        ctx.diag.push_error("Expected comma".into(), n);
                        break;
                    }
                    Stop::Color(col) => stops.push((
                        col,
                        e.maybe_convert_to(
                            stop_type.clone(),
                            Some(n),
                            ctx.diag,
                            &ctx.symbol_counters,
                        ),
                    )),
                }
            }
        }
        match current_stop {
            Stop::Color(col) => stops.push((col, Expression::NumberLiteral(1., Unit::None))),
            Stop::Empty => {
                if let Some((_, e @ Expression::Invalid)) = stops.last_mut() {
                    *e = Expression::NumberLiteral(1., Unit::None)
                }
            }
            Stop::Finished => (),
        };

        // Fix the stop so each has a position.
        let mut start = 0;
        while start < stops.len() {
            start += match stops[start..].iter().position(|s| matches!(s.1, Expression::Invalid)) {
                Some(p) => p,
                None => break,
            };
            let (before, rest) = stops.split_at_mut(start);
            let pos =
                rest.iter().position(|s| !matches!(s.1, Expression::Invalid)).unwrap_or(rest.len());
            if pos > 0 && pos < rest.len() {
                let (middle, after) = rest.split_at_mut(pos);
                let begin = before
                    .last()
                    .map(|s| &s.1)
                    .unwrap_or(&Expression::NumberLiteral(1., Unit::None));
                let end = &after.first().expect("The last should never be invalid").1;
                for (i, (_, e)) in middle.iter_mut().enumerate() {
                    debug_assert!(matches!(e, Expression::Invalid));
                    // e = begin + (i+1) * (end - begin) / (pos+1)
                    *e = Expression::BinaryExpression {
                        lhs: Box::new(begin.clone()),
                        rhs: Box::new(Expression::BinaryExpression {
                            source_location: None,
                            lhs: Box::new(Expression::BinaryExpression {
                                source_location: None,
                                lhs: Box::new(Expression::NumberLiteral(i as f64 + 1., Unit::None)),
                                rhs: Box::new(Expression::BinaryExpression {
                                    source_location: None,
                                    lhs: Box::new(end.clone()),
                                    rhs: Box::new(begin.clone()),
                                    op: '-',
                                }),
                                op: '*',
                            }),
                            rhs: Box::new(Expression::NumberLiteral(pos as f64 + 1., Unit::None)),
                            op: '/',
                        }),
                        op: '+',
                        source_location: None,
                    };
                }
            }
            start += pos + 1;
        }

        match grad_kind {
            GradKind::Linear { angle } => Expression::LinearGradient { angle, color_space, stops },
            GradKind::Radial { center, shape } => {
                Expression::RadialGradient { center, shape, color_space, stops }
            }
            GradKind::Conic { from_angle, center } => {
                let node = NodeOrToken::from(node);
                // Normalize stop angles to 0-1 range by dividing by 360deg
                let normalized_stops = stops
                    .into_iter()
                    .map(|(color, angle_expr)| {
                        let angle_typed = angle_expr.maybe_convert_to(
                            Type::Angle,
                            Some(&node),
                            ctx.diag,
                            &ctx.symbol_counters,
                        );
                        let normalized_pos = Expression::BinaryExpression {
                            lhs: Box::new(angle_typed),
                            rhs: Box::new(Expression::NumberLiteral(360., Unit::Deg)),
                            op: '/',
                            source_location: None,
                        };
                        (color, normalized_pos)
                    })
                    .collect();

                // Convert from_angle to degrees (don't normalize to 0-1)
                let from_angle_degrees = from_angle.maybe_convert_to(
                    Type::Angle,
                    Some(&node),
                    ctx.diag,
                    &ctx.symbol_counters,
                );

                Expression::ConicGradient {
                    from_angle: Box::new(from_angle_degrees),
                    center,
                    color_space,
                    stops: normalized_stops,
                }
            }
        }
    }

    fn from_at_markdown(node: syntax_nodes::AtMarkdown, ctx: &mut LookupCtx) -> Expression {
        let mut raw_exprs: Vec<(Expression, crate::parser::SyntaxNode)> = Vec::new();
        let mut source_map = crate::literals::StringLiteralSourceMap::new();
        use i_slint_common::styled_text::MARKDOWN_INTERPOLATION_PLACEHOLDER as PLACEHOLDER;

        let push_and_check =
            |token: &crate::parser::SyntaxToken,
             source_map: &mut crate::literals::StringLiteralSourceMap,
             diag: &mut crate::diagnostics::BuildDiagnostics| {
                let before = source_map.as_str().len();
                source_map.push(token, diag);
                for (offset, _) in source_map.as_str()[before..].match_indices(PLACEHOLDER) {
                    source_map.report(
                        diag,
                        "\\u{e541} is reserved for @markdown interpolation".into(),
                        (before + offset)..(before + offset + PLACEHOLDER.len_utf8()),
                        &node,
                    );
                }
            };

        for n in node.children_with_tokens() {
            if n.kind() == SyntaxKind::StringLiteral {
                push_and_check(n.as_token().unwrap(), &mut source_map, ctx.diag);
            } else if n.kind() == SyntaxKind::StringTemplate {
                for n in n.as_node().unwrap().children_with_tokens() {
                    if n.kind() == SyntaxKind::StringLiteral {
                        push_and_check(n.as_token().unwrap(), &mut source_map, ctx.diag);
                    } else if n.kind() == SyntaxKind::Expression {
                        let expr_node = n.into_node().unwrap();
                        let expr = Expression::from_expression_node(expr_node.clone().into(), ctx);
                        source_map.push_raw_char(PLACEHOLDER, expr_node.to_source_location());
                        raw_exprs.push((expr, expr_node));
                    }
                }
            }
        }

        let markdown = source_map.as_str();
        let placeholder_positions: Vec<usize> =
            markdown.match_indices(PLACEHOLDER).map(|(pos, _)| pos).collect();

        // Replace each placeholder with an ASCII string of the same byte length
        // and re-parse.
        // pulldown_cmark treats `<zzz>` as inline HTML (unlike the private-use char),
        // so errors reveal interpolations inside HTML tag structure.
        const PROBE: &str = "zzz";
        const _: () = assert!(PROBE.len() == PLACEHOLDER.len_utf8());
        let probe = markdown.replace(PLACEHOLDER, PROBE);

        let (_, parse_errors) = i_slint_common::styled_text::parse_interpolated::<
            &[i_slint_common::styled_text::StyledTextParagraph],
        >(&probe, &[]);

        let mut color_indices = std::collections::BTreeSet::new();

        for e in &parse_errors {
            let placeholders_in_range = |r: &core::ops::Range<usize>| -> Vec<usize> {
                placeholder_positions
                    .iter()
                    .enumerate()
                    .filter(|(_, pos)| **pos >= r.start && **pos < r.end)
                    .map(|(idx, _)| idx)
                    .collect()
            };

            if let Some(r) = e.range() {
                let hits = placeholders_in_range(&r);

                // InvalidColor("zzz") at a placeholder position →
                // this interpolation is a color attribute value.
                if i_slint_common::styled_text::invalid_color_value(e) == Some(PROBE)
                    && !hits.is_empty()
                {
                    color_indices.extend(hits);
                    continue;
                }

                // Other errors overlapping a placeholder mean interpolation
                // inside HTML tag structure.
                if !hits.is_empty() {
                    source_map.report(
                        ctx.diag,
                        "Interpolation (`\\{}`) is not allowed inside HTML tags".into(),
                        r,
                        &node,
                    );
                } else {
                    source_map.report(ctx.diag, e.to_string(), r, &node);
                }
            } else {
                ctx.diag.push_error(e.to_string(), &node);
            }
        }

        let values = raw_exprs
            .into_iter()
            .enumerate()
            .map(|(idx, (expr, expr_node))| {
                if color_indices.contains(&idx) {
                    // Color placeholder: require Color type
                    Expression::FunctionCall {
                        function: BuiltinFunction::ColorToStyledText.into(),
                        arguments: vec![expr.maybe_convert_to(
                            Type::Color,
                            Some(&expr_node.clone().into()),
                            ctx.diag,
                            &ctx.symbol_counters,
                        )],
                        source_location: Some(expr_node.to_source_location()),
                    }
                } else if expr.ty() == Type::StyledText {
                    expr
                } else {
                    Expression::FunctionCall {
                        function: BuiltinFunction::StringToStyledText.into(),
                        arguments: vec![expr.maybe_convert_to(
                            Type::String,
                            Some(&expr_node.clone().into()),
                            ctx.diag,
                            &ctx.symbol_counters,
                        )],
                        source_location: Some(expr_node.to_source_location()),
                    }
                }
            })
            .collect();

        Expression::FunctionCall {
            function: BuiltinFunction::ParseMarkdown.into(),
            arguments: vec![
                Expression::StringLiteral(source_map.into_string().into()),
                Expression::Array { element_ty: Type::StyledText, values },
            ],
            source_location: Some(node.to_source_location()),
        }
    }

    fn from_at_tr(node: syntax_nodes::AtTr, ctx: &mut LookupCtx) -> Expression {
        let mut source_map = crate::literals::StringLiteralSourceMap::new();
        let Some(string_token) = node.child_token(SyntaxKind::StringLiteral) else {
            ctx.diag.push_error("Cannot parse string literal".into(), &node);
            return Expression::Invalid;
        };
        if !source_map.push(&string_token, ctx.diag) {
            return Expression::Invalid;
        }
        let string: SmolStr = source_map.as_str().into();
        let context = node.TrContext().map(|n| {
            crate::literals::unescape_string_reporting(
                n.child_token(SyntaxKind::StringLiteral).as_ref(),
                ctx.diag,
                &n,
            )
            .unwrap_or_default()
        });
        let plural = node.TrPlural().map(|pl| {
            let s = crate::literals::unescape_string_reporting(
                pl.child_token(SyntaxKind::StringLiteral).as_ref(),
                ctx.diag,
                &pl,
            )
            .unwrap_or_default();
            let n = pl.Expression();
            let expr = Expression::from_expression_node(n.clone(), ctx).maybe_convert_to(
                Type::Int32,
                Some(&n.into()),
                ctx.diag,
                &ctx.symbol_counters,
            );
            (s, expr)
        });

        let domain = ctx
            .type_loader
            .and_then(|tl| tl.compiler_config.translation_domain.clone())
            .unwrap_or_default();

        let subs = node.Expression().map(|n| {
            Expression::from_expression_node(n.clone(), ctx).maybe_convert_to(
                Type::String,
                Some(&n.into()),
                ctx.diag,
                &ctx.symbol_counters,
            )
        });
        let values = subs.collect::<Vec<_>>();

        // check format string
        {
            let mut arg_idx = 0;
            let mut pos_max = 0;
            let mut pos = 0;
            let mut has_n = false;
            while let Some(mut p) = string[pos..].find(['{', '}']) {
                if string.len() - pos < p + 1 {
                    p += pos;
                    source_map.report(
                        ctx.diag,
                        "Unescaped trailing '{' in format string. Escape '{' with '{{'".into(),
                        p..p + 1,
                        &node,
                    );
                    break;
                }
                p += pos;

                // Skip escaped }
                if string.get(p..=p) == Some("}") {
                    if string.get(p + 1..=p + 1) == Some("}") {
                        pos = p + 2;
                        continue;
                    } else {
                        source_map.report(
                            ctx.diag,
                            "Unescaped '}' in format string. Escape '}' with '}}'".into(),
                            p..p + 1,
                            &node,
                        );
                        break;
                    }
                }

                // Skip escaped {
                if string.get(p + 1..=p + 1) == Some("{") {
                    pos = p + 2;
                    continue;
                }

                // Find the argument
                let end = if let Some(end) = string[p..].find('}') {
                    end + p
                } else {
                    source_map.report(
                        ctx.diag,
                        "Unterminated placeholder in format string. '{' must be escaped with '{{'"
                            .into(),
                        p..string.len(),
                        &node,
                    );
                    break;
                };
                let argument = &string[p + 1..end];
                if argument.is_empty() {
                    arg_idx += 1;
                } else if let Ok(n) = argument.parse::<u16>() {
                    pos_max = pos_max.max(n as usize + 1);
                } else if argument == "n" {
                    has_n = true;
                    if plural.is_none() {
                        source_map.report(
                            ctx.diag,
                            "`{n}` placeholder can only be found in plural form".into(),
                            p..end + 1,
                            &node,
                        );
                    }
                } else {
                    source_map.report(
                        ctx.diag,
                        "Invalid '{...}' placeholder in format string. The placeholder must be a number, or braces must be escaped with '{{' and '}}'".into(),
                        p..end + 1,
                        &node,
                    );
                    break;
                };
                pos = end + 1;
            }
            if arg_idx > 0 && pos_max > 0 {
                ctx.diag.push_error(
                    "Cannot mix positional and non-positional placeholder in format string".into(),
                    &node,
                );
            } else if arg_idx > values.len() || pos_max > values.len() {
                let num = arg_idx.max(pos_max);
                let note = if !has_n && plural.is_some() {
                    ". Note: use `{n}` for the argument after '%'"
                } else {
                    ""
                };
                ctx.diag.push_error(
                    format!("Format string contains {num} placeholders, but only {} extra arguments were given{note}", values.len()),
                    &node,
                );
            }
        }

        let plural =
            plural.unwrap_or((SmolStr::default(), Expression::NumberLiteral(1., Unit::None)));

        let context = context.or_else(|| {
            if !ctx.type_loader.is_some_and(|tl| {
                tl.compiler_config.default_translation_context
                    == crate::DefaultTranslationContext::None
            }) {
                // Get the component name as a default
                ctx.component_scope
                    .first()
                    .and_then(|e| e.borrow().enclosing_component.upgrade())
                    .map(|c| c.id.clone())
            } else {
                None
            }
        });

        Expression::FunctionCall {
            function: BuiltinFunction::Translate.into(),
            arguments: vec![
                Expression::StringLiteral(string),
                Expression::StringLiteral(context.unwrap_or_default()),
                Expression::StringLiteral(domain.into()),
                Expression::Array { element_ty: Type::String, values },
                plural.1,
                Expression::StringLiteral(plural.0),
            ],
            source_location: Some(node.to_source_location()),
        }
    }

    pub fn from_at_keys_node(node: syntax_nodes::AtKeys, ctx: &mut LookupCtx) -> Self {
        let mut keys = langtype::Keys::default();

        let mut key_code: Option<(SmolStr, ShiftBehavior, NodeOrToken)> = None;

        let idents_and_questions: Vec<_> = node
            .children_with_tokens()
            .filter(|n| matches!(n.kind(), SyntaxKind::Identifier | SyntaxKind::Question))
            // The first identifier is always `keys`
            .skip(1)
            .collect();

        for (index, ident_or_question) in idents_and_questions.iter().enumerate() {
            if ident_or_question.kind() == SyntaxKind::Question {
                continue;
            }
            let identifier = ident_or_question;

            let is_question = || -> bool {
                matches!(
                    idents_and_questions.get(index + 1).map(NodeOrToken::kind),
                    Some(SyntaxKind::Question)
                )
            };

            match identifier.as_token().unwrap().text() {
                "Alt" => {
                    if is_question() {
                        keys.ignore_alt = true;
                    } else {
                        keys.modifiers.alt = true;
                    }
                }
                "Control" => keys.modifiers.control = true,
                "Meta" => keys.modifiers.meta = true,
                "Shift" => {
                    if is_question() {
                        keys.ignore_shift = true;
                    } else {
                        keys.modifiers.shift = true;
                    }
                }
                key_name => {
                    if let Some((key, shiftbehavior)) = lookup_key_name(key_name) {
                        key_code = Some((
                            SmolStr::from_iter(core::iter::once(key)),
                            shiftbehavior,
                            identifier.clone(),
                        ))
                    } else {
                        // TODO: This should suggest more kinds of close matches
                        let uppercased = key_name.to_uppercase();
                        let hint = if lookup_key_name(&uppercased).is_some() {
                            // common case: @keys(Control+a) instead of @keys(Control+A)
                            format!("Use uppercase {uppercased} instead")
                        } else {
                            format!("Consider using \"{key_name}\"")
                        };
                        ctx.diag.push_error(
                            format!("{key_name} not defined in the Keys namespace\n({hint})"),
                            identifier,
                        );
                        keys.modifiers = KeyboardModifiers::default();
                        break;
                    }
                }
            }
        }

        // Handle localization issues regarding shift per-keycode
        // This only applies to keys that are in the Key namespace
        if let Some((key_code, shift_behavior, node)) = key_code {
            match shift_behavior {
                ShiftBehavior::LocalizedShiftable { shifted_hint } => {
                    if keys.ignore_shift {
                        ctx.diag.push_warning(
                            format!(
                                "{name} already implies Shift? (remove Shift?)",
                                name = node.as_token().unwrap().text()
                            ),
                            &node,
                        );
                    }
                    keys.ignore_shift = true;
                    if keys.modifiers.shift {
                        let shifted_hint = lookup_key_name(shifted_hint).map(|(shifted_code, _shift_behavior)|
                            format!("\nConsider using {shifted_hint} to match when the user types '{shifted_code}'")
                        ).unwrap_or_default();

                        ctx.diag.push_error(
                            format!(
                                "{name} implies Shift? to support different keyboard layouts\n\
                                Remove Shift to match when the user types '{key_code}'{shifted_hint}",
                                name = node.as_token().unwrap().text()
                            ),
                            &node,
                        );
                    }
                }
                // Unshiftable keys ignore the shift state in their key_code
                // No special action needed
                ShiftBehavior::Unshiftable => {}
            }
            keys.key = key_code;
        }

        // If there is a string literal, use it as the key
        if let Some(token) = node.child_token(SyntaxKind::StringLiteral)
            && let Some(key) =
                crate::literals::unescape_string_reporting(Some(&token), ctx.diag, &token)
        {
            // NFC-normalize the key string for consistent matching
            let normalizer = icu_normalizer::ComposingNormalizer::new_nfc();
            let key: SmolStr = normalizer.normalize(&key).into();

            // Validate that the string literal contains exactly one grapheme cluster
            let grapheme_count = key.graphemes(true).count();
            if grapheme_count == 0 {
                ctx.diag.push_error("Key string literal must not be empty".to_string(), &token);
            } else if grapheme_count > 1 {
                ctx.diag.push_error(
                    format!(
                        "Key string literal must contain exactly one grapheme cluster, found {grapheme_count}",
                    ),
                    &token,
                );
            }

            keys.key = key;

            let lowercase: SmolStr = keys.key.to_lowercase().into();
            if lowercase != keys.key {
                ctx.diag.push_error(
                    format!(
                        "Key string literals must currently be lowercase, use \"{lowercase}\" instead",
                    ),
                    &token,
                );
            }
        }

        Expression::Keys(keys)
    }

    /// Perform the lookup
    fn from_qualified_name_node(node: syntax_nodes::QualifiedName, ctx: &mut LookupCtx) -> Self {
        Self::from_lookup_result(
            lookup_qualified_name_node(node.clone(), ctx, LookupPhase::default()),
            ctx,
            &node,
        )
    }

    fn from_lookup_result(
        r: Option<LookupResult>,
        ctx: &mut LookupCtx,
        node: &dyn Spanned,
    ) -> Self {
        let Some(r) = r else {
            assert!(ctx.diag.has_errors());
            return Self::Invalid;
        };
        match r {
            LookupResult::Expression { expression, .. } => expression,
            // `spring` used bare (no call parens) is a spring curve with the default bounce of 0.
            LookupResult::Callable(LookupResultCallable::Macro(BuiltinMacroFunction::Spring)) => {
                Expression::EasingCurve(crate::expression_types::EasingCurve::Spring(0.))
            }
            LookupResult::Callable(c) => {
                let what = match c {
                    LookupResultCallable::Callable(Callable::Callback(..)) => "Callback",
                    LookupResultCallable::Callable(Callable::Builtin(..)) => "Builtin function",
                    LookupResultCallable::Macro(..) => "Builtin function",
                    LookupResultCallable::MemberFunction { .. } => "Member function",
                    _ => "Function",
                };
                ctx.diag
                    .push_error(format!("{what} must be called. Did you forgot the '()'?",), node);
                Self::Invalid
            }
            LookupResult::Enumeration(..) => {
                ctx.diag.push_error("Cannot take reference to an enum".to_string(), node);
                Self::Invalid
            }
            LookupResult::Namespace(..) => {
                ctx.diag.push_error("Cannot take reference to a namespace".to_string(), node);
                Self::Invalid
            }
        }
    }

    fn from_function_call_node(
        node: syntax_nodes::FunctionCallExpression,
        ctx: &mut LookupCtx,
    ) -> Expression {
        let mut arguments = Vec::new();

        let mut sub_expr = node.Expression();

        let func_expr = sub_expr.next().unwrap();
        // The argument list `(...)`, for placing the probe on an empty argument slot.
        let args_range = TextRange::new(func_expr.text_range().end(), node.text_range().end());

        let (function, source_location) = if let Some(qn) = func_expr.QualifiedName() {
            let sl = qn.last_token().unwrap().to_source_location();
            (lookup_qualified_name_node(qn, ctx, LookupPhase::default()), sl)
        } else if let Some(ma) = func_expr.MemberAccess() {
            let base = Self::from_expression_node(ma.Expression(), ctx);
            let field = ma.child_token(SyntaxKind::Identifier);
            let sl = field.to_source_location();
            (maybe_lookup_object(base.into(), field.clone().into_iter(), ctx), sl)
        } else {
            if Self::from_expression_node(func_expr, ctx).ty() == Type::Invalid {
                assert!(ctx.diag.has_errors());
            } else {
                ctx.diag.push_error("The expression is not a function".into(), &node);
            }
            return Self::Invalid;
        };
        // For `.any(predicate)` / `.all(predicate)` / `.find-index(predicate)` the
        // closure's argument type is structurally derived from the base array's
        // element type. Compute it here so we can hand it to the closure when
        // resolving that specific argument.
        let expected_closure_arg_type = match &function {
            Some(LookupResult::Callable(LookupResultCallable::MemberFunction {
                base,
                member,
                ..
            })) if matches!(
                **member,
                LookupResultCallable::Callable(Callable::Builtin(
                    BuiltinFunction::ArrayAny
                        | BuiltinFunction::ArrayAll
                        | BuiltinFunction::ArrayFindIndex
                ))
            ) =>
            {
                let Type::Array(elem_ty) = base.ty() else { unreachable!() };
                Some((*elem_ty).clone())
            }
            _ => None,
        };

        // Convert the arguments once the parameter types are known, so type-directed
        // literals resolve against the parameter type at their exact argument position.
        let arg_nodes = sub_expr.collect::<Vec<_>>();
        let convert_args = |ctx: &mut LookupCtx, expected: &[Type]| {
            // Empty trailing-comma argument has no node: record its parameter type for the probe.
            if let Some(offset) = ctx.expected_type_probe_offset() {
                let idx = arg_nodes.iter().take_while(|n| n.text_range().end() <= offset).count();
                if let Some(ty) = expected.get(idx).cloned() {
                    ctx.record_expected_type_probe(args_range, &ty);
                }
            }
            arg_nodes
                .iter()
                .enumerate()
                .map(|(i, n)| {
                    let ty = expected.get(i).cloned().unwrap_or(Type::Invalid);
                    let expression = ctx.with_expected_type(ty, |ctx| {
                        Self::from_argument_expression_node(
                            (*n).clone(),
                            ctx,
                            &expected_closure_arg_type,
                        )
                    });
                    (expression, Some(NodeOrToken::from((**n).clone())))
                })
                .collect::<Vec<_>>()
        };

        let Some(function) = function else {
            // Check sub-expressions anyway.
            convert_args(ctx, &[]);
            assert!(ctx.diag.has_errors());
            return Self::Invalid;
        };
        let LookupResult::Callable(function) = function else {
            // Check sub-expressions anyway.
            convert_args(ctx, &[]);
            ctx.diag.push_error("The expression is not a function".into(), &node);
            return Self::Invalid;
        };

        let mut adjust_arg_count = 0;
        let function = match function {
            LookupResultCallable::Callable(c) => c,
            LookupResultCallable::Macro(mac) => {
                arguments.extend(convert_args(ctx, &[]));
                return crate::builtin_macros::lower_macro(
                    mac,
                    &source_location,
                    arguments.into_iter(),
                    ctx.diag,
                    &ctx.symbol_counters,
                );
            }
            LookupResultCallable::MemberFunction { member, base, source_node } => {
                arguments.push((base, source_node));
                adjust_arg_count = 1;
                match *member {
                    LookupResultCallable::Callable(c) => c,
                    LookupResultCallable::Macro(mac) => {
                        arguments.extend(convert_args(ctx, &[]));
                        return crate::builtin_macros::lower_macro(
                            mac,
                            &source_location,
                            arguments.into_iter(),
                            ctx.diag,
                            &ctx.symbol_counters,
                        );
                    }
                    LookupResultCallable::MemberFunction { .. } => {
                        unreachable!()
                    }
                }
            }
        };

        match function.ty() {
            Type::Function(f) | Type::Callback(f) => {
                arguments.extend(convert_args(ctx, f.args.get(adjust_arg_count..).unwrap_or(&[])));
            }
            _ => arguments.extend(convert_args(ctx, &[])),
        }

        if matches!(&function, Callable::Callback(nr) if nr.name() == "init") {
            ctx.diag.push_warning(
                "Calling 'init' explicitly does nothing and is deprecated".into(),
                &node,
            );
        }

        let arguments = match function.ty() {
            Type::Function(function) | Type::Callback(function) => {
                if arguments.len() != function.args.len() {
                    ctx.diag.push_error(
                        format!(
                            "The callback or function expects {} arguments, but {} are provided",
                            function.args.len() - adjust_arg_count,
                            arguments.len() - adjust_arg_count,
                        ),
                        &node,
                    );
                    arguments.into_iter().map(|x| x.0).collect()
                } else {
                    arguments
                        .into_iter()
                        .zip(function.args.iter())
                        .map(|((e, node), ty)| {
                            e.maybe_convert_to(
                                ty.clone(),
                                node.as_ref(),
                                ctx.diag,
                                &ctx.symbol_counters,
                            )
                        })
                        .collect()
                }
            }
            Type::Invalid => {
                debug_assert!(ctx.diag.has_errors(), "The error must already have been reported.");
                arguments.into_iter().map(|x| x.0).collect()
            }
            _ => {
                ctx.diag.push_error("The expression is not a function".into(), &node);
                arguments.into_iter().map(|x| x.0).collect()
            }
        };

        Expression::FunctionCall { function, arguments, source_location: Some(source_location) }
    }

    fn from_member_access_node(
        node: syntax_nodes::MemberAccess,
        ctx: &mut LookupCtx,
    ) -> Expression {
        let base = Self::from_expression_node(node.Expression(), ctx);
        let field = node.child_token(SyntaxKind::Identifier);
        Self::from_lookup_result(
            maybe_lookup_object(base.into(), field.clone().into_iter(), ctx),
            ctx,
            &field,
        )
    }

    fn from_self_assignment_node(
        node: syntax_nodes::SelfAssignment,
        ctx: &mut LookupCtx,
    ) -> Expression {
        let (lhs_n, rhs_n) = node.Expression();
        let mut lhs =
            ctx.without_expected_type(|ctx| Self::from_expression_node(lhs_n.clone(), ctx));
        let op = node
            .children_with_tokens()
            .find_map(|n| match n.kind() {
                SyntaxKind::PlusEqual => Some('+'),
                SyntaxKind::MinusEqual => Some('-'),
                SyntaxKind::StarEqual => Some('*'),
                SyntaxKind::DivEqual => Some('/'),
                SyntaxKind::Equal => Some('='),
                _ => None,
            })
            .unwrap_or('_');
        if lhs.ty() != Type::Invalid {
            lhs.try_set_rw(ctx, if op == '=' { "Assignment" } else { "Self assignment" }, &node);
        }
        let ty = lhs.ty();
        let expected_ty = match op {
            '=' => ty,
            '+' if ty == Type::String || ty.as_unit_product().is_some() => ty,
            '-' if ty.as_unit_product().is_some() => ty,
            '/' | '*' if ty.as_unit_product().is_some() => Type::Float32,
            _ => {
                if ty != Type::Invalid {
                    ctx.diag.push_error(
                        format!("the {op}= operation cannot be done on a {ty}"),
                        &lhs_n,
                    );
                }
                Type::Invalid
            }
        };
        let rhs = Self::from_expression_node_as(rhs_n, expected_ty, ctx);
        Expression::SelfAssignment {
            lhs: Box::new(lhs),
            rhs: Box::new(rhs),
            op,
            node: Some(NodeOrToken::Node(node.into())),
        }
    }

    fn from_binary_expression_node(
        node: syntax_nodes::BinaryExpression,
        ctx: &mut LookupCtx,
    ) -> Expression {
        let (op, operator) = node
            .children_with_tokens()
            .find_map(|n| {
                let op = match n.kind() {
                    SyntaxKind::Plus => '+',
                    SyntaxKind::Minus => '-',
                    SyntaxKind::Star => '*',
                    SyntaxKind::Div => '/',
                    SyntaxKind::LessEqual => '≤',
                    SyntaxKind::GreaterEqual => '≥',
                    SyntaxKind::LAngle => '<',
                    SyntaxKind::RAngle => '>',
                    SyntaxKind::EqualEqual => '=',
                    SyntaxKind::NotEqual => '!',
                    SyntaxKind::AndAnd => '&',
                    SyntaxKind::OrOr => '|',
                    _ => return None,
                };
                Some((op, Some(n.to_source_location())))
            })
            .unwrap_or(('_', None));

        // In Slint SC, arithmetic (`+`, `-`, `*`), logical (`&&`, `||`), and
        // comparison (`==`, `!=`, `<`, `>`, `<=`, `>=`) are in the subset; `/` is
        // not. Operands are checked as they resolve, and a result that leaves the
        // subset (a `length * length` unit product) is rejected where it is used.
        #[cfg(feature = "slint-sc")]
        if op == '/' {
            ctx.diag.slint_sc_error("Operator '/'", &node);
        }

        let op_class = operator_class(op);
        let (lhs_n, rhs_n) = node.Expression();
        // `&&`/`||` operands are bool; a comparison's rhs takes the lhs type. Setting the
        // expected type lets a bare literal resolve (or cleanly fail) at that position.
        let lhs = if op_class == OperatorClass::LogicalOp {
            ctx.with_expected_type(Type::Bool, |ctx| Self::from_expression_node(lhs_n.clone(), ctx))
        } else {
            Self::from_expression_node(lhs_n.clone(), ctx)
        };
        let rhs = match op_class {
            OperatorClass::ComparisonOp => ctx
                .with_expected_type(lhs.ty(), |ctx| Self::from_expression_node(rhs_n.clone(), ctx)),
            OperatorClass::LogicalOp => ctx.with_expected_type(Type::Bool, |ctx| {
                Self::from_expression_node(rhs_n.clone(), ctx)
            }),
            OperatorClass::ArithmeticOp => Self::from_expression_node(rhs_n.clone(), ctx),
        };

        // The conversion target for each operand; `None` keeps the operand as-is.
        // Convert both operands at a single construction site below: in unoptimized
        // builds, every `Expression::BinaryExpression { .. }` construction gets its
        // own stack slots for the operand temporaries, and this function is part of
        // the recursion over nested expressions, where large stack frames make
        // deeply nested expressions overflow the stack.
        let (lhs_target, rhs_target) = match op_class {
            OperatorClass::ComparisonOp => {
                let ty =
                    Self::common_target_type_for_type_list([lhs.ty(), rhs.ty()].iter().cloned());
                if !matches!(op, '=' | '!') && ty.as_unit_product().is_none() && ty != Type::String
                {
                    ctx.diag.push_error(format!("Values of type {ty} cannot be compared"), &node);
                }
                (Some(ty.clone()), Some(ty))
            }
            OperatorClass::LogicalOp => (Some(Type::Bool), Some(Type::Bool)),
            OperatorClass::ArithmeticOp => {
                let (lhs_ty, rhs_ty) = (lhs.ty(), rhs.ty());
                if op == '*' || op == '/' {
                    let has_unit = |ty: &Type| {
                        matches!(ty, Type::UnitProduct(_)) || ty.default_unit().is_some()
                    };
                    match (has_unit(&lhs_ty), has_unit(&rhs_ty)) {
                        (true, true) => (None, None),
                        (true, false) => (None, Some(Type::Float32)),
                        (false, true) => (Some(Type::Float32), None),
                        (false, false) => (Some(Type::Float32), Some(Type::Float32)),
                    }
                } else if op == '+' || op == '-' {
                    let expected_ty =
                        if op == '+' && (lhs_ty == Type::String || rhs_ty == Type::String) {
                            Type::String
                        } else if lhs_ty.default_unit().is_some() {
                            lhs_ty
                        } else if rhs_ty.default_unit().is_some() {
                            rhs_ty
                        } else if matches!(lhs_ty, Type::UnitProduct(_)) {
                            lhs_ty
                        } else if matches!(rhs_ty, Type::UnitProduct(_)) {
                            rhs_ty
                        } else {
                            Type::Float32
                        };
                    (Some(expected_ty.clone()), Some(expected_ty))
                } else {
                    unreachable!()
                }
            }
        };
        let lhs = match lhs_target {
            Some(ty) => {
                lhs.maybe_convert_to(ty, Some(&lhs_n.into()), ctx.diag, &ctx.symbol_counters)
            }
            None => lhs,
        };
        let rhs = match rhs_target {
            Some(ty) => {
                rhs.maybe_convert_to(ty, Some(&rhs_n.into()), ctx.diag, &ctx.symbol_counters)
            }
            None => rhs,
        };
        Expression::BinaryExpression {
            lhs: Box::new(lhs),
            rhs: Box::new(rhs),
            op,
            source_location: operator,
        }
    }

    fn from_unaryop_expression_node(
        node: syntax_nodes::UnaryOpExpression,
        ctx: &mut LookupCtx,
    ) -> Expression {
        let op = node
            .children_with_tokens()
            .find_map(|n| match n.kind() {
                SyntaxKind::Plus => Some('+'),
                SyntaxKind::Minus => Some('-'),
                SyntaxKind::Bang => Some('!'),
                _ => None,
            })
            .unwrap_or('_');

        let exp_n = node.Expression();
        let exp = if op == '!' {
            ctx.with_expected_type(Type::Bool, |ctx| Self::from_expression_node(exp_n, ctx))
        } else {
            Self::from_expression_node(exp_n, ctx)
        };

        let exp = match op {
            '!' => {
                exp.maybe_convert_to(Type::Bool, Some(&node.into()), ctx.diag, &ctx.symbol_counters)
            }
            '+' | '-' => {
                let ty = exp.ty();
                if ty.default_unit().is_none()
                    && !matches!(
                        ty,
                        Type::Int32
                            | Type::Float32
                            | Type::Percent
                            | Type::UnitProduct(..)
                            | Type::Invalid
                    )
                {
                    ctx.diag.push_error(format!("Unary '{op}' not supported on {ty}"), &node);
                }
                exp
            }
            _ => {
                assert!(ctx.diag.has_errors());
                exp
            }
        };

        Expression::UnaryOp { sub: Box::new(exp), op }
    }

    fn from_conditional_expression_node(
        node: syntax_nodes::ConditionalExpression,
        ctx: &mut LookupCtx,
    ) -> Expression {
        let value_discarded = std::mem::take(&mut ctx.value_discarded);
        // An `else if` chain nests in the false branch: iterate it, so the stack depth stays bounded.
        let mut links = Vec::new();
        let mut node = node;
        let mut false_expr = loop {
            let (condition_n, true_expr_n, false_expr_n) = node.Expression();
            let condition = Self::from_expression_node_as(condition_n, Type::Bool, ctx);
            ctx.value_discarded = value_discarded;
            let true_expr = Self::from_expression_node(true_expr_n.clone(), ctx);
            let next = false_expr_n
                .children()
                .next()
                .filter(|n| n.kind() == SyntaxKind::ConditionalExpression);
            let source_location = node
                .child_token(SyntaxKind::Question)
                .map(|t| ConditionLocation::Question(t.to_source_location()));
            links.push((source_location, condition, true_expr, true_expr_n, false_expr_n.clone()));
            let Some(next) = next else {
                ctx.value_discarded = value_discarded;
                break Self::from_expression_node(false_expr_n, ctx);
            };
            // Like `from_expression_node` on its way to the next link
            record_expected_type_probe(&false_expr_n, ctx);
            node = next.into();
        };
        for (source_location, condition, true_expr, true_expr_n, false_expr_n) in
            links.into_iter().rev()
        {
            if value_discarded {
                remove_noop::warn_discarded(&true_expr, &true_expr_n, ctx.diag);
                remove_noop::warn_discarded(&false_expr, &false_expr_n, ctx.diag);
            }
            let result_ty = common_expression_type(&true_expr, &false_expr);
            let true_expr = true_expr.maybe_convert_to(
                result_ty.clone(),
                Some(&true_expr_n.into()),
                ctx.diag,
                &ctx.symbol_counters,
            );
            let converted_false_expr = false_expr.maybe_convert_to(
                result_ty,
                Some(&false_expr_n.into()),
                ctx.diag,
                &ctx.symbol_counters,
            );
            false_expr = Expression::Condition {
                condition: Box::new(condition),
                true_expr: Box::new(true_expr),
                false_expr: Box::new(converted_false_expr),
                source_location,
            };
        }
        false_expr
    }

    fn from_index_expression_node(
        node: syntax_nodes::IndexExpression,
        ctx: &mut LookupCtx,
    ) -> Expression {
        let (array_expr_n, index_expr_n) = node.Expression();
        let array_expr =
            ctx.without_expected_type(|ctx| Self::from_expression_node(array_expr_n, ctx));
        let index_expr = Self::from_expression_node_as(index_expr_n, Type::Int32, ctx);

        let ty = array_expr.ty();
        if !matches!(ty, Type::Array(_) | Type::Invalid | Type::Function(_) | Type::Callback(_)) {
            ctx.diag.push_error(format!("{ty} is not an indexable type"), &node);
        }
        Expression::ArrayIndex { array: Box::new(array_expr), index: Box::new(index_expr) }
    }

    fn from_object_literal_node(
        node: syntax_nodes::ObjectLiteral,
        ctx: &mut LookupCtx,
    ) -> Expression {
        if let Some(update) = node.ObjectUpdate() {
            return Self::from_object_update_node(node, update, ctx);
        }
        if let Some(member) = node.ObjectMember().find(|m| m.child_token(SyntaxKind::Dot).is_some())
        {
            if !crate::reject_experimental_feature(
                ctx.diag,
                ctx.type_register,
                ExperimentalFeature::StructUpdates,
                "struct updates",
                &member,
            ) {
                ctx.diag.push_error("Dotted fields require a '..base' expression".into(), &member);
            }
            return Expression::Invalid;
        }
        let values: BTreeMap<SmolStr, Expression> = node
            .ObjectMember()
            .map(|n| {
                let name = identifier_text(&n).unwrap_or_default();
                let field_ty = match &ctx.expected_type {
                    Type::Struct(s) => s.fields.get(&name).cloned().unwrap_or_default(),
                    _ => Type::Invalid,
                };
                let value = ctx.with_expected_type(field_ty, |ctx| {
                    Expression::from_expression_node(n.Expression(), ctx)
                });
                (name, value)
            })
            .collect();
        let ty = Arc::new(Struct::new(
            values.iter().map(|(k, v)| (k.clone(), v.ty())).collect(),
            StructName::None,
        ));
        Expression::Struct { ty, values }
    }

    fn from_object_update_node(
        node: syntax_nodes::ObjectLiteral,
        update: syntax_nodes::ObjectUpdate,
        ctx: &mut LookupCtx,
    ) -> Expression {
        #[cfg(feature = "slint-sc")]
        ctx.diag.slint_sc_error("Struct update expressions are", &update);

        if crate::reject_experimental_feature(
            ctx.diag,
            ctx.type_register,
            ExperimentalFeature::StructUpdates,
            "struct updates",
            &update,
        ) {
            return Expression::Invalid;
        }
        let node_base = update.Expression();
        let mut base = Self::from_expression_node(node_base.clone(), ctx);
        if matches!(base, Expression::Struct { .. }) && matches!(ctx.expected_type, Type::Struct(_))
        {
            base = base.maybe_convert_to(
                ctx.expected_type.clone(),
                Some(&node_base.clone().into()),
                ctx.diag,
                &ctx.symbol_counters,
            );
        }
        let base_ty = base.ty();
        let Type::Struct(ty) = &base_ty else {
            if base_ty != Type::Invalid {
                ctx.diag.push_error(
                    "The '..base' expression must have a struct type".into(),
                    &node_base,
                );
            }
            return Expression::Invalid;
        };
        let mut fields = Vec::new();
        for member in node.ObjectMember() {
            let path = struct_field_path(&member);
            let Some(field_ty) = struct_override_type(&base_ty, &path, &member, ctx.diag) else {
                continue;
            };
            let value = Self::from_expression_node_as(member.Expression(), field_ty.clone(), ctx);
            fields.push((path, field_ty, value, member.into()));
        }
        lower_struct_update(ty.clone(), base, fields, &ctx.symbol_counters, ctx.diag)
    }

    fn from_array_node(node: syntax_nodes::Array, ctx: &mut LookupCtx) -> Expression {
        let element_expected = match &ctx.expected_type {
            Type::Array(el) => (**el).clone(),
            _ => Type::Invalid,
        };
        // Empty trailing-comma element has no node: record the element type for the probe.
        ctx.record_expected_type_probe(node.text_range(), &element_expected);
        let mut values: Vec<Expression> = node
            .Expression()
            .map(|e| {
                ctx.with_expected_type(element_expected.clone(), |ctx| {
                    Expression::from_expression_node(e, ctx)
                })
            })
            .collect();

        let element_ty = match element_expected {
            Type::Invalid | Type::Void if values.is_empty() => Type::Void,
            Type::Invalid | Type::Void => {
                Self::common_target_type_for_type_list(values.iter().map(|expr| expr.ty()))
            }
            expected => expected,
        };

        for (e, n) in values.iter_mut().zip(node.Expression()) {
            *e = core::mem::replace(e, Expression::Invalid).maybe_convert_to(
                element_ty.clone(),
                Some(&n.into()),
                ctx.diag,
                &ctx.symbol_counters,
            );
        }

        if element_ty == Type::LogicalLength
            && ctx.property_name == Some("stroke-dash-array")
            && ctx
                .component_scope
                .last()
                .is_some_and(|e| e.borrow().builtin_type().is_some_and(|bt| bt.name == "Path"))
        {
            let mut has_err = false;
            for (val, val_node) in values.iter().zip(node.Expression()) {
                if val.ty() == Type::LogicalLength
                    && !matches!(val, Expression::NumberLiteral(v, Unit::Px) if *v >= 0.)
                {
                    ctx.diag.push_error(
                        "`stroke-dash-array` entries must be non-negative length literals".into(),
                        &val_node,
                    );
                    has_err = true;
                }
            }
            if has_err {
                return Expression::Invalid;
            }
        }

        Expression::Array { element_ty, values }
    }

    /// Resolve a closure expression. `arg_type` is `Some` only when the closure appears in a
    /// position whose callee constrains the argument's type (currently `.any` / `.all`); in
    /// that case the body is also required to evaluate to `bool`. When `arg_type` is `None`
    /// the closure is still a valid expression of type [`Type::Closure`], but its body cannot
    /// be meaningfully typed and any later type-conversion error will be reported at the
    /// position that consumes it.
    fn from_closure_node(
        node: syntax_nodes::Closure,
        ctx: &mut LookupCtx,
        arg_type: Option<Type>,
    ) -> Expression {
        if crate::reject_experimental_feature(
            ctx.diag,
            ctx.type_register,
            crate::ExperimentalFeature::Closures,
            "closures",
            &node,
        ) {
            return Expression::Invalid;
        }
        let has_expected_arg_type = arg_type.is_some();
        let ty = arg_type.unwrap_or(Type::Invalid);
        let arg_name = node.DeclaredIdentifier().to_smolstr();
        let internal_arg_name: SmolStr = format!("local_{arg_name}").into();

        ctx.local_variables.push(vec![(internal_arg_name.clone(), ty)]);
        let body_expected_type = if has_expected_arg_type { Type::Bool } else { Type::Invalid };
        let expression = ctx.with_expected_type(body_expected_type, |ctx| {
            Expression::from_expression_node(node.Expression(), ctx)
        });
        ctx.local_variables.pop();

        let body_ty = expression.ty();
        if has_expected_arg_type && body_ty != Type::Bool && body_ty != Type::Invalid {
            ctx.diag.push_error(
                format!("Closure body must be of type bool, but is {body_ty}"),
                &node.Expression(),
            );
            return Expression::Invalid;
        }

        Expression::Closure { arg_name: internal_arg_name, expression: Box::new(expression) }
    }

    /// Resolve a function call argument. If the argument is a closure expression (possibly
    /// nested in zero or more parenthesizing `Expression` wrappers), dispatch directly to
    /// `from_closure_node` with the expected argument type. Otherwise fall back to the
    /// generic expression resolver, in which case any closure encountered inside has no
    /// expected argument type.
    ///
    /// A closure-typed argument that is not written inline (for example a local variable
    /// holding a closure) is rejected: the code generators and the interpreter evaluate
    /// the closure body directly at the call site, so they require the argument to be a
    /// literal [`Expression::Closure`].
    fn from_argument_expression_node(
        node: syntax_nodes::Expression,
        ctx: &mut LookupCtx,
        expected_closure_arg_type: &Option<Type>,
    ) -> Expression {
        if expected_closure_arg_type.is_some() {
            let mut current = node.clone();
            loop {
                let first_meaningful_child = current
                    .children()
                    .find(|n| matches!(n.kind(), SyntaxKind::Expression | SyntaxKind::Closure));
                match first_meaningful_child {
                    Some(child) if child.kind() == SyntaxKind::Closure => {
                        return Self::from_closure_node(
                            child.into(),
                            ctx,
                            expected_closure_arg_type.clone(),
                        );
                    }
                    Some(child) if child.kind() == SyntaxKind::Expression => {
                        current = child.into();
                    }
                    _ => break,
                }
            }
        }
        let expression = Self::from_expression_node(node.clone(), ctx);
        if expected_closure_arg_type.is_some()
            && expression.ty() == Type::Closure
            && !matches!(expression, Expression::Closure { .. })
        {
            ctx.diag.push_error(
                "Closures must be written inline as the argument of 'any', 'all' or 'find-index'"
                    .into(),
                &node,
            );
            return Expression::Invalid;
        }
        expression
    }

    fn from_string_template_node(
        node: syntax_nodes::StringTemplate,
        ctx: &mut LookupCtx,
    ) -> Expression {
        let mut result = None;
        for n in node.children_with_tokens() {
            let expr = if n.kind() == SyntaxKind::StringLiteral {
                let token = n.as_token().unwrap();
                crate::literals::unescape_string_reporting(Some(token), ctx.diag, token)
                    .map(Self::StringLiteral)
                    .unwrap_or(Self::Invalid)
            } else if n.kind() == SyntaxKind::Expression {
                let node = n.into_node().unwrap();
                let expr = Expression::from_expression_node(node.clone().into(), ctx);
                expr.maybe_convert_to(
                    Type::String,
                    Some(&node.into()),
                    ctx.diag,
                    &ctx.symbol_counters,
                )
            } else {
                continue;
            };
            result = match result {
                Some(result) => Some(Expression::BinaryExpression {
                    lhs: Box::new(result),
                    rhs: Box::new(expr),
                    op: '+',
                    source_location: None,
                }),
                None => Some(expr),
            }
        }
        result.unwrap_or_default()
    }

    /// This function is used to find a type that's suitable for casting each instance of a bunch of expressions
    /// to a type that captures most aspects. For example for an array of object literals the result is a merge of
    /// all seen fields.
    pub fn common_target_type_for_type_list(types: impl Iterator<Item = Type>) -> Type {
        types.fold(Type::Invalid, |target_type, expr_ty| {
            if target_type == expr_ty {
                target_type
            } else if target_type == Type::Invalid {
                expr_ty
            } else {
                match (target_type, expr_ty) {
                    (Type::Struct(ref result), Type::Struct(ref elem)) => {
                        let mut fields = result.fields.clone();
                        for (elem_name, elem_ty) in elem.fields.iter() {
                            match fields.entry(elem_name.clone()) {
                                std::collections::btree_map::Entry::Vacant(free_entry) => {
                                    free_entry.insert(elem_ty.clone());
                                }
                                std::collections::btree_map::Entry::Occupied(
                                    mut existing_field,
                                ) => {
                                    *existing_field.get_mut() =
                                        Self::common_target_type_for_type_list(
                                            [existing_field.get().clone(), elem_ty.clone()]
                                                .into_iter(),
                                        );
                                }
                            }
                        }
                        // The field defaults must come from the same struct as the name
                        let source = if result.name.is_some() { &result } else { &elem };
                        Type::Struct(Arc::new(Struct {
                            fields,
                            field_defaults: source.field_defaults.clone(),
                            name: source.name.clone(),
                        }))
                    }
                    (Type::Array(lhs), Type::Array(rhs)) => Type::Array(if *lhs == Type::Void {
                        rhs
                    } else if *rhs == Type::Void {
                        lhs
                    } else {
                        Self::common_target_type_for_type_list(
                            [(*lhs).clone(), (*rhs).clone()].into_iter(),
                        )
                        .into()
                    }),
                    (Type::Color, Type::Brush) | (Type::Brush, Type::Color) => Type::Brush,
                    (Type::Float32, Type::Int32) | (Type::Int32, Type::Float32) => Type::Float32,
                    (target_type, expr_ty) => {
                        if expr_ty.can_convert(&target_type) {
                            target_type
                        } else if target_type.can_convert(&expr_ty)
                            || (expr_ty.default_unit().is_some()
                                && matches!(target_type, Type::Float32 | Type::Int32))
                        {
                            // in the or case: The `0` literal.
                            expr_ty
                        } else {
                            // otherwise, use the target type and let further conversion report an error
                            target_type
                        }
                    }
                }
            }
        })
    }
}

use i_slint_common::key_codes::{ShiftBehavior, lookup_key_name};

/// Return the type that merge two times when they are used in two branch of a condition
///
/// Ideally this could just be Expression::common_target_type_for_type_list, but that function
/// has a bug actually that it tries to convert things that only works for array literal,
/// but doesn't work if we have a type of an array.
/// So try to recurse into struct literal and array literal in expression to only call
/// common_target_type_for_type_list for them, but always keep the type of the array
/// if it is NOT an literal
fn common_expression_type(true_expr: &Expression, false_expr: &Expression) -> Type {
    fn merge_struct(origin: &Struct, other: &Struct) -> Type {
        let mut fields = other.fields.clone();
        fields.extend(origin.fields.iter().map(|(k, v)| (k.clone(), v.clone())));
        Arc::new(Struct::new(fields, StructName::None)).into()
    }

    if let Expression::Struct { ty, values } = true_expr {
        if let Expression::Struct { values: values2, .. } = false_expr {
            let mut fields = BTreeMap::new();
            for (k, v) in values.iter() {
                if let Some(v2) = values2.get(k) {
                    fields.insert(k.clone(), common_expression_type(v, v2));
                } else {
                    fields.insert(k.clone(), v.ty());
                }
            }
            for (k, v) in values2.iter() {
                if !values.contains_key(k) {
                    fields.insert(k.clone(), v.ty());
                }
            }
            return Type::Struct(Arc::new(Struct::new(fields, StructName::None)));
        } else if let Type::Struct(false_ty) = false_expr.ty() {
            return merge_struct(&false_ty, ty);
        }
    } else if let Expression::Struct { ty, .. } = false_expr
        && let Type::Struct(true_ty) = true_expr.ty()
    {
        return merge_struct(&true_ty, ty);
    }

    if let Expression::Array { .. } = true_expr {
        if let Expression::Array { .. } = false_expr {
            // fallback to common_target_type_for_type_list
        } else if let Type::Array(ty) = false_expr.ty() {
            return Type::Array(ty);
        }
    } else if let Expression::Array { .. } = false_expr
        && let Type::Array(ty) = true_expr.ty()
    {
        return Type::Array(ty);
    }

    Expression::common_target_type_for_type_list([true_expr.ty(), false_expr.ty()].into_iter())
}

/// Perform the lookup
fn lookup_qualified_name_node(
    node: syntax_nodes::QualifiedName,
    ctx: &mut LookupCtx,
    phase: LookupPhase,
) -> Option<LookupResult> {
    let mut it = node
        .children_with_tokens()
        .filter(|n| n.kind() == SyntaxKind::Identifier)
        .filter_map(|n| n.into_token());

    let first = if let Some(first) = it.next() {
        first
    } else {
        // There must be at least one member (parser should ensure that)
        debug_assert!(ctx.diag.has_errors());
        return None;
    };

    ctx.current_token = Some(first.clone().into());
    let first_str = crate::parser::normalize_identifier(first.text());
    let global_lookup = crate::lookup::global_lookup();
    let result = match global_lookup.lookup(ctx, &first_str) {
        None => {
            if let Some(slot_element) =
                resolve_slot_reference_element(first_str.as_str(), ctx, &node)
            {
                return continue_lookup_within_element(&slot_element, &mut it, node, ctx);
            }
            if first_str == "children" || is_declared_slot_in_scope(first_str.as_str(), ctx) {
                // resolve_slot_reference_element() already emitted a slot-specific diagnostic.
                return None;
            }

            if let Some(minus_pos) = first.text().find('-') {
                // Attempt to recover if the user wanted to write "-" for minus
                let first_str = &first.text()[0..minus_pos];
                if global_lookup
                    .lookup(ctx, &crate::parser::normalize_identifier(first_str))
                    .is_some()
                {
                    ctx.diag.push_error_with_help(
                        format!("Unknown unqualified identifier '{}'", first.text()),
                        &node,
                        subtraction_help(&first),
                    );
                    return None;
                }
            }
            for (prefix, e) in
                [("self", ctx.component_scope.last()), ("root", ctx.component_scope.first())]
            {
                if let Some(e) = e
                    && e.lookup(ctx, &first_str).is_some()
                {
                    let qualified = format!("{prefix}.{}", first.text());
                    ctx.diag.push_error_with_help(
                        format!("Unknown unqualified identifier '{}'", first.text()),
                        &node,
                        crate::lookup::did_you_mean_help(&first, [qualified]),
                    );
                    return None;
                }
            }

            if it.next().is_some() {
                ctx.diag.push_error(format!("Cannot access id '{}'", first.text()), &node);
            } else {
                let qualified = crate::lookup::enum_or_color_suggestions(ctx, &first_str);
                let help = crate::lookup::did_you_mean_help(&first, qualified).or_else(|| {
                    crate::lookup::did_you_mean_help(
                        &first,
                        crate::lookup::did_you_mean_entry(ctx, &global_lookup, &first_str),
                    )
                });
                ctx.diag.push_error_with_help(
                    format!("Unknown unqualified identifier '{}'", first.text()),
                    &node,
                    help,
                );
            }
            return None;
        }
        Some(x) => x,
    };

    if let Some(depr) = result.deprecated() {
        ctx.diag.push_member_deprecation_warning("property", &first_str, depr, &first);
    }

    match result {
        LookupResult::Expression { expression: Expression::ElementReference(e), .. } => {
            continue_lookup_within_element(&e.upgrade().unwrap(), &mut it, node, ctx)
        }
        LookupResult::Expression {
            expression: mut e @ Expression::RepeaterModelReference { .. },
            ..
        } if matches!(phase, LookupPhase::ResolvingTwoWayBindings) => {
            // The enclosing model expression may not be resolved yet
            // (e.g. when called from `infer_aliases_types`). Skip type
            // checking here; `resolve_two_way_binding` does it later.
            for n in it {
                e = Expression::StructFieldAccess {
                    base: e.into(),
                    name: crate::parser::normalize_identifier(n.text()),
                };
            }
            Some(e.into())
        }
        result => maybe_lookup_object(result, it, ctx),
    }
}

fn resolve_slot_reference_element(
    name: &str,
    ctx: &mut LookupCtx,
    node: &dyn Spanned,
) -> Option<ElementRc> {
    if name == "children" {
        ctx.diag.push_error(
            "The default slot '@children' cannot be referenced in expressions".into(),
            node,
        );
        return None;
    }

    for scope_elem in ctx.component_scope.iter().rev() {
        let scope_elem_ref = scope_elem.borrow();
        let repeated = scope_elem_ref.repeated.is_some();
        let mut matches = scope_elem_ref.children.iter().filter(|child| {
            child.borrow().slot_target.as_ref().is_some_and(|slot| slot.as_str() == name)
        });
        if let Some(found) = matches.next() {
            if matches.next().is_some() {
                ctx.diag.push_error(format!("Duplicate assignment to slot '{name}'"), node);
                return None;
            }

            if repeated {
                ctx.diag.push_error(
                    format!(
                        "Slot '{name}' cannot be referenced inside repeated or conditional elements"
                    ),
                    node,
                );
                return None;
            }

            return Some(found.clone());
        }
    }

    if is_declared_slot_in_scope(name, ctx) {
        ctx.diag.push_error(format!("Slot '{name}' is not assigned in this instance"), node);
        return None;
    }

    None
}

fn is_declared_slot_in_scope(name: &str, ctx: &LookupCtx) -> bool {
    ctx.component_scope.iter().rev().any(|scope_elem| {
        let scope_elem_ref = scope_elem.borrow();
        let ElementType::Component(component) = &scope_elem_ref.base_type else {
            return false;
        };
        component.declared_slots.borrow().iter().any(|slot| slot.name == name)
    })
}

fn continue_lookup_within_element(
    elem: &ElementRc,
    it: &mut impl Iterator<Item = crate::parser::SyntaxToken>,
    node: syntax_nodes::QualifiedName,
    ctx: &mut LookupCtx,
) -> Option<LookupResult> {
    let second = if let Some(second) = it.next() {
        second
    } else if matches!(ctx.property_type, Type::ElementReference) {
        if elem.borrow().slot_collection {
            ctx.diag.push_error("A child collection is not an element".into(), &node);
            return None;
        }
        return Some(Expression::ElementReference(Rc::downgrade(elem)).into());
    } else {
        // Try to recover in case we wanted to access a property
        let mut help = None;
        if let Some(LookupResult::Expression {
            expression: Expression::PropertyReference(nr),
            ..
        }) = crate::lookup::InScopeLookup.lookup(ctx, &elem.borrow().id)
        {
            let e = nr.element();
            let e_borrowed = e.borrow();
            let mut id = e_borrowed.id.as_str();
            if id.is_empty() {
                if ctx.component_scope.last().is_some_and(|x| Rc::ptr_eq(&e, x)) {
                    id = "self";
                } else if ctx.component_scope.first().is_some_and(|x| Rc::ptr_eq(&e, x)) {
                    id = "root";
                } else if ctx.component_scope.iter().nth_back(1).is_some_and(|x| Rc::ptr_eq(&e, x))
                {
                    id = "parent";
                }
            };
            if !id.is_empty() {
                let replacement = format!("{id}.{}", nr.name());
                help = Some(Help::new(
                    format!("Use '{replacement}' to access the property with the same name"),
                    [Suggestion::replace(&node, replacement)],
                ));
            }
        } else if let Some(qualified) =
            crate::lookup::TypeSpecificLookup::qualified_name(ctx, &elem.borrow().id)
        {
            help = crate::lookup::did_you_mean_help(&node, [qualified]);
        }
        ctx.diag.push_error_with_help("Cannot take reference of an element".into(), &node, help);
        return None;
    };
    let prop_name = crate::parser::normalize_identifier(second.text());
    if elem.borrow().slot_collection {
        if let Some(length) = elem.lookup(ctx, &prop_name) {
            return maybe_lookup_object(length, it, ctx);
        }
        ctx.diag.push_error(
            "A slot collection only exposes its 'length'; access each child inside its expansion"
                .into(),
            &second,
        );
        return None;
    }

    let is_local_element = ctx.is_local_element(elem);
    let mode = if is_local_element {
        PropertyLookupMode::ComponentLocal
    } else {
        PropertyLookupMode::FromOutside
    };
    let lookup_result = elem.borrow().lookup_property(&prop_name, mode);
    let local_to_component = lookup_result.is_local_to_component && is_local_element;
    // A property or function whose type is outside the Slint SC subset
    // doesn't resolve; callbacks do, so a handler can invoke them.
    let sc_resolves = !ctx.diag.is_slint_sc() || lookup_result.property_type.is_slint_sc();

    if sc_resolves && lookup_result.property_type.is_property_type() {
        if !local_to_component && lookup_result.property_visibility == PropertyVisibility::Private {
            ctx.diag.push_error(format!("The property '{}' is private. Annotate it with 'in', 'out' or 'in-out' to make it accessible from other components", second.text()), &second);
            return None;
        } else if lookup_result.property_visibility == PropertyVisibility::Fake {
            ctx.diag.push_error(
                "This special property can only be used to make a binding and cannot be accessed"
                    .to_string(),
                &second,
            );
            return None;
        } else if lookup_result.resolved_name != prop_name.as_str() {
            ctx.diag.push_property_deprecation_warning(
                &prop_name,
                &lookup_result.resolved_name,
                &second,
            );
        } else if let Some(message) =
            lookup_result.deprecated.as_ref().filter(|_| !local_to_component)
        {
            // `@deprecated` properties only warn when accessed from outside the declaring component
            ctx.diag.push_member_deprecation_warning("property", &prop_name, message, &second);
        } else if let Some(deprecated) =
            crate::lookup::check_extra_deprecated(elem, ctx, &prop_name)
        {
            ctx.diag.push_member_deprecation_warning("property", &prop_name, &deprecated, &second);
        }
        let prop = Expression::PropertyReference(NamedReference::new(
            elem,
            lookup_result.internal_or_resolved_name(),
        ));
        maybe_lookup_object(prop.into(), it, ctx)
    } else if matches!(lookup_result.property_type, Type::Callback { .. }) {
        if let Some(message) = lookup_result.deprecated.as_ref().filter(|_| !local_to_component) {
            ctx.diag.push_member_deprecation_warning("callback", &prop_name, message, &second);
        }
        if let Some(x) = it.next() {
            ctx.diag.push_error("Cannot access fields of callback".into(), &x)
        }
        Some(LookupResult::Callable(LookupResultCallable::Callable(Callable::Callback(
            NamedReference::new(elem, lookup_result.internal_or_resolved_name()),
        ))))
    } else if sc_resolves && let Type::Function(fun) = &lookup_result.property_type {
        if lookup_result.property_visibility == PropertyVisibility::Private && !local_to_component {
            let message = format!(
                "The function '{}' is private. Annotate it with 'public' to make it accessible from other components",
                second.text()
            );
            if !lookup_result.is_local_to_component {
                ctx.diag.push_error(message, &second);
            } else {
                ctx.diag.push_warning(message+". Note: this used to be allowed in previous version, but this should be considered an error", &second);
            }
        } else if lookup_result.property_visibility == PropertyVisibility::Protected
            && !local_to_component
            && !(lookup_result.is_in_direct_base
                && ctx.component_scope.first().is_some_and(|x| Rc::ptr_eq(x, elem)))
        {
            ctx.diag.push_error(format!("The function '{}' is protected", second.text()), &second);
        }
        if let Some(message) = lookup_result.deprecated.as_ref().filter(|_| !local_to_component) {
            ctx.diag.push_member_deprecation_warning("function", &prop_name, message, &second);
        }
        if let Some(x) = it.next() {
            ctx.diag.push_error("Cannot access fields of a function".into(), &x)
        }
        let callable = match lookup_result.builtin_function {
            Some(builtin) => Callable::Builtin(builtin),
            None => Callable::Function(NamedReference::new(
                elem,
                lookup_result.internal_or_resolved_name(),
            )),
        };
        if matches!(fun.args.first(), Some(Type::ElementReference)) {
            LookupResult::Callable(LookupResultCallable::MemberFunction {
                base: Expression::ElementReference(Rc::downgrade(elem)),
                source_node: Some(NodeOrToken::Node(node.into())),
                member: Box::new(LookupResultCallable::Callable(callable)),
            })
            .into()
        } else {
            LookupResult::from(callable).into()
        }
    } else {
        let candidate = crate::lookup::did_you_mean_entry(ctx, elem, &prop_name);
        let mut err = |help: Option<Help>| {
            let what = match &elem.borrow().base_type {
                ElementType::Global | ElementType::Interface(_) => {
                    let enclosing_type = elem.borrow().enclosing_component.upgrade().unwrap();
                    assert!(enclosing_type.is_global() || enclosing_type.is_interface());
                    format!("'{}'", enclosing_type.id)
                }
                ElementType::Component(c) => format!("Element '{}'", c.id),
                ElementType::Builtin(b) => format!("Element '{}'", b.name),
                ElementType::Error => {
                    assert!(ctx.diag.has_errors());
                    return;
                }
            };
            ctx.diag.push_error_with_help(
                format!("{} does not have a property '{}'", what, second.text()),
                &second,
                help,
            );
        };
        if let Some(minus_pos) = second.text().find('-') {
            // Attempt to recover if the user wanted to write "-"
            if elem
                .borrow()
                .lookup_property(
                    &crate::parser::normalize_identifier(&second.text()[0..minus_pos]),
                    mode,
                )
                .property_type
                != Type::Invalid
            {
                err(Some(subtraction_help(&second)));
                return None;
            }
        }
        err(crate::lookup::did_you_mean_help(&second, candidate));
        None
    }
}

/// Splitting `token`, such as `a-b`, at its first '-' into a subtraction.
fn subtraction_help(token: &crate::parser::SyntaxToken) -> Help {
    Help::new(
        "Use space before the '-' if you meant a subtraction",
        [Suggestion::replace(token, token.text().replacen('-', " - ", 1))],
    )
}

fn maybe_lookup_object(
    mut base: LookupResult,
    it: impl Iterator<Item = crate::parser::SyntaxToken>,
    ctx: &mut LookupCtx,
) -> Option<LookupResult> {
    for next in it {
        let next_str = crate::parser::normalize_identifier(next.text());
        ctx.current_token = Some(next.clone().into());
        match base.lookup(ctx, &next_str) {
            Some(r) => {
                base = r;
            }
            None => {
                if let Some(minus_pos) = next.text().find('-')
                    && base.lookup(ctx, &SmolStr::new(&next.text()[0..minus_pos])).is_some()
                {
                    ctx.diag.push_error_with_help(
                        format!("Cannot access the field '{}'", next.text()),
                        &next,
                        subtraction_help(&next),
                    );
                    return None;
                }

                let help = crate::lookup::did_you_mean_help(
                    &next,
                    crate::lookup::did_you_mean_entry(ctx, &base, &next_str),
                );
                match base {
                    LookupResult::Callable(LookupResultCallable::Callable(Callable::Callback(
                        ..,
                    ))) => ctx.diag.push_error("Cannot access fields of callback".into(), &next),
                    LookupResult::Callable(..) => {
                        ctx.diag.push_error("Cannot access fields of a function".into(), &next)
                    }
                    LookupResult::Enumeration(enumeration) => ctx.diag.push_error_with_help(
                        format!(
                            "'{}' is not a member of the enum {}",
                            next.text(),
                            enumeration.name
                        ),
                        &next,
                        help,
                    ),

                    LookupResult::Namespace(ns) => {
                        ctx.diag.push_error_with_help(
                            format!("'{}' is not a member of the namespace {}", next.text(), ns),
                            &next,
                            help,
                        );
                    }
                    LookupResult::Expression { expression, .. } => {
                        let ty_descr = match expression.ty() {
                            Type::Struct { .. } => String::new(),
                            Type::Float32
                                if ctx.property_type == Type::Model
                                    && matches!(
                                        expression,
                                        Expression::NumberLiteral(_, Unit::None),
                                    ) =>
                            {
                                // usually something like `0..foo`
                                format!(
                                    " of float. Range expressions are not supported in Slint, but you can use an integer as a model to repeat something multiple time. Eg: `for i in {}`",
                                    next.text()
                                )
                            }

                            ty => format!(" of {ty}"),
                        };
                        ctx.diag.push_error_with_help(
                            format!("Cannot access the field '{}'{}", next.text(), ty_descr),
                            &next,
                            help,
                        );
                    }
                }
                return None;
            }
        }
    }
    Some(base)
}

/// Resolve all two way bindings on `elem`, and finalize the type of any
/// `property foo <=> ...` declared without an explicit type. Run after any
/// enclosing `for` model expression has been resolved.
fn resolve_two_way_bindings_for_element(
    elem: &ElementRc,
    scope: &[ElementRc],
    type_register: &TypeRegister,
    diag: &mut BuildDiagnostics,
) {
    // Queued here and applied after the loop, since the iterator holds a
    // borrow on `elem` that blocks `borrow_mut`.
    let mut to_infer: Vec<(SmolStr, Type)> = Vec::new();

    for (prop_name, binding) in elem.borrow().real_bindings() {
        let mut binding = binding.borrow_mut();
        // The alias node is normally the binding's own (uncompiled) expression. But a
        // global callback may both alias another global's callback and provide a handler:
        // the handler then occupies the expression slot and the alias node lives on the
        // callback declaration, in which case the handler expression must be preserved.
        let twb_from_expression = match binding.value_expression() {
            Expression::Uncompiled(node) => syntax_nodes::TwoWayBinding::new(node.clone()),
            _ => None,
        };
        let twb_node = twb_from_expression
            .clone()
            .or_else(|| elem.borrow().callback_alias_declaration_node(prop_name));
        if let Some(n) = twb_node {
            let node: SyntaxNode = n.clone().into();
            let lhs_lookup =
                elem.borrow().lookup_property(prop_name, PropertyLookupMode::InternalName);
            if !lhs_lookup.is_valid() {
                // An attempt to resolve this already failed when trying to resolve the property type
                assert!(diag.has_errors());
                continue;
            }
            // Diagnostics name the property as written in the source, not by its mangled key.
            let declared_name = elem
                .borrow()
                .property_declarations
                .get(prop_name)
                .and_then(|d| d.shadowed_name.clone())
                .unwrap_or_else(|| prop_name.clone());
            let mut lookup_ctx = LookupCtx {
                property_name: Some(declared_name.as_str()),
                property_type: lhs_lookup.property_type.clone(),
                expected_type: lhs_lookup.property_type.clone(),
                component_scope: scope,
                diag,
                // Two-way bindings don't generate temporaries; a fresh set is fine.
                symbol_counters: SymbolCounters::shared(),
                arguments: Vec::new(),
                type_register,
                type_loader: None,
                current_token: Some(node.clone().into()),
                local_variables: Vec::new(),
                expected_type_probe: None,
                value_discarded: false,
            };

            // Only the alias-only case stores the two-way binding in the expression slot;
            // the combined case must keep its handler expression intact.
            if twb_from_expression.is_some() {
                binding.expression = Expression::Invalid;
            }

            if let Some(twb) = resolve_two_way_binding(n, &mut lookup_ctx) {
                if matches!(lhs_lookup.property_type, Type::InferredProperty) {
                    to_infer.push((prop_name.clone(), twb.ty()));
                }
                let nr = twb.property().cloned();
                binding.two_way_bindings.push(twb);

                let Some(nr) = nr else { continue };
                nr.element()
                    .borrow()
                    .property_analysis
                    .borrow_mut()
                    .entry(nr.name().clone())
                    .or_default()
                    .is_linked = true;

                if matches!(
                    lhs_lookup.property_visibility,
                    PropertyVisibility::Private | PropertyVisibility::Output
                ) && !lhs_lookup.is_local_to_component
                {
                    // invalid property assignment should have been reported earlier
                    assert!(diag.has_errors() || elem.borrow().is_legacy_syntax);
                    continue;
                }

                // Check the compatibility.
                let mut rhs_lookup = nr
                    .element()
                    .borrow()
                    .lookup_property(nr.name(), PropertyLookupMode::InternalName);
                if rhs_lookup.property_type == Type::Invalid {
                    // An attempt to resolve this already failed when trying to resolve the property type
                    assert!(diag.has_errors());
                    continue;
                }
                rhs_lookup.is_local_to_component &= lookup_ctx.is_local_element(&nr.element());

                if !rhs_lookup.is_valid_for_assignment() {
                    match (lhs_lookup.property_visibility, rhs_lookup.property_visibility) {
                        (PropertyVisibility::Input, PropertyVisibility::Input)
                            if !lhs_lookup.is_local_to_component =>
                        {
                            assert!(rhs_lookup.is_local_to_component);
                            marked_linked_read_only(elem, prop_name);
                        }
                        (
                            PropertyVisibility::Output | PropertyVisibility::Private,
                            PropertyVisibility::Output | PropertyVisibility::Input,
                        ) => {
                            assert!(lhs_lookup.is_local_to_component);
                            marked_linked_read_only(elem, prop_name);
                        }
                        (PropertyVisibility::Input, PropertyVisibility::Output)
                            if !lhs_lookup.is_local_to_component =>
                        {
                            assert!(!rhs_lookup.is_local_to_component);
                            marked_linked_read_only(elem, prop_name);
                        }
                        _ => {
                            if lookup_ctx.is_legacy_component() {
                                diag.push_warning(
                                    format!(
                                        "Link to an '{}' property is deprecated",
                                        rhs_lookup.property_visibility
                                    ),
                                    &node,
                                );
                            } else {
                                diag.push_error(
                                    format!(
                                        "Cannot link to an '{}' property",
                                        rhs_lookup.property_visibility
                                    ),
                                    &node,
                                )
                            }
                        }
                    }
                } else if !lhs_lookup.is_valid_for_assignment() {
                    if rhs_lookup.is_local_to_component
                        && rhs_lookup.property_visibility == PropertyVisibility::InOut
                    {
                        if lookup_ctx.is_legacy_component() {
                            debug_assert!(!diag.is_empty()); // warning should already be reported
                        } else {
                            diag.push_error(
                                format!("Cannot link '{}' property", PropertyVisibility::Input),
                                &node,
                            );
                        }
                    } else if rhs_lookup.property_visibility == PropertyVisibility::InOut {
                        diag.push_warning(
                            format!(
                                "Linking '{}' properties to '{}' properties is deprecated",
                                PropertyVisibility::Input,
                                PropertyVisibility::InOut
                            ),
                            &node,
                        );
                        marked_linked_read_only(&nr.element(), nr.name());
                    } else {
                        // This is allowed, but then the rhs must also become read only.
                        marked_linked_read_only(&nr.element(), nr.name());
                    }
                }
            }
        }
    }

    if !to_infer.is_empty() {
        let mut elem_mut = elem.borrow_mut();
        for (prop_name, inferred) in to_infer {
            // Passes didn't run on a base component from a dependency with errors
            let Some(decl) = elem_mut.property_declarations.get_mut(&prop_name) else {
                assert!(diag.has_errors());
                continue;
            };
            if inferred.is_property_type() {
                decl.property_type = inferred;
            } else {
                let type_node = decl.type_node();
                diag.push_error(
                    format!("Could not infer type of property '{prop_name}'"),
                    &type_node,
                );
            }
        }
    }

    fn marked_linked_read_only(elem: &ElementRc, prop_name: &str) {
        elem.borrow()
            .property_analysis
            .borrow_mut()
            .entry(prop_name.into())
            .or_default()
            .is_linked_to_read_only = true;
    }
}

pub fn resolve_two_way_binding(
    node: syntax_nodes::TwoWayBinding,
    ctx: &mut LookupCtx,
) -> Option<TwoWayBinding> {
    const ERROR_MESSAGE: &str = "The expression in a two way binding must be a property reference";

    let Some(n) = node.Expression().QualifiedName() else {
        ctx.diag.push_error(ERROR_MESSAGE.into(), &node.Expression());
        return None;
    };

    let Some(r) = lookup_qualified_name_node(n, ctx, LookupPhase::ResolvingTwoWayBindings) else {
        assert!(ctx.diag.has_errors());
        return None;
    };

    // If type is invalid, error has already been reported,  when inferring, the error will be reported by the inferring code
    let report_error = !matches!(
        ctx.property_type,
        Type::InferredProperty | Type::InferredCallback | Type::Invalid
    );
    match r {
        LookupResult::Expression { expression, .. } => {
            fn unwrap_fields(expression: &Expression) -> Option<TwoWayBinding> {
                match expression {
                    Expression::PropertyReference(nr) => Some(nr.clone().into()),
                    Expression::StructFieldAccess { base, name } => {
                        let mut prop = unwrap_fields(base)?;
                        let field_access = match &mut prop {
                            TwoWayBinding::Property { field_access, .. } => field_access,
                            TwoWayBinding::ModelData { field_access, .. } => field_access,
                        };
                        field_access.push(name.clone());
                        Some(prop)
                    }
                    Expression::RepeaterModelReference { element } => {
                        Some(TwoWayBinding::ModelData {
                            repeated_element: element.clone(),
                            field_access: vec![],
                        })
                    }
                    _ => None,
                }
            }
            if let Some(result) = unwrap_fields(&expression) {
                // Walk the `ModelData` field path now: the qualified-name
                // lookup built it without type checks (the row type may not
                // have been known yet). Emits per-field diagnostics and
                // yields the leaf type as `expr_ty`.
                let expr_ty = if let TwoWayBinding::ModelData { repeated_element, field_access } =
                    &result
                {
                    let mut ty =
                        Expression::RepeaterModelReference { element: repeated_element.clone() }
                            .ty();
                    if !matches!(ty, Type::Invalid) {
                        for f in field_access {
                            let next = if let Type::Struct(s) = &ty {
                                s.fields.get(f.as_str()).cloned()
                            } else {
                                None
                            };
                            let Some(next) = next else {
                                ctx.diag.push_error(
                                    format!("Cannot access the field '{f}' of {ty}"),
                                    &node,
                                );
                                return None;
                            };
                            ty = next;
                        }
                    }
                    ty
                } else {
                    result.ty()
                };
                if report_error && expr_ty != ctx.property_type {
                    ctx.diag.push_error(
                        format!(
                            "The property '{}' does not have the same type as the bound expression: {} != {expr_ty}",
                            ctx.property_name.unwrap_or(""),
                            ctx.property_type,
                        ),
                        &node,
                    );
                }
                Some(result)
            } else {
                let kind = match expression {
                    Expression::StructFieldAccess { .. } | Expression::ArrayIndex { .. } => {
                        "Two-way bindings can only target property references"
                    }
                    _ => ERROR_MESSAGE,
                };
                ctx.diag.push_error(kind.into(), &node);
                None
            }
        }
        LookupResult::Callable(LookupResultCallable::Callable(Callable::Callback(n))) => {
            if report_error && n.ty() != ctx.property_type {
                ctx.diag.push_error("Cannot bind to a callback".into(), &node);
                None
            } else {
                Some(n.into())
            }
        }
        LookupResult::Callable(..) => {
            if report_error {
                ctx.diag.push_error("Cannot bind to a function".into(), &node);
            }
            None
        }
        _ => {
            ctx.diag.push_error(ERROR_MESSAGE.into(), &node);
            None
        }
    }
}

/// For connection to callback aliases, some check are to be performed later
fn check_callback_alias_validity(
    node: &syntax_nodes::CallbackConnection,
    elem: &ElementRc,
    name: &str,
    diag: &mut BuildDiagnostics,
) {
    let elem_borrow = elem.borrow();
    let Some(decl) = elem_borrow.property_declarations.get(name) else {
        if let ElementType::Component(c) = &elem_borrow.base_type {
            check_callback_alias_validity(node, &c.root_element, name, diag);
        }
        return;
    };
    let Some(b) = elem_borrow.binding_cell_including_synthetic(name) else { return };
    // `try_borrow` because we might be called for the current binding
    let Some(alias) = b
        .try_borrow()
        .ok()
        .and_then(|b| b.two_way_bindings.first().and_then(|x| x.property()).cloned())
    else {
        return;
    };

    // A non-global element can be instantiated many times, so letting it assign a handler
    // to a singleton global's callback is ambiguous. A global is itself a singleton, so it
    // may implement another global's callback.
    if alias.element().borrow().base_type == ElementType::Global
        && elem_borrow.base_type != ElementType::Global
    {
        diag.push_error(
            "Can't assign a local callback handler to an alias to a global callback".into(),
            &node.child_token(SyntaxKind::Identifier).unwrap(),
        );
    }
    if let Type::Callback(callback) = &decl.property_type {
        let num_arg = node.DeclaredIdentifier().count();
        if num_arg > callback.args.len() {
            diag.push_error(
                format!(
                    "'{name}' only has {} arguments, but {num_arg} were provided",
                    callback.args.len(),
                ),
                &node.child_token(SyntaxKind::Identifier).unwrap(),
            );
        }
    }
}

/// Validate a callback handler body against the Slint SC subset: a sequence of
/// callback invocations, and nothing else.
///
/// The expressions a handler body may be made of are each rejected where they
/// are resolved; what's left to reject here is an expression that's in the
/// subset on its own but has no effect as a statement, such as a property read.
#[cfg(feature = "slint-sc")]
fn check_slint_sc_handler_body(
    expr: &Expression,
    node: &syntax_nodes::CallbackConnection,
    ctx: &mut LookupCtx,
) {
    let statements = match expr {
        Expression::CodeBlock(statements) => statements.as_slice(),
        single => core::slice::from_ref(single),
    };
    if !statements.iter().all(|statement| {
        matches!(
            statement,
            // An error was already reported for this statement.
            Expression::Invalid | Expression::FunctionCall { function: Callable::Callback(..), .. }
        )
    }) {
        // Report on the name of the callback: the handler itself spans as many
        // lines as its body.
        let name = node.child_token(SyntaxKind::Identifier);
        ctx.diag.slint_sc_error(
            "A callback handler body that isn't a callback invocation is",
            name.as_ref().map_or(&**node as &dyn Spanned, |name| name),
        );
    }
}
