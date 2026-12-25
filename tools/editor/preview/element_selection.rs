// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

use std::{cell::RefCell, pin::Pin, rc::Rc};

use i_slint_compiler::{
    object_tree::{ElementLocation, ElementRc},
    parser::{SyntaxKind, SyntaxNode, TextSize, syntax_nodes},
    source_path::SourcePath,
};
use i_slint_core::{
    InternalToken,
    items::ItemRc,
    lengths::{LogicalPoint, LogicalRect},
    properties::ChangeTracker,
};
use slint::{Model, ModelTracker, VecModel};
use slint_interpreter::{ComponentHandle, ComponentInstance, highlight::ElementCandidate};

use crate::preview::{self, SelectionNotification, ext::ElementRcNodeExt, ui};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ElementSelection {
    pub location: ElementLocation,
    pub instance_index: usize,
    pub editing_text: bool,
}

impl ElementSelection {
    pub fn same_element(&self, other: &Self) -> bool {
        self.location == other.location && self.instance_index == other.instance_index
    }

    pub fn geometry(
        &self,
        instance: &ComponentInstance,
    ) -> Option<slint_interpreter::highlight::HighlightedRect> {
        instance.component_positions(&self.location).get(self.instance_index).copied()
    }

    pub fn as_element_node(&self) -> Option<i_slint_editor_preview::ElementRcNode> {
        super::document_cache()?.element_node_at(&self.location)
    }
}

fn lsp_element_node_position(
    element: &syntax_nodes::Element,
    format: i_slint_editor_preview::ByteFormat,
) -> Option<(lsp_types::Url, lsp_types::Range)> {
    let start = element
        .parent()
        .filter(|parent| parent.kind() == SyntaxKind::SubElement)
        .map_or_else(|| element.text_range().start(), |parent| parent.text_range().start());
    let position = i_slint_editor_preview::util::text_size_to_lsp_position(
        &element.source_file,
        start,
        format,
    );
    Some((element.source_file.path().to_url()?, lsp_types::Range::new(position, position)))
}

pub fn unselect_element(editor_notification: SelectionNotification) {
    super::set_selected_element(None, editor_notification);
}

pub fn select_element_at_source_code_position(
    location: ElementLocation,
    position: Option<LogicalPoint>,
    editor_notification: preview::SelectionNotification,
) {
    let Some(component_instance) = super::component_instance() else {
        return;
    };
    select_element_at_source_code_position_impl(
        &component_instance,
        location,
        position,
        editor_notification,
    )
}

fn select_element_at_source_code_position_impl(
    component_instance: &ComponentInstance,
    location: ElementLocation,
    position: Option<LogicalPoint>,
    editor_notification: SelectionNotification,
) {
    let positions = component_instance.component_positions(&location);

    let instance_index = position
        .and_then(|p| positions.iter().enumerate().find_map(|(i, g)| g.contains(p).then_some(i)))
        .unwrap_or_default();

    super::set_selected_element(
        Some(ElementSelection { location, instance_index, editing_text: false }),
        editor_notification,
    );
}

pub fn restore_selection(
    mut selection: ElementSelection,
    editor_notification: SelectionNotification,
) {
    let Some(component_instance) = super::component_instance() else {
        return;
    };
    if selection.geometry(&component_instance).is_none() {
        selection.instance_index = 0;
    }
    super::set_selected_element(Some(selection), editor_notification);
}

struct HighlightPositionsModel {
    rows: VecModel<ui::SelectionRectangle>,
    change_tracker: ChangeTracker,
    location: ElementLocation,
    component_instance: RefCell<slint::Weak<ComponentInstance>>,
    instance_generation: Pin<Rc<i_slint_core::Property<u32>>>,
}

thread_local! {
    static HIGHLIGHT_POSITIONS: RefCell<std::rc::Weak<HighlightPositionsModel>> =
        RefCell::default();
}

