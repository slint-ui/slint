// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

// cspell:ignore COLR CBDT sbix

use core::num::NonZeroU16;

use alloc::vec::Vec;
use skrifa::MetadataProvider;

use crate::fixed::Fixed;
use crate::{PhysicalLength, TextLength};
use i_slint_common::sharedfontique::fontique;
use i_slint_core::graphics::{Rgba8Pixel, SharedPixelBuffer};
use i_slint_core::lengths::PhysicalPx;
use i_slint_core::textlayout::{Glyph, TextShaper};

use super::{RenderableVectorGlyph, VectorGlyphPixels};

// A length in font design space.
struct FontUnit;
type FontLength = euclid::Length<i32, FontUnit>;
type FontScaleFactor = euclid::Scale<f32, FontUnit, PhysicalPx>;

/// Number of horizontal sub-pixel positions a glyph can be placed at. The
/// shaper produces sub-pixel accurate pen positions, but glyph bitmaps live on
/// the integer pixel grid; rendering each glyph at the nearest 1/N pixel bin
/// (instead of snapping the pen to a whole pixel) keeps inter-glyph spacing
/// even. 4 bins (quarter-pixel) is enough to remove the visible unevenness at
/// UI text sizes while keeping the glyph cache small.
pub(crate) const SUBPIXEL_BIN_COUNT: i32 = 4;

/// Steps per physical pixel that a glyph stroke width is quantized to.
/// Quantizing keeps an animated `stroke-width` from filling the glyph cache with
/// one entry per frame.
const STROKE_WIDTH_STEPS_PER_PIXEL: f32 = 8.;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct StrokeWidth(NonZeroU16);

impl StrokeWidth {
    /// Rounds `physical_width` to the nearest step. Zero, negative, and `NaN` widths become
    /// the smallest step.
    #[cfg_attr(feature = "tracing", tracing::instrument(name = "vectorfont::from_physical", skip_all))]
    pub fn from_physical(physical_width: f32) -> Self {
        let steps = (physical_width * STROKE_WIDTH_STEPS_PER_PIXEL).round() as u16;
        Self(NonZeroU16::new(steps).unwrap_or(NonZeroU16::MIN))
    }

