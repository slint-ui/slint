# Copyright © SixtyFPS GmbH <info@slint.dev>
# SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

import math
import time
from pathlib import Path
from typing import cast

import pytest
import slint_testing
from canvas_interactions import center
from editor_sync import wait_for_source
from inspector_interactions import edit_field as edit_inspector_field
from inspector_interactions import inspector_field, slider_position
from inspector_interactions import wait_for_field as wait_for_inspector_field
from slint_testing import keys
from source_snapshot import SourceSnapshot
from ui_driver import (
    element,
    elements,
    first_window,
    launch_editor,
    press_keys,
    press_shortcut,
    screenshot,
    select_outline_row,
)

SOURCE = "InspectorCases.slint"
PROPERTIES = (
    "border-top-left-radius",
    "border-top-right-radius",
    "border-bottom-left-radius",
    "border-bottom-right-radius",
)
LABELS = (
    "Top left corner radius",
    "Top right corner radius",
    "Bottom left corner radius",
    "Bottom right corner radius",
)


def prepare(project: Path, values=(12, 12, 12, 12), rotation="32deg") -> bytes:
    source = project / SOURCE
    original = source.read_text()
    properties = "".join(
        f"        {name}: {value}px;\n" for name, value in zip(PROPERTIES, values)
    )
    original = original.replace(
        "        background: #2563eb;",
        "        background: #2563eb;\n"
        + properties
        + f"        transform-rotation: {rotation};",
    )
    source.write_text(original)
    return source.read_bytes()


def select_element(window, kind):
    select_outline_row(window, "inspect-" + kind.lower())
    element(window, "Rotation", role=slint_testing.AccessibleRole.TextInput)


def edit_field(window, label, value):
    edit_inspector_field(window, label, value, slint_testing.AccessibleRole.TextInput)


def wait_for_field(window, label, value):
    wait_for_inspector_field(
        window, label, value, slint_testing.AccessibleRole.TextInput
    )


def action(window, label):
    element(
        window, label, role=slint_testing.AccessibleRole.Button
    ).invoke_accessible_default_action()


@pytest.mark.parametrize(
    ("value", "display"),
    [
        ("-22.5", "337.5"),
        ("0", "0"),
        ("382.25", "22.25"),
        ("1095", "15"),
        ("-1095", "345"),
        ("720", "0"),
    ],
)
def test_rotation_numeric_exact_source_and_undo(
    editor_binary, editor_environment, fixture_project, value, display
):
    baseline = prepare(fixture_project)
    snapshot = SourceSnapshot.capture(fixture_project)
    expected = baseline.replace(
        b"transform-rotation: 32deg", f"transform-rotation: {value}deg".encode()
    )
    with launch_editor(
        editor_binary, editor_environment, fixture_project / SOURCE
    ) as app:
        window = first_window(app)
        select_element(window, "Rectangle")
        edit_field(window, "Rotation", value)
        snapshot.wait_for_applied(expected, relative_path=SOURCE)
        wait_for_field(window, "Rotation", display)
        press_shortcut(window, keys.Control, "z")
        snapshot.wait_for_applied(baseline, relative_path=SOURCE)
        wait_for_field(window, "Rotation", "32")
        press_shortcut(window, keys.Control, keys.Shift, "z")
        snapshot.wait_for_applied(expected, relative_path=SOURCE)
        wait_for_field(window, "Rotation", display)


def test_rotation_prefix_scrubs_with_transient_preview(
    editor_binary, editor_environment, fixture_project
):
    baseline = prepare(fixture_project)
    expected = baseline.replace(
        b"transform-rotation: 32deg", b"transform-rotation: 44deg"
    )
    snapshot = SourceSnapshot.capture(fixture_project)
    with launch_editor(
        editor_binary, editor_environment, fixture_project / SOURCE
    ) as app:
        window = first_window(app)
        select_element(window, "Rectangle")
        scrubber = element(
            window, "Rotation scrubber", role=slint_testing.AccessibleRole.Slider
        )
        start = center(scrubber)
        end = slint_testing.LogicalPosition(x=start.x + 12, y=start.y)
        button = slint_testing.PointerEventButton.Left

        window.dispatch_event(slint_testing.PointerMoveEvent(start))
        window.dispatch_event(slint_testing.PointerPressEvent(start, button))
        window.dispatch_event(slint_testing.PointerMoveEvent(end))
        wait_for_field(window, "Rotation", "44")
        snapshot.assert_unchanged()

        window.dispatch_event(slint_testing.PointerReleaseEvent(end, button))
        snapshot.wait_for_applied(expected, relative_path=SOURCE)
        press_shortcut(window, keys.Control, "z")
        snapshot.wait_for_applied(baseline, relative_path=SOURCE)
        wait_for_field(window, "Rotation", "32")


