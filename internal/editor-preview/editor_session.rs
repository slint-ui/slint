// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

//! The state of a Slint project as it is being edited, shared between the
//! language server and the visual editor.

use i_slint_compiler::diagnostics::BuildDiagnostics;
use i_slint_compiler::parser::{
    SyntaxKind, SyntaxToken, TextRange, identifier_text, normalize_identifier, syntax_nodes,
};
use i_slint_compiler::project_file::{self, Overrides, ProjectFile, ProjectFileData, SlintEdition};
use i_slint_live_preview::protocol::PreviewComponent;
use i_slint_live_preview::{
    file_watcher::FileChangeKind,
    protocol::{LspToPreviewMessage, PreviewConfig, SourceFileVersion, VersionedUrl},
};
use lsp_types::Url;

use i_slint_compiler::source_path::SourcePath;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;

/// Diagnostics paired with the document version for which they were computed.
pub type VersionedDiagnostics = Vec<(Url, SourceFileVersion, Vec<lsp_types::Diagnostic>)>;

pub struct PreviewConnection {
    to_preview: Rc<crate::LspToPreviews>,
    project_root: Option<SourcePath>,
    /// The last component for which the user clicked "show preview"
    #[cfg(any(feature = "preview-external", feature = "preview-engine"))]
    to_show: Option<PreviewComponent>,
}

impl PreviewConnection {
    pub fn project_root(&self) -> Option<&SourcePath> {
        self.project_root.as_ref()
    }

    pub fn to_preview(&self) -> &Rc<crate::LspToPreviews> {
        &self.to_preview
    }

    #[cfg(any(feature = "preview-external", feature = "preview-engine"))]
    pub fn component(&self) -> Option<&PreviewComponent> {
        self.to_show.as_ref()
    }
}

#[derive(Clone, Debug, Default)]
pub struct SessionConfigOverrides {
    pub hide_ui: Option<bool>,
    /// The edition of a file without a project file or `slint!` macro that sets one.
    pub default_edition: Option<SlintEdition>,
    pub compiler: Overrides,
}

impl SessionConfigOverrides {
    fn merge(&mut self, other: Self) {
        if other.hide_ui.is_some() {
            self.hide_ui = other.hide_ui;
        }
        if other.default_edition.is_some() {
            self.default_edition = other.default_edition;
        }
        self.compiler.merge(other.compiler);
    }
}

/// Inserts `project` so that the shallowest project file comes first.
/// It likely covers the most open documents, so it wins a conflict.
fn insert_broadest_first(projects: &mut Vec<SourcePath>, project: SourcePath) {
    let depth = project.depth();
    let position =
        projects.iter().position(|existing| existing.depth() > depth).unwrap_or(projects.len());
    projects.insert(position, project);
}

fn keep_first<T: Clone + PartialEq + std::fmt::Display>(
    kept: &mut Option<(T, String)>,
    value: Option<T>,
    source: &str,
    setting: &str,
    warn: &mut impl FnMut(String, String, &str),
) {
    let Some(value) = value else { return };
    let (kept_value, kept_source) = kept.get_or_insert_with(|| (value.clone(), source.into()));
    if kept_value != &value {
        warn(format!("{setting} '{value}'"), format!("{setting} '{kept_value}'"), kept_source);
    }
}

