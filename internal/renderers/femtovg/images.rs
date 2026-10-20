// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

use std::collections::HashMap;
use std::rc::Rc;

use i_slint_core::graphics::BorrowedOpenGLTexture;
#[cfg(feature = "image-pixel-format-rgb565")]
use i_slint_core::graphics::Rgb8Pixel;
use i_slint_core::graphics::euclid;
use i_slint_core::graphics::{
    ImageCacheKey, IntRect, IntSize, SharedImageBuffer, SharedPixelBuffer,
};
use i_slint_core::items::ImageTiling;
use i_slint_core::lengths::PhysicalPx;
use i_slint_core::{ImageInner, items::ImageRendering};

use super::itemrenderer::CanvasRc;

pub trait TextureImporter
where
    Self: femtovg::Renderer + Sized,
{
    fn convert_opengl_texture(opengl_texture: &BorrowedOpenGLTexture) -> Self::NativeTexture;

    #[cfg(feature = "unstable-wgpu-31")]
    fn convert_wgpu_31_texture(wgpu_texture: wgpu_31::Texture) -> Self::NativeTexture;
}

impl TextureImporter for femtovg::renderer::OpenGl {
    fn convert_opengl_texture(opengl_texture: &BorrowedOpenGLTexture) -> Self::NativeTexture {
        #[cfg(any(not(target_arch = "wasm32"), target_os = "emscripten"))]
        return glow::NativeTexture(opengl_texture.texture_id);
        #[cfg(all(target_arch = "wasm32", not(target_os = "emscripten")))]
        return opengl_texture.texture.clone();
    }

    #[cfg(feature = "unstable-wgpu-31")]
    fn convert_wgpu_31_texture(_wgpu_texture: wgpu_31::Texture) -> Self::NativeTexture {
        unimplemented!()
    }
}

#[cfg(feature = "wgpu-31")]
impl TextureImporter for femtovg::renderer::WGPURenderer {
    fn convert_opengl_texture(_opengl_texture: &BorrowedOpenGLTexture) -> Self::NativeTexture {
        todo!()
    }

    #[cfg(feature = "unstable-wgpu-31")]
    fn convert_wgpu_31_texture(wgpu_texture: wgpu_31::Texture) -> Self::NativeTexture {
        wgpu_texture
    }
}
pub struct Texture<R: femtovg::Renderer + TextureImporter> {
    pub id: femtovg::ImageId,
    canvas: CanvasRc<R>,
}

impl<R: femtovg::Renderer + TextureImporter> Texture<R> {
    pub fn size(&self) -> Option<IntSize> {
        self.canvas
            .borrow()
            .image_info(self.id)
            .map(|info| [info.width() as u32, info.height() as u32].into())
            .ok()
    }

    pub fn as_render_target(&self) -> femtovg::RenderTarget {
        femtovg::RenderTarget::Image(self.id)
    }

    pub fn adopt(canvas: &CanvasRc<R>, image_id: femtovg::ImageId) -> Rc<Texture<R>> {
        Texture { id: image_id, canvas: canvas.clone() }.into()
    }

    pub fn new_empty_on_gpu(
        canvas: &CanvasRc<R>,
        width: u32,
        height: u32,
    ) -> Option<Rc<Texture<R>>> {
        if width == 0 || height == 0 {
            return None;
        }
        let image_id = canvas
            .borrow_mut()
            .create_image_empty(
                width as usize,
                height as usize,
                femtovg::PixelFormat::Rgba8,
                femtovg::ImageFlags::PREMULTIPLIED | femtovg::ImageFlags::FLIP_Y,
            )
            .unwrap();
        Some(Self { canvas: canvas.clone(), id: image_id }.into())
    }

