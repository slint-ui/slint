# Copyright © SixtyFPS GmbH <info@slint.dev>
# SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

import json
from pathlib import Path

import pytest
import slint_testing
from editor_sync import wait_for_source
from slint_testing import keys
from source_snapshot import SourceSnapshot
from ui_assertions import expect
from ui_driver import (
    element,
    first_window,
    launch_editor,
    press_keys,
    press_shortcut,
    query,
)


@pytest.fixture
def display_source(tmp_path: Path) -> Path:
    source = tmp_path / "Main.slint"
    source.write_text(
        "export component Main inherits Window { background: #47a87b; }\n"
    )
    return source


@pytest.fixture
def display_project(display_source: Path) -> Path:
    display_source.with_name("slint-project.json").write_text(
        json.dumps(
            {
                "edition": "1.20",
                "main": "Main.slint",
                "metadata": {
                    "visual-editor": {
                        "canvas-presets": [
                            {"width": 320, "height": 240},
                            {"width": 1024, "height": 600},
                        ]
                    }
                },
            }
        )
    )
    return display_source


def open_displays(window: slint_testing.Window) -> None:
    element(
        window, "Preview display", role=slint_testing.AccessibleRole.Combobox
    ).invoke_accessible_expand_action()


def click_button(
    scope: slint_testing.Window | slint_testing.Element, label: str
) -> None:
    element(scope, label, role=slint_testing.AccessibleRole.Button).single_click(
        slint_testing.PointerEventButton.Left
    )


def display_section(window: slint_testing.Window, label: str) -> slint_testing.Element:
    return element(window, label, role=slint_testing.AccessibleRole.Groupbox)


def choose_display(window: slint_testing.Window, section: str, name: str) -> None:
    open_displays(window)
    click_button(display_section(window, section), name)


def fill_field(window: slint_testing.Window, label: str, value: str) -> None:
    field = element(window, label, role=slint_testing.AccessibleRole.TextInput)
    field.single_click(slint_testing.PointerEventButton.Left)
    press_shortcut(window, keys.Control, "a")
    press_keys(window, value)
    expect(field).to_have_value(value)


def expect_canvas_size(window: slint_testing.Window, width: int, height: int) -> None:
    artboard = element(window, "Artboard", role=slint_testing.AccessibleRole.Region)
    expect.poll(lambda: (artboard.size.width, artboard.size.height)).to_equal(
        (width, height)
    )


def project_displays(source: Path) -> list[dict]:
    manifest = json.loads(source.with_name("slint-project.json").read_text())
    return manifest["metadata"]["visual-editor"]["canvas-presets"]


def test_personal_desktop_without_project_file_has_fixed_orientation(
    editor_binary: Path, editor_environment: dict[str, str], display_source: Path
) -> None:
    with launch_editor(editor_binary, editor_environment, display_source) as editor:
        wait_for_source(display_source, display_source.read_bytes())
        window = first_window(editor)
        expect_canvas_size(window, 1280, 720)
        open_displays(window)
        expect(element(window, "Add project display")).to_be_enabled(False)
        click_button(display_section(window, "Personal displays"), "Desktop")
        assert not display_source.with_name("slint-project.json").exists()
        expect_canvas_size(window, 1280, 720)
        for label in ["Portrait", "Landscape"]:
            button = element(window, label, role=slint_testing.AccessibleRole.Button)
            expect(button).to_be_enabled(False)
            assert button.accessible_description == "Not supported for Desktop"
            button.single_click(slint_testing.PointerEventButton.Left)
            expect_canvas_size(window, 1280, 720)


def test_mobile_rotation_does_not_change_project_files(
    editor_binary: Path, editor_environment: dict[str, str], display_project: Path
) -> None:
    snapshot = SourceSnapshot.capture(display_project.parent)
    project_file = display_project.with_name("slint-project.json")
    manifest = project_file.read_bytes()
    with launch_editor(editor_binary, editor_environment, display_project) as editor:
        wait_for_source(display_project, display_project.read_bytes())
        window = first_window(editor)
        choose_display(window, "Personal displays", "Mobile")
        for label, width, height in [("Landscape", 844, 390), ("Portrait", 390, 844)]:
            button = element(window, label, role=slint_testing.AccessibleRole.Button)
            expect(button).to_be_enabled()
            button.single_click(slint_testing.PointerEventButton.Left)
            expect_canvas_size(window, width, height)
        snapshot.assert_unchanged()
        assert project_file.read_bytes() == manifest
    with launch_editor(editor_binary, editor_environment, display_project) as editor:
        wait_for_source(display_project, display_project.read_bytes())
        expect_canvas_size(first_window(editor), 390, 844)


