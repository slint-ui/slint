// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

fn effect(coord: vec2<f32>) -> f32 {
//        >   <error{The parameter 'coord' of 'effect' isn't provided. Use 'uv: vec2<f32>' or 'pos: vec2<f32>'}
// >    <^error{'effect' must return 'vec4<f32>'}
    return coord.x;
}
