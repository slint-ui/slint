// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

struct Uniforms {
    margin_color: vec4<f32>,
    split: f32,
    overlay_rect: vec4<f32>,
}

@group(0) @binding(0) var<uniform> u: Uniforms;
@group(0) @binding(1) var source: texture_2d<f32>;
@group(0) @binding(3) var overlay: texture_2d<f32>;
@group(0) @binding(2) var linear: sampler;

@fragment
fn main(@location(1) pos: vec2<f32>) -> @location(0) vec4<f32> {
    // The source has the size of the element, but sits elsewhere.
    let color = textureSample(source, linear, pos / vec2(48.0, 36.0));
    let overlay_uv = (pos - u.overlay_rect.xy) / u.overlay_rect.zw;
    let in_overlay = all(overlay_uv >= vec2(0.0)) && all(overlay_uv < vec2(1.0));
    let top = textureSample(overlay, linear, overlay_uv) * select(0.0, 1.0, in_overlay);
    if (pos.x < 0.0 || pos.y < 0.0 || pos.x >= 48.0 || pos.y >= 36.0) {
        return vec4(u.margin_color.rgb * u.margin_color.a, u.margin_color.a);
    }
    var base = color;
    if (pos.x < u.split) {
        base = vec4(color.a - color.rgb, color.a);
    }
    return top + base * (1.0 - top.a);
}
