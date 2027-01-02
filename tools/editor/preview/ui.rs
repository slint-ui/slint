// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

// cSpell: ignore BBBX Sometype structurize
use std::collections::BTreeMap;
use std::{collections::HashMap, iter::once, rc::Rc};

use i_slint_compiler::object_tree::ElementLocation;
use i_slint_compiler::parser::TextRange;
use i_slint_compiler::source_path::SourcePath;
use i_slint_compiler::{expression_types, langtype};

use i_slint_core::DataTransfer;
use itertools::Itertools;
use slint::{
    ComponentHandle, LogicalPosition, LogicalSize, Model, ModelRc, SharedString, ToSharedString,
    VecModel,
};
use slint_interpreter::PlatformError;
use smol_str::SmolStr;

use crate::preview::{self, DragItem, SelectionNotification, preview_data, properties};
use i_slint_editor_preview::component_catalog::ComponentInformation;

fn fuzzy_filter_iter<Item: std::fmt::Debug>(
    input: &mut impl Iterator<Item = Item>,
    transformer: impl Fn(&Item) -> String,
    needle: &str,
) -> Vec<Item> {
    use nucleo_matcher::{Config, Matcher, pattern};

    let mut matcher = Matcher::new(Config::DEFAULT.match_paths());
    let pattern = pattern::Pattern::parse(
        needle,
        pattern::CaseMatching::Ignore,
        pattern::Normalization::Smart,
    );

    let mut all_matches = input
        .filter_map(|item| {
            let terms = [transformer(&item)];
            pattern.match_list(terms.iter(), &mut matcher).pop().map(|(_, value)| (value, item))
        })
        .collect::<Vec<_>>();

    all_matches.sort_by_key(|match_| std::cmp::Reverse(match_.0));

    let cut_off = {
        let lowest_value = all_matches.last().map(|(value, _)| *value).unwrap_or_default();
        let highest_value = all_matches.first().map(|(value, _)| *value).unwrap_or_default();

        if all_matches.len() < 10 {
            lowest_value
        } else {
            highest_value - (highest_value - lowest_value) / 2
        }
    };

    all_matches.drain(..).take_while(|(value, _)| *value >= cut_off).map(|(_, item)| item).collect()
}

mod brushes;
pub(super) use brushes::{fill_brush, fill_expression};
pub mod diagnostics;
pub(super) mod file_tree;
pub mod palette;
mod property_view;
pub mod search_model;

use slint_editor::component_support::{element_library, recent_fills};
pub use slint_editor::ui::*;

pub struct InspectorProperty {
    pub ty: langtype::Type,
    pub declaration: PropertyDeclaration,
}

pub type InspectorProperties = HashMap<SmolStr, InspectorProperty>;

pub fn create_ui() -> Result<EditorUi, PlatformError> {
    let ui = EditorUi::new()?;
    brushes::setup(&ui.global::<Properties>());
    let weak = ui.as_weak();
    ui.global::<Api>().on_window_active(move || {
        weak.upgrade()
            .is_some_and(|ui| i_slint_core::window::WindowInner::from_pub(ui.window()).active())
    });
    let cursors = std::cell::RefCell::new(HashMap::<i32, slint::Image>::new());
    ui.global::<EditorCursors>().on_rotation_image(move |angle| {
        let angle = angle.round().rem_euclid(360.0) as i32;
        cursors
            .borrow_mut()
            .entry(angle)
            .or_insert_with(|| {
                let svg =
                    include_str!("../ui/cursors/rotate.svg").replace("{angle}", &angle.to_string());
                let image = slint::Image::load_from_svg_data(svg.as_bytes())
                    .expect("valid rotation cursor SVG");
                // Match the fixed-pixel canvas pointer; native SVG cursors scale with the display.
                slint::Image::from_rgba8(image.to_rgba8().expect("rotation cursor pixels"))
            })
            .clone()
    });
    let resize_cursors = std::cell::RefCell::new(HashMap::<i32, slint::Image>::new());
    ui.global::<EditorCursors>().on_resize_image(move |angle| {
        let angle = angle.round().rem_euclid(180.0) as i32;
        resize_cursors
            .borrow_mut()
            .entry(angle)
            .or_insert_with(|| {
                let svg =
                    include_str!("../ui/cursors/resize.svg").replace("{angle}", &angle.to_string());
                let image = slint::Image::load_from_svg_data(svg.as_bytes())
                    .expect("valid resize cursor SVG");
                slint::Image::from_rgba8(image.to_rgba8().expect("resize cursor pixels"))
            })
            .clone()
    });
    let scrub_horizontal_cursor = {
        let image =
            slint::Image::load_from_svg_data(include_bytes!("../ui/cursors/scrub-horizontal.svg"))
                .expect("valid horizontal scrub cursor SVG");
        slint::Image::from_rgba8(image.to_rgba8().expect("horizontal scrub cursor pixels"))
    };
    ui.global::<EditorCursors>().on_scrub_horizontal_image(move || scrub_horizontal_cursor.clone());
    Ok(ui)
}

pub fn initialize_editor(
    editor_ui: &EditorUi,
    to_lsp: &Rc<dyn i_slint_editor_preview::PreviewToLsp>,
    style: &str,
) {
    let api = editor_ui.global::<Api>();
    let properties_api = editor_ui.global::<Properties>();
    let api_weak = <Api as slint::Global<'_, EditorUi>>::as_weak(&api);
    let properties_api_weak = <Properties as slint::Global<'_, EditorUi>>::as_weak(&properties_api);
    let hover = editor_ui.global::<Hover>();
    let project = editor_ui.global::<Project>();
    let project_weak = <Project as slint::Global<'_, EditorUi>>::as_weak(&project);

    // styles:
    let known_styles = once(&"native")
        .chain(i_slint_compiler::fileaccess::styles().iter())
        .filter(|s| s != &&"qt" || i_slint_backend_selector::HAS_NATIVE_STYLE)
        .cloned()
        .sorted()
        .collect::<Vec<_>>();
    let style = if known_styles.contains(&style) {
        style.to_string()
    } else {
        known_styles
            .iter()
            .find(|x| **x == "native")
            .or_else(|| known_styles.first())
            .map(|s| s.to_string())
            .unwrap_or_default()
    };

    let style_model = Rc::new({
        let model = VecModel::default();
        model.extend(known_styles.iter().map(|s| SharedString::from(*s)));
        assert!(model.row_count() > 1);
        model
    });

    let current_style_index =
        known_styles.iter().position(|&s| s == style.as_str()).unwrap_or(0) as i32;
    api.set_known_styles(style_model.into());
    api.set_current_style_index(current_style_index);

    element_library::setup(&api);
    api.on_add_new_component(super::add_new_component);
    api.on_rename_component(super::rename_component);
    api.on_style_changed(super::change_style);
    api.on_show_component(super::show_component);

    let lsp = to_lsp.clone();
    api.on_show_document(move |file, line, column| {
        use lsp_types::{Position, Range};
        let pos = Position::new((line as u32).saturating_sub(1), (column as u32).saturating_sub(1));
        if let Some(url) = SourcePath::new(file.as_str()).to_url() {
            lsp.ask_editor_to_show_document(url, Range::new(pos, pos), false).ok();
        }
    });
    api.on_show_document_offset_range(super::show_document_offset_range);
    api.on_show_preview_for(super::show_preview_for);
    api.on_reload_preview(super::reload_preview);
    api.on_unselect(|| super::element_selection::unselect_element(SelectionNotification::Now));
    api.on_reselect(super::element_selection::reselect_element);
    api.on_select_at(super::element_selection::select_element_at);
    hover.on_element_at(super::element_selection::hovered_element_at);
    hover.on_hovered_changed(super::hovered_element_changed);
    api.on_selection_stack_at(super::element_selection::selection_stack_at);
    api.on_filter_sort_selection_stack(super::element_selection::filter_sort_selection_stack);
    api.on_find_selected_selection_stack_frame(|stack| {
        stack.iter().find(|frame| frame.is_selected).unwrap_or_default()
    });
    api.on_select_element(|path, offset, x, y| {
        super::element_selection::select_element_at_source_code_position(
            ElementLocation {
                path: SourcePath::new(path.as_str()),
                offset: preview::TextSize::from(offset as u32),
            },
            Some(i_slint_core::lengths::LogicalPoint::new(x, y)),
            SelectionNotification::Now,
        );
    });
    api.on_select_behind(super::element_selection::select_element_behind);
    api.on_highlight_positions(super::element_selection::highlight_positions);
    super::snapping::setup(editor_ui);
    let lsp = to_lsp.clone();
    api.on_can_drop(super::can_drop_component);
    api.on_new_component_data(super::new_component_data);
    api.on_move_element_instance_data(|uri: SharedString, offset: i32| -> DataTransfer {
        let Ok(offset) = offset.try_into() else {
            return Default::default();
        };
        let mut transfer = DataTransfer::default();
        transfer.set_user_data(Rc::new(DragItem::MoveElementInstance { uri, offset }));
        transfer
    });
    api.on_drop(move |data: DataTransfer, x: f32, y: f32| {
        lsp.send_telemetry(&mut [(
            "type".to_string(),
            serde_json::to_value("component_dropped").unwrap(),
        )])
        .ok();
        super::drop_component(data, x, y)
    });
    let lsp = to_lsp.clone();
    api.on_drop_with_geometry(
        move |data: DataTransfer,
              hit_position: LogicalPosition,
              position: LogicalPosition,
              size: LogicalSize| {
            lsp.send_telemetry(&mut [(
                "type".to_string(),
                serde_json::to_value("component_dropped").unwrap(),
            )])
            .ok();
            super::drop_component_with_geometry(data, hit_position, position, size)
        },
    );
    api.on_selected_element_resize(super::resize_selected_element);
    api.on_persist_selected_element_geometry(super::persist_selected_element_geometry);
    api.on_selected_element_rotate(super::rotate_selected_element);
    api.on_selected_element_delete(super::delete_selected_element);
    api.on_selected_element_wrap_in_layout(super::wrap_selected_element_in_layout);
    api.on_root_geometry_to_parent_geometry(super::root_geometry_to_parent_geometry);
    api.on_selected_element_copy(|| {
        super::copy_selected_element();
    });
    api.on_selected_element_cut(super::cut_selected_element);
    api.on_paste_element(super::paste_element);
    api.on_override_selected_element_geometry(super::override_selected_element_geometry);
    api.on_override_selected_element_rotation(super::override_selected_element_rotation);
    api.on_override_selected_element_border_radius(super::override_selected_element_border_radius);
    api.on_persist_selected_element_border_radius(super::persist_selected_element_border_radius);

    properties_api.on_inspector_preview(super::inspector::preview_property);
    properties_api.on_inspector_preview_code(super::inspector::preview_code_property);
    properties_api.on_inspector_commit(super::inspector::commit_properties);
    properties_api.on_inspector_cancel(super::inspector::cancel);
    let editor_weak = editor_ui.as_weak();
    properties_api.on_dismiss_fill_picker(move |position, button| {
        let Some(editor) = editor_weak.upgrade() else { return };
        editor.global::<FillSession>().invoke_close_picker(true, false);
        let editor_weak = editor.as_weak();
        // Dispatch after the dismissing TouchArea releases its pointer grab.
        slint::Timer::single_shot(std::time::Duration::ZERO, move || {
            if let Some(editor) = editor_weak.upgrade() {
                editor.window().dispatch_event(slint::platform::WindowEvent::PointerPressed {
                    position,
                    button,
                });
            }
        });
    });
    properties_api.on_test_code_binding(super::test_code_binding);
    properties_api.on_set_code_binding(super::set_code_binding);
    properties_api.on_set_code_bindings(|url, version, offset, bindings| {
        super::set_code_bindings(url, version, offset, bindings.iter())
    });
    api.on_normalize_element_id(super::normalize_element_id);
    api.on_normalized_element_id_cursor(super::normalized_element_id_cursor);
    api.on_set_element_id(super::set_element_id);
    properties_api.on_string_is_single_line(|value| !value.contains('\n') && !value.contains('\r'));
    properties_api.on_property_declaration_ranges(super::property_declaration_ranges);
    let open_api_weak = api_weak.clone();
    properties_api.on_open_in_code_editor(move |property_name| {
        let Some(api) = open_api_weak.upgrade() else {
            return;
        };
        super::open_in_code_editor(
            api.get_current_element().source_uri,
            super::property_declaration_ranges(property_name).defined_at.expression_range.start,
        );
    });
    property_view::setup(editor_ui, &api);
    super::inline_text_edit::setup(editor_ui);
    let property_value_api_weak = properties_api_weak.clone();
    properties_api.on_source_property_value(move |property_name, fallback| {
        let Some(properties_api) = property_value_api_weak.upgrade() else {
            return fallback;
        };

        source_property_value(&properties_api, property_name, fallback)
    });
    properties_api.on_enum_options(enum_options);
    properties_api.on_combo_option_index(combo_option_index);
    properties_api.on_combo_option_values(|options| {
        Rc::new(slint::MapModel::new(options, |option| option.value)).into()
    });
    super::project_file::setup(editor_ui);
    properties_api.on_image_source_file_name(file_tree::image_source_file_name);
    let editor_weak = editor_ui.as_weak();
    properties_api.on_choose_image_file(move |source_uri| {
        let window = editor_weak.upgrade().map(|editor| editor.window().window_handle());
        file_tree::choose_image_file(source_uri.as_str(), window)
    });
    let editor_weak = editor_ui.as_weak();
    api.on_open_file_manager(move |path| {
        if let Some(editor) = editor_weak.upgrade() {
            file_tree::open_file_manager(std::path::Path::new(path.as_str()), editor.window());
        }
    });

    api.on_get_property_value(get_property_value);
    api.on_get_property_value_table(get_property_value_table);
    api.on_set_property_value_table(set_property_value_table);
    api.on_insert_row_into_value_table(insert_row_into_value_table);
    api.on_remove_row_from_value_table(remove_row_from_value_table);

    let lsp = to_lsp.clone();
    api.on_set_json_preview_data(move |container, property_name, json_string, send_telemetry| {
        if send_telemetry {
            lsp.send_telemetry(&mut [(
                "type".to_string(),
                serde_json::to_value("data_json_changed").unwrap(),
            )])
            .ok();
        }
        set_json_preview_data(container, property_name, json_string)
    });

    properties_api.on_string_to_code(convert_simple_string);

    diagnostics::setup(&editor_ui.global::<Diagnostics>());
    palette::setup(&properties_api);
    let file_tree_controller = file_tree::setup(&api, api_weak.clone(), &project, project_weak);
    preview::set_file_tree_controller(file_tree_controller);
    recent_fills::setup(&properties_api, properties_api_weak.clone());
    super::outline::setup(&api, api_weak.clone());
    super::undo_redo::setup(&api);

    #[cfg(all(not(target_arch = "wasm32"), feature = "preview-remote"))]
    super::remote::setup(&api, api_weak, to_lsp);

    #[cfg(target_vendor = "apple")]
    api.set_control_key_name("command".into());

    #[cfg(target_family = "wasm")]
    if web_sys::window()
        .and_then(|window| window.navigator().platform().ok())
        .map_or(false, |platform| platform.to_ascii_lowercase().contains("mac"))
    {
        api.set_control_key_name("command".into());
    }
}

pub fn ui_set_uses_widgets(api: &Api<'_>, uses_widgets: bool) {
    api.set_uses_widgets(uses_widgets);
}

pub fn set_preview_default_fonts(api: &Api<'_>, instance: &slint_interpreter::ComponentInstance) {
    let item =
        i_slint_core::items::ItemRc::new_root(instance.as_item_tree(i_slint_core::InternalToken));
    let font = i_slint_core::items::WindowItem::resolved_font_request(
        &item,
        SharedString::default(),
        0,
        i_slint_core::lengths::LogicalLength::default(),
        i_slint_core::lengths::LogicalLength::default(),
        false,
    );
    api.set_preview_default_font_family(font.family.unwrap_or_default());
    api.set_preview_default_font_size(
        font.pixel_size.unwrap_or(i_slint_core::textlayout::DEFAULT_FONT_SIZE).get(),
    );
    api.set_preview_default_font_weight(font.weight.unwrap_or_default());
}

pub fn ui_set_project_components(api: &Api<'_>, known_components: &[ComponentInformation]) {
    let mut files: BTreeMap<String, Vec<ElementLibraryEntry>> = BTreeMap::new();
    for component in known_components {
        if component.is_builtin
            || component.is_std_widget
            || component.is_global
            || component.is_interface
        {
            continue;
        }
        let Some(position) = &component.defined_at else {
            continue;
        };
        if position.url().path().starts_with("/@") {
            continue;
        }
        files.entry(SourcePath::from_url(position.url()).to_string()).or_default().push(
            ElementLibraryEntry {
                label: component.name.as_str().into(),
                kind: ElementKind::Component,
                source_uri: position.url().as_str().into(),
            },
        );
    }
    let common_directory =
        i_slint_editor_preview::util::common_directory(files.keys().map(String::as_str));
    let groups = files
        .into_iter()
        .map(|(path, mut entries)| {
            entries.sort_by(|a, b| a.label.cmp(&b.label));
            ElementLibraryGroup {
                section: ElementLibrarySection::Project,
                label: path.strip_prefix(&common_directory).unwrap_or(&path).into(),
                entries: Rc::new(VecModel::from(entries)).into(),
            }
        })
        .collect::<Vec<_>>();
    api.set_project_element_library(Rc::new(VecModel::from(groups)).into());
}

fn to_ui_range(r: TextRange) -> Option<Range> {
    Some(Range {
        start: i32::try_from(u32::from(r.start())).ok()?,
        end: i32::try_from(u32::from(r.end())).ok()?,
    })
}

pub(super) fn convert_simple_string(input: SharedString) -> SharedString {
    slint::format!("\"{}\"", str::escape_debug(input.as_ref()))
}

fn unit_model(units: &[expression_types::WrittenUnit]) -> ModelRc<SharedString> {
    Rc::new(VecModel::from(
        units.iter().map(|u| u.to_string().into()).collect::<Vec<SharedString>>(),
    ))
    .into()
}

fn is_equal_value(c: &PropertyValue, n: &PropertyValue) -> bool {
    c.code == n.code
        && c.is_expression == n.is_expression
        && c.value_type == n.value_type
        && c.value_resolved == n.value_resolved
        && c.value_brush == n.value_brush
}

fn is_equal_property(c: &PropertyInformation, n: &PropertyInformation) -> bool {
    c.name == n.name && c.type_name == n.type_name && is_equal_value(&c.value, &n.value)
}

fn is_equal_element(c: &ElementInformation, n: &ElementInformation) -> bool {
    c.id == n.id
        && c.type_name == n.type_name
        && c.builtin_type_name == n.builtin_type_name
        && c.source_uri == n.source_uri
        && c.offset == n.offset
}

fn update_grouped_properties(
    cvg: &VecModel<PropertyInformation>,
    nvg: &VecModel<PropertyInformation>,
) {
    enum Op {
        Insert((usize, usize)),
        Copy((usize, usize)),
        PushBack(usize),
        Remove(usize),
    }

    let mut to_do = Vec::new();

    let mut c_it = cvg.iter();
    let mut n_it = nvg.iter();

    let mut cp = c_it.next();
    let mut np = n_it.next();

    let mut c_index = 0_usize;
    let mut n_index = 0_usize;

    loop {
        match (cp.as_ref(), np.as_ref()) {
            (None, None) => break,
            (Some(_), None) => {
                to_do.push(Op::Remove(c_index));
                cp = c_it.next();
            }
            (Some(c), Some(n)) => match c.name.cmp(&n.name) {
                std::cmp::Ordering::Less => {
                    to_do.push(Op::Remove(c_index));
                    cp = c_it.next();
                }
                std::cmp::Ordering::Equal => {
                    if !is_equal_property(c, n) {
                        to_do.push(Op::Copy((c_index, n_index)));
                    }
                    c_index += 1;
                    n_index += 1;
                    cp = c_it.next();
                    np = n_it.next();
                }
                std::cmp::Ordering::Greater => {
                    to_do.push(Op::Insert((c_index, n_index)));
                    c_index += 1;
                    n_index += 1;
                    np = n_it.next();
                }
            },
            (None, Some(_)) => {
                to_do.push(Op::PushBack(n_index));
                n_index += 1;
                np = n_it.next();
            }
        }
    }

    for op in &to_do {
        match op {
            Op::Insert((c, n)) => {
                cvg.insert(*c, nvg.row_data(*n).unwrap());
            }
            Op::Copy((c, n)) => {
                cvg.set_row_data(*c, nvg.row_data(*n).unwrap());
            }
            Op::PushBack(n) => {
                cvg.push(nvg.row_data(*n).unwrap());
            }
            Op::Remove(c) => {
                cvg.remove(*c);
            }
        }
    }
}

fn get_value<T: Sized + std::convert::TryFrom<slint_interpreter::Value> + std::default::Default>(
    v: &Option<slint_interpreter::Value>,
) -> T {
    v.clone().and_then(|v| v.try_into().ok()).unwrap_or_default()
}

fn get_code(v: &Option<slint_interpreter::Value>) -> SharedString {
    v.as_ref()
        .and_then(|v| slint_interpreter::json::value_to_json(v).ok())
        .and_then(|j| serde_json::to_string_pretty(&j).ok())
        .unwrap_or_default()
        .into()
}

#[derive(Default, Debug)]
struct ValueMapping {
    name_prefix: SharedString,
    is_too_complex: bool,
    is_array: bool,
    is_struct: bool,
    headers: Vec<SharedString>,
    current_values: Vec<PropertyValue>,
    array_values: Vec<Vec<PropertyValue>>,
    code_value: PropertyValue,
}

