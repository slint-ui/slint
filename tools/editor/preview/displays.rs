// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

use super::{PREVIEW_STATE, project_file, ui};
use slint::{ComponentHandle, Model};
use ui::{CanvasPreset, DisplayId, Displays};

enum Change {
    Add(CanvasPreset),
    Update(i32, CanvasPreset),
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
    let displays = editor.global::<Displays>();
    displays.on_add_project_canvas_preset(|preset| change(false, Change::Add(preset)));
    displays.on_add_personal_canvas_preset(|preset| change(true, Change::Add(preset)));
    displays.on_update_canvas_preset(|id, preset| {
        change(id.personal, Change::Update(id.index, preset))
    });
    displays.on_delete_canvas_preset(|id| change(id.personal, Change::Delete(id.index)));
    displays.on_select_canvas_preset(|id| {
        if let Some(editor) = PREVIEW_STATE
            .with_borrow(|state| state.editor_ui.as_ref().map(ComponentHandle::clone_strong))
        {
            let displays = editor.global::<Displays>();
            let selected = resolve(&displays, id);
            displays.set_selected_display_id(selected);
            remember(selected, false);
        }
    });
}

fn resolve(displays: &Displays, id: DisplayId) -> DisplayId {
    if displays.invoke_presets(id.personal).row_data(id.index as usize).is_some() {
        return id;
    }
    for personal in [false, true] {
        if displays.invoke_presets(personal).row_count() > 0 {
            return DisplayId { personal, index: 0 };
        }
    }
    DisplayId::default()
}

pub(super) fn publish(displays: &Displays, personal: bool, presets: Vec<CanvasPreset>) {
    if !displays.invoke_presets(personal).iter().eq(presets.iter().cloned()) {
        let rows = std::rc::Rc::new(slint::VecModel::from(presets)).into();
        if personal {
            displays.set_personal_canvas_presets(rows);
        } else {
            displays.set_project_canvas_presets(rows);
        }
    }
    let preferred = PREVIEW_STATE.with_borrow(|state| state.requested_display);
    displays.set_selected_display_id(resolve(displays, preferred));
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
    if let Some((editor, presets)) = PREVIEW_STATE.with_borrow(|state| {
        Some((
            state.editor_ui.as_ref()?.clone_strong(),
            state.settings.personal_canvas_presets.clone(),
        ))
    }) {
        publish(&editor.global::<Displays>(), true, presets);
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
    let displays = editor.global::<Displays>();
    let mut presets: Vec<_> = displays.invoke_presets(personal).iter().collect();
    match change {
        Change::Add(preset) | Change::Update(_, preset)
            if preset.name.is_empty() || preset.width <= 0 || preset.height <= 0 =>
        {
            return false;
        }
        Change::Add(preset) => {
            selected = DisplayId { personal, index: presets.len() as i32 };
            presets.push(preset);
        }
        Change::Update(index, preset) => {
            let Some(row) = presets.get_mut(index as usize) else { return false };
            *row = preset;
        }
        Change::Delete(index) => {
            let removed = DisplayId { personal, index };
            if !displays.invoke_can_delete_canvas_preset(removed) {
                return false;
            }
            presets.remove(index as usize);
            selected = after_delete(selected, removed);
            if personal {
                PREVIEW_STATE
                    .with_borrow_mut(|state| state.settings.personal_display_removed(removed));
            }
        }
    }
    if personal {
        PREVIEW_STATE
            .with_borrow_mut(|state| state.settings.personal_canvas_presets = presets.clone());
        remember(selected, true);
        publish(&displays, true, presets);
    } else {
        if let Err(error) = project_file::update(&presets) {
            tracing::warn!("Cannot update project displays: {error}");
            return false;
        }
        remember(selected, false);
    }
    true
}
