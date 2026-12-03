# Copyright © SixtyFPS GmbH <info@slint.dev>
# SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

# cspell:ignore tobytes

from pathlib import Path
from textwrap import indent

import pytest
import slint_testing
from canvas_interactions import (
    begin_palette_drag,
    center,
    element_frame,
    fixture_element,
    hover_fixture_element,
    without_snapping,
    zoom_canvas,
)
from PIL import Image
from slint_testing import keys
from source_snapshot import SourceSnapshot
from test_palette import canvas_drop_position, release_palette_drag
from test_undo_redo import shortcut
from ui_assertions import expect
from ui_driver import (
    double_click_at,
    element,
    elements,
    first_window,
    launch_editor,
    press_key,
    press_keys,
    press_shortcut,
    screenshot,
    select_fixture_element,
    wait_until,
)

GOLDENS = Path(__file__).resolve().parents[1] / "goldens"


def drop_palette_text(
    window: slint_testing.Window,
    snapshot: SourceSnapshot,
    source_name: str = "Palette.slint",
) -> tuple[slint_testing.Element, bytes]:
    target = canvas_drop_position(window)
    begin_palette_drag(window, "Text", target)
    release_palette_drag(window, target)
    expected = (GOLDENS / "Palette.insert-text.slint").read_bytes()
    snapshot.wait_for_applied(expected, source_name)
    editor = element(
        window, "Inline text editor", role=slint_testing.AccessibleRole.TextInput
    )
    assert editor.accessible_value == "Text"
    return editor, expected


def begin_inline_edit(window: slint_testing.Window) -> slint_testing.Element:
    select_fixture_element(window, "Text")
    element(window, "Text move handle").double_click(
        slint_testing.PointerEventButton.Left
    )
    editor = element(
        window, "Inline text editor", role=slint_testing.AccessibleRole.TextInput
    )
    element(window, "Fixture text", role=slint_testing.AccessibleRole.Text)
    return editor


def inline_editor_image(window: slint_testing.Window) -> Image.Image:
    editor = element(window, "Inline text editor")
    image = screenshot(window)
    scale = image.width / window.root_element.size.width
    position, size = editor.absolute_position, editor.size
    return image.crop(
        (
            round(position.x * scale),
            round(position.y * scale),
            round((position.x + size.width) * scale),
            round((position.y + size.height) * scale),
        )
    )


def test_unselected_text_double_click_begins_inline_edit(
    editor_binary: Path,
    editor_environment: dict[str, str],
    fixture_project: Path,
) -> None:
    source_file = fixture_project / "Main.slint"
    snapshot = SourceSnapshot.capture(fixture_project)

    with launch_editor(editor_binary, editor_environment, source_file) as editor:
        window = first_window(editor)
        target = center(hover_fixture_element(window, "Text"))
        double_click_at(window, target)
        inline_editor = element(
            window, "Inline text editor", role=slint_testing.AccessibleRole.TextInput
        )
        assert inline_editor.accessible_value == "Fixture text"
        press_key(window, keys.Escape)
        snapshot.assert_unchanged()


def test_unselected_text_click_then_drag_moves_instead_of_editing(
    editor_binary: Path,
    editor_environment: dict[str, str],
    fixture_project: Path,
) -> None:
    source_file = fixture_project / "Main.slint"
    snapshot = SourceSnapshot.capture(fixture_project)
    expected = source_file.read_bytes().replace(
        b"        x: 180px;", b"        x: 210px;", 1
    )

    with launch_editor(editor_binary, editor_environment, source_file) as editor:
        window = first_window(editor)
        target = center(hover_fixture_element(window, "Text"))
        button = slint_testing.PointerEventButton.Left
        window.dispatch_event(slint_testing.PointerPressEvent(target, button))
        window.dispatch_event(slint_testing.PointerReleaseEvent(target, button))

        start = center(element(window, "Text move handle"))
        end = slint_testing.LogicalPosition(x=start.x + 30, y=start.y)
        with without_snapping(window):
            window.dispatch_event(slint_testing.PointerPressEvent(start, button))
            window.dispatch_event(slint_testing.PointerMoveEvent(end))
            window.dispatch_event(slint_testing.PointerReleaseEvent(end, button))

        assert not elements(window.root_element, "Inline text editor")
        snapshot.wait_for_applied(expected)