fn map_value_and_type(
    ty: &langtype::Type,
    value: &Option<slint_interpreter::Value>,
    mapping: &mut ValueMapping,
) {
    fn map_color(
        mapping: &mut ValueMapping,
        color: slint::Color,
        value_type: PropertyValueType,
        code: SharedString,
        value_resolved: bool,
    ) {
        let color_string = brushes::color_to_string(color);
        mapping.headers.push(mapping.name_prefix.clone());
        mapping.current_values.push(PropertyValue {
            value_type,
            value_resolved,
            display_string: color_string.clone(),
            brush_kind: BrushKind::Solid,
            value_brush: slint::Brush::SolidColor(color),
            gradient_stops: Rc::new(VecModel::from(vec![GradientStop { color, position: 0.5 }]))
                .into(),
            code,
            accessor_path: mapping.name_prefix.clone(),
            ..Default::default()
        });
    }
    use i_slint_compiler::expression_types::WrittenUnit;
    use langtype::Type;

    match ty {
        Type::Float32 => {
            mapping.headers.push(mapping.name_prefix.clone());
            mapping.current_values.push(PropertyValue {
                display_string: get_value::<f32>(value).to_shared_string(),
                value_type: PropertyValueType::Float,
                value_float: get_value::<f32>(value),
                code: get_code(value),
                accessor_path: mapping.name_prefix.clone(),
                ..Default::default()
            });
        }

        Type::Int32 => {
            mapping.headers.push(mapping.name_prefix.clone());
            mapping.current_values.push(PropertyValue {
                display_string: get_value::<i32>(value).to_shared_string(),
                value_type: PropertyValueType::Integer,
                value_int: get_value::<i32>(value),
                code: get_code(value),
                accessor_path: mapping.name_prefix.clone(),
                ..Default::default()
            });
        }
        Type::Duration => {
            mapping.headers.push(mapping.name_prefix.clone());
            mapping.current_values.push(PropertyValue {
                display_string: slint::format!("{}{}", get_value::<f32>(value), WrittenUnit::Ms),
                value_type: PropertyValueType::Float,
                value_float: get_value::<f32>(value),
                visual_items: unit_model(&[WrittenUnit::S, WrittenUnit::Ms]),
                value_int: 1,
                code: get_code(value),
                default_selection: 1,
                accessor_path: mapping.name_prefix.clone(),
                ..Default::default()
            });
        }
        Type::PhysicalLength => {
            mapping.headers.push(mapping.name_prefix.clone());
            mapping.current_values.push(PropertyValue {
                display_string: slint::format!("{}{}", get_value::<f32>(value), WrittenUnit::Phx),
                value_type: PropertyValueType::Float,
                value_float: get_value::<f32>(value),
                visual_items: unit_model(&[
                    WrittenUnit::Px,
                    WrittenUnit::Cm,
                    WrittenUnit::Mm,
                    WrittenUnit::In,
                    WrittenUnit::Pt,
                    WrittenUnit::Phx,
                    WrittenUnit::Rem,
                ]),
                value_int: 5,
                code: get_code(value),
                default_selection: 5,
                accessor_path: mapping.name_prefix.clone(),
                ..Default::default()
            });
        }
        Type::LogicalLength => {
            mapping.headers.push(mapping.name_prefix.clone());
            mapping.current_values.push(PropertyValue {
                display_string: slint::format!("{}{}", get_value::<f32>(value), WrittenUnit::Px),
                value_type: PropertyValueType::Float,
                value_float: get_value::<f32>(value),
                visual_items: unit_model(&[
                    WrittenUnit::Px,
                    WrittenUnit::Cm,
                    WrittenUnit::Mm,
                    WrittenUnit::In,
                    WrittenUnit::Pt,
                    WrittenUnit::Phx,
                    WrittenUnit::Rem,
                ]),
                value_int: 0,
                code: get_code(value),
                default_selection: 0,
                accessor_path: mapping.name_prefix.clone(),
                ..Default::default()
            });
        }
        Type::Rem => {
            mapping.headers.push(mapping.name_prefix.clone());
            mapping.current_values.push(PropertyValue {
                display_string: slint::format!("{}{}", get_value::<f32>(value), WrittenUnit::Rem),
                value_type: PropertyValueType::Float,
                value_float: get_value::<f32>(value),
                visual_items: unit_model(&[
                    WrittenUnit::Px,
                    WrittenUnit::Cm,
                    WrittenUnit::Mm,
                    WrittenUnit::In,
                    WrittenUnit::Pt,
                    WrittenUnit::Phx,
                    WrittenUnit::Rem,
                ]),
                value_int: 6,
                code: get_code(value),
                default_selection: 6,
                accessor_path: mapping.name_prefix.clone(),
                ..Default::default()
            });
        }
        Type::Angle => {
            mapping.headers.push(mapping.name_prefix.clone());
            mapping.current_values.push(PropertyValue {
                display_string: slint::format!("{}{}", get_value::<f32>(value), WrittenUnit::Deg),
                value_type: PropertyValueType::Float,
                value_float: get_value::<f32>(value),
                visual_items: unit_model(&[
                    WrittenUnit::Deg,
                    WrittenUnit::Grad,
                    WrittenUnit::Turn,
                    WrittenUnit::Rad,
                ]),
                value_int: 0,
                code: get_code(value),
                default_selection: 0,
                accessor_path: mapping.name_prefix.clone(),
                ..Default::default()
            });
        }
        Type::Percent => {
            mapping.headers.push(mapping.name_prefix.clone());
            mapping.current_values.push(PropertyValue {
                display_string: slint::format!(
                    "{}{}",
                    get_value::<f32>(value),
                    WrittenUnit::Percent
                ),
                value_type: PropertyValueType::Float,
                value_float: get_value::<f32>(value),
                visual_items: unit_model(&[WrittenUnit::Percent]),
                value_int: 0,
                code: get_code(value),
                default_selection: 0,
                accessor_path: mapping.name_prefix.clone(),
                ..Default::default()
            });
        }
        Type::String => {
            mapping.headers.push(mapping.name_prefix.clone());
            mapping.current_values.push(PropertyValue {
                display_string: slint::format!("\"{}\"", get_value::<SharedString>(value)),
                value_type: PropertyValueType::String,
                value_string: get_value::<SharedString>(value),
                code: get_code(value),
                accessor_path: mapping.name_prefix.clone(),
                ..Default::default()
            });
        }
        Type::Color => {
            map_color(
                mapping,
                get_value::<slint::Color>(value),
                PropertyValueType::Color,
                get_code(value),
                value.is_some(),
            );
        }
        Type::Brush => {
            let brush = get_value::<slint::Brush>(value);
            match brush {
                slint::Brush::SolidColor(c) => map_color(
                    mapping,
                    c,
                    PropertyValueType::Brush,
                    get_code(value),
                    value.is_some(),
                ),
                slint::Brush::LinearGradient(lg) => {
                    mapping.headers.push(mapping.name_prefix.clone());
                    mapping.current_values.push(PropertyValue {
                        display_string: SharedString::from("Linear Gradient"),
                        value_type: PropertyValueType::Brush,
                        value_resolved: value.is_some(),
                        brush_kind: BrushKind::Linear,
                        value_float: lg.angle(),
                        value_brush: slint::Brush::LinearGradient(lg.clone()),
                        gradient_stops: Rc::new(VecModel::from(
                            lg.stops()
                                .map(|gs| GradientStop { color: gs.color, position: gs.position })
                                .collect::<Vec<_>>(),
                        ))
                        .into(),
                        accessor_path: mapping.name_prefix.clone(),
                        code: get_code(value),
                        ..Default::default()
                    });
                }
                slint::Brush::RadialGradient(rg) => {
                    mapping.headers.push(mapping.name_prefix.clone());
                    mapping.current_values.push(PropertyValue {
                        display_string: SharedString::from("Radial Gradient"),
                        value_type: PropertyValueType::Brush,
                        value_resolved: value.is_some(),
                        brush_kind: BrushKind::Radial,
                        value_brush: slint::Brush::RadialGradient(rg.clone()),
                        gradient_stops: Rc::new(VecModel::from(
                            rg.stops()
                                .map(|gs| GradientStop { color: gs.color, position: gs.position })
                                .collect::<Vec<_>>(),
                        ))
                        .into(),
                        accessor_path: mapping.name_prefix.clone(),
                        code: get_code(value),
                        ..Default::default()
                    });
                }
                slint::Brush::ConicGradient(cg) => {
                    mapping.headers.push(mapping.name_prefix.clone());
                    mapping.current_values.push(PropertyValue {
                        display_string: SharedString::from("Conic Gradient"),
                        value_type: PropertyValueType::Brush,
                        value_resolved: value.is_some(),
                        brush_kind: BrushKind::Conic,
                        value_brush: slint::Brush::ConicGradient(cg.clone()),
                        gradient_stops: Rc::new(VecModel::from(
                            cg.stops()
                                .map(|gs| GradientStop { color: gs.color, position: gs.position })
                                .collect::<Vec<_>>(),
                        ))
                        .into(),
                        accessor_path: mapping.name_prefix.clone(),
                        code: get_code(value),
                        ..Default::default()
                    });
                }
                _ => {
                    mapping.headers.push(mapping.name_prefix.clone());
                    mapping.current_values.push(PropertyValue {
                        display_string: SharedString::from("Unknown Brush"),
                        is_expression: true,
                        value_type: PropertyValueType::Unknown,
                        value_resolved: false,
                        value_string: SharedString::from("???"),
                        accessor_path: mapping.name_prefix.clone(),
                        code: get_code(value),
                        ..Default::default()
                    });
                }
            }
        }
        Type::Bool => {
            mapping.headers.push(mapping.name_prefix.clone());
            mapping.current_values.push(PropertyValue {
                display_string: get_value::<bool>(value).to_shared_string(),
                value_type: PropertyValueType::Boolean,
                value_bool: get_value::<bool>(value),
                accessor_path: mapping.name_prefix.clone(),
                code: get_code(value),
                ..Default::default()
            });
        }
        Type::Enumeration(enumeration) => {
            let selected_value = match &value {
                Some(slint_interpreter::Value::EnumerationValue(_, k)) => enumeration
                    .values
                    .iter()
                    .position(|v| v.as_str() == k)
                    .unwrap_or(enumeration.default_value),
                _ => enumeration.default_value,
            };

            mapping.headers.push(mapping.name_prefix.clone());
            mapping.current_values.push(PropertyValue {
                display_string: slint::format!(
                    "{}.{}",
                    enumeration.name,
                    enumeration.values[selected_value]
                ),
                value_type: PropertyValueType::Enum,
                value_string: enumeration.name.as_str().into(),
                is_builtin_enum: enumeration.node.is_none(),
                default_selection: i32::try_from(enumeration.default_value).unwrap_or_default(),
                value_int: i32::try_from(selected_value).unwrap_or_default(),
                visual_items: Rc::new(VecModel::from(
                    enumeration
                        .values
                        .iter()
                        .map(|s| SharedString::from(s.as_str()))
                        .collect::<Vec<_>>(),
                ))
                .into(),
                accessor_path: mapping.name_prefix.clone(),
                code: get_code(value),
                ..Default::default()
            });
        }
        Type::Array(array_ty) => {
            mapping.is_array = true;

            let model = get_value::<ModelRc<slint_interpreter::Value>>(value);

            for (idx, sub_value) in model.iter().enumerate() {
                let mut sub_mapping =
                    ValueMapping { name_prefix: mapping.name_prefix.clone(), ..Default::default() };
                map_value_and_type(array_ty, &Some(sub_value), &mut sub_mapping);

                mapping.is_too_complex = mapping.is_too_complex || sub_mapping.is_too_complex;

                if sub_mapping.is_too_complex {
                    if idx == 0 {
                        mapping.headers.push(mapping.name_prefix.clone());
                    }
                    mapping.array_values.push(vec![std::mem::take(&mut sub_mapping.code_value)]);
                } else {
                    if idx == 0 {
                        mapping.headers.extend_from_slice(&sub_mapping.headers);
                    }
                    mapping.array_values.push(std::mem::take(&mut sub_mapping.array_values[0]));
                }
            }
        }
        Type::Struct(s) => {
            mapping.is_struct = true;

            let struct_data = get_value::<slint_interpreter::Struct>(value);

            for (field, field_ty) in s.fields.iter() {
                let field = field.to_string();
                let mut sub_mapping = ValueMapping::default();
                let header_name = if mapping.name_prefix.is_empty() {
                    field.clone().into()
                } else {
                    slint::format!("{}.{field}", mapping.name_prefix)
                };
                sub_mapping.name_prefix = header_name.clone();

                map_value_and_type(
                    field_ty,
                    &struct_data.get_field(&field).cloned(),
                    &mut sub_mapping,
                );

                mapping.is_too_complex = mapping.is_too_complex || sub_mapping.is_too_complex;

                if sub_mapping.is_too_complex {
                    mapping.headers.push(mapping.name_prefix.clone());
                    mapping.current_values.push(std::mem::take(&mut sub_mapping.code_value));
                } else {
                    mapping.headers.extend_from_slice(&sub_mapping.headers);
                    mapping.current_values.extend_from_slice(&sub_mapping.array_values[0]);
                }
            }
        }
        Type::Image
        | Type::Model
        | Type::PathData
        | Type::Easing
        | Type::StyledText
        | Type::UnitProduct(_) => {
            mapping.headers.push(mapping.name_prefix.clone());
            mapping.is_too_complex = true;
        }
        _ => {
            mapping.headers.push(mapping.name_prefix.clone());
            mapping.current_values.push(PropertyValue {
                display_string: "Unsupported type".into(),
                is_expression: true,
                value_type: PropertyValueType::Unknown,
                value_string: "???".into(),
                accessor_path: mapping.name_prefix.clone(),
                code: get_code(value),
                ..Default::default()
            });
        }
    }

    if mapping.array_values.is_empty() {
        mapping.array_values = vec![std::mem::take(&mut mapping.current_values)];
    }

    mapping.code_value = PropertyValue {
        is_expression: true,
        value_type: if *ty == Type::Image {
            PropertyValueType::Image
        } else {
            PropertyValueType::Unknown
        },
        code: get_code(value),
        ..Default::default()
    };
}

pub fn map_value_and_type_to_property_value(
    ty: &langtype::Type,
    value: &Option<slint_interpreter::Value>,
    name_prefix: &str,
) -> PropertyValue {
    let mut mapping =
        ValueMapping { name_prefix: SharedString::from(name_prefix), ..Default::default() };

    map_value_and_type(ty, value, &mut mapping);

    if mapping.is_too_complex
        || mapping.array_values.len() != 1
        || mapping.array_values[0].len() != 1
    {
        mapping.code_value
    } else {
        mapping
            .array_values
            .first()
            .and_then(|av| av.first())
            .cloned()
            .unwrap_or_else(|| mapping.code_value.clone())
    }
}

fn map_preview_data_to_property_value(preview_data: &preview_data::PreviewData) -> PropertyValue {
    map_value_and_type_to_property_value(&preview_data.ty, &preview_data.value, "")
}

fn map_preview_data_property(
    key: &preview_data::PreviewDataKey,
    value: &preview_data::PreviewData,
) -> Option<PreviewData> {
    if !value.is_property() {
        return None;
    };

    let has_getter = value.has_getter();
    let has_setter = value.has_setter();

    let mut mapping = ValueMapping::default();
    map_value_and_type(&value.ty, &value.value, &mut mapping);

    let is_table = mapping.is_array || mapping.is_struct;
    let is_too_complex = mapping.is_too_complex;

    Some(PreviewData {
        name: SharedString::from(&key.property_name),
        has_getter,
        has_setter,
        kind: match (is_table, is_too_complex) {
            (false, false) => PreviewDataKind::Value,
            (true, false) => PreviewDataKind::Table,
            (_, true) => PreviewDataKind::Json,
        },
    })
}

pub fn ui_set_preview_data(
    api: &Api<'_>,
    preview_data: preview_data::PreviewDataMap,
    previewed_component: Option<String>,
) {
    fn create_container(
        container_name: String,
        it: &mut dyn Iterator<Item = (&preview_data::PreviewDataKey, &preview_data::PreviewData)>,
    ) -> Option<PropertyContainer> {
        let (id, props) = it.filter_map(|(k, v)| Some((k, map_preview_data_property(k, v)?))).fold(
            (None, Vec::new()),
            move |mut acc, (key, value)| {
                acc.0 = Some(acc.0.unwrap_or_else(|| key.container.clone()));
                acc.1.push(value);
                acc
            },
        );
        Some(PropertyContainer {
            container_name: container_name.into(),
            container_id: id?.to_string().into(),
            properties: Rc::new(VecModel::from(props)).into(),
        })
    }

    let mut result: Vec<PropertyContainer> = Vec::new();

    if let Some(c) = create_container(
        previewed_component.unwrap_or_else(|| "<MAIN>".to_string()),
        &mut preview_data
            .iter()
            .filter(|(k, _)| k.container == preview_data::PropertyContainer::Main),
    ) {
        result.push(c);
    }

    for (k, mut chunk) in &preview_data
        .iter()
        .filter(|(k, _)| k.container != preview_data::PropertyContainer::Main)
        .chunk_by(|(k, _)| k.container.clone())
    {
        if let Some(c) = create_container(k.to_string(), &mut chunk) {
            result.push(c);
        }
    }

    api.set_preview_data(Rc::new(VecModel::from(result)).into());
}

fn to_property_container(container: SharedString) -> preview_data::PropertyContainer {
    if container.is_empty() || container == "<MAIN>" {
        preview_data::PropertyContainer::Main
    } else {
        preview_data::PropertyContainer::Global(container.to_string())
    }
}

fn get_property_value(container: SharedString, property_name: SharedString) -> PropertyValue {
    preview::component_instance()
        .and_then(|component_instance| {
            preview_data::get_preview_data(
                &component_instance,
                &to_property_container(container),
                property_name.as_str(),
            )
        })
        .map(|pd| map_preview_data_to_property_value(&pd))
        .unwrap_or_default()
}

fn source_property_value_data(
    properties_api: &Properties<'_>,
    property_name: SharedString,
) -> Option<PropertyValue> {
    let groups = properties_api.get_properties();
    groups.model_tracker().track_row_count_changes();
    for (group_index, group) in groups.iter().enumerate() {
        groups.model_tracker().track_row_data_changes(group_index);
        group.properties.model_tracker().track_row_count_changes();
        for (property_index, property) in group.properties.iter().enumerate() {
            group.properties.model_tracker().track_row_data_changes(property_index);
            if property.name == property_name {
                return Some(property.value);
            }
        }
    }

    None
}

fn enum_options(enum_name: SharedString) -> ModelRc<InspectorComboOption> {
    let options = i_slint_compiler::typeregister::BUILTIN
        .enums
        .all()
        .filter(|enumeration| enumeration.name == enum_name.as_str())
        .flat_map(|enumeration| &enumeration.values)
        .map(|value| {
            let mut label = value.replace('-', " ");
            label[..1].make_ascii_uppercase();
            InspectorComboOption { value: value.as_str().into(), label: label.into() }
        });
    Rc::new(options.collect::<VecModel<_>>()).into()
}

fn combo_option_index(value: SharedString, options: ModelRc<InspectorComboOption>) -> i32 {
    // The default of an unset property is a JSON string.
    let value = value.trim_matches('"');
    let value = match value.split_once('.') {
        Some((enum_name, member)) if enum_name.starts_with(|c: char| c.is_ascii_uppercase()) => {
            member
        }
        _ => value,
    };
    options
        .iter()
        .position(|option| option.value == value)
        .and_then(|index| i32::try_from(index).ok())
        .unwrap_or(-1)
}

fn source_property_value(
    properties_api: &Properties<'_>,
    property_name: SharedString,
    fallback: SharedString,
) -> SharedString {
    let Some(property) = source_property_value_data(properties_api, property_name) else {
        return fallback;
    };

    if !property.code.is_empty() {
        return property.code;
    }
    if !property.is_expression
        && property.value_type == PropertyValueType::Enum
        && !property.value_string.is_empty()
    {
        return property.value_string;
    }
    if !property.display_string.is_empty() {
        return property.display_string;
    }
    if !property.value_string.is_empty() {
        return property.value_string;
    }

    fallback
}

fn map_preview_data_to_property_value_table(
    preview_data: &preview_data::PreviewData,
) -> (bool, Vec<SharedString>, Vec<Vec<PropertyValue>>) {
    let mut mapping = ValueMapping::default();
    map_value_and_type(&preview_data.ty, &preview_data.value, &mut mapping);

    let is_array = mapping.is_array;
    let headers = std::mem::take(&mut mapping.headers);
    let values = std::mem::take(&mut mapping.array_values);

    (is_array, headers, values)
}

fn get_property_value_table(
    container: SharedString,
    property_name: SharedString,
) -> PropertyValueTable {
    let (is_array, headers, mut values) = preview::component_instance()
        .and_then(|component_instance| {
            preview_data::get_preview_data(
                &component_instance,
                &to_property_container(container),
                property_name.as_str(),
            )
        })
        .map(|pd| map_preview_data_to_property_value_table(&pd))
        .unwrap_or_else(|| (false, Default::default(), Default::default()));

    let headers = Rc::new(VecModel::from(headers)).into();
    let values = Rc::new(VecModel::from(
        values.drain(..).map(|cv| Rc::new(VecModel::from(cv)).into()).collect::<Vec<_>>(),
    ))
    .into();

    PropertyValueTable { is_array, headers, values }
}

fn table_to_array(table: ModelRc<ModelRc<PropertyValue>>) -> Option<String> {
    let mut result = "[\n".to_string();

    for (row_number, row) in table.iter().enumerate() {
        if row_number != 0 {
            result += ",\n";
        }

        result += &table_row_to_struct(row, 1)?;
    }

    result += "\n]";

    Some(result)
}

fn table_row_to_struct(row: ModelRc<PropertyValue>, indent_level: usize) -> Option<String> {
    enum NodeKind {
        Leaf(String),
        Inner(BTreeMap<String, NodeKind>),
    }

    fn structurize(row: ModelRc<PropertyValue>) -> Option<BTreeMap<String, NodeKind>> {
        let mut result = BTreeMap::default();

        fn insert(
            map: &mut BTreeMap<String, NodeKind>,
            accessor_path: &[&str],
            value: String,
        ) -> Option<()> {
            match accessor_path.len() {
                0 => None,
                1 => {
                    let prev = map
                        .insert(accessor_path.first().unwrap().to_string(), NodeKind::Leaf(value));
                    prev.is_none().then_some(())
                }
                _ => {
                    let n = map
                        .entry(accessor_path.first().unwrap().to_string())
                        .or_insert_with(|| NodeKind::Inner(BTreeMap::default()));

                    match n {
                        NodeKind::Leaf(_) => None,
                        NodeKind::Inner(m) => insert(m, &accessor_path[1..], value),
                    }
                }
            }
        }

        for col in row.iter() {
            let ap = col.accessor_path.split('.').collect::<Vec<_>>();
            let value = if col.was_edited { col.edited_value.clone() } else { col.code.clone() };

            insert(&mut result, &ap[..], value.to_string())?;
        }

        Some(result)
    }

    let structure = structurize(row)?;

    fn structure_to_string(
        structure: &BTreeMap<String, NodeKind>,
        indent_level: usize,
        prefix: &str,
    ) -> Option<String> {
        let indent_step = "  ";
        let is_struct = structure.len() != 1 || !structure.contains_key("");
        let mut result = if is_struct {
            format!("{}{prefix}{{\n", indent_step.repeat(indent_level))
        } else {
            format!("{}{prefix}", indent_step.repeat(indent_level))
        };

        let last_index = structure.len() - 1;

        for (index, (k, v)) in structure.iter().enumerate() {
            let comma = if index == last_index { "" } else { "," };
            match v {
                NodeKind::Leaf(v) => {
                    if is_struct {
                        result += &format!(
                            "{}\"{k}\": {v}{comma}\n",
                            indent_step.repeat(indent_level + 1)
                        )
                    } else {
                        result += &format!("{v}{comma}\n")
                    }
                }
                NodeKind::Inner(m) => {
                    let prefix = if is_struct { format!("\"{k}\": ") } else { String::new() };
                    result += &structure_to_string(m, indent_level + 1, &prefix)?;
                    result += &format!("{comma}\n");
                }
            }
        }
        if is_struct {
            result += &format!("{}}}", indent_step.repeat(indent_level));
        }

        Some(result)
    }

    structure_to_string(&structure, indent_level, "")
}

fn set_property_value_table(
    container: SharedString,
    property_name: SharedString,
    table: ModelRc<ModelRc<PropertyValue>>,
    is_array: bool,
) -> SharedString {
    let json_string = if is_array {
        table_to_array(table)
    } else {
        if table.row_count() != 1 {
            // A struct must have exactly one row!
            return "Malformed table".into();
        }

        table_row_to_struct(table.row_data(0).unwrap(), 0)
    };

    let Some(json_string) = json_string else {
        return "Could not process input values".into();
    };

    set_json_preview_data(container, property_name, json_string.into())
}

fn default_property_value(source: &PropertyValue) -> PropertyValue {
    let mut pv = PropertyValue {
        value_type: source.value_type,
        is_expression: source.is_expression,
        accessor_path: source.accessor_path.clone(),
        ..Default::default()
    };
    match source.value_type {
        PropertyValueType::Boolean => {
            pv.display_string = "false".into();
            pv.code = "false".into();
        }
        PropertyValueType::Brush => {
            pv.display_string = "#00000000".into();
            pv.brush_kind = BrushKind::Solid;
            pv.value_brush = slint::Color::default().into();
            pv.code = "#00000000".into();
        }
        PropertyValueType::Unknown | PropertyValueType::Image => {
            pv.display_string = "Code".into();
        }
        PropertyValueType::Color => {
            pv.display_string = "#00000000".into();
            pv.brush_kind = BrushKind::Solid;
            pv.value_brush = slint::Color::default().into();
            pv.code = "#00000000".into();
        }
        PropertyValueType::Enum => {
            let enum_selection: SharedString = format!(
                "{}.{}",
                source.value_string,
                source
                    .visual_items
                    .row_data(source.default_selection.try_into().unwrap_or_default())
                    .unwrap_or_default(),
            )
            .into();

            pv.display_string = enum_selection.clone();
            pv.value_int = source.default_selection;
            pv.value_string = source.value_string.clone();
            pv.default_selection = source.default_selection;
            pv.visual_items = source.visual_items.clone();
            pv.code = enum_selection;
        }
        PropertyValueType::Float => {
            pv.display_string = "0.0".into();
            pv.code = "0.0".into();
        }
        PropertyValueType::Integer => {
            pv.display_string = "0".into();
            pv.code = "0".into();
        }
        PropertyValueType::String => {
            pv.display_string = "".into();
            pv.code = "\"\"".into();
        }
    }

    pv
}

