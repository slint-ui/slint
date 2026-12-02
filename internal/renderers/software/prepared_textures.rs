// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

//! Copies of embedded images at their destination size, unrotated, in their own pixel format,
//! for a [`TargetPixelBuffer`](super::target_pixel_buffer::TargetPixelBuffer) to draw.

use super::scene::{SharedBufferData, TextureExtra};
use super::target_pixel_buffer::{DrawTextureArgs, TextureDataContainer, TexturePixelFormat};
use super::{Fixed, PhysicalRect, PhysicalSize, RenderingRotation};
use alloc::collections::BTreeMap;
use i_slint_core::graphics::SharedPixelBuffer;

/// Returns `size` bytes that `free` releases.
pub type Alloc = extern "C" fn(size: usize) -> *mut u8;

/// Copies each texel of `texture` to the pixel where the software renderer draws it,
/// in memory from `alloc`, or from the heap without one.
/// Returns `None` for textures that aren't embedded images, that are tiled,
/// or that are signed distance fields.
fn prepare(texture: &DrawTextureArgs, alloc: Option<Alloc>) -> Option<SharedBufferData> {
    let source = texture.data.as_static().filter(|_| texture.tiling.is_none())?;
    let format = source.pixel_format;
    if format == TexturePixelFormat::SignedDistanceField {
        return None;
    }
    let (width, height) = (texture.dst_width, texture.dst_height);
    let geometry = PhysicalRect::from_size(PhysicalSize::new(
        i16::try_from(width).ok()?,
        i16::try_from(height).ok()?,
    ));
    let at_origin = DrawTextureArgs {
        data: TextureDataContainer::Static(source.clone()),
        colorize: None,
        alpha: u8::MAX,
        dst_x: 0,
        dst_y: 0,
        dst_width: width,
        dst_height: height,
        rotation: texture.rotation,
        tiling: None,
    };
    let (TextureExtra { dx, dy, off_x, off_y, rotation, .. }, _) =
        TextureExtra::from_target_texture(&at_origin, &geometry)?;

    // The texel that `draw_texture_line` samples for each pixel.
    let (dx, dy) = (Fixed::<i32, 8>::from_fixed(dx), Fixed::<i32, 8>::from_fixed(dy));
    let (off_x, off_y) = (Fixed::<i32, 8>::from_fixed(off_x), Fixed::<i32, 8>::from_fixed(off_y));
    let (source_width, source_height) = (source.width as i32, source.height as i32);
    let bpp = format.bpp();
    let stride = source.byte_stride;

    let (line_bytes, lines) = ((width * bpp) as u32, height as u32);
    let mut buffer = match alloc {
        Some(alloc) => {
            SharedPixelBuffer::<u8>::new_using(line_bytes, lines, |layout| alloc(layout.size()))
        }
        None => SharedPixelBuffer::new(line_bytes, lines),
    };
    for (y, out) in buffer.make_mut_slice().chunks_exact_mut(width * bpp).enumerate() {
        let y = if rotation.mirror_width() { height - 1 - y } else { y } as i32;
        for (x, pixel) in out.chunks_exact_mut(bpp).enumerate() {
            let x = if rotation.mirror_height() { width - 1 - x } else { x } as i32;
            let (column, row) = if rotation.is_transpose() {
                (
                    (off_x + dx * y).truncate() % source_width,
                    ((off_y + dy * x) % Fixed::from_integer(source_height)).truncate(),
                )
            } else {
                (
                    ((off_x + dx * x) % Fixed::from_integer(source_width)).truncate(),
                    (off_y + dy * y).truncate() % source_height,
                )
            };
            pixel.copy_from_slice(
                &source.data[row as usize * stride + column as usize * bpp..][..bpp],
            );
        }
    }
    Some(SharedBufferData::Pixels { buffer, format })
}

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Key {
    data: usize,
    source_size: (u32, u32),
    dst_size: (usize, usize),
    rotation: u16,
}

/// Images prepared for a [`TargetPixelBuffer`](super::target_pixel_buffer::TargetPixelBuffer),
/// kept from frame to frame by the thread that rasterizes.
#[derive(Default)]
pub struct PreparedTextures {
    textures: BTreeMap<Key, Entry>,
    bytes: usize,
    max_bytes: usize,
    alloc: Option<Alloc>,
    /// Counts the lookups, to tell which image was used last.
    clock: u64,
}

