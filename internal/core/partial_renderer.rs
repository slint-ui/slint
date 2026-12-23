// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

//! Module for a renderer proxy that tries to render only the parts of the tree that have changed.
//!
//! This is the way the partial renderer work:
//!
//! 1. [`PartialRenderer::compute_dirty_regions`] will go over the items and try to compute the region that needs to be repainted.
//!    If either the bounding box has changed, or the PropertyTracker that tracks the rendering properties is dirty, then the
//!    region is marked dirty.
//!    That pass also register dependencies on every geometry, and on the non-dirty property trackers.
//! 2. The Renderer calls [`PartialRenderer::filter_item`] For most items.
//!    This assume that the cached geometry was requested in the previous step. So it will not register new dependencies.
//! 3. Then the renderer calls the rendering function for each item that needs to be rendered.
//!    This register dependencies only on the painting tracker.
//!

use crate::Coord;
use crate::item_rendering::{
    ItemRenderer, ItemRendererFeatures, RenderBorderRectangle, RenderImage, RenderRectangle,
    RenderText,
};
use crate::item_tree::ItemWeak;
use crate::item_tree::{ItemTreeRc, ItemTreeWeak, ItemVisitorResult, ParentItemTraversalMode};
#[cfg(feature = "path")]
use crate::items::Path;
use crate::items::{
    BackdropBlur, BoxShadow, Clip, ItemRc, ItemRef, Layer, Opacity, RenderingResult, TextInput,
};
#[cfg(feature = "experimental")]
use crate::items::{Flickable, Orientation};
use crate::lengths::{
    ItemTransform, LogicalBorderRadius, LogicalPoint, LogicalPx, LogicalRect, LogicalSize,
    LogicalVector, ScaleFactor,
};
use crate::properties::{PropertyDirtyHandler, PropertyTracker};
use crate::split_precision_number_pair::SplitPrecisionNumberPair;
use crate::window::WindowAdapter;
use alloc::boxed::Box;
use alloc::rc::{Rc, Weak};
use core::cell::{Cell, RefCell};
use core::ops::ControlFlow;
use core::pin::Pin;
#[cfg(feature = "experimental")]
#[allow(unused)]
use num_traits::Float;

/// This structure must be present in items that are Rendered and contains information.
/// Used by the backend.
#[derive(Default, Debug)]
#[repr(C)]
pub struct CachedRenderingData {
    /// Used and modified by the backend, should be initialized to 0 by the user code
    pub(crate) cache_index: Cell<usize>,
    /// Used and modified by the backend, should be initialized to 0 by the user code.
    /// The backend compares this generation against the one of the cache to verify
    /// the validity of the cache_index field.
    pub(crate) cache_generation: Cell<usize>,
}

impl CachedRenderingData {
    /// This function can be used to remove an entry from the rendering cache for a given item, if it
    /// exists, i.e. if any data was ever cached. This is typically called by the graphics backend's
    /// implementation of the release_item_graphics_cache function.
    fn release(
        &self,
        cache: &mut PartialRendererCache,
    ) -> Option<CachedItemBoundingBoxAndTransform> {
        if self.cache_generation.get() == cache.generation() {
            let index = self.cache_index.get();
            self.cache_generation.set(0);
            Some(cache.remove(index).data)
        } else {
            None
        }
    }

    /// Return the value if it is in the cache
    fn get_entry<'a>(
        &self,
        cache: &'a mut PartialRendererCache,
    ) -> Option<&'a mut PartialRenderingCachedData> {
        let index = self.cache_index.get();
        if self.cache_generation.get() == cache.generation() { cache.get_mut(index) } else { None }
    }
}

/// After rendering an item, we cache the geometry and the transform it applies to
/// children.
///
/// `sibling_index` (the item's rank among all its z-ordered siblings when it was last
/// visited; compared in `compute_dirty_regions` against the rank counted over the items
/// that already had a cache entry, so appearing siblings don't shift it) is a `u16` stored
/// in each variant, so it fits the enum's padding without growing the cache entry on 32- or
/// 64-bit. It is excluded from geometry comparisons.
///
/// `subtree_may_overflow` is clear only when it's safe to assume that no descendant reaches
/// outside the item's bounding rect, so the bounding rect covers the item's whole subtree.
/// When it is set, a descendant may reach outside, or it isn't known.
/// It is a `bool` in each variant for the same reason as `sibling_index`.
///
/// **TODO:** `subtree_may_overflow` is in the wrong place. It isn't geometry, and every
/// place that replaces the geometry has to carry it over. It belongs in
/// `PartialRenderingCachedData`.
/// It stays here because this enum's padding is free, while a new field in
/// `PartialRenderingCachedData` has no spare bytes to use and grows every cache entry.
/// Move it once `PartialRenderingCachedData` can reuse the unused bytes of this enum.
#[derive(Clone)]
pub enum CachedItemBoundingBoxAndTransform {
    /// A regular item with a translation
    RegularItem {
        /// The item's bounding rect relative to its parent.
        bounding_rect: LogicalRect,
        /// The item's offset relative to its parent.
        offset: LogicalVector,
        sibling_index: u16,
        subtree_may_overflow: bool,
    },
    /// An item such as Rotate that defines an additional transformation
    ItemWithTransform {
        /// The item's bounding rect relative to its parent.
        bounding_rect: LogicalRect,
        /// The item's transform to apply to children.
        transform: Box<ItemTransform>,
        sibling_index: u16,
        subtree_may_overflow: bool,
    },
    /// A clip item.
    ClipItem {
        /// The item's geometry relative to its parent.
        geometry: LogicalRect,
        sibling_index: u16,
        subtree_may_overflow: bool,
    },
}

impl CachedItemBoundingBoxAndTransform {
    fn bounding_rect(&self) -> &LogicalRect {
        match self {
            CachedItemBoundingBoxAndTransform::RegularItem { bounding_rect, .. } => bounding_rect,
            CachedItemBoundingBoxAndTransform::ItemWithTransform { bounding_rect, .. } => {
                bounding_rect
            }
            CachedItemBoundingBoxAndTransform::ClipItem { geometry, .. } => geometry,
        }
    }

    fn transform(&self) -> ItemTransform {
        match self {
            CachedItemBoundingBoxAndTransform::RegularItem { offset, .. } => {
                ItemTransform::translation(offset.x as f32, offset.y as f32)
            }
            CachedItemBoundingBoxAndTransform::ItemWithTransform { transform, .. } => **transform,
            CachedItemBoundingBoxAndTransform::ClipItem { geometry, .. } => {
                ItemTransform::translation(geometry.origin.x as f32, geometry.origin.y as f32)
            }
        }
    }

    fn sibling_index(&mut self) -> &mut u16 {
        match self {
            CachedItemBoundingBoxAndTransform::RegularItem { sibling_index, .. }
            | CachedItemBoundingBoxAndTransform::ItemWithTransform { sibling_index, .. }
            | CachedItemBoundingBoxAndTransform::ClipItem { sibling_index, .. } => sibling_index,
        }
    }

    fn subtree_may_overflow_mut(&mut self) -> &mut bool {
        match self {
            CachedItemBoundingBoxAndTransform::RegularItem { subtree_may_overflow, .. }
            | CachedItemBoundingBoxAndTransform::ItemWithTransform {
                subtree_may_overflow, ..
            }
            | CachedItemBoundingBoxAndTransform::ClipItem { subtree_may_overflow, .. } => {
                subtree_may_overflow
            }
        }
    }

    fn subtree_may_overflow(&self) -> bool {
        match self {
            CachedItemBoundingBoxAndTransform::RegularItem { subtree_may_overflow, .. }
            | CachedItemBoundingBoxAndTransform::ItemWithTransform {
                subtree_may_overflow, ..
            }
            | CachedItemBoundingBoxAndTransform::ClipItem { subtree_may_overflow, .. } => {
                *subtree_may_overflow
            }
        }
    }

    /// Compare the geometry (bounding rect, transform, clip), ignoring `sibling_index`.
    fn same_geometry(&self, other: &Self) -> bool {
        use CachedItemBoundingBoxAndTransform::*;
        match (self, other) {
            (
                RegularItem { bounding_rect: a, offset: oa, .. },
                RegularItem { bounding_rect: b, offset: ob, .. },
            ) => a == b && oa == ob,
            (
                ItemWithTransform { bounding_rect: a, transform: ta, .. },
                ItemWithTransform { bounding_rect: b, transform: tb, .. },
            ) => a == b && ta == tb,
            (ClipItem { geometry: a, .. }, ClipItem { geometry: b, .. }) => a == b,
            _ => false,
        }
    }

    /// Returns how far `other` moved from this geometry, if it only moved.
    #[cfg(feature = "experimental")]
    fn moved_to(&self, other: &Self) -> Option<LogicalVector> {
        use CachedItemBoundingBoxAndTransform::*;
        match (self, other) {
            (
                RegularItem { bounding_rect: a, offset: oa, .. },
                RegularItem { bounding_rect: b, offset: ob, .. },
            ) => {
                let delta = *ob - *oa;
                (a.translate(delta) == *b).then_some(delta)
            }
            _ => None,
        }
    }

