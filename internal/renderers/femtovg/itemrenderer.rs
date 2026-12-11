// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

// cSpell: ignore blitting
use std::cell::RefCell;
use std::pin::Pin;
use std::rc::Rc;

use euclid::approxeq::ApproxEq;
use femtovg::Transform2D;
use i_slint_core::graphics::ResolvedBrush;
use i_slint_core::graphics::boxshadowcache::BoxShadowCache;
use i_slint_core::graphics::euclid::{self};
use i_slint_core::graphics::rendering_metrics_collector::RenderingMetrics;
use i_slint_core::graphics::{IntRect, Point, Size};
use i_slint_core::item_rendering::{
    BorderRectLayout, CachedRenderingData, ItemCache, ItemRenderer, LayerRenderer,
    RenderBorderRectangle, RenderImage, RenderRectangle, RenderText,
};
use i_slint_core::item_tree::ParentItemTraversalMode;
use i_slint_core::items::{
    self, Clip, FillRule, ImageRendering, ImageTiling, ItemRc, Layer, Opacity, RenderingResult,
};
use i_slint_core::lengths::{
    LogicalBorderRadius, LogicalPoint, LogicalRect, LogicalSize, LogicalVector, ScaleFactor,
    logical_size_from_api,
};
use i_slint_core::textlayout::sharedparley::{self, GlyphRenderer, fontique, parley};
use i_slint_core::{Brush, Color, ImageInner, SharedString};

use crate::images::TextureImporter;

use super::PhysicalSize;
use super::images::{ImageTexture, Texture, TextureCacheKey};
use super::{PhysicalBorderRadius, PhysicalLength, PhysicalPoint, PhysicalRect, font_cache};

pub(super) type FemtovgBoxShadowCache<R> = BoxShadowCache<ItemGraphicsCacheEntry<R>>;

pub use femtovg::Canvas;
pub type CanvasRc<R> = Rc<RefCell<Canvas<R>>>;

pub enum ItemGraphicsCacheEntry<R: femtovg::Renderer + TextureImporter> {
    Texture(Rc<Texture<R>>),
    Image(ImageTexture<R>),
    ColorizedImage {
        // This original image Rc is kept here to keep the image in the shared image cache, so that
        // changes to the colorization brush will not require re-uploading the image.
        _original_image: ImageTexture<R>,
        colorized_image: ImageTexture<R>,
    },
}

impl<R: femtovg::Renderer + TextureImporter> Clone for ItemGraphicsCacheEntry<R> {
    fn clone(&self) -> Self {
        match self {
            Self::Texture(arg0) => Self::Texture(arg0.clone()),
            Self::Image(arg0) => Self::Image(arg0.clone()),
            Self::ColorizedImage { _original_image, colorized_image } => Self::ColorizedImage {
                _original_image: _original_image.clone(),
                colorized_image: colorized_image.clone(),
            },
        }
    }
}

impl<R: femtovg::Renderer + TextureImporter> ItemGraphicsCacheEntry<R> {
    fn as_texture(&self) -> Option<&Rc<Texture<R>>> {
        match self {
            ItemGraphicsCacheEntry::Texture(texture) => Some(texture),
            ItemGraphicsCacheEntry::Image(..) | ItemGraphicsCacheEntry::ColorizedImage { .. } => {
                None
            }
        }
    }
    fn as_image(&self) -> Option<&ImageTexture<R>> {
        match self {
            ItemGraphicsCacheEntry::Texture(..) => None,
            ItemGraphicsCacheEntry::Image(image) => Some(image),
            ItemGraphicsCacheEntry::ColorizedImage { colorized_image, .. } => Some(colorized_image),
        }
    }
    fn is_colorized_image(&self) -> bool {
        matches!(self, ItemGraphicsCacheEntry::ColorizedImage { .. })
    }
}

pub(super) type ItemGraphicsCache<R> = ItemCache<Option<ItemGraphicsCacheEntry<R>>>;
pub(super) type LayerCache<R> = ItemCache<Option<(PhysicalPoint, Rc<Texture<R>>)>>;

#[derive(Clone)]
struct State {
    scissor: LogicalRect,
    global_alpha: f32,
    current_render_target: femtovg::RenderTarget,
}

pub struct GLItemRenderer<'a, R: femtovg::Renderer + TextureImporter> {
    graphics_cache: &'a ItemGraphicsCache<R>,
    layer_cache: &'a LayerCache<R>,
    texture_cache: &'a RefCell<super::images::TextureCache<R>>,
    box_shadow_cache: &'a FemtovgBoxShadowCache<R>,
    canvas: CanvasRc<R>,
    // Textures from layering or tiling that were scheduled for rendering where we can't delete the femtovg::ImageId yet
    // because that can only happen after calling `flush`. Otherwise femtovg ends up processing
    // `set_render_target` commands with image ids that have been deleted.
    textures_to_delete_after_flush: RefCell<Vec<Rc<super::images::Texture<R>>>>,
    window: &'a i_slint_core::api::Window,
    scale_factor: ScaleFactor,
    text_layout_cache: &'a sharedparley::TextLayoutCache,
    /// track the state manually since femtovg don't have accessor for its state
    state: Vec<State>,
    metrics: RenderingMetrics,
}

fn append_rect_with_radius_to_path(
    path: &mut femtovg::Path,
    rect: PhysicalRect,
    border_radius: PhysicalBorderRadius,
) {
    let x = rect.origin.x;
    let y = rect.origin.y;
    let width = rect.size.width;
    let height = rect.size.height;
    if let Some(border_radius) = border_radius.as_uniform() {
        // If we're drawing a circle, use directly connected bezier curves instead of
        // ones with intermediate LineTo verbs, as `rounded_rect` creates, to avoid
        // rendering artifacts due to those edges.
        if width.approx_eq(&height) && (border_radius * 2.).approx_eq(&width) {
            path.circle(x + border_radius, y + border_radius, border_radius);
        } else {
            path.rounded_rect(x, y, width, height, border_radius);
        }
    } else {
        path.rounded_rect_varying(
            x,
            y,
            width,
            height,
            border_radius.top_left,
            border_radius.top_right,
            border_radius.bottom_right,
            border_radius.bottom_left,
        );
    }
}
fn rect_with_radius_to_path(
    rect: PhysicalRect,
    border_radius: PhysicalBorderRadius,
) -> femtovg::Path {
    let mut path = femtovg::Path::new();
    append_rect_with_radius_to_path(&mut path, rect, border_radius);
    path
}

/// Whether the walk from an `Opacity` down to the `BackdropBlur` it wraps passes through `item`,
/// see `GLItemRenderer::draw_wrapped_backdrop_blur`.
fn passes_to_wrapped_backdrop_blur(item: Pin<items::ItemRef>) -> bool {
    items::ItemRef::downcast_pin::<items::Transform>(item).is_some()
        || items::ItemRef::downcast_pin::<Layer>(item).is_some()
        // A rounded clip renders its children into a layer, see `visit_clip`.
        || items::ItemRef::downcast_pin::<Clip>(item)
            .is_some_and(|clip| clip.logical_border_radius().is_zero())
}

/// Whether `visit_opacity` draws this blur instead of the layer it sits in,
/// see `GLItemRenderer::draw_wrapped_backdrop_blur`.
fn is_drawn_by_wrapping_opacity(blur_rc: &ItemRc) -> bool {
    let mut child = blur_rc.clone();
    while let Some(parent) = child.parent_item(ParentItemTraversalMode::StopAtPopups) {
        if parent.first_child().as_ref() != Some(&child) {
            return false;
        }
        let item = parent.borrow();
        if let Some(opacity) = items::ItemRef::downcast_pin::<Opacity>(item) {
            return opacity.wraps_backdrop_blur()
                && Opacity::need_layer(&parent, opacity.opacity());
        }
        if !passes_to_wrapped_backdrop_blur(item) {
            return false;
        }
        child = parent;
    }
    false
}

fn render_inset_box_shadow_image<R: femtovg::Renderer + TextureImporter>(
    canvas: &CanvasRc<R>,
    textures_to_delete_after_flush: &RefCell<Vec<Rc<Texture<R>>>>,
    current_render_target: femtovg::RenderTarget,
    shadow_options: &i_slint_core::graphics::boxshadow::BoxShadowOptions,
    pad: f32,
) -> Option<ItemGraphicsCacheEntry<R>> {
    let width = shadow_options.width.get();
    let height = shadow_options.height.get();
    let spread = shadow_options.spread.get();
    let offset_x = shadow_options.offset_x_inset;
    let offset_y = shadow_options.offset_y_inset;

    let shadow_image_width = (width.ceil() + 2. * pad) as u32;
    let shadow_image_height = (height.ceil() + 2. * pad) as u32;

    let shadow_image = Texture::new_empty_on_gpu(canvas, shadow_image_width, shadow_image_height)?;

    {
        let mut canvas = canvas.borrow_mut();
        canvas.save();
        canvas.set_render_target(shadow_image.as_render_target());
        canvas.reset();
        canvas.clear_rect(
            0,
            0,
            shadow_image_width,
            shadow_image_height,
            femtovg::Color::rgba(0, 0, 0, 0),
        );

        let mut ring_path = femtovg::Path::new();
        ring_path.rect(0., 0., shadow_image_width as f32, shadow_image_height as f32);
        let inner_rect = PhysicalRect::new(
            PhysicalPoint::new(pad + spread + offset_x, pad + spread + offset_y),
            PhysicalSize::new((width - 2. * spread).max(0.), (height - 2. * spread).max(0.)),
        );
        append_rect_with_radius_to_path(&mut ring_path, inner_rect, shadow_options.inner_radius());
        canvas.fill_path(
            &ring_path,
            &femtovg::Paint::color(femtovg::Color::rgb(255, 255, 255))
                .with_fill_rule(femtovg::FillRule::EvenOdd),
        );
        canvas.restore();
    }

    blur_and_colorize(
        canvas,
        textures_to_delete_after_flush,
        current_render_target,
        shadow_image,
        shadow_options,
    )
    .map(ItemGraphicsCacheEntry::Texture)
}

