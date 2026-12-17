// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

use crate::preview::{self, DragItem, ui};
use core::cell::RefCell;
use core::num::NonZeroUsize;
use i_slint_compiler::element_type::ElementType;
use i_slint_compiler::object_tree;
use i_slint_compiler::parser::{self, TextSize, syntax_nodes};
use i_slint_core::DataTransfer;
use lsp_types::Url;
use slint::{ComponentHandle, Model, ModelRc, SharedString, ToSharedString as _};
use std::path::{Path, PathBuf};
use std::rc::Rc;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum TreeNodeChange {
    None,
    Collapse,
    Expand,
}

trait Tree {
    /// The slint::Model::Data that is being used in the UI
    type Data: Clone + std::fmt::Debug;
    /// An Id or index that can be used to identify the data
    type Id: Clone + std::fmt::Debug;

    /// map id to data
    fn data(&self, id: &Self::Id) -> Option<Self::Data>;
    /// return the children of the given parent.
    /// None means the root.
    fn children(&self, parent: Option<&Self::Id>) -> impl Iterator<Item = Self::Id>;
    /// return the level in the tree of the given Id
    fn level(&self, id: &Self::Id) -> usize;
    /// Return if the node is expanded
    fn is_expanded(&self, id: &Self::Id) -> bool;

    /// Update the data for a given id
    /// Returns whether there was a change and we need to collapse or expand the node
    ///
    /// The id is mutable in case changing the data also changes the id
    fn update_data(&self, id: &mut Self::Id, data: Self::Data) -> TreeNodeChange;
}

struct TreeAdapterModel<T: Tree> {
    cached_layout: RefCell<Vec<T::Id>>,
    model_tracker: slint::ModelNotify,

    source: T,
}

impl<T: Tree> TreeAdapterModel<T> {
    pub fn new(source: T) -> Self {
        let mut cached_layout: Vec<T::Id> = source.children(None).collect();
        for child in (0..cached_layout.len()).rev() {
            if source.is_expanded(&cached_layout[child]) {
                Self::expand_recursive(&source, &mut cached_layout, child);
            }
        }
        Self {
            cached_layout: RefCell::new(cached_layout),
            model_tracker: Default::default(),
            source,
        }
    }

    fn expand(&self, row: usize) {
        let mut cached_layout = self.cached_layout.borrow_mut();
        let count = Self::expand_recursive(&self.source, &mut cached_layout, row);
        drop(cached_layout);
        self.model_tracker.row_added(row + 1, count);
    }

    /// Internal function for `expand` and return the amount of rows added
    fn expand_recursive(source: &T, cached_layout: &mut Vec<T::Id>, row: usize) -> usize {
        let mut count = 0;
        let parent = cached_layout[row].clone();
        let index = row + 1;
        cached_layout.splice(index..index, source.children(Some(&parent)).inspect(|_| count += 1));

        for child in (index..index + count).rev() {
            if source.is_expanded(&cached_layout[child]) {
                count += Self::expand_recursive(source, cached_layout, child);
            }
        }
        count
    }

    fn collapse(&self, row: usize) {
        let mut cached_layout = self.cached_layout.borrow_mut();
        let level = self.source.level(&cached_layout[row]);
        let mut count = 0;
        while row + 1 + count < cached_layout.len()
            && self.source.level(&cached_layout[row + 1 + count]) > level
        {
            count += 1;
        }
        cached_layout.drain(row + 1..row + 1 + count);
        drop(cached_layout);
        self.model_tracker.row_removed(row + 1, count);
    }
}

impl<T: Tree> Model for TreeAdapterModel<T> {
    type Data = T::Data;

    fn row_count(&self) -> usize {
        self.cached_layout.borrow().len()
    }

    fn row_data(&self, row: usize) -> Option<Self::Data> {
        self.cached_layout.borrow().get(row).and_then(|id| self.source.data(id))
    }

    fn model_tracker(&self) -> &dyn slint::ModelTracker {
        &self.model_tracker
    }

