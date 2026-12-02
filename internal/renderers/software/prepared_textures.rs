// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

//! Copies of images at their destination size, unrotated,
//! for a [`TargetPixelBuffer`](super::target_pixel_buffer::TargetPixelBuffer) to draw.

use super::draw_functions::draw_texture_line;
use super::scene::SharedBufferData;
use super::target_pixel::TargetPixel;
use super::target_pixel_buffer::{DrawTextureArgs, TextureDataContainer};
use super::{PhysicalLength, PhysicalRect, PhysicalSize, RenderingRotation, Texture};
use alloc::collections::BTreeMap;
use i_slint_core::graphics::{SharedImageBuffer, SharedPixelBuffer};

/// Returns `size` bytes that `free` releases.
pub type Alloc = extern "C" fn(size: usize) -> *mut u8;

/// Images prepared for a [`TargetPixelBuffer`](super::target_pixel_buffer::TargetPixelBuffer),
/// kept from frame to frame by the thread that rasterizes.
pub struct PreparedTextures {
    textures: BTreeMap<Key, Entry>,
    bytes: usize,
    max_bytes: usize,
    /// Prepares an image as the pixel type that the cache was created for.
    prepare: fn(&DrawTextureArgs, Option<Alloc>) -> Option<SharedImageBuffer>,
    /// The size in bytes of that pixel type.
    pixel_size: usize,
    alloc: Option<Alloc>,
    /// Counts the lookups, to tell which image was used last.
    clock: u64,
}

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Key {
    data: usize,
    source_size: (u32, u32),
    dst_size: (usize, usize),
    rotation: u16,
}

struct Entry {
    texture: SharedImageBuffer,
    bytes: usize,
    last_used: u64,
    /// The pixels of the image that the copy was made from, when it's an image that was loaded at
    /// run time. Keeping them alive keeps another image from taking their address.
    _source: Option<SharedBufferData>,
}

#[cfg_attr(not(feature = "experimental"), allow(dead_code))]
impl PreparedTextures {
    /// Creates an empty cache that prepares images as `P` pixels.
    /// The prepared images take at most `max_bytes`.
    /// When the next image doesn't fit, the cache drops the images used longest ago,
    /// and images larger than `max_bytes` aren't prepared.
    pub fn new<P>(max_bytes: usize) -> Self
    where
        P: TargetPixel + Clone + Default,
        SharedImageBuffer: From<SharedPixelBuffer<P>>,
    {
        Self {
            textures: BTreeMap::new(),
            bytes: 0,
            max_bytes,
            prepare: Self::prepare::<P>,
            pixel_size: size_of::<P>(),
            alloc: None,
            clock: 0,
        }
    }

    /// Like [`Self::new`], with the prepared images in memory from `alloc`,
    /// such as memory that a 2D accelerator can read.
    pub fn new_from_alloc<P>(max_bytes: usize, alloc: Alloc) -> Self
    where
        P: TargetPixel + Clone + Default,
        SharedImageBuffer: From<SharedPixelBuffer<P>>,
    {
        Self { alloc: Some(alloc), ..Self::new::<P>(max_bytes) }
    }

