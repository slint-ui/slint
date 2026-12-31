# Copyright © SixtyFPS GmbH <info@slint.dev>
# SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

from pathlib import Path

import slint_testing
from editor_sync import wait_for_source
from inspector_interactions import edit_field, inspector_field, wait_for_field
from source_snapshot import SourceSnapshot, replace_once
from ui_assertions import expect
from ui_driver import first_window, launch_editor, query, select_outline_row

SOURCE = "PropertyFields.slint"
CONTENT = b"""import { Button, CheckBox, Switch, TextEdit } from "std-widgets.slint";

component FancyButton inherits Button { }

component Chip inherits Rectangle {
    in property <bool> checkable: true;
    in-out property <bool> checked;
    in property <int> font-weight;
    in property <bool> font-italic;
}

component Badge inherits Rectangle {
    in property <string> font-family: "Inter";
    in property <relative-font-size> font-size: 2rem;
}

enum Axis { horizontal, depth }

enum TextWrap { up, down }

component Ruler inherits Rectangle {
    in property <Axis> orientation: depth;
    in property <TextWrap> wrap: down;
    in property <length> minimum: 5px;
    in property <length> maximum: 50px;
    in property <length> value: 20px;
    in property <string> font-family: "Inter";
    in property <string> font-size: "big";
    in property <TextOverflow> overflow: elide;
}

component Gauge inherits Rectangle {
    in property <string> kind;
    in property <Orientation> orientation: vertical;
    in property <float> minimum: 5;
    in property <float> maximum: 50;
    in property <float> value: 20;
}

export component PropertyFields inherits Window {
    width: 600px;
    height: 600px;

    inspect-switch := Switch { x: 0px; y: 0px; }
    inspect-checkbox := CheckBox { x: 0px; y: 50px; text: "Check"; }
    inspect-text-edit := TextEdit {
        x: 0px;
        y: 100px;
        width: 200px;
        height: 80px;
    }
    inspect-text-input := TextInput { x: 0px; y: 200px; width: 200px; height: 30px; }
    inspect-button := FancyButton { x: 0px; y: 250px; text: "Fancy"; }
    inspect-gauge := Gauge { x: 0px; y: 300px; width: 100px; height: 50px; }
    inspect-chip := Chip { x: 0px; y: 350px; width: 100px; height: 40px; }
    inspect-badge := Badge { x: 120px; y: 400px; width: 100px; height: 50px; }
    inspect-ruler := Ruler { x: 0px; y: 400px; width: 100px; height: 50px; }
}
"""

COMBOBOX = slint_testing.AccessibleRole.Combobox
SWITCH = slint_testing.AccessibleRole.Switch
TEXT_INPUT = slint_testing.AccessibleRole.TextInput


def test_fields_follow_the_properties_of_the_element(
    editor_binary: Path, editor_environment: dict[str, str], fixture_project: Path
) -> None:
    source = fixture_project / SOURCE
    source.write_bytes(CONTENT)
    with launch_editor(editor_binary, editor_environment, source) as editor:
        wait_for_source(source, CONTENT)
        window = first_window(editor)

        select_outline_row(window, "inspect-switch")
        expect(inspector_field(window, "Checked", SWITCH)).to_be_checked(False)

        select_outline_row(window, "inspect-checkbox")
        inspector_field(window, "Font size", TEXT_INPUT)
        inspector_field(window, "Font weight", COMBOBOX)
        expect(query(window, "Font family")).to_be_hidden()

        select_outline_row(window, "inspect-text-edit")
        wait_for_field(window, "Text Wrap", "Word wrap", COMBOBOX)
        expect(query(window, "Max lines")).to_be_hidden()

        select_outline_row(window, "inspect-text-input")
        wait_for_field(window, "Text Wrap", "No wrap", COMBOBOX)
        wait_for_field(window, "Input Type", "Text", COMBOBOX)
        inspector_field(window, "Font family", TEXT_INPUT)
        inspector_field(window, "Align middle")

        select_outline_row(window, "inspect-button")
        inspector_field(window, "Primary", SWITCH)
        inspector_field(window, "Checkable", SWITCH)
        expect(query(window, "Checked", role=SWITCH)).to_be_hidden()


def test_custom_component_shows_its_own_defaults(
    editor_binary: Path, editor_environment: dict[str, str], fixture_project: Path
) -> None:
    source = fixture_project / SOURCE
    source.write_bytes(CONTENT)
    with launch_editor(editor_binary, editor_environment, source) as editor:
        wait_for_source(source, CONTENT)
        window = first_window(editor)
        select_outline_row(window, "inspect-gauge")

        wait_for_field(window, "Orientation", "Vertical", COMBOBOX)
        wait_for_field(window, "Range minimum", "5", TEXT_INPUT)
        wait_for_field(window, "Range maximum", "50", TEXT_INPUT)
        wait_for_field(window, "Range value", "20", TEXT_INPUT)
        expect(query(window, "Range step")).to_be_hidden()
        # A string property that shares its name with StandardButton.kind.
        expect(query(window, "Button Kind")).to_be_hidden()


def test_fields_do_not_need_the_other_properties_of_their_section(
    editor_binary: Path, editor_environment: dict[str, str], fixture_project: Path
) -> None:
    source = fixture_project / SOURCE
    source.write_bytes(CONTENT)
    with launch_editor(editor_binary, editor_environment, source) as editor:
        wait_for_source(source, CONTENT)
        window = first_window(editor)
        select_outline_row(window, "inspect-chip")

        expect(inspector_field(window, "Checkable", SWITCH)).to_be_checked()
        expect(inspector_field(window, "Checked", SWITCH)).to_be_checked(False)
        inspector_field(window, "Font weight", COMBOBOX)
        inspector_field(window, "Italic", SWITCH)
        expect(query(window, "Font size")).to_be_hidden()


def test_look_alike_property_types_have_no_fields(
    editor_binary: Path, editor_environment: dict[str, str], fixture_project: Path
) -> None:
    source = fixture_project / SOURCE
    source.write_bytes(CONTENT)
    with launch_editor(editor_binary, editor_environment, source) as editor:
        wait_for_source(source, CONTENT)
        window = first_window(editor)
        select_outline_row(window, "inspect-ruler")

        wait_for_field(window, "Text Overflow", "Elide", COMBOBOX)
        inspector_field(window, "Font family", TEXT_INPUT)
        for label in ("Font size", "Orientation", "Range value", "Text Wrap"):
            expect(query(window, label)).to_be_hidden()

        select_outline_row(window, "inspect-badge")
        inspector_field(window, "Font family", TEXT_INPUT)
        expect(query(window, "Font size")).to_be_hidden()


def test_text_edit_wrap_writes_exact_source(
    editor_binary: Path, editor_environment: dict[str, str], fixture_project: Path
) -> None:
    source = fixture_project / SOURCE
    source.write_bytes(CONTENT)
    snapshot = SourceSnapshot.capture(fixture_project)
    with launch_editor(editor_binary, editor_environment, source) as editor:
        wait_for_source(source, CONTENT)
        window = first_window(editor)
        select_outline_row(window, "inspect-text-edit")
        edit_field(window, "Text Wrap", "no-wrap", COMBOBOX)
        snapshot.wait_for_applied(
            replace_once(
                CONTENT,
                b"        width: 200px;\n",
                b"        width: 200px;\n        wrap: no-wrap;\n",
            ),
            relative_path=SOURCE,
        )
        wait_for_field(window, "Text Wrap", "No wrap", COMBOBOX)