/// Blurs `shadow_image`, then paints it in the shadow color, keeping its alpha.
fn blur_and_colorize<R: femtovg::Renderer + TextureImporter>(
    canvas: &CanvasRc<R>,
    textures_to_delete_after_flush: &RefCell<Vec<Rc<Texture<R>>>>,
    current_render_target: femtovg::RenderTarget,
    shadow_image: Rc<Texture<R>>,
    shadow_options: &i_slint_core::graphics::boxshadow::BoxShadowOptions,
) -> Option<Rc<Texture<R>>> {
    let shadow_image = if shadow_options.blur.get() > 0. {
        let blurred_image =
            shadow_image.filter(femtovg::ImageFilter::gaussian_blur(shadow_options.blur_sigma()));
        textures_to_delete_after_flush.borrow_mut().push(shadow_image);
        blurred_image
    } else {
        shadow_image
    };
    let size = shadow_image.size()?;

    let mut canvas = canvas.borrow_mut();
    canvas.set_render_target(shadow_image.as_render_target());
    canvas.save_with(|canvas| {
        canvas.reset();
        canvas.global_composite_operation(femtovg::CompositeOperation::SourceIn);
        let mut full_rect = femtovg::Path::new();
        full_rect.rect(0., 0., size.width as f32, size.height as f32);
        canvas
            .fill_path(&full_rect, &femtovg::Paint::color(to_femtovg_color(&shadow_options.color)));
    });
    canvas.set_render_target(current_render_target);

    Some(shadow_image)
}

fn rect_to_path(r: PhysicalRect) -> femtovg::Path {
    rect_with_radius_to_path(r, PhysicalBorderRadius::default())
}

impl<'a, R: femtovg::Renderer + TextureImporter> GLItemRenderer<'a, R> {
    pub fn metrics(&self) -> RenderingMetrics {
        self.metrics.clone()
    }
}

impl<'a, R: femtovg::Renderer + TextureImporter> ItemRenderer for GLItemRenderer<'a, R> {
    fn global_alpha_transparent(&self) -> bool {
        self.state.last().unwrap().global_alpha == 0.0
    }

    fn draw_rectangle(
        &mut self,
        rect: Pin<&dyn RenderRectangle>,
        _: &ItemRc,
        size: LogicalSize,
        _cache: &CachedRenderingData,
    ) {
        let geometry = PhysicalRect::from(size * self.scale_factor);
        if geometry.is_empty() {
            return;
        }
        // Without anti-aliasing, the GPU's rasterization rules decide which device pixels a
        // fractional edge covers. Round the edges to device pixels instead, so that an image
        // under a rectangle of the same geometry doesn't peek out (#8796).
        let geometry = match self.translation_origin() {
            Some((x, y)) => {
                let origin = PhysicalPoint::new(x, y).to_vector();
                PhysicalRect::from_points([
                    (geometry.min() + origin).round() - origin,
                    (geometry.max() + origin).round() - origin,
                ])
            }
            None => geometry,
        };
        // TODO: cache path in item to avoid re-tesselation
        let path = rect_to_path(PhysicalRect::from_size(geometry.size));
        let paint = match self.brush_to_paint(rect.background(), geometry.size) {
            Some(paint) => paint,
            None => return,
        }
        // Since we're filling a straight rectangle with either color or gradient, save
        // the extra stroke triangle strip around the edges
        .with_anti_alias(false);
        let mut canvas = self.canvas.borrow_mut();
        canvas.save();
        canvas.translate(geometry.origin.x, geometry.origin.y);
        canvas.fill_path(&path, &paint);
        canvas.restore();
    }

    fn draw_border_rectangle(
        &mut self,
        rect: Pin<&dyn RenderBorderRectangle>,
        _: &ItemRc,
        size: LogicalSize,
        _: &CachedRenderingData,
    ) {
        let Some(layout) = BorderRectLayout::new(rect, size, self.scale_factor) else {
            return;
        };

        let fill_paint = self.brush_to_paint(rect.background(), layout.brush_size);

        let border_paint = if layout.border_width.get() > 0.0 {
            self.brush_to_paint(layout.border_color, layout.brush_size).map(|mut paint| {
                paint.set_line_width(layout.border_width.get());
                paint
            })
        } else {
            None
        };

        let mut canvas = self.canvas.borrow_mut();
        if let Some(paint) = fill_paint {
            let background_path =
                rect_with_radius_to_path(layout.background_rect, layout.background_radius);
            canvas.fill_path(&background_path, &paint);
        }
        if let Some(border_paint) = border_paint {
            let border_path = rect_with_radius_to_path(layout.border_rect, layout.border_radius);
            canvas.stroke_path(&border_path, &border_paint);
        }
    }

    fn draw_window_background(
        &mut self,
        rect: Pin<&dyn RenderRectangle>,
        _self_rc: &ItemRc,
        _size: LogicalSize,
        _cache: &CachedRenderingData,
    ) {
        // Register a dependency for the dirty tracking; the actual rendering is done earlier in FemtoVGRenderer.
        let _ = rect.background();
    }

    fn draw_image(
        &mut self,
        image: Pin<&dyn RenderImage>,
        item_rc: &ItemRc,
        size: LogicalSize,
        _cache: &CachedRenderingData,
    ) {
        self.draw_image_impl(item_rc, image, size);
    }

    fn draw_text(
        &mut self,
        text: Pin<&dyn RenderText>,
        self_rc: &ItemRc,
        size: LogicalSize,
        _cache: &CachedRenderingData,
    ) {
        let (horizontal, vertical) = text.alignment();
        let anchor = i_slint_core::item_rendering::text_alignment_anchor(
            size * self.scale_factor,
            horizontal,
            vertical,
        );
        let restore = Self::pixel_align_origin(&mut self.canvas.borrow_mut(), anchor);
        sharedparley::draw_text(self, text, Some(self_rc), size, Some(self.text_layout_cache));
        if restore {
            self.canvas.borrow_mut().restore();
        }
    }

    fn draw_text_input(
        &mut self,
        text_input: Pin<&items::TextInput>,
        self_rc: &ItemRc,
        size: LogicalSize,
    ) {
        let anchor = i_slint_core::item_rendering::text_alignment_anchor(
            size * self.scale_factor,
            text_input.horizontal_alignment(),
            text_input.vertical_alignment(),
        );
        let restore = Self::pixel_align_origin(&mut self.canvas.borrow_mut(), anchor);
        sharedparley::draw_text_input(self, text_input, self_rc, size, self.text_layout_cache);
        if restore {
            self.canvas.borrow_mut().restore();
        }
    }

