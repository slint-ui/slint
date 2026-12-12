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

/// The WGPU device for [`images_above_max_texture_size_draw_in_tiles`]: its texture limit is
/// smaller than the test image, but not than the window.
fn small_texture_wgpu() -> Option<&'static SharedWgpu> {
    static WGPU: OnceLock<Option<SharedWgpu>> = OnceLock::new();
    WGPU.get_or_init(|| {
        let shared = shared_wgpu()?;
        let adapter = crate::testing::poll_once(
            shared.instance.request_adapter(&wgpu::RequestAdapterOptions::default()),
        )
        .expect("adapter request is ready")
        .ok()?;
        let descriptor = wgpu::DeviceDescriptor {
            required_limits: wgpu::Limits { max_texture_dimension_2d: 128, ..Default::default() },
            ..Default::default()
        };
        let (device, queue) = crate::testing::poll_once(adapter.request_device(&descriptor))
            .expect("device request is ready")
            .ok()?;
        Some(SharedWgpu { instance: shared.instance.clone(), device, queue, ..*shared })
    })
    .as_ref()
}

#[test]
fn images_above_max_texture_size_draw_in_tiles() {
    crate::testing::force_reference_os();
    let Some(wgpu) = small_texture_wgpu() else {
        return;
    };
    i_slint_core::platform::set_platform(Box::new(ScreenshotBackend { wgpu }))
        .expect("platform already initialized");

    // Tiles split this image at x = 126.
    let source_pixel = |x: u32, y: u32| (x as u8, (y * 10) as u8, 255 - x as u8);
    let mut buffer =
        i_slint_core::graphics::SharedPixelBuffer::<i_slint_core::graphics::Rgba8Pixel>::new(
            200, 24,
        );
    for (i, pixel) in buffer.make_mut_slice().iter_mut().enumerate() {
        let (r, g, b) = source_pixel(i as u32 % 200, i as u32 / 200);
        *pixel = i_slint_core::graphics::Rgba8Pixel::new(r, g, b, 255);
    }

    let compiler = slint_interpreter::Compiler::default();
    let compiled = crate::testing::poll_once(
        compiler.build_from_source(
            r#"
        export component TestCase inherits Window {
            width: 120px;
            height: 120px;
            background: black;
            in property <image> source;
            VerticalLayout {
                Image { x: -60px; width: 200px; height: 24px; source: root.source; }
                Image { x: -60px; width: 200px; height: 24px; source: root.source; colorize: red; }
                Image {
                    x: -150px; width: 270px; height: 24px; source: root.source;
                    horizontal-tiling: repeat; horizontal-alignment: left;
                }
                Image {
                    x: -100px; width: 220px; height: 24px; source: root.source;
                    source-clip-x: 50; source-clip-width: 130;
                    horizontal-tiling: repeat; horizontal-alignment: left;
                }
                Image {
                    width: 120px; height: 24px; source: root.source;
                    source-clip-x: 50; source-clip-width: 20;
                    horizontal-tiling: repeat; horizontal-alignment: left;
                }
            }
        }
        "#
            .into(),
            "images_above_max_texture_size_draw_in_tiles.slint".into(),
        ),
    )
    .unwrap();
    compiled.print_diagnostics();
    assert!(!compiled.has_errors());
    let component = compiled.components().last().unwrap().create().unwrap();
    component
        .set_property(
            "source",
            slint_interpreter::Value::Image(slint_interpreter::Image::from_rgba8(buffer)),
        )
        .unwrap();
    component.show().unwrap();
    let screenshot = component.window().take_snapshot().unwrap();
    assert_eq!((screenshot.width(), screenshot.height()), (120, 120));

    let rows: [&dyn Fn(u32, u32) -> (u8, u8, u8); 5] = [
        &|x, y| source_pixel(x + 60, y),
        &|_, _| (255, 0, 0),
        &|x, y| source_pixel((x + 150) % 200, y),
        &|x, y| source_pixel(50 + (x + 100) % 130, y),
        &|x, y| source_pixel(50 + x % 20, y),
    ];
    for (row, expected) in rows.iter().enumerate() {
        for y in 0..24 {
            for x in 0..120 {
                let pixel = screenshot.as_slice()[(row * 24 + y as usize) * 120 + x as usize];
                let (r, g, b) = expected(x, y);
                let close = |actual: u8, expected: u8| actual.abs_diff(expected) <= 3;
                assert!(
                    close(pixel.r, r) && close(pixel.g, g) && close(pixel.b, b),
                    "row {row}, pixel ({x}, {y}): expected {:?}, got {pixel:?}",
                    (r, g, b),
                );
            }
        }
    }
}

#[test]
fn rotated_child_keeps_its_center_in_a_rounded_clip() {
    if init_femtovg().is_none() {
        return;
    }
    let mut compiler = slint_interpreter::Compiler::default();
    compiler.set_style("fluent".into());
    let compiled = crate::testing::poll_once(
        compiler.build_from_source(
            r#"
            component Spinner inherits Rectangle {
                in property <angle> angle;
                y: 20px;
                width: 44px;
                height: 44px;
                border-radius: 22px;
                Rectangle {
                    width: 24px;
                    height: 24px;
                    border-radius: 6px;
                    background: white;
                    transform-rotation: root.angle;
                }
            }

            export component TestCase inherits Window {
                in property <angle> angle;
                width: 160px;
                height: 80px;
                background: black;
                Spinner { x: 20px; clip: true; angle: root.angle; }
                Spinner { x: 100px; clip: false; angle: root.angle; }
            }
            "#
            .into(),
            Default::default(),
        ),
    )
    .unwrap();
    compiled.print_diagnostics();
    let component = compiled.components().last().unwrap().create().unwrap();
    component.window().set_size(PhysicalSize::new(160, 80));
    component.show().unwrap();

    for angle in (0..90).step_by(10) {
        component.set_property("angle", (angle as f64).into()).unwrap();
        let screenshot = component.window().take_snapshot().unwrap();
        let center = |columns: std::ops::Range<u32>| {
            let (mut x_sum, mut y_sum, mut sum) = (0., 0., 0.);
            for (i, pixel) in screenshot.as_slice().iter().enumerate() {
                let (x, y) = (i as u32 % screenshot.width(), i as u32 / screenshot.width());
                if columns.contains(&x) {
                    let weight = pixel.g as f32;
                    x_sum += (x - columns.start) as f32 * weight;
                    y_sum += y as f32 * weight;
                    sum += weight;
                }
            }
            (x_sum / sum, y_sum / sum)
        };
        let (clipped, unclipped) = (center(0..80), center(80..160));
        assert!(
            (clipped.0 - unclipped.0).abs() < 0.1 && (clipped.1 - unclipped.1).abs() < 0.1,
            "at {angle} degrees, the center is at {clipped:?} with a clip and {unclipped:?} without"
        );
    }
}
