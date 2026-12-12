// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

/*!
This crate serves as a companion crate of the slint crate.
It is meant to allow you to compile the `.slint` files from your `build.rs` script.

The main entry point of this crate is the [`compile()`] function

The generated code must be included in your crate by using the `slint::include_modules!()` macro.

## Project File

If the path is a project file (`slint-project.json`) or a directory that contains one, Slint loads that project file.
The project file provides settings not specified through [`CompilerConfiguration`].
It must contain a `main` entry, which specifies the `.slint` file the compiler loads.
Passing a `.slint` file compiles it without loading a project file.

## Example

In your Cargo.toml:

```toml
[package]
...
build = "build.rs"

[dependencies]
slint = "1.19.0"
...

[build-dependencies]
slint-build = "1.19.0"
```

In the `build.rs` file:

```ignore
fn main() {
    slint_build::compile("ui/hello.slint").unwrap();
}
```

Then in your main file

```ignore
slint::include_modules!();
fn main() {
    HelloWorld::new().run();
}
```
*/
#![cfg_attr(
    feature = "document-features",
    doc = concat!("## Feature flags\n\n", document_features::document_features!())
)]
#![doc(html_logo_url = "https://slint.dev/logo/slint-logo-square-light.svg")]
#![warn(missing_docs)]

#[cfg(not(feature = "compat-1-18"))]
compile_error!(
    "The feature `compat-1-18` must be enabled to ensure \
    forward compatibility with future version of this crate"
);

use std::collections::HashMap;
use std::env;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};

use i_slint_compiler::diagnostics::BuildDiagnostics;
#[cfg(test)]
use i_slint_compiler::project_file::FILE_NAME as PROJECT_FILE_NAME;
use i_slint_compiler::project_file::{self, ProjectFile};
use i_slint_compiler::source_path::SourcePath;

/// Argument of [`CompilerConfiguration::with_default_translation_context()`]
///
pub use i_slint_compiler::DefaultTranslationContext;

/// The structure for configuring aspects of the compilation of `.slint` markup files to Rust.
#[derive(Clone, Default)]
pub struct CompilerConfiguration {
    overrides: project_file::Overrides,
}

/// How should the Slint compiler embed images and fonts
///
/// Parameter of [`CompilerConfiguration::embed_resources()`]
#[derive(Clone, PartialEq)]
pub enum EmbedResourcesKind {
    /// Resources are loaded from their absolute path at run-time.
    ///
    /// Only useful for debugging, since the files must still be present at the same path on the
    /// machine running the application.
    AsAbsolutePath,
    /// The files referenced from .slint files are embedded in the binary as-is (for example
    /// a PNG stays compressed), and decoded at run-time.
    EmbedFiles,
    #[cfg(feature = "renderer-software")]
    /// Images and fonts are pre-processed at compile time and embedded as uncompressed pixel
    /// data, ready to be drawn by the software renderer without any decoding at run-time.
    ///
    /// Useful for MCUs with no file system and little RAM.
    /// Only the Slint software renderer can use these resources; Skia and FemtoVG can't.
    ///
    /// Animated images keep only their first frame.
    EmbedForSoftwareRenderer,
}

impl CompilerConfiguration {
    /// Creates a new default configuration.
    pub fn new() -> Self {
        Self::default()
    }

    /// Create a new configuration that includes sets the include paths used for looking up
    /// `.slint` imports to the specified vector of paths.
    ///
    /// These paths come before the include paths of the project file.
    #[must_use]
    pub fn with_include_paths(mut self, include_paths: Vec<std::path::PathBuf>) -> Self {
        self.overrides.project.include_paths = Some(include_paths);
        self
    }

    /// Create a new configuration that sets the library paths used for looking up
    /// `@library` imports to the specified map of paths.
    ///
    /// Each library path can either be a path to a `.slint` file or a directory.
    /// If it's a file, the library is imported by its name prefixed by `@` (e.g.
    /// `@example`). The specified file is the only entry-point for the library
    /// and other files from the library won't be accessible from the outside.
    /// If it's a directory, a specific file in that directory must be specified
    /// when importing the library (e.g. `@example/widgets.slint`). This allows
    /// exposing multiple entry-points for a single library.
    ///
    /// Compile `ui/main.slint` and specify an "example" library path:
    /// ```rust,no_run
    /// let manifest_dir = std::path::PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap());
    /// let library_paths = std::collections::HashMap::from([(
    ///     "example".to_string(),
    ///     manifest_dir.join("third_party/example/ui/lib.slint"),
    /// )]);
    /// let config = slint_build::CompilerConfiguration::new().with_library_paths(library_paths);
    /// slint_build::compile_with_config("ui/main.slint", config).unwrap();
    /// ```
    ///
    /// Import the "example" library in `ui/main.slint`:
    /// ```slint,ignore
    /// import { Example } from "@example";
    /// ```
    ///
    /// A library here replaces the project file's library of the same name.
    /// The project file's other libraries stay available.
    #[must_use]
    pub fn with_library_paths(
        mut self,
        library_paths: HashMap<String, std::path::PathBuf>,
    ) -> Self {
        self.overrides.project.library_paths = Some(library_paths);
        self
    }

    /// Create a new configuration that selects the style to be used for widgets.
    ///
    #[must_use]
    pub fn with_style(mut self, style: String) -> Self {
        self.overrides.style = Some(style);
        self
    }

    /// Create a new configuration that selects the
    #[doc = concat!("[edition](https://slint.dev/releases/", env!("CARGO_PKG_VERSION"), "/docs/slint/guide/language/concepts/editions/)")]
    /// whose language behavior to use, as its major and minor version, such as `(1, 19)`.
    ///
    /// This wins over the edition of the project file.
    /// If the edition is older than 1.18 or newer than this version of Slint, compilation fails.
    #[must_use]
    pub fn with_edition(mut self, edition: (u32, u32)) -> Self {
        self.overrides.project.edition = Some(edition.into());
        self
    }