    fn draw_path(&mut self, path: Pin<&items::Path>, item_rc: &ItemRc, size: LogicalSize) {
        let (offset, path_events) = match path.fitted_path_events(item_rc) {
            Some(offset_and_events) => offset_and_events,
            None => return,
        };

        let mut femtovg_path = femtovg::Path::new();

        /// Contrary to the SVG spec, femtovg does not use the orientation of the path to
        /// know if it needs to fill or not some part, it uses its own Solidity enum.
        /// We must then compute ourself the orientation and set the Solidity accordingly.
        #[derive(Default)]
        struct OrientationCalculator {
            area: f32,
            prev: Point,
        }

        impl OrientationCalculator {
            fn add_point(&mut self, p: Point) {
                self.area += (p.x - self.prev.x) * (p.y + self.prev.y);
                self.prev = p;
            }
        }

        use femtovg::Solidity;

        let mut orient = OrientationCalculator::default();

        for x in path_events.iter() {
            match x {
                lyon_path::Event::Begin { at } => {
                    femtovg_path.solidity(if orient.area < 0. {
                        Solidity::Hole
                    } else {
                        Solidity::Solid
                    });
                    femtovg_path
                        .move_to(at.x * self.scale_factor.get(), at.y * self.scale_factor.get());
                    orient.area = 0.;
                    orient.prev = at;
                }
                lyon_path::Event::Line { from: _, to } => {
                    femtovg_path
                        .line_to(to.x * self.scale_factor.get(), to.y * self.scale_factor.get());
                    orient.add_point(to);
                }
                lyon_path::Event::Quadratic { from: _, ctrl, to } => {
                    femtovg_path.quad_to(
                        ctrl.x * self.scale_factor.get(),
                        ctrl.y * self.scale_factor.get(),
                        to.x * self.scale_factor.get(),
                        to.y * self.scale_factor.get(),
                    );
                    orient.add_point(to);
                }

                lyon_path::Event::Cubic { from: _, ctrl1, ctrl2, to } => {
                    femtovg_path.bezier_to(
                        ctrl1.x * self.scale_factor.get(),
                        ctrl1.y * self.scale_factor.get(),
                        ctrl2.x * self.scale_factor.get(),
                        ctrl2.y * self.scale_factor.get(),
                        to.x * self.scale_factor.get(),
                        to.y * self.scale_factor.get(),
                    );
                    orient.add_point(to);
                }
                lyon_path::Event::End { last: _, first: _, close } => {
                    femtovg_path.solidity(if orient.area < 0. {
                        Solidity::Hole
                    } else {
                        Solidity::Solid
                    });
                    if close {
                        femtovg_path.close()
                    }
                }
            }
        }

        let anti_alias = path.anti_alias();

        let fill_paint =
            self.brush_to_paint(path.fill(), size * self.scale_factor).map(|mut fill_paint| {
                fill_paint.set_fill_rule(match path.fill_rule() {
                    FillRule::Evenodd => femtovg::FillRule::EvenOdd,
                    FillRule::Nonzero | _ => femtovg::FillRule::NonZero,
                });
                fill_paint.set_anti_alias(anti_alias);
                fill_paint
            });

        let border_paint =
            self.brush_to_paint(path.stroke(), size * self.scale_factor).map(|mut paint| {
                paint.set_line_width((path.stroke_width() * self.scale_factor).get());
                paint.set_line_cap(match path.stroke_line_cap() {
                    items::LineCap::Round => femtovg::LineCap::Round,
                    items::LineCap::Square => femtovg::LineCap::Square,
                    items::LineCap::Butt | _ => femtovg::LineCap::Butt,
                });
                paint.set_line_join(match path.stroke_line_join() {
                    items::LineJoin::Round => femtovg::LineJoin::Round,
                    items::LineJoin::Bevel => femtovg::LineJoin::Bevel,
                    items::LineJoin::Miter | _ => femtovg::LineJoin::Miter,
                });
                paint.set_miter_limit(path.stroke_miter_limit());
                paint.set_line_dash(
                    &path
                        .stroke_dash_array()
                        .iter()
                        .map(|x| x * self.scale_factor.get() + 0.02)
                        .collect::<Vec<_>>(),
                );
                paint.set_line_dash_offset(
                    path.stroke_dash_offset().get() * self.scale_factor.get(),
                );
                paint.set_anti_alias(anti_alias);
                paint
            });

        let offset = offset * self.scale_factor;
        self.canvas.borrow_mut().save_with(|canvas| {
            canvas.translate(offset.x, offset.y);
            if let Some(fill_paint) = &fill_paint {
                canvas.fill_path(&femtovg_path, fill_paint);
            }
            if let Some(border_paint) = &border_paint {
                canvas.stroke_path(&femtovg_path, border_paint);
            }
        })
    }

    fn draw_box_shadow(
        &mut self,
        box_shadow: Pin<&items::BoxShadow>,
        item_rc: &ItemRc,
        size: LogicalSize,
    ) {
        if box_shadow.color().alpha() == 0 {
            return;
        }

        let current_render_target = self.current_render_target();
        // femtovg's Gaussian kernel reaches `ceil(3 * sigma)`, and sigma is blur / 2.
        let inset_pad = (1.5 * (box_shadow.blur() * self.scale_factor).get()).ceil().max(0.);
        let cache_entry = self.box_shadow_cache.get_box_shadow(
            item_rc,
            self.graphics_cache,
            box_shadow,
            self.scale_factor,
            |shadow_options| {
                if shadow_options.inset {
                    return render_inset_box_shadow_image(
                        &self.canvas,
                        &self.textures_to_delete_after_flush,
                        current_render_target,
                        shadow_options,
                        inset_pad,
                    );
                }
                let blur = shadow_options.blur;
                let (background, layout) = shadow_options.source.as_ref()?;
                if shadow_options.shape_size().is_empty() {
                    return None;
                }
                let fill_paint = self.brush_to_paint(background.clone(), layout.brush_size);
                let border_paint =
                    self.brush_to_paint(layout.border_color.clone(), layout.brush_size);
                let shadow_rect = PhysicalRect::from_size(shadow_options.drop_texture_size());

                let shadow_image_width = shadow_rect.width().ceil() as u32;
                let shadow_image_height = shadow_rect.height().ceil() as u32;

                let shadow_image = Texture::new_empty_on_gpu(
                    &self.canvas,
                    shadow_image_width,
                    shadow_image_height,
                )?;

                {
                    let mut canvas = self.canvas.borrow_mut();
                    canvas.save();

                    canvas.set_render_target(shadow_image.as_render_target());

                    canvas.reset();

                    canvas.clear_rect(
                        0,
                        0,
                        shadow_rect.width().ceil() as u32,
                        shadow_rect.height().ceil() as u32,
                        femtovg::Color::rgba(0, 0, 0, 0),
                    );

                    let pad = blur.get() + shadow_options.spread.get();
                    canvas.translate(pad, pad);
                    if !layout.background_rect.is_empty()
                        && let Some(paint) = fill_paint
                    {
                        canvas.fill_path(
                            &rect_with_radius_to_path(
                                layout.background_rect,
                                layout.background_radius,
                            ),
                            &paint,
                        );
                    }
                    if layout.border_width.get() > 0.
                        && let Some(mut paint) = border_paint
                    {
                        paint.set_line_width(layout.border_width.get());
                        canvas.stroke_path(
                            &rect_with_radius_to_path(layout.border_rect, layout.border_radius),
                            &paint,
                        );
                    }
                    canvas.restore();
                }

                blur_and_colorize(
                    &self.canvas,
                    &self.textures_to_delete_after_flush,
                    current_render_target,
                    shadow_image,
                    shadow_options,
                )
                .map(ItemGraphicsCacheEntry::Texture)
            },
        );

        let shadow_image = match cache_entry.as_ref().and_then(|entry| entry.as_texture()) {
            Some(cached_shadow_image) => cached_shadow_image,
            None => return, // Zero width or height shadow
        };

        let shadow_image_size = match shadow_image.size() {
            Some(size) => size,
            None => return,
        };

        if box_shadow.inset() {
            let geometry_path = rect_with_radius_to_path(
                PhysicalRect::new(
                    PhysicalPoint::new(inset_pad, inset_pad),
                    size * self.scale_factor,
                ),
                box_shadow.logical_border_radius() * self.scale_factor,
            );
            let shadow_image_paint = shadow_image.as_paint();
            self.canvas.borrow_mut().save_with(|canvas| {
                canvas.translate(-inset_pad, -inset_pad);
                canvas.fill_path(&geometry_path, &shadow_image_paint);
            });
            return;
        }

        let shadow_image_paint = shadow_image.as_paint().with_anti_alias(false);
        let pad = ((box_shadow.blur() + box_shadow.spread()) * self.scale_factor).get();
        let offset = LogicalPoint::from_lengths(box_shadow.offset_x(), box_shadow.offset_y())
            * self.scale_factor;
        let mut shadow_image_rect = femtovg::Path::new();
        shadow_image_rect.rect(
            0.,
            0.,
            shadow_image_size.width as f32,
            shadow_image_size.height as f32,
        );
        self.canvas.borrow_mut().save_with(|canvas| {
            canvas.translate(offset.x - pad, offset.y - pad);
            canvas.fill_path(&shadow_image_rect, &shadow_image_paint);
        });
    }

    fn draw_backdrop_blur(
        &mut self,
        backdrop_blur: Pin<&i_slint_core::items::BackdropBlur>,
        self_rc: &ItemRc,
        size: LogicalSize,
    ) {
        if !i_slint_core::properties::evaluate_no_tracking(|| is_drawn_by_wrapping_opacity(self_rc))
        {
            self.blur_backdrop(backdrop_blur, size);
        }
    }

    fn visit_opacity(
        &mut self,
        opacity_item: Pin<&Opacity>,
        item_rc: &ItemRc,
        _size: LogicalSize,
    ) -> RenderingResult {
        let opacity = opacity_item.opacity();
        if Opacity::need_layer(item_rc, opacity) {
            if opacity_item.wraps_backdrop_blur() {
                self.save_state();
                self.apply_opacity(opacity);
                self.draw_wrapped_backdrop_blur(item_rc);
                self.restore_state();
            }
            self.render_and_blend_layer(opacity, item_rc)
        } else {
            self.apply_opacity(opacity);
            self.layer_cache.release(item_rc);
            RenderingResult::ContinueRenderingChildren
        }
    }

    fn visit_layer(
        &mut self,
        layer_item: Pin<&Layer>,
        self_rc: &ItemRc,
        _size: LogicalSize,
    ) -> RenderingResult {
        // A cached layer would hide the backdrop from the blur, see `draw_wrapped_backdrop_blur`.
        if layer_item.cache_rendering_hint() && !layer_item.wraps_backdrop_blur() {
            self.render_and_blend_layer(1.0, self_rc)
        } else {
            self.layer_cache.release(self_rc);
            RenderingResult::ContinueRenderingChildren
        }
    }

