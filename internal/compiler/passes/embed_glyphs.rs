// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

// cSpell: ignore fsdm msdf msdfgen Zinh Zyyy
use crate::CompilerConfiguration;
#[cfg(not(target_arch = "wasm32"))]
use crate::builtin_functions::BuiltinFunction;
use crate::diagnostics::BuildDiagnostics;
#[cfg(not(target_arch = "wasm32"))]
use crate::embedded_resources::{BitmapFont, BitmapGlyph, BitmapGlyphs};
use crate::expression_tree::Expression;
use crate::expression_types::Unit;
use crate::object_tree::*;
use crate::source_path::SourcePath;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::rc::Rc;

use i_slint_common::font_coverage::{self, WritingSystem};
use i_slint_common::sharedfontique::{self, fontique, skrifa};
#[cfg(not(target_arch = "wasm32"))]
use skrifa::MetadataProvider;

#[derive(Clone)]
struct Font {
    font: fontique::QueryFont,
}

/// The fontique collection shared by `embed_glyphs` and `embed_images`, together
/// with the imported fonts' file paths (the collection only knows them as in-memory
/// blobs, so the paths are tracked separately for embedding).
#[cfg(feature = "renderer-software")]
pub struct FontCollection {
    pub collection: sharedfontique::Collection,
    pub custom_font_paths: HashMap<fontique::FamilyId, SourcePath>,
    pub custom_fonts: BTreeMap<SourcePath, fontique::QueryFont>,
    /// The custom fonts in the order of `TypeLoader::font_files`, with the writing systems
    /// they support.
    pub custom_font_writing_systems: Vec<(fontique::QueryFont, Vec<WritingSystem>)>,
}

/// The fonts that a font's missing glyphs come from.
#[cfg(not(target_arch = "wasm32"))]
struct FallbackFonts {
    /// The custom fonts, with the writing systems they support.
    custom: Vec<(Font, Vec<WritingSystem>)>,
    /// The fonts installed on the build machine.
    system: Vec<Font>,
}

#[cfg(not(target_arch = "wasm32"))]
impl FallbackFonts {
    /// Returns the fonts to take the glyph of `c` from, in order: the custom fonts that
    /// support its script, then the build machine's fonts.
    fn for_char(&self, c: char) -> impl Iterator<Item = &Font> {
        let scripts = scripts_of_char(c);
        let supports_char = move |writing_systems: &[WritingSystem]| {
            writing_systems.iter().any(|ws| {
                scripts.is_empty()
                    || font_coverage::scripts(ws).iter().any(|script| scripts.contains(script))
            })
        };
        self.custom
            .iter()
            .filter(move |(_, writing_systems)| supports_char(writing_systems))
            .map(|(font, _)| font)
            .chain(&self.system)
    }
}

/// Returns the ISO 15924 codes of the scripts that use `c`.
/// It's empty for characters that all scripts share, such as digits.
#[cfg(not(target_arch = "wasm32"))]
fn scripts_of_char(c: char) -> Vec<WritingSystem> {
    let names = icu_properties::PropertyNamesShort::<icu_properties::props::Script>::new();
    icu_properties::script::ScriptWithExtensions::new()
        .get_script_extensions_val(c)
        .iter()
        .filter_map(|script| names.get(script)?.as_bytes().try_into().ok())
        .filter(|script| !matches!(script, b"Zyyy" | b"Zinh" | b"Zzzz"))
        .collect()
}

/// Built once and shared (by reference) between the font and image passes. The
/// `LazyLock` defers the system-font scan to the first lookup, so a build with no
/// glyphs or text SVGs to embed never scans.
#[cfg(feature = "renderer-software")]
pub type SharedFontCollection = std::sync::Arc<
    std::sync::LazyLock<
        std::sync::Mutex<FontCollection>,
        Box<dyn FnOnce() -> std::sync::Mutex<FontCollection> + Send + Sync>,
    >,
>;

