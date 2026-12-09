# Copyright © SixtyFPS GmbH <info@slint.dev>
# SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

import json
from contextlib import contextmanager
from pathlib import Path

import pytest
import slint_testing
from canvas_interactions import center
from editor_sync import wait_for_source
from slint_testing import AccessibleRole, Element, PointerEventButton, Window, keys
from source_snapshot import SourceSnapshot
from ui_assertions import expect
from ui_driver import (
    editor_settings_file,
    element,
    elements,
    first_window,
    launch_editor,
    open_recent_project,
    press_key,
    press_keys,
    press_shortcut,
    query,
    seed_recent_project,
    write_editor_settings,
)

PROJECT = "project"
PERSONAL = "personal"
DEFAULT_NAMES = ["Desktop", "Mobile", "Tablet"]
CUSTOM_SIZES = [
    ("Wide", 960, 320),
    ("Square", 400, 400),
    ("Tall", 240, 720),
    ("Panel", 640, 480),
    ("Pocket", 300, 500),
]


@pytest.fixture
def open_project(editor_binary: Path, editor_environment: dict[str, str]):
    @contextmanager
    def open_window(source: Path):
        with launch_editor(editor_binary, editor_environment, source) as editor:
            wait_for_source(source, source.read_bytes())
            yield first_window(editor)

    return open_window


@pytest.fixture
def display_source(tmp_path: Path) -> Path:
    source = tmp_path / "Main.slint"
    source.write_text(
        "export component Main inherits Window { background: #47a87b; }\n"
    )
    return source


@pytest.fixture
def display_project(display_source: Path) -> Path:
    write_project_displays(display_source, (320, 240), (1024, 600))
    return display_source


def write_project_displays(source: Path, *sizes: tuple[int, int]) -> None:
    displays = [{"width": width, "height": height} for width, height in sizes]
    metadata = {"visual-editor": {"canvas-presets": displays}}
    manifest = {"edition": "1.20", "main": source.name, "metadata": metadata}
    source.with_name("slint-project.json").write_text(json.dumps(manifest))


def open_displays(window: Window) -> None:
    element(
        window, "Preview display", role=AccessibleRole.Combobox
    ).invoke_accessible_expand_action()


def click_button(scope: Window | Element, label: str) -> None:
    element(scope, label, role=AccessibleRole.Button).single_click(
        PointerEventButton.Left
    )


def display_section(window: Window, section: str) -> Element:
    return element(window, f"{section.title()} displays", role=AccessibleRole.Groupbox)


def expect_display_names(window: Window, section: str, names: list[str]) -> None:
    rows = element(display_section(window, section), id="DisplaySection::list")
    expect.poll(
        lambda: [
            button.accessible_label
            for button in elements(rows, id="DeviceAction::button")
        ]
    ).to_equal(names)


def expect_icon_ratio(section: Element, name: str, ratio: float) -> None:
    row = element(section, name, role=AccessibleRole.Button)
    icon = element(row, id="DisplayRow::custom-icon")
    assert icon.size.width / icon.size.height == pytest.approx(ratio)


def select_display(window: Window, section: str, name: str) -> None:
    row = element(display_section(window, section), name, role=AccessibleRole.Button)
    row.invoke_accessible_default_action()


def fill_field(window: Window, label: str, value: str) -> None:
    field = element(window, label, role=AccessibleRole.TextInput)
    field.single_click(PointerEventButton.Left)
    press_shortcut(window, keys.Control, "a")
    if value:
        press_keys(window, value)
    else:
        press_key(window, keys.Backspace)
    expect(field).to_have_value(value)


def expect_canvas_size(window: Window, width: int, height: int) -> None:
    artboard = element(window, "Artboard", role=AccessibleRole.Region)
    expect.poll(lambda: (artboard.size.width, artboard.size.height)).to_equal(
        (width, height)
    )


def project_displays(source: Path) -> list[dict]:
    manifest = json.loads(source.with_name("slint-project.json").read_text())
    return manifest["metadata"]["visual-editor"]["canvas-presets"]


def test_personal_desktop_without_project_file_has_fixed_orientation(
    open_project, editor_environment: dict[str, str], display_source: Path
) -> None:
    write_editor_settings(editor_environment, personal_displays=[])
    with open_project(display_source) as window:
        expect_canvas_size(window, 1280, 720)
        open_displays(window)
        expect_display_names(window, PERSONAL, DEFAULT_NAMES)
        expect(element(window, "Add project display")).to_be_enabled(False)
        select_display(window, PERSONAL, "Desktop")
        assert not display_source.with_name("slint-project.json").exists()
        expect_canvas_size(window, 1280, 720)
        for label in ["Portrait", "Landscape"]:
            button = element(window, label, role=AccessibleRole.Button)
            expect(button).to_be_enabled(False)
            assert button.accessible_description == "Not supported for Desktop"
            button.single_click(PointerEventButton.Left)
            expect_canvas_size(window, 1280, 720)


