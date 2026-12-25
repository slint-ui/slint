// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

use super::*;
use i_slint_compiler::langtype::Type;
use i_slint_editor_preview::{DocumentCache, editing::PropertyChange};
use slint::Model as _;

pub(super) const CORNERS: [&str; 4] = [
    "border-top-left-radius",
    "border-top-right-radius",
    "border-bottom-left-radius",
    "border-bottom-right-radius",
];

/// The element whose properties the inspector currently shows.
/// While a document update is pending, `PreviewState::selected` may already point to another element.
pub(super) struct Selection {
    pub location: ElementLocation,
    pub version: SourceFileVersion,
    pub properties: ui::InspectorProperties,
}

#[derive(Clone, PartialEq)]
struct Target {
    location: ElementLocation,
    version: SourceFileVersion,
    instance_index: Option<usize>,
    generation: i32,
}

pub(super) struct Edit {
    target: Target,
    properties: Vec<PropertyEdit>,
}

struct PropertyEdit {
    change: PropertyChange,
    override_id: ElementProperty,
    previous_override: Option<DebugHookOverride>,
}

pub(super) fn invalidate_fill() {
    let properties_api = PREVIEW_STATE.with_borrow(|state| state.properties.upgrade());
    if let Some(properties_api) = properties_api {
        properties_api.set_inspector_fill_generation(
            properties_api.get_inspector_fill_generation().wrapping_add(1),
        );
    }
}

fn current_target(state: &PreviewState) -> Option<Target> {
    let selection = state.inspector_selection.as_ref()?;
    let instance_index = match &state.selected {
        Some(selected) if selected.location == selection.location => Some(selected.instance_index),
        None if selection.location.path.to_url()? == state.current_component()?.url => None,
        _ => return None,
    };
    Some(Target {
        location: selection.location.clone(),
        version: selection.version,
        instance_index,
        generation: state.properties.upgrade()?.get_inspector_generation(),
    })
}

fn resolve_target(cache: &DocumentCache, target: &Target) -> Option<(ElementRcNode, Url)> {
    let url = target.location.path.to_url()?;
    if cache.document_version(&url) != target.version {
        return None;
    }
    Some((cache.element_node_at(&target.location)?, url))
}

pub(super) fn cancel() {
    if let Some(edit) = PREVIEW_STATE.with_borrow_mut(|state| state.inspector_edit.take()) {
        restore_overrides(edit);
    }
}

fn restore_overrides(edit: Edit) {
    let overrides = PREVIEW_STATE.with_borrow(|state| state.debug_hook_overrides.clone());
    for property_edit in edit.properties {
        if let Some(property) = overrides.lookup(&property_edit.override_id) {
            property.as_ref().set(property_edit.previous_override);
        }
    }
    if let Some(instance) = component_instance() {
        instance.window().request_redraw();
    }
}

fn number_value(number: f32, unit: &str, property_type: &Type) -> Option<f64> {
    use i_slint_compiler::expression_types::{Unit, WrittenUnit};
    if !number.is_finite() {
        return None;
    }
    let (number, unit) = unit.parse::<WrittenUnit>().ok()?.normalize(number as f64);
    if unit.ty() == *property_type {
        return Some(number);
    }
    if unit == Unit::Percent && *property_type == Type::Float32 {
        return Some(number / 100.);
    }
    if !matches!(property_type, Type::LogicalLength | Type::PhysicalLength | Type::Rem)
        || !matches!(unit, Unit::Px | Unit::Phx | Unit::Rem)
    {
        return None;
    }
    let instance = component_instance()?;
    let scale = instance.window().scale_factor() as f64;
    let font_size = i_slint_core::items::WindowItem::resolved_default_font_size(
        instance.as_item_tree(i_slint_core::InternalToken),
    )
    .get() as f64;
    let logical = match unit {
        Unit::Phx => number / scale,
        Unit::Rem => number * font_size,
        _ => number,
    };
    Some(match property_type {
        Type::PhysicalLength => logical * scale,
        Type::Rem => logical / font_size,
        _ => logical,
    })
}

