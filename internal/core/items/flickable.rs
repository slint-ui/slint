// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

// cSpell: ignore tmax tmin
//! The implementation details behind the Flickable

//! The `Flickable` item

use super::{
    Item, ItemConsts, ItemRc, ItemRendererRef, KeyEventResult, PointerEventButton, RenderingResult,
    VoidArg,
};
use crate::animations::Instant;
use crate::animations::simulations::decelerate::Decelerate;
use crate::animations::simulations::ease_in_out_sine::EaseInOutSine;
use crate::animations::simulations::rubber_band;
use crate::animations::simulations::spring::SpringPhysicalParameters;
use crate::animations::simulations::spring_flick::SpringFlick;
use crate::animations::simulations::{Direction, PositionSimulation, Simulation};
use crate::api::LogicalPosition;
use crate::input::InputEventFilterResult::ForwardEvent;
use crate::input::{
    FocusEvent, FocusEventResult, InputEventFilterResult, InputEventResult, MouseEvent, TouchPhase,
};
use crate::input::{InternalKeyEvent, TouchHistory};
use crate::item_rendering::CachedRenderingData;
use crate::item_tree::ItemWeak;
#[cfg(not(any(
    target_os = "ios",
    target_os = "linux",
    target_os = "none",
    target_os = "macos"
)))]
use crate::items::flickable::velocity_tracker::GeneralVelocityTracker;
#[cfg(any(target_os = "ios", target_os = "linux", target_os = "none"))]
use crate::items::flickable::velocity_tracker::IOsVelocityTracker;
#[cfg(target_os = "macos")]
use crate::items::flickable::velocity_tracker::MacOsVelocityTracker;
use crate::items::flickable::velocity_tracker::{Velocity, VelocityTracker as _};
use crate::items::{ScrollBehavior, SnapMode};
use crate::layout::{LayoutInfo, Orientation};
use crate::lengths::{
    LogicalBorderRadius, LogicalLength, LogicalPoint, LogicalRect, LogicalSize, LogicalVector,
    PointLengths, RectLengths,
};
use crate::once_box::OnceBox;
#[cfg(feature = "rtti")]
use crate::rtti::*;
use crate::window::{WindowAdapter, WindowInner};
use crate::{Callback, Coord, Property};
use alloc::rc::{Rc, Weak};
use const_field_offset::FieldOffsets;
use core::cell::RefCell;
use core::pin::Pin;
use core::time::Duration;
#[allow(unused)]
use euclid::num::Ceil;
use euclid::num::Zero;
use i_slint_core_macros::*;
#[allow(unused)]
use num_traits::Float;
mod animation;
mod velocity_tracker;
use animation::{FlickAnimation, FlickAnimationParameter};

/// Fixed-duration animation used for wheel scrolling, where we don't have enough phase
/// information to derive a fling velocity.
/// The unit is: millisecond
const WHEEL_SCROLL_DURATION: Duration = Duration::from_millis(180);
#[cfg(not(any(target_os = "ios", target_os = "linux", target_os = "none", target_os = "macos")))]
const VELOCITY_TRACKER_SAMPLES: usize = 20;
/// How long a pause between two tracked move samples is still considered part of the same
/// flick
const MOMENTUM_RETAIN_TIMEOUT: Duration = Duration::from_millis(100);

// https://github.com/androidx/androidx/blob/6c35dc9bdc74b5521a03319c5d98dc4dcfc3a4f9/compose/animation/animation-core/src/commonMain/kotlin/androidx/compose/animation/core/VectorizedAnimationSpec.kt#L801
// https://github.com/androidx/androidx/blob/6c35dc9bdc74b5521a03319c5d98dc4dcfc3a4f9/compose/animation/animation-core/src/commonMain/kotlin/androidx/compose/animation/core/AnimationSpec.kt#L144-L145
// https://github.com/androidx/androidx/blob/6c35dc9bdc74b5521a03319c5d98dc4dcfc3a4f9/compose/foundation/foundation/src/commonMain/kotlin/androidx/compose/foundation/Scroll.kt#L203-L205
const ANDROID_SCROLL_TO_STIFFNESS: f32 = 1500.;
// Measured on an iPhone
const UIKIT_SCROLL_TO_DURATION: Duration = Duration::from_millis(300);

// Linux and bare metal use the iOS tracker, which is cheaper than the least-squares fit.
#[cfg(any(target_os = "ios", target_os = "linux", target_os = "none"))]
type VelocityTracker = IOsVelocityTracker;
#[cfg(target_os = "macos")]
type VelocityTracker = MacOsVelocityTracker;
#[cfg(not(any(target_os = "ios", target_os = "linux", target_os = "none", target_os = "macos")))]
type VelocityTracker = GeneralVelocityTracker<VELOCITY_TRACKER_SAMPLES>;

#[derive(Clone, Copy)]
pub(crate) enum Dimension {
    X,
    Y,
}

/// Whether a feature is on, off, or depends on the platform
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
#[repr(u32)]
pub enum AutoBool {
    /// Depends on the platform, to imitate its native behavior
    #[default]
    Auto,
    /// Always on
    On,
    /// Always off
    Off,
}

/// The implementation of the `Flickable` element
#[repr(C)]
#[derive(FieldOffsets, Default, SlintElement)]
#[pin]
pub struct Flickable {
    pub content_x: Property<LogicalLength>,
    pub content_y: Property<LogicalLength>,
    pub content_width: Property<LogicalLength>,
    pub content_height: Property<LogicalLength>,
    pub snap_mode: Property<SnapMode>,

    pub interactive: Property<bool>,
    pub mouse_drag_pan_enabled: Property<bool>,

    // Not public api yet
    bounce: Property<AutoBool>,
    carry_momentum: Property<AutoBool>,

    pub flicked: Callback<VoidArg>,

    data: OnceBox<FlickableData>,

    /// FIXME: remove this
    pub cached_rendering_data: CachedRenderingData,
}

impl Item for Flickable {
    fn init(self: Pin<&Self>, self_rc: &ItemRc) {
        self.data.inner.borrow_mut().item = self_rc.downgrade();
        self.data.in_bound_change_handler.init_delayed(
            self_rc.slint_context().change_handler_queue(),
            self_rc.downgrade(),
            // Binding that returns if the Flickable is out of bounds:
            |self_weak| {
                let Some(flick_rc) = self_weak.upgrade() else {
                    return (false, false, Default::default());
                };
                let Some(flick) = flick_rc.downcast::<Flickable>() else {
                    return (false, false, Default::default());
                };
                let flick = flick.as_pin_ref();
                let geo = Self::geometry_without_virtual_keyboard(&flick_rc);

                let (inside_bounds_x, inside_bounds_y) = inside_bounds(
                    flick,
                    LogicalPoint::new(flick.content_x().get(), flick.content_y().get()),
                    &geo,
                );

                // An axis with a simulation is left to it, and it is only checked once the simulation is over,
                // as the limit may have moved since it started. Getting the position above finishes a simulation
                // that is over and removes its binding, so this has to be read after it.
                let animating_x =
                    Flickable::FIELD_OFFSETS.content_x().apply_pin(flick).has_binding();
                let animating_y =
                    Flickable::FIELD_OFFSETS.content_y().apply_pin(flick).has_binding();

                (!inside_bounds_x && !animating_x, !inside_bounds_y && !animating_y, geo)
            },
            // Change event handler that puts the Flickable in bounds if it's not already
            |self_weak, (x_out_of_bounds, y_out_of_bounds, geo)| {
                let Some(flick_rc) = self_weak.upgrade() else { return };
                let Some(flick) = flick_rc.downcast::<Flickable>() else { return };
                FlickableDataInner::move_within_limits(
                    flick.data.inner.try_borrow_mut().ok().as_deref_mut(),
                    &flick_rc,
                    *x_out_of_bounds,
                    *y_out_of_bounds,
                    geo,
                );
            },
        );
        self.data.limit_change_handler.init_delayed(
            self_rc.slint_context().change_handler_queue(),
            self_rc.downgrade(),
            |self_weak| {
                let Some(flick_rc) = self_weak.upgrade() else { return (0., 0.) };
                (
                    FlickableDataInner::flick_limits(&flick_rc, -1., Dimension::X),
                    FlickableDataInner::flick_limits(&flick_rc, -1., Dimension::Y),
                )
            },
            |self_weak, (limit_x, limit_y)| {
                let Some(flick_rc) = self_weak.upgrade() else { return };
                let Some(flick) = flick_rc.downcast::<Flickable>() else { return };
                if let Ok(inner) = flick.data.inner.try_borrow() {
                    inner.update_lower_simulation_limits(*limit_x, *limit_y);
                }
            },
        );
    }

    fn deinit(self: Pin<&Self>, _window_adapter: &Rc<dyn WindowAdapter>) {}

    fn layout_info(
        self: Pin<&Self>,
        _orientation: Orientation,
        _cross_axis_constraint: Coord,
        _window_adapter: &Rc<dyn WindowAdapter>,
        _self_rc: &ItemRc,
    ) -> LayoutInfo {
        LayoutInfo { stretch: 1., ..LayoutInfo::default() }
    }

    fn input_event_filter_before_children(
        self: Pin<&Self>,
        event: &MouseEvent,
        window_adapter: &Rc<dyn WindowAdapter>,
        self_rc: &ItemRc,
        _: &mut super::MouseCursorInner,
    ) -> InputEventFilterResult {
        if let Some(pos) = event.position() {
            let geometry = Self::geometry_without_virtual_keyboard(self_rc);

            if (pos.x < 0 as _
                || pos.y < 0 as _
                || pos.x_length() > geometry.width_length()
                || pos.y_length() > geometry.height_length())
                && self.data.inner.borrow().pressed_mouse_state.is_none()
            {
                return InputEventFilterResult::Intercept;
            }
        }
        if !self.accepts_pan_event(event) {
            return InputEventFilterResult::ForwardAndIgnore;
        }
        self.data.handle_mouse_filter(self, event, window_adapter, self_rc)
    }

