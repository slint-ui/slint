# Plan — native Markdown editor in Rust + Slint (test bench)

This document records the main architectural decisions for the Markdown
editor work that this folder is the test bench for. It is deliberately
self-contained: it assumes no knowledge of any other project. Terms used:

- **WYSIWYG** ("what you see is what you get"): while typing, formatting is
  shown styled (bold text looks bold) instead of showing raw markup symbols.
- **Source-first**: the Markdown text itself is the only stored document;
  any styled view is a derived *projection* of it.
- **Slint**: the declarative Rust GUI toolkit used here (`.slint` files
  compiled by the `i-slint-compiler` crate at build time).

## 0. The hard constraint that shapes everything

As of Slint 1.19 (the version pinned here), **Slint has no editable rich
text**:

- `TextInput` is a single-line, single-style plain-text field;
- `TextEdit` (std-widgets) is multiline but still plain text;
- `StyledText` (new in 1.18/1.19, with the `@markdown(...)` macro) renders
  Markdown *styled*, and since 1.19 text in it can be selected and copied —
  but it is **read-only**: there is no caret inside styled text and no way
  to edit it. Upstream, editable rich text is a long-open feature request,
  not a shipped API.

Consequence: a true WYSIWYG editor on Slint cannot be assembled from
existing Slint widgets — the *editing surface* (caret inside styled runs,
selection, input-method/IME composition) must be built by us. The framework
gives us painting and plain-text input only. This constraint drives every
decision below.

## 1. Toolchain: Slint as crates + a project-local portable Rust

- Slint is consumed **as Rust crates** (`slint`, `slint-build`); there is no
  separate Slint binary to install. The `.slint` compiler runs at build time
  via `build.rs`. A standalone `slint-viewer` binary is also installed into
  the local cargo bin for previewing `.slint` files.
- Rust itself is installed **portably inside this folder**: `build.sh` runs
  `rustup-init` with `RUSTUP_HOME`/`CARGO_HOME` under `toolchain/`, so the
  toolchain, proxies, viewer binary and crate cache all live in the repo and
  nothing touches the system. Host: `x86_64-pc-windows-msvc` (linker from
  Visual Studio Build Tools).
- Dependencies are kept minimal on purpose and each is justified here:
  - `slint` (1.19.1) — the UI toolkit itself; `renderer-software` feature is
    enabled only for the headless screenshot/interaction harness.
  - `ropey` (core) — rope document storage: cheap edits at arbitrary byte
    offsets, which the source-first model needs for caret-positioned ops.
  - `pulldown-cmark` 0.13 (core) — CommonMark + GFM parser; same major
    version Slint 1.19 uses internally for `StyledText` markdown, so our
    parse agrees with Slint's renderer. `into_offset_iter()` provides the
    source ranges the caret mapping is built on.
  - `parley` 0.12 (core + bench) — same version Slint 1.19 uses internally;
    gives shaping/line-breaking/hit-testing whose metrics match what Slint
    paints (see §4).
  - `unicode-segmentation` (core) — grapheme-cluster-aware caret movement.
  - `png` (bench only) — writes the golden screenshots of the headless
    harness.
  - `rfd` (bench only, interactive app) — native Open/Save-As dialogs
    (Ctrl+O / Ctrl+Shift+S); Slint 1.19 ships no file-dialog API of its own.
    The headless harness never calls it (prints instead). No other runtime
    dependencies.

## 2. Source-first document model (the central decision)

The Markdown source string is the **single source of truth**. There is no
parallel rich-text document model: the styled view is a pure function
`project(source) -> styled blocks`, and every edit is a pure function
`(source, selection, op) -> (new_source, new_selection)`.

Rationale: WYSIWYG editors that keep a separate rich-text model and *export*
Markdown suffer conversion loss (round-trips change bytes, formatting is
silently dropped). Source-first makes open/save byte-identical by
construction and makes all editing logic unit-testable headless, with no UI
involved. This is the same approach taken by source-first native Markdown
editors elsewhere in the ecosystem.

## 3. Layered architecture: core / view / input

