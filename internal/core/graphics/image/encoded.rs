// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

/*!
Images that keep only where their encoded data is.
The [image caches](super::cache) hold what's parsed or decoded from that data.
*/

#[cfg(any(feature = "svg", feature = "image-decoders"))]
use super::EncodedData;
use super::{ImageCacheKey, IntSize};

/// What an [`EncodedImage`] holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum EncodedImageKind {
    /// A still image.
    #[cfg(feature = "image-decoders")]
    Raster(image::ImageFormat),
    /// An SVG document.
    Svg,
    /// An image with more than one frame.
    #[cfg(feature = "image-decoders")]
    Animated(image::ImageFormat),
}

/// C++ has a `uint8_t` for it.
#[cfg(all(feature = "image-decoders", feature = "ffi"))]
const _: () = assert!(size_of::<image::ImageFormat>() == 1);

/// An image that's decoded or parsed when it's needed.
#[derive(Clone, Debug)]
#[repr(C)]
pub struct EncodedImage {
    source: ImageCacheKey,
    /// The content of the file at `source`, or empty to read it from there.
    file_data: crate::SharedVector<u8>,
    kind: EncodedImageKind,
    size: IntSize,
}

impl PartialEq for EncodedImage {
    fn eq(&self, other: &Self) -> bool {
        let same_source = match (&self.source, &other.source) {
            (ImageCacheKey::Data(l), ImageCacheKey::Data(r)) => l == r || l.0 == r.0,
            (l, r) => l == r,
        };
        same_source && self.kind == other.kind && self.size == other.size
    }
}

impl EncodedImage {
    /// Returns where the encoded data is.
    pub fn source(&self) -> &ImageCacheKey {
        &self.source
    }

    /// Returns what the encoded data is.
    pub fn kind(&self) -> EncodedImageKind {
        self.kind
    }

    /// Returns the size in pixels.
    pub fn size(&self) -> IntSize {
        self.size
    }

    /// Renders the image: an SVG at `target_size_for_scalable_source` or its own size,
    /// and an animation at its first frame. Nothing is cached.
    #[cfg(feature = "std")]
    pub(crate) fn render_to_buffer(
        &self,
        _target_size_for_scalable_source: Option<euclid::Size2D<u32, crate::lengths::PhysicalPx>>,
    ) -> Option<super::SharedImageBuffer> {
        match self.kind {
            #[cfg(feature = "image-decoders")]
            EncodedImageKind::Raster(format) => self.decode(format),
            #[cfg(feature = "svg")]
            EncodedImageKind::Svg => {
                self.parse_svg()?.render_to_buffer(_target_size_for_scalable_source)
            }
            #[cfg(feature = "image-decoders")]
            EncodedImageKind::Animated(format) => {
                #[cfg(any(not(target_arch = "wasm32"), target_os = "emscripten"))]
                if let Some(frame) = super::animated::first_frame(self.read()?, format) {
                    return Some(frame);
                }
                self.decode(format)
            }
            #[allow(unreachable_patterns)]
            _ => None,
        }
    }

    /// Decodes a still image, or the first frame of an animation. The result isn't cached.
    #[cfg(feature = "image-decoders")]
    fn decode(&self, format: image::ImageFormat) -> Option<super::SharedImageBuffer> {
        let buffer = decode_data(&self.read()?, format)?;
        self.has_loaded_size(buffer.size()).then_some(buffer)
    }

    /// Returns whether the decoded `size` is the one that the image was loaded with.
    #[cfg(feature = "image-decoders")]
    fn has_loaded_size(&self, size: IntSize) -> bool {
        if size != self.size {
            crate::debug_log!("Error decoding image: its size changed since it was loaded");
        }
        size == self.size
    }

