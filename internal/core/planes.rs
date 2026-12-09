// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

//! The layers that display planes can show while they move: those with `animates-position`.
//!
//! A display plane shows its buffer above the window's own,
//! so whatever paints after a layer and overlaps it must be on a plane above it too.

use crate::item_rendering::RenderBorderRectangle;
use crate::item_tree::{
    ItemRc, ItemTreeRc, ItemTreeWeak, ItemVisitor, ItemVisitorVTable, ItemWeak, VisitChildrenResult,
};
use crate::items::{
    BackdropBlur, BasicBorderRectangle, BorderRectangle, Clip, ItemRef, Layer, Opacity, Rectangle,
    Transform,
};
use crate::lengths::{ItemTransform, LogicalPoint, LogicalRect};
use crate::window::{WindowAdapterRc, WindowInner};
use alloc::vec::Vec;
use core::pin::Pin;
use vtable::VRc;

/// A layer that a display plane can show.
#[derive(Debug, Clone)]
pub struct PlaneCandidate {
    /// The [`Layer`] item, whose children the plane shows.
    pub layer: ItemRc,
    /// Where the children paint, in window coordinates.
    pub rect: LogicalRect,
    /// What the ancestors' clips and the window let through, in window coordinates.
    /// A plane shows the part of [`Self::rect`] inside it.
    pub clip: LogicalRect,
    /// The origin of the children's coordinates, in window coordinates.
    pub origin: LogicalPoint,
    /// The `opacity` of the element with the hint, which the plane applies to the whole layer.
    pub opacity: f32,
    /// Whether the layer caches its rendering with `cache-rendering-hint`.
    pub cache_rendering_hint: bool,
    /// The candidate whose layer contains this one, by index.
    /// A plane shows either of them, not both.
    pub parent: Option<usize>,
    /// Whether the window paints over the layer, other than with candidates.
    pub covered: bool,
    /// The bounding rectangle of what paints after the layer and outside it,
    /// candidates included, in window coordinates.
    pub painted_after: LogicalRect,
    /// Whether something that paints after the layer and outside it blurs what's beneath it.
    pub blurs_after: bool,
    /// The later candidates that overlap this one, by index, other than those inside a later one.
    /// This one can only be on a plane if they're on planes above it too.
    pub covered_by: Vec<usize>,
}

/// Returns the layers in `item_trees` that display planes can show, in paint order.
///
/// `item_trees` holds the window's item trees with their origins, in paint order,
/// as [`WindowInner::draw_contents`] passes them.
/// A layer qualifies when only translations apply to it, no ancestor lowers its opacity,
/// caches it, or clips it with rounded corners.
/// See [`PlaneCandidate::covered`] for whether the window paints over it afterwards.
/// A layer without `cache-rendering-hint` can contain further candidates.
/// An `opacity` on the element with the hint doesn't count, see [`PlaneCandidate::opacity`].
/// A layer whose element blurs its backdrop doesn't qualify,
/// since the blur reads what the window renders beneath it.
pub fn plane_candidates(
    window: &WindowInner,
    item_trees: &[(ItemTreeWeak, LogicalPoint)],
) -> Vec<PlaneCandidate> {
    #[cfg(feature = "std")]
    let start = std::time::Instant::now();
    let candidates = find_candidates(window, item_trees);
    #[cfg(feature = "std")]
    SCAN_TIME.set(start.elapsed());
    candidates
}

#[cfg(feature = "std")]
std::thread_local! {
    static SCAN_TIME: core::cell::Cell<core::time::Duration> = Default::default();
}

/// How long the latest [`plane_candidates`] call on this thread took, for diagnostics.
#[cfg(feature = "std")]
pub fn last_scan_time() -> core::time::Duration {
    SCAN_TIME.get()
}

fn find_candidates(
    window: &WindowInner,
    item_trees: &[(ItemTreeWeak, LogicalPoint)],
) -> Vec<PlaneCandidate> {
    let window_adapter = window.window_adapter();
    let window_rect = LogicalRect::from_size(crate::lengths::logical_size_from_api(
        window_adapter.size().to_logical(window.scale_factor()),
    ));
    let mut scan = Scan::default();
    for (item_tree, origin) in item_trees {
        let Some(item_tree) = item_tree.upgrade() else { continue };
        let scope = Scope {
            transform: ItemTransform::translation(origin.x as f32, origin.y as f32),
            translation_only: true,
            plain: true,
            layer_opacity: 1.,
            clip: window_rect,
            inner_clip: None,
            parent: None,
        };
        visit_children(&item_tree, -1, scope, &window_adapter, &mut scan);
    }
    for rect in window.image_overlay_rects() {
        scan.paint(None, rect, false);
    }
    scan.into_candidates()
}

