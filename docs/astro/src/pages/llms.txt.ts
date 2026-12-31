// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: MIT

import type { APIRoute } from "astro";
import { getCollection } from "astro:content";
import { renderLlmsTxt } from "@slint/common-files/src/utils/markdown-endpoint";
import {
    CPP_BASE_URL,
    NODEJS_BASE_URL,
    PYTHON_BASE_URL,
    RUST_SLINT_CRATE_URL,
} from "@slint/common-files/src/utils/site-config";

export const GET: APIRoute = async ({ site }) =>
    renderLlmsTxt(await getCollection("docs"), {
        title: "Slint Docs",
        summary:
            "The guide and language reference for Slint, a declarative GUI toolkit for desktop, embedded, mobile, and web.",
        basePath: import.meta.env.BASE_URL,
        site,
        related: {
            heading: "Language APIs",
            links: [
                { title: "C++", href: `${CPP_BASE_URL}llms.txt` },
                { title: "Rust", href: RUST_SLINT_CRATE_URL },
                {
                    title: "JavaScript and TypeScript",
                    href: `${NODEJS_BASE_URL}llms.txt`,
                },
                { title: "Python", href: `${PYTHON_BASE_URL}llms.txt` },
            ],
        },
    });
