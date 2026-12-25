// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

//! Combines the Android-style (hard-clamped) and the bouncing (rubber-band
//! overscroll) flick animation behind one type

use alloc::boxed::Box;
use core::pin::Pin;
use core::time::Duration;

use crate::Property;
use crate::animations::Instant;
use crate::animations::simulations::android::{AndroidFlick, AndroidFlickParameters};
use crate::animations::simulations::bounce::{BounceFlick, BounceFlickParameters};
#[cfg(target_os = "linux")]
use crate::animations::simulations::gtk::GtkFlick;
use crate::animations::simulations::rubber_band;
use crate::animations::simulations::{Parameter, PositionSimulation, Simulation};
use crate::items::AutoBool;
use crate::lengths::{LogicalPoint, LogicalRect, LogicalVector, RectLengths};

pub enum FlickAnimationParameter {
    /// Cover a fixed distance in a fixed duration, e.g. wheel scrolling.
    Distance { delta: f32, duration: Duration },
    /// Start from an estimated release velocity, e.g. a touch flick.
    Velocity { velocity: f32 },
    /// Start from the release velocity of a touchpad swipe.
    Swipe {
        velocity: f32,
        #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
        scale_factor: f32,
    },
}

/// Common flick animation type to dynamically switching between simulations
pub enum FlickAnimation {
    Android(AndroidFlick),
    Bounce(BounceFlick),
    #[cfg(target_os = "linux")]
    Gtk(GtkFlick),
}

impl Simulation for FlickAnimation {
    fn step(&mut self, current: &mut f32, new_tick: Instant) -> bool {
        match self {
            FlickAnimation::Android(s) => s.step(current, new_tick),
            FlickAnimation::Bounce(s) => s.step(current, new_tick),
            #[cfg(target_os = "linux")]
            FlickAnimation::Gtk(s) => s.step(current, new_tick),
        }
    }
}

impl PositionSimulation for FlickAnimation {
    fn remaining_distance(&self, now: Instant) -> f32 {
        match self {
            FlickAnimation::Android(s) => s.remaining_distance(now),
            FlickAnimation::Bounce(s) => s.remaining_distance(now),
            #[cfg(target_os = "linux")]
            FlickAnimation::Gtk(s) => s.remaining_distance(now),
        }
    }

    fn remaining_velocity(&self, now: Instant) -> f32 {
        match self {
            FlickAnimation::Android(s) => s.remaining_velocity(now),
            FlickAnimation::Bounce(s) => s.remaining_velocity(now),
            #[cfg(target_os = "linux")]
            FlickAnimation::Gtk(s) => s.remaining_velocity(now),
        }
    }
}

/// Moves `pos` by the drag `delta` along one axis, rubber-banding the part outside
/// `min_pos..=0` (see [`rubber_band`]).
pub(super) fn rubber_band_move_axis(
    pos: f32,
    delta: f32,
    min_pos: f32,
    viewport_length: f32,
) -> f32 {
    if viewport_length <= 0. {
        return pos + delta;
    }
    let raw = if pos > 0. {
        rubber_band::uncompress(pos, viewport_length)
    } else if pos < min_pos {
        min_pos + rubber_band::uncompress(pos - min_pos, viewport_length)
    } else {
        pos
    } + delta;
    if raw > 0. {
        rubber_band::compress(raw, viewport_length)
    } else if raw < min_pos {
        min_pos + rubber_band::compress(raw - min_pos, viewport_length)
    } else {
        raw
    }
}

