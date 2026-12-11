// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

/*!
The cache of what's parsed or decoded from images, shared by everything on a thread.

Entries are keyed by where the image's data is and by the type of what's made from it,
so renderers can keep what they make from an image next to its parsed document.
*/

use super::{ImageCacheKey, SharedImageBuffer};
use alloc::rc::Rc;
use core::any::{Any, TypeId};
use std::collections::HashMap;

/// Bytes of entries that the cache keeps.
const BUDGET: usize = 5 * 1024 * 1024;

struct Entry {
    data: Rc<dyn Any>,
    weight: usize,
    last_use: u64,
}

#[derive(Default)]
struct ImageCache {
    entries: HashMap<(ImageCacheKey, TypeId), Entry>,
    total_weight: usize,
    clock: u64,
}

impl ImageCache {
    fn trim(&mut self) {
        while self.total_weight > BUDGET {
            let Some(oldest) = self
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.last_use)
                .map(|(key, _)| key.clone())
            else {
                break;
            };
            let entry = self.entries.remove(&oldest).unwrap();
            self.total_weight -= entry.weight;
        }
    }
}

crate::thread_local!(static IMAGE_CACHE: core::cell::RefCell<ImageCache> = Default::default());

/// Returns the `T` made from the image at `key`,
/// or makes it with `create`, which returns it with its size in bytes.
///
/// The cache keeps the most recently used entries within a budget.
/// Beyond the budget on its own, the result isn't cached.
pub fn cached<T: 'static>(
    key: &ImageCacheKey,
    create: impl FnOnce() -> Option<(T, usize)>,
) -> Option<Rc<T>> {
    let cache_key = (key.clone(), TypeId::of::<T>());
    let cached = IMAGE_CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        cache.clock += 1;
        let clock = cache.clock;
        let entry = cache.entries.get_mut(&cache_key)?;
        entry.last_use = clock;
        entry.data.clone().downcast::<T>().ok()
    });
    if cached.is_some() {
        return cached;
    }
    // `create` may use the cache for other entries, so the cache isn't borrowed while it runs.
    let (data, weight) = create()?;
    let data = Rc::new(data);
    let weight = weight.max(core::mem::size_of::<Entry>());
    if weight <= BUDGET {
        IMAGE_CACHE.with(|cache| {
            let mut cache = cache.borrow_mut();
            cache.clock += 1;
            let last_use = cache.clock;
            cache.total_weight += weight;
            if let Some(old) =
                cache.entries.insert(cache_key, Entry { data: data.clone(), weight, last_use })
            {
                cache.total_weight -= old.weight;
            }
            cache.trim();
        });
    }
    Some(data)
}

/// Returns the size of the pixels of `buffer` in bytes.
pub fn buffer_weight(buffer: &SharedImageBuffer) -> usize {
    match buffer {
        SharedImageBuffer::RGB8(pixels) => pixels.as_bytes().len(),
        SharedImageBuffer::RGBA8(pixels) => pixels.as_bytes().len(),
        SharedImageBuffer::RGBA8Premultiplied(pixels) => pixels.as_bytes().len(),
        #[cfg(feature = "image-pixel-format-rgb565")]
        SharedImageBuffer::RGB565(pixels) => pixels.as_bytes().len(),
        #[cfg(feature = "image-pixel-format-gray8")]
        SharedImageBuffer::Gray8(pixels) => pixels.as_bytes().len(),
    }
}

/// Returns the parsed document of `key`, or makes it with `parse`.
#[cfg(feature = "svg")]
pub(super) fn cached_svg(
    key: &ImageCacheKey,
    parse: impl FnOnce() -> Option<super::ParsedSVG>,
) -> Option<Rc<super::ParsedSVG>> {
    cached(key, || {
        let svg = parse()?;
        let weight = svg.weight_in_bytes();
        Some((svg, weight))
    })
}

