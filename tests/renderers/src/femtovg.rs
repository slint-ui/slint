// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

use crate::offscreen::OffscreenWindow;
use i_slint_core::platform::{Platform, PlatformError};
use i_slint_core::window::WindowAdapter;
use i_slint_renderer_femtovg::FemtoVGWGPURenderer;
use std::rc::Rc;
use std::sync::OnceLock;
use wgpu_31 as wgpu;

struct FemtoVGPlatform {
    wgpu: &'static SharedWgpu,
}

impl Platform for FemtoVGPlatform {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        Ok(OffscreenWindow::new(FemtoVGWGPURenderer::new(
            self.wgpu.instance.clone(),
            self.wgpu.device.clone(),
            self.wgpu.queue.clone(),
        )?))
    }

    fn duration_since_start(&self) -> core::time::Duration {
        crate::offscreen::frozen_clock()
    }
}

/// The WGPU instance, device, and queue shared by every FemtoVG test.
///
/// `cargo test` runs tests in parallel, each on its own thread. Initialize the device once and
/// share it with each thread's [`FemtoVGPlatform`].
pub struct SharedWgpu {
    instance: wgpu::Instance,
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub is_warp: bool,
    pub is_llvmpipe: bool,
}

fn shared_wgpu() -> Option<&'static SharedWgpu> {
    static WGPU: OnceLock<Option<SharedWgpu>> = OnceLock::new();
    WGPU.get_or_init(|| {
        let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle_from_env();
        // Match Slint's backend selection. Initializing both DX12 and Mesa's OpenGL driver
        // crashes inside D3D12 on Windows CI before an adapter can be requested.
        descriptor.backends = i_slint_core::graphics::wgpu_31::mask_backends(
            descriptor.backends,
            i_slint_core::graphics::wgpu_31::default_backends_to_avoid(),
        );
        let instance = wgpu::Instance::new(descriptor);
        // wgpu's native backends resolve these requests on the first poll.
        let adapter =
            crate::poll_once(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
                .expect("adapter request is ready")
                .ok();
        // Written to stderr directly, which libtest doesn't capture, so a CI log shows whether
        // these tests rendered anything.
        let report = match &adapter {
            Some(adapter) => {
                let info = adapter.get_info();
                format!("FemtoVG tests: {} ({:?})\n", info.name, info.backend)
            }
            None => "FemtoVG tests: skipped, no WGPU adapter\n".into(),
        };
        let _ = std::io::Write::write_all(&mut std::io::stderr(), report.as_bytes());
        if adapter.is_none() && std::env::var_os("SLINT_TEST_REQUIRE_WGPU").is_some() {
            panic!("SLINT_TEST_REQUIRE_WGPU is set, but there is no WGPU adapter");
        }
        let adapter = adapter?;
        let info = adapter.get_info();
        // WARP, the D3D12 software adapter, reports Microsoft's PCI vendor ID.
        let is_warp = info.vendor == 0x1414 && info.device_type == wgpu::DeviceType::Cpu;
        // llvmpipe, Mesa's Vulkan software adapter, reports VK_VENDOR_ID_MESA.
        let is_llvmpipe = info.vendor == 0x10005 && info.device_type == wgpu::DeviceType::Cpu;
        let (device, queue) =
            crate::poll_once(adapter.request_device(&wgpu::DeviceDescriptor::default()))
                .expect("device request is ready")
                .ok()?;
        Some(SharedWgpu { instance, device, queue, is_warp, is_llvmpipe })
    })
    .as_ref()
}

/// Sets up the FemtoVG test platform on the current thread, or returns `None` when no WGPU
/// adapter is available.
pub fn init() -> Option<&'static SharedWgpu> {
    crate::force_reference_os();
    let wgpu = shared_wgpu()?;
    i_slint_core::platform::set_platform(Box::new(FemtoVGPlatform { wgpu }))
        .expect("platform already initialized");
    i_slint_backend_testing::configure_test_fonts();
    Some(wgpu)
}