def test_corner_slider_focus_ring_requires_keyboard_navigation(
    editor_binary, editor_environment, fixture_project
):
    prepare(fixture_project)
    with launch_editor(
        editor_binary, editor_environment, fixture_project / SOURCE
    ) as app:
        window = first_window(app)
        select_element(window, "Rectangle")
        slider = inspector_field(window, "All corner radii slider")
        thumb = element(slider, id="InspectorSlider::thumb")

        def has_focus_ring():
            rect = thumb.absolute_rect
            pixel = cast(
                tuple[int, int, int],
                screenshot(window).getpixel(
                    (round(rect.x), round(rect.y + rect.height / 2))
                ),
            )
            return pixel[2] - pixel[0] > 90

        point = center(thumb)
        button = slint_testing.PointerEventButton.Left
        window.dispatch_event(slint_testing.PointerMoveEvent(point))
        window.dispatch_event(slint_testing.PointerPressEvent(point, button))
        window.dispatch_event(slint_testing.PointerReleaseEvent(point, button))
        assert not has_focus_ring()
        press_keys(window, keys.Tab)
        press_shortcut(window, keys.Shift, keys.Tab)
        assert has_focus_ring()
        window.dispatch_event(slint_testing.PointerPressEvent(point, button))
        assert not has_focus_ring()
        window.dispatch_event(slint_testing.PointerReleaseEvent(point, button))


@pytest.mark.parametrize(
    "index,position,delta",
    [
        (-1, 0.05, 12),
        (-1, 0.5, 12),
        (-1, 0.95, -12),
        (0, 0.75, 12),
        (1, 0.75, 12),
        (2, 0.75, 12),
        (3, 0.75, 12),
    ],
)
def test_corner_field_scrubs_with_transient_preview(
    editor_binary, editor_environment, fixture_project, index, position, delta
):
    baseline = prepare(fixture_project)
    value = 12 + delta
    expected = baseline
    for corner in range(4) if index < 0 else [index]:
        expected = expected.replace(
            f"{PROPERTIES[corner]}: 12px".encode(),
            f"{PROPERTIES[corner]}: {value}px".encode(),
        )
    label = "All corner radii" if index < 0 else LABELS[index]
    snapshot = SourceSnapshot.capture(fixture_project)
    with launch_editor(
        editor_binary, editor_environment, fixture_project / SOURCE
    ) as app:
        window = first_window(app)
        select_element(window, "Rectangle")
        if index >= 0:
            action(window, "Separate corners")
        field = inspector_field(window, label, slint_testing.AccessibleRole.TextInput)
        rect = field.absolute_rect
        start = slint_testing.LogicalPosition(
            x=rect.x + rect.width * position, y=rect.y + rect.height / 2
        )
        end = slint_testing.LogicalPosition(x=start.x + delta, y=start.y)
        button = slint_testing.PointerEventButton.Left
        window.dispatch_event(slint_testing.PointerMoveEvent(start))
        window.dispatch_event(slint_testing.PointerPressEvent(start, button))
        wait_for_field(window, label, "12")
        window.dispatch_event(slint_testing.PointerMoveEvent(end))
        wait_for_field(window, label, str(value))
        snapshot.assert_unchanged()
        window.dispatch_event(slint_testing.PointerReleaseEvent(end, button))
        snapshot.wait_for_applied(expected, relative_path=SOURCE)
        press_shortcut(window, keys.Control, "z")
        snapshot.wait_for_applied(baseline, relative_path=SOURCE)
        wait_for_field(window, label, "12")