    fn new<T: ItemRendererFeatures>(
        item_rc: &ItemRc,
        window_adapter: &Rc<dyn WindowAdapter>,
        sibling_index: u16,
    ) -> Self {
        let geometry = item_rc.geometry();

        if item_rc.borrow().as_ref().clips_children() {
            return Self::ClipItem { geometry, sibling_index, subtree_may_overflow: false };
        }

        let bounding_rect = item_rc.bounding_rect(&geometry, window_adapter);

        if let Some(complex_child_transform) = (T::SUPPORTS_TRANSFORMATIONS
            && window_adapter.renderer().supports_transformations())
        .then(|| item_rc.children_transform())
        .flatten()
        {
            Self::ItemWithTransform {
                bounding_rect,
                transform: complex_child_transform
                    .then_translate(geometry.origin.to_vector().cast())
                    .into(),
                sibling_index,
                subtree_may_overflow: false,
            }
        } else {
            Self::RegularItem {
                bounding_rect,
                offset: geometry.origin.to_vector(),
                sibling_index,
                subtree_may_overflow: false,
            }
        }
    }
}

/// What a partial renderer shares with the trackers of its items.
#[derive(Default)]
struct TrackedWindow {
    /// The cache entry indexes of the items whose trackers got dirty since the last frame.
    // TODO: Maybe use range-based indexing, such as the `range-set-blaze` crate,
    // because the indexes of items that change together are often consecutive.
    changed: RefCell<alloc::vec::Vec<u32>>,
    /// Set when the item trees changed, so the next frame must walk all items.
    needs_full_walk: Cell<bool>,
    window_adapter: RefCell<Option<Weak<dyn WindowAdapter>>>,
    /// While a frame is built, a change waits for the next frame instead of requesting one,
    /// like the window's redraw tracker.
    in_frame: Cell<bool>,
}

crate::thread_local! {
    /// The state of all partial renderers on this thread, by window id.
    static WINDOWS: RefCell<slab::Slab<TrackedWindow>>
        = const { RefCell::new(slab::Slab::new()) }
}

/// The key of a [`TrackedWindow`] in [`WINDOWS`].
type WindowId = u32;

/// Runs `f` on the [`TrackedWindow`] with the id `window`, or returns `None` when it is gone.
fn with_window<R>(window: WindowId, f: impl FnOnce(&TrackedWindow) -> R) -> Option<R> {
    WINDOWS.with(|windows| windows.borrow().get(window as usize).map(f))
}

/// Applies `change` to the window, then asks for a redraw unless a frame is being built.
/// The redraw is requested after the lookup, because it may create or drop windows.
fn notify_window(window: WindowId, change: impl FnOnce(&TrackedWindow)) {
    let adapter = with_window(window, |window| {
        change(window);
        if window.in_frame.get() {
            None
        } else {
            window.window_adapter.borrow().as_ref().and_then(Weak::upgrade)
        }
    });
    if let Some(Some(adapter)) = adapter {
        adapter.request_redraw();
    }
}

/// Marks the frame of a [`PartialRenderer`] as built while it lives.
struct FrameGuard(WindowId);

impl FrameGuard {
    fn new(window: WindowId) -> Self {
        with_window(window, |window| window.in_frame.set(true));
        Self(window)
    }
}

impl Drop for FrameGuard {
    fn drop(&mut self) {
        with_window(self.0, |window| window.in_frame.set(false));
    }
}

/// Which window, and which cache entry of it, a tracker reports.
/// It takes the padding of a tracker: 7 bytes on 64-bit targets, 3 bytes on 32-bit targets.
/// The window id is the key of its [`TrackedWindow`] in [`WINDOWS`].
#[cfg(target_pointer_width = "64")]
type CacheKey = SplitPrecisionNumberPair<7>;
#[cfg(target_pointer_width = "32")]
type CacheKey = SplitPrecisionNumberPair<3>;
#[cfg(not(any(target_pointer_width = "32", target_pointer_width = "64")))]
compile_error!("the partial renderer's tracker key needs a 32-bit or 64-bit target");

/// Puts the item of a cache entry on the changed list when its tracker goes dirty.
/// The largest entry index of a window stands for all entries that don't fit,
/// and makes the next frame walk all items.
struct ChangeHandler(CacheKey);

impl PropertyDirtyHandler for ChangeHandler {
    fn notify(self: Pin<&Self>) {
        let (window, index) = self.0.split();
        notify_window(window, |window_state| {
            if Some(index) == CacheKey::max_right(window) {
                window_state.needs_full_walk.set(true);
            } else {
                window_state.changed.borrow_mut().push(index);
            }
        });
    }
}

/// Something that decides which items exist changed, such as a `for` model or an `if`.
/// The next frame walks all items.
/// Only the window of the key is used.
struct StructureHandler(CacheKey);

impl PropertyDirtyHandler for StructureHandler {
    fn notify(self: Pin<&Self>) {
        notify_window(self.0.split().0, |window| window.needs_full_walk.set(true));
    }
}

type ChangeTracker = PropertyTracker<false, ChangeHandler>;
type StructureTracker = PropertyTracker<false, StructureHandler>;

/// Whether `item` is a child of a `Flickable`, which a scroll moves.
#[cfg(feature = "experimental")]
fn is_flickable_content(item: &ItemRc) -> bool {
    item.parent_item(ParentItemTraversalMode::StopAtPopups)
        .is_some_and(|parent| ItemRef::downcast_pin::<Flickable>(parent.borrow()).is_some())
}

/// Adds to `region` everything in `screen` outside of `viewport`.
#[cfg(feature = "experimental")]
fn add_outside(region: &mut DirtyRegion, screen: LogicalRect, viewport: LogicalRect) {
    let viewport = viewport.intersection(&screen).unwrap_or_default();
    let (top, bottom) = (viewport.min_y(), viewport.max_y());
    region.add_box(euclid::Box2D::new(screen.min(), euclid::point2(screen.max_x(), top)));
    region.add_box(euclid::Box2D::new(euclid::point2(screen.min_x(), bottom), screen.max()));
    region.add_box(euclid::Box2D::new(
        euclid::point2(screen.min_x(), top),
        euclid::point2(viewport.min_x(), bottom),
    ));
    region.add_box(euclid::Box2D::new(
        euclid::point2(viewport.max_x(), top),
        euclid::point2(screen.max_x(), bottom),
    ));
}

/// Adds to `region` the part of `viewport` that no pixel moves into when the pixels move by `delta`.
#[cfg(feature = "experimental")]
fn add_exposed(region: &mut DirtyRegion, viewport: LogicalRect, delta: LogicalVector) {
    let zero = 0 as Coord;
    if delta.x != zero && delta.y != zero {
        region.add_rect(viewport);
        return;
    }
    let (min, max) = (viewport.min(), viewport.max());
    let exposed = if delta.y < zero {
        euclid::Box2D::new(euclid::point2(min.x, (max.y + delta.y).max(min.y)), max)
    } else if delta.y > zero {
        euclid::Box2D::new(min, euclid::point2(max.x, (min.y + delta.y).min(max.y)))
    } else if delta.x < zero {
        euclid::Box2D::new(euclid::point2((max.x + delta.x).max(min.x), min.y), max)
    } else {
        euclid::Box2D::new(min, euclid::point2((min.x + delta.x).min(max.x), max.y))
    };
    region.add_box(exposed);
}

/// Marks the ancestors of `item` as `subtree_may_overflow`, going up from its parent.
///
/// With `stop_at_first_fit`, `rect` is in the coordinates of `item`'s parent.
/// The walk marks the ancestors that don't cover `rect` and stops at the first one that does:
/// that ancestor's own check against its parent covers the rest.
/// Without it, the walk marks all the ancestors and ignores `rect`.
/// A clip item ends the walk either way, since it clips its descendants.
fn propagate_may_overflow(
    cache: &mut PartialRendererCache,
    item: &ItemRc,
    mut rect: LogicalRect,
    stop_at_first_fit: bool,
) {
    let mut current = item.clone();
    while !(stop_at_first_fit && rect.is_empty()) {
        let Some((parent, entry)) =
            current.parent_item(ParentItemTraversalMode::StopAtPopups).and_then(|parent| {
                let entry = parent.borrow().cached_rendering_data_offset().get_entry(cache)?;
                Some((parent, entry))
            })
        else {
            return;
        };
        if matches!(entry.data, CachedItemBoundingBoxAndTransform::ClipItem { .. }) {
            return;
        }
        rect = entry.data.transform().outer_transformed_rect(&rect.cast()).cast();
        if stop_at_first_fit && entry.data.bounding_rect().contains_rect(&rect) {
            return;
        }
        *entry.data.subtree_may_overflow_mut() = true;
        current = parent;
    }
}

// The key fits in the padding of a tracker, so that the handlers don't make it any bigger.
const _: () = assert!(
    core::mem::size_of::<ChangeTracker>() == core::mem::size_of::<PropertyTracker<false, ()>>()
        && core::mem::size_of::<StructureTracker>()
            == core::mem::size_of::<PropertyTracker<false, ()>>()
);

