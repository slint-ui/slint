// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

//! Keep a way back when an edit breaks the preview, even if another editor made the change.
//!
//! ## Undo and Redo
//!
//! Each open source file has its own history. Switching files and coming back picks up where
//! the user left off. We record the contents seen at each compile attempt so that several edits
//! picked up together form one undo/redo step and edits that break compilation can be undone.
//!
//! The host writes the file. A write can fail silently, or another writer can change the file
//! first. That's why we track both the contents we last saw and the contents we asked for.
//! If the request times out, the user can still undo or redo from the last confirmed state.
//!
//! ## Restore a Working Preview
//!
//! A change to an import can break the preview even when the open file hasn't changed and therefore
//! undo in the current file cannot fix it.
//! Restore therefore saves the inputs that last compiled together, including images, fonts,
//! and the project file when used. We keep that snapshot until we have another confirmed working
//! preview. So the user can retry if Restore doesn't apply correctly.
//!
//! ## Known Limits
//!
//! - Undo covers edits to the open file. If it only re-exports a component, edits to the
//!   component's defining file fall outside that history. File creation, deletion, and renaming
//!   also fall outside ordinary Undo.

use super::{Compiled, PREVIEW_STATE, PreviewState, SourceCodeCache, ui};
use i_slint_compiler::source_path::SourcePath;
use i_slint_live_preview::protocol::PreviewToLspMessage;
use lsp_types::Url;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::rc::{Rc, Weak};
use std::time::SystemTime;

const MAX_UNDO_ENTRIES: usize = 64;

pub(super) enum Contents {
    Source(Rc<str>),
    Asset(Rc<[u8]>),
}

impl Contents {
    pub fn bytes(&self) -> &[u8] {
        match self {
            Self::Source(source) => source.as_bytes(),
            Self::Asset(asset) => asset,
        }
    }
}

pub(super) struct Snapshot {
    pub files: BTreeMap<Url, Contents>,
    pub compiled_at: SystemTime,
}

impl Snapshot {
    pub(super) fn capture(
        compiled: &Compiled,
        sources: &SourceCodeCache,
        versions: &i_slint_editor_preview::document_cache::SourceFileVersionMap,
        assets: &mut HashMap<Url, Weak<[u8]>>,
    ) -> Option<Self> {
        let mut files = BTreeMap::new();
        for path in versions.keys().filter(|path| !path.is_builtin()) {
            let url = path.to_url()?;
            files.insert(url.clone(), Contents::Source(sources.get(&url)?.code.clone()));
        }
        assets.retain(|_, bytes| bytes.strong_count() > 0);
        for document in compiled.raw_type_loader.all_documents() {
            for path in document
                .referenced_file_resources
                .borrow()
                .iter()
                .chain(document.custom_fonts.iter().map(|(path, _)| path))
                .filter(|path| !path.is_builtin())
            {
                let url = path.to_url()?;
                if let std::collections::btree_map::Entry::Vacant(slot) = files.entry(url) {
                    // TODO: Only the editor host should read project assets from disk.
                    // Use host-provided bytes for both canvas rendering and Restore snapshots.
                    let bytes = path.read().ok()?;
                    let shared = assets
                        .get(slot.key())
                        .and_then(Weak::upgrade)
                        .filter(|previous| **previous == *bytes)
                        .unwrap_or_else(|| Rc::from(bytes.as_ref()));
                    assets.insert(slot.key().clone(), Rc::downgrade(&shared));
                    slot.insert(Contents::Asset(shared));
                }
            }
        }
        Some(Self { files, compiled_at: SystemTime::now() })
    }
}

struct Entry {
    contents: Rc<str>,
    compilation: u64,
}

#[derive(Default)]
struct Timeline {
    entries: VecDeque<Entry>,
    current: usize,
    expected: usize,
    // A proposed edit sits after the redo entries so canceling it preserves them.
    staged: bool,
}

impl Timeline {
    fn record(&mut self, contents: Rc<str>, compilation: u64) {
        if self.entries.get(self.current).is_some_and(|entry| entry.contents == contents) {
            return;
        }
        if !self.staged
            && self.current != self.expected
            && self.entries[self.expected].contents == contents
        {
            self.current = self.expected;
            return;
        }
        self.entries.truncate(self.current + 1);
        self.entries.push_back(Entry { contents, compilation });
        self.current = self.entries.len() - 1;
        self.expected = self.current;
        self.staged = false;
    }
}

#[derive(Default)]
pub(super) struct History {
    timelines: HashMap<Url, Timeline>,
    snapshots: HashMap<Url, Snapshot>,
    assets: HashMap<Url, Weak<[u8]>>,
    compilation: u64,
}

impl History {
    pub(super) fn save_snapshot(
        &mut self,
        url: &Url,
        compiled: &Compiled,
        sources: &SourceCodeCache,
        versions: &i_slint_editor_preview::document_cache::SourceFileVersionMap,
    ) {
        if let Some(snapshot) = Snapshot::capture(compiled, sources, versions, &mut self.assets) {
            self.snapshots.insert(url.clone(), snapshot);
        }
    }

