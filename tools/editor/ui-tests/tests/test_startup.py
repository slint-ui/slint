# Copyright © SixtyFPS GmbH <info@slint.dev>
# SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

# cspell:ignore zenity

import json
import shlex
import subprocess
import sys
from pathlib import Path

import pytest
import slint_testing
from ui_assertions import expect
from ui_driver import (
    element,
    elements,
    file_row,
    first_window,
    launch_editor,
    open_recent_project,
    query,
    screenshot,
    seed_recent_project,
    wait_for_recent_project,
    wait_until,
)


def project_file(main: str | None = None) -> str:
    contents = {"edition": "1.20"}
    if main is not None:
        contents["main"] = main
    return json.dumps(contents)


def test_startup_page_shows_project_actions_without_editor_panes(
    editor_binary: Path,
    editor_environment: dict[str, str],
) -> None:
    with launch_editor(editor_binary, editor_environment) as editor:
        window = first_window(editor)
        element(window, "Startup wizard", role=slint_testing.AccessibleRole.Region)
        assert not elements(window, "Editor canvas")
        assert not elements(window, "Project and elements")
        assert not elements(window, "Inspector and outline")

        create = element(
            window, "Create New Project...", role=slint_testing.AccessibleRole.Button
        )
        assert create.accessible_enabled
        open_existing = element(
            window, "Open Existing Project...", role=slint_testing.AccessibleRole.Button
        )
        assert open_existing.accessible_enabled


@pytest.mark.skipif(sys.platform != "linux", reason="Uses the Linux file dialog")
def test_create_new_project_reports_conflicts_then_writes_manifest(
    editor_binary: Path,
    editor_environment: dict[str, str],
    tmp_path: Path,
) -> None:
    project = tmp_path / "New Project"
    project.mkdir()
    main = project / "main.slint"
    # Without a session bus, the native file chooser falls back to zenity.
    editor_environment["DBUS_SESSION_BUS_ADDRESS"] = f"unix:path={tmp_path}/no-bus"
    chooser = tmp_path / "zenity"
    choose_project = f"#!/bin/sh\necho {shlex.quote(str(project))}\n"
    chooser.write_text(choose_project)
    chooser.chmod(0o755)
    editor_environment["PATH"] = f"{tmp_path}:{editor_environment['PATH']}"

    with launch_editor(editor_binary, editor_environment) as editor:
        window = first_window(editor)
        create = element(
            window, "Create New Project...", role=slint_testing.AccessibleRole.Button
        )
        for name, next_action in [
            ("main.slint", "Create New Project..."),
            ("slint-project.json", "Open Existing Project..."),
        ]:
            conflict = project / name
            conflict.write_text("existing project")
            chooser.write_text(choose_project)
            create.invoke_accessible_default_action()
            message = (
                f"“{project.name}” already contains {name}. "
                "Choose a different folder to create your project."
            )
            expect(query(window, "Couldn’t create project")).to_be_visible()
            expect(query(window, message)).to_be_visible()
            assert list(project.iterdir()) == [conflict]
            assert conflict.read_text() == "existing project"
            cancel_startup_action(window, chooser, next_action)
            expect(query(window, message)).to_be_hidden()
            conflict.unlink()

        chooser.write_text(choose_project)
        create.invoke_accessible_default_action()
        file_row(window, main)
        manifest = json.loads((project / "slint-project.json").read_text())
        assert manifest.keys() == {"edition", "main"}
        assert manifest["main"] == "main.slint"


