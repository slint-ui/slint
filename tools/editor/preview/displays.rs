// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

use super::{PREVIEW_STATE, project_file, ui};
use slint::{ComponentHandle, Model};
use ui::{Display, DisplayId, Displays};

enum Change {
    Add(Display),
    Update(i32, Display),
    Delete(i32),
}

pub(super) fn after_delete(id: DisplayId, removed: DisplayId) -> DisplayId {
    if id == removed {
        DisplayId::default()
    } else if id.personal == removed.personal && id.index > removed.index {
        DisplayId { index: id.index - 1, ..id }
    } else {
        id
    }
}

pub(super) fn setup(editor: &ui::EditorUi) {
    let display_api = editor.global::<Displays>();
    display_api.on_add_project_display(|display| change(false, Change::Add(display)));
    display_api.on_add_personal_display(|display| change(true, Change::Add(display)));
    display_api
        .on_update_display(|id, display| change(id.personal, Change::Update(id.index, display)));
    display_api.on_delete_display(|id| change(id.personal, Change::Delete(id.index)));
    display_api.on_select_display(|id| {
        if let Some(editor) = PREVIEW_STATE
            .with_borrow(|state| state.editor_ui.as_ref().map(ComponentHandle::clone_strong))
        {
            let display_api = editor.global::<Displays>();
            let selected = resolve(&display_api, id);
            display_api.set_selected_display_id(selected);
            remember(selected, false);
        }
    });
}

fn resolve(display_api: &Displays, id: DisplayId) -> DisplayId {
    if display_api.invoke_displays(id.personal).row_data(id.index as usize).is_some() {
        return id;
    }
    for personal in [false, true] {
        if display_api.invoke_displays(personal).row_count() > 0 {
            return DisplayId { personal, index: 0 };
        }
    }
    DisplayId::default()
}

pub(super) fn publish(display_api: &Displays, personal: bool, displays: Vec<Display>) {
    if !display_api.invoke_displays(personal).iter().eq(displays.iter().cloned()) {
        let rows = std::rc::Rc::new(slint::VecModel::from(displays)).into();
        if personal {
            display_api.set_personal_displays(rows);
        } else {
            display_api.set_project_displays(rows);
        }
    }
    let preferred = PREVIEW_STATE.with_borrow(|state| state.requested_display);
    display_api.set_selected_display_id(resolve(display_api, preferred));
}

pub(super) fn restore_selection() {
    PREVIEW_STATE.with_borrow_mut(|state| {
        state.requested_display = state
            .current_project_root
            .as_ref()
            .and_then(|url| url.to_file_path().ok())
            .map(|root| state.settings.selected_display_id(&root))
            .unwrap_or_default();
    });
}

pub(super) fn load_settings() {
    restore_selection();
    if let Some((editor, displays)) = PREVIEW_STATE.with_borrow(|state| {
        Some((state.editor_ui.as_ref()?.clone_strong(), state.settings.personal_displays.clone()))
    }) {
        publish(&editor.global::<Displays>(), true, displays);
    }
}

fn remember(id: DisplayId, personal_list_changed: bool) {
    let contents = PREVIEW_STATE.with_borrow_mut(|state| {
        state.requested_display = id;
        let changed = state
            .current_project_root
            .as_ref()
            .and_then(|url| url.to_file_path().ok())
            .is_some_and(|root| state.settings.set_selected_display_id(&root, id));
        (changed || personal_list_changed).then(|| state.settings.serialize())
    });
    if let Some(contents) = contents {
        super::send_settings_update(contents);
    }
}

fn change(personal: bool, change: Change) -> bool {
    let Some((editor, mut selected)) = PREVIEW_STATE.with_borrow(|state| {
        Some((state.editor_ui.as_ref()?.clone_strong(), state.requested_display))
    }) else {
        return false;
    };
    let display_api = editor.global::<Displays>();
    let mut displays: Vec<_> = display_api.invoke_displays(personal).iter().collect();
    match change {
        Change::Add(display) | Change::Update(_, display)
            if display.name.trim().is_empty() || display.width <= 0 || display.height <= 0 =>
        {
            return false;
        }
        Change::Add(mut display) => {
            selected = DisplayId { personal, index: displays.len() as i32 };
            display.name = display.name.trim().into();
            displays.push(display);
        }
        Change::Update(index, mut display) => {
            let Some(row) = displays.get_mut(index as usize) else { return false };
            display.name = display.name.trim().into();
            *row = display;
        }
        Change::Delete(index) => {
            let removed = DisplayId { personal, index };
            if !display_api.invoke_can_delete_display(removed) {
                return false;
            }
            displays.remove(index as usize);
            selected = after_delete(selected, removed);
            if personal {
                PREVIEW_STATE
                    .with_borrow_mut(|state| state.settings.personal_display_removed(removed));
            }
        }
    }
    if personal {
        PREVIEW_STATE.with_borrow_mut(|state| state.settings.personal_displays = displays.clone());
        remember(selected, true);
        publish(&display_api, true, displays);
    } else {
        let editor = editor.as_weak();
        if let Err(error) = project_file::update(&displays, move || {
            remember(selected, false);
            if let Some(editor) = editor.upgrade() {
                let displays = editor.global::<Displays>();
                displays.set_project_edit_generation(
                    displays.get_project_edit_generation().wrapping_add(1),
                );
            }
        }) {
            tracing::warn!("Cannot update project displays: {error}");
            return false;
        }
    }
    true
}
