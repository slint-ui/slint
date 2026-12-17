// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

// cSpell: ignore inotify rescan rescanning unwatch
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// A normalized file-system change emitted by [`FileWatcher`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FileChangeKind {
    /// A watched file appeared on disk.
    Created,
    /// A watched file changed on disk.
    Changed,
    /// A watched file disappeared from disk.
    Deleted,
}

/// A file-system event for one path.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WatchEvent {
    /// The affected path.
    ///
    /// Most file watchers only emit watched paths.
    /// Optionally a FileWatcher can be created with pass_through_unwatched_events = true, in which
    /// case the path may not be on the list of watched paths.
    pub path: PathBuf,
    /// The normalized change kind for this path.
    pub kind: FileChangeKind,
}

/// The underlying file system watcher implementation (based on notify::RecommendedWatcher by
/// default)
pub trait FileWatcherImpl: Sized + 'static {
    /// The error type used by the [`FileWatcher`].
    type Error: Send;

    /// Add the given path to the watch set.
    ///
    /// Note that the reconcile loop expects to receive events for this path after a successful
    /// call, so implementations should not return until the watch is fully active and events
    /// will be received.
    fn watch(&mut self, path: &Path) -> Result<(), Self::Error>;

    /// Remove the given path from the watch set.
    fn unwatch(&mut self, path: &Path) -> Result<(), Self::Error>;

    /// The error to return when the worker thread has stopped and can no longer process messages.
    fn worker_stopped_error() -> Self::Error;

    /// Whether the error is transient and should not be reported to the user, for example
    /// because it may occur during normal operation when files or probe directories are removed.
    fn is_transient_watch_error(err: &Self::Error) -> bool;

    /// Whether the implementation needs to watch target files directly in order to receive change
    /// events, or if watching parent directories is sufficient.
    fn needs_direct_file_watches() -> bool;

    /// How long to wait after a watch change before rescanning the watched files,
    /// for an implementation that may not report a change made right after a watch change.
    fn rescan_delay() -> Option<Duration> {
        None
    }
}

impl FileWatcherImpl for notify::RecommendedWatcher {
    type Error = notify::Error;

    fn worker_stopped_error() -> Self::Error {
        notify::Error::generic("file watcher worker thread stopped")
    }

    fn is_transient_watch_error(err: &Self::Error) -> bool {
        match &err.kind {
            notify::ErrorKind::PathNotFound
            | notify::ErrorKind::WatchNotFound
            | notify::ErrorKind::Generic(_) => true,
            // `InvalidInput` is `inotify_rm_watch` on a watch the kernel already dropped with
            // the deleted directory, before notify processed that event.
            notify::ErrorKind::Io(e) => match e.kind() {
                std::io::ErrorKind::NotFound | std::io::ErrorKind::InvalidInput => true,
                // Windows denies access to a directory that is pending deletion, and notify
                // reports that when it re-arms a watch on it.
                // `try_exists` is denied for it too, while `exists` still finds the directory
                // entry. A directory whose attributes can't be read looks the same.
                std::io::ErrorKind::PermissionDenied => {
                    !err.paths.is_empty()
                        && err.paths.iter().all(|path| match path.try_exists() {
                            Ok(exists) => !exists,
                            Err(e) => e.kind() == std::io::ErrorKind::PermissionDenied,
                        })
                }
                _ => false,
            },
            _ => false,
        }
    }

    fn watch(&mut self, path: &Path) -> Result<(), Self::Error> {
        notify::Watcher::watch(self, path, notify::RecursiveMode::NonRecursive)
    }

    fn unwatch(&mut self, path: &Path) -> Result<(), Self::Error> {
        notify::Watcher::unwatch(self, path)
    }

    fn needs_direct_file_watches() -> bool {
        // On macOS, notify does not report file changed events, if we only watch the parent
        // directory, so we need to add a direct file watch as well.
        cfg!(target_os = "macos")
    }

    fn rescan_delay() -> Option<Duration> {
        // notify's FSEvents backend restarts its stream "since now" on every watch change,
        // and a change made right after the restart may never be reported.
        cfg!(target_os = "macos").then_some(Duration::from_millis(200))
    }
}

/// A file watcher for a set of source or resource paths.
///
/// Given a set of existing and/or non-existing paths, the file watcher will try to minimize the
/// number of actual OS file watches needed to receive events for all the given paths.
/// It reconciles the events with the file state and disk and synthesizes  file change events if
/// e.g. a file in a new directory is created before the OS watch could be set up.
///
/// Communication with the OS is abstracted behind a low-level trait ([`FileWatcherImpl`]) which is responsible for
/// delivering the original file watcher events.
/// This allows the file watcher to be used with the OS APIs (i.e. notify) or the LSP file watcher.
pub struct FileWatcher<Impl: FileWatcherImpl = notify::RecommendedWatcher> {
    tx: mpsc::Sender<WorkerMessage<Impl>>,