    /// Decodes a still image into premultiplied RGBA pixels. The result isn't cached.
    #[cfg(feature = "image-decoders")]
    pub(crate) fn decode_rgba_premultiplied(
        &self,
    ) -> Option<super::SharedPixelBuffer<super::Rgba8Pixel>> {
        let EncodedImageKind::Raster(format) = self.kind else { return None };
        let decoded = match &self.source {
            #[cfg(any(not(target_arch = "wasm32"), target_os = "emscripten"))]
            ImageCacheKey::Path(path) if self.file_data.is_empty() => {
                std::fs::File::open(path.path.as_str())
                    .map_err(image::ImageError::IoError)
                    .and_then(|file| {
                        decode_rgba_premultiplied(std::io::BufReader::new(file), format)
                    })
            }
            _ => decode_rgba_premultiplied(std::io::Cursor::new(&*self.read()?), format),
        };
        let pixels =
            decoded.map_err(|err| crate::debug_log!("Error decoding image: {err}")).ok()?;
        self.has_loaded_size(pixels.size()).then_some(pixels)
    }

    /// Parses the SVG document. The result isn't cached.
    #[cfg(feature = "svg")]
    pub fn parse_svg(&self) -> Option<super::ParsedSVG> {
        if self.kind != EncodedImageKind::Svg {
            return None;
        }
        super::svg::load_from_data(&self.read()?)
            .map_err(|err| crate::debug_log!("Error loading SVG: {err}"))
            .ok()
    }

    /// Reads the animation. The result isn't cached.
    #[cfg(all(
        feature = "image-decoders",
        any(not(target_arch = "wasm32"), target_os = "emscripten")
    ))]
    pub fn animation(&self) -> Option<super::AnimatedImage> {
        let EncodedImageKind::Animated(format) = self.kind else { return None };
        super::animated::load(self.read()?, format)
            .map_err(|err| crate::debug_log!("Error decoding animation: {err}"))
            .ok()?
    }

    /// Reads the encoded data.
    #[cfg(any(feature = "svg", feature = "image-decoders"))]
    fn read(&self) -> Option<EncodedData> {
        if !self.file_data.is_empty() {
            return Some(EncodedData::Shared(self.file_data.clone()));
        }
        match &self.source {
            #[cfg(any(not(target_arch = "wasm32"), target_os = "emscripten"))]
            ImageCacheKey::Path(path) => std::fs::read(path.path.as_str())
                .map(|data| EncodedData::Shared(crate::SharedVector::from_slice(&data)))
                .map_err(|err| crate::debug_log!("Error reading {}: {err}", path.path))
                .ok(),
            ImageCacheKey::EmbeddedData(data) => Some(EncodedData::Static(data.as_slice())),
            ImageCacheKey::Data(data) => Some(EncodedData::Shared(data.0.clone())),
            #[cfg(all(target_arch = "wasm32", not(target_os = "emscripten")))]
            _ => None,
        }
    }
}

/// Decodes the still image `data`.
#[cfg(feature = "image-decoders")]
fn decode_data(data: &[u8], format: image::ImageFormat) -> Option<super::SharedImageBuffer> {
    image::load_from_memory_with_format(data, format)
        .map(super::dynamic_image_to_shared_image_buffer)
        .map_err(|err| crate::debug_log!("Error decoding image: {err}"))
        .ok()
}

