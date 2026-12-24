// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

// cSpell: ignore inlines namedreference
#![doc = include_str!("README.md")]
#![doc(html_logo_url = "https://slint.dev/logo/slint-logo-square-light.svg")]
#![cfg_attr(docsrs, feature(doc_cfg))]
// It would be nice to keep the compiler free of unsafe code
#![deny(unsafe_code)]
#![cfg_attr(not(feature = "std"), no_std)]

extern crate alloc;

#[cfg(feature = "proc_macro_span")]
extern crate proc_macro;

#[cfg(feature = "std")]
use core::future::Future;
#[cfg(feature = "std")]
use core::pin::Pin;
#[cfg(feature = "std")]
use std::cell::RefCell;
#[cfg(feature = "std")]
use std::collections::HashMap;
#[cfg(feature = "std")]
use std::rc::Rc;

#[cfg(feature = "std")]
mod builtin_elements;
#[macro_use]
pub mod builtin_functions;
#[cfg(feature = "std")]
pub mod builtin_macros;
#[cfg(feature = "std")]
pub mod data_uri;
#[cfg(feature = "std")]
pub mod diagnostics;
#[cfg(feature = "std")]
pub mod element_type;
pub mod embedded_resources;
#[cfg(feature = "std")]
pub mod experimental_features;
#[cfg(feature = "std")]
pub mod expression_tree;
pub mod expression_types;
#[cfg(feature = "std")]
pub mod fileaccess;
#[cfg(feature = "std")]
pub mod generator;
pub mod langtype;
#[cfg(feature = "std")]
pub mod layout;
#[cfg(feature = "std")]
pub mod lexer;
#[cfg(feature = "std")]
pub mod literals;
pub mod llr;
#[cfg(feature = "std")]
pub mod lookup;
#[cfg(feature = "std")]
pub mod namedreference;
pub mod names;
pub mod native_class;
#[cfg(feature = "std")]
pub mod object_tree;
#[cfg(feature = "std")]
pub mod parser;
#[cfg(feature = "std")]
pub mod project_file;
pub mod property_analysis;
pub mod source_path;
#[cfg(feature = "std")]
pub mod symbol_counters;
pub mod translations;
#[cfg(feature = "std")]
pub mod typeloader;
pub mod typeregister;

#[cfg(feature = "std")]
pub mod passes;

#[cfg(feature = "std")]
use crate::generator::OutputFormat;
#[cfg(feature = "std")]
pub use experimental_features::{ExperimentalFeature, ExperimentalFeatures};
#[cfg(feature = "std")]
use source_path::SourcePath;

/// Specify how the resources are embedded by the compiler
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[cfg(feature = "std")]
pub enum EmbedResourcesKind {
    /// Embeds nothing (only useful for interpreter)
    Nothing,
    /// Only embed builtin resources (such as widget assets shipped with Slint).
    ///
    /// User resources are loaded from their absolute path at run-time.
    OnlyBuiltinResources,
    /// Don't embed resources, but list them in the Document as if they were embedded.
    ///
    /// Used by tools such as the LSP that need to know about all resources without embedding them.
    ListAllResources,
    /// Embed the content of all image resources in the binary as-is (a compressed PNG stays
    /// compressed), to be decoded at run-time.
    EmbedAllResources,
    #[cfg(feature = "renderer-software")]
    /// Pre-process images and fonts at compile time and embed them as uncompressed pixel data,
    /// ready to be drawn by the software renderer without any decoding at run-time.
    ///
    /// Useful for MCUs with no file system and little RAM.
    /// Only the Slint software renderer can use these resources; Skia and FemtoVG can't.
    EmbedTextures,
}

/// This enum specifies the default translation context when no context is explicitly
/// specified in the `@tr("context" => ...)` macro.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[non_exhaustive]
#[cfg(feature = "std")]
pub enum DefaultTranslationContext {
    /// The default translation context is the component name in which the `@tr` is written.
    ///
    /// This is the default behavior of `slint-tr-extractor`.
    ComponentName,
    /// Opt out of the default translation context.
    ///
    /// When using this option, invoke `slint-tr-extractor` with `--no-default-translation-context`
    /// to make sure that the translation files have no context for strings which didn't specify a context.
    None,
}

