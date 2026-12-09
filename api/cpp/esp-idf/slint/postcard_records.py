# Copyright © SixtyFPS GmbH <info@slint.dev>
# SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

# cSpell: ignore postcard varint

"""Decodes the stream that SLINT_ESP_TRACING=1 sends, which the `Record` enum in api/cpp/trace.rs
defines. Change this together with that enum."""

from __future__ import annotations

# The variants of the `Record` enum in api/cpp/trace.rs, in its order.
NAME, TRACK, ENTER, END, EVENT = range(5)


class Incomplete(Exception):
    """The data ends inside a record."""


class Reader:
    """Reads postcard values: https://postcard.jamesmunns.com/wire-format"""

    def __init__(self, data: bytes, position: int = 0) -> None:
        self.data = data
        self.position = position

    def byte(self) -> int:
        if self.position >= len(self.data):
            raise Incomplete
        self.position += 1
        return self.data[self.position - 1]

    def varint(self) -> int:
        value = shift = 0
        while True:
            byte = self.byte()
            value |= (byte & 0x7F) << shift
            shift += 7
            if byte < 0x80:
                return value

    def string(self) -> str:
        length = self.varint()
        end = self.position + length
        if end > len(self.data):
            raise Incomplete
        text = self.data[self.position : end].decode(errors="replace")
        self.position = end
        return text


def parse(data: bytes) -> list[tuple]:
    """Decodes the records of `data`. A record that the data ends in is left out."""
    reader = Reader(data)
    records: list[tuple] = []
    while reader.position < len(data):
        start = reader.position
        try:
            tag = reader.varint()
            if tag == NAME:
                record: tuple = (NAME, reader.byte(), reader.string())
            elif tag == TRACK:
                record = (TRACK, reader.byte(), reader.string())
            elif tag == ENTER:
                record = (ENTER, reader.byte(), reader.varint(), reader.byte())
            elif tag == END:
                record = (END, reader.byte(), reader.varint())
            elif tag == EVENT:
                record = (EVENT, reader.byte(), reader.varint(), reader.byte())
            else:
                raise ValueError(f"unknown record {tag} at byte {start}")
        except Incomplete:
            break
        records.append(record)
    return records
