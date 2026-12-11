// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

use std::cell::RefCell;
use std::num::NonZeroUsize;

use i_slint_compiler::diagnostics::{BuildDiagnostics, SourceFile};
use i_slint_compiler::object_tree::{self, ElementLocation};
use i_slint_compiler::parser::{
    SyntaxKind, SyntaxNode, SyntaxToken, TextRange, TextSize, syntax_nodes,
};
use i_slint_compiler::source_path::SourcePath;
use i_slint_core::lengths::{LogicalPoint, LogicalRect, LogicalSize};
use slint_interpreter::ComponentInstance;

use crate::preview::{self, element_selection, ui};
use i_slint_editor_preview::editing::{import_edit, text_edit};
use i_slint_editor_preview::util;
use i_slint_live_preview::protocol::VersionedUrl;

use crate::preview::ext::ElementRcNodeExt;

pub fn placeholder() -> String {
    format!(
        " Rectangle {{ min-width: 16px; min-height: 16px; /* {} */ }}",
        i_slint_editor_preview::NODE_IGNORE_COMMENT
    )
}

#[derive(Clone, Debug)]
pub struct DropInformation {
    pub target_element_node: i_slint_editor_preview::ElementRcNode,
    pub insert_info: InsertInformation,
    pub drop_mark: Option<DropMark>,
    /// Child to insert *before* (or usize::MAX)
    pub child_index: usize,
}

#[derive(Clone, Debug)]
pub struct InsertInformation {
    pub insertion_position: i_slint_editor_preview::editing::VersionedPosition,
    pub replacement_range: u32,
    pub pre_indent: String,
    pub indent: String,
    pub post_indent: String,
}

#[derive(Clone, Debug)]
enum DropAccept {
    Yes,   // This element will definitely handle the drop event
    Maybe, // This element can handle the drop event, but maybe someone else is better suited
    No,
}

fn border_size(dimension: f32) -> f32 {
    let bs = (dimension / 4.0).floor();
    if bs > 8.0 { 8.0 } else { bs }
}

// We calculate the area where the drop event will be handled for certain and those where
// we might want to delegate to something else.
//
// The idea is to delegate to lower elements when we hit a `Maybe`.
// Changing the conditions of when to stop the delegation allows to fine-tune
// the results. I expect this to happen based on the kind of layout seen in the
// stack of `ElementRcNode`s.
fn calculate_drop_acceptance(
    geometry: &LogicalRect,
    position: LogicalPoint,
    layout_kind: &crate::preview::ui::LayoutKind,
) -> DropAccept {
    assert!(geometry.contains(position)); // Just checked that before calling this

    let horizontal = border_size(geometry.size.width);
    let vertical = border_size(geometry.size.height);

    let certain_rect = match layout_kind {
        ui::LayoutKind::None => LogicalRect::new(
            LogicalPoint::new(geometry.origin.x + horizontal, geometry.origin.y + vertical),
            LogicalSize::new(
                geometry.size.width - (2.0 * horizontal),
                geometry.size.height - (2.0 * vertical),
            ),
        ),
        ui::LayoutKind::Horizontal => LogicalRect::new(
            LogicalPoint::new(geometry.origin.x, geometry.origin.y + vertical),
            LogicalSize::new(geometry.size.width, geometry.size.height - (2.0 * vertical)),
        ),
        ui::LayoutKind::Vertical => LogicalRect::new(
            LogicalPoint::new(geometry.origin.x + horizontal, geometry.origin.y),
            LogicalSize::new(geometry.size.width - (2.0 * horizontal), geometry.size.height),
        ),
        ui::LayoutKind::Grid | ui::LayoutKind::Flexbox => *geometry,
    };

    if certain_rect.contains(position) { DropAccept::Yes } else { DropAccept::Maybe }
}

#[derive(Debug)]
struct Zone {
    start: f32,
    end: f32,
}

struct DropZoneIterator<'a> {
    input: Box<dyn Iterator<Item = (usize, (bool, (f32, f32)))> + 'a>,
    last_mid: f32,
    last_end: f32,
    start: f32,
    end: f32,
    state: DropZoneIteratorState,
}

#[derive(Debug)]
enum DropZoneIteratorState {
    NotStarted,
    InProgress,
    AtEnd,
}
impl<'a> DropZoneIterator<'a> {
    fn new(start: f32, end: f32, input: impl Iterator<Item = (bool, (f32, f32))> + 'a) -> Self {
        Self {
            input: Box::new(input.enumerate()),
            last_mid: start,
            last_end: start,
            start,
            end,
            state: DropZoneIteratorState::NotStarted,
        }
    }
}

impl Iterator for DropZoneIterator<'_> {
    type Item = (usize, Zone, Zone);

    fn next(&mut self) -> Option<Self::Item> {
        if let Some((current_index, (is_selected, (cur_start, cur_end)))) = self.input.next() {
            let cur_mid = cur_start + (cur_end - cur_start) / 2.0;

            let last_mid = self.last_mid;
            let last_end = self.last_end;

            self.last_mid = cur_mid;
            self.last_end = cur_end;

            if is_selected {
                if let Some((_, (next_is_selected, (next_start, next_end)))) = self.input.next() {
                    assert!(!next_is_selected); // We can not handle the same element twice in the same layout:-)
                    self.state = DropZoneIteratorState::InProgress;

                    let next_mid = next_start + (next_end - next_start) / 2.0;

                    self.last_mid = next_mid;
                    self.last_end = next_end;

                    return Some((
                        current_index,
                        Zone { start: last_mid, end: next_mid },
                        Zone { start: cur_start, end: cur_end },
                    ));
                } else {
                    self.state = DropZoneIteratorState::AtEnd;

                    return Some((
                        current_index,
                        Zone { start: last_mid, end: self.end },
                        Zone { start: cur_start, end: cur_end },
                    ));
                }
            }

            match self.state {
                DropZoneIteratorState::NotStarted => {
                    self.state = DropZoneIteratorState::InProgress;
                    Some((
                        current_index,
                        Zone { start: self.start, end: cur_mid },
                        Zone { start: self.start, end: self.start + 1.0 },
                    ))
                }
                DropZoneIteratorState::InProgress => {
                    self.state = DropZoneIteratorState::InProgress;
                    let drop_loc = last_end + (cur_start - last_end) / 2.0;
                    Some((
                        current_index,
                        Zone { start: last_mid, end: cur_mid },
                        Zone { start: drop_loc, end: drop_loc + 1.0 },
                    ))
                }
                DropZoneIteratorState::AtEnd => None,
            }
        } else {
            match self.state {
                DropZoneIteratorState::NotStarted => {
                    self.state = DropZoneIteratorState::AtEnd;
                    Some((
                        usize::MAX,
                        Zone { start: self.start, end: self.end },
                        Zone {
                            start: self.start + (self.end - self.start) / 2.0,
                            end: self.start + 1.0 + (self.end - self.start) / 2.0,
                        },
                    ))
                }
                DropZoneIteratorState::InProgress => {
                    self.state = DropZoneIteratorState::AtEnd;
                    Some((
                        usize::MAX,
                        Zone { start: self.last_mid, end: self.end },
                        Zone { start: self.end - 1.0, end: self.end },
                    ))
                }
                DropZoneIteratorState::AtEnd => None,
            }
        }
    }
}

// calculate where to draw the `DropMark`
fn calculate_drop_information_for_layout(
    geometry: &LogicalRect,
    position: LogicalPoint,
    layout_kind: &crate::preview::ui::LayoutKind,
    children_geometries: &[(bool, LogicalRect)],
) -> (Option<DropMark>, usize) {
    match layout_kind {
        ui::LayoutKind::None => unreachable!("We are in a layout"),
        ui::LayoutKind::Horizontal => {
            for (index, hit_zone, drop_zone) in DropZoneIterator::new(
                geometry.origin.x,
                geometry.origin.x + geometry.size.width,
                children_geometries
                    .iter()
                    .map(|(is_sel, g)| (*is_sel, (g.origin.x, g.origin.x + g.size.width))),
            ) {
                let hit_rect = LogicalRect::new(
                    LogicalPoint::new(hit_zone.start, geometry.origin.y),
                    LogicalSize::new(hit_zone.end - hit_zone.start, geometry.size.height),
                );
                if hit_rect.contains(position) {
                    return (
                        Some(DropMark {
                            start: LogicalPoint::new(drop_zone.start, geometry.origin.y),
                            end: LogicalPoint::new(
                                drop_zone.end,
                                geometry.origin.y + geometry.size.height,
                            ),
                        }),
                        index,
                    );
                }
            }
            unreachable!("We missed the target layout")
        }
        ui::LayoutKind::Vertical => {
            for (index, hit_zone, drop_zone) in DropZoneIterator::new(
                geometry.origin.y,
                geometry.origin.y + geometry.size.height,
                children_geometries
                    .iter()
                    .map(|(is_sel, g)| (*is_sel, (g.origin.y, g.origin.y + g.size.height))),
            ) {
                let hit_rect = LogicalRect::new(
                    LogicalPoint::new(geometry.origin.x, hit_zone.start),
                    LogicalSize::new(geometry.size.width, hit_zone.end - hit_zone.start),
                );
                if hit_rect.contains(position) {
                    return (
                        Some(DropMark {
                            start: LogicalPoint::new(geometry.origin.x, drop_zone.start),
                            end: LogicalPoint::new(
                                geometry.origin.x + geometry.size.width,
                                drop_zone.end,
                            ),
                        }),
                        index,
                    );
                }
            }
            unreachable!("We missed the target layout")
        }
        ui::LayoutKind::Grid | ui::LayoutKind::Flexbox => {
            // TODO: Do something here
            (None, usize::MAX)
        }
    }
}

fn accept_drop_at(
    element_node: &i_slint_editor_preview::ElementRcNode,
    component_instance: &ComponentInstance,
    position: LogicalPoint,
) -> DropAccept {
    let layout_kind = element_node.layout_kind();
    let Some(geometry) = element_node.geometry_at(component_instance, position) else {
        return DropAccept::No;
    };
    if geometry.angle != 0.0 {
        return DropAccept::No;
    }
    calculate_drop_acceptance(&geometry.rect, position, &layout_kind)
}

#[derive(Clone, Debug)]
pub struct DropMark {
    pub start: i_slint_core::lengths::LogicalPoint,
    pub end: i_slint_core::lengths::LogicalPoint,
}

