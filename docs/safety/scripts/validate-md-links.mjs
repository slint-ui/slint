#!/usr/bin/env node
// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: MIT

import { validateMarkdownLinks } from "../../common/scripts/validate-md-links.mjs";
import { SAFETY_DOCS_BASE_PATH } from "../src/safety-site-config.mjs";

await validateMarkdownLinks(SAFETY_DOCS_BASE_PATH);