/// Decodes the still image `data` into premultiplied RGBA pixels.
#[cfg(feature = "image-decoders")]
fn decode_rgba_premultiplied(
    data: impl std::io::BufRead + std::io::Seek,
    format: image::ImageFormat,
) -> image::ImageResult<super::SharedPixelBuffer<super::Rgba8Pixel>> {
    use image::{ColorType, ImageDecoder};
    let decoder = image::ImageReader::with_format(data, format).into_decoder()?;
    let (width, height) = decoder.dimensions();
    let mut limits = image::Limits::default();
    limits.reserve(decoder.total_bytes())?;
    #[cfg_attr(slint_nightly_test, allow(non_exhaustive_omitted_patterns))]
    let channels = match decoder.color_type() {
        ColorType::L8 => 1,
        ColorType::La8 => 2,
        ColorType::Rgb8 => 3,
        ColorType::Rgba8 => 4,
        _ => {
            let image = image::DynamicImage::from_decoder(decoder)?.into_rgba8();
            return Ok(super::rgba_image_to_premultiplied(image));
        }
    };
    let mut buffer = super::SharedPixelBuffer::<super::Rgba8Pixel>::new(width, height);
    let bytes = buffer.make_mut_bytes();
    let pixels = bytes.len() / 4;
    decoder.read_image(&mut bytes[..pixels * channels])?;
    // From the end, each RGBA pixel only overwrites decoded pixels that are already expanded.
    for i in (0..pixels).rev() {
        let [r, g, b, a] = match bytes[i * channels..(i + 1) * channels] {
            [l] => [l, l, l, 255],
            [l, a] => [l, l, l, a],
            [r, g, b] => [r, g, b, 255],
            [r, g, b, a] => [r, g, b, a],
            _ => unreachable!(),
        };
        bytes[i * 4..(i + 1) * 4]
            .copy_from_slice(&i_slint_common::pre_rendered::premultiply([r, g, b, a]));
    }
    Ok(buffer)
}

/// Returns the image format with the file extension `extension`.
#[cfg(feature = "image-decoders")]
fn image_format(extension: &[u8]) -> Option<image::ImageFormat> {
    core::str::from_utf8(extension).ok().and_then(image::ImageFormat::from_extension)
}

/// Returns true if images in `format` can have more than one frame.
#[cfg(feature = "image-decoders")]
fn may_animate(format: image::ImageFormat) -> bool {
    cfg_select! {
        all(target_arch = "wasm32", not(target_os = "emscripten")) => {
            let _ = format;
            false
        }
        _ => super::animated::can_animate(format),
    }
}

/// Returns true if `data` starts like an SVG document.
#[cfg(any(feature = "image-decoders", all(target_arch = "wasm32", not(target_os = "emscripten"))))]
fn looks_like_svg(data: &[u8]) -> bool {
    data.starts_with(b"<?xml") || data.starts_with(b"<svg")
}

#[cfg(feature = "image-decoders")]
fn is_svg_extension(extension: &[u8]) -> bool {
    core::str::from_utf8(extension).ok().and_then(super::image_mime_type_from_extension)
        == Some("image/svg+xml")
}

#[cfg(feature = "image-decoders")]
fn is_svg(data: &[u8], extension: &[u8]) -> bool {
    is_svg_extension(extension) || (extension.is_empty() && looks_like_svg(data))
}

/// Reads the size of an image of `kind` from the header of `input`.
#[cfg(feature = "image-decoders")]
fn load_header(
    source: ImageCacheKey,
    input: impl std::io::BufRead + std::io::Seek,
    format: image::ImageFormat,
    kind: EncodedImageKind,
) -> Option<EncodedImage> {
    let (width, height) = image::ImageReader::with_format(input, format)
        .into_dimensions()
        .map_err(|err| crate::debug_log!("Error loading image: {err}"))
        .ok()?;
    Some(EncodedImage {
        source,
        file_data: Default::default(),
        kind,
        size: IntSize::new(width, height),
    })
}

/// Loads `data`, the SVG document of `source`, through the image caches of the thread's context.
#[cfg(all(
    feature = "svg",
    any(not(target_arch = "wasm32"), target_os = "emscripten", feature = "image-decoders")
))]
fn load_svg(source: ImageCacheKey, data: &[u8]) -> Option<EncodedImage> {
    let size = super::cache::ImageCaches::current()
        .load_svg(source.clone(), || {
            super::svg::load_from_data(data)
                .map_err(|err| crate::debug_log!("Error loading SVG: {err}"))
                .ok()
        })?
        .size();
    Some(EncodedImage { source, file_data: Default::default(), kind: EncodedImageKind::Svg, size })
}

