# Copyright © SixtyFPS GmbH <info@slint.dev>
# SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

# cspell:ignore getbbox getextrema getpixel tobytes

from pathlib import Path
from typing import cast

import pytest
import slint_testing
from canvas_interactions import center, element_frame
from editor_sync import wait_for_source
from PIL import Image, ImageChops
from slint_testing import keys
from source_snapshot import SourceSnapshot
from ui_assertions import expect
from ui_driver import (
    element,
    elements,
    first_window,
    launch_editor,
    outline_row,
    outline_rows,
    press_key,
    press_shortcut,
    query,
    screenshot,
    select_outline_row,
    wait_until,
)

GOLDENS = Path(__file__).resolve().parents[1] / "goldens"


def known_outline_state(
    window: slint_testing.Window,
) -> list[tuple[str, str, bool]]:
    labels = {"container", "child-a", "child-b", "sibling-a", "sibling-b"}
    return [
        (
            row.accessible_label,
            row.accessible_description,
            row.accessible_item_selected,
        )
        for row in outline_rows(window)
        if row.accessible_label in labels
    ]


def wait_for_outline_state(
    window: slint_testing.Window,
    expected: list[tuple[str, str, bool]],
) -> None:
    wait_until(lambda: known_outline_state(window) == expected, timeout=15)


def drop_position(
    window: slint_testing.Window, target: str, location: str
) -> slint_testing.LogicalPosition:
    if target == "<outline-root>":
        return center(
            element(
                window,
                "Outline root drop target",
                role=slint_testing.AccessibleRole.ListItem,
            )
        )
    row = (
        outline_rows(window)[0]
        if target == "<component-root>"
        else outline_row(window, target)
    )
    fraction = {"before": 1 / 6, "onto": 1 / 2, "after": 5 / 6}[location]
    return slint_testing.LogicalPosition(
        x=row.absolute_position.x + row.size.width / 2,
        y=row.absolute_position.y + row.size.height * fraction,
    )


def drag_row(
    window: slint_testing.Window,
    source: str,
    target: str,
    location: str,
) -> None:
    source_row = (
        outline_rows(window)[0] if source == "<root>" else outline_row(window, source)
    )
    window.drag_and_drop(center(source_row), drop_position(window, target, location))


@pytest.mark.parametrize(
    "source,target,location,golden",
    [
        (
            "sibling-b",
            "sibling-a",
            "before",
            "OutlineCases.reorder.sibling-b-before-a.slint",
        ),
        (
            "sibling-a",
            "sibling-b",
            "after",
            "OutlineCases.reorder.sibling-a-after-b.slint",
        ),
    ],
    ids=["before", "after"],
)
def test_outline_reorders_siblings_with_exact_source(
    editor_binary: Path,
    editor_environment: dict[str, str],
    fixture_project: Path,
    source: str,
    target: str,
    location: str,
    golden: str,
) -> None:
    source_file = fixture_project / "OutlineCases.slint"
    snapshot = SourceSnapshot.capture(fixture_project)
    with launch_editor(editor_binary, editor_environment, source_file) as editor:
        window = first_window(editor)
        drag_row(window, source, target, location)
        snapshot.wait_for_exact((GOLDENS / golden).read_bytes(), "OutlineCases.slint")
        wait_for_outline_state(
            window,
            [
                ("container", "Hierarchy level 2", False),
                ("child-a", "Hierarchy level 3", False),
                ("child-b", "Hierarchy level 3", False),
                ("sibling-b", "Hierarchy level 2", False),
                ("sibling-a", "Hierarchy level 2", False),
            ],
        )


@pytest.mark.parametrize(
    "source,target,golden",
    [
        (
            "sibling-a",
            "container",
            "OutlineCases.reparent.sibling-a.slint",
        ),
        (
            "child-a",
            "<outline-root>",
            "OutlineCases.reparent.child-a-root.slint",
        ),
    ],
    ids=["child", "root"],
)
def test_outline_changes_element_parent_with_exact_source(
    editor_binary: Path,
    editor_environment: dict[str, str],
    fixture_project: Path,
    source: str,
    target: str,
    golden: str,
) -> None:
    source_file = fixture_project / "OutlineCases.slint"
    snapshot = SourceSnapshot.capture(fixture_project)
    with launch_editor(editor_binary, editor_environment, source_file) as editor:
        window = first_window(editor)
        if source == "child-a":
            outline_row(window, "container").invoke_accessible_expand_action()
            wait_until(lambda: not elements(window, "child-a"))
            outline_row(window, "container").invoke_accessible_expand_action()
            outline_row(window, "child-a")
            snapshot.assert_unchanged()
        drag_row(window, source, target, "onto")
        snapshot.wait_for_exact((GOLDENS / golden).read_bytes(), "OutlineCases.slint")
        expected = (
            [
                ("container", "Hierarchy level 2", False),
                ("child-a", "Hierarchy level 3", False),
                ("child-b", "Hierarchy level 3", False),
                ("sibling-a", "Hierarchy level 3", False),
                ("sibling-b", "Hierarchy level 2", False),
            ]
            if source == "sibling-a"
            else [
                ("container", "Hierarchy level 2", False),
                ("child-b", "Hierarchy level 3", False),
                ("sibling-a", "Hierarchy level 2", False),
                ("sibling-b", "Hierarchy level 2", False),
                ("child-a", "Hierarchy level 2", False),
            ]
        )
        wait_for_outline_state(window, expected)


