# Copyright © SixtyFPS GmbH <info@slint.dev>
# SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

import pytest


@pytest.mark.parametrize("operation", ["redo", "new edit"])
def test_silent_host_timeout_preserves_redo(open_history_editor, operation):
    with open_history_editor("A") as editor:
        editor.edit("A2")
        editor.undo()
        editor.expect_revisions("A1", "B1")

        with editor.host_drops_next_request() as start:
            editor.request_history_operation(operation)
        editor.expect_timeout(start, "A1")
        editor.redo()
        editor.expect_revisions("A2", "B1")


def test_external_edit_racing_with_undo_can_itself_be_undone(open_history_editor):
    with open_history_editor("A") as editor:
        editor.edit("A2")
        with editor.host_drops_next_request():
            editor.undo()
        editor.external_edit("A3")

        editor.undo()
        editor.expect_revisions("A2", "B1")
        editor.undo()
        editor.expect_revisions("A1", "B1")