impl FlickAnimation {
    /// Moves `current_pos` by the drag `delta`.
    /// Axes that bounce are rubber-banded (see [`rubber_band_move_axis`]); the others are clamped.
    pub fn rubber_band_move(
        current_pos: LogicalPoint,
        delta: LogicalVector,
        flick: Pin<&crate::items::Flickable>,
        geo: &LogicalRect,
        use_bounce_x: bool,
        use_bounce_y: bool,
    ) -> LogicalPoint {
        let move_axis = |pos: f32, delta: f32, content: f32, viewport_length: f32, bounce: bool| {
            let min_pos = (viewport_length - content).min(0.);
            if bounce {
                rubber_band_move_axis(pos, delta, min_pos, viewport_length)
            } else {
                (pos + delta).clamp(min_pos, 0.)
            }
        };
        LogicalPoint::new(
            move_axis(
                current_pos.x as f32,
                delta.x as f32,
                flick.content_width().get() as f32,
                geo.width_length().get() as f32,
                use_bounce_x,
            ) as _,
            move_axis(
                current_pos.y as f32,
                delta.y as f32,
                flick.content_height().get() as f32,
                geo.height_length().get() as f32,
                use_bounce_y,
            ) as _,
        )
    }

    pub fn minimum_flick_velocity_animation() -> f32 {
        #[cfg(target_os = "ios")]
        return 200.;
        #[cfg(not(target_os = "ios"))]
        return 50.;
    }

    /// The speed that a new fling at `new_estimated_velocity` adds from the motion it stopped,
    /// which moved at `current_velocity`.
    /// `swipe_duration` is how long the touchpad swipe of the new fling lasted,
    /// if it carries momentum as in GTK: since that swipe stopped the motion.
    pub fn carried_momentum(
        new_estimated_velocity: f32,
        current_velocity: f32,
        carry_momentum: AutoBool,
        bounce: AutoBool,
        swipe_duration: Option<Duration>,
    ) -> f32 {
        let glide = swipe_duration.filter(|_| Self::use_glide(bounce));
        let cm = match carry_momentum {
            // On Android this momentum carry does not exist, GTK carries a glide's
            AutoBool::Auto => cfg!(target_os = "ios") || glide.is_some(),
            AutoBool::On => true,
            AutoBool::Off => false,
        };
        if !cm {
            return 0.;
        }
        #[cfg(target_os = "linux")]
        if let Some(elapsed) = glide {
            return GtkFlick::carried_velocity(new_estimated_velocity, current_velocity, elapsed);
        }
        let same_direction = new_estimated_velocity.signum() == current_velocity.signum();
        if same_direction { current_velocity } else { 0. }
    }

    /// Whether to bounce or not depending on the bounce variable
    /// and if `Auto` on the platform
    pub fn use_bounce(bounce: AutoBool) -> bool {
        match bounce {
            AutoBool::Auto => cfg!(any(target_os = "ios")),
            AutoBool::On => true,
            AutoBool::Off => false,
        }
    }

    /// Whether a touchpad swipe glides with GTK's physics, as on Linux unless it bounces.
    fn use_glide(bounce: AutoBool) -> bool {
        cfg!(target_os = "linux") && !Self::use_bounce(bounce)
    }

    /// Builds and starts the flick animation for one axis, choosing between
    /// the Android, the bouncing, and GTK's physics based on `bounce` and the platform.
    pub fn create_animation(
        animation_parameter: FlickAnimationParameter,
        bounce: AutoBool,
        start_value: f32,
        limit_value: Pin<Box<Property<f32>>>,
    ) -> FlickAnimation {
        #[cfg(target_os = "linux")]
        if let FlickAnimationParameter::Swipe { velocity, scale_factor } = animation_parameter
            && Self::use_glide(bounce)
        {
            return FlickAnimation::Gtk(GtkFlick::new(
                limit_value,
                velocity,
                scale_factor,
                crate::animations::current_tick(),
            ));
        }
        if Self::use_bounce(bounce) {
            let params = match animation_parameter {
                FlickAnimationParameter::Velocity { velocity }
                | FlickAnimationParameter::Swipe { velocity, .. } => {
                    BounceFlickParameters::new(velocity)
                }
                FlickAnimationParameter::Distance { delta, duration } => {
                    BounceFlickParameters::new_with_distance(delta, duration)
                }
            };
            FlickAnimation::Bounce(params.simulation(start_value, limit_value))
        } else {
            let params = match animation_parameter {
                FlickAnimationParameter::Velocity { velocity }
                | FlickAnimationParameter::Swipe { velocity, .. } => {
                    AndroidFlickParameters::new_with_default_friction(velocity)
                }
                FlickAnimationParameter::Distance { delta, duration } => {
                    return FlickAnimation::Android(AndroidFlick::new_with_distance(
                        start_value,
                        limit_value,
                        delta,
                        duration,
                    ));
                }
            };
            FlickAnimation::Android(params.simulation(start_value, limit_value))
        }
    }

