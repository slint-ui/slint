// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

// cSpell: ignore rasterizers
use std::pin::Pin;
use std::rc::Rc;

#[cfg(feature = "wgpu-31")]
use i_slint_core::graphics::euclid::Transform2D;
#[cfg(feature = "wgpu-31")]
use i_slint_core::lengths::PhysicalPx;
#[cfg(feature = "wgpu-31")]
use i_slint_core::partial_renderer::{ChildrenChanges, DirtyRegion};
use i_slint_core::planes::{PlaneCandidate, PlaneChoice};
use i_slint_core::platform::PlatformError;
use i_slint_core::renderer::RendererSealed;
use i_slint_core::window::WindowAdapter;

use crate::{SkiaRenderer, SkiaSharedContext};

/// Use the Skia renderer with WGPU when implementing a custom Slint platform where you want the
/// scene to be rendered into a WGPU texture. The rendering is done using the
/// [Skia](https://skia.org/) library with platform-native GPU acceleration.
///
/// This is the Skia equivalent of `FemtoVGWGPURenderer`, offering superior font rendering
/// quality through platform-native text rasterizers.
///
/// This type is generic over the wgpu version, one instantiation per enabled
/// `unstable-wgpu-*` feature. Use it through the version-specific alias,
/// `SkiaWGPU30Renderer` for wgpu 30 or `SkiaWGPU31Renderer` for wgpu 31.
///
/// Rendering notifier callbacks registered via
/// [`Window::set_rendering_notifier()`](i_slint_core::api::Window::set_rendering_notifier)
/// will receive the `GraphicsAPI` variant of the renderer's wgpu version,
/// such as `GraphicsAPI::WGPU30`, with the renderer's instance, device, and queue.
pub struct SkiaWGPURendererGeneric<Surface> {
    renderer: SkiaRenderer,
    _surface: std::marker::PhantomData<Surface>,
}

/// Renders into wgpu 30 textures. Available with the `unstable-wgpu-30` feature;
/// the matching wgpu API types are re-exported in the `slint::wgpu_30` module.
#[cfg(feature = "wgpu-30")]
pub type SkiaWGPU30Renderer = SkiaWGPURendererGeneric<crate::wgpu_30_surface::WGPUSurface>;

/// Renders into wgpu 31 textures. Available with the `unstable-wgpu-31` feature;
/// the matching wgpu API types are re-exported in the `slint::wgpu_31` module.
#[cfg(feature = "wgpu-31")]
pub type SkiaWGPU31Renderer = SkiaWGPURendererGeneric<crate::wgpu_31_surface::WGPUSurface>;

/// Deprecated alias for [`SkiaWGPU30Renderer`].
///
/// Use the versioned name instead.
/// It doesn't change meaning when another `unstable-wgpu-*` feature gets enabled elsewhere
/// in the dependency graph.
#[deprecated(since = "1.18.0", note = "Use `SkiaWGPU30Renderer` instead")]
#[cfg(feature = "wgpu-30")]
pub type SkiaWGPURenderer = SkiaWGPU30Renderer;

impl<Surface: crate::Surface + 'static> SkiaWGPURendererGeneric<Surface> {
    fn new_with_surface(surface: Surface) -> Self {
        let shared_context = SkiaSharedContext::default();
        let renderer = SkiaRenderer::new_with_surface(&shared_context, Box::new(surface));
        Self { renderer, _surface: std::marker::PhantomData }
    }

    // SkiaRenderer owns the surface as a trait object; downcast back to the concrete
    // type for the WGPU-specific fields and methods that `render_to_texture` needs.
    fn surface(&self) -> std::cell::Ref<'_, Surface> {
        std::cell::Ref::map(self.renderer.surface.borrow(), |surface| {
            surface.as_ref().unwrap().as_any().downcast_ref::<Surface>().unwrap()
        })
    }
}

// The version-specific constructors and render entry points below are kept in sync manually,
// like the wgpu_*_surface modules they build on.

