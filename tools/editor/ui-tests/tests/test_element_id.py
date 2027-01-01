# Copyright © SixtyFPS GmbH <info@slint.dev>
# SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

from pathlib import Path

import pytest
import slint_testing
from canvas_interactions import center
from editor_sync import wait_for_source
from inspector_interactions import inspector_field, wait_for_field
from slint_testing import keys
from source_snapshot import SourceSnapshot, replace_once
from ui_assertions import expect
from ui_driver import (
    double_click_at,
    element,
    elements,
    first_window,
    launch_editor,
    outline_row,
    outline_rows,
    press_key,
    press_keys,
    press_shortcut,
    query,
    select_outline_row,
)

OUTLINE_SOURCE = "OutlineCases.slint"


def id_editor(window: slint_testing.Window) -> slint_testing.Element:
    return element(window, "Element id", role=slint_testing.AccessibleRole.TextInput)


def begin_id_edit(window: slint_testing.Window, row: str) -> None:
    select_outline_row(window, row)
    press_key(window, keys.F2)
    expect(id_editor(window)).to_have_value(row)
    editor = id_editor(window)
    row_element = outline_row(window, row)
    assert editor.absolute_position.x > row_element.absolute_position.x
    assert (
        editor.absolute_position.x + editor.size.width
        <= row_element.absolute_position.x + row_element.size.width
    )


@pytest.mark.parametrize(
    ("typed", "new_id"),
    [("renamed", "renamed"), ("", ""), ("my side.bar", "my-sidebar")],
    ids=("rename", "remove", "normalize"),
)
def test_edit_element_id(
    editor_binary: Path,
    editor_environment: dict[str, str],
    fixture_project: Path,
    typed: str,
    new_id: str,
) -> None:
    source_file = fixture_project / OUTLINE_SOURCE
    baseline = source_file.read_bytes()
    new_line = f"    {new_id} := Rectangle {{" if new_id else "    Rectangle {"
    expected = replace_once(
        baseline, b"    sibling-a := Rectangle {", new_line.encode()
    )
    snapshot = SourceSnapshot.capture(fixture_project)

    with launch_editor(editor_binary, editor_environment, source_file) as editor:
        wait_for_source(source_file, baseline)
        window = first_window(editor)
        begin_id_edit(window, "sibling-a")
        press_key(window, keys.Backspace)
        press_keys(window, typed)
        press_key(window, keys.Return)
        snapshot.wait_for_applied(expected, relative_path=OUTLINE_SOURCE)
        expect(query(window, "Element id")).to_be_hidden()

        edited = SourceSnapshot.capture(fixture_project)
        outline = element(
            window, "Current file outline", role=slint_testing.AccessibleRole.List
        )
        row = element(
            outline, new_id or "Rectangle", role=slint_testing.AccessibleRole.ListItem
        )
        double_click_at(window, center(row))
        expect(id_editor(window)).to_have_value(new_id)
        press_key(window, keys.Return)
        expect(query(window, "Element id")).to_be_hidden()
        edited.assert_unchanged()

        press_shortcut(window, keys.Control, "z")
        snapshot.wait_for_applied(baseline, relative_path=OUTLINE_SOURCE)


def test_rejected_element_id_edits(
    editor_binary: Path,
    editor_environment: dict[str, str],
    fixture_project: Path,
) -> None:
    source_file = fixture_project / OUTLINE_SOURCE
    snapshot = SourceSnapshot.capture(fixture_project)

    with launch_editor(editor_binary, editor_environment, source_file) as editor:
        wait_for_source(source_file, source_file.read_bytes())
        window = first_window(editor)
        for typed, commit_key in (
            ("renamed", keys.Escape),
            ("container", keys.Return),
            ("root", keys.Return),
        ):
            begin_id_edit(window, "sibling-a")
            press_keys(window, typed)
            press_key(window, commit_key)
            expect(query(window, "Element id")).to_be_hidden()
            snapshot.assert_unchanged()
            outline_row(window, "sibling-a")


