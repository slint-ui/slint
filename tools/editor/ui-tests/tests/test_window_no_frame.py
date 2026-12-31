# Copyright © SixtyFPS GmbH <info@slint.dev>
# SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

from pathlib import Path

import slint_testing
from editor_sync import wait_for_source
from inspector_interactions import inspector_field
from slint_testing import keys
from source_snapshot import SourceSnapshot, replace_once
from ui_assertions import expect
from ui_driver import (
    element,
    first_window,
    launch_editor,
    outline_rows,
    press_shortcut,
    query,
    select_outline_row,
)

WINDOW_SOURCE = "TitleCases.slint"


def no_frame_switch(window: slint_testing.Window) -> slint_testing.Element:
    return inspector_field(window, "No Frame", slint_testing.AccessibleRole.Switch)


def test_no_frame_switch_writes_exact_source(
    editor_binary: Path, editor_environment: dict[str, str], fixture_project: Path
) -> None:
    source = fixture_project / WINDOW_SOURCE
    baseline = source.read_bytes()
    expected = replace_once(
        baseline,
        b"    height: 480px;\n",
        b"    height: 480px;\n    no-frame: true;\n",
    )
    snapshot = SourceSnapshot.capture(fixture_project)

    with launch_editor(editor_binary, editor_environment, source) as editor:
        wait_for_source(source, baseline)
        window = first_window(editor)
        outline_rows(window)[0].invoke_accessible_default_action()
        expect(no_frame_switch(window)).to_be_checked(False)

        no_frame_switch(window).invoke_accessible_default_action()
        snapshot.wait_for_applied(expected, WINDOW_SOURCE)
        expect(no_frame_switch(window)).to_be_checked()

        press_shortcut(window, keys.Control, "z")
        snapshot.wait_for_applied(baseline, WINDOW_SOURCE)
        expect(no_frame_switch(window)).to_be_checked(False)


def test_no_frame_switch_is_hidden_for_other_elements(
    editor_binary: Path, editor_environment: dict[str, str], fixture_project: Path
) -> None:
    source = fixture_project / WINDOW_SOURCE
    with launch_editor(editor_binary, editor_environment, source) as editor:
        wait_for_source(source, source.read_bytes())
        window = first_window(editor)
        select_outline_row(window, "titled-group-box")
        element(window, "Selected GroupBox", role=slint_testing.AccessibleRole.Region)
        inspector_field(window, "Title", slint_testing.AccessibleRole.TextInput)
        expect(
            query(window, "No Frame", role=slint_testing.AccessibleRole.Switch)
        ).to_be_hidden()
