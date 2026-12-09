# Copyright © SixtyFPS GmbH <info@slint.dev>
# SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

import math
from dataclasses import dataclass
from pathlib import Path

import pytest
import slint_testing
from canvas_interactions import (
    OrientedFrame,
    manual_drag,
    manual_radius_drag,
    manual_rotation_drag,
    oriented_selection_frame,
    radius_handle,
    rotated_handle_center,
    rotation_delta,
)
from editor_sync import wait_for_source
from inspector_interactions import FIELDS, edit_field, wait_for_field
from source_snapshot import SourceSnapshot
from ui_driver import (
    element,
    first_window,
    launch_editor,
    redo_shortcut,
    select_fixture_element,
    undo_shortcut,
    wait_until,
)
from ui_reporting import replay_stage

SOURCE = "UndoRedo.slint"
INITIAL = {"x": 80, "y": 80, "width": 180, "height": 120, "rotation": 0, "radius": 12}
CASES = [
    ("handle-move", {"x": 104, "y": 96}),
    ("handle-resize", {"width": 204, "height": 136}),
    ("handle-rotation", {"rotation": 15}),
    ("handle-radius", {"radius": 20}),
    ("inspector-x", {"x": 104}),
    ("inspector-y", {"y": 96}),
    ("inspector-width", {"width": 204}),
    ("inspector-height", {"height": 136}),
    ("inspector-rotation", {"rotation": 15}),
    ("inspector-radius", {"radius": 20}),
]


def assert_visual(
    window: slint_testing.Window,
    values: dict[str, int],
    origin: tuple[float, float],
    check_radius: bool,
) -> None:
    expected = (
        origin[0] + values["x"] + values["width"] / 2,
        origin[1] + values["y"] + values["height"] / 2,
        values["width"],
        values["height"],
        values["rotation"],
    )
    actual: OrientedFrame | None = None

    def matches() -> bool:
        nonlocal actual
        actual = oriented_selection_frame(window, "Rectangle")
        return actual is not None and all(
            abs(a - b) < 1.5 for a, b in zip(actual, expected)
        )

    try:
        wait_until(matches)
    except AssertionError as error:
        raise AssertionError(
            f"Expected frame {expected}, last observed {actual}"
        ) from error
    for name in ("x", "y", "width", "height"):
        wait_for_field(
            window,
            FIELDS[name],
            str(values[name]),
            slint_testing.AccessibleRole.TextInput,
        )
    if not check_radius:
        return
    radius_handle(window, "top-left")

    def radius_matches() -> bool:
        a = rotated_handle_center(
            element(window, "Rectangle resize top-left"),
            values["rotation"],
        )
        r = rotated_handle_center(
            element(window, "Rectangle radius top-left"),
            values["rotation"],
        )
        angle = math.radians(values["rotation"])
        dx, dy = r[0] - a[0], r[1] - a[1]
        local = (
            dx * math.cos(angle) + dy * math.sin(angle),
            -dx * math.sin(angle) + dy * math.cos(angle),
        )
        expected_radius_offset = max(12, values["radius"])
        return all(abs(v - expected_radius_offset) < 1.5 for v in local)

    wait_until(radius_matches)


def edit(
    window: slint_testing.Window,
    case: str,
    changes: dict[str, int],
    snapshot: SourceSnapshot,
) -> None:
    if case.startswith("inspector-"):
        name, value = next(iter(changes.items()))
        edit_field(
            window,
            "All corner radii" if name == "radius" else FIELDS[name],
            str(value),
            slint_testing.AccessibleRole.TextInput,
        )
        return
    if case == "handle-radius":
        manual_radius_drag(window, radius_handle(window, "top-left"), 8, 8, snapshot)
        return
    if case != "handle-rotation":
        label = (
            "Rectangle move handle"
            if case == "handle-move"
            else "Rectangle resize bottom-right"
        )
        manual_drag(window, element(window, label), 24, 16, snapshot)
        return
    handle = element(window, "Rectangle rotate top-left")
    target_angle = changes["rotation"]
    dx, dy = rotation_delta(window, handle, target_angle, kind="Rectangle")
    manual_rotation_drag(
        window, handle, dx, dy, snapshot, kind="Rectangle", target_angle=target_angle
    )


def rectangle_source_after_edit(baseline, changes):
    expected = baseline
    for name, value in changes.items():
        if name == "radius":
            expected = expected.replace(
                b"        transform-rotation: 0deg;",
                f"        border-bottom-left-radius: {value}px;\n"
                f"        border-bottom-right-radius: {value}px;\n"
                "        transform-rotation: 0deg;".encode(),
            ).replace(
                b"        border-radius: 12px;",
                "        border-radius: 12px;\n"
                f"        border-top-left-radius: {value}px;\n"
                f"        border-top-right-radius: {value}px;".encode(),
            )
            continue
        prop, unit = {
            "rotation": ("transform-rotation", "deg"),
        }.get(name, (name, "px"))
        old = f"        {prop}: {INITIAL[name]}{unit};".encode()
        assert expected.count(old) == 1
        expected = expected.replace(old, f"        {prop}: {value}{unit};".encode())
    return expected


@dataclass
class RectangleHistory:
    window: slint_testing.Window
    snapshot: SourceSnapshot
    origin: tuple[float, float]
    case: str

    def edit(self, changes):
        edit(self.window, self.case, changes, self.snapshot)

    def check(self, changes):
        baseline = self.snapshot.sources[Path(SOURCE)]
        self.snapshot.wait_for_applied(
            rectangle_source_after_edit(baseline, changes), SOURCE
        )
        assert_visual(
            self.window, INITIAL | changes, self.origin, self.case.endswith("radius")
        )

    def _select_rectangle_for_shortcut(self):
        if self.case.startswith("inspector-"):
            select_fixture_element(self.window, "Rectangle")

    def undo(self):
        self._select_rectangle_for_shortcut()
        undo_shortcut(self.window)

    def redo(self):
        self._select_rectangle_for_shortcut()
        redo_shortcut(self.window)


@pytest.fixture
def rectangle_editor(editor_binary, editor_environment, fixture_project, case):
    source = fixture_project / SOURCE
    snapshot = SourceSnapshot.capture(fixture_project)
    with launch_editor(editor_binary, editor_environment, source) as editor:
        window = first_window(editor)
        wait_for_source(source, snapshot.sources[Path(SOURCE)])
        select_fixture_element(window, "Rectangle")
        center_x, center_y, *_ = wait_until(
            lambda: oriented_selection_frame(window, "Rectangle")
        )
        origin = (
            center_x - INITIAL["x"] - INITIAL["width"] / 2,
            center_y - INITIAL["y"] - INITIAL["height"] / 2,
        )
        yield RectangleHistory(window, snapshot, origin, case)


@pytest.mark.parametrize("case,changes", CASES, ids=[case for case, _ in CASES])
def test_rectangle_undo_redo(rectangle_editor, changes):
    with replay_stage("initial"):
        rectangle_editor.check({})
    with replay_stage("initial edit"):
        rectangle_editor.edit(changes)
        rectangle_editor.check(changes)
    with replay_stage("undo"):
        rectangle_editor.undo()
        rectangle_editor.check({})
    with replay_stage("redo"):
        rectangle_editor.redo()
        rectangle_editor.check(changes)
