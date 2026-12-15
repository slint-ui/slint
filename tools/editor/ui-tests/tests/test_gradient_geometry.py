# Copyright © SixtyFPS GmbH <info@slint.dev>
# SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

import math
from pathlib import Path

import pytest
import slint_testing
from editor_sync import wait_for_source
from gradient_interactions import (
    around,
    center,
    control,
    gesture,
    gradient_document,
    open_gradient,
    picker_field,
    picker_panel,
    shifted,
)
from gradient_interactions import click as click_picker_button
from inspector_interactions import inspector_field
from slint_testing import keys
from source_snapshot import SourceSnapshot, replace_once, wait_for_source_change
from ui_assertions import expect
from ui_driver import (
    double_click_at,
    element,
    elements,
    first_window,
    launch_editor,
    select_outline_row,
    wait_until,
)

pytestmark = pytest.mark.usefixtures("canvas_scene_directory")


@pytest.mark.parametrize("kind", ["radial", "conic"])
def test_custom_gradient_geometry_uses_layout_size(
    editor_binary: Path,
    editor_environment: dict[str, str],
    tmp_path: Path,
    kind: str,
) -> None:
    source_file = tmp_path / "LayoutGradient.slint"
    gradient = (
        "@radial-gradient(circle, red 0%, blue 100%)"
        if kind == "radial"
        else "@conic-gradient(from 0deg, red 0deg, blue 360deg)"
    )
    source = f"""export component LayoutGradient inherits Window {{
    width: 400px;
    height: 400px;
    VerticalLayout {{
        fill := Rectangle {{
            background: {gradient};
        }}
    }}
}}
"""
    source_file.write_text(source)
    with launch_editor(editor_binary, editor_environment, source_file) as editor:
        wait_for_source(source_file, source_file.read_bytes())
        window = first_window(editor)
        select_outline_row(window, "fill")
        rectangle = wait_until(
            lambda: next(iter(elements(window, id="LayoutGradient::fill")), None)
        )
        assert rectangle.size.width == pytest.approx(400)
        assert rectangle.size.height == pytest.approx(400)

        def field(label, role):
            return element(window, label, role=role)

        field(
            "Rectangle background color picker", slint_testing.AccessibleRole.Button
        ).invoke_accessible_default_action()
        geometry = (
            radial_geometry(window, "LayoutGradient::fill")
            if kind == "radial"
            else conic_geometry(window, element_id="LayoutGradient::fill")
        )
        assert geometry == pytest.approx(
            (200, 200, math.hypot(200, 200) if kind == "radial" else 160), abs=0.001
        )
        click_picker_button(window, "Close Fill")
        assert source_file.read_text() == source


