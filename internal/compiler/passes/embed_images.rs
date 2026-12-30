// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

// cSpell: ignore ANMF IDAT

use crate::EmbedResourcesKind;
use crate::diagnostics::BuildDiagnostics;
use crate::embedded_resources::*;
use crate::expression_tree::Expression;
use crate::expression_types::{ImageHeader, ImageReference};
use crate::object_tree::*;
use crate::source_path::SourcePath;
#[cfg(feature = "renderer-software")]
use i_slint_common::pre_rendered::{
    IntRect, IntSize, StaticTexture, TexturePixelFormat, unpremultiply,
};
#[cfg(feature = "renderer-software")]
use image::GenericImageView;
use smol_str::SmolStr;
use std::cell::RefCell;
use std::collections::HashMap;
use std::io::SeekFrom;
use typed_index_collections::TiVec;
use url::Url;

/// The fonts shared with `embed_glyphs` to rasterize SVG `<text>`. Only the
/// software renderer embeds textures, so elsewhere this is an unused placeholder.
#[cfg(feature = "renderer-software")]
pub(crate) type SharedFontCollection = super::embed_glyphs::SharedFontCollection;
#[cfg(not(feature = "renderer-software"))]
pub(crate) type SharedFontCollection = ();

pub async fn embed_images(
    doc: &Document,
    embed_files: EmbedResourcesKind,
    scale_factor: f32,
    bgra_textures: bool,
    resource_url_mapper: &Option<crate::ResourceUrlMapper>,
    font_collection: Option<&SharedFontCollection>,
    diag: &mut BuildDiagnostics,
) {
    // Slint SC always embeds: the images referenced by `@image-url()` are
    // decoded into the generated code, whatever `embed_files` says.
    if embed_files == EmbedResourcesKind::Nothing
        && resource_url_mapper.is_none()
        && !diag.is_slint_sc()
    {
        return;
    }

    let global_embedded_resources = &doc.embedded_file_resources;
    let mut resource_ids = ResourceIds::default();

    let mut all_components = Vec::new();
    doc.visit_all_used_components(|c| all_components.push(c.clone()));
    let all_components = all_components;

    let mapped_urls = {
        let mut urls = HashMap::<Url, Option<Url>>::new();

        if let Some(mapper) = resource_url_mapper {
            // Collect URLs (sync!):
            for component in &all_components {
                visit_all_expressions(component, |e, _| {
                    collect_image_urls_from_expression(e, &mut urls)
                });
            }

            // Map URLs (async -- well, not really):
            for (url, mapped) in urls.iter_mut() {
                *mapped = (*mapper)(url).await;
            }
        }

        urls
    };

    // Use URLs (sync!):
    for component in &all_components {
        visit_all_expressions(component, |e, _| {
            embed_images_from_expression(
                e,
                &mapped_urls,
                global_embedded_resources,
                &mut resource_ids,
                embed_files,
                scale_factor,
                bgra_textures,
                diag,
                font_collection,
            )
        });
    }
}

/// Reads the header of each image file, so that const propagation can use its size.
///
/// A resource mapper may replace a file with another resource.
pub fn read_image_headers(
    doc: &Document,
    config: &crate::CompilerConfiguration,
    diag: &BuildDiagnostics,
) {
    if config.resource_url_mapper.is_some() || diag.is_slint_sc() {
        return;
    }
    let mut resource_ids = ResourceIds::default();
    doc.visit_all_used_components(|component| {
        visit_all_expressions(component, |e, _| {
            e.visit_recursive_mut(&mut |e| {
                if let Expression::ImageReference { resource_ref, .. } = e
                    && let ImageReference::Source { path, header } = resource_ref.as_mut()
                {
                    *header = resource_ids.image_header(path);
                }
            })
        });
    });
}

/// The resources already embedded, so that each is embedded once.
#[derive(Default)]
struct ResourceIds {
    by_path: HashMap<SourcePath, EmbeddedResourcesIdx>,
    by_data_uri: HashMap<SmolStr, EmbeddedResourcesIdx>,
    headers: HashMap<SourcePath, Option<ImageHeader>>,
    #[cfg(feature = "renderer-software")]
    animated: std::collections::HashSet<EmbeddedResourcesIdx>,
}