/// Reads every font file of [`TypeLoader::font_files`](crate::typeloader::TypeLoader::font_files),
/// reporting load errors at their location. The bytes feed [`shared_font_collection`].
#[cfg(feature = "renderer-software")]
pub fn read_custom_fonts(
    font_files: &[(SourcePath, crate::diagnostics::SourceLocation)],
    diag: &mut BuildDiagnostics,
) -> Vec<(SourcePath, Vec<u8>)> {
    let mut fonts = Vec::new();
    for (font_path, location) in font_files {
        match font_path.read() {
            Err(e) => diag.push_error(format!("Error loading font: {e}"), location),
            Ok(bytes) => fonts.push((font_path.clone(), bytes.into_owned())),
        }
    }
    fonts
}

/// Wraps the system fonts plus the imported `custom_fonts` into a [`SharedFontCollection`].
#[cfg(feature = "renderer-software")]
pub fn shared_font_collection(custom_fonts: Vec<(SourcePath, Vec<u8>)>) -> SharedFontCollection {
    let init: Box<dyn FnOnce() -> std::sync::Mutex<FontCollection> + Send + Sync> =
        Box::new(move || {
            let mut collection = sharedfontique::create_collection(true);
            let mut custom_font_paths = HashMap::new();
            let mut custom_font_map = BTreeMap::new();
            let mut custom_font_writing_systems = Vec::new();
            for (path, bytes) in custom_fonts {
                let mut writing_systems = font_coverage::font_file_writing_systems(&bytes);
                if let Some(font) = collection
                    .register_fonts(bytes.into(), None)
                    .first()
                    .and_then(|(id, infos)| collection.get_font_for_info(*id, infos.first()?))
                {
                    custom_font_paths.insert(font.family.0, path.clone());
                    if custom_font_map.insert(path, font.clone()).is_none() {
                        let index = font.index as usize;
                        let supported = writing_systems.get_mut(index).map(core::mem::take);
                        custom_font_writing_systems.push((font, supported.unwrap_or_default()));
                    }
                }
            }
            std::sync::Mutex::new(FontCollection {
                collection,
                custom_font_paths,
                custom_fonts: custom_font_map,
                custom_font_writing_systems,
            })
        });
    std::sync::Arc::new(std::sync::LazyLock::new(init))
}

fn swash_font_ref(font: &Font) -> swash::FontRef<'_> {
    swash::FontRef::from_index(font.font.blob.data(), font.font.index as usize).unwrap()
}

#[cfg(target_arch = "wasm32")]
pub fn embed_glyphs(
    _doc: &Document,
    _compiler_config: &CompilerConfiguration,
    _pixel_sizes: Vec<i16>,
    _font_weights: Vec<u16>,
    _characters_seen: BTreeSet<char>,
    _font_collection: &SharedFontCollection,
    _diag: &mut BuildDiagnostics,
) {
}

