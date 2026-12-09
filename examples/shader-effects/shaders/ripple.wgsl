// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: MIT

// Rings of waves that spread from `center` and refract the content.

fn effect(pos: vec2<f32>) -> vec4<f32> {
    let delta = pos - center;
    let dist = length(delta);
    let wave = sin(dist * 0.12 - time * 0.006) * exp(-dist * 0.008) * intensity;
    let direction = delta / max(dist, 0.001);
    let refracted = clamp(pos + direction * wave * 6.0, vec2(0.0), vec2(width, height));
    let color = sample_element(content, refracted);
    // Brighten the crests and darken the troughs.
    return vec4(color.rgb * (1.0 + wave * 0.15), color.a);
}
