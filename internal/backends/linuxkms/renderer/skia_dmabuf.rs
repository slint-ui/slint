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
    /// It counts only the frames that drew into a target.
    /// `None` until a frame got through its release, which keeping the contents requires.
    held_frames: [Cell<Option<u64>>; BUFFER_COUNT],
    /// The number of the next frame that draws into a target.
    next_drawn_frame: Cell<u64>,
    /// The number of the next frame, also counting those that show the last target again.
    next_frame: Cell<u64>,
    /// Whether the display shows the target drawn last, so that a frame can show it again.
    /// A failed frame leaves that unknown.
    shows_last_target: Cell<bool>,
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
            next_drawn_frame: Cell::new(0),
            next_frame: Cell::new(0),
            shows_last_target: Cell::new(false),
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
        let drawn_frame = self.next_drawn_frame.get();
        let held_frame = self.held_frames[index].get();
        let acquire = || {
            self.held_frames[index].set(None);
            self.next_drawn_frame.set(drawn_frame + 1);
            self.barriers.acquire(index, texture, held_frame.is_some())
        };
        let shows_last_target = self.shows_last_target.replace(false);
        let mut planes = self.planes.borrow_mut();
        let rendered = (if shows_last_target { Ok(()) } else { acquire() })
            .and_then(|()| {
                let age =
                    held_frame.map_or(0, |held| u8::try_from(drawn_frame - held).unwrap_or(0));
                let mut frame_planes = planes.begin_frame(&self.display, &self.device, frame);
                // Planes can't rotate the layers they show.
                let show_planes = rotation == RenderingRotation::NoRotation;
                let mut acquire_when_drawn = acquire;
                self.renderer.render_to_target_transformed(
                    &self.targets[index],
                    age,
                    rotation.degrees(),
                    rotation.translation_after_rotation(self.size),
                    show_planes.then_some(&mut frame_planes as &mut dyn SkiaWGPU31Planes),
                    shows_last_target.then_some(&mut acquire_when_drawn as &mut dyn FnMut() -> _),
                )
            })
            .and_then(|drawn| planes.release().map(|()| drawn))
            .and_then(|drawn| {
                if !drawn {
                    return Ok(None);
                }
                let export_sync_file = self.barriers.exports_sync_files()
                    && self.display.drm_output.takes_sync_files();
                let sync_file = self.barriers.release(index, texture, export_sync_file)?;
                self.held_frames[index].set(Some(drawn_frame));
                Ok(Some(sync_file))
            });

        let drawn = match rendered {
            Ok(drawn) => drawn,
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
        let overlays = std::mem::take(&mut planes.overlays);
        match drawn {
            Some(sync_file) => {
                self.display.present_after(&self.device, submit, sync_file, overlays)
            }
            None => self.display.present_again_after(&self.device, submit, overlays),
        }
        .map_err(|e| format!("Error presenting dma-buf: {e}"))?;
        self.shows_last_target.set(true);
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