fn merge_project_library_paths(
    library_paths: &mut Option<HashMap<String, (PathBuf, String)>>,
    project_library_paths: Option<HashMap<String, PathBuf>>,
    override_source: Option<&str>,
    project_source: &str,
    warn: &mut impl FnMut(String, String, &str),
) {
    let Some(paths) = project_library_paths else { return };
    let library_paths = library_paths.get_or_insert_default();
    let mut paths = paths.into_iter().collect::<Vec<_>>();
    paths.sort_by(|(left, _), (right, _)| left.cmp(right));
    for (name, path) in paths {
        let (kept_path, kept_source) = library_paths
            .entry(name.clone())
            .or_insert_with(|| (path.clone(), project_source.to_string()));
        if kept_path != &path && override_source != Some(kept_source.as_str()) {
            warn(
                format!("library '{name}' at '{}'", path.display()),
                format!("library '{name}' at '{}'", kept_path.display()),
                kept_source,
            );
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ProjectFileState {
    contents: Option<Vec<u8>>,
    version: SourceFileVersion,
    parsed: Result<ProjectFile, Vec<lsp_types::Diagnostic>>,
}

impl ProjectFileState {
    async fn from_contents(
        path: &SourcePath,
        contents: Vec<u8>,
        version: SourceFileVersion,
        format: i_slint_compiler::diagnostics::ByteFormat,
    ) -> Self {
        let supplied = contents.clone();
        let loader: i_slint_compiler::OpenImportCallback = Rc::new(move |_| {
            let source = String::from_utf8(supplied.clone())
                .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error));
            Box::pin(async move { Some(source) })
        });
        let parsed = ProjectFile::load_with_file_loader_diagnostic(path.clone(), Some(&loader))
            .await
            .map_err(|error| {
                i_slint_live_preview::protocol::to_lsp_diagnostics(&error, format).collect()
            });
        Self { contents: Some(contents), version, parsed }
    }

    fn read_error(
        path: &SourcePath,
        error: std::io::Error,
        format: i_slint_compiler::diagnostics::ByteFormat,
    ) -> Self {
        let error = project_file::project_load_error(path, error.into(), None);
        Self {
            contents: None,
            version: None,
            parsed: Err(
                i_slint_live_preview::protocol::to_lsp_diagnostics(&error, format).collect()
            ),
        }
    }

    async fn load(path: &SourcePath, format: i_slint_compiler::diagnostics::ByteFormat) -> Self {
        match path.read() {
            Ok(contents) => Self::from_contents(path, contents.into_owned(), None, format).await,
            Err(error) => Self::read_error(path, error, format),
        }
    }
}

/// The documents currently being edited, together with the state the preview
/// needs to follow along.
pub struct EditorSession {
    pub document_cache: crate::DocumentCache,
    pub preview_config: PreviewConfig,
    /// File currently open in the editor
    pub open_urls: HashSet<lsp_types::Url>,
    previews: Vec<PreviewConnection>,
    preview_destinations: Rc<std::cell::RefCell<Vec<Rc<crate::LspToPreviews>>>>,
    /// Files to recompile after all other operations are done
    /// (i.e. recompilations triggered by updates to unopened files)
    pub pending_recompile: HashSet<lsp_types::Url>,
    compiler_config_defaults: crate::document_cache::CompilerConfiguration,
    startup_config_overrides: SessionConfigOverrides,
    workspace_config_overrides: SessionConfigOverrides,
    workspace_roots: Vec<SourcePath>,
    active_projects: HashMap<SourcePath, ProjectFileState>,
    /// The project files of the open documents, broadest first.
    /// A shared document cache has one configuration, so their settings are merged.
    project_file_paths: Vec<SourcePath>,
    /// The `#[edition]` of the `slint!` macro of each loaded `.rs` file.
    /// They win over the project files, as they do for the build.
    rust_macro_editions: BTreeMap<Url, SlintEdition>,
}

impl EditorSession {
    pub fn previews(&self) -> &[PreviewConnection] {
        &self.previews
    }

    pub fn primary_preview(&self) -> &PreviewConnection {
        self.previews.first().expect("EditorSession must have at least one preview")
    }

    pub fn preview(&self, preview_index: usize) -> Option<&PreviewConnection> {
        let preview = self.previews.get(preview_index);
        if preview.is_none() {
            tracing::warn!(
                "Preview index {preview_index} is out of bounds for {} previews",
                self.previews.len()
            );
        }
        preview
    }

    #[cfg(any(feature = "preview-builtin", feature = "preview-external"))]
    fn preview_mut(&mut self, preview_index: usize) -> Option<&mut PreviewConnection> {
        let preview_count = self.previews.len();
        let preview = self.previews.get_mut(preview_index);
        if preview.is_none() {
            tracing::warn!(
                "Preview index {preview_index} is out of bounds for {preview_count} previews"
            );
        }
        preview
    }

    pub fn send_to_preview(&self, preview_index: usize, message: &LspToPreviewMessage) {
        let Some(preview) = self.preview(preview_index) else { return };
        preview.to_preview.send(message);
    }

    pub fn send_to_previews(&self, message: &LspToPreviewMessage) {
        for preview in &self.previews {
            preview.to_preview.send(message);
        }
    }

    pub fn new(config: crate::document_cache::CompilerConfiguration) -> Self {
        Self::from_document_cache(crate::DocumentCache::new(config))
    }

    fn from_document_cache(mut document_cache: crate::DocumentCache) -> Self {
        let preview_destinations =
            Rc::new(std::cell::RefCell::new(Vec::<Rc<crate::LspToPreviews>>::new()));
        let config = document_cache.configuration_with_import_callback();
        let original_callback = config.open_import_callback;
        let destinations = preview_destinations.clone();
        let callback: crate::document_cache::OpenImportCallback = Rc::new(move |path| {
            let original_callback = original_callback.clone();
            let destinations = destinations.clone();
            Box::pin(async move {
                let contents = match original_callback {
                    Some(callback) => callback(path.clone()).await,
                    #[cfg(not(target_arch = "wasm32"))]
                    None => path
                        .as_native_path()
                        .map(|_| path.read_to_string().map(|text| (None, text))),
                    #[cfg(target_arch = "wasm32")]
                    None => None,
                };
                if let Some(url) = path.to_url()
                    && !path.is_builtin()
                    && let Some(contents) = &contents
                {
                    let to_previews = destinations.borrow();
                    for to_preview in to_previews.iter() {
                        let message = match contents {
                            Ok((version, text)) => &LspToPreviewMessage::SetContents {
                                url: VersionedUrl::new(url.clone(), *version),
                                contents: text.as_bytes().to_vec(),
                            },
                            Err(_) => &LspToPreviewMessage::ForgetFile { url: url.clone() },
                        };
                        to_preview.send(message);
                    }
                }
                contents
            })
        });
        document_cache.set_open_import_callback(callback);
        let compiler_config_defaults = document_cache.configuration_with_import_callback();
        let preview_config = PreviewConfig {
            format_utf8: compiler_config_defaults.format == crate::ByteFormat::Utf8,
            ..Default::default()
        };
        Self {
            document_cache,
            preview_config,
            open_urls: Default::default(),
            previews: Default::default(),
            preview_destinations,
            pending_recompile: Default::default(),
            compiler_config_defaults,
            startup_config_overrides: Default::default(),
            workspace_config_overrides: Default::default(),
            workspace_roots: Default::default(),
            active_projects: Default::default(),
            project_file_paths: Default::default(),
            rust_macro_editions: Default::default(),
        }
    }

    /// Registers a preview and its initial selection without sending messages or scheduling a reload.
    pub fn attach_preview(
        &mut self,
        to_preview: Rc<crate::LspToPreviews>,
        component: Option<PreviewComponent>,
        project_root: Option<SourcePath>,
    ) -> usize {
        let preview_index = self.previews.len();
        self.preview_destinations.borrow_mut().push(to_preview.clone());
        self.previews.push(PreviewConnection {
            to_preview,
            project_root,
            #[cfg(any(feature = "preview-external", feature = "preview-engine"))]
            to_show: component,
        });
        #[cfg(not(any(feature = "preview-external", feature = "preview-engine")))]
        let _ = component;
        preview_index
    }

    #[cfg(any(test, feature = "testing"))]
    pub fn replace_preview_transport(
        &mut self,
        preview_index: usize,
        to_preview: Rc<crate::LspToPreviews>,
    ) {
        if let Some(preview) = self.previews.get_mut(preview_index) {
            preview.to_preview = to_preview.clone();
            self.preview_destinations.borrow_mut()[preview_index] = to_preview;
        }
    }

    #[cfg(any(test, feature = "testing"))]
    pub fn with_previews(
        document_cache: crate::DocumentCache,
        to_previews: Vec<Rc<crate::LspToPreviews>>,
    ) -> Self {
        let mut session = Self::from_document_cache(document_cache);
        for to_preview in to_previews {
            session.attach_preview(to_preview, None, None);
        }
        session
    }

    pub fn set_startup_config_overrides(&mut self, overrides: SessionConfigOverrides) {
        self.startup_config_overrides = overrides;
    }

    /// Sets the directories of the workspace, which bound the search for project files.
    /// A URL without a trailing `/` is taken as a directory.
    pub fn set_workspace_roots(&mut self, roots: Vec<SourcePath>) {
        self.workspace_roots = roots.into_iter().filter_map(|root| root.join(".")).collect();
    }

    /// The nearest `slint-project.json` that applies to `source`, or `None`.
    fn find_project_file_for(&self, source: &SourcePath) -> std::io::Result<Option<SourcePath>> {
        self.project_files_for(source).next().transpose()
    }

    /// The directory of the nearest `slint-project.json` that applies to `source`.
    pub fn project_root_for(&self, source: &SourcePath) -> std::io::Result<Option<SourcePath>> {
        Ok(self.find_project_file_for(source)?.map(|project| project.parent()))
    }

    /// The project files that apply to `source`, nearest first:
    /// the `slint-project.json` files in its directory and above, up to its workspace root.
    /// Outside of every workspace root, only its own directory counts.
    fn project_files_for<'a>(
        &'a self,
        source: &SourcePath,
    ) -> impl Iterator<Item = std::io::Result<SourcePath>> + 'a {
        let mut directories =
            std::iter::successors(Some(source.parent()), |directory: &SourcePath| {
                Some(directory.parent()).filter(|parent| parent != directory)
            })
            .collect::<Vec<_>>();
        let nearest_root = directories.iter().position(|d| self.workspace_roots.contains(d));
        directories.truncate(nearest_root.map_or(1, |root| root + 1));
        directories.into_iter().filter_map(|directory| {
            let candidate = directory.join(i_slint_compiler::project_file::FILE_NAME)?;
            self.project_file_exists(&candidate)
                .map(|exists| exists.then_some(candidate))
                .transpose()
        })
    }

    /// Whether the project file at `path` is open in the editor, or on the disk.
    fn project_file_exists(&self, path: &SourcePath) -> std::io::Result<bool> {
        Ok(self.open_project_file_state(path).is_some() || path.try_exists_locally()?)
    }

    pub async fn set_workspace_config_overrides(
        &mut self,
        overrides: SessionConfigOverrides,
    ) -> crate::Result<VersionedDiagnostics> {
        self.workspace_config_overrides = overrides;
        self.reapply_effective_configuration().await
    }

    /// The project files that apply to the open documents.
    pub fn active_project_file_paths(&self) -> impl Iterator<Item = &SourcePath> {
        self.project_file_paths.iter()
    }

    fn effective_config_overrides(&self) -> SessionConfigOverrides {
        let mut overrides = self.startup_config_overrides.clone();
        overrides.merge(self.workspace_config_overrides.clone());
        overrides
    }

    fn merged_project_data(
        &self,
        overrides: ProjectFileData,
    ) -> (ProjectFileData, VersionedDiagnostics) {
        let ProjectFileData {
            mut include_paths,
            library_paths,
            experimental_features,
            edition,
            schema: _,
            main: _,
            metadata: (),
        } = overrides;
        let override_source = |workspace_supplied| {
            if workspace_supplied {
                "workspace configuration override"
            } else {
                "startup configuration override"
            }
        };
        let workspace = &self.workspace_config_overrides.compiler.project;
        let library_source =
            library_paths.as_ref().map(|_| override_source(workspace.library_paths.is_some()));
        let mut library_paths = library_paths.map(|paths| {
            paths
                .into_iter()
                .map(|(name, path)| (name, (path, library_source.unwrap().to_string())))
                .collect::<HashMap<_, _>>()
        });
        let mut experimental_features = experimental_features.map(|value| {
            (value, override_source(workspace.experimental_features.is_some()).to_string())
        });
        let mut edition =
            edition.map(|value| (value, override_source(workspace.edition.is_some()).to_string()));
        let mut project_diagnostics = Vec::new();

        for (url, rust_macro_edition) in &self.rust_macro_editions {
            let source = format!("the slint! macro in {url}");
            keep_first(
                &mut edition,
                Some(*rust_macro_edition),
                &source,
                "edition",
                &mut |ignored, selected, source| {
                    tracing::warn!(
                        "slint-lsp is ignoring {ignored} of the slint! macro in {url}. Using {selected} from {source}"
                    )
                },
            );
        }

        for path in &self.project_file_paths {
            let Some(url) = path.to_url() else { continue };
            let mut diagnostics = Vec::new();
            if let Some(errors) =
                self.active_projects.get(path).and_then(|state| state.parsed.as_ref().err())
            {
                diagnostics.extend_from_slice(errors);
            }
            if let Some(project) =
                self.active_projects.get(path).and_then(|state| state.parsed.as_ref().ok())
            {
                let ProjectFileData {
                    include_paths: project_include_paths,
                    library_paths: project_library_paths,
                    experimental_features: project_experimental_features,
                    edition: project_edition,
                    schema: _,
                    main: _,
                    metadata: (),
                } = project.resolved_data();
                let source = format!("project file {}", project.source_path());
                let mut warn = |setting: String, selected: String, source: &str| {
                    diagnostics.push(lsp_types::Diagnostic {
                        range: lsp_types::Range::default(),
                        severity: Some(lsp_types::DiagnosticSeverity::WARNING),
                        source: Some("slint".into()),
                        message: format!(
                            "slint-lsp is ignoring {setting}.\nUsing {selected} from {source}\nThis is a restriction in slint-lsp - compilation will work normally."
                        ),
                        ..Default::default()
                    });
                };
                if let Some(project_include_paths) = project_include_paths {
                    project_file::append_include_paths(
                        include_paths.get_or_insert_default(),
                        project_include_paths,
                    );
                }
                merge_project_library_paths(
                    &mut library_paths,
                    project_library_paths,
                    library_source,
                    &source,
                    &mut warn,
                );
                keep_first(
                    &mut experimental_features,
                    project_experimental_features,
                    &source,
                    "experimental features",
                    &mut warn,
                );
                keep_first(&mut edition, project_edition, &source, "edition", &mut warn);
                if let Some(warning) = project.edition().behavior_change_warning("edition") {
                    let mut edition_diagnostics = BuildDiagnostics::default();
                    edition_diagnostics.push_warning_with_span(warning, project.edition_location());
                    diagnostics.extend(edition_diagnostics.iter().flat_map(|d| {
                        i_slint_live_preview::protocol::to_lsp_diagnostics(
                            d,
                            self.document_cache.format,
                        )
                    }));
                }
            }
            project_diagnostics.push((
                url.clone(),
                self.active_projects.get(path).and_then(|state| state.version),
                diagnostics,
            ));
        }

        (
            ProjectFileData {
                include_paths,
                library_paths: library_paths
                    .map(|paths| paths.into_iter().map(|(name, (path, _))| (name, path)).collect()),
                experimental_features: experimental_features.map(|(features, _)| features),
                edition: edition.map(|(version, _)| version),
                schema: None,
                main: None,
                metadata: (),
            },
            project_diagnostics,
        )
    }

    fn effective_compiler_configuration(
        &self,
    ) -> (crate::document_cache::CompilerConfiguration, VersionedDiagnostics) {
        let mut config = self.compiler_config_defaults.clone();
        let SessionConfigOverrides { default_edition, compiler: mut overrides, .. } =
            self.effective_config_overrides();
        config.compiler_config.edition = default_edition.or(config.compiler_config.edition);
        let (project_data, diagnostics) =
            self.merged_project_data(std::mem::take(&mut overrides.project));
        project_data.apply_to(&mut config.compiler_config);
        config.compiler_config.project_roots = self
            .project_file_paths
            .iter()
            .map(|path| i_slint_compiler::project_file::normalize_project_root(path.clone()))
            .collect();
        if config.compiler_config.project_roots.is_empty() {
            config.compiler_config.project_roots = self.workspace_roots.clone();
        }
        overrides.apply(None, &mut config.compiler_config);
        (config, diagnostics)
    }

    async fn reapply_effective_configuration(&mut self) -> crate::Result<VersionedDiagnostics> {
        let overrides = self.effective_config_overrides();
        let (compiler_config, project_diagnostics) = self.effective_compiler_configuration();
        let mut diagnostics = BuildDiagnostics::default();
        let roots = self.document_roots();
        let (compiler_config, reloaded_files) =
            self.document_cache.reconfigure(compiler_config, &roots, &mut diagnostics).await;
        let mut extra_files =
            reloaded_files.iter().map(SourcePath::from_url).collect::<HashSet<_>>();
        for url in roots.difference(&reloaded_files) {
            if !self.document_is_open(url) {
                extra_files.extend(
                    self.reload_document_without_project_discovery(url.clone(), &mut diagnostics)
                        .await,
                );
            }
        }
        let removed = self.document_cache.retain_documents(&roots)?;
        self.pending_recompile.retain(|url| roots.contains(url));
        extra_files.extend(roots.iter().chain(&removed).map(SourcePath::from_url));
        let mut diagnostics = collect_diagnostics(&self.document_cache, &extra_files, diagnostics);
        diagnostics.extend(removed.into_iter().map(|url| (url, None, Vec::new())));
        diagnostics.extend(project_diagnostics);

        self.preview_config = PreviewConfig {
            hide_ui: overrides.hide_ui,
            overrides: overrides.compiler,
            default_edition: overrides.default_edition,
            rust_macro_editions: self.rust_macro_editions.clone(),
            format_utf8: compiler_config.format == crate::ByteFormat::Utf8,
        };
        self.send_to_previews(&LspToPreviewMessage::SetConfiguration {
            config: self.preview_config.clone(),
        });

        Ok(diagnostics)
    }

    fn open_project_file_state(&self, path: &SourcePath) -> Option<&ProjectFileState> {
        let state = self.active_projects.get(path)?;
        self.document_is_open(&path.to_url()?).then_some(state)
    }

    fn store_project_file(&mut self, path: SourcePath, state: Option<ProjectFileState>) -> bool {
        let settings_changed =
            self.active_projects.get(&path).and_then(|state| state.parsed.as_ref().ok())
                != state.as_ref().and_then(|state| state.parsed.as_ref().ok());
        if !self.project_file_paths.contains(&path) {
            insert_broadest_first(&mut self.project_file_paths, path.clone());
        }
        if let Some(state) = state {
            self.active_projects.insert(path, state);
        } else {
            self.active_projects.remove(&path);
        }
        settings_changed
    }

    async fn maybe_update_active_project(
        &mut self,
        url: &Url,
    ) -> crate::Result<VersionedDiagnostics> {
        let paths = match Self::project_file_source(url) {
            Some(project)
                if project.as_native_path().is_some()
                    || self.open_project_file_state(&project).is_some() =>
            {
                vec![project]
            }
            Some(_) => Vec::new(),
            None => self
                .project_files_for(&SourcePath::from_url(url))
                .collect::<std::io::Result<Vec<_>>>()?,
        };
        let mut settings_changed = false;
        let mut contents_changed = false;
        for path in paths {
            let state = if let Some(state) = self.open_project_file_state(&path) {
                state.clone()
            } else {
                ProjectFileState::load(&path, self.document_cache.format).await
            };
            let changed = self.active_projects.get(&path) != Some(&state);
            let project_url = path.to_url();
            settings_changed |= self.store_project_file(path, Some(state));
            contents_changed |= changed;
            if changed && let Some(url) = project_url {
                self.send_to_previews(&self.project_file_contents_message(url));
            }
        }
        if settings_changed {
            self.reapply_effective_configuration().await
        } else if contents_changed {
            Ok(self.effective_compiler_configuration().1)
        } else {
            Ok(Default::default())
        }
    }

    /// Records the `#[edition]` of the `slint!` macro in `content` if `url` is a `.rs` file,
    /// and returns whether it changed.
    /// An attribute that doesn't parse, such as one being typed, keeps the previous edition.
    fn update_rust_macro_edition(&mut self, url: &Url, content: &str) -> bool {
        if !url.path().ends_with(".rs") {
            return false;
        }
        let Some(url) = SourcePath::from_url(url).to_url() else { return false };
        let previous = match i_slint_compiler::lexer::extract_rust_macro_edition(content) {
            None => self.rust_macro_editions.remove(&url),
            Some((value, _)) => match SlintEdition::parse_rust_macro_attribute(value) {
                Ok(edition) => self.rust_macro_editions.insert(url.clone(), edition),
                Err(_) => return false,
            },
        };
        previous != self.rust_macro_editions.get(&url).copied()
    }

    /// Forgets the `#[edition]` of the `slint!` macro in `url`, and returns whether it had one.
    fn forget_rust_macro_edition(&mut self, url: &Url) -> bool {
        let url = SourcePath::from_url(url).to_url().unwrap_or_else(|| url.clone());
        self.rust_macro_editions.remove(&url).is_some()
    }

    pub fn project_main_urls(&self) -> impl Iterator<Item = Url> + '_ {
        self.active_projects
            .values()
            .filter_map(|state| state.parsed.as_ref().ok()?.main()?.to_url())
    }

    fn document_roots(&self) -> HashSet<Url> {
        let mut roots = self
            .open_urls
            .iter()
            .filter(|url| {
                SourcePath::from_url(url).file_name()
                    != Some(i_slint_compiler::project_file::FILE_NAME)
            })
            .cloned()
            .collect::<HashSet<_>>();
        roots.extend(self.project_main_urls());
        #[cfg(any(feature = "preview-external", feature = "preview-engine"))]
        roots.extend(
            self.previews.iter().filter_map(|preview| {
                preview.to_show.as_ref().map(|component| component.url.clone())
            }),
        );
        roots.into_iter().filter_map(|url| SourcePath::from_url(&url).to_url()).collect()
    }

    fn project_file_source(url: &Url) -> Option<SourcePath> {
        let path = SourcePath::from_url(url);
        (path.file_name() == Some(i_slint_compiler::project_file::FILE_NAME)).then_some(path)
    }

    fn document_is_open(&self, url: &Url) -> bool {
        let path = SourcePath::from_url(url);
        self.open_urls.iter().any(|open_url| SourcePath::from_url(open_url) == path)
    }

    fn enqueue_configuration_recompile(&mut self) {
        self.pending_recompile.extend(self.document_roots());
    }

    fn active_project_file_contents(&self, url: &Url) -> Option<(SourceFileVersion, &[u8])> {
        let state = self.active_projects.get(&SourcePath::from_url(url))?;
        Some((state.version, state.contents.as_deref()?))
    }

    fn project_file_contents_message(&self, url: Url) -> LspToPreviewMessage {
        match self.active_project_file_contents(&url) {
            Some((version, contents)) => LspToPreviewMessage::SetContents {
                url: VersionedUrl::new(url, version),
                contents: contents.to_vec(),
            },
            None => LspToPreviewMessage::ForgetFile { url },
        }
    }

    async fn update_project_file_contents(
        &mut self,
        path: SourcePath,
        contents: Vec<u8>,
        version: SourceFileVersion,
    ) -> crate::Result<VersionedDiagnostics> {
        let state =
            ProjectFileState::from_contents(&path, contents, version, self.document_cache.format)
                .await;
        self.update_project_file_state(path, state).await
    }

    async fn update_project_file_state(
        &mut self,
        path: SourcePath,
        state: ProjectFileState,
    ) -> crate::Result<VersionedDiagnostics> {
        if let Err(errors) = &state.parsed
            && let Some(error) = errors.first()
        {
            tracing::warn!("Failed to parse project file {path}: {}", error.message);
        }
        let diagnostics = state.parsed.as_ref().err().cloned();
        let version = state.version;
        let url = path.to_url();
        let settings_changed = self.store_project_file(path, Some(state));
        if let Some(url) = &url {
            self.send_to_previews(&self.project_file_contents_message(url.clone()));
        }
        if !settings_changed {
            return Ok(url
                .zip(diagnostics)
                .map(|(url, diagnostics)| vec![(url, version, diagnostics)])
                .unwrap_or_default());
        }
        let diagnostics = self.reapply_effective_configuration().await?;
        self.enqueue_configuration_recompile();
        Ok(diagnostics)
    }

    async fn reload_active_project_file(
        &mut self,
        path: SourcePath,
        change: FileChangeKind,
    ) -> crate::Result<VersionedDiagnostics> {
        if !self.project_file_paths.contains(&path) {
            return Ok(Default::default());
        }
        if !matches!(change, FileChangeKind::Deleted) {
            match path.read() {
                Ok(contents) => {
                    let contents = contents.into_owned();
                    return self.update_project_file_contents(path, contents, None).await;
                }
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                    let state =
                        ProjectFileState::read_error(&path, error, self.document_cache.format);
                    return self.update_project_file_state(path, state).await;
                }
                Err(error) => {
                    tracing::warn!("Failed to read project file {path}: {error}");
                }
            }
        }
        let url = path.to_url();
        let settings_changed = self.store_project_file(path.clone(), None);
        if matches!(change, FileChangeKind::Deleted) {
            self.project_file_paths.retain(|known| *known != path);
        }
        if let Some(url) = &url {
            self.send_to_previews(&LspToPreviewMessage::ForgetFile { url: url.clone() });
        }
        let mut diagnostics = if settings_changed {
            self.reapply_effective_configuration().await?
        } else {
            Default::default()
        };
        if let Some(url) = url {
            diagnostics.push((url, None, Vec::new()));
        }
        self.enqueue_configuration_recompile();
        Ok(diagnostics)
    }

    #[cfg(any(feature = "preview-external", feature = "preview-engine"))]
    pub fn send_state_to_preview(&self, preview_index: usize) {
        let Some(preview) = self.preview(preview_index) else { return };
        let root = preview.project_root.as_ref().and_then(SourcePath::to_directory_url);
        preview.to_preview.send(&LspToPreviewMessage::OpenProject { root });
        let mut doc_count = 0;
        #[cfg(all(not(target_arch = "wasm32"), feature = "preview-remote"))]
        let mut fonts_sent = HashSet::<SourcePath>::new();
        for (url, node) in self.document_cache.all_url_documents() {
            if url.scheme() == "builtin" {
                continue;
            }
            let version = self.document_cache.document_version(&url);

            preview.to_preview.send(&LspToPreviewMessage::SetContents {
                url: VersionedUrl::new(url.clone(), version),
                contents: node.text().to_string().into(),
            });
            #[cfg(all(not(target_arch = "wasm32"), feature = "preview-remote"))]
            self.send_referenced_fonts(preview, &url, &mut fonts_sent);
            doc_count += 1;
        }

        for path in &self.project_file_paths {
            if let Some(url) = path.to_url() {
                preview.to_preview.send(&self.project_file_contents_message(url));
            }
        }

        preview
            .to_preview
            .send(&LspToPreviewMessage::SetConfiguration { config: self.preview_config.clone() });

        if let Some(component) = preview.to_show.clone() {
            tracing::debug!(
                "Sending state to preview: {} documents, showing {}",
                doc_count,
                component.url
            );
            preview.to_preview.send(&LspToPreviewMessage::ShowPreview(component));
        } else {
            tracing::debug!(
                "Sending state to preview: {} documents, showing default component",
                doc_count
            );
        }
    }

    /// Send `files` to the preview at `preview_index`.
    /// Files that aren't loaded are read from disk only if the project's sources name them.
    #[cfg(all(
        not(target_arch = "wasm32"),
        any(feature = "preview-external", feature = "preview-engine", feature = "preview-remote"),
    ))]
    pub fn send_files_to_preview(&self, preview_index: usize, files: &[lsp_types::Url]) {
        let Some(preview) = self.preview(preview_index) else { return };
        let file_access = std::cell::OnceCell::new();
        #[cfg(feature = "preview-remote")]
        let mut fonts_sent = HashSet::<SourcePath>::new();
        for url in files {
            match self.preview_file_contents(url, &file_access) {
                Ok((version, contents)) => {
                    tracing::debug!("Sending {url} ({} bytes) to the preview", contents.len());
                    preview.to_preview.send(&LspToPreviewMessage::SetContents {
                        url: VersionedUrl::new(url.clone(), version),
                        contents,
                    });
                    #[cfg(feature = "preview-remote")]
                    self.send_referenced_fonts(preview, url, &mut fonts_sent);
                }
                Err(reason) => {
                    tracing::warn!("Not sending {url} to the preview: {reason}");
                    preview.to_preview.send(&LspToPreviewMessage::ForgetFile { url: url.clone() });
                }
            }
        }
    }

    #[cfg(all(
        not(target_arch = "wasm32"),
        any(feature = "preview-external", feature = "preview-engine", feature = "preview-remote"),
    ))]
    fn preview_file_contents(
        &self,
        url: &Url,
        file_access: &std::cell::OnceCell<crate::preview_files::PreviewFileAccess>,
    ) -> Result<(SourceFileVersion, Vec<u8>), String> {
        if let Some((version, contents)) = self.active_project_file_contents(url) {
            return Ok((version, contents.to_vec()));
        }
        if let Some(node) = self.document_cache.get_document(url).and_then(|doc| doc.node.as_ref())
        {
            let version = self.document_cache.document_version_by_path(node.source_file.path());
            return Ok((version, node.text().to_string().into()));
        }
        let path = url.to_file_path().map_err(|()| "not a local file path".to_string())?;
        let file_access = file_access.get_or_init(|| {
            crate::preview_files::PreviewFileAccess::new(
                &self.document_cache,
                &self.document_roots(),
            )
        });
        if !file_access.allows(&path) {
            return Err("not a file of the project being previewed".into());
        }
        let contents = std::fs::read(&path)
            .map_err(|error| format!("failed to read {}: {error}", path.display()))?;
        Ok((None, contents))
    }

    /// Read each font file imported by the `.slint` at `doc_url` and push it
    /// to the remote viewer via `SetContents`. Only the remote viewer needs
    /// font bytes pushed: local previews read fonts from disk. Fonts in `sent`
    /// are skipped: callers seed it with fonts that were already transferred
    /// (e.g. referenced by an earlier document in the same batch, or sent
    /// before the current edit).
    #[cfg(all(not(target_arch = "wasm32"), feature = "preview-remote"))]
    fn send_referenced_fonts(
        &self,
        preview: &PreviewConnection,
        doc_url: &Url,
        sent: &mut HashSet<SourcePath>,
    ) {
        let Some(remote) = preview.to_preview.remote() else { return };
        let Some(doc) = self.document_cache.get_document(doc_url) else { return };
        // `custom_fonts` holds the resolved path of every font import that
        // passed the compiler's existence check, plus remote URLs.
        for (font_path, _) in &doc.custom_fonts {
            if font_path.as_native_path().is_none() || !sent.insert(font_path.clone()) {
                continue;
            }
            let Some(font_url) = font_path.to_url() else {
                tracing::warn!("Cannot convert font path to URL: {font_path}");
                continue;
            };
            match font_path.read() {
                Ok(contents) => {
                    tracing::debug!(
                        "Sending font {} ({} bytes) to remote viewer",
                        font_url,
                        contents.len()
                    );
                    remote.send(&LspToPreviewMessage::SetContents {
                        url: VersionedUrl::new(font_url, None),
                        contents: contents.into_owned(),
                    });
                }
                Err(err) => {
                    tracing::warn!("Failed to read font {font_path}: {err}");
                }
            }
        }
    }

    #[cfg(any(feature = "preview-builtin", feature = "preview-external"))]
    pub fn show_preview(
        &mut self,
        preview_index: usize,
        component: PreviewComponent,
        project_root: Option<SourcePath>,
    ) {
        let component_url =
            SourcePath::from_url(&component.url).to_url().unwrap_or_else(|| component.url.clone());
        let Some(preview) = self.preview_mut(preview_index) else { return };
        let root_changed = preview.project_root != project_root;
        preview.project_root = project_root;
        preview.to_show = Some(component.clone());
        if root_changed {
            self.send_state_to_preview(preview_index);
        } else {
            self.send_to_preview(preview_index, &LspToPreviewMessage::ShowPreview(component));
        }
        self.pending_recompile.insert(component_url);
    }

    pub async fn load_document_impl(
        &mut self,
        content: String,
        url: lsp_types::Url,
        version: Option<i32>,
    ) -> (HashSet<SourcePath>, BuildDiagnostics) {
        enum FileAction {
            ProcessContent(String),
            IgnoreFile,
            InvalidateFile,
        }

        tracing::trace!("Loading document: {url} (version: {version:?})");

        let path = SourcePath::from_url(&url);
        // Normalize the URL
        let Some(url) = path.to_url() else { return Default::default() };

        let action = if path.extension() == Some("rs") {
            match i_slint_compiler::lexer::extract_rust_macro(content) {
                Some(content) => FileAction::ProcessContent(content),
                // A rust file without a rust macro, just ignore it
                None => {
                    if self.document_cache.get_document(&url).is_some() {
                        // This had contents before: Continue so we can invalidate it!
                        FileAction::InvalidateFile
                    } else {
                        FileAction::IgnoreFile
                    }
                }
            }
        } else {
            FileAction::ProcessContent(content)
        };

        let mut diag = BuildDiagnostics::default();

        let dependencies = match action {
            FileAction::ProcessContent(content) => {
                self.send_to_previews(&LspToPreviewMessage::SetContents {
                    url: VersionedUrl::new(url.clone(), version),
                    contents: content.clone().into(),
                });
                // Fonts imported before this edit were pushed to the remote viewer
                // already; seed the sent set with them so only fonts added by this
                // edit are transferred.
                #[cfg(all(not(target_arch = "wasm32"), feature = "preview-remote"))]
                let fonts_sent: HashSet<SourcePath> = self
                    .document_cache
                    .get_document(&url)
                    .map(|doc| doc.custom_fonts.iter().map(|(p, _)| p.clone()).collect())
                    .unwrap_or_default();
                let dependencies: HashSet<Url> = self.document_cache.invalidate_url(&url);
                let _ = self.document_cache.load_url(&url, version, content, &mut diag).await;
                #[cfg(all(not(target_arch = "wasm32"), feature = "preview-remote"))]
                for preview in &self.previews {
                    let mut fonts_sent_to_preview = fonts_sent.clone();
                    self.send_referenced_fonts(preview, &url, &mut fonts_sent_to_preview);
                }
                dependencies
            }
            FileAction::IgnoreFile => return Default::default(),
            FileAction::InvalidateFile => {
                self.send_to_previews(&LspToPreviewMessage::ForgetFile { url: url.clone() });
                self.document_cache.invalidate_url(&url)
            }
        };

        self.reload_dependent_roots(&dependencies, &mut diag).await;

        let extra_files =
            dependencies.iter().map(SourcePath::from_url).chain(core::iter::once(path)).collect();

        (extra_files, diag)
    }

    async fn reload_dependent_roots(
        &mut self,
        dependencies: &HashSet<Url>,
        diagnostics: &mut BuildDiagnostics,
    ) {
        for url in self.document_roots().intersection(dependencies) {
            self.document_cache.reload_cached_file(url, diagnostics).await;
        }
    }

    pub async fn open_document(
        &mut self,
        content: String,
        url: lsp_types::Url,
        version: Option<i32>,
    ) -> crate::Result<crate::VersionedDiagnostics> {
        tracing::debug!("Opening document: {url}");
        self.open_urls.insert(url.clone());

        self.load_document(content, url, version).await
    }

    pub async fn close_document(
        &mut self,
        url: lsp_types::Url,
    ) -> crate::Result<VersionedDiagnostics> {
        tracing::debug!("Closing document: {url}");
        self.open_urls.remove(&url);
        if let Some(source) = Self::project_file_source(&url) {
            let change = match source.try_exists_locally() {
                Ok(false) => FileChangeKind::Deleted,
                _ => FileChangeKind::Changed,
            };
            return self.reload_active_project_file(source, change).await;
        }
        self.drop_document(url.clone()).await?;
        if self
            .document_roots()
            .iter()
            .any(|root| SourcePath::from_url(root) == SourcePath::from_url(&url))
        {
            self.reload_document_without_project_discovery(url, &mut BuildDiagnostics::default())
                .await;
        } else if self.forget_rust_macro_edition(&url) {
            return self.reapply_effective_configuration().await;
        }
        Ok(Default::default())
    }

    pub async fn load_document(
        &mut self,
        content: String,
        url: lsp_types::Url,
        version: Option<i32>,
    ) -> crate::Result<crate::VersionedDiagnostics> {
        if let Some(source) = Self::project_file_source(&url) {
            return self.update_project_file_contents(source, content.into_bytes(), version).await;
        }
        let mut configuration_diagnostics = self.maybe_update_active_project(&url).await?;
        if self.update_rust_macro_edition(&url, &content) {
            configuration_diagnostics.extend(self.reapply_effective_configuration().await?);
        }
        let (extra_files, diag) = self.load_document_impl(content, url.clone(), version).await;

        tracing::debug!("Loaded {url} with {} diagnostics", diag.iter().count());

        configuration_diagnostics.extend(collect_diagnostics(
            &self.document_cache,
            &extra_files,
            diag,
        ));
        Ok(configuration_diagnostics)
    }

    #[cfg_attr(target_arch = "wasm32", allow(unused))]
    pub async fn reload_document(
        &mut self,
        url: lsp_types::Url,
    ) -> crate::Result<crate::VersionedDiagnostics> {
        tracing::debug!("Reloading document: {url}");
        let url = SourcePath::from_url(&url).to_url().unwrap_or(url);
        let mut configuration_diagnostics = if self.project_main_urls().any(|entry| entry == url) {
            Vec::new()
        } else {
            self.maybe_update_active_project(&url).await?
        };

        let url = if let Some(project) = Self::project_file_source(&url) {
            let Some(entry) = self
                .active_projects
                .get(&project)
                .and_then(|state| state.parsed.as_ref().ok()?.main()?.to_url())
            else {
                return Ok(configuration_diagnostics);
            };
            entry
        } else {
            url
        };

        let mut diagnostics = BuildDiagnostics::default();
        let extra_files =
            self.reload_document_without_project_discovery(url, &mut diagnostics).await;
        configuration_diagnostics.extend(collect_diagnostics(
            &self.document_cache,
            &extra_files,
            diagnostics,
        ));
        Ok(configuration_diagnostics)
    }

    async fn reload_document_without_project_discovery(
        &mut self,
        url: Url,
        diagnostics: &mut BuildDiagnostics,
    ) -> HashSet<SourcePath> {
        let path = SourcePath::from_url(&url);
        let Some(url) = path.to_url() else { return HashSet::new() };
        let mut extra_files = HashSet::from([path.clone()]);
        // Check if document is in cache (can use reload_cached_file)
        let in_cache = self.document_cache.all_urls().any(|cached| cached == url);
        if in_cache {
            let dependencies = if self.document_cache.get_document(&url).is_some() {
                self.document_cache.invalidate_url(&url)
            } else {
                HashSet::new()
            };
            self.document_cache.reload_cached_file(&url, diagnostics).await;
            self.reload_dependent_roots(&dependencies, diagnostics).await;
            extra_files.extend(dependencies.iter().map(SourcePath::from_url));
        } else {
            let contents = if path.as_native_path().is_none()
                && let Some(loader) =
                    self.document_cache.configuration_with_import_callback().open_import_callback
            {
                loader(path.clone()).await
            } else {
                Some(path.read_to_string().map(|content| (None, content)))
            };
            match contents {
                Some(Ok((version, content))) => {
                    let (dependent_files, loaded_diagnostics) =
                        self.load_document_impl(content, url, version).await;
                    extra_files.extend(dependent_files);
                    diagnostics
                        .all_loaded_files
                        .extend(loaded_diagnostics.all_loaded_files.clone());
                    for diagnostic in loaded_diagnostics {
                        diagnostics.push_compiler_error(diagnostic);
                    }
                }
                Some(Err(error)) => {
                    tracing::debug!("Failed to load {path}: {error}");
                }
                None => {}
            }
        }
        extra_files
    }

    fn drop_document_impl(&mut self, url: lsp_types::Url) -> crate::Result<()> {
        let url = SourcePath::from_url(&url).to_url().unwrap_or(url);
        let dependencies = self.document_cache.drop_document(&url)?;

        self.pending_recompile.extend(
            self.document_roots()
                .into_iter()
                .filter(|root| root == &url || dependencies.contains(root)),
        );

        Ok(())
    }

    pub async fn drop_document(&mut self, url: lsp_types::Url) -> crate::Result<()> {
        tracing::debug!("Dropping document: {url}");
        // The preview cares about resources and slint files, so forward everything
        self.send_to_previews(&LspToPreviewMessage::InvalidateContents { url: url.clone() });

        self.drop_document_impl(url)
    }

    pub async fn delete_document(
        &mut self,
        url: lsp_types::Url,
    ) -> crate::Result<crate::VersionedDiagnostics> {
        tracing::debug!("Deleting document: {url}");
        // The preview cares about resources and slint files, so forward everything
        self.send_to_previews(&LspToPreviewMessage::ForgetFile { url: url.clone() });

        // The cleared diagnostics below carry the version the document had before the drop.
        let version = self.document_cache.document_version(&url);

        self.drop_document_impl(url.clone())?;

        let mut diagnostics = match self.forget_rust_macro_edition(&url) {
            true => self.reapply_effective_configuration().await?,
            false => Vec::new(),
        };
        // make sure to clear the diagnostics on this file.
        // This is especially important for deleted files, but also for renamed files to clear the diagnostics on the old file.
        // Otherwise they will stick around forever (e.g. in VS Code).
        diagnostics.push((url, version, vec![]));
        Ok(diagnostics)
    }

    pub async fn trigger_file_watcher(
        &mut self,
        url: lsp_types::Url,
        typ: FileChangeKind,
    ) -> crate::Result<crate::VersionedDiagnostics> {
        if self.document_is_open(&url) {
            tracing::trace!("Ignoring file watcher event for open document: {url}");
            return Ok(Default::default());
        }
        let source = SourcePath::from_url(&url);
        let on_disk = source.as_native_path().is_some();
        if on_disk && self.project_file_paths.contains(&source) {
            tracing::debug!("Active project file changed: {url} (type: {typ:?})");
            return self.reload_active_project_file(source, typ).await;
        }
        if on_disk && Self::project_file_source(&url).is_some() && typ != FileChangeKind::Deleted {
            let contents = source.read()?.into_owned();
            return self.update_project_file_contents(source, contents, None).await;
        }

        tracing::debug!("File watcher triggered for {url} (type: {:?})", typ);
        match typ {
            FileChangeKind::Deleted => return self.delete_document(url).await,
            // If the file was newly created, we still need to drop it as another file may
            // already depend on it by trying to import it before it exists.
            // This is especially common on file renames.
            // See also #11304
            FileChangeKind::Changed | FileChangeKind::Created => self.drop_document(url).await?,
        }
        Ok(Default::default())
    }
}