#[derive(Clone, Debug, Eq, PartialEq, Default)]
#[non_exhaustive]
#[cfg(feature = "std")]
pub enum ComponentSelection {
    /// All components that inherit from Window.
    ///
    /// Note: Components marked for export but lacking Window inheritance are not selected (this will produce a warning),
    /// For compatibility reason, the last exported component is still selected even if it doesn't inherit Window,
    /// and if no component is exported, the last component is selected
    #[default]
    ExportedWindows,

    /// The Last component (legacy for the viewer / interpreter)
    ///
    /// Only the last exported component is generated, regardless if this is a Window or not,
    /// (and it will be transformed in a Window)
    LastExported,

    /// The component with the given name is generated
    Named(String),

    /// All exported components, regardless if they inherit Window or not
    ///
    /// A document that exports no component, such as a library of globals, is valid.
    AllExported,
}

/// Type alias for the callback to open files mentioned in `import` statements
///
/// This is a dyn-compatible version of:
///
/// ```ignore
/// async fn(SourcePath) -> Option<std::io::Result<String>>
/// ```
///
/// Unfortunately AsyncFn is not dyn-compatible yet.
#[cfg(feature = "std")]
pub type OpenImportCallback =
    Rc<dyn Fn(SourcePath) -> Pin<Box<dyn Future<Output = Option<std::io::Result<String>>>>>>;
#[cfg(feature = "std")]
pub type ResourceUrlMapper =
    Rc<dyn Fn(&url::Url) -> Pin<Box<dyn Future<Output = Option<url::Url>>>>>;

/// CompilationConfiguration allows configuring different aspects of the compiler.
#[derive(Clone)]
#[cfg(feature = "std")]
pub struct CompilerConfiguration {
    /// Indicate whether to embed resources such as images in the generated output or whether
    /// to retain references to the resources on the file system.
    pub embed_resources: EmbedResourcesKind,
    /// Whether to use SDF when pre-rendering fonts.
    #[cfg(all(feature = "renderer-software", feature = "sdf-fonts"))]
    pub use_sdf_fonts: bool,
    /// The compiler will look in these paths for components used in the file to compile.
    pub include_paths: Vec<std::path::PathBuf>,
    /// The compiler will look in these paths for library imports.
    pub library_paths: HashMap<String, std::path::PathBuf>,
    /// the name of the style. (eg: "native")
    pub style: Option<String>,

    /// Callback to load import files
    ///
    /// The callback should open the file specified by the given file name and
    /// return a future that provides the text content of the file as output.
    pub open_import_callback: Option<OpenImportCallback>,
    /// Callback to map URLs for resources
    ///
    /// The function takes the url and returns the mapped URL (or None if not mapped)
    pub resource_url_mapper: Option<ResourceUrlMapper>,

    /// Run the pass that inlines all the elements.
    ///
    /// This may help optimization to optimize the runtime resources usages,
    /// but at the cost of much more generated code and binary size.
    pub inline_all_elements: bool,

    /// Compile time scale factor to apply to embedded resources such as images and glyphs.
    /// It will also be set as a const scale factor on the `slint::Window`.
    pub const_scale_factor: Option<f32>,

    /// Embed images with transparency for the software renderer as `TexturePixelFormat::Bgra`,
    /// which 2D accelerators such as the ESP32-P4's PPA blend directly.
    pub bgra_textures: bool,

    /// Whether image sizes are known when a compiled component is instantiated.
    /// This is false when the generated code may run on the web, where the browser
    /// decodes images asynchronously and the size updates once an image is loaded,
    /// so that expressions using an image size stay in bindings.
    pub const_image_sizes: bool,

    /// expose the accessible role and properties
    pub accessibility: bool,

    /// The experimental language features that compile instead of reporting an error
    pub experimental_features: ExperimentalFeatures,
    /// The names in `SLINT_ENABLE_EXPERIMENTAL_FEATURES` that aren't experimental features
    pub unknown_experimental_features: Vec<String>,