/// A tracker that reports the cache entry `index` of `window`.
fn new_change_tracker(window: WindowId, index: usize) -> Pin<Box<ChangeTracker>> {
    let max_index = CacheKey::max_right(window).expect("checked when the window is created");
    let index = match u32::try_from(index) {
        Ok(index) if index < max_index => index,
        _ => {
            crate::thread_local! { static WARNED: Cell<bool> = const { Cell::new(false) } }
            if !WARNED.with(|warned| warned.replace(true)) {
                const MESSAGE: &str = "Slint: more items than the partial renderer can track \
                    one by one, a change to one of them makes the next frame walk all items";
                // Core has no warning level without the `log` crate.
                #[cfg(feature = "log")]
                log::warn!("{MESSAGE}");
                #[cfg(not(feature = "log"))]
                crate::debug_log!("{MESSAGE}");
            }
            max_index
        }
    };
    let key = CacheKey::new(window, index).expect("the index is at most the maximum");
    Box::pin(ChangeTracker::new_with_dirty_handler(ChangeHandler(key)))
}

fn new_structure_tracker(window: WindowId) -> Pin<Box<StructureTracker>> {
    let key = CacheKey::new(window, 0).expect("every window has an entry index 0");
    Box::pin(StructureTracker::new_with_dirty_handler(StructureHandler(key)))
}

struct PartialRenderingCachedData {
    /// The item that this entry caches.
    item: ItemWeak,
    /// The geometry of the item as it was previously rendered.
    pub data: CachedItemBoundingBoxAndTransform,
    /// Tracks the properties that painting the item reads, to evaluate whether the item needs to be re-rendered
    pub painting_tracker: Option<Pin<Box<ChangeTracker>>>,
    /// Tracks the properties that `data` was computed from.
    pub geometry_tracker: Option<Pin<Box<ChangeTracker>>>,
}
impl PartialRenderingCachedData {
    fn new(data: CachedItemBoundingBoxAndTransform, item: ItemWeak) -> Self {
        Self { item, data, painting_tracker: None, geometry_tracker: None }
    }
}

/// The cache that needs to be held by the Window for the partial rendering
struct PartialRendererCache {
    slab: slab::Slab<PartialRenderingCachedData>,
    generation: usize,
    /// The [`TrackedWindow`] of this cache.
    window: WindowId,
    /// Per ItemTree (keyed by its instance pointer), the union of the clipped screen-space
    /// regions of the tree's own items, as of the tree's last visit by
    /// [`PartialRenderer::compute_dirty_regions`]. Nested trees have their own entry.
    /// When a tree is destroyed, this is the region that needs to be repainted
    /// (see [`PartialRenderingState::free_graphics_resources`]).
    tree_screen_rects: alloc::collections::BTreeMap<usize, LogicalRect>,
}

impl Default for PartialRendererCache {
    fn default() -> Self {
        Self {
            slab: Default::default(),
            generation: 1,
            window: WINDOWS.with(|windows| {
                let mut windows = windows.borrow_mut();
                let window = WindowId::try_from(windows.vacant_key())
                    .ok()
                    .filter(|&window| CacheKey::max_right(window).is_some())
                    .expect("too many partial renderers");
                windows.insert(TrackedWindow::default());
                window
            }),
            tree_screen_rects: Default::default(),
        }
    }
}

impl Drop for PartialRendererCache {
    fn drop(&mut self) {
        let _ = WINDOWS.try_with(|windows| windows.borrow_mut().try_remove(self.window as usize));
    }
}

impl PartialRendererCache {
    /// Returns the generation of the cache. The generation starts at 1 and is increased
    /// whenever the cache is cleared, for example when the GL context is lost.
    pub fn generation(&self) -> usize {
        self.generation
    }

    /// Retrieves a mutable reference to the cached graphics data at index.
    pub fn get_mut(&mut self, index: usize) -> Option<&mut PartialRenderingCachedData> {
        self.slab.get_mut(index)
    }

    /// Inserts data into the cache and returns the index for retrieval later.
    pub fn insert(&mut self, data: PartialRenderingCachedData) -> usize {
        self.slab.insert(data)
    }

    /// The item of the entry at `index`, if it is still alive.
    fn item_at(&self, index: usize) -> Option<ItemRc> {
        self.slab.get(index).and_then(|entry| entry.item.upgrade())
    }

    /// The index that the next [`Self::insert`] returns.
    pub fn next_index(&self) -> usize {
        self.slab.vacant_key()
    }

    /// Removes the cached graphics data at the given index.
    pub fn remove(&mut self, index: usize) -> PartialRenderingCachedData {
        self.slab.remove(index)
    }

    /// Merges `rect` into the screen region of the item tree identified by `tree_key`.
    fn add_tree_screen_rect(&mut self, tree_key: usize, rect: &LogicalRect) {
        if !rect.is_empty() {
            let acc = self.tree_screen_rects.entry(tree_key).or_default();
            *acc = acc.union(rect);
        }
    }

    /// Removes all entries from the cache and increases the cache's generation count, so
    /// that stale index access can be avoided.
    pub fn clear(&mut self) {
        self.slab.clear();
        self.generation += 1;
        self.tree_screen_rects.clear();
        with_window(self.window, |window| {
            window.changed.take();
            window.needs_full_walk.set(true);
        });
    }
}

/// A region composed of a few rectangles that need to be redrawn.
#[derive(Default, Clone)]
pub struct DirtyRegion {
    rectangles: [euclid::Box2D<Coord, LogicalPx>; Self::MAX_COUNT],
    count: usize,
}

impl core::fmt::Debug for DirtyRegion {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{:?}", &self.rectangles[..self.count])
    }
}

impl DirtyRegion {
    /// The maximum number of rectangles that can be stored in a DirtyRegion
    pub const MAX_COUNT: usize = 3;

    /// An iterator over the part of the region (they can overlap)
    pub fn iter(&self) -> impl Iterator<Item = euclid::Box2D<Coord, LogicalPx>> + '_ {
        (0..self.count).map(|x| self.rectangles[x])
    }

    /// Add a rectangle to the region.
    ///
    /// Note that if the region becomes too complex, it might be simplified by being bigger than the actual union.
    pub fn add_rect(&mut self, rect: LogicalRect) {
        self.add_box(rect.to_box2d());
    }

    /// Add a box to the region
    ///
    /// Note that if the region becomes too complex, it might be simplified by being bigger than the actual union.
    pub fn add_box(&mut self, b: euclid::Box2D<Coord, LogicalPx>) {
        if b.is_empty() {
            return;
        }
        let mut i = 0;
        while i < self.count {
            let r = &self.rectangles[i];
            if r.contains_box(&b) {
                // the rectangle is already in the union
                return;
            } else if b.contains_box(r) {
                self.rectangles.swap(i, self.count - 1);
                self.count -= 1;
                continue;
            }
            i += 1;
        }

        if self.count < Self::MAX_COUNT {
            self.rectangles[self.count] = b;
            self.count += 1;
        } else {
            let best_merge = (0..self.count)
                .map(|i| (i, self.rectangles[i].union(&b).area() - self.rectangles[i].area()))
                .min_by(|a, b| PartialOrd::partial_cmp(&a.1, &b.1).unwrap())
                .expect("There should always be rectangles")
                .0;
            self.rectangles[best_merge] = self.rectangles[best_merge].union(&b);
        }
    }

    /// Make an union of two regions.
    ///
    /// Note that if the region becomes too complex, it might be simplified by being bigger than the actual union
    #[must_use]
    pub fn union(&self, other: &Self) -> Self {
        let mut s = self.clone();
        for o in other.iter() {
            s.add_box(o)
        }
        s
    }

    /// Bounding rectangle of the region.
    #[must_use]
    pub fn bounding_rect(&self) -> LogicalRect {
        self.iter().reduce(|a, b| a.union(&b)).map(|r| r.to_rect()).unwrap_or_default()
    }

    /// Intersection of a region and a rectangle.
    #[must_use]
    pub fn intersection(&self, other: LogicalRect) -> DirtyRegion {
        let mut ret = self.clone();
        let other = other.to_box2d();
        let mut i = 0;
        while i < ret.count {
            if let Some(x) = ret.rectangles[i].intersection(&other) {
                ret.rectangles[i] = x;
            } else {
                ret.count -= 1;
                ret.rectangles.swap(i, ret.count);
                continue;
            }
            i += 1;
        }
        ret
    }

    fn draw_intersects(&self, clipped_geom: LogicalRect) -> bool {
        let b = clipped_geom.to_box2d();
        self.iter().any(|r| r.intersects(&b))
    }
}

impl From<LogicalRect> for DirtyRegion {
    fn from(value: LogicalRect) -> Self {
        let mut s = Self::default();
        s.add_rect(value);
        s
    }
}

/// This enum describes which parts of the buffer passed to the `SoftwareRenderer` may be re-used to speed up painting.
// FIXME: #[non_exhaustive] #3023
#[derive(PartialEq, Eq, Debug, Clone, Default, Copy)]
pub enum RepaintBufferType {
    #[default]
    /// The full window is always redrawn. No attempt at partial rendering will be made.
    NewBuffer,
    /// Only redraw the parts that have changed since the previous call to render().
    ///
    /// This variant assumes that the same buffer is passed on every call to render() and
    /// that it still contains the previously rendered frame.
    ReusedBuffer,

