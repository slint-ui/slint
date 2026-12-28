// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

// End-to-end test of the packed slint-ui / slint-ui-dev / slint-compiler npm
// packages: install the tarballs as a real consumer would (npm and pnpm), with
// overrides that point the platform packages at their tarballs, and verify that:
//   * there is a tarball for every platform package,
//   * `npm i slint-ui` automatically installs the matching platform binary
//     package, slint-ui loads, and only the release features are present,
//   * a simple consumer TypeScript project type-checks against slint-ui's types,
//   * with slint-ui-dev installed, the dev binary (system-testing/mcp) is loaded
//     only when requested via SLINT_MCP_PORT / SLINT_TEST_SERVER, and otherwise
//     the lean release binary is kept,
//   * a version mismatch warns and falls back to the release binary, and
//   * importing slint-ui-dev directly throws,
//   * slint-compiler runs the platform binary.
//
// Two modes:
//   * Gate (publish workflow): SLINT_E2E_TGZ_DIR/_VERSION point at the real,
//     already-built all-platform tarballs — see publish_npm_package.yaml.
//   * Dev (local): builds and packs the host packages on the fly under a
//     throwaway version (needs `pnpm build` + `pnpm build:debug` in api/node, and
//     `cargo build --release -p slint-compiler`).
//
// Run with `node --test` (Node >= 23 strips types automatically; older Node needs
// --experimental-strip-types).

