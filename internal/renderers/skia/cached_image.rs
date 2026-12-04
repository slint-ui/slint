// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

use std::rc::Rc;

use i_slint_core::graphics::cache::RendererImageCache;
use i_slint_core::graphics::{
    Image, ImageCacheKey, ImageInner, ParsedSVG, SharedImageBuffer, SharedPixelBuffer,
};
use i_slint_core::items::ImageFit;
use i_slint_core::lengths::{LogicalSize, ScaleFactor};

/// The images that the windows draw, as Skia images that aren't bound to a surface.
pub(crate) type ImageCache = RendererImageCache<ImageCacheKey, skia_safe::Image>;

/// What an item draws.
#[derive(Clone)]
pub(crate) struct ItemImage {
    pub image: Rc<skia_safe::Image>,
    /// Held to keep the document that `image` is rasterized from in the [`ImageCache`].
    _svg: Option<Rc<ParsedSVG>>,
}

impl From<skia_safe::Image> for ItemImage {
    fn from(image: skia_safe::Image) -> Self {
        Self { image: Rc::new(image), _svg: None }
    }
}

impl ItemImage {
    /// Returns `image`, made from this one, with what this one holds.
    pub fn with_image(self, image: skia_safe::Image) -> Self {
        Self { image: Rc::new(image), ..self }
    }
}

struct PixelBytes<Pixel>(SharedPixelBuffer<Pixel>);

impl<Pixel: Clone + bytemuck::Pod> AsRef<[u8]> for PixelBytes<Pixel> {
    fn as_ref(&self) -> &[u8] {
        self.0.as_bytes()
    }
}

/// Wraps the pixels in Skia data that shares the buffer instead of copying it.
fn shared_pixel_data<Pixel: Clone + bytemuck::Pod + Send + Sync>(
    pixels: &SharedPixelBuffer<Pixel>,
) -> skia_safe::Data {
    skia_safe::Data::new_with_owner(PixelBytes(pixels.clone()))
}

/// `transform_scale` is how much the canvas transform magnifies the image,
/// see [`i_slint_core::graphics::transformed_scalable_render_size`].
///
/// The result of a raster image is shared through `cache` with the items that draw the same
/// image, and so is the document of an SVG.
#[allow(clippy::too_many_arguments)]
pub(crate) fn as_skia_image(
    image: Image,
    target_size_fn: &dyn Fn() -> LogicalSize,
    image_fit: ImageFit,
    scale_factor: ScaleFactor,
    transform_scale: f32,
    canvas: &skia_safe::Canvas,
    surface: Option<&dyn crate::Surface>,
    cache: &ImageCache,
    context: &i_slint_core::SlintContext,
) -> Option<ItemImage> {
    let image_inner: &ImageInner = (&image).into();
    match image_inner {
        ImageInner::None => None,
        ImageInner::EmbeddedImage(buffer) => image_buffer_to_skia_image(buffer).map(Into::into),
        ImageInner::Encoded(encoded) if image_inner.is_svg() => {
            let svg = cache.svg_cache().get(encoded)?;
            // Query target_width/height here again to ensure that changes will invalidate the item rendering cache.
            let target_size = i_slint_core::graphics::transformed_scalable_render_size(
                svg.size(),
                image_fit,
                target_size_fn(),
                scale_factor,
                Default::default(),
                transform_scale,
            )?;
            let SharedImageBuffer::RGBA8Premultiplied(pixels) =
                svg.render(Some(target_size)).ok()?
            else {
                unreachable!()
            };

            let image_info = crate::image_info(
                skia_safe::ISize::new(pixels.width() as i32, pixels.height() as i32),
                skia_safe::ColorType::RGBA8888,
                skia_safe::AlphaType::Premul,
            );

            skia_safe::images::raster_from_data(
                &image_info,
                shared_pixel_data(&pixels),
                pixels.width() as usize * 4,
            )
            .map(|image| ItemImage { image: Rc::new(image), _svg: Some(svg) })
        }
        ImageInner::BorrowedOpenGLTexture(texture) => surface
            .and_then(|surface| surface.import_opengl_texture(canvas, texture))
            .map(Into::into),
        ImageInner::NineSlice(n) => as_skia_image(
            n.image(),
            target_size_fn,
            ImageFit::Preserve,
            scale_factor,
            transform_scale,
            canvas,
            surface,
            cache,
            context,
        ),
        #[cfg(any(feature = "unstable-wgpu-29", feature = "unstable-wgpu-30"))]
        ImageInner::WGPUTexture(any_wgpu_texture) => surface
            .and_then(|surface| surface.import_wgpu_texture(canvas, any_wgpu_texture))
            .map(Into::into),
        _ => {
            let create = || {
                let buffer = image_inner.render_to_premultiplied_buffer(None, context)?;
                let image = image_buffer_to_skia_image(&buffer)?;
                let weight = image.image_info().compute_min_byte_size();
                Some((image, weight))
            };
            match ImageCacheKey::new(image_inner) {
                Some(key) => cache.image(key, create).map(|image| ItemImage { image, _svg: None }),
                None => create().map(|(image, _)| image.into()),
            }
        }
    }
}

