// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

//! Skia on wgpu, presenting through [`crate::display::gbmdmabufdisplay`].

// cSpell: ignore bufs dmabuf

use std::cell::{Cell, RefCell};

use i_slint_core::api::PhysicalSize as PhysicalWindowSize;
use i_slint_core::graphics::RequestedGraphicsAPI;
use i_slint_core::platform::PlatformError;
use i_slint_core::renderer::DrawOutcome;
use i_slint_renderer_skia::{
    SkiaWGPU31Planes, SkiaWGPU31RenderTarget, SkiaWGPU31Renderer, SkiaWGPU31RendererExt,
};
use wgpu_31 as wgpu;

use super::dmabuf::init_wgpu;
use crate::display::RenderingRotation;
use crate::display::gbmdmabufdisplay::GbmDmabufDisplay;
use crate::display::scanout_barriers::ScanoutBarriers;
use crate::drmoutput::DrmOutput;

mod planes;

/// The scanout buffers [`GbmDmabufDisplay::present_after`] needs.
const BUFFER_COUNT: usize = 4;

pub struct SkiaDmabufRendererAdapter {
    /// Dropped first, waiting for the frames still on the GPU,
    /// which use the renderer's resources and draw into the display's buffers.
    barriers: ScanoutBarriers,
    /// Declared before `renderer`, like `targets`.
    planes: RefCell<planes::Planes>,
    /// One for each of the display's buffers, in the same order.
    /// Declared before `renderer`, so that the Skia surfaces are freed
    /// while the Skia context and the wgpu device still exist.
    targets: Vec<SkiaWGPU31RenderTarget>,
    /// The number of the frame each target holds, for the age that partial rendering needs.
    /// `None` until a frame got through its release, which keeping the contents requires.
    held_frames: [Cell<Option<u64>>; BUFFER_COUNT],
    /// The number of the next frame.
    next_frame: Cell<u64>,
    renderer: SkiaWGPU31Renderer,
    display: GbmDmabufDisplay,
    device: wgpu::Device,
    queue: wgpu::Queue,
    size: PhysicalWindowSize,
}

impl SkiaDmabufRendererAdapter {
    #[allow(clippy::new_ret_no_self)]
    pub fn new(
        drm_output: DrmOutput,
        requested_graphics_api: Option<&RequestedGraphicsAPI>,
    ) -> Result<Box<dyn crate::fullscreenwindowadapter::FullscreenRenderer>, PlatformError> {
        let (instance, adapter, device, queue) = init_wgpu(requested_graphics_api)?;

        let (width, height) = drm_output.size();
        let size = PhysicalWindowSize::new(width, height);

        let display = GbmDmabufDisplay::new(drm_output, &device, BUFFER_COUNT)?;
        let barriers = ScanoutBarriers::new(&device, BUFFER_COUNT)?;

        let mut renderer =
            SkiaWGPU31Renderer::new(instance, adapter, device.clone(), queue.clone())?;
        renderer.enable_partial_rendering();
        let targets = display
            .textures()
            .map(|texture| renderer.render_target(texture))
            .collect::<Result<_, _>>()?;

        eprintln!("Using Skia renderer with wgpu, presenting dma-bufs on a DRM plane");

        Ok(Box::new(Self {
            renderer,
            planes: RefCell::new(planes::Planes::new()),
            targets,
            held_frames: Default::default(),
            next_frame: Cell::new(0),
            display,
            barriers,
            device,
            queue,
            size,
        }))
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
        let (index, texture) = self.display.back_buffer();
        let frame = self.next_frame.get();
        self.next_frame.set(frame + 1);
        let held_frame = self.held_frames[index].take();
        let mut planes = self.planes.borrow_mut();
        let drawn = self
            .barriers
            .acquire(index, texture, held_frame.is_some())
            .and_then(|()| {
                let age = held_frame.map_or(0, |held| u8::try_from(frame - held).unwrap_or(0));
                let mut frame_planes = planes.begin_frame(&self.display, &self.device, frame);
                // Planes can't rotate the layers they show.
                let show_planes = rotation == RenderingRotation::NoRotation;
                self.renderer.render_to_target_transformed(
                    &self.targets[index],
                    age,
                    rotation.degrees(),
                    rotation.translation_after_rotation(self.size),
                    show_planes.then_some(&mut frame_planes as &mut dyn SkiaWGPU31Planes),
                )
            })
            .and_then(|()| planes.release())
            .and_then(|()| {
                let export_sync_file = self.barriers.exports_sync_files()
                    && self.display.drm_output.takes_sync_files();
                self.barriers.release(index, texture, export_sync_file)
            });
        if drawn.is_ok() {
            self.held_frames[index].set(Some(frame));
        }

        let sync_file = match drawn {
            Ok(sync_file) => sync_file,
            Err(err) => {
                // A stopped renderer posts nothing more, see `ScanoutBarriers::wait_after_failure`.
                if self.barriers.has_stopped() {
                    return Err(err);
                }
                if let Err(wait_err) =
                    self.barriers.wait_after_failure().and_then(|()| planes.wait_after_failure())
                {
                    return Err(format!("{err}. {wait_err}").into());
                }
                if let Err(e) = self.display.flush(&self.device) {
                    eprintln!("Error presenting the frame before a failed one: {e}");
                }
                return Err(err);
            }
        };

        // Skia and the release submit to the queue directly, so an empty submission
        // is the first one known to wgpu that completes after the frame.
        let submit = || self.queue.submit([]);
        self.display
            .present_after(&self.device, submit, sync_file, std::mem::take(&mut planes.overlays))
            .map_err(|e| format!("Error presenting dma-buf: {e}"))?;
        Ok(DrawOutcome::Success)
    }

    fn flush_pending_frame(&self) -> Result<(), PlatformError> {
        // See `ScanoutBarriers::wait_after_failure`.
        if self.barriers.has_stopped() {
            return Ok(());
        }
        self.display
            .flush(&self.device)
            .map_err(|e| format!("Error presenting dma-buf: {e}").into())
    }

    fn size(&self) -> PhysicalWindowSize {
        self.size
    }

    fn cursor_plane(&self) -> Option<&dyn crate::fullscreenwindowadapter::CursorPlane> {
        self.display.drm_output.cursor_size().map(|_| &self.display as _)
    }
}
