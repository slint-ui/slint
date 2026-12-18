// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

use super::*;
use slint::Model as _;

pub(super) const CORNERS: [&str; 4] = [
    "border-top-left-radius",
    "border-top-right-radius",
    "border-bottom-left-radius",
    "border-bottom-right-radius",
];

pub(super) struct Edit {
    key: String,
    properties: Vec<PropertyEdit>,
}

#[derive(Clone)]
struct PropertyEdit {
    name: String,
    override_id: ElementProperty,
    previous_override: Option<DebugHookOverride>,
    expression: String,
}

pub(super) fn invalidate_fill() {
    let properties_api = PREVIEW_STATE.with_borrow(|state| state.properties.upgrade());
    if let Some(properties_api) = properties_api {
        properties_api.set_inspector_fill_generation(
            properties_api.get_inspector_fill_generation().wrapping_add(1),
        );
    }
}

fn target(key: &str) -> Option<(ElementRcNode, Url, SourceFileVersion)> {
    let (node, url, version, expected) = current_target()?;
    (key == expected).then_some((node, url, version))
}

fn current_target() -> Option<(ElementRcNode, Url, SourceFileVersion, String)> {
    let (selected, instance_index) = if let Some(selected) = selected_element() {
        let index = selected.instance_index as i32;
        (selected, index)
    } else {
        let (element, current_url) = PREVIEW_STATE.with_borrow(|state| {
            Some((state.api.upgrade()?.get_current_element(), state.current_component()?.url))
        })?;
        let url = Url::parse(&element.source_uri).ok()?;
        if url != current_url || element.offset < 0 {
            return None;
        }
        let no_selected_instance = -1;
        (
            ElementSelection {
                location: ElementLocation {
                    path: i_slint_compiler::source_path::SourcePath::from(url),
                    offset: (element.offset as u32).into(),
                },
                instance_index: 0,
                editing_text: false,
            },
            no_selected_instance,
        )
    };
    let node = selected.as_element_node()?;
    let ElementLocation { path, offset } = node.location();
    let url = path.to_url()?;
    let version = document_cache()?.document_version(&url);
    let generation = PREVIEW_STATE.with_borrow(|state| {
        state.properties.upgrade().map(|properties_api| properties_api.get_inspector_generation())
    })?;
    let expected = format!(
        "{url}:{}:{}:{}:{generation}",
        version.unwrap_or(i32::MIN),
        u32::from(offset),
        instance_index
    );
    Some((node, url, version, expected))
}

pub(super) fn cancel() {
    let (edit, overrides) = PREVIEW_STATE
        .with_borrow_mut(|state| (state.inspector_edit.take(), state.debug_hook_overrides.clone()));
    if let Some(edit) = edit {
        for property_edit in edit.properties {
            if let Some(property) = overrides.lookup(&property_edit.override_id) {
                property.as_ref().set(property_edit.previous_override);
            }
        }
    }
    if let Some(instance) = component_instance() {
        instance.window().request_redraw();
    }
}

