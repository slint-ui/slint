// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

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
//! - Restore can overwrite later work in several files. The warning shows which files and how
//!   old the snapshot is. To undo a whole Restore or a multi-file edit such as extracting a
//!   component, we'd need to remember which changes belonged to the same action.

use super::{Compiled, EditOutcome, PREVIEW_STATE, PostEdit, PreviewState, SourceCodeCache, ui};
use i_slint_compiler::source_path::SourcePath;
use i_slint_live_preview::protocol::PreviewToLspMessage;
use lsp_types::Url;
use slint::ComponentHandle;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::rc::{Rc, Weak};
use std::time::SystemTime;

type RestoreFiles = BTreeMap<Url, i_slint_live_preview::protocol::RestoreFile>;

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
    fn prepare_restore(
        &self,
        project_root: Option<&std::path::Path>,
        sources: &SourceCodeCache,
    ) -> Option<(RestoreFiles, String)> {
        let mut files = BTreeMap::new();
        let mut paths = Vec::new();
        for (url, contents) in &self.files {
            let path = url.to_file_path().ok()?;
            let expected =
                sources.get(url).map(|source| crate::fingerprint(source.code.as_bytes()));
            let display_path =
                project_root.and_then(|root| path.strip_prefix(root).ok()).unwrap_or(&path);
            paths.push(display_path.display().to_string());
            files.insert(
                url.clone(),
                i_slint_live_preview::protocol::RestoreFile {
                    expected,
                    contents: contents.bytes().to_vec(),
                },
            );
        }
        let minutes = self.compiled_at.elapsed().unwrap_or_default().as_secs() / 60;
        let hours = minutes / 60;
        let age = match minutes {
            0 => tr::tr!("Last successful compile was just now"),
            1..60 => tr::tr!(
                "Last successful compile was {} minute ago"
                    | "Last successful compile was {} minutes ago" % minutes,
                minutes
            ),
            _ => tr::tr!(
                "Last successful compile was {} hour ago"
                    | "Last successful compile was {} hours ago" % hours,
                hours
            ),
        };
        Some((files, format!("{age}\n\n• {}", paths.join("\n• "))))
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
    fn matches_expected(&self, contents: &str) -> bool {
        self.entries.get(self.expected).is_some_and(|entry| &*entry.contents == contents)
    }

    fn cancel(&mut self) {
        if self.staged {
            self.entries.pop_back();
            self.staged = false;
        }
        self.expected = self.current;
    }

    fn record(&mut self, contents: Rc<str>, compilation: u64) {
        if self.entries.get(self.current).is_some_and(|entry| entry.contents == contents) {
            self.cancel();
            return;
        }
        if !self.staged && self.current != self.expected && self.matches_expected(&contents) {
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

struct PendingEdit {
    post_edit: PostEdit,
    outcome: Option<EditOutcome>,
}

#[derive(Default)]
pub(super) struct History {
    timelines: HashMap<Url, Timeline>,
    pending_edit: Option<PendingEdit>,
    snapshots: HashMap<Url, Snapshot>,
    assets: HashMap<Url, Weak<[u8]>>,
    restore: Option<(Url, RestoreFiles)>,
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

    pub(super) fn record(&mut self, url: &Url, contents: Rc<str>, compiled: bool) {
        self.compilation = self.compilation.wrapping_add(1);
        let timeline = self.timelines.entry(url.clone()).or_default();
        // After a match, expected points to the confirmed entry. A later compile
        // can still supersede it before the preview is ready.
        if let Some(PendingEdit { outcome, .. }) = &mut self.pending_edit
            && matches!(outcome, None | Some(EditOutcome::Applied))
        {
            *outcome = Some(if !timeline.matches_expected(&contents) {
                EditOutcome::Superseded
            } else if compiled {
                EditOutcome::Applied
            } else {
                EditOutcome::Failed
            });
        }
        timeline.record(contents, self.compilation);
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

    pub(super) fn component_to_show(&self, url: &Url, contents: &str) -> Option<String> {
        let edit = self.pending_edit.as_ref()?;
        let timeline = self.timelines.get(url)?;
        if timeline.staged && timeline.matches_expected(contents) {
            edit.post_edit.component_to_show.clone()
        } else {
            None
        }
    }

    pub(super) fn stage(&mut self, url: &Url, contents: Rc<str>, post_edit: PostEdit) {
        if let Some(timeline) = self.timelines.get_mut(url)
            && timeline.entries[timeline.current].contents != contents
        {
            timeline.staged = true;
            self.pending_edit = Some(PendingEdit { post_edit, outcome: None });
            timeline.expected = timeline.entries.len();
            timeline.entries.push_back(Entry { contents, compilation: self.compilation });
        }
    }

    pub(super) fn cancel(&mut self) {
        if let Some(PendingEdit { outcome, .. }) = &mut self.pending_edit {
            *outcome = Some(EditOutcome::Failed);
        }
        for timeline in self.timelines.values_mut() {
            timeline.cancel();
        }
    }

    pub(super) fn reset(&mut self) {
        self.cancel();
        *self = Self { pending_edit: self.pending_edit.take(), ..Self::default() };
    }
}

pub(super) fn finish_edit() {
    // The callback can change the selection, which borrows the preview state again.
    let completion = PREVIEW_STATE
        .with_borrow_mut(|state| state.history.pending_edit.take_if(|edit| edit.outcome.is_some()));
    if let Some(PendingEdit { post_edit, outcome: Some(outcome) }) = completion
        && let Some(callback) = post_edit.callback
    {
        callback(outcome);
    }
}

pub(super) fn update_controls(state: &PreviewState) {
    let Some(api) = state.api.upgrade() else { return };
    let timeline = state
        .current_previewed_component
        .as_ref()
        .and_then(|component| state.history.timelines.get(&component.url));
    if let Some(editor) = &state.editor_ui {
        editor.global::<ui::Diagnostics>().set_workspace_edit_pending(edit_pending(state));
    }
    api.set_has_restore(
        !edit_pending(state)
            && state
                .current_component()
                .is_some_and(|component| state.history.snapshots.contains_key(&component.url)),
    );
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
    api.on_request_restore(request_restore);
    api.on_finish_restore(finish_restore);
    api.on_undo(|| move_cursor(false));
    api.on_redo(|| move_cursor(true));
}

fn request_restore() {
    PREVIEW_STATE.with_borrow_mut(|state| {
        if image_open(state) || !text_edit_ready(state) {
            return;
        }
        let Some(component) = state.current_component() else { return };
        let Some(snapshot) = state.history.snapshots.get(&component.url) else { return };
        let project_root =
            state.current_project_root.as_ref().and_then(|root| root.to_file_path().ok());
        let Some((files, warning)) =
            snapshot.prepare_restore(project_root.as_deref(), &state.source_code)
        else {
            return;
        };
        state.history.restore = Some((component.url, files));
        if let Some(api) = state.api.upgrade() {
            api.set_restore_warning(warning.into());
        }
    });
}

fn finish_restore(confirmed: bool) {
    PREVIEW_STATE.with_borrow_mut(|state| {
        let Some((url, files)) = state.history.restore.take() else { return };
        if let Some(api) = state.api.upgrade() {
            api.set_restore_warning(Default::default());
        }
        if !confirmed
            || image_open(state)
            || !text_edit_ready(state)
            || state.current_component().is_none_or(|component| component.url != url)
        {
            return;
        }
        let changed = files
            .iter()
            .filter(|(_, file)| file.expected != Some(crate::fingerprint(&file.contents)))
            .map(|(url, _)| url);
        state.wait_for_documents(changed);
        state
            .to_lsp
            .borrow()
            .as_ref()
            .unwrap()
            .send(&PreviewToLspMessage::RestoreFiles { files })
            .unwrap();
    })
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
    use crate::preview::tests::{apply_availability_test_source, availability_test_editor};

    #[test]
    fn history_cap_evicts_the_oldest_entry_across_counter_wraparound() {
        let mut history = History { compilation: u64::MAX - 1, ..Default::default() };
        let older_file = Url::parse("file:///older.slint").unwrap();
        let newer_file = Url::parse("file:///newer.slint").unwrap();

        history.record(&older_file, "A1".into(), true);
        history.record(&older_file, "A2".into(), true);
        for revision in 0..=MAX_UNDO_ENTRIES {
            history.record(&newer_file, revision.to_string().into(), true);
        }

        assert_eq!(history.timelines[&older_file].current, 0);
        assert_eq!(history.timelines[&newer_file].current, MAX_UNDO_ENTRIES);
    }

    #[test]
    fn cancel_drops_the_prepared_restore_and_keeps_the_snapshot() {
        let editor = availability_test_editor();
        apply_availability_test_source(&editor, "export component Main inherits Window {}", true);
        let api = editor.global::<ui::Api>();
        setup(&api);
        api.invoke_request_restore();
        assert!(!api.get_restore_warning().is_empty());

        i_slint_backend_testing::ElementHandle::find_by_accessible_label(&editor, "Cancel")
            .next()
            .unwrap()
            .invoke_accessible_default_action();

        assert!(api.get_restore_warning().is_empty());
        PREVIEW_STATE.with_borrow(|state| assert!(state.history.restore.is_none()));
        api.invoke_request_restore();
        assert!(!api.get_restore_warning().is_empty());
    }
}