@pytest.mark.parametrize("kind", ["linear", "radial", "conic"])
@pytest.mark.parametrize("target", ["text", "root"])
def test_non_canvas_gradient_keeps_numeric_geometry(
    editor_binary, editor_environment, tmp_path, kind, target
):
    from ui_driver import press_key

    prefix = {"linear": "36deg", "radial": "circle", "conic": "from 36deg"}[kind]
    stops = "red 0deg, blue 360deg" if kind == "conic" else "red 0%, blue 100%"
    file = tmp_path / "TextGradient.slint"
    file.write_text(f"""export component TextGradient inherits Window {{
    width: 400px;
    height: 400px;
    background: @{kind}-gradient({prefix}, {stops});
    label := Text {{
        width: 200px;
        height: 200px;
        text: "Gradient";
        color: @{kind}-gradient({prefix}, {stops});
    }}
}}
""")
    original = SourceSnapshot.capture(tmp_path)
    with launch_editor(editor_binary, editor_environment, file) as editor:
        wait_for_source(file, file.read_bytes())
        window = first_window(editor)
        if target == "text":
            select_outline_row(window, "label")
        else:
            outline = element(window, "Current file outline")
            root_row = (
                outline.query_descendants()
                .match_accessible_role(slint_testing.AccessibleRole.ListItem)
                .find_all()[0]
            )
            root_row.invoke_accessible_default_action()
        picker = (
            "Text color color picker"
            if target == "text"
            else "Root background color picker"
        )
        inspector_field(
            window, picker, slint_testing.AccessibleRole.Button
        ).invoke_accessible_default_action()
        assert not elements(window, "Gradient center handle")
        assert not elements(window, "Gradient start")
        assert not elements(window, "Gradient angle degrees")
        if kind != "linear":
            set_picker_mode(window, "Gradient center", "Custom")
            picker_field(window, "Gradient center X").accessible_value = "37"
            picker_field(window, "Gradient center Y").accessible_value = "61"
        if kind == "radial":
            set_picker_mode(window, "Gradient radius mode", "Custom")
            picker_field(window, "Gradient radius X").accessible_value = "95"
            picker_field(window, "Gradient radius Y").accessible_value = "95"
        labels = [
            text.accessible_label
            for text in window.root_element.query_descendants()
            .match_accessible_role(slint_testing.AccessibleRole.Text)
            .find_all()
        ]
        assert "px" not in labels
        assert "X / Y px" not in labels
        click_picker_button(window, "Edit stop 2 color")
        click_picker_button(window, "Close Stop color")
        press_key(window, keys.Space)
        picker_field(window, "Hex color")
        click_picker_button(window, "Close Stop color")
        click_picker_button(window, "Close Fill")
        geometry = {
            "linear": "36deg",
            "radial": "ellipse 95px 95px at 37px 61px",
            "conic": "from 36deg at 37px 61px",
        }[kind]
        saved_stops = (
            "#ff0000 0deg, #0000ff 360deg"
            if kind == "conic"
            else "#ff0000 0%, #0000ff 100%"
        )
        property_name = "color" if target == "text" else "background"
        saved = replace_once(
            original.sources[Path(file.name)],
            f"{property_name}: @{kind}-gradient({prefix}, {stops});".encode(),
            f"{property_name}: @{kind}-gradient({geometry}, {saved_stops});".encode(),
        )
        if kind == "linear":
            saved = original.sources[Path(file.name)]
        original.wait_for_applied(saved, file.name)
        click_picker_button(window, picker)
        click_picker_button(window, "Add gradient stop")
        press_key(window, keys.Escape)
        assert file.read_bytes() == saved


def test_non_canvas_ellipse_radii_can_be_edited(
    editor_binary, editor_environment, tmp_path
):
    file = tmp_path / "TextEllipse.slint"
    file.write_text("""export component TextEllipse inherits Window {
    width: 400px;
    height: 400px;
    label := Text {
        text: "Gradient";
        color: @radial-gradient(ellipse 90px 40px, red 0%, blue 100%);
    }
}
""")
    original = SourceSnapshot.capture(tmp_path)
    with launch_editor(editor_binary, editor_environment, file) as editor:
        wait_for_source(file, file.read_bytes())
        window = first_window(editor)
        select_outline_row(window, "label")
        inspector_field(
            window, "Text color color picker", slint_testing.AccessibleRole.Button
        ).invoke_accessible_default_action()
        assert not elements(window, "Gradient shape")
        picker_field(window, "Gradient radius X").accessible_value = "120"
        picker_field(window, "Gradient radius Y").accessible_value = "55"
        click_picker_button(window, "Close Fill")
        saved = wait_for_source_change(file, original.sources[Path(file.name)])
        assert b"@radial-gradient(ellipse 120px 55px," in saved
        original.wait_for_applied(saved, file.name)


def set_picker_mode(window, label, value):
    picker_field(
        window, label, slint_testing.AccessibleRole.Combobox
    ).accessible_value = value