@pytest.mark.skipif(sys.platform != "linux", reason="Uses the Linux file dialog")
@pytest.mark.parametrize(
    ("sources", "default_main"),
    [
        (["main.slint", "other.slint"], "main.slint"),
        (["only.slint"], "only.slint"),
        (["first.slint", "second.slint"], ""),
    ],
)
def test_open_folder_without_project_file_sets_up_a_project(
    editor_binary: Path,
    editor_environment: dict[str, str],
    tmp_path: Path,
    sources: list[str],
    default_main: str,
) -> None:
    folder = tmp_path / "Weather App"
    folder.mkdir()
    for source in sources:
        (folder / source).write_text("export component Main inherits Window { }\n")
    editor_environment["DBUS_SESSION_BUS_ADDRESS"] = f"unix:path={tmp_path}/no-bus"
    chooser = tmp_path / "zenity"
    chooser.write_text(f"#!/bin/sh\necho {shlex.quote(str(folder))}\n")
    chooser.chmod(0o755)
    editor_environment["PATH"] = f"{tmp_path}:{editor_environment['PATH']}"

    with launch_editor(editor_binary, editor_environment) as editor:
        window = first_window(editor)
        element(
            window, "Open Existing Project...", role=slint_testing.AccessibleRole.Button
        ).invoke_accessible_default_action()
        main_file = element(
            window, "Main file", role=slint_testing.AccessibleRole.TextInput
        )
        expect(main_file).to_have_value(default_main)
        create = element(window, "Continue", role=slint_testing.AccessibleRole.Button)
        expect(create).to_be_enabled(default_main != "")

        main_file.accessible_value = "missing.slint"
        expect(create).to_be_enabled(False)
        main_file.accessible_value = sources[-1]
        expect(create).to_be_enabled()
        element(
            window, "Project name", role=slint_testing.AccessibleRole.TextInput
        ).accessible_value = "Weather"
        create.invoke_accessible_default_action()

        file_row(window, folder / sources[-1])
        manifest = json.loads((folder / "slint-project.json").read_text())
        assert manifest["main"] == sources[-1]
        assert manifest["metadata"] == {"visual-editor": {"name": "Weather"}}


def cancel_startup_action(
    window: slint_testing.Window, chooser: Path, action: str
) -> None:
    chooser.write_text("#!/bin/sh\nexit 1\n")
    element(
        window, action, role=slint_testing.AccessibleRole.Button
    ).invoke_accessible_default_action()
    expect(query(window, "Couldn’t create project")).to_be_hidden()


# Smoke test for opening a project that imports a library through its manifest.
def test_open_project_with_manifest_library(
    editor_binary: Path,
    editor_environment: dict[str, str],
    fixture_project: Path,
) -> None:
    manifest = fixture_project / "slint-project.json"
    project_config = json.loads(manifest.read_text())
    project_config["main"] = "LibraryPreview.slint"
    project_config["library-paths"] = {"widgets": "components/Nested.slint"}
    manifest.write_text(json.dumps(project_config))
    (fixture_project / "LibraryPreview.slint").write_text(
        'import { NestedCard } from "@widgets";\n'
        "export component LibraryPreview inherits Window { NestedCard {} }\n"
    )

    with launch_editor(editor_binary, editor_environment, fixture_project) as editor:
        window = first_window(editor)
        expect(
            query(window, "Imported component", role=slint_testing.AccessibleRole.Text)
        ).to_be_visible()


@pytest.mark.skipif(sys.platform != "darwin", reason="Requires macOS Metal renderer")
def test_quit_exits_cleanly_after_loading_a_project(
    editor_binary: Path,
    editor_environment: dict[str, str],
    fixture_project: Path,
) -> None:
    editor_environment["SLINT_NO_MUDA"] = "1"
    editor_environment["RUST_BACKTRACE"] = "1"
    editor_environment["SLINT_BACKEND"] = "winit-skia"
    with launch_editor(
        editor_binary, editor_environment, fixture_project / "Main.slint"
    ) as editor:
        window = first_window(editor)
        element(window, "Fixture text", role=slint_testing.AccessibleRole.Text)
        element(window, "File").single_click(slint_testing.PointerEventButton.Left)
        element(window, "Quit").single_click(slint_testing.PointerEventButton.Left)
        assert editor.wait(timeout=10) == 0


@pytest.mark.parametrize("project_input", ["source", "directory", "manifest"])
def test_file_menu_opens_the_same_recent_project_as_the_startup_page(
    editor_binary: Path,
    editor_environment: dict[str, str],
    fixture_project: Path,
    project_input: str,
) -> None:
    editor_environment["SLINT_NO_MUDA"] = "1"
    target = project_input_path(fixture_project, project_input)
    with launch_editor(editor_binary, editor_environment, target) as editor:
        expect_fixture_project_open(first_window(editor))
        wait_for_recent_project(editor_environment, fixture_project / "Main.slint")

    with launch_editor(editor_binary, editor_environment) as editor:
        window = first_window(editor)
        expect_recent_project(window, fixture_project)
        open_recent_project(window, fixture_project.name)
        expect_sibling_navigation(window, fixture_project)