@pytest.mark.parametrize("index", [-1, 0])
def test_corner_scrub_clamps_and_cancels(
    editor_binary, editor_environment, fixture_project, index
):
    baseline = prepare(fixture_project)
    label = "All corner radii" if index < 0 else LABELS[index]
    snapshot = SourceSnapshot.capture(fixture_project)
    with launch_editor(
        editor_binary, editor_environment, fixture_project / SOURCE
    ) as app:
        window = first_window(app)
        select_element(window, "Rectangle")
        if index >= 0:
            action(window, "Separate corners")
        field = inspector_field(window, label, slint_testing.AccessibleRole.TextInput)
        start = center(field)
        end = slint_testing.LogicalPosition(x=start.x - 20, y=start.y)
        button = slint_testing.PointerEventButton.Left
        window.dispatch_event(slint_testing.PointerMoveEvent(start))
        window.dispatch_event(slint_testing.PointerPressEvent(start, button))
        window.dispatch_event(slint_testing.PointerMoveEvent(end))
        wait_for_field(window, label, "0")
        snapshot.assert_unchanged()
        press_shortcut(window, keys.Escape)
        wait_for_field(window, label, "12")
        window.dispatch_event(slint_testing.PointerReleaseEvent(end, button))
        snapshot.assert_unchanged()
        assert (fixture_project / SOURCE).read_bytes() == baseline


@pytest.mark.parametrize("index", [-1, 0])
def test_corner_field_click_places_cursor_without_scrubbing(
    editor_binary, editor_environment, fixture_project, index
):
    baseline = prepare(fixture_project)
    expected = baseline
    for corner in range(4) if index < 0 else [index]:
        expected = expected.replace(
            f"{PROPERTIES[corner]}: 12px".encode(),
            f"{PROPERTIES[corner]}: 125px".encode(),
        )
    label = "All corner radii" if index < 0 else LABELS[index]
    snapshot = SourceSnapshot.capture(fixture_project)
    with launch_editor(
        editor_binary, editor_environment, fixture_project / SOURCE
    ) as app:
        window = first_window(app)
        select_element(window, "Rectangle")
        if index >= 0:
            action(window, "Separate corners")
        field = inspector_field(window, label, slint_testing.AccessibleRole.TextInput)
        field.invoke_accessible_default_action()
        text_input = element(field, id="EditorInput::input")
        rect = text_input.absolute_rect
        point = slint_testing.LogicalPosition(
            x=rect.x + rect.width - 1, y=rect.y + rect.height / 2
        )
        button = slint_testing.PointerEventButton.Left
        window.dispatch_event(slint_testing.PointerMoveEvent(point))
        window.dispatch_event(slint_testing.PointerPressEvent(point, button))
        window.dispatch_event(slint_testing.PointerReleaseEvent(point, button))
        snapshot.assert_unchanged()
        press_keys(window, "5")
        wait_for_field(window, label, "125")
        snapshot.assert_unchanged()
        press_keys(window, keys.Return)
        snapshot.wait_for_applied(expected, relative_path=SOURCE)


@pytest.mark.parametrize("index", range(4))
def test_corner_edit_changes_only_one_property(
    editor_binary, editor_environment, fixture_project, index
):
    baseline = prepare(fixture_project)
    snapshot = SourceSnapshot.capture(fixture_project)
    expected = baseline.replace(
        f"{PROPERTIES[index]}: 12px".encode(),
        f"{PROPERTIES[index]}: 30.5px".encode(),
    )
    with launch_editor(
        editor_binary, editor_environment, fixture_project / SOURCE
    ) as app:
        window = first_window(app)
        select_element(window, "Rectangle")
        action(window, "Separate corners")
        snapshot.assert_unchanged()
        edit_field(window, LABELS[index], "30.5")
        snapshot.wait_for_applied(expected, relative_path=SOURCE)
        wait_for_field(window, LABELS[index], "30.5")


def test_link_uses_top_left_and_one_undo_restores_expressions(
    editor_binary, editor_environment, fixture_project
):
    baseline = prepare(fixture_project, (8, 16, 24, 32))
    baseline = baseline.replace(
        b"border-top-left-radius: 8px", b"border-top-left-radius: 4px + 4px"
    )
    (fixture_project / SOURCE).write_bytes(baseline)
    snapshot = SourceSnapshot.capture(fixture_project)
    expected = baseline
    for name, value in zip(PROPERTIES, ("4px + 4px", "16px", "24px", "32px")):
        expected = expected.replace(
            f"{name}: {value}".encode(), f"{name}: 8px".encode()
        )
    with launch_editor(
        editor_binary, editor_environment, fixture_project / SOURCE
    ) as app:
        window = first_window(app)
        select_element(window, "Rectangle")
        wait_for_field(window, LABELS[0], "8")
        action(window, "All corners")
        snapshot.wait_for_applied(expected, relative_path=SOURCE)
        wait_for_field(window, "All corner radii", "8")
        press_shortcut(window, keys.Control, "z")
        snapshot.wait_for_applied(baseline, relative_path=SOURCE)
        wait_for_field(window, LABELS[1], "16")
        press_shortcut(window, keys.Control, keys.Shift, "z")
        snapshot.wait_for_applied(expected, relative_path=SOURCE)


