// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

//! This test is trying to compile all the *.slint files in the sub directories and check that compilation
//! errors are properly reported.
//!
//! The .slint files can have comments like this:
//! ```ignore
//!  hi foo
//!  // > <error{expected_message}
//! ```
//!
//! Meaning that there must an error with that error message spanning the characters on the line above between the `>` and `<` characters.
//! The `>` and `<` indicators may also appear individually, if the diagnostic spans multiple lines.
//!
//! A `^` character means that the diagnostic must only span that single character.
//! A `|` character means that the diagnostic must return a length of 0 and not span any
//! characters (although most LSP clients will render it as spanning at least 1 character).
//!
//! If there are additional `^` characters: `> <^error{expected_message}`  then it means the comment refers to a diagnostic two lines above, instead of one, and so on with more carets.
//!
//! If there are additional `<` characters: `> <<error{expected_message}` then it means the range
//! should be an additional character to the left, which is useful if the diagnostic starts or ends
//! in the first or second column, where otherwise the `//` is located.
//!
//! Warnings, infos, and notes with `> <warning{expected_message}`, `info{…}`, and `note{…}` are also supported.
//!
//! The diagnostic's help is a `help{message}` line after the diagnostic's line, without markers.
//! Each of its suggestions is a `> <suggestion{replacement}` line after that.
//! Its markers span the code that the suggestion replaces, on the line where the diagnostic starts:
//! ```ignore
//!     with: 10px;
//! //  >  <error{Unknown property with}
//! //  help{Did you mean 'width'?}
//! //  >  <suggestion{width}
//! ```
//! Each of these lines counts as a line for the `^` characters of the diagnostics after it.
//!
//! The newlines are replaced by `↵` in the error message and in the replacement. Also the manifest dir (CARGO_MANIFEST_DIR) is replaced by `📂`.
//!
//! A `//edition: 1.18` line compiles the file with that edition instead of the current one.
//!
//! A `//experimental: none` line disables the experimental features, which are all enabled otherwise.
//!
//! When the env variable `SLINT_SYNTAX_TEST_UPDATE` is set to `1`, the source code will be modified to add the comments
//! The env variable `SLINT_TEST_FILTER` accepts a regexp and will filter out tests not matching that pattern

use i_slint_compiler::ComponentSelection;
use i_slint_compiler::diagnostics::{
    self, BuildDiagnostics, ByteFormat, Diagnostic, DiagnosticLevel,
};
use std::ops::Range;
use std::path::{Path, PathBuf};

#[test]
fn syntax_tests() -> std::io::Result<()> {
    use rayon::prelude::*;

    let update = std::env::args().any(|arg| arg == "--update")
        || std::env::var("SLINT_SYNTAX_TEST_UPDATE").is_ok_and(|v| v == "1");

    if let Some(specific_test) =
        std::env::args().skip(1).find(|arg| !(arg.starts_with("--") || arg == "syntax_tests"))
    {
        let mut path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        path.push("tests");
        path.push(specific_test);
        assert!(process_file(&path, update)?);
        return Ok(());
    }

    let pattern = std::env::var("SLINT_TEST_FILTER").ok().map(|p| regex::Regex::new(&p).unwrap());

    let syntax_dir = format!("{}/tests/syntax", env!("CARGO_MANIFEST_DIR"));
    let mut test_entries = Vec::new();
    for entry in std::fs::read_dir(&syntax_dir)? {
        let entry = entry?;
        if entry.file_type().is_ok_and(|f| f.is_dir()) {
            let path = entry.path();
            // Skip slint-sc tests when the feature is not enabled
            #[cfg(not(feature = "slint-sc"))]
            if path.file_name().is_some_and(|n| n == "slint-sc") {
                continue;
            }
            // Skip the tests that need the software renderer when the feature is not enabled
            #[cfg(not(feature = "renderer-software"))]
            if path.file_name().is_some_and(|n| n == "renderer-software") {
                continue;
            }
            // Skip the shader effect tests when the compiler can't compile shaders
            #[cfg(not(feature = "shader-effects"))]
            if path.file_name().is_some_and(|n| n == "shader_effect") {
                continue;
            }
            for test_entry in path.read_dir()? {
                let test_entry = test_entry?;
                let path = test_entry.path();
                if let Some(ext) = path.extension()
                    && (ext == "60" || ext == "slint" || ext == "json")
                    && pattern.as_ref().map(|p| p.is_match(&path.to_string_lossy())).unwrap_or(true)
                {
                    test_entries.push(path);
                }
            }
        }
    }

    let results: Vec<(String, bool)> = test_entries
        .par_iter()
        .map(|path| {
            let ok = process_file(path, update)?;
            let name = path
                .strip_prefix(&syntax_dir)
                .unwrap_or(path)
                .to_string_lossy()
                .replace(std::path::MAIN_SEPARATOR, "/");
            Ok::<_, std::io::Error>((name, ok))
        })
        .collect::<Result<_, _>>()?;

    if let Some(report) = std::env::var_os("SLINT_TEST_REPORT") {
        let entries: Vec<(String, String, bool)> = results
            .iter()
            // The repository-relative source of each test file, for linking.
            .map(|(name, ok)| (name.clone(), format!("internal/compiler/tests/syntax/{name}"), *ok))
            .collect();
        write_report(&entries, "syntax-tests", std::path::Path::new(&report))?;
    }

    assert!(results.iter().all(|(_, ok)| *ok));

    Ok(())
}