    fn visit_clip(
        &mut self,
        clip_item: Pin<&Clip>,
        item_rc: &ItemRc,
        size: LogicalSize,
    ) -> RenderingResult {
        if !clip_item.clip() {
            return RenderingResult::ContinueRenderingChildren;
        }

        // Note: This is correct, combine_clip and get_current_clip operate on logical coordinates.
        let (clip_rect, clip_radius) = i_slint_core::item_rendering::clip_content_box(
            size,
            clip_item.logical_border_radius(),
            clip_item.border_width(),
        );

        // If clipping is enabled but the clip element is outside the visible range, then we don't
        // need to bother doing anything, not even rendering the children.
        if !self.get_current_clip().intersects(&clip_rect) {
            return RenderingResult::ContinueRenderingWithoutChildren;
        }

        if !clip_radius.is_zero() {
            if let Some((layer_origin, layer_image)) =
                i_slint_core::item_rendering::render_layer(self, item_rc)
                && let Some(layer_image_size) = layer_image.size()
            {
                let layer_image_width = layer_image_size.width as f32;
                let layer_image_height = layer_image_size.height as f32;
                let layer_image_paint = femtovg::Paint::image(
                    layer_image.id(),
                    layer_origin.x,
                    layer_origin.y,
                    layer_image_width,
                    layer_image_height,
                    0.0,
                    1.0,
                );

                let layer_path = rect_with_radius_to_path(
                    clip_rect * self.scale_factor,
                    clip_radius * self.scale_factor,
                );

                self.canvas.borrow_mut().save_with(|canvas| {
                    // Blit the layer on whole device pixels, or the texture is resampled and its
                    // content looks blurry, as in a context menu opened at the fractional pointer
                    // position Wayland reports.
                    let aligned = Self::pixel_align_origin(canvas, layer_origin);
                    // The layer_path can be bigger than the layer image (e.g. when the children occupy
                    // a smaller region than the clip), so clip to avoid the image paint extending past
                    // the image bounds.
                    canvas.intersect_scissor(
                        layer_origin.x,
                        layer_origin.y,
                        layer_image_width,
                        layer_image_height,
                    );
                    canvas.fill_path(&layer_path, &layer_image_paint);
                    if aligned {
                        canvas.restore();
                    }
                });
            }

            RenderingResult::ContinueRenderingWithoutChildren
        } else {
            self.layer_cache.release(item_rc);
            self.combine_clip(clip_rect, clip_radius);
            RenderingResult::ContinueRenderingChildren
        }
    }

    fn combine_clip(&mut self, clip_rect: LogicalRect, radius: LogicalBorderRadius) -> bool {
        let clip = &mut self.state.last_mut().unwrap().scissor;
        let clip_region_valid = match clip.intersection(&clip_rect) {
            Some(r) => {
                *clip = r;
                true
            }
            None => {
                *clip = LogicalRect::default();
                false
            }
        };

        let phys_rect = clip_rect * self.scale_factor;
        self.canvas.borrow_mut().intersect_scissor(
            phys_rect.origin.x,
            phys_rect.origin.y,
            phys_rect.size.width,
            phys_rect.size.height,
        );

        // femtovg only supports rectangular clipping. Non-rectangular clips must be handled via
        // `visit_clip`, which renders children into a layer.
        debug_assert!(radius.is_zero());

        clip_region_valid
    }

    fn get_current_clip(&self) -> LogicalRect {
        self.state.last().unwrap().scissor
    }

    fn save_state(&mut self) {
        self.canvas.borrow_mut().save();
        self.state.push(self.state.last().unwrap().clone());
    }

    fn restore_state(&mut self) {
        self.state.pop();
        self.canvas.borrow_mut().restore();
    }

    fn scale_factor(&self) -> ScaleFactor {
        self.scale_factor
    }

    fn draw_cached_pixmap(
        &mut self,
        item_rc: &ItemRc,
        update_fn: &dyn Fn(&mut dyn FnMut(u32, u32, &[u8])),
    ) {
        let canvas = &self.canvas;

        let cache_entry = self.graphics_cache.get_or_update_cache_entry(item_rc, || {
            let mut cached_image = None;
            update_fn(&mut |width: u32, height: u32, data: &[u8]| {
                use rgb::FromSlice;
                let img = imgref::Img::new(data.as_rgba(), width as usize, height as usize);
                if let Ok(image_id) =
                    canvas.borrow_mut().create_image(img, femtovg::ImageFlags::PREMULTIPLIED)
                {
                    cached_image =
                        Some(ItemGraphicsCacheEntry::Texture(Texture::adopt(canvas, image_id)))
                };
            });
            cached_image
        });
        let image_id = match cache_entry {
            Some(ItemGraphicsCacheEntry::Texture(texture)) => texture.id,
            Some(
                ItemGraphicsCacheEntry::Image(..) | ItemGraphicsCacheEntry::ColorizedImage { .. },
            ) => {
                unreachable!()
            }
            None => return,
        };
        let mut canvas = self.canvas.borrow_mut();

        let image_info = canvas.image_info(image_id).unwrap();
        let (width, height) = (image_info.width() as f32, image_info.height() as f32);
        let fill_paint = femtovg::Paint::image(image_id, 0., 0., width, height, 0.0, 1.0);
        let mut path = femtovg::Path::new();
        path.rect(0., 0., width, height);
        Self::align_canvas_during(&mut canvas, |canvas| {
            canvas.fill_path(&path, &fill_paint);
        });
    }

    fn draw_string(&mut self, string: &str, color: Color) {
        sharedparley::draw_text(
            self,
            std::pin::pin!((SharedString::from(string), Brush::from(color))),
            None,
            logical_size_from_api(self.window.size().to_logical(self.scale_factor().get())),
            None,
        );
    }

    fn draw_image_direct(&mut self, image: i_slint_core::graphics::Image) {
        let target_size = LogicalSize::from_untyped(image.size().cast()) * self.scale_factor;
        if target_size.is_empty() {
            return;
        }

        let image_inner: &ImageInner = (&image).into();

        let target_size_for_scalable_source = image_inner.is_svg().then(|| target_size.cast());

        let Some(cached_image) = TextureCacheKey::new(
            image_inner,
            target_size_for_scalable_source,
            Default::default(),
            Default::default(),
        )
        .and_then(|cache_key| {
            self.texture_cache.borrow_mut().lookup_image_in_cache_or_create(cache_key, || {
                Texture::new_from_image(
                    image_inner,
                    &self.canvas,
                    target_size_for_scalable_source,
                    Default::default(),
                    Default::default(),
                )
            })
        })
        .or_else(|| {
            Texture::new_from_image(
                image_inner,
                &self.canvas,
                target_size_for_scalable_source,
                Default::default(),
                Default::default(),
            )
        }) else {
            return;
        };

        let image_size = cached_image.size().unwrap_or_default().cast();

        self.canvas.borrow_mut().save_with(|canvas| {
            // We preserve the rectangular shape of the image, so there's no need to apply anti-aliasing
            // at the edges
            Self::fill_image(
                canvas,
                &cached_image,
                image_size,
                euclid::Rect::from_size(image_size),
                Point::default(),
                image_size,
                false,
                false,
            );
        })
    }

    fn window(&self) -> &i_slint_core::window::WindowInner {
        i_slint_core::window::WindowInner::from_pub(self.window)
    }

    fn as_any(&mut self) -> Option<&mut dyn std::any::Any> {
        None
    }

    fn translate(&mut self, distance: LogicalVector) {
        let physical_distance = distance * self.scale_factor;
        self.canvas.borrow_mut().translate(physical_distance.x, physical_distance.y);
        let clip = &mut self.state.last_mut().unwrap().scissor;
        *clip = clip.translate(-distance)
    }

    fn rotate(&mut self, angle_in_degrees: f32) {
        let angle_in_radians = angle_in_degrees.to_radians();
        self.canvas.borrow_mut().rotate(angle_in_radians);
        let clip = &mut self.state.last_mut().unwrap().scissor;
        // Compute the bounding box of the rotated rectangle
        let (sin, cos) = (-angle_in_radians).sin_cos();
        let rotate_point = |p: LogicalPoint| (p.x * cos - p.y * sin, p.x * sin + p.y * cos);
        let corners = [
            rotate_point(clip.origin),
            rotate_point(clip.origin + euclid::vec2(clip.width(), 0.)),
            rotate_point(clip.origin + euclid::vec2(0., clip.height())),
            rotate_point(clip.origin + clip.size),
        ];
        let origin: LogicalPoint = (
            corners.iter().fold(f32::MAX, |a, b| b.0.min(a)),
            corners.iter().fold(f32::MAX, |a, b| b.1.min(a)),
        )
            .into();
        let end: LogicalPoint = (
            corners.iter().fold(f32::MIN, |a, b| b.0.max(a)),
            corners.iter().fold(f32::MIN, |a, b| b.1.max(a)),
        )
            .into();
        *clip = LogicalRect::new(origin, (end - origin).into());
    }

    fn scale(&mut self, x_factor: f32, y_factor: f32) {
        self.canvas.borrow_mut().scale(x_factor, y_factor);
        let clip = &mut self.state.last_mut().unwrap().scissor;
        clip.origin.x /= x_factor;
        clip.origin.y /= y_factor;
        clip.size.width /= x_factor;
        clip.size.height /= y_factor;
    }

