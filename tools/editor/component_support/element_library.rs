// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

use slint::{Model, ModelExt, ModelRc, SharedString};

use crate::ui::{Api, ElementLibraryEntry, ElementLibraryGroup, ElementLibrarySection};

fn catalog() -> ModelRc<ElementLibraryGroup> {
    use super::element_catalog::{GROUPS, entries};
    ModelRc::new(slint::VecModel::from(
        GROUPS
            .iter()
            .map(|group| {
                let mut entries: Vec<_> = entries()
                    .filter(|entry| entry.group == *group)
                    .map(|entry| ElementLibraryEntry {
                        label: entry.type_name.into(),
                        kind: entry.kind,
                        source_uri: SharedString::default(),
                    })
                    .collect();
                entries.sort_by(|a, b| a.label.cmp(&b.label));
                ElementLibraryGroup {
                    label: group.label().into(),
                    section: if *group == super::element_catalog::Group::Widgets {
                        ElementLibrarySection::Libraries
                    } else {
                        ElementLibrarySection::Primitives
                    },
                    entries: ModelRc::new(slint::VecModel::from(entries)),
                }
            })
            .collect::<Vec<_>>(),
    ))
}

fn normalize_query(query: SharedString) -> SharedString {
    query.trim().to_lowercase().into()
}

fn matches_query(entry: &ElementLibraryEntry, query: &str) -> bool {
    entry.label.to_lowercase().contains(query)
}

fn filter(
    entries: ModelRc<ElementLibraryEntry>,
    query: SharedString,
) -> ModelRc<ElementLibraryEntry> {
    ModelRc::new(entries.filter(move |entry| matches_query(entry, &query)))
}

fn next_group(
    groups: ModelRc<ElementLibraryGroup>,
    query: SharedString,
    section: ElementLibrarySection,
    from: i32,
    backwards: bool,
) -> i32 {
    let matches = |&index: &usize| {
        groups.row_data(index).is_some_and(|group| {
            group.section == section
                && group.entries.iter().any(|entry| matches_query(&entry, &query))
        })
    };
    let count = groups.row_count();
    let result = if backwards {
        (0..count.min(from.max(0) as usize)).rev().find(matches)
    } else {
        (from.saturating_add(1).max(0) as usize..count).find(matches)
    };
    result.and_then(|index| i32::try_from(index).ok()).unwrap_or(-1)
}

pub fn setup(api: &Api<'_>) {
    api.set_element_library(catalog());
    api.on_element_library_normalize_query(normalize_query);
    api.on_element_library_filter_entries(filter);
    api.on_element_library_next_group(next_group);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::ElementKind;

    #[test]
    fn library_is_alphabetical_and_search_preserves_order() {
        let groups = catalog();
        assert_eq!(groups.row_count(), 4);
        let group = groups.row_data(0).unwrap();
        assert_eq!(group.label, "Visual");
        for (query, expected) in [
            ("", vec!["Image", "Rectangle", "StyledText", "Text"]),
            ("  ", vec!["Image", "Rectangle", "StyledText", "Text"]),
            ("E", vec!["Image", "Rectangle", "StyledText", "Text"]),
            ("  aG  ", vec!["Image"]),
            ("t", vec!["Rectangle", "StyledText", "Text"]),
            ("TouchArea", vec![]),
        ] {
            let result = filter(group.entries.clone(), normalize_query(query.into()));
            assert_eq!(
                result.iter().map(|entry| entry.label.to_string()).collect::<Vec<_>>(),
                expected,
                "query: {query:?}"
            );
        }
        let interaction = groups.row_data(1).unwrap();
        assert_eq!(interaction.label, "Input & interaction");
        assert_eq!(interaction.entries.row_data(0).unwrap().kind, ElementKind::DragArea);
        for (query, expected) in [
            (
                "",
                vec![
                    "DragArea",
                    "DropArea",
                    "Flickable",
                    "FocusScope",
                    "ScaleRotateGestureHandler",
                    "SwipeGestureHandler",
                    "TextInput",
                    "TouchArea",
                    "WindowMoveArea",
                ],
            ),
            (
                "  ",
                vec![
                    "DragArea",
                    "DropArea",
                    "Flickable",
                    "FocusScope",
                    "ScaleRotateGestureHandler",
                    "SwipeGestureHandler",
                    "TextInput",
                    "TouchArea",
                    "WindowMoveArea",
                ],
            ),
            (" tOuCh ", vec!["TouchArea"]),
            ("AREA", vec!["DragArea", "DropArea", "TouchArea", "WindowMoveArea"]),
            ("image", vec![]),
            ("missing", vec![]),
        ] {
            assert_eq!(
                filter(interaction.entries.clone(), normalize_query(query.into()))
                    .iter()
                    .map(|entry| entry.label.to_string())
                    .collect::<Vec<_>>(),
                expected
            );
        }
        let widgets = groups.row_data(3).unwrap();
        assert_eq!(widgets.label, "std-widgets");
        assert_eq!(widgets.entries.row_data(0).unwrap().kind, ElementKind::Widget);
        assert_eq!(
            filter(widgets.entries.clone(), normalize_query("box".into()))
                .iter()
                .map(|entry| entry.label.to_string())
                .collect::<Vec<_>>(),
            vec![
                "CheckBox",
                "ComboBox",
                "GridBox",
                "GroupBox",
                "HorizontalBox",
                "SpinBox",
                "VerticalBox"
            ]
        );
    }

    #[test]
    fn matching_groups_skip_empty_groups_and_preserve_order() {
        let groups = catalog();
        let section = ElementLibrarySection::Primitives;
        assert_eq!(next_group(groups.clone(), "area".into(), section, -1, false), 1);
        assert_eq!(next_group(groups.clone(), "area".into(), section, 1, false), -1);
        assert_eq!(next_group(groups.clone(), "".into(), section, 2, true), 1);
        assert_eq!(next_group(groups, "".into(), section, 0, true), -1);
    }

    #[test]
    fn matching_groups_respect_the_selected_section() {
        let groups = catalog();
        assert_eq!(
            next_group(
                groups.clone(),
                "button".into(),
                ElementLibrarySection::Libraries,
                -1,
                false
            ),
            3
        );
        assert_eq!(
            next_group(
                groups.clone(),
                "button".into(),
                ElementLibrarySection::Primitives,
                -1,
                false
            ),
            -1
        );
        assert_eq!(
            next_group(
                groups.clone(),
                "image".into(),
                ElementLibrarySection::Primitives,
                -1,
                false
            ),
            0
        );
        assert_eq!(next_group(groups, "".into(), ElementLibrarySection::Project, -1, false), -1);
    }
    #[test]
    fn filtered_entries_follow_catalog_changes() {
        let entries = std::rc::Rc::new(slint::VecModel::from(vec![ElementLibraryEntry {
            label: "Rectangle".into(),
            kind: ElementKind::Rectangle,
            ..Default::default()
        }]));
        let filtered = filter(entries.clone().into(), "text".into());
        assert_eq!(filtered.row_count(), 0);
        entries.push(ElementLibraryEntry {
            label: "Text".into(),
            kind: ElementKind::Text,
            ..Default::default()
        });
        assert_eq!(filtered.row_data(0).unwrap().label, "Text");
        entries.remove(1);
        assert_eq!(filtered.row_count(), 0);
    }
}