@pytest.mark.parametrize("value", ["0", "30.5", "120"])
def test_shared_corner_value_is_atomic_and_not_clamped(
    editor_binary, editor_environment, fixture_project, value
):
    baseline = prepare(fixture_project)
    snapshot = SourceSnapshot.capture(fixture_project)
    expected = baseline
    for name in PROPERTIES:
        expected = expected.replace(
            f"{name}: 12px".encode(), f"{name}: {value}px".encode()
        )
    with launch_editor(
        editor_binary, editor_environment, fixture_project / SOURCE
    ) as app:
        window = first_window(app)
        select_element(window, "Rectangle")
        edit_field(window, "All corner radii", value)
        snapshot.wait_for_applied(expected, relative_path=SOURCE)
        wait_for_field(window, "All corner radii", value)
        press_shortcut(window, keys.Control, "z")
        snapshot.wait_for_applied(baseline, relative_path=SOURCE)


@pytest.mark.parametrize(
    "label,value",
    [
        ("Rotation", "invalid"),
        ("Rotation", ""),
        ("All corner radii", "-1"),
        ("All corner radii", "invalid"),
    ],
)
def test_invalid_transform_input_preserves_source(
    editor_binary, editor_environment, fixture_project, label, value
):
    prepare(fixture_project)
    snapshot = SourceSnapshot.capture(fixture_project)
    with launch_editor(
        editor_binary, editor_environment, fixture_project / SOURCE
    ) as app:
        window = first_window(app)
        select_element(window, "Rectangle")
        edit_field(window, label, value)
        snapshot.assert_unchanged()


def point(dial, angle):
    position = dial.absolute_position
    return slint_testing.LogicalPosition(
        x=position.x + 16 + 12 * math.sin(math.radians(angle)),
        y=position.y + 16 - 12 * math.cos(math.radians(angle)),
    )


@pytest.mark.parametrize(
    "cancel,initial",
    [
        ("release", 350),
        ("release", 1070),
        ("release", -10),
        ("escape", 350),
        ("pointer", 350),
    ],
)
def test_dial_crosses_zero_with_transient_preview(
    editor_binary, editor_environment, fixture_project, cancel, initial
):
    baseline = prepare(fixture_project, rotation=f"{initial}deg")
    snapshot = SourceSnapshot.capture(fixture_project)
    with launch_editor(
        editor_binary, editor_environment, fixture_project / SOURCE
    ) as app:
        window = first_window(app)
        select_element(window, "Rectangle")
        dial = element(window, "Rotation dial")
        assert dial.size.width == 32 and dial.size.height == 32
        start, end = point(dial, 350), point(dial, 10)
        window.dispatch_event(
            slint_testing.PointerPressEvent(
                start, slint_testing.PointerEventButton.Left
            )
        )
        wait_for_field(window, "Rotation", "350")
        window.dispatch_event(slint_testing.PointerMoveEvent(end))
        wait_for_field(window, "Rotation", "10")
        snapshot.assert_unchanged()
        if cancel == "escape":
            window.dispatch_event(slint_testing.KeyPressedEvent(text=keys.Escape))
            window.dispatch_event(slint_testing.KeyReleasedEvent(text=keys.Escape))
        if cancel == "pointer":
            window.dispatch_event(slint_testing.PointerExitedEvent())
        window.dispatch_event(
            slint_testing.PointerReleaseEvent(
                end, slint_testing.PointerEventButton.Left
            )
        )
        if cancel != "release":
            snapshot.assert_unchanged()
            wait_for_field(window, "Rotation", "350")
        else:
            snapshot.wait_for_applied(
                baseline.replace(
                    f"{initial}deg".encode(), f"{initial + 20}deg".encode()
                ),
                relative_path=SOURCE,
            )
            wait_for_field(window, "Rotation", "10")
            press_shortcut(window, keys.Control, "z")
            snapshot.wait_for_applied(baseline, relative_path=SOURCE)
            wait_for_field(window, "Rotation", "350")


