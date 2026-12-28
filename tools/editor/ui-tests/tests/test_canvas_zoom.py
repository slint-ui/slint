# Copyright © SixtyFPS GmbH <info@slint.dev>
# SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

# cspell:ignore getpixel AZERTY


import math

import pytest
import slint_testing
from canvas_interactions import (
    center,
    center_canvas_selection,
    hover_fixture_element,
    manual_drag,
    manual_radius_drag,
    manual_rotation_drag,
    radius_handle,
    rotation_delta,
    zoom_canvas,
)
from editor_sync import wait_for_source
from inspector_interactions import inspector_field
from slint_testing import keys
from source_snapshot import SourceSnapshot, replace_once
from ui_assertions import expect
from ui_driver import (
    element,
    file_row,
    first_window,
    launch_editor,
    press_key,
    press_keys,
    press_shortcut,
    query,
    screenshot,
    select_outline_row,
    wait_until,
)

ZOOM_LEVELS = [25, 50, 75, 100, 125, 150, 200, 300, 400]


def expected_fit_zoom(
    canvas: slint_testing.Element, width: float, height: float
) -> int:
    fit = min((canvas.size.width - 64) / width, (canvas.size.height - 64) / height)
    return max((level for level in ZOOM_LEVELS if level / 100 <= fit), default=25)


@pytest.mark.parametrize("percent", [25, 50, 75, 100, 125, 150, 200, 300, 400])
def test_zoom_scales_content_and_preserves_controls(
    editor_binary, editor_environment, fixture_project, percent
):
    source = fixture_project / "Main.slint"
    original = SourceSnapshot.capture(fixture_project)
    with launch_editor(editor_binary, editor_environment, source) as editor:
        wait_for_source(source, source.read_bytes())
        window = first_window(editor)
        select_outline_row(window, "root-rectangle")
        center_canvas_selection(window)
        initial_center = center(element(window, "Selected Rectangle"))
        zoom_canvas(window, percent)
        frame = element(window, "Selected Rectangle")
        assert center(frame).x == pytest.approx(initial_center.x)
        assert center(frame).y == pytest.approx(initial_center.y)
        assert frame.size.width == pytest.approx(180 * percent / 100)
        assert frame.size.height == pytest.approx(120 * percent / 100)
        handle = element(window, "Rectangle resize top-left")
        assert handle.size.width == pytest.approx(12)
        assert handle.size.height == pytest.approx(12)
        assert center(handle).x == pytest.approx(frame.absolute_position.x)
        assert center(handle).y == pytest.approx(frame.absolute_position.y)
        canvas = element(window, "Editor canvas")
        window.dispatch_event(
            slint_testing.PointerMoveEvent(
                slint_testing.LogicalPosition(
                    x=canvas.absolute_position.x + 10,
                    y=canvas.absolute_position.y + 10,
                )
            )
        )
        rendered = screenshot(window)
        scale = rendered.width / window.root_element.size.width
        row = round((frame.absolute_position.y + frame.size.height * 0.75) * scale)
        left = round(frame.absolute_position.x * scale)
        right = round((frame.absolute_position.x + frame.size.width) * scale)
        blue_pixels = sum(
            rendered.getpixel((x, row)) == (37, 99, 235) for x in range(left, right)
        )
        assert blue_pixels / scale == pytest.approx(180 * percent / 100, abs=2)
        if percent in (25, 400):
            for _ in range(3):
                press_shortcut(window, keys.Control, "-" if percent == 25 else "+")
            assert canvas.accessible_value == f"{percent}%"
            zoom_canvas(window, 400 if percent == 25 else 25)
        press_shortcut(window, keys.Control, "0")
        expect(frame).to_have_geometry(width=pytest.approx(180))
        original.assert_unchanged()