    /// The Slint release whose language behavior to use. `None` keeps the behavior from
    /// before editions existed.
    pub edition: Option<project_file::SlintEdition>,

    /// Where `edition` is set, such as in a project file. A warning about the edition points
    /// there, and there is no such warning without it.
    pub edition_location: Option<diagnostics::SourceLocation>,

    /// The directories of the application's project files. A file in one of them belongs to the
    /// application rather than to a library whose directory contains it,
    /// such as a library's example.
    /// When it's empty, compiling a root file uses the directory of that file.
    pub project_roots: Vec<source_path::SourcePath>,

    /// The `slint-project.json` files of the application, empty when it has none,
    /// such as for the `slint!` macro.
    /// The compiler registers the fonts that they list.
    pub project_files: Vec<source_path::SourcePath>,

    /// The domain used as one of the parameter to the translate function
    pub translation_domain: Option<String>,
    /// When Some, this is the path where the translations are looked at to bundle the translations
    #[cfg(feature = "bundle-translations")]
    pub bundled_translations_path: Option<std::path::PathBuf>,
    /// Default translation context
    pub default_translation_context: DefaultTranslationContext,

    /// Do not generate the hook to create native menus
    pub no_native_menu: bool,

    /// C++ namespace
    pub cpp_namespace: Option<String>,

    /// Pass the writing systems of custom fonts to the font registration in the generated code,
    /// so that the application doesn't detect them at run time.
    pub register_font_writing_systems: bool,

    /// When true, fail the build when a binding loop is detected with a window layout property
    /// (otherwise this is a compatibility warning)
    pub error_on_binding_loop_with_window_layout: bool,

    /// Generate debug information for elements (ids, type names)
    pub debug_info: bool,

    /// Write, next to the generated code, the map of its coverage points of
    /// the `.slint` source, for `slint-sc-coverage`. Only the Slint SC
    /// generator honors it, and only when writing to a file.
    pub coverage: bool,

    /// Generate debug hooks to inspect/override properties.
    pub debug_hooks: bool,

    pub components_to_generate: ComponentSelection,

    /// The name of the library when compiling as a library.
    pub library_name: Option<String>,

    /// Specify the Rust module to place the generated code in.
    pub rust_module: Option<String>,

    /// The project directory passed as input, absolute for local files.
    /// Generated Python code and live preview use it to load the project file at run time.
    pub input_project_directory: Option<source_path::SourcePath>,

    /// Set automatically when the output format is `SlintSc`.
    /// The compiler rejects all features not supported by the
    /// safety-critical subset.
    #[cfg(feature = "slint-sc")]
    pub(crate) slint_sc: bool,

    /// Set by tools such as `slint-viewer`, the LSP (editor diagnostics/preview), and the
    /// live-reload runtime to indicate that the `.slint` file is being previewed rather than
    /// driven by real host application logic.
    pub is_preview: bool,
}

#[cfg(feature = "std")]
impl CompilerConfiguration {
    /// The absolute path of the directory the translations are bundled from, if any.
    pub fn absolute_bundled_translations_path(&self) -> Option<String> {
        #[cfg(feature = "bundle-translations")]
        return self.bundled_translations_path.as_ref().map(|path| {
            std::path::absolute(path)
                .unwrap_or_else(|_| path.clone())
                .to_string_lossy()
                .into_owned()
        });
        #[cfg(not(feature = "bundle-translations"))]
        return None;
    }

