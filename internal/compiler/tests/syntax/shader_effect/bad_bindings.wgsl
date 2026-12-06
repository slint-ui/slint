// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

@group(1) @binding(0) var other: texture_2d<f32>;
//                    >                         <error{Unsupported binding. Use '@group(0) @binding(0) var<uniform>' for a struct of uniforms, and other bindings of group 0 for a 'texture_2d<f32>' or a 'sampler'}

@fragment
fn main() -> @location(0) vec4<f32> {
    return textureLoad(other, vec2(0, 0), 0);
}
