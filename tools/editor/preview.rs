// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

// cspell:ignore nonsync

//! This is the live-preview part of the program.
//!
//! All functions defined in this file must be called in the UI thread! Different rules
//! may apply to the functions re-exported from the  `wasm` and `native` modules!
//! These functions integrate the preview with the surrounding environment which in
//! the case of `native` runs in a separate thread at this time.

use crate::preview::element_selection::ElementSelection;
use i_slint_compiler::object_tree::{ElementLocation, ElementProperty};
use i_slint_compiler::parser::{TextSize, syntax_nodes};
use i_slint_compiler::source_path::SourcePath;
use i_slint_compiler::{EmbedResourcesKind, diagnostics};
use i_slint_core::DataTransfer;
use i_slint_core::component_factory::FactoryContext;
use i_slint_core::lengths::{
    LogicalPoint, LogicalRect, LogicalSize as CoreLogicalSize, LogicalVector,
};
use i_slint_core::platform::Clipboard;
use i_slint_editor_preview::{
    ElementRcNode,
    component_catalog::{self, ComponentInformation},
    editing::{rename_component, text_edit},
    util,
};
use i_slint_live_preview::protocol::{
    LspToPreviewMessage, PreviewComponent, PreviewConfig, PreviewToLspMessage, SourceFileVersion,
    VersionedUrl,
};
use lsp_types::Url;
use slint::{LogicalPosition, LogicalSize, PlatformError, SharedString, ToSharedString};
use slint_interpreter::{ComponentDefinition, ComponentHandle, ComponentInstance};
use std::borrow::BorrowMut;
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::rc::Rc;

mod debug_hooks;
use debug_hooks::{DebugHookOverride, DebugHookOverrides};
mod displays;
mod drop_location;
mod element_catalog;
mod element_selection;
pub mod eval;
mod ext;
mod inline_text_edit;
mod inspector;
#[cfg(target_os = "macos")]
pub mod macos_titlebar;
mod preview_data;
use ext::ElementRcNodeExt;
mod outline;
mod project_file;
mod properties;
#[cfg(all(not(target_arch = "wasm32"), feature = "preview-remote"))]
pub mod remote;
pub(crate) mod settings;
mod snapping;
#[cfg(feature = "system-testing")]
pub(super) mod test_sync;
pub mod ui;
mod undo_redo;

use settings::{Project, SETTINGS_FILE, VisualEditorSettings};

pub fn initialize(
    editor_ui: &ui::EditorUi,
    to_lsp: Rc<dyn i_slint_editor_preview::PreviewToLsp>,
    settings: VisualEditorSettings,
) {
    PREVIEW_STATE.with_borrow_mut(|preview_state| {
        *preview_state.to_lsp.borrow_mut() = Some(to_lsp.clone());
        let api = editor_ui.global::<ui::Api>();
        let properties_api = editor_ui.global::<ui::Properties>();
        preview_state.api = <ui::Api as slint::Global<'_, ui::EditorUi>>::as_weak(&api);
        preview_state.properties =
            <ui::Properties as slint::Global<'_, ui::EditorUi>>::as_weak(&properties_api);
        preview_state.editor_ui = Some(editor_ui.clone_strong());
        preview_state.settings = settings;
    });

    #[cfg(feature = "system-testing")]
    test_sync::initialize();
    let settings = PREVIEW_STATE.with_borrow(|preview_state| preview_state.settings.clone());
    editor_ui.set_elements_pane_height(
        settings.elements_pane_height.map_or(0.0, |height| height as f32),
    );
    editor_ui
        .set_outline_pane_height(settings.outline_pane_height.map_or(0.0, |height| height as f32));

    editor_ui
        .set_left_pane_width_preference(settings.left_pane_width.map_or(0.0, |width| width as f32));
    editor_ui.set_inspector_pane_width_preference(
        settings.inspector_pane_width.map_or(0.0, |width| width as f32),
    );
    let resize_pane = |pane| {
        let to_lsp = to_lsp.clone();
        move |size| update_pane_size(pane, Some(size), &to_lsp)
    };
    let reset_pane = |pane| {
        let to_lsp = to_lsp.clone();
        move || update_pane_size(pane, None, &to_lsp)
    };
    editor_ui.on_left_pane_resized(resize_pane(PaneSize::LeftWidth));
    editor_ui.on_inspector_pane_resized(resize_pane(PaneSize::InspectorWidth));
    editor_ui.on_elements_pane_resized(resize_pane(PaneSize::ElementsHeight));
    editor_ui.on_outline_pane_resized(resize_pane(PaneSize::OutlineHeight));
    editor_ui.on_left_pane_reset(reset_pane(PaneSize::LeftWidth));
    editor_ui.on_inspector_pane_reset(reset_pane(PaneSize::InspectorWidth));
    editor_ui.on_elements_pane_reset(reset_pane(PaneSize::ElementsHeight));
    editor_ui.on_outline_pane_reset(reset_pane(PaneSize::OutlineHeight));
    displays::setup(editor_ui);
    displays::load_settings();

    to_lsp
        .send_telemetry(&mut [(
            "type".to_string(),
            serde_json::to_value("preview_opened").unwrap(),
        )])
        .ok();

    tracing::debug!("Preview: requesting state from LSP");
    to_lsp
        .send(&PreviewToLspMessage::RequestState { files: Vec::new(), settings: Vec::new() })
        .unwrap();
}

/// Apply a message from the LSP to the preview. Whatever transport carried the
/// message calls this on the UI thread.
pub fn lsp_to_preview(message: LspToPreviewMessage) {
    use LspToPreviewMessage as M;
    match message {
        M::InvalidateContents { url } => invalidate_contents(&url),
        M::ForgetFile { url } => delete_document(&url),
        M::SetContents { url, contents } => {
            if let Ok(contents) = String::from_utf8(contents) {
                set_contents(&url, contents);
            } else {
                PREVIEW_STATE.with_borrow_mut(|state| state.received_document(url.url()));
                invalidate_contents(url.url());
            }
        }
        M::SetConfiguration { config } => {
            config_changed(config);
            PREVIEW_STATE.with_borrow_mut(|state| {
                if state.source_code.is_empty() {
                    project_file::offer_setup(state, None);
                }
            });
        }
        M::SetUserSettings { name, contents } => {
            set_user_settings(name, contents);
        }
        M::ShowPreview(preview_component) => {
            tracing::debug!(
                "Preview: opening url={}, component={:?}",
                preview_component.url,
                preview_component.component
            );
            PREVIEW_STATE.with_borrow_mut(|preview_state| {
                if let Some(editor_ui) = &preview_state.editor_ui {
                    editor_ui.global::<ui::Preview>().set_can_run(true);
                    project_file::offer_setup(preview_state, Some(&preview_component.url));
                }
            });
            apply_preview_to_file_tree(&preview_component);
            load_preview(preview_component, LoadBehavior::BringWindowToFront);
        }
        M::OpenProject { root } => {
            reset_project_state(root.clone());
            if let Some(root) = root {
                apply_project_to_file_tree(&root);
                record_current_project();
            } else {
                clear_project_file_tree();
            }
        }
        M::HighlightFromEditor { url, offset } => {
            highlight(url, offset.into());
        }
        M::RemoteConnectionState { state, target, error } => {
            set_remote_connection_state(state, target, error);
        }
        M::Quit => {
            tracing::debug!("Preview: Quit requested");
            #[cfg(not(target_arch = "wasm32"))]
            let _ = slint::quit_event_loop();
        }
        M::Ping => {
            // Keepalive for the remote-preview WebSocket; local previews never see it.
        }
        // Part of the remote pairing handshake, which the LSP's WebSocket
        // connector completes before a session exists. A local preview is
        // never on the receiving end of one.
        M::PairingHello { .. } | M::PairingResponse { .. } => {
            tracing::warn!("Ignoring a pairing message addressed to a local preview");
        }
        M::Debugger { message, .. } => {
            debug_assert!(false, "The editor sent its preview a debugger message: {message:?}");
            tracing::warn!("Ignoring debugger message {message:?}");
        }
        M::DebuggerNotification(notification) => {
            debug_assert!(
                false,
                "The editor sent its preview a debugger notification: {notification:?}"
            );
            tracing::warn!("Ignoring debugger notification {notification:?}");
        }
    }
}

thread_local! {
    static RESOURCE_URL_MAPPER: RefCell<Option<i_slint_compiler::ResourceUrlMapper>> =
        const { RefCell::new(None) };
}

/// Install the mapper the preview compiles resource URLs with. Only
/// applications know how to resolve them: SlintPad maps them through JS,
/// native previews read them from disk and need no mapper at all.
#[allow(dead_code)] // Only the wasm application maps resource URLs today.
pub fn set_resource_url_mapper(mapper: i_slint_compiler::ResourceUrlMapper) {
    RESOURCE_URL_MAPPER.set(Some(mapper));
}

pub fn resource_url_mapper() -> Option<i_slint_compiler::ResourceUrlMapper> {
    RESOURCE_URL_MAPPER.with_borrow(Clone::clone)
}

/// The state of the preview engine:
///
/// ```text
///                               ┌─────────────┐
///                            ┌──│ NeedsReload │◄─┐
///                            │  └─────────────┘  │
///                            ▼                   │
/// ┌─────────────┐     ┌─────────────┐     ┌─────────────┐
/// │ Pending     │────►│ PreLoading  │────►│ Loading     │
/// └─────────────┘     └─────────────┘     └─────────────┘
///        ▲                                       │
///        │                                       │
///        └───────────────────────────────────────┘
/// ```
#[derive(Default, Copy, Clone, PartialEq, Eq, Debug)]
enum PreviewFutureState {
    /// The preview future is currently no running
    #[default]
    Pending,
    /// The preview future has been started, but we haven't started compiling
    PreLoading,
    /// The preview future is currently loading the preview
    Loading,
    /// The preview future is currently loading an outdated preview, we should abort loading and restart loading again
    NeedsReload,
}

#[derive(Clone, Debug)]
struct SourceCodeCacheEntry {
    // None when read from disk!
    version: SourceFileVersion,
    code: Rc<str>,
}
type SourceCodeCache = HashMap<Url, SourceCodeCacheEntry>;

const WORKSPACE_EDIT_TIMEOUT_MS: u64 = 5_000;

#[derive(Default)]
pub struct PreviewState {
    pub editor_ui: Option<ui::EditorUi>,
    pub api: slint::Weak<ui::Api<'static>>,
    pub properties: slint::Weak<ui::Properties<'static>>,
    property_range_declarations: Option<ui::PropertyDeclarations>,
    /// The handle to the previewed component instance
    handle: Rc<RefCell<Option<slint_interpreter::ComponentInstance>>>,
    preview_factory_generation: Rc<()>,
    document_cache: Rc<RefCell<Option<Rc<i_slint_editor_preview::DocumentCache>>>>,
    debug_hook_overrides: Rc<DebugHookOverrides>,
    selected: Option<element_selection::ElementSelection>,
    notify_editor_about_selection_after_update: bool,
    select_root_element: bool,
    history: undo_redo::History,
    pending_documents: HashSet<Url>,
    workspace_edit_timeout: slint::Timer,
    known_components: Vec<ComponentInformation>,
    preview_loading_delay_timer: Option<slint::Timer>,
    initial_live_data: preview_data::PreviewDataMap,
    current_live_data: preview_data::PreviewDataMap,
    inspector_edit: Option<inspector::Edit>,
    text_edit_session: Option<inline_text_edit::Session>,

    source_code: SourceCodeCache,
    resources: HashSet<Url>,
    dependencies: HashSet<Url>,
    pub config: PreviewConfig,
    /// The most recent settings synced with the editor, used to suppress
    /// redundant updates when the UI re-reports settings we just applied.
    settings: VisualEditorSettings,
    /// Keep the requested row while the picker shows a fallback until project contents arrive.
    requested_display: ui::DisplayId,
    current_previewed_component: Option<PreviewComponent>,
    current_project_root: Option<Url>,
    setup_state: project_file::SetupState,
    project_generation: u64,
    file_tree_controller: Option<ui::file_tree::SharedFileTreeController>,
    current_load_behavior: Option<LoadBehavior>,
    loading_state: PreviewFutureState,

    pub to_lsp: RefCell<Option<Rc<dyn i_slint_editor_preview::PreviewToLsp>>>,

    #[cfg(all(not(target_arch = "wasm32"), feature = "preview-remote"))]
    pub remote_discovery: Rc<remote::RemoteDiscovery>,
}

impl PreviewState {
    fn component_instance(&self) -> Option<ComponentInstance> {
        self.handle.borrow().as_ref().map(|ci| ci.clone_strong())
    }

    pub fn current_component(&self) -> Option<PreviewComponent> {
        self.current_previewed_component.clone()
    }

    pub fn set_current_component(&mut self, component: PreviewComponent) {
        if self.current_previewed_component.as_ref().is_none_or(|current| {
            current.url != component.url
                || component.component.as_ref().is_some_and(|name| {
                    current.component.as_ref() != Some(name)
                        && self
                            .component_instance()
                            .is_none_or(|instance| instance.definition().name() != *name)
                })
        }) {
            if self.current_previewed_component.as_ref().is_some_and(|old| old.url != component.url)
            {
                self.history.cancel();
            }
            self.replace_preview();
            self.dependencies.clear();
        }
        self.dependencies.insert(component.url.clone());
        self.current_previewed_component = Some(component);
        undo_redo::update_controls(self);
    }

    fn set_preview_availability(&self, availability: ui::PreviewAvailability) {
        if let Some(editor_ui) = &self.editor_ui {
            editor_ui.global::<ui::Diagnostics>().set_preview_availability(availability);
        }
    }

    fn reset_preview_overrides(&mut self) {
        self.inspector_edit = None;
        let scheme_hook = document_cache_from(self).and_then(|cache| cache.color_scheme_hook_id());
        self.debug_hook_overrides.reset_except(scheme_hook.as_ref());
        if let Some(instance) = self.component_instance() {
            instance.window().request_redraw();
        }
    }

    fn clear_preview(&mut self) {
        self.reset_previewed_component();
        self.debug_hook_overrides.clear();
        if let Some(api) = self.api.upgrade() {
            api.set_preview_area(Default::default());
            ui::ui_set_project_components(&api, &[]);
            api.set_outline(Default::default());
        }
        self.set_preview_availability(ui::PreviewAvailability::Unavailable);
    }

    fn replace_preview(&mut self) {
        let shows_preview = self.component_instance().is_some()
            || self.editor_ui.as_ref().is_some_and(|editor_ui| {
                editor_ui.global::<ui::Diagnostics>().get_preview_availability()
                    == ui::PreviewAvailability::Stale
            });
        if !shows_preview {
            self.clear_preview();
            return;
        }
        self.reset_previewed_component();
        self.preview_factory_generation = Rc::default();
        self.set_preview_availability(ui::PreviewAvailability::Stale);
    }

    fn reset_previewed_component(&mut self) {
        self.property_range_declarations = None;
        self.handle.replace(None);
        self.document_cache.replace(None);
        self.selected = None;
        self.notify_editor_about_selection_after_update = false;
        self.select_root_element = true;
        self.known_components.clear();
        self.initial_live_data.clear();
        self.current_live_data.clear();
        self.inspector_edit = None;
        self.resources.clear();
        if let Some(api) = self.api.upgrade() {
            let properties_api = self.properties.upgrade().unwrap();
            api.set_current_element(Default::default());
            properties_api.set_properties(Default::default());
            api.set_selection(ui::Selection { highlight_index: -1, ..Default::default() });
            ui::ui_set_preview_data(&api, Default::default(), None);
        }
        if let Some(editor_ui) = &self.editor_ui {
            let hover = editor_ui.global::<ui::Hover>();
            hover.set_preview_generation(hover.get_preview_generation().wrapping_add(1));
        }
    }

    pub fn rename_current_component(&mut self, url: &Url, old_name: &str, new_name: &str) {
        use i_slint_compiler::parser::normalize_identifier;
        if let Some(pc) = &mut self.current_previewed_component
            && pc.url == *url
            && pc.component.as_deref().map(normalize_identifier)
                == Some(normalize_identifier(old_name))
        {
            pc.component = Some(normalize_identifier(new_name).to_string());
        }
    }

    fn received_document(&mut self, url: &Url) -> bool {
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

    fn wait_for_documents<'a>(&mut self, documents: impl Iterator<Item = &'a Url>) {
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
                inline_text_edit::release_for_retry();
            },
        );
    }

    pub fn format(&self) -> i_slint_editor_preview::ByteFormat {
        self.document_cache
            .borrow()
            .as_ref()
            .map_or(i_slint_editor_preview::ByteFormat::Utf8, |dc| dc.format)
    }
}

pub(in crate::preview) fn set_file_tree_controller(
    controller: ui::file_tree::SharedFileTreeController,
) {
    PREVIEW_STATE.with_borrow_mut(|preview_state| {
        preview_state.file_tree_controller = Some(controller);
    });
}

fn file_edit_pending() -> bool {
    PREVIEW_STATE.with_borrow(undo_redo::edit_pending)
}

fn send_file_edit(operation: lsp_types::ResourceOp) -> Result<(), String> {
    send_file_operations(vec![lsp_types::DocumentChangeOperation::Op(operation)])
}

