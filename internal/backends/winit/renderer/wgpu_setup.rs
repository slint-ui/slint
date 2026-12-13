// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

//! Sets up wgpu 31 for the renderer of a window, asynchronously on wasm, and sets it up again
//! when the device is lost.

use std::cell::RefCell;
use std::rc::Weak;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use i_slint_core::api::PhysicalSize;
use i_slint_core::graphics::RequestedGraphicsAPI;
use i_slint_core::graphics::wgpu_31::wgpu;
use i_slint_core::platform::PlatformError;
use i_slint_core::renderer::DrawOutcome;

use crate::winitwindowadapter::WinitWindowAdapter;

/// The wgpu objects that [`WgpuSetup`] creates for a window.
pub(crate) struct WgpuParts {
    pub instance: wgpu::Instance,
    pub adapter: wgpu::Adapter,
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub surface: wgpu::Surface<'static>,
    pub size: PhysicalSize,
}

/// Hands the wgpu objects to the renderer of the window adapter.
pub(crate) type Install = fn(&WinitWindowAdapter, WgpuParts) -> Result<(), PlatformError>;

pub(crate) struct WgpuSetup {
    requested_graphics_api: Option<RequestedGraphicsAPI>,
    backends_to_avoid: wgpu::Backends,
    install: Install,
    /// The window and adapter of the last `resume`, to set wgpu up again after a device loss.
    window: RefCell<Option<(Arc<dyn winit::window::Window>, Weak<WinitWindowAdapter>)>>,
    /// Set when the current device is lost. Each device gets its own flag.
    device_lost: RefCell<Arc<AtomicBool>>,
}

impl WgpuSetup {
    pub fn new(
        requested_graphics_api: Option<RequestedGraphicsAPI>,
        backends_to_avoid: wgpu::Backends,
        install: Install,
    ) -> Self {
        Self {
            requested_graphics_api,
            backends_to_avoid,
            install,
            window: Default::default(),
            device_lost: Default::default(),
        }
    }

    /// Sets wgpu up for `winit_window`.
    pub fn resume(
        &self,
        winit_window: Arc<dyn winit::window::Window>,
        window_adapter_weak: Weak<WinitWindowAdapter>,
    ) -> Result<(), PlatformError> {
        *self.window.borrow_mut() = Some((winit_window.clone(), window_adapter_weak.clone()));
        self.init(winit_window, window_adapter_weak)
    }

    pub fn suspend(&self) {
        self.window.borrow_mut().take();
    }

    pub fn is_device_lost(&self) -> bool {
        self.device_lost.borrow().load(Ordering::Relaxed)
    }

    /// Sets wgpu up again after a device loss. The renderer must have released the resources of
    /// the lost device first.
    pub fn recover(&self) -> Result<DrawOutcome, PlatformError> {
        #[cfg(feature = "unstable-wgpu-31")]
        if matches!(
            self.requested_graphics_api,
            Some(RequestedGraphicsAPI::WGPU31(
                i_slint_core::graphics::wgpu_31::api::WGPUConfiguration::Manual { .. }
            ))
        ) {
            return Err("The WGPU device provided by the application was lost".into());
        }
        let window = self.window.borrow().clone();
        if let Some((winit_window, window_adapter_weak)) = window {
            self.init(winit_window, window_adapter_weak)?;
        }
        Ok(DrawOutcome::Skipped)
    }

    fn init(
        &self,
        winit_window: Arc<dyn winit::window::Window>,
        window_adapter_weak: Weak<WinitWindowAdapter>,
    ) -> Result<(), PlatformError> {
        use i_slint_core::platform::WindowAdapter;

        let context = {
            let window_adapter = window_adapter_weak.upgrade().ok_or_else(|| {
                PlatformError::from("Cannot initialize wgpu: window adapter is destroyed")
            })?;
            i_slint_core::window::WindowInner::from_pub(window_adapter.window()).context().clone()
        };

        let device_lost = Arc::new(AtomicBool::new(false));
        *self.device_lost.borrow_mut() = device_lost.clone();

        let window_handle = Box::new(winit_window.clone()) as Box<dyn wgpu::DisplayAndWindowHandle>;
        let install = self.install;

        i_slint_core::graphics::wgpu_31::init_instance_adapter_device_queue_surface_then(
            &context,
            window_handle,
            self.requested_graphics_api.clone(),
            self.backends_to_avoid,
            move |instance, adapter, device, queue, surface| {
                // The callback outlives the device on wasm, so it mustn't keep the window alive.
                let window_weak = Arc::downgrade(&winit_window);
                device.set_device_lost_callback(move |_reason, message| {
                    i_slint_core::debug_log!("Slint: WGPU device lost: {message}");
                    device_lost.store(true, Ordering::Relaxed);
                    if let Some(window) = window_weak.upgrade() {
                        window.request_redraw();
                    }
                });
                let Some(window_adapter) = window_adapter_weak.upgrade() else {
                    return Ok(());
                };
                let size =
                    crate::winitwindowadapter::physical_size_to_slint(&winit_window.surface_size());
                install(
                    &window_adapter,
                    WgpuParts { instance, adapter, device, queue, surface, size },
                )?;
                window_adapter.request_redraw();
                Ok(())
            },
        )
    }
}
