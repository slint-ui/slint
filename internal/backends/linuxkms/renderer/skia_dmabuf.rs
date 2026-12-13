// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

//! Skia on wgpu, presenting through [`crate::display::gbmdmabufdisplay`].

// cSpell: ignore bufs dmabuf

use i_slint_core::api::PhysicalSize as PhysicalWindowSize;
use i_slint_core::graphics::RequestedGraphicsAPI;
use i_slint_core::platform::PlatformError;
use i_slint_core::renderer::DrawOutcome;
use i_slint_renderer_skia::{SkiaWGPU31RenderTarget, SkiaWGPU31Renderer, SkiaWGPU31RendererExt};

use super::dmabuf::{DmabufScanout, init_wgpu};
use crate::display::RenderingRotation;
use crate::drmoutput::DrmOutput;

pub struct SkiaDmabufRendererAdapter {
    /// Dropped first, see `DmabufScanout::barriers`.
    scanout: DmabufScanout,
    /// One for each of the display's buffers, in the same order.
    /// Declared before `renderer`, so that the Skia surfaces are freed
    /// while the Skia context and the wgpu device still exist.
    targets: Vec<SkiaWGPU31RenderTarget>,
    renderer: SkiaWGPU31Renderer,
}

impl SkiaDmabufRendererAdapter {
    #[allow(clippy::new_ret_no_self)]
    pub fn new(
        drm_output: DrmOutput,
        requested_graphics_api: Option<&RequestedGraphicsAPI>,
    ) -> Result<Box<dyn crate::fullscreenwindowadapter::FullscreenRenderer>, PlatformError> {
        let (instance, adapter, device, queue) = init_wgpu(requested_graphics_api)?;
        let scanout = DmabufScanout::new(drm_output, &device, &queue, false)?;

        let mut renderer = SkiaWGPU31Renderer::new(instance, adapter, device, queue)?;
        renderer.enable_partial_rendering();
        let targets = scanout
            .textures()
            .map(|texture| renderer.render_target(texture))
            .collect::<Result<_, _>>()?;

        eprintln!("Using Skia renderer with wgpu, presenting dma-bufs on a DRM plane");

        Ok(Box::new(Self { scanout, targets, renderer }))
    }
}

impl crate::fullscreenwindowadapter::FullscreenRenderer for SkiaDmabufRendererAdapter {
    fn as_core_renderer(&self) -> &dyn i_slint_core::renderer::Renderer {
        &self.renderer
    }

    fn render_and_present(
        &self,
        rotation: RenderingRotation,
    ) -> Result<DrawOutcome, PlatformError> {
        self.scanout.render_and_present(true, |index, _texture, age| {
            self.renderer.render_to_target_transformed(
                &self.targets[index],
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
