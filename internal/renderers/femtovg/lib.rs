// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

#![doc = include_str!("README.md")]
#![doc(html_logo_url = "https://slint.dev/logo/slint-logo-square-light.svg")]
#![cfg_attr(slint_nightly_test, feature(non_exhaustive_omitted_patterns_lint))]
#![cfg_attr(slint_nightly_test, warn(non_exhaustive_omitted_patterns))]

use std::cell::{Cell, RefCell};
use std::num::NonZeroU32;
use std::pin::Pin;
use std::rc::{Rc, Weak};

use i_slint_core::Brush;
use i_slint_core::api::{RenderingNotifier, RenderingState, SetRenderingNotifierError};
use i_slint_core::graphics::SharedPixelBuffer;
use i_slint_core::graphics::{BorderRadius, Rgba8Pixel};
use i_slint_core::graphics::{euclid, rendering_metrics_collector::RenderingMetricsCollector};
use i_slint_core::item_rendering::ItemRenderer;
use i_slint_core::item_tree::{ItemRc, ItemTreeWeak, ItemWeak};
use i_slint_core::lengths::{LogicalRect, PhysicalPx, ScaleFactor};
use i_slint_core::partial_renderer::{
    ChildrenChanges, DirtyRegion, PartialRenderer, PartialRenderingState,
};
use i_slint_core::planes::PlaneCandidate;
use i_slint_core::platform::PlatformError;
use i_slint_core::renderer::{DrawOutcome, RendererSealed};
use i_slint_core::textlayout::sharedparley;
use i_slint_core::window::{WindowAdapter, WindowInner};
use images::TextureImporter;

type PhysicalLength = euclid::Length<f32, PhysicalPx>;
type PhysicalRect = euclid::Rect<f32, PhysicalPx>;
type PhysicalSize = euclid::Size2D<f32, PhysicalPx>;
type PhysicalPoint = euclid::Point2D<f32, PhysicalPx>;
type PhysicalBorderRadius = BorderRadius<f32, PhysicalPx>;
type PhysicalTransform = euclid::Transform2D<f32, PhysicalPx, PhysicalPx>;

use self::itemrenderer::CanvasRc;

mod font_cache;
mod images;
mod itemrenderer;
#[cfg(feature = "opengl")]
pub mod opengl;
#[cfg(feature = "wgpu-31")]
pub mod wgpu;
#[cfg(feature = "wgpu-31")]
pub use wgpu::{
    FemtoVGWGPULayerPainter, FemtoVGWGPUPlanes, FemtoVGWGPURenderer, FemtoVGWGPURendererExt,
};

pub trait WindowSurface<R: femtovg::Renderer> {
    fn render_output(&self) -> impl Into<R::RenderOutput>;
    /// Return [`femtovg::RenderTarget::Image`] to redirect the frame when
    /// [`Self::render_output`] cannot select an offscreen target, as for OpenGL, which
    /// renders into whatever framebuffer is bound.
    fn initial_render_target(&self) -> femtovg::RenderTarget {
        femtovg::RenderTarget::Screen
    }
}

/// Call after every [`femtovg::Canvas::set_size`], which queues a `SetRenderTarget(Screen)` of
/// its own without updating the cached target. [`femtovg::Canvas::set_render_target`] does
/// nothing when the target matches that cache, so switch through `Screen` to force the frame's
/// target to be queued again.
fn select_render_target<R: femtovg::Renderer>(
    canvas: &mut femtovg::Canvas<R>,
    target: femtovg::RenderTarget,
) {
    if target != femtovg::RenderTarget::Screen {
        canvas.set_render_target(femtovg::RenderTarget::Screen);
        canvas.set_render_target(target);
    }
}

/// Result of [`GraphicsBackend::begin_surface_rendering`]. `Skipped` carries the reason,
/// which propagates to the caller so it can decide whether to re-arm a redraw.
pub enum BeginRendering<S> {
    Acquired(S),
    /// Always [`DrawOutcome::Occluded`] or [`DrawOutcome::Timeout`].
    Skipped(DrawOutcome),
}

