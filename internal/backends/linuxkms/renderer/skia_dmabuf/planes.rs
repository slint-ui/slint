// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

//! Shows layers on overlay planes, for [`super::SkiaDmabufRendererAdapter`].

use std::pin::Pin;

use i_slint_core::item_tree::ItemWeak;
use i_slint_core::planes::{PlaneCandidate, remove_covered};
use i_slint_core::platform::PlatformError;
use i_slint_core::properties::PropertyTracker;
use i_slint_renderer_skia::{SkiaWGPU31LayerPainter, SkiaWGPU31Planes, SkiaWGPU31RenderTarget};
use wgpu_31 as wgpu;

use crate::display::gbmdmabufdisplay::{GbmDmabufDisplay, ScanoutBuffers, ScanoutFormat};
use crate::display::scanout_barriers::ScanoutBarriers;
use crate::drmoutput::OverlayFrame;

/// The buffers of a plane, as many as the window's for the same reasons,
/// see [`GbmDmabufDisplay::present_after`].
const BUFFER_COUNT: usize = super::BUFFER_COUNT;

/// The width of plane buffers is a multiple of this many pixels.
/// gbm pads the rows of linear buffers to 256 bytes on common drivers,
/// and Vulkan only imports a linear buffer without padding where it can't take a modifier.
const WIDTH_ALIGNMENT: u32 = 64;

/// A layer's buffers for an overlay plane.
/// A layer keeps them while it asks for a plane, also while no plane shows it.
struct LayerPlane {
    layer: ItemWeak,
    /// In pixels.
    size: (u32, u32),
    /// Dropped first, see `SkiaDmabufRendererAdapter::barriers`.
    barriers: ScanoutBarriers,
    /// One for each buffer, see `SkiaDmabufRendererAdapter::targets`.
    targets: Vec<SkiaWGPU31RenderTarget>,
    buffers: ScanoutBuffers,
    /// What rendering the layer read, to render it again once that changes.
    tracker: Pin<Box<PropertyTracker>>,
    /// The buffer that holds the layer's latest rendering.
    rendered: Option<usize>,
}

/// The overlay planes of the window's frames.
pub struct Planes {
    layers: Vec<LayerPlane>,
    /// Layer planes that frames still in flight may show, with the frame they were retired in.
    retired: Vec<(u64, LayerPlane)>,
    /// What the frame being rendered shows on overlay planes.
    pub overlays: Vec<OverlayFrame>,
    /// The layers that the frame being rendered painted, and into which buffer.
    painted: Vec<(usize, usize)>,
    /// Whether allocating a plane's buffers failed, which is reported once.
    allocation_failed: bool,
}

impl Planes {
    pub fn new() -> Self {
        Self {
            layers: Vec::new(),
            retired: Vec::new(),
            overlays: Vec::new(),
            painted: Vec::new(),
            allocation_failed: false,
        }
    }

    /// Readies the planes for rendering frame number `frame` into the window's back buffer.
    pub fn begin_frame<'a>(
        &'a mut self,
        display: &'a GbmDmabufDisplay,
        device: &'a wgpu::Device,
        frame: u64,
    ) -> FramePlanes<'a> {
        self.overlays.clear();
        self.painted.clear();
        // A frame shows a retired buffer until the frame after it, at the latest,
        // which then flips while the next is drawn.
        self.retired.retain(|(retired_in, _)| frame - retired_in < BUFFER_COUNT as u64);
        FramePlanes { planes: self, display, device, frame }
    }

    /// Hands the buffers that the frame painted to the display.
    /// Call it once the renderer submitted the frame's work.
    pub fn release(&mut self) -> Result<(), PlatformError> {
        for (layer, index) in self.painted.drain(..) {
            let layer = &self.layers[layer];
            let texture = layer.buffers.textures().nth(index).unwrap();
            layer.barriers.release(index, texture, false)?;
        }
        Ok(())
    }

    /// Waits for the GPU after a frame failed, see [`ScanoutBarriers::wait_after_failure`].
    /// The painted buffers count as empty afterwards.
    pub fn wait_after_failure(&mut self) -> Result<(), PlatformError> {
        self.overlays.clear();
        for (layer, _) in self.painted.drain(..) {
            let layer = &mut self.layers[layer];
            layer.rendered = None;
            layer.barriers.wait_after_failure()?;
        }
        Ok(())
    }
}

/// [`Planes`] while a frame is rendered.
pub struct FramePlanes<'a> {
    planes: &'a mut Planes,
    display: &'a GbmDmabufDisplay,
    device: &'a wgpu::Device,
    frame: u64,
}

impl FramePlanes<'_> {
    /// The index into `self.planes.layers` of the plane for `candidate` of `size` pixels.
    fn layer_plane(
        &mut self,
        candidate: &PlaneCandidate,
        size: (u32, u32),
        painter: &mut SkiaWGPU31LayerPainter,
    ) -> Result<usize, PlatformError> {
        let layer = candidate.layer.downgrade();
        let existing = self.planes.layers.iter().position(|plane| plane.layer == layer);
        if let Some(index) = existing.filter(|index| self.planes.layers[*index].size == size) {
            return Ok(index);
        }
        let buffers = self.display.allocator.allocate(
            &self.display.drm_output,
            self.device,
            BUFFER_COUNT,
            size,
            ScanoutFormat::WithAlpha,
        )?;
        let targets = buffers
            .textures()
            .map(|texture| painter.render_target(texture))
            .collect::<Result<_, _>>()?;
        let plane = LayerPlane {
            layer,
            size,
            barriers: ScanoutBarriers::new(self.device, BUFFER_COUNT)?,
            targets,
            buffers,
            tracker: Box::pin(PropertyTracker::default()),
            rendered: None,
        };
        let layers = &mut self.planes.layers;
        Ok(match existing {
            Some(index) => {
                let old = std::mem::replace(&mut layers[index], plane);
                self.planes.retired.push((self.frame, old));
                index
            }
            None => {
                layers.push(plane);
                layers.len() - 1
            }
        })
    }
}