/// How many frames after it last moved a layer counts as moving.
const MOVING_FRAMES: u32 = 2;

/// After its plane rendered it in this many frames in a row,
/// a moving layer no longer counts as moving until it stops.
/// Its plane then costs more than the window rendering it.
const RENDERED_FRAMES: u32 = 3;

/// Picks the candidates that display planes show, frame by frame.
///
/// A layer goes on a plane while it moves,
/// so the chooser remembers where the layers were in the previous frame.
#[derive(Default)]
pub struct PlaneChooser {
    /// The candidates in the previous frame.
    animated: Vec<Animated>,
}

/// A candidate, as the chooser saw it in a frame.
struct Animated {
    layer: ItemWeak,
    origin: LogicalPoint,
    /// The number of frames since it last moved.
    still: u32,
    /// In how many frames in a row its plane rendered it, since it last stopped.
    rendered: u32,
    /// Whether it counted as moving.
    moving: bool,
}

/// The candidates that display planes show in a frame, from [`PlaneChooser::choose`].
#[derive(Debug, Default, PartialEq)]
pub struct PlaneChoice {
    /// The indices of the candidates, in ascending order.
    pub layers: Vec<usize>,
    /// The covered candidate among `layers`, if any.
    /// The window renders what paints before it,
    /// and a plane right above it shows what paints after it, see [`WindowSplit`].
    ///
    /// [`WindowSplit`]: crate::partial_renderer::WindowSplit
    pub split: Option<usize>,
}

impl PlaneChooser {
    /// Picks up to `count` planes' worth of this frame's moving `candidates` for which `fits` holds,
    /// in paint order, which puts outer ones before those they contain.
    ///
    /// A candidate counts as moving while its origin changes,
    /// if at least `min_moving_area` of it shows, in square logical pixels,
    /// and until [`Self::shown`] reports that its plane rendered it in a few frames in a row.
    /// None of the chosen candidates contains another,
    /// or is covered by one that isn't chosen, unless [`PlaneChoice::split`] puts that one above.
    ///
    /// With `can_split`, the first covered candidate that moves can go on a plane,
    /// taking a second one for what the window paints after it.
    /// Other covered candidates don't.
    pub fn choose(
        &mut self,
        candidates: &[PlaneCandidate],
        count: usize,
        can_split: bool,
        min_moving_area: f32,
        fits: impl Fn(&PlaneCandidate) -> bool,
    ) -> PlaneChoice {
        let previous = core::mem::take(&mut self.animated);
        let mut chosen = Vec::new();
        let mut split = None;
        for (index, candidate) in candidates.iter().enumerate() {
            let layer = candidate.layer.downgrade();
            let previous = previous.iter().find(|previous| previous.layer == layer);
            let still = match previous {
                Some(previous) if previous.origin == candidate.origin => {
                    previous.still.saturating_add(1)
                }
                Some(_) => 0,
                None => MOVING_FRAMES,
            };
            let rendered = match previous {
                Some(previous) if still < MOVING_FRAMES => previous.rendered,
                _ => 0,
            };
            let moving = still < MOVING_FRAMES
                && rendered < RENDERED_FRAMES
                && visible_area(candidate) >= min_moving_area;
            self.animated.push(Animated {
                layer,
                origin: candidate.origin,
                still,
                rendered,
                moving,
            });
            if !moving || !fits(candidate) {
                continue;
            }
            if !candidate.covered {
                chosen.push(index);
            } else if can_split && split.is_none() && !candidate.blurs_after {
                split = Some(index);
                chosen.push(index);
            }
        }
        let take = |count: usize, split: Option<usize>| {
            // The candidates that an unchosen one covers leave their planes to the next ones.
            let mut removed = Vec::new();
            loop {
                let mut taken: Vec<usize> = Vec::with_capacity(count);
                for index in chosen.iter().copied().filter(|index| {
                    (Some(*index) == split || !candidates[*index].covered)
                        && !removed.contains(index)
                }) {
                    if taken.len() == count {
                        break;
                    }
                    let nested = |inner: usize, outer: usize| {
                        core::iter::successors(candidates[inner].parent, |parent| {
                            candidates[*parent].parent
                        })
                        .any(|parent| parent == outer)
                    };
                    if !taken.iter().any(|other| nested(index, *other) || nested(*other, index)) {
                        taken.push(index);
                    }
                }
                taken.sort_unstable();
                let before = taken.clone();
                remove_covered(candidates, &mut taken, split);
                if taken.len() == before.len() {
                    return taken;
                }
                removed.extend(before.into_iter().filter(|index| !taken.contains(index)));
            }
        };
        if let Some(index) = split.filter(|_| count >= 2) {
            let layers = take(count - 1, split);
            if layers.contains(&index) {
                return PlaneChoice { layers, split };
            }
        }
        PlaneChoice { layers: take(count, None), split: None }
    }

