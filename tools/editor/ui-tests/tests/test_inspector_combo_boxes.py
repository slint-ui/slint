# Copyright © SixtyFPS GmbH <info@slint.dev>
# SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

from pathlib import Path

import pytest
import slint_testing
from editor_sync import wait_for_source
from inspector_interactions import inspector_field
from ui_driver import element, first_window, launch_editor, select_outline_row

SCENE = """import { LineEdit, Slider, StandardButton } from "std-widgets.slint";
export component ComboBoxScene inherits Window {
    width: 390px;
    height: 720px;
    line-edit := LineEdit { }
    slider := Slider { }
    standard-button := StandardButton { kind: ok; }
    text := Text { text: "Text"; }
    touch-area := TouchArea { }
}
"""

COMBO_BOXES = {
    "line-edit": ["Input Type"],
    "slider": ["Orientation"],
    "standard-button": ["Button Kind"],
    "text": ["Text Wrap", "Text Overflow"],
    "touch-area": ["Mouse Cursor"],
}


@pytest.fixture
def combo_box_scene(canvas_scene_directory: Path) -> Path:
    path = canvas_scene_directory / "ComboBoxScene.slint"
    path.write_text(SCENE)
    return path


def test_wide_combo_boxes_keep_the_right_margin(
    editor_binary: Path, editor_environment: dict[str, str], combo_box_scene: Path
) -> None:
    """Full-width combo boxes have equal margins on both sides, which keeps them clear of the scroll bar."""
    with launch_editor(editor_binary, editor_environment, combo_box_scene) as editor:
        wait_for_source(combo_box_scene, combo_box_scene.read_bytes())
        window = first_window(editor)
        pane = element(
            window,
            "Inspector and outline",
            role=slint_testing.AccessibleRole.Complementary,
        ).absolute_rect
        for row, labels in COMBO_BOXES.items():
            select_outline_row(window, row)
            for label in labels:
                combo = inspector_field(
                    window, label, slint_testing.AccessibleRole.Combobox
                ).absolute_rect
                left_margin = combo.x - pane.x
                right_margin = pane.x + pane.width - combo.x - combo.width
                assert right_margin == pytest.approx(left_margin, abs=1), label
