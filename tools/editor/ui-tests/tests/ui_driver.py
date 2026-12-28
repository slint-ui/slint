# Copyright © SixtyFPS GmbH <info@slint.dev>
# SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

# cspell:ignore tobytes

import contextlib
import json
import sys
import time
from collections.abc import Iterator
from io import BytesIO
from pathlib import Path
from tempfile import TemporaryDirectory

import slint_testing
from editor_sync import EditorSync, current_editor_sync
from PIL import Image
from slint_testing import keys, wait_until
from ui_assertions import expect
from ui_reporting import capture_failure, current_report, replay_stage


def screenshot(window: slint_testing.Window, *, settle: bool = True) -> Image.Image:
    previous = b""

    def settled() -> Image.Image | None:
        nonlocal previous
        image = Image.open(
            BytesIO(window.grab_window_with_mime_type("image/bmp"))
        ).convert("RGB")
        if not settle:
            return image
        data = image.tobytes()
        stable = data == previous
        previous = data
        return image if stable else None

    return wait_until(settled)


WIDGET_KINDS = ("Button", "CheckBox")
PRIMITIVE_GROUPS = {
    "Visual": ("Image", "Rectangle", "StyledText", "Text"),
    "Input & interaction": (
        "DragArea",
        "DropArea",
        "Flickable",
        "FocusScope",
        "ScaleRotateGestureHandler",
        "SwipeGestureHandler",
        "TextInput",
        "TouchArea",
        "WindowMoveArea",
    ),
    "Layouts": (
        "FlexboxLayout",
        "GridLayout",
        "HorizontalLayout",
        "VerticalLayout",
    ),
}
PRIMITIVE_KINDS = tuple(kind for group in PRIMITIVE_GROUPS.values() for kind in group)
PALETTE_KINDS = ("Image", "Rectangle", "StyledText", "Text", "TouchArea", *WIDGET_KINDS)


def double_click_at(
    window: slint_testing.Window, position: slint_testing.LogicalPosition
) -> None:
    button = slint_testing.PointerEventButton.Left
    window.dispatch_event(slint_testing.PointerMoveEvent(position))
    for _ in range(2):
        window.dispatch_event(slint_testing.PointerPressEvent(position, button))
        window.dispatch_event(slint_testing.PointerReleaseEvent(position, button))


def press_key(window: slint_testing.Window, key: str) -> None:
    window.dispatch_event(slint_testing.KeyPressedEvent(text=key))
    window.dispatch_event(slint_testing.KeyReleasedEvent(text=key))


def undo_shortcut(window: slint_testing.Window) -> None:
    press_shortcut(window, keys.Control, "z")


def redo_shortcut(window: slint_testing.Window) -> None:
    if sys.platform == "win32":
        press_shortcut(window, keys.Control, "y")
    else:
        press_shortcut(window, keys.Control, keys.Shift, "z")


def press_keys(window: slint_testing.Window, text: str) -> None:
    for key in text:
        press_key(window, key)


def first_window(
    application: slint_testing.Application,
) -> slint_testing.Window:
    window = application.first_window
    assert window is not None
    return window


def windows_of(
    application: slint_testing.Application, component: str
) -> list[slint_testing.Window]:
    return [
        window
        for window in application.windows
        if window.root_element.id == f"{component}::root"
    ]


def window_of(
    application: slint_testing.Application, component: str
) -> slint_testing.Window:
    return wait_until(lambda: next(iter(windows_of(application, component)), None))


def query(
    scope: slint_testing.Window | slint_testing.Element,
    name: str | None = None,
    *,
    role: slint_testing.AccessibleRole | None = None,
    id: str | None = None,
) -> slint_testing.ElementQuery:
    """The query that element() and elements() run, for assertions on its matches."""
    query = scope.query_descendants()
    if id is not None:
        query = query.match_id(id)
    if role is not None:
        query = query.match_accessible_role(role)
    if name is not None:
        query = query.match_accessible_label(name)
    return query


