# Sources of inspiration for porting the algorithmics

This document lists where the Markdown-editor algorithmics can come from,
split into **what can be ported/reused as-is** (framework-independent) and
**what must be adapted or rebuilt for Slint** (framework-bound). It is
self-contained; the architecture these plug into is in
[plan.md](plan.md). Rule of thumb: *pure logic over text and offsets → port
into `core`; anything touching pixels, caret, IME, clipboard or the DOM →
rebuild against Slint primitives.*

## A. Port / reuse as-is — framework-independent algorithmics

| Source | What it provides | How we use it | Notes |
|---|---|---|---|
| [pulldown-cmark](https://github.com/pulldown-cmark/pulldown-cmark) (`into_offset_iter()`) | CommonMark+GFM parser; each event carries its **source byte range** | Core parsing + the source↔layout offset map that WYSIWYG caret placement needs | MIT/Apache-2.0; already the parser of choice |
| [parley](https://github.com/linebender/parley) (linebender) | Pure-Rust rich-text layout: shaping, line breaking, hit-testing, styled runs | Inline layout inside a block; **same engine Slint uses internally**, so its metrics match what Slint paints | Used by Slint, Dioxus Native, Bevy, Xilem |
| [cosmic-text](https://github.com/pop-os/cosmic-text) (pop-os) | Alternative pure-Rust text engine: `Buffer::set_rich_text([...runs])`, layout + cursor hit-testing | Fallback/secondary layout engine | Used by iced and Zed |
| [ropey](https://github.com/cessen/ropey) | Rope data structure for large text with cheap edits | Document storage in `core` | MIT; what rusk uses |
| [gantoho/rusk](https://github.com/gantoho/rusk) — its `core` crate | **Source-first** WYSIWYG core: ropey buffer + pulldown-cmark source ranges; markers rendered zero-width and *revealed only when the caret enters the construct*; structure-aware Enter (lists/quotes/tables/fences); coalescing transactional undo; source mode preserving the byte cursor | Primary inspiration for our `core`: conceal/reveal rules + source-first projection + undo | Core/app crates were split apart (Nov 2026); check its license before lifting code |
| [iocast/markdown-editor-core](https://github.com/iocast/markdown-editor-core) | Explicitly **UI-independent** editor core: document model, Markdown import/export, layout+pagination, editing, selection, undo, source mode, tables. Integration contract: feed `Input`s to `EditorCore::update`, execute `Effect`s, replay `content_scene` draw `Op`s; exhaustive enums so each UI must handle every op | Structural inspiration for the core↔view boundary (the `Input`/`Effect`/`Op` contract) | It is model-first ("Word-style"), not source-first — adopt its *API shape*, not its model choice. Powers `iced-markdown-editor` and `frust-markdown-editor` |
| [MarkSeek/MarkSeek-R](https://github.com/MarkSeek/MarkSeek-R) — its `core/` crate | Zero-iced-dependency document model: flat `Vec<Block>` + `depth`; undo as reversible `Op`s in `Transaction`s; markdown round-trip tests kept green | Inspiration for the block model and undo design | Its README said "License: to be added" at time of writing — **do not lift code until licensed** |
| [bearingsoftware/simple-markdown-editor](https://github.com/bearingsoftware/simple-markdown-editor) (`mdedit-offsets`, `mdedit-markers`) | Headless document core with distinct typed coordinate spaces (byte offsets vs display positions) and a marker model; renderer deliberately not built yet | Inspiration for offset-type discipline in `core` | MIT-style per its README |
| [prosemirror-rs](https://github.com/Xiphoseer/prosemirror-rs) | Rust re-implementation of ProseMirror's **model/transform/steps** API (runtime schemas, steps) | Proof that the web's model layer is portable to Rust | Do **not** port `@prosemirror/view` — the DOM editing surface is exactly the part that doesn't transfer |
| [textloom](https://github.com/Cameron-Lyons/textloom), [cosmic-ext-nib](https://github.com/Magnetar-OS/cosmic-ext-nib) | Editable rich-text *cores* (style patches; invertible document steps; Markdown/MDC/MDX/HTML in-out) | Reference for editing semantics (style spans, invertible edits) | Their widget/adapter layers are egui/iced-bound — core ideas only |

## B. Behavior / UX reference only — do not port code

- Web editors (the mature WYSIWYG implementations, all DOM-bound):
  **TipTap, ProseMirror, Milkdown, BlockNote, Slate, Lexical, Editor.js**,
  gravity-ui/markdown-editor, haiwen/sea-markdown-editor. Reference for
  commands, keymaps, table/undo behavior.
- [OverType](https://github.com/panphora/overtype) — the *transparent
  textarea over a styled render* trick; this is the pattern our Slint input
  layer follows (transparent `TextEdit` over the styled projection).
- Native WYSIWYG apps for UX reference: Typora, MarkText, Obsidian;
  native non-webview precedents: Velotype & Markion (GPUI), mdoxide / Ferrite /
  md-viewer (egui), MarkSeek-R (iced). SoloMD (Tauri) is the webview-based
  contrast case this project deliberately avoids.

## C. Must be adapted / rebuilt for Slint — nothing to port

Slint 1.19 (pinned here) has **no editable rich text** (`StyledText` is
render-only; `TextInput`/`TextEdit` are plain text) and its low-level
renderer API is sealed. Therefore:

1. **Rendering** — project blocks into Slint items ourselves: inactive
   blocks as `StyledText`; the active block's inline runs laid out with parley
   and painted as per-run `Text` items at computed x-offsets.
2. **Input layer** — caret hit-testing, selection painting, keyboard map,
   IME, clipboard: built by us, using a transparent plain-text field overlaid
   on the styled projection of the active block so the platform input stack
   (keys, IME, clipboard) is inherited for free.
3. **Edit routing** — every toolbar/key action is a pure `core` function
   `(source, selection, op) -> (source, selection)`, wired into the UI through
   Slint callbacks; the view never mutates the document directly.
4. **Performance** — per-keystroke block-memoized re-parse + re-render under
   a hard size cap; block virtualization for large documents.
5. **Widgets** — formatting toolbar, in-place table-edit grid, etc., built in
   `.slint`.
6. **Platform specifics** — desktop Windows first; clipboard/IME on Android
   later would need JNI glue.

## D. Decision rule for future work

- Pure logic over text/offsets/selection → goes into `core`, ported or
  inspired from section A, unit-tested headless.
- Anything that paints, places a caret, handles IME/clipboard, or talks to a
  DOM → belongs to the Slint view/input layer (section C), built fresh.
- Before lifting actual code from any source, verify its license (section A
  notes which ones are confirmed vs. pending).