pub fn insert_position_at_end(
    target_element_node: &i_slint_editor_preview::ElementRcNode,
) -> Option<InsertInformation> {
    target_element_node.with_element_node(|node| {
        let closing_brace = i_slint_editor_preview::util::last_non_ws_token(node)?;
        let closing_brace_offset = closing_brace.text_range().start();

        let before_closing = closing_brace.prev_token()?;

        let (pre_indent, indent, post_indent, offset, replacement_range) = if before_closing.kind()
            == SyntaxKind::Whitespace
            && before_closing.text().contains('\n')
        {
            let bracket_indent = before_closing.text().split('\n').next_back().unwrap(); // must exist in this branch
            (
                "    ".to_string(),
                format!("{bracket_indent}    "),
                bracket_indent.to_string(),
                closing_brace_offset,
                0,
            )
        } else if before_closing.kind() == SyntaxKind::Whitespace
            && !before_closing.text().contains('\n')
        {
            let indent = util::find_element_indent(target_element_node).unwrap_or_default();
            let ws_len = before_closing.text().len() as u32;
            (
                format!("\n{indent}    "),
                format!("{indent}    "),
                indent,
                closing_brace_offset - TextSize::new(ws_len),
                ws_len,
            )
        } else {
            let indent = util::find_element_indent(target_element_node).unwrap_or_default();
            (format!("\n{indent}    "), format!("{indent}    "), indent, closing_brace_offset, 0)
        };

        let url = node.source_file.path().to_url()?;
        let (version, _) = preview::get_url_from_cache(&url).ok()?;

        Some(InsertInformation {
            insertion_position: i_slint_editor_preview::editing::VersionedPosition::new(
                VersionedUrl::new(url, version),
                offset,
            ),
            replacement_range,
            pre_indent,
            indent,
            post_indent,
        })
    })
}

pub fn insert_position_before_child(
    target_element_node: &i_slint_editor_preview::ElementRcNode,
    child_index: usize,
) -> Option<InsertInformation> {
    target_element_node.with_element_node(|node| {
        for (index, child_node) in node
            .children()
            .filter(|n| {
                [
                    SyntaxKind::SubElement,
                    SyntaxKind::RepeatedElement,
                    SyntaxKind::ConditionalElement,
                ]
                .contains(&n.kind())
            })
            .enumerate()
        {
            if index < child_index {
                continue;
            }

            assert!(index == child_index);

            let first_token = child_node.first_token()?;
            let first_token_offset = first_token.text_range().start();
            let before_first_token = first_token.prev_token()?;

            let (pre_indent, indent) = if before_first_token.kind() == SyntaxKind::Whitespace
                && before_first_token.text().contains('\n')
            {
                let element_indent = before_first_token.text().split('\n').next_back().unwrap(); // must exist in this branch
                ("".to_string(), element_indent.to_string())
            } else if before_first_token.kind() == SyntaxKind::Whitespace
                && !before_first_token.text().contains('\n')
            {
                let indent = util::find_element_indent(target_element_node).unwrap_or_default();
                ("".to_string(), format!("{indent}    "))
            } else {
                let indent = util::find_element_indent(target_element_node).unwrap_or_default();
                (format!("\n{indent}    "), format!("{indent}    "))
            };

            let url = child_node.source_file.path().to_url()?;
            let (version, _) = preview::get_url_from_cache(&url).ok()?;

            return Some(InsertInformation {
                insertion_position: i_slint_editor_preview::editing::VersionedPosition::new(
                    VersionedUrl::new(url, version),
                    first_token_offset,
                ),
                replacement_range: 0,
                pre_indent,
                indent: indent.clone(),
                post_indent: indent,
            });
        }

        // We should never get here...
        None
    })
}

/// Insert before the first component (exported or not) or at the very end of the document if no
/// Component is found.
fn insert_position_before_first_component(
    document_cache: &i_slint_editor_preview::DocumentCache,
    document: &syntax_nodes::Document,
) -> Option<InsertInformation> {
    let url = {
        let url = document.source_file.path().to_url()?;
        let version = document_cache.document_version_by_path(document.source_file.path());
        VersionedUrl::new(url, version)
    };

    let first_component: Option<SyntaxNode> = document.Component().next().map(|c| c.into());
    let first_exported_component: Option<SyntaxNode> =
        document.ExportsList().find(|el| el.Component().is_some()).map(|el| el.into());

    let first_component_node = if first_component
        .as_ref()
        .map(|sn| u32::from(sn.text_range().start()))
        .unwrap_or(u32::MAX)
        < first_exported_component
            .as_ref()
            .map(|sn| u32::from(sn.text_range().start()))
            .unwrap_or(u32::MAX)
    {
        first_component
    } else {
        first_exported_component
    };

    fn find_pre_indent_and_replacement(token: &SyntaxToken) -> (String, u32) {
        match token.kind() {
            SyntaxKind::Whitespace => {
                if token.prev_token().is_some() {
                    let nl_count = token.text().chars().filter(|c| c == &'\n').count();
                    let replacement_range =
                        token.text().split('\n').next_back().map(|s| s.len()).unwrap_or(0) as u32;

                    if nl_count >= 2 {
                        (String::new(), replacement_range)
                    } else if nl_count == 1 {
                        ("\n".to_string(), replacement_range)
                    } else {
                        ("\n\n".to_string(), replacement_range)
                    }
                } else {
                    (String::new(), token.text().len() as u32) // Just WS before the component: Replace!
                }
            }
            _ => ("\n\n".to_string(), 0),
        }
    }

    if let Some(component) = first_component_node {
        // have a component node!
        let first_token = component.first_token()?;
        let first_token_offset = first_token.text_range().start();
        if let Some(before_first_token) = first_token.prev_token() {
            let (pre_indent, replacement_range) =
                find_pre_indent_and_replacement(&before_first_token);

            Some(InsertInformation {
                insertion_position: i_slint_editor_preview::editing::VersionedPosition::new(
                    url,
                    first_token_offset - TextSize::new(replacement_range),
                ),
                replacement_range,
                pre_indent,
                indent: "    ".to_string(),
                post_indent: "\n\n".to_string(),
            })
        } else {
            // Component is the first thing in the file!
            Some(InsertInformation {
                insertion_position: i_slint_editor_preview::editing::VersionedPosition::new(
                    url,
                    first_token_offset,
                ),
                replacement_range: 0,
                pre_indent: String::new(),
                indent: "     ".to_string(),
                post_indent: "\n\n".to_string(),
            })
        }
    } else if let Some(last_token) = document.last_token().unwrap().prev_token() {
        // The last token is EoF, so insert at the end of a non-empty document

        let (pre_indent, replacement_range) = find_pre_indent_and_replacement(&last_token);
        Some(InsertInformation {
            insertion_position: i_slint_editor_preview::editing::VersionedPosition::new(
                url,
                document.text_range().end() - TextSize::new(replacement_range),
            ),
            replacement_range,
            pre_indent,
            indent: "    ".to_string(),
            post_indent: "\n".to_string(),
        })
    } else {
        // Entire document is empty
        Some(InsertInformation {
            insertion_position: i_slint_editor_preview::editing::VersionedPosition::new(
                url,
                document.text_range().end(),
            ),
            replacement_range: 0,
            pre_indent: String::new(),
            indent: String::new(),
            post_indent: "\n".to_string(),
        })
    }
}

pub fn add_new_component(
    document_cache: &i_slint_editor_preview::DocumentCache,
    component_name: &str,
    document: &syntax_nodes::Document,
) -> Option<(lsp_types::WorkspaceEdit, ElementLocation)> {
    let insert_position = insert_position_before_first_component(document_cache, document)?;
    let new_text = format!(
        "{}component {component_name} {{ }}{}",
        insert_position.pre_indent, insert_position.post_indent
    );

    let selection_offset = insert_position.insertion_position.offset()
        + TextSize::new(
            new_text
                .chars()
                .take_while(|c| c.is_whitespace())
                .map(|c| c.len_utf8() as u32)
                .sum::<u32>()
                + "component ".len() as u32,
        );

    let source_file = document.source_file.clone();
    let path = source_file.path().clone();

    let start_pos = util::text_size_to_lsp_position(
        &source_file,
        insert_position.insertion_position.offset(),
        document_cache.format,
    );
    let end_pos = util::text_size_to_lsp_position(
        &source_file,
        insert_position.insertion_position.offset()
            + TextSize::new(insert_position.replacement_range),
        document_cache.format,
    );
    let edit = lsp_types::TextEdit { range: lsp_types::Range::new(start_pos, end_pos), new_text };

    Some((
        i_slint_editor_preview::editing::create_workspace_edit_from_path(
            document_cache,
            source_file.path(),
            vec![edit],
        )?,
        ElementLocation { path, offset: selection_offset },
    ))
}

// find all elements covering the given `position`.
fn drop_target_element_nodes(
    component_instance: &ComponentInstance,
    position: LogicalPoint,
    filter: Box<dyn Fn(&i_slint_editor_preview::ElementRcNode) -> bool>,
) -> Vec<i_slint_editor_preview::ElementRcNode> {
    let mut result = Vec::with_capacity(3);

    for sc in &element_selection::collect_all_element_nodes_covering(position, component_instance) {
        let Some(en) = sc.selection.as_element_node() else {
            continue;
        };

        if en.with_element_node(i_slint_editor_preview::is_element_node_ignored) {
            continue;
        }

        if (filter)(&en) {
            continue;
        }

        result.push(en);
    }

    result
}

fn is_recursive_inclusion(
    root_node: &Option<&i_slint_editor_preview::ElementRcNode>,
    component_type: &str,
) -> bool {
    let declared_identifier = root_node
        .and_then(|rn| {
            rn.with_element_node(|node| {
                node.parent()
                    .and_then(syntax_nodes::Component::new)
                    .map(|c| c.DeclaredIdentifier().text().to_string())
            })
        })
        .unwrap_or_default();

    declared_identifier == component_type
}

fn find_element_to_drop_into(
    component_instance: &ComponentInstance,
    position: LogicalPoint,
    filter: Box<dyn Fn(&i_slint_editor_preview::ElementRcNode) -> bool>,
    component_type: &str,
) -> Option<i_slint_editor_preview::ElementRcNode> {
    let all_element_nodes = drop_target_element_nodes(component_instance, position, filter);
    if is_recursive_inclusion(&all_element_nodes.last(), component_type) {
        return None;
    }

    let mut tmp = None;
    for element_node in &all_element_nodes {
        let drop_at = accept_drop_at(element_node, component_instance, position);
        match drop_at {
            DropAccept::Yes => {
                return Some(element_node.clone());
            }
            DropAccept::Maybe => {
                tmp = tmp.or(Some(element_node.clone()));
            }
            DropAccept::No => continue,
        }
    }

    tmp
}