/// Write the per-case `(name, source path, passed)` results as CTRF-style
/// JSON, for the safety manual's Test Results page.
fn write_report(
    results: &[(String, String, bool)],
    tool: &str,
    path: &std::path::Path,
) -> std::io::Result<()> {
    let tests: Vec<_> = results
        .iter()
        .map(|(name, file_path, ok)| {
            serde_json::json!({
                "name": name,
                "filePath": file_path,
                "status": if *ok { "passed" } else { "failed" },
            })
        })
        .collect();
    let failed = results.iter().filter(|(_, _, ok)| !ok).count();
    let report = serde_json::json!({
        "results": {
            "tool": { "name": tool },
            "summary": {
                "tests": results.len(),
                "passed": results.len() - failed,
                "failed": failed,
            },
            "tests": tests,
        }
    });
    std::fs::write(path, serde_json::to_string_pretty(&report).unwrap())
}

fn process_file(path: &std::path::Path, update: bool) -> std::io::Result<bool> {
    let source = std::fs::read_to_string(path)?;
    if path.to_str().unwrap_or("").contains("bom-") && !source.starts_with("\u{FEFF}") {
        // make sure that the file still contains BOM and it wasn't remove by some tools
        return Err(std::io::Error::other(format!(
            "{path:?} does not contains BOM while it should"
        )));
    }
    if path.to_str().unwrap_or("").contains("crlf-") && !source.contains("\r\n") {
        // make sure that the CRLF line terminators weren't normalized away by some tools
        return Err(std::io::Error::other(format!(
            "{path:?} does not contain CRLF line terminators while it should"
        )));
    }
    std::panic::catch_unwind(|| process_file_source(path, source, false, update)).unwrap_or_else(
        |err| {
            println!("Panic while processing {}: {:?}", path.display(), err);
            Ok(false)
        },
    )
}

struct ExpectedDiagnostic {
    start: Option<usize>,
    end: Option<usize>,
    level: DiagnosticLevel,
    message: String,
    help: Option<String>,
    suggestions: Vec<ExpectedSuggestion>,
}

/// `start` and `end` are inclusive offsets, as in [`ExpectedDiagnostic`].
#[derive(Debug, PartialEq)]
struct ExpectedSuggestion {
    start: usize,
    end: usize,
    replacement: String,
}

fn unescape(text: &str) -> String {
    text.replace('↵', "\n").replace('📂', env!("CARGO_MANIFEST_DIR"))
}

fn escape(text: &str) -> String {
    text.replace('\n', "↵").replace(env!("CARGO_MANIFEST_DIR"), "📂")
}

fn suggestions_of(diag: &Diagnostic) -> Vec<ExpectedSuggestion> {
    diagnostics::diagnostic_help(diag)
        .into_iter()
        .flat_map(|help| &help.suggestions)
        .map(|s| ExpectedSuggestion {
            start: s.span.offset,
            end: (s.span.offset + s.span.length).wrapping_sub(1),
            replacement: s.replacement.clone(),
        })
        .collect()
}