def test_rotation_under_rotated_parent_is_parent_relative(
    editor_binary, editor_environment, fixture_project
):
    baseline = prepare(fixture_project, rotation="20deg")
    baseline = baseline.replace(
        b"    inspect-rectangle := Rectangle {",
        b"    Rectangle {\n        transform-rotation: 45deg;\n        width: 600px; height: 400px;\n    inspect-rectangle := Rectangle {",
    )
    baseline = baseline.replace(
        b"    inspect-text := Text {", b"    }\n\n    inspect-text := Text {"
    )
    (fixture_project / SOURCE).write_bytes(baseline)
    snapshot = SourceSnapshot.capture(fixture_project)
    with launch_editor(
        editor_binary, editor_environment, fixture_project / SOURCE
    ) as app:
        window = first_window(app)
        select_element(window, "Rectangle")
        wait_for_field(window, "Rotation", "20")
        edit_field(window, "Rotation", "22.5")
        snapshot.wait_for_applied(
            baseline.replace(b"20deg", b"22.5deg"), relative_path=SOURCE
        )


@pytest.mark.parametrize("shift,expected", [(False, "33"), (True, "47")])
def test_dial_keyboard_step(
    editor_binary, editor_environment, fixture_project, shift, expected
):
    baseline = prepare(fixture_project)
    snapshot = SourceSnapshot.capture(fixture_project)
    with launch_editor(
        editor_binary, editor_environment, fixture_project / SOURCE
    ) as app:
        window = first_window(app)
        select_element(window, "Rectangle")
        dial = element(window, "Rotation dial")
        start = point(dial, 32)
        window.dispatch_event(
            slint_testing.PointerPressEvent(
                start, slint_testing.PointerEventButton.Left
            )
        )
        window.dispatch_event(
            slint_testing.PointerReleaseEvent(
                start, slint_testing.PointerEventButton.Left
            )
        )
        if shift:
            window.dispatch_event(slint_testing.KeyPressedEvent(text=keys.Shift))
        window.dispatch_event(slint_testing.KeyPressedEvent(text=keys.UpArrow))
        window.dispatch_event(slint_testing.KeyReleasedEvent(text=keys.UpArrow))
        if shift:
            window.dispatch_event(slint_testing.KeyReleasedEvent(text=keys.Shift))
        snapshot.wait_for_applied(
            baseline.replace(b"32deg", f"{expected}deg".encode()), relative_path=SOURCE
        )


def test_selection_change_cancels_dial_drag(
    editor_binary, editor_environment, fixture_project
):
    prepare(fixture_project)
    snapshot = SourceSnapshot.capture(fixture_project)
    with launch_editor(
        editor_binary, editor_environment, fixture_project / SOURCE
    ) as app:
        window = first_window(app)
        select_element(window, "Rectangle")
        dial = element(window, "Rotation dial")
        start, end = point(dial, 32), point(dial, 62)
        window.dispatch_event(
            slint_testing.PointerPressEvent(
                start, slint_testing.PointerEventButton.Left
            )
        )
        window.dispatch_event(slint_testing.PointerMoveEvent(end))
        wait_for_field(window, "Rotation", "62")
        select_element(window, "Text")
        window.dispatch_event(
            slint_testing.PointerReleaseEvent(
                end, slint_testing.PointerEventButton.Left
            )
        )
        snapshot.assert_unchanged()
        select_element(window, "Rectangle")
        wait_for_field(window, "Rotation", "32")


@pytest.mark.parametrize("cancel", [False, True])
def test_corner_slider_previews_then_commits_once(
    editor_binary, editor_environment, fixture_project, cancel
):
    baseline = prepare(fixture_project)
    snapshot = SourceSnapshot.capture(fixture_project)
    with launch_editor(
        editor_binary, editor_environment, fixture_project / SOURCE
    ) as app:
        window = first_window(app)
        select_element(window, "Rectangle")
        start = slider_position(window, "All corner radii slider", 0.25)
        end = slider_position(window, "All corner radii slider", 1)
        window.dispatch_event(
            slint_testing.PointerPressEvent(
                start, slint_testing.PointerEventButton.Left
            )
        )
        window.dispatch_event(slint_testing.PointerMoveEvent(end))
        wait_for_field(window, "All corner radii", "48")
        snapshot.assert_unchanged()
        if cancel:
            window.dispatch_event(slint_testing.KeyPressedEvent(text=keys.Escape))
            window.dispatch_event(slint_testing.KeyReleasedEvent(text=keys.Escape))
        window.dispatch_event(
            slint_testing.PointerReleaseEvent(
                end, slint_testing.PointerEventButton.Left
            )
        )
        if cancel:
            snapshot.assert_unchanged()
            wait_for_field(window, "All corner radii", "12")
        else:
            expected = baseline
            for name in PROPERTIES:
                expected = expected.replace(
                    f"{name}: 12px".encode(), f"{name}: 48px".encode()
                )
            snapshot.wait_for_applied(expected, relative_path=SOURCE)
            wait_for_field(window, "All corner radii", "48")
            press_shortcut(window, keys.Control, "z")
            snapshot.wait_for_applied(baseline, relative_path=SOURCE)


