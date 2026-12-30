// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

//! Platforms that render each window offscreen with one renderer, for the renderer tests and
//! the screenshot tests.

// Proving the wgpu types in `femtovg::shared_wgpu`'s static are `Sync` exceeds the default limit.
#![recursion_limit = "256"]

#[cfg(feature = "femtovg")]
pub mod femtovg;
#[cfg(any(feature = "skia", feature = "femtovg"))]
mod offscreen;
#[cfg(feature = "skia")]
pub mod skia;

/// Polls a future once, returning its output if it was already ready.
///
/// The compiler and interpreter calls in these tests never actually await anything, so one poll
/// always suffices.
pub fn poll_once<F: std::future::Future>(future: F) -> Option<F::Output> {
    let mut ctx = std::task::Context::from_waker(std::task::Waker::noop());
    let future = std::pin::pin!(future);
    match future.poll(&mut ctx) {
        std::task::Poll::Ready(result) => Some(result),
        std::task::Poll::Pending => None,
    }
}

/// Makes the OS-dependent styling of every test match the reference images.
pub fn force_reference_os() {
    i_slint_core::OPERATING_SYSTEM_OVERRIDE
        .set(Some(i_slint_core::items::OperatingSystemType::Linux));
}
