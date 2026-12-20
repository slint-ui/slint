// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: MIT
// @ts-check
import { defineSlintDocsConfig } from "@slint/common-files/src/utils/astro-config";
import starlight from "@astrojs/starlight";
import { starlightPele } from "starlight-pele";
import starlightSidebarTopics from "starlight-sidebar-topics";
import { slintStarlightFaviconHead } from "@slint/common-files/src/utils/starlight-favicon-head";
import {
    SLINT_STARLIGHT_TRAILING_SLASH,
    slintStarlightLinksValidatorPlugin,
} from "@slint/common-files/src/utils/starlight-site-defaults";
import { rehypeExternalLinksSlint } from "@slint/common-files/src/utils/rehype-external-links-preset";
import rehypeSlsIds from "@slint/common-files/src/utils/rehype-sls-ids.mjs";
import remarkBaseLinks from "@slint/common-files/src/utils/remark-base-links.mjs";
import { slintStarlightSocial } from "@slint/common-files/src/utils/starlight-social";
import {
    BASE_PATH,
    BASE_URL,
    CPP_BASE_URL,
    RUST_SLINT_CRATE_URL,
    NODEJS_BASE_URL,
    PYTHON_BASE_URL,
} from "@slint/common-files/src/utils/site-config";

const experimentalDocs = !!process.env.SLINT_ENABLE_EXPERIMENTAL_FEATURES;

// Starlight prepends the base path to every sidebar link that is not a full
// URL (http/https). Strip BASE_PATH so the re-added prefix produces the
// intended absolute path (e.g. "/docs/../cpp/" -> "../cpp/" -> Starlight
// adds base -> "/docs/../cpp/" which the browser resolves to "/cpp/").
const sidebarHref = (/** @type {string} */ url) =>
    url.startsWith(BASE_PATH) ? url.slice(BASE_PATH.length) : url;

