// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

//! Compile a preview and pair it with the source model used by the inspector and outline.

mod worker;
pub(super) use worker::ModelWorker;

use super::{
    Compiled, LoadBehavior, PREVIEW_STATE, PreviewFutureState, SourceCodeCache, cached_source,
    is_current_project_generation, load_compile_source, load_preview, resource_url_mapper, ui,
};
use i_slint_compiler::{
    EmbedResourcesKind, diagnostics,
    source_path::SourcePath,
    typeloader::{ParsedSources, TypeLoader},
};
use i_slint_core::InternalToken;
use i_slint_editor_preview::{
    ByteFormat,
    document_cache::{OpenImportCallback, SourceFileVersionMap},
};
use i_slint_live_preview::protocol::{PreviewComponent, PreviewConfig, SourceFileVersion};
use lsp_types::Url;
use slint_interpreter::{AnimationMode, CompilationResult, Compiler};
use std::{cell::RefCell, collections::HashSet, rc::Rc, sync::Arc};

pub(super) struct PreviewCompilation {
    pub diagnostics: Vec<diagnostics::Diagnostic>,
    pub compiled: Option<Compiled>,
    pub open_import_callback: Option<OpenImportCallback>,
    pub source_file_versions: Rc<RefCell<SourceFileVersionMap>>,
    pub no_component: bool,
    pub format: ByteFormat,
}

pub(super) async fn compile(
    component: &PreviewComponent,
    behavior: LoadBehavior,
    project_generation: u64,
    config: PreviewConfig,
    style: String,
    inputs: &Rc<RefCell<SourceCodeCache>>,
) -> Option<PreviewCompilation> {
    let path = SourcePath::from_url(&component.url);
    let (version, source) = match load_compile_source(&path, Some(inputs)) {
        Ok((version, source)) => (version, Some(source)),
        Err(error) => {
            tracing::debug!(url = %component.url, %error, "Preview source unavailable");
            (None, None)
        }
    };
    let build =
        PreviewBuild::new(config, path, version, source, style, component.component.clone());
    let weak_inputs = Rc::downgrade(inputs);
    let loader: OpenImportCallback = Rc::new(move |path| {
        let inputs = weak_inputs.upgrade();
        Box::pin(async move { Some(load_compile_source(&path, inputs.as_deref())) })
    });

    // A resource mapper can capture UI state. An uncached root needs the live loader.
    if cfg!(target_arch = "wasm32") || resource_url_mapper().is_some() || build.source.is_none() {
        return Some(build.build_locally(loader).await);
    }

    let (sources, revision) = PREVIEW_STATE
        .with_borrow(|state| (Arc::new(state.source_code.clone()), state.input_revision));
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

    let response = worker::start(build.clone(), sources.clone(), revision).await;
    if superseded() {
        return None;
    }
    let worker::WorkerOutput { result, reads, versions, worker } = match response {
        Ok(output) => output,
        Err(error) => {
            tracing::warn!(%error, "Preview compiler worker unavailable");
            return Some(build.build_locally(loader).await);
        }
    };
    let result = CompilationResult::from(result);
    let mut model = None;
    if result.components().next().is_some() {
        model = build.editing_model(sources.clone(), &reads, &versions).await;
        if superseded() {
            return None;
        }
        if model.is_none() {
            return Some(build.build_locally(loader).await);
        }
    }

    inputs
        .borrow_mut()
        .extend(reads.iter().filter_map(|url| Some((url.clone(), sources.get(url)?.clone()))));
    PREVIEW_STATE.with_borrow_mut(|state| state.dependencies.extend(reads));
    Some(build.finish(result, model, Some(worker), loader, Rc::new(RefCell::new(versions))))
}

#[derive(Clone)]
struct PreviewBuild {
    parsed_sources: ParsedSources,
    config: PreviewConfig,
    path: SourcePath,
    version: SourceFileVersion,
    source: Option<String>,
    project_root: Option<SourcePath>,
    style: String,
    component: Option<String>,
}

impl PreviewBuild {
    fn new(
        config: PreviewConfig,
        path: SourcePath,
        version: SourceFileVersion,
        source: Option<String>,
        style: String,
        component: Option<String>,
    ) -> Self {
        PREVIEW_STATE.with_borrow(|state| Self {
            parsed_sources: state.parsed_sources.clone(),
            project_root: state.current_project_root.as_ref().map(SourcePath::from_url),
            config,
            path,
            version,
            source,
            style,
            component,
        })
    }

    fn format(&self) -> ByteFormat {
        if self.config.format_utf8 { ByteFormat::Utf8 } else { ByteFormat::Utf16 }
    }

    async fn build_locally(&self, loader: OpenImportCallback) -> PreviewCompilation {
        let (compiler, versions) = self.compiler(loader.clone());
        let (result, model) = self.build(&compiler).await;
        self.finish(result, model, None, loader, versions)
    }

