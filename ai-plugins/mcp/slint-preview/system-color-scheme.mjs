// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

// cspell:ignore gdbus HKCU

import { execFile } from "node:child_process";
import { win32 } from "node:path";
import { promisify } from "node:util";

const execute = promisify(execFile);

function run(command, args) {
    const execution = execute(command, args, { windowsHide: true });
    // The first attempt used execFile's timeout option. If Wasm compilation
    // holds up the event loop, that timeout can close the pipes before Node
    // reads the output of a completed command. Signaling the child directly
    // lets Node read the buffered output.
    const timeout = setTimeout(() => execution.child.kill(), 500);
    return execution.finally(() => clearTimeout(timeout));
}

let pendingColorScheme;

export function systemColorScheme() {
    pendingColorScheme ??= querySystemColorScheme().finally(() => {
        pendingColorScheme = undefined;
    });
    return pendingColorScheme;
}

async function querySystemColorScheme() {
    try {
        switch (process.platform) {
            case "darwin": {
                const { stdout } = await run("/usr/bin/defaults", [
                    "read",
                    "-g",
                    "AppleInterfaceStyle",
                ]);
                return stdout.trim() === "Dark" ? "dark" : "light";
            }
            case "win32": {
                const systemRoot = process.env.SystemRoot;
                if (!systemRoot || !win32.isAbsolute(systemRoot)) {
                    return undefined;
                }
                const key =
                    "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize";
                const { stdout } = await run(
                    win32.join(systemRoot, "System32", "reg.exe"),
                    ["query", key, "/v", "AppsUseLightTheme"],
                );
                const value = stdout.match(
                    /^\s*AppsUseLightTheme\s+REG_DWORD\s+0x([01])\s*$/im,
                )?.[1];
                return { 0: "dark", 1: "light" }[value];
            }
            case "linux": {
                // ReadAll is available on older portals that lack ReadOne.
                const { stdout } = await run("gdbus", [
                    "call",
                    "--session",
                    "--dest",
                    "org.freedesktop.portal.Desktop",
                    "--object-path",
                    "/org/freedesktop/portal/desktop",
                    "--method",
                    "org.freedesktop.portal.Settings.ReadAll",
                    "['org.freedesktop.appearance']",
                ]);
                // Older portals can list duplicate entries in priority order.
                const value = stdout.match(
                    /'color-scheme': <uint32 (\d+)>/,
                )?.[1];
                return { 1: "dark", 2: "light" }[value];
            }
        }
    } catch (error) {
        // macOS leaves the key unset in light mode and defaults exits with status 1.
        if (process.platform === "darwin" && error.code === 1) {
            return "light";
        }
    }
    return undefined;
}