/// Loads the SVG document `data`, which is copied to be parsed again later.
#[cfg(all(
    feature = "svg",
    any(not(target_arch = "wasm32"), target_os = "emscripten", feature = "image-decoders")
))]
pub(crate) fn load_svg_from_data(data: &[u8]) -> Option<super::ImageInner> {
    let source = ImageCacheKey::Data(by_address::ByAddress(crate::SharedVector::from_slice(data)));
    load_svg(source, data).map(super::ImageInner::Encoded)
}

/// Loads `data`, the encoded data of `source`, given the file extension of its format, if known.
#[cfg(feature = "image-decoders")]
fn load(source: ImageCacheKey, data: EncodedData, extension: &[u8]) -> Option<EncodedImage> {
    if is_svg(&data, extension) {
        return cfg_select! {
            feature = "svg" => load_svg(source, &data),
            _ => {{
                crate::debug_log!("Error loading SVG: Slint's SVG support isn't enabled in this build");
                None
            }}
        };
    }
    let format = image_format(extension).or_else(|| image::guess_format(&data).ok());
    let Some(format) = format else {
        crate::debug_log!("Error loading image: unknown format");
        return None;
    };
    let kind = cfg_select! {
        any(not(target_arch = "wasm32"), target_os = "emscripten") => {
            if super::animated::may_be_animated(&data, format) {
                EncodedImageKind::Animated(format)
            } else {
                EncodedImageKind::Raster(format)
            }
        }
        _ => EncodedImageKind::Raster(format),
    };
    load_header(source, std::io::Cursor::new(&*data), format, kind)
}

/// Returns the raster image at `source`, of `size` and with more than one frame if `animated`,
/// without reading it. `extension` is the file extension of its format.
/// Returns no image if this build can't decode the format.
#[cfg(feature = "image-decoders")]
fn sized(
    source: ImageCacheKey,
    extension: &[u8],
    size: IntSize,
    animated: bool,
) -> super::ImageInner {
    let Some(format) = image_format(extension).filter(image::ImageFormat::reading_enabled) else {
        return super::ImageInner::None;
    };
    let kind = if animated && may_animate(format) {
        EncodedImageKind::Animated(format)
    } else {
        EncodedImageKind::Raster(format)
    };
    super::ImageInner::Encoded(EncodedImage { source, file_data: Default::default(), kind, size })
}

/// Like [`sized`], for an image that the binary embeds.
#[cfg(feature = "image-decoders")]
pub(crate) fn sized_from_embedded_data(
    data: crate::slice::Slice<'static, u8>,
    extension: &[u8],
    size: IntSize,
    animated: bool,
) -> super::ImageInner {
    sized(ImageCacheKey::EmbeddedData(by_address::ByAddress(data)), extension, size, animated)
}

/// Like [`sized`], for the image at `path`.
#[cfg(all(feature = "image-decoders", any(not(target_arch = "wasm32"), target_os = "emscripten")))]
pub(crate) fn sized_from_path(path: &str, size: IntSize, animated: bool) -> super::ImageInner {
    let extension = std::path::Path::new(path).extension().unwrap_or_default();
    let source = ImageCacheKey::Path(super::CachedPath::new(path));
    sized(source, extension.as_encoded_bytes(), size, animated)
}

/// Loads the image at `path`. The image keeps the content of the file.
#[cfg(all(feature = "image-decoders", any(not(target_arch = "wasm32"), target_os = "emscripten")))]
pub(crate) fn load_from_path(path: &crate::SharedString) -> Option<super::ImageInner> {
    if path.is_empty() {
        return None;
    }
    let source = ImageCacheKey::Path(super::CachedPath::new(path.as_str()));
    let extension = std::path::Path::new(path.as_str()).extension().unwrap_or_default();
    let data = std::fs::read(path.as_str())
        .map_err(|err| crate::debug_log!("Error loading image from {path}: {err}"))
        .ok()?;
    let file_data = crate::SharedVector::from_slice(&data);
    let encoded =
        load(source, EncodedData::Shared(file_data.clone()), extension.as_encoded_bytes())?;
    Some(super::ImageInner::Encoded(EncodedImage { file_data, ..encoded }))
}

