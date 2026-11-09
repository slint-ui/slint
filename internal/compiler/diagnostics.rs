// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

use crate::source_path::SourcePath;
use std::io::Read;
use std::path::Path;
use std::sync::Arc;

use crate::parser::TextSize;
use std::collections::BTreeSet;

/// Span represent an error location within a file.
///
/// Currently, it is just an offset in byte within the file + the corresponding length.
#[derive(Debug, Clone, PartialEq)]
pub struct Span {
    pub offset: usize,
    pub length: usize,
}

impl Span {
    pub fn is_valid(&self) -> bool {
        self.offset != usize::MAX
    }

    pub fn new(offset: usize, length: usize) -> Self {
        Self { offset, length }
    }
}

impl Default for Span {
    fn default() -> Self {
        Span { offset: usize::MAX, length: 0 }
    }
}

/// Returns a span.  This is implemented for tokens and nodes
pub trait Spanned {
    fn span(&self) -> Span;
    fn source_file(&self) -> Option<&SourceFile>;
    fn to_source_location(&self) -> SourceLocation {
        SourceLocation { source_file: self.source_file().cloned(), span: self.span() }
    }
    /// Returns whether this item is compiled with `edition` or a newer one.
    fn edition_from(&self, edition: crate::project_file::SlintEdition) -> bool {
        self.source_file().is_some_and(|file| file.edition_from(edition))
    }
}

#[derive(Default)]
pub struct SourceFileInner {
    path: SourcePath,

    /// Complete source code of the path, used to map from offset to line number
    source: Option<String>,

    /// The offset of each linebreak
    line_offsets: std::sync::OnceLock<Vec<usize>>,

    edition: std::sync::OnceLock<crate::project_file::SlintEdition>,
}

impl std::fmt::Debug for SourceFileInner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?}", self.path)
    }
}

impl SourceFileInner {
    pub fn new(path: SourcePath, source: String) -> Self {
        Self { path, source: Some(source), ..Default::default() }
    }

    pub fn path(&self) -> &SourcePath {
        &self.path
    }

    /// The edition that the file is compiled with.
    pub fn edition(&self) -> Option<crate::project_file::SlintEdition> {
        self.edition.get().copied()
    }

    /// Returns whether the file is compiled with `edition` or a newer one.
    /// A file without an edition counts as older than every edition.
    pub fn edition_from(&self, edition: crate::project_file::SlintEdition) -> bool {
        self.edition() >= Some(edition)
    }

    /// Sets the edition of the file, unless it's already set.
    pub(crate) fn set_edition(&self, edition: crate::project_file::SlintEdition) {
        let _ = self.edition.set(edition);
    }

    /// Create a SourceFile that has just a path, but no contents
    pub fn from_path_only(path: SourcePath) -> Arc<Self> {
        Arc::new(Self { path, ..Default::default() })
    }

    /// Returns a tuple with the line (starting at 1) and column number (starting at 1),
    /// or (0, 0) for the offset of an invalid `Span`.
    pub fn line_column(&self, offset: usize, format: ByteFormat) -> (usize, usize) {
        if !Span::new(offset, 0).is_valid() {
            return (0, 0);
        }
        let adjust_utf16 = |line_begin, col| {
            if format == ByteFormat::Utf16
                && let Some(source) = &self.source
            {
                return i_slint_common::unicode_utils::byte_offset_to_utf16_offset(
                    &source[line_begin..],
                    col,
                );
            }
            col
        };

        let line_offsets = self.line_offsets();
        line_offsets.binary_search(&offset).map_or_else(
            |line| {
                if line == 0 {
                    (1, adjust_utf16(0, offset) + 1)
                } else {
                    let line_begin = *line_offsets.get(line - 1).unwrap_or(&0);
                    (line + 1, adjust_utf16(line_begin, offset - line_begin) + 1)
                }
            },
            |line| (line + 2, 1),
        )
    }

    pub fn text_size_to_file_line_column(
        &self,
        size: TextSize,
        format: ByteFormat,
    ) -> (SourcePath, usize, usize, usize, usize) {
        let (start_line, start_column) = self.line_column(size.into(), format);
        (self.path().clone(), start_line, start_column, start_line, start_column)
    }