fn image_buffer_to_skia_image(buffer: &SharedImageBuffer) -> Option<skia_safe::Image> {
    // Report fully opaque images as such to Skia. This allows Skia to skip
    // reading destination pixels back when blending, which is particularly
    // important for the software renderer when it renders directly into
    // write-combined (uncached) frame buffer memory, where CPU reads are an
    // order of magnitude slower than writes. The scan happens once per image;
    // the resulting skia_safe::Image is cached.
    fn opaque_or(rgba_bytes: &[u8], alpha_type: skia_safe::AlphaType) -> skia_safe::AlphaType {
        if rgba_bytes.as_chunks::<4>().0.iter().all(|px| px[3] == 255) {
            skia_safe::AlphaType::Opaque
        } else {
            alpha_type
        }
    }

    let (data, bpl, size, color_type, alpha_type) = match buffer {
        SharedImageBuffer::RGB8(pixels) => {
            // RGB888 with one byte per component is not supported by Skia right now. Convert once to RGBA8 :-(
            let mut rgba = Vec::with_capacity(pixels.as_bytes().len() / 3 * 4);
            rgba.extend(
                pixels.as_bytes().as_chunks::<3>().0.iter().flat_map(|&[r, g, b]| [r, g, b, 255]),
            );
            (
                skia_safe::Data::new_with_owner(rgba),
                pixels.width() as usize * 4,
                pixels.size(),
                skia_safe::ColorType::RGBA8888,
                skia_safe::AlphaType::Opaque,
            )
        }
        SharedImageBuffer::RGBA8(pixels) => (
            shared_pixel_data(pixels),
            pixels.width() as usize * 4,
            pixels.size(),
            skia_safe::ColorType::RGBA8888,
            opaque_or(pixels.as_bytes(), skia_safe::AlphaType::Unpremul),
        ),
        SharedImageBuffer::RGBA8Premultiplied(pixels) => (
            shared_pixel_data(pixels),
            pixels.width() as usize * 4,
            pixels.size(),
            skia_safe::ColorType::RGBA8888,
            opaque_or(pixels.as_bytes(), skia_safe::AlphaType::Premul),
        ),
        #[cfg(feature = "image-pixel-format-rgb565")]
        SharedImageBuffer::RGB565(pixels) => (
            shared_pixel_data(pixels),
            pixels.width() as usize * 2,
            pixels.size(),
            skia_safe::ColorType::RGB565,
            skia_safe::AlphaType::Opaque,
        ),
        #[cfg(feature = "image-pixel-format-gray8")]
        SharedImageBuffer::Gray8(pixels) => (
            shared_pixel_data(pixels),
            pixels.width() as usize,
            pixels.size(),
            skia_safe::ColorType::Gray8,
            skia_safe::AlphaType::Opaque,
        ),
        _ => return None,
    };
    let image_info = crate::image_info(
        skia_safe::ISize::new(size.width as i32, size.height as i32),
        color_type,
        alpha_type,
    );
    skia_safe::images::raster_from_data(&image_info, data, bpl)
}

