// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

//! Scrolling while a drag hovers near an edge of a Flickable

use super::{Dimension, Flickable, FlickableDataInner, RunningSimulation, SimulationSource};
use crate::animations::simulations::PositionSimulation;
use crate::animations::simulations::constant_velocity::ConstantVelocity;
use crate::item_tree::{ItemRc, ItemWeak};
use crate::lengths::{LogicalPoint, LogicalSize};
use crate::timers::{Timer, TimerMode};
use crate::window::{WindowAdapter, WindowInner};
use alloc::rc::{Rc, Weak};
use core::cell::RefCell;
use core::pin::Pin;
use core::time::Duration;

/// How close to an edge a drag scrolls the content, in logical pixels, as in web browsers.
const EDGE: f32 = 20.;
/// How long a drag stays near an edge before the content scrolls, as in Chrome,
/// so that a drag on its way past the edge doesn't scroll it.
const DELAY: Duration = Duration::from_millis(200);
/// The speed with the drag on the edge, in logical pixels per second.
/// It falls linearly to zero at [`EDGE`] from the edge.
/// Chrome scrolls by the depth into the edge on each frame, which makes this speed at 60 Hz.
const MAX_SPEED: f32 = 1200.;
/// How often the drag is dispatched again while the content scrolls under it.
const REPEAT_INTERVAL: Duration = Duration::from_millis(16);

/// A drag near an edge of a Flickable whose content can scroll past that edge.
pub(super) struct DragScroll {
    /// Where the drag was last seen, in the Flickable's coordinates.
    position: LogicalPoint,
    /// Fires first after [`DELAY`], then every [`REPEAT_INTERVAL`].
    timer: Timer,
    /// Whether [`DELAY`] has passed.
    started: bool,
    /// Whether the drag dispatched again by the last tick reached this Flickable near an edge.
    seen: bool,
    /// The scroll on each axis. `running_animation` holds the only strong references.
    x: Weak<RefCell<ConstantVelocity>>,
    y: Weak<RefCell<ConstantVelocity>>,
}

impl FlickableDataInner {
    /// Follows a drag that hovers over the Flickable at `position`, in its coordinates.
    pub(super) fn drag_moved(
        &mut self,
        flick: Pin<&Flickable>,
        flick_rc: &ItemRc,
        window_adapter: &Rc<dyn WindowAdapter>,
        position: LogicalPoint,
    ) {
        let size = Flickable::geometry_without_virtual_keyboard(flick_rc).size;
        if !near_scrollable_edge(flick, size, position) {
            self.stop_drag_scroll(flick);
            return;
        }
        let drag_scroll = self.drag_scroll.get_or_insert_with(|| {
            let timer = Timer::default();
            let flick_weak = flick_rc.downgrade();
            timer.start_on(
                WindowInner::from_pub(window_adapter.window()).context(),
                TimerMode::Repeated,
                DELAY,
                move || drag_scroll_tick(&flick_weak),
            );
            DragScroll {
                position,
                timer,
                started: false,
                seen: true,
                x: Weak::new(),
                y: Weak::new(),
            }
        });
        drag_scroll.position = position;
        drag_scroll.seen = true;
        if drag_scroll.started {
            self.steer_drag_scroll(flick, flick_rc);
        }
    }

    /// Stops scrolling for a drag, and leaves the content where it is.
    pub(super) fn stop_drag_scroll(&mut self, flick: Pin<&Flickable>) {
        let Some(drag_scroll) = self.drag_scroll.take() else { return };
        let mut scrolled = false;
        for (dimension, simulation) in
            [(Dimension::X, drag_scroll.x), (Dimension::Y, drag_scroll.y)]
        {
            if simulation.strong_count() > 0 {
                flick.content(dimension).remove_binding();
                scrolled = true;
            }
        }
        if scrolled {
            self.running_animation = None;
        }
    }

    /// Starts, steers or stops the scroll on each axis for the drag's position.
    /// Returns whether the content scrolls.
    fn steer_drag_scroll(&mut self, flick: Pin<&Flickable>, flick_rc: &ItemRc) -> bool {
        let Some(drag_scroll) = self.drag_scroll.as_mut() else { return false };
        let size = Flickable::geometry_without_virtual_keyboard(flick_rc).size;
        let mut replaced = false;
        let mut steer = |dimension, running: &mut Weak<RefCell<ConstantVelocity>>| {
            let velocity = velocity(flick, size, drag_scroll.position, dimension);
            let current = running.upgrade();
            if let Some(simulation) = &current {
                let mut simulation = simulation.borrow_mut();
                if velocity * simulation.velocity() > 0. && !simulation.is_finished() {
                    simulation.set_velocity(velocity);
                    drop(simulation);
                    return current;
                }
                flick.content(dimension).remove_binding();
                replaced = true;
            }
            *running = Weak::new();
            if velocity == 0. {
                return None;
            }
            replaced = true;
            let limit = FlickableDataInner::flick_limits(flick_rc, velocity, dimension);
            let simulation = FlickableDataInner::set_simulation(
                &flick.content(dimension),
                ConstantVelocity::new(velocity, limit),
            );
            *running = Rc::downgrade(&simulation);
            Some(simulation)
        };
        let x = steer(Dimension::X, &mut drag_scroll.x);
        let y = steer(Dimension::Y, &mut drag_scroll.y);
        let scrolls = x.is_some() || y.is_some();
        if replaced {
            self.running_animation = scrolls.then(|| RunningSimulation {
                weak: flick_rc.downgrade(),
                x_simulation: x.map(|s| s as Rc<RefCell<dyn PositionSimulation>>),
                y_simulation: y.map(|s| s as Rc<RefCell<dyn PositionSimulation>>),
                source: SimulationSource::Synthetic,
            });
        }
        scrolls
    }
}