    /// Returns the offset that corresponds to the line/column
    pub fn offset(&self, line: usize, column: usize, format: ByteFormat) -> usize {
        let adjust_utf16 = |line_begin, col| {
            if format == ByteFormat::Utf16
                && let Some(source) = &self.source
            {
                return i_slint_common::unicode_utils::utf16_offset_to_byte_offset_clamped(
                    &source[line_begin..],
                    col,
                );
            }
            col
        };

        let col_offset = column.saturating_sub(1);
        if line <= 1 {
            // line == 0 is actually invalid!
            return adjust_utf16(0, col_offset);
        }
        let offsets = self.line_offsets();
        let index = std::cmp::min(line.saturating_sub(1), offsets.len());
        let line_offset = *offsets.get(index.saturating_sub(1)).unwrap_or(&0);
        line_offset.saturating_add(adjust_utf16(line_offset, col_offset))
    }

    fn line_offsets(&self) -> &[usize] {
        self.line_offsets.get_or_init(|| {
            self.source
                .as_ref()
                .map(|s| {
                    s.bytes()
                        .enumerate()
                        // Add the offset one past the '\n' into the index: That's the first char
                        // of the new line!
                        .filter_map(|(i, c)| if c == b'\n' { Some(i + 1) } else { None })
                        .collect()
                })
                .unwrap_or_default()
        })
    }

    pub fn source(&self) -> Option<&str> {
        self.source.as_deref()
    }
}

#[derive(Copy, Clone, Eq, PartialEq, Debug)]
/// When converting between line/columns to offset, specify if the format of the column is UTF-8 or UTF-16
pub enum ByteFormat {
    Utf8,
    Utf16,
}

pub type SourceFile = Arc<SourceFileInner>;

pub fn load_from_path(path: &Path) -> Result<String, Diagnostic> {
    let string = (if path == Path::new("-") {
        let mut buffer = Vec::new();
        let r = std::io::stdin().read_to_end(&mut buffer);
        r.and_then(|_| {
            String::from_utf8(buffer)
                .map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidData, err))
        })
    } else {
        std::fs::read_to_string(path)
    })
    .map_err(|err| Diagnostic {
        message: format!("Could not load {}: {}", path.display(), err),
        span: SourceLocation {
            source_file: Some(SourceFileInner::from_path_only(SourcePath::new(path))),
            span: Default::default(),
        },
        level: DiagnosticLevel::Error,
        help: None,
    })?;

    if path.extension().is_some_and(|e| e == "rs") {
        return crate::lexer::extract_rust_macro(string).ok_or_else(|| Diagnostic {
            message: "No `slint!` macro".into(),
            span: SourceLocation {
                source_file: Some(SourceFileInner::from_path_only(SourcePath::new(path))),
                span: Default::default(),
            },
            level: DiagnosticLevel::Error,
            help: None,
        });
    }

    Ok(string)
}

#[derive(Debug, Clone, Default)]
pub struct SourceLocation {
    pub source_file: Option<SourceFile>,
    pub span: Span,
}

impl Spanned for SourceLocation {
    fn span(&self) -> Span {
        self.span.clone()
    }

    fn source_file(&self) -> Option<&SourceFile> {
        self.source_file.as_ref()
    }
}

impl Spanned for Option<SourceLocation> {
    fn span(&self) -> crate::diagnostics::Span {
        self.as_ref().map(|n| n.span()).unwrap_or_default()
    }

    fn source_file(&self) -> Option<&SourceFile> {
        self.as_ref().map(|n| n.source_file.as_ref()).unwrap_or_default()
    }
}

/// This enum describes the level or severity of a diagnostic message produced by the compiler.
#[derive(Debug, PartialEq, Copy, Clone, Default)]
#[non_exhaustive]
pub enum DiagnosticLevel {
    /// The diagnostic found is an error that prevents successful compilation.
    #[default]
    Error,
    /// The diagnostic found is a warning.
    Warning,
    /// The diagnostic is a suggestion that doesn't affect the compilation.
    Info,
    /// The diagnostic is an note to further help with the error or warning
    Note,
}

/// A fix for a diagnostic, which an editor can apply:
/// replace `span`, in the diagnostic's source file, with `replacement`.
#[derive(Debug, Clone, PartialEq)]
pub struct Suggestion {
    pub span: Span,
    pub replacement: String,
}

