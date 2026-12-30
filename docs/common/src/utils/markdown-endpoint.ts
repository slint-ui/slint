// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: MIT

import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import remarkDirective from "remark-directive";
import remarkMdx from "remark-mdx";
import remarkParse from "remark-parse";
import { unified } from "unified";
import { visit } from "unist-util-visit";

/** Minimal structural shape of an `astro:content` collection entry. */
export interface MarkdownDocEntry {
    /** Collection id; the root index page has an empty id. */
    id: string;
    /** Frontmatter data (title, description, …). */
    data: Record<string, unknown>;
    /** Raw markdown body. */
    body?: string;
    /**
     * Source file path relative to the project root (Astro's
     * `entry.filePath`). Needed to resolve relative `?raw` imports.
     */
    filePath?: string;
}

/** A `linkMap` entry: the in-prose `<Link>` component resolves a `type` to an href. */
export interface MarkdownLinkTarget {
    href: string;
}

export interface MarkdownEndpointOptions {
    /**
     * Base path the site is served under (e.g. `/docs/`). When set, the links
     * between pages point to the target's `.md` sibling under it.
     * Sites that only link to absolute URLs omit this.
     */
    basePath?: string;
    /**
     * The ids of the site's pages, needed with `basePath`.
     * Only links to these get the `.md` extension.
     */
    pageIds?: string[];
    /**
     * Optional map for rewriting the astro-specific `<Link type=… label=…/>`
     * prose component into real markdown links. Sites without that component
     * (the generated C++/Python/Node API references) omit this.
     */
    linkMap?: Record<string, MarkdownLinkTarget>;
    /**
     * Absolute path of the Astro project root. When set, imported Markdown
     * files are inlined, and so are `?raw` imports with the `<Code>` components
     * consuming them, as fenced code blocks.
     * Sites whose pages don't import files omit this.
     */
    projectRoot?: string;
    /**
     * Fold the C++ API reference's `api-signature` `<pre>` HTML into ```cpp
     * fences and drop the empty heading anchors. Only the doxygen-generated
     * pages carry that HTML (and the fence is C++), so other sites omit this.
     */
    apiSignatures?: boolean;
    /**
     * Whether the page is served by the safety manual, which shows the
     * `<OnlyInSC>` content and omits the `<NotInSC>` content -- every other
     * site does the opposite. Defaults to `SLINT_SC_SAFETY_MANUAL`, like the
     * components themselves.
     */
    scSafetyManual?: boolean;
}

/**
 * Map a `docs` collection into the `{ params, props }` array expected by an
 * Astro `getStaticPaths`. The root index (empty id) becomes `index.md`.
 */
export function markdownStaticPaths(entries: MarkdownDocEntry[]) {
    return entries.map((entry) => ({
        params: { slug: `${markdownRouteContentPath(entry.id)}.md` },
        props: { entry },
    }));
}

/** The URL path of an entry's `.md` sibling, under `basePath` (for example `/docs/`). */
export function markdownHref(id: string, basePath: string): string {
    return `${basePath.replace(/\/?$/, "/")}${markdownRouteContentPath(id)}.md`;
}

export interface LlmsTxtOptions {
    /** The site name, the file's `#` heading. */
    title: string;
    /** One-sentence summary, the file's `>` quote. */
    summary: string;
    /** Base path the site is served under, as for {@link markdownHref}. */
    basePath: string;
    /** Absolute site URL. Without it, the links are root-relative. */
    site?: URL | string;
    /** A section after the overview that links to other sites. */
    related?: { heading: string; links: { title: string; href: string }[] };
}

/**
 * Build an [llms.txt](https://llmstxt.org) index that links every entry's `.md` sibling,
 * one section per top-level folder.
 * A description that only repeats the title is left out.
 */
