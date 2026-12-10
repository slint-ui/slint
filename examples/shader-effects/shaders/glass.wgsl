// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: MIT

// A frosted glass bar that blurs the page behind it and bends it near the edges.

const TAPS: i32 = 32;
const GOLDEN_ANGLE: f32 = 2.39996;

// Signed distance to the edge of the rounded bar, negative inside.
fn bar_distance(pos: vec2<f32>) -> f32 {
    let half_size = vec2(width, height) / 2.0;
    let q = abs(pos - half_size) - half_size + radius;
    return length(max(q, vec2(0.0))) + min(max(q.x, q.y), 0.0) - radius;
}

// Averages the page around `pos` with taps on a spiral, weighted towards the middle.
fn blurred_page(pos: vec2<f32>, blur_radius: f32) -> vec4<f32> {
    var sum = vec4(0.0);
    var total = 0.0;
    for (var i = 0; i < TAPS; i++) {
        let r = sqrt((f32(i) + 0.5) / f32(TAPS));
        let angle = f32(i) * GOLDEN_ANGLE;
        let weight = exp(-2.0 * r * r);
        sum += sample_element(page, pos + vec2(cos(angle), sin(angle)) * r * blur_radius) * weight;
        total += weight;
    }
    return sum / total;
}

fn effect(pos: vec2<f32>) -> vec4<f32> {
    let d = bar_distance(pos);
    let normal = normalize(vec2(
        bar_distance(pos + vec2(0.5, 0.0)) - bar_distance(pos - vec2(0.5, 0.0)),
        bar_distance(pos + vec2(0.0, 0.5)) - bar_distance(pos - vec2(0.0, 0.5)),
    ) + vec2(1e-5));

    // Bend the page inwards near the edge, like the rim of a convex lens.
    let bevel = min(radius, 18.0);
    let edge = clamp(1.0 + d / bevel, 0.0, 1.0);
    let bend = normal * edge * edge * edge * bevel * (0.4 + 0.6 * intensity);
    var color = blurred_page(pos - bend, 3.0 + 15.0 * intensity);

    // More saturated, slightly lighter, with a light rim from the top-left.
    let gray = dot(color.rgb, vec3(0.2126, 0.7152, 0.0722));
    color = vec4(max(mix(vec3(gray), color.rgb, 1.5), vec3(0.0)), color.a);
    color = mix(color, vec4(1.0), 0.08);
    let rim = smoothstep(-2.0, 0.0, d) * (0.25 + 0.5 * max(dot(normal, vec2(-0.6, -0.8)), 0.0));
    color = mix(color, vec4(1.0), rim);

    let inside = clamp(0.5 - d, 0.0, 1.0);
    let shadow = 0.4 * (1.0 - smoothstep(-4.0, 14.0, bar_distance(pos - vec2(0.0, 4.0)))) * (1.0 - inside);
    return color * inside + vec4(0.0, 0.0, 0.0, shadow);
}