    fn set_row_data(&self, row: usize, data: Self::Data) {
        let mut cached_layout = self.cached_layout.borrow_mut();
        let Some(old) = cached_layout.get_mut(row) else { return };
        let change = self.source.update_data(old, data);
        drop(cached_layout);
        self.model_tracker.row_changed(row);
        match change {
            TreeNodeChange::None => {}
            TreeNodeChange::Collapse => self.collapse(row),
            TreeNodeChange::Expand => self.expand(row),
        }
    }
}

struct OutlineModel {
    root_component: Rc<object_tree::Component>,
    document_cache: Rc<i_slint_editor_preview::DocumentCache>,
    project_directory: Option<PathBuf>,
}

impl OutlineModel {
    pub fn new(
        root_component: Rc<object_tree::Component>,
        document_cache: Rc<i_slint_editor_preview::DocumentCache>,
        project_directory: Option<&Path>,
    ) -> Self {
        let project_directory = project_directory.map(Path::to_path_buf);
        Self { root_component, document_cache, project_directory }
    }

    fn definition(
        &self,
        element: &syntax_nodes::Element,
        type_name: &str,
    ) -> Option<(SharedString, SharedString)> {
        let document = self.document_cache.get_document_for_source_file(&element.source_file)?;
        let ElementType::Component(component) =
            document.local_registry.lookup_element(type_name).ok()?
        else {
            return None;
        };
        let path = component.node.as_ref()?.source_file.path();
        if !path.as_native_path()?.starts_with(self.project_directory.as_ref()?) {
            return None;
        }
        Some((component.id.to_shared_string(), path.to_url()?.to_shared_string()))
    }
}

impl Tree for OutlineModel {
    type Data = ui::OutlineTreeNode;
    type Id = (syntax_nodes::Element, ui::OutlineTreeNode);

    fn data(&self, id: &Self::Id) -> Option<Self::Data> {
        Some(id.1.clone())
    }

    fn children(&self, parent: Option<&Self::Id>) -> impl Iterator<Item = Self::Id> {
        match parent {
            None => {
                let root = self.root_component.node.as_ref().map(|n| {
                    let elem = n.Element();
                    let base_type = elem.QualifiedName().map(|base| base.text().to_shared_string());
                    let name = n.DeclaredIdentifier().text().to_string().trim().to_shared_string();
                    let icon_kind = super::element_catalog::kind_for_type(
                        base_type.as_deref().unwrap_or_default(),
                    );
                    let data = create_node(&elem, 0, name, Default::default(), icon_kind);
                    (elem, data)
                });
                itertools::Either::Left(root.into_iter())
            }
            Some(parent) => {
                let indent_level = parent.1.indent_level + 1;
                let mut iter = parent
                    .0
                    .children()
                    .filter_map(move |n| {
                        let se = match n.kind() {
                            parser::SyntaxKind::SubElement => syntax_nodes::SubElement::from(n),
                            parser::SyntaxKind::RepeatedElement => {
                                syntax_nodes::RepeatedElement::from(n).SubElement()
                            }
                            parser::SyntaxKind::ConditionalElement => {
                                syntax_nodes::ConditionalElement::from(n).SubElement()
                            }
                            _ => return None,
                        };
                        let elem = se.Element();
                        if i_slint_editor_preview::is_element_node_ignored(&elem) {
                            return None;
                        }
                        let base = elem
                            .QualifiedName()
                            .map(|x| SharedString::from(x.text().to_string().trim()))
                            .unwrap_or_default();
                        let id = se
                            .child_text(parser::SyntaxKind::Identifier)
                            .map(|x| x.to_shared_string())
                            .unwrap_or_default();
                        let icon_kind = super::element_catalog::kind_for_type(base.as_str());
                        let definition = self.definition(&elem, base.as_str());
                        let mut node = create_node(&elem, indent_level, base, id, icon_kind);
                        if let Some((name, uri)) = definition {
                            node.definition_name = name;
                            node.definition_uri = uri;
                        }
                        Some((elem, node))
                    })
                    .peekable();
                itertools::Either::Right(std::iter::from_fn(move || {
                    iter.next().map(|(elem, mut node)| {
                        node.is_last_child = iter.peek().is_none();
                        (elem, node)
                    })
                }))
            }
        }
    }

