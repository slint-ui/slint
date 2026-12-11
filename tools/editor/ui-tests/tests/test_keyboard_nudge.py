# Copyright © SixtyFPS GmbH <info@slint.dev>
# SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

from pathlib import Path

import pytest
import slint_testing
from canvas_interactions import (
    element_frame,
    fixture_element,
    hover_fixture_element,
    selection_frame,
)
from editor_sync import wait_for_source
from slint_testing import keys
from source_snapshot import SourceSnapshot, replace_once
from ui_assertions import expect
from ui_driver import (
    element,
    elements,
    first_window,
    launch_editor,
    outline_row,
    press_key,
    press_shortcut,
    select_outline_row,
)

POSITIONS = {
    "Rectangle": (40, 40),
    "Text": (180, 56),
    "Image": (230, 132),
}


def select_fixture_on_canvas(window: slint_testing.Window, kind: str) -> None:
    fixture_element(window, kind).single_click(slint_testing.PointerEventButton.Left)
    selection_frame(window, kind)


def moved_source(baseline: bytes, kind: str, dx: int, dy: int) -> bytes:
    x, y = POSITIONS[kind]
    return replace_once(
        baseline,
        f"        x: {x}px;\n        y: {y}px;".encode(),
        f"        x: {x + dx}px;\n        y: {y + dy}px;".encode(),
    )


@pytest.mark.parametrize(
    ("kind", "key", "dx", "dy"),
    [
        pytest.param("Rectangle", keys.LeftArrow, -1, 0, id="rectangle-left"),
        pytest.param("Rectangle", keys.RightArrow, 1, 0, id="rectangle-right"),
        pytest.param("Rectangle", keys.UpArrow, 0, -1, id="rectangle-up"),
        pytest.param("Rectangle", keys.DownArrow, 0, 1, id="rectangle-down"),
        pytest.param("Text", keys.RightArrow, 1, 0, id="text-right"),
        pytest.param("Image", keys.DownArrow, 0, 1, id="image-down"),
    ],
)
def test_arrow_key_moves_selected_element(
    editor_binary: Path,
    editor_environment: dict[str, str],
    fixture_project: Path,
    kind: str,
    key: str,
    dx: int,
    dy: int,
) -> None:
    source_file = fixture_project / "Main.slint"
    baseline = source_file.read_bytes()
    with launch_editor(editor_binary, editor_environment, source_file) as editor:
        window = first_window(editor)
        wait_for_source(source_file, baseline)
        snapshot = SourceSnapshot.capture(fixture_project)
        select_fixture_on_canvas(window, kind)
        press_key(window, key)
        snapshot.wait_for_applied(moved_source(baseline, kind, dx, dy))


def test_arrow_key_leaves_a_bound_position_alone(
    editor_binary: Path,
    editor_environment: dict[str, str],
    fixture_project: Path,
) -> None:
    source_file = fixture_project / "Main.slint"
    baseline = replace_once(
        source_file.read_bytes(),
        b"        x: 40px;\n        y: 40px;",
        b"        x: true ? 40px : 0px;\n        y: 40px;",
    )
    source_file.write_bytes(baseline)
    with launch_editor(editor_binary, editor_environment, source_file) as editor:
        window = first_window(editor)
        wait_for_source(source_file, baseline)
        snapshot = SourceSnapshot.capture(fixture_project)
        select_fixture_on_canvas(window, "Rectangle")
        initial = selection_frame(window, "Rectangle")
        press_key(window, keys.RightArrow)
        press_key(window, keys.DownArrow)
        assert selection_frame(window, "Rectangle") == initial
        snapshot.assert_unchanged()


def test_shift_arrow_key_moves_selected_element_by_ten(
    editor_binary: Path,
    editor_environment: dict[str, str],
    fixture_project: Path,
) -> None:
    source_file = fixture_project / "Main.slint"
    baseline = source_file.read_bytes()
    with launch_editor(editor_binary, editor_environment, source_file) as editor:
        window = first_window(editor)
        wait_for_source(source_file, baseline)
        snapshot = SourceSnapshot.capture(fixture_project)
        select_fixture_on_canvas(window, "Rectangle")
        press_shortcut(window, keys.Shift, keys.RightArrow)
        snapshot.wait_for_applied(moved_source(baseline, "Rectangle", 10, 0))


