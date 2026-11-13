// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

use crate::diagnostics::{ByteFormat, Diagnostic, SourceFileInner, SourceLocation, Span, Spanned};
use crate::source_path::SourcePath;
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    error::Error,
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, Default, Deserialize, Serialize, Eq, PartialEq)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct ProjectFileData {
    /// The schema that editors validate the file against. The compiler ignores it.
    #[serde(rename = "$schema")]
    pub schema: Option<String>,

    pub library_paths: Option<HashMap<String, PathBuf>>,

    pub include_paths: Option<Vec<PathBuf>>,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub fonts: Option<Vec<PathBuf>>,

    pub experimental_features: Option<crate::ExperimentalFeatures>,

    pub main: Option<PathBuf>,

    /// Selects the language behavior of this Slint release. Required in a project file.
    pub edition: Option<SlintEdition>,

    #[serde(default, deserialize_with = "ignore_metadata", skip_serializing)]
    pub metadata: (),
}

fn ignore_metadata<'de, Deserializer: serde::Deserializer<'de>>(
    deserializer: Deserializer,
) -> Result<(), Deserializer::Error> {
    serde::de::IgnoredAny::deserialize(deserializer).map(|_| ())
}

/// The `major.minor` of the Slint release whose language behavior a project uses.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct SlintEdition {
    pub major: u32,
    pub minor: u32,
}

impl SlintEdition {
    /// The release that started letting a declaration shadow the builtin members added in it or later.
    /// It's older than every edition.
    pub const V1_17: Self = Self { major: 1, minor: 17 };
    /// The oldest edition, with the language behavior of Slint 1.18 and earlier.
    pub const FIRST: Self = Self { major: 1, minor: 18 };
    pub const V1_19: Self = Self { major: 1, minor: 19 };
    pub const V1_20: Self = Self { major: 1, minor: 20 };
    /// The edition whose language a file with `edition` uses.
    pub fn effective(edition: Option<Self>) -> Self {
        edition.unwrap_or(Self::FIRST)
    }

    /// The newest edition that changes the behavior of code that compiles without warnings.
    pub const LATEST_BEHAVIOR_CHANGE: Self = Self::V1_19;

    /// The warning for an edition that misses a newer behavior change, where `setting` is
    /// the name of the setting that selected the edition.
    pub fn behavior_change_warning(self, setting: &str) -> Option<String> {
        let newer = Self::LATEST_BEHAVIOR_CHANGE;
        (self < newer).then(|| {
            format!(
                "'{setting}' is {self}, so the language behavior changes up to {newer} don't apply: review them at {}, then raise it to {newer}",
                Self::behavior_changes_url()
            )
        })
    }

    /// The info for a compilation that selects no edition.
    pub fn missing_edition_info() -> String {
        let newer = Self::LATEST_BEHAVIOR_CHANGE;
        format!(
            "No edition is set, so the language behavior changes up to {newer} don't apply: review them at {}, then set the edition to {newer} in slint-project.json or your build settings",
            Self::behavior_changes_url()
        )
    }

    /// The documentation of the behavior changes that depend on the edition.
    pub fn behavior_changes_url() -> String {
        format!(
            "https://slint.dev/releases/{}/docs/slint/guide/language/concepts/editions/#behavior-changes",
            env!("CARGO_PKG_VERSION")
        )
    }

    /// Returns `self` if this Slint supports it:
    /// if it's between [`Self::FIRST`] and [`Self::current()`].
    pub fn supported(self) -> Result<Self, String> {
        self.check_supported("The edition", |current| format!("use edition {current}"))
    }

    /// Returns `self` if it's between [`Self::FIRST`] and [`Self::current()`].
    /// Otherwise, the error calls the edition `setting`,
    /// and for a newer edition, suggests `set_current`.
    fn check_supported(
        self,
        setting: &str,
        set_current: impl FnOnce(Self) -> String,
    ) -> Result<Self, String> {
        let current = Self::current();
        if self > current {
            return Err(format!(
                "{setting} is {self}, newer than Slint {current}: upgrade Slint, or {}",
                set_current(current)
            ));
        }
        if self < Self::FIRST {
            return Err(format!(
                "{setting} is {self}, older than {}, the first edition",
                Self::FIRST
            ));
        }
        Ok(self)
    }

    /// Parses an edition that this Slint supports, see [`Self::supported()`].
    pub fn parse_supported(s: &str) -> Result<Self, String> {
        s.parse::<Self>()?.supported()
    }

    /// Parses the value of the `#[edition]` attribute of `slint!`, such as `"1.20"` with its quotes.
    pub fn parse_rust_macro_attribute(value: &str) -> Result<Self, String> {
        let current = Self::current();
        let edition: Self = value
            .strip_prefix('"')
            .and_then(|value| value.strip_suffix('"'))
            .ok_or_else(|| format!("'edition' takes a string, such as \"{current}\""))?
            .parse()?;
        edition.check_supported("'edition'", |current| format!("set '#[edition = \"{current}\"]'"))
    }

    /// Parses `major.minor`, such as `"1.20"`, where neither number has a leading zero.
    const fn parse(text: &str) -> Option<Self> {
        let bytes = text.as_bytes();
        let mut numbers = [0u32; 2];
        let mut part = 0;
        let mut start = 0;
        let mut i = 0;
        while i <= bytes.len() {
            if i == bytes.len() || bytes[i] == b'.' {
                let len = i - start;
                if len == 0 || (len > 1 && bytes[start] == b'0') {
                    return None;
                }
                if i == bytes.len() {
                    break;
                }
                if part == 1 {
                    return None;
                }
                part = 1;
                start = i + 1;
            } else if bytes[i].is_ascii_digit() {
                numbers[part] = match numbers[part].checked_mul(10) {
                    Some(n) => match n.checked_add((bytes[i] - b'0') as u32) {
                        Some(n) => n,
                        None => return None,
                    },
                    None => return None,
                };
            } else {
                return None;
            }
            i += 1;
        }
        if part == 1 { Some(Self { major: numbers[0], minor: numbers[1] }) } else { None }
    }

    /// Parses a `major.minor` literal, such as `"1.20"`.
    /// Panics on anything else, which fails the build when evaluated in a `const` block.
    pub const fn from_literal(text: &str) -> Self {
        match Self::parse(text) {
            Some(edition) => edition,
            None => panic!("a Slint edition is written as `major.minor`, such as \"1.20\""),
        }
    }

    /// The edition of this compiler's release.
    pub const fn current() -> Self {
        const CURRENT: SlintEdition = SlintEdition::from_literal(concat!(
            env!("CARGO_PKG_VERSION_MAJOR"),
            ".",
            env!("CARGO_PKG_VERSION_MINOR")
        ));
        CURRENT
    }
}

impl From<(u32, u32)> for SlintEdition {
    fn from((major, minor): (u32, u32)) -> Self {
        Self { major, minor }
    }
}

impl std::fmt::Display for SlintEdition {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}", self.major, self.minor)
    }
}

impl std::str::FromStr for SlintEdition {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s).ok_or_else(|| {
            format!(
                "'{s}' is not a Slint edition: write the major and minor version, such as \"{}\"",
                Self::current()
            )
        })
    }
}

impl Serialize for SlintEdition {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for SlintEdition {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl serde::de::Visitor<'_> for Visitor {
            type Value = SlintEdition;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                write!(f, "a Slint edition string, such as \"{}\"", SlintEdition::current())
            }
            fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Self::Value, E> {
                v.parse().map_err(E::custom)
            }
        }
        deserializer.deserialize_str(Visitor)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectFile {
    source_path: SourcePath,
    data: ProjectFileData,
    edition: SlintEdition,
    /// The file and byte range of the `#[edition]` of a `slint!` macro that sets `edition`.
    rust_macro_edition: Option<(SourcePath, core::ops::Range<usize>)>,
    /// The text of the file and the byte range of each entry of `fonts`, when it has any.
    font_spans: Option<(String, Vec<Option<core::ops::Range<usize>>>)>,
}

pub const FILE_NAME: &str = "slint-project.json";

/// An entry of `fonts` in a project file.
#[derive(Clone, Debug, PartialEq)]
pub enum FontEntry {
    /// A font file, resolved against the directory of the project file.
    File(SourcePath),
    /// The path of a font file in a library, without the leading `@`.
    Library(String),
}

impl core::fmt::Display for FontEntry {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::File(path) => path.fmt(f),
            Self::Library(path) => write!(f, "@{path}"),
        }
    }
}

/// Returns whether `path` names a project file.
pub fn is_project_file(path: &Path) -> bool {
    path.file_name().is_some_and(|name| name == FILE_NAME)
}

pub fn project_root(path: &Path) -> &Path {
    if is_project_file(path) {
        path.parent().filter(|parent| !parent.as_os_str().is_empty()).unwrap_or(Path::new("."))
    } else {
        path
    }
}