fn insert_row_into_value_table(table: PropertyValueTable, insert_before: i32) {
    if !table.is_array {
        return;
    }

    let model = table.values.clone();
    let insert_before = (insert_before as usize).clamp(0, model.row_count());

    let Some(vec_model) = model.as_any().downcast_ref::<VecModel<ModelRc<PropertyValue>>>() else {
        return;
    };

    let row_data = {
        let mut result = Vec::new();
        if let Some(row) = vec_model.row_data(0) {
            result = row.iter().map(|pv| default_property_value(&pv)).collect::<Vec<_>>();
        }
        result
    };

    let row_model = Rc::new(VecModel::from(row_data));
    if vec_model.row_count() == insert_before {
        vec_model.push(row_model.into());
    } else {
        vec_model.insert(insert_before, row_model.into());
    }
}

fn remove_row_from_value_table(table: PropertyValueTable, to_remove: i32) {
    if to_remove < 0 || !table.is_array {
        return;
    }
    let to_remove = to_remove as usize;

    let model = table.values.clone();
    let Some(vec_model) = model.as_any().downcast_ref::<VecModel<ModelRc<PropertyValue>>>() else {
        return;
    };

    if to_remove < vec_model.row_count() {
        vec_model.remove(to_remove);
    }
}

fn set_json_preview_data(
    container: SharedString,
    property_name: SharedString,
    json_string: SharedString,
) -> SharedString {
    let property_name = (!property_name.is_empty()).then_some(property_name.to_string());

    let json = match serde_json::from_str::<serde_json::Value>(json_string.as_ref()) {
        Ok(j) => j,
        Err(e) => {
            return SharedString::from(format!("Input is not valid JSON: {e}"));
        }
    };

    if property_name.is_none() && !json.is_object() {
        return SharedString::from("Input for Slint Element is not a JSON object");
    }

    if let Some(ci) = preview::component_instance() {
        match preview_data::set_json_preview_data(
            &ci,
            to_property_container(container),
            property_name,
            json,
        ) {
            Ok(_) => SharedString::new(),
            Err(v) => v.first().cloned().unwrap_or_default().into(),
        }
    } else {
        SharedString::from("No preview loaded")
    }
}

fn try_update_properties(
    current_model: &search_model::SearchModel<PropertyGroup>,
    next_model: &search_model::SearchModel<PropertyGroup>,
) -> bool {
    let current_groups = || i_slint_core::model::ModelIterator::new(current_model.source_model());
    if current_groups()
        .map(|group| group.group_name)
        .ne(next_model.iter().map(|group| group.group_name))
    {
        return false;
    }

    for (c, n) in current_groups().zip(next_model.iter()) {
        fn extract_inner_model(m: &PropertyGroup) -> &VecModel<PropertyInformation> {
            m.properties
                .as_any()
                .downcast_ref::<search_model::SearchModel<PropertyInformation>>()
                .unwrap()
                .source_model()
                .as_any()
                .downcast_ref::<VecModel<PropertyInformation>>()
                .unwrap()
        }

        let cvg = extract_inner_model(&c);
        let nvg = extract_inner_model(&n);

        update_grouped_properties(cvg, nvg);
    }

    true
}

pub fn ui_set_properties(
    api: &Api<'_>,
    properties_api: &Properties<'_>,
    window: &slint::Window,
    document_cache: &i_slint_editor_preview::DocumentCache,
    properties: Option<properties::QueryPropertyResponse>,
) -> InspectorProperties {
    let win = i_slint_core::window::WindowInner::from_pub(window).window_adapter();
    let Some((next_element, inspector_properties, next_model)) =
        property_view::map_properties_to_ui(document_cache, properties, &win)
    else {
        properties_api.set_properties(ModelRc::default());
        api.set_current_element(ElementInformation::default());
        return Default::default();
    };

    let current_model = properties_api.get_properties();

    let current_model =
        current_model.as_any().downcast_ref::<search_model::SearchModel<PropertyGroup>>();
    if !is_equal_element(&api.get_current_element(), &next_element)
        || !current_model.is_some_and(|model| try_update_properties(model, &next_model))
    {
        let old_search_text = current_model.map(|x| x.search_text()).filter(|x| !x.is_empty());
        if let Some(search_text) = old_search_text {
            next_model.set_search_text(search_text.clone());
        }

        properties_api.set_properties(next_model.clone().into());
        properties_api.on_properties_search(move |search_text| {
            next_model.set_search_text(search_text);
        });
    }
    api.set_current_element(next_element);

    inspector_properties
}

#[cfg(test)]
mod tests {
    use crate::preview::preview_data;
    use i_slint_compiler::langtype::Type;
    use std::assert_matches;

    use slint::{
        ComponentHandle, LogicalPosition, Model, SharedString, ToSharedString, VecModel,
        platform::{PointerEventButton, WindowEvent},
    };

    use super::{PropertyInformation, PropertyValue, PropertyValueType};

    #[test]
    fn test_combo_option_index() {
        let options: slint::ModelRc<super::InspectorComboOption> =
            std::rc::Rc::new(VecModel::from(
                ["left", "center", "right"]
                    .map(|value| super::InspectorComboOption {
                        value: value.into(),
                        label: SharedString::default(),
                    })
                    .to_vec(),
            ))
            .into();

        assert_eq!(super::combo_option_index("center".into(), options.clone()), 1);
        assert_eq!(
            super::combo_option_index("TextHorizontalAlignment.right".into(), options.clone()),
            2
        );
        assert_eq!(
            super::combo_option_index("\"TextHorizontalAlignment.right\"".into(), options.clone()),
            2
        );
        assert_eq!(super::combo_option_index("root.left".into(), options.clone()), -1);
        assert_eq!(super::combo_option_index("justify".into(), options), -1);
    }

    #[test]
    fn numeric_property_defaults_and_resolved_bindings() {
        i_slint_backend_testing::init_no_event_loop();
        let editor = super::create_ui().unwrap();
        let properties_api = editor.global::<super::Properties>();
        for (code, is_expression, value_resolved, expected) in [
            ("", false, true, 16.),
            ("28px", false, true, 28.),
            ("root.drop-shadow-blur", true, true, 28.),
            ("root.drop-shadow-blur", true, false, 16.),
        ] {
            properties_api.on_source_property_value_data(move |_, _| PropertyValue {
                code: code.into(),
                is_expression,
                value_type: PropertyValueType::Float,
                value_resolved,
                value_float: 28.,
                ..Default::default()
            });
            properties_api.on_hooked_property_value_data(|_, fallback| fallback);
            assert_eq!(
                properties_api.invoke_number_property("drop-shadow-blur".into(), 16.),
                expected
            );
            assert_eq!(
                properties_api.invoke_editor_number_property("drop-shadow-blur".into(), 16.),
                expected
            );
            properties_api.on_hooked_property_value_data(|name, fallback| {
                if name == "drop-shadow-blur" {
                    PropertyValue {
                        value_float: 42.,
                        value_type: PropertyValueType::Float,
                        value_resolved: true,
                        ..Default::default()
                    }
                } else {
                    fallback
                }
            });
            assert_eq!(
                properties_api.invoke_number_property("drop-shadow-blur".into(), 16.),
                expected
            );
            assert_eq!(
                properties_api.invoke_editor_number_property("drop-shadow-blur".into(), 16.),
                42.
            );
            assert_eq!(
                properties_api.invoke_editor_number_property("inner-shadow-blur".into(), 16.),
                expected
            );
        }
    }

    fn shadow_test_editor(inner: bool) -> super::EditorUi {
        let editor = super::create_ui().unwrap();
        let api = editor.global::<super::Api>();
        let properties_api = editor.global::<super::Properties>();
        properties_api.on_has_property(|name| name == "opacity");
        editor
            .global::<super::Diagnostics>()
            .set_preview_availability(super::PreviewAvailability::Current);
        api.set_current_element(super::ElementInformation {
            source_uri: "file:///shadow.slint".into(),
            type_name: "Rectangle".into(),
            builtin_type_name: "Rectangle".into(),
            ..Default::default()
        });
        api.set_selection(super::Selection { highlight_index: 0, ..Default::default() });
        properties_api.on_source_property_value_data(move |name, _| {
            if !name.starts_with(if inner { "inner-shadow-" } else { "drop-shadow-" }) {
                return PropertyValue::default();
            }
            PropertyValue {
                code: "24px".into(),
                value_type: PropertyValueType::Float,
                value_resolved: true,
                value_float: 24.,
                ..Default::default()
            }
        });
        properties_api.on_inspector_preview(|_, _| true);
        editor.global::<super::ShadowSession>().invoke_begin(
            Default::default(),
            Default::default(),
            inner,
        );
        editor
    }

    #[test]
    fn shadow_switch_stays_with_source_when_workspace_edit_does_not_land() {
        i_slint_backend_testing::init_no_event_loop();
        for inner in [false, true] {
            for queued in [false, true] {
                let editor = shadow_test_editor(!inner);
                editor.global::<super::Api>().on_highlight_positions(|_, _| {
                    std::rc::Rc::new(VecModel::from(vec![super::SelectionRectangle::default()]))
                        .into()
                });
                let api = editor.global::<super::Api>();
                let properties_api = editor.global::<super::Properties>();
                let weak = editor.as_weak();
                properties_api.on_source_property_value_data(move |name, _| {
                    let element = weak.unwrap().global::<super::Api>().get_current_element();
                    if name
                        == format!("{}color", if inner { "inner-shadow-" } else { "drop-shadow-" })
                        && element.offset == 1
                    {
                        PropertyValue { code: "#12345678".into(), ..Default::default() }
                    } else {
                        PropertyValue::default()
                    }
                });
                let requests = std::rc::Rc::new(std::cell::Cell::new(0));
                let count = requests.clone();
                properties_api.on_inspector_preview(|_, _| true);
                properties_api.on_inspector_commit(move || {
                    count.set(count.get() + 1);
                    queued
                });
                let count = requests.clone();
                properties_api.on_set_code_bindings(move |_, _, _, _| {
                    count.set(count.get() + 1);
                    queued
                });
                editor.show().unwrap();
                editor.window().set_size(slint::LogicalSize::new(1360., 2000.));
                slint::platform::update_timers_and_animations();
                let label = if inner { "Enable inner shadow" } else { "Enable drop shadow" };
                find_element(&editor, label).invoke_accessible_default_action();
                assert_eq!(requests.get(), 1);
                assert_eq!(find_element(&editor, label).accessible_checked(), Some(false));
                for offset in [1, 2, 1] {
                    api.set_current_element(super::ElementInformation {
                        offset,
                        ..api.get_current_element()
                    });
                    slint::platform::update_timers_and_animations();
                    assert_eq!(
                        find_element(&editor, label).accessible_checked(),
                        Some(offset == 1)
                    );
                }
                find_element(&editor, label).invoke_accessible_default_action();
                assert_eq!(requests.get(), 2);
                assert_eq!(find_element(&editor, label).accessible_checked(), Some(true));
            }
        }
    }

    #[test]
    fn shadow_switch_closes_the_other_session_before_submitting_an_edit() {
        i_slint_backend_testing::init_no_event_loop();
        for inner in [false, true] {
            let editor = shadow_test_editor(!inner);
            editor.global::<super::Api>().on_highlight_positions(|_, _| {
                std::rc::Rc::new(VecModel::from(vec![super::SelectionRectangle::default()])).into()
            });
            editor.show().unwrap();
            editor.window().set_size(slint::LogicalSize::new(1360., 2000.));
            slint::platform::update_timers_and_animations();
            let session = editor.global::<super::ShadowSession>();
            session.invoke_start(super::ShadowGesture::Offset, true);
            assert!(session.get_dragging());
            assert!(session.get_canvas_focus());
            assert!(editor.global::<super::CanvasView>().get_manipulating());
            let weak = editor.as_weak();
            editor.global::<super::Properties>().on_set_code_bindings(move |_, _, _, _| {
                let editor = weak.unwrap();
                let session = editor.global::<super::ShadowSession>();
                assert!(!session.get_open());
                assert!(!session.get_dragging());
                assert!(!session.get_canvas_focus());
                assert!(!editor.global::<super::CanvasView>().get_manipulating());
                true
            });
            find_element(&editor, if inner { "Enable inner shadow" } else { "Enable drop shadow" })
                .invoke_accessible_default_action();
        }
    }

    #[test]
    fn shadow_canvas_deltas_do_not_change_numeric_value_mapping() {
        i_slint_backend_testing::init_no_event_loop();
        for inner in [false, true] {
            let editor = shadow_test_editor(inner);
            let session = editor.global::<super::ShadowSession>();
            let typed =
                session.invoke_updated(session.get_values(), super::ShadowGesture::Blur, 36., 0.);
            assert_eq!(typed.blur, 36.);
            let moved =
                session.invoke_moved(session.get_values(), super::ShadowGesture::Blur, 99., 8., 2.);
            assert_eq!(moved.blur, if inner { 40. } else { 8. });
            let moved = session.invoke_moved(
                session.get_values(),
                super::ShadowGesture::Spread,
                8.,
                99.,
                1.,
            );
            assert_eq!(moved.spread, if inner { 16. } else { 32. });
            let moved = session.invoke_moved(
                session.get_values(),
                super::ShadowGesture::Offset,
                3.,
                -4.,
                1.,
            );
            assert_eq!((moved.offset_x, moved.offset_y), (27., 20.));
        }
    }

    #[test]
    fn shadow_commits_finish_the_gesture() {
        i_slint_backend_testing::init_no_event_loop();
        for inner in [false, true] {
            for accepted in [false, true] {
                let editor = shadow_test_editor(inner);
                let properties_api = editor.global::<super::Properties>();
                let session = editor.global::<super::ShadowSession>();
                properties_api.on_hooked_property_value_data(|name, fallback| {
                    if name.ends_with("offset-x") {
                        PropertyValue {
                            value_float: 44.,
                            value_type: PropertyValueType::Float,
                            value_resolved: true,
                            ..Default::default()
                        }
                    } else {
                        fallback
                    }
                });
                assert_eq!(session.get_values().offset_x, 44.);
                properties_api.on_inspector_commit(move || accepted);
                session.invoke_start(super::ShadowGesture::Offset, false);
                let mut draft = session.get_values();
                draft.offset_x = 44.;
                assert!(session.invoke_preview(draft.clone()));
                assert_eq!(session.invoke_commit(super::ShadowGesture::Offset, draft), accepted);
                assert!(!session.get_dragging());
                assert!(!editor.global::<super::CanvasView>().get_manipulating());
                assert!(session.get_canvas_active());
            }
        }
    }

    #[test]
    fn shadow_guides_reset_when_the_window_loses_focus_to_another_app() {
        i_slint_backend_testing::init_no_event_loop();
        for inner in [false, true] {
            for shift in [slint::platform::Key::Shift, slint::platform::Key::ShiftR] {
                let editor = shadow_test_editor(inner);
                editor.show().unwrap();
                editor.window().set_size(slint::LogicalSize::new(1360., 860.));
                editor.window().dispatch_event(WindowEvent::WindowActiveChanged(true));
                slint::platform::update_timers_and_animations();
                let handle = find_element(&editor, "Shadow offset handle");
                let position = LogicalPosition::new(
                    handle.absolute_position().x + handle.size().width / 2.,
                    handle.absolute_position().y + handle.size().height / 2.,
                );
                editor.window().dispatch_event(WindowEvent::PointerPressed {
                    position,
                    button: PointerEventButton::Left,
                });
                editor.window().dispatch_event(WindowEvent::PointerReleased {
                    position,
                    button: PointerEventButton::Left,
                });
                let guide_count = || {
                    i_slint_backend_testing::ElementHandle::find_by_element_id(
                        &editor,
                        "ShadowOverlay::guide",
                    )
                    .count()
                };
                assert_eq!(guide_count(), 0);
                editor.window().dispatch_event(WindowEvent::KeyPressed { text: shift.into() });
                slint::platform::update_timers_and_animations();
                assert_eq!(guide_count(), 2);
                editor.window().dispatch_event(WindowEvent::WindowActiveChanged(false));
                slint::platform::update_timers_and_animations();
                assert_eq!(guide_count(), 0);
                editor.window().dispatch_event(WindowEvent::WindowActiveChanged(true));
                slint::platform::update_timers_and_animations();
                assert_eq!(guide_count(), 0);
                editor.window().dispatch_event(WindowEvent::KeyPressed { text: shift.into() });
                editor.window().dispatch_event(WindowEvent::KeyReleased { text: shift.into() });
                slint::platform::update_timers_and_animations();
                assert_eq!(guide_count(), 0);
            }
        }
    }

    #[test]
    fn inspector_scrub_cursor_covers_the_field_and_yields_to_text_editing() {
        use i_slint_core::{cursor::MouseCursorInner, items::BuiltInMouseCursor};

        i_slint_backend_testing::init_no_event_loop();
        let editor = super::create_ui().unwrap();
        editor
            .global::<super::Diagnostics>()
            .set_preview_availability(super::PreviewAvailability::Current);
        let api = editor.global::<super::Api>();
        let properties_api = editor.global::<super::Properties>();
        api.set_current_element(super::ElementInformation {
            source_uri: "file:///inspector.slint".into(),
            type_name: "Rectangle".into(),
            builtin_type_name: "Rectangle".into(),
            ..Default::default()
        });
        api.set_selection(super::Selection {
            highlight_index: 0,
            is_resizable: true,
            ..Default::default()
        });
        api.on_highlight_positions(|_, _| {
            std::rc::Rc::new(VecModel::from(vec![super::SelectionRectangle {
                width: 160.,
                height: 96.,
                describes_element: true,
                ..Default::default()
            }]))
            .into()
        });
        properties_api.on_source_property_value_data(|name, fallback| {
            if name.starts_with("border-") && name.ends_with("radius") {
                PropertyValue {
                    code: "12px".into(),
                    value_float: 12.,
                    value_type: PropertyValueType::Float,
                    ..Default::default()
                }
            } else {
                fallback
            }
        });
        properties_api.on_inspector_preview(|_, _| true);
        editor.show().unwrap();
        editor.window().set_size(slint::LogicalSize::new(1360., 1000.));
        slint::platform::update_timers_and_animations();
        let image = editor.global::<super::EditorCursors>().invoke_scrub_horizontal_image();
        assert_eq!((image.size().width, image.size().height), (32, 32));
        let scrub_cursor =
            MouseCursorInner::CustomMouseCursor { image, hotspot_x: 16, hotspot_y: 16 };
        let cursor = || {
            i_slint_backend_testing::access_testing_window(editor.window(), |window| {
                window.mouse_cursor()
            })
        };

        for separate in [false, true] {
            if separate {
                find_element(&editor, "Separate corners").invoke_accessible_default_action();
            }
            let labels = if separate {
                &[
                    "Top left corner radius",
                    "Top right corner radius",
                    "Bottom left corner radius",
                    "Bottom right corner radius",
                ][..]
            } else {
                &["Position X", "All corner radii"][..]
            };
            for label in labels {
                let field = find_element(&editor, label);
                let position = field.absolute_position();
                let size = field.size();
                for fraction in [0.05, 0.5, 0.95] {
                    editor.window().dispatch_event(WindowEvent::PointerMoved {
                        position: LogicalPosition::new(
                            position.x + size.width * fraction,
                            position.y + size.height / 2.,
                        ),
                    });
                    assert!(cursor() == scrub_cursor, "hovering {label} at {fraction}");
                }
                let start = LogicalPosition::new(
                    position.x + size.width / 2.,
                    position.y + size.height / 2.,
                );
                let click = |position| {
                    editor.window().dispatch_event(WindowEvent::PointerPressed {
                        position,
                        button: PointerEventButton::Left,
                    });
                    editor.window().dispatch_event(WindowEvent::PointerReleased {
                        position,
                        button: PointerEventButton::Left,
                    });
                };
                click(start);
                editor.window().dispatch_event(WindowEvent::PointerMoved { position: start });
                assert_eq!(cursor(), MouseCursorInner::BuiltIn(BuiltInMouseCursor::Text));
                editor.window().dispatch_event(WindowEvent::PointerMoved {
                    position: LogicalPosition::new(position.x + size.width * 0.05, start.y),
                });
                assert!(cursor() == scrub_cursor, "hovering the label while editing {label}");
                editor.window().dispatch_event(WindowEvent::PointerMoved { position: start });
                assert_eq!(cursor(), MouseCursorInner::BuiltIn(BuiltInMouseCursor::Text));
                editor.window().dispatch_event(WindowEvent::PointerPressed {
                    position: start,
                    button: PointerEventButton::Left,
                });
                let end = LogicalPosition::new(start.x + 12., start.y);
                editor.window().dispatch_event(WindowEvent::PointerMoved { position: end });
                assert!(cursor() == scrub_cursor, "dragging {label}");
                editor.window().dispatch_event(WindowEvent::PointerReleased {
                    position: end,
                    button: PointerEventButton::Left,
                });
            }
        }
    }

    #[test]
    fn resize_cursor_rotates_and_reuses_half_turns() {
        i_slint_backend_testing::init_no_event_loop();
        let editor = super::create_ui().unwrap();
        let cursors = editor.global::<super::EditorCursors>();
        let horizontal = cursors.invoke_resize_image(0.);
        assert_eq!(horizontal, cursors.invoke_resize_image(180.));
        assert_ne!(horizontal, cursors.invoke_resize_image(90.));
    }

    #[test]
    fn rotated_edge_cursor_stays_during_drag() {
        i_slint_backend_testing::init_no_event_loop();
        let editor = super::create_ui().unwrap();
        editor
            .global::<super::Diagnostics>()
            .set_preview_availability(super::PreviewAvailability::Current);
        let api = editor.global::<super::Api>();
        api.set_current_element(super::ElementInformation {
            type_name: "Rectangle".into(),
            builtin_type_name: "Rectangle".into(),
            ..Default::default()
        });
        api.set_selection(super::Selection {
            highlight_index: 0,
            is_resizable: true,
            ..Default::default()
        });
        api.on_highlight_positions(|_, _| {
            std::rc::Rc::new(VecModel::from(vec![super::SelectionRectangle {
                x: 40.,
                y: 40.,
                width: 180.,
                height: 120.,
                angle: 30.,
                describes_element: true,
                ..Default::default()
            }]))
            .into()
        });
        editor.show().unwrap();

        let edge = i_slint_backend_testing::ElementHandle::find_by_accessible_label(
            &editor,
            "Rectangle resize right",
        )
        .next()
        .unwrap();
        let position = edge.absolute_position();
        let size = edge.size();
        let angle = 30_f32.to_radians();
        let start = LogicalPosition::new(
            position.x + size.width / 2. * angle.cos() - size.height / 2. * angle.sin(),
            position.y + size.width / 2. * angle.sin() + size.height / 2. * angle.cos(),
        );
        let cursor = || {
            i_slint_backend_testing::access_testing_window(editor.window(), |window| {
                window.mouse_cursor()
            })
        };
        editor.window().dispatch_event(WindowEvent::PointerMoved { position: start });
        let resize_cursor = cursor();
        assert_eq!(
            resize_cursor,
            i_slint_core::cursor::MouseCursorInner::CustomMouseCursor {
                image: editor.global::<super::EditorCursors>().invoke_resize_image(30.),
                hotspot_x: 16,
                hotspot_y: 16,
            }
        );

        editor.window().dispatch_event(WindowEvent::PointerPressed {
            position: start,
            button: PointerEventButton::Left,
        });
        editor.window().dispatch_event(WindowEvent::PointerMoved {
            position: LogicalPosition::new(start.x + 20., start.y + 16.),
        });
        assert_eq!(cursor(), resize_cursor);
        editor.window().dispatch_event(WindowEvent::PointerReleased {
            position: LogicalPosition::new(start.x + 20., start.y + 16.),
            button: PointerEventButton::Left,
        });
    }

