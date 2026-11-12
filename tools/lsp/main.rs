// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0
//
// cspell:ignore unwatch

#![cfg(not(target_arch = "wasm32"))]
#![allow(clippy::await_holding_refcell_ref)]
#![deny(clippy::print_stdout, clippy::disallowed_methods)]

#[cfg(all(feature = "preview-engine", not(feature = "preview-builtin")))]
compile_error!(
    "Feature preview-engine and preview-builtin need to be enabled together when building native LSP"
);

#[cfg(feature = "preview-engine")]
mod connector;
mod fmt;
mod host_language_search;
mod language;
mod lsp_to_editor;
#[cfg(feature = "preview-engine")]
mod preview;
mod server_notifier;

pub use i_slint_editor_preview as editor_preview;
pub use i_slint_editor_preview::util;

use editor_preview::Result;
use language::*;
pub use server_notifier::{OutgoingRequestQueue, ServerNotifier, complete_request};

use lsp_types::{
    DidChangeTextDocumentParams, DidChangeWatchedFilesParams, DidCloseTextDocumentParams,
    DidOpenTextDocumentParams, FileChangeType, InitializeParams,
    notification::{
        DidChangeConfiguration, DidChangeTextDocument, DidChangeWatchedFiles, DidCloseTextDocument,
        DidOpenTextDocument, Notification,
    },
};
use tokio::sync::mpsc;

use clap::{Args, Parser, Subcommand};
use i_slint_compiler::source_path::SourcePath;
use itertools::Itertools;
use lsp_server::{Connection, ErrorCode, IoThreads, Message, Response};
use std::io::Write as _;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use crate::editor_preview::{LspToPreviews, document_cache::CompilerConfiguration};
use i_slint_live_preview::{
    file_watcher::{self, FileChangeKind, FileWatcher},
    protocol::PreviewToLspMessage,
};

#[cfg(any(
    all(
        target_arch = "x86_64",
        target_env = "gnu",
        target_os = "linux",
        target_vendor = "unknown"
    ),
    all(
        target_arch = "powerpc64",
        target_env = "gnu",
        target_os = "linux",
        target_vendor = "unknown"
    ),
    all(
        target_arch = "aarch64",
        target_env = "gnu",
        target_os = "linux",
        target_vendor = "unknown"
    ),
    all(target_arch = "aarch64", target_os = "macos", target_vendor = "unknown")
))]
use tikv_jemallocator::Jemalloc;

#[cfg(any(
    all(
        target_arch = "x86_64",
        target_env = "gnu",
        target_os = "linux",
        target_vendor = "unknown"
    ),
    all(
        target_arch = "powerpc64",
        target_env = "gnu",
        target_os = "linux",
        target_vendor = "unknown"
    ),
    all(
        target_arch = "aarch64",
        target_env = "gnu",
        target_os = "linux",
        target_vendor = "unknown"
    ),
    all(target_arch = "aarch64", target_os = "macos", target_vendor = "unknown")
))]
#[global_allocator]
static GLOBAL: Jemalloc = Jemalloc;

const RECOMPILE_IDLE_TIMEOUT: Duration = Duration::from_millis(50);

#[derive(Clone, clap::Parser)]
#[command(author, version, about, long_about = None)]
pub struct Cli {
    /// Add include paths for the import statements
    #[arg(short = 'I', name = "/path/to/import", number_of_values = 1, action)]
    include_paths: Vec<std::path::PathBuf>,

    /// Specify library location of the '@library' in the form 'library=/path/to/library'
    #[arg(short = 'L', value_name = "library=path", number_of_values = 1, action)]
    library_paths: Vec<String>,

    /// The style name for the preview.
    #[arg(long, name = "style name", default_value_t, action)]
    style: String,

    /// The backend or renderer used for the preview ('qt', 'femtovg', 'skia' or 'software')
    #[arg(long, name = "backend", default_value_t, action)]
    backend: String,

    /// Start the preview in full screen mode
    #[arg(long, action)]
    fullscreen: bool,

    /// Hide the preview toolbar
    #[arg(long, action)]
    no_toolbar: bool,

    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Subcommand, Clone)]
enum Commands {
    /// Format slint files
    Format(Format),
    /// Run live preview
    #[cfg(feature = "preview-engine")]
    #[command(hide(true))]
    LivePreview(LivePreview),
}

#[derive(Args, Clone)]
struct Format {
    #[arg(name = "path to .slint file(s)", action)]
    paths: Vec<std::path::PathBuf>,

