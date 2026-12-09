// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

//! Cursor images for a [`super::CursorPlane`].

use i_slint_core::api::PhysicalSize;
use i_slint_core::graphics::euclid::Point2D;
use i_slint_core::graphics::{Image, SharedImageBuffer};
use i_slint_core::lengths::PhysicalPx;
use image::imageops;

use crate::display::RenderingRotation;

/// A cursor image as the screen shows it.
#[derive(Debug, PartialEq)]
pub struct CursorImage {
    /// Premultiplied ARGB8888, row by row.
    pub pixels: Vec<u32>,
    pub size: (u32, u32),
    /// The hotspot, from the top-left corner.
    pub hotspot: Point2D<f32, PhysicalPx>,
}

impl CursorImage {
    /// `image` with the hotspot at `hotspot` in image pixels, at `scale_factor`,
    /// rotated for the screen, or `None` where it has no pixels.
    pub fn new(
        image: &Image,
        hotspot: (i32, i32),
        scale_factor: f32,
        rotation: RenderingRotation,
    ) -> Option<Self> {
        let source_size = image.size();
        let size = PhysicalSize::new(
            (source_size.width as f32 * scale_factor).round() as u32,
            (source_size.height as f32 * scale_factor).round() as u32,
        );
        if size.width == 0 || size.height == 0 {
            return None;
        }
        let inner: &i_slint_core::ImageInner = image.into();
        let buffer = inner.render_to_buffer(Some((size.width, size.height).into()))?;
        let window_image = premultiplied_rgba(&buffer)?;
        let window_image = imageops::resize(
            &window_image,
            size.width,
            size.height,
            imageops::FilterType::Triangle,
        );
        let screen_image = match rotation {
            RenderingRotation::NoRotation => window_image,
            RenderingRotation::Rotate90 => imageops::rotate90(&window_image),
            RenderingRotation::Rotate180 => imageops::rotate180(&window_image),
            RenderingRotation::Rotate270 => imageops::rotate270(&window_image),
        };

        let hotspot = Point2D::new(
            i_slint_core::cursor::scaled_hotspot(hotspot.0, source_size.width, size.width) as f32,
            i_slint_core::cursor::scaled_hotspot(hotspot.1, source_size.height, size.height) as f32,
        );
        let screen_size = rotation.screen_size_to_rotated_window_size(size);
        Some(Self {
            pixels: screen_image
                .pixels()
                .map(|&image::Rgba([r, g, b, a])| u32::from_be_bytes([a, r, g, b]))
                .collect(),
            size: (screen_size.width, screen_size.height),
            hotspot: rotation.window_to_screen(screen_size).transform_point(hotspot),
        })
    }
}

/// `buffer` with premultiplied alpha, which [`imageops::resize`] expects.
fn premultiplied_rgba(buffer: &SharedImageBuffer) -> Option<image::RgbaImage> {
    let premultiply = |channel: u8, alpha: u8| ((channel as u32 * alpha as u32 + 127) / 255) as u8;
    let pixels: Vec<u8> = match buffer {
        SharedImageBuffer::RGB8(buffer) => {
            buffer.as_slice().iter().flat_map(|p| [p.r, p.g, p.b, 255]).collect()
        }
        SharedImageBuffer::RGBA8(buffer) => buffer
            .as_slice()
            .iter()
            .flat_map(|p| {
                [premultiply(p.r, p.a), premultiply(p.g, p.a), premultiply(p.b, p.a), p.a]
            })
            .collect(),
        SharedImageBuffer::RGBA8Premultiplied(buffer) => {
            buffer.as_slice().iter().flat_map(|p| [p.r, p.g, p.b, p.a]).collect()
        }
        _ => return None,
    };
    image::RgbaImage::from_raw(buffer.width(), buffer.height(), pixels)
}

#[cfg(test)]
mod tests {
    use super::*;
    use i_slint_core::graphics::{Rgba8Pixel, SharedPixelBuffer};