    pub fn new(output_format: OutputFormat) -> Self {
        let embed_resources = if std::env::var_os("SLINT_EMBED_TEXTURES").is_some()
            || std::env::var_os("DEP_MCU_BOARD_SUPPORT_MCU_EMBED_TEXTURES").is_some()
        {
            #[cfg(not(feature = "renderer-software"))]
            panic!(
                "the renderer-software feature must be enabled in i-slint-compiler when embedding textures"
            );
            #[cfg(feature = "renderer-software")]
            EmbedResourcesKind::EmbedTextures
        } else if let Ok(var) = std::env::var("SLINT_EMBED_RESOURCES") {
            let var = var.parse::<bool>().unwrap_or_else(|_|{
                panic!("SLINT_EMBED_RESOURCES has incorrect value. Must be either unset, 'true' or 'false'")
            });
            match var {
                true => EmbedResourcesKind::EmbedAllResources,
                false => EmbedResourcesKind::OnlyBuiltinResources,
            }
        } else {
            match output_format {
                #[cfg(feature = "rust")]
                OutputFormat::Rust => EmbedResourcesKind::EmbedAllResources,
                OutputFormat::Interpreter => EmbedResourcesKind::Nothing,
                _ => EmbedResourcesKind::OnlyBuiltinResources,
            }
        };

        let inline_all_elements = match std::env::var("SLINT_INLINING") {
            Ok(var) => var.parse::<bool>().unwrap_or_else(|_| {
                panic!(
                    "SLINT_INLINING has incorrect value. Must be either unset, 'true' or 'false'"
                )
            }),
            // Currently, the interpreter needs the inlining to be on.
            Err(_) => output_format == OutputFormat::Interpreter,
        };

        // The Slint SC generator flattens the exported component's element
        // tree, so user-defined components must be inlined away. This
        // overrides a SLINT_INLINING=false env override.
        #[cfg(feature = "slint-sc")]
        let inline_all_elements =
            inline_all_elements || matches!(output_format, OutputFormat::SlintSc);

        let const_scale_factor = std::env::var("SLINT_SCALE_FACTOR")
            .ok()
            .and_then(|x| x.parse::<f32>().ok())
            .filter(|f| *f > 0.);

        let bgra_textures = std::env::var("SLINT_BGRA_TEXTURES").is_ok_and(|var| var == "1");

        let const_image_sizes = match std::env::var("CARGO_CFG_TARGET_FAMILY") {
            // Set by cargo when running in a build script (slint-build): the target is known.
            Ok(target_family) => !target_family.split(',').any(|f| f == "wasm"),
            // The target is unknown (slint! macro, C++). The interpreter compiles for the
            // architecture it runs on; otherwise assume the code may run on the web.
            Err(_) => output_format == OutputFormat::Interpreter && !cfg!(target_family = "wasm"),
        };

        let (experimental_features, unknown_experimental_features) =
            std::env::var("SLINT_ENABLE_EXPERIMENTAL_FEATURES")
                .map(|list| ExperimentalFeatures::parse_list(&list))
                .unwrap_or_default();

        let debug_info = std::env::var_os("SLINT_EMIT_DEBUG_INFO").is_some();

        let register_font_writing_systems = match output_format {
            #[cfg(feature = "rust")]
            OutputFormat::Rust => true,
            #[cfg(feature = "cpp")]
            OutputFormat::Cpp(_) => true,
            _ => false,
        };

        #[cfg(feature = "slint-sc")]
        let slint_sc = matches!(output_format, OutputFormat::SlintSc);

        let cpp_namespace = match output_format {
            #[cfg(feature = "cpp")]
            OutputFormat::Cpp(config) => match config.namespace {
                Some(namespace) => Some(namespace),
                None => std::env::var("SLINT_CPP_NAMESPACE").ok(),
            },
            _ => None,
        };

        let style = std::env::var("SLINT_STYLE").ok();

        Self {
            embed_resources,
            include_paths: Default::default(),
            library_paths: Default::default(),
            style,
            open_import_callback: None,
            resource_url_mapper: None,
            inline_all_elements,
            const_scale_factor,
            bgra_textures,
            const_image_sizes,
            accessibility: true,
            experimental_features,
            unknown_experimental_features,
            edition: None,
            edition_location: None,
            project_roots: Vec::new(),
            project_files: Vec::new(),
            translation_domain: None,
            default_translation_context: DefaultTranslationContext::ComponentName,
            no_native_menu: false,
            cpp_namespace,
            register_font_writing_systems,
            error_on_binding_loop_with_window_layout: false,
            debug_info,
            coverage: false,
            debug_hooks: false,
            components_to_generate: ComponentSelection::ExportedWindows,
            #[cfg(all(feature = "renderer-software", feature = "sdf-fonts"))]
            use_sdf_fonts: false,
            #[cfg(feature = "bundle-translations")]
            bundled_translations_path: std::env::var("SLINT_BUNDLE_TRANSLATIONS")
                .ok()
                .map(|x| x.into()),
            library_name: None,
            rust_module: None,
            input_project_directory: None,
            #[cfg(feature = "slint-sc")]
            slint_sc,
            is_preview: false,
        }
    }
}