fn find_drop_location(
    component_instance: &ComponentInstance,
    position: LogicalPoint,
    component_type: &str,
) -> Option<DropInformation> {
    let root_node_path = element_selection::root_element(component_instance)?
        .borrow()
        .debug
        .first()
        .map(|info| info.node.source_file.path().clone());
    let filter = Box::new(move |e: &i_slint_editor_preview::ElementRcNode| {
        e.with_element_node(|n| Some(n.source_file.path()) != root_node_path.as_ref())
    });
    let mark = Box::new(move |_: &i_slint_editor_preview::ElementRcNode| false);
    find_filtered_location(component_instance, position, filter, mark, component_type)
}

fn find_filtered_location(
    component_instance: &ComponentInstance,
    position: LogicalPoint,
    filter: Box<dyn Fn(&i_slint_editor_preview::ElementRcNode) -> bool>,
    mark: Box<dyn Fn(&i_slint_editor_preview::ElementRcNode) -> bool>,
    component_type: &str,
) -> Option<DropInformation> {
    let drop_target_node =
        find_element_to_drop_into(component_instance, position, filter, component_type)?;

    let layout_kind = drop_target_node.layout_kind();
    if layout_kind != ui::LayoutKind::None {
        let geometry = drop_target_node.geometry_at(component_instance, position)?;
        let children_geometries: Vec<_> = drop_target_node
            .children()
            .iter()
            .filter(|c| !c.with_element_node(i_slint_editor_preview::is_element_node_ignored))
            .filter_map(|c| {
                c.geometry_in(component_instance, &geometry.rect).map(|g| ((mark)(c), g.rect))
            })
            .collect();

        let (drop_mark, child_index) = calculate_drop_information_for_layout(
            &geometry.rect,
            position,
            &layout_kind,
            &children_geometries,
        );

        let insert_info = {
            if child_index == usize::MAX {
                insert_position_at_end(&drop_target_node)
            } else {
                insert_position_before_child(&drop_target_node, child_index)
            }
        }?;

        Some(DropInformation {
            target_element_node: drop_target_node,
            insert_info,
            drop_mark,
            child_index,
        })
    } else {
        let insert_info = insert_position_at_end(&drop_target_node)?;
        Some(DropInformation {
            target_element_node: drop_target_node,
            insert_info,
            drop_mark: None,
            child_index: usize::MAX,
        })
    }
}

/// Find the Element to insert into. None means we can not insert at this point.
pub fn can_drop_at(
    document_cache: &i_slint_editor_preview::DocumentCache,
    position: LogicalPoint,
    component: &i_slint_editor_preview::component_catalog::ComponentInformation,
) -> bool {
    // let dm = &preview::component_instance()
    //     .and_then(|ci| find_drop_location(&ci, position, component_type));

    // preview::set_drop_mark(&dm.as_ref().and_then(|dm| dm.drop_mark.clone()));
    // dm.is_some()

    let Some(component_instance) = preview::component_instance() else {
        return false;
    };

    let dm = find_drop_location(&component_instance, position, &component.name);

    let can_drop =
        if let Some(dm) = &dm { check_can_drop(document_cache, component, dm) } else { false };

    if can_drop {
        preview::set_drop_mark(&dm.unwrap().drop_mark);
    } else {
        preview::set_drop_mark(&None);
    }

    can_drop
}

/// Do a compilation to figure out if the drop is allowed
fn check_can_drop(
    document_cache: &i_slint_editor_preview::DocumentCache,
    component: &i_slint_editor_preview::component_catalog::ComponentInformation,
    dm: &DropInformation,
) -> bool {
    // Cache compilation results:
    #[derive(Clone, Debug, Hash, Eq, PartialEq)]
    struct CacheEntry {
        component_type: String,
        target_element: by_address::ByAddress<object_tree::ElementRc>,
        target_node_index: usize,
        child_index: usize,
    }
    let cache_entry = CacheEntry {
        component_type: component.name.to_string(),
        target_element: by_address::ByAddress(dm.target_element_node.element.clone()),
        target_node_index: dm.target_element_node.debug_index,
        child_index: dm.child_index,
    };

    thread_local!(static CACHE: RefCell<clru::CLruCache<CacheEntry, bool>> = RefCell::new(clru::CLruCache::new(NonZeroUsize::new(10).unwrap())));
    CACHE.with_borrow_mut(|cache| {
        if let Some(does_compile) = cache.get(&cache_entry) {
            *does_compile
        } else {
            let does_compile = if let Some((edit, _)) =
                create_drop_element_workspace_edit(document_cache, component, dm)
            {
                workspace_edit_compiles(document_cache, &edit)
                    == preview::CompilationResult::ChangeCompiles
            } else {
                false
            };
            cache.put(cache_entry, does_compile);
            does_compile
        }
    })
}

fn check_can_drop_with_properties(
    document_cache: &i_slint_editor_preview::DocumentCache,
    component: &i_slint_editor_preview::component_catalog::ComponentInformation,
    drop_information: &DropInformation,
    extra_properties: &[i_slint_editor_preview::editing::PropertyChange],
) -> bool {
    if let Some((edit, _)) = create_drop_element_workspace_edit_with_properties(
        document_cache,
        component,
        drop_information,
        extra_properties,
    ) {
        workspace_edit_compiles(document_cache, &edit) == preview::CompilationResult::ChangeCompiles
    } else {
        false
    }
}

pub fn workspace_edit_compiles(
    document_cache: &i_slint_editor_preview::DocumentCache,
    workspace_edit: &lsp_types::WorkspaceEdit,
) -> preview::CompilationResult {
    let Ok(result) = text_edit::apply_workspace_edit(document_cache, workspace_edit) else {
        return preview::CompilationResult::ChangeFails;
    };
    edited_text_compiles(document_cache, result)
}

pub fn edited_text_compiles(
    document_cache: &i_slint_editor_preview::DocumentCache,
    mut result: Vec<text_edit::EditedText>,
) -> preview::CompilationResult {
    if result.is_empty() {
        return preview::CompilationResult::NoChange;
    }

    // TODO: Apply project-file changes during trial compilation once DocumentCache supports them;
    // they can affect the compilation outcome.
    result.retain(|edited| {
        !SourcePath::from_url(&edited.url)
            .as_native_path()
            .is_some_and(i_slint_compiler::project_file::is_project_file)
    });

    let mut diag = BuildDiagnostics::default();

    let mut document_cache = document_cache.snapshot().expect("This is not loading anything!");

    // Fill in changed sources:
    for (u, c) in result.drain(..).map(|mut r| {
        let contents = std::mem::take(&mut r.contents);
        (r.url.clone(), contents)
    }) {
        diag = BuildDiagnostics::default(); // reset errors that might be due to missing changes elsewhere

        let _ = i_slint_editor_preview::util::poll_once(
            document_cache.load_url(&u, None, c, &mut diag),
        );
    }

    if diag.has_errors() {
        preview::CompilationResult::ChangeFails
    } else {
        preview::CompilationResult::ChangeCompiles
    }
}

fn pretty_node_removal_range(node: &SyntaxNode) -> Option<TextRange> {
    let first_et = node.first_token()?;
    let before_et = first_et.prev_token()?;
    let start_pos = if before_et.kind() == SyntaxKind::Whitespace && before_et.text().contains('\n')
    {
        before_et.text_range().end()
            - TextSize::from(
                before_et.text().split('\n').next_back().map(|s| s.len()).unwrap_or_default()
                    as u32,
            )
    } else if before_et.kind() == SyntaxKind::Whitespace {
        before_et.text_range().start() // Cut away all WS!
    } else {
        first_et.text_range().start() // Nothing to cut away
    };

    let last_et = util::last_non_ws_token(node)?;
    let after_et = last_et.next_token()?;
    let end_pos = if after_et.kind() == SyntaxKind::Whitespace && after_et.text().contains('\n') {
        after_et.text_range().start()
            + TextSize::from(
                after_et.text().split('\n').next().map(|s| s.len() + 1).unwrap_or_default() as u32,
            )
    } else {
        last_et.text_range().end() // Use existing WS or not WS as appropriate
    };

    Some(TextRange::new(start_pos, end_pos))
}

fn drop_ignored_elements_from_node(
    node: &i_slint_editor_preview::ElementRcNode,
    source_file: &SourceFile,
    format: i_slint_editor_preview::ByteFormat,
) -> Vec<lsp_types::TextEdit> {
    node.with_element_node(|node| {
        node.children()
            .filter_map(|c| {
                let e = i_slint_editor_preview::extract_element(c.clone())?;
                if i_slint_editor_preview::is_element_node_ignored(&e) {
                    pretty_node_removal_range(&e)
                        .map(|range| util::text_range_to_lsp_range(source_file, range, format))
                        .map(|range| lsp_types::TextEdit::new(range, String::new()))
                } else {
                    None
                }
            })
            .collect()
    })
}

/// Find a location in a file that would be a good place to insert the new component at
///
/// Return a WorkspaceEdit to send to the editor,
/// and the location of the element for the live preview to select.
pub fn drop_at(
    document_cache: &i_slint_editor_preview::DocumentCache,
    position: LogicalPoint,
    component: &i_slint_editor_preview::component_catalog::ComponentInformation,
) -> Option<(lsp_types::WorkspaceEdit, ElementLocation)> {
    let component_instance = preview::component_instance()?;

    let drop_info = find_drop_location(&component_instance, position, &component.name)?;

    if !check_can_drop(document_cache, component, &drop_info) {
        return None;
    }

    create_drop_element_workspace_edit(document_cache, component, &drop_info)
}

pub fn image_drop_geometry(
    document_cache: &i_slint_editor_preview::DocumentCache,
    position: LogicalPoint,
    component: &i_slint_editor_preview::component_catalog::ComponentInformation,
    image_size: LogicalSize,
) -> Option<LogicalRect> {
    let component_instance = preview::component_instance()?;
    let drop_info = root_drop_location(&component_instance)?;
    if !check_can_drop(document_cache, component, &drop_info) {
        return None;
    }
    let root = drop_info.target_element_node.geometry_at(&component_instance, position)?.rect;
    Some(image_rect_in_parent(position, image_size, root))
}

