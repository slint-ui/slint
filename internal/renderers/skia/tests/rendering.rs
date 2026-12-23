// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

use i_slint_core::platform::PlatformError;
use i_slint_renderer_skia::{SkiaRenderer, SkiaSharedContext};
use slint::PhysicalSize;
use slint::platform::{Platform, Renderer, WindowAdapter};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// A target that still holds an earlier frame, as a swapchain image or a scanout buffer may.
struct DirtySurface(Rc<RefCell<i_slint_renderer_skia::skia_safe::Surface>>);

impl i_slint_renderer_skia::Surface for DirtySurface {
    fn new(
        _shared_context: &SkiaSharedContext,
        _window_handle: std::sync::Arc<dyn raw_window_handle::HasWindowHandle + Sync + Send>,
        _display_handle: std::sync::Arc<dyn raw_window_handle::HasDisplayHandle + Sync + Send>,
        _size: slint::PhysicalSize,
        _requested_graphics_api: Option<i_slint_core::graphics::RequestedGraphicsAPI>,
        _transparent: bool,
    ) -> Result<Self, PlatformError> {
        Err("DirtySurface is only created directly".into())
    }

    fn name(&self) -> &'static str {
        "dirty"
    }

    fn render(
        &self,
        _window: &slint::Window,
        _size: slint::PhysicalSize,
        render_callback: &dyn Fn(
            &i_slint_renderer_skia::skia_safe::Canvas,
            Option<&mut i_slint_renderer_skia::skia_safe::gpu::DirectContext>,
            u8,
        ) -> Result<
            Option<i_slint_core::partial_renderer::DirtyRegion>,
            PlatformError,
        >,
        _pre_present_callback: &RefCell<Option<Box<dyn FnMut()>>>,
    ) -> Result<i_slint_core::renderer::DrawOutcome, PlatformError> {
        render_callback(self.0.borrow_mut().canvas(), None, 0)?;
        Ok(i_slint_core::renderer::DrawOutcome::Success)
    }

    fn resize_event(&self, _size: slint::PhysicalSize) -> Result<(), PlatformError> {
        Ok(())
    }

    fn bits_per_pixel(&self) -> Result<u8, PlatformError> {
        Ok(32)
    }

    fn with_graphics_api(&self, callback: &mut dyn FnMut(slint::GraphicsAPI<'_>)) {
        callback(slint::GraphicsAPI::NativeOpenGL { get_proc_address: &|_| core::ptr::null() })
    }
}

const DIRTY_SIZE: i32 = 8;

thread_local! {
    static DIRTY_WINDOW: RefCell<Option<Rc<DirtyWindow>>> = const { RefCell::new(None) };
}

struct DirtyWindow {
    window: slint::Window,
    renderer: SkiaRenderer,
    target: Rc<RefCell<i_slint_renderer_skia::skia_safe::Surface>>,
}

impl WindowAdapter for DirtyWindow {
    fn window(&self) -> &slint::Window {
        &self.window
    }

    fn size(&self) -> PhysicalSize {
        PhysicalSize::new(DIRTY_SIZE as u32, DIRTY_SIZE as u32)
    }

    fn renderer(&self) -> &dyn Renderer {
        &self.renderer
    }
}

struct DirtyTargetBackend;

impl Platform for DirtyTargetBackend {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        use i_slint_renderer_skia::skia_safe;
        let mut surface = skia_safe::surfaces::raster_n32_premul((DIRTY_SIZE, DIRTY_SIZE))
            .ok_or("Error creating a raster surface")?;
        surface.canvas().clear(skia_safe::Color::RED);
        let target = Rc::new(RefCell::new(surface));
        let window = Rc::new_cyclic(|self_weak| DirtyWindow {
            window: slint::Window::new(self_weak.clone() as _),
            renderer: SkiaRenderer::new_with_surface(
                &SkiaSharedContext::default(),
                Box::new(DirtySurface(target.clone())),
            ),
            target,
        });
        DIRTY_WINDOW.with(|dirty_window| *dirty_window.borrow_mut() = Some(window.clone()));
        Ok(window)
    }
}

