// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

//! Prepare the runtime component and its matching source model for the editor.
use super::{
    Compiled, LoadBehavior, PREVIEW_STATE, PreviewFutureState, SourceCodeCache, cached_source,
    is_current_project_generation, load_compile_source, load_preview, resource_url_mapper, ui,
};
use i_slint_compiler::{EmbedResourcesKind, diagnostics, source_path::SourcePath};
use i_slint_editor_preview::document_cache::{OpenImportCallback, SourceFileVersionMap};
use i_slint_live_preview::protocol::{PreviewComponent, PreviewConfig, SourceFileVersion};
use lsp_types::Url;
use slint::PlatformError;
use std::{cell::RefCell, collections::HashSet, rc::Rc, sync::Arc};

fn current_project_root() -> Option<SourcePath> {
    PREVIEW_STATE.with_borrow(|state| state.current_project_root.as_ref().map(SourcePath::from_url))
}

#[derive(Clone)]
struct PreviewBuild {
    parsed_sources: i_slint_compiler::typeloader::ParsedSources,
    config: PreviewConfig,
    path: SourcePath,
    version: SourceFileVersion,
    project_root: Option<SourcePath>,
    style: String,
    component: Option<String>,
}

impl PreviewBuild {
    fn compiler(
        &self,
        loader: OpenImportCallback,
    ) -> (slint_interpreter::Compiler, Rc<RefCell<SourceFileVersionMap>>) {
        let mut builder = slint_interpreter::Compiler::default();

        let cc = builder.compiler_configuration(i_slint_core::InternalToken);
        i_slint_editor_preview::document_cache::configure_preview(cc, self.component.clone());
        cc.parsed_sources = Some(self.parsed_sources.clone());
        cc.resource_url_mapper = resource_url_mapper();
        cc.embed_resources = EmbedResourcesKind::ListAllResources;
        cc.debug_hooks = true;

        let (open_file_fallback, source_file_versions) =
            i_slint_editor_preview::document_cache::document_cache_parts_setup(
                cc,
                Some(loader),
                i_slint_editor_preview::document_cache::SourceFileVersionMap::from([(
                    self.path.clone(),
                    self.version,
                )]),
            );

        tracing::debug!(path = %self.path, "Preview: compiling source");
        let mut overrides = self.config.overrides.clone();
        overrides.debug_info = Some(true);
        if !self.style.is_empty() {
            overrides.style = Some(self.style.clone());
        }
        builder.set_overrides(overrides, i_slint_core::InternalToken);
        builder.set_project_root(self.project_root.clone(), i_slint_core::InternalToken);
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
        (builder, source_file_versions)
    }

    /// Let pending input and redraws run between batches of imported documents.
    fn analysis_checkpoint() -> i_slint_compiler::typeloader::AnalysisCheckpoint {
        use std::task::Poll;
        use std::time::{Duration, Instant};
        #[derive(Copy, Clone)]
        enum Slice {
            Fresh,
            Running(Instant),
            Waiting,
        }
        let slice = Rc::new(std::cell::Cell::new(Slice::Fresh));
        Rc::new(move |cx| {
            match slice.get() {
                Slice::Fresh => {
                    slice.set(Slice::Running(Instant::now()));
                    return Poll::Ready(());
                }
                Slice::Running(start) if start.elapsed() < Duration::from_millis(4) => {
                    return Poll::Ready(());
                }
                Slice::Waiting => return Poll::Pending,
                Slice::Running(_) => {}
            }
            slice.set(Slice::Waiting);
            let slice = slice.clone();
            let waker = cx.waker().clone();
            slint::Timer::single_shot(Duration::from_millis(1), move || {
                slice.set(Slice::Fresh);
                waker.wake();
            });
            Poll::Pending
        })
    }

    fn from_snapshot(
        &self,
        sources: Arc<SourceCodeCache>,
        reads: Rc<RefCell<HashSet<Url>>>,
    ) -> (slint_interpreter::Compiler, Rc<RefCell<SourceFileVersionMap>>) {
        self.compiler(Rc::new(move |path| {
            let result = path
                .to_url()
                .ok_or_else(|| std::io::Error::other("Expected a source URL"))
                .and_then(|url| {
                    reads.as_ref().borrow_mut().insert(url.clone());
                    cached_source(&sources, &url)
                        .map(|entry| (entry.version, entry.code.to_string()))
                });
            Box::pin(async move { Some(result) })
        }))
    }
}

