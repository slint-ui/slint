# Copyright © SixtyFPS GmbH <info@slint.dev>
# SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

import json
from pathlib import Path

import pytest
from editor_sync import wait_for_source
from inspector_interactions import edit_field
from slint_testing import AccessibleRole, PointerEventButton, keys
from source_snapshot import SourceSnapshot, replace_once
from ui_assertions import expect
from ui_driver import (
    element,
    elements,
    file_row,
    first_window,
    launch_editor,
    press_key,
    press_keys,
    query,
    select_outline_row,
)


def test_close_project_dismisses_setup(
    editor_binary: Path, editor_environment: dict[str, str], tmp_path: Path
) -> None:
    editor_environment["SLINT_NO_MUDA"] = "1"
    # Keep this folder empty. On case-insensitive file systems, the editor
    # finds fixture_project's Main.slint when it looks for main.slint.
    # Loading its preview can close the File menu before we click Close Project.
    with launch_editor(editor_binary, editor_environment, tmp_path) as editor:
        window = first_window(editor)
        setup = query(window, "Set Up Slint Project")
        expect(setup).to_be_visible()
        element(window, "File").single_click(PointerEventButton.Left)
        element(window, "Close Project").single_click(PointerEventButton.Left)
        element(window, "Startup wizard", role=AccessibleRole.Region)
        expect(setup).to_be_hidden()


@pytest.mark.parametrize("open_folder", [False, True])
def test_dismiss_setup_until_project_is_reopened(
    editor_binary: Path,
    editor_environment: dict[str, str],
    fixture_project: Path,
    open_folder: bool,
) -> None:
    manifest = fixture_project / "slint-project.json"
    manifest.unlink()
    sibling = fixture_project / "Sibling.slint"
    source = fixture_project / "Main.slint"
    if open_folder:
        source.rename(fixture_project / "App.slint")
    snapshot = SourceSnapshot.capture(fixture_project)
    with launch_editor(
        editor_binary, editor_environment, fixture_project if open_folder else source
    ) as editor:
        window = first_window(editor)
        expect(
            element(window, "Main file", role=AccessibleRole.TextInput)
        ).to_have_value("" if open_folder else "Main.slint")
        element(
            window, "Cancel", role=AccessibleRole.Button
        ).invoke_accessible_default_action()
        expect(query(window, "Set Up Slint Project")).to_be_hidden()

        file_row(window, sibling).invoke_accessible_default_action()
        select_outline_row(window, "sibling-rectangle")
        assert not elements(window, "Set Up Slint Project")

        expected = replace_once(
            sibling.read_bytes(), b"width: 220px;", b"width: 240px;"
        )
        edit_field(window, "Width", "240", AccessibleRole.TextInput)
        snapshot.wait_for_applied(expected, sibling.name)
        assert not elements(window, "Set Up Slint Project")
        assert not manifest.exists()


def test_create_project_file_from_current_preview(
    editor_binary: Path, editor_environment: dict[str, str], tmp_path: Path
) -> None:
    source = tmp_path / "ui" / "App.slint"
    source.parent.mkdir()
    source.write_text("export component App inherits Window {}")
    with launch_editor(
        editor_binary, editor_environment, source, ["--project-root", str(tmp_path)]
    ) as editor:
        window = first_window(editor)
        element(window, "Set Up Slint Project")
        element(
            window, "Create", role=AccessibleRole.Button
        ).invoke_accessible_default_action()
        expect(query(window, "Set Up Slint Project")).to_be_hidden()
        manifest = tmp_path / "slint-project.json"
        assert json.loads(manifest.read_text()) == {
            "edition": "1.20",
            "main": "ui/App.slint",
        }


def test_existing_project_skips_setup(
    editor_binary: Path, editor_environment: dict[str, str], fixture_project: Path
) -> None:
    with launch_editor(
        editor_binary, editor_environment, fixture_project / "Main.slint"
    ) as editor:
        window = first_window(editor)
        element(window, "Fixture text", role=AccessibleRole.Text)
        assert not elements(window, "Set Up Slint Project")


def test_setup_empty_folder_creates_and_previews_main_file(
    editor_binary: Path, editor_environment: dict[str, str], tmp_path: Path
) -> None:
    with launch_editor(editor_binary, editor_environment, tmp_path) as editor:
        window = first_window(editor)
        main = element(window, "Main file", role=AccessibleRole.TextInput)
        expect(main).to_have_value("main.slint")
        element(
            window, "Create", role=AccessibleRole.Button
        ).invoke_accessible_default_action()
        expect(query(window, "Set Up Slint Project")).to_be_hidden()
        source = tmp_path / "main.slint"
        contents = source.read_bytes()
        assert b"export component MainWindow inherits Window" in contents
        assert b"Hello from Slint" in contents
        wait_for_source(source, contents)
        file_row(window, source)
        manifest = json.loads((tmp_path / "slint-project.json").read_text())
        assert manifest["main"] == "main.slint"


def test_ambiguous_folder_requires_a_main_file(
    editor_binary: Path, editor_environment: dict[str, str], fixture_project: Path
) -> None:
    manifest = fixture_project / "slint-project.json"
    manifest.unlink()
    source = (fixture_project / "Main.slint").rename(fixture_project / "App.slint")
    original = source.read_bytes()
    with launch_editor(editor_binary, editor_environment, fixture_project) as editor:
        window = first_window(editor)
        main = element(window, "Main file", role=AccessibleRole.TextInput)
        expect(main).to_have_value("")
        create = element(window, "Create", role=AccessibleRole.Button)
        expect(create).to_be_enabled(False)
        main.invoke_accessible_default_action()
        press_keys(window, source.stem)
        expect(create).to_be_enabled()
        press_key(window, keys.Return)
        expect(query(window, "Set Up Slint Project")).to_be_hidden()
        element(window, "Fixture text", role=AccessibleRole.Text)
        assert json.loads(manifest.read_text())["main"] == source.name
        assert source.read_bytes() == original