@pytest.mark.parametrize("modifiers", [(keys.Control,), (keys.Control, keys.Shift)])
@pytest.mark.parametrize(
    ("file_name", "row", "width", "height", "angle_degrees"),
    [
        ("Main.slint", "root-rectangle", 180, 120, 0),
        ("RotatedCanvasCases.slint", "rotated-free-rectangle", 140, 96, 30),
    ],
)
def test_zoom_to_selection_uses_largest_fitting_level(
    editor_binary,
    editor_environment,
    fixture_project,
    file_name,
    row,
    width,
    height,
    angle_degrees,
    modifiers,
):
    source = fixture_project / file_name
    original = SourceSnapshot.capture(fixture_project)
    with launch_editor(editor_binary, editor_environment, source) as editor:
        wait_for_source(source, source.read_bytes())
        window = first_window(editor)
        select_outline_row(window, row)
        canvas = element(window, "Editor canvas")
        angle = math.radians(angle_degrees)
        bounds_width = width * abs(math.cos(angle)) + height * abs(math.sin(angle))
        bounds_height = width * abs(math.sin(angle)) + height * abs(math.cos(angle))
        expected = expected_fit_zoom(canvas, bounds_width, bounds_height)
        press_shortcut(window, *modifiers, "2")
        expect(canvas).to_have_value(f"{expected}%")
        frame = element(window, "Selected Rectangle")
        assert center(frame).x == pytest.approx(center(canvas).x)
        assert center(frame).y == pytest.approx(center(canvas).y)
        original.assert_unchanged()


@pytest.mark.parametrize("shift", [keys.Shift, keys.ShiftR])
@pytest.mark.parametrize(
    ("row", "label", "old", "new"),
    [
        (
            "root-rectangle",
            "Width",
            b"width: 180px;\n        height: 120px;",
            b"width: 2px;\n        height: 120px;",
        ),
        (
            "root-text",
            "Text content",
            b'text: "Fixture text";',
            b'text: "2";',
        ),
    ],
)
def test_shift_two_types_in_inspector_without_zooming(
    editor_binary,
    editor_environment,
    fixture_project,
    shift,
    row,
    label,
    old,
    new,
):
    source = fixture_project / "Main.slint"
    baseline = source.read_bytes()
    original = SourceSnapshot.capture(fixture_project)
    with launch_editor(editor_binary, editor_environment, source) as editor:
        wait_for_source(source, baseline)
        window = first_window(editor)
        select_outline_row(window, row)
        field = inspector_field(window, label, slint_testing.AccessibleRole.TextInput)
        field.single_click(slint_testing.PointerEventButton.Left)
        press_shortcut(window, keys.Control, "a")
        # Belgian AZERTY produces "2" with Shift held.
        press_shortcut(window, shift, "2")
        expect(field).to_have_value("2")
        expect(element(window, "Editor canvas")).to_have_value("100%")
        press_key(window, keys.Tab)
        original.wait_for_applied(replace_once(baseline, old, new))


def test_zoom_to_selection_centers_canvas_when_unselected(
    editor_binary, editor_environment, fixture_project
):
    source = fixture_project / "Main.slint"
    original = SourceSnapshot.capture(fixture_project)
    with launch_editor(editor_binary, editor_environment, source) as editor:
        wait_for_source(source, source.read_bytes())
        window = first_window(editor)
        select_outline_row(window, "root-rectangle")
        element(window, "Selected Rectangle")
        canvas = element(window, "Editor canvas")
        clear_point = slint_testing.LogicalPosition(
            x=canvas.absolute_position.x + 10,
            y=canvas.absolute_position.y + 10,
        )
        button = slint_testing.PointerEventButton.Left
        window.dispatch_event(slint_testing.PointerPressEvent(clear_point, button))
        window.dispatch_event(slint_testing.PointerReleaseEvent(clear_point, button))
        expect(query(window, "Selected Rectangle")).to_be_hidden()
        target = center(canvas)
        window.dispatch_event(
            slint_testing.PointerScrolledEvent(target, delta_x=80, delta_y=-120)
        )
        artboard = element(window, "Artboard", role=slint_testing.AccessibleRole.Region)
        assert center(artboard).x != pytest.approx(target.x)
        assert center(artboard).y != pytest.approx(target.y)
        press_shortcut(window, keys.Control, "2")
        wait_until(
            lambda: (
                center(artboard).x == pytest.approx(target.x)
                and center(artboard).y == pytest.approx(target.y)
            )
        )
        assert canvas.accessible_value == "100%"
        zoom_canvas(window, 125)
        press_shortcut(window, keys.Control, "2")
        assert canvas.accessible_value == "125%"
        original.assert_unchanged()