#[cfg(not(target_arch = "wasm32"))]
pub fn embed_glyphs(
    doc: &Document,
    compiler_config: &CompilerConfiguration,
    mut pixel_sizes: Vec<i16>,
    font_weights: Vec<u16>,
    mut characters_seen: BTreeSet<char>,
    font_collection: &SharedFontCollection,
    diag: &mut BuildDiagnostics,
) {
    use crate::diagnostics::Spanned;

    let generic_diag_location = doc.node.as_ref().map(|n| n.to_source_location());
    let scale_factor = compiler_config.const_scale_factor.unwrap_or(1.);

    characters_seen.extend(
        ('a'..='z')
            .chain('A'..='Z')
            .chain('0'..='9')
            .chain(" '!\"#$%&()*+,-./:;<=>?@\\[]{}^_|~".chars())
            .chain("●…".chars())
            .chain(i_slint_common::styled_text::LIST_BULLETS),
    );

    if let Ok(sizes_str) = std::env::var("SLINT_FONT_SIZES") {
        for custom_size_str in sizes_str.split(',') {
            let custom_size = if let Ok(custom_size) = custom_size_str
                .parse::<f32>()
                .map(|size_as_float| (size_as_float * scale_factor) as i16)
            {
                custom_size
            } else {
                diag.push_error(
                    format!(
                        "Invalid font size '{custom_size_str}' specified in `SLINT_FONT_SIZES`"
                    ),
                    &generic_diag_location,
                );
                return;
            };

            if let Err(pos) = pixel_sizes.binary_search(&custom_size) {
                pixel_sizes.insert(pos, custom_size)
            }
        }
    }

    // The collection (system fonts + imported fonts) is built once and shared with
    // `embed_images`; the imported-font paths come with it.
    let mut shared = font_collection.lock().unwrap();
    let FontCollection {
        collection,
        custom_font_paths: font_paths,
        custom_fonts,
        custom_font_writing_systems,
    } = &mut *shared;

    let fallback_fonts = FallbackFonts {
        custom: custom_font_writing_systems
            .iter()
            .map(|(font, writing_systems)| (Font { font: font.clone() }, writing_systems.clone()))
            .collect(),
        system: get_fallback_fonts(),
    };

    let mut custom_face_error = false;

    let default_fonts: Vec<(SourcePath, fontique::QueryFont)> = if !collection
        .default_fonts
        .is_empty()
    {
        collection
            .default_fonts
            .iter()
            .map(|(path, font)| (SourcePath::File(path.clone()), font.clone()))
            .collect()
    } else {
        let mut default_fonts: Vec<(SourcePath, fontique::QueryFont)> = Vec::new();

        for c in doc.exported_roots() {
            let (family, source_location) = c
                .root_element
                .borrow()
                .binding("default-font-family")
                .and_then(|binding| match binding.value_expression() {
                    Expression::StringLiteral(family) => {
                        Some((Some(family.clone()).filter(|f| !f.is_empty()), binding.span.clone()))
                    }
                    _ => None,
                })
                .unwrap_or_default();
            // A family that comes from the style has no span of its own.
            let source_location = source_location.or_else(|| generic_diag_location.clone());

            // Query the requested family on its own, so that falling back to a generic one
            // can be reported instead of silently embedding a different font.
            let font = family
                .as_ref()
                .and_then(|family| {
                    collection.first_match([fontique::QueryFamily::from(family.as_str())])
                })
                .or_else(|| {
                    let fallback = collection.first_match(
                        sharedfontique::FALLBACK_FAMILIES
                            .into_iter()
                            .map(fontique::QueryFamily::Generic),
                    )?;
                    if let Some(family) = &family {
                        diag.push_warning(
                            format!(
                                r#"no font found for family '{family}', embedding the default font instead; add the font file to 'fonts' in slint-project.json"#
                            ),
                            &source_location,
                        );
                    }
                    Some(fallback)
                });

            match font {
                None => {
                    diag.push_error(
                        r#"no font found to embed: install a font, or add a font file to 'fonts' in slint-project.json"#
                            .to_string(),
                        &generic_diag_location,
                    );
                }
                Some(query_font) => {
                    if let Some(font_info) = collection
                        .family(query_font.family.0)
                        .and_then(|family_info| family_info.fonts().first().cloned())
                    {
                        let path = if let Some(path) = font_paths.get(&query_font.family.0) {
                            path.clone()
                        } else {
                            match &font_info.source().kind {
                                fontique::SourceKind::Path(path) => {
                                    SourcePath::File(path.to_path_buf())
                                }
                                fontique::SourceKind::Memory(_) => {
                                    diag.push_error(
                                    "internal error: memory fonts are not supported in the compiler"
                                        .to_string(),
                                    &generic_diag_location,
                                );
                                    custom_face_error = true;
                                    continue;
                                }
                            }
                        };
                        font_paths.insert(query_font.family.0, path.clone());
                        // Several exported components with the same default font share one embedded copy.
                        if !default_fonts.iter().any(|(_, f)| f.family.0 == query_font.family.0) {
                            default_fonts.push((path.clone(), query_font));
                        }
                    }
                }
            }
        }

        default_fonts
    };

    if custom_face_error {
        return;
    }

    let register_embedded_font = |path: &SourcePath, embedded_bitmap_font: BitmapFont| {
        let resource_id = doc.embedded_file_resources.borrow_mut().push_and_get_key(
            crate::embedded_resources::EmbeddedResources {
                path: Some(path.clone()),
                kind: crate::embedded_resources::EmbeddedResourcesKind::BitmapFontData(
                    embedded_bitmap_font,
                ),
            },
        );

        for c in doc.exported_roots() {
            c.init_code.borrow_mut().font_registration_code.push(Expression::FunctionCall {
                function: BuiltinFunction::RegisterBitmapFont.into(),
                arguments: vec![Expression::NumberLiteral(resource_id.0 as _, Unit::None)],
                source_location: None,
            });
        }
    };

    let mut embed_font_by_path = |path: &SourcePath, font: &fontique::QueryFont| {
        let Some(family_name) = collection.family_name(font.family.0).to_owned() else {
            diag.push_error(
                format!("internal error: TrueType font without family name encountered: {path}"),
                &generic_diag_location,
            );
            return;
        };

        let Some(font_ref) = skrifa::FontRef::from_index(font.blob.data(), font.index).ok() else {
            diag.push_error(
                format!("internal error: failed to parse font: {path}"),
                &generic_diag_location,
            );
            return;
        };
        let axes = font_ref.axes();
        let wght_axis = axes.iter().find(|axis| axis.tag() == skrifa::Tag::new(b"wght"));

        if let Some(wght_axis) = wght_axis {
            // Variable font: embed one BitmapFont per requested weight
            let weights = if font_weights.is_empty() {
                vec![fontique::FontWeight::NORMAL.value() as u16]
            } else {
                font_weights.clone()
            };
            for &weight in &weights {
                let clamped = (weight as f32).clamp(wght_axis.min_value(), wght_axis.max_value());
                let location = axes.location([("wght", clamped)]);
                let variations = vec![(skrifa::Tag::new(b"wght"), clamped)];

                let embedded = embed_font(
                    family_name.to_owned(),
                    Font { font: font.clone() },
                    &pixel_sizes,
                    characters_seen.iter().cloned(),
                    &fallback_fonts,
                    compiler_config,
                    location.coords(),
                    &variations,
                    Some(weight),
                );
                register_embedded_font(path, embedded);
            }
        } else {
            // Static font: embed once, with glyphs from variable fallback fonts at its weight
            let weight = skrifa::attribute::Attributes::new(&font_ref).weight.value();
            let embedded = embed_font(
                family_name.to_owned(),
                Font { font: font.clone() },
                &pixel_sizes,
                characters_seen.iter().cloned(),
                &fallback_fonts,
                compiler_config,
                &[],
                &[(skrifa::Tag::new(b"wght"), weight)],
                None,
            );
            register_embedded_font(path, embedded);
        }
    };

    // default_fonts is in primary-first order (set up by sharedfontique from
    // SLINT_DEFAULT_FONT then SLINT_FONT_PATH); preserve it.
    for (path, font) in default_fonts.iter() {
        custom_fonts.remove(path);
        embed_font_by_path(path, font);
    }

    for (path, font) in custom_fonts.iter() {
        embed_font_by_path(path, font);
    }
}