impl ResourceIds {
    /// Returns [`image_header`] of the file at `path`, read once per path.
    fn image_header(&mut self, path: &SourcePath) -> Option<ImageHeader> {
        *self.headers.entry(path.clone()).or_insert_with(|| {
            let extension = path.extension().unwrap_or_default();
            match path {
                SourcePath::File(native) => {
                    let file = std::fs::File::open(native).ok()?;
                    image_header(std::io::BufReader::new(file), extension)
                }
                _ => image_header(std::io::Cursor::new(path.read().ok()?), extension),
            }
        })
    }
}

#[cfg(feature = "renderer-software")]
impl ResourceIds {
    fn warn_if_animated(
        &self,
        resource_id: EmbeddedResourcesIdx,
        diag: &mut BuildDiagnostics,
        source_location: &Option<crate::diagnostics::SourceLocation>,
    ) {
        if self.animated.contains(&resource_id) {
            diag.push_warning(
                "Only the first frame of this animated image is embedded for the software renderer"
                    .into(),
                source_location,
            );
        }
    }
}

/// The URL handed to the resource mapper, and the key of the mapped-resource
/// map, for a reference the mapper may rewrite. Everything else (`data:` URIs,
/// already-embedded references) returns `None` and is left untouched.
fn reference_mapper_url(resource_ref: &ImageReference) -> Option<Url> {
    match resource_ref {
        ImageReference::Source { path, .. } => path.to_url(),
        _ => None,
    }
}

fn collect_image_urls_from_expression(e: &Expression, urls: &mut HashMap<Url, Option<Url>>) {
    if let Expression::ImageReference { resource_ref, .. } = e
        && let Some(url) = reference_mapper_url(resource_ref)
    {
        urls.insert(url, None);
    };

    e.visit(|e| collect_image_urls_from_expression(e, urls));
}

fn embed_images_from_expression(
    e: &mut Expression,
    urls: &HashMap<Url, Option<Url>>,
    global_embedded_resources: &RefCell<TiVec<EmbeddedResourcesIdx, EmbeddedResources>>,
    resource_ids: &mut ResourceIds,
    embed_files: EmbedResourcesKind,
    scale_factor: f32,
    bgra_textures: bool,
    diag: &mut BuildDiagnostics,
    font_collection: Option<&SharedFontCollection>,
) {
    if let Expression::ImageReference { resource_ref, source_location, nine_slice: _ } = e {
        // Apply the resource mapper. A Source may be replaced with the mapped
        // URL (e.g. a `data:` URL), so re-classify the reference.
        if !urls.is_empty()
            && let Some(url) = reference_mapper_url(resource_ref)
            && let Some(mapped) = urls.get(&url).cloned().flatten()
        {
            **resource_ref = ImageReference::from_mapped_url(mapped);
        }

        match resource_ref.as_mut() {
            ImageReference::DataUri(data) => {
                // Data URIs have no external file to track, so skip for
                // Nothing (interpreter) and ListAllResources (dependency tracking).
                // Slint SC rejected the data URI when resolving @image-url(),
                // so there is nothing left to embed.
                if !matches!(
                    embed_files,
                    EmbedResourcesKind::Nothing | EmbedResourcesKind::ListAllResources
                ) && !diag.is_slint_sc()
                {
                    let image_ref = embed_data_uri(
                        global_embedded_resources,
                        resource_ids,
                        data,
                        embed_files,
                        scale_factor,
                        bgra_textures,
                        diag,
                        source_location,
                        font_collection,
                    );
                    **resource_ref = image_ref;
                }
            }
            ImageReference::Source { path, header } => {
                if let Some(header) = header {
                    resource_ids.headers.entry(path.clone()).or_insert(Some(*header));
                }
                let is_builtin = path.is_builtin();
                // Slint SC rejected URL references when resolving @image-url(),
                // so only paths are left to embed there.
                let embed_for_slint_sc = diag.is_slint_sc() && path.as_native_path().is_some();
                if embed_for_slint_sc
                    || (embed_files != EmbedResourcesKind::Nothing
                        && (embed_files != EmbedResourcesKind::OnlyBuiltinResources || is_builtin))
                {
                    let image_ref = embed_image(
                        global_embedded_resources,
                        resource_ids,
                        embed_files,
                        path,
                        scale_factor,
                        bgra_textures,
                        diag,
                        source_location,
                        font_collection,
                    );
                    if embed_files != EmbedResourcesKind::ListAllResources {
                        **resource_ref = image_ref;
                    }
                }
            }
            ImageReference::None
            | ImageReference::EmbeddedData { .. }
            | ImageReference::EmbeddedTexture { .. } => {}
        }
    };

    e.visit_mut(|e| {
        embed_images_from_expression(
            e,
            urls,
            global_embedded_resources,
            resource_ids,
            embed_files,
            scale_factor,
            bgra_textures,
            diag,
            font_collection,
        )
    });
}