/// Shows layers on display planes for a frame.
///
/// Given the frame's [`PlaneCandidate`]s, it picks the ones to show,
/// renders those that need it into their planes' buffers with the [`LayerPainter`],
/// and returns the picked ones' indices.
/// The frame leaves them out.
pub(crate) type PlaneAssigner<'a, B> =
    dyn FnMut(&[PlaneCandidate], &LayerPainter<'_, B>) -> Result<Vec<usize>, PlatformError> + 'a;

/// What a frame that renders into one of a backend's targets does besides drawing.
pub(crate) struct TargetFrame<'a, B: GraphicsBackend> {
    /// How many frames ago the target's contents were drawn, or 0 when that's unknown.
    /// With one, the frame repaints only what changed, if partial rendering is enabled.
    pub back_buffer_age: Option<u8>,
    /// With one, the frame leaves the target alone when nothing changed since the last frame
    /// drawn, and doesn't count for the age of buffers.
    /// Otherwise, it calls this one before it draws.
    pub ready_target: Option<&'a mut dyn FnMut() -> Result<(), PlatformError>>,
    /// Picks the layers that display planes show, for frames that repaint only what changed.
    pub planes: Option<&'a mut PlaneAssigner<'a, B>>,
}

impl<B: GraphicsBackend> Default for TargetFrame<'_, B> {
    fn default() -> Self {
        Self { back_buffer_age: None, ready_target: None, planes: None }
    }
}

/// Renders layers for [`PlaneAssigner`].
#[cfg_attr(not(feature = "wgpu-31"), allow(dead_code))]
pub(crate) struct LayerPainter<'a, B: GraphicsBackend> {
    renderer: &'a FemtoVGRenderer<B>,
    canvas: &'a CanvasRc<B::Renderer>,
    window: &'a i_slint_core::api::Window,
    partial_rendering_state: &'a PartialRenderingState,
    /// The layers that [`Self::changes`] walked, with what changed in them.
    walked: RefCell<Vec<(ItemRc, DirtyRegion)>>,
}

#[cfg_attr(not(feature = "wgpu-31"), allow(dead_code))]
impl<B: GraphicsBackend> LayerPainter<'_, B> {
    pub(crate) fn scale_factor(&self) -> f32 {
        self.window.scale_factor()
    }

    /// What changed in the children of `candidate`'s layer since they last rendered.
    pub(crate) fn changes(&self, candidate: &PlaneCandidate) -> ChildrenChanges {
        let changes = self
            .partial_rendering_state
            .children_changes::<itemrenderer::GLItemRenderer<'_, B::Renderer>>(
                &WindowInner::from_pub(self.window).window_adapter(),
                &candidate.layer,
                candidate.origin,
                candidate.rect,
            );
        let changed = changes.changed().translate(candidate.origin.to_vector());
        self.walked.borrow_mut().push((candidate.layer.clone(), changed));
        changes
    }

    /// Renders the children of `candidate`'s layer into `output` of `size` pixels,
    /// with `transform` mapping the window's pixels to the output's.
    /// With `region`, in the children's coordinates, it repaints only that.
    pub(crate) fn paint(
        &self,
        output: impl Into<<B::Renderer as femtovg::Renderer>::RenderOutput>,
        size: i_slint_core::api::PhysicalSize,
        candidate: &PlaneCandidate,
        transform: &PhysicalTransform,
        region: Option<&DirtyRegion>,
    ) {
        let renderer = self.renderer;
        let scale_factor = ScaleFactor::new(self.scale_factor());
        let offset = candidate.origin.to_vector();
        let pixels = match region {
            Some(region) => (region.bounding_rect().translate(offset) * scale_factor).round_out(),
            None => (candidate.rect * scale_factor).round_out(),
        };
        {
            let mut canvas = self.canvas.borrow_mut();
            canvas.set_size(size.width, size.height, scale_factor.get().ceil());
            canvas.reset();
            canvas.set_transform(&femtovg::Transform2D::new(
                transform.m11,
                transform.m12,
                transform.m21,
                transform.m22,
                transform.m31,
                transform.m32,
            ));
            let (x, y, width, height) = match region {
                Some(_) => device_rect(&canvas.transform(), pixels, size),
                None => (0, 0, size.width, size.height),
            };
            canvas.clear_rect(x, y, width, height, femtovg::Color::rgba(0, 0, 0, 0));
        }
        let window_size = self.window.size();
        let item_renderer = itemrenderer::GLItemRenderer::new(
            self.canvas,
            &renderer.graphics_cache,
            &renderer.layer_cache,
            &renderer.texture_cache,
            &renderer.box_shadow_cache,
            &renderer.text_layout_cache,
            self.window,
            window_size.width,
            window_size.height,
            femtovg::RenderTarget::Screen,
        );
        let mut partial_renderer =
            self.partial_rendering_state.create_partial_renderer(item_renderer);
        partial_renderer.dirty_region = (pixels / scale_factor).into();
        partial_renderer.actual_renderer.clip_to_pixels(pixels);
        partial_renderer.translate(offset);
        i_slint_core::item_rendering::render_item_children(
            &mut partial_renderer,
            candidate.layer.item_tree(),
            candidate.layer.index() as isize,
            &WindowInner::from_pub(self.window).window_adapter(),
        );
        let commands = self.canvas.borrow_mut().flush_to_output(output);
        renderer.graphics_backend.submit_commands(commands);
        drop(partial_renderer);
    }
}