impl Suggestion {
    /// Replace the code of `source` with `replacement`.
    pub fn replace(source: &dyn Spanned, replacement: impl Into<String>) -> Self {
        Self { span: source.span(), replacement: replacement.into() }
    }
}

/// How to resolve a diagnostic, such as "Did you mean 'width'?",
/// with the suggestions that apply it.
#[derive(Debug, Clone, PartialEq)]
pub struct Help {
    pub message: String,
    pub suggestions: Vec<Suggestion>,
}

impl Help {
    pub fn new(
        message: impl Into<String>,
        suggestions: impl IntoIterator<Item = Suggestion>,
    ) -> Self {
        Self { message: message.into(), suggestions: suggestions.into_iter().collect() }
    }
}

/// This structure represent a diagnostic emitted while compiling .slint code.
///
/// It is basically a message, a level (warning or error), attached to a
/// position in the code
#[derive(Debug, Clone)]
pub struct Diagnostic {
    /// With a `help`, ends with [`HELP_SEPARATOR`] and the help's message.
    /// [`Self::message()`] is public API and returns `&str`, so it includes the help for the language bindings.
    /// [`diagnostic_message()`] slices the help off for the renderers that show it apart.
    message: String,
    span: SourceLocation,
    level: DiagnosticLevel,
    help: Option<Help>,
}

//NOTE! Diagnostic is re-exported in the public API of the interpreter
impl Diagnostic {
    pub(crate) fn error(message: String, span: SourceLocation) -> Self {
        Self { message, span, level: DiagnosticLevel::Error, help: None }
    }

    /// Return the level for this diagnostic
    pub fn level(&self) -> DiagnosticLevel {
        self.level
    }

    /// Return a message for this diagnostic
    pub fn message(&self) -> &str {
        &self.message
    }

    /// Returns a tuple with the line (starting at 1) and column number (starting at 1)
    ///
    /// Can also return (0, 0) if the span is invalid
    pub fn line_column(&self) -> (usize, usize) {
        if !self.span.span.is_valid() {
            return (0, 0);
        }
        let offset = self.span.span.offset;

        match &self.span.source_file {
            None => (0, 0),
            Some(sl) => sl.line_column(offset, ByteFormat::Utf8),
        }
    }

    /// Return the length of this diagnostic in UTF-8 encoded bytes.
    pub fn length(&self) -> usize {
        self.span.span.length
    }

    // NOTE: The return-type differs from the Spanned trait.
    // Because this is public API (Diagnostic is re-exported by the Interpreter), we cannot change
    // this.
    /// Returns the path of the source file where this diagnostic is attached,
    /// or `None` if the source isn't a local file, such as one loaded from a URL.
    /// [`Self::source_url()`] also names the other sources.
    pub fn source_file(&self) -> Option<&Path> {
        self.span.source_file()?.path().as_native_path()
    }

    /// Returns the URL of the source where this diagnostic is attached,
    /// such as a `file:` URL for a local file.
    pub fn source_url(&self) -> Option<String> {
        let path = self.span.source_file()?.path();
        let url = match path.as_native_path() {
            Some(native) => SourcePath::new(std::path::absolute(native).ok()?).to_url(),
            None => path.to_url(),
        }?;
        Some(url.into())
    }
}

impl Spanned for Diagnostic {
    fn span(&self) -> Span {
        self.span.span()
    }

    fn source_file(&self) -> Option<&SourceFile> {
        self.span.source_file()
    }
}

impl std::fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if let Some(sf) = self.span.source_file() {
            let (line, _) = self.line_column();
            write!(f, "{}:{}: {}", sf.path, line, self.message)
        } else {
            write!(f, "{}", self.message)
        }
    }
}

impl std::fmt::Display for SourceLocation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if let Some(sf) = &self.source_file {
            let (line, col) = sf.line_column(self.span.offset, ByteFormat::Utf8);
            write!(f, "{}:{line}:{col}", sf.path)
        } else {
            write!(f, "<unknown>")
        }
    }
}

pub fn diagnostic_line_column_with_format(
    diagnostic: &Diagnostic,
    format: ByteFormat,
) -> (usize, usize) {
    let Some(sf) = &diagnostic.span.source_file else { return (0, 0) };
    sf.line_column(diagnostic.span.span.offset, format)
}

