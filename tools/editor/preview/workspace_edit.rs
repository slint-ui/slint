// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

//! Validate and send workspace edits and track the documents that the preview expects back.

use super::{PREVIEW_STATE, PreviewState, SourceCodeCache, project_file, undo_redo};
use i_slint_compiler::diagnostics::{BuildDiagnostics, SourceFile};
use i_slint_compiler::object_tree::ElementLocation;
use i_slint_compiler::source_path::SourcePath;
use i_slint_editor_preview::{DocumentCache, editing::text_edit};
use i_slint_live_preview::protocol::PreviewToLspMessage;
use lsp_types::Url;
use std::collections::{BTreeMap, btree_map::Entry};
use std::rc::Rc;
use std::sync::Arc;

pub(super) const WORKSPACE_EDIT_TIMEOUT_MS: u64 = 5_000;

#[derive(Debug, Clone, Eq, PartialEq)]
pub(super) enum CompilationResult {
    ChangeCompiles,
    ChangeFails,
    NoChange,
}

pub(super) fn source_file(
    document_cache: &i_slint_editor_preview::DocumentCache,
    source_code: &SourceCodeCache,
    url: &lsp_types::Url,
) -> Option<SourceFile> {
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

pub(super) enum EditOutcome {
    Applied,
    Superseded,
    Failed,
}

pub(super) type EditCallback = Box<dyn FnOnce(EditOutcome)>;

#[derive(Default)]
pub(super) struct PostEdit {
    /// Select this component before compiling the expected source.
    pub(super) component_to_show: Option<String>,
    /// Run once the preview has processed the edit or the edit fails.
    pub(super) callback: Option<EditCallback>,
}

pub(super) fn send(label: String, edit: lsp_types::WorkspaceEdit, test_edit: bool) -> bool {
    send_with_post_edit(label, edit, test_edit, PostEdit::default())
}

struct Submission {
    message: PreviewToLspMessage,
    documents: Vec<Url>,
    proposed: Option<(Url, Arc<str>)>,
}

fn prepare(
    document_cache: &i_slint_editor_preview::DocumentCache,
    source_code: &SourceCodeCache,
    previewed: Option<&Url>,
    label: String,
    edit: lsp_types::WorkspaceEdit,
    test_edit: bool,
) -> Option<Submission> {
    let sources = edit_sources(document_cache, source_code, &edit)?;
    // Even without a trial compilation, history needs the expected text and we
    // must only wait for documents whose contents actually change.
    let edited_text =
        text_edit::apply_workspace_edit_with_source(&edit, document_cache.format, |url| {
            sources.get(url).cloned()
        })
        .ok()?;
    if edited_text.is_empty() {
        return None;
    }
    let fingerprints = fingerprints(sources)?;
    let documents = edited_text.iter().map(|edited| edited.url.clone()).collect();
    let proposed = edited_text
        .iter()
        .find(|edited| Some(&edited.url) == previewed)
        .map(|edited| (edited.url.clone(), Arc::from(edited.contents.as_str())));
    if test_edit
        && edited_text_compiles(document_cache, edited_text, previewed)
            == CompilationResult::ChangeFails
    {
        return None;
    }
    Some(Submission {
        message: PreviewToLspMessage::SendWorkspaceEdit { label: Some(label), edit, fingerprints },
        documents,
        proposed,
    })
}

pub(super) fn send_with_post_edit(
    label: String,
    edit: lsp_types::WorkspaceEdit,
    test_edit: bool,
    post_edit: PostEdit,
) -> bool {
    send_with_callback(label, edit, test_edit, post_edit, |_| {})
}

pub(super) fn send_with_callback(
    label: String,
    edit: lsp_types::WorkspaceEdit,
    test_edit: bool,
    post_edit: PostEdit,
    submitted: impl FnOnce(bool) + 'static,
) -> bool {
    let sources = PREVIEW_STATE.with_borrow(|state| {
        text_edit::EditIterator::new(&edit)
            .filter_map(|(document, _)| {
                let source = state.source_code.get(&document.uri)?;
                Some((document.uri, source.clone()))
            })
            .collect()
    });
    submit(
        move |cache, previewed| {
            let submission = prepare(cache, &sources, previewed, label, edit, test_edit)
                .ok_or(Rejection::Invalid)?;
            Ok((submission, ()))
        },
        move |_| post_edit,
        submitted,
    )
}

pub(super) enum Rejection {
    Invalid,
    Unchanged,
}

pub(super) fn send_properties(
    label: String,
    build: impl FnOnce(&DocumentCache) -> Result<lsp_types::WorkspaceEdit, Rejection> + Send + 'static,
    submitted: impl FnOnce(bool) + 'static,
) -> bool {
    submit(
        move |cache, previewed| {
            let edit = build(cache)?;
            let submission = prepare(cache, &SourceCodeCache::new(), previewed, label, edit, true)
                .ok_or(Rejection::Invalid)?;
            Ok((submission, ()))
        },
        |_| PostEdit::default(),
        submitted,
    )
}

pub(super) fn send_drop(
    label: String,
    build: impl FnOnce(&DocumentCache) -> Option<(lsp_types::WorkspaceEdit, ElementLocation)>
    + Send
    + 'static,
    post_edit: impl FnOnce(Option<ElementLocation>) -> PostEdit + 'static,
) -> bool {
    submit(
        move |cache, previewed| {
            let (edit, inserted) = build(cache).ok_or(Rejection::Invalid)?;
            let submission = prepare(cache, &SourceCodeCache::new(), previewed, label, edit, true)
                .ok_or(Rejection::Invalid)?;
            Ok((submission, inserted))
        },
        post_edit,
        |_| {},
    )
}

/// Returns whether validation started or an immediate result succeeded.
/// The host checks the source fingerprints again before applying the edit.
fn submit<T: Send + 'static>(
    prepare: impl FnOnce(&DocumentCache, Option<&Url>) -> Result<(Submission, T), Rejection>
    + Send
    + 'static,
    post_edit: impl FnOnce(Option<T>) -> PostEdit + 'static,
    submitted: impl FnOnce(bool) + 'static,
) -> bool {
    let request = PREVIEW_STATE.with_borrow_mut(|state| {
        if !text_edit_ready(state) {
            return None;
        }
        let model = state.model()?;
        state.validating_edit = true;
        undo_redo::update_controls(state);
        Some((model, state.previewed_document(), state.project_generation, state.input_revision))
    });
    let Some((model, previewed, project, revision)) = request else {
        post_edit(None);
        submitted(false);
        return false;
    };
    let model_revision = model.revision();
    let mut response = model.request(move |cache| prepare(cache, previewed.as_ref()));
    let finish = move |result: Result<(Submission, T), Rejection>| {
        let Some((same_model, current)) = PREVIEW_STATE.with_borrow_mut(|state| {
            if state.project_generation != project {
                return None;
            }
            state.validating_edit = false;
            let same_model =
                state.model().is_some_and(|active| active.revision() == model_revision);
            Some((
                same_model,
                same_model && state.input_revision == revision && text_edit_ready(state),
            ))
        }) else {
            return false;
        };
        if current && let Ok((submission, value)) = result {
            send_to_host(submission, post_edit(Some(value)));
            submitted(true);
            return true;
        }
        PREVIEW_STATE.with_borrow(undo_redo::update_controls);
        if let Some(callback) = post_edit(None).callback {
            callback(EditOutcome::Failed);
        }
        if same_model {
            submitted(false);
        }
        current && matches!(result, Err(Rejection::Unchanged))
    };
    if let Ok(result) = response.try_recv() {
        return finish(result);
    }
    slint::spawn_local(async move {
        finish(response.await.unwrap_or(Err(Rejection::Invalid)));
    })
    .unwrap();
    true
}

