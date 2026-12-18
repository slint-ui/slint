// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

use crate::offscreen::OffscreenWindow;
use i_slint_core::platform::{Platform, PlatformError};
use i_slint_core::window::WindowAdapter;
use i_slint_renderer_skia::{SkiaRenderer, SkiaSharedContext};
use std::rc::Rc;

struct SkiaPlatform;

impl Platform for SkiaPlatform {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        Ok(OffscreenWindow::new(SkiaRenderer::default_software(&SkiaSharedContext::default())))
    }

    fn duration_since_start(&self) -> core::time::Duration {
        crate::offscreen::frozen_clock()
    }
}

/// Sets up the Skia software renderer platform on the current thread.
pub fn init() {
    crate::force_reference_os();
    i_slint_core::platform::set_platform(Box::new(SkiaPlatform))
        .expect("platform already initialized");
}