struct Entry {
    texture: SharedBufferData,
    bytes: usize,
    last_used: u64,
}

#[cfg_attr(not(feature = "experimental"), allow(dead_code))]
impl PreparedTextures {
    /// Creates an empty cache that prepares no images, until [`Self::set_max_bytes`].
    pub fn new() -> Self {
        Self::default()
    }

    /// Like [`Self::new`], with the prepared images in memory from `alloc`,
    /// such as memory that a 2D accelerator can read.
    pub fn new_from_alloc(alloc: Alloc) -> Self {
        Self { alloc: Some(alloc), ..Self::default() }
    }

    /// Sets how many bytes the prepared images may take.
    /// When the next image doesn't fit, the cache drops the images used longest ago.
    /// Images larger than this aren't prepared, so 0 turns preparing off.
    pub fn set_max_bytes(&mut self, max_bytes: usize) {
        self.max_bytes = max_bytes;
        self.drop_until_fits(0);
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

    /// Returns the texture that draws the prepared image of `texture`, preparing it the first time.
    pub(crate) fn get(&mut self, texture: &DrawTextureArgs) -> Option<DrawTextureArgs> {
        let source = texture.data.as_static()?;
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
            let bytes = texture.dst_width * texture.dst_height * source.pixel_format.bpp();
            if bytes > self.max_bytes {
                return None;
            }
            #[cfg(feature = "tracing")]
            let _span = tracing::info_span!(
                "prepare_texture",
                w = texture.dst_width,
                h = texture.dst_height
            )
            .entered();
            let prepared = prepare(texture, self.alloc)?;
            self.drop_until_fits(bytes);
            self.bytes += bytes;
            self.textures
                .insert(key, Entry { texture: prepared.clone(), bytes, last_used: self.clock });
            prepared
        };
        Some(DrawTextureArgs {
            data: TextureDataContainer::Shared {
                buffer: prepared,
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::PhysicalLength;
    use crate::target_pixel_buffer::TextureData;
    use i_slint_core::graphics::{IntSize, Rgb8Pixel};

    /// A 5×3 RGB image whose texels all differ.
    static SOURCE: [u8; 45] = {
        let mut data = [0; 45];
        let mut i = 0;
        while i < 45 {
            data[i] = i as u8 * 5 + 1;
            i += 1;
        }
        data
    };

    /// The prepared copy draws the same pixels as `draw_texture_line` does from the source.
    #[test]
    fn matches_draw_texture_line() {
        let source = TextureData::new(&SOURCE, TexturePixelFormat::Rgb, 15, IntSize::new(5, 3));
        for rotation in [
            RenderingRotation::NoRotation,
            RenderingRotation::Rotate90,
            RenderingRotation::Rotate180,
            RenderingRotation::Rotate270,
        ] {
            for (width, height) in [(5, 3), (3, 5), (7, 4), (2, 2), (11, 9), (1, 1)] {
                let texture = DrawTextureArgs {
                    data: TextureDataContainer::Static(source.clone()),
                    colorize: None,
                    alpha: u8::MAX,
                    dst_x: 0,
                    dst_y: 0,
                    dst_width: width,
                    dst_height: height,
                    rotation,
                    tiling: None,
                };
                let Some(SharedBufferData::Pixels { buffer, .. }) = prepare(&texture, None) else {
                    panic!("no prepared copy");
                };
                let geometry =
                    PhysicalRect::from_size(PhysicalSize::new(width as i16, height as i16));
                let (sampler, _) =
                    crate::Texture::from_target_texture(&texture, &geometry).unwrap();
                for y in 0..height {
                    let mut expected = alloc::vec![Rgb8Pixel::default(); width];
                    crate::draw_functions::draw_texture_line(
                        &geometry,
                        PhysicalLength::new(y as i16),
                        &sampler,
                        &mut expected,
                        0,
                        0,
                    );
                    let expected: alloc::vec::Vec<u8> =
                        expected.iter().flat_map(|p| [p.r, p.g, p.b]).collect();
                    assert_eq!(
                        &buffer.as_slice()[y * width * 3..][..width * 3],
                        expected.as_slice(),
                        "{rotation:?} {width}×{height}, line {y}"
                    );
                }
            }
        }
    }
}