def test_color_scheme_changes_canvas_without_changing_files(
    open_project, tmp_path: Path
) -> None:
    source = tmp_path / "Main.slint"
    source.write_text(
        'import { Palette } from "std-widgets.slint";\n'
        "export component Main inherits Window {\n"
        "    Text {\n"
        '        text: "Canvas scheme";\n'
        '        accessible-value: Palette.color-scheme == ColorScheme.dark ? "Dark" : "Light";\n'
        "    }\n"
        "}\n"
    )
    snapshot = SourceSnapshot.capture(source.parent)
    with open_project(source) as window:
        canvas = element(window, "Canvas scheme", role=AccessibleRole.Text)
        initial = canvas.accessible_value
        expect(element(window, initial, role=AccessibleRole.Button)).to_be_checked()
        for label, other in [("Dark", "Light"), ("Light", "Dark")]:
            button = element(window, label, role=AccessibleRole.Button)
            expect(button).to_be_enabled()
            button.single_click(PointerEventButton.Left)
            expect(canvas).to_have_value(label)
            expect(button).to_be_checked()
            expect(element(window, other, role=AccessibleRole.Button)).to_be_checked(
                False
            )
        snapshot.assert_unchanged()


def test_mobile_rotation_does_not_change_project_files(
    open_project, display_project: Path
) -> None:
    snapshot = SourceSnapshot.capture(display_project.parent)
    project_file = display_project.with_name("slint-project.json")
    manifest = project_file.read_bytes()
    with open_project(display_project) as window:
        open_displays(window)
        select_display(window, PERSONAL, "Mobile")
        for label, width, height in [("Landscape", 844, 390), ("Portrait", 390, 844)]:
            button = element(window, label, role=AccessibleRole.Button)
            expect(button).to_be_enabled()
            button.single_click(PointerEventButton.Left)
            expect_canvas_size(window, width, height)
        snapshot.assert_unchanged()
        assert project_file.read_bytes() == manifest
    with open_project(display_project) as window:
        expect_canvas_size(window, 390, 844)


def test_project_size_restores_shared_dimensions(
    open_project, editor_environment: dict[str, str], display_project: Path
) -> None:
    write_editor_settings(
        editor_environment,
        personal_displays=[display_data(*size) for size in CUSTOM_SIZES],
    )
    with open_project(display_project) as window:
        expect_canvas_size(window, 320, 240)
        selector = open_displays_with_keyboard(window)
        expect_display_names(
            window, PERSONAL, [name for name, _, _ in CUSTOM_SIZES[:4]]
        )
        project = display_section(window, PROJECT)
        expect(
            element(project, "320 × 240", role=AccessibleRole.Button)
        ).to_be_selected()
        expect(
            element(project, "1024 × 600", role=AccessibleRole.Button)
        ).to_be_selected(False)
        personal = display_section(window, PERSONAL)
        for name, width, height in CUSTOM_SIZES[:3]:
            expect_icon_ratio(personal, name, width / height)
        scroll_to_display(window, selector, personal, "Pocket")
        click_button(personal, "Pocket")
        expect_canvas_size(window, 300, 500)
        for width, height in [(1024, 600), (320, 240)]:
            open_displays(window)
            select_display(window, PROJECT, f"{width} × {height}")
            expect_canvas_size(window, width, height)


def display_data(name: str, width: int, height: int) -> dict:
    return {"name": name, "width": width, "height": height, "rotatable": False}


def open_displays_with_keyboard(window: Window) -> Element:
    selector = element(window, "Preview display", role=AccessibleRole.Combobox)
    selector.single_click(PointerEventButton.Left)
    press_key(window, keys.Escape)
    expect(query(window, "Add personal display")).to_be_hidden()
    press_key(window, keys.DownArrow)
    return selector


def scroll_to_display(
    window: Window, selector: Element, section: Element, name: str
) -> None:
    viewport = element(section, id="DisplaySection::list")
    row = query(section, name, role=AccessibleRole.Button)
    expect(row).to_be_hidden()
    # Popup children report popup-local coordinates. Wheel events use window coordinates.
    point = slint_testing.LogicalPosition(
        x=center(selector).x,
        y=selector.absolute_position.y + selector.size.height + center(viewport).y,
    )
    window.dispatch_event(
        slint_testing.PointerScrolledEvent(point, delta_x=0, delta_y=-200)
    )
    expect(row).to_be_visible()