pub fn drop_image_into_root(
    document_cache: &i_slint_editor_preview::DocumentCache,
    position: LogicalPoint,
    component: &i_slint_editor_preview::component_catalog::ComponentInformation,
    geometry: LogicalRect,
) -> Option<(lsp_types::WorkspaceEdit, ElementLocation)> {
    let component_instance = preview::component_instance()?;
    let drop_info = root_drop_location(&component_instance)?;
    drop_with_geometry(
        document_cache,
        &component_instance,
        position,
        component,
        geometry,
        &drop_info,
    )
}

fn root_drop_location(component_instance: &ComponentInstance) -> Option<DropInformation> {
    let target_element_node = i_slint_editor_preview::ElementRcNode::new(
        element_selection::root_element(component_instance)?,
        0,
    )?;
    Some(DropInformation {
        insert_info: insert_position_at_end(&target_element_node)?,
        target_element_node,
        drop_mark: None,
        child_index: usize::MAX,
    })
}

fn image_rect_in_parent(
    position: LogicalPoint,
    image_size: LogicalSize,
    parent: LogicalRect,
) -> LogicalRect {
    let scale =
        (parent.width() / image_size.width).min(parent.height() / image_size.height).min(1.0);
    let size = (image_size * scale).round();
    LogicalRect::new((position - size.to_vector() / 2.0).round(), size)
}

pub fn drop_at_with_geometry(
    document_cache: &i_slint_editor_preview::DocumentCache,
    position: LogicalPoint,
    component: &i_slint_editor_preview::component_catalog::ComponentInformation,
    geometry: LogicalRect,
) -> Option<(lsp_types::WorkspaceEdit, ElementLocation)> {
    let component_instance = preview::component_instance()?;
    let drop_info = find_drop_location(&component_instance, position, &component.name)?;
    drop_with_geometry(
        document_cache,
        &component_instance,
        position,
        component,
        geometry,
        &drop_info,
    )
}

fn drop_with_geometry(
    document_cache: &i_slint_editor_preview::DocumentCache,
    component_instance: &ComponentInstance,
    position: LogicalPoint,
    component: &i_slint_editor_preview::component_catalog::ComponentInformation,
    geometry: LogicalRect,
    drop_info: &DropInformation,
) -> Option<(lsp_types::WorkspaceEdit, ElementLocation)> {
    let mut extra_properties =
        geometry_properties_for_drop(component_instance, position, drop_info, geometry)?;
    if !component.is_builtin || matches!(component.name.as_str(), "Text" | "StyledText") {
        extra_properties.retain(|property| !matches!(property.name.as_str(), "width" | "height"));
    }
    extend_with_new_properties(
        &mut extra_properties,
        &component.default_properties,
        visual_properties_for_drop(component),
    );

    if !check_can_drop_with_properties(document_cache, component, drop_info, &extra_properties) {
        return None;
    }

    create_drop_element_workspace_edit_with_properties(
        document_cache,
        component,
        drop_info,
        &extra_properties,
    )
}

fn geometry_properties_for_drop(
    component_instance: &ComponentInstance,
    position: LogicalPoint,
    drop_info: &DropInformation,
    geometry: LogicalRect,
) -> Option<Vec<i_slint_editor_preview::editing::PropertyChange>> {
    if drop_info.target_element_node.children_layout_kind() != ui::LayoutKind::None {
        return Some(Vec::new());
    }

    if !geometry.origin.x.is_finite()
        || !geometry.origin.y.is_finite()
        || !geometry.size.width.is_finite()
        || !geometry.size.height.is_finite()
    {
        return None;
    }

    let target_origin =
        drop_info.target_element_node.geometry_at(component_instance, position)?.rect.origin;

    Some(vec![
        i_slint_editor_preview::editing::PropertyChange::new(
            "x",
            format!("{}px", (geometry.origin.x - target_origin.x).round()),
        ),
        i_slint_editor_preview::editing::PropertyChange::new(
            "y",
            format!("{}px", (geometry.origin.y - target_origin.y).round()),
        ),
        i_slint_editor_preview::editing::PropertyChange::new(
            "width",
            format!("{}px", geometry.size.width.round()),
        ),
        i_slint_editor_preview::editing::PropertyChange::new(
            "height",
            format!("{}px", geometry.size.height.round()),
        ),
    ])
}

pub(super) fn visual_properties_for_drop(
    component: &i_slint_editor_preview::component_catalog::ComponentInformation,
) -> Vec<i_slint_editor_preview::editing::PropertyChange> {
    if !component.is_builtin && !component.is_std_widget {
        return Vec::new();
    }
    match component.name.as_str() {
        "Rectangle" => vec![
            i_slint_editor_preview::editing::PropertyChange::new(
                "background",
                "#ffffff".to_string(),
            ),
            i_slint_editor_preview::editing::PropertyChange::new(
                "border-radius",
                "12px".to_string(),
            ),
            i_slint_editor_preview::editing::PropertyChange::new(
                "border-color",
                "#d0d7de".to_string(),
            ),
            i_slint_editor_preview::editing::PropertyChange::new("border-width", "1px".to_string()),
        ],
        "Text" => vec![i_slint_editor_preview::editing::PropertyChange::new(
            "text",
            "\"Text\"".to_string(),
        )],
        "Image" => vec![i_slint_editor_preview::editing::PropertyChange::new(
            "image-fit",
            "contain".to_string(),
        )],
        _ => Vec::new(),
    }
}

pub(super) fn extend_with_new_properties(
    properties: &mut Vec<i_slint_editor_preview::editing::PropertyChange>,
    default_properties: &[i_slint_editor_preview::editing::PropertyChange],
    new_properties: Vec<i_slint_editor_preview::editing::PropertyChange>,
) {
    for property in new_properties {
        if default_properties.iter().any(|existing| existing.name == property.name)
            || properties.iter().any(|existing| existing.name == property.name)
        {
            continue;
        }
        properties.push(property);
    }
}

fn property_ranges(
    element: &i_slint_editor_preview::ElementRcNode,
    remove_properties: &[&str],
) -> Vec<TextRange> {
    element.with_element_node(|node| {
        let mut result = Vec::new();

        for b in node.Binding() {
            let name = b.first_token().map(|t| t.text().to_string()).unwrap_or_default();
            if remove_properties.contains(&name.as_str()) {
                let Some(r) = pretty_node_removal_range(&b) else {
                    continue;
                };
                result.push(r);
            }
        }

        result
    })
}

fn extract_text_of_element(
    element: &i_slint_editor_preview::ElementRcNode,
    remove_properties: &[&str],
) -> Vec<String> {
    let (start_offset, mut text) = element.with_decorated_node(|node| {
        (usize::from(node.text_range().start()), node.text().to_string())
    });

    let mut to_delete_ranges = property_ranges(element, remove_properties);
    to_delete_ranges.sort_by(|a, b| u32::from(a.start()).cmp(&u32::from(b.start())));
    let mut offset = start_offset;
    for dr in to_delete_ranges {
        let start = usize::from(dr.start()) - offset;
        let end = usize::from(dr.end()) - offset;

        offset += end - start;

        text.drain(start..end);
    }

    // Trim leading WS to get "raw" lines
    let lines = text.split('\n').collect::<Vec<_>>();
    let indent = util::find_element_indent(element).unwrap_or_else(|| {
        lines
            .last()
            .expect("There is always one line")
            .chars()
            .take_while(|c| c.is_whitespace())
            .collect()
    });

    lines
        .iter()
        .map(|l| if l.starts_with(&indent) { l[indent.len()..].to_string() } else { l.to_string() })
        .collect::<Vec<_>>()
}

fn node_removal_text_edit(
    document_cache: &i_slint_editor_preview::DocumentCache,
    node: &SyntaxNode,
    replace_with: String,
) -> Option<i_slint_editor_preview::editing::SingleTextEdit> {
    let range = util::text_range_to_lsp_range(
        &node.source_file.clone(),
        pretty_node_removal_range(node)?,
        document_cache.format,
    );
    i_slint_editor_preview::editing::SingleTextEdit::from_path(
        document_cache,
        node.source_file.path(),
        lsp_types::TextEdit::new(range, replace_with),
    )
}

pub fn create_drop_element_workspace_edit(
    document_cache: &i_slint_editor_preview::DocumentCache,
    component: &i_slint_editor_preview::component_catalog::ComponentInformation,
    drop_info: &DropInformation,
) -> Option<(lsp_types::WorkspaceEdit, ElementLocation)> {
    create_drop_element_workspace_edit_with_properties(document_cache, component, drop_info, &[])
}

pub fn create_drop_element_workspace_edit_with_properties(
    document_cache: &i_slint_editor_preview::DocumentCache,
    component: &i_slint_editor_preview::component_catalog::ComponentInformation,
    drop_info: &DropInformation,
    extra_properties: &[i_slint_editor_preview::editing::PropertyChange],
) -> Option<(lsp_types::WorkspaceEdit, ElementLocation)> {
    let placeholder = if component.is_layout { placeholder() } else { String::new() };

    let is_list_view = drop_info.target_element_node.with_element_node(|node| {
        node.QualifiedName().is_some_and(|qn| qn.text().to_string().trim() == "ListView")
    });
    let for_loop = if is_list_view { "for _ in 3: " } else { "" };

    let mut extra_properties = extra_properties.to_vec();
    if drop_info.target_element_node.children_layout_kind() == ui::LayoutKind::None {
        extend_with_new_properties(
            &mut extra_properties,
            &component.default_properties,
            component.default_size.clone(),
        );
    }

    // `Tab` and `RadioButton` only work inside their parent and aren't in the component catalog,
    // so start the container with one child the user can then edit or duplicate.
    let first_child = match component.name.as_str() {
        "TabWidget" if component.is_std_widget => Some("Tab { title: \"Tab 1\"; }"),
        "RadioGroup" if component.is_std_widget => Some("RadioButton { text: \"Option 1\"; }"),
        _ => None,
    };

    let new_text = if component.default_properties.is_empty()
        && extra_properties.is_empty()
        && first_child.is_none()
    {
        format!(
            "{}{for_loop}{} {{{placeholder} }}\n{}",
            drop_info.insert_info.pre_indent, component.name, drop_info.insert_info.post_indent
        )
    } else {
        let mut to_insert = format!(
            "{}{for_loop}{} {{{placeholder}\n",
            drop_info.insert_info.pre_indent, component.name
        );
        for p in &component.default_properties {
            to_insert += &format!("{}    {}: {};\n", drop_info.insert_info.indent, p.name, p.value);
        }
        for p in &extra_properties {
            to_insert += &format!("{}    {}: {};\n", drop_info.insert_info.indent, p.name, p.value);
        }
        if let Some(child) = first_child {
            to_insert += &format!("{}    {child}\n", drop_info.insert_info.indent);
        }
        to_insert +=
            &format!("{}}}\n{}", drop_info.insert_info.indent, drop_info.insert_info.post_indent);
        to_insert
    };

    let mut selection_offset = drop_info.insert_info.insertion_position.offset()
        + TextSize::new(
            new_text.chars().take_while(|c| c.is_whitespace()).map(|c| c.len_utf8()).sum::<usize>()
                as u32,
        );

    let path = drop_info.target_element_node.location().path;

    let doc = document_cache.get_document_by_path(&path)?;
    let source_file = doc.node.as_ref().unwrap().source_file.clone();

    let mut edits = Vec::with_capacity(3);
    let import_file = component.import_file_name(&path.to_url());
    if let Some(edit) =
        import_edit::create_import_edit(doc, &component.name, &import_file, document_cache.format)
    {
        if let Some(sf) = doc.node.as_ref().map(|n| &n.source_file) {
            selection_offset =
                text_edit::TextOffsetAdjustment::new(&edit, sf, document_cache.format)
                    .adjust(selection_offset);
        }
        edits.push(edit);
    }

    edits.extend(
        drop_ignored_elements_from_node(
            &drop_info.target_element_node,
            &source_file,
            document_cache.format,
        )
        .drain(..)
        .inspect(|te| {
            selection_offset =
                text_edit::TextOffsetAdjustment::new(te, &source_file, document_cache.format)
                    .adjust(selection_offset);
        }),
    );

    let start_pos = util::text_size_to_lsp_position(
        &source_file,
        drop_info.insert_info.insertion_position.offset(),
        document_cache.format,
    );
    let end_pos = util::text_size_to_lsp_position(
        &source_file,
        drop_info.insert_info.insertion_position.offset()
            + TextSize::new(drop_info.insert_info.replacement_range),
        document_cache.format,
    );
    edits.push(lsp_types::TextEdit { range: lsp_types::Range::new(start_pos, end_pos), new_text });

    Some((
        i_slint_editor_preview::editing::create_workspace_edit_from_path(
            document_cache,
            source_file.path(),
            edits,
        )?,
        ElementLocation { path, offset: selection_offset },
    ))
}