    fn apply_opacity(&mut self, opacity: f32) {
        let state = &mut self.state.last_mut().unwrap().global_alpha;
        *state *= opacity;
        self.canvas.borrow_mut().set_global_alpha(*state);
    }
}

#[derive(Clone)]
pub enum GlyphBrush {
    Fill(femtovg::Paint),
    Stroke(femtovg::Paint),
}

impl<'a, R: femtovg::Renderer + TextureImporter> GlyphRenderer for GLItemRenderer<'a, R> {
    type PlatformBrush = GlyphBrush;

    fn platform_text_fill_brush(
        &mut self,
        brush: Brush,
        size: LogicalSize,
    ) -> Option<Self::PlatformBrush> {
        self.brush_to_paint(brush, size * self.scale_factor).map(GlyphBrush::Fill)
    }

    fn platform_brush_for_color(
        &mut self,
        color: &i_slint_core::Color,
    ) -> Option<Self::PlatformBrush> {
        if color.alpha() == 0 {
            None
        } else {
            Some(GlyphBrush::Fill(femtovg::Paint::color(to_femtovg_color(color))))
        }
    }

    fn platform_text_stroke_brush(
        &mut self,
        stroke_brush: Brush,
        physical_stroke_width: f32,
        size: LogicalSize,
    ) -> Option<Self::PlatformBrush> {
        match self.brush_to_paint(stroke_brush.clone(), size * self.scale_factor) {
            Some(mut paint) => {
                paint.set_line_width(physical_stroke_width);
                Some(GlyphBrush::Stroke(paint))
            }
            None => None,
        }
    }

    fn snap_selection_x(&self, x: f32) -> f32 {
        let Some((origin, _)) = self.translation_origin() else { return x };
        (origin + x).round() - origin
    }

    fn snap_y(&self, y: f32) -> f32 {
        let Some((_, origin)) = self.translation_origin() else { return y };
        (origin + y).round() - origin
    }

    fn draw_glyph_run(
        &mut self,
        font: &parley::FontData,
        font_size: PhysicalLength,
        normalized_coords: &[i16],
        synthesis: &fontique::Synthesis,
        mut brush: Self::PlatformBrush,
        y_offset: sharedparley::PhysicalLength,
        _baseline: sharedparley::PhysicalLength,
        glyphs_it: &mut dyn Iterator<Item = parley::layout::Glyph>,
    ) {
        // FemtoVG skips grayscale and monochrome glyph bitmaps.
        if matches!(brush, GlyphBrush::Fill(_))
            && sharedparley::fill_bitmap_only_glyphs(
                self, font, font_size, &brush, y_offset, glyphs_it,
            )
        {
            return;
        }
        let font_id = font_cache::FONT_CACHE.with(|cache| cache.borrow_mut().font(font));

        // femtovg samples its glyph atlas with nearest-neighbor filtering, which is unstable
        // when a glyph quad lands at exactly half a pixel (femtovg/femtovg#426).
        // It only snaps the glyph positions, so move the translation's fraction into them.
        let (dx, dy) =
            self.translation_origin().map_or((0., 0.), |(x, y)| (x - x.round(), y - y.round()));
        let mut canvas = self.canvas.borrow_mut();
        let restore_alignment = Self::pixel_align_origin(&mut canvas, PhysicalPoint::default());

        let mut glyphs_it = glyphs_it
            .map(|glyph| femtovg::PositionedGlyph {
                x: glyph.x + dx,
                y: glyph.y + y_offset.get() + dy,
                glyph_id: glyph.id as u16,
            })
            .peekable();

        // Faux italic for a font without an italic face: lean the glyphs to the right around
        // the baseline.
        let skew = synthesis.skew().zip(glyphs_it.peek().map(|glyph| glyph.y));
        if let Some((skew_degrees, baseline)) = skew {
            canvas.save();
            canvas.translate(0., baseline);
            canvas.skew_x(-skew_degrees.to_radians());
            canvas.translate(0., -baseline);
        }

        match &mut brush {
            GlyphBrush::Fill(paint) => {
                paint.set_font_size(font_size.get());
                canvas.fill_glyph_run(font_id, normalized_coords, glyphs_it, paint).unwrap();
            }
            GlyphBrush::Stroke(paint) => {
                paint.set_font_size(font_size.get());
                canvas.stroke_glyph_run(font_id, normalized_coords, glyphs_it, paint).unwrap();
            }
        }

        if skew.is_some() {
            canvas.restore();
        }
        if restore_alignment {
            canvas.restore();
        }
    }

    fn fill_rectangle(
        &mut self,
        physical_rect: sharedparley::PhysicalRect,
        brush: Self::PlatformBrush,
        radius: sharedparley::PhysicalLength,
        border: Option<sharedparley::RectangleBorder<Self::PlatformBrush>>,
    ) {
        let fill_paint = match brush {
            GlyphBrush::Fill(paint) => paint,
            GlyphBrush::Stroke(paint) => paint,
        };

        let mut path = femtovg::Path::new();
        if radius.get() > 0.0 {
            path.rounded_rect(
                physical_rect.min_x(),
                physical_rect.min_y(),
                physical_rect.width(),
                physical_rect.height(),
                radius.get(),
            );
        } else {
            path.rect(
                physical_rect.min_x(),
                physical_rect.min_y(),
                physical_rect.width(),
                physical_rect.height(),
            );
        }

        let stroke_paint = border.and_then(|sharedparley::RectangleBorder { brush, width }| {
            (width.get() > 0.0).then(|| {
                let mut paint = match brush {
                    GlyphBrush::Fill(paint) => paint,
                    GlyphBrush::Stroke(paint) => paint,
                };
                paint.set_line_width(width.get());
                paint.set_anti_alias(true);
                paint
            })
        });

        let mut canvas = self.canvas.borrow_mut();
        canvas.fill_path(&path, &fill_paint);
        if let Some(sp) = stroke_paint.as_ref() {
            canvas.stroke_path(&path, sp);
        }
    }
}

impl<'a, R: femtovg::Renderer + TextureImporter> LayerRenderer<'a> for GLItemRenderer<'a, R> {
    type LayerTarget = Rc<Texture<R>>;
    type Image = Rc<Texture<R>>;

    fn layer_cache(&self) -> &'a ItemCache<Option<(PhysicalPoint, Self::Image)>> {
        self.layer_cache
    }

    fn create_layer_target(
        &mut self,
        item_rc: &ItemRc,
        physical_size: euclid::Size2D<f32, i_slint_core::lengths::PhysicalPx>,
    ) -> Option<Self::LayerTarget> {
        let size = physical_size.ceil().try_cast::<u32>()?;

        // Reuse the previously cached layer texture if its size matches: the
        // cache entry holds the only other reference, so once we return from
        // the outer `get_or_update_cache_entry` that ref is dropped.
        let reused = self.layer_cache.with_entry(item_rc, |cache_entry| match cache_entry {
            Some((_, texture)) if texture.size() == Some(size.to_untyped()) => {
                let cloned = texture.clone();
                debug_assert_eq!(Rc::strong_count(&cloned), 2);
                Some(cloned)
            }
            _ => None,
        });

        reused.or_else(|| {
            *self.metrics.layers_created.as_mut().unwrap() += 1;
            Texture::new_empty_on_gpu(&self.canvas, size.width, size.height)
        })
    }

    fn render_into_layer(
        &mut self,
        layer_image: Self::LayerTarget,
        item_rc: &ItemRc,
        bounding_rect: LogicalRect,
    ) -> Self::Image {
        let render_target = layer_image.as_render_target();
        let size = layer_image.size().unwrap_or_default();
        let previous_render_target = self.current_render_target();
        let physical_origin = bounding_rect.origin.cast() * self.scale_factor;

        self.save_state();
        *self.state.last_mut().unwrap() = State {
            scissor: bounding_rect,
            global_alpha: 1.,
            current_render_target: render_target,
        };

        {
            let mut canvas = self.canvas.borrow_mut();
            canvas.set_render_target(render_target);
            canvas.reset();
            canvas.clear_rect(0, 0, size.width, size.height, femtovg::Color::rgba(0, 0, 0, 0));
            canvas.translate(-physical_origin.x, -physical_origin.y);
        }

        let window_adapter = self.window().window_adapter();
        i_slint_core::item_rendering::render_item_children(
            self,
            item_rc.item_tree(),
            item_rc.index() as isize,
            &window_adapter,
        );

        self.canvas.borrow_mut().set_render_target(previous_render_target);
        self.restore_state();

        layer_image
    }
}

impl<'a, R: femtovg::Renderer + TextureImporter> GLItemRenderer<'a, R> {
    /// The device position of the item's origin, when the canvas only translates the item.
    fn translation_origin(&self) -> Option<(f32, f32)> {
        let [a, b, c, d, x, y] = self.canvas.borrow().transform().0;
        let translation_only =
            a.approx_eq(&1.) && b.approx_eq(&0.) && c.approx_eq(&0.) && d.approx_eq(&1.);
        translation_only.then_some((x, y))
    }

