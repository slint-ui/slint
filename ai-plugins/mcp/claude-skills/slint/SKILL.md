---
name: slint
description: Load before using check_slint or publish_preview, and before writing Slint code. Write, edit, debug, or review Slint UIs and host-language integration in Claude Code. Use for Slint docs, development guidance, compiler diagnostics, first-frame screenshots, and inline previews.
---

# Slint Skill for Claude Code

## Find the Slint Project

Look beside the target `.slint` file and up through the workspace for the applicable `slint-project.json`.
Resolve `main`, include paths, and library paths relative to the directory containing the project file.
Check `main` when the project file selects the entry point.

For Rust, check the owning crate's `Cargo.toml` and any inherited workspace dependencies.
If the crate uses `slint_build`, read its build script for the entry point and compiler settings.
Use `Cargo.lock` for the resolved Slint version.
The project file's `edition` controls language behavior.

## Look Up Slint APIs

Find the project's Slint version in its build configuration or lockfile.
Call `slint-docs` `search` for the element, property, widget, or API you need.
Pass `version` when the project uses an older release.
Pass `site: "testing"` to search the Slint UI Testing docs.
Call `fetch` with the result's URL exactly as returned to read the page for that release.

If the documentation tools are unavailable, open the matching release at
`https://releases.slint.dev/<version>/docs` or use the [current Slint docs](https://docs.slint.dev/).

Use the `slint-lsp` language server for hover, go-to-definition, and source diagnostics when it is installed.

## Check and Preview

`slint-preview` offers `publish_preview` where the host shows MCP Apps, such as Claude Desktop's Code tab.
When it's available, set `prepare_preview: true` to show the user an interactive preview.

1. Call `check_slint` with the saved file's absolute `path`.
   If a `slint-project.json` applies, pass its containing directory as the absolute `projectRoot`.
   For a self-contained snippet, pass `source` instead of `path`.
   Pass `style` if the project uses a specific standard widget style.
   Pass `colorScheme: "dark"` or `colorScheme: "light"` to set `Palette.color-scheme` for the check and the preview, such as when asked for the dark mode version.
   Only what reads `Palette.color-scheme` changes.
2. Inspect the compiler diagnostics and the first-frame PNG.
   Check that layout children align as expected.
   Fix issues and run the check again.
3. After a successful check, call `publish_preview` with the returned `previewId` if you prepared a preview.
   Run another check if the preparation has expired or was already used.

Use the live preview as the visual result when it is available.
Share a screenshot only if the user requests one or the live preview is unavailable.
Call `get_preview_screenshot` for the preview's current frame after the user interacts with it.
If it returns `paused`, the preview isn't on screen, so it draws when the user returns to it.
Don't debug the UI, retry, or publish again; use the first-frame PNG from `check_slint` until then.
Every preview has Light and Dark buttons in its toolbar, which set `Palette.color-scheme` for the previewed UI.
Make light and dark colors follow `Palette.color-scheme`, and the toolbar switches them.
Don't add a light/dark switch to the UI just to show both schemes, and don't publish a second preview for the other scheme.
Without a live preview, check with each `colorScheme` to show both.
Build a switch only when the design itself includes one, such as an appearance setting.

Use the running app or its tests to verify host-language callbacks, models, and application state.

## `.slint` in 30 Seconds

Declarative and reactive: a property binding re-evaluates automatically when
anything it reads changes.

```slint
import { Button, VerticalBox } from "std-widgets.slint";

component Counter inherits Rectangle {     // root element decides fill behavior
    in property <string> label;            // parent/host writes
    out property <int> count;              // component writes
    callback changed(int);                 // notify the outside world

    VerticalBox {
        Text { text: "\{root.label}: \{root.count}"; }   // interpolation
        Button { text: "+"; clicked => { root.count += 1; root.changed(root.count); } }
    }
}
```

Property directions: `in` / `out` / `in-out` / `private`. Two-way bind: `a <=> b`.
Control flow: `if cond : E {}`, `for it[i] in model : E {}`. Shared state & host
interop: `export global Foo { ... }`. One-time code: `init => { ... }`.

## Reference Files

Read the matching reference before working in that area.

| File | Read when… |
|---|---|
| [setup.md](../../guidance/setup.md) | Starting a project / wiring the build (Rust/C++/Node/Python). |
| [language-and-layout.md](../../guidance/reference/language-and-layout.md) | Writing components; an element won't size/fill as expected. |
| [gotchas.md](../../guidance/reference/gotchas.md) | A file won't compile, or colors/units/math/enums behave oddly. |
| [events-and-overlays.md](../../guidance/reference/events-and-overlays.md) | Clicks/keys/modifiers, or popovers/menus/context menus. |
| [icons-and-theming.md](../../guidance/reference/icons-and-theming.md) | Icons, or light/dark theming. |
| [interop.md](../../guidance/reference/interop.md) | Connecting the UI to host-language logic (models, callbacks, globals). |
| [polish.md](../../guidance/reference/polish.md) | The UI works but looks rough; reviewing a rendered screenshot. |
| [debugging-and-mcp.md](../../guidance/reference/debugging-and-mcp.md#mcp-server-for-ai-assisted-debugging) | Debugging or interacting with the running app through its embedded MCP server. |
| [licensing.md](../../guidance/reference/licensing.md) | The user asks about the license, or builds a closed-source app. |
| [web-embedding.md](../../guidance/reference/web-embedding.md) | Showing a live `.slint` preview in a web page, HTML report, or docs. |
| [tools-install.md](../../guidance/tools-install.md) | Installing `slint-lsp`. |
