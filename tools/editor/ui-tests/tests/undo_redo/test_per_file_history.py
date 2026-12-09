# Copyright © SixtyFPS GmbH <info@slint.dev>
# SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

import pytest


def test_switching_files_without_editing_preserves_history(open_history_editor):
    with open_history_editor("A") as editor:
        editor.edit("A2")
        editor.open("B")
        editor.open("A")
        editor.undo()
        editor.expect_revisions("A1", "B1")
        editor.redo()
        editor.expect_revisions("A2", "B1")


def test_dependency_reload_preserves_the_open_files_redo_steps(open_history_editor):
    with open_history_editor("A") as editor:
        editor.edit("A2")
        editor.edit("A3")
        editor.undo()
        editor.expect_revisions("A2", "B1")
        editor.undo()
        editor.expect_revisions("A1", "B1")

        editor.external_edit("B2")
        editor.redo()
        editor.expect_revisions("A2", "B2")
        editor.redo()
        editor.expect_revisions("A3", "B2")


def test_undo_redo_only_affects_the_open_file(open_history_editor):
    with open_history_editor("A") as editor:
        editor.edit("A2")
        editor.open("B")
        editor.edit("B2")

        editor.open("A")
        editor.undo()
        editor.expect_revisions("A1", "B2")
        editor.redo()
        editor.expect_revisions("A2", "B2")

        editor.open("B")
        editor.undo()
        editor.expect_revisions("A2", "B1")
        editor.redo()
        editor.expect_revisions("A2", "B2")


def test_undo_records_outside_edits_to_the_open_file(open_history_editor):
    with open_history_editor("B") as editor:
        editor.open("A")
        editor.external_edit("A2")
        editor.external_edit("B2")
        editor.undo()
        editor.expect_revisions("A1", "B2")

        editor.external_edit("A3")
        editor.external_edit("B3")
        editor.undo()
        editor.expect_revisions("A1", "B3")
        editor.redo()
        editor.expect_revisions("A3", "B3")

        editor.open("B")
        editor.undo()
        editor.expect_revisions("A3", "B1")
        editor.redo()
        editor.expect_revisions("A3", "B3")


@pytest.mark.parametrize(
    "wait_for_reload", [False, True], ids=["before-reload", "after-reload"]
)
def test_redo_after_external_edit_preserves_source(
    open_history_editor, wait_for_reload
):
    with open_history_editor("A") as editor:
        editor.edit("A2")
        editor.undo()
        editor.expect_revisions("A1", "B1")

        editor.external_edit("A3", wait_for_compile=wait_for_reload)
        editor.redo()
        editor.expect_revisions("A3", "B1", stay=True)
        editor.undo()
        editor.expect_revisions("A1", "B1")


def test_oldest_undo_entry_is_evicted_across_files(open_history_editor):
    with open_history_editor("A") as editor:
        editor.edit("A2")
        editor.open("B")
        for revision in range(2, 65):
            editor.edit(f"B{revision}")

        editor.open("A")
        editor.edit("A3")
        editor.undo()
        editor.expect_revisions("A2", "B64")
        editor.undo()
        editor.expect_revisions("A2", "B64", stay=True)
        editor.redo()
        editor.expect_revisions("A3", "B64")


def test_image_view_suspends_history_until_the_source_is_reopened(open_history_editor):
    with open_history_editor("A") as editor:
        editor.edit("A2")
        editor.edit("A3")
        editor.undo()
        editor.expect_revisions("A2", "B1")

        editor.open_image()
        editor.undo()
        editor.expect_image_preserves_revision("A2")
        editor.redo()
        editor.expect_image_preserves_revision("A2")

        editor.open("A")
        editor.redo()
        editor.expect_revisions("A3", "B1")
        editor.undo()
        editor.expect_revisions("A2", "B1")
