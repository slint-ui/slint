// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

use femtovg::renderer::Void;
use i_slint_core::api::{GraphicsAPI, PhysicalSize};
use i_slint_core::platform::Platform;
use i_slint_core::renderer::Renderer;
use slint::{ComponentHandle, Image};

use super::*;

struct TestBackend {
    context_lost: Cell<bool>,
}

struct TestSurface;

impl WindowSurface<Void> for TestSurface {
    fn render_output(&self) -> impl Into<()> {}
}

impl TextureImporter for Void {
    fn convert_opengl_texture(_: &i_slint_core::graphics::BorrowedOpenGLTexture) {}
    #[cfg(feature = "unstable-wgpu-31")]
    fn convert_wgpu_31_texture(_: wgpu_31::Texture) {}
}

impl GraphicsBackend for TestBackend {
    type Renderer = Void;
    type WindowSurface = TestSurface;
    const NAME: &'static str = "test";

    fn new_suspended() -> Self {
        Self { context_lost: Cell::new(false) }
    }

    fn clear_graphics_context(&self) {}

    fn begin_surface_rendering(
        &self,
    ) -> Result<BeginRendering<TestSurface>, Box<dyn std::error::Error + Send + Sync>> {
        Ok(BeginRendering::Acquired(TestSurface))
    }

    fn submit_commands(&self, _: ()) {}

    fn present_surface(
        &self,
        _: TestSurface,
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        Ok(())
    }

    fn with_graphics_api<R>(
        &self,
        callback: impl FnOnce(Option<GraphicsAPI<'_>>) -> R,
    ) -> Result<R, PlatformError> {
        if self.context_lost.get() { Err("context lost".into()) } else { Ok(callback(None)) }
    }

    fn resize(
        &self,
        _: NonZeroU32,
        _: NonZeroU32,
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        Ok(())
    }
}

struct TestWindow {
    window: i_slint_core::api::Window,
    renderer: FemtoVGRenderer<TestBackend>,
}

impl WindowAdapter for TestWindow {
    fn window(&self) -> &i_slint_core::api::Window {
        &self.window
    }

    fn size(&self) -> PhysicalSize {
        PhysicalSize::new(10, 10)
    }

    fn renderer(&self) -> &dyn Renderer {
        &self.renderer
    }
}

struct TestPlatform(Rc<TestWindow>);

impl Platform for TestPlatform {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        Ok(self.0.clone())
    }
}

slint::slint! {
    #[edition = "1.20"]
    export component TestCase inherits Window {
        in property <image> source <=> img.source;
        img := Image {}
    }
}

slint::slint! {
    #[edition = "1.20"]
    export component ImageText inherits Window {
        in property <bool> at-end;
        in property <bool> shown: true;
        // The window is 10px high, so only one of the two images is in view.
        if shown: StyledText {
            y: root.at-end ? 10px - self.height : 0px;
            width: 100px;
            height: self.preferred-height;
            text: @markdown("![a](../../../tests/screenshots/cases/text/styled-images.png)\n\na\n\nb\n\nc\n\nd\n\n![b](../../../tests/screenshots/cases/image/border-image-rect.png)");
        }
    }
}

/// A test window that renders without a graphics context.
fn test_window() -> Rc<TestWindow> {
    let renderer = FemtoVGRenderer::<TestBackend>::new_suspended();
    *renderer.canvas.borrow_mut() =
        Some(Rc::new(RefCell::new(femtovg::Canvas::new(Void).unwrap())));
    let window = Rc::new_cyclic(|self_weak| TestWindow {
        window: i_slint_core::api::Window::new(self_weak.clone() as _),
        renderer,
    });
    i_slint_core::platform::set_platform(Box::new(TestPlatform(window.clone()))).unwrap();
    window
}

/// A text keeps the textures of its images from frame to frame, also of those scrolled out of
/// view, and lets go of them when it goes.
#[test]
fn a_text_keeps_the_textures_of_its_images() {
    let window = test_window();
    let ui = ImageText::new().unwrap();
    ui.show().unwrap();
    let textures_after_a_frame = || {
        window.renderer.render().unwrap();
        window.renderer.texture_cache.borrow().len()
    };
    assert_eq!(textures_after_a_frame(), 1);
    assert_eq!(textures_after_a_frame(), 1);
    ui.set_at_end(true);
    assert_eq!(textures_after_a_frame(), 2);
    assert_eq!(textures_after_a_frame(), 2);
    ui.set_shown(false);
    assert_eq!(textures_after_a_frame(), 0);
}

// #15346
#[test]
fn destroy_element_after_context_loss() {
    let window = test_window();
    let ui = TestCase::new().unwrap();
    ui.set_source(Image::from_rgba8(SharedPixelBuffer::<Rgba8Pixel>::new(2, 2)));
    ui.show().unwrap();
    window.renderer.render().unwrap();
    window.renderer.graphics_backend.context_lost.set(true);
    ui.hide().unwrap();
    drop(ui);
}