def edited_source(source_file: Path, text: str) -> bytes:
    source = source_file.read_bytes()
    assert source.count(b'        text: "Fixture text";') == 1
    return source.replace(
        b'        text: "Fixture text";',
        f'        text: "{text}";'.encode(),
    )


@pytest.mark.parametrize(
    ("binding", "commit_key"),
    [
        ('"Fixture text"', keys.Return),
        ('"Fixture text"', keys.Escape),
        ('@tr("Forecast" => "Fixture text")', keys.Return),
    ],
)
def test_inline_text_key_commit(
    editor_binary: Path,
    editor_environment: dict[str, str],
    fixture_project: Path,
    binding: str,
    commit_key: str,
) -> None:
    source_file = fixture_project / "Main.slint"
    source = source_file.read_text().replace('"Fixture text"', binding)
    source_file.write_text(source)
    snapshot = SourceSnapshot.capture(fixture_project)
    expected = source.replace("Fixture text", "Edited").encode()

    with launch_editor(editor_binary, editor_environment, source_file) as editor:
        window = first_window(editor)
        assert begin_inline_edit(window).accessible_value == "Fixture text"
        press_keys(window, "Edited")
        press_key(window, commit_key)
        snapshot.wait_for_applied(expected)
        assert not elements(window, "Inline text editor")
        element(window, "Edited", role=slint_testing.AccessibleRole.Text)


def test_inline_text_focus_commit_selects_clicked_item(
    editor_binary: Path,
    editor_environment: dict[str, str],
    fixture_project: Path,
) -> None:
    source_file = fixture_project / "Main.slint"
    snapshot = SourceSnapshot.capture(fixture_project)
    expected = edited_source(source_file, "Changed")

    with launch_editor(editor_binary, editor_environment, source_file) as editor:
        window = first_window(editor)
        begin_inline_edit(window)
        press_keys(window, "Changed")
        position = center(fixture_element(window, "Rectangle"))
        button = slint_testing.PointerEventButton.Left
        window.dispatch_event(slint_testing.PointerPressEvent(position, button))
        window.dispatch_event(slint_testing.PointerReleaseEvent(position, button))
        snapshot.wait_for_applied(expected)
        element(window, "Changed", role=slint_testing.AccessibleRole.Text)
        wait_until(
            lambda: next(
                iter(elements(window, "Selected Rectangle")),
                None,
            )
        )


def test_inline_text_focus_loss_without_change_restores_text(
    editor_binary: Path,
    editor_environment: dict[str, str],
    fixture_project: Path,
) -> None:
    source_file = fixture_project / "Main.slint"

    with launch_editor(editor_binary, editor_environment, source_file) as editor:
        window = first_window(editor)
        begin_inline_edit(window)
        position = center(fixture_element(window, "Rectangle"))
        button = slint_testing.PointerEventButton.Left
        window.dispatch_event(slint_testing.PointerPressEvent(position, button))
        window.dispatch_event(slint_testing.PointerReleaseEvent(position, button))
        element(window, "Fixture text", role=slint_testing.AccessibleRole.Text)


def test_dropped_text_replaces_placeholder_and_commits_with_return(
    editor_binary: Path,
    editor_environment: dict[str, str],
    fixture_project: Path,
) -> None:
    source_file = fixture_project / "Palette.slint"
    snapshot = SourceSnapshot.capture(fixture_project)
    with launch_editor(editor_binary, editor_environment, source_file) as editor:
        window = first_window(editor)
        _, dropped = drop_palette_text(window, snapshot)
        press_keys(window, "Replacement")
        press_key(window, keys.Return)
        expected = dropped.replace(b'text: "Text";', b'text: "Replacement";', 1)
        snapshot.wait_for_applied(expected, source_file.name)
        assert not elements(window.root_element, "Inline text editor")
        element(window, "Replacement", role=slint_testing.AccessibleRole.Text)


def test_dropped_text_commits_on_focus_loss(
    editor_binary: Path,
    editor_environment: dict[str, str],
    fixture_project: Path,
) -> None:
    source_file = fixture_project / "Palette.slint"
    snapshot = SourceSnapshot.capture(fixture_project)
    with launch_editor(editor_binary, editor_environment, source_file) as editor:
        window = first_window(editor)
        _, dropped = drop_palette_text(window, snapshot)
        press_keys(window, "Focus commit")
        element(window, "Search elements").single_click(
            slint_testing.PointerEventButton.Left
        )
        expected = dropped.replace(b'text: "Text";', b'text: "Focus commit";', 1)
        snapshot.wait_for_applied(expected, source_file.name)
        assert not elements(window.root_element, "Inline text editor")


