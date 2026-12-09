// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

// cSpell: ignore upcasting
#![doc = include_str!("README.md")]
#![doc(html_logo_url = "https://slint.dev/logo/slint-logo-square-light.svg")]
#![cfg_attr(slint_nightly_test, feature(non_exhaustive_omitted_patterns_lint))]
#![cfg_attr(slint_nightly_test, warn(non_exhaustive_omitted_patterns))]

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::sync::Arc;

use i_slint_core::Brush;
use i_slint_core::api::{
    GraphicsAPI, PhysicalSize as PhysicalWindowSize, RenderingNotifier, RenderingState,
    SetRenderingNotifierError, Window,
};
use i_slint_core::graphics::RequestedGraphicsAPI;
use i_slint_core::graphics::euclid::{self, Vector2D};
use i_slint_core::graphics::rendering_metrics_collector::RenderingMetricsCollector;
use i_slint_core::graphics::{BorderRadius, SharedPixelBuffer};
use i_slint_core::item_rendering::{ItemCache, ItemRenderer};
use i_slint_core::item_tree::{ItemRc, ItemTreeWeak, ItemWeak};
use i_slint_core::lengths::{LogicalPoint, LogicalRect, PhysicalPx, ScaleFactor};
use i_slint_core::partial_renderer::{DirtyRegion, PartialRenderingState, SplitSide, WindowSplit};
use i_slint_core::planes::{PlaneCandidate, PlaneChoice};
use i_slint_core::platform::PlatformError;
use i_slint_core::renderer::DrawOutcome;
use i_slint_core::textlayout::sharedparley;
use i_slint_core::window::{WindowAdapter, WindowInner};

type PhysicalLength = euclid::Length<f32, PhysicalPx>;
type PhysicalRect = euclid::Rect<f32, PhysicalPx>;
type PhysicalSize = euclid::Size2D<f32, PhysicalPx>;
type PhysicalPoint = euclid::Point2D<f32, PhysicalPx>;
type PhysicalBorderRadius = BorderRadius<f32, PhysicalPx>;
type PhysicalTransform = euclid::Transform2D<f32, PhysicalPx, PhysicalPx>;

mod cached_image;
mod font_cache;
mod itemrenderer;

#[cfg(skia_backend_software)]
pub mod software_surface;

#[cfg(any(not(target_vendor = "apple"), target_os = "macos"))]
pub mod opengl_surface;

#[cfg(skia_wgpu_vulkan)]
mod vulkan_handle;
#[cfg(feature = "wgpu-30")]
pub mod wgpu_30_surface;
#[cfg(feature = "wgpu-31")]
pub mod wgpu_31_surface;
#[cfg(any(feature = "wgpu-30", feature = "wgpu-31"))]
mod wgpu_renderer;
#[cfg(feature = "wgpu-30")]
pub use wgpu_renderer::SkiaWGPU30Renderer;
#[cfg(feature = "wgpu-30")]
#[allow(deprecated)]
pub use wgpu_renderer::SkiaWGPURenderer;
#[cfg(any(feature = "wgpu-30", feature = "wgpu-31"))]
pub use wgpu_renderer::SkiaWGPURendererGeneric;
#[cfg(feature = "wgpu-31")]
pub use wgpu_renderer::{
    SkiaWGPU31LayerPainter, SkiaWGPU31Planes, SkiaWGPU31RenderTarget, SkiaWGPU31Renderer,
    SkiaWGPU31RendererExt,
};

use itemrenderer::to_skia_rect;
pub use skia_safe;

/// Returns the color space for Slint colors, decoded image pixels and raster buffers.
///
/// The components of a `slint::Color` are gamma encoded sRGB, not linear.
/// The same holds for the pixels of decoded images and for the 8-bit buffers Skia renders into,
/// which have no hardware transfer function of their own.
fn srgb_color_space() -> skia_safe::ColorSpace {
    skia_safe::ColorSpace::new_srgb()
}

fn linear_srgb_color_space() -> skia_safe::ColorSpace {
    skia_safe::ColorSpace::new_srgb_linear()
}

/// How a texture's format encodes the values it stores.
// Only WGPU hands us sRGB formats, so `Srgb` is unreachable in a build without it.
#[allow(dead_code)]
#[derive(Clone, Copy)]
pub(crate) enum TextureEncoding {
    /// A UNORM format: the bytes are gamma encoded sRGB and the GPU converts nothing.
    Unorm,
    /// An sRGB format: the GPU decodes when sampling and encodes when storing.
    Srgb,
}

impl TextureEncoding {
    #[cfg(any(feature = "wgpu-30", feature = "wgpu-31"))]
    pub(crate) fn from_format_is_srgb(is_srgb: bool) -> Self {
        if is_srgb { Self::Srgb } else { Self::Unorm }
    }
}

/// Returns the color space to give Skia for a render target.
///
/// An sRGB attachment applies the transfer function when storing, so Skia has to hand it linear
/// values. A UNORM attachment stores what it is given, so Skia keeps working in gamma encoded
/// sRGB and no conversion happens at all.
pub(crate) fn attachment_color_space(encoding: TextureEncoding) -> skia_safe::ColorSpace {
    match encoding {
        TextureEncoding::Srgb => linear_srgb_color_space(),
        TextureEncoding::Unorm => srgb_color_space(),
    }
}

/// Returns the color space to give Skia for a texture it samples from.
///
/// Sampling an sRGB texture decodes the transfer function in hardware, so the values that reach
/// Skia are linear. A UNORM texture is handed over untouched and its bytes are gamma encoded
/// sRGB by convention.
// Outside of WGPU the only caller is the OpenGL texture import, which iOS doesn't compile.
#[allow(dead_code)]
pub(crate) fn sampled_texture_color_space(encoding: TextureEncoding) -> skia_safe::ColorSpace {
    match encoding {
        TextureEncoding::Srgb => linear_srgb_color_space(),
        TextureEncoding::Unorm => srgb_color_space(),
    }
}

/// Describes a raster buffer to Skia, tagged as sRGB.
pub(crate) fn image_info(
    size: impl Into<skia_safe::ISize>,
    color_type: skia_safe::ColorType,
    alpha_type: skia_safe::AlphaType,
) -> skia_safe::ImageInfo {
    skia_safe::ImageInfo::new(size, color_type, alpha_type, srgb_color_space())
}

/// Builds a paint filled with a Slint color.
///
/// A paint holds its color as sRGB, per the `setColor` docs in Skia's `SkPaint.h`, which is the
/// space a `slint::Color` is already in. Skia converts from there to the target when drawing.
pub(crate) fn solid_paint(color: &i_slint_core::Color) -> skia_safe::Paint {
    let mut paint = skia_safe::Paint::default();
    paint.set_color(itemrenderer::to_skia_color(color));
    paint
}

/// Builds a shader of a single Slint color, see [`solid_paint`] for the color space.
pub(crate) fn color_shader(color: &i_slint_core::Color) -> skia_safe::Shader {
    skia_safe::shaders::color(itemrenderer::to_skia_color(color))
}

/// Builds the stops of a gradient, tagged as sRGB.
pub(crate) fn gradient_colors<'a>(
    colors: &'a [skia_safe::Color4f],
    pos: &'a [f32],
) -> skia_safe::gradient::Colors<'a> {
    skia_safe::gradient::Colors::new(
        colors,
        Some(pos),
        skia_safe::TileMode::Clamp,
        srgb_color_space(),
    )
}

