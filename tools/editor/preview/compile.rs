// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

//! Keep the runtime definition and its editing model together.

mod model;
pub(super) use model::Model;

use super::{PREVIEW_STATE, SourceCodeCache, load_compile_source, resource_url_mapper, ui};
use i_slint_compiler::{EmbedResourcesKind, diagnostics, source_path::SourcePath};
use i_slint_core::InternalToken;
use i_slint_editor_preview::{
    ByteFormat, DocumentCache,
    document_cache::{self, OpenImportCallback, SourceFileVersionMap},
};
use i_slint_live_preview::protocol::{PreviewConfig, SourceFileVersion};
use lsp_types::Url;
use slint_interpreter::{AnimationMode, CompilationResult, Compiler, ComponentDefinition};
use std::{
    cell::RefCell,
    collections::HashSet,
    rc::Rc,
    sync::{Arc, mpsc},
};
use tokio::sync::oneshot;

#[derive(Clone)]
pub(super) struct Catalog {
    pub components: Arc<[super::ComponentInformation]>,
    pub reads: HashSet<Url>,
}

pub(super) struct Compiled {
    pub definition: ComponentDefinition,
    pub model: Model,
    pub assets: Vec<SourcePath>,
    pub resolved_style: String,
    /// The files other than Slint documents that the compilation read.
    pub resources: HashSet<Url>,
}

pub(super) struct Compilation {
    pub diagnostics: Vec<diagnostics::Diagnostic>,
    pub compiled: Option<Compiled>,
    pub versions: SourceFileVersionMap,
    pub no_component: bool,
    pub reads: HashSet<Url>,
}

struct BuildInfo {
    versions: SourceFileVersionMap,
    resolved_style: String,
    resources: HashSet<Url>,
    assets: Vec<SourcePath>,
    named_component: bool,
}

impl BuildInfo {
    fn finish(self, result: CompilationResult, model: Option<Model>) -> Compilation {
        let compiled = result.components().next().zip(model).map(|(definition, model)| Compiled {
            definition,
            model,
            assets: self.assets,
            resolved_style: self.resolved_style,
            resources: self.resources,
        });
        let diagnostics = result.diagnostics().collect::<Vec<_>>();
        let no_component = !self.named_component
            && compiled.is_none()
            && ui::diagnostics::has_only_no_component_error(&diagnostics);
        Compilation {
            diagnostics,
            compiled,
            versions: self.versions,
            no_component,
            reads: HashSet::new(),
        }
    }
}

#[derive(Clone)]
pub(super) struct Build {
    config: PreviewConfig,
    path: SourcePath,
    version: SourceFileVersion,
    source: Option<String>,
    component: Option<String>,
    project_root: Option<SourcePath>,
}

impl Build {
    pub fn new(
        mut config: PreviewConfig,
        path: SourcePath,
        version: SourceFileVersion,
        source: Option<String>,
        style: String,
        component: Option<String>,
    ) -> Self {
        if !style.is_empty() {
            config.overrides.style = Some(style);
        }
        let project_root = PREVIEW_STATE
            .with_borrow(|state| state.current_project_root.as_ref().map(SourcePath::from_url));
        Self { config, path, version, source, component, project_root }
    }

    pub async fn run(self, inputs: &Rc<RefCell<SourceCodeCache>>) -> Compilation {
        // A resource mapper can capture UI state. An uncached root needs the live loader.
        if !cfg!(any(test, target_arch = "wasm32"))
            && resource_url_mapper().is_none()
            && self.source.is_some()
        {
            let sources = PREVIEW_STATE.with_borrow(|state| Arc::new(state.source_code.clone()));
            match self.clone().on_worker(sources.clone()).await {
                Ok((mut compilation, reads)) => {
                    inputs.borrow_mut().extend(
                        reads
                            .iter()
                            .filter_map(|url| Some((url.clone(), sources.get(url)?.clone()))),
                    );
                    compilation.reads = reads;
                    return compilation;
                }
                Err(error) => tracing::warn!(%error, "Preview compiler worker unavailable"),
            }
        }
        let inputs = Rc::downgrade(inputs);
        self.local(Rc::new(move |path| {
            let inputs = inputs.upgrade();
            Box::pin(async move { Some(load_compile_source(&path, inputs.as_deref())) })
        }))
        .await
    }

