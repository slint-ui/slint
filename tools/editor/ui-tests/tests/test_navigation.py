# Copyright © SixtyFPS GmbH <info@slint.dev>
# SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

import sys
from pathlib import Path

import slint_testing
from editor_sync import wait_for_source
from slint_testing import keys
from source_snapshot import SourceSnapshot
from ui_assertions import expect
from ui_driver import (
    PALETTE_KINDS,
    element,
    elements,
    file_row,
    first_window,
    launch_editor,
    palette_row,
    press_key,
    press_keys,
    press_shortcut,
    query,
    screenshot,
    select_outline_row,
    wait_until,
)


def test_recompilation_preserves_inspector_focus_after_file_tree_navigation(
    editor_binary: Path,
    editor_environment: dict[str, str],
    fixture_project: Path,
) -> None:
    source = fixture_project / "Main.slint"
    with launch_editor(editor_binary, editor_environment, source) as editor:
        window = first_window(editor)
        element(window, "Fixture text", role=slint_testing.AccessibleRole.Text)
        file_row(window, source).invoke_accessible_default_action()
        select_outline_row(window, "root-rectangle")
        field = element(
            window, "Position X", role=slint_testing.AccessibleRole.TextInput
        )
        field.invoke_accessible_default_action()
        for _ in field.accessible_value:
            press_key(window, keys.Delete)
        press_keys(window, "99")
        snapshot = SourceSnapshot.capture(fixture_project)
        press_key(window, keys.Return)
        expected = snapshot.sources[Path("Main.slint")].replace(
            b"x: 40px;", b"x: 99px;", 1
        )
        snapshot.wait_for_applied(expected)
        press_key(window, "7")
        expect(field).to_have_value("997")
        press_key(window, keys.Return)
        snapshot.wait_for_applied(expected.replace(b"x: 99px;", b"x: 997px;", 1))
        expect(query(window, "Rename Main.slint")).to_be_hidden()


def test_tab_navigation_skips_the_embedded_preview(
    editor_binary: Path,
    editor_environment: dict[str, str],
    fixture_project: Path,
) -> None:
    source = fixture_project / "PreviewTabOrder.slint"
    source.write_text("""import { Button, LineEdit } from "std-widgets.slint";

export component PreviewTabOrder inherits Window {
    width: 320px;
    height: 240px;

    focus-indicator := Text {
        accessible-label: self.text;
        text: button.has-focus ? "Preview button focused" :
            input.has-focus ? "Preview input focused" : "Preview unfocused";
    }
    button := Button { x: 20px; y: 40px; text: "Preview button"; }
    input := LineEdit { x: 20px; y: 90px; width: 200px; }
    marker := Rectangle { x: 20px; y: 140px; width: 80px; height: 40px; }
}
""")
    with launch_editor(editor_binary, editor_environment, source) as editor:
        wait_for_source(source, source.read_bytes())
        window = first_window(editor)
        select_outline_row(window, "marker")
        position = element(
            window, "Position X", role=slint_testing.AccessibleRole.TextInput
        )
        indicator = element(window, id="PreviewTabOrder::focus-indicator")
        position.invoke_accessible_default_action()

        # Step across the canvas in both directions from the first Inspector field.
        for shortcut in (
            (keys.Shift, keys.Tab),
            (keys.Shift, keys.Tab),
            (keys.Tab,),
            (keys.Tab,),
        ):
            press_shortcut(window, *shortcut)
            assert indicator.accessible_label == "Preview unfocused"

        press_key(window, "7")
        expect(position).to_have_value("7")


def test_file_tree_creates_and_deletes_file(
    editor_binary: Path,
    editor_environment: dict[str, str],
    fixture_project: Path,
) -> None:
    source = fixture_project / "Main.slint"
    created = fixture_project / "NewComponent.slint"
    with launch_editor(editor_binary, editor_environment, source) as editor:
        wait_for_source(source, source.read_bytes())
        window = first_window(editor)
        element(
            window, "New Slint file", role=slint_testing.AccessibleRole.Button
        ).invoke_accessible_default_action()
        wait_for_source(created, created.read_bytes())
        row = file_row(window, created)
        expect(row).to_be_selected()
        row.single_click(slint_testing.PointerEventButton.Right)
        element(window, "Delete…").single_click(slint_testing.PointerEventButton.Left)
        element(
            window, "Delete", role=slint_testing.AccessibleRole.Button
        ).invoke_accessible_default_action()

        expect(
            query(window, str(created), role=slint_testing.AccessibleRole.ListItem)
        ).to_be_hidden()
        assert not created.exists()