fn send_file_operations(operations: Vec<lsp_types::DocumentChangeOperation>) -> Result<(), String> {
    PREVIEW_STATE.with_borrow(|state| {
        if undo_redo::edit_pending(state) {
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

thread_local! {pub static PREVIEW_STATE: std::cell::RefCell<PreviewState> = Default::default();}

fn invalidate_contents(url: &lsp_types::Url) {
    let needs_reload = PREVIEW_STATE.with_borrow_mut(|preview_state| {
        if let Some(cache_entry) = preview_state.source_code.get_mut(url) {
            // A source file was invalidated that is not currently open in the LSP.
            //
            // Just mark the cache as "read from disk" by setting the version to None.
            // Do not reset the code: We can check once the LSP has re-read it from disk
            // whether we need to refresh the preview or not.
            //
            // We should get an updated version of the file from the LSP when it recompiled, so
            // no reload needed at the moment.
            cache_entry.version = None;
        }
        // If a resource file was invalidated - we need to reload the preview
        //
        // This is a rather heavy-handed operation, but currently the best we can do.
        // Ideally, this should just reload that specific resource.
        preview_state.resources.contains(url)
    });

    if needs_reload {
        reload_preview();
    }
}

fn delete_document(url: &lsp_types::Url) {
    ui::file_tree::refresh_parent(url);
    let (current, url_is_used) = PREVIEW_STATE.with_borrow_mut(|preview_state| {
        preview_state.source_code.remove(url);
        (
            preview_state.current_previewed_component.clone(),
            preview_state.dependencies.contains(url),
        )
    });

    project_file::refresh(url, false);
    if let Some(current) = current
        && (&current.url == url || url_is_used)
    {
        // Trigger a compile error now!
        load_preview(current, LoadBehavior::Reload);
    }
}

fn reset_project_state(root: Option<Url>) {
    let (api, editor_ui) = PREVIEW_STATE.with_borrow_mut(|state| {
        tracing::debug!(
            ?root,
            current_component = ?state.current_previewed_component,
            loading_state = ?state.loading_state,
            load_behavior = ?state.current_load_behavior,
            "Preview: resetting project state"
        );
        state.clear_preview();
        state.history.reset();
        state.pending_documents.clear();
        state.workspace_edit_timeout.stop();
        state.text_edit_session = None;
        state.source_code.clear();
        state.dependencies.clear();
        state.preview_loading_delay_timer = None;
        state.current_load_behavior = None;
        state.loading_state = PreviewFutureState::Pending;
        state.current_previewed_component = None;
        state.config = PreviewConfig::default();
        state.current_project_root = root;
        state.setup_state = Default::default();
        state.project_generation = state.project_generation.wrapping_add(1);
        (state.api.upgrade(), state.editor_ui.as_ref().map(|editor_ui| editor_ui.clone_strong()))
    });
    undo_redo::finish_edit();
    project_file::reset();
    inline_text_edit::refresh();
    inline_text_edit::notify_finished(false);

    if let Some(api) = api {
        api.set_has_undo(false);
        api.set_has_redo(false);
        api.set_has_restore(false);
        api.set_restore_warning(Default::default());
    }
    if let Some(editor_ui) = editor_ui {
        editor_ui.global::<ui::Preview>().set_can_run(false);
        editor_ui.global::<ui::Diagnostics>().set_workspace_edit_pending(false);
        editor_ui.global::<ui::Diagnostics>().set_compiling(false);
        ui::diagnostics::clear_diagnostics(&editor_ui.global::<ui::Diagnostics>());
    }
    inspector::invalidate_fill();
}

fn is_current_project_generation(project_generation: u64) -> bool {
    PREVIEW_STATE.with_borrow(|state| state.project_generation == project_generation)
}

pub fn set_user_settings(name: String, contents: String) {
    if name.as_str() == SETTINGS_FILE {
        let Some(settings) = VisualEditorSettings::deserialize(&contents) else {
            return;
        };
        PREVIEW_STATE.with_borrow_mut(|preview_state| {
            if let Some(editor_ui) = preview_state.editor_ui.as_ref() {
                apply_visible_recent_projects(editor_ui, &settings);
                editor_ui.set_inspector_pane_width_preference(
                    settings.inspector_pane_width.map_or(0.0, |width| width as f32),
                );
                editor_ui.set_left_pane_width_preference(
                    settings.left_pane_width.map_or(0.0, |width| width as f32),
                );
                editor_ui.set_elements_pane_height(
                    settings.elements_pane_height.map_or(0.0, |height| height as f32),
                );
                editor_ui.set_outline_pane_height(
                    settings.outline_pane_height.map_or(0.0, |height| height as f32),
                );
            }
            preview_state.settings = settings;
        });
        displays::load_settings();
    }
}

#[derive(Copy, Clone)]
enum PaneSize {
    ElementsHeight,
    OutlineHeight,
    LeftWidth,
    InspectorWidth,
}

fn update_pane_size(
    pane: PaneSize,
    size: Option<f32>,
    to_lsp: &Rc<dyn i_slint_editor_preview::PreviewToLsp>,
) {
    let value = size.map(|size| size.round() as i32).filter(|size| *size > 0);
    let update = PREVIEW_STATE.with_borrow_mut(|preview_state| {
        let target = match pane {
            PaneSize::ElementsHeight => &mut preview_state.settings.elements_pane_height,
            PaneSize::OutlineHeight => &mut preview_state.settings.outline_pane_height,
            PaneSize::InspectorWidth => &mut preview_state.settings.inspector_pane_width,
            PaneSize::LeftWidth => &mut preview_state.settings.left_pane_width,
        };
        let changed = *target != value;
        *target = value;
        if let Some(editor_ui) = preview_state.editor_ui.as_ref() {
            let size = value.map_or(0.0, |size| size as f32);
            match pane {
                PaneSize::ElementsHeight => editor_ui.set_elements_pane_height(size),
                PaneSize::OutlineHeight => editor_ui.set_outline_pane_height(size),
                PaneSize::InspectorWidth => editor_ui.set_inspector_pane_width_preference(size),
                PaneSize::LeftWidth => editor_ui.set_left_pane_width_preference(size),
            }
        }
        changed.then(|| preview_state.settings.serialize())
    });
    let Some(contents) = update else { return };
    if let Err(error) = to_lsp
        .send(&PreviewToLspMessage::UpdateUserSettings { name: SETTINGS_FILE.into(), contents })
    {
        tracing::warn!("Failed to save visual editor pane settings: {error}");
    }
}

pub(crate) fn apply_visible_recent_projects(
    editor_ui: &ui::EditorUi,
    settings: &VisualEditorSettings,
) {
    let project = editor_ui.global::<ui::Project>();
    project.set_recent(Rc::new(slint::VecModel::from(settings.visible_recent_projects())).into());
}

fn record_current_project() {
    let Some((root, component)) = PREVIEW_STATE.with_borrow(|preview_state| {
        Some((
            preview_state.current_project_root.clone()?,
            preview_state.current_previewed_component.clone()?,
        ))
    }) else {
        return;
    };
    let Ok(root) = root.to_file_path() else { return };
    let Ok(root) = std::fs::canonicalize(root) else { return };
    if !root.is_dir() {
        return;
    }
    let Ok(path) = component.url.to_file_path() else { return };
    let Ok(path) = std::fs::canonicalize(path) else { return };
    if !path.is_file() || !path.starts_with(&root) {
        return;
    }
    let Some(component_name) = component.component else { return };
    let Ok(url) = Url::from_file_path(path) else { return };
    let project = Project {
        root,
        preview: Some(PreviewComponent { url, component: Some(component_name) }),
        selected_display_id: PREVIEW_STATE.with_borrow(|state| state.requested_display),
    };
    let update = PREVIEW_STATE.with_borrow_mut(|preview_state| {
        if !preview_state.settings.add_recent_project(project) {
            return None;
        }
        if let Some(editor_ui) = preview_state.editor_ui.as_ref() {
            apply_visible_recent_projects(editor_ui, &preview_state.settings);
        }
        Some(preview_state.settings.serialize())
    });
    let Some(contents) = update else { return };
    send_settings_update(contents);
}

/// Returns `false` when no editor session is running.
pub(crate) fn clear_recent_projects() -> bool {
    let update = PREVIEW_STATE.with_borrow_mut(|preview_state| {
        let editor_ui = preview_state.editor_ui.as_ref()?;
        let changed = preview_state.settings.clear_recent_projects();
        apply_visible_recent_projects(editor_ui, &preview_state.settings);
        Some(changed.then(|| preview_state.settings.serialize()))
    });
    let Some(update) = update else { return false };
    if let Some(contents) = update {
        send_settings_update(contents);
    }
    true
}

pub(crate) fn session_settings() -> Option<VisualEditorSettings> {
    PREVIEW_STATE.with_borrow(|preview_state| {
        preview_state.editor_ui.is_some().then(|| preview_state.settings.clone())
    })
}

fn send_settings_update(contents: String) {
    PREVIEW_STATE.with_borrow(|preview_state| {
        if let Some(to_lsp) = preview_state.to_lsp.borrow().as_ref()
            && let Err(error) = to_lsp.send(&PreviewToLspMessage::UpdateUserSettings {
                name: SETTINGS_FILE.into(),
                contents,
            })
        {
            tracing::warn!("Failed to send visual editor settings update: {error}");
        }
    });
}

fn set_current_live_data(mut result: preview_data::PreviewDataMap) {
    PREVIEW_STATE.with_borrow_mut(|preview_state| {
        preview_state.current_live_data.append(&mut result);
    })
}

fn apply_live_preview_data() {
    let Some(instance) = component_instance() else {
        return;
    };

    let new_initial_data = preview_data::query_preview_data_properties_and_callbacks(&instance);

    let (mut previous_initial, mut previous_current) =
        PREVIEW_STATE.with_borrow_mut(|preview_state| {
            (
                std::mem::replace(&mut preview_state.initial_live_data, new_initial_data),
                std::mem::take(&mut preview_state.current_live_data),
            )
        });

    while let Some((kc, vc)) = previous_current.pop_last() {
        let prev = previous_initial.pop_last();

        let vc = vc.value.unwrap_or_default();

        if matches!(vc, slint_interpreter::Value::Void) {
            continue;
        }

        if let Some((ki, vi)) = prev {
            let vi = vi.value.unwrap_or_default();

            if ki == kc && vi == vc {
                continue;
            }
        }

        let _ = preview_data::set_preview_data(&instance, &kc.container, &kc.property_name, vc);
    }
}

fn set_contents(url: &VersionedUrl, content: String) {
    let (reload, invalidate, received_pending) = PREVIEW_STATE.with_borrow_mut(|preview_state| {
        let changed = preview_state.source_code.get(url.url()).is_none_or(|old| old.code.as_ref() != content);
        tracing::debug!(url = %url.url(), changed, edit_pending = !preview_state.pending_documents.is_empty(), "Preview: source notification");
        let old = preview_state.source_code.insert(
            url.url().clone(),
            SourceCodeCacheEntry { version: *url.version(), code: content.into() },
        );
        let version_changed = old.as_ref().is_none_or(|old| old.version != *url.version());
        let selected_url =
            preview_state.selected.as_ref().and_then(|selected| selected.location.path.to_url());
        let selected_document = selected_url.as_ref() == Some(url.url());
        let dependency = preview_state.dependencies.contains(url.url());
        let invalidate =
            (selected_document && (changed || version_changed)) || (dependency && changed);
        let reload = (dependency && changed).then(|| preview_state.current_component()).flatten();
        let received_pending = changed && preview_state.received_document(url.url());
        (reload, invalidate, received_pending)
    });
    project_file::refresh(url.url(), received_pending);
    if invalidate {
        inspector::invalidate();
    }
    if let Some(current) = reload {
        load_preview(current, LoadBehavior::Reload);
    } else if received_pending
        && PREVIEW_STATE.with_borrow(|state| state.loading_state == PreviewFutureState::Pending)
    {
        inline_text_edit::refresh();
    }
}

fn apply_project_to_file_tree(root: &Url) {
    let Some((editor_ui, controller)) = PREVIEW_STATE.with_borrow(|preview_state| {
        Some((
            preview_state.editor_ui.as_ref()?.clone_strong(),
            preview_state.file_tree_controller.clone()?,
        ))
    }) else {
        return;
    };
    let api = editor_ui.global::<ui::Api>();
    let project = editor_ui.global::<ui::Project>();
    ui::file_tree::open_project(&controller, root, &api, &project);
}

fn clear_project_file_tree() {
    PREVIEW_STATE.with_borrow(|preview_state| {
        if let Some(controller) = preview_state.file_tree_controller.as_ref() {
            controller.as_ref().borrow_mut().take();
        }
        if let Some(editor_ui) = preview_state.editor_ui.as_ref() {
            ui::file_tree::clear(&editor_ui.global::<ui::Project>());
        }
    });
}

fn apply_preview_to_file_tree(component: &PreviewComponent) {
    let Some((editor_ui, controller)) = PREVIEW_STATE.with_borrow(|preview_state| {
        Some((
            preview_state.editor_ui.as_ref()?.clone_strong(),
            preview_state.file_tree_controller.clone()?,
        ))
    }) else {
        return;
    };
    let api = editor_ui.global::<ui::Api>();
    let project = editor_ui.global::<ui::Project>();
    ui::file_tree::open_preview(&controller, component, &api, &project);
}

fn preview_component(path: &Path, component: Option<String>) -> Option<PreviewComponent> {
    let Ok(path) = std::fs::canonicalize(path) else {
        return None;
    };
    if !path
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("slint"))
    {
        return None;
    }
    let Ok(url) = Url::from_file_path(&path) else {
        return None;
    };
    Some(PreviewComponent { url, component })
}

pub(super) fn request_preview_path(path: &Path, component: Option<String>) -> bool {
    let Some(component) = preview_component(path, component) else { return false };
    request_preview(component)
}

/// Previews `path` in the open project, keeping its root, as a click in the file tree does.
///
/// Returns `false` without doing anything when no project is open or `path` is outside its root.
#[cfg(target_os = "macos")]
pub(crate) fn preview_in_open_project(path: &Path) -> bool {
    let root = PREVIEW_STATE.with_borrow(|preview_state| {
        let api = preview_state.api.upgrade()?;
        if api.get_startup_wizard_visible() {
            return None;
        }
        preview_state.current_project_root.as_ref()?.to_file_path().ok()
    });
    let in_root = root
        .and_then(|root| std::fs::canonicalize(root).ok())
        .zip(std::fs::canonicalize(path).ok())
        .is_some_and(|(root, path)| path.starts_with(root));
    in_root && request_preview_path(path, None)
}

fn request_preview(component: PreviewComponent) -> bool {
    let to_lsp = PREVIEW_STATE.with_borrow(|preview_state| preview_state.to_lsp.borrow().clone());
    let Some(to_lsp) = to_lsp else {
        return false;
    };
    let component_url = component.url.clone();
    if let Err(error) = to_lsp.send(&PreviewToLspMessage::RequestPreview { component }) {
        tracing::warn!("Failed to request preview for {component_url}: {error}");
        return false;
    }
    true
}

fn property_declaration_ranges(name: slint::SharedString) -> ui::PropertyDeclaration {
    let name = name.to_string();
    PREVIEW_STATE
        .with_borrow(|preview_state| {
            preview_state
                .property_range_declarations
                .as_ref()
                .and_then(|d| d.get(name.as_str()).cloned())
        })
        .unwrap_or_default()
}

fn add_new_component() {
    fn find_component_name() -> Option<String> {
        PREVIEW_STATE.with_borrow(|preview_state| {
            for i in 0..preview_state.known_components.len() {
                let name =
                    format!("MyComponent{}", if i == 0 { "".to_string() } else { i.to_string() });

                if preview_state
                    .known_components
                    .binary_search_by_key(&name.as_str(), |ci| ci.name.as_str())
                    .is_err()
                {
                    return Some(name);
                }
            }
            None
        })
    }

    let Some(document_cache) = document_cache() else {
        return;
    };

    let preview_component =
        PREVIEW_STATE.with_borrow(|preview_state| preview_state.current_component());

    let Some(preview_component) = preview_component else {
        return;
    };

    let Some(component_name) = find_component_name() else {
        return;
    };

    let Some(document) = document_cache.get_document(&preview_component.url) else {
        return;
    };

    let Some(document) = &document.node else {
        return;
    };

    if let Some((edit, inserted)) =
        drop_location::add_new_component(&document_cache, &component_name, document)
        && send_workspace_edit(format!("Add {component_name}"), edit, true)
    {
        PREVIEW_STATE.with_borrow_mut(|preview_state| {
            preview_state.set_current_component(PreviewComponent {
                url: preview_state
                    .current_component()
                    .map(|target| target.url)
                    .unwrap_or_else(|| preview_component.url.clone()),
                component: Some(component_name),
            });
            preview_state.selected = Some(ElementSelection {
                location: inserted,
                instance_index: 0,
                editing_text: false,
            });
            preview_state.notify_editor_about_selection_after_update = true;
        });
    }
}

/// Find the identifier that belongs to a component of the given `name` in the `document`
fn find_component_identifiers(
    document: &syntax_nodes::Document,
    name: &str,
) -> Vec<syntax_nodes::DeclaredIdentifier> {
    let name = Some(i_slint_compiler::parser::normalize_identifier(name));

    let mut result = Vec::new();
    for el in document.ExportsList() {
        if let Some(component) = el.Component() {
            let identifier = component.DeclaredIdentifier();
            if i_slint_compiler::parser::identifier_text(&identifier) == name {
                result.push(identifier);
            }
        }
    }

    for component in document.Component() {
        let identifier = component.DeclaredIdentifier();
        if i_slint_compiler::parser::identifier_text(&identifier) == name {
            result.push(identifier);
        }
    }

    result.sort_by_key(|i| i.text_range().start());
    result
}

fn rename_component(
    old_name: slint::SharedString,
    old_url: slint::SharedString,
    new_name: slint::SharedString,
) {
    let old_name = i_slint_compiler::parser::normalize_identifier(&old_name);
    let Ok(old_url) = lsp_types::Url::parse(old_url.as_ref()) else {
        return;
    };
    let new_name = new_name.to_string();

    let Some(document_cache) = document_cache() else {
        return;
    };
    let Some(document) = document_cache.get_document(&old_url) else {
        return;
    };
    let Some(document) = document.node.as_ref() else {
        return;
    };

    let Some(edit) = find_component_identifiers(document, &old_name)
        .first()
        .and_then(|identifier| {
            identifier.child_token(i_slint_compiler::parser::SyntaxKind::Identifier)
        })
        .and_then(|token| rename_component::find_declaration_node(&document_cache, &token))
        .and_then(|declaration| declaration.rename(&document_cache, &new_name).ok())
    else {
        return;
    };

    if send_workspace_edit(format!("Rename component {old_name} to {new_name}"), edit, true) {
        PREVIEW_STATE.with_borrow_mut(|preview_state| {
            preview_state.rename_current_component(&old_url, &old_name, &new_name);
        });
    }
}

fn evaluate_bindings(
    element_url: slint::SharedString,
    element_version: i32,
    element_offset: i32,
    bindings: impl IntoIterator<Item = ui::CodeBinding>,
) -> Option<lsp_types::WorkspaceEdit> {
    let element_url = Url::parse(element_url.as_ref()).ok()?;
    let element_version = if element_version < 0 { None } else { Some(element_version) };
    let element_offset = u32::try_from(element_offset).ok()?.into();
    let document_cache = document_cache()?;
    let changes = bindings
        .into_iter()
        .map(|binding| {
            i_slint_editor_preview::editing::PropertyChange::new(
                binding.name.as_str(),
                binding.value.to_string(),
            )
        })
        .collect();
    properties::update_element_properties(
        &document_cache,
        i_slint_editor_preview::editing::VersionedPosition::new(
            VersionedUrl::new(element_url, element_version),
            element_offset,
        ),
        changes,
    )
}

fn test_code_binding(
    element_url: slint::SharedString,
    element_version: i32,
    element_offset: i32,
    property_name: slint::SharedString,
    property_value: slint::SharedString,
) -> bool {
    let Some(edit) = evaluate_bindings(
        element_url,
        element_version,
        element_offset,
        [ui::CodeBinding { name: property_name, value: property_value }],
    ) else {
        return false;
    };

    let Some(document_cache) = document_cache() else {
        return false;
    };

    drop_location::workspace_edit_compiles(&document_cache, &edit) != CompilationResult::ChangeFails
}

fn set_code_binding(
    element_url: slint::SharedString,
    element_version: i32,
    element_offset: i32,
    property_name: slint::SharedString,
    property_value: slint::SharedString,
) -> bool {
    set_code_bindings(
        element_url,
        element_version,
        element_offset,
        [ui::CodeBinding { name: property_name, value: property_value }],
    )
}

fn notify_property_changed() {
    let lsp = PREVIEW_STATE.with_borrow(|state| state.to_lsp.borrow().clone().unwrap());
    lsp.send_telemetry(&mut [(
        "type".to_string(),
        serde_json::to_value("property_changed").unwrap(),
    )])
    .ok();
}

fn set_code_bindings(
    element_url: slint::SharedString,
    element_version: i32,
    element_offset: i32,
    bindings: impl IntoIterator<Item = ui::CodeBinding>,
) -> bool {
    notify_property_changed();

    let Some(edit) = evaluate_bindings(element_url, element_version, element_offset, bindings)
    else {
        return false;
    };
    send_workspace_edit("Edit properties".to_string(), edit, true)
}

/// Turns whitespace into `-` and drops every character that would make the text an invalid Slint identifier.
fn normalize_element_id(text: slint::SharedString) -> slint::SharedString {
    normalize_identifier_text(&text).into()
}

/// Maps the byte offset `cursor` in `text` to the matching byte offset in its normalized form.
fn normalized_element_id_cursor(text: slint::SharedString, cursor: i32) -> i32 {
    let prefix =
        usize::try_from(cursor).ok().and_then(|cursor| text.get(..cursor)).unwrap_or(&text);
    normalize_identifier_text(prefix).len() as i32
}

fn normalize_identifier_text(text: &str) -> String {
    let mut id = String::new();
    for c in text.chars() {
        let c = if c.is_whitespace() { '-' } else { c };
        let len = id.len();
        id.push(c);
        if i_slint_compiler::lexer::lex_identifier(&id, &mut Default::default()) != id.len() {
            id.truncate(len);
        }
    }
    id
}

fn set_element_id(
    element_url: slint::SharedString,
    element_version: i32,
    element_offset: i32,
    new_id: slint::SharedString,
) {
    let Ok(element_url) = Url::parse(element_url.as_ref()) else { return };
    let element_version = if element_version < 0 { None } else { Some(element_version) };
    let element_offset = TextSize::from(element_offset as u32);

    let Some(document_cache) = document_cache() else { return };
    let Some(element) = document_cache.element_at_offset(&element_url, element_offset) else {
        return;
    };

    let Some(edits) = element.with_element_node(|node| {
        node.parent().and_then(syntax_nodes::SubElement::new).and_then(|node| {
            i_slint_editor_preview::editing::rename_element_id::rename_element_id(
                node,
                &new_id,
                document_cache.format,
            )
        })
    }) else {
        return;
    };
    send_workspace_edit(
        "Rename element".to_string(),
        i_slint_editor_preview::editing::create_workspace_edit(element_url, element_version, edits),
        true,
    );
}

fn show_component(name: slint::SharedString, url: slint::SharedString) {
    let name = name.to_string();
    let Ok(url) = Url::parse(url.as_ref()) else {
        return;
    };

    let Some(document_cache) = document_cache() else {
        return;
    };
    let Some(document) = document_cache.get_document(&url) else {
        return;
    };
    let Some(document) = document.node.as_ref() else {
        return;
    };

    let Some(identifier) = find_component_identifiers(document, &name).last().cloned() else {
        return;
    };

    let start = util::text_size_to_lsp_position(
        &identifier.source_file,
        identifier.text_range().start(),
        document_cache.format,
    );
    let lsp = PREVIEW_STATE.with_borrow(|ps| ps.to_lsp.borrow().clone().unwrap());
    lsp.ask_editor_to_show_document(url, lsp_types::Range::new(start, start), false).ok();
}

fn offset_to_lsp_position(url: &Url, offset: i32) -> Option<lsp_types::Position> {
    let offset = u32::try_from(offset).ok()?;
    let document_cache = document_cache()?;
    let document = document_cache.get_document(url)?;
    let document = document.node.as_ref()?;
    Some(util::text_size_to_lsp_position(
        &document.source_file,
        offset.into(),
        document_cache.format,
    ))
}

fn show_document_offset_range(url: slint::SharedString, start: i32, end: i32, take_focus: bool) {
    let Ok(url) = Url::parse(url.as_ref()) else {
        return;
    };
    if let (Some(s), Some(e)) =
        (offset_to_lsp_position(&url, start), offset_to_lsp_position(&url, end))
    {
        let lsp = PREVIEW_STATE.with_borrow(|ps| ps.to_lsp.borrow().clone().unwrap());
        lsp.ask_editor_to_show_document(url, lsp_types::Range::new(s, e), take_focus).ok();
    }
}

fn vscode_url(url: &Url, position: Option<lsp_types::Position>) -> Option<String> {
    if url.scheme() != "file" {
        return None;
    }
    let host = url.host_str().map(|host| format!("//{host}")).unwrap_or_default();
    let mut target = format!("vscode://file{host}{}", url.path());
    if let Some(position) = position {
        target.push_str(&format!(":{}:{}", position.line + 1, position.character + 1));
    }
    Some(target)
}

fn open_in_code_editor(url: slint::SharedString, offset: i32) {
    let Ok(url) = Url::parse(url.as_ref()) else {
        tracing::warn!("Cannot open {url} in the code editor: not a URL");
        return;
    };
    let Some(position) = offset_to_lsp_position(&url, offset) else {
        tracing::warn!(
            "Cannot open {url} in the code editor: offset {offset} is not in the document"
        );
        return;
    };
    open_in_vscode(&url, Some(position));
}

fn open_in_vscode(url: &Url, position: Option<lsp_types::Position>) {
    let Some(target) = vscode_url(url, position) else {
        tracing::warn!("Cannot open {url} in the code editor: not a local file");
        return;
    };
    ui::file_tree::open_with_default_application(std::ffi::OsStr::new(&target));
}

fn show_preview_for(name: slint::SharedString, url: slint::SharedString) {
    let name = name.to_string();
    let Ok(url) = Url::parse(url.as_ref()) else {
        return;
    };

    request_preview(PreviewComponent { url, component: Some(name) });
}

/// An item in the preview UI being dragged.
#[derive(Clone, PartialEq, Eq, Debug, Hash)]
enum DragItem {
    /// An existing element instance to be moved.
    MoveElementInstance { uri: SharedString, offset: u32 },
    /// A new component from the palette to be instantiated.
    NewComponent { kind: ui::ElementKind, type_name: SharedString, source_uri: SharedString },
}

fn new_component_data(type_name: SharedString, source_uri: SharedString) -> DataTransfer {
    let (kind, type_name) = if source_uri.is_empty() {
        let Some(entry) = element_catalog::entry(&type_name) else {
            return Default::default();
        };
        (entry.kind, entry.type_name.into())
    } else {
        if palette_component(&type_name, &source_uri).is_none() {
            return Default::default();
        }
        (ui::ElementKind::Component, type_name)
    };
    DragItem::NewComponent { kind, type_name, source_uri }.into()
}

/// Tried to convert a [`DataTransfer`] to a `DragItem`, but the data transfer's user data
/// was of the wrong type.
#[derive(Copy, Clone, PartialEq, Eq, Debug, Hash, Default)]
pub struct InvalidDataTransferForDragItem;

impl std::fmt::Display for InvalidDataTransferForDragItem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "`DataTransfer` user data was not `DropCommand`")
    }
}

impl TryFrom<DataTransfer> for DragItem {
    type Error = InvalidDataTransferForDragItem;

    fn try_from(value: DataTransfer) -> Result<Self, Self::Error> {
        value
            .user_data()
            .and_then(|any| any.downcast::<Self>().ok().as_deref().cloned())
            .ok_or(InvalidDataTransferForDragItem)
    }
}

impl From<DragItem> for DataTransfer {
    fn from(value: DragItem) -> Self {
        let mut out = DataTransfer::default();
        out.set_user_data(Rc::new(value));
        out
    }
}

fn can_drop_component(data: DataTransfer, x: f32, y: f32, on_drop_area: bool) -> bool {
    if !on_drop_area {
        return false;
    }

    if let Some((_, image)) = dropped_image(&data) {
        let geometry = image_drop_geometry(&image, LogicalPoint::new(x, y));
        set_drop_image(geometry.map(|geometry| (image, geometry)));
        return geometry.is_some();
    }

    let Ok(DragItem::NewComponent { type_name, source_uri, .. }) = data.try_into() else {
        return false;
    };

    let Some(document_cache) = document_cache() else {
        return false;
    };

    let position = LogicalPoint::new(x, y);

    let Some(component_instance) = component_instance() else {
        return false;
    };

    let Some(component) = palette_component(&type_name, &source_uri) else {
        return false;
    };

    drop_location::can_drop_at(&document_cache, &component_instance, position, &component)
}

fn palette_component(type_name: &str, source_uri: &str) -> Option<ComponentInformation> {
    PREVIEW_STATE.with_borrow(|preview_state| {
        preview_state
            .known_components
            .iter()
            .find(|component| {
                component.name == type_name
                    && !component.is_global
                    && !component.is_interface
                    && if source_uri.is_empty() {
                        component.is_builtin || component.is_std_widget
                    } else {
                        component
                            .defined_at
                            .as_ref()
                            .is_some_and(|position| position.url().as_str() == source_uri)
                    }
            })
            .cloned()
    })
}

fn drop_component(data: DataTransfer, x: f32, y: f32) {
    if let Some((path, image)) = dropped_image(&data) {
        drop_image(&path, &image, LogicalPoint::new(x, y));
        return;
    }

    let Ok(DragItem::NewComponent { kind, type_name, source_uri }) = data.try_into() else {
        return;
    };

    let Some(document_cache) = document_cache() else {
        return;
    };

    let position = LogicalPoint::new(x, y);

    let Some(component) = palette_component(&type_name, &source_uri) else {
        return;
    };

    let drop_result = drop_location::drop_at(&document_cache, position, &component)
        .map(|(e, d)| (e, d, component.name.clone()));

    if let Some((edit, inserted, component_name)) = drop_result {
        submit_component_drop(edit, inserted, component_name, kind);
    };
}

fn drop_component_with_geometry(
    data: DataTransfer,
    hit_position: LogicalPosition,
    position: LogicalPosition,
    size: LogicalSize,
) {
    let Ok(DragItem::NewComponent { kind, type_name, source_uri }) = data.try_into() else {
        return;
    };

    let Some(document_cache) = document_cache() else {
        return;
    };

    let hit_position = LogicalPoint::new(hit_position.x, hit_position.y);
    let geometry = LogicalRect::new(
        LogicalPoint::new(position.x, position.y),
        CoreLogicalSize::new(size.width, size.height),
    );

    let Some(component) = palette_component(&type_name, &source_uri) else {
        return;
    };

    let drop_result =
        drop_location::drop_at_with_geometry(&document_cache, hit_position, &component, geometry)
            .map(|(edit, data)| (edit, data, component.name.clone()));

    if let Some((edit, inserted, component_name)) = drop_result {
        submit_component_drop(edit, inserted, component_name, kind);
    };
}

fn dropped_image(data: &DataTransfer) -> Option<(std::path::PathBuf, slint::Image)> {
    let path = data.file_paths().ok()?.find(|path| ui::file_tree::is_image_file(path))?;
    let shown = PREVIEW_STATE
        .with_borrow(|preview_state| preview_state.api.upgrade())
        .map(|api| api.get_drop_image().image)
        .filter(|image| image.path() == Some(path));
    let image = match shown {
        Some(image) => image,
        None => slint::Image::load_from_path(path).ok()?,
    };
    Some((path.to_path_buf(), image))
}

fn image_drop_geometry(image: &slint::Image, position: LogicalPoint) -> Option<LogicalRect> {
    let size = image.size();
    if size.width == 0 || size.height == 0 {
        return None;
    }
    drop_location::image_drop_geometry(
        &*document_cache()?,
        position,
        &palette_component("Image", "")?,
        CoreLogicalSize::new(size.width as f32, size.height as f32),
    )
}

fn drop_image(path: &Path, image: &slint::Image, position: LogicalPoint) {
    let Some(geometry) = image_drop_geometry(image, position) else {
        return;
    };
    let Some(document_cache) = document_cache() else {
        return;
    };
    let Some(mut component) = palette_component("Image", "") else {
        return;
    };
    let Some(slint_file) = PREVIEW_STATE
        .with_borrow(|preview_state| preview_state.current_component())
        .and_then(|current| current.url.to_file_path().ok())
    else {
        return;
    };
    let Some(image_path) = image_in_project(path, &slint_file) else {
        return;
    };
    let Some(source) = ui::file_tree::image_url_expression(&slint_file, &image_path) else {
        return;
    };
    component.default_properties =
        vec![i_slint_editor_preview::editing::PropertyChange::new("source", source)];

    if let Some((edit, inserted)) =
        drop_location::drop_at_with_geometry(&document_cache, position, &component, geometry)
    {
        submit_component_drop(edit, inserted, component.name, ui::ElementKind::Image);
    }
}