impl HighlightPositionsModel {
    fn new(component_instance: ComponentInstance, location: ElementLocation) -> Rc<Self> {
        let rows = i_slint_core::properties::evaluate_no_tracking(|| {
            selection_rectangles(&component_instance, &location)
        });
        let queue = i_slint_core::window::WindowInner::from_pub(component_instance.window())
            .context()
            .change_handler_queue();
        let model = Rc::new(Self {
            rows: rows.into(),
            change_tracker: Default::default(),
            location,
            component_instance: RefCell::new(component_instance.as_weak()),
            instance_generation: Rc::pin(i_slint_core::Property::default()),
        });
        model.change_tracker.init_delayed(
            queue,
            Rc::downgrade(&model),
            |model_weak| {
                let model = model_weak.upgrade()?;
                model.instance_generation.as_ref().get();
                let component_instance = model.component_instance.borrow().upgrade()?;
                Some(selection_rectangles(&component_instance, &model.location))
            },
            |model_weak, positions| {
                if let (Some(model), Some(positions)) = (model_weak.upgrade(), positions) {
                    model.update(positions);
                }
            },
        );
        model
    }

    fn retarget(&self, component_instance: &ComponentInstance) {
        *self.component_instance.borrow_mut() = component_instance.as_weak();
        let generation = self.instance_generation.as_ref().get_untracked();
        self.instance_generation.as_ref().set(generation.wrapping_add(1));
    }

    fn update(&self, positions: &[ui::SelectionRectangle]) {
        if self.rows.row_count() != positions.len() {
            self.rows.set_vec(positions.to_vec());
            return;
        }

        for (row, position) in positions.iter().enumerate() {
            if self.rows.row_data(row).as_ref() == Some(position) {
                continue;
            }
            self.rows.set_row_data(row, position.clone());
        }
    }
}

impl Model for HighlightPositionsModel {
    type Data = ui::SelectionRectangle;

    fn row_count(&self) -> usize {
        self.rows.row_count()
    }

    fn row_data(&self, row: usize) -> Option<Self::Data> {
        self.rows.row_data(row)
    }

    fn model_tracker(&self) -> &dyn ModelTracker {
        self.rows.model_tracker()
    }
}

fn selection_rectangles(
    component_instance: &ComponentInstance,
    location: &ElementLocation,
) -> Vec<ui::SelectionRectangle> {
    component_instance
        .component_positions(location)
        .iter()
        .map(|geometry| ui::SelectionRectangle {
            width: geometry.rect.size.width,
            height: geometry.rect.size.height,
            x: geometry.rect.origin.x,
            y: geometry.rect.origin.y,
            angle: geometry.angle,
            transform_rotation: geometry.transform_rotation,
            describes_element: geometry.renders_as_rectangle,
            top_left_radius: geometry.corner_radii.top_left,
            top_right_radius: geometry.corner_radii.top_right,
            bottom_left_radius: geometry.corner_radii.bottom_left,
            bottom_right_radius: geometry.corner_radii.bottom_right,
        })
        .collect()
}

pub fn highlight_positions(
    source_uri: slint::SharedString,
    offset: i32,
) -> slint::ModelRc<ui::SelectionRectangle> {
    super::PREVIEW_STATE.with_borrow(|state| {
        if let Some(properties_api) = state.properties.upgrade() {
            properties_api.get_inspector_generation();
        }
    });
    let Some(path) = lsp_types::Url::parse(source_uri.as_str()).ok().map(SourcePath::from) else {
        return Default::default();
    };
    let location = ElementLocation { path, offset: (offset as u32).into() };
    let component_instance = super::component_instance();
    let cached = HIGHLIGHT_POSITIONS
        .with_borrow(|cached| cached.upgrade())
        .filter(|model| model.location == location);
    if let Some(model) = cached {
        if let Some(component_instance) = &component_instance {
            model.retarget(component_instance);
        }
        return model.into();
    }
    let Some(component_instance) = component_instance else {
        return Default::default();
    };
    let model = HighlightPositionsModel::new(component_instance, location);
    HIGHLIGHT_POSITIONS.set(Rc::downgrade(&model));
    model.into()
}

fn select_element_node(
    component_instance: &ComponentInstance,
    selected_element: &syntax_nodes::Element,
    position: LogicalPoint,
) {
    select_element_at_source_code_position_impl(
        component_instance,
        ElementLocation::of(selected_element),
        Some(position),
        SelectionNotification::Never,
    );

    let format = preview::PREVIEW_STATE.with_borrow(|state| state.format());

    if let Some((url, range)) = lsp_element_node_position(selected_element, format) {
        let to_lsp =
            preview::PREVIEW_STATE.with_borrow(|state| state.to_lsp.borrow().clone().unwrap());
        to_lsp.ask_editor_to_show_document(url, range, false).ok();
    }
}

