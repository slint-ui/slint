# Copyright © SixtyFPS GmbH <info@slint.dev>
# SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

# cspell:ignore addoption collectonly nodeid numprocesses pluginmanager

import math
import os
import shutil
from collections.abc import Iterator
from pathlib import Path

import pytest
import slint_testing
from frame_times import FrameTimes
from ui_driver import launch_editor
from ui_reporting import TestReport, current_report

UI_TEST_ROOT = Path(__file__).resolve().parents[1]
REPOSITORY_ROOT = UI_TEST_ROOT.parents[2]
FIXTURE_PROJECT = UI_TEST_ROOT / "fixtures" / "editor-project"
DEFAULT_EDITOR_BINARY = REPOSITORY_ROOT / "target" / "release" / "slint-editor"


FRAME_TIMES = pytest.StashKey[FrameTimes]()


def pytest_configure(config: pytest.Config) -> None:
    if config.getoption("--frame-times") and not config.option.collectonly:
        if config.getoption("numprocesses", default=0):
            raise pytest.UsageError("--frame-times requires a serial run (use -n 0)")
        backend = os.environ.get("SLINT_EDITOR_UI_TEST_BACKEND", "winit-skia")
        if not backend.startswith("winit"):
            raise pytest.UsageError("--frame-times requires a Winit backend")
        timings = FrameTimes()
        config.stash[FRAME_TIMES] = timings
        config.pluginmanager.register(timings)


@pytest.fixture
def editor_binary() -> Path:
    binary = Path(os.environ.get("SLINT_EDITOR_BINARY", DEFAULT_EDITOR_BINARY))
    assert binary.is_file(), f"Editor binary not found at {binary}"
    return binary


@pytest.fixture
def editor_environment(
    tmp_path_factory: pytest.TempPathFactory,
    tmp_path: Path,
    request: pytest.FixtureRequest,
) -> Iterator[dict[str, str]]:
    timings = request.config.stash.get(FRAME_TIMES, None)
    settings_directory = tmp_path_factory.mktemp("editor-settings")
    environment = os.environ.copy()
    environment.pop("SLINT_SCALE_FACTOR", None)
    environment.update(
        {
            "SLINT_BACKEND": environment.get(
                "SLINT_EDITOR_UI_TEST_BACKEND",
                "winit-skia" if timings is not None else "headless-skia",
            ),
            "SLINT_EMIT_DEBUG_INFO": "1",
            "SLINT_ENABLE_EXPERIMENTAL_FEATURES": "interfaces,shadowable,closures,named-slots,match,custom-mouse-cursor,component-container,new-with-existing-window,testable,internal-types",
            "HOME": str(settings_directory / "home"),
            "XDG_CONFIG_HOME": str(settings_directory / "config"),
        }
    )
    trace = tmp_path / "frame-times.ns"
    if timings is not None:
        environment["SLINT_TEST_FRAME_TIMINGS"] = str(trace)
    yield environment
    if timings is not None and "SLINT_TEST_FRAME_TIMINGS" in environment:
        timings.record(request.node.nodeid, trace)


@pytest.fixture
def fixture_project(tmp_path: Path) -> Path:
    destination = tmp_path / "editor-project"
    shutil.copytree(FIXTURE_PROJECT, destination)
    return destination


@pytest.fixture
def canvas_scene_directory(tmp_path: Path) -> Path:
    # These gesture coordinates assume a 390 × 720 artboard.
    shutil.copy(FIXTURE_PROJECT / "slint-project.json", tmp_path)
    return tmp_path


@pytest.fixture
def radial_scene(canvas_scene_directory: Path) -> Path:
    path = canvas_scene_directory / "RadialGradientScene.slint"
    path.write_text("""export component RadialGradientScene inherits Window {
    width: 400px;
    height: 400px;
    fill := Rectangle {
        width: 200px;
        height: 200px;
        background: @radial-gradient(circle, #7e3b66 0%, #264052 45%, #568fb8 100%);
    }
}
""")
    return path


@pytest.fixture
def debugger_editor(
    editor_binary: Path, editor_environment: dict[str, str], radial_scene: Path
) -> Iterator[slint_testing.Application]:
    with launch_editor(
        editor_binary, editor_environment, radial_scene, ["--debugger"]
    ) as editor:
        yield editor


def replay_pause_seconds(value: str) -> float:
    seconds = float(value)
    if not math.isfinite(seconds) or seconds < 0:
        raise ValueError("Replay pause must be a finite, nonnegative number")
    return seconds


def pytest_addoption(parser: pytest.Parser) -> None:
    parser.addoption(
        "--frame-times",
        action="store_true",
        help="Measure Winit frame times and repeat tests with frames over 1/30 s once",
    )
    parser.addoption(
        "--replay-pause",
        type=replay_pause_seconds,
        default=0,
        help="Pause for this many seconds after replay stages; use -s to see stage names",
    )


@pytest.fixture(autouse=True)
def ui_test_report(request: pytest.FixtureRequest, tmp_path: Path) -> Iterator[None]:
    token = current_report.set(
        TestReport(
            request.node.nodeid,
            tmp_path / "screenshots",
            request.config.getoption("--replay-pause"),
        )
    )
    try:
        yield
    finally:
        current_report.reset(token)
