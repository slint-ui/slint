// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

//! A project directory loads `slint-project.json` from that directory, and the command line adds to it.

// These drive the compiler through its C++ output. The Slint SC subset builds
// without that format, and rejects the arguments a project file could set anyway.
#![cfg(feature = "cpp")]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

struct Project {
    _directory: tempfile::TempDir,
    root: PathBuf,
}

impl Project {
    fn new(settings: Option<&str>) -> Self {
        let directory = tempfile::TempDir::new().unwrap();
        // canonicalize so the paths match what the compiler reports back.
        let root = std::fs::canonicalize(directory.path()).unwrap();
        if let Some(settings) = settings {
            std::fs::write(root.join("slint-project.json"), settings).unwrap();
        }
        Self { _directory: directory, root }
    }

    fn write(&self, relative_path: &str, contents: &str) -> PathBuf {
        let path = self.root.join(relative_path);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(&path, contents).unwrap();
        path
    }

    fn input(&self, manifest: bool) -> PathBuf {
        if manifest { self.root.join("slint-project.json") } else { self.root.clone() }
    }

    fn compile(&self, input: &Path, extra_arguments: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_slint-compiler"))
            .arg("-f")
            .arg("cpp")
            .arg("-o")
            .arg(self.root.join("generated.h"))
            .args(extra_arguments)
            .arg(input)
            .output()
            .unwrap()
    }
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

const IMPORTS_SHARED: &str = r#"import { Shared } from "shared.slint";
export component Main inherits Window { Shared { } }"#;

const PLAIN: &str = "export component Main inherits Window { }";

#[test]
fn include_paths_come_from_the_project_file() {
    for manifest in [false, true] {
        let project = Project::new(Some(
            r#"{ "edition": "1.20", "main": "main.slint", "include-paths": ["include"] }"#,
        ));
        project.write("include/shared.slint", "export component Shared { }");
        project.write("main.slint", IMPORTS_SHARED);

        let output = project.compile(&project.input(manifest), &[]);
        assert!(output.status.success(), "{}", stderr(&output));
    }
}

#[test]
fn an_include_path_argument_comes_before_the_project_file_paths() {
    for manifest in [false, true] {
        let project = Project::new(Some(
            r#"{ "edition": "1.20", "main": "main.slint", "include-paths": ["include"] }"#,
        ));
        project.write("include/shared.slint", "export component Shared { }");
        project.write("include/project-only.slint", "export component ProjectOnly { }");
        project.write(
            "other/shared.slint",
            "export component Shared { in property <int> from-argument; }",
        );
        project.write(
            "main.slint",
            r#"import { Shared } from "shared.slint";
           import { ProjectOnly } from "project-only.slint";
           export component Main inherits Window { Shared { from-argument: 1; } ProjectOnly { } }"#,
        );

        let include_path = project.root.join("other");
        let output =
            project.compile(&project.input(manifest), &["-I", include_path.to_str().unwrap()]);
        assert!(output.status.success(), "{}", stderr(&output));
    }
}

#[test]
fn a_library_path_argument_replaces_the_project_library_of_the_same_name() {
    let project = Project::new(Some(
        r#"{ "edition": "1.20", "main": "main.slint", "library-paths": {"widgets": "widgets.slint", "icons": "icons.slint"} }"#,
    ));
    project.write("widgets.slint", "export component Widget { }");
    project.write(
        "other-widgets.slint",
        "export component Widget { in property <int> from-argument; }",
    );
    project.write("icons.slint", "export component Icon { }");
    project.write(
        "main.slint",
        r#"import { Widget } from "@widgets";
           import { Icon } from "@icons";
           export component Main inherits Window { Widget { from-argument: 1; } Icon { } }"#,
    );

    let library_path = format!("widgets={}", project.root.join("other-widgets.slint").display());
    let output = project.compile(&project.root, &["-L", &library_path]);
    assert!(output.status.success(), "{}", stderr(&output));
}

#[test]
fn fonts_from_the_project_file_are_registered() {
    let project = Project::new(Some(
        r#"{ "edition": "1.20", "main": "main.slint", "fonts": ["fonts/Font.ttf"] }"#,
    ));
    project.write("fonts/Font.ttf", "");
    project.write("main.slint", PLAIN);

    let output = project.compile(&project.input(false), &[]);
    assert!(output.status.success(), "{}", stderr(&output));
    let generated = std::fs::read_to_string(project.root.join("generated.h")).unwrap();
    assert!(
        generated
            .lines()
            .any(|line| line.contains("register_font_from_path(") && line.contains("Font.ttf\")")),
        "{generated}"
    );
}

#[test]
fn a_missing_font_is_reported_on_the_project_file() {
    let project = Project::new(Some(
        r#"{ "edition": "1.20", "main": "main.slint", "fonts": ["fonts/Missing.ttf"] }"#,
    ));
    project.write("main.slint", PLAIN);

    let output = project.compile(&project.input(false), &[]);
    assert!(!output.status.success());
    let stderr = stderr(&output);
    assert!(stderr.contains("Missing.ttf") && stderr.contains("not found"), "{stderr}");
    assert!(stderr.contains("slint-project.json"), "{stderr}");
}

#[test]
fn library_paths_come_from_the_project_file() {
    for manifest in [false, true] {
        let project = Project::new(Some(
            r#"{ "edition": "1.20", "main": "main.slint", "library-paths": {"widgets": "widgets.slint"} }"#,
        ));
        project.write("widgets.slint", "export component Widget { }");
        project.write(
            "main.slint",
            r#"import { Widget } from "@widgets";
           export component Main inherits Window { Widget { } }"#,
        );

        let output = project.compile(&project.input(manifest), &[]);
        assert!(output.status.success(), "{}", stderr(&output));
    }
}

#[test]
fn an_unreadable_project_file_is_reported() {
    for manifest in [false, true] {
        let project = Project::new(Some("{"));
        project.write("main.slint", PLAIN);

        let output = project.compile(&project.input(manifest), &[]);
        assert!(!output.status.success());
        assert!(stderr(&output).contains("slint-project.json"), "{}", stderr(&output));
        assert!(stderr(&output).contains("EOF while parsing"), "{}", stderr(&output));
    }
}

#[test]
fn the_project_file_is_a_dependency_in_the_depfile() {
    for manifest in [false, true] {
        let project = Project::new(Some(
            r#"{ "edition": "1.20", "main": "main.slint", "include-paths": ["include"] }"#,
        ));
        project.write("main.slint", PLAIN);
        let depfile = project.root.join("generated.d");

        let output =
            project.compile(&project.input(manifest), &["--depfile", depfile.to_str().unwrap()]);
        assert!(output.status.success(), "{}", stderr(&output));

        let dependencies = std::fs::read_to_string(&depfile).unwrap();
        let project_file = project.root.join("slint-project.json");
        assert!(
            dependencies.contains(project_file.to_str().unwrap()),
            "expected {} in {dependencies}",
            project_file.display()
        );
    }
}

#[test]
fn compiling_without_a_project_file_works() {
    let project = Project::new(None);
    let main = project.write("main.slint", PLAIN);

    let output = project.compile(&main, &[]);
    assert!(output.status.success(), "{}", stderr(&output));
}

#[test]
fn a_project_directory_compiles_its_main_file() {
    for manifest in [false, true] {
        let project = Project::new(Some(
            r#"{ "edition": "1.20", "main": "ui/main.slint", "include-paths": ["include"] }"#,
        ));
        project.write("include/shared.slint", "export component Shared { }");
        let main = project.write("ui/main.slint", IMPORTS_SHARED);
        let depfile = project.root.join("generated.d");

        let project_file = project.root.join("slint-project.json");
        let output =
            project.compile(&project.input(manifest), &["--depfile", depfile.to_str().unwrap()]);
        assert!(output.status.success(), "{}", stderr(&output));

        let dependencies = std::fs::read_to_string(&depfile).unwrap();
        for dependency in [&main, &project_file] {
            assert!(
                dependencies.contains(dependency.to_str().unwrap()),
                "expected {} in {dependencies}",
                dependency.display()
            );
        }
    }
}

#[test]
fn a_project_directory_without_a_main_file_is_reported() {
    for manifest in [false, true] {
        let project = Project::new(Some(r#"{"edition":"1.20"}"#));

        let output = project.compile(&project.input(manifest), &[]);
        assert!(!output.status.success());
        assert!(stderr(&output).contains("'main'"), "{}", stderr(&output));
    }
}

#[cfg(feature = "slint-sc")]
#[test]
fn slint_sc_rejects_project_inputs() {
    let project = Project::new(Some(r#"{"edition":"1.20","main":"main.slint"}"#));
    project.write("main.slint", PLAIN);
    for manifest in [false, true] {
        let output = Command::new(env!("CARGO_BIN_EXE_slint-compiler"))
            .arg("--slint-sc")
            .arg(project.input(manifest))
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert!(
            stderr(&output).contains("can't compile a project file or directory"),
            "{}",
            stderr(&output)
        );
    }
}

#[test]
fn a_slint_file_does_not_load_an_adjacent_project_file() {
    let project = Project::new(Some("{"));
    let main = project.write("main.slint", PLAIN);

    let output = project.compile(&main, &[]);
    assert!(output.status.success(), "{}", stderr(&output));
}

#[cfg(feature = "python")]
#[test]
fn generated_python_loads_the_project_directory_it_was_generated_from() {
    let project = Project::new(Some(r#"{ "edition": "1.20", "main": "ui/main.slint" }"#));
    project.write("ui/main.slint", PLAIN);
    let generated = project.root.join("app_window.py");
    std::fs::write(&generated, "").unwrap();

    for (input, current_directory) in [
        (project.root.clone(), project.root.clone()),
        (PathBuf::from("."), project.root.clone()),
        (PathBuf::from("ui/.."), project.root.clone()),
        (PathBuf::from(".."), project.root.join("ui")),
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_slint-compiler"))
            .current_dir(current_directory)
            .args(["-f", "python", "-o"])
            .arg(&generated)
            .arg(input)
            .output()
            .unwrap();
        assert!(output.status.success(), "{}", stderr(&output));

        let code = std::fs::read_to_string(&generated).unwrap();
        assert!(code.contains("path=os.path.join(os.path.dirname(__file__), '')"), "{code}");
    }
}

#[test]
fn an_edition_before_a_behavior_change_warns() {
    for manifest in [false, true] {
        let project = Project::new(Some(r#"{ "edition": "1.18", "main": "main.slint" }"#));
        project.write("main.slint", PLAIN);

        let output = project.compile(&project.input(manifest), &[]);
        let message = stderr(&output);
        assert!(output.status.success(), "{message}");
        let warning = "'edition' is 1.18, so the language behavior changes up to 1.19 don't apply";
        assert_eq!(message.matches(warning).count(), 1, "{message}");
        assert!(message.contains("slint-project.json"), "{message}");

        let project = Project::new(Some(r#"{ "edition": "1.20", "main": "main.slint" }"#));
        project.write("main.slint", PLAIN);
        let output = project.compile(&project.input(manifest), &[]);
        assert!(output.status.success(), "{}", stderr(&output));
        assert!(!stderr(&output).contains("don't apply"), "{}", stderr(&output));
    }
}

#[test]
fn the_edition_option_wins_over_the_project_file() {
    // Edition 1.19 reports the inner binding loop as an error, 1.18 only warns.
    let project = Project::new(Some(r#"{ "edition": "1.18", "main": "main.slint" }"#));
    project.write(
        "main.slint",
        "export component Main inherits Window {
            HorizontalLayout { Rectangle { VerticalLayout { Rectangle { width: parent.width; } } } }
        }",
    );

    let output = project.compile(&project.root, &[]);
    assert!(output.status.success(), "{}", stderr(&output));
    let output = project.compile(&project.root, &["--edition", "1.19"]);
    assert!(!output.status.success(), "{}", stderr(&output));
    assert!(!stderr(&output).contains("don't apply"), "{}", stderr(&output));
}

#[test]
fn an_invalid_edition_option_is_rejected() {
    let project = Project::new(None);
    let main = project.write("main.slint", PLAIN);
    for (edition, message) in [
        ("1.19.0", "is not a Slint edition"),
        ("1.17", "older than 1.18"),
        ("999.0", "newer than Slint"),
    ] {
        let output = project.compile(&main, &["--edition", edition]);
        assert!(!output.status.success(), "{}", stderr(&output));
        assert!(stderr(&output).contains(message), "{}", stderr(&output));
    }
}

#[test]
fn an_old_edition_option_does_not_warn() {
    let project = Project::new(None);
    let main = project.write("main.slint", PLAIN);
    let output = project.compile(&main, &["--edition", "1.18"]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(!stderr(&output).contains("don't apply"), "{}", stderr(&output));
}

#[cfg(feature = "python")]
#[test]
fn generated_python_passes_include_and_library_paths_to_the_run_time_compiler() {
    let project = Project::new(None);
    project.write("it's/shared.slint", "export component Shared { }");
    project.write("widgets.slint", "export component Widget { }");
    let main = project.write(
        "ui/main.slint",
        r#"import { Shared } from "shared.slint";
           import { Widget } from "@it's";
           export component Main inherits Window { Shared { } Widget { } }"#,
    );
    let generated = project.write("generated/app_window.py", "");
    let parent = Path::new("..");
    let include_path = parent.join("it's");
    let library_path = parent.join("widgets.slint");

    let output = Command::new(env!("CARGO_BIN_EXE_slint-compiler"))
        .current_dir(&project.root)
        .args(["-f", "python", "-I"])
        .arg(&include_path)
        .arg("-I")
        .arg(project.root.join("it's"))
        .args(["-L", "it's=widgets.slint", "-o"])
        .arg(&generated)
        .arg(&main)
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", stderr(&output));

    let code = std::fs::read_to_string(&generated).unwrap();
    let python_path =
        |path: &Path| path.display().to_string().replace('\\', r"\\").replace('\'', r"\'");
    let expected = [
        format!(
            "include_paths=['{}', os.path.join(os.path.dirname(__file__), '{}')]",
            python_path(&include_path),
            python_path(&include_path)
        ),
        format!(
            "library_paths={{'it\\'s': os.path.join(os.path.dirname(__file__), '{}')}}",
            python_path(&library_path)
        ),
    ];
    for expected in expected {
        assert!(code.contains(&expected), "{expected} not in {code}");
    }
}