    #[cfg_attr(feature = "tracing", tracing::instrument(name = "vectorfont::to_physical", skip_all))]
    fn to_physical(self) -> f32 {
        self.0.get() as f32 / STROKE_WIDTH_STEPS_PER_PIXEL
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct GlyphCacheKey {
    /// Font blob id.
    font_blob_id: u64,
    /// Font index within the blob.
    font_index: u32,
    /// Rendered pixel size.
    pixel_size: PhysicalLength,
    /// Glyph id.
    glyph_id: u16,
    /// Hash of the normalized variation coordinates.
    coords_hash: u64,
    /// Horizontal sub-pixel bin.
    subpixel_bin: u8,
    /// Faux-italic skew angle in degrees, bit-cast for `Eq`/`Hash`; `None` when the font has
    /// (or doesn't need) a real italic/oblique face.
    skew_bits: Option<u32>,
    /// Outline stroke width; `None` for a filled glyph.
    stroke_width: Option<StrokeWidth>,
    /// Whether a color glyph was asked for, where the font has one, and for a font with color
    /// layers the text's color, which layers drawn in the text's color use (`[0; 3]` otherwise).
    color: Option<[u8; 3]>,
}

struct RenderableGlyphWeightScale;

impl clru::WeightScale<GlyphCacheKey, RenderableVectorGlyph> for RenderableGlyphWeightScale {
    #[cfg_attr(feature = "tracing", tracing::instrument(name = "vectorfont::weight", skip_all))]
    fn weight(&self, _: &GlyphCacheKey, value: &RenderableVectorGlyph) -> usize {
        value.byte_size()
    }
}

type GlyphCache = clru::CLruCache<
    GlyphCacheKey,
    RenderableVectorGlyph,
    std::collections::hash_map::RandomState,
    RenderableGlyphWeightScale,
>;

i_slint_core::thread_local!(static GLYPH_CACHE: core::cell::RefCell<GlyphCache>  =
    core::cell::RefCell::new(
        clru::CLruCache::with_config(
            clru::CLruCacheConfig::new(core::num::NonZeroUsize::new(1024 * 1024).unwrap())
                .with_scale(RenderableGlyphWeightScale)
        )
    )
);

pub struct VectorFont {
    font_index: u32,
    font_blob: fontique::Blob<u8>,
    swash_key: swash::CacheKey,
    swash_offset: u32,
    ascender: TextLength,
    descender: TextLength,
    height: TextLength,
    pixel_size: PhysicalLength,
    x_height: TextLength,
    cap_height: TextLength,
    /// Normalized variation coordinates (F2Dot14, fvar axis order) for variable font rendering.
    normalized_coords: Vec<i16>,
    /// Hash of normalized_coords for use in the glyph cache key.
    coords_hash: u64,
    /// Faux-italic/faux-bold hints from fontique, applied at render time via
    /// [`with_synthesis`](Self::with_synthesis). Left at the default (no-op) for instances used
    /// only for shaping and metrics, where synthesis is irrelevant.
    synthesis: fontique::Synthesis,
}

#[cfg_attr(feature = "tracing", tracing::instrument(name = "vectorfont::hash_coords", skip_all))]
fn hash_coords(coords: &[i16]) -> u64 {
    use core::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    coords.hash(&mut hasher);
    hasher.finish()
}

impl VectorFont {
    #[cfg_attr(feature = "tracing", tracing::instrument(name = "vectorfont::swash_font_ref", skip_all))]
    fn swash_font_ref(&self) -> swash::FontRef<'_> {
        swash::FontRef {
            data: self.font_blob.data(),
            offset: self.swash_offset,
            key: self.swash_key,
        }
    }

    #[cfg_attr(feature = "tracing", tracing::instrument(name = "vectorfont::new", skip_all))]
    pub fn new(
        font: fontique::QueryFont,
        swash_key: swash::CacheKey,
        swash_offset: u32,
        pixel_size: PhysicalLength,
    ) -> Self {
        Self::new_from_blob_and_index(font.blob, font.index, swash_key, swash_offset, pixel_size)
    }

    #[cfg_attr(feature = "tracing", tracing::instrument(name = "vectorfont::new_from_blob_and_index", skip_all))]
    pub fn new_from_blob_and_index(
        font_blob: fontique::Blob<u8>,
        font_index: u32,
        swash_key: swash::CacheKey,
        swash_offset: u32,
        pixel_size: PhysicalLength,
    ) -> Self {
        Self::new_from_blob_and_index_with_coords(
            font_blob,
            font_index,
            swash_key,
            swash_offset,
            pixel_size,
            &[],
        )
    }

    #[cfg_attr(feature = "tracing", tracing::instrument(name = "vectorfont::new_from_blob_and_index_with_coords", skip_all))]
    pub fn new_from_blob_and_index_with_coords(
        font_blob: fontique::Blob<u8>,
        font_index: u32,
        swash_key: swash::CacheKey,
        swash_offset: u32,
        pixel_size: PhysicalLength,
        normalized_coords: &[i16],
    ) -> Self {
        let face = skrifa::FontRef::from_index(font_blob.data(), font_index).unwrap();

        let skrifa_coords: Vec<skrifa::instance::NormalizedCoord> = normalized_coords
            .iter()
            .map(|&c| skrifa::instance::NormalizedCoord::from_bits(c))
            .collect();
        let location = skrifa::instance::LocationRef::new(&skrifa_coords);

        let metrics = face.metrics(skrifa::instance::Size::unscaled(), location);

        let ascender = FontLength::new(metrics.ascent as _);
        let descender = FontLength::new(metrics.descent as _);
        let height = FontLength::new((metrics.ascent - metrics.descent) as _);
        let x_height = FontLength::new(metrics.x_height.unwrap_or_default() as _);
        let cap_height = FontLength::new(metrics.cap_height.unwrap_or_default() as _);
        let units_per_em = metrics.units_per_em;
        let scale = FontScaleFactor::new(pixel_size.get() as f32 / units_per_em as f32);
        let coords_hash = hash_coords(normalized_coords);
        Self {
            font_index,
            font_blob,
            swash_key,
            swash_offset,
            ascender: (ascender.cast() * scale).cast(),
            descender: (descender.cast() * scale).cast(),
            height: (height.cast() * scale).cast(),
            pixel_size,
            x_height: (x_height.cast() * scale).cast(),
            cap_height: (cap_height.cast() * scale).cast(),
            normalized_coords: normalized_coords.to_vec(),
            coords_hash,
            synthesis: fontique::Synthesis::default(),
        }
    }

    /// Attaches fontique's synthesis suggestions (currently only faux-italic skew is applied,
    /// see [`render_vector_glyph`](Self::render_vector_glyph)) to use when rasterizing glyphs.
    /// Only meaningful for a font instance used to render (as opposed to shape) text, since
    /// synthesis changes the glyph outline, not its advance width.
    #[cfg_attr(feature = "tracing", tracing::instrument(name = "vectorfont::with_synthesis", skip_all))]
    pub fn with_synthesis(mut self, synthesis: fontique::Synthesis) -> Self {
        self.synthesis = synthesis;
        self
    }

    /// Renders a glyph. With `color` (the text's red, green and blue), a glyph the font draws in
    /// color (an emoji's layers or bitmap) comes back as [`VectorGlyphPixels::Color`], its layers
    /// that use the text's color drawn in `color`; otherwise, and for a stroke, it's the
    /// outline's coverage.
    #[cfg_attr(feature = "tracing", tracing::instrument(name = "vectorfont::render_vector_glyph", skip_all))]
    pub fn render_vector_glyph(
        &self,
        glyph_id: u16,
        subpixel_bin: u8,
        stroke_width: Option<StrokeWidth>,
        color: Option<[u8; 3]>,
        slint_context: &i_slint_core::SlintContext,
    ) -> Option<RenderableVectorGlyph> {
        GLYPH_CACHE.with(|cache| {
            let mut cache = cache.borrow_mut();

            let skew_degrees = self.synthesis.skew();
            // A stroke is drawn from the outline, so color makes no difference to it. Only color
            // layers (a `COLR` table) can use the text's color: other glyphs keep one cache entry
            // whatever the text's color is.
            let color = color.filter(|_| stroke_width.is_none()).map(|rgb| {
                let has_layers =
                    self.swash_font_ref().table(swash::tag_from_bytes(b"COLR")).is_some();
                if has_layers { rgb } else { [0; 3] }
            });

            let cache_key = GlyphCacheKey {
                font_blob_id: self.font_blob.id(),
                font_index: self.font_index,
                pixel_size: self.pixel_size,
                glyph_id,
                coords_hash: self.coords_hash,
                subpixel_bin,
                skew_bits: skew_degrees.map(f32::to_bits),
                stroke_width,
                color,
            };

            if let Some(entry) = cache.get(&cache_key) {
                return Some(entry.clone());
            }

            let subpixel_offset_x = subpixel_bin as f32 / SUBPIXEL_BIN_COUNT as f32;

            let glyph = {
                let font_ref = self.swash_font_ref();
                let mut ctx = slint_context.swash_scale_context().borrow_mut();
                let mut scaler = ctx
                    .builder(font_ref)
                    .size(self.pixel_size.get() as f32)
                    .normalized_coords(&self.normalized_coords)
                    .build();
                // Faux italic, for fonts fontique picked as the closest match to an `italic`
                // request but that carry neither a true italic face nor an `ital`/`slnt`
                // variation axis (common for CJK fonts, see issue #10178). This transform runs
                // in the outline's own font-design space (Y-up: ascenders have larger Y), not
                // device pixels, so the sign that leans glyphs forward here is the opposite of
                // the device-space renderers -- verified by rendering both ways and comparing
                // which one actually leans right, not derived from a convention doc alone.
                let transform = skew_degrees.map(|degrees| {
                    swash::zeno::Transform::skew(
                        swash::zeno::Angle::from_degrees(degrees),
                        swash::zeno::Angle::ZERO,
                    )
                });
                // Color first: the layers of a `COLR` font (version 0), then the bitmaps of a
                // `CBDT` or `sbix` font, scaled to the pixel size. A font without either, and a
                // stroke, gives the outline.
                use swash::scale::{Source, StrikeWith};
                let sources: &[Source] = if color.is_some() {
                    &[
                        Source::ColorOutline(0),
                        Source::ColorBitmap(StrikeWith::BestFit),
                        Source::Outline,
                    ]
                } else {
                    &[Source::Outline]
                };
                let mut render = swash::scale::Render::new(sources);
                render
                    .format(swash::zeno::Format::Alpha)
                    .offset(swash::zeno::Vector::new(subpixel_offset_x, 0.0))
                    .transform(transform);
                if let Some([r, g, b]) = color {
                    // Opaque: the text's alpha applies when the glyph is drawn.
                    render.default_color([r, g, b, 255]);
                }
                if let Some(stroke_width) = stroke_width {
                    let mut stroke = swash::zeno::Stroke::new(stroke_width.to_physical());
                    // Matches the Skia and FemtoVG text stroke.
                    stroke
                        .join(swash::zeno::Join::Miter)
                        .miter_limit(10.)
                        .cap(swash::zeno::Cap::Butt);
                    render.style(stroke);
                }
                let image = render.render(&mut scaler, glyph_id)?;

                let placement = image.placement;
                let pixels = match image.content {
                    swash::scale::image::Content::Color => {
                        let mut buffer = SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(
                            &image.data,
                            placement.width,
                            placement.height,
                        );
                        // Layers come composited over transparent, so premultiplied; bitmaps
                        // are decoded from PNG with straight alpha.
                        if matches!(image.source, Source::ColorBitmap(_)) {
                            for pixel in buffer.make_mut_slice() {
                                let alpha = pixel.a as u16;
                                pixel.r = ((pixel.r as u16 * alpha + 127) / 255) as u8;
                                pixel.g = ((pixel.g as u16 * alpha + 127) / 255) as u8;
                                pixel.b = ((pixel.b as u16 * alpha + 127) / 255) as u8;
                            }
                        }
                        VectorGlyphPixels::Color(buffer)
                    }
                    _ => VectorGlyphPixels::AlphaMap(image.data.into()),
                };

                Some(RenderableVectorGlyph {
                    x: Fixed::from_integer(placement.left),
                    y: Fixed::from_integer(placement.top - placement.height as i32),
                    width: PhysicalLength::new(placement.width.try_into().unwrap()),
                    height: PhysicalLength::new(placement.height.try_into().unwrap()),
                    pixels,
                    pixel_stride: placement.width.try_into().unwrap(),
                    glyph_origin_x: placement.left as f32,
                })
            };

            if let Some(ref glyph) = glyph {
                cache.put_with_weight(cache_key, glyph.clone()).ok();
            }
            glyph
        })
    }
}

impl TextShaper for VectorFont {
    type LengthPrimitive = i32;
    type Length = TextLength;
    #[cfg_attr(feature = "tracing", tracing::instrument(name = "vectorfont::shape_text", skip_all))]
    fn shape_text<GlyphStorage: core::iter::Extend<Glyph<TextLength>>>(
        &self,
        text: &str,
        glyphs: &mut GlyphStorage,
    ) {
        let font_ref = self.swash_font_ref();
        let charmap = font_ref.charmap();
        let gm = font_ref.glyph_metrics(&[]);
        let metrics = font_ref.metrics(&[]);
        let scale = self.pixel_size.get() as f32 / metrics.units_per_em as f32;

        glyphs.extend(text.char_indices().map(|(byte_offset, char)| {
            let glyph_id = NonZeroU16::try_from(charmap.map(char)).ok();
            let x_advance = glyph_id.map_or_else(
                || self.pixel_size.get().into(),
                |id| (gm.advance_width(id.get()) * scale) as _,
            );

            Glyph {
                glyph_id,
                advance: TextLength::new(x_advance),
                text_byte_offset: byte_offset,
                ..Default::default()
            }
        }));
    }