/// Only edits to the previewed file enter its history and support post-edit actions.
fn send_to_host(submission: Submission, post_edit: PostEdit) {
    let Submission { message, documents, proposed } = submission;
    PREVIEW_STATE.with_borrow_mut(|preview_state| {
        if let Some((url, contents)) = proposed {
            preview_state.history.stage(&url, contents, post_edit);
        } else if post_edit.callback.is_some() || post_edit.component_to_show.is_some() {
            tracing::warn!(
                preview = ?preview_state.previewed_document(),
                ?documents,
                "Skipping post-edit actions because the edit doesn't touch the previewed file"
            );
        }
        preview_state.wait_for_documents(documents.iter());
        preview_state.to_lsp.borrow().as_ref().unwrap().send(&message).unwrap();
    });
}

fn edit_sources(
    document_cache: &i_slint_editor_preview::DocumentCache,
    source_code: &SourceCodeCache,
    edit: &lsp_types::WorkspaceEdit,
) -> Option<BTreeMap<Url, SourceFile>> {
    let mut sources = BTreeMap::new();
    for (document, _) in text_edit::EditIterator::new(edit) {
        if let Entry::Vacant(entry) = sources.entry(document.uri) {
            let source = source_file(document_cache, source_code, entry.key())?;
            entry.insert(source);
        }
    }
    Some(sources)
}

