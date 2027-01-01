// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

// Keep Windows from opening a console behind the editor. Debug builds keep
// theirs, so that printing something still reaches somewhere visible.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::{
    cell::RefCell,
    path::{Path, PathBuf},
    rc::Rc,
    time::Duration,
};

use i_slint_compiler::source_path::SourcePath;
use i_slint_editor_preview as editor_preview;
use i_slint_editor_preview::{LspToPreviews, Result};
use i_slint_live_preview::file_watcher::{FileChangeKind, FileWatcher, WatchEvent};
use i_slint_live_preview::protocol::{
    LspToPreviewMessage, PreviewComponent, PreviewTarget, PreviewToLspMessage,
};
use lsp_types::{MessageType, Url};
use slint::ComponentHandle;

#[cfg(feature = "debugger")]
mod debugger;
#[cfg(not(target_arch = "wasm32"))]
mod file_dialog;
#[cfg(target_os = "linux")]
mod flatpak;
#[cfg(target_os = "macos")]
mod open_documents;
mod preview;
mod preview_window;
#[cfg(target_os = "macos")]
mod sparkle;
mod startup;
#[cfg(target_os = "windows")]
mod windows;

use preview::settings::{Project, TOOL_NAME};

const PRIMARY_PREVIEW_INDEX: usize = 0;
const RUN_PREVIEW_INDEX: usize = 1;

enum EditorToSessionMessage {
    RunPreview,
    AttachSpringboardUi(slint::Weak<editor_preview::springboard_ui::Springboard<'static>>),
    SwitchProject(Project),
    CloseProject,
    #[cfg(feature = "debugger")]
    Debugger {
        id: u64,
        message: i_slint_live_preview::protocol::DebuggerToPreviewMessage,
    },
    #[cfg(feature = "debugger")]
    DebuggerNotification(i_slint_live_preview::protocol::DebuggerToPreviewNotification),
}

type DebuggerEvents =
    tokio::sync::mpsc::UnboundedReceiver<editor_preview::springboard::DebuggerEvent>;

fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();

    use clap::Parser;

    let cli = Cli::parse();

    if cli.run_preview_child {
        return preview_window::run(cli.preview_window_placement);
    }

    let headless = headless_requested();
    // Set up the Slint backend (installing the macOS unified-title-bar hook)
    init_native_platform(headless)?;

    let editor_ui = preview::ui::create_ui()?;
    editor_ui.on_quit_requested(|| {
        #[cfg(not(target_arch = "wasm32"))]
        let _ = slint::quit_event_loop();
    });

    // The updater needs to stay in scope for as long as the window is up.
    #[cfg(target_os = "macos")]
    let _updater = setup_macos_chrome(&editor_ui);
    #[cfg(target_os = "linux")]
    let _updater = flatpak::connect(&editor_ui);
    #[cfg(target_os = "windows")]
    let _updater = windows::connect(&editor_ui);

    let settings = startup::load_settings();
    let active_session =
        Rc::new(RefCell::new(None::<crossbeam_channel::Sender<EditorToSessionMessage>>));
    let close_session = active_session.clone();
    let close_project = Rc::new(move || {
        if let Some(session_sender) = close_session.borrow().as_ref() {
            session_sender.send(EditorToSessionMessage::CloseProject).ok();
        }
    });
    let editor_ui_weak = editor_ui.as_weak();
    #[cfg(feature = "debugger")]
    let open_debugger = cli.debugger;
    let start_project = Rc::new(move |project| {
        let mut session_slot = active_session.borrow_mut();
        if let Some(session_sender) = session_slot.as_ref() {
            return session_sender.send(EditorToSessionMessage::SwitchProject(project)).is_ok();
        }
        let Some(editor_ui) = editor_ui_weak.upgrade() else {
            return false;
        };
        let (session_sender, debugger_events) =
            start_editor_session(&editor_ui, project, startup::load_settings());
        #[cfg(feature = "debugger")]
        debugger::connect(&editor_ui, session_sender.clone(), debugger_events, open_debugger);
        #[cfg(not(feature = "debugger"))]
        drop(debugger_events);
        *session_slot = Some(session_sender);
        true
    });
    startup::setup(&editor_ui, &settings, start_project.clone(), close_project);
    // Installing the handler connects to AppKit, which headless runs such as UI tests don't use.
    #[cfg(target_os = "macos")]
    if !headless {
        let start_project = start_project.clone();
        open_documents::install(move |file| {
            if preview::preview_in_open_project(&file) {
                return;
            }
            match Project::from_selected_file(&file, None) {
                Ok(project) => {
                    start_project(project);
                }
                Err(err) => tracing::warn!("Failed to open {}: {err}", file.display()),
            }
        });
    }
    if let Some(file) = cli.file {
        let project = Project::from_input(file, cli.component, cli.project_root.as_deref())?;
        start_project(project);
    }

    let result = editor_ui.run();
    // Release the preview's Metal resources before Objective-C thread-local cleanup.
    drop(preview::PREVIEW_STATE.take());
    result?;
    Ok(())
}

/// Set up the editor's macOS chrome: the unified title bar and the Sparkle
/// auto-updater driving the update section of the editor UI.
#[cfg(target_os = "macos")]
fn setup_macos_chrome(editor_ui: &preview::ui::EditorUi) -> Option<Rc<crate::sparkle::Sparkle>> {
    editor_ui.on_perform_native_window_zoom(preview::macos_titlebar::setup(editor_ui));
    crate::sparkle::connect(editor_ui)
}

/// Hands messages for the preview straight to the UI thread: the editor runs
/// the preview in-process, so there is nothing to serialize.
struct EditorLspToPreview;

impl editor_preview::LspToPreview for EditorLspToPreview {
    fn send(&self, message: &LspToPreviewMessage) {
        let message = message.clone();
        if let Err(err) = slint::invoke_from_event_loop(move || {
            preview::lsp_to_preview(message);
        }) {
            tracing::error!("Failed to queue message onto the event loop: {err}");
        }
    }

    // The variant `EmbeddedLspToPreview` used to report: despite its name it is not
    // wasm-specific, and here it only keys the single entry in `LspToPreviews`.
    fn preview_target(&self) -> PreviewTarget {
        PreviewTarget::EmbeddedWasm
    }
}

struct EmbeddedPreviewToLsp {
    sender: crossbeam_channel::Sender<PreviewToLspMessage>,
}

impl editor_preview::PreviewToLsp for EmbeddedPreviewToLsp {
    fn send(&self, message: &PreviewToLspMessage) -> editor_preview::Result<()> {
        self.sender.send(message.clone())?;
        Ok(())
    }
}

#[derive(clap::Parser)]
struct Cli {
    #[arg(long, hide = true)]
    run_preview_child: bool,
    #[arg(long, hide = true, requires = "run_preview_child", value_parser = |value: &str| serde_json::from_str::<preview_window::Placement>(value))]
    preview_window_placement: Option<preview_window::Placement>,
    file: Option<String>,
    component: Option<String>,
    #[arg(
        short = 'p',
        long,
        requires = "file",
        help = "Use a directory or slint-project.json file as the project root"
    )]
    project_root: Option<PathBuf>,
    #[cfg(feature = "debugger")]
    #[arg(long, help = "Open the Slint Debugger window once a project is open")]
    debugger: bool,
}

fn headless_requested() -> bool {
    std::env::var("SLINT_BACKEND").is_ok_and(|backend| {
        i_slint_backend_selector::parse_backend_env_var(&backend.to_ascii_lowercase()).0
            == "headless"
    })
}

fn init_native_platform(headless: bool) -> std::result::Result<(), slint::PlatformError> {
    if headless {
        return i_slint_backend_selector::with_platform(|_| Ok(()));
    }

    // See bug #10274 on macOS.
    let selector = slint::BackendSelector::new();
    // On macOS, request a unified title bar: the editor content extends underneath
    // a transparent title bar (see `preview::macos_titlebar`).
    #[cfg(target_os = "macos")]
    let selector =
        selector.with_winit_window_attributes_hook(preview::macos_titlebar::apply_unified_titlebar);
    selector.select()?;
    // Wayland compositors look up the window icon through the desktop file named after the app id.
    slint::set_xdg_app_id("dev.slint.VisualEditor")
}

fn start_editor_session(
    editor_ui: &preview::ui::EditorUi,
    project: Project,
    settings: preview::settings::VisualEditorSettings,
) -> (crossbeam_channel::Sender<EditorToSessionMessage>, DebuggerEvents) {
    let (to_lsp, from_preview) = crossbeam_channel::unbounded();
    let (to_editor_session, from_editor_preview) = crossbeam_channel::unbounded();
    let preview_global = editor_ui.global::<preview::ui::Preview>();
    let run_preview_sender = to_editor_session.clone();
    preview_global.on_run(move || {
        run_preview_sender.send(EditorToSessionMessage::RunPreview).ok();
    });
    let springboard_global = editor_ui.global::<editor_preview::springboard_ui::Springboard>();
    let springboard_global = <editor_preview::springboard_ui::Springboard as slint::Global<
        '_,
        preview::ui::EditorUi,
    >>::as_weak(&springboard_global);
    to_editor_session.send(EditorToSessionMessage::AttachSpringboardUi(springboard_global)).ok();
    let to_lsp = Rc::new(EmbeddedPreviewToLsp { sender: to_lsp })
        as Rc<dyn editor_preview::PreviewToLsp + 'static>;
    preview::ui::initialize_editor(editor_ui, &to_lsp, "");
    preview::initialize(editor_ui, to_lsp, settings);
    let (to_debugger, debugger_events) = tokio::sync::mpsc::unbounded_channel();
    start_lsp_thread(
        vec![from_preview],
        from_editor_preview,
        to_debugger,
        project,
        preview_window::arguments_provider(editor_ui.as_weak()),
    );
    (to_editor_session, debugger_events)
}