    fn input_event(
        self: Pin<&Self>,
        event: &MouseEvent,
        window_adapter: &Rc<dyn WindowAdapter>,
        self_rc: &ItemRc,
        _: &mut super::MouseCursorInner,
    ) -> InputEventResult {
        if !self.accepts_pan_event(event) {
            return InputEventResult::EventIgnored;
        }
        if let Some(pos) = event.position() {
            let geometry = Self::geometry_without_virtual_keyboard(self_rc);
            if matches!(event, MouseEvent::Wheel { .. } | MouseEvent::Pressed { .. })
                && (pos.x < 0 as _
                    || pos.y < 0 as _
                    || pos.x_length() > geometry.width_length()
                    || pos.y_length() > geometry.height_length())
            {
                return InputEventResult::EventIgnored;
            }
        }

        self.data.handle_mouse(self, event, window_adapter, self_rc)
    }

    fn capture_key_event(
        self: Pin<&Self>,
        _: &InternalKeyEvent,
        _window_adapter: &Rc<dyn WindowAdapter>,
        _self_rc: &ItemRc,
    ) -> KeyEventResult {
        KeyEventResult::EventIgnored
    }

    fn key_event(
        self: Pin<&Self>,
        _: &InternalKeyEvent,
        _window_adapter: &Rc<dyn WindowAdapter>,
        _self_rc: &ItemRc,
    ) -> KeyEventResult {
        KeyEventResult::EventIgnored
    }

    fn focus_event(
        self: Pin<&Self>,
        _: &FocusEvent,
        _window_adapter: &Rc<dyn WindowAdapter>,
        _self_rc: &ItemRc,
    ) -> FocusEventResult {
        FocusEventResult::FocusIgnored
    }

    fn render(
        self: Pin<&Self>,
        backend: &mut ItemRendererRef,
        _self_rc: &ItemRc,
        size: LogicalSize,
    ) -> RenderingResult {
        (*backend).combine_clip(
            LogicalRect::new(LogicalPoint::default(), size),
            LogicalBorderRadius::zero(),
        );
        RenderingResult::ContinueRenderingChildren
    }

    fn bounding_rect(
        self: core::pin::Pin<&Self>,
        _window_adapter: &Rc<dyn WindowAdapter>,
        _self_rc: &ItemRc,
        geometry: LogicalRect,
    ) -> LogicalRect {
        geometry
    }

    fn clips_children(self: core::pin::Pin<&Self>) -> bool {
        true
    }
}

impl ItemConsts for Flickable {
    const cached_rendering_data_offset: const_field_offset::FieldOffset<Self, CachedRenderingData> =
        Self::FIELD_OFFSETS.cached_rendering_data().as_unpinned_projection();
}

impl Flickable {
    pub(crate) fn reduced_motion(self_rc: &ItemRc) -> bool {
        self_rc.slint_context().motion_preference() == crate::MotionPreference::Reduced
    }

    pub fn scroll_to(
        self: Pin<&Self>,
        self_rc: &ItemRc,
        position: LogicalPosition,
        scroll_behavior: ScrollBehavior,
    ) {
        self.scroll_to_point(self_rc, position.to_euclid(), scroll_behavior);
    }

    /// Returns the `content-x` and `content-y` that the Flickable scrolls to.
    fn scroll_to_point(
        self: Pin<&Self>,
        self_rc: &ItemRc,
        position: LogicalPoint,
        scroll_behavior: ScrollBehavior,
    ) -> LogicalVector {
        self.data.inner.borrow_mut().scroll_to(self, self_rc, position, scroll_behavior)
    }

    fn content(self: Pin<&Self>, dimension: Dimension) -> Pin<&Property<LogicalLength>> {
        match dimension {
            Dimension::X => Self::FIELD_OFFSETS.content_x(),
            Dimension::Y => Self::FIELD_OFFSETS.content_y(),
        }
        .apply_pin(self)
    }

    /// Moves the content along `dimension` with `simulation`, which this Flickable owns.
    /// Any other scroll or gesture drops the simulation, see [`SimulationSource::Synthetic`].
    pub(crate) fn start_content_simulation<S: Simulation + PositionSimulation + 'static>(
        self: Pin<&Self>,
        self_rc: &ItemRc,
        simulation: S,
        dimension: Dimension,
    ) -> Weak<RefCell<S>> {
        let simulation = FlickableDataInner::set_simulation(&self.content(dimension), simulation);
        let weak = Rc::downgrade(&simulation);
        let simulation = Some(simulation as Rc<RefCell<dyn PositionSimulation>>);
        let (x_simulation, y_simulation) = match dimension {
            Dimension::X => (simulation, None),
            Dimension::Y => (None, simulation),
        };
        self.data.inner.borrow_mut().running_animation = Some(RunningSimulation {
            weak: self_rc.downgrade(),
            x_simulation,
            y_simulation,
            source: SimulationSource::Synthetic,
        });
        weak
    }

    /// Stops the simulation that [`Self::start_content_simulation`] started, and leaves the content where it is.
    pub(crate) fn stop_content_simulation(self: Pin<&Self>, dimension: Dimension) {
        self.data.inner.borrow_mut().running_animation = None;
        self.content(dimension).remove_binding();
    }

    pub fn flicking_ongoing(self: Pin<&Self>) -> bool {
        self.data.inner.borrow().capture_events.is_some()
    }

    /// The flickable limit if a simulation is running otherwise None
    pub fn simulation_flick_limit_y(self: Pin<&Self>) -> Option<LogicalLength> {
        let inner = self.data.inner.borrow();
        let running = inner.running_animation.as_ref()?;
        let item_rc = running.weak.upgrade()?;
        let flick_velocity = match running.y_simulation.as_ref()?.borrow().direction()? {
            Direction::Increasing => 1.,
            Direction::Decreasing => -1.,
        };
        Some(LogicalLength::new(FlickableDataInner::flick_limits(
            &item_rc,
            flick_velocity,
            Dimension::Y,
        ) as Coord))
    }

    pub fn update_simulation_limit_y(self: Pin<&Self>, limit: LogicalLength) {
        if let Some(simulation) = self
            .data
            .inner
            .borrow()
            .running_animation
            .as_ref()
            .and_then(|running| running.y_simulation.as_ref())
        {
            simulation.borrow_mut().update_limit(limit.get() as f32);
        }
    }

    /// Sets the `content-y` positions the content comes to rest at, for `snap-mode`.
    pub(crate) fn set_snap_points(self: Pin<&Self>, points: Option<SnapPoints>) {
        if let Ok(mut inner) = self.data.inner.try_borrow_mut() {
            inner.snap_points = points;
        }
    }

    /// Moves the content to a snap position, unless it's at one or already moving to one.
    pub(crate) fn snap(self: Pin<&Self>) {
        if let Ok(mut inner) = self.data.inner.try_borrow_mut() {
            inner.snap(self);
        }
    }

    /// Overrides the scrolling physics that depend on the platform otherwise.
    /// For Slint's internal tests.
    pub fn set_physics(self: Pin<&Self>, bounce: AutoBool, carry_momentum: AutoBool) {
        Self::FIELD_OFFSETS.bounce().apply_pin(self).set(bounce);
        Self::FIELD_OFFSETS.carry_momentum().apply_pin(self).set(carry_momentum);
    }

    /// Sets the snap mode, like the `snap-mode` property does from .slint.
    /// For Slint's internal tests.
    pub fn set_snap_mode(self: Pin<&Self>, snap_mode: SnapMode) {
        Self::FIELD_OFFSETS.snap_mode().apply_pin(self).set(snap_mode);
    }

    /// Whether the event may pan this Flickable, given that `interactive` and
    /// `mouse-drag-pan-enabled` can disable it.
    fn accepts_pan_event(self: Pin<&Self>, event: &MouseEvent) -> bool {
        match event {
            MouseEvent::Wheel { .. } => true,
            MouseEvent::Pressed { .. } | MouseEvent::Moved { .. } | MouseEvent::Released { .. } => {
                self.interactive() && (event.is_from_touch() || self.mouse_drag_pan_enabled())
            }
            MouseEvent::Exit
            | MouseEvent::DragMove { .. }
            | MouseEvent::Drop { .. }
            | MouseEvent::PinchGesture { .. }
            | MouseEvent::RotationGesture { .. } => self.interactive(),
        }
    }

    fn choose_min_move(
        current_view_start: Coord, // cx or cy
        view_len: Coord,           // w or h
        content_len: Coord,        // cw or ch
        points: impl Iterator<Item = Coord>,
    ) -> Coord {
        // Feasible translations t such that for all p: cx+t <= p <= cx+t+w
        // -> t in [max_i(p_i - (cx + w)), min_i(p_i - cx)]
        let zero = 0 as Coord;
        let mut lower = Coord::MIN;
        let mut upper = Coord::MAX;

        for p in points {
            lower = lower.max(p - (current_view_start + view_len));
            upper = upper.min(p - current_view_start);
        }

        if lower > upper {
            // No translation can include all points simultaneously; pick nearest bound direction.
            // This happens only with NaNs; guard anyway.
            return zero;
        }

        // Allowed translation interval due to scroll limits
        let max_scroll = (content_len - view_len).max(zero);
        let tmin = -current_view_start; // cannot scroll before 0
        let tmax = max_scroll - current_view_start; // cannot scroll past max

        let i_min = lower.max(tmin);
        let i_max = upper.min(tmax);

        if i_min <= i_max {
            if zero < i_min {
                i_min
            } else if zero > i_max {
                i_max
            } else {
                zero
            }
        // Intervals disjoint: choose closest allowed translation to feasible interval
        // either entirely left or right
        } else if tmax < lower {
            tmax
        } else {
            tmin
        }
    }

    /// Scroll the Flickable so that all of the points are visible at the same time (if possible).
    /// The points have to be in the content's coordinate space.
    /// Returns the `content-x` and `content-y` that the Flickable scrolls to.
    pub(crate) fn reveal_points(
        self: Pin<&Self>,
        self_rc: &ItemRc,
        pts: &[LogicalPoint],
        scroll_behavior: ScrollBehavior,
    ) -> LogicalVector {
        if pts.is_empty() {
            return LogicalVector::from_lengths(self.content_x(), self.content_y());
        }

        // visible viewport size from base Item
        let geo = Self::geometry_without_virtual_keyboard(self_rc);

        // content extents and current content origin
        let cw = Self::FIELD_OFFSETS.content_width().apply_pin(self).get().0;
        let ch = Self::FIELD_OFFSETS.content_height().apply_pin(self).get().0;
        let cx = -Self::FIELD_OFFSETS.content_x().apply_pin(self).get().0;
        let cy = -Self::FIELD_OFFSETS.content_y().apply_pin(self).get().0;

        // choose minimal translation along each axis
        let tx = Self::choose_min_move(cx, geo.width(), cw, pts.iter().map(|p| p.x));
        let ty = Self::choose_min_move(cy, geo.height(), ch, pts.iter().map(|p| p.y));
        if tx == 0 as Coord && ty == 0 as Coord {
            return LogicalVector::from_lengths(self.content_x(), self.content_y());
        }

        let new_cx = cx + tx;
        let new_cy = cy + ty;

        self.scroll_to_point(self_rc, LogicalPoint::new(new_cx, new_cy), scroll_behavior)
    }

    pub(crate) fn geometry_without_virtual_keyboard(self_rc: &ItemRc) -> LogicalRect {
        let mut geometry = self_rc.geometry();

        // subtract keyboard rect if needed
        if let Some((window_width, (keyboard_pos, keyboard_size))) =
            self_rc.window_adapter().and_then(|window_adapter| {
                let window = window_adapter.window();
                let keyboard_rect = window.virtual_keyboard(crate::InternalToken)?;
                let window_item = WindowInner::from_pub(window).window_item()?;
                Some((window_item.as_pin_ref().width().get(), keyboard_rect))
            })
        {
            let self_in_window_coordinates = self_rc.map_to_native_window(geometry.origin);
            // Only a keyboard that spans the part of the flickable inside the window clips it,
            // or the whole window if the flickable is beside it.
            let mut visible_left = self_in_window_coordinates.x.max(0 as Coord);
            let mut visible_right =
                (self_in_window_coordinates.x + geometry.width()).min(window_width);
            if visible_left >= visible_right {
                (visible_left, visible_right) = (0 as Coord, window_width);
            }
            if (keyboard_pos.x as Coord) <= visible_left
                && ((keyboard_pos.x + keyboard_size.width) as Coord) >= visible_right
                && (keyboard_pos.y as Coord) < (self_in_window_coordinates.y + geometry.height())
            {
                geometry.size.height = keyboard_pos.y as Coord - self_in_window_coordinates.y;
            }
        }
        geometry
    }
}