@pytest.mark.parametrize("loaded_custom", [False, True])
def test_custom_geometry_survives_mode_changes(
    editor_binary, editor_environment, tmp_path, loaded_custom
):
    from ui_driver import press_key

    expression = (
        "@radial-gradient(circle 95px at 37px 61px, red 0%, blue 100%)"
        if loaded_custom
        else "@radial-gradient(circle, red 0%, blue 100%)"
    )
    file = gradient_document(tmp_path, expression)
    original = SourceSnapshot.capture(tmp_path)
    with launch_editor(editor_binary, editor_environment, file) as editor:
        wait_for_source(file, file.read_bytes())
        window = first_window(editor)
        select_outline_row(window, "fill")
        open_gradient(window)
        if not loaded_custom:
            set_radial_geometry(window, 37, 61, 95)
        set_picker_mode(window, "Gradient type", "Conic")
        set_conic_center(window, 83, 109)
        set_picker_mode(window, "Gradient type", "Radial")
        assert radial_geometry(window) == pytest.approx((37, 61, 95), abs=0.001)
        set_picker_mode(window, "Gradient type", "Conic")
        assert conic_geometry(window)[:2] == pytest.approx((83, 109), abs=0.001)
        press_key(window, keys.Escape)
        original.assert_unchanged()


@pytest.mark.parametrize("kind", ["linear", "radial", "conic"])
def test_stop_precision_survives_save_and_reopen(
    editor_binary, editor_environment, tmp_path, kind
):
    prefix = {"linear": "90deg", "radial": "circle", "conic": "from 0deg"}[kind]
    unit = "deg" if kind == "conic" else "%"
    expression = f"@{kind}-gradient({prefix}, #ff0000 0{unit} - 12.345678{unit}, #00ff0080 33.333333{unit}, blue 33.333333{unit}, white 123.456789{unit})"
    file = gradient_document(tmp_path, expression)
    snapshot = SourceSnapshot.capture(tmp_path)
    with launch_editor(editor_binary, editor_environment, file) as editor:
        wait_for_source(file, file.read_bytes())
        window = first_window(editor)
        select_outline_row(window, "fill")

        def save():
            picker_field(
                window, "Close Fill", slint_testing.AccessibleRole.Button
            ).invoke_accessible_default_action()
            content = wait_for_source_change(file, snapshot.sources[Path(file.name)])
            snapshot.wait_for_applied(content, file.name)
            return content

        open_gradient(window)
        if kind != "linear":
            picker_field(window, "Stop 2 position").accessible_value = "33.333333"
        if kind == "linear":
            click_picker_button(window, "Edit stop 1 color")
            picker_field(window, "Hex color").accessible_value = "#ff0100"
        elif kind == "radial":
            click_picker_button(window, "Gradient center handle")
            from ui_driver import press_key

            press_key(window, keys.RightArrow)
        else:
            rotate_conic(window, 0, 45)
        first = save()
        assert b"33.33%" not in first
        assert b"33.3333" in first
        select_outline_row(window, "fill")
        open_gradient(window)
        if kind == "linear":
            click_picker_button(window, "Edit stop 1 color")
            picker_field(window, "Hex color").accessible_value = "#ff0200"
        elif kind == "radial":
            click_picker_button(window, "Gradient center handle")
            press_key(window, keys.RightArrow)
        else:
            rotate_conic(window, 45, 46)
        picker_field(
            window, "Close Fill", slint_testing.AccessibleRole.Button
        ).invoke_accessible_default_action()
        second = wait_for_source_change(file, first)
        snapshot.wait_for_applied(second, file.name)
        if kind == "linear":
            import re

            assert re.findall(rb"[-0-9.]+%", first) == re.findall(rb"[-0-9.]+%", second)
        else:
            assert first.split(b",", 1)[1] == second.split(b",", 1)[1]