```
core   pure Rust, ZERO Slint types, fully unit-testable headless
       - document store (rope/offsets), byte-exact selection math
       - Markdown parsing with SOURCE RANGES (pulldown-cmark `into_offset_iter`)
       - source <-> layout offset mapping (needed to place a caret in styled
         text back into the source, and to conceal markers)
       - editing ops: wrap (bold/italic/code/link), line prefixes (heading,
         list, quote), block insert/split/merge, table grid round-trip, undo
       - conceal/reveal rules: which markup symbols are hidden while rendering
         and when they reappear (caret inside the construct)
view   .slint + thin Rust glue
       - projects `core` output into Slint items: one delegate per Markdown
         block (background band + hit area) plus top-level runs/decos in
         content-absolute coordinates; every block renders its styled inline
         runs at all times, and the caret's block carries the transparent
         input overlay
input  the layer Slint does not provide (see 0)
       - caret hit-testing, selection painting, keyboard map, IME, clipboard
       - planned approach: a transparent plain-text field overlaid on the
         styled projection of the active block, so the platform input stack
         (keys, IME, clipboard) is inherited for free while we paint the styled
         text and caret ourselves
```

Keeping Slint types out of `core` is what makes the hard logic testable
without a windowing system.

## 4. Rendering strategy inside Slint's limits

Slint cannot wrap a line that mixes styles inside one `Text` element (each
`Text` wraps within its own bounds), so inline styled runs are laid out with
**parley** — the same pure-Rust layout engine Slint uses internally, so
metrics match what Slint paints — and emitted as one `Text` per styled run
per line at computed x-offsets. Block-level projection keeps the item count
proportional to blocks, not characters. Per keystroke: block-memoized
incremental re-parse + re-render under a hard document size cap; blocks are
virtualized if documents ever grow large.

## 5. Parsing and safety

- Parser: **pulldown-cmark** (CommonMark + GFM extensions). Its
  `into_offset_iter()` yields `(event, source_range)` pairs — the source map
  the WYSIWYG caret mapping is built on.
- Rendering sanitizes: raw HTML is dropped, link URLs are restricted to safe
  schemes, and **no remote resources are fetched** — the editor is offline by
  design; images degrade to their alt text.
- Math (KaTeX-class) and diagrams (Mermaid-class) have no native engine here
  and intentionally degrade to clearly-labeled styled source blocks.
- **HTML export** (`core/src/html.rs`): "Copy as HTML" / "Export HTML…" run the
  same pulldown-cmark pipeline into a standalone, theme-matched HTML document —
  the standard export path of web Markdown editors.

## 6. Scope ladder (incremental milestones)

Status: 2, 3 and 4 are implemented in this bench (see `ui/widgets/`,
`src/editor_view.rs`). The bench deliberately has **no preview panel and no
plain-source mode of any kind**: the single surface is always the formatted
document itself — markup symbols are concealed at all times, even on the
caret's own line, so raw Markdown is never visible.

1. **Source/preview split** — the original minimal bench (`TextEdit` source
   + `StyledText` `@markdown` preview). Superseded by 2–4; kept only as the
   `source-mode` toggle.
2. **Block-level WYSIWYG** — done: all blocks render styled; the block under
   the caret is the editable one; Enter/Backspace split/merge blocks;
   toolbar ops route through `core`.
3. **Inline WYSIWYG inside the active block** — done: transparent
   `TextInput` overlay on the active block (§3), per-run parley layout (§4),
   own painted caret + selection.