#[cfg(test)]
mod tests {
    use super::*;
    use i_slint_core::graphics::{Rgb8Pixel, load_image_from_embedded_data};
    use i_slint_core::slice::Slice;

    static RED_PNG: &[u8] = include_bytes!("../../../tests/screenshots/cases/image/tiny-1x1.png");

    struct NoWindows;

    impl i_slint_core::platform::Platform for NoWindows {
        fn create_window_adapter(
            &self,
        ) -> Result<
            Rc<dyn i_slint_core::window::WindowAdapter>,
            i_slint_core::platform::PlatformError,
        > {
            Err(i_slint_core::platform::PlatformError::NoPlatform)
        }
    }

    fn to_skia(image: Image, cache: &ImageCache, size: f32) -> ItemImage {
        let mut surface = skia_safe::surfaces::raster_n32_premul((1, 1)).unwrap();
        as_skia_image(
            image,
            &|| LogicalSize::new(size, size),
            ImageFit::Fill,
            ScaleFactor::new(1.),
            1.,
            surface.canvas(),
            None,
            cache,
            &i_slint_core::SlintContext::new(Box::new(NoWindows)),
        )
        .unwrap()
    }

    #[test]
    fn keyed_images_share_skia_image() {
        let context = i_slint_core::SlintContext::new(Box::new(NoWindows));
        let load = || {
            load_image_from_embedded_data(
                &context,
                Slice::from_slice(RED_PNG),
                Slice::from_slice(b"png"),
                None,
            )
        };
        // Renderers share their cache through a `SkiaSharedContext`.
        let shared_context = crate::SkiaSharedContext::default();
        let (first, second) = (shared_context.clone(), shared_context);
        let first = to_skia(load(), &first.0.image_cache, 1.).image;
        let second = to_skia(load(), &second.0.image_cache, 1.).image;
        assert_eq!(first.unique_id(), second.unique_id());
        let pixels = first.peek_pixels().unwrap();
        assert_eq!(pixels.color_type(), skia_safe::ColorType::RGBA8888);
        assert_eq!(pixels.bytes().unwrap(), &[255, 0, 0, 255]);
        // Another cache has its own.
        let other = to_skia(load(), &ImageCache::default(), 1.).image;
        assert_ne!(first.unique_id(), other.unique_id());
    }

    #[test]
    fn svg_sizes_are_rasterized_from_one_document() {
        let svg = r#"<svg width="2" height="2" xmlns="http://www.w3.org/2000/svg"/>"#;
        let image = Image::load_from_svg_data(svg.as_bytes()).unwrap();
        let cache = ImageCache::default();
        let small = to_skia(image.clone(), &cache, 2.);
        let large = to_skia(image, &cache, 8.);
        assert_eq!((small.image.width(), large.image.width()), (2, 8));
        assert!(Rc::ptr_eq(small._svg.as_ref().unwrap(), large._svg.as_ref().unwrap()));
    }

    #[test]
    fn images_without_cache_key_keep_their_pixels() {
        let rgb = |pixel: &[u8]| {
            Image::from_rgb8(SharedPixelBuffer::<Rgb8Pixel>::clone_from_slice(pixel, 1, 1))
        };
        let cache = ImageCache::default();
        let red = to_skia(rgb(&[255, 0, 0]), &cache, 1.).image;
        let blue = to_skia(rgb(&[0, 0, 255]), &cache, 1.).image;
        assert_eq!(red.peek_pixels().unwrap().bytes().unwrap(), &[255, 0, 0, 255]);
        assert_eq!(blue.peek_pixels().unwrap().bytes().unwrap(), &[0, 0, 255, 255]);
    }
}
