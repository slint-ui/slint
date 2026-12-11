// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

//! The cache of shaped paragraphs, keyed by item.
//!
//! An entry holds the output of [`shaping`](super::shaping) for one item, and is invalidated by
//! the property dependencies the shaping registered.
//! [`TextLayoutCache::with_shaped`] is only meant to be called through `with_cached_text`, which
//! pairs it with the one shaping function every path must share.

use super::shaping::{ShapedParagraphs, TextSource};
use super::*;

/// Cache entry for one item's shaped paragraphs.
///
/// The glyph geometry only depends on (text, font, wrap, line-height factor, scale factor): the
/// width is applied later by `break_all_lines`, and the fill/stroke/selection brushes only change
/// colors, not positions. So one entry serves measuring, hit-testing and drawing alike -- but
/// only for the wrap mode and line-height factor it was shaped with, because parley bakes the
/// break opportunities into the shaped layout via `WordBreak`/`OverflowWrap`/`TextWrapMode` (see
/// `ranged_builder`), and the line height into the line metrics. The scale factor is the other
/// input baked into the shaping, but it applies to every entry at once and so is handled by the
/// cache as a whole.
struct CachedParagraphs {
    /// `None` after [`TextLayoutCache::sweep`] drops the shaped data while keeping the entry and
    /// its dependency tracker alive.
    shaped: Option<ShapedParagraphs>,
    /// The [`TextLayoutCache::generation`] at which this entry was last served.
    last_used: u32,
}

/// The content widths of a text, and those of its paragraphs to reuse when the text changes.
pub(super) struct CachedContentWidths {
    pub(super) widths: crate::renderer::ContentWidths,
    pub(super) paragraphs: Vec<parley::ContentWidths>,
    pub(super) source: TextSource,
    /// The [`FontContext::font_generation`] the paragraphs were measured with.
    pub(super) font_generation: u64,
}

type InnerTextLayoutCache = crate::item_rendering::ItemCache<CachedParagraphs>;

/// Entry count above which [`TextLayoutCache::sweep`] runs (~4.7KB per entry).
const ENTRY_LIMIT: usize = 1024;

/// Cache for shaped text paragraphs (before line breaking), keyed by ItemRc.
pub struct TextLayoutCache {
    inner: InnerTextLayoutCache,
    /// Caches the result of [`super::text_content_widths`]. No other path can reuse the
    /// paragraphs, because they are shaped without `OverflowWrap::Anywhere`, so only their widths
    /// are kept.
    content_widths: crate::item_rendering::ItemCache<CachedContentWidths>,
    /// Bumped once per rendered frame; entries are stamped with it when served.
    generation: std::cell::Cell<u32>,
    /// Approximate entry count; a stale-high value just triggers one extra sweep.
    entry_count_estimate: std::cell::Cell<usize>,
    /// Estimate above which the next sweep runs; raised when the active set exceeds the limit.
    sweep_threshold: std::cell::Cell<usize>,
    #[cfg(feature = "testing")]
    cache_miss_count: std::cell::Cell<u64>,
    #[cfg(feature = "testing")]
    layout_miss_count: std::cell::Cell<u64>,
    #[cfg(feature = "testing")]
    content_widths_miss_count: std::cell::Cell<u64>,
}

#[allow(clippy::derivable_impls)] // clippy doesn't see the feature = "testing" code
impl Default for TextLayoutCache {
    fn default() -> Self {
        Self {
            inner: Default::default(),
            content_widths: Default::default(),
            generation: Default::default(),
            entry_count_estimate: Default::default(),
            sweep_threshold: std::cell::Cell::new(ENTRY_LIMIT),
            #[cfg(feature = "testing")]
            cache_miss_count: std::cell::Cell::new(0),
            #[cfg(feature = "testing")]
            layout_miss_count: std::cell::Cell::new(0),
            #[cfg(feature = "testing")]
            content_widths_miss_count: std::cell::Cell::new(0),
        }
    }
}

impl TextLayoutCache {
    /// Drops everything shaped for the previous scale factor. Glyph advances are in physical
    /// pixels, so a new scale factor invalidates every entry at once. Called on the way into the
    /// cache rather than when rendering starts, because the layout pass that follows a scale
    /// factor change measures before anything renders.
    pub(super) fn clear_if_scale_factor_changed(&self, window: &crate::api::Window) {
        self.inner.clear_cache_if_scale_factor_changed(window);
        self.content_widths.clear_cache_if_scale_factor_changed(window);
    }
    pub fn component_destroyed(&self, component: crate::item_tree::ItemTreeRef) {
        self.inner.component_destroyed(component);
        self.content_widths.component_destroyed(component);
    }
    pub fn clear_all(&self) {
        self.inner.clear_all();
        self.content_widths.clear_all();
    }