    /// Selects how the resources such as images and font are processed.
    ///
    /// See [`EmbedResourcesKind`]
    #[must_use]
    pub fn embed_resources(mut self, kind: EmbedResourcesKind) -> Self {
        self.overrides.embed_resources = Some(match kind {
            EmbedResourcesKind::AsAbsolutePath => {
                i_slint_compiler::EmbedResourcesKind::OnlyBuiltinResources
            }
            EmbedResourcesKind::EmbedFiles => {
                i_slint_compiler::EmbedResourcesKind::EmbedAllResources
            }
            #[cfg(feature = "renderer-software")]
            EmbedResourcesKind::EmbedForSoftwareRenderer => {
                i_slint_compiler::EmbedResourcesKind::EmbedTextures
            }
        });
        self
    }

    /// Sets the scale factor to be applied to all `px` to `phx` conversions
    /// as constant value. This is only intended for MCU environments. Use
    /// in combination with [`Self::embed_resources`] to pre-scale images and glyphs
    /// accordingly.
    ///
    /// If this is set, changing the scale factor at runtime will not have any effect.
    #[must_use]
    pub fn with_scale_factor(mut self, factor: f32) -> Self {
        self.overrides.const_scale_factor = Some(factor);
        self
    }

    /// Configures the compiler to bundle translations when compiling Slint code.
    ///
    /// It expects the path to be the root directory of the translation files.
    ///
    /// If given a relative path, it will be resolved relative to `$CARGO_MANIFEST_DIR`.
    ///
    /// The translation files should be in the gettext `.po` format and follow this pattern:
    /// `<path>/<lang>/LC_MESSAGES/<crate>.po`, or `<domain>.po` with [`Self::with_translation_domain()`].
    #[must_use]
    pub fn with_bundled_translations(
        mut self,
        path: impl Into<std::path::PathBuf>,
    ) -> CompilerConfiguration {
        self.overrides.bundled_translations_path = Some(path.into());
        self
    }

    /// With [bundled translations](Self::with_bundled_translations), report a compilation error for
    /// each `@tr()` that lacks a translation in one of the languages.
    ///
    /// Use this to catch strings that were added or changed without updating the translations.
    #[must_use]
    pub fn with_missing_translations_as_errors(mut self, enable: bool) -> Self {
        self.overrides.missing_translations_are_errors = Some(enable);
        self
    }

    /// Unless explicitly specified with the `@tr("context" => ...)`, the default translation context is the component name.
    /// Use this option with [`DefaultTranslationContext::None`] to disable the default translation context.
    ///
    /// The translation file must also not have context
    /// (`--no-default-translation-context` argument of `slint-tr-extractor`)
    #[must_use]
    pub fn with_default_translation_context(
        mut self,
        default_translation_context: DefaultTranslationContext,
    ) -> Self {
        self.overrides.default_translation_context = Some(default_translation_context);
        self
    }

    /// Sets the translation domain, which defaults to the package name.
    ///
    /// With [bundled translations](Self::with_bundled_translations),
    /// the translation files are then `<path>/<lang>/LC_MESSAGES/<domain>.po`.
    /// Use this to share translation files between several packages.
    ///
    /// With gettext,
    /// [`slint::init_translations!`](https://docs.rs/slint/latest/slint/macro.init_translations.html) binds only the package name as domain,
    /// so use this option with bundled translations.
    #[must_use]
    pub fn with_translation_domain(mut self, domain: impl Into<String>) -> Self {
        self.overrides.translation_domain = Some(domain.into());
        self
    }

    /// Configures the compiler to emit additional debug info when compiling Slint code.
    ///
    /// This is the equivalent to setting `SLINT_EMIT_DEBUG_INFO=1` and using the `slint!()` macro
    /// and is primarily used by `i-slint-backend-testing`.
    #[doc(hidden)]
    #[must_use]
    pub fn with_debug_info(mut self, enable: bool) -> Self {
        self.overrides.debug_info = Some(enable);
        self
    }

    /// Configures the compiler to treat the Slint as part of a library.
    ///
    /// Use this when the components and types of the Slint code need
    /// to be accessible from other modules.
    ///
    /// **Note**: This feature is experimental and may change or be removed in the future.
    #[cfg(feature = "experimental-module-builds")]
    #[must_use]
    pub fn as_library(mut self, library_name: &str) -> Self {
        self.overrides.library_name = Some(library_name.to_string());
        self
    }

    /// Specifies the Rust module path containing the library's generated exports, such as `backend::ui`.
    ///
    /// Use this with [`Self::as_library()`] so consuming crates can locate those exports.
    /// Place `slint::include_modules!()` inside the corresponding Rust module.
    /// The path must be relative to the library crate's root, without `crate`, `self`, or `super` prefixes.
    /// Invalid paths are reported as compilation errors.
    ///
    /// **Note**: This feature is experimental and may change or be removed in the future.
    #[cfg(feature = "experimental-module-builds")]
    #[must_use]
    pub fn rust_module(mut self, rust_module: &str) -> Self {
        self.overrides.rust_module = Some(rust_module.to_string());
        self
    }
    /// Configures the compiler to use Signed Distance Field (SDF) encoding for fonts.
    ///
    /// This flag only takes effect when `embed_resources` is set to [`EmbedResourcesKind::EmbedForSoftwareRenderer`],
    /// and requires the `sdf-fonts` cargo feature to be enabled.
    ///
    /// [SDF](https://en.wikipedia.org/wiki/Signed_distance_function) reduces the binary size by
    /// using an alternative representation for fonts, trading off some rendering quality
    /// for a smaller binary footprint.
    /// Rendering is slower and may result in slightly inferior visual output.
    /// Use this on systems with limited flash memory.
    #[cfg(feature = "sdf-fonts")]
    #[must_use]
    pub fn with_sdf_fonts(mut self, enable: bool) -> Self {
        self.overrides.use_sdf_fonts = Some(enable);
        self
    }