pub fn convert_diagnostics(
    extra_files: &HashSet<SourcePath>,
    diag: BuildDiagnostics,
    format: crate::ByteFormat,
) -> HashMap<Url, Vec<lsp_types::Diagnostic>> {
    // Always provide diagnostics for all files. Empty diagnostics clear any previous ones.
    let mut lsp_diags: HashMap<Url, Vec<lsp_types::Diagnostic>> = extra_files
        .iter()
        .filter_map(SourcePath::to_url)
        .chain(diag.all_loaded_files.iter().filter_map(SourcePath::to_url))
        .map(|uri| (uri, Default::default()))
        .collect();

    for d in diag.into_iter() {
        let Some(uri) = i_slint_live_preview::protocol::diagnostic_url(&d) else {
            continue;
        };
        lsp_diags
            .entry(uri)
            .or_default()
            .extend(i_slint_live_preview::protocol::to_lsp_diagnostics(&d, format));
    }

    lsp_diags
}

pub fn collect_diagnostics(
    document_cache: &crate::DocumentCache,
    extra_files: &HashSet<SourcePath>,
    diag: BuildDiagnostics,
) -> crate::VersionedDiagnostics {
    let lsp_diags = convert_diagnostics(extra_files, diag, document_cache.format);
    tracing::trace!("Collected {} diagnostics", lsp_diags.values().flatten().count());

    lsp_diags
        .into_iter()
        .map(|(uri, mut diagnostics)| {
            if uri.scheme() != "builtin"
                && let Some(doc) =
                    document_cache.get_document(&uri).and_then(|doc| doc.node.as_ref())
            {
                let hints = unused_import_diagnostics(doc, &diagnostics, document_cache.format);
                diagnostics.extend(hints);
            }
            let version = document_cache.document_version(&uri);
            (uri, version, diagnostics)
        })
        .collect()
}

fn unused_import_diagnostics(
    doc: &syntax_nodes::Document,
    diagnostics: &[lsp_types::Diagnostic],
    format: crate::ByteFormat,
) -> Vec<lsp_types::Diagnostic> {
    let to_lsp_range =
        |range| crate::util::text_range_to_lsp_range(&doc.source_file, range, format);
    let imports = doc
        .ImportSpecifier()
        .filter(|import| {
            let range = to_lsp_range(import.text_range());
            !diagnostics.iter().any(|d| {
                d.severity == Some(lsp_types::DiagnosticSeverity::ERROR)
                    && d.range.start < range.end
                    && range.start <= d.range.end
            })
        })
        .filter_map(|import| import.ImportIdentifierList())
        .flat_map(|list| list.ImportIdentifier())
        .collect::<Vec<_>>();
    if imports.is_empty() {
        return Vec::new();
    }

    let may_use_import = |token: &SyntaxToken| {
        !token.parent_ancestors().any(|node| {
            node.kind() == SyntaxKind::ImportSpecifier
                || (node.kind() == SyntaxKind::ExportsList
                    && node.child_node(SyntaxKind::ExportModule).is_some())
        })
    };
    let used_identifiers = std::iter::successors(doc.first_token(), SyntaxToken::next_token)
        .filter(|token| token.kind() == SyntaxKind::Identifier && may_use_import(token))
        .map(|token| normalize_identifier(token.text()))
        .collect::<HashSet<_>>();

    imports
        .into_iter()
        .filter_map(|identifier| {
            let external_name = identifier.ExternalName();
            let internal_name = identifier.InternalName();
            let name = internal_name
                .as_ref()
                .and_then(|name| identifier_text(name))
                .or_else(|| identifier_text(&external_name))?;
            if used_identifiers.contains(&name) {
                return None;
            }
            let end = internal_name.map_or(external_name.text_range(), |n| n.text_range()).end();
            Some(lsp_types::Diagnostic {
                range: to_lsp_range(TextRange::new(external_name.text_range().start(), end)),
                severity: Some(lsp_types::DiagnosticSeverity::HINT),
                tags: Some(vec![lsp_types::DiagnosticTag::UNNECESSARY]),
                message: format!("'{name}' is never used, remove it from the import"),
                ..Default::default()
            })
        })
        .collect()
}

#[cfg(all(test, any(feature = "preview-external", feature = "preview-engine")))]
mod preview_tests {
    use super::*;
    use i_slint_compiler::{ExperimentalFeature, ExperimentalFeatures, poll_ready};
    use std::assert_matches;

    #[test]
    fn initial_preview_configuration_sends_no_implicit_overrides() {
        for experimental_features in [ExperimentalFeatures::all(), Default::default()] {
            let mut compiler_config = crate::document_cache::CompilerConfiguration::default();
            compiler_config.compiler_config.style = Some("fluent".into());
            compiler_config.compiler_config.include_paths = vec![PathBuf::from("/include")];
            compiler_config.compiler_config.library_paths =
                HashMap::from([("widgets".into(), PathBuf::from("/widgets"))]);
            compiler_config.compiler_config.experimental_features = experimental_features;
            compiler_config.compiler_config.edition =
                Some(i_slint_compiler::project_file::SlintEdition::V1_19);
            compiler_config.format = crate::ByteFormat::Utf16;
            let (to_preview, messages) = crate::test::preview_capture();
            let mut session = EditorSession::new(compiler_config);
            session.attach_preview(to_preview, None, None);

            session.send_state_to_preview(0);

            let messages = messages.borrow();
            let configuration = messages.iter().find_map(|message| match message {
                LspToPreviewMessage::SetConfiguration { config } => Some(config),
                _ => None,
            });
            assert_eq!(
                configuration,
                Some(&PreviewConfig {
                    hide_ui: None,
                    overrides: Overrides::default(),
                    default_edition: None,
                    rust_macro_editions: Default::default(),
                    format_utf8: false,
                })
            );
        }
    }

    fn session_with_recording_previews()
    -> (EditorSession, [crate::test::CapturedPreviewMessages; 2]) {
        let captures = std::array::from_fn(|_| crate::test::preview_capture());
        let previews = captures.iter().map(|(to_preview, _)| to_preview.clone()).collect();
        let messages = captures.map(|(_, messages)| messages);
        let session = EditorSession::with_previews(crate::test::empty_document_cache(), previews);
        (session, messages)
    }