def test_held_arrow_key_writes_source_once_on_release(
    editor_binary: Path,
    editor_environment: dict[str, str],
    fixture_project: Path,
) -> None:
    source_file = fixture_project / "Main.slint"
    baseline = source_file.read_bytes()
    with launch_editor(editor_binary, editor_environment, source_file) as editor:
        window = first_window(editor)
        wait_for_source(source_file, baseline)
        snapshot = SourceSnapshot.capture(fixture_project)
        select_fixture_on_canvas(window, "Rectangle")
        for _ in range(3):
            window.dispatch_event(slint_testing.KeyPressedEvent(text=keys.DownArrow))
        snapshot.assert_unchanged()
        window.dispatch_event(slint_testing.KeyReleasedEvent(text=keys.DownArrow))
        snapshot.wait_for_applied(moved_source(baseline, "Rectangle", 0, 3))
        press_shortcut(window, keys.Control, "z")
        snapshot.wait_for_applied(baseline)


def test_selection_frame_follows_held_arrow_key(
    editor_binary: Path,
    editor_environment: dict[str, str],
    fixture_project: Path,
) -> None:
    source_file = fixture_project / "Main.slint"
    with launch_editor(editor_binary, editor_environment, source_file) as editor:
        window = first_window(editor)
        wait_for_source(source_file, source_file.read_bytes())
        select_fixture_on_canvas(window, "Rectangle")
        initial_frame = selection_frame(window, "Rectangle")
        initial_element = element_frame(fixture_element(window, "Rectangle"))
        for _ in range(5):
            window.dispatch_event(slint_testing.KeyPressedEvent(text=keys.RightArrow))
        zoom = initial_frame[2] / 180
        expected = round(5 * zoom, 2)

        def moved_by() -> tuple[float, float]:
            frame = selection_frame(window, "Rectangle")
            preview = element_frame(fixture_element(window, "Rectangle"))
            return (
                round(frame[0] - initial_frame[0], 2),
                round(preview[0] - initial_element[0], 2),
            )

        expect.poll(moved_by, message="frame and element offsets").to_equal(
            (expected, expected)
        )
        window.dispatch_event(slint_testing.KeyReleasedEvent(text=keys.RightArrow))


def test_arrow_key_clears_stale_hover_frame(
    editor_binary: Path,
    editor_environment: dict[str, str],
    fixture_project: Path,
) -> None:
    source_file = fixture_project / "Main.slint"
    baseline = source_file.read_bytes()
    with launch_editor(editor_binary, editor_environment, source_file) as editor:
        window = first_window(editor)
        wait_for_source(source_file, baseline)
        snapshot = SourceSnapshot.capture(fixture_project)
        select_fixture_on_canvas(window, "Rectangle")
        press_key(window, keys.RightArrow)
        snapshot.wait_for_applied(moved_source(baseline, "Rectangle", 1, 0))
        hover_fixture_element(window, "Rectangle")
        window.dispatch_event(slint_testing.KeyPressedEvent(text=keys.RightArrow))
        expect.poll(
            lambda: len(elements(window, "Hovered Rectangle")),
            message="hover frames",
        ).to_equal(0)
        window.dispatch_event(slint_testing.KeyReleasedEvent(text=keys.RightArrow))


def test_quick_arrow_key_taps_accumulate(
    editor_binary: Path,
    editor_environment: dict[str, str],
    fixture_project: Path,
) -> None:
    source_file = fixture_project / "Main.slint"
    baseline = source_file.read_bytes()
    with launch_editor(editor_binary, editor_environment, source_file) as editor:
        window = first_window(editor)
        wait_for_source(source_file, baseline)
        snapshot = SourceSnapshot.capture(fixture_project)
        select_fixture_on_canvas(window, "Rectangle")
        for _ in range(3):
            press_key(window, keys.RightArrow)
        snapshot.wait_for_applied(moved_source(baseline, "Rectangle", 3, 0))


def test_undo_cancels_unwritten_arrow_key_move(
    editor_binary: Path,
    editor_environment: dict[str, str],
    fixture_project: Path,
) -> None:
    source_file = fixture_project / "Main.slint"
    with launch_editor(editor_binary, editor_environment, source_file) as editor:
        window = first_window(editor)
        wait_for_source(source_file, source_file.read_bytes())
        snapshot = SourceSnapshot.capture(fixture_project)
        select_fixture_on_canvas(window, "Rectangle")
        initial_element = element_frame(fixture_element(window, "Rectangle"))
        press_key(window, keys.RightArrow)
        press_shortcut(window, keys.Control, "z")
        snapshot.assert_unchanged(quiescence=1)
        expect.poll(
            lambda: element_frame(fixture_element(window, "Rectangle")),
            message="element frame",
        ).to_equal(initial_element)