    /// Returns the texture that draws the prepared image of `texture`, preparing it the first time.
    ///
    /// Returns `None` when there's nothing to prepare, and the caller draws `texture` as it is:
    /// it's unrotated and at its destination size already, whatever its pixel format is,
    /// or it can't be prepared, or the cache is full.
    #[cfg_attr(
        feature = "tracing",
        tracing::instrument(
            name = "get_prepared_texture",
            skip_all,
            fields(w = texture.dst_width, h = texture.dst_height)
        )
    )]
    pub(crate) fn get(&mut self, texture: &DrawTextureArgs) -> Option<DrawTextureArgs> {
        let source = texture.source();
        if texture.rotation == RenderingRotation::NoRotation
            && (texture.dst_width, texture.dst_height)
                == (source.width as usize, source.height as usize)
        {
            return None;
        }
        let key = Key {
            data: source.data.as_ptr() as usize,
            source_size: (source.width, source.height),
            dst_size: (texture.dst_width, texture.dst_height),
            rotation: texture.rotation.angle() as u16,
        };
        self.clock += 1;
        let prepared = if let Some(entry) = self.textures.get_mut(&key) {
            entry.last_used = self.clock;
            entry.texture.clone()
        } else {
            let bytes = texture.dst_width * texture.dst_height * self.pixel_size;
            if bytes > self.max_bytes {
                return None;
            }
            let prepared = (self.prepare)(texture, self.alloc)?;
            self.drop_until_fits(bytes);
            self.bytes += bytes;
            let _source = if let TextureDataContainer::Shared { buffer, .. } = &texture.data {
                Some(buffer.clone())
            } else {
                None
            };
            self.textures.insert(
                key,
                Entry { texture: prepared.clone(), bytes, last_used: self.clock, _source },
            );
            prepared
        };
        Some(DrawTextureArgs {
            data: TextureDataContainer::Shared {
                buffer: prepared.into(),
                source_rect: PhysicalRect::from_size(PhysicalSize::new(
                    texture.dst_width as _,
                    texture.dst_height as _,
                )),
            },
            colorize: texture.colorize,
            alpha: texture.alpha,
            dst_x: texture.dst_x,
            dst_y: texture.dst_y,
            dst_width: texture.dst_width,
            dst_height: texture.dst_height,
            rotation: RenderingRotation::NoRotation,
            tiling: None,
        })
    }

    /// Draws `texture` at its destination size, unrotated, into a buffer of `P` pixels,
    /// in memory from `alloc`, or from the heap without one.
    /// Returns `None` for textures that are tiled or colorized.
    #[cfg_attr(
        feature = "tracing",
        tracing::instrument(
            name = "prepare_texture",
            skip_all,
            fields(w = texture.dst_width, h = texture.dst_height)
        )
    )]
    fn prepare<P>(texture: &DrawTextureArgs, alloc: Option<Alloc>) -> Option<SharedImageBuffer>
    where
        P: TargetPixel + Clone + Default,
        SharedImageBuffer: From<SharedPixelBuffer<P>>,
    {
        let (width, height) = (texture.dst_width, texture.dst_height);
        (texture.tiling.is_none() && texture.colorize.is_none() && width > 0 && height > 0)
            .then_some(())?;
        let geometry = PhysicalRect::new(
            euclid::point2(i16::try_from(texture.dst_x).ok()?, i16::try_from(texture.dst_y).ok()?),
            PhysicalSize::new(i16::try_from(width).ok()?, i16::try_from(height).ok()?),
        );
        let (mut sampler, _) = Texture::from_target_texture(texture, &geometry)?;
        // The alpha is applied when the copy is drawn.
        sampler.extra.alpha = u8::MAX;
        let (w, h) = (width as u32, height as u32);
        let mut buffer = match alloc {
            Some(alloc) => SharedPixelBuffer::<P>::new_using(w, h, |layout| alloc(layout.size())),
            None => SharedPixelBuffer::new(w, h),
        };
        for (y, line) in buffer.make_mut_slice().chunks_exact_mut(width).enumerate() {
            let line_y = PhysicalLength::new(geometry.origin.y + y as i16);
            draw_texture_line(&geometry, line_y, &sampler, line, 0, 0);
        }
        Some(buffer.into())
    }

    /// Drops the image used longest ago, until `extra` more bytes fit.
    fn drop_until_fits(&mut self, extra: usize) {
        while self.bytes + extra > self.max_bytes {
            let Some(oldest) = self
                .textures
                .iter()
                .min_by_key(|(_, entry)| entry.last_used)
                .map(|(key, _)| key.clone())
            else {
                return;
            };
            if let Some(entry) = self.textures.remove(&oldest) {
                self.bytes -= entry.bytes;
            }
        }
    }
}

#[cfg(all(test, feature = "experimental", feature = "image-pixel-format-bgra8"))]
mod tests {
    use super::*;
    use crate::target_pixel::PremultipliedRgbaColor;
    use crate::target_pixel_buffer::{TextureData, TexturePixelFormat};
    use i_slint_core::Color;
    use i_slint_core::graphics::{Bgra8Pixel, IntSize};

    /// A 5×3 BGRA image whose texels all differ, with every kind of alpha.
    static SOURCE: [u8; 60] = {
        const ALPHAS: [u8; 5] = [0, 1, 128, 254, 255];
        let mut data = [0; 60];
        let mut i = 0;
        while i < 60 {
            data[i] = if i % 4 == 3 { ALPHAS[(i / 4) % 5] } else { (i * 7 + 3) as u8 };
            i += 1;
        }
        data
    };

