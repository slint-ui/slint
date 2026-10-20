# Slint for Visual Studio Code

This extension for VS Code adds support for the [Slint](https://slint.dev) design markup language.

## Features

-   Syntax highlighting
-   Diagnostics from .slint files
-   Live Preview of a .slint file
-   Slint documentation, UI checks, and interactive previews in Copilot Chat.
-   Completion of properties
-   Jump to definition (currently, only definition of Component)
-   Rename refactoring across `.slint` files.
    When renaming a public property, callback, or function, the LSP can search and replace matching generated Rust/C++ accessor identifiers in workspace Rust and C++ source files.
    The search is textual and includes comments and strings; inspect the resulting changes with source control.

## Installation

You can install the extension directly from the [Visual Studio Code Marketplace](https://marketplace.visualstudio.com/items?itemName=Slint.slint). Afterwards it is
automatically activated when editing files with the `.slint` extension.

## Live-Preview

In addition to the usual code editing features such as completion and syntax highlighting, this extension
also offers the ability to view a rendering of the file you're editing and update it on-the-fly when making
changes.

Open the preview of a `.slint` file in any of these ways:

-   Click the "Show Preview" link above a component.
    This link is a code lens, so it only shows when the `editor.codeLens` setting is enabled.
-   Click the preview button in the editor title bar.
-   Pick "Show Preview" in the light bulb menu on a component's name.
-   Run the "Slint: Show Preview" command from the command palette.

The preview is a new top-level window that renders the file you're editing.
Any changes you make are immediately visible, it is not necessary to save the file.

## Reporting Issues

Issues should be reported in the [Slint issue tracker](https://github.com/slint-ui/slint/labels/a:editor%20integration).

<!-- lines below this marker are stripped from the release -->

## Building from Source and Debugging

You need to install the following components:

- **[Node.js](https://nodejs.org/download/release/)** (v20. or newer)
- **[pnpm](https://www.pnpm.io/)**

The following step will build a local version of the vscode extension and the LSP

```sh
cargo install wasm-pack
cargo build --features renderer-skia -p slint-lsp
cd editors/vscode
pnpm install --frozen-lockfile
pnpm build:wasm_lsp
pnpm compile
```

Later, you only need to do the steps for the part you change like `cargo build -p slint-lsp` to rebuild the lsp binary
or `pnpm compile` to rebuild the typescript.

To try the MCP tools in the extension development host, also run `pnpm build:ai-plugin`.
The local packaging command below runs this step automatically.

You can run vscode with that extension by running, in the `editors/vscode` directory:

```sh
code --extensionDevelopmentPath=$PWD <path to a slint project that is different to the one already open in vscode>
```

If you want to load the web extension, add `--extensionDevelopmentKind=web`

## How to build the extension package

To create a `.vsix` package for local installation:

1. Follow the setup steps above to build the lsp binary and install npm dependencies.

2. Create a `.vsix` package from `editors/vscode`.

```sh
pnpm local-package
```

3. Install the `.vsix` file with

```sh
code --install-extension slint-*.vsix
```

4. Reload your VS code windows

To try the bundled Slint tools, open a Slint project in desktop VS Code with Copilot Chat enabled.
Run `MCP: List Servers` and look for `slint-docs` and `slint-preview`.
In an agent chat, ask “Use the Slint tools to check this file and show its interactive preview.”
The checker runs locally and returns a PNG.
The interactive view downloads the browser interpreter on first use.

Note that the resulting `.vsix` package contains your locally built debug LSP server. It is not suitable for distribution.

## Rules for PRs

The code is typechecked with `tsc` and linted/formatted with Biome.
If using VS Code then install the [biome extension](https://marketplace.visualstudio.com/items?itemName=biomejs.biome).
To ensure your PR does not fail check everything with `pnpm type-check && pnpm format && pnpm lint`.
`pnpm lint:fix` and `pnpm format:fix` can be used to auto fix lint and code formatting issues.

## Preview the Library, Preview, and Property Editor

The built-in live-preview can preview itself.
Open `tools/lsp/ui/main.slint` and launch the preview,
or preview individual components such as the library or properties view.

## Quality Assurance

This extensions comes with some tools to help with QA:

- `pnpm lint` and `pnpm lint:fix` run the biome linter on the source code
- `pnpm type-check` run the typescript compiler
- `pnpm test_grammar` run the tests on the TextMate grammar build into the extension