def element(
    scope: slint_testing.Window | slint_testing.Element,
    name: str | None = None,
    *,
    role: slint_testing.AccessibleRole | None = None,
    id: str | None = None,
    timeout: float = 5,
    tracking: bool = True,
) -> slint_testing.Element:
    """Waits until exactly one element below `scope` matches, and returns it.

    The element tracks the query: every property read or action runs the query again, so it
    follows the element when the UI replaces it, for example when the preview updates. Pass
    `tracking=False` for a handle to the instance that matches now, to keep reading it while the
    element is hidden from queries.
    """
    lookup = query(scope, name, role=role, id=id)
    if tracking:
        return lookup.tracking(timeout).find_one()
    return wait_until(lookup.find_one, timeout=timeout)


def elements(
    scope: slint_testing.Window | slint_testing.Element,
    name: str | None = None,
    *,
    role: slint_testing.AccessibleRole | None = None,
    id: str | None = None,
) -> list[slint_testing.Element]:
    """The elements below `scope` that match right now, without waiting."""
    return query(scope, name, role=role, id=id).find_all()


ELEMENT_ROWS = {
    "Rectangle": "root-rectangle",
    "Text": "root-text",
    "Image": "root-image",
}


def outline_row(window: slint_testing.Window, label: str) -> slint_testing.Element:
    return element(window, label, role=slint_testing.AccessibleRole.ListItem)


def outline_rows(window: slint_testing.Window) -> list[slint_testing.Element]:
    return elements(
        element(window, "Current file outline", role=slint_testing.AccessibleRole.List),
        role=slint_testing.AccessibleRole.ListItem,
    )


def select_outline_row(
    window: slint_testing.Window, row_label: str
) -> slint_testing.Element:
    row = outline_row(window, row_label)
    row.invoke_accessible_default_action()
    expect(row).to_be_selected()
    return row


def select_fixture_element(window: slint_testing.Window, element_type: str) -> None:
    select_outline_row(window, ELEMENT_ROWS[element_type])
    element(
        window, f"Selected {element_type}", role=slint_testing.AccessibleRole.Region
    )


@contextlib.contextmanager
def launch_editor(
    binary: Path,
    environment: dict[str, str],
    file: Path | None = None,
    extra_arguments: list[str] | None = None,
) -> Iterator[slint_testing.Application]:
    arguments = [str(binary), *(extra_arguments or [])]
    if file is not None:
        arguments.append(str(file))
    with TemporaryDirectory(prefix="slint-editor-sync-") as directory:
        sync = EditorSync(Path(directory))
        token = current_editor_sync.set(sync)
        try:
            with slint_testing.Application(
                arguments,
                env=environment | {"SLINT_EDITOR_TEST_SYNC": directory},
                launch_timeout=20,
            ) as application:
                try:
                    yield application
                    report = current_report.get()
                    if report is not None and report.completed_stages == 0:
                        with replay_stage("completed"):
                            pass
                except Exception as error:
                    capture_failure(application, error)
                    raise

        finally:
            current_editor_sync.reset(token)


def editor_settings_file(environment: dict[str, str]) -> Path:
    if sys.platform == "darwin":
        directory = (
            Path(environment["HOME"])
            / "Library/Application Support/dev.Slint.visual-editor"
        )
    else:
        directory = Path(environment["XDG_CONFIG_HOME"]) / "slint/visual-editor"
    return directory / "visual-editor-user-settings.json"


def write_editor_settings(environment: dict[str, str], **fields: object) -> None:
    path = editor_settings_file(environment)
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps({"version": 1, **fields}))


def seed_recent_project(environment: dict[str, str], source: Path) -> None:
    project = {
        "root": str(source.parent),
        "preview": {"url": source.as_uri(), "component": "Main"},
    }
    write_editor_settings(environment, recent_projects=[project])


def wait_for_recent_project(environment: dict[str, str], source: Path) -> None:
    settings = editor_settings_file(environment)

    def latest_url() -> str | None:
        if not settings.is_file():
            return None
        recent = json.loads(settings.read_text()).get("recent_projects", [])
        return recent[0]["preview"]["url"] if recent else None

    expect.poll(latest_url).to_equal(source.as_uri())