fn embed_image(
    global_embedded_resources: &RefCell<TiVec<EmbeddedResourcesIdx, EmbeddedResources>>,
    resource_ids: &mut ResourceIds,
    embed_files: EmbedResourcesKind,
    path: &SourcePath,
    _scale_factor: f32,
    _bgra_textures: bool,
    diag: &mut BuildDiagnostics,
    source_location: &Option<crate::diagnostics::SourceLocation>,
    _font_collection: Option<&SharedFontCollection>,
) -> ImageReference {
    let extension = || path.extension().unwrap_or_default().to_string();

    if let Some(&resource_id) = resource_ids.by_path.get(path) {
        #[cfg(feature = "renderer-software")]
        resource_ids.warn_if_animated(resource_id, diag, source_location);
        return match global_embedded_resources.borrow()[resource_id].kind {
            #[cfg(feature = "renderer-software")]
            EmbeddedResourcesKind::TextureData { .. } => {
                ImageReference::EmbeddedTexture { resource_id }
            }
            #[cfg(feature = "slint-sc")]
            EmbeddedResourcesKind::StaticPixels { .. } => {
                ImageReference::EmbeddedTexture { resource_id }
            }
            _ => ImageReference::EmbeddedData {
                resource_id,
                extension: extension(),
                header: resource_ids.image_header(path),
            },
        };
    }

    let mut resources = global_embedded_resources.borrow_mut();
    let mut push = |kind| {
        let id = resources.push_and_get_key(EmbeddedResources { path: Some(path.clone()), kind });
        resource_ids.by_path.insert(path.clone(), id);
        id
    };

    if embed_files == EmbedResourcesKind::ListAllResources {
        push(EmbeddedResourcesKind::ListOnly);
        return ImageReference::None;
    }

    let Some(_file) = crate::fileaccess::find_file(path) else {
        diag.push_error(format!("Cannot find image file {path}"), source_location);
        return ImageReference::None;
    };

    #[cfg(feature = "slint-sc")]
    if diag.slint_sc {
        // The Slint SC runtime has no image decoder: decode now and embed the
        // pixels into the generated code.
        if matches!(extension().to_ascii_lowercase().as_str(), "svg" | "svgz") {
            diag.slint_sc_error("SVG images are", source_location);
            return ImageReference::None;
        }
        let decoded = _file.read().map_err(image::ImageError::IoError);
        return match decoded.and_then(|data| image::load_from_memory(&data)) {
            Ok(decoded) => {
                let resource_id = push(EmbeddedResourcesKind::StaticPixels(decoded.into_rgba8()));
                ImageReference::EmbeddedTexture { resource_id }
            }
            Err(err) => {
                diag.push_error(format!("Cannot load image file {path}: {err}"), source_location);
                ImageReference::None
            }
        };
    }

    #[cfg(feature = "renderer-software")]
    if embed_files == EmbedResourcesKind::EmbedTextures {
        let loaded = _file.read().map_err(image::ImageError::IoError).and_then(|data| {
            load_image_from_bytes(&data, _file.extension(), _scale_factor, _font_collection)
                .map(|loaded| (loaded, is_animated(&data)))
        });
        return match loaded {
            Ok(((img, source_format, original_size), animated)) => {
                let resource_id = push(EmbeddedResourcesKind::TextureData(generate_texture(
                    img,
                    source_format,
                    original_size,
                    _bgra_textures,
                )));
                if animated {
                    resource_ids.animated.insert(resource_id);
                }
                resource_ids.warn_if_animated(resource_id, diag, source_location);
                ImageReference::EmbeddedTexture { resource_id }
            }
            Err(err) => {
                diag.push_error(format!("Cannot load image file {path}: {err}"), source_location);
                ImageReference::None
            }
        };
    }

    let resource_id = push(EmbeddedResourcesKind::FileData);
    let header = resource_ids.image_header(path);
    ImageReference::EmbeddedData { resource_id, extension: extension(), header }
}

