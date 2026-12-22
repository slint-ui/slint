# Copyright © SixtyFPS GmbH <info@slint.dev>
# SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

# cspell:ignore ihook logreport nextitem nodeid pytrace runtestloop runtestprotocol
# cspell:ignore shouldfail shouldstop terminalreporter
from dataclasses import dataclass
from pathlib import Path

import pytest


@dataclass
class Measurement:
    frames: int
    slow: int
    maximum_ms: float

    def __str__(self) -> str:
        return f"{self.slow}/{self.frames} slow, max {self.maximum_ms:.2f} ms"


class FrameTimes:
    def __init__(self) -> None:
        self.initial: dict[str, Measurement] = {}
        self.reruns: dict[str, Measurement] = {}

    def record(self, nodeid: str, trace: Path) -> None:
        if not trace.exists() or not trace.stat().st_size:
            pytest.fail(
                f"No frames recorded in {trace}. Check the editor build and backend.",
                pytrace=False,
            )
        # Exclude the first rendered frame of each attempt.
        frames = [int(line) for line in trace.read_text().splitlines()[1:]]
        results = self.reruns if nodeid in self.initial else self.initial
        results[nodeid] = Measurement(
            len(frames),
            sum(ns * 30 > 1_000_000_000 for ns in frames),
            max(frames, default=0) / 1_000_000,
        )

    @pytest.hookimpl(wrapper=True)
    def pytest_runtestloop(self, session: pytest.Session):
        from _pytest.runner import runtestprotocol

        result = yield
        for item in session.items:
            if session.shouldstop or session.shouldfail:
                break
            first = self.initial.get(item.nodeid)
            if first and first.slow:
                # Use fresh fixtures and report functional failures without counting passes twice.
                for report in runtestprotocol(item, log=False, nextitem=None):
                    if not report.passed:
                        item.ihook.pytest_runtest_logreport(report=report)
        return result

    def pytest_terminal_summary(
        self, terminalreporter: pytest.TerminalReporter
    ) -> None:
        terminalreporter.write_sep("=", "Frame times")
        frames = sum(m.frames for m in self.initial.values())
        if not frames:
            terminalreporter.write_line("No frames measured after warm-up.")
            return
        slow = sum(m.slow for m in self.initial.values())
        affected = {name: m for name, m in self.initial.items() if m.slow}
        for name, first in affected.items():
            terminalreporter.write_line(
                f"{name}: {first}, rerun: {self.reruns.get(name, 'missing')}"
            )
        confirmed = sum(m.slow > 0 for m in self.reruns.values())
        terminalreporter.write_line(
            f"{slow}/{frames} frames over 1/30 s ({100 * slow / frames:.3f}%) in the initial run. "
            f"{len(affected)} affected tests, {len(self.reruns)} rerun, {confirmed} slow again."
        )