def test_custom_displays_can_be_added_edited_and_deleted_independently(
    open_project, editor_environment: dict[str, str], display_project: Path
) -> None:
    settings = editor_settings_file(editor_environment)
    with open_project(display_project) as window:
        open_displays(window)
        add_and_rename_display(window, PROJECT, "Operator panel", 640, 360)
        add_and_rename_display(window, PERSONAL, "Wall panel", 800, 480)
        expect.poll(lambda: project_displays(display_project)[-1]).to_equal(
            display_data("Operator panel", 640, 360)
        )
        expect.poll(settings.is_file).to_equal(True)
        expect.poll(
            lambda: json.loads(settings.read_text())["personal_displays"][-1]
        ).to_equal(display_data("Wall panel", 800, 480))

    with open_project(display_project) as window:
        expect_canvas_size(window, 800, 480)
        open_displays(window)
        resize_wall_panel_with_invalid_inputs(window)
        delete_personal_display_and_check_project(window)
        delete_all_but_last_personal_display(window)
        delete_all_project_displays(window, display_project)
        expect(element(window, "Preview display")).to_have_value("Tablet")
        expect_canvas_size(window, 768, 1024)


def add_display(
    window: Window, section: str, name: str, width: int, height: int
) -> None:
    click_button(window, f"Add {section} display")
    fill_field(window, "Name", name)
    fill_field(window, "Width (px)", str(width))
    fill_field(window, "Height (px)", str(height))
    expect_canvas_size(window, width, height)
    click_button(window, "Add display")
    expect_canvas_size(window, width, height)


def edit_display(window: Window, section: str, name: str) -> None:
    click_button(display_section(window, section), f"Edit {name}")


def delete_display(window: Window, section: str, name: str) -> None:
    edit_display(window, section, name)
    click_button(window, "Delete")


def add_and_rename_display(
    window: Window, section: str, name: str, width: int, height: int
) -> None:
    draft = f"{name} draft"
    add_display(window, section, draft, width, height)
    edit_display(window, section, draft)
    fill_field(window, "Name", name)
    click_button(window, "Save")
    rows = display_section(window, section)
    expect(query(rows, name, role=AccessibleRole.Button)).to_be_visible()


def resize_wall_panel_with_invalid_inputs(window: Window) -> None:
    edit_display(window, PERSONAL, "Wall panel")
    expect(element(window, "Name", role=AccessibleRole.TextInput)).to_have_value(
        "Wall panel"
    )
    fill_field(window, "Name", "Desk panel")
    fill_field(window, "Height (px)", "")
    expect(element(window, "Save", role=AccessibleRole.Button)).to_be_enabled(False)
    expect_canvas_size(window, 800, 480)
    fill_field(window, "Height (px)", "480")
    for value, preview_width in [("960", 960), ("0", 960), ("976", 976)]:
        fill_field(window, "Width (px)", value)
        expect_canvas_size(window, preview_width, 480)
    click_button(window, "Save")
    expect_canvas_size(window, 976, 480)


def delete_personal_display_and_check_project(window: Window) -> None:
    delete_display(window, PERSONAL, "Desk panel")
    expect(query(window, "Desk panel")).to_be_hidden()
    expect_display_names(window, PROJECT, ["320 × 240", "1024 × 600", "Operator panel"])
    expect_canvas_size(window, 320, 240)


def delete_all_but_last_personal_display(window: Window) -> None:
    for name in ["Desktop", "Mobile"]:
        delete_display(window, PERSONAL, name)
    edit_display(window, PERSONAL, "Tablet")
    delete = element(window, "Delete", role=AccessibleRole.Button)
    expect(delete).to_be_enabled(False)
    assert delete.accessible_description == "Cannot delete the last personal display"
    delete.single_click(PointerEventButton.Left)
    click_button(window, "Cancel")


def delete_all_project_displays(window: Window, source: Path) -> None:
    select_display(window, PROJECT, "320 × 240")
    open_displays(window)
    for remaining, name in [(2, "Operator panel"), (1, "1024 × 600"), (0, "320 × 240")]:
        delete_display(window, PROJECT, name)
        expect.poll(lambda: len(project_displays(source))).to_equal(remaining)
        wait_for_source(source, source.read_bytes())