4. **Full-document inline WYSIWYG** (Typora-grade) — done: every block
   renders its inline runs styled at all times (including inside table
   cells, which get per-cell parley layouts so paint/caret/hit agree), and
   exactly one overlay exists (on the caret's block), so the whole document
   is rich text with a single hidden input surface. Web-editor parity items
   landed: paste-URL-over-selection → link, Ctrl+N new document, find
   match-case/whole-word toggles, H4–H6 toolbar buttons, quadruple-click
   block select, marker-width Tab nesting for ordered lists, exit-with-blank-line
   on empty list/quote items, Shift+Tab un-list/un-quote at zero indent,
   un-setext / indented-code outdent on Backspace, single-newline Enter
   continuation in HTML/footnote blocks, image file picker on the img
   button, image-URL drop, config-driven theming via `theme.conf` +
   persisted UI state via `bench.conf`. Also: table column widths measured
   from real glyph runs (no mid-word wraps in auto columns), footnote
   refs/labels painted as true raised superscripts (parley 0.62x SUPER),
   code spans painted at their laid-out 0.92x size and per-cell code-bg
   chips in the right cell, EOL list markers (`-`/`1.` alone) concealed,
   table auto-delimiter on Enter also appends a fresh body row with the
   caret in it (Typora-style; typed pipes in cells escape correctly),
   GFM-style bare-URL autolinks on load (visual-only spans; typing a URL +
   space still wraps it into a real `[url](url)`), and the toolbar/find
   bars scroll horizontally on narrow windows instead of clipping.
   GitHub-style callouts: a blockquote whose first line starts with
   `[!NOTE]`/`[!TIP]`/`[!IMPORTANT]`/`[!WARNING]`/`[!CAUTION]` renders as a
   colored band + accent quote bar + bold label (the tag is always
   concealed); per-kind accent brushes are themeable (`callout-*` keys in
   `MdTheme`/`theme.conf`). Enter inside a callout continues the quote.
   Round 2: escape bytes inside inline constructs no longer corrupt unwrap
   ops; Ctrl+K/image-toggle refuse selections partially overlapping a
   link construct; mid-heading Enter splits into two same-level headings;
   Enter on an empty line in a fence closes it; Delete on a fence line is a
   no-op; checked task items strike their text; ragged table rows truncate
   to the delimiter width; goto-line label clamps; GFM email autolinks
   (mailto:) on load and on space; brackets auto-pair before word chars.
   Round 3: caret movement never lands in concealed bytes at all —
   doc-start (Ctrl+Home/Ctrl+Left/Up at offset 0) snaps to the first
   VISIBLE byte; `prev_visible` walks out of whole concealed LINE runs
   (table delimiter rows, fence lines) to the previous line's end; Home
   skips concealed line prefixes incl. the whole `[^label]: ` of a
   footnote def; End skips a trailing concealed run (table pipe);
   `line_index_of_disp` is half-open so a caret at a visual line start
   belongs to that line; vertical moves use the caret's true x (parley
   cursor geometry x0, not the midpoint of its extended box) and real
   line counts, so Up/Down on wrapped lines are exact inverses with the
   column preserved; Shift+Left extends across inline markers (line-start
   markers still stop at content start); Tab nests by marker width
   WITHOUT the existing indent (no double-indent) and nests quotes with
   `> ` instead of spaces; Enter on an empty line inside a fence only
   closes the fence when directly above the closing fence; Enter in a
   footnote def indents the continuation 4 spaces (CommonMark) instead
   of detaching it; double-click selects the image construct when on an
   image, cuts the selection at concealed markers inside the token
   (`footnote[^1` -> `footnote`), and trims trailing punctuation
   (`end.` -> `end`) while keeping URLs whole; quadruple-click selects
   the block's visible content (prefix trimmed) and is no longer
   clobbered by Slint's re-fired `double-clicked`; clicking below the
   last block puts the caret at the document end; loading a file
   normalizes CRLF/CR to LF at `Editor::new` (paste already did); and
   pasting/dropping a URL over a selection wraps it as `[text](url)` on
   ALL paste paths (Ctrl+V, context-menu Paste, text drop).
   Round 4: select-all + inline toggle wraps each line of a multi-line
   block (loose list / quote run) separately instead of corrupting inner
   blank lines; inline toggles are no-ops inside code fences and raw HTML
   on ALL paths (selection and empty caret); empty-caret toggle at a line
   start wraps the word AFTER the concealed prefix (`# **Title**`, not
   `****# Title`); toggle_marker_range clamps to char boundaries (fuzzer
   found mid-char panics); TABLES grow their row height when a cell wraps
   (core measures per-row heights into BlockLayout::table_row_y and the
   view paints/hit-tests/carets in grid coordinates from it — no more
   overlapping rows); focus mode (F11) computes the viewport height without
   the hidden chrome (no more 34px over-scroll past the document end); the
   context menu clamps into the window on both axes (a menu taller than the
   window stays fully visible); every toolbar button now shows its `tip`
   as a chrome tooltip below the toolbar (chrome-tip property + popup).

### Editing semantics worth knowing (all in `core/src/ops.rs`, unit-tested)

