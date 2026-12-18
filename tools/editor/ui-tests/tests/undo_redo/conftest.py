# Copyright © SixtyFPS GmbH <info@slint.dev>
# SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

import shutil
import time
from contextlib import contextmanager
from pathlib import Path

import pytest
import slint_testing
from editor_sync import current_editor_sync, wait_for_source
from inspector_interactions import edit_field
from PIL import Image
from source_snapshot import SourceSnapshot, replace_once
from ui_assertions import expect
from ui_driver import (
    element,
    file_row,
    first_window,
    launch_editor,
    query,
    redo_shortcut,
    select_outline_row,
    undo_shortcut,
    wait_until,
)

ROLE = slint_testing.AccessibleRole
HISTORY_FIXTURE = Path(__file__).resolve().parents[2] / "fixtures" / "history"


class HistoryEditor:
    def __init__(self, window, project, current):
        self.window = window
        self.project = project
        self.current = current
        self.original = SourceSnapshot.capture(project)
        self.manifest = project / "slint-project.json"
        self.original_manifest = self.manifest.read_bytes()
        self.original_image = (project / "I.png").read_bytes()

    def source(self, revision):
        name = revision[0]
        return replace_once(
            self.original.sources[Path(f"{name}.slint")],
            f'"{name}1"'.encode(),
            f'"{revision}"'.encode(),
        )

    def open(self, name):
        path = self.project / f"{name}.slint"
        file_row(self.window, path).invoke_accessible_default_action()
        self.current = name
        self.wait_for_open_file()

    def open_image(self):
        file_row(self.window, self.project / "I.png").invoke_accessible_default_action()
        element(self.window, "Image asset editor", role=ROLE.Main)

    def expect_image_preserves_revision(self, revision):
        SourceSnapshot(
            self.project,
            self.original.sources | {Path("A.slint"): self.source(revision)},
        ).assert_unchanged()

    def wait_for_open_file(self):
        path = self.project / f"{self.current}.slint"
        expect(file_row(self.window, path)).to_be_selected(timeout=15)
        element(self.window, f"{self.current.lower()}-revision", role=ROLE.ListItem)
        wait_for_source(path, path.read_bytes())

    def request_edit(self, revision):
        assert self.current == revision[0]
        select_outline_row(self.window, f"{self.current.lower()}-revision")
        edit_field(self.window, "Text content", revision, ROLE.TextInput)

    def edit(self, revision):
        self.request_edit(revision)
        self.wait_for_revision(revision)

    def external_edit(self, revision, *, wait_for_compile=True):
        (self.project / f"{revision[0]}.slint").write_bytes(self.source(revision))
        if wait_for_compile:
            self.wait_for_revision(revision)

    def wait_for_revision(self, revision):
        wait_for_source(self.project / f"{revision[0]}.slint", self.source(revision))
        element(self.window, revision, role=ROLE.Text)

    def undo(self):
        undo_shortcut(self.window)

    def redo(self):
        redo_shortcut(self.window)

    def expect_revisions(self, first, second, *, stay=False):
        expected = SourceSnapshot(
            self.project,
            {Path("A.slint"): self.source(first), Path("B.slint"): self.source(second)},
        )
        active = first if self.current == "A" else second
        expected.wait_for_applied(self.source(active), f"{self.current}.slint")
        element(self.window, active, role=ROLE.Text)
        if stay:
            expected.assert_unchanged()
        if self.current == "A":
            self.wait_for_revision(second)

    @contextmanager
    def host_drops_next_request(self):
        marker = current_editor_sync.get().directory / "drop-next-edit"
        marker.touch()
        yield time.monotonic()
        wait_until(
            lambda: not marker.exists(), message="host received the workspace edit"
        )

    def request_history_operation(self, operation):
        if operation == "redo":
            self.redo()
        else:
            assert operation == "new edit"
            self.request_edit("A3")

    def expect_timeout(self, start, revision):
        wait_for_source(
            self.project / f"{self.current}.slint", self.source(revision), timeout=8
        )
        assert time.monotonic() - start >= 5, (
            "Edit unlocked before the five-second timeout"
        )

    def break_dependency(self):
        dependency = self.project / "B.slint"
        dependency.write_bytes(self.source("B1") + b"\nthis is invalid Slint\n")
        card = element(self.window, "Stale preview", role=ROLE.Region)
        element(card, "B.slint", role=ROLE.Text)

    def change_asset(self):
        Image.new("RGB", (4, 4), "blue").save(self.project / "I.png")

    def remove_asset(self):
        (self.project / "I.png").unlink()

    def change_project_display(self):
        self.manifest.write_bytes(
            replace_once(self.original_manifest, b"Test canvas", b"New display")
        )

    def saved_files(self):
        image = self.project / "I.png"
        return (
            SourceSnapshot.capture(self.project),
            self.manifest.read_bytes(),
            image.read_bytes() if image.exists() else None,
        )

    def expect_restore_rejected(self, before):
        wait_for_source(self.project / "A.slint", self.source("A1"))
        before[0].assert_unchanged()
        assert self.saved_files() == before
        element(self.window, "Stale preview", role=ROLE.Region)

    def open_restore_warning(self):
        wait_for_source(self.manifest, self.manifest.read_bytes())
        card = element(self.window, "Stale preview", role=ROLE.Region)
        restore = element(card, "Restore Last Successful Compilation", role=ROLE.Button)
        warning = query(
            self.window, "Restore Last Successful Compilation?", role=ROLE.Region
        )

        def opened_warning():
            if not warning.find_all():
                restore.invoke_accessible_default_action()
            return next(iter(warning.find_all()), None)

        wait_until(opened_warning)
        return element(
            self.window, "Restore Last Successful Compilation?", role=ROLE.Region
        )

    def expect_restored(self):
        self.expect_revisions("A1", "B1")
        assert self.manifest.read_bytes() == self.original_manifest
        assert (self.project / "I.png").read_bytes() == self.original_image
        expect(query(self.window, "Stale preview")).to_be_hidden()


@pytest.fixture
def open_history_editor(editor_binary, editor_environment, canvas_scene_directory):
    project = canvas_scene_directory
    for source in HISTORY_FIXTURE.glob("*.slint"):
        shutil.copy(source, project)
    Image.new("RGB", (4, 4), "red").save(project / "I.png")

    @contextmanager
    def open_editor(name):
        with launch_editor(
            editor_binary, editor_environment, project / f"{name}.slint"
        ) as app:
            editor = HistoryEditor(first_window(app), project, name)
            editor.wait_for_open_file()
            yield editor

    return open_editor