def click_draft_end(window: slint_testing.Window, field: slint_testing.Element) -> None:
    x, y, width, height = element_frame(field)
    end = slint_testing.LogicalPosition(x=x + width - 1, y=y + height - 2)
    button = slint_testing.PointerEventButton.Left
    window.dispatch_event(slint_testing.PointerPressEvent(end, button))
    window.dispatch_event(slint_testing.PointerReleaseEvent(end, button))


@pytest.mark.parametrize("percent", [50, 100, 200])
def test_dropped_text_grows_editable_bounds_at_canvas_zoom(
    editor_binary: Path,
    editor_environment: dict[str, str],
    fixture_project: Path,
    percent: int,
) -> None:
    source_file = fixture_project / "Palette.slint"
    snapshot = SourceSnapshot.capture(fixture_project)
    with launch_editor(editor_binary, editor_environment, source_file) as editor:
        window = first_window(editor)
        inline_editor, dropped = drop_palette_text(window, snapshot)
        zoom_canvas(window, percent)
        live_text = element(
            element(window, "Artboard"), "Text", role=slint_testing.AccessibleRole.Text
        )
        original = element_frame(live_text)
        bounds = element(window, "Edited Text bounds")
        scale = percent / 100
        # Text rounds its preferred size before canvas zoom; the input rounds after scaling its font.
        placeholder_width = original[2] * scale
        placeholder_height = pytest.approx(original[3] * scale, abs=1)
        expect(bounds).to_have_geometry(
            width=pytest.approx(placeholder_width, abs=1), height=placeholder_height
        )

        initial_width = inline_editor.size.width
        draft = "MMMMMMMMMMMM"
        press_keys(window, draft)
        wait_until(
            lambda: True if inline_editor.size.width > initial_width * 3 else None
        )
        wide = bounds.size
        assert wide.width > placeholder_width
        assert wide.height == placeholder_height

        press_shortcut(window, keys.Shift, keys.Return)
        press_keys(window, "M")
        two_lines = bounds.size
        assert two_lines.width == wide.width
        assert two_lines.height > wide.height

        press_shortcut(window, keys.Control, "a")
        press_keys(window, "Text")
        expect(bounds).to_have_geometry(
            width=pytest.approx(placeholder_width, abs=1), height=placeholder_height
        )
        press_shortcut(window, keys.Shift, keys.Return)
        press_keys(window, draft)
        expect(bounds).to_have_geometry(width=two_lines.width, height=two_lines.height)
        press_key(window, keys.Home)
        click_draft_end(window, inline_editor)
        press_keys(window, "!")
        assert inline_editor.accessible_value == f"Text\n{draft}!"
        outline = element_frame(bounds)
        assert element_frame(live_text) == original
        press_key(window, keys.Return)
        snapshot.wait_for_applied(
            dropped.replace(b'text: "Text";', rf'text: "Text\n{draft}!";'.encode(), 1),
            source_file.name,
        )
        assert element_frame(element(window, "Selected Text")) == pytest.approx(
            outline, abs=1
        )
        assert not elements(window, "Edited Text bounds")


def test_dropped_text_draft_survives_reload_and_continues_typing(
    editor_binary: Path,
    editor_environment: dict[str, str],
    fixture_project: Path,
) -> None:
    source_file = fixture_project / "Palette.slint"
    snapshot = SourceSnapshot.capture(fixture_project)
    with launch_editor(editor_binary, editor_environment, source_file) as editor:
        window = first_window(editor)
        _, dropped = drop_palette_text(window, snapshot)
        press_keys(window, "Stale edit")
        press_shortcut(window, keys.Control, "a")
        before_reload = inline_editor_image(window)
        external = dropped + b"// External source edit.\n"
        source_file.write_bytes(external)
        snapshot.wait_for_applied(external, source_file.name)
        after_reload = inline_editor_image(window)
        assert after_reload.tobytes() == before_reload.tobytes()
        artboard = element(window, "Artboard")
        element(artboard, "Text", role=slint_testing.AccessibleRole.Text)
        press_keys(window, "Still editing")
        press_shortcut(window, keys.Control, "a")
        assert inline_editor_image(window).tobytes() != after_reload.tobytes()
        press_key(window, keys.Return)
        snapshot.wait_for_applied(
            external.replace(b'text: "Text";', b'text: "Still editing";', 1),
            source_file.name,
        )
        assert not elements(window.root_element, "Inline text editor")