    #[cfg_attr(feature = "tracing", tracing::instrument(name = "vectorfont::glyph_for_char", skip_all))]
    fn glyph_for_char(&self, ch: char) -> Option<Glyph<TextLength>> {
        let font_ref = self.swash_font_ref();
        let charmap = font_ref.charmap();
        let gm = font_ref.glyph_metrics(&[]);
        let metrics = font_ref.metrics(&[]);
        let scale = self.pixel_size.get() as f32 / metrics.units_per_em as f32;

        NonZeroU16::try_from(charmap.map(ch)).ok().map(|glyph_id| Glyph {
            glyph_id: Some(glyph_id),
            advance: TextLength::new((gm.advance_width(glyph_id.get()) * scale) as _),
            ..Default::default()
        })
    }
}

impl i_slint_core::textlayout::FontMetrics<TextLength> for VectorFont {
    #[cfg_attr(feature = "tracing", tracing::instrument(name = "vectorfont::ascent", skip_all))]
    fn ascent(&self) -> TextLength {
        self.ascender
    }

    #[cfg_attr(feature = "tracing", tracing::instrument(name = "vectorfont::height", skip_all))]
    fn height(&self) -> TextLength {
        self.height
    }

    #[cfg_attr(feature = "tracing", tracing::instrument(name = "vectorfont::descent", skip_all))]
    fn descent(&self) -> TextLength {
        self.descender
    }

