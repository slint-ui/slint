# Copyright © SixtyFPS GmbH <info@slint.dev>
# SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

import time
from pathlib import Path

import pytest
import slint_testing
from inspector_interactions import wait_for_field
from source_snapshot import SourceSnapshot
from ui_assertions import expect
from ui_driver import (
    element,
    elements,
    first_window,
    launch_editor,
    select_outline_row,
)


def assert_editor_stable(
    editor: slint_testing.Application,
    window: slint_testing.Window,
    original_handle: object,
    original_size: slint_testing.PhysicalSize,
) -> None:
    assert editor.process.poll() is None
    assert window.handle == original_handle
    assert window.size == original_size


@pytest.mark.parametrize("continuous_messages", [False, True])
def test_external_root_source_reload(
    editor_binary: Path,
    editor_environment: dict[str, str],
    fixture_project: Path,
    continuous_messages: bool,
) -> None:
    source_file = fixture_project / "Main.slint"
    if continuous_messages:
        original = source_file.read_text()
        closing_brace = original.rfind("}")
        source_file.write_text(
            original[:closing_brace]
            + '    Timer { interval: 10ms; running: true; triggered => { debug("reload pulse"); } }\n'
            + original[closing_brace:]
        )
    snapshot = SourceSnapshot.capture(fixture_project)
    with launch_editor(editor_binary, editor_environment, source_file) as editor:
        window = first_window(editor)
        element(window, "Fixture text", role=slint_testing.AccessibleRole.Text)
        handle, size = window.handle, window.size
        expected = source_file.read_bytes().replace(
            b"Fixture text", b"Reloaded root", 1
        )
        source_file.write_bytes(expected)
        snapshot.wait_for_exact(expected)
        element(
            window, "Reloaded root", role=slint_testing.AccessibleRole.Text, timeout=15
        )
        assert not elements(window, "Fixture text")
        assert_editor_stable(editor, window, handle, size)


def test_rapid_root_writes_show_newest_revision(
    editor_binary: Path,
    editor_environment: dict[str, str],
    fixture_project: Path,
) -> None:
    source_file = fixture_project / "Main.slint"
    snapshot = SourceSnapshot.capture(fixture_project)
    with launch_editor(editor_binary, editor_environment, source_file) as editor:
        window = first_window(editor)
        element(window, "Fixture text", role=slint_testing.AccessibleRole.Text)
        handle, size = window.handle, window.size
        original = source_file.read_bytes()
        source_file.write_bytes(original.replace(b"Fixture text", b"Revision one"))
        source_file.write_bytes(original.replace(b"Fixture text", b"Revision two"))
        expected = original.replace(b"Fixture text", b"Newest revision")
        source_file.write_bytes(expected)
        snapshot.wait_for_exact(expected)
        element(
            window,
            "Newest revision",
            role=slint_testing.AccessibleRole.Text,
            timeout=15,
        )
        deadline = time.monotonic() + 0.25
        while time.monotonic() < deadline:
            assert source_file.read_bytes() == expected
            assert not elements(window, "Revision one")
            assert not elements(window, "Revision two")
            time.sleep(0.02)
        assert_editor_stable(editor, window, handle, size)


@pytest.mark.usefixtures("canvas_scene_directory")
def test_imported_dependency_reload(
    editor_binary: Path,
    editor_environment: dict[str, str],
    tmp_path: Path,
) -> None:
    source_file = tmp_path / "bar.slint"
    source_file.write_text(
        'import { Foo } from "foo.slint";\n'
        "export component Bar inherits Window { instance := Foo {} }\n"
    )
    imported_file = tmp_path / "foo.slint"
    imported_file.write_text(
        'export component Foo { Text { text: "Imported component"; } }\n'
    )
    snapshot = SourceSnapshot.capture(tmp_path)
    with launch_editor(editor_binary, editor_environment, source_file) as editor:
        window = first_window(editor)
        element(window, "Imported component", role=slint_testing.AccessibleRole.Text)
        instance = select_outline_row(window, "instance")
        handle, size = window.handle, window.size
        expected = b'export component Foo inherits Rectangle { Text { text: "Reloaded import"; } }\n'
        imported_file.write_bytes(expected)
        snapshot.wait_for_exact(expected, "foo.slint")
        element(
            window,
            "Reloaded import",
            role=slint_testing.AccessibleRole.Text,
            timeout=15,
        )
        expect(instance).to_be_selected()
        assert_editor_stable(editor, window, handle, size)

        expected = b'export component Foo inherits Text { text: "Inherited text"; }\n'
        imported_file.write_bytes(expected)
        snapshot.wait_for_applied(expected, "foo.slint")
        wait_for_field(window, "Text content", "Inherited text")