/// Returns the root element of the previewed component,
/// or `None` if the document cache doesn't have it, such as during a reload.
pub fn root_element(component_instance: &ComponentInstance) -> Option<ElementRc> {
    super::PREVIEW_STATE.with_borrow(|preview_state| {
        let url = preview_state.current_component()?.url;
        let component = super::document_cache_from(preview_state)?
            .component(&url, Some(component_instance.definition().name()))?;
        Some(component.root_element.clone())
    })
}

fn element_syntax(path: &SourcePath, offset: TextSize) -> Option<syntax_nodes::Element> {
    let cache = super::document_cache()?;
    let document = cache.get_document_by_path(path)?.node.as_ref()?;
    canvas_element_at(document, offset)
}

fn canvas_element_at(document: &SyntaxNode, offset: TextSize) -> Option<syntax_nodes::Element> {
    if !document.text_range().contains(offset) {
        return None;
    }
    let token = document.token_at_offset(offset).right_biased()?;
    let mut ancestors = token.parent_ancestors();
    let element = ancestors
        .find(|node| node.kind() == SyntaxKind::Element && node.text_range().start() == offset)?;
    // Slot defaults can render under a different parent than the one the inspector resolves.
    if ancestors.any(|node| node.kind() == SyntaxKind::SlotDeclaration) {
        return None;
    }
    Some(element.into())
}

fn is_component_root(node: &syntax_nodes::Element) -> bool {
    node.parent().is_some_and(|parent| parent.kind() == SyntaxKind::Component)
}

struct SelectionCandidate {
    item: ElementCandidate,
    node: syntax_nodes::Element,
    is_in_root_component: bool,
}

impl SelectionCandidate {
    fn location(&self) -> ElementLocation {
        ElementLocation::of(&self.node)
    }

    fn type_name(&self) -> slint::SharedString {
        self.node
            .QualifiedName()
            .map(|name| name.text().to_string().trim().into())
            .unwrap_or_default()
    }

    fn matches_selection(&self, selection: &ElementSelection) -> bool {
        self.item.instance_index == selection.instance_index
            && self.location() == selection.location
    }

    fn stack_frame(&self, root: LogicalRect, is_selected: bool) -> ui::SelectionStackFrame {
        let ElementLocation { path, offset } = self.location();
        let rect = self.item.geometry.rect;
        let type_name = self.type_name();
        let id = self
            .node
            .parent()
            .filter(|parent| parent.kind() == SyntaxKind::SubElement)
            .and_then(|parent| parent.child_token(SyntaxKind::Identifier))
            .map(|id| id.text().into())
            .unwrap_or_default();
        let (is_layout, is_interactive) = preview::PREVIEW_STATE.with_borrow(|state| {
            state
                .known_components
                .iter()
                .find(|component| component.name == type_name.as_str())
                .map(|component| (component.is_layout, component.is_interactive))
                .unwrap_or_default()
        });
        let path: slint::SharedString = path.to_string().into();
        ui::SelectionStackFrame {
            width: rect.width() / root.width() * 100.0,
            height: rect.height() / root.height() * 100.0,
            x: (rect.origin.x + root.origin.x) / root.width() * 100.0,
            y: (rect.origin.y + root.origin.y) / root.height() * 100.0,
            is_in_root_component: self.is_in_root_component,
            is_selected,
            is_layout,
            is_interactive,
            type_name,
            file_name: path.clone(),
            element_path: path,
            element_offset: u32::from(offset) as i32,
            id,
        }
    }

    fn selectable(&self, enter_component: bool) -> bool {
        (self.is_in_root_component || enter_component) && !is_component_root(&self.node)
    }
}

fn collect_all_element_nodes_covering(
    position: LogicalPoint,
    component_instance: &ComponentInstance,
) -> Vec<SelectionCandidate> {
    let mut candidates = component_instance
        .element_candidates_at(position)
        .into_iter()
        .filter_map(|candidate| {
            let path = candidate.source_location.source_file.as_ref()?.path();
            if path.is_builtin() {
                return None;
            }
            let offset = u32::try_from(candidate.source_location.span.offset).ok()?.into();
            let node = element_syntax(path, offset)?;
            Some(SelectionCandidate { item: candidate, node, is_in_root_component: false })
        })
        .collect::<Vec<_>>();

    assign_is_in_root_component(&mut candidates);
    candidates
}

