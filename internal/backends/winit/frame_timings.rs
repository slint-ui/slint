// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

use core::cell::Cell;
use std::fs::File;
use std::io::Write;
use std::time::{Duration, Instant};

use i_slint_core::platform::PlatformError;

/// Active event-loop time. A redraw requested in one turn may be delivered in a later turn.
pub(super) struct FrameTimings {
    output: File,
    previous_turns: Cell<Duration>,
    awake_since: Cell<Option<Instant>>,
}

impl FrameTimings {
    pub(super) fn from_env() -> Result<Option<Self>, PlatformError> {
        let Some(path) = std::env::var_os("SLINT_TEST_FRAME_TIMINGS") else { return Ok(None) };
        let output = File::options()
            .append(true)
            .create(true)
            .open(&path)
            .map_err(|e| format!("{}: {e}", std::path::Path::new(&path).display()))?;
        Ok(Some(Self { output, previous_turns: Cell::default(), awake_since: Cell::default() }))
    }

    pub(super) fn wake(&self) {
        if self.awake_since.get().is_none() {
            self.awake_since.set(Some(Instant::now()));
        }
    }

    /// Winit can also dispatch a callback outside the new_events/about_to_wait pair.
    pub(super) fn event(&self) -> impl Drop + '_ {
        let outside_turn = self.awake_since.get().is_none();
        self.wake();
        scopeguard::guard(outside_turn, |standalone| {
            if standalone {
                self.sleep();
            }
        })
    }

    pub(super) fn sleep(&self) {
        if let Some(start) = self.awake_since.take() {
            self.previous_turns.set(self.previous_turns.get() + start.elapsed());
        }
    }

    pub(super) fn exclude_test_capture_time(&self, elapsed: Duration) {
        if let Some(start) = self.awake_since.get() {
            self.awake_since.set(Some(start + elapsed));
        }
    }

    pub(super) fn turn_start(&self) -> Duration {
        self.previous_turns.get()
    }

    pub(super) fn frame_rendered(
        &self,
        requested_at: Option<Duration>,
    ) -> Result<(), PlatformError> {
        let elapsed = self.turn_start() - requested_at.unwrap_or(self.turn_start())
            + self.awake_since.get().map_or(Duration::ZERO, |start| start.elapsed());
        // The editor and its preview child can append to the same test's trace.
        (&self.output)
            .write_all(format!("{}\n", elapsed.as_nanos()).as_bytes())
            .map_err(|e| e.to_string().into())
    }
}