pub fn diagnostic_help(diagnostic: &Diagnostic) -> Option<&Help> {
    diagnostic.help.as_ref()
}

const HELP_SEPARATOR: &str = ". ";

/// The message of `diagnostic` without its help, which [`Diagnostic::message()`] ends with.
pub fn diagnostic_message(diagnostic: &Diagnostic) -> &str {
    let Some(help) = &diagnostic.help else { return &diagnostic.message };
    let len = diagnostic.message.len() - help.message.len() - HELP_SEPARATOR.len();
    debug_assert_eq!(&diagnostic.message[len..], format!("{HELP_SEPARATOR}{}", help.message));
    &diagnostic.message[..len]
}

pub fn diagnostic_end_line_column_with_format(
    diagnostic: &Diagnostic,
    format: ByteFormat,
) -> (usize, usize) {
    let Some(sf) = &diagnostic.span.source_file else { return (0, 0) };
    // The end_line_column is exclusive.
    // Even if the span indicates a length of 0, the diagnostic should always
    // return an end_line_column that is at least one offset further.
    // Diagnostic::length ensures this.
    let offset = diagnostic.span.span.offset + diagnostic.length();
    sf.line_column(offset, format)
}

#[derive(Default)]
pub struct BuildDiagnostics {
    inner: Vec<Diagnostic>,

    /// When true, reject features not supported by the safety-critical subset
    #[cfg(feature = "slint-sc")]
    pub slint_sc: bool,

    /// This is the list of all loaded files (with or without diagnostic)
    /// does not include the main file.
    /// FIXME: this doesn't really belong in the diagnostics, it should be somehow returned in another way
    /// (maybe in a compilation state that include the diagnostics?)
    pub all_loaded_files: BTreeSet<SourcePath>,
}

impl IntoIterator for BuildDiagnostics {
    type Item = Diagnostic;
    type IntoIter = <Vec<Diagnostic> as IntoIterator>::IntoIter;
    fn into_iter(self) -> Self::IntoIter {
        self.inner.into_iter()
    }
}

impl BuildDiagnostics {
    /// Diagnostics for analyzing code that may already be in error, and whose
    /// messages are thrown away.
    ///
    /// Seeded with an error because the compiler asserts that an error was
    /// reported before it produces an `ElementType::Error` or an invalid
    /// expression.
    pub fn discarded() -> Self {
        let mut diag = Self::default();
        diag.push_error_with_span(
            "Dummy error because some of the code asserts there was an error".into(),
            Default::default(),
        );
        diag
    }

    pub fn push_diagnostic_with_span(
        &mut self,
        message: String,
        span: SourceLocation,
        level: DiagnosticLevel,
    ) {
        self.push_diagnostic_with_help(message, span, level, None);
    }

    fn push_diagnostic_with_help(
        &mut self,
        mut message: String,
        span: SourceLocation,
        level: DiagnosticLevel,
        help: Option<Help>,
    ) {
        debug_assert!(
            !message.as_str().ends_with('.'),
            "Error message should not end with a period: ({message:?})"
        );
        if let Some(help) = &help {
            message.push_str(HELP_SEPARATOR);
            message.push_str(&help.message);
        }
        self.inner.push(Diagnostic { message, span, level, help });
    }
    pub fn push_error_with_span(&mut self, message: String, span: SourceLocation) {
        self.push_diagnostic_with_span(message, span, DiagnosticLevel::Error)
    }
    pub fn push_error(&mut self, message: String, source: &dyn Spanned) {
        self.push_error_with_span(message, source.to_source_location());
    }
    pub fn push_warning_with_span(&mut self, message: String, span: SourceLocation) {
        self.push_diagnostic_with_span(message, span, DiagnosticLevel::Warning)
    }
    pub fn push_warning(&mut self, message: String, source: &dyn Spanned) {
        self.push_warning_with_span(message, source.to_source_location());
    }
    pub fn push_info_with_span(&mut self, message: String, span: SourceLocation) {
        self.push_diagnostic_with_span(message, span, DiagnosticLevel::Info)
    }
    pub fn push_info(&mut self, message: String, source: &dyn Spanned) {
        self.push_info_with_span(message, source.to_source_location());
    }
    pub fn push_note_with_span(&mut self, message: String, span: SourceLocation) {
        self.push_diagnostic_with_span(message, span, DiagnosticLevel::Note)
    }
    pub fn push_note(&mut self, message: String, source: &dyn Spanned) {
        self.push_note_with_span(message, source.to_source_location());
    }
    pub fn push_error_with_help(
        &mut self,
        message: String,
        source: &dyn Spanned,
        help: impl Into<Option<Help>>,
    ) {
        self.push_diagnostic_with_help(
            message,
            source.to_source_location(),
            DiagnosticLevel::Error,
            help.into(),
        );
    }
    pub fn push_compiler_error(&mut self, error: Diagnostic) {
        self.inner.push(error);
    }