fn assign_is_in_root_component(candidates: &mut [SelectionCandidate]) {
    // A child can extend beyond the preview root, so the root may be missing from the hits.
    preview::PREVIEW_STATE.with_borrow(|state| {
        let Some(root) = &state.preview_root else { return };
        for candidate in candidates {
            candidate.is_in_root_component = candidate.node.source_file.path()
                == root.source_file.path()
                && root.text_range().contains_range(candidate.node.text_range());
        }
    });
}

fn select_element_at_impl(
    component_instance: &ComponentInstance,
    position: LogicalPoint,
    enter_component: bool,
) -> Option<SelectionCandidate> {
    collect_all_element_nodes_covering(position, component_instance)
        .into_iter()
        .find(|candidate| candidate.selectable(enter_component))
}

pub fn select_element_at(x: f32, y: f32, enter_component: bool) {
    let Some(component_instance) = super::component_instance() else {
        return;
    };

    let position = LogicalPoint::new(x, y);

    let Some(candidate) = select_element_at_impl(&component_instance, position, enter_component)
    else {
        unselect_element(SelectionNotification::Now);
        return;
    };

    select_element_node(&component_instance, &candidate.node, position);
}

fn hovered_element_at_impl(
    component_instance: &ComponentInstance,
    position: LogicalPoint,
    enter_component: bool,
    selected: Option<&ElementSelection>,
) -> ui::HoveredElement {
    let Some(candidate) = select_element_at_impl(component_instance, position, enter_component)
    else {
        return Default::default();
    };
    let location = candidate.location();
    let ElementLocation { path, offset } = &location;
    let is_over_selected_element = selected.is_some_and(|selection| {
        !element_syntax(&selection.location.path, selection.location.offset)
            .as_ref()
            .is_some_and(is_component_root)
            && component_instance
                .component_positions(&selection.location)
                .get(selection.instance_index)
                .is_some_and(|geometry| geometry.contains(position))
    });

    ui::HoveredElement {
        valid: true,
        is_selected: selected.is_some_and(|s| candidate.matches_selection(s)),
        is_over_selected_element,
        source_uri: path.to_url().map(|uri| uri.to_string().into()).unwrap_or_default(),
        element_path: path.to_string().into(),
        element_offset: i32::try_from(u32::from(*offset)).unwrap_or_default(),
        type_name: candidate.type_name(),
        geometry: Rc::new(VecModel::from(selection_rectangles(component_instance, &location)))
            .into(),
    }
}

pub fn hovered_element_at(x: f32, y: f32, enter_component: bool) -> ui::HoveredElement {
    let Some(component_instance) = super::component_instance() else {
        return Default::default();
    };

    hovered_element_at_impl(
        &component_instance,
        LogicalPoint::new(x, y),
        enter_component,
        super::selected_element().as_ref(),
    )
}

pub fn selection_stack_at(x: f32, y: f32) -> slint::ModelRc<ui::SelectionStackFrame> {
    let Some(instance) = super::component_instance() else {
        return Default::default();
    };
    let root = ItemRc::new_root(instance.as_item_tree(InternalToken));
    let Some(root_geometry) = instance.item_position(&root, InternalToken) else {
        return Default::default();
    };
    let root = root_geometry.rect;
    if root.is_empty() {
        return Default::default();
    }

    let position = LogicalPoint::new(x, y);
    let candidates = collect_all_element_nodes_covering(position, &instance);
    let selected = super::selected_element()
        .and_then(|selection| candidates.iter().position(|c| c.matches_selection(&selection)))
        .or_else(|| {
            let index = candidates.iter().position(|c| c.selectable(true))?;
            select_element_node(&instance, &candidates[index].node, position);
            Some(index)
        });

    let mut result = candidates
        .iter()
        .enumerate()
        .filter(|(_, candidate)| candidate.selectable(true))
        .map(|(index, candidate)| candidate.stack_frame(root, selected == Some(index)))
        .collect::<Vec<_>>();

    let common_directory = i_slint_editor_preview::util::common_directory(
        result.iter().map(|frame| frame.file_name.as_str()).filter(|name| !name.starts_with("/@")),
    );
    for frame in result.iter_mut() {
        let new_file_name = match frame.file_name.strip_prefix("/@") {
            Some(library) => format!("@{library:?}"),
            None => frame
                .file_name
                .strip_prefix(common_directory.as_str())
                .unwrap_or(&frame.file_name)
                .to_string(),
        };
        frame.file_name = new_file_name.into();
    }

    Rc::new(slint::VecModel::from(result)).into()
}

