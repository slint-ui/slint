# Slint-markdown

A self-contained test bench for developing a **native Markdown editor
(WYSIWYG) in Rust + Slint** — no WebView, no browser engine, no Electron.
The editing surface is a **single rich-text view**: the formatted document
itself, like a word processor — the user never sees raw Markdown, there is
no plain-text mode, no toggle, and no side-by-side preview panel.

This folder is a standalone project: it shares nothing with any other
codebase and needs nothing installed system-wide.

## What it is right now

A desktop bench app (`ui/app.slint`) embedding the `MarkdownEditor` widget
(`ui/widgets/markdown_editor.slint`) — a self-contained component that could
be dropped into Slint's widget library as a strict addition. Styling is fully
configurable via the widget's `MdTheme` struct (a color for every markdown
element and the whole surface) plus `font-size` / `font-family` /
`mono-font-family`; light and dark presets ship in `MdThemes` and the
toolbar's `dark`/`light` button (or the `dark` property) switches between
them:

- **Source-first core** (`core/`, crate `slint-markdown-core`, zero Slint
  types): the Markdown string is the only document; every edit is a pure
  `(source, selection, op) -> (source, selection)` function with byte-exact
  undo/redo. Parsing uses pulldown-cmark's `into_offset_iter()` source ranges;
  inline layout uses parley (the same engine Slint uses internally, so
  metrics match what Slint paints).
- **WYSIWYG view**: every block is rendered styled (headings, bold/italic/
  strikethrough/inline-code/link runs with per-run `Text` items, list
  bullets/numbers/checkboxes, quote bars, code-fence backgrounds, table
  grids, horizontal rules). Block syntax renders **live while typing** —
  type `> `, `- `, `1. `, `- [ ] `, `# `, `---` and the block is already
  styled; Enter continues lists/quotes (with `- [ ] ` task continuation and
  ordered renumbering) and exits them on an empty item; paste keeps raw
  source semantics (single newline = soft break). Markup symbols are
  **concealed** at all times — raw Markdown is never shown, even on the
  caret's own line (an unclosed inline delimiter like `**` shows its two
  marker characters while typing, exactly like Typora, until it is closed).
  The block under
  the caret gets an
  active-band highlight; a transparent `TextInput` overlay on that block
  inherits the platform input stack (keys, IME, clipboard) while the widget
  paints its own caret and selection.
- **Find & replace** (Ctrl+F, Ctrl+Shift+H): in-document search with match
  highlights, next/previous stepping, replace-one and replace-all; matches
  inside concealed markup are skipped. **Match-case (Aa)** and **whole-word
  (ab)** toggles in the bar (also host-settable via `find-case`/`find-word`).
  Default is case-insensitive. **Ctrl+G** turns the bar into a go-to-line
  input (Enter jumps, clamps to the last line; the count shows `Ln n/total`).
- **File**: open a Markdown file with `markdown-editor-v117.exe <file.md>`, via Ctrl+O (native dialog), or by dropping a `.md` file onto the page; Ctrl+S writes back, Ctrl+Shift+S is save-as (native dialog); **Ctrl+N** starts a fresh empty document (title/save-path/dirty reset). Closing the window with unsaved changes asks Save / Discard / Cancel (native dialog). Long unbroken text (e.g. URLs) wraps at the page edge instead of overflowing.
- **Triple-click** selects the line's visible content; **quadruple-click** selects the whole block.
- **Footnotes**: `[^label]` renders as a raised superscript link; clicking a ref jumps to its definition and clicking a definition's label jumps back to the ref; definitions render in a footnotes section at the end of the document.
- **Callouts**: GitHub-style `> [!NOTE]` / `[!TIP]` / `[!IMPORTANT]` / `[!WARNING]` / `[!CAUTION]` blocks render as a tinted band with a colored accent bar and a bold label (the `[!TAG]` marker is concealed); Enter inside continues the quote. Theme colors via the `callout-*` keys in `theme.conf`.
- **Inline HTML**: whitelisted formatting tags (`<b>/<strong>`, `<i>/<em>`, `<del>/<s>`, `<code>`) style their content like web editors; every tag is concealed, and non-whitelisted tags (e.g. `<u>`, `<br>`, comments) are concealed without effect. Block-level HTML markup stays hidden (a small `html` chip marks the block's position, like web editors' source placeholder).
- **Ctrl+Click** a link to open it in the system browser.
- **Hover affordance**: the pointer turns into a hand over interactive
  elements (links, footnote refs, task checkboxes, images) and a tooltip
  shows the link/image URL (with a Ctrl+Click hint), "Jump to footnote",
  or "Toggle task".