/// Returns the header of a PNG, JPEG, GIF, or WebP image whose file `extension` names its format.
fn image_header(
    mut reader: impl std::io::BufRead + std::io::Seek,
    extension: &str,
) -> Option<ImageHeader> {
    use imagesize::ImageType;
    let image_type = imagesize::reader_type(&mut reader).ok()?;
    let extensions: &[&str] = match image_type {
        ImageType::Png => &["png"],
        ImageType::Jpeg => &["jpg", "jpeg"],
        ImageType::Gif => &["gif"],
        ImageType::Webp => &["webp"],
        _ => return None,
    };
    if !extensions.iter().any(|known| known.eq_ignore_ascii_case(extension)) {
        return None;
    }
    // The size is read from where the type detection leaves the reader.
    let size = image_type.reader_size(&mut reader).ok()?;
    let animated = match image_type {
        ImageType::Png => is_animated_png(&mut reader),
        ImageType::Gif => is_animated_gif(&mut reader),
        ImageType::Webp => is_animated_webp(&mut reader),
        _ => Ok(false),
    };
    Some(ImageHeader {
        width: size.width.try_into().ok()?,
        height: size.height.try_into().ok()?,
        animated: animated.unwrap_or(false),
    })
}

/// Returns whether a PNG's APNG animation control chunk, which precedes the pixels,
/// counts more than one frame.
fn is_animated_png(reader: &mut (impl std::io::Read + std::io::Seek)) -> std::io::Result<bool> {
    reader.seek(SeekFrom::Start(8))?;
    loop {
        let mut chunk = [0; 8];
        reader.read_exact(&mut chunk)?;
        let [length @ .., _, _, _, _] = chunk;
        match &chunk[4..] {
            b"acTL" => return Ok(read_array(reader).map(u32::from_be_bytes)? > 1),
            b"IDAT" => return Ok(false),
            // The chunk's data, then its CRC.
            _ => reader.seek_relative(i64::from(u32::from_be_bytes(length)) + 4)?,
        }
    }
}

/// Returns whether a GIF has more than one image.
fn is_animated_gif(reader: &mut (impl std::io::Read + std::io::Seek)) -> std::io::Result<bool> {
    fn skip_color_table(reader: &mut impl std::io::Seek, flags: u8) -> std::io::Result<()> {
        if flags & 0x80 != 0 {
            reader.seek_relative(3 << ((flags & 7) + 1))?;
        }
        Ok(())
    }
    fn skip_sub_blocks(reader: &mut (impl std::io::Read + std::io::Seek)) -> std::io::Result<()> {
        loop {
            match read_array(reader)? {
                [0] => return Ok(()),
                [length] => reader.seek_relative(length.into())?,
            }
        }
    }
    reader.seek(SeekFrom::Start(0))?;
    let screen: [u8; 13] = read_array(reader)?;
    skip_color_table(reader, screen[10])?;
    let mut images = 0;
    loop {
        match read_array(reader)? {
            // An extension: its label, then its data.
            [0x21] => {
                read_array::<1>(reader)?;
            }
            [0x2C] => {
                images += 1;
                if images == 2 {
                    return Ok(true);
                }
                let descriptor: [u8; 9] = read_array(reader)?;
                skip_color_table(reader, descriptor[8])?;
                // The LZW minimum code size, then the pixels.
                read_array::<1>(reader)?;
            }
            _ => return Ok(false),
        }
        skip_sub_blocks(reader)?;
    }
}