/// The distance required before it starts flicking if there is another item intercepting the mouse.
#[cfg(not(target_os = "ios"))]
pub(super) const DISTANCE_THRESHOLD: LogicalLength = LogicalLength::new(8 as _);
#[cfg(target_os = "ios")]
pub(super) const DISTANCE_THRESHOLD: LogicalLength = LogicalLength::new(10 as _);
/// Time required before we stop caring about child event if the mouse hasn't been moved
pub(super) const DURATION_THRESHOLD: Duration = Duration::from_millis(500);
/// The delay to which press are forwarded to the inner item
pub(super) const FORWARD_DELAY: Duration = Duration::from_millis(100);
/// Duration to filter scroll events from children after receiving a scroll event
/// Note: This needs to be rather long, as that makes it more intuitive when scrolling with the
/// mouse in concrete steps.
/// The user can always override this by moving the mouse
/// The value was tuned by hand, could be adjusted with further user feedback
pub(super) const SCROLL_FILTER_DURATION: Duration = Duration::from_millis(800);
/// Short duration for scroll event filtering, used when the end of the flickable is reached.
pub(super) const SHORT_SCROLL_FILTER_DURATION: Duration =
    Duration::from_millis(SCROLL_FILTER_DURATION.as_millis() as u64 / 2);
/// How far the user has to move the mouse to stop filtering scroll event from children after receiving a scroll event
pub(super) const SCROLL_FILTER_DISTANCE_SQUARED: LogicalLength = LogicalLength::new(4 as _);

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
enum CaptureEvents {
    MouseStart,
    MouseMove,
    /// We captured a mouse wheel event but we did not yet decide if we are taking it or
    /// if a child is taking it
    WheelStart,
    WheelMove,
}

struct RunningSimulation {
    weak: ItemWeak,
    x_simulation: Option<Rc<RefCell<dyn PositionSimulation>>>,
    y_simulation: Option<Rc<RefCell<dyn PositionSimulation>>>,
    source: SimulationSource,
}

/// What started a [`RunningSimulation`].
#[derive(Clone, Copy, PartialEq)]
enum SimulationSource {
    /// A wheel scroll or a gesture; a following wheel scroll or fling continues its motion.
    InputEvent,
    /// A call such as `scroll-to()`; a following wheel scroll or fling replaces its motion.
    Synthetic,
}

/// The `content-y` positions a Flickable comes to rest at, for `snap-mode`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct SnapPoints {
    /// The measured positions, in descending order.
    pub(crate) positions: alloc::vec::Vec<f32>,
    /// The distance between the estimated positions before and after `positions`.
    pub(crate) pitch: f32,
    /// The lowest position the content can rest at; the highest is 0.
    pub(crate) min: f32,
}

impl SnapPoints {
    /// The position at `index`, counted from the first of `positions`.
    fn position(&self, index: isize) -> f32 {
        let last = self.positions.len() as isize - 1;
        if index < 0 {
            self.positions[0] - index as f32 * self.pitch
        } else if index > last {
            self.positions[last as usize] - (index - last) as f32 * self.pitch
        } else {
            self.positions[index as usize]
        }
    }

    fn nearest_index(&self, y: f32) -> isize {
        let last = self.positions.len() - 1;
        let steps = |distance: f32| {
            if self.pitch > 0. { (distance / self.pitch).round() as isize } else { 0 }
        };
        if y >= self.positions[0] {
            -steps(y - self.positions[0])
        } else if y <= self.positions[last] {
            last as isize + steps(self.positions[last] - y)
        } else {
            (0..=last)
                .min_by(|a, b| {
                    (self.positions[*a] - y).abs().total_cmp(&(self.positions[*b] - y).abs())
                })
                .unwrap_or(0) as isize
        }
    }

    /// The position closest to `y`.
    pub(crate) fn nearest(&self, y: f32) -> f32 {
        if self.positions.is_empty() {
            return y;
        }
        self.position(self.nearest_index(y)).clamp(self.min, 0.)
    }

    /// The first position beyond `y` in `direction`, where positive is towards higher positions.
    pub(crate) fn next(&self, y: f32, direction: f32) -> f32 {
        if self.positions.is_empty() {
            return y;
        }
        let mut index = self.nearest_index(y);
        if direction > 0. && self.position(index) <= y + SNAP_EPSILON {
            index -= 1;
        } else if direction < 0. && self.position(index) >= y - SNAP_EPSILON {
            index += 1;
        }
        self.position(index).clamp(self.min, 0.)
    }
}

/// How close to a snap position counts as on it.
const SNAP_EPSILON: f32 = 0.5;

#[derive(Default)]
struct FlickableDataInner {
    /// The time and position in which the press was made
    ///
    /// The position is in the coordinate system of the flickable, not of the content element.
    pressed_mouse_state: Option<(Instant, LogicalPoint)>,
    /// The last mouse position received, used to calculate the delta when flicking with the mouse.
    ///
    /// This position is in the coordinate system of the flickable, not of the content element.
    last_mouse_position: Option<LogicalPoint>,
    /// Set to true if the flickable is flicking and capturing all mouse event, not forwarding back to the children
    capture_events: Option<CaptureEvents>,
    /// Heuristics for filtering scroll events from children after we have scrolled ourselves.
    /// We want to filter those to prevent the case where the user scrolls with the mouse wheel,
    /// but the mouse now moves over a child item, and that item captures the scroll event.
    /// We use two heuristics: First, a timeout after we received a scroll event, and second, if the mouse moves we
    /// stop filtering scroll event until the next scroll event.
    last_scroll_event: Option<(Instant, LogicalPoint)>,

    /// Ringbuffer to store the last move deltas. From those data the velocity can be
    /// calculated required for the animation after the release event
    velocity_rb: VelocityTracker,

    /// The animation details of the currently running animation for smooth mouse wheel, touchpad and touch screen scrolling.
    /// This allows us to add the missing delta of the animation to the next scroll event if the user scrolls again
    /// before the animation is finished.
    running_animation: Option<RunningSimulation>,

    retained_velocity: Velocity,

    pending_flicked: bool,

    /// This Flickable, once it's initialized.
    item: ItemWeak,
    /// Where the content comes to rest, if it snaps.
    snap_points: Option<SnapPoints>,
}