fn project_directory(project_root: Option<&Url>, slint_file: &Path) -> Option<std::path::PathBuf> {
    project_root
        .and_then(|root| root.to_file_path().ok())
        .or_else(|| slint_file.parent().map(Path::to_path_buf))
}

fn image_in_project(image: &Path, slint_file: &Path) -> Option<std::path::PathBuf> {
    let project_root = PREVIEW_STATE.with_borrow(|preview_state| {
        project_directory(preview_state.current_project_root.as_ref(), slint_file)
    })?;
    project_image(image, &project_root)
}

fn project_image(image: &Path, project_root: &Path) -> Option<std::path::PathBuf> {
    let project_root = std::fs::canonicalize(project_root).ok()?;
    let image = std::fs::canonicalize(image).ok()?;
    if image.starts_with(&project_root) {
        return Some(image);
    }

    let contents = std::fs::read(&image).ok()?;
    let directory = project_root.join("images");
    let stem = image.file_stem()?.to_string_lossy();
    let extension =
        image.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
    std::fs::create_dir_all(&directory).ok()?;
    (0..).find_map(|index| {
        let suffix = if index == 0 { String::new() } else { format!("-{index}") };
        let candidate = directory.join(format!("{stem}{suffix}{extension}"));
        match std::fs::metadata(&candidate) {
            Err(_) => Some(std::fs::write(&candidate, &contents).ok().map(|_| candidate)),
            Ok(metadata) if metadata.len() != contents.len() as u64 => None,
            Ok(_) => (std::fs::read(&candidate).ok()? == contents).then_some(Some(candidate)),
        }
    })?
}

fn select_after_edit(location: ElementLocation, editing_text: bool) -> impl FnOnce(EditOutcome) {
    move |outcome| {
        if matches!(outcome, EditOutcome::Applied) {
            set_selected_element(
                Some(ElementSelection { location, instance_index: 0, editing_text }),
                SelectionNotification::Now,
            );
        }
    }
}

fn submit_component_drop(
    edit: lsp_types::WorkspaceEdit,
    inserted: ElementLocation,
    component_name: String,
    kind: ui::ElementKind,
) {
    if send_workspace_edit(format!("Add element {component_name}"), edit, false) {
        set_selected_element(
            Some(ElementSelection {
                location: inserted,
                instance_index: 0,
                editing_text: kind == ui::ElementKind::Text,
            }),
            SelectionNotification::AfterUpdate,
        );
    }
}

fn placeholder_node_text(selected: &i_slint_editor_preview::ElementRcNode) -> String {
    let Some(parent) = selected.parent() else {
        return Default::default();
    };

    if parent.layout_kind() != ui::LayoutKind::None && parent.children().len() == 1 {
        return format!("Rectangle {{ /* {} */ }}", i_slint_editor_preview::NODE_IGNORE_COMMENT);
    }

    Default::default()
}

fn delete_selected_element() {
    let Some(selected) = selected_element() else {
        return;
    };

    let Some(url) = selected.location.path.to_url() else {
        return;
    };

    let version = PREVIEW_STATE
        .with_borrow(|preview_state| preview_state.source_code.get(&url).and_then(|e| e.version));

    let Some(selected_node) = selected.as_element_node() else {
        return;
    };

    let Some(document_cache) = document_cache() else { return };

    let range =
        selected_node.with_decorated_node(|n| util::node_to_lsp_range(&n, document_cache.format));

    // Insert a placeholder node into layouts if those end up empty:
    let new_text = placeholder_node_text(&selected_node);

    let edit = i_slint_editor_preview::editing::create_workspace_edit(
        url,
        version,
        vec![lsp_types::TextEdit { range, new_text }],
    );

    send_workspace_edit("Delete element".to_string(), edit, true);
}

fn wrap_selected_element_in_layout(layout: SharedString) {
    let Some(selected) = selected_element() else {
        return;
    };
    let Some(selected_node) = selected.as_element_node() else {
        return;
    };
    let Some(document_cache) = document_cache() else { return };

    let import_file = get_component_info(&layout)
        .and_then(|info| info.import_file_name(&selected.location.path.to_url()));
    let Some((edit, inserted)) = drop_location::create_wrap_in_layout_workspace_edit(
        &document_cache,
        &selected_node,
        &layout,
        &import_file,
    ) else {
        return;
    };

    if send_workspace_edit(format!("Wrap in {layout}"), edit, true) {
        set_selected_element(
            Some(ElementSelection { location: inserted, instance_index: 0, editing_text: false }),
            SelectionNotification::AfterUpdate,
        );
    }
}

fn copy_selected_element() -> bool {
    let Some(selected_node) = selected_element().and_then(|s| s.as_element_node()) else {
        return false;
    };
    let text = drop_location::element_clipboard_text(&selected_node);
    i_slint_backend_selector::with_platform(|platform| {
        platform.set_clipboard_text(&text, Clipboard::DefaultClipboard);
        Ok(())
    })
    .inspect_err(|err| tracing::warn!("Failed to copy element to clipboard: {err}"))
    .is_ok()
}

fn cut_selected_element() {
    if copy_selected_element() {
        delete_selected_element();
    }
}

fn paste_element(at_pointer: bool, x: f32, y: f32) {
    let Some(document_cache) = document_cache() else { return };
    let Some(text) = i_slint_backend_selector::with_platform(|platform| {
        Ok(platform.clipboard_text(Clipboard::DefaultClipboard))
    })
    .ok()
    .flatten() else {
        return;
    };

    let paste_edit = if at_pointer {
        drop_location::create_paste_element_at_workspace_edit(
            &document_cache,
            LogicalPoint::new(x, y),
            &text,
            &get_component_info,
        )
    } else {
        selected_element().and_then(|s| s.as_element_node()).and_then(|selected_node| {
            drop_location::create_paste_element_workspace_edit(
                &document_cache,
                &selected_node,
                &text,
                &get_component_info,
            )
        })
    };
    let Some((edit, inserted)) = paste_edit else {
        return;
    };
    if drop_location::workspace_edit_compiles(&document_cache, &edit)
        != CompilationResult::ChangeCompiles
    {
        return;
    }

    element_selection::select_element_at_source_code_position(
        inserted,
        None,
        SelectionNotification::AfterUpdate,
    );
    send_workspace_edit("Paste element".to_string(), edit, false);
}

fn resize_selected_element(x: f32, y: f32, width: f32, height: f32) {
    let Some(element_selection) = &selected_element() else {
        return;
    };
    let Some(element_node) = element_selection.as_element_node() else {
        return;
    };

    let Some((edit, label)) = resize_selected_element_impl(
        &element_node,
        element_selection.instance_index,
        LogicalRect::new(LogicalPoint::new(x, y), CoreLogicalSize::new(width, height)),
    ) else {
        return;
    };

    send_workspace_edit(label, edit, true);
}

fn persist_selected_element_geometry() -> bool {
    let Some(element_selection) = &selected_element() else {
        return false;
    };
    let Some(element_node) = element_selection.as_element_node() else {
        return false;
    };

    let Some((edit, label)) = persist_selected_element_geometry_impl(&element_node) else {
        return false;
    };

    send_workspace_edit(label, edit, true)
}

fn rotate_selected_element(angle: f32) {
    let Some(element_selection) = &selected_element() else { return };
    let Some(element_node) = element_selection.as_element_node() else { return };

    let Some((edit, label)) =
        rotate_selected_element_impl(&element_node, element_selection.instance_index, angle)
    else {
        return;
    };

    send_workspace_edit(label, edit, true);
}

fn rotate_selected_element_impl(
    element_node: &ElementRcNode,
    instance_index: usize,
    angle: f32,
) -> Option<(lsp_types::WorkspaceEdit, String)> {
    let rotation = override_selected_element_rotation_impl(element_node, instance_index, angle)?;

    let ElementLocation { path, offset } = element_node.location();
    let url = path.to_url()?;
    let document_cache = document_cache()?;

    let version = document_cache.document_version(&url);

    properties::update_element_properties(
        &document_cache,
        i_slint_editor_preview::editing::VersionedPosition::new(
            VersionedUrl::new(url, version),
            offset,
        ),
        vec![i_slint_editor_preview::editing::PropertyChange::new(
            "transform-rotation",
            format!("{rotation}deg"),
        )],
    )
    .map(|edit| (edit, "Rotating element".to_owned()))
}

fn override_selected_element_rotation(angle: f32) {
    let Some(element_selection) = &selected_element() else { return };
    let Some(element_node) = element_selection.as_element_node() else { return };
    let _ = override_selected_element_rotation_impl(
        &element_node,
        element_selection.instance_index,
        angle,
    );
}

/// Returns the applied parent-relative rotation in degrees, which the caller can commit to the
/// source, or `None` when the element has no rotation debug hook to override.
fn override_selected_element_rotation_impl(
    element_node: &ElementRcNode,
    instance_index: usize,
    angle: f32,
) -> Option<f64> {
    tracing::trace!("Setting rotation preview angle: {angle}");

    let component_instance = component_instance()?;

    // `transform-rotation` is relative to the element's parent, so subtract the parent's
    // absolute rotation. Like `parent_origin` for the geometry override, the parent's rotation
    // rides along on the selected instance's geometry, so we don't have to guess which parent
    // instance the element belongs to.
    let Some(geometry) = element_node.geometries(&component_instance).get(instance_index).cloned()
    else {
        tracing::debug!("Selected element does not have geometry, refusing to override rotation");
        return None;
    };

    // Round to whole degrees, matching the value committed on release.
    let new_rotation = (angle - geometry.parent_rotation()).round() as f64;
    let current_rotation = (geometry.angle - geometry.parent_rotation()).round() as f64;
    if new_rotation == current_rotation {
        return Some(new_rotation);
    }

    PREVIEW_STATE.with_borrow(|preview_state| {
        let overrides = &preview_state.debug_hook_overrides;
        let id = element_node.property("transform-rotation");
        let Some(rotation_override) = overrides.lookup(&id) else {
            tracing::debug!(
                "Element does not have a transform-rotation debug hook, cannot override rotation"
            );
            return None;
        };
        rotation_override.set(Some(slint_interpreter::Value::Number(new_rotation).into()));
        Some(())
    })?;

    component_instance.window().request_redraw();
    Some(new_rotation)
}

fn geometry_result(geometry: Option<LogicalRect>) -> ui::GeometryResult {
    let Some(geometry) = geometry else { return ui::GeometryResult::default() };
    ui::GeometryResult {
        valid: true,
        geometry: ui::Geometry {
            x: geometry.origin.x,
            y: geometry.origin.y,
            width: geometry.width(),
            height: geometry.height(),
        },
    }
}

fn root_geometry_to_parent_geometry(geometry: ui::Geometry) -> ui::GeometryResult {
    geometry_result((|| {
        let element_selection = selected_element()?;
        let element_node = element_selection.as_element_node()?;
        let component_instance = component_instance()?;
        let current_geometry = element_node.geometries(&component_instance);
        let current_geometry = current_geometry.get(element_selection.instance_index)?;
        parent_relative_rect(
            current_geometry,
            LogicalPoint::new(geometry.x, geometry.y),
            CoreLogicalSize::new(geometry.width, geometry.height),
        )
    })())
}

fn override_selected_element_geometry(
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    coordinate_space: ui::CoordinateSpace,
) -> ui::GeometryResult {
    geometry_result((|| {
        let element_selection = selected_element()?;
        let element_node = element_selection.as_element_node()?;
        override_selected_element_geometry_impl(
            &element_node,
            element_selection.instance_index,
            LogicalRect::new(LogicalPoint::new(x, y), CoreLogicalSize::new(width, height)),
            coordinate_space,
        )
    })())
}

/// Maps the selection frame's root-space rectangle back into the element's parent coordinate
/// system, where it can be written to the source `x`, `y`, `width` and `height`.
///
/// Returns `None` when the frame does not describe the element,
/// which is the case once a non-uniform scale and a rotation shear it into a parallelogram.
fn parent_relative_rect(
    geometry: &slint_interpreter::highlight::HighlightedRect,
    origin: LogicalPoint,
    size: CoreLogicalSize,
) -> Option<LogicalRect> {
    if !geometry.renders_as_rectangle {
        return None;
    }

    // `is_normal` rejects the degenerate frames that `inverse` still inverts.
    if !geometry.parent_transform.determinant().is_normal() {
        return None;
    }
    let to_parent = geometry.parent_transform.inverse()?;

    // The frame is measured in rendered pixels, the source in the parent's units.
    // `rect` is the rendered size, so its ratio to `local_rect` is everything that scales the
    // element, its own transform included.
    let scale_x = geometry.rect.width() / geometry.local_rect.width();
    let scale_y = geometry.rect.height() / geometry.local_rect.height();
    if !scale_x.is_normal() || !scale_y.is_normal() {
        return None;
    }
    let local_size = CoreLogicalSize::new(size.width / scale_x, size.height / scale_y);

    // Only the distance dragged has to cross into the parent's frame: wherever the element's
    // transform puts its rendered center, that center travels with the element.
    let dragged: LogicalVector =
        LogicalPoint::new(origin.x + size.width / 2., origin.y + size.height / 2.)
            - geometry.rect.center();
    let center = geometry.local_rect.center() + to_parent.transform_vector(dragged.cast()).cast();
    Some(LogicalRect::new(
        LogicalPoint::new(center.x - local_size.width / 2., center.y - local_size.height / 2.),
        local_size,
    ))
}

fn override_selected_element_geometry_impl(
    element_node: &ElementRcNode,
    instance_index: usize,
    rect: LogicalRect,
    coordinate_space: ui::CoordinateSpace,
) -> Option<LogicalRect> {
    tracing::trace!("Setting geometry preview: {rect:?} in {coordinate_space:?}");
    let component_instance = component_instance()?;

    // The parent frame rides along on the selected instance's geometry, so we don't have to
    // guess which parent instance contains the dragged point (which breaks once the element is
    // dragged outside of its parent).
    let geometry = element_node.geometries(&component_instance).get(instance_index).cloned()?;
    if !geometry.renders_as_rectangle {
        tracing::debug!("Refusing to override geometry of a sheared element");
        return None;
    }
    let (new_rect, round) = match coordinate_space {
        ui::CoordinateSpace::Root => {
            (parent_relative_rect(&geometry, rect.origin, rect.size)?, true)
        }
        ui::CoordinateSpace::Parent => (rect, false),
    };
    let current_rect = geometry.local_rect;
    let values = [
        ("x", new_rect.origin.x as f64, current_rect.origin.x as f64),
        ("y", new_rect.origin.y as f64, current_rect.origin.y as f64),
        ("width", new_rect.width() as f64, current_rect.width() as f64),
        ("height", new_rect.height() as f64, current_rect.height() as f64),
    ];
    let values = values
        .into_iter()
        .filter_map(|(name, new_value, current_value)| {
            let new_value = match round {
                true if (new_value - current_value).abs() < 0.01 => current_value,
                true => new_value.round(),
                false => new_value,
            };
            (new_value != current_value).then_some((name, new_value))
        })
        .collect::<Vec<_>>();

    let location = element_node.location();
    PREVIEW_STATE.with_borrow(|preview_state| {
        let overrides = &preview_state.debug_hook_overrides;
        let property_overrides = values
            .into_iter()
            .map(|(name, value)| {
                let property_override = overrides.interpreter_hook(&location.property(name))?;
                Some((property_override, value))
            })
            .collect::<Option<Vec<_>>>()?;
        for (property_override, value) in property_overrides {
            property_override.set(Some(slint_interpreter::Value::Number(value).into()));
        }
        Some(())
    })?;

    component_instance.window().request_redraw();
    element_node.geometries(&component_instance).get(instance_index).map(|geometry| geometry.rect)
}

fn corner_radius_property(corner: ui::CanvasCorner) -> &'static str {
    match corner {
        ui::CanvasCorner::TopLeft => "border-top-left-radius",
        ui::CanvasCorner::TopRight => "border-top-right-radius",
        ui::CanvasCorner::BottomLeft => "border-bottom-left-radius",
        ui::CanvasCorner::BottomRight => "border-bottom-right-radius",
    }
}

fn override_selected_element_border_radius(
    corner: ui::CanvasCorner,
    length: f32,
    single_corner: bool,
) {
    let Some(selection) = selected_element() else { return };
    let Some(node) = selection.as_element_node() else { return };
    let Some(instance) = component_instance() else { return };

    PREVIEW_STATE.with_borrow(|state| {
        for name in inspector::CORNERS {
            let value = (!single_corner || name == corner_radius_property(corner))
                .then_some(slint_interpreter::Value::Number(length.into()));
            state.debug_hook_overrides.set_override(&node.property(name), value);
        }
    });
    instance.window().request_redraw();
}

fn persist_selected_element_border_radius() {
    let Some(element_selection) = &selected_element() else {
        return;
    };
    let Some(element_node) = element_selection.as_element_node() else {
        return;
    };

    // They all have the same size anyway:
    let location = element_node.location();

    // Apply the overrides permanently
    let source_properties = properties::get_properties(&element_node, properties::LayoutKind::None);
    let source_expression = |name: &str| {
        source_properties.iter().find(|property| property.name == name).and_then(|property| {
            property
                .defined_at
                .as_ref()
                .map(|definition| definition.code_block_or_expression.to_string().trim().to_owned())
        })
    };
    let geometry_changes = PREVIEW_STATE.with_borrow(|preview_state| {
        let overrides = &preview_state.debug_hook_overrides;

        inspector::CORNERS
            .into_iter()
            .filter_map(|property| {
                let value = format!("{}px", overrides.finite_number(&location.property(property))?);
                (source_expression(property).as_deref() != Some(value.as_str()))
                    .then(|| i_slint_editor_preview::editing::PropertyChange::new(property, value))
            })
            .collect::<Vec<_>>()
    });
    let geometry_changes = inspector::normalize_corner_radii(&element_node, geometry_changes);

    if geometry_changes.is_empty() {
        return;
    }

    let Some(url) = location.path.to_url() else {
        return;
    };
    let Some(document_cache) = document_cache() else {
        return;
    };

    let version = document_cache.document_version(&url);

    let Some((updates, _)) = properties::update_element_properties(
        &document_cache,
        i_slint_editor_preview::editing::VersionedPosition::new(
            VersionedUrl::new(url, version),
            location.offset,
        ),
        geometry_changes,
    )
    .map(|edit| (edit, "Changing border radius".to_owned())) else {
        return;
    };

    send_workspace_edit("Changing border radius".to_string(), updates, false);
}

fn resize_selected_element_impl(
    element_node: &ElementRcNode,
    instance_index: usize,
    rect: LogicalRect,
) -> Option<(lsp_types::WorkspaceEdit, String)> {
    // apply as override, then commit.
    override_selected_element_geometry_impl(
        element_node,
        instance_index,
        rect,
        ui::CoordinateSpace::Root,
    )?;

    persist_selected_element_geometry_impl(element_node)
}

fn persist_selected_element_geometry_impl(
    element_node: &ElementRcNode,
) -> Option<(lsp_types::WorkspaceEdit, String)> {
    let location = element_node.location();

    let properties = ["x", "y", "width", "height"];
    let geometry_changes = PREVIEW_STATE.with_borrow(|preview_state| {
        let overrides = &preview_state.debug_hook_overrides;

        properties
            .into_iter()
            .filter_map(|property| {
                overrides.finite_number(&location.property(property)).map(|value| {
                    i_slint_editor_preview::editing::PropertyChange::new(
                        property,
                        format!("{}px", (value * 4.).round() / 4.),
                    )
                })
            })
            .collect::<Vec<_>>()
    });

    if geometry_changes.is_empty() {
        return None;
    }

    let url = location.path.to_url()?;
    let document_cache = document_cache()?;

    let version = document_cache.document_version(&url);

    properties::update_element_properties(
        &document_cache,
        i_slint_editor_preview::editing::VersionedPosition::new(
            VersionedUrl::new(url, version),
            location.offset,
        ),
        geometry_changes,
    )
    .map(|edit| (edit, "Repositioning element".to_owned()))
}

#[derive(Debug, Clone, Eq, PartialEq)]
enum CompilationResult {
    ChangeCompiles,
    ChangeFails,
    NoChange,
}