def test_file_tree_renames_file_inline(
    editor_binary: Path,
    editor_environment: dict[str, str],
    fixture_project: Path,
) -> None:
    source = fixture_project / "Main.slint"
    target = fixture_project / "Renamed.slint"
    expected = source.read_text()
    with launch_editor(editor_binary, editor_environment, source) as editor:
        wait_for_source(source, source.read_bytes())
        window = first_window(editor)
        file_row(window, source).invoke_accessible_default_action()
        press_key(window, keys.Return if sys.platform == "darwin" else keys.F2)
        element(
            window, "Rename Main.slint", role=slint_testing.AccessibleRole.TextInput
        )

        press_key(window, keys.Backspace)
        press_keys(window, "Renamed")
        press_key(window, keys.Return)

        expect.poll(
            lambda: target.is_file() and not source.exists(),
            message="renamed file exists and original is gone",
        ).to_equal(True)
        assert target.read_text() == expected


def test_file_tree_renames_file_from_context_menu(
    editor_binary: Path,
    editor_environment: dict[str, str],
    fixture_project: Path,
) -> None:
    source = fixture_project / "Main.slint"
    target = fixture_project / "Renamed.slint"
    expected = source.read_text()
    with launch_editor(editor_binary, editor_environment, source) as editor:
        wait_for_source(source, source.read_bytes())
        window = first_window(editor)
        file_row(window, source).single_click(slint_testing.PointerEventButton.Right)
        element(window, "Rename").single_click(slint_testing.PointerEventButton.Left)
        element(
            window, "Rename Main.slint", role=slint_testing.AccessibleRole.TextInput
        )

        press_key(window, keys.Backspace)
        press_keys(window, "Renamed")
        press_key(window, keys.Return)

        expect.poll(
            lambda: target.is_file() and not source.exists(),
            message="renamed file exists and original is gone",
        ).to_equal(True)
        expect(file_row(window, target)).to_be_selected()
        assert target.read_text() == expected


def test_file_tree_copies_path_from_context_menu(
    editor_binary: Path,
    editor_environment: dict[str, str],
    fixture_project: Path,
) -> None:
    source = fixture_project / "Main.slint"
    with launch_editor(editor_binary, editor_environment, source) as editor:
        wait_for_source(source, source.read_bytes())
        window = first_window(editor)
        file_row(window, source).single_click(slint_testing.PointerEventButton.Right)
        element(window, "Copy Path").single_click(slint_testing.PointerEventButton.Left)

        file_row(window, source).single_click(slint_testing.PointerEventButton.Right)
        element(window, "Rename").single_click(slint_testing.PointerEventButton.Left)
        field = element(
            window, "Rename Main.slint", role=slint_testing.AccessibleRole.TextInput
        )
        press_shortcut(window, keys.Control, "a")
        press_shortcut(window, keys.Control, "v")
        expect(field).to_have_value(str(source))

        press_key(window, keys.Escape)
        expect(query(window, "Rename Main.slint")).to_be_hidden()
        assert source.is_file()


def test_file_tree_saves_rename_when_focus_moves(
    editor_binary: Path,
    editor_environment: dict[str, str],
    fixture_project: Path,
) -> None:
    source = fixture_project / "Main.slint"
    target = fixture_project / "Renamed.slint"
    expected = source.read_text()
    with launch_editor(editor_binary, editor_environment, source) as editor:
        wait_for_source(source, source.read_bytes())
        window = first_window(editor)
        file_row(window, source).invoke_accessible_default_action()
        press_key(window, keys.Return if sys.platform == "darwin" else keys.F2)
        element(
            window, "Rename Main.slint", role=slint_testing.AccessibleRole.TextInput
        )

        press_key(window, keys.Backspace)
        press_keys(window, "Renamed")
        file_row(
            window, fixture_project / "Sibling.slint"
        ).invoke_accessible_default_action()

        expect.poll(
            lambda: target.is_file() and not source.exists(),
            message="renamed file exists and original is gone",
        ).to_equal(True)
        expect(query(window, "Rename Main.slint")).to_be_hidden()
        assert target.read_text() == expected


