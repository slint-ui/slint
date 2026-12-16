// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

use std::{collections::HashMap, rc::Rc};

use itertools::Itertools;
use lsp_types::Url;
use smol_str::SmolStr;

use i_slint_compiler::{
    element_type::ElementType,
    expression_tree::Expression,
    expression_types::MouseCursorInner,
    langtype, literals, object_tree,
    parser::{SyntaxKind, TextRange, syntax_nodes},
};

use slint::{Model as _, SharedString, VecModel};

use crate::preview::{properties, ui};

pub fn setup(editor: &ui::EditorUi, api: &ui::Api<'_>) {
    use slint::ComponentHandle as _;
    let api_weak = <ui::Api as slint::Global<'_, ui::EditorUi>>::as_weak(api);
    let properties_api = editor.global::<ui::Properties>();
    let properties_api_weak =
        <ui::Properties as slint::Global<'_, ui::EditorUi>>::as_weak(&properties_api);
    let selection_api_weak = api_weak.clone();
    let has_property_api_weak = properties_api_weak.clone();
    let hooked_api_weak = api_weak.clone();
    let hooked_properties_api_weak = properties_api_weak.clone();
    let hooked_editor_weak = editor.as_weak();
    let editor_weak = editor.as_weak();
    let selected_item = selected_item_cache(move || {
        let editor = editor_weak.upgrade()?;
        let _ = editor.global::<ui::Hover>().get_preview_generation();
        let api = selection_api_weak.upgrade()?;
        let element = api.get_current_element();
        let instance_index = usize::try_from(api.get_selection().highlight_index).ok()?;
        let instance = crate::preview::component_instance()?;
        let source_uri = lsp_types::Url::parse(element.source_uri.as_str()).ok()?;
        let location = i_slint_compiler::object_tree::ElementLocation {
            path: i_slint_compiler::source_path::SourcePath::from_url(&source_uri),
            offset: u32::try_from(element.offset).ok()?.into(),
        };
        instance.component_item(&location, instance_index, i_slint_core::InternalToken)
    });
    properties_api.on_source_property_value_data(move |property_name, fallback| {
        properties_api_weak
            .upgrade()
            .and_then(|properties_api| {
                ui::source_property_value_data(&properties_api, property_name)
            })
            .unwrap_or(fallback)
    });
    properties_api.on_has_property(move |property_name| {
        has_property_api_weak.upgrade().is_some_and(|properties_api| {
            ui::source_property_value_data(&properties_api, property_name).is_some()
        })
    });
    properties_api.on_hooked_property_value_data(move |property_name, fallback| {
        let value = (|| {
            let editor = hooked_editor_weak.upgrade()?;
            editor.global::<ui::Hover>().get_preview_generation();
            let api = hooked_api_weak.upgrade()?;
            let properties_api = hooked_properties_api_weak.upgrade()?;
            properties_api.get_inspector_generation();
            let element = api.get_current_element();
            let id = i_slint_compiler::object_tree::ElementProperty {
                element: i_slint_compiler::object_tree::ElementLocation {
                    path: i_slint_compiler::source_path::SourcePath::from_url(
                        &Url::parse(element.source_uri.as_str()).ok()?,
                    ),
                    offset: u32::try_from(element.offset).ok()?.into(),
                },
                property: property_name.as_str().into(),
            };
            let runtime = crate::preview::PREVIEW_STATE.with_borrow(|state| {
                let value = state.debug_hook_overrides.observe(&id)?;
                // Inline editing hides the original text by masking its color and stroke.
                if value.expression.is_none()
                    && state.text_edit_session.as_ref().is_some_and(|session| session.masks(&id))
                {
                    return None;
                }
                Some(value)
            })?;
            let mut result = runtime_property_value(Some(runtime.value), fallback.clone());
            if let Some(expression) = runtime.expression {
                result.code = expression.into();
            }
            if let Some(fill) = runtime.fill {
                result.fill = fill;
            }
            Some(result)
        })();
        value.unwrap_or(fallback)
    });
    properties_api.on_runtime_property_value_data(move |property_name, fallback| {
        let runtime = selected_item
            .as_ref()
            .get()
            .upgrade()
            .and_then(|item| runtime_property(&item, property_name.as_str()));
        runtime_property_value(runtime, fallback)
    });
}

fn selected_item_cache(
    lookup: impl Fn() -> Option<i_slint_core::items::ItemRc> + 'static,
) -> std::pin::Pin<Rc<i_slint_core::Property<i_slint_core::item_tree::ItemWeak>>> {
    let selected_item = Rc::pin(i_slint_core::Property::default());
    selected_item.set_binding(move || lookup().map(|item| item.downgrade()).unwrap_or_default());
    selected_item
}

fn runtime_property(
    item: &i_slint_core::items::ItemRc,
    property_name: &str,
) -> Option<slint_interpreter::Value> {
    if matches!(property_name, "font-family" | "font-size" | "font-weight") {
        let font = font_request(item)?;
        return match property_name {
            "font-family" => font.family.map(slint_interpreter::Value::String),
            "font-size" => {
                font.pixel_size.map(|size| slint_interpreter::Value::Number(size.get() as f64))
            }
            "font-weight" => {
                font.weight.map(|weight| slint_interpreter::Value::Number(weight as f64))
            }
            _ => unreachable!(),
        };
    }
    if matches!(property_name, "width" | "height") {
        let size = item.geometry().size;
        return Some(slint_interpreter::Value::Number(match property_name {
            "width" => size.width as f64,
            _ => size.height as f64,
        }));
    }
    slint_interpreter::ComponentInstance::item_property(
        item,
        property_name,
        i_slint_core::InternalToken,
    )
}

fn font_request(item: &i_slint_core::items::ItemRc) -> Option<i_slint_core::graphics::FontRequest> {
    use i_slint_core::item_rendering::HasFont;
    use i_slint_core::items::{ComplexText, SimpleText, StyledTextItem, TextInput};
    macro_rules! resolve_font {
        ($($item_type:ty),*) => {
            $(if let Some(text) = item.downcast::<$item_type>() {
                return Some(text.as_pin_ref().font_request(item));
            })*
        };
    }
    resolve_font!(ComplexText, SimpleText, StyledTextItem, TextInput);
    None
}

fn runtime_property_value(
    runtime: Option<slint_interpreter::Value>,
    fallback: ui::PropertyValue,
) -> ui::PropertyValue {
    use slint_interpreter::Value;
    let Some(value) = runtime else { return fallback };
    let mut property = ui::PropertyValue { value_resolved: true, ..Default::default() };
    property.value_type = match value {
        Value::Number(number) => {
            property.value_float = number as f32;
            property.value_int = number as i32;
            ui::PropertyValueType::Float
        }
        Value::String(text) => {
            property.value_string = text;
            ui::PropertyValueType::String
        }
        Value::Bool(value) => {
            property.value_bool = value;
            ui::PropertyValueType::Boolean
        }
        Value::Brush(brush) => {
            property.fill = ui::brushes::fill_from_brush(brush.clone()).unwrap_or_default();
            property.value_brush = brush;
            if fallback.value_type == ui::PropertyValueType::Color {
                ui::PropertyValueType::Color
            } else {
                ui::PropertyValueType::Brush
            }
        }
        Value::MouseCursorInner(i_slint_core::cursor::MouseCursorInner::BuiltIn(cursor)) => {
            property.value_string = cursor.to_string().into();
            ui::PropertyValueType::Enum
        }
        Value::EnumerationValue(enumeration_name, value) => {
            let enumeration_type = i_slint_compiler::typeregister::TypeRegister::builtin()
                .borrow()
                .lookup(&enumeration_name);
            let mapped = ui::map_value_and_type_to_property_value(
                &enumeration_type,
                &Some(Value::EnumerationValue(enumeration_name, value)),
                "",
            );
            property.visual_items = mapped.visual_items;
            property.value_int = mapped.value_int;
            property.value_string = mapped.value_string;
            ui::PropertyValueType::Enum
        }
        _ => return fallback,
    };
    property
}

fn map_property_to_ui(
    document_cache: &i_slint_editor_preview::DocumentCache,
    element: &object_tree::ElementRc,
    property_info: &properties::PropertyInformation,
    window_adapter: Option<&Rc<dyn slint::platform::WindowAdapter>>,
) -> (ui::PropertyValue, ui::PropertyDeclaration) {
    let mut value = evaluate_property(element, property_info, window_adapter);
    if let Some(definition) = &property_info.defined_at {
        let source = &definition.code_block_or_expression;
        value.code = source.text().to_string().into();
        value.is_expression = source.is_two_way()
            || match source {
                properties::CodeBlockOrExpression::CodeBlock(_) => true,
                properties::CodeBlockOrExpression::Expression(expression) => !set_editable_value(
                    expression,
                    property_info.default_value.as_ref(),
                    &mut value,
                ),
            };
    } else {
        value.is_expression = false;
    }

    let defined_at =
        map_property_definition(&property_info.defined_at).unwrap_or(ui::PropertyDefinition {
            definition_range: ui::Range { start: 0, end: 0 },
            selection_range: ui::Range { start: 0, end: 0 },
            expression_range: ui::Range { start: 0, end: 0 },
            expression_value: String::new().into(),
        });
    let declared_at =
        map_property_declaration(document_cache, &property_info.declared_at, defined_at.clone())
            .unwrap_or(ui::PropertyDeclaration {
                defined_at,
                source_path: String::new().into(),
                source_version: -1,
                range: ui::Range { start: 0, end: 0 },
            });

    (value, declared_at)
}