    pub(crate) fn filter(&self, filter: femtovg::ImageFilter) -> Rc<Self> {
        let size = self.size().unwrap();
        let filtered_image = Self::new_empty_on_gpu(&self.canvas, size.width, size.height).expect(
            "internal error: this can only fail if the filtered image was zero width or height",
        );

        let mut canvas = self.canvas.borrow_mut();
        // filter_image() clamps a Gaussian blur to the sigma of one shader pass (8); a chain runs
        // larger blurs at a downsampled size instead. If the chain can't run (e.g. its scratch
        // images don't fit the transient budget), the clamped single pass is better than nothing.
        if canvas.filter_image_chain(filtered_image.id, &[filter], self.id).is_err() {
            canvas.filter_image(filtered_image.id, filter, self.id);
        }
        drop(canvas);

        filtered_image
    }

    pub fn as_paint(&self) -> femtovg::Paint {
        self.as_paint_with_alpha(1.0)
    }

    pub fn as_paint_with_alpha(&self, alpha_tint: f32) -> femtovg::Paint {
        let size = self
            .size()
            .expect("internal error: CachedImage::as_paint() called on zero-sized texture");
        femtovg::Paint::image(
            self.id,
            0.,
            0.,
            size.width as f32,
            size.height as f32,
            0.,
            alpha_tint,
        )
    }

    pub fn id(&self) -> femtovg::ImageId {
        self.id
    }

    // Upload the image to the GPU. This function could take just a canvas as parameter,
    // but since an upload requires a current context, this is "enforced" by taking
    // a renderer instead (which implies a current context).
    pub fn new_from_image(
        image: &ImageInner,
        canvas: &CanvasRc<R>,
        target_size_for_scalable_source: Option<euclid::Size2D<u32, PhysicalPx>>,
        scaling: ImageRendering,
        tiling: (ImageTiling, ImageTiling),
    ) -> Option<ImageTexture<R>> {
        let image_flags = base_image_flags(scaling, tiling);

        let image_id = match image {
            #[cfg(all(target_arch = "wasm32", not(target_os = "emscripten")))]
            ImageInner::HTMLImage(html_image) => {
                if html_image.is_loaded() {
                    // Anecdotal evidence suggests that HTMLImageElement converts to a texture with
                    // pre-multiplied alpha. It's possible that this is not generally applicable, but it
                    // is the case for SVGs.
                    let image_flags = if html_image.is_svg() {
                        if let Some(mut target_size) = target_size_for_scalable_source {
                            // Rasterize at the SVG's aspect ratio, like the native SVG rendering does,
                            // and let image-fit stretch the texture. Otherwise the browser applies the
                            // SVG's preserveAspectRatio and bakes transparent bars into the texture.
                            if let Some(source_size) = html_image.svg_intrinsic_size() {
                                target_size = i_slint_core::graphics::aspect_preserving_render_size(
                                    source_size,
                                    target_size,
                                );
                            }
                            let dom_element = &html_image.dom_element;
                            dom_element.set_width(target_size.width);
                            dom_element.set_height(target_size.height);
                        }
                        image_flags | femtovg::ImageFlags::PREMULTIPLIED
                    } else {
                        image_flags
                    };
                    canvas.borrow_mut().create_image(&html_image.dom_element, image_flags).unwrap()
                } else {
                    return None;
                }
            }
            ImageInner::BorrowedOpenGLTexture(opengl_texture) => {
                let size = opengl_texture.size;
                let image_flags = match opengl_texture.origin {
                    i_slint_core::graphics::BorrowedOpenGLTextureOrigin::TopLeft => image_flags,
                    i_slint_core::graphics::BorrowedOpenGLTextureOrigin::BottomLeft => {
                        image_flags | femtovg::ImageFlags::FLIP_Y
                    }
                    _ => unimplemented!(
                        "internal error: missing implementation for BorrowedOpenGLTextureOrigin"
                    ),
                };
                canvas
                    .borrow_mut()
                    .create_image_from_native_texture(
                        <R as TextureImporter>::convert_opengl_texture(opengl_texture),
                        femtovg::ImageInfo::new(
                            image_flags,
                            size.width as _,
                            size.height as _,
                            femtovg::PixelFormat::Rgba8,
                        ),
                    )
                    .unwrap()
            }
            #[cfg(feature = "unstable-wgpu-31")]
            ImageInner::WGPUTexture(texture) => {
                #[allow(irrefutable_let_patterns)]
                let i_slint_core::graphics::WGPUTexture::WGPU31Texture(texture) = &**texture else {
                    return None;
                };
                let texture = texture.clone();
                let size = texture.size();

                canvas
                    .borrow_mut()
                    .create_image_from_native_texture(
                        <R as TextureImporter>::convert_wgpu_31_texture(texture),
                        femtovg::ImageInfo::new(
                            image_flags,
                            size.width as _,
                            size.height as _,
                            femtovg::PixelFormat::Rgba8,
                        ),
                    )
                    .unwrap()
            }
            _ => {
                let buffer = image.render_to_buffer(target_size_for_scalable_source)?;
                // femtovg has no 16-bit texture format; expand to RGB8 for the upload.
                #[cfg(feature = "image-pixel-format-rgb565")]
                let buffer = if let SharedImageBuffer::RGB565(b) = &buffer {
                    let mut rgb = SharedPixelBuffer::<Rgb8Pixel>::new(b.width(), b.height());
                    for (dst, src) in rgb.make_mut_slice().iter_mut().zip(b.as_slice()) {
                        *dst = (*src).into();
                    }
                    SharedImageBuffer::RGB8(rgb)
                } else {
                    buffer
                };
                let max_texture_size = max_texture_size(canvas);
                if buffer.width() > max_texture_size || buffer.height() > max_texture_size {
                    return TiledTexture::new(
                        &buffer,
                        canvas,
                        base_image_flags(scaling, Default::default()),
                        max_texture_size,
                    )
                    .map(|tiled| ImageTexture::Tiled(Rc::new(tiled)));
                }
                let (image_source, flags) = image_buffer_to_image_source(&buffer)?;
                canvas.borrow_mut().create_image(image_source, image_flags | flags).unwrap()
            }
        };

        Some(ImageTexture::Single(Self::adopt(canvas, image_id)))
    }
}