fn start_lsp_thread(
    from_previews: Vec<crossbeam_channel::Receiver<PreviewToLspMessage>>,
    from_editor_preview: crossbeam_channel::Receiver<EditorToSessionMessage>,
    to_debugger: tokio::sync::mpsc::UnboundedSender<editor_preview::springboard::DebuggerEvent>,
    project: Project,
    prepare_arguments: editor_preview::springboard::LocalPreviewArguments,
) {
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_io()
            .enable_time()
            .build()
            .unwrap();
        let local_set = tokio::task::LocalSet::new();
        if let Err(err) = local_set.block_on(
            &rt,
            lsp_main(from_previews, from_editor_preview, to_debugger, project, prepare_arguments),
        ) {
            tracing::error!("{err}");
            std::process::exit(1);
        }
    });
}

fn bridge_crossbeam_to_tokio(
    from_previews: Vec<crossbeam_channel::Receiver<PreviewToLspMessage>>,
) -> Vec<tokio::sync::mpsc::UnboundedReceiver<PreviewToLspMessage>> {
    from_previews.into_iter().map(bridge_crossbeam_receiver).collect()
}

fn bridge_crossbeam_receiver<Message: Send + 'static>(
    receiver: crossbeam_channel::Receiver<Message>,
) -> tokio::sync::mpsc::UnboundedReceiver<Message> {
    let (sender, tokio_receiver) = tokio::sync::mpsc::unbounded_channel();
    std::thread::spawn(move || {
        while let Ok(message) = receiver.recv() {
            if sender.send(message).is_err() {
                break;
            }
        }
    });
    tokio_receiver
}

async fn receive_preview_message(
    from_previews: &mut [tokio::sync::mpsc::UnboundedReceiver<PreviewToLspMessage>],
) -> (usize, Option<PreviewToLspMessage>) {
    let receives = from_previews.iter_mut().map(|from_preview| Box::pin(from_preview.recv()));
    let (message, preview_index, _) = futures_util::future::select_all(receives).await;
    (preview_index, message)
}

async fn lsp_main(
    from_previews: Vec<crossbeam_channel::Receiver<PreviewToLspMessage>>,
    from_editor: crossbeam_channel::Receiver<EditorToSessionMessage>,
    to_debugger: tokio::sync::mpsc::UnboundedSender<editor_preview::springboard::DebuggerEvent>,
    project: Project,
    prepare_arguments: editor_preview::springboard::LocalPreviewArguments,
) -> Result<()> {
    let mut from_previews = bridge_crossbeam_to_tokio(from_previews);
    let mut from_editor = bridge_crossbeam_receiver(from_editor);
    let (from_run_preview_sender, from_run_preview) = tokio::sync::mpsc::unbounded_channel();
    from_previews.push(from_run_preview);
    let (file_watcher_tx, mut file_watcher_rx) = tokio::sync::mpsc::unbounded_channel();
    let mut file_watcher = FileWatcher::start(
        move |event| {
            if file_watcher_tx.send(event).is_err() {
                tracing::debug!("Ignoring file watcher event after editor shutdown");
            }
        },
        move |err| tracing::warn!("File watcher error: {err}"),
    )?;

    let local_preview = editor_preview::springboard::LocalPreviewConfig {
        executable: std::env::current_exe()?,
        arguments: preview_window::arguments(None),
        prepare_arguments: Some(prepare_arguments),
        #[cfg(target_os = "macos")]
        on_started: (!headless_requested())
            .then(|| std::sync::Arc::new(preview_window::yield_activation_to) as _),
        #[cfg(not(target_os = "macos"))]
        on_started: None,
    };
    let springboard = editor_preview::springboard::Springboard::new(
        local_preview,
        from_run_preview_sender,
        to_debugger,
    );
    let to_previews = vec![
        LspToPreviews::with_one(EditorLspToPreview),
        LspToPreviews::with_one(springboard.clone()),
    ];

    assert_eq!(to_previews.len(), from_previews.len());

    let mut watch_paths_revision = None;
    let mut project_root = project.root.clone();

    let mut session = activate_project(
        &mut file_watcher,
        &mut file_watcher_rx,
        &mut project_root,
        project,
        &to_previews,
    )
    .await;

    const RECOMPILE_DELAY: Duration = Duration::from_millis(50);
    let mut recompile_deadline = None;
    loop {
        if session.pending_recompile.is_empty() {
            recompile_deadline = None;
        } else {
            // Preview messages must not postpone a pending source update.
            recompile_deadline.get_or_insert_with(|| tokio::time::Instant::now() + RECOMPILE_DELAY);
        }
        tokio::select! {
            watcher_event = file_watcher_rx.recv() => {
                match watcher_event {
                    Some(event) => {
                        if !source_change_is_cached(&session.document_cache, &event) {
                            trigger_editor_file_watcher(&mut session, event).await;
                        }
                    }
                    None => break Err("File watcher channel closed".into()),
                }
            }
            preview_message = receive_preview_message(&mut from_previews) => {
                let (preview_index, message) = preview_message;
                match message {
                    Some(message) => {
                        handle_preview_message(
                            message,
                            preview_index,
                            &mut session,
                        ).await;
                    }
                    None => {
                        tracing::debug!("Preview->LSP channel closed, exiting");
                        break Ok(());
                    }
                }
            }
            editor_message = from_editor.recv() => {
                match editor_message {
                    Some(EditorToSessionMessage::RunPreview) => {
                        if run_preview(&mut session) {
                            springboard.start();
                        }
                    }
                    Some(EditorToSessionMessage::AttachSpringboardUi(global)) => {
                        springboard.attach_ui(global);
                    }
                    Some(EditorToSessionMessage::SwitchProject(project)) => {
                        watch_paths_revision = None;
                        recompile_deadline = None;
                        switch_project(
                            &mut session,
                            &mut file_watcher,
                            &mut file_watcher_rx,
                            &mut project_root,
                            project,
                            &to_previews,
                        ).await;
                    }
                    Some(EditorToSessionMessage::CloseProject) => {
                        stop_run_preview(&mut session).await;
                    }
                    #[cfg(feature = "debugger")]
                    Some(EditorToSessionMessage::Debugger { id, message }) => {
                        springboard.send_debugger_message(id, message);
                    }
                    #[cfg(feature = "debugger")]
                    Some(EditorToSessionMessage::DebuggerNotification(notification)) => {
                        springboard.send_debugger_notification(notification);
                    }
                    None => break Ok(()),
                }
            }
            _ = async {
                match recompile_deadline {
                    Some(deadline) => tokio::time::sleep_until(deadline).await,
                    None => std::future::pending().await,
                }
            } => {
                recompile_deadline = None;
                tracing::debug!("LSP recompiling");
                let pending_recompile = std::mem::take(&mut session.pending_recompile);

                for url in pending_recompile {
                    if let Err(err) = session.reload_document(url).await {
                        tracing::error!("Failed document reload: {err}");
                    }
                }
            }
        }

        if let Err(error) = sync_file_watcher_if_needed(
            &mut file_watcher,
            &session,
            &project_root,
            &mut watch_paths_revision,
        ) {
            tracing::warn!("Failed to watch project: {error}");
        }
    }
}

fn new_editor_session() -> editor_preview::EditorSession {
    use editor_preview::document_cache::CompilerConfiguration;
    let compiler_config =
        CompilerConfiguration { format: editor_preview::ByteFormat::Utf8, ..Default::default() };

    let mut session = editor_preview::EditorSession::new(compiler_config);
    session.fallback_to_last_exported = true;
    session
}

fn source_change_is_cached(cache: &editor_preview::DocumentCache, event: &WatchEvent) -> bool {
    if event.kind != FileChangeKind::Changed
        || event.path.extension().is_none_or(|extension| extension != "slint")
    {
        return false;
    }
    let path = SourcePath::new(&event.path);
    let Some(cached_source) = cache
        .get_document_by_path(&path)
        .and_then(|document| document.node.as_ref()?.source_file.source())
    else {
        return false;
    };
    path.read_to_string().is_ok_and(|contents| contents == cached_source)
}

async fn trigger_editor_file_watcher(
    session: &mut editor_preview::EditorSession,
    WatchEvent { path, kind }: WatchEvent,
) {
    let Ok(url) = Url::from_file_path(&path) else {
        tracing::debug!("Ignoring file watcher event for non-file path: {}", path.display());
        return;
    };

    if let Err(error) = session.trigger_file_watcher(url, kind).await {
        tracing::warn!("Failed to process file watcher event for {}: {error}", path.display());
    }
}