fn evaluate_property(
    element: &object_tree::ElementRc,
    property: &properties::PropertyInformation,
    window_adapter: Option<&Rc<dyn slint::platform::WindowAdapter>>,
) -> ui::PropertyValue {
    let expression = property.default_value.as_ref();
    // Built-in mouse cursors wrap the enum that the inspector edits.
    let (value_type, expression) = match expression {
        Some(Expression::MouseCursor(MouseCursorInner::BuiltIn(cursor))) => {
            (&cursor.ty(), Some(cursor.as_ref()))
        }
        _ => (&property.ty, expression),
    };
    let evaluated = expression.and_then(|expression| {
        crate::preview::eval::fully_eval_expression_tree_expression(expression, window_adapter)
    });
    let mut value = ui::map_value_and_type_to_property_value(value_type, &evaluated, "");
    value.value_resolved = evaluated.is_some();

    if matches!(property.ty, langtype::Type::Color | langtype::Type::Brush) {
        // An unset rectangle fill starts transparent so the picker can edit it.
        if expression.is_none()
            && matches!(property.name.as_str(), "background" | "border-color")
            && matches!(&element.borrow().base_type, ElementType::Builtin(builtin) if builtin.name == "Rectangle")
        {
            value.value_resolved = true;
        }
        if value.value_resolved {
            let fill = ui::brushes::fill_from_brush(value.value_brush.clone()).and_then(|fill| {
                match expression {
                    Some(expression) => {
                        ui::brushes::fill_from_expression(expression, fill, window_adapter)
                    }
                    None => Some(fill),
                }
            });
            value.value_resolved = fill.is_some();
            value.fill = fill.unwrap_or_default();
        }
    }
    value
}

fn set_editable_value(
    source: &syntax_nodes::Expression,
    expression: Option<&Expression>,
    value: &mut ui::PropertyValue,
) -> bool {
    if let Some(name) = source.QualifiedName() {
        let name = SharedString::from(name.text().to_string());
        value.display_string = name.clone();
        value.accessor_path = name.clone();
        if matches!(value.value_type, ui::PropertyValueType::Color | ui::PropertyValueType::Brush) {
            value.value_string = name;
        }
    }
    if let Some(translation) = source.AtTr() {
        extract_tr_data(&translation, value);
        return value.is_translatable;
    }
    if value.value_type == ui::PropertyValueType::Float
        && let Some((number, unit)) = convert_number_literal(source)
        && let Some(index) = value.visual_items.iter().position(|item| item == unit.to_string())
    {
        value.value_float = number as f32;
        value.value_int = index as i32;
        value.display_string = slint::format!("{number}{unit}");
        return true;
    }
    let Some(expression) = expression else { return false };
    if let Some(markdown) = source.child_node(SyntaxKind::AtMarkdown) {
        return markdown.child_node(SyntaxKind::StringTemplate).is_none();
    }
    if let Some(gradient) = source.AtGradient() {
        return value.value_resolved && is_editable_gradient(&gradient, expression);
    }
    match value.value_type {
        ui::PropertyValueType::Float | ui::PropertyValueType::Integer => {
            value.value_resolved && is_numeric_constant(expression)
        }
        ui::PropertyValueType::Image => source.AtImageUrl().is_some(),
        ui::PropertyValueType::Unknown => false,
        _ => is_literal(expression),
    }
}

fn is_literal(expression: &Expression) -> bool {
    match expression {
        Expression::Cast { from, .. }
        | Expression::MouseCursor(MouseCursorInner::BuiltIn(from)) => is_literal(from),
        Expression::StringLiteral(_)
        | Expression::NumberLiteral(..)
        | Expression::BoolLiteral(_)
        | Expression::EnumerationValue(_) => true,
        _ => false,
    }
}

fn is_numeric_constant(expression: &Expression) -> bool {
    match expression {
        Expression::NumberLiteral(..) => true,
        Expression::Cast { from, .. } | Expression::UnaryOp { sub: from, .. } => {
            is_numeric_constant(from)
        }
        Expression::BinaryExpression { lhs, rhs, op: '+' | '-' | '*' | '/', .. } => {
            is_numeric_constant(lhs) && is_numeric_constant(rhs)
        }
        _ => false,
    }
}

fn is_editable_gradient(source: &syntax_nodes::AtGradient, expression: &Expression) -> bool {
    let mut has_reference = false;
    expression.visit_recursive(&mut |part| {
        has_reference |= matches!(part, Expression::PropertyReference(_));
    });
    !has_reference
        && source.descendants().all(|node| match node.kind() {
            SyntaxKind::AtGradient
            | SyntaxKind::Expression
            | SyntaxKind::QualifiedName
            | SyntaxKind::ColorInterpolation
            | SyntaxKind::UnaryOpExpression => true,
            // The fill editor writes negative stops as `0% - 25%` or `0deg - 90deg`.
            SyntaxKind::BinaryExpression => {
                node.child_token(SyntaxKind::Minus).is_some()
                    && node
                        .first_child()
                        .and_then(|left| left.child_text(SyntaxKind::NumberLiteral))
                        .is_some_and(|number| matches!(number.as_str(), "0%" | "0deg"))
            }
            _ => false,
        })
}

fn extract_tr_data(tr_node: &syntax_nodes::AtTr, value: &mut ui::PropertyValue) {
    let Some(text) = tr_node
        .child_text(SyntaxKind::StringLiteral)
        .and_then(|s| i_slint_compiler::literals::unescape_string(&s))
    else {
        return;
    };

    let context = tr_node
        .TrContext()
        .and_then(|n| n.child_text(SyntaxKind::StringLiteral))
        .and_then(|s| literals::unescape_string(&s))
        .unwrap_or_default();
    let plural = tr_node
        .TrPlural()
        .and_then(|n| n.child_text(SyntaxKind::StringLiteral))
        .and_then(|s| literals::unescape_string(&s))
        .unwrap_or_default();
    let plural_expression = tr_node
        .TrPlural()
        .and_then(|n| n.child_node(SyntaxKind::Expression))
        .and_then(|e| e.child_node(SyntaxKind::QualifiedName))
        .map(|n| object_tree::QualifiedTypeName::from_node(n.into()))
        .map(|qtn| qtn.to_string());

    if tr_node.Expression().next().is_none() && (plural.is_empty() || plural_expression.is_some()) {
        value.is_translatable = true;
        value.tr_context = context.as_str().into();
        value.tr_plural = plural.as_str().into();
        value.tr_plural_expression = plural_expression.unwrap_or_default().into();
        value.value_string = text.as_str().into();
    }
}

pub fn map_properties_to_ui(
    document_cache: &i_slint_editor_preview::DocumentCache,
    properties: Option<properties::QueryPropertyResponse>,
    window_adapter: &Rc<dyn slint::platform::WindowAdapter>,
) -> Option<(
    ui::ElementInformation,
    HashMap<SmolStr, ui::PropertyDeclaration>,
    Rc<ui::search_model::SearchModel<ui::PropertyGroup>>,
)> {
    use std::cmp::Ordering;

    let properties = &properties?;
    let element = properties.element.as_ref()?;

    let raw_source_uri = Url::parse(&properties.source_uri).ok()?;
    let source_uri: SharedString = raw_source_uri.to_string().into();
    let source_version = properties.source_version;

    let mut property_groups: HashMap<(SmolStr, u32), Vec<ui::PropertyInformation>> = HashMap::new();

    let mut declarations = HashMap::new();

    fn property_group_from(
        groups: &mut HashMap<(SmolStr, u32), Vec<ui::PropertyInformation>>,
        name: SmolStr,
        group_priority: u32,
        property: ui::PropertyInformation,
    ) {
        let entry = groups.entry((name.clone(), group_priority));
        entry.and_modify(|e| e.push(property.clone())).or_insert(vec![property]);
    }

    for pi in &properties.properties {
        let (value, declared_at) = map_property_to_ui(
            document_cache,
            &properties.element_rc_node.element,
            pi,
            Some(window_adapter),
        );

        declarations.insert(pi.name.clone(), declared_at);

        property_group_from(
            &mut property_groups,
            pi.group.clone(),
            pi.group_priority,
            ui::PropertyInformation {
                name: pi.name.as_str().into(),
                type_name: pi.ty.to_string().into(),
                value,
                display_priority: i32::try_from(pi.priority).unwrap(),
            },
        );
    }

    let keys = property_groups
        .keys()
        .sorted_by(|a, b| match a.1.cmp(&b.1) {
            Ordering::Less => Ordering::Less,
            Ordering::Equal => a.0.cmp(&b.0),
            Ordering::Greater => Ordering::Greater,
        })
        .cloned()
        .collect::<Vec<_>>();

    type InnerGroupModel = ui::search_model::SearchModel<ui::PropertyInformation>;

    Some((
        ui::ElementInformation {
            id: element.id.as_str().into(),
            component_name: element.component_name.as_str().into(),
            type_name: element.type_name.as_str().into(),
            builtin_type_name: element.builtin_type_name.as_str().into(),
            source_uri,
            source_version,
            offset: u32::from(element.offset) as i32,
        },
        declarations,
        Rc::new(ui::search_model::SearchModel::new(
            VecModel::from(
                keys.iter()
                    .map(|k| ui::PropertyGroup {
                        group_name: k.0.as_str().into(),
                        properties: Rc::new(InnerGroupModel::new(
                            VecModel::from({
                                let mut v = property_groups.remove(k).unwrap();
                                v.sort_by(|a, b| {
                                    match a.display_priority.cmp(&b.display_priority) {
                                        Ordering::Less => Ordering::Less,
                                        Ordering::Equal => a.name.cmp(&b.name),
                                        Ordering::Greater => Ordering::Greater,
                                    }
                                });
                                v
                            }),
                            |i, search_str| ui::search_model::contains(&i.name, search_str),
                        ))
                        .into(),
                    })
                    .collect::<Vec<_>>(),
            ),
            |group, search_str| {
                let yes = search_str.is_empty()
                    || ui::search_model::contains(&group.group_name, search_str);
                if let Some(sub_filter) =
                    group.properties.as_any().downcast_ref::<InnerGroupModel>()
                {
                    if yes {
                        sub_filter.set_search_text(Default::default());
                    } else {
                        sub_filter.set_search_text(search_str.clone());
                        return sub_filter.row_count() > 0;
                    }
                }
                yes
            },
        )),
    ))
}

