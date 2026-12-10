// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

//! Offscreen screenshot tests for FemtoVG's shared item renderer.
//!
//! They run with the other screenshot tests when the `femtovg` feature is enabled, and pass without
//! rendering on a machine without a WGPU adapter, unless `SLINT_TEST_REQUIRE_WGPU` is set.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::OnceLock;

use i_slint_core::api::PhysicalSize;
use i_slint_core::platform::{Platform, PlatformError};
use i_slint_core::renderer::Renderer;
use i_slint_core::window::WindowAdapter;
use i_slint_renderer_femtovg::FemtoVGWGPURenderer;
use slint_interpreter::ComponentHandle;
use wgpu_31 as wgpu;

struct ScreenshotBackend {
    wgpu: &'static SharedWgpu,
}

impl Platform for ScreenshotBackend {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        let renderer = FemtoVGWGPURenderer::new(
            self.wgpu.instance.clone(),
            self.wgpu.device.clone(),
            self.wgpu.queue.clone(),
        )?;
        Ok(Rc::new_cyclic(|self_weak| ScreenshotWindow {
            window: i_slint_core::api::Window::new(self_weak.clone() as _),
            size: Default::default(),
            renderer,
        }))
    }

    // Deterministic screenshots need a frozen clock: returning the current tick keeps every
    // animation at its start value instead of advancing with wall-clock time.
    fn duration_since_start(&self) -> core::time::Duration {
        i_slint_core::animations::current_tick().into()
    }
}

struct ScreenshotWindow {
    window: i_slint_core::api::Window,
    size: Cell<PhysicalSize>,
    renderer: FemtoVGWGPURenderer,
}

impl WindowAdapter for ScreenshotWindow {
    fn window(&self) -> &i_slint_core::api::Window {
        &self.window
    }

    // The 64x64 fallback only has to get the component through its first layout pass; real
    // geometry lands once `update_window_properties` reports the preferred size, below.
    fn size(&self) -> PhysicalSize {
        if self.size.get().width == 0 { PhysicalSize::new(64, 64) } else { self.size.get() }
    }

    fn set_size(&self, size: i_slint_core::api::WindowSize) {
        self.window.dispatch_event(i_slint_core::platform::WindowEvent::Resized {
            size: size.to_logical(self.window.scale_factor()),
        });
        self.size.set(size.to_physical(self.window.scale_factor()));
    }

    fn renderer(&self) -> &dyn Renderer {
        &self.renderer
    }

    fn update_window_properties(&self, properties: i_slint_core::window::WindowProperties<'_>) {
        if self.size.get().width == 0 {
            self.size.set(
                properties.layout_constraints().preferred.to_physical(self.window.scale_factor()),
            );
        }
    }
}

/// The WGPU instance, device, and queue shared by every FemtoVG screenshot test.
///
/// `cargo test` runs tests in parallel, each on its own thread. Initialize the device once and
/// share it with each thread's [`ScreenshotBackend`].
struct SharedWgpu {
    instance: wgpu::Instance,
    device: wgpu::Device,
    queue: wgpu::Queue,
    is_warp: bool,
    is_llvmpipe: bool,
}

fn shared_wgpu() -> Option<&'static SharedWgpu> {
    static WGPU: OnceLock<Option<SharedWgpu>> = OnceLock::new();
    WGPU.get_or_init(|| {
        let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle_from_env();
        // Match Slint's backend selection. Initializing both DX12 and Mesa's OpenGL driver
        // crashes inside D3D12 on Windows CI before an adapter can be requested.
        descriptor.backends = i_slint_core::graphics::wgpu_31::mask_backends(
            descriptor.backends,
            i_slint_core::graphics::wgpu_31::default_backends_to_avoid(),
        );
        let instance = wgpu::Instance::new(descriptor);
        // wgpu's native backends resolve these requests on the first poll.
        let adapter = crate::testing::poll_once(
            instance.request_adapter(&wgpu::RequestAdapterOptions::default()),
        )
        .expect("adapter request is ready")
        .ok();
        // Written to stderr directly, which libtest doesn't capture, so a CI log shows whether
        // these tests rendered anything.
        let report = match &adapter {
            Some(adapter) => {
                let info = adapter.get_info();
                format!("FemtoVG screenshot tests: {} ({:?})\n", info.name, info.backend)
            }
            None => "FemtoVG screenshot tests: skipped, no WGPU adapter\n".into(),
        };
        let _ = std::io::Write::write_all(&mut std::io::stderr(), report.as_bytes());
        if adapter.is_none() && std::env::var_os("SLINT_TEST_REQUIRE_WGPU").is_some() {
            panic!("SLINT_TEST_REQUIRE_WGPU is set, but there is no WGPU adapter");
        }
        let adapter = adapter?;
        let info = adapter.get_info();
        // WARP, the D3D12 software adapter, reports Microsoft's PCI vendor ID.
        let is_warp = info.vendor == 0x1414 && info.device_type == wgpu::DeviceType::Cpu;
        // llvmpipe, Mesa's Vulkan software adapter, reports VK_VENDOR_ID_MESA.
        let is_llvmpipe = info.vendor == 0x10005 && info.device_type == wgpu::DeviceType::Cpu;
        let (device, queue) =
            crate::testing::poll_once(adapter.request_device(&wgpu::DeviceDescriptor::default()))
                .expect("device request is ready")
                .ok()?;
        Some(SharedWgpu { instance, device, queue, is_warp, is_llvmpipe })
    })
    .as_ref()
}