- Enter is structure-aware: paragraph/heading → blank line (`\n\n`, so the
  new block really breaks off), list → `\n` + marker copy (ordered items
  renumber, nested levels restart at 1), quote → `\n` + `> ` copy, code →
  raw `\n`, table → cell navigation (last row appends a row). Setext headings
  are special-cased: mid-title Enter splits into two setext headings, Enter
  at the title end / on the underline ends into a paragraph (never dangles
  the `===` line). Rule/fence/table toolbar inserts are no-ops inside code
  blocks and tables and nest with the caret's container prefix (`> `, list
  indent) inside quotes/lists; a rule inserted after a text line gets a
  blank line first so it is not parsed as a setext underline. Backspace at a
  rule line start removes the rule; inside a footnote-def's `[^label]: `
  prefix it removes the whole prefix. Enter at the
  end of a pipe line that is not a table yet auto-inserts the `|---|`
  delimiter row, so tables can be built by typing. Backspace at a block's
  content start un-formats one level (un-heading / un-quote / un-list /
  outdent); Delete at a line end joins the next line consuming its
  concealed prefix.
- Typing in a table cell collapses newlines to spaces and escapes unescaped
  pipes (`|` → `\|`); structural table edits re-serialize preserving each
  cell's raw spacing. Backtick auto-pairing never fires next to another
  backtick, so ` ``` ` fences are typeable; `(` `[` `{` `"` `'` still pair.
- Reference-style links/images (`[t][l]`, `[t][]`, `[t]`) have their trailing
  bracket pair concealed (pulldown's tag range covers only the text
  bracket). Block-level raw HTML is always fully concealed; whitelisted
  inline tags (`<b> <i> <del> <code>` …) style their content.
- A single `\n` is a soft break (renders as a continuation space); only a
  blank line makes a paragraph break. Hard breaks: two+ trailing spaces or a
  backslash before the newline (the backslash is concealed).
- Images: `![alt](url)` with a local/data URL renders as an inline box; raw
  `<img src=... width height>` HTML tags render as image boxes too (tag stays
  concealed, no html chip); remote URLs degrade to styled alt text (offline).
- Images are first-class WYSIWYG objects: click selects the construct
  (Delete removes it), and a drag handle on the selected image's
  bottom-right corner resizes it live — the construct is rewritten to
  `<img src alt width height>` (the only size carrier the offline renderer
  honors; `![alt](url =WxH)` is not parsed by pulldown). One undo step.
  Both directions work without a size cap (the layout raises max_h so a
  drag can grow past the old ~6-line cap), and clicking a resized `<img>`
  image re-selects it (the hit test matches `<img>` Html markers, not just
  `![..](..)` Image markers), so the handle stays reachable after growing.
- Ctrl+V with a bitmap on the clipboard embeds it as a PNG data: URI
  (arboard in the interactive app via the new `clipboard-read-image`
  callback; unwired/empty in the headless harness). Ctrl+Shift+V stays
  plain-text.
- Pasting is a raw source splice: multi-line pastes never trigger autolink
  rewriting, and table row ranges from the parser are clamped to single lines
  so a ragged row never paints raw pipes. Multi-line setext titles render
  fully (only the underline is concealed).
- Drag & drop: the whole window is a drop target (toolbar included); dropped
  image files insert `![name](path)` at the drop point, dropped image data
  embeds as a PNG data URI, dropped text/URLs insert (URLs become links,
  image URLs become image constructs), a single dropped `.md` opens as the
  document. Dropping onto an active selection replaces it.

## 7. Testing strategy

- Headless unit tests for `core` (225 tests in `core/tests/` (incl. `zz_fuzz_hunt.rs`, a 2000-seed adversarial op fuzz); 235 across the workspace): offset-mapping
  invariants, conceal/reveal rules, ops semantics, and Markdown round-trip
  fuzzing — the fuzz invariant is that undoing every edit restores the
  original source byte-exactly and redoing restores the final one.
- View-layer verification without a windowing system: `src/headless.rs`
  installs a minimal `slint::platform::Platform` (MinimalSoftwareWindow +
  SoftwareRenderer); `src/bin/screenshot.rs` renders golden PNGs,
  `src/bin/drive.rs` drives scripted sessions (type/key/click/action with
  `expect` source assertions) through the real widget callbacks and window
  event dispatch, and `src/bin/pixprobe.rs` probes PNG pixels to check caret
  / active-band geometry against the model. `bash build.sh shot|drive`.
- A per-keystroke performance budget test (parse + full layout of a ~300
  block document must stay within debug-build bounds; `layout_tests.rs`).
- The bench app itself (`bash build.sh run`) is the interactive harness for
  manual exploration.
- View-level fuzz campaigns: `shots/zz3/zz5/zz6/zz8/zz9-*.drive` (~327
  scripted sessions over randomized op mixes) all exit 0 with no panics and
  undo-all byte-exact on sampled runs.

### Performance model (large documents)

Per keystroke the cost must not scale with document size beyond one parse:

- `Doc::version` bumps on every mutation; `OpCtx::refresh` skips the full
  reparse when the version is unchanged, so an op that refreshes several
  times internally pays for exactly one parse per transaction
  (`core/src/doc.rs`, `core/src/ops.rs`).
- The `LayoutEngine` block-layout cache is keyed by block CONTENT, never by
  source position: `(position-independent kind hash, text hash, width, font
  size, caret-in-block, per-block link hash)`. An edit shifts the source
  ranges of all later blocks, so a position key would re-layout the whole
  document per keystroke. `ParsedDoc::block_link_hash` (parallel to
  `blocks`, construct offsets hashed relative to their block) keeps a
  link/autolink change local to the blocks that contain the construct.
- The view culls painting to blocks near the viewport (`reproject` in
  `src/editor_view.rs`); offscreen blocks still contribute their memoized
  height so scroll geometry stays exact.

## 8. Non-goals / constraints

Offline-only, no WebView/Electron, no remote fetches, minimal dependencies
(arboard added for clipboard-image paste — already in the project-local
registry cache, build stays offline; recorded here per AGENTS.md),
Windows x64 with Git Bash, everything inside this folder. Still non-goals:
print/PDF, spellcheck, math rendering (degrades to labeled source), remote
image fetch (degrades to styled alt text), soft-wrap toggle. `target/` is build
output and safe to delete; `toolchain/` is the portable toolchain — do not
delete if you want to keep building without re-downloading.

## 9. Private-API touchpoints (for a future upstream PR)

The **widget itself** (`ui/widgets/markdown_editor.slint` + `src/editor_view.rs`
controller logic) now uses **no private API**: the clipboard is host-provided
through public callbacks (`clipboard-write` / `clipboard-read() -> string` on
the widget; the bench implements them in `src/app_wiring.rs`). What remains
is bench-harness-only (`src/app_wiring.rs`, `src/headless.rs`, `src/bin/`):

- `WindowInner::from_pub(window).context().platform()` — read/write the
  platform clipboard, so Ctrl+C/X put the raw Markdown *source* of the
  selection on the clipboard (not the concealed display text) and Ctrl+V
  pastes clipboard text as source. Upstream equivalent: a public
  `slint::Window::clipboard_text()` / `set_clipboard_text()` backing the
  widget's `clipboard-read`/`clipboard-write` callbacks.
- `i_slint_common::sharedfontique::create_collection(true)` — build a parley
  `FontContext` identical to the one Slint's own text rendering uses, so our
  caret/hit metrics match the painted glyphs pixel-for-pixel. Upstream
  equivalent: expose the renderer's font collection, or accept one on the
  widget (the controller already takes an injected `LayoutEngine`).
- `slint::private_unstable_api::re_exports::{KeyEvent, EventResult, Coord}` —
  the Rust types behind the widget's public `.slint` callback signatures
  (`key-pressed(event: KeyEvent) -> EventResult`). Upstream: re-export them at
  a stable path.
- headless test platform (`src/headless.rs`) drives `WindowEvent`s directly
  into the window — upstream would use the Slint test driver instead.

Repackaging for a PR: move `ui/widgets/markdown_editor.slint` +
`src/editor_view.rs` + `core/` into `examples/` (or a widget-gallery crate)
with a public-API shim for the four items above, plus SPDX headers,
rustfmt/clippy, a changelog entry, and Slint-test-driver versions of the
`shots/*.drive` scripts.

## 10. Round-5 (v109): correctness + performance pass

Caret/undo/perf fixes and CommonMark conceal polish, all verified by
`cargo test --workspace` (258 tests) and the `shots/*.drive` suite:

- **Drop onto a selection is one undo step.** New core ops
  `drop_replace` / `drop_replace_image` (`core/src/lib.rs`,
  `undo::keys::DROP_BASE`): replacing a selection by dropped text/image is
  recorded as a single undo entry; one Ctrl+Z restores the replaced text
  byte-exact (`shots/zz14-dropundo.drive`).
- **No more quadratic select-all+style.** `toggle_marker`'s multi-block
  loop no longer calls `ctx.refresh` per block; one refresh after the
  whole range. 5k-line doc select-all + bold + undo + redo now correct in
  ~3.8 s wall (debug) vs ~34 s before.
- **Caret no longer poisons the layout cache.** `cache_key` in
  `core/src/layout.rs` no longer includes the caret (conceal ranges are
  caret-independent), and table cell layouts are cached separately
  (`cell_cache` / `cell_layout`), so a 50k-line document loads and takes a
  keystroke in ~0.9 s total (release).
- **CommonMark conceal details:** code-span padding spaces are concealed
  per the strip-one-pair rule (all-space spans keep their spaces); ATX
  heading trailing whitespace is concealed (setext too); HTML blocks
  conceal only the tags, leaving text content visible; inline `<br>`
  emits a real line break in the display text; a blank line always breaks
  (even right after a `
`); a tab after a list marker is part of the
  prefix, not content; `<u>` underline and `<span style="color">` are now
  honored (`Style.underline`, `Style.color`) and painted by the view.

Known limits (documented, not bugs): a single ~5 MB line takes ~32 s to
load (~650 MB RSS, parley on one giant line � line-level virtualization
would fix it); a single 2000-row table costs ~2 s per keystroke in
release (cell re-measure dominates).

## 11. Round-6 (v110): caret-vs-markers, mouse, tables, images

All verified by `cargo test --workspace` (267 tests) and the
`shots/*.drive` suite (`shots/zz15-fix-*.drive` for the new cases):

- **Caret never lands inside structural zones.** New helpers in
  `core/src/ops.rs` (`line_prefix_zone_end`, `table_line_cells`,
  `line_fully_concealed`, `run_is_structural`, `prev_line_end`,
  `next_line_start`, `snap_edit_point`) make arrow/Home/End movement, typed
  insertions, backspace and delete skip concealed marker zones (heading
  `# `, list markers, task checkboxes, footnote labels, table pipes,
  fences, setext underlines) in both directions.
- **Toggle splits edge-touching selections** (`toggle_marker_range`): a
  selection that touches a construct's edge deletes that edge marker
  instead of inserting `****`; split markers reuse the construct's own
  delimiter. Ctrl+K inside/over an existing link retargets its URL.
- **Mouse:** double-click selects the bare word (leading punctuation
  trimmed too); triple-click selects the visual line; click-drag selects
  across blocks; clicking a task checkbox toggles it; clicking an image
  selects the whole construct and keeps the selection on release
  (`drag_fresh`), drag-to-move still works.
- **Tables stay rendered while editing:** cells are laid out individually
  (`synth_cell_block` + `cell_layout` cache), pipes/delimiter are always
  concealed, Enter on an empty last-row cell exits the table, typing after
  a table gets a separation newline, column-resize applies on release to
  the grabbed column, `\|` is deleted atomically, row/col delete buttons
  overlay the grid while the caret is inside. Images inside cells render
  as boxes, widen their column, grow their row, and are click/resize
  targets (`table_image_at` uses the same geometry as the paint pass).
- **Images:** the resize drag stores the exact construct range at press
  time (no rescan for `)` — URLs with `)` and reference-style images are
  safe), tracks both axes independently, and the size is stored as an
  `<img width height>` tag because CommonMark destinations cannot contain
  spaces (`=WxH` in a `![..](..)` URL stops parsing as an image).
  Reference-style images resolve via `parsed.link_urls`. Unloadable images
  render their alt text (md alt un-concealed in image color; `<img>` alt
  injected as glyphs).
- **Parse polish (6b):** backtick fences with backticks in the info string
  are not fences; HTML blocks conceal only real tag starts; entities stay
  literal inside code spans; link definitions after quote/list prefixes
  conceal correctly; ~140 named CSS colors work in `style="color:..."`.

Known limits (documented, not bugs): `*  *` parses as two nested list items
(CommonMark edge case). (The former table up/down limit was fixed in section 12.)

## 12. Round-7 (v111): interaction parity sweep

Audited every behavior reported across the session with drive probes
(`shots/zz16-*.drive`, `shots/zz16p-*.drive` from a sub-agent pass) and fixed
the remaining gaps. Verified working: scroll direction (wheel delta sign
matches stock Flickable), Shift inserts nothing, caret pixel-exact on long
wrapped lines (same parley metrics as paint), numbered-list Tab indent
restarts numbering at 1 per level, delete at a heading line end keeps the
`##`, image file drop inserts `![name](path)`, Enter context rules
(header split/exit, list continue/exit, table cell nav, fence exit,
paragraph break), Tab/Shift+Tab cell navigation (Tab in the last cell adds
a row), Ctrl+arrows word moves never land in concealed markers, Home/End
are visual-line, Ctrl+A+Ctrl+B+undo, paste of multi-paragraph Markdown and
soft-break single newlines, footnote-ref click jump, Ctrl+Shift+K/D line
ops, context menus on tables (~29 items) and images (Remove image).

New this round:

- **Up/down arrows inside tables** move by visual line within a wrapped
  cell first, then to the same column of the neighbouring row at the same
  in-cell x (`editor_view::table_vertical`); the generic move handles the
  table's edges. (Fixes the documented T2 limit — removed from §11.)
- **Ctrl+K with a collapsed caret** links the word under the caret
  (double-click word semantics) instead of inserting an empty skeleton;
  skeleton only when no word is under the caret.
- **Auto-pair for emphasis chars**: `*`/`_`/`~` pair as themselves with
  overtype, but only after whitespace/start/another opener and never
  mid-word or right after the same char — so `**bold**` types cleanly and
  renders bold, `abc*def` keeps a literal star. Backspace over the empty
  pair deletes both; code blocks/spans still excluded.

## 13. Round-8 (v112): spellcheck wiring + caret/table polish

- **System spellcheck (Windows).** `src/spell.rs` (cfg(windows)) wraps the
  WinRT `Windows.Globalization` spellchecker via the `windows` crate (0.62,
  entire dependency closure already in the project-local offline registry
  cache — build stays offline). Activation tries `RoGetActivationFactory`,
  then reg-free `DllGetActivationFactory` from `MsSpellCheckingFacility.dll`
  (for stripped installs with an empty COM registry). The view recomputes
  misspelled byte ranges in `reproject()` only when the doc version changes
  (concealed/code/image ranges skipped), paints them as red zigzag
  "squiggle" decos, and the context menu offers "Replace with …" suggestions
  + session "Ignore word". Degrades gracefully (no squiggles) where the
  checker is unavailable. Drive: `spell` / `spellsuggest` / `spellfake`.
- **Caret rests at empty marker lines.** `line_fully_concealed` no longer
  treats a line whose whole content is a prefix marker (`> `, `- `, `# `)
  as caret-less — the content start is a valid position, so Enter in a
  quote then typing lands on the new quote line.
- **Shift+Tab in a table's first cell exits the table** (caret to the
  previous block's end; Tab in the last cell still appends a row).

Verified: 272 unit tests; drive suite re-run; squiggle paint verified via
injected ranges (`shots/zz17-squiggle.png`); quote-Enter and table-exit
probes (`shots/zz17-q2.drive`, `zz17-tabexit.drive`).

## 14. Round-9 (v113/v114): persistent user dictionary + table-exit fix

- **"Add to dictionary" persists across launches.** The ctx-menu entry on a
  misspelled word (was "Ignore word", session-only) is now "Add to
  dictionary": the word lands in `Controller::spell_ignored`, is written to
  `bench.conf` as `spell-ignore = word1,word2,...` on window close
  (`save_bench_conf`) and restored on launch (`load_bench_conf`), capped at
  500 entries, deduped, comma-free. Drive hooks: `spellignored` /
  `spellignoreword <word>`; conf parse/format round-trip is unit-tested in
  `app_wiring.rs`.
- **Shift+Tab out of a table no longer lands inside the table.** With a
  blank separator line above the table, `table_move_cell` used
  `blocks[bi-1].range.end`, which equals the table block's start — the
  caret then rendered inside the first cell. It now walks back over blank
  blocks and clamps the target strictly before the table start (unit test
  updated; the old expectation encoded the bug).

Verified: `cargo test --workspace` all green; drive probes
`shots/zz18s.drive` (dictionary add/dedupe), `shots/zz17v-tablexit.drive`
(caret on the blank line above the table, table block inactive).

Round-18 audit fixes (sub-agent render/edit/perf passes, `shots/zz18*`):

- **Quote depth drops render at the right level.** pulldown lazily continues
  a paragraph across a quote-depth drop (`> > > c\n> d` becomes ONE block
  with 3 quote containers), so `> d` rendered at depth 3. `parse::finish` now
  splits such blocks at every line whose own `>` count differs from the
  block's depth (lazy zero-`>` lines stay), each part getting its own
  container depth (guarded to blocks that fully own their source range, so
  degenerate fuzz blocks are untouched — the 2000-seed fuzz hunt stays green).
- **Hard-break bytes are structural.** The two+ trailing spaces (or `\`
  before the newline) of a prose line are now concealed and `run_is_structural`:
  typing/Enter inside the zone snaps BEFORE it (`paraX  \n`, break intact),
  Backspace skips without deleting, Enter doesn't orphan the spaces onto
  their own line. Blank lines of spaces stay editable.
- **Callout tag is structural even when merged with the quote prefix.**
  `run_is_structural` now tests overlap with the `[!TAG]` range (the merged
  `> [!NOTE]` conceal run starts before the tag, so containment failed) —
  typing inside `[!NOTE]` lands after the tag.
- **Source-order block neighbors.** Footnote defs are moved to the end of the
  block vector; `prev_line_end`/`next_line_start` now find neighbors by source
  range, so Left at a footnote def's content start no longer jumps to the
  document end.
- **Delete at a setext title's end is a no-op** (never merges the `====`
  underline into the title). **Left from a first fence line clamps to the
  first content position** instead of resting inside the concealed fence.
- Perf audit: 225 KB / 6000-line docs load < 0.8 s with ~15–36 ms keystrokes
  and deep scroll works; only the pathological 4 MB single-line doc is slow
  (~30 s load, ~20 s/keystroke — parley shapes the whole line per edit;
  documented limit).

Non-bugs confirmed during triage (web-editor standard behavior, kept):
Delete at a line end merging the next line's marker away (ProseMirror join),
Backspace at a construct's content start un-formatting it (heading →
paragraph, list → paragraph, quote → unquote, indented code → outdent),
`\` rendering as one backslash (fixture had four).

## 15. Round-10 (v115): loose-list spacing

- **Loose vs tight lists now render differently** (CommonMark/GFM): pulldown
  wraps a list item's content in `Paragraph` events only when the list is
  loose (blank lines between items), so `parse::start_block` now sets a new
  `loose` flag on `BlockKind::ListItem` when it absorbs such a paragraph, and
  `layout::block_spacing` (now taking `&Block`) gives loose items
  paragraph-like bottom spacing `(u*0.15, u*0.55)` vs `(u*0.15, u*0.15)`.
  Verified: `- a\n\n- b\n\n- c\n` steps 32.2px vs tight 24.6px; Enter inside
  a loose item keeps the blank separators and the following items loose.
  Unit test `loose_list_items_flagged_and_spaced`.

## 16. Round-11 (v116): giant-block paint windowing

- `layout::paint_runs_styled` takes an optional block-relative y window
  (lines are y-ordered, so the scan skips/breaks early); `paint_block`
  receives it from `reproject` only when a block is taller than ~10
  viewports, and filters image boxes by the same window. A 4 MB single-line
  document (one block, ~31k wrapped lines) previously turned every line into
  a paint run; now only the visible window is painted. Measured (release
  drive): 4 MB single-line load+keystroke ~2.2 s total, 1 MB ~0.8 s; normal
  225 KB multi-paragraph docs unchanged (<0.8 s load, 15–36 ms keystrokes).
  The earlier "~30 s" figure was a debug-build artifact.
- Verified implicitly by the full drive suite (blocks output for normal docs
  is unchanged — the window only engages for >10-viewport blocks).