    /// Redraw the part that have changed since the last two frames were drawn.
    ///
    /// This is used when using double buffering and swapping of the buffers.
    SwappedBuffers,
}

/// Map `rect` (relative to its parent) to screen space through `transform` and clip it
/// to `clip_rect`. Returns `None` when nothing of the rectangle is visible.
fn clipped_screen_rect(
    rect: &LogicalRect,
    transform: &ItemTransform,
    clip_rect: &LogicalRect,
) -> Option<LogicalRect> {
    screen_rect(rect, transform)?.intersection(clip_rect)
}

/// Map `rect` (relative to its parent) to screen space through `transform`.
fn screen_rect(rect: &LogicalRect, transform: &ItemTransform) -> Option<LogicalRect> {
    #[cfg(not(slint_int_coord))]
    if !rect.origin.is_finite() {
        // Account for NaN
        return None;
    }

    if rect.is_empty() {
        return None;
    }
    let rect = rect.cast();
    // Fast path for the common case of a pure translation, so that the per-item,
    // per-frame calls of `compute_dirty_regions` skip the four-corner transform.
    let transformed =
        if (transform.m11, transform.m12, transform.m21, transform.m22) == (1., 0., 0., 1.) {
            rect.translate(euclid::vec2(transform.m31, transform.m32))
        } else {
            transform.outer_transformed_rect(&rect)
        };
    Some(transformed.cast())
}

/// The screen region that a clipping item and its children can change in, covering the item's
/// old and new positions.
/// `parent_to_screen` holds the transforms of the item's parent to the screen, as `(new, old)`,
/// where `old` is `None` for an item without a previous position,
/// and `screen_clip` is the screen region that the item is already clipped to.
fn clipped_item_dirty_region(
    item_geometry: &CachedItemBoundingBoxAndTransform,
    (new_parent_to_screen, old_parent_to_screen): (ItemTransform, Option<ItemTransform>),
    screen_clip: &LogicalRect,
) -> LogicalRect {
    let CachedItemBoundingBoxAndTransform::ClipItem { geometry, .. } = item_geometry else {
        return *screen_clip;
    };
    let to_screen = |transform: ItemTransform| -> LogicalRect {
        transform.outer_transformed_rect(&geometry.cast()).cast()
    };
    let new_clip = to_screen(new_parent_to_screen);
    let clip = match old_parent_to_screen {
        Some(old_parent_to_screen) => new_clip.union(&to_screen(old_parent_to_screen)),
        None => new_clip,
    };
    screen_clip.intersection(&clip).unwrap_or_default()
}

/// Put this structure in the renderer to help with partial rendering
///
/// This is constructed from a [`PartialRenderingState`]
pub struct PartialRenderer<'a, T> {
    cache: &'a RefCell<PartialRendererCache>,
    /// The region of the screen which is considered dirty and that should be repainted
    pub dirty_region: DirtyRegion,
    /// The actual renderer which the drawing call will be forwarded to
    pub actual_renderer: T,
    /// The window adapter the renderer is rendering into.
    pub window_adapter: Rc<dyn WindowAdapter>,
    /// What each `BackdropBlur` item reads, including the parts outside of its clip,
    /// see [`Self::expand_to_backdrop_blurs`].
    backdrop_blurs: alloc::vec::Vec<LogicalRect>,
    /// The axis of the window that the renderer can scroll along, if it can scroll.
    /// Set it before computing the dirty regions.
    #[cfg(feature = "experimental")]
    pub scroll_axis: Option<Orientation>,
    /// How far, in physical pixels, the dirty regions took the window to be scrolled.
    /// The renderer scrolls what it already rendered by this before it draws the dirty regions.
    #[cfg(feature = "experimental")]
    pub scroll: Option<euclid::default::Vector2D<i32>>,
    /// The scroll of [`Self::scroll`], in logical pixels.
    #[cfg(feature = "experimental")]
    scroll_delta: LogicalVector,
    _frame: FrameGuard,
}

impl<'a, T: ItemRenderer + ItemRendererFeatures> PartialRenderer<'a, T> {
    /// Create a new PartialRenderer
    fn new(
        cache: &'a RefCell<PartialRendererCache>,
        initial_dirty_region: DirtyRegion,
        actual_renderer: T,
    ) -> Self {
        let window_adapter = actual_renderer.window().window_adapter();
        let window = cache.borrow().window;
        with_window(window, |window| {
            window.window_adapter.replace(Some(Rc::downgrade(&window_adapter)))
        });
        Self {
            cache,
            dirty_region: initial_dirty_region,
            actual_renderer,
            window_adapter,
            backdrop_blurs: Default::default(),
            #[cfg(feature = "experimental")]
            scroll_axis: None,
            #[cfg(feature = "experimental")]
            scroll: None,
            #[cfg(feature = "experimental")]
            scroll_delta: LogicalVector::zero(),
            _frame: FrameGuard::new(window),
        }
    }