#[cfg(feature = "wgpu-30")]
impl SkiaWGPU30Renderer {
    /// Creates a new SkiaWGPU30Renderer.
    ///
    /// The `instance`, `adapter`, `device` and `queue` are the WGPU resources used for rendering.
    /// The `adapter` is needed to determine the GPU backend and create the Skia graphics context.
    ///
    /// The wgpu resources are also provided to rendering notifier callbacks via
    /// [`GraphicsAPI::WGPU30`](i_slint_core::api::GraphicsAPI::WGPU30).
    pub fn new(
        instance: wgpu_30::Instance,
        adapter: wgpu_30::Adapter,
        device: wgpu_30::Device,
        queue: wgpu_30::Queue,
    ) -> Result<Self, PlatformError> {
        use crate::wgpu_30_surface::{Backend, WGPUSurface};

        let backend = Backend::new(&adapter, &device)?;

        let gr_context = backend.make_context(&adapter, &device, &queue).ok_or_else(|| {
            PlatformError::from("Failed to create Skia graphics context from WGPU")
        })?;

        Ok(Self::new_with_surface(WGPUSurface::new_offscreen(
            instance, adapter, device, queue, backend, gr_context,
        )))
    }

    /// Render the scene to the given texture.
    ///
    /// The texture must have `RENDER_ATTACHMENT` usage,
    /// and on Vulkan also `COPY_SRC` and `COPY_DST`, which Skia's Vulkan backend requires.
    /// It must also have a supported format, which depends on the GPU backend:
    /// `Rgba8Unorm` and `Rgba8UnormSrgb` are supported on all backends,
    /// and `Bgra8Unorm` on Metal and Vulkan too.
    pub fn render_to_texture(&self, texture: &wgpu_30::Texture) -> Result<(), PlatformError> {
        let surface = self.surface();
        surface.check_color_target_usage(texture)?;
        self.renderer.invoke_rendering_notifier_setup(&*surface)?;

        let window_adapter = self.renderer.window_adapter()?;
        let window = window_adapter.window();

        let gr_context = &mut surface.gr_context.borrow_mut();

        let mut skia_surface =
            surface.backend.make_surface(gr_context, texture).ok_or_else(|| {
                PlatformError::from("Failed to wrap WGPU texture as Skia render target")
            })?;
        surface.transition_to_color_target(texture);

        let drawn = self.renderer.render_to_canvas(
            skia_surface.canvas(),
            0.,
            (0., 0.),
            Some(gr_context),
            0,
            Some(&*surface),
            window,
            true,
            crate::TargetFrame::default(),
        );
        // Also after a frame that failed, for Skia to know the image's layout in the next one,
        // and to submit Skia's work after the transition it was recorded for.
        let released = surface.backend.release_surface(gr_context, &mut skia_surface);
        let submitted = surface.flush_and_submit(gr_context);
        drawn?;
        released?;
        submitted?;

        Ok(())
    }
}

#[cfg(feature = "wgpu-31")]
impl SkiaWGPU31Renderer {
    /// Creates a new SkiaWGPU31Renderer.
    ///
    /// The `instance`, `adapter`, `device` and `queue` are the WGPU resources used for rendering.
    /// The `adapter` is needed to determine the GPU backend and create the Skia graphics context.
    ///
    /// The wgpu resources are also provided to rendering notifier callbacks via
    /// [`GraphicsAPI::WGPU31`](i_slint_core::api::GraphicsAPI::WGPU31).
    pub fn new(
        instance: wgpu_31::Instance,
        adapter: wgpu_31::Adapter,
        device: wgpu_31::Device,
        queue: wgpu_31::Queue,
    ) -> Result<Self, PlatformError> {
        use crate::wgpu_31_surface::{Backend, WGPUSurface};

        let backend = Backend::new(&adapter, &device)?;

        let gr_context = backend.make_context(&adapter, &device, &queue).ok_or_else(|| {
            PlatformError::from("Failed to create Skia graphics context from WGPU")
        })?;

        Ok(Self::new_with_surface(WGPUSurface::new_offscreen(
            instance, adapter, device, queue, backend, gr_context,
        )))
    }