fn number_value(
    number: f32,
    unit: &str,
    property_type: &i_slint_compiler::langtype::Type,
) -> Option<f64> {
    use i_slint_compiler::expression_types::{Unit, WrittenUnit};
    use i_slint_compiler::langtype::Type;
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
    node: &ElementRcNode,
    name: &str,
    value: &ui::PropertyEditValue,
) -> Option<(String, slint_interpreter::Value)> {
    use i_slint_compiler::element_type::PropertyLookupMode;
    use i_slint_compiler::langtype::Type;
    use slint_interpreter::Value;
    let property_type = node
        .as_element()
        .borrow()
        .lookup_property(name, PropertyLookupMode::ComponentLocal)
        .property_type;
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
            fill_value(node, name, &value.fill)?,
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
    let Some((node, _, _, key)) = current_target() else {
        cancel();
        return false;
    };
    if PREVIEW_STATE
        .with_borrow(|state| state.inspector_edit.as_ref().is_some_and(|edit| edit.key != key))
    {
        cancel();
        return false;
    }
    let Some((expression, runtime)) = edit_value(&node, &name, &value) else { return false };
    if workspace_edit::is_pending() {
        return false;
    }
    let override_id = node.property(&name);
    let overrides = PREVIEW_STATE.with_borrow(|state| state.debug_hook_overrides.clone());
    let property = overrides.get_or_create(&override_id);
    let previous_override = property.as_ref().get();
    PREVIEW_STATE.with_borrow_mut(|state| {
        let edit = state.inspector_edit.get_or_insert_with(|| Edit { key, properties: Vec::new() });
        if let Some(property_edit) =
            edit.properties.iter_mut().find(|property_edit| property_edit.name == name.as_str())
        {
            property_edit.expression = expression.clone();
        } else {
            edit.properties.push(PropertyEdit {
                name: name.to_string(),
                override_id,
                previous_override,
                expression: expression.clone(),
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

fn changed_properties(
    node: &ElementRcNode,
    edits: &[PropertyEdit],
) -> Vec<i_slint_editor_preview::editing::PropertyChange> {
    let properties = properties::get_properties(node, properties::LayoutKind::None);
    edits
        .iter()
        .filter(|edit| {
            !properties.iter().find(|property| property.name == edit.name.as_str()).is_some_and(
                |property| {
                    property.defined_at.as_ref().is_some_and(|definition| {
                        definition.code_block_or_expression.to_string().trim() == edit.expression
                    })
                },
            )
        })
        .map(|edit| {
            i_slint_editor_preview::editing::PropertyChange::new(
                &edit.name,
                edit.expression.clone(),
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

pub(super) fn normalize_corner_radii(
    node: &ElementRcNode,
    changes: Vec<i_slint_editor_preview::editing::PropertyChange>,
) -> Vec<i_slint_editor_preview::editing::PropertyChange> {
    let is_radius = |name: &str| name == "border-radius" || CORNERS.contains(&name);
    if !changes.iter().any(|change| is_radius(&change.name)) {
        return changes;
    }
    let Some(radii) = component_instance()
        .and_then(|instance| instance.component_positions(&node.location()).into_iter().next())
        .map(|geometry| geometry.corner_radii)
    else {
        return changes;
    };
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
            corner_radius_bindings([
                radii.top_left,
                radii.top_right,
                radii.bottom_left,
                radii.bottom_right,
            ])
            .into_iter()
            .filter(|(name, expression)| binding(name) != *expression)
            .map(|(name, expression)| {
                i_slint_editor_preview::editing::PropertyChange::new(name, expression)
            }),
        )
        .collect()
}

pub(super) fn commit_properties() -> bool {
    let staged = PREVIEW_STATE.with_borrow(|state| {
        state.inspector_edit.as_ref().map(|edit| (edit.key.clone(), edit.properties.clone()))
    });
    let Some((key, changes)) = staged else { return false };
    let Some((node, url, version)) = target(&key) else {
        cancel();
        return false;
    };
    if workspace_edit::is_pending() || changes.is_empty() {
        cancel();
        return false;
    }
    let changes = normalize_corner_radii(&node, changed_properties(&node, &changes));
    if changes.is_empty() {
        cancel();
        return true;
    }
    let accepted = property_edit(node, url, version, changes)
        .is_some_and(|edit| workspace_edit::send("Editing properties".into(), edit, true));
    if accepted && workspace_edit::is_pending() {
        notify_property_changed();
        PREVIEW_STATE.with_borrow_mut(|state| {
            state.inspector_edit.take();
        });
    } else {
        cancel();
    }
    accepted
}

fn fill_value(
    node: &ElementRcNode,
    name: &str,
    fill: &ui::FillData,
) -> Option<slint_interpreter::Value> {
    use i_slint_compiler::element_type::PropertyLookupMode;
    use i_slint_compiler::langtype::Type;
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
    match node
        .as_element()
        .borrow()
        .lookup_property(name, PropertyLookupMode::ComponentLocal)
        .property_type
    {
        Type::Color if fill.kind == ui::BrushKind::Solid => Some(fill.color.into()),
        Type::Brush => Some(ui::fill_brush(fill.clone()).into()),
        _ => None,
    }
}

fn property_edit(
    node: ElementRcNode,
    url: Url,
    version: SourceFileVersion,
    changes: Vec<i_slint_editor_preview::editing::PropertyChange>,
) -> Option<lsp_types::WorkspaceEdit> {
    let cache = document_cache()?;
    let offset = node.location().offset;
    properties::update_element_properties(
        &cache,
        i_slint_editor_preview::editing::VersionedPosition::new(
            VersionedUrl::new(url, version),
            offset,
        ),
        changes,
    )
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
        use i_slint_compiler::langtype::Type;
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