pub fn create_swap_element_workspace_edit(
    drop_info: &DropInformation,
    element: &i_slint_editor_preview::ElementRcNode,
    placeholder_text: String,
    format: i_slint_editor_preview::ByteFormat,
) -> Option<(lsp_types::WorkspaceEdit, ElementLocation)> {
    let component_type = element.component_type();
    let new_text = {
        let element_text_lines = extract_text_of_element(element, &["x", "y"]);

        if element_text_lines.is_empty() {
            String::new()
        } else {
            let mut tmp = format!(
                "{}{}\n",
                drop_info.insert_info.pre_indent,
                element_text_lines.first().expect("Not empty")
            );

            for l in element_text_lines.iter().take(element_text_lines.len() - 1).skip(1) {
                tmp.push_str(&format!("{}{l}\n", drop_info.insert_info.indent));
            }

            if element_text_lines.len() >= 2 {
                tmp.push_str(&format!(
                    "{}{}\n{}",
                    drop_info.insert_info.indent,
                    element_text_lines.last().expect("Length was checked"),
                    drop_info.insert_info.post_indent
                ));
            }

            tmp
        }
    };

    let path = drop_info.target_element_node.location().path;

    let document_cache = preview::document_cache()?;
    let doc = document_cache.get_document_by_path(&path)?;
    let source_file = doc.node.as_ref().unwrap().source_file.clone();

    let mut selection_offset = drop_info.insert_info.insertion_position.offset()
        + TextSize::new(
            new_text.chars().take_while(|c| c.is_whitespace()).map(|c| c.len_utf8()).sum::<usize>()
                as u32,
        );

    let mut edits = Vec::with_capacity(3);

    let remove_me = element.with_decorated_node(|node| {
        node_removal_text_edit(&document_cache, &node, placeholder_text)
    })?;
    if source_file.path().to_url().as_ref() == Some(&remove_me.url) {
        selection_offset =
            text_edit::TextOffsetAdjustment::new(&remove_me.edit, &source_file, format)
                .adjust(selection_offset);
    }
    edits.push(remove_me);

    if let Some(component_info) = preview::get_component_info(&component_type) {
        let import_file = component_info.import_file_name(&path.to_url());
        if let Some(edit) =
            import_edit::create_import_edit(doc, &component_type, &import_file, format)
        {
            if let Some(sf) = doc.node.as_ref().map(|n| &n.source_file) {
                selection_offset = text_edit::TextOffsetAdjustment::new(&edit, sf, format)
                    .adjust(selection_offset);
            }
            edits.push(i_slint_editor_preview::editing::SingleTextEdit::from_path(
                &document_cache,
                source_file.path(),
                edit,
            )?);
        }
    }

    edits.extend(
        drop_ignored_elements_from_node(&drop_info.target_element_node, &source_file, format)
            .drain(..)
            .filter_map(|te| {
                // Abuse map somewhat...
                selection_offset = text_edit::TextOffsetAdjustment::new(&te, &source_file, format)
                    .adjust(selection_offset);
                i_slint_editor_preview::editing::SingleTextEdit::from_path(
                    &document_cache,
                    source_file.path(),
                    te,
                )
            }),
    );

    let start_pos = util::text_size_to_lsp_position(
        &source_file,
        drop_info.insert_info.insertion_position.offset(),
        format,
    );
    let end_pos = util::text_size_to_lsp_position(
        &source_file,
        drop_info.insert_info.insertion_position.offset()
            + TextSize::new(drop_info.insert_info.replacement_range),
        format,
    );
    edits.push(i_slint_editor_preview::editing::SingleTextEdit::from_path(
        &document_cache,
        source_file.path(),
        lsp_types::TextEdit { range: lsp_types::Range::new(start_pos, end_pos), new_text },
    )?);

    Some((
        i_slint_editor_preview::editing::create_workspace_edit_from_single_text_edits(edits),
        ElementLocation { path, offset: selection_offset },
    ))
}

/// Returns the source of `element`, including its id and `if` or `for` prefix, without the indentation of its first line.
pub fn element_clipboard_text(element: &i_slint_editor_preview::ElementRcNode) -> String {
    extract_text_of_element(element, &[]).join("\n")
}

const PASTE_WRAPPER_PREFIX: &str = "component PasteWrapper {\n";
const PASTE_WRAPPER_SUFFIX: &str = "\n}\n";

/// Parses `text` as exactly one element, and returns it with its id and `if` or `for` prefix.
///
/// Offsets in the result include the length of `PASTE_WRAPPER_PREFIX`.
fn parse_pasted_element(text: &str) -> Option<SyntaxNode> {
    let mut diag = BuildDiagnostics::default();
    let document = i_slint_compiler::parser::parse(
        format!("{PASTE_WRAPPER_PREFIX}{}{PASTE_WRAPPER_SUFFIX}", text.trim()),
        None,
        None,
        &mut diag,
    );
    if diag.has_errors() {
        return None;
    }
    let wrapper = document.child_node(SyntaxKind::Component)?.child_node(SyntaxKind::Element)?;
    let mut children = wrapper.children();
    let pasted = children.next().filter(is_element_child_node)?;
    children.next().is_none().then_some(pasted)
}

/// Returns `text` with the `x` and `y` bindings of its element replaced by `position`, or removed when `position` is `None`.
fn with_element_position(text: &str, position: Option<LogicalPoint>) -> Option<String> {
    let pasted = parse_pasted_element(text)?;
    let element = i_slint_editor_preview::extract_element(pasted.clone())?;
    let mut source = pasted.source_file.source()?.to_string();

    let mut removals = element
        .Binding()
        .filter(|b| b.first_token().is_some_and(|t| matches!(t.text(), "x" | "y")))
        .filter_map(|b| pretty_node_removal_range(&b))
        .collect::<Vec<_>>();
    removals.sort_by_key(|r| std::cmp::Reverse(r.start()));
    for range in removals {
        source.replace_range(usize::from(range.start())..usize::from(range.end()), "");
    }

    if let Some(position) = position {
        let brace_end = usize::from(element.child_token(SyntaxKind::LBrace)?.text_range().end());
        let separator = if element.text().to_string().contains('\n') { "\n    " } else { " " };
        source.insert_str(
            brace_end,
            &format!(
                "{separator}x: {}px;{separator}y: {}px;",
                position.x.round(),
                position.y.round()
            ),
        );
    }

    Some(source[PASTE_WRAPPER_PREFIX.len()..source.len() - PASTE_WRAPPER_SUFFIX.len()].to_string())
}

fn is_element_child_node(node: &SyntaxNode) -> bool {
    matches!(
        node.kind(),
        SyntaxKind::SubElement | SyntaxKind::RepeatedElement | SyntaxKind::ConditionalElement
    )
}

fn sub_element_id(node: &SyntaxNode) -> Option<SyntaxToken> {
    (node.kind() == SyntaxKind::SubElement && node.child_token(SyntaxKind::ColonEqual).is_some())
        .then(|| node.child_token(SyntaxKind::Identifier))
        .flatten()
}

/// Returns whether `token` names an element id, either where it's declared or where an expression starts with it.
fn is_id_reference(token: &SyntaxToken) -> bool {
    let parent = token.parent();
    match parent.kind() {
        SyntaxKind::SubElement => true,
        SyntaxKind::QualifiedName => {
            parent.first_token().is_some_and(|first| first.text_range() == token.text_range())
                && parent.parent().is_none_or(|p| p.kind() != SyntaxKind::Element)
        }
        _ => false,
    }
}

fn tokens_of(node: &SyntaxNode) -> impl Iterator<Item = SyntaxToken> {
    let end = node.text_range().end();
    std::iter::successors(node.first_token(), |t| t.next_token())
        .take_while(move |t| t.text_range().end() <= end)
}

/// Element source parsed from the clipboard, with ids renamed to avoid clashes.
struct PastedElement {
    lines: Vec<String>,
    /// Offset of the element itself, after its id and `if` or `for` prefix.
    element_offset: usize,
    type_names: Vec<String>,
}

