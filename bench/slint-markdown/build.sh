#!/usr/bin/env bash
# build.sh — build (default) or run the Slint Markdown bench using ONLY the
# project-local portable toolchain under toolchain/. Nothing system-wide.
#
#   bash build.sh          # cargo build
#   bash build.sh run      # cargo run
#   bash build.sh check    # cargo check
#
# If toolchain/ is empty (fresh clone / moved folder), a portable Rust is
# installed into it first via rustup-init with project-local RUSTUP_HOME and
# CARGO_HOME.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
export RUSTUP_HOME="$ROOT/toolchain/rustup"
export CARGO_HOME="$ROOT/toolchain/cargo"
export PATH="$CARGO_HOME/bin:$PATH"

if ! command -v cargo >/dev/null 2>&1; then
    echo "== installing portable Rust into $ROOT/toolchain =="
    curl -sSfL -o /tmp/rustup-init.exe \
        https://static.rust-lang.org/rustup/dist/x86_64-pc-windows-msvc/rustup-init.exe
    /tmp/rustup-init.exe --default-toolchain stable --profile minimal -y
    rm -f /tmp/rustup-init.exe
fi

cd "$ROOT"
case "${1:-build}" in
    run)   cargo run ;;
    check) cargo check --workspace ;;
    test)  cargo test --workspace ;;
    # headless golden screenshot of the bench window: bash build.sh shot out.png [script]
    shot)  cargo run --quiet --bin screenshot -- "${2:-shots/shot.png}" ${3:+--script "$3"} ;;
    # scripted interaction driver (types/keys/clicks through the real UI handlers)
    drive) cargo run --quiet --bin drive -- ${2:+--script "$2"} ;;
    *)     cargo build ;;
esac