fn sync_file_watcher_if_needed(
    watcher: &mut FileWatcher,
    session: &editor_preview::EditorSession,
    project_root: &Path,
    watch_paths_revision: &mut Option<u64>,
) -> Result<()> {
    let current_revision = session.document_cache.revision();
    if watch_paths_revision.is_some_and(|rev| rev == current_revision) {
        return Ok(());
    }

    // Watching the project root as a target also watches its parent directory.
    // This is mostly unnecessary, as we don't expect the project root to change.
    // And on macOS the notify version 8.0.0 has a bug in the kqueue backend that
    // turns non-recursive watches recursive!
    //
    // So watching the project roots (and therefore its parent) could easily cause
    // us to watch all of /home or /tmp, which quickly exhausts the notify limit.
    //
    // Until notify 9.0 is released, let's not watch the project root.
    watcher.update_watched_paths(
        session
            .document_cache
            .all_paths_to_watch()
            .into_iter()
            .chain(
                session
                    .project_main_urls()
                    .filter_map(|url| SourcePath::from_url(&url).into_native_path()),
            )
            .chain(session.previews().iter().filter_map(|preview| {
                preview
                    .component()
                    .and_then(|component| SourcePath::from_url(&component.url).into_native_path())
            }))
            .chain(
                session
                    .active_project_file_paths()
                    .filter_map(SourcePath::as_native_path)
                    .map(Path::to_path_buf),
            )
            // Missing and deleted project files aren't active, but their creation must be observed.
            .chain(std::iter::once(project_root.join(i_slint_compiler::project_file::FILE_NAME))),
    )?;
    *watch_paths_revision = Some(current_revision);
    Ok(())
}

async fn handle_preview_message(
    message: PreviewToLspMessage,
    preview_index: usize,
    session: &mut editor_preview::EditorSession,
) {
    use PreviewToLspMessage::*;
    if session.preview(preview_index).is_none() {
        return;
    }

    match &message {
        RequestState { files, settings } => {
            tracing::debug!("Preview requested state");
            if files.is_empty() {
                session.send_state_to_preview(preview_index);
            } else {
                session.send_files_to_preview(preview_index, files);
            }
            for name in settings {
                if let Some(contents) =
                    i_slint_editor_preview::settings_store::load(TOOL_NAME, name)
                {
                    session.send_to_preview(
                        preview_index,
                        &LspToPreviewMessage::SetUserSettings { name: name.clone(), contents },
                    );
                }
            }
        }
        RequestPreview { component } => {
            let Some((component, _path)) = canonical_preview_component(component) else {
                tracing::warn!("Ignoring preview request with an invalid path: {}", component.url);
                return;
            };
            if session.select_component_in_current_file(preview_index, &component) {
                return;
            }
            let root =
                session.preview(preview_index).and_then(|preview| preview.project_root().cloned());
            open_preview(session, preview_index, component, root).await;
        }
        UpdateUserSettings { name, contents } => {
            if let Err(error) =
                i_slint_editor_preview::settings_store::save(TOOL_NAME, name, contents)
            {
                tracing::warn!("Failed to save preview user settings: {error}");
            }
        }
        SendShowMessage { message } => {
            match message.typ {
                MessageType::ERROR => tracing::error!("Preview: {}", message.message),
                MessageType::WARNING => tracing::warn!("Preview: {}", message.message),
                MessageType::LOG => tracing::debug!("Preview: {}", message.message),
                _ => tracing::info!("Preview: {}", message.message),
            };
        }
        DebugMessage { location, message } => {
            eprintln!("{}", editor_preview::preview_log_message_to_string(location, message));
        }
        HighlightInRunPreview { url, offset } if preview_index == PRIMARY_PREVIEW_INDEX => {
            session.send_to_preview(
                RUN_PREVIEW_INDEX,
                &LspToPreviewMessage::HighlightFromEditor { url: url.clone(), offset: *offset },
            );
        }

        RestoreFiles { files } if preview_index == PRIMARY_PREVIEW_INDEX => {
            if let Err(error) = restore_files(files) {
                tracing::error!(%error, "Could not restore files");
            } else {
                for url in files.keys() {
                    let Ok(contents) = SourcePath::from_url(url).read() else { continue };
                    session.send_to_preview(
                        preview_index,
                        &LspToPreviewMessage::SetContents {
                            url: i_slint_live_preview::protocol::VersionedUrl::new(
                                url.clone(),
                                None,
                            ),
                            contents: contents.into_owned(),
                        },
                    );
                }
            }
        }
        SendWorkspaceEdit { label, edit, fingerprints }
            if preview_index == PRIMARY_PREVIEW_INDEX =>
        {
            #[cfg(feature = "system-testing")]
            if preview::test_sync::drop_requested_workspace_edit() {
                return;
            }
            handle_workspace_edit(session, preview_index, label.as_deref(), edit, fingerprints)
                .await;
        }
        SendWorkspaceEdit { .. } | RestoreFiles { .. } => {
            tracing::warn!("Ignoring a file write outside the Visual Editor");
        }
        Diagnostics { .. }
        | ShowDocument { .. }
        | ClearHighlight
        | HighlightInRunPreview { .. }
        | PreviewTypeChanged { .. }
        | TelemetryEvent(..)
        | ConnectRemote { .. }
        | ConnectSerial { .. }
        | DisconnectRemote
        | SubmitPairingCode { .. }
        | CancelPairing
        | AcceptUnpairedConnection
        | Pong
        | PairingReady
        | PairingRequired { .. }
        | PairingTokenChallenge { .. }
        | PairingConfirm { .. }
        | PairingAccepted
        | PairingRejected { .. }
        | Exited
        | Debugger { .. }
        | DebuggerNotification(_) => {
            tracing::debug!("Ignoring message from preview: {message:?}");
        }
    }
}

async fn activate_project(
    watcher: &mut FileWatcher,
    watcher_events: &mut tokio::sync::mpsc::UnboundedReceiver<WatchEvent>,
    project_root: &mut PathBuf,
    project: Project,
    to_previews: &[Rc<LspToPreviews>],
) -> editor_preview::EditorSession {
    let mut session = new_editor_session();

    *project_root = project.root;
    let root = SourcePath::new(&*project_root);
    session.set_workspace_roots(vec![root.clone()]);
    let component = project.preview;
    if let Err(error) = watcher.update_watched_paths(
        component.as_ref().and_then(|c| SourcePath::from_url(&c.url).into_native_path()),
    ) {
        tracing::warn!("Failed to watch project: {error}");
    }
    while watcher_events.try_recv().is_ok() {}
    if let Some(component) = &component
        && let Err(error) = session.reload_document(component.url.clone()).await
    {
        tracing::warn!("Failed to load {}: {error}", component.url);
    }

    // Attach the previews only after the project has been loaded into the EditorSession.
    // Otherwise, the editor sessions initialization will already send the files to the preview as
    // the EditorSession loads them.
    // However, the initial sync should happen via send_state_to_preview to ensure all data is
    // synched, which would send the file contents a second time.
    // So prevent the initial load. This means that send_state_to_preview should be called after
    // this function returns.
    // This happens either via the initial RequestState from the preview itself.
    // Or manually in switch_project.
    session.attach_preview(to_previews[PRIMARY_PREVIEW_INDEX].clone(), component, Some(root));
    session.attach_preview(to_previews[RUN_PREVIEW_INDEX].clone(), None, None);
    if let Err(error) = sync_file_watcher_if_needed(watcher, &session, project_root, &mut None) {
        tracing::warn!("Failed to watch project: {error}");
    }

    session
}

fn run_preview(session: &mut editor_preview::EditorSession) -> bool {
    let Some(component) = session.primary_preview().component().cloned() else {
        tracing::warn!("Cannot run a preview before a component is open");
        return false;
    };
    let root = session.primary_preview().project_root().cloned();
    session.show_preview(RUN_PREVIEW_INDEX, component, root);
    true
}

async fn switch_project(
    session: &mut editor_preview::EditorSession,
    file_watcher: &mut FileWatcher,
    watcher_events: &mut tokio::sync::mpsc::UnboundedReceiver<WatchEvent>,
    project_root: &mut PathBuf,
    project: Project,
    to_previews: &[Rc<LspToPreviews>],
) {
    stop_run_preview(session).await;
    *session =
        activate_project(file_watcher, watcher_events, project_root, project, to_previews).await;
    session.send_state_to_preview(PRIMARY_PREVIEW_INDEX);
}

async fn stop_run_preview(session: &mut editor_preview::EditorSession) {
    session.previews()[RUN_PREVIEW_INDEX].to_preview().shutdown().await;
    session.send_to_preview(
        RUN_PREVIEW_INDEX,
        &LspToPreviewMessage::HighlightFromEditor { url: None, offset: 0 },
    );
}

async fn open_preview(
    session: &mut editor_preview::EditorSession,
    preview_index: usize,
    component: PreviewComponent,
    root: Option<SourcePath>,
) {
    if let Err(error) = session.reload_document(component.url.clone()).await {
        tracing::warn!("Failed to load {}: {error}", component.url);
    }
    session.show_preview(preview_index, component, root);
}

fn canonical_preview_component(
    component: &PreviewComponent,
) -> Option<(PreviewComponent, PathBuf)> {
    let path = SourcePath::from_url(&component.url).into_native_path()?;
    let path = std::fs::canonicalize(path).ok()?;
    let url = Url::from_file_path(&path).ok()?;
    Some((PreviewComponent { url, component: component.component.clone() }, path))
}