    fn texture(rotation: RenderingRotation, width: usize, height: usize) -> DrawTextureArgs {
        let source = TextureData::new(&SOURCE, TexturePixelFormat::Bgra, 20, IntSize::new(5, 3));
        DrawTextureArgs {
            data: TextureDataContainer::Static(source),
            colorize: None,
            alpha: u8::MAX,
            dst_x: 0,
            dst_y: 0,
            dst_width: width,
            dst_height: height,
            rotation,
            tiling: None,
        }
    }

    /// An unrotated image at its own size is drawn as it is, any other one gets a copy.
    #[test]
    fn prepares_only_what_the_buffer_cant_draw_as_it_is() {
        let mut textures = PreparedTextures::new::<Bgra8Pixel>(1 << 20);
        assert!(textures.get(&texture(RenderingRotation::NoRotation, 5, 3)).is_none());
        for (rotation, width, height) in [
            (RenderingRotation::NoRotation, 7, 4),
            (RenderingRotation::Rotate90, 3, 5),
            (RenderingRotation::Rotate180, 5, 3),
        ] {
            assert!(textures.get(&texture(rotation, width, height)).is_some());
        }
    }

    /// At the size of the image, the prepared copy has the texels of the image, in straight alpha.
    #[test]
    fn keeps_straight_alpha() {
        let Some(SharedImageBuffer::BGRA8(buffer)) = PreparedTextures::prepare::<Bgra8Pixel>(
            &texture(RenderingRotation::NoRotation, 5, 3),
            None,
        ) else {
            panic!("no prepared copy");
        };
        for (pixel, texel) in buffer.as_slice().iter().zip(SOURCE.as_chunks::<4>().0) {
            let &[b, g, r, a] = texel;
            // Fully transparent pixels are left unset.
            let expected = if a == 0 { [0; 4] } else { [b, g, r, a] };
            assert_eq!([pixel.b, pixel.g, pixel.r, pixel.a], expected);
        }
    }

    /// The prepared copy draws the same pixels as `draw_texture_line` does from the source.
    #[test]
    fn matches_draw_texture_line() {
        for rotation in [
            RenderingRotation::NoRotation,
            RenderingRotation::Rotate90,
            RenderingRotation::Rotate180,
            RenderingRotation::Rotate270,
        ] {
            for (width, height) in [(5, 3), (3, 5), (7, 4), (2, 2), (11, 9), (1, 1)] {
                let texture = texture(rotation, width, height);
                let Some(SharedImageBuffer::BGRA8(buffer)) =
                    PreparedTextures::prepare::<Bgra8Pixel>(&texture, None)
                else {
                    panic!("no prepared copy");
                };
                let geometry =
                    PhysicalRect::from_size(PhysicalSize::new(width as i16, height as i16));
                let (sampler, _) = Texture::from_target_texture(&texture, &geometry).unwrap();
                for y in 0..height {
                    let mut expected = alloc::vec![PremultipliedRgbaColor::default(); width];
                    draw_texture_line(
                        &geometry,
                        PhysicalLength::new(y as i16),
                        &sampler,
                        &mut expected,
                        0,
                        0,
                    );
                    for (x, (pixel, expected)) in
                        buffer.as_slice()[y * width..][..width].iter().zip(&expected).enumerate()
                    {
                        let premultiplied = match pixel.a {
                            0 => PremultipliedRgbaColor::default(),
                            255 => PremultipliedRgbaColor {
                                red: pixel.r,
                                green: pixel.g,
                                blue: pixel.b,
                                alpha: 255,
                            },
                            a => PremultipliedRgbaColor::premultiply(Color::from_argb_u8(
                                a, pixel.r, pixel.g, pixel.b,
                            )),
                        };
                        assert_eq!(
                            [
                                premultiplied.red,
                                premultiplied.green,
                                premultiplied.blue,
                                premultiplied.alpha
                            ],
                            [expected.red, expected.green, expected.blue, expected.alpha],
                            "{rotation:?} {width}×{height}, pixel {x},{y}"
                        );
                    }
                }
            }
        }
    }
}