/// Loads the content of the file at `path`, which `read` returns,
/// if it is a raster image that can be drawn.
/// The image keeps the content, so the file isn't read again.
/// SVG, by name or by content, is refused without parsing it.
#[cfg(all(feature = "image-decoders", any(not(target_arch = "wasm32"), target_os = "emscripten")))]
pub(crate) fn load_raster_file(
    path: &std::path::Path,
    read: impl FnOnce() -> Option<alloc::vec::Vec<u8>>,
) -> Option<super::Image> {
    // Before the read, so that the key of a replaced file doesn't take the new time.
    let path_source = path.to_str().map(|path| ImageCacheKey::Path(super::CachedPath::new(path)));
    let data = read()?;
    let extension = path.extension().unwrap_or_default().as_encoded_bytes();
    if is_svg(&data, extension) {
        return None;
    }
    let file_data = crate::SharedVector::from_slice(&data);
    // A path that isn't UTF-8 can't be a key.
    let source = path_source
        .unwrap_or_else(|| ImageCacheKey::Data(by_address::ByAddress(file_data.clone())));
    let encoded = load(source, EncodedData::Shared(file_data.clone()), extension)?;
    let (EncodedImageKind::Raster(format) | EncodedImageKind::Animated(format)) = encoded.kind
    else {
        return None;
    };
    // Renderers expand every format to RGBA, which the decoder's own limit doesn't count.
    let IntSize { width, height, .. } = encoded.size;
    image::Limits::default().reserve_buffer(width, height, image::ColorType::Rgba8).ok()?;
    let decoded = image::load_from_memory_with_format(&data, format)
        .map_err(|err| crate::debug_log!("Error decoding image: {err}"))
        .ok()?;
    (IntSize::new(decoded.width(), decoded.height()) == encoded.size)
        .then(|| super::Image(super::ImageInner::Encoded(EncodedImage { file_data, ..encoded })))
}

/// Loads `data` that the binary embeds.
/// `extension` is the file extension of the format, or empty to guess it.
#[cfg(any(
    feature = "image-decoders",
    all(target_arch = "wasm32", not(target_os = "emscripten"), feature = "std")
))]
pub(crate) fn load_from_static_data(
    data: &'static [u8],
    extension: &[u8],
) -> Option<super::ImageInner> {
    let source =
        ImageCacheKey::EmbeddedData(by_address::ByAddress(crate::slice::Slice::from_slice(data)));
    cfg_select! {
        feature = "image-decoders" => {
            load(source, EncodedData::Static(data), extension).map(super::ImageInner::Encoded)
        }
        _ => load_html_shared(source, || load_html(data, extension)),
    }
}

/// Loads `data`, which is copied to be decoded later.
#[cfg(any(
    feature = "image-decoders",
    all(target_arch = "wasm32", not(target_os = "emscripten"), feature = "std")
))]
pub(crate) fn load_from_data(data: &[u8], extension: &[u8]) -> Option<super::ImageInner> {
    cfg_select! {
        feature = "image-decoders" => {
            let shared = crate::SharedVector::from_slice(data);
            let encoded = load(
                ImageCacheKey::Data(by_address::ByAddress(shared.clone())),
                EncodedData::Shared(shared),
                extension,
            )?;
            Some(super::ImageInner::Encoded(encoded))
        }
        _ => load_html(data, extension)
            .map(|image| super::ImageInner::HTMLImage(alloc::rc::Rc::new(image))),
    }
}

/// Loads the payload of the data URI `uri`.
/// Without the image decoders, the browser loads it, and the loads of one URI share an element.
#[cfg(any(
    feature = "image-decoders",
    all(target_arch = "wasm32", not(target_os = "emscripten"), feature = "std")
))]
pub(crate) fn load_from_data_uri(
    uri: &str,
    data: &[u8],
    extension: &[u8],
) -> Option<super::ImageInner> {
    cfg_select! {
        feature = "image-decoders" => {
            let _ = uri;
            load_from_data(data, extension)
        }
        _ => load_html_shared(ImageCacheKey::URL(uri.into()), || load_html(data, extension)),
    }
}