    fn level(&self, id: &Self::Id) -> usize {
        id.1.indent_level as usize
    }

    fn update_data(&self, id: &mut Self::Id, data: Self::Data) -> TreeNodeChange {
        let r = if id.1.is_expanded == data.is_expanded {
            TreeNodeChange::None
        } else if data.is_expanded {
            TreeNodeChange::Expand
        } else {
            TreeNodeChange::Collapse
        };
        id.1 = data;
        r
    }

    fn is_expanded(&self, id: &Self::Id) -> bool {
        id.1.is_expanded
    }
}

fn create_node(
    element: &syntax_nodes::Element,
    indent_level: i32,
    element_type: SharedString,
    element_id: SharedString,
    icon_kind: ui::ElementKind,
) -> ui::OutlineTreeNode {
    ui::OutlineTreeNode {
        has_children: element
            .SubElement()
            .any(|n| !i_slint_editor_preview::is_element_node_ignored(&n.Element()))
            || element.RepeatedElement().next().is_some()
            || element.ConditionalElement().next().is_some(),
        is_expanded: true,
        indent_level,
        icon_kind,
        element_type,
        element_id,
        uri: element.source_file.path().to_url().unwrap().to_shared_string(),
        offset: usize::from(element.text_range().start()) as i32,
        is_last_child: true,
        definition_name: SharedString::default(),
        definition_uri: SharedString::default(),
    }
}

pub fn reset_outline(
    api: &ui::Api<'_>,
    root_component: Option<Rc<object_tree::Component>>,
    document_cache: Rc<i_slint_editor_preview::DocumentCache>,
    project_directory: Option<&Path>,
) {
    match root_component {
        Some(root) => api.set_outline(ModelRc::new(TreeAdapterModel::new(OutlineModel::new(
            root,
            document_cache,
            project_directory,
        )))),
        None => api.set_outline(Default::default()),
    }
}

pub fn setup(api: &ui::Api<'_>, api_weak: slint::Weak<ui::Api<'static>>) {
    api.on_outline_select_element(|uri, offset, notify_editor| {
        super::element_selection::select_element_at_source_code_position(
            object_tree::ElementLocation {
                path: i_slint_compiler::source_path::SourcePath::from(
                    Url::parse(uri.as_str()).unwrap(),
                ),
                offset: TextSize::new(offset as u32),
            },
            None,
            if notify_editor {
                super::SelectionNotification::Now
            } else {
                super::SelectionNotification::Never
            },
        );
    });
    let parent_api = api_weak.clone();
    api.on_outline_parent_row(move |row| {
        let Some(api) = parent_api.upgrade() else { return -1 };
        let Ok(row) = usize::try_from(row) else { return -1 };
        let model = api.get_outline();
        let Some(node) = model.row_data(row) else { return -1 };
        if node.indent_level == 0 {
            return -1;
        }
        (0..row)
            .rev()
            .find(|&index| {
                model.row_data(index).is_some_and(|parent| parent.indent_level < node.indent_level)
            })
            .map_or(-1, |index| index as i32)
    });
    api.on_outline_set_expanded(move |row, expanded| {
        let Some(api) = api_weak.upgrade() else {
            return;
        };
        let Ok(row) = row.try_into() else {
            return;
        };
        let model = api.get_outline();
        let Some(mut node) = model.row_data(row) else {
            return;
        };
        if node.is_expanded == expanded {
            return;
        }
        node.is_expanded = expanded;
        model.set_row_data(row, node);
    });
    api.on_outline_drop(|data, target_uri, target_offset, location| {
        let Ok(drag_item) = DragItem::try_from(data) else { return };
        let is_new = matches!(drag_item, DragItem::NewComponent { .. });
        if let Some((edit, inserted)) = drop_edit(drag_item, target_uri, target_offset, location)
            && preview::send_workspace_edit("Drop element".to_string(), edit, true)
            && is_new
        {
            super::element_selection::select_element_at_source_code_position(
                inserted,
                None,
                preview::SelectionNotification::AfterUpdate,
            );
        }
    });
    api.on_outline_can_drop(|data, target_uri, target_offset, location| {
        can_drop(data, target_uri, target_offset, location)
    });
}