    /// Whether the compilation targets the Slint SC subset. Callable without
    /// the `slint-sc` feature, unlike reading the field, so call sites need
    /// no `cfg` of their own.
    pub fn is_slint_sc(&self) -> bool {
        #[cfg(feature = "slint-sc")]
        return self.slint_sc;
        #[cfg(not(feature = "slint-sc"))]
        false
    }

    /// If in safety-critical mode, push an error saying that `feature` is not
    /// supported.
    ///
    /// Errors are suppressed for builtin files (paths starting with `builtin:`)
    /// since those are loaded automatically by the compiler and are not user code.
    #[cfg(feature = "slint-sc")]
    pub fn slint_sc_error(&mut self, feature: &str, source: &dyn Spanned) {
        if self.slint_sc && !source.source_file().is_some_and(|sf| sf.path().is_builtin()) {
            self.push_error(format!("{feature} not supported in Slint SC"), source);
        }
    }

    pub fn push_property_deprecation_warning(
        &mut self,
        old_property: &str,
        new_property: &str,
        source: &dyn Spanned,
    ) {
        self.push_member_deprecation_warning(
            "property",
            old_property,
            &format!("Please use '{new_property}' instead"),
            source,
        )
    }

    /// Same as [`Self::push_property_deprecation_warning`], but for a member of any `kind`
    /// ("property", "callback" or "function") and with a free-form message shown after
    /// "The `kind` 'xxx' has been deprecated:". An empty message leaves the colon out too.
    pub fn push_member_deprecation_warning(
        &mut self,
        kind: &str,
        name: &str,
        message: &str,
        source: &dyn Spanned,
    ) {
        let deprecated = format!("The {kind} '{name}' has been deprecated");
        let text = if message.is_empty() { deprecated } else { format!("{deprecated}: {message}") };
        self.push_diagnostic_with_span(
            text,
            source.to_source_location(),
            crate::diagnostics::DiagnosticLevel::Warning,
        )
    }

    /// Warns when `since` is newer than the edition of the file of `source`.
    /// `builtin` returns the release that added the builtin and its name,
    /// such as "The property 'stroke'".
    /// It only runs when the edition is older than this release.
    pub fn check_since(
        &mut self,
        builtin: impl FnOnce() -> Option<(crate::project_file::SlintEdition, String)>,
        source: &dyn Spanned,
    ) {
        use crate::project_file::SlintEdition;
        let Some(file) = source.source_file() else { return };
        let edition = file.edition();
        let effective = edition.unwrap_or(SlintEdition::FIRST);
        if file.path().is_builtin() || effective >= SlintEdition::current() {
            return;
        }
        let Some((since, what)) = builtin().filter(|(since, _)| effective < *since) else {
            return;
        };
        let fix = match edition {
            Some(edition) => format!("the edition is {edition}: raise it to {since}"),
            None => format!("no edition is set: set the edition to {since}"),
        };
        self.push_warning(format!("{} is new in Slint {since}, but {fix}", what), source);
    }

    /// Return true if there is at least one compilation error for this file
    pub fn has_errors(&self) -> bool {
        self.inner.iter().any(|diag| diag.level == DiagnosticLevel::Error)
    }

    /// Return true if there are no diagnostics (warnings or errors); false otherwise.
    pub fn is_empty(&self) -> bool {
        self.inner.is_empty()
    }

    /// Drop the info diagnostics, for outputs that can only show them as warnings.
    pub fn remove_infos(&mut self) {
        self.inner.retain(|d| d.level != DiagnosticLevel::Info);
    }