    pub(super) fn record(&mut self, url: &Url, contents: Rc<str>) {
        self.compilation = self.compilation.wrapping_add(1);
        self.timelines.entry(url.clone()).or_default().record(contents, self.compilation);
        self.cap_history_size();
    }

    fn cap_history_size(&mut self) {
        while self
            .timelines
            .values()
            .map(|timeline| timeline.current.min(timeline.expected))
            .sum::<usize>()
            > MAX_UNDO_ENTRIES
        {
            let oldest = self
                .timelines
                .values_mut()
                .filter(|timeline| timeline.current.min(timeline.expected) > 0)
                .max_by_key(|timeline| {
                    self.compilation.wrapping_sub(timeline.entries[0].compilation)
                })
                .unwrap();
            oldest.entries.pop_front();
            oldest.current -= 1;
            oldest.expected -= 1;
        }
    }

    pub(super) fn stage(&mut self, url: &Url, contents: Rc<str>) {
        if let Some(timeline) = self.timelines.get_mut(url)
            && timeline.entries[timeline.current].contents != contents
        {
            timeline.staged = true;
            timeline.expected = timeline.entries.len();
            timeline.entries.push_back(Entry { contents, compilation: self.compilation });
        }
    }

    pub(super) fn cancel(&mut self) {
        for timeline in self.timelines.values_mut() {
            if timeline.staged {
                timeline.entries.pop_back();
                timeline.staged = false;
            }
            timeline.expected = timeline.current;
        }
    }
}

pub(super) fn update_controls(state: &PreviewState) {
    let Some(api) = state.api.upgrade() else { return };
    let timeline = state
        .current_previewed_component
        .as_ref()
        .and_then(|component| state.history.timelines.get(&component.url));
    api.set_has_undo(!edit_pending(state) && timeline.is_some_and(|timeline| timeline.current > 0));
    api.set_has_redo(
        !edit_pending(state)
            && timeline.is_some_and(|timeline| timeline.current + 1 < timeline.entries.len()),
    );
}

pub(super) fn image_open(state: &PreviewState) -> bool {
    state
        .api
        .upgrade()
        .is_some_and(|api| api.get_editor_surface_mode() == ui::EditorSurfaceMode::Image)
}

pub fn setup(api: &ui::Api<'_>) {
    api.on_undo(|| move_cursor(false));
    api.on_redo(|| move_cursor(true));
}

fn move_cursor(redo: bool) {
    PREVIEW_STATE.with_borrow_mut(|state| {
        if image_open(state) || !text_edit_ready(state) {
            return;
        }
        let Some(component) = state.current_component() else { return };
        let format = state.format();
        let Some(timeline) = state.history.timelines.get_mut(&component.url) else { return };
        let Some(target) = timeline.current.checked_add_signed(if redo { 1 } else { -1 }) else {
            return;
        };
        let Some(entry) = timeline.entries.get(target) else { return };
        let current = &timeline.entries[timeline.current].contents;
        let source = i_slint_compiler::diagnostics::SourceFileInner::new(
            SourcePath::from_url(&component.url),
            current.to_string(),
        );
        let end = i_slint_editor_preview::util::text_size_to_lsp_position(
            &std::sync::Arc::new(source),
            (current.len() as u32).into(),
            format,
        );
        let edit = i_slint_editor_preview::editing::create_workspace_edit(
            component.url.clone(),
            None,
            vec![lsp_types::TextEdit {
                range: lsp_types::Range::new(Default::default(), end),
                new_text: entry.contents.to_string(),
            }],
        );
        let fingerprints = [(component.url.clone(), crate::fingerprint(current.as_bytes()))].into();
        timeline.expected = target;
        state.wait_for_documents(std::iter::once(&component.url));
        state
            .to_lsp
            .borrow()
            .as_ref()
            .unwrap()
            .send(&PreviewToLspMessage::SendWorkspaceEdit {
                fingerprints,
                label: Some(if redo { "Redo" } else { "Undo" }.into()),
                edit,
            })
            .unwrap();
    });
}

pub(super) fn edit_pending(state: &super::PreviewState) -> bool {
    !state.pending_documents.is_empty()
}

pub(super) fn text_edit_ready(state: &super::PreviewState) -> bool {
    state.pending_documents.is_empty() && state.loading_state == super::PreviewFutureState::Pending
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_cap_evicts_the_oldest_entry_across_counter_wraparound() {
        let mut history = History { compilation: u64::MAX - 1, ..Default::default() };
        let older_file = Url::parse("file:///older.slint").unwrap();
        let newer_file = Url::parse("file:///newer.slint").unwrap();

        history.record(&older_file, "A1".into());
        history.record(&older_file, "A2".into());
        for revision in 0..=MAX_UNDO_ENTRIES {
            history.record(&newer_file, revision.to_string().into());
        }

        assert_eq!(history.timelines[&older_file].current, 0);
        assert_eq!(history.timelines[&newer_file].current, MAX_UNDO_ENTRIES);
    }
}