impl FlickableDataInner {
    /// Lose momentum if certain conditions are not fulfilled
    fn maybe_lose_momentum(&mut self, tick: &Instant) {
        let last_activity = self
            .last_scroll_event
            .map(|(time, _)| time)
            .max(self.pressed_mouse_state.map(|(time, _)| time));
        if last_activity.is_none_or(|time| (*tick - time) > MOMENTUM_RETAIN_TIMEOUT) {
            self.retained_velocity = Default::default();
        }
    }

    fn subtract_distance_threshold(delta: Coord) -> Coord {
        if delta >= 0 as Coord {
            (delta - DISTANCE_THRESHOLD.0).max(0 as Coord)
        } else {
            (delta + DISTANCE_THRESHOLD.0).min(0 as Coord)
        }
    }

    fn should_capture_scroll(&self, timeout: Duration, position: LogicalPoint) -> bool {
        self.last_scroll_event.is_some_and(|(last_time, last_position)| {
            // Note: Squared length for MCU support, which use i32 coords.
            crate::animations::current_tick() - last_time < timeout
                && LogicalLength::new((last_position - position).square_length().abs())
                    < SCROLL_FILTER_DISTANCE_SQUARED
        })
    }

    /// Whether the delta is a scroll in a orthogonal direction than what is allowed by the Flickable
    #[allow(clippy::nonminimal_bool)] // more readable this way
    fn is_allowed_scroll_direction(
        flick: Pin<&Flickable>,
        delta: LogicalVector,
        flick_rc: &ItemRc,
    ) -> bool {
        let geo = Flickable::geometry_without_virtual_keyboard(flick_rc);

        let allowed_y = delta.y != 0 as Coord && flick.content_height() > geo.height_length();
        let allowed_x = delta.x != 0 as Coord && flick.content_width() > geo.width_length();

        allowed_x || allowed_y
    }

    /// Calculate the position offset of this scroll move. If we would go beyond the limits and bouncing is enabled
    /// the move is rubber-banded so the user cannot go far beyond the limits
    fn calculate_move_offset(
        &self,
        current_pos: LogicalPoint,
        delta: LogicalVector,
        flick: Pin<&Flickable>,
        flick_rc: &ItemRc,
    ) -> LogicalVector {
        let geo = Flickable::geometry_without_virtual_keyboard(flick_rc);
        let use_bounce_x = FlickAnimation::use_bounce(effective_bounce(flick, &geo, Dimension::X));
        let use_bounce_y = FlickAnimation::use_bounce(effective_bounce(flick, &geo, Dimension::Y));
        FlickAnimation::rubber_band_move(
            current_pos,
            delta,
            flick,
            &geo,
            use_bounce_x,
            use_bounce_y,
        ) - current_pos
    }

    fn track_press(&mut self, event_time: Instant) {
        self.last_mouse_position = None;
        self.velocity_rb = VelocityTracker::default();
        self.velocity_rb.push(event_time, LogicalVector::default());
    }

    fn track_move(&mut self, event_time: Instant, position: LogicalPoint, history: &TouchHistory) {
        let Some(mut previous_position) =
            self.last_mouse_position.or(self.pressed_mouse_state.map(|(_, position)| position))
        else {
            return;
        };
        let mut last_time = self.velocity_rb.last_time().unwrap_or_default();
        for (sample_position, sample_time) in
            history.history.iter().copied().chain(core::iter::once((position, event_time)))
        {
            last_time = last_time.max(sample_time);
            self.track_delta(last_time, sample_position - previous_position);
            previous_position = sample_position;
        }
        self.last_mouse_position = Some(position);
    }

    fn track_delta(&mut self, event_time: Instant, delta: LogicalVector) {
        self.maybe_lose_momentum(&event_time);
        self.velocity_rb.push(event_time, delta);
    }

    /// Execute a scroll move
    fn scroll_move(
        &mut self,
        flick: Pin<&Flickable>,
        flick_rc: &ItemRc,
        position: LogicalPoint,
        delta: LogicalVector,
        content_x: &Pin<&Property<LogicalLength>>,
        content_y: &Pin<&Property<LogicalLength>>,
    ) -> bool {
        let current_tick = crate::animations::current_tick();
        let current_pos = LogicalPoint::from_lengths(content_x.get(), content_y.get());

        // We calculate the new content position by adding the mouse delta in the flickable
        // coordinate system to the current content position.
        // Do not rely on the existing content position to be stable, as e.g. the
        // ListView will continuously update it.
        // So we cannot calculate the delta in content coordinates.
        let new_pos = current_pos + self.calculate_move_offset(current_pos, delta, flick, flick_rc);
        content_x.set(new_pos.x_length());
        content_y.set(new_pos.y_length());

        self.last_scroll_event = Some((current_tick, position));

        // Indicate if flicked
        current_pos.x_length() != new_pos.x_length() || current_pos.y_length() != new_pos.y_length()
    }

    fn process_wheel_event(
        &mut self,
        flick: Pin<&Flickable>,
        mut delta: LogicalVector,
        position: LogicalPoint,
        phase: TouchPhase,
        event_time: Instant,
        flick_rc: &ItemRc,
    ) -> InputEventResult {
        let content_x = (Flickable::FIELD_OFFSETS.content_x()).apply_pin(flick);
        let content_y = (Flickable::FIELD_OFFSETS.content_y()).apply_pin(flick);
        if phase != TouchPhase::Started
            && delta != LogicalVector::default()
            && !Self::is_allowed_scroll_direction(flick, delta, flick_rc)
        {
            // Release the capture immediately, this event is not meant for this Flickable.
            self.capture_events = None;
            self.last_scroll_event = None;
            content_x.remove_binding();
            content_y.remove_binding();
            self.running_animation = None;
            self.velocity_rb = Default::default();
            return InputEventResult::EventIgnored;
        }

        if self.capture_events.is_none()
            && matches!(phase, TouchPhase::Moved)
            && let Some(RunningSimulation {
                x_simulation,
                y_simulation,
                source: SimulationSource::InputEvent,
                ..
            }) = &self.running_animation
        {
            // If the animation is not finished, we add the remaining animations delta.
            let now = crate::animations::current_tick();

            if let Some(x_simulation) = x_simulation {
                delta.x += x_simulation.borrow().remaining_distance(now) as Coord;
            }
            if let Some(y_simulation) = y_simulation {
                delta.y += y_simulation.borrow().remaining_distance(now) as Coord;
            }
        }

        if phase != TouchPhase::Ended {
            if phase == TouchPhase::Started {
                self.capture_momentum();
            }

            content_x.remove_binding();
            content_y.remove_binding();
            self.running_animation = None;
        }

        let mut flicked = false;
        match phase {
            TouchPhase::Cancelled => {
                self.track_delta(event_time, delta);
                flicked =
                    self.scroll_move(flick, flick_rc, position, delta, &content_x, &content_y);
            }
            TouchPhase::Started => {
                self.velocity_rb = VelocityTracker::default();
                self.capture_events = Some(CaptureEvents::WheelStart);
                self.last_scroll_event = Some((crate::animations::current_tick(), position));
            }
            TouchPhase::Moved => {
                if let Some(capture) = self.capture_events
                    && matches!(capture, CaptureEvents::WheelStart | CaptureEvents::WheelMove)
                {
                    if matches!(capture, CaptureEvents::WheelStart) {
                        // Otherwise we'd jump instead of starting the drag smoothly.
                        delta.x = Self::subtract_distance_threshold(delta.x);
                        delta.y = Self::subtract_distance_threshold(delta.y);
                    }

                    self.track_delta(event_time, delta);
                    // Touchpad case with different phases
                    flicked =
                        self.scroll_move(flick, flick_rc, position, delta, &content_x, &content_y);
                    self.capture_events = Some(CaptureEvents::WheelMove);
                } else if Flickable::reduced_motion(flick_rc) {
                    // Mousewheel case with no phase, and the user asked for less motion
                    let current_pos = LogicalPoint::from_lengths(content_x.get(), content_y.get());
                    let target = self.scroll_to(
                        flick,
                        flick_rc,
                        -(current_pos + delta),
                        ScrollBehavior::Instant,
                    );
                    flicked = target != current_pos.to_vector();
                    self.last_scroll_event = Some((crate::animations::current_tick(), position));
                } else {
                    // Mousewheel case with no phase
                    // Add a short animation that covers the delta for smooth scrolling
                    //
                    // Note that this animation must support the content_x/_y and width/height
                    // changing, as e.g. the ListView might resize the content if it gets a new size
                    // estimate.
                    //
                    // At the time of writing, in practice this means we must use a physics animation.
                    let geo = Flickable::geometry_without_virtual_keyboard(flick_rc);
                    let x_simulation =
                        Self::wheel_simulation(flick, flick_rc, Dimension::X, delta.x, &geo);
                    let y_simulation =
                        Self::wheel_simulation(flick, flick_rc, Dimension::Y, delta.y, &geo);

                    if delta.x != 0 as Coord || delta.y != 0 as Coord {
                        self.pending_flicked = true;
                    }

                    self.running_animation = Some(RunningSimulation {
                        x_simulation,
                        y_simulation,
                        weak: flick_rc.downgrade(),
                        source: SimulationSource::InputEvent,
                    });
                    self.last_scroll_event = Some((crate::animations::current_tick(), position));
                }
            }
            TouchPhase::Ended => {
                let moved =
                    self.capture_events.is_some_and(|capture| capture == CaptureEvents::WheelMove);
                if moved {
                    self.animate(flick, flick_rc, event_time);
                }
                self.capture_events = None;
                if !moved {
                    self.move_within_limits_if_outside(flick, flick_rc);
                }
                self.snap(flick);
                return if self.should_capture_scroll(SHORT_SCROLL_FILTER_DURATION, position) {
                    InputEventResult::EventAccepted
                } else {
                    InputEventResult::EventIgnored
                };
            }
        }

        if flicked {
            self.pending_flicked = true;
            InputEventResult::EventAccepted
        } else if self.should_capture_scroll(SHORT_SCROLL_FILTER_DURATION, position) {
            // After reaching the end, keep accepting the input event for a while longer, then time
            // out (by not updating the last_scroll_event)
            if phase == TouchPhase::Started {
                InputEventResult::EventIgnored
            } else {
                InputEventResult::EventAccepted
            }
        } else {
            self.last_scroll_event = None;
            InputEventResult::EventIgnored
        }
    }

