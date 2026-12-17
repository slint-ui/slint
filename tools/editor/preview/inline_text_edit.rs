// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

use super::*;
use i_slint_compiler::parser::{SyntaxKind, SyntaxToken};

pub(super) struct Session {
    pub(super) target: ElementSelection,
    initial_text: SharedString,
    original_color: slint::Brush,
    submitted: bool,
}

impl Session {
    pub(super) fn masks(&self, id: &ElementProperty) -> bool {
        masked_properties(&self.target).contains(id)
    }
}

struct Target {
    selection: ElementSelection,
    text: SharedString,
    color: slint::Brush,
    scale: f32,
}

pub(super) fn setup(editor: &ui::EditorUi) {
    let global = editor.global::<ui::InlineTextEdit>();
    global.on_begin(begin);
    global.on_commit(commit);
}

fn source_text_literal(node: &ElementRcNode) -> Option<SyntaxToken> {
    node.with_element_node(|element| {
        if element.QualifiedName()?.text().to_string().trim() != "Text" {
            return None;
        }
        let binding = element.Binding().find(|binding| {
            binding.child_text(SyntaxKind::Identifier).as_deref() == Some("text")
        })?;
        let expression = binding.BindingExpression().Expression()?;
        if let Some(translation) = expression.AtTr() {
            translation.child_token(SyntaxKind::StringLiteral)
        } else {
            expression.child_token(SyntaxKind::StringLiteral)
        }
    })
}

/// The properties that hide the original text while editing it.
fn masked_properties(selection: &ElementSelection) -> [ElementProperty; 2] {
    ["color", "stroke"].map(|name| selection.location.property(name))
}

fn source_target(selection: &ElementSelection) -> Option<(ElementRcNode, SharedString)> {
    let node = selection.as_element_node()?;
    let literal = source_text_literal(&node)?;
    let text = i_slint_compiler::literals::unescape_string(literal.text())?;
    Some((node, text.as_str().into()))
}

pub(super) fn reseed_mask() {
    PREVIEW_STATE.with_borrow(|state| {
        let Some(session) = state.text_edit_session.as_ref() else { return };
        if source_target(&session.target).is_none() {
            return;
        }
        for id in masked_properties(&session.target) {
            state
                .debug_hook_overrides
                .set_override(&id, Some(slint_interpreter::Value::Brush(slint::Brush::default())));
        }
    });
}

fn set_override(id: &ElementProperty, value: Option<slint_interpreter::Value>) {
    PREVIEW_STATE.with_borrow(|state| state.debug_hook_overrides.set_override(id, value));
    if let Some(instance) = component_instance() {
        instance.window().request_redraw();
    }
}

fn target() -> Option<Target> {
    let selection = selected_element()?;
    let instance = component_instance()?;
    let (_, text) = source_target(&selection)?;
    let item = instance.component_item(
        &selection.location,
        selection.instance_index,
        i_slint_core::InternalToken,
    )?;
    let geometry =
        instance.component_positions(&selection.location).get(selection.instance_index).copied()?;
    let size = item.geometry().size;
    let scale_x = if size.width > 0.0 { geometry.rect.width() / size.width } else { 1.0 };
    let scale_y = if size.height > 0.0 { geometry.rect.height() / size.height } else { 1.0 };
    let wrap = slint_interpreter::ComponentInstance::item_property(
        &item,
        "wrap",
        i_slint_core::InternalToken,
    );
    if !geometry.renders_as_rectangle
        || geometry.angle != 0.0
        || (scale_x - scale_y).abs() > 0.001
        || wrap.is_some_and(|wrap| {
            wrap != slint_interpreter::Value::from(i_slint_core::items::TextWrap::NoWrap)
        })
    {
        return None;
    }
    let slint_interpreter::Value::Brush(color) =
        slint_interpreter::ComponentInstance::item_property(
            &item,
            "color",
            i_slint_core::InternalToken,
        )?
    else {
        return None;
    };
    let color_override = selection.location.property("color");
    let available = PREVIEW_STATE
        .with_borrow(|state| state.debug_hook_overrides.lookup(&color_override).is_some());
    if !available {
        return None;
    }
    Some(Target { selection, text, color, scale: scale_y })
}