fn drop_edit(
    drag_item: DragItem,
    target_uri: SharedString,
    target_offset: i32,
    location: ui::DropLocation,
) -> Option<(lsp_types::WorkspaceEdit, object_tree::ElementLocation)> {
    let document_cache = super::document_cache()?;
    let url = Url::parse(target_uri.as_str()).ok()?;
    let target_elem =
        document_cache.element_at_offset(&url, TextSize::new(target_offset as u32))?;

    let drop_info = if location == ui::DropLocation::Onto {
        preview::drop_location::DropInformation {
            insert_info: preview::drop_location::insert_position_at_end(&target_elem)?,
            target_element_node: target_elem,
            child_index: 0,
        }
    } else {
        let parent = target_elem.parent()?;
        let children = parent.children();
        let index = children.iter().position(|c| c == &target_elem)?;
        if location == ui::DropLocation::Before {
            preview::drop_location::DropInformation {
                insert_info: preview::drop_location::insert_position_before_child(&parent, index)?,
                target_element_node: parent,
                child_index: index,
            }
        } else if index == children.len() - 1 {
            preview::drop_location::DropInformation {
                insert_info: preview::drop_location::insert_position_at_end(&parent)?,
                target_element_node: parent,
                child_index: index,
            }
        } else {
            preview::drop_location::DropInformation {
                insert_info: preview::drop_location::insert_position_before_child(
                    &parent,
                    index + 1,
                )?,
                target_element_node: parent,
                child_index: index + 1,
            }
        }
    };

    let workspace_edit = match drag_item {
        DragItem::MoveElementInstance { uri: item_uri, offset: item_offset } => {
            if *item_uri != *target_uri {
                return None;
            }
            let moving_element =
                document_cache.element_at_offset(&url, TextSize::new(item_offset))?;
            moving_element.parent()?;
            let mut ancestor = Some(drop_info.target_element_node.clone());
            while let Some(element) = ancestor {
                if moving_element == element {
                    return None;
                }
                ancestor = element.parent();
            }
            preview::drop_location::create_swap_element_workspace_edit(
                &drop_info,
                &moving_element,
                Default::default(),
                document_cache.format,
            )?
        }
        DragItem::NewComponent { kind, type_name, source_uri } => {
            let component = super::palette_component(&type_name, &source_uri)?;
            let size = super::PREVIEW_STATE.with_borrow(|state| {
                state
                    .editor_ui
                    .as_ref()
                    .map(|ui| ui.global::<ui::ElementVisuals>().invoke_for_kind(kind).preview_size)
            })?;
            let mut properties = Vec::new();
            if !matches!(
                kind,
                ui::ElementKind::Text
                    | ui::ElementKind::StyledText
                    | ui::ElementKind::Widget
                    | ui::ElementKind::Component
            ) && !i_slint_compiler::layout::is_layout(
                &drop_info.target_element_node.as_element().borrow().base_type,
            ) {
                properties.extend([
                    i_slint_editor_preview::editing::PropertyChange::new(
                        "width",
                        format!("{}px", size.width),
                    ),
                    i_slint_editor_preview::editing::PropertyChange::new(
                        "height",
                        format!("{}px", size.height),
                    ),
                ]);
            }
            preview::drop_location::extend_with_new_properties(
                &mut properties,
                &component.default_properties,
                preview::drop_location::visual_properties_for_drop(&component),
            );
            preview::drop_location::create_drop_element_workspace_edit_with_properties(
                &document_cache,
                &component,
                &drop_info,
                &properties,
            )?
        }
    };

    Some(workspace_edit)
}

