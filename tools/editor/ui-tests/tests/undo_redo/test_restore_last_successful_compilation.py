# Copyright © SixtyFPS GmbH <info@slint.dev>
# SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

import re

import pytest
import slint_testing
from ui_driver import element


def expect_restore_warning(warning, files):
    labels = [
        child.accessible_label for child in warning.query_descendants().find_all()
    ]
    text = "\n".join(labels)
    assert set(re.findall(r"[\w.-]+\.(?:slint|png)\b", text)) == set(files)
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


@pytest.mark.parametrize(
    "missing_asset", [False, True], ids=["overwrite-image", "recreate-image"]
)
def test_restore_last_successful_compilation(open_history_editor, missing_asset):
    with open_history_editor("A") as editor:
        editor.expect_revisions("A1", "B1")
        editor.break_dependency()
        editor.external_edit("A2", wait_for_compile=False)
        editor.change_asset(missing_asset)
        before_restore = editor.saved_files()

        warning = editor.open_restore_warning()
        expect_restore_warning(warning, ["A.slint", "B.slint", "I.png"])
        assert editor.saved_files() == before_restore
        confirm_restore(warning)
        editor.expect_restored()