@pytest.mark.parametrize("kind", ["linear", "radial", "conic"])
def test_picker_crossing_keeps_canvas_identity_and_orders_rows(
    editor_binary, editor_environment, tmp_path, kind
):
    from ui_driver import press_key

    units = 360 if kind == "conic" else 100
    suffix = "deg" if kind == "conic" else "%"
    prefix = {"linear": "90deg", "radial": "circle", "conic": "from 0deg"}[kind]
    file = gradient_document(
        tmp_path,
        f"@{kind}-gradient({prefix}, red 0{suffix}, #0000ff80 {units * 0.4}{suffix}, lime {units * 0.6}{suffix}, white {units}{suffix})",
    )
    original = SourceSnapshot.capture(tmp_path)
    with launch_editor(editor_binary, editor_environment, file) as editor:
        wait_for_source(file, file.read_bytes())
        window = first_window(editor)
        select_outline_row(window, "fill")
        open_gradient(window)
        role = slint_testing.AccessibleRole.Slider
        left = center(control(window, "Gradient stop 1", role))
        right = center(control(window, "Gradient stop 4", role))
        start = center(control(window, "Gradient stop 2", role))
        button = slint_testing.PointerEventButton.Left
        window.dispatch_event(slint_testing.PointerPressEvent(start, button))
        for position in [0.65, 0.85, 0.3, 0.75]:
            point = shifted(left, x=(right.x - left.x) * position)
            window.dispatch_event(slint_testing.PointerMoveEvent(point))
            assert float(
                picker_field(window, "Stop 2 position").accessible_value
            ) == pytest.approx(position * units, abs=0.01)
        window.dispatch_event(slint_testing.PointerReleaseEvent(point, button))
        assert (
            picker_field(window, "Stop 3 position").absolute_position.y
            < picker_field(window, "Stop 2 position").absolute_position.y
        )
        click_picker_button(window, "Edit stop 2 color")
        expect(picker_field(window, "Hex color")).to_have_value("0000FF")
        expect(picker_field(window, "Hex color opacity")).to_have_value("50")
        click_picker_button(window, "Close Stop color")
        click_picker_button(window, "Gradient stop 2")
        for key, offset in [
            (keys.RightArrow, 1),
            (keys.RightArrow, 2),
            (keys.LeftArrow, 1),
        ]:
            press_key(window, key)
            assert float(
                picker_field(window, "Stop 2 position").accessible_value
            ) == pytest.approx(units * 0.75 + offset, abs=0.01)
        click_picker_button(window, "Remove stop 1")
        click_picker_button(window, "Edit stop 1 color")
        expect(picker_field(window, "Hex color")).to_have_value("0000FF")
        expect(picker_field(window, "Hex color opacity")).to_have_value("50")
        press_key(window, keys.Escape)
        original.assert_unchanged()


@pytest.mark.parametrize("insert", [False, True])
def test_picker_pointer_cancel_restores_stops(
    editor_binary, editor_environment, tmp_path, insert
):
    file = gradient_document(
        tmp_path, "@linear-gradient(90deg, red 0%, blue 50%, white 100%)"
    )
    original = SourceSnapshot.capture(tmp_path)
    expected = file.read_bytes().replace(
        b"@linear-gradient(90deg, red 0%, blue 50%, white 100%)",
        b"@linear-gradient(90deg, #ff0000 0%, #0000ff 50%, #ffffff 100%)",
    )
    with launch_editor(editor_binary, editor_environment, file) as editor:
        wait_for_source(file, file.read_bytes())
        window = first_window(editor)
        select_outline_row(window, "fill")
        open_gradient(window)

        def picker_beside_field():
            panel = picker_panel(window, "main").absolute_rect
            field = control(window, "Rectangle background color picker").absolute_rect
            gap = field.x - panel.x - panel.width
            return (
                0 < gap < field.height and panel.y <= field.y < panel.y + panel.height
            )

        wait_until(picker_beside_field)
        role = slint_testing.AccessibleRole.Slider
        left = center(control(window, "Gradient stop 1", role))
        right = center(control(window, "Gradient stop 3", role))
        start = shifted(left, x=(right.x - left.x) * (0.25 if insert else 0.5))
        window.dispatch_event(
            slint_testing.PointerPressEvent(
                start, slint_testing.PointerEventButton.Left
            )
        )
        window.dispatch_event(slint_testing.PointerMoveEvent(right))
        window.dispatch_event(slint_testing.PointerExitedEvent())
        for index, position in enumerate([0, 50, 100], 1):
            assert (
                float(picker_field(window, f"Stop {index} position").accessible_value)
                == position
            )
        click_picker_button(window, "Close Fill")
        original.wait_for_applied(expected, file.name)


