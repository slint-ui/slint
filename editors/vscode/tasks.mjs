// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

import {
    copyFileSync,
    mkdirSync,
    readdirSync,
    rmSync,
    writeFileSync,
} from "node:fs";
import { join } from "node:path";

const tasks = {
    license() {
        writeFileSync(
            "LICENSE.txt",
            "GPL-3.0-only OR LicenseRef-Slint-Software-4.0\n",
        );
    },
    "copy-grammar"() {
        copyFileSync(
            "../grammar/dist/slint.tmLanguage.json",
            "slint.tmLanguage.json",
        );
    },
    "copy-lsp"() {
        const source = "../../target/debug";
        const binaries = readdirSync(source).filter((name) =>
            name.startsWith("slint-lsp"),
        );
        if (binaries.length === 0) {
            throw new Error(`No slint-lsp binary in ${source}`);
        }
        mkdirSync("bin", { recursive: true });
        for (const name of binaries) {
            copyFileSync(join(source, name), join("bin", name));
        }
    },
    clean() {
        const packages = readdirSync(".").filter((name) =>
            /^slint-.*\.vsix$/.test(name),
        );
        for (const path of [
            "out",
            "bin",
            "LICENSE.txt",
            "slint.tmLanguage.json",
            ...packages,
        ]) {
            rmSync(path, { recursive: true, force: true });
        }
    },
};

const name = process.argv[2];
if (!Object.hasOwn(tasks, name)) {
    throw new Error(`Usage: node tasks.mjs ${Object.keys(tasks).join("|")}`);
}
tasks[name]();