    pub(super) fn new(
        canvas: &CanvasRc<R>,
        graphics_cache: &'a ItemGraphicsCache<R>,
        layer_cache: &'a LayerCache<R>,
        texture_cache: &'a RefCell<super::images::TextureCache<R>>,
        box_shadow_cache: &'a FemtovgBoxShadowCache<R>,
        text_layout_cache: &'a sharedparley::TextLayoutCache,
        window: &'a i_slint_core::api::Window,
        width: u32,
        height: u32,
        render_target: femtovg::RenderTarget,
    ) -> Self {
        let scale_factor = ScaleFactor::new(window.scale_factor());
        Self {
            graphics_cache,
            layer_cache,
            texture_cache,
            box_shadow_cache,
            canvas: canvas.clone(),
            textures_to_delete_after_flush: Default::default(),
            window,
            scale_factor,
            text_layout_cache,
            state: vec![State {
                scissor: LogicalRect::new(
                    LogicalPoint::default(),
                    PhysicalSize::new(width as f32, height as f32) / scale_factor,
                ),
                global_alpha: 1.,
                current_render_target: render_target,
            }],
            metrics: RenderingMetrics { layers_created: Some(0), ..Default::default() },
        }
    }

    // In some cases (e.g. when rendering text), the canvas needs to be aligned to the pixel grid.
    // Otherwise, even with nearest-neighbor scaling, the glyphs can have strange artifacts, as
    // the nearest-neighbor algorithm is unstable if the pixel coordinate is at exactly 0.5px,
    // which is very noticeable with text.
    //
    // Note that this will currently only align the canvas if it is not rotated and not scaled.
    fn align_canvas_during<Result>(
        canvas: &mut Canvas<R>,
        fun: impl FnOnce(&mut Canvas<R>) -> Result,
    ) -> Result {
        let original_transform = canvas.transform();
        let [a, b, c, d, x, y] = original_transform.0;

        let is_translate_only =
            a.approx_eq(&1.) && b.approx_eq(&0.) && c.approx_eq(&0.) && d.approx_eq(&1.);
        if !is_translate_only {
            return fun(canvas);
        }

        let floored_transform =
            Transform2D::new(a.round(), b.round(), c.round(), d.round(), x.round(), y.round());
        canvas.reset_transform();
        canvas.set_transform(&floored_transform);

        let result = fun(canvas);

        canvas.reset_transform();
        canvas.set_transform(&original_transform);
        result
    }

    // Aligns the canvas origin so that `origin + extra_offset` will end up on the device pixel
    // grid. Returns whether alignment was applied, in which case the caller must call
    // `canvas.restore()` afterwards.
    //
    // Note that this will currently only align the canvas if it is not rotated and not scaled.
    fn pixel_align_origin(canvas: &mut Canvas<R>, extra_offset: PhysicalPoint) -> bool {
        let [a, b, c, d, x, y] = canvas.transform().0;

        let is_translate_only =
            a.approx_eq(&1.) && b.approx_eq(&0.) && c.approx_eq(&0.) && d.approx_eq(&1.);
        if !is_translate_only {
            return false;
        }

        let (combined_x, combined_y) = (x + extra_offset.x, y + extra_offset.y);
        let (rounded_x, rounded_y) = (combined_x.round(), combined_y.round());
        if rounded_x == combined_x && rounded_y == combined_y {
            return false;
        }

        let new_x = x + (rounded_x - combined_x);
        let new_y = y + (rounded_y - combined_y);
        canvas.save();
        canvas.reset_transform();
        canvas.set_transform(&Transform2D::new(a, b, c, d, new_x, new_y));
        true
    }

    /// Draws the `BackdropBlur` under an `Opacity` that wraps it onto the current target.
    /// The layer the blur sits in starts out transparent, so the blur there sees nothing.
    /// Under opaque content in the layer, the blur still shows through by `1 - opacity`.
    fn draw_wrapped_backdrop_blur(&mut self, opacity_rc: &ItemRc) {
        let mut child = opacity_rc.first_child();
        while let Some(item_rc) = child {
            let geometry = item_rc.geometry();
            self.translate(geometry.origin.to_vector());
            let item = item_rc.borrow();
            if let Some(blur) = items::ItemRef::downcast_pin::<items::BackdropBlur>(item) {
                self.blur_backdrop(blur, geometry.size);
                return;
            }
            if !passes_to_wrapped_backdrop_blur(item) {
                return;
            }
            if items::ItemRef::downcast_pin::<Layer>(item).is_none() {
                let result = item.as_ref().render(
                    &mut (self as &mut dyn ItemRenderer),
                    &item_rc,
                    geometry.size,
                );
                if matches!(result, RenderingResult::ContinueRenderingWithoutChildren) {
                    return;
                }
            }
            child = item_rc.first_child();
        }
    }

    fn blur_backdrop(
        &mut self,
        backdrop_blur: Pin<&i_slint_core::items::BackdropBlur>,
        size: LogicalSize,
    ) {
        let sigma = (backdrop_blur.blur() * self.scale_factor).get();
        if sigma <= 0. {
            return;
        }
        let path = rect_with_radius_to_path(
            PhysicalRect::from_size(size * self.scale_factor),
            backdrop_blur.logical_border_radius() * self.scale_factor,
        );
        // Errors leave the target untouched, so the backdrop just stays sharp.
        let _ = self.canvas.borrow_mut().blur_path(&path, femtovg::FillRule::NonZero, sigma);
    }

    fn render_and_blend_layer(&mut self, alpha_tint: f32, item_rc: &ItemRc) -> RenderingResult {
        if let Some((layer_origin, layer_image)) =
            i_slint_core::item_rendering::render_layer(self, item_rc)
            && let Some(layer_size) = layer_image.size()
        {
            let mut layer_path = femtovg::Path::new();
            // On the paint for the layer, we don't need anti-aliasing on the fringes,
            // since we are just blitting a texture. This saves a triangle strip for the stroke.
            let layer_image_paint =
                layer_image.as_paint_with_alpha(alpha_tint).with_anti_alias(false);

            self.canvas.borrow_mut().save_with(|canvas| {
                canvas.translate(layer_origin.x, layer_origin.y);
                layer_path.rect(0., 0., layer_size.width as _, layer_size.height as _);
                Self::align_canvas_during(canvas, |canvas| {
                    canvas.fill_path(&layer_path, &layer_image_paint);
                });
            });
        }
        RenderingResult::ContinueRenderingWithoutChildren
    }

    fn colorize_image(
        &self,
        original_image: ImageTexture<R>,
        colorize_brush: Brush,
        scaling: ImageRendering,
        tiling: (ImageTiling, ImageTiling),
    ) -> ItemGraphicsCacheEntry<R> {
        if colorize_brush.is_transparent() {
            return ItemGraphicsCacheEntry::Image(original_image);
        };

        let image_size = match original_image.size() {
            Some(size) => size,
            None => return ItemGraphicsCacheEntry::Image(original_image),
        };

        // We fill the entire image, there is no need to apply anti-aliasing around the edges
        let brush_paint = match self
            .brush_to_paint(colorize_brush, PhysicalSize::from_untyped(image_size.cast()))
        {
            Some(paint) => paint.with_anti_alias(false),
            None => return ItemGraphicsCacheEntry::Image(original_image),
        };

        let colorized_image = match &original_image {
            ImageTexture::Single(texture) => ImageTexture::Single(self.colorize_texture(
                texture.id,
                IntRect::from_size(image_size.cast()),
                &brush_paint,
                super::images::base_image_flags(scaling, tiling),
            )),
            ImageTexture::Tiled(tiles) => {
                let flags = super::images::base_image_flags(scaling, Default::default());
                ImageTexture::Tiled(Rc::new(tiles.map(|tile| {
                    self.colorize_texture(tile.texture.id, tile.texture_rect, &brush_paint, flags)
                })))
            }
        };

        ItemGraphicsCacheEntry::ColorizedImage { _original_image: original_image, colorized_image }
    }

    /// Returns a copy of the texture `image_id`, which holds the `texture_rect` of an image,
    /// painted with `brush_paint` where the image is opaque.
    /// The brush paint is in the coordinates of the whole image.
    fn colorize_texture(
        &self,
        image_id: femtovg::ImageId,
        texture_rect: IntRect,
        brush_paint: &femtovg::Paint,
        image_flags: femtovg::ImageFlags,
    ) -> Rc<Texture<R>> {
        let colorized_image = self
            .canvas
            .borrow_mut()
            .create_image_empty(
                texture_rect.width() as usize,
                texture_rect.height() as usize,
                femtovg::PixelFormat::Rgba8,
                femtovg::ImageFlags::PREMULTIPLIED | image_flags,
            )
            .expect("internal error allocating temporary texture for image colorization");

        let texture_rect: euclid::default::Rect<f32> = texture_rect.cast();

        let mut image_rect = femtovg::Path::new();
        image_rect.rect(
            texture_rect.min_x(),
            texture_rect.min_y(),
            texture_rect.width(),
            texture_rect.height(),
        );

        self.canvas.borrow_mut().save_with(|canvas| {
            canvas.reset();
            canvas.scale(1., -1.); // Image are rendered upside down
            canvas.translate(-texture_rect.min_x(), -texture_rect.max_y());
            canvas.set_render_target(femtovg::RenderTarget::Image(colorized_image));

            canvas.global_composite_operation(femtovg::CompositeOperation::Copy);
            canvas.fill_path(
                &image_rect,
                &femtovg::Paint::image(
                    image_id,
                    texture_rect.min_x(),
                    texture_rect.min_y(),
                    texture_rect.width(),
                    texture_rect.height(),
                    0.,
                    1.0,
                ),
            );

            canvas.global_composite_operation(femtovg::CompositeOperation::SourceIn);
            canvas.fill_path(&image_rect, brush_paint);

            canvas.set_render_target(self.current_render_target());
        });

        Texture::adopt(&self.canvas, colorized_image)
    }