pub fn normalize_project_root(root: SourcePath) -> SourcePath {
    if let Some(path) = root.as_native_path() {
        SourcePath::File(project_root(path).to_path_buf())
    } else if root.file_name() == Some(FILE_NAME) {
        root.parent()
    } else {
        root
    }
}

fn project_file_input_error(input: &SourcePath) -> String {
    let project_directory = input.parent();
    let project_directory =
        if project_directory.as_native_path().is_some_and(|path| path.as_os_str().is_empty()) {
            ".".to_string()
        } else {
            project_directory.to_string()
        };
    format!(
        "A `{FILE_NAME}` cannot be compiled directly; pass its directory instead ({project_directory})"
    )
}

/// Resolves the file a tool was asked to compile.
///
/// A directory resolves to the main file specified by its `slint-project.json`.
/// A source file resolves to itself without loading a project file.
pub fn resolve_input(input: &Path) -> Result<(PathBuf, Option<ProjectFile>), Diagnostic> {
    let input = project_root(input);
    if !input.is_dir() {
        return Ok((input.to_path_buf(), None));
    }
    let project_file_path = input.join(FILE_NAME);
    let project_file =
        ProjectFile::load_with_source(&project_file_path).map_err(|(error, source)| {
            project_load_error(&SourcePath::new(&project_file_path), error, source)
        })?;
    let entry = project_file.main_to_compile()?.into_native_path().ok_or_else(|| {
        project_error(
            "Project file must specify a local file for 'main'".into(),
            project_file.source_path(),
        )
    })?;
    Ok((entry, Some(project_file)))
}

async fn load_from_root_with_file_loader(
    root: SourcePath,
    file_loader: Option<&crate::OpenImportCallback>,
) -> Result<Option<ProjectFile>, Diagnostic> {
    let path = root
        .join(FILE_NAME)
        .ok_or_else(|| project_error(format!("Cannot resolve {FILE_NAME} under {root}"), &root))?;
    match ProjectFile::load_with_file_loader_and_source(path.clone(), file_loader).await {
        Ok(project_file) => Ok(Some(project_file)),
        Err((error, _))
            if error
                .downcast_ref::<std::io::Error>()
                .is_some_and(|error| error.kind() == std::io::ErrorKind::NotFound) =>
        {
            Ok(None)
        }
        Err((error, source)) => Err(project_load_error(&path, error, source)),
    }
}

fn project_error(message: String, path: &SourcePath) -> Diagnostic {
    Diagnostic::error(
        message,
        SourceLocation {
            source_file: Some(SourceFileInner::from_path_only(path.clone())),
            span: Span::new(0, 0),
        },
    )
}

pub fn project_load_error(
    path: &SourcePath,
    error: Box<dyn Error>,
    source: Option<Vec<u8>>,
) -> Diagnostic {
    let mut message = error.to_string();
    if let Some(error) = error.downcast_ref::<serde_json::Error>() {
        // serde_json adds an "at line X column Y" suffix to the error message.
        // Strip it, as our diagnostics already contain the line/column info.
        let suffix = format!(" at line {} column {}", error.line(), error.column());
        if let Some(without_location) = message.strip_suffix(&suffix) {
            message = without_location.to_owned();
        }
    }
    let location = error.downcast_ref::<serde_json::Error>().and_then(|error| {
        let source = String::from_utf8(source?).ok()?;
        if error.line() == 0 {
            return None;
        }
        let source_file = std::sync::Arc::new(SourceFileInner::new(path.clone(), source));
        let offset = source_file.offset(error.line(), error.column(), ByteFormat::Utf8);
        Some(SourceLocation { source_file: Some(source_file), span: Span::new(offset, 0) })
    });
    match location {
        Some(location) => Diagnostic::error(message, location),
        None => project_error(message, path),
    }
}

/// The root file to compile for an input, see [`load_input()`].
pub struct Input {
    pub source: SourcePath,
    pub source_code: String,
    pub project_file: Option<ProjectFile>,
}

/// Finds the root file to compile for `input`, which may be a project directory or a project file URL, and reads it.
/// `source_code` is the contents of `input`, if the caller has them already.
/// `project_root` is the directory whose project file applies to `input`.
/// `file_loader` reads a file before the file system does, such as an editor's unsaved document.
/// A failure goes to `diagnostics`.
/// Also returns the files whose change should trigger a new compilation;
/// without `file_loader`, only those that exist, as a build system can't track the others.
pub async fn load_input(
    input: &SourcePath,
    source_code: Option<String>,
    project_root: Option<SourcePath>,
    file_loader: Option<crate::OpenImportCallback>,
    diagnostics: &mut crate::diagnostics::BuildDiagnostics,
) -> (Option<Input>, Vec<SourcePath>) {
    let attempted_paths = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let file_loader = {
        let attempted_paths = attempted_paths.clone();
        std::rc::Rc::new(
            move |path: SourcePath| -> core::pin::Pin<
                Box<dyn Future<Output = Option<std::io::Result<String>>>>,
            > {
                if file_loader.is_some() || path.exists() {
                    attempted_paths.borrow_mut().push(path.clone());
                }
                match &file_loader {
                    Some(file_loader) => file_loader(path),
                    None => Box::pin(async { None }),
                }
            },
        ) as crate::OpenImportCallback
    };
    let is_project_file = input.file_name() == Some(FILE_NAME);
    let resolved = if is_project_file && (source_code.is_some() || project_root.is_some()) {
        Err(project_error(project_file_input_error(input), input))
    } else if let Some(root) = project_root {
        load_from_root_with_file_loader(root, Some(&file_loader))
            .await
            .map(|project_file| (input.clone(), project_file))
    } else if is_project_file && input.as_native_path().is_none() {
        ProjectFile::load_with_file_loader_diagnostic(input.clone(), Some(&file_loader))
            .await
            .and_then(|project_file| Ok((project_file.main_to_compile()?, Some(project_file))))
    } else if let Some(path) = input.as_native_path().filter(|_| source_code.is_none()) {
        resolve_input(path).map(|(source, project_file)| (SourcePath::new(source), project_file))
    } else {
        Ok((input.clone(), None))
    };
    let mut error = |message: String, path: &SourcePath, span| {
        diagnostics.push_error_with_span(
            message,
            crate::diagnostics::SourceLocation {
                source_file: Some(crate::diagnostics::SourceFileInner::from_path_only(
                    path.clone(),
                )),
                span,
            },
        );
        attempted_paths.borrow_mut().push(path.clone());
        None
    };
    let loaded = match resolved {
        Err(diagnostic) => {
            if let Some(source_file) = Spanned::source_file(&diagnostic) {
                attempted_paths.borrow_mut().push(source_file.path().clone());
            }
            diagnostics.push_compiler_error(diagnostic);
            None
        }
        Ok((source, project_file)) => {
            if let Some(project_file) = &project_file {
                attempted_paths.borrow_mut().push(project_file.source_path().clone());
            }
            let source_code = if source == *input { source_code } else { None };
            let is_rust = source.extension() == Some("rs");
            let mut rust_macro_edition = None;
            let mut extract_rust_macro = |source_code: String| {
                if !is_rust {
                    return Ok(source_code);
                }
                rust_macro_edition = crate::lexer::extract_rust_macro_edition(&source_code)
                    .map(|(value, range)| (value.to_owned(), range));
                crate::lexer::extract_rust_macro(source_code)
                    .ok_or_else(|| "No `slint!` macro".to_string())
            };
            let source_code = match source_code {
                Some(source_code) => Ok(source_code),
                None => match (file_loader(source.clone()).await, source.as_native_path()) {
                    (Some(source_code), _) => source_code
                        .map_err(|error| error.to_string())
                        .and_then(&mut extract_rust_macro),
                    (None, Some(path)) if is_rust => std::fs::read_to_string(path)
                        .map_err(|error| format!("Could not load {}: {error}", path.display()))
                        .and_then(&mut extract_rust_macro),
                    (None, Some(path)) => crate::diagnostics::load_from_path(path)
                        .map_err(|diagnostic| diagnostic.message().to_string()),
                    (None, None) => source
                        .read_to_string()
                        .map_err(|error| format!("Could not load {source}: {error}")),
                },
            };
            let project_file = match rust_macro_edition {
                None => project_file,
                Some((value, range)) => match SlintEdition::parse_rust_macro_attribute(&value) {
                    Ok(edition) => Some(ProjectFile::with_rust_macro_edition(
                        project_file,
                        edition,
                        source.clone(),
                        range,
                    )),
                    Err(message) => {
                        let span = crate::diagnostics::Span::new(range.start, range.len());
                        return (error(message, &source, span), attempted_paths.take());
                    }
                },
            };
            match source_code {
                Err(message) => error(message, &source, Default::default()),
                Ok(source_code) => Some(Input { source, source_code, project_file }),
            }
        }
    };
    (loaded, attempted_paths.take())
}

impl ProjectFile {
    pub fn load(path: impl AsRef<Path>) -> Result<Self, Box<dyn Error>> {
        Self::load_with_source(path).map_err(|(error, _)| error)
    }