/// Prepare for compilation of the source file
/// - storing parser configuration
/// - setting up the parser
/// - making the directory of `root_file` the application's without a project file
#[cfg(feature = "std")]
fn prepare_for_compile(
    diagnostics: &mut diagnostics::BuildDiagnostics,
    #[allow(unused_mut)] mut compiler_config: CompilerConfiguration,
    root_file: &SourcePath,
) -> typeloader::TypeLoader {
    if compiler_config.project_roots.is_empty() {
        compiler_config.project_roots.push(root_file.parent());
    }
    #[cfg(feature = "renderer-software")]
    if compiler_config.embed_resources == EmbedResourcesKind::EmbedTextures {
        // HACK: disable accessibility when compiling for the software renderer
        // accessibility is not supported with backend that support software renderer anyway
        compiler_config.accessibility = false;
    }

    match compiler_config.edition.map(project_file::SlintEdition::supported) {
        None => diagnostics.push_info_with_span(
            project_file::SlintEdition::missing_edition_info(),
            Default::default(),
        ),
        Some(Err(message)) => diagnostics.push_error_with_span(message, Default::default()),
        Some(Ok(_)) => {}
    }
    if let Some(location) = &compiler_config.edition_location
        && let Some(warning) =
            compiler_config.edition.and_then(|e| e.behavior_change_warning("edition"))
    {
        diagnostics.push_warning_with_span(warning, location.clone());
    }
    #[cfg(feature = "slint-sc")]
    {
        diagnostics.slint_sc = compiler_config.slint_sc;
    }

    for name in &compiler_config.unknown_experimental_features {
        diagnostics.push_error_with_span(
            format!(
                "SLINT_ENABLE_EXPERIMENTAL_FEATURES contains the unknown feature '{name}'. Use one of [{}]",
                ExperimentalFeatures::all()
            ),
            Default::default(),
        );
    }
    let experimental_features = compiler_config.experimental_features;
    if !experimental_features.is_empty() {
        diagnostics.push_info_with_span(
            format!(
                "Using experimental features [{experimental_features}], which may change or be removed in any Slint release"
            ),
            Default::default(),
        );
    }

    typeloader::TypeLoader::new(compiler_config, diagnostics)
}

/// Parses `source_code`, the content of the file at `path`, with the edition of its project,
/// and compiles it like `compile_syntax_node`.
/// When there is an error before compiling, such as a parse error, the document is empty.
#[cfg(feature = "std")]
pub async fn compile_source(
    path: &SourcePath,
    source_code: String,
    mut diagnostics: diagnostics::BuildDiagnostics,
    compiler_config: CompilerConfiguration,
) -> (object_tree::Document, diagnostics::BuildDiagnostics, typeloader::TypeLoader) {
    let mut loader = prepare_for_compile(&mut diagnostics, compiler_config, path);
    let doc_node = loader.parse_file(path, source_code, &mut diagnostics).await;
    if diagnostics.has_errors() {
        return (Default::default(), diagnostics, loader);
    }
    compile_document(doc_node, loader, diagnostics).await
}

/// Compiles `doc_node`, which must be parsed with `compiler_config.edition`.
#[cfg(feature = "std")]
pub async fn compile_syntax_node(
    doc_node: parser::SyntaxNode,
    mut diagnostics: diagnostics::BuildDiagnostics,
    #[allow(unused_mut)] mut compiler_config: CompilerConfiguration,
) -> (object_tree::Document, diagnostics::BuildDiagnostics, typeloader::TypeLoader) {
    assert_eq!(
        doc_node.source_file.edition(),
        compiler_config.edition,
        "the root file must be parsed with compiler_config.edition"
    );
    let loader =
        prepare_for_compile(&mut diagnostics, compiler_config, doc_node.source_file.path());
    compile_document(doc_node.into(), loader, diagnostics).await
}