/// Returns whether a WebP image has more than one animation frame.
fn is_animated_webp(reader: &mut (impl std::io::Read + std::io::Seek)) -> std::io::Result<bool> {
    reader.seek(SeekFrom::Start(12))?;
    let mut frames = 0;
    while let Ok(chunk) = read_array::<8>(reader) {
        if &chunk[..4] == b"ANMF" {
            frames += 1;
            if frames == 2 {
                return Ok(true);
            }
        }
        let length = u32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]);
        // Chunks are padded to an even length.
        reader.seek_relative(i64::from(length) + i64::from(length % 2))?;
    }
    Ok(false)
}

fn read_array<const N: usize>(reader: &mut impl std::io::Read) -> std::io::Result<[u8; N]> {
    let mut array = [0; N];
    reader.read_exact(&mut array)?;
    Ok(array)
}

#[cfg(feature = "renderer-software")]
trait Pixel {
    //fn alpha(&self) -> f32;
    //fn rgb(&self) -> (u8, u8, u8);
    fn is_transparent(&self) -> bool;
}
#[cfg(feature = "renderer-software")]
impl Pixel for image::Rgba<u8> {
    /*fn alpha(&self) -> f32 { self[3] as f32 / 255. }
    fn rgb(&self) -> (u8, u8, u8) { (self[0], self[1], self[2]) }*/
    fn is_transparent(&self) -> bool {
        self[3] <= 1
    }
}

#[cfg(feature = "renderer-software")]
fn generate_texture(
    image: image::RgbaImage,
    source_format: SourceFormat,
    original_size: IntSize,
    bgra: bool,
) -> Texture {
    // Analyze each pixels
    let mut top = 0;
    let is_line_transparent = |y| {
        for x in 0..image.width() {
            if !image.get_pixel(x, y).is_transparent() {
                return false;
            }
        }
        true
    };
    while top < image.height() && is_line_transparent(top) {
        top += 1;
    }
    if top == image.height() {
        return Texture {
            size: IntSize::new(image.width(), image.height()),
            original_size,
            data: vec![0, 0, 0, 0],
            textures: vec![StaticTexture {
                rect: IntRect::new((0, 0).into(), (1, 1).into()),
                format: TexturePixelFormat::Rgba,
                color: 0,
                index: 0,
            }],
        };
    }
    let mut bottom = image.height() - 1;
    while is_line_transparent(bottom) {
        bottom -= 1;
        assert!(bottom > top); // otherwise we would have a transparent image
    }
    let is_column_transparent = |x| {
        for y in top..=bottom {
            if !image.get_pixel(x, y).is_transparent() {
                return false;
            }
        }
        true
    };
    let mut left = 0;
    while is_column_transparent(left) {
        left += 1;
        assert!(left < image.width()); // otherwise we would have a transparent image
    }
    let mut right = image.width() - 1;
    while is_column_transparent(right) {
        right -= 1;
        assert!(right > left); // otherwise we would have a transparent image
    }
    let mut is_opaque = true;
    enum ColorState {
        Unset,
        Different,
        Rgb([u8; 3]),
    }
    let mut color = ColorState::Unset;
    'outer: for y in top..=bottom {
        for x in left..=right {
            let p = image.get_pixel(x, y);
            let alpha = p[3];
            if alpha != 255 {
                is_opaque = false;
            }
            if alpha == 0 {
                continue;
            }
            let get_pixel = || match source_format {
                SourceFormat::RgbaPremultiplied => <[u8; 3]>::try_from(&p.0[0..3])
                    .unwrap()
                    .map(|v| (v as u16 * 255 / alpha as u16) as u8),
                SourceFormat::Rgba => p.0[0..3].try_into().unwrap(),
            };
            match color {
                ColorState::Unset => {
                    color = ColorState::Rgb(get_pixel());
                }
                ColorState::Different => {
                    if !is_opaque {
                        break 'outer;
                    }
                }
                ColorState::Rgb([a, b, c]) => {
                    let px = get_pixel();
                    if a.abs_diff(px[0]) > 2 || b.abs_diff(px[1]) > 2 || c.abs_diff(px[2]) > 2 {
                        color = ColorState::Different
                    }
                }
            }
        }
    }

    let (format, color) = match color {
        ColorState::Rgb([r, g, b]) => {
            (TexturePixelFormat::AlphaMap, u32::from_be_bytes([0xff, r, g, b]))
        }
        _ if is_opaque => (TexturePixelFormat::Rgb, 0),
        _ if bgra => (TexturePixelFormat::Bgra, 0),
        _ => (TexturePixelFormat::RgbaPremultiplied, 0),
    };

    let rect = IntRect::new(
        (left as _, top as _).into(),
        ((right + 1 - left) as _, (bottom + 1 - top) as _).into(),
    );
    Texture {
        size: IntSize::new(image.width(), image.height()),
        original_size,
        data: convert_image(image, source_format, format, rect),
        textures: vec![StaticTexture { rect, format, color, index: 0 }],
    }
}