impl PastedElement {
    fn parse(text: &str, existing_ids: &std::collections::HashSet<String>) -> Option<Self> {
        let pasted = parse_pasted_element(text)?;
        let element: SyntaxNode = i_slint_editor_preview::extract_element(pasted.clone())?.into();

        let mut taken_ids = existing_ids.clone();
        let pasted_ids = pasted
            .descendants()
            .filter_map(|n| sub_element_id(&n))
            .map(|t| i_slint_compiler::parser::normalize_identifier(t.text()).to_string())
            .collect::<Vec<_>>();
        taken_ids.extend(pasted_ids.iter().cloned());
        let mut renamed = std::collections::HashMap::new();
        for id in pasted_ids {
            if !existing_ids.contains(&id) || renamed.contains_key(&id) {
                continue;
            }
            let fresh = (2..)
                .map(|n| format!("{id}-{n}"))
                .find(|candidate| !taken_ids.contains(candidate))
                .expect("There is always a free id");
            taken_ids.insert(fresh.clone());
            renamed.insert(id, fresh);
        }

        let mut source = String::new();
        let mut element_offset = 0;
        for token in tokens_of(&pasted) {
            if token.text_range().start() == element.text_range().start() {
                element_offset = source.len();
            }
            let new_name = (token.kind() == SyntaxKind::Identifier && is_id_reference(&token))
                .then(|| {
                    renamed
                        .get(i_slint_compiler::parser::normalize_identifier(token.text()).as_str())
                })
                .flatten();
            source.push_str(new_name.map_or(token.text(), |n| n.as_str()));
        }

        let mut type_names = Vec::new();
        for node in pasted.descendants().filter(|n| n.kind() == SyntaxKind::Element) {
            if let Some(name) = node.child_node(SyntaxKind::QualifiedName) {
                let name = name.text().to_string().trim().to_string();
                if !type_names.contains(&name) {
                    type_names.push(name);
                }
            }
        }

        let lines = source.split('\n').map(str::to_string).collect();
        Some(Self { lines, element_offset, type_names })
    }

    /// Returns the text to insert, and the offset of the element within it.
    fn indented(&self, prefix: &str, indent: &str, suffix: &str) -> (String, usize) {
        let mut text = prefix.to_string();
        let mut element_offset = None;
        let mut consumed = 0;
        for (index, line) in self.lines.iter().enumerate() {
            if index > 0 {
                text.push('\n');
                text.push_str(indent);
            }
            if element_offset.is_none() && self.element_offset <= consumed + line.len() {
                element_offset = Some(text.len() + self.element_offset - consumed);
            }
            text.push_str(line);
            consumed += line.len() + 1;
        }
        text.push_str(suffix);
        (text, element_offset.unwrap_or_default())
    }
}

fn ids_in_component(node: &SyntaxNode) -> std::collections::HashSet<String> {
    let component = std::iter::successors(Some(node.clone()), |n| n.parent())
        .find(|n| n.kind() == SyntaxKind::Component);
    component
        .iter()
        .flat_map(|c| c.descendants())
        .filter_map(|n| sub_element_id(&n))
        .map(|t| i_slint_compiler::parser::normalize_identifier(t.text()).to_string())
        .collect()
}

type ComponentInfoLookup<'a> =
    &'a dyn Fn(&str) -> Option<i_slint_editor_preview::component_catalog::ComponentInformation>;

/// Creates the edit that pastes the element source `text` next to `selected`.
///
/// The element goes right after `selected`, or into it when `selected` is the root of its component.
/// Ids that clash with ids of the target component get a numeric suffix.
pub fn create_paste_element_workspace_edit(
    document_cache: &i_slint_editor_preview::DocumentCache,
    selected: &i_slint_editor_preview::ElementRcNode,
    text: &str,
    component_info: ComponentInfoLookup,
) -> Option<(lsp_types::WorkspaceEdit, ElementLocation)> {
    let pasted = PastedElement::parse(text, &selected.with_element_node(|n| ids_in_component(n)))?;

    if !selected.parent().is_some_and(|parent| parent.is_same_component_as(selected)) {
        return create_paste_into_workspace_edit(
            document_cache,
            selected,
            &insert_position_at_end(selected)?,
            &pasted,
            component_info,
        );
    }

    let indent = util::find_element_indent(selected).unwrap_or_default();
    let end = selected.with_decorated_node(|n| n.text_range().end());
    let (new_text, element_offset) = pasted.indented(&format!("\n{indent}"), &indent, "");
    create_paste_text_workspace_edit(
        document_cache,
        selected,
        Vec::new(),
        (end, 0, new_text, element_offset),
        &pasted,
        component_info,
    )
}

/// Creates the edit that pastes the element source `text` where a drop at `position` would go.
///
/// Outside of layouts, the element's top-left corner goes to `position`.
/// Ids that clash with ids of the target component get a numeric suffix.
pub fn create_paste_element_at_workspace_edit(
    document_cache: &i_slint_editor_preview::DocumentCache,
    position: LogicalPoint,
    text: &str,
    component_info: ComponentInfoLookup,
) -> Option<(lsp_types::WorkspaceEdit, ElementLocation)> {
    let component_instance = preview::component_instance()?;
    let type_name = PastedElement::parse(text, &Default::default())?.type_names.first()?.clone();
    let drop_info = find_drop_location(&component_instance, position, &type_name)?;
    let target = &drop_info.target_element_node;

    let element_position = if target.children_layout_kind() == ui::LayoutKind::None {
        let origin = target.geometry_at(&component_instance, position)?.rect.origin;
        Some(LogicalPoint::new(position.x - origin.x, position.y - origin.y))
    } else {
        None
    };
    let text = with_element_position(text, element_position)?;
    let pasted = PastedElement::parse(&text, &target.with_element_node(|n| ids_in_component(n)))?;

    create_paste_into_workspace_edit(
        document_cache,
        target,
        &drop_info.insert_info,
        &pasted,
        component_info,
    )
}

fn create_paste_into_workspace_edit(
    document_cache: &i_slint_editor_preview::DocumentCache,
    target: &i_slint_editor_preview::ElementRcNode,
    info: &InsertInformation,
    pasted: &PastedElement,
    component_info: ComponentInfoLookup,
) -> Option<(lsp_types::WorkspaceEdit, ElementLocation)> {
    let source_file = target.with_element_node(|n| n.source_file.clone());
    let placeholder_edits =
        drop_ignored_elements_from_node(target, &source_file, document_cache.format);
    let (new_text, element_offset) =
        pasted.indented(&info.pre_indent, &info.indent, &format!("\n{}", info.post_indent));
    create_paste_text_workspace_edit(
        document_cache,
        target,
        placeholder_edits,
        (info.insertion_position.offset(), info.replacement_range, new_text, element_offset),
        pasted,
        component_info,
    )
}

/// `insertion` holds the insert offset, the length of the replaced text, the new text, and the offset of the element within it.
fn create_paste_text_workspace_edit(
    document_cache: &i_slint_editor_preview::DocumentCache,
    target: &i_slint_editor_preview::ElementRcNode,
    mut edits: Vec<lsp_types::TextEdit>,
    insertion: (TextSize, u32, String, usize),
    pasted: &PastedElement,
    component_info: ComponentInfoLookup,
) -> Option<(lsp_types::WorkspaceEdit, ElementLocation)> {
    let (insert_offset, replacement_range, new_text, element_offset) = insertion;
    let path = target.location().path;
    let doc = document_cache.get_document_by_path(&path)?;
    let source_file = doc.node.as_ref()?.source_file.clone();
    let format = document_cache.format;

    let mut selection_offset = insert_offset + TextSize::new(element_offset as u32);
    for te in &edits {
        selection_offset =
            text_edit::TextOffsetAdjustment::new(te, &source_file, format).adjust(selection_offset);
    }

    let url = path.to_url();
    for type_name in &pasted.type_names {
        let Some(info) = component_info(type_name) else { continue };
        let import_file = info.import_file_name(&url);
        if let Some(edit) = import_edit::create_import_edit(doc, type_name, &import_file, format) {
            selection_offset = text_edit::TextOffsetAdjustment::new(&edit, &source_file, format)
                .adjust(selection_offset);
            edits.push(edit);
        }
    }

    let start = util::text_size_to_lsp_position(&source_file, insert_offset, format);
    let end = util::text_size_to_lsp_position(
        &source_file,
        insert_offset + TextSize::new(replacement_range),
        format,
    );
    edits.push(lsp_types::TextEdit { range: lsp_types::Range::new(start, end), new_text });

    Some((
        i_slint_editor_preview::editing::create_workspace_edit_from_path(
            document_cache,
            source_file.path(),
            edits,
        )?,
        ElementLocation { path, offset: selection_offset },
    ))
}

/// Replaces `element` with a new `layout` element that contains it.
/// The `x` and `y` bindings of `element` move to the layout, so that it stays in place.
pub fn create_wrap_in_layout_workspace_edit(
    document_cache: &i_slint_editor_preview::DocumentCache,
    element: &i_slint_editor_preview::ElementRcNode,
    layout: &str,
    import_file: &Option<String>,
) -> Option<(lsp_types::WorkspaceEdit, ElementLocation)> {
    element.parent()?;

    let path = element.location().path;
    let doc = document_cache.get_document_by_path(&path)?;
    let source_file = doc.node.as_ref()?.source_file.clone();
    let format = document_cache.format;

    let position_bindings = element.with_element_node(|node| {
        node.Binding()
            .filter(|b| b.first_token().is_some_and(|t| matches!(t.text(), "x" | "y")))
            .map(|b| b.text().to_string().trim().to_string())
            .collect::<Vec<_>>()
    });
    let element_lines = extract_text_of_element(element, &["x", "y"]);
    let indent = util::find_element_indent(element).unwrap_or_default();
    let child_indent = format!("{indent}    ");

    let mut new_text = format!("{layout} {{\n");
    for line in position_bindings.iter().chain(element_lines.iter()) {
        if !line.trim().is_empty() {
            new_text.push_str(&child_indent);
            new_text.push_str(line);
        }
        new_text.push('\n');
    }
    new_text.push_str(&indent);
    new_text.push('}');

    let range = element.with_decorated_node(|node| node.text_range());
    let mut selection_offset = range.start();

    let mut edits = Vec::with_capacity(2);
    if let Some(edit) = import_edit::create_import_edit(doc, layout, import_file, format) {
        selection_offset = text_edit::TextOffsetAdjustment::new(&edit, &source_file, format)
            .adjust(selection_offset);
        edits.push(i_slint_editor_preview::editing::SingleTextEdit::from_path(
            document_cache,
            source_file.path(),
            edit,
        )?);
    }
    edits.push(i_slint_editor_preview::editing::SingleTextEdit::from_path(
        document_cache,
        source_file.path(),
        lsp_types::TextEdit {
            range: util::text_range_to_lsp_range(&source_file, range, format),
            new_text,
        },
    )?);

    Some((
        i_slint_editor_preview::editing::create_workspace_edit_from_single_text_edits(edits),
        ElementLocation { path, offset: selection_offset },
    ))
}

