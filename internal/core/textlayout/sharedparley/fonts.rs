// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

//! Font resolution, registration tracking, and font-level metric queries.

use super::{DEFAULT_FONT_SIZE, fontique, parley, shaping};
use crate::{
    graphics::FontRequest,
    lengths::{LogicalLength, LogicalSize},
};
use alloc::vec::Vec;
use skrifa::MetadataProvider as _;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

#[derive(derive_more::Deref, derive_more::DerefMut)]
pub struct FontContext {
    #[deref]
    #[deref_mut]
    pub inner: parley::FontContext,
    /// `(ptr, len)` of each `&'static [u8]` already handed to fontique, so repeat
    /// `register_static_font` calls for the same embedded font are skipped.
    registered_static_fonts: HashSet<(usize, usize)>,
    /// See [`Self::query_font`].
    resolved_fonts: HashMap<FontQueryKey, Option<ResolvedFont>>,
    /// Bumped by [`Self::fonts_changed`].
    pub(super) font_generation: u64,
}

/// The fields of a [`FontRequest`] that [`FontRequest::query_fontique`] matches on.
#[derive(PartialEq, Eq, Hash)]
struct FontQueryKey {
    family: Option<crate::SharedString>,
    weight: Option<i32>,
    italic: bool,
}

/// What [`FontContext::query_font`] memoizes per font request.
pub struct ResolvedFont {
    pub font: fontique::QueryFont,
    /// `(ascent - descent + leading) / units_per_em`, or `None` without a valid `units_per_em`.
    pub natural_line_height_ratio: Option<f32>,
}

/// The position in `face`'s variation space that fontique synthesizes for `font`.
fn variation_location(
    face: &skrifa::FontRef,
    font: &fontique::QueryFont,
) -> skrifa::instance::Location {
    face.axes().location(
        font.synthesis
            .variation_settings()
            .map(|(tag, value)| (skrifa::Tag::new(&tag.to_bytes()), value)),
    )
}

impl ResolvedFont {
    fn new(font: fontique::QueryFont) -> Self {
        let natural_line_height_ratio =
            skrifa::FontRef::from_index(font.blob.data(), font.index).ok().and_then(|face| {
                let location = variation_location(&face, &font);
                let metrics = face.metrics(skrifa::instance::Size::unscaled(), &location);
                let units_per_em = metrics.units_per_em as f32;
                (units_per_em > 0.0)
                    .then(|| (metrics.ascent - metrics.descent + metrics.leading) / units_per_em)
            });
        Self { font, natural_line_height_ratio }
    }
}

impl FontContext {
    pub fn new(inner: parley::FontContext) -> Self {
        Self {
            inner,
            registered_static_fonts: HashSet::default(),
            font_generation: 0,
            resolved_fonts: HashMap::default(),
        }
    }

    /// The font [`FontRequest::query_fontique`] resolves `request` to, memoized until
    /// [`Self::begin_frame`].
    ///
    /// A layout pass resolves the same few requests once per text item, and each fontique
    /// query rebuilds its candidate list from the family names.
    pub fn query_font(&mut self, request: &FontRequest) -> Option<&ResolvedFont> {
        let key = FontQueryKey {
            family: request.family.clone(),
            weight: request.weight,
            italic: request.italic,
        };
        let inner = &mut self.inner;
        self.resolved_fonts
            .entry(key)
            .or_insert_with(|| {
                request
                    .query_fontique(&mut inner.collection, &mut inner.source_cache)
                    .map(ResolvedFont::new)
            })
            .as_ref()
    }

    /// Forgets the memoized fonts, so that fonts registered through a clone of the shared
    /// collection, which the collection doesn't report, are seen from the next frame on.
    pub fn begin_frame(&mut self) {
        self.resolved_fonts.clear();
    }

    pub fn register_fonts(
        &mut self,
        data: fontique::Blob<u8>,
    ) -> Vec<(fontique::FamilyId, Vec<fontique::FontInfo>)> {
        self.resolved_fonts.clear();
        self.inner.collection.register_fonts(data, None)
    }

    pub fn register_static_font(&mut self, data: &'static [u8]) {
        let key = (data.as_ptr() as usize, data.len());
        if self.registered_static_fonts.insert(key) {
            self.register_fonts(fontique::Blob::new(Arc::new(data)));
        }
    }

    /// Forgets everything registered with and resolved from the previous `collection`.
    /// Call after replacing it.
    pub fn clear_registered_static_fonts(&mut self) {
        self.registered_static_fonts.clear();
        self.resolved_fonts.clear();
    }

    /// Forgets the memoized fonts and the text shaped with them.
    /// Call after fonts or fallbacks changed in the collection.
    pub fn fonts_changed(&mut self) {
        self.resolved_fonts.clear();
        self.font_generation += 1;
    }
}

pub fn char_size(
    font_ctx: &mut FontContext,
    font_request: &FontRequest,
    line_height_factor: Option<f32>,
    ch: char,
) -> Option<LogicalSize> {
    let font = &font_ctx.query_font(font_request)?.font;

    let char_map = font.charmap()?;

    let face = skrifa::FontRef::from_index(font.blob.data(), font.index).unwrap();

    let glyph_index = char_map.map(ch)?;

    let pixel_size = font_request.pixel_size.unwrap_or(DEFAULT_FONT_SIZE);

    let location = variation_location(&face, font);

    let glyph_metrics = skrifa::metrics::GlyphMetrics::new(
        &face,
        skrifa::instance::Size::new(pixel_size.get()),
        &location,
    );

    let advance_width = LogicalLength::new(glyph_metrics.advance_width(glyph_index.into())?);

    let font_metrics = skrifa::metrics::Metrics::new(
        &face,
        skrifa::instance::Size::new(pixel_size.get()),
        &location,
    );
    let natural_line_height = font_metrics.ascent - font_metrics.descent;
    let line_height = natural_line_height * line_height_factor.unwrap_or(1.0);

    Some(LogicalSize::from_lengths(advance_width, LogicalLength::new(line_height)))
}

/// The height of one line of text: what a shaped single-line layout reports.
pub fn text_line_height(
    font_ctx: &mut FontContext,
    font_request: &FontRequest,
    line_height_factor: Option<f32>,
) -> Option<LogicalLength> {
    let pixel_size = font_request.pixel_size.unwrap_or(DEFAULT_FONT_SIZE);
    shaping::line_height_ratio(font_ctx, font_request, line_height_factor)
        .map(|ratio| pixel_size * ratio)
}

pub fn font_metrics(
    font_ctx: &mut FontContext,
    font_request: FontRequest,
) -> crate::items::FontMetrics {
    let logical_pixel_size = font_request.pixel_size.unwrap_or(DEFAULT_FONT_SIZE).get();

    let Some(font) = font_ctx.query_font(&font_request) else {
        return crate::items::FontMetrics::default();
    };
    let font = &font.font;

    let face = skrifa::FontRef::from_index(font.blob.data(), font.index).unwrap();
    let location = variation_location(&face, font);
    let metrics = face.metrics(skrifa::instance::Size::unscaled(), &location);

    let units_per_em = metrics.units_per_em as f32;

    crate::items::FontMetrics {
        ascent: metrics.ascent * logical_pixel_size / units_per_em,
        descent: metrics.descent * logical_pixel_size / units_per_em,
        x_height: metrics.x_height.unwrap_or_default() * logical_pixel_size / units_per_em,
        cap_height: metrics.cap_height.unwrap_or_default() * logical_pixel_size / units_per_em,
    }
}