/// Loads an image that the browser fetches from `url`.
#[cfg(all(target_arch = "wasm32", not(target_os = "emscripten"), feature = "std"))]
pub(crate) fn load_as_html_image(url: &str) -> Option<super::ImageInner> {
    if url.is_empty() {
        return None;
    }
    load_html_shared(ImageCacheKey::URL(url.into()), || Some(super::HTMLImage::new(url)))
}

/// Returns the browser image of `key`, made with `create` unless an earlier load made it.
#[cfg(all(target_arch = "wasm32", not(target_os = "emscripten"), feature = "std"))]
fn load_html_shared(
    key: ImageCacheKey,
    create: impl FnOnce() -> Option<super::HTMLImage>,
) -> Option<super::ImageInner> {
    // The browser keeps its own cache; this only bounds the number of DOM elements.
    const WEIGHT: usize = 512;
    // The key of a data URI holds its data.
    let key_weight = match &key {
        ImageCacheKey::URL(url) => url.len(),
        _ => 0,
    };
    super::cache::ImageCaches::current()
        .html_image(key, || Some((create()?, WEIGHT + key_weight)))
        .map(super::ImageInner::HTMLImage)
}

/// Hands `data` to the browser to decode.
#[cfg(all(
    target_arch = "wasm32",
    not(target_os = "emscripten"),
    feature = "std",
    not(feature = "image-decoders")
))]
fn load_html(data: &[u8], extension: &[u8]) -> Option<super::HTMLImage> {
    let mime_type = core::str::from_utf8(extension)
        .ok()
        .and_then(super::image_mime_type_from_extension)
        .unwrap_or_else(|| {
            if looks_like_svg(data) {
                "image/svg+xml"
            } else {
                // An empty type makes the browser sniff the format from the data.
                ""
            }
        });
    if mime_type == "image/svg+xml" && data.starts_with(&[0x1f, 0x8b]) {
        crate::debug_log!("Compressed SVG (.svgz) is not supported on the web");
        return None;
    }
    super::HTMLImage::new_from_data(data, mime_type)
}

#[cfg(all(test, feature = "image-decoders"))]
mod tests {
    // cSpell: ignore Luma
    use super::*;

    /// Returns `buffer` as premultiplied RGBA bytes.
    fn rgba_bytes(buffer: super::super::SharedImageBuffer) -> alloc::vec::Vec<u8> {
        match buffer {
            super::super::SharedImageBuffer::RGB8(pixels) => {
                pixels.as_bytes().chunks(3).flat_map(|rgb| [rgb[0], rgb[1], rgb[2], 255]).collect()
            }
            super::super::SharedImageBuffer::RGBA8Premultiplied(pixels) => pixels.as_bytes().into(),
            _ => unreachable!(),
        }
    }

    #[test]
    fn huge_image_is_not_decoded() {
        let mut data = std::io::Cursor::new(alloc::vec::Vec::new());
        image::RgbImage::new(1, 1).write_to(&mut data, image::ImageFormat::Jpeg).unwrap();
        let mut data = data.into_inner();
        // The height and width follow the length and precision of the start-of-frame segment.
        let frame = data.windows(2).position(|marker| marker == [0xff, 0xc0]).unwrap();
        data[frame + 5..frame + 9].copy_from_slice(&[0x40, 0, 0x40, 0]);
        let decoded =
            decode_rgba_premultiplied(std::io::Cursor::new(&data), image::ImageFormat::Jpeg);
        assert!(matches!(decoded, Err(image::ImageError::Limits(_))));
    }

