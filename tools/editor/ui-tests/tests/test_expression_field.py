# Copyright © SixtyFPS GmbH <info@slint.dev>
# SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

from pathlib import Path

import slint_testing
from editor_sync import wait_for_source
from inspector_interactions import inspector_field
from ui_assertions import expect
from ui_driver import element, first_window, launch_editor, query, select_outline_row

EXPRESSION_SOURCE = "ExpressionCases.slint"
Role = slint_testing.AccessibleRole


def select(window: slint_testing.Window, row: str, kind: str) -> None:
    select_outline_row(window, row)
    element(window, f"Selected {kind}", role=Role.Region)


def test_bound_properties_show_an_expression_field_instead_of_their_editor(
    editor_binary: Path, editor_environment: dict[str, str], fixture_project: Path
) -> None:
    source = fixture_project / EXPRESSION_SOURCE
    baseline = source.read_bytes()

    with launch_editor(editor_binary, editor_environment, source) as editor:
        wait_for_source(source, baseline)
        window = first_window(editor)

        select(window, "plain-button", "Button")
        inspector_field(window, "Checkable", Role.Switch)
        expect(query(window, "Checkable", role=Role.Button)).to_be_hidden()
        expect(inspector_field(window, "Icon source", Role.Text)).to_have_value(
            "checker.svg"
        )
        expect(query(window, "Icon source", role=Role.Button)).to_be_hidden()

        select(window, "bound-button", "Button")
        inspector_field(window, "Checkable", Role.Button)
        expect(query(window, "Checkable", role=Role.Switch)).to_be_hidden()
        inspector_field(window, "Icon source", Role.Button)
        expect(query(window, "Icon source", role=Role.Text)).to_be_hidden()

        select(window, "bound-card", "Rectangle")
        inspector_field(window, "Rectangle background", Role.Button)
        inspector_field(window, "Corner radius", Role.Button)
        expect(
            query(window, "Top left corner radius", role=Role.TextInput)
        ).to_be_hidden()
        inspector_field(window, "Open Rectangle background in VS Code", Role.Button)

        select(window, "gradient-card", "Rectangle")
        inspector_field(window, "Rectangle background color picker", Role.Button)

        select(window, "bound-text", "Text")
        inspector_field(window, "Text content", Role.Button)
        expect(query(window, "Text content", role=Role.TextInput)).to_be_hidden()
        inspector_field(window, "Font size", Role.Button)
        expect(query(window, "Font size", role=Role.TextInput)).to_be_hidden()
        inspector_field(window, "Font weight", Role.Button)
        expect(query(window, "Font weight", role=Role.Combobox)).to_be_hidden()

        for row, kind in (
            ("translated-text", "Text"),
            ("translated-edit", "LineEdit"),
        ):
            select(window, row, kind)
            inspector_field(window, "Text content", Role.Button)
            expect(query(window, "Text content", role=Role.TextInput)).to_be_hidden()

        select(window, "bound-box", "Rectangle")
        for label in ("Position X", "Width", "Rotation", "Z order"):
            inspector_field(window, label, Role.Button)
            expect(query(window, label, role=Role.TextInput)).to_be_hidden()
        expect(query(window, "Rotation dial", role=Role.Slider)).to_be_hidden()
        inspector_field(window, "Height", Role.TextInput)
        expect(element(window, "Rectangle resize bottom-right")).to_be_enabled(False)
        expect(query(window, "Rectangle rotate top-left")).to_be_hidden()

        select(window, "bound-card", "Rectangle")
        expect(element(window, "Rectangle resize bottom-right")).to_be_enabled()

        select(window, "pointer-area", "TouchArea")
        inspector_field(window, "Mouse Cursor", Role.Combobox)

        select(window, "bound-area", "TouchArea")
        inspector_field(window, "Mouse Cursor", Role.Button)
        expect(query(window, "Mouse Cursor", role=Role.Combobox)).to_be_hidden()

    assert source.read_bytes() == baseline


def test_bound_section_properties_show_an_expression_field(
    editor_binary: Path, editor_environment: dict[str, str], fixture_project: Path
) -> None:
    source = fixture_project / "BoundSectionCases.slint"
    baseline = source.read_bytes()

    with launch_editor(editor_binary, editor_environment, source) as editor:
        wait_for_source(source, baseline)
        window = first_window(editor)

        select(window, "bound-panel", "Rectangle")
        expect(query(window, "Rectangle background", role=Role.Button)).to_be_visible()
        expect(
            query(window, "Rectangle background color picker", role=Role.Button)
        ).to_be_hidden()
        for label in (
            "Opacity",
            "Border width",
            "Corner radius",
            "Drop shadow",
            "Inner shadow",
        ):
            inspector_field(window, label, Role.Button)
        inspector_field(window, "Backdrop blur", Role.Button)
        expect(query(window, "Backdrop blur amount", role=Role.Slider)).to_be_hidden()
        expect(query(window, "Border width", role=Role.TextInput)).to_be_hidden()
        expect(query(window, "Enable drop shadow", role=Role.Switch)).to_be_hidden()
        expect(query(window, "Enable inner shadow", role=Role.Switch)).to_be_hidden()
        expect(query(window, "Rectangle rotate top-left")).to_be_visible()

        select(window, "bound-image", "Image")
        inspector_field(window, "Image source", Role.Button)
        expect(query(window, "Image source", role=Role.Text)).to_be_hidden()
        inspector_field(window, "Image fit", Role.Button)
        expect(query(window, "Image fit", role=Role.Combobox)).to_be_hidden()

        select(window, "literal-image", "Image")
        inspector_field(window, "Image source", Role.Text)
        expect(query(window, "Image source", role=Role.Button)).to_be_hidden()

        select(window, "wrapped-text", "Text")
        inspector_field(window, "Text Wrap", Role.Button)
        expect(query(window, "Text Wrap", role=Role.Combobox)).to_be_hidden()
        inspector_field(window, "Horizontal Alignment", Role.Button)
        expect(
            query(window, "Horizontal Alignment", role=Role.RadioGroup)
        ).to_be_hidden()

        select(window, "bound-layout", "VerticalLayout")
        inspector_field(window, "Layout padding", Role.Button)
        expect(query(window, "Layout padding", role=Role.TextInput)).to_be_hidden()

        assert source.read_bytes() == baseline