def test_dropped_text_ends_editing_when_source_target_is_lost(
    editor_binary: Path,
    editor_environment: dict[str, str],
    fixture_project: Path,
) -> None:
    source_file = fixture_project / "Palette.slint"
    snapshot = SourceSnapshot.capture(fixture_project)
    with launch_editor(editor_binary, editor_environment, source_file) as editor:
        window = first_window(editor)
        _, dropped = drop_palette_text(window, snapshot)
        press_keys(window, "Stale edit")
        external = dropped.replace(
            b"    background: #f8fafc;\n",
            b"    background: #f8fafc;\n    // External source edit.\n",
            1,
        )
        source_file.write_bytes(external)
        snapshot.wait_for_applied(external, source_file.name)
        press_key(window, keys.Return)
        snapshot.wait_for_applied(external, source_file.name)
        assert not elements(
            window, "Inline text editor", role=slint_testing.AccessibleRole.TextInput
        )
        element(
            element(window, "Editor canvas"),
            "Text",
            role=slint_testing.AccessibleRole.Text,
        )


@pytest.mark.parametrize(
    ("text_width", "horizontal", "vertical", "anchor"),
    [
        ("180px", "left", "top", 0),
        ("50%", "center", "center", 0.5),
        ("180px", "right", "bottom", 1),
    ],
)
def test_fixed_width_text_draft_survives_reload(
    editor_binary: Path,
    editor_environment: dict[str, str],
    fixture_project: Path,
    text_width: str,
    horizontal: str,
    vertical: str,
    anchor: float,
) -> None:
    source_file = fixture_project / "Main.slint"
    source = source_file.read_bytes().replace(
        b"        font-size: 20px;",
        b"        font-size: 20px;\n"
        b"        inline-child := Rectangle {\n"
        b"            x: 10px; y: 35px; width: 16px; height: 8px;\n"
        b"            background: #e600b3;\n"
        b'            accessible-role: region; accessible-label: "Inline child";\n'
        b"        }",
        1,
    )
    source = source.replace(
        b'        width: 180px;\n        height: 48px;\n        text: "Fixture text";',
        (
            f"        width: {text_width};\n        height: 48px;\n"
            f"        horizontal-alignment: {horizontal};\n        vertical-alignment: {vertical};\n"
            '        text: "Fixture text";'
        ).encode(),
        1,
    )
    source_file.write_bytes(source)
    snapshot = SourceSnapshot.capture(fixture_project)
    with launch_editor(editor_binary, editor_environment, source_file) as editor:
        window = first_window(editor)
        inline_editor = begin_inline_edit(window)
        original = element_frame(fixture_element(window, "Text"))
        bounds = element(window, "Edited Text bounds")
        expected_width = 320 if text_width == "50%" else 180
        expect(bounds).to_have_geometry(width=expected_width, height=48)
        last_line = "M" * 20
        press_keys(window, "First")
        press_shortcut(window, keys.Shift, keys.Return)
        press_keys(window, "Second")
        press_shortcut(window, keys.Shift, keys.Return)
        press_keys(window, last_line)

        x, y, width, height = element_frame(inline_editor)
        assert width > original[2] and height > original[3]
        assert x + anchor * width == pytest.approx(
            original[0] + anchor * original[2], abs=1
        )
        assert y + anchor * height == pytest.approx(
            original[1] + anchor * original[3], abs=1
        )
        assert element_frame(fixture_element(window, "Text")) == original
        expect(bounds).to_have_geometry(width=expected_width, height=48)
        assert element_frame(bounds) == original
        press_shortcut(window, keys.Shift, keys.LeftArrow)
        before_reload = inline_editor_image(window)
        assert before_reload.tobytes().count(b"\xe6\x00\xb3") >= 16
        element(window, "Inline child", role=slint_testing.AccessibleRole.Region)
        external = source.replace(b"color: #111827;", b"color: #1268ab;", 1)
        external += b"// External source edit.\n"
        source_file.write_bytes(external)
        snapshot.wait_for_applied(external)
        assert inline_editor_image(window).tobytes() == before_reload.tobytes()
        element(window, "Fixture text", role=slint_testing.AccessibleRole.Text)
        element(window, "Inline child", role=slint_testing.AccessibleRole.Region)
        click_draft_end(window, inline_editor)
        press_keys(window, "!")
        assert inline_editor.accessible_value == f"First\nSecond\n{last_line}!"
        press_key(window, keys.Return)
        snapshot.wait_for_applied(
            external.replace(
                b'"Fixture text"', rf'"First\nSecond\n{last_line}!"'.encode()
            )
        )
        assert element_frame(fixture_element(window, "Text")) == original