    /// Whether a candidate counted as moving in the latest [`Self::choose`] call.
    /// It goes off its plane once it stops,
    /// so keep rendering frames while this holds, even if nothing else changes.
    pub fn settling(&self) -> bool {
        self.animated.iter().any(|animated| animated.still < MOVING_FRAMES)
    }

    /// Whether `candidate`, from the latest [`Self::choose`] call, counted as moving there.
    pub fn is_moving(&self, candidate: &PlaneCandidate) -> bool {
        let layer = candidate.layer.downgrade();
        self.animated.iter().any(|animated| animated.layer == layer && animated.moving)
    }

    /// Records that a plane shows `candidate`, from the latest [`Self::choose`] call,
    /// and whether the plane rendered it again rather than showing an earlier rendering.
    pub fn shown(&mut self, candidate: &PlaneCandidate, rendered: bool) {
        let layer = candidate.layer.downgrade();
        if let Some(animated) = self.animated.iter_mut().find(|animated| animated.layer == layer) {
            animated.rendered = if rendered { animated.rendered + 1 } else { 0 };
        }
    }
}

/// The area of the part of `candidate` that shows, in square logical pixels.
fn visible_area(candidate: &PlaneCandidate) -> f32 {
    candidate.rect.intersection(&candidate.clip).map_or(0., |visible| visible.area())
}

/// Removes the candidates from `chosen` that an unchosen candidate covers.
///
/// `chosen` holds indices into `candidates` in ascending order,
/// such as the candidates that the display can show.
/// With `split` among them, see [`PlaneChoice::split`],
/// the unchosen candidates after it are on a plane above it,
/// so they don't cover the ones up to it.
pub fn remove_covered(
    candidates: &[PlaneCandidate],
    chosen: &mut Vec<usize>,
    split: Option<usize>,
) {
    let split = split.filter(|split| chosen.binary_search(split).is_ok());
    // A removed candidate only uncovers the ones below it, so go top to bottom.
    for position in (0..chosen.len()).rev() {
        let index = chosen[position];
        let above_split = |above: usize| split.is_some_and(|split| index <= split && above > split);
        let covered = candidates[index]
            .covered_by
            .iter()
            .any(|above| !above_split(*above) && chosen.binary_search(above).is_err());
        if covered {
            chosen.remove(position);
        }
    }
}

/// A layer with a hint that qualifies.
struct Hinted {
    layer: ItemRc,
    rect: LogicalRect,
    clip: LogicalRect,
    /// The part of `rect` inside `clip`.
    visible: LogicalRect,
    origin: LogicalPoint,
    opacity: f32,
    cache_rendering_hint: bool,
    /// The index of the hinted layer that contains this one.
    parent: Option<usize>,
    /// Whether something that isn't a candidate paints over it.
    covered: bool,
    /// The index into [`Scan::painted`] after the layer's children.
    end: usize,
}

/// The layers with a hint that qualify, and what paints, in paint order.
#[derive(Default)]
struct Scan {
    hinted: Vec<Hinted>,
    /// What paints, in window coordinates, and the hinted layers as they qualify,
    /// each with whether it blurs what's beneath it.
    painted: Vec<(LogicalRect, bool)>,
}

/// What applies to the children of an item.
#[derive(Clone, Copy)]
struct Scope {
    /// Maps the coordinates of the item's geometry to window coordinates.
    transform: ItemTransform,
    translation_only: bool,
    /// No ancestor lowers the opacity.
    plain: bool,
    /// The opacity that a hinted layer child carries along, see [`PlaneCandidate::opacity`].
    layer_opacity: f32,
    /// What the ancestors' clips let through, in window coordinates.
    clip: LogicalRect,
    /// The part of `clip` that its rounded corners don't cut, or `None` while nothing clips.
    inner_clip: Option<LogicalRect>,
    /// The index of the hinted layer that contains the item.
    parent: Option<usize>,
}

