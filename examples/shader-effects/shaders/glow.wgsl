// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: MIT

// A pulsing halo around the content, drawn into the `extend` margins.

const SAMPLES: i32 = 24;

fn effect(pos: vec2<f32>) -> vec4<f32> {
    let color = sample_element(content, pos);
    var halo = 0.0;
    for (var i = 0; i < SAMPLES; i++) {
        let angle = f32(i) * 6.2831853 / f32(SAMPLES);
        let direction = vec2(cos(angle), sin(angle));
        halo += sample_element(content, pos + direction * 8.0).a;
        halo += sample_element(content, pos + direction * 18.0).a * 0.6;
        halo += sample_element(content, pos + direction * 30.0).a * 0.3;
    }
    let pulse = 0.75 + 0.25 * sin(time * 0.004);
    let strength = clamp(halo / f32(SAMPLES) * 0.9 * pulse * intensity, 0.0, 1.0);
    let glow = vec4(glow_color.rgb, 1.0) * strength;
    // The content stays on top of its glow.
    return color + glow * (1.0 - color.a);
}
