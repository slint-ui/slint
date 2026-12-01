// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

//! This is an internal module that contains the [`LiveReloadingComponent`] struct.

use crate::file_watcher::FileWatcher;
use core::cell::RefCell;
use core::task::Waker;
use i_slint_core::api::{ComponentHandle, PlatformError};
use slint_interpreter::{SetCallbackError, SetPropertyError};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

//re-export for the generated code:
pub use i_slint_compiler::project_file::Overrides;
pub use i_slint_core::InternalToken;
pub use slint_interpreter::{Compiler, ComponentInstance, DefaultTranslationContext, Value};

/// Builds the [`Compiler`] the worker thread compiles with. A `Compiler` is not
/// `Send`, so the worker is given something to build one with rather than one to
/// move.
type CompilerFactory = Box<dyn FnOnce() -> Compiler + Send>;

/// This struct is used to compile and instantiate a component from a .slint file on disk.
/// The file is watched for changes and the component is recompiled and instantiated
pub struct LiveReloadingComponent {
    // because new_cyclic cannot return error, we need to initialize the instance after
    instance: Option<ComponentInstance>,
    // Kept so the FFI can return a stable reference; the window is reused across reloads.
    window_adapter: Option<Rc<dyn i_slint_core::window::WindowAdapter>>,
    watcher: Arc<Mutex<Watcher>>,
    file_name: PathBuf,
    component_name: Option<String>,
    properties: RefCell<HashMap<String, Value>>,
    callbacks: RefCell<HashMap<String, Rc<dyn Fn(&[Value]) -> Value + 'static>>>,
    post_reload_hook: Option<Box<dyn Fn(&ComponentInstance)>>,
    error_hook: Box<dyn Fn(String)>,
    warned_properties: RefCell<HashSet<String>>,
    extra_watch_paths: Vec<PathBuf>,
}

impl LiveReloadingComponent {
    /// Compile and instantiate a component from the specified .slint file and
    /// component, and watch the file for changes.
    ///
    /// Every compilation, this first one included, runs on a background thread, so
    /// that only the instantiation happens on the current (event-loop) thread. That
    /// thread builds its [`Compiler`] from `compiler_factory`.
    pub fn new(
        compiler_factory: impl FnOnce() -> Compiler + Send + 'static,
        file_name: PathBuf,
        component_name: Option<String>,
    ) -> Result<Rc<RefCell<Self>>, PlatformError> {
        Self::new_impl(compiler_factory, file_name, component_name, None)
    }

    /// Like [`Self::new`], but the component uses `context` instead of the thread's.
    pub fn new_with_context(
        compiler_factory: impl FnOnce() -> Compiler + Send + 'static,
        file_name: PathBuf,
        component_name: Option<String>,
        context: i_slint_core::SlintContext,
    ) -> Result<Rc<RefCell<Self>>, PlatformError> {
        Self::new_impl(compiler_factory, file_name, component_name, Some(context))
    }

    fn new_impl(
        compiler_factory: impl FnOnce() -> Compiler + Send + 'static,
        file_name: PathBuf,
        component_name: Option<String>,
        context: Option<i_slint_core::SlintContext>,
    ) -> Result<Rc<RefCell<Self>>, PlatformError> {
        let (compile_request, compile_rx) = std::sync::mpsc::channel();
        let watcher_file_name = file_name.clone();
        // Designs come over the network instead of from the files, see `listen`
        let listen_address = std::env::var("SLINT_LIVE_PREVIEW_LISTEN").ok();
        let watch_files = listen_address.is_none();
        let self_rc = Rc::<RefCell<Self>>::new_cyclic(move |self_weak| {
            RefCell::new(Self {
                instance: None,
                window_adapter: None,
                watcher: Watcher::new(self_weak.clone(), compile_request, watch_files),
                file_name,
                component_name,
                properties: Default::default(),
                callbacks: Default::default(),
                post_reload_hook: None,
                error_hook: Box::new(|error| panic!("{error}")),
                warned_properties: Default::default(),
                extra_watch_paths: Vec::new(),
            })
        });

        let mut self_mut = self_rc.borrow_mut();
        // The worker owns the only compiler, so it builds this first version too and
        // this thread waits for it.
        let first_build = Watcher::spawn_compile_worker(
            &self_mut.watcher,
            compile_rx,
            Box::new(compiler_factory),
            watcher_file_name,
        );
        let result: slint_interpreter::CompilationResult = first_build
            .recv()
            .map_err(|_| -> PlatformError { "The compile thread stopped".into() })?
            .into();
        self_mut.update_watched_paths(&result);
        result.print_diagnostics();
        if result.has_errors() {
            return Err(format!("Could not compile {}", self_mut.file_name.display()).into());
        }
        let definition = self_mut.find_component(&result).ok_or_else(|| -> PlatformError {
            format!("No component found in {}", self_mut.file_name.display()).into()
        })?;
        let instance = match context {
            Some(context) => definition.create_with_context(context)?,
            None => definition.create()?,
        };
        self_mut.window_adapter =
            Some(i_slint_core::window::WindowInner::from_pub(instance.window()).window_adapter());
        self_mut.instance = Some(instance);
        if let Some(address) = listen_address {
            listen::spawn(
                address,
                Arc::downgrade(&self_mut.watcher),
                self_mut.component_name.clone(),
            );
        }
        drop(self_mut);
        Ok(self_rc)
    }