    /// modify the file inline instead of printing to stdout
    #[arg(short, long, action)]
    inline: bool,
}

#[cfg(feature = "preview-engine")]
#[derive(Args, Clone, Debug)]
struct LivePreview {
    /// Run remote controlled by the LSP
    #[arg(long)]
    remote_controlled: bool,
    /// toggle fullscreen mode
    #[arg(long)]
    fullscreen: bool,
}

impl RequestHandler {
    fn handle_request(&self, request: lsp_server::Request, ctx: &mut Context) -> Result<()> {
        if let Some(x) = self.0.get(&request.method.as_str()) {
            match x(request.params, ctx) {
                Ok(r) => {
                    ctx.server_notifier
                        .send_message(Message::Response(Response::new_ok(request.id, r)))?;
                }
                Err(e) => {
                    ctx.server_notifier.send_message(Message::Response(Response::new_err(
                        request.id,
                        match e.code {
                            LspErrorCode::InvalidParameter => ErrorCode::InvalidParams as i32,
                            LspErrorCode::InternalError => ErrorCode::InternalError as i32,
                            LspErrorCode::RequestFailed => ErrorCode::RequestFailed as i32,
                            LspErrorCode::ContentModified => ErrorCode::ContentModified as i32,
                        },
                        e.message,
                    )))?;
                }
            };
        } else {
            ctx.server_notifier.send_message(Message::Response(Response::new_err(
                request.id,
                ErrorCode::MethodNotFound as i32,
                "Cannot handle request".into(),
            )))?;
        }
        Ok(())
    }
}

#[cfg(feature = "preview-engine")]
fn run_preview(args: &LivePreview) -> std::result::Result<(), slint::PlatformError> {
    if !args.remote_controlled {
        return Err(slint::PlatformError::Other(
            "Can not run the live preview without the LSP (yet)".into(),
        ));
    }

    slint::BackendSelector::new().select().ok();
    let to_lsp: Rc<dyn editor_preview::PreviewToLsp> =
        Rc::new(editor_preview::child_process::RemoteControlledPreviewToLsp::new(
            |message| {
                slint::invoke_from_event_loop(move || preview::lsp_to_preview(message))?;
                Ok(())
            },
            || {
                slint::quit_event_loop().ok();
            },
        ));

    preview::run(to_lsp, args.fullscreen, false)
}

fn main() {
    tracing_subscriber::fmt()
        .log_internal_errors(false)
        .with_writer(std::io::stderr)
        .with_ansi(false)
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();

    let args: Cli = Cli::parse();
    if !args.backend.is_empty() {
        // Safety: there are no other threads at this point
        unsafe {
            std::env::set_var("SLINT_BACKEND", &args.backend);
        }
    }

    if let Ok(panic_log_dir) = std::env::var("SLINT_LSP_PANIC_LOG_DIR") {
        // The editor may set the `SLINT_LSP_PANIC_LOG` env variable to a path in which we can write the panic log.
        // It will read that file if our process doesn't exit properly, and will use the content to report the panic via telemetry.
        // The content of the generated file will be the following:
        //  - The first line will be the version of slint-lsp
        //  - The second line will be the location of the panic, in the format `file:line:column`
        //  - The third line will be backtrace (in one line)
        //  - everything that follows is the actual panic message. It can span over multiple lines.
        let panic_log_file = std::path::Path::new(&panic_log_dir)
            .join(format!("slint_lsp_panic_{}.log", std::process::id()));

        let default_hook = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            if let Ok(mut file) = std::fs::File::create(&panic_log_file) {
                let _ = writeln!(
                    file,
                    "slint-lsp v{}.{}.{}",
                    env!("CARGO_PKG_VERSION_MAJOR"),
                    env!("CARGO_PKG_VERSION_MINOR"),
                    env!("CARGO_PKG_VERSION_PATCH")
                );
                let _ = if let Some(l) = info.location() {
                    writeln!(file, "{}:{}:{}", l.file(), l.line(), l.column())
                } else {
                    writeln!(file, "unknown location")
                };
                let _ = writeln!(file, "{:?}", std::backtrace::Backtrace::force_capture());
                let _ = writeln!(file, "{info}");
            }
            default_hook(info);
        }));
    }

    if let Some(command) = &args.command {
        match command {
            Commands::Format(fmt) => match fmt::tool::run(&fmt.paths, fmt.inline) {
                Ok(()) => std::process::exit(0),
                Err(e) => {
                    tracing::error!("Format Error: {e}");
                    std::process::exit(1)
                }
            },
            #[cfg(feature = "preview-engine")]
            Commands::LivePreview(live_preview) => match run_preview(live_preview) {
                Ok(()) => std::process::exit(0),
                Err(e) => {
                    tracing::error!("Preview Error: {e}");
                    std::process::exit(2);
                }
            },
        }
    } else {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_io()
            .enable_time()
            .build()
            .unwrap();
        let local_set = tokio::task::LocalSet::new();
        match local_set.block_on(&rt, run_lsp_server(args)) {
            Ok(threads) => {
                if let Err(error) = threads.join() {
                    // When quitting, the editor may close its pipes while we still write to stdout (broken pipe)
                    tracing::warn!("LSP I/O error: {error}");
                }
            }
            Err(error) => {
                tracing::error!("Error running LSP server: {error}");
                std::process::exit(3);
            }
        }
    }
}