/// The expected diagnostics, and the ranges of all the comments that describe them.
fn extract_expected_diags(source: &str) -> (Vec<ExpectedDiagnostic>, Vec<Range<usize>>) {
    let mut expected: Vec<ExpectedDiagnostic> = Vec::new();
    let mut comment_ranges = Vec::new();
    // The first offset of the line where the last diagnostic starts, which its suggestions refer to.
    let mut diagnostic_line_start = None;
    // Find expected errors in the file. The first caret (^) points to the expected column. The number of
    // carets refers to the number of lines to go back. This is useful when one line of code produces multiple
    // errors or warnings.
    let re = regex::Regex::new(
        r"\n *//[^\n\^\|<>]*((\^)|(\|)|((>)?( *<)?))(\^*)(<*)(error|warning|note|info|help|suggestion)\{([^\n]*)\}",
    )
    .unwrap();

    for m in re.captures_iter(source) {
        let line_begin_offset = m.get(0).unwrap().start();
        let start_column = m.get(1).unwrap().start()
            - line_begin_offset
            // Allow shifting columns with <
            - m.get(8).map(|group| group.as_str().len()).unwrap_or_default();

        let lines_to_source = m.get(7).map(|group| group.as_str().len()).unwrap_or_default() + 1;
        let warning_or_error = m.get(9).unwrap().as_str();
        let expected_message = unescape(m.get(10).unwrap().as_str());
        comment_ranges.push(m.get(0).unwrap().range());
        if warning_or_error == "help" {
            let Some(diagnostic) = expected.last_mut() else {
                panic!("help{{}} must follow a diagnostic");
            };
            diagnostic.help = Some(expected_message);
            continue;
        }
        let is_suggestion = warning_or_error == "suggestion";

        let mut line_counter = 0;
        let mut line_offset = source[..line_begin_offset].rfind('\n').unwrap_or(0);
        let mut offset = if is_suggestion {
            diagnostic_line_start
                .expect("suggestion{} must follow a diagnostic that has a start marker")
                + start_column
                - 1
        } else {
            loop {
                line_counter += 1;
                if line_counter >= lines_to_source {
                    break line_offset + start_column;
                }
                if let Some(o) = source[..line_offset].rfind('\n') {
                    line_offset = o;
                } else {
                    break 1;
                };
            }
        };

        let mut start = None;
        let mut end = None;
        if m.get(2).is_some() {
            // ^warning{...}
            start = Some(offset);
            end = Some(offset);
        } else if m.get(3).is_some() {
            // |warning{...}
            start = Some(offset);
            end = Some(offset - 1);
        } else {
            // >
            if m.get(5).is_some() {
                start = Some(offset);
                offset += 1;
            }
            // < (including spaces before)
            if let Some(range_length) = m.get(6).map(|group| group.as_str().len()) {
                end = Some(offset + range_length - 1);
            }
        }

        // Windows edge-case, if the end falls on a newline, it should span the entire
        // newline character, which is two characters, not one.
        if let Some(end_offset) = end
            && source.get(end_offset..=(end_offset + 1)) == Some("\r\n")
        {
            end = Some(end_offset + 1);
        }

        if is_suggestion {
            let (Some(start), Some(end), Some(diagnostic)) = (start, end, expected.last_mut())
            else {
                panic!("suggestion{{}} must span a part of one line, after a diagnostic");
            };
            diagnostic.suggestions.push(ExpectedSuggestion {
                start,
                end,
                replacement: expected_message,
            });
            continue;
        }
        diagnostic_line_start = start
            .map(|_| if source.as_bytes()[line_offset] == b'\n' { line_offset + 1 } else { 0 });

        let expected_diag_level = match warning_or_error {
            "warning" => DiagnosticLevel::Warning,
            "error" => DiagnosticLevel::Error,
            "info" => DiagnosticLevel::Info,
            "note" => DiagnosticLevel::Note,
            _ => panic!("Unsupported diagnostic level {warning_or_error}"),
        };

        expected.push(ExpectedDiagnostic {
            start,
            end,
            level: expected_diag_level,
            message: expected_message,
            help: None,
            suggestions: Vec::new(),
        });
    }
    (expected, comment_ranges)
}