def test_stop_interactions_preserve_color_identity(
    editor_binary, editor_environment, tmp_path
):
    from ui_driver import press_key

    file = gradient_document(
        tmp_path, "@linear-gradient(90deg, red 0%, #0000ff80 50%, white 100%)"
    )
    original = SourceSnapshot.capture(tmp_path)
    with launch_editor(editor_binary, editor_environment, file) as editor:
        wait_for_source(file, file.read_bytes())
        window = first_window(editor)
        select_outline_row(window, "fill")
        open_gradient(window)
        left = center(control(window, "Gradient start"))
        right = center(control(window, "Gradient end"))
        insertion = shifted(left, x=(right.x - left.x) * 0.25)
        double_click_at(window, insertion)
        control(window, "Gradient stop 4")
        click_picker_button(window, "Edit stop 2 color")
        expect(picker_field(window, "Hex color")).to_have_value("AA0055")
        expect(picker_field(window, "Hex color opacity")).to_have_value("75")
        picker_field(window, "Hex color").accessible_value = "#00ff00b0"
        click_picker_button(window, "Close Stop color")
        original.assert_unchanged_now()
        start = center(control(window, "Gradient stop 2"))
        gesture(window, start, shifted(start, x=(right.x - left.x) * 0.5))
        click_picker_button(window, "Edit stop 2 color")
        expect(picker_field(window, "Hex color")).to_have_value("00FF00")
        expect(picker_field(window, "Hex color opacity")).to_have_value("69")
        click_picker_button(window, "Close Stop color")
        click_picker_button(window, "Gradient stop 1")
        press_key(window, keys.Delete)
        click_picker_button(window, "Gradient stop 3")
        press_key(window, keys.Delete)
        original.assert_unchanged_now()
        click_picker_button(window, "Close Fill")
        saved = wait_for_source_change(file, original.sources[Path(file.name)])
        original.wait_for_applied(saved, file.name)
        assert b"#0000ff80 50%, #00ff00b0 75%" in saved
        select_outline_row(window, "fill")
        open_gradient(window)
        click_picker_button(window, "Edit stop 2 color")
        expect(picker_field(window, "Hex color")).to_have_value("00FF00")
        expect(picker_field(window, "Hex color opacity")).to_have_value("69")


def test_gradient_session_cancel_undo_redo_and_reopen(
    editor_binary, editor_environment, tmp_path
):
    from ui_driver import press_key, press_shortcut

    file = gradient_document(tmp_path, "root.paint")
    source = file.read_text().replace(
        "    width: 400px;",
        "    private property <brush> paint: @radial-gradient(circle 90px at 40px 60px, red 0%, blue 100%);\n    width: 400px;",
    )
    file.write_text(source)
    original = SourceSnapshot.capture(tmp_path)
    with launch_editor(editor_binary, editor_environment, file) as editor:
        wait_for_source(file, file.read_bytes())
        window = first_window(editor)
        select_outline_row(window, "fill")
        for cancel in [True, False]:
            open_gradient(window)
            picker_field(window, "None yet", slint_testing.AccessibleRole.Text)
            click_picker_button(window, "Add gradient stop")
            click_picker_button(window, "Edit stop 2 color")
            color = picker_field(window, "Hex color")
            color.accessible_value = "#12345680"
            expect(color).to_have_value("123456")
            click_picker_button(window, "Close Stop color")
            set_picker_mode(window, "Gradient type", "Conic")
            rotate_conic(window, 0, 37)
            set_picker_mode(window, "Gradient type", "Linear")
            click_picker_button(window, "Solid")
            expect(picker_field(window, "Hex color")).to_have_value("123456")
            expect(picker_field(window, "Hex color opacity")).to_have_value("50")
            click_picker_button(window, "Gradient")
            set_picker_mode(window, "Gradient type", "Radial")
            assert radial_geometry(window) == pytest.approx((40, 60, 90), abs=0.001)
            original.assert_unchanged_now()
            if cancel:
                press_key(window, keys.Escape)
                original.assert_unchanged()
            else:
                click_picker_button(window, "Close Fill")
        saved = wait_for_source_change(file, source.encode())
        original.wait_for_applied(saved, file.name)
        assert b"#12345680 50%" in saved
        press_shortcut(window, keys.Control, "z")
        original.wait_for_applied(source.encode(), file.name)
        press_shortcut(window, keys.Control, keys.Shift, "z")
        original.wait_for_applied(saved, file.name)
        select_outline_row(window, "fill")
        open_gradient(window)
        assert radial_geometry(window) == pytest.approx((40, 60, 90), abs=0.001)
        click_picker_button(window, "Edit stop 2 color")
        expect(picker_field(window, "Hex color")).to_have_value("123456")
        expect(picker_field(window, "Hex color opacity")).to_have_value("50")