async fn run_lsp_server(args: Cli) -> Result<IoThreads> {
    let (connection, io_threads) = Connection::stdio();
    let (id, params) = connection.initialize_start()?;

    let init_param: InitializeParams = serde_json::from_value(params).unwrap();
    let initialize_result =
        serde_json::to_value(language::server_initialize_result(&init_param.capabilities))?;
    connection.initialize_finish(id, initialize_result)?;

    main_loop(connection, init_param, args).await?;

    Ok(io_threads)
}

async fn main_loop(
    connection: Connection,
    init_param: InitializeParams,
    cli_args: Cli,
) -> Result<()> {
    let request_queue = OutgoingRequestQueue::default();
    #[cfg_attr(not(feature = "preview-engine"), allow(unused))]
    let (preview_to_lsp_sender, preview_to_lsp_receiver) =
        mpsc::unbounded_channel::<PreviewToLspMessage>();

    let server_notifier = ServerNotifier::new(connection.sender.clone(), request_queue.clone());

    #[cfg(not(feature = "preview-engine"))]
    let to_preview = LspToPreviews::with_one(editor_preview::DummyLspToPreview::default());
    #[cfg(feature = "preview-engine")]
    let to_preview = {
        use i_slint_live_preview::protocol::PreviewTarget;

        let sn = server_notifier.clone();

        let child_preview: Box<dyn editor_preview::LspToPreview> =
            Box::new(connector::ChildProcessLspToPreview::new(
                std::env::current_exe().expect("Could not find executable name of the slint-lsp"),
                vec!["live-preview".into(), "--remote-controlled".into()],
                preview_to_lsp_sender.clone(),
            ));
        let embedded_preview: Box<dyn editor_preview::LspToPreview> =
            Box::new(connector::EmbeddedLspToPreview::new(sn.clone()));
        LspToPreviews::new(
            std::collections::HashMap::from([
                (PreviewTarget::ChildProcess, child_preview),
                (PreviewTarget::EmbeddedWasm, embedded_preview),
            ]),
            PreviewTarget::ChildProcess,
            #[cfg(feature = "preview-remote")]
            |to_previews| {
                Rc::new(connector::remote::RemoteLspToPreview::new(
                    preview_to_lsp_sender.clone(),
                    to_previews,
                ))
            },
        )
        .unwrap()
    };

    let result = run_main_loop(
        connection,
        init_param,
        cli_args,
        request_queue,
        server_notifier,
        preview_to_lsp_receiver,
        to_preview.clone(),
    )
    .await;

    to_preview.shutdown().await;

    result
}

#[derive(Debug)]
enum FileWatcherError {
    WorkerStopped,
}

// A file watcher implementation that receives file change events from the LSP's DidChangeWatchedFiles notifications
//
// It uses the slint_interpreter::FileWatcher to reconcile events.
//
// E.g. if a directory is renamed, VS Code will just send a delete event for the old path, and a create event for the new path.
// The slint_interpreter::FileWatcher will reconcile this and send a delete event for all files in the renamed directory,
// and create events for all relevant files in the new directory.
struct LspFileWatcherImpl {}

impl LspFileWatcherImpl {
    fn process_file_watcher_event(
        watcher: &mut FileWatcher<Self>,
        event: DidChangeWatchedFilesParams,
    ) {
        let events: Vec<_> = event
            .changes
            .into_iter()
            .filter_map(|event| {
                tracing::debug!("Watched file changed: {} (type: {:?})", event.uri, event.typ);
                SourcePath::from_url(&event.uri).into_native_path().and_then(|path| {
                    let ty = match event.typ {
                        FileChangeType::DELETED => FileChangeKind::Deleted,
                        FileChangeType::CREATED => FileChangeKind::Created,
                        FileChangeType::CHANGED => FileChangeKind::Changed,
                        _ => {
                            tracing::debug!("Unknown FileChangeType: {:?}", event.typ);
                            return None;
                        }
                    };
                    Some((path, ty))
                })
            })
            .collect();

        if let Err(err) = watcher.event_sink().send(Ok(events)) {
            tracing::error!("Failed to process file change event: {err:?}");
        }
    }
}