    /// Returns the cached content widths of `item_rc`, computing them on a miss.
    ///
    /// The entry is invalidated by the properties `compute` reads, so it must read the
    /// text, the font request and the line limit itself. The scale factor is handled by
    /// [`Self::clear_if_scale_factor_changed`], which the caller runs first.
    pub(super) fn content_widths(
        &self,
        item_rc: &crate::item_tree::ItemRc,
        font_generation: u64,
        compute: impl FnOnce(Option<(Vec<parley::ContentWidths>, TextSource)>) -> CachedContentWidths,
    ) -> crate::renderer::ContentWidths {
        self.content_widths
            .get_or_update_cache_entry_ref_unless(
                item_rc,
                |previous| {
                    #[cfg(feature = "testing")]
                    self.content_widths_miss_count.set(self.content_widths_miss_count.get() + 1);
                    compute(
                        previous
                            .filter(|entry| entry.font_generation == font_generation)
                            .map(|entry| (entry.paragraphs, entry.source)),
                    )
                },
                |_| false,
            )
            .widths
    }

    /// Marks the beginning of a frame; called once per rendered frame.
    pub fn begin_frame(&self) {
        self.generation.set(self.generation.get().wrapping_add(1));
    }

    /// Drops the shaped data of the entries that were not served in the current or the previous
    /// frame. The entries themselves stay, see [`ItemCache::for_each_mut`].
    ///
    /// [`ItemCache::for_each_mut`]: crate::item_rendering::ItemCache::for_each_mut
    fn sweep(&self) {
        let generation = self.generation.get();
        let mut kept = 0;
        self.inner.for_each_mut(|entry| {
            let keep = generation.wrapping_sub(entry.last_used) <= 1;
            kept += keep as usize;
            if !keep {
                entry.shaped = None;
            }
        });
        self.entry_count_estimate.set(kept);
        self.sweep_threshold.set(ENTRY_LIMIT.max(kept + ENTRY_LIMIT / 2));
    }
}

#[cfg(feature = "testing")]
impl TextLayoutCache {
    pub fn cache_miss_count(&self) -> u64 {
        self.cache_miss_count.get()
    }
    pub fn reset_cache_miss_count(&self) {
        self.cache_miss_count.set(0);
    }
    /// How many times a layout pass had to break the lines of a cached item again rather than
    /// reuse the retained breaking.
    pub fn layout_miss_count(&self) -> u64 {
        self.layout_miss_count.get()
    }
    pub fn reset_layout_miss_count(&self) {
        self.layout_miss_count.set(0);
    }
    /// How many times the content widths of an item had to be shaped rather than served
    /// from the cache.
    pub fn content_widths_miss_count(&self) -> u64 {
        self.content_widths_miss_count.get()
    }
    pub fn reset_content_widths_miss_count(&self) {
        self.content_widths_miss_count.set(0);
    }
    pub(super) fn count_layout_miss(&self) {
        self.layout_miss_count.set(self.layout_miss_count.get() + 1);
    }
}

/// The shaping parameters checked when deciding whether a cached entry can be reused.
pub(super) struct CacheKey {
    pub(super) wrap: TextWrap,
    pub(super) line_height_factor: Option<f32>,
    /// When true, an entry shaped with any line-height factor serves, since the line height can't
    /// change the width.
    pub(super) width_only: bool,
}

impl TextLayoutCache {
    /// Shapes the text of `item_rc` for `key` and runs `f` with mutable access to the cached
    /// [`ShapedParagraphs`], reusing the entry when it matches `key` and none of the properties
    /// `shape` read have changed since.
    ///
    /// `shape` runs inside the entry's dependency tracker, so everything it reads (the text and
    /// the font request, at least) invalidates the entry when it changes.
    pub(super) fn with_shaped<R>(
        &self,
        item_rc: &crate::item_tree::ItemRc,
        key: CacheKey,
        window: &crate::api::Window,
        font_context: &std::cell::RefCell<FontContext>,
        shape: &dyn Fn(Option<ShapedParagraphs>) -> ShapedParagraphs,
        f: impl FnOnce(&mut ShapedParagraphs) -> R,
    ) -> R {
        self.clear_if_scale_factor_changed(window);
        let font_generation = font_context.borrow().font_generation;

        // Sweep before this item's entry is borrowed and blocks `for_each_mut`'s access.
        if self.entry_count_estimate.get() > self.sweep_threshold.get() {
            self.sweep();
        }

        // Shaped geometry must never be mixed across wrap modes or line-height factors, and the
        // entry only holds one of each at a time, so a mismatching one is reshaped.
        let mut entry = self.inner.get_or_update_cache_entry_ref_unless(
            item_rc,
            |previous| {
                #[cfg(feature = "testing")]
                self.cache_miss_count.set(self.cache_miss_count.get() + 1);
                self.entry_count_estimate.set(self.entry_count_estimate.get() + 1);
                let previous = previous
                    .and_then(|entry| entry.shaped)
                    .filter(|shaped| shaped.font_generation == font_generation);
                CachedParagraphs {
                    shaped: Some(shape(previous)),
                    last_used: 0, // stamped right below, for both a hit and this miss
                }
            },
            |entry| {
                entry.shaped.as_ref().is_none_or(|shaped| {
                    shaped.source.builder.text_wrap != key.wrap
                        || (!key.width_only
                            && shaped.source.builder.line_height_factor != key.line_height_factor)
                        || shaped.font_generation != font_generation
                })
            },
        );
        entry.last_used = self.generation.get();
        f(entry.shaped.as_mut().expect("freshly populated if absent"))
    }
}