def test_arrow_key_does_not_move_element_in_layout(
    editor_binary: Path,
    editor_environment: dict[str, str],
    fixture_project: Path,
) -> None:
    source_file = fixture_project / "CanvasCases.slint"
    with launch_editor(editor_binary, editor_environment, source_file) as editor:
        window = first_window(editor)
        wait_for_source(source_file, source_file.read_bytes())
        snapshot = SourceSnapshot.capture(fixture_project)
        element(window, id="CanvasCases::layout-rectangle").single_click(
            slint_testing.PointerEventButton.Left
        )
        expect(outline_row(window, "layout-rectangle")).to_be_selected()
        press_key(window, keys.RightArrow)
        snapshot.assert_unchanged(quiescence=0.4)


@pytest.mark.parametrize(
    "pane_shortcut",
    [(keys.F6,), (keys.Shift, keys.F6)],
    ids=["forward", "backward"],
)
def test_pane_shortcut_reaches_canvas_without_changing_selection(
    editor_binary: Path,
    editor_environment: dict[str, str],
    fixture_project: Path,
    pane_shortcut: tuple[str, ...],
) -> None:
    source_file = fixture_project / "Main.slint"
    baseline = source_file.read_bytes()
    with launch_editor(editor_binary, editor_environment, source_file) as editor:
        window = first_window(editor)
        wait_for_source(source_file, baseline)
        snapshot = SourceSnapshot.capture(fixture_project)
        row = select_outline_row(window, "root-rectangle")
        press_key(window, keys.RightArrow)
        snapshot.assert_unchanged(quiescence=0.4)

        # The first shortcut moves to Project or Inspector.
        press_shortcut(window, *pane_shortcut)
        expect(row).to_be_selected()
        press_shortcut(window, keys.Shift, keys.RightArrow)
        snapshot.assert_unchanged(quiescence=0.4)

        press_shortcut(window, *pane_shortcut)
        expect(row).to_be_selected()
        press_key(window, keys.RightArrow)
        snapshot.wait_for_applied(moved_source(baseline, "Rectangle", 1, 0))
        expect(row).to_be_selected()


def test_f6_enters_outline_at_selected_row(
    editor_binary: Path,
    editor_environment: dict[str, str],
    fixture_project: Path,
) -> None:
    source_file = fixture_project / "Main.slint"
    with launch_editor(editor_binary, editor_environment, source_file) as editor:
        window = first_window(editor)
        wait_for_source(source_file, source_file.read_bytes())
        snapshot = SourceSnapshot.capture(fixture_project)
        select_fixture_on_canvas(window, "Text")
        text = outline_row(window, "root-text")
        expect(text).to_be_selected()

        press_key(window, keys.F6)
        press_key(window, keys.F6)
        press_key(window, keys.DownArrow)
        expect(text).to_be_selected()
        press_key(window, keys.Return)

        expect(outline_row(window, "root-image")).to_be_selected()
        snapshot.assert_unchanged()


def test_focus_canvas_menu_action_enables_nudging(
    editor_binary: Path,
    editor_environment: dict[str, str],
    fixture_project: Path,
) -> None:
    source_file = fixture_project / "Main.slint"
    baseline = source_file.read_bytes()
    with launch_editor(editor_binary, editor_environment, source_file) as editor:
        window = first_window(editor)
        wait_for_source(source_file, baseline)
        snapshot = SourceSnapshot.capture(fixture_project)
        row = select_outline_row(window, "root-rectangle")

        button = slint_testing.PointerEventButton.Left
        element(window, "View").single_click(button)
        element(window, "Focus Canvas").single_click(button)
        expect(row).to_be_selected()

        press_shortcut(window, keys.Shift, keys.RightArrow)
        snapshot.wait_for_applied(moved_source(baseline, "Rectangle", 10, 0))

        snapshot = SourceSnapshot.capture(fixture_project)
        press_key(window, keys.F6)
        expect(row).to_be_selected()
        press_key(window, keys.RightArrow)
        snapshot.assert_unchanged(quiescence=0.4)
