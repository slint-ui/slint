// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

struct Uniforms {
    time: f32,
    amplitude: f32,
    tint: vec4<f32>,
    on: f32,
    center: vec2<f32>,
    width: f32,
    fraction: f32,
    source_rect: vec4<f32>,
}

@group(0) @binding(0) var<uniform> u: Uniforms;
@group(0) @binding(1) var source: texture_2d<f32>;
@group(0) @binding(3) var source_sampler: sampler;
@group(0) @binding(2) var mask: texture_2d<f32>;

@fragment
fn effect(@location(0) uv: vec2<f32>, @location(1) pos: vec2<f32>) -> @location(0) vec4<f32> {
    let offset = sin(pos.y / 10.0 + u.time / 300.0) * u.amplitude / u.width;
    let source_uv = (pos - u.source_rect.xy) / u.source_rect.zw;
    let coverage = textureSample(mask, source_sampler, uv).a;
    return textureSample(source, source_sampler, source_uv + vec2(offset, 0.0)) * u.tint * u.on * coverage;
}
