# Copyright © SixtyFPS GmbH <info@slint.dev>
# SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

# cSpell: ignore postcard

"""Adds `idf.py trace`, which receives the spans that an app built with SLINT_ESP_TRACING=1 records after it starts, and opens them in Tracy."""

from __future__ import annotations

import json
import os
import shutil
import subprocess
import sys
import time
from typing import Any

# The decoder is next to this file.
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from postcard_records import END, ENTER, EVENT, NAME, TRACK, parse  # noqa: E402

# The capture is the magic, the size of the records as a 32-bit little-endian integer, and the
# records, see src/slint-esp-trace.cpp.
MAGIC = b"\x1eB"
PHASES = {ENTER: "B", END: "E", EVENT: "i"}


def decode(records: list[tuple]) -> list[dict[str, Any]]:
    """Turns the records into Chrome trace events with times in microseconds."""
    names: dict[int, str] = {}
    events: list[dict[str, Any]] = []
    depth: dict[int, int] = {}  # open spans per track
    last = 0
    for kind, id, *rest in records:
        if kind == NAME:
            names[id] = rest[0]
        elif kind == TRACK:
            events.append(
                {
                    "ph": "M",
                    "name": "thread_name",
                    "pid": 1,
                    "tid": id + 1,
                    "args": {"name": rest[0]},
                }
            )
        else:
            time_us, *name = rest
            last = max(last, time_us)
            if kind == END and not depth.get(id):
                continue  # The span began before the capture.
            depth[id] = depth.get(id, 0) + (kind == ENTER) - (kind == END)
            event = {"ph": PHASES[kind], "ts": time_us, "pid": 1, "tid": id + 1}
            if name:
                event["name"] = names.get(name[0], f"span {name[0]}")
            if kind == EVENT:
                event["s"] = (
                    "t"  # Tracy's importer turns "frame" events into frame marks.
                )
            events.append(event)
    for track, count in depth.items():  # Spans still open when the capture ends.
        events += [{"ph": "E", "ts": last, "pid": 1, "tid": track + 1}] * count
    return events


def open_in_tracy(json_path: str, tracy_path: str) -> None:
    importer = shutil.which("tracy-import-chrome")
    if importer is None:
        print(
            f"tracy-import-chrome not found; open {json_path} in Perfetto or import it into Tracy yourself"
        )
        return
    subprocess.run(
        [importer, json_path, tracy_path], check=True, stdout=subprocess.DEVNULL
    )
    profiler = shutil.which("tracy-profiler") or shutil.which("tracy")
    if profiler is None:
        print(f"Tracy not found; open {tracy_path} in Tracy")
        return
    subprocess.Popen(
        [profiler, tracy_path],
        start_new_session=True,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    print(f"Opened {tracy_path} in Tracy")


def receive(port: str) -> bytes:
    """Resets the board, prints its console output, and returns the capture."""
    import serial

    ser = serial.Serial()
    ser.port = port
    ser.timeout = 0.1
    ser.dtr = False
    ser.rts = False
    capture = bytearray()
    with ser:
        ser.rts = True
        time.sleep(0.2)
        ser.rts = False
        # Show the console until the capture starts.
        while True:
            text = ser.read_until(MAGIC)
            sys.stdout.buffer.write(text.removesuffix(MAGIC))
            sys.stdout.flush()
            if text.endswith(MAGIC):
                break
        size = int.from_bytes(ser.read(4), "little")
        while len(capture) < size:
            capture += ser.read(min(size - len(capture), 65536))
            sys.stderr.write(
                f"\r[slint trace] received {len(capture) // 1024} of {size // 1024} KiB"
            )
        sys.stderr.write("\n")
    return bytes(capture)


def action_extensions(base_actions: dict, project_path: str) -> dict:
    def trace(action: str, ctx: Any, args: Any) -> None:
        if args.port is None:
            from idf_py_actions.tools import get_default_serial_port

            args.port = get_default_serial_port()

        events = decode(parse(receive(args.port)))
        if not events:
            print(
                "The capture has no spans. Set SLINT_ESP_TRACING=1 when running CMake, then build and flash again."
            )
            return

        json_path = os.path.join(args.build_dir, "slint-trace.json")
        with open(json_path, "w") as f:
            json.dump({"traceEvents": events}, f)
        open_in_tracy(json_path, os.path.join(args.build_dir, "slint-trace.tracy"))

    return {
        "version": "1",
        "actions": {
            "trace": {
                "callback": trace,
                "help": (
                    "Reset the board, receive the capture that SLINT_ESP_TRACING=1 records, then open it in Tracy. "
                    "Set SLINT_ESP_TRACING=1 when running CMake, then build and flash. "
                    "The capture starts SLINT_ESP_TRACING_DELAY_US (default 2000000) after boot "
                    "and lasts SLINT_ESP_TRACING_DURATION_US (default 5000000), in microseconds. "
                    "SLINT_ESP_TRACING_BUFFER_BYTES sets the size of the capture buffer (default 30% of the PSRAM), "
                    "and SLINT_ESP_TRACING_STACK_BYTES the stack of the task that sends it "
                    "(default 10% of the free internal RAM). "
                    "Set these when running CMake too. "
                    "Opening the capture needs tracy-import-chrome and tracy on the PATH, "
                    "or open slint-trace.json in the build directory in Perfetto."
                ),
                "order_dependencies": ["flash", "app-flash"],
            }
        },
    }