    /// Visit the tree of item and compute what are the dirty regions
    pub fn compute_dirty_regions(
        &mut self,
        component: &ItemTreeRc,
        origin: LogicalPoint,
        size: LogicalSize,
    ) {
        #[derive(Clone, Copy)]
        struct ComputeDirtyRegionState {
            transform_to_screen: ItemTransform,
            old_transform_to_screen: ItemTransform,
            clipped: LogicalRect,
            must_refresh_children: bool,
            /// Depth of the item in the tree, used to index `sibling_counters`.
            depth: usize,
        }

        // Two counters per tree depth to give each item its rank among its z-ordered siblings.
        // `.0` counts every visited item and is what gets stored in the cache entry; `.1`
        // counts only the items that already have a cache entry and is what the stored rank
        // is compared against. New items are skipped in the comparison rank so that an
        // appearing sibling does not shift the ranks of the existing items (their overlap
        // with the new sibling is covered by the new item's own dirty rect), while two
        // existing items can never trade places without at least one comparison rank
        // changing.
        let sibling_counters = RefCell::new(alloc::vec::Vec::<(u16, u16)>::new());

        impl ComputeDirtyRegionState {
            /// Adjust transform_to_screen and old_transform_to_screen to map from item coordinates
            /// to the screen when using it on a child, specified by its children transform.
            fn adjust_transforms_for_child(
                &mut self,
                children_transform: &ItemTransform,
                old_children_transform: &ItemTransform,
            ) {
                self.transform_to_screen = children_transform.then(&self.transform_to_screen);
                self.old_transform_to_screen =
                    old_children_transform.then(&self.old_transform_to_screen);
            }
        }

        let window = self.cache.borrow().window;
        crate::item_tree::visit_items(
            component,
            crate::item_tree::TraversalOrder::BackToFront,
            |component, item, index, state| {
                let mut new_state = *state;
                let item_rc = ItemRc::new(component.clone(), index);

                let my_sibling_index = {
                    let depth = state.depth;
                    let mut counters = sibling_counters.borrow_mut();
                    if counters.len() <= depth + 1 {
                        counters.resize(depth + 2, (0, 0));
                    }
                    counters[depth + 1] = (0, 0); // this item's children restart at zero
                    let idx = counters[depth].0;
                    counters[depth].0 = idx.saturating_add(1);
                    idx
                };
                new_state.depth = state.depth + 1;

                // The index that the entry of this item has, or gets below.
                let entry_index = {
                    let mut cache = self.cache.borrow_mut();
                    let rendering_data = item.cached_rendering_data_offset();
                    if rendering_data.get_entry(&mut cache).is_some() {
                        rendering_data.cache_index.get()
                    } else {
                        cache.next_index()
                    }
                };
                let (geometry_tracker, mut new_geom) =
                    self.evaluate_geometry(window, &item_rc, entry_index, my_sibling_index);

                // The region the item covers on screen. It is merged into the owning
                // tree's entry in `tree_screen_rects` so that destroying the tree can
                // repaint that region (see `PartialRenderingState::free_graphics_resources`),
                // and it doubles as the item's current-position dirty rect in the branches
                // below.
                let new_screen_rect = clipped_screen_rect(
                    new_geom.bounding_rect(),
                    &state.transform_to_screen,
                    &state.clipped,
                )
                .unwrap_or_default();

                let rendering_data = item.cached_rendering_data_offset();
                let mut cache = self.cache.borrow_mut();

                let tree_key = vtable::VRef::as_ptr(crate::item_tree::ItemTreeRc::borrow(component))
                    .as_ptr() as usize;
                if index == 0
                    && let Some(acc) = cache.tree_screen_rects.get_mut(&tree_key)
                {
                    // Entering the tree: rebuild its screen region from this pass's visits.
                    *acc = LogicalRect::default();
                }
                cache.add_tree_screen_rect(tree_key, &new_screen_rect);
                if T::SUPPORTS_BACKDROP_BLUR
                    && !new_screen_rect.is_empty()
                    && ItemRef::downcast_pin::<BackdropBlur>(item).is_some()
                    && let Some(sampled) =
                        screen_rect(new_geom.bounding_rect(), &state.transform_to_screen)
                {
                    self.backdrop_blurs.push(sampled);
                }

                match rendering_data.get_entry(&mut cache) {
                    Some(PartialRenderingCachedData {
                        data: cached_geom,
                        painting_tracker,
                        geometry_tracker: cached_geometry_tracker,
                        ..
                    }) => {
                        *cached_geometry_tracker = Some(geometry_tracker);
                        let rendering_dirty =
                            painting_tracker.as_ref().is_some_and(|tr| tr.is_dirty());

                        // Repaint when the rank among the previously known siblings changed,
                        // in either direction: two items cannot trade places in the stacking
                        // order with both comparison ranks unchanged, and since an overlap is
                        // within both items' rects, repainting the changed one(s) covers it.
                        // Only a decrease is not enough: in a permutation of three or more
                        // items a pair can flip while one member keeps its rank and the other
                        // only rises. A saturated rank (>65535 siblings) always repaints.
                        let comparison_sibling_index = {
                            let mut counters = sibling_counters.borrow_mut();
                            let idx = counters[state.depth].1;
                            counters[state.depth].1 = idx.saturating_add(1);
                            idx
                        };
                        let old_sibling_index =
                            core::mem::replace(cached_geom.sibling_index(), my_sibling_index);
                        let sibling_index_changed = my_sibling_index == u16::MAX
                            || comparison_sibling_index != old_sibling_index;
                        new_state.must_refresh_children |= sibling_index_changed;

                        let geometry_changed = !cached_geom.same_geometry(&new_geom);
                        if ItemRef::downcast_pin::<Clip>(item).is_some()
                            || ItemRef::downcast_pin::<Opacity>(item).is_some()
                        {
                            // When the opacity or the clip change, this will impact all the children, including
                            // the ones outside the element, regardless if they are themselves dirty or not.
                            new_state.must_refresh_children |= rendering_dirty || geometry_changed;

                            if rendering_dirty {
                                // Destroy the tracker as we we might not re-render this clipped item but it would stay dirty
                                *painting_tracker = None;
                            }
                        }

                        if geometry_changed {
                            let old_transform = cached_geom.transform();
                            self.mark_dirty_rect(
                                cached_geom.bounding_rect(),
                                state.old_transform_to_screen,
                                &state.clipped,
                            );
                            self.dirty_region.add_rect(new_screen_rect);

                            new_state
                                .adjust_transforms_for_child(&new_geom.transform(), &old_transform);

                            *new_geom.subtree_may_overflow_mut() = true;
                            let rect = *new_geom.bounding_rect();
                            *cached_geom = new_geom;
                            propagate_may_overflow(&mut cache, &item_rc, rect, false);

                            return ItemVisitorResult::Continue(new_state);
                        }

                        new_state.adjust_transforms_for_child(
                            &cached_geom.transform(),
                            &cached_geom.transform(),
                        );

                        let moved = state.must_refresh_children
                            || sibling_index_changed
                            || new_state.transform_to_screen != new_state.old_transform_to_screen;

                        if rendering_dirty {
                            self.dirty_region.add_rect(new_screen_rect);
                            if moved {
                                self.mark_dirty_rect(
                                    cached_geom.bounding_rect(),
                                    state.old_transform_to_screen,
                                    &state.clipped,
                                );
                            }

                            ItemVisitorResult::Continue(new_state)
                        } else {
                            if moved {
                                self.mark_dirty_rect(
                                    cached_geom.bounding_rect(),
                                    state.old_transform_to_screen,
                                    &state.clipped,
                                );
                                self.dirty_region.add_rect(new_screen_rect);
                            }

                            new_state.clipped = clipped_item_dirty_region(
                                cached_geom,
                                (state.transform_to_screen, Some(state.old_transform_to_screen)),
                                &new_state.clipped,
                            );
                            if new_state.clipped.is_empty() {
                                // Visiting registers the `for` and `if` below as dependencies,
                                // so skipping the children doesn't hide a change of the structure.
                                item_rc
                                    .visit_descendants(false, |_| ControlFlow::<()>::Continue(()));
                                return ItemVisitorResult::SkipChildren;
                            }
                            ItemVisitorResult::Continue(new_state)
                        }
                    }
                    None => {
                        let mut cache_entry =
                            PartialRenderingCachedData::new(new_geom.clone(), item_rc.downgrade());
                        cache_entry.geometry_tracker = Some(geometry_tracker);
                        let index = cache.insert(cache_entry);
                        debug_assert_eq!(index, entry_index);
                        rendering_data.cache_index.set(index);
                        rendering_data.cache_generation.set(cache.generation());
                        let rect = *new_geom.bounding_rect();
                        propagate_may_overflow(&mut cache, &item_rc, rect, true);

                        new_state.adjust_transforms_for_child(
                            &new_geom.transform(),
                            &new_geom.transform(),
                        );

                        new_state.clipped = clipped_item_dirty_region(
                            &new_geom,
                            (state.transform_to_screen, None),
                            &new_state.clipped,
                        );

                        self.dirty_region.add_rect(new_screen_rect);
                        if new_state.clipped.is_empty() {
                            item_rc.visit_descendants(false, |_| ControlFlow::<()>::Continue(()));
                            ItemVisitorResult::SkipChildren
                        } else {
                            ItemVisitorResult::Continue(new_state)
                        }
                    }
                }
            },
            {
                let initial_transform =
                    euclid::Transform2D::translation(origin.x as f32, origin.y as f32);
                ComputeDirtyRegionState {
                    transform_to_screen: initial_transform,
                    old_transform_to_screen: initial_transform,
                    clipped: LogicalRect::from_size(size),
                    must_refresh_children: false,
                    depth: 0,
                }
            },
            None,
        );
    }

    /// Reads the current geometry of `item_rc`, and returns it with a new tracker of the
    /// properties that the geometry was read from.
    ///
    /// Reading evaluates the pending bindings of those properties.
    /// When one of them changes later, the tracker puts the item on the changed list.
    /// The caller must keep the tracker, usually in the item's cache entry,
    /// because dropping it ends the notifications.
    /// `predicted_cache_entry_index` is the index of the item's cache entry, which doesn't exist yet
    /// for a new item: the tracker needs the index before the entry is inserted.
    /// `sibling_index` is the item's rank among its siblings, and is stored with the geometry.
    fn evaluate_geometry(
        &self,
        window: WindowId,
        item_rc: &ItemRc,
        predicted_cache_entry_index: usize,
        sibling_index: u16,
    ) -> (Pin<Box<ChangeTracker>>, CachedItemBoundingBoxAndTransform) {
        let tracker = new_change_tracker(window, predicted_cache_entry_index);
        let geometry = tracker.as_ref().evaluate_as_dependency_root(|| {
            CachedItemBoundingBoxAndTransform::new::<T>(
                item_rc,
                &self.window_adapter,
                sibling_index,
            )
        });
        (tracker, geometry)
    }

