// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: MIT

// Snaps the content to a grid of square cells.

fn effect(pos: vec2<f32>) -> vec4<f32> {
    let cell = max(cell_size, 1.0);
    let center = (floor(pos / cell) + 0.5) * cell;
    let color = sample_element(content, clamp(center, vec2(0.0), vec2(width, height)));
    // A faint gap between the cells.
    let inner = abs(pos - center) < vec2(cell * 0.5 - 0.6);
    let gap = select(0.75, 1.0, all(inner) || cell < 3.0);
    return color * gap;
}