    fn capture_momentum(&mut self) {
        self.retained_velocity = self
            .running_animation
            .as_ref()
            .filter(|sim| sim.source == SimulationSource::InputEvent)
            .map(|sim| {
                let now = crate::animations::current_tick();
                Velocity::new(
                    sim.x_simulation
                        .as_ref()
                        .map(|sim| sim.borrow().remaining_velocity(now))
                        .unwrap_or_default(),
                    sim.y_simulation
                        .as_ref()
                        .map(|sim| sim.borrow().remaining_velocity(now))
                        .unwrap_or_default(),
                )
            })
            .unwrap_or_default();
    }

    /// Moves the limit of the running simulations that end at the lower limit.
    fn update_lower_simulation_limits(&self, limit_x: f32, limit_y: f32) {
        let Some(running) = &self.running_animation else { return };
        for (simulation, limit) in
            [(&running.x_simulation, limit_x), (&running.y_simulation, limit_y)]
        {
            if let Some(mut simulation) = simulation.as_ref().and_then(|s| s.try_borrow_mut().ok())
                && simulation.direction() == Some(Direction::Decreasing)
            {
                simulation.update_limit(limit);
            }
        }
    }

    fn flick_limits(flick_rc: &ItemRc, flick_velocity: f32, dimension: Dimension) -> f32 {
        if flick_velocity >= 0. {
            return 0.0;
        }
        let Some(flick) = flick_rc.downcast::<Flickable>() else { return 0.0 };
        let flick = flick.as_pin_ref();
        let geo = Flickable::geometry_without_virtual_keyboard(flick_rc);
        let limit = ensure_in_bound(
            flick,
            LogicalPoint::from_lengths(-flick.content_width(), -flick.content_height()),
            &geo,
            false,
            false,
        );
        match dimension {
            Dimension::X => limit.x_length().get() as f32,
            Dimension::Y => limit.y_length().get() as f32,
        }
    }

    fn move_within_limits(
        mut self_: Option<&mut Self>,
        flick_rc: &ItemRc,
        x_out_of_bounds: bool,
        y_out_of_bounds: bool,
        geo: &LogicalRect,
    ) {
        let Some(flick) = flick_rc.downcast::<Flickable>() else { return };
        if !x_out_of_bounds && !y_out_of_bounds {
            return;
        }
        let flick = flick.as_pin_ref();
        let use_bounce_x = FlickAnimation::use_bounce(effective_bounce(flick, geo, Dimension::X))
            && self_.is_some();
        let use_bounce_y = FlickAnimation::use_bounce(effective_bounce(flick, geo, Dimension::Y))
            && self_.is_some();
        let vpx = flick.content_x();
        let vpy = flick.content_y();
        let p = ensure_in_bound(
            flick,
            LogicalPoint::from_lengths(vpx, vpy),
            geo,
            use_bounce_x,
            use_bounce_y,
        );

        let x = (Flickable::FIELD_OFFSETS.content_x()).apply_pin(flick);
        if x_out_of_bounds && !x.has_binding() {
            if !use_bounce_x {
                x.set(p.x_length());
            } else if let Some(inner) = self_.as_deref_mut()
                && inner.capture_events.is_none()
                && inner.pressed_mouse_state.is_none()
            {
                inner.start_spring_back(flick, flick_rc, Dimension::X, geo);
            }
        }

        let y = (Flickable::FIELD_OFFSETS.content_y()).apply_pin(flick);
        if y_out_of_bounds && !y.has_binding() {
            if !use_bounce_y {
                y.set(p.y_length());
            } else if let Some(inner) = self_
                && inner.capture_events.is_none()
                && inner.pressed_mouse_state.is_none()
            {
                inner.start_spring_back(flick, flick_rc, Dimension::Y, geo);
            }
        }
    }

    fn move_within_limits_if_outside(&mut self, flick: Pin<&Flickable>, flick_rc: &ItemRc) {
        let geo = Flickable::geometry_without_virtual_keyboard(flick_rc);
        let (inside_bounds_x, inside_bounds_y) = inside_bounds(
            flick,
            LogicalPoint::new(flick.content_x().get(), flick.content_y().get()),
            &geo,
        );
        Self::move_within_limits(Some(self), flick_rc, !inside_bounds_x, !inside_bounds_y, &geo);
    }

    /// Starts the animation for one axis of a wheel tick that has no phase.
    fn wheel_simulation(
        flick: Pin<&Flickable>,
        flick_rc: &ItemRc,
        dimension: Dimension,
        delta: Coord,
        geo: &LogicalRect,
    ) -> Option<Rc<RefCell<dyn PositionSimulation>>> {
        if delta == Coord::default() {
            return None;
        }
        let content = flick.content(dimension);
        let limit = Self::flick_limits(flick_rc, delta as f32, dimension);
        let past_limit = (content.get().0 as f32 - limit) * delta as f32 > 0.;
        if past_limit {
            return Some(Self::spring_back(flick, flick_rc, dimension, geo, 0.));
        }
        Some(Self::set_simulation(
            &content,
            FlickAnimation::create_animation(
                FlickAnimationParameter::Distance {
                    delta: delta as f32,
                    duration: WHEEL_SCROLL_DURATION,
                },
                effective_bounce(flick, geo, dimension),
                content.get().0 as f32,
                limit,
            ),
        ))
    }

    /// Springs the content back to the limit it is beyond.
    /// `drag_velocity` is the pointer's velocity at the release.
    fn spring_back(
        flick: Pin<&Flickable>,
        flick_rc: &ItemRc,
        dimension: Dimension,
        geo: &LogicalRect,
        drag_velocity: f32,
    ) -> Rc<RefCell<dyn PositionSimulation>> {
        let content = flick.content(dimension);
        let curr_val = content.get().0 as f32;
        // Spring back to whichever edge we're already past
        let limit = Self::flick_limits(flick_rc, curr_val, dimension);
        let viewport_length = match dimension {
            Dimension::X => geo.width_length().get(),
            Dimension::Y => geo.height_length().get(),
        } as f32;
        let velocity = if viewport_length > 0. {
            let overscroll = rubber_band::uncompress(curr_val - limit, viewport_length);
            drag_velocity * rubber_band::compress_slope(overscroll, viewport_length)
        } else {
            0.
        };
        Self::set_simulation(
            &content,
            FlickAnimation::create_spring_animation(
                curr_val,
                limit,
                crate::animations::current_tick(),
                velocity,
                drag_velocity.abs(),
            ),
        )
    }

    /// Moves the content on one axis to the nearest edge at once.
    fn put_back_in_bounds(flick: Pin<&Flickable>, dimension: Dimension, geo: &LogicalRect) {
        let current = LogicalPoint::from_lengths(flick.content_x(), flick.content_y());
        let in_bounds = ensure_in_bound(flick, current, geo, false, false);
        flick.content(dimension).set(match dimension {
            Dimension::X => in_bounds.x_length(),
            Dimension::Y => in_bounds.y_length(),
        });
    }

    /// Springs the content back on one axis and adds the simulation to the running ones.
    /// With reduced motion the spring animation will be skipped and the content x/y properties
    /// are set to be within the bounds
    fn start_spring_back(
        &mut self,
        flick: Pin<&Flickable>,
        flick_rc: &ItemRc,
        dimension: Dimension,
        geo: &LogicalRect,
    ) {
        if Flickable::reduced_motion(flick_rc) {
            Self::put_back_in_bounds(flick, dimension, geo);
            return;
        }
        let simulation = Self::spring_back(flick, flick_rc, dimension, geo, 0.);
        let running = self.running_animation.get_or_insert_with(|| RunningSimulation {
            weak: flick_rc.downgrade(),
            x_simulation: None,
            y_simulation: None,
            source: SimulationSource::InputEvent,
        });
        match dimension {
            Dimension::X => running.x_simulation = Some(simulation),
            Dimension::Y => running.y_simulation = Some(simulation),
        }
    }