/// Draws with `render` into a render target that `gr_context` allocates and reads it back,
/// for [`Surface::render_snapshot`].
#[cfg(skia_backend_wgpu)]
pub(crate) fn render_snapshot_on_gpu(
    gr_context: &mut skia_safe::gpu::DirectContext,
    size: PhysicalWindowSize,
    render: &mut dyn FnMut(
        &skia_safe::Canvas,
        &mut skia_safe::gpu::DirectContext,
    ) -> Result<(), PlatformError>,
) -> Result<SharedPixelBuffer<i_slint_core::graphics::Rgba8Pixel>, PlatformError> {
    let target_info = image_info(
        (size.width as i32, size.height as i32),
        skia_safe::ColorType::RGBA8888,
        skia_safe::AlphaType::Premul,
    );
    let mut target = skia_safe::gpu::surfaces::render_target(
        gr_context,
        skia_safe::gpu::Budgeted::No,
        &target_info,
        None,
        skia_safe::gpu::SurfaceOrigin::TopLeft,
        None,
        false,
        None,
    )
    .ok_or_else(|| PlatformError::from("Failed to create a Skia GPU surface for the snapshot"))?;

    render(target.canvas(), gr_context)?;

    read_snapshot_pixels(&mut target, size)
}

fn read_snapshot_pixels(
    target: &mut skia_safe::Surface,
    size: PhysicalWindowSize,
) -> Result<SharedPixelBuffer<i_slint_core::graphics::Rgba8Pixel>, PlatformError> {
    let mut pixels =
        SharedPixelBuffer::<i_slint_core::graphics::Rgba8Pixel>::new(size.width, size.height);
    // `Rgba8Pixel` is straight alpha, so Skia unpremultiplies while reading back.
    if !target.read_pixels(
        &target.image_info().with_alpha_type(skia_safe::AlphaType::Unpremul),
        pixels.make_mut_bytes(),
        size.width as usize * 4,
        (0, 0),
    ) {
        return Err("Failed to read the snapshot back from the Skia surface".into());
    }
    Ok(pixels)
}

#[cfg(skia_backend_wgpu)]
fn default_wgpu_surface_factory(
    context: &SkiaSharedContext,
    window_handle: Arc<dyn raw_window_handle::HasWindowHandle + Sync + Send>,
    display_handle: Arc<dyn raw_window_handle::HasDisplayHandle + Sync + Send>,
    size: PhysicalWindowSize,
    requested_graphics_api: Option<RequestedGraphicsAPI>,
    transparent: bool,
) -> Result<Box<dyn Surface>, PlatformError> {
    core::cfg_select! {
        feature = "wgpu-31" => surface_factory::<wgpu_31_surface::WGPUSurface>(
            context,
            window_handle,
            display_handle,
            size,
            requested_graphics_api,
            transparent,
        ),
        _ => surface_factory::<wgpu_30_surface::WGPUSurface>(
            context,
            window_handle,
            display_handle,
            size,
            requested_graphics_api,
            transparent,
        ),
    }
}

#[cfg(all(target_vendor = "apple", skia_backend_wgpu))]
fn metal_wgpu_surface_factory(
    context: &SkiaSharedContext,
    window_handle: Arc<dyn raw_window_handle::HasWindowHandle + Sync + Send>,
    display_handle: Arc<dyn raw_window_handle::HasDisplayHandle + Sync + Send>,
    size: PhysicalWindowSize,
    requested_graphics_api: Option<RequestedGraphicsAPI>,
    transparent: bool,
) -> Result<Box<dyn Surface>, PlatformError> {
    default_wgpu_surface_factory(
        context,
        window_handle,
        display_handle,
        size,
        Some(requested_graphics_api.unwrap_or(RequestedGraphicsAPI::Metal)),
        transparent,
    )
}

#[cfg(skia_wgpu_vulkan)]
fn vulkan_wgpu_surface_factory(
    context: &SkiaSharedContext,
    window_handle: Arc<dyn raw_window_handle::HasWindowHandle + Sync + Send>,
    display_handle: Arc<dyn raw_window_handle::HasDisplayHandle + Sync + Send>,
    size: PhysicalWindowSize,
    requested_graphics_api: Option<RequestedGraphicsAPI>,
    transparent: bool,
) -> Result<Box<dyn Surface>, PlatformError> {
    default_wgpu_surface_factory(
        context,
        window_handle,
        display_handle,
        size,
        Some(requested_graphics_api.unwrap_or(RequestedGraphicsAPI::Vulkan)),
        transparent,
    )
}

#[cfg(all(target_family = "windows", skia_backend_wgpu))]
fn direct3d_wgpu_surface_factory(
    context: &SkiaSharedContext,
    window_handle: Arc<dyn raw_window_handle::HasWindowHandle + Sync + Send>,
    display_handle: Arc<dyn raw_window_handle::HasDisplayHandle + Sync + Send>,
    size: PhysicalWindowSize,
    requested_graphics_api: Option<RequestedGraphicsAPI>,
    transparent: bool,
) -> Result<Box<dyn Surface>, PlatformError> {
    default_wgpu_surface_factory(
        context,
        window_handle,
        display_handle,
        size,
        Some(requested_graphics_api.unwrap_or(RequestedGraphicsAPI::Direct3D)),
        transparent,
    )
}

#[cfg(skia_windowed)]
fn create_default_surface(
    context: &SkiaSharedContext,
    window_handle: Arc<dyn raw_window_handle::HasWindowHandle + Sync + Send>,
    display_handle: Arc<dyn raw_window_handle::HasDisplayHandle + Sync + Send>,
    size: PhysicalWindowSize,
    requested_graphics_api: Option<RequestedGraphicsAPI>,
    transparent: bool,
) -> Result<Box<dyn Surface>, PlatformError> {
    #[cfg(feature = "unstable-wgpu-30")]
    if matches!(requested_graphics_api, Some(RequestedGraphicsAPI::WGPU30(..))) {
        return surface_factory::<wgpu_30_surface::WGPUSurface>(
            context,
            window_handle,
            display_handle,
            size,
            requested_graphics_api,
            transparent,
        );
    }
    #[cfg(feature = "unstable-wgpu-31")]
    if matches!(requested_graphics_api, Some(RequestedGraphicsAPI::WGPU31(..))) {
        return surface_factory::<wgpu_31_surface::WGPUSurface>(
            context,
            window_handle,
            display_handle,
            size,
            requested_graphics_api,
            transparent,
        );
    }

    let candidates: [(&str, SurfaceFactoryFn); _] = [
        // vulkan feature enables but also prioritizes vulkan
        #[cfg(all(feature = "vulkan", skia_wgpu_vulkan))]
        ("wgpu", vulkan_wgpu_surface_factory),
        // opengl feature enables but also prioritizes opengl
        #[cfg(all(feature = "opengl", any(not(target_vendor = "apple"), target_os = "macos")))]
        ("opengl", surface_factory::<opengl_surface::OpenGLSurface>),
        #[cfg(skia_backend_wgpu)]
        ("wgpu", default_wgpu_surface_factory),
        #[cfg(all(not(feature = "opengl"), skia_backend_opengl))]
        ("opengl", surface_factory::<opengl_surface::OpenGLSurface>),
        #[cfg(skia_backend_softbuffer)]
        ("software", surface_factory::<software_surface::SoftwareSurface>),
    ];

    let mut errors = Vec::new();
    for (index, (name, factory)) in candidates.iter().enumerate() {
        match factory(
            context,
            window_handle.clone(),
            display_handle.clone(),
            size,
            requested_graphics_api.clone(),
            transparent,
        ) {
            Ok(surface) => return Ok(surface),
            Err(err) => {
                i_slint_core::debug_log!(
                    "Failed to initialize Skia {} surface: {} .{}",
                    name,
                    err,
                    if index != candidates.len().saturating_sub(1) {
                        " Falling back to the next surface candidate"
                    } else {
                        ""
                    }
                );
                errors.push(format!("{name}: {err}"));
            }
        }
    }

    Err(if errors.is_empty() {
        "No Skia surface implementation was enabled at compile time".into()
    } else {
        format!("Could not initialize any Skia surface. Tried {}", errors.join(", ")).into()
    })
}

