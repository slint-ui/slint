// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

/*!
Images that keep only where their encoded data is.
The [image cache](super::cache) holds what's parsed or decoded from that data.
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
    /// and an animation at its first frame.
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
                super::cache::parsed_svg(self)?.render_to_buffer(_target_size_for_scalable_source)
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

/// Returns the image format with the file extension `extension`.
#[cfg(feature = "image-decoders")]
fn image_format(extension: &[u8]) -> Option<image::ImageFormat> {
    core::str::from_utf8(extension).ok().and_then(image::ImageFormat::from_extension)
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

/// Reads the size of a still image from the header of `input`.
#[cfg(feature = "image-decoders")]
fn load_raster(
    source: ImageCacheKey,
    input: impl std::io::BufRead + std::io::Seek,
    format: image::ImageFormat,
) -> Option<EncodedImage> {
    let (width, height) = image::ImageReader::with_format(input, format)
        .into_dimensions()
        .map_err(|err| crate::debug_log!("Error loading image: {err}"))
        .ok()?;
    Some(EncodedImage {
        source,
        file_data: Default::default(),
        kind: EncodedImageKind::Raster(format),
        size: IntSize::new(width, height),
    })
}

/// Loads `data`, the SVG document of `source`, through the image cache.
#[cfg(all(
    feature = "svg",
    any(not(target_arch = "wasm32"), target_os = "emscripten", feature = "image-decoders")
))]
fn load_svg(source: ImageCacheKey, data: &[u8]) -> Option<EncodedImage> {
    let size = super::cache::cached_svg(&source, || {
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
            _ => None,
        };
    }
    let format = image_format(extension).or_else(|| image::guess_format(&data).ok());
    let Some(format) = format else {
        crate::debug_log!("Error loading image: unknown format");
        return None;
    };
    #[cfg(any(not(target_arch = "wasm32"), target_os = "emscripten"))]
    match super::animated::load(data.clone(), format) {
        Ok(Some(animation)) => {
            return Some(EncodedImage {
                source,
                file_data: Default::default(),
                kind: EncodedImageKind::Animated(format),
                size: animation.size(),
            });
        }
        Ok(None) => {}
        Err(err) => crate::debug_log!("Error decoding animation, showing a still image: {err}"),
    }
    load_raster(source, std::io::Cursor::new(&*data), format)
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
    super::cache::cached(&key, || Some((create()?, WEIGHT + key_weight)))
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