def test_project_size_restores_shared_dimensions(
    editor_binary: Path, editor_environment: dict[str, str], display_project: Path
) -> None:
    with launch_editor(editor_binary, editor_environment, display_project) as editor:
        wait_for_source(display_project, display_project.read_bytes())
        window = first_window(editor)
        expect_canvas_size(window, 320, 240)
        choose_display(window, "Personal displays", "Tablet")
        expect_canvas_size(window, 768, 1024)
        choose_display(window, "Project displays", "1024 × 600")
        expect_canvas_size(window, 1024, 600)
        choose_display(window, "Project displays", "320 × 240")
        expect_canvas_size(window, 320, 240)


def test_custom_displays_can_be_added_edited_and_deleted_independently(
    editor_binary: Path, editor_environment: dict[str, str], display_project: Path
) -> None:
    with launch_editor(editor_binary, editor_environment, display_project) as editor:
        wait_for_source(display_project, display_project.read_bytes())
        window = first_window(editor)
        open_displays(window)
        for scope, name, width, height in [
            ("project", "Operator panel", 640, 360),
            ("personal", "Wall panel", 800, 480),
        ]:
            click_button(window, f"Add {scope} display")
            fill_field(window, "Name", f"{name} draft")
            fill_field(window, "Width (px)", str(width))
            fill_field(window, "Height (px)", str(height))
            expect_canvas_size(window, width, height)
            click_button(window, "Add display")
            wait_for_source(display_project, display_project.read_bytes())
            expect_canvas_size(window, width, height)
            section = display_section(window, f"{scope.title()} displays")
            click_button(section, f"Edit {name} draft")
            fill_field(window, "Name", name)
            click_button(window, "Save")
            wait_for_source(display_project, display_project.read_bytes())
            expect(
                query(section, name, role=slint_testing.AccessibleRole.Button)
            ).to_be_visible()

        expect.poll(lambda: project_displays(display_project)[-1]).to_equal(
            {"name": "Operator panel", "width": 640, "height": 360, "rotatable": False}
        )
    with launch_editor(editor_binary, editor_environment, display_project) as editor:
        wait_for_source(display_project, display_project.read_bytes())
        window = first_window(editor)
        expect_canvas_size(window, 800, 480)
        open_displays(window)
        click_button(display_section(window, "Project displays"), "Edit Operator panel")
        expect_canvas_size(window, 640, 360)
        expect(element(window, "Preview display")).to_have_value("Wall panel")
        click_button(window, "Cancel")
        expect_canvas_size(window, 800, 480)
        click_button(display_section(window, "Personal displays"), "Edit Wall panel")
        expect(
            element(window, "Name", role=slint_testing.AccessibleRole.TextInput)
        ).to_have_value("Wall panel")
        fill_field(window, "Name", "Desk panel")
        for value, preview_width in [("960", 960), ("0", 960), ("976", 976)]:
            fill_field(window, "Width (px)", value)
            expect_canvas_size(window, preview_width, 480)
        click_button(window, "Save")
        expect_canvas_size(window, 976, 480)
        click_button(display_section(window, "Personal displays"), "Edit Desk panel")
        click_button(window, "Delete")
        expect(query(window, "Desk panel")).to_be_hidden()
        expect(
            query(
                display_section(window, "Project displays"),
                "Operator panel",
                role=slint_testing.AccessibleRole.Button,
            )
        ).to_be_visible()
        expect_canvas_size(window, 320, 240)
        personal = display_section(window, "Personal displays")
        for name in ["Desktop", "Mobile"]:
            click_button(personal, f"Edit {name}")
            click_button(window, "Delete")
        click_button(personal, "Edit Tablet")
        delete = element(window, "Delete", role=slint_testing.AccessibleRole.Button)
        expect(delete).to_be_enabled(False)
        assert (
            delete.accessible_description == "Cannot delete the last personal display"
        )
        delete.single_click(slint_testing.PointerEventButton.Left)
        click_button(window, "Cancel")
        click_button(display_section(window, "Project displays"), "320 × 240")

        open_displays(window)
        for remaining, name in [
            (2, "Operator panel"),
            (1, "1024 × 600"),
            (0, "320 × 240"),
        ]:
            click_button(display_section(window, "Project displays"), f"Edit {name}")
            click_button(window, "Delete")
            expect.poll(lambda: len(project_displays(display_project))).to_equal(
                remaining
            )
            wait_for_source(display_project, display_project.read_bytes())
        expect(element(window, "Preview display")).to_have_value("Tablet")
        expect_canvas_size(window, 768, 1024)
