// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

//! Keep the runtime definition and its editing model together.

use super::{PREVIEW_STATE, resource_url_mapper, ui};
use i_slint_compiler::{EmbedResourcesKind, diagnostics, source_path::SourcePath};
use i_slint_core::InternalToken;
use i_slint_editor_preview::{
    ByteFormat, DocumentCache,
    document_cache::{self, OpenImportCallback, SourceFileVersionMap},
};
use i_slint_live_preview::protocol::{PreviewConfig, SourceFileVersion};
use lsp_types::Url;
use slint_interpreter::{AnimationMode, Compiler, ComponentDefinition};
use std::{collections::HashSet, rc::Rc};

#[derive(Clone)]
pub(super) struct Model {
    pub cache: Rc<DocumentCache>,
}

impl Model {
    pub fn local(cache: Rc<DocumentCache>) -> Self {
        Self { cache }
    }

    pub fn query<T: Send + 'static>(
        &self,
        query: impl FnOnce(&DocumentCache) -> T + Send + 'static,
    ) -> T {
        query(&self.cache)
    }

    pub fn format(&self) -> ByteFormat {
        self.cache.format
    }
}

pub(super) struct Compiled {
    pub definition: ComponentDefinition,
    pub model: Model,
    pub resolved_style: String,
    /// The files other than Slint documents that the compilation read.
    pub resources: HashSet<Url>,
}

pub(super) struct Compilation {
    pub diagnostics: Vec<diagnostics::Diagnostic>,
    pub compiled: Option<Compiled>,
    pub versions: SourceFileVersionMap,
    pub no_component: bool,
}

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

    pub async fn run(self, loader: OpenImportCallback) -> Compilation {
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
        let compiled = result.components().next().zip(raw).map(|(definition, raw)| {
            let resources = result
                .watch_paths(InternalToken)
                .iter()
                .filter(|path| raw.get_document(path).is_none())
                .filter_map(|path| path.to_url())
                .collect();
            let resolved_style = raw.resolved_style.clone();
            let cache = DocumentCache::new_from_raw_parts(raw, loader, versions.clone(), format);
            Compiled { definition, model: Model::local(Rc::new(cache)), resolved_style, resources }
        });
        let diagnostics = result.diagnostics().collect::<Vec<_>>();
        let no_component = self.component.is_none()
            && compiled.is_none()
            && ui::diagnostics::has_only_no_component_error(&diagnostics);
        Compilation { diagnostics, compiled, versions: versions.borrow().clone(), no_component }
    }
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
    Build::new(config, path, version, source, style, component).run(Rc::new(loader)).await
}