export function renderLlmsTxt(
    entries: MarkdownDocEntry[],
    options: LlmsTxtOptions,
): Response {
    // Top-level pages come first.
    const sections = new Map<string, string[]>([["", []]]);
    for (const entry of [...entries].sort((a, b) => a.id.localeCompare(b.id))) {
        const folder = entry.id.includes("/")
            ? entry.id.slice(0, entry.id.indexOf("/"))
            : "";
        const href = markdownHref(entry.id, options.basePath);
        const url = options.site ? new URL(href, options.site).href : href;
        const title =
            typeof entry.data.title === "string" ? entry.data.title : entry.id;
        const description = entry.data.description;
        const line =
            typeof description === "string" &&
            description !== "" &&
            description !== title
                ? `- [${title}](${url}): ${description}`
                : `- [${title}](${url})`;
        sections.set(folder, [...(sections.get(folder) ?? []), line]);
    }
    const { related } = options;
    let body = `# ${options.title}\n\n> ${options.summary}\n`;
    for (const [folder, lines] of sections) {
        if (lines.length === 0) {
            continue;
        }
        const heading =
            folder === ""
                ? "Overview"
                : folder[0].toUpperCase() +
                  folder.slice(1).replaceAll("-", " ");
        body += `\n## ${heading}\n\n${lines.join("\n")}\n`;
        if (folder === "" && related) {
            const relatedLines = related.links.map(({ title, href }) => {
                const url = options.site
                    ? new URL(href, options.site).href
                    : href;
                return `- [${title}](${url})`;
            });
            body += `\n## ${related.heading}\n\n${relatedLines.join("\n")}\n`;
        }
    }
    return new Response(body, {
        headers: { "Content-Type": "text/markdown; charset=utf-8" },
    });
}

function markdownRouteContentPath(id: string): string {
    if (id === "") {
        return "index";
    }
    // cspell:ignore mkdn mdwn
    return id.replace(/\.(?:md|mdx|markdown|mdown|mkdn|mkd|mdwn)$/i, "");
}

/** Build the `text/markdown` Response for a single doc entry. */
export function renderMarkdownResponse(
    entry: MarkdownDocEntry,
    options: MarkdownEndpointOptions = {},
): Response {
    const data = entry.data;
    let body = applyScComponents(
        entry.body ?? "",
        options.scSafetyManual ?? process.env.SLINT_SC_SAFETY_MANUAL === "1",
    );
    if (options.apiSignatures) {
        body = simplifyApiReferenceHtml(body);
    }
    const { basePath, pageIds = [] } = options;
    const resolveLinks = (text: string, filePath?: string) =>
        basePath
            ? resolvePageLinks(text, { ...entry, filePath }, basePath, pageIds)
            : text;
    body = resolveLinks(body, entry.filePath);
    if (options.projectRoot) {
        body = inlineMarkdownImports(
            body,
            options.projectRoot,
            entry.filePath,
            resolveLinks,
        );
        body = inlineRawCodeImports(body, options.projectRoot, entry.filePath);
    }
    if (options.linkMap) {
        body = resolveLinkComponents(
            body,
            options.linkMap,
            options.basePath ?? "",
        );
    }

    const fm: string[] = ["---"];
    if (typeof data.title === "string") {
        fm.push(`title: ${quote(data.title)}`);
    }
    if (typeof data.description === "string") {
        fm.push(`description: ${quote(data.description)}`);
    }
    fm.push("---", "");

    return new Response(fm.join("\n") + body, {
        headers: {
            "Content-Type": "text/markdown; charset=utf-8",
            // Lets a future edge function vary the HTML route on Accept
            // without poisoning shared caches.
            Vary: "Accept",
        },
    });
}

// YAML-safe double-quoting for single-line scalar values.
function quote(s: string): string {
    return `"${s.replace(/\\/g, "\\\\").replace(/"/g, '\\"')}"`;
}