    /// Swap in a new instance from a result the compile worker produced, or one that
    /// arrived over the network. Return the replaced instance, or why there's none.
    fn apply_reload(
        &mut self,
        result: slint_interpreter::CompilationResult,
    ) -> Result<ComponentInstance, String> {
        self.update_watched_paths(&result);
        result.print_diagnostics();
        if result.has_errors() {
            return Err("The design has errors".into());
        }

        let definition = self.find_component(&result).ok_or_else(|| {
            format!("Component {} not found", self.component_name.as_deref().unwrap_or("<default>"))
        })?;
        let instance = definition
            .create_with_existing_window(self.instance().window())
            .map_err(|e| format!("Error while creating the component: {e}"))?;
        self.warned_properties.get_mut().clear();
        Ok(self.instance.replace(instance).expect("always set after Self is created"))
    }

    fn find_component(
        &self,
        result: &slint_interpreter::CompilationResult,
    ) -> Option<slint_interpreter::ComponentDefinition> {
        match &self.component_name {
            Some(name) => result.component(name),
            None => result.components().next(),
        }
    }

    /// Tell the file watcher which files to watch: the .slint file, the files
    /// it imports (from the compilation result), and any extra data files.
    fn update_watched_paths(&self, result: &slint_interpreter::CompilationResult) {
        Watcher::update_watched_paths(
            &self.watcher,
            std::iter::once(self.file_name.clone())
                .chain(
                    result
                        .watch_paths(i_slint_core::InternalToken)
                        .iter()
                        .filter_map(i_slint_compiler::source_path::SourcePath::as_native_path)
                        .map(std::path::Path::to_path_buf),
                )
                .chain(self.extra_watch_paths.iter().cloned()),
        );
    }

    /// Reload the properties and callbacks after a reload()
    pub fn reload_properties_and_callbacks(&self) {
        for (name, value) in self.properties.borrow().iter() {
            if let Err(error) = self.write_property(name, value.clone()) {
                self.warn_about_property(name, || {
                    format!("Cannot restore property '{name}': {error}")
                });
            }
        }
        for (name, callback) in self.callbacks.borrow_mut().iter() {
            let callback = callback.clone();
            let result = if let Some((global, prop)) = name.split_once('.') {
                self.instance().set_global_callback(global, prop, move |args| callback(args))
            } else {
                self.instance().set_callback(name, move |args| callback(args))
            };
            if let Err(e) = result {
                (self.error_hook)(format!("Cannot set callback {name}: {e}"));
            }
        }

        eprintln!(
            "Reloaded component {} from {}",
            self.component_name.as_deref().unwrap_or("<default>"),
            self.file_name.display()
        );
    }

    /// Set a hook that runs after each successful reload, receiving the new instance.
    pub fn set_post_reload_hook(&mut self, hook: impl Fn(&ComponentInstance) + 'static) {
        self.post_reload_hook = Some(Box::new(hook));
    }

    /// Set a hook to receive failures when restoring state on reload or accessing Rust properties.
    /// The default hook panics.
    pub fn set_error_hook(&mut self, hook: impl Fn(String) + 'static) {
        self.error_hook = Box::new(hook);
    }