fn fingerprints(sources: BTreeMap<Url, SourceFile>) -> Option<BTreeMap<Url, u64>> {
    sources
        .into_iter()
        .map(|(url, source)| Some((url, crate::fingerprint(source.source()?.as_bytes()))))
        .collect()
}

pub(super) fn compiles(
    document_cache: &i_slint_editor_preview::DocumentCache,
    workspace_edit: &lsp_types::WorkspaceEdit,
    previewed: Option<&Url>,
) -> CompilationResult {
    let Ok(result) = text_edit::apply_workspace_edit(document_cache, workspace_edit) else {
        return CompilationResult::ChangeFails;
    };
    edited_text_compiles(document_cache, result, previewed)
}

fn source_text(
    document_cache: &i_slint_editor_preview::DocumentCache,
    path: &SourcePath,
) -> Option<String> {
    let node = document_cache.get_document_by_path(path)?.node.as_ref()?;
    Some(node.source_file.source()?.to_string())
}

fn compiles_with_all_passes(
    document_cache: i_slint_editor_preview::DocumentCache,
    root: &Url,
) -> bool {
    let root = SourcePath::from_url(root);
    let Some(source) = source_text(&document_cache, &root) else {
        return true;
    };
    let mut config = document_cache.compiler_configuration().compiler_config;
    config.open_import_callback = Some(Rc::new(move |path| {
        let source = source_text(&document_cache, &path).map(Ok);
        Box::pin(async move { source })
    }));
    i_slint_editor_preview::util::poll_once(i_slint_compiler::load_root_file(
        &root,
        source,
        BuildDiagnostics::default(),
        config,
        false,
    ))
    .is_none_or(|(diagnostics, ..)| !diagnostics.has_errors())
}