    /// Converts any relative include_paths or library_paths to absolute paths relative to the manifest_dir.
    #[must_use]
    fn with_absolute_paths(mut self, manifest_dir: &std::path::Path) -> Self {
        let to_absolute_path = |path: &mut std::path::PathBuf| {
            *path = project_file::resolve_relative_path(manifest_dir, std::mem::take(path));
        };

        for path in
            self.overrides.project.library_paths.iter_mut().flat_map(|paths| paths.values_mut())
        {
            to_absolute_path(path);
        }

        for path in self.overrides.project.include_paths.iter_mut().flatten() {
            to_absolute_path(path);
        }

        self
    }

    /// Applies `project_file`, then the settings set through this API.
    fn resolve(
        self,
        project_file: Option<&ProjectFile>,
    ) -> i_slint_compiler::CompilerConfiguration {
        let mut config = i_slint_compiler::CompilerConfiguration::new(
            i_slint_compiler::generator::OutputFormat::Rust,
        );
        self.overrides.apply(project_file, &mut config);
        config
    }

    fn resolve_for_cargo(
        self,
        project_file: Option<&ProjectFile>,
        manifest_dir: &Path,
    ) -> i_slint_compiler::CompilerConfiguration {
        let mut config = self.with_absolute_paths(manifest_dir).resolve(project_file);
        if let Some(path) = config.bundled_translations_path.as_mut()
            && path.is_relative()
        {
            *path = manifest_dir.join(&path);
        }
        config
    }

    #[cfg(test)]
    fn resolve_project_file(
        self,
        project_directory: &Path,
    ) -> Result<
        (i_slint_compiler::CompilerConfiguration, Option<ProjectFile>),
        i_slint_compiler::diagnostics::Diagnostic,
    > {
        let (_, project_file) = project_file::resolve_input(project_directory)?;
        Ok((self.resolve(project_file.as_ref()), project_file))
    }
}

/// Error returned by the `compile` function
#[derive(derive_more::Error, derive_more::Display, Debug)]
#[non_exhaustive]
pub enum CompileError {
    /// Cannot read environment variable CARGO_MANIFEST_DIR or OUT_DIR. The build script need to be run via cargo.
    #[display(
        "Cannot read environment variable CARGO_MANIFEST_DIR or OUT_DIR. The build script need to be run via cargo."
    )]
    NotRunViaCargo,
    /// Parse error. The error are printed in the stderr, and also are in the vector
    #[display("{_0:?}")]
    CompileError(#[error(not(source))] Vec<String>),
    /// Cannot write the generated file
    #[display("Cannot write the generated file: {_0}")]
    SaveError(std::io::Error),
}

#[cfg(test)]
fn project_file_path_in(manifest_dir: impl AsRef<Path>) -> PathBuf {
    manifest_dir.as_ref().join(PROJECT_FILE_NAME)
}

/// Compile the `.slint` file and generate rust code for it.
///
/// The generated code code will be created in the directory specified by
/// the `OUT` environment variable as it is expected for build script.
///
/// The following line need to be added within your crate in order to include
/// the generated code.
/// ```ignore
/// slint::include_modules!();
/// ```
///
/// To compile several `.slint` files, call this function once for each of them.
/// `slint::include_modules!()` then includes the code generated for all of them.
/// Each file gets its own copy of the structs and enums it uses,
/// so the files must not export or use types with the same name,
/// and at most one of them may export no component.
/// To share types, compile a single file that re-exports the components of the others.
///
/// The path is relative to the `CARGO_MANIFEST_DIR`.
///
/// In case of compilation error, the errors are shown in `stderr`, the error
/// are also returned in the [`CompileError`] enum. You must `unwrap` the returned
/// result to make sure that cargo make the compilation fail in case there were
/// errors when generating the code.
///
/// Please check out the documentation of the `slint` crate for more information
/// about how to use the generated code.
///
/// This function can only be called within a build script run by cargo.
///
/// If the path is a project file (`slint-project.json`) or a directory that contains one, Slint loads that project file.
/// It must contain a `main` entry, which specifies the `.slint` file the compiler loads.
/// A `.slint` file path compiles without loading a project file.
///
/// See also [`compile_with_config()`] if you want to specify a configuration.
pub fn compile(path: impl AsRef<std::path::Path>) -> Result<(), CompileError> {
    compile_with_config(path, CompilerConfiguration::default())
}