    async fn local(self, loader: OpenImportCallback) -> Compilation {
        let (result, cache, info) = self.compile(loader).await;
        info.finish(result, cache.map(|cache| Model::local(Rc::new(cache))))
    }

    async fn on_worker(
        self,
        sources: Arc<SourceCodeCache>,
    ) -> std::io::Result<(Compilation, HashSet<Url>)> {
        let (send, receive) = oneshot::channel();
        let (jobs, requests) = mpsc::channel::<model::Job>();
        std::thread::Builder::new().name("slint-editor-compiler".into()).spawn(move || {
            let reads = Rc::new(RefCell::new(HashSet::new()));
            let loader = snapshot_loader(sources.clone(), reads.clone());
            let (result, cache, info) = i_slint_compiler::poll_ready(self.compile(loader));
            let snapshot =
                cache.as_ref().map(|cache| model::Snapshot::new(cache, info.versions.clone()));
            if send.send((result.into_send(), snapshot, info, reads.take())).is_err() {
                return;
            }
            let Some(mut cache) = cache else { return };
            for job in &requests {
                match job {
                    model::Job::Query(query) => query(&cache),
                    model::Job::Catalog(send) => {
                        let mut replies = vec![send];
                        // Selection and the inspector can query compiled documents between files.
                        super::load_project_sources(&mut cache, &sources, |cache| {
                            for job in requests.try_iter() {
                                match job {
                                    model::Job::Query(query) => query(cache),
                                    model::Job::Catalog(send) => replies.push(send),
                                }
                            }
                        });
                        let components = super::collect_components(&cache).into();
                        let catalog = Catalog { components, reads: reads.take() };
                        for reply in replies {
                            let _ = reply.send(catalog.clone());
                        }
                    }
                }
            }
        })?;
        let (result, snapshot, info, reads) = receive.await.map_err(std::io::Error::other)?;
        let model = snapshot.map(|snapshot| Model::worker(snapshot, jobs));
        Ok((info.finish(result.into(), model), reads))
    }

    async fn compile(
        self,
        loader: OpenImportCallback,
    ) -> (CompilationResult, Option<DocumentCache>, BuildInfo) {
        let mut compiler = Compiler::default();
        let config = compiler.compiler_configuration(InternalToken);
        document_cache::configure_preview(config, self.component.clone());
        config.resource_url_mapper = resource_url_mapper();
        config.embed_resources = EmbedResourcesKind::ListAllResources;
        config.debug_hooks = true;
        let (loader, versions) = document_cache::document_cache_parts_setup(
            config,
            Some(loader),
            SourceFileVersionMap::from([(self.path.clone(), self.version)]),
        );
        let load_import = config.open_import_callback.clone().unwrap();
        // Returning None for a missing manifest lets the compiler read it from disk.
        compiler.set_project_file_loader(
            Rc::new(move |path| {
                let contents = load_import(path);
                Box::pin(async move {
                    Some(contents.await.unwrap_or_else(|| Err(std::io::ErrorKind::NotFound.into())))
                })
            }),
            InternalToken,
        );
        compiler.set_overrides(self.config.overrides, InternalToken);
        compiler.set_project_root(self.project_root, InternalToken);

        tracing::debug!(path = %self.path, "Preview: compiling source");
        let (result, raw) = compiler
            .build_with_raw_type_loader(
                self.source,
                self.path,
                AnimationMode::Static,
                InternalToken,
            )
            .await;
        let format = if self.config.format_utf8 { ByteFormat::Utf8 } else { ByteFormat::Utf16 };
        let mut info = BuildInfo {
            versions: versions.borrow().clone(),
            resolved_style: String::new(),
            resources: HashSet::new(),
            assets: Vec::new(),
            named_component: self.component.is_some(),
        };
        let cache = raw.map(|raw| {
            info.resources = result
                .watch_paths(InternalToken)
                .iter()
                .filter(|path| raw.get_document(path).is_none())
                .filter_map(|path| path.to_url())
                .collect();
            info.resolved_style = raw.resolved_style.clone();
            for document in raw.all_documents() {
                info.assets.extend(
                    document
                        .referenced_file_resources
                        .borrow()
                        .iter()
                        .chain(document.custom_fonts.iter().map(|(path, _)| path))
                        .filter(|path| !path.is_builtin())
                        .cloned(),
                );
            }
            DocumentCache::new_from_raw_parts(raw, loader, versions, format)
        });
        (result, cache, info)
    }
}

