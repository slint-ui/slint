// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: MIT

import { strToU8, zipSync, type Zippable } from "fflate";
import { base64ToBytes } from "../asset-transport";
import { isExportPackage, type ExportPackage } from "../protocol";

const COMPRESSED_IMAGE = /\.(?:png|jpe?g|gif)$/;

export function exportZip(value: ExportPackage): Uint8Array<ArrayBuffer> {
    if (!isExportPackage(value)) throw Error("Invalid export package");
    const files: Zippable = {
        "main.slint": strToU8(value.source),
        "assets/": [new Uint8Array(), { level: 0 }],
        "fonts/": [new Uint8Array(), { level: 0 }],
    };
    for (const file of value.files)
        files[file.path] = [
            file.encoding === "base64"
                ? base64ToBytes(file.data)
                : strToU8(file.data),
            { level: COMPRESSED_IMAGE.test(file.path) ? 0 : 6 },
        ];
    return zipSync(files, { mtime: new Date(1980, 0, 1) });
}

export function downloadExport(value: ExportPackage, name: string): void {
    const url = URL.createObjectURL(
        new Blob([exportZip(value)], {
            type: "application/zip",
        }),
    );
    const link = document.createElement("a");
    link.href = url;
    link.download = `${name.replace(/[^a-zA-Z0-9_-]+/g, "-").replace(/^-|-$/g, "") || "slint-export"}.zip`;
    document.body.append(link);
    link.click();
    link.remove();
    // Give the browser time to consume the download URL before releasing it.
    setTimeout(() => URL.revokeObjectURL(url), 60_000);
}
