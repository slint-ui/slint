// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: MIT

// A round lens that magnifies an element under it, which keeps rendering where it is.

fn effect(pos: vec2<f32>) -> vec4<f32> {
    let delta = pos - center;
    let dist = length(delta) / radius;
    // Magnify most in the middle, like a convex lens.
    let bulge = mix(1.0 / zoom, 1.0, dist * dist);
    let color = sample_element(page, center + delta * bulge);

    let lens = 1.0 - smoothstep(0.97, 1.0, dist);
    let rim = smoothstep(0.88, 0.97, dist) * lens;
    let shadow = (1.0 - smoothstep(1.0, 1.15, dist)) * (1.0 - lens) * 0.35;
    let glass = mix(color, vec4(0.9, 0.95, 1.0, 1.0), rim * 0.7);
    return glass * lens + vec4(0.0, 0.0, 0.0, shadow);
}