    pub fn create_spring_animation(
        start_value: f32,
        limit_value: Pin<Box<Property<f32>>>,
        start_time: Instant,
        velocity: f32,
        drag_speed: f32,
    ) -> BounceFlick {
        BounceFlick::new_overscroll_release(
            start_value,
            limit_value,
            start_time,
            velocity,
            drag_speed,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn carried_momentum_is_zero_when_off_stopped_or_reversed() {
        assert_eq!(
            FlickAnimation::carried_momentum(2000., 2000., AutoBool::Off, AutoBool::Off, None),
            0.
        );
        assert_eq!(
            FlickAnimation::carried_momentum(2000., 0., AutoBool::On, AutoBool::Off, None),
            0.
        );
        assert_eq!(
            FlickAnimation::carried_momentum(-2000., 2000., AutoBool::On, AutoBool::Off, None),
            0.
        );
    }

    /// On Linux, a touchpad glide carries its momentum as in GTK unless `carry-momentum` is `Off`.
    /// A bouncing swipe carries it as other flings do.
    #[cfg(target_os = "linux")]
    #[test]
    fn carried_momentum_of_a_glide_follows_gtk() {
        let elapsed = Duration::from_millis(100);
        let carry = |carry_momentum, bounce, swipe_duration| {
            FlickAnimation::carried_momentum(2000., 1000., carry_momentum, bounce, swipe_duration)
        };
        let gtk = GtkFlick::carried_velocity(2000., 1000., elapsed);
        assert!(gtk > 0. && gtk != 1000.);
        assert_eq!(carry(AutoBool::Auto, AutoBool::Off, Some(elapsed)), gtk);
        assert_eq!(carry(AutoBool::On, AutoBool::Off, Some(elapsed)), gtk);
        assert_eq!(carry(AutoBool::Off, AutoBool::Off, Some(elapsed)), 0.);
        assert_eq!(carry(AutoBool::Auto, AutoBool::Off, None), 0.);
        assert_eq!(carry(AutoBool::On, AutoBool::On, Some(elapsed)), 1000.);
        assert_eq!(carry(AutoBool::Auto, AutoBool::On, Some(elapsed)), 0.);
    }

    /// A Flickable with no laid-out size yet, or one the virtual keyboard fully
    /// covers, has zero (or negative) viewport extent on that axis. Dividing by
    /// it must not corrupt the position with `inf`/`NaN`; there's no viewport
    /// to rubber-band against, so the delta passes through unresisted.
    #[test]
    fn non_positive_viewport_does_not_produce_nan_or_inf() {
        for viewport_length in [0., -5.] {
            for delta in [-10., -1., 1., 10.] {
                let result = rubber_band_move_axis(10., delta, -100., viewport_length);
                assert!(
                    result.is_finite(),
                    "viewport_length {viewport_length}, delta {delta}: {result}"
                );
                assert_eq!(result, 10. + delta);
            }
        }
    }

    #[test]
    fn rubber_band_paths_do_not_depend_on_move_batching() {
        for start in [0., -100.] {
            for distance in [-600., -190., 190., 600.] {
                let single = rubber_band_move_axis(start, distance, -100., 774.);
                for count in [2, 10, 100] {
                    let mut stepped = start;
                    for _ in 0..count {
                        stepped =
                            rubber_band_move_axis(stepped, distance / count as f32, -100., 774.);
                    }
                    assert!((single - stepped).abs() < 0.003, "{single} != {stepped}");
                    let returned = rubber_band_move_axis(stepped, -distance, -100., 774.);
                    assert!((returned - start).abs() < 0.003, "{start} != {returned}");
                }
            }
        }
    }
}
