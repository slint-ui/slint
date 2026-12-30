# Copyright © SixtyFPS GmbH <info@slint.dev>
# SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

from pathlib import Path

import pytest
import slint_testing
from conftest import REPOSITORY_ROOT
from editor_sync import wait_for_source
from inspector_interactions import inspector_field
from PIL import ImageFont
from ui_driver import element, first_window, launch_editor, select_outline_row

INTER_FONT = REPOSITORY_ROOT / "tools/editor/ui/assets/Inter-VariableFont.ttf"
LABEL_FONT_SIZE = 12
MEASUREMENT_SCALE = 10
KERNING_TOLERANCE = 0.02

SCENE = """import { Button, ComboBox, LineEdit, ProgressIndicator, ScrollView, Slider } from "std-widgets.slint";
export component LabelScene inherits Window {
    width: 390px;
    height: 720px;
    button := Button { text: "Button"; }
    combo-box := ComboBox { model: ["One"]; }
    focus-scope := FocusScope { }
    line-edit := LineEdit { }
    progress := ProgressIndicator { }
    scroll-view := ScrollView { }
    slider := Slider { }
    text := Text { text: "Text"; }
}
"""

SWITCH_LABELS = {
    "button": ["Enabled", "Checkable", "Primary", "Colorize Icon"],
    "focus-scope": ["Enabled", "Focus on Click", "Focus on Tab Navigation"],
    "line-edit": ["Enabled", "Read-only"],
    "progress": ["Indeterminate"],
    "scroll-view": ["Enabled", "Mouse Drag Pan"],
}

FIELD_LABELS = {
    "combo-box": ["Position", "Current Index"],
    "slider": ["Minimum", "Maximum"],
    "text": ["Max Lines"],
}


def text_width(text: str) -> float:
    font = ImageFont.truetype(INTER_FONT, LABEL_FONT_SIZE * MEASUREMENT_SCALE)
    font.set_variation_by_axes([400])
    return font.getlength(text) / MEASUREMENT_SCALE


def assert_label_fits(window: slint_testing.Window, label: str) -> None:
    text = inspector_field(window, label, slint_testing.AccessibleRole.Text)
    needed = text_width(label) * (1 - KERNING_TOLERANCE)
    assert text.size.width >= needed, f"{label!r} is cut off"


@pytest.fixture
def label_scene(canvas_scene_directory: Path) -> Path:
    path = canvas_scene_directory / "LabelScene.slint"
    path.write_text(SCENE)
    return path


def test_property_labels_are_not_cut_off(
    editor_binary: Path, editor_environment: dict[str, str], label_scene: Path
) -> None:
    """Labels show their whole text, and switches line up at the right edge however long the label is."""
    with launch_editor(editor_binary, editor_environment, label_scene) as editor:
        wait_for_source(label_scene, label_scene.read_bytes())
        window = first_window(editor)
        pane = element(
            window,
            "Inspector and outline",
            role=slint_testing.AccessibleRole.Complementary,
        )
        switch_edges = set()
        for row, labels in SWITCH_LABELS.items():
            select_outline_row(window, row)
            for label in labels:
                assert_label_fits(window, label)
                switch = inspector_field(
                    window, label, slint_testing.AccessibleRole.Switch
                ).absolute_rect
                switch_edges.add(round(switch.x + switch.width))
        assert len(switch_edges) == 1
        pane_rect = pane.absolute_rect
        assert 0 < pane_rect.x + pane_rect.width - switch_edges.pop() <= 16

        for row, labels in FIELD_LABELS.items():
            select_outline_row(window, row)
            for label in labels:
                assert_label_fits(window, label)
