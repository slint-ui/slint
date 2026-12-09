<!-- Copyright © SixtyFPS GmbH <info@slint.dev> ; SPDX-License-Identifier: MIT -->

# Shader Effects

This demo runs nine WGSL fragment shaders with the experimental `ShaderEffect` element, which samples ordinary Slint elements:

- a ripple that follows the pointer
- a glow beyond the element's bounds
- pixelation
- a transition between two elements
- a CRT screen
- a magnifier over an element that keeps rendering
- a plasma that samples nothing
- snow in three layers, at a cost that doesn't grow with the number of flakes
- a glass bar that blurs and bends the page behind it

Each shader reads its uniforms from Slint properties, so animations and the intensity slider drive them.

The shaders live in [`shaders/`](./shaders), and the demo loads them with `@shader-url`.
The [`slint-project.json`](./slint-project.json) enables the `shader-effects` experimental feature.

`ShaderEffect` needs a wgpu-based renderer, so the demo uses FemtoVG on wgpu.

## Run It

To run the demo on your desktop, use:

```bash
cargo run -p shader-effects
```

## Build for the Web

To build the demo for the web, follow these steps:

1. Uncomment the `#wasm#` lines in [`Cargo.toml`](./Cargo.toml).
2. Build the module and serve this directory:

   ```bash
   cargo build --release --target wasm32-unknown-unknown --lib -p shader-effects
   wasm-bindgen --target web --out-dir pkg ../../target/wasm32-unknown-unknown/release/shader_effects.wasm
   python3 -m http.server
   ```

The browser runs the shaders through WebGPU, or through WebGL 2 where WebGPU isn't available.
The page lays out the cards in one, two, or three columns, depending on the width of your screen.