#[inline(never)] // workaround https://github.com/rust-lang/rust/issues/104099
fn get_fallback_fonts() -> Vec<Font> {
    let mut fallback_fonts = Vec::new();

    let mut collection = sharedfontique::create_collection(false);
    let mut query = collection.query();
    query.set_families(
        sharedfontique::FALLBACK_FAMILIES.into_iter().map(fontique::QueryFamily::Generic).chain(
            core::iter::once(fontique::QueryFamily::Generic(fontique::GenericFamily::Emoji)),
        ),
    );

    query.matches_with(|query_font| {
        fallback_fonts.push(Font { font: query_font.clone() });
        fontique::QueryStatus::Continue
    });

    fallback_fonts
}

#[cfg(not(target_arch = "wasm32"))]
fn embed_font(
    family_name: String,
    font: Font,
    pixel_sizes: &[i16],
    character_coverage: impl Iterator<Item = char>,
    fallback_fonts: &FallbackFonts,
    _compiler_config: &CompilerConfiguration,
    normalized_coords: &[skrifa::instance::NormalizedCoord],
    variations: &[(skrifa::Tag, f32)],
    override_weight: Option<u16>,
) -> BitmapFont {
    // Each character that a font has, with its glyph in the first such font.
    let (character_map, mut glyph_sources): (Vec<char>, Vec<(&Font, u16)>) = character_coverage
        .filter(|code_point| !code_point.is_control())
        .filter_map(|code_point| {
            let glyph = |font| {
                let glyph_id = swash_font_ref(font).charmap().map(code_point);
                (glyph_id != 0).then_some((font, glyph_id))
            };
            let source =
                glyph(&font).or_else(|| fallback_fonts.for_char(code_point).find_map(glyph))?;
            Some((code_point, source))
        })
        .unzip();
    assert!(character_map.len() < u16::MAX as usize, "more than 65534 glyphs are not supported");
    glyph_sources.insert(0, (&font, 0));

    #[cfg(feature = "sdf-fonts")]
    let glyphs = if _compiler_config.use_sdf_fonts {
        embed_sdf_glyphs(pixel_sizes, &glyph_sources, variations)
    } else {
        embed_alpha_map_glyphs(pixel_sizes, &glyph_sources, variations)
    };
    #[cfg(not(feature = "sdf-fonts"))]
    let glyphs = embed_alpha_map_glyphs(pixel_sizes, &glyph_sources, variations);

    let font_ref = skrifa::FontRef::from_index(font.font.blob.data(), font.font.index).unwrap();
    let location = skrifa::instance::LocationRef::new(normalized_coords);
    let metrics =
        skrifa::metrics::Metrics::new(&font_ref, skrifa::instance::Size::unscaled(), location);
    let attrs = skrifa::attribute::Attributes::new(&font_ref);

    BitmapFont {
        family_name: family_name.into_bytes(),
        character_map,
        units_per_em: metrics.units_per_em as f32,
        ascent: metrics.ascent,
        descent: metrics.descent,
        x_height: metrics.x_height.unwrap_or_default(),
        cap_height: metrics.cap_height.unwrap_or_default(),
        glyphs,
        weight: override_weight.unwrap_or(attrs.weight.value() as u16),
        italic: attrs.style != skrifa::attribute::Style::Normal,
        #[cfg(feature = "sdf-fonts")]
        sdf: _compiler_config.use_sdf_fonts,
        #[cfg(not(feature = "sdf-fonts"))]
        sdf: false,
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn embed_alpha_map_glyphs(
    pixel_sizes: &[i16],
    glyph_sources: &[(&Font, u16)],
    variations: &[(skrifa::Tag, f32)],
) -> Vec<BitmapGlyphs> {
    use rayon::prelude::*;
    use std::cell::RefCell;

    // Each source font has its own axes, so it gets its own coordinates for `variations`.
    let mut font_coords: Vec<(&Font, Vec<i16>)> = Vec::new();
    for &(font, _) in glyph_sources {
        if !font_coords.iter().any(|(known, _)| core::ptr::eq(*known, font)) {
            let font_ref =
                skrifa::FontRef::from_index(font.font.blob.data(), font.font.index).unwrap();
            let location = font_ref.axes().location(variations.iter().copied());
            font_coords.push((font, location.coords().iter().map(|c| c.to_bits()).collect()));
        }
    }

    thread_local! {
        static SCALE_CONTEXT: RefCell<swash::scale::ScaleContext> =
            RefCell::new(swash::scale::ScaleContext::new());
    }

    pixel_sizes
        .par_iter()
        .map(|pixel_size| {
            let glyph_data = glyph_sources
                .par_iter()
                .map(|&(font_to_use, glyph_id)| {
                    let (_, normalized_coords) = font_coords
                        .iter()
                        .find(|(font, _)| core::ptr::eq(*font, font_to_use))
                        .expect("every glyph source has coordinates");
                    let font_ref = swash_font_ref(font_to_use);
                    let gm = font_ref.glyph_metrics(normalized_coords);
                    let fm = font_ref.metrics(normalized_coords);
                    let scale = *pixel_size as f32 / fm.units_per_em as f32;
                    let advance_width = gm.advance_width(glyph_id) * scale;

                    SCALE_CONTEXT.with(|ctx| {
                        let font_ref = swash_font_ref(font_to_use);
                        let mut ctx = ctx.borrow_mut();
                        let mut scaler = ctx
                            .builder(font_ref)
                            .size(*pixel_size as f32)
                            .normalized_coords(normalized_coords)
                            .build();
                        let image = swash::scale::Render::new(&[swash::scale::Source::Outline])
                            .format(swash::zeno::Format::Alpha)
                            .render(&mut scaler, glyph_id);

                        match image {
                            Some(image) => {
                                let p = image.placement;
                                BitmapGlyph {
                                    x: i16::try_from(p.left * 64)
                                        .expect("large glyph x coordinate"),
                                    y: i16::try_from((p.top - p.height as i32) * 64)
                                        .expect("large glyph y coordinate"),
                                    width: i16::try_from(p.width).expect("large width"),
                                    height: i16::try_from(p.height).expect("large height"),
                                    x_advance: i16::try_from((advance_width * 64.) as i64)
                                        .expect("large advance width"),
                                    data: image.data,
                                }
                            }
                            None => BitmapGlyph {
                                x: 0,
                                y: 0,
                                width: 0,
                                height: 0,
                                x_advance: i16::try_from((advance_width * 64.) as i64)
                                    .expect("large advance width"),
                                data: vec![],
                            },
                        }
                    })
                })
                .collect();

            BitmapGlyphs { pixel_size: *pixel_size, glyph_data }
        })
        .collect()
}

#[cfg(all(not(target_arch = "wasm32"), feature = "sdf-fonts"))]
fn embed_sdf_glyphs(
    pixel_sizes: &[i16],
    glyph_sources: &[(&Font, u16)],
    variations: &[(skrifa::Tag, f32)],
) -> Vec<BitmapGlyphs> {
    use rayon::prelude::*;

    const RANGE: f64 = 6.;

    let Some(max_size) = pixel_sizes.iter().max() else {
        return Vec::new();
    };
    let min_size = pixel_sizes.iter().min().expect("we have a 'max' so the vector is not empty");
    let target_pixel_size = (max_size * 2 / 3).max(16).min(RANGE as i16 * min_size);

    let glyph_data = glyph_sources
        .par_iter()
        .map(|&(font, glyph_id)| {
            generate_sdf_for_glyph(font, glyph_id, target_pixel_size, RANGE, variations)
                .unwrap_or_default()
        })
        .collect::<Vec<_>>();

    vec![BitmapGlyphs { pixel_size: target_pixel_size, glyph_data }]
}

#[cfg(all(not(target_arch = "wasm32"), feature = "sdf-fonts"))]
fn generate_sdf_for_glyph(
    font: &Font,
    glyph_id: u16,
    target_pixel_size: i16,
    range: f64,
    variations: &[(skrifa::Tag, f32)],
) -> Option<BitmapGlyph> {
    use fdsm::transform::Transform;
    use nalgebra::{Affine2, Similarity2, Vector2};

    let mut face =
        fdsm_ttf_parser::ttf_parser::Face::parse(font.font.blob.data(), font.font.index).unwrap();
    for &(tag, value) in variations {
        face.set_variation(
            fdsm_ttf_parser::ttf_parser::Tag(u32::from_be_bytes(tag.to_be_bytes())),
            value,
        );
    }
    let glyph_id = fdsm_ttf_parser::ttf_parser::GlyphId(glyph_id);

    let font_ref = skrifa::FontRef::from_index(font.font.blob.data(), font.font.index).unwrap();
    let variation_settings: Vec<_> =
        variations.iter().map(|&(tag, value)| (tag, value)).collect::<Vec<_>>();
    let location = font_ref.axes().location(variation_settings);
    let metrics = skrifa::metrics::Metrics::new(
        &font_ref,
        skrifa::instance::Size::unscaled(),
        skrifa::instance::LocationRef::from(&location),
    );
    let target_pixel_size = target_pixel_size as f64;
    let scale = target_pixel_size / metrics.units_per_em as f64;

    // TODO: handle bitmap glyphs (emojis)
    let Some(bbox) = face.glyph_bounding_box(glyph_id) else {
        // For example, for space
        return Some(BitmapGlyph {
            x_advance: (face.glyph_hor_advance(glyph_id).unwrap_or(0) as f64 * scale * 64.) as i16,
            ..Default::default()
        });
    };

    let mut shape = fdsm_ttf_parser::load_shape_from_face(&face, glyph_id)?;

    let width = ((bbox.x_max as f64 - bbox.x_min as f64) * scale + 2.).ceil() as u32;
    let height = ((bbox.y_max as f64 - bbox.y_min as f64) * scale + 2.).ceil() as u32;
    let transformation = nalgebra::convert::<_, Affine2<f64>>(Similarity2::new(
        Vector2::new(1. - bbox.x_min as f64 * scale, 1. - bbox.y_min as f64 * scale),
        0.,
        scale,
    ));

    // Unlike msdfgen, the transformation is not passed into the
    // `generate_msdf` function – the coordinates of the control points
    // must be expressed in terms of pixels on the distance field. To get
    // the correct units, we pre-transform the shape:

    shape.transform(&transformation);

    let prepared_shape = shape.prepare();

    // Set up the resulting image and generate the distance field:

    let mut sdf = image::GrayImage::new(width, height);
    fdsm::generate::generate_sdf(&prepared_shape, range, &mut sdf);
    fdsm::render::correct_sign_sdf(
        &mut sdf,
        &prepared_shape,
        fdsm::bezier::scanline::FillRule::Nonzero,
    );

    let mut glyph_data = sdf.into_raw();

    // normalize around 0
    for x in &mut glyph_data {
        *x = x.wrapping_sub(128);
    }

    // invert the y coordinate (as the fsdm crate has the y axis inverted)
    let (w, h) = (width as usize, height as usize);
    for idx in 0..glyph_data.len() / 2 {
        glyph_data.swap(idx, (h - idx / w - 1) * w + idx % w);
    }

    // Add a "0" so that we can always access pos+1 without going out of bound
    // (so that the last row will look like `data[len-1]*1 + data[len]*0`)
    glyph_data.push(0);

    let bg = BitmapGlyph {
        x: i16::try_from((-(1. - bbox.x_min as f64 * scale) * 64.).ceil() as i32)
            .expect("large glyph x coordinate"),
        y: i16::try_from((-(1. - bbox.y_min as f64 * scale) * 64.).ceil() as i32)
            .expect("large glyph y coordinate"),
        width: i16::try_from(width).expect("large width"),
        height: i16::try_from(height).expect("large height"),
        x_advance: i16::try_from(
            (face.glyph_hor_advance(glyph_id).unwrap() as f64 * scale * 64.).round() as i32,
        )
        .expect("large advance width"),
        data: glyph_data,
    };

    Some(bg)
}

fn try_extract_literal_from_element(
    elem: &ElementRc,
    property_name: &str,
    unit: Unit,
) -> Option<f64> {
    elem.borrow().binding(property_name).and_then(|binding| match binding.value_expression() {
        Expression::NumberLiteral(value, u) if *u == unit => Some(*value),
        Expression::Cast { from, .. } => match from.as_ref() {
            Expression::NumberLiteral(value, u) if *u == unit => Some(*value),
            _ => None,
        },
        _ => None,
    })
}

pub fn collect_font_sizes_used(
    component: &Rc<Component>,
    scale_factor: f64,
    sizes_seen: &mut Vec<i16>,
) {
    let mut add_font_size = |logical_size: f64| {
        let pixel_size = (logical_size * scale_factor) as i16;
        match sizes_seen.binary_search(&pixel_size) {
            Ok(_) => {}
            Err(pos) => sizes_seen.insert(pos, pixel_size),
        }
    };

    recurse_elem_including_sub_components(component, &(), &mut |elem, _| match elem
        .borrow()
        .base_type
        .to_string()
        .as_str()
    {
        "TextInput" | "Text" | "SimpleText" | "ComplexText" | "StyledTextItem" => {
            if let Some(font_size) = try_extract_literal_from_element(elem, "font-size", Unit::Px) {
                add_font_size(font_size)
            }
        }
        "Dialog" | "Window" | "WindowItem" => {
            if let Some(font_size) =
                try_extract_literal_from_element(elem, "default-font-size", Unit::Px)
            {
                add_font_size(font_size)
            }
        }
        _ => {}
    });
}

pub fn collect_font_weights_used(component: &Rc<Component>, weights_seen: &mut Vec<u16>) {
    let mut add_weight = |weight: f64| {
        let weight = weight as u16;
        if let Err(pos) = weights_seen.binary_search(&weight) {
            weights_seen.insert(pos, weight);
        }
    };

    recurse_elem_including_sub_components(component, &(), &mut |elem, _| match elem
        .borrow()
        .base_type
        .to_string()
        .as_str()
    {
        "TextInput" | "Text" | "SimpleText" | "ComplexText" | "StyledTextItem" => {
            if let Some(weight) = try_extract_literal_from_element(elem, "font-weight", Unit::None)
            {
                add_weight(weight)
            }
        }
        "Dialog" | "Window" | "WindowItem" => {
            if let Some(weight) =
                try_extract_literal_from_element(elem, "default-font-weight", Unit::None)
            {
                add_weight(weight)
            }
        }
        _ => {}
    });
}

pub fn scan_string_literals(component: &Rc<Component>, characters_seen: &mut BTreeSet<char>) {
    visit_all_expressions(component, |expr, _| {
        expr.visit_recursive(&mut |expr| {
            if let Expression::StringLiteral(string) = expr {
                characters_seen.extend(string.chars());
            }
        })
    })
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    fn font(data: &'static [u8]) -> (Font, Vec<WritingSystem>) {
        let mut collection = sharedfontique::Collection {
            inner: fontique::Collection::new(fontique::CollectionOptions {
                system_fonts: false,
                shared: false,
            }),
            source_cache: Default::default(),
            default_fonts: Default::default(),
        };
        let families = collection.register_fonts(data.to_vec().into(), None);
        let (family, infos) = &families[0];
        let font = collection.get_font_for_info(*family, &infos[0]).unwrap();
        (Font { font }, font_coverage::font_file_writing_systems(data).remove(0))
    }

    #[test]
    fn missing_glyph_comes_from_custom_font_for_its_script() {
        // A character that the font lacks comes from a custom font that supports its script,
        // without any font on the build machine. Inter maps two Bopomofo tone marks,
        // but doesn't support Bopomofo, so it doesn't provide them.
        let (noto_sans, _) =
            font(include_bytes!("../../../tests/screenshots/fonts/NotoSans-Regular.ttf"));
        let inter = font(include_bytes!("../../common/sharedfontique/Inter-VariableFont.ttf"));
        let fallback_fonts = FallbackFonts { custom: vec![inter], system: Vec::new() };
        let config = CompilerConfiguration::new(crate::generator::OutputFormat::Interpreter);
        let embedded = embed_font(
            "Noto Sans".into(),
            noto_sans,
            &[12],
            ['a', 'α', '\u{2ea}'].into_iter(),
            &fallback_fonts,
            &config,
            &[],
            &[],
            None,
        );
        assert_eq!(embedded.character_map, ['a', 'α']);
    }

    #[test]
    fn fallback_glyphs_follow_the_requested_weight() {
        // A glyph from a variable fallback font is drawn at the requested weight,
        // not at the coordinates of the primary font's axes.
        let (noto_sans, _) =
            font(include_bytes!("../../../tests/screenshots/fonts/NotoSans-Regular.ttf"));
        let inter = font(include_bytes!("../../common/sharedfontique/Inter-VariableFont.ttf"));
        let fallback_fonts = FallbackFonts { custom: vec![inter], system: Vec::new() };
        let config = CompilerConfiguration::new(crate::generator::OutputFormat::Interpreter);
        let ink = |weight: f32| {
            let embedded = embed_font(
                "Noto Sans".into(),
                noto_sans.clone(),
                &[24],
                ['α'].into_iter(),
                &fallback_fonts,
                &config,
                &[],
                &[(skrifa::Tag::new(b"wght"), weight)],
                None,
            );
            assert_eq!(embedded.character_map, ['α']);
            // The first glyph is the font's `.notdef`.
            embedded.glyphs[0].glyph_data[1].data.iter().map(|&alpha| u32::from(alpha)).sum::<u32>()
        };
        assert!(ink(700.) > ink(400.));
    }
}