    #[cfg(feature = "display-diagnostics")]
    fn call_diagnostics(
        &self,
        styled: bool,
        mut handle_no_source: Option<&mut dyn FnMut(&Diagnostic)>,
    ) -> String {
        if self.inner.is_empty() {
            return Default::default();
        }

        let report: Vec<_> = self
            .inner
            .iter()
            .filter_map(|d| {
                let annotate_snippets_level = match d.level {
                    DiagnosticLevel::Error => annotate_snippets::Level::ERROR,
                    DiagnosticLevel::Warning => annotate_snippets::Level::WARNING,
                    DiagnosticLevel::Info => annotate_snippets::Level::INFO,
                    DiagnosticLevel::Note => annotate_snippets::Level::NOTE,
                };
                let message = annotate_snippets_level.primary_title(diagnostic_message(d));

                let group = if !d.span.span.is_valid() {
                    annotate_snippets::Group::with_title(message)
                } else if let Some(sf) = &d.span.source_file {
                    if let Some(source) = &sf.source {
                        let start_offset = d.span.span.offset;
                        let end_offset = d.span.span.offset + d.length();
                        message.element(
                            annotate_snippets::Snippet::source(source)
                                .path(sf.path.to_string())
                                .annotation(
                                    annotate_snippets::AnnotationKind::Primary
                                        .span(start_offset..end_offset),
                                ),
                        )
                    } else {
                        if let Some(ref mut handle_no_source) = handle_no_source {
                            drop(message);
                            handle_no_source(d);
                            return None;
                        }
                        message.element(annotate_snippets::Origin::path(sf.path.to_string()))
                    }
                } else {
                    annotate_snippets::Group::with_title(message)
                };
                Some(std::iter::once(group).chain(Self::help_group(d)))
            })
            .flatten()
            .collect();

        let renderer = if styled {
            annotate_snippets::Renderer::styled()
        } else {
            annotate_snippets::Renderer::plain()
        };
        renderer.render(&report)
    }