def expect_recent_project(window: slint_testing.Window, project: Path) -> None:
    row = element(window, project.name, role=slint_testing.AccessibleRole.ListItem)
    assert row.accessible_description == str(project)


def expect_sibling_navigation(window: slint_testing.Window, project: Path) -> None:
    element(window, "Fixture text", role=slint_testing.AccessibleRole.Text)
    file_row(window, project / "Sibling.slint").invoke_accessible_default_action()
    element(window, "sibling-rectangle", role=slint_testing.AccessibleRole.ListItem)


def project_input_path(project: Path, kind: str) -> Path:
    if kind == "source":
        return project / "Main.slint"
    manifest = project / "slint-project.json"
    manifest.write_text(project_file("Main.slint"))
    return manifest if kind == "manifest" else project


def expect_fixture_project_open(window: slint_testing.Window) -> None:
    assert window.size.width > 0 and window.size.height > 0
    for label, role in [
        ("Editor canvas", slint_testing.AccessibleRole.Main),
        ("Project and elements", slint_testing.AccessibleRole.Navigation),
        ("Inspector and outline", slint_testing.AccessibleRole.Complementary),
        ("Fixture text", slint_testing.AccessibleRole.Text),
        ("root-text", slint_testing.AccessibleRole.ListItem),
    ]:
        element(window, label, role=role)
    assert not elements(window, "Startup wizard")


@pytest.mark.parametrize(
    ("project_input", "manifest_contents", "error"),
    [
        ("manifest", "{", "EOF while parsing"),
        ("manifest", project_file(), "has no 'main'"),
        ("directory", None, "slint-project.json"),
        ("directory", "{", "EOF while parsing"),
        ("directory", project_file(), "has no 'main'"),
    ],
)
def test_invalid_project_input_reports_startup_error(
    editor_binary: Path,
    editor_environment: dict[str, str],
    fixture_project: Path,
    project_input: str,
    manifest_contents: str | None,
    error: str,
) -> None:
    manifest = fixture_project / "slint-project.json"
    if manifest_contents is None:
        manifest.unlink()
    else:
        manifest.write_text(manifest_contents)
    target = manifest if project_input == "manifest" else fixture_project
    result = subprocess.run(
        [str(editor_binary), str(target)],
        env=editor_environment,
        check=False,
        capture_output=True,
        text=True,
        timeout=20,
    )
    assert result.returncode != 0
    assert error in result.stderr


@pytest.mark.parametrize("root_input", ["directory", "manifest"])
def test_explicit_project_root_keeps_the_selected_source(
    editor_binary: Path,
    editor_environment: dict[str, str],
    fixture_project: Path,
    root_input: str,
) -> None:
    manifest = fixture_project / "slint-project.json"
    manifest.write_text(
        json.dumps(
            {
                "edition": "1.20",
                "main": "Sibling.slint",
                "include-paths": ["include"],
            }
        )
    )
    include = fixture_project / "include"
    include.mkdir()
    (include / "shared.slint").write_text("export component Shared { }")
    source_directory = fixture_project / "ui"
    source_directory.mkdir()
    (source_directory / "slint-project.json").write_text("{")
    main = source_directory / "Main.slint"
    main.write_text(
        'import { Shared } from "shared.slint";\n'
        'export component Main inherits Window { root-text := Text { text: "Fixture text"; } Shared {} }'
    )
    root = fixture_project if root_input == "directory" else manifest
    with launch_editor(
        editor_binary,
        editor_environment,
        main,
        ["--project-root", str(root)],
    ) as editor:
        window = first_window(editor)
        element(window, "Fixture text", role=slint_testing.AccessibleRole.Text)
        element(window, "root-text", role=slint_testing.AccessibleRole.ListItem)


