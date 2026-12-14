// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

//! A trial runs against one preview. Only the host can commit the resulting edit to disk.

use super::{CompilationResult, PREVIEW_STATE, SourceCodeCache, document_cache, undo_redo};
use i_slint_compiler::{diagnostics::BuildDiagnostics, source_path::SourcePath};
use i_slint_editor_preview::{DocumentCache, editing::text_edit};
use i_slint_live_preview::protocol::PreviewToLspMessage;
use lsp_types::{Url, WorkspaceEdit};
use std::{
    collections::{BTreeMap, HashMap},
    rc::Rc,
    sync::{Arc, Weak},
};

/// Returns whether validation started or the edit was sent immediately.
/// The callback reports submission to the host, which still checks the source fingerprints.
pub(super) fn submit(
    label: String,
    edit: WorkspaceEdit,
    completed: impl FnOnce(bool) + 'static,
) -> bool {
    validate(edit, Trial::Commit, move |valid, edit| {
        let sent = valid == Some(true) && send_workspace_edit(label, edit, false);
        completed(sent);
        sent
    })
}

pub(super) enum Trial {
    Commit,
    DropHint(Weak<()>),
}

// Only a compiler verdict can be cached. A cancelled trial has no verdict.
pub(super) fn validate(
    edit: WorkspaceEdit,
    trial: Trial,
    completed: impl FnOnce(Option<bool>, WorkspaceEdit) -> bool + 'static,
) -> bool {
    let Some(model) = document_cache() else { return completed(None, edit) };
    let (ready, worker, project_generation) = PREVIEW_STATE.with_borrow(|state| {
        let worker =
            state.model_worker.as_ref().filter(|worker| worker.revision == state.input_revision);
        (undo_redo::text_edit_ready(state), worker.cloned(), state.project_generation)
    });
    if !ready {
        return completed(None, edit);
    }
    let Some(worker) = worker else {
        return completed(Some(compiles(&model, &edit)), edit);
    };
    // The worker's catalog can contain additional documents. Apply the edit to the
    // same sources the UI uses for the host's fingerprint check.
    let Ok(changes) = text_edit::apply_workspace_edit(&model, &edit) else {
        return completed(Some(false), edit);
    };
    let committing = matches!(trial, Trial::Commit);
    if committing {
        // A second commit would otherwise validate against the same source while we wait.
        PREVIEW_STATE.with_borrow_mut(|state| {
            state.validating_edit = true;
            undo_redo::update_controls(state);
        });
    }
    let response = worker.request(move |model| {
        if let Trial::DropHint(ticket) = trial
            && ticket.strong_count() == 0
        {
            return None;
        }
        Some(check_changes(model, changes) != CompilationResult::ChangeFails)
    });
    let requested = Rc::downgrade(&model);
    slint::spawn_local(async move {
        let verdict = response.await;
        let current = PREVIEW_STATE.with_borrow_mut(|state| {
            if state.project_generation != project_generation {
                return None;
            }
            if committing {
                state.validating_edit = false;
            }
            if state.input_revision != worker.revision || !undo_redo::text_edit_ready(state) {
                return None;
            }
            super::document_cache_from(state)
                .filter(|model| requested.ptr_eq(&Rc::downgrade(model)))
        });
        let valid =
            current.and_then(|model| verdict.unwrap_or_else(|_| Some(compiles(&model, &edit))));
        completed(valid, edit);
        if committing {
            PREVIEW_STATE.with_borrow(undo_redo::update_controls);
        }
    })
    .unwrap();
    true
}

fn compiles(model: &DocumentCache, edit: &WorkspaceEdit) -> bool {
    check(model, edit) != CompilationResult::ChangeFails
}

pub(super) fn send_workspace_edit(label: String, edit: WorkspaceEdit, test_edit: bool) -> bool {
    let Some(document_cache) = document_cache() else {
        return false;
    };
    send_workspace_edit_with_cache(&document_cache, label, edit, test_edit)
}