#[cfg(feature = "std")]
async fn compile_document(
    doc_node: parser::syntax_nodes::Document,
    mut loader: typeloader::TypeLoader,
    mut diagnostics: diagnostics::BuildDiagnostics,
) -> (object_tree::Document, diagnostics::BuildDiagnostics, typeloader::TypeLoader) {
    let type_registry =
        Rc::new(RefCell::new(typeregister::TypeRegister::new(&loader.global_type_registry)));
    let (foreign_imports, reexports) =
        loader.load_dependencies_recursively(&doc_node, &mut diagnostics, &type_registry).await;

    let mut doc = crate::object_tree::Document::from_node(
        doc_node,
        foreign_imports,
        reexports,
        &mut diagnostics,
        &type_registry,
        &loader,
    );

    if !diagnostics.has_errors() {
        passes::run_passes(&mut doc, &mut loader, false, &mut diagnostics).await;
    } else {
        // Don't run all the passes in case of errors because because some invariants are not met.
        passes::run_import_passes(&doc, &loader, &mut diagnostics);
    }
    (doc, diagnostics, loader)
}

/// Pass a file to the compiler and process it fully, applying all the
/// necessary compilation passes.
///
/// This returns a `Tuple` containing a set of `BuildDiagnostics`, a `TypeLoader`
/// with all compilation passes applied and, if `keep_raw` is set, another
/// `TypeLoader` with a minimal set of passes applied to it.
#[cfg(feature = "std")]
pub async fn load_root_file(
    path: &SourcePath,
    source_code: String,
    mut diagnostics: diagnostics::BuildDiagnostics,
    #[allow(unused_mut)] mut compiler_config: CompilerConfiguration,
    keep_raw: bool,
) -> (diagnostics::BuildDiagnostics, typeloader::TypeLoader, Option<typeloader::TypeLoader>) {
    let mut loader = prepare_for_compile(&mut diagnostics, compiler_config, path);
    let raw_type_loader =
        loader.load_root_file(path, source_code, keep_raw, &mut diagnostics).await;
    (diagnostics, loader, raw_type_loader)
}

/// Polls `future` once and returns its output.
///
/// Use it to run the compiler's `async` functions when no file loader callback is set,
/// or when its futures are ready immediately.
///
/// # Panics
///
/// Panics if `future` isn't ready after the first poll,
/// for example when a file loader callback actually waits.
/// Use a real executor in that case.
#[track_caller]
pub fn poll_ready<F: core::future::Future>(future: F) -> F::Output {
    let mut ctx = core::task::Context::from_waker(core::task::Waker::noop());
    match core::pin::pin!(future).poll(&mut ctx) {
        core::task::Poll::Ready(result) => result,
        core::task::Poll::Pending => {
            panic!("poll_ready: the future wasn't ready on its first poll")
        }
    }
}

/// Returns true and reports an error on `source`, naming `what`, if `feature` is disabled.
#[cfg(feature = "std")]
fn reject_experimental_feature(
    diagnostics: &mut diagnostics::BuildDiagnostics,
    type_register: &typeregister::TypeRegister,
    feature: ExperimentalFeature,
    what: &str,
    source: &dyn diagnostics::Spanned,
) -> bool {
    let rejected = !type_register.experimental_features.contains(feature);
    if rejected {
        diagnostics.push_error(experimental_feature_error(what, feature), source);
    }
    rejected
}

/// The error message for using `what` while `feature` is disabled.
#[cfg(feature = "std")]
fn experimental_feature_error(what: &str, feature: ExperimentalFeature) -> String {
    format!(
        "'{what}' is experimental. Add '{feature}' to the SLINT_ENABLE_EXPERIMENTAL_FEATURES environment variable or to 'experimental-features' in the project file"
    )
}