pub fn filter_sort_selection_stack(
    model: slint::ModelRc<ui::SelectionStackFrame>,
    filter_text: slint::SharedString,
    filter: ui::SelectionStackFilter,
) -> slint::ModelRc<ui::SelectionStackFrame> {
    use slint::ModelExt;
    use ui::{SelectionStackFilter, SelectionStackFrame};

    fn filter_fn(frame: &SelectionStackFrame, filter: SelectionStackFilter) -> bool {
        match filter {
            SelectionStackFilter::Nothing => false,
            SelectionStackFilter::Layouts => frame.is_layout,
            SelectionStackFilter::Interactive => frame.is_interactive,
            SelectionStackFilter::Others => !frame.is_interactive && !frame.is_layout,
            SelectionStackFilter::LayoutsAndInteractive => frame.is_layout || frame.is_interactive,
            SelectionStackFilter::LayoutsAndOthers => frame.is_layout || !frame.is_interactive,
            SelectionStackFilter::InteractiveAndOthers => frame.is_interactive || !frame.is_layout,
            SelectionStackFilter::Everything => true,
        }
    }

    let filter_text = filter_text.to_string();

    if filter_text.is_empty() && filter == SelectionStackFilter::Everything {
        model
    } else if filter_text.as_str().chars().any(|c| !c.is_lowercase()) {
        Rc::new(model.filter(move |frame| {
            filter_fn(frame, filter)
                && (frame.id.contains(&filter_text)
                    || frame.type_name.contains(&filter_text)
                    || frame.file_name.contains(&filter_text))
        }))
        .into()
    } else {
        Rc::new(model.filter(move |frame| {
            filter_fn(frame, filter)
                && (frame.id.to_lowercase().contains(&filter_text)
                    || frame.type_name.to_lowercase().contains(&filter_text)
                    || frame.file_name.to_lowercase().contains(&filter_text))
        }))
        .into()
    }
}

pub fn parent_layout_kind(element: &i_slint_editor_preview::ElementRcNode) -> ui::LayoutKind {
    element.parent().map(|p| p.layout_kind()).unwrap_or(ui::LayoutKind::None)
}

fn select_element_behind_impl(
    component_instance: &ComponentInstance,
    selected: &ElementLocation,
    position: LogicalPoint,
    enter_component: bool,
    reverse: bool,
) -> Option<SelectionCandidate> {
    let candidates = collect_all_element_nodes_covering(position, component_instance);
    let current = candidates.iter().position(|candidate| candidate.location() == *selected)?;
    if reverse {
        candidates
            .into_iter()
            .take(current)
            .rfind(|candidate| candidate.selectable(enter_component))
    } else {
        candidates
            .into_iter()
            .skip(current + 1)
            .find(|candidate| candidate.selectable(enter_component))
    }
}

pub fn select_element_behind(x: f32, y: f32, enter_component: bool, reverse: bool) {
    let Some(component_instance) = super::component_instance() else {
        return;
    };
    let position = LogicalPoint::new(x, y);
    let Some(selected) = super::selected_element() else {
        return;
    };

    let Some(candidate) = select_element_behind_impl(
        &component_instance,
        &selected.location,
        position,
        enter_component,
        reverse,
    ) else {
        return;
    };

    select_element_node(&component_instance, &candidate.node, position);
}

pub fn reselect_element() {
    super::set_selected_element(super::selected_element(), SelectionNotification::Never);
}

#[cfg(test)]
mod tests {
    use i_slint_editor_preview::test;