    fn load_with_source(path: impl AsRef<Path>) -> Result<Self, (Box<dyn Error>, Option<Vec<u8>>)> {
        let source_path = normalize_project_file_path(SourcePath::File(
            crate::source_path::clean_path(path.as_ref()),
        ));
        let source = source_path.read().map_err(|error| (error.into(), None))?.into_owned();
        Self::parse(source_path, source.clone()).map_err(|error| (error, Some(source)))
    }

    /// Parses project-file contents without reading from disk.
    pub fn parse(source_path: SourcePath, mut source: Vec<u8>) -> Result<Self, Box<dyn Error>> {
        let original = source.clone();
        blank_out_comments(&mut source);
        let current = SlintEdition::current();
        let missing = || format!("'edition' is missing: add \"edition\": \"{current}\"").into();
        if source.iter().all(u8::is_ascii_whitespace) {
            return Err(missing());
        }
        // Before the strict parse, which rejects the settings that a newer Slint added.
        #[derive(Deserialize)]
        #[serde(rename_all = "kebab-case")]
        struct EditionOnly {
            edition: Option<SlintEdition>,
        }
        if let Some(version) = serde_json::from_slice::<EditionOnly>(&source)?.edition {
            version.check_supported("'edition'", |current| {
                format!("set \"edition\": \"{current}\"")
            })?;
        }
        let data: ProjectFileData = serde_json::from_slice(&source)?;
        let Some(edition) = data.edition else { return Err(missing()) };
        let font_spans = data.fonts.as_ref().and_then(|fonts| {
            let spans = font_spans(core::str::from_utf8(&source).ok()?, fonts);
            Some((String::from_utf8(original).ok()?, spans))
        });

        Ok(Self { source_path, data, edition, rust_macro_edition: None, font_spans })
    }

    pub async fn load_with_file_loader(
        path: SourcePath,
        file_loader: Option<&crate::OpenImportCallback>,
    ) -> Result<Self, Box<dyn Error>> {
        Self::load_with_file_loader_and_source(path, file_loader).await.map_err(|(error, _)| error)
    }

    pub async fn load_with_file_loader_diagnostic(
        path: SourcePath,
        file_loader: Option<&crate::OpenImportCallback>,
    ) -> Result<Self, Diagnostic> {
        let path = normalize_project_file_path(path);
        Self::load_with_file_loader_and_source(path.clone(), file_loader)
            .await
            .map_err(|(error, source)| project_load_error(&path, error, source))
    }

    async fn load_with_file_loader_and_source(
        path: SourcePath,
        file_loader: Option<&crate::OpenImportCallback>,
    ) -> Result<Self, (Box<dyn Error>, Option<Vec<u8>>)> {
        let path = normalize_project_file_path(path);
        let source = if let Some(result) = match file_loader {
            Some(file_loader) => file_loader(path.clone()).await,
            None => None,
        } {
            result.map_err(|error| (error.into(), None))?.into_bytes()
        } else {
            if cfg!(target_arch = "wasm32") && matches!(path, SourcePath::File(_)) {
                return Err((std::io::Error::from(std::io::ErrorKind::NotFound).into(), None));
            }
            path.read().map_err(|error| (error.into(), None))?.into_owned()
        };
        Self::parse(path, source.clone()).map_err(|error| (error, Some(source)))
    }

    pub fn source_path(&self) -> &SourcePath {
        &self.source_path
    }

    pub fn library_paths(&self) -> Option<&HashMap<String, PathBuf>> {
        self.data.library_paths.as_ref()
    }

    pub fn include_paths(&self) -> Option<&Vec<PathBuf>> {
        self.data.include_paths.as_ref()
    }

    /// The entries of `fonts`, each with where it is in the file, for diagnostics about it.
    pub fn fonts(&self) -> Vec<(FontEntry, SourceLocation)> {
        let fonts = self.data.fonts.as_deref().unwrap_or_default();
        let project_directory = self.source_path.parent();
        let (source_file, spans) = match &self.font_spans {
            Some((text, spans)) => (
                std::sync::Arc::new(SourceFileInner::new(self.source_path.clone(), text.clone())),
                spans.as_slice(),
            ),
            None => (SourceFileInner::from_path_only(self.source_path.clone()), &[][..]),
        };
        fonts
            .iter()
            .enumerate()
            .map(|(index, font)| {
                let font = font.to_string_lossy();
                let entry = match font.strip_prefix('@') {
                    Some(library_path) => FontEntry::Library(library_path.into()),
                    None => FontEntry::File(
                        project_directory.join(&font).unwrap_or_else(|| SourcePath::new(&*font)),
                    ),
                };
                let location = SourceLocation {
                    source_file: Some(source_file.clone()),
                    span: spans
                        .get(index)
                        .cloned()
                        .flatten()
                        .map_or(Span::new(0, 0), |span| Span::new(span.start, span.len())),
                };
                (entry, location)
            })
            .collect()
    }

    pub fn experimental_features(&self) -> Option<crate::ExperimentalFeatures> {
        self.data.experimental_features
    }

    pub fn edition(&self) -> SlintEdition {
        self.edition
    }

    /// Where `edition` is set, for diagnostics about it.
    pub fn edition_location(&self) -> crate::diagnostics::SourceLocation {
        let (path, span) = match &self.rust_macro_edition {
            Some((path, range)) => (path, crate::diagnostics::Span::new(range.start, range.len())),
            // `slint!` shows a diagnostic at offset 0 on the first token of the macro.
            None => (&self.source_path, crate::diagnostics::Span::new(0, 0)),
        };
        crate::diagnostics::SourceLocation {
            source_file: Some(crate::diagnostics::SourceFileInner::from_path_only(path.clone())),
            span,
        }
    }

    /// `project_file`, or one without other settings, with the edition of a `slint!` macro.
    fn with_rust_macro_edition(
        project_file: Option<Self>,
        edition: SlintEdition,
        rust_file: SourcePath,
        range: core::ops::Range<usize>,
    ) -> Self {
        let mut project_file = project_file.unwrap_or_else(|| Self {
            source_path: rust_file.clone(),
            data: Default::default(),
            edition,
            rust_macro_edition: None,
            font_spans: None,
        });
        project_file.data.edition = Some(edition);
        project_file.edition = edition;
        project_file.rust_macro_edition = Some((rust_file, range));
        project_file
    }

    /// The `.slint` file to compile when a tool is given this project file.
    pub fn main(&self) -> Option<SourcePath> {
        self.source_path.parent().join(&self.data.main.as_ref()?.to_string_lossy())
    }

    /// The [`Self::main`] file, or an error on the project file if it has none.
    pub fn main_to_compile(&self) -> Result<SourcePath, Diagnostic> {
        self.main().ok_or_else(|| {
            project_error("Project file has no 'main' to compile".into(), self.source_path())
        })
    }

    pub fn into_compiler_configuration(
        &self,
        output_format: crate::generator::OutputFormat,
    ) -> crate::CompilerConfiguration {
        let mut compiler_config = crate::CompilerConfiguration::new(output_format);
        self.apply_to(&mut compiler_config);
        compiler_config
    }

    /// Applies the settings of the project file to `compiler_config`,
    /// leaving the settings the project file doesn't specify untouched.
    /// Its experimental features add to the ones `compiler_config` already enables.
    pub fn apply_to(&self, compiler_config: &mut crate::CompilerConfiguration) {
        self.resolved_data().apply_to(compiler_config);
        compiler_config.edition_location = Some(self.edition_location());
        compiler_config.project_roots = vec![normalize_project_root(self.source_path.clone())];
        compiler_config.project_files = match self.rust_macro_edition {
            None => vec![self.source_path.clone()],
            Some(_) => Vec::new(),
        };
    }

    pub fn resolved_data(&self) -> ProjectFileData {
        let project_directory = self.source_path.parent();
        let mut data = self.data.clone();
        if let Some(include_paths) = &mut data.include_paths {
            for path in include_paths {
                *path = resolve_source_relative_path(&project_directory, path.clone());
            }
        }
        if let Some(library_paths) = &mut data.library_paths {
            for path in library_paths.values_mut() {
                *path = resolve_source_relative_path(&project_directory, path.clone());
            }
        }
        #[expect(deprecated)]
        {
            data.main = self.main().map(|entry| entry.to_legacy_path());
        }
        data
    }
}

/// Appends the `paths` that `include_paths` doesn't contain yet.
pub fn append_include_paths(include_paths: &mut Vec<PathBuf>, paths: Vec<PathBuf>) {
    for path in paths {
        if !include_paths.contains(&path) {
            include_paths.push(path);
        }
    }
}

impl ProjectFileData {
    fn merged_with(&self, project: ProjectFileData) -> ProjectFileData {
        let mut merged = self.clone();
        if let (Some(include_paths), Some(project_paths)) =
            (&mut merged.include_paths, project.include_paths)
        {
            append_include_paths(include_paths, project_paths);
        }
        if let (Some(library_paths), Some(project_paths)) =
            (&mut merged.library_paths, project.library_paths)
        {
            for (name, path) in project_paths {
                library_paths.entry(name).or_insert(path);
            }
        }
        merged
    }