enum DirtyRegionDebugMode {
    NoDebug,
    Visualize,
    Log,
}

impl Default for DirtyRegionDebugMode {
    fn default() -> Self {
        match std::env::var("SLINT_SKIA_PARTIAL_RENDERING").as_deref() {
            Ok("visualize") => DirtyRegionDebugMode::Visualize,
            Ok("log") => DirtyRegionDebugMode::Log,
            _ => DirtyRegionDebugMode::NoDebug,
        }
    }
}

fn create_partial_renderer_state(
    maybe_surface: Option<&dyn Surface>,
) -> Option<PartialRenderingState> {
    maybe_surface
        .map_or_else(
            || std::env::var("SLINT_SKIA_PARTIAL_RENDERING").as_deref().is_ok(),
            |surface| surface.use_partial_rendering(),
        )
        .then(PartialRenderingState::default)
}

#[derive(Default)]
struct SkiaSharedContextInner {
    // Weak: the surfaces own these, see `SharedWgpuState`.
    #[cfg(feature = "wgpu-30")]
    wgpu_30_state: RefCell<Weak<wgpu_30_surface::SharedWgpuState>>,
    #[cfg(feature = "wgpu-31")]
    wgpu_31_state: RefCell<Weak<wgpu_31_surface::SharedWgpuState>>,
}

/// This data structure contains data that's intended to be shared across several instances of SkiaRenderer.
/// For example, for Vulkan rendering, this shares the Vulkan instance.
///
/// Create an instance once and pass clones of it to the difference constructor functions, to ensure most
/// efficient resource usage.
#[derive(Clone, Default)]
pub struct SkiaSharedContext(#[allow(dead_code)] Rc<SkiaSharedContextInner>);

/// Use the SkiaRenderer when implementing a custom Slint platform where you deliver events to
/// Slint and want the scene to be rendered using Skia as underlying graphics library.
/// Shows layers on display planes for a frame that a GPU renders.
pub(crate) trait PlaneAssigner {
    /// Given the frame's [`PlaneCandidate`]s, picks the ones to show,
    /// and renders those that need it into their planes' buffers with `painter`.
    /// The frame leaves them out.
    fn show(
        &mut self,
        candidates: &[PlaneCandidate],
        painter: &LayerPainter,
        gr_context: &mut skia_safe::gpu::DirectContext,
    ) -> Result<PlaneChoice, PlatformError>;

    /// After [`Self::show`] chose a [`PlaneChoice::split`],
    /// renders what paints after it into the plane above it with `painter`, as needed.
    /// `changed` is what changed in the window in this frame, in window coordinates.
    fn paint_above(
        &mut self,
        changed: &DirtyRegion,
        painter: &LayerPainter,
        gr_context: &mut skia_safe::gpu::DirectContext,
    ) -> Result<(), PlatformError>;
}

/// Readies the target that a frame renders into, before the frame draws anything.
pub(crate) type ReadyTarget<'a> = dyn FnMut(&skia_safe::Canvas) -> Result<(), PlatformError> + 'a;

/// What a frame that renders into one of the backend's targets does besides drawing.
#[derive(Default)]
pub(crate) struct TargetFrame<'a, 'b> {
    /// Picks the layers that display planes show.
    pub planes: Option<&'a mut (dyn PlaneAssigner + 'b)>,
    /// With one, the frame leaves the target alone when nothing in the window changed since the
    /// last frame drawn, and doesn't count for the age of buffers for partial rendering.
    /// Otherwise, it calls this one before it draws.
    pub ready_target: Option<&'a mut ReadyTarget<'b>>,
}

/// Renders layers for [`PlaneAssigner`].
#[cfg_attr(not(feature = "wgpu-31"), allow(dead_code))]
pub(crate) struct LayerPainter<'a> {
    renderer: &'a SkiaRenderer,
    window: &'a i_slint_core::api::Window,
    surface: Option<&'a dyn Surface>,
    partial_rendering_state: &'a PartialRenderingState,
    /// The layers that [`Self::changes`] walked, with what changed in them.
    walked: RefCell<Vec<(ItemRc, DirtyRegion)>>,
    /// The window's item trees, with their origins.
    components: &'a [(ItemTreeWeak, LogicalPoint)],
    /// Draws what goes over all item trees.
    post_render: &'a dyn Fn(&mut dyn ItemRenderer),
    /// The layers on planes, once [`PlaneAssigner::show`] chose them.
    shown: RefCell<Vec<ItemRc>>,
}

#[cfg_attr(not(feature = "wgpu-31"), allow(dead_code))]
impl LayerPainter<'_> {
    pub(crate) fn scale_factor(&self) -> f32 {
        self.window.scale_factor()
    }

    /// What changed in the children of `candidate`'s layer since they last rendered.
    pub(crate) fn changes(
        &self,
        candidate: &PlaneCandidate,
    ) -> i_slint_core::partial_renderer::ChildrenChanges {
        let changes =
            self.partial_rendering_state.children_changes::<itemrenderer::SkiaItemRenderer>(
                &WindowInner::from_pub(self.window).window_adapter(),
                &candidate.layer,
                candidate.origin,
                candidate.rect,
            );
        let changed = changes.changed().translate(candidate.origin.to_vector());
        self.walked.borrow_mut().push((candidate.layer.clone(), changed));
        changes
    }

    /// Renders the children of `candidate`'s layer onto `canvas`,
    /// with `transform` mapping the window's pixels to the canvas's.
    /// With `region`, in the children's coordinates, it repaints only that.
    pub(crate) fn paint(
        &self,
        canvas: &skia_safe::Canvas,
        candidate: &PlaneCandidate,
        transform: &PhysicalTransform,
        region: Option<&DirtyRegion>,
    ) {
        let renderer = self.renderer;
        let scale_factor = ScaleFactor::new(self.scale_factor());
        let offset = candidate.origin.to_vector();
        canvas.save();
        canvas.concat(&skia_safe::Matrix::new_all(
            transform.m11,
            transform.m21,
            transform.m31,
            transform.m12,
            transform.m22,
            transform.m32,
            0.,
            0.,
            1.,
        ));
        let dirty_region = match region {
            Some(region) => {
                let pixels = (region.bounding_rect().translate(offset) * scale_factor).round_out();
                canvas.clip_rect(to_skia_rect(&pixels), None, false);
                pixels / scale_factor
            }
            None => candidate.rect,
        };
        canvas.clear(skia_safe::Color::TRANSPARENT);
        let item_renderer = itemrenderer::SkiaItemRenderer::new(
            canvas,
            self.window,
            self.surface,
            &renderer.image_cache,
            &renderer.layer_cache,
            &renderer.path_cache,
            &renderer.text_layout_cache,
            &renderer.box_shadow_cache,
        );
        let mut partial_renderer =
            self.partial_rendering_state.create_partial_renderer(item_renderer);
        partial_renderer.dirty_region = dirty_region.into();
        partial_renderer.translate(offset);
        i_slint_core::item_rendering::render_item_children(
            &mut partial_renderer,
            candidate.layer.item_tree(),
            candidate.layer.index() as isize,
            &WindowInner::from_pub(self.window).window_adapter(),
        );
        canvas.restore();
    }

    /// Renders what the window paints after `split` onto `canvas`, other than the layers on planes,
    /// with `transform` mapping the window's pixels to the canvas's.
    /// With `region`, in window coordinates, it repaints only that.
    pub(crate) fn paint_above(
        &self,
        canvas: &skia_safe::Canvas,
        split: &ItemRc,
        transform: &PhysicalTransform,
        region: Option<&DirtyRegion>,
    ) {
        let renderer = self.renderer;
        let window_inner = WindowInner::from_pub(self.window);
        let scale_factor = ScaleFactor::new(self.scale_factor());
        canvas.save();
        canvas.concat(&skia_safe::Matrix::new_all(
            transform.m11,
            transform.m21,
            transform.m31,
            transform.m12,
            transform.m22,
            transform.m32,
            0.,
            0.,
            1.,
        ));
        let window_rect = LogicalRect::from_size(i_slint_core::lengths::logical_size_from_api(
            self.window.size().to_logical(window_inner.scale_factor()),
        ));
        let dirty_region = match region {
            Some(region) => {
                let pixels = (region.bounding_rect() * scale_factor).round_out();
                canvas.clip_rect(to_skia_rect(&pixels), None, false);
                pixels / scale_factor
            }
            None => window_rect,
        };
        canvas.clear(skia_safe::Color::TRANSPARENT);
        let item_renderer = itemrenderer::SkiaItemRenderer::new(
            canvas,
            self.window,
            self.surface,
            &renderer.image_cache,
            &renderer.layer_cache,
            &renderer.path_cache,
            &renderer.text_layout_cache,
            &renderer.box_shadow_cache,
        );
        let shown = self.shown.borrow();
        let mut partial_renderer =
            self.partial_rendering_state.create_partial_renderer(item_renderer);
        partial_renderer.actual_renderer.layers_on_planes = &shown;
        partial_renderer.rendered_elsewhere = &shown;
        partial_renderer.dirty_region = dirty_region.into();
        partial_renderer.split = Some(Box::new(WindowSplit::new(split, SplitSide::After)));
        let window_adapter = window_inner.window_adapter();
        for (component, origin) in self.components {
            if let Some(component) = ItemTreeWeak::upgrade(component) {
                i_slint_core::item_rendering::render_component_items(
                    &component,
                    &mut partial_renderer,
                    *origin,
                    &window_adapter,
                );
            }
        }
        (self.post_render)(&mut partial_renderer);
        canvas.restore();
    }
}

