// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

/*!
Caches of what's loaded, parsed, or decoded from images.

[`Image`](super::Image) values only say where their encoded data is.
An [`ImageCache`] keeps what's made from that data, by key.
Each kind of renderer keeps what it draws in a [`RendererImageCache`], shared by its windows.
The cache of a [`SlintContext`] keeps values of any type, see [`cached`].
*/

use super::{ImageCacheKey, SharedImageBuffer};
use crate::SlintContext;
use crate::api::PhysicalSize;
use alloc::rc::Rc;
use core::any::{Any, TypeId};
use core::cell::{Cell, RefCell};
use core::hash::{Hash, Hasher};
use std::collections::HashMap;

/// How many windows' worth of pixels a cache keeps of what nothing shows,
/// so that an image shown again isn't loaded again.
const UNUSED_WINDOWS: usize = 2;

crate::thread_local!(
    /// Counts the uses of the caches, to order them and to tell a window's drawings apart.
    static CLOCK: Cell<u64> = const { Cell::new(0) }
);

fn tick() -> u64 {
    CLOCK.with(|clock| {
        clock.set(clock.get() + 1);
        clock.get()
    })
}

/// When a window was last drawn, for the caches that are trimmed after its drawings.
#[derive(Default)]
pub struct WindowClock(Cell<u64>);

/// How many bytes of images that nothing holds a cache keeps:
/// what `SLINT_IMAGE_CACHE_SIZE` sets, or `UNUSED_WINDOWS` times the pixels of the largest
/// window drawn.
pub struct UnusedBudget {
    fixed: Option<usize>,
    /// The size of the pixels of the largest window drawn, in bytes.
    largest_window: usize,
}

impl Default for UnusedBudget {
    fn default() -> Self {
        Self::with_size(size_from_env())
    }
}

impl UnusedBudget {
    /// Makes a budget of `size` bytes, or one that follows the windows drawn.
    fn with_size(size: Option<usize>) -> Self {
        Self { fixed: size, largest_window: 0 }
    }

    /// Notes that a window of `window_size` was drawn.
    pub fn window_drawn(&mut self, window_size: PhysicalSize) {
        let window = window_size.width as usize * window_size.height as usize * 4;
        self.largest_window = self.largest_window.max(window);
    }

    /// Returns the budget in bytes, or `None` to keep everything until a window is drawn.
    fn get(&self) -> Option<usize> {
        self.fixed.or((self.largest_window > 0).then(|| self.largest_window * UNUSED_WINDOWS))
    }

    /// Returns whether entries weighing `total` bytes in all fit in the budget.
    pub fn fits(&self, total: usize) -> bool {
        self.get().is_none_or(|budget| total <= budget)
    }

    /// Takes the `(last_use, weight)` of the entries that nothing holds, and returns the
    /// `last_use` at and below which they're dropped so that the most recently used fit
    /// in the budget, or `None` if they all fit.
    pub fn cutoff(&self, unused: impl Iterator<Item = (u64, usize)>) -> Option<u64> {
        let budget = self.get()?;
        let mut unused: alloc::vec::Vec<_> = unused.collect();
        let mut remaining: usize = unused.iter().map(|(_, weight)| weight).sum();
        if remaining <= budget {
            return None;
        }
        unused.sort_unstable_by_key(|(last_use, _)| *last_use);
        unused.into_iter().find_map(|(last_use, weight)| {
            remaining -= weight;
            (remaining <= budget).then_some(last_use)
        })
    }
}

/// Returns the size in bytes that `SLINT_IMAGE_CACHE_SIZE` sets in MB.
fn size_from_env() -> Option<usize> {
    let value = std::env::var("SLINT_IMAGE_CACHE_SIZE").ok()?;
    match value.trim().parse::<usize>() {
        Ok(megabytes) => Some(megabytes.saturating_mul(1024 * 1024)),
        Err(_) => {
            crate::debug_log!("Ignoring SLINT_IMAGE_CACHE_SIZE={value}: expected a size in MB");
            None
        }
    }
}

struct Entry<V: ?Sized> {
    /// `None` if making it failed, so that it isn't tried again on every use.
    data: Option<Rc<V>>,
    weight: usize,
    last_use: u64,
}