impl file_watcher::FileWatcherImpl for LspFileWatcherImpl {
    type Error = FileWatcherError;

    fn watch(&mut self, _path: &std::path::Path) -> std::result::Result<(), Self::Error> {
        // noop, we're already watching everything 👀
        // TODO: Change watch path registration of the language client
        Ok(())
    }

    fn unwatch(&mut self, _path: &std::path::Path) -> std::result::Result<(), Self::Error> {
        // noop, we're already watching everything 👀
        // TODO: Change watch path registration of the language client
        Ok(())
    }

    fn worker_stopped_error() -> Self::Error {
        FileWatcherError::WorkerStopped
    }

    fn is_transient_watch_error(_err: &Self::Error) -> bool {
        false
    }

    fn needs_direct_file_watches() -> bool {
        // noop, we're already watching everything 👀
        //
        // TODO: It's unclear from the LSP specification if direct file watches are needed.
        // So likely this needs to be `true` if we switch to minimizing the LSP watch paths.
        false
    }
}

async fn run_main_loop(
    connection: Connection,
    init_param: InitializeParams,
    cli_args: Cli,
    request_queue: OutgoingRequestQueue,
    server_notifier: ServerNotifier,
    #[cfg_attr(not(feature = "preview-engine"), allow(unused_mut))]
    mut preview_to_lsp_receiver: mpsc::UnboundedReceiver<PreviewToLspMessage>,
    to_preview: Rc<LspToPreviews>,
) -> Result<()> {
    let mut rh = RequestHandler::default();
    register_request_handlers(&mut rh);

    let startup_include_paths =
        (!cli_args.include_paths.is_empty()).then(|| cli_args.include_paths.clone());
    let library_paths: std::collections::HashMap<String, std::path::PathBuf> = cli_args
        .library_paths
        .iter()
        .filter_map(|entry| {
            entry.split('=').collect_tuple().map(|(key, value)| (key.into(), value.into()))
        })
        .collect();
    let startup_library_paths = (!library_paths.is_empty()).then(|| library_paths.clone());
    let startup_style = (!cli_args.style.is_empty()).then(|| cli_args.style.clone());
    let compiler_config = CompilerConfiguration {
        compiler_config: {
            let mut compiler_config =
                editor_preview::document_cache::CompilerConfiguration::default().compiler_config;
            compiler_config.include_paths = cli_args.include_paths;
            compiler_config.library_paths = library_paths;
            if let Some(style) = &startup_style {
                compiler_config.style = Some(style.clone());
            }
            compiler_config.resource_url_mapper = None;
            compiler_config
        },
        open_import_callback: None,
        format: if init_param
            .capabilities
            .general
            .as_ref()
            .and_then(|x| x.position_encodings.as_ref())
            .is_some_and(|x| x.iter().any(|x| x == &lsp_types::PositionEncodingKind::UTF8))
        {
            editor_preview::ByteFormat::Utf8
        } else {
            editor_preview::ByteFormat::Utf16
        },
    };

    let mut session = crate::editor_preview::EditorSession::new(compiler_config);
    session.attach_preview(to_preview, None, None);
    session.set_workspace_roots(language::workspace_roots(&init_param));
    session.set_startup_config_overrides(editor_preview::SessionConfigOverrides {
        compiler: i_slint_compiler::project_file::Overrides {
            project: i_slint_compiler::project_file::ProjectFileData {
                include_paths: startup_include_paths,
                library_paths: startup_library_paths,
                ..Default::default()
            },
            style: startup_style,
            ..Default::default()
        },
        ..Default::default()
    });

    let (from_lsp_sender, mut from_lsp_receiver) = mpsc::unbounded_channel();
    let mut ctx = Context {
        session,
        server_notifier,
        init_param,
        host_language_rename_dont_ask_again: Default::default(),
    };

    let connection = Arc::new(connection);
    let inner_connection = connection.clone();
    let adapter_thread = std::thread::spawn(move || {
        crossbeam_tokio_adapter(inner_connection, from_lsp_sender, request_queue);
        tracing::debug!("crossbeam -> tokio adapter exited");
    });

    startup_lsp(&mut ctx).await?;

    let (file_watcher_sender, mut file_watcher_receiver) = mpsc::unbounded_channel();

    let mut file_watcher = FileWatcher::<LspFileWatcherImpl>::start_with_impl(
        move |fs_event| {
            file_watcher_sender.send(fs_event).unwrap();
        },
        |err| {
            tracing::error!("File watcher error: {err:?}");
        },
        // Pass through events from files that are not in the watch list.
        // This ensures the LSP will still manage to detect file changed events in the majority of
        // cases, even if the file is missing from the watch list for any reason.
        //
        // This ensures that adding our own FileWatcher reconciliation on top of the file change
        // events doesn't regress the LSP.
        true,
        // We don't need the event_sink in the worker thread, we just send the events directly
        // from the main thread to the file watchers worker thread.
        move |_event_sink| Ok(LspFileWatcherImpl {}),
    )
    .unwrap();

    let mut watch_paths_revision = None;
    sync_file_watcher_if_needed(&mut file_watcher, &ctx, &mut watch_paths_revision)?;

    loop {
        let recompile_idle_timeout = if ctx.session.pending_recompile.is_empty() {
            Duration::MAX
        } else {
            RECOMPILE_IDLE_TIMEOUT
        };
        tokio::select! {
            msg = from_lsp_receiver.recv() => {
                if let Some(msg) = msg {
                    match handle_lsp_message(
                        msg,
                        &connection,
                        &mut rh,
                        &mut ctx,
                        &mut file_watcher
                    ).await
                    {
                        Ok(true) => {
                            tracing::debug!("LSP shutdown requested");
                            adapter_thread.join().expect("Failed to join adapter thread");
                            return Ok(());
                        }
                        Ok(false) => {}
                        Err(e) => tracing::error!("Error handling LSP message: {e}"),
                    }
                } else {
                    adapter_thread.join().expect("Failed to join adapter thread");
                    return Err("LSP connection closed".into());
                }
            }
            _msg = preview_to_lsp_receiver.recv() => {
                // Messages from the native preview come in here:
                #[cfg(feature = "preview-engine")]
                {
                    if let Some(msg) =
                        _msg && let Err(err) = handle_preview_to_lsp_message(msg, &mut ctx).await
                    {
                        tracing::error!("handle_preview_to_lsp_message: {err}");
                    }
                }
            }
            file_event = file_watcher_receiver.recv() => {
                if let Some(file_event) = file_event
                    && let Ok(uri) = lsp_types::Url::from_file_path(&file_event.path)
                    && let Ok(diagnostics) =
                        ctx.session.trigger_file_watcher(uri, file_event.kind).await
                {
                    crate::lsp_to_editor::publish_diagnostics(&ctx.server_notifier, diagnostics);
                }
            }
            _ = tokio::time::sleep(recompile_idle_timeout) => {
                tracing::debug!("LSP recompiling");
                let pending_recompile = std::mem::take(&mut ctx.session.pending_recompile);

                for url in pending_recompile {
                    match ctx.session.reload_document(url).await {
                        Ok(diagnostics) => {
                            crate::lsp_to_editor::publish_diagnostics(&ctx.server_notifier, diagnostics)
                        }
                        Err(err) => tracing::error!("Failed document reload: {err}"),
                    }
                }
            }
        }

        #[cfg(any(feature = "preview-builtin", feature = "preview-external"))]
        if let Err(error) = language::sync_preview_project_root(&mut ctx.session) {
            tracing::warn!("Failed to sync preview project root: {error}");
        }
        sync_file_watcher_if_needed(&mut file_watcher, &ctx, &mut watch_paths_revision)?;
    }
}

