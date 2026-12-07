# Copyright © SixtyFPS GmbH <info@slint.dev>
# SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

from pathlib import Path

import pytest
import slint_testing
from canvas_interactions import fixture_element, hover_rectangle
from editor_sync import wait_for_source
from slint_testing import keys
from source_snapshot import SourceSnapshot, deletion_golden
from ui_driver import (
    element,
    first_window,
    launch_editor,
    press_shortcut,
    select_fixture_element,
)

SHORTCUTS = {"Cut": "x", "Copy": "c", "Paste": "v"}
TRIGGERS = ["shortcut", "menu"]


def trigger(window: slint_testing.Window, action: str, via: str) -> None:
    if via == "shortcut":
        press_shortcut(window, keys.Control, SHORTCUTS[action])
    else:
        element(window, "Edit").single_click(slint_testing.PointerEventButton.Left)
        element(window, action).single_click(slint_testing.PointerEventButton.Left)


def element_block(source: bytes, start: bytes) -> bytes:
    begin = source.index(start)
    return source[begin : source.index(b"\n    }\n", begin) + len(b"\n    }")]


@pytest.mark.parametrize("via", TRIGGERS)
def test_copy_paste_selected_element_inserts_copy_with_unique_id(
    editor_binary: Path,
    editor_environment: dict[str, str],
    fixture_project: Path,
    via: str,
) -> None:
    if via == "menu":
        editor_environment["SLINT_NO_MUDA"] = "1"
    snapshot = SourceSnapshot.capture(fixture_project)
    source_file = fixture_project / "Main.slint"
    source = source_file.read_bytes()
    rectangle = element_block(source, b"root-rectangle := ")
    expected = source.replace(
        rectangle,
        rectangle
        + b"\n    "
        + rectangle.replace(b"root-rectangle", b"root-rectangle-2", 1),
        1,
    )
    with launch_editor(editor_binary, editor_environment, source_file) as editor:
        window = first_window(editor)
        wait_for_source(source_file, source)
        select_fixture_element(window, "Rectangle")
        trigger(window, "Copy", via)
        trigger(window, "Paste", via)
        snapshot.wait_for_applied(expected)
        element(window, "root-rectangle-2", role=slint_testing.AccessibleRole.ListItem)


@pytest.mark.parametrize("via", TRIGGERS)
def test_cut_paste_moves_element_after_selection(
    editor_binary: Path,
    editor_environment: dict[str, str],
    fixture_project: Path,
    via: str,
) -> None:
    if via == "menu":
        editor_environment["SLINT_NO_MUDA"] = "1"
    snapshot = SourceSnapshot.capture(fixture_project)
    source_file = fixture_project / "Main.slint"
    source = source_file.read_bytes()
    rectangle = element_block(source, b"root-rectangle := ")
    after_cut = deletion_golden("Rectangle")
    image = element_block(after_cut, b"root-image := ")
    expected = after_cut.replace(image, image + b"\n    " + rectangle, 1)
    with launch_editor(editor_binary, editor_environment, source_file) as editor:
        window = first_window(editor)
        wait_for_source(source_file, source)
        select_fixture_element(window, "Rectangle")
        trigger(window, "Cut", via)
        snapshot.wait_for_applied(after_cut)
        select_fixture_element(window, "Image")
        trigger(window, "Paste", via)
        snapshot.wait_for_applied(expected)


def test_paste_with_empty_clipboard_does_not_edit_source(
    editor_binary: Path,
    editor_environment: dict[str, str],
    fixture_project: Path,
) -> None:
    snapshot = SourceSnapshot.capture(fixture_project)
    source_file = fixture_project / "Main.slint"
    with launch_editor(editor_binary, editor_environment, source_file) as editor:
        window = first_window(editor)
        wait_for_source(source_file, source_file.read_bytes())
        select_fixture_element(window, "Text")
        press_shortcut(window, keys.Control, "v")
        element(window, "Selected Text", role=slint_testing.AccessibleRole.Region)
        snapshot.assert_unchanged()


def test_paste_inserts_element_at_pointer(
    editor_binary: Path,
    editor_environment: dict[str, str],
    fixture_project: Path,
) -> None:
    snapshot = SourceSnapshot.capture(fixture_project)
    source_file = fixture_project / "Main.slint"
    source = source_file.read_bytes()
    rectangle = element_block(source, b"root-rectangle := ")
    copy = (
        rectangle.replace(b"root-rectangle", b"root-rectangle-2", 1)
        .replace(b"x: 40px;", b"x: 300px;", 1)
        .replace(b"y: 40px;", b"y: 420px;", 1)
    )
    nested = element_block(source, b"NestedCard {")
    expected = source.replace(nested, nested + b"\n    " + copy, 1)
    with launch_editor(editor_binary, editor_environment, source_file) as editor:
        window = first_window(editor)
        wait_for_source(source_file, source)
        select_fixture_element(window, "Rectangle")
        press_shortcut(window, keys.Control, "c")
        origin = fixture_element(window, "Rectangle").absolute_position
        window.dispatch_event(
            slint_testing.PointerMoveEvent(
                slint_testing.LogicalPosition(x=origin.x + 260, y=origin.y + 380)
            )
        )
        press_shortcut(window, keys.Control, "v")
        snapshot.wait_for_applied(expected)


def test_paste_over_selected_container_inserts_child_at_pointer(
    editor_binary: Path,
    editor_environment: dict[str, str],
    fixture_project: Path,
) -> None:
    snapshot = SourceSnapshot.capture(fixture_project)
    source_file = fixture_project / "Main.slint"
    source = source_file.read_bytes()
    rectangle = element_block(source, b"root-rectangle := ")
    child = (
        rectangle.replace(b"root-rectangle", b"root-rectangle-2", 1)
        .replace(b"x: 40px;", b"x: 90px;", 1)
        .replace(b"y: 40px;", b"y: 60px;", 1)
        .replace(b"\n", b"\n    ")
    )
    expected = source.replace(
        rectangle, rectangle[: -len(b"}")] + b"    " + child + b"\n    }", 1
    )
    with launch_editor(editor_binary, editor_environment, source_file) as editor:
        window = first_window(editor)
        wait_for_source(source_file, source)
        select_fixture_element(window, "Rectangle")
        press_shortcut(window, keys.Control, "c")
        hover_rectangle(window)
        press_shortcut(window, keys.Control, "v")
        snapshot.wait_for_applied(expected)
