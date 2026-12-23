// Copyright © Klarälvdalens Datakonsult AB, a KDAB Group company , info@kdab.com, author Robin Cramer <robin.cramer@kdab.com>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

//! Occlusion-culling tests through Skia's CPU raster backend, which needs no GPU.
//! The scenes and assertions in `scenarios.rs` are shared with the software renderer tests.

// cspell:ignore unrotated

#[path = "../../scenarios.rs"]
mod scenarios;

use i_slint_core::api::PhysicalSize;
use i_slint_core::partial_renderer::DirtyRegion;
use i_slint_core::platform::{Platform, PlatformError};
use i_slint_core::renderer::Renderer;
use i_slint_core::window::WindowAdapter;
use i_slint_renderer_skia::software_surface::{RenderBuffer, SoftwareSurface};
use i_slint_renderer_skia::{SkiaRenderer, SkiaSharedContext, skia_safe};
use slint_interpreter::{Compiler, ComponentHandle, ComponentInstance, Value};
use std::cell::{Cell, RefCell};
use std::num::NonZeroU32;
use std::rc::Rc;

const SIZE: usize = 200;

thread_local! {
    static WINDOW: RefCell<Option<Rc<TestWindow>>> = const { RefCell::new(None) };
    /// The RGBA pixels of the last frames, newest first.
    static FRAMES: RefCell<Vec<Vec<u8>>> = const { RefCell::new(Vec::new()) };
    /// How many frames ago the buffer was drawn that the next frame is drawn into.
    /// With 0, it's a new buffer, so the frame repaints the whole window.
    static BUFFER_AGE: Cell<u8> = const { Cell::new(0) };
}

struct TestPlatform;

impl Platform for TestPlatform {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        let window = Rc::new_cyclic(|self_weak| TestWindow {
            window: i_slint_core::api::Window::new(self_weak.clone() as _),
            size: Default::default(),
            renderer: SkiaRenderer::new_with_surface(
                &SkiaSharedContext::default(),
                Box::new(SoftwareSurface::from(Rc::new(TestBuffer))),
            ),
        });
        WINDOW.with(|w| *w.borrow_mut() = Some(window.clone()));
        Ok(window)
    }

    fn duration_since_start(&self) -> core::time::Duration {
        i_slint_core::animations::current_tick().into()
    }
}

struct TestWindow {
    window: i_slint_core::api::Window,
    size: Cell<PhysicalSize>,
    renderer: SkiaRenderer,
}

impl WindowAdapter for TestWindow {
    fn window(&self) -> &i_slint_core::api::Window {
        &self.window
    }

    fn size(&self) -> PhysicalSize {
        self.size.get()
    }

    fn set_size(&self, size: i_slint_core::api::WindowSize) {
        self.window.dispatch_event(i_slint_core::platform::WindowEvent::Resized {
            size: size.to_logical(self.window().scale_factor()),
        });
        self.size.set(size.to_physical(self.window().scale_factor()))
    }

    fn renderer(&self) -> &dyn Renderer {
        &self.renderer
    }
}

struct TestBuffer;

impl RenderBuffer for TestBuffer {
    fn with_buffer(
        &self,
        _window: &i_slint_core::api::Window,
        size: PhysicalSize,
        render_callback: &mut dyn FnMut(
            NonZeroU32,
            NonZeroU32,
            skia_safe::ColorType,
            u8,
            &mut [u8],
        ) -> Result<Option<DirtyRegion>, PlatformError>,
    ) -> Result<(), PlatformError> {
        let (Some(width), Some(height)) =
            (NonZeroU32::new(size.width), NonZeroU32::new(size.height))
        else {
            return Ok(());
        };
        let age = BUFFER_AGE.get();
        let mut pixels = match age {
            0 => vec![0u8; width.get() as usize * height.get() as usize * 4],
            _ => FRAMES.with_borrow(|frames| frames[age as usize - 1].clone()),
        };
        render_callback(width, height, skia_safe::ColorType::RGBA8888, age, &mut pixels)?;
        FRAMES.with_borrow_mut(|frames| {
            frames.insert(0, pixels);
            frames.truncate(2);
        });
        Ok(())
    }
}

fn show(source: String, scale_factor: f32) -> ComponentInstance {
    i_slint_core::platform::set_platform(Box::new(TestPlatform))
        .expect("platform already initialized");

    let compiled = i_slint_compiler::poll_ready(
        Compiler::default().build_from_source(source, Default::default()),
    );
    assert!(!compiled.has_errors(), "{:#?}", compiled.diagnostics().collect::<Vec<_>>());
    let instance = compiled.components().last().expect("no component").create().unwrap();
    instance.show().unwrap();

    instance
        .window()
        .dispatch_event(i_slint_core::platform::WindowEvent::ScaleFactorChanged { scale_factor });
    // Logical, not physical: keeps the scene's declared 200x200 logical window size regardless
    // of `scale_factor`, letting the physical framebuffer size scale with it.
    instance.window().set_size(i_slint_core::api::LogicalSize::new(200., 200.));

    instance
}