def open_recent_project(window: slint_testing.Window, name: str) -> None:
    left = slint_testing.PointerEventButton.Left
    element(window, "File").single_click(left)
    element(window, "Open Recent").single_click(left)
    item = wait_until(
        lambda: next(
            (
                item
                for item in elements(window, name)
                if item.accessible_role != slint_testing.AccessibleRole.ListItem
            ),
            None,
        )
    )
    item.single_click(left)


ASSET_SUFFIXES = {
    ".png",
    ".jpg",
    ".jpeg",
    ".svg",
    ".ttf",
    ".otf",
    ".ttc",
    ".woff",
    ".woff2",
}


SKIPPED_FOLDERS = {"node_modules", "target"}


def shows_in_files_view(folder: Path) -> bool:
    entries = [entry for entry in folder.iterdir() if not entry.name.startswith(".")]
    slint_files = [
        entry
        for entry in entries
        if entry.is_file() and entry.suffix.lower() == ".slint"
    ]
    has_folders = any(
        entry.is_dir()
        and entry.name not in SKIPPED_FOLDERS
        and shows_in_files_view(entry)
        for entry in entries
    )
    only_index = (
        not has_folders
        and len(slint_files) == 1
        and slint_files[0].name.lower() == "index.slint"
    )
    return (has_folders or bool(slint_files)) and not only_index


def file_view(path: Path) -> str:
    if path.is_dir():
        return "Files" if shows_in_files_view(path) else "Assets"
    return "Assets" if path.suffix.lower() in ASSET_SUFFIXES else "Files"


def file_row(window: slint_testing.Window, path: Path) -> slint_testing.Element:
    from canvas_interactions import center

    view = file_view(path)
    tree_role = slint_testing.AccessibleRole.Tree
    if not elements(window, view, role=tree_role):
        element(
            window, view, role=slint_testing.AccessibleRole.Tab
        ).invoke_accessible_default_action()
    tree = element(window, view, role=tree_role)
    role = slint_testing.AccessibleRole.ListItem
    rect = tree.absolute_rect
    top = rect.y
    bottom = top + rect.height
    scroll_step = max(1, min(250, tree.size.height / 2))
    deadline = time.monotonic() + 5
    while True:
        for delta in [0, 10000] + [-scroll_step] * 32:
            if delta:
                window.dispatch_event(
                    slint_testing.PointerScrolledEvent(
                        center(tree), delta_x=0, delta_y=delta
                    )
                )
            rows = elements(tree, str(path), role=role)
            if len(rows) == 1 and top < center(rows[0]).y < bottom:
                return element(tree, str(path), role=role)
        if time.monotonic() >= deadline:
            raise AssertionError(f"No visible file row for {path!s}")
        time.sleep(0.05)


def palette_row(window: slint_testing.Window, kind: str) -> slint_testing.Element:
    from canvas_interactions import center

    pane = element(window, "Element library")
    if not elements(pane, kind, role=slint_testing.AccessibleRole.ListItem):
        source = "Primitives" if kind in PRIMITIVE_KINDS else "Libraries"
        element(
            window, source, role=slint_testing.AccessibleRole.Tab
        ).invoke_accessible_default_action()
    role = slint_testing.AccessibleRole.ListItem
    rect = pane.absolute_rect
    top = rect.y
    bottom = top + rect.height
    position = slint_testing.LogicalPosition(x=center(pane).x, y=(top + bottom) / 2)
    step = max(1, (bottom - top) / 2)
    for delta in [0, 10000] + [-step] * 16:
        if delta:
            window.dispatch_event(
                slint_testing.PointerScrolledEvent(position, delta_x=0, delta_y=delta)
            )
        rows = elements(pane, kind, role=role)
        if len(rows) == 1 and top < center(rows[0]).y < bottom:
            return element(pane, kind, role=role)
    raise AssertionError(f"No visible palette row for {kind!r}")


def press_shortcut(window: slint_testing.Window, *keys: str) -> None:
    pressed = []
    try:
        for key in keys:
            window.dispatch_event(slint_testing.KeyPressedEvent(text=key))
            pressed.append(key)
    finally:
        for key in reversed(pressed):
            window.dispatch_event(slint_testing.KeyReleasedEvent(text=key))
