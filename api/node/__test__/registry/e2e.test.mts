// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

// End-to-end test of the published slint-ui / slint-ui-dev / slint-compiler npm
// packages: install them from the npm registry as a real consumer would (npm and
// pnpm) and verify that:
//   * every platform binary package is published,
//   * `npm i slint-ui` automatically installs the matching platform binary
//     package, slint-ui loads, and only the release features are present,
//   * a simple consumer TypeScript project type-checks against slint-ui's types,
//   * with slint-ui-dev installed, the dev binary (system-testing/mcp) is loaded
//     only when requested via SLINT_MCP_PORT / SLINT_TEST_SERVER, and otherwise
//     the lean release binary is kept,
//   * a version mismatch warns and falls back to the release binary, and
//   * importing slint-ui-dev directly throws,
//   * `npx slint-compiler` and `pnpm dlx slint-compiler` run the platform binary.
//
// Run with `node --test`. SLINT_E2E_VERSION selects the version and defaults to
// the current nightly.

import { test, before, after } from "node:test";
import assert from "node:assert/strict";
import {
    cpSync,
    existsSync,
    mkdirSync,
    mkdtempSync,
    readFileSync,
    rmSync,
    writeFileSync,
} from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { setTimeout as sleep } from "node:timers/promises";
import { fileURLToPath } from "node:url";
import {
    BASE_BINARY_PACKAGE,
    COMPILER_BINARY_PACKAGE,
    DEV_BINARY_PACKAGE,
    NAPI_TARGETS,
    binaryPackageNames,
    run,
} from "../../scripts/packaging.mts";

const REGISTRY = "https://registry.npmjs.org/";
const PUBLISH_TIMEOUT_MS = 10 * 60 * 1000;
const PUBLISH_POLL_MS = 15 * 1000;
// A deliberately different version, written into the installed slint-ui-dev to
// trigger binding.cjs's version-mismatch fallback.
const MISMATCH_VERSION = "0.0.0-mismatch";
const here = dirname(fileURLToPath(import.meta.url)); // api/node/__test__/registry
const stripArgs =
    Number(process.versions.node.split(".")[0]) < 23
        ? ["--experimental-strip-types"]
        : [];

let work = "";
let version = "";

function npmEnv(): NodeJS.ProcessEnv {
    // Drop any case variant of NPM_CONFIG_USERCONFIG: setup-node sets it to
    // its own .npmrc, which would shadow the one we set below (npm/pnpm
    // lowercase env keys when reading config).
    const env: NodeJS.ProcessEnv = {};
    for (const [key, value] of Object.entries(process.env)) {
        if (key.toLowerCase() !== "npm_config_userconfig") {
            env[key] = value;
        }
    }
    env.npm_config_userconfig = join(work, ".npmrc");
    env.npm_config_cache = join(work, "npm-cache");
    env.pnpm_config_store_dir = join(work, "pnpm-store");
    return env;
}

async function isPublished(name: string, version: string): Promise<boolean> {
    const response = await fetch(`${REGISTRY}${name.replace("/", "%2f")}`, {
        headers: { accept: "application/vnd.npm.install-v1+json" },
    }).catch(() => undefined);
    if (!response?.ok) {
        return false;
    }
    const { versions } = (await response.json()) as {
        versions?: Record<string, unknown>;
    };
    return versions !== undefined && version in versions;
}

async function waitUntilPublished(version: string): Promise<void> {
    let missing = [
        "slint-ui",
        "slint-ui-dev",
        "slint-compiler",
        ...binaryPackageNames(BASE_BINARY_PACKAGE),
        ...binaryPackageNames(DEV_BINARY_PACKAGE),
        ...binaryPackageNames(COMPILER_BINARY_PACKAGE),
    ];
    const deadline = Date.now() + PUBLISH_TIMEOUT_MS;
    while (true) {
        const published = await Promise.all(
            missing.map((name) => isPublished(name, version)),
        );
        missing = missing.filter((_, index) => !published[index]);
        if (missing.length === 0) {
            return;
        }
        assert.ok(
            Date.now() < deadline,
            `not on ${REGISTRY} at version ${version}: ${missing.join(", ")}`,
        );
        await sleep(PUBLISH_POLL_MS);
    }
}