/// Same as [`compile`], but allow to specify a configuration.
///
/// Compile `ui/hello.slint` and select the "material" style:
/// ```rust,no_run
/// let config =
///     slint_build::CompilerConfiguration::new()
///     .with_style("material".into());
/// slint_build::compile_with_config("ui/hello.slint", config).unwrap();
/// ```
///
/// The project file provides the settings that `config` does not specify.
pub fn compile_with_config(
    path: impl AsRef<std::path::Path>,
    config: CompilerConfiguration,
) -> Result<(), CompileError> {
    let manifest_path = std::path::PathBuf::from(
        env::var_os("CARGO_MANIFEST_DIR").ok_or(CompileError::NotRunViaCargo)?,
    );
    let (input, input_files) = load_input(project_file::resolve_relative_path(
        &manifest_path,
        path.as_ref().to_path_buf(),
    ))?;

    let source_key = input.source.to_string();
    let absolute_rust_output_file_path = output_file_path(
        Path::new(&env::var_os("OUT_DIR").ok_or(CompileError::NotRunViaCargo)?),
        &source_key,
        input.source.as_native_path().and_then(Path::file_stem).unwrap_or("slint_out".as_ref()),
    );

    let config = config.resolve_for_cargo(input.project_file.as_ref(), &manifest_path);

    #[cfg(feature = "experimental-module-builds")]
    if let Some(library_name) = config.library_name.clone() {
        let rust_module = config
            .rust_module
            .as_deref()
            .map(i_slint_compiler::generator::rust::parse_rust_module)
            .transpose()
            .map_err(|error| CompileError::CompileError(vec![error.to_string()]))?;
        println!("cargo::metadata=SLINT_LIBRARY_NAME={}", library_name);
        println!(
            "cargo::metadata=SLINT_LIBRARY_PACKAGE={}",
            std::env::var("CARGO_PKG_NAME").ok().unwrap_or_default()
        );
        println!("cargo::metadata=SLINT_LIBRARY_SOURCE={}", input.source);
        if let Some(rust_module) = rust_module {
            println!("cargo::metadata=SLINT_LIBRARY_MODULE={}", rust_module);
        }
    }
    // Cargo scans a directory dependency recursively, so this also catches an added language.
    if let Some(bundle_path) = &config.bundled_translations_path {
        println!("cargo:rerun-if-changed={}", bundle_path.display());
    }

    let paths_dependencies =
        compile_resolved(input, input_files, &absolute_rust_output_file_path, config)?;

    // Cargo reruns the build script on every build while a `rerun-if-changed` path is missing,
    // such as a `slint-project.json` that doesn't exist.
    for path_dependency in paths_dependencies.iter().filter(|path| path.exists()) {
        println!("cargo:rerun-if-changed={}", path_dependency.display());
    }

    println!("cargo:rerun-if-env-changed=SLINT_STYLE");
    println!("cargo:rerun-if-env-changed=SLINT_FONT_SIZES");
    println!("cargo:rerun-if-env-changed=SLINT_SCALE_FACTOR");
    println!("cargo:rerun-if-env-changed=SLINT_ASSET_SECTION");
    println!("cargo:rerun-if-env-changed=SLINT_EMBED_RESOURCES");
    println!("cargo:rerun-if-env-changed=SLINT_EMIT_DEBUG_INFO");
    println!("cargo:rerun-if-env-changed=SLINT_LIVE_PREVIEW");
    println!("cargo:rerun-if-env-changed=SLINT_BUNDLE_TRANSLATIONS");
    println!("cargo:rerun-if-env-changed=SLINT_ENABLE_EXPERIMENTAL_FEATURES");

    let include_path = record_generated_file(source_key, absolute_rust_output_file_path)?;
    println!("cargo:rustc-env=SLINT_INCLUDE_GENERATED={}", include_path.display());

    Ok(())
}

// Cargo keeps only the last `SLINT_INCLUDE_GENERATED` value,
// so after several `compile` calls it names a file that includes all generated files.
static GENERATED_FILES: std::sync::Mutex<Vec<(String, PathBuf)>> =
    std::sync::Mutex::new(Vec::new());
const INCLUDE_ALL_FILE_NAME: &str = "_slint_include_modules.rs";

fn output_file_path(out_dir: &Path, source: &str, stem: &std::ffi::OsStr) -> PathBuf {
    let generated_files = GENERATED_FILES.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, path)) = generated_files.iter().find(|(s, _)| s == source) {
        return path.clone();
    }
    let is_free = |path: &PathBuf| {
        !path.ends_with(INCLUDE_ALL_FILE_NAME) && generated_files.iter().all(|(_, p)| p != path)
    };
    let mut path = out_dir.join(Path::new(stem).with_extension("rs"));
    let mut index = 1;
    while !is_free(&path) {
        let mut name = stem.to_os_string();
        name.push(format!("_{index}.rs"));
        path = out_dir.join(name);
        index += 1;
    }
    path
}

fn record_generated_file(source: String, generated_file: PathBuf) -> Result<PathBuf, CompileError> {
    let mut generated_files = GENERATED_FILES.lock().unwrap_or_else(|e| e.into_inner());
    if !generated_files.iter().any(|(s, _)| *s == source) {
        generated_files.push((source, generated_file));
    }
    if let [(_, single)] = generated_files.as_slice() {
        return Ok(single.clone());
    }
    let path = generated_files[0].1.with_file_name(INCLUDE_ALL_FILE_NAME);
    let content: String =
        generated_files.iter().map(|(_, f)| format!("include!({f:?});\n")).collect();
    std::fs::write(&path, content).map_err(CompileError::SaveError)?;
    Ok(path)
}

/// Similar to [`compile_with_config`], but meant to be used independently of cargo.
///
/// Will compile the input file and write the result in the given output file.
///
/// Both input and output paths should be absolute.
///
/// Doesn't print any cargo messages.
///
/// If the input path is a project file (`slint-project.json`) or a directory that contains one, Slint loads that project file.
/// The project file provides the settings that `config` doesn't specify.
/// It must contain a `main` entry, which specifies the `.slint` file the compiler loads.
///
/// Returns a list of all input files that were used to generate the output file. (dependencies)
pub fn compile_with_output_path(
    input_slint_file_path: impl AsRef<std::path::Path>,
    output_rust_file_path: impl AsRef<std::path::Path>,
    config: CompilerConfiguration,
) -> Result<Vec<std::path::PathBuf>, CompileError> {
    let (input, input_files) = load_input(input_slint_file_path.as_ref().to_path_buf())?;
    let config = config.resolve(input.project_file.as_ref());
    compile_resolved(input, input_files, output_rust_file_path.as_ref(), config)
}