    #[cfg(feature = "display-diagnostics")]
    fn help_group(d: &Diagnostic) -> Option<annotate_snippets::Group<'_>> {
        let help = d.help.as_ref()?;
        let group = annotate_snippets::Group::with_title(
            annotate_snippets::Level::HELP.secondary_title(help.message.as_str()),
        );
        if let Some(sf) = &d.span.source_file
            && let Some(source) = sf.source.as_deref()
        {
            let path = sf.path.to_string();
            return Some(group.elements(help.suggestions.iter().map(|s| {
                annotate_snippets::Snippet::source(source).path(path.clone()).patch(
                    annotate_snippets::Patch::new(
                        s.span.offset..s.span.offset + s.span.length,
                        s.replacement.as_str(),
                    ),
                )
            })));
        }
        Some(group)
    }

    /// Follows https://no-color.org
    #[cfg(feature = "display-diagnostics")]
    fn no_color_requested() -> bool {
        std::env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty())
    }

    /// Follows https://bixense.com/clicolors
    #[cfg(feature = "display-diagnostics")]
    fn color_forced() -> bool {
        std::env::var_os("CLICOLOR_FORCE").is_some_and(|v| !v.is_empty() && v != "0")
    }

    #[cfg(feature = "display-diagnostics")]
    fn stderr_is_styled() -> bool {
        use std::io::IsTerminal;
        (std::io::stderr().is_terminal() || Self::color_forced()) && !Self::no_color_requested()
    }

    #[cfg(feature = "display-diagnostics")]
    fn print_to_stderr(self, styled: bool) {
        use std::io::Write;
        let to_print = self.call_diagnostics(styled, None);
        if !to_print.is_empty() {
            let _ = writeln!(std::io::stderr(), "{to_print}");
        }
    }

    #[cfg(feature = "display-diagnostics")]
    /// Print the diagnostics on stderr, with ANSI colors unless `NO_COLOR` is set
    pub fn print(self) {
        self.print_to_stderr(!Self::no_color_requested())
    }

    #[cfg(feature = "display-diagnostics")]
    /// Print the diagnostics on stderr, with ANSI colors only if stderr is a terminal
    /// or `CLICOLOR_FORCE` is set to a value other than 0, and `NO_COLOR` is unset
    pub fn print_styled_if_terminal(self) {
        self.print_to_stderr(Self::stderr_is_styled())
    }

    #[cfg(feature = "display-diagnostics")]
    /// Print into a string, without ANSI colors
    pub fn diagnostics_as_string(self) -> String {
        self.call_diagnostics(false, None)
    }

    #[cfg(all(feature = "proc_macro_span", feature = "display-diagnostics"))]
    /// Will convert the diagnostics that only have offsets to the actual proc_macro::Span
    ///
    /// `tokens` are the tokens the document was parsed from, in document order.
    pub fn report_macro_diagnostic(
        self,
        tokens: &[crate::parser::Token],
    ) -> proc_macro::TokenStream {
        let mut result = proc_macro::TokenStream::default();
        let mut needs_error = self.has_errors();
        let output = self.call_diagnostics(
            Self::stderr_is_styled(),
            Some(&mut |diag| {
                // A diagnostic only carries an offset into the document, which is the
                // concatenation of the token texts: find the token that offset lands in.
                let span = if diag.span.span.is_valid() {
                    let index = tokens
                        .binary_search_by_key(&diag.span.span.offset, |t| t.offset)
                        .unwrap_or_else(|i| i.saturating_sub(1));
                    tokens.get(index).and_then(|t| t.span)
                } else {
                    None
                };
                let message = &diag.message;

                let span: proc_macro2::Span = if let Some(span) = span {
                    span.into()
                } else {
                    proc_macro2::Span::call_site()
                };
                match diag.level {
                    DiagnosticLevel::Error => {
                        needs_error = false;
                        result.extend(proc_macro::TokenStream::from(
                            quote::quote_spanned!(span => compile_error!{ #message })
                        ));
                    }
                    DiagnosticLevel::Warning => {
                        result.extend(macro_warning(span, message));
                    },
                    DiagnosticLevel::Note => {
                        // TODO: Notes are not (yet) supported in proc-macros, we'll just print them as warnings for now.
                        // We can fix this once proc-macro diagnostics support notes
                        let message = format!("note: {message}");
                        result.extend(proc_macro::TokenStream::from(
                            quote::quote_spanned!(span => const _ : () = { #[deprecated(note = #message)] const NOTE: () = (); NOTE };)
                        ));
                    },
                    DiagnosticLevel::Info => {}
                }
            }),
        );
        if !output.is_empty() {
            eprintln!("{output}");
        }

        if needs_error {
            result.extend(proc_macro::TokenStream::from(quote::quote!(
                compile_error! { "Error occurred" }
            )))
        }
        result
    }

    pub fn to_string_vec(&self) -> Vec<String> {
        self.inner.iter().map(|d| d.to_string()).collect()
    }

    pub fn push_diagnostic(
        &mut self,
        message: String,
        source: &dyn Spanned,
        level: DiagnosticLevel,
    ) {
        self.push_diagnostic_with_span(message, source.to_source_location(), level)
    }

    pub fn push_internal_error(&mut self, err: Diagnostic) {
        self.inner.push(err)
    }

    pub fn iter(&self) -> impl Iterator<Item = &Diagnostic> {
        self.inner.iter()
    }

    #[cfg(feature = "display-diagnostics")]
    #[must_use]
    pub fn check_and_exit_on_error(self) -> Self {
        if self.has_errors() {
            self.print_styled_if_terminal();
            std::process::exit(-1);
        }
        self
    }

    #[cfg(feature = "display-diagnostics")]
    pub fn print_warnings_and_exit_on_error(self) {
        let has_error = self.has_errors();
        self.print();
        if has_error {
            std::process::exit(-1);
        }
    }
}

/// Tokens that make rustc report `message` as a warning at `span`.
#[cfg(feature = "proc_macro_span")]
pub fn macro_warning(span: proc_macro2::Span, message: &str) -> proc_macro::TokenStream {
    quote::quote_spanned!(span => const _ : () = { #[deprecated(note = #message)] const WARNING: () = (); WARNING };).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_source_file_offset_line_column_mapping() {
        let content = r#"import { LineEdit, Button, Slider, HorizontalBox, VerticalBox } from "std-widgets.slint";

component MainWindow inherits Window {
    property <duration> total-time: slider.value * 1s;

    callback tick(duration);
    VerticalBox {
        HorizontalBox {
            padding-left: 0;
            Text { text: "Elapsed Time:"; }
            Rectangle {
                Rectangle {
                    height: 100%;
                    background: lightblue;
                }
            }
        }
    }


}


    "#.to_string();
        let sf = SourceFileInner::new(SourcePath::new("foo.slint"), content.clone());

        let mut line = 1;
        let mut column = 1;
        for offset in 0..content.len() {
            let b = *content.as_bytes().get(offset).unwrap();

            assert_eq!(sf.offset(line, column, ByteFormat::Utf8), offset);
            assert_eq!(sf.line_column(offset, ByteFormat::Utf8), (line, column));

            if b == b'\n' {
                line += 1;
                column = 1;
            } else {
                column += 1;
            }
        }
    }

    #[test]
    fn a_diagnostic_without_a_position_has_no_line_or_column() {
        let mut diag = BuildDiagnostics::default();
        diag.push_error_with_span(
            "missing".into(),
            SourceLocation {
                source_file: Some(SourceFileInner::from_path_only(SourcePath::new("foo.slint"))),
                span: Span::default(),
            },
        );
        let diagnostic = diag.iter().next().unwrap();
        for format in [ByteFormat::Utf8, ByteFormat::Utf16] {
            assert_eq!(diagnostic_line_column_with_format(diagnostic, format), (0, 0));
            assert_eq!(diagnostic_end_line_column_with_format(diagnostic, format), (0, 0));
        }
        assert_eq!(diagnostic.span.to_string(), "foo.slint:0:0");
    }

    #[cfg(feature = "display-diagnostics")]
    #[test]
    fn test_diagnostics_as_string_is_plain() {
        let sf = Arc::new(SourceFileInner::new(
            SourcePath::new("foo.slint"),
            "component Foo {}\n".into(),
        ));
        let mut diag = BuildDiagnostics::default();
        diag.push_warning_with_span(
            "unused".into(),
            SourceLocation { source_file: Some(sf), span: Span::new(10, 3) },
        );
        let output = diag.diagnostics_as_string();
        assert!(output.starts_with("warning: unused"), "{output:?}");
        assert!(!output.contains('\x1b'), "{output:?}");
    }
    /// The public API, such as the interpreter, gets the help only through `message()`.
    #[test]
    fn message_ends_with_the_help() {
        let location = SourceLocation {
            source_file: Some(Arc::new(SourceFileInner::new(
                SourcePath::new("foo.slint"),
                "with: 10px;".into(),
            ))),
            span: Span::new(0, 4),
        };
        let mut diag = BuildDiagnostics::default();
        diag.push_error_with_help(
            "Unknown property with".into(),
            &location,
            Help::new("Did you mean 'width'?", [Suggestion::replace(&location, "width")]),
        );
        let diagnostic = diag.iter().next().unwrap();
        assert_eq!(diagnostic.message(), "Unknown property with. Did you mean 'width'?");
        assert_eq!(diagnostic_message(diagnostic), "Unknown property with");
        assert_eq!(
            diagnostic.to_string(),
            "foo.slint:1: Unknown property with. Did you mean 'width'?"
        );
    }

    #[test]
    fn since_without_edition() {
        // A file without an edition warns about the builtins added after Slint 1.18.
        let source = r#"
            export component Test {
                property <CapitalizationMode> mode;
                property <ScrollBehavior> behavior;
            }
        "#;
        let mut diagnostics = BuildDiagnostics::default();
        let syntax_node = crate::parser::parse(
            source.into(),
            Some(SourcePath::new("since.slint")),
            None,
            &mut diagnostics,
        );
        let compiler_config =
            crate::CompilerConfiguration::new(crate::generator::OutputFormat::Interpreter);
        let (_, diagnostics, _) = crate::poll_ready(crate::compile_syntax_node(
            syntax_node,
            diagnostics,
            compiler_config,
        ));
        let messages = diagnostics.to_string_vec();
        assert!(
            messages.iter().any(|m| m.contains(
                "The type 'ScrollBehavior' is new in Slint 1.19, but no edition is set: set the edition to 1.19"
            )),
            "{messages:?}"
        );
        assert!(!messages.iter().any(|m| m.contains("CapitalizationMode")), "{messages:?}");
    }
}