@pytest.mark.parametrize(
    "operation,percent",
    [("move", 50), ("move", 125), ("resize", 125), ("resize", 200)],
)
def test_zoomed_drag_writes_document_units(
    editor_binary, editor_environment, fixture_project, percent, operation
):
    source = fixture_project / "Main.slint"
    baseline = source.read_bytes()
    original = SourceSnapshot.capture(fixture_project)
    with launch_editor(editor_binary, editor_environment, source) as editor:
        wait_for_source(source, baseline)
        window = first_window(editor)
        select_outline_row(window, "root-rectangle")
        center_canvas_selection(window)
        zoom_canvas(window, percent)
        label = (
            "Rectangle move handle"
            if operation == "move"
            else "Rectangle resize bottom-right"
        )
        handle = element(window, label)
        manual_drag(window, handle, 20 * percent / 100, 16 * percent / 100, original)
        old, new = (
            (b"x: 40px;\n        y: 40px;", b"x: 60px;\n        y: 56px;")
            if operation == "move"
            else (
                b"width: 180px;\n        height: 120px;",
                b"width: 200px;\n        height: 136px;",
            )
        )
        expected = replace_once(baseline, old, new)
        original.wait_for_applied(expected)
        press_shortcut(window, keys.Control, "z")
        original.wait_for_applied(baseline)
        press_shortcut(window, keys.Control, keys.Shift, "z")
        original.wait_for_applied(expected)


@pytest.mark.parametrize("percent", [50, 200])
def test_canvas_scroll_and_space_pan(
    editor_binary, editor_environment, fixture_project, percent
):
    source = fixture_project / "Main.slint"
    original = SourceSnapshot.capture(fixture_project)
    with launch_editor(editor_binary, editor_environment, source) as editor:
        wait_for_source(source, source.read_bytes())
        window = first_window(editor)
        select_outline_row(window, "root-rectangle")
        center_canvas_selection(window)
        zoom_canvas(window, percent)
        frame = element(window, "Selected Rectangle")
        canvas = element(window, "Editor canvas")
        start = center(canvas)
        before = frame.absolute_position
        window.dispatch_event(
            slint_testing.PointerScrolledEvent(start, delta_x=24, delta_y=32)
        )
        expect.poll(
            lambda: (frame.absolute_position.x, frame.absolute_position.y),
            message="selection position after canvas scroll",
        ).to_equal((pytest.approx(before.x + 24), pytest.approx(before.y + 32)))
        # Clicking the canvas frame gives the editor keyboard focus.
        handle = element(window, "Rectangle move handle")
        point = center(handle)
        button = slint_testing.PointerEventButton.Left
        window.dispatch_event(slint_testing.PointerPressEvent(point, button))
        window.dispatch_event(slint_testing.PointerReleaseEvent(point, button))
        window.dispatch_event(slint_testing.KeyPressedEvent(text=keys.Space))
        window.dispatch_event(slint_testing.PointerPressEvent(start, button))
        end = slint_testing.LogicalPosition(x=start.x + 30, y=start.y + 20)
        window.dispatch_event(slint_testing.PointerMoveEvent(end))
        assert frame.absolute_position.x == pytest.approx(before.x + 54)
        assert frame.absolute_position.y == pytest.approx(before.y + 52)
        press_key(window, keys.Escape)
        window.dispatch_event(slint_testing.PointerReleaseEvent(end, button))
        window.dispatch_event(slint_testing.KeyReleasedEvent(text=keys.Space))
        assert frame.absolute_position.x == pytest.approx(before.x + 24)
        original.assert_unchanged()


@pytest.mark.parametrize(
    ("file_name", "row"),
    [
        ("Main.slint", "root-rectangle"),
        ("RotatedCanvasCases.slint", "rotated-free-rectangle"),
    ],
)
def test_middle_drag_pans_without_editing(
    editor_binary, editor_environment, fixture_project, file_name, row
):
    source = fixture_project / file_name
    original = SourceSnapshot.capture(fixture_project)
    with launch_editor(editor_binary, editor_environment, source) as editor:
        wait_for_source(source, source.read_bytes())
        window = first_window(editor)
        select_outline_row(window, row)
        center_canvas_selection(window)
        frame = element(window, "Selected Rectangle")
        left = slint_testing.PointerEventButton.Left

        before = frame.absolute_position
        start = center(element(window, "Rectangle move handle"))
        end = slint_testing.LogicalPosition(x=start.x + 30, y=start.y - 20)
        window.drag_and_drop(start, end, slint_testing.PointerEventButton.Middle)
        assert frame.absolute_position.x == pytest.approx(before.x + 30)
        assert frame.absolute_position.y == pytest.approx(before.y - 20)

        canvas = element(window, "Editor canvas")
        blank = slint_testing.LogicalPosition(
            x=canvas.absolute_position.x + 10, y=canvas.absolute_position.y + 10
        )
        window.dispatch_event(slint_testing.PointerPressEvent(blank, left))
        window.dispatch_event(slint_testing.PointerReleaseEvent(blank, left))
        expect(query(window, "Selected Rectangle")).to_be_hidden()
        original.assert_unchanged()