    async fn build(&self, compiler: &Compiler) -> (CompilationResult, Option<TypeLoader>) {
        let (result, mut model) = compiler
            .build_with_raw_type_loader(
                self.source.clone(),
                self.path.clone(),
                AnimationMode::Static,
                InternalToken,
            )
            .await;
        if let Some(model) = &mut model {
            // Trial edits must not evict real project sources from the shared parse cache.
            model.compiler_config.parsed_sources = None;
        }
        (result, model)
    }

    async fn editing_model(
        &self,
        sources: Arc<SourceCodeCache>,
        worker_reads: &HashSet<Url>,
        worker_versions: &SourceFileVersionMap,
    ) -> Option<TypeLoader> {
        // The UI needs its own Rc graph. Reuse syntax parsed on the worker.
        let reads = Rc::new(RefCell::new(HashSet::new()));
        let (compiler, versions) = self.compiler_for_snapshot(sources, reads.clone());
        let model = compiler
            .analyze_for_preview(
                self.source.clone(),
                self.path.clone(),
                Self::analysis_checkpoint(),
                InternalToken,
            )
            .await?;
        // A file move can change import resolution between the two traversals.
        (&reads.take() == worker_reads && &versions.take() == worker_versions).then_some(model)
    }

    fn finish(
        &self,
        result: CompilationResult,
        model: Option<TypeLoader>,
        worker: Option<ModelWorker>,
        loader: OpenImportCallback,
        source_file_versions: Rc<RefCell<SourceFileVersionMap>>,
    ) -> PreviewCompilation {
        let compiled =
            result.components().next().zip(model).map(|(definition, raw_type_loader)| {
                let resources = result
                    .watch_paths(InternalToken)
                    .iter()
                    .filter(|path| raw_type_loader.get_document(path).is_none())
                    .filter_map(|path| path.to_url())
                    .collect();
                Compiled { definition, raw_type_loader, resources, worker }
            });
        let diagnostics = result.diagnostics().collect::<Vec<_>>();
        let no_component = self.component.is_none()
            && compiled.is_none()
            && ui::diagnostics::has_only_no_component_error(&diagnostics);
        PreviewCompilation {
            diagnostics,
            compiled,
            open_import_callback: Some(loader),
            source_file_versions,
            no_component,
            format: self.format(),
        }
    }

    fn compiler(
        &self,
        loader: OpenImportCallback,
    ) -> (Compiler, Rc<RefCell<SourceFileVersionMap>>) {
        let mut compiler = Compiler::default();
        let configuration = compiler.compiler_configuration(InternalToken);
        i_slint_editor_preview::document_cache::configure_preview(
            configuration,
            self.component.clone(),
        );
        configuration.parsed_sources = Some(self.parsed_sources.clone());
        configuration.resource_url_mapper = resource_url_mapper();
        configuration.embed_resources = EmbedResourcesKind::ListAllResources;
        configuration.debug_hooks = true;
        let (_, versions) = i_slint_editor_preview::document_cache::document_cache_parts_setup(
            configuration,
            Some(loader),
            SourceFileVersionMap::from([(self.path.clone(), self.version)]),
        );
        let load_import = configuration.open_import_callback.clone().unwrap();
        // Returning None for a missing manifest would let the preview read from disk.
        compiler.set_project_file_loader(
            Rc::new(move |path| {
                let contents = load_import(path);
                Box::pin(async move {
                    Some(contents.await.unwrap_or_else(|| Err(std::io::ErrorKind::NotFound.into())))
                })
            }),
            InternalToken,
        );
        let mut overrides = self.config.overrides.clone();
        overrides.debug_info = Some(true);
        if !self.style.is_empty() {
            overrides.style = Some(self.style.clone());
        }
        compiler.set_overrides(overrides, InternalToken);
        compiler.set_project_root(self.project_root.clone(), InternalToken);
        (compiler, versions)
    }

    // The UI owns the Rc-based editing model. Yield between imports so input and redraws can run.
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
        Rc::new(move |context| {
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
            let waker = context.waker().clone();
            slint::Timer::single_shot(Duration::from_millis(1), move || {
                slice.set(Slice::Fresh);
                waker.wake();
            });
            Poll::Pending
        })
    }

    fn compiler_for_snapshot(
        &self,
        sources: Arc<SourceCodeCache>,
        reads: Rc<RefCell<HashSet<Url>>>,
    ) -> (Compiler, Rc<RefCell<SourceFileVersionMap>>) {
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

#[cfg(test)]
pub(super) async fn parse_source(
    path: SourcePath,
    version: SourceFileVersion,
    source: Option<String>,
    style: String,
    component: Option<String>,
    loader: OpenImportCallback,
) -> PreviewCompilation {
    PreviewBuild::new(PreviewConfig::default(), path, version, source, style, component)
        .build_locally(loader)
        .await
}