struct Entries<K, V: ?Sized> {
    entries: HashMap<K, Entry<V>>,
    total_weight: usize,
    budget: UnusedBudget,
}

impl<K: Hash + Eq, V: ?Sized> Entries<K, V> {
    fn insert(&mut self, key: K, entry: Entry<V>) {
        self.total_weight += entry.weight;
        if let Some(old) = self.entries.insert(key, entry) {
            self.total_weight -= old.weight;
        }
    }

    /// Drops the least recently used entries that nothing holds and that weren't used after
    /// `kept_since`, beyond the budget.
    fn trim(&mut self, kept_since: u64) {
        if self.budget.fits(self.total_weight) {
            return;
        }
        let is_unused = |entry: &Entry<V>| {
            entry.data.as_ref().is_none_or(|data| Rc::strong_count(data) == 1)
                && entry.last_use <= kept_since
        };
        let unused =
            self.entries.values().filter(|entry| is_unused(entry)).map(|e| (e.last_use, e.weight));
        let Some(cutoff) = self.budget.cutoff(unused) else { return };
        let total_weight = &mut self.total_weight;
        self.entries.retain(|_, entry| {
            let dropped = is_unused(entry) && entry.last_use <= cutoff;
            if dropped {
                *total_weight -= entry.weight;
            }
            !dropped
        });
    }
}

/// What's made from images, of type `V`, by key.
///
/// An entry is shared for as long as anything holds it.
/// Afterwards, the cache keeps the most recently used entries within a budget.
/// A failure to make an entry is cached too.
pub struct ImageCache<K, V: ?Sized>(RefCell<Entries<K, V>>);

impl<K, V: ?Sized> Default for ImageCache<K, V> {
    fn default() -> Self {
        Self::with_budget(UnusedBudget::default())
    }
}

impl<K, V: ?Sized> ImageCache<K, V> {
    fn with_budget(budget: UnusedBudget) -> Self {
        Self(RefCell::new(Entries { entries: HashMap::new(), total_weight: 0, budget }))
    }
}

impl<K: Hash + Eq, V: ?Sized> ImageCache<K, V> {
    /// Returns the entry of `key`, or makes it with `create`,
    /// which returns it with its size in bytes.
    pub fn get_or_create(
        &self,
        key: K,
        create: impl FnOnce() -> Option<(V, usize)>,
    ) -> Option<Rc<V>>
    where
        V: Sized,
    {
        self.get_or_insert(key, || create().map(|(data, weight)| (Rc::new(data), weight)))
    }

    fn get_or_insert(
        &self,
        key: K,
        create: impl FnOnce() -> Option<(Rc<V>, usize)>,
    ) -> Option<Rc<V>> {
        let cached = self.0.borrow_mut().entries.get_mut(&key).map(|entry| {
            entry.last_use = tick();
            entry.data.clone()
        });
        if let Some(cached) = cached {
            return cached;
        }
        // `create` may use the cache for other entries, so the cache isn't borrowed while it runs.
        let (data, weight) = match create() {
            Some((data, weight)) => (Some(data), weight),
            None => (None, core::mem::size_of::<Entry<V>>()),
        };
        self.0.borrow_mut().insert(key, Entry { data: data.clone(), weight, last_use: tick() });
        data
    }

    /// Drops the least recently used entries that nothing holds, beyond the budget.
    /// It runs after a window of `window_size` is drawn, since that's when renderers release
    /// images. The largest window sets the budget.
    /// What was used since the window's previous drawing is kept,
    /// since the window may draw it again without holding it.
    pub fn trim_after_drawing(&self, window_size: PhysicalSize, clock: &WindowClock) {
        self.trim(window_size, clock.0.replace(tick()));
    }

    fn trim(&self, window_size: PhysicalSize, kept_since: u64) {
        let mut entries = self.0.borrow_mut();
        entries.budget.window_drawn(window_size);
        entries.trim(kept_since);
    }
}