def test_middle_drag_hover_follows_pointer(
    editor_binary, editor_environment, fixture_project
):
    source = fixture_project / "Main.slint"
    original = SourceSnapshot.capture(fixture_project)
    with launch_editor(editor_binary, editor_environment, source) as editor:
        wait_for_source(source, source.read_bytes())
        window = first_window(editor)
        start = center(hover_fixture_element(window, "Text"))
        middle = slint_testing.PointerEventButton.Middle
        end = slint_testing.LogicalPosition(x=start.x + 130, y=start.y)
        window.dispatch_event(slint_testing.PointerPressEvent(start, middle))
        window.dispatch_event(slint_testing.PointerMoveEvent(end))
        element(window, "Hovered Text")
        expect(query(window, "Hovered Rectangle")).to_be_hidden()
        window.dispatch_event(slint_testing.PointerReleaseEvent(end, middle))
        original.assert_unchanged()


@pytest.mark.parametrize("axis", ["vertical", "horizontal"])
def test_shift_wheel_zooms_around_pointer(
    editor_binary, editor_environment, fixture_project, axis
):
    source = fixture_project / "Main.slint"
    original = SourceSnapshot.capture(fixture_project)
    with launch_editor(editor_binary, editor_environment, source) as editor:
        wait_for_source(source, source.read_bytes())
        window = first_window(editor)
        select_outline_row(window, "root-rectangle")
        center_canvas_selection(window)
        frame = element(window, "Selected Rectangle")
        canvas = element(window, "Editor canvas")
        before = frame.absolute_position
        pointer = slint_testing.LogicalPosition(x=before.x + 30, y=before.y + 20)

        def shift_wheel(delta: float) -> None:
            window.dispatch_event(slint_testing.KeyPressedEvent(text=keys.Shift))
            window.dispatch_event(
                slint_testing.PointerScrolledEvent(
                    pointer,
                    delta_x=delta if axis == "horizontal" else 0,
                    delta_y=delta if axis == "vertical" else 0,
                )
            )
            window.dispatch_event(slint_testing.KeyReleasedEvent(text=keys.Shift))

        shift_wheel(120)
        expect(canvas).to_have_value("125%")
        assert frame.size.width == pytest.approx(180 * 1.25)
        assert frame.absolute_position.x == pytest.approx(pointer.x - 30 * 1.25)
        assert frame.absolute_position.y == pytest.approx(pointer.y - 20 * 1.25)
        shift_wheel(-120)
        shift_wheel(-120)
        expect(canvas).to_have_value("75%")
        assert frame.absolute_position.x == pytest.approx(pointer.x - 30 * 0.75)
        assert frame.absolute_position.y == pytest.approx(pointer.y - 20 * 0.75)
        original.assert_unchanged()


def test_zoom_during_inline_edit_preserves_text(
    editor_binary, editor_environment, fixture_project
):
    source = fixture_project / "Main.slint"
    baseline = source.read_bytes()
    original = SourceSnapshot.capture(fixture_project)
    with launch_editor(editor_binary, editor_environment, source) as editor:
        wait_for_source(source, baseline)
        window = first_window(editor)
        select_outline_row(window, "root-text")
        element(window, "Text move handle").double_click(
            slint_testing.PointerEventButton.Left
        )
        text = element(window, "Inline text editor")
        press_keys(window, "Hello ")
        press_shortcut(window, keys.Control, "=")
        expect(text).to_have_geometry(width=pytest.approx(225))
        press_keys(window, "world")
        press_key(window, keys.Return)
        original.wait_for_applied(
            replace_once(baseline, b'text: "Fixture text";', b'text: "Hello world";')
        )