/// An image on the GPU: one texture, or tiles of it if it exceeds the maximum texture size (#11785).
pub enum ImageTexture<R: femtovg::Renderer + TextureImporter> {
    Single(Rc<Texture<R>>),
    Tiled(Rc<TiledTexture<R>>),
}

impl<R: femtovg::Renderer + TextureImporter> Clone for ImageTexture<R> {
    fn clone(&self) -> Self {
        match self {
            Self::Single(texture) => Self::Single(texture.clone()),
            Self::Tiled(tiles) => Self::Tiled(tiles.clone()),
        }
    }
}

impl<R: femtovg::Renderer + TextureImporter> ImageTexture<R> {
    pub fn size(&self) -> Option<IntSize> {
        match self {
            Self::Single(texture) => texture.size(),
            Self::Tiled(tiles) => Some(tiles.size),
        }
    }

    fn is_shared(&self) -> bool {
        match self {
            Self::Single(texture) => Rc::strong_count(texture) > 1,
            Self::Tiled(tiles) => Rc::strong_count(tiles) > 1,
        }
    }
}

/// A part of an image, uploaded as a texture of its own.
pub struct TextureTile<R: femtovg::Renderer + TextureImporter> {
    pub texture: Rc<Texture<R>>,
    /// The pixels of the image that this tile draws.
    pub rect: IntRect,
    /// The pixels of the image that the texture holds:
    /// `rect` and the neighboring tiles' pixels along its edges, for smooth sampling at the seams.
    pub texture_rect: IntRect,
}

pub struct TiledTexture<R: femtovg::Renderer + TextureImporter> {
    pub size: IntSize,
    pub tiles: Vec<TextureTile<R>>,
}

