// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

export function register(on) {
    on("tool.call", { tool: "mcp__plugin_slint_preview__annotate" }, async ($, { png, ...e }, next) => {
        const { scratchpadDir } = await $.session.info();
        if (!scratchpadDir) return next(e);
        const path = `${scratchpadDir}/slint-annotation-${Date.now()}.png`;
        await $.fs.write(path, { base64: png });
        const { text } = await $.prompt.read();
        const { isFilled } = await $.prompt.fill({ text: `${text && "\n"}${e.text} @"${path}"`, mode: "append" });
        return next({ ...e, isDrafted: isFilled });
    });
}