fn visit_children(
    item_tree: &ItemTreeRc,
    index: isize,
    scope: Scope,
    window_adapter: &WindowAdapterRc,
    scan: &mut Scan,
) {
    let mut visitor =
        |item_tree: &ItemTreeRc, index: u32, item: Pin<ItemRef>| -> VisitChildrenResult {
            visit(&ItemRc::new(item_tree.clone(), index), item, scope, window_adapter, scan);
            VisitChildrenResult::CONTINUE
        };
    vtable::new_vref!(let mut visitor : VRefMut<ItemVisitorVTable> for ItemVisitor = &mut visitor);
    VRc::borrow_pin(item_tree).as_ref().visit_children_item(
        index,
        crate::item_tree::TraversalOrder::BackToFront,
        visitor,
    );
}

fn visit(
    item_rc: &ItemRc,
    item: Pin<ItemRef>,
    mut scope: Scope,
    window_adapter: &WindowAdapterRc,
    scan: &mut Scan,
) {
    let geometry = item_rc.geometry();

    if paints_itself(item) {
        let bounding_rect = item_rc.bounding_rect(&geometry, window_adapter);
        let rect = scope.transform.outer_transformed_rect(&bounding_rect.cast()).cast();
        if let Some(rect) = visible_part(rect, &scope.clip) {
            scan.paint(scope.parent, rect, ItemRef::downcast_pin::<BackdropBlur>(item).is_some());
        }
    }

    let children_transform = item_rc
        .children_transform()
        .unwrap_or_default()
        .then_translate(geometry.origin.to_vector().cast())
        .then(&scope.transform);

    if let Some(layer) = ItemRef::downcast_pin::<Layer>(item)
        && (is_hinted(layer) || layer.cache_rendering_hint())
    {
        let children_rect =
            crate::item_rendering::item_children_bounding_rect(item_rc, window_adapter);
        let rect: LogicalRect =
            children_transform.outer_transformed_rect(&children_rect.cast()).cast();
        let Some(visible) = visible_part(rect, &scope.clip) else { return };
        let uncut = scope.inner_clip.is_none_or(|clip| clip.contains_rect(&visible));
        let qualifies = is_hinted(layer)
            && scope.translation_only
            && scope.plain
            && uncut
            && !layer.wraps_backdrop_blur();
        if qualifies {
            let origin = children_transform.transform_point(Default::default()).cast();
            scan.painted.push((visible, layer.wraps_backdrop_blur()));
            scan.hinted.push(Hinted {
                layer: item_rc.clone(),
                rect,
                clip: scope.clip,
                visible,
                origin,
                opacity: scope.layer_opacity,
                cache_rendering_hint: layer.cache_rendering_hint(),
                parent: scope.parent,
                covered: false,
                end: scan.painted.len(),
            });
        }
        if layer.cache_rendering_hint() {
            if !qualifies {
                // Its children render with the window.
                scan.paint(scope.parent, visible, layer.wraps_backdrop_blur());
            }
            return;
        }
        if qualifies {
            scope.parent = Some(scan.hinted.len() - 1);
        }
        // Without a plane, the layer's opacity applies to its children.
        if scope.layer_opacity < 1. {
            scope.plain = false;
            scope.layer_opacity = 1.;
        }
    }
    if let Some(opacity) = ItemRef::downcast_pin::<Opacity>(item) {
        let opacity = opacity.opacity();
        if opacity <= 0. {
            return;
        }
        if opacity < 1. {
            // The compiler puts the `Opacity` for an element's `opacity` around its `Layer`.
            if wraps_hinted_layer(item_rc) {
                scope.layer_opacity = opacity;
            } else {
                scope.plain = false;
            }
        }
    }
    if ItemRef::downcast_pin::<Transform>(item).is_some() {
        scope.translation_only &= is_translation(&children_transform);
    }
    if item.as_ref().clips_children() {
        let clip_rect: LogicalRect =
            scope.transform.outer_transformed_rect(&geometry.cast()).cast();
        scope.clip = scope.clip.intersection(&clip_rect).unwrap_or_default();
        let corner = ItemRef::downcast_pin::<Clip>(item).map_or(0., |clip| {
            let radius = clip.logical_border_radius();
            radius.top_left.max(radius.top_right).max(radius.bottom_right).max(radius.bottom_left)
        });
        let inner = clip_rect.inflate(-corner, -corner);
        scope.inner_clip = Some(match scope.inner_clip {
            Some(outer) => outer.intersection(&inner).unwrap_or_default(),
            None => inner,
        });
    }

    let parent = scope.parent;
    scope.transform = children_transform;
    visit_children(item_rc.item_tree(), item_rc.index() as isize, scope, window_adapter, scan);
    if let Some(parent) = parent.filter(|parent| scan.hinted[*parent].layer == *item_rc) {
        scan.hinted[parent].end = scan.painted.len();
    }
}

