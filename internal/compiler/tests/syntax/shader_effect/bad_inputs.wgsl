// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

@fragment
fn main(@location(2) color: vec4<f32>) -> @location(0) vec4<f32> {
//                   >   <error{The input 'color' of the fragment shader isn't provided. Use '@location(0) uv: vec2<f32>', '@location(1) position: vec2<f32>', or '@builtin(position)'}
    return color;
}
