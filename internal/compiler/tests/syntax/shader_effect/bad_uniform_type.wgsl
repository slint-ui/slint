// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

struct Uniforms {
    count: i32,
//  >   <error{The uniform 'count' has an unsupported type. Use 'f32', 'vec2<f32>', 'vec3<f32>', or 'vec4<f32>'}
}

@group(0) @binding(0) var<uniform> u: Uniforms;

@fragment
fn main() -> @location(0) vec4<f32> {
    return vec4(f32(u.count));
}