    #[test]
    fn corner_radius_cursor_changes_on_hover_and_stays_during_drag() {
        i_slint_backend_testing::init_no_event_loop();
        let editor = super::EditorUi::new().unwrap();
        editor
            .global::<super::Diagnostics>()
            .set_preview_availability(super::PreviewAvailability::Current);
        let api = editor.global::<super::Api>();
        api.set_current_element(super::ElementInformation {
            type_name: "Rectangle".into(),
            builtin_type_name: "Rectangle".into(),
            ..Default::default()
        });
        api.set_selection(super::Selection { highlight_index: 0, ..Default::default() });
        api.on_highlight_positions(|_, _| {
            std::rc::Rc::new(VecModel::from(vec![super::SelectionRectangle {
                x: 40.,
                y: 40.,
                width: 180.,
                height: 120.,
                describes_element: true,
                ..Default::default()
            }]))
            .into()
        });
        let radius_changed = std::rc::Rc::new(std::cell::Cell::new(false));
        let changed = radius_changed.clone();
        api.on_override_selected_element_border_radius(move |_, _, _| changed.set(true));
        editor.show().unwrap();

        let center = |label: &str| {
            let element =
                i_slint_backend_testing::ElementHandle::find_by_accessible_label(&editor, label)
                    .next()
                    .unwrap();
            let position = element.absolute_position();
            let size = element.size();
            LogicalPosition::new(position.x + size.width / 2., position.y + size.height / 2.)
        };
        let cursor = || {
            i_slint_backend_testing::access_testing_window(editor.window(), |window| {
                window.mouse_cursor()
            })
        };
        editor
            .window()
            .dispatch_event(WindowEvent::PointerMoved { position: center("Selected Rectangle") });
        let canvas_cursor = cursor();
        assert_eq!(canvas_cursor, editor.global::<super::EditorCursors>().get_canvas_default());

        let start = center("Rectangle radius top-left");
        editor.window().dispatch_event(WindowEvent::PointerMoved { position: start });
        let radius_cursor = cursor();
        assert_ne!(radius_cursor, canvas_cursor);
        assert_eq!(radius_cursor, editor.global::<super::EditorCursors>().get_corner_radius());
        assert_matches!(
            radius_cursor,
            i_slint_core::cursor::MouseCursorInner::CustomMouseCursor { .. }
        );

        editor.window().dispatch_event(WindowEvent::PointerPressed {
            position: start,
            button: PointerEventButton::Left,
        });
        assert_eq!(cursor(), radius_cursor);
        let end = LogicalPosition::new(start.x + 20., start.y + 20.);
        editor.window().dispatch_event(WindowEvent::PointerMoved { position: end });
        assert!(radius_changed.get());
        assert_eq!(cursor(), radius_cursor);
        editor.window().dispatch_event(WindowEvent::PointerReleased {
            position: end,
            button: PointerEventButton::Left,
        });
    }

