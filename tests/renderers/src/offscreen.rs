// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

use i_slint_core::api::PhysicalSize;
use i_slint_core::renderer::Renderer;
use i_slint_core::window::WindowAdapter;
use std::cell::Cell;
use std::rc::Rc;

/// A window that renders with `renderer` and takes its size from its content.
pub struct OffscreenWindow<R> {
    window: i_slint_core::api::Window,
    size: Cell<PhysicalSize>,
    renderer: R,
}

impl<R: Renderer + 'static> OffscreenWindow<R> {
    pub fn new(renderer: R) -> Rc<Self> {
        Rc::new_cyclic(|self_weak| Self {
            window: i_slint_core::api::Window::new(self_weak.clone() as _),
            size: Default::default(),
            renderer,
        })
    }
}

impl<R: Renderer + 'static> WindowAdapter for OffscreenWindow<R> {
    fn window(&self) -> &i_slint_core::api::Window {
        &self.window
    }

    // The 64x64 fallback only has to get the component through its first layout pass; real
    // geometry lands once `update_window_properties` reports the preferred size, below.
    fn size(&self) -> PhysicalSize {
        if self.size.get().width == 0 { PhysicalSize::new(64, 64) } else { self.size.get() }
    }

    fn set_size(&self, size: i_slint_core::api::WindowSize) {
        self.window.dispatch_event(i_slint_core::platform::WindowEvent::Resized {
            size: size.to_logical(self.window.scale_factor()),
        });
        self.size.set(size.to_physical(self.window.scale_factor()));
    }

    fn renderer(&self) -> &dyn Renderer {
        &self.renderer
    }

    fn update_window_properties(&self, properties: i_slint_core::window::WindowProperties<'_>) {
        if self.size.get().width == 0 {
            self.size.set(
                properties.layout_constraints().preferred.to_physical(self.window.scale_factor()),
            );
        }
    }
}

/// Deterministic renders need a frozen clock: returning the current tick keeps every
/// animation at its start value instead of advancing with wall-clock time.
pub fn frozen_clock() -> core::time::Duration {
    i_slint_core::animations::current_tick().into()
}