#[cfg(feature = "renderer-software")]
fn convert_image(
    image: image::RgbaImage,
    source_format: SourceFormat,
    format: TexturePixelFormat,
    rect: IntRect,
) -> Vec<u8> {
    let rect = rect.to_u32();
    let i = image::SubImage::new(&image, rect.origin.x, rect.origin.y, rect.width(), rect.height());
    match (source_format, format) {
        (_, TexturePixelFormat::Rgb) => {
            i.pixels().flat_map(|(_, _, p)| IntoIterator::into_iter(p.0).take(3)).collect()
        }
        (SourceFormat::RgbaPremultiplied, TexturePixelFormat::RgbaPremultiplied)
        | (SourceFormat::Rgba, TexturePixelFormat::Rgba) => {
            i.pixels().flat_map(|(_, _, p)| IntoIterator::into_iter(p.0)).collect()
        }
        (SourceFormat::Rgba, TexturePixelFormat::RgbaPremultiplied) => i
            .pixels()
            .flat_map(|(_, _, p)| {
                let a = p.0[3] as u32;
                IntoIterator::into_iter(p.0)
                    .take(3)
                    .map(move |x| (x as u32 * a / 255) as u8)
                    .chain(std::iter::once(a as u8))
            })
            .collect(),
        (SourceFormat::RgbaPremultiplied, TexturePixelFormat::Rgba) => i
            .pixels()
            .flat_map(|(_, _, p)| {
                let a = p.0[3] as u32;
                IntoIterator::into_iter(p.0)
                    .take(3)
                    .map(move |x| (x as u32 * 255 / a) as u8)
                    .chain(std::iter::once(a as u8))
            })
            .collect(),
        (SourceFormat::Rgba, TexturePixelFormat::Bgra) => {
            i.pixels().flat_map(|(_, _, p)| [p[2], p[1], p[0], p[3]]).collect()
        }
        (SourceFormat::RgbaPremultiplied, TexturePixelFormat::Bgra) => i
            .pixels()
            .flat_map(|(_, _, p)| {
                let [r, g, b, a] = unpremultiply(p.0);
                [b, g, r, a]
            })
            .collect(),
        (_, TexturePixelFormat::AlphaMap) => i.pixels().map(|(_, _, p)| p[3]).collect(),
        (_, format) => unreachable!("the compiler doesn't produce {format:?} textures"),
    }
}

#[cfg(feature = "renderer-software")]
enum SourceFormat {
    RgbaPremultiplied,
    Rgba,
}

/// Parses an SVG, resolving `<text>` fonts through the shared bridge.
/// The compiler has no `SlintContext`, so it queries the collection shared with
/// `embed_glyphs` (system fonts plus imported fonts).
#[cfg(feature = "renderer-software")]
fn parse_svg(
    data: &[u8],
    font_collection: Option<&SharedFontCollection>,
) -> Result<resvg::usvg::Tree, resvg::usvg::Error> {
    use i_slint_common::sharedfontique::svg as svg_fonts;
    use resvg::usvg;

    let options = usvg::Options::default();
    // Like at runtime, only load images embedded as data URIs, not linked files.
    let image_href = || usvg::ImageHrefResolver {
        resolve_string: Box::new(|_, _, _| None),
        ..Default::default()
    };
    let Some(font_collection) = font_collection else {
        let resolvers = usvg::Resolvers { image_href: image_href(), ..Default::default() };
        return usvg::Tree::from_data(data, &options, &resolvers);
    };
    let font_resolver = svg_fonts::FontResolver::new(|families, attributes, require_char| {
        let mut fonts = font_collection.lock().ok()?;
        let collection = &mut fonts.collection;
        svg_fonts::query_font(
            &mut collection.inner,
            &mut collection.source_cache,
            families,
            attributes,
            require_char,
        )
    });
    let resolvers = usvg::Resolvers { font: &font_resolver, image_href: image_href() };
    usvg::Tree::from_data(data, &options, &resolvers)
}