def test_recent_gradient_resets_custom_geometry_initialization(
    editor_binary, editor_environment, tmp_path
):
    file = gradient_document(tmp_path, "@radial-gradient(circle, red 0%, blue 100%)")
    original = SourceSnapshot.capture(tmp_path)
    with launch_editor(editor_binary, editor_environment, file) as editor:
        wait_for_source(file, file.read_bytes())
        window = first_window(editor)
        select_outline_row(window, "fill")
        open_gradient(window)
        click_picker_button(window, "Add gradient stop")
        click_picker_button(window, "Close Fill")
        saved = wait_for_source_change(file, original.sources[Path(file.name)])
        original.wait_for_applied(saved, file.name)
        select_outline_row(window, "fill")
        open_gradient(window)
        set_radial_geometry(window, 37, 200, 95)
        recent = [
            element
            for element in window.root_element.query_descendants()
            .match_accessible_role(slint_testing.AccessibleRole.Button)
            .find_all()
            if element.accessible_label.startswith("Recent fill @radial-gradient")
        ]
        assert len(recent) == 1
        recent[0].invoke_accessible_default_action()
        assert radial_geometry(window) == pytest.approx(
            (200, 200, math.hypot(200, 200)), abs=0.001
        )


def radial_geometry(window, element_id="Gradient::fill"):
    rectangle = wait_until(lambda: next(iter(elements(window, id=element_id)), None))
    c = center(control(window, "Gradient center handle"))
    r = center(control(window, "Gradient radius X and rectangle rotation handle"))
    return (
        c.x - rectangle.absolute_position.x,
        c.y - rectangle.absolute_position.y,
        math.hypot(r.x - c.x, r.y - c.y),
    )


def conic_geometry(window, angle=0, element_id="Gradient::fill"):
    rectangle = wait_until(lambda: next(iter(elements(window, id=element_id)), None))
    c = center(control(window, "Gradient center handle"), angle - 90)
    r = center(control(window, "Gradient rotation handle"), angle - 90)
    return (
        c.x - rectangle.absolute_position.x,
        c.y - rectangle.absolute_position.y,
        math.hypot(r.x - c.x, r.y - c.y),
    )


def set_conic_center(window, x, y, angle=0):
    old_x, old_y, _ = conic_geometry(window, angle)
    c = center(control(window, "Gradient center handle"), angle - 90)
    gesture(window, c, shifted(c, x=x - old_x, y=y - old_y))


def rotate_conic(window, previous, next_angle):
    c = center(control(window, "Gradient center handle"), previous - 90)
    r = center(control(window, "Gradient rotation handle"), previous - 90)
    gesture(window, r, around(c, math.hypot(r.x - c.x, r.y - c.y), next_angle))


def set_radial_geometry(window, x, y, radius):
    old_x, old_y, _ = radial_geometry(window)
    c = center(control(window, "Gradient center handle"))
    gesture(window, c, shifted(c, x=x - old_x, y=y - old_y))
    c = center(control(window, "Gradient center handle"))
    r = center(control(window, "Gradient radius Y handle"), 90)
    gesture(
        window,
        r,
        shifted(c, y=radius),
        shift=True,
    )