fn sync_file_watcher_if_needed(
    watcher: &mut FileWatcher<LspFileWatcherImpl>,
    ctx: &Context,
    watch_paths_revision: &mut Option<u64>,
) -> Result<()> {
    let current_revision = ctx.session.document_cache.revision();
    if watch_paths_revision.is_some_and(|rev| rev == current_revision) {
        return Ok(());
    }

    let watched_paths = ctx.session.document_cache.all_paths_to_watch().into_iter().chain(
        ctx.session
            .active_project_file_paths()
            .filter_map(SourcePath::as_native_path)
            .map(Path::to_path_buf),
    );
    watcher
        .update_watched_paths(watched_paths)
        .map_err(|err| std::io::Error::other(format!("Failed to update watched paths: {err:?}")))?;
    *watch_paths_revision = Some(current_revision);
    Ok(())
}

async fn handle_lsp_message(
    msg: Message,
    connection: &Arc<Connection>,
    rh: &mut RequestHandler,
    ctx: &mut Context,
    file_watcher: &mut FileWatcher<LspFileWatcherImpl>,
) -> Result<bool> {
    tracing::trace!("Handling LSP message: {msg:?}");
    match msg {
        Message::Request(req) => {
            // ignore errors when shutdown
            if connection.handle_shutdown(&req).unwrap_or(false) {
                return Ok(true);
            }
            rh.handle_request(req, ctx)?;
        }
        Message::Response(_) => {
            // should not be receiving responses, since they're handled in the dedicated thread
        }
        Message::Notification(notification) => {
            handle_notification(notification, ctx, file_watcher).await?;
        }
    }
    Ok(false)
}