    #[test]
    fn known_project_files_are_sent_as_raw_contents_and_forgotten_on_deletion() {
        let (mut session, messages) = session_with_recording_previews();
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join(i_slint_compiler::project_file::FILE_NAME);
        let url = Url::from_file_path(&path).unwrap();
        std::fs::write(&path, r#"{"edition":"1.20"}"#).unwrap();
        let document_url = Url::from_file_path(directory.path().join("main.slint")).unwrap();
        poll_ready(session.maybe_update_active_project(&document_url)).unwrap();
        for messages in &messages {
            assert!(messages.borrow().iter().any(|message| matches!(message,
                LspToPreviewMessage::SetContents { url: sent, contents } if sent.url() == &url && contents == br#"{"edition":"1.20"}"#
            )));
            messages.borrow_mut().clear();
        }
        session.send_state_to_preview(0);
        assert!(messages[0].borrow().iter().any(|message| matches!(message,
            LspToPreviewMessage::SetContents { url: sent, contents } if sent.url() == &url && contents == br#"{"edition":"1.20"}"#
        )));
        assert!(messages[1].borrow().is_empty());
        for source in ["// changed comment\n{\"edition\":\"1.20\"}", "not valid JSON"] {
            for messages in &messages {
                messages.borrow_mut().clear();
            }
            std::fs::write(&path, source).unwrap();
            poll_ready(
                session.reload_active_project_file(SourcePath::new(&path), FileChangeKind::Changed),
            )
            .unwrap();
            for messages in &messages {
                assert!(messages.borrow().iter().any(|message| matches!(message,
                    LspToPreviewMessage::SetContents { url: sent, contents } if sent.url() == &url && contents == source.as_bytes()
                )));
            }
        }
        for messages in &messages {
            messages.borrow_mut().clear();
        }
        std::fs::remove_file(&path).unwrap();
        session.send_state_to_preview(0);
        assert!(messages[0].borrow().iter().any(|message| matches!(message,
            LspToPreviewMessage::SetContents { url: sent, contents } if sent.url() == &url && contents == b"not valid JSON"
        )));
        for messages in &messages {
            messages.borrow_mut().clear();
        }
        poll_ready(
            session.reload_active_project_file(SourcePath::new(&path), FileChangeKind::Deleted),
        )
        .unwrap();
        for messages in &messages {
            assert!(messages.borrow().iter().any(|message| matches!(message,
                LspToPreviewMessage::ForgetFile { url: sent } if sent == &url
            )));
        }
    }

    #[test]
    fn ordinary_document_updates_send_project_files_only_when_they_change() {
        let (mut session, messages) = session_with_recording_previews();
        let directory = tempfile::tempdir().unwrap();
        let manifest_path = directory.path().join(i_slint_compiler::project_file::FILE_NAME);
        let manifest_url = Url::from_file_path(&manifest_path).unwrap();
        let document_url = Url::from_file_path(directory.path().join("main.slint")).unwrap();
        for (version, manifest, expected) in [
            (1, r#"{"edition":"1.20"}"#, true),
            (2, r#"{"edition":"1.20"}"#, false),
            (3, r#"{"edition":"1.20","experimental-features":[]}"#, true),
        ] {
            std::fs::write(&manifest_path, manifest).unwrap();
            for messages in &messages {
                messages.borrow_mut().clear();
            }
            poll_ready(session.load_document(
                "export component Main {}".into(),
                document_url.clone(),
                Some(version),
            ))
            .unwrap();
            for messages in &messages {
                let sent = messages.borrow().iter().any(|message| matches!(message,
                    LspToPreviewMessage::SetContents { url, contents } if url.url() == &manifest_url && contents == manifest.as_bytes()
                ));
                assert_eq!(sent, expected);
            }
        }
    }

    #[test]
    fn preview_configuration_sends_explicit_overrides_without_manifest_settings() {
        let (mut session, messages) = session_with_recording_previews();
        let directory = tempfile::tempdir().unwrap();
        std::fs::write(
            directory.path().join(i_slint_compiler::project_file::FILE_NAME),
            r#"{"edition":"1.20","experimental-features":["match"]}"#,
        )
        .unwrap();
        session.set_startup_config_overrides(SessionConfigOverrides {
            compiler: Overrides { debug_info: Some(false), ..Default::default() },
            hide_ui: Some(true),
            ..Default::default()
        });
        poll_ready(session.set_workspace_config_overrides(SessionConfigOverrides {
            compiler: Overrides {
                const_scale_factor: Some(2.),
                project: ProjectFileData { include_paths: Some(Vec::new()), ..Default::default() },
                ..Default::default()
            },
            ..Default::default()
        }))
        .unwrap();
        let url = Url::from_file_path(directory.path().join("main.slint")).unwrap();
        poll_ready(session.load_document(
            "export component Main inherits Window {}".into(),
            url,
            None,
        ))
        .unwrap();
        let expected = session.effective_config_overrides();
        assert_eq!(session.preview_config.overrides, expected.compiler);
        assert_eq!(session.preview_config.hide_ui, Some(true));
        assert_eq!(session.preview_config.overrides.style, None);
        assert_eq!(
            session.document_cache.compiler_configuration().compiler_config.experimental_features,
            ExperimentalFeatures::from(ExperimentalFeature::Match)
        );
        for messages in messages {
            assert!(messages.borrow().iter().any(|message| matches!(message, LspToPreviewMessage::SetConfiguration { config } if config.overrides == expected.compiler)));
        }
    }

    fn assert_project_contents(
        messages: &crate::test::CapturedPreviewMessages,
        url: &Url,
        source: &str,
        version: SourceFileVersion,
    ) {
        let recorded = messages.borrow();
        let updates = recorded.iter().filter(|message| matches!(message, LspToPreviewMessage::SetContents { url: sent, contents } if sent.url() == url && sent.version() == &version && contents == source.as_bytes())).count();
        assert_eq!(updates, 1, "{recorded:?}");
    }

    #[test]
    fn project_file_buffers_are_transferred_without_entering_the_document_cache() {
        let (mut session, messages) = session_with_recording_previews();
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join(i_slint_compiler::project_file::FILE_NAME);
        let url = Url::from_file_path(&path).unwrap();
        std::fs::write(&path, r#"{"edition":"1.20"}"#).unwrap();
        for (index, (source, invalid)) in [
            (r#"{"edition":"1.20","experimental-features":["match"]}"#, false),
            ("{invalid", true),
            ("{", true),
            ("// buffer comment\n{\"edition\":\"1.20\"}", false),
        ]
        .into_iter()
        .enumerate()
        {
            for messages in &messages {
                messages.borrow_mut().clear();
            }
            let version = Some(index as i32 + 7);
            let diagnostics = if index == 0 {
                poll_ready(session.open_document(source.into(), url.clone(), version)).unwrap()
            } else {
                poll_ready(session.load_document(source.into(), url.clone(), version)).unwrap()
            };
            if let Some((_, actual_version, project_diagnostics)) =
                diagnostics.iter().find(|(diagnostic_url, _, _)| diagnostic_url == &url)
            {
                assert_eq!(*actual_version, version);
                assert_eq!(
                    project_diagnostics.iter().any(|diagnostic| diagnostic.severity
                        == Some(lsp_types::DiagnosticSeverity::ERROR)),
                    invalid
                );
            } else {
                assert!(!invalid);
            }
            assert!(session.document_cache.get_document(&url).is_none());
            assert_eq!(session.active_projects[&SourcePath::new(&path)].parsed.is_err(), invalid);
            for messages in &messages {
                assert_project_contents(messages, &url, source, version);
            }
            std::fs::write(&path, r#"{"edition":"1.20","experimental-features":[]}"#).unwrap();
            for (preview_index, messages) in messages.iter().enumerate() {
                messages.borrow_mut().clear();
                session.send_state_to_preview(preview_index);
                assert_project_contents(messages, &url, source, version);
                messages.borrow_mut().clear();
                session.send_files_to_preview(preview_index, std::slice::from_ref(&url));
                assert_project_contents(messages, &url, source, version);
            }
        }
    }

    #[test]
    fn unsaved_native_project_buffer_is_discovered_without_a_disk_file() {
        let (mut session, messages) = session_with_recording_previews();
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join(i_slint_compiler::project_file::FILE_NAME);
        let url = Url::from_file_path(&path).unwrap();
        assert!(!path.exists());
        assert!(SourcePath::from_url(&url).as_native_path().is_some());
        let contents = r#"{"edition":"1.20","experimental-features":["match"]}"#;
        poll_ready(session.open_document(contents.into(), url.clone(), Some(9))).unwrap();
        let source = Url::from_file_path(directory.path().join("main.slint")).unwrap();
        poll_ready(session.load_document("export component Main {}".into(), source, Some(1)))
            .unwrap();
        assert!(!path.exists());
        assert_eq!(session.active_projects[&SourcePath::new(&path)].version, Some(9));
        assert_eq!(
            session.document_cache.compiler_configuration().compiler_config.experimental_features,
            ExperimentalFeatures::from(ExperimentalFeature::Match)
        );
        assert!(session.document_cache.get_document(&url).is_none());
        for (preview_index, messages) in messages.iter().enumerate() {
            messages.borrow_mut().clear();
            session.send_state_to_preview(preview_index);
            assert_project_contents(messages, &url, contents, Some(9));
        }
    }

    #[test]
    fn unreadable_project_file_does_not_prevent_document_load() {
        let (mut session, messages) = session_with_recording_previews();
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join(i_slint_compiler::project_file::FILE_NAME);
        std::fs::create_dir(&path).unwrap();
        let project_url = Url::from_file_path(&path).unwrap();
        let document_url = Url::from_file_path(directory.path().join("main.slint")).unwrap();
        let diagnostics = poll_ready(session.load_document(
            "export component Main {}".into(),
            document_url.clone(),
            None,
        ))
        .unwrap();
        assert!(session.document_cache.get_document(&document_url).is_some());
        assert!(diagnostics.iter().any(|(url, _, diagnostics)| url == &project_url
            && diagnostics.iter().any(
                |diagnostic| diagnostic.severity == Some(lsp_types::DiagnosticSeverity::ERROR)
            )));
        for messages in &messages {
            assert!(messages.borrow().iter().any(|message| matches!(message, LspToPreviewMessage::ForgetFile { url } if url == &project_url)));
            assert!(!messages.borrow().iter().any(|message| matches!(message, LspToPreviewMessage::SetContents { url, .. } if url.url() == &project_url)));
        }
    }

    #[test]
    fn project_files_at_urls_apply_while_open() {
        let (mut session, messages) = session_with_recording_previews();
        let default_edition = SlintEdition { major: 1, minor: 18 };
        session.set_startup_config_overrides(SessionConfigOverrides {
            default_edition: Some(default_edition),
            ..Default::default()
        });
        poll_ready(session.reapply_effective_configuration()).unwrap();
        let include_paths = |session: &EditorSession| {
            session.document_cache.compiler_configuration().compiler_config.include_paths
        };
        let edition = |session: &EditorSession| {
            session.document_cache.compiler_configuration().compiler_config.edition
        };
        let default_include_paths = include_paths(&session);
        assert_eq!(edition(&session), Some(default_edition));
        for target in
            ["https://example.com/ui/slint-project.json", "vscode-vfs://host/ui/slint-project.json"]
        {
            let url = Url::parse(target).unwrap();
            let project = SourcePath::from_url(&url);
            let document = SourcePath::from_url(&url.join("nested/main.slint").unwrap());
            session.set_workspace_roots(vec![SourcePath::from_url(&url.join("/").unwrap())]);
            poll_ready(session.open_document(
                r#"{"edition":"1.19","include-paths":["lib"]}"#.into(),
                url.clone(),
                Some(1),
            ))
            .unwrap();
            assert!(session.document_cache.get_document(&url).is_none());
            assert_eq!(session.find_project_file_for(&document).unwrap(), Some(project.clone()));
            assert_ne!(include_paths(&session), default_include_paths);
            assert_eq!(edition(&session), Some(SlintEdition::V1_19));
            assert_eq!(session.active_project_file_paths().collect::<Vec<_>>(), [&project]);
            for messages in &messages {
                assert!(messages.borrow().iter().any(|message| matches!(message, LspToPreviewMessage::SetContents { url: sent, .. } if sent.url() == &url)));
            }

            poll_ready(session.close_document(url.clone())).unwrap();
            assert!(poll_ready(session.reload_document(url.clone())).unwrap().is_empty());
            assert_eq!(session.find_project_file_for(&document).unwrap(), None);
            assert_eq!(include_paths(&session), default_include_paths);
            assert_eq!(edition(&session), Some(default_edition));
            assert!(session.active_projects.is_empty());
            for messages in &messages {
                assert!(messages.borrow().iter().any(|message| matches!(message, LspToPreviewMessage::ForgetFile { url: sent } if sent == &url)));
            }
        }
    }

    #[test]
    fn source_discovery_transfers_known_invalid_project_contents_and_clears_settings() {
        let (mut session, messages) = session_with_recording_previews();
        let default_experimental =
            session.document_cache.compiler_configuration().compiler_config.experimental_features;
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join(i_slint_compiler::project_file::FILE_NAME);
        let url = Url::from_file_path(&path).unwrap();
        let document_url = Url::from_file_path(directory.path().join("main.slint")).unwrap();
        std::fs::write(&path, r#"{"edition":"1.20","experimental-features":["match"]}"#).unwrap();
        poll_ready(session.load_document(
            "export component Main {}".into(),
            document_url.clone(),
            Some(1),
        ))
        .unwrap();
        assert_eq!(
            session.document_cache.compiler_configuration().compiler_config.experimental_features,
            ExperimentalFeatures::from(ExperimentalFeature::Match)
        );
        let invalid = "// changed on disk\n{invalid";
        std::fs::write(&path, invalid).unwrap();
        for messages in &messages {
            messages.borrow_mut().clear();
        }
        poll_ready(session.load_document("export component Main {}".into(), document_url, Some(2)))
            .unwrap();
        assert!(session.active_projects[&SourcePath::new(&path)].parsed.is_err());
        assert_eq!(
            session.document_cache.compiler_configuration().compiler_config.experimental_features,
            default_experimental
        );
        assert_eq!(
            session.active_project_file_paths().collect::<Vec<_>>(),
            [&SourcePath::new(&path)]
        );
        for messages in &messages {
            assert_project_contents(messages, &url, invalid, None);
        }
    }

    #[test]
    fn watchers_and_source_discovery_preserve_open_project_buffers_until_close() {
        let (mut session, messages) = session_with_recording_previews();
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join(i_slint_compiler::project_file::FILE_NAME);
        let url = Url::from_file_path(&path).unwrap();
        let document_url = Url::from_file_path(directory.path().join("main.slint")).unwrap();
        std::fs::write(&path, r#"{"edition":"1.20"}"#).unwrap();
        let buffer = r#"{"edition":"1.20","experimental-features":["match"]}"#;
        poll_ready(session.open_document(buffer.into(), url.clone(), Some(4))).unwrap();
        for change in [FileChangeKind::Created, FileChangeKind::Changed, FileChangeKind::Deleted] {
            if !matches!(change, FileChangeKind::Deleted) {
                std::fs::write(&path, r#"{"edition":"1.20","experimental-features":[]}"#).unwrap();
            } else {
                std::fs::remove_file(&path).unwrap();
            }
            for messages in &messages {
                messages.borrow_mut().clear();
            }
            poll_ready(session.trigger_file_watcher(url.clone(), change)).unwrap();
            assert!(messages.iter().all(|messages| messages.borrow().is_empty()));
            poll_ready(session.load_document(
                "export component Main {}".into(),
                document_url.clone(),
                Some(1),
            ))
            .unwrap();
            assert_eq!(
                session.active_projects[&SourcePath::new(&path)].contents.as_deref(),
                Some(buffer.as_bytes())
            );
            assert_eq!(session.active_projects[&SourcePath::new(&path)].version, Some(4));
            assert_eq!(
                session
                    .document_cache
                    .compiler_configuration()
                    .compiler_config
                    .experimental_features,
                ExperimentalFeatures::from(ExperimentalFeature::Match)
            );
        }
        let disk = r#"{"edition":"1.20","experimental-features":[]}"#;
        std::fs::write(&path, disk).unwrap();
        for messages in &messages {
            messages.borrow_mut().clear();
        }
        poll_ready(session.close_document(url.clone())).unwrap();
        assert!(!session.document_is_open(&url));
        assert_eq!(session.active_projects[&SourcePath::new(&path)].version, None);
        assert_eq!(
            session.document_cache.compiler_configuration().compiler_config.experimental_features,
            ExperimentalFeatures::default()
        );
        for messages in &messages {
            assert_project_contents(messages, &url, disk, None);
        }
    }

    #[test]
    fn closing_project_buffer_removes_a_deletion_ignored_while_open() {
        let (mut session, messages) = session_with_recording_previews();
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join(i_slint_compiler::project_file::FILE_NAME);
        let url = Url::from_file_path(&path).unwrap();
        std::fs::write(&path, r#"{"edition":"1.20"}"#).unwrap();
        poll_ready(session.open_document(
            r#"{"edition":"1.20","experimental-features":["match"]}"#.into(),
            url.clone(),
            Some(3),
        ))
        .unwrap();
        for messages in &messages {
            messages.borrow_mut().clear();
        }
        std::fs::remove_file(&path).unwrap();
        assert!(
            poll_ready(session.trigger_file_watcher(url.clone(), FileChangeKind::Deleted))
                .unwrap()
                .is_empty()
        );
        assert!(session.active_projects.contains_key(&SourcePath::new(&path)));
        assert_eq!(
            session.active_project_file_paths().collect::<Vec<_>>(),
            [&SourcePath::new(&path)]
        );
        assert!(messages.iter().all(|messages| messages.borrow().is_empty()));
        let diagnostics = poll_ready(session.close_document(url.clone())).unwrap();
        assert!(!session.document_is_open(&url));
        assert!(!session.active_projects.contains_key(&SourcePath::new(&path)));
        assert!(session.active_project_file_paths().next().is_none());
        assert!(
            diagnostics.iter().any(|(diagnostic_url, version, diagnostics)| diagnostic_url == &url
                && version.is_none()
                && diagnostics.is_empty())
        );
        for messages in &messages {
            assert!(messages.borrow().iter().any(|message| matches!(message, LspToPreviewMessage::ForgetFile { url: sent } if sent == &url)));
        }
        std::fs::write(&path, "{invalid").unwrap();
        let source = Url::from_file_path(directory.path().join("main.slint")).unwrap();
        let diagnostics =
            poll_ready(session.load_document("export component Main {}".into(), source, Some(1)))
                .unwrap();
        assert!(diagnostics.iter().any(|(diagnostic_url, _, diagnostics)| diagnostic_url == &url
            && diagnostics.iter().any(
                |diagnostic| diagnostic.severity == Some(lsp_types::DiagnosticSeverity::ERROR)
            )));
    }

    #[test]
    fn closing_project_buffer_returns_cleared_conflict_diagnostics() {
        let (mut session, _) = session_with_recording_previews();
        let directory = tempfile::tempdir().unwrap();
        let mut manifests = Vec::new();
        for name in ["first", "second"] {
            let project = directory.path().join(name);
            std::fs::create_dir(&project).unwrap();
            let path = project.join(i_slint_compiler::project_file::FILE_NAME);
            std::fs::write(&path, r#"{"edition":"1.20","experimental-features":[]}"#).unwrap();
            let document_url = Url::from_file_path(project.join("main.slint")).unwrap();
            poll_ready(session.load_document(
                "export component Main {}".into(),
                document_url,
                Some(1),
            ))
            .unwrap();
            manifests.push(Url::from_file_path(path).unwrap());
        }
        let changed = poll_ready(session.open_document(
            r#"{"edition":"1.20","experimental-features":["match"]}"#.into(),
            manifests[0].clone(),
            Some(7),
        ))
        .unwrap();
        assert!(changed.iter().any(|(url, _, diagnostics)| {
            url == &manifests[1]
                && diagnostics
                    .iter()
                    .any(|diagnostic| diagnostic.message.contains("experimental features"))
        }));
        let closed = poll_ready(session.close_document(manifests[0].clone())).unwrap();
        for manifest in &manifests {
            assert!(closed.iter().any(|(url, version, diagnostics)| url == manifest
                && version.is_none()
                && diagnostics.is_empty()));
        }
        assert_eq!(
            session.document_cache.compiler_configuration().compiler_config.experimental_features,
            ExperimentalFeatures::default()
        );
    }

    #[test]
    fn unavailable_and_unknown_project_files_never_fall_back_to_disk_when_sent() {
        let (mut session, messages) = session_with_recording_previews();
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join(i_slint_compiler::project_file::FILE_NAME);
        let url = Url::from_file_path(&path).unwrap();
        std::fs::write(&path, r#"{"edition":"1.20"}"#).unwrap();
        for (preview_index, messages) in messages.iter().enumerate() {
            session.send_files_to_preview(preview_index, std::slice::from_ref(&url));
            assert_matches!(
                messages.borrow().as_slice(),
                [LspToPreviewMessage::ForgetFile { url: sent }] if sent == &url,
            );
        }
        poll_ready(session.maybe_update_active_project(&url)).unwrap();
        std::fs::remove_file(&path).unwrap();
        poll_ready(session.trigger_file_watcher(url.clone(), FileChangeKind::Changed)).unwrap();
        assert!(!session.active_projects.contains_key(&SourcePath::new(&path)));
        assert_eq!(
            session.active_project_file_paths().collect::<Vec<_>>(),
            [&SourcePath::new(&path)]
        );
        std::fs::write(&path, r#"{"edition":"1.20","experimental-features":["match"]}"#).unwrap();
        for (preview_index, messages) in messages.iter().enumerate() {
            messages.borrow_mut().clear();
            session.send_state_to_preview(preview_index);
            assert!(messages.borrow().iter().any(|message| matches!(message, LspToPreviewMessage::ForgetFile { url: sent } if sent == &url)));
            messages.borrow_mut().clear();
            session.send_files_to_preview(preview_index, std::slice::from_ref(&url));
            assert_matches!(
                messages.borrow().as_slice(),
                [LspToPreviewMessage::ForgetFile { url: sent }] if sent == &url,
            );
        }
        poll_ready(session.trigger_file_watcher(url.clone(), FileChangeKind::Created)).unwrap();
        assert!(session.active_projects.contains_key(&SourcePath::new(&path)));
        poll_ready(session.trigger_file_watcher(url, FileChangeKind::Deleted)).unwrap();
        assert!(!session.active_projects.contains_key(&SourcePath::new(&path)));
        assert!(session.active_project_file_paths().next().is_none());
    }

    #[test]
    fn primary_preview_accessors_return_the_first_connection() {
        let (mut session, _) = session_with_recording_previews();
        let component = PreviewComponent {
            url: crate::test::test_file_name("primary.slint").to_url().unwrap(),
            component: Some("Primary".into()),
        };

        session.show_preview(0, component.clone(), None);

        assert_eq!(session.primary_preview().to_show, Some(component));
        assert!(session.preview(1).unwrap().to_show.is_none());
    }

    #[test]
    fn attaching_preview_records_selection_without_sending_or_reloading() {
        let mut session =
            EditorSession::new(crate::document_cache::CompilerConfiguration::default());
        let (to_preview, messages) = crate::test::preview_capture();
        let component = PreviewComponent {
            url: crate::test::test_file_name("attached.slint").to_url().unwrap(),
            component: Some("Attached".into()),
        };
        let root = Url::parse("file:///attached/").unwrap();

        assert!(session.previews().is_empty());
        assert_eq!(
            session.attach_preview(
                to_preview,
                Some(component.clone()),
                Some(SourcePath::from_url(&root))
            ),
            0
        );
        assert_eq!(session.primary_preview().component(), Some(&component));
        assert_eq!(session.primary_preview().project_root(), Some(&SourcePath::from_url(&root)));
        assert!(session.pending_recompile.is_empty());
        assert!(messages.borrow().is_empty());

        session.send_state_to_preview(0);
        let messages = messages.borrow();
        for message_count in [
            messages
                .iter()
                .filter(|message| {
                    matches!(message,
                LspToPreviewMessage::OpenProject { root: Some(sent) } if sent == &root)
                })
                .count(),
            messages
                .iter()
                .filter(|message| matches!(message, LspToPreviewMessage::SetConfiguration { .. }))
                .count(),
            messages
                .iter()
                .filter(|message| {
                    matches!(message,
                LspToPreviewMessage::ShowPreview(sent) if sent == &component)
                })
                .count(),
        ] {
            assert_eq!(message_count, 1);
        }
    }

    #[test]
    fn import_callback_forwards_versioned_contents_and_preserves_none() {
        let directory = tempfile::tempdir().unwrap();
        let versioned_path = directory.path().join("versioned.slint");
        let fallback_path = directory.path().join("fallback.slint");
        std::fs::write(&fallback_path, "export component Fallback {}").unwrap();
        let expected_contents = "export component Versioned {}";
        let callback_path = versioned_path.clone();
        let config = crate::document_cache::CompilerConfiguration {
            open_import_callback: Some(Rc::new(move |path| {
                let callback_path = callback_path.clone();
                Box::pin(async move {
                    (path.as_native_path() == Some(callback_path.as_path()))
                        .then(|| Ok((Some(7), expected_contents.into())))
                })
            })),
            ..Default::default()
        };
        let mut session = EditorSession::new(config);
        let (to_preview, messages) = crate::test::preview_capture();
        session.attach_preview(to_preview, None, None);
        let callback = session
            .document_cache
            .configuration_with_import_callback()
            .open_import_callback
            .unwrap();

        let result = poll_ready(callback(SourcePath::File(versioned_path.clone())));
        assert_matches!(result, Some(Ok((Some(7), contents))) if contents == expected_contents);
        assert_matches!(
            messages.borrow().as_slice(),
            [LspToPreviewMessage::SetContents { url, contents }]
                if url.url() == &Url::from_file_path(&versioned_path).unwrap()
                    && url.version() == &Some(7)
                    && contents == expected_contents.as_bytes(),
        );

        messages.borrow_mut().clear();
        assert!(poll_ready(callback(SourcePath::File(fallback_path))).is_none());
        assert!(messages.borrow().is_empty());
    }

    #[test]
    fn invalid_preview_indexes_are_ignored() {
        let (mut session, messages) = session_with_recording_previews();
        let component = PreviewComponent {
            url: crate::test::test_file_name("missing.slint").to_url().unwrap(),
            component: None,
        };

        assert!(session.preview(2).is_none());
        assert!(session.preview_mut(2).is_none());
        session.send_to_preview(2, &LspToPreviewMessage::Quit);
        session.send_state_to_preview(2);
        session.send_files_to_preview(2, &[]);
        session.show_preview(2, component, None);

        assert!(messages.iter().all(|messages| messages.borrow().is_empty()));
        assert!(session.pending_recompile.is_empty());
    }

    #[test]
    fn shared_messages_are_broadcast_to_every_preview() {
        let (mut session, messages) = session_with_recording_previews();
        let invalidated_url = crate::test::test_file_name("invalidated.slint").to_url().unwrap();
        let deleted_url = crate::test::test_file_name("deleted.slint").to_url().unwrap();

        poll_ready(session.load_document_impl(
            "export component Shared {}".into(),
            invalidated_url.clone(),
            Some(1),
        ));
        poll_ready(session.load_document_impl(
            "export component Deleted {}".into(),
            deleted_url.clone(),
            Some(1),
        ));
        session.send_to_previews(&LspToPreviewMessage::SetConfiguration {
            config: PreviewConfig::default(),
        });
        poll_ready(session.drop_document(invalidated_url)).unwrap();
        poll_ready(session.delete_document(deleted_url)).unwrap();

        for messages in messages {
            let messages = messages.borrow();
            assert!(
                messages
                    .iter()
                    .any(|message| { matches!(message, LspToPreviewMessage::SetContents { .. }) })
            );
            assert!(messages.iter().any(|message| {
                matches!(message, LspToPreviewMessage::InvalidateContents { .. })
            }));
            assert!(
                messages
                    .iter()
                    .any(|message| matches!(message, LspToPreviewMessage::ForgetFile { .. }))
            );
            assert!(
                messages
                    .iter()
                    .any(|message| matches!(message, LspToPreviewMessage::SetConfiguration { .. }))
            );
        }
    }

    #[test]
    fn preview_state_and_files_are_sent_only_to_the_requested_preview() {
        let (mut session, messages) = session_with_recording_previews();
        let temp_directory = tempfile::tempdir().unwrap();
        let path = temp_directory.path().join("requested.slint");
        let source =
            r#"export component Requested { Image { source: @image-url("requested.png"); } }"#;
        std::fs::write(&path, source).unwrap();
        let (url, _) = crate::test::load(&mut session, &path, source);
        let component = PreviewComponent { url, component: Some("Requested".into()) };
        let asset = temp_directory.path().join("requested.png");
        std::fs::write(&asset, []).unwrap();

        session.show_preview(1, component.clone(), None);
        for recorded_messages in &messages {
            recorded_messages.borrow_mut().clear();
        }

        session.send_state_to_preview(1);
        session.send_files_to_preview(1, &[Url::from_file_path(asset).unwrap()]);

        assert!(messages[0].borrow().is_empty());
        let secondary_messages = messages[1].borrow();
        assert!(
            secondary_messages
                .iter()
                .any(|message| matches!(message, LspToPreviewMessage::SetConfiguration { .. }))
        );
        assert!(secondary_messages.iter().any(|message| {
            matches!(message, LspToPreviewMessage::ShowPreview(current) if current == &component)
        }));
        assert!(
            secondary_messages
                .iter()
                .any(|message| matches!(message, LspToPreviewMessage::SetContents { .. }))
        );
        assert!(session.primary_preview().to_show.is_none());
        assert_eq!(session.preview(1).unwrap().to_show, Some(component));
    }

    #[test]
    fn preview_replay_sends_selected_root_before_contents_configuration_and_component() {
        let directory = tempfile::tempdir().unwrap();
        let root = Url::from_directory_path(directory.path()).unwrap();
        let root_manifest = directory.path().join(i_slint_compiler::project_file::FILE_NAME);
        let root_manifest_url = Url::from_file_path(&root_manifest).unwrap();
        let nested_directory = directory.path().join("ui");
        std::fs::create_dir(&nested_directory).unwrap();
        let nested_manifest = nested_directory.join(i_slint_compiler::project_file::FILE_NAME);
        let nested_manifest_url = Url::from_file_path(&nested_manifest).unwrap();
        std::fs::write(&root_manifest, r#"{"edition":"1.20","include-paths":["outer"]}"#).unwrap();
        std::fs::write(&nested_manifest, r#"{"edition":"1.20","include-paths":["inner"]}"#)
            .unwrap();
        let source = nested_directory.join("main.slint");
        let component = PreviewComponent {
            url: Url::from_file_path(&source).unwrap(),
            component: Some("Main".into()),
        };
        let (mut session, messages) = session_with_recording_previews();
        poll_ready(session.load_document(
            "export component Root inherits Window {}".into(),
            Url::from_file_path(directory.path().join("root.slint")).unwrap(),
            None,
        ))
        .unwrap();
        poll_ready(session.load_document(
            "export component Main inherits Window {}".into(),
            component.url.clone(),
            None,
        ))
        .unwrap();
        assert_eq!(
            session.active_project_file_paths().collect::<Vec<_>>(),
            [&SourcePath::new(&root_manifest), &SourcePath::new(&nested_manifest)]
        );
        session.show_preview(0, component.clone(), Some(SourcePath::from_url(&root)));
        messages[0].borrow_mut().clear();

        session.send_state_to_preview(0);
        let replay = messages[0].borrow();
        assert_matches!(
            replay.first(),
            Some(LspToPreviewMessage::OpenProject { root: Some(sent) }) if sent == &root,
        );
        let manifest_index = replay.iter().position(|message| {
            matches!(message, LspToPreviewMessage::SetContents { url, contents }
                if url.url() == &root_manifest_url && contents.as_slice() == br#"{"edition":"1.20","include-paths":["outer"]}"#)
        }).unwrap();
        let nested_manifest_index = replay.iter().position(|message| {
            matches!(message, LspToPreviewMessage::SetContents { url, contents }
                if url.url() == &nested_manifest_url && contents.as_slice() == br#"{"edition":"1.20","include-paths":["inner"]}"#)
        }).unwrap();
        let configuration_index = replay
            .iter()
            .position(|message| matches!(message, LspToPreviewMessage::SetConfiguration { .. }))
            .unwrap();
        let component_index = replay.iter().position(|message| {
            matches!(message, LspToPreviewMessage::ShowPreview(sent) if sent == &component)
        }).unwrap();
        assert!(manifest_index < configuration_index);
        assert!(nested_manifest_index < configuration_index);
        assert!(configuration_index < component_index);
        drop(replay);

        let next_component =
            PreviewComponent { url: component.url.clone(), component: Some("Other".into()) };
        messages[0].borrow_mut().clear();
        session.show_preview(0, next_component.clone(), Some(SourcePath::from_url(&root)));
        assert_matches!(
            messages[0].borrow().as_slice(),
            [LspToPreviewMessage::ShowPreview(sent)] if sent == &next_component,
        );

        session.show_preview(0, next_component.clone(), None);
        messages[0].borrow_mut().clear();
        session.send_state_to_preview(0);
        let replay = messages[0].borrow();
        assert_matches!(replay.first(), Some(LspToPreviewMessage::OpenProject { root: None }));
        assert!(replay.iter().any(|message| {
            matches!(message, LspToPreviewMessage::SetContents { url, .. }
                if url.url() == &root_manifest_url)
        }));
        assert!(replay.iter().any(|message| {
            matches!(message, LspToPreviewMessage::ShowPreview(sent) if sent == &next_component)
        }));
    }

    #[test]
    fn changing_root_and_component_replays_only_the_new_selection() {
        let (mut session, messages) = session_with_recording_previews();
        let component_url = crate::test::test_file_name("selection.slint").to_url().unwrap();
        let initial_component =
            PreviewComponent { url: component_url.clone(), component: Some("Initial".into()) };
        let initial_root = Url::parse("file:///initial/").unwrap();
        session.show_preview(0, initial_component, Some(SourcePath::from_url(&initial_root)));

        let next_root = Url::parse("file:///next/").unwrap();
        for (root, name) in [(Some(next_root), "Next"), (None, "Cleared")] {
            messages[0].borrow_mut().clear();
            let component =
                PreviewComponent { url: component_url.clone(), component: Some(name.into()) };
            session.show_preview(0, component.clone(), root.as_ref().map(SourcePath::from_url));

            let captured = messages[0].borrow();
            assert_eq!(
                captured
                    .iter()
                    .filter(|message| matches!(message,
                        LspToPreviewMessage::OpenProject { root: sent } if sent == &root))
                    .count(),
                1
            );
            assert_eq!(
                captured
                    .iter()
                    .filter(|message| matches!(
                        message,
                        LspToPreviewMessage::SetConfiguration { .. }
                    ))
                    .count(),
                1
            );
            assert_eq!(
                captured
                    .iter()
                    .filter(|message| matches!(message,
                        LspToPreviewMessage::ShowPreview(sent) if sent == &component))
                    .count(),
                1
            );
            assert_eq!(
                captured
                    .iter()
                    .filter(|message| matches!(message, LspToPreviewMessage::ShowPreview(_)))
                    .count(),
                1
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use i_slint_compiler::project_file::FILE_NAME;
    use i_slint_compiler::{ExperimentalFeatures, poll_ready};
    use tempfile::TempDir;

    #[test]
    fn unused_imports_are_hints() {
        let directory = TempDir::new().unwrap();
        let url = Url::from_file_path(directory.path().join("main.slint")).unwrap();
        let content = r#"import { Button, CheckBox as Check, LineEdit, Slider, SpinBox, Palette } from "std-widgets.slint";
import {
    ComboBox, // comment
    Switch
} from "std-widgets.slint";
import { Nope } from "std-widgets.slint";
import { Missing } from "missing.slint";
export { SpinBox }
export { Slider } from "std-widgets.slint";
export component Main inherits Window {
    background: Palette.background;
    Button { }
    Check { }
}
"#;
        let diagnostics =
            poll_ready(session().open_document(content.into(), url.clone(), Some(1))).unwrap();
        let hints = |uri: &Url| {
            diagnostics
                .iter()
                .filter(|(u, ..)| u == uri)
                .flat_map(|(.., d)| d)
                .filter(|d| d.severity == Some(lsp_types::DiagnosticSeverity::HINT))
                .map(|d| (d.message.as_str(), d.range, d.tags.clone()))
                .collect::<Vec<_>>()
        };
        let unused = |name: &str, line, start, end| {
            (
                format!("'{name}' is never used, remove it from the import"),
                lsp_types::Range::new(
                    lsp_types::Position::new(line, start),
                    lsp_types::Position::new(line, end),
                ),
                Some(vec![lsp_types::DiagnosticTag::UNNECESSARY]),
            )
        };
        let expected = [
            unused("LineEdit", 0, 36, 44),
            unused("Slider", 0, 46, 52),
            unused("ComboBox", 2, 4, 12),
            unused("Switch", 3, 4, 10),
        ];
        assert_eq!(
            hints(&url),
            expected.iter().map(|(m, r, t)| (m.as_str(), *r, t.clone())).collect::<Vec<_>>()
        );
        for (uri, ..) in diagnostics.iter().filter(|(uri, ..)| uri.scheme() == "builtin") {
            assert_eq!(hints(uri), [], "{uri}");
        }
    }

    #[test]
    fn project_file_lookup_uses_nearest_workspace_boundary() {
        let directory = TempDir::new().unwrap();
        let workspace = directory.path().join("workspace");
        let nested = workspace.join("ui");
        let source = nested.join("deep/main.slint");
        std::fs::create_dir_all(source.parent().unwrap()).unwrap();
        let outside_manifest = directory.path().join(FILE_NAME);
        let workspace_manifest = workspace.join(FILE_NAME);
        let nested_manifest = nested.join(FILE_NAME);
        for manifest in [&outside_manifest, &workspace_manifest, &nested_manifest] {
            std::fs::write(manifest, "{}").unwrap();
        }
        let mut editor_session = session();
        editor_session.set_workspace_roots(vec![SourcePath::new(workspace)]);
        for (removed, expected) in [
            (None, Some(nested_manifest.as_path())),
            (Some(nested_manifest.as_path()), Some(workspace_manifest.as_path())),
            (Some(workspace_manifest.as_path()), None),
        ] {
            if let Some(removed) = removed {
                std::fs::remove_file(removed).unwrap();
            }
            assert_eq!(
                editor_session.find_project_file_for(&SourcePath::new(&source)).unwrap(),
                expected.map(SourcePath::new)
            );
        }
    }

    #[test]
    fn project_file_lookup_finds_an_open_buffer_without_a_disk_file() {
        let directory = TempDir::new().unwrap();
        let manifest = directory.path().join(FILE_NAME);
        let source = SourcePath::new(directory.path().join("main.slint"));
        let url = Url::from_file_path(&manifest).unwrap();
        let mut editor_session = session();
        assert_eq!(editor_session.find_project_file_for(&source).unwrap(), None);
        poll_ready(editor_session.open_document("{}".into(), url.clone(), Some(1))).unwrap();
        assert_eq!(
            editor_session.find_project_file_for(&source).unwrap(),
            Some(SourcePath::new(&manifest))
        );
        poll_ready(editor_session.close_document(url)).unwrap();
        assert_eq!(editor_session.find_project_file_for(&source).unwrap(), None);
    }

    #[cfg(unix)]
    #[test]
    fn project_file_lookup_reports_filesystem_errors() {
        let directory = TempDir::new().unwrap();
        let manifest = directory.path().join(FILE_NAME);
        std::os::unix::fs::symlink(&manifest, &manifest).unwrap();
        let source = SourcePath::new(directory.path().join("main.slint"));
        assert!(session().find_project_file_for(&source).is_err());
    }

    /// Makes the project file at `path` active, as if a document under it had been loaded.
    fn add_project_file(session: &mut EditorSession, path: &std::path::Path) {
        let source = SourcePath::new(path);
        let state = poll_ready(ProjectFileState::load(&source, session.document_cache.format));
        session.project_file_paths.push(source.clone());
        session.active_projects.insert(source, state);
    }

    fn session() -> EditorSession {
        let config = crate::document_cache::CompilerConfiguration {
            compiler_config: {
                let mut compiler_config =
                    crate::document_cache::CompilerConfiguration::default().compiler_config;
                compiler_config.style = Some("fluent".into());
                compiler_config
            },
            ..Default::default()
        };
        let mut session = EditorSession::new(config);
        session.attach_preview(
            crate::LspToPreviews::with_one(crate::DummyLspToPreview::default()),
            None,
            None,
        );
        session
    }

    fn write_document(path: &std::path::Path) {
        std::fs::write(path, r#"export component Main inherits Window { }"#).unwrap();
    }

    fn load_document(session: &mut EditorSession, path: &std::path::Path) -> crate::Result<()> {
        let url = Url::from_file_path(path).unwrap();
        let content = std::fs::read_to_string(path).unwrap();
        poll_ready(session.load_document(content, url, None)).map(|_| ())
    }

    fn open_document(session: &mut EditorSession, path: &std::path::Path) -> crate::Result<()> {
        let url = Url::from_file_path(path).unwrap();
        let content = std::fs::read_to_string(path).unwrap();
        poll_ready(session.open_document(content, url, None)).map(|_| ())
    }

    fn cached_text(session: &EditorSession, path: &std::path::Path) -> Option<String> {
        session
            .document_cache
            .get_document(&Url::from_file_path(path).unwrap())
            .and_then(|document| document.node.as_ref())
            .map(|node| node.text().to_string())
    }

    #[test]
    fn configuration_changes_preserve_open_documents_with_encoded_urls() {
        let temp = TempDir::new().unwrap();
        let document = temp.path().join("editing.slint");
        write_document(&document);
        let normalized_url = Url::from_file_path(&document).unwrap();
        let encoded_url =
            Url::parse(&normalized_url.as_str().replace("editing.slint", "editing.%73lint"))
                .unwrap();
        assert_ne!(encoded_url, normalized_url);
        let mut session = session();
        poll_ready(session.open_document(
            "export component Unsaved {}".into(),
            encoded_url.clone(),
            Some(7),
        ))
        .unwrap();
        poll_ready(session.reapply_effective_configuration()).unwrap();
        assert!(cached_text(&session, &document).unwrap().contains("Unsaved"));
        assert_eq!(session.document_cache.document_version(&encoded_url), Some(7));
        assert_eq!(session.document_roots(), HashSet::from([normalized_url]));
        poll_ready(session.trigger_file_watcher(
            Url::from_file_path(&document).unwrap(),
            FileChangeKind::Changed,
        ))
        .unwrap();
        assert!(cached_text(&session, &document).unwrap().contains("Unsaved"));
    }

    #[test]
    fn discovering_a_project_uses_editor_contents_before_disk_contents() {
        let temp = TempDir::new().unwrap();
        let document = temp.path().join("editing.slint");
        let disk_dependency = temp.path().join("disk-only.slint");
        std::fs::write(temp.path().join(FILE_NAME), r#"{ "edition": "1.20" }"#).unwrap();
        std::fs::write(&document, r#"import { DiskOnly } from "disk-only.slint"; export component Main inherits DiskOnly {}"#).unwrap();
        std::fs::write(&disk_dependency, "export component DiskOnly inherits DoesNotExist {}")
            .unwrap();
        let mut session = session();
        let diagnostics = poll_ready(session.open_document(
            "export component Unsaved {}".into(),
            Url::from_file_path(&document).unwrap(),
            Some(7),
        ))
        .unwrap();
        assert!(cached_text(&session, &document).unwrap().contains("Unsaved"));
        assert!(cached_text(&session, &disk_dependency).is_none());
        assert!(
            !diagnostics
                .iter()
                .any(|(url, _, _)| url == &Url::from_file_path(&disk_dependency).unwrap())
        );
    }

    #[test]
    fn loading_a_new_disk_file_clears_invalidated_dependent_diagnostics() {
        let temp = TempDir::new().unwrap();
        let dependency = temp.path().join("new.slint");
        let dependent = temp.path().join("dependent.slint");
        let dependent_url = Url::from_file_path(&dependent).unwrap();
        let mut session = session();
        poll_ready(session.load_document_impl(
            r#"import { New } from "new.slint"; export component Main inherits New {}"#.into(),
            dependent_url.clone(),
            None,
        ));
        write_document(&dependency);
        let diagnostics =
            poll_ready(session.reload_document(Url::from_file_path(&dependency).unwrap())).unwrap();
        assert!(
            diagnostics
                .iter()
                .any(|(url, _, diagnostics)| url == &dependent_url && diagnostics.is_empty())
        );
    }

    #[test]
    fn project_main_files_load_imports_without_discovering_other_projects() {
        let temp = TempDir::new().unwrap();
        let entry_directory = temp.path().join("main");
        std::fs::create_dir(&entry_directory).unwrap();
        let project = temp.path().join(FILE_NAME);
        let document = temp.path().join("editing.slint");
        let entry = entry_directory.join("main.slint");
        let dependency = entry_directory.join("dependency.slint");
        std::fs::write(&project, r#"{ "edition": "1.20", "main": "main/main.slint" }"#).unwrap();
        std::fs::write(entry_directory.join(FILE_NAME), r#"{ "edition": "1.20" }"#).unwrap();
        std::fs::write(&entry, r#"import { Dependency } from "dependency.slint"; export component Main inherits Dependency {}"#).unwrap();
        std::fs::write(&dependency, "export component Dependency {}").unwrap();
        write_document(&document);
        let mut session = session();
        open_document(&mut session, &document).unwrap();
        for path in [&entry, &dependency] {
            assert!(cached_text(&session, path).is_some());
            assert!(!session.open_urls.contains(&Url::from_file_path(path).unwrap()));
        }
        assert_eq!(
            session.active_project_file_paths().collect::<Vec<_>>(),
            [&SourcePath::new(&project)]
        );

        std::fs::write(&dependency, "export component Changed {}").unwrap();
        poll_ready(session.trigger_file_watcher(
            Url::from_file_path(&dependency).unwrap(),
            FileChangeKind::Changed,
        ))
        .unwrap();
        let entry_url = Url::from_file_path(&entry).unwrap();
        assert!(session.pending_recompile.contains(&entry_url));
        let encoded_url =
            Url::parse(&entry_url.as_str().replace("main.slint", "main.%73lint")).unwrap();
        let diagnostics = poll_ready(session.reload_document(encoded_url)).unwrap();
        assert!(diagnostics.iter().any(|(_, _, diagnostics)| {
            diagnostics.iter().any(|diagnostic| diagnostic.message.contains("Dependency"))
        }));
        assert!(cached_text(&session, &dependency).unwrap().contains("Changed"));
        assert_eq!(
            session.active_project_file_paths().collect::<Vec<_>>(),
            [&SourcePath::new(&project)]
        );
    }

    #[test]
    fn closing_a_main_file_restores_disk_contents_and_version() {
        let temp = TempDir::new().unwrap();
        let entry = temp.path().join("main.slint");
        let document = temp.path().join("editing.slint");
        std::fs::write(
            temp.path().join(FILE_NAME),
            r#"{ "edition": "1.20", "main": "main.slint" }"#,
        )
        .unwrap();
        write_document(&entry);
        write_document(&document);
        let mut session = session();
        open_document(&mut session, &document).unwrap();
        let entry_url = Url::from_file_path(&entry).unwrap();
        poll_ready(session.open_document(
            "export component Unsaved {}".into(),
            entry_url.clone(),
            Some(42),
        ))
        .unwrap();
        poll_ready(session.reapply_effective_configuration()).unwrap();
        assert!(cached_text(&session, &entry).unwrap().contains("Unsaved"));
        poll_ready(session.close_document(entry_url.clone())).unwrap();
        assert!(cached_text(&session, &entry).unwrap().contains("Main"));
        assert_eq!(session.document_cache.document_version(&entry_url), None);
        assert!(!session.open_urls.contains(&entry_url));
    }

    #[test]
    fn closing_a_main_file_reports_errors_from_disk_on_queued_reload() {
        let temp = TempDir::new().unwrap();
        let entry = temp.path().join("main.slint");
        std::fs::write(
            temp.path().join(FILE_NAME),
            r#"{ "edition": "1.20", "main": "main.slint" }"#,
        )
        .unwrap();
        std::fs::write(&entry, "export component Main inherits DoesNotExist {}").unwrap();
        let entry_url = Url::from_file_path(&entry).unwrap();
        let mut session = session();
        poll_ready(session.open_document(
            "export component Unsaved {}".into(),
            entry_url.clone(),
            Some(3),
        ))
        .unwrap();
        poll_ready(session.close_document(entry_url.clone())).unwrap();
        assert!(session.pending_recompile.contains(&entry_url));
        for _ in 0..2 {
            let diagnostics = poll_ready(session.reload_document(entry_url.clone())).unwrap();
            assert!(diagnostics.iter().any(|(url, _, diagnostics)| {
                url == &entry_url
                    && diagnostics
                        .iter()
                        .any(|diagnostic| diagnostic.message.contains("DoesNotExist"))
            }));
        }
        std::fs::write(
            temp.path().join(FILE_NAME),
            r#"{ "edition": "1.20", "main": "main.slint" }"#,
        )
        .unwrap();
        poll_ready(session.reload_active_project_file(
            SourcePath::new(temp.path().join(FILE_NAME)),
            FileChangeKind::Changed,
        ))
        .unwrap();
        let diagnostics = poll_ready(session.reload_document(entry_url.clone())).unwrap();
        assert!(diagnostics.iter().any(|(url, _, diagnostics)| url == &entry_url
            && diagnostics.iter().any(|diagnostic| diagnostic.message.contains("DoesNotExist"))));
    }

    #[test]
    fn changed_and_removed_main_files_retain_shared_and_open_documents() {
        let temp = TempDir::new().unwrap();
        let project_directories = [temp.path().join("first"), temp.path().join("second")];
        let entries = [temp.path().join("shared.slint"), temp.path().join("replacement.slint")];
        let dependency = temp.path().join("dependency.slint");
        std::fs::write(&dependency, "export component Dependency {}").unwrap();
        for entry in &entries {
            std::fs::write(entry, r#"import { Dependency } from "dependency.slint"; export component Main inherits Dependency {}"#).unwrap();
        }
        let mut session = session();
        for directory in &project_directories {
            std::fs::create_dir(directory).unwrap();
            std::fs::write(
                directory.join(FILE_NAME),
                r#"{ "edition": "1.20", "main": "../shared.slint" }"#,
            )
            .unwrap();
            let document = directory.join("editing.slint");
            write_document(&document);
            open_document(&mut session, &document).unwrap();
        }
        let first_project = project_directories[0].join(FILE_NAME);
        std::fs::write(&first_project, r#"{ "edition": "1.20", "main": "../replacement.slint" }"#)
            .unwrap();
        poll_ready(
            session.reload_active_project_file(
                SourcePath::new(&first_project),
                FileChangeKind::Changed,
            ),
        )
        .unwrap();
        for path in entries.iter().chain(core::iter::once(&dependency)) {
            assert!(cached_text(&session, path).is_some());
        }
        poll_ready(session.reload_active_project_file(
            SourcePath::new(project_directories[1].join(FILE_NAME)),
            FileChangeKind::Deleted,
        ))
        .unwrap();
        assert!(cached_text(&session, &entries[0]).is_none());
        assert!(cached_text(&session, &dependency).is_some());
        let replacement_url = Url::from_file_path(&entries[1]).unwrap();
        poll_ready(session.open_document(
            "export component Unsaved {}".into(),
            replacement_url,
            Some(3),
        ))
        .unwrap();
        let diagnostics =
            poll_ready(session.reload_active_project_file(
                SourcePath::new(&first_project),
                FileChangeKind::Deleted,
            ))
            .unwrap();
        assert!(cached_text(&session, &entries[1]).unwrap().contains("Unsaved"));
        assert!(cached_text(&session, &dependency).is_none());
        assert!(
            diagnostics
                .iter()
                .any(|(url, _, diagnostics)| url == &Url::from_file_path(&dependency).unwrap()
                    && diagnostics.is_empty())
        );
        for directory in &project_directories {
            assert!(cached_text(&session, &directory.join("editing.slint")).is_some());
        }
    }

    #[cfg(any(feature = "preview-builtin", feature = "preview-external"))]
    #[test]
    fn removed_main_file_is_retained_by_preview() {
        let temp = TempDir::new().unwrap();
        let project = temp.path().join(FILE_NAME);
        let entry = temp.path().join("main.slint");
        let document = temp.path().join("editing.slint");
        std::fs::write(&project, r#"{ "edition": "1.20", "main": "main.slint" }"#).unwrap();
        write_document(&entry);
        write_document(&document);
        let mut session = session();
        open_document(&mut session, &document).unwrap();
        let entry_url = Url::from_file_path(&entry).unwrap();
        let encoded_url =
            Url::parse(&entry_url.as_str().replace("main.slint", "main.%73lint")).unwrap();
        session.show_preview(0, PreviewComponent { url: encoded_url, component: None }, None);
        assert!(session.pending_recompile.contains(&entry_url));
        poll_ready(
            session.reload_active_project_file(SourcePath::new(&project), FileChangeKind::Deleted),
        )
        .unwrap();
        assert!(cached_text(&session, &entry).is_some());
        assert!(session.pending_recompile.contains(&entry_url));
        poll_ready(session.drop_document(entry_url.clone())).unwrap();
        assert!(session.pending_recompile.contains(&entry_url));
    }

    #[test]
    fn discovers_all_project_files_up_to_the_workspace_root() {
        let temp = TempDir::new().unwrap();
        let top_project_path = temp.path().join(FILE_NAME);
        let nested_directory = temp.path().join("a/b");
        std::fs::create_dir_all(&nested_directory).unwrap();
        let nested_project_path = nested_directory.join(FILE_NAME);
        let document_path = nested_directory.join("main.slint");
        std::fs::write(&top_project_path, r#"{ "edition": "1.20", "include-paths": ["top"] }"#)
            .unwrap();
        std::fs::write(
            &nested_project_path,
            r#"{ "edition": "1.20", "include-paths": ["nested"] }"#,
        )
        .unwrap();
        write_document(&document_path);

        let mut session = session();
        session.set_workspace_roots(vec![SourcePath::new(temp.path())]);
        load_document(&mut session, &document_path).unwrap();

        assert_eq!(
            session.active_project_file_paths().collect::<Vec<_>>(),
            [&SourcePath::new(&top_project_path), &SourcePath::new(&nested_project_path)]
        );
        assert_eq!(
            session.document_cache.compiler_configuration().compiler_config.include_paths,
            vec![temp.path().join("top"), nested_directory.join("nested")]
        );
    }

    #[test]
    fn discovery_checks_the_workspace_root_and_stops_there() {
        let directory = TempDir::new().unwrap();
        let workspace = directory.path().join("workspace");
        let source_directory = workspace.join("ui");
        std::fs::create_dir_all(&source_directory).unwrap();
        let outside_project = directory.path().join(FILE_NAME);
        let workspace_project = workspace.join(FILE_NAME);
        let source = source_directory.join("main.slint");
        std::fs::write(&outside_project, "{").unwrap();
        std::fs::write(&workspace_project, r#"{"edition":"1.20","include-paths":["include"]}"#)
            .unwrap();
        write_document(&source);

        let mut bounded = session();
        bounded.set_workspace_roots(vec![SourcePath::new(workspace.clone())]);
        load_document(&mut bounded, &source).unwrap();
        assert_eq!(
            bounded.active_project_file_paths().collect::<Vec<_>>(),
            [&SourcePath::new(&workspace_project)]
        );

        std::fs::remove_file(&workspace_project).unwrap();
        let mut without_project = session();
        without_project.set_workspace_roots(vec![SourcePath::new(workspace)]);
        load_document(&mut without_project, &source).unwrap();
        assert!(without_project.active_project_file_paths().next().is_none());
    }

    #[test]
    fn files_without_a_containing_workspace_check_only_siblings() {
        let directory = TempDir::new().unwrap();
        let source_directory = directory.path().join("ui");
        std::fs::create_dir(&source_directory).unwrap();
        std::fs::write(directory.path().join(FILE_NAME), "{").unwrap();
        let source = source_directory.join("main.slint");
        write_document(&source);

        for roots in [Vec::new(), vec![directory.path().join("other")]] {
            let mut editor_session = session();
            editor_session.set_workspace_roots(roots.into_iter().map(SourcePath::new).collect());
            load_document(&mut editor_session, &source).unwrap();
            assert!(editor_session.active_project_file_paths().next().is_none());
        }

        let sibling_project = source_directory.join(FILE_NAME);
        std::fs::write(&sibling_project, r#"{"edition":"1.20"}"#).unwrap();
        let mut editor_session = session();
        load_document(&mut editor_session, &source).unwrap();
        assert_eq!(
            editor_session.active_project_file_paths().collect::<Vec<_>>(),
            [&SourcePath::new(&sibling_project)]
        );
    }

    #[test]
    fn overlapping_and_multiple_workspace_roots_remain_independent() {
        let directory = TempDir::new().unwrap();
        let outer = directory.path().join("outer");
        let inner = outer.join("inner");
        let inner_source_directory = inner.join("ui");
        let other = directory.path().join("other");
        std::fs::create_dir_all(&inner_source_directory).unwrap();
        std::fs::create_dir(&other).unwrap();
        std::fs::write(outer.join(FILE_NAME), "{").unwrap();
        let inner_source = inner_source_directory.join("main.slint");
        let other_source = other.join("main.slint");
        write_document(&inner_source);
        write_document(&other_source);
        let roots = vec![outer, inner.clone(), other.clone()];

        let mut editor_session = session();
        editor_session.set_workspace_roots(roots.iter().map(SourcePath::new).collect());
        load_document(&mut editor_session, &inner_source).unwrap();
        assert!(editor_session.active_project_file_paths().next().is_none());

        let inner_project = inner.join(FILE_NAME);
        let other_project = other.join(FILE_NAME);
        std::fs::write(&inner_project, r#"{"edition":"1.20","include-paths":["inner-include"]}"#)
            .unwrap();
        std::fs::write(&other_project, r#"{"edition":"1.20","include-paths":["other-include"]}"#)
            .unwrap();
        let mut editor_session = session();
        editor_session.set_workspace_roots(roots.into_iter().map(SourcePath::new).collect());
        load_document(&mut editor_session, &inner_source).unwrap();
        load_document(&mut editor_session, &other_source).unwrap();
        assert_eq!(
            editor_session.active_project_file_paths().collect::<HashSet<_>>(),
            HashSet::from([&SourcePath::new(&inner_project), &SourcePath::new(&other_project)])
        );
        assert_eq!(
            editor_session
                .document_cache
                .compiler_configuration()
                .compiler_config
                .include_paths
                .iter()
                .cloned()
                .collect::<HashSet<_>>(),
            HashSet::from([inner.join("inner-include"), other.join("other-include")])
        );
    }

    #[test]
    fn omitted_project_settings_keep_session_defaults() {
        let temp = TempDir::new().unwrap();
        let project_path = temp.path().join(FILE_NAME);
        let document_path = temp.path().join("main.slint");
        std::fs::write(&project_path, r#"{ "edition": "1.20", "include-paths": ["include"] }"#)
            .unwrap();
        write_document(&document_path);

        let mut session = session();
        load_document(&mut session, &document_path).unwrap();

        assert_eq!(
            session
                .document_cache
                .compiler_configuration()
                .compiler_config
                .style
                .as_deref()
                .unwrap_or_default(),
            "fluent"
        );
        assert_eq!(
            session.document_cache.compiler_configuration().compiler_config.include_paths,
            vec![temp.path().join("include")]
        );
    }

    #[test]
    fn equal_project_settings_and_additive_paths_have_no_diagnostics() {
        let temp = TempDir::new().unwrap();
        let mut session = session();
        for name in ["first", "second"] {
            let directory = temp.path().join(name);
            std::fs::create_dir_all(&directory).unwrap();
            let path = directory.join(FILE_NAME);
            std::fs::write(&path, r#"{"edition":"1.20","experimental-features":[],"include-paths":["include"],"library-paths":{"shared":"../shared"}}"#).unwrap();
            add_project_file(&mut session, &path);
        }
        let diagnostics = poll_ready(session.reapply_effective_configuration()).unwrap();
        assert_eq!(diagnostics.len(), 2);
        assert!(diagnostics.iter().all(|(_, _, warnings)| warnings.is_empty()));
        assert_eq!(
            session.document_cache.compiler_configuration().compiler_config.include_paths.len(),
            2
        );
    }

    #[test]
    fn library_conflict_diagnostics_name_the_project_supplying_the_library() {
        let temp = TempDir::new().unwrap();
        let mut session = session();
        let mut project_paths = Vec::new();
        for (name, libraries) in [
            ("first", serde_json::json!({"unrelated": "first-lib"})),
            ("second", serde_json::json!({"shared": "second-lib"})),
            ("third", serde_json::json!({"shared": "third-lib"})),
        ] {
            let directory = temp.path().join(name);
            std::fs::create_dir_all(&directory).unwrap();
            let path = directory.join(FILE_NAME);
            std::fs::write(
                &path,
                serde_json::json!({"edition": "1.20", "library-paths": libraries}).to_string(),
            )
            .unwrap();
            add_project_file(&mut session, &path);
            project_paths.push(path);
        }
        let diagnostics = poll_ready(session.reapply_effective_configuration()).unwrap();
        let warnings = &diagnostics
            .iter()
            .find(|(url, _, _)| url == &Url::from_file_path(&project_paths[2]).unwrap())
            .unwrap()
            .2;
        assert_eq!(warnings.len(), 1);
        assert!(
            warnings[0].message.contains(&format!("project file {}", project_paths[1].display()))
        );
        let diagnostics =
            poll_ready(session.set_workspace_config_overrides(SessionConfigOverrides {
                compiler: Overrides {
                    project: ProjectFileData {
                        library_paths: Some(HashMap::from([(
                            "shared".into(),
                            temp.path().join("third/third-lib"),
                        )])),
                        ..Default::default()
                    },
                    ..Default::default()
                },
                ..Default::default()
            }))
            .unwrap();
        // The override replaces the projects' `shared` library, as it does when compiling.
        for project_path in &project_paths {
            let warnings = &diagnostics
                .iter()
                .find(|(url, _, _)| url == &Url::from_file_path(project_path).unwrap())
                .unwrap()
                .2;
            assert!(warnings.is_empty(), "{warnings:?}");
        }
        let library_paths =
            &session.document_cache.compiler_configuration().compiler_config.library_paths;
        assert_eq!(library_paths["shared"], temp.path().join("third/third-lib"));
        assert!(library_paths.contains_key("unrelated"));
    }

    #[test]
    fn a_configured_edition_applies_without_a_project_file() {
        let edition = i_slint_compiler::project_file::SlintEdition { major: 1, minor: 18 };
        let mut session = session();
        poll_ready(session.set_workspace_config_overrides(SessionConfigOverrides {
            compiler: Overrides {
                project: ProjectFileData { edition: Some(edition), ..Default::default() },
                ..Default::default()
            },
            ..Default::default()
        }))
        .unwrap();
        assert_eq!(
            session.document_cache.compiler_configuration().compiler_config.edition,
            Some(edition)
        );
        assert_eq!(session.preview_config.overrides.project.edition, Some(edition));
    }

    #[test]
    fn the_default_edition_applies_only_without_a_project_file() {
        let default_edition = SlintEdition { major: 1, minor: 18 };
        let edition = |session: &EditorSession| {
            session.document_cache.compiler_configuration().compiler_config.edition
        };
        let temp = TempDir::new().unwrap();
        let mut session = session();
        session.set_workspace_roots(vec![SourcePath::new(temp.path())]);
        poll_ready(session.set_workspace_config_overrides(SessionConfigOverrides {
            default_edition: Some(default_edition),
            ..Default::default()
        }))
        .unwrap();
        assert_eq!(edition(&session), Some(default_edition));
        assert_eq!(session.preview_config.default_edition, Some(default_edition));

        std::fs::write(temp.path().join(FILE_NAME), r#"{"edition":"1.19"}"#).unwrap();
        let path = temp.path().join("main.slint");
        write_document(&path);
        load_document(&mut session, &path).unwrap();
        assert_eq!(edition(&session), Some(SlintEdition::V1_19));
    }

    #[test]
    fn the_edition_of_a_slint_macro_applies() {
        let temp = TempDir::new().unwrap();
        let url = Url::from_file_path(temp.path().join("main.rs")).unwrap();
        let mut session = session();
        let current = SlintEdition::current().to_string();
        for (content, expected) in [
            (r#"slint::slint!{ #[edition = "1.18"] export component A {} }"#, Some("1.18")),
            (r#"slint::slint!{ export component A {} }"#, None),
            (
                r#"slint::slint!{ #[edition = "1.20"] export component A {} }"#,
                Some(current.as_str()),
            ),
        ] {
            poll_ready(session.load_document(content.into(), url.clone(), Some(1))).unwrap();
            let expected = expected.map(|e| e.parse::<SlintEdition>().unwrap());
            assert_eq!(
                session.document_cache.compiler_configuration().compiler_config.edition,
                expected,
                "{content}"
            );
            assert_eq!(
                session.preview_config.rust_macro_editions.get(&url).copied(),
                expected,
                "{content}"
            );
        }
        assert_eq!(session.preview_config.overrides.project.edition, None);

        poll_ready(session.delete_document(url.clone())).unwrap();
        assert_eq!(session.document_cache.compiler_configuration().compiler_config.edition, None);
        assert!(session.preview_config.rust_macro_editions.is_empty());
    }

    #[test]
    fn the_edition_reaches_the_preview_and_a_conflict_is_reported() {
        let temp = TempDir::new().unwrap();
        let outer = temp.path().join(FILE_NAME);
        let inner_directory = temp.path().join("nested");
        std::fs::create_dir_all(&inner_directory).unwrap();
        let inner = inner_directory.join(FILE_NAME);
        std::fs::write(&outer, r#"{ "edition": "1.20" }"#).unwrap();
        std::fs::write(&inner, r#"{ "edition": "1.18" }"#).unwrap();
        let mut session = session();
        for path in [&outer, &inner] {
            add_project_file(&mut session, path);
        }

        let diagnostics = poll_ready(session.reapply_effective_configuration()).unwrap();

        assert_eq!(
            session.document_cache.compiler_configuration().compiler_config.edition,
            Some(i_slint_compiler::project_file::SlintEdition::current())
        );
        let inner_url = Url::from_file_path(&inner).unwrap();
        let (_, _, warnings) = diagnostics.iter().find(|(url, _, _)| url == &inner_url).unwrap();
        assert_eq!(warnings.len(), 2, "{warnings:?}");
        assert!(warnings[0].message.contains("edition '1.18'"), "{warnings:?}");
        assert!(warnings[1].message.contains("'edition' is 1.18, so"), "{warnings:?}");
        let outer_url = Url::from_file_path(&outer).unwrap();
        let (_, _, warnings) = diagnostics.iter().find(|(url, _, _)| url == &outer_url).unwrap();
        assert!(warnings.is_empty(), "{warnings:?}");
    }

    #[test]
    fn project_diagnostics_follow_final_configuration_and_clear() {
        let temp = TempDir::new().unwrap();
        let outer = temp.path().join(FILE_NAME);
        let inner_directory = temp.path().join("nested");
        std::fs::create_dir_all(&inner_directory).unwrap();
        let inner = inner_directory.join(FILE_NAME);
        let document = inner_directory.join("main.slint");
        write_document(&document);
        std::fs::write(
            &outer,
            r#"{"edition":"1.20","experimental-features":["match"],"library-paths":{"widgets":"outer"}}"#,
        )
        .unwrap();
        std::fs::write(&inner, r#"{"edition":"1.20","experimental-features":[],"include-paths":["include"],"library-paths":{"widgets":"inner","other":"other"}}"#).unwrap();
        let mut session = session();
        for path in [&outer, &inner] {
            add_project_file(&mut session, path);
        }
        let recompute = |session: &mut EditorSession| {
            poll_ready(session.reapply_effective_configuration()).unwrap()
        };
        let warnings_for = |diagnostics: &VersionedDiagnostics, path: &std::path::Path| {
            diagnostics
                .iter()
                .find(|(url, _, _)| url == &Url::from_file_path(path).unwrap())
                .unwrap()
                .2
                .clone()
        };
        let diagnostics = recompute(&mut session);
        assert!(warnings_for(&diagnostics, &outer).is_empty());
        let warnings = warnings_for(&diagnostics, &inner);
        assert_eq!(warnings.len(), 2);
        assert!(warnings.iter().all(|warning| warning.message.contains("project file")));
        let diagnostics = poll_ready(session.update_project_file_contents(
            SourcePath::new(&inner),
            std::fs::read(&inner).unwrap(),
            None,
        ))
        .unwrap();
        assert!(diagnostics.is_empty());
        session.set_startup_config_overrides(SessionConfigOverrides {
            compiler: Overrides {
                project: ProjectFileData {
                    experimental_features: Some(ExperimentalFeatures::default()),
                    include_paths: Some(Vec::new()),
                    library_paths: Some(HashMap::new()),
                    ..Default::default()
                },
                ..Default::default()
            },
            ..Default::default()
        });
        let diagnostics = recompute(&mut session);
        let warnings = warnings_for(&diagnostics, &outer);
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0].message.contains("startup configuration override"));
        // The paths of the projects add to the empty override paths, so only the projects conflict.
        let warnings = warnings_for(&diagnostics, &inner);
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0].message.contains(&format!("project file {}", outer.display())));
        let diagnostics =
            poll_ready(session.set_workspace_config_overrides(SessionConfigOverrides {
                compiler: Overrides { project: ProjectFileData::default(), ..Default::default() },
                ..Default::default()
            }))
            .unwrap();
        assert!(!warnings_for(&diagnostics, &outer).is_empty());
        session.workspace_config_overrides.compiler.project.include_paths =
            Some(vec![temp.path().join("workspace")]);
        session.workspace_config_overrides.compiler.project.library_paths =
            Some(HashMap::from([("other".into(), temp.path().join("workspace-lib"))]));
        let diagnostics = recompute(&mut session);
        // The override replaces the inner project's `other` library without a warning.
        let warnings = warnings_for(&diagnostics, &inner);
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0].message.contains("library 'widgets'"));
        let config = &session.document_cache.compiler_configuration().compiler_config;
        assert_eq!(
            config.include_paths,
            vec![temp.path().join("workspace"), inner_directory.join("include")]
        );
        assert_eq!(config.library_paths["other"], temp.path().join("workspace-lib"));
        session.workspace_config_overrides.compiler.project.include_paths = Some(Vec::new());
        session.workspace_config_overrides.compiler.project.library_paths = Some(HashMap::new());
        let diagnostics = recompute(&mut session);
        assert_eq!(warnings_for(&diagnostics, &inner).len(), 1);
        let diagnostics = poll_ready(session.load_document(
            std::fs::read_to_string(&document).unwrap(),
            Url::from_file_path(&document).unwrap(),
            Some(1),
        ))
        .unwrap();
        assert!(!diagnostics.iter().any(|(url, _, _)| {
            [&outer, &inner].iter().any(|path| url == &Url::from_file_path(path).unwrap())
        }));
        std::fs::write(&inner, "invalid").unwrap();
        let diagnostics = poll_ready(
            session.reload_active_project_file(SourcePath::new(&inner), FileChangeKind::Changed),
        )
        .unwrap();
        assert_eq!(
            warnings_for(&diagnostics, &inner)[0].severity,
            Some(lsp_types::DiagnosticSeverity::ERROR)
        );
        let diagnostics =
            poll_ready(session.trigger_file_watcher(
                Url::from_file_path(&inner).unwrap(),
                FileChangeKind::Deleted,
            ))
            .unwrap();
        assert!(warnings_for(&diagnostics, &inner).is_empty());
        session.set_startup_config_overrides(Default::default());
        let diagnostics =
            poll_ready(session.set_workspace_config_overrides(Default::default())).unwrap();
        assert!(warnings_for(&diagnostics, &outer).is_empty());
    }

    #[test]
    fn config_overrides_add_to_the_project_paths_and_fall_back_when_removed() {
        let temp = TempDir::new().unwrap();
        let project_path = temp.path().join(FILE_NAME);
        let document_path = temp.path().join("main.slint");
        std::fs::write(
            &project_path,
            r#"{ "edition": "1.20", "include-paths": ["project"], "library-paths": {"project": "project-lib"} }"#,
        )
        .unwrap();
        write_document(&document_path);

        let mut session = session();
        let project_paths = vec![temp.path().join("project")];
        let project_libraries =
            HashMap::from([("project".into(), temp.path().join("project-lib"))]);
        let with_project_paths =
            |paths: &Vec<PathBuf>| [paths.clone(), project_paths.clone()].concat();
        let with_project_libraries = |libraries: &HashMap<String, PathBuf>| {
            let mut libraries = libraries.clone();
            libraries.extend(project_libraries.clone());
            libraries
        };
        let startup_paths = vec![temp.path().join("startup")];
        let startup_libraries =
            HashMap::from([("startup".into(), temp.path().join("startup-lib"))]);
        session.set_startup_config_overrides(SessionConfigOverrides {
            compiler: Overrides {
                project: ProjectFileData {
                    include_paths: Some(startup_paths.clone()),
                    library_paths: Some(startup_libraries.clone()),
                    experimental_features: Some(ExperimentalFeatures::all()),
                    ..Default::default()
                },
                style: Some("cosmic".into()),
                ..Default::default()
            },
            ..Default::default()
        });
        load_document(&mut session, &document_path).unwrap();

        for (paths, libraries) in [
            (
                vec![temp.path().join("workspace")],
                HashMap::from([("workspace".into(), temp.path().join("workspace-lib"))]),
            ),
            (Vec::new(), HashMap::new()),
        ] {
            poll_ready(session.set_workspace_config_overrides(SessionConfigOverrides {
                compiler: Overrides {
                    project: ProjectFileData {
                        include_paths: Some(paths.clone()),
                        library_paths: Some(libraries.clone()),
                        experimental_features: Some(ExperimentalFeatures::default()),
                        ..Default::default()
                    },
                    style: Some("cupertino".into()),
                    ..Default::default()
                },
                ..Default::default()
            }))
            .unwrap();
            assert_eq!(
                session.document_cache.compiler_configuration().compiler_config.include_paths,
                with_project_paths(&paths)
            );
            assert_eq!(
                session.document_cache.compiler_configuration().compiler_config.library_paths,
                with_project_libraries(&libraries)
            );
            assert_eq!(
                session
                    .document_cache
                    .compiler_configuration()
                    .compiler_config
                    .style
                    .as_deref()
                    .unwrap_or_default(),
                "cupertino"
            );
            assert!(
                session
                    .document_cache
                    .compiler_configuration()
                    .compiler_config
                    .experimental_features
                    .is_empty()
            );
        }
        poll_ready(session.set_workspace_config_overrides(Default::default())).unwrap();
        assert_eq!(
            session.document_cache.compiler_configuration().compiler_config.include_paths,
            with_project_paths(&startup_paths)
        );
        assert_eq!(
            session.document_cache.compiler_configuration().compiler_config.library_paths,
            with_project_libraries(&startup_libraries)
        );
        assert_eq!(
            session
                .document_cache
                .compiler_configuration()
                .compiler_config
                .style
                .as_deref()
                .unwrap_or_default(),
            "cosmic"
        );
        assert_eq!(
            session.document_cache.compiler_configuration().compiler_config.experimental_features,
            ExperimentalFeatures::all()
        );
        session.set_startup_config_overrides(Default::default());
        poll_ready(session.set_workspace_config_overrides(Default::default())).unwrap();
        assert_eq!(
            session.document_cache.compiler_configuration().compiler_config.include_paths,
            project_paths
        );
        assert_eq!(
            session.document_cache.compiler_configuration().compiler_config.library_paths,
            project_libraries
        );
        assert_eq!(
            session
                .document_cache
                .compiler_configuration()
                .compiler_config
                .style
                .clone()
                .unwrap_or_default(),
            "fluent"
        );
    }

    #[test]
    fn workspace_hide_ui_wins_when_supplied() {
        for (startup, workspace, expected) in [
            (Some(true), Some(false), Some(false)),
            (Some(false), Some(true), Some(true)),
            (Some(true), None, Some(true)),
            (None, Some(false), Some(false)),
            (Some(true), Some(true), Some(true)),
        ] {
            let mut overrides = SessionConfigOverrides { hide_ui: startup, ..Default::default() };
            overrides.merge(SessionConfigOverrides { hide_ui: workspace, ..Default::default() });
            assert_eq!(overrides.hide_ui, expected);
        }
    }

    #[test]
    fn settings_of_several_project_files_are_merged() {
        let temp = TempDir::new().unwrap();
        let project_a = temp.path().join("project-a");
        let project_b = temp.path().join("project-b");
        std::fs::create_dir_all(&project_a).unwrap();
        std::fs::create_dir_all(&project_b).unwrap();
        let document_a = project_a.join("main.slint");
        let document_b = project_b.join("main.slint");
        std::fs::write(
            project_a.join(FILE_NAME),
            r#"{ "edition": "1.20", "$schema": "schema-a", "main": "main.slint", "include-paths": ["include-a"] }"#,
        )
        .unwrap();
        std::fs::write(
            project_b.join(FILE_NAME),
            r#"{ "edition": "1.20", "include-paths": ["include-b"], "library-paths": {"widgets": "lib.slint"} }"#,
        )
        .unwrap();
        write_document(&document_a);
        write_document(&document_b);

        let mut session = session();
        session.set_workspace_roots(vec![
            SourcePath::new(project_a.clone()),
            SourcePath::new(project_b.clone()),
        ]);
        load_document(&mut session, &document_a).unwrap();
        load_document(&mut session, &document_b).unwrap();

        // Both are equally deep, so the include paths keep the order they were discovered in.
        assert_eq!(
            session.document_cache.compiler_configuration().compiler_config.include_paths,
            vec![project_a.join("include-a"), project_b.join("include-b")]
        );
        assert_eq!(
            session.document_cache.compiler_configuration().compiler_config.library_paths,
            HashMap::from([("widgets".to_string(), project_b.join("lib.slint"))])
        );
        let (merged, _) = session.merged_project_data(Default::default());
        assert_eq!(merged.schema, None);
        assert_eq!(merged.main, None);
        assert_eq!(merged.experimental_features, None);
        assert_eq!(
            session.active_projects[&SourcePath::new(project_a.join(FILE_NAME))]
                .parsed
                .as_ref()
                .unwrap()
                .main(),
            Some(SourcePath::new(document_a))
        );
    }

    #[test]
    fn invalid_project_recovery_preserves_equal_depth_precedence() {
        let temp = TempDir::new().unwrap();
        let mut session = session();
        session.set_workspace_roots(vec![SourcePath::new(temp.path())]);
        let mut project_paths = Vec::new();
        for (directory, include_path) in [("first", "first-include"), ("second", "second-include")]
        {
            let directory = temp.path().join(directory);
            std::fs::create_dir_all(&directory).unwrap();
            let project_path = directory.join(FILE_NAME);
            std::fs::write(
                &project_path,
                format!(r#"{{ "edition": "1.20", "include-paths": ["{include_path}"] }}"#),
            )
            .unwrap();
            let document_path = directory.join("main.slint");
            write_document(&document_path);
            load_document(&mut session, &document_path).unwrap();
            project_paths.push(project_path);
        }

        for path in &project_paths {
            std::fs::write(path, "{").unwrap();
            poll_ready(
                session.reload_active_project_file(SourcePath::new(path), FileChangeKind::Changed),
            )
            .unwrap();
        }
        assert!(session.active_projects.values().all(|state| state.parsed.is_err()));
        assert_eq!(
            session.active_project_file_paths().cloned().collect::<Vec<_>>(),
            project_paths.iter().map(SourcePath::new).collect::<Vec<_>>()
        );

        for path in project_paths.iter().rev() {
            let include_path =
                if path == &project_paths[0] { "first-include" } else { "second-include" };
            std::fs::write(
                path,
                format!(r#"{{ "edition": "1.20", "include-paths": ["{include_path}"] }}"#),
            )
            .unwrap();
            poll_ready(
                session.reload_active_project_file(SourcePath::new(path), FileChangeKind::Changed),
            )
            .unwrap();
        }
        assert_eq!(
            session.document_cache.compiler_configuration().compiler_config.include_paths,
            vec![
                project_paths[0].parent().unwrap().join("first-include"),
                project_paths[1].parent().unwrap().join("second-include")
            ]
        );
    }

    #[test]
    fn a_conflicting_library_path_stays_with_the_broadest_project_file() {
        let temp = TempDir::new().unwrap();
        let outer = temp.path().to_path_buf();
        let inner = outer.join("nested");
        std::fs::create_dir_all(&inner).unwrap();
        std::fs::write(
            outer.join(FILE_NAME),
            r#"{ "edition": "1.20", "library-paths": {"widgets": "outer.slint"} }"#,
        )
        .unwrap();
        std::fs::write(
            inner.join(FILE_NAME),
            r#"{ "edition": "1.20", "library-paths": {"widgets": "inner.slint"} }"#,
        )
        .unwrap();
        write_document(&outer.join("main.slint"));
        write_document(&inner.join("main.slint"));

        let mut session = session();
        session.set_workspace_roots(vec![SourcePath::new(outer.clone())]);
        load_document(&mut session, &inner.join("main.slint")).unwrap();
        load_document(&mut session, &outer.join("main.slint")).unwrap();

        assert_eq!(
            session.document_cache.compiler_configuration().compiler_config.library_paths,
            HashMap::from([("widgets".to_string(), outer.join("outer.slint"))])
        );
    }

    #[test]
    fn invalid_initial_project_file_does_not_prevent_document_load() {
        let temp = TempDir::new().unwrap();
        let project_path = temp.path().join(FILE_NAME);
        let document_path = temp.path().join("main.slint");
        std::fs::write(&project_path, "{\n  \"é\": false,\n  invalid\n}").unwrap();
        write_document(&document_path);

        let document_url = Url::from_file_path(&document_path).unwrap();
        let project_url = Url::from_file_path(&project_path).unwrap();
        for reload in [false, true] {
            let mut session = session();
            let diagnostics = if reload {
                poll_ready(session.reload_document(document_url.clone()))
            } else {
                poll_ready(session.load_document(
                    std::fs::read_to_string(&document_path).unwrap(),
                    document_url.clone(),
                    None,
                ))
            }
            .unwrap();
            assert!(session.document_cache.get_document(&document_url).is_some());
            assert!(diagnostics.iter().any(|(url, _, diagnostics)| {
                url == &project_url
                    && diagnostics.iter().any(|diagnostic| {
                        diagnostic.severity == Some(lsp_types::DiagnosticSeverity::ERROR)
                            && diagnostic.range.start.line == 2
                            && diagnostic.range.start.character == 2
                            && diagnostic.message == "key must be a string"
                            && diagnostic.source.is_none()
                    })
            }));
            assert_eq!(
                session.active_project_file_paths().next(),
                Some(&SourcePath::new(&project_path))
            );
        }
    }

    #[test]
    fn active_project_file_recovers_after_invalid_change() {
        let temp = TempDir::new().unwrap();
        let project_path = temp.path().join(FILE_NAME);
        let document_path = temp.path().join("main.slint");
        std::fs::write(&project_path, r#"{ "edition": "1.20", "include-paths": ["first"] }"#)
            .unwrap();
        write_document(&document_path);

        let mut session = session();
        open_document(&mut session, &document_path).unwrap();
        let document_url = Url::from_file_path(&document_path).unwrap();
        let project_url = Url::from_file_path(&project_path).unwrap();

        std::fs::write(&project_path, "{").unwrap();
        poll_ready(session.trigger_file_watcher(project_url.clone(), FileChangeKind::Changed))
            .unwrap();

        assert!(
            session
                .document_cache
                .compiler_configuration()
                .compiler_config
                .include_paths
                .is_empty()
        );
        assert_eq!(
            session.active_project_file_paths().collect::<Vec<_>>(),
            [&SourcePath::new(&project_path)]
        );
        assert!(session.pending_recompile.contains(&document_url));

        std::fs::write(&project_path, r#"{ "edition": "1.20", "include-paths": ["second"] }"#)
            .unwrap();
        poll_ready(session.trigger_file_watcher(project_url, FileChangeKind::Changed)).unwrap();

        assert_eq!(
            session.document_cache.compiler_configuration().compiler_config.include_paths,
            vec![temp.path().join("second")]
        );
        assert!(session.pending_recompile.contains(&document_url));
    }

    #[test]
    fn watcher_registers_created_and_changed_project_files() {
        for change in [FileChangeKind::Created, FileChangeKind::Changed] {
            let directory = TempDir::new().unwrap();
            let document = directory.path().join("main.slint");
            write_document(&document);
            let mut session = session();
            open_document(&mut session, &document).unwrap();
            assert!(session.active_project_file_paths().next().is_none());
            let path = directory.path().join(FILE_NAME);
            std::fs::write(&path, r#"{"edition":"1.20","include-paths":["created"]}"#).unwrap();
            poll_ready(session.trigger_file_watcher(Url::from_file_path(&path).unwrap(), change))
                .unwrap();
            assert_eq!(
                session.active_project_file_paths().collect::<Vec<_>>(),
                [&SourcePath::new(&path)]
            );
            assert_eq!(
                session.document_cache.compiler_configuration().compiler_config.include_paths,
                [directory.path().join("created")]
            );
        }
    }

    #[test]
    fn a_deleted_project_file_is_dropped() {
        let temp = TempDir::new().unwrap();
        let project_path = temp.path().join(FILE_NAME);
        let document_path = temp.path().join("main.slint");
        std::fs::write(&project_path, r#"{ "edition": "1.20", "include-paths": ["first"] }"#)
            .unwrap();
        write_document(&document_path);

        let mut session = session();
        open_document(&mut session, &document_path).unwrap();
        let document_url = Url::from_file_path(&document_path).unwrap();
        let project_url = Url::from_file_path(&project_path).unwrap();

        std::fs::remove_file(&project_path).unwrap();
        let diagnostics =
            poll_ready(session.trigger_file_watcher(project_url.clone(), FileChangeKind::Deleted))
                .unwrap();
        assert!(
            diagnostics.iter().any(|(url, _, warnings)| url == &project_url && warnings.is_empty())
        );

        assert_eq!(session.active_project_file_paths().next(), None);
        assert!(
            session
                .document_cache
                .compiler_configuration()
                .compiler_config
                .include_paths
                .is_empty()
        );
        assert!(session.pending_recompile.contains(&document_url));

        std::fs::write(&project_path, r#"{ "edition": "1.20", "include-paths": ["second"] }"#)
            .unwrap();
        poll_ready(session.trigger_file_watcher(project_url.clone(), FileChangeKind::Created))
            .unwrap();

        assert_eq!(
            session.active_project_file_paths().collect::<Vec<_>>(),
            [&SourcePath::new(&project_path)]
        );
        assert_eq!(
            session.document_cache.compiler_configuration().compiler_config.include_paths,
            vec![temp.path().join("second")]
        );

        std::fs::remove_file(&project_path).unwrap();
        let diagnostics = poll_ready(session.reload_document(project_url.clone())).unwrap();
        assert!(
            diagnostics.iter().any(|(url, _, errors)| url == &project_url && !errors.is_empty())
        );
    }
}
