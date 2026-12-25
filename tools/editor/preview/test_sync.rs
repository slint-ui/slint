// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

//! Opt-in synchronization for tests whose next action requires an installed source revision.
//! The system-testing transport exposes accessibility, not the preview's document cache.

use std::collections::BTreeMap;

#[derive(serde::Deserialize)]
struct Request {
    id: u64,
    sources: BTreeMap<lsp_types::Url, String>,
}

// A host can fail without reporting any new contents to the preview.
pub(crate) fn drop_requested_workspace_edit() -> bool {
    std::env::var_os("SLINT_EDITOR_TEST_SYNC").is_some_and(|directory| {
        std::fs::remove_file(std::path::Path::new(&directory).join("drop-next-edit")).is_ok()
    })
}

fn response(request: &Request) -> serde_json::Value {
    super::PREVIEW_STATE.with_borrow(|state| {
        let busy = state.catalog_pending
            || super::workspace_edit::edit_pending(state)
            || !matches!(state.loading_state, super::PreviewFutureState::Pending);
        let model = state.model();
        let mismatches: Vec<_> = request
            .sources
            .iter()
            .filter_map(|(url, expected)| {
                let path = i_slint_compiler::source_path::SourcePath::from_url(url);
                let matches = model.as_ref().is_some_and(|model| {
                    if path
                        .as_native_path()
                        .is_some_and(i_slint_compiler::project_file::is_project_file)
                    {
                        state
                            .source_code
                            .get(url)
                            .is_some_and(|entry| entry.code.as_ref() == expected)
                    } else {
                        model.document_syntax(&path).is_some_and(|node| {
                            node.source_file.source() == Some(expected.as_str())
                        })
                    }
                });
                (!matches).then_some(url)
            })
            .collect();
        serde_json::json!({
            "id": request.id,
            "ready": !busy && mismatches.is_empty(),
            "busy": busy,
            "mismatches": mismatches,
        })
    })
}

pub(super) fn initialize() {
    let Some(directory) = std::env::var_os("SLINT_EDITOR_TEST_SYNC") else { return };
    let directory = std::path::PathBuf::from(directory);
    thread_local! {
        static TIMER: slint::Timer = slint::Timer::default();
    }
    TIMER.with(|timer| {
        timer.start(slint::TimerMode::Repeated, std::time::Duration::from_millis(20), move || {
            let Ok(bytes) = std::fs::read(directory.join("request.json")) else { return };
            let Ok(request) = serde_json::from_slice::<Request>(&bytes) else { return };
            write_response(&directory, &response(&request));
        });
    });
}

fn write_response(directory: &std::path::Path, response: &serde_json::Value) {
    let temporary = directory.join("response.tmp");
    if std::fs::write(&temporary, response.to_string()).is_ok() {
        let _ = std::fs::rename(temporary, directory.join("response.json"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waits_for_installed_source_and_pending_work() {
        use super::super::{PREVIEW_STATE, PreviewFutureState, PreviewState};
        use i_slint_editor_preview::test::{
            compile_test_with_sources, main_test_file_name, recompile_test_with_sources,
        };
        let url = main_test_file_name().to_url().unwrap();
        let old = "export component Test inherits Window { width: 100px; }";
        let new = "export component Test inherits Window { width: 200px; }";
        let old_cache =
            compile_test_with_sources("fluent", [(url.clone(), old.into())].into(), false);
        let new_cache = recompile_test_with_sources(
            "fluent",
            [(url.clone(), new.into())].into(),
            false,
            i_slint_compiler::ExperimentalFeatures::default(),
        );
        let request = Request { id: 42, sources: [(url.clone(), new.into())].into() };
        PREVIEW_STATE.with_borrow_mut(|state| {
            *state = PreviewState::default();
            state.model = Some(super::super::Model::local(std::rc::Rc::new(old_cache)));
        });
        assert_eq!(response(&request)["ready"], false);
        PREVIEW_STATE.with_borrow_mut(|state| {
            state.model = Some(super::super::Model::local(std::rc::Rc::new(new_cache)));
            state.loading_state = PreviewFutureState::Loading;
        });
        assert_eq!(response(&request)["ready"], false);
        PREVIEW_STATE.with_borrow_mut(|state| {
            state.loading_state = PreviewFutureState::Pending;
            state.catalog_pending = true;
        });
        assert_eq!(response(&request)["ready"], false);
        PREVIEW_STATE.with_borrow_mut(|state| {
            state.catalog_pending = false;
            state.pending_documents.insert(url.clone());
        });
        assert_eq!(response(&request)["ready"], false);
        PREVIEW_STATE.with_borrow_mut(|state| {
            state.pending_documents.clear();
        });
        assert_eq!(response(&request)["ready"], true);
        assert_eq!(response(&request)["id"], 42);
        PREVIEW_STATE.with_borrow_mut(|state| *state = PreviewState::default());
    }
}