/// The root file to compile for `path`, which may be a project directory, its contents,
/// and the files it was found and read from.
fn load_input(path: PathBuf) -> Result<(project_file::Input, Vec<PathBuf>), CompileError> {
    let mut diag = BuildDiagnostics::default();
    let (input, input_files) = i_slint_compiler::poll_ready(project_file::load_input(
        &SourcePath::File(path),
        None,
        None,
        None,
        &mut diag,
    ));
    let input = input.ok_or_else(|| {
        // The messages name their file already
        let vec = diag.iter().map(|d| d.message().to_string()).collect();
        diag.print();
        CompileError::CompileError(vec)
    })?;
    Ok((input, input_files.into_iter().filter_map(SourcePath::into_native_path).collect()))
}

/// Compiles `input` with `compiler_config`, which has its project file applied.
/// Returns `input_files` and the other files the output depends on.
fn compile_resolved(
    input: project_file::Input,
    input_files: Vec<PathBuf>,
    output_rust_file_path: &Path,
    mut compiler_config: i_slint_compiler::CompilerConfiguration,
) -> Result<Vec<std::path::PathBuf>, CompileError> {
    if compiler_config.translation_domain.is_none() {
        compiler_config.translation_domain = std::env::var("CARGO_PKG_NAME").ok();
    }
    compiler_config.input_project_directory =
        input.project_file.as_ref().map(|project_file| project_file.source_path().parent());

    let (doc, mut diag, loader) = i_slint_compiler::poll_ready(i_slint_compiler::compile_source(
        &input.source,
        input.source_code,
        BuildDiagnostics::default(),
        compiler_config,
    ));
    diag.remove_infos();

    if diag.has_errors()
        || (!diag.is_empty() && std::env::var("SLINT_COMPILER_DENY_WARNINGS").is_ok())
    {
        let vec = diag.to_string_vec();
        diag.print();
        return Err(CompileError::CompileError(vec));
    }

    let generated = i_slint_compiler::generator::rust::generate(&doc, &loader.compiler_config)
        .map_err(|e| CompileError::CompileError(vec![e.to_string()]))?;
    let mut output_file = BufWriter::new(
        std::fs::File::create(output_rust_file_path).map_err(CompileError::SaveError)?,
    );

    let mut dependencies = input_files;

    for x in diag.all_loaded_files.iter().filter_map(|p| p.as_native_path()) {
        if x.is_absolute() {
            dependencies.push(x.to_path_buf());
        }
    }

    // print warnings
    diag.diagnostics_as_string().lines().for_each(|w| {
        if !w.is_empty() {
            println!("cargo:warning={}", w.strip_prefix("warning: ").unwrap_or(w))
        }
    });

    i_slint_compiler::generator::rust_code_formatter::write_formatted(&generated, &mut output_file)
        .map_err(CompileError::SaveError)?;

    for er in doc.embedded_file_resources.borrow().iter() {
        if let Some(resource) = er.path.as_ref().and_then(|p| p.as_native_path()) {
            dependencies.push(resource.to_path_buf());
        }
    }

    output_file.flush().map_err(CompileError::SaveError)?;

    Ok(dependencies)
}

/// This function is for use the application's build script, in order to print any device specific
/// build flags reported by the backend
pub fn print_rustc_flags() -> std::io::Result<()> {
    if let Some(board_config_path) =
        std::env::var_os("DEP_MCU_BOARD_SUPPORT_BOARD_CONFIG_PATH").map(std::path::PathBuf::from)
    {
        let config = std::fs::read_to_string(board_config_path.as_path())?;
        let toml = config.parse::<toml_edit::DocumentMut>().expect("invalid board config toml");

        for link_arg in
            toml.get("link_args").and_then(toml_edit::Item::as_array).into_iter().flatten()
        {
            if let Some(option) = link_arg.as_str() {
                println!("cargo:rustc-link-arg={option}");
            }
        }

        for link_search_path in
            toml.get("link_search_path").and_then(toml_edit::Item::as_array).into_iter().flatten()
        {
            if let Some(mut path) = link_search_path.as_str().map(std::path::PathBuf::from) {
                if path.is_relative() {
                    path = board_config_path.parent().unwrap().join(path);
                }
                println!("cargo:rustc-link-search={}", path.to_string_lossy());
            }
        }
        println!("cargo:rerun-if-env-changed=DEP_MCU_BOARD_SUPPORT_MCU_BOARD_CONFIG_PATH");
        println!("cargo:rerun-if-changed={}", board_config_path.display());
    }

    Ok(())
}

#[cfg(test)]
fn root_path_prefix() -> std::path::PathBuf {
    #[cfg(windows)]
    return std::path::PathBuf::from("C:/");
    #[cfg(not(windows))]
    return std::path::PathBuf::from("/");
}

