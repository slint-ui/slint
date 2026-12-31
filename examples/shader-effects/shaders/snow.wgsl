// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: MIT

// Snow in three layers, drawn over the content.
// Each layer is a grid of cells that falls down. A cell holds at most one flake, which sways
// without leaving it, so each pixel only looks at its own cell in each layer:
// the cost doesn't grow with the number of flakes.

// Two pseudo-random numbers between 0 and 1 for a cell, from the PCG hash.
fn random(cell: vec2<f32>, layer: u32) -> vec2<f32> {
    var v = bitcast<vec2<u32>>(vec2<i32>(cell)) + vec2(layer * 7919u, layer * 104729u);
    v = v * 1664525u + 1013904223u;
    v.x += v.y * 1664525u;
    v.y += v.x * 1664525u;
    v = v ^ (v >> vec2(16u));
    v.x += v.y * 1664525u;
    v.y += v.x * 1664525u;
    v = v ^ (v >> vec2(16u));
    return vec2<f32>(v) / 4294967295.0;
}

// How much of a flake covers `pos`, for the layer with the given cell size, speed, flake
// radius, and opacity.
fn layer(pos: vec2<f32>, index: u32, cell_size: f32, speed: f32, radius: f32, opacity: f32) -> f32 {
    let seconds = time / 1000.0;
    let fallen = pos - vec2(0.0, seconds * speed);
    let cell = floor(fallen / cell_size);
    let r = random(cell, index);
    // The intensity decides how many cells have a flake.
    if (r.x > 0.25 + 0.6 * intensity) {
        return 0.0;
    }
    let place = random(cell, index + 3u);
    // Within the middle of the cell, so that the sway and the radius stay inside it.
    let sway = sin(seconds * 1.3 + r.y * 6.283) * 0.12;
    let center = (cell + vec2(0.2 + 0.6 * place.x + sway, 0.2 + 0.6 * place.y)) * cell_size;
    let d = length(fallen - center);
    return opacity * (1.0 - smoothstep(radius * 0.4, radius, d));
}

fn effect(pos: vec2<f32>) -> vec4<f32> {
    let background = sample_element(content, pos);
    let snow = layer(pos, 0u, 18.0, 16.0, 1.2, 0.45)
        + layer(pos, 1u, 30.0, 28.0, 2.0, 0.7)
        + layer(pos, 2u, 48.0, 46.0, 3.0, 0.95);
    // White flakes over the content, only where the content draws, so that its rounded
    // corners clip them.
    let cover = min(snow, 1.0) * background.a;
    return vec4(background.rgb * (1.0 - cover) + vec3(cover), background.a);
}
