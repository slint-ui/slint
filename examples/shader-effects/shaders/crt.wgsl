// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: MIT

// An old CRT screen: curved glass, scanlines, a vignette, and some flicker.

fn effect(uv: vec2<f32>, pos: vec2<f32>) -> vec4<f32> {
    // Bulge the picture out from the center.
    let centered = uv * 2.0 - 1.0;
    let curved = centered * (1.0 + dot(centered, centered) * 0.08 * intensity);
    let color = sample_texture(content, curved * 0.5 + 0.5);
    let scanline = 0.82 + 0.18 * sin(pos.y * 3.14159 * 0.8 + time * 0.01);
    let vignette = 1.0 - dot(centered, centered) * 0.35 * intensity;
    let flicker = 0.97 + 0.03 * sin(time * 0.05);
    let tint = vec3(0.9, 1.05, 0.95);
    let rgb = color.rgb * tint * mix(1.0, scanline, intensity) * vignette * flicker;
    return vec4(rgb, color.a);
}