def test_file_tree_limits_rename_error_to_edited_row(
    editor_binary: Path,
    editor_environment: dict[str, str],
    fixture_project: Path,
) -> None:
    source = fixture_project / "Main.slint"
    target = fixture_project / "zzzz-rename.slint"
    target.write_bytes(source.read_bytes())
    with launch_editor(editor_binary, editor_environment, source) as editor:
        wait_for_source(source, source.read_bytes())
        window = first_window(editor)
        file_row(window, source).invoke_accessible_default_action()
        press_key(window, keys.End)
        press_key(window, keys.Return if sys.platform == "darwin" else keys.F2)
        tree = element(window, "Files", role=slint_testing.AccessibleRole.Tree)
        row = element(tree, str(target), role=slint_testing.AccessibleRole.ListItem)
        rename_input = element(
            window, f"Rename {target.name}", role=slint_testing.AccessibleRole.TextInput
        )
        input_offset = rename_input.absolute_position.y - row.absolute_position.y
        row_height = row.size.height

        press_key(window, keys.Backspace)
        press_keys(window, "bad/name")
        press_key(window, keys.Return)

        message = element(window, "Enter a valid file name")
        assert (
            rename_input.absolute_position.y - row.absolute_position.y == input_offset
        )
        assert row.size.height > row_height
        assert (
            message.absolute_position.y
            >= rename_input.absolute_position.y + rename_input.size.height
        )
        assert row.absolute_rect.y >= tree.absolute_rect.y - 1
        assert (
            row.absolute_rect.y + row.absolute_rect.height
            <= tree.absolute_rect.y + tree.absolute_rect.height + 1
        )


def test_file_tree_opens_sibling_component(
    editor_binary: Path,
    editor_environment: dict[str, str],
    fixture_project: Path,
) -> None:
    snapshot = SourceSnapshot.capture(fixture_project)
    source = fixture_project / "Main.slint"
    with launch_editor(editor_binary, editor_environment, source) as editor:
        wait_for_source(source, source.read_bytes())
        window = first_window(editor)
        file_row(
            window, fixture_project / "Sibling.slint"
        ).invoke_accessible_default_action()
        element(window, "sibling-rectangle", role=slint_testing.AccessibleRole.ListItem)
        assert not elements(window, "root-text")
        snapshot.assert_unchanged()


def test_file_tree_highlights_only_new_slint_file(
    editor_binary: Path,
    editor_environment: dict[str, str],
    fixture_project: Path,
) -> None:
    source = fixture_project / "Main.slint"
    sibling = fixture_project / "Sibling.slint"
    existing = set(fixture_project.glob("*.slint"))
    with launch_editor(editor_binary, editor_environment, source) as editor:
        wait_for_source(source, source.read_bytes())
        window = first_window(editor)
        file_row(window, source).single_click(slint_testing.PointerEventButton.Left)
        press_shortcut(window, keys.Shift, keys.Tab)
        press_key(window, keys.Space)
        created = wait_until(lambda: set(fixture_project.glob("*.slint")) - existing)
        assert len(created) == 1
        (created,) = created
        expect.poll(
            lambda: file_row(window, created).accessible_item_selected
        ).to_equal(True)

        def row_background(path: Path) -> tuple[int, ...]:
            row = file_row(window, path)
            window.dispatch_event(
                slint_testing.PointerMoveEvent(slint_testing.LogicalPosition(x=1, y=1))
            )
            image = screenshot(window)
            scale = image.width / window.root_element.size.width
            pixel = image.getpixel(
                (
                    round((row.absolute_position.x + row.size.width - 10) * scale),
                    round((row.absolute_position.y + row.size.height / 2) * scale),
                )
            )
            assert isinstance(pixel, tuple)
            return pixel

        selected = row_background(created)
        assert selected != row_background(sibling)
        assert row_background(source) != selected
        assert not file_row(window, source).accessible_item_selected

        press_key(window, keys.Tab)
        press_key(window, keys.Return if sys.platform == "darwin" else keys.F2)
        expect(query(window, f"Rename {created.name}")).to_be_visible()


