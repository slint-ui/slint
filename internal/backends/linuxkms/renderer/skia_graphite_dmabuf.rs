// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

//! Skia Graphite on wgpu. Experimental.
//!
//! Graphite has no surface for a DRM plane yet, so it scans out dma-bufs on every driver.

// cSpell: ignore bufs dmabuf

use i_slint_core::api::PhysicalSize as PhysicalWindowSize;
use i_slint_core::graphics::RequestedGraphicsAPI;
use i_slint_core::platform::PlatformError;
use i_slint_core::renderer::DrawOutcome;
use i_slint_renderer_skia::SkiaGraphiteWGPU31Renderer;

use super::dmabuf::{DmabufScanout, init_wgpu};
use crate::display::RenderingRotation;
use crate::drmoutput::DrmOutput;

pub struct SkiaGraphiteDmabufRendererAdapter {
    /// Dropped first, see `DmabufScanout::barriers`.
    scanout: DmabufScanout,
    renderer: SkiaGraphiteWGPU31Renderer,
}

impl SkiaGraphiteDmabufRendererAdapter {
    #[allow(clippy::new_ret_no_self)]
    pub fn new(
        drm_output: DrmOutput,
        requested_graphics_api: Option<&RequestedGraphicsAPI>,
    ) -> Result<Box<dyn crate::fullscreenwindowadapter::FullscreenRenderer>, PlatformError> {
        let (instance, _adapter, device, queue) = init_wgpu(requested_graphics_api)?;
        let scanout = DmabufScanout::new(drm_output, &device, &queue, true)?;

        let mut renderer = SkiaGraphiteWGPU31Renderer::new(instance, device, queue)?;
        renderer.enable_partial_rendering();

        eprintln!("Using Skia Graphite renderer with wgpu, presenting dma-bufs on a DRM plane");

        Ok(Box::new(Self { scanout, renderer }))
    }
}

impl crate::fullscreenwindowadapter::FullscreenRenderer for SkiaGraphiteDmabufRendererAdapter {
    fn as_core_renderer(&self) -> &dyn i_slint_core::renderer::Renderer {
        &self.renderer
    }

    fn render_and_present(
        &self,
        rotation: RenderingRotation,
    ) -> Result<DrawOutcome, PlatformError> {
        self.scanout.render_and_present(true, |_index, texture, age| {
            self.renderer.render_to_texture_transformed(
                texture,
                age,
                rotation.degrees(),
                rotation.translation_after_rotation(self.scanout.size()),
            )
        })
    }

    fn flush_pending_frame(&self) -> Result<(), PlatformError> {
        self.scanout.flush_pending_frame()
    }

    fn size(&self) -> PhysicalWindowSize {
        self.scanout.size()
    }

    fn cursor_plane(&self) -> Option<&dyn crate::fullscreenwindowadapter::CursorPlane> {
        self.scanout.cursor_plane()
    }
}