def test_source_without_project_main_allows_navigation(
    editor_binary: Path,
    editor_environment: dict[str, str],
    fixture_project: Path,
) -> None:
    (fixture_project / "slint-project.json").write_text(project_file())
    with launch_editor(
        editor_binary, editor_environment, fixture_project / "Main.slint"
    ) as editor:
        window = first_window(editor)
        expect_sibling_navigation(window, fixture_project)


@pytest.mark.parametrize(
    "broken_input",
    [
        "malformed-surrounding-manifest",
        "missing-main",
        "missing-source",
        "missing-root",
    ],
)
def test_broken_project_recovers_when_repaired_on_disk(
    editor_binary: Path,
    editor_environment: dict[str, str],
    fixture_project: Path,
    broken_input: str,
) -> None:
    target = fixture_project / "Main.slint"
    if broken_input == "malformed-surrounding-manifest":
        (fixture_project / "slint-project.json").write_text("{")
    elif broken_input in ["missing-main", "missing-source"]:
        target = fixture_project / "missing.slint"
    elif broken_input == "missing-root":
        target = fixture_project / "unavailable" / "missing.slint"
    project_input = target
    if broken_input == "missing-main":
        (fixture_project / "slint-project.json").write_text(project_file(target.name))
        project_input = fixture_project
    with launch_editor(editor_binary, editor_environment, project_input) as editor:
        window = first_window(editor)
        diagnostics = element(
            window, "Preview unavailable", role=slint_testing.AccessibleRole.Region
        )
        element(
            diagnostics,
            "Toggle advanced error details",
            role=slint_testing.AccessibleRole.Button,
        ).invoke_accessible_default_action()
        wait_until(
            lambda: (
                any(
                    any(
                        error in message.accessible_label
                        for error in [
                            "EOF while parsing",
                            "No component found",
                            "File not found",
                        ]
                    )
                    for message in elements(
                        diagnostics, role=slint_testing.AccessibleRole.Text
                    )
                )
                or None
            )
        )
        assert not elements(window, "Startup wizard")
        assert not elements(window, "No component to preview")
        source = 'export component Main inherits Window { Text { text: "Repaired project"; } }'
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_text(source)
        if broken_input == "malformed-surrounding-manifest":
            (fixture_project / "slint-project.json").write_text(project_file())
        element(window, "Repaired project", role=slint_testing.AccessibleRole.Text)
        assert editor.process.poll() is None


@pytest.mark.parametrize("manifest_contents", ["{", '{"include-paths": false}'])
def test_switching_to_a_broken_project_removes_the_previous_preview(
    editor_binary: Path,
    editor_environment: dict[str, str],
    fixture_project: Path,
    manifest_contents: str,
    tmp_path: Path,
) -> None:
    editor_environment["SLINT_NO_MUDA"] = "1"
    recovery = create_broken_project(fixture_project / "Broken", manifest_contents)
    seed_recent_project(editor_environment, recovery)
    with launch_editor(
        editor_binary, editor_environment, fixture_project / "Main.slint"
    ) as editor:
        window = first_window(editor)
        element(window, "Fixture text", role=slint_testing.AccessibleRole.Text)
        open_recent_project(window, recovery.parent.name)
        expect_broken_project_open(window, recovery.parent, tmp_path)
        recovery.with_name("slint-project.json").write_text(project_file(recovery.name))
        element(window, "Recovered project", role=slint_testing.AccessibleRole.Text)


def create_broken_project(root: Path, manifest_contents: str) -> Path:
    root.mkdir()
    (root / "slint-project.json").write_text(manifest_contents)
    recovery = root / "Recovery.slint"
    recovery.write_text(
        'export component Main inherits Window { Text { text: "Recovered project"; } }'
    )
    return recovery


def expect_broken_project_open(
    window: slint_testing.Window, root: Path, tmp_path: Path
) -> None:
    element(window, "Preview unavailable", role=slint_testing.AccessibleRole.Region)
    file_row(window, root)
    screenshot(window).save(tmp_path / "switched-broken-project.png")
    assert not elements(window, "Fixture text", role=slint_testing.AccessibleRole.Text)