/// Crossbeam does not play well with async (it's always blocking), so we need to run a separate
/// thread just to relay messages between a Crossbeam channel and an async channel.
/// We need Crossbeam because we're using lsp-server, which does not support anything else.
fn crossbeam_tokio_adapter(
    connection: Arc<Connection>,
    from_lsp_sender: mpsc::UnboundedSender<Message>,
    request_queue: OutgoingRequestQueue,
) {
    loop {
        match connection.receiver.recv() {
            Ok(Message::Response(resp)) => {
                if !complete_request(&request_queue, resp) {
                    tracing::error!("Response to unknown request");
                }
            }
            Ok(msg) => {
                if from_lsp_sender.send(msg.clone()).is_err() {
                    return;
                }
            }
            Err(_) => return,
        }
    }
}

/// Round-trips requests through the adapter thread with an in-memory connection.
/// The client answers every request twice, so the adapter also sees the duplicate
/// it must ignore, and answers one request with an error that the future reports.
/// A response that gets lost shows up as a timeout.
#[tokio::test]
async fn fast_client_responses_complete() {
    use std::assert_matches;
    let (connection, client) = Connection::memory();
    let connection = Arc::new(connection);
    let queue = OutgoingRequestQueue::default();
    let notifier = ServerNotifier::new(connection.sender.clone(), queue.clone());
    let (sender, _receiver) = mpsc::unbounded_channel();
    let adapter = std::thread::spawn(move || {
        crossbeam_tokio_adapter(connection, sender, queue);
    });
    let client = std::thread::spawn(move || {
        while let Ok(Message::Request(request)) = client.receiver.recv() {
            let response = if request.method == "window/showMessageRequest" {
                Response::new_err(request.id, ErrorCode::RequestFailed as i32, "refused".into())
            } else {
                Response::new_ok(request.id, serde_json::json!([]))
            };
            for _ in 0..2 {
                client.sender.send(Message::Response(response.clone())).unwrap();
            }
        }
    });

    for round in 0..100 {
        let response = notifier
            .send_request::<lsp_types::request::WorkspaceConfiguration>(
                lsp_types::ConfigurationParams { items: vec![] },
            )
            .unwrap();
        let result = tokio::time::timeout(Duration::from_secs(2), response).await;
        assert_matches!(&result, Ok(Ok(values)) if values.is_empty(), "round {round}");
    }

    let response = notifier
        .send_request::<lsp_types::request::ShowMessageRequest>(
            lsp_types::ShowMessageRequestParams {
                typ: lsp_types::MessageType::INFO,
                message: String::new(),
                actions: None,
            },
        )
        .unwrap();
    let result = tokio::time::timeout(Duration::from_secs(2), response).await;
    assert_matches!(&result, Ok(Err(err)) if err.to_string() == "refused");

    notifier.send_notification::<lsp_types::notification::Exit>(()).unwrap();
    client.join().unwrap();
    adapter.join().unwrap();
}