- **Images**: `![alt](path)` renders inline (also inside headings/lists/quotes), raw `<img src width height>` HTML renders as an image box too, and remote URLs degrade to styled alt text (offline). Drag & drop an image file anywhere in the window to insert it at the drop point; dropping an image *URL* (e.g. from a browser) inserts an image construct; in the desktop app the **img** toolbar button / Ctrl+Shift+I opens a native file picker (cancel falls back to the URL popup where you can type/paste the path); **Ctrl+V with a bitmap on the clipboard embeds it as a PNG data URI**. Click an image to select its construct (a resize grip appears at its bottom-right corner — drag to resize, stored as `<img width height>`, one undo step; Delete removes the construct). Hovering a footnote reference shows its definition text in the tooltip.
- **Scrollbar** (draggable thumb, click-to-page, auto-hides when content fits) and **zoom** (Ctrl+= / Ctrl+- / Ctrl+Shift+0, Ctrl+wheel, toolbar A- / A+ / A0).
- **Page width presets** (toolbar S / M / L / W or the context menu): the page column is capped to 640/768/960px and centered on a contrasting canvas, or spans the full window (W). Resizing the window re-wraps live in every mode; hit-testing and the caret follow the centered column.
- **HTML export**: right-click → "Copy as HTML" puts a standalone, theme-matched HTML document on the clipboard; "Export HTML…" writes `<file>.html` next to the open document (same pulldown-cmark pipeline as the view, so the export matches what you see).
- **Drop to open**: dropping a single `.md`/`.markdown` file onto the page opens it as the document (window title + Ctrl+S follow the new file); dropping a `.txt` inserts its contents at the drop point, images become image constructs, URLs become links.
- **Tables**: inline markdown inside cells renders styled (`**bold**`, `` `code` ``, links — markers concealed; each cell is laid out separately so paint, caret and hit-testing agree, pixel-exact). Select-all + bold styles every cell and keeps the table a table (pipes/delimiter untouched; code blocks are never styled). **Column resize & alignment**: drag a table's vertical grid line to resize the column (stored as canonical padding spaces, one undo step); right-click in a table for Align column left/center/right/default (`:--`/`:-:`/`--:`) or Delete table; overlaid row/column add-delete buttons appear on the active table. Wide tables clamp to the page column and cell text clips at column boundaries. Status bar shows the selection length while selecting.
- **Dirty tracking**: the window title shows `●` while there are unsaved changes (cleared by save/open). Right-clicking inside an image offers "Remove image" (deletes the whole `![alt](url)` construct; links unwrap to their text). The caret popup edits a link's URL, and for images both URL and alt text (two-row popup).
- **Focus mode**: F11 hides the toolbar/status chrome so the page fills the window (distraction-free, like web editors); F11 again restores it.
- **Line editing**: Ctrl+Shift+Up/Down (or Alt+Up/Down outside tables) move the current line(s), Ctrl+Shift+D duplicates them, Ctrl+Shift+K deletes them — each one undo step; in tables these swap/remove rows (the header/delimiter rows never move). Also in the right-click context menu.
- **Clipboard**: Ctrl+C/X copy the raw Markdown source of the selection; Ctrl+V pastes as a raw source splice — pasted Markdown renders as-is, single newlines are soft breaks (continuation), blank lines make paragraphs, CRLF is normalized; pasting a **URL over a selection turns it into a link**; Ctrl+Shift+V pastes as plain text (Markdown metacharacters are escaped, so the text renders literally — inside code blocks it is inserted verbatim).
- **Editing**: typing, arrows/home/end/page-up/down, word-wise ctrl+arrows,
  shift-selection, backspace/delete (with exit semantics at content start:
  outdent, unlist, unquote, un-heading), structure-aware Enter (list
  continuation + ordered renumbering, quote continuation, empty-item exit,
  table cell navigation), toolbar ops (bold/italic/strike/code/link,
  H1–H6/paragraph (Ctrl+1..6), bullet/ordered/task lists, quote, rule, code fence,
  table insert), undo/redo (coalesced typing runs), select-all, clipboard
  via the overlay, mouse wheel scrolling, click-to-position + drag selection
  + Shift+click extend, right-click context menu (Cut/Copy/Paste/Bold/Italic/
  Strikethrough/Code/Link/Remove link/Select all; Cut/Copy grey out without a
  selection, a right-click inside a selection keeps it),
  drag-to-move of a selected range (press inside a selection and drag; a plain
  click inside a selection collapses the caret),
  live re-wrap on window resize, status bar (line/col + block kind + word
  count). Inline styling applies across multi-block selections, and
  un-styling a word inside a styled span splits the span (whitespace-flanked
  delimiters, so it parses as siblings, not nested emphasis); the caret
  inside a link opens a URL editor popup; `![alt](file)` renders as a real
  inline image (local files / data: URIs); Shift+Enter inserts a hard break;
  brackets/quotes auto-pair while typing (brackets also before a word char);
  bare URLs and emails autolink on space (typed into a real `[u](u)` /
  `[e](mailto:e)`) and on load (GFM-style: styled/clickable as a link
  without changing the source).
  In tables: Tab/Shift-Tab move between cells, Tab in the last cell appends a
  row, Enter moves to the next row, Alt+arrows add/remove rows/columns;
  column alignments (`:--`/`--:`) render left/center/right. In code blocks Tab inserts two spaces at the caret, Shift+Tab outdents, and Enter auto-indents (carries the line's leading whitespace); fence lines can't be converted, moved, or deleted. Ctrl+1..6 set H1..H6. Enter at the end
  of a pipe line auto-inserts the `|---|` delimiter row so tables can be
  built by typing; typing `|` in a cell auto-escapes to `\|`; structural
  table edits preserve your cell spacing. Clicking a rendered image selects
  the whole `![alt](url)` construct (blue highlight; Delete removes it).
  Line-based toolbar ops (heading/list/quote) skip blank lines and convert
  the block type (list item + H1 → `# one`, not `# - one`).
- **Headless harness**: a minimal software-renderer platform
  (`src/headless.rs`) plus `src/bin/screenshot.rs` (golden PNGs),
  `src/bin/drive.rs` (scripted typing/keys/clicks with `expect` assertions),
  `src/bin/pixprobe.rs` (PNG pixel probes) — used to verify rendering and
  interactions without a windowing system.

The architectural plan is in [docs/plan.md](docs/plan.md); porting notes in
[docs/porting-sources.md](docs/porting-sources.md).

## Layout

```
Slint-markdown/
├── README.md               this file
├── docs/plan.md            architectural decisions (self-contained)
├── docs/porting-sources.md which external implementations to port from
├── Cargo.toml              workspace root: the bench crate (deps: slint, core, parley, ...)
├── core/                   slint-markdown-core — Slint-free editor core + unit tests
│   ├── Cargo.toml
│   ├── src/                doc/undo/model/parse/ops/table/layout/html/image/sanitize
│   └── tests/              parse/ops/fuzz/layout tests (272 tests)
├── build.rs                compiles ui/*.slint at build time (slint-build)
├── src/
│   ├── main.rs             entry point
│   ├── lib.rs              modules: app_wiring, editor_view, headless
│   ├── app_wiring.rs       AppWindow <-> Controller wiring
│   ├── editor_view.rs      controller: project core model -> widget props, input routing
│   ├── spell.rs            Windows system spellchecker (WinRT) + squiggles
│   ├── headless.rs         headless software-renderer platform + PNG render
│   └── bin/                screenshot.rs, drive.rs, pixprobe.rs (dev harness)
├── ui/
│   ├── app.slint           AppWindow embedding MarkdownEditor, forwarding its API
│   └── widgets/markdown_editor.slint   the reusable editor widget
├── rust-toolchain.toml     stable channel, resolved by the local rustup
├── build.sh                build / run / check / test / shot / drive via the local toolchain
├── toolchain/              PORTABLE toolchain, lives inside this folder (gitignored)
├── target/                 build output (gitignored, safe to delete)
└── shots/                  golden screenshots from the harness (gitignored)
```

## Toolchain

- **Rust**: installed by `build.sh` into `toolchain/` via `rustup-init` with
  `RUSTUP_HOME`/`CARGO_HOME` pointed inside this folder. First run downloads
  it (needs network once); afterwards the folder is self-contained and the
  crate registry cache travels with it. Host target is
  `x86_64-pc-windows-msvc`; the linker comes from Visual Studio 2022 Build
  Tools (`link.exe`), which `cc` locates automatically — on a machine
  without MSVC, either install the C++ build tools or switch the host to
  `x86_64-pc-windows-gnu` and provide a mingw-w64 `gcc`.
- **Slint**: Slint has no separate binary toolchain — the `.slint` compiler
  is the `i-slint-compiler` crate, pulled in by the `slint`/`slint-build`
  crates and run at build time by `build.rs`. Additionally
  `slint-viewer` (the standalone `.slint` previewer) is installed into
  `toolchain/cargo/bin/slint-viewer.exe`, so you can preview any `.slint`
  file directly:

  `toolchain/cargo/bin/slint-viewer.exe ui/app.slint`

## Build / run / test

From Git Bash on Windows x64:

```bash
cd /c/LocalStorage/Slint-markdown
bash build.sh          # cargo build  (first run installs the toolchain)
bash build.sh run      # cargo run — opens the bench window
bash build.sh check    # cargo check --workspace
bash build.sh test     # cargo test --workspace (286 tests across the workspace, incl. a 2000-seed adversarial fuzz)
```

The bench resolves **Slint 1.19.1** (see `Cargo.lock`).

## Headless verification harness

```bash
# golden screenshot of the bench window (optionally with a drive script)
bash build.sh shot shots/out.png [script.txt]

# scripted interaction driver: line-based commands
#   shot <png> | shotraw | type <text> | type-real | key <name> [shift|ctrl|alt] | key ctrl+shift+a
#   click <block> <x> <y> | action <name> | source | blocks | expect <substr> (literal)
#   setcaret <byte> | resize <w> <h> | loaddoc <file> | sleep <ms> | info
#   findcase <0|1> | findword <0|1> | themeconf <path> | clipset <text>
bash build.sh drive [script.txt]     # no script = built-in demo session
```

## Theming / configuration

The `MarkdownEditor` widget exposes its whole styling surface as public
properties — `theme` (an `MdTheme` struct with a color for every Markdown
element and the render surface: page/canvas background, text, headings,
links, images, inline code, quote bar, fence, table grid, rule, bullets,
checkboxes, selection, caret, active band, find matches, toolbar, tooltip),
plus `dark` (light/dark preset switch, also on the toolbar), `font-size`,
`font-family` and `mono-font-family`. An upstream integrator assigns these
from its own settings; no config file is needed inside the widget.

The bench demonstrates this with an optional `theme.conf` in the working
directory (see `theme.example.conf` for the full key list): one
`key = value` per line, applied at startup on top of the chosen preset.
Colors are `#rgb` / `#rrggbb` / `#rrggbbaa` or a name; `dark = true|false`,
`font-size = <px>`, `font-family` and `mono-font-family` set the fonts.
Separately, `bench.conf` (auto-written on window close) persists the UI
state — `dark`, `page-mode`, `font-size` (zoom) — across launches.

## Testable build

`markdown-editor-v117.exe` at the repo root is a release build of the bench
window (also `target/release/slint-markdown-bench.exe` after
`cargo build --release`). Close any running copy before rebuilding over it
(Windows locks running executables).

`drive` runs the real UI handlers on a headless software-renderer window:
each `type`/`key` goes through the widget's key hook, `click` dispatches real
pointer events, `shot` renders the window to PNG, `expect` asserts on the
source (exit 1 on failure). Example:

```bash
printf 'setcaret 0\ntype Hello\nkey ctrl+a\nkey ctrl+b\nexpect **Hello\n' > /tmp/t.txt
bash build.sh drive /tmp/t.txt
```