    fn warn_about_property(&self, name: &str, message: impl FnOnce() -> String) {
        {
            let mut warned_properties = self.warned_properties.borrow_mut();
            if warned_properties.contains(name) {
                return;
            }
            warned_properties.insert(name.into());
        }
        (self.error_hook)(message());
    }

    /// Set extra file paths to watch in addition to the .slint file and its imports.
    pub fn set_extra_watch_paths(&mut self, paths: Vec<PathBuf>) {
        self.extra_watch_paths = paths;
    }

    /// Return the instance
    pub fn instance(&self) -> &ComponentInstance {
        self.instance.as_ref().expect("always set after Self is created from Rc::new_cyclic")
    }

    fn write_property(&self, name: &str, value: Value) -> Result<(), SetPropertyError> {
        if let Some((global, property)) = name.split_once('.') {
            self.instance().set_global_property(global, property, value)
        } else {
            self.instance().set_property(name, value)
        }
    }

    /// Store a generated Rust setter's value even when the current UI can't accept it.
    pub fn set_rust_property(&self, name: &str, value: Value) {
        if let Err(error) = self.write_property(name, value.clone()) {
            self.warn_about_property(name, || {
                format!(
                    "Could not set '{name}': {error}. Keeping the Rust value for a later reload."
                )
            });
        }
        self.properties.borrow_mut().insert(name.into(), value);
    }

    /// Read a property using the type of the generated Rust getter.
    pub fn get_rust_property<T, Error>(
        &self,
        name: &str,
        convert: impl Fn(Value) -> Result<T, Error>,
        default: impl FnOnce() -> T,
    ) -> T {
        let value = if let Some((global, property)) = name.split_once('.') {
            self.instance().get_global_property(global, property).ok()
        } else {
            self.instance().get_property(name).ok()
        };
        if let Some(value) = value.and_then(|value| convert(value).ok()) {
            return value;
        }
        let cached = self.properties.borrow().get(name).cloned();
        if let Some(value) = cached.and_then(|value| convert(value).ok()) {
            self.warn_about_property(name, || format!(
                "Could not read '{name}' with the compiled Rust type. Returning the cached Rust value."
            ));
            return value;
        }
        self.warn_about_property(name, || {
            format!(
                "Could not read '{name}' with the compiled Rust type. Returning its default value."
            )
        });
        default()
    }

    /// Set a property and remember its value for when the component is reloaded
    pub fn set_property(&self, name: &str, value: Value) {
        self.try_set_property(name, value)
            .unwrap_or_else(|e| panic!("Cannot set property {name}: {e}"))
    }

    /// Like [`Self::set_property`], but returns the error instead of panicking.
    pub fn try_set_property(&self, name: &str, value: Value) -> Result<(), SetPropertyError> {
        self.instance().set_property(name, value.clone())?;
        self.properties.borrow_mut().insert(name.into(), value);
        Ok(())
    }

    /// Forward to get_property
    pub fn get_property(&self, name: &str) -> Value {
        self.instance()
            .get_property(name)
            .unwrap_or_else(|e| panic!("Cannot get property {name}: {e}"))
    }

    /// Forward to invoke
    pub fn invoke(&self, name: &str, args: &[Value]) -> Value {
        self.instance()
            .invoke(name, args)
            .unwrap_or_else(|e| panic!("Cannot invoke callback {name}: {e}"))
    }

    /// Forward to set_callback
    pub fn set_callback(&self, name: &str, callback: Rc<dyn Fn(&[Value]) -> Value + 'static>) {
        self.try_set_callback(name, callback)
            .unwrap_or_else(|e| panic!("Cannot set callback {name}: {e}"));
    }

    /// Like [`Self::set_callback`], but returns the error instead of panicking.
    pub fn try_set_callback(
        &self,
        name: &str,
        callback: Rc<dyn Fn(&[Value]) -> Value + 'static>,
    ) -> Result<(), SetCallbackError> {
        let handler = callback.clone();
        self.instance().set_callback(name, move |args| handler(args))?;
        self.callbacks.borrow_mut().insert(name.into(), callback);
        Ok(())
    }