async fn handle_notification(
    req: lsp_server::Notification,
    ctx: &mut Context,
    file_watcher: &mut FileWatcher<LspFileWatcherImpl>,
) -> Result<()> {
    match &*req.method {
        DidOpenTextDocument::METHOD => {
            let params: DidOpenTextDocumentParams = serde_json::from_value(req.params)?;
            let diagnostics = ctx
                .session
                .open_document(
                    params.text_document.text,
                    params.text_document.uri,
                    Some(params.text_document.version),
                )
                .await?;
            crate::lsp_to_editor::publish_diagnostics(&ctx.server_notifier, diagnostics);
            Ok(())
        }
        DidCloseTextDocument::METHOD => {
            let params: DidCloseTextDocumentParams = serde_json::from_value(req.params)?;
            let diagnostics = ctx.session.close_document(params.text_document.uri).await?;
            crate::lsp_to_editor::publish_diagnostics(&ctx.server_notifier, diagnostics);
            Ok(())
        }
        DidChangeTextDocument::METHOD => {
            let mut params: DidChangeTextDocumentParams = serde_json::from_value(req.params)?;
            tracing::debug!(
                "Document changed: {} (version: {})",
                params.text_document.uri,
                params.text_document.version
            );
            let diagnostics = ctx
                .session
                .load_document(
                    params.content_changes.pop().unwrap().text,
                    params.text_document.uri,
                    Some(params.text_document.version),
                )
                .await?;
            crate::lsp_to_editor::publish_diagnostics(&ctx.server_notifier, diagnostics);
            Ok(())
        }
        DidChangeConfiguration::METHOD => load_configuration(ctx).await,
        DidChangeWatchedFiles::METHOD => {
            let params: DidChangeWatchedFilesParams = serde_json::from_value(req.params)?;
            LspFileWatcherImpl::process_file_watcher_event(file_watcher, params);
            Ok(())
        }

        #[cfg(any(feature = "preview-builtin", feature = "preview-external"))]
        language::SHOW_PREVIEW_COMMAND => {
            match language::show_preview_command(
                req.params.as_array().map_or(&[], |x| x.as_slice()),
                ctx,
            ) {
                Ok(()) => Ok(()),
                Err(e) => match e.code {
                    LspErrorCode::RequestFailed => ctx
                        .server_notifier
                        .send_notification::<lsp_types::notification::ShowMessage>(
                        lsp_types::ShowMessageParams {
                            typ: lsp_types::MessageType::ERROR,
                            message: e.message,
                        },
                    ),
                    _ => Err(e.message.into()),
                },
            }
        }

        // Messages from the WASM preview come in as notifications sent by the "editor":
        #[cfg(any(feature = "preview-external", feature = "preview-engine"))]
        "slint/preview_to_lsp" => {
            handle_preview_to_lsp_message(serde_json::from_value(req.params)?, ctx).await
        }
        _ => Ok(()),
    }
}

#[cfg(any(feature = "preview-external", feature = "preview-engine"))]
async fn send_workspace_edit(
    server_notifier: ServerNotifier,
    label: Option<String>,
    edit: Result<lsp_types::WorkspaceEdit>,
) -> Result<()> {
    let edit = edit?;

    let response = server_notifier
        .send_request::<lsp_types::request::ApplyWorkspaceEdit>(
            lsp_types::ApplyWorkspaceEditParams { label, edit },
        )?
        .await?;
    if !response.applied {
        return Err(response
            .failure_reason
            .unwrap_or("Operation failed, no specific reason given".into())
            .into());
    }
    Ok(())
}