/// The color of the last frame at this position.
fn pixel(x: usize, y: usize) -> [u8; 4] {
    let offset = (y * SIZE + x) * 4;
    FRAMES.with_borrow(|frames| frames[0][offset..offset + 4].try_into().unwrap())
}

/// Repaints what changed since the frame `buffer_age` frames ago, or the whole window if it's 0.
/// Returns the number of items drawn.
fn draw_with_buffer_age(buffer_age: u8) -> usize {
    BUFFER_AGE.set(buffer_age);
    i_slint_core::item_rendering::reset_rendered_item_count();
    // Snapshots bypass the partial renderer, and with it occlusion culling.
    let _ = WINDOW.with(|w| w.borrow().as_ref().unwrap().renderer.render()).unwrap();
    i_slint_core::item_rendering::rendered_item_count()
}

/// Repaints the whole window, and returns the number of items drawn.
fn draw() -> usize {
    draw_with_buffer_age(0)
}

/// Returns the number of items that the second frame draws.
/// The first one only collects the occluders.
fn rendered_item_count(source: String, scale_factor: f32) -> usize {
    let _instance = show(source, scale_factor);
    draw();
    draw()
}

/// Runs `f` on a fresh OS thread: `set_platform` may only be called once per thread (the
/// context it installs is thread-local), so a test that needs to render more than one scene for
/// comparison must give each render its own thread.
fn render_on_new_thread(f: impl FnOnce() -> usize + Send + 'static) -> usize {
    std::thread::spawn(f).join().expect("rendering thread panicked")
}

#[test]
fn opaque_cover_culls_hidden_siblings() {
    scenarios::assert_hidden_siblings_culled(rendered_item_count(
        scenarios::hidden_siblings_source(),
        1.0,
    ));
}

#[test]
fn opaque_cover_culls_hidden_content_in_a_different_branch() {
    scenarios::assert_hidden_content_in_a_different_branch_culled(rendered_item_count(
        scenarios::hidden_content_in_a_different_branch_source(),
        1.0,
    ));
}

#[test]
fn unclipped_overflowing_children_are_not_culled() {
    scenarios::assert_unclipped_overflowing_children_not_culled(rendered_item_count(
        scenarios::unclipped_overflowing_children_source(),
        1.0,
    ));
}

#[test]
fn rounded_clip_does_not_cull_content_behind_its_corners() {
    let opaque = render_on_new_thread(|| {
        rendered_item_count(scenarios::rounded_clip_source_opaque_occluder(), 1.0)
    });
    let transparent = render_on_new_thread(|| {
        rendered_item_count(scenarios::rounded_clip_source_transparent_occluder(), 1.0)
    });
    scenarios::assert_rounded_clip_does_not_cull_corners(opaque, transparent);
}

#[test]
fn opaque_cover_shrink_is_sound_at_fractional_scale_factor() {
    scenarios::assert_fractional_scale_factor_shrink_is_sound(rendered_item_count(
        scenarios::fractional_scale_factor_source(),
        1.3,
    ));
}

#[test]
fn partially_covered_probe_is_drawn() {
    scenarios::assert_partially_covered_probe_is_drawn(rendered_item_count(
        scenarios::partially_covered_probe_source(),
        1.0,
    ));
}

#[test]
fn non_covering_occluders_cull_nothing() {
    for (occluder_style, declarations) in scenarios::NON_COVERING_OCCLUDERS {
        let count = render_on_new_thread(|| {
            rendered_item_count(scenarios::occluder_style_source(declarations), 1.0)
        });
        scenarios::assert_occluder_style_culls_nothing(occluder_style, count);
    }
}

#[test]
fn covering_occluder_culls_everything_behind_it() {
    scenarios::assert_covering_occluder_style_culls_everything(rendered_item_count(
        scenarios::occluder_style_source(scenarios::COVERING_OCCLUDER),
        1.0,
    ));
}

#[test]
fn occluder_raised_by_z_culls_the_probe_below_it() {
    scenarios::assert_z_order_raised_occluder_culls(rendered_item_count(
        scenarios::z_order_raised_occluder_source(),
        1.0,
    ));
}

#[test]
fn probe_raised_by_z_above_the_occluder_is_not_culled() {
    scenarios::assert_z_order_raised_probe_is_drawn(rendered_item_count(
        scenarios::z_order_raised_probe_source(),
        1.0,
    ));
}

/// Skia-only: the software renderer reports no transformation support, so it paints the
/// occluder unrotated and culling behind it is correct there.
#[test]
fn rotated_occluder_culls_nothing() {
    let opaque = render_on_new_thread(|| {
        rendered_item_count(scenarios::rotated_occluder_source_opaque(), 1.0)
    });
    let transparent = render_on_new_thread(|| {
        rendered_item_count(scenarios::rotated_occluder_source_transparent(), 1.0)
    });
    scenarios::assert_rotated_occluder_culls_nothing(opaque, transparent);
}