    /// forward to set_global_property
    pub fn set_global_property(&self, global_name: &str, name: &str, value: Value) {
        self.try_set_global_property(global_name, name, value)
            .unwrap_or_else(|e| panic!("Cannot set property {global_name}::{name}: {e}"))
    }

    /// Like [`Self::set_global_property`], but returns the error instead of panicking.
    pub fn try_set_global_property(
        &self,
        global_name: &str,
        name: &str,
        value: Value,
    ) -> Result<(), SetPropertyError> {
        self.instance().set_global_property(global_name, name, value.clone())?;
        self.properties.borrow_mut().insert(format!("{global_name}.{name}"), value);
        Ok(())
    }

    /// forward to get_global_property
    pub fn get_global_property(&self, global_name: &str, name: &str) -> Value {
        self.instance()
            .get_global_property(global_name, name)
            .unwrap_or_else(|e| panic!("Cannot get property {global_name}::{name}: {e}"))
    }

    /// Forward to invoke_global
    pub fn invoke_global(&self, global_name: &str, name: &str, args: &[Value]) -> Value {
        self.instance()
            .invoke_global(global_name, name, args)
            .unwrap_or_else(|e| panic!("Cannot invoke callback {global_name}::{name}: {e}"))
    }

    /// Forward to set_global_callback
    pub fn set_global_callback(
        &self,
        global_name: &str,
        name: &str,
        callback: Rc<dyn Fn(&[Value]) -> Value + 'static>,
    ) {
        self.try_set_global_callback(global_name, name, callback)
            .unwrap_or_else(|e| panic!("Cannot set callback {global_name}::{name}: {e}"));
    }

    /// Like [`Self::set_global_callback`], but returns the error instead of panicking.
    pub fn try_set_global_callback(
        &self,
        global_name: &str,
        name: &str,
        callback: Rc<dyn Fn(&[Value]) -> Value + 'static>,
    ) -> Result<(), SetCallbackError> {
        let handler = callback.clone();
        self.instance().set_global_callback(global_name, name, move |args| handler(args))?;
        self.callbacks.borrow_mut().insert(format!("{global_name}.{name}"), callback);
        Ok(())
    }
}

struct Watcher {
    // (wouldn't need to be an option if new_cyclic() could return errors)
    watcher: Option<FileWatcher>,
    /// Set while the event-loop future is parked, for the worker to wake it.
    waker: Option<Waker>,
    /// Where a compile request (the generation counter) is sent to the worker.
    compile_request: std::sync::mpsc::Sender<u64>,
    /// The result of the latest background compilation, or the latest design that
    /// arrived over the network, waiting to be applied on the event-loop thread.
    pending_result: Option<slint_interpreter::SendableCompilationResult>,
    /// Where to tell whether `pending_result` could be shown, for a design that
    /// arrived over the network.
    pending_reply: Option<std::sync::mpsc::Sender<Result<(), String>>>,
    /// Bumped on every detected change so the worker can coalesce bursts of
    /// file events into a single compilation of the latest state.
    generation: u64,
}

impl Watcher {
    fn new(
        component_weak: std::rc::Weak<RefCell<LiveReloadingComponent>>,
        compile_request: std::sync::mpsc::Sender<u64>,
        watch_files: bool,
    ) -> Arc<Mutex<Self>> {
        let arc = Arc::new(Mutex::new(Self {
            waker: None,
            watcher: None,
            compile_request,
            pending_result: None,
            pending_reply: None,
            generation: 0,
        }));

        let watcher_weak = Arc::downgrade(&arc);
        let result = slint_interpreter::spawn_local(std::future::poll_fn(move |cx| {
            let (Some(instance), Some(watcher)) =
                (component_weak.upgrade(), watcher_weak.upgrade())
            else {
                // When the instance is dropped, we can stop this future
                return std::task::Poll::Ready(());
            };
            let (reload, reply) = {
                let mut locked = watcher.lock().unwrap();
                locked.waker = Some(cx.waker().clone());
                (locked.pending_result.take(), locked.pending_reply.take())
            };
            // Dropped once the borrow ends, as dropping it can run code that reaches `instance`.
            let replaced = reload.map(|result| instance.borrow_mut().apply_reload(result.into()));
            let outcome = match &replaced {
                Some(Ok(_)) => {
                    let borrowed = instance.borrow();
                    borrowed.reload_properties_and_callbacks();
                    if let Some(hook) = &borrowed.post_reload_hook {
                        hook(borrowed.instance());
                    }
                    Ok(())
                }
                Some(Err(error)) => {
                    eprintln!("{error}");
                    Err(error.clone())
                }
                None => Err("Nothing to show".into()),
            };
            if let Some(reply) = reply {
                let _ = reply.send(outcome);
            }
            std::task::Poll::Pending
        }));

        // no event loop, no need to start a watcher
        if result.is_err() || !watch_files {
            return arc;
        }

        let watcher_weak = Arc::downgrade(&arc);
        arc.lock().unwrap().watcher = FileWatcher::start(
            move |_event| {
                let Some(watcher) = watcher_weak.upgrade() else { return };
                let mut locked = watcher.lock().unwrap();
                locked.generation += 1;
                let _ = locked.compile_request.send(locked.generation);
            },
            move |err| eprintln!("Warning: file watcher error: {err}"),
        )
        .ok();
        arc
    }