pub struct SkiaRenderer {
    maybe_window_adapter: RefCell<Option<Weak<dyn WindowAdapter>>>,
    rendering_notifier: RefCell<Option<Box<dyn RenderingNotifier>>>,
    has_rendering_notifier: Cell<bool>,
    image_cache: ItemCache<Option<skia_safe::Image>>,
    layer_cache: ItemCache<Option<(PhysicalPoint, skia_safe::Image)>>,
    path_cache: ItemCache<Option<(Vector2D<f32, PhysicalPx>, skia_safe::Path)>>,
    box_shadow_cache: itemrenderer::SkiaBoxShadowCache,
    text_layout_cache: sharedparley::TextLayoutCache,
    rendering_metrics_collector: RefCell<Option<Rc<RenderingMetricsCollector>>>,
    rendering_first_time: Cell<bool>,
    surface: RefCell<Option<Box<dyn Surface>>>,
    surface_factory: SurfaceFactoryFn,
    pre_present_callback: RefCell<Option<Box<dyn FnMut()>>>,
    partial_rendering_state: Option<PartialRenderingState>,
    dirty_region_debug_mode: DirtyRegionDebugMode,
    /// The dirty regions of the last frames, most recent first.
    /// A buffer of age n misses the first n - 1, so ages above 4 get a full repaint.
    dirty_region_history: RefCell<[DirtyRegion; 3]>,
    /// The layers that display planes showed in the last frame.
    /// The layers that display planes showed in the last frame,
    /// and the one that split the window, see [`PlaneChoice::split`].
    layers_on_planes: RefCell<(Vec<ItemWeak>, Option<ItemWeak>)>,
    shared_context: SkiaSharedContext,
}

/// Function pointer for creating the surface to render on, when needed.
type SurfaceFactoryFn = fn(
    &SkiaSharedContext,
    window_handle: Arc<dyn raw_window_handle::HasWindowHandle + Send + Sync>,
    display_handle: Arc<dyn raw_window_handle::HasDisplayHandle + Send + Sync>,
    size: PhysicalWindowSize,
    requested_graphics_api: Option<RequestedGraphicsAPI>,
    transparent: bool,
) -> Result<Box<dyn Surface>, PlatformError>;

/// Creates a boxed surface of the concrete type `S`, in the shape of [`SurfaceFactoryFn`].
fn surface_factory<S: Surface + 'static>(
    context: &SkiaSharedContext,
    window_handle: Arc<dyn raw_window_handle::HasWindowHandle + Send + Sync>,
    display_handle: Arc<dyn raw_window_handle::HasDisplayHandle + Send + Sync>,
    size: PhysicalWindowSize,
    requested_graphics_api: Option<RequestedGraphicsAPI>,
    transparent: bool,
) -> Result<Box<dyn Surface>, PlatformError> {
    S::new(context, window_handle, display_handle, size, requested_graphics_api, transparent)
        .map(|r| Box::new(r) as Box<dyn Surface>)
}

impl SkiaRenderer {
    fn new_with_surface_factory(
        context: &SkiaSharedContext,
        surface_factory: SurfaceFactoryFn,
        partial_rendering_state: Option<PartialRenderingState>,
    ) -> Self {
        Self {
            maybe_window_adapter: Default::default(),
            rendering_notifier: Default::default(),
            has_rendering_notifier: Default::default(),
            image_cache: Default::default(),
            layer_cache: Default::default(),
            path_cache: Default::default(),
            box_shadow_cache: Default::default(),
            text_layout_cache: Default::default(),
            rendering_metrics_collector: Default::default(),
            rendering_first_time: Default::default(),
            surface: Default::default(),
            surface_factory,
            pre_present_callback: Default::default(),
            partial_rendering_state,
            dirty_region_debug_mode: Default::default(),
            dirty_region_history: Default::default(),
            layers_on_planes: Default::default(),
            shared_context: context.clone(),
        }
    }

    #[cfg(skia_windowed)]
    pub fn default(context: &SkiaSharedContext) -> Self {
        Self::new_with_surface_factory(
            context,
            create_default_surface,
            create_partial_renderer_state(None),
        )
    }

    #[cfg(skia_backend_software)]
    /// Creates a new SkiaRenderer that will always use Skia's software renderer.
    pub fn default_software(context: &SkiaSharedContext) -> Self {
        Self::new_with_surface_factory(
            context,
            surface_factory::<software_surface::SoftwareSurface>,
            PartialRenderingState::default().into(),
        )
    }

    #[cfg(any(not(target_vendor = "apple"), target_os = "macos"))]
    /// Creates a new SkiaRenderer that will always use Skia's OpenGL renderer.
    pub fn default_opengl(context: &SkiaSharedContext) -> Self {
        Self::new_with_surface_factory(
            context,
            surface_factory::<opengl_surface::OpenGLSurface>,
            create_partial_renderer_state(None),
        )
    }