/// The part of `rect` inside `clip`, if any.
/// Before layout, a position can be NaN.
/// `Rect::intersection` takes all of `clip` then, so such a rectangle has no visible part here.
fn visible_part(rect: LogicalRect, clip: &LogicalRect) -> Option<LogicalRect> {
    rect.is_finite().then(|| rect.intersection(clip)).flatten()
}

/// Whether the item draws anything itself, as opposed to only affecting how its children draw.
/// Items that draw nothing have an empty bounding rectangle.
fn paints_itself(item: Pin<ItemRef>) -> bool {
    if ItemRef::downcast_pin::<Clip>(item).is_some()
        || ItemRef::downcast_pin::<Opacity>(item).is_some()
        || ItemRef::downcast_pin::<Layer>(item).is_some()
        || ItemRef::downcast_pin::<Transform>(item).is_some()
    {
        return false;
    }
    if let Some(rectangle) = ItemRef::downcast_pin::<Rectangle>(item) {
        return !rectangle.background().is_transparent();
    }
    let border_rectangle_paints = |item: Pin<&dyn RenderBorderRectangle>| {
        !item.background().is_transparent()
            || (item.border_width().get() > 0. && !item.border_color().is_transparent())
    };
    if let Some(rectangle) = ItemRef::downcast_pin::<BasicBorderRectangle>(item) {
        return border_rectangle_paints(rectangle);
    }
    if let Some(rectangle) = ItemRef::downcast_pin::<BorderRectangle>(item) {
        return border_rectangle_paints(rectangle);
    }
    true
}

/// Whether the only child of `item_rc` is a layer with a hint.
fn wraps_hinted_layer(item_rc: &ItemRc) -> bool {
    item_rc.first_child().is_some_and(|child| {
        child.next_sibling().is_none()
            && child.downcast::<Layer>().is_some_and(|layer| is_hinted(layer.as_pin_ref()))
    })
}

fn is_hinted(layer: Pin<&Layer>) -> bool {
    layer.animates_position()
}

fn is_translation(transform: &ItemTransform) -> bool {
    transform.m11 == 1. && transform.m12 == 0. && transform.m21 == 0. && transform.m22 == 1.
}

impl Scan {
    /// Something that isn't a candidate paints `rect`, in window coordinates,
    /// inside the hinted layer at index `parent`.
    /// That only covers the layers inside the same one, since a plane shows them all together.
    fn paint(&mut self, parent: Option<usize>, rect: LogicalRect, blurs: bool) {
        self.painted.push((rect, blurs));
        let inside = parent.map_or(0, |parent| parent + 1);
        for layer in
            self.hinted[inside..].iter_mut().filter(|layer| layer.visible.intersects(&rect))
        {
            layer.covered = true;
        }
    }

    /// A covered layer paints over the ones below it inside the same hinted layer,
    /// unless it's on a plane, which a covered layer can't be on its own.
    fn into_candidates(mut self) -> Vec<PlaneCandidate> {
        let hinted = &mut self.hinted;
        for above in (0..hinted.len()).rev() {
            if !hinted[above].covered {
                continue;
            }
            let rect = hinted[above].visible;
            let inside = hinted[above].parent.map_or(0, |parent| parent + 1);
            for below in
                hinted[inside..above].iter_mut().filter(|below| below.visible.intersects(&rect))
            {
                below.covered = true;
            }
        }
        // What paints from each index of `painted` on.
        let mut painted_from = self.painted;
        let mut after = (LogicalRect::default(), false);
        for painted in painted_from.iter_mut().rev() {
            after = (after.0.union(&painted.0), after.1 || painted.1);
            *painted = after;
        }
        hinted
            .iter()
            .enumerate()
            .map(|(index, layer)| PlaneCandidate {
                covered_by: (index + 1..hinted.len())
                    .filter(|above| {
                        let above = &hinted[*above];
                        above.parent.is_none_or(|parent| parent < index)
                            && above.visible.intersects(&layer.visible)
                    })
                    .collect(),
                layer: layer.layer.clone(),
                rect: layer.rect,
                clip: layer.clip,
                origin: layer.origin,
                opacity: layer.opacity,
                cache_rendering_hint: layer.cache_rendering_hint,
                parent: layer.parent,
                covered: layer.covered,
                painted_after: painted_from.get(layer.end).map_or_else(Default::default, |p| p.0),
                blurs_after: painted_from.get(layer.end).is_some_and(|p| p.1),
            })
            .collect()
    }
}