#[cfg(test)]
mod tests {
    use i_slint_compiler::parser::{TextRange, TextSize};
    use i_slint_compiler::source_path::SourcePath;

    use std::collections::HashMap;

    use i_slint_core::lengths::{LogicalPoint, LogicalRect, LogicalSize};
    use i_slint_editor_preview::{editing::text_edit, test, util};

    #[test]
    fn dropped_image_is_centered_on_the_pointer_at_its_natural_size() {
        assert_eq!(
            super::image_rect_in_parent(
                LogicalPoint::new(100.0, 80.0),
                LogicalSize::new(40.0, 20.0),
                LogicalRect::new(LogicalPoint::new(0.0, 0.0), LogicalSize::new(400.0, 300.0)),
            ),
            LogicalRect::new(LogicalPoint::new(80.0, 70.0), LogicalSize::new(40.0, 20.0)),
        );
    }

    #[test]
    fn dropped_image_larger_than_its_parent_shrinks_to_fit_keeping_its_aspect_ratio() {
        assert_eq!(
            super::image_rect_in_parent(
                LogicalPoint::new(200.0, 150.0),
                LogicalSize::new(1600.0, 800.0),
                LogicalRect::new(LogicalPoint::new(0.0, 0.0), LogicalSize::new(400.0, 300.0)),
            ),
            LogicalRect::new(LogicalPoint::new(0.0, 50.0), LogicalSize::new(400.0, 200.0)),
        );
    }

    pub const DEMO_CODE: &str = r#"import { Button } from "std-widgets.slint";

component SomeComponent { // 69
    @children
}

component Main { // 109
    width: 200px;
    height: 200px;

    HorizontalLayout { // 160
        Rectangle { // 194
            SomeComponent { // 225
                property <length> button-width: 80px;
                Button { // 318
                    width: parent.button-width;
                    text: "Press me";
                }
            }
        }
        Rectangle { // 470
            background: Colors.blue;
        }
    }
}

export component Entry inherits Main { /* @lsp:ignore-node */ } // 582
"#;

    fn workspace_edit_setup(
        edits: Vec<(usize, usize, &str)>,
    ) -> (i_slint_editor_preview::DocumentCache, lsp_types::WorkspaceEdit) {
        let document_cache = test::compile_test_with_sources(
            "fluent",
            HashMap::from([(test::main_test_file_name().to_url().unwrap(), DEMO_CODE.to_string())]),
            false,
        );
        let doc = document_cache.get_document_by_path(&test::main_test_file_name()).unwrap();
        let source_file = &doc.node.as_ref().unwrap().source_file;

        let edits = edits
            .iter()
            .filter_map(|(so, eo, t)| {
                let range = util::text_range_to_lsp_range(
                    source_file,
                    TextRange::new(TextSize::new(*so as u32), TextSize::new(*eo as u32)),
                    document_cache.format,
                );
                i_slint_editor_preview::editing::SingleTextEdit::from_path(
                    &document_cache,
                    source_file.path(),
                    lsp_types::TextEdit { range, new_text: t.to_string() },
                )
            })
            .collect();

        let workspace_edit =
            i_slint_editor_preview::editing::create_workspace_edit_from_single_text_edits(edits);

        (document_cache, workspace_edit)
    }

    #[test]
    fn workspace_edit_trial_compilation_filters_project_files_after_detecting_no_change() {
        use super::preview::CompilationResult;
        let (document_cache, _) = workspace_edit_setup(Vec::new());
        for (source, project_file, expected) in [
            (None, false, CompilationResult::NoChange),
            (None, true, CompilationResult::ChangeCompiles),
            (Some(DEMO_CODE), true, CompilationResult::ChangeCompiles),
            (Some("export component Broken { invalid }"), true, CompilationResult::ChangeFails),
        ] {
            let mut edits = source
                .into_iter()
                .map(|contents| text_edit::EditedText {
                    url: test::main_test_file_name().to_url().unwrap(),
                    contents: contents.into(),
                })
                .collect::<Vec<_>>();
            if project_file {
                edits.push(text_edit::EditedText {
                    url: test::test_file_name("slint-project.json").to_url().unwrap(),
                    contents: r#"{"include-paths":["changed"]}"#.into(),
                });
            }
            assert_eq!(super::edited_text_compiles(&document_cache, edits), expected);
        }
    }

    #[test]
    fn test_workspace_edit_compiles_ok() {
        let (document_cache, workspace_edit) = workspace_edit_setup(vec![(194, 194, "foo := ")]);

        assert_eq!(
            super::workspace_edit_compiles(&document_cache, &workspace_edit),
            super::preview::CompilationResult::ChangeCompiles
        );
    }

    #[test]
    fn test_workspace_edit_compiles_parse_fails() {
        let (document_cache, workspace_edit) = workspace_edit_setup(vec![(194, 194, "FOOBAR ")]);

        assert_eq!(
            super::workspace_edit_compiles(&document_cache, &workspace_edit),
            super::preview::CompilationResult::ChangeFails
        );
    }

    #[test]
    fn test_workspace_edit_compiles_passes_fail() {
        let (document_cache, workspace_edit) = workspace_edit_setup(vec![(
            194,
            194,
            "property <bool> foobar: root.foobar;\n        ",
        )]);

        assert_eq!(
            super::workspace_edit_compiles(&document_cache, &workspace_edit),
            super::preview::CompilationResult::ChangeFails
        );
    }

    #[test]
    fn test_workspace_edit_compiles_move_element_fail() {
        let (document_cache, workspace_edit) = workspace_edit_setup(vec![
            (314, 450, ""),
            (
                460,
                461,
                "    Button { // 318\n                width: parent.button_width;\n                text: \"Press me\";\n            }\n        ",
            ),
        ]);

        assert_eq!(
            super::workspace_edit_compiles(&document_cache, &workspace_edit),
            super::preview::CompilationResult::ChangeFails
        );
    }

    #[test]
    fn test_workspace_edit_compiles_move_element_ok() {
        let (document_cache, workspace_edit) = workspace_edit_setup(vec![
            (466, 540, ""),
            (
                194,
                194,
                "Rectangle { // 470\n              background: Colors.blue;\n        }\n        ",
            ),
        ]);

        assert_eq!(
            super::workspace_edit_compiles(&document_cache, &workspace_edit),
            super::preview::CompilationResult::ChangeCompiles
        );
    }

    #[test]
    fn test_workspace_edit_compiles_no_change() {
        let (document_cache, workspace_edit) = workspace_edit_setup(vec![(
            466,
            540,
            "Rectangle { // 470\n              background: Colors.blue;\n        }\n        ",
        )]);

        assert_eq!(
            super::workspace_edit_compiles(&document_cache, &workspace_edit),
            super::preview::CompilationResult::ChangeCompiles
        );
    }

    #[test]
    fn test_extend_with_new_properties_keeps_existing_text_default() {
        let default_properties = vec![i_slint_editor_preview::editing::PropertyChange::new(
            "text",
            "\"Text\"".to_string(),
        )];
        let mut extra_properties = vec![
            i_slint_editor_preview::editing::PropertyChange::new("x", "20px".to_string()),
            i_slint_editor_preview::editing::PropertyChange::new("y", "24px".to_string()),
        ];

        super::extend_with_new_properties(
            &mut extra_properties,
            &default_properties,
            vec![
                i_slint_editor_preview::editing::PropertyChange::new(
                    "text",
                    "\"Text\"".to_string(),
                ),
                i_slint_editor_preview::editing::PropertyChange::new(
                    "color",
                    "#1f2328".to_string(),
                ),
            ],
        );

        assert_eq!(
            extra_properties,
            vec![
                i_slint_editor_preview::editing::PropertyChange::new("x", "20px".to_string()),
                i_slint_editor_preview::editing::PropertyChange::new("y", "24px".to_string()),
                i_slint_editor_preview::editing::PropertyChange::new(
                    "color",
                    "#1f2328".to_string()
                ),
            ]
        );
    }

    #[test]
    fn test_workspace_edit_compiles_move_element_inside_component_ok() {
        let (document_cache, workspace_edit) = workspace_edit_setup(vec![
            (314, 450, ""),
            (
                264,
                264,
                "Button { // 318\n                    width: parent.button-width;\n                    text: \"Press me\";\n                }",
            ),
        ]);

        assert_eq!(
            super::workspace_edit_compiles(&document_cache, &workspace_edit),
            super::preview::CompilationResult::ChangeCompiles
        );
    }

    #[test]
    fn test_workspace_edit_compiles_edit_button_text_ok() {
        let (document_cache, workspace_edit) = workspace_edit_setup(vec![(409, 417, "xxx")]);

        assert_eq!(
            super::workspace_edit_compiles(&document_cache, &workspace_edit),
            super::preview::CompilationResult::ChangeCompiles
        );
    }

    // #[track_caller]
    fn add_component_test(input: &str, output: &str, selection_offset: u32) {
        let document_cache = test::compile_test_with_sources(
            "fluent",
            HashMap::from([(test::main_test_file_name().to_url().unwrap(), input.to_string())]),
            true,
        );
        let doc = document_cache.get_document_by_path(&test::main_test_file_name()).unwrap();
        let doc_node = doc.node.as_ref().unwrap();

        let (workspace_edit, inserted) =
            super::add_new_component(&document_cache, "TestComponent", doc_node).unwrap();

        let result = text_edit::apply_workspace_edit(&document_cache, &workspace_edit).unwrap();
        assert_eq!(result.len(), 1);
        assert_eq!(SourcePath::from_url(&result[0].url), test::main_test_file_name());
        assert_eq!(&result[0].contents, output);

        assert_eq!(inserted.path, test::main_test_file_name());
        assert_eq!(inserted.offset, selection_offset.into());

        assert_eq!(
            super::workspace_edit_compiles(&document_cache, &workspace_edit),
            super::preview::CompilationResult::ChangeCompiles
        );
    }

    #[test]
    fn test_add_new_component_into_empty() {
        add_component_test("", "component TestComponent { }\n", 10);
    }

    #[test]
    fn test_add_new_component_into_ws() {
        add_component_test("    \n    \n \n \t \n", "component TestComponent { }\n", 10);
    }

    #[test]
    fn test_add_new_component_into_no_component_struct() {
        add_component_test("struct S { }", "struct S { }\n\ncomponent TestComponent { }\n", 24);
    }