@pytest.mark.parametrize(
    ("key", "value"),
    [(keys.Home, 0), (keys.End, 48), (keys.RightArrow, 13), (keys.LeftArrow, 11)],
)
def test_corner_slider_keyboard_and_undo(
    editor_binary, editor_environment, fixture_project, key, value
):
    baseline = prepare(fixture_project)
    snapshot = SourceSnapshot.capture(fixture_project)
    with launch_editor(
        editor_binary, editor_environment, fixture_project / SOURCE
    ) as app:
        wait_for_source(fixture_project / SOURCE, baseline)
        window = first_window(app)
        select_element(window, "Rectangle")
        position = slider_position(window, "All corner radii slider", 0.25)
        window.dispatch_event(slint_testing.PointerMoveEvent(position))
        window.dispatch_event(
            slint_testing.PointerPressEvent(
                position, slint_testing.PointerEventButton.Left
            )
        )
        window.dispatch_event(
            slint_testing.PointerReleaseEvent(
                position, slint_testing.PointerEventButton.Left
            )
        )
        snapshot.assert_unchanged()
        press_keys(window, key)
        expected = baseline
        for name in PROPERTIES:
            expected = expected.replace(
                f"{name}: 12px".encode(), f"{name}: {value}px".encode()
            )
        snapshot.wait_for_applied(expected, relative_path=SOURCE)
        wait_for_field(window, "All corner radii", str(value))
        press_shortcut(window, keys.Control, "z")
        snapshot.wait_for_applied(baseline, relative_path=SOURCE)


@pytest.mark.parametrize("radius", ["0", "30.5"])
def test_shared_radius_reads_effective_shorthand(
    editor_binary, editor_environment, fixture_project, radius
):
    baseline = prepare(fixture_project)
    for name in PROPERTIES:
        baseline = baseline.replace(f"        {name}: 12px;\n".encode(), b"")
    baseline = baseline.replace(
        b"        background: #2563eb;",
        f"        background: #2563eb;\n        border-radius: {radius}px;".encode(),
    )
    (fixture_project / SOURCE).write_bytes(baseline)
    with launch_editor(
        editor_binary, editor_environment, fixture_project / SOURCE
    ) as app:
        window = first_window(app)
        select_element(window, "Rectangle")
        wait_for_field(window, "All corner radii", radius)


def test_corner_slider_preserves_fractional_value_and_clamps_endpoint(
    editor_binary, editor_environment, fixture_project
):
    source = fixture_project / SOURCE
    baseline = prepare(fixture_project, values=(30.5,) * 4).replace(
        b"height: 96px;", b"height: 97px;"
    )
    source.write_bytes(baseline)
    snapshot = SourceSnapshot.capture(fixture_project)
    with launch_editor(editor_binary, editor_environment, source) as app:
        wait_for_source(source, baseline)
        window = first_window(app)
        select_element(window, "Rectangle")
        start = slider_position(window, "All corner radii slider", 30.5 / 48.5)
        end = slider_position(window, "All corner radii slider", 1)
        for position in [start, end]:
            window.dispatch_event(slint_testing.PointerMoveEvent(start))
            window.dispatch_event(
                slint_testing.PointerPressEvent(
                    start, slint_testing.PointerEventButton.Left
                )
            )
            if position is not start:
                window.dispatch_event(slint_testing.PointerMoveEvent(position))
            window.dispatch_event(
                slint_testing.PointerReleaseEvent(
                    position, slint_testing.PointerEventButton.Left
                )
            )
            if position is start:
                snapshot.assert_unchanged()
                wait_for_field(window, "All corner radii", "30.5")
        expected = baseline
        for name in PROPERTIES:
            expected = expected.replace(
                f"{name}: 30.5px".encode(), f"{name}: 48.5px".encode()
            )
        snapshot.wait_for_applied(expected, relative_path=SOURCE)
        wait_for_field(window, "All corner radii", "48.5")