    #[cfg(all(target_vendor = "apple", skia_backend_wgpu))]
    /// Creates a new SkiaRenderer that will always render using Metal, through WGPU.
    pub fn default_metal(context: &SkiaSharedContext) -> Self {
        Self::new_with_surface_factory(
            context,
            metal_wgpu_surface_factory,
            create_partial_renderer_state(None),
        )
    }

    #[cfg(skia_wgpu_vulkan)]
    /// Creates a new SkiaRenderer that will always render using Vulkan, through WGPU.
    pub fn default_vulkan(context: &SkiaSharedContext) -> Self {
        Self::new_with_surface_factory(
            context,
            vulkan_wgpu_surface_factory,
            create_partial_renderer_state(None),
        )
    }

    #[cfg(all(target_family = "windows", skia_backend_wgpu))]
    /// Creates a new SkiaRenderer that will always render using Direct3D 12, through WGPU.
    pub fn default_direct3d(context: &SkiaSharedContext) -> Self {
        Self::new_with_surface_factory(
            context,
            direct3d_wgpu_surface_factory,
            create_partial_renderer_state(None),
        )
    }

    #[cfg(feature = "wgpu-30")]
    /// Creates a new SkiaRenderer that will always use Skia's WGPU 30.x renderer.
    pub fn default_wgpu_30(context: &SkiaSharedContext) -> Self {
        Self::new_with_surface_factory(
            context,
            surface_factory::<wgpu_30_surface::WGPUSurface>,
            create_partial_renderer_state(None),
        )
    }

    #[cfg(feature = "wgpu-31")]
    /// Creates a new SkiaRenderer that will always use Skia's WGPU 31.x renderer.
    pub fn default_wgpu_31(context: &SkiaSharedContext) -> Self {
        Self::new_with_surface_factory(
            context,
            surface_factory::<wgpu_31_surface::WGPUSurface>,
            create_partial_renderer_state(None),
        )
    }

    /// Creates a new renderer is associated with the provided window adapter.
    #[cfg(skia_windowed)]
    pub fn new(
        context: &SkiaSharedContext,
        window_handle: Arc<dyn raw_window_handle::HasWindowHandle + Send + Sync>,
        display_handle: Arc<dyn raw_window_handle::HasDisplayHandle + Send + Sync>,
        size: PhysicalWindowSize,
    ) -> Result<Self, PlatformError> {
        Ok(Self::new_with_surface(
            context,
            create_default_surface(context, window_handle, display_handle, size, None, false)?,
        ))
    }

    /// Creates a new renderer with the given surface trait implementation.
    pub fn new_with_surface(
        context: &SkiaSharedContext,
        surface: Box<dyn Surface + 'static>,
    ) -> Self {
        let renderer = Self::new_with_surface_factory(
            context,
            |_, _, _, _, _, _| {
                Err("Skia renderer constructed with surface does not support dynamic surface re-creation".into())
            },
            create_partial_renderer_state(Some(surface.as_ref())),
        );
        renderer.rendering_first_time.set(true);
        *renderer.surface.borrow_mut() = Some(surface);
        renderer
    }

    /// Returns true if the current surface will be presented with transparency enabled
    /// See [`Surface::presentation_may_use_transparency`].
    pub fn presentation_may_use_transparency(&self) -> bool {
        // Called from the window procedure, which Windows can enter while the surface is borrowed.
        self.surface.try_borrow().ok().is_some_and(|surface| {
            surface.as_ref().is_some_and(|surface| surface.presentation_may_use_transparency())
        })
    }

    /// Releases every cache that holds a GPU-backed resource.
    fn clear_graphics_caches(&self) {
        self.image_cache.clear_all();
        self.layer_cache.clear_all();
        self.path_cache.clear_all();
        self.box_shadow_cache.clear();
        self.text_layout_cache.clear_all();
    }

    /// Reset the surface to a new surface. (destroy the previously set surface if any)
    pub fn set_surface(&self, surface: Box<dyn Surface + 'static>) {
        self.clear_graphics_caches();
        self.rendering_first_time.set(true);
        *self.surface.borrow_mut() = Some(surface);
    }

    /// Releases the graphics caches and destroys the surface.
    fn clear_surface(&self) {
        self.clear_graphics_caches();

        let Some(surface) = self.surface.borrow_mut().take() else {
            return;
        };

        // If we've rendered a frame before, then we need to invoke the RenderingTearDown notifier.
        if !self.rendering_first_time.get() {
            self.with_rendering_notifier(|callback| {
                surface
                    .with_active_surface(&mut || {
                        surface.with_graphics_api(&mut |api| {
                            callback.notify(RenderingState::RenderingTeardown, &api)
                        })
                    })
                    .ok();
            });
        }

        drop(surface);
    }

    /// Suspends the renderer by freeing all graphics related resources as well as the underlying
    /// rendering surface. Call [`Self::set_window_handle()`] to re-associate the renderer with a new
    /// window surface for subsequent rendering.
    pub fn suspend(&self) -> Result<(), PlatformError> {
        // Destroy the old surface before allocating the new one, to work around
        // the vivante drivers using zwp_linux_explicit_synchronization_v1 and
        // trying to create a second synchronization object and that's not allowed.
        self.clear_surface();
        Ok(())
    }

    /// Reset the surface to the window given the window handle
    pub fn set_window_handle(
        &self,
        window_handle: Arc<dyn raw_window_handle::HasWindowHandle + Send + Sync>,
        display_handle: Arc<dyn raw_window_handle::HasDisplayHandle + Send + Sync>,
        size: PhysicalWindowSize,
        requested_graphics_api: Option<RequestedGraphicsAPI>,
        transparent: bool,
    ) -> Result<(), PlatformError> {
        // just in case
        self.suspend()?;
        let surface = (self.surface_factory)(
            &self.shared_context,
            window_handle,
            display_handle,
            size,
            requested_graphics_api,
            transparent,
        )?;
        self.set_surface(surface);
        Ok(())
    }

    /// Adjusts the surface for a window that became transparent or opaque after it was created,
    /// so that the scene's alpha is kept or discarded to match.
    pub fn set_transparent(&self, transparent: bool) -> Result<(), PlatformError> {
        match self.surface.borrow().as_ref() {
            Some(surface) => surface.set_transparent(transparent),
            None => Ok(()),
        }
    }

    /// Drops the GPU resources Skia caches, so that the next frame uploads glyphs and images again.
    pub fn free_gpu_resources(&self) {
        if let Some(surface) = self.surface.borrow().as_ref() {
            surface.free_gpu_resources();
        }
    }

    /// Render the scene in the previously associated window.
    pub fn render(&self) -> Result<DrawOutcome, i_slint_core::platform::PlatformError> {
        let window_adapter = self.window_adapter()?;
        let size = window_adapter.window().size();
        self.internal_render_transformed(0., (0., 0.), size)
    }

    fn invoke_rendering_notifier_setup(
        &self,
        surface: &dyn Surface,
    ) -> Result<(), i_slint_core::platform::PlatformError> {
        if self.rendering_first_time.take() {
            *self.rendering_metrics_collector.borrow_mut() =
                RenderingMetricsCollector::new(&format!(
                    "Skia renderer (skia backend {}; surface: {} bpp)",
                    surface.name(),
                    surface.bits_per_pixel()?
                ));

            self.with_rendering_notifier(|callback| {
                surface.with_graphics_api(&mut |api| {
                    callback.notify(RenderingState::RenderingSetup, &api)
                })
            });
        }
        Ok(())
    }