    #[test]
    fn test_add_new_component_into_no_component_struct_nl() {
        add_component_test(
            "struct S { }\n    ",
            "struct S { }\n\ncomponent TestComponent { }\n",
            24,
        );
    }

    #[test]
    fn test_add_new_component_into_no_component_struct_nl_sp_nl() {
        add_component_test(
            "struct S { }\n  \n",
            "struct S { }\n  \ncomponent TestComponent { }\n",
            26,
        );
    }

    #[test]
    fn test_add_new_component_into_no_component_nl_sp_nl_sp() {
        add_component_test(
            "struct S { }\n  \n    ",
            "struct S { }\n  \ncomponent TestComponent { }\n",
            26,
        );
    }

    #[test]
    fn test_add_new_component_into_no_component_nl_sp_nl_nl() {
        add_component_test(
            "struct S { }\n  \n\n",
            "struct S { }\n  \n\ncomponent TestComponent { }\n",
            27,
        );
    }

    #[test]
    fn test_add_new_component_into_no_component_struct_nl_nl_nl_sp() {
        add_component_test(
            "struct S { }\n  \n\n    ",
            "struct S { }\n  \n\ncomponent TestComponent { }\n",
            27,
        );
    }

    #[test]
    fn test_add_new_component_into_component() {
        add_component_test("component C { }", "component TestComponent { }\n\ncomponent C { }", 10);
    }

    #[test]
    fn test_add_new_component_into_export_component() {
        add_component_test(
            "export component C { }",
            "component TestComponent { }\n\nexport component C { }",
            10,
        );
    }

    #[test]
    fn test_add_new_component_into_export_component_component() {
        add_component_test(
            "export component CE { }\n\ncomponent C { }",
            "component TestComponent { }\n\nexport component CE { }\n\ncomponent C { }",
            10,
        );
    }

    #[test]
    fn test_add_new_component_into_component_export_component() {
        add_component_test(
            "component C { }\n\nexport component CE { }",
            "component TestComponent { }\n\ncomponent C { }\n\nexport component CE { }",
            10,
        );
    }

    #[test]
    fn test_add_new_component_into_struct_export_component() {
        add_component_test(
            "struct S { }export component C { }",
            "struct S { }\n\ncomponent TestComponent { }\n\nexport component C { }",
            24,
        );
    }

    #[test]
    fn test_add_new_component_into_struct_export_sp_component() {
        add_component_test(
            "struct S { }     export component C { }",
            "struct S { }\n\ncomponent TestComponent { }\n\nexport component C { }",
            24,
        );
    }

    #[test]
    fn test_add_new_component_into_ws_component() {
        add_component_test(
            "\n     \n  \n\t  \n          component C { }",
            "component TestComponent { }\n\ncomponent C { }",
            10,
        );
    }

    #[test]
    fn test_add_new_component_into_struct_sp_nl_sp_component() {
        add_component_test(
            "struct S { }  \n  component C { }",
            "struct S { }  \n\ncomponent TestComponent { }\n\ncomponent C { }",
            26,
        );
    }

    const WRAP_CODE: &str = r#"import { Button } from "std-widgets.slint";

export component Main inherits Window {
    width: 200px;
    height: 200px;

    ok := Button {
        x: 20px;
        y: 40px;
        text: "OK";
    }

    HorizontalLayout {
        Text {
            text: "In layout";
        }
    }
}
"#;

    fn wrap_in_layout(
        line: u32,
        character: u32,
        layout: &str,
        import_file: Option<&str>,
    ) -> Option<String> {
        let url = test::main_test_file_name().to_url().unwrap();
        let document_cache = test::compile_test_with_sources(
            "fluent",
            HashMap::from([(url.clone(), WRAP_CODE.to_string())]),
            false,
        );
        let element = document_cache
            .element_at_position(&url, &lsp_types::Position::new(line, character))
            .unwrap();

        let (workspace_edit, inserted) = super::create_wrap_in_layout_workspace_edit(
            &document_cache,
            &element,
            layout,
            &import_file.map(String::from),
        )?;

        assert_eq!(
            super::workspace_edit_compiles(&document_cache, &workspace_edit),
            super::preview::CompilationResult::ChangeCompiles
        );
        let result = text_edit::apply_workspace_edit(&document_cache, &workspace_edit).unwrap();
        assert_eq!(result.len(), 1);
        assert_eq!(inserted.path, test::main_test_file_name());
        let contents = result[0].contents.clone();
        assert!(contents[usize::from(inserted.offset)..].starts_with(layout));
        Some(contents)
    }

    #[test]
    fn test_wrap_in_layout_moves_position_to_layout() {
        assert_eq!(
            wrap_in_layout(6, 10, "VerticalLayout", None).unwrap(),
            WRAP_CODE.replace(
                "    ok := Button {\n        x: 20px;\n        y: 40px;\n        text: \"OK\";\n    }\n",
                "    VerticalLayout {\n        x: 20px;\n        y: 40px;\n        ok := Button {\n            text: \"OK\";\n        }\n    }\n",
            )
        );
    }

    #[test]
    fn test_wrap_in_layout_adds_import() {
        assert_eq!(
            wrap_in_layout(13, 8, "HorizontalBox", Some("std-widgets.slint")).unwrap(),
            WRAP_CODE.replace("{ Button }", "{ Button, HorizontalBox }").replace(
                "        Text {\n            text: \"In layout\";\n        }\n",
                "        HorizontalBox {\n            Text {\n                text: \"In layout\";\n            }\n        }\n",
            )
        );
    }

    #[test]
    fn test_wrap_in_layout_rejects_root() {
        assert!(wrap_in_layout(2, 30, "VerticalLayout", None).is_none());
    }

    const BEFORE_PASTE_CODE: &str = r#"export component Main {
    HorizontalLayout {
        label := Text {
            text: "a";
        }
        Text {
            text: label.text;
        }
    }
}
"#;

    #[track_caller]
    fn paste_test(selected_offset: u32, clipboard: &str, output: &str) {
        let url = test::main_test_file_name().to_url().unwrap();
        let document_cache = test::compile_test_with_sources(
            "fluent",
            HashMap::from([(url.clone(), BEFORE_PASTE_CODE.to_string())]),
            false,
        );
        super::preview::PREVIEW_STATE.with_borrow_mut(|state| {
            state.source_code.insert(
                url.clone(),
                super::preview::SourceCodeCacheEntry {
                    version: None,
                    code: BEFORE_PASTE_CODE.into(),
                },
            );
        });
        let selected =
            document_cache.element_at_offset(&url, TextSize::new(selected_offset)).unwrap();

        let (workspace_edit, inserted) = super::create_paste_element_workspace_edit(
            &document_cache,
            &selected,
            clipboard,
            &|_| None,
        )
        .unwrap();

        let result = text_edit::apply_workspace_edit(&document_cache, &workspace_edit).unwrap();
        assert_eq!(&result[0].contents, output);
        assert!(result[0].contents[usize::from(inserted.offset)..].starts_with("Text {"));
        assert_eq!(
            super::workspace_edit_compiles(&document_cache, &workspace_edit),
            super::preview::CompilationResult::ChangeCompiles
        );
    }

    #[test]
    fn test_element_clipboard_text() {
        let url = test::main_test_file_name().to_url().unwrap();
        let document_cache = test::compile_test_with_sources(
            "fluent",
            HashMap::from([(url.clone(), BEFORE_PASTE_CODE.to_string())]),
            false,
        );
        let label = document_cache.element_at_offset(&url, TextSize::new(68)).unwrap();
        assert_eq!(super::element_clipboard_text(&label), "label := Text {\n    text: \"a\";\n}");
    }

    #[test]
    fn test_paste_after_selected_renames_clashing_ids() {
        paste_test(
            68,
            "label := Text {\n    text: \"a\";\n    width: label.preferred-width;\n}",
            r#"export component Main {
    HorizontalLayout {
        label := Text {
            text: "a";
        }
        label-2 := Text {
            text: "a";
            width: label-2.preferred-width;
        }
        Text {
            text: label.text;
        }
    }
}
"#,
        );
    }

    #[test]
    fn test_paste_renames_ids_clashing_outside_selected() {
        paste_test(
            113,
            "label := Text { }",
            r#"export component Main {
    HorizontalLayout {
        label := Text {
            text: "a";
        }
        Text {
            text: label.text;
        }
        label-2 := Text { }
    }
}
"#,
        );
    }

    #[test]
    fn test_paste_keeps_ids_without_clash() {
        paste_test(
            68,
            "other := Text {\n    text: other.width / 1px;\n}",
            r#"export component Main {
    HorizontalLayout {
        label := Text {
            text: "a";
        }
        other := Text {
            text: other.width / 1px;
        }
        Text {
            text: label.text;
        }
    }
}
"#,
        );
    }

    #[test]
    fn test_paste_into_component_root() {
        paste_test(
            22,
            "Text { text: \"b\"; }",
            r#"export component Main {
    HorizontalLayout {
        label := Text {
            text: "a";
        }
        Text {
            text: label.text;
        }
    }
    Text { text: "b"; }
}
"#,
        );
    }

    #[test]
    fn test_with_element_position() {
        let position = Some(super::LogicalPoint::new(10.4, 20.6));
        assert_eq!(
            super::with_element_position(
                "a := Rectangle {\n    x: 1px;\n    width: 5px;\n    y: 2px;\n}",
                position
            )
            .as_deref(),
            Some("a := Rectangle {\n    x: 10px;\n    y: 21px;\n    width: 5px;\n}")
        );
        assert_eq!(
            super::with_element_position("Text { x: 1px; text: \"b\"; }", position).as_deref(),
            Some("Text { x: 10px; y: 21px; text: \"b\"; }")
        );
        assert_eq!(
            super::with_element_position("for i in 2: Text { x: 1px; }", None).as_deref(),
            Some("for i in 2: Text { }")
        );
    }

    #[test]
    fn test_paste_rejects_non_element_text() {
        let url = test::main_test_file_name().to_url().unwrap();
        let document_cache = test::compile_test_with_sources(
            "fluent",
            HashMap::from([(url.clone(), BEFORE_PASTE_CODE.to_string())]),
            false,
        );
        let label = document_cache.element_at_offset(&url, TextSize::new(68)).unwrap();
        for clipboard in ["hello world", "text: \"a\";", "Text { }\nText { }", ""] {
            assert!(
                super::create_paste_element_workspace_edit(
                    &document_cache,
                    &label,
                    clipboard,
                    &|_| None
                )
                .is_none(),
                "{clipboard:?}"
            );
        }
    }
}