    /// Spawn the background thread that owns the [`Compiler`]. It builds the file
    /// once, on the returned channel, and then recompiles it on request, leaving
    /// each result for the event-loop thread to instantiate.
    fn spawn_compile_worker(
        arc: &Arc<Mutex<Self>>,
        rx: std::sync::mpsc::Receiver<u64>,
        compiler_factory: CompilerFactory,
        file_name: PathBuf,
    ) -> std::sync::mpsc::Receiver<slint_interpreter::SendableCompilationResult> {
        let (first_build, first_build_rx) = std::sync::mpsc::channel();
        let watcher_weak = Arc::downgrade(arc);
        std::thread::Builder::new()
            .name("slint-live-preview-compiler".into())
            .spawn(move || {
                let mut compiler = compiler_factory();
                compiler
                    .set_embed_resources(i_slint_compiler::EmbedResourcesKind::ListAllResources);
                if first_build
                    .send(
                        i_slint_compiler::poll_ready(compiler.build_from_path(&file_name))
                            .into_send(),
                    )
                    .is_err()
                {
                    return;
                }
                while let Ok(mut generation) = rx.recv() {
                    std::thread::sleep(crate::REBUILD_DEBOUNCE);
                    while let Ok(g) = rx.try_recv() {
                        generation = g;
                    }
                    let result = i_slint_compiler::poll_ready(compiler.build_from_path(&file_name))
                        .into_send();
                    let Some(watcher) = watcher_weak.upgrade() else { return };
                    let mut locked = watcher.lock().unwrap();
                    // A newer change arrived while compiling; the next request is fresher
                    if locked.generation != generation {
                        continue;
                    }
                    locked.pending_result = Some(result);
                    if let Some(waker) = locked.waker.take() {
                        drop(locked);
                        waker.wake();
                    }
                }
            })
            .expect("failed to spawn the live-preview compile thread");
        first_build_rx
    }

    fn update_watched_paths<I>(self_: &Mutex<Self>, paths: I)
    where
        I: IntoIterator<Item = PathBuf>,
    {
        let mut locked = self_.lock().unwrap();
        let Some(mut watcher) = locked.watcher.take() else { return };
        drop(locked);
        if let Err(err) = watcher.update_watched_paths(paths) {
            eprintln!("Warning: error while updating file watcher paths: {err:?}");
        }
        self_.lock().unwrap().watcher = Some(watcher);
    }
}

#[cfg(feature = "ffi")]
mod ffi {
    use super::*;
    use core::ffi::c_void;
    use i_slint_core::window::WindowAdapter;
    use i_slint_core::{SharedString, SharedVector, slice::Slice};
    type LiveReloadingComponentInner = RefCell<LiveReloadingComponent>;