    /// Render the scene to the given texture.
    ///
    /// The texture must have `RENDER_ATTACHMENT` usage,
    /// and on Vulkan also `COPY_SRC` and `COPY_DST`, which Skia's Vulkan backend requires.
    /// It must have one mip level and one array layer.
    /// It must also have a supported format, which depends on the GPU backend:
    /// `Rgba8Unorm` and `Rgba8UnormSrgb` are supported on all backends,
    /// and `Bgra8Unorm` on Metal and Vulkan too.
    pub fn render_to_texture(&self, texture: &wgpu_31::Texture) -> Result<(), PlatformError> {
        self.render_to_target_transformed(
            &self.render_target(texture)?,
            0,
            0.,
            (0., 0.),
            None,
            None,
        )?;

        // SAFETY: Skia cleared the whole texture before drawing,
        // since `render_target` only accepts a single mip level and layer.
        // Otherwise wgpu would clear it on its next use, since it can't see Skia's writes.
        unsafe { texture.mark_externally_initialized() };

        Ok(())
    }
}

/// A wgpu texture that [`SkiaWGPU31RendererExt::render_target`] wrapped for Skia to draw into.
/// Drop it before the renderer that made it, so that the Skia surface is freed
/// while the renderer's Skia context and the wgpu device still exist.
#[doc(hidden)]
#[cfg(feature = "wgpu-31")]
pub struct SkiaWGPU31RenderTarget {
    /// Declared before `texture`, whose image it wraps, to be dropped first.
    surface: skia_safe::Surface,
    texture: wgpu_31::Texture,
}

/// Shows layers on display planes, for [`SkiaWGPU31RendererExt::render_to_target_transformed`].
#[doc(hidden)]
#[cfg(feature = "wgpu-31")]
pub trait SkiaWGPU31Planes {
    /// Picks the `candidates` to show on planes.
    /// Renders the layers whose planes need it with `painter`.
    fn show(
        &mut self,
        candidates: &[PlaneCandidate],
        painter: &mut SkiaWGPU31LayerPainter,
    ) -> Result<PlaneChoice, PlatformError>;

    /// After [`Self::show`] chose a [`PlaneChoice::split`],
    /// renders what the window paints after it into the plane above it with
    /// [`SkiaWGPU31LayerPainter::paint_above`], as needed.
    /// `changed` is what changed in the window in this frame, in window coordinates.
    fn paint_above(
        &mut self,
        changed: &DirtyRegion,
        painter: &mut SkiaWGPU31LayerPainter,
    ) -> Result<(), PlatformError>;
}

/// [`SkiaWGPU31Planes`] for the renderer's frame.
#[cfg(feature = "wgpu-31")]
struct PlaneAssigner<'a> {
    planes: &'a mut dyn SkiaWGPU31Planes,
    surface: &'a crate::wgpu_31_surface::WGPUSurface,
}

#[cfg(feature = "wgpu-31")]
impl crate::PlaneAssigner for PlaneAssigner<'_> {
    fn show(
        &mut self,
        candidates: &[PlaneCandidate],
        painter: &crate::LayerPainter,
        gr_context: &mut skia_safe::gpu::DirectContext,
    ) -> Result<PlaneChoice, PlatformError> {
        let surface = self.surface;
        self.planes.show(candidates, &mut SkiaWGPU31LayerPainter { painter, surface, gr_context })
    }

    fn paint_above(
        &mut self,
        changed: &DirtyRegion,
        painter: &crate::LayerPainter,
        gr_context: &mut skia_safe::gpu::DirectContext,
    ) -> Result<(), PlatformError> {
        let surface = self.surface;
        self.planes
            .paint_above(changed, &mut SkiaWGPU31LayerPainter { painter, surface, gr_context })
    }
}

/// Renders layers for [`SkiaWGPU31Planes::show`].
#[doc(hidden)]
#[cfg(feature = "wgpu-31")]
pub struct SkiaWGPU31LayerPainter<'a> {
    painter: &'a crate::LayerPainter<'a>,
    surface: &'a crate::wgpu_31_surface::WGPUSurface,
    gr_context: &'a mut skia_safe::gpu::DirectContext,
}

