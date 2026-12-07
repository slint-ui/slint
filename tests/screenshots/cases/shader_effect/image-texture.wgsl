// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

fn effect(uv: vec2<f32>, pos: vec2<f32>) -> vec4<f32> {
    if (pos.y < 16.0) {
        // Each texel of the 4×2 image as an 8×8 block, with the colors not premultiplied.
        let color = load(texels, vec2<i32>(pos / 8.0));
        return vec4(color.rgb * color.a, color.a);
    }
    // Green where a level beyond the image's only one reads that level.
    let clamped = sample_texture_at_level(texels, uv, 5.0);
    let level0 = sample_texture(texels, uv);
    if (all(abs(clamped - level0) < vec4(0.001))) {
        return vec4(0.0, 1.0, 0.0, 1.0);
    }
    return vec4(1.0, 0.0, 0.0, 1.0);
}