pub(super) fn send_workspace_edit_with_cache(
    document_cache: &DocumentCache,
    label: String,
    edit: WorkspaceEdit,
    test_edit: bool,
) -> bool {
    let mut fingerprints = BTreeMap::new();
    let result = PREVIEW_STATE.with_borrow(|state| {
        let mut sources = HashMap::new();
        for (document, _) in text_edit::EditIterator::new(&edit) {
            let url = document.uri;
            if sources.contains_key(&url) {
                continue;
            }
            let source = source_file(document_cache, &state.source_code, &url)?;
            fingerprints.insert(url.clone(), crate::fingerprint(source.source()?.as_bytes()));
            sources.insert(url, source);
        }
        text_edit::apply_workspace_edit_with_source(&edit, document_cache.format, |url| {
            sources.get(url).cloned()
        })
        .ok()
    });
    let Some(result) = result else { return false };
    if result.is_empty() {
        return false;
    }
    let proposed = PREVIEW_STATE.with_borrow(|state| {
        let url = state.current_component()?.url;
        let edited = result.iter().find(|edited| edited.url == url)?;
        Some((url, Arc::<str>::from(edited.contents.as_str())))
    });
    let documents: Vec<_> = result.iter().map(|edited| edited.url.clone()).collect();

    if test_edit && check_changes(document_cache, result) == CompilationResult::ChangeFails {
        return false;
    }

    PREVIEW_STATE.with_borrow_mut(|preview_state| {
        if !undo_redo::text_edit_ready(preview_state) {
            tracing::debug!(%label, "Preview: waiting for current source before editing");
            return false;
        }
        if let Some((url, contents)) = proposed {
            preview_state.history.stage(&url, contents);
        }
        preview_state.wait_for_documents(documents.iter());
        preview_state
            .to_lsp
            .borrow()
            .as_ref()
            .unwrap()
            .send(&PreviewToLspMessage::SendWorkspaceEdit {
                label: Some(label),
                edit,
                fingerprints,
            })
            .unwrap();
        true
    })
}

pub(super) fn source_file(
    document_cache: &DocumentCache,
    source_code: &SourceCodeCache,
    url: &Url,
) -> Option<i_slint_compiler::diagnostics::SourceFile> {
    let path = SourcePath::from_url(url);
    if path.as_native_path().is_some_and(i_slint_compiler::project_file::is_project_file) {
        let source = source_code.get(url)?;
        Some(std::sync::Arc::new(i_slint_compiler::diagnostics::SourceFileInner::new(
            path,
            source.code.to_string(),
        )))
    } else {
        Some(document_cache.get_document(url)?.node.as_ref()?.source_file.clone())
    }
}

pub(super) fn check(model: &DocumentCache, edit: &WorkspaceEdit) -> CompilationResult {
    match text_edit::apply_workspace_edit(model, edit) {
        Ok(changes) => check_changes(model, changes),
        Err(_) => CompilationResult::ChangeFails,
    }
}

pub(super) fn check_changes(
    model: &DocumentCache,
    changes: Vec<text_edit::EditedText>,
) -> CompilationResult {
    if changes.is_empty() {
        return CompilationResult::NoChange;
    }

    let mut snapshot = model.snapshot().expect("The preview has finished loading");
    let mut diagnostics = BuildDiagnostics::default();
    for change in changes {
        // TODO: Include project files once DocumentCache can apply them during a trial.
        if SourcePath::from_url(&change.url)
            .as_native_path()
            .is_some_and(i_slint_compiler::project_file::is_project_file)
        {
            continue;
        }
        // Earlier files can refer to changes that haven't been applied yet.
        diagnostics = BuildDiagnostics::default();
        let _ = i_slint_editor_preview::util::poll_once(snapshot.load_url(
            &change.url,
            None,
            change.contents,
            &mut diagnostics,
        ));
    }
    if diagnostics.has_errors() {
        CompilationResult::ChangeFails
    } else {
        CompilationResult::ChangeCompiles
    }
}