/// The parsed SVG documents that a renderer rasterizes.
///
/// A document is parsed when it's first drawn. Whoever shows the image holds the document,
/// so that the cache keeps it, and another size is rasterized without parsing it again.
#[derive(Default)]
pub struct SvgCache(#[cfg(feature = "svg")] ImageCache<ImageCacheKey, super::ParsedSVG>);

/// The parsed document of an SVG image, held for an [`SvgCache`] to keep it.
/// It's empty for another image.
#[derive(Clone, Default)]
pub struct SvgDocument {
    #[cfg(feature = "svg")]
    _document: Option<Rc<super::ParsedSVG>>,
}

impl SvgCache {
    /// Returns the parsed document of `image`, if it's an SVG.
    #[cfg(feature = "svg")]
    pub fn get(&self, image: &super::EncodedImage) -> Option<Rc<super::ParsedSVG>> {
        if image.kind() != super::EncodedImageKind::Svg {
            return None;
        }
        self.0.get_or_create(image.source().clone(), || {
            let svg = image.parse_svg()?;
            let weight = svg.weight_in_bytes();
            Some((svg, weight))
        })
    }

    /// Returns the document of `image` to hold while it's shown.
    pub fn document(&self, image: &super::ImageInner) -> SvgDocument {
        match image {
            #[cfg(feature = "svg")]
            super::ImageInner::Encoded(encoded) => SvgDocument { _document: self.get(encoded) },
            super::ImageInner::NineSlice(nine) => self.document(&nine.0),
            _ => SvgDocument::default(),
        }
    }

    /// Like [`ImageInner::render_to_buffer`](super::ImageInner::render_to_buffer),
    /// with an SVG rasterized from its document in the cache.
    pub fn render_to_buffer(
        &self,
        image: &super::ImageInner,
        target_size_for_scalable_source: Option<euclid::Size2D<u32, crate::lengths::PhysicalPx>>,
        context: Option<&SlintContext>,
    ) -> Option<SharedImageBuffer> {
        match image {
            #[cfg(feature = "svg")]
            super::ImageInner::Encoded(encoded) if image.is_svg() => {
                self.get(encoded)?.render_to_buffer(target_size_for_scalable_source)
            }
            super::ImageInner::NineSlice(nine) => self.render_to_buffer(&nine.0, None, context),
            _ => image.render_to_buffer(target_size_for_scalable_source, context),
        }
    }

    /// Like [`ImageInner::render_to_premultiplied_buffer`](super::ImageInner::render_to_premultiplied_buffer),
    /// with an SVG rasterized from its document in the cache.
    pub fn render_to_premultiplied_buffer(
        &self,
        image: &super::ImageInner,
        target_size_for_scalable_source: Option<euclid::Size2D<u32, crate::lengths::PhysicalPx>>,
        context: &SlintContext,
    ) -> Option<SharedImageBuffer> {
        match image {
            super::ImageInner::Encoded(_) if !image.is_svg() => {
                image.render_to_premultiplied_buffer(target_size_for_scalable_source, context)
            }
            _ => self.render_to_buffer(image, target_size_for_scalable_source, Some(context)),
        }
    }

    /// Drops the documents that nothing holds beyond the budget,
    /// see [`ImageCache::trim_after_drawing`].
    pub fn trim_after_drawing(&self, window_size: PhysicalSize, clock: &WindowClock) {
        self.trim(window_size, clock.0.replace(tick()));
    }

    fn trim(&self, _window_size: PhysicalSize, _kept_since: u64) {
        #[cfg(feature = "svg")]
        self.0.trim(_window_size, _kept_since);
    }
}

/// What a kind of renderer draws images from, shared by its windows:
/// the images as it draws them, of type `V`, and the SVG documents that it rasterizes.
pub struct RendererImageCache<K, V> {
    images: ImageCache<K, V>,
    svg_cache: SvgCache,
}

impl<K, V> Default for RendererImageCache<K, V> {
    fn default() -> Self {
        Self { images: Default::default(), svg_cache: Default::default() }
    }
}

impl<K: Hash + Eq, V> RendererImageCache<K, V> {
    /// Returns the image of `key`, or makes it with `create`,
    /// which returns it with its size in bytes.
    pub fn image(&self, key: K, create: impl FnOnce() -> Option<(V, usize)>) -> Option<Rc<V>> {
        self.images.get_or_create(key, create)
    }

    /// Returns the SVG documents.
    pub fn svg_cache(&self) -> &SvgCache {
        &self.svg_cache
    }

    /// Drops what nothing holds beyond the budget, see [`ImageCache::trim_after_drawing`].
    pub fn trim_after_drawing(&self, window_size: PhysicalSize, clock: &WindowClock) {
        let kept_since = clock.0.replace(tick());
        self.images.trim(window_size, kept_since);
        self.svg_cache.trim(window_size, kept_since);
    }
}

/// Tells apart what's made of the same type from the same image,
/// such as the sizes an SVG is rasterized at.
trait Variant: Any {
    fn dyn_eq(&self, other: &dyn Variant) -> bool;
    fn dyn_hash(&self, state: &mut dyn Hasher);
}

impl<V: Hash + Eq + 'static> Variant for V {
    fn dyn_eq(&self, other: &dyn Variant) -> bool {
        (other as &dyn Any).downcast_ref::<V>() == Some(self)
    }
    fn dyn_hash(&self, mut state: &mut dyn Hasher) {
        self.hash(&mut state);
    }
}