#[cfg(test)]
fn with_temp_test_dir<R>(test_name: &str, f: impl FnOnce(&Path) -> R) -> R {
    let stamp =
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let test_dir =
        std::env::temp_dir().join("slint-build-tests").join(format!("{test_name}-{stamp}"));
    std::fs::create_dir_all(&test_dir).unwrap();
    let result = f(&test_dir);
    std::fs::remove_dir_all(test_dir).unwrap();
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn with_absolute_library_paths_test() {
        use std::path::PathBuf;

        let library_paths = std::collections::HashMap::from([
            ("relative".to_string(), PathBuf::from("some/relative/path")),
            ("absolute".to_string(), root_path_prefix().join("some/absolute/path")),
        ]);
        let config = CompilerConfiguration::new().with_library_paths(library_paths);

        let manifest_path = root_path_prefix().join("path/to/manifest");
        let absolute_config = config.clone().with_absolute_paths(&manifest_path);
        let library_paths = absolute_config.overrides.project.library_paths.unwrap();
        let relative = &library_paths["relative"];
        assert!(relative.is_absolute());
        assert!(relative.starts_with(&manifest_path));

        assert!(!library_paths["absolute"].starts_with(&manifest_path));
    }

    #[test]
    fn with_absolute_include_paths_test() {
        use std::path::PathBuf;

        let config = CompilerConfiguration::new().with_include_paths(Vec::from([
            root_path_prefix().join("some/absolute/path"),
            PathBuf::from("some/relative/path"),
            PathBuf::from("windows\\style"),
        ]));

        let manifest_path = root_path_prefix().join("path/to/manifest");
        let absolute_config = config.clone().with_absolute_paths(&manifest_path);
        assert_eq!(
            absolute_config.overrides.project.include_paths.unwrap(),
            Vec::from([
                root_path_prefix().join("some/absolute/path"),
                manifest_path.join("some/relative/path"),
                manifest_path.join("windows").join("style"),
            ])
        )
    }

    #[cfg(feature = "experimental-module-builds")]
    #[test]
    fn invalid_rust_module_is_a_compilation_error() {
        let directory = tempfile::tempdir().unwrap();
        let source_path = directory.path().join("main.slint");
        let output_path = directory.path().join("main.rs");
        std::fs::write(&source_path, "export component Main inherits Window {}").unwrap();

        let config = CompilerConfiguration::new().as_library("TestLibrary").rust_module("🍰🍔🍕");
        let error = compile_with_output_path(&source_path, &output_path, config).unwrap_err();

        let CompileError::CompileError(messages) = error else {
            panic!("Expected a compilation error, got {error:?}");
        };
        assert!(
            messages.iter().any(|message| message.contains("Invalid rust_module")),
            "{messages:?}"
        );
        assert!(!output_path.exists());
    }

    #[test]
    fn translation_domain_selects_the_bundled_translation_file() {
        let directory = tempfile::tempdir().unwrap();
        let source_path = directory.path().join("main.slint");
        let output_path = directory.path().join("main.rs");
        std::fs::write(
            &source_path,
            r#"export component Main inherits Window { out property <string> greeting: @tr("Hello"); }"#,
        )
        .unwrap();
        let translations = directory.path().join("lang");
        std::fs::create_dir_all(translations.join("fr/LC_MESSAGES")).unwrap();
        std::fs::write(
            translations.join("fr/LC_MESSAGES/shared.po"),
            "msgid \"\"\nmsgstr \"\"\n\"Language: fr\\n\"\n\nmsgctxt \"Main\"\nmsgid \"Hello\"\nmsgstr \"Bonjour\"\n",
        )
        .unwrap();

        let config = CompilerConfiguration::new()
            .with_bundled_translations(&translations)
            .with_translation_domain("shared");
        compile_with_output_path(&source_path, &output_path, config).unwrap();
        assert!(std::fs::read_to_string(&output_path).unwrap().contains("Bonjour"));
    }
}

#[test]
fn project_file_defaults_use_project_file_directory_for_relative_paths() {
    use std::{collections::HashMap, fs};

    with_temp_test_dir("relative-paths", |test_root| {
        let project_file = project_file_path_in(test_root);
        fs::write(
            &project_file,
            r#"{
                "edition": "1.18",
                "main": "main.slint",
                "include-paths": ["project-include"],
                "library-paths": {"widgets": "project-lib.slint"}
            }"#,
        )
        .unwrap();

        let test_root = fs::canonicalize(test_root).unwrap();
        let (config, project_file) = CompilerConfiguration::new()
            .with_absolute_paths(&test_root)
            .resolve_project_file(&test_root)
            .unwrap();

        assert_eq!(config.include_paths, vec![test_root.join("project-include")]);
        assert_eq!(
            config.library_paths,
            HashMap::from([("widgets".to_string(), test_root.join("project-lib.slint"))])
        );
        assert_eq!(
            project_file.unwrap().source_path().as_native_path().unwrap(),
            project_file_path_in(&test_root)
        );
    });
}

#[test]
fn explicit_settings_add_to_the_project_file_paths() {
    use std::{collections::HashMap, fs, path::PathBuf};

    with_temp_test_dir("override-precedence", |test_root| {
        let project_file = project_file_path_in(test_root);
        fs::write(
            &project_file,
            r#"{
                "edition": "1.20",
                "main": "main.slint",
                "include-paths": ["project-include"],
                "library-paths": {"widgets": "project-lib.slint", "icons": "icons.slint"}
            }"#,
        )
        .unwrap();

        let test_root = fs::canonicalize(test_root).unwrap();
        let (config, _) = CompilerConfiguration::new()
            .with_include_paths(vec![PathBuf::from("build-include")])
            .with_library_paths(HashMap::from([(
                "widgets".to_string(),
                PathBuf::from("build-lib.slint"),
            )]))
            .with_style("build-style".into())
            .with_edition((1, 18))
            .with_absolute_paths(&test_root)
            .resolve_project_file(&test_root)
            .unwrap();

        assert_eq!(
            config.include_paths,
            vec![test_root.join("build-include"), test_root.join("project-include")]
        );
        assert_eq!(
            config.library_paths,
            HashMap::from([
                ("widgets".to_string(), test_root.join("build-lib.slint")),
                ("icons".to_string(), test_root.join("icons.slint")),
            ])
        );
        assert_eq!(config.style.as_deref(), Some("build-style"));
        assert_eq!(config.edition, Some((1, 18).into()));
    });
}