def test_unchanged_dropped_text_focus_loss_preserves_placeholder(
    editor_binary: Path,
    editor_environment: dict[str, str],
    fixture_project: Path,
) -> None:
    source_file = fixture_project / "Palette.slint"
    snapshot = SourceSnapshot.capture(fixture_project)
    with launch_editor(editor_binary, editor_environment, source_file) as editor:
        window = first_window(editor)
        _, dropped = drop_palette_text(window, snapshot)
        element(window, "Search elements").single_click(
            slint_testing.PointerEventButton.Left
        )
        snapshot.wait_for_applied(dropped, source_file.name)
        assert not elements(window.root_element, "Inline text editor")
        assert elements(
            window.root_element, "Text", role=slint_testing.AccessibleRole.Text
        )


def test_dropped_text_undoes_commit_before_insertion(
    editor_binary: Path,
    editor_environment: dict[str, str],
    fixture_project: Path,
) -> None:
    source_file = fixture_project / "Palette.slint"
    baseline = source_file.read_bytes()
    snapshot = SourceSnapshot.capture(fixture_project)
    with launch_editor(editor_binary, editor_environment, source_file) as editor:
        window = first_window(editor)
        _, dropped = drop_palette_text(window, snapshot)
        press_keys(window, "Undo me")
        press_key(window, keys.Return)
        committed = dropped.replace(b'text: "Text";', b'text: "Undo me";', 1)
        snapshot.wait_for_applied(committed, source_file.name)
        element(window, "Selected Text").single_click(
            slint_testing.PointerEventButton.Left
        )
        shortcut(window, redo=False)
        snapshot.wait_for_applied(dropped, source_file.name)
        shortcut(window, redo=False)
        snapshot.wait_for_applied(baseline, source_file.name)


def test_text_dropped_into_layout_opens_editor_after_snapping(
    editor_binary: Path,
    editor_environment: dict[str, str],
    fixture_project: Path,
) -> None:
    source_file = fixture_project / "CanvasCases.slint"
    baseline = source_file.read_text()
    layout = """
    drop-layout := HorizontalLayout {
        x: 32px;
        y: 160px;
        width: 240px;
        height: 96px;
    }
"""
    baseline = baseline[:-2] + layout + "}\n"
    source_file.write_text(baseline)
    text_element = """Text {
    text: "Text";
}
"""
    dropped = baseline.replace(
        "    drop-layout := HorizontalLayout {\n"
        "        x: 32px;\n"
        "        y: 160px;\n"
        "        width: 240px;\n"
        "        height: 96px;\n"
        "    }",
        "    drop-layout := HorizontalLayout {\n"
        "        x: 32px;\n"
        "        y: 160px;\n"
        "        width: 240px;\n"
        "        height: 96px;\n" + indent(text_element, "        ") + "    }",
        1,
    ).encode()
    snapshot = SourceSnapshot.capture(fixture_project)
    with launch_editor(editor_binary, editor_environment, source_file) as editor:
        window = first_window(editor)
        layout = wait_until(
            lambda: next(
                iter(window.find_elements_by_id("CanvasCases::drop-layout")),
                None,
            )
        )
        target = center(layout)
        begin_palette_drag(window, "Text", target)
        release_palette_drag(window, target)
        snapshot.wait_for_applied(dropped, source_file.name)
        inline_editor = element(
            window, "Inline text editor", role=slint_testing.AccessibleRole.TextInput
        )
        assert inline_editor.accessible_value == "Text"
        press_keys(window, "Layout text")
        outline = element_frame(element(window, "Edited Text bounds"))
        press_key(window, keys.Return)
        committed = dropped.replace(b'text: "Text";', b'text: "Layout text";', 1)
        snapshot.wait_for_applied(committed, source_file.name)
        assert element_frame(element(window, "Selected Text")) == pytest.approx(
            outline, abs=1
        )