/// Scrolls for the drag that the Flickable saw near an edge, after [`DELAY`],
/// and dispatches the drag again so that the items under a still pointer see what scrolled under it.
fn drag_scroll_tick(flick_weak: &ItemWeak) {
    let Some(flick_rc) = flick_weak.upgrade() else { return };
    let Some(flick) = flick_rc.downcast::<Flickable>() else { return };
    let flick = flick.as_pin_ref();
    let window_adapter = flick_rc.window_adapter();
    let window = window_adapter.as_ref().map(|w| WindowInner::from_pub(w.window()));

    let has_drag = window.is_some_and(|w| w.has_drag());
    let scrolls = {
        let mut inner = flick.data.inner.borrow_mut();
        if !has_drag {
            inner.stop_drag_scroll(flick);
            return;
        }
        let Some(drag_scroll) = inner.drag_scroll.as_mut() else { return };
        if !drag_scroll.started {
            drag_scroll.started = true;
            drag_scroll.timer.set_interval(REPEAT_INTERVAL);
        }
        let scrolls = inner.steer_drag_scroll(flick, &flick_rc);
        if scrolls && let Some(drag_scroll) = inner.drag_scroll.as_mut() {
            drag_scroll.seen = false;
        }
        scrolls
    };
    if !scrolls {
        // At the end of the content, wait in case it grows.
        return;
    }
    if let Some(window) = window {
        window.dispatch_drag_again();
    }
    let mut inner = flick.data.inner.borrow_mut();
    let Some(drag_scroll) = inner.drag_scroll.as_ref() else { return };
    if !drag_scroll.seen {
        // The drag no longer reaches the Flickable, for example over an item above it.
        inner.stop_drag_scroll(flick);
        return;
    }
    drop(inner);
    Flickable::FIELD_OFFSETS.flicked().apply_pin(flick).call(&());
}

/// Whether `position` is near an edge that the content overflows.
fn near_scrollable_edge(flick: Pin<&Flickable>, size: LogicalSize, position: LogicalPoint) -> bool {
    [Dimension::X, Dimension::Y].into_iter().any(|dimension| {
        let (position, viewport, content) = axis(flick, size, position, dimension);
        content > viewport && edge_speed(position, viewport) != 0.
    })
}

/// The scroll velocity on one axis for a drag at `position`, in logical pixels per second.
/// It is positive toward the start, where `content-x` and `content-y` grow,
/// and zero if the content can't scroll that way.
fn velocity(
    flick: Pin<&Flickable>,
    size: LogicalSize,
    position: LogicalPoint,
    dimension: Dimension,
) -> f32 {
    let (position, viewport, content) = axis(flick, size, position, dimension);
    let offset = flick.content(dimension).get().get() as f32;
    let speed = edge_speed(position, viewport);
    let can_scroll = if speed > 0. { offset < 0. } else { offset > viewport - content };
    if can_scroll { speed } else { 0. }
}

/// The drag's position, the viewport's length and the content's length on one axis.
fn axis(
    flick: Pin<&Flickable>,
    size: LogicalSize,
    position: LogicalPoint,
    dimension: Dimension,
) -> (f32, f32, f32) {
    match dimension {
        Dimension::X => (position.x as f32, size.width as f32, flick.content_width().get() as f32),
        Dimension::Y => {
            (position.y as f32, size.height as f32, flick.content_height().get() as f32)
        }
    }
}

/// The speed for a drag at `position` on a viewport of `length`.
/// It is positive near the start edge and negative near the end edge.
fn edge_speed(position: f32, length: f32) -> f32 {
    let edge = EDGE.min(length / 2.);
    if edge <= 0. {
        0.
    } else if position < edge {
        MAX_SPEED * (edge - position.max(0.)) / edge
    } else if position > length - edge {
        -MAX_SPEED * (position.min(length) - (length - edge)) / edge
    } else {
        0.
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_speed_grows_toward_the_edge() {
        assert_eq!(edge_speed(0., 300.), MAX_SPEED);
        assert_eq!(edge_speed(EDGE / 2., 300.), MAX_SPEED / 2.);
        assert_eq!(edge_speed(EDGE, 300.), 0.);
        assert_eq!(edge_speed(150., 300.), 0.);
        assert_eq!(edge_speed(300. - EDGE, 300.), 0.);
        assert_eq!(edge_speed(300. - EDGE / 4., 300.), -MAX_SPEED * 3. / 4.);
        assert_eq!(edge_speed(300., 300.), -MAX_SPEED);
    }

    #[test]
    fn a_small_viewport_splits_between_its_edges() {
        assert_eq!(edge_speed(0., 20.), MAX_SPEED);
        assert_eq!(edge_speed(5., 20.), MAX_SPEED / 2.);
        assert_eq!(edge_speed(10., 20.), 0.);
        assert_eq!(edge_speed(15., 20.), -MAX_SPEED / 2.);
        assert_eq!(edge_speed(0., 0.), 0.);
    }
}