    /// Marks the old and the new region of each changed item and its descendants as dirty,
    /// without visiting the other items.
    /// Returns false when an item can't be placed on screen, and all items must be walked.
    // TODO: Drop "greedy" from the name once the full walk is gone.
    fn compute_dirty_regions_greedy(
        &mut self,
        components: &[(ItemTreeWeak, LogicalPoint)],
        size: LogicalSize,
    ) -> bool {
        let window = self.cache.borrow().window;
        #[cfg_attr(not(feature = "experimental"), allow(unused_mut))]
        let mut items = with_window(window, |window| window.changed.take()).unwrap_or_default();
        #[cfg(feature = "experimental")]
        if self.scroll_axis.is_some() {
            // The scrolled content goes first, so that its descendants see its new position.
            let cache = self.cache.borrow();
            items.sort_by_key(|&index| {
                !cache.item_at(index as usize).is_some_and(|item| is_flickable_content(&item))
            });
        }
        let screen = LogicalRect::from_size(size);
        for index in items {
            let Some(item_rc) = self.cache.borrow().item_at(index as usize) else { continue };
            let Some((transform, clip)) =
                self.parent_transform_and_clip(&item_rc, components, screen)
            else {
                return false;
            };
            let item = item_rc.borrow();
            let rendering_data = item.cached_rendering_data_offset();
            let (old_geom, geometry_tracker, mut new_geom, rendering_dirty) = {
                let mut cache = self.cache.borrow_mut();
                let Some(entry) = rendering_data.get_entry(&mut cache) else { return false };
                let rendering_dirty =
                    entry.painting_tracker.as_ref().is_some_and(|tr| tr.is_dirty());
                let (geometry_tracker, new_geom) = self.evaluate_geometry(
                    window,
                    &item_rc,
                    index as usize,
                    *entry.data.sibling_index(),
                );
                (entry.data.clone(), geometry_tracker, new_geom, rendering_dirty)
            };
            let geometry_changed = !old_geom.same_geometry(&new_geom);
            // An item that starts or stops clipping changes what its descendants show.
            let kind_changed =
                core::mem::discriminant(&old_geom) != core::mem::discriminant(&new_geom);
            // The bit stays as it was, unless the geometry changes:
            // the descendants may then reach outside the item and its ancestors.
            *new_geom.subtree_may_overflow_mut() =
                old_geom.subtree_may_overflow() || geometry_changed;
            if geometry_changed {
                let rect = *new_geom.bounding_rect();
                propagate_may_overflow(&mut self.cache.borrow_mut(), &item_rc, rect, false);
            }
            #[cfg(feature = "experimental")]
            let scrolled = if geometry_changed
                && !rendering_dirty
                && is_flickable_content(&item_rc)
                && let Some(delta) = old_geom.moved_to(&new_geom)
                && self.scroll(clip, delta, size)
            {
                Some((self.dirty_region.clone(), delta))
            } else {
                None
            };
            if geometry_changed || rendering_dirty {
                self.mark_screen_rect(&item_rc, new_geom.bounding_rect(), &transform, &clip);
                if geometry_changed {
                    self.mark_screen_rect(&item_rc, old_geom.bounding_rect(), &transform, &clip);
                }
                // The descendants move with the item only if the transform of its children
                // changed. They're already covered by the rects marked above if the item's
                // bounding rect covered them at both positions.
                let affects_children = old_geom.transform() != new_geom.transform()
                    || kind_changed
                    || (rendering_dirty
                        && (ItemRef::downcast_pin::<Clip>(item).is_some()
                            || ItemRef::downcast_pin::<Opacity>(item).is_some()
                            || ItemRef::downcast_pin::<Layer>(item).is_some()));
                // The descendants of scrolled content moved with the pixels.
                #[cfg(feature = "experimental")]
                let affects_children = affects_children && scrolled.is_none();
                if affects_children
                    && (old_geom.subtree_may_overflow() || new_geom.subtree_may_overflow())
                    && !self.mark_descendants(
                        &item_rc,
                        &old_geom.transform().then(&transform),
                        &new_geom.transform().then(&transform),
                        &clip,
                    )
                {
                    return false;
                }
            }
            let mut cache = self.cache.borrow_mut();
            if let Some(entry) = rendering_data.get_entry(&mut cache) {
                if rendering_dirty {
                    // A dirty tracker doesn't notify again; drawing the item creates a new one.
                    entry.painting_tracker = None;
                }
                entry.geometry_tracker = Some(geometry_tracker);
                entry.data = new_geom;
            }
            drop(cache);
            #[cfg(feature = "experimental")]
            if let Some((dirty_before, delta)) = scrolled {
                // The content moved with the pixels: keep the tree rects that the marks
                // refreshed, but not the dirt. Everything outside of the viewport moved, too.
                self.dirty_region = dirty_before;
                add_outside(&mut self.dirty_region, screen, clip);
                add_exposed(&mut self.dirty_region, clip, delta);
            }
        }
        true
    }

    /// Takes the move of the content of a `Flickable` that covers the `viewport`, by `delta`, as
    /// a scroll of the whole window, if the window scrolls along that axis, the content moved
    /// by a whole number of pixels along it and by less than the window, and the viewport
    /// covers more than half of the screen. Returns whether it did, and sets [`Self::scroll`].
    #[cfg(feature = "experimental")]
    fn scroll(&mut self, viewport: LogicalRect, delta: LogicalVector, size: LogicalSize) -> bool {
        let Some(axis) = self.scroll_axis else { return false };
        let (along, across, window) = match axis {
            Orientation::Horizontal => (delta.x, delta.y, size.width),
            Orientation::Vertical => (delta.y, delta.x, size.height),
        };
        let pixels = along as f32 * self.actual_renderer.scale_factor().get();
        if self.scroll.is_some()
            || across != 0 as Coord
            || (pixels - pixels.round()).abs() >= 0.01
            || along.abs() >= window
            || viewport.size.width * viewport.size.height * 2 as Coord <= size.width * size.height
        {
            return false;
        }
        let pixels = pixels.round() as i32;
        self.scroll_delta = delta;
        self.scroll = Some(match axis {
            Orientation::Horizontal => euclid::default::Vector2D::new(pixels, 0),
            Orientation::Vertical => euclid::default::Vector2D::new(0, pixels),
        });
        true
    }

    /// Re-evaluates the `items` whose geometry tracker is still dirty after the full walk,
    /// which are the changed items that it skipped.
    /// A tracker that went dirty doesn't notify again until it is evaluated, and the walk
    /// evaluates only the items it visits, so a skipped item would keep an old geometry.
    /// Nothing is painted for a skipped item, so this adds nothing to the dirty region.
    fn rearm_dirty_changed_items(&self, window: WindowId, items: &[u32]) {
        for &index in items {
            let mut cache = self.cache.borrow_mut();
            let is_dirty = cache.get_mut(index as usize).is_some_and(|entry| {
                entry.geometry_tracker.as_ref().is_some_and(|tracker| tracker.is_dirty())
            });
            let item_rc = if is_dirty { cache.item_at(index as usize) } else { None };
            if let Some(item_rc) = item_rc
                && let Some(entry) = cache.get_mut(index as usize)
            {
                let (tracker, geometry) = self.evaluate_geometry(
                    window,
                    &item_rc,
                    index as usize,
                    *entry.data.sibling_index(),
                );
                entry.geometry_tracker = Some(tracker);
                entry.data = geometry;
            }
        }
    }

    /// Marks the cached rect of each descendant of `item` as dirty,
    /// both at the old and at the new transform of `item`'s children.
    /// Returns false when a descendant has no cached geometry.
    fn mark_descendants(
        &mut self,
        item: &ItemRc,
        old_transform: &ItemTransform,
        new_transform: &ItemTransform,
        clip: &LogicalRect,
    ) -> bool {
        let result = crate::item_tree::visit_items(
            item.item_tree(),
            crate::item_tree::TraversalOrder::BackToFront,
            |tree, _, index, &(old_transform, new_transform, clip)| {
                let child_rc = ItemRc::new(tree.clone(), index);
                let geometry = {
                    let mut cache = self.cache.borrow_mut();
                    child_rc
                        .borrow()
                        .cached_rendering_data_offset()
                        .get_entry(&mut cache)
                        .map(|entry| entry.data.clone())
                };
                let Some(geometry) = geometry else { return ItemVisitorResult::Abort };
                self.mark_screen_rect(&child_rc, geometry.bounding_rect(), &old_transform, &clip);
                if new_transform != old_transform {
                    self.mark_screen_rect(
                        &child_rc,
                        geometry.bounding_rect(),
                        &new_transform,
                        &clip,
                    );
                }
                if !geometry.subtree_may_overflow() {
                    return ItemVisitorResult::SkipChildren;
                }
                let child_clip = clipped_item_dirty_region(
                    &geometry,
                    (new_transform, Some(old_transform)),
                    &clip,
                );
                if child_clip.is_empty() {
                    return ItemVisitorResult::SkipChildren;
                }
                ItemVisitorResult::Continue((
                    geometry.transform().then(&old_transform),
                    geometry.transform().then(&new_transform),
                    child_clip,
                ))
            },
            (*old_transform, *new_transform, *clip),
            Some(item.index()),
        );
        !result.has_aborted()
    }

    /// Marks `rect`, relative to `item`'s parent, as dirty, and adds it to the region of
    /// `item`'s tree.
    fn mark_screen_rect(
        &mut self,
        item: &ItemRc,
        rect: &LogicalRect,
        transform: &ItemTransform,
        clip: &LogicalRect,
    ) {
        let Some(rect) = clipped_screen_rect(rect, transform, clip) else { return };
        self.dirty_region.add_rect(rect);
        let tree_key = vtable::VRef::as_ptr(ItemTreeRc::borrow(item.item_tree())).as_ptr() as usize;
        self.cache.borrow_mut().add_tree_screen_rect(tree_key, &rect);
    }

    /// The transform from the coordinates of `item`'s parent to the screen, and the screen
    /// region that `item`'s ancestors clip it to, from their cached geometry.
    fn parent_transform_and_clip(
        &self,
        item: &ItemRc,
        components: &[(ItemTreeWeak, LogicalPoint)],
        screen: LogicalRect,
    ) -> Option<(ItemTransform, LogicalRect)> {
        let ancestors = item.ancestors_from_root();
        let root = ancestors.first().unwrap_or(item);
        let origin = components.iter().find_map(|(component, origin)| {
            component.upgrade().filter(|component| root.is_root_item_of(component)).map(|_| *origin)
        })?;
        let mut transform = ItemTransform::translation(origin.x as f32, origin.y as f32);
        let mut clip = screen;
        let mut cache = self.cache.borrow_mut();
        for ancestor in &ancestors {
            let entry = ancestor.borrow().cached_rendering_data_offset().get_entry(&mut cache)?;
            clip = clipped_item_dirty_region(&entry.data, (transform, None), &clip);
            transform = entry.data.transform().then(&transform);
        }
        Some((transform, clip))
    }