def test_outline_row_shows_id_and_type(
    editor_binary: Path,
    editor_environment: dict[str, str],
    fixture_project: Path,
) -> None:
    source_file = fixture_project / OUTLINE_SOURCE

    with launch_editor(editor_binary, editor_environment, source_file) as editor:
        wait_for_source(source_file, source_file.read_bytes())
        window = first_window(editor)
        texts = elements(
            outline_row(window, "sibling-a"), role=slint_testing.AccessibleRole.Text
        )
        assert [text.accessible_label for text in texts] == [
            "sibling-a",
            ":=",
            "Rectangle",
        ]


COMPONENT_DECLARATION = b"export component OutlineCases inherits Window {"


def component_name_editor(window: slint_testing.Window) -> slint_testing.Element:
    return element(
        window, "Component name", role=slint_testing.AccessibleRole.TextInput
    )


def begin_component_rename(window: slint_testing.Window, start: str) -> None:
    root_row = select_outline_row(window, "OutlineCases")
    assert outline_rows(window)[0].accessible_label == "OutlineCases"
    if start == "f2":
        press_key(window, keys.F2)
    else:
        double_click_at(window, center(root_row))
    expect(component_name_editor(window)).to_have_value("OutlineCases")


def renamed_component(baseline: bytes, new_name: str) -> bytes:
    return replace_once(
        baseline,
        COMPONENT_DECLARATION,
        f"export component {new_name} inherits Window {{".encode(),
    )


def test_external_component_rename(
    editor_binary: Path,
    editor_environment: dict[str, str],
    fixture_project: Path,
) -> None:
    source_file = fixture_project / OUTLINE_SOURCE
    baseline = source_file.read_bytes()
    renamed = renamed_component(baseline, "Renamed")
    snapshot = SourceSnapshot.capture(fixture_project)

    with launch_editor(editor_binary, editor_environment, source_file) as editor:
        wait_for_source(source_file, baseline)
        window = first_window(editor)
        element(window, id="OutlineCases::sibling-a")
        source_file.write_bytes(renamed + b"\nbroken")
        element(window, "Stale preview", role=slint_testing.AccessibleRole.Region)
        source_file.write_bytes(renamed)
        snapshot.wait_for_applied(renamed, relative_path=OUTLINE_SOURCE)
        outline_row(window, "Renamed")
        element(window, id="Renamed::sibling-a")


@pytest.mark.parametrize(
    ("start", "new_name", "canvas_name"),
    [("f2", "Renamed", "Renamed"), ("double-click", "My_Cases", "My-Cases")],
    ids=("f2", "double-click"),
)
def test_rename_component_from_outline(
    editor_binary: Path,
    editor_environment: dict[str, str],
    fixture_project: Path,
    start: str,
    new_name: str,
    canvas_name: str,
) -> None:
    source_file = fixture_project / OUTLINE_SOURCE
    baseline = (
        source_file.read_bytes() + b"\nexport component Other inherits Window {}\n"
    )
    source_file.write_bytes(baseline)
    (fixture_project / "slint-project.json").write_text(
        '{"edition": "1.20", "main": "Main.slint"}'
    )
    main = fixture_project / "Main.slint"
    initial = b"export component Main inherits Window {}\n"
    main.write_bytes(initial)

    def importing_source(name: str) -> bytes:
        return (
            f'import {{ {name} }} from "OutlineCases.slint";\n'
            f"export component Main inherits {name} {{}}\n"
        ).encode()

    with launch_editor(
        editor_binary,
        editor_environment,
        extra_arguments=[str(source_file), "OutlineCases"],
    ) as editor:
        wait_for_source(source_file, baseline)
        window = first_window(editor)
        wait_for_source(main, initial)
        main.write_bytes(importing_source("OutlineCases"))
        wait_for_source(main, importing_source("OutlineCases"))
        begin_component_rename(window, start)
        press_key(window, keys.Backspace)
        press_keys(window, new_name)
        press_key(window, keys.Return)
        wait_for_source(source_file, renamed_component(baseline, new_name))
        assert main.read_bytes() == importing_source(new_name)
        expect(query(window, "Component name")).to_be_hidden()
        outline_row(window, new_name)
        element(window, id=f"{canvas_name}::sibling-a")