impl<R: femtovg::Renderer + TextureImporter> TiledTexture<R> {
    fn new(
        buffer: &SharedImageBuffer,
        canvas: &CanvasRc<R>,
        image_flags: femtovg::ImageFlags,
        max_texture_size: u32,
    ) -> Option<Self> {
        let mut tiles = Vec::new();
        for (rect, texture_rect) in tile_rects(buffer.size(), max_texture_size) {
            let buffer = copy_rect(buffer, texture_rect)?;
            let (image_source, flags) = image_buffer_to_image_source(&buffer)?;
            if let Ok(id) = canvas.borrow_mut().create_image(image_source, image_flags | flags) {
                tiles.push(TextureTile { texture: Texture::adopt(canvas, id), rect, texture_rect });
            }
        }
        Some(Self { size: buffer.size().cast(), tiles })
    }

    /// Returns a tiled texture with the same layout, whose tiles `map` produced from this one's.
    pub fn map(&self, mut map: impl FnMut(&TextureTile<R>) -> Rc<Texture<R>>) -> Self {
        let tiles = self
            .tiles
            .iter()
            .map(|tile| TextureTile {
                texture: map(tile),
                rect: tile.rect,
                texture_rect: tile.texture_rect,
            })
            .collect();
        Self { size: self.size, tiles }
    }
}

/// Returns the largest width or height, in pixels, of a texture on `canvas`.
pub fn max_texture_size<R: femtovg::Renderer>(canvas: &CanvasRc<R>) -> u32 {
    canvas.borrow().renderer().max_texture_size().try_into().unwrap_or(u32::MAX)
}

/// Splits `0..length` into ranges that, extended by a pixel into each neighbor, are at most `max` long.
/// Returns each range with its extension.
fn tile_ranges(length: u32, max: u32) -> Vec<(core::ops::Range<u32>, core::ops::Range<u32>)> {
    if length <= max {
        return vec![(0..length, 0..length)];
    }
    let step = max.saturating_sub(2).max(1);
    (0..length)
        .step_by(step as usize)
        .map(|start| {
            let end = (start + step).min(length);
            (start..end, start.saturating_sub(1)..(end + 1).min(length))
        })
        .collect()
}

/// Returns the rectangles of the tiles that cover an image of `size`, and the texture rectangle of each.
fn tile_rects(
    size: euclid::Size2D<u32, euclid::UnknownUnit>,
    max_texture_size: u32,
) -> Vec<(IntRect, IntRect)> {
    let rows = tile_ranges(size.height, max_texture_size);
    let to_rect = |x: &core::ops::Range<u32>, y: &core::ops::Range<u32>| {
        IntRect::new(
            euclid::point2(x.start, y.start).cast(),
            euclid::size2(x.len(), y.len()).cast(),
        )
    };
    tile_ranges(size.width, max_texture_size)
        .into_iter()
        .flat_map(|(x, texture_x)| {
            rows.iter().map(move |(y, texture_y)| (to_rect(&x, y), to_rect(&texture_x, texture_y)))
        })
        .collect()
}

/// Copies `rect` out of `buffer`, since femtovg uploads only whole, tightly packed buffers.
fn copy_rect(buffer: &SharedImageBuffer, rect: IntRect) -> Option<SharedImageBuffer> {
    fn copy<Pixel: Clone + Default>(
        buffer: &SharedPixelBuffer<Pixel>,
        rect: IntRect,
    ) -> SharedPixelBuffer<Pixel> {
        let rect = rect.cast::<usize>();
        let mut copy = SharedPixelBuffer::new(rect.width() as u32, rect.height() as u32);
        let source = buffer.as_slice().chunks(buffer.width() as usize).skip(rect.min_y());
        for (target_row, source_row) in copy.make_mut_slice().chunks_mut(rect.width()).zip(source) {
            target_row.clone_from_slice(&source_row[rect.min_x()..rect.max_x()]);
        }
        copy
    }

    match buffer {
        #[cfg(feature = "image-pixel-format-rgb565")]
        SharedImageBuffer::RGB565(..) => {
            unreachable!("RGB565 buffers are converted to RGB8 before the femtovg upload")
        }
        SharedImageBuffer::RGB8(buffer) => Some(SharedImageBuffer::RGB8(copy(buffer, rect))),
        SharedImageBuffer::RGBA8(buffer) => Some(SharedImageBuffer::RGBA8(copy(buffer, rect))),
        SharedImageBuffer::RGBA8Premultiplied(buffer) => {
            Some(SharedImageBuffer::RGBA8Premultiplied(copy(buffer, rect)))
        }
        #[cfg(feature = "image-pixel-format-gray8")]
        SharedImageBuffer::Gray8(buffer) => Some(SharedImageBuffer::Gray8(copy(buffer, rect))),
        _ => None,
    }
}