    /// Adds everything that each backdrop blur reading from `region` reads,
    /// because a blur changes as a whole when anything beneath it changes,
    /// and it must read the same freshly drawn pixels as in a full redraw.
    fn expand_to_backdrop_blurs(&self, mut region: DirtyRegion) -> DirtyRegion {
        let mut blurs = self.backdrop_blurs.clone();
        while let Some(index) = blurs.iter().position(|sampled| region.draw_intersects(*sampled)) {
            region.add_rect(blurs.swap_remove(index));
        }
        region
    }

    fn mark_dirty_rect(
        &mut self,
        rect: &LogicalRect,
        transform: ItemTransform,
        clip_rect: &LogicalRect,
    ) {
        if let Some(rect) = clipped_screen_rect(rect, &transform, clip_rect) {
            self.dirty_region.add_rect(rect);
        }
    }

    fn do_rendering(
        cache: &RefCell<PartialRendererCache>,
        rendering_data: &CachedRenderingData,
        item_rc: &ItemRc,
        render_fn: impl FnOnce(),
    ) {
        let mut cache = cache.borrow_mut();
        let window = cache.window;
        if let Some(entry) = rendering_data.get_entry(&mut cache) {
            entry
                .painting_tracker
                .get_or_insert_with(|| new_change_tracker(window, rendering_data.cache_index.get()))
                .as_ref()
                .evaluate(render_fn);
        } else {
            // This item was created between the computation of the dirty region and the actual rendering.
            // Register a dependency to the geometry since this wasn't done before
            item_rc.geometry();
            render_fn();
        }
    }

    /// Move the actual renderer
    pub fn into_inner(self) -> T {
        self.actual_renderer
    }

    /// Whether an item with this bounding rect is visible in the clip and dirty region.
    fn item_is_drawn(&self, item_bounding_rect: &LogicalRect) -> bool {
        self.get_current_clip().intersection(item_bounding_rect).is_some_and(|clipped_geom| {
            let screen_geom =
                self.current_transform().outer_transformed_rect(&clipped_geom.cast()).cast();
            self.dirty_region.draw_intersects(screen_geom)
        })
    }
}

macro_rules! forward_rendering_call {
    (fn $fn:ident($Ty:ty) $(-> $Ret:ty)?) => {
        fn $fn(&mut self, obj: Pin<&$Ty>, item_rc: &ItemRc, size: LogicalSize) $(-> $Ret)? {
            let mut ret = None;
            Self::do_rendering(&self.cache, &obj.cached_rendering_data, item_rc, || {
                ret = Some(self.actual_renderer.$fn(obj, item_rc, size));
            });
            ret.unwrap_or_default()
        }
    };
}

macro_rules! forward_rendering_call2 {
    (fn $fn:ident($Ty:ty) $(-> $Ret:ty)?) => {
        fn $fn(&mut self, obj: Pin<&$Ty>, item_rc: &ItemRc, size: LogicalSize, cache: &CachedRenderingData) $(-> $Ret)? {
            let mut ret = None;
            Self::do_rendering(&self.cache, &cache, item_rc, || {
                ret = Some(self.actual_renderer.$fn(obj, item_rc, size, &cache));
            });
            ret.unwrap_or_default()
        }
    };
}

impl<T: ItemRenderer + ItemRendererFeatures> ItemRenderer for PartialRenderer<'_, T> {
    fn skip_subtree(&mut self, item_rc: &ItemRc) -> bool {
        item_rc
            .borrow()
            .cached_rendering_data_offset()
            .get_entry(&mut self.cache.borrow_mut())
            .filter(|e| !e.data.subtree_may_overflow())
            .map(|e| *e.data.bounding_rect())
            .is_some_and(|rect| !self.item_is_drawn(&rect))
    }

    fn filter_item(
        &mut self,
        item_rc: &ItemRc,
        window_adapter: &Rc<dyn WindowAdapter>,
    ) -> (bool, LogicalPoint, Option<LogicalSize>) {
        let item = item_rc.borrow();
        let rendering_data = item.cached_rendering_data_offset();

        // The entry is fresh: compute_dirty_regions() refreshes it every frame.
        let cached = {
            let mut cache = self.cache.borrow_mut();
            rendering_data.get_entry(&mut cache).map(|e| {
                let draw = self.item_is_drawn(e.data.bounding_rect());
                let offset = match &e.data {
                    CachedItemBoundingBoxAndTransform::RegularItem { offset, .. } => Some(*offset),
                    _ => None,
                };
                (draw, offset)
            })
        };

        // Items that are not drawn only need their origin; this skips e.g. shaping off-screen text.
        if let Some((false, Some(offset))) = cached {
            return (false, offset.to_point(), None);
        }

        // Query untracked, as the bounding rect calculation already registers a dependency on the geometry.
        let item_geometry = crate::properties::evaluate_no_tracking(|| item_rc.geometry());
        let draw = cached.map(|(draw, _)| draw).unwrap_or_else(|| {
            // The item was created between the computation of the dirty region and the
            // actual rendering.
            self.item_is_drawn(&item_rc.bounding_rect(&item_geometry, window_adapter))
        });

        (draw, item_geometry.origin, Some(item_geometry.size))
    }

    forward_rendering_call2!(fn draw_rectangle(dyn RenderRectangle));
    forward_rendering_call2!(fn draw_border_rectangle(dyn RenderBorderRectangle));
    forward_rendering_call2!(fn draw_window_background(dyn RenderRectangle));
    forward_rendering_call2!(fn draw_image(dyn RenderImage));
    forward_rendering_call2!(fn draw_text(dyn RenderText));
    forward_rendering_call!(fn draw_text_input(TextInput));
    #[cfg(feature = "path")]
    forward_rendering_call!(fn draw_path(Path));
    forward_rendering_call!(fn draw_box_shadow(BoxShadow));
    forward_rendering_call!(fn draw_backdrop_blur(BackdropBlur));

    forward_rendering_call!(fn visit_clip(Clip) -> RenderingResult);
    forward_rendering_call!(fn visit_opacity(Opacity) -> RenderingResult);
    forward_rendering_call!(fn visit_layer(Layer) -> RenderingResult);

    fn combine_clip(&mut self, rect: LogicalRect, radius: LogicalBorderRadius) -> bool {
        self.actual_renderer.combine_clip(rect, radius)
    }

    fn get_current_clip(&self) -> LogicalRect {
        self.actual_renderer.get_current_clip()
    }

    fn translate(&mut self, distance: LogicalVector) {
        self.actual_renderer.translate(distance)
    }
    fn current_transform(&self) -> ItemTransform {
        self.actual_renderer.current_transform()
    }

    fn rotate(&mut self, angle_in_degrees: f32) {
        self.actual_renderer.rotate(angle_in_degrees)
    }

    fn scale(&mut self, x_factor: f32, y_factor: f32) {
        self.actual_renderer.scale(x_factor, y_factor)
    }

    fn apply_opacity(&mut self, opacity: f32) {
        self.actual_renderer.apply_opacity(opacity)
    }

    fn global_alpha_transparent(&self) -> bool {
        self.actual_renderer.global_alpha_transparent()
    }

    fn save_state(&mut self) {
        self.actual_renderer.save_state()
    }

    fn restore_state(&mut self) {
        self.actual_renderer.restore_state()
    }

    fn scale_factor(&self) -> ScaleFactor {
        self.actual_renderer.scale_factor()
    }

    fn draw_cached_pixmap(
        &mut self,
        item_rc: &ItemRc,
        update_fn: &dyn Fn(&mut dyn FnMut(u32, u32, &[u8])),
    ) {
        self.actual_renderer.draw_cached_pixmap(item_rc, update_fn)
    }

    fn draw_string(&mut self, string: &str, color: crate::Color) {
        self.actual_renderer.draw_string(string, color)
    }

    fn draw_image_direct(&mut self, image: crate::graphics::image::Image) {
        self.actual_renderer.draw_image_direct(image)
    }

    fn window(&self) -> &crate::window::WindowInner {
        self.actual_renderer.window()
    }

    fn as_any(&mut self) -> Option<&mut dyn core::any::Any> {
        self.actual_renderer.as_any()
    }
}

/// This struct holds the state of the partial renderer between different frames, in particular the cache of the bounding rect
/// of each item. This permits a more fine-grained computation of the region that needs to be repainted.
#[derive(Default)]
pub struct PartialRenderingState {
    partial_cache: RefCell<PartialRendererCache>,
    /// This is the area which we are going to redraw in the next frame, no matter if the items are dirty or not
    force_dirty: RefCell<DirtyRegion>,
    /// Force a redraw in the next frame, no matter what's dirty. Use only as a last resort.
    force_screen_refresh: Cell<bool>,
    /// Tracks the item trees' structure during the last walk over all items.
    structure_tracker: RefCell<Option<Pin<Box<StructureTracker>>>>,
    /// What the last walk over all items depends on, besides `structure_tracker`.
    last_full_walk: RefCell<Option<FullWalkKey>>,
}

struct FullWalkKey {
    generation: usize,
    size: LogicalSize,
    components: alloc::vec::Vec<(usize, LogicalPoint)>,
    /// Backdrop blurs are only collected by the walk over all items.
    has_backdrop_blur: bool,
}

