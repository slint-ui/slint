# Copyright © SixtyFPS GmbH <info@slint.dev>
# SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

from pathlib import Path

import slint_testing
from editor_sync import wait_for_source
from inspector_interactions import inspector_field
from slint_testing import keys
from source_snapshot import SourceSnapshot, replace_once
from ui_assertions import expect
from ui_driver import first_window, launch_editor, press_shortcut, select_outline_row

MENU_BAR_SOURCE = "MenuBarCases.slint"


def visible_switch(window: slint_testing.Window) -> slint_testing.Element:
    return inspector_field(window, "Visible", slint_testing.AccessibleRole.Switch)


def test_menu_bar_visible_switch_writes_exact_source(
    editor_binary: Path, editor_environment: dict[str, str], fixture_project: Path
) -> None:
    source = fixture_project / MENU_BAR_SOURCE
    baseline = source.read_bytes()
    expected = replace_once(
        baseline,
        b"    app-menu-bar := MenuBar {\n",
        b"    app-menu-bar := MenuBar {\n        visible: false;\n",
    )
    snapshot = SourceSnapshot.capture(fixture_project)

    with launch_editor(editor_binary, editor_environment, source) as editor:
        wait_for_source(source, baseline)
        window = first_window(editor)
        select_outline_row(window, "app-menu-bar")
        expect(visible_switch(window)).to_be_checked()

        visible_switch(window).invoke_accessible_default_action()
        snapshot.wait_for_applied(expected, MENU_BAR_SOURCE)
        expect(visible_switch(window)).to_be_checked(False)

        press_shortcut(window, keys.Control, "z")
        snapshot.wait_for_applied(baseline, MENU_BAR_SOURCE)
        expect(visible_switch(window)).to_be_checked()

        press_shortcut(window, keys.Control, keys.Shift, "z")
        snapshot.wait_for_applied(expected, MENU_BAR_SOURCE)
        expect(visible_switch(window)).to_be_checked(False)