    pub fn apply_to(&self, compiler_config: &mut crate::CompilerConfiguration) {
        let Self {
            schema: _,
            library_paths,
            include_paths,
            fonts: _,
            experimental_features,
            main: _,
            edition,
            metadata: (),
        } = self;
        if let Some(include_paths) = include_paths {
            compiler_config.include_paths = include_paths.clone();
        }
        if let Some(library_paths) = library_paths {
            compiler_config.library_paths = library_paths.clone();
        }
        if let Some(experimental_features) = experimental_features {
            compiler_config.experimental_features |= *experimental_features;
        }
        if let Some(edition) = edition {
            compiler_config.edition = Some(*edition);
            compiler_config.edition_location = None;
        }
    }
}

/// The settings that a caller set explicitly through an API, which win over the project file.
#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct Overrides {
    pub project: ProjectFileData,
    pub style: Option<String>,
    #[serde(default, deserialize_with = "deserialize_supported_enum")]
    pub embed_resources: Option<crate::EmbedResourcesKind>,
    pub const_scale_factor: Option<f32>,
    #[cfg(feature = "bundle-translations")]
    pub bundled_translations_path: Option<PathBuf>,
    #[serde(default, deserialize_with = "deserialize_supported_enum")]
    pub default_translation_context: Option<crate::DefaultTranslationContext>,
    pub debug_info: Option<bool>,
    pub library_name: Option<String>,
    pub rust_module: Option<String>,
    #[cfg(all(feature = "renderer-software", feature = "sdf-fonts"))]
    pub use_sdf_fonts: Option<bool>,
}

fn deserialize_supported_enum<'de, D: serde::Deserializer<'de>, T: serde::de::DeserializeOwned>(
    deserializer: D,
) -> Result<Option<T>, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    match serde_json::from_value(value) {
        Ok(value) => Ok(value),
        Err(error) if error.to_string().starts_with("unknown variant") => Ok(None),
        Err(error) => Err(serde::de::Error::custom(error)),
    }
}

impl Overrides {
    /// Applies `project_file` to `config`, then these overrides.
    /// Experimental features set here replace the project file's.
    /// Include paths and library paths add to those of the project file.
    /// An include path comes before the project file's,
    /// and a library path replaces the project file's library of the same name.
    pub fn apply(
        &self,
        project_file: Option<&ProjectFile>,
        config: &mut crate::CompilerConfiguration,
    ) {
        let features_without_project = config.experimental_features;
        if let Some(project_file) = project_file {
            project_file.apply_to(config);
        }
        let Self {
            project,
            style,
            embed_resources,
            const_scale_factor,
            #[cfg(feature = "bundle-translations")]
            bundled_translations_path,
            default_translation_context,
            debug_info,
            library_name,
            rust_module,
            #[cfg(all(feature = "renderer-software", feature = "sdf-fonts"))]
            use_sdf_fonts,
        } = self;
        if project.experimental_features.is_some() {
            config.experimental_features = features_without_project;
        }
        let project_data = project_file.map(ProjectFile::resolved_data).unwrap_or_default();
        project.merged_with(project_data).apply_to(config);
        if let Some(style) = style {
            config.style = Some(style.clone());
        }
        if let Some(embed_resources) = embed_resources {
            config.embed_resources = *embed_resources;
        }
        if let Some(const_scale_factor) = const_scale_factor {
            config.const_scale_factor = Some(*const_scale_factor);
        }
        #[cfg(feature = "bundle-translations")]
        if let Some(bundled_translations_path) = bundled_translations_path {
            config.bundled_translations_path = Some(bundled_translations_path.clone());
        }
        if let Some(default_translation_context) = default_translation_context {
            config.default_translation_context = default_translation_context.clone();
        }
        if let Some(debug_info) = debug_info {
            config.debug_info = *debug_info;
        }
        if let Some(library_name) = library_name {
            config.library_name = Some(library_name.clone());
        }
        if let Some(rust_module) = rust_module {
            config.rust_module = Some(rust_module.clone());
        }
        #[cfg(all(feature = "renderer-software", feature = "sdf-fonts"))]
        if let Some(use_sdf_fonts) = use_sdf_fonts {
            config.use_sdf_fonts = *use_sdf_fonts;
        }
    }

    pub fn merge(&mut self, other: Self) {
        let Self {
            project,
            style,
            embed_resources,
            const_scale_factor,
            #[cfg(feature = "bundle-translations")]
            bundled_translations_path,
            default_translation_context,
            debug_info,
            library_name,
            rust_module,
            #[cfg(all(feature = "renderer-software", feature = "sdf-fonts"))]
            use_sdf_fonts,
        } = other;
        let ProjectFileData {
            schema,
            library_paths,
            include_paths,
            fonts,
            experimental_features,
            main,
            edition,
            metadata: (),
        } = project;
        replace_if_supplied(&mut self.project.schema, schema);
        replace_if_supplied(&mut self.project.library_paths, library_paths);
        replace_if_supplied(&mut self.project.include_paths, include_paths);
        replace_if_supplied(&mut self.project.fonts, fonts);
        replace_if_supplied(&mut self.style, style);
        replace_if_supplied(&mut self.project.experimental_features, experimental_features);
        replace_if_supplied(&mut self.project.main, main);
        replace_if_supplied(&mut self.project.edition, edition);
        replace_if_supplied(&mut self.embed_resources, embed_resources);
        replace_if_supplied(&mut self.const_scale_factor, const_scale_factor);
        #[cfg(feature = "bundle-translations")]
        replace_if_supplied(&mut self.bundled_translations_path, bundled_translations_path);
        replace_if_supplied(&mut self.default_translation_context, default_translation_context);
        replace_if_supplied(&mut self.debug_info, debug_info);
        replace_if_supplied(&mut self.library_name, library_name);
        replace_if_supplied(&mut self.rust_module, rust_module);
        #[cfg(all(feature = "renderer-software", feature = "sdf-fonts"))]
        replace_if_supplied(&mut self.use_sdf_fonts, use_sdf_fonts);
    }
}

fn replace_if_supplied<T>(target: &mut Option<T>, supplied: Option<T>) {
    if supplied.is_some() {
        *target = supplied;
    }
}

/// The byte range of each entry of `fonts` in `source`, the project file without comments.
/// An entry that `source` spells with other escapes than serde_json has none.
fn font_spans(source: &str, fonts: &[PathBuf]) -> Vec<Option<core::ops::Range<usize>>> {
    let array = source.match_indices("\"fonts\"").find_map(|(index, key)| {
        let rest = source[index + key.len()..].trim_start().strip_prefix(':')?.trim_start();
        rest.starts_with('[').then(|| source.len() - rest.len())
    });
    let Some(mut from) = array else { return Vec::new() };
    fonts
        .iter()
        .map(|font| {
            let entry = serde_json::to_string(&font.to_string_lossy()).ok()?;
            let start = from + source[from..].find(&entry)?;
            from = start + entry.len();
            Some(start..from)
        })
        .collect()
}

/// Overwrites `//` and `/* */` comments with spaces, so that serde_json accepts the file.
/// Newlines are kept, so the line and column of a parse error stay correct.
///
/// Scanning bytes is enough: every byte of a multi-byte UTF-8 character has the high bit set.
fn blank_out_comments(source: &mut [u8]) {
    let mut index = 0;

    while index < source.len() {
        match source[index] {
            // Skip over string literals, a slash inside one is content.
            b'"' => {
                index += 1;
                while index < source.len() {
                    match source[index] {
                        b'\\' => index += 2,
                        b'"' => {
                            index += 1;
                            break;
                        }
                        _ => index += 1,
                    }
                }
            }
            b'/' if source.get(index + 1) == Some(&b'/') => {
                while index < source.len() && source[index] != b'\n' {
                    source[index] = b' ';
                    index += 1;
                }
            }
            b'/' if source.get(index + 1) == Some(&b'*') => {
                source[index] = b' ';
                source[index + 1] = b' ';
                index += 2;
                while index < source.len() {
                    if source[index] == b'*' && source.get(index + 1) == Some(&b'/') {
                        source[index] = b' ';
                        source[index + 1] = b' ';
                        index += 2;
                        break;
                    }
                    if source[index] != b'\n' {
                        source[index] = b' ';
                    }
                    index += 1;
                }
            }
            _ => index += 1,
        }
    }
}

pub fn normalize_project_file_path(path: SourcePath) -> SourcePath {
    match path {
        SourcePath::File(path) if !crate::source_path::is_absolute(&path.to_string_lossy()) => {
            SourcePath::new(std::env::current_dir().ok().unwrap_or_default())
                .join(&path.to_string_lossy())
                .unwrap_or(SourcePath::File(path))
        }
        path => path,
    }
}

