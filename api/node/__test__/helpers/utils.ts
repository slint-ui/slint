// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

export function captureAsyncStderr() {
    const chunks: string[] = [];

    const streams = new Set<NodeJS.WritableStream>();
    streams.add(process.stderr);

    const consoleStderr = (globalThis.console as any)?._stderr;
    if (consoleStderr && consoleStderr !== process.stderr) {
        streams.add(consoleStderr);
    }

    const unhooks = Array.from(streams).map((stream) => {
        const originalWrite = stream.write;
        stream.write = (chunk: Uint8Array | string) => {
            chunks.push(chunk.toString());
            return true;
        };
        return () => {
            stream.write = originalWrite;
        };
    });

    return {
        output() {
            return chunks.join("");
        },
        restore() {
            while (unhooks.length) {
                const unhook = unhooks.pop();
                unhook && unhook();
            }
        },
    };
}
