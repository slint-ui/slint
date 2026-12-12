# Copyright © SixtyFPS GmbH <info@slint.dev>
# SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

import re

import slint_testing
from ui_driver import element


def expect_restore_warning(warning, files):
    labels = [
        child.accessible_label for child in warning.query_descendants().find_all()
    ]
    text = "\n".join(labels)
    message = next(label for label in labels if "\n\n" in label)
    listed_files = message.rsplit("\n\n", 1)[1].splitlines()
    assert sorted(listed_files) == sorted(f"• {path}" for path in files)
    assert re.search(
        r"just now|less than (?:a|one) minute ago|\b(?:\d+|a|an|one) (?:seconds?|minutes?|hours?) ago",
        text,
        re.IGNORECASE,
    )
    assert re.search(r"undo|undone|irreversible", text, re.IGNORECASE)


def confirm_restore(warning):
    element(
        warning, "Restore", role=slint_testing.AccessibleRole.Button
    ).invoke_accessible_default_action()


def open_and_check_restore_warning(editor):
    before = editor.saved_files()
    warning = editor.open_restore_warning()
    expect_restore_warning(
        warning, ["A.slint", "B.slint", "I.png", "slint-project.json"]
    )
    assert editor.saved_files() == before
    return warning


def test_restore_overwrites_changed_sources_and_image(open_history_editor):
    with open_history_editor("A") as editor:
        editor.expect_revisions("A1", "B1")
        editor.break_dependency()
        editor.external_edit("A2", wait_for_compile=False)
        editor.change_project_display()

        warning = open_and_check_restore_warning(editor)
        editor.change_asset()
        confirm_restore(warning)
        editor.expect_restored()


def test_restore_recreates_missing_image_with_unchanged_open_file(open_history_editor):
    with open_history_editor("A") as editor:
        editor.expect_revisions("A1", "B1")
        editor.break_dependency()
        editor.change_project_display()

        warning = open_and_check_restore_warning(editor)
        editor.remove_asset()
        confirm_restore(warning)
        editor.expect_restored()


def test_compile_with_missing_image_preserves_last_complete_snapshot(
    open_history_editor,
):
    with open_history_editor("A") as editor:
        editor.expect_revisions("A1", "B1")
        editor.remove_asset()
        editor.external_edit("A2")
        editor.break_dependency()

        warning = editor.open_restore_warning()
        confirm_restore(warning)
        editor.expect_restored()


def test_restore_rejects_a_cached_source_changed_after_the_warning(open_history_editor):
    with open_history_editor("A") as editor:
        editor.break_dependency()
        warning = editor.open_restore_warning()
        editor.change_project_display()
        before = editor.saved_files()

        confirm_restore(warning)
        editor.expect_restore_rejected(before)