    use i_slint_compiler::object_tree::ElementLocation;
    use i_slint_compiler::parser::TextSize;
    use i_slint_compiler::source_path::SourcePath;
    use i_slint_core::lengths::LogicalPoint;
    use slint::Model;
    use slint_interpreter::ComponentInstance;

    fn demo_app() -> ComponentInstance {
        crate::preview::test::interpret_test(
            "fluent",
            r#"import { Button } from "std-widgets.slint";

component SomeComponent { // 69
    @children
}

component Main { // 109
    width: 200px;
    height: 200px;

    HorizontalLayout { // 160
        Rectangle { // 194
            SomeComponent { // 225
                Button { // 264
                    text: "Press me";
                }
            }
            /* @lsp:ignore-node */
        }
    }
}

export { Main }
"#,
        )
    }

    #[test]
    fn picking_slot_contents_works() {
        let source = r#"
component Host {
    slot header;
    VerticalLayout { header { } }
}
export component Main { Host { header << Image { } } }
"#;
        let document =
            i_slint_compiler::parser::parse(source.into(), None, None, &mut Default::default());
        let offset = source.find("Image").unwrap() as u32;
        assert!(super::canvas_element_at(&document, offset.into()).is_some());
    }

    #[test]
    fn test_find_covering_elements() {
        let component_instance = demo_app();

        let covers_center = super::collect_all_element_nodes_covering(
            LogicalPoint::new(100.0, 100.0),
            &component_instance,
        );
        let test_file = test::test_file_name("test_data.slint");
        let expected_offsets = [264_u32, 69, 225, 194, 160, 109];
        assert_eq!(covers_center.len(), expected_offsets.len());

        for (candidate, expected_offset) in covers_center.iter().zip(&expected_offsets) {
            assert_eq!(candidate.location().path, test_file);
            assert_eq!(candidate.location().offset, (*expected_offset).into());
        }

        let covers_below = super::collect_all_element_nodes_covering(
            LogicalPoint::new(100.0, 180.0),
            &component_instance,
        );
        assert_eq!(covers_below.len(), covers_center.len() - 3);
        for (below, center) in covers_below.iter().zip(&covers_center[3..]) {
            assert_eq!(below.location(), center.location());
        }
    }

    #[test]
    fn test_element_selection() {
        let component_instance = demo_app();
        let position = LogicalPoint::new(100.0, 100.0);
        let candidates = super::collect_all_element_nodes_covering(position, &component_instance);
        for enter_component in [false, true] {
            let mut selected =
                super::select_element_at_impl(&component_instance, position, enter_component)
                    .unwrap();
            assert_eq!(selected.location(), candidates[0].location());
            let cycle = |selected: &super::SelectionCandidate, reverse| {
                super::select_element_behind_impl(
                    &component_instance,
                    &selected.location(),
                    position,
                    enter_component,
                    reverse,
                )
            };
            assert!(cycle(&selected, true).is_none());
            for index in [2, 3, 4] {
                selected = cycle(&selected, false).unwrap();
                assert_eq!(selected.location(), candidates[index].location());
            }
            assert!(cycle(&selected, false).is_none());
            for index in [3, 2, 0] {
                selected = cycle(&selected, true).unwrap();
                assert_eq!(selected.location(), candidates[index].location());
            }
            assert!(cycle(&selected, true).is_none());
        }
    }

    #[test]
    fn selection_stack_lists_hits_from_front_to_back() {
        use crate::preview::tests::{apply_availability_test_source, availability_test_editor};

        let editor = availability_test_editor();
        let source = r#"export component Main inherits Window {
            width: 200px;
            height: 100px;
            row := HorizontalLayout { input := TouchArea { } }
        }"#;
        apply_availability_test_source(&editor, source, true);
        super::unselect_element(super::SelectionNotification::Never);