    /// `release_time` is when the pointer was released, on the clock of the tracked samples.
    fn animate(&mut self, flick: Pin<&Flickable>, flick_rc: &ItemRc, release_time: Instant) {
        if self.capture_events.is_some() {
            let geo = Flickable::geometry_without_virtual_keyboard(flick_rc);
            let (inside_bounds_x, inside_bounds_y) = inside_bounds(
                flick,
                LogicalPoint::new(flick.content_x().get(), flick.content_y().get()),
                &geo,
            );
            let reduced_motion = Flickable::reduced_motion(flick_rc);
            let estimated_velocity =
                self.velocity_rb.estimate_velocity(release_time).map(|v| v.velocity);

            // The release simulation generic over the Dimension
            let release_simulation = |dimension: Dimension,
                                      velocity: Option<f32>,
                                      inside_bounds: bool| {
                if !inside_bounds {
                    if reduced_motion {
                        Self::put_back_in_bounds(flick, dimension, &geo);
                        return None;
                    }
                    return Some(Self::spring_back(
                        flick,
                        flick_rc,
                        dimension,
                        &geo,
                        velocity.unwrap_or(0.),
                    ));
                }
                let velocity = velocity.filter(|velocity| {
                    velocity.abs() >= FlickAnimation::minimum_flick_velocity_animation()
                })?;
                let (retained_velocity, content) = match dimension {
                    Dimension::X => (
                        self.retained_velocity.x,
                        (Flickable::FIELD_OFFSETS.content_x()).apply_pin(flick),
                    ),
                    Dimension::Y => (
                        self.retained_velocity.y,
                        (Flickable::FIELD_OFFSETS.content_y()).apply_pin(flick),
                    ),
                };
                let carried_velocity = FlickAnimation::carried_momentum(
                    velocity,
                    retained_velocity,
                    flick.carry_momentum(),
                );
                let limit = Self::flick_limits(flick_rc, velocity, dimension);
                let simulation = Self::set_simulation(
                    &content,
                    FlickAnimation::create_animation(
                        FlickAnimationParameter::Velocity { velocity: velocity + carried_velocity },
                        effective_bounce(flick, &geo, dimension),
                        content.get().0 as f32,
                        limit,
                    ),
                );
                Some(simulation as Rc<RefCell<dyn PositionSimulation>>)
            };

            let x_simulation = release_simulation(
                Dimension::X,
                estimated_velocity.as_ref().map(|v| v.x),
                inside_bounds_x,
            );

            let y_simulation =
                release_simulation(Dimension::Y, estimated_velocity.map(|v| v.y), inside_bounds_y);

            if x_simulation.is_some()
                || y_simulation.is_some()
                || (reduced_motion && !(inside_bounds_x && inside_bounds_y))
            {
                self.pending_flicked = true;
            }

            self.running_animation = Some(RunningSimulation {
                weak: flick_rc.downgrade(),
                x_simulation,
                y_simulation,
                source: SimulationSource::InputEvent,
            });
        }
    }

    /// Makes the content come to rest at a snap position.
    /// A fling or wheel scroll stops on the snap position nearest to where it would stop,
    /// at least one past the current position in its direction.
    /// Content at rest springs to the nearest one.
    /// A scroll to a position, like `scroll-to()`, ends where it was asked to.
    fn snap(&mut self, flick: Pin<&Flickable>) {
        let Some(points) = &self.snap_points else { return };
        if self.capture_events.is_some() {
            return;
        }
        let now = crate::animations::current_tick();
        let content = flick.content(Dimension::Y);
        let current = content.get().get() as f32;
        let motion = self.running_animation.as_ref().and_then(|running| {
            let simulation = running.y_simulation.as_ref()?.try_borrow().ok()?;
            let velocity = simulation.remaining_velocity(now);
            let remaining = simulation.remaining_distance(now);
            (velocity != 0. || remaining != 0.).then_some((running.source, velocity, remaining))
        });
        let (target, velocity) = match motion {
            Some((SimulationSource::Synthetic, ..)) => return,
            Some((_, velocity, remaining)) => {
                let rest = current + remaining;
                let nearest = points.nearest(rest);
                let target = if velocity == 0. || (nearest - current) * velocity > 0. {
                    nearest
                } else {
                    points.next(current, velocity)
                };
                if (target - rest).abs() < SNAP_EPSILON {
                    return;
                }
                (target, velocity)
            }
            None => {
                let target = points.nearest(current);
                if (target - current).abs() < SNAP_EPSILON {
                    return;
                }
                (target, 0.)
            }
        };

        let distance = target - current;
        if self.item.upgrade().is_some_and(|item| Flickable::reduced_motion(&item)) {
            self.running_animation = None;
            content.set(LogicalLength::new(target as Coord));
            return;
        }
        let simulation: Rc<RefCell<dyn PositionSimulation>> = if distance * velocity > 0.
            && velocity.abs() >= FlickAnimation::minimum_flick_velocity_animation()
        {
            // Keeps the speed, so that the motion doesn't jerk.
            Self::set_simulation(&content, Decelerate::new(distance, velocity.abs()))
        } else {
            Self::set_simulation(
                &content,
                SpringFlick::new(
                    -distance,
                    target,
                    SpringPhysicalParameters::new_critical_damped(ANDROID_SCROLL_TO_STIFFNESS),
                ),
            )
        };
        let x_simulation = self.running_animation.take().and_then(|running| running.x_simulation);
        self.running_animation = Some(RunningSimulation {
            weak: self.item.clone(),
            x_simulation,
            y_simulation: Some(simulation),
            source: SimulationSource::InputEvent,
        });
    }

    #[must_use]
    fn set_simulation<S: Simulation + PositionSimulation + 'static>(
        content: &Pin<&Property<LogicalLength>>,
        simulation: S,
    ) -> Rc<RefCell<S>> {
        Rc::new_cyclic(|weak: &Weak<RefCell<S>>| {
            content.set_physic_animation_value(weak.clone());
            RefCell::new(simulation)
        })
    }

    fn scroll_to(
        &mut self,
        flick: Pin<&Flickable>,
        flick_rc: &ItemRc,
        position: LogicalPoint,
        scroll_behavior: ScrollBehavior,
    ) -> LogicalVector {
        let geo = Flickable::geometry_without_virtual_keyboard(flick_rc);
        let target = ensure_in_bound(flick, -position, &geo, false, false);
        if scroll_behavior == ScrollBehavior::Instant || Flickable::reduced_motion(flick_rc) {
            self.running_animation = None;

            // Setting an axis that doesn't move would still drop its binding
            if flick.content_x() != target.x_length() {
                flick.content_x.set(target.x_length());
            }
            if flick.content_y() != target.y_length() {
                flick.content_y.set(target.y_length());
            }
            return target.to_vector();
        }
        let deflection_x = (flick.content_x() - target.x_length()).0;
        let deflection_y = (flick.content_y() - target.y_length()).0;
        if deflection_x != 0 as Coord {
            Flickable::FIELD_OFFSETS.content_x().apply_pin(flick).remove_binding();
        }
        if deflection_y != 0 as Coord {
            Flickable::FIELD_OFFSETS.content_y().apply_pin(flick).remove_binding();
        }

        let simulation = |deflection: f32,
                          dimension: Dimension|
         -> Option<Rc<RefCell<dyn PositionSimulation>>> {
            if deflection == 0. {
                return None;
            }
            let content = flick.content(dimension);

            let flick_velocity = 1f32.copysign(-deflection);
            let limit = FlickableDataInner::flick_limits(flick_rc, flick_velocity, dimension);

            Some(if cfg!(target_os = "ios") {
                Self::set_simulation(
                    &content,
                    EaseInOutSine::new(-deflection, UIKIT_SCROLL_TO_DURATION, limit),
                )
            } else {
                Self::set_simulation(
                    &content,
                    SpringFlick::new(
                        deflection,
                        limit,
                        SpringPhysicalParameters::new_critical_damped(ANDROID_SCROLL_TO_STIFFNESS),
                    ),
                )
            })
        };

        let x_simulation = simulation(deflection_x as f32, Dimension::X);
        let y_simulation = simulation(deflection_y as f32, Dimension::Y);

        self.running_animation = Some(RunningSimulation {
            weak: flick_rc.downgrade(),
            x_simulation,
            y_simulation,
            source: SimulationSource::Synthetic,
        });
        target.to_vector()
    }
}

#[derive(Default)]
pub struct FlickableData {
    inner: RefCell<FlickableDataInner>,
    /// Tracker that tracks the property to make sure that the flickable is in bounds
    in_bound_change_handler: crate::properties::ChangeTracker,
    /// Tracker that moves the limit of the running simulations along with the content size
    limit_change_handler: crate::properties::ChangeTracker,
}

impl FlickableData {
    fn scroll_delta(
        window_adapter: &Rc<dyn WindowAdapter>,
        delta_x: Coord,
        delta_y: Coord,
    ) -> LogicalVector {
        if window_adapter.window().0.context().modifiers().get().shift()
            && !cfg!(target_os = "macos")
        {
            // Shift invert coordinate for the purpose of scrolling.
            // But not on macOs because there the OS already take care of the change
            LogicalVector::new(delta_y, delta_x)
        } else {
            LogicalVector::new(delta_x, delta_y)
        }
    }