fn process_diagnostics(
    compile_diagnostics: &BuildDiagnostics,
    path: &Path,
    diagnostic_path: &Path,
    source: &str,
    _silent: bool,
    update: bool,
) -> std::io::Result<bool> {
    let mut success = true;

    let diagnostic_path = canonical(diagnostic_path);

    let diags = compile_diagnostics
        .iter()
        // The warning that lists the enabled experimental features isn't checked.
        .filter(|d| !d.message().starts_with("Using experimental features"))
        .filter(|d| {
            canonical(
                i_slint_compiler::diagnostics::Spanned::source_file(*d)
                    .and_then(|f| f.path().as_native_path())
                    .unwrap_or_else(|| panic!("{path:?}: Error without a source file {d:?}",)),
            ) == diagnostic_path
        })
        .collect::<Vec<_>>();

    let lines = source
        .bytes()
        .enumerate()
        .filter_map(|(i, c)| if c == b'\n' { Some(i) } else { None })
        .collect::<Vec<usize>>();

    let (mut expected, captures) = extract_expected_diags(source);

    // Find expected errors in the file. The first caret (^) points to the expected column. The number of
    // carets refers to the number of lines to go back. This is useful when one line of code produces multiple
    // errors or warnings.
    for diag in &diags {
        fn compare_message(message: &str, expected_message: &str) -> bool {
            if message == expected_message {
                return true;
            }
            // The error message might contain path that might have other character, so replace them on windows
            #[cfg(target_os = "windows")]
            if message.replace('\\', "/") == expected_message.replace('\\', "/") {
                return true;
            }
            false
        }

        let help = diagnostics::diagnostic_help(diag).map(|h| h.message.as_str());
        let suggestions = suggestions_of(diag);

        let (l, c) = diag.line_column();
        let diag_start = lines.get(l.wrapping_sub(2)).unwrap_or(&0) + c;
        // end_line_column is not (yet) available via the public API, so use the private API
        // instead.
        let (l, c) = diagnostics::diagnostic_end_line_column_with_format(diag, ByteFormat::Utf8);
        let diag_end = lines.get(l.wrapping_sub(2)).unwrap_or(&0) + c - 1;

        let expected_start = expected.iter().position(|expected| {
            Some(diag_start) == expected.start
                && compare_message(diagnostics::diagnostic_message(diag), &expected.message)
                && help == expected.help.as_deref()
                && suggestions == expected.suggestions
                && diag.level() == expected.level
                && (expected.end.is_none() || Some(diag_end) == expected.end)
        });
        let expected_end = expected.iter().position(|expected| {
            Some(diag_end) == expected.end
                && compare_message(diagnostics::diagnostic_message(diag), &expected.message)
                && diag.level() == expected.level
                && (expected.start.is_none()
                    || (Some(diag_start) == expected.start
                        && help == expected.help.as_deref()
                        && suggestions == expected.suggestions))
        });

        let found_match = match (expected_start, expected_end) {
            (Some(start), Some(end)) => {
                // Found both start and end, success!
                // Make sure to remove the larger index first, so the
                // smaller index remains valid.
                expected.remove(start.max(end));
                if start != end {
                    expected.remove(start.min(end));
                }
                true
            }
            (Some(start), None) => {
                println!("{path:?}: Could not find end of error/warning: {diag:#?}");
                expected.remove(start);
                false
            }
            (None, Some(end)) => {
                println!("{path:?}: Could not find start of error/warning: {diag:#?}");
                expected.remove(end);
                false
            }
            // TODO: Remove start/end if only one was found
            (None, None) => {
                println!("{path:?}: Unexpected error/warning: {diag:#?}, {diag_start}, {diag_end}",);
                false
            }
        };

        if !found_match {
            success = false;

            #[cfg(feature = "display-diagnostics")]
            if !_silent {
                let mut to_report = BuildDiagnostics::default();
                to_report.push_compiler_error((*diag).clone());
                to_report.print();
            }
        }
    }

    for expected in expected {
        success = false;
        println!(
            "{path:?}: {level:?} not found at offset {start:?}-{end:?}: {message:?} {help:?} {suggestions:?}",
            level = expected.level,
            start = expected.start,
            end = expected.end,
            message = expected.message,
            help = expected.help,
            suggestions = expected.suggestions,
        );
    }

    if !success && update {
        let mut source = source.to_string();
        self::update(&diags, &mut source, lines, &captures);
        std::fs::write(path, source).unwrap();
    }

    Ok(success)
}