    fn internal_render_transformed(
        &self,
        rotation_angle_degrees: f32,
        translation: (f32, f32),
        surface_size: PhysicalWindowSize,
    ) -> Result<DrawOutcome, i_slint_core::platform::PlatformError> {
        let surface = self.surface.borrow();
        let Some(surface) = surface.as_ref() else { return Ok(DrawOutcome::Success) };
        self.invoke_rendering_notifier_setup(surface.as_ref())?;

        let window_adapter = self.window_adapter()?;
        let window = window_adapter.window();

        surface.render(
            window,
            surface_size,
            &|skia_canvas, gr_context, back_buffer_age| {
                self.render_to_canvas(
                    skia_canvas,
                    rotation_angle_degrees,
                    translation,
                    gr_context,
                    back_buffer_age,
                    Some(surface.as_ref()),
                    window,
                    true,
                    TargetFrame::default(),
                )
            },
            &self.pre_present_callback,
        )
    }

    fn render_to_canvas(
        &self,
        skia_canvas: &skia_safe::Canvas,
        rotation_angle_degrees: f32,
        translation: (f32, f32),
        gr_context: Option<&mut skia_safe::gpu::DirectContext>,
        back_buffer_age: u8,
        surface: Option<&dyn Surface>,
        window: &i_slint_core::api::Window,
        for_display: bool,
        target_frame: TargetFrame<'_, '_>,
    ) -> Result<Option<DirtyRegion>, PlatformError> {
        skia_canvas.rotate(rotation_angle_degrees, None);
        skia_canvas.translate(translation);

        let window_inner = WindowInner::from_pub(window);

        let dirty_region = window_inner
            .draw_contents(|components, post_render| {
                self.render_components_to_canvas(
                    skia_canvas,
                    gr_context,
                    back_buffer_age,
                    surface,
                    window,
                    for_display,
                    target_frame,
                    components,
                    post_render,
                )
            })
            .unwrap_or(Ok(None));

        if for_display && let Some(surface) = surface {
            self.with_rendering_notifier(|callback| {
                surface.with_graphics_api(&mut |api| {
                    callback.notify(RenderingState::AfterRendering, &api)
                })
            });
        }

        dirty_region
    }

    fn render_components_to_canvas(
        &self,
        skia_canvas: &skia_safe::Canvas,
        mut gr_context: Option<&mut skia_safe::gpu::DirectContext>,
        back_buffer_age: u8,
        surface: Option<&dyn Surface>,
        window: &i_slint_core::api::Window,
        for_display: bool,
        target_frame: TargetFrame<'_, '_>,
        components: &[(ItemTreeWeak, LogicalPoint)],
        post_render: &dyn Fn(&mut dyn ItemRenderer),
    ) -> Result<Option<DirtyRegion>, PlatformError> {
        let window_inner = WindowInner::from_pub(window);
        let window_adapter = window_inner.window_adapter();

        let TargetFrame { planes, mut ready_target } = target_frame;
        let mut planes = planes.filter(|_| gr_context.is_some());
        let painter = match (&planes, self.partial_rendering_state()) {
            (Some(_), Some(partial_rendering_state)) => Some(LayerPainter {
                renderer: self,
                window,
                surface,
                partial_rendering_state,
                walked: Default::default(),
                components,
                post_render,
                shown: Default::default(),
            }),
            _ => None,
        };
        let mut split = None;
        let layers_on_planes: Vec<ItemRc> = match (&mut planes, &painter, gr_context.as_deref_mut())
        {
            (Some(planes), Some(painter), Some(gr_context)) => {
                let candidates = i_slint_core::planes::plane_candidates(window_inner, components);
                let choice = planes.show(&candidates, painter, gr_context)?;
                let shown: Vec<_> =
                    choice.layers.iter().map(|index| candidates[*index].layer.clone()).collect();
                split = choice.split.map(|index| candidates[index].layer.clone());
                // The window renders what no plane shows, so it repaints what changed there.
                for (layer, changed) in painter.walked.take() {
                    if !shown.contains(&layer) {
                        painter.partial_rendering_state.mark_dirty_region(changed);
                    }
                }
                *painter.shown.borrow_mut() = shown.clone();
                shown
            }
            _ => Vec::new(),
        };
        let shown = (
            layers_on_planes.iter().map(ItemRc::downgrade).collect::<Vec<_>>(),
            split.as_ref().map(ItemRc::downgrade),
        );
        if *self.layers_on_planes.borrow() != shown {
            // What the window's buffers show beneath the layers changed.
            if let Some(partial_rendering_state) = self.partial_rendering_state() {
                partial_rendering_state.force_screen_refresh();
            }
            *self.layers_on_planes.borrow_mut() = shown;
        }

        self.image_cache.clear_cache_if_scale_factor_changed(window);
        self.path_cache.clear_cache_if_scale_factor_changed(window);
        self.box_shadow_cache.clear_cache_if_scale_factor_changed(window);

        let mut skia_item_renderer = itemrenderer::SkiaItemRenderer::new(
            skia_canvas,
            window,
            surface,
            &self.image_cache,
            &self.layer_cache,
            &self.path_cache,
            &self.text_layout_cache,
            &self.box_shadow_cache,
        );
        skia_item_renderer.layers_on_planes = &layers_on_planes;

        let scale_factor = ScaleFactor::new(window_inner.scale_factor());
        let logical_window_size = i_slint_core::lengths::logical_size_from_api(
            window.size().to_logical(window_inner.scale_factor()),
        );

        let mut dirty_region = None;

        {
            let mut item_renderer: &mut dyn ItemRenderer = &mut skia_item_renderer;
            let mut partial_renderer;
            let mut dirty_region_to_visualize = None;

            if let Some(partial_rendering_state) =
                self.partial_rendering_state().filter(|_| for_display)
            {
                partial_renderer =
                    partial_rendering_state.create_partial_renderer(skia_item_renderer);
                partial_renderer.rendered_elsewhere = &layers_on_planes;
                partial_renderer.split = split
                    .as_ref()
                    .map(|split| Box::new(WindowSplit::new(split, SplitSide::Before)));

                let mut dirty_region_history = self.dirty_region_history.borrow_mut();

                let buffer_dirty_region = if back_buffer_age > 0
                    && back_buffer_age as usize - 1 <= dirty_region_history.len()
                {
                    // The dirty region is the union of all the previous dirty regions
                    Some(
                        dirty_region_history[0..back_buffer_age as usize - 1]
                            .iter()
                            .fold(DirtyRegion::default(), |acc, region| acc.union(region)),
                    )
                } else {
                    Some(LogicalRect::from_size(logical_window_size).into())
                };

                // The application may render anywhere before or after Slint does.
                if self.has_rendering_notifier.get() {
                    partial_rendering_state.force_screen_refresh();
                }

                let dirty_region_for_this_frame = partial_rendering_state.apply_dirty_region(
                    &mut partial_renderer,
                    components,
                    logical_window_size,
                    buffer_dirty_region,
                );

                if split.is_some()
                    && let (Some(planes), Some(painter), Some(gr_context)) =
                        (&mut planes, &painter, gr_context.as_deref_mut())
                {
                    planes.paint_above(&dirty_region_for_this_frame, painter, gr_context)?;
                }

                let overlay_rect = self
                    .rendering_metrics_collector
                    .borrow()
                    .as_ref()
                    .and_then(|m| m.overlay_rect());
                if let Some(overlay_rect) = overlay_rect {
                    partial_renderer.dirty_region.add_rect(overlay_rect);
                }

                // Skia's GPU backend clips to more than one rectangle with a stencil mask,
                // which costs more than painting the gaps between them.
                if gr_context.is_some() {
                    partial_renderer.dirty_region =
                        partial_renderer.dirty_region.bounding_rect().into();
                }

                let leaves_target = ready_target.is_some()
                    && dirty_region_for_this_frame.iter().next().is_none()
                    && overlay_rect.is_none();
                if leaves_target {
                    partial_renderer.dirty_region = DirtyRegion::default();
                }

                if matches!(self.dirty_region_debug_mode, DirtyRegionDebugMode::Log) {
                    let area_to_repaint: f32 =
                        partial_renderer.dirty_region.iter().map(|b| b.area()).sum();
                    i_slint_core::debug_log!(
                        "repainting {:.2}%",
                        area_to_repaint * 100. / logical_window_size.area()
                    );
                }

                if leaves_target {
                    return Ok(Some(DirtyRegion::default()));
                }
                if let Some(ready_target) = ready_target.take() {
                    ready_target(skia_canvas)?;
                }

                dirty_region = partial_renderer.dirty_region.clone().into();

                dirty_region_history.rotate_right(1);
                dirty_region_history[0] = dirty_region_for_this_frame;

                let visualize =
                    matches!(self.dirty_region_debug_mode, DirtyRegionDebugMode::Visualize);
                if !visualize && partial_renderer.dirty_region.iter().count() == 1 {
                    let dirty_rect = partial_renderer.dirty_region.iter().next().unwrap();
                    let physical_rect = (dirty_rect * scale_factor).to_rect().round_out();
                    skia_canvas.clip_rect(to_skia_rect(&physical_rect), None, false);
                } else {
                    let mut clip_path_builder = skia_safe::PathBuilder::new();
                    for dirty_rect in partial_renderer.dirty_region.iter() {
                        let physical_rect = (dirty_rect * scale_factor).to_rect().round_out();
                        clip_path_builder.add_rect(to_skia_rect(&physical_rect), None, None);
                    }
                    let clip_path = clip_path_builder.detach();
                    skia_canvas.clip_path(&clip_path, None, false);
                    if visualize {
                        dirty_region_to_visualize = Some(clip_path);
                    }
                }

                item_renderer = &mut partial_renderer;
            }

            if let Some(ready_target) = ready_target.take() {
                ready_target(skia_canvas)?;
            }

            if let Some(window_item_rc) = window_inner.window_item_rc() {
                let window_item =
                    window_item_rc.downcast::<i_slint_core::items::WindowItem>().unwrap();
                let background = window_item.as_pin_ref().background();
                if let Brush::SolidColor(clear_color) = background {
                    skia_canvas.clear(itemrenderer::to_skia_color(&clear_color));
                } else {
                    // The gradient blends over what the target holds, which may be undefined.
                    if !background.is_opaque() {
                        skia_canvas.clear(skia_safe::Color::TRANSPARENT);
                    }
                    // Draws the window background as gradient
                    item_renderer.draw_rectangle(
                        window_item.as_pin_ref(),
                        &window_item_rc,
                        i_slint_core::lengths::logical_size_from_api(
                            window.size().to_logical(window_inner.scale_factor()),
                        ),
                        &window_item.as_pin_ref().cached_rendering_data,
                    );
                }
            }

            if for_display && self.has_rendering_notifier.get() {
                // For the BeforeRendering rendering notifier callback it's important that this happens *after* clearing
                // the back buffer, in order to allow the callback to provide its own rendering of the background.
                // Skia's clear() will merely schedule a clear call, so flush right away to make it immediate.
                if let Some(ctx) = gr_context.as_mut() {
                    ctx.flush(None).map_err(|err| format!("Skia renderer: {err}"))?;
                }

                if let Some(surface) = surface {
                    self.with_rendering_notifier(|callback| {
                        surface.with_graphics_api(&mut |api| {
                            callback.notify(RenderingState::BeforeRendering, &api)
                        })
                    });
                }
            }

            for (component, origin) in components {
                if let Some(component) = ItemTreeWeak::upgrade(component) {
                    i_slint_core::item_rendering::render_component_items(
                        &component,
                        item_renderer,
                        *origin,
                        &window_adapter,
                    );
                }
            }

            post_render(item_renderer);

            if let Some(path) = dirty_region_to_visualize {
                let mut paint = skia_safe::Paint::new(
                    skia_safe::Color4f { a: 0.5, r: 1.0, g: 0., b: 0. },
                    None,
                );
                paint.set_style(skia_safe::PaintStyle::Stroke);
                skia_canvas.draw_path(&path, &paint);
            }

            if let Some(collector) = &self.rendering_metrics_collector.borrow_mut().as_ref() {
                collector.measure_frame_rendered(item_renderer, Default::default());
                if collector.refresh_mode()
                    == i_slint_core::graphics::rendering_metrics_collector::RefreshMode::FullSpeed
                    && let Some(partial_rendering_state) = self.partial_rendering_state()
                {
                    partial_rendering_state.force_screen_refresh();
                }
            }
        }

        if let Some(ctx) = gr_context.as_mut() {
            ctx.flush(None).map_err(|err| format!("Skia renderer: {err}"))?;
        }

        Ok(dirty_region)
    }