def test_inline_text_scales_at_200_percent(
    editor_binary, editor_environment, fixture_project, tmp_path
):
    source = fixture_project / "Main.slint"
    baseline = source.read_bytes()
    original = SourceSnapshot.capture(fixture_project)
    with launch_editor(editor_binary, editor_environment, source) as editor:
        wait_for_source(source, baseline)
        window = first_window(editor)
        select_outline_row(window, "root-text")
        center_canvas_selection(window, "Text")
        zoom_canvas(window, 200)
        element(window, "Text move handle").double_click(
            slint_testing.PointerEventButton.Left
        )
        text = element(window, "Inline text editor")
        assert text.size.width == pytest.approx(360)
        assert text.size.height == pytest.approx(96)
        screenshot(window).save(tmp_path / "inline-text-200.png")
        press_key(window, keys.Escape)
        original.assert_unchanged()


@pytest.mark.parametrize(
    "operation,percent",
    [("radius", 50), ("radius", 125), ("rotation", 125), ("rotation", 200)],
)
def test_zoomed_radius_and_rotation(
    editor_binary, editor_environment, fixture_project, percent, operation
):
    source = fixture_project / "Main.slint"
    baseline = source.read_bytes()
    original = SourceSnapshot.capture(fixture_project)
    with launch_editor(editor_binary, editor_environment, source) as editor:
        wait_for_source(source, baseline)
        window = first_window(editor)
        select_outline_row(window, "root-rectangle")
        center_canvas_selection(window)
        zoom_canvas(window, percent)
        if operation == "radius":
            # Figma measures from the pointer even when the fixed handle inset exceeds the scaled radius.
            radius = 32 if percent == 50 else 20
            manual_radius_drag(
                window,
                radius_handle(window, "top-left"),
                8 * percent / 100,
                8 * percent / 100,
                original,
            )
            expected = replace_once(
                baseline,
                b"        border-radius: 12px;",
                f"        border-radius: {radius}px;".encode(),
            )
        else:
            handle = element(window, "Rectangle rotate top-left")
            dx, dy = rotation_delta(window, handle, 15, kind="Rectangle")
            manual_rotation_drag(
                window, handle, dx, dy, original, kind="Rectangle", target_angle=15
            )
            # Rotation adds a property; wait for a complete applied source before undoing it.
            expected = replace_once(
                baseline,
                b"        x: 40px;\n        y: 40px;",
                b"        x: 40px;\n        y: 40px;\n        transform-rotation: 15deg;",
            )
        original.wait_for_applied(expected)
        press_shortcut(window, keys.Control, "z")
        original.wait_for_applied(baseline)


def test_zoom_is_blocked_during_resize(
    editor_binary, editor_environment, fixture_project
):
    source = fixture_project / "Main.slint"
    original = SourceSnapshot.capture(fixture_project)
    with launch_editor(editor_binary, editor_environment, source) as editor:
        wait_for_source(source, source.read_bytes())
        window = first_window(editor)
        select_outline_row(window, "root-rectangle")
        handle = element(window, "Rectangle resize bottom-right")
        start = center(handle)
        button = slint_testing.PointerEventButton.Left
        window.dispatch_event(slint_testing.PointerPressEvent(start, button))
        press_shortcut(window, keys.Control, "+")
        press_shortcut(window, keys.Control, "2")
        assert element(window, "Editor canvas").accessible_value == "100%"
        window.dispatch_event(slint_testing.PointerReleaseEvent(start, button))
        zoom_canvas(window, 125)
        original.assert_unchanged()


def test_view_survives_reload_and_document_switch(
    editor_binary, editor_environment, fixture_project
):
    source = fixture_project / "Main.slint"
    baseline = source.read_bytes()
    original = SourceSnapshot.capture(fixture_project)
    with launch_editor(editor_binary, editor_environment, source) as editor:
        wait_for_source(source, baseline)
        window = first_window(editor)
        select_outline_row(window, "root-rectangle")
        center_canvas_selection(window)
        zoom_canvas(window, 200)
        frame = element(window, "Selected Rectangle")
        before = frame.absolute_position
        expected = replace_once(baseline, b'"Fixture text"', b'"Reloaded"')
        source.write_bytes(expected)
        original.wait_for_applied(expected)
        select_outline_row(window, "root-rectangle")
        frame = element(window, "Selected Rectangle")
        assert frame.absolute_position.x == pytest.approx(before.x)
        assert frame.absolute_position.y == pytest.approx(before.y)
        assert frame.size.width == pytest.approx(360)
        file_row(
            window, fixture_project / "Sibling.slint"
        ).invoke_accessible_default_action()
        element(window, "sibling-rectangle", role=slint_testing.AccessibleRole.ListItem)
        assert element(window, "Editor canvas").accessible_value == "200%"
        file_row(window, source).invoke_accessible_default_action()
        select_outline_row(window, "root-rectangle")
        frame = element(window, "Selected Rectangle")
        assert frame.absolute_position.x == pytest.approx(before.x)
        assert frame.absolute_position.y == pytest.approx(before.y)
        assert frame.size.width == pytest.approx(360)


