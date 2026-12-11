// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

/*!
Caches of what's loaded, parsed, or decoded from images.

[`Image`](super::Image) values only say where their encoded data is.
An [`ImageCache`] keeps what's made from that data, by key.
The [`ImageCaches`] of a context keep what each kind of renderer draws, shared by its windows.
*/

use super::{ImageCacheKey, SharedImageBuffer};
use crate::api::PhysicalSize;
use alloc::rc::{Rc, Weak};
use alloc::vec::Vec;
use core::any::{Any, TypeId};
use core::cell::{Cell, RefCell};
use core::hash::Hash;
use std::collections::HashMap;

/// Returns the parsed document of `image`, if it's an SVG, from the caches of the thread's context.
#[cfg(feature = "svg")]
pub fn parsed_svg(image: &super::EncodedImage) -> Option<Rc<super::ParsedSVG>> {
    ImageCaches::current().svg_cache().get(image)
}

/// How many windows' worth of pixels a cache keeps of what nothing shows,
/// so that an image shown again isn't loaded again.
const UNUSED_WINDOWS: usize = 2;

/// The budget in bytes for loading SVG documents until a window is drawn.
#[cfg(feature = "svg")]
const BUDGET_BEFORE_DRAWING: usize = 16 * 1024 * 1024;

/// Counts the uses of the caches that share a budget, to order them and to tell a window's
/// drawings apart.
#[derive(Clone, Default)]
struct UseCounter(Rc<Cell<u64>>);

impl UseCounter {
    fn next_use(&self) -> u64 {
        self.0.set(self.0.get() + 1);
        self.0.get()
    }
}

/// When a window was last drawn, for the caches that are trimmed after its drawings.
#[derive(Default)]
pub struct LastDrawing(Cell<u64>);

/// How many bytes of images that nothing holds the caches keep:
/// what `SLINT_IMAGE_CACHE_SIZE` sets, or `UNUSED_WINDOWS` times the pixels of the largest
/// window drawn.
struct UnusedBudget {
    fixed: Option<usize>,
    /// The size of the pixels of the largest window drawn, in bytes.
    largest_window: usize,
}

impl UnusedBudget {
    /// Makes a budget of `size` bytes, or one that follows the windows drawn.
    fn with_size(size: Option<usize>) -> Self {
        Self { fixed: size, largest_window: 0 }
    }

    /// Notes that a window of `window_size` was drawn.
    fn window_drawn(&mut self, window_size: PhysicalSize) {
        let window = window_size.width as usize * window_size.height as usize * 4;
        self.largest_window = self.largest_window.max(window);
    }

