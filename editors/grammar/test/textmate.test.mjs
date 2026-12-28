// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: MIT

import { after, test } from "node:test";
import assert from "node:assert/strict";
import { createHighlighter } from "shiki";
import slint from "../dist/slint.tmLanguage.json" with { type: "json" };
import { grammarTests, parseAssertions } from "./assertions.mjs";

const theme = "github-light";
const highlighter = await createHighlighter({
    langs: [{ ...slint, name: "slint" }],
    themes: [theme],
});
after(() => highlighter.dispose());

// Returns the TextMate scopes of each character in each line of `code`.
function scopesPerCharacter(code) {
    const { tokens } = highlighter.codeToTokens(code, {
        lang: "slint",
        theme,
        includeExplanation: "scopeName",
    });
    return tokens.map((line) =>
        line
            .flatMap((token) => token.explanation)
            .flatMap(({ content, scopes }) =>
                Array(content.length).fill(scopes.map((s) => s.scopeName)),
            ),
    );
}

function hasInOrder(stack, scopes) {
    let next = 0;
    for (const scope of stack) {
        if (scope === scopes[next]) {
            next++;
        }
    }
    return next === scopes.length;
}

for (const { name, text } of grammarTests) {
    test(name, () => {
        const { source, assertions } = parseAssertions(text);
        const lines = scopesPerCharacter(source.join("\n"));
        const failures = [];
        for (const {
            line,
            testLine,
            from,
            to,
            scopes,
            exclude,
        } of assertions) {
            for (let column = from; column < to; column++) {
                const stack = lines[line][column];
                if (
                    !hasInOrder(stack, scopes) ||
                    exclude.some((scope) => stack.includes(scope))
                ) {
                    failures.push(
                        `${name}:${testLine}:${column + 1} '${source[line][column]}' has [${stack}], expected [${scopes}] without [${exclude}]`,
                    );
                }
            }
        }
        assert.deepEqual(failures, []);
    });
}