fn workspace_edit_source_file(
    document_cache: &i_slint_editor_preview::DocumentCache,
    source_code: &SourceCodeCache,
    url: &lsp_types::Url,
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

enum EditOutcome {
    Applied,
    Superseded,
    Failed,
}

type EditCallback = Box<dyn FnOnce(EditOutcome)>;

fn send_workspace_edit(label: String, edit: lsp_types::WorkspaceEdit, test_edit: bool) -> bool {
    send_workspace_edit_impl(label, edit, test_edit, None)
}

/// Run the callback once the preview has processed the staged edit or the edit fails.
/// Only changes to the previewed file enter its history and get a callback.
fn send_workspace_edit_with_callback(
    label: String,
    edit: lsp_types::WorkspaceEdit,
    test_edit: bool,
    callback: impl FnOnce(EditOutcome) + 'static,
) -> bool {
    send_workspace_edit_impl(label, edit, test_edit, Some(Box::new(callback)))
}

fn send_workspace_edit_impl(
    label: String,
    edit: lsp_types::WorkspaceEdit,
    test_edit: bool,
    callback: Option<EditCallback>,
) -> bool {
    let Some(document_cache) = document_cache() else {
        return false;
    };
    let mut fingerprints = std::collections::BTreeMap::new();
    let result = PREVIEW_STATE.with_borrow(|state| {
        let sources = text_edit::EditIterator::new(&edit)
            .map(|(document, _)| document.uri)
            .collect::<HashSet<_>>()
            .into_iter()
            .map(|url| {
                let source = workspace_edit_source_file(&document_cache, &state.source_code, &url)?;
                fingerprints.insert(url.clone(), crate::fingerprint(source.source()?.as_bytes()));
                Some((url, source))
            })
            .collect::<Option<HashMap<_, _>>>()?;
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
        Some((url, Rc::<str>::from(edited.contents.as_str())))
    });
    let documents: Vec<_> = result.iter().map(|edited| edited.url.clone()).collect();

    if test_edit {
        let test_result = drop_location::edited_text_compiles(&document_cache, result);
        match test_result {
            CompilationResult::ChangeCompiles => {}
            CompilationResult::ChangeFails => return false,
            CompilationResult::NoChange => return true,
        }
    }

    PREVIEW_STATE.with_borrow_mut(|preview_state| {
        if !undo_redo::text_edit_ready(preview_state) {
            tracing::debug!(%label, "Preview: waiting for current source before editing");
            return false;
        }
        if let Some((url, contents)) = proposed {
            preview_state.history.stage(&url, contents, callback);
        } else if callback.is_some() {
            tracing::warn!(
                %label,
                preview = ?preview_state.current_component().map(|c| c.url),
                ?documents,
                "Skipping edit callback because the edit doesn't touch the previewed file"
            );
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

fn change_style() {
    // The user picked a style in the ComboBox; remember it as the requested
    // style so the next build uses it.
    let style = get_current_style();
    let Some(current) = PREVIEW_STATE.with_borrow_mut(|preview_state| {
        preview_state.config.overrides.style = Some(style);
        preview_state.current_component()
    }) else {
        return;
    };

    load_preview(current, LoadBehavior::Reload);
}

fn start_parsing() {
    ui::diagnostics::set_compiling(true);
}

fn finish_parsing() {
    ui::diagnostics::set_compiling(false);
}

fn previewed_component_changed() {
    // TODO: Return early on !success (see previous finish_parsing implementation)
    let (Some(previewed_url), preview_component, source_code) =
        PREVIEW_STATE.with_borrow(|preview_state| {
            let pc = preview_state.current_component();
            (
                pc.as_ref().map(|pc| pc.url.clone()),
                pc.as_ref().and_then(|pc| pc.component.clone()),
                preview_state.source_code.clone(),
            )
        })
    else {
        return;
    };

    if let Some(document_cache) = document_cache() {
        let mut document_cache = document_cache.snapshot().unwrap();

        for (url, cache_entry) in &source_code {
            if SourcePath::from_url(url).file_name()
                == Some(i_slint_compiler::project_file::FILE_NAME)
            {
                continue;
            }
            let mut diag = diagnostics::BuildDiagnostics::default();
            if document_cache.get_document(url).is_none() {
                i_slint_editor_preview::util::poll_once(document_cache.load_url(
                    url,
                    cache_entry.version,
                    cache_entry.code.to_string(),
                    &mut diag,
                ));
            }
        }

        let uses_widgets = document_cache.uses_widgets(&previewed_url);

        let mut components = Vec::new();
        component_catalog::builtin_components(&document_cache, &mut components);
        component_catalog::all_exported_components(
            &document_cache,
            &mut |ci| !ci.is_global && !ci.is_interface,
            &mut components,
        );
        for widget in element_catalog::WIDGETS {
            if !components.iter().any(|ci| ci.is_std_widget && ci.name == widget.type_name) {
                components.push(component_catalog::std_widgets_info(widget.type_name, false));
            }
        }

        for url in document_cache.all_urls().filter(|u| u.scheme() != "builtin") {
            component_catalog::file_local_components(&document_cache, &url, &mut components);
        }

        apply_live_preview_data();

        let root_element = PREVIEW_STATE.with_borrow_mut(|preview_state| {
            preview_state.known_components = components;

            let document_cache = Rc::new(document_cache);
            preview_state.document_cache.borrow_mut().replace(Some(document_cache.clone()));

            let preview_data = preview_state
                .component_instance()
                .map(|component_instance| {
                    preview_data::query_preview_data_properties_and_callbacks(&component_instance)
                })
                .unwrap_or_default();

            if let Some(api) = preview_state.api.upgrade() {
                let properties_api = preview_state.properties.upgrade().unwrap();
                if let Some(editor_ui) = &preview_state.editor_ui {
                    let win = i_slint_core::window::WindowInner::from_pub(editor_ui.window())
                        .window_adapter();
                    let palettes =
                        ui::palette::collect_palette(&document_cache, &previewed_url, &win);
                    ui::palette::set_palette(&properties_api, palettes);
                }
                ui::ui_set_uses_widgets(&api, uses_widgets);
                ui::ui_set_project_components(&api, &preview_state.known_components);
                let component =
                    document_cache.component(&previewed_url, preview_component.as_deref());
                let root_element = component
                    .as_ref()
                    .and_then(|component| component.node.as_ref())
                    .map(|node| node.Element())
                    .map(|element| ElementLocation {
                        path: element.source_file.path().clone(),
                        offset: element.text_range().start(),
                    });
                let project_directory = previewed_url.to_file_path().ok().and_then(|file| {
                    project_directory(preview_state.current_project_root.as_ref(), &file)
                });
                outline::reset_outline(
                    &api,
                    component,
                    document_cache.clone(),
                    project_directory.as_deref(),
                );
                ui::ui_set_preview_data(&api, preview_data, preview_component.clone());
                return root_element;
            }
            None
        });

        let select_root_element = PREVIEW_STATE.with_borrow_mut(|preview_state| {
            let select = preview_state.select_root_element
                && preview_state.selected.is_none()
                && preview_state.text_edit_session.is_none();
            preview_state.select_root_element = false;
            select
        });
        if select_root_element && let Some(root_element) = root_element {
            element_selection::select_element_at_source_code_position(
                root_element,
                None,
                SelectionNotification::Never,
            );
        }
    }
}

fn config_changed(config: PreviewConfig) {
    let Some((current, config)) = PREVIEW_STATE.with_borrow_mut(move |preview_state| {
        (preview_state.config != config).then(|| {
            preview_state.config = config.clone();

            (preview_state.current_component(), preview_state.config.clone())
        })
    }) else {
        return;
    };

    if let Some(hide_ui) = config.hide_ui {
        set_show_preview_ui(!hide_ui);
    }

    if let Some(current) = current {
        load_preview(current, LoadBehavior::Reload);
    }
}

/// If the file is in the cache, returns it.
///
/// If the file is not known, return a NotFound error:
/// Usually the LSP side will load the file and inform us about it soon.
/// Otherwise the file is indeed missing.
///
/// In any way, register it as a dependency
fn get_url_from_cache(url: &Url) -> std::io::Result<SourceCodeCacheEntry> {
    PREVIEW_STATE.with_borrow_mut(|state| {
        state.dependencies.insert(url.clone());
        state
            .source_code
            .get(url)
            .cloned()
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, "File not found"))
    })
}

fn load_compile_source(
    path: &SourcePath,
    inputs: Option<&RefCell<SourceCodeCache>>,
) -> std::io::Result<(SourceFileVersion, String)> {
    let url = path.to_url().ok_or_else(|| std::io::Error::other("Expected a source URL"))?;
    let entry = get_url_from_cache(&url)?;
    let result = (entry.version, entry.code.to_string());
    if let Some(inputs) = inputs {
        inputs.borrow_mut().insert(url, entry);
    }
    Ok(result)
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum LoadBehavior {
    /// We reload the preview, most likely because a file has changed
    Reload,
    /// Load the preview and make the window visible if it wasn't already.
    LoadWithoutLiveData,
    /// We show the preview because the user asked for it. The UI should become visible and focused if it wasn't already
    BringWindowToFront,
}

pub fn reload_preview() {
    let pc = PREVIEW_STATE
        .with_borrow(|preview_state| preview_state.current_previewed_component.clone());

    let Some(pc) = pc else {
        return;
    };

    load_preview(pc, LoadBehavior::LoadWithoutLiveData);
}

async fn reload_timer_function(project_generation: u64) {
    tracing::debug!("Preview: reload task started");
    if !is_current_project_generation(project_generation) {
        return;
    }
    loop {
        let Some((preview_component, config, behavior, project_generation)) = PREVIEW_STATE
            .with_borrow_mut(|preview_state| {
                tracing::debug!(
                    current_component = ?preview_state.current_previewed_component,
                    loading_state = ?preview_state.loading_state,
                    load_behavior = ?preview_state.current_load_behavior,
                    "Preview: taking queued reload"
                );
                let behavior = preview_state.current_load_behavior.take()?;
                let preview_component = preview_state.current_component()?;

                assert_eq!(preview_state.loading_state, PreviewFutureState::PreLoading);

                preview_state.loading_state = PreviewFutureState::Loading;
                preview_state.dependencies.clear();

                Some((
                    preview_component,
                    preview_state.config.clone(),
                    behavior,
                    preview_state.project_generation,
                ))
            })
        else {
            tracing::debug!("Preview: no queued component to reload");
            PREVIEW_STATE
                .with_borrow_mut(|state| state.loading_state = PreviewFutureState::Pending);
            break;
        };
        // An empty style lets the compiler apply its own default (and SLINT_STYLE);
        // the ComboBox is updated to the resolved style once the build finishes.
        let style = config.overrides.style.clone().unwrap_or_default();

        match reload_preview_impl(preview_component, behavior, style, config, project_generation)
            .await
        {
            Ok(()) => {}
            Err(e) => {
                tracing::debug!("Preview reload failed: {}", e);
                PREVIEW_STATE.with_borrow_mut(|preview_state| {
                    preview_state.loading_state = PreviewFutureState::Pending;
                });
                tracing::error!("{e}");
                std::process::exit(3);
            }
        }

        if !is_current_project_generation(project_generation) {
            return;
        }

        match PREVIEW_STATE.with_borrow(|preview_state| preview_state.loading_state) {
            PreviewFutureState::Loading => {
                PREVIEW_STATE.with_borrow_mut(|preview_state| {
                    preview_state.loading_state = PreviewFutureState::Pending;
                });
                break;
            }
            PreviewFutureState::NeedsReload => {
                PREVIEW_STATE.with_borrow_mut(|preview_state| {
                    preview_state.loading_state = PreviewFutureState::PreLoading;
                });
                continue;
            }
            PreviewFutureState::Pending | PreviewFutureState::PreLoading => unreachable!(),
        };
    }

    preview_instance_ready();
}

fn preview_instance_ready() {
    let (selection, notify_editor) = PREVIEW_STATE.with_borrow_mut(|state| {
        (
            state
                .text_edit_session
                .as_ref()
                .map(|session| session.target.clone())
                .or_else(|| state.selected.clone()),
            std::mem::take(&mut state.notify_editor_about_selection_after_update),
        )
    });
    if let Some(selection) = selection {
        element_selection::restore_selection(selection, SelectionNotification::Never);
    }
    inline_text_edit::refresh();
    if notify_editor {
        notify_restored_selection();
    }
    undo_redo::finish_edit();
}

fn notify_restored_selection() {
    let lsp = PREVIEW_STATE.with_borrow(|state| state.to_lsp.borrow().clone());
    let Some(lsp) = lsp else { return };
    let Some(selection) = selected_element() else {
        lsp.send(&PreviewToLspMessage::ClearHighlight).ok();
        return;
    };
    let Some(element_node) = selection.as_element_node() else { return };
    let format = PREVIEW_STATE.with_borrow(|state| state.format());
    let (path, position) = element_node.with_element_node(|node| {
        let source_file = &node.source_file;
        (
            source_file.path().to_url(),
            util::text_size_to_lsp_position(source_file, selection.location.offset, format),
        )
    });
    if let Some(url) = path {
        lsp.ask_editor_to_show_document(url, lsp_types::Range::new(position, position), false).ok();
    }
}

fn hovered_element_changed(source_uri: SharedString, offset: i32) {
    let lsp = PREVIEW_STATE.with_borrow(|state| state.to_lsp.borrow().clone());
    let Some(lsp) = lsp else { return };
    let (url, offset) = if source_uri.is_empty() {
        (None, 0)
    } else {
        (Url::parse(&source_uri).ok(), u32::try_from(offset).unwrap_or_default())
    };
    lsp.send(&PreviewToLspMessage::HighlightInRunPreview { url, offset }).ok();
}

pub fn load_preview(preview_component: PreviewComponent, behavior: LoadBehavior) {
    inspector::invalidate_fill();
    tracing::debug!(
        "Preview: load url={}, component={:?}, behavior={:?}",
        preview_component.url,
        preview_component.component,
        behavior
    );
    PREVIEW_STATE.with_borrow_mut(|preview_state| {
        match behavior {
            LoadBehavior::Reload => {
                if preview_state.component_instance().is_some() {
                    preview_state.set_preview_availability(ui::PreviewAvailability::Stale);
                }
            }
            LoadBehavior::LoadWithoutLiveData | LoadBehavior::BringWindowToFront => {
                preview_state.set_current_component(preview_component)
            }
        }

        preview_state.current_load_behavior = Some(behavior);

        tracing::debug!(loading_state = ?preview_state.loading_state, "Preview: scheduling reload");

        match preview_state.loading_state {
            PreviewFutureState::Pending => {}
            PreviewFutureState::Loading => {
                preview_state.loading_state = PreviewFutureState::NeedsReload;
                return;
            }
            PreviewFutureState::NeedsReload | PreviewFutureState::PreLoading => {
                return;
            }
        }
        preview_state.loading_state = PreviewFutureState::PreLoading;
        let project_generation = preview_state.project_generation;

        preview_state
            .preview_loading_delay_timer
            .get_or_insert_with(|| {
                let timer = slint::Timer::default();
                timer.start(
                    slint::TimerMode::SingleShot,
                    i_slint_live_preview::REBUILD_DEBOUNCE,
                    move || {
                        tracing::debug!("Preview: reload timer fired");
                        if let Err(error) =
                            slint::spawn_local(reload_timer_function(project_generation))
                        {
                            tracing::error!(%error, "Preview: failed to spawn reload");
                        }
                    },
                );
                timer
            })
            .restart();
    });
}

/// A successful compilation of the previewed component.
struct Compiled {
    definition: ComponentDefinition,
    /// The tree as the user wrote it, which the `DocumentCache` of the preview is built from.
    raw_type_loader: i_slint_compiler::typeloader::TypeLoader,
    /// The files other than `.slint` documents that the compilation read.
    resources: HashSet<Url>,
}

async fn parse_source(
    config: PreviewConfig,
    path: SourcePath,
    version: SourceFileVersion,
    source_code: Option<String>,
    style: String,
    component: Option<String>,
    file_loader_fallback: impl Fn(
        SourcePath,
    ) -> core::pin::Pin<
        Box<
            dyn core::future::Future<Output = Option<std::io::Result<(SourceFileVersion, String)>>>,
        >,
    > + 'static,
) -> (
    Vec<diagnostics::Diagnostic>,
    Option<Compiled>,
    Option<i_slint_editor_preview::document_cache::OpenImportCallback>,
    Rc<RefCell<i_slint_editor_preview::document_cache::SourceFileVersionMap>>,
    bool,
) {
    let mut builder = slint_interpreter::Compiler::default();
    let named_component = component.is_some();

    let cc = builder.compiler_configuration(i_slint_core::InternalToken);
    i_slint_editor_preview::document_cache::configure_preview(cc, component);
    cc.resource_url_mapper = resource_url_mapper();
    cc.embed_resources = EmbedResourcesKind::ListAllResources;
    cc.debug_hooks = true;

    let (open_file_fallback, source_file_versions) =
        i_slint_editor_preview::document_cache::document_cache_parts_setup(
            cc,
            Some(Rc::new(file_loader_fallback)),
            i_slint_editor_preview::document_cache::SourceFileVersionMap::from([(
                path.clone(),
                version,
            )]),
        );

    tracing::debug!(%path, "Preview: compiling source");
    let mut overrides = config.overrides;
    if !style.is_empty() {
        overrides.style = Some(style);
    }
    builder.set_overrides(overrides, i_slint_core::InternalToken);
    builder.set_project_root(
        PREVIEW_STATE.with_borrow(|preview_state| {
            preview_state.current_project_root.as_ref().map(SourcePath::from_url)
        }),
        i_slint_core::InternalToken,
    );
    let project_loader = open_file_fallback.clone();
    let project_versions = source_file_versions.clone();
    builder.set_project_file_loader(
        Rc::new(move |path| {
            let project_loader = project_loader.clone();
            let project_versions = project_versions.clone();
            Box::pin(async move {
                match project_loader {
                    Some(loader) => Some(match loader(path.clone()).await {
                        Some(result) => result.map(|(version, contents)| {
                            project_versions.as_ref().borrow_mut().insert(path, version);
                            contents
                        }),
                        None => Err(std::io::ErrorKind::NotFound.into()),
                    }),
                    None => Some(Err(std::io::ErrorKind::NotFound.into())),
                }
            })
        }),
        i_slint_core::InternalToken,
    );
    let (result, raw_type_loader) = builder
        .build_with_raw_type_loader(
            source_code,
            path,
            slint_interpreter::AnimationMode::Static,
            i_slint_core::InternalToken,
        )
        .await;

    let compiled = result.components().next().zip(raw_type_loader).map(|(definition, raw)| {
        let resources = result
            .watch_paths(i_slint_core::InternalToken)
            .iter()
            .filter(|path| raw.get_document(path).is_none())
            .filter_map(|path| path.to_url())
            .collect();
        Compiled { definition, raw_type_loader: raw, resources }
    });
    let diagnostics = result.diagnostics().collect::<Vec<_>>();
    let no_component = !named_component
        && compiled.is_none()
        && ui::diagnostics::has_only_no_component_error(&diagnostics);
    (diagnostics, compiled, open_file_fallback, source_file_versions, no_component)
}

fn record_compilation(
    component: &PreviewComponent,
    compiled: Option<&Compiled>,
    inputs: &SourceCodeCache,
    source_file_versions: &i_slint_editor_preview::document_cache::SourceFileVersionMap,
) {
    PREVIEW_STATE.with_borrow_mut(|state| {
        if undo_redo::image_open(state) {
            return;
        }
        if let Some(source) = inputs.get(&component.url) {
            // An unrelated reload can finish while the host is still writing the file.
            if !state.pending_documents.contains(&component.url)
                && state
                    .source_code
                    .get(&component.url)
                    .is_some_and(|latest| latest.code == source.code)
            {
                state.history.record(&component.url, source.code.clone(), compiled.is_some());
            }
            if let Some(compiled) = compiled {
                state.history.save_snapshot(&component.url, compiled, inputs, source_file_versions);
            }
        }
        undo_redo::update_controls(state);
    });
}

// Must be inside the thread running the slint event loop
async fn reload_preview_impl(
    component: PreviewComponent,
    behavior: LoadBehavior,
    style: String,
    config: PreviewConfig,
    project_generation: u64,
) -> Result<(), PlatformError> {
    tracing::debug!(url = %component.url, "Preview: starting reload");
    start_parsing();

    if let Some(component_instance) = component_instance() {
        let live_preview_data = if behavior != LoadBehavior::LoadWithoutLiveData {
            preview_data::query_preview_data_properties_and_callbacks(&component_instance)
        } else {
            preview_data::PreviewDataMap::default()
        };
        set_current_live_data(live_preview_data);
    }

    let path = SourcePath::from_url(&component.url);
    let inputs = Rc::new(RefCell::new(SourceCodeCache::new()));
    let (version, source) = match load_compile_source(&path, Some(&inputs)) {
        Ok((version, source)) => (version, Some(source)),
        Err(err) => {
            tracing::debug!(
                "Preview: Failed to load source for url={}, error={}",
                component.url,
                err
            );
            (None, None)
        }
    };

    let format = if config.format_utf8 {
        i_slint_editor_preview::ByteFormat::Utf8
    } else {
        i_slint_editor_preview::ByteFormat::Utf16
    };

    let compile_inputs = Rc::downgrade(&inputs);
    let (mut diagnostics, compiled, open_import_callback, source_file_versions, no_component) =
        parse_source(
            config,
            path,
            version,
            source,
            style,
            component.component.clone(),
            move |path| {
                let inputs = compile_inputs.upgrade();
                Box::pin(async move {
                    // Always return Some to stop the compiler from trying to load itself...
                    // All loading is done by the LSP for us!
                    let result = load_compile_source(&path, inputs.as_deref());
                    tracing::debug!(%path, loaded = result.is_ok(), "Preview: loading import from cache");
                    Some(result)
                })
            },
        )
        .await;

    if !is_current_project_generation(project_generation) {
        tracing::debug!("Discarding preview compiled for an inactive project");
        return Ok(());
    }

    if !PREVIEW_STATE
        .with_borrow(|state| state.current_previewed_component.as_ref() == Some(&component))
    {
        return Ok(());
    }
    record_compilation(
        &component,
        compiled.as_ref(),
        &inputs.borrow(),
        &source_file_versions.borrow(),
    );
    let success = compiled.is_some();
    let loaded_component_name = compiled.as_ref().map(|c| c.definition.name().to_string());

    // Reflect the style the compiler actually used (after resolving the default,
    // SLINT_STYLE, and "native") in the ComboBox.
    if let Some(compiled) = &compiled {
        set_current_style(compiled.raw_type_loader.resolved_style.clone());
    }

    tracing::debug!(
        "Preview: compiled url={}, component={:?}, success={}, diagnostics={}",
        component.url,
        loaded_component_name,
        success,
        diagnostics.len()
    );

    let diags = convert_diagnostics(&diagnostics, &source_file_versions.borrow());
    ui::diagnostics::set_compilation_diagnostics(&mut diagnostics, no_component, success);
    let lsp = PREVIEW_STATE.with_borrow(|state| state.to_lsp.borrow().clone().unwrap());
    lsp.notify_diagnostics(diags).unwrap();

    update_preview_area(compiled, behavior, open_import_callback, source_file_versions, format)?;

    if let Some(loaded_component_name) = loaded_component_name {
        let current_preview_loaded = PREVIEW_STATE.with_borrow_mut(|preview_state| {
            let Some(current) = preview_state.current_previewed_component.as_mut() else {
                return false;
            };
            if current != &component {
                return false;
            }
            current.component = Some(loaded_component_name);
            true
        });
        if current_preview_loaded {
            record_current_project();
        }
    }

    finish_parsing();
    Ok(())
}

/// This sets up the preview area to show the ComponentInstance
fn set_preview_factory(
    editor_ui: &ui::EditorUi,
    api: &ui::Api<'_>,
    compiled: ComponentDefinition,
    callback: Box<dyn Fn(ComponentInstance)>,
    behavior: LoadBehavior,
    generation: std::rc::Weak<()>,
) {
    if behavior != LoadBehavior::Reload || !editor_ui.global::<ui::Displays>().get_picker_open() {
        i_slint_core::window::WindowInner::from_pub(editor_ui.window()).close_all_popups();
    }

    let _ = i_slint_core::window::WindowInner::from_pub(editor_ui.window())
        .context()
        .set_log_message_handler(Some(Box::new(|log_message| {
            let message = log_message.message_arguments().to_string();
            let location = log_message.location();
            PREVIEW_STATE.with_borrow_mut(|state| {
                let to_lsp = state.to_lsp.try_borrow();
                let Some(to_lsp) = to_lsp.ok() else { return };
                if let Some(to_lsp) = &*to_lsp {
                    to_lsp
                        .send(&PreviewToLspMessage::DebugMessage {
                            location: location.as_ref().map(|location| {
                                (
                                    std::path::PathBuf::from(location.path),
                                    location.line,
                                    location.column,
                                )
                            }),
                            message: message.clone(),
                        })
                        .ok();
                }
            });
            let location = location
                .as_ref()
                .map(|location| (location.path.to_shared_string(), location.line, location.column));
            let preview_generation = PREVIEW_STATE.with_borrow(|state| {
                state
                    .editor_ui
                    .as_ref()
                    .map(|editor_ui| editor_ui.global::<ui::Hover>().get_preview_generation())
            });
            let _ = slint::invoke_from_event_loop(move || {
                ui::diagnostics::append_preview_debug_message(
                    preview_generation,
                    location,
                    &message,
                );
            });
        })));

    let editor_ui_weak = editor_ui.as_weak();
    let factory = slint::ComponentFactory::new(move |ctx: FactoryContext| {
        generation.upgrade()?;
        if let Some(editor_ui) = editor_ui_weak.upgrade() {
            let hover = editor_ui.global::<ui::Hover>();
            hover.set_preview_generation(hover.get_preview_generation().wrapping_add(1));
        }
        let instance = compiled.create_embedded(ctx).unwrap();

        callback(instance.clone_strong());

        if let Some(editor_ui) = editor_ui_weak.upgrade() {
            editor_ui
                .global::<ui::Diagnostics>()
                .set_preview_availability(ui::PreviewAvailability::Current);
            ui::set_preview_default_fonts(&editor_ui.global::<ui::Api>(), &instance);
        }

        Some(instance)
    });

    api.set_preview_area(factory);
    api.set_resize_to_preferred_size(behavior != LoadBehavior::Reload);
}

/// Push the remote connection's state to the Remote Preview pane, which
/// shows it and, while pairing, collects the code from the user.
pub fn set_remote_connection_state(
    state: i_slint_live_preview::protocol::RemoteConnectionState,
    target: String,
    error: Option<String>,
) {
    use i_slint_live_preview::protocol::RemoteConnectionState as R;
    PREVIEW_STATE.with_borrow(|preview_state| {
        let _ = preview_state.api.upgrade_in_event_loop(move |api| {
            let ui_state = match state {
                R::Disconnected => ui::RemoteConnectionState::Disconnected,
                R::Connecting => ui::RemoteConnectionState::Connecting,
                R::Reconnecting => ui::RemoteConnectionState::Reconnecting,
                R::PairingRequired { .. } => ui::RemoteConnectionState::PairingRequired,
                R::UnpairedWarning => ui::RemoteConnectionState::UnpairedWarning,
                R::Connected => ui::RemoteConnectionState::Connected,
                R::Failed => ui::RemoteConnectionState::Failed,
            };
            api.set_remote_connection_state(ui_state);
            api.set_remote_connection_target(target.into());
            api.set_remote_connection_error(error.unwrap_or_default().into());
        });
    });
}

fn bring_to_front(window: &slint::Window) -> Result<(), PlatformError> {
    let window_inner = i_slint_core::window::WindowInner::from_pub(window);
    if let Some(window_adapter_internal) =
        window_inner.window_adapter().internal(i_slint_core::InternalToken)
    {
        window_adapter_internal.bring_to_front()?;
    }
    Ok(())
}

/// Selects the element at `position` in `url` and brings the editor to the front.
/// Does nothing when the preview doesn't include `url`.
#[cfg(feature = "debugger")]
pub fn show_source_position(url: Url, position: lsp_types::Position) {
    if !PREVIEW_STATE.with_borrow(|state| state.dependencies.contains(&url)) {
        return;
    }
    let Some(element) =
        document_cache().and_then(|cache| cache.element_at_position(&url, &position))
    else {
        return;
    };
    element_selection::select_element_at_source_code_position(
        element.location(),
        None,
        SelectionNotification::Never,
    );
    let editor_ui =
        PREVIEW_STATE.with_borrow(|state| state.editor_ui.as_ref().map(|ui| ui.clone_strong()));
    if let Some(editor_ui) = editor_ui
        && let Err(err) = editor_ui.show().and_then(|_| bring_to_front(editor_ui.window()))
    {
        tracing::warn!("Failed to bring the editor to the front: {err}");
    }
}

pub fn highlight(url: Option<Url>, offset: TextSize) {
    let Some(path) = url.as_ref().map(SourcePath::from_url) else {
        element_selection::unselect_element(SelectionNotification::Never);
        return;
    };

    let location = ElementLocation { path, offset };
    if selected_element().is_some_and(|selected| selected.location == location) {
        return;
    }

    let contains_dependency = PREVIEW_STATE.with_borrow(|preview_state| {
        url.as_ref().is_none_or(|url| preview_state.dependencies.contains(url))
    });

    if contains_dependency {
        element_selection::select_element_at_source_code_position(
            location,
            None,
            SelectionNotification::Never,
        );
    }
}

pub fn get_component_info(component_type: &str) -> Option<ComponentInformation> {
    PREVIEW_STATE.with_borrow(|preview_state| {
        let index = preview_state
            .known_components
            .binary_search_by(|ci| ci.name.as_str().cmp(component_type))
            .ok()?;
        preview_state.known_components.get(index).cloned()
    })
}

fn convert_diagnostics(
    diagnostics: &[slint_interpreter::Diagnostic],
    file_versions: &i_slint_editor_preview::document_cache::SourceFileVersionMap,
) -> BTreeMap<Url, (SourceFileVersion, Vec<lsp_types::Diagnostic>)> {
    PREVIEW_STATE.with_borrow(|preview_state| {
        let mut result = i_slint_live_preview::protocol::diagnostics_by_url(
            diagnostics,
            file_versions.iter().filter_map(|(path, version)| Some((path.to_url()?, *version))),
            preview_state.format(),
        );
        for (url, (version, file_diagnostics)) in &mut result {
            let new_version = preview_state.source_code.get(url).and_then(|e| e.version);
            if version.is_some() && new_version.is_some() && *version != new_version {
                file_diagnostics.clear();
            }
        }
        result
    })
}

fn set_drop_image(drop_image: Option<(slint::Image, LogicalRect)>) {
    PREVIEW_STATE.with_borrow(move |preview_state| {
        let Some(api) = preview_state.api.upgrade() else {
            return;
        };
        let (image, rect) = drop_image.unwrap_or_default();
        api.set_drop_image(ui::DropImage {
            image,
            x: rect.min_x(),
            y: rect.min_y(),
            width: rect.width(),
            height: rect.height(),
        });
    })
}

#[derive(Debug, PartialEq)]
pub enum SelectionNotification {
    Never,
    Now,
    AfterUpdate,
}

fn set_selected_element(
    mut selection: Option<element_selection::ElementSelection>,
    editor_notification: SelectionNotification,
) {
    inline_text_edit::selection_changed(selection.as_ref(), &editor_notification);
    inspector::cancel();
    let (layout_kind, parent_layout_kind, is_root, type_name) = {
        let selection_node = selection.as_ref().and_then(|s| s.as_element_node());
        let (layout_kind, parent_layout_kind) = selection_node
            .as_ref()
            .map(|en| (en.layout_kind(), element_selection::parent_layout_kind(en)))
            .unwrap_or((ui::LayoutKind::None, ui::LayoutKind::None));
        let is_root = selection_node.as_ref().is_some_and(|en| en.parent().is_none());
        let type_name = selection_node
            .and_then(|n| {
                // This is an approximation, I hope it is good enough. The ElementRc was lowered, so there is nothing to see there anymore
                n.with_element_node(|n| {
                    n.QualifiedName().map(|qn| qn.text().to_string().trim().to_string())
                })
            })
            .unwrap_or_default();

        (layout_kind, parent_layout_kind, is_root, type_name)
    };

    let element_node = selection.as_ref().and_then(|s| s.as_element_node());
    let notify_editor_about_selection_after_update =
        editor_notification == SelectionNotification::AfterUpdate;

    let (lsp, format, selection_cleared) = PREVIEW_STATE.with_borrow_mut(move |preview_state| {
        let had_selection = preview_state.selected.is_some() || selection.is_some();
        let is_in_layout = parent_layout_kind != ui::LayoutKind::None;
        let is_layout = layout_kind != ui::LayoutKind::None;
        let is_interactive = {
            let index = preview_state
                .known_components
                .iter()
                .position(|ci| ci.name.as_str() == type_name.as_str());

            index
                .and_then(|idx| preview_state.known_components.get(idx))
                .map(|kc| kc.is_interactive)
                .unwrap_or_default()
        };

        if let Some(api) = preview_state.api.upgrade() {
            let properties_api = preview_state.properties.upgrade().unwrap();
            api.set_selection(ui::Selection {
                highlight_index: selection.as_ref().map(|s| s.instance_index as i32).unwrap_or(-1),
                layout_data: layout_kind,
                is_interactive,
                is_moveable: !is_in_layout && !is_root,
                is_resizable: !is_in_layout && !is_layout,
                is_wrappable: !is_root && !matches!(type_name.as_str(), "Tab" | "RadioButton"),
            });

            if let Some(document_cache) = document_cache_from(preview_state)
                && let Some((uri, version, selection)) = selection.as_ref().and_then(|selection| {
                    let url = selection.location.path.to_url()?;
                    let version = document_cache.document_version(&url);
                    Some((
                        url.clone(),
                        version,
                        document_cache.element_at_offset(&url, selection.location.offset)?,
                    ))
                })
            {
                if let Some(editor_ui) = &preview_state.editor_ui {
                    let win = i_slint_core::window::WindowInner::from_pub(editor_ui.window())
                        .window_adapter();
                    let palettes = ui::palette::collect_palette(&document_cache, &uri, &win);
                    ui::palette::set_palette(&properties_api, palettes);
                }

                let in_layout = match parent_layout_kind {
                    ui::LayoutKind::None => properties::LayoutKind::None,
                    ui::LayoutKind::Horizontal => properties::LayoutKind::HorizontalBox,
                    ui::LayoutKind::Vertical => properties::LayoutKind::VerticalBox,
                    ui::LayoutKind::Grid => properties::LayoutKind::GridLayout,
                    ui::LayoutKind::Flexbox => properties::LayoutKind::FlexboxLayout,
                };
                if let Some(editor_ui) = &preview_state.editor_ui {
                    preview_state.property_range_declarations = Some(ui::ui_set_properties(
                        &api,
                        &properties_api,
                        editor_ui.window(),
                        &document_cache,
                        properties::query_properties(&uri, version, &selection, in_layout).ok(),
                    ));
                }
            } else if selection.is_none()
                || (!notify_editor_about_selection_after_update
                    && preview_state.pending_documents.is_empty())
            {
                api.set_current_element(Default::default());
                properties_api.set_properties(Default::default());
                api.set_selection(ui::Selection { highlight_index: -1, ..Default::default() });
                preview_state.property_range_declarations = None;
                selection = None;
            }
        }

        let selection_cleared = had_selection && selection.is_none();
        preview_state.selected = selection;
        preview_state.notify_editor_about_selection_after_update =
            notify_editor_about_selection_after_update;

        (preview_state.to_lsp.borrow().clone().unwrap(), preview_state.format(), selection_cleared)
    });

    if editor_notification == SelectionNotification::Now && selection_cleared {
        lsp.send(&PreviewToLspMessage::ClearHighlight).ok();
    } else if editor_notification == SelectionNotification::Now
        && let Some(element_node) = element_node
    {
        let (path, pos) = element_node.with_element_node(|node| {
            let sf = &node.source_file;
            (
                sf.path().to_url(),
                util::text_size_to_lsp_position(sf, node.text_range().start(), format),
            )
        });
        if let Some(url) = path {
            lsp.ask_editor_to_show_document(url, lsp_types::Range::new(pos, pos), false).ok();
        }
    }
    inline_text_edit::refresh();
}

fn selected_element() -> Option<ElementSelection> {
    PREVIEW_STATE.with_borrow(move |preview_state| preview_state.selected.clone())
}

fn component_instance() -> Option<ComponentInstance> {
    PREVIEW_STATE.with_borrow(move |preview_state| preview_state.component_instance())
}

/// This is a *read-only* snapshot of the raw type loader, use this when you
/// need to know the exact state the compiled resources were in.
fn document_cache() -> Option<Rc<i_slint_editor_preview::DocumentCache>> {
    PREVIEW_STATE.with_borrow(document_cache_from)
}

/// This is a *read-only* snapshot of the raw type loader, use this when you
/// need to know the exact state the compiled resources were in.
fn document_cache_from(
    preview_state: &PreviewState,
) -> Option<Rc<i_slint_editor_preview::DocumentCache>> {
    preview_state.document_cache.borrow().as_ref().map(|dc| dc.clone())
}

fn set_show_preview_ui(show_preview_ui: bool) {
    PREVIEW_STATE.with_borrow(|preview_state| {
        if let Some(api) = preview_state.api.upgrade() {
            api.set_show_preview_ui(show_preview_ui)
        }
    });
}

/// Selects `style` in the style ComboBox to reflect the style currently in use.
/// Leaves the selection untouched if the style is not in the list.
fn set_current_style(style: String) {
    PREVIEW_STATE.with_borrow(move |preview_state| {
        if let Some(api) = preview_state.api.upgrade() {
            use slint::Model;
            if let Some(index) = api.get_known_styles().iter().position(|s| s.as_str() == style) {
                api.set_current_style_index(index as i32);
            }
        }
    });
}

pub fn get_current_style() -> String {
    PREVIEW_STATE.with_borrow(|preview_state| -> String {
        if let Some(api) = preview_state.api.upgrade() {
            use slint::Model;
            let index = api.get_current_style_index();
            api.get_known_styles()
                .row_data(usize::try_from(index).unwrap_or(0))
                .map(|s| s.to_string())
                .unwrap_or_default()
        } else {
            String::new()
        }
    })
}

/// This ensure that the preview window is visible and runs `set_preview_factory`
fn update_preview_area(
    compiled: Option<Compiled>,
    behavior: LoadBehavior,
    open_import_callback: Option<i_slint_editor_preview::document_cache::OpenImportCallback>,
    source_file_versions: Rc<RefCell<i_slint_editor_preview::document_cache::SourceFileVersionMap>>,
    format: i_slint_editor_preview::ByteFormat,
) -> Result<(), PlatformError> {
    let compiled_successfully = compiled.is_some();
    let previous_instance = component_instance();
    let editor_ui = PREVIEW_STATE.with_borrow_mut(move |preview_state| {
        let editor_ui = preview_state.editor_ui.as_ref().unwrap();
        let api = preview_state.api.upgrade().unwrap();
        let shared_handle = preview_state.handle.clone();
        let shared_document_cache = preview_state.document_cache.clone();
        let shared_overrides = preview_state.debug_hook_overrides.clone();
        let weak_api = preview_state.api.clone();
        let generation = Rc::downgrade(&preview_state.preview_factory_generation);

        if let Some(Compiled { definition, raw_type_loader, resources }) = compiled {
            preview_state.resources = resources;
            let document_cache =
                Rc::new(i_slint_editor_preview::DocumentCache::new_from_raw_parts(
                    raw_type_loader,
                    open_import_callback,
                    source_file_versions,
                    format,
                ));
            let scheme_hook = document_cache.color_scheme_hook_id();
            api.set_focus_previewed_element(behavior == LoadBehavior::BringWindowToFront);
            // Keep the inspector mounted until reselection, so edits retain keyboard focus.

            set_preview_factory(
                editor_ui,
                &api,
                definition,
                Box::new(move |instance| {
                    shared_document_cache.replace(Some(document_cache.clone()));
                    shared_overrides.install_for_instance(
                        &instance,
                        scheme_hook.as_ref(),
                        weak_api.clone(),
                    );

                    inline_text_edit::reseed_mask();
                    shared_handle.replace(Some(instance));
                    previewed_component_changed();
                }),
                behavior,
                generation,
            );
        }

        editor_ui.clone_strong()
    });

    editor_ui.show().and_then(|_| {
        if matches!(behavior, LoadBehavior::BringWindowToFront) {
            bring_to_front(editor_ui.window())?;
        }

        Ok(())
    })?;

    inspector::invalidate();
    let installed = component_instance().is_some_and(|current| {
        previous_instance.as_ref().is_none_or(|previous| {
            i_slint_core::items::ItemRc::new_root(current.as_item_tree(i_slint_core::InternalToken))
                != i_slint_core::items::ItemRc::new_root(
                    previous.as_item_tree(i_slint_core::InternalToken),
                )
        })
    });
    if compiled_successfully && !installed {
        inline_text_edit::discard();
    }
    Ok(())
}

#[cfg(test)]
pub mod test {
    use i_slint_compiler::source_path::SourcePath;
    use std::{collections::HashMap, rc::Rc};

    use slint_interpreter::ComponentInstance;

    use i_slint_editor_preview::test::main_test_file_name;

    /// Cargo exports the `SLINT_ENABLE_EXPERIMENTAL_FEATURES` from `build.rs` to the tests too,
    /// so every compilation reports the enabled experimental features in an info diagnostic.
    pub fn without_info(
        diagnostics: Vec<super::diagnostics::Diagnostic>,
    ) -> Vec<super::diagnostics::Diagnostic> {
        diagnostics
            .into_iter()
            .filter(|d| d.level() != super::diagnostics::DiagnosticLevel::Info)
            .collect()
    }

    #[track_caller]
    pub fn interpret_test_with_sources(
        style: &str,
        code: HashMap<SourcePath, String>,
    ) -> ComponentInstance {
        i_slint_backend_testing::init_no_event_loop();
        reinterpret_test_with_sources(style, code)
    }

    #[track_caller]
    pub fn reinterpret_test_with_sources(
        style: &str,
        code: HashMap<SourcePath, String>,
    ) -> ComponentInstance {
        let code = Rc::new(code);

        let path = main_test_file_name();
        let source_code = code.get(&path).unwrap().clone();
        let (diagnostics, compiled, _, versions, _) =
            i_slint_compiler::poll_ready(super::parse_source(
                Default::default(),
                path.clone(),
                Some(24),
                Some(source_code.to_string()),
                style.to_string(),
                None,
                move |path| {
                    let code = code.clone();

                    Box::pin(async move {
                        let Some(source) = code.get(&path) else {
                            return Some(Result::Err(std::io::Error::new(
                                std::io::ErrorKind::NotFound,
                                "path not found",
                            )));
                        };
                        Some(Ok((Some(24), source.clone())))
                    })
                },
            ));
        let diagnostics = without_info(diagnostics);

        assert!(diagnostics.is_empty());

        // Register the compilation the way `update_preview_area` does.
        let compiled = compiled.unwrap();
        let document_cache = i_slint_editor_preview::DocumentCache::new_from_raw_parts(
            compiled.raw_type_loader,
            None,
            versions,
            i_slint_editor_preview::ByteFormat::Utf8,
        );
        super::PREVIEW_STATE.with_borrow_mut(|state| {
            state.set_current_component(super::PreviewComponent {
                url: path.to_url().unwrap(),
                component: None,
            });
            state.document_cache.replace(Some(Rc::new(document_cache)));
        });
        compiled.definition.create().unwrap()
    }

    #[track_caller]
    pub fn interpret_test(style: &str, source_code: &str) -> ComponentInstance {
        let code = HashMap::from([(main_test_file_name(), source_code.to_string())]);
        interpret_test_with_sources(style, code)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use i_slint_editor_preview::PreviewToLsp;
    use i_slint_live_preview::protocol::PreviewToLspMessage;
    use slint::Model;
    use std::assert_matches;
    use std::fs;
    use std::path::PathBuf;
    use std::{cell::RefCell, rc::Rc};

    #[test]
    fn image_inside_the_project_is_used_in_place() {
        let project = tempfile::tempdir().unwrap();
        let image = project.path().join("assets/logo.png");
        fs::create_dir_all(image.parent().unwrap()).unwrap();
        fs::write(&image, b"logo").unwrap();

        assert_eq!(project_image(&image, project.path()), fs::canonicalize(&image).ok());
        assert!(!project.path().join("images").exists());
    }

    #[test]
    fn image_outside_the_project_is_copied_into_its_images_folder() {
        let project = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let image = outside.path().join("photo.png");
        fs::write(&image, b"first").unwrap();
        let images = fs::canonicalize(project.path()).unwrap().join("images");

        assert_eq!(project_image(&image, project.path()), Some(images.join("photo.png")));
        assert_eq!(fs::read(images.join("photo.png")).unwrap(), b"first");

        assert_eq!(
            project_image(&image, project.path()),
            Some(images.join("photo.png")),
            "dropping the same file again reuses the copy"
        );

        fs::write(&image, b"second").unwrap();
        assert_eq!(
            project_image(&image, project.path()),
            Some(images.join("photo-1.png")),
            "a different file with the same name doesn't overwrite the copy"
        );
        assert_eq!(fs::read(images.join("photo.png")).unwrap(), b"first");
        assert_eq!(fs::read(images.join("photo-1.png")).unwrap(), b"second");
    }

    #[test]
    fn vscode_url_opens_a_file_or_binding() {
        let position = Some(lsp_types::Position::new(4, 12));
        for (file, expected) in [
            ("file:///home/me/My%20App/main.slint", "vscode://file/home/me/My%20App/main.slint"),
            ("file:///C:/app/main.slint", "vscode://file/C:/app/main.slint"),
            ("file://server/share/main.slint", "vscode://file//server/share/main.slint"),
        ] {
            let url = Url::parse(file).unwrap();
            assert_eq!(vscode_url(&url, None).as_deref(), Some(expected));
            assert_eq!(vscode_url(&url, position), Some(format!("{expected}:5:13")));
        }
        assert_eq!(vscode_url(&Url::parse("builtin:/std/main.slint").unwrap(), position), None);
    }

    #[test]
    fn test_normalize_element_id() {
        for (text, expected) in [
            ("my button", "my-button"),
            ("foo_bar-1", "foo_bar-1"),
            (" 1-foo", "foo"),
            ("a.b+c", "abc"),
            ("été", "été"),
            ("", ""),
        ] {
            assert_eq!(normalize_element_id(text.into()), expected);
        }
    }

    #[test]
    fn test_normalized_element_id_cursor() {
        for (text, cursor, expected) in [
            ("ab@c", 3, 2),
            ("ab@c", 4, 3),
            ("a b", 2, 2),
            ("1ab", 1, 0),
            ("été", 2, 2),
            ("ab", 9, 2),
        ] {
            assert_eq!(normalized_element_id_cursor(text.into(), cursor), expected);
        }
    }

    #[derive(Default)]
    struct CapturePreviewToLsp {
        messages: Rc<RefCell<Vec<PreviewToLspMessage>>>,
    }

    impl PreviewToLsp for CapturePreviewToLsp {
        fn send(&self, message: &PreviewToLspMessage) -> i_slint_editor_preview::Result<()> {
            self.messages.as_ref().borrow_mut().push(message.clone());
            Ok(())
        }
    }

    fn reset_preview_state(messages: Rc<RefCell<Vec<PreviewToLspMessage>>>) {
        PREVIEW_STATE.with_borrow_mut(|state| {
            *state = PreviewState::default();
            state.to_lsp = RefCell::new(Some(Rc::new(CapturePreviewToLsp { messages })));
        });
    }

    #[test]
    fn a_target_changed_during_compilation_rejects_the_old_result() {
        i_slint_backend_testing::init_no_event_loop();
        let original =
            PreviewComponent { url: Url::parse("file:///old.slint").unwrap(), component: None };
        for replacement in [
            PreviewComponent { url: Url::parse("file:///new.slint").unwrap(), component: None },
            PreviewComponent { url: original.url.clone(), component: Some("Different".into()) },
        ] {
            PREVIEW_STATE.with_borrow_mut(|state| {
                *state = Default::default();
                state.set_current_component(original.clone());
            });
            let switched_target = replacement.clone();
            let (diagnostics, _, _, _, _) = i_slint_compiler::poll_ready(parse_source(
                Default::default(), SourcePath::from_url(&original.url), None,
                Some(r#"import { Dependency } from "dependency.slint"; export component Main inherits Dependency {}"#.into()),
                String::new(), None,
                move |path| {
                    let replacement = switched_target.clone();
                    Box::pin(async move {
                        PREVIEW_STATE.with_borrow_mut(|state| state.set_current_component(replacement));
                        Some(if path.file_name() == Some("dependency.slint") { Ok((None, "export component Dependency inherits Window {}".into())) } else { Err(std::io::ErrorKind::NotFound.into()) })
                    })
                },
            ));
            let diagnostics = test::without_info(diagnostics);
            assert!(diagnostics.is_empty(), "{diagnostics:?}");
            PREVIEW_STATE.with_borrow_mut(|state| {
                assert_ne!(state.current_component(), Some(original.clone()));
                assert_eq!(state.current_component(), Some(replacement.clone()));
            });
        }
    }

    #[test]
    fn an_uncached_file_reports_the_missing_file() {
        i_slint_backend_testing::init_no_event_loop();
        reset_preview_state(Default::default());
        let directory = tempfile::tempdir().unwrap();
        for file_name in ["main.slint", "main.rs"] {
            let path = SourcePath::new(directory.path().join(file_name));
            let (diagnostics, compiled, _, versions, _) =
                i_slint_compiler::poll_ready(parse_source(
                    Default::default(),
                    path.clone(),
                    None,
                    None,
                    String::new(),
                    None,
                    |path| Box::pin(async move { Some(load_compile_source(&path, None)) }),
                ));
            assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
            assert!(diagnostics[0].message().contains("File not found"), "{diagnostics:?}");
            assert!(compiled.is_none());
            let url = path.to_url().unwrap();
            let converted = convert_diagnostics(&diagnostics, &versions.borrow());
            let lsp_diagnostics = &converted[&url].1;
            assert_eq!(lsp_diagnostics.len(), 1, "{converted:?}");
            assert_eq!(lsp_diagnostics[0].range, lsp_types::Range::default());
        }
    }

    #[test]
    fn explicit_root_uses_cached_project_file_without_main() {
        i_slint_backend_testing::init_no_event_loop();
        reset_preview_state(Default::default());
        let directory = tempfile::tempdir().unwrap();
        let root = Url::from_directory_path(directory.path()).unwrap();
        let manifest_path = directory.path().join("slint-project.json");
        std::fs::write(
            &manifest_path,
            r#"{"edition":"1.20","library-paths":{"widgets":"shared.slint"}}"#,
        )
        .unwrap();
        let manifest = Url::from_file_path(&manifest_path).unwrap();
        let source = SourcePath::new(directory.path().join("ui/main.slint"));
        let nested_manifest = source.parent().join("slint-project.json").unwrap();
        let code = r#"import { Shared } from "@widgets";
            export component Main inherits Window { Shared {} }"#;
        PREVIEW_STATE.with_borrow_mut(|state| {
            state.current_project_root = Some(root);
            state.source_code.insert(
                nested_manifest.to_url().unwrap(),
                SourceCodeCacheEntry {
                    version: Some(1),
                    code: r#"{"edition":"1.20","library-paths":{"widgets":"missing.slint"}}"#
                        .into(),
                },
            );
            state.source_code.insert(
                Url::from_file_path(directory.path().join("shared.slint")).unwrap(),
                SourceCodeCacheEntry {
                    version: Some(1),
                    code: "export component Shared {}".into(),
                },
            );
        });
        for (contents, has_errors) in [
            (None, true),
            (
                Some(
                    r#"{"edition":"1.20","main":"other.slint","library-paths":{"widgets":"shared.slint"}}"#,
                ),
                false,
            ),
            (Some(r#"{"edition":"1.20"}"#), true),
            (Some("{"), true),
        ] {
            PREVIEW_STATE.with_borrow_mut(|state| {
                if let Some(contents) = contents {
                    state.source_code.insert(
                        manifest.clone(),
                        SourceCodeCacheEntry { version: Some(2), code: contents.into() },
                    );
                } else {
                    state.source_code.remove(&manifest);
                }
            });
            let (diagnostics, compiled, _, _, _) = i_slint_compiler::poll_ready(parse_source(
                Default::default(),
                source.clone(),
                Some(3),
                Some(code.into()),
                String::new(),
                None,
                |path| Box::pin(async move { Some(load_compile_source(&path, None)) }),
            ));
            let diagnostics = test::without_info(diagnostics);
            assert_eq!(!diagnostics.is_empty(), has_errors, "{diagnostics:?}");
            assert_eq!(compiled.is_some(), !has_errors);
            if let Some(compiled) = compiled {
                assert!(compiled.resources.contains(&manifest), "{:?}", compiled.resources);
            }
        }
        reset_preview_state(Default::default());
    }

    #[test]
    fn component_catalog_snapshot_excludes_project_manifests() {
        i_slint_backend_testing::init_no_event_loop();
        reset_preview_state(Default::default());
        let main = Url::parse("file:///snapshot/main.slint").unwrap();
        let manifest = Url::parse("file:///snapshot/slint-project.json").unwrap();
        let extra = Url::parse("file:///snapshot/extra.slint").unwrap();
        let mut cache = i_slint_editor_preview::test::empty_document_cache();
        i_slint_compiler::poll_ready(cache.load_url(
            &main,
            Some(1),
            "export component Main {}".into(),
            &mut diagnostics::BuildDiagnostics::default(),
        ))
        .unwrap();
        PREVIEW_STATE.with_borrow_mut(|state| {
            state.set_current_component(PreviewComponent {
                url: main.clone(),
                component: Some("Main".into()),
            });
            state.document_cache.replace(Some(Rc::new(cache)));
            for (url, source) in [
                (manifest.clone(), r#"{"edition":"1.20"}"#),
                (extra.clone(), "export component Extra {}"),
            ] {
                state
                    .source_code
                    .insert(url, SourceCodeCacheEntry { version: Some(2), code: source.into() });
            }
        });
        previewed_component_changed();
        let snapshot = document_cache().unwrap();
        assert!(snapshot.get_document(&extra).is_some());
        assert!(snapshot.get_document(&manifest).is_none());
        reset_preview_state(Default::default());
    }

    #[test]
    fn palette_widgets_do_not_load_unused_documents() {
        i_slint_backend_testing::init_no_event_loop();
        let main = Url::parse("file:///palette/main.slint").unwrap();
        for source in [
            "export component Main inherits Window {}",
            "import { Button } from \"std-widgets.slint\"; export component Main inherits Window { Button {} }",
        ] {
            reset_preview_state(Default::default());
            let mut cache = i_slint_editor_preview::test::empty_document_cache();
            let mut diag = diagnostics::BuildDiagnostics::default();
            i_slint_compiler::poll_ready(cache.load_url(&main, Some(1), source.into(), &mut diag))
                .unwrap();
            assert!(!diag.has_errors());
            let documents = cache.all_urls().collect::<HashSet<_>>();
            PREVIEW_STATE.with_borrow_mut(|state| {
                state.set_current_component(PreviewComponent {
                    url: main.clone(),
                    component: Some("Main".into()),
                });
                state.document_cache.replace(Some(Rc::new(cache)));
            });
            for _ in 0..2 {
                previewed_component_changed();
                assert_eq!(document_cache().unwrap().all_urls().collect::<HashSet<_>>(), documents);
                PREVIEW_STATE.with_borrow(|state| {
                    for widget in element_catalog::WIDGETS {
                        let matches = state
                            .known_components
                            .iter()
                            .filter(|ci| ci.is_std_widget && ci.name == widget.type_name);
                        assert_eq!(matches.count(), 1, "{}", widget.type_name);
                    }
                });
            }
        }
        reset_preview_state(Default::default());
    }

    #[test]
    fn manifest_cache_changes_preserve_dependency_reload_behavior() {
        reset_preview_state(Default::default());
        let root = tempfile::tempdir().unwrap();
        let manifest_path = root.path().join(i_slint_compiler::project_file::FILE_NAME);
        std::fs::write(&manifest_path, r#"{"style":"disk"}"#).unwrap();
        let manifest = Url::from_file_path(&manifest_path).unwrap();
        let component = PreviewComponent {
            url: Url::from_file_path(root.path().join("main.slint")).unwrap(),
            component: None,
        };
        PREVIEW_STATE.with_borrow_mut(|state| {
            state.set_current_component(component);
            state.loading_state = PreviewFutureState::Loading;
        });
        assert_eq!(get_url_from_cache(&manifest).unwrap_err().kind(), std::io::ErrorKind::NotFound);
        for (contents, reload) in [
            (Some(r#"{"edition":"1.20"}"#), true),
            (Some(r#"{"edition":"1.20"}"#), false),
            (Some("{broken"), true),
            (None, true),
            (None, true),
        ] {
            PREVIEW_STATE.with_borrow_mut(|state| {
                state.loading_state = PreviewFutureState::Loading;
                state.current_load_behavior = None;
            });
            if let Some(contents) = contents {
                set_contents(&VersionedUrl::new(manifest.clone(), None), contents.into());
            } else {
                delete_document(&manifest);
            }
            PREVIEW_STATE.with_borrow(|state| {
                assert_eq!(state.loading_state == PreviewFutureState::NeedsReload, reload);
                assert_eq!(state.current_load_behavior.is_some(), reload);
                assert!(state.dependencies.contains(&manifest));
            });
        }
        reset_preview_state(Default::default());
    }

    pub(super) fn availability_test_editor() -> ui::EditorUi {
        i_slint_backend_testing::init_no_event_loop();
        reset_preview_state(Default::default());
        let editor = ui::create_ui().unwrap();
        let api = editor.global::<ui::Api>();
        let properties_api = editor.global::<ui::Properties>();
        ui::diagnostics::setup(&editor.global::<ui::Diagnostics>());
        PREVIEW_STATE.with_borrow_mut(|state| {
            state.editor_ui = Some(editor.clone_strong());
            state.api = <ui::Api as slint::Global<'_, ui::EditorUi>>::as_weak(&api);
            state.properties =
                <ui::Properties as slint::Global<'_, ui::EditorUi>>::as_weak(&properties_api);
            state.set_current_component(PreviewComponent {
                url: i_slint_editor_preview::test::main_test_file_name().to_url().unwrap(),
                component: None,
            });
        });
        editor
    }

    pub(super) fn apply_availability_test_source(
        editor: &ui::EditorUi,
        source: &str,
        source_available: bool,
    ) {
        let requested = PREVIEW_STATE.with_borrow(|state| state.current_component().unwrap());
        let path = SourcePath::from_url(&requested.url);
        if source_available {
            PREVIEW_STATE.with_borrow_mut(|state| {
                state.source_code.insert(
                    requested.url.clone(),
                    SourceCodeCacheEntry { version: Some(24), code: source.into() },
                );
            });
        }
        let (diagnostics, compiled, open_import_callback, source_file_versions, no_component) =
            i_slint_compiler::poll_ready(parse_source(
                Default::default(),
                path,
                Some(24),
                source_available.then(|| source.into()),
                "fluent".into(),
                requested.component.clone(),
                |_| Box::pin(async { Some(Err(std::io::ErrorKind::NotFound.into())) }),
            ));
        let inputs = PREVIEW_STATE.with_borrow(|state| state.source_code.clone());
        record_compilation(&requested, compiled.as_ref(), &inputs, &source_file_versions.borrow());
        let mut diagnostics = test::without_info(diagnostics);
        let loaded_component_name =
            compiled.as_ref().map(|compiled| compiled.definition.name().to_string());
        ui::diagnostics::set_compilation_diagnostics(
            &mut diagnostics,
            no_component,
            compiled.is_some(),
        );
        update_preview_area(
            compiled,
            LoadBehavior::Reload,
            open_import_callback,
            source_file_versions,
            i_slint_editor_preview::ByteFormat::Utf8,
        )
        .unwrap();
        i_slint_core::window::WindowInner::from_pub(editor.window()).draw_contents(|_, _| ());
        if let Some(name) = loaded_component_name {
            PREVIEW_STATE.with_borrow_mut(|state| {
                state.current_previewed_component.as_mut().unwrap().component = Some(name);
            });
        }
    }

    #[test]
    fn failed_compilation_cancels_inline_text_editing_before_recovery() {
        let editor = availability_test_editor();
        inline_text_edit::setup(&editor);
        let source = r##"export component Main inherits Window {
            width: 200px;
            height: 100px;
            Text { text: "Source"; color: #123456; stroke: #abcdef; stroke-width: 1px; }
        }"##;
        apply_availability_test_source(&editor, source, true);
        let path = i_slint_editor_preview::test::main_test_file_name();
        let offset = source.find("Text {").unwrap() as u32;
        PREVIEW_STATE.with_borrow_mut(|state| {
            state.selected = Some(ElementSelection {
                location: ElementLocation { path: path.clone(), offset: offset.into() },
                instance_index: 0,
                editing_text: false,
            });
        });
        let global = editor.global::<ui::InlineTextEdit>();
        let instance = component_instance().unwrap();
        let item = instance
            .component_item(
                &ElementLocation { path: path.clone(), offset: offset.into() },
                0,
                i_slint_core::InternalToken,
            )
            .unwrap();
        let paint = || {
            ["color", "stroke"].map(|property_name| {
                ComponentInstance::item_property(&item, property_name, i_slint_core::InternalToken)
                    .unwrap()
            })
        };
        let original_paint = paint();
        assert!(global.invoke_begin().success);
        assert!(global.get_active());
        assert_eq!(
            paint(),
            std::array::from_fn(|_| slint_interpreter::Value::Brush(slint::Brush::default()))
        );

        apply_availability_test_source(&editor, "export component Main { invalid }", true);
        preview_instance_ready();
        assert_eq!(
            editor.global::<ui::Diagnostics>().get_preview_availability(),
            ui::PreviewAvailability::Stale
        );
        assert!(PREVIEW_STATE.with_borrow(|state| state.text_edit_session.is_none()));
        assert!(!global.get_active());
        assert_eq!(paint(), original_paint);

        apply_availability_test_source(&editor, source, true);
        preview_instance_ready();
        assert!(!global.get_active());
        assert!(PREVIEW_STATE.with_borrow(|state| state.text_edit_session.is_none()));
        assert!(global.invoke_begin().success);
        assert!(global.get_active());
        inline_text_edit::discard();
        reset_preview_state(Default::default());
    }

    #[test]
    fn availability_retains_failed_reloads_and_recovers_with_warnings() {
        let editor = availability_test_editor();
        let global = editor.global::<ui::Diagnostics>();
        let valid = "export component Main inherits Rectangle {}";
        apply_availability_test_source(&editor, valid, true);
        assert_eq!(global.get_preview_availability(), ui::PreviewAvailability::Current);
        assert!(global.get_preview_editable());
        let retained = editor.global::<ui::Api>().get_preview_area();
        for _ in 0..2 {
            apply_availability_test_source(&editor, "export component Main { invalid }", true);
            assert_eq!(global.get_preview_availability(), ui::PreviewAvailability::Stale);
            assert!(!global.get_preview_editable());
            assert!(component_instance().is_some());
            assert_eq!(editor.global::<ui::Api>().get_preview_area(), retained);
            assert!(global.get_errors().row_count() > 0);
        }
        for compiling in [true, false] {
            global.set_compiling(compiling);
            assert_eq!(global.get_preview_availability(), ui::PreviewAvailability::Stale);
        }
        apply_availability_test_source(
            &editor,
            "export component Main inherits Rectangle { color: red; }",
            true,
        );
        assert_eq!(global.get_preview_availability(), ui::PreviewAvailability::Current);
        assert!(global.get_preview_editable());
        assert_eq!(global.get_errors().row_count(), 0);
        assert!(global.get_warnings().row_count() > 0);
        for compiling in [true, false] {
            global.set_compiling(compiling);
            assert!(global.get_preview_editable());
        }
        apply_availability_test_source(&editor, "export struct Data { value: int }", true);
        assert_eq!(global.get_preview_availability(), ui::PreviewAvailability::Stale);
        assert!(component_instance().is_some());
        assert!(global.get_errors().row_count() > 0);
        reset_preview_state(Default::default());
    }

    #[test]
    fn switching_preview_targets_keeps_the_canvas_until_the_next_load() {
        let editor = availability_test_editor();
        let global = editor.global::<ui::Diagnostics>();
        let main = i_slint_editor_preview::test::main_test_file_name().to_url().unwrap();
        let other = Url::from_file_path(main.to_file_path().unwrap().with_file_name("other.slint"))
            .unwrap();
        for (url, component, retain) in [
            (main.clone(), Some("Main"), true),
            (main.clone(), None, true),
            (main.clone(), Some("Other"), false),
            (other, Some("Main"), false),
        ] {
            PREVIEW_STATE.with_borrow_mut(|state| {
                state
                    .set_current_component(PreviewComponent { url: main.clone(), component: None });
            });
            apply_availability_test_source(
                &editor,
                "export component Main inherits Rectangle {}",
                true,
            );
            let generation = editor.global::<ui::Hover>().get_preview_generation();
            PREVIEW_STATE.with_borrow_mut(|state| {
                state.selected = Some(ElementSelection {
                    location: ElementLocation {
                        path: SourcePath::from_url(&main),
                        offset: 0.into(),
                    },
                    instance_index: 0,
                    editing_text: false,
                });
                state.set_current_component(PreviewComponent {
                    url: url.clone(),
                    component: component.map(str::to_owned),
                });
                assert!(state.dependencies.contains(&url));
                assert_eq!(state.component_instance().is_some(), retain);
                assert_eq!(state.document_cache.borrow().is_some(), retain);
                assert_eq!(state.selected.is_some(), retain);
            });
            assert_ne!(editor.global::<ui::Api>().get_preview_area(), Default::default());
            assert!(editor.global::<ui::Api>().get_outline().row_count() > 0);
            assert_eq!(
                global.get_preview_availability(),
                if retain {
                    ui::PreviewAvailability::Current
                } else {
                    ui::PreviewAvailability::Stale
                },
            );
            assert!(global.get_preview_usable());
            assert_eq!(editor.global::<ui::Hover>().get_preview_generation() == generation, retain);
            if !retain {
                let api = editor.global::<ui::Api>();
                let window = i_slint_core::window::WindowInner::from_pub(editor.window());
                api.set_editor_surface_mode(ui::EditorSurfaceMode::Image);
                window.draw_contents(|_, _| ());
                api.set_editor_surface_mode(ui::EditorSurfaceMode::Component);
                window.draw_contents(|_, _| ());
                assert!(component_instance().is_none());
                assert_eq!(global.get_preview_availability(), ui::PreviewAvailability::Stale);
                PREVIEW_STATE.with_borrow_mut(|state| {
                    state.set_current_component(PreviewComponent {
                        url: main.join("third.slint").unwrap(),
                        component: None,
                    });
                });
                assert_ne!(api.get_preview_area(), Default::default());
                assert_eq!(global.get_preview_availability(), ui::PreviewAvailability::Stale);
                apply_availability_test_source(&editor, "export component Main { invalid }", true);
                assert!(component_instance().is_none());
                assert_eq!(global.get_preview_availability(), ui::PreviewAvailability::Unavailable);
                assert_eq!(editor.global::<ui::Api>().get_preview_area(), Default::default());
                assert_eq!(editor.global::<ui::Api>().get_outline().row_count(), 0);
            }
        }
        reset_preview_state(Default::default());
    }

    #[test]
    fn component_free_files_clear_the_preview_without_hiding_real_errors() {
        let editor = availability_test_editor();
        let global = editor.global::<ui::Diagnostics>();
        let url = i_slint_editor_preview::test::main_test_file_name().to_url().unwrap();
        for (source, requested, source_available, expected, errors, warnings) in [
            ("", None, true, ui::PreviewAvailability::NoComponent, false, false),
            (
                "export struct Data { value: int }",
                None,
                true,
                ui::PreviewAvailability::NoComponent,
                false,
                false,
            ),
            (
                "export global Data := { out property <int> value: 42; }",
                None,
                true,
                ui::PreviewAvailability::NoComponent,
                false,
                true,
            ),
            (
                "import { Missing } from \"missing.slint\";",
                None,
                true,
                ui::PreviewAvailability::Stale,
                true,
                false,
            ),
            (
                "export struct Data { invalid }",
                None,
                true,
                ui::PreviewAvailability::Stale,
                true,
                false,
            ),
            ("", None, false, ui::PreviewAvailability::Stale, true, false),
            (
                "export component Main inherits Rectangle {}",
                Some("Missing"),
                true,
                ui::PreviewAvailability::Unavailable,
                true,
                false,
            ),
        ] {
            PREVIEW_STATE.with_borrow_mut(|state| {
                state.set_current_component(PreviewComponent { url: url.clone(), component: None });
            });
            apply_availability_test_source(
                &editor,
                "export component Main inherits Rectangle {}",
                true,
            );
            PREVIEW_STATE.with_borrow_mut(|state| {
                state.set_current_component(PreviewComponent {
                    url: url.clone(),
                    component: requested.map(str::to_owned),
                });
            });
            apply_availability_test_source(&editor, source, source_available);
            assert_eq!(global.get_preview_availability(), expected, "{source}");
            assert_eq!(global.get_errors().row_count() > 0, errors, "{source}");
            assert_eq!(global.get_warnings().row_count() > 0, warnings, "{source}");
            assert_eq!(component_instance().is_some(), expected == ui::PreviewAvailability::Stale);
            if expected == ui::PreviewAvailability::NoComponent {
                assert!(PREVIEW_STATE.with_borrow(|state| state.dependencies.contains(&url)));
                assert_eq!(editor.global::<ui::Api>().get_preview_area(), Default::default());
                assert!(
                    global.get_entries().iter().all(|entry| entry.message != "No component found")
                );
            }
        }
        reset_preview_state(Default::default());
    }

    #[test]
    fn resetting_project_clears_availability_and_queued_preview_output() {
        let editor = availability_test_editor();
        let global = editor.global::<ui::Diagnostics>();
        apply_availability_test_source(
            &editor,
            "export component Main inherits Rectangle {}",
            true,
        );
        let generation = Some(editor.global::<ui::Hover>().get_preview_generation());
        ui::diagnostics::append_preview_debug_message(generation, None, "Before reset");
        assert_eq!(global.get_entries().row_count(), 1);
        global.set_compiling(true);
        reset_project_state(Some(Url::parse("file:///new/").unwrap()));
        assert_eq!(global.get_preview_availability(), ui::PreviewAvailability::Unavailable);
        assert!(!global.get_preview_editable());
        assert!(!global.get_compiling());
        assert!(component_instance().is_none());
        assert_eq!(editor.global::<ui::Api>().get_preview_area(), Default::default());
        ui::diagnostics::append_preview_debug_message(generation, None, "Queued before reset");
        assert_eq!(global.get_entries().row_count(), 0);
        reset_preview_state(Default::default());
    }

    #[test]
    fn retained_preview_output_survives_failures_but_not_replacement() {
        let editor = availability_test_editor();
        let global = editor.global::<ui::Diagnostics>();
        let valid = "export component Main inherits Rectangle {}";
        apply_availability_test_source(&editor, valid, true);
        let generation = Some(editor.global::<ui::Hover>().get_preview_generation());
        apply_availability_test_source(&editor, "export component Main { invalid }", true);
        let count = global.get_entries().row_count();
        ui::diagnostics::append_preview_debug_message(generation, None, "Retained preview");
        assert_eq!(global.get_entries().row_count(), count + 1);
        apply_availability_test_source(&editor, valid, true);
        ui::diagnostics::append_preview_debug_message(
            generation,
            None,
            "Queued before replacement",
        );
        assert_eq!(global.get_entries().row_count(), 0);
        ui::diagnostics::append_preview_debug_message(
            Some(editor.global::<ui::Hover>().get_preview_generation()),
            None,
            "Replacement preview",
        );
        assert_eq!(global.get_entries().row_count(), 1);
        reset_preview_state(Default::default());
    }

    #[test]
    fn project_display_edits_use_the_raw_manifest() {
        let editor = availability_test_editor();
        apply_availability_test_source(
            &editor,
            "export component Main inherits Rectangle {}",
            true,
        );
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("slint-project.json");
        let url = Url::from_file_path(&path).unwrap();
        let original = r#"{"edition":"1.20","main":"main.slint",/* keep */"metadata":{"visual-editor":{"old":"🦊"}}}"#;
        std::fs::write(&path, original).unwrap();
        set_contents(&VersionedUrl::new(url.clone(), Some(1)), original.into());
        let messages = Rc::new(RefCell::new(Vec::new()));
        PREVIEW_STATE.with_borrow_mut(|state| {
            *state.to_lsp.borrow_mut() =
                Some(Rc::new(CapturePreviewToLsp { messages: messages.clone() }));
        });
        let document_cache = document_cache().unwrap();
        let source_file = PREVIEW_STATE.with_borrow(|state| {
            workspace_edit_source_file(&document_cache, &state.source_code, &url).unwrap()
        });
        let edit = project_file::update_displays_edit(
            &source_file,
            Some(1),
            &[ui::Display { width: 720, height: 1280, name: "Tablet".into() }],
            document_cache.format,
        )
        .unwrap();
        assert!(send_workspace_edit("Displays".into(), edit.clone(), true));
        assert!(!send_workspace_edit("Successive displays".into(), edit.clone(), true));
        let result =
            text_edit::apply_workspace_edit_with_source(&edit, document_cache.format, |_| {
                Some(source_file.clone())
            })
            .unwrap();
        assert!(result[0].contents.contains("Tablet"));
        assert!(result[0].contents.contains("/* keep */"));
        assert_eq!(inspector_test_workspace_edit(&messages.borrow()), edit);
        set_contents(&VersionedUrl::new(url, None), result[0].contents.clone());
        preview_instance_ready();
        assert!(!editor.global::<ui::Api>().get_undo_enabled());
        reset_preview_state(Default::default());
    }

    #[test]
    fn adding_component_sends_the_edit_before_clearing_and_reloads_its_source() {
        let editor = availability_test_editor();
        apply_availability_test_source(
            &editor,
            "export component Main inherits Rectangle {}",
            true,
        );
        let document_cache = document_cache().unwrap();
        let url = PREVIEW_STATE.with_borrow(|state| state.current_component().unwrap().url);
        let messages = Rc::new(RefCell::new(Vec::new()));
        PREVIEW_STATE.with_borrow_mut(|state| {
            *state.to_lsp.borrow_mut() =
                Some(Rc::new(CapturePreviewToLsp { messages: messages.clone() }));
        });

        add_new_component();

        let messages = messages.borrow();
        let [PreviewToLspMessage::SendWorkspaceEdit { edit, .. }] = messages.as_slice() else {
            panic!("Missing component source edit: {messages:?}");
        };
        let edited = text_edit::apply_workspace_edit(&document_cache, edit).unwrap();
        let [edited] = edited.as_slice() else {
            panic!("Expected one edited file");
        };
        PREVIEW_STATE.with_borrow(|state| {
            assert!(state.component_instance().is_none());
            assert!(state.dependencies.contains(&url));
            assert_eq!(
                state.current_component().unwrap().component.as_deref(),
                Some("MyComponent")
            );
            assert!(state.selected.is_some());
            assert!(state.notify_editor_about_selection_after_update);
        });
        set_contents(&VersionedUrl::new(url, Some(25)), edited.contents.clone());
        assert_eq!(
            PREVIEW_STATE.with_borrow(|state| state.loading_state),
            PreviewFutureState::PreLoading
        );
        reset_preview_state(Default::default());
    }

    #[test]
    fn completed_hit_test_miss_clears_selection_and_notifies_editor() {
        let code = r#"export component Main inherits Window {
    width: 200px;
    height: 100px;
    Rectangle { x: 20px; y: 20px; width: 40px; height: 40px; }
}"#;
        let messages = Rc::new(RefCell::new(Vec::new()));
        reset_preview_state(messages.clone());
        let instance = test::interpret_test("fluent", code);
        PREVIEW_STATE.with_borrow(|state| state.handle.replace(Some(instance.clone_strong())));

        element_selection::select_element_at(30.0, 30.0, false);
        let selected = selected_element().expect("Rectangle selected");
        assert_eq!(selected.location.offset, (code.find("Rectangle").unwrap() as u32).into());
        messages.as_ref().borrow_mut().clear();

        let previous_instance = PREVIEW_STATE.with_borrow(|state| state.handle.take());
        element_selection::select_element_at(-10.0, -10.0, false);
        assert_eq!(selected_element(), Some(selected));
        assert!(messages.borrow().is_empty());
        PREVIEW_STATE.with_borrow(|state| state.handle.replace(previous_instance));

        element_selection::select_element_at(-10.0, -10.0, false);
        assert!(selected_element().is_none());
        assert_matches!(messages.borrow().as_slice(), [PreviewToLspMessage::ClearHighlight]);
    }

    #[test]
    fn unselect_respects_selection_notification() {
        for notification in [
            SelectionNotification::Never,
            SelectionNotification::Now,
            SelectionNotification::AfterUpdate,
        ] {
            let notify_now = notification == SelectionNotification::Now;
            let notify_after_update = notification == SelectionNotification::AfterUpdate;
            let messages = Rc::new(RefCell::new(Vec::new()));
            reset_preview_state(messages.clone());
            PREVIEW_STATE.with_borrow_mut(|state| {
                state.selected = Some(ElementSelection {
                    location: ElementLocation {
                        path: i_slint_editor_preview::test::main_test_file_name(),
                        offset: 0.into(),
                    },
                    instance_index: 0,
                    editing_text: false,
                });
            });

            element_selection::unselect_element(notification);

            PREVIEW_STATE.with_borrow(|state| {
                assert!(state.selected.is_none());
                assert_eq!(state.notify_editor_about_selection_after_update, notify_after_update);
            });
            if notify_now {
                assert_matches!(
                    messages.borrow().as_slice(),
                    [PreviewToLspMessage::ClearHighlight]
                );
            } else {
                assert!(messages.borrow().is_empty());
            }

            messages.as_ref().borrow_mut().clear();
            element_selection::reselect_element();
            element_selection::unselect_element(SelectionNotification::Now);
            assert!(messages.borrow().is_empty());
        }
    }

    #[cfg(feature = "debugger")]
    mod debugger {
        use super::*;

        const SOURCE_POSITION_TEST: &str = "export component Main inherits Window {
    width: 200px;
    height: 100px;
    Text {
        text: \"inside\";
    }
}
";

        /// The position of `text: "inside"` in [`SOURCE_POSITION_TEST`].
        const INSIDE_TEXT: lsp_types::Position = lsp_types::Position { line: 4, character: 8 };

        fn selected_offset(url: &Url) -> Option<u32> {
            selected_element()
                .filter(|selection| selection.location.path == SourcePath::from_url(url))
                .map(|selection| selection.location.offset.into())
        }

        fn text_offset() -> Option<u32> {
            SOURCE_POSITION_TEST.find("Text {").map(|offset| offset as u32)
        }

        #[test]
        fn a_source_position_in_the_preview_selects_its_element() {
            let editor = availability_test_editor();
            apply_availability_test_source(&editor, SOURCE_POSITION_TEST, true);
            let url = i_slint_editor_preview::test::main_test_file_name().to_url().unwrap();

            show_source_position(url.clone(), INSIDE_TEXT);

            assert_eq!(selected_offset(&url), text_offset());
            reset_preview_state(Default::default());
        }

        #[test]
        fn a_source_position_outside_the_preview_keeps_the_selection() {
            let editor = availability_test_editor();
            apply_availability_test_source(&editor, SOURCE_POSITION_TEST, true);
            let other = Url::from_file_path(std::env::temp_dir().join("outside.slint")).unwrap();
            let selected = selected_element();

            show_source_position(other, INSIDE_TEXT);

            assert_eq!(selected_element(), selected);
            reset_preview_state(Default::default());
        }
    }

    #[test]
    fn loading_a_preview_selects_its_root_element() {
        let editor = availability_test_editor();
        let source = "export component Main inherits Rectangle {\n    Rectangle { width: 10px; height: 10px; }\n}";
        apply_availability_test_source(&editor, source, true);

        assert_eq!(
            selected_element().map(|selection| u32::from(selection.location.offset)),
            source.find("Rectangle {").map(|offset| offset as u32)
        );
        reset_preview_state(Default::default());
    }

    #[test]
    fn reloading_a_preview_keeps_an_empty_selection() {
        let editor = availability_test_editor();
        let source = "export component Main inherits Rectangle {\n    Rectangle { width: 10px; height: 10px; }\n}";
        apply_availability_test_source(&editor, source, true);
        element_selection::unselect_element(SelectionNotification::Never);

        apply_availability_test_source(&editor, source, true);

        assert_eq!(selected_element(), None);
        reset_preview_state(Default::default());
    }

    #[test]
    fn root_element_selection_is_not_moveable() {
        let editor = availability_test_editor();
        let source = "export component Main inherits Rectangle {\n    Rectangle { width: 10px; height: 10px; }\n}";
        apply_availability_test_source(&editor, source, true);
        for (offset, moveable) in
            [(source.find("Rectangle {"), false), (source.rfind("Rectangle {"), true)]
        {
            set_selected_element(
                Some(ElementSelection {
                    location: ElementLocation {
                        path: i_slint_editor_preview::test::main_test_file_name(),
                        offset: (offset.unwrap() as u32).into(),
                    },
                    instance_index: 0,
                    editing_text: false,
                }),
                SelectionNotification::Never,
            );
            assert!(PREVIEW_STATE.with_borrow(|state| state.selected.is_some()));
            assert_eq!(editor.global::<ui::Api>().get_selection().is_moveable, moveable);
        }
        reset_preview_state(Default::default());
    }

    #[test]
    fn missing_selection_respects_selection_notification() {
        i_slint_backend_testing::init_no_event_loop();
        let editor = ui::EditorUi::new().unwrap();
        let api = editor.global::<ui::Api>();
        let properties_api = editor.global::<ui::Properties>();
        for notification in [SelectionNotification::Never, SelectionNotification::Now] {
            let notify_now = notification == SelectionNotification::Now;
            let messages = Rc::new(RefCell::new(Vec::new()));
            reset_preview_state(messages.clone());
            PREVIEW_STATE.with_borrow_mut(|state| {
                state.api = <ui::Api as slint::Global<'_, ui::EditorUi>>::as_weak(&api);
                state.properties =
                    <ui::Properties as slint::Global<'_, ui::EditorUi>>::as_weak(&properties_api);
            });

            set_selected_element(
                Some(ElementSelection {
                    location: ElementLocation {
                        path: i_slint_editor_preview::test::main_test_file_name(),
                        offset: 0.into(),
                    },
                    instance_index: 0,
                    editing_text: false,
                }),
                notification,
            );

            assert!(PREVIEW_STATE.with_borrow(|state| state.selected.is_none()));
            if notify_now {
                assert_matches!(
                    messages.borrow().as_slice(),
                    [PreviewToLspMessage::ClearHighlight]
                );
            } else {
                assert!(messages.borrow().is_empty());
            }
        }
        reset_preview_state(Default::default());
    }

    #[test]
    fn opening_project_discards_previous_project_state() {
        reset_preview_state(Default::default());
        let old_url = Url::parse("file:///old/main.slint").unwrap();
        let new_root = Url::parse("file:///new/").unwrap();
        let old_project_generation = PREVIEW_STATE.with_borrow(|state| state.project_generation);
        let live_data_key = preview_data::PreviewDataKey {
            container: preview_data::PropertyContainer::Main,
            property_name: "value".into(),
        };
        let live_data = preview_data::PreviewData {
            ty: i_slint_compiler::langtype::Type::Int32,
            visibility: i_slint_compiler::native_class::PropertyVisibility::Input,
            value: Some(slint_interpreter::Value::Number(42.0)),
        };

        PREVIEW_STATE.with_borrow_mut(|state| {
            state.source_code.insert(
                old_url.clone(),
                SourceCodeCacheEntry { version: Some(1), code: "export component Old {}".into() },
            );
            state.dependencies.insert(old_url.clone());
            state.resources.insert(old_url.clone());
            state.config.overrides.style = Some("material".into());
            state.current_previewed_component =
                Some(PreviewComponent { url: old_url.clone(), component: Some("Old".into()) });
            state.initial_live_data.insert(live_data_key.clone(), live_data.clone());
            state.current_live_data.insert(live_data_key, live_data);
        });

        lsp_to_preview(LspToPreviewMessage::OpenProject { root: Some(new_root.clone()) });

        let new_project_generation = PREVIEW_STATE.with_borrow_mut(|state| {
            assert_eq!(state.current_project_root, Some(new_root));
            assert_ne!(state.project_generation, old_project_generation);
            assert!(state.current_previewed_component.is_none());
            assert_eq!(state.config, PreviewConfig::default());
            assert!(state.source_code.is_empty());
            assert!(state.dependencies.is_empty());
            assert!(state.resources.is_empty());
            assert!(state.initial_live_data.is_empty());
            assert!(state.current_live_data.is_empty());

            state.project_generation
        });
        assert!(!is_current_project_generation(old_project_generation));
        assert!(is_current_project_generation(new_project_generation));

        PREVIEW_STATE.with_borrow_mut(|state| {
            state.config.overrides.style = Some("material".into());
            state.source_code.insert(
                old_url.clone(),
                SourceCodeCacheEntry { version: Some(2), code: "export component Old {}".into() },
            );
            state.current_previewed_component =
                Some(PreviewComponent { url: old_url, component: None });
        });
        lsp_to_preview(LspToPreviewMessage::OpenProject { root: None });
        PREVIEW_STATE.with_borrow(|state| {
            assert!(state.current_project_root.is_none());
            assert!(state.current_previewed_component.is_none());
            assert_eq!(state.config, PreviewConfig::default());
            assert!(state.source_code.is_empty());
            assert_ne!(state.project_generation, new_project_generation);
        });
    }

    #[test]
    fn clearing_project_root_clears_the_file_tree() {
        let editor = availability_test_editor();
        let directory = tempfile::tempdir().unwrap();
        std::fs::write(directory.path().join("main.slint"), "export component Main {}").unwrap();
        let root = Url::from_directory_path(directory.path()).unwrap();
        let project = editor.global::<ui::Project>();
        let controller: ui::file_tree::SharedFileTreeController = Default::default();
        set_file_tree_controller(controller.clone());
        lsp_to_preview(LspToPreviewMessage::OpenProject { root: Some(root) });
        assert!(controller.as_ref().borrow().is_some());
        assert!(project.get_file_tree().row_count() > 0);

        lsp_to_preview(LspToPreviewMessage::OpenProject { root: None });
        assert!(controller.as_ref().borrow().is_none());
        PREVIEW_STATE.with_borrow(|state| assert!(state.current_project_root.is_none()));
        assert_eq!(project.get_file_tree().row_count(), 0);
    }

    #[test]
    fn opening_project_cancels_old_reload_work_and_allows_a_new_preview() {
        i_slint_backend_testing::init_no_event_loop();
        for loading_state in [
            PreviewFutureState::Pending,
            PreviewFutureState::PreLoading,
            PreviewFutureState::Loading,
            PreviewFutureState::NeedsReload,
        ] {
            reset_preview_state(Default::default());
            let timer_fired = Rc::new(std::cell::Cell::new(false));
            let timer_callback = timer_fired.clone();
            let old_project_generation = PREVIEW_STATE.with_borrow_mut(|state| {
                let timer = slint::Timer::default();
                timer.start(
                    slint::TimerMode::SingleShot,
                    std::time::Duration::from_millis(50),
                    move || {
                        timer_callback.set(true);
                    },
                );
                state.preview_loading_delay_timer = Some(timer);
                state.current_load_behavior = Some(LoadBehavior::BringWindowToFront);
                state.loading_state = loading_state;
                state.project_generation
            });

            reset_project_state(Some(Url::parse("file:///new/").unwrap()));
            PREVIEW_STATE.with_borrow(|state| {
                assert!(state.preview_loading_delay_timer.is_none());
                assert!(state.current_load_behavior.is_none());
                assert_eq!(state.loading_state, PreviewFutureState::Pending);
            });
            i_slint_backend_testing::mock_elapsed_time(100);
            assert!(!timer_fired.get());

            let component = PreviewComponent {
                url: Url::parse("file:///new/main.slint").unwrap(),
                component: None,
            };
            load_preview(component.clone(), LoadBehavior::BringWindowToFront);
            i_slint_compiler::poll_ready(reload_timer_function(old_project_generation));
            PREVIEW_STATE.with_borrow(|state| {
                assert_eq!(state.current_component(), Some(component));
                assert_eq!(state.loading_state, PreviewFutureState::PreLoading);
                assert_matches!(
                    state.current_load_behavior,
                    Some(LoadBehavior::BringWindowToFront)
                );
                assert!(state.preview_loading_delay_timer.as_ref().unwrap().running());
            });
        }
        reset_preview_state(Default::default());
    }

    #[test]
    fn reload_without_a_component_returns_to_idle() {
        reset_preview_state(Default::default());
        let project_generation = PREVIEW_STATE.with_borrow_mut(|state| {
            state.loading_state = PreviewFutureState::PreLoading;
            state.current_load_behavior = Some(LoadBehavior::BringWindowToFront);
            state.project_generation
        });
        i_slint_compiler::poll_ready(reload_timer_function(project_generation));
        assert_eq!(
            PREVIEW_STATE.with_borrow(|state| state.loading_state),
            PreviewFutureState::Pending
        );
    }

    #[test]
    fn property_edits_share_validation_and_telemetry() {
        const SOURCE: &str = r#"
export component Main inherits Rectangle {
    width: 30px;
    background: #000000;
}
"#;
        let path = i_slint_editor_preview::test::main_test_file_name();
        let url = path.to_url().unwrap();
        let mut document_cache = i_slint_editor_preview::test::empty_document_cache();
        let mut diagnostics = i_slint_compiler::diagnostics::BuildDiagnostics::default();
        i_slint_compiler::poll_ready(document_cache.load_url(
            &url,
            Some(1),
            SOURCE.to_owned(),
            &mut diagnostics,
        ))
        .unwrap();
        assert!(!diagnostics.has_errors());

        let document_cache = Rc::new(document_cache);
        let offset = SOURCE.find("Rectangle {").unwrap() as i32;
        for kind in ["single", "batch"] {
            for case in ["valid", "stale", "pending", "invalid"] {
                let messages = Rc::new(RefCell::new(Vec::new()));
                reset_preview_state(messages.clone());
                PREVIEW_STATE.with_borrow_mut(|state| {
                    state.document_cache.replace(Some(document_cache.clone()));
                    if case == "pending" {
                        state.pending_documents.insert(url.clone());
                    }
                });
                let version = if case == "stale" { 0 } else { 1 };
                let name: SharedString =
                    if case == "invalid" { "unknown" } else { "background" }.into();
                assert_eq!(
                    test_code_binding(
                        url.as_str().into(),
                        version,
                        offset,
                        name.clone(),
                        "#12345678".into(),
                    ),
                    case == "valid" || case == "pending",
                );
                assert!(messages.borrow().is_empty());
                let accepted = match kind {
                    "single" => set_code_binding(
                        url.as_str().into(),
                        version,
                        offset,
                        name,
                        "#12345678".into(),
                    ),
                    "batch" => set_code_bindings(
                        url.as_str().into(),
                        version,
                        offset,
                        [
                            ui::CodeBinding { name, value: "#12345678".into() },
                            ui::CodeBinding { name: "width".into(), value: "40px".into() },
                        ],
                    ),
                    _ => unreachable!(),
                };
                assert_eq!(accepted, case == "valid", "{kind}: {case}");
                let messages = messages.borrow();
                assert_eq!(
                    messages
                        .iter()
                        .filter(|message| matches!(
                            message, PreviewToLspMessage::TelemetryEvent(event)
                                if event.get("type") == Some(&serde_json::json!("property_changed"))
                        ))
                        .count(),
                    1
                );
                let edits: Vec<_> = messages
                    .iter()
                    .filter_map(|message| {
                        if let PreviewToLspMessage::SendWorkspaceEdit { edit, .. } = message {
                            Some(edit)
                        } else {
                            None
                        }
                    })
                    .collect();
                assert_eq!(edits.len(), usize::from(case == "valid"), "{kind}: {case}");
                if let Some(edit) = edits.first() {
                    let applied = text_edit::apply_workspace_edit(&document_cache, edit).unwrap();
                    let mut expected = SOURCE.replace("#000000", "#12345678");
                    if kind == "batch" {
                        expected = expected.replace("30px", "40px");
                    }
                    assert_eq!(applied[0].contents, expected);
                }
            }
        }
        reset_preview_state(Default::default());
    }

    #[test]
    fn source_push_only_invalidates_relevant_inspector_edits() {
        i_slint_backend_testing::init_no_event_loop();
        reset_preview_state(Default::default());
        let editor = ui::EditorUi::new().unwrap();
        let api = editor.global::<ui::Api>();
        let properties_api = editor.global::<ui::Properties>();
        let path = std::env::temp_dir().join("inspector-push.slint");
        let url = Url::from_file_path(&path).unwrap();
        PREVIEW_STATE.with_borrow_mut(|state| {
            state.api = <ui::Api as slint::Global<'_, ui::EditorUi>>::as_weak(&api);
            state.properties =
                <ui::Properties as slint::Global<'_, ui::EditorUi>>::as_weak(&properties_api);
            state.selected = Some(ElementSelection {
                location: ElementLocation { path: SourcePath::new(path), offset: 0.into() },
                instance_index: 0,
                editing_text: false,
            });
            state.dependencies.insert(url.clone());
            state
                .source_code
                .insert(url.clone(), SourceCodeCacheEntry { version: Some(1), code: "old".into() });
        });
        set_contents(&VersionedUrl::new(url.clone(), Some(1)), "old".into());
        assert_eq!(properties_api.get_inspector_generation(), 0);
        let unrelated = Url::from_file_path(std::env::temp_dir().join("unrelated.slint")).unwrap();
        set_contents(&VersionedUrl::new(unrelated, Some(2)), "other".into());
        assert_eq!(properties_api.get_inspector_generation(), 0);
        set_contents(&VersionedUrl::new(url.clone(), Some(2)), "old".into());
        assert_eq!(properties_api.get_inspector_generation(), 1);
        set_contents(&VersionedUrl::new(url, Some(2)), "new".into());
        assert_eq!(properties_api.get_inspector_generation(), 2);
        reset_preview_state(Default::default());
    }

    const ROTATED_SOURCE: &str = r#"
export component Main {
    width: 400px;
    height: 400px;
    outer := Rectangle {
        x: 100px;
        y: 40px;
        width: 200px;
        height: 200px;
        transform-rotation: 90deg;
        inner := Rectangle {
            x: 20px;
            y: 30px;
            width: 40px;
            height: 60px;
            transform-rotation: 45deg;
        }
    }
    corner := Rectangle {
        x: 40px;
        y: 60px;
        width: 80px;
        height: 40px;
        transform-rotation: 90deg;
        transform-origin: { x: 0px, y: 0px };
    }
    zoomed := Rectangle {
        x: 40px;
        y: 60px;
        width: 80px;
        height: 40px;
        transform-scale: 2;
        transform-rotation: 90deg;
    }
    stretched := Rectangle {
        x: 40px;
        y: 60px;
        width: 80px;
        height: 40px;
        transform-scale-x: 3;
    }
    stretched_parent := Rectangle {
        x: 40px;
        y: 200px;
        width: 200px;
        height: 100px;
        transform-scale-x: 3;
        sheared := Rectangle {
            x: 20px;
            y: 10px;
            width: 80px;
            height: 40px;
            transform-rotation: 30deg;
        }
    }
}
"#;

    fn element_offset(id: &str) -> u32 {
        let declaration = ROTATED_SOURCE.find(&format!("{id} :=")).expect("element declaration");
        (declaration + ROTATED_SOURCE[declaration..].find("Rectangle").expect("element type"))
            as u32
    }

    fn geometry_of(
        instance: &ComponentInstance,
        id: &str,
    ) -> slint_interpreter::highlight::HighlightedRect {
        let location = ElementLocation {
            path: i_slint_editor_preview::test::main_test_file_name(),
            offset: element_offset(id).into(),
        };
        *instance.component_positions(&location).first().expect("geometry")
    }

    fn element_node_of(id: &str) -> ElementRcNode {
        let path = i_slint_editor_preview::test::main_test_file_name();
        document_cache()
            .expect("document cache")
            .element_at_offset(&path.to_url().unwrap(), element_offset(id).into())
            .expect("element node")
    }

    /// Wires `instance` into the preview state the way `set_preview_factory` does, so that the
    /// geometry overrides of a drag reach the previewed element.
    fn install_preview_instance(instance: &ComponentInstance) {
        let overrides = PREVIEW_STATE.with_borrow(|preview_state| {
            preview_state.handle.replace(Some(instance.clone_strong()));
            preview_state.debug_hook_overrides.clone()
        });
        overrides.install_debug_hook_callback(instance);
    }

    fn inspector_test_messages() -> Rc<RefCell<Vec<PreviewToLspMessage>>> {
        let messages = Rc::new(RefCell::new(Vec::new()));
        PREVIEW_STATE.with_borrow_mut(|state| {
            *state.to_lsp.borrow_mut() =
                Some(Rc::new(CapturePreviewToLsp { messages: messages.clone() }));
        });
        messages
    }

    fn inspector_test_workspace_edit(messages: &[PreviewToLspMessage]) -> lsp_types::WorkspaceEdit {
        let mut edits = messages.iter().filter_map(|message| match message {
            PreviewToLspMessage::SendWorkspaceEdit { edit, .. } => Some(edit),
            _ => None,
        });
        let edit = edits.next().expect("Expected one workspace edit").clone();
        assert!(edits.next().is_none());
        edit
    }

    fn apply_inspector_test_edit(edit: &lsp_types::WorkspaceEdit) -> Vec<text_edit::EditedText> {
        let cache = document_cache().unwrap();
        PREVIEW_STATE.with_borrow(|state| {
            text_edit::apply_workspace_edit_with_source(edit, cache.format, |url| {
                workspace_edit_source_file(&cache, &state.source_code, url)
            })
            .unwrap()
        })
    }

    fn inspector_test_target(editor: &ui::EditorUi, source: &str) {
        apply_availability_test_source(editor, source, true);
        let properties_api = editor.global::<ui::Properties>();
        properties_api.on_inspector_preview(inspector::preview_property);
        properties_api.on_inspector_commit(inspector::commit_properties);
        properties_api.on_inspector_cancel(inspector::cancel);
        slint_editor::component_support::recent_fills::setup(
            &properties_api,
            <ui::Properties as slint::Global<'_, ui::EditorUi>>::as_weak(&properties_api),
        );
        element_selection::restore_selection(
            ElementSelection {
                location: ElementLocation {
                    path: SourcePath::from_url(
                        &PREVIEW_STATE.with_borrow(|state| state.current_component().unwrap().url),
                    ),
                    offset: element_offset("inner").into(),
                },
                instance_index: 0,
                editing_text: false,
            },
            SelectionNotification::Never,
        );
    }

    fn inspector_number(number: f32, unit: &str) -> ui::PropertyEditValue {
        ui::PropertyEditValue {
            kind: ui::PropertyEditKind::Number,
            number,
            unit: unit.into(),
            ..Default::default()
        }
    }

    fn confirm_inspector_edit(editor: &ui::EditorUi, url: &Url, contents: &str) {
        set_contents(&VersionedUrl::new(url.clone(), None), contents.into());
        apply_availability_test_source(editor, contents, true);
        preview_instance_ready();
    }

    #[test]
    fn reporting_the_current_contents_again_keeps_an_edit_pending() {
        let editor = availability_test_editor();
        inspector_test_target(&editor, ROTATED_SOURCE);
        let url = PREVIEW_STATE.with_borrow(|state| state.current_component().unwrap().url);
        assert!(inspector::preview_property(
            "transform-rotation".into(),
            inspector_number(60., "deg")
        ));
        assert!(inspector::commit_properties());

        set_contents(&VersionedUrl::new(url, None), ROTATED_SOURCE.into());
        assert!(file_edit_pending());
        reset_preview_state(Default::default());
    }

    #[test]
    fn inspector_typed_edits_commit_latest_values_together() {
        let editor = availability_test_editor();
        inspector_test_target(&editor, ROTATED_SOURCE);
        let url = PREVIEW_STATE.with_borrow(|state| state.current_component().unwrap().url);
        let messages = inspector_test_messages();
        for (name, value) in [
            ("transform-rotation", inspector_number(45., "deg")),
            ("border-width", inspector_number(3., "px")),
            ("transform-rotation", inspector_number(60., "deg")),
        ] {
            assert!(inspector::preview_property(name.into(), value));
        }
        let instance = component_instance().unwrap();
        assert_eq!(
            instance.component_positions(&ElementLocation {
                path: SourcePath::from_url(&url),
                offset: element_offset("inner").into()
            })[0]
                .transform_rotation,
            60.
        );
        assert!(inspector::commit_properties());
        let undo_while_pending = editor.global::<ui::Api>().get_undo_enabled();
        assert!(!inspector::commit_properties());
        inspector::cancel();
        assert_eq!(
            instance.component_positions(&ElementLocation {
                path: SourcePath::from_url(&url),
                offset: element_offset("inner").into()
            })[0]
                .transform_rotation,
            60.
        );
        let sent = messages.as_ref().borrow();
        let edit = inspector_test_workspace_edit(&sent);
        assert_eq!(sent.iter().filter(|message| matches!(message,
            PreviewToLspMessage::TelemetryEvent(event) if event.get("type") == Some(&serde_json::json!("property_changed"))
        )).count(), 1);
        let result = apply_inspector_test_edit(&edit);
        assert_eq!(result.len(), 1);
        assert!(result[0].contents.contains("transform-rotation: 60deg;"));
        assert!(result[0].contents.contains("border-width: 3px;"));
        assert!(!result[0].contents.contains("45deg"));
        drop(sent);
        confirm_inspector_edit(&editor, &url, &result[0].contents);
        assert!(!undo_while_pending);
        assert!(editor.global::<ui::Api>().get_undo_enabled());
        reset_preview_state(Default::default());
    }

    #[test]
    fn inspector_typed_values_preserve_literal_intent_and_validate_types() {
        let editor = availability_test_editor();
        let source = ROTATED_SOURCE.replace(
            "height: 60px;",
            r#"height: 60px;
            opacity: 0.2 + 0.3;
            in-out property <bool> enabled: false;
            in-out property <int> count: 1;
            in-out property <string> label: "before";
            in-out property <TextHorizontalAlignment> alignment: left;
        "#,
        );
        inspector_test_target(&editor, &source);
        let messages = inspector_test_messages();
        let mut value = ui::PropertyEditValue::default();
        for (name, kind) in [
            ("enabled", ui::PropertyEditKind::Boolean),
            ("count", ui::PropertyEditKind::Integer),
            ("label", ui::PropertyEditKind::String),
            ("alignment", ui::PropertyEditKind::Enumeration),
            ("background", ui::PropertyEditKind::Fill),
        ] {
            value.kind = kind;
            value.boolean = true;
            value.integer = 7;
            value.text =
                if name == "alignment" { "center".into() } else { "after\n\"text\"".into() };
            value.fill.color = slint::Color::from_rgb_u8(18, 52, 86);
            assert!(inspector::preview_property(name.into(), value.clone()), "{name}");
        }
        value.kind = ui::PropertyEditKind::Enumeration;
        value.text = "invalid-member".into();
        assert!(!inspector::preview_property("alignment".into(), value));
        assert!(inspector::preview_property("opacity".into(), inspector_number(0.5, "")));
        assert!(inspector::commit_properties());
        let messages = messages.as_ref().borrow();
        let edit = inspector_test_workspace_edit(&messages);
        let result = apply_inspector_test_edit(&edit);
        for expression in ["enabled: true;", "count: 7;", "alignment: center;", "opacity: 0.5;"] {
            assert!(result[0].contents.contains(expression), "{expression}");
        }
        assert!(result[0].contents.contains(r#"label: "after\n\"text\"";"#));
        reset_preview_state(Default::default());
    }

    #[test]
    fn fill_transactions_submit_only_the_latest_values_without_updating_recent_fills() {
        let editor = availability_test_editor();
        let source = ROTATED_SOURCE.replace(
            "height: 60px;",
            "height: 60px; background: #112233; border-color: #445566; drop-shadow-color: #778899;",
        );
        inspector_test_target(&editor, &source);
        let messages = inspector_test_messages();
        let api = editor.global::<ui::Api>();
        let properties_api = editor.global::<ui::Properties>();
        let first = slint::Color::from_rgb_u8(255, 0, 0);
        let border = slint::Color::from_rgb_u8(0, 0, 255);
        let latest = slint::Color::from_rgb_u8(0, 255, 0);
        for (name, color) in [
            ("background", first),
            ("border-color", border),
            ("background", latest),
            ("drop-shadow-color", slint::Color::from_rgb_u8(0x77, 0x88, 0x99)),
        ] {
            assert!(inspector::preview_property(
                name.into(),
                ui::PropertyEditValue {
                    kind: ui::PropertyEditKind::Fill,
                    fill: ui::FillData { color, ..Default::default() },
                    ..Default::default()
                }
            ));
        }
        assert_eq!(properties_api.get_recent_fills().row_count(), 0);
        assert!(inspector::commit_properties());
        assert!(file_edit_pending());
        let undo_while_pending = api.get_undo_enabled();
        assert_eq!(properties_api.get_recent_fills().row_count(), 0);
        let edit = inspector_test_workspace_edit(&messages.as_ref().borrow());
        let result = apply_inspector_test_edit(&edit);
        assert!(result[0].contents.contains("background: #00ff00;"));
        assert!(result[0].contents.contains("border-color: #0000ff;"));
        assert!(result[0].contents.contains("drop-shadow-color: #778899;"));
        assert!(!inspector::commit_properties());
        inspector::cancel();
        assert_eq!(properties_api.get_recent_fills().row_count(), 0);
        let url = PREVIEW_STATE.with_borrow(|state| state.current_component().unwrap().url);
        confirm_inspector_edit(&editor, &url, &result[0].contents);
        assert!(!undo_while_pending);
        assert!(api.get_undo_enabled());
        reset_preview_state(Default::default());
    }

    #[test]
    fn inspector_corner_radius_commit_writes_a_shared_radius_once() {
        let editor = availability_test_editor();
        let source = ROTATED_SOURCE.replace(
            "height: 60px;",
            "height: 60px;\n            border-top-left-radius: 12px;\n            border-top-right-radius: 12px;\n            border-bottom-left-radius: 12px;\n            border-bottom-right-radius: 12px;",
        );
        inspector_test_target(&editor, &source);
        let messages = inspector_test_messages();
        for name in [
            "border-top-left-radius",
            "border-top-right-radius",
            "border-bottom-left-radius",
            "border-bottom-right-radius",
        ] {
            assert!(
                inspector::preview_property(name.into(), inspector_number(20., "px")),
                "{name}"
            );
        }
        assert!(inspector::commit_properties());
        let edit = inspector_test_workspace_edit(&messages.as_ref().borrow());
        let contents = &apply_inspector_test_edit(&edit)[0].contents;
        let inner =
            &contents[contents.find("inner :=").unwrap()..contents.find("corner :=").unwrap()];
        assert!(inner.contains("border-radius: 20px;"), "{inner}");
        assert!(!inner.contains("-radius: 12px"), "{inner}");
        reset_preview_state(Default::default());
    }

    #[test]
    fn corner_radius_persist_writes_a_shared_radius_once() {
        use ui::CanvasCorner::*;
        let editor = availability_test_editor();
        let cases: [(&str, &[(ui::CanvasCorner, f32)], &[&str], &[&str]); 5] = [
            (
                "border-radius: 4px + 4px;",
                &[(TopLeft, 20.)],
                &["border-radius: 4px + 4px;", "border-top-left-radius: 20px;"],
                &[
                    "border-top-right-radius",
                    "border-bottom-left-radius",
                    "border-bottom-right-radius",
                ],
            ),
            (
                "border-top-left-radius: 12px; border-top-right-radius: 12px; border-bottom-left-radius: 12px; border-bottom-right-radius: 12px;",
                &[(TopLeft, 48.), (TopRight, 48.), (BottomLeft, 48.), (BottomRight, 48.)],
                &["border-radius: 48px;"],
                &[
                    "border-top-left-radius",
                    "border-top-right-radius",
                    "border-bottom-left-radius",
                    "border-bottom-right-radius",
                ],
            ),
            (
                "border-top-left-radius: 8px; border-top-right-radius: 8px; border-bottom-left-radius: 8px; border-bottom-right-radius: 8px;",
                &[(TopLeft, 20.)],
                &["border-radius: 8px;", "border-top-left-radius: 20px;"],
                &[
                    "border-top-right-radius",
                    "border-bottom-left-radius",
                    "border-bottom-right-radius",
                ],
            ),
            (
                "border-radius: 8px; border-top-left-radius: 20px;",
                &[(TopLeft, 8.)],
                &["border-radius: 8px;"],
                &["border-top-left-radius"],
            ),
            (
                "border-radius: 8px;",
                &[(TopLeft, 1.), (TopRight, 2.), (BottomLeft, 3.)],
                &[
                    "border-top-left-radius: 1px;",
                    "border-top-right-radius: 2px;",
                    "border-bottom-left-radius: 3px;",
                    "border-bottom-right-radius: 8px;",
                ],
                &["border-radius"],
            ),
        ];
        for (radii, overrides, present, absent) in cases {
            let source = ROTATED_SOURCE.replace("height: 60px;", &format!("height: 60px; {radii}"));
            inspector_test_target(&editor, &source);
            let messages = inspector_test_messages();
            let node = element_node_of("inner");
            PREVIEW_STATE.with_borrow(|state| {
                for &(corner, radius) in overrides {
                    state.debug_hook_overrides.set_override(
                        &node.property(corner_radius_property(corner)),
                        Some(slint_interpreter::Value::Number(radius.into())),
                    );
                }
            });
            persist_selected_element_border_radius();
            let edit = inspector_test_workspace_edit(&messages.as_ref().borrow());
            let contents = &apply_inspector_test_edit(&edit)[0].contents;
            let diagnostics = editor.global::<ui::Diagnostics>();
            assert!(!diagnostics.get_preview_editable());
            assert!(diagnostics.get_preview_usable());
            PREVIEW_STATE.with_borrow_mut(|state| {
                state.received_document(&state.current_component().unwrap().url);
            });
            assert!(diagnostics.get_preview_editable());
            let inner =
                &contents[contents.find("inner :=").unwrap()..contents.find("corner :=").unwrap()];
            for expected in present {
                assert!(inner.contains(expected), "{radii}: missing {expected} in {inner}");
            }
            for unexpected in absent {
                assert!(!inner.contains(unexpected), "{radii}: kept {unexpected} in {inner}");
            }
        }
        reset_preview_state(Default::default());
    }

    #[test]
    fn canceled_unchanged_and_rejected_fills_do_not_become_recent() {
        let editor = availability_test_editor();
        let source = ROTATED_SOURCE.replace("height: 60px;", "height: 60px; background: #112233;");
        for action in ["cancel", "unchanged", "pending"] {
            inspector_test_target(&editor, &source);
            let messages = inspector_test_messages();
            let color = if action == "unchanged" {
                slint::Color::from_rgb_u8(17, 34, 51)
            } else {
                slint::Color::from_rgb_u8(255, 0, 0)
            };
            assert!(inspector::preview_property(
                "background".into(),
                ui::PropertyEditValue {
                    kind: ui::PropertyEditKind::Fill,
                    fill: ui::FillData { color, ..Default::default() },
                    ..Default::default()
                }
            ));
            match action {
                "cancel" => inspector::cancel(),
                "unchanged" => assert!(inspector::commit_properties()),
                _ => {
                    PREVIEW_STATE.with_borrow_mut(|state| {
                        state.pending_documents.insert(
                            i_slint_editor_preview::test::main_test_file_name().to_url().unwrap(),
                        );
                    });
                    assert!(!inspector::commit_properties());
                    PREVIEW_STATE.with_borrow_mut(|state| state.pending_documents.clear());
                }
            }
            assert_eq!(editor.global::<ui::Properties>().get_recent_fills().row_count(), 0);
            assert!(messages.as_ref().borrow().is_empty());
            PREVIEW_STATE.with_borrow(|state| assert!(state.inspector_edit.is_none()));
        }
        reset_preview_state(Default::default());
    }

    #[test]
    fn inspector_typed_edits_restore_overrides_on_cancel_noop_and_stale_target() {
        let editor = availability_test_editor();
        for action in ["cancel", "noop", "selection", "generation", "pending"] {
            inspector_test_target(&editor, ROTATED_SOURCE);
            let messages = inspector_test_messages();
            let instance = component_instance().unwrap();
            let before = geometry_of(&instance, "inner").transform_rotation;
            assert!(
                override_selected_element_rotation_impl(&element_node_of("inner"), 0, 42.)
                    .is_some()
            );
            let previous = geometry_of(&instance, "inner").transform_rotation;
            let value = if action == "noop" { before } else { 60. };
            assert!(inspector::preview_property(
                "transform-rotation".into(),
                inspector_number(value, "deg"),
            ));
            match action {
                "cancel" => inspector::cancel(),
                "noop" => assert!(inspector::commit_properties()),
                "selection" => {
                    element_selection::unselect_element(SelectionNotification::Never);
                    assert!(!inspector::commit_properties());
                }
                "pending" => {
                    PREVIEW_STATE.with_borrow_mut(|state| {
                        state.pending_documents.insert(
                            i_slint_editor_preview::test::main_test_file_name().to_url().unwrap(),
                        );
                    });
                    assert!(!inspector::commit_properties());
                    PREVIEW_STATE.with_borrow_mut(|state| state.pending_documents.clear());
                }
                _ => {
                    let properties_api = editor.global::<ui::Properties>();
                    properties_api
                        .set_inspector_generation(properties_api.get_inspector_generation() + 1);
                    assert!(!inspector::commit_properties());
                }
            }
            assert_eq!(geometry_of(&instance, "inner").transform_rotation, previous);
            PREVIEW_STATE.with_borrow(|state| assert!(state.inspector_edit.is_none()));
            assert!(!file_edit_pending());
            assert!(messages.as_ref().borrow().is_empty());
        }
        reset_preview_state(Default::default());
    }

    #[test]
    fn unchanged_border_radius_persist_sends_no_edit() {
        let editor = availability_test_editor();
        inspector_test_target(
            &editor,
            &ROTATED_SOURCE
                .replace("height: 60px;", "height: 60px; border-top-right-radius: 12px;"),
        );
        let messages = inspector_test_messages();
        override_selected_element_border_radius(ui::CanvasCorner::TopRight, 12., true);
        persist_selected_element_border_radius();
        assert!(!file_edit_pending());
        assert!(messages.as_ref().borrow().is_empty());
        reset_preview_state(Default::default());
    }

    #[test]
    fn unchanged_geometry_persist_sends_no_edit() {
        let editor = availability_test_editor();
        inspector_test_target(&editor, ROTATED_SOURCE);
        let messages = inspector_test_messages();
        override_selected_element_geometry_impl(
            &element_node_of("inner"),
            0,
            LogicalRect::new(LogicalPoint::new(20.1, 30.), CoreLogicalSize::new(40., 60.)),
            ui::CoordinateSpace::Parent,
        );
        assert!(!persist_selected_element_geometry());
        assert!(!file_edit_pending());
        assert!(messages.as_ref().borrow().is_empty());
        reset_preview_state(Default::default());
    }

    #[test]
    fn inspector_typed_edits_reject_invalid_values_without_changing_the_draft() {
        let editor = availability_test_editor();
        let source = ROTATED_SOURCE
            .replace("height: 60px;", "height: 60px; in-out property <length> font-size: 12px;");
        inspector_test_target(&editor, &source);
        assert!(inspector::preview_property("font-size".into(), inspector_number(20., "px")));
        let instance = component_instance().unwrap();
        assert!(inspector::preview_property(
            "transform-rotation".into(),
            inspector_number(60., "deg"),
        ));
        for (name, value) in [
            ("transform-rotation", inspector_number(f32::NAN, "deg")),
            ("transform-rotation", inspector_number(1., "px")),
            ("border-width", inspector_number(-1., "px")),
            ("font-size", inspector_number(0., "px")),
            ("font-size", inspector_number(-1., "px")),
            ("font-size", inspector_number(f32::NAN, "px")),
            ("drop-shadow-blur", inspector_number(-1., "px")),
            ("inner-shadow-blur", inspector_number(-1., "px")),
            ("missing-property", inspector_number(1., "px")),
            (
                "transform-rotation",
                ui::PropertyEditValue {
                    kind: ui::PropertyEditKind::Boolean,
                    boolean: true,
                    ..Default::default()
                },
            ),
        ] {
            assert!(!inspector::preview_property(name.into(), value));
            assert_eq!(geometry_of(&instance, "inner").transform_rotation, 60.);
        }
        inspector::cancel();
        assert_eq!(geometry_of(&instance, "inner").transform_rotation, 45.);
        reset_preview_state(Default::default());
    }

    #[test]
    fn stale_preview_restores_compiled_values_after_temporary_overrides() {
        let editor = availability_test_editor();
        apply_availability_test_source(&editor, ROTATED_SOURCE, true);
        let instance = component_instance().unwrap();
        let node = element_node_of("inner");
        let before = geometry_of(&instance, "inner");
        override_selected_element_geometry_impl(
            &node,
            0,
            LogicalRect::new(
                LogicalPoint::new(before.rect.origin.x + 10., before.rect.origin.y),
                before.rect.size,
            ),
            ui::CoordinateSpace::Root,
        );
        let overridden = geometry_of(&instance, "inner");
        assert_ne!(overridden.local_rect, before.local_rect);

        let path = i_slint_editor_preview::test::main_test_file_name();
        element_selection::restore_selection(
            ElementSelection {
                location: ElementLocation { path, offset: element_offset("inner").into() },
                instance_index: 0,
                editing_text: false,
            },
            SelectionNotification::Never,
        );
        assert!(override_selected_element_rotation_impl(&node, 0, before.angle + 10.).is_some());
        assert!(inspector::preview_property(
            "transform-rotation".into(),
            inspector_number(60., "deg")
        ));
        assert_ne!(geometry_of(&instance, "inner").transform_rotation, before.transform_rotation);

        let dark = i_slint_core::items::ColorScheme::Dark;
        editor.global::<ui::Api>().set_preview_color_scheme(dark);
        let width = node.property("width");
        PREVIEW_STATE.with_borrow(|state| {
            state
                .debug_hook_overrides
                .lookup(&width)
                .unwrap()
                .as_ref()
                .set_binding(|| Some(slint_interpreter::Value::Number(90.).into()));
        });

        apply_availability_test_source(&editor, "export component Main { invalid }", true);
        assert_eq!(
            editor.global::<ui::Diagnostics>().get_preview_availability(),
            ui::PreviewAvailability::Stale,
        );
        assert!(component_instance().is_some());
        let restored = geometry_of(&instance, "inner");
        assert_eq!(restored.local_rect, before.local_rect);
        assert_eq!(restored.transform_rotation, before.transform_rotation);
        PREVIEW_STATE.with_borrow(|state| {
            assert!(state.inspector_edit.is_none());
            let scheme_hook = document_cache_from(state).unwrap().color_scheme_hook_id().unwrap();
            let overrides = &state.debug_hook_overrides;
            assert_eq!(
                overrides.lookup(&scheme_hook).unwrap().as_ref().get().unwrap().value,
                dark.into()
            );
            assert_eq!(overrides.active_ids(), [scheme_hook]);
        });
        inspector::cancel();
        assert_eq!(geometry_of(&instance, "inner").local_rect, before.local_rect);
        assert_eq!(geometry_of(&instance, "inner").transform_rotation, before.transform_rotation);

        apply_availability_test_source(&editor, ROTATED_SOURCE, true);
        assert_eq!(
            editor.global::<ui::Diagnostics>().get_preview_availability(),
            ui::PreviewAvailability::Current,
        );
        reset_preview_state(Default::default());
    }

    #[test]
    fn frame_position_of_rotated_element_maps_back_to_source_coordinates() {
        let instance = test::interpret_test("fluent", ROTATED_SOURCE);

        // Drags the frame of `id` by `delta` and grows it by `grow` root-space pixels, then
        // reads back what a release would write to the source.
        let drag = |id: &str, delta: (f32, f32), grow: (f32, f32)| -> LogicalRect {
            let geometry = geometry_of(&instance, id);
            let origin = LogicalPoint::new(
                geometry.rect.origin.x + delta.0,
                geometry.rect.origin.y + delta.1,
            );
            let size = CoreLogicalSize::new(
                geometry.rect.width() + grow.0,
                geometry.rect.height() + grow.1,
            );
            parent_relative_rect(&geometry, origin, size).expect("parent-relative rectangle")
        };
        let check = |id: &str, delta: (f32, f32), expected: (f32, f32)| {
            let position = drag(id, delta, (0., 0.)).origin;
            assert!(
                (position.x - expected.0).abs() < 0.5 && (position.y - expected.1).abs() < 0.5,
                "{id} moved by {delta:?}: got {position:?}, expected {expected:?}"
            );
        };
        let check_size = |id: &str, grow: (f32, f32), expected: (f32, f32)| {
            let size = drag(id, (0., 0.), grow).size;
            assert!(
                (size.width - expected.0).abs() < 0.5 && (size.height - expected.1).abs() < 0.5,
                "{id} grown by {grow:?}: got {size:?}, expected {expected:?}"
            );
        };

        // Without a drag the mapping reproduces the source rectangle.
        check("inner", (0., 0.), (20., 30.));
        check("corner", (0., 0.), (40., 60.));
        check("zoomed", (0., 0.), (40., 60.));
        check_size("zoomed", (0., 0.), (80., 40.));
        // The parent turns by 90 degrees, so a drag to the right moves the element up.
        check("inner", (10., 0.), (20., 20.));
        check("outer", (10., 0.), (110., 40.));
        // A rotation that is not around the center keeps the source position recoverable.
        check("corner", (0., 10.), (40., 70.));
        // A scaled element keeps its scale. Its size is measured in rendered pixels, so the
        // source grows by the dragged distance divided by the scale, while its position is
        // measured in the parent's units and moves by the whole dragged distance: scaling
        // happens around the element's own center and leaves that center where it is.
        check("zoomed", (10., 0.), (50., 60.));
        check_size("zoomed", (20., 0.), (90., 40.));
        check("stretched", (12., 0.), (52., 60.));
        check_size("stretched", (30., 4.), (90., 44.));

        // A rotation below a non-uniform scale shears the element into a parallelogram, so the
        // selection frame no longer describes it and there is nothing to map a drag back onto.
        let sheared = geometry_of(&instance, "sheared");
        assert!(
            parent_relative_rect(&sheared, sheared.rect.origin, sheared.rect.size).is_none(),
            "a sheared element has no rectangle to write back"
        );
    }

    #[test]
    fn dragging_a_rotated_element_writes_parent_relative_coordinates() {
        reset_preview_state(Default::default());
        let instance = test::interpret_test("fluent", ROTATED_SOURCE);
        install_preview_instance(&instance);

        let before = geometry_of(&instance, "inner");
        override_selected_element_geometry_impl(
            &element_node_of("inner"),
            0,
            LogicalRect::new(
                LogicalPoint::new(before.rect.origin.x + 10., before.rect.origin.y),
                before.local_rect.size,
            ),
            ui::CoordinateSpace::Root,
        );

        let after = geometry_of(&instance, "inner");
        // The parent turns by 90 degrees, so dragging to the right moves the element up.
        assert_eq!(
            (after.local_rect.origin.x, after.local_rect.origin.y),
            (20., 20.),
            "source position after the drag"
        );
        // What the pointer dragged is what the element follows on screen.
        assert!(
            (after.rect.origin.x - before.rect.origin.x - 10.).abs() < 0.5
                && (after.rect.origin.y - before.rect.origin.y).abs() < 0.5,
            "the element should follow the pointer: {:?} -> {:?}",
            before.rect.origin,
            after.rect.origin
        );

        reset_preview_state(Default::default());
    }

    #[test]
    fn resizing_leaves_an_unchanged_fractional_position_alone() {
        const SOURCE: &str = r#"
export component Main {
    width: 400px;
    height: 400px;
    Rectangle {
        x: parent.width / 3;
        y: 20px;
        width: 40px;
        height: 60px;
    }
}
"#;
        let editor = availability_test_editor();
        apply_availability_test_source(&editor, SOURCE, true);
        let path = i_slint_editor_preview::test::main_test_file_name();
        let offset = SOURCE.rfind("Rectangle").unwrap() as u32;
        let node = document_cache()
            .unwrap()
            .element_at_offset(&path.to_url().unwrap(), offset.into())
            .unwrap();
        let before = node.geometries(&component_instance().unwrap())[0].rect;

        let (edit, _) = resize_selected_element_impl(
            &node,
            0,
            LogicalRect::new(before.origin, CoreLogicalSize::new(before.width(), 80.)),
        )
        .unwrap();
        let edited = apply_inspector_test_edit(&edit);
        assert!(edited[0].contents.contains("x: parent.width / 3;"), "{}", edited[0].contents);
        assert!(edited[0].contents.contains("height: 80px;"), "{}", edited[0].contents);

        reset_preview_state(Default::default());
    }

    fn temp_file(name: &str) -> PathBuf {
        let path =
            std::env::temp_dir().join(format!("slint-preview-test-{}-{name}", std::process::id()));
        fs::write(&path, "").unwrap();
        path
    }

    fn temp_project(name: &str) -> (PathBuf, PathBuf) {
        let root = std::env::temp_dir()
            .join(format!("slint-preview-project-{}-{name}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        let root = fs::canonicalize(root).unwrap();
        let path = root.join("main.slint");
        fs::write(&path, "").unwrap();
        (root, path)
    }

    #[test]
    fn request_preview_path_requests_slint_preview() {
        let messages = Rc::new(RefCell::new(Vec::new()));
        reset_preview_state(messages.clone());
        let path = temp_file("selected.slint");
        let url = Url::from_file_path(std::fs::canonicalize(&path).unwrap()).unwrap();

        assert!(request_preview_path(&path, None));

        let messages = messages.borrow();
        assert_matches!(
            &messages[..],
            [PreviewToLspMessage::RequestPreview { component }]
                if component == &PreviewComponent { url: url.clone(), component: None },
        );

        let _ = fs::remove_file(path);
    }

    #[test]
    fn request_preview_path_ignores_non_slint_files() {
        let messages = Rc::new(RefCell::new(Vec::new()));
        reset_preview_state(messages.clone());
        let path = temp_file("image.png");

        assert!(!request_preview_path(&path, None));

        assert!(messages.borrow().is_empty());

        let _ = fs::remove_file(path);
    }

    #[test]
    fn record_current_project_updates_settings() {
        let messages = Rc::new(RefCell::new(Vec::new()));
        reset_preview_state(messages.clone());
        let (root, path) = temp_project("recent");
        let component = PreviewComponent {
            url: Url::from_file_path(std::fs::canonicalize(&path).unwrap()).unwrap(),
            component: Some("MainWindow".into()),
        };
        PREVIEW_STATE.with_borrow_mut(|state| {
            state.current_project_root =
                Some(Url::from_directory_path(std::fs::canonicalize(&root).unwrap()).unwrap());
            state.current_previewed_component = Some(component);
        });

        record_current_project();
        record_current_project();

        let messages = messages.borrow();
        assert_eq!(messages.len(), 1);
        assert_matches!(
            &messages[0],
            PreviewToLspMessage::UpdateUserSettings { name, contents }
                if name == SETTINGS_FILE
                    && VisualEditorSettings::deserialize(contents).is_some_and(|settings| {
                        settings.visible_recent_projects().first().is_some_and(|project| {
                            project.component == "MainWindow"
                                && project.root_path
                                    == dunce::simplified(&root).to_string_lossy().as_ref()
                        })
                    }),
        );

        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn record_current_project_ignores_preview_outside_root() {
        let messages = Rc::new(RefCell::new(Vec::new()));
        reset_preview_state(messages.clone());
        let (root, _) = temp_project("root");
        let (_, outside_path) = temp_project("outside");
        PREVIEW_STATE.with_borrow_mut(|state| {
            state.current_project_root =
                Some(Url::from_directory_path(std::fs::canonicalize(&root).unwrap()).unwrap());
            state.current_previewed_component = Some(PreviewComponent {
                url: Url::from_file_path(std::fs::canonicalize(&outside_path).unwrap()).unwrap(),
                component: Some("MainWindow".into()),
            });
        });

        record_current_project();

        assert!(messages.borrow().is_empty());
        let _ = fs::remove_dir_all(root);
        let _ = fs::remove_dir_all(outside_path.parent().unwrap());
    }

    #[test]
    fn settings_from_lsp_are_not_sent_back() {
        let messages = Rc::new(RefCell::new(Vec::new()));
        reset_preview_state(messages.clone());
        let settings = VisualEditorSettings::deserialize(
            r#"{"version":1,"recent_projects":[{"root":"/missing","preview":{"url":"file:///missing/main.slint","component":"MainWindow"}}]}"#,
        )
        .unwrap();

        set_user_settings(SETTINGS_FILE.into(), settings.serialize());

        PREVIEW_STATE.with_borrow(|preview_state| {
            assert_eq!(preview_state.settings, settings);
        });
        assert!(messages.borrow().is_empty());
    }
}