fn string_expression(value: &str) -> String {
    let mut expression = String::from("\"");
    for character in value.chars() {
        match character {
            '"' => expression.push_str("\\\""),
            '\\' => expression.push_str("\\\\"),
            '\n' => expression.push_str("\\n"),
            character if character.is_control() => expression.extend(character.escape_unicode()),
            character => expression.push(character),
        }
    }
    expression.push('"');
    expression
}

fn edit_value(
    property_type: Type,
    name: &str,
    value: &ui::PropertyEditValue,
) -> Option<(String, slint_interpreter::Value)> {
    use slint_interpreter::Value;
    let (expression, runtime) = match value.kind {
        ui::PropertyEditKind::Number => {
            let runtime = number_value(value.number, &value.unit, &property_type)?;
            let nonnegative = CORNERS.contains(&name)
                || matches!(
                    name,
                    "border-radius"
                        | "border-width"
                        | "backdrop-blur"
                        | "padding"
                        | "spacing"
                        | "drop-shadow-blur"
                        | "inner-shadow-blur"
                );
            if (nonnegative && value.number < 0.) || (name == "font-size" && value.number <= 0.) {
                return None;
            }
            (format!("{}{}", value.number, value.unit), Value::Number(runtime))
        }
        ui::PropertyEditKind::Integer if property_type == Type::Int32 => {
            (value.integer.to_string(), Value::Number(value.integer as f64))
        }
        ui::PropertyEditKind::Boolean if property_type == Type::Bool => {
            (value.boolean.to_string(), Value::Bool(value.boolean))
        }
        ui::PropertyEditKind::String if property_type == Type::String => {
            (string_expression(&value.text), Value::String(value.text.clone()))
        }
        ui::PropertyEditKind::Enumeration if property_type == Type::MouseCursor => {
            let cursor = value.text.parse::<i_slint_core::items::BuiltInMouseCursor>().ok()?;
            (
                value.text.to_string(),
                Value::MouseCursorInner(i_slint_core::cursor::MouseCursorInner::BuiltIn(cursor)),
            )
        }
        ui::PropertyEditKind::Enumeration => {
            let Type::Enumeration(enumeration) = property_type else { return None };
            if !enumeration.values.iter().any(|member| member.as_str() == value.text.as_str()) {
                return None;
            }
            (
                value.text.to_string(),
                Value::EnumerationValue(enumeration.name.to_string(), value.text.to_string()),
            )
        }
        ui::PropertyEditKind::Fill => (
            ui::fill_expression(value.fill.clone()).to_string(),
            fill_value(property_type, &value.fill)?,
        ),
        _ => return None,
    };
    Some((if value.code.is_empty() { expression } else { value.code.to_string() }, runtime))
}

pub(super) fn preview_code_property(
    name: SharedString,
    kind: ui::PropertyEditKind,
    code: SharedString,
) -> bool {
    if kind != ui::PropertyEditKind::String {
        return false;
    }
    let tokens = i_slint_compiler::lexer::lex(&code);
    if tokens.len() != 1 || tokens[0].kind != i_slint_compiler::parser::SyntaxKind::StringLiteral {
        return false;
    }
    let Some(text) = i_slint_compiler::literals::unescape_string(&code) else { return false };
    preview_property(
        name,
        ui::PropertyEditValue { kind, text: text.as_str().into(), code, ..Default::default() },
    )
}