#[cfg(any(feature = "preview-external", feature = "preview-engine", feature = "preview-remote"))]
async fn handle_preview_to_lsp_message(
    message: PreviewToLspMessage,
    ctx: &mut Context,
) -> Result<()> {
    use PreviewToLspMessage as M;
    match message {
        M::Diagnostics { uri, version, diagnostics } => {
            if diagnostics.is_empty() {
                // This is very common, so we log it at trace level
                tracing::trace!("Preview: Empty diagnostics {}", uri);
            } else {
                tracing::debug!("Preview: {} diagnostics for {}", diagnostics.len(), uri);
            }
            crate::lsp_to_editor::notify_lsp_diagnostics(
                &ctx.server_notifier,
                uri,
                version,
                diagnostics,
            );
        }
        M::ShowDocument { file, selection, take_focus } => {
            let sn = ctx.server_notifier.clone();
            crate::lsp_to_editor::send_show_document_to_editor(sn, file, selection, take_focus)
                .await;
        }
        M::ClearHighlight | M::HighlightInRunPreview { .. } => {
            tracing::debug!("Ignoring run preview highlight from the preview");
        }
        M::PreviewTypeChanged { target } => {
            tracing::debug!("Preview type changed: {target:?}");
            ctx.session.primary_preview().to_preview().set_local_target(target)?;
        }
        M::RequestState { files, settings } => {
            tracing::debug!("Preview requested state");
            crate::language::send_requested_state_to_preview(ctx, &files, &settings);
        }
        M::UpdateUserSettings { name, contents } => {
            crate::language::store_user_settings(&name, &contents);
        }
        M::SendWorkspaceEdit { label, edit, fingerprints } if fingerprints.is_empty() => {
            let sn = ctx.server_notifier.clone();
            let _ = send_workspace_edit(sn, label, Ok(edit)).await;
        }
        M::SendWorkspaceEdit { .. } | M::RestoreFiles { .. } => {
            tracing::warn!("Received a standalone Visual Editor write in the language server");
        }
        M::SendShowMessage { message } => {
            ctx.server_notifier
                .send_notification::<lsp_types::notification::ShowMessage>(message)?;
        }
        M::TelemetryEvent(object) => {
            ctx.server_notifier.send_notification::<lsp_types::notification::TelemetryEvent>(
                lsp_types::OneOf::Left(object),
            )?
        }
        M::DebugMessage { location, message } => {
            eprintln!("{}", editor_preview::preview_log_message_to_string(&location, &message));
        }
        M::ConnectRemote { addresses, port } => {
            tracing::debug!("Preview asked to connect remote at {addresses:?}:{port}");
            #[cfg(feature = "preview-remote")]
            if let Some(remote) = ctx.session.primary_preview().to_preview().remote() {
                // `connect()` owns the dialog state and has the preview
                // state pushed once connected.
                crate::editor_preview::spawn_local(remote.connect(addresses, port));
            }
        }
        M::ConnectSerial { port } => {
            tracing::debug!("Preview asked to connect to the serial port {port}");
            #[cfg(feature = "preview-remote")]
            if let Some(remote) = ctx.session.primary_preview().to_preview().remote() {
                crate::editor_preview::spawn_local(remote.connect_serial(port));
            }
        }
        M::DisconnectRemote => {
            tracing::debug!("Preview asked to disconnect remote");
            #[cfg(feature = "preview-remote")]
            if let Some(remote) = ctx.session.primary_preview().to_preview().remote() {
                crate::editor_preview::spawn_local(remote.disconnect());
            }
        }
        M::SubmitPairingCode { code } => {
            tracing::debug!("Preview submitted a pairing code");
            #[cfg(feature = "preview-remote")]
            if let Some(remote) = ctx.session.primary_preview().to_preview().remote() {
                remote.submit_pairing_code(code);
            }
        }
        M::CancelPairing => {
            tracing::debug!("Preview cancelled pairing");
            #[cfg(feature = "preview-remote")]
            if let Some(remote) = ctx.session.primary_preview().to_preview().remote() {
                remote.cancel_pairing();
            }
        }
        M::AcceptUnpairedConnection => {
            tracing::debug!("Preview accepted an unpaired connection");
            #[cfg(feature = "preview-remote")]
            if let Some(remote) = ctx.session.primary_preview().to_preview().remote() {
                remote.accept_unpaired_connection();
            }
        }
        M::Pong => {
            // The remote connector consumes pongs; local previews never send them.
            tracing::debug!("Ignoring unexpected Pong message from a local preview");
        }
        M::RequestPreview { .. } => {
            tracing::debug!("Ignoring preview request from a preview client");
        }
        M::Exited => {
            tracing::debug!("Preview exited");
        }
        // The connector completes pairing before a session exists, so these
        // never reach the LSP's message loop.
        M::PairingReady
        | M::PairingRequired { .. }
        | M::PairingTokenChallenge { .. }
        | M::PairingConfirm { .. }
        | M::PairingAccepted
        | M::PairingRejected { .. } => {
            tracing::debug!("Ignoring a pairing message outside the pairing handshake");
        }
        M::Debugger { message, .. } => {
            debug_assert!(false, "A local preview sent a debugger message: {message:?}");
            tracing::warn!("Ignoring debugger message {message:?}");
        }
        M::DebuggerNotification(notification) => {
            debug_assert!(false, "A local preview sent a debugger notification: {notification:?}");
            tracing::warn!("Ignoring debugger notification {notification:?}");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    // wasm_main.rs is only compiled for wasm32, so check the rule documented on
    // `SlintServer::ctx` as text (regression of #11258).
    #[test]
    fn no_exported_async_method_takes_mut_self() {
        let offenders = include_str!("wasm_main.rs")
            .lines()
            .map(str::trim)
            .filter(|line| line.contains("async fn") && line.contains("&mut self"))
            .collect::<Vec<_>>();
        assert!(
            offenders.is_empty(),
            "exported async SlintServer methods must take `&self`, not `&mut self`:\n{}",
            offenders.join("\n"),
        );
    }
}