def test_dial_shift_drag_snaps_and_retains_keyboard_focus(
    editor_binary, editor_environment, fixture_project
):
    baseline = prepare(fixture_project)
    snapshot = SourceSnapshot.capture(fixture_project)
    with launch_editor(
        editor_binary, editor_environment, fixture_project / SOURCE
    ) as app:
        window = first_window(app)
        select_element(window, "Rectangle")
        dial = element(window, "Rotation dial")
        start, end = point(dial, 90), point(dial, 108)
        window.dispatch_event(
            slint_testing.PointerPressEvent(
                start, slint_testing.PointerEventButton.Left
            )
        )
        wait_for_field(window, "Rotation", "32")
        window.dispatch_event(slint_testing.KeyPressedEvent(text=keys.Shift))
        window.dispatch_event(slint_testing.PointerMoveEvent(end))
        wait_for_field(window, "Rotation", "45")
        snapshot.assert_unchanged()
        window.dispatch_event(
            slint_testing.PointerReleaseEvent(
                end, slint_testing.PointerEventButton.Left
            )
        )
        window.dispatch_event(slint_testing.KeyReleasedEvent(text=keys.Shift))
        snapshot.wait_for_applied(
            baseline.replace(b"32deg", b"45deg"), relative_path=SOURCE
        )
        wait_for_field(window, "Rotation", "45")
        window.dispatch_event(slint_testing.KeyPressedEvent(text=keys.UpArrow))
        window.dispatch_event(slint_testing.KeyReleasedEvent(text=keys.UpArrow))
        snapshot.wait_for_applied(
            baseline.replace(b"32deg", b"46deg"), relative_path=SOURCE
        )
        press_shortcut(window, keys.Control, "z")
        snapshot.wait_for_applied(
            baseline.replace(b"32deg", b"45deg"), relative_path=SOURCE
        )
        press_shortcut(window, keys.Control, "z")
        snapshot.wait_for_applied(baseline, relative_path=SOURCE)


def test_source_reload_cancels_dial_gesture(
    editor_binary, editor_environment, fixture_project
):
    baseline = prepare(fixture_project)
    snapshot = SourceSnapshot.capture(fixture_project)
    with launch_editor(
        editor_binary, editor_environment, fixture_project / SOURCE
    ) as app:
        window = first_window(app)
        wait_for_source(fixture_project / SOURCE, baseline)
        select_element(window, "Rectangle")
        dial = element(window, "Rotation dial")
        start, end = point(dial, 32), point(dial, 62)
        window.dispatch_event(
            slint_testing.PointerPressEvent(
                start, slint_testing.PointerEventButton.Left
            )
        )
        window.dispatch_event(slint_testing.PointerMoveEvent(end))
        wait_for_field(window, "Rotation", "62")
        updated = baseline.replace(b"32deg", b"17.5deg")
        (fixture_project / SOURCE).write_bytes(updated)
        snapshot.wait_for_applied(updated, SOURCE)
        wait_for_field(window, "Rotation", "17.5")
        updated_snapshot = SourceSnapshot.capture(fixture_project)
        window.dispatch_event(
            slint_testing.PointerReleaseEvent(
                end, slint_testing.PointerEventButton.Left
            )
        )
        updated_snapshot.assert_unchanged()


@pytest.mark.parametrize(
    "label,text", [("Search elements", "Text"), ("Rotation", "99")]
)
def test_text_input_undo_does_not_revert_document(
    editor_binary, editor_environment, fixture_project, label, text
):
    baseline = prepare(fixture_project)
    snapshot = SourceSnapshot.capture(fixture_project)
    expected = baseline.replace(b"32deg", b"40deg")
    with launch_editor(
        editor_binary, editor_environment, fixture_project / SOURCE
    ) as app:
        window = first_window(app)
        select_element(window, "Rectangle")
        edit_field(window, "Rotation", "40")
        snapshot.wait_for_applied(expected, relative_path=SOURCE)
        wait_for_field(window, "Rotation", "40")
        field = element(window, label, role=slint_testing.AccessibleRole.TextInput)
        field.single_click(slint_testing.PointerEventButton.Left)
        press_keys(window, text)
        wait_for_field(window, label, text)
        press_shortcut(window, keys.Control, "z")
        assert field.accessible_value != text
        snapshot.wait_for_applied(expected, relative_path=SOURCE)
        press_shortcut(window, keys.Control, keys.Shift, "z")
        wait_for_field(window, label, text)
        snapshot.wait_for_applied(expected, relative_path=SOURCE)


