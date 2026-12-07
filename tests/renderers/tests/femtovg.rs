// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

use slint_interpreter::ComponentHandle;

mod cases;

fn init() -> bool {
    test_renderers::femtovg::init().is_some()
}

/// A ShaderEffect reads the levels of a wgpu texture with mip levels from an image property.
#[test]
fn shader_effect_samples_texture_levels() {
    let Some(wgpu) = test_renderers::femtovg::init() else {
        return;
    };
    // Level 0 is red and level 1 blue.
    let texture = wgpu.device.create_texture(&wgpu_31::TextureDescriptor {
        label: None,
        size: wgpu_31::Extent3d { width: 2, height: 2, depth_or_array_layers: 1 },
        mip_level_count: 2,
        sample_count: 1,
        dimension: wgpu_31::TextureDimension::D2,
        format: wgpu_31::TextureFormat::Rgba8Unorm,
        usage: wgpu_31::TextureUsages::TEXTURE_BINDING
            | wgpu_31::TextureUsages::RENDER_ATTACHMENT
            | wgpu_31::TextureUsages::COPY_DST,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    for (level, size, color) in [(0, 2, [255, 0, 0, 255]), (1, 1, [0, 0, 255, 255])] {
        wgpu.queue.write_texture(
            wgpu_31::TexelCopyTextureInfo {
                texture: &texture,
                mip_level: level,
                origin: wgpu_31::Origin3d::ZERO,
                aspect: wgpu_31::TextureAspect::All,
            },
            &color.repeat((size * size) as usize),
            wgpu_31::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(size * 4),
                rows_per_image: None,
            },
            wgpu_31::Extent3d { width: size, height: size, depth_or_array_layers: 1 },
        );
    }

    let mut compiler = slint_interpreter::Compiler::default();
    compiler.compiler_configuration(i_slint_core::InternalToken).experimental_features =
        i_slint_compiler::ExperimentalFeatures::all();
    let compiled = test_renderers::poll_once(compiler.build_from_source(
        r#"
        export component TestCase inherits Window {
            width: 8px;
            height: 8px;
            in property <image> levels;
            in property <float> level;
            ShaderEffect {
                in property <image> levels: root.levels;
                in property <float> level: root.level;
                fragment-shader: "fn effect(uv: vec2<f32>) -> vec4<f32> { return sample_texture_at_level(levels, uv, level); }";
            }
        }
        "#
        .into(),
        "shader_effect_samples_texture_levels.slint".into(),
    ))
    .unwrap();
    assert!(!compiled.has_errors(), "{:?}", compiled.diagnostics().collect::<Vec<_>>());
    let component = compiled.components().last().unwrap().create().unwrap();
    let image = i_slint_core::graphics::Image::try_from(texture).unwrap();
    component.set_property("levels", slint_interpreter::Value::Image(image)).unwrap();
    component.show().unwrap();
    let sample = |level: f32| {
        component.set_property("level", (level as f64).into()).unwrap();
        let image = component.window().take_snapshot().unwrap();
        let pixel = image.as_slice()[4 * image.width() as usize + 4];
        (pixel.r, pixel.g, pixel.b)
    };
    assert_eq!(sample(0.), (255, 0, 0));
    assert_eq!(sample(1.), (0, 0, 255));
    let (r, g, b) = sample(0.5);
    assert!((126..=129).contains(&r) && g == 0 && (126..=129).contains(&b), "{r} {g} {b}");
    // A level beyond the last one reads the last one.
    assert_eq!(sample(3.), (0, 0, 255));

    let green = i_slint_core::graphics::SharedPixelBuffer::<i_slint_core::graphics::Rgba8Pixel>::clone_from_slice(
        &[0, 255, 0, 255],
        1,
        1,
    );
    component
        .set_property(
            "levels",
            slint_interpreter::Value::Image(i_slint_core::graphics::Image::from_rgba8(green)),
        )
        .unwrap();
    assert_eq!(sample(0.), (0, 255, 0));
}
