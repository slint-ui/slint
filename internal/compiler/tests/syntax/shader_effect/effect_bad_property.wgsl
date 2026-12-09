// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

fn effect(uv: vec2<f32>) -> vec4<f32> {
    return vec4(label);
//              >   <error{The property 'label' of type 'string' can't be read in the shader. Use a number, 'bool', 'length', 'duration', 'angle', 'color', or 'Point' property}
}