/// Rewrite the source to remove the old comments and add accurate error comments
fn update(
    diags: &[&Diagnostic],
    source: &mut String,
    mut lines: Vec<usize>,
    to_remove: &[std::ops::Range<usize>],
) {
    for to_remove in to_remove.iter().rev() {
        source.drain(to_remove.clone());
        for l in &mut lines {
            if *l > to_remove.start {
                *l -= to_remove.end - to_remove.start;
            }
        }
    }

    let mut last_line_adjust = Vec::from_iter(std::iter::repeat_n(0, lines.len()));

    for d in diags {
        let level = match d.level() {
            DiagnosticLevel::Error => "error",
            DiagnosticLevel::Warning => "warning",
            DiagnosticLevel::Info => "info",
            DiagnosticLevel::Note => "note",
            _ => todo!(),
        };
        // `refers_back` is false for the lines that refer to the line of their diagnostic, whatever the carets.
        let mut insert_range_at =
            |range: &str, l, c: usize, level: &str, message: &str, refers_back| {
                let byte_offset = lines[l - 1] + 1;
                let adjust = if refers_back { last_line_adjust[l - 1] } else { 0 };
                let column_adjust = if range.is_empty() { 0 } else { 3usize.saturating_sub(c) };
                let to_insert = format!(
                    "//{indent}{range}{adjust}{column_adjust}{level}{{{message}}}\n",
                    indent = " ".repeat(c.max(3) - 3),
                    adjust = "^".repeat(adjust),
                    column_adjust = "<".repeat(column_adjust),
                    message = escape(message)
                );
                if byte_offset > source.len() {
                    source.push('\n');
                }
                source.insert_str(byte_offset, &to_insert);
                for line_offset in lines.iter_mut().skip(l - 1) {
                    *line_offset += to_insert.len();
                }
                last_line_adjust[l - 1] += 1;
            };

        let (line_start, column_start) = d.line_column();
        // end_line_column is not (yet) available via the public API, so use the private API
        // instead.
        let (line_end, column_end) =
            diagnostics::diagnostic_end_line_column_with_format(d, ByteFormat::Utf8);

        let range = if d.length() <= 1 {
            range_marker(d.length())
        } else if line_start == line_end {
            range_marker(column_end - column_start)
        } else {
            // End is on a different line, we'll emit it later
            ">".to_owned()
        };

        insert_range_at(
            &range,
            line_start,
            column_start,
            level,
            diagnostics::diagnostic_message(d),
            true,
        );

        let help = diagnostics::diagnostic_help(d);
        if let Some(help) = help {
            insert_range_at("", line_start, column_start, "help", &help.message, false);
        }
        // A suggestion on another line can't be written; the test then keeps failing.
        let source_file = i_slint_compiler::diagnostics::Spanned::source_file(*d).unwrap();
        for s in help.into_iter().flat_map(|h| &h.suggestions) {
            let (line, column) = source_file.line_column(s.span.offset, ByteFormat::Utf8);
            let (end_line, end_column) =
                source_file.line_column(s.span.offset + s.span.length, ByteFormat::Utf8);
            if line != line_start || end_line != line_start {
                continue;
            }
            insert_range_at(
                &range_marker(end_column - column),
                line,
                column,
                "suggestion",
                &s.replacement,
                false,
            );
        }

        // Insert the closing `<` at another line if necessary
        // Edge-case: If a single-character diagnostic is on a newline character (\n), its
        // end_line_column is technically on a new line, but the single ^ marker is enough, so no
        // closing character is needed.
        if line_start != line_end && d.length() > 1 {
            insert_range_at(
                "<",
                line_end,
                column_end - 1,
                level,
                diagnostics::diagnostic_message(d),
                true,
            );
        }
    }
}

