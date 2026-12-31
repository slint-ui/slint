// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

use std::sync::LazyLock;

#[cfg(feature = "fork-harness")]
pub mod fork_harness;

use regex::Regex;

/// The value of `SLINT_ENABLE_EXPERIMENTAL_FEATURES` that enables every experimental feature.
pub const ALL_EXPERIMENTAL_FEATURES: &str = "interfaces,shadowable,closures,named-slots,match,custom-mouse-cursor,component-container,new-with-existing-window,testable,shader-effects,internal-types";

#[test]
fn all_experimental_features_are_listed() {
    assert_eq!(
        ALL_EXPERIMENTAL_FEATURES,
        i_slint_compiler::ExperimentalFeatures::all().to_string()
    );
}

pub struct TestCase {
    pub absolute_path: std::path::PathBuf,
    pub relative_path: std::path::PathBuf,
    pub requested_style: Option<&'static str>,
}

impl TestCase {
    /// Return a string which is a valid C++/Rust identifier
    pub fn identifier(&self) -> String {
        let mut result = self
            .relative_path
            .with_extension("")
            .to_string_lossy()
            .replace([std::path::MAIN_SEPARATOR, '-'], "_");
        if let Some(requested_style) = &self.requested_style {
            result.push('_');
            result.push_str(requested_style);
        }
        result
    }

    /// Returns true if the test case should be ignored for the specified driver.
    pub fn is_ignored(&self, driver: &str) -> bool {
        let source = std::fs::read_to_string(&self.absolute_path).unwrap();
        extract_ignores(&source).collect::<Vec<_>>().contains(&driver)
    }
}

const STYLES: [&str; 5] = ["fluent", "material", "cupertino", "cosmic", "qt"];

/// Returns a list of all the `.slint` files in the subfolders e.g. `tests/cases` .
pub fn collect_test_cases(sub_folders: &str) -> std::io::Result<Vec<TestCase>> {
    let mut results = Vec::new();

    println!("cargo:rerun-if-env-changed=DEP_I_SLINT_BACKEND_QT_SUPPORTS_NATIVE_STYLE");
    let qt_supported =
        std::env::var("DEP_I_SLINT_BACKEND_QT_SUPPORTS_NATIVE_STYLE").unwrap_or_default() == "1";
    let mut all_styles: Vec<&str> =
        STYLES.into_iter().filter(|style| *style != "qt" || qt_supported).collect();

    println!("cargo:rerun-if-env-changed=SLINT_TEST_STYLES");
    if let Ok(styles) = std::env::var("SLINT_TEST_STYLES")
        && !styles.is_empty()
    {
        let requested: Vec<&str> = styles.split(',').map(str::trim).collect();
        // The same list applies to every driver, and some can't use qt even where Qt is
        // installed, so only reject names that aren't styles at all.
        if let Some(unknown) = requested.iter().find(|style| !STYLES.contains(style)) {
            panic!("Unknown style '{unknown}' in SLINT_TEST_STYLES, expected some of {STYLES:?}");
        }
        all_styles.retain(|style| requested.contains(style));
    }

    let case_root_dir: std::path::PathBuf =
        [env!("CARGO_MANIFEST_DIR"), "..", "..", sub_folders].iter().collect();

    println!("cargo:rerun-if-env-changed=SLINT_TEST_FILTER");
    let filter = std::env::var("SLINT_TEST_FILTER").ok();

    for entry in walkdir::WalkDir::new(case_root_dir.clone()).follow_links(true) {
        let entry = entry?;
        if entry.file_type().is_dir() {
            println!("cargo:rerun-if-changed={}", entry.into_path().display());
            continue;
        }
        let absolute_path = entry.into_path();
        let relative_path =
            std::path::PathBuf::from(absolute_path.strip_prefix(&case_root_dir).unwrap());
        if let Some(filter) = &filter
            && !relative_path.to_str().unwrap().contains(filter)
        {
            continue;
        }
        if let Some(ext) = absolute_path.extension()
            && (ext == "60" || ext == "slint")
        {
            let styles_to_test: Vec<&'static str> = if relative_path.starts_with("widgets") {
                let style_ignores =
                    extract_ignores(&std::fs::read_to_string(&absolute_path).unwrap())
                        .filter_map(|ignore| ignore.strip_prefix("style-").map(ToString::to_string))
                        .collect::<Vec<_>>();

                all_styles
                    .iter()
                    .filter(|available_style| {
                        !style_ignores.iter().any(|ignored_style| *available_style == ignored_style)
                    })
                    .cloned()
                    .collect::<Vec<_>>()
            } else {
                vec![""]
            };
            results.extend(styles_to_test.into_iter().map(|style| TestCase {
                absolute_path: absolute_path.clone(),
                relative_path: relative_path.clone(),
                requested_style: if style.is_empty() { None } else { Some(style) },
            }));
        }
    }
    Ok(results)
}