pub(super) fn notify_finished(accepted: bool) {
    let editor = PREVIEW_STATE
        .with_borrow(|state| state.editor_ui.as_ref().map(|editor| editor.clone_strong()));
    if let Some(editor) = editor
        && editor.global::<ui::InlineTextEdit>().invoke_finished(accepted)
    {
        editor.invoke_focus_editor();
    }
}

fn finish(accepted: bool) {
    let session = PREVIEW_STATE.with_borrow_mut(|state| {
        if let Some(selection) = state.selected.as_mut() {
            selection.editing_text = false;
        }
        state.text_edit_session.take()
    });
    if let Some(session) = session {
        for override_id in masked_properties(&session.target) {
            set_override(&override_id, None);
        }
    }
    refresh();
    notify_finished(accepted);
}

pub(super) fn selection_changed(
    selection: Option<&ElementSelection>,
    notification: &SelectionNotification,
) {
    let finish_session = PREVIEW_STATE.with_borrow(|state| {
        if selection.is_none()
            && *notification == SelectionNotification::Never
            && state.loading_state != PreviewFutureState::Pending
        {
            return false;
        }
        state.text_edit_session.as_ref().is_some_and(|session| {
            selection.is_none_or(|selection| !session.target.same_element(selection))
        })
    });
    if finish_session {
        discard();
    }
}

pub(super) fn refresh() {
    let ready =
        PREVIEW_STATE.with_borrow(|state| state.loading_state == PreviewFutureState::Pending);
    if !ready {
        let (editor, active, pending) = PREVIEW_STATE.with_borrow(|state| {
            (
                state.editor_ui.as_ref().map(|editor| editor.clone_strong()),
                state.text_edit_session.is_some(),
                state.text_edit_session.as_ref().is_some_and(|session| session.submitted),
            )
        });
        if let Some(editor) = editor {
            let global = editor.global::<ui::InlineTextEdit>();
            global.set_active(active);
            global.set_commit_pending(pending);
        }
        return;
    }
    if PREVIEW_STATE.with_borrow(|state| {
        state.pending_documents.is_empty()
            && state.text_edit_session.as_ref().is_some_and(|session| session.submitted)
    }) {
        finish(true);
        return;
    }
    let target = target();
    let start = PREVIEW_STATE.with_borrow(|state| {
        state.text_edit_session.is_none()
            && state.selected.as_ref().is_some_and(|selection| selection.editing_text)
            && !undo_redo::edit_pending(state)
    });
    if start {
        if let Some(target) = &target {
            start_session(target);
        } else {
            PREVIEW_STATE.with_borrow_mut(|state| {
                if let Some(selection) = state.selected.as_mut() {
                    selection.editing_text = false;
                }
            });
        }
    }
    let (editor, pending, active, obsolete_override) = PREVIEW_STATE.with_borrow_mut(|state| {
        let pending = state.text_edit_session.as_ref().is_some_and(|session| session.submitted);
        let obsolete_override = if target.is_none() && !pending && !undo_redo::edit_pending(state) {
            if let Some(selection) = state.selected.as_mut() {
                selection.editing_text = false;
            }
            state.text_edit_session.take().map(|session| masked_properties(&session.target))
        } else {
            None
        };
        (
            state.editor_ui.as_ref().map(|editor| editor.clone_strong()),
            pending,
            state.text_edit_session.is_some(),
            obsolete_override,
        )
    });
    if let Some(obsolete_override) = &obsolete_override {
        for override_id in obsolete_override {
            set_override(override_id, None);
        }
    }
    if active && let Some(target) = &target {
        for override_id in masked_properties(&target.selection) {
            set_override(
                &override_id,
                Some(slint_interpreter::Value::Brush(slint::Brush::default())),
            );
        }
    }
    if let Some(editor) = editor {
        let global = editor.global::<ui::InlineTextEdit>();
        global.set_can_edit(target.is_some());
        global.set_scale(target.as_ref().map(|target| target.scale).unwrap_or(1.0));
        global.set_active(active);
        global.set_commit_pending(pending);
    }
    if obsolete_override.is_some() {
        notify_finished(false);
    }
}