@pytest.mark.parametrize(
    ("key", "up_keys", "initial", "target", "selection"),
    [
        (keys.Return, (keys.UpArrow,), "child-a", "child-b", "Selected Text"),
        (
            keys.Space,
            (keys.Shift, keys.UpArrow),
            "sibling-a",
            "sibling-b",
            "Selected Image",
        ),
    ],
    ids=["return-up", "space-shift-up"],
)
def test_outline_keyboard_selection_synchronizes_editor(
    editor_binary: Path,
    editor_environment: dict[str, str],
    fixture_project: Path,
    key: str,
    up_keys: tuple[str, ...],
    initial: str,
    target: str,
    selection: str,
) -> None:
    source_file = fixture_project / "OutlineCases.slint"
    snapshot = SourceSnapshot.capture(fixture_project)
    with launch_editor(editor_binary, editor_environment, source_file) as editor:
        window = first_window(editor)
        wait_for_source(source_file, source_file.read_bytes())
        select_outline_row(window, initial)
        row = outline_row(window, target)
        assert not row.accessible_item_selected
        press_key(window, keys.DownArrow)
        press_key(window, key)
        expect(row).to_be_selected()
        element(window, selection, role=slint_testing.AccessibleRole.Region)
        press_shortcut(window, *up_keys)
        press_key(window, key)
        expect(outline_row(window, initial)).to_be_selected()
        element(window, "Selected Rectangle", role=slint_testing.AccessibleRole.Region)
        snapshot.assert_unchanged()


@pytest.mark.parametrize(
    "source,target",
    [
        ("sibling-a", "sibling-a"),
        ("container", "child-a"),
        ("<root>", "child-a"),
    ],
    ids=["self", "cycle", "root"],
)
def test_illegal_outline_drops_do_not_change_source(
    editor_binary: Path,
    editor_environment: dict[str, str],
    fixture_project: Path,
    source: str,
    target: str,
) -> None:
    source_file = fixture_project / "OutlineCases.slint"
    snapshot = SourceSnapshot.capture(fixture_project)
    with launch_editor(editor_binary, editor_environment, source_file) as editor:
        window = first_window(editor)
        wait_for_source(source_file, source_file.read_bytes())
        drag_row(window, source, target, "onto")
        snapshot.assert_unchanged()


def test_escape_cancels_outline_drag_without_source_edit(
    editor_binary: Path,
    editor_environment: dict[str, str],
    fixture_project: Path,
) -> None:
    snapshot = SourceSnapshot.capture(fixture_project)
    with launch_editor(
        editor_binary, editor_environment, fixture_project / "OutlineCases.slint"
    ) as editor:
        window = first_window(editor)
        source = fixture_project / "OutlineCases.slint"
        wait_for_source(source, source.read_bytes())
        start = center(outline_row(window, "sibling-a"))
        end = drop_position(window, "container", "onto")
        button = slint_testing.PointerEventButton.Left
        window.dispatch_event(slint_testing.PointerPressEvent(start, button))
        window.dispatch_event(slint_testing.PointerMoveEvent(end))
        element(
            window, "Outline drag preview", role=slint_testing.AccessibleRole.Region
        )
        window.dispatch_event(slint_testing.KeyPressedEvent(text=keys.Escape))
        window.dispatch_event(slint_testing.KeyReleasedEvent(text=keys.Escape))
        window.dispatch_event(slint_testing.PointerReleaseEvent(end, button))
        expect(query(window, "Outline drag preview")).to_be_hidden()
        assert not elements(window, "Outline insertion preview")
        snapshot.assert_unchanged()