/// Returns the parsed document of `image`, if it's an SVG.
#[cfg(feature = "svg")]
pub fn parsed_svg(image: &super::EncodedImage) -> Option<Rc<super::ParsedSVG>> {
    cached_svg(image.source(), || image.parse_svg())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(n: usize) -> ImageCacheKey {
        static DATA: [u8; 8] = [0; 8];
        ImageCacheKey::EmbeddedData(by_address::ByAddress((&DATA[n..n + 1]).into()))
    }

    fn is_cached(n: usize) -> bool {
        IMAGE_CACHE
            .with(|cache| cache.borrow().entries.contains_key(&(key(n), TypeId::of::<u32>())))
    }

    #[test]
    fn shares_and_evicts_beyond_budget() {
        let third = BUDGET / 3 + 1;
        let first = cached(&key(1), || Some((1u32, third))).unwrap();
        cached(&key(2), || Some((2u32, third))).unwrap();
        assert!(Rc::ptr_eq(&first, &cached(&key(1), || None::<(u32, _)>).unwrap()));
        cached(&key(3), || Some((3u32, third))).unwrap();
        assert!(is_cached(1) && !is_cached(2) && is_cached(3));
        cached(&key(4), || Some((4u32, BUDGET + 1))).unwrap();
        assert!(is_cached(1) && is_cached(3) && !is_cached(4));
    }

    #[cfg(feature = "image-decoders")]
    #[test]
    fn test_path_cache_invalidation() {
        use crate::graphics::Rgba8Pixel;
        let temp_dir = tempfile::tempdir().unwrap();

        let test_path = [temp_dir.path(), std::path::Path::new("testfile.png")]
            .iter()
            .collect::<std::path::PathBuf>();

        let red_image = image::RgbImage::from_pixel(10, 10, image::Rgb([255, 0, 0]));
        red_image.save(&test_path).unwrap();
        let red_slint_image = crate::graphics::Image::load_from_path(&test_path).unwrap();
        let buffer = red_slint_image.to_rgba8().unwrap();
        assert!(
            buffer
                .as_slice()
                .iter()
                .all(|pixel| *pixel == Rgba8Pixel { r: 255, g: 0, b: 0, a: 255 })
        );

        let green_image = image::RgbImage::from_pixel(10, 10, image::Rgb([0, 255, 0]));

        green_image.save(&test_path).unwrap();

        let mod_time = std::fs::metadata(&test_path).unwrap().modified().unwrap();
        std::fs::File::options()
            .write(true)
            .open(&test_path)
            .unwrap()
            .set_modified(mod_time.checked_add(std::time::Duration::from_millis(10)).unwrap())
            .unwrap();

        let green_slint_image = crate::graphics::Image::load_from_path(&test_path).unwrap();
        let buffer = green_slint_image.to_rgba8().unwrap();
        assert!(
            buffer
                .as_slice()
                .iter()
                .all(|pixel| *pixel == Rgba8Pixel { r: 0, g: 255, b: 0, a: 255 })
        );
    }

    #[cfg(feature = "image-decoders")]
    #[test]
    fn loaded_file_can_be_deleted() {
        let temp_dir = tempfile::tempdir().unwrap();
        let path = temp_dir.path().join("deleted.png");
        image::RgbImage::new(10, 7).save(&path).unwrap();
        let image = crate::graphics::Image::load_from_path(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        let size = Some(crate::graphics::IntSize::new(10, 7));
        assert_eq!(image.to_rgba8().map(|pixels| pixels.size()), size);
        assert_eq!(image.0.render_to_premultiplied_buffer(None).map(|buffer| buffer.size()), size);
    }

    #[cfg(feature = "image-decoders")]
    #[test]
    fn truncated_file_has_a_size_but_no_pixels() {
        let temp_dir = tempfile::tempdir().unwrap();
        let path = temp_dir.path().join("truncated.png");
        image::RgbImage::from_fn(64, 64, |x, y| image::Rgb([x as u8, y as u8, 0]))
            .save(&path)
            .unwrap();
        let data = std::fs::read(&path).unwrap();
        std::fs::write(&path, &data[..data.len() / 2]).unwrap();

        let image = crate::graphics::Image::load_from_path(&path).unwrap();
        assert_eq!(image.size(), crate::graphics::IntSize::new(64, 64));
        assert!(image.to_rgba8().is_none());
    }
}