fn snapshot_loader(
    sources: Arc<SourceCodeCache>,
    reads: Rc<RefCell<HashSet<Url>>>,
) -> OpenImportCallback {
    Rc::new(move |path| {
        let result = path
            .to_url()
            .ok_or_else(|| std::io::Error::other("Expected a source URL"))
            .and_then(|url| {
                reads.borrow_mut().insert(url.clone());
                let source = super::cached_source(&sources, &url)?;
                Ok((source.version, source.code.to_string()))
            });
        Box::pin(async move { Some(result) })
    })
}

#[cfg(test)]
pub(super) async fn parse_source(
    path: SourcePath,
    version: SourceFileVersion,
    source: Option<String>,
    style: String,
    component: Option<String>,
    loader: impl Fn(
        SourcePath,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Option<std::io::Result<(SourceFileVersion, String)>>>>,
    > + 'static,
) -> Compilation {
    let config = PreviewConfig { format_utf8: true, ..Default::default() };
    Build::new(config, path, version, source, style, component).local(Rc::new(loader)).await
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[tokio::test(flavor = "current_thread")]
async fn worker_keeps_the_compiled_source_model() {
    // The UI can traverse the same syntax that the compiler used without owning the editable graph.
    use super::SourceCodeCacheEntry;
    use i_slint_compiler::object_tree::ElementLocation;

    let path = i_slint_editor_preview::test::main_test_file_name();
    let dep = path.parent().join("dep.slint").unwrap();
    let url = dep.to_url().unwrap();
    let code = "export component Dependency inherits Rectangle {}";
    let extra = path.parent().join("extra.slint").unwrap();
    let sources = SourceCodeCache::from([
        (url.clone(), SourceCodeCacheEntry { version: Some(5), code: code.into() }),
        (
            extra.to_url().unwrap(),
            SourceCodeCacheEntry { version: Some(7), code: "export component Extra {}".into() },
        ),
    ]);
    let build = Build::new(
        PreviewConfig::default(),
        path.clone(),
        Some(3),
        Some(r#"import { Dependency } from "dep.slint"; export component Main inherits Window { Dependency {} }"#.into()),
        "fluent".into(),
        None,
    );
    let (compilation, reads) = build.on_worker(Arc::new(sources)).await.unwrap();
    let compiled = compilation.compiled.expect("preview compiled");
    assert_eq!(compiled.definition.name(), "Main");
    assert_eq!(compilation.versions[&path], Some(3));
    assert_eq!(compilation.versions[&dep], Some(5));
    assert!(reads.contains(&url));

    let model = compiled.model;
    let (thread, location) = model.query(move |cache| {
        let root = cache.component(&url, None).unwrap();
        (std::thread::current().id(), ElementLocation::of(&root.node.as_ref().unwrap().Element()))
    });
    assert_ne!(thread, std::thread::current().id());
    assert_eq!(model.request(|_| std::thread::current().id()).await.unwrap(), thread);
    assert_eq!(model.element_syntax(&location).unwrap().source_file.source(), Some(code));
    assert!(model.document_syntax(&extra).is_none());
    let catalog = model.request_catalog().unwrap().await.unwrap();
    assert!(catalog.components.iter().any(|component| component.name == "Extra"));
    assert!(!compilation.versions.contains_key(&extra));
    assert!(model.document_syntax(&extra).is_some());
    assert_eq!(model.document_version(&extra.to_url().unwrap()), Some(7));
}
