# AGENTS.md — Slint-markdown

This file applies to this folder and everything under it.

## What this repository is

A standalone, self-contained **test bench for developing a native Markdown
editor (WYSIWYG) in Rust + Slint** — no WebView, no browser engine, no
Electron. It shares nothing with any other project and installs nothing
system-wide. Read, in this order:

1. `README.md` — what the bench app is, layout, build/run instructions
2. `docs/plan.md` — the architectural decisions (source-first model,
   core/view/input layering, rendering strategy, testing strategy)
3. `docs/porting-sources.md` — which external implementations to port the
   algorithmics from, and what must be rebuilt for Slint

## Environment

- Windows x64, **Git Bash** as the shell (`/c/...` paths in commands).
- Everything stays inside this folder. Never install software system-wide,
  never write outside it.

## How the toolchain works (important)

The toolchain is **portable and lives inside this repo** under `toolchain/`:

- `toolchain/rustup/` is `RUSTUP_HOME` (rustup + the stable toolchain,
  currently Rust 1.100.1, host `x86_64-pc-windows-msvc`).
- `toolchain/cargo/` is `CARGO_HOME` (cargo, the rustup proxies, the installed
  `slint-viewer.exe`, and the crate registry cache — the folder is
  self-contained once populated).
- `build.sh` exports `RUSTUP_HOME`/`CARGO_HOME`/`PATH` for you. **Always go
  through `build.sh`** (or replicate those three exports) — never use a
  system-wide cargo/rustc, there may not be one.
- The MSVC linker (`link.exe`) is located automatically by the `cc` crate
  from Visual Studio 2022 Build Tools. On a machine without MSVC, either
  install the C++ build tools or switch the host to `x86_64-pc-windows-gnu`
  and provide a mingw-w64 `gcc` (see `rust-toolchain.toml`).
- **Slint has no separate binary toolchain**: the `.slint` compiler is the
  `i-slint-compiler` crate, pulled in by `slint`/`slint-build` and run at
  build time by `build.rs`. `slint` resolves to **1.19.1** (see `Cargo.lock`).
  The standalone previewer is installed at
  `toolchain/cargo/bin/slint-viewer.exe` — use it to preview any `.slint`
  file: `toolchain/cargo/bin/slint-viewer.exe ui/app.slint`.
- `toolchain/` and `target/` are gitignored: `target/` is build output (safe
  to delete), `toolchain/` is re-created by `build.sh` on a fresh clone
  (needs network once for rustup + crates).

## How to build / run / test

From Git Bash:

```bash
cd /c/LocalStorage/Slint-markdown
bash build.sh          # cargo build   (first run installs the toolchain)
bash build.sh run      # cargo run     — opens the bench window
bash build.sh check    # cargo check
bash build.sh test     # cargo test    — core logic tests live here
```

## Working rules

- Keep dependencies minimal: the bench's only runtime dependency is `slint`.
  Add a crate only when the work needs it, and record why in `docs/plan.md`.
- Architecture is **source-first**: the Markdown source string is the single
  source of truth; the styled view is a projection; all editing ops are pure
  `(source, selection, op) -> (source, selection)` functions in a Slint-free
  core, unit-tested with `cargo test`. See `docs/plan.md` before changing
  direction.
- UI lives in `.slint` files under `ui/`; Rust glue in `src/`. Keep the UI
  small — this is a bench, not a product.
- Git: the repo root is this folder. `target/` and `toolchain/` are ignored;
  commit source, docs, `Cargo.toml`/`Cargo.lock`.