    /// Base for resolving relative watch paths, captured at startup so it stays stable if the
    /// process later changes its working directory.
    base: PathBuf,

    /// Use a worker thread for processing file events and updating watches.
    ///
    /// `notify` already invokes callbacks from backend-managed threads/event loops, but
    /// reconcile performs `watch()` / `unwatch()` calls as it updates probe directories.
    /// Backends such as inotify and kqueue route those operations through the same backend
    /// loop and wait synchronously for an acknowledgement, so running reconcile directly in
    /// the callback can deadlock. The dedicated worker thread keeps that work off the
    /// backend callback thread while still serializing all watcher state transitions.
    worker: Option<JoinHandle<()>>,
}

impl FileWatcher<notify::RecommendedWatcher> {
    /// Creates a watcher based on the notify crate and invokes `on_event` for matching watched-path changes.
    ///
    /// Runtime watcher errors are forwarded to `on_error`.
    pub fn start(
        on_event: impl FnMut(WatchEvent) + Send + 'static,
        on_error: impl FnMut(notify::Error) + Send + 'static,
    ) -> Result<Self, notify::Error> {
        Self::start_with_impl(on_event, on_error, false, |event_handler| {
            notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
                // Keep the backend callback lightweight and forward the real work to the worker.
                //
                // This is especially needed on inotify backends, where calling watch/unwatch within
                // the callback can cause a deadlock.
                let events = event.map(classify_event);
                event_handler.send(events).ok();
            })
        })
    }
}

impl<Impl: FileWatcherImpl> FileWatcher<Impl> {
    /// Creates a watcher and invokes `on_event` for matching watched-path changes.
    ///
    /// If `pass_through_unwatched_events` is `true`, raw file-system events for paths outside the
    /// current watched set are forwarded as-is.
    ///
    /// Runtime watcher errors are forwarded to `on_error`.
    pub fn start_with_impl(
        on_event: impl FnMut(WatchEvent) + Send + 'static,
        on_error: impl FnMut(Impl::Error) + Send + 'static,
        pass_through_unwatched_events: bool,
        create_impl: impl FnOnce(FileWatcherEventSink<Impl>) -> Result<Impl, Impl::Error>
        + Send
        + 'static,
    ) -> Result<Self, Impl::Error> {
        let (tx, rx) = mpsc::channel();
        let (startup_tx, startup_rx) = mpsc::sync_channel(1);
        let worker_tx = tx.clone();
        let worker = thread::spawn(move || {
            worker_loop(
                create_impl,
                rx,
                worker_tx,
                startup_tx,
                on_event,
                on_error,
                pass_through_unwatched_events,
            );
        });

        match startup_rx.recv() {
            Ok(Ok(())) => Ok(Self {
                tx,
                worker: Some(worker),
                base: std::env::current_dir().unwrap_or_default(),
            }),
            Ok(Err(err)) => {
                let _ = worker.join();
                Err(err)
            }
            Err(_) => {
                let _ = worker.join();
                Err(Impl::worker_stopped_error())
            }
        }
    }

    /// Replaces the watched path set with `paths`.
    ///
    /// Relative paths are resolved against the working directory captured at watcher startup,
    /// so that they compare equal to the absolute paths the backend reports for events.
    pub fn update_watched_paths<I>(&mut self, paths: I) -> Result<(), Impl::Error>
    where
        I: IntoIterator<Item = PathBuf>,
    {
        let watched_files = paths
            .into_iter()
            .map(|path| i_slint_compiler::source_path::clean_path(&self.base.join(path)))
            .collect::<HashSet<_>>();

        let (response_tx, response_rx) = mpsc::sync_channel(1);
        self.tx
            .send(WorkerMessage::UpdateWatchedPaths { watched_files, response: response_tx })
            .map_err(|_| Impl::worker_stopped_error())?;
        response_rx.recv().map_err(|_| Impl::worker_stopped_error())?
    }

    /// The [`FileWatcherImpl`] receives a [`FileWatcherEventSink`] on creation.
    /// However, it is created on the reconcile worker thread, so the caller may not have access to
    /// it anymore.
    ///
    /// This method can be used to get a new sink at any time, for example to send events
    /// from the main thread.
    pub fn event_sink(&mut self) -> FileWatcherEventSink<Impl> {
        FileWatcherEventSink { tx: self.tx.clone() }
    }
}

