// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

//! Turns a shader that defines `fn effect` into a fragment shader with an entry point.
//!
//! The generated code declares each property that the shader reads as a global, the textures
//! that it passes to `sample_texture` and `sample_element` as constants, and those two functions.
//! The entry point copies the uniforms into the globals and calls `effect`.

use std::fmt::Write;
use std::ops::Range;

/// The prefix of the generated texture variables and their `_rect` uniforms.
pub const TEXTURE_PREFIX: &str = "slint_texture_";

#[cfg_attr(not(feature = "shader-effects"), allow(dead_code))]
pub const ARGUMENTS: [&str; 2] = ["uv", "pos"];

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Identifier,
    Punctuation(char),
}

struct Token {
    kind: Kind,
    range: Range<usize>,
}

/// The identifiers and punctuation of `source`, without comments and numbers.
fn tokens(source: &str) -> Vec<Token> {
    let bytes = source.as_bytes();
    let is_ident = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    let mut tokens = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let start = i;
        match bytes[i] {
            b'/' if bytes.get(i + 1) == Some(&b'/') => {
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                // Block comments nest in WGSL.
                let mut depth = 0;
                while i < bytes.len() {
                    if bytes[i..].starts_with(b"/*") {
                        depth += 1;
                        i += 2;
                    } else if bytes[i..].starts_with(b"*/") {
                        depth -= 1;
                        i += 2;
                        if depth == 0 {
                            break;
                        }
                    } else {
                        i += 1;
                    }
                }
            }
            b if b.is_ascii_digit() => {
                while i < bytes.len() && (is_ident(bytes[i]) || bytes[i] == b'.') {
                    i += 1;
                }
            }
            b if is_ident(b) || !b.is_ascii() => {
                while i < bytes.len() && (is_ident(bytes[i]) || !bytes[i].is_ascii()) {
                    i += 1;
                }
                tokens.push(Token { kind: Kind::Identifier, range: start..i });
            }
            b if b.is_ascii_whitespace() => i += 1,
            b => {
                tokens.push(Token { kind: Kind::Punctuation(b as char), range: start..i + 1 });
                i += 1;
            }
        }
    }
    tokens
}

/// Whether `source` declares a `@fragment` entry point, rather than `fn effect`.
pub fn has_fragment_entry_point(source: &str) -> bool {
    tokens(source).windows(2).any(|pair| {
        pair[0].kind == Kind::Punctuation('@')
            && pair[1].kind == Kind::Identifier
            && &source[pair[1].range.clone()] == "fragment"
    })
}

/// The names that `source` reads, outside member accesses, each with its first range.
pub fn free_identifiers(source: &str) -> Vec<(&str, Range<usize>)> {
    let tokens = tokens(source);
    let mut result: Vec<(&str, Range<usize>)> = Vec::new();
    for (i, token) in tokens.iter().enumerate() {
        let after_dot = i > 0 && tokens[i - 1].kind == Kind::Punctuation('.');
        let name = &source[token.range.clone()];
        if token.kind == Kind::Identifier && !after_dot && !result.iter().any(|(n, _)| *n == name) {
            result.push((name, token.range.clone()));
        }
    }
    result
}

/// The names that `source` passes as the first argument of `sample_texture` or `sample_element`.
pub fn texture_names(source: &str) -> Vec<String> {
    let tokens = tokens(source);
    let mut names = Vec::<String>::new();
    for window in tokens.windows(3) {
        let [function, open, texture] = window else { continue };
        if function.kind == Kind::Identifier
            && matches!(&source[function.range.clone()], "sample_texture" | "sample_element")
            && open.kind == Kind::Punctuation('(')
            && texture.kind == Kind::Identifier
        {
            let name = &source[texture.range.clone()];
            if !names.iter().any(|n| n == name) {
                names.push(name.into());
            }
        }
    }
    names
}

/// A property that the shader reads, as a global of type `wgsl_type`.
pub struct Global {
    pub name: String,
    pub wgsl_type: &'static str,
}

impl Global {
    /// The type of the uniform, which can't be a `bool`.
    fn uniform_type(&self) -> &'static str {
        if self.wgsl_type == "bool" { "f32" } else { self.wgsl_type }
    }
}

/// The code ahead of the shader: the uniforms, the textures, the globals, and the functions that
/// sample the textures.
pub fn preamble(globals: &[Global], textures: &[String]) -> String {
    let mut code = String::new();
    if !globals.is_empty() || !textures.is_empty() {
        code.push_str("struct SlintUniforms {\n");
        for global in globals {
            let _ = writeln!(code, "    {}: {},", global.name, global.uniform_type());
        }
        for texture in textures {
            let _ = writeln!(code, "    {TEXTURE_PREFIX}{texture}_rect: vec4<f32>,");
        }
        code.push_str("}\n@group(0) @binding(0) var<uniform> slint_uniforms: SlintUniforms;\n");
    }
    for global in globals {
        let _ = writeln!(code, "var<private> {}: {};", global.name, global.wgsl_type);
    }
    if textures.is_empty() {
        return code;
    }

    code.push_str("@group(0) @binding(1) var slint_sampler: sampler;\n");
    code.push_str("struct SlintTexture { id: u32 }\n");
    for (i, texture) in textures.iter().enumerate() {
        let _ = writeln!(
            code,
            "@group(0) @binding({}) var {TEXTURE_PREFIX}{texture}: texture_2d<f32>;\nconst {texture} = SlintTexture({i}u);",
            i + 2,
        );
    }

    let cases = |body: &dyn Fn(&str) -> String| {
        textures
            .iter()
            .enumerate()
            .map(|(i, texture)| format!("        case {i}u: {{ {} }}\n", body(texture)))
            .collect::<String>()
    };
    let _ = write!(
        code,
        "fn sample_texture(texture: SlintTexture, uv: vec2<f32>) -> vec4<f32> {{\n    if any(uv < vec2(0.0)) || any(uv > vec2(1.0)) {{ return vec4(0.0); }}\n    switch texture.id {{\n{}        default: {{ return vec4(0.0); }}\n    }}\n}}\n",
        cases(&|texture| format!(
            "return textureSampleLevel({TEXTURE_PREFIX}{texture}, slint_sampler, uv, 0.0);"
        )),
    );
    let _ = write!(
        code,
        "fn sample_element(texture: SlintTexture, pos: vec2<f32>) -> vec4<f32> {{\n    switch texture.id {{\n{}        default: {{ return vec4(0.0); }}\n    }}\n}}\n",
        cases(&|texture| format!(
            "let rect = slint_uniforms.{TEXTURE_PREFIX}{texture}_rect; return sample_texture(texture, (pos - rect.xy) / rect.zw);"
        )),
    );
    code
}

/// The entry point after the shader, which calls `effect` with `arguments`.
pub fn entry_point(globals: &[Global], arguments: &[String]) -> String {
    let mut code = String::from(
        "\n@fragment\nfn slint_main(@location(0) uv: vec2<f32>, @location(1) pos: vec2<f32>) -> @location(0) vec4<f32> {\n",
    );
    for global in globals {
        let conversion = if global.wgsl_type == "bool" { " != 0.0" } else { "" };
        let _ = writeln!(code, "    {0} = slint_uniforms.{0}{conversion};", global.name);
    }
    let _ = writeln!(code, "    return effect({});\n}}", arguments.join(", "));
    code
}