/// A test functions looks something like
/// ````text
/// /*
///   ```cpp optional_name
///   TestCase instance;
///   assert(instance.x.get() == 0);
///   ```
/// */
/// ````
pub struct TestFunction<'a> {
    /// In the example above: `cpp`
    pub language_id: &'a str,
    /// In the example above: `optional_name`
    pub name: Option<&'a str>,
    /// The content of the test function
    pub source: &'a str,
}

/// Extract the test functions from the source of a test case.
///
/// Panics if a fence line has anything other than an identifier after the language.
pub fn extract_test_functions(source: &str) -> impl Iterator<Item = TestFunction<'_>> {
    static RX: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?sU)\r?\n```([a-z][a-z.]*?)([^\r\n]*?)\r?\n(.+)\r?\n```\r?\n").unwrap()
    });
    static NAME_RX: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^[ \t]+([A-Za-z_][A-Za-z0-9_]*)[ \t]*$").unwrap());
    RX.captures_iter(source).map(|mat| {
        let language_id = mat.get(1).unwrap().as_str();
        let info = mat.get(2).unwrap().as_str();
        let name = (!info.trim().is_empty()).then(|| {
            let name = NAME_RX.captures(info).unwrap_or_else(|| {
                panic!("Invalid test block name after ```{language_id}: '{info}'")
            });
            name.get(1).unwrap().as_str()
        });
        TestFunction { language_id, name, source: mat.get(3).unwrap().as_str() }
    })
}

#[test]
fn test_extract_test_functions() {
    let source = r"
/*
```cpp
auto xx = 0;
auto yy = 0;
```

```rust some_name
let xx = 0;
let yy = 0;
```
*/
";
    let mut r = extract_test_functions(source);

    let r1 = r.next().unwrap();
    assert_eq!(r1.language_id, "cpp");
    assert_eq!(r1.name, None);
    assert_eq!(r1.source, "auto xx = 0;\nauto yy = 0;");

    let r2 = r.next().unwrap();
    assert_eq!(r2.language_id, "rust");
    assert_eq!(r2.name, Some("some_name"));
    assert_eq!(r2.source, "let xx = 0;\nlet yy = 0;");
}

#[test]
#[should_panic(expected = "Invalid test block name")]
fn test_extract_test_functions_invalid_name() {
    extract_test_functions("/*\n```rust not-a-name\nfoo\n```\n*/\n").for_each(drop);
}

#[test]
fn test_extract_test_functions_win() {
    let source = "/*\r\n```cpp\r\nfoo\r\nbar\r\n```\r\n*/\r\n";
    let mut r = extract_test_functions(source);
    let r1 = r.next().unwrap();
    assert_eq!(r1.language_id, "cpp");
    assert_eq!(r1.source, "foo\r\nbar");
}

/// Extract extra include paths from a comment in the source if present.
pub fn extract_include_paths(source: &str) -> impl Iterator<Item = &'_ str> {
    static RX: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"//include_path:\s*(.+)\s*\n").unwrap());
    RX.captures_iter(source).map(|mat| mat.get(1).unwrap().as_str().trim())
}

#[test]
fn test_extract_include_paths() {
    assert!(extract_include_paths("something").next().is_none());

    let source = r"
    //include_path: ../first
    //include_path: ../second
    Blah {}
";

    let r = extract_include_paths(source).collect::<Vec<_>>();
    assert_eq!(r, ["../first", "../second"]);

    // Windows \r\n
    let source = "//include_path: ../first\r\n//include_path: ../second\r\nBlah {}\r\n";
    let r = extract_include_paths(source).collect::<Vec<_>>();
    assert_eq!(r, ["../first", "../second"]);
}