/// The marker for a range of `length` characters on one line.
fn range_marker(length: usize) -> String {
    match length {
        0 => "|".to_owned(),
        1 => "^".to_owned(),
        length => format!(">{}<", " ".repeat(length - 2)),
    }
}

fn canonical(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_owned())
}

fn process_file_source(
    path: &std::path::Path,
    source: String,
    silent: bool,
    update: bool,
) -> std::io::Result<bool> {
    // For project-file tests we add a custom import callback, because the compiler expects the
    // project file to be called slint-project.json.
    // Our syntax tests use descriptive file names, so the import callback "renames" them back to
    // slint-project.json, as far as the compiler is concerned.
    if path.extension().is_some_and(|extension| extension == "json") {
        let root = path.with_extension("");
        let project_path = root.join(i_slint_compiler::project_file::FILE_NAME);
        let contents = source.clone();
        let loader: i_slint_compiler::OpenImportCallback = std::rc::Rc::new(move |_| {
            let contents = contents.clone();
            Box::pin(async move { Some(Ok(contents)) })
        });
        let mut diagnostics = BuildDiagnostics::default();
        i_slint_compiler::poll_ready(i_slint_compiler::project_file::load_input(
            &i_slint_compiler::source_path::SourcePath::new(path),
            Some(String::new()),
            Some(i_slint_compiler::source_path::SourcePath::new(&root)),
            Some(loader),
            &mut diagnostics,
        ));
        return process_diagnostics(&diagnostics, path, &project_path, &source, silent, update);
    }
    let edition =
        Some(match regex::Regex::new(r"//edition:\s*(\S+)\s*\n").unwrap().captures(&source) {
            Some(m) => m[1].parse().unwrap(),
            None => i_slint_compiler::project_file::SlintEdition::current(),
        });
    let mut parse_diagnostics = BuildDiagnostics::default();
    let syntax_node = i_slint_compiler::parser::parse(
        source.clone(),
        Some(i_slint_compiler::source_path::SourcePath::new(path)),
        edition,
        &mut parse_diagnostics,
    );

    let has_parse_error = parse_diagnostics.has_errors();
    // Only the tests in the `slint-sc` directory are Slint SC tests; don't
    // match the whole path, which depends on the name of the checkout.
    #[cfg(feature = "slint-sc")]
    let output_format =
        if path.parent().and_then(|p| p.file_name()).is_some_and(|n| n == "slint-sc") {
            i_slint_compiler::generator::OutputFormat::SlintSc
        } else {
            i_slint_compiler::generator::OutputFormat::Interpreter
        };
    #[cfg(not(feature = "slint-sc"))]
    let output_format = i_slint_compiler::generator::OutputFormat::Interpreter;
    #[cfg(feature = "slint-sc")]
    let is_slint_sc = matches!(output_format, i_slint_compiler::generator::OutputFormat::SlintSc);
    #[cfg(not(feature = "slint-sc"))]
    let is_slint_sc = false;
    let mut compiler_config = i_slint_compiler::CompilerConfiguration::new(output_format);
    let typeloader_tests = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/typeloader");
    compiler_config.library_paths = [
        ("test-lib", "library"),
        ("test-project-lib", "project_library/slint-project.json"),
        ("test-broken-project-lib", "broken_project_library/slint-project.json"),
        ("test-no-main-project-lib", "no_main_project_library/slint-project.json"),
    ]
    .into_iter()
    .map(|(name, path)| (name.into(), typeloader_tests.join(path)))
    .collect();
    compiler_config.embed_resources = i_slint_compiler::EmbedResourcesKind::OnlyBuiltinResources;
    // The `renderer-software` tests diagnose the glyph embedding, which the other tests skip.
    #[cfg(feature = "renderer-software")]
    if path.parent().and_then(|p| p.file_name()).is_some_and(|n| n == "renderer-software") {
        compiler_config.embed_resources = i_slint_compiler::EmbedResourcesKind::EmbedTextures;
    }
    let experimental_none = regex::Regex::new(r"\n//experimental:\s*none\s*\n").unwrap();
    compiler_config.experimental_features = if experimental_none.is_match(&source) {
        i_slint_compiler::ExperimentalFeatures::default()
    } else {
        i_slint_compiler::ExperimentalFeatures::all()
    };
    compiler_config.edition = edition;
    compiler_config.style = Some("fluent".into());
    // The interpreter inlines every component, which merges an instance into
    // its base. A diagnostic that depends on the two staying apart needs the
    // element tree native codegen sees.
    if source.contains("config:no_inlining") {
        compiler_config.inline_all_elements = false;
    }
    compiler_config.components_to_generate =
        if is_slint_sc || source.contains("config:generate_all_exported_windows") {
            // Slint SC always compiles the exported windows
            ComponentSelection::ExportedWindows
        } else {
            // Otherwise we'd have lots of warnings about not inheriting Window
            ComponentSelection::LastExported
        };
    let compile_diagnostics = if !parse_diagnostics.has_errors() {
        let (_, build_diags, _) =
            i_slint_compiler::poll_ready(i_slint_compiler::compile_syntax_node(
                syntax_node.clone(),
                parse_diagnostics,
                compiler_config.clone(),
            ));
        build_diags
    } else {
        parse_diagnostics
    };

    let mut success = true;
    success &= process_diagnostics(&compile_diagnostics, path, path, &source, silent, update)?;

    for p in compile_diagnostics.all_loaded_files.iter().filter_map(|p| p.as_native_path()) {
        let source = if p.is_absolute() {
            std::fs::read_to_string(p)?
        } else {
            // probably std-widgets.slint
            String::new()
        };
        success &= process_diagnostics(&compile_diagnostics, p, p, &source, silent, update)?;
    }

    if has_parse_error {
        // Still try to compile to make sure it doesn't panic
        i_slint_compiler::poll_ready(i_slint_compiler::compile_syntax_node(
            syntax_node,
            compile_diagnostics,
            compiler_config,
        ));
    }

    Ok(success)
}