impl<Impl: FileWatcherImpl> Drop for FileWatcher<Impl> {
    fn drop(&mut self) {
        let _ = self.tx.send(WorkerMessage::Shutdown);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn classify_event(event: notify::Event) -> Vec<(PathBuf, FileChangeKind)> {
    use notify::EventKind;
    use notify::event::{ModifyKind, RenameMode};

    fn map_event(event: notify::Event, kind: FileChangeKind) -> Vec<(PathBuf, FileChangeKind)> {
        event
            .paths
            .into_iter()
            .map(|path| (i_slint_compiler::source_path::clean_path(&path), kind))
            .collect()
    }

    match event.kind {
        EventKind::Create(_) => map_event(event, FileChangeKind::Created),
        EventKind::Remove(_) => map_event(event, FileChangeKind::Deleted),
        // kqueue reports a watched file renamed away as `Any`, on its old path
        EventKind::Modify(ModifyKind::Name(RenameMode::From | RenameMode::Any)) => {
            map_event(event, FileChangeKind::Deleted)
        }
        EventKind::Modify(ModifyKind::Name(RenameMode::To)) => {
            map_event(event, FileChangeKind::Created)
        }
        EventKind::Modify(ModifyKind::Name(RenameMode::Both)) => {
            let mut paths = event.paths.into_iter();
            [
                paths.next().map(|path| {
                    (i_slint_compiler::source_path::clean_path(&path), FileChangeKind::Deleted)
                }),
                paths.next().map(|path| {
                    (i_slint_compiler::source_path::clean_path(&path), FileChangeKind::Created)
                }),
            ]
            .into_iter()
            .flatten()
            .collect()
        }
        EventKind::Modify(_) => map_event(event, FileChangeKind::Changed),
        _ => Vec::new(),
    }
}

enum WorkerMessage<Impl: FileWatcherImpl> {
    UpdateWatchedPaths {
        watched_files: HashSet<PathBuf>,
        response: mpsc::SyncSender<Result<(), Impl::Error>>,
    },
    FileSystemEvents(Result<Vec<(PathBuf, FileChangeKind)>, Impl::Error>),
    Shutdown,
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum TargetState {
    /// The modification time and size tell that the file changed without an event.
    Existing {
        probe_dir: Option<PathBuf>,
        modified: Option<std::time::SystemTime>,
        len: u64,
    },
    Missing {
        probe_dir: Option<PathBuf>,
    },
}

impl TargetState {
    fn exists(&self) -> bool {
        matches!(self, Self::Existing { .. })
    }

    fn probe_dir(&self) -> Option<&PathBuf> {
        match self {
            Self::Existing { probe_dir, .. } | Self::Missing { probe_dir } => probe_dir.as_ref(),
        }
    }
}

#[derive(Default, Debug)]
struct WorkerState {
    /// The set of paths to watch
    watched_files: HashSet<PathBuf>,
    target_states: HashMap<PathBuf, TargetState>,
    /// The set of actually registered watch paths, which may include probe directories and/or directly watched files.
    registered_watches: HashSet<PathBuf>,
    watches_changed: bool,
}

impl WorkerState {
    fn update_watched_paths<Impl: FileWatcherImpl>(
        &mut self,
        watcher: &mut Impl,
        watched_files: HashSet<PathBuf>,
        on_event: &mut impl FnMut(WatchEvent),
    ) -> Result<(), Impl::Error> {
        let previous_states = watched_files
            .iter()
            .map(|path| {
                let state = self
                    .target_states
                    .get(path)
                    .cloned()
                    .unwrap_or_else(|| scan_target_state(path));
                (path.clone(), state)
            })
            .collect::<HashMap<_, _>>();

        self.watched_files = watched_files;
        self.target_states = previous_states.clone();
        self.reconcile(watcher, previous_states, HashSet::new(), on_event)
    }

    fn handle_events<Impl: FileWatcherImpl>(
        &mut self,
        watcher: &mut Impl,
        events: Vec<(PathBuf, FileChangeKind)>,
        pass_through_unwatched_events: bool,
        on_event: &mut impl FnMut(WatchEvent),
    ) -> Result<(), Impl::Error> {
        if pass_through_unwatched_events {
            let passthrough_events = events
                .iter()
                .filter(|(path, _kind)| !self.watched_files.contains(path))
                .map(|(path, kind)| WatchEvent { path: path.clone(), kind: *kind });
            for event in passthrough_events {
                on_event(event);
            }
        }

        if self.watched_files.is_empty() {
            return Ok(());
        }

        // kqueue drops the watch of a file deleted or renamed away, even when another took its
        // place, while inotify keeps following a directory renamed away. Unwatch either way, so
        // that reconcile watches whatever is at the path now.
        for (path, kind) in &events {
            if *kind == FileChangeKind::Deleted && self.registered_watches.remove(path) {
                self.watches_changed = true;
                match watcher.unwatch(path) {
                    Ok(()) => {}
                    Err(err) if Impl::is_transient_watch_error(&err) => {}
                    Err(err) => return Err(err),
                }
            }
        }

        let previous_states = self.target_states.clone();
        let changed_paths = events
            .into_iter()
            .filter_map(|(path, _kind)| self.watched_files.contains(&path).then_some(path))
            .collect::<HashSet<_>>();

        self.reconcile(watcher, previous_states, changed_paths, on_event)
    }

    fn rescan<Impl: FileWatcherImpl>(
        &mut self,
        watcher: &mut Impl,
        on_event: &mut impl FnMut(WatchEvent),
    ) -> Result<(), Impl::Error> {
        let previous_states = std::mem::take(&mut self.target_states);
        self.reconcile(watcher, previous_states, HashSet::new(), on_event)
    }

    fn reconcile<Impl: FileWatcherImpl>(
        &mut self,
        watcher: &mut Impl,
        previous_states: HashMap<PathBuf, TargetState>,
        mut changed_paths: HashSet<PathBuf>,
        on_event: &mut impl FnMut(WatchEvent),
    ) -> Result<(), Impl::Error> {
        const MAX_RECONCILE_PASSES: usize = 8;

        let mut target_states = scan_target_states(&self.watched_files);

        for _ in 0..MAX_RECONCILE_PASSES {
            let desired_watches = desired_watches_for_states::<Impl>(&target_states);
            if desired_watches == self.registered_watches {
                break;
            }

            self.apply_watch_plan(watcher, &desired_watches)?;
            target_states = scan_target_states(&self.watched_files);
        }

        self.target_states = target_states;

        let mut transitioned_paths = HashSet::new();
        for path in &self.watched_files {
            let previous = previous_states.get(path);
            let current = self.target_states.get(path);

            match (
                previous.is_some_and(TargetState::exists),
                current.is_some_and(TargetState::exists),
            ) {
                (false, true) => {
                    transitioned_paths.insert(path.clone());
                    on_event(WatchEvent { path: path.clone(), kind: FileChangeKind::Created });
                }
                (true, false) => {
                    transitioned_paths.insert(path.clone());
                    on_event(WatchEvent { path: path.clone(), kind: FileChangeKind::Deleted });
                }
                (true, true) if previous != current => {
                    changed_paths.insert(path.clone());
                }
                _ => {}
            }
        }

        for path in changed_paths {
            if transitioned_paths.contains(&path) {
                continue;
            }

            if self.target_states.get(&path).map(TargetState::exists).unwrap_or(false) {
                on_event(WatchEvent { path, kind: FileChangeKind::Changed });
            }
        }

        Ok(())
    }

    fn apply_watch_plan<Impl: FileWatcherImpl>(
        &mut self,
        watcher: &mut Impl,
        desired_registrations: &HashSet<PathBuf>,
    ) -> Result<(), Impl::Error> {
        let current_watches = self.registered_watches.clone();

        for registration in desired_registrations.difference(&current_watches) {
            match watcher.watch(registration) {
                Ok(()) => {
                    self.registered_watches.insert(registration.clone());
                    self.watches_changed = true;
                }
                Err(err) if Impl::is_transient_watch_error(&err) => {}
                Err(err) => return Err(err),
            }
        }

        for registration in current_watches.difference(desired_registrations) {
            match watcher.unwatch(registration) {
                Ok(()) => {}
                Err(err) if Impl::is_transient_watch_error(&err) => {}
                Err(err) => return Err(err),
            }
            self.registered_watches.remove(registration);
            self.watches_changed = true;
        }

        Ok(())
    }
}

/// A handle to the file watcher worker, allowing it to receive file system events and
/// update watches from the [`FileWatcherImpl`].
pub struct FileWatcherEventSink<Impl: FileWatcherImpl> {
    tx: mpsc::Sender<WorkerMessage<Impl>>,
}

impl<Impl: FileWatcherImpl> FileWatcherEventSink<Impl> {
    /// Send a file system event to the worker from the [`FileWatcherImpl`].
    pub fn send(
        &self,
        events: Result<Vec<(PathBuf, FileChangeKind)>, Impl::Error>,
    ) -> Result<(), Impl::Error> {
        self.tx
            .send(WorkerMessage::FileSystemEvents(events))
            .map_err(|_| Impl::worker_stopped_error())
    }
}

fn worker_loop<Impl: FileWatcherImpl>(
    create_impl: impl FnOnce(FileWatcherEventSink<Impl>) -> Result<Impl, Impl::Error> + Send + 'static,
    rx: mpsc::Receiver<WorkerMessage<Impl>>,
    tx: mpsc::Sender<WorkerMessage<Impl>>,
    startup_tx: mpsc::SyncSender<Result<(), Impl::Error>>,
    mut on_event: impl FnMut(WatchEvent) + Send + 'static,
    mut on_error: impl FnMut(Impl::Error) + Send + 'static,
    pass_through_unwatched_events: bool,
) {
    let watcher = create_impl(FileWatcherEventSink { tx });

    let mut watcher = match watcher {
        Ok(watcher) => {
            let _ = startup_tx.send(Ok(()));
            watcher
        }
        Err(err) => {
            let _ = startup_tx.send(Err(err));
            return;
        }
    };

    let mut state = WorkerState::default();
    let mut rescan_at: Option<Instant> = None;

    loop {
        let message = match rescan_at {
            Some(deadline) => rx.recv_timeout(deadline.saturating_duration_since(Instant::now())),
            None => rx.recv().map_err(mpsc::RecvTimeoutError::from),
        };
        match message {
            Err(mpsc::RecvTimeoutError::Disconnected) | Ok(WorkerMessage::Shutdown) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                rescan_at = None;
                if let Err(err) = state.rescan(&mut watcher, &mut on_event) {
                    on_error(err);
                }
            }
            Ok(WorkerMessage::UpdateWatchedPaths { watched_files, response }) => {
                let _ = response.send(state.update_watched_paths(
                    &mut watcher,
                    watched_files,
                    &mut on_event,
                ));
            }
            Ok(WorkerMessage::FileSystemEvents(Ok(event))) => {
                if let Err(err) = state.handle_events(
                    &mut watcher,
                    event,
                    pass_through_unwatched_events,
                    &mut on_event,
                ) {
                    on_error(err);
                }
            }
            Ok(WorkerMessage::FileSystemEvents(Err(err))) => {
                if !Impl::is_transient_watch_error(&err) {
                    on_error(err);
                }
            }
        }
        if std::mem::take(&mut state.watches_changed)
            && let Some(delay) = Impl::rescan_delay()
        {
            rescan_at = Some(Instant::now() + delay);
        }
    }
}

fn scan_target_states(watched_files: &HashSet<PathBuf>) -> HashMap<PathBuf, TargetState> {
    watched_files.iter().map(|path| (path.clone(), scan_target_state(path))).collect()
}

fn scan_target_state(path: &Path) -> TargetState {
    match std::fs::metadata(path) {
        Ok(metadata) => TargetState::Existing {
            probe_dir: probe_dir_for_path(path, true),
            modified: metadata.modified().ok(),
            len: metadata.len(),
        },
        Err(_) => TargetState::Missing { probe_dir: probe_dir_for_path(path, false) },
    }
}

fn desired_watches_for_states<Impl: FileWatcherImpl>(
    target_states: &HashMap<PathBuf, TargetState>,
) -> HashSet<PathBuf> {
    let mut watches = target_states
        .values()
        .filter_map(|state| state.probe_dir().cloned())
        .collect::<HashSet<_>>();

    if Impl::needs_direct_file_watches() {
        watches.extend(
            target_states
                .iter()
                .filter(|(_path, state)| state.exists())
                .map(|(path, _state)| path.clone()),
        );
    }

    watches
}

fn probe_dir_for_path(path: &Path, exists: bool) -> Option<PathBuf> {
    if exists {
        let parent = path.parent()?;
        parent.is_dir().then(|| i_slint_compiler::source_path::clean_path(parent))
    } else {
        nearest_existing_ancestor(path)
    }
}

fn nearest_existing_ancestor(path: &Path) -> Option<PathBuf> {
    let mut current = path.parent()?;
    while !current.is_dir() {
        current = current.parent()?;
    }

    Some(i_slint_compiler::source_path::clean_path(current))
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::fs;
    use std::sync::mpsc::{self, Receiver};
    use std::time::Duration;

    const WATCHER_SETTLE_DELAY: Duration = Duration::from_millis(50);
    const EVENT_TIMEOUT: Duration = Duration::from_secs(10);
    const QUIET_TIMEOUT: Duration = Duration::from_millis(50);

    struct TestContext {
        /// Declared before `root` so that it is dropped first: the watcher must not follow the
        /// vanished paths up to the shared temp directory.
        watcher: FileWatcher,
        root: tempfile::TempDir,
        events: Receiver<WatchEvent>,
        errors: Receiver<notify::Error>,
    }

    impl TestContext {
        fn new() -> Self {
            Self::new_with_passthrough(false)
        }

        fn new_with_passthrough(pass_through_unwatched_events: bool) -> Self {
            let root = tempfile::Builder::new().prefix("slint-file-watcher-").tempdir().unwrap();
            let (event_tx, events) = mpsc::channel();
            let (error_tx, errors) = mpsc::channel();

            let watcher = FileWatcher::start_with_impl(
                move |event| {
                    event_tx.send(event).unwrap();
                },
                move |error| {
                    error_tx.send(error).unwrap();
                },
                pass_through_unwatched_events,
                |event_handler| {
                    notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
                        let events = event.map(classify_event);
                        event_handler.send(events).ok();
                    })
                },
            )
            .unwrap();

            Self { watcher, root, events, errors }
        }

        fn path(&self, relative: impl AsRef<Path>) -> PathBuf {
            self.root.path().join(relative)
        }

        fn create_dir_all(&self, relative: impl AsRef<Path>) -> PathBuf {
            let path = self.path(relative);
            fs::create_dir_all(&path).unwrap();
            path
        }

        fn write(&self, relative: impl AsRef<Path>, contents: &str) -> PathBuf {
            let path = self.path(relative);
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).unwrap();
            }
            fs::write(&path, contents).unwrap();
            path
        }

        fn remove_file(&self, relative: impl AsRef<Path>) {
            fs::remove_file(self.path(relative)).unwrap();
        }

        fn remove_dir_all(&self, relative: impl AsRef<Path>) {
            fs::remove_dir_all(self.path(relative)).unwrap();
        }

        fn rename(&self, from: impl AsRef<Path>, to: impl AsRef<Path>) {
            let from = self.path(from);
            let to = self.path(to);
            if let Some(parent) = to.parent() {
                fs::create_dir_all(parent).unwrap();
            }
            fs::rename(from, to).unwrap();
        }

        fn watch(&mut self, relative_paths: &[&str]) {
            let paths = relative_paths.iter().map(|path| self.path(*path)).collect::<Vec<_>>();
            self.watcher.update_watched_paths(paths).unwrap();
            self.settle();
            self.drain_events();
            self.assert_no_errors();
        }

        fn send_raw(&mut self, events: Vec<(PathBuf, FileChangeKind)>) {
            self.watcher.event_sink().send(Ok(events)).unwrap();
        }

        fn settle(&self) {
            std::thread::sleep(WATCHER_SETTLE_DELAY);
        }

        fn drain_events(&self) -> Vec<WatchEvent> {
            let mut events = Vec::new();
            while let Ok(event) = self.events.try_recv() {
                events.push(event);
            }
            events
        }

        fn drain_errors(&self) -> Vec<notify::Error> {
            let mut errors = Vec::new();
            while let Ok(error) = self.errors.try_recv() {
                errors.push(error);
            }
            errors
        }

        fn assert_no_errors(&self) {
            let errors = self.drain_errors();
            assert!(errors.is_empty(), "unexpected watcher errors: {errors:?}");
        }

        fn expect_event(&self, path: &Path, kind: FileChangeKind) {
            let expected = WatchEvent { path: path.to_path_buf(), kind };
            let mut seen = Vec::new();

            loop {
                self.assert_no_errors();

                match self.events.recv_timeout(EVENT_TIMEOUT) {
                    Ok(event) if event == expected => return,
                    Ok(event) => seen.push(event),
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        panic!("timed out waiting for {expected:?}; saw {seen:?}")
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => {
                        panic!("watcher event channel disconnected while waiting for {expected:?}")
                    }
                }
            }
        }

        fn expect_quiet(&self) {
            match self.events.recv_timeout(QUIET_TIMEOUT) {
                Ok(event) => panic!("unexpected event during quiet period: {event:?}"),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    panic!("watcher event channel disconnected while waiting for quiet period")
                }
            }

            self.assert_no_errors();
        }
    }

    /// A backend that never reports a change, see `rescan_delay` of `notify::RecommendedWatcher`.
    struct DeafWatcher;

    impl FileWatcherImpl for DeafWatcher {
        type Error = notify::Error;

        fn watch(&mut self, _path: &Path) -> Result<(), Self::Error> {
            Ok(())
        }

        fn unwatch(&mut self, _path: &Path) -> Result<(), Self::Error> {
            Ok(())
        }

        fn worker_stopped_error() -> Self::Error {
            notify::Error::generic("file watcher worker thread stopped")
        }

        fn is_transient_watch_error(_err: &Self::Error) -> bool {
            false
        }

        fn needs_direct_file_watches() -> bool {
            false
        }
    }

    #[test]
    fn rescan_reports_what_the_backend_misses() {
        let root = tempfile::Builder::new().prefix("slint-file-watcher-").tempdir().unwrap();
        let watched = root.path().join("main.slint");
        let mut state = WorkerState::default();
        let rescan = |state: &mut WorkerState| {
            let mut events = Vec::new();
            state.rescan(&mut DeafWatcher, &mut |event| events.push(event)).unwrap();
            events
        };

        let mut events = Vec::new();
        state
            .update_watched_paths(
                &mut DeafWatcher,
                HashSet::from([watched.clone()]),
                &mut |event| events.push(event),
            )
            .unwrap();
        assert_eq!(events, []);
        assert!(state.watches_changed, "a watch change must schedule a rescan");

        fs::write(&watched, "created").unwrap();
        assert_eq!(
            rescan(&mut state),
            [WatchEvent { path: watched.clone(), kind: FileChangeKind::Created }]
        );

        fs::write(&watched, "changed, and longer").unwrap();
        assert_eq!(
            rescan(&mut state),
            [WatchEvent { path: watched.clone(), kind: FileChangeKind::Changed }]
        );

        // A new sibling changes the modification time of the directory, not of the watched file.
        fs::write(root.path().join("sibling.slint"), "sibling").unwrap();
        assert_eq!(rescan(&mut state), []);
    }

    #[test]
    fn reports_changed_for_existing_watched_file() {
        let mut ctx = TestContext::new();
        let watched = ctx.write("ui/main.slint", "first");

        ctx.watch(&["ui/main.slint"]);
        ctx.write("ui/main.slint", "second");

        ctx.expect_event(&watched, FileChangeKind::Changed);
    }

    #[test]
    fn passthrough_can_emit_unwatched_paths() {
        let mut ctx = TestContext::new_with_passthrough(true);
        let unwatched = ctx.path("ui/unwatched.slint");

        ctx.send_raw(vec![(unwatched.clone(), FileChangeKind::Changed)]);

        ctx.expect_event(&unwatched, FileChangeKind::Changed);
        ctx.expect_quiet();
    }

    #[test]
    fn passthrough_works_without_watched_paths() {
        let mut ctx = TestContext::new_with_passthrough(true);
        let unwatched = ctx.path("ui/unwatched.slint");

        ctx.send_raw(vec![(unwatched.clone(), FileChangeKind::Created)]);

        ctx.expect_event(&unwatched, FileChangeKind::Created);
        ctx.expect_quiet();
    }

    #[test]
    fn passthrough_does_not_leak_without_opt_in() {
        let mut ctx = TestContext::new();
        let unwatched = ctx.path("ui/unwatched.slint");

        ctx.send_raw(vec![(unwatched, FileChangeKind::Changed)]);

        ctx.expect_quiet();
    }

    #[test]
    fn passthrough_still_reconciles_watched_paths() {
        let mut ctx = TestContext::new_with_passthrough(true);
        let watched = ctx.path("ui/missing.slint");

        ctx.create_dir_all("ui");
        let sibling = ctx.write("ui/sibling.slint", "first");
        ctx.watch(&["ui/missing.slint"]);
        ctx.write("ui/missing.slint", "created later");
        ctx.expect_event(&watched, FileChangeKind::Created);

        ctx.send_raw(vec![(sibling.clone(), FileChangeKind::Changed)]);
        ctx.expect_event(&sibling, FileChangeKind::Changed);
        ctx.settle();

        for event in ctx.drain_events() {
            assert_eq!(
                event,
                WatchEvent { path: watched.clone(), kind: FileChangeKind::Changed },
                "unexpected trailing event after reconcile",
            );
        }
    }

    #[test]
    fn passthrough_does_not_duplicate_watched_events() {
        let mut ctx = TestContext::new_with_passthrough(true);
        let watched = ctx.write("ui/main.slint", "first");

        ctx.watch(&["ui/main.slint"]);
        ctx.remove_file("ui/main.slint");
        ctx.send_raw(vec![(watched.clone(), FileChangeKind::Deleted)]);

        ctx.expect_event(&watched, FileChangeKind::Deleted);
        let folder_path = ctx.path("ui");

        ctx.settle();
        // On some platforms, removing a file creates a file change event on the folder (e.g. on macOS)
        // Only allow this, but no other event to occur
        for event in ctx.drain_events() {
            assert_eq!(
                event,
                WatchEvent { path: folder_path.clone(), kind: FileChangeKind::Changed },
            )
        }
        ctx.expect_quiet();
    }

    #[test]
    fn reports_deleted_and_created_for_existing_watched_file() {
        let mut ctx = TestContext::new();
        let watched = ctx.write("ui/main.slint", "first");

        ctx.watch(&["ui/main.slint"]);
        ctx.remove_file("ui/main.slint");
        ctx.expect_event(&watched, FileChangeKind::Deleted);

        ctx.write("ui/main.slint", "second");
        ctx.expect_event(&watched, FileChangeKind::Created);
    }

    #[test]
    fn reports_deleted_when_watched_file_is_renamed_away() {
        let mut ctx = TestContext::new();
        let watched = ctx.write("ui/main.slint", "first");

        ctx.watch(&["ui/main.slint"]);
        ctx.rename("ui/main.slint", "ui/renamed.slint");

        ctx.expect_event(&watched, FileChangeKind::Deleted);
    }

    #[test]
    fn reports_created_when_file_is_renamed_into_watched_path() {
        let mut ctx = TestContext::new();
        let watched = ctx.path("ui/main.slint");

        ctx.create_dir_all("ui");
        ctx.write("ui/temp.slint", "temporary");
        ctx.watch(&["ui/main.slint"]);
        ctx.drain_events();

        ctx.rename("ui/temp.slint", "ui/main.slint");

        ctx.expect_event(&watched, FileChangeKind::Created);
    }

    #[test]
    fn reports_changed_when_watched_file_is_replaced_by_rename() {
        let mut ctx = TestContext::new();
        let watched = ctx.write("ui/main.slint", "first");

        ctx.watch(&["ui/main.slint"]);
        for contents in ["second", "third"] {
            ctx.write("ui/main.slint.tmp", contents);
            ctx.rename("ui/main.slint.tmp", "ui/main.slint");
            ctx.expect_event(&watched, FileChangeKind::Changed);
            ctx.settle();
            ctx.drain_events();
        }

        ctx.write("ui/main.slint", "in place");
        ctx.expect_event(&watched, FileChangeKind::Changed);
    }

    #[test]
    fn keeps_watching_after_watched_file_is_renamed_away_and_rewritten() {
        let mut ctx = TestContext::new();
        let watched = ctx.write("ui/main.slint", "first");

        ctx.watch(&["ui/main.slint"]);
        ctx.rename("ui/main.slint", "ui/main.slint~");
        ctx.write("ui/main.slint", "second");
        ctx.settle();
        ctx.drain_events();

        ctx.write("ui/main.slint", "in place");
        ctx.expect_event(&watched, FileChangeKind::Changed);
    }

    // ReadDirectoryChangesW doesn't report the rename of the watched directory itself
    #[cfg(not(target_os = "windows"))]
    #[test]
    fn stops_following_directory_renamed_away() {
        let mut ctx = TestContext::new();
        let watched = ctx.write("ui/main.slint", "first");

        ctx.watch(&["ui/main.slint"]);
        ctx.rename("ui", "ui-old");
        ctx.expect_event(&watched, FileChangeKind::Deleted);

        ctx.write("ui/main.slint", "second");
        ctx.expect_event(&watched, FileChangeKind::Created);
        ctx.settle();
        ctx.drain_events();

        ctx.write("ui-old/main.slint", "moved");
        ctx.expect_quiet();
    }

    #[test]
    fn ignores_changes_to_unwatched_sibling_files() {
        let mut ctx = TestContext::new();
        ctx.write("ui/main.slint", "main");
        ctx.write("ui/sibling.slint", "sibling");

        ctx.watch(&["ui/main.slint"]);
        ctx.write("ui/sibling.slint", "sibling changed");

        ctx.expect_quiet();
    }

    #[test]
    fn reports_created_for_missing_file_when_parent_directory_exists() {
        let mut ctx = TestContext::new();
        let watched = ctx.path("ui/missing.slint");

        ctx.create_dir_all("ui");
        ctx.watch(&["ui/missing.slint"]);
        ctx.write("ui/missing.slint", "created later");

        ctx.expect_event(&watched, FileChangeKind::Created);
    }

    #[test]
    fn reports_created_for_missing_file_when_intermediate_directory_is_created_later() {
        let mut ctx = TestContext::new();
        let watched = ctx.path("ui/generated/missing.slint");

        ctx.create_dir_all("ui");
        ctx.watch(&["ui/generated/missing.slint"]);
        ctx.write("ui/generated/missing.slint", "created with parent later");

        ctx.expect_event(&watched, FileChangeKind::Created);
    }

    #[test]
    fn reports_created_for_missing_file_when_directory_chain_is_created_later() {
        let mut ctx = TestContext::new();
        let watched = ctx.path("ui/generated/deep/missing.slint");

        ctx.watch(&["ui/generated/deep/missing.slint"]);
        ctx.write("ui/generated/deep/missing.slint", "created with full chain later");

        ctx.expect_event(&watched, FileChangeKind::Created);
    }

    #[test]
    fn refreshing_watch_set_stops_forwarding_old_paths() {
        let mut ctx = TestContext::new();
        let first = ctx.write("ui/first.slint", "first");
        let second = ctx.write("ui/second.slint", "first");

        ctx.watch(&["ui/first.slint"]);
        ctx.write("ui/first.slint", "first updated");
        ctx.expect_event(&first, FileChangeKind::Changed);
        ctx.drain_events();

        ctx.watch(&["ui/second.slint"]);
        ctx.write("ui/first.slint", "should now be ignored");
        ctx.expect_quiet();

        ctx.write("ui/second.slint", "second updated");
        ctx.expect_event(&second, FileChangeKind::Changed);
    }

    #[test]
    fn refreshing_after_probe_directory_is_removed_recovers_cleanly() {
        let mut ctx = TestContext::new();
        ctx.write("test.slint", "export component Test { }");
        let watched_nested = ctx.write("thing/thing.slint", "export component Thing { }");

        ctx.watch(&["test.slint", "thing/thing.slint"]);
        ctx.remove_dir_all("thing");
        ctx.settle();
        ctx.expect_event(&watched_nested, FileChangeKind::Deleted);
        ctx.drain_events();
        ctx.assert_no_errors();

        ctx.watch(&["test.slint", "thing/thing.slint"]);

        ctx.write("thing/thing.slint", "export component Thing { in property<string> x; }");
        ctx.expect_event(&watched_nested, FileChangeKind::Created);
    }

    #[test]
    fn removing_watched_directory_does_not_report_spurious_errors() {
        let mut ctx = TestContext::new();
        let watched = ctx.write("project/src/main.slint", "export component App { }");

        ctx.watch(&["project/src/main.slint"]);
        ctx.remove_dir_all("project");
        ctx.expect_event(&watched, FileChangeKind::Deleted);
        ctx.settle();
        ctx.assert_no_errors();
    }
}