#[test]
fn explicit_build_settings_preserve_empty_values_and_false() {
    with_temp_test_dir("empty-overrides", |test_root| {
        let project_path = project_file_path_in(test_root);
        std::fs::write(
            &project_path,
            r#"{"edition":"1.20","include-paths":["include"],"library-paths":{"widgets":"lib"}}"#,
        )
        .unwrap();
        let project = ProjectFile::load(project_path).unwrap();
        let config = CompilerConfiguration::new()
            .with_include_paths(vec![])
            .with_library_paths(HashMap::new())
            .with_style(String::new())
            .with_scale_factor(0.)
            .with_bundled_translations(PathBuf::new())
            .with_default_translation_context(DefaultTranslationContext::None)
            .with_debug_info(false)
            .resolve(Some(&project));
        let project_data = project.resolved_data();
        assert_eq!(Some(config.include_paths), project_data.include_paths);
        assert_eq!(Some(config.library_paths), project_data.library_paths);
        assert_eq!(config.style.as_deref(), Some(""));
        assert_eq!(config.const_scale_factor, Some(0.));
        assert_eq!(config.bundled_translations_path, Some(PathBuf::new()));
        assert_eq!(config.default_translation_context, DefaultTranslationContext::None);
        assert!(!config.debug_info);
    });
}

#[test]
fn build_settings_adapt_all_resource_kinds() {
    use i_slint_compiler::EmbedResourcesKind as InternalKind;
    for (public_kind, internal_kind) in [
        (EmbedResourcesKind::AsAbsolutePath, InternalKind::OnlyBuiltinResources),
        (EmbedResourcesKind::EmbedFiles, InternalKind::EmbedAllResources),
        #[cfg(feature = "renderer-software")]
        (EmbedResourcesKind::EmbedForSoftwareRenderer, InternalKind::EmbedTextures),
    ] {
        assert_eq!(
            CompilerConfiguration::new().embed_resources(public_kind).resolve(None).embed_resources,
            internal_kind
        );
    }
}

#[test]
fn omitted_build_settings_keep_compiler_defaults() {
    let config = CompilerConfiguration::new().resolve(None);
    let defaults = i_slint_compiler::CompilerConfiguration::new(
        i_slint_compiler::generator::OutputFormat::Rust,
    );
    assert_eq!(config.embed_resources, defaults.embed_resources);
    assert_eq!(config.const_scale_factor, defaults.const_scale_factor);
    assert_eq!(config.bundled_translations_path, defaults.bundled_translations_path);
    assert_eq!(config.default_translation_context, defaults.default_translation_context);
    assert_eq!(config.debug_info, defaults.debug_info);
    assert_eq!(config.library_name, defaults.library_name);
    assert_eq!(config.rust_module, defaults.rust_module);
    #[cfg(feature = "sdf-fonts")]
    assert_eq!(config.use_sdf_fonts, defaults.use_sdf_fonts);
}

#[test]
fn cargo_translation_paths_include_environment_defaults() {
    let manifest_dir = root_path_prefix().join("cargo-manifest");
    let defaults = i_slint_compiler::CompilerConfiguration::new(
        i_slint_compiler::generator::OutputFormat::Rust,
    );
    assert_eq!(
        CompilerConfiguration::new()
            .resolve_for_cargo(None, &manifest_dir)
            .bundled_translations_path,
        defaults.bundled_translations_path.map(|path| manifest_dir.join(path))
    );
    for path in [PathBuf::from("translations"), root_path_prefix().join("absolute/translations")] {
        assert_eq!(
            CompilerConfiguration::new()
                .with_bundled_translations(&path)
                .resolve_for_cargo(None, &manifest_dir)
                .bundled_translations_path,
            Some(manifest_dir.join(path))
        );
    }
}

#[cfg(feature = "experimental-module-builds")]
#[test]
fn build_module_settings_preserve_empty_values() {
    for name in ["", "widgets"] {
        let config = CompilerConfiguration::new().as_library(name).rust_module(name).resolve(None);
        assert_eq!(config.library_name.as_deref(), Some(name));
        assert_eq!(config.rust_module.as_deref(), Some(name));
    }
}

#[cfg(feature = "sdf-fonts")]
#[test]
fn build_sdf_settings_preserve_false() {
    for enabled in [false, true] {
        let config = CompilerConfiguration::new().with_sdf_fonts(enabled).resolve(None);
        assert_eq!(config.use_sdf_fonts, enabled);
    }
}

#[test]
fn compiler_configuration_defaults_without_project_file() {
    use std::fs;

    with_temp_test_dir("optional-project-file", |test_root| {
        let (config, project_file) = CompilerConfiguration::new()
            .resolve_project_file(&test_root.join("main.slint"))
            .unwrap();
        assert!(config.style.is_none());
        assert!(project_file.is_none());

        let project_file = project_file_path_in(test_root);
        fs::write(
            &project_file,
            r#"{"edition": "1.20", "main":"main.slint","include-paths":["include"]}"#,
        )
        .unwrap();

        let (config, _) = CompilerConfiguration::new().resolve_project_file(test_root).unwrap();
        assert_eq!(config.include_paths, vec![test_root.join("include")]);
    });
}

#[test]
fn file_compilation_ignores_project_files() {
    use std::fs;

    with_temp_test_dir("standalone-slint-file", |test_root| {
        let ui_directory = test_root.join("ui");
        fs::create_dir_all(&ui_directory).unwrap();
        fs::write(project_file_path_in(test_root), "{").unwrap();
        fs::write(project_file_path_in(&ui_directory), "{").unwrap();

        let input_file = ui_directory.join("main.slint");
        let output_file = test_root.join("main.rs");
        fs::write(&input_file, "export component Test inherits Rectangle {}").unwrap();

        let dependencies =
            compile_with_output_path(&input_file, &output_file, CompilerConfiguration::new())
                .unwrap();
        assert!(dependencies.contains(&input_file));
        for project_file in [project_file_path_in(test_root), project_file_path_in(&ui_directory)] {
            assert!(!dependencies.contains(&project_file), "{dependencies:#?}");
        }
    });
}