    fn handle_mouse_filter(
        &self,
        flick: Pin<&Flickable>,
        event: &MouseEvent,
        window_adapter: &Rc<dyn WindowAdapter>,
        flick_rc: &ItemRc,
    ) -> InputEventFilterResult {
        let mut inner = self.inner.borrow_mut();
        match event {
            MouseEvent::Pressed {
                position, button: PointerEventButton::Left, event_time, ..
            } => {
                if inner.capture_events.is_none() && !Self::can_pan(flick, flick_rc) {
                    // There is nothing to pan in either direction: don't hold up the press waiting to see if it turns into a drag,
                    // just let it fall through to whatever is underneath,
                    // the same way wheel events already are when the Flickable can't scroll in their direction.
                    return InputEventFilterResult::ForwardAndIgnore;
                }

                inner.pressed_mouse_state = Some((crate::animations::current_tick(), *position));
                inner.track_press(event_time.unwrap_or_else(crate::animations::current_tick));
                inner.capture_momentum();
                inner.running_animation = None;
                let content_x = (Flickable::FIELD_OFFSETS.content_x()).apply_pin(flick);
                content_x.remove_binding(); // Stop animation by removing the binding
                let content_y = (Flickable::FIELD_OFFSETS.content_y()).apply_pin(flick);
                content_y.remove_binding(); // Stop animation by removing the binding

                if inner.capture_events.is_some() {
                    InputEventFilterResult::Intercept
                } else {
                    InputEventFilterResult::DelayForwarding(FORWARD_DELAY.as_millis() as _)
                }
            }
            MouseEvent::Exit | MouseEvent::Released { button: PointerEventButton::Left, .. } => {
                inner.pressed_mouse_state = None;
                if inner.capture_events.is_some() {
                    InputEventFilterResult::Intercept
                } else {
                    inner.move_within_limits_if_outside(flick, flick_rc);
                    InputEventFilterResult::ForwardEvent
                }
            }
            MouseEvent::Moved { position, .. } => {
                let do_intercept = inner.capture_events.is_some()
                    || inner.pressed_mouse_state.is_some_and(
                        |(pressed_time, pressed_mouse_position)| {
                            let mouse_delta = *position - pressed_mouse_position;

                            crate::animations::current_tick() - pressed_time <= DURATION_THRESHOLD
                                && self.should_capture_mouse_direction(mouse_delta, flick, flick_rc)
                        },
                    );
                if do_intercept {
                    InputEventFilterResult::Intercept
                } else if inner.pressed_mouse_state.is_some() {
                    InputEventFilterResult::ForwardAndInterceptGrab
                } else {
                    InputEventFilterResult::ForwardEvent
                }
            }
            MouseEvent::Wheel { position, delta_x, delta_y, phase, .. } => {
                match phase {
                    TouchPhase::Cancelled => {
                        // Qt sends the Cancelled Phase
                        // If we recently handled a wheel event, intercept it to prevent children from grabbing
                        // the scroll event
                        let delta = Self::scroll_delta(window_adapter, *delta_x, *delta_y);
                        if FlickableDataInner::is_allowed_scroll_direction(flick, delta, flick_rc)
                            && inner.should_capture_scroll(SCROLL_FILTER_DURATION, *position)
                        {
                            InputEventFilterResult::Intercept
                        } else {
                            inner.last_scroll_event = None;
                            InputEventFilterResult::ForwardEvent
                        }
                    }
                    TouchPhase::Started => InputEventFilterResult::ForwardEvent,
                    TouchPhase::Moved => {
                        if inner.capture_events.is_some_and(|v| v == CaptureEvents::WheelMove) {
                            InputEventFilterResult::Intercept
                        } else {
                            // If we recently handled a wheel event, intercept it to prevent children from grabbing
                            // the scroll event
                            let delta = Self::scroll_delta(window_adapter, *delta_x, *delta_y);
                            if !FlickableDataInner::is_allowed_scroll_direction(
                                flick, delta, flick_rc,
                            ) {
                                inner.last_scroll_event = None;
                                if inner.capture_events == Some(CaptureEvents::WheelStart) {
                                    inner.capture_events = None;
                                }
                                InputEventFilterResult::ForwardEvent
                            } else if inner.should_capture_scroll(SCROLL_FILTER_DURATION, *position)
                                && inner.capture_events.is_none()
                            {
                                InputEventFilterResult::Intercept
                            } else {
                                ForwardEvent
                            }
                        }
                    }
                    TouchPhase::Ended => match inner.capture_events {
                        // A gesture that never moved, such as fingers resting on a trackpad,
                        // must reach the Flickables inside so that they release their capture too.
                        Some(CaptureEvents::WheelStart) => {
                            inner.capture_events = None;
                            inner.move_within_limits_if_outside(flick, flick_rc);
                            InputEventFilterResult::ForwardEvent
                        }
                        Some(_) => InputEventFilterResult::Intercept,
                        None => InputEventFilterResult::ForwardEvent,
                    },
                }
            }
            // Not the left button
            MouseEvent::Pressed { .. } | MouseEvent::Released { .. } => {
                InputEventFilterResult::ForwardAndIgnore
            }
            MouseEvent::PinchGesture { .. } | MouseEvent::RotationGesture { .. } => {
                InputEventFilterResult::ForwardEvent
            }
            MouseEvent::DragMove { .. } | MouseEvent::Drop { .. } => {
                InputEventFilterResult::ForwardAndIgnore
            }
        }
    }

    fn should_capture_mouse_direction(
        &self,
        mouse_delta: LogicalVector,
        flick: Pin<&Flickable>,
        flick_rc: &ItemRc,
    ) -> bool {
        let flickable_geometry = Flickable::geometry_without_virtual_keyboard(flick_rc);
        let flickable_width = flickable_geometry.width_length();
        let flickable_height = flickable_geometry.height_length();
        let content_width = flick.content_width();
        let content_height = flick.content_height();
        let zero = LogicalLength::zero();

        // We should capture the mouse movement, if the flickable can move in this
        // axis, and the mouse has moved more than the threshold in this axis.
        let should_capture_x = (content_width > flickable_width || flick.content_x() != zero)
            && abs(mouse_delta.x_length()) > DISTANCE_THRESHOLD;
        let should_capture_y = (content_height > flickable_height || flick.content_y() != zero)
            && abs(mouse_delta.y_length()) > DISTANCE_THRESHOLD;
        should_capture_x || should_capture_y
    }

    /// Whether the flickable has any content to pan in either direction, regardless of mouse movement.
    /// Used to decide whether a press that no descendant claimed is worth grabbing,
    /// mirroring the direction check wheel events already get in `handle_mouse_filter`.
    fn can_pan(flick: Pin<&Flickable>, flick_rc: &ItemRc) -> bool {
        let flickable_geometry = Flickable::geometry_without_virtual_keyboard(flick_rc);
        let flickable_width = flickable_geometry.width_length();
        let flickable_height = flickable_geometry.height_length();
        let content_width = flick.content_width();
        let content_height = flick.content_height();
        let zero = LogicalLength::zero();

        let can_pan_x = content_width > flickable_width || flick.content_x() != zero;
        let can_pan_y = content_height > flickable_height || flick.content_y() != zero;

        can_pan_x || can_pan_y
    }

    fn handle_mouse(
        &self,
        flick: Pin<&Flickable>,
        event: &MouseEvent,
        window_adapter: &Rc<dyn WindowAdapter>,
        flick_rc: &ItemRc,
    ) -> InputEventResult {
        let mut inner = self.inner.borrow_mut();
        let result = match event {
            MouseEvent::Pressed { .. } => {
                inner.capture_events = Some(CaptureEvents::MouseStart);
                InputEventResult::GrabMouse
            }
            MouseEvent::Exit | MouseEvent::Released { .. } => {
                inner.pressed_mouse_state = None;
                if let Some(c) = inner.capture_events {
                    if c == CaptureEvents::MouseMove {
                        let release_time = match event {
                            MouseEvent::Released { event_time: Some(time), .. } => *time,
                            _ => crate::animations::current_tick(),
                        };
                        inner.animate(flick, flick_rc, release_time);
                        inner.capture_events = None;
                        inner.snap(flick);
                        InputEventResult::EventAccepted
                    } else if c == CaptureEvents::MouseStart {
                        inner.capture_events = None;
                        inner.move_within_limits_if_outside(flick, flick_rc);
                        inner.snap(flick);
                        InputEventResult::EventAccepted
                    } else {
                        // an accepted wheel event is followed by an Exit, so the wheel states must survive it
                        InputEventResult::EventIgnored
                    }
                } else {
                    InputEventResult::EventIgnored
                }
            }
            MouseEvent::Moved { position, event_time, history, .. } => {
                // Important constraint: The content_y might not be stable, and might jump around
                // wildly!
                // This is especially the case if a ListView is involved, which will continuously
                // update its own content_y to keep the current item visible, which can cause the
                // content_y to jump.
                //
                // So to correctly calculate the mouse delta, we need to use the position of
                // the mouse in the flickables coordinate system and never the content coordinate
                // system.
                if let Some((_pressed_time, pressed_position)) = inner.pressed_mouse_state {
                    let is_capturing = inner.capture_events.is_some_and(|f| {
                        matches!(f, CaptureEvents::MouseStart | CaptureEvents::MouseMove)
                    });
                    let tracking_delta =
                        *position - inner.last_mouse_position.unwrap_or(pressed_position);
                    let mut mouse_delta =
                        if is_capturing { tracking_delta } else { *position - pressed_position };
                    inner.track_move(
                        event_time.unwrap_or_else(crate::animations::current_tick),
                        *position,
                        history,
                    );

                    if is_capturing
                        || self.should_capture_mouse_direction(mouse_delta, flick, flick_rc)
                    {
                        // The drag event is meant to move the content, set it to the new position
                        // and start capturing mouse events.
                        let content_x = (Flickable::FIELD_OFFSETS.content_x()).apply_pin(flick);
                        let content_y = (Flickable::FIELD_OFFSETS.content_y()).apply_pin(flick);

                        if !is_capturing && event.is_from_touch() {
                            // Otherwise we'd jump instead of starting the drag smoothly.
                            mouse_delta.x =
                                FlickableDataInner::subtract_distance_threshold(mouse_delta.x);
                            mouse_delta.y =
                                FlickableDataInner::subtract_distance_threshold(mouse_delta.y);
                        }

                        let flicked = inner.scroll_move(
                            flick,
                            flick_rc,
                            *position,
                            mouse_delta,
                            &content_x,
                            &content_y,
                        );
                        inner.pending_flicked |= flicked;
                        inner.capture_events = Some(CaptureEvents::MouseMove);

                        InputEventResult::GrabMouse
                    } else {
                        // the mouse was moved, but not enough to start the drag, we still want to accept further events
                        // so that we may pass the threshold at some point
                        InputEventResult::EventAccepted
                    }
                } else {
                    InputEventResult::EventIgnored
                }
            }
            MouseEvent::Wheel { delta_x, delta_y, position, phase, event_time } => {
                let delta = Self::scroll_delta(window_adapter, *delta_x, *delta_y);
                let event_time = event_time.unwrap_or_else(crate::animations::current_tick);
                inner.process_wheel_event(flick, delta, *position, *phase, event_time, flick_rc)
            }
            MouseEvent::PinchGesture { .. } | MouseEvent::RotationGesture { .. } => {
                InputEventResult::EventIgnored
            }
            MouseEvent::DragMove { .. } | MouseEvent::Drop { .. } => InputEventResult::EventIgnored,
        };
        let flicked = core::mem::take(&mut inner.pending_flicked);
        drop(inner);
        if flicked {
            (Flickable::FIELD_OFFSETS.flicked()).apply_pin(flick).call(&());
        }
        result
    }
}

