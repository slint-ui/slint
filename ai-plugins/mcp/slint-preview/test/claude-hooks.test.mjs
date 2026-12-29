// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

import assert from "node:assert/strict";
import { test } from "node:test";
import { register } from "../../claude-hooks/annotate.mjs";

// Mentioning the screenshot with `@` attaches it to the message that the user sends.
// The server has to answer the view: Claude reports a hook's own answer to it as a refusal.
test("drafts the annotation with its screenshot, and passes on whether that worked", async () => {
    let hook;
    register((_event, _matcher, callback) => {
        hook = callback;
    });
    let file;
    let draft;
    const $ = {
        session: { info: async () => ({ scratchpadDir: "/scratch" }) },
        fs: { write: async (path, data) => { file = { path, ...data }; } },
        prompt: {
            read: async () => ({ text: "Also" }),
            fill: async ({ text }) => {
                draft = text;
                return { isFilled: true };
            },
        },
    };
    const passedOn = await hook($, { png: "cG5n", text: "Make this green" }, (args) => args);
    assert.deepEqual(passedOn, { text: "Make this green", isDrafted: true });
    assert.equal(file.base64, "cG5n");
    assert.equal(draft, `\nMake this green @"${file.path}"`);
});
