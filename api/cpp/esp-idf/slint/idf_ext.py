# Copyright © SixtyFPS GmbH <info@slint.dev>
# SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

# cSpell: ignore postcard

"""Adds `idf.py trace`, which receives the spans that an app built with SLINT_ESP_TRACING=1 records after it starts, and opens them in Tracy."""

from __future__ import annotations

import json
import os
import queue
import shutil
import subprocess
import sys
import threading
import time
from typing import Any

# The decoder is next to this file.
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from postcard_records import BEGIN, END, NAME, TRACK, Incomplete, Reader, parse  # noqa: E402

# The packet format is described in src/slint-esp-trace.cpp.
PACKET_PREFIX = b"\x1eB"
END_PREFIX = b"\x1eE"
ESCAPE = 0x1B
CHUNK_BYTES = 480


def unescape(data: bytes) -> bytes:
    out = bytearray()
    escaped = False
    for byte in data:
        if escaped:
            out.append(byte ^ 0x40)
            escaped = False
        elif byte == ESCAPE:
            escaped = True
        else:
            out.append(byte)
    return bytes(out)


def decode(records: list[tuple]) -> list[dict[str, Any]]:
    """Turns the records into Chrome trace events with times in microseconds."""
    names: dict[int, str] = {}
    tracks: dict[int, str] = {}
    spans: list[tuple[str, int, int, int]] = []
    # The names of the spans that are open on each track.
    open_spans: dict[int, list[int]] = {}
    last = 0

    for record in records:
        kind = record[0]
        if kind == NAME:
            names[record[1]] = record[2]
        elif kind == TRACK:
            tracks[record[1]] = record[2]
        elif kind == BEGIN:
            _, track, time_us, name = record
            open_spans.setdefault(track, []).append(name)
            spans.append(("B", track, time_us, name))
            last = max(last, time_us)
        elif kind == END:
            _, track, time_us = record
            last = max(last, time_us)
            # A span that began before the capture has no begin.
            if open_spans.get(track):
                spans.append(("E", track, time_us, open_spans[track].pop()))
    # What is still open when the capture ends.
    for track, stack in open_spans.items():
        while stack:
            spans.append(("E", track, last, stack.pop()))

    events: list[dict[str, Any]] = [
        {
            "ph": "M",
            "name": "thread_name",
            "pid": 1,
            "tid": track + 1,
            "args": {"name": tracks.get(track, f"task {track}")},
        }
        for track in sorted({span[1] for span in spans})
    ]
    spans.sort(key=lambda span: span[2])
    for phase, track, time_us, name in spans:
        event = {"ph": phase, "ts": time_us, "pid": 1, "tid": track + 1}
        if phase == "B":
            event["name"] = names.get(name, f"span {name}")
        events.append(event)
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


def receive(port: str) -> tuple[bytes, str | None]:
    """Resets the board, prints its console output, and returns the capture up to the first
    missing or damaged packet together with a description of that problem, if any."""
    import serial

    ser = serial.Serial()
    ser.port = port
    ser.timeout = 0.1
    ser.dtr = False
    ser.rts = False
    ser.open()
    ser.rts = True
    time.sleep(0.2)
    ser.rts = False

    # Reading runs in its own thread so that handling packets never delays it.
    chunks: queue.Queue[bytes] = queue.Queue()
    stop_reading = threading.Event()

    def read_port() -> None:
        while not stop_reading.is_set():
            data = ser.read(ser.in_waiting or 1)
            if data:
                chunks.put(data)

    reader = threading.Thread(target=read_port, daemon=True)
    reader.start()

    capture = bytearray()
    problem: str | None = None
    next_sequence = 0
    status_shown = False
    last_status = 0.0
    pending = b""
    try:
        while True:
            try:
                pending += chunks.get(timeout=0.1)
            except queue.Empty:
                pass
            *lines, pending = pending.split(b"\n")
            for line in lines:
                line = line.rstrip(b"\r")
                text, _, packet = line.partition(PACKET_PREFIX)
                if END_PREFIX in text:
                    return bytes(capture), problem
                if packet and problem is None:
                    data = unescape(packet)
                    try:
                        numbers = Reader(data)
                        sequence = numbers.varint()
                        start = numbers.position
                    except Incomplete:
                        sequence, start = -1, 0
                    if sequence != next_sequence:
                        problem = f"packet {next_sequence} is missing or damaged"
                    # Every packet but the last carries a full chunk.
                    elif len(capture) % CHUNK_BYTES or len(data) - start > CHUNK_BYTES:
                        problem = f"packet {next_sequence - 1} has the wrong length"
                    else:
                        next_sequence += 1
                        capture += data[start:]
                    if problem is not None:
                        # Keep only the whole chunks before the problem.
                        del capture[len(capture) - len(capture) % CHUNK_BYTES :]
                if text or not packet:
                    if status_shown:
                        sys.stderr.write("\r\033[K")
                        status_shown = False
                    sys.stdout.buffer.write(text + b"\n")
                    sys.stdout.flush()
            if capture and time.monotonic() - last_status > 0.5:
                sys.stderr.write(
                    f"\r\033[K[slint trace] received {len(capture) // 1024} KiB"
                )
                sys.stderr.flush()
                status_shown = True
                last_status = time.monotonic()
    except KeyboardInterrupt:
        return bytes(capture), problem or "the capture was interrupted"
    finally:
        stop_reading.set()
        reader.join()
        ser.close()
        sys.stderr.write("\n")


def action_extensions(base_actions: dict, project_path: str) -> dict:
    def trace(action: str, ctx: Any, args: Any) -> None:
        if args.port is None:
            from idf_py_actions.tools import get_default_serial_port

            args.port = get_default_serial_port()

        capture, problem = receive(args.port)
        with open(os.path.join(args.build_dir, "slint-trace.bin"), "wb") as f:
            f.write(capture)
        if problem is not None:
            print(
                f"The capture is incomplete: {problem}. "
                f"Using the {len(capture) // 1024} KiB that arrived before it."
            )
        events = decode(parse(capture))
        if not events:
            print(
                "The capture has no spans. Set SLINT_ESP_TRACING=1 when running CMake, then build and flash again."
            )
            return

        json_path = os.path.join(args.build_dir, "slint-trace.json")
        with open(json_path, "w") as f:
            json.dump({"traceEvents": events}, f)
        print(f"Wrote {len(events)} events to {json_path}")
        open_in_tracy(json_path, os.path.join(args.build_dir, "slint-trace.tracy"))

    return {
        "version": "1",
        "actions": {
            "trace": {
                "callback": trace,
                "help": "Reset the board, receive the capture that SLINT_ESP_TRACING=1 records, then open it in Tracy.",
                "order_dependencies": ["flash", "app-flash"],
            }
        },
    }