def test_rejected_component_names(
    editor_binary: Path,
    editor_environment: dict[str, str],
    fixture_project: Path,
) -> None:
    source_file = fixture_project / OUTLINE_SOURCE
    snapshot = SourceSnapshot.capture(fixture_project)

    with launch_editor(editor_binary, editor_environment, source_file) as editor:
        wait_for_source(source_file, source_file.read_bytes())
        window = first_window(editor)
        for typed, commit_key in (
            ("Renamed", keys.Escape),
            ("", keys.Return),
            ("Rectangle", keys.Return),
        ):
            begin_component_rename(window, "f2")
            press_key(window, keys.Backspace)
            press_keys(window, typed)
            press_key(window, commit_key)
            expect(query(window, "Component name")).to_be_hidden()
            snapshot.assert_unchanged()
            outline_row(window, "OutlineCases")
            element(window, id="OutlineCases::sibling-a")


def test_inspector_renames_component(
    editor_binary: Path,
    editor_environment: dict[str, str],
    fixture_project: Path,
) -> None:
    source_file = fixture_project / OUTLINE_SOURCE
    baseline = source_file.read_bytes()
    snapshot = SourceSnapshot.capture(fixture_project)
    role = slint_testing.AccessibleRole.TextInput

    with launch_editor(editor_binary, editor_environment, source_file) as editor:
        wait_for_source(source_file, baseline)
        window = first_window(editor)
        select_outline_row(window, "OutlineCases")
        wait_for_field(window, "Component Name", "OutlineCases", role)
        inspector_field(
            window, "Component Name", role
        ).invoke_accessible_default_action()
        press_keys(window, "Renamed")
        press_key(window, keys.Return)
        snapshot.wait_for_applied(
            renamed_component(baseline, "Renamed"), relative_path=OUTLINE_SOURCE
        )
        wait_for_field(window, "Component Name", "Renamed", role)
        outline_row(window, "Renamed")
        element(window, id="Renamed::sibling-a")


@pytest.mark.parametrize(
    ("typed", "shown", "new_id"),
    [("renamed", "renamed", "renamed"), ("my side.bar", "my-sidebar", "my-sidebar")],
    ids=("rename", "normalize"),
)
def test_inspector_name_edits_element_id(
    editor_binary: Path,
    editor_environment: dict[str, str],
    fixture_project: Path,
    typed: str,
    shown: str,
    new_id: str,
) -> None:
    source_file = fixture_project / OUTLINE_SOURCE
    baseline = source_file.read_bytes()
    expected = replace_once(
        baseline,
        b"    sibling-a := Rectangle {",
        f"    {new_id} := Rectangle {{".encode(),
    )
    snapshot = SourceSnapshot.capture(fixture_project)
    role = slint_testing.AccessibleRole.TextInput

    with launch_editor(editor_binary, editor_environment, source_file) as editor:
        wait_for_source(source_file, baseline)
        window = first_window(editor)
        select_outline_row(window, "sibling-a")
        wait_for_field(window, "Name", "sibling-a", role)
        inspector_field(window, "Name", role).invoke_accessible_default_action()
        press_keys(window, typed)
        expect(inspector_field(window, "Name", role)).to_have_value(shown)
        press_key(window, keys.Return)
        snapshot.wait_for_applied(expected, relative_path=OUTLINE_SOURCE)
        wait_for_field(window, "Name", new_id, role)
        outline_row(window, new_id)


def test_inspector_name_reverts_rejected_id(
    editor_binary: Path,
    editor_environment: dict[str, str],
    fixture_project: Path,
) -> None:
    source_file = fixture_project / OUTLINE_SOURCE
    snapshot = SourceSnapshot.capture(fixture_project)
    role = slint_testing.AccessibleRole.TextInput

    with launch_editor(editor_binary, editor_environment, source_file) as editor:
        wait_for_source(source_file, source_file.read_bytes())
        window = first_window(editor)
        select_outline_row(window, "sibling-a")
        wait_for_field(window, "Name", "sibling-a", role)
        inspector_field(window, "Name", role).invoke_accessible_default_action()
        press_keys(window, "container")
        press_key(window, keys.Return)
        wait_for_field(window, "Name", "sibling-a", role)
        snapshot.assert_unchanged()
