// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

use cfg_aliases::cfg_aliases;

fn main() {
    // Setup cfg aliases
    cfg_aliases! {
       // Ganesh, Skia's older GPU backend, which rust-skia has no WebAssembly build of.
       skia_ganesh: { not(target_family = "wasm") },
       skia_backend_opengl: { all(skia_ganesh, any(feature = "opengl", not(any(target_vendor = "apple", target_family = "windows", target_arch = "wasm32")))) },
       skia_opengl_surface: { all(skia_ganesh, any(not(target_vendor = "apple"), target_os = "macos")) },
       // Ganesh on the native graphics API underneath wgpu.
       skia_backend_wgpu: { all(skia_ganesh, any(feature = "wgpu-30", feature = "wgpu-31")) },
       skia_ganesh_wgpu_30: { all(skia_ganesh, feature = "wgpu-30") },
       skia_ganesh_wgpu_31: { all(skia_ganesh, feature = "wgpu-31") },
       skia_backend_software: { not(target_os = "android") },
       skia_backend_softbuffer: { all(skia_backend_software, feature = "softbuffer") },
       // Targets where wgpu and Skia both have their Vulkan backend compiled in.
       // This only happens if wgpu has been enabled, and, on windows an mac only, the "vulkan"
       // feature is enabled. On linux and other non-macos unixes, skia_wgpu_vulkan is true by
       // default, and enabling "vulkan" feature would only serve to have it prioritized over
       // opengl at runtime.
       skia_wgpu_vulkan: { all(skia_backend_wgpu, any(all(target_family = "unix", not(target_vendor = "apple")), all(any(target_vendor = "apple", target_family = "windows"), feature = "vulkan"))) },
       skia_graphite: { all(feature = "wgpu-31", any(slint_unstable_skia_graphite, target_family = "wasm")) },
       skia_windowed: { any(skia_backend_wgpu, skia_backend_opengl, skia_backend_softbuffer, skia_graphite) },
    }

    println!("cargo:rustc-check-cfg=cfg(slint_nightly_test)");
    println!("cargo:rustc-check-cfg=cfg(slint_unstable_skia_graphite)");
}