#[cfg(feature = "wgpu-31")]
impl SkiaWGPU31LayerPainter<'_> {
    /// Like [`SkiaWGPU31RendererExt::render_target`], for targets to paint layers into.
    pub fn render_target(
        &mut self,
        texture: &wgpu_31::Texture,
    ) -> Result<SkiaWGPU31RenderTarget, PlatformError> {
        self.surface.check_color_target(texture)?;
        let skia_surface =
            self.surface.backend.make_surface(self.gr_context, texture).ok_or_else(|| {
                PlatformError::from("Failed to wrap WGPU texture as Skia render target")
            })?;
        Ok(SkiaWGPU31RenderTarget { surface: skia_surface, texture: texture.clone() })
    }

    /// The window's scale factor, which maps the candidates' logical rectangles to pixels.
    pub fn scale_factor(&self) -> f32 {
        self.painter.scale_factor()
    }

    /// What changed in the children of `candidate`'s layer since they last rendered.
    /// Once asked, the changes count as rendered:
    /// repaint them if the layer shows on a plane in this frame.
    pub fn changes(&mut self, candidate: &PlaneCandidate) -> ChildrenChanges {
        self.painter.changes(candidate)
    }

    /// Renders the children of `candidate`'s layer into `target`,
    /// with `transform` mapping the window's pixels to the target's.
    /// With `region`, from [`ChildrenChanges::region_to_repaint`], it repaints only that.
    /// Skia draws when the frame's rendering submits its work.
    pub fn paint(
        &mut self,
        target: &SkiaWGPU31RenderTarget,
        candidate: &PlaneCandidate,
        transform: &Transform2D<f32, PhysicalPx, PhysicalPx>,
        region: Option<&DirtyRegion>,
    ) -> Result<(), PlatformError> {
        self.surface.transition_to_color_target(&target.texture);
        let mut skia_surface = target.surface.clone();
        self.painter.paint(skia_surface.canvas(), candidate, transform, region);
        self.surface.backend.release_surface(self.gr_context, &mut skia_surface)
    }

    /// Renders what the window paints after `split`'s layer into `target`,
    /// other than the layers on planes,
    /// with `transform` mapping the window's pixels to the target's.
    /// With `region`, in window coordinates, it repaints only that.
    /// Skia draws when the frame's rendering submits its work.
    pub fn paint_above(
        &mut self,
        target: &SkiaWGPU31RenderTarget,
        split: &PlaneCandidate,
        transform: &Transform2D<f32, PhysicalPx, PhysicalPx>,
        region: Option<&DirtyRegion>,
    ) -> Result<(), PlatformError> {
        self.surface.transition_to_color_target(&target.texture);
        let mut skia_surface = target.surface.clone();
        self.painter.paint_above(skia_surface.canvas(), &split.layer, transform, region);
        self.surface.backend.release_surface(self.gr_context, &mut skia_surface)
    }
}

/// Rendering for Slint's own backends.
/// `slint` doesn't re-export this trait, so it isn't part of the public API.
#[doc(hidden)]
#[cfg(feature = "wgpu-31")]
pub trait SkiaWGPU31RendererExt {
    /// Wraps `texture` to render into it frame after frame,
    /// under the same requirements as [`SkiaWGPU31Renderer::render_to_texture`].
    ///
    /// Wrapping makes Skia create a Vulkan framebuffer, which is slow with some drivers.
    /// `render_to_texture` does it every time.
    fn render_target(
        &self,
        texture: &wgpu_31::Texture,
    ) -> Result<SkiaWGPU31RenderTarget, PlatformError>;