@pytest.mark.parametrize("failure", ["cancel", "outside"])
def test_failed_text_drop_does_not_trigger_later_inline_edit(
    editor_binary: Path,
    editor_environment: dict[str, str],
    fixture_project: Path,
    failure: str,
) -> None:
    source_file = fixture_project / "Palette.slint"
    snapshot = SourceSnapshot.capture(fixture_project)
    with launch_editor(editor_binary, editor_environment, source_file) as editor:
        window = first_window(editor)
        target = canvas_drop_position(window)
        begin_palette_drag(window, "Text", target)
        if failure == "cancel":
            press_key(window, keys.Escape)
            release_palette_drag(window, target)
        else:
            outside = center(
                element(
                    window,
                    "Project and elements",
                    role=slint_testing.AccessibleRole.Navigation,
                )
            )
            release_palette_drag(window, outside)
        snapshot.assert_unchanged()

        begin_palette_drag(window, "Rectangle", target)
        release_palette_drag(window, target)
        expected = (GOLDENS / "Palette.insert-rectangle.slint").read_bytes()
        snapshot.wait_for_applied(expected, source_file.name)
        assert not elements(window.root_element, "Inline text editor")


def test_translated_text_outline_matches_literal_draft(
    editor_binary: Path,
    editor_environment: dict[str, str],
    fixture_project: Path,
) -> None:
    source_file = fixture_project / "Main.slint"
    draft = "{0} and {0}"
    source = source_file.read_text().replace(
        '        width: 180px;\n        height: 48px;\n        text: "Fixture text";',
        '        text: @tr("Hello {0}", "world");',
    )
    literal_reference = f'Text {{ text: "{draft}"; font-size: root-text.font-size; }}'
    source = source.replace(
        "    root-text :=", f"    {literal_reference}\n    root-text :="
    )
    source_file.write_text(source)
    snapshot = SourceSnapshot.capture(fixture_project)
    with launch_editor(editor_binary, editor_environment, source_file) as editor:
        window = first_window(editor)
        literal_size = element(
            element(window, "Artboard"), draft, role=slint_testing.AccessibleRole.Text
        ).size
        double_click_at(window, center(hover_fixture_element(window, "Text")))
        field = element(window, "Inline text editor")
        assert field.accessible_value == "Hello {0}"
        press_keys(window, draft)
        assert field.accessible_value == draft
        expect(element(window, "Edited Text bounds")).to_have_geometry(
            width=literal_size.width, height=literal_size.height
        )

        press_key(window, keys.Return)
        snapshot.wait_for_applied(
            source.replace("Hello {0}", draft).encode(), source_file.name
        )
        element(window, "world and world", role=slint_testing.AccessibleRole.Text)
        assert not elements(window, "Edited Text bounds")


def test_multiline_inline_text_edit(
    editor_binary: Path,
    editor_environment: dict[str, str],
    fixture_project: Path,
) -> None:
    source_file = fixture_project / "Main.slint"
    source = edited_source(source_file, r"First\nSecond")
    source_file.write_bytes(source)
    snapshot = SourceSnapshot.capture(fixture_project)

    with launch_editor(editor_binary, editor_environment, source_file) as editor:
        window = first_window(editor)
        double_click_at(window, center(hover_fixture_element(window, "Text")))
        field = element(
            window, "Inline text editor", role=slint_testing.AccessibleRole.TextInput
        )
        assert field.accessible_value == "First\nSecond"

        press_key(window, keys.RightArrow)
        press_shortcut(window, keys.Shift, keys.Return)
        press_keys(window, "Third")
        assert field.accessible_value == "First\nSecond\nThird"
        press_key(window, keys.Return)
        snapshot.wait_for_applied(source.replace(b"Second", rb"Second\nThird"))
        assert not elements(window, "Inline text editor")


@pytest.mark.parametrize(
    "text_declaration",
    [
        b'        text: "Fixture text";\n        wrap: word-wrap;',
        b'        text: "Fixture text";\n        transform-scale-x: 200%;',
    ],
)
def test_inline_text_rejects_unsupported_layouts(
    editor_binary: Path,
    editor_environment: dict[str, str],
    fixture_project: Path,
    text_declaration: bytes,
) -> None:
    source_file = fixture_project / "Main.slint"
    source = source_file.read_bytes()
    source_file.write_bytes(
        source.replace(b'        text: "Fixture text";', text_declaration)
    )

    with launch_editor(editor_binary, editor_environment, source_file) as editor:
        window = first_window(editor)
        select_fixture_element(window, "Text")
        element(window, "Text move handle").double_click(
            slint_testing.PointerEventButton.Left
        )
        assert not elements(window, "Inline text editor")