// The C++ pages render signatures as `<pre class="api-signature">` HTML and
// give member headings an `<a id>` anchor — both noise in the plain markdown an
// agent reads. Fold signatures into ```cpp fences, drop the anchors and the
// `<small>` markers (keeping their text). A no-op for pages without that HTML.
const API_SIGNATURE_RE =
    /<pre\b[^>]*class="[^"]*\bapi-signature\b[^"]*"[^>]*>([\s\S]*?)<\/pre>/g;
// cSpell:ignore apos
const NAMED_ENTITY: Record<string, string> = {
    lt: "<",
    gt: ">",
    quot: '"',
    apos: "'",
    amp: "&",
};

// Decode the entities in the signature markup. Shiki escapes `<` as the hex
// `&#x3C;`, so numeric refs are handled too, not just named ones. `&amp;` is
// decoded last so an escaped `&amp;lt;` survives as the literal `&lt;`.
function decodeHtmlEntities(s: string): string {
    return s
        .replace(
            /&#x([0-9a-fA-F]+);|&#(\d+);|&(lt|gt|quot|apos);/g,
            (_, hex: string, dec: string, name: string) => {
                if (hex !== undefined) {
                    return String.fromCodePoint(Number.parseInt(hex, 16));
                }
                if (dec !== undefined) {
                    return String.fromCodePoint(Number.parseInt(dec, 10));
                }
                return NAMED_ENTITY[name];
            },
        )
        .replace(/&amp;/g, "&");
}

function simplifyApiReferenceHtml(body: string): string {
    return (
        body
            .replace(API_SIGNATURE_RE, (_whole, inner: string) => {
                const code = inner
                    // Keep only the `<code>…</code>` payload.
                    .replace(/^[\s\S]*?<code[^>]*>/, "")
                    .replace(/<\/code>[\s\S]*$/, "")
                    // Shiki wraps each source line in its own span.
                    .replace(/<span class="line">/g, "\n")
                    .replace(/<[^>]+>/g, "");
                const text = decodeHtmlEntities(code)
                    .replace(/^\n+/, "")
                    .replace(/\n+$/, "");
                return `\`\`\`cpp\n${text}\n\`\`\``;
            })
            // Empty heading anchors (`### <a id="name"></a> \`name\``) and the
            // `<small>(virtual)</small>` markers around member headings.
            .replace(/<a id="[^"]*"><\/a>\s?/g, "")
            .replace(/<\/?small>/g, "")
    );
}

// The specification chapters mark what belongs to the certified Slint SC
// surface with three components (see ../components): <SC> renders its content
// on every site, <OnlyInSC> only in the safety manual, and <NotInSC> everywhere
// but the safety manual. Their normative paragraphs end with a `\{#sls.…}`
// identifier, which rehype-sls-ids.mjs turns into a badge in the safety manual
// and drops elsewhere. The served markdown is the unprocessed MDX, so apply the
// same rules here: otherwise the main documentation's markdown would state
// the Slint SC restrictions as if they applied to the full language.
const SC_COMPONENTS = ["SC", "OnlyInSC", "NotInSC"];
const SC_IMPORT_RE = new RegExp(
    `^import\\s+(?:${SC_COMPONENTS.join("|")})\\s+from\\s+["'][^"']+\\.astro["'];?[ \\t]*\\n?`,
    "gm",
);
const SLS_ID_RE = /[ \t]*\\\{#(sls\.[^}\s]+)\}/g;

function applyScComponents(body: string, safetyManual: boolean): string {
    const omitted = safetyManual ? "NotInSC" : "OnlyInSC";
    const unwrapped = safetyManual ? "OnlyInSC" : "NotInSC";
    return body
        .replace(SC_IMPORT_RE, "")
        .replace(
            new RegExp(
                `^[ \\t]*<${omitted}>[ \\t]*\\n[\\s\\S]*?^[ \\t]*</${omitted}>[ \\t]*(?:\\n|$)`,
                "gm",
            ),
            "",
        )
        .replace(
            new RegExp(`^[ \\t]*</?(?:SC|${unwrapped})>[ \\t]*(?:\\n|$)`, "gm"),
            "",
        )
        .replace(SLS_ID_RE, (_whole, id: string) =>
            safetyManual ? ` [${id}]` : "",
        );
}

// Replace `<Link type="X" label="Y" />` (the in-prose linking component used
// across the docs) with a real markdown link. The resolved URL points at the
// target page's .md sibling so an agent can chain markdown fetches without
// having to rewrite URLs itself. Unknown link types are left as-is so the
// build still surfaces them via existing checks.
const LINK_RE = /<Link\b([^/>]*)\/>/g;
const ATTR_RE = /(\w+)\s*=\s*"([^"]*)"/g;

function resolveLinkComponents(
    body: string,
    linkMap: Record<string, MarkdownLinkTarget>,
    basePath: string,
): string {
    return body.replace(LINK_RE, (whole, attrs: string) => {
        const parsed: Record<string, string> = {};
        for (const m of attrs.matchAll(ATTR_RE)) {
            parsed[m[1]] = m[2];
        }

        const type = parsed.type;
        if (!type || !(type in linkMap)) {
            return whole;
        }

        const label = parsed.label ?? type;
        return `[${label}](${basePath}${toMarkdownHref(linkMap[type].href)})`;
    });
}

