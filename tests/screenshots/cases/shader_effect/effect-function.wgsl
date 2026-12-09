// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

fn inside(pos: vec2<f32>) -> bool {
    return all(pos >= vec2(0.0)) && all(pos < vec2(width, height));
}

fn effect(pos: vec2<f32>) -> vec4<f32> {
    if (!inside(pos)) {
        return vec4(margin_color.rgb * margin_color.a, margin_color.a);
    }
    // The source has the size of the element, but sits elsewhere.
    let color = sample_texture(source, pos / vec2(width, height));
    let top = sample_element(content, pos);
    var base = color;
    if (pos.x < split) {
        base = vec4(color.a - color.rgb, color.a);
    }
    return top + base * (1.0 - top.a);
}