#[test]
fn project_file_discovery_loads_present_paths() {
    use std::fs;

    with_temp_test_dir("discovery-present-paths", |test_root| {
        let project_file = project_file_path_in(test_root);

        fs::create_dir_all(&project_file).unwrap();

        // The message for reading a directory differs per platform, so only pin that
        // it errors instead of being swallowed like a missing file.
        assert!(CompilerConfiguration::new().resolve_project_file(test_root).is_err());
    });
}

#[test]
fn missing_main_is_a_compilation_error() {
    use std::fs;

    with_temp_test_dir("project-file-error", |test_root| {
        let project_file = project_file_path_in(test_root);
        fs::write(&project_file, r#"{ "edition": "1.20" }"#).unwrap();

        let error = compile_with_output_path(
            test_root,
            test_root.join("main.rs"),
            CompilerConfiguration::new(),
        )
        .unwrap_err();

        let CompileError::CompileError(messages) = error else {
            panic!("Expected a compilation error, got {error:?}");
        };
        assert_eq!(messages, ["Project file has no 'main' to compile"]);
    });
}

#[test]
fn output_path_compilation_tracks_project_file_dependency() {
    use std::fs;

    with_temp_test_dir("output-deps", |test_root| {
        let project_file = project_file_path_in(test_root);
        let input_file = test_root.join("main.slint");
        let output_file = test_root.join("main.rs");

        fs::write(
            &project_file,
            r#"{"edition": "1.20", "main":"main.slint","include-paths":["include"]}"#,
        )
        .unwrap();
        fs::write(&input_file, "export component Test inherits Rectangle {}").unwrap();

        let config = CompilerConfiguration::new();
        let dependencies = compile_with_output_path(test_root, &output_file, config).unwrap();

        let project_file = i_slint_compiler::source_path::clean_path(&project_file);
        assert!(
            dependencies.iter().any(|dependency| dependency == &project_file),
            "expected: {:?}\ndeps: {dependencies:#?}",
            project_file
        );
    });
}

#[test]
fn output_path_compilation_does_not_track_missing_project_file() {
    use std::fs;

    with_temp_test_dir("missing-project-deps", |test_root| {
        let project_file = project_file_path_in(test_root);
        let input_file = test_root.join("main.slint");
        let output_file = test_root.join("main.rs");

        fs::write(&input_file, "export component Test inherits Rectangle {}").unwrap();

        let config = CompilerConfiguration::new();
        let dependencies = compile_with_output_path(&input_file, &output_file, config).unwrap();

        let project_file = i_slint_compiler::source_path::clean_path(&project_file);
        assert!(
            dependencies
                .iter()
                .all(|dependency| i_slint_compiler::source_path::clean_path(dependency)
                    != project_file),
            "{dependencies:#?}"
        );
    });
}

#[test]
fn a_project_directory_compiles_its_main_file() {
    use std::fs;

    with_temp_test_dir("project-file-input", |test_root| {
        let test_root = fs::canonicalize(test_root).unwrap();
        let ui_dir = test_root.join("ui");
        let shared_dir = test_root.join("shared");
        fs::create_dir_all(&ui_dir).unwrap();
        fs::create_dir_all(&shared_dir).unwrap();

        let project_file = project_file_path_in(&test_root);
        fs::write(
            &project_file,
            r#"{ "edition": "1.20", "main": "ui/main.slint", "include-paths": ["shared"] }"#,
        )
        .unwrap();
        fs::write(
            project_file_path_in(&ui_dir),
            r#"{ "edition": "1.20", "include-paths": ["nowhere"] }"#,
        )
        .unwrap();
        fs::write(shared_dir.join("shared.slint"), "export component Shared {}").unwrap();
        let main = ui_dir.join("main.slint");
        fs::write(
            &main,
            r#"import { Shared } from "shared.slint";
               export component Test inherits Rectangle { Shared {} }"#,
        )
        .unwrap();

        let dependencies = compile_with_output_path(
            &test_root,
            test_root.join("main.rs"),
            CompilerConfiguration::new(),
        )
        .unwrap();

        assert!(dependencies.contains(&main), "{dependencies:#?}");
        assert!(dependencies.contains(&project_file), "{dependencies:#?}");
    });
}

#[test]
fn directory_without_project_file_is_a_compilation_error() {
    with_temp_test_dir("missing-project-file", |test_root| {
        let error = compile_with_output_path(
            test_root,
            test_root.join("main.rs"),
            CompilerConfiguration::new(),
        )
        .unwrap_err();
        let CompileError::CompileError(messages) = error else {
            panic!("Expected a compilation error, got {error:?}");
        };
        let expected = std::fs::read(project_file_path_in(test_root)).unwrap_err().to_string();
        assert_eq!(messages, [expected]);
    });
}

#[test]
fn project_file_can_be_compiled_directly() {
    with_temp_test_dir("direct-project-file", |test_root| {
        let project_file = project_file_path_in(test_root);
        std::fs::write(&project_file, r#"{"edition":"1.20","main":"main.slint"}"#).unwrap();
        std::fs::write(test_root.join("main.slint"), "export component Main inherits Window { }")
            .unwrap();
        let dependencies = compile_with_output_path(
            &project_file,
            test_root.join("main.rs"),
            CompilerConfiguration::new(),
        )
        .unwrap();
        assert!(dependencies.contains(&i_slint_compiler::source_path::clean_path(&project_file)));
    });
}