/// A cached layer is painted from an image, without visiting its children,
/// so an occluder inside must not hide what's painted after the layer.
#[test]
fn occluder_in_a_cached_layer_does_not_hide_items_in_front_of_it() {
    let instance = show(
        r#"
        export component AppWindow inherits Window {
            in property <bool> cached;
            Rectangle {
                x: 0px; y: 0px; width: 100px; height: 100px;
                cache-rendering-hint: root.cached;
                Rectangle { background: blue; }
            }
            Rectangle { x: 10px; y: 10px; width: 10px; height: 10px; background: red; }
        }
        "#
        .into(),
        1.0,
    );
    draw();
    for cached in [true, true, false, true] {
        instance.set_property("cached", Value::Bool(cached)).unwrap();
        draw();
        assert_eq!(pixel(15, 15), [255, 0, 0, 255], "cached: {cached}");
    }
}

/// A blur spreads what's behind it, so it can show, next to an occluder,
/// an item that the occluder covers.
#[test]
fn occluder_does_not_hide_items_from_a_backdrop_blur() {
    let instance = show(
        r#"
        export component AppWindow inherits Window {
            in property <bool> blurred: true;
            background: white;
            Rectangle { x: 50px; y: 50px; width: 50px; height: 50px; background: red; }
            Rectangle {
                x: 20px; y: 20px; width: 160px; height: 160px;
                visible: root.blurred;
                Rectangle { backdrop-blur: 8px; }
            }
            Rectangle { x: 50px; y: 50px; width: 50px; height: 50px; background: blue; }
        }
        "#
        .into(),
        1.0,
    );
    for blurred in [true, true, false, false, true, true] {
        instance.set_property("blurred", Value::Bool(blurred)).unwrap();
        draw();
        if !blurred {
            continue;
        }
        let [red, green, ..] = pixel(102, 75);
        assert!(green < red, "the blur doesn't show the red rectangle");
    }
}

/// Skia clips to the dirty region, so an item can look hidden in a partial repaint
/// although it sticks out from behind the occluder elsewhere.
#[test]
fn partly_hidden_item_keeps_updating_after_a_partial_repaint() {
    let instance = show(
        r#"
        export component AppWindow inherits Window {
            in property <color> back: red;
            in property <color> front: yellow;
            background: white;
            Rectangle { x: 0px; y: 0px; width: 100px; height: 50px; background: root.back; }
            Rectangle { x: 0px; y: 0px; width: 60px; height: 60px; background: blue; }
            Rectangle { x: 10px; y: 10px; width: 10px; height: 10px; background: root.front; }
        }
        "#
        .into(),
        1.0,
    );
    let set_color = |name, r, g, b| {
        let color = i_slint_core::Color::from_rgb_u8(r, g, b);
        instance.set_property(name, color.into()).unwrap();
    };
    draw();
    draw();
    for buffer_age in [1, 1, 2, 2] {
        set_color("front", 255, 0, 255);
        assert_eq!(draw_with_buffer_age(1), 2, "only the front and the occluder are visible");
        set_color("back", 0, 255, 0);
        draw_with_buffer_age(buffer_age);
        assert_eq!(pixel(80, 20), [0, 255, 0, 255], "buffer age {buffer_age}");
        set_color("front", 0, 255, 255);
        set_color("back", 255, 0, 0);
        draw_with_buffer_age(buffer_age);
        assert_eq!(pixel(80, 20), [255, 0, 0, 255], "buffer age {buffer_age}");
    }
}

/// A partial repaint must not forget an occluder that is hidden or repainted only partly.
#[test]
fn partial_repaint_keeps_the_occluders() {
    let instance = show(
        r#"
        export component AppWindow inherits Window {
            in property <color> front: yellow;
            background: white;
            for i in 5: Rectangle {
                x: 20px + i * 20px; y: 20px; width: 10px; height: 100px; background: red;
            }
            Rectangle { x: 0px; y: 0px; width: 150px; height: 150px; background: blue; }
            Rectangle { x: 100px; y: 0px; width: 100px; height: 60px; background: green; }
            Rectangle { x: 110px; y: 10px; width: 10px; height: 10px; background: root.front; }
        }
        "#
        .into(),
        1.0,
    );
    draw();
    let expected = draw();
    assert_eq!(expected, 4, "the background and the three rectangles that aren't hidden");
    for (red, green) in [(255, 0), (0, 255)] {
        let front = i_slint_core::Color::from_rgb_u8(red, green, 255);
        instance.set_property("front", front.into()).unwrap();
        assert_eq!(draw_with_buffer_age(1), 2, "only the front and the green rectangle");
        assert_eq!(draw(), expected);
    }
}

/// A path can reach outside of its bounding rect, so an occluder of the same size doesn't hide it.
#[test]
fn path_that_sticks_out_is_not_hidden() {
    let _instance = show(
        r#"
        export component AppWindow inherits Window {
            background: white;
            Path {
                x: 50px; y: 50px; width: 40px; height: 40px;
                viewbox-width: 40; viewbox-height: 40;
                commands: "M 0 0 L 80 0 L 80 40 L 0 40 Z";
                fill: red;
            }
            Rectangle { x: 50px; y: 50px; width: 40px; height: 40px; background: blue; }
        }
        "#
        .into(),
        1.0,
    );
    for _ in 0..2 {
        draw();
        assert_eq!(pixel(110, 70), [255, 0, 0, 255]);
    }
}