fn start_session(target: &Target) {
    PREVIEW_STATE.with_borrow_mut(|state| {
        if let Some(selection) = state.selected.as_mut() {
            selection.editing_text = true;
        }
        let mut selection = target.selection.clone();
        selection.editing_text = true;
        state.text_edit_session = Some(Session {
            target: selection,
            initial_text: target.text.clone(),
            original_color: target.color.clone(),
            submitted: false,
        });
    });
}

fn begin() -> ui::InlineTextEditStart {
    if let Some((text, color)) = PREVIEW_STATE.with_borrow(|state| {
        state
            .text_edit_session
            .as_ref()
            .map(|session| (session.initial_text.clone(), session.original_color.clone()))
    }) {
        return ui::InlineTextEditStart { success: true, text, color };
    }
    if file_edit_pending() {
        return ui::InlineTextEditStart::default();
    }
    let Some(target) = target() else { return ui::InlineTextEditStart::default() };
    let text = target.text.clone();
    let color = target.color.clone();
    start_session(&target);
    refresh();
    ui::InlineTextEditStart { success: true, text, color }
}

fn commit(text: SharedString) -> bool {
    let session = PREVIEW_STATE.with_borrow(|state| {
        state
            .text_edit_session
            .as_ref()
            .map(|session| (session.target.clone(), session.initial_text.clone()))
    });
    let Some((selection, initial_text)) = session else { return true };
    if PREVIEW_STATE.with_borrow(|state| {
        state.text_edit_session.as_ref().is_some_and(|session| session.submitted)
    }) {
        return true;
    }
    if text == initial_text {
        finish(true);
        return true;
    }
    if PREVIEW_STATE.with_borrow(|state| state.loading_state != PreviewFutureState::Pending) {
        return false;
    }
    let Some(document_cache) = document_cache() else { return false };
    let Some(url) = selection.location.path.to_url() else { return false };
    let current_source = PREVIEW_STATE.with_borrow(|state| {
        state.source_code.get(&url).is_none_or(|source| {
            document_cache
                .get_document(&url)
                .and_then(|document| document.node.as_ref())
                .and_then(|node| node.source_file.source())
                == Some(source.code.as_ref())
        })
    });
    if !current_source {
        return false;
    }
    let Some(literal) = document_cache
        .element_at_offset(&url, selection.location.offset)
        .as_ref()
        .and_then(source_text_literal)
    else {
        return false;
    };
    if i_slint_compiler::literals::unescape_string(literal.text()).as_deref() == Some(text.as_str())
    {
        finish(true);
        return true;
    }
    let version = document_cache.document_version(&url);
    let edit = i_slint_editor_preview::editing::create_workspace_edit(
        url,
        version,
        vec![lsp_types::TextEdit::new(
            util::token_to_lsp_range(&literal, document_cache.format),
            ui::convert_simple_string(text).to_string(),
        )],
    );
    let submitted = send_workspace_edit("Edit text".into(), edit, true);
    if submitted {
        PREVIEW_STATE.with_borrow_mut(|state| {
            if let Some(session) = state.text_edit_session.as_mut() {
                session.submitted = true;
            }
        });
    }
    refresh();
    submitted
}

pub(super) fn release_for_retry() {
    let was_submitted = PREVIEW_STATE.with_borrow_mut(|state| {
        state
            .text_edit_session
            .as_mut()
            .is_some_and(|session| std::mem::take(&mut session.submitted))
    });
    if was_submitted {
        refresh();
        notify_finished(false);
    }
}