fn dirty_window() -> Rc<DirtyWindow> {
    DIRTY_WINDOW.with(|dirty_window| dirty_window.borrow().clone()).unwrap()
}

fn render(window: &DirtyWindow) {
    assert!(matches!(window.renderer.render(), Ok(i_slint_core::renderer::DrawOutcome::Success)));
}

/// A transparent background replaces what the target still holds from an earlier frame,
/// instead of blending over it.
#[test]
fn transparent_gradient_background_replaces_the_previous_frame() {
    slint::slint! {
        #[edition = "1.20"]
        export component TestCase inherits Window {
            background: @linear-gradient(90deg, transparent 0%, #0000ff80 100%);
        }
    }

    slint::platform::set_platform(Box::new(DirtyTargetBackend)).unwrap();
    let component = TestCase::new().unwrap();
    component.show().unwrap();

    let window = dirty_window();
    render(&window);
    let image = window.target.borrow_mut().image_snapshot();
    let pixels = image.peek_pixels().unwrap();
    let red = (0..DIRTY_SIZE)
        .flat_map(|y| (0..DIRTY_SIZE).map(move |x| (x, y)))
        .filter(|&(x, y)| pixels.get_color((x, y)).r() > 0)
        .count();
    assert_eq!(red, 0, "pixels showing the previous frame");
}

/// A rendering notifier may remove items, and render the window again, before the frame draws them.
#[test]
fn rendering_notifier_removes_elements() {
    slint::slint! {
        #[edition = "1.20"]
        export component TestCase inherits Window {
            background: white;
            in property <[int]> model;
            in property <bool> condition: true;
            for value[index] in root.model: Rectangle {
                x: index * 2px;
                width: 2px;
                background: red;
            }
            if root.condition: Rectangle {
                x: 6px;
                width: 1px;
                background: red;
            }
        }
    }

    slint::platform::set_platform(Box::new(DirtyTargetBackend)).unwrap();
    let component = TestCase::new().unwrap();
    let model = Rc::new(slint::VecModel::from(vec![1, 2, 3]));
    component.set_model(model.clone().into());

    let frame = Rc::new(Cell::new(0));
    component
        .window()
        .set_rendering_notifier({
            let frame = frame.clone();
            let component = component.as_weak();
            move |state, _| {
                if !matches!(state, slint::RenderingState::BeforeRendering) {
                    return;
                }
                frame.set(frame.get() + 1);
                if frame.get() != 2 {
                    return;
                }
                let component = component.upgrade().unwrap();
                model.set_vec(vec![1]);
                component.set_condition(false);
                // Runs every notifier call site again, while the notifier is running.
                component.window().take_snapshot().unwrap();
                assert!(matches!(
                    component.window().set_rendering_notifier(|_, _| {}),
                    Err(slint::SetRenderingNotifierError::AlreadySet)
                ));
            }
        })
        .unwrap();
    component.show().unwrap();

    let window = dirty_window();
    let red_columns = || {
        let image = window.target.borrow_mut().image_snapshot();
        let pixels = image.peek_pixels().unwrap();
        (0..DIRTY_SIZE).filter(|&x| pixels.get_color((x, 0)).g() == 0).count()
    };
    for expected_red_columns in [7, 2, 2] {
        render(&window);
        assert_eq!(red_columns(), expected_red_columns);
    }
    assert_eq!(frame.get(), 3);
}

/// A snapshot of a translucent window has straight, not premultiplied, alpha.
#[test]
fn snapshot_has_straight_alpha() {
    slint::slint! {
        #[edition = "1.20"]
        export component TestCase inherits Window {
            background: transparent;
            Rectangle {
                background: #ff000080;
            }
        }
    }

    slint::platform::set_platform(Box::new(DirtyTargetBackend)).unwrap();
    let component = TestCase::new().unwrap();
    component.show().unwrap();

    let snapshot = component.window().take_snapshot().unwrap();
    let pixel = snapshot.as_slice()[0];
    assert_eq!([pixel.r, pixel.g, pixel.b, pixel.a], [255, 0, 0, 0x80]);
}