def test_file_tree_follows_unused_image_rename_and_delete(
    editor_binary: Path,
    editor_environment: dict[str, str],
    fixture_project: Path,
) -> None:
    source = fixture_project / "Main.slint"
    image = fixture_project / "Unused.svg"
    target = fixture_project / "Renamed.svg"
    image.write_bytes((fixture_project / "assets" / "checker.svg").read_bytes())
    with launch_editor(editor_binary, editor_environment, source) as editor:
        wait_for_source(source, source.read_bytes())
        window = first_window(editor)
        file_row(window, image).invoke_accessible_default_action()
        file_row(window, image).single_click(slint_testing.PointerEventButton.Right)
        element(window, "Rename").single_click(slint_testing.PointerEventButton.Left)
        element(
            window, "Rename Unused.svg", role=slint_testing.AccessibleRole.TextInput
        )
        press_key(window, keys.Backspace)
        press_keys(window, "Renamed")
        press_key(window, keys.Return)

        expect.poll(
            lambda: target.is_file() and not image.exists(), message="image renamed"
        ).to_equal(True)
        expect(file_row(window, target)).to_be_selected()
        image_editor = element(
            window, "Image asset editor", role=slint_testing.AccessibleRole.Main
        )
        expect.poll(
            lambda: image_editor.accessible_description, message="renamed image is open"
        ).to_equal("Renamed.svg")
        file_row(window, target).single_click(slint_testing.PointerEventButton.Right)
        element(window, "Delete…").single_click(slint_testing.PointerEventButton.Left)
        element(
            window, "Delete", role=slint_testing.AccessibleRole.Button
        ).invoke_accessible_default_action()

        expect(
            query(window, str(target), role=slint_testing.AccessibleRole.ListItem)
        ).to_be_hidden()
        assert not target.exists()


def test_file_tree_switches_image_and_component_surfaces(
    editor_binary: Path,
    editor_environment: dict[str, str],
    fixture_project: Path,
) -> None:
    snapshot = SourceSnapshot.capture(fixture_project)
    source_file = fixture_project / "Main.slint"
    assets = fixture_project / "assets"
    image = assets / "checker.svg"
    with launch_editor(editor_binary, editor_environment, source_file) as editor:
        wait_for_source(source_file, source_file.read_bytes())
        window = first_window(editor)
        element(window, "Editor canvas", role=slint_testing.AccessibleRole.Main)
        assert not elements(window, str(image))
        select_outline_row(window, "root-rectangle")
        file_row(window, assets).invoke_accessible_default_action()
        press_key(window, keys.RightArrow)
        press_key(window, keys.DownArrow)
        press_key(window, keys.Space)
        image_editor = element(
            window, "Image asset editor", role=slint_testing.AccessibleRole.Main
        )
        assert image_editor.accessible_description == "assets/checker.svg"
        modes = element(
            image_editor,
            "Image editor modes",
            role=slint_testing.AccessibleRole.TabList,
        )
        preview = element(modes, "Preview", role=slint_testing.AccessibleRole.Tab)
        nine_slice = element(modes, "9 Slice", role=slint_testing.AccessibleRole.Tab)
        expect(preview).to_be_selected()
        expect(nine_slice).to_be_selected(False)
        preview.single_click(slint_testing.PointerEventButton.Left)
        press_key(window, keys.RightArrow)
        expect(nine_slice).to_be_selected()
        press_key(window, keys.LeftArrow)
        expect(preview).to_be_selected()
        expect(nine_slice).to_be_selected(False)
        file_fields = elements(
            image_editor, "File", role=slint_testing.AccessibleRole.Text
        )
        assert file_fields
        assert {
            field.accessible_value for field in file_fields if field.accessible_value
        } == {"assets/checker.svg"}
        expect(query(window, "Editor canvas")).to_be_hidden()
        for kind in PALETTE_KINDS:
            assert not palette_row(window, kind).accessible_enabled
        file_row(window, source_file).invoke_accessible_default_action()
        element(window, "Editor canvas", role=slint_testing.AccessibleRole.Main)
        element(window, "Fixture text", role=slint_testing.AccessibleRole.Text)
        file_row(window, assets).invoke_accessible_default_action()
        expect(query(window, str(image))).to_be_hidden()
        snapshot.assert_unchanged()