    /// Like [`SkiaWGPU31Renderer::render_to_texture`], but renders into `target`,
    /// and rotates the scene by `rotation_angle_degrees` around the origin
    /// and then moves it by `translation`,
    /// for a screen mounted in a different orientation than the window's.
    ///
    /// `back_buffer_age` is how many frames ago the frame that `target` holds was rendered,
    /// or 0 when that's unknown, as in `EGL_EXT_buffer_age`.
    /// With partial rendering enabled, only what changed since then is repainted.
    ///
    /// With `planes`, the layers that it shows on display planes
    /// are left out of `target`.
    /// Layers show on planes only with partial rendering enabled.
    ///
    /// With `ready_target`, the frame leaves `target` alone when nothing in the window changed
    /// since the last frame drawn, so that the caller can show that one again.
    /// Otherwise, it calls `ready_target` before it draws into `target`.
    /// A frame that leaves `target` alone doesn't count for `back_buffer_age`.
    /// Returns whether the frame drew into `target`.
    fn render_to_target_transformed(
        &self,
        target: &SkiaWGPU31RenderTarget,
        back_buffer_age: u8,
        rotation_angle_degrees: f32,
        translation: (f32, f32),
        planes: Option<&mut dyn SkiaWGPU31Planes>,
        ready_target: Option<&mut dyn FnMut() -> Result<(), PlatformError>>,
    ) -> Result<bool, PlatformError>;

    /// Repaints only what changed in each frame,
    /// for targets whose age [`Self::render_to_target_transformed`] gets.
    fn enable_partial_rendering(&mut self);
}

#[doc(hidden)]
#[cfg(feature = "wgpu-31")]
impl SkiaWGPU31RendererExt for SkiaWGPU31Renderer {
    fn render_target(
        &self,
        texture: &wgpu_31::Texture,
    ) -> Result<SkiaWGPU31RenderTarget, PlatformError> {
        let surface = self.surface();
        surface.check_color_target(texture)?;
        let gr_context = &mut surface.gr_context.borrow_mut();
        let skia_surface = surface.backend.make_surface(gr_context, texture).ok_or_else(|| {
            PlatformError::from("Failed to wrap WGPU texture as Skia render target")
        })?;
        Ok(SkiaWGPU31RenderTarget { surface: skia_surface, texture: texture.clone() })
    }

    fn render_to_target_transformed(
        &self,
        target: &SkiaWGPU31RenderTarget,
        back_buffer_age: u8,
        rotation_angle_degrees: f32,
        translation: (f32, f32),
        planes: Option<&mut dyn SkiaWGPU31Planes>,
        ready_target: Option<&mut dyn FnMut() -> Result<(), PlatformError>>,
    ) -> Result<bool, PlatformError> {
        let surface = self.surface();
        self.renderer.invoke_rendering_notifier_setup(&*surface)?;

        let window_adapter = self.renderer.window_adapter()?;
        let window = window_adapter.window();

        let gr_context = &mut surface.gr_context.borrow_mut();

        let mut skia_surface = target.surface.clone();
        let drawn = std::cell::Cell::new(false);
        let ready = |canvas: &skia_safe::Canvas| {
            drawn.set(true);
            surface.transition_to_color_target(&target.texture);
            // A frame of unknown age gets repainted in full, which
            // `SkiaWGPU31Renderer::render_to_texture` relies on to mark the texture initialized.
            if back_buffer_age == 0 {
                canvas.clear(skia_safe::Color::TRANSPARENT);
            }
        };
        let mut ready_when_drawn = ready_target.map(|ready_target| {
            move |canvas: &skia_safe::Canvas| {
                ready_target()?;
                ready(canvas);
                Ok(())
            }
        });

        // The next frame for this target draws with the same canvas,
        // which must not keep this frame's rotation and translation.
        let canvas = skia_surface.canvas();
        if ready_when_drawn.is_none() {
            ready(canvas);
        }
        canvas.save();
        let mut assign_planes = planes.map(|planes| PlaneAssigner { planes, surface: &surface });
        let rendered = self.renderer.render_to_canvas(
            canvas,
            rotation_angle_degrees,
            translation,
            Some(gr_context),
            back_buffer_age,
            Some(&*surface),
            window,
            true,
            crate::TargetFrame {
                planes: assign_planes
                    .as_mut()
                    .map(|assign| assign as &mut dyn crate::PlaneAssigner),
                ready_target: ready_when_drawn
                    .as_mut()
                    .map(|ready| ready as &mut crate::ReadyTarget),
            },
        );
        canvas.restore();
        let drawn = drawn.get();
        // Also after a frame that failed, for Skia to know the image's layout in the next one,
        // and to submit Skia's work after the transition it was recorded for.
        let released = if drawn {
            surface.backend.release_surface(gr_context, &mut skia_surface)
        } else {
            Ok(())
        };
        let submitted = surface.flush_and_submit(gr_context);
        rendered?;
        released?;
        submitted?;

        Ok(drawn)
    }