def test_prohibited_layout_outline_drop_does_not_change_source(
    editor_binary: Path,
    editor_environment: dict[str, str],
    fixture_project: Path,
) -> None:
    snapshot = SourceSnapshot.capture(fixture_project)
    canvas_file = fixture_project / "CanvasCases.slint"
    with launch_editor(editor_binary, editor_environment, canvas_file) as editor:
        window = first_window(editor)
        drag_row(window, "prohibited-layout", "<component-root>", "before")
        snapshot.assert_unchanged()


@pytest.mark.parametrize("grab_fraction", [0.25, 0.75])
def test_outline_ghost_follows_pointer_in_tree(
    editor_binary: Path,
    editor_environment: dict[str, str],
    fixture_project: Path,
    grab_fraction: float,
) -> None:
    snapshot = SourceSnapshot.capture(fixture_project)
    with launch_editor(
        editor_binary, editor_environment, fixture_project / "OutlineCases.slint"
    ) as editor:
        window = first_window(editor)
        source = fixture_project / "OutlineCases.slint"
        wait_for_source(source, source.read_bytes())
        row = outline_row(window, "sibling-a")
        row_width, row_height = row.size.width, row.size.height
        assert row_height == 26
        grab = slint_testing.LogicalPosition(
            x=row.size.width * grab_fraction, y=row.size.height * grab_fraction
        )
        start = slint_testing.LogicalPosition(
            x=row.absolute_position.x + grab.x, y=row.absolute_position.y + grab.y
        )
        end = drop_position(window, "container", "onto")
        button = slint_testing.PointerEventButton.Left
        window.dispatch_event(slint_testing.PointerPressEvent(start, button))
        window.dispatch_event(slint_testing.PointerMoveEvent(end))
        ghost = element(window, "Outline drag preview")
        moved = slint_testing.LogicalPosition(x=end.x + 20, y=end.y)
        window.dispatch_event(slint_testing.PointerMoveEvent(moved))
        ghost = element(window, "Outline drag preview")
        assert ghost.absolute_position.x == pytest.approx(moved.x - grab.x)
        assert ghost.absolute_position.y == pytest.approx(moved.y - grab.y)
        assert ghost.size.width == pytest.approx(row_width)
        assert ghost.size.height == pytest.approx(row_height)
        press_key(window, keys.Escape)
        window.dispatch_event(slint_testing.PointerReleaseEvent(moved, button))
        assert outline_row(window, "sibling-a").size.height == pytest.approx(row_height)
        snapshot.assert_unchanged()