fn preview_output(
    result: slint_interpreter::CompilationResult,
    raw_type_loader: Option<i_slint_compiler::typeloader::TypeLoader>,
    named_component: bool,
) -> (Vec<diagnostics::Diagnostic>, Option<Compiled>, bool) {
    let compiled = result.components().next().zip(raw_type_loader).map(|(definition, mut raw)| {
        // Trial edits in the published model must not evict real project sources.
        raw.compiler_config.parsed_sources = None;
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
    (diagnostics, compiled, no_component)
}

#[cfg(test)]
pub(super) async fn parse_source(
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
    let named_component = component.is_some();
    let request = PreviewBuild {
        parsed_sources: PREVIEW_STATE.with_borrow(|state| state.parsed_sources.clone()),
        config,
        path: path.clone(),
        version,
        project_root: current_project_root(),
        style,
        component,
    };
    let loader: OpenImportCallback = Rc::new(file_loader_fallback);
    let (builder, source_file_versions) = request.compiler(loader.clone());
    let open_file_fallback = Some(loader);
    let (result, raw_type_loader) = builder
        .build_with_raw_type_loader(
            source_code,
            path,
            slint_interpreter::AnimationMode::Static,
            i_slint_core::InternalToken,
        )
        .await;
    let (diagnostics, compiled, no_component) =
        preview_output(result, raw_type_loader, named_component);
    (diagnostics, compiled, open_file_fallback, source_file_versions, no_component)
}

pub(super) struct PreviewCompilation {
    pub diagnostics: Vec<diagnostics::Diagnostic>,
    pub compiled: Option<Compiled>,
    pub open_import_callback: Option<OpenImportCallback>,
    pub source_file_versions: Rc<RefCell<SourceFileVersionMap>>,
    pub no_component: bool,
}

pub(super) async fn compile(
    component: &PreviewComponent,
    behavior: LoadBehavior,
    project_generation: u64,
    config: PreviewConfig,
    style: String,
    path: SourcePath,
    version: SourceFileVersion,
    source: Option<String>,
    inputs: &Rc<RefCell<SourceCodeCache>>,
) -> Result<Option<PreviewCompilation>, PlatformError> {
    let named_component = component.component.is_some();
    let compile_inputs = Rc::downgrade(inputs);
    let request = PreviewBuild {
        parsed_sources: PREVIEW_STATE.with_borrow(|state| state.parsed_sources.clone()),
        config,
        path: path.clone(),
        version,
        project_root: current_project_root(),
        style,
        component: component.component.clone(),
    };
    let loader: OpenImportCallback = Rc::new(move |path| {
        let inputs = compile_inputs.upgrade();
        Box::pin(async move { Some(load_compile_source(&path, inputs.as_deref())) })
    });
    let (builder, source_file_versions) = request.compiler(loader.clone());
    let open_import_callback = Some(loader);
    let mut output = None;
    if !cfg!(target_arch = "wasm32") && resource_url_mapper().is_none() {
        let (sources, revision) = PREVIEW_STATE
            .with_borrow(|state| (Arc::new(state.source_code.clone()), state.input_revision));
        let build_sources = sources.clone();
        let build_request = request.clone();
        let build_source = source.clone();
        let (sender, receiver) = tokio::sync::oneshot::channel();
        std::thread::Builder::new()
            .name("slint-editor-compiler".into())
            .spawn(move || {
                let reads = Rc::new(RefCell::new(HashSet::new()));
                let (builder, versions) = build_request.from_snapshot(build_sources, reads.clone());
                let result = i_slint_compiler::poll_ready(builder.build_preview(
                    build_source,
                    build_request.path,
                    i_slint_core::InternalToken,
                ));
                let _ = sender.send((result.into_send(), reads.take(), versions.take()));
            })
            .map_err(|e| PlatformError::Other(e.to_string()))?;
        let superseded = || {
            if !is_current_project_generation(project_generation) {
                return true;
            }
            let (changed, queued) = PREVIEW_STATE.with_borrow(|state| {
                (
                    state.input_revision != revision,
                    state.loading_state == PreviewFutureState::NeedsReload,
                )
            });
            if changed && !queued {
                load_preview(component.clone(), behavior);
            }
            changed || queued
        };
        let worker = async {
            let (sent, reads, versions) =
                receiver.await.map_err(|e| PlatformError::Other(e.to_string()))?;
            Ok::<_, PlatformError>((
                slint_interpreter::CompilationResult::from(sent),
                reads,
                versions,
            ))
        };
        let model_reads = Rc::new(RefCell::new(HashSet::new()));
        let (analyzer, model_versions) =
            request.from_snapshot(sources.clone(), model_reads.clone());
        let model = analyzer.analyze_for_preview(
            source.clone(),
            path.clone(),
            PreviewBuild::analysis_checkpoint(),
            i_slint_core::InternalToken,
        );
        futures_util::pin_mut!(model, worker);
        // Both views of the snapshot can be prepared in parallel. Invalid or superseded
        // compilations need no editing model.
        let ((result, reads, versions), raw) =
            match futures_util::future::select(worker, model).await {
                futures_util::future::Either::Left((completed, model)) => {
                    let completed = completed?;
                    if superseded() {
                        return Ok(None);
                    }
                    let raw =
                        if completed.0.components().next().is_some() { model.await } else { None };
                    (completed, raw)
                }
                futures_util::future::Either::Right((raw, worker)) => (worker.await?, raw),
            };
        if superseded() {
            return Ok(None);
        }
        PREVIEW_STATE.with_borrow_mut(|state| state.dependencies.extend(reads.iter().cloned()));
        // Local file moves may change import resolution between the two traversals.
        let consistent = result.components().next().is_none()
            || (raw.is_some() && model_reads.take() == reads && model_versions.take() == versions);
        tracing::debug!(consistent, "Preview: prepared runtime and editing model");
        if consistent {
            inputs.as_ref().borrow_mut().extend(
                reads.iter().filter_map(|url| Some((url.clone(), sources.get(url)?.clone()))),
            );
            *source_file_versions.as_ref().borrow_mut() = versions;
            output = Some((result, raw));
        }
    }
    let (result, raw_type_loader) = match output {
        Some(output) => output,
        None => {
            builder
                .build_with_raw_type_loader(
                    source,
                    path,
                    slint_interpreter::AnimationMode::Static,
                    i_slint_core::InternalToken,
                )
                .await
        }
    };
    let (diagnostics, compiled, no_component) =
        preview_output(result, raw_type_loader, named_component);

    Ok(Some(PreviewCompilation {
        diagnostics,
        compiled,
        open_import_callback,
        source_file_versions,
        no_component,
    }))
}
