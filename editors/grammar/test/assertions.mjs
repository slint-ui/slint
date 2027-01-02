// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: MIT

import assert from "node:assert/strict";
import { readdirSync, readFileSync } from "node:fs";

const testDir = new URL("../../vscode/tests/grammar/", import.meta.url);

const words = (text) => text.split(/\s+/).filter(Boolean);

/**
 * Parses the scope assertions of a grammar test, which are comments below the line they check:
 *
 *     component Foo { }
 *     // <--------- keyword.other.component.slint
 *     //        ^^^ entity.name.type.component.slint - variable
 *
 * Carets mark the columns above them, and dashes after `<` count from the first column.
 * Scopes after ` - ` must be absent.
 */
export function parseAssertions(text) {
    const [header, ...lines] = text.split(/\r?\n/);
    assert.match(header, /^\/\/ SYNTAX TEST "source\.slint"/);
    const source = [];
    const assertions = [];
    for (const [index, line] of lines.entries()) {
        const marker = line.match(/^\/\/\s*(\^[\s^]*|<~*-+)(.*)$/);
        if (!marker) {
            source.push(line);
            continue;
        }
        const [, marks, rest] = marker;
        const [required, excluded = ""] = rest.split(/(?:^|\s)-(?=\s)/);
        const ranges = marks.startsWith("<")
            ? [[marks.indexOf("-") - 1, marks.length - 1]]
            : [...line.matchAll(/\^+/g)].map((m) => [
                  m.index,
                  m.index + m[0].length,
              ]);
        const scopes = words(required);
        const exclude = words(excluded);
        const testLine = index + 2;
        assert.ok(
            scopes.length + exclude.length > 0,
            `line ${testLine} names no scope`,
        );
        for (const [from, to] of ranges) {
            assert.ok(
                to <= source.at(-1).length,
                `line ${testLine} marks columns past the end of the line`,
            );
            assertions.push({
                line: source.length - 1,
                testLine,
                from,
                to,
                scopes,
                exclude,
            });
        }
    }
    return { source, assertions };
}

export const grammarTests = readdirSync(testDir)
    .filter((name) => name.endsWith(".slint"))
    .map((name) => ({
        name,
        text: readFileSync(new URL(name, testDir), "utf8"),
    }));