fn abs(l: LogicalLength) -> LogicalLength {
    LogicalLength::new(l.get().abs())
}

/// The effective bounce setting for one axis: the shared `bounce` property,
/// forced off when that axis has nothing to overflow into (the content
/// doesn't exceed the viewport on that axis, so there's nothing to
/// overscroll past).
fn effective_bounce(flick: Pin<&Flickable>, geo: &LogicalRect, dimension: Dimension) -> AutoBool {
    let has_overflow = match dimension {
        Dimension::X => flick.content_width() > geo.width_length(),
        Dimension::Y => flick.content_height() > geo.height_length(),
    };
    if has_overflow { flick.bounce() } else { AutoBool::Off }
}

/// Make sure that the point is within the bounds
fn ensure_in_bound(
    flick: Pin<&Flickable>,
    mut p: LogicalPoint,
    geo: &LogicalRect,
    use_bounce_x: bool,
    use_bounce_y: bool,
) -> LogicalPoint {
    let w = geo.width_length();
    let h = geo.height_length();
    let cw = flick.content_width();
    let ch = flick.content_height();

    if !use_bounce_x {
        p.x = p.x.max((w - cw).get()).min(Default::default());
    }
    if !use_bounce_y {
        p.y = p.y.max((h - ch).get()).min(Default::default());
    }
    p
}

fn inside_bounds(flick: Pin<&Flickable>, p: LogicalPoint, geo: &LogicalRect) -> (bool, bool) {
    let w = geo.width_length();
    let h = geo.height_length();
    let cw = flick.content_width();
    let ch = flick.content_height();

    let inside_bounds_x = p.x >= (w - cw).get().min(0 as Coord) && p.x <= 0 as Coord;
    let inside_bounds_y = p.y >= (h - ch).get().min(0 as Coord) && p.y <= 0 as Coord;

    (inside_bounds_x, inside_bounds_y)
}

#[cfg(test)]
mod velocity_history_tests {
    use super::*;

    #[test]
    fn original_sample_time_is_independent_of_delivery_delay() {
        let start = crate::animations::current_tick();
        crate::animations::update_animations(start + Duration::from_millis(100));
        let mut inner = FlickableDataInner {
            pressed_mouse_state: Some((start, LogicalPoint::new(50., 100.))),
            ..Default::default()
        };
        inner.track_press(start);
        inner.track_move(
            start + Duration::from_millis(20),
            LogicalPoint::new(50., 220.),
            &TouchHistory::default(),
        );
        assert_eq!(inner.velocity_rb.last_time(), Some(start + Duration::from_millis(20)));
    }

    #[test]
    fn release_time_decides_whether_the_pointer_stopped() {
        let start = crate::animations::current_tick();
        // The release is delivered 100 ms late, which must not lose the fling.
        crate::animations::update_animations(start + Duration::from_millis(120));
        let mut inner = FlickableDataInner {
            pressed_mouse_state: Some((start, LogicalPoint::new(50., 100.))),
            ..Default::default()
        };
        inner.track_press(start);
        for millis in [10, 20] {
            inner.track_move(
                start + Duration::from_millis(millis),
                LogicalPoint::new(50., 100. + millis as f32 * 6.),
                &TouchHistory::default(),
            );
        }
        assert!(inner.velocity_rb.estimate_velocity(start + Duration::from_millis(25)).is_some());
        assert!(inner.velocity_rb.estimate_velocity(start + Duration::from_millis(80)).is_none());
    }

    #[test]
    fn coalesced_history_preserves_leading_segment() {
        for sign in [-1., 1.] {
            for historical_positions in [alloc::vec![], alloc::vec![15], alloc::vec![12, 15]] {
                let start = crate::animations::current_tick();
                let press_position = LogicalPoint::new(45., 125.);
                let mut inner = FlickableDataInner {
                    pressed_mouse_state: Some((start, press_position)),
                    ..Default::default()
                };
                inner.track_press(start);
                inner.track_move(
                    start + Duration::from_millis(5),
                    press_position + LogicalVector::new(sign * 5., sign * 10.),
                    &TouchHistory::default(),
                );
                inner.track_move(
                    start + Duration::from_millis(10),
                    press_position + LogicalVector::new(sign * 10., sign * 20.),
                    &TouchHistory::default(),
                );
                let end = start + Duration::from_millis(20);
                let history = TouchHistory {
                    history: historical_positions
                        .into_iter()
                        .map(|time| {
                            (
                                press_position
                                    + LogicalVector::new(
                                        sign * time as f32,
                                        sign * time as f32 * 2.,
                                    ),
                                start + Duration::from_millis(time),
                            )
                        })
                        .collect(),
                };
                inner.track_move(
                    end,
                    press_position + LogicalVector::new(sign * 20., sign * 40.),
                    &history,
                );
                let estimate = inner.velocity_rb.estimate_velocity(end).unwrap();
                assert!(
                    (estimate.velocity.x - sign * 1000.).abs() < 0.01,
                    "{}",
                    estimate.velocity.x
                );
                assert!(
                    (estimate.velocity.y - sign * 2000.).abs() < 0.01,
                    "{}",
                    estimate.velocity.y
                );
            }
        }
    }

    #[test]
    fn coalesced_history_preserves_zero_leading_movement() {
        let start = crate::animations::current_tick();
        let press_position = LogicalPoint::new(100., 200.);
        let mut with_history = FlickableDataInner::default();
        let mut without_history = FlickableDataInner::default();
        for inner in [&mut with_history, &mut without_history] {
            inner.pressed_mouse_state = Some((start, press_position));
            inner.track_press(start);
            inner.track_move(
                start + Duration::from_millis(10),
                press_position + LogicalVector::new(0., 10.),
                &TouchHistory::default(),
            );
        }
        let middle = start + Duration::from_millis(15);
        let end = start + Duration::from_millis(20);
        with_history.track_move(
            end,
            press_position + LogicalVector::new(0., 20.),
            &TouchHistory {
                history: alloc::vec![(press_position + LogicalVector::new(0., 10.), middle)],
            },
        );
        without_history.track_move(
            middle,
            press_position + LogicalVector::new(0., 10.),
            &TouchHistory::default(),
        );
        without_history.track_move(
            end,
            press_position + LogicalVector::new(0., 20.),
            &TouchHistory::default(),
        );
        assert_eq!(
            with_history.velocity_rb.estimate_velocity(end).unwrap().velocity,
            without_history.velocity_rb.estimate_velocity(end).unwrap().velocity,
        );
    }
}

#[cfg(test)]
mod snap_tests {
    use super::*;
    use crate::items::AutoBool;
    use alloc::boxed::Box;
    use alloc::vec;

    fn points() -> SnapPoints {
        SnapPoints { positions: vec![-100., -200., -300.], pitch: 100., min: -900. }
    }

    #[test]
    fn nearest_and_next_extend_the_measured_positions() {
        let points = points();
        assert_eq!(points.nearest(-140.), -100.);
        assert_eq!(points.nearest(-160.), -200.);
        assert_eq!(points.nearest(-640.), -600., "estimated after the measured positions");
        assert_eq!(points.nearest(-40.), 0., "estimated before the measured positions");
        assert_eq!(points.nearest(50.), 0., "clamped to the highest position");
        assert_eq!(points.nearest(-2000.), -900., "clamped to the lowest position");
        assert_eq!(points.next(-200., -1.), -300.);
        assert_eq!(points.next(-200., 1.), -100.);
        assert_eq!(points.next(-210., 1.), -200.);
        assert_eq!(points.next(-310., -1.), -400.);
    }

    /// Flings the content from 0 with `velocity`, snaps, and returns where the fling would have
    /// stopped and where it stopped.
    fn fling(velocity: f32) -> (f32, f32) {
        let flick = Box::pin(Flickable::default());
        let flick = flick.as_ref();
        let content = flick.content(Dimension::Y);
        let start = crate::animations::current_tick();
        let natural_rest = {
            let mut inner = flick.data.inner.borrow_mut();
            inner.snap_points = Some(points());
            let simulation = FlickableDataInner::set_simulation(
                &content,
                FlickAnimation::create_animation(
                    FlickAnimationParameter::Velocity { velocity },
                    AutoBool::Off,
                    0.,
                    -900.,
                ),
            );
            let natural_rest = simulation.borrow().remaining_distance(start);
            inner.running_animation = Some(RunningSimulation {
                weak: ItemWeak::default(),
                x_simulation: None,
                y_simulation: Some(simulation),
                source: SimulationSource::InputEvent,
            });
            inner.snap(flick);
            natural_rest
        };
        for frame in 1..=200 {
            crate::animations::update_animations(start + Duration::from_millis(16 * frame));
            content.get();
        }
        (natural_rest, content.get().get() as f32)
    }

    #[test]
    fn a_fling_stops_on_the_snap_position_nearest_to_its_end() {
        let (natural_rest, end) = fling(-2000.);
        assert!(natural_rest < -150., "the fling goes past the first position: {natural_rest}");
        let target = points().nearest(natural_rest);
        assert!(
            (end - target).abs() < 0.01,
            "{end} != {target}, would have stopped at {natural_rest}"
        );
    }

    #[test]
    fn a_slow_fling_moves_to_the_next_snap_position() {
        let (natural_rest, end) = fling(-150.);
        assert!(natural_rest > -50., "the fling stops before the middle: {natural_rest}");
        assert!((end + 100.).abs() < 0.01, "{end} != -100");
    }
}