@pytest.mark.parametrize("history", [False, True])
def test_undo_while_dragging_cancels_release(
    editor_binary, editor_environment, fixture_project, history
):
    baseline = prepare(fixture_project)
    snapshot = SourceSnapshot.capture(fixture_project)
    with launch_editor(
        editor_binary, editor_environment, fixture_project / SOURCE
    ) as app:
        window = first_window(app)
        wait_for_source(fixture_project / SOURCE, baseline)
        select_element(window, "Rectangle")
        if history:
            edit_field(window, "Rotation", "42")
            snapshot.wait_for_applied(
                baseline.replace(b"32deg", b"42deg"), relative_path=SOURCE
            )
            wait_for_field(window, "Rotation", "42")
        dial = element(window, "Rotation dial")
        start, end = point(dial, 32), point(dial, 62)
        window.dispatch_event(
            slint_testing.PointerPressEvent(
                start, slint_testing.PointerEventButton.Left
            )
        )
        window.dispatch_event(slint_testing.PointerMoveEvent(end))
        wait_for_field(window, "Rotation", "72" if history else "62")
        press_shortcut(window, keys.Control, "z")
        window.dispatch_event(
            slint_testing.PointerReleaseEvent(
                end, slint_testing.PointerEventButton.Left
            )
        )
        snapshot.wait_for_applied(baseline, relative_path=SOURCE)
        snapshot.assert_unchanged()
        wait_for_field(window, "Rotation", "32")


def test_separate_corners_survive_rotation_edit(
    editor_binary, editor_environment, fixture_project
):
    baseline = prepare(fixture_project)
    snapshot = SourceSnapshot.capture(fixture_project)
    with launch_editor(
        editor_binary, editor_environment, fixture_project / SOURCE
    ) as app:
        window = first_window(app)
        select_element(window, "Rectangle")
        action(window, "Separate corners")
        wait_for_field(window, LABELS[0], "12")
        edit_field(window, "Rotation", "47.5")
        snapshot.wait_for_applied(baseline.replace(b"32deg", b"47.5deg"), SOURCE)
        wait_for_field(window, "Rotation", "47.5")
        for label in LABELS:
            wait_for_field(window, label, "12")


def test_deleted_selected_element_clears_inspector(
    editor_binary, editor_environment, fixture_project
):
    from ui_driver import wait_until

    source = fixture_project / SOURCE
    with launch_editor(editor_binary, editor_environment, source) as app:
        window = first_window(app)
        select_element(window, "Image")
        element(window, "Selected Image", role=slint_testing.AccessibleRole.Region)
        original = source.read_text()
        updated = original[: original.index("    inspect-image :=")] + "}\n"
        source.write_text(updated)
        wait_for_source(source, updated.encode())
        wait_until(
            lambda: (
                not elements(
                    window, "Selected Image", role=slint_testing.AccessibleRole.Region
                )
            )
        )
        assert not elements(window, "Image fit")


def test_rotation_release_keeps_preview_until_reload(
    editor_binary, editor_environment, fixture_project
):
    baseline = prepare(fixture_project)
    snapshot = SourceSnapshot.capture(fixture_project)
    with launch_editor(
        editor_binary, editor_environment, fixture_project / SOURCE
    ) as app:
        window = first_window(app)
        select_element(window, "Rectangle")
        dial = element(window, "Rotation dial")
        start, end = point(dial, 90), point(dial, 108)
        window.dispatch_event(
            slint_testing.PointerPressEvent(
                start, slint_testing.PointerEventButton.Left
            )
        )
        window.dispatch_event(slint_testing.PointerMoveEvent(end))
        wait_for_field(window, "Rotation", "50")
        snapshot.assert_unchanged()
        window.dispatch_event(
            slint_testing.PointerReleaseEvent(
                end, slint_testing.PointerEventButton.Left
            )
        )
        deadline = time.monotonic() + 0.5
        while time.monotonic() < deadline:
            assert (
                element(
                    window, "Rotation", role=slint_testing.AccessibleRole.TextInput
                ).accessible_value
                == "50"
            )
            time.sleep(0.01)
        snapshot.wait_for_applied(baseline.replace(b"32deg", b"50deg"), SOURCE)