def test_switch_projects_after_deleting_displays(
    open_project, editor_environment: dict[str, str], tmp_path: Path
) -> None:
    first = create_display_project(tmp_path / "First", [400, 600])
    second = create_display_project(tmp_path / "Second", [900])
    editor_environment["SLINT_NO_MUDA"] = "1"
    seed_recent_project(editor_environment, second)
    personal = [*DEFAULT_NAMES, "Shared panel"]
    with open_project(first) as window:
        open_displays(window)
        add_display(window, PERSONAL, "Shared panel", 720, 300)
        select_display(window, PROJECT, "600 × 300")
        switch_and_check(window, second, [900], personal, "900 × 300", 900)
        select_display(window, PERSONAL, "Shared panel")
        switch_and_check(window, first, [400, 600], personal, "600 × 300", 600)
        delete_display(window, PERSONAL, "Desktop")
        personal.remove("Desktop")
        press_key(window, keys.Escape)
        switch_and_check(window, second, [900], personal, "Shared panel", 720)
        write_project_displays(first, (400, 300))
        press_key(window, keys.Escape)
        switch_and_check(window, first, [400], personal, "400 × 300", 400)


def create_display_project(root: Path, widths: list[int]) -> Path:
    root.mkdir()
    source = root / "Main.slint"
    source.write_text("export component Main inherits Window {}")
    write_project_displays(source, *((width, 300) for width in widths))
    return source


def switch_and_check(
    window: Window,
    source: Path,
    widths: list[int],
    personal_names: list[str],
    selected: str,
    width: int,
) -> None:
    open_recent_project(window, source.parent.name)
    wait_for_source(source, source.read_bytes())
    expect(element(window, "Preview display")).to_have_value(selected)
    expect_canvas_size(window, width, 300)
    open_displays(window)
    expect_display_names(window, PROJECT, [f"{width} × 300" for width in widths])
    expect_display_names(window, PERSONAL, personal_names)


def test_discard_display_form_edits(
    open_project, editor_environment: dict[str, str], display_project: Path
) -> None:
    manifest = display_project.with_name("slint-project.json")
    original = manifest.read_bytes()
    with open_project(display_project) as window:
        open_displays(window)
        cancel_project_resize(window)
        assert manifest.read_bytes() == original
        dismiss_personal_draft_after_project_reload(
            window, display_project, editor_settings_file(editor_environment)
        )
        remove_project_display_while_editing(window, display_project)


def cancel_project_resize(window: Window) -> None:
    edit_display(window, PROJECT, "1024 × 600")
    expect_canvas_size(window, 1024, 600)
    fill_field(window, "Width (px)", "750")
    expect_canvas_size(window, 750, 600)
    expect(element(window, "Preview display")).to_have_value("320 × 240")
    click_button(window, "Cancel")
    expect_canvas_size(window, 320, 240)


def reload_project_displays(source: Path, *sizes: tuple[int, int]) -> None:
    write_project_displays(source, *sizes)
    manifest = source.with_name("slint-project.json")
    wait_for_source(manifest, manifest.read_bytes())


def dismiss_personal_draft_after_project_reload(
    window: Window, source: Path, settings: Path
) -> None:
    expect.poll(settings.is_file).to_equal(True)
    personal = json.loads(settings.read_text())["personal_displays"]
    click_button(window, "Add personal display")
    fill_field(window, "Name", "Unsaved")
    fill_field(window, "Height (px)", "450")
    expect_canvas_size(window, 600, 450)
    reload_project_displays(source, (320, 240), (900, 600))
    expect(element(window, "Name", role=AccessibleRole.TextInput)).to_have_value(
        "Unsaved"
    )
    expect_canvas_size(window, 600, 450)
    element(window, "Editor canvas", role=AccessibleRole.Main).single_click(
        PointerEventButton.Left
    )
    expect_canvas_size(window, 320, 240)
    expect(query(window, "Name", role=AccessibleRole.TextInput)).to_be_hidden()
    open_displays(window)
    expect_display_names(window, PERSONAL, [row["name"] for row in personal])
    assert json.loads(settings.read_text())["personal_displays"] == personal


def remove_project_display_while_editing(window: Window, source: Path) -> None:
    edit_display(window, PROJECT, "900 × 600")
    fill_field(window, "Height (px)", "500")
    expect_canvas_size(window, 900, 500)
    reload_project_displays(source, (320, 240))
    expect_display_names(window, PROJECT, ["320 × 240"])
    expect_canvas_size(window, 320, 240)
    assert project_displays(source) == [{"width": 320, "height": 240}]