/// The item renderer of a frame, which repaints everything or only what changed.
enum Renderer<'a, R: femtovg::Renderer + TextureImporter> {
    Full(itemrenderer::GLItemRenderer<'a, R>),
    /// With the pixels to repaint.
    Partial(PartialRenderer<'a, itemrenderer::GLItemRenderer<'a, R>>, PhysicalRect),
}

impl<'a, R: femtovg::Renderer + TextureImporter> Renderer<'a, R> {
    fn as_item_renderer(&mut self) -> &mut dyn ItemRenderer {
        match self {
            Self::Full(renderer) => renderer,
            Self::Partial(renderer, _) => renderer,
        }
    }

    fn inner(&self) -> &itemrenderer::GLItemRenderer<'a, R> {
        match self {
            Self::Full(renderer) => renderer,
            Self::Partial(renderer, _) => &renderer.actual_renderer,
        }
    }

    /// The pixels the frame repaints, or `None` for all of them.
    fn repainted(&self) -> Option<PhysicalRect> {
        match self {
            Self::Full(_) => None,
            Self::Partial(_, pixels) => Some(*pixels),
        }
    }
}

/// `pixels` after `transform`, as `clear_rect` takes it: `(x, y, width, height)` in the surface.
fn device_rect(
    transform: &femtovg::Transform2D,
    pixels: PhysicalRect,
    surface_size: i_slint_core::api::PhysicalSize,
) -> (u32, u32, u32, u32) {
    let corners =
        [pixels.min(), pixels.max()].map(|corner| transform.transform_point(corner.x, corner.y));
    let clamp = |value: f32, max: u32| (value.round().max(0.) as u32).min(max);
    let (x0, x1) = (corners[0].0, corners[1].0);
    let (y0, y1) = (corners[0].1, corners[1].1);
    let left = clamp(x0.min(x1), surface_size.width);
    let top = clamp(y0.min(y1), surface_size.height);
    let right = clamp(x0.max(x1), surface_size.width);
    let bottom = clamp(y0.max(y1), surface_size.height);
    (left, top, right - left, bottom - top)
}