    /// Returns the budget in bytes, or `None` to keep everything until a window is drawn.
    fn get(&self) -> Option<usize> {
        self.fixed.or((self.largest_window > 0).then(|| self.largest_window * UNUSED_WINDOWS))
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

struct Entry<V> {
    /// `None` if making it failed, so that it isn't tried again on every use.
    data: Option<Rc<V>>,
    weight: usize,
    last_use: u64,
}

impl<V> Entry<V> {
    /// Returns whether nothing holds the entry and it wasn't used after `kept_since`.
    fn is_unused(&self, kept_since: u64) -> bool {
        self.data.as_ref().is_none_or(|data| Rc::strong_count(data) == 1)
            && self.last_use <= kept_since
    }
}

struct Entries<K, V> {
    entries: HashMap<K, Entry<V>>,
    total_weight: usize,
}

impl<K: CacheKey, V> Entries<K, V> {
    fn insert(&mut self, key: K, entry: Entry<V>) {
        self.total_weight += entry.weight;
        if let Some(old) = self.entries.insert(key, entry) {
            self.total_weight -= old.weight;
        }
    }
}

/// The entries of a cache, whatever their type, for [`drop_unused`] to drop some of them.
trait Trim {
    fn total_weight(&self) -> usize;
    /// Adds to `unused` the `(last_use, weight)` of the entries that nothing holds
    /// and that weren't used after `kept_since`.
    fn unused(&self, kept_since: u64, unused: &mut Vec<(u64, usize)>);
    /// Drops those of these entries that were last used at or before `cutoff`.
    fn drop_unused(&self, kept_since: u64, cutoff: u64);
}

/// Drops the least recently used entries of `dropped` that nothing holds and that weren't used
/// after `kept_since`, beyond the `budget` in bytes that the entries of `counted` share.
fn drop_unused(counted: &[&dyn Trim], dropped: &[&dyn Trim], budget: usize, kept_since: u64) {
    if counted.iter().map(|cache| cache.total_weight()).sum::<usize>() <= budget {
        return;
    }
    let mut unused = Vec::new();
    for cache in counted {
        cache.unused(kept_since, &mut unused);
    }
    let mut remaining: usize = unused.iter().map(|(_, weight)| weight).sum();
    if remaining <= budget {
        return;
    }
    unused.sort_unstable_by_key(|(last_use, _)| *last_use);
    let cutoff = unused.into_iter().find_map(|(last_use, weight)| {
        remaining -= weight;
        (remaining <= budget).then_some(last_use)
    });
    let Some(cutoff) = cutoff else { return };
    for cache in dropped {
        cache.drop_unused(kept_since, cutoff);
    }
}

/// Identifies what an [`ImageCache`] keeps.
pub trait CacheKey: Hash + Eq {
    /// Returns the size in bytes of the encoded data that the key keeps in memory.
    fn data_size(&self) -> usize;
}

impl CacheKey for ImageCacheKey {
    fn data_size(&self) -> usize {
        match self {
            Self::Data(data) => data.0.len(),
            _ => 0,
        }
    }
}

impl<T: Hash + Eq> CacheKey for (ImageCacheKey, T) {
    fn data_size(&self) -> usize {
        self.0.data_size()
    }
}

/// What's made from images, of type `V`, by key.
///
/// An entry is shared for as long as anything holds it.
/// Afterwards, the cache keeps the most recently used entries within a budget.
/// A failure to make an entry is cached too.
pub struct ImageCache<K, V> {
    entries: RefCell<Entries<K, V>>,
    uses: UseCounter,
}

impl<K: CacheKey, V> Trim for ImageCache<K, V> {
    fn total_weight(&self) -> usize {
        self.entries.borrow().total_weight
    }

    fn unused(&self, kept_since: u64, unused: &mut Vec<(u64, usize)>) {
        let entries = self.entries.borrow();
        let unused_entries = entries.entries.values().filter(|entry| entry.is_unused(kept_since));
        unused.extend(unused_entries.map(|entry| (entry.last_use, entry.weight)));
    }

    fn drop_unused(&self, kept_since: u64, cutoff: u64) {
        let Entries { entries, total_weight } = &mut *self.entries.borrow_mut();
        entries.retain(|_, entry| {
            let dropped = entry.is_unused(kept_since) && entry.last_use <= cutoff;
            if dropped {
                *total_weight -= entry.weight;
            }
            !dropped
        });
    }
}

impl<K: CacheKey, V> ImageCache<K, V> {
    fn new(uses: UseCounter) -> Self {
        let entries = Entries { entries: HashMap::new(), total_weight: 0 };
        Self { entries: RefCell::new(entries), uses }
    }

    /// Returns the entry of `key`, or makes it with `create`,
    /// which returns it with its size in bytes.
    pub fn get_or_create(
        &self,
        key: K,
        create: impl FnOnce() -> Option<(V, usize)>,
    ) -> Option<Rc<V>> {
        self.get_or_create_impl(key, create, true)
    }

    /// Like [`Self::get_or_create`], but a failure isn't cached, so `create` runs again on the
    /// next use.
    pub fn get_or_try_create(
        &self,
        key: K,
        create: impl FnOnce() -> Option<(V, usize)>,
    ) -> Option<Rc<V>> {
        self.get_or_create_impl(key, create, false)
    }

    fn get_or_create_impl(
        &self,
        key: K,
        create: impl FnOnce() -> Option<(V, usize)>,
        cache_failure: bool,
    ) -> Option<Rc<V>> {
        let cached = self.entries.borrow_mut().entries.get_mut(&key).map(|entry| {
            entry.last_use = self.uses.next_use();
            entry.data.clone()
        });
        if let Some(cached) = cached {
            return cached;
        }
        // `create` may use the cache for other entries, so the cache isn't borrowed while it runs.
        let (data, weight) = match create() {
            Some((data, weight)) => (Some(Rc::new(data)), weight),
            None if cache_failure => (None, core::mem::size_of::<Entry<V>>()),
            None => return None,
        };
        let weight = weight + key.data_size();
        self.entries
            .borrow_mut()
            .insert(key, Entry { data: data.clone(), weight, last_use: self.uses.next_use() });
        data
    }
}

/// The parsed SVG documents that renderers rasterize.
///
/// A document is parsed when it's loaded or first drawn.
/// It's kept within the budget of the [`ImageCaches`] it belongs to, so drawing an SVG again
/// at another size may parse it again.
pub struct SvgCache(#[cfg(feature = "svg")] ImageCache<ImageCacheKey, super::ParsedSVG>);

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

    /// Like [`ImageInner::render_to_buffer`](super::ImageInner::render_to_buffer),
    /// with an SVG rasterized from its document in the cache.
    pub fn render_to_buffer(
        &self,
        image: &super::ImageInner,
        target_size_for_scalable_source: Option<euclid::Size2D<u32, crate::lengths::PhysicalPx>>,
    ) -> Option<SharedImageBuffer> {
        match image {
            #[cfg(feature = "svg")]
            super::ImageInner::Encoded(encoded) if image.is_svg() => {
                self.get(encoded)?.render_to_buffer(target_size_for_scalable_source)
            }
            super::ImageInner::NineSlice(nine) => self.render_to_buffer(&nine.0, None),
            _ => image.render_to_buffer(target_size_for_scalable_source),
        }
    }

    /// Like [`ImageInner::render_to_premultiplied_buffer`](super::ImageInner::render_to_premultiplied_buffer),
    /// with an SVG rasterized from its document in the cache.
    pub fn render_to_premultiplied_buffer(
        &self,
        image: &super::ImageInner,
        target_size_for_scalable_source: Option<euclid::Size2D<u32, crate::lengths::PhysicalPx>>,
    ) -> Option<SharedImageBuffer> {
        match image {
            super::ImageInner::Encoded(_) if !image.is_svg() => {
                image.render_to_premultiplied_buffer(target_size_for_scalable_source)
            }
            _ => self.render_to_buffer(image, target_size_for_scalable_source),
        }
    }
}

/// An [`ImageCache`] of any type, for [`ImageCaches`] to look it up by type and to trim it.
trait AnyImageCache: Trim + Any {}

impl<T: Trim + Any> AnyImageCache for T {}

/// What a [`SlintContext`](crate::SlintContext) keeps of images:
/// one cache for each kind of renderer, shared by the windows it draws,
/// the parsed SVG documents, and the images that the browser loads. They share one budget.
pub struct ImageCaches {
    uses: UseCounter,
    renderers: RefCell<HashMap<TypeId, Rc<dyn AnyImageCache>>>,
    /// The caches of one window each, such as textures, which only that window may drop.
    window_caches: RefCell<Vec<Weak<dyn Trim>>>,
    svg_cache: SvgCache,
    /// The `<img>` elements by what they load.
    /// Loads of one source share an element, which loads asynchronously and becomes one texture.
    #[cfg(all(target_arch = "wasm32", not(target_os = "emscripten")))]
    html_images: ImageCache<ImageCacheKey, super::HTMLImage>,
    budget: RefCell<UnusedBudget>,
}

impl Default for ImageCaches {
    fn default() -> Self {
        Self::with_budget(size_from_env())
    }
}

impl ImageCaches {
    /// Makes caches with a budget of `size` bytes, or one that follows the windows drawn.
    fn with_budget(size: Option<usize>) -> Self {
        let uses = UseCounter::default();
        Self {
            renderers: Default::default(),
            window_caches: Default::default(),
            svg_cache: SvgCache(
                #[cfg(feature = "svg")]
                ImageCache::new(uses.clone()),
            ),
            #[cfg(all(target_arch = "wasm32", not(target_os = "emscripten")))]
            html_images: ImageCache::new(uses.clone()),
            budget: RefCell::new(UnusedBudget::with_size(size)),
            uses,
        }
    }

    /// Returns the caches of the context of `window`, or new ones if it has no context.
    pub fn of_window(window: &crate::window::WindowInner) -> Rc<Self> {
        let context = window.try_context();
        context.map_or_else(Default::default, |context| context.0.image_caches.clone())
    }

    /// Returns the caches of the thread's context, or new ones if there's no context.
    pub fn current() -> Rc<Self> {
        crate::SlintContext::current()
            .map_or_else(Default::default, |context| context.0.image_caches.clone())
    }

    /// Returns the parsed SVG documents.
    pub fn svg_cache(&self) -> &SvgCache {
        &self.svg_cache
    }

    /// Returns the SVG document of `key`, or parses it with `parse`.
    /// It drops the least recently used documents that nothing holds, beyond the budget,
    /// since documents can be loaded while no window is drawn.
    #[cfg(feature = "svg")]
    pub(super) fn load_svg(
        &self,
        key: ImageCacheKey,
        parse: impl FnOnce() -> Option<super::ParsedSVG>,
    ) -> Option<Rc<super::ParsedSVG>> {
        let svg = self.svg_cache.0.get_or_try_create(key, || {
            let svg = parse()?;
            let weight = svg.weight_in_bytes();
            Some((svg, weight))
        })?;
        let budget = self.budget.borrow().get().unwrap_or(BUDGET_BEFORE_DRAWING);
        self.with_caches(|all, _| drop_unused(all, &[&self.svg_cache.0], budget, u64::MAX));
        Some(svg)
    }

    /// Returns the `<img>` element that loads `key`, or makes it with `create`,
    /// which returns it with its size in bytes.
    #[cfg(all(target_arch = "wasm32", not(target_os = "emscripten")))]
    pub(super) fn html_image(
        &self,
        key: ImageCacheKey,
        create: impl FnOnce() -> Option<(super::HTMLImage, usize)>,
    ) -> Option<Rc<super::HTMLImage>> {
        self.html_images.get_or_create(key, create)
    }

    /// Returns the cache of the images of type `V` by `K`.
    fn images<K: CacheKey + 'static, V: 'static>(&self) -> Rc<ImageCache<K, V>> {
        let mut renderers = self.renderers.borrow_mut();
        let cache = renderers
            .entry(TypeId::of::<ImageCache<K, V>>())
            .or_insert_with(|| Rc::new(ImageCache::<K, V>::new(self.uses.clone())));
        let cache: Rc<dyn Any> = cache.clone();
        cache.downcast().unwrap()
    }

    /// Returns a new cache for what only one window can use, such as textures.
    /// It counts toward the budget for as long as it lives,
    /// and only [`Self::trim_window_cache_after_drawing`] drops from it.
    pub fn new_window_cache<K: CacheKey + 'static, V: 'static>(&self) -> Rc<ImageCache<K, V>> {
        let cache = Rc::new(ImageCache::new(self.uses.clone()));
        let window_cache: Rc<dyn Trim> = cache.clone();
        self.window_caches.borrow_mut().push(Rc::downgrade(&window_cache));
        cache
    }

    /// Drops the least recently used entries that nothing holds, beyond the budget.
    /// It runs after a window of `window_size` is drawn, since that's when renderers release
    /// images. The largest window sets the budget.
    /// What was used since the window's previous drawing is kept,
    /// since the window may draw it again without holding it.
    pub fn trim_after_drawing(&self, window_size: PhysicalSize, last_drawing: &LastDrawing) {
        self.trim(None, window_size, last_drawing);
    }

    /// Like [`Self::trim_after_drawing`], and also drops from `window_cache`, the cache of the
    /// window that was drawn.
    pub fn trim_window_cache_after_drawing<K: CacheKey, V>(
        &self,
        window_cache: &ImageCache<K, V>,
        window_size: PhysicalSize,
        last_drawing: &LastDrawing,
    ) {
        self.trim(Some(window_cache), window_size, last_drawing);
    }

    fn trim(
        &self,
        window_cache: Option<&dyn Trim>,
        window_size: PhysicalSize,
        last_drawing: &LastDrawing,
    ) {
        let kept_since = last_drawing.0.replace(self.uses.next_use());
        self.budget.borrow_mut().window_drawn(window_size);
        let Some(budget) = self.budget.borrow().get() else { return };
        self.with_caches(|all, shared| {
            let mut dropped = shared.to_vec();
            dropped.extend(window_cache);
            drop_unused(all, &dropped, budget, kept_since);
        });
    }

    /// Calls `f` with all the caches, and with those that the windows share.
    fn with_caches(&self, f: impl FnOnce(&[&dyn Trim], &[&dyn Trim])) {
        let renderers: Vec<_> = self.renderers.borrow().values().cloned().collect();
        let window_caches: Vec<_> = {
            let mut window_caches = self.window_caches.borrow_mut();
            window_caches.retain(|cache| cache.strong_count() > 0);
            window_caches.iter().filter_map(Weak::upgrade).collect()
        };
        let mut caches: Vec<&dyn Trim> =
            renderers.iter().map(|cache| &**cache as &dyn Trim).collect();
        #[cfg(feature = "svg")]
        caches.push(&self.svg_cache.0);
        #[cfg(all(target_arch = "wasm32", not(target_os = "emscripten")))]
        caches.push(&self.html_images);
        let shared = caches.len();
        caches.extend(window_caches.iter().map(|cache| &**cache));
        f(&caches, &caches[..shared]);
    }
}

/// What a kind of renderer draws images from: the images as it draws them, of type `V`,
/// and the SVG documents that it rasterizes, in the [`ImageCaches`] of a context.
pub struct RendererImageCache<K, V> {
    caches: Rc<ImageCaches>,
    images: Rc<ImageCache<K, V>>,
}

impl<K: CacheKey + 'static, V: 'static> RendererImageCache<K, V> {
    /// Returns the cache of the images of type `V` by `K` in `caches`.
    pub fn new(caches: Rc<ImageCaches>) -> Self {
        let images = caches.images();
        Self { caches, images }
    }

    /// Returns the image of `key`, or makes it with `create`,
    /// which returns it with its size in bytes.
    /// Without a key, the image is made and isn't cached.
    pub fn image(
        &self,
        key: Option<K>,
        create: impl FnOnce() -> Option<(V, usize)>,
    ) -> Option<Rc<V>> {
        match key {
            Some(key) => self.images.get_or_create(key, create),
            None => create().map(|(image, _)| Rc::new(image)),
        }
    }

    /// Returns the SVG documents.
    pub fn svg_cache(&self) -> &SvgCache {
        self.caches.svg_cache()
    }

    /// Like [`ImageCaches::trim_after_drawing`].
    pub fn trim_after_drawing(&self, window_size: PhysicalSize, last_drawing: &LastDrawing) {
        self.caches.trim_after_drawing(window_size, last_drawing);
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    impl CacheKey for usize {
        fn data_size(&self) -> usize {
            0
        }
    }

    fn is_cached(cache: &ImageCache<usize, u32>, key: usize) -> bool {
        cache.entries.borrow().entries.contains_key(&key)
    }

    fn window() -> PhysicalSize {
        PhysicalSize::new(100, 100)
    }

    /// The budget of caches whose largest window is `window()`.
    const BUDGET: usize = 100 * 100 * 4 * UNUSED_WINDOWS;

    /// Caches whose budget is `size` bytes.
    fn caches(size: usize) -> Rc<ImageCaches> {
        Rc::new(ImageCaches::with_budget(Some(size)))
    }

    #[test]
    fn shares_and_evicts_unused_beyond_budget() {
        let caches = ImageCaches::with_budget(None);
        let cache = caches.images::<usize, u32>();
        let last_drawing = LastDrawing::default();
        let third = BUDGET / 3 + 1;
        let first = cache.get_or_create(1, || Some((1, third))).unwrap();
        cache.get_or_create(2, || Some((2, third))).unwrap();
        assert!(Rc::ptr_eq(&first, &cache.get_or_create(1, || None).unwrap()));
        drop(first);
        cache.get_or_create(3, || Some((3, third))).unwrap();
        // What was used since the last drawing isn't evicted.
        caches.trim_after_drawing(window(), &last_drawing);
        assert!(is_cached(&cache, 1) && is_cached(&cache, 2) && is_cached(&cache, 3));
        caches.trim_after_drawing(window(), &last_drawing);
        // The least recently used of the three unused images is gone.
        assert!(is_cached(&cache, 1) && !is_cached(&cache, 2) && is_cached(&cache, 3));
        // An image in use doesn't count, even beyond the budget.
        let huge = cache.get_or_create(4, || Some((4, BUDGET * 2))).unwrap();
        for _ in 0..2 {
            caches.trim_after_drawing(window(), &last_drawing);
        }
        assert!(is_cached(&cache, 1) && is_cached(&cache, 3) && is_cached(&cache, 4));
        drop(huge);
        caches.trim_after_drawing(window(), &last_drawing);
        assert!(!is_cached(&cache, 4));
    }

    #[test]
    fn what_each_frame_uses_is_kept() {
        let caches = caches(0);
        let cache = caches.images::<usize, u32>();
        let last_drawing = LastDrawing::default();
        cache.get_or_create(0, || Some((0, 1))).unwrap();
        caches.trim_after_drawing(window(), &last_drawing);
        assert!(is_cached(&cache, 0));
        cache.get_or_create(0, || None).unwrap();
        caches.trim_after_drawing(window(), &last_drawing);
        assert!(is_cached(&cache, 0));
        // A frame that doesn't use it lets it go.
        caches.trim_after_drawing(window(), &last_drawing);
        assert!(!is_cached(&cache, 0));
    }

    #[test]
    fn drawing_another_window_keeps_what_a_window_draws() {
        let caches = caches(0);
        let cache = caches.images::<usize, u32>();
        let (first, second) = (LastDrawing::default(), LastDrawing::default());
        cache.get_or_create(7, || Some((7, 1))).unwrap();
        caches.trim_after_drawing(window(), &first);
        caches.trim_after_drawing(window(), &second);
        assert!(is_cached(&cache, 7));
        caches.trim_after_drawing(window(), &first);
        assert!(!is_cached(&cache, 7));
    }

    #[test]
    fn failures_are_cached() {
        let cache = ImageCache::<usize, u32>::new(Default::default());
        assert!(cache.get_or_create(5, || None).is_none());
        assert!(cache.get_or_create(5, || unreachable!()).is_none());
        assert!(cache.get_or_try_create(6, || None).is_none());
        assert_eq!(*cache.get_or_try_create(6, || Some((6, 1))).unwrap(), 6);
    }

    #[test]
    fn data_of_failures_counts() {
        let cache = ImageCache::<ImageCacheKey, u32>::new(Default::default());
        let data = crate::SharedVector::from_slice(&[0; 1000]);
        assert!(cache.get_or_create(ImageCacheKey::Data(data.into()), || None).is_none());
        assert!(cache.total_weight() >= 1000);
    }

    #[cfg(feature = "svg")]
    #[test]
    #[cfg_attr(miri, ignore)]
    fn images_and_svg_documents_share_a_budget() {
        let svg = r#"<svg width="3" height="2" xmlns="http://www.w3.org/2000/svg"/>"#;
        let image = crate::graphics::Image::load_from_svg_data(svg.as_bytes()).unwrap();
        let crate::graphics::ImageInner::Encoded(encoded) = &image.0 else { unreachable!() };
        let weight = encoded.parse_svg().unwrap().weight_in_bytes();
        // The budget has room for the document or for the image, not for both.
        let caches = caches(weight);
        let images = RendererImageCache::<usize, u32>::new(caches.clone());
        let last_drawing = LastDrawing::default();
        images.svg_cache().get(encoded).unwrap();
        images.image(Some(1), || Some((1, weight))).unwrap();
        for _ in 0..2 {
            images.trim_after_drawing(window(), &last_drawing);
        }
        // Nothing holds the document, which was used before the image.
        assert!(caches.svg_cache.0.entries.borrow().entries.is_empty());
        assert!(is_cached(&images.images, 1));
    }

    #[cfg(feature = "svg")]
    #[test]
    #[cfg_attr(miri, ignore)]
    fn loaded_svg_documents_stay_within_the_budget() {
        let parse = || {
            let svg = r#"<svg width="3" height="2" xmlns="http://www.w3.org/2000/svg"/>"#;
            super::super::svg::load_from_data(svg.as_bytes()).ok()
        };
        let key = |n: u8| ImageCacheKey::Data(by_address::ByAddress([n].as_slice().into()));
        let (first, second, third) = (key(1), key(2), key(3));
        let caches = caches(2 * parse().unwrap().weight_in_bytes());
        for key in [&first, &second, &first, &third] {
            caches.load_svg(key.clone(), parse).unwrap();
        }
        caches.load_svg(key(4), parse).unwrap();
        // Another load of a kept document doesn't parse it again.
        caches.load_svg(third, || unreachable!()).unwrap();
        assert!(caches.load_svg(second, || None).is_none());
    }

    #[test]
    fn renderers_share_their_cache_by_type() {
        let caches = caches(0);
        let first = RendererImageCache::<usize, u32>::new(caches.clone());
        let second = RendererImageCache::<usize, u32>::new(caches.clone());
        let other = RendererImageCache::<usize, u64>::new(caches);
        first.image(Some(1), || Some((1, 1))).unwrap();
        assert_eq!(*second.image(Some(1), || unreachable!()).unwrap(), 1);
        assert_eq!(*other.image(Some(1), || Some((2, 1))).unwrap(), 2);
    }

    #[test]
    fn only_its_window_drops_from_a_window_cache() {
        let caches = caches(0);
        let images = RendererImageCache::<usize, u32>::new(caches.clone());
        let window_cache = caches.new_window_cache::<usize, u32>();
        let (first, second) = (LastDrawing::default(), LastDrawing::default());
        images.image(Some(1), || Some((1, 1))).unwrap();
        window_cache.get_or_create(2, || Some((2, 1))).unwrap();
        caches.trim_window_cache_after_drawing(&window_cache, window(), &first);
        for _ in 0..2 {
            caches.trim_after_drawing(window(), &second);
        }
        assert!(!is_cached(&images.images, 1) && is_cached(&window_cache, 2));
        caches.trim_window_cache_after_drawing(&window_cache, window(), &first);
        assert!(!is_cached(&window_cache, 2));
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