/// Extract extra library paths from a comment in the source if present.
pub fn extract_library_paths(source: &str) -> impl Iterator<Item = (&'_ str, &'_ str)> {
    static RX: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"//library_path\((.+)\):\s*(.+)\s*\n").unwrap());
    RX.captures_iter(source)
        .map(|mat| (mat.get(1).unwrap().as_str().trim(), mat.get(2).unwrap().as_str().trim()))
}

#[test]
fn test_extract_library_paths() {
    use std::collections::HashMap;

    assert!(extract_library_paths("something").next().is_none());

    let source = r"
    //library_path(first): ../first/lib.slint
    //library_path(second): ../second/lib.slint
    Blah {}
";

    let r = extract_library_paths(source).collect::<HashMap<_, _>>();
    assert_eq!(
        r,
        HashMap::from([("first", "../first/lib.slint"), ("second", "../second/lib.slint")])
    );
}

/// Extract `//ignore` comments from the source.
fn extract_ignores(source: &str) -> impl Iterator<Item = &'_ str> {
    static RX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"//ignore:\s*(.+)\s*\n").unwrap());
    RX.captures_iter(source).flat_map(|mat| {
        mat.get(1).unwrap().as_str().split(&[' ', ',']).map(str::trim).filter(|s| !s.is_empty())
    })
}

#[test]
fn test_extract_ignores() {
    assert!(extract_ignores("something").next().is_none());

    let source = r"
    //ignore: cpp
    //ignore: rust, nodejs
    Blah {}
";

    let r = extract_ignores(source).collect::<Vec<_>>();
    assert_eq!(r, ["cpp", "rust", "nodejs"]);
}

fn extract_edition(source: &str) -> Option<&str> {
    static RX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"//edition:\s*(\S+)\s*\n").unwrap());
    RX.captures(source).map(|mat| mat.get(1).unwrap().as_str())
}

/// The edition that `source` selects, or the one of this Slint release.
pub fn edition_or_current(source: &str) -> &str {
    extract_edition(source).unwrap_or(concat!(
        env!("CARGO_PKG_VERSION_MAJOR"),
        ".",
        env!("CARGO_PKG_VERSION_MINOR")
    ))
}

/// [`edition_or_current()`] as its major and minor version.
pub fn edition_version_or_current(source: &str) -> (u32, u32) {
    let edition = edition_or_current(source);
    edition
        .split_once('.')
        .and_then(|(major, minor)| Some((major.parse().ok()?, minor.parse().ok()?)))
        .unwrap_or_else(|| panic!("'{edition}' is not a Slint edition"))
}

/// Writes a `slint-project.json` into `directory` that compiles `main`
/// with the edition that `source` selects.
pub fn write_project_file(
    directory: &std::path::Path,
    main: &std::path::Path,
    source: &str,
) -> std::io::Result<()> {
    let contents = serde_json::json!({ "edition": edition_or_current(source), "main": main });
    std::fs::write(directory.join("slint-project.json"), contents.to_string())
}

#[test]
fn test_extract_edition() {
    assert!(extract_edition("something").is_none());
    assert_eq!(extract_edition("//edition: 1.18\nBlah {}\n"), Some("1.18"));
    assert_eq!(extract_edition("//edition: 1.18\r\nBlah {}\r\n"), Some("1.18"));
}

#[test]
fn test_edition_version_or_current() {
    assert_eq!(edition_version_or_current("//edition: 1.18\nBlah {}\n"), (1, 18));
    assert_eq!(
        edition_version_or_current("Blah {}\n"),
        (
            env!("CARGO_PKG_VERSION_MAJOR").parse().unwrap(),
            env!("CARGO_PKG_VERSION_MINOR").parse().unwrap()
        )
    );
}

#[test]
#[should_panic(expected = "'1' is not a Slint edition")]
fn test_edition_version_or_current_rejects_a_malformed_edition() {
    edition_version_or_current("//edition: 1\n");
}

pub fn extract_cpp_namespace(source: &str) -> Option<String> {
    static RX: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"//cpp-namespace:\s*(.+)\s*\n").unwrap());
    RX.captures(source).map(|mat| mat.get(1).unwrap().as_str().trim().to_string())
}

#[test]
fn test_extract_cpp_namespace() {
    assert!(extract_cpp_namespace("something").is_none());

    let source = r"
    //cpp-namespace: ui
    Blah {}
";

    let r = extract_cpp_namespace(source);
    assert_eq!(r, Some("ui".to_string()));
}