fn map_property_declaration(
    document_cache: &i_slint_editor_preview::DocumentCache,
    declared_at: &Option<properties::DeclarationInformation>,
    defined_at: ui::PropertyDefinition,
) -> Option<ui::PropertyDeclaration> {
    let da = declared_at.as_ref()?;
    let source_version = document_cache.document_version_by_path(&da.path).unwrap_or(-1);
    let pos = TextRange::new(da.start_position, da.start_position);

    Some(ui::PropertyDeclaration {
        defined_at,
        source_path: da.path.to_string().into(),
        source_version,
        range: ui::to_ui_range(pos)?,
    })
}

fn map_property_definition(
    defined_at: &Option<properties::DefinitionInformation>,
) -> Option<ui::PropertyDefinition> {
    let da = defined_at.as_ref()?;

    Some(ui::PropertyDefinition {
        definition_range: ui::to_ui_range(da.property_definition_range)?,
        selection_range: ui::to_ui_range(da.selection_range)?,
        expression_range: ui::to_ui_range(da.code_block_or_expression.text_range())?,
        expression_value: da.code_block_or_expression.text().to_string().into(),
    })
}

fn convert_number_literal(
    node: &syntax_nodes::Expression,
) -> Option<(f64, i_slint_compiler::expression_types::WrittenUnit)> {
    if let Some(unary) = &node.UnaryOpExpression() {
        let factor = match unary.first_token().unwrap().text() {
            "-" => -1.0,
            "+" => 1.0,
            _ => return None,
        };
        convert_number_literal(&unary.Expression()).map(|(v, u)| (factor * v, u))
    } else {
        let literal = node.child_text(SyntaxKind::NumberLiteral)?;
        literals::parse_number_literal(literal).ok()
    }
}

#[cfg(test)]
mod tests {
    use slint::{Model, SharedString};
    use std::assert_matches;
    use std::rc::Rc;

    use crate::preview::{properties, ui};
    use i_slint_editor_preview::test::loaded_document_cache;

    fn properties_at_position(
        source: &str,
        line: u32,
        character: u32,
    ) -> Option<(
        i_slint_editor_preview::ElementRcNode,
        Vec<properties::PropertyInformation>,
        i_slint_editor_preview::DocumentCache,
        lsp_types::Url,
    )> {
        let (dc, url, diag) = loaded_document_cache(source.to_string());
        for (u, diag) in diag.iter() {
            if diag.is_empty() {
                continue;
            }
            tracing::debug!("Diags for {u}");
            for d in diag {
                tracing::debug!("{d:#?}");
            }
        }
        if let Some((e, p)) =
            properties::tests::properties_at_position_in_cache(line, character, &dc, &url)
        {
            Some((e, p, dc, url))
        } else {
            None
        }
    }

    fn property_conversion_test(contents: &str, property_line: u32) -> ui::PropertyValue {
        tracing::debug!("\n\n\n{contents}:");
        let (e, pi, dc, _) = properties_at_position(contents, property_line, 30).unwrap();
        let test1 = pi.iter().find(|pi| pi.name == "test1").unwrap();
        super::map_property_to_ui(&dc, &e.element, test1, None).0
    }

    #[test]
    fn editor_property_values_preserve_fallbacks_without_preview_setup() {
        use slint::ComponentHandle;

        i_slint_backend_testing::init_no_event_loop();
        let editor = ui::create_ui().unwrap();
        let properties_api = editor.global::<ui::Properties>();
        let source = ui::PropertyValue {
            code: "root.border".into(),
            value_float: 12.0,
            value_resolved: true,
            value_type: ui::PropertyValueType::Float,
            ..Default::default()
        };
        let source_value = source.clone();
        properties_api.on_source_property_value_data(move |name, fallback| {
            if name == "border-radius" { source_value.clone() } else { fallback }
        });
        assert_eq!(
            properties_api.invoke_editor_property_value_data("border-radius".into()),
            source
        );
        assert_eq!(
            properties_api
                .invoke_hooked_property_value_data("border-top-left-radius".into(), source.clone()),
            source
        );
    }

