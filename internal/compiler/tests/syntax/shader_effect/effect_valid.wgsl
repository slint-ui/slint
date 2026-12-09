// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

// A helper, the textures by name, and properties of each type.
fn tinted(color: vec4<f32>) -> vec4<f32> {
    return color * tint * select(0.5, 1.0, on);
}

fn effect(pos: vec2<f32>, uv: vec2<f32>) -> vec4<f32> {
    let wave = sin(time * 0.001 + length(pos - center) / amplitude) * fraction;
    let base = sample_element(content, pos + vec2(wave));
    return tinted(base + sample_texture(mask, uv) * (pos.x / width));
}