pub(super) fn preview_property(name: SharedString, value: ui::PropertyEditValue) -> bool {
    let preview = PREVIEW_STATE.with_borrow(|state| {
        let target = current_target(state)?;
        if state.inspector_edit.as_ref().is_some_and(|edit| edit.target != target) {
            return None;
        }
        let properties = &state.inspector_selection.as_ref()?.properties;
        Some((target, properties.get(name.as_str()).map(|property| property.ty.clone())))
    });
    let Some((target, property_type)) = preview else {
        cancel();
        return false;
    };
    let Some(property_type) = property_type else { return false };
    let Some((expression, runtime)) = edit_value(property_type, &name, &value) else {
        return false;
    };
    if workspace_edit::is_pending() {
        return false;
    }
    let override_id = target.location.property(&name);
    let overrides = PREVIEW_STATE.with_borrow(|state| state.debug_hook_overrides.clone());
    let property = overrides.get_or_create(&override_id);
    let previous_override = property.as_ref().get();
    PREVIEW_STATE.with_borrow_mut(|state| {
        let edit =
            state.inspector_edit.get_or_insert_with(|| Edit { target, properties: Vec::new() });
        if let Some(property_edit) = edit
            .properties
            .iter_mut()
            .find(|property_edit| property_edit.change.name == name.as_str())
        {
            property_edit.change.value = expression.clone();
        } else {
            edit.properties.push(PropertyEdit {
                change: PropertyChange::new(&name, expression.clone()),
                override_id,
                previous_override,
            });
        }
    });
    property.as_ref().set(Some(DebugHookOverride {
        value: runtime,
        expression: Some(expression),
        fill: (value.kind == ui::PropertyEditKind::Fill).then_some(value.fill),
    }));
    property.as_ref().mark_dirty();
    if let Some(instance) = component_instance() {
        instance.window().request_redraw();
    }
    true
}

fn changed_properties(node: &ElementRcNode, edits: Vec<PropertyChange>) -> Vec<PropertyChange> {
    let properties = properties::get_properties(node, properties::LayoutKind::None);
    edits
        .into_iter()
        .filter(|edit| {
            !properties.iter().find(|property| property.name == edit.name.as_str()).is_some_and(
                |property| {
                    property.defined_at.as_ref().is_some_and(|definition| {
                        definition.code_block_or_expression.to_string().trim() == edit.value
                    })
                },
            )
        })
        .collect()
}

fn corner_radius_bindings(radii: [f32; 4]) -> Vec<(&'static str, String)> {
    let shared = radii
        .iter()
        .copied()
        .find(|radius| radii.iter().filter(|other| *other == radius).count() > 1);
    let literal = |radius: f32| format!("{radius}px");
    std::iter::once(("border-radius", shared.map(literal).unwrap_or_default()))
        .chain(CORNERS.into_iter().zip(radii).map(|(name, radius)| {
            (name, if Some(radius) == shared { String::new() } else { literal(radius) })
        }))
        .collect()
}

pub(super) fn corner_radii(location: &ElementLocation) -> Option<[f32; 4]> {
    let radii =
        component_instance()?.component_positions(location).into_iter().next()?.corner_radii;
    Some([radii.top_left, radii.top_right, radii.bottom_left, radii.bottom_right])
}

pub(super) fn normalize_corner_radii(
    node: &ElementRcNode,
    changes: Vec<PropertyChange>,
    radii: Option<[f32; 4]>,
) -> Vec<PropertyChange> {
    let is_radius = |name: &str| name == "border-radius" || CORNERS.contains(&name);
    if !changes.iter().any(|change| is_radius(&change.name)) {
        return changes;
    }
    let Some(radii) = radii else { return changes };
    let properties = properties::get_properties(node, properties::LayoutKind::None);
    let binding = |name: &str| {
        properties
            .iter()
            .find(|property| property.name == name)
            .and_then(|property| property.defined_at.as_ref())
            .map(|definition| definition.code_block_or_expression.to_string().trim().to_string())
            .unwrap_or_default()
    };
    let is_px_literal = |expression: &str| {
        expression.strip_suffix("px").is_some_and(|number| number.trim().parse::<f32>().is_ok())
    };
    let keeps_an_expression = std::iter::once("border-radius").chain(CORNERS).any(|name| {
        let expression = binding(name);
        !expression.is_empty()
            && !is_px_literal(&expression)
            && !changes.iter().any(|change| change.name == name)
    });
    if keeps_an_expression {
        return changes;
    }
    changes
        .into_iter()
        .filter(|change| !is_radius(&change.name))
        .chain(
            corner_radius_bindings(radii)
                .into_iter()
                .filter(|(name, expression)| binding(name) != *expression)
                .map(|(name, expression)| PropertyChange::new(name, expression)),
        )
        .collect()
}

pub(super) fn commit_properties() -> bool {
    commit(None)
}

