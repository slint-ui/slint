# Upstream PR manifest — markdown_editor as a strict addition to Slint

Answers: "would this codebase be fit for a PR directly into the upstream
`screscent/slint` repo? If not, what would it take?" — Yes, with four small
public-API additions to the `slint` facade (listed below). Everything else
is ordinary code that drops into `examples/` + a new internal crate.

## Proposed upstream layout

```
slint/
├── internal/core/…                     (unchanged)
├── internal/common/…                   (unchanged)
├── crates/slint/…                      +4 public re-exports (below)
├── examples/markdown_editor/
│   ├── Cargo.toml                      slint only (+ pulldown-cmark, parley, ropey…)
│   ├── build.rs                        slint-build, edition 1.19
│   ├── ui/markdown_editor.slint         ← this repo's ui/widgets/markdown_editor.slint (verbatim)
│   ├── src/main.rs                     ← thin host: window + app wiring (~200 lines)
│   └── src/editor_view.rs              ← this repo's src/editor_view.rs (verbatim)
└── internal/markdown/                  ← this repo's core/ (Slint-free; rename crate `i-slint-markdown`)
```

This repo maps 1:1 onto that layout:

| this repo | upstream |
|---|---|
| `ui/widgets/markdown_editor.slint` | `examples/markdown_editor/ui/markdown_editor.slint` (verbatim — pure Slint language, no private API) |
| `src/editor_view.rs` | `examples/markdown_editor/src/editor_view.rs` (verbatim, minus the 3 private imports listed below) |
| `core/` | `internal/markdown/` (crate `i-slint-markdown`; deps: pulldown-cmark 0.13, parley 0.12, ropey, unicode-segmentation) |
| `src/app_wiring.rs` (host parts) | `examples/markdown_editor/src/main.rs` |
| `src/headless.rs`, `src/bin/*`, `shots/`, `docs/` | NOT part of the PR (bench harness) |

## Verified facts (checked against slint 1.19.1 sources in toolchain/cargo/registry)

- The widget `.slint` uses only public language features; it compiles and
  previews standalone (`slint-viewer ui/widgets/markdown_editor.slint`).
- `core/` depends on **no Slint crate** (Cargo.toml: pulldown-cmark, parley,
  ropey, unicode-segmentation, png only) — its unit tests run without Slint.
- `src/editor_view.rs` uses `slint::private_unstable_api::re_exports::{Coord,
  EventResult, KeyEvent}` (src/editor_view.rs:15).
- `src/app_wiring.rs` additionally uses
  `WindowInner::from_pub(window).context().platform().clipboard_text(…)` and
  `i_slint_common::sharedfontique::create_collection(true)`.

## Bug found in slint 1.19.1 while testing (candidate upstream issue)

- `i-slint-renderer-software-1.19.1/draw_functions.rs:1572-1574`: the
  `PremultipliedRgbaColor::blend` for texture lines computes
  `(self.red as u16 * a / 255) as u8 + color.red` — the final `as u8 + …` is a
  **u8 addition that overflows** when a semi-transparent source pixel blends
  over a bright destination (e.g. alpha=127 red over white: 204+255 > 255).
  Debug builds panic ("attempt to add with overflow"); release wraps and
  clips wrongly. Repro: render any `Image` whose PNG has an alpha<255 pixel
  through the software renderer (headless `MinimalSoftwareWindow`); opaque
  pixels are fine. GPU backends (femtovg/skia) are unaffected. Minimal repro
  in this repo: `target/debug/drive --script shots/zz9-l1.drive` (data-URI
  1x1 PNG with alpha 0x7f).

## The four public-API additions the PR needs in `crates/slint/src/lib.rs`

1. `pub use i_slint_core::Coord;` (currently only in `private_unstable_api`,
   private_unstable_api.rs:240) — or switch the widget's `len()` helper to
   the public `slint::LogicalLength`.
2. `pub use i_slint_core::items::{KeyEvent, KeyEventResult};` at the facade
   root (currently only in `private_unstable_api`, line 209) — the
   `key-pressed(event: KeyEvent) -> EventResult` callback types.
3. `Window::clipboard_text() -> Option<String>` / `Window::set_clipboard_text(&str)`
   on the public `slint::Window` API, backed by the platform clipboard
   (today: `WindowInner::from_pub(w).context().platform().clipboard_text(…)`).
4. A public way to obtain the renderer's font collection for parley —
   e.g. `slint::Window::font_context()` or accepting a `parley::FontContext`
   on a public widget-adjacent API (today:
   `i_slint_common::sharedfontique::create_collection(true)` in the host).
   Without this, caret/hit metrics drift from painted glyphs on long lines.

With those four, `editor_view.rs` + `markdown_editor.slint` + `core/` compile
against public `slint` only, and the example host is ~200 lines.

## What the PR deliberately does NOT include

Bench-only harness (`src/headless.rs`, `src/bin/{drive,screenshot,pixprobe}.rs`,
`shots/`, rfd file dialogs, arboard clipboard images, theme.conf loading) —
those stay in this repo; the example uses std dialogs or none. Math,
remote image fetch, print, spellcheck remain documented non-goals
(docs/plan.md §8).