impl SkiaWGPU31Planes for FramePlanes<'_> {
    fn show(
        &mut self,
        candidates: &[PlaneCandidate],
        painter: &mut SkiaWGPU31LayerPainter,
    ) -> Result<Vec<usize>, PlatformError> {
        let display = self.display;
        let drm_output = &display.drm_output;
        let overlay_planes: Vec<_> =
            drm_output.overlay_planes().into_iter().filter(|plane| plane.takes_argb8888).collect();
        // Layers that no longer exist need no plane.
        let frame = self.frame;
        let (gone, layers) = std::mem::take(&mut self.planes.layers)
            .into_iter()
            .partition(|plane| plane.layer.upgrade().is_none());
        self.planes.layers = layers;
        self.planes.retired.extend(gone.into_iter().map(|plane: LayerPlane| (frame, plane)));

        let scale_factor = painter.scale_factor();
        let placement = |candidate: &PlaneCandidate| Placement::new(candidate, scale_factor);

        let mut chosen: Vec<usize> = (0..candidates.len().min(overlay_planes.len())).collect();
        remove_covered(candidates, &mut chosen);
        let mut allocated = Vec::with_capacity(chosen.len());
        for index in chosen {
            let candidate = &candidates[index];
            match self.layer_plane(candidate, placement(candidate).buffer_size, painter) {
                Ok(layer_plane) => allocated.push((index, layer_plane)),
                Err(e) => {
                    if !std::mem::replace(&mut self.planes.allocation_failed, true) {
                        eprintln!(
                            "Error allocating buffers for a display plane, so layers render with the window instead: {e}"
                        );
                    }
                }
            }
        }
        let (mut chosen, mut layer_planes): (Vec<_>, Vec<_>) =
            retain_uncovered(candidates, allocated).into_iter().unzip();

        let primary_framebuffer = display.back_framebuffer();
        let overlays = |layers: &[LayerPlane], chosen: &[usize], layer_planes: &[usize]| {
            chosen
                .iter()
                .zip(layer_planes)
                .zip(&overlay_planes)
                .map(|((&index, &layer_plane), overlay_plane)| {
                    let layer_plane = &layers[layer_plane];
                    let buffer =
                        layer_plane.rendered.unwrap_or_else(|| layer_plane.buffers.back_buffer().0);
                    let placement = placement(&candidates[index]);
                    OverlayFrame {
                        plane: overlay_plane.handle,
                        framebuffer: layer_plane.buffers.framebuffer(buffer),
                        size: placement.size,
                        position: placement.position,
                    }
                })
                .collect::<Vec<_>>()
        };
        loop {
            let frames = overlays(&self.planes.layers, &chosen, &layer_planes);
            let taken = drm_output.overlays_taken(primary_framebuffer, &frames);
            if taken == chosen.len() {
                break;
            }
            let taken = chosen.into_iter().zip(layer_planes).take(taken).collect();
            (chosen, layer_planes) = retain_uncovered(candidates, taken).into_iter().unzip();
        }

        for (&index, &layer_plane) in chosen.iter().zip(&layer_planes) {
            let plane = &mut self.planes.layers[layer_plane];
            if plane.rendered.is_some() && !plane.tracker.is_dirty() {
                plane.tracker.as_ref().register_as_dependency_to_current_binding();
                continue;
            }
            let (buffer, texture) = plane.buffers.back_buffer();
            plane.barriers.acquire(buffer, texture, false)?;
            self.planes.painted.push((layer_plane, buffer));
            let target = &plane.targets[buffer];
            let (x, y) = placement(&candidates[index]).position;
            let origin = i_slint_core::api::PhysicalPosition::new(x, y);
            plane.tracker.as_ref().evaluate(|| painter.paint(target, &candidates[index], origin))?;
            plane.rendered = Some(buffer);
            plane.buffers.advance();
        }
        self.planes.overlays = overlays(&self.planes.layers, &chosen, &layer_planes);
        Ok(chosen)
    }
}

/// Where a plane shows a candidate, in pixels.
/// The plane covers the pixels that the candidate touches,
/// so that it shows them as the window would render them.
struct Placement {
    position: (i32, i32),
    size: (u32, u32),
    /// The size of the plane's buffers.
    /// It fits the candidate wherever a pixel boundary cuts it,
    /// so that a layer that moves keeps its buffers.
    buffer_size: (u32, u32),
}

impl Placement {
    fn new(candidate: &PlaneCandidate, scale_factor: f32) -> Self {
        let rect = candidate.rect * i_slint_core::lengths::ScaleFactor::new(scale_factor);
        let pixels = rect.to_box2d().round_out();
        let fits = |length: f32| length.ceil() as u32 + 1;
        Self {
            position: (pixels.min.x as i32, pixels.min.y as i32),
            size: (pixels.width() as u32, pixels.height() as u32),
            buffer_size: (
                fits(rect.width()).next_multiple_of(WIDTH_ALIGNMENT),
                fits(rect.height()),
            ),
        }
    }
}

/// Keeps the pairs of a candidate's index and its layer plane whose candidates
/// no candidate missing from `chosen` covers.
fn retain_uncovered(
    candidates: &[PlaneCandidate],
    chosen: Vec<(usize, usize)>,
) -> Vec<(usize, usize)> {
    let mut indices: Vec<usize> = chosen.iter().map(|(index, _)| *index).collect();
    remove_covered(candidates, &mut indices);
    chosen.into_iter().filter(|(index, _)| indices.contains(index)).collect()
}