#[test]
/// Test that this actually fail when it should
fn self_test() -> std::io::Result<()> {
    let fake_path = std::path::Path::new("fake.slint");
    let process = |str: &str| process_file_source(fake_path, str.into(), true, false);

    // this should succeed
    assert!(process(
        r#"
export component Foo inherits Window { width: 10px; }
    "#
    )?);

    // unless we expected an error
    assert!(!process(
        r#"
export component Foo inherits Window { width: 10px; }
//            ^error{i want an error}
    "#
    )?);

    // An error should fail
    assert!(!process(
        r#"
export component Foo inherits Window foo { width: 10px; }
    "#
    )?);

    // An error with the proper comment should pass
    assert!(process(
        r#"
export component Foo inherits Window foo { width: 10px; }
//                                   > <error{Syntax error: expected '{'}
    "#
    )?);

    // also when it's shifted up by an additional ^
    assert!(process(
        r#"
export component Foo inherits Window foo { width: 10px; }

//                                   > <^error{Syntax error: expected '{'}
    "#
    )?);

    // also when it's shifted left by additional <
    assert!(process(
        r#"
export component Foo inherits Window foo { width: 10px; }
//                                      > <<<<error{Syntax error: expected '{'}
    "#
    )?);

    // or split into multiple lines
    assert!(process(
        r#"
export component Foo inherits Window foo { width: 10px; }
//                                   >error{Syntax error: expected '{'}
//                                     <^error{Syntax error: expected '{'}
    "#
    )?);

    // But not if it is at the wrong position
    assert!(!process(
        r#"
export component Foo inherits Window foo { width: 10px; }
//                                    > <error{Syntax error: expected '{'}
    "#
    )?);

    // or the wrong line
    assert!(!process(
        r#"
export component Foo inherits Window foo { width: 10px; }

//                                   > <error{Syntax error: expected '{'}
    "#
    )?);

    // or the wrong message
    assert!(!process(
        r#"
export component Foo inherits Window foo { width: 10px; }
//                                   > <error{foo_bar}
    "#
    )?);

    // or the wrong line because two carets
    assert!(!process(
        r#"

export component Foo inherits Window foo { width: 10px; }
//                                   > <^^error{Syntax error: expected '{'}
    "#
    )?);

    // Even on windows, it should work
    assert!(process(
        "\r\n\
export component Foo inherits Window foo { width: 10px; }\r\n\
//                                   > <error{Syntax error: expected '{'}\r\n\
"
    )?);

    Ok(())
}