pub(super) fn discard() {
    finish(false);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct PreviewToLsp(RefCell<Vec<PreviewToLspMessage>>);

    impl i_slint_editor_preview::PreviewToLsp for PreviewToLsp {
        fn send(&self, message: &PreviewToLspMessage) -> i_slint_editor_preview::Result<()> {
            self.0.borrow_mut().push(message.clone());
            Ok(())
        }
    }

    fn finish_test_reload(path: &SourcePath, source: String) {
        set_contents(&VersionedUrl::new(path.to_url().unwrap(), None), source);
        // This fixture installs the component directly, bypassing the asynchronous reload.
        PREVIEW_STATE.with_borrow_mut(|state| state.loading_state = PreviewFutureState::Pending);
        refresh();
    }

    #[test]
    fn source_snapshot_and_color_mask_survive_session_changes() {
        let code = r#"
export component Win inherits Window {
    width: 200px;
    height: 100px;
    Text {
        width: 100px;
        height: 30px;
        text: "Source";
        font-italic: true;
        stroke: #ff8500;
        stroke-width: 1px;
        states [ changed when true: { text: "Runtime"; } ]
        child := Rectangle { x: 0px; y: 25px; width: 20px; height: 5px; background: #e600b3; }
    }
    plain := Text { text: "Plain"; }
}"#;
        PREVIEW_STATE.with_borrow_mut(|state| *state = PreviewState::default());
        let instance = super::super::test::interpret_test("fluent", code);
        let editor = ui::create_ui().unwrap();
        setup(&editor);
        let api = editor.global::<ui::Api>();
        let properties_api = editor.global::<ui::Properties>();
        api.set_selection(ui::Selection { highlight_index: 0, ..Default::default() });
        let path = i_slint_editor_preview::test::main_test_file_name();
        let offset = code.find("Text {").unwrap() as u32;
        let to_lsp = Rc::new(PreviewToLsp::default());
        let overrides = PREVIEW_STATE.with_borrow_mut(|state| {
            state.editor_ui = Some(editor.clone_strong());
            state.to_lsp.replace(Some(to_lsp.clone()));
            state.api = <ui::Api as slint::Global<'_, ui::EditorUi>>::as_weak(&api);
            state.properties =
                <ui::Properties as slint::Global<'_, ui::EditorUi>>::as_weak(&properties_api);
            state.handle.replace(Some(instance.clone_strong()));
            state.selected = Some(ElementSelection {
                location: ElementLocation { path: path.clone(), offset: offset.into() },
                instance_index: 0,
                editing_text: false,
            });
            state.debug_hook_overrides.clone()
        });
        overrides.install_debug_hook_callback(&instance);
        let runtime_property = |item: &i_slint_core::items::ItemRc, name: &str| {
            slint_interpreter::ComponentInstance::item_property(
                item,
                name,
                i_slint_core::InternalToken,
            )
        };
        let item = instance
            .component_item(
                &ElementLocation { path: path.clone(), offset: offset.into() },
                0,
                i_slint_core::InternalToken,
            )
            .unwrap();
        assert_eq!(
            runtime_property(&item, "text"),
            Some(slint_interpreter::Value::String("Runtime".into()))
        );
        let geometry = item.geometry();
        let slint_interpreter::Value::Brush(original_color) =
            runtime_property(&item, "color").unwrap()
        else {
            panic!("Text color is a brush")
        };
        assert_ne!(original_color, slint::Brush::default());
        let original_stroke = runtime_property(&item, "stroke").unwrap();
        assert_ne!(original_stroke, slint_interpreter::Value::Brush(slint::Brush::default()));
        let child_offset = (code.find("child := Rectangle").unwrap() + "child := ".len()) as u32;
        let child = instance
            .component_item(
                &ElementLocation { path: path.clone(), offset: child_offset.into() },
                0,
                i_slint_core::InternalToken,
            )
            .unwrap();
        let child_geometry = child.geometry();
        assert_eq!(
            slint_interpreter::ComponentInstance::item_property(
                &item,
                "wrap",
                i_slint_core::InternalToken
            ),
            Some(slint_interpreter::Value::from(i_slint_core::items::TextWrap::NoWrap))
        );
        let started = begin();
        assert!(started.success);
        assert_eq!(started.text, "Source");
        assert_eq!(started.color, original_color);
        assert_eq!(begin().color, original_color);
        assert_eq!(
            runtime_property(&item, "color"),
            Some(slint_interpreter::Value::Brush(slint::Brush::default()))
        );
        assert_eq!(
            runtime_property(&item, "stroke"),
            Some(slint_interpreter::Value::Brush(slint::Brush::default()))
        );
        assert!(child.is_visible());
        assert_eq!(child.geometry(), child_geometry);
        assert_eq!(item.geometry(), geometry);
        assert!(commit("Source".into()));
        assert_eq!(runtime_property(&item, "stroke"), Some(original_stroke.clone()));
        assert_eq!(
            runtime_property(&item, "color"),
            Some(slint_interpreter::Value::Brush(original_color.clone()))
        );
        assert_eq!(
            runtime_property(&item, "text"),
            Some(slint_interpreter::Value::String("Runtime".into()))
        );
        assert!(item.is_visible());
        assert!(!editor.global::<ui::InlineTextEdit>().get_active());
        assert!(begin().success);
        for loading_state in [
            PreviewFutureState::PreLoading,
            PreviewFutureState::Loading,
            PreviewFutureState::NeedsReload,
        ] {
            let selection = PREVIEW_STATE.with_borrow_mut(|state| {
                state.loading_state = loading_state;
                state.selected.take()
            });
            selection_changed(None, &SelectionNotification::Never);
            refresh();
            assert!(editor.global::<ui::InlineTextEdit>().get_active());
            assert!(!commit("Draft".into()));
            PREVIEW_STATE
                .with_borrow_mut(|state| state.loading_state = PreviewFutureState::Pending);
            super::super::preview_instance_ready();
            assert_eq!(selected_element(), selection);
        }
        let reloaded_source = code
            .replace("Runtime", "Reloaded")
            .replace("\"Source\"", "\"Draft\"")
            .replace("font-italic: true;", "font-italic: true; color: #1268ab;");
        let reloaded = super::super::test::reinterpret_test_with_sources(
            "fluent",
            HashMap::from([(path.clone(), reloaded_source.clone())]),
        );
        PREVIEW_STATE.with_borrow_mut(|state| {
            state.source_code.insert(
                path.to_url().unwrap(),
                SourceCodeCacheEntry { version: Some(24), code: reloaded_source.clone().into() },
            );
        });
        let overrides = PREVIEW_STATE.with_borrow(|state| state.debug_hook_overrides.clone());
        overrides.clear();
        overrides.install_debug_hook_callback(&reloaded);
        reseed_mask();
        let [color_override, _] = PREVIEW_STATE.with_borrow(|state| {
            masked_properties(&state.text_edit_session.as_ref().unwrap().target)
        });
        assert_eq!(
            overrides.lookup(&color_override).unwrap().as_ref().get(),
            Some(slint_interpreter::Value::Brush(slint::Brush::default()).into())
        );
        PREVIEW_STATE.with_borrow(|state| state.handle.replace(Some(reloaded.clone_strong())));
        refresh();
        assert_eq!(begin().text, "Source");
        assert_eq!(begin().color, original_color);
        let item = reloaded
            .component_item(
                &ElementLocation { path: path.clone(), offset: offset.into() },
                0,
                i_slint_core::InternalToken,
            )
            .unwrap();
        assert_eq!(
            runtime_property(&item, "color"),
            Some(slint_interpreter::Value::Brush(slint::Brush::default()))
        );
        assert_eq!(
            runtime_property(&item, "stroke"),
            Some(slint_interpreter::Value::Brush(slint::Brush::default()))
        );
        assert!(item.is_visible());
        assert!(commit("Draft".into()));
        assert_eq!(runtime_property(&item, "stroke"), Some(original_stroke.clone()));
        let reloaded_color = slint::Brush::from(slint::Color::from_rgb_u8(0x12, 0x68, 0xab));
        assert_eq!(
            runtime_property(&item, "color"),
            Some(slint_interpreter::Value::Brush(reloaded_color.clone()))
        );
        assert!(!editor.global::<ui::InlineTextEdit>().get_active());
        assert!(to_lsp.0.borrow().is_empty());
        assert_eq!(
            runtime_property(&item, "text"),
            Some(slint_interpreter::Value::String("Reloaded".into()))
        );
        let started = begin();
        assert_eq!(started.text, "Draft");
        assert_eq!(started.color, reloaded_color);
        assert!(commit("Edited".into()));
        assert!(editor.global::<ui::InlineTextEdit>().get_active());
        assert!(editor.global::<ui::InlineTextEdit>().get_commit_pending());
        i_slint_backend_testing::mock_elapsed_time(WORKSPACE_EDIT_TIMEOUT_MS - 1);
        assert!(file_edit_pending());
        i_slint_backend_testing::mock_elapsed_time(1);
        assert!(!file_edit_pending());
        assert!(editor.global::<ui::InlineTextEdit>().get_active());
        assert!(!editor.global::<ui::InlineTextEdit>().get_commit_pending());
        assert_eq!(to_lsp.0.borrow().len(), 1);
        assert!(commit("Edited".into()));
        assert_eq!(to_lsp.0.borrow().len(), 2);
        finish_test_reload(&path, reloaded_source.replace("\"Draft\"", "\"Edited\""));
        assert_eq!(runtime_property(&item, "stroke"), Some(original_stroke.clone()));
        assert_eq!(
            runtime_property(&item, "color"),
            Some(slint_interpreter::Value::Brush(reloaded_color.clone()))
        );
        assert_eq!(
            runtime_property(&item, "text"),
            Some(slint_interpreter::Value::String("Reloaded".into()))
        );
        assert!(!editor.global::<ui::InlineTextEdit>().get_active());
        assert!(item.is_visible());

        let cache = document_cache().unwrap();
        let source_file = &cache
            .get_document(&path.to_url().unwrap())
            .unwrap()
            .node
            .as_ref()
            .unwrap()
            .source_file;
        let plain_offset = (source_file.source().unwrap().find("plain := Text").unwrap()
            + "plain := ".len()) as u32;
        PREVIEW_STATE.with_borrow_mut(|state| {
            state.selected = Some(ElementSelection {
                location: ElementLocation { path: path.clone(), offset: plain_offset.into() },
                instance_index: 0,
                editing_text: false,
            });
        });
        let plain_item = reloaded
            .component_item(
                &ElementLocation { path: path.clone(), offset: plain_offset.into() },
                0,
                i_slint_core::InternalToken,
            )
            .unwrap();
        finish_test_reload(&path, reloaded_source.clone());
        assert_eq!(begin().text, "Plain");
        assert!(commit("Accepted plain".into()));
        finish_test_reload(&path, reloaded_source.replace("\"Plain\"", "\"Accepted plain\""));
        assert!(!editor.global::<ui::InlineTextEdit>().get_active());
        assert!(plain_item.is_visible());
        PREVIEW_STATE.with_borrow_mut(|state| {
            state.selected = Some(ElementSelection {
                location: ElementLocation { path: path.clone(), offset: offset.into() },
                instance_index: 0,
                editing_text: false,
            });
        });
        assert!(begin().success);
        PREVIEW_STATE.with_borrow_mut(|state| {
            state.selected.as_mut().unwrap().location.offset = u32::MAX.into()
        });
        refresh();
        assert!(!selected_element().unwrap().editing_text);
        assert!(!editor.global::<ui::InlineTextEdit>().get_active());
        assert!(item.is_visible());
        assert_eq!(
            runtime_property(&item, "color"),
            Some(slint_interpreter::Value::Brush(reloaded_color.clone()))
        );
        PREVIEW_STATE.with_borrow_mut(|state| {
            state.selected = Some(ElementSelection {
                location: ElementLocation { path: path.clone(), offset: offset.into() },
                instance_index: 0,
                editing_text: false,
            });
        });
        refresh();
        assert!(!editor.global::<ui::InlineTextEdit>().get_active());
        assert!(begin().success);
        super::super::reset_project_state(path.to_url());
        let global = editor.global::<ui::InlineTextEdit>();
        assert!(!global.get_active());
        assert!(!global.get_commit_pending());
        assert!(!global.get_can_edit());
        assert_eq!(global.get_scale(), 1.0);
    }
}