fn fingerprint(contents: &[u8]) -> u64 {
    use std::hash::Hasher;
    let mut hasher = std::hash::DefaultHasher::new();
    hasher.write(contents);
    hasher.finish()
}

fn restore_files(
    files: &std::collections::BTreeMap<Url, i_slint_live_preview::protocol::RestoreFile>,
) -> std::io::Result<()> {
    for (url, file) in files {
        let path = url.to_file_path().map_err(|_| std::io::Error::other("Expected a file path"))?;
        if let Some(expected) = file.expected
            && fingerprint(&std::fs::read(path)?) != expected
        {
            return Err(std::io::Error::other(format!("{url} changed before Restore")));
        }
    }
    for (url, file) in files {
        let path = url.to_file_path().unwrap();
        if file.expected.is_none() {
            std::fs::create_dir_all(
                path.parent().ok_or_else(|| std::io::Error::other("Missing parent directory"))?,
            )?;
        }
        std::fs::write(path, &file.contents)?;
    }
    Ok(())
}

async fn handle_workspace_edit(
    session: &mut editor_preview::EditorSession,
    preview_index: usize,
    label: Option<&str>,
    edit: &lsp_types::WorkspaceEdit,
    fingerprints: &std::collections::BTreeMap<Url, u64>,
) {
    if let Some(lsp_types::DocumentChanges::Operations(operations)) = &edit.document_changes {
        if let Err(error) = apply_file_operations(session, preview_index, operations).await {
            tracing::error!("Failed to apply workspace edit: {error}");
        }
    } else {
        apply_text_edits(session, label, edit, fingerprints).await;
    }
}

async fn apply_file_operations(
    session: &mut editor_preview::EditorSession,
    preview_index: usize,
    operations: &[lsp_types::DocumentChangeOperation],
) -> std::result::Result<(), String> {
    use lsp_types::{
        DocumentChangeOperation::{Edit, Op},
        ResourceOp,
    };

    let root = session
        .primary_preview()
        .project_root()
        .and_then(SourcePath::as_native_path)
        .ok_or_else(|| tr::tr!("No project available"))?
        .canonicalize()
        .map_err(|error| error.to_string())?;
    let project_path = |uri: &Url| {
        let path = uri.to_file_path().map_err(|_| tr::tr!("Expected a local file"))?;
        if !path
            .parent()
            .and_then(|parent| parent.canonicalize().ok())
            .is_some_and(|parent| parent.starts_with(&root))
        {
            return Err(tr::tr!("File is outside the project"));
        }
        Ok(path)
    };
    // Write the initial contents in one step so the watcher never sees a separate empty edit.
    let mut remaining = operations;
    while let Some((operation, rest)) = remaining.split_first() {
        remaining = rest;
        if let Op(ResourceOp::Create(create)) = operation {
            let Some((Edit(document), rest)) = remaining.split_first() else {
                return Err("Missing initial file contents".into());
            };
            let [lsp_types::OneOf::Left(insert)] = document.edits.as_slice() else {
                return Err("Expected one initial insertion".into());
            };
            let options = create.options.as_ref();
            if create.uri != document.text_document.uri
                || insert.range != lsp_types::Range::default()
                || options.and_then(|o| o.overwrite) == Some(true)
            {
                return Err("Unsupported file creation edit".into());
            }
            let path = project_path(&create.uri)?;
            if let Err(error) = write_new_file(&path, &insert.new_text)
                && !(error.kind() == std::io::ErrorKind::AlreadyExists
                    && options.and_then(|o| o.ignore_if_exists) == Some(true)
                    && path.is_file()
                    && path.canonicalize().is_ok_and(|target| target.starts_with(&root)))
            {
                return Err(error.to_string());
            }
            remaining = rest;
            continue;
        }
        let (source, target) = match operation {
            Op(ResourceOp::Rename(rename)) => (&rename.old_uri, Some(&rename.new_uri)),
            Op(ResourceOp::Delete(delete)) => (&delete.uri, None),
            _ => return Err(format!("Unsupported workspace edit operation: {operation:?}")),
        };
        apply_file_operation(
            &project_path(source)?,
            target.map(project_path).transpose()?.as_deref(),
        )?;
        if Some(source) == target {
            continue;
        }
        if let Some(current) = session.primary_preview().component()
            && &current.url == source
            && let Some(url) =
                target.cloned().or_else(|| session.project_main_urls().find(|url| url != source))
        {
            let component =
                PreviewComponent { url, component: target.and(current.component.clone()) };
            open_preview(session, PRIMARY_PREVIEW_INDEX, component, Some(SourcePath::new(&root)))
                .await;
        }
        session.send_to_preview(
            preview_index,
            &LspToPreviewMessage::ForgetFile { url: source.clone() },
        );
    }
    Ok(())
}

fn write_new_file(path: &Path, contents: &str) -> std::io::Result<()> {
    use std::io::Write;
    let mut file = std::fs::File::create_new(path)?;
    if let Err(error) = file.write_all(contents.as_bytes()) {
        drop(file);
        let _ = std::fs::remove_file(path);
        return Err(error);
    }
    Ok(())
}

fn apply_file_operation(path: &Path, target: Option<&Path>) -> std::result::Result<(), String> {
    if !std::fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_file()) {
        return Err(tr::tr!("Expected a regular file"));
    }
    let Some(target) = target else {
        return std::fs::remove_file(path)
            .map_err(|error| tr::tr!("Could not delete file: {}", error));
    };
    if path == target {
        return Ok(());
    }
    match std::fs::symlink_metadata(target) {
        Ok(_) => return Err(tr::tr!("A file with that name already exists")),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.to_string()),
    }
    std::fs::rename(path, target).map_err(|error| tr::tr!("Could not rename file: {}", error))
}