        let stack = super::selection_stack_at(100., 50.);
        assert_eq!(stack.row_count(), 2);
        let input = stack.row_data(0).unwrap();
        assert_eq!(input.id, "input");
        assert_eq!(input.type_name, "TouchArea");
        assert!(input.is_interactive && input.is_selected);
        assert_eq!(input.element_offset, source.find("TouchArea").unwrap() as i32);
        let row = stack.row_data(1).unwrap();
        assert_eq!(row.id, "row");
        assert!(row.is_layout && !row.is_selected);
        assert_eq!((row.width, row.height), (100., 100.));
    }

    #[test]
    fn test_select_imported_component_at_use_site() {
        use crate::preview::test::interpret_test_with_sources;
        use i_slint_editor_preview::test::{main_test_file_name, test_file_name};
        use std::collections::HashMap;

        let main_path = main_test_file_name();
        let controls_path = test_file_name("controls.slint");

        let main_source = format!(
            r#"import {{ MyInput }} from "{controls}";

export component Demo inherits Window {{
    width: 200px;
    height: 200px;

    MyInput {{
        x: 0px; y: 0px;
        width: 200px;
        height: 200px;
    }}
}}
"#,
            controls = controls_path
        );

        let controls_source = r#"component InputBlocker {
    width: 100%;
    height: 100%;
    TouchArea {
        clicked => { }
    }
}

