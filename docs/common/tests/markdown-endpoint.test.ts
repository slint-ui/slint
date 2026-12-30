// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: MIT

// Runnable with: node --experimental-strip-types tests/markdown-endpoint.test.ts
// Uses the built-in node:test runner so no extra dependency is required.

import assert from "node:assert/strict";
import { test } from "node:test";
import { mkdtempSync, mkdirSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import {
    markdownHref,
    markdownStaticPaths,
    renderLlmsTxt,
    renderMarkdownResponse,
    type MarkdownDocEntry,
} from "../src/utils/markdown-endpoint.ts";

function entry(over: Partial<MarkdownDocEntry>): MarkdownDocEntry {
    return { id: "", data: {}, body: "", ...over };
}

// A fake project root holding code files that `?raw` imports resolve to.
function projectRootWith(files: Record<string, string>): string {
    const root = mkdtempSync(join(tmpdir(), "md-endpoint-test-"));
    for (const [path, content] of Object.entries(files)) {
        const abs = join(root, path);
        mkdirSync(join(abs, ".."), { recursive: true });
        writeFileSync(abs, content);
    }
    return root;
}

test("root index (empty id) maps to the index.md slug", () => {
    const paths = markdownStaticPaths([
        entry({ id: "" }),
        entry({ id: "guide/intro" }),
    ]);
    assert.deepEqual(
        paths.map((p) => p.params.slug),
        ["index.md", "guide/intro.md"],
    );
    // The entry travels through as a prop for the GET handler.
    assert.equal(paths[1].props.entry.id, "guide/intro");
});

test("doc source extensions are stripped from route slugs", () => {
    const mdEntry = entry({ id: "guide/backend_linuxkms.md" });
    const paths = markdownStaticPaths([
        mdEntry,
        entry({ id: "guide/intro.mdx" }),
        entry({ id: "guide/v1.2/intro" }),
        entry({ id: "guide/file.name.markdown" }),
    ]);

    assert.deepEqual(
        paths.map((p) => p.params.slug),
        [
            "guide/backend_linuxkms.md",
            "guide/intro.md",
            "guide/v1.2/intro.md",
            "guide/file.name.md",
        ],
    );
    assert.equal(paths[0].props.entry, mdEntry);
});

test("renders YAML frontmatter and serves text/markdown", async () => {
    const res = renderMarkdownResponse(
        entry({
            data: { title: "Properties", description: "About properties" },
            body: "## Body\n",
        }),
    );
    assert.equal(
        res.headers.get("Content-Type"),
        "text/markdown; charset=utf-8",
    );
    assert.equal(res.headers.get("Vary"), "Accept");

    const text = await res.text();
    assert.match(
        text,
        /^---\ntitle: "Properties"\ndescription: "About properties"\n---\n/,
    );
    assert.match(text, /## Body/);
});

test("frontmatter omits absent fields and quotes safely", async () => {
    const res = renderMarkdownResponse(
        entry({ data: { title: 'He said "hi"' }, body: "" }),
    );
    const text = await res.text();
    // description line is absent, and the embedded quote is escaped.
    assert.match(text, /^---\ntitle: "He said \\"hi\\""\n---\n/);
    assert.doesNotMatch(text, /description:/);
});

test("without a linkMap, <Link> components are left untouched", async () => {
    const res = renderMarkdownResponse(
        entry({ body: 'before <Link type="Expressions" /> after' }),
    );
    const text = await res.text();
    assert.match(text, /before <Link type="Expressions" \/> after/);
});

test("with a linkMap, <Link> resolves to a .md sibling under the base path", async () => {
    const res = renderMarkdownResponse(
        entry({ body: '<Link type="Expressions" label="Expr" />' }),
        {
            basePath: "/docs/",
            linkMap: {
                Expressions: {
                    href: "reference/language/expressions/#anchor",
                },
            },
        },
    );
    const text = await res.text();
    assert.match(
        text,
        /\[Expr\]\(\/docs\/reference\/language\/expressions\.md#anchor\)/,
    );
});

// An agent follows a link as written, so links between pages must lead to a
// page that exists: with the base path, and to the `.md` sibling.
test("links between pages resolve to .md siblings under the base path", async () => {
    const render = (body: string, filePath?: string) =>
        renderMarkdownResponse(
            entry({ id: "guide/tooling/viewer", body, filePath }),
            {
                basePath: "/docs/",
                pageIds: [
                    "",
                    "guide/tooling/project-file",
                    "guide/tooling/viewer/child",
                    "guide/x",
                ],
            },
        ).text();
    const cases = {
        "[a](/guide/x/)": "[a](/docs/guide/x.md)",
        "[a](/guide/x)": "[a](/docs/guide/x.md)",
        "[a](/guide/x/#part)": "[a](/docs/guide/x.md#part)",
        "[a](/guide/x/?q=1#h)": "[a](/docs/guide/x.md?q=1#h)",
        "[a](../project-file/#b)": "[a](/docs/guide/tooling/project-file.md#b)",
        "[a](child/)": "[a](/docs/guide/tooling/viewer/child.md)",
        "[a](/)": "[a](/docs/index.md)",
        "[`a`](/guide/x/)": "[`a`](/docs/guide/x.md)",
        '[/guide/x/](/guide/x/ "t")': '[/guide/x/](/docs/guide/x.md "t")',
        "\\` [a](/guide/x/)": "\\` [a](/docs/guide/x.md)",
        "```md\n[a](/x/)\n  ```\n\n[a](/guide/x/)":
            "```md\n[a](/x/)\n  ```\n\n[a](/docs/guide/x.md)",
        // Reference-style links
        "[a][r]\n\n[r]: /guide/x/#h": "[a][r]\n\n[r]: /docs/guide/x.md#h",
        // Not pages of the site
        "[a](/api/enum.A.html)": "[a](/docs/api/enum.A.html)",
        "[a](/api/crate/)": "[a](/docs/api/crate/)",
        "[a](/x/(b)/)": "[a](/docs/x/(b)/)",
        ":::note{Known issue}\n[a](/guide/x/)\n:::":
            ":::note{Known issue}\n[a](/docs/guide/x.md)\n:::",
        // Inside JSX, also when it's indented
        "<Note>\n[a](/guide/x/)\n</Note>":
            "<Note>\n[a](/docs/guide/x.md)\n</Note>",
        "<Note>\n    [a](/guide/x/)\n</Note>":
            "<Note>\n    [a](/docs/guide/x.md)\n</Note>",
    };
    for (const [source, expected] of Object.entries(cases)) {
        assert.ok((await render(source)).endsWith(expected), source);
    }
    for (const unchanged of [
        "[a](https://slint.dev/x/)",
        "[a](//example.com/x/)",
        "[a](#part)",
        "![a](../../assets/a.webp)",
        "![x [y] z](../i.png)",
        "`[a](/x/)`",
        "```md\n[a](/x/)\n```",
    ]) {
        assert.ok((await render(unchanged)).endsWith(unchanged), unchanged);
    }

    // Unlike MDX, plain Markdown has indented code blocks.
    const indented = "text\n\n    [a](/guide/x/)";
    assert.ok((await render(indented, "viewer.md")).endsWith(indented));
});

test("unknown link types are passed through unchanged", async () => {
    const res = renderMarkdownResponse(
        entry({ body: '<Link type="Nope" />' }),
        { basePath: "/docs/", linkMap: {} },
    );
    const text = await res.text();
    assert.match(text, /<Link type="Nope" \/>/);
});

test("a ?raw import feeding <Code> becomes a fenced block", async () => {
    const projectRoot = projectRootWith({
        "src/content/code/hello.sh": "echo hello\n",
    });
    const res = renderMarkdownResponse(
        entry({
            body: [
                "import script from '/src/content/code/hello.sh?raw'",
                "",
                '<Code code={script} lang="bash" />',
            ].join("\n"),
        }),
        { projectRoot },
    );
    const text = await res.text();
    assert.match(text, /```bash\necho hello\n```/);
    // The consumed import line is gone.
    assert.doesNotMatch(text, /import script/);
});

test("extractLines() slices a 1-based inclusive range and title is kept", async () => {
    const projectRoot = projectRootWith({
        "src/content/code/app.slint": "l1\nl2\nl3\nl4\nl5\n",
    });
    const res = renderMarkdownResponse(
        entry({
            body: [
                'import appWindow from "/src/content/code/app.slint?raw"',
                '<Code code={extractLines(appWindow, 2 ,4)} lang="slint" title="app.slint" />',
            ].join("\n"),
        }),
        { projectRoot },
    );
    const text = await res.text();
    assert.match(text, /```slint title="app\.slint"\nl2\nl3\nl4\n```/);
});

test("relative ?raw imports resolve against the page's directory", async () => {
    const projectRoot = projectRootWith({
        "scripts/build.sh": "make\n",
    });
    const res = renderMarkdownResponse(
        entry({
            filePath: "src/content/docs/guide/page.mdx",
            body: [
                "import script from './../../../../scripts/build.sh?raw'",
                '<Code code={script} lang="bash" />',
            ].join("\n"),
        }),
        { projectRoot },
    );
    const text = await res.text();
    assert.match(text, /```bash\nmake\n```/);
});

test("an unreadable ?raw import fails the build", () => {
    const projectRoot = projectRootWith({});
    const body = [
        "import gone from '/src/content/code/missing.cpp?raw'",
        '<Code code={gone} lang="cpp" />',
    ].join("\n");
    assert.throws(
        () => renderMarkdownResponse(entry({ body }), { projectRoot }),
        /cannot read "\/src\/content\/code\/missing\.cpp\?raw"/,
    );
});

test("a <Code> expression that is not a ?raw import fails the build", () => {
    const projectRoot = projectRootWith({});
    const body = '<Code code={someNewHelper(x)} lang="cpp" />';
    assert.throws(
        () => renderMarkdownResponse(entry({ body }), { projectRoot }),
        /does not reference a \?raw import/,
    );
});

test("a ?raw import that no recognized <Code> consumes fails the build", () => {
    const projectRoot = projectRootWith({
        "src/content/code/hello.sh": "echo hello\n",
    });
    const body = "import script from '/src/content/code/hello.sh?raw'";
    assert.throws(
        () => renderMarkdownResponse(entry({ body }), { projectRoot }),
        /feeds no <Code/,
    );
});

test("without projectRoot, code imports are left as-is", async () => {
    const body = "import script from '/src/content/code/x.sh?raw'";
    const res = renderMarkdownResponse(entry({ body }));
    const text = await res.text();
    assert.match(text, /import script from/);
});

test("API-reference signature HTML collapses to a ```cpp fence", async () => {
    const body = [
        '### <a id="title"></a> `title` <small>(virtual)</small>',
        "",
        '<pre class="shiki api-signature" style="--x:1"><code><span class="line">' +
            '<a href="../sharedstring/" class="api-link">SharedString</a>' +
            "<span> slint</span><span>::</span><span>title</span>" +
            "<span>() </span><span>const</span></span></code></pre>",
    ].join("\n");
    const text = await renderMarkdownResponse(entry({ body }), {
        apiSignatures: true,
    }).text();
    // The signature becomes a plain fence with the entities/tags stripped.
    assert.match(text, /```cpp\nSharedString slint::title\(\) const\n```/);
    // The empty deep-link anchor and the <small> marker are gone, the heading
    // text (kept as inline code) and the marker text remain.
    assert.doesNotMatch(text, /<a id=|<small>|<pre/);
    assert.match(text, /### `title` \(virtual\)/);
});

test("angle-bracket types in a signature are decoded, not left as entities", async () => {
    // Shiki escapes `<` as the hex reference `&#x3C;` (not `&lt;`); `>` is left
    // bare. Both the hex and named forms must decode.
    const body =
        '<pre class="api-signature"><code>' +
        "std::optional&#x3C; SharedPixelBuffer&lt;Rgba8Pixel> > take_snapshot()" +
        "</code></pre>";
    const text = await renderMarkdownResponse(entry({ body }), {
        apiSignatures: true,
    }).text();
    assert.match(
        text,
        /```cpp\nstd::optional< SharedPixelBuffer<Rgba8Pixel> > take_snapshot\(\)\n```/,
    );
    assert.doesNotMatch(text, /&#x|&lt;|&gt;/);
});

test("markdownHref matches the .md sibling's route, with or without a trailing slash", () => {
    assert.equal(markdownHref("", "/docs/"), "/docs/index.md");
    assert.equal(
        markdownHref("guide/intro.mdx", "/docs"),
        "/docs/guide/intro.md",
    );
    assert.equal(markdownHref("guide/intro", "/"), "/guide/intro.md");
});

test("llms.txt lists top-level pages first, and skips a description that repeats the title", async () => {
    const response = renderLlmsTxt(
        [
            entry({
                id: "reference/elements/text",
                data: { title: "Text", description: "Text" },
            }),
            entry({
                id: "index",
                data: { title: "Overview", description: "Start here." },
            }),
            entry({
                id: "language-integrations/rust",
                data: { title: "Rust" },
            }),
        ],
        {
            title: "Slint Docs",
            summary: "The Slint docs.",
            basePath: "/docs/",
            site: "https://example.com/docs/",
        },
    );
    assert.equal(
        response.headers.get("Content-Type"),
        "text/markdown; charset=utf-8",
    );
    assert.equal(
        await response.text(),
        `# Slint Docs

> The Slint docs.

## Overview

- [Overview](https://example.com/docs/index.md): Start here.

## Language integrations

- [Rust](https://example.com/docs/language-integrations/rust.md)

## Reference

- [Text](https://example.com/docs/reference/elements/text.md)
`,
    );
});

test("llms.txt links are root-relative without a site", async () => {
    const response = renderLlmsTxt(
        [entry({ id: "guide/intro", data: { title: "Intro" } })],
        {
            title: "T",
            summary: "S",
            basePath: "/docs/",
        },
    );
    assert.match(
        await response.text(),
        /^- \[Intro\]\(\/docs\/guide\/intro\.md\)$/m,
    );
});

test("llms.txt links related sites after the overview", async () => {
    const response = renderLlmsTxt(
        [
            entry({ id: "index", data: { title: "Overview" } }),
            entry({ id: "guide/intro", data: { title: "Intro" } }),
        ],
        {
            title: "T",
            summary: "S",
            basePath: "/1.0/docs/slint/",
            site: "https://example.com/1.0/docs/slint/",
            related: {
                heading: "Language APIs",
                links: [
                    {
                        title: "Python",
                        href: "/1.0/docs/slint/../python/llms.txt",
                    },
                ],
            },
        },
    );
    assert.equal(
        await response.text(),
        `# T

> S

## Overview

- [Overview](https://example.com/1.0/docs/slint/index.md)

## Language APIs

- [Python](https://example.com/1.0/docs/python/llms.txt)

## Guide

- [Intro](https://example.com/1.0/docs/slint/guide/intro.md)
`,
    );
});

test("imported Markdown files replace their component", async () => {
    const projectRoot = projectRootWith({
        "src/generated/_Color.md":
            "---\ntitle: Color\n---\n\n* **`red`**: Like $& a rose.\n",
    });
    const res = renderMarkdownResponse(
        entry({
            filePath: "src/docs/enums.mdx",
            body: `import { Card } from "@astrojs/starlight/components";
import Color from "/src/generated/_Color.md"
import Same from "../generated/_Color.md";

## Color

<Color />

<Same/>

<Other />
`,
        }),
        { projectRoot },
    );
    assert.equal(
        await res.text(),
        `---
---
import { Card } from "@astrojs/starlight/components";

## Color

* **\`red\`**: Like $& a rose.

* **\`red\`**: Like $& a rose.

<Other />
`,
    );
});

test("links in imported Markdown point to the .md pages", async () => {
    const projectRoot = projectRootWith({
        // Not valid MDX, but valid Markdown.
        "src/generated/_Event.md":
            "* **`button`** (_[_Button_](/reference/enums/#button)_): Like {this.\n",
    });
    const res = renderMarkdownResponse(
        entry({
            id: "reference/structs",
            filePath: "src/docs/reference/structs.mdx",
            body: `import Event from "/src/generated/_Event.md"

[Enums](/reference/enums/)

<Event />
`,
        }),
        {
            projectRoot,
            basePath: "/master/docs/slint/",
            pageIds: ["reference/enums"],
        },
    );
    assert.equal(
        await res.text(),
        `---
---

[Enums](/master/docs/slint/reference/enums.md)

* **\`button\`** (_[_Button_](/master/docs/slint/reference/enums.md#button)_): Like {this.
`,
    );
});

test("imported Markdown with imports of its own fails", () => {
    const projectRoot = projectRootWith({
        "src/_a.md": 'import B from "./_b.md"\n\n<B />\n',
    });
    assert.throws(
        () =>
            renderMarkdownResponse(
                entry({ body: 'import A from "/src/_a.md"\n\n<A />\n' }),
                { projectRoot },
            ),
        /has imports itself/,
    );
});

const SC_PAGE = `import SC from '@slint/common-files/src/components/SC.astro';
import OnlyInSC from '@slint/common-files/src/components/OnlyInSC.astro';
import NotInSC from '@slint/common-files/src/components/NotInSC.astro';

## Structs

<SC>
A struct is a named structure type. \\{#sls.struct.decl}

<OnlyInSC>
A field shall not declare a default value. \\{#sls.struct.no-field-default}
</OnlyInSC>
</SC>

<NotInSC>
A field may declare a default value.
</NotInSC>
`;

test("Slint SC content is omitted outside the safety manual", async () => {
    const res = renderMarkdownResponse(entry({ body: SC_PAGE }), {
        scSafetyManual: false,
    });
    assert.equal(
        await res.text(),
        `---
---

## Structs

A struct is a named structure type.


A field may declare a default value.
`,
    );
});

test("the safety manual shows Slint SC content and identifiers", async () => {
    const res = renderMarkdownResponse(entry({ body: SC_PAGE }), {
        scSafetyManual: true,
    });
    assert.equal(
        await res.text(),
        `---
---

## Structs

A struct is a named structure type. [sls.struct.decl]

A field shall not declare a default value. [sls.struct.no-field-default]

`,
    );
});