    #[unsafe(no_mangle)]
    /// LibraryPath is an array of string that have in the form `lib=...`
    pub extern "C" fn slint_live_preview_new(
        file_name: Slice<u8>,
        component_name: Slice<u8>,
        include_paths: &SharedVector<SharedString>,
        library_paths: &SharedVector<SharedString>,
        style: Slice<u8>,
        translation_domain: Slice<u8>,
        no_default_translation_context: bool,
        bundled_translations_path: Slice<u8>,
        edition: Slice<u8>,
        debug_info: bool,
    ) -> *const LiveReloadingComponentInner {
        // Owned, so that the worker thread can build a Compiler of its own from them
        let include_paths: Vec<PathBuf> =
            include_paths.iter().map(|path| PathBuf::from(path.as_str())).collect();
        let library_paths: HashMap<String, PathBuf> = library_paths
            .iter()
            .map(|path| path.as_str().split_once('=').expect("library path must have an '='"))
            .map(|(lib, path)| (lib.into(), PathBuf::from(path)))
            .collect();
        let style = (!style.is_empty()).then(|| std::str::from_utf8(&style).unwrap().to_string());
        let translation_domain = (!translation_domain.is_empty())
            .then(|| std::str::from_utf8(&translation_domain).unwrap().to_string());
        let bundled_translations_path = (!bundled_translations_path.is_empty())
            .then(|| PathBuf::from(std::str::from_utf8(&bundled_translations_path).unwrap()));
        let edition = (!edition.is_empty()).then(|| {
            let edition: i_slint_compiler::project_file::SlintEdition =
                std::str::from_utf8(&edition).unwrap().parse().unwrap();
            (edition.major, edition.minor)
        });

        let compiler_factory = move || {
            let mut compiler = Compiler::default();
            compiler.set_overrides(
                Overrides { debug_info: debug_info.then_some(true), ..Default::default() },
                InternalToken,
            );
            compiler.set_include_paths(include_paths.clone());
            compiler.set_library_paths(library_paths.clone());
            if let Some(style) = &style {
                compiler.set_style(style.clone());
            }
            if let Some(edition) = edition {
                compiler.set_edition(edition);
            }
            if let Some(translation_domain) = &translation_domain {
                compiler.set_translation_domain(translation_domain.clone());
            }
            if no_default_translation_context {
                compiler.set_default_translation_context(DefaultTranslationContext::None);
            }
            if let Some(bundled_translations_path) = &bundled_translations_path {
                compiler.set_bundled_translations_path(bundled_translations_path.clone());
            }
            compiler
        };
        Rc::into_raw(
            LiveReloadingComponent::new(
                compiler_factory,
                std::path::PathBuf::from(std::str::from_utf8(&file_name).unwrap()),
                Some(std::str::from_utf8(&component_name).unwrap().into()),
            )
            .expect("Creating the component failed"),
        )
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn slint_live_preview_clone(
        component: *const LiveReloadingComponentInner,
    ) {
        unsafe { Rc::increment_strong_count(component) };
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn slint_live_preview_drop(
        component: *const LiveReloadingComponentInner,
    ) {
        unsafe { Rc::decrement_strong_count(component) };
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn slint_live_preview_set_property(
        component: &LiveReloadingComponentInner,
        property: Slice<u8>,
        value: &Value,
    ) {
        let property = std::str::from_utf8(&property).unwrap();
        if let Some((global, prop)) = property.split_once('.') {
            component.borrow_mut().set_global_property(global, prop, value.clone());
        } else {
            component.borrow_mut().set_property(property, value.clone());
        }
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn slint_live_preview_get_property(
        component: &LiveReloadingComponentInner,
        property: Slice<u8>,
    ) -> *mut Value {
        let property = std::str::from_utf8(&property).unwrap();
        let val = if let Some((global, prop)) = property.split_once('.') {
            component.borrow().get_global_property(global, prop)
        } else {
            component.borrow().get_property(property)
        };
        Box::into_raw(Box::new(val))
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn slint_live_preview_invoke(
        component: &LiveReloadingComponentInner,
        callback: Slice<u8>,
        args: Slice<Box<Value>>,
    ) -> *mut Value {
        let callback = std::str::from_utf8(&callback).unwrap();
        let args = args.iter().map(|vb| vb.as_ref().clone()).collect::<Vec<_>>();
        let val = if let Some((global, prop)) = callback.split_once('.') {
            component.borrow().invoke_global(global, prop, &args)
        } else {
            component.borrow().invoke(callback, &args)
        };
        Box::into_raw(Box::new(val))
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn slint_live_preview_set_callback(
        component: &LiveReloadingComponentInner,
        callback: Slice<u8>,
        callback_handler: extern "C" fn(
            user_data: *mut c_void,
            arg: Slice<Box<Value>>,
        ) -> Box<Value>,
        user_data: *mut c_void,
        drop_user_data: Option<extern "C" fn(*mut c_void)>,
    ) {
        let ud = unsafe {
            slint_interpreter::ffi::CallbackUserData::new(
                user_data,
                drop_user_data,
                callback_handler,
            )
        };
        let handler = Rc::new(move |args: &[Value]| ud.call(args));
        let callback = std::str::from_utf8(&callback).unwrap();
        if let Some((global, prop)) = callback.split_once('.') {
            component.borrow_mut().set_global_callback(global, prop, handler);
        } else {
            component.borrow_mut().set_callback(callback, handler);
        }
    }

    /// Return a borrowed pointer to the component's window adapter (valid while the component lives).
    #[unsafe(no_mangle)]
    pub extern "C" fn slint_live_preview_window(
        component: &LiveReloadingComponentInner,
    ) -> *const i_slint_core::window::ffi::WindowAdapterRcOpaque {
        assert_eq!(
            core::mem::size_of::<Rc<dyn WindowAdapter>>(),
            core::mem::size_of::<i_slint_core::window::ffi::WindowAdapterRcOpaque>()
        );
        let borrow = component.borrow();
        let adapter = borrow.window_adapter.as_ref().unwrap();
        (adapter as *const Rc<dyn WindowAdapter>).cast()
    }
}

/// Receives designs that a host compiled and pushes over TCP, instead of compiling the files,
/// when `SLINT_LIVE_PREVIEW_LISTEN` holds the address to listen on, such as `127.0.0.1:7777`.
///
/// The host speaks the [`crate::serial`] protocol, see [`crate::push`], and must be built from
/// the same Slint version. Anyone who can connect can change the UI: listen on a loopback
/// address, and reach it through an SSH tunnel or a container's published port.
mod listen {
    use super::Watcher;
    use crate::SLINT_VERSION;
    use crate::serial::{
        DeviceEvent, DeviceMessage, DeviceSession, PROTOCOL_VERSION, encode_frame,
    };
    use i_slint_compiler::llr::serialize::{self, PreRenderedResource};
    use std::collections::HashMap;
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::sync::{Mutex, Weak};
    use std::time::Duration;

    /// The biggest unit or resource that a host may send.
    const MAX_BLOB_LEN: usize = 256 << 20;

    /// How long the app may take to show a design, after it arrived.
    const SHOW_TIMEOUT: Duration = Duration::from_secs(30);

    pub(super) fn spawn(address: String, watcher: Weak<Mutex<Watcher>>, component: Option<String>) {
        let listener = match TcpListener::bind(&address) {
            Ok(listener) => listener,
            Err(err) => {
                eprintln!("Warning: Live preview: cannot listen on {address}: {err}");
                return;
            }
        };
        eprintln!("Live preview: waiting for designs on {address}");
        std::thread::Builder::new()
            .name("slint-live-preview-listener".into())
            .spawn(move || {
                for stream in listener.incoming() {
                    if watcher.upgrade().is_none() {
                        return;
                    }
                    let Ok(stream) = stream else { continue };
                    let peer = stream.peer_addr().map_or_else(|_| "?".into(), |a| a.to_string());
                    eprintln!("Live preview: {peer} connected");
                    match serve(stream, &watcher, component.as_deref()) {
                        Ok(()) => eprintln!("Live preview: {peer} disconnected"),
                        Err(err) => eprintln!("Live preview: lost {peer}: {err}"),
                    }
                }
            })
            .expect("failed to spawn the live-preview listener thread");
    }

    /// Talks to one host until it disconnects.
    fn serve(
        mut stream: TcpStream,
        watcher: &Weak<Mutex<Watcher>>,
        component: Option<&str>,
    ) -> std::io::Result<()> {
        let _ = stream.set_nodelay(true);
        let mut session = DeviceSession::new(MAX_BLOB_LEN);
        // The serialized resources, by key: like the host expects, those of the last design
        // that it showed, and those it sent since
        let mut resources = HashMap::new();
        let mut buffer = vec![0u8; 64 * 1024];
        loop {
            let len = stream.read(&mut buffer)?;
            if len == 0 {
                return Ok(());
            }
            let mut events = Vec::new();
            session.push(&buffer[..len], |event| events.push(event));
            // A later `Show` supersedes an earlier one, and the host waits for the last
            let last_show =
                events.iter().rposition(|event| matches!(event, DeviceEvent::Show { .. }));
            for (index, event) in events.into_iter().enumerate() {
                let reply = match event {
                    DeviceEvent::Show { .. } if Some(index) != last_show => None,
                    DeviceEvent::Hello => Some(DeviceMessage::Ready {
                        boot: false,
                        protocol: PROTOCOL_VERSION,
                        slint_version: SLINT_VERSION.into(),
                        format: serialize::FORMAT,
                        board: board_name(),
                        scale_factor: 1.,
                    }),
                    DeviceEvent::Resource { key, data } => {
                        resources.insert(key, data);
                        None
                    }
                    DeviceEvent::Show { id, component: shown, unit, resources: listed } => {
                        let result = if let Some(expected) = component.filter(|c| *c != shown) {
                            Err(format!("This app shows {expected}, not {shown}"))
                        } else {
                            embedded_files(&resources, &listed).and_then(|files| {
                                match session.blob(unit) {
                                    Some(unit) => show(unit, files, watcher),
                                    None => Err("The design went missing".into()),
                                }
                            })
                        };
                        resources.retain(|key, _| listed.contains(key));
                        Some(match result {
                            Ok(()) => DeviceMessage::Loaded { id, heap_free: 0 },
                            Err(message) => DeviceMessage::Error { id: Some(id), message },
                        })
                    }
                    DeviceEvent::Clear => None,
                    DeviceEvent::Error(message) => Some(DeviceMessage::Error { id: None, message }),
                };
                if let Some(reply) = reply {
                    stream.write_all(&encode_frame(&reply))?;
                }
            }
        }
    }

    /// The files that the design embeds, such as images and fonts, from the `resources` with
    /// the keys `listed`, in the order that the design refers to them.
    fn embedded_files(
        resources: &HashMap<u64, Vec<u8>>,
        listed: &[u64],
    ) -> Result<Vec<Option<Vec<u8>>>, String> {
        listed
            .iter()
            .map(|key| {
                let data = resources.get(key).ok_or("A file of the design went missing")?;
                match serialize::resource_from_bytes(data) {
                    Ok(Some(PreRenderedResource::File(data))) => Ok(Some(data)),
                    Ok(None) => Ok(None),
                    Ok(Some(_)) => Err("The design has pre-rendered images or fonts, which only a microcontroller viewer shows: embed the files instead".into()),
                    Err(err) => Err(format!("Cannot read a file of the design: {err}")),
                }
            })
            .collect()
    }

    /// Hands the serialized `unit` with its embedded `files` to the event loop, and waits
    /// until it shows it or fails to.
    fn show(
        unit: &[u8],
        files: Vec<Option<Vec<u8>>>,
        watcher: &Weak<Mutex<Watcher>>,
    ) -> Result<(), String> {
        let unit = serialize::from_bytes(unit).map_err(|err| {
            format!("Cannot read the design ({err}): the app needs the exact same Slint version as the host")
        })?;
        let result = slint_interpreter::SendableCompilationResult::from_compilation_unit(
            unit,
            i_slint_core::InternalToken,
        )
        .with_embedded_files(files, i_slint_core::InternalToken);
        let (reply, outcome) = std::sync::mpsc::channel();
        let watcher = watcher.upgrade().ok_or("The app is closing")?;
        let mut locked = watcher.lock().unwrap();
        locked.pending_result = Some(result);
        locked.pending_reply = Some(reply);
        let waker = locked.waker.take();
        drop(locked);
        drop(watcher);
        if let Some(waker) = waker {
            waker.wake();
        }
        outcome
            .recv_timeout(SHOW_TIMEOUT)
            .map_err(|_| "The app didn't show the design".to_string())?
    }

    /// The app, as the host lists it: the name of its executable.
    fn board_name() -> String {
        std::env::current_exe()
            .ok()
            .and_then(|path| path.file_stem().map(|name| name.to_string_lossy().into_owned()))
            .unwrap_or_else(|| "Slint app".into())
    }
}
