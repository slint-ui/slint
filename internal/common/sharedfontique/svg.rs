// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

//! Lets usvg render SVG `<text>` using fontique fonts.
//!
//! usvg has no fonts of its own, so without a resolver SVG glyphs go missing.
//! [`FontResolver`] looks each font up through a caller-provided query.
//! The caller picks the collection, so the runtime and the compiler share one bridge.

use super::fontique;
use resvg::usvg;

use std::collections::HashMap;
use std::sync::Mutex;

/// Runs a fontique query against the given collection and returns the first match.
/// When `require_char` is set, only fonts covering that character match (for fallback).
/// Callers wrap this with their own collection lookup.
pub fn query_font(
    collection: &mut fontique::Collection,
    source_cache: &mut fontique::SourceCache,
    families: &[fontique::QueryFamily],
    attributes: fontique::Attributes,
    require_char: Option<char>,
) -> Option<fontique::QueryFont> {
    let mut found = None;
    let mut query = collection.query(source_cache);
    query.set_families(families.iter().copied());
    query.set_attributes(attributes);
    query.matches_with(|font| {
        let covers = require_char.is_none_or(|c| font.charmap().and_then(|cm| cm.map(c)).is_some());
        if covers {
            found = Some(font.clone());
            fontique::QueryStatus::Stop
        } else {
            fontique::QueryStatus::Continue
        }
    });
    found
}

fn to_fontique_family(family: &usvg::FontFamily) -> fontique::QueryFamily<'_> {
    use fontique::{GenericFamily, QueryFamily};
    match family {
        usvg::FontFamily::Serif => QueryFamily::Generic(GenericFamily::Serif),
        usvg::FontFamily::SansSerif => QueryFamily::Generic(GenericFamily::SansSerif),
        usvg::FontFamily::Cursive => QueryFamily::Generic(GenericFamily::Cursive),
        usvg::FontFamily::Fantasy => QueryFamily::Generic(GenericFamily::Fantasy),
        usvg::FontFamily::Monospace => QueryFamily::Generic(GenericFamily::Monospace),
        usvg::FontFamily::Named(name) => QueryFamily::Named(name),
    }
}

fn to_fontique_attributes(font: &usvg::Font) -> fontique::Attributes {
    let style = match font.style() {
        usvg::FontStyle::Normal => fontique::FontStyle::Normal,
        usvg::FontStyle::Italic => fontique::FontStyle::Italic,
        usvg::FontStyle::Oblique => fontique::FontStyle::Oblique(None),
    };
    let width = match font.stretch() {
        usvg::FontStretch::UltraCondensed => fontique::FontWidth::ULTRA_CONDENSED,
        usvg::FontStretch::ExtraCondensed => fontique::FontWidth::EXTRA_CONDENSED,
        usvg::FontStretch::Condensed => fontique::FontWidth::CONDENSED,
        usvg::FontStretch::SemiCondensed => fontique::FontWidth::SEMI_CONDENSED,
        usvg::FontStretch::Normal => fontique::FontWidth::NORMAL,
        usvg::FontStretch::SemiExpanded => fontique::FontWidth::SEMI_EXPANDED,
        usvg::FontStretch::Expanded => fontique::FontWidth::EXPANDED,
        usvg::FontStretch::ExtraExpanded => fontique::FontWidth::EXTRA_EXPANDED,
        usvg::FontStretch::UltraExpanded => fontique::FontWidth::ULTRA_EXPANDED,
    };
    fontique::Attributes { weight: fontique::FontWeight::new(font.weight() as f32), style, width }
}

/// Resolves usvg fonts through a fontique query.
///
/// `find_font(families, attributes, require_char)` returns the chosen fontique font,
/// and the caller decides which collection to query (see [`query_font`]).
/// Pass it to [`usvg::Tree::from_data`] through [`usvg::Resolvers::font`].
pub struct FontResolver<F> {
    find_font: F,
    faces: Mutex<Faces>,
}

#[derive(Default)]
struct Faces {
    keys: HashMap<(u64, u32), usvg::FontKey>,
    fonts: Vec<fontique::QueryFont>,
}

impl<F> FontResolver<F>
where
    F: Fn(
            &[fontique::QueryFamily],
            fontique::Attributes,
            Option<char>,
        ) -> Option<fontique::QueryFont>
        + Send
        + Sync,
{
    pub fn new(find_font: F) -> Self {
        Self { find_font, faces: Default::default() }
    }

    fn key_for(&self, font: fontique::QueryFont) -> Option<usvg::FontKey> {
        let mut faces = self.faces.lock().ok()?;
        let Faces { keys, fonts } = &mut *faces;
        let key = *keys.entry((font.blob.id(), font.index)).or_insert_with(|| {
            fonts.push(font);
            usvg::FontKey((fonts.len() - 1) as u64)
        });
        Some(key)
    }
}

impl<F> usvg::FontResolver for FontResolver<F>
where
    F: Fn(
            &[fontique::QueryFamily],
            fontique::Attributes,
            Option<char>,
        ) -> Option<fontique::QueryFont>
        + Send
        + Sync,
{
    fn select_font(&self, font: &usvg::Font) -> Option<usvg::FontKey> {
        // usvg drops a span whose base font stays unresolved (`select_fallback`
        // below only covers missing glyphs), so chain the generic families
        // rather than returning None for an unknown named family.
        let families: Vec<fontique::QueryFamily> = font
            .families()
            .iter()
            .map(to_fontique_family)
            .chain(super::FALLBACK_FAMILIES.iter().copied().map(fontique::QueryFamily::Generic))
            .collect();
        self.key_for((self.find_font)(&families, to_fontique_attributes(font), None)?)
    }

    fn select_fallback(
        &self,
        c: char,
        font: &usvg::Font,
        _used: &[usvg::FontKey],
    ) -> Option<usvg::FontKey> {
        // Slint's fallback chain, plus emoji.
        let families: Vec<fontique::QueryFamily> = super::FALLBACK_FAMILIES
            .iter()
            .copied()
            .chain(std::iter::once(fontique::GenericFamily::Emoji))
            .map(fontique::QueryFamily::Generic)
            .collect();
        // usvg ends the fallback when it gets a face from `used`, none of which supports `c`.
        // Querying with `Some(c)` only returns faces that support `c`, so `used` can be ignored.
        self.key_for((self.find_font)(&families, to_fontique_attributes(font), Some(c))?)
    }

    fn load(&self, key: usvg::FontKey) -> Option<usvg::FontData> {
        let faces = self.faces.lock().ok()?;
        let font = faces.fonts.get(usize::try_from(key.0).ok()?)?;
        Some(usvg::FontData::new(font.blob.clone(), font.index))
    }
}