    /// A 2x3 image whose pixels' red channels count from 1, row by row.
    fn image() -> Image {
        let mut buffer = SharedPixelBuffer::<Rgba8Pixel>::new(2, 3);
        for (index, pixel) in buffer.make_mut_slice().iter_mut().enumerate() {
            *pixel = Rgba8Pixel { r: index as u8 + 1, g: 0, b: 0, a: 255 };
        }
        Image::from_rgba8(buffer)
    }

    fn reds(cursor: &CursorImage) -> Vec<u32> {
        cursor.pixels.iter().map(|pixel| (pixel >> 16) & 0xff).collect()
    }

    #[test]
    fn keeps_the_image_without_rotation() {
        let cursor = CursorImage::new(&image(), (1, 2), 1., RenderingRotation::NoRotation).unwrap();
        assert_eq!(cursor.size, (2, 3));
        assert_eq!(reds(&cursor), [1, 2, 3, 4, 5, 6]);
        assert_eq!(cursor.hotspot, Point2D::new(1., 2.));
        assert_eq!(cursor.pixels[0], 0xff01_0000);
    }

    #[test]
    fn rotates_the_image_and_its_hotspot_with_the_screen() {
        // The window's top-left pixel goes to the screen's top-right corner.
        let cursor = CursorImage::new(&image(), (0, 0), 1., RenderingRotation::Rotate90).unwrap();
        assert_eq!(cursor.size, (3, 2));
        assert_eq!(reds(&cursor), [5, 3, 1, 6, 4, 2]);
        assert_eq!(cursor.hotspot, Point2D::new(3., 0.));

        let cursor = CursorImage::new(&image(), (0, 0), 1., RenderingRotation::Rotate180).unwrap();
        assert_eq!(reds(&cursor), [6, 5, 4, 3, 2, 1]);
        assert_eq!(cursor.hotspot, Point2D::new(2., 3.));

        let cursor = CursorImage::new(&image(), (0, 0), 1., RenderingRotation::Rotate270).unwrap();
        assert_eq!(reds(&cursor), [2, 4, 6, 1, 3, 5]);
        assert_eq!(cursor.hotspot, Point2D::new(0., 2.));
    }

    #[test]
    fn scales_the_image_and_its_hotspot() {
        let cursor = CursorImage::new(&image(), (1, 2), 2., RenderingRotation::NoRotation).unwrap();
        assert_eq!(cursor.size, (4, 6));
        assert_eq!(cursor.hotspot, Point2D::new(2., 4.));
    }

    #[test]
    fn scales_the_image_with_bilinear_filtering() {
        // Transparent next to opaque red: the premultiplied blend has no dark fringe.
        let mut buffer = SharedPixelBuffer::<Rgba8Pixel>::new(2, 1);
        buffer.make_mut_slice()[1] = Rgba8Pixel { r: 255, g: 0, b: 0, a: 255 };
        let image = Image::from_rgba8(buffer);
        let cursor = CursorImage::new(&image, (0, 0), 2., RenderingRotation::NoRotation).unwrap();
        assert_eq!(cursor.size, (4, 2));
        assert_eq!(&cursor.pixels[..4], [0, 0x4040_0000, 0xbfbf_0000, 0xffff_0000]);
        assert_eq!(cursor.pixels[..4], cursor.pixels[4..]);

        // Halving averages the two pixels.
        let cursor = CursorImage::new(&image, (0, 0), 0.5, RenderingRotation::NoRotation).unwrap();
        assert_eq!(cursor.pixels, [0x8080_0000]);
    }

    #[test]
    fn premultiplied_colors() {
        let mut buffer = SharedPixelBuffer::<Rgba8Pixel>::new(1, 1);
        buffer.make_mut_slice()[0] = Rgba8Pixel { r: 255, g: 128, b: 0, a: 128 };
        let image = Image::from_rgba8(buffer);
        let cursor = CursorImage::new(&image, (0, 0), 1., RenderingRotation::NoRotation).unwrap();
        assert_eq!(cursor.pixels, [0x8080_4000]);
    }
}