@pytest.mark.parametrize("percent", [50, 200])
def test_navigation_keeps_gradient_picker_open(
    editor_binary, editor_environment, fixture_project, percent
):
    from gradient_interactions import click, control, gesture, shifted

    source = fixture_project / "Main.slint"
    source.write_bytes(
        source.read_bytes().replace(
            b"background: #2563eb;", b"background: @linear-gradient(90deg, red, blue);"
        )
    )
    original = SourceSnapshot.capture(fixture_project)
    expected = source.read_bytes().replace(
        b"@linear-gradient(90deg, red, blue)",
        b"@linear-gradient(90deg, #ff0000 0%, #0000ff 100%)",
    )
    with launch_editor(editor_binary, editor_environment, source) as editor:
        wait_for_source(source, source.read_bytes())
        window = first_window(editor)
        select_outline_row(window, "root-rectangle")
        center_canvas_selection(window)
        click(window, "Rectangle background color picker")
        initial = control(window, "Gradient start").size
        zoom_canvas(window, percent)
        start = control(window, "Gradient start")
        assert start.size.width == pytest.approx(initial.width)
        assert start.size.height == pytest.approx(initial.height)
        point = center(start)
        gesture(window, point, point)
        window.dispatch_event(slint_testing.KeyPressedEvent(text=keys.Space))
        button = slint_testing.PointerEventButton.Left
        window.dispatch_event(slint_testing.PointerPressEvent(point, button))
        end = shifted(point, x=24, y=32)
        window.dispatch_event(slint_testing.PointerMoveEvent(end))
        window.dispatch_event(slint_testing.PointerReleaseEvent(end, button))
        window.dispatch_event(slint_testing.KeyReleasedEvent(text=keys.Space))
        moved = center(control(window, "Gradient start"))
        assert moved.x == pytest.approx(point.x + 24)
        assert moved.y == pytest.approx(point.y + 32)
        window.dispatch_event(slint_testing.PointerMoveEvent(moved))
        window.dispatch_event(
            slint_testing.PointerScrolledEvent(moved, delta_x=-12, delta_y=-16)
        )
        moved_again = center(control(window, "Gradient start"))
        assert moved_again.x == pytest.approx(point.x + 12)
        assert moved_again.y == pytest.approx(point.y + 16)
        click(window, "Close Fill")
        original.wait_for_applied(expected, source.name)


def drag_slider(
    window: slint_testing.Window, start: slint_testing.LogicalPosition, x: float
) -> None:
    button = slint_testing.PointerEventButton.Left
    end = slint_testing.LogicalPosition(x=x, y=start.y)
    window.dispatch_event(slint_testing.PointerPressEvent(start, button))
    window.dispatch_event(slint_testing.PointerMoveEvent(end))
    window.dispatch_event(slint_testing.PointerReleaseEvent(end, button))


def test_zoom_slider_covers_the_zoom_range(
    editor_binary, editor_environment, fixture_project
):
    source = fixture_project / "Main.slint"
    original = SourceSnapshot.capture(fixture_project)
    with launch_editor(editor_binary, editor_environment, source) as editor:
        wait_for_source(source, source.read_bytes())
        window = first_window(editor)
        canvas = element(window, "Editor canvas")
        slider = element(window, "Zoom", role=slint_testing.AccessibleRole.Slider)
        expect(slider).to_have_value("100")
        start = center(slider)
        left = slider.absolute_position.x
        right = left + slider.size.width
        drag_slider(window, start, right)
        expect(canvas).to_have_value("400%")
        expect(slider).to_have_value("400")
        press_key(window, keys.LeftArrow)
        expect(canvas).to_have_value("395%")
        press_shortcut(window, keys.Control, "-")
        expect(canvas).to_have_value("300%")
        drag_slider(window, start, left)
        expect(canvas).to_have_value("25%")
        press_shortcut(window, keys.Control, "0")
        expect(slider).to_have_value("100")
        original.assert_unchanged()
