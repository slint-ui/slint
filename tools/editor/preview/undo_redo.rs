// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

use super::ui;
pub fn setup(api: &ui::Api<'_>) {
    api.on_undo(|| {});
    api.on_redo(|| {});
}

pub(super) fn edit_pending(state: &super::PreviewState) -> bool {
    !state.pending_documents.is_empty()
}

pub(super) fn text_edit_ready(state: &super::PreviewState) -> bool {
    state.pending_documents.is_empty() && state.loading_state == super::PreviewFutureState::Pending
}