pub(super) fn commit(recent_fill: Option<ui::FillData>) -> bool {
    use workspace_edit::Rejection;

    // Dismissing a picker can select another element while the worker validates the edit.
    let Some(staged) = PREVIEW_STATE.with_borrow_mut(|state| state.inspector_edit.take()) else {
        return false;
    };
    if staged.properties.is_empty()
        || PREVIEW_STATE.with_borrow(current_target).as_ref() != Some(&staged.target)
    {
        restore_overrides(staged);
        return false;
    }
    let changes = staged.properties.iter().map(|property| property.change.clone()).collect();
    let target = staged.target.clone();
    let radii = corner_radii(&target.location);
    workspace_edit::send_properties(
        "Editing properties".into(),
        move |cache| {
            let (node, url) = resolve_target(cache, &target).ok_or(Rejection::Invalid)?;
            let changes = normalize_corner_radii(&node, changed_properties(&node, changes), radii);
            if changes.is_empty() {
                return Err(Rejection::Unchanged);
            }
            properties::update_element_properties(
                cache,
                i_slint_editor_preview::editing::VersionedPosition::new(
                    VersionedUrl::new(url, target.version),
                    target.location.offset,
                ),
                changes,
            )
            .ok_or(Rejection::Invalid)
        },
        move |sent| {
            if sent {
                notify_property_changed();
                if let Some(fill) = recent_fill
                    && let Some(api) = PREVIEW_STATE.with_borrow(|state| state.properties.upgrade())
                {
                    api.invoke_add_recent_fill(fill);
                }
            } else {
                let current =
                    PREVIEW_STATE.with_borrow(current_target).as_ref() == Some(&staged.target);
                restore_overrides(staged);
                if current {
                    refresh();
                }
            }
        },
    )
}

fn fill_value(property_type: Type, fill: &ui::FillData) -> Option<slint_interpreter::Value> {
    if !fill.angle.is_finite()
        || !fill.center_x.is_finite()
        || !fill.center_y.is_finite()
        || !fill.radius.is_finite()
        || !fill.radius_y.is_finite()
        || (fill.custom_radius && fill.radius <= 0.)
        || (fill.custom_radius && fill.radial_ellipse && fill.radius_y <= 0.)
        || fill.stops.iter().any(|s| !s.position.is_finite())
    {
        return None;
    }
    match property_type {
        Type::Color if fill.kind == ui::BrushKind::Solid => Some(fill.color.into()),
        Type::Brush => Some(ui::fill_brush(fill.clone()).into()),
        _ => None,
    }
}

pub(super) fn invalidate() {
    invalidate_fill();
    refresh();
}

pub(super) fn refresh() {
    cancel();
    let properties_api = PREVIEW_STATE.with_borrow(|state| state.properties.upgrade());
    if let Some(properties_api) = properties_api {
        properties_api
            .set_inspector_generation(properties_api.get_inspector_generation().wrapping_add(1));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn string_expressions_roundtrip() {
        for value in [
            "apostrophe's",
            "tab\there",
            "carriage\rreturn",
            "back\\slash",
            "\\{interpolation}",
            "quotes \"here\"\n🦊\0",
        ] {
            assert_eq!(
                i_slint_compiler::literals::unescape_string(&string_expression(value)).as_deref(),
                Some(value)
            );
        }
    }

    #[test]
    fn typed_numbers_normalize_units_and_validate_the_property_type() {
        for (number, unit, property_type, expected) in [
            (2., "cm", Type::LogicalLength, Some(75.6)),
            (2., "s", Type::Duration, Some(2000.)),
            (0.5, "turn", Type::Angle, Some(180.)),
            (50., "%", Type::Percent, Some(50.)),
            (50., "%", Type::Float32, Some(0.5)),
            (0.5, "", Type::Float32, Some(0.5)),
            (f32::NAN, "px", Type::LogicalLength, None),
            (f32::INFINITY, "deg", Type::Angle, None),
            (2., "px", Type::Angle, None),
            (2., "invalid", Type::LogicalLength, None),
            (2., "", Type::Bool, None),
        ] {
            assert_eq!(number_value(number, unit, &property_type), expected);
        }
    }
}
