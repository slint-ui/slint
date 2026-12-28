// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: MIT

import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { readFile } from "node:fs/promises";
import { resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { strFromU8, unzipSync } from "fflate";

const projectRoot = resolve(fileURLToPath(new URL("..", import.meta.url)));
const { version } = JSON.parse(
    await readFile(resolve(projectRoot, "package.json"), "utf8"),
);
const packageDir = `Figma to Slint_${version}`;
const archivePath = resolve(projectRoot, "zip", "figma-plugin.zip");
const expectedFiles = [
    `${packageDir}/LICENSE.txt`,
    `${packageDir}/SHA256SUMS.json`,
    `${packageDir}/THIRD_PARTY_NOTICES.txt`,
    `${packageDir}/dependencies.json`,
    `${packageDir}/provenance.json`,
    `${packageDir}/code.js`,
    `${packageDir}/manifest.json`,
    `${packageDir}/ui.html`,
    "readme.txt",
].sort();

const bytes = await readFile(archivePath);
const archive = unzipSync(bytes);
const text = (name) => strFromU8(archive[name]);
const prefix = `${packageDir}/`;
const provenance = JSON.parse(text(`${packageDir}/provenance.json`));
if (JSON.stringify(provenance).includes(projectRoot))
    throw Error("Packaged provenance must not contain local checkout paths");
const actualFiles = Object.keys(archive).sort();
if (JSON.stringify(actualFiles) !== JSON.stringify(expectedFiles)) {
    throw new Error(
        `Unexpected ZIP files. Expected ${expectedFiles.join(", ")}; got ${actualFiles.join(", ")}`,
    );
}
if (actualFiles.some((path) => path.endsWith("browser.html"))) {
    throw new Error("The distributable ZIP must not contain browser.html");
}

const manifest = JSON.parse(text(`${packageDir}/manifest.json`));
if (
    manifest.main !== "code.js" ||
    manifest.ui !== "ui.html" ||
    !archive[`${packageDir}/${manifest.main}`] ||
    !archive[`${packageDir}/${manifest.ui}`]
) {
    throw new Error(
        "Packaged manifest does not reference packaged plugin files",
    );
}

const readme = text("readme.txt");
for (const instruction of [
    "Import plugin from manifest",
    `${packageDir}/manifest.json`,
    "Plugins > Development",
]) {
    if (!readme.includes(instruction)) {
        throw new Error(
            `Packaged readme is missing installation instruction: ${instruction}`,
        );
    }
}

console.log("Validated allowlisted Figma plugin ZIP");

const ui = text(`${packageDir}/ui.html`);
if (ui.includes('id="timing-panel"') || ui.includes('id="copy-trace"'))
    throw Error("Development performance UI leaked into package");

assert.equal(provenance.channel, "nightly");
assert.equal(provenance.repository, "https://github.com/slint-ui/slint.git");
assert.equal(provenance.manifest, "api/wasm-interpreter/Cargo.toml");
assert.equal(provenance.version, version);
const dependencies = JSON.parse(text(`${prefix}dependencies.json`));
assert.equal(
    dependencies.packages.find(
        (pkg) =>
            pkg.ecosystem === "cargo" && pkg.name === "slint-wasm-interpreter",
    )?.version,
    version,
);
assert.equal(manifest.id, "1474418299182276871");
assert.deepEqual(manifest.networkAccess.allowedDomains, ["none"]);
assert.ok(text("readme.txt").includes("not a Community release"));
const sums = JSON.parse(text(`${prefix}SHA256SUMS.json`));
assert.deepEqual(
    Object.keys(sums).sort(),
    actualFiles.filter((name) => name !== `${prefix}SHA256SUMS.json`).sort(),
);
for (const [name, hash] of Object.entries(sums))
    assert.equal(
        createHash("sha256").update(archive[name]).digest("hex"),
        hash,
    );
function rejects(args, pattern, env = process.env) {
    assert.throws(
        () =>
            execFileSync(
                process.execPath,
                ["scripts/package-plugin.mjs", ...args],
                { env, stdio: "pipe" },
            ),
        (error) => pattern.test(String(error.stderr)),
    );
}
rejects(["--nightly", "--test"], /Choose exactly one packaging mode/);
rejects(["--release-please"], /Choose exactly one packaging mode/);
rejects(["--nightly"], /FIGMA_PLUGIN_ID must be an assigned/, {
    ...process.env,
    FIGMA_PLUGIN_ID: "000000000000000000",
});
assert.deepEqual(await readFile("zip/figma-plugin.zip"), bytes);
console.log(
    "Validated nightly identity, portable provenance, ZIP checksums and packaging-mode isolation",
);