    /// Fills the rectangle from the origin to `size` with the `region` of `image`, scaled to
    /// `image_size`, so that the region starts at `region_origin`.
    /// With `repeat`, copies of the region cover the rectangle.
    /// A single texture can only draw itself whole and repeats only if its flags say so.
    fn fill_image(
        canvas: &mut Canvas<R>,
        image: &ImageTexture<R>,
        image_size: Size,
        region: euclid::default::Rect<f32>,
        region_origin: Point,
        size: Size,
        anti_alias: bool,
        repeat: bool,
    ) {
        let tiles = match image {
            ImageTexture::Single(texture) => {
                let mut path = femtovg::Path::new();
                path.rect(0., 0., size.width, size.height);
                let paint = femtovg::Paint::image(
                    texture.id,
                    region_origin.x - region.min_x(),
                    region_origin.y - region.min_y(),
                    image_size.width,
                    image_size.height,
                    0.,
                    1.0,
                )
                .with_anti_alias(anti_alias);
                canvas.fill_path(&path, &paint);
                return;
            }
            ImageTexture::Tiled(tiles) => tiles,
        };

        let scale: euclid::default::Vector2D<f32> = euclid::vec2(
            image_size.width / tiles.size.width as f32,
            image_size.height / tiles.size.height as f32,
        );
        let scaled = |rect: IntRect| {
            let rect = rect.cast::<f32>();
            euclid::Rect::new(
                euclid::point2(rect.min_x() * scale.x, rect.min_y() * scale.y),
                euclid::size2(rect.width() * scale.x, rect.height() * scale.y),
            )
        };

        let copy_origins = |origin: f32, region_length: f32, length: f32| {
            let (first, count) = if repeat {
                let first = origin - (origin / region_length).ceil() * region_length;
                (first, ((length - first) / region_length).ceil().max(0.) as usize)
            } else {
                (origin, 1)
            };
            (0..count).map(move |i| first + i as f32 * region_length)
        };
        let fill_rect = euclid::Rect::from_size(size);

        for y in copy_origins(region_origin.y, region.height(), size.height) {
            for x in copy_origins(region_origin.x, region.width(), size.width) {
                let offset = euclid::point2(x, y) - region.origin;
                for tile in &tiles.tiles {
                    let Some(rect) = scaled(tile.rect)
                        .intersection(&region)
                        .and_then(|rect| rect.translate(offset).intersection(&fill_rect))
                    else {
                        continue;
                    };
                    let texture_rect = scaled(tile.texture_rect).translate(offset);
                    let mut path = femtovg::Path::new();
                    path.rect(rect.min_x(), rect.min_y(), rect.width(), rect.height());
                    // Anti-aliasing would let the background show through at the seams.
                    let paint = femtovg::Paint::image(
                        tile.texture.id,
                        texture_rect.min_x(),
                        texture_rect.min_y(),
                        texture_rect.width(),
                        texture_rect.height(),
                        0.,
                        1.0,
                    )
                    .with_anti_alias(false);
                    canvas.fill_path(&path, &paint);
                }
            }
        }
    }

    /// How much the canvas transform magnifies in the direction where it magnifies the most:
    /// the largest singular value of its linear part.
    fn current_transform_scale(&self) -> f32 {
        let [a, b, c, d, _, _] = self.canvas.borrow().transform().0;
        i_slint_core::graphics::transform_max_scale(a, b, c, d)
    }

    fn draw_image_impl(
        &mut self,
        item_rc: &ItemRc,
        item: Pin<&dyn RenderImage>,
        size: LogicalSize,
    ) {
        if size.width <= 0. || size.height <= 0. {
            return;
        }

        let transform_scale = self.current_transform_scale();
        let scale_factor = self.scale_factor;

        let image = item.source();
        let cached_image = loop {
            let image_cache_entry = self.graphics_cache.get_or_update_cache_entry(item_rc, || {
                let image = item.source();
                let image_inner: &ImageInner = (&image).into();
                let tiling = item.tiling();

                let target_size_for_scalable_source = if image_inner.is_svg() {
                    Some(i_slint_core::graphics::transformed_scalable_render_size(
                        image.size(),
                        item.image_fit(),
                        item.target_size(),
                        scale_factor,
                        tiling,
                        transform_scale,
                    )?)
                } else {
                    None
                };

                let image_rendering = item.rendering();

                TextureCacheKey::new(
                    image_inner,
                    target_size_for_scalable_source,
                    image_rendering,
                    tiling,
                )
                .and_then(|cache_key| {
                    self.texture_cache.borrow_mut().lookup_image_in_cache_or_create(
                        cache_key,
                        || {
                            Texture::new_from_image(
                                image_inner,
                                &self.canvas,
                                target_size_for_scalable_source,
                                image_rendering,
                                tiling,
                            )
                        },
                    )
                })
                .or_else(|| {
                    Texture::new_from_image(
                        image_inner,
                        &self.canvas,
                        target_size_for_scalable_source,
                        image_rendering,
                        tiling,
                    )
                })
                .map(|image| self.colorize_image(image, item.colorize(), image_rendering, tiling))
            });

            // Check if the image in the cache is loaded. If not, don't draw any image and we'll return
            // later when the callback from load_html_image has issued a repaint
            let Some(cached_image) = image_cache_entry else { return };
            let Some(texture_size) = cached_image.as_image().and_then(|image| image.size()) else {
                return;
            };

            // It's possible that our item cache contains an image but it's not colorized yet because it was only
            // placed there via the `image_size` function (which doesn't colorize). So we may have to invalidate our
            // item cache and try again.
            if !cached_image.is_colorized_image() && !item.colorize().is_transparent() {
                self.graphics_cache.release(item_rc);
                continue;
            }

            // An SVG magnified more than when it was cached is rasterized again (#10903).
            if i_slint_core::graphics::svg_needs_rasterizing_again(
                texture_size,
                &image,
                item.image_fit(),
                item.target_size(),
                scale_factor,
                item.tiling(),
                transform_scale,
            ) {
                self.graphics_cache.release(item_rc);
                continue;
            }

            break cached_image.as_image().unwrap().clone();
        };

        let orig_size = image.size().cast::<f32>();
        let buf_size = cached_image.size().unwrap_or_default().cast::<f32>();
        let source_clip_rect = item.source_clip().unwrap_or(IntRect::from_size(orig_size.cast()));

        let image_inner: &ImageInner = (&image).into();
        let fits = if let ImageInner::NineSlice(nine) = image_inner {
            i_slint_core::graphics::fit9slice(
                image.size(),
                nine.1,
                size * self.scale_factor,
                self.scale_factor,
                item.alignment(),
                item.tiling(),
            )
            .collect::<Vec<_>>()
        } else {
            i_slint_core::graphics::fit(
                item.image_fit(),
                size * self.scale_factor,
                source_clip_rect,
                self.scale_factor,
                item.alignment(),
                item.tiling(),
            )
            .into_iter()
            .collect()
        };

        let scale_w = buf_size.width / orig_size.width;
        let scale_h = buf_size.height / orig_size.height;

        // Pixel-align the item's final draw origin (its own position plus the first fit's
        // offset) before drawing (#6455). There's normally only one fit; 9-slice is the
        // exception, with one fit per slice, so slices 2.. can still land on fractional pixels.
        let restore_after_fits = fits.first().is_some_and(|first_fit| {
            Self::pixel_align_origin(&mut self.canvas.borrow_mut(), first_fit.offset)
        });

        for fit in fits {
            let tiled = fit.tiled.unwrap_or_default();
            let tiled_origin = euclid::point2(-(tiled.x as f32), -(tiled.y as f32));
            let repeats_clip = fit.tiled.is_some() && fit.clip_rect.size.cast() != orig_size;
            let scaled_clip_rect = euclid::rect(
                scale_w * fit.clip_rect.origin.x as f32,
                scale_h * fit.clip_rect.origin.y as f32,
                scale_w * fit.clip_rect.width() as f32,
                scale_h * fit.clip_rect.height() as f32,
            );
            let max_texture_size = super::images::max_texture_size(&self.canvas) as f32;
            let clip_fits_texture = scaled_clip_rect.width() <= max_texture_size
                && scaled_clip_rect.height() <= max_texture_size;
            let (image, image_size, region, region_origin) = match &cached_image {
                _ if repeats_clip && clip_fits_texture => {
                    let scaling_flags = match item.rendering() {
                        ImageRendering::Pixelated => femtovg::ImageFlags::NEAREST,
                        ImageRendering::Smooth | _ => femtovg::ImageFlags::empty(),
                    };
                    let texture_size = scaled_clip_rect.size;

                    let clipped_image = self
                        .canvas
                        .borrow_mut()
                        .create_image_empty(
                            texture_size.width as usize,
                            texture_size.height as usize,
                            femtovg::PixelFormat::Rgba8,
                            femtovg::ImageFlags::PREMULTIPLIED
                                | femtovg::ImageFlags::REPEAT_X
                                | femtovg::ImageFlags::REPEAT_Y
                                | scaling_flags,
                        )
                        .expect("internal error allocating temporary texture for image tiling");

                    self.canvas.borrow_mut().save_with(|canvas| {
                        canvas.reset();
                        canvas.scale(1., -1.); // Image are rendered upside down
                        canvas.translate(0., -texture_size.height);
                        canvas.set_render_target(femtovg::RenderTarget::Image(clipped_image));
                        canvas.global_composite_operation(femtovg::CompositeOperation::Copy);
                        Self::fill_image(
                            canvas,
                            &cached_image,
                            buf_size,
                            euclid::Rect::from_size(buf_size),
                            -scaled_clip_rect.origin,
                            texture_size,
                            true,
                            false,
                        );
                        canvas.set_render_target(self.current_render_target());
                    });
                    let clipped_image = Texture::adopt(&self.canvas, clipped_image);
                    self.textures_to_delete_after_flush.borrow_mut().push(clipped_image.clone());
                    (
                        ImageTexture::Single(clipped_image),
                        texture_size,
                        euclid::Rect::from_size(texture_size),
                        tiled_origin,
                    )
                }
                // A clipped region too big for one texture is repeated tile by tile.
                ImageTexture::Tiled(..) if repeats_clip => {
                    (cached_image.clone(), buf_size, scaled_clip_rect, tiled_origin)
                }
                _ => (
                    cached_image.clone(),
                    buf_size,
                    euclid::Rect::from_size(buf_size),
                    tiled_origin - scaled_clip_rect.origin.to_vector(),
                ),
            };
            let path_size = euclid::size2(
                scale_w * fit.size.width / fit.source_to_target_x,
                scale_h * fit.size.height / fit.source_to_target_y,
            );

            self.canvas.borrow_mut().save_with(|canvas| {
                canvas.translate(fit.offset.x, fit.offset.y);
                canvas.scale(fit.source_to_target_x / scale_w, fit.source_to_target_y / scale_h);
                Self::fill_image(
                    canvas,
                    &image,
                    image_size,
                    region,
                    region_origin,
                    path_size,
                    fit.source_to_target_x != 1. || fit.source_to_target_y != 0.,
                    fit.tiled.is_some(),
                );
            })
        }

        if restore_after_fits {
            self.canvas.borrow_mut().restore();
        }
    }

