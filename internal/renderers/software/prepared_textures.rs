// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

//! Copies of embedded images at their destination size, unrotated, in RAM,
//! for a [`TargetPixelBuffer`](super::target_pixel_buffer::TargetPixelBuffer) to draw.

use super::draw_functions;
use super::scene::SharedBufferData;
use super::target_pixel::PremultipliedRgbaColor;
use super::target_pixel_buffer::{DrawTextureArgs, TextureDataContainer, TexturePixelFormat};
use super::{PhysicalLength, PhysicalRect, PhysicalSize, RenderingRotation, Texture};
use alloc::collections::BTreeMap;
use alloc::vec;
use i_slint_common::pre_rendered::unpremultiply;
use i_slint_core::Color;
use i_slint_core::graphics::SharedPixelBuffer;

/// Returns `size` bytes that `free` releases.
pub type Alloc = extern "C" fn(size: usize) -> *mut u8;

/// Writes `color` into `pixel`, in the format that the function was picked for.
type WritePixel = fn(&PremultipliedRgbaColor, &mut [u8]);

/// Returns the format that `texture` is prepared in, and how to write its pixels,
/// or `None` for a `pixel_format` that can't be prepared.
fn prepared_format(
    texture: &DrawTextureArgs,
    pixel_format: TexturePixelFormat,
) -> Option<(TexturePixelFormat, WritePixel)> {
    fn rgba(c: &PremultipliedRgbaColor) -> [u8; 4] {
        [c.red, c.green, c.blue, c.alpha]
    }
    let format = match texture.colorize {
        Some(_) => TexturePixelFormat::AlphaMap,
        None => pixel_format,
    };
    let write: WritePixel = match format {
        TexturePixelFormat::AlphaMap => |c, pixel| pixel[0] = c.alpha,
        TexturePixelFormat::RgbaPremultiplied => |c, pixel| pixel.copy_from_slice(&rgba(c)),
        TexturePixelFormat::Rgba => |c, pixel| pixel.copy_from_slice(&unpremultiply(rgba(c))),
        TexturePixelFormat::Bgra => |c, pixel| {
            let [r, g, b, a] = unpremultiply(rgba(c));
            pixel.copy_from_slice(&[b, g, r, a]);
        },
        _ => return None,
    };
    Some((format, write))
}

/// Prepares the image of `texture` as `format`, with `write`, in memory from `alloc` if any.
/// Returns `None` for textures that aren't embedded images, or that are tiled.
fn prepare(
    texture: &DrawTextureArgs,
    format: TexturePixelFormat,
    write: WritePixel,
    alloc: Option<Alloc>,
) -> Option<SharedBufferData> {
    let source = texture.data.as_static().filter(|_| texture.tiling.is_none())?;
    let (width, height) = (texture.dst_width, texture.dst_height);
    let size = PhysicalSize::new(i16::try_from(width).ok()?, i16::try_from(height).ok()?);
    let sampled = DrawTextureArgs {
        data: TextureDataContainer::Static(source.clone()),
        // Sampled as coverage, so that the colorize color stays in the texture.
        colorize: texture.colorize.map(|_| Color::from_rgb_u8(255, 255, 255)),
        alpha: u8::MAX,
        dst_x: 0,
        dst_y: 0,
        dst_width: width,
        dst_height: height,
        rotation: texture.rotation,
        tiling: None,
    };
    let geometry = PhysicalRect::from_size(size);
    let (sampler, _) = Texture::from_target_texture(&sampled, &geometry)?;
    let bpp = format.bpp();
    let (line_bytes, lines) = ((width * bpp) as u32, height as u32);
    let mut buffer = match alloc {
        Some(alloc) => {
            SharedPixelBuffer::<u8>::new_using(line_bytes, lines, |layout| alloc(layout.size()))
        }
        None => SharedPixelBuffer::new(line_bytes, lines),
    };
    let mut row = vec![PremultipliedRgbaColor::default(); width];
    for (line, out) in buffer.make_mut_slice().chunks_exact_mut(width * bpp).enumerate() {
        row.fill(PremultipliedRgbaColor::default());
        draw_functions::draw_texture_line(
            &geometry,
            PhysicalLength::new(line as i16),
            &sampler,
            &mut row,
            0,
            0,
        );
        for (pixel, color) in out.chunks_exact_mut(bpp).zip(&row) {
            write(color, pixel);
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
    colorized: bool,
}

/// Images prepared for a [`TargetPixelBuffer`](super::target_pixel_buffer::TargetPixelBuffer),
/// kept from frame to frame by the thread that rasterizes.
pub struct PreparedTextures {
    textures: BTreeMap<Key, Entry>,
    bytes: usize,
    max_bytes: usize,
    pixel_format: TexturePixelFormat,
    alloc: Option<Alloc>,
    /// Counts the lookups, to tell which image was used last.
    clock: u64,
}

impl Default for PreparedTextures {
    fn default() -> Self {
        Self {
            textures: BTreeMap::new(),
            bytes: 0,
            max_bytes: 0,
            pixel_format: TexturePixelFormat::Rgba,
            alloc: None,
            clock: 0,
        }
    }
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

    /// Sets how many bytes the prepared images may take.
    /// When the next image doesn't fit, the cache drops the images used longest ago.
    /// Images larger than this aren't prepared, so 0 turns preparing off.
    pub fn set_max_bytes(&mut self, max_bytes: usize) {
        self.max_bytes = max_bytes;
        self.drop_until_fits(0);
    }

    /// Sets the format of the prepared images: `Rgba` (the default), `RgbaPremultiplied`, or `Bgra`.
    /// Colorized images are prepared as alpha maps, and other formats prepare no images.
    pub fn set_pixel_format(&mut self, pixel_format: TexturePixelFormat) {
        if self.pixel_format != pixel_format {
            self.pixel_format = pixel_format;
            self.textures.clear();
            self.bytes = 0;
        }
    }

    /// Sets where the next prepared images go, such as memory that a 2D accelerator can read.
    /// Without it, they go to the global allocator.
    pub fn set_alloc(&mut self, alloc: Alloc) {
        self.alloc = Some(alloc);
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
            colorized: texture.colorize.is_some(),
        };
        self.clock += 1;
        let prepared = if let Some(entry) = self.textures.get_mut(&key) {
            entry.last_used = self.clock;
            entry.texture.clone()
        } else {
            let (format, write) = prepared_format(texture, self.pixel_format)?;
            let bytes = texture.dst_width * texture.dst_height * format.bpp();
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
            let prepared = prepare(texture, format, write, self.alloc)?;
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