/// Sets up the FemtoVG test platform on the current thread, or returns `None` when no WGPU
/// adapter is available.
fn init_femtovg() -> Option<&'static SharedWgpu> {
    crate::testing::force_reference_os();
    let wgpu = shared_wgpu()?;
    i_slint_core::platform::set_platform(Box::new(ScreenshotBackend { wgpu }))
        .expect("platform already initialized");
    i_slint_backend_testing::configure_test_fonts();
    Some(wgpu)
}

/// The lowest `base_threshold` for a FemtoVG case.
///
/// GPU rasterizers round anti-aliasing and gradient interpolation differently: WARP and llvmpipe,
/// the software adapters on Windows and Linux CI, put channels up to 4 levels off references made
/// with Metal.
const MIN_BASE_THRESHOLD: f32 = 4.5;

pub struct TestCase {
    pub absolute_path: std::path::PathBuf,
    pub reference_path: std::path::PathBuf,
    pub base_threshold: f32,
    pub size: PhysicalSize,
    pub scale_factor: f32,
    pub skip_warp: bool,
    pub skip_llvmpipe: bool,
}

pub fn run_test(testcase: TestCase) -> Result<(), Box<dyn std::error::Error>> {
    let Some(wgpu) = init_femtovg() else {
        return Ok(());
    };
    if (testcase.skip_warp && wgpu.is_warp) || (testcase.skip_llvmpipe && wgpu.is_llvmpipe) {
        return Ok(());
    }
    let source = std::fs::read_to_string(&testcase.absolute_path)?;
    let mut compiler = slint_interpreter::Compiler::default();
    compiler.set_style("fluent".into());
    compiler.set_edition(test_driver_lib::edition_version_or_current(&source));
    compiler.compiler_configuration(i_slint_core::InternalToken).experimental_features =
        i_slint_compiler::ExperimentalFeatures::all();
    let compiled = crate::testing::poll_once(
        compiler.build_from_source(source, testcase.absolute_path.clone()),
    )
    .unwrap();
    compiled.print_diagnostics();
    assert!(!compiled.has_errors());
    let component = compiled.components().last().unwrap().create()?;
    component.window().dispatch_event(i_slint_core::platform::WindowEvent::ScaleFactorChanged {
        scale_factor: testcase.scale_factor,
    });
    component.window().set_size(testcase.size);
    component.show()?;
    let screenshot = component.window().take_snapshot()?;
    crate::testing::compare_images(
        testcase.reference_path.to_str().unwrap(),
        &screenshot,
        Default::default(),
        &crate::testing::TestCaseOptions {
            base_threshold: testcase.base_threshold.max(MIN_BASE_THRESHOLD),
            ..Default::default()
        },
    )?;
    Ok(())
}

#[test]
fn shadow_tracks_source_paint() {
    if init_femtovg().is_none() {
        return;
    }
    crate::shadow::assert_shadow_tracks_source_paint();
}

#[test]
fn shadow_spread_preserves_adjusted_corner_radii() {
    if init_femtovg().is_none() {
        return;
    }
    crate::shadow::assert_shadow_spread_preserves_adjusted_corner_radii();
}

/// A ShaderEffect reads the levels of a wgpu texture with mip levels from an image property.
#[test]
fn shader_effect_samples_texture_levels() {
    let Some(wgpu) = init_femtovg() else {
        return;
    };
    // Level 0 is red and level 1 blue.
    let texture = wgpu.device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: wgpu::Extent3d { width: 2, height: 2, depth_or_array_layers: 1 },
        mip_level_count: 2,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::RENDER_ATTACHMENT
            | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    for (level, size, color) in [(0, 2, [255, 0, 0, 255]), (1, 1, [0, 0, 255, 255])] {
        wgpu.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &texture,
                mip_level: level,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &color.repeat((size * size) as usize),
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(size * 4),
                rows_per_image: None,
            },
            wgpu::Extent3d { width: size, height: size, depth_or_array_layers: 1 },
        );
    }

    let mut compiler = slint_interpreter::Compiler::default();
    compiler.compiler_configuration(i_slint_core::InternalToken).experimental_features =
        i_slint_compiler::ExperimentalFeatures::all();
    let compiled = crate::testing::poll_once(compiler.build_from_source(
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
    compiled.print_diagnostics();
    assert!(!compiled.has_errors());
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