// Pages include generated Markdown, such as the values of an enum, by importing
// the file and using it as a component. Put the file's text in its place.
const MARKDOWN_IMPORT_RE =
    /^import\s+(\w+)\s+from\s+["']([^"']+\.mdx?)["'];?[ \t]*\n?/gm;
const FRONTMATTER_RE = /^---\n[\s\S]*?\n---\n/;

function inlineMarkdownImports(
    body: string,
    projectRoot: string,
    entryFilePath: string | undefined,
    resolveLinks: (text: string, filePath: string) => string,
): string {
    const page = entryFilePath ?? "<unknown page>";
    const contents = new Map<string, string>();
    const withoutImports = body.replace(
        MARKDOWN_IMPORT_RE,
        (_whole, name: string, importPath: string) => {
            if (!importPath.startsWith("/") && entryFilePath === undefined) {
                throw new Error(
                    `${page}: cannot resolve the relative import "${importPath}" without the entry's filePath`,
                );
            }
            const file = importPath.startsWith("/")
                ? join(projectRoot, importPath)
                : join(projectRoot, dirname(page), importPath);
            let content: string;
            try {
                content = readFileSync(file, "utf-8");
            } catch {
                throw new Error(
                    `${page}: cannot read "${importPath}" (resolved to ${file})`,
                );
            }
            contents.set(
                name,
                resolveLinks(
                    content.replace(FRONTMATTER_RE, "").trim(),
                    importPath,
                ),
            );
            return "";
        },
    );
    if (contents.size === 0) {
        return body;
    }
    return withoutImports.replace(
        /<([A-Z]\w*)\s*\/>/g,
        (whole, name: string) => {
            const content = contents.get(name);
            if (content === undefined) {
                return whole;
            }
            if (/^import\s/m.test(content)) {
                throw new Error(
                    `${page}: the imported "${name}" has imports itself — teach the markdown endpoint to resolve them`,
                );
            }
            return content;
        },
    );
}

// Starlight's `:::note{…}` asides are directives.
const markdownParser = unified().use(remarkParse).use(remarkDirective).freeze();
const mdxParser = unified()
    .use(remarkParse)
    .use(remarkDirective)
    .use(remarkMdx)
    .freeze();