    fn enable_partial_rendering(&mut self) {
        crate::SkiaRendererExt::enable_partial_rendering(&mut self.renderer);
    }
}

#[doc(hidden)]
impl<Surface> RendererSealed for SkiaWGPURendererGeneric<Surface> {
    fn text_layout_cache(
        &self,
    ) -> Option<&i_slint_core::textlayout::sharedparley::TextLayoutCache> {
        RendererSealed::text_layout_cache(&self.renderer)
    }

    fn set_rendering_notifier(
        &self,
        callback: Box<dyn i_slint_core::api::RenderingNotifier>,
    ) -> Result<(), i_slint_core::api::SetRenderingNotifierError> {
        self.renderer.set_rendering_notifier(callback)
    }

    fn free_graphics_resources(
        &self,
        component: i_slint_core::item_tree::ItemTreeRef,
        items: &mut dyn Iterator<Item = Pin<i_slint_core::items::ItemRef<'_>>>,
    ) -> Result<(), PlatformError> {
        self.renderer.free_graphics_resources(component, items)
    }

    fn set_window_adapter(&self, window_adapter: &Rc<dyn WindowAdapter>) {
        self.renderer.set_window_adapter(window_adapter)
    }

    fn window_adapter(&self) -> Option<Rc<dyn WindowAdapter>> {
        RendererSealed::window_adapter(&self.renderer)
    }

    fn resize(&self, size: i_slint_core::api::PhysicalSize) -> Result<(), PlatformError> {
        self.renderer.resize(size)
    }

    fn take_snapshot(
        &self,
    ) -> Result<
        i_slint_core::graphics::SharedPixelBuffer<i_slint_core::graphics::Rgba8Pixel>,
        PlatformError,
    > {
        self.renderer.take_snapshot()
    }

    fn mark_dirty_region(&self, region: i_slint_core::partial_renderer::DirtyRegion) {
        self.renderer.mark_dirty_region(region)
    }

    fn supports_transformations(&self) -> bool {
        self.renderer.supports_transformations()
    }
}

// Assert the consumer-visible signatures of every renderer name. Building the crate only
// compiles the definitions; these coercions prove the intended calls resolve, in particular
// that the deprecated `SkiaWGPURenderer::new` stays unambiguous with both wgpu features enabled.
#[cfg(test)]
mod signature_tests {
    use super::*;

    #[cfg(feature = "wgpu-30")]
    const _: fn(
        wgpu_30::Instance,
        wgpu_30::Adapter,
        wgpu_30::Device,
        wgpu_30::Queue,
    ) -> Result<SkiaWGPU30Renderer, PlatformError> = SkiaWGPU30Renderer::new;
    #[cfg(feature = "wgpu-30")]
    const _: fn(&SkiaWGPU30Renderer, &wgpu_30::Texture) -> Result<(), PlatformError> =
        SkiaWGPU30Renderer::render_to_texture;

    #[cfg(feature = "wgpu-31")]
    const _: fn(
        wgpu_31::Instance,
        wgpu_31::Adapter,
        wgpu_31::Device,
        wgpu_31::Queue,
    ) -> Result<SkiaWGPU31Renderer, PlatformError> = SkiaWGPU31Renderer::new;
    #[cfg(feature = "wgpu-31")]
    const _: fn(&SkiaWGPU31Renderer, &wgpu_31::Texture) -> Result<(), PlatformError> =
        SkiaWGPU31Renderer::render_to_texture;

    #[cfg(feature = "wgpu-30")]
    #[allow(deprecated)]
    const _: fn(
        wgpu_30::Instance,
        wgpu_30::Adapter,
        wgpu_30::Device,
        wgpu_30::Queue,
    ) -> Result<SkiaWGPURenderer, PlatformError> = SkiaWGPURenderer::new;
}