    fn window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        self.maybe_window_adapter.borrow().as_ref().and_then(|w| w.upgrade()).ok_or_else(|| {
            "Renderer must be associated with component before use".to_string().into()
        })
    }

    /// Sets the specified callback, that's invoked before presenting the rendered buffer to the windowing system.
    /// This can be useful to implement frame throttling, i.e. for requesting a frame callback from the wayland compositor.
    pub fn set_pre_present_callback(&self, callback: Option<Box<dyn FnMut()>>) {
        *self.pre_present_callback.borrow_mut() = callback;
    }

    /// Calls `f` with the rendering notifier, unless none is set or it's already running.
    fn with_rendering_notifier(&self, f: impl FnOnce(&mut dyn RenderingNotifier)) {
        let Some(mut notifier) = self.rendering_notifier.take() else { return };
        f(notifier.as_mut());
        *self.rendering_notifier.borrow_mut() = Some(notifier);
    }

    fn partial_rendering_state(&self) -> Option<&PartialRenderingState> {
        self.partial_rendering_state.as_ref()
    }
}

impl i_slint_core::renderer::RendererSealed for SkiaRenderer {
    fn text_layout_cache(&self) -> Option<&sharedparley::TextLayoutCache> {
        Some(&self.text_layout_cache)
    }

    fn set_rendering_notifier(
        &self,
        callback: Box<dyn RenderingNotifier>,
    ) -> std::result::Result<(), SetRenderingNotifierError> {
        if self.has_rendering_notifier.replace(true) {
            return Err(SetRenderingNotifierError::AlreadySet);
        }
        *self.rendering_notifier.borrow_mut() = Some(callback);
        Ok(())
    }

    fn free_graphics_resources(
        &self,
        component: i_slint_core::item_tree::ItemTreeRef,
        items: &mut dyn Iterator<Item = std::pin::Pin<i_slint_core::items::ItemRef<'_>>>,
    ) -> Result<(), i_slint_core::platform::PlatformError> {
        self.image_cache.component_destroyed(component);
        self.layer_cache.component_destroyed(component);
        self.path_cache.component_destroyed(component);
        self.text_layout_cache.component_destroyed(component);

        if let Some(partial_rendering_state) = self.partial_rendering_state() {
            partial_rendering_state.free_graphics_resources(component, items);
        }

        Ok(())
    }

    fn set_window_adapter(&self, window_adapter: &Rc<dyn WindowAdapter>) {
        *self.maybe_window_adapter.borrow_mut() = Some(Rc::downgrade(window_adapter));
        self.clear_graphics_caches();

        if let Some(partial_rendering_state) = self.partial_rendering_state() {
            partial_rendering_state.clear_cache();
        }
    }