#[test]
fn test_tile_ranges() {
    assert_eq!(tile_ranges(10, 10), vec![(0..10, 0..10)]);
    assert_eq!(tile_ranges(10, 6), vec![(0..4, 0..5), (4..8, 3..9), (8..10, 7..10)]);
    for (length, max) in [(20000, 16384), (4097, 4096), (100, 3)] {
        let ranges = tile_ranges(length, max);
        assert!(ranges.windows(2).all(|pair| pair[0].0.end == pair[1].0.start));
        assert_eq!(ranges.first().unwrap().0.start, 0);
        assert_eq!(ranges.last().unwrap().0.end, length);
        assert!(ranges.iter().all(|(_, texture)| texture.len() as u32 <= max));
    }
}

#[test]
fn test_copy_rect() {
    use i_slint_core::graphics::Rgb8Pixel;
    let mut buffer = SharedPixelBuffer::<Rgb8Pixel>::new(4, 3);
    for (i, pixel) in buffer.make_mut_slice().iter_mut().enumerate() {
        *pixel = Rgb8Pixel::new(i as u8, 0, 0);
    }
    let Some(SharedImageBuffer::RGB8(copy)) = copy_rect(
        &SharedImageBuffer::RGB8(buffer),
        IntRect::new(euclid::point2(1, 1), euclid::size2(2, 2)),
    ) else {
        unreachable!()
    };
    let reds: Vec<u8> = copy.as_slice().iter().map(|pixel| pixel.r).collect();
    assert_eq!(reds, [5, 6, 9, 10]);
}

impl<R: femtovg::Renderer + TextureImporter> Drop for Texture<R> {
    fn drop(&mut self) {
        self.canvas.borrow_mut().delete_image(self.id);
    }
}

#[derive(PartialEq, Eq, Hash, Debug)]
pub struct TextureCacheKey {
    source_key: ImageCacheKey,
    target_size_for_scalable_source: Option<euclid::Size2D<u32, PhysicalPx>>,
    gpu_image_flags: ImageRendering,
    gpu_image_tiling: (ImageTiling, ImageTiling),
}

impl TextureCacheKey {
    pub fn new(
        resource: &ImageInner,
        target_size_for_scalable_source: Option<euclid::Size2D<u32, PhysicalPx>>,
        gpu_image_flags: ImageRendering,
        gpu_image_tiling: (ImageTiling, ImageTiling),
    ) -> Option<Self> {
        ImageCacheKey::new(resource).map(|source_key| Self {
            source_key,
            target_size_for_scalable_source,
            gpu_image_flags,
            gpu_image_tiling,
        })
    }
}

// Cache used to avoid repeatedly decoding images from disk. Entries with a count
// of 1 are drained after flushing the renderer commands to the screen.
pub struct TextureCache<R: femtovg::Renderer + TextureImporter>(
    HashMap<TextureCacheKey, ImageTexture<R>>,
);

impl<R: femtovg::Renderer + TextureImporter> Default for TextureCache<R> {
    fn default() -> Self {
        Self(Default::default())
    }
}

impl<R: femtovg::Renderer + TextureImporter> TextureCache<R> {
    // Look up the given image cache key in the image cache and upgrade the weak reference to a strong one if found,
    // otherwise a new image is created/loaded from the given callback.
    pub(crate) fn lookup_image_in_cache_or_create(
        &mut self,
        cache_key: TextureCacheKey,
        image_create_fn: impl Fn() -> Option<ImageTexture<R>>,
    ) -> Option<ImageTexture<R>> {
        Some(match self.0.entry(cache_key) {
            std::collections::hash_map::Entry::Occupied(existing_entry) => {
                existing_entry.get().clone()
            }
            std::collections::hash_map::Entry::Vacant(vacant_entry) => {
                let new_image = image_create_fn()?;
                vacant_entry.insert(new_image.clone());
                new_image
            }
        })
    }