pub trait GraphicsBackend {
    type Renderer: femtovg::Renderer + TextureImporter;
    type WindowSurface: WindowSurface<Self::Renderer>;
    const NAME: &'static str;
    fn new_suspended() -> Self;
    fn clear_graphics_context(&self);
    fn begin_surface_rendering(
        &self,
    ) -> Result<BeginRendering<Self::WindowSurface>, Box<dyn std::error::Error + Send + Sync>>;
    fn submit_commands(&self, commands: <Self::Renderer as femtovg::Renderer>::CommandBuffer);
    fn present_surface(
        &self,
        surface: Self::WindowSurface,
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>>;
    fn with_graphics_api<R>(
        &self,
        callback: impl FnOnce(Option<i_slint_core::api::GraphicsAPI<'_>>) -> R,
    ) -> Result<R, i_slint_core::platform::PlatformError>;
    /// This function is called by the renderers when the surface needs to be resized, typically
    /// in response to the windowing system notifying of a change in the window system.
    /// For most implementations this is a no-op, with the exception for wayland for example.
    fn resize(
        &self,
        width: NonZeroU32,
        height: NonZeroU32,
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>>;

    /// Redirect the full frame drawn by `render` offscreen and read back its pixels, using
    /// `canvas` if this backend reads back through it. `width` and `height` are the window
    /// size, guaranteed non-zero by the caller.
    /// Return `None` if this backend does not support `take_snapshot`.
    fn take_snapshot_pixels(
        &self,
        _canvas: Option<CanvasRc<Self::Renderer>>,
        _width: u32,
        _height: u32,
        _render: &dyn Fn() -> Result<(), PlatformError>,
    ) -> Option<Result<SharedPixelBuffer<Rgba8Pixel>, PlatformError>> {
        None
    }
}

/// Use the FemtoVG renderer when implementing a custom Slint platform where you deliver events to
/// Slint and want the scene to be rendered using OpenGL. The rendering is done using the [FemtoVG](https://github.com/femtovg/femtovg)
/// library.
pub struct FemtoVGRenderer<B: GraphicsBackend> {
    maybe_window_adapter: RefCell<Option<Weak<dyn WindowAdapter>>>,
    rendering_notifier: RefCell<Option<Box<dyn RenderingNotifier>>>,
    canvas: RefCell<Option<CanvasRc<B::Renderer>>>,
    graphics_cache: itemrenderer::ItemGraphicsCache<B::Renderer>,
    layer_cache: itemrenderer::LayerCache<B::Renderer>,
    texture_cache: RefCell<images::TextureCache<B::Renderer>>,
    box_shadow_cache: itemrenderer::FemtovgBoxShadowCache<B::Renderer>,
    text_layout_cache: sharedparley::TextLayoutCache,
    rendering_metrics_collector: RefCell<Option<Rc<RenderingMetricsCollector>>>,
    rendering_first_time: Cell<bool>,
    partial_rendering_state: Option<PartialRenderingState>,
    /// The dirty regions of the last frames, most recent first.
    /// A buffer of age n misses the first n - 1, so ages above 4 get a full repaint.
    dirty_region_history: RefCell<[DirtyRegion; 3]>,
    /// The layers that display planes showed in the last frame.
    layers_on_planes: RefCell<Vec<ItemWeak>>,
    // Last field, so that it's dropped last and for example the OpenGL context exists and is current when destroying the FemtoVG canvas
    graphics_backend: B,
}

impl<B: GraphicsBackend> FemtoVGRenderer<B> {
    #[cfg(feature = "wgpu-31")]
    pub(crate) fn new_internal(graphics_backend: B) -> Self {
        Self {
            maybe_window_adapter: Default::default(),
            rendering_notifier: Default::default(),
            canvas: RefCell::new(None),
            graphics_cache: Default::default(),
            layer_cache: Default::default(),
            texture_cache: Default::default(),
            box_shadow_cache: Default::default(),
            text_layout_cache: Default::default(),
            rendering_metrics_collector: Default::default(),
            rendering_first_time: Cell::new(true),
            partial_rendering_state: None,
            dirty_region_history: Default::default(),
            layers_on_planes: Default::default(),
            graphics_backend,
        }
    }

    /// Render the scene using OpenGL.
    pub fn render(&self) -> Result<(), i_slint_core::platform::PlatformError> {
        self.internal_render_transformed(
            0.,
            (0., 0.),
            self.window_adapter()?.window().size(),
            TargetFrame::default(),
        )
        .map(|_| ())
    }

    fn can_draw(&self, window_size: i_slint_core::api::PhysicalSize) -> bool {
        window_size.width > 0 && window_size.height > 0 && self.canvas.borrow().is_some()
    }

    fn internal_render_transformed(
        &self,
        rotation_angle_degrees: f32,
        translation: (f32, f32),
        surface_size: i_slint_core::api::PhysicalSize,
        target_frame: TargetFrame<'_, B>,
    ) -> Result<(DrawOutcome, bool), i_slint_core::platform::PlatformError> {
        let surface = match self.graphics_backend.begin_surface_rendering()? {
            BeginRendering::Acquired(s) => s,
            BeginRendering::Skipped(outcome) => return Ok((outcome, false)),
        };
        let render_target = surface.initial_render_target();

        if self.rendering_first_time.take() {
            *self.rendering_metrics_collector.borrow_mut() = RenderingMetricsCollector::new(
                &format!("FemtoVG renderer with {} backend", B::NAME),
            );

            if let Some(callback) = self.rendering_notifier.borrow_mut().as_mut() {
                self.with_graphics_api(|api| {
                    callback.notify(RenderingState::RenderingSetup, &api)
                })?;
            }
        }

        let window_adapter = self.window_adapter()?;
        let window = window_adapter.window();
        let window_size = window.size();

        if !self.can_draw(window_size) {
            return Ok((DrawOutcome::Success, false));
        }

        let window_inner = WindowInner::from_pub(window);
        let scale = window_inner.scale_factor().ceil();
        let TargetFrame { back_buffer_age, mut ready_target, planes } = target_frame;

        let drawn = window_inner
            .draw_contents(|components, post_render| -> Result<bool, PlatformError> {
                // self.canvas is checked for being Some(...) at the beginning of this function
                let canvas = self.canvas.borrow().as_ref().unwrap().clone();

                let window_background_brush =
                    window_inner.window_item().map(|w| w.as_pin_ref().background());

                self.graphics_cache.clear_cache_if_scale_factor_changed(window);
                self.layer_cache.clear_cache_if_scale_factor_changed(window);
                self.box_shadow_cache.clear_cache_if_scale_factor_changed(window);

                let partial_rendering_state =
                    back_buffer_age.and_then(|_| self.partial_rendering_state());
                let layers_on_planes: Vec<ItemRc> = match (planes, partial_rendering_state) {
                    (Some(planes), Some(partial_rendering_state)) => {
                        let candidates =
                            i_slint_core::planes::plane_candidates(window_inner, components);
                        let painter = LayerPainter {
                            renderer: self,
                            canvas: &canvas,
                            window,
                            partial_rendering_state,
                            walked: Default::default(),
                        };
                        let shown: Vec<_> = planes(&candidates, &painter)?
                            .into_iter()
                            .map(|index| candidates[index].layer.clone())
                            .collect();
                        // The window renders what no plane shows, so it repaints what changed there.
                        for (layer, changed) in painter.walked.take() {
                            if !shown.contains(&layer) {
                                partial_rendering_state.mark_dirty_region(changed);
                            }
                        }
                        shown
                    }
                    _ => Vec::new(),
                };
                if let Some(partial_rendering_state) = partial_rendering_state {
                    let shown: Vec<_> = layers_on_planes.iter().map(ItemRc::downgrade).collect();
                    if *self.layers_on_planes.borrow() != shown {
                        // What the window's buffers show beneath the layers changed.
                        partial_rendering_state.force_screen_refresh();
                        *self.layers_on_planes.borrow_mut() = shown;
                    }
                }

                {
                    let mut femtovg_canvas = canvas.borrow_mut();
                    // We pass an integer that is greater than or equal to the scale factor as
                    // dpi / device pixel ratio as the anti-alias of femtovg needs that to draw text clearly.
                    // We need to care about that `ceil()` when calculating metrics.
                    femtovg_canvas.set_size(surface_size.width, surface_size.height, scale);
                    select_render_target(&mut femtovg_canvas, render_target);
                    femtovg_canvas.reset();
                    femtovg_canvas.rotate(rotation_angle_degrees.to_radians());
                    femtovg_canvas.translate(translation.0, translation.1);
                }

                let mut item_renderer = self::itemrenderer::GLItemRenderer::new(
                    &canvas,
                    &self.graphics_cache,
                    &self.layer_cache,
                    &self.texture_cache,
                    &self.box_shadow_cache,
                    &self.text_layout_cache,
                    window,
                    window_size.width,
                    window_size.height,
                    render_target,
                );
                item_renderer.layers_on_planes = &layers_on_planes;

                let logical_window_size = i_slint_core::lengths::logical_size_from_api(
                    window.size().to_logical(window_inner.scale_factor()),
                );
                let mut renderer = match partial_rendering_state {
                    Some(partial_rendering_state) => {
                        let mut partial_renderer =
                            partial_rendering_state.create_partial_renderer(item_renderer);
                        partial_renderer.rendered_elsewhere = &layers_on_planes;
                        let mut dirty_region_history = self.dirty_region_history.borrow_mut();
                        let back_buffer_age = back_buffer_age.unwrap_or(0) as usize;
                        let buffer_dirty_region = if back_buffer_age > 0
                            && back_buffer_age - 1 <= dirty_region_history.len()
                        {
                            dirty_region_history[..back_buffer_age - 1]
                                .iter()
                                .fold(DirtyRegion::default(), |acc, region| acc.union(region))
                        } else {
                            LogicalRect::from_size(logical_window_size).into()
                        };
                        // The application may render anywhere before or after Slint does.
                        if self.rendering_notifier.borrow().is_some() {
                            partial_rendering_state.force_screen_refresh();
                        }
                        let dirty_region_for_this_frame = partial_rendering_state
                            .apply_dirty_region(
                                &mut partial_renderer,
                                components,
                                logical_window_size,
                                Some(buffer_dirty_region),
                            );
                        let overlay_rect = self
                            .rendering_metrics_collector
                            .borrow()
                            .as_ref()
                            .and_then(|collector| collector.overlay_rect());
                        if let Some(overlay_rect) = overlay_rect {
                            partial_renderer.dirty_region.add_rect(overlay_rect);
                        } else if ready_target.is_some()
                            && dirty_region_for_this_frame.iter().next().is_none()
                        {
                            return Ok(false);
                        }
                        dirty_region_history.rotate_right(1);
                        dirty_region_history[0] = dirty_region_for_this_frame;
                        // A single rectangle, since femtovg clips to rectangles only.
                        let scale_factor = ScaleFactor::new(window_inner.scale_factor());
                        let pixels =
                            (partial_renderer.dirty_region.bounding_rect() * scale_factor).round_out();
                        partial_renderer.dirty_region = (pixels / scale_factor).into();
                        Renderer::Partial(partial_renderer, pixels)
                    }
                    None => Renderer::Full(item_renderer),
                };

                if let Some(ready_target) = ready_target.take() {
                    ready_target()?;
                }

                // A gradient that isn't opaque blends over what the target holds, which may
                // be undefined.
                let clear_color =
                    if let Some(Brush::SolidColor(clear_color)) = &window_background_brush {
                        Some(self::itemrenderer::to_femtovg_color(clear_color))
                    } else if window_background_brush.as_ref().is_some_and(|b| !b.is_opaque()) {
                        Some(femtovg::Color::rgba(0, 0, 0, 0))
                    } else {
                        None
                    };
                if let Some(clear_color) = clear_color {
                    let mut femtovg_canvas = canvas.borrow_mut();
                    let (x, y, width, height) = match renderer.repainted() {
                        Some(pixels) => {
                            device_rect(&femtovg_canvas.transform(), pixels, surface_size)
                        }
                        None => (0, 0, surface_size.width, surface_size.height),
                    };
                    femtovg_canvas.clear_rect(x, y, width, height, clear_color);
                }
                if let Renderer::Partial(partial_renderer, pixels) = &mut renderer {
                    partial_renderer.actual_renderer.clip_to_pixels(*pixels);
                }

                if let Some(notifier_fn) = self.rendering_notifier.borrow_mut().as_mut() {
                    let mut femtovg_canvas = canvas.borrow_mut();
                    // For the BeforeRendering rendering notifier callback it's important that this happens *after* clearing
                    // the back buffer, in order to allow the callback to provide its own rendering of the background.
                    // femtovg's clear_rect() will merely schedule a clear call, so flush right away to make it immediate.

                    let commands = femtovg_canvas.flush_to_output(surface.render_output());
                    self.graphics_backend.submit_commands(commands);

                    femtovg_canvas.set_size(surface_size.width, surface_size.height, scale);
                    select_render_target(&mut femtovg_canvas, render_target);
                    drop(femtovg_canvas);

                    self.with_graphics_api(|api| {
                        notifier_fn.notify(RenderingState::BeforeRendering, &api)
                    })?;
                }

                let item_renderer = renderer.as_item_renderer();
                if let Some(window_item_rc) = window_inner.window_item_rc() {
                    let window_item =
                        window_item_rc.downcast::<i_slint_core::items::WindowItem>().unwrap();
                    if let Brush::SolidColor(..) = window_item.as_pin_ref().background() {
                        // clear_rect is called earlier
                    } else {
                        // Draws the window background as gradient
                        item_renderer.draw_rectangle(
                            window_item.as_pin_ref(),
                            &window_item_rc,
                            logical_window_size,
                            &window_item.as_pin_ref().cached_rendering_data,
                        );
                    }
                }

                for (component, origin) in components {
                    if let Some(component) = ItemTreeWeak::upgrade(component) {
                        i_slint_core::item_rendering::render_component_items(
                            &component,
                            item_renderer,
                            *origin,
                            &self.window_adapter()?,
                        );
                    }
                }

                post_render(item_renderer);

                if let Some(collector) = &self.rendering_metrics_collector.borrow().as_ref() {
                    let metrics = renderer.inner().metrics();
                    collector.measure_frame_rendered(renderer.as_item_renderer(), metrics);
                    if collector.refresh_mode()
                        == i_slint_core::graphics::rendering_metrics_collector::RefreshMode::FullSpeed
                        && let Some(partial_rendering_state) = partial_rendering_state
                    {
                        partial_rendering_state.force_screen_refresh();
                    }
                }

                let commands = canvas.borrow_mut().flush_to_output(surface.render_output());
                self.graphics_backend.submit_commands(commands);

                // Delete any images and layer images (and their FBOs) before making the context not current anymore, to
                // avoid GPU memory leaks.
                self.texture_cache.borrow_mut().drain();
                drop(renderer);
                Ok(true)
            })
            .unwrap_or(Ok(false))?;

        if let Some(callback) = self.rendering_notifier.borrow_mut().as_mut() {
            self.with_graphics_api(|api| callback.notify(RenderingState::AfterRendering, &api))?;
        }

        self.graphics_backend.present_surface(surface)?;
        Ok((DrawOutcome::Success, drawn))
    }

    /// The state for partial rendering, unless a rendering notifier may draw anywhere.
    fn partial_rendering_state(&self) -> Option<&PartialRenderingState> {
        self.partial_rendering_state.as_ref()
    }

    fn with_graphics_api(
        &self,
        callback: impl FnOnce(i_slint_core::api::GraphicsAPI<'_>),
    ) -> Result<(), PlatformError> {
        self.graphics_backend.with_graphics_api(|api| callback(api.unwrap()))
    }

    fn window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        self.maybe_window_adapter.borrow().as_ref().and_then(|w| w.upgrade()).ok_or_else(|| {
            "Renderer must be associated with component before use".to_string().into()
        })
    }

    #[cfg(any(feature = "wgpu-31", feature = "opengl"))]
    pub(crate) fn reset_canvas(&self, canvas: CanvasRc<B::Renderer>) {
        *self.canvas.borrow_mut() = canvas.into();
        self.rendering_first_time.set(true);
    }
}

#[doc(hidden)]
impl<B: GraphicsBackend> RendererSealed for FemtoVGRenderer<B> {
    fn text_layout_cache(&self) -> Option<&sharedparley::TextLayoutCache> {
        Some(&self.text_layout_cache)
    }

    fn set_rendering_notifier(
        &self,
        callback: Box<dyn i_slint_core::api::RenderingNotifier>,
    ) -> Result<(), i_slint_core::api::SetRenderingNotifierError> {
        let mut notifier = self.rendering_notifier.borrow_mut();
        if notifier.replace(callback).is_some() {
            Err(SetRenderingNotifierError::AlreadySet)
        } else {
            Ok(())
        }
    }

    fn free_graphics_resources(
        &self,
        component: i_slint_core::item_tree::ItemTreeRef,
        items: &mut dyn Iterator<Item = Pin<i_slint_core::items::ItemRef<'_>>>,
    ) -> Result<(), i_slint_core::platform::PlatformError> {
        self.text_layout_cache.component_destroyed(component);
        if let Some(partial_rendering_state) = self.partial_rendering_state() {
            partial_rendering_state.free_graphics_resources(component, items);
        }
        if !self.graphics_cache.is_empty() || !self.layer_cache.is_empty() {
            self.graphics_backend.with_graphics_api(|_| {
                self.graphics_cache.component_destroyed(component);
                self.layer_cache.component_destroyed(component);
            })?;
        }
        Ok(())
    }

    fn set_window_adapter(&self, window_adapter: &Rc<dyn WindowAdapter>) {
        *self.maybe_window_adapter.borrow_mut() = Some(Rc::downgrade(window_adapter));
        self.text_layout_cache.clear_all();
        if let Some(partial_rendering_state) = self.partial_rendering_state() {
            partial_rendering_state.clear_cache();
        }
        self.graphics_backend
            .with_graphics_api(|_| {
                self.graphics_cache.clear_all();
                self.layer_cache.clear_all();
                self.texture_cache.borrow_mut().clear();
                self.box_shadow_cache.clear();
            })
            .ok();
    }

    fn window_adapter(&self) -> Option<Rc<dyn WindowAdapter>> {
        self.maybe_window_adapter
            .borrow()
            .as_ref()
            .and_then(|window_adapter| window_adapter.upgrade())
    }

    fn resize(&self, size: i_slint_core::api::PhysicalSize) -> Result<(), PlatformError> {
        if let Some((width, height)) = size.width.try_into().ok().zip(size.height.try_into().ok()) {
            self.graphics_backend.resize(width, height)?;
        };
        Ok(())
    }

    fn take_snapshot(&self) -> Result<SharedPixelBuffer<Rgba8Pixel>, PlatformError> {
        let size = self
            .maybe_window_adapter
            .borrow()
            .as_ref()
            .and_then(|w| w.upgrade())
            .map(|a| a.size())
            .unwrap_or_default();
        if size.width == 0 || size.height == 0 {
            return Err("take_snapshot: window size is zero".into());
        }
        let canvas = self.canvas.borrow().as_ref().cloned();
        self.graphics_backend
            .take_snapshot_pixels(canvas, size.width, size.height, &|| self.render())
            .unwrap_or_else(|| Err("take_snapshot is not supported by this FemtoVG backend".into()))
    }

    fn supports_transformations(&self) -> bool {
        true
    }

    fn mark_dirty_region(&self, region: DirtyRegion) {
        if let Some(partial_rendering_state) = self.partial_rendering_state() {
            partial_rendering_state.mark_dirty_region(region);
        }
    }
}

impl<B: GraphicsBackend> Drop for FemtoVGRenderer<B> {
    fn drop(&mut self) {
        self.clear_graphics_context().ok();
    }
}

/// The purpose of this trait is to add internal API that's accessed from the winit/linuxkms backends, but not
/// public (as the trait isn't re-exported).
#[doc(hidden)]
pub trait FemtoVGRendererExt {
    fn new_suspended() -> Self;
    fn clear_graphics_context(&self) -> Result<(), i_slint_core::platform::PlatformError>;
    fn render_transformed(
        &self,
        rotation_angle_degrees: f32,
        translation: (f32, f32),
        surface_size: i_slint_core::api::PhysicalSize,
    ) -> Result<DrawOutcome, i_slint_core::platform::PlatformError>;
}

/// The purpose of this trait is to add internal API specific to the OpenGL renderer that's accessed from the winit
/// backend. In this case, the ability to resume a suspended OpenGL renderer by providing a new context.
#[doc(hidden)]
#[cfg(feature = "opengl")]
pub trait FemtoVGOpenGLRendererExt {
    fn set_opengl_context(
        &self,
        #[cfg(any(not(target_arch = "wasm32"), target_os = "emscripten"))]
        opengl_context: impl opengl::OpenGLInterface + 'static,
        #[cfg(all(target_arch = "wasm32", not(target_os = "emscripten")))]
        html_canvas: web_sys::HtmlCanvasElement,
    ) -> Result<(), i_slint_core::platform::PlatformError>;
}

#[doc(hidden)]
impl<B: GraphicsBackend> FemtoVGRendererExt for FemtoVGRenderer<B> {
    /// Creates a new renderer in suspended state without OpenGL. Any attempts at rendering, etc. will produce an error,
    /// until [`Self::set_opengl_context()`] was called successfully.
    fn new_suspended() -> Self {
        Self {
            maybe_window_adapter: Default::default(),
            rendering_notifier: Default::default(),
            canvas: RefCell::new(None),
            graphics_cache: Default::default(),
            layer_cache: Default::default(),
            texture_cache: Default::default(),
            box_shadow_cache: Default::default(),
            text_layout_cache: Default::default(),
            rendering_metrics_collector: Default::default(),
            rendering_first_time: Cell::new(true),
            partial_rendering_state: None,
            dirty_region_history: Default::default(),
            layers_on_planes: Default::default(),
            graphics_backend: B::new_suspended(),
        }
    }

    fn clear_graphics_context(&self) -> Result<(), i_slint_core::platform::PlatformError> {
        // Ensure the context is current before the renderer is destroyed
        self.graphics_backend.with_graphics_api(|api| {
            // If we've rendered a frame before, then we need to invoke the RenderingTearDown notifier.
            if !self.rendering_first_time.get()
                && api.is_some()
                && let Some(callback) = self.rendering_notifier.borrow_mut().as_mut()
            {
                self.with_graphics_api(|api| {
                    callback.notify(RenderingState::RenderingTeardown, &api)
                })
                .ok();
            }

            self.graphics_cache.clear_all();
            self.layer_cache.clear_all();
            self.texture_cache.borrow_mut().clear();
            self.box_shadow_cache.clear();
        })?;

        self.text_layout_cache.clear_all();

        if let Some(canvas) = self.canvas.borrow_mut().take()
            && Rc::strong_count(&canvas) != 1
        {
            i_slint_core::debug_log!(
                "internal warning: there are canvas references left when destroying the window. OpenGL resources will be leaked."
            )
        }

        self.graphics_backend.clear_graphics_context();

        Ok(())
    }

    fn render_transformed(
        &self,
        rotation_angle_degrees: f32,
        translation: (f32, f32),
        surface_size: i_slint_core::api::PhysicalSize,
    ) -> Result<DrawOutcome, i_slint_core::platform::PlatformError> {
        self.internal_render_transformed(
            rotation_angle_degrees,
            translation,
            surface_size,
            TargetFrame::default(),
        )
        .map(|(outcome, _)| outcome)
    }
}

#[cfg(feature = "opengl")]
impl FemtoVGOpenGLRendererExt for FemtoVGRenderer<opengl::OpenGLBackend> {
    fn set_opengl_context(
        &self,
        #[cfg(any(not(target_arch = "wasm32"), target_os = "emscripten"))]
        opengl_context: impl opengl::OpenGLInterface + 'static,
        #[cfg(all(target_arch = "wasm32", not(target_os = "emscripten")))]
        html_canvas: web_sys::HtmlCanvasElement,
    ) -> Result<(), i_slint_core::platform::PlatformError> {
        self.graphics_backend.set_opengl_context(
            self,
            #[cfg(any(not(target_arch = "wasm32"), target_os = "emscripten"))]
            opengl_context,
            #[cfg(all(target_arch = "wasm32", not(target_os = "emscripten")))]
            html_canvas,
        )
    }
}

#[cfg(feature = "opengl")]
pub type FemtoVGOpenGLRenderer = FemtoVGRenderer<opengl::OpenGLBackend>;
