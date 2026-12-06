// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

struct Uniforms {
    missing_property: f32,
//  >              <error{The uniform 'missing_property' needs a property 'missing-property' on the 'ShaderEffect'. Declare it with 'in property <float> missing-property;'}
    label: f32,
//  >   <error{The property 'label' of type 'string' can't be passed as 'f32'. Use a number, 'bool', 'length', 'duration', or 'angle' property}
    tint: f32,
//  >  <error{The property 'tint' of type 'color' can't be passed as 'f32'. Use a number, 'bool', 'length', 'duration', or 'angle' property}
    count: f32,
    missing_center: vec2<f32>,
//  >            <error{The uniform 'missing_center' needs a property 'missing-center' on the 'ShaderEffect'. Declare it with 'in property <Point> missing-center;'}
    missing_tint: vec4<f32>,
//  >          <error{The uniform 'missing_tint' needs a property 'missing-tint' on the 'ShaderEffect'. Declare it with 'in property <color> missing-tint;'}
    offset: vec2<f32>,
//  >    <error{The property 'offset' of type 'length' can't be passed as 'vec2<f32>'. Use a struct property with numeric 'x' and 'y' fields}
}

@group(0) @binding(0) var<uniform> u: Uniforms;

@fragment
fn main() -> @location(0) vec4<f32> {
    return vec4(u.missing_property * u.label * u.tint * u.count * u.offset.x);
}
