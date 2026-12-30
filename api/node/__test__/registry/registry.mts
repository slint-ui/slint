// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

import { createServer, type IncomingMessage } from "node:http";
import type { AddressInfo } from "node:net";
import { json } from "node:stream/consumers";

const UPSTREAM = "https://registry.npmjs.org";

interface PackageMetadata {
    name: string;
    "dist-tags": Record<string, string>;
    versions: Record<string, { dist: { tarball: string } }>;
    time: Record<string, string>;
}

/** The body of a publish request: package metadata with the tarballs attached. */
interface PublishRequest extends PackageMetadata {
    _attachments: Record<string, { data: string }>;
}

export interface Registry {
    url: string;
    /** The published packages, by name. */
    packages: ReadonlyMap<string, PackageMetadata>;
    close(): void;
}

/**
 * Start an in-memory npm registry on localhost that supports publishing and
 * installing. It accepts any credentials.
 *
 * Packages for which `isLocal` returns true only exist once they're published
 * here. Requests for all others are redirected to npmjs.org.
 */
export async function startRegistry(
    isLocal: (name: string) => boolean,
): Promise<Registry> {
    const packages = new Map<string, PackageMetadata>();
    const tarballs = new Map<string, Buffer>();
    let url = "";

    async function publish(name: string, request: IncomingMessage) {
        const { _attachments, ...manifest } = (await json(
            request,
        )) as PublishRequest;
        const known = packages.get(name) ?? {
            name,
            "dist-tags": {},
            versions: {},
            time: {},
        };
        const versions = Object.entries(manifest.versions);
        if (versions.some(([version]) => version in known.versions)) {
            return 403;
        }
        const attachments = Object.values(_attachments);
        if (versions.length !== 1 || attachments.length !== 1) {
            return 400;
        }
        const [[version, metadata]] = versions;
        const path = `${name}/-/${version}.tgz`;
        tarballs.set(path, Buffer.from(attachments[0].data, "base64"));
        metadata.dist.tarball = url + path;
        known.versions[version] = metadata;
        known.time[version] = new Date().toISOString();
        Object.assign(known["dist-tags"], manifest["dist-tags"]);
        packages.set(name, known);
        return 201;
    }

    const server = createServer(async (request, response) => {
        const path = decodeURIComponent(
            new URL(request.url ?? "/", url).pathname.slice(1),
        );
        const name = path.split("/-/")[0];
        const reply = (status: number, body: unknown = {}) =>
            response
                .writeHead(status, { "content-type": "application/json" })
                .end(JSON.stringify(body));
        try {
            if (request.method === "PUT" && isLocal(path)) {
                reply(await publish(path, request));
            } else if (request.method !== "GET" || path.startsWith("-/")) {
                reply(404);
            } else if (!isLocal(name)) {
                response
                    .writeHead(302, { location: UPSTREAM + request.url })
                    .end();
            } else if (tarballs.has(path)) {
                response.end(tarballs.get(path));
            } else if (packages.has(path)) {
                reply(200, packages.get(path));
            } else {
                reply(404);
            }
        } catch (error) {
            reply(500, { error: String(error) });
        }
    });
    await new Promise<void>((resolve) =>
        server.listen(0, "127.0.0.1", resolve),
    );
    url = `http://127.0.0.1:${(server.address() as AddressInfo).port}/`;

    return {
        url,
        packages,
        close() {
            server.close();
            server.closeAllConnections();
        },
    };
}