fn edited_text_compiles(
    document_cache: &i_slint_editor_preview::DocumentCache,
    mut result: Vec<text_edit::EditedText>,
    previewed: Option<&Url>,
) -> CompilationResult {
    if result.is_empty() {
        return CompilationResult::NoChange;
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

    for text_edit::EditedText { url, contents } in result {
        diag = BuildDiagnostics::default(); // reset errors that might be due to missing changes elsewhere

        let _ = i_slint_editor_preview::util::poll_once(
            document_cache.load_url(&url, None, contents, &mut diag),
        );
    }

    if diag.has_errors()
        || previewed.is_some_and(|root| !compiles_with_all_passes(document_cache, root))
    {
        CompilationResult::ChangeFails
    } else {
        CompilationResult::ChangeCompiles
    }
}

pub(super) fn is_pending() -> bool {
    PREVIEW_STATE.with_borrow(edit_pending)
}

pub(super) fn send_file_edit(operation: lsp_types::ResourceOp) -> Result<(), String> {
    send_file_operations(vec![lsp_types::DocumentChangeOperation::Op(operation)])
}

pub(super) fn send_file_operations(
    operations: Vec<lsp_types::DocumentChangeOperation>,
) -> Result<(), String> {
    PREVIEW_STATE.with_borrow(|state| {
        if edit_pending(state) {
            return Err(tr::tr!("Wait for the pending edit to finish"));
        }
        let edit = lsp_types::WorkspaceEdit {
            document_changes: Some(lsp_types::DocumentChanges::Operations(operations)),
            ..Default::default()
        };
        state
            .to_lsp
            .borrow()
            .as_ref()
            .ok_or_else(|| tr::tr!("No editor available"))?
            .send(&PreviewToLspMessage::SendWorkspaceEdit {
                label: None,
                edit,
                fingerprints: Default::default(),
            })
            .map_err(|error| error.to_string())
    })
}

pub(super) fn edit_pending(state: &PreviewState) -> bool {
    state.validating_edit || !state.pending_documents.is_empty()
}

pub(super) fn text_edit_ready(state: &PreviewState) -> bool {
    !edit_pending(state) && state.loading_state == super::PreviewFutureState::Pending
}

impl PreviewState {
    pub(super) fn received_document(&mut self, url: &Url) -> bool {
        if !self.pending_documents.remove(url) {
            return false;
        }
        if self.pending_documents.is_empty() {
            self.workspace_edit_timeout.stop();
        } else {
            self.workspace_edit_timeout.restart();
        }
        undo_redo::update_controls(self);
        true
    }

    pub(super) fn wait_for_documents<'a>(&mut self, documents: impl Iterator<Item = &'a Url>) {
        self.pending_documents.extend(documents.cloned());
        undo_redo::update_controls(self);
        self.workspace_edit_timeout.start(
            slint::TimerMode::SingleShot,
            std::time::Duration::from_millis(WORKSPACE_EDIT_TIMEOUT_MS),
            || {
                PREVIEW_STATE.with_borrow_mut(|state| {
                    project_file::setup_timed_out(state);
                    state.pending_documents.clear();
                    state.history.cancel();
                    undo_redo::update_controls(state);
                });
                undo_redo::finish_edit();
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use i_slint_compiler::parser::{TextRange, TextSize};
    use i_slint_editor_preview::{editing::text_edit, test, util};
    use std::collections::HashMap;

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

export component Entry inherits Main { } // 582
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

    /// Only one edit can validate at a time.
    /// A source update before submission cancels it and releases the editor for the next edit.
    #[test]
    fn source_change_during_validation_rejects_the_edit() {
        use crate::preview::{Model, PREVIEW_STATE};
        use std::{cell::Cell, rc::Rc};

        let (cache, edit) = workspace_edit_setup(vec![(194, 194, "foo := ")]);
        PREVIEW_STATE.with_borrow_mut(|state| state.model = Some(Model::local(Rc::new(cache))));
        let submitted = Rc::new(Cell::new(None));
        let result = submitted.clone();
        let accepted = super::send_properties(
            "Rename".into(),
            move |_| {
                // A local model runs this closure on the test thread.
                assert!(super::is_pending());
                assert!(!super::send("Second edit".into(), edit.clone(), true));
                PREVIEW_STATE.with_borrow_mut(|state| state.input_revision += 1);
                Ok(edit)
            },
            move |sent| result.set(Some(sent)),
        );
        assert!(!accepted);
        assert_eq!(submitted.get(), Some(false));
        assert!(!super::is_pending());
        PREVIEW_STATE.with_borrow_mut(|state| *state = Default::default());
    }

    #[test]
    fn workspace_edit_trial_compilation_filters_project_files_after_detecting_no_change() {
        use super::CompilationResult;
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
            assert_eq!(super::edited_text_compiles(&document_cache, edits, None), expected);
        }
    }

    /// The trial compilation rejects edits whose errors only the passes after the import passes report.
    /// An edit that only causes a warning still compiles.
    #[test]
    fn workspace_edit_trial_compilation_runs_all_passes() {
        use super::CompilationResult;
        let (document_cache, _) = workspace_edit_setup(Vec::new());
        let url = test::main_test_file_name().to_url().unwrap();
        for (body, expected) in [
            ("VerticalLayout { Text { y: 5px; } }", CompilationResult::ChangeFails),
            ("VerticalLayout { Text { x: 5px; } }", CompilationResult::ChangeCompiles),
            (
                "r := Rectangle { width: r.height; height: r.width; }",
                CompilationResult::ChangeFails,
            ),
            ("Rectangle { row: 1; }", CompilationResult::ChangeFails),
        ] {
            let contents = format!("export component Main inherits Window {{ {body} }}");
            let edits = vec![text_edit::EditedText { url: url.clone(), contents }];
            let result = super::edited_text_compiles(&document_cache, edits, Some(&url));
            assert_eq!(result, expected, "{body}");
        }
    }

    /// The trial compilation compiles the previewed file,
    /// so it rejects an edit to an imported file that breaks the previewed one.
    #[test]
    fn workspace_edit_trial_compilation_checks_previewed_file() {
        use super::CompilationResult;
        let main_url = test::main_test_file_name().to_url().unwrap();
        let child_url = test::test_file_name("child.slint").to_url().unwrap();
        let main = r#"import { Child } from "child.slint";
export component Main inherits Window { Child { size: self.width; } }"#;
        let child = |binding: &str| {
            format!("export component Child {{ in property <length> size; {binding} }}")
        };
        let document_cache = test::compile_test_with_sources(
            "fluent",
            HashMap::from([(main_url.clone(), main.to_string()), (child_url.clone(), child(""))]),
            false,
        );
        for (binding, expected) in [
            ("width: root.size;", CompilationResult::ChangeFails),
            ("height: root.size;", CompilationResult::ChangeCompiles),
        ] {
            let edits =
                vec![text_edit::EditedText { url: child_url.clone(), contents: child(binding) }];
            let result = super::edited_text_compiles(&document_cache, edits, Some(&main_url));
            assert_eq!(result, expected, "{binding}");
        }
    }

    #[test]
    fn test_workspace_edit_compiles_ok() {
        let (document_cache, workspace_edit) = workspace_edit_setup(vec![(194, 194, "foo := ")]);

        assert_eq!(
            super::compiles(&document_cache, &workspace_edit, None),
            super::CompilationResult::ChangeCompiles
        );
    }

    #[test]
    fn test_workspace_edit_compiles_parse_fails() {
        let (document_cache, workspace_edit) = workspace_edit_setup(vec![(194, 194, "FOOBAR ")]);

        assert_eq!(
            super::compiles(&document_cache, &workspace_edit, None),
            super::CompilationResult::ChangeFails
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
            super::compiles(&document_cache, &workspace_edit, None),
            super::CompilationResult::ChangeFails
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
            super::compiles(&document_cache, &workspace_edit, None),
            super::CompilationResult::ChangeFails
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
            super::compiles(&document_cache, &workspace_edit, None),
            super::CompilationResult::ChangeCompiles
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
            super::compiles(&document_cache, &workspace_edit, None),
            super::CompilationResult::ChangeCompiles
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
            super::compiles(&document_cache, &workspace_edit, None),
            super::CompilationResult::ChangeCompiles
        );
    }

    #[test]
    fn test_workspace_edit_compiles_edit_button_text_ok() {
        let (document_cache, workspace_edit) = workspace_edit_setup(vec![(409, 417, "xxx")]);

        assert_eq!(
            super::compiles(&document_cache, &workspace_edit, None),
            super::CompilationResult::ChangeCompiles
        );
    }
}
