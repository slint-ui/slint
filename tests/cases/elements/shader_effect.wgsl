// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

struct Uniforms {
    tint: vec4<f32>,
    time: f32,
    center: vec2<f32>,
    enabled: f32,
    source_rect: vec4<f32>,
}

@group(0) @binding(0) var<uniform> u: Uniforms;
@group(0) @binding(1) var source: texture_2d<f32>;
@group(0) @binding(2) var source_sampler: sampler;

@fragment
fn main(@location(0) uv: vec2<f32>, @location(1) pos: vec2<f32>) -> @location(0) vec4<f32> {
    let wave = sin(distance(pos, u.center) / 4.0 - u.time / 100.0) * 0.01 * u.enabled;
    let source_uv = (pos - u.source_rect.xy) / u.source_rect.zw;
    return textureSample(source, source_sampler, source_uv + vec2(wave)) * u.tint;
}