struct Key {
    source: ImageCacheKey,
    /// The type of what's made from the source.
    data_type: TypeId,
    variant: Option<Rc<dyn Variant>>,
}

impl PartialEq for Key {
    fn eq(&self, other: &Self) -> bool {
        self.source == other.source
            && self.data_type == other.data_type
            && match (&self.variant, &other.variant) {
                (None, None) => true,
                (Some(l), Some(r)) => l.dyn_eq(&**r),
                _ => false,
            }
    }
}

impl Eq for Key {}

impl Hash for Key {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.source.hash(state);
        self.data_type.hash(state);
        if let Some(variant) = &self.variant {
            variant.dyn_hash(state);
        }
    }
}

/// The image cache of a [`SlintContext`], of values of the type in their key.
#[derive(Default)]
pub(crate) struct ContextImageCache(ImageCache<Key, dyn Any>);

impl ContextImageCache {
    fn cached<T: 'static>(
        &self,
        cache_key: Key,
        create: impl FnOnce() -> Option<(T, usize)>,
    ) -> Option<Rc<T>> {
        let held_bytes = held_bytes(&cache_key.source);
        self.0
            .get_or_insert(cache_key, || {
                let (data, weight) = create()?;
                Some((Rc::new(data) as Rc<dyn Any>, weight + held_bytes))
            })?
            .downcast::<T>()
            .ok()
    }

    /// See [`ImageCache::trim_after_drawing`].
    pub(crate) fn trim_after_drawing(&self, window_size: PhysicalSize, clock: &WindowClock) {
        self.0.trim_after_drawing(window_size, clock);
    }
}

/// Like [`cached`], for one of several `T` made from the same image, told apart by `variant`.
pub fn cached_variant<T: 'static, V: Hash + Eq + 'static>(
    context: &SlintContext,
    key: &ImageCacheKey,
    variant: V,
    create: impl FnOnce() -> Option<(T, usize)>,
) -> Option<Rc<T>> {
    cached_with(Some(context), key, Some(Rc::new(variant)), create)
}

/// Returns the `T` made from the image at `key`,
/// or makes it with `create`, which returns it with its size in bytes.
///
/// The result is shared through the cache of `context`, see [`ImageCache`].
/// Without a context, nothing is cached.
pub fn cached<T: 'static>(
    context: Option<&SlintContext>,
    key: &ImageCacheKey,
    create: impl FnOnce() -> Option<(T, usize)>,
) -> Option<Rc<T>> {
    cached_with(context, key, None, create)
}

fn cached_with<T: 'static>(
    context: Option<&SlintContext>,
    key: &ImageCacheKey,
    variant: Option<Rc<dyn Variant>>,
    create: impl FnOnce() -> Option<(T, usize)>,
) -> Option<Rc<T>> {
    match context {
        Some(context) => {
            let key = Key { source: key.clone(), data_type: TypeId::of::<T>(), variant };
            context.0.image_cache.cached(key, create)
        }
        None => create().map(|(data, _)| Rc::new(data)),
    }
}