function resolvePageLinks(
    body: string,
    entry: MarkdownDocEntry,
    basePath: string,
    pageIds: string[],
): string {
    const base = basePath.replace(/\/?$/, "/");
    // The rendered page is a folder, `guide/intro/`, and relative links count from there.
    const route = markdownRouteContentPath(entry.id);
    const page = `http://site/${route === "index" ? "" : `${route}/`}`;
    const pages = new Set(pageIds.map(markdownRouteContentPath));

    // JSX is only Markdown's opaque HTML without the MDX syntax, which would hide the links in it.
    const parser = entry.filePath?.endsWith(".md") ? markdownParser : mdxParser;

    let out = "";
    let copied = 0;
    visit(parser.parse(body), ["link", "definition"], (node) => {
        if (node.type !== "link" && node.type !== "definition") {
            return;
        }
        if (/^(?:\/\/|#|[a-z][a-z0-9+.-]*:)/i.test(node.url)) {
            return;
        }
        // The tree has no position for the URL itself, which follows the link's text or the label.
        const start = node.position?.start.offset ?? 0;
        const end = node.position?.end.offset ?? 0;
        const textEnd =
            node.type === "definition"
                ? body.indexOf("]:", start)
                : (node.children.at(-1)?.position?.end.offset ?? start);
        const urlStart = body.indexOf(node.url, textEnd);
        if (urlStart < 0 || urlStart + node.url.length > end) {
            throw new Error(
                `${entry.filePath ?? entry.id}: cannot find "${node.url}" in \`${body.slice(start, end)}\` — write the URL without escapes`,
            );
        }
        const { pathname, search, hash } = new URL(node.url, page);
        const path = pathname.slice(1);
        const id = decodeURI(path).replace(/\/$/, "") || "index";
        const target = pages.has(id)
            ? `${path.replace(/\/$/, "") || "index"}.md`
            : path;
        out += `${body.slice(copied, urlStart)}${base}${target}${search}${hash}`;
        copied = urlStart + node.url.length;
    });
    return out + body.slice(copied);
}

// Pages include code examples via Vite raw imports —
// `import name from "…?raw"` hands the file's text to a `<Code>` component at
// build time. The served markdown is the unprocessed MDX, so without help the
// reader sees the import line where the HTML page shows code. Inline the file
// content as a fenced code block and drop the consumed import. Anything that
// doesn't parse fails the build: a silent pass-through would let a syntax
// change (a new Astro major, a new authoring pattern) quietly degrade the
// served markdown again.
const RAW_IMPORT_RE =
    /^import\s+(\w+)\s+from\s+["']([^"']+)\?raw["'];?[ \t]*\n?/gm;
const CODE_COMPONENT_RE = /<Code\s([^>]*?)\/>/g;
// Mirrors `extractLines()` from utils.ts: a 1-based inclusive line range.
const EXTRACT_LINES_RE =
    /^\s*extractLines\(\s*(\w+)\s*,\s*(\d+)\s*,\s*(\d+)\s*\)\s*$/;

function inlineRawCodeImports(
    body: string,
    projectRoot: string,
    entryFilePath?: string,
): string {
    const page = entryFilePath ?? "<unknown page>";
    // The imported files: binding name -> file content.
    const sources = new Map<string, string>();
    for (const [, name, importPath] of body.matchAll(RAW_IMPORT_RE)) {
        // Project-absolute imports (`/src/…`) resolve against the project
        // root; relative ones against the page's own directory.
        const resolved = importPath.startsWith("/")
            ? join(projectRoot, importPath)
            : entryFilePath
              ? join(projectRoot, dirname(entryFilePath), importPath)
              : undefined;
        if (resolved === undefined) {
            throw new Error(
                `${page}: cannot resolve the relative import "${importPath}?raw" without the entry's filePath`,
            );
        }
        try {
            sources.set(name, readFileSync(resolved, "utf-8"));
        } catch {
            // Astro itself resolves the import during the build, so a read
            // failure here means this endpoint resolved the path differently.
            throw new Error(
                `${page}: cannot read "${importPath}?raw" (resolved to ${resolved}) — fix the path resolution in the markdown endpoint`,
            );
        }
    }

    const inlined = new Set<string>();
    const out = body.replace(CODE_COMPONENT_RE, (whole, attrs: string) => {
        const codeExpr = /\bcode=\{([^}]*)\}/.exec(attrs)?.[1] ?? "";
        const sliced = EXTRACT_LINES_RE.exec(codeExpr);
        const name = sliced?.[1] ?? codeExpr.trim();
        let content = sources.get(name);
        if (content === undefined) {
            throw new Error(
                `${page}: \`${whole}\` does not reference a ?raw import — teach the markdown endpoint this syntax`,
            );
        }
        if (sliced) {
            content = content
                .split("\n")
                .slice(Number(sliced[2]) - 1, Number(sliced[3]))
                .join("\n");
        }
        inlined.add(name);
        const lang = /\blang="([^"]*)"/.exec(attrs)?.[1] ?? "";
        const title = /\btitle="([^"]*)"/.exec(attrs)?.[1];
        // A fence must be longer than any backtick run in the content.
        let fence = "```";
        while (content.includes(fence)) {
            fence += "`";
        }
        const info = lang + (title ? ` title="${title}"` : "");
        return `${fence}${info}\n${content.replace(/\n+$/, "")}\n${fence}`;
    });

    for (const name of sources.keys()) {
        if (!inlined.has(name)) {
            throw new Error(
                `${page}: the ?raw import "${name}" feeds no <Code …/> the markdown endpoint recognizes — teach it the new syntax`,
            );
        }
    }
    // Every import is consumed at this point; drop the import lines.
    return out.replace(RAW_IMPORT_RE, "");
}

// Convert an HTML page href like "reference/common/#anchor" into the
// corresponding .md sibling: "reference/common.md#anchor".
function toMarkdownHref(href: string): string {
    const hashIdx = href.indexOf("#");
    const path = hashIdx >= 0 ? href.slice(0, hashIdx) : href;
    const hash = hashIdx >= 0 ? href.slice(hashIdx) : "";
    const trimmed = path.endsWith("/") ? path.slice(0, -1) : path;
    return `${trimmed}.md${hash}`;
}
