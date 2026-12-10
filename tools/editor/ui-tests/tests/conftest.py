# Copyright © SixtyFPS GmbH <info@slint.dev>
# SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

# cspell:ignore addoption nodeid

import math
import os
import shutil
from collections.abc import Iterator
from dataclasses import dataclass, field
from pathlib import Path

import pytest
import slint_testing
from _pytest.runner import runtestprotocol
from ui_driver import launch_editor
from ui_reporting import TestReport, current_report

UI_TEST_ROOT = Path(__file__).resolve().parents[1]
REPOSITORY_ROOT = UI_TEST_ROOT.parents[2]
FIXTURE_PROJECT = UI_TEST_ROOT / "fixtures" / "editor-project"
DEFAULT_EDITOR_BINARY = REPOSITORY_ROOT / "target" / "release" / "slint-editor"


@dataclass
class FrameBudget:
    measured: int = 0
    slow: int = 0
    affected: dict[str, str] = field(default_factory=dict)

    reruns: dict[str, str] = field(default_factory=dict)
    confirmed: set[str] = field(default_factory=set)
    rerunning: bool = False

    @property
    def exceeded(self) -> bool:
        too_many_slow_frames = self.measured > 0 and self.slow * 100 >= self.measured
        return too_many_slow_frames or len(self.confirmed) > 100


FRAME_BUDGET = pytest.StashKey[FrameBudget]()


def pytest_configure(config: pytest.Config) -> None:
    if config.getoption("--frame-times"):
        if config.getoption("numprocesses", default=0):
            raise pytest.UsageError("--frame-times requires a serial run (use -n 0)")
        config.stash[FRAME_BUDGET] = FrameBudget()


@pytest.hookimpl(wrapper=True)
def pytest_runtestloop(session: pytest.Session):
    result = yield
    budget = session.config.stash.get(FRAME_BUDGET, None)
    if budget is not None and budget.affected and not (session.shouldstop or session.shouldfail):
        budget.rerunning = True
        for item in session.items:
            if item.nodeid not in budget.affected:
                continue
            # Recreate the fixtures, including the editor process and its trace directory.
            reports = runtestprotocol(item, log=False, nextitem=None)
            for report in reports:
                if not report.passed:
                    item.ihook.pytest_runtest_logreport(report=report)
            if item.nodeid not in budget.reruns:
                budget.reruns[item.nodeid] = "no frame measurement"
                session.testsfailed += 1
            if session.shouldstop or session.shouldfail:
                break
    return result


def pytest_sessionfinish(session: pytest.Session, exitstatus: int) -> None:
    budget = session.config.stash.get(FRAME_BUDGET, None)
    if budget is not None and budget.exceeded and exitstatus == pytest.ExitCode.OK:
        session.exitstatus = pytest.ExitCode.TESTS_FAILED


def pytest_terminal_summary(terminalreporter: pytest.TerminalReporter) -> None:
    budget = terminalreporter.config.stash.get(FRAME_BUDGET, None)
    if budget is None:
        return
    terminalreporter.write_sep("=", "Frame-time budget")
    if not budget.measured:
        terminalreporter.write_line("No frames measured after warm-up.")
        return
    for nodeid, detail in budget.affected.items():
        terminalreporter.write_line(f"{nodeid}: {detail}; rerun: {budget.reruns.get(nodeid, 'not run')}")
    result = "FAILED" if budget.exceeded else "PASSED"
    terminalreporter.write_line(
        f"{result}: {budget.slow}/{budget.measured} frames over 1/30 s "
        f"({100 * budget.slow / budget.measured:.3f}%, target < 1%); "
        f"{len(budget.affected)} initially affected, {len(budget.confirmed)} confirmed (target <= 100)."
    )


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
    budget = request.config.stash.get(FRAME_BUDGET, None)
    settings_directory = tmp_path_factory.mktemp("editor-settings")
    environment = os.environ.copy()
    environment.pop("SLINT_SCALE_FACTOR", None)
    environment.update(
        {
            "SLINT_BACKEND": environment.get(
                "SLINT_EDITOR_UI_TEST_BACKEND",
                "winit-skia" if budget is not None else "headless-skia",
            ),
            "SLINT_EMIT_DEBUG_INFO": "1",
            "SLINT_ENABLE_EXPERIMENTAL_FEATURES": "interfaces,shadowable,closures,named-slots,match,custom-mouse-cursor,component-container,new-with-existing-window,testable,internal-types",
            "HOME": str(settings_directory / "home"),
            "XDG_CONFIG_HOME": str(settings_directory / "config"),
        }
    )
    if budget is None:
        yield environment
        return

    trace = tmp_path / "frame-times.ns"
    if not environment["SLINT_BACKEND"].startswith("winit"):
        pytest.fail("--frame-times requires a Winit backend to render frames")
    environment["SLINT_TEST_FRAME_TIMINGS"] = str(trace)
    yield environment

    if "SLINT_TEST_FRAME_TIMINGS" not in environment:
        return  # The test expects the process to exit before opening a window.
    samples = trace.read_text().splitlines() if trace.exists() else []
    if not samples:
        pytest.fail(
            f"No rendered frames recorded in {trace}. Check the binary and backend.",
            pytrace=False,
        )
    measured = [int(line) for line in samples[1:]]
    slow = [ns for ns in measured if ns * 30 > 1_000_000_000]
    detail = (
        f"{len(slow)}/{len(measured)} frames over 1/30 s, "
        f"worst {max(measured, default=0) / 1_000_000:.2f} ms ({trace})"
    )
    if budget.rerunning:
        budget.reruns[request.node.nodeid] = detail
        if slow:
            budget.confirmed.add(request.node.nodeid)
        return
    budget.measured += len(measured)
    budget.slow += len(slow)
    if slow:
        budget.affected[request.node.nodeid] = detail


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
        help="Check the session budget for rendered Winit frames over 1/30 s after warm-up",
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