    #[cfg_attr(feature = "tracing", tracing::instrument(name = "vectorfont::x_height", skip_all))]
    fn x_height(&self) -> TextLength {
        self.x_height
    }

    #[cfg_attr(feature = "tracing", tracing::instrument(name = "vectorfont::cap_height", skip_all))]
    fn cap_height(&self) -> TextLength {
        self.cap_height
    }
}

impl super::GlyphRenderer for VectorFont {
    #[cfg_attr(feature = "tracing", tracing::instrument(name = "vectorfont::render_glyph", skip_all))]
    fn render_glyph(
        &self,
        glyph_id: core::num::NonZeroU16,
        slint_context: &i_slint_core::SlintContext,
    ) -> Option<super::RenderableGlyph> {
        // A coverage map, like the bitmap fonts' glyphs this path also draws.
        self.render_vector_glyph(glyph_id.get(), 0, None, None, slint_context).and_then(|glyph| {
            let VectorGlyphPixels::AlphaMap(alpha_map) = glyph.pixels else { return None };
            Some(super::RenderableGlyph {
                x: glyph.x,
                y: glyph.y,
                width: glyph.width,
                height: glyph.height,
                alpha_map: alpha_map.into(),
                pixel_stride: glyph.pixel_stride,
                sdf: false,
            })
        })
    }

    #[cfg_attr(feature = "tracing", tracing::instrument(name = "vectorfont::scale_delta", skip_all))]
    fn scale_delta(&self) -> super::Fixed<u16, 8> {
        super::Fixed::from_integer(1)
    }
}