#[expect(deprecated)]
fn resolve_source_relative_path(project_directory: &SourcePath, path: PathBuf) -> PathBuf {
    project_directory
        .join(&path.to_string_lossy())
        .map(|path| path.to_legacy_path())
        .unwrap_or(path)
}

/// Resolves `path` against `directory` the way an import is resolved.
/// `\` separates directories on every host, and an absolute `path` is returned cleaned up.
/// Use it for a path written by hand relative to a directory, such as in a project file
/// or in a build script.
#[expect(deprecated)]
pub fn resolve_relative_path(directory: &Path, path: PathBuf) -> PathBuf {
    path.to_str()
        .and_then(|relative| SourcePath::new(directory).join(relative))
        .map(|path| path.to_legacy_path())
        .unwrap_or_else(|| directory.join(path))
}

#[cfg(test)]
mod tests {
    use super::{
        FILE_NAME, FontEntry, Overrides, ProjectFile, ProjectFileData, SlintEdition,
        is_project_file, normalize_project_root, project_root, resolve_input,
        resolve_relative_path, resolve_source_relative_path,
    };
    use crate::{ExperimentalFeature, ExperimentalFeatures};
    use crate::{generator::OutputFormat, source_path::SourcePath};
    use std::{
        collections::HashMap,
        fs,
        path::{Path, PathBuf},
        time::{SystemTime, UNIX_EPOCH},
    };

    #[test]
    fn resolve_relative_path_uses_import_separators() {
        let directory = std::env::temp_dir().join("project");
        let expected = directory.join("ui").join("main.slint");
        assert_eq!(resolve_relative_path(&directory, "ui/main.slint".into()), expected);
        // A build script written on Windows passes this, and Slint 1.18 accepted it everywhere
        assert_eq!(resolve_relative_path(&directory, "ui\\main.slint".into()), expected);
        assert_eq!(resolve_relative_path(&directory, expected.clone()), expected);
    }

    #[test]
    fn build_overrides_apply_after_project_settings_and_existing_defaults() {
        with_project_file_contents(
            r#"{"edition":"1.20","include-paths":["include"],"library-paths":{"widgets":"lib"},"experimental-features":["match"]}"#,
            |path| {
                let project = ProjectFile::load(path).unwrap();
                let mut config = crate::CompilerConfiguration::new(OutputFormat::Interpreter);
                config.debug_info = true;
                config.const_scale_factor = Some(2.);
                config.experimental_features = ExperimentalFeature::Closures.into();
                let overrides = super::Overrides {
                    project: super::ProjectFileData {
                        include_paths: Some(vec![]),
                        library_paths: Some(HashMap::new()),
                        experimental_features: Some(ExperimentalFeatures::default()),
                        ..Default::default()
                    },
                    debug_info: Some(false),
                    style: Some(String::new()),
                    const_scale_factor: Some(0.),
                    ..Default::default()
                };
                overrides.apply(Some(&project), &mut config);
                let project_directory = project.source_path().parent();
                assert_eq!(
                    config.include_paths,
                    vec![resolve_source_relative_path(&project_directory, "include".into())]
                );
                assert_eq!(
                    config.library_paths,
                    HashMap::from([(
                        "widgets".into(),
                        resolve_source_relative_path(&project_directory, "lib".into())
                    )])
                );
                assert_eq!(config.style.as_deref(), Some(""));
                assert_eq!(config.experimental_features, ExperimentalFeature::Closures.into());
                assert!(!config.debug_info);
                assert_eq!(config.const_scale_factor, Some(0.));
            },
        );
    }

    #[test]
    fn override_paths_add_to_the_project_paths() {
        with_project_file_contents(
            r#"{"edition":"1.20","include-paths":["include","shared"],"library-paths":{"widgets":"lib","icons":"icons"}}"#,
            |path| {
                let project = ProjectFile::load(path).unwrap();
                let project_directory = project.source_path().parent();
                let resolve =
                    |path: &str| resolve_source_relative_path(&project_directory, path.into());
                let mut config = crate::CompilerConfiguration::new(OutputFormat::Interpreter);
                let overrides = super::Overrides {
                    project: super::ProjectFileData {
                        include_paths: Some(vec![PathBuf::from("/api"), resolve("shared")]),
                        library_paths: Some(HashMap::from([("widgets".into(), "/api-lib".into())])),
                        ..Default::default()
                    },
                    ..Default::default()
                };
                overrides.apply(Some(&project), &mut config);
                assert_eq!(
                    config.include_paths,
                    vec![PathBuf::from("/api"), resolve("shared"), resolve("include")]
                );
                assert_eq!(
                    config.library_paths,
                    HashMap::from([
                        ("widgets".into(), PathBuf::from("/api-lib")),
                        ("icons".into(), resolve("icons")),
                    ])
                );
            },
        );
    }

    #[test]
    fn option_merge_replaces_supplied_collections_and_preserves_omitted_settings() {
        let mut overrides = super::Overrides {
            project: super::ProjectFileData {
                include_paths: Some(vec![PathBuf::from("startup")]),
                library_paths: Some(HashMap::from([("startup".into(), PathBuf::from("lib"))])),
                fonts: Some(vec![PathBuf::from("startup.ttf")]),
                experimental_features: Some(ExperimentalFeatures::all()),
                ..Default::default()
            },
            debug_info: Some(true),
            style: Some("fluent".into()),
            ..Default::default()
        };
        overrides.merge(super::Overrides {
            project: super::ProjectFileData {
                include_paths: Some(vec![]),
                library_paths: Some(HashMap::new()),
                fonts: Some(vec![]),
                experimental_features: Some(ExperimentalFeatures::default()),
                ..Default::default()
            },
            debug_info: Some(false),
            ..Default::default()
        });
        assert_eq!(overrides.project.include_paths, Some(vec![]));
        assert_eq!(overrides.project.library_paths, Some(HashMap::new()));
        assert_eq!(overrides.project.fonts, Some(vec![]));
        assert_eq!(overrides.style.as_deref(), Some("fluent"));
        assert_eq!(overrides.project.experimental_features, Some(ExperimentalFeatures::default()));
        assert_eq!(overrides.debug_info, Some(false));
    }

    #[test]
    fn metadata_is_ignored() {
        let baseline: super::ProjectFileData =
            serde_json::from_str(r#"{"main":"main.slint"}"#).unwrap();
        for metadata in ["null", "true", "42", r#"{"visual-editor":{"canvas-presets":[]}}"#] {
            let source = format!(r#"{{"main":"main.slint","metadata":{metadata}}}"#);
            let parsed: super::ProjectFileData = serde_json::from_str(&source).unwrap();
            assert_eq!(parsed, baseline);
            assert_eq!(
                serde_json::to_value(parsed).unwrap(),
                serde_json::to_value(&baseline).unwrap()
            );
        }
    }

    #[test]
    fn partially_specified_project_file_is_valid() {
        let parsed = load_project_file(
            r#"{
                "edition": "1.20",
                "experimental-features": ["match", "closures"]
            }"#,
        )
        .unwrap();

        assert_eq!(
            parsed.experimental_features(),
            Some([ExperimentalFeature::Match, ExperimentalFeature::Closures].into_iter().collect())
        );
        assert_eq!(parsed.library_paths(), None);
        assert_eq!(parsed.include_paths(), None);
    }

    #[test]
    fn project_features_add_to_environment_features() {
        let mut config = crate::CompilerConfiguration::new(OutputFormat::Interpreter);
        config.experimental_features = ExperimentalFeature::Closures.into();
        config.unknown_experimental_features = vec!["1".into()];
        ProjectFileData {
            experimental_features: Some(ExperimentalFeature::Match.into()),
            ..Default::default()
        }
        .apply_to(&mut config);
        assert_eq!(
            config.experimental_features,
            [ExperimentalFeature::Closures, ExperimentalFeature::Match].into_iter().collect()
        );
        assert_eq!(config.unknown_experimental_features, ["1"]);
    }

    #[test]
    fn kebab_case_project_file_keys_are_valid() {
        let parsed = load_project_file(
            r#"{
                "edition": "1.20",
                "library-paths": {"widgets": "libs"},
                "include-paths": ["include"],
                "experimental-features": ["match", "closures"]
            }"#,
        )
        .unwrap();

        assert_eq!(
            parsed.library_paths(),
            Some(&HashMap::from([("widgets".into(), PathBuf::from("libs"))]))
        );
        assert_eq!(parsed.include_paths(), Some(&vec![PathBuf::from("include")]));
        assert_eq!(
            parsed.experimental_features(),
            Some([ExperimentalFeature::Match, ExperimentalFeature::Closures].into_iter().collect())
        );
    }

    #[test]
    fn a_schema_reference_is_accepted() {
        let parsed = load_project_file(
            r#"{
                "edition": "1.20",
                "$schema": "https://slint.dev/slint-project.schema.json",
                "include-paths": ["include"]
            }"#,
        )
        .unwrap();

