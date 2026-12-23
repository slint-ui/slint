// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

//! Ported from Flutter's `VelocityTracker` (velocity_tracker.dart), which is:
//! Copyright 2014 The Flutter Authors. All rights reserved.
//!
//! Use of the original source is governed by a BSD-style license
//!
//! Original: <https://github.com/flutter/flutter/blob/d6bed8ff6135cdd414f14edc3063f761d47ca846/packages/flutter/lib/src/gestures/velocity_tracker.dart>
//!
//! Estimates a pointer's fling velocity from a short history of positions,
//! for use as the flickable's initial deceleration-animation velocity

#[cfg(any(test, target_os = "ios", target_os = "linux", target_os = "none", target_os = "macos"))]
mod fling;
#[cfg(any(
    test,
    not(any(target_os = "ios", target_os = "linux", target_os = "none", target_os = "macos"))
))]
mod general;
#[cfg(any(test, target_os = "linux"))]
mod gtk;
#[cfg(any(target_os = "ios", target_os = "linux", target_os = "none"))]
mod ios;
#[cfg(any(
    test,
    not(any(target_os = "ios", target_os = "linux", target_os = "none", target_os = "macos"))
))]
mod least_square;
#[cfg(target_os = "macos")]
mod macos;
mod ring_buffer;

#[cfg(not(any(
    target_os = "ios",
    target_os = "linux",
    target_os = "none",
    target_os = "macos"
)))]
use general::GeneralVelocityTracker;
#[cfg(target_os = "linux")]
use gtk::GtkVelocityTracker;
#[cfg(any(target_os = "ios", target_os = "linux", target_os = "none"))]
use ios::IOsVelocityTracker;
#[cfg(target_os = "macos")]
use macos::MacOsVelocityTracker;

use crate::animations::Instant;
use crate::lengths::{LogicalPx, LogicalVector};
#[cfg(target_os = "linux")]
use alloc::boxed::Box;
use core::time::Duration;

// https://github.com/flutter/flutter/blob/d6bed8ff6135cdd414f14edc3063f761d47ca846/packages/flutter/lib/src/gestures/velocity_tracker.dart#L142-L145
//
// Shared by every tracking strategy: if the release comes this long after the
// last sample, the pointer is considered to have stopped.
const ASSUME_POINTER_MOVE_STOPPED: Duration = Duration::from_millis(40);

/// Logical pixels per second. Always `f32`: with an integer `Coord`, a rate would be
/// truncated to whole pixels per second.
pub(crate) type Velocity = euclid::Vector2D<f32, LogicalPx>;

pub(crate) struct VelocityEstimate {
    pub(crate) velocity: Velocity,
    #[expect(unused, reason = "Confidence is not yet considered")]
    pub(crate) confidence: f32,
}

trait VelocityEstimator {
    fn estimate_velocity_internal(&self) -> Option<VelocityEstimate>;
}

// VelocityEstimator stays module-private on purpose: it seals VelocityTracker so only the
// trackers defined in this module can implement it, while estimate_velocity()
// remains the only entry point external callers get.
#[allow(private_bounds)]
pub(crate) trait VelocityTracker: VelocityEstimator {
    fn push(&mut self, time: Instant, position_delta: LogicalVector);
    fn last_time(&self) -> Option<Instant>;
    /// `release_time` must come from the same clock as the pushed sample times.
    fn estimate_velocity(&self, release_time: Instant) -> Option<VelocityEstimate> {
        if release_time - self.last_time()? > ASSUME_POINTER_MOVE_STOPPED {
            return None;
        }
        self.estimate_velocity_internal()
    }
}

#[cfg(not(any(target_os = "ios", target_os = "linux", target_os = "none", target_os = "macos")))]
const VELOCITY_TRACKER_SAMPLES: usize = 20;

// Linux and bare metal use the iOS tracker, which is cheaper than the least-squares fit.
#[cfg(any(target_os = "ios", target_os = "linux", target_os = "none"))]
type PlatformTracker = IOsVelocityTracker;
#[cfg(target_os = "macos")]
type PlatformTracker = MacOsVelocityTracker;
#[cfg(not(any(target_os = "ios", target_os = "linux", target_os = "none", target_os = "macos")))]
type PlatformTracker = GeneralVelocityTracker<VELOCITY_TRACKER_SAMPLES>;

/// The velocity tracker of the current gesture.
pub(crate) enum GestureVelocity {
    /// Touch and pointer drags, and touchpad swipes outside Linux.
    Drag(PlatformTracker),
    /// Touchpad swipes on Linux, boxed so that only Flickables that get swiped allocate it.
    #[cfg(target_os = "linux")]
    Swipe { tracker: Box<GtkVelocityTracker>, start_time: Instant },
}

impl Default for GestureVelocity {
    fn default() -> Self {
        Self::Drag(Default::default())
    }
}

impl GestureVelocity {
    pub(crate) fn start_drag(&mut self) {
        *self = Self::Drag(Default::default());
    }

    pub(crate) fn start_swipe(
        &mut self,
        #[cfg_attr(not(target_os = "linux"), expect(unused_variables))] start_time: Instant,
    ) {
        #[cfg(target_os = "linux")]
        match self {
            Self::Swipe { tracker, start_time: start } => {
                **tracker = Default::default();
                *start = start_time;
            }
            Self::Drag(_) => *self = Self::Swipe { tracker: Default::default(), start_time },
        }
        #[cfg(not(target_os = "linux"))]
        self.start_drag();
    }

    /// How long the touchpad swipe lasted until `release_time`, if it carries momentum as in GTK.
    pub(crate) fn swipe_duration(
        &self,
        #[cfg_attr(not(target_os = "linux"), expect(unused_variables))] release_time: Instant,
    ) -> Option<Duration> {
        match self {
            Self::Drag(_) => None,
            #[cfg(target_os = "linux")]
            Self::Swipe { start_time, .. } => Some(release_time - *start_time),
        }
    }
}

impl VelocityTracker for GestureVelocity {
    fn push(&mut self, time: Instant, position_delta: LogicalVector) {
        match self {
            Self::Drag(tracker) => tracker.push(time, position_delta),
            #[cfg(target_os = "linux")]
            Self::Swipe { tracker, .. } => tracker.push(time, position_delta),
        }
    }

    fn last_time(&self) -> Option<Instant> {
        match self {
            Self::Drag(tracker) => tracker.last_time(),
            #[cfg(target_os = "linux")]
            Self::Swipe { tracker, .. } => tracker.last_time(),
        }
    }

    fn estimate_velocity(&self, release_time: Instant) -> Option<VelocityEstimate> {
        match self {
            Self::Drag(tracker) => tracker.estimate_velocity(release_time),
            #[cfg(target_os = "linux")]
            Self::Swipe { tracker, .. } => tracker
                .velocity(release_time)
                .map(|velocity| VelocityEstimate { velocity, confidence: 1.0 }),
        }
    }
}

impl VelocityEstimator for GestureVelocity {
    fn estimate_velocity_internal(&self) -> Option<VelocityEstimate> {
        match self {
            Self::Drag(tracker) => tracker.estimate_velocity_internal(),
            #[cfg(target_os = "linux")]
            Self::Swipe { .. } => self.estimate_velocity(self.last_time()?),
        }
    }
}
