// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

// cspell:ignore gtkkineticscrolling

//! GTK's kinetic scrolling from `gtkkineticscrolling.c`, which stops hard at the scroll limit.
//! The speed decays exponentially, so a fling covers its start speed over the friction.

use crate::animations::Instant;
use crate::animations::simulations::{PositionSimulation, Simulation};
#[cfg(not(feature = "std"))]
use num_traits::Float;

/// GTK's `DECELERATION_FRICTION`, per second.
const FRICTION: f32 = 4.;
/// Snap to the endpoint once less than a quarter of a physical pixel remains.
const SETTLE_DISTANCE: f32 = 0.25;

#[derive(Debug)]
pub struct GtkFlick {
    limit_value: core::pin::Pin<alloc::boxed::Box<crate::Property<f32>>>,
    /// The start speed, signed, in logical pixels per second.
    velocity: f32,
    start_time: Instant,
    traveled: f32,
    stop_speed: f32,
    finished: bool,
}

impl GtkFlick {
    pub fn new(
        limit_value: core::pin::Pin<alloc::boxed::Box<crate::Property<f32>>>,
        velocity: f32,
        scale_factor: f32,
        start_time: Instant,
    ) -> Self {
        Self {
            limit_value,
            velocity,
            start_time,
            traveled: 0.,
            stop_speed: SETTLE_DISTANCE * FRICTION / scale_factor,
            finished: false,
        }
    }

    /// The distance traveled and the speed at `now`.
    fn sample(&self, now: Instant) -> (f32, f32) {
        let decay = (-FRICTION * now.duration_since(self.start_time).as_secs_f32()).exp();
        let velocity = self.velocity * decay;
        if self.finished || velocity.abs() < self.stop_speed {
            (self.velocity / FRICTION, 0.)
        } else {
            (self.velocity / FRICTION * (1. - decay), velocity)
        }
    }
}

impl Simulation for GtkFlick {
    fn step(&mut self, current: &mut f32, new_tick: Instant) -> bool {
        if self.finished {
            return true;
        }
        let (position, velocity) = self.sample(new_tick);
        // A ListView can move the content between steps, so apply the increment.
        *current += position - self.traveled;
        self.traveled = position;
        let limit = self.limit_value.as_ref().get();
        let clamped = if self.velocity > 0. { *current >= limit } else { *current <= limit };
        if clamped {
            *current = limit;
        }
        self.finished = clamped || velocity == 0.;
        self.finished
    }
}

impl PositionSimulation for GtkFlick {
    fn remaining_distance(&self, now: Instant) -> f32 {
        self.velocity / FRICTION - self.sample(now).0
    }

    fn remaining_velocity(&self, now: Instant) -> f32 {
        self.sample(now).1
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::animations::simulations::test_limit_property;
    use core::time::Duration;

    fn glide(velocity: f32, limit: f32, scale_factor: f32) -> (f32, Duration) {
        let start = Instant::default();
        let mut simulation =
            GtkFlick::new(test_limit_property(limit), velocity, scale_factor, start);
        let mut position = 0.;
        let mut tick = start;
        while !simulation.step(&mut position, tick) {
            tick += Duration::from_millis(16);
        }
        (position, tick.duration_since(start))
    }

    #[test]
    fn covers_its_speed_over_the_friction() {
        for (velocity, scale_factor) in [(-8000_f32, 1.), (2000., 2.)] {
            let (position, duration) = glide(velocity, velocity.signum() * 1e9, scale_factor);
            assert_eq!(position, velocity / FRICTION);
            // It settles once less than a quarter of a physical pixel remains.
            let expected =
                (velocity.abs() * scale_factor / (FRICTION * SETTLE_DISTANCE)).ln() / FRICTION;
            assert!((duration.as_secs_f32() - expected).abs() < 0.02, "{duration:?} != {expected}");
        }
    }

    #[test]
    fn slows_down_by_the_friction() {
        let start = Instant::default();
        let simulation = GtkFlick::new(test_limit_property(1e9), 1000., 1., start);
        let later = start + Duration::from_millis(250);
        assert!((simulation.remaining_velocity(later) - 1000. * (-1f32).exp()).abs() < 0.01);
        assert!((simulation.remaining_distance(later) - 250. * (-1f32).exp()).abs() < 0.01);
    }

    #[test]
    fn stops_at_its_limit() {
        assert_eq!(glide(-8000., -300., 1.).0, -300.);
    }
}
