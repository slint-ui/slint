// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: MIT

// Burns one texture away along a noise pattern, with a glowing edge, to reveal another.

fn hash(p: vec2<f32>) -> f32 {
    return fract(sin(dot(p, vec2(127.1, 311.7))) * 43758.5453);
}

fn noise(p: vec2<f32>) -> f32 {
    let i = floor(p);
    let f = fract(p);
    let s = f * f * (3.0 - 2.0 * f);
    let a = hash(i);
    let b = hash(i + vec2(1.0, 0.0));
    let c = hash(i + vec2(0.0, 1.0));
    let d = hash(i + vec2(1.0, 1.0));
    return mix(mix(a, b, s.x), mix(c, d, s.x), s.y);
}

fn effect(uv: vec2<f32>, pos: vec2<f32>) -> vec4<f32> {
    let from_color = sample_texture(before, uv);
    let to_color = sample_texture(after, uv);
    let n = noise(pos / 18.0) * 0.65 + noise(pos / 5.0) * 0.35;
    let threshold = progress * (1.0 + edge_width * 2.0) - edge_width;
    let revealed = 1.0 - smoothstep(threshold - 0.01, threshold + 0.01, n);
    let edge = 1.0 - smoothstep(0.0, edge_width, abs(n - threshold));
    let color = mix(from_color, to_color, revealed);
    return mix(color, vec4(edge_color.rgb, 1.0) * color.a, edge);
}