export component MyInput {
    width: 100%;
    height: 100%;
    auth-checker := InputBlocker { }
}
"#;

        let component_instance = interpret_test_with_sources(
            "fluent",
            HashMap::from([
                (main_path.clone(), main_source),
                (controls_path.clone(), controls_source.to_string()),
            ]),
        );

        let selected = super::select_element_at_impl(
            &component_instance,
            LogicalPoint::new(100.0, 100.0),
            /* enter_component */ false,
        )
        .expect("a click on MyInput should select something");

        let path = selected.location().path;
        assert_eq!(
            path, main_path,
            "selection without `enter_component` should land on the MyInput use site \
             in the main file, not on a node inside the imported component"
        );
    }

    #[test]
    fn test_hovered_element_matches_click_selection_and_geometry() {
        let component_instance = demo_app();
        let position = LogicalPoint::new(100.0, 100.0);
        let selected = super::select_element_at_impl(&component_instance, position, false)
            .expect("a click on the center should select an element");
        let expected_location = selected.location();
        let hovered = super::hovered_element_at_impl(&component_instance, position, false, None);

        assert!(hovered.valid);
        assert_eq!(hovered.element_path, expected_location.path.to_string());
        assert_eq!(
            hovered.element_offset,
            i32::try_from(u32::from(expected_location.offset)).unwrap()
        );
        let hovered_geometry = hovered
            .geometry
            .row_data(selected.item.instance_index)
            .expect("the hovered instance should have geometry");
        assert_eq!(hovered_geometry.x, selected.item.geometry.rect.origin.x);
        assert_eq!(hovered_geometry.y, selected.item.geometry.rect.origin.y);
        assert_eq!(hovered_geometry.width, selected.item.geometry.rect.size.width);
        assert_eq!(hovered_geometry.height, selected.item.geometry.rect.size.height);
        assert_eq!(hovered_geometry.angle, selected.item.geometry.angle);

        let outside = super::hovered_element_at_impl(
            &component_instance,
            LogicalPoint::new(201.0, 100.0),
            false,
            None,
        );
        assert!(!outside.valid);
    }

    #[test]
    fn test_hovered_element_distinguishes_inlined_component_uses() {
        let source = r#"import { GroupBox } from "std-widgets.slint";
export component Main inherits Window {
    width: 200px;
    height: 180px;
    first := GroupBox {
        x: 0px;
        y: 0px;
        width: 180px;
        height: 80px;
        title: "First";
    }
    second := GroupBox {
        x: 0px;
        y: 100px;
        width: 180px;
        height: 80px;
        title: "Second";
    }
}
"#;
        let component_instance = crate::preview::test::interpret_test("fluent", source);
        let hovered = super::hovered_element_at_impl(
            &component_instance,
            LogicalPoint::new(20.0, 20.0),
            false,
            None,
        );

        assert!(hovered.valid);
        assert_eq!(
            hovered.element_offset,
            i32::try_from(source.find("GroupBox {\n        x: 0px").unwrap()).unwrap()
        );
    }

    #[test]
    fn test_hovered_element_respects_component_boundary() {
        use crate::preview::test::interpret_test_with_sources;
        use i_slint_editor_preview::test::{main_test_file_name, test_file_name};
        use std::collections::HashMap;

        let main_path = main_test_file_name();
        let controls_path = test_file_name("controls.slint");
        let main_source = format!(
            r#"import {{ MyInput }} from "{controls}";

export component Demo inherits Window {{
    width: 200px;
    height: 200px;

    MyInput {{
        x: 0px; y: 0px;
        width: 200px;
        height: 200px;
    }}
}}
"#,
            controls = controls_path
        );
        let controls_source = r#"export component MyInput {
    width: 100%;
    height: 100%;
    Rectangle { }
}
"#;
        let component_instance = interpret_test_with_sources(
            "fluent",
            HashMap::from([
                (main_path.clone(), main_source),
                (controls_path, controls_source.to_string()),
            ]),
        );
        let position = LogicalPoint::new(100.0, 100.0);
        let hovered = super::hovered_element_at_impl(&component_instance, position, false, None);

        assert!(hovered.valid);
        assert_eq!(SourcePath::new(hovered.element_path.as_str()), main_path);
    }

    #[test]
    fn picking_outside_the_root_respects_component_boundaries() {
        let source = r#"
component Child {
    Rectangle { x: 200px; y: 0px; width: 200px; height: 200px; }
}
export component Root {
    width: 200px;
    height: 200px;
    Child { x: 0px; y: 0px; }
}"#;
        let instance = crate::preview::test::interpret_test("fluent", source);
        let position = LogicalPoint::new(250., 100.);
        assert!(super::select_element_at_impl(&instance, position, false).is_none());
        let child = super::select_element_at_impl(&instance, position, true).unwrap();
        assert_eq!(u32::from(child.location().offset), source.find("Rectangle").unwrap() as u32);
    }

    #[test]
    fn test_hovered_element_distinguishes_repeated_instances() {
        let component_instance = crate::preview::test::interpret_test(
            "fluent",
            r#"export component Main inherits Window {
    width: 120px;
    height: 60px;

    for i in [0, 1]: Rectangle {
        x: i * 60px;
        width: 50px;
        height: 50px;
    }
}
"#,
        );

        let first = super::hovered_element_at_impl(
            &component_instance,
            LogicalPoint::new(10.0, 10.0),
            false,
            None,
        );
        let second = super::hovered_element_at_impl(
            &component_instance,
            LogicalPoint::new(70.0, 10.0),
            false,
            None,
        );
        assert!(first.valid && second.valid);
        assert_eq!(first.element_path, second.element_path);
        assert_eq!(first.element_offset, second.element_offset);
        assert_eq!(first.geometry.row_count(), 2);
        assert_eq!(second.geometry.row_count(), 2);
        assert_ne!(first.geometry.row_data(0).unwrap().x, first.geometry.row_data(1).unwrap().x);

        let selection = super::ElementSelection {
            location: ElementLocation {
                path: SourcePath::new(first.element_path.as_str()),
                offset: TextSize::from(first.element_offset as u32),
            },
            instance_index: 1,
            editing_text: false,
        };
        let selected_second = super::hovered_element_at_impl(
            &component_instance,
            LogicalPoint::new(70.0, 10.0),
            false,
            Some(&selection),
        );
        let selected_first = super::hovered_element_at_impl(
            &component_instance,
            LogicalPoint::new(10.0, 10.0),
            false,
            Some(&selection),
        );
        assert!(selected_second.is_selected);
        assert!(!selected_first.is_selected);
        assert!(selected_second.is_over_selected_element);
        assert!(!selected_first.is_over_selected_element);
    }

    #[test]
    fn test_selected_root_does_not_cover_hovered_children() {
        let source = r#"export component Main inherits Window {
    width: 120px;
    height: 60px;

    Rectangle {
        x: 0px;
        y: 0px;
        width: 50px;
        height: 50px;
    }
}
"#;
        let component_instance = crate::preview::test::interpret_test("fluent", source);
        let root = super::ElementSelection {
            location: ElementLocation {
                path: i_slint_editor_preview::test::main_test_file_name(),
                offset: TextSize::from(source.find("Window {").unwrap() as u32),
            },
            instance_index: 0,
            editing_text: false,
        };

        let hovered = super::hovered_element_at_impl(
            &component_instance,
            LogicalPoint::new(10.0, 10.0),
            false,
            Some(&root),
        );

        assert!(hovered.valid && !hovered.is_selected);
        assert!(!hovered.is_over_selected_element);
    }
}