@pytest.mark.parametrize("location", ["before", "onto", "after"])
def test_outline_gap_matches_drop_destination(
    editor_binary: Path,
    editor_environment: dict[str, str],
    fixture_project: Path,
    location: str,
) -> None:
    source = fixture_project / "OutlineCases.slint"
    snapshot = SourceSnapshot.capture(fixture_project)
    with launch_editor(editor_binary, editor_environment, source) as editor:
        window = first_window(editor)
        wait_for_source(source, source.read_bytes())
        source_row = outline_row(window, "sibling-b")
        window.dispatch_event(slint_testing.PointerMoveEvent(center(source_row)))
        original = outline_image(window, source_row)
        start = slint_testing.LogicalPosition(
            x=source_row.absolute_position.x + source_row.size.width - 8,
            y=center(source_row).y,
        )
        window.dispatch_event(
            slint_testing.PointerMoveEvent(center(outline_row(window, "sibling-a")))
        )
        hover_image = screenshot(window)
        hover = outline_image(window, outline_row(window, "sibling-a"), hover_image)
        sample = (original.width - 40, original.height // 2)
        hover_background = hover.getpixel(sample)
        blank = outline_image(window, source_row, hover_image).getpixel(sample)
        assert isinstance(hover_background, tuple)
        assert isinstance(blank, tuple)
        assert hover_background != blank
        target = outline_row(window, "container")
        target_y = target.absolute_position.y
        last_child_y = outline_row(window, "child-b").absolute_position.y
        end = drop_position(window, "container", location)
        end = slint_testing.LogicalPosition(x=target.absolute_position.x + 24, y=end.y)
        button = slint_testing.PointerEventButton.Left
        window.dispatch_event(slint_testing.PointerPressEvent(start, button))
        window.dispatch_event(
            slint_testing.PointerMoveEvent(
                slint_testing.LogicalPosition(x=start.x + 10, y=start.y)
            )
        )
        assert not elements(window, "Outline insertion preview")
        window.dispatch_event(slint_testing.PointerMoveEvent(end))
        gap = element(window, "Outline insertion preview")
        if location == "before":
            assert target_y <= gap.absolute_position.y < target_y + gap.size.height
            assert outline_row(window, "container").size.height > gap.size.height
        else:
            assert gap.absolute_position.y > last_child_y
            assert (
                gap.absolute_position.y
                < outline_row(window, "sibling-a").absolute_position.y
            )
        assert gap.size.width == pytest.approx(target.size.width)
        position = slint_testing.LogicalPosition(
            x=gap.absolute_position.x + 24, y=center(gap).y
        )
        window.dispatch_event(slint_testing.PointerMoveEvent(position))
        gap = element(window, "Outline insertion preview")
        stable = gap.absolute_position
        window.dispatch_event(slint_testing.PointerMoveEvent(position))
        gap = element(window, "Outline insertion preview")
        assert gap.absolute_position.y == pytest.approx(stable.y)
        drop_image = screenshot(window)
        hidden = outline_image(window, outline_row(window, "sibling-b"), drop_image)
        area = (24, 6, hidden.width - 8, hidden.height - 8)
        background_y = drop_image.height - hidden.height - 12
        background = drop_image.crop(
            (
                round(source_row.absolute_position.x),
                background_y,
                round(source_row.absolute_position.x) + hidden.width,
                background_y + hidden.height,
            )
        )
        difference = ImageChops.difference(hidden.crop(area), background.crop(area))
        extrema = cast(tuple[tuple[int, int], ...], difference.getextrema())
        assert all(high <= 1 for _, high in extrema)
        destination = outline_image(window, gap, drop_image)
        expected_background = tuple(
            round((a + b) / 2) for a, b in zip(hover_background, blank)
        )
        assert destination.getpixel(sample) == pytest.approx(expected_background, abs=2)
        # Both icon and text shift by the destination's extra hierarchy column.
        shift = 16 if location == "onto" else 0
        content = (40, 6, original.width - 40, original.height - 6)
        expected_content = Image.blend(
            original, Image.new("RGB", original.size, blank), 0.5
        ).crop(content)
        actual_content = destination.crop(
            (content[0] + shift, content[1], content[2] + shift, content[3])
        )
        difference = ImageChops.difference(actual_content, expected_content)
        assert difference.point(lambda value: 255 if value > 3 else 0).getbbox() is None
        snapshot.assert_unchanged()
        window.dispatch_event(slint_testing.PointerReleaseEvent(position, button))
        expected = {
            "before": ["sibling-b", "container", "child-a", "child-b", "sibling-a"],
            "onto": ["container", "child-a", "child-b", "sibling-b", "sibling-a"],
            "after": ["container", "child-a", "child-b", "sibling-b", "sibling-a"],
        }[location]
        wait_until(
            lambda: [label for label, _, _ in known_outline_state(window)] == expected
        )
        moved = outline_row(window, "sibling-b")
        assert moved.accessible_description == (
            "Hierarchy level 3" if location == "onto" else "Hierarchy level 2"
        )
        assert not elements(window, "Outline insertion preview")
        assert outline_image(window, moved).getpixel(sample) == hover_background
        assert (
            moved.absolute_position.y
            <= position.y
            < moved.absolute_position.y + moved.size.height
        )
        frame = element(window, "Hovered Image")
        image = element(window, id="OutlineCases::sibling-b")
        assert frame.absolute_position.x == pytest.approx(image.absolute_position.x)
        assert frame.absolute_position.y == pytest.approx(image.absolute_position.y)
        assert frame.size.width == pytest.approx(image.size.width)
        assert frame.size.height == pytest.approx(image.size.height)
        window.dispatch_event(
            slint_testing.PointerMoveEvent(slint_testing.LogicalPosition(x=1, y=1))
        )
        wait_until(lambda: not elements(window, "Hovered Image"))


def test_outline_reveals_focused_row_with_drag_gap(
    editor_binary: Path,
    editor_environment: dict[str, str],
    fixture_project: Path,
) -> None:
    source = fixture_project / "OutlineCases.slint"
    snapshot = SourceSnapshot.capture(fixture_project)
    with launch_editor(editor_binary, editor_environment, source) as editor:
        wait_for_source(source, source.read_bytes())
        window = first_window(editor)
        divider = element(window, "Outline pane resize")
        divider.accessible_value = "186"
        expect(divider).to_have_value("186 px")

        tree = element(
            window, "Current file outline", role=slint_testing.AccessibleRole.List
        )
        start = center(outline_row(window, "child-b"))
        target = outline_row(window, "sibling-a")
        end = slint_testing.LogicalPosition(
            x=target.absolute_position.x + 24,
            y=drop_position(window, "sibling-a", "before").y,
        )
        button = slint_testing.PointerEventButton.Left
        window.dispatch_event(slint_testing.PointerPressEvent(start, button))
        window.dispatch_event(
            slint_testing.PointerMoveEvent(
                slint_testing.LogicalPosition(x=start.x + 10, y=start.y)
            )
        )
        window.dispatch_event(slint_testing.PointerMoveEvent(end))
        element(window, "Outline insertion preview")

        select_outline_row(window, "child-a")
        press_key(window, keys.End)
        last = outline_row(window, "sibling-b").absolute_rect
        viewport = tree.absolute_rect
        assert last.y >= viewport.y - 1
        assert last.y + last.height <= viewport.y + viewport.height + 1
        element(window, "Outline insertion preview")

        press_key(window, keys.Escape)
        window.dispatch_event(slint_testing.PointerReleaseEvent(end, button))
        snapshot.assert_unchanged()


def outline_image(
    window: slint_testing.Window,
    row: slint_testing.Element,
    image: Image.Image | None = None,
) -> Image.Image:
    image = screenshot(window) if image is None else image
    scale = image.width / window.root_element.size.width
    x, y, width, height = element_frame(row)
    return image.crop(
        (
            round(x * scale),
            round(y * scale),
            round((x + width) * scale),
            round((y + height) * scale),
        )
    ).resize((round(width), round(height)))


@pytest.mark.parametrize("selected", [False, True], ids=["hovered", "selected"])
def test_outline_ghost_preserves_row_highlight_and_fades(
    editor_binary: Path,
    editor_environment: dict[str, str],
    fixture_project: Path,
    selected: bool,
) -> None:
    source = fixture_project / "OutlineCases.slint"
    with launch_editor(editor_binary, editor_environment, source) as editor:
        window = first_window(editor)
        wait_for_source(source, source.read_bytes())
        row = outline_row(window, "sibling-b")
        if selected:
            select_outline_row(window, "sibling-b")
        start = center(row)
        window.dispatch_event(slint_testing.PointerMoveEvent(start))
        before = screenshot(window)
        original = outline_image(window, row, before)
        sample = (original.width - 40, original.height // 2)
        highlight = original.getpixel(sample)
        blank = outline_image(
            window, outline_row(window, "sibling-a"), before
        ).getpixel(sample)
        assert isinstance(highlight, tuple)
        assert isinstance(blank, tuple)
        assert highlight != blank
        end = slint_testing.LogicalPosition(x=start.x, y=start.y - row.size.height * 8)
        button = slint_testing.PointerEventButton.Left
        window.dispatch_event(slint_testing.PointerPressEvent(start, button))
        window.dispatch_event(slint_testing.PointerMoveEvent(end))
        element(window, "Outline drag preview")
        window.dispatch_event(slint_testing.PointerMoveEvent(end))
        ghost = element(window, "Outline drag preview")
        assert ghost.absolute_position.y == pytest.approx(end.y - row.size.height / 2)
        faded = outline_image(window, ghost)
        underneath = outline_image(window, ghost, before)
        underlying_pixel = underneath.getpixel(sample)
        assert isinstance(underlying_pixel, tuple)
        expected = tuple(
            round((a + b) / 2) for a, b in zip(highlight, underlying_pixel)
        )
        assert faded.getpixel(sample) == pytest.approx(expected, abs=2)
        # The faded icon and text retain the original shape and position.
        content = (40, 6, original.width - 40, original.height - 6)
        expected_content = Image.blend(original, underneath, 0.5).crop(content)
        difference = ImageChops.difference(faded.crop(content), expected_content)
        assert difference.point(lambda value: 255 if value > 3 else 0).getbbox() is None
        press_key(window, keys.Escape)
        window.dispatch_event(slint_testing.PointerReleaseEvent(end, button))
        window.dispatch_event(slint_testing.PointerMoveEvent(start))
        assert (
            outline_image(window, outline_row(window, "sibling-b")).tobytes()
            == original.tobytes()
        )


def test_outline_click_does_not_draw_focus_ring(
    editor_binary: Path,
    editor_environment: dict[str, str],
    fixture_project: Path,
) -> None:
    source = fixture_project / "OutlineCases.slint"
    with launch_editor(editor_binary, editor_environment, source) as editor:
        window = first_window(editor)
        wait_for_source(source, source.read_bytes())
        row = outline_row(window, "sibling-b")
        position = center(row)
        button = slint_testing.PointerEventButton.Left
        window.dispatch_event(slint_testing.PointerPressEvent(position, button))
        window.dispatch_event(slint_testing.PointerReleaseEvent(position, button))
        expect(row).to_be_selected()
        rendered = outline_image(window, row)
        background = rendered.getpixel((rendered.width - 40, rendered.height // 2))
        for y in range(6, rendered.height - 10):
            assert rendered.getpixel((rendered.width - 2, y)) == background
