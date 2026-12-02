// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

//! Copies of embedded images at their destination size, unrotated, in RAM,
//! for a [`TargetPixelBuffer`](super::target_pixel_buffer::TargetPixelBuffer) to draw.

use super::draw_functions;
use super::fonts::GlyphAlphaMap;
use super::scene::SharedBufferData;
use super::target_pixel::PremultipliedRgbaColor;
use super::target_pixel_buffer::{DrawTextureArgs, TextureDataContainer, TexturePixelFormat};
use super::{PhysicalLength, PhysicalRect, PhysicalSize, RenderingRotation, Texture};
use alloc::collections::BTreeMap;
use alloc::vec;
use i_slint_common::pre_rendered::unpremultiply;
use i_slint_core::Color;
use i_slint_core::graphics::{SharedImageBuffer, SharedPixelBuffer};

/// Returns `size` bytes that `free` releases.
pub type Alloc = extern "C" fn(size: usize) -> *mut u8;

/// Returns the pixels that `sampler` draws in `geometry`, each converted by `convert`,
/// in memory from `alloc`, or from the heap without one.
fn render<P: Clone + Default>(
    sampler: &Texture<'_>,
    geometry: &PhysicalRect,
    alloc: Option<Alloc>,
    convert: impl Fn(&PremultipliedRgbaColor) -> P,
) -> SharedPixelBuffer<P> {
    let (width, height) = (geometry.width() as u32, geometry.height() as u32);
    let mut buffer = match alloc {
        Some(alloc) => SharedPixelBuffer::new_using(width, height, |layout| alloc(layout.size())),
        None => SharedPixelBuffer::new(width, height),
    };
    let mut row = vec![PremultipliedRgbaColor::default(); width as usize];
    for (line, out) in buffer.make_mut_slice().chunks_exact_mut(width as usize).enumerate() {
        row.fill(PremultipliedRgbaColor::default());
        draw_functions::draw_texture_line(
            geometry,
            PhysicalLength::new(line as i16),
            sampler,
            &mut row,
            0,
            0,
        );
        for (pixel, color) in out.iter_mut().zip(&row) {
            *pixel = convert(color);
        }
    }
    buffer
}

/// Prepares the image of `texture` in `pixel_format`, or as an alpha map when it's colorized,
/// in memory from `alloc`.
/// Returns `None` for textures that aren't embedded images, that are tiled,
/// or for a `pixel_format` that can't be prepared.
fn prepare(
    texture: &DrawTextureArgs,
    pixel_format: TexturePixelFormat,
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
    let rgba = |c: &PremultipliedRgbaColor| [c.red, c.green, c.blue, c.alpha];
    let image = match (texture.colorize, pixel_format) {
        (Some(_), _) => {
            return Some(SharedBufferData::AlphaMap {
                data: GlyphAlphaMap::Prepared(render(&sampler, &geometry, alloc, |c| c.alpha)),
                width: size.width as u16,
                sdf: false,
            });
        }
        (None, TexturePixelFormat::RgbaPremultiplied) => {
            SharedImageBuffer::RGBA8Premultiplied(render(&sampler, &geometry, alloc, |c| {
                rgba(c).into()
            }))
        }
        (None, TexturePixelFormat::Rgba) => {
            SharedImageBuffer::RGBA8(render(&sampler, &geometry, alloc, |c| {
                unpremultiply(rgba(c)).into()
            }))
        }
        #[cfg(feature = "image-pixel-format-bgra8")]
        (None, TexturePixelFormat::Bgra) => {
            SharedImageBuffer::BGRA8(render(&sampler, &geometry, alloc, |c| {
                let [r, g, b, a] = unpremultiply(rgba(c));
                i_slint_core::graphics::Bgra8Pixel { b, g, r, a }
            }))
        }
        _ => return None,
    };
    Some(SharedBufferData::SharedImage(image))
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

    /// Sets the format of the prepared images: `Rgba` (the default), `RgbaPremultiplied`,
    /// or `Bgra` with the `image-pixel-format-bgra8` feature.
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
            let bytes = texture.dst_width * texture.dst_height * if key.colorized { 1 } else { 4 };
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
            let prepared = prepare(texture, self.pixel_format, self.alloc)?;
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