        assert_eq!(parsed.include_paths(), Some(&vec![PathBuf::from("include")]));
    }

    #[test]
    fn a_schema_reference_alone_is_accepted() {
        let parsed = load_project_file(
            r#"{"edition":"1.20","$schema": "https://slint.dev/slint-project.schema.json"}"#,
        )
        .unwrap();

        assert_eq!(parsed.include_paths(), None);
    }

    #[test]
    fn line_comments_are_accepted() {
        let parsed = load_project_file(
            r#"{
                "edition": "1.20",
                "include-paths": ["include"] // trailing comment
            }"#,
        )
        .unwrap();

        assert_eq!(parsed.include_paths(), Some(&vec![PathBuf::from("include")]));
    }

    #[test]
    fn block_comments_are_accepted() {
        let parsed = load_project_file(
            r#"{
                "edition": "1.20",
                /* Disabled until the upgrade:
                   "include-paths": ["disabled"],
                */
                "include-paths": ["include"] /* here too */
            }"#,
        )
        .unwrap();

        assert_eq!(parsed.include_paths(), Some(&vec![PathBuf::from("include")]));
    }

    #[test]
    fn comment_markers_inside_strings_are_kept() {
        let parsed = load_project_file(
            r#"{
                "edition": "1.20",
                "include-paths": ["not//a/comment", "not/*a*/comment", "with \" quote // and slashes"]
            }"#,
        )
        .unwrap();

        assert_eq!(
            parsed.include_paths(),
            Some(&vec![
                PathBuf::from("not//a/comment"),
                PathBuf::from("not/*a*/comment"),
                PathBuf::from("with \" quote // and slashes")
            ])
        );
    }

    #[test]
    fn the_edition_is_required() {
        let cases = ["", "  \t \n"];

        for case in cases {
            let error = load_project_file(case).unwrap_err().to_string();
            let current = SlintEdition::current();
            assert!(error.contains(&format!(r#"add "edition": "{current}""#)), "{case:?}: {error}");
        }
    }

    #[test]
    fn a_minimal_project_file_is_valid() {
        let parsed = load_project_file(r#"{ "edition": "1.20" }"#).unwrap();
        assert_eq!(parsed.edition(), SlintEdition::current());
        assert_eq!(parsed.library_paths(), None);
        assert_eq!(parsed.include_paths(), None);
        assert_eq!(parsed.experimental_features(), None);
    }

    #[test]
    fn editions_start_at_the_first() {
        let parsed = load_project_file(r#"{ "edition": "1.18" }"#).unwrap();
        assert_eq!(parsed.edition(), SlintEdition::FIRST);
        assert_eq!(
            SlintEdition::parse_supported("1.17"),
            Err("The edition is 1.17, older than 1.18, the first edition".into())
        );
        let error = SlintEdition::parse_rust_macro_attribute("\"1.5\"").unwrap_err();
        assert_eq!(error, "'edition' is 1.5, older than 1.18, the first edition");
    }

    #[test]
    fn a_newer_edition_is_rejected() {
        let current = SlintEdition::current();
        let newer = SlintEdition { minor: current.minor + 1, ..current };
        let error = load_project_file(&format!(r#"{{ "edition": "{newer}" }}"#)).unwrap_err();
        let expected = format!(
            r#"'edition' is {newer}, newer than Slint {current}: upgrade Slint, or set "edition": "{current}""#
        );
        assert!(error.to_string().contains(&expected), "{error}");
    }

    #[test]
    fn a_newer_edition_is_reported_before_an_unknown_setting() {
        let current = SlintEdition::current();
        let newer = SlintEdition { minor: current.minor + 1, ..current };
        let error = load_project_file(&format!(r#"{{ "edition": "{newer}", "new-setting": 1 }}"#))
            .unwrap_err();
        assert!(error.to_string().contains("upgrade Slint"), "{error}");
    }

    #[test]
    fn the_project_file_edition_wins_over_the_configuration() {
        with_project_file_contents(r#"{ "edition": "1.20" }"#, |path| {
            let mut config = crate::CompilerConfiguration::new(OutputFormat::Llr);
            config.edition = Some(SlintEdition::FIRST);
            ProjectFile::load(path).unwrap().apply_to(&mut config);
            assert_eq!(config.edition, Some(SlintEdition::current()));
        });
    }

    #[test]
    fn editions_compare_by_number() {
        let parse = |s: &str| s.parse::<SlintEdition>().unwrap();
        assert!(parse("1.9") < parse("1.10"));
        assert!(parse("1.19") < parse("2.0"));
        assert_eq!(parse("1.0").to_string(), "1.0");
    }

    #[test]
    fn an_edition_before_the_latest_behavior_change_gets_a_warning() {
        let parse = |s: &str| s.parse::<SlintEdition>().unwrap();
        let warning = parse("1.18").behavior_change_warning("edition").unwrap();
        assert!(warning.contains(
            "'edition' is 1.18, so the language behavior changes up to 1.19 don't apply"
        ));
        assert_eq!(SlintEdition::current().behavior_change_warning("edition"), None);
    }

    #[test]
    fn an_edition_override_has_no_warning_location() {
        with_project_file_contents(r#"{ "edition": "1.18" }"#, |path| {
            let project = ProjectFile::load(path).unwrap();
            let mut config = crate::CompilerConfiguration::new(OutputFormat::Llr);
            Overrides::default().apply(Some(&project), &mut config);
            assert!(config.edition_location.is_some());

            let overrides = Overrides {
                project: ProjectFileData {
                    edition: Some(SlintEdition::V1_19),
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut config = crate::CompilerConfiguration::new(OutputFormat::Llr);
            overrides.apply(Some(&project), &mut config);
            assert_eq!(config.edition, Some(SlintEdition::V1_19));
            assert!(config.edition_location.is_none());
        });
    }

    #[test]
    fn stores_loaded_project_file_path() {
        with_project_file_contents(r#"{ "edition": "1.20" }"#, |path| {
            let project = ProjectFile::load(path).unwrap();
            assert_eq!(project.source_path(), &crate::source_path::SourcePath::new(path));
        });
    }

    #[cfg(unix)]
    #[test]
    fn native_loading_preserves_colons_in_relative_directory_names() {
        let unique_path = unique_temp_file_path();
        let directory = PathBuf::from(format!(
            "data:{}",
            unique_path.parent().unwrap().file_name().unwrap().to_string_lossy(),
        ));
        let path = directory.join(FILE_NAME);
        fs::create_dir(&directory).unwrap();
        fs::write(&path, r#"{"edition":"1.20","main":"native"}"#).unwrap();
        let loaded = ProjectFile::load(&path);
        fs::remove_file(&path).unwrap();
        fs::remove_dir(&directory).unwrap();
        let project = loaded.unwrap();
        assert_eq!(project.main(), Some(SourcePath::File(directory.join("native"))));
        assert_eq!(project.source_path(), &SourcePath::File(path));
    }

    #[test]
    fn project_file_converts_to_compiler_configuration() {
        with_project_file_contents(
            r#"{
                "edition": "1.20",
                "library-paths": {"widgets": "libraries/widgets.slint"},
                "include-paths": ["include", "../shared"],
                "experimental-features": ["match", "closures"]
            }"#,
            |path| {
                let project = ProjectFile::load(path).unwrap();
                let compiler_config =
                    project.into_compiler_configuration(OutputFormat::Interpreter);
                let project_directory = path.parent().unwrap();

                assert_eq!(
                    compiler_config.include_paths,
                    vec![
                        project_directory.join("include"),
                        project_directory.parent().unwrap().join("shared"),
                    ]
                );
                assert_eq!(
                    compiler_config.library_paths,
                    HashMap::from([(
                        "widgets".into(),
                        project_directory.join("libraries/widgets.slint"),
                    )])
                );
                assert!(
                    compiler_config.experimental_features.contains(ExperimentalFeature::Closures)
                );
            },
        );
    }

    #[test]
    fn font_locations_point_at_the_entries() {
        let source = r#"{
            // "fonts": ["commented.ttf"],
            "library-paths": { "fonts": "nested" },
            "edition": "1.20",
            "fonts": ["a.ttf", "with \"quote\".ttf"]
        }"#;
        let project = load_project_file(source).unwrap();
        let entries: Vec<_> = project
            .fonts()
            .iter()
            .map(|(_, location)| &source[location.span.offset..][..location.span.length])
            .collect();
        assert_eq!(entries, [r#""a.ttf""#, r#""with \"quote\".ttf""#]);
    }

    #[test]
    fn a_font_with_other_escapes_falls_back_to_the_file() {
        let source = r#"{ "edition": "1.20", "fonts": ["a\/b.ttf", "c.ttf"] }"#;
        let project = load_project_file(source).unwrap();
        let entries: Vec<_> = project
            .fonts()
            .iter()
            .map(|(_, location)| &source[location.span.offset..][..location.span.length])
            .collect();
        assert_eq!(entries, ["", r#""c.ttf""#]);
    }

    #[test]
    fn unset_fonts_are_not_serialized() {
        let json = serde_json::to_string(&super::ProjectFileData::default()).unwrap();
        assert!(!json.contains("fonts"), "{json}");
    }

    #[test]
    fn the_fonts_of_a_project_file_at_a_url_are_urls() {
        let project = ProjectFile::parse(
            SourcePath::new("https://example.com/app/slint-project.json"),
            br#"{ "edition": "1.20", "fonts": ["fonts/Font.ttf"] }"#.to_vec(),
        )
        .unwrap();
        let fonts: Vec<_> = project.fonts().into_iter().map(|(font, _)| font).collect();
        assert_eq!(
            fonts,
            [FontEntry::File(SourcePath::new("https://example.com/app/fonts/Font.ttf"))]
        );
        assert!(matches!(&fonts[0], FontEntry::File(SourcePath::Url(_))));
    }

    #[test]
    fn fonts_are_relative_to_the_project_file_except_in_a_library() {
        with_project_file_contents(
            r#"{
                "edition": "1.20",
                "fonts": ["fonts/Inter.ttf", "../shared/Noto.otf", "@material/Roboto.ttf"]
            }"#,
            |path| {
                let project = ProjectFile::load(path).unwrap();
                let project_directory = path.parent().unwrap();

                assert_eq!(
                    project.fonts().into_iter().map(|(font, _)| font).collect::<Vec<_>>(),
                    [
                        FontEntry::File(SourcePath::new(project_directory.join("fonts/Inter.ttf"))),
                        FontEntry::File(SourcePath::new(
                            project_directory.parent().unwrap().join("shared/Noto.otf")
                        )),
                        FontEntry::Library("material/Roboto.ttf".into()),
                    ]
                );
            },
        );
    }

    #[test]
    fn project_file_conversion_preserves_defaults_for_omitted_settings() {
        with_project_file_contents(r#"{ "edition": "1.20" }"#, |path| {
            let project = ProjectFile::load(path).unwrap();
            let compiler_config = project.into_compiler_configuration(OutputFormat::Interpreter);
            let default_config = crate::CompilerConfiguration::new(OutputFormat::Interpreter);

            assert_eq!(compiler_config.include_paths, default_config.include_paths);
            assert_eq!(compiler_config.library_paths, default_config.library_paths);
            assert_eq!(compiler_config.style, default_config.style);
            assert_eq!(compiler_config.experimental_features, default_config.experimental_features);
        });
    }

    #[test]
    fn the_main_file_is_relative_to_the_project_file() {
        with_project_file_contents(r#"{ "edition": "1.20", "main": "ui/main.slint" }"#, |path| {
            let project = ProjectFile::load(path).unwrap();
            assert_eq!(
                project.main(),
                Some(crate::source_path::SourcePath::new(
                    path.parent().unwrap().join("ui/main.slint")
                ))
            );
        });
    }

    #[test]
    fn a_project_directory_resolves_to_its_main_file() {
        with_project_file_contents(
            r#"{ "edition": "1.20", "main": "main.slint", "include-paths": ["include"] }"#,
            |path| {
                let (slint_file, project) = resolve_input(path.parent().unwrap()).unwrap();
                assert_eq!(slint_file, path.parent().unwrap().join("main.slint"));
                assert_eq!(project.unwrap().include_paths(), Some(&vec![PathBuf::from("include")]));
            },
        );
    }

    #[test]
    fn a_project_directory_without_a_main_file_is_an_error() {
        with_project_file_contents(r#"{"edition":"1.20"}"#, |path| {
            let error = resolve_input(path.parent().unwrap()).unwrap_err();
            assert!(error.message().contains("'main'"), "{error}");
            assert_eq!(error.source_file(), Some(path));
        });
    }

    #[test]
    fn a_project_directory_reports_a_parse_error_in_the_project_file() {
        for (source, expected) in [
            ("{\n  \"$schema\": 42,\n  \"edition\": \"1.20\"\n}\n", (2, 15)),
            ("{\n  \"edition\": \"1.20\",\n", (3, 1)),
        ] {
            with_project_file_contents(source, |path| {
                let input = SourcePath::new(path.parent().unwrap());
                let mut diagnostics = crate::diagnostics::BuildDiagnostics::default();
                let (loaded, _) = crate::poll_ready(super::load_input(
                    &input,
                    None,
                    None,
                    None,
                    &mut diagnostics,
                ));
                assert!(loaded.is_none());
                let diagnostic = diagnostics.iter().next().unwrap();
                assert_eq!(diagnostic.source_file().unwrap(), path);
                assert_eq!(diagnostic.line_column(), expected);
            });
        }
    }

    #[test]
    fn a_project_directory_does_not_search_its_parent() {
        with_project_file_contents(r#"{"edition": "1.20", "main":"main.slint"}"#, |path| {
            let nested_directory = path.parent().unwrap().join("nested");
            fs::create_dir_all(&nested_directory).unwrap();
            let error = resolve_input(&nested_directory).unwrap_err();
            assert_eq!(error.source_file(), Some(nested_directory.join(FILE_NAME).as_path()));
            fs::remove_dir_all(&nested_directory).unwrap();
        });
    }

    #[test]
    fn a_project_directory_with_a_non_local_main_file_is_an_error() {
        with_project_file_contents(
            r#"{ "edition": "1.20", "main": "https://example.com/main.slint" }"#,
            |path| {
                let error = resolve_input(path.parent().unwrap()).unwrap_err();
                assert_eq!(error.message(), "Project file must specify a local file for 'main'");
                assert_eq!(error.source_file(), Some(path));
            },
        );
    }

    #[test]
    fn a_project_directory_ignores_a_nearer_project_file() {
        with_project_file_contents(
            r#"{ "edition": "1.20", "main": "ui/main.slint", "include-paths": ["outer"] }"#,
            |path| {
                let ui_directory = path.parent().unwrap().join("ui");
                fs::create_dir_all(&ui_directory).unwrap();
                fs::write(
                    ui_directory.join(FILE_NAME),
                    r#"{ "edition": "1.20", "include-paths": ["inner"] }"#,
                )
                .unwrap();

                let (_, project) = resolve_input(path.parent().unwrap()).unwrap();

                fs::remove_dir_all(&ui_directory).unwrap();
                assert_eq!(project.unwrap().include_paths(), Some(&vec![PathBuf::from("outer")]));
            },
        );
    }

    #[test]
    fn a_slint_file_input_ignores_project_files() {
        with_project_file_contents("{", |path| {
            let main = path.parent().unwrap().join("main.slint");
            let (slint_file, project) = resolve_input(&main).unwrap();
            assert_eq!(slint_file, main);
            assert!(project.is_none());
        });
    }

    #[test]
    fn a_project_file_input_resolves_its_main_file() {
        with_project_file_contents(r#"{ "edition": "1.20", "main": "main.slint" }"#, |path| {
            let (source, project) = resolve_input(path).unwrap();
            assert_eq!(source, path.parent().unwrap().join("main.slint"));
            assert!(project.is_some());
        });
    }

    #[test]
    fn other_json_is_not_a_project_input() {
        with_project_file_contents(r#"{ "edition": "1.20", "main": "main.slint" }"#, |path| {
            let other = path.parent().unwrap().join("other.json");
            fs::copy(path, &other).unwrap();
            let (source, project) = resolve_input(&other).unwrap();
            assert_eq!(source, other);
            assert!(project.is_none());
            fs::remove_file(other).unwrap();
        });
    }

    #[test]
    fn a_relative_project_file_input_resolves_its_main_file() {
        const CHILD: &str = "SLINT_TEST_RELATIVE_PROJECT_INPUT";
        if std::env::var_os(CHILD).is_some() {
            let (source, project) = resolve_input(Path::new(FILE_NAME)).unwrap();
            assert_eq!(source, std::env::current_dir().unwrap().join("main.slint"));
            assert!(project.is_some());
            return;
        }
        with_project_file_contents(r#"{ "edition": "1.20", "main": "main.slint" }"#, |path| {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .current_dir(path.parent().unwrap())
                .env(CHILD, "1")
                .args([
                    "--exact",
                    "project_file::tests::a_relative_project_file_input_resolves_its_main_file",
                    "--nocapture",
                ])
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
        });
    }

    #[test]
    fn only_the_exact_file_name_is_a_project_file() {
        assert!(is_project_file(Path::new("ui/slint-project.json")));
        assert!(!is_project_file(Path::new("ui/other.json")));
        assert!(!is_project_file(Path::new("ui/main.slint")));
    }

    #[test]
    fn project_root_accepts_only_the_exact_manifest_name() {
        for (input, expected) in [
            ("slint-project.json", "."),
            ("ui/slint-project.json", "ui"),
            ("ui/other.json", "ui/other.json"),
            ("ui", "ui"),
        ] {
            assert_eq!(project_root(Path::new(input)), Path::new(expected));
            assert_eq!(normalize_project_root(SourcePath::new(input)), SourcePath::new(expected));
        }
    }

    fn callback_loader(
        files: HashMap<SourcePath, String>,
        requested: std::rc::Rc<std::cell::RefCell<Vec<SourcePath>>>,
    ) -> crate::OpenImportCallback {
        std::rc::Rc::new(move |path| {
            requested.borrow_mut().push(path.clone());
            let contents = files.get(&path).cloned();
            Box::pin(
                async move { Some(contents.ok_or_else(|| std::io::ErrorKind::NotFound.into())) },
            )
        })
    }

    #[test]
    fn callback_loading_shares_parsing_and_relative_paths() {
        for source in [
            "",
            "  \t \r\n",
            "{}",
            "// empty\n/* manifest */",
            r#"{ "metadata": { this is not json! } }"#,
            r#"{"edition":"1.20","main":"ui/main.slint","include-paths":["include","../shared"],"library-paths":{"widgets":"lib/main.slint"}}"#,
            r#"{"unknown":true}"#,
            "{\n// preserved line\n\"main\": invalid}",
        ] {
            with_project_file_contents(source, |path| {
                let source_path = SourcePath::new(path);
                let loader = callback_loader(
                    HashMap::from([(source_path.clone(), source.into())]),
                    Default::default(),
                );
                let disk = ProjectFile::load(path);
                let callback = crate::poll_ready(ProjectFile::load_with_file_loader(
                    source_path,
                    Some(&loader),
                ));
                match (disk, callback) {
                    (Ok(disk), Ok(callback)) => {
                        assert_eq!(disk, callback);
                        assert_eq!(disk.resolved_data(), callback.resolved_data());
                    }
                    (Err(disk), Err(callback)) => {
                        assert_eq!(disk.to_string(), callback.to_string())
                    }
                    results => panic!("Different load results: {results:?}"),
                }
            });
        }
    }

    #[test]
    #[expect(deprecated)]
    fn callback_paths_resolve_against_the_manifest_url() {
        let manifest = SourcePath::new("https://example.com/project/slint-project.json");
        let loader = callback_loader(
            HashMap::from([(manifest.clone(), r#"{"edition":"1.20","main":"ui/main.slint","include-paths":["include","../shared"],"library-paths":{"widgets":"lib/main.slint"}}"#.into())]),
            Default::default(),
        );
        let project =
            crate::poll_ready(ProjectFile::load_with_file_loader(manifest.clone(), Some(&loader)))
                .unwrap();
        assert_eq!(project.source_path(), &manifest);
        assert_eq!(
            project.main(),
            Some(SourcePath::new("https://example.com/project/ui/main.slint"))
        );
        let resolved = project.resolved_data();
        assert_eq!(
            resolved.include_paths,
            Some(vec![
                PathBuf::from("https://example.com/project/include"),
                PathBuf::from("https://example.com/shared")
            ])
        );
        assert_eq!(
            resolved.library_paths,
            Some(HashMap::from([(
                "widgets".into(),
                PathBuf::from("https://example.com/project/lib/main.slint")
            )]))
        );
        assert_eq!(resolved.main, project.main().map(|entry| entry.to_legacy_path()));
    }

    #[test]
    fn callback_result_is_authoritative_and_none_falls_back_to_disk() {
        with_project_file_contents(r#"{"edition":"1.20","main":"disk"}"#, |path| {
            let path = SourcePath::new(path);
            for (response, expected) in [
                (Some(Ok(r#"{"edition":"1.20","main":"callback"}"#)), Some("callback")),
                (None, Some("disk")),
                (Some(Err(std::io::ErrorKind::NotFound)), None),
                (Some(Err(std::io::ErrorKind::PermissionDenied)), None),
            ] {
                let loader: crate::OpenImportCallback = std::rc::Rc::new(move |_| {
                    Box::pin(async move {
                        response.map(|result| result.map(str::to_owned).map_err(Into::into))
                    })
                });
                let result = crate::poll_ready(ProjectFile::load_with_file_loader(
                    path.clone(),
                    Some(&loader),
                ));
                if let Some(expected) = expected {
                    assert_eq!(result.unwrap().main(), path.parent().join(expected));
                } else {
                    assert_eq!(
                        result.unwrap_err().downcast_ref::<std::io::Error>().unwrap().kind(),
                        response.unwrap().unwrap_err()
                    );
                }
            }
        });
    }

    #[test]
    fn callback_root_loads_only_its_direct_project_file() {
        for base in [
            "/virtual/project/",
            "https://example.com/project/",
            "vscode-remote://host/project/",
            "file:///C:/project/",
        ] {
            let root = SourcePath::new(base);
            let manifest = root.join(FILE_NAME).unwrap();
            let requested = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
            let loader = callback_loader(
                HashMap::from([
                    (manifest.clone(), r#"{"edition":"1.20"}"#.into()),
                    (root.join("ui/slint-project.json").unwrap(), "broken".into()),
                    (root.join("../slint-project.json").unwrap(), "broken".into()),
                ]),
                requested.clone(),
            );
            let project = crate::poll_ready(super::load_from_root_with_file_loader(
                root.clone(),
                Some(&loader),
            ))
            .unwrap()
            .unwrap();
            assert_eq!(project.source_path(), &manifest);
            assert_eq!(*requested.borrow(), vec![manifest.clone()]);

            requested.borrow_mut().clear();
            let loader = callback_loader(HashMap::new(), requested.clone());
            assert!(
                crate::poll_ready(super::load_from_root_with_file_loader(root, Some(&loader)))
                    .unwrap()
                    .is_none()
            );
            assert_eq!(*requested.borrow(), vec![manifest]);
        }
    }

    #[cfg(target_arch = "wasm32")]
    #[test]
    fn wasm_root_without_a_filesystem_loader_finds_no_project() {
        let declined_loader: crate::OpenImportCallback =
            std::rc::Rc::new(|_| Box::pin(async { None }));
        for loader in [None, Some(&declined_loader)] {
            let root = SourcePath::new("/project/ui");
            assert!(
                crate::poll_ready(super::load_from_root_with_file_loader(root, loader))
                    .unwrap()
                    .is_none()
            );
        }
    }

    #[test]
    fn callback_root_reports_errors_other_than_not_found() {
        for root in ["https://example.com/a/b/", "/virtual/project/ui"] {
            for contents in [
                Ok("not json"),
                Err(std::io::ErrorKind::PermissionDenied),
                Err(std::io::ErrorKind::Unsupported),
                Err(std::io::ErrorKind::Other),
            ] {
                let requested = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
                let seen = requested.clone();
                let loader: crate::OpenImportCallback = std::rc::Rc::new(move |path| {
                    seen.borrow_mut().push(path);
                    Box::pin(async move { Some(contents.map(str::to_owned).map_err(Into::into)) })
                });
                assert!(
                    crate::poll_ready(super::load_from_root_with_file_loader(
                        SourcePath::new(root),
                        Some(&loader)
                    ))
                    .is_err()
                );
                assert_eq!(requested.borrow().len(), 1);
            }
        }
    }

    #[test]
    fn callback_root_does_not_require_main() {
        let root = SourcePath::new("https://example.com/project/");
        let manifest = root.join(FILE_NAME).unwrap();
        for entry in [None, Some("ui/main.slint")] {
            let contents = entry.map_or_else(
                || r#"{"edition":"1.20"}"#.to_string(),
                |entry| format!(r#"{{"edition":"1.20","main":"{entry}"}}"#),
            );
            let requested = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
            let loader = callback_loader(
                HashMap::from([
                    (manifest.clone(), contents),
                    (root.join("ui/slint-project.json").unwrap(), "broken".into()),
                ]),
                requested.clone(),
            );
            let project = crate::poll_ready(super::load_from_root_with_file_loader(
                root.clone(),
                Some(&loader),
            ))
            .unwrap()
            .unwrap();
            assert_eq!(project.main(), entry.and_then(|entry| root.join(entry)));
            assert_eq!(*requested.borrow(), vec![manifest.clone()]);
        }
    }

    fn load_project_file(source: &str) -> Result<ProjectFile, Box<dyn std::error::Error>> {
        with_project_file_contents(source, |path| ProjectFile::load(path))
    }

    fn with_project_file_contents<R>(source: &str, f: impl FnOnce(&Path) -> R) -> R {
        let path = unique_temp_file_path();
        let directory = path.parent().unwrap();
        fs::create_dir_all(directory).unwrap();
        fs::write(&path, source).unwrap();

        let result = f(&path);

        fs::remove_file(&path).unwrap();
        fs::remove_dir(directory).unwrap();
        result
    }

    fn unique_temp_file_path() -> PathBuf {
        // The clock is too coarse to separate tests running in parallel on its own.
        static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let stamp = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let count = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        std::env::temp_dir()
            .join(format!("slint-project-file-test-{stamp}-{count}"))
            .join(FILE_NAME)
    }
}