    /// A file whose path isn't UTF-8 loads too, with its content as the cache key.
    #[cfg(unix)]
    #[test]
    #[cfg_attr(miri, ignore)]
    fn loads_a_file_whose_path_is_not_utf8() {
        use std::os::unix::ffi::OsStrExt;
        let mut data = std::io::Cursor::new(alloc::vec::Vec::new());
        image::RgbImage::new(2, 1).write_to(&mut data, image::ImageFormat::Png).unwrap();
        // Not every file system takes such a name, so no file is made.
        let path = std::path::Path::new(std::ffi::OsStr::from_bytes(b"\xff.png"));
        let image = load_raster_file(path, || Some(data.into_inner())).unwrap();
        assert_eq!(image.size(), IntSize::new(2, 1));
        assert!(matches!(
            <&super::super::ImageInner>::from(&image),
            super::super::ImageInner::Encoded(encoded)
                if matches!(encoded.source(), ImageCacheKey::Data(_))
        ));
    }

    /// A file replaced during the load isn't cached under the time of its replacement.
    #[test]
    #[cfg_attr(miri, ignore)]
    fn takes_the_modification_time_before_the_read() {
        let mut data = std::io::Cursor::new(alloc::vec::Vec::new());
        image::RgbImage::new(2, 1).write_to(&mut data, image::ImageFormat::Png).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.png");
        std::fs::write(&path, data.get_ref()).unwrap();
        let before = ImageCacheKey::Path(super::super::CachedPath::new(&path));
        let image = load_raster_file(&path, || {
            let file = std::fs::File::options().write(true).open(&path).unwrap();
            let later = std::time::SystemTime::now() + core::time::Duration::from_secs(10);
            file.set_modified(later).unwrap();
            Some(data.into_inner())
        })
        .unwrap();
        let super::super::ImageInner::Encoded(encoded) = <&super::super::ImageInner>::from(&image)
        else {
            unreachable!()
        };
        assert_eq!(*encoded.source(), before);
    }

    #[cfg(feature = "image-default-formats")]
    #[test]
    #[cfg_attr(miri, ignore)]
    fn limit_counts_the_decoded_format() {
        // The 384 MB of 16-bit RGB pixels fit in the limit, but not with 256 MB of RGBA8 pixels.
        let data = b"P6 8000 8000 65535\n";
        let decoded =
            decode_rgba_premultiplied(std::io::Cursor::new(data), image::ImageFormat::Pnm);
        assert!(matches!(decoded, Err(image::ImageError::IoError(_))), "{:?}", decoded.err());
    }

    #[test]
    fn decode_rgba_premultiplied_matches_decode() {
        let pixels =
            |channels: usize| (0..2 * 3 * channels).map(|i| (i * 37 % 256) as u8).collect();
        let images = [
            image::DynamicImage::ImageLuma8(image::ImageBuffer::from_raw(2, 3, pixels(1)).unwrap()),
            image::DynamicImage::ImageLumaA8(
                image::ImageBuffer::from_raw(2, 3, pixels(2)).unwrap(),
            ),
            image::DynamicImage::ImageRgb8(image::ImageBuffer::from_raw(2, 3, pixels(3)).unwrap()),
            image::DynamicImage::ImageRgba8(image::ImageBuffer::from_raw(2, 3, pixels(4)).unwrap()),
            image::DynamicImage::ImageRgba16(
                image::ImageBuffer::from_raw(2, 3, (0..24).map(|i| i * 2731).collect()).unwrap(),
            ),
        ];
        let encoded = images
            .iter()
            .map(|image| (image::ImageFormat::Png, image))
            .chain([(image::ImageFormat::Jpeg, &images[2])])
            .map(|(format, image)| {
                let mut data = std::io::Cursor::new(alloc::vec::Vec::new());
                image.write_to(&mut data, format).unwrap();
                (format, data.into_inner())
            });
        for (format, data) in encoded {
            let rgba = decode_rgba_premultiplied(std::io::Cursor::new(&data), format).unwrap();
            assert_eq!((rgba.width(), rgba.height()), (2, 3), "{format:?}");
            let expected = rgba_bytes(decode_data(&data, format).unwrap());
            assert_eq!(rgba.as_bytes(), expected.as_slice(), "{format:?}");
        }
    }
}