import { test, before, after } from "node:test";
import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import {
    cpSync,
    existsSync,
    mkdirSync,
    mkdtempSync,
    readFileSync,
    readdirSync,
    rmSync,
    writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import {
    BASE_BINARY_PACKAGE,
    COMPILER_BINARY_PACKAGE,
    DEV_BINARY_PACKAGE,
    NAPI_TARGETS,
    binaryPackageNames,
    packBinary,
    packCompilerBinary,
    packCompilerMeta,
    packDevMeta,
    run,
    setMainBinaryDeps,
} from "../../scripts/packaging.mts";

// Gate mode (set by the publish workflow): test the real, already-built
// tarballs in SLINT_E2E_TGZ_DIR with the real version. Otherwise
// (local/dev) build the host packages on the fly under a throwaway version.
const providedTgzDir = process.env.SLINT_E2E_TGZ_DIR;
const VERSION = providedTgzDir
    ? (process.env.SLINT_E2E_VERSION ?? "")
    : "0.0.0-e2e";
// A deliberately different version, written into the installed slint-ui-dev to
// trigger binding.cjs's version-mismatch fallback.
const MISMATCH_VERSION = "0.0.0-mismatch";
const here = dirname(fileURLToPath(import.meta.url)); // api/node/__test__/registry
const nodeDir = join(here, "..", ".."); // api/node
const repoRoot = join(nodeDir, "..", ".."); // repository root
const stripArgs =
    Number(process.versions.node.split(".")[0]) < 23
        ? ["--experimental-strip-types"]
        : [];

let work = "";
let targets: readonly string[] = NAPI_TARGETS;
const tarballs: Record<string, string> = {};

before(async () => {
    assert.ok(VERSION, "version not set");
    work = mkdtempSync(join(tmpdir(), "slint-e2e-"));

    let tgzDir: string;
    if (providedTgzDir) {
        // Gate mode: use the real tarballs assembled by the publish workflow.
        tgzDir = providedTgzDir;
    } else {
        // Dev mode: build and pack the host packages on the fly (main first,
        // before the per-platform npm-* dirs would land in its tarball).
        const binary = readdirSync(nodeDir).find((f) =>
            /^slint-ui\..+\.node$/.test(f),
        );
        assert.ok(
            binary,
            "host slint-ui.<target>.node not built (run `pnpm build`)",
        );
        const hostTarget = binary.replace(/^slint-ui\.(.+)\.node$/, "$1");
        assert.ok(
            existsSync(join(nodeDir, `slint-ui-dev.${hostTarget}.node`)),
            "host dev binary not built (run `pnpm build:debug`)",
        );
        targets = [hostTarget];
        tgzDir = join(work, "tgz");
        mkdirSync(tgzDir, { recursive: true });
        await run("npm", ["pkg", "set", `version=${VERSION}`], {
            cwd: nodeDir,
        });
        setMainBinaryDeps({ version: VERSION, targets });
        await run("pnpm", ["pack", "--pack-destination", tgzDir], {
            cwd: nodeDir,
        });
        for (const [config, binary] of [
            ["binaries.json", "slint-ui"],
            ["binaries-dev.json", "slint-ui-dev"],
        ] as const) {
            await packBinary({
                config,
                target: hostTarget,
                binary,
                dest: tgzDir,
            });
        }
        await packDevMeta({ version: VERSION, dest: tgzDir, targets });
        const releaseDir = join(repoRoot, "target", "release");
        assert.ok(
            readdirSync(releaseDir).some((f) =>
                /^slint-compiler(\.exe)?$/.test(f),
            ),
            "slint-compiler not built (run `cargo build --release -p slint-compiler`)",
        );
        await packCompilerBinary({
            target: hostTarget,
            releaseDir,
            version: VERSION,
            dest: tgzDir,
        });
        await packCompilerMeta({ version: VERSION, dest: tgzDir, targets });
    }

    for (const file of readdirSync(tgzDir).filter((f) => f.endsWith(".tgz"))) {
        const { stdout } = await run(
            "tar",
            ["-xzOf", file, "package/package.json"],
            { cwd: tgzDir },
        );
        const { name, version } = JSON.parse(stdout);
        assert.equal(version, VERSION, `unexpected version in ${file}`);
        tarballs[name] = `file:${join(tgzDir, file)}`;
    }
});

after(() => {
    if (work) {
        rmSync(work, { recursive: true, force: true });
    }
    if (!providedTgzDir) {
        // Dev mode only: remove generated packaging artifacts and restore the
        // manifests the shared packing functions edit in place.
        rmSync(join(nodeDir, "npm-slint-ui"), { recursive: true, force: true });
        rmSync(join(nodeDir, "npm-slint-ui-dev"), {
            recursive: true,
            force: true,
        });
        rmSync(join(nodeDir, "dev-package", "rust-module-dev.cjs"), {
            force: true,
        });
        rmSync(join(nodeDir, "dev-package", "LICENSE.md"), { force: true });
        execFile("git", [
            "-C",
            repoRoot,
            "checkout",
            "--",
            "api/node/package.json",
            "api/node/dev-package/package.json",
        ]);
    }
});

async function consumerProject(
    pm: "npm" | "pnpm",
    name: string,
    packages: string[],
    dependencies: Record<string, string> = {},
) {
    const dir = join(work, `consumer-${pm}-${name}`);
    mkdirSync(dir);
    for (const fixture of [
        "assert_load.cts",
        "assert_features.cts",
        "assert_guard.cts",
    ]) {
        cpSync(join(here, fixture), join(dir, fixture));
    }
    const overrides = Object.fromEntries(
        Object.entries(tarballs).filter(([name]) => name.startsWith("@")),
    );
    writeFileSync(
        join(dir, "package.json"),
        JSON.stringify({
            name: "consumer",
            version: "1.0.0",
            dependencies: {
                ...dependencies,
                ...Object.fromEntries(packages.map((p) => [p, tarballs[p]])),
            },
            ...(pm === "npm" ? { overrides } : {}),
        }),
    );
    if (pm === "pnpm") {
        writeFileSync(
            join(dir, "pnpm-workspace.yaml"),
            JSON.stringify({ packages: [], overrides }),
        );
    }
    const { stdout, stderr } = await run(
        pm,
        pm === "npm"
            ? ["install", "--no-audit", "--no-fund"]
            : ["install", "--no-frozen-lockfile"],
        { cwd: dir },
    );
    return { dir, output: `${stdout}${stderr}` };
}

// Each of these env vars independently makes binding.cjs prefer the dev binary —
// they are what actually activate MCP / system testing at runtime. assert_features
// only loads slint-ui and queries build_features(), so the value is never parsed.
const ACTIVATION = {
    SLINT_MCP_PORT: "65000",
    SLINT_TEST_SERVER: "127.0.0.1:65000",
} as const;
type Activation = keyof typeof ACTIVATION;

// Run assert_features.cts. `activateVia` requests the dev binary the same way a
// real MCP / system-testing run does (via that environment variable), so
// binding.cjs loads slint-ui-dev rather than the release binary; `wantDev` is what
// the fixture then expects. Without it, neither variable is set.
function assertFeatures(
    dir: string,
    wantDev: boolean,
    activateVia?: Activation,
) {
    return run("node", [...stripArgs, "./assert_features.cts"], {
        cwd: dir,
        env: {
            ...process.env,
            WANT_DEV: wantDev ? "1" : "",
            SLINT_MCP_PORT: "",
            SLINT_TEST_SERVER: "",
            ...(activateVia ? { [activateVia]: ACTIVATION[activateVia] } : {}),
        },
    });
}

// Whether at least one @slint-ui/slint-ui-binary-<target> got auto-installed for
// the project's slint-ui. Resolving from slint-ui itself (rather than checking a
// fixed node_modules path) works under both npm's hoisted and pnpm's isolated
// node_modules layouts.
async function binaryInstalled(dir: string): Promise<boolean> {
    const script =
        "const {createRequire}=require('node:module');" +
        "const req=createRequire(require.resolve('slint-ui'));" +
        `for(const t of ${JSON.stringify([...NAPI_TARGETS])}){` +
        "try{req.resolve('@slint-ui/slint-ui-binary-'+t+'/package.json');" +
        "process.stdout.write('yes');process.exit(0)}catch{}}" +
        "process.stdout.write('no')";
    const { stdout } = await run("node", ["-e", script], { cwd: dir });
    return stdout.trim() === "yes";
}

test("there is a tarball for every package", () => {
    assert.deepEqual(
        Object.keys(tarballs).sort(),
        [
            "slint-ui",
            "slint-ui-dev",
            "slint-compiler",
            ...binaryPackageNames(BASE_BINARY_PACKAGE, targets),
            ...binaryPackageNames(DEV_BINARY_PACKAGE, targets),
            ...binaryPackageNames(COMPILER_BINARY_PACKAGE, targets),
        ].sort(),
    );
});

for (const pm of ["npm", "pnpm"] as const) {
    test(`${pm}: installing slint-ui pulls in the binary and loads`, async () => {
        const { dir, output } = await consumerProject(pm, "prod", ["slint-ui"]);
        // pnpm >= 10 ignores dependency build scripts and (in newer versions)
        // fails the install over them; slint-ui must not have any.
        assert.ok(
            !output.includes("Ignored build scripts"),
            "the install must not trip over ignored build scripts",
        );
        // The matching platform binary package is installed automatically…
        assert.ok(
            await binaryInstalled(dir),
            "no @slint-ui/slint-ui-binary-* was installed",
        );
        // …slint-ui loads (assert_load.cts throws/exits non-zero otherwise)…
        await run("node", [...stripArgs, "./assert_load.cts"], { cwd: dir });
        // …with only the release features, and slint-ui-dev is not pulled in.
        await assertFeatures(dir, false);
        assert.ok(
            !existsSync(join(dir, "node_modules", "slint-ui-dev")),
            "slint-ui-dev must not be installed in a production install",
        );
    });

    test(`${pm}: the dev binary loads only when MCP/system testing is requested`, async () => {
        const { dir } = await consumerProject(pm, "dev", [
            "slint-ui",
            "slint-ui-dev",
        ]);

        // Cover both activation variables across the two package managers.
        const activateVia: Activation =
            pm === "npm" ? "SLINT_TEST_SERVER" : "SLINT_MCP_PORT";

        // Installed but not requested: still the lean release binary.
        await assertFeatures(dir, false);
        // Requested via the environment: the dev binary is picked up.
        await assertFeatures(dir, true, activateVia);

        // Importing slint-ui-dev directly must throw.
        await run("node", [...stripArgs, "./assert_guard.cts"], { cwd: dir });

        // A version mismatch warns and falls back to the release binary (only
        // reached when the dev binary was requested in the first place).
        const { stdout } = await run(
            "node",
            [
                "-e",
                'process.stdout.write(require.resolve("slint-ui-dev/package.json"))',
            ],
            { cwd: dir },
        );
        const manifest = JSON.parse(readFileSync(stdout.trim(), "utf8"));
        manifest.version = MISMATCH_VERSION;
        writeFileSync(stdout.trim(), JSON.stringify(manifest));

        const { stderr } = await assertFeatures(dir, false, activateVia);
        // The warning names both versions and points at the fix; assert all of it.
        const escape = (v: string) => v.replaceAll(".", "\\.");
        assert.match(
            stderr,
            new RegExp(
                `\\[slint-ui\\] Ignoring slint-ui-dev ${escape(MISMATCH_VERSION)}: ` +
                    `it does not match slint-ui ${escape(VERSION)}\\. ` +
                    `Install slint-ui-dev@${escape(VERSION)}`,
            ),
        );
    });
}

test("a consumer TypeScript project type-checks against slint-ui", async () => {
    const { dir } = await consumerProject("npm", "typecheck", ["slint-ui"], {
        typescript: "latest",
    });
    writeFileSync(
        join(dir, "index.ts"),
        'import * as slint from "slint-ui";\nconst _loadFile: typeof slint.loadFile = slint.loadFile;\n',
    );
    writeFileSync(
        join(dir, "tsconfig.json"),
        JSON.stringify({
            compilerOptions: {
                module: "nodenext",
                moduleResolution: "nodenext",
                noEmit: true,
                skipLibCheck: true,
                types: [],
            },
            files: ["index.ts"],
        }),
    );
    await run("npx", ["tsc", "-p", "tsconfig.json"], { cwd: dir });
});

for (const pm of ["npm", "pnpm"] as const) {
    test(`${pm}: slint-compiler runs the platform binary`, async () => {
        const { dir } = await consumerProject(pm, "compiler", [
            "slint-compiler",
        ]);
        writeFileSync(
            join(dir, "app.slint"),
            'export component App inherits Window { Text { text: "Hello"; } }\n',
        );
        const runCompiler = (args: string[]) =>
            run(pm, ["exec", "--", "slint-compiler", ...args], { cwd: dir });
        const { stdout } = await runCompiler(["-f", "cpp", "app.slint"]);
        assert.match(stdout, /class App\b/);
        // A failed compile fails the launcher too.
        await assert.rejects(runCompiler(["-f", "cpp", "missing.slint"]));
    });
}
