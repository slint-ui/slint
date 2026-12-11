// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

// cspell:ignore gdbus

import assert from "node:assert/strict";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { systemColorScheme } from "../system-color-scheme.mjs";

test("uses the highest-priority portal color scheme", {
    skip: process.platform !== "linux",
}, async (context) => {
    const directory = mkdtempSync(join(tmpdir(), "slint-color-scheme-"));
    const gdbus = join(directory, "gdbus");
    const originalPath = process.env.PATH ?? "";
    process.env.PATH = directory;
    context.after(() => {
        process.env.PATH = originalPath;
        rmSync(directory, { recursive: true });
    });

    for (const [preferred, fallback, expected] of [
        [0, 1, undefined],
        [1, 2, "dark"],
        [2, 1, "light"],
        [3, 1, undefined],
    ]) {
        const entries = [preferred, fallback]
            .map(
                (value) =>
                    `'org.freedesktop.appearance': {'color-scheme': <uint32 ${value}>}`,
            )
            .join(", ");
        writeFileSync(gdbus, `#!/bin/sh\nprintf "%s\\n" "({${entries}},)"\n`, {
            mode: 0o700,
        });
        assert.equal(await systemColorScheme(), expected, String(preferred));
    }
});