// https://astro.build/config
export default defineSlintDocsConfig({
    site: `${BASE_URL}${BASE_PATH}`,
    base: BASE_PATH,
    trailingSlash: SLINT_STARLIGHT_TRAILING_SLASH,
    // Pages that moved elsewhere in the tree. Astro serves the source routes
    // under the base path but uses the destinations verbatim, so they need the
    // prefix.
    redirects: {
        "/reference/primitive-types/": `${BASE_PATH}reference/property-types/numeric-types/`,
        "/reference/colors-and-brushes/": `${BASE_PATH}reference/property-types/colors-and-brushes/`,
        "/reference/language/builtin-types/": `${BASE_PATH}reference/property-types/numeric-types/`,
        "/reference/property-types/builtin-types/": `${BASE_PATH}reference/property-types/`,
        "/reference/property-types/type-conversions/": `${BASE_PATH}reference/language/type-conversions/`,
        "/reference/language/colors-and-brushes/": `${BASE_PATH}reference/property-types/colors-and-brushes/`,
        "/reference/language/arrays-and-models/": `${BASE_PATH}reference/property-types/arrays-and-models/`,
        "/reference/global-structs-enums/": `${BASE_PATH}reference/property-types/builtin-structs/`,
        "/guide/platforms/desktop/": `${BASE_PATH}guide/platforms/desktop/general/`,
        "/guide/platforms/other/": `${BASE_PATH}guide/platforms/desktop/general/`,
        "/guide/platforms/packaging/windows-packaging/": `${BASE_PATH}guide/platforms/desktop/packaging/windows/`,
        "/guide/platforms/desktop/windows/packaging/": `${BASE_PATH}guide/platforms/desktop/packaging/windows/`,
        "/guide/platforms/desktop/macos/packaging/": `${BASE_PATH}guide/platforms/desktop/packaging/macos/`,
        "/guide/platforms/desktop/linux/packaging/": `${BASE_PATH}guide/platforms/desktop/packaging/linux/`,
        "/guide/platforms/desktop/linux/": `${BASE_PATH}guide/platforms/desktop/linux/general/`,
    },
    markdown: {
        gfm: true,
        // Markdown links written from the site root (e.g. in the element doc
        // comments shared with the safety manual) get the base added at build
        // time, like on the safety-manual site.
        remarkPlugins: [[remarkBaseLinks, { base: BASE_PATH }]],
        rehypePlugins: [
            rehypeExternalLinksSlint,
            // The traceability identifiers anchor the paragraphs here too, but
            // only the safety manual displays them.
            [rehypeSlsIds, { renderBadge: false }],
        ],
    },
    integrations: [
        starlight({
            title: "Slint Docs",
            logo: {
                src: "./src/assets/slint-logo-small-light.svg",
            },
            customCss: [
                "@slint/common-files/src/styles/starlight-slint-custom.css",
                "@slint/common-files/src/styles/starlight-slint-theme.css",
                "@slint/common-files/src/styles/sls-ids.css",
                "@slint/common-files/src/styles/pele.css",
            ],

            components: {
                Footer: "@slint/common-files/src/components/Footer.astro",
                Header: "@slint/common-files/src/components/HeaderSlintDocs.astro",
                Banner: "@slint/common-files/src/components/Banner.astro",
                Head: "@slint/common-files/src/components/Head.astro",
                MarkdownContent:
                    "@slint/common-files/src/components/MarkdownContent.astro",
            },
            plugins: [
                starlightPele(),
                starlightSidebarTopics([
                    {
                        label: "Guide",
                        link: "",
                        icon: "open-book",
                        items: [
                            { label: "Overview", slug: "index" },
                            "guide/getting-started",
                            {
                                label: "Tooling",
                                collapsed: true,
                                items: [
                                    "guide/tooling/vscode",
                                    "guide/tooling/manual-setup",
                                    {
                                        label: "Other Editors",
                                        collapsed: true,
                                        items: [
                                            "guide/tooling/kate",
                                            "guide/tooling/qt-creator",
                                            "guide/tooling/helix",
                                            "guide/tooling/neo-vim",
                                            "guide/tooling/sublime-text",
                                            "guide/tooling/jetbrains-ide",
                                            "guide/tooling/zed",
                                        ],
                                    },
                                    "guide/tooling/live-preview",
                                    "guide/tooling/project-file",
                                    "guide/tooling/slint-viewer",
                                    "guide/tooling/figma-inspector",
                                    "guide/tooling/ai-coding-assistants",
                                ],
                            },
                            {
                                label: "Language",
                                collapsed: true,
                                items: [
                                    {
                                        label: "Concepts",
                                        items: [
                                            {
                                                label: "Slint Language",
                                                slug: "guide/language/concepts/slint-language",
                                            },
                                            {
                                                label: "Reactivity",
                                                slug: "guide/language/concepts/reactivity",
                                            },
                                            {
                                                label: "Reactivity vs React.js",
                                                slug: "guide/language/concepts/reactivity-vs-react",
                                            },
                                            {
                                                label: "Editions",
                                                slug: "guide/language/concepts/editions",
                                            },
                                        ],
                                    },
                                    {
                                        label: "Coding",
                                        items: [
                                            {
                                                label: "The `.slint` File",
                                                slug: "guide/language/coding/file",
                                            },
                                            {
                                                label: "Properties",
                                                slug: "guide/language/coding/properties",
                                            },
                                            {
                                                label: "Expressions and Statements",
                                                slug: "guide/language/coding/expressions-and-statements",
                                            },
                                            {
                                                label: "Positioning & Layouts",
                                                slug: "guide/language/coding/positioning-and-layouts",
                                            },
                                            {
                                                label: "Globals",
                                                slug: "guide/language/coding/globals",
                                            },
                                            {
                                                label: "Repetition and Data Models",
                                                slug: "guide/language/coding/repetition-and-data-models",
                                            },
                                            {
                                                label: "Animations",
                                                slug: "guide/language/coding/animation",
                                            },
                                            {
                                                label: "States and Transitions",
                                                slug: "guide/language/coding/states",
                                            },
                                            {
                                                label: "Functions and Callbacks",
                                                slug: "guide/language/coding/functions-and-callbacks",
                                            },
                                            {
                                                label: "Name Resolution (Scope)",
                                                slug: "guide/language/coding/name-resolution",
                                            },
                                            {
                                                label: "Structs and Enums",
                                                slug: "guide/language/coding/structs-and-enums",
                                            },
                                            {
                                                label: "Mocking Data",
                                                slug: "guide/language/coding/mocking",
                                            },
                                        ],
                                    },
                                ],
                            },
                            {
                                label: "App Development",
                                collapsed: true,
                                items: [
                                    "guide/development/debugging_techniques",
                                    "guide/development/ui-testing",
                                    "guide/development/focus",
                                    "guide/development/translations",
                                    "guide/development/fonts",
                                    {
                                        label: "Custom Controls",
                                        slug: "guide/development/custom-controls",
                                    },
                                    {
                                        label: "Drag and Drop",
                                        slug: "guide/development/drag-and-drop",
                                    },
                                    "guide/development/best-practices",
                                    "guide/development/third-party-libraries",
                                ],
                            },
                            {
                                label: "Platforms",
                                collapsed: true,
                                items: [
                                    {
                                        label: "Desktop",
                                        collapsed: true,
                                        items: [
                                            {
                                                label: "Overview",
                                                slug: "guide/platforms/desktop/general",
                                            },
                                            "guide/platforms/desktop/windows/general",
                                            "guide/platforms/desktop/macos/general",
                                            "guide/platforms/desktop/linux/general",
                                            {
                                                label: "Packaging",
                                                collapsed: true,
                                                items: [
                                                    {
                                                        label: "Overview",
                                                        slug: "guide/platforms/desktop/packaging/general",
                                                    },
                                                    "guide/platforms/desktop/packaging/windows",
                                                    "guide/platforms/desktop/packaging/macos",
                                                    "guide/platforms/desktop/packaging/linux",
                                                ],
                                            },
                                        ],
                                    },
                                    "guide/platforms/embedded",
                                    {
                                        label: "Mobile",
                                        collapsed: true,
                                        items: [
                                            "guide/platforms/mobile/general",
                                            "guide/platforms/mobile/android",
                                            "guide/platforms/mobile/ios",
                                        ],
                                    },
                                    "guide/platforms/web",
                                ],
                            },
                            {
                                label: "Backends and Renderers",
                                collapsed: true,
                                items: [
                                    {
                                        label: "Overview",
                                        slug: "guide/backends-and-renderers/backends_and_renderers",
                                    },
                                    "guide/backends-and-renderers/backend_linuxkms",
                                    "guide/backends-and-renderers/backend_qt",
                                    "guide/backends-and-renderers/backend_winit",
                                ],
                            },
                            ...(experimentalDocs
                                ? [
                                      {
                                          label: "Experimental Features",
                                          collapsed: true,
                                          items: [
                                              {
                                                  label: "Overview",
                                                  slug: "guide/experimental/overview",
                                              },
                                              {
                                                  label: "Interface",
                                                  slug: "guide/experimental/interface",
                                              },
                                              {
                                                  label: "ComponentContainer",
                                                  slug: "guide/experimental/component-container",
                                              },
                                              {
                                                  label: "Library Modules",
                                                  slug: "guide/experimental/library-modules",
                                              },
                                              {
                                                  label: "Match Elements",
                                                  slug: "guide/experimental/match-elements",
                                              },
                                              {
                                                  label: "Array Search Functions",
                                                  slug: "guide/experimental/array-predicates",
                                              },
                                              {
                                                  label: "Named Slots",
                                                  slug: "guide/experimental/named-slots",
                                              },
                                              {
                                                  label: "Shadowable Members",
                                                  slug: "guide/experimental/shadowable",
                                              },
                                              {
                                                  label: "Testable Properties",
                                                  slug: "guide/experimental/testable",
                                              },
                                              {
                                                  label: "Custom Mouse Cursor",
                                                  slug: "guide/experimental/custom-mouse-cursor",
                                              },
                                              {
                                                  label: "Shader Effects",
                                                  slug: "guide/experimental/shader-effect",
                                              },
                                          ],
                                      },
                                  ]
                                : []),
                        ],
                    },
                    {
                        label: "Reference",
                        link: "reference/overview",
                        icon: "information",
                        items: [
                            {
                                label: "Overview",
                                slug: "reference/overview",
                            },
                            {
                                label: "Language Specification",
                                collapsed: true,
                                items: [
                                    {
                                        label: "Introduction",
                                        slug: "reference/language",
                                    },
                                    {
                                        label: "Source Files",
                                        slug: "reference/language/source-files",
                                    },
                                    {
                                        label: "Lexical Structure",
                                        slug: "reference/language/lexical-structure",
                                    },
                                    {
                                        label: "File Structure",
                                        slug: "reference/language/file-structure",
                                    },
                                    {
                                        label: "Name Resolution",
                                        slug: "reference/language/name-resolution",
                                    },
                                    {
                                        label: "Imports",
                                        slug: "reference/language/imports",
                                    },
                                    {
                                        label: "Exports",
                                        slug: "reference/language/exports",
                                    },
                                    {
                                        label: "Properties",
                                        slug: "reference/language/properties",
                                    },
                                    {
                                        label: "Bindings",
                                        slug: "reference/language/bindings",
                                    },
                                    {
                                        label: "Two-Way Bindings",
                                        slug: "reference/language/two-way-bindings",
                                    },
                                    {
                                        label: "Expressions",
                                        slug: "reference/language/expressions",
                                    },
                                    {
                                        label: "Operators",
                                        slug: "reference/language/operators",
                                    },
                                    {
                                        label: "Type Conversions",
                                        slug: "reference/language/type-conversions",
                                    },
                                    {
                                        label: "Statements",
                                        slug: "reference/language/statements",
                                    },
                                    {
                                        label: "Functions",
                                        slug: "reference/language/functions",
                                    },
                                    {
                                        label: "Callbacks",
                                        slug: "reference/language/callbacks",
                                    },
                                    {
                                        label: "Deprecation",
                                        slug: "reference/language/deprecation",
                                    },
                                    {
                                        label: "Evaluation and Purity",
                                        slug: "reference/language/evaluation-and-purity",
                                    },
                                    {
                                        label: "Structs and Enums",
                                        slug: "reference/language/structs-and-enums",
                                    },
                                    {
                                        label: "Globals",
                                        slug: "reference/language/globals",
                                    },
                                    {
                                        label: "Repetition and Conditional Elements",
                                        slug: "reference/language/repetition-and-conditional-elements",
                                    },
                                    {
                                        label: "Container Components",
                                        slug: "reference/language/container-components",
                                    },
                                    {
                                        label: "Animations",
                                        slug: "reference/language/animations",
                                    },
                                    {
                                        label: "States and Transitions",
                                        slug: "reference/language/states-and-transitions",
                                    },
                                    {
                                        label: "Geometry",
                                        slug: "reference/language/geometry",
                                    },
                                ],
                            },
                            {
                                label: "Types",
                                collapsed: true,
                                items: [
                                    {
                                        label: "Overview",
                                        slug: "reference/property-types",
                                    },
                                    {
                                        label: "Primitive & Numeric Types",
                                        slug: "reference/property-types/numeric-types",
                                    },
                                    {
                                        label: "Strings",
                                        slug: "reference/property-types/strings",
                                    },
                                    {
                                        label: "Colors & Brushes",
                                        slug: "reference/property-types/colors-and-brushes",
                                    },
                                    {
                                        label: "Images",
                                        slug: "reference/property-types/images",
                                    },
                                    {
                                        label: "Built-in Structs",
                                        slug: "reference/property-types/builtin-structs",
                                    },
                                    {
                                        label: "Built-in Enums",
                                        slug: "reference/property-types/builtin-enums",
                                    },
                                    {
                                        label: "Arrays and Models",
                                        slug: "reference/property-types/arrays-and-models",
                                    },
                                    {
                                        label: "Other",
                                        slug: "reference/property-types/other-types",
                                    },
                                ],
                            },
                            {
                                label: "Elements",
                                collapsed: true,
                                items: [
                                    {
                                        label: "Common Properties & Callbacks",
                                        slug: "reference/common",
                                    },
                                    {
                                        label: "Basic Visual Elements",
                                        items: [
                                            {
                                                autogenerate: {
                                                    directory:
                                                        "generated/reference/elements",
                                                },
                                            },
                                        ],
                                    },
                                    {
                                        label: "Gestures",
                                        items: [
                                            {
                                                autogenerate: {
                                                    directory:
                                                        "generated/reference/gestures",
                                                },
                                            },
                                        ],
                                    },
                                    {
                                        label: "Drag and Drop",
                                        items: [
                                            {
                                                autogenerate: {
                                                    directory:
                                                        "generated/reference/drag-and-drop",
                                                },
                                            },
                                        ],
                                    },
                                    {
                                        label: "Keyboard Input",
                                        items: [
                                            {
                                                label: "Overview",
                                                slug: "reference/keyboard-input/overview",
                                            },
                                            {
                                                label: "FocusScope",
                                                slug: "reference/keyboard-input/focusscope",
                                            },
                                            {
                                                label: "TextInput",
                                                slug: "reference/keyboard-input/textinput",
                                            },
                                            {
                                                label: "TextInputInterface",
                                                slug: "reference/keyboard-input/textinputinterface",
                                            },
                                        ],
                                    },
                                    {
                                        label: "Basic Layouts",
                                        items: [
                                            {
                                                label: "Common Properties",
                                                slug: "reference/layouts/overview",
                                            },
                                            {
                                                label: "GridLayout",
                                                slug: "reference/layouts/gridlayout",
                                            },
                                            {
                                                label: "HorizontalLayout",
                                                slug: "reference/layouts/horizontallayout",
                                            },
                                            {
                                                label: "VerticalLayout",
                                                slug: "reference/layouts/verticallayout",
                                            },
                                            {
                                                label: "FlexboxLayout",
                                                slug: "reference/layouts/flexboxlayout",
                                            },
                                            {
                                                label: "DialogLayout",
                                                slug: "reference/layouts/dialoglayout",
                                            },
                                        ],
                                    },
                                    {
                                        label: "Window",
                                        items: [
                                            {
                                                autogenerate: {
                                                    directory:
                                                        "generated/reference/window",
                                                },
                                            },
                                        ],
                                    },
                                    {
                                        label: "Non-Visual Elements",
                                        items: [
                                            {
                                                label: "Timer",
                                                slug: "reference/timer",
                                            },
                                        ],
                                    },
                                ],
                            },
                            {
                                label: "Namespaces",
                                collapsed: true,
                                items: [
                                    {
                                        label: "Math",
                                        slug: "reference/global-functions/math",
                                    },
                                    {
                                        label: "Platform",
                                        slug: "reference/platform",
                                    },
                                    {
                                        label: "FontWeight",
                                        slug: "reference/global-namespaces/font-weight",
                                    },
                                ],
                            },
                            {
                                label: "Global Functions",
                                slug: "reference/global-functions/builtinfunctions",
                            },
                            {
                                label: "Std-Widgets",
                                collapsed: true,
                                items: [
                                    "reference/std-widgets/overview",
                                    "reference/std-widgets/style",
                                    {
                                        label: "Globals",
                                        items: [
                                            {
                                                autogenerate: {
                                                    directory:
                                                        "reference/std-widgets/globals",
                                                },
                                            },
                                        ],
                                    },
                                    {
                                        label: "Basic Widgets",
                                        items: [
                                            {
                                                autogenerate: {
                                                    directory:
                                                        "reference/std-widgets/basic-widgets",
                                                },
                                            },
                                        ],
                                    },
                                    {
                                        label: "Views",
                                        items: [
                                            {
                                                autogenerate: {
                                                    directory:
                                                        "reference/std-widgets/views",
                                                },
                                            },
                                        ],
                                    },
                                    {
                                        label: "Widget Layouts",
                                        items: [
                                            {
                                                autogenerate: {
                                                    directory:
                                                        "reference/std-widgets/layouts",
                                                },
                                            },
                                        ],
                                    },
                                    {
                                        label: "Misc",
                                        items: [
                                            {
                                                autogenerate: {
                                                    directory:
                                                        "reference/std-widgets/misc",
                                                },
                                            },
                                        ],
                                    },
                                ],
                            },
                        ],
                    },
                    {
                        label: "Tutorial",
                        link: "tutorial/quickstart",
                        icon: "seti:todo",
                        items: [
                            {
                                label: "Introduction",
                                slug: "tutorial/quickstart",
                            },

                            {
                                label: "Getting Started",
                                slug: "tutorial/getting_started",
                            },
                            {
                                label: "Memory Tile",
                                slug: "tutorial/memory_tile",
                            },
                            {
                                label: "Polishing The Tile",
                                slug: "tutorial/polishing_the_tile",
                            },
                            {
                                label: "From One To Multiple Tiles",
                                slug: "tutorial/from_one_to_multiple_tiles",
                            },
                            {
                                label: "Creating The Tiles From Code",
                                slug: "tutorial/creating_the_tiles",
                            },
                            {
                                label: "Game Logic",
                                slug: "tutorial/game_logic",
                            },
                            {
                                label: "Running In A Browser",
                                slug: "tutorial/running_in_a_browser",
                            },
                            {
                                label: "Ideas For The Reader",
                                slug: "tutorial/ideas_for_the_reader",
                            },
                            {
                                label: "Conclusion",
                                slug: "tutorial/conclusion",
                            },
                        ],
                    },
                    {
                        label: "Language Integrations",
                        link: "language-integrations",
                        icon: "seti:html",
                        items: [
                            {
                                label: "C++ ↗",
                                link: sidebarHref(CPP_BASE_URL),
                                attrs: { target: "_blank" },
                            },
                            {
                                label: "Rust ↗",
                                link: sidebarHref(RUST_SLINT_CRATE_URL),
                                attrs: { target: "_blank" },
                            },
                            {
                                label: "TypeScript ↗",
                                badge: {
                                    text: "beta",
                                    variant: "caution",
                                },
                                link: sidebarHref(NODEJS_BASE_URL),
                                attrs: { target: "_blank" },
                            },
                            {
                                label: "Python ↗",
                                badge: {
                                    text: "beta",
                                    variant: "caution",
                                },
                                link: sidebarHref(PYTHON_BASE_URL),
                                attrs: { target: "_blank" },
                            },
                        ],
                    },
                ]),
                // The language-specification chapters under reference/language/
                // are shared with the safety manual and therefore use relative
                // links, which resolve in both sites. The validator still
                // checks that relative links point to existing pages.
                slintStarlightLinksValidatorPlugin({
                    errorOnRelativeLinks: false,
                    // The Builtin Enums page imports one `_<Enum>.md` partial
                    // per enum, and the validator doesn't see the ids inside an
                    // imported partial. Enum names carry no dash, so this skips
                    // the value anchors only, and the link carries the base path
                    // the site is deployed under, hence the leading `**`.
                    exclude: ["**/property-types/builtin-enums/#*-*"],
                }),
            ],
            social: slintStarlightSocial,
            favicon: "favicon.svg",
            head: slintStarlightFaviconHead(
                (filename) => `${BASE_PATH}/${filename}`,
            ),
        }),
    ],
});