    #[test]
    fn hooked_properties_follow_selection_overrides_and_preview_replacement() {
        use crate::preview::{self, SelectionNotification, element_selection::ElementSelection};
        use slint::ComponentHandle;
        use slint_interpreter::Value;

        let editor = preview::tests::availability_test_editor();
        let api = editor.global::<ui::Api>();
        let properties_api = editor.global::<ui::Properties>();
        super::setup(&editor, &api);
        let source = r#"export component Main inherits Window {
            width: 300px;
            height: 200px;
            property <length> extent: 40px;
            Rectangle { width: root.extent; }
            Rectangle { width: 60px; }
        }"#;
        preview::tests::apply_availability_test_source(&editor, source, true);
        let path = i_slint_editor_preview::test::main_test_file_name();
        let offsets = [source.find("Rectangle {").unwrap(), source.rfind("Rectangle {").unwrap()];
        let select = |offset: usize| {
            preview::element_selection::restore_selection(
                ElementSelection {
                    location: i_slint_compiler::object_tree::ElementLocation {
                        path: path.clone(),
                        offset: (offset as u32).into(),
                    },
                    instance_index: 0,
                    editing_text: false,
                },
                SelectionNotification::Never,
            );
        };
        let hook_id = |name: &str| {
            let node = preview::PREVIEW_STATE
                .with_borrow(|state| state.selected.clone())
                .unwrap()
                .as_element_node()
                .unwrap();
            node.property(name)
        };
        select(offsets[0]);
        let source_width =
            properties_api.invoke_source_property_value_data("width".into(), Default::default());
        assert!(source_width.is_expression);
        assert_eq!(source_width.value_float, 40.0);
        let width = hook_id("width");
        let overrides =
            preview::PREVIEW_STATE.with_borrow(|state| state.debug_hook_overrides.clone());
        let absent = hook_id("test-absent-property");
        assert!(overrides.lookup(&absent).is_none());
        let editor_weak = editor.as_weak();
        let displayed = Box::pin(i_slint_core::Property::default());
        displayed.as_ref().set_binding(move || {
            editor_weak
                .unwrap()
                .global::<ui::Properties>()
                .invoke_editor_property_value_data("width".into())
        });
        let editor_weak = editor.as_weak();
        let missing = Box::pin(i_slint_core::Property::default());
        missing.as_ref().set_binding(move || {
            editor_weak
                .unwrap()
                .global::<ui::Properties>()
                .invoke_editor_property_value_data("test-absent-property".into())
        });
        assert_eq!(displayed.as_ref().get(), source_width);
        assert!(!missing.as_ref().get().value_resolved);
        assert!(overrides.lookup(&absent).is_some());
        assert!(overrides.interpreter_hook(&absent).is_none());
        assert!(missing.as_ref().get().code.is_empty());
        for (value, expected) in
            [(Some(Value::Number(87.0)), 87.0), (Some(Value::Number(92.0)), 92.0), (None, 0.0)]
        {
            overrides.set_override(&absent, value.clone());
            let actual = missing.as_ref().get();
            assert_eq!(actual.value_resolved, value.is_some());
            assert_eq!(actual.value_float, expected);
            assert_eq!(displayed.as_ref().get(), source_width);
        }
        overrides.set_override(&width, Some(Value::Number(75.0)));
        assert!(!displayed.as_ref().get().is_expression);
        assert_eq!(displayed.as_ref().get().value_float, 75.0);
        assert_eq!(
            properties_api.invoke_source_property_value_data("width".into(), Default::default()),
            source_width
        );
        select(offsets[1]);
        assert_eq!(displayed.as_ref().get().value_float, 60.0);
        select(offsets[0]);
        assert_eq!(displayed.as_ref().get().value_float, 75.0);
        preview::PREVIEW_STATE.with_borrow_mut(|state| state.reset_preview_overrides());
        assert_eq!(
            displayed.as_ref().get(),
            properties_api.invoke_source_property_value_data("width".into(), Default::default())
        );
        overrides.set_override(&width, Some(Value::Number(81.0)));
        assert_eq!(displayed.as_ref().get().value_float, 81.0);
        preview::tests::apply_availability_test_source(&editor, source, true);
        select(offsets[0]);
        assert_eq!(displayed.as_ref().get().value_float, 40.0);
        overrides.set_override(&hook_id("width"), Some(Value::Number(95.0)));
        assert_eq!(displayed.as_ref().get().value_float, 95.0);
        select(source.find("Window {").unwrap());
        api.set_selection(ui::Selection { highlight_index: -1, ..api.get_selection() });
        overrides.set_override(&hook_id("width"), Some(Value::Number(350.0)));
        assert_eq!(displayed.as_ref().get().value_float, 350.0);
        preview::PREVIEW_STATE.with_borrow_mut(|state| state.clear_preview());
        assert!(!displayed.as_ref().get().value_resolved);
        assert!(displayed.as_ref().get().code.is_empty());
    }

    #[test]
    fn runtime_property_values_are_independent_of_source_and_preserve_fallbacks() {
        use slint_interpreter::Value;
        let source = property_conversion_test(
            "export component Test { in property <length> test1: 2rem; }",
            0,
        );
        let resolved = super::runtime_property_value(Some(Value::Number(40.0)), source.clone());
        assert_eq!(source.value_float, 2.0);
        assert_eq!(resolved.value_float, 40.0);
        assert!(resolved.code.is_empty());
        assert_eq!(resolved.visual_items.row_count(), 0);
        let fallback = ui::PropertyValue {
            value_float: 12.0,
            value_int: 400,
            value_string: "Fallback".into(),
            value_bool: true,
            ..Default::default()
        };
        assert_eq!(super::runtime_property_value(None, fallback.clone()), fallback);
        for value in [Value::Number(0.0), Value::String("".into()), Value::Bool(false)] {
            let result = super::runtime_property_value(Some(value.clone()), fallback.clone());
            assert!(result.value_resolved);
            match value {
                Value::Number(_) => assert_eq!(result.value_float, 0.0),
                Value::String(_) => assert!(result.value_string.is_empty()),
                Value::Bool(_) => assert!(!result.value_bool),
                _ => unreachable!(),
            }
        }
        let alignment = super::runtime_property_value(
            Some(Value::EnumerationValue("TextHorizontalAlignment".into(), "right".into())),
            fallback,
        );
        assert_eq!(alignment.value_int, 4);
        let cursor = super::runtime_property_value(
            Some(Value::MouseCursorInner(i_slint_core::cursor::MouseCursorInner::BuiltIn(
                i_slint_core::items::BuiltInMouseCursor::Pointer,
            ))),
            Default::default(),
        );
        assert_eq!(cursor.value_type, ui::PropertyValueType::Enum);
        assert_eq!(cursor.value_string, "pointer");
    }

    #[test]
    fn runtime_properties_follow_selected_occurrence_and_font_defaults() {
        i_slint_backend_testing::init_no_event_loop();
        let code = r#"
export component Win inherits Window {
    width: 300px;
    height: 200px;
    default-font-family: "Test Family";
    default-font-size: 20px;
    default-font-weight: 600;
    in property <int> count: 2;
    Rectangle { width: 70px; height: 80px; }
    for index in count: Text {
        text: "Row";
        font-size: 2rem;
        color: index == 0 ? red : blue;
    }
}"#;
        let path = i_slint_compiler::source_path::SourcePath::new("/tmp/property-query.slint");
        let mut compiler = slint_interpreter::Compiler::default();
        compiler.set_overrides(
            i_slint_compiler::project_file::Overrides {
                debug_info: Some(true),
                ..Default::default()
            },
            i_slint_core::InternalToken,
        );
        compiler.compiler_configuration(i_slint_core::InternalToken).debug_hooks = true;
        let compiled = i_slint_compiler::poll_ready(compiler.build_from_source_path(
            Some(code.into()),
            path.clone(),
            i_slint_core::InternalToken,
        ));
        assert!(!compiled.has_errors(), "{:?}", compiled.diagnostics().collect::<Vec<_>>());
        let instance = compiled.components().next().unwrap().create().unwrap();
        let rectangle = instance
            .component_item(
                &i_slint_compiler::object_tree::ElementLocation {
                    path: path.clone(),
                    offset: (code.find("Rectangle {").unwrap() as u32).into(),
                },
                0,
                i_slint_core::InternalToken,
            )
            .unwrap();
        for (name, expected) in [("width", 70.0), ("height", 80.0)] {
            assert_eq!(
                super::runtime_property(&rectangle, name),
                Some(slint_interpreter::Value::Number(expected))
            );
        }
        drop(rectangle);
        let text = i_slint_compiler::object_tree::ElementLocation {
            path: path.clone(),
            offset: (code.find("Text {").unwrap() as u32).into(),
        };
        for (index, color) in
            [slint::Color::from_rgb_u8(255, 0, 0), slint::Color::from_rgb_u8(0, 0, 255)]
                .into_iter()
                .enumerate()
        {
            let item = instance.component_item(&text, index, i_slint_core::InternalToken).unwrap();
            assert_eq!(
                slint_interpreter::ComponentInstance::item_property(
                    &item,
                    "color",
                    i_slint_core::InternalToken
                ),
                Some(slint_interpreter::Value::Brush(color.into()))
            );
            let font = super::font_request(&item).unwrap();
            assert_eq!(font.family.as_deref(), Some("Test Family"));
            assert_eq!(font.pixel_size.unwrap().get(), 40.0);
            assert_eq!(font.weight, Some(600));
        }
        let current_instance = Rc::new(std::cell::RefCell::new(instance));
        let generation = Rc::pin(i_slint_core::Property::new(0));
        let lookups = Rc::new(std::cell::Cell::new(0));
        let cache = {
            let current_instance = current_instance.clone();
            let generation = generation.clone();
            let lookups = lookups.clone();
            let text = text.clone();
            super::selected_item_cache(move || {
                generation.as_ref().get();
                lookups.set(lookups.get() + 1);
                current_instance.borrow().component_item(&text, 1, i_slint_core::InternalToken)
            })
        };
        assert!(cache.as_ref().get().upgrade().is_some());
        assert!(cache.as_ref().get().upgrade().is_some());
        assert_eq!(lookups.get(), 1);
        current_instance
            .borrow()
            .set_property("count", slint_interpreter::Value::Number(1.0))
            .unwrap();
        assert!(cache.as_ref().get().upgrade().is_none());
        current_instance
            .borrow()
            .set_property("count", slint_interpreter::Value::Number(3.0))
            .unwrap();
        let item = cache.as_ref().get().upgrade().unwrap();
        assert_eq!(lookups.get(), 3);
        drop(item);
        let old_item = cache.as_ref().get();
        let compiled = i_slint_compiler::poll_ready(compiler.build_from_source_path(
            Some(code.replace("Test Family", "Next Family")),
            path,
            i_slint_core::InternalToken,
        ));
        assert!(!compiled.has_errors());
        *current_instance.borrow_mut() = compiled.components().next().unwrap().create().unwrap();
        generation.set(1);
        assert!(old_item.upgrade().is_none());
        let item = cache.as_ref().get().upgrade().unwrap();
        assert_eq!(super::font_request(&item).unwrap().family.as_deref(), Some("Next Family"));
        assert_eq!(lookups.get(), 4);
    }

    #[test]
    fn inspector_property_values() {
        use ui::PropertyValueType::*;

        #[rustfmt::skip]
        let cases = [
            // Source                                                                 Value type   Expression   Resolved
            ("<bool> test1: true",                                                    Boolean,     false,       true),
            ("<int> test1: 42",                                                       Integer,     false,       true),
            ("<float> test1: -42.5",                                                  Float,       false,       true),
            ("<length> test1: 100px",                                                 Float,       false,       true),
            ("<length> test1: 2cm",                                                   Float,       false,       true),
            ("<length> test1: 50px + 50px",                                           Float,       false,       true),
            ("<length> test1: root.width",                                            Float,       true,        true),
            ("<float> test1: root.scale-factor",                                      Float,       true,        false),
            (r#"<string> test1: "Hello""#,                                            String,      false,       true),
            (r#"<string> test1: "Hello" + " World""#,                                 String,      true,        true),
            ("<string> test1: root.title",                                            String,      true,        true),
            (r#"<string> test1: @tr("Hello")"#,                                       String,      false,       true),
            (r#"<string> test1: @tr("Hello {}", root.title)"#,                        String,      true,        true),
            ("<string> test1 <=> root.title",                                         String,      true,        true),
            ("<ImageFit> test1: ImageFit.cover",                                      Enum,        false,       true),
            ("<ImageFit> test1: cover",                                               Enum,        false,       true),
            ("<ImageFit> test1: root.preferred-fit",                                  Enum,        true,        true),
            ("<brush> test1: #ff0000",                                                Brush,       false,       true),
            ("<brush> test1: red",                                                    Brush,       false,       true),
            ("<brush> test1: Colors.red",                                             Brush,       false,       true),
            ("<brush> test1: bar.background",                                         Brush,       true,        true),
            ("<brush> test1: Theme.primary",                                          Brush,       true,        true),
            (r#"<image> test1: @image-url("icon.png")"#,                              Image,       false,       false),
            (r#"<image> test1: @image-url("a (1).png", nine-slice(1 2 3 4))"#,        Image,       false,       false),
            (r#"<image> test1: @image-url("a\").png")"#,                              Image,       false,       false),
            ("<image> test1: root.icon",                                              Image,       true,        false),
            ("<brush> test1: @linear-gradient(90deg, red, blue)",                     Brush,       false,       true),
            ("<brush> test1: @radial-gradient(circle, red, blue)",                    Brush,       false,       true),
            ("<brush> test1: @conic-gradient(red 0deg - 30deg, blue 330deg)",         Brush,       false,       true),
            ("<brush> test1: @conic-gradient(white 36deg, red 306deg)",               Brush,       false,       true),
            ("<brush> test1: @linear-gradient(90deg, root.accent, blue)",             Brush,       true,        true),
            ("<brush> test1: @linear-gradient(90deg, red 50% - 10%, blue 100%)",      Brush,       true,        true),
            ("<brush> test1: @linear-gradient(90deg, red 0% - 10%, blue 110%)",       Brush,       false,       true),
            ("<brush> test1: @linear-gradient(90deg, red, blue).darker(20%)",         Brush,       true,        true),
            ("<brush> test1: root.dark ? red : blue",                                 Brush,       true,        false),
            ("<brush> test1: root.dark ? @linear-gradient(90deg, red, blue) : blue",  Brush,       true,        false),
            ("<length> test1",                                                        Float,       false,       false),
        ];
        for (source, value_type, is_expression, value_resolved) in cases {
            let document = format!(
                r#"
                global Theme {{ out property <color> primary: red; }}
                export component Test inherits Rectangle {{
                    width: 100px;
                    in property <float> scale-factor;
                    in-out property <string> title: "Title";
                    in property <ImageFit> preferred-fit: cover;
                    in property <image> icon;
                    in property <color> accent: blue;
                    in property <bool> dark;
                    bar := Rectangle {{ background: red; }}
                    in-out property {source};
                }}
            "#
            );
            let value = property_conversion_test(&document, 2);
            if let Some((_, target)) = source.split_once(" <=> ") {
                assert_eq!(value.code, target);
            }
            assert_eq!(
                (value.value_type, value.is_expression, value.value_resolved),
                (value_type, is_expression, value_resolved),
                "{source}"
            );
        }
    }

    #[test]
    fn test_property_bool() {
        let result =
            property_conversion_test(r#"export component Test { in property <bool> test1; }"#, 0);

        assert_eq!(result.value_type, ui::PropertyValueType::Boolean);
        assert!(!result.is_expression);
        assert!(!result.value_bool);
        assert!(result.code.is_empty());

        let result = property_conversion_test(
            r#"export component Test { in property <bool> test1: true; }"#,
            0,
        );

        assert_eq!(result.value_type, ui::PropertyValueType::Boolean);
        assert!(!result.is_expression);
        assert!(result.value_bool);
        assert!(!result.code.is_empty());

        let result = property_conversion_test(
            r#"export component Test { in property <bool> test1: false; }"#,
            0,
        );
        assert_eq!(result.value_type, ui::PropertyValueType::Boolean);
        assert!(!result.is_expression);
        assert!(!result.value_bool);
        assert!(!result.code.is_empty());

        let result = property_conversion_test(
            r#"export component Test { in property <bool> test1: 1.1.round() == 1.1.floor(); }"#,
            0,
        );
        assert_eq!(result.value_type, ui::PropertyValueType::Boolean);
        assert!(result.is_expression);
        assert!(result.value_bool);
        assert!(!result.code.is_empty());
    }

    #[test]
    fn test_property_string() {
        let result =
            property_conversion_test(r#"export component Test { in property <string> test1; }"#, 0);
        assert_eq!(result.value_type, ui::PropertyValueType::String);
        assert!(!result.is_expression);
        assert!(!result.is_translatable);
        assert_eq!(result.tr_context, "");
        assert_eq!(result.tr_plural, "");
        assert!(!result.value_bool);
        assert!(result.code.is_empty());

        let result = property_conversion_test(
            r#"export component Test { in property <string> test1: ""; }"#,
            0,
        );
        assert_eq!(result.value_type, ui::PropertyValueType::String);
        assert!(!result.is_expression);
        assert!(!result.is_translatable);
        assert_eq!(result.tr_context, "");
        assert_eq!(result.tr_plural, "");
        assert!(!result.value_bool);
        assert!(!result.code.is_empty());

        let result = property_conversion_test(
            r#"export component Test { in property <string> test1: "string"; }"#,
            0,
        );
        assert_eq!(result.value_type, ui::PropertyValueType::String);
        assert!(!result.is_expression);
        assert!(!result.is_translatable);
        assert_eq!(result.tr_context, "");
        assert_eq!(result.tr_plural, "");
        assert!(!result.value_bool);
        assert!(!result.code.is_empty());

        let result = property_conversion_test(
            r#"export component Test { in property <string> test1: "" + "test"; }"#,
            0,
        );

        assert_eq!(result.value_type, ui::PropertyValueType::String);
        assert!(result.is_expression);
        assert!(!result.is_translatable);
        assert_eq!(result.tr_context, "");
        assert_eq!(result.tr_plural, "");
        assert!(!result.value_bool);
        assert!(!result.code.is_empty());
    }

    #[test]
    fn test_property_tr_string() {
        let result = property_conversion_test(
            r#"export component Test { in property <string> test1: @tr("Context" => "test"); }"#,
            0,
        );
        assert_eq!(result.value_type, ui::PropertyValueType::String);
        assert!(!result.is_expression);
        assert_eq!(result.value_string, "test");
        assert!(result.is_translatable);
        assert_eq!(result.tr_context, "Context");
        assert_eq!(result.tr_plural, "");
        assert!(!result.code.is_empty());

        let result = property_conversion_test(
            r#"export component Test {
    property <int> test: 42;
    in property <string> test1: @tr("{n} string" | "{n} strings" % test);
}"#,
            2,
        );
        assert_eq!(result.value_type, ui::PropertyValueType::String);
        assert!(!result.is_expression);
        assert!(result.is_translatable);
        assert_eq!(result.tr_context, "");
        assert_eq!(result.tr_plural, "{n} strings");
        assert_eq!(result.tr_plural_expression, "test");
        assert_eq!(result.value_string, "{n} string");
        assert!(!result.code.is_empty());

        let result = property_conversion_test(
            r#"export component Test {
    property <int> test: 42;
    in property <string> test1: @tr("{n} string" | "{n} strings" % self.test);
}"#,
            2,
        );
        assert_eq!(result.value_type, ui::PropertyValueType::String);
        assert!(!result.is_expression);
        assert!(result.is_translatable);
        assert_eq!(result.tr_context, "");
        assert_eq!(result.tr_plural, "{n} strings");
        assert_eq!(result.tr_plural_expression, "self.test");
        assert_eq!(result.value_string, "{n} string");
        assert!(!result.code.is_empty());

        // The text editor cannot preserve a numeric plural selector.
        let result = property_conversion_test(
            r#"export component Test { in property <string> test1: @tr("{n} string" | "{n} strings" % 15); }"#,
            0,
        );
        assert_eq!(result.value_type, ui::PropertyValueType::String);
        assert!(result.is_expression);
        assert!(!result.is_translatable);
        assert_eq!(result.tr_context, "");
        assert_eq!(result.tr_plural, "");
        assert_eq!(result.value_string, "15 strings");
        assert!(!result.code.is_empty());

        let result = property_conversion_test(
            r#"export component Test { in property <string> test1: @tr("width {}", self.width / 1px); }"#,
            0,
        );
        assert!(result.is_expression);
        assert!(!result.is_translatable);
        assert_eq!(result.tr_context, "");
        assert_eq!(result.tr_plural, "");
        assert_eq!(result.value_string, "width ");
        assert!(!result.code.is_empty());
    }

    #[test]
    fn test_property_enum() {
        let result = property_conversion_test(
            r#"export component Test { in property <ImageFit> test1: ImageFit.preserve; }"#,
            0,
        );
        assert_eq!(result.value_type, ui::PropertyValueType::Enum);
        assert!(!result.is_expression);
        assert_eq!(result.value_string, "ImageFit");
        assert_eq!(result.value_int, 3);
        assert_eq!(result.default_selection, 0);
        assert!(!result.is_translatable);

        assert_eq!(result.visual_items.row_count(), 4);

        let result = property_conversion_test(
            r#"export component Test { in property <ImageFit> test1: ImageFit   .    /* abc */ preserve; }"#,
            0,
        );
        assert_eq!(result.value_type, ui::PropertyValueType::Enum);
        assert!(!result.is_expression);
        assert_eq!(result.value_string, "ImageFit");
        assert_eq!(result.value_int, 3);
        assert_eq!(result.default_selection, 0);
        assert!(!result.is_translatable);

        assert_eq!(result.visual_items.row_count(), 4);

        let result = property_conversion_test(
            r#"export component Test { in property <ImageFit> test1: /* abc */ preserve; }"#,
            0,
        );
        assert_eq!(result.value_type, ui::PropertyValueType::Enum);
        assert!(!result.is_expression);
        assert_eq!(result.value_string, "ImageFit");
        assert_eq!(result.value_int, 3);
        assert_eq!(result.default_selection, 0);
        assert!(!result.is_translatable);

        assert_eq!(result.visual_items.row_count(), 4);

        let result = property_conversion_test(
            r#"enum Foobar { foo, bar }
export component Test { in property <Foobar> test1: Foobar.bar; }"#,
            1,
        );
        assert_eq!(result.value_type, ui::PropertyValueType::Enum);
        assert!(!result.is_expression);
        assert_eq!(result.value_string, "Foobar");
        assert_eq!(result.value_int, 1);
        assert_eq!(result.default_selection, 0);
        assert!(!result.is_translatable);

        assert_eq!(result.visual_items.row_count(), 2);
        assert_eq!(result.visual_items.row_data(0), Some(SharedString::from("foo")));
        assert_eq!(result.visual_items.row_data(1), Some(SharedString::from("bar")));

        let result = property_conversion_test(
            r#"enum Foobar { foo, bar }
export component Test { in property <Foobar> test1; }"#,
            1,
        );
        assert_eq!(result.value_type, ui::PropertyValueType::Enum);
        assert!(!result.is_expression);
        assert_eq!(result.value_string, "Foobar");
        assert_eq!(result.value_int, 0); // default
        assert_eq!(result.default_selection, 0);
        assert!(!result.is_translatable);

        assert_eq!(result.visual_items.row_count(), 2);
        assert_eq!(result.visual_items.row_data(0), Some(SharedString::from("foo")));
        assert_eq!(result.visual_items.row_data(1), Some(SharedString::from("bar")));
    }

    #[test]
    fn test_property_float() {
        let result =
            property_conversion_test(r#"export component Test { in property <float> test1; }"#, 0);
        assert_eq!(result.value_type, ui::PropertyValueType::Float);
        assert!(!result.is_expression);
        assert_eq!(result.value_float, 0.0);

        let result = property_conversion_test(
            r#"export component Test { in property <float> test1: 42.0; }"#,
            1,
        );
        assert_eq!(result.value_type, ui::PropertyValueType::Float);
        assert!(!result.is_expression);
        assert_eq!(result.value_float, 42.0);

        let result = property_conversion_test(
            r#"export component Test { in property <float> test1: +42.0; }"#,
            1,
        );
        assert_eq!(result.value_type, ui::PropertyValueType::Float);
        assert!(!result.is_expression);
        assert_eq!(result.value_float, 42.0);

        let result = property_conversion_test(
            r#"export component Test { in property <float> test1: -42.0; }"#,
            1,
        );
        assert_eq!(result.value_type, ui::PropertyValueType::Float);
        assert!(!result.is_expression);
        assert_eq!(result.value_float, -42.0);

        let result = property_conversion_test(
            r#"export component Test { in property <float> test1: 42.0 * 23.0; }"#,
            0,
        );
        assert!(!result.is_expression);
        assert_eq!(result.value_float, 966.0);
    }

    #[test]
    fn test_property_integer() {
        let result =
            property_conversion_test(r#"export component Test { in property <int> test1; }"#, 0);
        assert_eq!(result.value_type, ui::PropertyValueType::Integer);
        assert!(!result.is_expression);
        assert_eq!(result.value_int, 0);

        let result = property_conversion_test(
            r#"export component Test { in property <int> test1: 42; }"#,
            1,
        );
        assert_eq!(result.value_type, ui::PropertyValueType::Integer);
        assert!(!result.is_expression);
        assert_eq!(result.value_int, 42);

        let result = property_conversion_test(
            r#"export component Test { in property <int> test1: +42; }"#,
            1,
        );
        assert_eq!(result.value_type, ui::PropertyValueType::Integer);
        assert!(!result.is_expression);
        assert_eq!(result.value_int, 42);

        let result = property_conversion_test(
            r#"export component Test { in property <int> test1: -42; }"#,
            1,
        );
        assert_eq!(result.value_type, ui::PropertyValueType::Integer);
        assert!(!result.is_expression);
        assert_eq!(result.value_int, -42);

        let result = property_conversion_test(
            r#"export component Test { in property <int> test1: 42 * 23; }"#,
            0,
        );
        assert_eq!(result.value_type, ui::PropertyValueType::Integer);
        assert!(!result.is_expression);
        assert_eq!(result.value_int, 966);
    }

    #[test]
    fn test_property_color() {
        let result =
            property_conversion_test(r#"export component Test { in property <color> test1; }"#, 0);
        assert_eq!(result.value_type, ui::PropertyValueType::Color);
        assert!(!result.is_expression);
        assert_matches!(result.value_brush, slint::Brush::SolidColor(_));
        assert_eq!(result.display_string, "#00000000");
        assert!(result.value_string.is_empty());
        assert_eq!(result.value_brush.color().red(), 0);
        assert_eq!(result.value_brush.color().green(), 0);
        assert_eq!(result.value_brush.color().blue(), 0);
        assert_eq!(result.value_brush.color().alpha(), 0);

        let result = property_conversion_test(
            r#"export component Test { in property <color> test1: #10203040; }"#,
            1,
        );
        assert_eq!(result.value_type, ui::PropertyValueType::Color);
        assert!(!result.is_expression);
        assert_matches!(result.value_brush, slint::Brush::SolidColor(_));
        assert_eq!(result.display_string, "#10203040");
        assert!(result.value_string.is_empty());
        assert_eq!(result.value_brush.color().red(), 0x10);
        assert_eq!(result.value_brush.color().green(), 0x20);
        assert_eq!(result.value_brush.color().blue(), 0x30);
        assert_eq!(result.value_brush.color().alpha(), 0x40);

        let result = property_conversion_test(
            r#"export component Test { in property <color> test1: #10203040.darker(0.5); }"#,
            1,
        );
        assert_eq!(result.value_type, ui::PropertyValueType::Color);
        assert!(result.is_expression);

        let result = property_conversion_test(
            r#"export component Test { in property <color> test1: Colors.red; }"#,
            0,
        );
        assert_eq!(result.value_type, ui::PropertyValueType::Color);
        assert!(!result.is_expression);
        assert_matches!(result.value_brush, slint::Brush::SolidColor(_));
        assert_eq!(result.display_string, "Colors.red");
        assert_eq!(result.value_string, "Colors.red");
        assert_eq!(result.accessor_path, "Colors.red");
        assert_eq!(result.value_brush.color().red(), 0xff);
        assert_eq!(result.value_brush.color().green(), 0x00);
        assert_eq!(result.value_brush.color().blue(), 0x00);
        assert_eq!(result.value_brush.color().alpha(), 0xff);

        let result = property_conversion_test(
            r#"export component Test { in property <color> test1: red; }"#,
            0,
        );
        assert_eq!(result.value_type, ui::PropertyValueType::Color);
        assert!(!result.is_expression);
        assert_matches!(result.value_brush, slint::Brush::SolidColor(_));
        assert_eq!(result.value_string, "red");
        assert_eq!(result.accessor_path, "red");
        assert_eq!(result.value_brush.color().red(), 0xff);
        assert_eq!(result.value_brush.color().green(), 0x00);
        assert_eq!(result.value_brush.color().blue(), 0x00);
        assert_eq!(result.value_brush.color().alpha(), 0xff);

        let result = property_conversion_test(
            r#"global Foo {
                out property <color> red: blue;
            }
            export component Test { in property <color> test1: Foo.red; }"#,
            3,
        );
        assert_eq!(result.value_type, ui::PropertyValueType::Color);
        assert!(result.is_expression);
        assert_matches!(result.value_brush, slint::Brush::SolidColor(_));
        assert_eq!(result.value_string, "Foo.red");
        assert_eq!(result.accessor_path, "Foo.red");
        assert_eq!(result.value_brush.color().red(), 0x00);
        assert_eq!(result.value_brush.color().green(), 0x00);
        assert_eq!(result.value_brush.color().blue(), 0xff);
        assert_eq!(result.value_brush.color().alpha(), 0xff);

        let result = property_conversion_test(
            r#"struct Bar {
                foo: color,
            }
            global Foo {
                out property <Bar> s: { foo: Colors.blue };
            }
            export component Test { in property <color> test1: Foo.s.foo; }"#,
            6,
        );
        assert_eq!(result.value_type, ui::PropertyValueType::Color);
        assert!(result.is_expression);
        assert_matches!(result.value_brush, slint::Brush::SolidColor(_));
        assert_eq!(result.value_string, "Foo.s.foo");
        assert_eq!(result.value_brush.color().red(), 0x00);
        assert_eq!(result.value_brush.color().green(), 0x00);
        assert_eq!(result.value_brush.color().blue(), 0xff);
        assert_eq!(result.value_brush.color().alpha(), 0xff);

        let result = property_conversion_test(
            r#"struct Bar {
                bar: color,
            }
            struct Baz {
                baz: Bar,
            }
            global Foo {
                out property <Baz> s: { baz: { bar: Colors.blue } };
            }
            export component Test { in property <color> test1: Foo.s.baz.bar; }"#,
            9,
        );
        assert_eq!(result.value_type, ui::PropertyValueType::Color);
        assert!(result.is_expression);
        assert_matches!(result.value_brush, slint::Brush::SolidColor(_));
        assert_eq!(result.value_string, "Foo.s.baz.bar");
        assert_eq!(result.value_brush.color().red(), 0x00);
        assert_eq!(result.value_brush.color().green(), 0x00);
        assert_eq!(result.value_brush.color().blue(), 0xff);
        assert_eq!(result.value_brush.color().alpha(), 0xff);

        let result = property_conversion_test(
            r#"struct Bar {
                bar: color,
            }
            struct Baz {
                baz: Bar,
            }
            global Foo2 {
                out property <Baz> test: Foo.s;
            }
            global Foo {
                out property <Baz> s: { baz: { bar: Colors.blue } };
            }
            export component Test { in property <color> test1: Foo.s.baz.bar; }"#,
            12,
        );
        assert_eq!(result.value_type, ui::PropertyValueType::Color);
        assert!(result.is_expression);
        assert_matches!(result.value_brush, slint::Brush::SolidColor(_));
        assert_eq!(result.value_string, "Foo.s.baz.bar");
        assert_eq!(result.value_brush.color().red(), 0x00);
        assert_eq!(result.value_brush.color().green(), 0x00);
        assert_eq!(result.value_brush.color().blue(), 0xff);
        assert_eq!(result.value_brush.color().alpha(), 0xff);

        let result = property_conversion_test(
            r#"struct Bar {
                bar: color,
            }
            struct Baz {
                baz: Bar,
            }
            global Foo2 {
                in property <int> index;
                out property <Baz> test: index == 0 ? Foo.s : FooBar.s;
            }
            global Foo {
                out property <Baz> s: { baz: { bar: Colors.blue } };
            }
            global FooBar {
                out property <Baz> s: { baz: { bar: Colors.green } };
            }
            export component Test { in property <color> test1: Foo.s.baz.bar; }"#,
            16,
        );
        assert_eq!(result.value_type, ui::PropertyValueType::Color);
        assert!(result.is_expression);
        assert_matches!(result.value_brush, slint::Brush::SolidColor(_));
        assert_eq!(result.value_string, "Foo.s.baz.bar");
        assert_eq!(result.value_brush.color().red(), 0x00);
        assert_eq!(result.value_brush.color().green(), 0x00);
        assert_eq!(result.value_brush.color().blue(), 0xff);
        assert_eq!(result.value_brush.color().alpha(), 0xff);

        let result = property_conversion_test(
            r#"export component Test {
            in property <int> foo;
            in property <color> test1: foo == 0 ? red : blue;
            }"#,
            2,
        );
        assert!(result.is_expression);

        let result = property_conversion_test(
            r#"global Foo {
                in property <int> foo;
                out property <color> red: foo == 0 ? blue : red;
            }
            export component Test { in property <color> test1: Foo.red; }"#,
            4,
        );
        assert_eq!(result.value_type, ui::PropertyValueType::Color);
        assert!(result.is_expression);
        assert_matches!(result.value_brush, slint::Brush::SolidColor(_));
        assert_eq!(result.value_string, "Foo.red");
        assert!(!result.value_resolved);
        assert_eq!(result.value_brush.color(), slint::Color::default());

        let result = property_conversion_test(
            r#"struct Bar {
                foo: color,
            }
            global Foo {
                in property <int> foo;
                out property <Bar> s: foo == 0 ? { foo: Colors.blue } : { foo: Colors.red };
            }
            export component Test { in property <color> test1: Foo.s.foo; }"#,
            7,
        );
        assert_eq!(result.value_type, ui::PropertyValueType::Color);
        assert!(result.is_expression);
        assert_matches!(result.value_brush, slint::Brush::SolidColor(_));
        assert_eq!(result.value_string, "Foo.s.foo");
        assert!(!result.value_resolved);
        assert_eq!(result.value_brush.color(), slint::Color::default());

        let result = property_conversion_test(
            r#"struct Bar {
                bar: color,
            }
            struct Baz {
                baz: Bar,
            }
            global Foo {
                in property <int> foo;
                out property <Baz> s: foo == 0 ? { baz: { bar: Colors.blue } } : { baz: { bar: Colors.blue } };
            }
            export component Test { in property <color> test1: Foo.s.baz.bar; }"#,
            10,
        );
        assert_eq!(result.value_type, ui::PropertyValueType::Color);
        assert!(result.is_expression);
        assert_matches!(result.value_brush, slint::Brush::SolidColor(_));
        assert_eq!(result.value_string, "Foo.s.baz.bar");
        assert!(!result.value_resolved);
        assert_eq!(result.value_brush.color(), slint::Color::default());
    }

    #[test]
    fn test_property_brush() {
        use crate::preview::ui::GradientStop;
        let result =
            property_conversion_test(r#"export component Test { in property <brush> test1; }"#, 0);
        assert_eq!(result.value_type, ui::PropertyValueType::Brush);
        assert!(!result.is_expression);
        assert_matches!(result.value_brush, slint::Brush::SolidColor(_));
        assert_eq!(result.brush_kind, ui::BrushKind::Solid);
        assert_eq!(result.display_string, "#00000000");
        assert!(result.value_string.is_empty());
        assert_eq!(result.value_brush.color().red(), 0);
        assert_eq!(result.value_brush.color().green(), 0);
        assert_eq!(result.value_brush.color().blue(), 0);
        assert_eq!(result.value_brush.color().alpha(), 0);

        let result = property_conversion_test(
            r#"export component Test { in property <brush> test1: #10203040; }"#,
            1,
        );
        assert_eq!(result.value_type, ui::PropertyValueType::Brush);
        assert!(!result.is_expression);
        assert_eq!(result.brush_kind, ui::BrushKind::Solid);
        assert_matches!(result.value_brush, slint::Brush::SolidColor(_));
        assert_eq!(result.display_string, "#10203040");
        assert!(result.value_string.is_empty());
        assert_eq!(result.value_brush.color().red(), 0x10);
        assert_eq!(result.value_brush.color().green(), 0x20);
        assert_eq!(result.value_brush.color().blue(), 0x30);
        assert_eq!(result.value_brush.color().alpha(), 0x40);

        let result = property_conversion_test(
            r#"export component Test { in property <brush> test1: #10203040.darker(0.5); }"#,
            1,
        );
        assert_eq!(result.value_type, ui::PropertyValueType::Brush);
        assert!(result.is_expression);
        assert_eq!(result.brush_kind, ui::BrushKind::Solid);
        assert_matches!(result.value_brush, slint::Brush::SolidColor(_));
        assert_eq!(result.display_string, "#0b152040");
        assert!(result.value_string.is_empty());
        assert_eq!(result.value_brush.color().red(), 0x0b);
        assert_eq!(result.value_brush.color().green(), 0x15);
        assert_eq!(result.value_brush.color().blue(), 0x20);
        assert_eq!(result.value_brush.color().alpha(), 0x40);

        let result = property_conversion_test(
            r#"export component Test { in property <brush> test1: Colors.red; }"#,
            0,
        );
        assert_eq!(result.value_type, ui::PropertyValueType::Brush);
        assert!(!result.is_expression);
        assert_eq!(result.brush_kind, ui::BrushKind::Solid);
        assert_matches!(result.value_brush, slint::Brush::SolidColor(_));
        assert_eq!(result.display_string, "Colors.red");
        assert_eq!(result.value_string, "Colors.red");
        assert_eq!(result.accessor_path, "Colors.red");
        assert_eq!(result.value_brush.color().red(), 0xff);
        assert_eq!(result.value_brush.color().green(), 0);
        assert_eq!(result.value_brush.color().blue(), 0);
        assert_eq!(result.value_brush.color().alpha(), 0xff);

        let result = property_conversion_test(
            r#"export component Test { in property <brush> test1: @linear-gradient(90deg, #3f87a6 0%, #ebf8e1 50%, #f69d3c 100%); }"#,
            1,
        );
        assert_eq!(result.value_type, ui::PropertyValueType::Brush);
        assert!(!result.is_expression);
        assert_eq!(result.brush_kind, ui::BrushKind::Linear);

        for header in ["90deg in oklch", "in oklch 90deg", "in oklch"] {
            let result = property_conversion_test(
                &format!(
                    "export component Test {{ in property <brush> test1: @linear-gradient({header}, #f00 0%, #00f 100%); }}"
                ),
                1,
            );
            assert_eq!(result.value_type, ui::PropertyValueType::Brush, "{header}");
            assert!(!result.is_expression, "{header}");
            assert_eq!(result.brush_kind, ui::BrushKind::Linear, "{header}");
        }

        let result = property_conversion_test(
            r#"export component Test { in property <brush> test1: @radial-gradient(circle, #f00 0%, #0f0 50%, #00f 100%); }"#,
            1,
        );
        assert_eq!(result.value_type, ui::PropertyValueType::Brush);
        assert!(!result.is_expression);
        assert_eq!(result.brush_kind, ui::BrushKind::Radial);

        let result = property_conversion_test(
            r#"export component Test { in property <brush> test1: @radial-gradient(ellipse 40px 20px, #f00 0%, #00f 100%); }"#,
            1,
        );
        assert_eq!(result.brush_kind, ui::BrushKind::Radial);
        assert!(result.value_resolved);
        assert!(result.fill.radial_ellipse);
        assert_eq!((result.fill.radius, result.fill.radius_y), (40., 20.));

        let result = property_conversion_test(
            r#"export component Test { in property <brush> test1: @radial-gradient(ellipse 40px 40px, #f00 0%, #00f 100%); }"#,
            1,
        );
        assert_eq!(result.brush_kind, ui::BrushKind::Radial);
        assert!(result.value_resolved);
        assert!(result.fill.radial_ellipse);
        assert_eq!((result.fill.radius, result.fill.radius_y), (40., 40.));

        let result = property_conversion_test(
            r#"export component Test { in property <brush> test1: @radial-gradient(circle 0px, #f00 0%, #00f 100%); }"#,
            1,
        );
        assert!(result.value_resolved);
        assert!(result.fill.custom_radius);
        assert_eq!(result.fill.radius, 0.);

        let result = property_conversion_test(
            r#"global Foo {
                out property <brush> ellipse: @radial-gradient(ellipse, #f00 0%, #00f 100%);
            }
            export component Test { in property <brush> test1: Foo.ellipse; }"#,
            3,
        );
        assert_eq!(result.brush_kind, ui::BrushKind::Radial);
        assert!(result.value_resolved);
        assert!(result.fill.radial_ellipse);
        assert!(!result.fill.custom_radius);

        let result = property_conversion_test(
            r#"export component Test { in property <brush> test1: @linear-gradient(90deg, #3f87a6 0%, #ebf8e1 50% - 10%, #f69d3c 100%); }"#,
            1,
        );
        assert_eq!(result.value_type, ui::PropertyValueType::Brush);
        assert!(result.is_expression);
        assert_eq!(result.brush_kind, ui::BrushKind::Linear);

        let result = property_conversion_test(
            r#"export component Test { in property <brush> test1: @radial-gradient(circle, #f00 0%, #0f0 50% - 10%, #00f 100%); }"#,
            1,
        );
        assert_eq!(result.value_type, ui::PropertyValueType::Brush);
        assert!(result.is_expression);
        assert_eq!(result.brush_kind, ui::BrushKind::Radial);

        let result = property_conversion_test(
            r#"export component Test { in property <brush> test1: @conic-gradient(white 36deg, #239 126deg, red 306deg); }"#,
            1,
        );
        assert_eq!(result.value_type, ui::PropertyValueType::Brush);
        assert!(!result.is_expression);
        assert_eq!(result.brush_kind, ui::BrushKind::Conic);
        assert_eq!(
            result.gradient_stops.iter().collect::<Vec<_>>(),
            [
                GradientStop { color: slint::Color::from_rgb_u8(0xff, 0xff, 0xff,), position: 0.0 },
                GradientStop {
                    color: slint::Color::from_rgb_u8(0xff, 0xff, 0xff,),
                    position: 36.0 / 360.0
                },
                GradientStop {
                    color: slint::Color::from_rgb_u8(0x22, 0x33, 0x99),
                    position: 126.0 / 360.0
                },
                GradientStop {
                    color: slint::Color::from_rgb_u8(0xff, 0x00, 0x00),
                    position: 306.0 / 360.0
                },
                GradientStop {
                    color: slint::Color::from_rgb_u8(0xff, 0x00, 0x00),
                    position: 360.0 / 360.0
                },
            ]
        );
        assert_eq!(result.code, "@conic-gradient(white 36deg, #239 126deg, red 306deg)");
    }

    #[test]
    fn test_property_units() {
        let result =
            property_conversion_test(r#"export component Test { in property <length> test1; }"#, 0);

        assert_eq!(result.value_type, ui::PropertyValueType::Float);
        assert!(!result.is_expression);
        assert_eq!(result.value_int, 0);
        assert_eq!(
            result.visual_items.row_data(result.default_selection as usize),
            Some("px".into())
        );
        assert_eq!(result.visual_items.row_data(result.value_int as usize), Some("px".into()));
        let length_row_count = result.visual_items.row_count();
        assert!(length_row_count > 2);

        let result = property_conversion_test(
            r#"export component Test { in property <duration> test1: 25s; }"#,
            1,
        );

        assert_eq!(result.value_type, ui::PropertyValueType::Float);
        assert!(!result.is_expression);
        assert_eq!(result.value_float, 25.0);
        assert_eq!(
            result.visual_items.row_data(result.default_selection as usize),
            Some("ms".into())
        );
        assert_eq!(result.visual_items.row_data(result.value_int as usize), Some("s".into()));
        assert_eq!(result.visual_items.row_count(), 2); // ms, s

        let result = property_conversion_test(
            r#"export component Test { in property <physical-length> test1: 1.5phx; }"#,
            1,
        );

        assert_eq!(result.value_type, ui::PropertyValueType::Float);
        assert!(!result.is_expression);
        assert_eq!(result.value_float, 1.5);
        assert_eq!(
            result.visual_items.row_data(result.default_selection as usize),
            Some("phx".into())
        );
        assert_eq!(result.visual_items.row_data(result.value_int as usize), Some("phx".into()));
        assert!(result.visual_items.row_count() > 1); // More than just physical length

        let result = property_conversion_test(
            r#"export component Test { in property <relative-font-size> test1: 1.5rem; }"#,
            1,
        );

        assert_eq!(result.value_type, ui::PropertyValueType::Float);
        assert!(!result.is_expression);
        assert_eq!(result.value_float, 1.5);
        assert_eq!(
            result.visual_items.row_data(result.default_selection as usize),
            Some("rem".into())
        );
        assert_eq!(result.visual_items.row_data(result.value_int as usize), Some("rem".into()));
        assert!(result.visual_items.row_count() > 1); // More than just physical length

        let result = property_conversion_test(
            r#"export component Test { in property <angle> test1: 1.5turn + 1.3deg; }"#,
            0,
        );
        assert_eq!(result.value_float, 541.3);
        assert_eq!(result.visual_items.row_data(result.value_int as usize), Some("deg".into()));
        assert!(!result.is_expression);
    }

    #[test]
    fn inspector_boolean_source_defaults() {
        let source = r#"
import { Button, CheckBox, LineEdit, ProgressIndicator, ScrollView } from "std-widgets.slint";
export component Main inherits Window {
    Button { /*button*/ }
    CheckBox { /*checked*/ }
    LineEdit { /*read-only*/ }
    ProgressIndicator { /*indeterminate*/ }
    Text { /*font-italic*/ }
    ScrollView { /*mouse-drag-pan*/ }
    Flickable { /*flickable-drag-pan*/ }
    FocusScope { /*focus-scope*/ }
}"#;
        let (document_cache, url, _) = loaded_document_cache(source.into());
        for (marker, property_name, expected) in [
            ("button", "enabled", true),
            ("button", "checkable", false),
            ("checked", "checked", false),
            ("read-only", "read-only", false),
            ("indeterminate", "indeterminate", false),
            ("font-italic", "font-italic", false),
            ("mouse-drag-pan", "mouse-drag-pan-enabled", false),
            ("flickable-drag-pan", "mouse-drag-pan-enabled", true),
            ("focus-scope", "focus-on-click", true),
            ("focus-scope", "focus-on-tab-navigation", true),
        ] {
            let element = document_cache
                .element_at_offset(
                    &url,
                    (source.find(&format!("/*{marker}*/")).unwrap() as u32).into(),
                )
                .unwrap();
            let properties = properties::get_properties(&element, properties::LayoutKind::None);
            let property =
                properties.iter().find(|property| property.name == property_name).unwrap();
            let value =
                super::map_property_to_ui(&document_cache, &element.element, property, None).0;
            assert_eq!(value.value_type, ui::PropertyValueType::Boolean, "{property_name}");
            assert_eq!(value.value_bool, expected, "{property_name}");
        }
    }

    #[test]
    fn test_property_with_default_values() {
        let source = r#"
import { Button } from "std-widgets.slint";
component MyButton inherits Button {
    text: "Ok";
    in property <color> color: red;
    in property alias <=> self.xxx;
    property <length> xxx: 45cm;
}
export component X {
    MyButton {
        /*CURSOR*/
    }
}
        "#;

        let (dc, url, _diag) = loaded_document_cache(source.to_string());
        let element = dc
            .element_at_offset(&url, (source.find("/*CURSOR*/").expect("cursor") as u32).into())
            .unwrap();
        let pi = super::properties::get_properties(&element, super::properties::LayoutKind::None);

        let prop = pi.iter().find(|pi| pi.name == "visible").unwrap();
        let result = super::map_property_to_ui(&dc, &element.element, prop, None).0;
        assert_eq!(result.value_type, ui::PropertyValueType::Boolean);
        assert!(!result.is_expression);
        assert!(result.value_bool);

        let prop = pi.iter().find(|pi| pi.name == "enabled").unwrap();
        let result = super::map_property_to_ui(&dc, &element.element, prop, None).0;
        assert_eq!(result.value_type, ui::PropertyValueType::Boolean);
        assert!(!result.is_expression);
        assert!(result.value_bool);

        let prop = pi.iter().find(|pi| pi.name == "text").unwrap();
        let result = super::map_property_to_ui(&dc, &element.element, prop, None).0;
        assert_eq!(result.value_type, ui::PropertyValueType::String);
        assert!(!result.is_expression);
        assert_eq!(result.value_string, "Ok");

        let prop = pi.iter().find(|pi| pi.name == "alias").unwrap();
        let result = super::map_property_to_ui(&dc, &element.element, prop, None).0;
        assert_eq!(result.value_type, ui::PropertyValueType::Float);
        assert!(!result.is_expression);
        assert!(result.value_float >= 45.);
        assert_eq!(result.visual_items.row_data(result.value_int as usize).unwrap(), "px");

        let prop = pi.iter().find(|pi| pi.name == "color").unwrap();
        let result = super::map_property_to_ui(&dc, &element.element, prop, None).0;
        assert_eq!(result.value_type, ui::PropertyValueType::Color);
        assert!(!result.is_expression);
        assert_eq!(
            result.value_brush,
            slint::Brush::SolidColor(slint::Color::from_rgb_u8(255, 0, 0))
        );
    }

    #[test]
    fn test_property_with_default_values_loop() {
        let source = r#"
component Abc {
        // This should be an error, not a infinite loop/hang
        in property <length> some_loop <=> r.border-width;
        r:= Rectangle {
            property <length> some_loop <=> root.some_loop;
            border-width <=> some_loop;
        }
}
export component X {
    Abc {
        /*CURSOR*/
    }
}
        "#;

        let (dc, url, _diag) = loaded_document_cache(source.to_string());

        let element = dc
            .element_at_offset(&url, (source.find("/*CURSOR*/").expect("cursor") as u32).into())
            .unwrap();
        let pi = super::properties::get_properties(&element, super::properties::LayoutKind::None);

        let prop = pi.iter().find(|pi| pi.name == "visible").unwrap();
        let result = super::map_property_to_ui(&dc, &element.element, prop, None).0;

        assert_eq!(result.value_type, ui::PropertyValueType::Boolean);
        assert!(!result.is_expression);
        assert!(result.value_bool);
    }

    #[test]
    fn test_property_referencing_global() {
        let source = r#"
global Other {
    in-out property <brush> test: @linear-gradient(90deg, #0ff, #f0f, #ff0);
}
component Abc {
    in-out property <brush> local-test-brush: @linear-gradient(90deg, #0ff, #f0f, #ff0);
    in-out property <brush> test-brush1 <=> Other.test;
    in-out property <brush> test-brush2: Other.test;
    in-out property <brush> test-brush3: true ? Other.test : self.local-test-brush;
    /*CURSOR*/
}
        "#;

        let (dc, url, _diag) = loaded_document_cache(source.to_string());

        let element = dc
            .element_at_offset(&url, (source.find("/*CURSOR*/").expect("cursor") as u32).into())
            .unwrap();
        let pi = super::properties::get_properties(&element, super::properties::LayoutKind::None);

        let prop = pi.iter().find(|pi| pi.name == "local-test-brush").unwrap();
        let result = super::map_property_to_ui(&dc, &element.element, prop, None).0;
        assert_eq!(result.value_type, ui::PropertyValueType::Brush);
        assert!(!result.is_expression);
        assert_eq!(result.brush_kind, ui::BrushKind::Linear);

        let prop = pi.iter().find(|pi| pi.name == "test-brush1").unwrap();
        let result = super::map_property_to_ui(&dc, &element.element, prop, None).0;
        assert_eq!(result.value_type, ui::PropertyValueType::Brush);
        assert!(result.is_expression);
        assert_eq!(result.brush_kind, ui::BrushKind::Linear);

        let prop = pi.iter().find(|pi| pi.name == "test-brush2").unwrap();
        let result = super::map_property_to_ui(&dc, &element.element, prop, None).0;
        assert_eq!(result.value_type, ui::PropertyValueType::Brush);
        assert!(result.is_expression);
        assert_eq!(result.brush_kind, ui::BrushKind::Linear);

        let prop = pi.iter().find(|pi| pi.name == "test-brush3").unwrap();
        let result = super::map_property_to_ui(&dc, &element.element, prop, None).0;
        assert!(result.is_expression);
        assert_eq!(result.value_type, ui::PropertyValueType::Brush);
        assert_eq!(result.brush_kind, ui::BrushKind::Linear);
    }

    #[test]
    fn test_property_recursion() {
        let result = property_conversion_test(
            r#"export component Test { in property <int> test1 : test1 + 1; }"#,
            0,
        );

        assert_eq!(result.value_type, ui::PropertyValueType::Integer);
        assert!(result.is_expression);
        assert_eq!(result.value_int, 0);
        assert_eq!(result.code, "test1 + 1");

        let result = property_conversion_test(
            r#"export component Test {
                in property <int> test1: test2;
                in property <float> test2: test1;
            }"#,
            1,
        );

        assert_eq!(result.value_type, ui::PropertyValueType::Integer);
        assert!(result.is_expression);
        assert_eq!(result.value_int, 0);
        assert_eq!(result.code, "test2");
    }
}