    pub(crate) fn drain(&mut self) {
        self.0.retain(|_, cached_image| {
            // * Retain images that are used by elements, so that they can be effectively
            // shared (one image element refers to foo.png, another element is created
            // and refers to the same -> share).
            // * Also retain images that are still loading (async HTML), where the size
            // is not known yet. Otherwise we end up in a loop where an image is not loaded
            // yet, we report (0, 0) to the layout, the image gets removed here, the closure
            // still triggers a load and marks the layout as dirt, which loads the
            // image again, etc.
            cached_image.is_shared() || cached_image.size().is_none()
        });
    }

    pub(crate) fn clear(&mut self) {
        self.0.clear();
    }
}

fn image_buffer_to_image_source(
    buffer: &SharedImageBuffer,
) -> Option<(femtovg::ImageSource<'_>, femtovg::ImageFlags)> {
    fn image_source<Pixel: Clone>(buffer: &SharedPixelBuffer<Pixel>) -> imgref::ImgRef<'_, Pixel> {
        let pixels = buffer.as_slice();
        let read = buffer.width() as u64 * buffer.height() as u64;
        // `femtovg::Canvas::create_image` is unsound: it is safe to call, yet it hands the driver
        // the buffer's pointer along with the pixel count from `ImageSource::dimensions()`, so an
        // `ImgRef` that overstates its buffer reads out of bounds.
        assert!(pixels.len() as u64 >= read);
        imgref::ImgRef::new(&pixels[..read as usize], buffer.width() as _, buffer.height() as _)
    }

    // imgref panics on a stride of 0, and wgpu rejects a texture with no area.
    if buffer.size().is_empty() {
        return None;
    }

    match buffer {
        // Expanded to RGB8 before upload; see Texture::new_from_image.
        #[cfg(feature = "image-pixel-format-rgb565")]
        SharedImageBuffer::RGB565(..) => {
            unreachable!("RGB565 buffers are converted to RGB8 before the femtovg upload")
        }
        SharedImageBuffer::RGB8(buffer) => {
            Some((image_source(buffer).into(), femtovg::ImageFlags::empty()))
        }
        SharedImageBuffer::RGBA8(buffer) => {
            Some((image_source(buffer).into(), femtovg::ImageFlags::empty()))
        }
        SharedImageBuffer::RGBA8Premultiplied(buffer) => {
            Some((image_source(buffer).into(), femtovg::ImageFlags::PREMULTIPLIED))
        }
        #[cfg(feature = "image-pixel-format-gray8")]
        SharedImageBuffer::Gray8(buffer) => {
            use rgb::FromSlice;
            let source = image_source(buffer);
            // femtovg takes `rgb::Gray` pixels, which have the same one-byte layout.
            let pixels = buffer.as_bytes()[..source.buf().len()].as_gray();
            Some((
                imgref::ImgRef::new(pixels, source.width(), source.height()).into(),
                femtovg::ImageFlags::empty(),
            ))
        }
        _ => None,
    }
}

pub fn base_image_flags(
    scaling: ImageRendering,
    tiling: (ImageTiling, ImageTiling),
) -> femtovg::ImageFlags {
    (match scaling {
        ImageRendering::Pixelated => femtovg::ImageFlags::NEAREST,
        ImageRendering::Smooth | _ => femtovg::ImageFlags::empty(),
    } | match tiling.0 {
        ImageTiling::Repeat | ImageTiling::Round => femtovg::ImageFlags::REPEAT_X,
        ImageTiling::None | _ => femtovg::ImageFlags::empty(),
    } | match tiling.1 {
        ImageTiling::Repeat | ImageTiling::Round => femtovg::ImageFlags::REPEAT_Y,
        ImageTiling::None | _ => femtovg::ImageFlags::empty(),
    })
}
