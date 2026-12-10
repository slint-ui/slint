// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

use crate::animations::Instant;
use crate::animations::simulations::{PositionSimulation, Simulation};

/// Moves a position at a velocity that can change while it runs, and stops at a limit.
#[derive(Debug)]
pub struct ConstantVelocity {
    /// In units per second.
    velocity: f32,
    limit_value: core::pin::Pin<alloc::boxed::Box<crate::Property<f32>>>,
    last_tick: Instant,
    finished: bool,
}

impl ConstantVelocity {
    /// `velocity` is signed, in units per second.
    /// `limit_value` is where the motion stops, in the direction of `velocity`.
    pub fn new(
        velocity: f32,
        limit_value: core::pin::Pin<alloc::boxed::Box<crate::Property<f32>>>,
    ) -> Self {
        Self::new_internal(velocity, limit_value, crate::animations::current_tick())
    }

    fn new_internal(
        velocity: f32,
        limit_value: core::pin::Pin<alloc::boxed::Box<crate::Property<f32>>>,
        start_time: Instant,
    ) -> Self {
        Self { velocity, limit_value, last_tick: start_time, finished: velocity == 0. }
    }

    pub fn velocity(&self) -> f32 {
        self.velocity
    }

    /// Changes the velocity from the last step on.
    /// The limit belongs to the direction, so the sign has to stay the same.
    pub fn set_velocity(&mut self, velocity: f32) {
        debug_assert!(velocity * self.velocity > 0.);
        self.velocity = velocity;
    }

    pub fn is_finished(&self) -> bool {
        self.finished
    }
}

impl Simulation for ConstantVelocity {
    fn step(&mut self, current: &mut f32, new_tick: Instant) -> bool {
        if self.finished {
            return true;
        }
        let dt = new_tick.duration_since(self.last_tick).as_secs_f32();
        self.last_tick = new_tick;
        *current += self.velocity * dt;

        let limit = self.limit_value.as_ref().get();
        self.finished = if self.velocity < 0. { *current <= limit } else { *current >= limit };
        if self.finished {
            *current = limit;
        }
        self.finished
    }
}

/// The motion lasts only while something drives it, so nothing carries over into the next one.
impl PositionSimulation for ConstantVelocity {
    fn remaining_distance(&self, _now: Instant) -> f32 {
        0.
    }

    fn remaining_velocity(&self, _now: Instant) -> f32 {
        0.
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::animations::simulations::{assert_approx_eq, test_limit_property};
    use core::time::Duration;

    #[test]
    fn moves_at_the_velocity_it_is_given() {
        for sign in [-1., 1.] {
            let start = Instant::default();
            let mut simulation = ConstantVelocity::new_internal(
                sign * 100.,
                test_limit_property(sign * 1000.),
                start,
            );
            let mut position = 0.;
            assert!(!simulation.step(&mut position, start + Duration::from_millis(500)));
            assert_approx_eq!(position, sign * 50.);

            simulation.set_velocity(sign * 300.);
            assert!(!simulation.step(&mut position, start + Duration::from_millis(1000)));
            assert_approx_eq!(position, sign * 200.);
            assert_eq!(simulation.velocity(), sign * 300.);
        }
    }

    #[test]
    fn stops_at_the_limit() {
        for sign in [-1., 1.] {
            let start = Instant::default();
            let mut simulation = ConstantVelocity::new_internal(
                sign * 1000.,
                test_limit_property(sign * 150.),
                start,
            );
            let mut position = 0.;
            assert!(!simulation.step(&mut position, start + Duration::from_millis(100)));
            assert_approx_eq!(position, sign * 100.);
            assert!(simulation.step(&mut position, start + Duration::from_millis(200)));
            assert_approx_eq!(position, sign * 150.);
            assert!(simulation.is_finished());

            // A finished motion stays where it stopped.
            assert!(simulation.step(&mut position, start + Duration::from_millis(300)));
            assert_approx_eq!(position, sign * 150.);
        }
    }

    #[test]
    fn a_position_past_the_limit_goes_back_to_it() {
        let start = Instant::default();
        let mut simulation =
            ConstantVelocity::new_internal(-100., test_limit_property(-50.), start);
        let mut position = -80.;
        assert!(simulation.step(&mut position, start + Duration::from_millis(16)));
        assert_approx_eq!(position, -50.);
    }
}