#[cfg(feature = "renderer-software")]
fn load_image_from_bytes(
    data: &[u8],
    extension: Option<&str>,
    scale_factor: f32,
    font_collection: Option<&SharedFontCollection>,
) -> image::ImageResult<(image::RgbaImage, SourceFormat, IntSize)> {
    use resvg::tiny_skia;

    let is_svg = matches!(extension, Some("svg") | Some("svgz"));

    if is_svg {
        let tree = {
            parse_svg(data, font_collection).map_err(|e| {
                image::ImageError::Decoding(image::error::DecodingError::new(
                    image::error::ImageFormatHint::Name("svg".into()),
                    e,
                ))
            })?
        };

        let original_size = tree.size();
        let width = (original_size.width() * scale_factor) as u32;
        let height = (original_size.height() * scale_factor) as u32;

        let mut buffer = vec![0u8; width as usize * height as usize * 4];

        let size_error = || {
            image::ImageError::Limits(image::error::LimitError::from_kind(
                image::error::LimitErrorKind::DimensionError,
            ))
        };

        let mut skia_buffer =
            tiny_skia::PixmapMut::from_bytes(buffer.as_mut_slice(), width, height)
                .ok_or_else(size_error)?;

        resvg::render(
            &tree,
            tiny_skia::Transform::from_scale(scale_factor, scale_factor),
            &mut skia_buffer,
        );

        return image::RgbaImage::from_raw(width, height, buffer).ok_or_else(size_error).map(
            |img| {
                (
                    img,
                    SourceFormat::RgbaPremultiplied,
                    IntSize::new(original_size.width() as _, original_size.height() as _),
                )
            },
        );
    }

    image::load_from_memory(data).map(|mut image| {
        let (original_width, original_height) = image.dimensions();

        if scale_factor < 1.0 {
            image = image.resize_exact(
                (original_width as f32 * scale_factor) as u32,
                (original_height as f32 * scale_factor) as u32,
                image::imageops::FilterType::Gaussian,
            );
        }

        (image.to_rgba8(), SourceFormat::Rgba, IntSize::new(original_width, original_height))
    })
}

/// Detects animations like `load` in `internal/core/graphics/image/animated.rs`.
#[cfg(feature = "renderer-software")]
fn is_animated(data: &[u8]) -> bool {
    use image::AnimationDecoder;
    let cursor = || std::io::Cursor::new(data);
    let frames = || -> image::ImageResult<Option<image::Frames<'_>>> {
        Ok(match image::guess_format(data)? {
            image::ImageFormat::Png => {
                let decoder = within_limits(image::codecs::png::PngDecoder::new(cursor())?)?;
                if !decoder.is_apng()? {
                    return Ok(None);
                }
                Some(decoder.apng()?.into_frames())
            }
            #[cfg(feature = "image-default-formats")]
            image::ImageFormat::Gif => {
                Some(within_limits(image::codecs::gif::GifDecoder::new(cursor())?)?.into_frames())
            }
            #[cfg(feature = "image-default-formats")]
            image::ImageFormat::WebP => {
                let decoder = within_limits(image::codecs::webp::WebPDecoder::new(cursor())?)?;
                decoder.has_animation().then(|| decoder.into_frames())
            }
            _ => None,
        })
    };
    frames().ok().flatten().is_some_and(|frames| frames.take(2).filter(Result::is_ok).count() == 2)
}

/// Applies the runtime's decoding limits,
/// see `with_default_limits` in `internal/core/graphics/image/animated.rs`.
#[cfg(feature = "renderer-software")]
fn within_limits<D: image::ImageDecoder>(mut decoder: D) -> image::ImageResult<D> {
    let (width, height) = decoder.dimensions();
    image::Limits::default().reserve_buffer(width, height, image::ColorType::Rgba8)?;
    decoder.set_limits(image::Limits::default())?;
    Ok(decoder)
}