before(async () => {
    work = mkdtempSync(join(tmpdir(), "slint-e2e-"));
    writeFileSync(join(work, ".npmrc"), `registry=${REGISTRY}\n`);
    version =
        process.env.SLINT_E2E_VERSION ||
        (
            await run("npm", ["view", "slint-ui@nightly", "version"], {
                cwd: work,
                env: npmEnv(),
            })
        ).stdout.trim();
    assert.ok(version, "version not set");
    await waitUntilPublished(version);
});

after(() => {
    if (work) {
        rmSync(work, { recursive: true, force: true });
    }
});

async function consumerProject(name: string): Promise<string> {
    const dir = join(work, `consumer-${name}`);
    rmSync(dir, { recursive: true, force: true });
    mkdirSync(dir, { recursive: true });
    cpSync(join(work, ".npmrc"), join(dir, ".npmrc"));
    for (const fixture of [
        "assert_load.cts",
        "assert_features.cts",
        "assert_guard.cts",
    ]) {
        cpSync(join(here, fixture), join(dir, fixture));
    }
    await run("npm", ["init", "-y"], { cwd: dir, env: npmEnv() });
    return dir;
}

function install(pm: string, dir: string, args: string[]) {
    const cmd =
        pm === "npm"
            ? ["install", "--no-audit", "--no-fund", ...args]
            : ["add", ...args];
    return run(pm, cmd, { cwd: dir, env: npmEnv() });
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
    const { stdout } = await run("node", ["-e", script], {
        cwd: dir,
        env: npmEnv(),
    });
    return stdout.trim() === "yes";
}

for (const pm of ["npm", "pnpm"] as const) {
    test(`${pm}: installing slint-ui pulls in the binary and loads`, async () => {
        const dir = await consumerProject(`${pm}-prod`);
        const { stdout, stderr } = await install(pm, dir, [
            `slint-ui@${version}`,
        ]);
        // pnpm >= 10 ignores dependency build scripts and (in newer versions)
        // fails the install over them; slint-ui must not have any.
        assert.ok(
            !`${stdout}${stderr}`.includes("Ignored build scripts"),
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
        const dir = await consumerProject(`${pm}-dev`);
        await install(pm, dir, [`slint-ui@${version}`]);
        await install(
            pm,
            dir,
            pm === "npm"
                ? ["--save-dev", `slint-ui-dev@${version}`]
                : ["-D", `slint-ui-dev@${version}`],
        );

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
                    `it does not match slint-ui ${escape(version)}\\. ` +
                    `Install slint-ui-dev@${escape(version)}`,
            ),
        );
    });
}

test("a consumer TypeScript project type-checks against slint-ui", async () => {
    const dir = await consumerProject("typecheck");
    await install("npm", dir, [`slint-ui@${version}`, "typescript"]);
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
    await run("npx", ["tsc", "-p", "tsconfig.json"], {
        cwd: dir,
        env: npmEnv(),
    });
});

for (const pm of ["npm", "pnpm"] as const) {
    test(`${pm}: running slint-compiler without installing it`, async () => {
        const dir = await consumerProject(`${pm}-compiler`);
        writeFileSync(
            join(dir, "app.slint"),
            'export component App inherits Window { Text { text: "Hello"; } }\n',
        );
        const runCompiler = (args: string[]) =>
            pm === "npm"
                ? run("npx", ["--yes", `slint-compiler@${version}`, ...args], {
                      cwd: dir,
                      env: npmEnv(),
                  })
                : run("pnpm", ["dlx", `slint-compiler@${version}`, ...args], {
                      cwd: dir,
                      env: npmEnv(),
                  });
        const { stdout } = await runCompiler(["-f", "cpp", "app.slint"]);
        assert.match(stdout, /class App\b/);
        // A failed compile fails the launcher too.
        await assert.rejects(runCompiler(["-f", "cpp", "missing.slint"]));
    });
}