async fn apply_text_edits(
    session: &mut editor_preview::EditorSession,
    label: Option<&str>,
    edit: &lsp_types::WorkspaceEdit,
    fingerprints: &std::collections::BTreeMap<Url, u64>,
) -> bool {
    let mut sources = std::collections::HashMap::new();
    let documents = editor_preview::editing::text_edit::EditIterator::new(edit)
        .map(|(document, _)| document.uri)
        .collect::<std::collections::HashSet<_>>();
    for url in documents {
        let path = SourcePath::from_url(&url);
        let Ok(contents) = path.read_to_string() else { return false };
        if fingerprints.get(&url) != Some(&fingerprint(contents.as_bytes())) {
            tracing::warn!(%url, "Workspace edit source changed");
            return false;
        }
        sources.insert(
            url,
            std::sync::Arc::new(i_slint_compiler::diagnostics::SourceFileInner::new(
                path, contents,
            )),
        );
    }
    match editor_preview::editing::text_edit::apply_workspace_edit_with_source(
        edit,
        session.document_cache.format,
        |url| sources.get(url).cloned(),
    ) {
        Ok(edited_texts) => {
            let mut applied = true;
            let mut written_sources = Vec::new();
            for editor_preview::editing::text_edit::EditedText { url, contents } in edited_texts {
                match SourcePath::from_url(&url).into_native_path() {
                    Some(path) => {
                        if let Err(err) = std::fs::write(&path, &contents) {
                            applied = false;
                            tracing::error!(
                                "Failed to apply workspace edit '{}' to {}: {err}",
                                label.unwrap_or("(unnamed)"),
                                path.display()
                            );
                        } else if path.extension().is_some_and(|extension| extension == "slint") {
                            written_sources.push((url, contents));
                        }
                    }
                    None => {
                        applied = false;
                        tracing::warn!("Cannot apply workspace edit to non-file URL: {url}");
                    }
                }
            }
            // Loading one edited file can read another through an import.
            for (url, contents) in written_sources {
                if let Err(error) = session.load_document(contents, url.clone(), None).await {
                    tracing::warn!(%url, %error, "Failed to load a written workspace edit document");
                }
            }
            applied
        }
        Err(err) => {
            tracing::error!(
                "Failed to compute workspace edit '{}': {err}",
                label.unwrap_or("(unnamed)")
            );
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use i_slint_compiler::poll_ready;
    use std::assert_matches;
    use std::collections::{HashMap, HashSet};

    use std::fs;

    #[test]
    fn file_operations_use_the_result_of_the_previous_move() {
        let project = tempfile::tempdir().unwrap();
        let folder = project.path().join("components");
        fs::create_dir(&folder).unwrap();
        let source = project.path().join("panel.slint");
        let target = folder.join("panel.slint");
        fs::write(&source, "").unwrap();
        let target_uri = Url::from_file_path(&target).unwrap();
        let operations: Vec<lsp_types::DocumentChangeOperation> = serde_json::from_value(serde_json::json!([
            { "kind": "rename", "oldUri": Url::from_file_path(&source).unwrap(), "newUri": target_uri },
            { "kind": "delete", "uri": target_uri }
        ])).unwrap();

        let mut session = new_editor_session();
        session.attach_preview(
            recording_previews().0[0].clone(),
            None,
            Some(SourcePath::new(project.path())),
        );
        poll_ready(apply_file_operations(&mut session, PRIMARY_PREVIEW_INDEX, &operations))
            .unwrap();
        assert!(!source.exists());
        assert!(!target.exists());
    }

    #[test]
    fn rename_file_does_not_replace_existing_file() {
        let tree = tempfile::tempdir().unwrap();
        let source = tree.path().join("source.slint");
        let target = tree.path().join("target.slint");
        fs::write(&target, "keep").unwrap();
        fs::write(&source, "").unwrap();

        assert_eq!(
            apply_file_operation(&source, Some(&target)).unwrap_err(),
            "A file with that name already exists"
        );
        assert!(source.exists());
        assert_eq!(fs::read_to_string(target).unwrap(), "keep");
    }

    #[cfg(unix)]
    #[test]
    fn rename_file_does_not_replace_dangling_symlink() {
        use std::os::unix::fs::symlink;

        let tree = tempfile::tempdir().unwrap();
        let source = tree.path().join("source.slint");
        let target = tree.path().join("target.slint");
        symlink("missing.slint", &target).unwrap();
        fs::write(&source, "").unwrap();

        assert_eq!(
            apply_file_operation(&source, Some(&target)).unwrap_err(),
            "A file with that name already exists"
        );
        assert!(source.exists());
        assert!(fs::symlink_metadata(target).unwrap().file_type().is_symlink());
    }

    fn count_file_contents(messages: &[LspToPreviewMessage]) -> HashMap<Url, usize> {
        let mut counts = HashMap::new();
        for message in messages {
            if let LspToPreviewMessage::SetContents { url, .. } = message {
                *counts.entry(url.url().clone()).or_insert(0) += 1;
            }
        }
        counts
    }

    #[test]
    fn initial_request_sends_each_prepared_file_once() {
        let directory = tempfile::tempdir().unwrap();
        let project_directory = directory.path().canonicalize().unwrap();
        let main_path = project_directory.join("main.slint");
        let import_path = project_directory.join("child.slint");
        let manifest_path = project_directory.join("slint-project.json");
        std::fs::write(
            &main_path,
            "import { Child } from \"child.slint\"; export component Main { Child {} }",
        )
        .unwrap();
        std::fs::write(&import_path, "export component Child inherits Rectangle {}").unwrap();
        std::fs::write(&manifest_path, r#"{"main":"main.slint", "edition": "1.20"}"#).unwrap();
        let project = Project::from_input(&project_directory, None, None).unwrap();
        let (to_previews, messages) = recording_previews();
        let mut watcher = FileWatcher::start(|_| {}, |_| {}).unwrap();
        let mut root = PathBuf::new();
        let mut session = poll_ready(activate_project(
            &mut watcher,
            &mut tokio::sync::mpsc::unbounded_channel().1,
            &mut root,
            project,
            &to_previews,
        ));
        let request = PreviewToLspMessage::RequestState { files: Vec::new(), settings: Vec::new() };
        poll_ready(handle_preview_message(request, PRIMARY_PREVIEW_INDEX, &mut session));
        for url in std::mem::take(&mut session.pending_recompile) {
            poll_ready(session.reload_document(url)).unwrap();
        }

        let contents_counts = count_file_contents(&messages[PRIMARY_PREVIEW_INDEX].borrow());
        let expected_urls = [&main_path, &import_path, &manifest_path]
            .map(|path| Url::from_file_path(path).unwrap())
            .into_iter()
            .collect::<HashSet<_>>();
        assert_eq!(contents_counts.keys().cloned().collect::<HashSet<_>>(), expected_urls);
        assert!(contents_counts.values().all(|count| *count == 1), "{contents_counts:?}");

        let late_import_path = project_directory.join("late.slint");
        std::fs::write(&late_import_path, "export component Late inherits Rectangle {}").unwrap();
        std::fs::write(
            &main_path,
            "import { Child } from \"child.slint\"; import { Late } from \"late.slint\"; export component Main { Child {} Late {} }",
        )
        .unwrap();
        messages[PRIMARY_PREVIEW_INDEX].borrow_mut().clear();
        let main_url = Url::from_file_path(&main_path).unwrap();
        poll_ready(session.trigger_file_watcher(
            main_url.clone(),
            i_slint_live_preview::file_watcher::FileChangeKind::Changed,
        ))
        .unwrap();
        for url in std::mem::take(&mut session.pending_recompile) {
            poll_ready(session.reload_document(url)).unwrap();
        }
        let late_import_url = Url::from_file_path(&late_import_path).unwrap();
        assert!(messages[PRIMARY_PREVIEW_INDEX].borrow().iter().any(|message| {
            matches!(message, LspToPreviewMessage::SetContents { url, .. }
                if url.url() == &late_import_url)
        }));

        messages[PRIMARY_PREVIEW_INDEX].borrow_mut().clear();
        poll_ready(handle_preview_message(
            PreviewToLspMessage::RequestState { files: Vec::new(), settings: Vec::new() },
            PRIMARY_PREVIEW_INDEX,
            &mut session,
        ));
        assert!(messages[PRIMARY_PREVIEW_INDEX].borrow().iter().any(|message| {
            matches!(message, LspToPreviewMessage::SetContents { url, .. }
                if url.url() == &late_import_url)
        }));
    }

    #[test]
    fn initial_project_loads_through_the_session_after_opening_the_root() {
        let directory = tempfile::tempdir().unwrap();
        let project_directory = std::fs::canonicalize(directory.path()).unwrap();
        let source = project_directory.join("main.slint");
        std::fs::write(&source, "export component Main {}").unwrap();
        let manifest = project_directory.join("slint-project.json");
        std::fs::write(&manifest, r#"{"edition":"1.20","main":"main.slint"}"#).unwrap();
        let project = Project::from_input(&project_directory, None, None).unwrap();
        let component = project.preview.clone().unwrap();
        let (to_previews, messages) = recording_previews();
        let mut watcher = FileWatcher::start(|_| {}, |_| {}).unwrap();
        let mut root = PathBuf::new();
        let mut session = poll_ready(activate_project(
            &mut watcher,
            &mut tokio::sync::mpsc::unbounded_channel().1,
            &mut root,
            project,
            &to_previews,
        ));
        poll_ready(handle_preview_message(
            PreviewToLspMessage::RequestState { files: Vec::new(), settings: Vec::new() },
            PRIMARY_PREVIEW_INDEX,
            &mut session,
        ));
        assert_eq!(session.primary_preview().component().cloned(), Some(component.clone()));
        assert!(
            session.document_cache.get_document(&Url::from_file_path(source).unwrap()).is_some()
        );
        assert_eq!(root, project_directory);
        let messages = messages[PRIMARY_PREVIEW_INDEX].borrow();
        assert!(messages.iter().any(|message| matches!(message,
            LspToPreviewMessage::OpenProject { root: Some(sent) }
                if sent == &Url::from_directory_path(&project_directory).unwrap()
        )));
        assert!(messages.iter().any(|message| matches!(message,
            LspToPreviewMessage::SetContents { url, .. }
                if url.url() == &Url::from_file_path(&manifest).unwrap()
        )));
        assert_matches!(
            messages.last(),
            Some(LspToPreviewMessage::ShowPreview(target)) if target == &component,
        );
    }

    #[test]
    fn initial_source_loads_with_an_invalid_project_file() {
        let directory = tempfile::tempdir().unwrap();
        let project_directory = std::fs::canonicalize(directory.path()).unwrap();
        let source = project_directory.join("main.slint");
        std::fs::write(&source, "export component Main {}").unwrap();
        std::fs::write(project_directory.join("slint-project.json"), "{").unwrap();
        let project = Project::from_input(&source, None, None).unwrap();
        let (to_previews, _) = recording_previews();
        let mut watcher = FileWatcher::start(|_| {}, |_| {}).unwrap();
        let mut root = PathBuf::new();
        let session = poll_ready(activate_project(
            &mut watcher,
            &mut tokio::sync::mpsc::unbounded_channel().1,
            &mut root,
            project,
            &to_previews,
        ));
        assert!(
            session.document_cache.get_document(&Url::from_file_path(source).unwrap()).is_some()
        );
    }

    fn recording_previews()
    -> (Vec<Rc<LspToPreviews>>, [editor_preview::test::CapturedPreviewMessages; 2]) {
        let captures = std::array::from_fn(|_| editor_preview::test::preview_capture());
        let previews = captures.iter().map(|(to_preview, _)| to_preview.clone()).collect();
        let messages = captures.map(|(_, messages)| messages);
        (previews, messages)
    }

    fn session_with_recording_previews()
    -> (editor_preview::EditorSession, [editor_preview::test::CapturedPreviewMessages; 2]) {
        let (previews, messages) = recording_previews();
        let session = editor_preview::EditorSession::with_previews(
            editor_preview::test::empty_document_cache(),
            previews,
        );
        (session, messages)
    }

    fn clear_messages(messages: &[editor_preview::test::CapturedPreviewMessages]) {
        for messages in messages {
            messages.borrow_mut().clear();
        }
    }

    fn component(file_name: &str, name: &str) -> PreviewComponent {
        PreviewComponent {
            url: editor_preview::test::test_file_name(file_name).to_url().unwrap(),
            component: Some(name.into()),
        }
    }

    #[test]
    fn workspace_edit_is_applied_during_a_file_watcher_reload() {
        for changed_file in ["Main.slint", "Child.slint"] {
            let directory = tempfile::tempdir().unwrap();
            let root = directory.path().canonicalize().unwrap();
            let path = root.join("Main.slint");
            let original = "import { Child } from \"Child.slint\"; export component Main inherits Window { width: 100px; Child {} }";
            let expected = original.replace("100px", "120px");
            std::fs::write(&path, original).unwrap();
            std::fs::write(
                root.join("Child.slint"),
                "export component Child inherits Rectangle {}",
            )
            .unwrap();
            let url = Url::from_file_path(&path).unwrap();
            let (mut session, _) = session_with_recording_previews();
            poll_ready(session.load_document_impl(original.into(), url.clone(), None));
            session.show_preview(
                PRIMARY_PREVIEW_INDEX,
                PreviewComponent { url: url.clone(), component: Some("Main".into()) },
                None,
            );
            let edit = editor_preview::editing::create_workspace_edit(
                url.clone(),
                None,
                vec![lsp_types::TextEdit {
                    range: lsp_types::Range::new(
                        lsp_types::Position::new(0, 0),
                        lsp_types::Position::new(0, original.len() as u32),
                    ),
                    new_text: expected.clone(),
                }],
            );
            poll_ready(trigger_editor_file_watcher(
                &mut session,
                WatchEvent {
                    path: root.join(changed_file),
                    kind: i_slint_live_preview::file_watcher::FileChangeKind::Changed,
                },
            ));
            assert!(session.pending_recompile.contains(&url));
            assert!(
                session
                    .document_cache
                    .get_document(&url)
                    .and_then(|document| document.node.as_ref())
                    .is_none()
            );
            poll_ready(handle_preview_message(
                PreviewToLspMessage::SendWorkspaceEdit {
                    label: Some("Resize".into()),
                    edit,
                    fingerprints: [(url.clone(), fingerprint(original.as_bytes()))].into(),
                },
                PRIMARY_PREVIEW_INDEX,
                &mut session,
            ));
            assert_eq!(
                std::fs::read_to_string(&path).unwrap(),
                expected,
                "watcher event for {changed_file}"
            );
        }
    }

    #[test]
    fn file_watcher_read_failure_does_not_stop_later_events() {
        use i_slint_live_preview::file_watcher::FileChangeKind;
        for kind in [FileChangeKind::Created, FileChangeKind::Changed] {
            let directory = tempfile::tempdir().unwrap();
            let root = directory.path().canonicalize().unwrap();
            let main = root.join("main.slint");
            std::fs::write(&main, "export component Main {}").unwrap();
            let path = root.join("slint-project.json");
            let url = Url::from_file_path(&path).unwrap();
            let contents = r#"{"edition":"1.20","main":"main.slint"}"#;
            let (mut session, messages) = session_with_recording_previews();
            poll_ready(session.reload_document(Url::from_file_path(main).unwrap())).unwrap();
            std::fs::write(&path, contents).unwrap();
            std::fs::remove_file(&path).unwrap();
            poll_ready(trigger_editor_file_watcher(
                &mut session,
                WatchEvent { path: path.clone(), kind },
            ));
            clear_messages(&messages);
            std::fs::write(&path, contents).unwrap();
            poll_ready(trigger_editor_file_watcher(&mut session, WatchEvent { path, kind }));
            assert!(messages[PRIMARY_PREVIEW_INDEX].borrow().iter().any(|message| {
                matches!(message, LspToPreviewMessage::SetContents { url: received, contents: received_contents }
                    if received.url() == &url && received_contents == contents.as_bytes())
            }));
        }
    }

    #[test]
    fn canvas_project_file_creation_and_recreation_reach_the_preview() {
        use i_slint_live_preview::file_watcher::FileChangeKind;
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().canonicalize().unwrap();
        let main = root.join("main.slint");
        std::fs::write(&main, "export component Main {}").unwrap();
        let path = root.join("slint-project.json");
        let url = Url::from_file_path(&path).unwrap();
        let (mut session, messages) = session_with_recording_previews();
        poll_ready(session.reload_document(Url::from_file_path(main).unwrap())).unwrap();
        let (sender, receiver) = std::sync::mpsc::channel();
        let mut watcher = FileWatcher::start(
            move |event| {
                let _ = sender.send(event);
            },
            |_| {},
        )
        .unwrap();
        sync_file_watcher_if_needed(&mut watcher, &session, &root, &mut None).unwrap();
        for contents in [
            Some(r#"{"edition":"1.20","metadata":{"visual-editor":{"canvas-presets":[]}}}"#),
            None,
            Some("{"),
            Some(r#"{"edition":"1.20","main":"main.slint"}"#),
        ] {
            clear_messages(&messages);
            while receiver.try_recv().is_ok() {}
            let expected_kind = if contents.is_some() {
                if path.exists() { FileChangeKind::Changed } else { FileChangeKind::Created }
            } else {
                FileChangeKind::Deleted
            };
            match contents {
                Some(contents) => std::fs::write(&path, contents).unwrap(),
                None => std::fs::remove_file(&path).unwrap(),
            }
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            loop {
                let event = receiver
                    .recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()))
                    .unwrap();
                if event.path == path && event.kind == expected_kind {
                    poll_ready(trigger_editor_file_watcher(&mut session, event));
                    break;
                }
            }
            let messages = messages[PRIMARY_PREVIEW_INDEX].borrow();
            assert!(
                messages.iter().any(|message| match (contents, message) {
                    (
                        Some(expected),
                        LspToPreviewMessage::SetContents { url: received, contents },
                    ) => received.url() == &url && contents == expected.as_bytes(),
                    (None, LspToPreviewMessage::ForgetFile { url: received }) => received == &url,
                    _ => false,
                }),
                "{messages:?}"
            );
            sync_file_watcher_if_needed(&mut watcher, &session, &root, &mut None).unwrap();
        }
    }

    #[test]
    fn project_workspace_edits_apply_without_a_syntax_tree_and_ignore_versions() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("slint-project.json");
        let original = r#"{"edition":"1.20","main":"main.slint",/* keep */"metadata":{"visual-editor":{"canvas-presets":[{"width":100,"height":1080}]}}}"#;
        std::fs::write(&path, original).unwrap();
        let url = Url::from_file_path(&path).unwrap();
        let (mut session, _) = session_with_recording_previews();
        for (version, width) in [(Some(10), 720), (Some(1), 1920)] {
            let source = std::fs::read_to_string(&path).unwrap();
            let offset = source.find("100").or_else(|| source.find("720")).unwrap();
            let edit = editor_preview::editing::create_workspace_edit(
                url.clone(),
                version,
                vec![lsp_types::TextEdit {
                    range: lsp_types::Range::new(
                        lsp_types::Position::new(0, offset as u32),
                        lsp_types::Position::new(0, offset as u32 + 3),
                    ),
                    new_text: width.to_string(),
                }],
            );
            assert!(poll_ready(apply_text_edits(
                &mut session,
                None,
                &edit,
                &[(url.clone(), fingerprint(source.as_bytes()))].into()
            )));
            assert!(session.document_cache.get_document(&url).is_none());
            assert_eq!(
                std::fs::read_to_string(&path).unwrap(),
                original.replace("100,", &format!("{width},"))
            );
        }
        std::fs::remove_file(&path).unwrap();
        let edit = editor_preview::editing::create_workspace_edit(
            url,
            None,
            vec![lsp_types::TextEdit { range: lsp_types::Range::default(), new_text: "{}".into() }],
        );
        assert!(!poll_ready(apply_text_edits(&mut session, None, &edit, &Default::default())));
        assert!(!path.exists());
    }

    fn replace_sources(paths: &[&Path], original: &str, changed: &str) -> lsp_types::WorkspaceEdit {
        let replacement = lsp_types::TextEdit {
            range: lsp_types::Range::new(
                lsp_types::Position::new(0, 0),
                lsp_types::Position::new(0, original.len() as u32),
            ),
            new_text: changed.into(),
        };
        let edits = paths
            .iter()
            .map(|path| {
                editor_preview::editing::create_text_document_edit(
                    Url::from_file_path(path).unwrap(),
                    None,
                    vec![replacement.clone()],
                )
            })
            .collect();
        editor_preview::editing::create_workspace_edit_from_text_document_edits(edits)
    }

    fn load_editable_source(
        session: &mut editor_preview::EditorSession,
        path: &Path,
        contents: &str,
    ) {
        std::fs::write(path, contents).unwrap();
        poll_ready(session.load_document_impl(
            contents.into(),
            Url::from_file_path(path).unwrap(),
            None,
        ));
    }

    fn check_conflict_before_writing(second_on_disk: Option<&str>) {
        let directory = tempfile::tempdir().unwrap();
        let first = directory.path().join("Main.slint");
        let second = directory.path().join("Other.slint");
        let (mut session, _) = session_with_recording_previews();
        let original = "export component Main inherits Window {}";
        load_editable_source(&mut session, &first, original);
        if second_on_disk.is_some() {
            load_editable_source(&mut session, &second, original);
        }
        let changed = "export component Main inherits Window { width: 120px; }";
        let edit = replace_sources(&[&first, &second], original, changed);
        let fingerprints = [&first, &second]
            .map(|path| (Url::from_file_path(path).unwrap(), fingerprint(original.as_bytes())))
            .into();
        if let Some(external) = second_on_disk {
            std::fs::write(&second, external).unwrap();
        }
        assert!(!poll_ready(apply_text_edits(&mut session, Some("Resize"), &edit, &fingerprints)));
        assert_eq!(std::fs::read_to_string(&first).unwrap(), original);
        assert_eq!(std::fs::read_to_string(&second).ok().as_deref(), second_on_disk);

        load_editable_source(&mut session, &second, original);
        assert!(poll_ready(apply_text_edits(&mut session, Some("Resize"), &edit, &fingerprints)));
        for path in [&first, &second] {
            assert_eq!(std::fs::read_to_string(path).unwrap(), changed);
        }
    }

    #[test]
    fn missing_workspace_edit_document_prevents_partial_writes() {
        check_conflict_before_writing(None);
    }

    #[test]
    fn changed_workspace_edit_document_prevents_partial_writes() {
        check_conflict_before_writing(Some("export component Other inherits Window {}"));
    }

    #[test]
    fn separate_preview_channels_report_the_ready_receiver() {
        let (primary_sender, primary_receiver) = tokio::sync::mpsc::unbounded_channel();
        let (secondary_sender, secondary_receiver) = tokio::sync::mpsc::unbounded_channel();
        let mut receivers = vec![primary_receiver, secondary_receiver];
        secondary_sender.send(PreviewToLspMessage::Pong).unwrap();

        let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let (preview_index, message) = runtime.block_on(receive_preview_message(&mut receivers));

        assert_eq!(preview_index, 1);
        assert_matches!(message, Some(PreviewToLspMessage::Pong));
        drop(primary_sender);
    }

    #[test]
    fn switching_project_replaces_the_document_session_and_opens_the_new_preview() {
        let (to_previews, messages) = recording_previews();
        let mut session = editor_preview::EditorSession::with_previews(
            editor_preview::test::empty_document_cache(),
            to_previews.clone(),
        );
        let old_project = tempfile::tempdir().unwrap();
        let old_path = old_project.path().join("old.slint");
        let old_url = Url::from_file_path(&old_path).unwrap();
        poll_ready(session.load_document_impl(
            "export component Old {}".into(),
            old_url.clone(),
            None,
        ));
        assert!(session.document_cache.get_document(&old_url).is_some());
        session.show_preview(
            PRIMARY_PREVIEW_INDEX,
            PreviewComponent { url: old_url.clone(), component: Some("Old".into()) },
            None,
        );
        assert!(run_preview(&mut session));

        let old_run_preview = session.previews()[RUN_PREVIEW_INDEX].to_preview().clone();
        let new_project = tempfile::tempdir().unwrap();
        let new_path = new_project.path().join("new.slint");
        std::fs::write(&new_path, "export component New {}").unwrap();
        let project = Project::from_input(&new_path, Some("New".into()), None).unwrap();
        let expected_root = project.root.clone();
        let expected_component = project.preview.clone().unwrap();
        let mut project_root = old_project.path().to_path_buf();
        let mut watcher = FileWatcher::start(|_| {}, |_| {}).unwrap();
        clear_messages(&messages);
        poll_ready(switch_project(
            &mut session,
            &mut watcher,
            &mut tokio::sync::mpsc::unbounded_channel().1,
            &mut project_root,
            project,
            &to_previews,
        ));

        assert_eq!(project_root, expected_root);
        assert!(session.document_cache.get_document(&old_url).is_none());
        assert!(session.document_cache.get_document(&expected_component.url).is_some());
        assert!(session.previews()[RUN_PREVIEW_INDEX].component().cloned().is_none());
        assert!(Rc::ptr_eq(session.previews()[RUN_PREVIEW_INDEX].to_preview(), &old_run_preview));
        let expected_root_url =
            Url::from_directory_path(std::fs::canonicalize(&project_root).unwrap()).unwrap();
        assert!(messages[PRIMARY_PREVIEW_INDEX].borrow().iter().any(|message| {
            matches!(message, LspToPreviewMessage::OpenProject { root }
                if root.as_ref() == Some(&expected_root_url))
        }));
        assert!(messages[PRIMARY_PREVIEW_INDEX].borrow().iter().any(|message| {
            matches!(message, LspToPreviewMessage::ShowPreview(component)
                if component == &expected_component)
        }));
        let contents_counts = count_file_contents(&messages[PRIMARY_PREVIEW_INDEX].borrow());
        assert_eq!(contents_counts.get(&expected_component.url), Some(&1));
        assert!(contents_counts.values().all(|count| *count == 1), "{contents_counts:?}");
        assert!(
            messages[PRIMARY_PREVIEW_INDEX]
                .borrow()
                .iter()
                .any(|message| { matches!(message, LspToPreviewMessage::SetConfiguration { .. }) })
        );
        assert!(
            messages[PRIMARY_PREVIEW_INDEX]
                .borrow()
                .iter()
                .all(|message| !matches!(message, LspToPreviewMessage::Quit))
        );
        assert_eq!(
            messages[RUN_PREVIEW_INDEX]
                .borrow()
                .iter()
                .filter(|message| matches!(message, LspToPreviewMessage::Quit))
                .count(),
            1
        );
        assert!(messages[RUN_PREVIEW_INDEX].borrow().iter().any(|message| {
            matches!(message, LspToPreviewMessage::HighlightFromEditor { url: None, .. })
        }));
        assert!(
            messages[RUN_PREVIEW_INDEX]
                .borrow()
                .iter()
                .all(|message| { !matches!(message, LspToPreviewMessage::ShowPreview(_)) })
        );

        clear_messages(&messages);
        assert!(run_preview(&mut session));
        assert_eq!(
            session.previews()[RUN_PREVIEW_INDEX].component().cloned(),
            Some(expected_component.clone())
        );
        assert!(messages[PRIMARY_PREVIEW_INDEX].borrow().is_empty());
        assert!(messages[RUN_PREVIEW_INDEX].borrow().iter().any(|message| {
            matches!(message, LspToPreviewMessage::ShowPreview(component)
                if component == &expected_component)
        }));
        assert!(messages[RUN_PREVIEW_INDEX].borrow().iter().any(|message| {
            matches!(message, LspToPreviewMessage::OpenProject { root }
                if root.as_ref() == Some(&expected_root_url))
        }));
    }

    #[test]
    fn failed_project_switch_keeps_the_new_project_active() {
        let (to_previews, messages) = recording_previews();
        let mut session = editor_preview::EditorSession::with_previews(
            editor_preview::test::empty_document_cache(),
            to_previews.clone(),
        );
        let old_project = tempfile::tempdir().unwrap();
        let old_path = old_project.path().join("old.slint");
        let old_url = Url::from_file_path(&old_path).unwrap();
        poll_ready(session.load_document_impl(
            "export component Old {}".into(),
            old_url.clone(),
            None,
        ));
        let old_component =
            PreviewComponent { url: old_url.clone(), component: Some("Old".into()) };
        session.show_preview(PRIMARY_PREVIEW_INDEX, old_component.clone(), None);
        assert!(run_preview(&mut session));
        let old_run_preview = session.previews()[RUN_PREVIEW_INDEX].to_preview().clone();
        let mut project_root = old_project.path().to_path_buf();
        let missing_root = old_project.path().join("missing");
        let project = Project {
            root: missing_root.clone(),
            selected_display_id: Default::default(),
            preview: Some(PreviewComponent {
                url: Url::from_file_path(missing_root.join("main.slint")).unwrap(),
                component: Some("Missing".into()),
            }),
        };
        let mut watcher = FileWatcher::start(|_| {}, |_| {}).unwrap();
        clear_messages(&messages);

        let target = project.preview.clone().unwrap();
        poll_ready(switch_project(
            &mut session,
            &mut watcher,
            &mut tokio::sync::mpsc::unbounded_channel().1,
            &mut project_root,
            project,
            &to_previews,
        ));

        assert_eq!(project_root, missing_root);
        assert!(session.document_cache.get_document(&old_url).is_none());
        assert_eq!(session.primary_preview().component().cloned(), Some(target));
        assert!(session.previews()[RUN_PREVIEW_INDEX].component().cloned().is_none());
        assert!(Rc::ptr_eq(session.previews()[RUN_PREVIEW_INDEX].to_preview(), &old_run_preview));
        assert_matches!(
            messages[PRIMARY_PREVIEW_INDEX].borrow().first(),
            Some(LspToPreviewMessage::OpenProject { .. })
        );
    }

    #[test]
    fn preview_requests_are_answered_through_the_originating_connection() {
        let (mut session, messages) = session_with_recording_previews();
        let project = tempfile::tempdir().unwrap();
        let path = project.path().join("secondary.slint");
        std::fs::write(&path, "export component Secondary {}").unwrap();
        let path = std::fs::canonicalize(path).unwrap();
        let component = PreviewComponent {
            url: Url::from_file_path(&path).unwrap(),
            component: Some("Secondary".into()),
        };

        poll_ready(handle_preview_message(
            PreviewToLspMessage::RequestState { files: Vec::new(), settings: Vec::new() },
            1,
            &mut session,
        ));

        assert!(messages[0].borrow().is_empty());
        assert!(
            messages[1]
                .borrow()
                .iter()
                .any(|message| matches!(message, LspToPreviewMessage::OpenProject { .. }))
        );

        clear_messages(&messages);

        poll_ready(handle_preview_message(
            PreviewToLspMessage::RequestPreview { component: component.clone() },
            1,
            &mut session,
        ));

        assert!(
            !messages[0]
                .borrow()
                .iter()
                .any(|message| matches!(message, LspToPreviewMessage::ShowPreview(_)))
        );
        assert!(messages[1].borrow().iter().any(|message| {
            matches!(message, LspToPreviewMessage::ShowPreview(current) if current == &component)
        }));
        assert!(session.primary_preview().component().cloned().is_none());
        assert_eq!(session.preview(1).unwrap().component().cloned(), Some(component));
    }

    #[cfg(feature = "debugger")]
    #[test]
    fn debugger_flag_opens_the_debugger() {
        use clap::Parser;

        assert!(!Cli::try_parse_from(["slint-editor", "main.slint"]).unwrap().debugger);
        let cli = Cli::try_parse_from(["slint-editor", "--debugger", "main.slint"]).unwrap();
        assert!(cli.debugger);
        assert_eq!(cli.file.as_deref(), Some("main.slint"));
    }

    #[test]
    fn run_without_a_component_does_not_start_springboard() {
        let (mut session, messages) = session_with_recording_previews();
        assert!(!run_preview(&mut session));
        assert!(messages.iter().all(|messages| messages.borrow().is_empty()));
    }

    #[test]
    fn run_preview_uses_the_primary_preview_target() {
        let (mut session, messages) = session_with_recording_previews();
        let project = tempfile::tempdir().unwrap();
        let path = project.path().join("primary.slint");
        std::fs::write(&path, "export component Primary inherits Window {}").unwrap();
        let url = Url::from_file_path(path.canonicalize().unwrap()).unwrap();
        let initial = PreviewComponent { url: url.clone(), component: None };
        poll_ready(open_preview(&mut session, PRIMARY_PREVIEW_INDEX, initial, None));
        session.pending_recompile.clear();
        clear_messages(&messages);

        let primary_component = PreviewComponent { url, component: Some("Primary".into()) };
        poll_ready(handle_preview_message(
            PreviewToLspMessage::RequestPreview { component: primary_component.clone() },
            PRIMARY_PREVIEW_INDEX,
            &mut session,
        ));
        assert!(session.pending_recompile.is_empty());
        assert_matches!(messages[PRIMARY_PREVIEW_INDEX].borrow().as_slice(),
            [LspToPreviewMessage::ShowPreview(target)] if target == &primary_component);
        clear_messages(&messages);

        run_preview(&mut session);

        assert!(messages[PRIMARY_PREVIEW_INDEX].borrow().is_empty());
        assert!(messages[RUN_PREVIEW_INDEX].borrow().iter().any(|message| {
            matches!(message, LspToPreviewMessage::ShowPreview(component) if component == &primary_component)
        }));
        assert_eq!(
            session.preview(RUN_PREVIEW_INDEX).unwrap().component().cloned(),
            Some(primary_component)
        );
    }

    #[test]
    fn run_preview_target_changes_only_when_run_is_requested() {
        let (mut session, messages) = session_with_recording_previews();
        let first_component = component("first.slint", "First");
        let second_component = component("second.slint", "Second");
        session.show_preview(PRIMARY_PREVIEW_INDEX, first_component.clone(), None);
        run_preview(&mut session);
        clear_messages(&messages);

        session.show_preview(PRIMARY_PREVIEW_INDEX, second_component.clone(), None);

        assert_eq!(
            session.preview(RUN_PREVIEW_INDEX).unwrap().component().cloned(),
            Some(first_component)
        );
        assert!(messages[RUN_PREVIEW_INDEX].borrow().is_empty());

        run_preview(&mut session);
        assert_eq!(
            session.preview(RUN_PREVIEW_INDEX).unwrap().component().cloned(),
            Some(second_component)
        );
    }

    #[test]
    fn selection_does_not_highlight_in_the_run_preview() {
        let (mut session, messages) = session_with_recording_previews();
        let project = tempfile::tempdir().unwrap();
        let path = project.path().join("main.slint");
        let url = Url::from_file_path(&path).unwrap();
        let source = "export component Main {\n    Text {}\n}";
        poll_ready(session.load_document_impl(source.into(), url.clone(), None));
        session.show_preview(
            PRIMARY_PREVIEW_INDEX,
            PreviewComponent { url: url.clone(), component: Some("Main".into()) },
            None,
        );
        run_preview(&mut session);
        clear_messages(&messages);

        let document = session.document_cache.get_document(&url).unwrap().node.as_ref().unwrap();
        let position = editor_preview::util::text_size_to_lsp_position(
            &document.source_file,
            u32::try_from(source.find("Text").unwrap()).unwrap().into(),
            session.document_cache.format,
        );
        for message in [
            PreviewToLspMessage::ShowDocument {
                file: url.clone(),
                selection: lsp_types::Range::new(position, position),
                take_focus: false,
            },
            PreviewToLspMessage::ClearHighlight,
        ] {
            poll_ready(handle_preview_message(message, PRIMARY_PREVIEW_INDEX, &mut session));
        }

        assert!(messages[PRIMARY_PREVIEW_INDEX].borrow().is_empty());
        assert!(messages[RUN_PREVIEW_INDEX].borrow().is_empty());
    }

    #[test]
    fn run_preview_cannot_restore_project_files() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("Image.png");
        let (mut session, _) = session_with_recording_previews();
        let files = [(
            Url::from_file_path(&path).unwrap(),
            i_slint_live_preview::protocol::RestoreFile { expected: None, contents: vec![1] },
        )]
        .into();

        poll_ready(handle_preview_message(
            PreviewToLspMessage::RestoreFiles { files },
            RUN_PREVIEW_INDEX,
            &mut session,
        ));
        assert!(!path.exists());
    }

    #[test]
    fn hover_highlight_only_reaches_the_run_preview_from_the_primary_preview() {
        let url = editor_preview::test::test_file_name("hover.slint").to_url().unwrap();
        for preview_index in [PRIMARY_PREVIEW_INDEX, RUN_PREVIEW_INDEX] {
            let (mut session, messages) = session_with_recording_previews();

            poll_ready(handle_preview_message(
                PreviewToLspMessage::HighlightInRunPreview { url: Some(url.clone()), offset: 42 },
                preview_index,
                &mut session,
            ));

            assert!(messages[PRIMARY_PREVIEW_INDEX].borrow().is_empty());
            let run_messages = messages[RUN_PREVIEW_INDEX].borrow();
            if preview_index == PRIMARY_PREVIEW_INDEX {
                assert_matches!(
                    run_messages.as_slice(),
                    [LspToPreviewMessage::HighlightFromEditor { url: Some(u), offset: 42 }]
                        if *u == url,
                );
            } else {
                assert!(run_messages.is_empty());
            }
        }
    }

    #[test]
    fn show_document_from_the_run_preview_is_ignored() {
        let (mut session, messages) = session_with_recording_previews();

        poll_ready(handle_preview_message(
            PreviewToLspMessage::ShowDocument {
                file: editor_preview::test::test_file_name("run.slint").to_url().unwrap(),
                selection: Default::default(),
                take_focus: false,
            },
            RUN_PREVIEW_INDEX,
            &mut session,
        ));

        assert!(messages.iter().all(|messages| messages.borrow().is_empty()));
    }

    /// Remote viewers reach the editor through the Springboard of the run preview (#14132).
    #[test]
    fn the_run_preview_can_only_request_files_of_the_project() {
        let (mut session, messages) = session_with_recording_previews();
        let project = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        let inside = project.path().join("logo.png");
        let unreferenced = project.path().join("other.png");
        let outside = elsewhere.path().join("logo.png");
        for file in [&inside, &unreferenced, &outside] {
            std::fs::write(file, []).unwrap();
        }
        let main = project.path().join("main.slint");
        let main_source = r#"export component Main { Image { source: @image-url("logo.png"); } }"#;
        std::fs::write(&main, main_source).unwrap();
        poll_ready(session.load_document_impl(
            main_source.into(),
            Url::from_file_path(&main).unwrap(),
            None,
        ));
        clear_messages(&messages);
        let [inside, unreferenced, outside] =
            [inside, unreferenced, outside].map(|path| Url::from_file_path(path).unwrap());

        poll_ready(handle_preview_message(
            PreviewToLspMessage::RequestState {
                files: vec![inside.clone(), unreferenced.clone(), outside.clone()],
                settings: Vec::new(),
            },
            RUN_PREVIEW_INDEX,
            &mut session,
        ));

        assert!(messages[PRIMARY_PREVIEW_INDEX].borrow().is_empty());
        let run_messages = messages[RUN_PREVIEW_INDEX].borrow();
        assert_matches!(
            run_messages.as_slice(),
            [
                LspToPreviewMessage::SetContents { url: served, .. },
                LspToPreviewMessage::ForgetFile { url: refused_in_project },
                LspToPreviewMessage::ForgetFile { url: refused_outside },
            ]
                if served.url() == &inside
                    && refused_in_project == &unreferenced
                    && refused_outside == &outside,
        );
    }
}