impl PartialRenderingState {
    /// Creates a partial renderer that's initialized with the partial rendering caches maintained in this state structure.
    /// Call [`Self::apply_dirty_region`] after this function to compute the correct partial rendering region.
    pub fn create_partial_renderer<T: ItemRenderer + ItemRendererFeatures>(
        &self,
        renderer: T,
    ) -> PartialRenderer<'_, T> {
        PartialRenderer::new(&self.partial_cache, DirtyRegion::default(), renderer)
    }

    /// Compute the correct partial rendering region based on the components to be drawn, the bounding rectangles of
    /// changes items within, and the current repaint buffer type. Returns the computed dirty region just for this frame.
    /// The provided buffer_dirty_region specifies which area of the buffer is known to *additionally* require repainting,
    /// where `None` means that buffer is not known to be dirty beyond what applies to this frame (reused buffer).
    pub fn apply_dirty_region<T: ItemRenderer + ItemRendererFeatures>(
        &self,
        partial_renderer: &mut PartialRenderer<'_, T>,
        components: &[(ItemTreeWeak, LogicalPoint)],
        logical_window_size: LogicalSize,
        dirty_region_of_existing_buffer: Option<DirtyRegion>,
    ) -> DirtyRegion {
        let key = FullWalkKey {
            generation: self.partial_cache.borrow().generation(),
            size: logical_window_size,
            components: components
                .iter()
                .filter_map(|(component, origin)| {
                    let component = component.upgrade()?;
                    Some((
                        vtable::VRef::as_ptr(ItemTreeRc::borrow(&component)).as_ptr() as usize,
                        *origin,
                    ))
                })
                .collect(),
            has_backdrop_blur: false,
        };
        let window = self.partial_cache.borrow().window;
        let needs_full_walk =
            with_window(window, |window| window.needs_full_walk.get()).unwrap_or(true);
        if !(!needs_full_walk
            && self.last_full_walk.borrow().as_ref().is_some_and(|last| {
                !last.has_backdrop_blur
                    && last.generation == key.generation
                    && last.size == key.size
                    && last.components == key.components
            })
            // The greedy path: only the changed items are visited.
            // Returns `false` if it failed and the full walk must run.
            && partial_renderer.compute_dirty_regions_greedy(components, logical_window_size))
        {
            // TODO: Once the greedy path covers all cases, rename this to `legacy_fallback`
            // and remove it.
            // Changes made while walking stay for the next frame.
            let changed_before_walk = with_window(window, |window| {
                window.needs_full_walk.set(false);
                window.changed.take()
            })
            .unwrap_or_default();
            let structure_tracker = new_structure_tracker(window);
            structure_tracker.as_ref().evaluate_as_dependency_root(|| {
                for (component, origin) in components {
                    if let Some(component) = crate::item_tree::ItemTreeWeak::upgrade(component) {
                        partial_renderer.compute_dirty_regions(
                            &component,
                            *origin,
                            logical_window_size,
                        );
                    }
                }
            });
            partial_renderer.rearm_dirty_changed_items(window, &changed_before_walk);
            self.structure_tracker.replace(Some(structure_tracker));
            self.last_full_walk.replace(Some(FullWalkKey {
                has_backdrop_blur: !partial_renderer.backdrop_blurs.is_empty(),
                ..key
            }));
        }

        let screen_region = LogicalRect::from_size(logical_window_size);

        // Collect the regions accumulated in `force_dirty` (destroyed item trees,
        // `mark_dirty_region` calls) only now: repeater instances are dropped by
        // `ensure_tree_instantiated` inside `draw_contents`, after the partial renderer
        // for the frame was already created.
        partial_renderer.dirty_region =
            partial_renderer.dirty_region.union(&self.force_dirty.take());

        if self.force_screen_refresh.take() {
            partial_renderer.dirty_region = screen_region.into();
        }

        let region_to_repaint =
            partial_renderer.expand_to_backdrop_blurs(partial_renderer.dirty_region.clone());

        // The scroll moves what the previous frames drew into the buffer, too.
        #[cfg(feature = "experimental")]
        let dirty_region_of_existing_buffer = match dirty_region_of_existing_buffer {
            Some(region) if partial_renderer.scroll.is_some() => {
                let mut moved = DirtyRegion::default();
                for b in region.iter() {
                    moved.add_box(b.translate(partial_renderer.scroll_delta));
                }
                Some(moved)
            }
            region => region,
        };

        partial_renderer.dirty_region = match dirty_region_of_existing_buffer {
            Some(dirty_region) => {
                partial_renderer.expand_to_backdrop_blurs(region_to_repaint.union(&dirty_region))
            }
            None => region_to_repaint.clone(),
        }
        .intersection(screen_region);

        region_to_repaint
    }

    /// Add the specified region to the list of regions to include in the next rendering.
    pub fn mark_dirty_region(&self, region: DirtyRegion) {
        self.force_dirty.replace_with(|r| r.union(&region));
    }

    /// Call this from your renderer's `free_graphics_resources` function to ensure that the cached item geometries
    /// are cleared for the destroyed items in the item tree, and that the screen region the tree
    /// covered is repainted in the next frame.
    pub fn free_graphics_resources(
        &self,
        component: crate::item_tree::ItemTreeRef,
        items: &mut dyn Iterator<Item = Pin<ItemRef<'_>>>,
    ) {
        let mut cache = self.partial_cache.borrow_mut();

        let tree_key = vtable::VRef::as_ptr(component).as_ptr() as usize;
        if let Some(rect) = cache.tree_screen_rects.remove(&tree_key) {
            self.force_dirty.borrow_mut().add_rect(rect);
        }

        for item in items {
            item.cached_rendering_data_offset().release(&mut cache);
        }
    }

    /// Clears the partial rendering cache. Use this for example when the entire underlying window surface changes.
    pub fn clear_cache(&self) {
        self.partial_cache.borrow_mut().clear();
    }

    /// Force re-rendering of the entire window region the next time a partial renderer is created.
    pub fn force_screen_refresh(&self) {
        self.force_screen_refresh.set(true);
    }
}

#[test]
fn dirty_region_ignores_empty_rects() {
    // `compute_dirty_regions` feeds the empty rect of an invisible item into
    // `add_rect`; it must not drag the region towards the empty rect's origin.
    let mut region = DirtyRegion::default();
    region.add_rect(LogicalRect::default());
    assert_eq!(region.iter().count(), 0);
    let real = LogicalRect::new(LogicalPoint::new(10., 10.), LogicalSize::new(16., 16.));
    region.add_rect(real);
    region.add_rect(LogicalRect::default());
    assert_eq!(region.bounding_rect(), real);
}

#[test]
fn dirty_region_no_intersection() {
    let mut region = DirtyRegion::default();
    region.add_rect(LogicalRect::new(LogicalPoint::new(10., 10.), LogicalSize::new(16., 16.)));
    region.add_rect(LogicalRect::new(LogicalPoint::new(100., 100.), LogicalSize::new(16., 16.)));
    region.add_rect(LogicalRect::new(LogicalPoint::new(200., 100.), LogicalSize::new(16., 16.)));
    let i = region
        .intersection(LogicalRect::new(LogicalPoint::new(50., 50.), LogicalSize::new(10., 10.)));
    assert_eq!(i.iter().count(), 0);
}

#[cfg(test)]
fn changed_by_tracker_for_entry(entry: usize) -> (alloc::vec::Vec<u32>, bool) {
    use crate::properties::Property;
    let cache = PartialRendererCache::default();
    let property = Box::pin(Property::new(0));
    let tracker = new_change_tracker(cache.window, entry);
    tracker.as_ref().evaluate_as_dependency_root(|| property.as_ref().get());
    property.as_ref().set(1);
    with_window(cache.window, |window| {
        (window.changed.borrow().clone(), window.needs_full_walk.get())
    })
    .unwrap()
}

#[test]
fn tracker_reports_its_entry() {
    assert_eq!(changed_by_tracker_for_entry(42), (alloc::vec![42], false));
}

#[test]
fn tracker_of_an_entry_that_does_not_fit_requests_a_full_walk() {
    let max_index = CacheKey::max_right(0).unwrap() as usize;
    assert_eq!(
        changed_by_tracker_for_entry(max_index - 1),
        (alloc::vec![max_index as u32 - 1], false)
    );
    assert_eq!(changed_by_tracker_for_entry(max_index), (alloc::vec![], true));
    assert_eq!(changed_by_tracker_for_entry(usize::MAX), (alloc::vec![], true));
}

#[test]
fn windows_get_distinct_ids_that_are_reused() {
    let first = PartialRendererCache::default();
    let second = PartialRendererCache::default();
    assert_ne!(first.window, second.window);
    let freed = second.window;
    drop(second);
    assert_eq!(PartialRendererCache::default().window, freed);
}

#[test]
fn many_windows_can_exist_at_once() {
    let caches: alloc::vec::Vec<_> = (0..100).map(|_| PartialRendererCache::default()).collect();
    assert_eq!(caches.last().unwrap().window, 99);
    let _tracker = new_change_tracker(caches.last().unwrap().window, 1);
}