    /// Converts the brush into a femtovg paint, with gradients resolved against the
    /// `size` of the shape's geometry.
    fn brush_to_paint(&self, brush: Brush, size: PhysicalSize) -> Option<femtovg::Paint> {
        let resolved = i_slint_core::graphics::resolve_brush(&brush, size, self.scale_factor)?;
        let (paint, color_space) = match resolved {
            ResolvedBrush::SolidColor(color) => {
                return Some(femtovg::Paint::color(to_femtovg_color(&color)));
            }
            ResolvedBrush::LinearGradient(gradient) => (
                femtovg::Paint::linear_gradient_stops(
                    gradient.start.x,
                    gradient.start.y,
                    gradient.end.x,
                    gradient.end.y,
                    to_femtovg_stops(&gradient.stops),
                ),
                gradient.color_space,
            ),
            ResolvedBrush::RadialGradient(gradient) => (
                femtovg::Paint::elliptical_gradient_stops(
                    gradient.center.x,
                    gradient.center.y,
                    0.,
                    0.,
                    gradient.radius_x.get(),
                    gradient.radius_y.get(),
                    to_femtovg_stops(&gradient.stops),
                ),
                gradient.color_space,
            ),
            ResolvedBrush::ConicGradient(gradient) => (
                femtovg::Paint::conic_gradient_stops_with_angle(
                    gradient.center.x,
                    gradient.center.y,
                    -core::f32::consts::FRAC_PI_2,
                    to_femtovg_stops(&gradient.stops),
                ),
                gradient.color_space,
            ),
        };
        // Slint gradients follow CSS, which interpolates stops premultiplied: a transparent stop
        // fades the other color out instead of mixing in its own (black).
        Some(
            paint
                .with_premultiplied_interpolation(true)
                .with_interpolation_space(to_femtovg_color_space(color_space)),
        )
    }

    fn current_render_target(&self) -> femtovg::RenderTarget {
        self.state.last().unwrap().current_render_target
    }
}

fn to_femtovg_stops(stops: &[i_slint_core::graphics::GradientStop]) -> Vec<(f32, femtovg::Color)> {
    // The extra stop at 1.0 keeps femtovg from extrapolating the last color.
    let extra = stops
        .last()
        .filter(|last| last.position != 1.0)
        .map(|last| (1.0, to_femtovg_color(&last.color)));
    let stops: Vec<_> = stops
        .iter()
        .map(|stop| (stop.position, to_femtovg_color(&stop.color)))
        .chain(extra)
        .collect();
    // femtovg draws two stops at 0 and 1 with a shader that interpolates premultiplied colors,
    // but bakes other stops into a texture interpolated without premultiplying.
    match stops.as_slice() {
        [] | [_] => stops,
        [(start, _), (end, _)] if *start <= 0. && *end >= 1. => stops,
        _ => premultiplied_stops(&stops),
    }
}

/// Returns stops that femtovg's unpremultiplied interpolation renders like the
/// premultiplied interpolation of `stops` that CSS specifies.
fn premultiplied_stops(stops: &[(f32, femtovg::Color)]) -> Vec<(f32, femtovg::Color)> {
    const STEPS: usize = 8;
    let mut result = Vec::with_capacity(stops.len() * 2);
    for pair in stops.windows(2) {
        let [(start_pos, start), (end_pos, end)] = [pair[0], pair[1]];
        let steps = if start.a == end.a { 1 } else { STEPS };
        result.extend((0..=steps).map(|step| {
            let t = step as f32 / steps as f32;
            (start_pos + (end_pos - start_pos) * t, mix_premultiplied(start, end, t))
        }));
    }
    result
}

/// Mixes two colors in premultiplied space and returns the unpremultiplied result.
/// A transparent end takes the color of the other end, like CSS gradients do.
fn mix_premultiplied(start: femtovg::Color, end: femtovg::Color, t: f32) -> femtovg::Color {
    let start_weight = start.a * (1. - t);
    let end_weight = end.a * t;
    let alpha = start_weight + end_weight;
    if alpha == 0. {
        let color = if start.a == 0. { end } else { start };
        return femtovg::Color::rgbaf(color.r, color.g, color.b, alpha);
    }
    let channel = |s: f32, e: f32| (s * start_weight + e * end_weight) / alpha;
    femtovg::Color::rgbaf(
        channel(start.r, end.r),
        channel(start.g, end.g),
        channel(start.b, end.b),
        alpha,
    )
}

fn to_femtovg_color_space(
    color_space: i_slint_core::graphics::GradientColorSpace,
) -> femtovg::ColorSpace {
    use i_slint_core::graphics::GradientColorSpace;
    match color_space {
        GradientColorSpace::Srgb => femtovg::ColorSpace::Srgb,
        GradientColorSpace::Oklch => femtovg::ColorSpace::Oklch,
        GradientColorSpace::Oklab => femtovg::ColorSpace::Oklab,
        GradientColorSpace::Hsl => femtovg::ColorSpace::Hsl,
    }
}

pub fn to_femtovg_color(col: &Color) -> femtovg::Color {
    femtovg::Color::rgba(col.red(), col.green(), col.blue(), col.alpha())
}

#[test]
fn gradient_stops_interpolate_premultiplied() {
    use i_slint_core::graphics::GradientStop;
    let stop = |position, color| GradientStop { position, color };
    let red = Color::from_rgb_u8(255, 0, 0);
    let blue = Color::from_rgb_u8(0, 0, 255);
    let transparent = Color::from_argb_u8(0, 0, 0, 0);

    // The transparent stop in the middle takes the color of each neighbor, not black.
    let stops = to_femtovg_stops(&[stop(0., red), stop(0.5, transparent), stop(1., blue)]);
    let (left, right): (Vec<_>, Vec<_>) =
        stops.iter().partition(|(position, color)| *position < 0.5 || color.r > 0.);
    assert!(left.iter().all(|(_, c)| (c.r, c.g, c.b) == (1., 0., 0.)), "{stops:?}");
    assert!(right.iter().all(|(_, c)| (c.r, c.g, c.b) == (0., 0., 1.)), "{stops:?}");

    let half = mix_premultiplied(to_femtovg_color(&red), to_femtovg_color(&transparent), 0.5);
    assert_eq!(half, femtovg::Color::rgbaf(1., 0., 0., 0.5));
    let mixed = mix_premultiplied(
        femtovg::Color::rgbaf(1., 0., 0., 1.),
        femtovg::Color::rgbaf(0., 0., 1., 0.5),
        0.5,
    );
    assert_eq!(mixed, femtovg::Color::rgbaf(2. / 3., 0., 1. / 3., 0.75));
}