fn can_drop(
    data: DataTransfer,
    target_uri: SharedString,
    target_offset: i32,
    location: ui::DropLocation,
) -> bool {
    let Ok(data) = data.try_into() else {
        return false;
    };

    #[derive(Clone, Debug, Hash, Eq, PartialEq)]
    struct CacheEntry {
        data: DragItem,
        target_uri: SharedString,
        target_offset: i32,
        location: core::mem::Discriminant<ui::DropLocation>,
        revision: u64,
    }
    thread_local!(static CACHE: RefCell<clru::CLruCache<CacheEntry, bool>> = RefCell::new(clru::CLruCache::new(NonZeroUsize::new(10).unwrap())));
    let Some(document_cache) = super::document_cache() else { return false };
    let cache_entry = CacheEntry {
        data,
        target_uri,
        target_offset,
        location: core::mem::discriminant(&location),
        revision: document_cache.revision(),
    };
    CACHE.with_borrow_mut(|cache| {
        if let Some(does_compile) = cache.get(&cache_entry) {
            *does_compile
        } else {
            let does_compile = if let Some((edit, _)) = drop_edit(
                cache_entry.data.clone(),
                cache_entry.target_uri.clone(),
                target_offset,
                location,
            ) {
                preview::drop_location::workspace_edit_compiles(&document_cache, &edit)
                    == preview::CompilationResult::ChangeCompiles
            } else {
                false
            };
            cache.put(cache_entry, does_compile);
            does_compile
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use i_slint_editor_preview::test::{
        compile_test_with_sources, main_test_file_name, test_file_name, test_file_prefix,
    };
    use std::collections::HashMap;

    fn definitions(
        document_cache: &Rc<i_slint_editor_preview::DocumentCache>,
        project_directory: &Path,
    ) -> Vec<(String, String, String)> {
        let main_url = main_test_file_name().to_url().unwrap();
        let root = document_cache.component(&main_url, None).unwrap();
        let model = OutlineModel::new(root, document_cache.clone(), Some(project_directory));
        let root_row = model.children(None).next().unwrap();
        std::iter::once(root_row.clone())
            .chain(model.children(Some(&root_row)))
            .map(|(_, node)| {
                (
                    node.element_type.to_string(),
                    node.definition_name.to_string(),
                    node.definition_uri.to_string(),
                )
            })
            .collect()
    }

    #[test]
    fn component_rows_link_to_their_definition_in_the_project() {
        let main_url = main_test_file_name().to_url().unwrap();
        let controls_url = test_file_name("controls.slint").to_url().unwrap();
        let main_source = format!(
            r#"import {{ Button }} from "std-widgets.slint";
import {{ Card, Panel as RenamedPanel }} from "{}";

component Local {{ }}

export component Main inherits Window {{
    Rectangle {{ }}
    Button {{ }}
    Card {{ }}
    RenamedPanel {{ }}
    Local {{ }}
}}
"#,
            test_file_name("controls.slint")
        );
        let document_cache = Rc::new(compile_test_with_sources(
            "fluent",
            HashMap::from([
                (main_url.clone(), main_source),
                (
                    controls_url.clone(),
                    "export component Card { }\nexport component Panel { }\n".to_string(),
                ),
            ]),
            false,
        ));
        let row = |element_type: &str, name: &str, url: Option<&Url>| {
            (
                element_type.to_string(),
                name.to_string(),
                url.map(Url::to_string).unwrap_or_default(),
            )
        };

        assert_eq!(
            definitions(&document_cache, &test_file_prefix()),
            [
                row("Main", "", None),
                row("Rectangle", "", None),
                row("Button", "", None),
                row("Card", "Card", Some(&controls_url)),
                row("RenamedPanel", "Panel", Some(&controls_url)),
                row("Local", "Local", Some(&main_url)),
            ]
        );
        assert!(
            definitions(&document_cache, &test_file_prefix().join("elsewhere"))
                .iter()
                .all(|(_, name, url)| name.is_empty() && url.is_empty())
        );
    }
}