    fn window_adapter(&self) -> Option<Rc<dyn WindowAdapter>> {
        self.maybe_window_adapter
            .borrow()
            .as_ref()
            .and_then(|window_adapter| window_adapter.upgrade())
    }

    fn resize(&self, size: i_slint_core::api::PhysicalSize) -> Result<(), PlatformError> {
        if size.width == 0 || size.height == 0 {
            return Ok(());
        }

        if let Some(surface) = self.surface.borrow().as_ref() {
            surface.resize_event(size)
        } else {
            Ok(())
        }
    }

    /// Returns an image buffer with the contents of the window, obtained by re-rendering the scene,
    /// on the GPU if the surface supports it, otherwise into a CPU-side surface.
    fn take_snapshot(
        &self,
    ) -> Result<SharedPixelBuffer<i_slint_core::graphics::Rgba8Pixel>, PlatformError> {
        let window_adapter = self.window_adapter()?;
        let window = window_adapter.window();
        let size = window_adapter.window().size();

        if let Some(surface) = self.surface.borrow().as_deref()
            && let Some(snapshot) = surface.render_snapshot(size, &mut |canvas, gr_context| {
                self.render_to_canvas(
                    canvas,
                    0.,
                    (0., 0.),
                    Some(gr_context),
                    0,
                    Some(surface),
                    window,
                    false,
                    TargetFrame::default(),
                )
                .map(|_| ())
            })
        {
            return snapshot;
        }

        let mut target = skia_safe::surfaces::raster(
            &image_info(
                (size.width as i32, size.height as i32),
                skia_safe::ColorType::RGBA8888,
                skia_safe::AlphaType::Premul,
            ),
            None,
            None,
        )
        .ok_or_else(|| "Error creating a Skia surface for the snapshot".to_string())?;

        self.render_to_canvas(
            target.canvas(),
            0.,
            (0.0, 0.0),
            None,
            0,
            None,
            window,
            false,
            TargetFrame::default(),
        )?;

        read_snapshot_pixels(&mut target, size)
    }

    fn mark_dirty_region(&self, region: DirtyRegion) {
        if let Some(partial_rendering_state) = self.partial_rendering_state() {
            partial_rendering_state.mark_dirty_region(region);
        }
    }

    fn supports_transformations(&self) -> bool {
        true
    }
}

impl Drop for SkiaRenderer {
    fn drop(&mut self) {
        self.clear_surface()
    }
}

/// This trait represents the interface between the Skia renderer and the underlying rendering surface, such as a window
/// with a metal layer, a wayland window with an OpenGL context, etc.
pub trait Surface {
    /// Creates a new surface with the given window, display, and size.
    /// `transparent` selects whether the window shows what's behind it where the scene has alpha.
    fn new(
        shared_context: &SkiaSharedContext,
        window_handle: Arc<dyn raw_window_handle::HasWindowHandle + Sync + Send>,
        display_handle: Arc<dyn raw_window_handle::HasDisplayHandle + Sync + Send>,
        size: PhysicalWindowSize,
        requested_graphics_api: Option<RequestedGraphicsAPI>,
        transparent: bool,
    ) -> Result<Self, PlatformError>
    where
        Self: Sized;
    /// Returns the name of the surface, for diagnostic purposes.
    fn name(&self) -> &'static str;

    /// If supported, this invokes the specified callback with access to the platform graphics API.
    fn with_graphics_api(&self, _callback: &mut dyn FnMut(GraphicsAPI<'_>)) {}
    /// Invokes the callback with the surface active. This has only a meaning for OpenGL rendering, where
    /// the implementation must make the GL context current.
    fn with_active_surface(
        &self,
        callback: &mut dyn FnMut(),
    ) -> Result<(), i_slint_core::platform::PlatformError> {
        callback();
        Ok(())
    }
    /// Prepares the surface for rendering and invokes the provided callback with access to a Skia canvas and
    /// rendering context. Returning `DrawOutcome::Occluded` or `Timeout` lets the caller
    /// re-arm its redraw flag without rendering.
    fn render(
        &self,
        window: &Window,
        size: PhysicalWindowSize,
        render_callback: &dyn Fn(
            &skia_safe::Canvas,
            Option<&mut skia_safe::gpu::DirectContext>,
            u8,
        ) -> Result<Option<DirtyRegion>, PlatformError>,
        pre_present_callback: &RefCell<Option<Box<dyn FnMut()>>>,
    ) -> Result<DrawOutcome, i_slint_core::platform::PlatformError>;
    /// Called when the surface should be resized.
    fn resize_event(
        &self,
        size: PhysicalWindowSize,
    ) -> Result<(), i_slint_core::platform::PlatformError>;
    fn bits_per_pixel(&self) -> Result<u8, PlatformError>;

    fn use_partial_rendering(&self) -> bool {
        false
    }

    fn import_opengl_texture(
        &self,
        _canvas: &skia_safe::Canvas,
        _texture: &i_slint_core::graphics::BorrowedOpenGLTexture,
    ) -> Option<skia_safe::Image> {
        None
    }

    #[cfg(any(feature = "unstable-wgpu-30", feature = "unstable-wgpu-31"))]
    fn import_wgpu_texture(
        &self,
        _canvas: &skia_safe::Canvas,
        _texture: &i_slint_core::graphics::WGPUTexture,
    ) -> Option<skia_safe::Image> {
        None
    }

    /// Renders a snapshot of the window on the GPU, with `render_callback` drawing the scene.
    /// Unlike a snapshot rendered on the CPU, it includes the textures the surface imports,
    /// such as imported WGPU textures.
    /// Returns `None` if the surface doesn't render on the GPU.
    fn render_snapshot(
        &self,
        _size: PhysicalWindowSize,
        _render_callback: &mut dyn FnMut(
            &skia_safe::Canvas,
            &mut skia_safe::gpu::DirectContext,
        ) -> Result<(), PlatformError>,
    ) -> Option<Result<SharedPixelBuffer<i_slint_core::graphics::Rgba8Pixel>, PlatformError>> {
        None
    }

    /// Implementations should return self to allow upcasting.
    fn as_any(&self) -> &dyn core::any::Any {
        &()
    }

    /// Returns whether the OS composites this surface with its alpha channel,
    /// so that transparent pixels show what's behind the window.
    fn presentation_may_use_transparency(&self) -> bool {
        false
    }

    fn set_transparent(&self, _: bool) -> Result<(), PlatformError> {
        Ok(())
    }

    /// Drops the GPU resources Skia caches, such as glyph atlases and uploaded images.
    fn free_gpu_resources(&self) {}
}

pub trait SkiaRendererExt {
    fn render_transformed(
        &self,
        rotation_angle_degrees: f32,
        translation: (f32, f32),
        surface_size: PhysicalWindowSize,
    ) -> Result<DrawOutcome, i_slint_core::platform::PlatformError>;

    /// Repaints only what changed in each frame, for a surface that reports its buffer age.
    fn enable_partial_rendering(&mut self);
}

impl SkiaRendererExt for SkiaRenderer {
    fn render_transformed(
        &self,
        rotation_angle_degrees: f32,
        translation: (f32, f32),
        surface_size: PhysicalWindowSize,
    ) -> Result<DrawOutcome, i_slint_core::platform::PlatformError> {
        self.internal_render_transformed(rotation_angle_degrees, translation, surface_size)
    }

    fn enable_partial_rendering(&mut self) {
        self.partial_rendering_state = Some(Default::default());
    }
}