fn embed_data_uri(
    global_embedded_resources: &RefCell<TiVec<EmbeddedResourcesIdx, EmbeddedResources>>,
    resource_ids: &mut ResourceIds,
    data_uri: &str,
    _embed_files: EmbedResourcesKind,
    _scale_factor: f32,
    _bgra_textures: bool,
    diag: &mut BuildDiagnostics,
    source_location: &Option<crate::diagnostics::SourceLocation>,
    _font_collection: Option<&SharedFontCollection>,
) -> ImageReference {
    if let Some(&resource_id) = resource_ids.by_data_uri.get(data_uri) {
        #[cfg(feature = "renderer-software")]
        resource_ids.warn_if_animated(resource_id, diag, source_location);
        let resources = global_embedded_resources.borrow();
        return match &resources[resource_id].kind {
            #[cfg(feature = "renderer-software")]
            EmbeddedResourcesKind::TextureData { .. } => {
                ImageReference::EmbeddedTexture { resource_id }
            }
            EmbeddedResourcesKind::DataUriPayload(data, ext) => {
                let header = image_header(std::io::Cursor::new(data), ext);
                ImageReference::EmbeddedData { resource_id, extension: ext.clone(), header }
            }
            _ => ImageReference::None,
        };
    }

    let (decoded_data, extension) = match crate::data_uri::decode_data_uri(data_uri) {
        Ok(result) => result,
        Err(e) => {
            diag.push_error(e, source_location);
            return ImageReference::None;
        }
    };

    let mut resources = global_embedded_resources.borrow_mut();
    let mut push = |kind| {
        let id = resources.push_and_get_key(EmbeddedResources { path: None, kind });
        resource_ids.by_data_uri.insert(data_uri.into(), id);
        id
    };

    #[cfg(feature = "renderer-software")]
    if _embed_files == EmbedResourcesKind::EmbedTextures {
        match load_image_from_bytes(
            &decoded_data,
            Some(&extension),
            _scale_factor,
            _font_collection,
        )
        .map(|loaded| (loaded, is_animated(&decoded_data)))
        .map_err(|e| e.to_string())
        {
            Ok(((img, source_format, original_size), animated)) => {
                let resource_id = push(EmbeddedResourcesKind::TextureData(generate_texture(
                    img,
                    source_format,
                    original_size,
                    _bgra_textures,
                )));
                if animated {
                    resource_ids.animated.insert(resource_id);
                }
                resource_ids.warn_if_animated(resource_id, diag, source_location);
                return ImageReference::EmbeddedTexture { resource_id };
            }
            Err(err) => {
                diag.push_error(format!("Cannot load data URI image: {err}"), source_location);
                return ImageReference::None;
            }
        }
    }

    let header = image_header(std::io::Cursor::new(&decoded_data), &extension);
    let resource_id = push(EmbeddedResourcesKind::DataUriPayload(decoded_data, extension.clone()));

    ImageReference::EmbeddedData { resource_id, extension, header }
}

#[cfg(all(test, feature = "renderer-software"))]
mod tests {
    use super::*;

    fn convert(source_format: SourceFormat, pixel: [u8; 4], format: TexturePixelFormat) -> Vec<u8> {
        let image = image::RgbaImage::from_raw(1, 1, pixel.to_vec()).unwrap();
        convert_image(image, source_format, format, IntRect::new((0, 0).into(), (1, 1).into()))
    }

    #[test]
    fn rgba_to_bgra_swaps_red_and_blue() {
        assert_eq!(
            convert(SourceFormat::Rgba, [10, 20, 30, 128], TexturePixelFormat::Bgra),
            [30, 20, 10, 128]
        );
    }

    #[test]
    fn premultiplied_to_bgra_is_straight_alpha() {
        let premultiplied = [16, 32, 64, 128];
        let [r, g, b, a] = unpremultiply(premultiplied);
        assert!(r > premultiplied[0] && g > premultiplied[1] && b > premultiplied[2]);
        assert_eq!(
            convert(SourceFormat::RgbaPremultiplied, premultiplied, TexturePixelFormat::Bgra),
            [b, g, r, a]
        );
    }
}
