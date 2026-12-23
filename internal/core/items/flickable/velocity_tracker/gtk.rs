// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

// cspell:ignore gtkeventcontrollerscroll

//! GTK's speed estimate for a touchpad swipe, from `scroll_history_finish` in `gtkeventcontrollerscroll.c`:
//! all the motion of the last 150 ms, over the time from its first sample to the release.

use super::Velocity;
use super::ring_buffer::VelocityRingBuffer;
use crate::animations::Instant;
use crate::lengths::LogicalVector;
use core::time::Duration;

/// GTK's `SCROLL_CAPTURE_THRESHOLD_MS`.
const HISTORY: Duration = Duration::from_millis(150);
/// More samples than a touchpad sends in [`HISTORY`].
const CAPACITY: usize = 64;

#[derive(Default, Debug)]
pub(crate) struct GtkVelocityTracker {
    buffer: VelocityRingBuffer<CAPACITY>,
}

impl GtkVelocityTracker {
    pub(crate) fn push(&mut self, time: Instant, delta: LogicalVector) {
        self.buffer.push(time, delta);
    }

    pub(crate) fn last_time(&self) -> Option<Instant> {
        self.buffer.last_time()
    }

    pub(crate) fn velocity(&self, release_time: Instant) -> Option<Velocity> {
        let mut recent =
            self.buffer.iter().filter(|(time, _)| release_time.duration_since(*time) <= HISTORY);
        let (first, delta) = recent.next()?;
        let distance = recent.fold(*delta, |sum, (_, delta)| sum + *delta);
        let span = release_time.duration_since(*first);
        // Wayland and libinput timestamps have millisecond resolution.
        if span < Duration::from_millis(1) {
            return None;
        }
        Some(distance / span.as_secs_f32())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn velocity(samples: &[(u64, f32)], release: u64) -> f32 {
        let start = Instant::default();
        let mut tracker = GtkVelocityTracker::default();
        for (millis, distance) in samples {
            tracker.push(start + Duration::from_millis(*millis), LogicalVector::new(0., *distance));
        }
        tracker.velocity(start + Duration::from_millis(release)).map_or(0., |velocity| velocity.y)
    }

    #[test]
    fn all_the_motion_over_the_time_to_the_release() {
        // The first sample's motion counts too, over the time from it to the release.
        assert_eq!(velocity(&[(0, 10.), (10, 20.), (20, 30.)], 20), 3000.);
        // Batched events, some arriving together, give the same as evenly spread ones.
        assert_eq!(velocity(&[(0, 10.), (19, 20.), (20, 30.)], 20), 3000.);
        // Fingers that rest before lifting slow the fling down.
        assert_eq!(velocity(&[(0, 10.), (10, 20.), (20, 30.)], 100), 600.);
    }

    #[test]
    fn only_the_150_ms_before_the_release_count() {
        assert_eq!(velocity(&[(0, 1000.), (200, 10.), (250, 20.), (300, 30.)], 300), 600.);
        // Fingers that rest longer before lifting don't fling.
        assert_eq!(velocity(&[(0, 10.), (10, 20.), (20, 30.)], 200), 0.);
    }

    #[test]
    fn a_single_sample_has_no_speed() {
        assert_eq!(velocity(&[(0, 10.)], 0), 0.);
    }
}