    fn radius_editor(radius_properties: &'static [(&'static str, f32)]) -> super::EditorUi {
        i_slint_backend_testing::init_no_event_loop();
        let editor = super::EditorUi::new().unwrap();
        editor
            .global::<super::Diagnostics>()
            .set_preview_availability(super::PreviewAvailability::Current);
        let api = editor.global::<super::Api>();
        let properties_api = editor.global::<super::Properties>();
        api.set_current_element(super::ElementInformation {
            type_name: "Rectangle".into(),
            builtin_type_name: "Rectangle".into(),
            ..Default::default()
        });
        api.set_selection(super::Selection { highlight_index: 0, ..Default::default() });
        api.on_highlight_positions(|_, _| {
            std::rc::Rc::new(VecModel::from(vec![super::SelectionRectangle {
                x: 40.,
                y: 40.,
                width: 180.,
                height: 120.,
                describes_element: true,
                ..Default::default()
            }]))
            .into()
        });
        properties_api.on_source_property_value_data(move |name, _| {
            let Some(&(_, radius)) =
                radius_properties.iter().find(|(property, _)| *property == name.as_str())
            else {
                return PropertyValue::default();
            };
            PropertyValue {
                code: format!("{radius}px").into(),
                value_type: super::PropertyValueType::Float,
                value_resolved: true,
                value_float: radius,
                ..Default::default()
            }
        });
        editor.show().unwrap();
        editor
    }

    fn element_bounds(
        editor: &super::EditorUi,
        label: &str,
    ) -> (LogicalPosition, slint::LogicalSize) {
        let element =
            i_slint_backend_testing::ElementHandle::find_by_accessible_label(editor, label)
                .next()
                .unwrap();
        (element.absolute_position(), element.size())
    }

    fn drag_corner_radius(
        corner: super::CanvasCorner,
        radius_properties: &'static [(&'static str, f32)],
        single_corner: bool,
        radii: &[f32],
    ) -> Vec<Vec<(super::CanvasCorner, f32)>> {
        let editor = radius_editor(radius_properties);
        let changes = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let recorded = changes.clone();
        editor.global::<super::Api>().on_override_selected_element_border_radius(
            move |corner, radius, single| {
                assert_eq!(single, single_corner);
                recorded.borrow_mut().push((corner, radius));
            },
        );
        let bounds = |label: &str| element_bounds(&editor, label);
        let (frame_origin, frame_size) = bounds("Selected Rectangle");
        let zoom = frame_size.width / 180.;
        editor.window().dispatch_event(WindowEvent::PointerMoved {
            position: LogicalPosition::new(
                frame_origin.x + frame_size.width / 2.,
                frame_origin.y + frame_size.height / 2.,
            ),
        });
        let (name, on_left, on_top) = match corner {
            super::CanvasCorner::TopLeft => ("top-left", true, true),
            super::CanvasCorner::TopRight => ("top-right", false, true),
            super::CanvasCorner::BottomRight => ("bottom-right", false, false),
            super::CanvasCorner::BottomLeft => ("bottom-left", true, false),
        };
        let (handle_origin, handle_size) = bounds(&format!("Rectangle radius {name}"));
        let mut position = LogicalPosition::new(
            handle_origin.x + handle_size.width / 2.,
            handle_origin.y + handle_size.height / 2.,
        );
        editor.window().dispatch_event(WindowEvent::PointerMoved { position });
        editor.window().dispatch_event(WindowEvent::PointerPressed {
            position,
            button: PointerEventButton::Left,
        });

        let steps = radii
            .iter()
            .map(|radius| {
                let offset = radius * zoom;
                position = LogicalPosition::new(
                    if on_left {
                        frame_origin.x + offset
                    } else {
                        frame_origin.x + frame_size.width - offset
                    },
                    if on_top {
                        frame_origin.y + offset
                    } else {
                        frame_origin.y + frame_size.height - offset
                    },
                );
                editor.window().dispatch_event(WindowEvent::PointerMoved { position });
                changes.take()
            })
            .collect();
        editor.window().dispatch_event(WindowEvent::PointerReleased {
            position,
            button: PointerEventButton::Left,
        });
        steps
    }

    fn assert_corner_radius_drag_moves_only_its_corner_up_to_the_shorter_side(
        corner: super::CanvasCorner,
    ) {
        let radii = &[
            ("border-top-left-radius", 40.),
            ("border-top-right-radius", 100.),
            ("border-bottom-right-radius", 40.),
            ("border-bottom-left-radius", 100.),
        ];
        let steps = drag_corner_radius(corner, radii, true, &[100., 50., 200.]);
        assert_eq!(steps, [vec![(corner, 100.)], vec![(corner, 50.)], vec![(corner, 120.)]]);
    }

    #[test]
    fn top_left_radius_drag_moves_only_its_corner_up_to_the_shorter_side() {
        assert_corner_radius_drag_moves_only_its_corner_up_to_the_shorter_side(
            super::CanvasCorner::TopLeft,
        );
    }

    #[test]
    fn bottom_right_radius_drag_moves_only_its_corner_up_to_the_shorter_side() {
        assert_corner_radius_drag_moves_only_its_corner_up_to_the_shorter_side(
            super::CanvasCorner::BottomRight,
        );
    }

    #[test]
    fn corner_radius_handles_stay_visible_but_ignore_drags_during_workspace_edits() {
        let editor = radius_editor(&[("border-radius", 20.)]);
        let api = editor.global::<super::Api>();
        api.on_override_selected_element_border_radius(|_, _, _| panic!("Unexpected radius edit"));
        api.on_persist_selected_element_border_radius(|| panic!("Unexpected radius commit"));
        let center = |label| {
            let (origin, size) = element_bounds(&editor, label);
            LogicalPosition::new(origin.x + size.width / 2., origin.y + size.height / 2.)
        };
        let window = editor.window();
        window.dispatch_event(WindowEvent::PointerMoved { position: center("Selected Rectangle") });
        let label = "Rectangle radius top-left";
        let start = center(label);
        window.dispatch_event(WindowEvent::PointerMoved { position: start });
        let diagnostics = editor.global::<super::Diagnostics>();
        diagnostics.set_workspace_edit_pending(true);
        slint::platform::update_timers_and_animations();
        let handle = || {
            i_slint_backend_testing::ElementHandle::find_by_accessible_label(&editor, label)
                .next()
                .unwrap()
        };
        assert_eq!(handle().accessible_enabled(), Some(false));
        window.dispatch_event(WindowEvent::PointerPressed {
            position: start,
            button: PointerEventButton::Left,
        });
        let end = LogicalPosition::new(start.x + 8., start.y + 8.);
        window.dispatch_event(WindowEvent::PointerMoved { position: end });
        window.dispatch_event(WindowEvent::PointerReleased {
            position: end,
            button: PointerEventButton::Left,
        });
        assert_eq!(center(label), start);
        diagnostics.set_workspace_edit_pending(false);
        window.dispatch_event(WindowEvent::PointerMoved { position: start });
        assert_eq!(handle().accessible_enabled(), Some(true));
    }

    #[test]
    fn corner_radius_handle_follows_the_preview_override() {
        let editor = radius_editor(&[("border-top-left-radius", 20.)]);
        editor.global::<super::Properties>().on_hooked_property_value_data(|name, fallback| {
            if name == "border-top-left-radius" {
                PropertyValue { value_float: 50., ..fallback }
            } else {
                fallback
            }
        });
        let (frame_origin, frame_size) = element_bounds(&editor, "Selected Rectangle");
        let zoom = frame_size.width / 180.;
        editor.window().dispatch_event(WindowEvent::PointerMoved {
            position: LogicalPosition::new(
                frame_origin.x + frame_size.width / 2.,
                frame_origin.y + frame_size.height / 2.,
            ),
        });
        let (origin, size) = element_bounds(&editor, "Rectangle radius top-left");
        let center_x = origin.x + size.width / 2. - frame_origin.x;
        let center_y = origin.y + size.height / 2. - frame_origin.y;
        assert!((center_x - 50. * zoom).abs() < 0.5, "handle x {center_x}");
        assert!((center_y - 50. * zoom).abs() < 0.5, "handle y {center_y}");
    }

    #[test]
    fn oversized_corner_radius_handles_stay_inside_the_frame() {
        let editor = radius_editor(&[
            ("border-top-left-radius", 10.),
            ("border-top-right-radius", 300.),
            ("border-bottom-right-radius", 0.),
            ("border-bottom-left-radius", 200.),
        ]);
        let (frame_origin, frame_size) = element_bounds(&editor, "Selected Rectangle");
        editor.window().dispatch_event(WindowEvent::PointerMoved {
            position: LogicalPosition::new(
                frame_origin.x + frame_size.width / 2.,
                frame_origin.y + frame_size.height / 2.,
            ),
        });
        for name in ["top-left", "top-right", "bottom-right", "bottom-left"] {
            let (origin, size) = element_bounds(&editor, &format!("Rectangle radius {name}"));
            let center = (origin.x + size.width / 2., origin.y + size.height / 2.);
            assert!(
                (frame_origin.x..=frame_origin.x + frame_size.width).contains(&center.0)
                    && (frame_origin.y..=frame_origin.y + frame_size.height).contains(&center.1),
                "{name} handle at {center:?} is outside the frame",
            );
        }
    }

    #[test]
    fn linked_corner_radius_drag_stops_at_half_the_shorter_side() {
        use super::CanvasCorner::*;
        let steps = drag_corner_radius(TopLeft, &[("border-radius", 40.)], false, &[50., 200.]);
        assert_eq!(steps, [vec![(TopLeft, 50.)], vec![(TopLeft, 60.)]]);
    }

    fn connect_fill_editor(
        editor: &super::EditorUi,
        fill: super::FillData,
    ) -> std::pin::Pin<std::rc::Rc<i_slint_core::Property<Option<super::FillData>>>> {
        let properties_api = editor.global::<super::Properties>();
        properties_api.on_source_property_value_data(move |_, _| PropertyValue {
            fill: fill.clone(),
            value_type: PropertyValueType::Brush,
            value_resolved: true,
            ..Default::default()
        });
        let pending = std::rc::Rc::pin(i_slint_core::Property::new(None::<super::FillData>));
        let value = pending.clone();
        properties_api.on_hooked_property_value_data(move |_, fallback| {
            value.as_ref().get().map_or(fallback.clone(), |fill| PropertyValue { fill, ..fallback })
        });
        let value = pending.clone();
        properties_api.on_inspector_preview(move |_, edit| {
            value.as_ref().set(Some(edit.fill));
            true
        });
        let value = pending.clone();
        properties_api.on_inspector_cancel(move || value.as_ref().set(None));
        pending
    }

    #[test]
    fn begin_fill_session_accepts_previous_target_before_replacing_it() {
        i_slint_backend_testing::init_no_event_loop();
        let editor = super::EditorUi::new().unwrap();
        let properties_api = editor.global::<super::Properties>();
        super::brushes::setup(&properties_api);
        let pending = connect_fill_editor(&editor, Default::default());
        let commits = std::rc::Rc::new(std::cell::Cell::new(0));
        let count = commits.clone();
        properties_api.on_inspector_commit(move || {
            pending.as_ref().set(None);
            count.set(count.get() + 1);
            true
        });
        let session = editor.global::<super::FillSession>();
        let mut request = super::FillSessionRequest {
            target: super::FillSessionTarget {
                key: "first".into(),
                property_name: "background".into(),
                ..Default::default()
            },
            ..Default::default()
        };
        session.invoke_begin(request.clone());
        assert!(session.get_open());
        assert!(session.invoke_preview_color(slint::Color::from_rgb_u8(255, 0, 0)));
        request.target.key = "second".into();
        session.invoke_begin(request.clone());
        assert_eq!(commits.get(), 1);
        assert_eq!(session.get_request().target.key, "second");
        assert_eq!(
            properties_api.invoke_fill_brush(session.get_working_fill()),
            slint::Brush::default()
        );
        session.invoke_close_picker(true, false);
        session.invoke_begin(request);
        session.invoke_close_picker(true, false);
        assert_eq!(commits.get(), 1);
    }

    #[test]
    fn enabled_section_follows_selected_element_properties() {
        i_slint_backend_testing::init_no_event_loop();
        let editor = super::EditorUi::new().unwrap();
        let api = editor.global::<super::Api>();
        let properties_api = editor.global::<super::Properties>();
        editor
            .global::<super::Diagnostics>()
            .set_preview_availability(super::PreviewAvailability::Current);
        let mut selection = api.get_selection();
        selection.highlight_index = 0;
        api.set_selection(selection);
        connect_has_property(&properties_api);
        editor.show().unwrap();
        editor.window().set_size(slint::LogicalSize::new(1360., 860.));
        for (type_name, property, expected) in [
            ("Button", "enabled", true),
            ("CheckBox", "enabled", true),
            ("LineEdit", "enabled", true),
            ("TouchArea", "enabled", true),
            ("TextInput", "enabled", true),
            ("KeyBinding", "enabled", true),
            ("MenuItem", "enabled", true),
            ("Rectangle", "background", false),
            ("Text", "text", false),
            ("VerticalLayout", "spacing", false),
        ] {
            let mut element = api.get_current_element();
            element.type_name = type_name.into();
            api.set_current_element(element);
            set_test_properties(&properties_api, &[property]);
            slint::platform::update_timers_and_animations();
            assert_eq!(
                i_slint_backend_testing::ElementHandle::find_by_accessible_label(
                    &editor, "Enabled"
                )
                .next()
                .is_some(),
                expected,
                "{type_name}"
            );
        }
    }

    #[test]
    fn checkable_row_follows_selected_element_properties() {
        i_slint_backend_testing::init_no_event_loop();
        let editor = super::EditorUi::new().unwrap();
        let api = editor.global::<super::Api>();
        let properties_api = editor.global::<super::Properties>();
        editor
            .global::<super::Diagnostics>()
            .set_preview_availability(super::PreviewAvailability::Current);
        let mut selection = api.get_selection();
        selection.highlight_index = 0;
        api.set_selection(selection);
        connect_has_property(&properties_api);
        editor.show().unwrap();
        editor.window().set_size(slint::LogicalSize::new(1360., 860.));
        for (type_name, properties, expected) in [
            ("MenuItem", &[("enabled", Type::Bool), ("checkable", Type::Bool)][..], true),
            ("Custom", &[("checkable", Type::Bool)][..], true),
            ("CheckBox", &[("enabled", Type::Bool)][..], false),
        ] {
            let mut element = api.get_current_element();
            element.type_name = type_name.into();
            api.set_current_element(element);
            set_typed_properties(&properties_api, properties);
            slint::platform::update_timers_and_animations();
            assert_eq!(
                i_slint_backend_testing::ElementHandle::find_by_accessible_label(
                    &editor,
                    "Checkable"
                )
                .next()
                .is_some(),
                expected,
                "{type_name}"
            );
        }
    }

    #[test]
    fn brush_editors_prefer_hooks_then_source_then_runtime() {
        use i_slint_backend_testing::{TestingBackend, TestingBackendOptions};

        slint::platform::set_platform(Box::new(TestingBackend::new(TestingBackendOptions {
            renderer_name: Some("software".into()),
            mock_time: true,
            ..Default::default()
        })))
        .unwrap();
        for (type_name, property_name, label) in [
            ("Window", "background", "Root background"),
            ("Text", "color", "Text color"),
            ("Rectangle", "background", "Rectangle background"),
            ("Rectangle", "border-color", "Border color"),
        ] {
            let editor = super::create_ui().unwrap();
            let api = editor.global::<super::Api>();
            let properties_api = editor.global::<super::Properties>();
            connect_has_property(&properties_api);
            match type_name {
                "Window" => set_test_properties(&properties_api, &["background"]),
                "Text" => set_test_properties(&properties_api, &["text", "color"]),
                _ => {}
            }
            api.on_highlight_positions(|_, _| {
                std::rc::Rc::new(VecModel::from(vec![super::SelectionRectangle::default()])).into()
            });
            api.set_current_element(super::ElementInformation {
                id: if type_name == "Window" { "root" } else { "selected" }.into(),
                type_name: type_name.into(),
                builtin_type_name: type_name.into(),
                ..Default::default()
            });
            api.set_selection(super::Selection { highlight_index: 0, ..Default::default() });
            editor.show().unwrap();
            editor.window().set_size(slint::LogicalSize::new(1360., 1200.));
            let green = slint::Brush::SolidColor(slint::Color::from_rgb_u8(0, 255, 0));
            let gradient =
                slint::Brush::LinearGradient(i_slint_core::graphics::LinearGradientBrush::new(
                    90.,
                    [
                        i_slint_core::graphics::GradientStop {
                            position: 0.,
                            color: slint::Color::from_rgb_u8(255, 0, 0),
                        },
                        i_slint_core::graphics::GradientStop {
                            position: 1.,
                            color: slint::Color::from_rgb_u8(0, 0, 255),
                        },
                    ],
                ));
            let mut transparent_pixel = None;
            for (code, resolved, runtime, hooked, expected) in [
                ("", false, false, None, None),
                ("", false, true, None, Some([0, 0, 255])),
                ("root.paint", true, true, None, Some([255, 0, 0])),
                ("root.unknown", false, true, None, Some([0, 0, 255])),
                ("", true, true, None, Some([255, 0, 0])),
                ("", false, true, Some(green.clone()), Some([0, 255, 0])),
                ("root.paint", true, true, Some(green.clone()), Some([0, 255, 0])),
                ("#ff0000", true, true, Some(green.clone()), Some([0, 255, 0])),
                ("@linear-gradient(90deg, red, red)", true, true, None, Some([255, 0, 0])),
                (
                    "@linear-gradient(90deg, red, red)",
                    true,
                    true,
                    Some(green.clone()),
                    Some([0, 255, 0]),
                ),
                ("#ff0000", true, true, Some(gradient.clone()), None),
            ] {
                properties_api.on_source_property_value_data(move |name, fallback| {
                    if name == property_name {
                        let brush: slint::Brush = if code.starts_with('@') {
                            slint::Brush::LinearGradient(
                                i_slint_core::graphics::LinearGradientBrush::new(
                                    90.,
                                    [
                                        i_slint_core::graphics::GradientStop {
                                            position: 0.,
                                            color: slint::Color::from_rgb_u8(255, 0, 0),
                                        },
                                        i_slint_core::graphics::GradientStop {
                                            position: 1.,
                                            color: slint::Color::from_rgb_u8(255, 0, 0),
                                        },
                                    ],
                                ),
                            )
                        } else if resolved {
                            slint::Color::from_rgb_u8(255, 0, 0).into()
                        } else {
                            slint::Brush::default()
                        };
                        PropertyValue {
                            code: code.into(),
                            is_expression: !code.is_empty() && !code.starts_with(['#', '@']),
                            value_type: PropertyValueType::Brush,
                            fill: super::brushes::fill_from_brush(brush.clone()).unwrap(),
                            value_brush: brush,
                            value_resolved: resolved,
                            ..Default::default()
                        }
                    } else {
                        fallback
                    }
                });
                properties_api.on_runtime_property_value_data(move |name, fallback| {
                    if runtime && name == property_name {
                        PropertyValue {
                            value_brush: slint::Color::from_rgb_u8(0, 0, 255).into(),
                            value_resolved: true,
                            ..Default::default()
                        }
                    } else {
                        fallback
                    }
                });
                let hook_value = hooked.clone();
                properties_api.on_hooked_property_value_data(move |name, fallback| {
                    if let Some(brush) = &hook_value
                        && name == property_name
                    {
                        PropertyValue {
                            value_brush: brush.clone(),
                            value_resolved: true,
                            ..Default::default()
                        }
                    } else {
                        fallback
                    }
                });
                api.set_current_element(super::ElementInformation {
                    offset: api.get_current_element().offset + 1,
                    ..api.get_current_element()
                });
                slint::platform::update_timers_and_animations();
                let field = find_element(
                    &editor,
                    &if hooked.is_none() && code.starts_with("root.") {
                        format!("Open {label} in VS Code")
                    } else {
                        format!("{label} color picker")
                    },
                );
                let field_center = field.absolute_position().y + field.size().height / 2.;
                let swatch = i_slint_backend_testing::ElementHandle::find_by_element_id(
                    &editor,
                    "InspectorColorField::swatch-circle",
                )
                .find(|swatch| {
                    (swatch.absolute_position().y + swatch.size().height / 2. - field_center).abs()
                        < 1.
                })
                .expect("field swatch");
                let position = swatch.absolute_position();
                let snapshot = editor.window().take_snapshot().unwrap();
                let pixel = snapshot.as_slice()[(position.y + swatch.size().height / 2.) as usize
                    * snapshot.width() as usize
                    + (position.x + swatch.size().width * 0.75) as usize];
                let actual = [pixel.r, pixel.g, pixel.b];
                let background = *transparent_pixel.get_or_insert(actual);
                if matches!(hooked, Some(slint::Brush::LinearGradient(_))) {
                    let left = snapshot.as_slice()[(position.y + swatch.size().height / 2.)
                        as usize
                        * snapshot.width() as usize
                        + (position.x + swatch.size().width * 0.25) as usize];
                    assert!(left.r > pixel.r && left.b < pixel.b, "{label}: gradient swatch");
                } else {
                    assert_eq!(
                        actual,
                        expected.unwrap_or(background),
                        "{label}: code={code}, resolved={resolved}, runtime={runtime}, hooked={hooked:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn boolean_property_editors_prefer_hooks_then_source_over_runtime() {
        i_slint_backend_testing::init_no_event_loop();
        for (property_name, type_name, label, default) in [
            ("enabled", "Button", "Enabled", true),
            ("read-only", "LineEdit", "Read-only", false),
            ("checked", "CheckBox", "Checked", false),
            ("indeterminate", "ProgressIndicator", "Indeterminate", false),
            ("font-italic", "Text", "Italic", false),
            ("primary", "Button", "Primary", false),
            ("checkable", "Button", "Checked", false),
            ("mouse-drag-pan-enabled", "ScrollView", "Mouse Drag Pan", false),
            ("focus-on-click", "FocusScope", "Focus on Click", true),
            ("focus-on-tab-navigation", "FocusScope", "Focus on Tab Navigation", true),
        ] {
            let editor = super::create_ui().unwrap();
            let api = editor.global::<super::Api>();
            let properties_api = editor.global::<super::Properties>();
            api.on_highlight_positions(|_, _| {
                std::rc::Rc::new(VecModel::from(vec![super::SelectionRectangle::default()])).into()
            });
            editor
                .global::<super::Diagnostics>()
                .set_preview_availability(super::PreviewAvailability::Current);
            api.set_current_element(super::ElementInformation {
                type_name: type_name.into(),
                builtin_type_name: if type_name == "Text" {
                    type_name.into()
                } else {
                    Default::default()
                },
                ..Default::default()
            });
            api.set_selection(super::Selection { highlight_index: 0, ..Default::default() });
            connect_has_property(&properties_api);
            set_test_properties(&properties_api, &["enabled", property_name]);
            editor.show().unwrap();
            editor.window().set_size(slint::LogicalSize::new(1360., 1200.));
            for (source, runtime, hooked, expected) in [
                (None, None, None, default),
                (None, Some(!default), None, default),
                (Some(false), Some(true), None, false),
                (Some(true), Some(false), None, true),
                (Some(false), Some(false), Some(true), true),
                (Some(true), Some(true), Some(false), false),
            ] {
                properties_api.on_source_property_value_data(move |name, fallback| {
                    if name == property_name {
                        PropertyValue {
                            code: source.map(|value| value.to_shared_string()).unwrap_or_default(),
                            value_type: PropertyValueType::Boolean,
                            value_bool: source.unwrap_or(default),
                            value_resolved: true,
                            ..Default::default()
                        }
                    } else if name == "enabled" {
                        PropertyValue {
                            value_type: PropertyValueType::Boolean,
                            value_bool: true,
                            value_resolved: true,
                            ..Default::default()
                        }
                    } else if name == "checked" {
                        PropertyValue {
                            value_type: PropertyValueType::Boolean,
                            ..Default::default()
                        }
                    } else if name == "progress" {
                        super::map_value_and_type_to_property_value(&Type::Float32, &None, "")
                    } else if name == "font-size" {
                        super::map_value_and_type_to_property_value(&Type::LogicalLength, &None, "")
                    } else {
                        fallback
                    }
                });
                properties_api.on_runtime_property_value_data(
                    move |name, fallback| match runtime {
                        Some(value) if name == property_name => PropertyValue {
                            value_resolved: true,
                            value_bool: value,
                            ..Default::default()
                        },
                        _ => fallback,
                    },
                );
                properties_api.on_hooked_property_value_data(move |name, fallback| match hooked {
                    Some(value) if name == property_name => PropertyValue {
                        value_resolved: true,
                        value_bool: value,
                        ..Default::default()
                    },
                    _ => fallback,
                });
                properties_api
                    .set_inspector_generation(properties_api.get_inspector_generation() + 1);
                api.set_current_element(super::ElementInformation {
                    offset: api.get_current_element().offset + 1,
                    ..api.get_current_element()
                });
                slint::platform::update_timers_and_animations();
                let mut controls = i_slint_backend_testing::ElementHandle::find_by_accessible_label(
                    &editor, label,
                );
                let actual = if property_name == "checkable" {
                    Some(controls.next().is_some())
                } else {
                    controls.find_map(|element| element.accessible_checked())
                };
                assert_eq!(
                    actual,
                    Some(expected),
                    "{property_name}: source={source:?}, runtime={runtime:?}, hooked={hooked:?}"
                );
            }
        }
    }

    #[test]
    fn focus_scope_toggles_hide_when_disabled() {
        i_slint_backend_testing::init_no_event_loop();
        let editor = super::create_ui().unwrap();
        let api = editor.global::<super::Api>();
        let properties_api = editor.global::<super::Properties>();
        api.on_highlight_positions(|_, _| {
            std::rc::Rc::new(VecModel::from(vec![super::SelectionRectangle::default()])).into()
        });
        editor
            .global::<super::Diagnostics>()
            .set_preview_availability(super::PreviewAvailability::Current);
        api.set_current_element(super::ElementInformation {
            type_name: "FocusScope".into(),
            ..Default::default()
        });
        api.set_selection(super::Selection { highlight_index: 0, ..Default::default() });
        connect_has_property(&properties_api);
        set_test_properties(
            &properties_api,
            &["enabled", "focus-on-click", "focus-on-tab-navigation"],
        );
        editor.show().unwrap();
        editor.window().set_size(slint::LogicalSize::new(1360., 1200.));
        for enabled in [true, false] {
            properties_api.on_source_property_value_data(move |name, fallback| {
                match name.as_str() {
                    "enabled" | "focus-on-click" | "focus-on-tab-navigation" => PropertyValue {
                        value_type: PropertyValueType::Boolean,
                        value_bool: name != "enabled" || enabled,
                        value_resolved: true,
                        ..Default::default()
                    },
                    _ => fallback,
                }
            });
            properties_api.set_inspector_generation(properties_api.get_inspector_generation() + 1);
            api.set_current_element(super::ElementInformation {
                offset: api.get_current_element().offset + 1,
                ..api.get_current_element()
            });
            slint::platform::update_timers_and_animations();
            for label in ["Focus on Click", "Focus on Tab Navigation"] {
                assert_eq!(
                    i_slint_backend_testing::ElementHandle::find_by_accessible_label(
                        &editor, label
                    )
                    .next()
                    .is_some(),
                    enabled,
                    "{label}: enabled={enabled}"
                );
            }
        }
    }

    #[test]
    fn title_field_follows_selected_element_properties() {
        i_slint_backend_testing::init_no_event_loop();
        let editor = super::EditorUi::new().unwrap();
        let api = editor.global::<super::Api>();
        let properties_api = editor.global::<super::Properties>();
        editor
            .global::<super::Diagnostics>()
            .set_preview_availability(super::PreviewAvailability::Current);
        let mut selection = api.get_selection();
        selection.highlight_index = 0;
        api.set_selection(selection);
        connect_has_property(&properties_api);
        editor.show().unwrap();
        editor.window().set_size(slint::LogicalSize::new(1360., 860.));
        for (type_name, property, expected) in [
            ("GroupBox", "title", true),
            ("RadioGroup", "title", true),
            ("RadioButton", "text", false),
            ("Button", "text", false),
            ("Text", "text", false),
        ] {
            let mut element = api.get_current_element();
            element.type_name = type_name.into();
            api.set_current_element(element);
            set_test_properties(&properties_api, &[property]);
            slint::platform::update_timers_and_animations();
            assert_eq!(
                i_slint_backend_testing::ElementHandle::find_by_accessible_label(&editor, "Title")
                    .next()
                    .is_some(),
                expected,
                "{type_name}"
            );
        }
    }

    #[test]
    fn title_field_commits_inspector_edit() {
        i_slint_backend_testing::init_no_event_loop();
        let editor = super::EditorUi::new().unwrap();
        let api = editor.global::<super::Api>();
        let properties_api = editor.global::<super::Properties>();
        editor
            .global::<super::Diagnostics>()
            .set_preview_availability(super::PreviewAvailability::Current);
        let mut element = api.get_current_element();
        element.type_name = "GroupBox".into();
        element.source_uri = "file:///test.slint".into();
        api.set_current_element(element);
        let mut selection = api.get_selection();
        selection.highlight_index = 0;
        api.set_selection(selection);
        properties_api.on_string_to_code(super::convert_simple_string);
        let previews = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let recorded = previews.clone();
        properties_api.on_inspector_preview(move |name, value| {
            recorded.borrow_mut().push((name.to_string(), value.code.to_string()));
            true
        });
        let committed = std::rc::Rc::new(std::cell::Cell::new(false));
        let recorded = committed.clone();
        properties_api.on_inspector_commit(move || {
            recorded.set(true);
            true
        });
        connect_has_property(&properties_api);
        set_test_properties(&properties_api, &["title"]);
        editor.show().unwrap();
        editor.window().set_size(slint::LogicalSize::new(1360., 860.));
        slint::platform::update_timers_and_animations();
        let field =
            i_slint_backend_testing::ElementHandle::find_by_accessible_label(&editor, "Title")
                .find(|element| {
                    element.accessible_role()
                        == Some(i_slint_backend_testing::AccessibleRole::TextInput)
                })
                .unwrap();
        field.set_accessible_value("Settings");
        assert_eq!(*previews.borrow(), [("title".to_string(), "\"Settings\"".to_string())]);
        assert!(committed.get());
    }

    #[test]
    fn unchanged_text_draft_cancels_preview_on_blur() {
        use slint::platform::Key;

        i_slint_backend_testing::init_no_event_loop();
        let editor = super::EditorUi::new().unwrap();
        let api = editor.global::<super::Api>();
        let properties_api = editor.global::<super::Properties>();
        editor
            .global::<super::Diagnostics>()
            .set_preview_availability(super::PreviewAvailability::Current);
        api.set_current_element(super::ElementInformation {
            type_name: "GroupBox".into(),
            source_uri: "file:///test.slint".into(),
            ..Default::default()
        });
        let mut selection = api.get_selection();
        selection.highlight_index = 0;
        api.set_selection(selection);
        connect_has_property(&properties_api);
        set_test_properties(&properties_api, &["title"]);
        properties_api.on_source_property_value_data(|name, fallback| {
            if name == "title" {
                PropertyValue {
                    value_type: PropertyValueType::String,
                    code: "\"Original\"".into(),
                    value_string: "Original".into(),
                    ..Default::default()
                }
            } else {
                fallback
            }
        });
        let previews = std::rc::Rc::new(std::cell::Cell::new(0));
        let calls = previews.clone();
        properties_api.on_inspector_preview(move |_, _| {
            calls.set(calls.get() + 1);
            true
        });
        let cancellations = std::rc::Rc::new(std::cell::Cell::new(0));
        let calls = cancellations.clone();
        properties_api.on_inspector_cancel(move || calls.set(calls.get() + 1));
        editor.show().unwrap();
        editor.window().set_size(slint::LogicalSize::new(1360., 2000.));
        slint::platform::update_timers_and_animations();
        let field =
            i_slint_backend_testing::ElementHandle::find_by_accessible_label(&editor, "Title")
                .find(|element| {
                    element.accessible_role()
                        == Some(i_slint_backend_testing::AccessibleRole::TextInput)
                })
                .unwrap();
        field.invoke_accessible_default_action();
        test_press_key(&editor, "Draft".into());
        assert_eq!(field.accessible_value().as_deref(), Some("Draft"));
        editor.window().dispatch_event(WindowEvent::KeyPressed { text: Key::Control.into() });
        test_press_key(&editor, "a".into());
        editor.window().dispatch_event(WindowEvent::KeyReleased { text: Key::Control.into() });
        test_press_key(&editor, "Original".into());
        assert_eq!(field.accessible_value().as_deref(), Some("Original"));
        assert!(previews.get() >= 2);
        assert_eq!(cancellations.get(), 0);
        test_press_key(&editor, Key::Tab.into());
        assert_eq!(cancellations.get(), 1);
    }

    #[test]
    fn clean_text_field_routes_undo_after_successful_and_failed_compilation() {
        use slint::platform::Key;

        i_slint_backend_testing::init_no_event_loop();
        for editable in [true, false] {
            let editor = super::EditorUi::new().unwrap();
            let api = editor.global::<super::Api>();
            let properties_api = editor.global::<super::Properties>();
            editor
                .global::<super::Diagnostics>()
                .set_preview_availability(super::PreviewAvailability::Current);
            api.set_current_element(super::ElementInformation {
                type_name: "GroupBox".into(),
                ..Default::default()
            });
            let mut selection = api.get_selection();
            selection.highlight_index = 0;
            api.set_selection(selection);
            connect_has_property(&properties_api);
            set_test_properties(&properties_api, &["title"]);
            api.set_has_undo(true);
            let undo_count = std::rc::Rc::new(std::cell::Cell::new(0));
            let calls = undo_count.clone();
            api.on_undo(move || calls.set(calls.get() + 1));
            editor.show().unwrap();
            editor.window().set_size(slint::LogicalSize::new(1360., 2000.));
            slint::platform::update_timers_and_animations();
            let field =
                i_slint_backend_testing::ElementHandle::find_by_accessible_label(&editor, "Title")
                    .find(|element| {
                        element.accessible_role()
                            == Some(i_slint_backend_testing::AccessibleRole::TextInput)
                    })
                    .unwrap();
            field.invoke_accessible_default_action();
            editor.global::<super::CanvasView>().set_nudging(true);
            if !editable {
                editor
                    .global::<super::Diagnostics>()
                    .set_preview_availability(super::PreviewAvailability::Stale);
            }
            editor.window().dispatch_event(WindowEvent::KeyPressed { text: Key::Control.into() });
            test_press_key(&editor, "z".into());
            editor.window().dispatch_event(WindowEvent::KeyReleased { text: Key::Control.into() });
            assert_eq!(undo_count.get(), 1);
            assert!(!editor.global::<super::CanvasView>().get_nudging());
        }
    }

    fn test_press_key(editor: &super::EditorUi, text: SharedString) {
        editor.window().dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
        editor.window().dispatch_event(WindowEvent::KeyReleased { text });
        slint::platform::update_timers_and_animations();
    }

    #[test]
    fn placeholder_field_follows_selected_element_properties() {
        i_slint_backend_testing::init_no_event_loop();
        let editor = super::EditorUi::new().unwrap();
        let api = editor.global::<super::Api>();
        let properties_api = editor.global::<super::Properties>();
        editor
            .global::<super::Diagnostics>()
            .set_preview_availability(super::PreviewAvailability::Current);
        let mut selection = api.get_selection();
        selection.highlight_index = 0;
        api.set_selection(selection);
        connect_has_property(&properties_api);
        editor.show().unwrap();
        editor.window().set_size(slint::LogicalSize::new(1360., 860.));
        for (type_name, property, expected) in [
            ("LineEdit", "placeholder-text", true),
            ("TextEdit", "placeholder-text", true),
            ("TextInput", "text", false),
            ("Button", "text", false),
            ("Text", "text", false),
        ] {
            let mut element = api.get_current_element();
            element.type_name = type_name.into();
            api.set_current_element(element);
            set_test_properties(&properties_api, &[property]);
            slint::platform::update_timers_and_animations();
            assert_eq!(
                i_slint_backend_testing::ElementHandle::find_by_accessible_label(
                    &editor,
                    "Placeholder text"
                )
                .next()
                .is_some(),
                expected,
                "{type_name}"
            );
        }
    }

    #[test]
    fn placeholder_field_commits_code_binding() {
        i_slint_backend_testing::init_no_event_loop();
        let editor = super::EditorUi::new().unwrap();
        let api = editor.global::<super::Api>();
        let properties_api = editor.global::<super::Properties>();
        editor
            .global::<super::Diagnostics>()
            .set_preview_availability(super::PreviewAvailability::Current);
        let mut element = api.get_current_element();
        element.type_name = "LineEdit".into();
        element.source_uri = "file:///test.slint".into();
        api.set_current_element(element);
        let mut selection = api.get_selection();
        selection.highlight_index = 0;
        api.set_selection(selection);
        properties_api.on_test_code_binding(|_, _, _, _, _| true);
        let commits = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let recorded = commits.clone();
        properties_api.on_set_code_binding(move |_, _, _, name, value| {
            recorded.borrow_mut().push((name.to_string(), value.to_string()));
            true
        });
        connect_has_property(&properties_api);
        set_test_properties(&properties_api, &["placeholder-text"]);
        editor.show().unwrap();
        editor.window().set_size(slint::LogicalSize::new(1360., 860.));
        slint::platform::update_timers_and_animations();
        let field = i_slint_backend_testing::ElementHandle::find_by_accessible_label(
            &editor,
            "Placeholder text",
        )
        .find(|element| {
            element.accessible_role() == Some(i_slint_backend_testing::AccessibleRole::TextInput)
        })
        .unwrap();
        field.set_accessible_value("\"Enter a name\"");
        assert_eq!(
            *commits.borrow(),
            [("placeholder-text".to_string(), "\"Enter a name\"".to_string())]
        );
    }

    #[test]
    fn read_only_switch_follows_selected_element_properties() {
        i_slint_backend_testing::init_no_event_loop();
        let editor = super::EditorUi::new().unwrap();
        let api = editor.global::<super::Api>();
        let properties_api = editor.global::<super::Properties>();
        editor
            .global::<super::Diagnostics>()
            .set_preview_availability(super::PreviewAvailability::Current);
        let mut selection = api.get_selection();
        selection.highlight_index = 0;
        api.set_selection(selection);
        connect_has_property(&properties_api);
        editor.show().unwrap();
        editor.window().set_size(slint::LogicalSize::new(1360., 860.));
        for (type_name, property, expected) in [
            ("LineEdit", "read-only", true),
            ("SpinBox", "read-only", true),
            ("TextEdit", "read-only", true),
            ("TextInput", "read-only", true),
            ("Button", "enabled", false),
            ("CheckBox", "checked", false),
            ("TouchArea", "enabled", false),
            ("Text", "text", false),
        ] {
            let mut element = api.get_current_element();
            element.type_name = type_name.into();
            api.set_current_element(element);
            set_test_properties(&properties_api, &["enabled", property]);
            slint::platform::update_timers_and_animations();
            assert_eq!(
                i_slint_backend_testing::ElementHandle::find_by_accessible_label(
                    &editor,
                    "Read-only"
                )
                .next()
                .is_some(),
                expected,
                "{type_name}"
            );
        }
    }

    #[test]
    fn read_only_switch_commits_typed_property() {
        i_slint_backend_testing::init_no_event_loop();
        let editor = super::EditorUi::new().unwrap();
        let api = editor.global::<super::Api>();
        let properties_api = editor.global::<super::Properties>();
        editor
            .global::<super::Diagnostics>()
            .set_preview_availability(super::PreviewAvailability::Current);
        let mut element = api.get_current_element();
        element.type_name = "TextEdit".into();
        element.source_uri = "file:///test.slint".into();
        api.set_current_element(element);
        let mut selection = api.get_selection();
        selection.highlight_index = 0;
        api.set_selection(selection);
        properties_api.on_inspector_commit(|| true);
        let commits = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let recorded = commits.clone();
        properties_api.on_inspector_preview(move |name, value| {
            assert_eq!(value.kind, super::PropertyEditKind::Boolean);
            recorded.borrow_mut().push((name.to_string(), value.boolean));
            true
        });
        connect_has_property(&properties_api);
        set_test_properties(&properties_api, &["enabled", "read-only"]);
        editor.show().unwrap();
        editor.window().set_size(slint::LogicalSize::new(1360., 860.));
        slint::platform::update_timers_and_animations();
        let switch =
            i_slint_backend_testing::ElementHandle::find_by_accessible_label(&editor, "Read-only")
                .find(|element| element.accessible_checked().is_some())
                .unwrap();
        switch.invoke_accessible_default_action();
        assert_eq!(*commits.borrow(), [("read-only".to_string(), true)]);
        assert_eq!(switch.accessible_checked(), Some(true));
    }

    #[test]
    fn checked_section_follows_selected_element_properties() {
        i_slint_backend_testing::init_no_event_loop();
        let editor = super::EditorUi::new().unwrap();
        let api = editor.global::<super::Api>();
        let properties_api = editor.global::<super::Properties>();
        editor
            .global::<super::Diagnostics>()
            .set_preview_availability(super::PreviewAvailability::Current);
        let mut selection = api.get_selection();
        selection.highlight_index = 0;
        api.set_selection(selection);
        editor.show().unwrap();
        editor.window().set_size(slint::LogicalSize::new(1360., 860.));
        for (type_name, properties, expected) in [
            ("CheckBox", &[("checked", Type::Bool)][..], true),
            ("Switch", &[("checked", Type::Bool)][..], true),
            ("Button", &[("checked", Type::Bool), ("checkable", Type::Bool)][..], false),
            ("Custom", &[("checked", Type::String)][..], false),
            ("Rectangle", &[][..], false),
        ] {
            let mut element = api.get_current_element();
            element.type_name = type_name.into();
            api.set_current_element(element);
            set_typed_properties(&properties_api, properties);
            slint::platform::update_timers_and_animations();
            assert_eq!(
                i_slint_backend_testing::ElementHandle::find_by_accessible_label(
                    &editor, "Checked"
                )
                .next()
                .is_some(),
                expected,
                "{type_name}"
            );
        }
    }

    #[test]
    fn primary_section_follows_selected_element_properties() {
        i_slint_backend_testing::init_no_event_loop();
        let editor = super::EditorUi::new().unwrap();
        let api = editor.global::<super::Api>();
        let properties_api = editor.global::<super::Properties>();
        editor
            .global::<super::Diagnostics>()
            .set_preview_availability(super::PreviewAvailability::Current);
        let mut selection = api.get_selection();
        selection.highlight_index = 0;
        api.set_selection(selection);
        api.on_highlight_positions(|_, _| {
            std::rc::Rc::new(VecModel::from(vec![super::SelectionRectangle {
                width: 100.,
                height: 20.,
                describes_element: true,
                ..Default::default()
            }]))
            .into()
        });
        editor.show().unwrap();
        editor.window().set_size(slint::LogicalSize::new(1360., 860.));
        for (type_name, properties, expected) in [
            ("Button", &[("primary", Type::Bool)][..], true),
            ("StandardButton", &[("primary", Type::Bool)][..], true),
            ("Custom", &[("primary", Type::String)][..], false),
            ("CheckBox", &[("checked", Type::Bool)][..], false),
        ] {
            let mut element = api.get_current_element();
            element.type_name = type_name.into();
            api.set_current_element(element);
            set_typed_properties(&properties_api, properties);
            slint::platform::update_timers_and_animations();
            assert_eq!(
                i_slint_backend_testing::ElementHandle::find_by_accessible_label(
                    &editor, "Primary"
                )
                .next()
                .is_some(),
                expected,
                "{type_name}"
            );
        }
    }

    #[test]
    fn primary_switch_commits_typed_property() {
        i_slint_backend_testing::init_no_event_loop();
        let editor = super::EditorUi::new().unwrap();
        let api = editor.global::<super::Api>();
        let properties_api = editor.global::<super::Properties>();
        editor
            .global::<super::Diagnostics>()
            .set_preview_availability(super::PreviewAvailability::Current);
        let mut element = api.get_current_element();
        element.type_name = "StandardButton".into();
        element.source_uri = "file:///test.slint".into();
        api.set_current_element(element);
        let mut selection = api.get_selection();
        selection.highlight_index = 0;
        api.set_selection(selection);
        api.on_highlight_positions(|_, _| {
            std::rc::Rc::new(VecModel::from(vec![super::SelectionRectangle {
                width: 100.,
                height: 20.,
                describes_element: true,
                ..Default::default()
            }]))
            .into()
        });
        set_typed_properties(&properties_api, &[("primary", Type::Bool)]);
        properties_api.on_inspector_commit(|| true);
        let commits = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let recorded = commits.clone();
        properties_api.on_inspector_preview(move |name, value| {
            assert_eq!(value.kind, super::PropertyEditKind::Boolean);
            recorded.borrow_mut().push((name.to_string(), value.boolean));
            true
        });
        editor.show().unwrap();
        editor.window().set_size(slint::LogicalSize::new(1360., 860.));
        slint::platform::update_timers_and_animations();
        let switch =
            i_slint_backend_testing::ElementHandle::find_by_accessible_label(&editor, "Primary")
                .find(|element| element.accessible_checked().is_some())
                .unwrap();
        switch.invoke_accessible_default_action();
        assert_eq!(*commits.borrow(), [("primary".to_string(), true)]);
        assert_eq!(switch.accessible_checked(), Some(true));
    }

    #[test]
    fn colorize_icon_section_follows_selected_element_properties() {
        i_slint_backend_testing::init_no_event_loop();
        let editor = super::EditorUi::new().unwrap();
        let api = editor.global::<super::Api>();
        let properties_api = editor.global::<super::Properties>();
        editor
            .global::<super::Diagnostics>()
            .set_preview_availability(super::PreviewAvailability::Current);
        let mut selection = api.get_selection();
        selection.highlight_index = 0;
        api.set_selection(selection);
        api.on_highlight_positions(|_, _| {
            std::rc::Rc::new(VecModel::from(vec![super::SelectionRectangle {
                width: 100.,
                height: 20.,
                describes_element: true,
                ..Default::default()
            }]))
            .into()
        });
        editor.show().unwrap();
        editor.window().set_size(slint::LogicalSize::new(1360., 860.));
        for (type_name, properties, expected) in [
            ("Button", &[("colorize-icon", Type::Bool)][..], true),
            ("StandardButton", &[("primary", Type::Bool)][..], false),
            ("CheckBox", &[("checked", Type::Bool)][..], false),
        ] {
            let mut element = api.get_current_element();
            element.type_name = type_name.into();
            api.set_current_element(element);
            set_typed_properties(&properties_api, properties);
            slint::platform::update_timers_and_animations();
            assert_eq!(
                i_slint_backend_testing::ElementHandle::find_by_accessible_label(
                    &editor,
                    "Colorize Icon"
                )
                .next()
                .is_some(),
                expected,
                "{type_name}"
            );
        }
    }

    #[test]
    fn colorize_icon_switch_commits_typed_property() {
        i_slint_backend_testing::init_no_event_loop();
        let editor = super::EditorUi::new().unwrap();
        let api = editor.global::<super::Api>();
        editor
            .global::<super::Diagnostics>()
            .set_preview_availability(super::PreviewAvailability::Current);
        let mut element = api.get_current_element();
        element.type_name = "Button".into();
        element.source_uri = "file:///test.slint".into();
        api.set_current_element(element);
        let mut selection = api.get_selection();
        selection.highlight_index = 0;
        api.set_selection(selection);
        api.on_highlight_positions(|_, _| {
            std::rc::Rc::new(VecModel::from(vec![super::SelectionRectangle {
                width: 100.,
                height: 20.,
                describes_element: true,
                ..Default::default()
            }]))
            .into()
        });
        let properties_api = editor.global::<super::Properties>();
        set_typed_properties(&properties_api, &[("colorize-icon", Type::Bool)]);
        properties_api.on_inspector_commit(|| true);
        let commits = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let recorded = commits.clone();
        properties_api.on_inspector_preview(move |name, value| {
            assert_eq!(value.kind, super::PropertyEditKind::Boolean);
            recorded.borrow_mut().push((name.to_string(), value.boolean));
            true
        });
        editor.show().unwrap();
        editor.window().set_size(slint::LogicalSize::new(1360., 1200.));
        slint::platform::update_timers_and_animations();
        let switch = i_slint_backend_testing::ElementHandle::find_by_accessible_label(
            &editor,
            "Colorize Icon",
        )
        .find(|element| element.accessible_checked().is_some())
        .unwrap();
        switch.invoke_accessible_default_action();
        assert_eq!(*commits.borrow(), [("colorize-icon".to_string(), true)]);
        assert_eq!(switch.accessible_checked(), Some(true));
    }

    #[test]
    fn progress_section_follows_selected_element_properties() {
        i_slint_backend_testing::init_no_event_loop();
        let editor = super::EditorUi::new().unwrap();
        let api = editor.global::<super::Api>();
        let properties_api = editor.global::<super::Properties>();
        editor
            .global::<super::Diagnostics>()
            .set_preview_availability(super::PreviewAvailability::Current);
        let mut selection = api.get_selection();
        selection.highlight_index = 0;
        api.set_selection(selection);
        api.on_highlight_positions(|_, _| {
            std::rc::Rc::new(VecModel::from(vec![super::SelectionRectangle {
                width: 100.,
                height: 20.,
                describes_element: true,
                ..Default::default()
            }]))
            .into()
        });
        editor.show().unwrap();
        editor.window().set_size(slint::LogicalSize::new(1360., 860.));
        for (type_name, properties, expected) in [
            (
                "ProgressIndicator",
                &[("progress", Type::Float32), ("indeterminate", Type::Bool)][..],
                true,
            ),
            ("Spinner", &[("progress", Type::Float32), ("indeterminate", Type::Bool)][..], true),
            ("Custom", &[("progress", Type::Float32)][..], false),
            ("Slider", &[("value", Type::Float32)][..], false),
            (
                "Custom",
                &[("progress", Type::LogicalLength), ("indeterminate", Type::Bool)][..],
                false,
            ),
        ] {
            let mut element = api.get_current_element();
            element.type_name = type_name.into();
            api.set_current_element(element);
            set_typed_properties(&properties_api, properties);
            slint::platform::update_timers_and_animations();
            for label in ["Indeterminate", "Progress value"] {
                assert_eq!(
                    i_slint_backend_testing::ElementHandle::find_by_accessible_label(
                        &editor, label
                    )
                    .next()
                    .is_some(),
                    expected,
                    "{type_name}: {label}"
                );
            }
        }
    }

    #[test]
    fn current_index_section_follows_selected_element_properties() {
        i_slint_backend_testing::init_no_event_loop();
        let editor = super::EditorUi::new().unwrap();
        let api = editor.global::<super::Api>();
        let properties_api = editor.global::<super::Properties>();
        editor
            .global::<super::Diagnostics>()
            .set_preview_availability(super::PreviewAvailability::Current);
        let mut selection = api.get_selection();
        selection.highlight_index = 0;
        api.set_selection(selection);
        api.on_highlight_positions(|_, _| {
            std::rc::Rc::new(VecModel::from(vec![super::SelectionRectangle {
                width: 100.,
                height: 20.,
                describes_element: true,
                ..Default::default()
            }]))
            .into()
        });
        editor.show().unwrap();
        editor.window().set_size(slint::LogicalSize::new(1360., 860.));
        for (type_name, properties, expected) in [
            ("ComboBox", &[("current-index", Type::Int32)][..], true),
            ("CustomTabs", &[("current-index", Type::Int32)][..], true),
            ("CustomRadioGroup", &[("orientation", builtin_enum("Orientation"))][..], false),
            ("Custom", &[("current-index", Type::String)][..], false),
        ] {
            let mut element = api.get_current_element();
            element.type_name = type_name.into();
            api.set_current_element(element);
            set_typed_properties(&properties_api, properties);
            slint::platform::update_timers_and_animations();
            assert_eq!(
                i_slint_backend_testing::ElementHandle::find_by_accessible_label(
                    &editor,
                    "Current index"
                )
                .next()
                .is_some(),
                expected,
                "{type_name}"
            );
        }
    }

    #[test]
    fn inline_text_preserves_input_before_the_first_timer_tick() {
        i_slint_backend_testing::init_no_event_loop();
        let editor = super::create_ui().unwrap();
        editor
            .global::<super::Diagnostics>()
            .set_preview_availability(super::PreviewAvailability::Current);
        let api = editor.global::<super::Api>();
        api.set_current_element(super::ElementInformation {
            type_name: "Text".into(),
            ..Default::default()
        });
        api.set_selection(super::Selection { highlight_index: 0, ..Default::default() });
        api.on_highlight_positions(|_, _| {
            std::rc::Rc::new(VecModel::from(vec![super::SelectionRectangle {
                x: 40.,
                y: 40.,
                width: 180.,
                height: 30.,
                describes_element: true,
                ..Default::default()
            }]))
            .into()
        });
        let inline = editor.global::<super::InlineTextEdit>();
        inline.on_begin(|| super::InlineTextEditStart {
            success: true,
            text: "Text".into(),
            ..Default::default()
        });
        let committed = std::rc::Rc::new(std::cell::RefCell::new(SharedString::default()));
        let result = committed.clone();
        inline.on_commit(move |text| {
            *result.borrow_mut() = text;
            true
        });
        editor.show().unwrap();
        slint::platform::update_timers_and_animations();
        editor.invoke_focus_editor();
        inline.set_active(true);
        i_slint_core::window::WindowInner::from_pub(editor.window())
            .context()
            .run_change_handlers();
        let input = find_element(&editor, "Inline text editor");
        assert_eq!(input.accessible_value().unwrap(), "Text");
        for character in "Undo me".chars() {
            let text: SharedString = character.to_string().into();
            editor.window().dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
            editor.window().dispatch_event(WindowEvent::KeyReleased { text });
            slint::platform::update_timers_and_animations();
        }
        editor
            .window()
            .dispatch_event(WindowEvent::KeyPressed { text: slint::platform::Key::Return.into() });
        assert_eq!(*committed.borrow(), "Undo me");
    }

    #[test]
    fn input_type_combo_follows_selected_element_properties() {
        i_slint_backend_testing::init_no_event_loop();
        let editor = super::EditorUi::new().unwrap();
        let api = editor.global::<super::Api>();
        let properties_api = editor.global::<super::Properties>();
        properties_api.on_enum_options(super::enum_options);
        editor
            .global::<super::Diagnostics>()
            .set_preview_availability(super::PreviewAvailability::Current);
        let mut selection = api.get_selection();
        selection.highlight_index = 0;
        api.set_selection(selection);
        api.on_highlight_positions(|_, _| {
            std::rc::Rc::new(VecModel::from(vec![super::SelectionRectangle {
                width: 200.,
                height: 30.,
                ..Default::default()
            }]))
            .into()
        });
        editor.show().unwrap();
        editor.window().set_size(slint::LogicalSize::new(1360., 860.));
        for (type_name, properties, expected) in [
            ("LineEdit", &[("input-type", builtin_enum("InputType"))][..], true),
            ("TextInput", &[("input-type", builtin_enum("InputType"))][..], true),
            ("TextEdit", &[("wrap", builtin_enum("TextWrap"))][..], false),
            ("Custom", &[("input-type", Type::String)][..], false),
        ] {
            let mut element = api.get_current_element();
            element.type_name = type_name.into();
            api.set_current_element(element);
            set_typed_properties(&properties_api, properties);
            slint::platform::update_timers_and_animations();
            assert_eq!(
                i_slint_backend_testing::ElementHandle::find_by_accessible_label(
                    &editor,
                    "Input Type"
                )
                .next()
                .is_some(),
                expected,
                "{type_name}"
            );
        }
    }

    #[test]
    fn mouse_cursor_combo_follows_selected_element_type() {
        i_slint_backend_testing::init_no_event_loop();
        let editor = super::EditorUi::new().unwrap();
        let api = editor.global::<super::Api>();
        editor
            .global::<super::Diagnostics>()
            .set_preview_availability(super::PreviewAvailability::Current);
        let mut selection = api.get_selection();
        selection.highlight_index = 0;
        api.set_selection(selection);
        api.on_highlight_positions(|_, _| {
            std::rc::Rc::new(VecModel::from(vec![super::SelectionRectangle {
                width: 100.,
                height: 100.,
                ..Default::default()
            }]))
            .into()
        });
        editor.show().unwrap();
        editor.window().set_size(slint::LogicalSize::new(1360., 860.));
        for (type_name, expected) in [("TouchArea", true), ("Rectangle", false), ("Text", false)] {
            let mut element = api.get_current_element();
            element.type_name = type_name.into();
            element.builtin_type_name = type_name.into();
            api.set_current_element(element);
            slint::platform::update_timers_and_animations();
            assert_eq!(
                i_slint_backend_testing::ElementHandle::find_by_accessible_label(
                    &editor,
                    "Mouse Cursor"
                )
                .next()
                .is_some(),
                expected,
                "{type_name}"
            );
        }
    }

    #[test]
    fn standard_button_kind_combo_follows_selected_element_properties() {
        i_slint_backend_testing::init_no_event_loop();
        let editor = super::EditorUi::new().unwrap();
        let api = editor.global::<super::Api>();
        let properties_api = editor.global::<super::Properties>();
        properties_api.on_enum_options(super::enum_options);
        editor
            .global::<super::Diagnostics>()
            .set_preview_availability(super::PreviewAvailability::Current);
        let mut selection = api.get_selection();
        selection.highlight_index = 0;
        api.set_selection(selection);
        api.on_highlight_positions(|_, _| {
            std::rc::Rc::new(VecModel::from(vec![super::SelectionRectangle {
                width: 100.,
                height: 30.,
                ..Default::default()
            }]))
            .into()
        });
        editor.show().unwrap();
        editor.window().set_size(slint::LogicalSize::new(1360., 860.));
        for (type_name, properties, expected) in [
            ("StandardButton", &[("kind", builtin_enum("StandardButtonKind"))][..], true),
            ("Button", &[("primary", Type::Bool)][..], false),
            ("Custom", &[("kind", Type::String)][..], false),
            ("Custom", &[("kind", builtin_enum("Orientation"))][..], false),
        ] {
            let mut element = api.get_current_element();
            element.type_name = type_name.into();
            api.set_current_element(element);
            set_typed_properties(&properties_api, properties);
            slint::platform::update_timers_and_animations();
            assert_eq!(
                i_slint_backend_testing::ElementHandle::find_by_accessible_label(
                    &editor,
                    "Button Kind"
                )
                .next()
                .is_some(),
                expected,
                "{type_name}"
            );
        }
    }

    #[test]
    fn alignment_rows_follow_selected_element_properties() {
        i_slint_backend_testing::init_no_event_loop();
        let editor = super::EditorUi::new().unwrap();
        let api = editor.global::<super::Api>();
        let properties_api = editor.global::<super::Properties>();
        properties_api.on_enum_options(super::enum_options);
        editor
            .global::<super::Diagnostics>()
            .set_preview_availability(super::PreviewAvailability::Current);
        let mut selection = api.get_selection();
        selection.highlight_index = 0;
        api.set_selection(selection);
        api.on_highlight_positions(|_, _| {
            std::rc::Rc::new(VecModel::from(vec![super::SelectionRectangle {
                width: 200.,
                height: 30.,
                ..Default::default()
            }]))
            .into()
        });
        editor.show().unwrap();
        editor.window().set_size(slint::LogicalSize::new(1360., 1600.));
        for (type_name, properties, horizontal, vertical) in [
            (
                "Text",
                &[
                    ("horizontal-alignment", builtin_enum("TextHorizontalAlignment")),
                    ("vertical-alignment", builtin_enum("TextVerticalAlignment")),
                ][..],
                true,
                true,
            ),
            (
                "StyledText",
                &[
                    ("horizontal-alignment", builtin_enum("TextHorizontalAlignment")),
                    ("vertical-alignment", builtin_enum("TextVerticalAlignment")),
                ][..],
                true,
                true,
            ),
            (
                "LineEdit",
                &[("horizontal-alignment", builtin_enum("TextHorizontalAlignment"))][..],
                true,
                false,
            ),
            (
                "Image",
                &[
                    ("horizontal-alignment", builtin_enum("ImageHorizontalAlignment")),
                    ("vertical-alignment", builtin_enum("ImageVerticalAlignment")),
                ][..],
                false,
                false,
            ),
            ("Rectangle", &[][..], false, false),
        ] {
            let mut element = api.get_current_element();
            element.type_name = type_name.into();
            element.builtin_type_name = type_name.into();
            api.set_current_element(element);
            set_typed_properties(&properties_api, properties);
            slint::platform::update_timers_and_animations();
            for (label, expected) in
                [("Horizontal Alignment", horizontal), ("Vertical Alignment", vertical)]
            {
                assert_eq!(
                    i_slint_backend_testing::ElementHandle::find_by_accessible_label(
                        &editor, label
                    )
                    .next()
                    .is_some(),
                    expected,
                    "{type_name}: {label}"
                );
            }
        }
    }

    #[test]
    fn alignment_buttons_follow_source_and_temporary_overrides() {
        fn alignment(name: &str, value: &str) -> PropertyValue {
            let enum_name = if name == "horizontal-alignment" {
                "TextHorizontalAlignment"
            } else {
                "TextVerticalAlignment"
            };
            let ty =
                i_slint_compiler::typeregister::TypeRegister::builtin().borrow().lookup(enum_name);
            super::map_value_and_type_to_property_value(
                &ty,
                &Some(slint_interpreter::Value::EnumerationValue(enum_name.into(), value.into())),
                "",
            )
        }

        i_slint_backend_testing::init_no_event_loop();
        let editor = super::EditorUi::new().unwrap();
        let api = editor.global::<super::Api>();
        let properties_api = editor.global::<super::Properties>();
        editor
            .global::<super::Diagnostics>()
            .set_preview_availability(super::PreviewAvailability::Current);
        let mut selection = api.get_selection();
        selection.highlight_index = 0;
        api.set_selection(selection);
        api.on_highlight_positions(|_, _| {
            std::rc::Rc::new(VecModel::from(vec![super::SelectionRectangle {
                width: 200.,
                height: 30.,
                ..Default::default()
            }]))
            .into()
        });
        properties_api.on_enum_options(super::enum_options);
        properties_api.on_combo_option_index(super::combo_option_index);
        properties_api.on_source_property_value_data(|name, fallback| match name.as_str() {
            "horizontal-alignment" => alignment(&name, "start"),
            "vertical-alignment" => alignment(&name, "top"),
            _ => fallback,
        });
        let overrides = std::rc::Rc::pin(i_slint_core::Property::new(None::<(&str, &str)>));
        let hooked = overrides.clone();
        properties_api.on_hooked_property_value_data(move |name, fallback| {
            match (name.as_str(), hooked.as_ref().get()) {
                ("horizontal-alignment", Some((value, _)))
                | ("vertical-alignment", Some((_, value))) => alignment(&name, value),
                _ => fallback,
            }
        });
        api.set_current_element(super::ElementInformation {
            type_name: "Text".into(),
            builtin_type_name: "Text".into(),
            ..Default::default()
        });
        editor.show().unwrap();
        editor.window().set_size(slint::LogicalSize::new(1360., 1600.));
        for (value, horizontal, vertical) in [
            (None, "Align left", "Align top"),
            (Some(("end", "bottom")), "Align right", "Align bottom"),
            (Some(("center", "center")), "Align center", "Align middle"),
            (None, "Align left", "Align top"),
        ] {
            overrides.as_ref().set(value);
            slint::platform::update_timers_and_animations();
            for label in [horizontal, vertical] {
                assert_eq!(
                    find_element(&editor, label).accessible_checked(),
                    Some(true),
                    "{label}"
                );
            }
        }
    }

    #[test]
    fn layout_alignment_rows_follow_selected_element_type() {
        i_slint_backend_testing::init_no_event_loop();
        let editor = super::EditorUi::new().unwrap();
        let api = editor.global::<super::Api>();
        editor
            .global::<super::Diagnostics>()
            .set_preview_availability(super::PreviewAvailability::Current);
        let mut selection = api.get_selection();
        selection.highlight_index = 0;
        api.set_selection(selection);
        api.on_highlight_positions(|_, _| {
            std::rc::Rc::new(VecModel::from(vec![super::SelectionRectangle {
                width: 200.,
                height: 200.,
                ..Default::default()
            }]))
            .into()
        });
        editor.show().unwrap();
        editor.window().set_size(slint::LogicalSize::new(1360., 1200.));
        for (type_name, alignment, flexbox) in [
            ("HorizontalLayout", true, false),
            ("VerticalLayout", true, false),
            ("FlexboxLayout", true, true),
            ("GridLayout", false, false),
            ("Rectangle", false, false),
        ] {
            let mut element = api.get_current_element();
            element.type_name = type_name.into();
            element.builtin_type_name = type_name.into();
            api.set_current_element(element);
            slint::platform::update_timers_and_animations();
            for (label, expected) in [
                ("Flex Direction", flexbox),
                ("Layout Alignment", alignment),
                ("Cross Axis Line Alignment", flexbox),
            ] {
                assert_eq!(
                    i_slint_backend_testing::ElementHandle::find_by_accessible_label(
                        &editor, label
                    )
                    .next()
                    .is_some(),
                    expected,
                    "{type_name}: {label}"
                );
            }
        }
    }

    #[test]
    fn scrollbar_policy_combos_follow_selected_element_properties() {
        i_slint_backend_testing::init_no_event_loop();
        let editor = super::EditorUi::new().unwrap();
        let api = editor.global::<super::Api>();
        let properties_api = editor.global::<super::Properties>();
        editor
            .global::<super::Diagnostics>()
            .set_preview_availability(super::PreviewAvailability::Current);
        let mut selection = api.get_selection();
        selection.highlight_index = 0;
        api.set_selection(selection);
        api.on_highlight_positions(|_, _| {
            std::rc::Rc::new(VecModel::from(vec![super::SelectionRectangle {
                width: 200.,
                height: 200.,
                ..Default::default()
            }]))
            .into()
        });
        connect_has_property(&properties_api);
        editor.show().unwrap();
        editor.window().set_size(slint::LogicalSize::new(1360., 860.));
        for (type_name, property, expected) in [
            ("ScrollView", "horizontal-scrollbar-policy", true),
            ("MyListView", "horizontal-scrollbar-policy", true),
            ("Flickable", "viewport-width", false),
            ("Rectangle", "background", false),
        ] {
            let mut element = api.get_current_element();
            element.type_name = type_name.into();
            api.set_current_element(element);
            set_test_properties(&properties_api, &[property]);
            slint::platform::update_timers_and_animations();
            for label in ["Horizontal Scroll Bar Policy", "Vertical Scroll Bar Policy"] {
                assert_eq!(
                    i_slint_backend_testing::ElementHandle::find_by_accessible_label(
                        &editor, label
                    )
                    .next()
                    .is_some(),
                    expected,
                    "{type_name}: {label}"
                );
            }
        }
    }

    #[test]
    fn closing_canvas_picker_restores_history_shortcuts_without_inspector_field() {
        use slint::platform::{Key, WindowEvent};

        i_slint_backend_testing::init_no_event_loop();
        let editor = super::EditorUi::new().unwrap();
        let api = editor.global::<super::Api>();
        let properties_api = editor.global::<super::Properties>();
        super::brushes::setup(&properties_api);
        editor
            .global::<super::Diagnostics>()
            .set_preview_availability(super::PreviewAvailability::Current);
        let mut element = api.get_current_element();
        element.type_name = "Rectangle".into();
        element.builtin_type_name = "Rectangle".into();
        api.set_current_element(element);
        let mut selection = api.get_selection();
        selection.highlight_index = 0;
        api.set_selection(selection);
        api.set_has_undo(true);
        let undo_count = std::rc::Rc::new(std::cell::Cell::new(0));
        let count = undo_count.clone();
        api.on_undo(move || count.set(count.get() + 1));
        editor.show().unwrap();
        editor.window().set_size(slint::LogicalSize::new(1360., 860.));
        slint::platform::update_timers_and_animations();
        let session = editor.global::<super::FillSession>();
        connect_fill_editor(
            &editor,
            super::FillData {
                kind: super::BrushKind::Linear,
                angle: 90.,
                stops: std::rc::Rc::new(VecModel::from(vec![
                    super::GradientStop {
                        position: 0.,
                        color: slint::Color::from_rgb_u8(255, 0, 0),
                    },
                    super::GradientStop {
                        position: 1.,
                        color: slint::Color::from_rgb_u8(0, 0, 255),
                    },
                ]))
                .into(),
                ..Default::default()
            },
        );
        session.invoke_begin(super::FillSessionRequest {
            target: super::FillSessionTarget {
                canvas: true,
                key: "replaced-inspector-field".into(),
                session_key: ":0:0:0:background".into(),
                property_name: "background".into(),
                size: slint::LogicalSize::new(200., 200.),
                element_rotation: 0.,
            },
            ..Default::default()
        });
        session.invoke_edit_stop_color(0);
        assert!(session.get_open());
        assert!(session.get_stop_panel_open());
        slint::platform::update_timers_and_animations();
        find_element(&editor, "Hex color").invoke_accessible_default_action();
        session.invoke_close_picker(false, true);
        slint::platform::update_timers_and_animations();
        editor.window().dispatch_event(WindowEvent::KeyPressed { text: Key::Control.into() });
        editor.window().dispatch_event(WindowEvent::KeyPressed { text: "z".into() });
        editor.window().dispatch_event(WindowEvent::KeyReleased { text: "z".into() });
        editor.window().dispatch_event(WindowEvent::KeyReleased { text: Key::Control.into() });
        assert_eq!(undo_count.get(), 1);
    }

    #[test]
    fn fill_kind_switch_keeps_the_color_space() {
        i_slint_backend_testing::init_no_event_loop();
        let editor = super::EditorUi::new().unwrap();
        super::brushes::setup(&editor.global::<super::Properties>());
        let pending = connect_fill_editor(
            &editor,
            super::FillData {
                kind: super::BrushKind::Linear,
                color_space: "oklch".into(),
                stops: std::rc::Rc::new(VecModel::from(vec![
                    super::GradientStop {
                        position: 0.,
                        color: slint::Color::from_rgb_u8(255, 0, 0),
                    },
                    super::GradientStop {
                        position: 1.,
                        color: slint::Color::from_rgb_u8(0, 0, 255),
                    },
                ]))
                .into(),
                ..Default::default()
            },
        );
        let session = editor.global::<super::FillSession>();
        session.invoke_begin(super::FillSessionRequest {
            target: super::FillSessionTarget {
                property_name: "background".into(),
                ..Default::default()
            },
            ..Default::default()
        });
        for kind in [super::BrushKind::Radial, super::BrushKind::Conic, super::BrushKind::Linear] {
            assert!(session.invoke_select_kind(kind));
            let fill = pending.as_ref().get().unwrap();
            assert_eq!(fill.kind, kind);
            assert_eq!(fill.color_space, "oklch", "{kind:?}");
        }
    }

    #[test]
    fn fill_overlay_requires_an_editable_rectangle_session() {
        i_slint_backend_testing::init_no_event_loop();
        for kind in [super::BrushKind::Linear, super::BrushKind::Radial, super::BrushKind::Conic] {
            let editor = super::EditorUi::new().unwrap();
            let api = editor.global::<super::Api>();
            let properties_api = editor.global::<super::Properties>();
            super::brushes::setup(&properties_api);
            connect_fill_editor(&editor, super::FillData { kind, ..Default::default() });
            let session = editor.global::<super::FillSession>();
            let mut element = api.get_current_element();
            element.type_name = "Card".into();
            element.builtin_type_name = "Rectangle".into();
            api.set_current_element(element.clone());
            let mut selection = api.get_selection();
            selection.highlight_index = 0;
            api.set_selection(selection);
            let mut request = super::FillSessionRequest {
                target: super::FillSessionTarget { canvas: true, ..Default::default() },
                ..Default::default()
            };
            assert!(!session.get_canvas_active());
            session.invoke_begin(request.clone());
            assert!(session.get_canvas_active());
            assert_eq!(session.get_radial_active(), kind == super::BrushKind::Radial);
            assert_eq!(session.get_conic_active(), kind == super::BrushKind::Conic);
            element.builtin_type_name = "Text".into();
            api.set_current_element(element.clone());
            assert!(!session.get_canvas_active());
            element.builtin_type_name = "Rectangle".into();
            api.set_current_element(element);
            assert!(session.get_canvas_active());
            request.target.canvas = false;
            session.invoke_begin(request.clone());
            assert!(!session.get_canvas_active());
            request.target.canvas = true;
            session.invoke_begin(request);
            assert!(session.invoke_select_kind(super::BrushKind::Solid));
            assert!(!session.get_canvas_active());
            session.invoke_close_picker(false, false);
            assert!(!session.get_open());
        }
    }

    #[test]
    fn fill_picker_placement_and_resize_keep_both_panels_visible() {
        i_slint_backend_testing::init_no_event_loop();
        let editor = super::EditorUi::new().unwrap();
        super::brushes::setup(&editor.global::<super::Properties>());
        let session = editor.global::<super::FillSession>();
        let bounds = editor.global::<super::EditorWindow>();
        editor.show().unwrap();
        slint::platform::update_timers_and_animations();
        for (width, anchor) in [(1360., 1200.), (1040., 330.), (540., 200.), (400., 160.)] {
            bounds.set_width(width);
            bounds.set_height(860.);
            session.invoke_begin(super::FillSessionRequest {
                target: super::FillSessionTarget {
                    session_key: ":0:0:0:".into(),
                    ..Default::default()
                },
                anchor_size: slint::LogicalSize::new(24., 24.),
                anchor_position: LogicalPosition::new(anchor, 100.),
                ..Default::default()
            });
            session.set_stop_panel_open(true);
            slint::platform::update_timers_and_animations();
            let panels = ["main", "stop"].map(|name| {
                i_slint_backend_testing::ElementHandle::find_by_element_id(
                    &editor,
                    &format!("InspectorFillPicker::{name}-panel"),
                )
                .next()
                .unwrap()
            });
            for (width, height) in [(width, 860.), (400., 380.), (240., 240.)] {
                bounds.set_width(width);
                bounds.set_height(height);
                slint::platform::update_timers_and_animations();
                for panel in &panels {
                    let position = panel.absolute_position();
                    let size = panel.size();
                    assert!(position.x >= 0. && position.y >= 0.);
                    assert!(position.x + size.width <= width);
                    assert!(position.y + size.height <= height);
                }
            }
        }
    }

    #[test]
    fn fill_session_invalidates_stale_targets_without_committing() {
        i_slint_backend_testing::init_no_event_loop();
        for change in 0..4 {
            let editor = super::EditorUi::new().unwrap();
            let api = editor.global::<super::Api>();
            let properties_api = editor.global::<super::Properties>();
            super::brushes::setup(&properties_api);
            let pending = connect_fill_editor(&editor, Default::default());
            properties_api.on_inspector_commit(|| panic!("stale sessions must not commit"));
            let canceled = std::rc::Rc::new(std::cell::Cell::new(0));
            let count = canceled.clone();
            properties_api.on_inspector_cancel(move || {
                pending.as_ref().set(None);
                count.set(count.get() + 1);
            });
            let session = editor.global::<super::FillSession>();
            let mut element = api.get_current_element();
            element.source_uri = "file:///scene.slint".into();
            api.set_current_element(element.clone());
            session.invoke_begin(super::FillSessionRequest {
                target: super::FillSessionTarget {
                    property_name: "background".into(),
                    session_key: format!(
                        "{}:{}:{}:{}:background",
                        element.source_uri,
                        element.offset,
                        api.get_selection().highlight_index,
                        properties_api.get_inspector_fill_generation()
                    )
                    .into(),
                    ..Default::default()
                },
                ..Default::default()
            });
            slint::platform::update_timers_and_animations();
            assert!(session.get_open());
            assert!(session.invoke_preview_color(slint::Color::from_rgb_u8(255, 0, 0)));
            let previous_cancellations = canceled.get();
            match change {
                0 => {
                    element.source_uri = "file:///replacement.slint".into();
                    api.set_current_element(element);
                }
                1 => {
                    element.offset += 1;
                    api.set_current_element(element);
                }
                2 => properties_api.set_inspector_fill_generation(
                    properties_api.get_inspector_fill_generation() + 1,
                ),
                _ => api.set_current_element(Default::default()),
            }
            slint::platform::update_timers_and_animations();
            assert!(!session.get_open());
            assert_eq!(canceled.get() - previous_cancellations, 1);
            assert_eq!(
                properties_api.invoke_fill_brush(session.get_working_fill()),
                slint::Brush::default()
            );
        }
    }

    #[test]
    fn gradient_switching_restores_geometry_and_carries_current_stops() {
        i_slint_backend_testing::init_no_event_loop();
        let editor = super::EditorUi::new().unwrap();
        let properties_api = editor.global::<super::Properties>();
        super::brushes::setup(&properties_api);
        connect_fill_editor(&editor, Default::default());
        let session = editor.global::<super::FillSession>();
        session.invoke_begin(Default::default());
        let kinds = [super::BrushKind::Linear, super::BrushKind::Radial, super::BrushKind::Conic];
        for (index, kind) in kinds.into_iter().enumerate() {
            assert!(session.invoke_select_kind(kind));
            let fill = super::FillData {
                angle: 25. + index as f32,
                custom_center: true,
                center_x: 37. + index as f32,
                center_y: 61.,
                custom_radius: true,
                radius: 95.,
                ..session.get_working_fill()
            };
            assert!(session.invoke_preview_fill(fill));
        }
        let color = slint::Color::from_rgb_u8(42, 84, 126);
        assert!(session.invoke_preview_color(color));
        let stops = session.get_working_fill().stops.iter().collect::<Vec<_>>();
        for _ in 0..2 {
            assert!(session.invoke_select_kind(super::BrushKind::Solid));
            for (index, kind) in kinds.into_iter().enumerate() {
                assert!(session.invoke_select_kind(kind));
                let fill = session.get_working_fill();
                assert_eq!(fill.angle, 25. + index as f32);
                assert_eq!(fill.center_x, 37. + index as f32);
                assert_eq!(fill.center_y, 61.);
                assert_eq!(fill.radius, 95.);
                assert!(fill.custom_center && fill.custom_radius);
                assert_eq!(fill.stops.iter().collect::<Vec<_>>(), stops);
            }
        }
        session.invoke_select_recent(super::FillData {
            kind: super::BrushKind::Radial,
            stops: session.get_working_fill().stops,
            ..Default::default()
        });
        assert!(session.invoke_select_kind(super::BrushKind::Conic));
        assert_eq!(session.get_working_fill().center_x, 39.);
        assert!(session.invoke_select_kind(super::BrushKind::Radial));
        assert!(!session.get_working_fill().custom_center);
        assert!(!session.get_working_fill().custom_radius);
    }

    #[test]
    fn stop_mutations_preserve_shared_gesture_snapshots() {
        i_slint_backend_testing::init_no_event_loop();
        let editor = super::EditorUi::new().unwrap();
        let properties_api = editor.global::<super::Properties>();
        super::brushes::setup(&properties_api);
        let session = editor.global::<super::FillSession>();
        connect_fill_editor(
            &editor,
            super::FillData {
                kind: super::BrushKind::Linear,
                stops: std::rc::Rc::new(VecModel::from(vec![
                    super::GradientStop {
                        position: 0.,
                        color: slint::Color::from_rgb_u8(255, 0, 0),
                    },
                    super::GradientStop {
                        position: 0.5,
                        color: slint::Color::from_rgb_u8(0, 255, 0),
                    },
                    super::GradientStop {
                        position: 1.,
                        color: slint::Color::from_rgb_u8(0, 0, 255),
                    },
                ]))
                .into(),
                ..Default::default()
            },
        );
        session.invoke_begin(super::FillSessionRequest { ..Default::default() });
        let snapshot = session.get_working_fill();
        let stops = snapshot.stops.iter().collect::<Vec<_>>();
        session.set_selected_stop(1);
        assert!(session.invoke_move_stop_position(1.2));
        assert!(session.invoke_preview_color(slint::Color::from_rgb_u8(255, 255, 255)));
        session.invoke_add_stop_position(0.25);
        session.invoke_remove_stop(0);
        assert_eq!(snapshot.stops.iter().collect::<Vec<_>>(), stops);
        assert!(session.invoke_preview_fill(snapshot));
        assert_eq!(session.get_working_fill().stops.iter().collect::<Vec<_>>(), stops);
        properties_api.on_inspector_preview(|_, _| false);
        assert!(!session.invoke_move_stop_position(0.75));
        assert!(!session.get_open());
        assert_eq!(session.get_working_fill().stops.iter().collect::<Vec<_>>(), stops);
    }

    #[test]
    fn fill_session_preserves_target_and_rolls_back_rejected_edits() {
        i_slint_backend_testing::init_no_event_loop();
        for reject_preview in [false, true] {
            let editor = super::EditorUi::new().unwrap();
            let properties_api = editor.global::<super::Properties>();
            super::brushes::setup(&properties_api);
            let session = editor.global::<super::FillSession>();
            let target = slint::SharedString::from("rectangle:background");
            let original = super::FillData {
                kind: super::BrushKind::Solid,
                color: slint::Color::from_rgb_u8(255, 0, 0),
                ..Default::default()
            };
            session.invoke_begin(super::FillSessionRequest {
                target: super::FillSessionTarget {
                    key: target.clone(),
                    property_name: "background".into(),
                    ..Default::default()
                },
                ..Default::default()
            });
            let pending = connect_fill_editor(&editor, original.clone());
            let canceled = std::rc::Rc::new(std::cell::Cell::new(0));
            let count = canceled.clone();
            properties_api.on_inspector_cancel(move || {
                pending.as_ref().set(None);
                count.set(count.get() + 1);
            });
            assert!(session.invoke_preview_color(slint::Color::from_rgb_u8(0, 0, 255)));
            if reject_preview {
                properties_api.on_inspector_preview(|_, _| false);
                assert!(!session.invoke_preview_color(slint::Color::from_rgb_u8(0, 255, 0)));
            } else {
                properties_api.on_inspector_commit(move || false);
                session.invoke_close_picker(true, true);
                assert_eq!(session.get_focus_generation(), 1);
            }
            assert_eq!(canceled.get(), if reject_preview { 3 } else { 2 });
            assert!(!session.get_open());
            assert_eq!(session.get_request().target.key, target);
            assert_eq!(session.get_working_fill().color, original.color);
        }
    }

    #[test]
    fn title_area_requests_window_move_on_first_drag() {
        i_slint_backend_testing::init_no_event_loop();
        let editor = super::EditorUi::new().unwrap();
        editor.show().unwrap();

        let title_move_area = i_slint_backend_testing::ElementHandle::find_by_element_id(
            &editor,
            "EditorUi::title-bar",
        )
        .next()
        .expect("the title bar must be inside EditorUi's FocusScope");
        let position = title_move_area.absolute_position();
        let size = title_move_area.size();
        let start =
            LogicalPosition::new(position.x + size.width / 2., position.y + size.height / 2.);
        editor.window().dispatch_event(WindowEvent::PointerPressed {
            position: start,
            button: PointerEventButton::Left,
        });
        editor.window().dispatch_event(WindowEvent::PointerMoved {
            position: LogicalPosition::new(start.x + 20., start.y),
        });

        assert_eq!(
            i_slint_backend_testing::access_testing_window(editor.window(), |window| {
                window.window_move_request_count()
            }),
            1
        );
    }

    #[test]
    fn title_area_double_click_toggles_maximized() {
        i_slint_backend_testing::init_no_event_loop();
        let editor = super::EditorUi::new().unwrap();
        editor.show().unwrap();

        let title_touch_area = i_slint_backend_testing::ElementHandle::find_by_element_id(
            &editor,
            "ShellTitleBar::touch-area",
        )
        .next()
        .expect("the title bar must have a touch area");

        title_touch_area.mock_single_click(PointerEventButton::Left);
        title_touch_area.mock_single_click(PointerEventButton::Left);
        assert!(editor.window().is_maximized());

        title_touch_area.mock_single_click(PointerEventButton::Left);
        title_touch_area.mock_single_click(PointerEventButton::Left);
        assert!(!editor.window().is_maximized());

        let native_zoom_count = std::rc::Rc::new(std::cell::Cell::new(0));
        let count = native_zoom_count.clone();
        editor.on_perform_native_window_zoom(move || {
            count.set(count.get() + 1);
            true
        });
        title_touch_area.mock_single_click(PointerEventButton::Left);
        title_touch_area.mock_single_click(PointerEventButton::Left);
        assert_eq!(native_zoom_count.get(), 1);
        assert!(!editor.window().is_maximized());
    }

    #[test]
    fn viewer_controls_sit_at_the_right_of_the_title_bar() {
        i_slint_backend_testing::init_no_event_loop();
        let editor = super::EditorUi::new().unwrap();
        editor.window().set_size(slint::LogicalSize::new(1360., 860.));
        editor.show().unwrap();

        let find = |id| {
            i_slint_backend_testing::ElementHandle::find_by_element_id(&editor, id)
                .next()
                .unwrap_or_else(|| panic!("{id} must exist"))
        };
        let title_bar = find("EditorUi::title-bar");
        let viewer = find("EditorTopBar::viewer");

        let title_bar_right = title_bar.absolute_position().x + title_bar.size().width;
        let viewer_right = viewer.absolute_position().x + viewer.size().width;
        assert_eq!(
            title_bar_right - viewer_right,
            editor.global::<super::Metrics>().get_space_large()
        );
        let title_bar_middle = title_bar.absolute_position().y + title_bar.size().height / 2.;
        let viewer_middle = viewer.absolute_position().y + viewer.size().height / 2.;
        assert!((title_bar_middle - viewer_middle).abs() < 1.);
    }

    const LEFT_PANE: usize = 0;
    const INSPECTOR_PANE: usize = 1;
    const PANE_PREFERENCES: [f32; 2] = [400., 360.];
    const PANE_RESIZED_CALLBACKS: [&str; 2] = ["left-pane-resized", "inspector-pane-resized"];

    #[derive(Debug)]
    struct PaneOutcome {
        preferences: [f32; 2],
        widths: [f32; 2],
        callbacks: Vec<&'static str>,
    }

    fn narrow_window_editor()
    -> (super::EditorUi, std::rc::Rc<std::cell::RefCell<Vec<&'static str>>>) {
        let editor = super::EditorUi::new().unwrap();
        let panes = editor.global::<super::Style>().get_panes();
        let shell = editor.global::<super::Style>().get_shell();
        assert!(PANE_PREFERENCES.iter().all(|preference| *preference <= panes.maximum_width));
        editor.set_left_pane_width_preference(PANE_PREFERENCES[LEFT_PANE]);
        editor.set_inspector_pane_width_preference(PANE_PREFERENCES[INSPECTOR_PANE]);
        let callbacks = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let (weak, log) = (editor.as_weak(), callbacks.clone());
        editor.on_left_pane_resized(move |width| {
            log.borrow_mut().push(PANE_RESIZED_CALLBACKS[LEFT_PANE]);
            weak.unwrap().set_left_pane_width_preference(width);
        });
        let (weak, log) = (editor.as_weak(), callbacks.clone());
        editor.on_inspector_pane_resized(move |width| {
            log.borrow_mut().push(PANE_RESIZED_CALLBACKS[INSPECTOR_PANE]);
            weak.unwrap().set_inspector_pane_width_preference(width);
        });
        let log = callbacks.clone();
        editor.on_left_pane_reset(move || log.borrow_mut().push("left-pane-reset"));
        let log = callbacks.clone();
        editor.on_inspector_pane_reset(move || log.borrow_mut().push("inspector-pane-reset"));
        editor.show().unwrap();
        editor.window().set_size(slint::LogicalSize::new(shell.min_width, shell.height));
        slint::platform::update_timers_and_animations();
        (editor, callbacks)
    }

    fn find_element(
        editor: &super::EditorUi,
        label: &str,
    ) -> i_slint_backend_testing::ElementHandle {
        i_slint_backend_testing::ElementHandle::find_by_accessible_label(editor, label)
            .next()
            .unwrap()
    }

    fn narrow_window_outcome(
        editor: &super::EditorUi,
        callbacks: &std::cell::RefCell<Vec<&'static str>>,
    ) -> PaneOutcome {
        let panes = editor.global::<super::Style>().get_panes();
        let shell = editor.global::<super::Style>().get_shell();
        let preferences =
            [editor.get_left_pane_width_preference(), editor.get_inspector_pane_width_preference()];
        let widths = [
            find_element(editor, "Project and elements").size().width,
            find_element(editor, "Inspector and outline").size().width,
        ];
        let canvas = find_element(editor, "Editor canvas").size().width;
        assert!((canvas - panes.canvas_minimum_width).abs() < 0.1, "canvas width {canvas}");
        assert!(
            (widths[LEFT_PANE] + widths[INSPECTOR_PANE] + canvas - shell.min_width).abs() < 0.1
        );
        let preferred_ratio = (preferences[LEFT_PANE] - panes.left_width)
            / (preferences[INSPECTOR_PANE] - panes.inspector_width);
        let displayed_ratio = (widths[LEFT_PANE] - panes.left_width)
            / (widths[INSPECTOR_PANE] - panes.inspector_width);
        assert!(
            (displayed_ratio - preferred_ratio).abs() < 0.01,
            "displayed ratio {displayed_ratio} != preferred ratio {preferred_ratio}"
        );
        PaneOutcome { preferences, widths, callbacks: callbacks.take() }
    }

    fn resize_in_narrow_window(
        label: &str,
        resize: impl FnOnce(&i_slint_backend_testing::ElementHandle, f32),
    ) -> PaneOutcome {
        let (editor, callbacks) = narrow_window_editor();
        let divider = find_element(&editor, label);
        resize(&divider, divider.accessible_value_step().unwrap());
        slint::platform::update_timers_and_animations();
        narrow_window_outcome(&editor, &callbacks)
    }

    fn assert_narrow_window_drag_and_increment_match(
        label: &str,
        resized: usize,
        grow_direction: f32,
    ) {
        i_slint_backend_testing::init_no_event_loop();
        let other = 1 - resized;
        let (editor, callbacks) = narrow_window_editor();
        let before = narrow_window_outcome(&editor, &callbacks);
        let step = find_element(&editor, label).accessible_value_step().unwrap();
        drop(editor);

        let increment = resize_in_narrow_window(label, |divider, _| {
            divider.invoke_accessible_increment_action()
        });
        let drag = resize_in_narrow_window(label, |divider, step| {
            let position = divider.absolute_position();
            let size = divider.size();
            let target = LogicalPosition::new(
                position.x + size.width / 2. + grow_direction * step,
                position.y + size.height / 2.,
            );
            divider.mock_drag(target, PointerEventButton::Left);
        });

        for outcome in [&increment, &drag] {
            assert_eq!(outcome.callbacks, [PANE_RESIZED_CALLBACKS[resized]], "{outcome:?}");
            assert_eq!(
                outcome.preferences[resized],
                PANE_PREFERENCES[resized] + step,
                "{outcome:?}"
            );
            assert_eq!(outcome.preferences[other], PANE_PREFERENCES[other], "{outcome:?}");
            assert!(outcome.widths[resized] > before.widths[resized], "{outcome:?}");
            assert!(outcome.widths[other] < before.widths[other], "{outcome:?}");
        }
        for pane in [resized, other] {
            assert!(
                (increment.widths[pane] - drag.widths[pane]).abs() < 0.1,
                "{increment:?} {drag:?}"
            );
        }
    }

    #[test]
    fn narrow_window_scales_pane_widths_without_changing_preferences() {
        i_slint_backend_testing::init_no_event_loop();
        let (editor, callbacks) = narrow_window_editor();
        let outcome = narrow_window_outcome(&editor, &callbacks);
        assert!(outcome.callbacks.is_empty());
        assert_eq!(outcome.preferences, PANE_PREFERENCES);
        assert!(
            outcome.widths[LEFT_PANE] < PANE_PREFERENCES[LEFT_PANE]
                && outcome.widths[INSPECTOR_PANE] < PANE_PREFERENCES[INSPECTOR_PANE]
        );
    }

    #[test]
    fn narrow_window_left_pane_drag_and_increment_match() {
        assert_narrow_window_drag_and_increment_match("Project pane resize", LEFT_PANE, 1.);
    }

    #[test]
    fn narrow_window_inspector_pane_drag_and_increment_match() {
        assert_narrow_window_drag_and_increment_match("Inspector pane resize", INSPECTOR_PANE, -1.);
    }

    #[test]
    fn pane_resize_hit_areas_keep_the_cursor_during_drag() {
        use i_slint_core::{cursor::MouseCursorInner, items::BuiltInMouseCursor};

        i_slint_backend_testing::init_no_event_loop();
        for (label, vertical, reversed) in [
            ("Project pane resize", true, false),
            ("Inspector pane resize", true, true),
            ("Elements pane resize", false, false),
            ("Outline pane resize", false, false),
        ] {
            let editor = super::create_ui().unwrap();
            editor
                .global::<super::Diagnostics>()
                .set_preview_availability(super::PreviewAvailability::Current);
            editor.show().unwrap();
            slint::platform::update_timers_and_animations();
            let hit_size = editor.global::<super::Style>().get_panes().resize_hit_size;
            let divider =
                i_slint_backend_testing::ElementHandle::find_by_accessible_label(&editor, label)
                    .next()
                    .unwrap();
            let position = divider.absolute_position();
            let size = divider.size();
            let start = if vertical {
                LogicalPosition::new(
                    position.x + if reversed { size.width - hit_size + 1. } else { hit_size - 1. },
                    position.y + size.height / 2.,
                )
            } else {
                LogicalPosition::new(position.x + size.width / 2., position.y + hit_size - 1.)
            };
            let cursor = || {
                i_slint_backend_testing::access_testing_window(editor.window(), |window| {
                    window.mouse_cursor()
                })
            };
            let expected = MouseCursorInner::BuiltIn(if vertical {
                BuiltInMouseCursor::EwResize
            } else {
                BuiltInMouseCursor::NsResize
            });
            editor.window().dispatch_event(WindowEvent::PointerMoved { position: start });
            assert_eq!(cursor(), expected, "hovering the enlarged hit area of {label}");
            editor.window().dispatch_event(WindowEvent::PointerPressed {
                position: start,
                button: PointerEventButton::Left,
            });
            let canvas = i_slint_backend_testing::ElementHandle::find_by_accessible_label(
                &editor,
                "Editor canvas",
            )
            .next()
            .unwrap();
            let canvas_position = canvas.absolute_position();
            let canvas_size = canvas.size();
            let end = if vertical {
                LogicalPosition::new(canvas_position.x + canvas_size.width / 2., start.y + 30.)
            } else {
                LogicalPosition::new(
                    start.x + 30.,
                    editor.global::<super::Style>().get_shell().height - 10.,
                )
            };
            editor.window().dispatch_event(WindowEvent::PointerMoved { position: end });
            assert_eq!(cursor(), expected, "dragging {label} away from the separator");
            editor.window().dispatch_event(WindowEvent::PointerReleased {
                position: end,
                button: PointerEventButton::Left,
            });
            editor.window().dispatch_event(WindowEvent::PointerMoved {
                position: LogicalPosition::new(
                    canvas_position.x + canvas_size.width / 2.,
                    canvas_position.y + canvas_size.height / 2.,
                ),
            });
            assert_ne!(cursor(), expected, "leaving {label} after release");
        }
    }

    fn create_test_property(name: &str, value: &str) -> PropertyInformation {
        PropertyInformation {
            name: name.into(),
            display_priority: 1000,
            type_name: "Sometype".into(),
            value: PropertyValue {
                value_type: PropertyValueType::String,
                value_string: value.into(),
                code: value.into(),
                ..Default::default()
            },
        }
    }

    fn connect_has_property(properties_api: &super::Properties<'_>) {
        let properties_api_weak =
            <super::Properties as slint::Global<'_, super::EditorUi>>::as_weak(properties_api);
        properties_api.on_has_property(move |name| {
            properties_api_weak.upgrade().is_some_and(|properties_api| {
                super::source_property_value_data(&properties_api, name).is_some()
            })
        });
    }

    fn set_property_group(
        properties_api: &super::Properties<'_>,
        properties: Vec<PropertyInformation>,
    ) {
        properties_api.set_properties(
            std::rc::Rc::new(VecModel::from(vec![super::PropertyGroup {
                group_name: "".into(),
                properties: std::rc::Rc::new(VecModel::from(properties)).into(),
            }]))
            .into(),
        );
    }

    fn set_test_properties(properties_api: &super::Properties<'_>, names: &[&str]) {
        set_property_group(
            properties_api,
            names.iter().map(|name| create_test_property(name, "")).collect(),
        );
    }

    fn builtin_enum(name: &str) -> Type {
        i_slint_compiler::typeregister::TypeRegister::builtin().borrow().lookup(name)
    }

    fn set_typed_properties(properties_api: &super::Properties<'_>, properties: &[(&str, Type)]) {
        connect_has_property(properties_api);
        let properties_api_weak =
            <super::Properties as slint::Global<'_, super::EditorUi>>::as_weak(properties_api);
        properties_api.on_source_property_value_data(move |name, fallback| {
            properties_api_weak
                .upgrade()
                .and_then(|properties_api| super::source_property_value_data(&properties_api, name))
                .unwrap_or(fallback)
        });
        let properties = properties
            .iter()
            .map(|(name, ty)| PropertyInformation {
                name: (*name).into(),
                value: super::map_value_and_type_to_property_value(ty, &None, ""),
                ..Default::default()
            })
            .collect();
        set_property_group(properties_api, properties);
    }

    #[test]
    fn test_property_date_update() {
        let current = VecModel::from(vec![
            create_test_property("aaa", "AAA"),
            create_test_property("bbb", "BBB"),
            create_test_property("ccc", "CCC"),
            create_test_property("ddd", "DDD"),
            create_test_property("eee", "EEE"),
        ]);
        let next = VecModel::from(vec![
            create_test_property("aaa", "AAA"),
            create_test_property("aab", "AAB"),
            create_test_property("abb", "ABB"),
            create_test_property("bbb", "BBBX"),
            create_test_property("ddd", "DDD"),
        ]);

        super::update_grouped_properties(&current, &next);

        let mut it = current.iter();

        let t = it.next().unwrap();
        assert_eq!(t.name.as_str(), "aaa");
        assert_eq!(t.value.code.as_str(), "AAA");

        let t = it.next().unwrap();
        assert_eq!(t.name.as_str(), "aab");
        assert_eq!(t.value.code.as_str(), "AAB");

        let t = it.next().unwrap();
        assert_eq!(t.name.as_str(), "abb");
        assert_eq!(t.value.code.as_str(), "ABB");

        let t = it.next().unwrap();
        assert_eq!(t.name.as_str(), "bbb");
        assert_eq!(t.value.code.as_str(), "BBBX");

        let t = it.next().unwrap();
        assert_eq!(t.name.as_str(), "ddd");
        assert_eq!(t.value.code.as_str(), "DDD");

        assert!(it.next().is_none());
    }

    fn generate_preview_data(
        visibility: &str,
        type_def: &str,
        type_name: &str,
        code: &str,
    ) -> (crate::preview::preview_data::PreviewDataKey, crate::preview::preview_data::PreviewData)
    {
        let component_instance = crate::preview::test::interpret_test(
            "fluent",
            &format!(
                r#"
{type_def}
export component Tester {{
    {visibility} property <{type_name}> test: {code};
}}
            "#
            ),
        );
        let mut data =
            preview_data::query_preview_data_properties_and_callbacks(&component_instance);
        assert_eq!(data.len(), 1);
        data.pop_first().unwrap()
    }

    fn compare_pv(r: &super::PropertyValue, e: &PropertyValue) {
        tracing::debug!("Received: {r:?}");
        tracing::debug!("Expected: {e:?}");

        assert_eq!(r.value_bool, e.value_bool);
        assert_eq!(r.value_brush, e.value_brush);
        assert_eq!(r.value_float, e.value_float);
        assert_eq!(r.value_int, e.value_int);
        assert_eq!(r.default_selection, e.default_selection);
        assert_eq!(r.value_string, e.value_string);
        assert_eq!(r.code, e.code);

        assert_eq!(r.visual_items.row_count(), e.visual_items.row_count());
        for (r, e) in r.visual_items.iter().zip(e.visual_items.iter()) {
            assert_eq!(r, e);
        }
    }

    fn validate_rp_impl(
        visibility: &str,
        type_def: &str,
        type_name: &str,
        code: &str,
        expected_data: super::PreviewData,
    ) -> (preview_data::PreviewDataKey, preview_data::PreviewData) {
        let (key, value) = generate_preview_data(visibility, type_def, type_name, code);
        let rp = super::map_preview_data_property(&key, &value).unwrap();

        tracing::debug!("*** Validating PreviewData: Received: {rp:?}");
        tracing::debug!("*** Validating PreviewData: Expected: {expected_data:?}");

        assert_eq!(rp.name, expected_data.name);
        assert_eq!(rp.has_getter, expected_data.has_getter);
        assert_eq!(rp.has_setter, expected_data.has_setter);
        assert_eq!(rp.kind, expected_data.kind);

        tracing::debug!("*** PreviewData is as expected...");

        (key, value)
    }

    fn validate_rp(
        visibility: &str,
        type_def: &str,
        type_name: &str,
        code: &str,
        expected_data: super::PreviewData,
        expected_value: super::PropertyValue,
        header: &str,
    ) {
        let (_, value) = validate_rp_impl(visibility, type_def, type_name, code, expected_data);

        let pv = super::map_preview_data_to_property_value(&value);
        compare_pv(&pv, &expected_value);

        let (is_array, headers, values) = super::map_preview_data_to_property_value_table(&value);
        assert!(!is_array);
        assert!(headers.len() == 1);
        assert_eq!(headers[0], header);
        assert_eq!(values.len(), 1);
        assert_eq!(values.first().unwrap().len(), 1);
    }

    fn validate_table_rp(
        visibility: &str,
        type_def: &str,
        type_name: &str,
        code: &str,
        expected_data: super::PreviewData,
        expected_code: &str,
        expected_is_array: bool,
        expected_headers: Vec<String>,
        expected_table: Vec<Vec<super::PropertyValue>>,
    ) {
        let (_, value) = validate_rp_impl(visibility, type_def, type_name, code, expected_data);

        let pv = super::map_preview_data_to_property_value(&value);
        compare_pv(
            &pv,
            &super::PropertyValue {
                is_expression: true,
                code: expected_code.into(),
                ..Default::default()
            },
        );

        let (is_array, headers, values) = super::map_preview_data_to_property_value_table(&value);

        assert_eq!(is_array, expected_is_array);

        for (idx, h) in headers.iter().enumerate() {
            tracing::debug!("Header {idx}: \"{h}\"");
        }
        assert_eq!(headers.len(), expected_headers.len());
        assert!(headers.iter().zip(expected_headers.iter()).all(|(rh, eh)| rh == eh));

        assert_eq!(values.len(), expected_table.len());
        for (rr, er) in values.iter().zip(expected_table.iter()) {
            assert!(!rr.is_empty());
            assert_eq!(rr.len(), er.len());
            rr.iter().zip(er.iter()).for_each(|(rv, ev)| compare_pv(rv, ev));
        }
    }

    #[test]
    fn test_map_preview_data_string() {
        validate_rp(
            "in",
            "",
            "string",
            "\"Test\"",
            super::PreviewData {
                name: "test".into(),
                has_setter: true,
                kind: super::PreviewDataKind::Value,
                ..Default::default()
            },
            super::PropertyValue {
                display_string: "\"Test\"".into(),
                code: "\"Test\"".into(),
                value_type: super::PropertyValueType::String,
                value_string: "Test".into(),
                ..Default::default()
            },
            "",
        );
    }

    #[test]
    fn test_map_preview_data_length_px() {
        validate_rp(
            "in",
            "",
            "length",
            "100px",
            super::PreviewData {
                name: "test".into(),
                has_setter: true,
                kind: super::PreviewDataKind::Value,
                ..Default::default()
            },
            super::PropertyValue {
                display_string: "100".into(),
                code: "100".into(),
                value_type: super::PropertyValueType::Float,
                value_float: 100.0,
                visual_items: std::rc::Rc::new(VecModel::from(vec![
                    "px".into(),
                    "cm".into(),
                    "mm".into(),
                    "in".into(),
                    "pt".into(),
                    "phx".into(),
                    "rem".into(),
                ]))
                .into(),
                ..Default::default()
            },
            "",
        );
    }

    #[test]
    fn test_map_preview_data_length_cm() {
        validate_rp(
            "in",
            "",
            "length",
            "10cm",
            super::PreviewData {
                name: "test".into(),
                has_setter: true,
                kind: super::PreviewDataKind::Value,
                ..Default::default()
            },
            super::PropertyValue {
                display_string: "378px".into(),
                code: "378".into(),
                value_type: super::PropertyValueType::Float,
                value_float: 378.0,
                visual_items: std::rc::Rc::new(VecModel::from(vec![
                    "px".into(),
                    "cm".into(),
                    "mm".into(),
                    "in".into(),
                    "pt".into(),
                    "phx".into(),
                    "rem".into(),
                ]))
                .into(),
                ..Default::default()
            },
            "",
        );
    }

    #[test]
    fn test_map_preview_data_duration() {
        validate_rp(
            "in",
            "",
            "duration",
            "100s",
            super::PreviewData {
                name: "test".into(),
                has_setter: true,
                kind: super::PreviewDataKind::Value,
                ..Default::default()
            },
            super::PropertyValue {
                display_string: "100000ms".into(),
                code: "100000".into(),
                value_type: super::PropertyValueType::Float,
                value_float: 100000.0,
                visual_items: std::rc::Rc::new(VecModel::from(vec!["s".into(), "ms".into()]))
                    .into(),
                default_selection: 1,
                value_int: 1,
                ..Default::default()
            },
            "",
        );
    }

    #[test]
    fn test_map_preview_data_angle() {
        validate_rp(
            "in",
            "",
            "angle",
            "100turn",
            super::PreviewData {
                name: "test".into(),
                has_setter: true,
                kind: super::PreviewDataKind::Value,
                ..Default::default()
            },
            super::PropertyValue {
                display_string: "36000deg".into(),
                code: "36000".into(),
                value_type: super::PropertyValueType::Float,
                value_float: 36000.0,
                visual_items: std::rc::Rc::new(VecModel::from(vec![
                    "deg".into(),
                    "grad".into(),
                    "turn".into(),
                    "rad".into(),
                ]))
                .into(),
                ..Default::default()
            },
            "",
        );
    }

    #[test]
    fn test_map_preview_data_percent() {
        validate_rp(
            "in",
            "",
            "percent",
            "10%",
            super::PreviewData {
                name: "test".into(),
                has_setter: true,
                kind: super::PreviewDataKind::Value,
                ..Default::default()
            },
            super::PropertyValue {
                display_string: "10%".into(),
                code: "10".into(),
                value_type: super::PropertyValueType::Float,
                value_float: 10.0,
                visual_items: std::rc::Rc::new(VecModel::from(vec!["%".into()])).into(),
                ..Default::default()
            },
            "",
        );
    }

    #[test]
    fn test_map_preview_data_color() {
        validate_rp(
            "in",
            "",
            "color",
            "#aabbcc",
            super::PreviewData {
                name: "test".into(),
                has_setter: true,
                kind: super::PreviewDataKind::Value,
                ..Default::default()
            },
            super::PropertyValue {
                display_string: "#aabbcc".into(),
                code: "\"#aabbcc\"".into(),
                value_type: super::PropertyValueType::Color,
                value_brush: slint::Brush::SolidColor(slint::Color::from_argb_u8(
                    0xff, 0xaa, 0xbb, 0xcc,
                )),
                ..Default::default()
            },
            "",
        );
    }

    #[test]
    fn test_map_preview_data_int() {
        validate_rp(
            "in",
            "",
            "int",
            "12",
            super::PreviewData {
                name: "test".into(),
                has_setter: true,
                kind: super::PreviewDataKind::Value,
                ..Default::default()
            },
            super::PropertyValue {
                display_string: "12".into(),
                code: "12".into(),
                value_type: super::PropertyValueType::Integer,
                value_int: 12,
                ..Default::default()
            },
            "",
        );
    }

    #[test]
    fn test_map_preview_data_bool_true() {
        validate_rp(
            "out",
            "",
            "bool",
            "true",
            super::PreviewData {
                name: "test".into(),
                has_getter: true,
                kind: super::PreviewDataKind::Value,
                ..Default::default()
            },
            super::PropertyValue {
                display_string: "true".into(),
                code: "true".into(),
                value_type: super::PropertyValueType::Boolean,
                value_bool: true,
                ..Default::default()
            },
            "",
        );
    }

    #[test]
    fn test_map_preview_data_bool_false() {
        validate_rp(
            "in-out",
            "",
            "bool",
            "false",
            super::PreviewData {
                name: "test".into(),
                has_getter: true,
                has_setter: true,
                kind: super::PreviewDataKind::Value,
            },
            super::PropertyValue {
                display_string: "false".into(),
                code: "false".into(),
                value_type: super::PropertyValueType::Boolean,
                value_bool: false,
                ..Default::default()
            },
            "",
        );
    }

    #[test]
    fn test_map_preview_data_struct_with_array() {
        validate_rp(
            "in-out",
            r#"
            struct FooStruct { first: [string] }
            "#,
            "FooStruct",
            "{ first: [ \"first of a kind\", \"second of a kind\"] }",
            super::PreviewData {
                name: "test".into(),
                has_getter: true,
                has_setter: true,
                kind: super::PreviewDataKind::Table,
            },
            super::PropertyValue {
                accessor_path: "first".into(),
                display_string: "\"first of a kind\"".into(),
                code: "\"first of a kind\"".into(),
                value_type: super::PropertyValueType::String,
                value_string: "first of a kind".into(),
                ..Default::default()
            },
            "first",
        );
    }

    #[test]
    fn test_map_preview_data_struct() {
        validate_table_rp(
            "in-out",
            "struct FooStruct { bar: bool, count: int }",
            "FooStruct",
            "{ bar: true, count: 23 }",
            super::PreviewData {
                name: "test".into(),
                has_getter: true,
                has_setter: true,
                kind: super::PreviewDataKind::Table,
            },
            "{\n  \"bar\": true,\n  \"count\": 23\n}",
            false,
            vec!["bar".into(), "count".into()],
            vec![vec![
                super::PropertyValue {
                    display_string: "true".into(),
                    code: "true".into(),
                    value_type: super::PropertyValueType::Boolean,
                    value_bool: true,
                    ..Default::default()
                },
                super::PropertyValue {
                    display_string: "23".into(),
                    code: "23".into(),
                    value_type: super::PropertyValueType::Integer,
                    value_int: 23,
                    ..Default::default()
                },
            ]],
        );
    }

    #[test]
    fn test_map_preview_data_struct_of_structs() {
        validate_table_rp(
            "in-out",
            r#"
            struct C1 { c1_1: string, c1_2: int }
            struct C2 { c2_1: string, c2_2: int }
            struct FooStruct { first: C1, second: C2 }
            "#,
            "FooStruct",
            "{ first: { c1_1: \"first of a kind\", c1_2: 23 }, second: { c2_1: \"second of a kind\", c2_2: 42 } }",
            super::PreviewData {
                name: "test".into(),
                has_getter: true,
                has_setter: true,
                kind: super::PreviewDataKind::Table,
            },
            "{\n  \"first\": {\n    \"c1-1\": \"first of a kind\",\n    \"c1-2\": 23\n  },\n  \"second\": {\n    \"c2-1\": \"second of a kind\",\n    \"c2-2\": 42\n  }\n}",
            false,
            vec![
                "first.c1-1".into(),
                "first.c1-2".into(),
                "second.c2-1".into(),
                "second.c2-2".into(),
            ],
            vec![vec![
                super::PropertyValue {
                    display_string: "first of a kind".into(),
                    code: "\"first of a kind\"".into(),
                    value_type: super::PropertyValueType::String,
                    value_string: "first of a kind".into(),
                    ..Default::default()
                },
                super::PropertyValue {
                    display_string: "23".into(),
                    code: "23".into(),
                    value_type: super::PropertyValueType::Integer,
                    value_int: 23,
                    ..Default::default()
                },
                super::PropertyValue {
                    display_string: "second of a kind".into(),
                    code: "\"second of a kind\"".into(),
                    value_type: super::PropertyValueType::String,
                    value_string: "second of a kind".into(),
                    ..Default::default()
                },
                super::PropertyValue {
                    display_string: "42".into(),
                    code: "42".into(),
                    value_type: super::PropertyValueType::Integer,
                    value_int: 42,
                    ..Default::default()
                },
            ]],
        );
    }

    #[test]
    fn test_map_preview_data_array_of_struct_of_structs() {
        validate_table_rp(
            "in-out",
            r#"
            struct C1 { c1_1: string, c1_2: int }
            struct C2 { c2_1: string, c2_2: int }
            struct FooStruct { first: C1, second: C2 }
            "#,
            "[FooStruct]",
            "[{ first: { c1_1: \"first of a kind\", c1_2: 23 }, second: { c2_1: \"second of a kind\", c2_2: 42 } }, { first: { c1_1: \"row 2, 1\", c1_2: 3 }, second: { c2_1: \"row 2, 2\", c2_2: 2 } }]",
            super::PreviewData {
                name: "test".into(),
                has_getter: true,
                has_setter: true,
                kind: super::PreviewDataKind::Table,
            },
            "[\n  {\n    \"first\": {\n      \"c1-1\": \"first of a kind\",\n      \"c1-2\": 23\n    },\n    \"second\": {\n      \"c2-1\": \"second of a kind\",\n      \"c2-2\": 42\n    }\n  },\n  {\n    \"first\": {\n      \"c1-1\": \"row 2, 1\",\n      \"c1-2\": 3\n    },\n    \"second\": {\n      \"c2-1\": \"row 2, 2\",\n      \"c2-2\": 2\n    }\n  }\n]",
            true,
            vec![
                "first.c1-1".into(),
                "first.c1-2".into(),
                "second.c2-1".into(),
                "second.c2-2".into(),
            ],
            vec![
                vec![
                    super::PropertyValue {
                        display_string: "first of a kind".into(),
                        code: "\"first of a kind\"".into(),
                        value_type: super::PropertyValueType::String,
                        value_string: "first of a kind".into(),
                        ..Default::default()
                    },
                    super::PropertyValue {
                        display_string: "23".into(),
                        code: "23".into(),
                        value_type: super::PropertyValueType::Integer,
                        value_int: 23,
                        ..Default::default()
                    },
                    super::PropertyValue {
                        display_string: "second of a kind".into(),
                        code: "\"second of a kind\"".into(),
                        value_type: super::PropertyValueType::String,
                        value_string: "second of a kind".into(),
                        ..Default::default()
                    },
                    super::PropertyValue {
                        display_string: "42".into(),
                        code: "42".into(),
                        value_type: super::PropertyValueType::Integer,
                        value_int: 42,
                        ..Default::default()
                    },
                ],
                vec![
                    super::PropertyValue {
                        display_string: "row 2, 1".into(),
                        code: "\"row 2, 1\"".into(),
                        value_type: super::PropertyValueType::String,
                        value_string: "row 2, 1".into(),
                        ..Default::default()
                    },
                    super::PropertyValue {
                        display_string: "3".into(),
                        code: "3".into(),
                        value_type: super::PropertyValueType::Integer,
                        value_int: 3,
                        ..Default::default()
                    },
                    super::PropertyValue {
                        display_string: "row 2, 2".into(),
                        code: "\"row 2, 2\"".into(),
                        value_type: super::PropertyValueType::String,
                        value_string: "row 2, 2".into(),
                        ..Default::default()
                    },
                    super::PropertyValue {
                        display_string: "2".into(),
                        code: "2".into(),
                        value_type: super::PropertyValueType::Integer,
                        value_int: 2,
                        ..Default::default()
                    },
                ],
            ],
        );
    }

    #[test]
    fn test_map_preview_data_bool_array() {
        validate_table_rp(
            "in-out",
            "",
            "[bool]",
            "[ true, false ]",
            super::PreviewData {
                name: "test".into(),
                has_getter: true,
                has_setter: true,
                kind: super::PreviewDataKind::Table,
            },
            "[\n  true,\n  false\n]",
            true,
            vec!["".into()],
            vec![
                vec![super::PropertyValue {
                    display_string: "true".into(),
                    code: "true".into(),
                    value_type: super::PropertyValueType::Boolean,
                    value_bool: true,
                    ..Default::default()
                }],
                vec![super::PropertyValue {
                    display_string: "false".into(),
                    code: "false".into(),
                    value_type: super::PropertyValueType::Boolean,
                    value_bool: false,
                    ..Default::default()
                }],
            ],
        );
    }

    #[track_caller]
    fn validate_array_row_to_struct(indent_level: usize, row: Vec<PropertyValue>, expected: &str) {
        let model = std::rc::Rc::new(VecModel::from(row)).into();
        let received = super::table_row_to_struct(model, indent_level).unwrap();

        assert_eq!(received, expected);
    }

    #[test]
    fn test_table_row_to_struct() {
        fn bool_pv(value: bool, accessor_path: &str) -> PropertyValue {
            PropertyValue {
                accessor_path: SharedString::from(accessor_path),
                display_string: value.to_shared_string(),
                value_bool: value,
                code: value.to_shared_string(),
                ..Default::default()
            }
        }

        validate_array_row_to_struct(0, vec![bool_pv(true, "")], "true\n");
        validate_array_row_to_struct(1, vec![bool_pv(true, "")], "  true\n");
        validate_array_row_to_struct(2, vec![bool_pv(true, "")], "    true\n");
        validate_array_row_to_struct(3, vec![bool_pv(true, "")], "      true\n");
        validate_array_row_to_struct(
            1,
            vec![bool_pv(true, "test")],
            "  {\n    \"test\": true\n  }",
        );
        validate_array_row_to_struct(
            0,
            vec![bool_pv(true, "l1.l2.l3")],
            "{\n  \"l1\": {\n    \"l2\": {\n      \"l3\": true\n    }\n  }\n}",
        );
        validate_array_row_to_struct(
            0,
            vec![bool_pv(true, "l1.l2.l3"), bool_pv(false, "l1.test")],
            "{\n  \"l1\": {\n    \"l2\": {\n      \"l3\": true\n    },\n    \"test\": false\n  }\n}",
        );
    }
}