/// Returns the bytes of encoded data that `key` holds.
fn held_bytes(key: &ImageCacheKey) -> usize {
    match key {
        ImageCacheKey::Data(data) => data.len(),
        #[cfg(all(target_arch = "wasm32", not(target_os = "emscripten")))]
        ImageCacheKey::URL(url) => url.len(),
        _ => 0,
    }
}

/// Returns the size of the pixels of `buffer` in bytes.
pub(super) fn buffer_weight(buffer: &SharedImageBuffer) -> usize {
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

#[cfg(test)]
mod tests {
    use super::*;

    fn source(n: usize) -> ImageCacheKey {
        static DATA: [u8; 8] = [0; 8];
        ImageCacheKey::EmbeddedData(by_address::ByAddress(crate::slice::Slice::from_slice(
            &DATA[n..=n],
        )))
    }

    fn cache(size: Option<usize>) -> ImageCache<usize, u32> {
        ImageCache::with_budget(UnusedBudget::with_size(size))
    }

    fn is_cached(cache: &ImageCache<usize, u32>, key: usize) -> bool {
        cache.0.borrow().entries.contains_key(&key)
    }

    fn window() -> PhysicalSize {
        PhysicalSize::new(100, 100)
    }

    /// The budget of a cache whose largest window is `window()`.
    const BUDGET: usize = 100 * 100 * 4 * UNUSED_WINDOWS;

    #[test]
    fn shares_and_evicts_unused_beyond_budget() {
        let cache = cache(None);
        let clock = WindowClock::default();
        let third = BUDGET / 3 + 1;
        let first = cache.get_or_create(1, || Some((1, third))).unwrap();
        cache.get_or_create(2, || Some((2, third))).unwrap();
        assert!(Rc::ptr_eq(&first, &cache.get_or_create(1, || None).unwrap()));
        drop(first);
        cache.get_or_create(3, || Some((3, third))).unwrap();
        // Nothing is evicted before a window is drawn, nor what was used since the last drawing.
        assert!(is_cached(&cache, 1) && is_cached(&cache, 2) && is_cached(&cache, 3));
        cache.trim_after_drawing(window(), &clock);
        assert!(is_cached(&cache, 1) && is_cached(&cache, 2) && is_cached(&cache, 3));
        cache.trim_after_drawing(window(), &clock);
        // The least recently used of the three unused images is gone.
        assert!(is_cached(&cache, 1) && !is_cached(&cache, 2) && is_cached(&cache, 3));
        // An image in use doesn't count, even beyond the budget.
        let huge = cache.get_or_create(4, || Some((4, BUDGET * 2))).unwrap();
        assert!(is_cached(&cache, 1) && is_cached(&cache, 3) && is_cached(&cache, 4));
        drop(huge);
        cache.trim_after_drawing(window(), &clock);
        cache.trim_after_drawing(window(), &clock);
        assert!(!is_cached(&cache, 4));
    }

    #[test]
    fn what_each_frame_uses_is_kept() {
        let cache = cache(Some(0));
        let clock = WindowClock::default();
        cache.get_or_create(0, || Some((0, 1))).unwrap();
        cache.trim_after_drawing(window(), &clock);
        assert!(is_cached(&cache, 0));
        cache.get_or_create(0, || None).unwrap();
        cache.trim_after_drawing(window(), &clock);
        assert!(is_cached(&cache, 0));
        // A frame that doesn't use it lets it go.
        cache.trim_after_drawing(window(), &clock);
        assert!(!is_cached(&cache, 0));
    }

    #[test]
    fn drawing_another_window_keeps_what_a_window_draws() {
        let cache = cache(Some(0));
        let (first, second) = (WindowClock::default(), WindowClock::default());
        cache.get_or_create(7, || Some((7, 1))).unwrap();
        cache.trim_after_drawing(window(), &first);
        cache.trim_after_drawing(window(), &second);
        assert!(is_cached(&cache, 7));
        cache.trim_after_drawing(window(), &first);
        assert!(!is_cached(&cache, 7));
    }

    #[test]
    fn failures_are_cached() {
        let cache = cache(None);
        assert!(cache.get_or_create(5, || None).is_none());
        assert!(cache.get_or_create(5, || unreachable!()).is_none());
    }

    #[test]
    fn context_cache_tells_types_and_variants_apart() {
        let cache = ContextImageCache::default();
        let key = |variant: Option<u32>| Key {
            source: source(6),
            data_type: TypeId::of::<u32>(),
            variant: variant.map(|variant| Rc::new(variant) as Rc<dyn Variant>),
        };
        let small = cache.cached(key(Some(16)), || Some((16u32, 0))).unwrap();
        let large = cache.cached(key(Some(32)), || Some((32u32, 0))).unwrap();
        assert_eq!((*small, *large), (16, 32));
        assert!(Rc::ptr_eq(&small, &cache.cached(key(Some(16)), || None::<(u32, _)>).unwrap()));
        assert!(cache.cached(key(None), || None::<(u32, usize)>).is_none());
        let other_type = Key { data_type: TypeId::of::<u8>(), ..key(Some(16)) };
        assert_eq!(*cache.cached(other_type, || Some((8u8, 0))).unwrap(), 8);
    }

    #[cfg(feature = "svg")]
    #[test]
    #[cfg_attr(miri, ignore)]
    fn held_svg_document_is_kept() {
        let cache = SvgCache(ImageCache::with_budget(UnusedBudget::with_size(Some(0))));
        let svg = r#"<svg width="3" height="2" xmlns="http://www.w3.org/2000/svg"/>"#;
        let image = crate::graphics::Image::load_from_svg_data(svg.as_bytes()).unwrap();
        let crate::graphics::ImageInner::Encoded(encoded) = &image.0 else { unreachable!() };
        let clock = WindowClock::default();
        let held = cache.document(&image.0);
        let document = cache.get(encoded).unwrap();
        drop(document);
        for _ in 0..3 {
            cache.trim_after_drawing(window(), &clock);
        }
        // A size change rasterizes from the same document.
        let large = euclid::Size2D::new(30, 20);
        assert_eq!(
            cache.render_to_buffer(&image.0, Some(large), None).unwrap().size(),
            large.cast_unit()
        );
        assert!(Rc::ptr_eq(held._document.as_ref().unwrap(), &cache.get(encoded).unwrap()));
        drop(held);
        for _ in 0..2 {
            cache.trim_after_drawing(window(), &clock);
        }
        assert!(cache.0.0.borrow().entries.is_empty());
    }

    #[cfg(feature = "image-decoders")]
    #[test]
    fn only_shared_pixels_are_kept() {
        static PNG: &[u8] =
            include_bytes!("../../../../tests/screenshots/cases/image/tiny-1x1.png");
        let context = SlintContext::new(alloc::boxed::Box::new(crate::testing::NoWindowPlatform));
        let image = crate::graphics::load_image_from_embedded_data(
            &context,
            crate::slice::Slice::from_slice(PNG),
            crate::slice::Slice::from_slice(b"png"),
            None,
        );
        let has_pixels = || {
            let entries = context.0.image_cache.0.0.borrow();
            entries.entries.keys().any(|key| key.data_type == TypeId::of::<SharedImageBuffer>())
        };
        assert!(image.0.render_to_premultiplied_buffer(None, &context).is_some());
        assert!(image.0.render_to_buffer(None, Some(&context)).is_some());
        assert!(!has_pixels());
        assert!(image.0.decode_shared(&context).is_some());
        assert!(has_pixels());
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

        std::thread::sleep(std::time::Duration::from_secs(2));

        green_image.save(&test_path).unwrap();

        /* Can't use this until we use Rust 1.78
        let mod_time = std::fs::metadata(&test_path).unwrap().modified().unwrap();
        std::fs::File::options()
            .write(true)
            .open(&test_path)
            .unwrap()
            .set_modified(mod_time.checked_add(std::time::Duration::from_secs(2)).unwrap())
            .unwrap();
        */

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
    fn file_of_another_size_draws_nothing() {
        let temp_dir = tempfile::tempdir().unwrap();
        let path = temp_dir.path().join("resized.png");
        image::RgbImage::new(64, 64).save(&path).unwrap();
        let image = crate::graphics::Image::load_from_path(&path).unwrap();
        image::RgbImage::new(10, 10).save(&path).unwrap();
        assert_eq!(image.size(), crate::graphics::IntSize::new(64, 64));
        assert!(image.to_rgba8().is_none());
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
