// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

//! Shows layers on overlay planes,
//! for the renderers that present through [`GbmDmabufDisplay`].

use i_slint_core::item_tree::ItemWeak;
use i_slint_core::lengths::{LogicalRect, LogicalVector, ScaleFactor};
use i_slint_core::partial_renderer::{ChildrenChanges, DirtyRegion};
use i_slint_core::planes::{PlaneCandidate, PlaneChoice, PlaneChooser, remove_covered};
use i_slint_core::platform::PlatformError;
#[cfg(feature = "renderer-femtovg-wgpu")]
use i_slint_renderer_femtovg::{FemtoVGWGPULayerPainter, FemtoVGWGPUPlanes};
#[cfg(skia_wgpu_31)]
use i_slint_renderer_skia::{SkiaWGPU31LayerPainter, SkiaWGPU31Planes, SkiaWGPU31RenderTarget};
use std::time::{Duration, Instant};
use wgpu_31 as wgpu;

// A plane needs as many buffers as the window, for the same reasons.
use super::dmabuf::BUFFER_COUNT;
use super::planes_log::PlanesLog;
use crate::display::gbmdmabufdisplay::{GbmDmabufDisplay, ScanoutBuffers, ScanoutFormat};
use crate::display::scanout_barriers::ScanoutBarriers;
use crate::display::{PhysicalTransform, RenderingRotation};
use crate::drmoutput::OverlayFrame;

/// The layer painter that a renderer gives [`FramePlanes`],
/// such as `SkiaWGPU31LayerPainter`, which documents these methods.
pub trait LayerPainter {
    /// A buffer's texture, readied for the painter to render into.
    type Target;

    fn render_target(&mut self, texture: &wgpu::Texture) -> Result<Self::Target, PlatformError>;

    fn scale_factor(&self) -> f32;

    fn changes(&mut self, candidate: &PlaneCandidate) -> ChildrenChanges;

    fn paint(
        &mut self,
        target: &Self::Target,
        candidate: &PlaneCandidate,
        transform: &PhysicalTransform,
        region: Option<&DirtyRegion>,
    ) -> Result<(), PlatformError>;

    /// Whether the painter implements [`Self::paint_above`],
    /// so that a frame can show a covered layer, see [`PlaneChoice::split`].
    const PAINTS_ABOVE: bool;

    fn paint_above(
        &mut self,
        target: &Self::Target,
        split: &PlaneCandidate,
        transform: &PhysicalTransform,
        region: Option<&DirtyRegion>,
    ) -> Result<(), PlatformError>;
}

#[cfg(skia_wgpu_31)]
impl LayerPainter for SkiaWGPU31LayerPainter<'_> {
    type Target = SkiaWGPU31RenderTarget;

    fn render_target(&mut self, texture: &wgpu::Texture) -> Result<Self::Target, PlatformError> {
        self.render_target(texture)
    }

    fn scale_factor(&self) -> f32 {
        self.scale_factor()
    }

    fn changes(&mut self, candidate: &PlaneCandidate) -> ChildrenChanges {
        self.changes(candidate)
    }

    fn paint(
        &mut self,
        target: &Self::Target,
        candidate: &PlaneCandidate,
        transform: &PhysicalTransform,
        region: Option<&DirtyRegion>,
    ) -> Result<(), PlatformError> {
        self.paint(target, candidate, transform, region)
    }

    const PAINTS_ABOVE: bool = true;

    fn paint_above(
        &mut self,
        target: &Self::Target,
        split: &PlaneCandidate,
        transform: &PhysicalTransform,
        region: Option<&DirtyRegion>,
    ) -> Result<(), PlatformError> {
        self.paint_above(target, split, transform, region)
    }
}

#[cfg(feature = "renderer-femtovg-wgpu")]
impl LayerPainter for FemtoVGWGPULayerPainter<'_> {
    type Target = wgpu::Texture;

    fn render_target(&mut self, texture: &wgpu::Texture) -> Result<Self::Target, PlatformError> {
        Ok(texture.clone())
    }

    fn scale_factor(&self) -> f32 {
        self.scale_factor()
    }

    fn changes(&mut self, candidate: &PlaneCandidate) -> ChildrenChanges {
        self.changes(candidate)
    }

    fn paint(
        &mut self,
        target: &Self::Target,
        candidate: &PlaneCandidate,
        transform: &PhysicalTransform,
        region: Option<&DirtyRegion>,
    ) -> Result<(), PlatformError> {
        self.paint(target, candidate, transform, region);
        Ok(())
    }

    const PAINTS_ABOVE: bool = false;

    fn paint_above(
        &mut self,
        _: &Self::Target,
        _: &PlaneCandidate,
        _: &PhysicalTransform,
        _: Option<&DirtyRegion>,
    ) -> Result<(), PlatformError> {
        Ok(())
    }
}

/// The width of plane buffers is a multiple of this many pixels.
/// gbm pads the rows of linear buffers to 256 bytes on common drivers,
/// and Vulkan only imports a linear buffer without padding where it can't take a modifier.
const WIDTH_ALIGNMENT: u32 = 64;

/// The height of plane buffers is a multiple of this many rows,
/// so that a layer that grows a little keeps its buffers, as with [`WIDTH_ALIGNMENT`].
const HEIGHT_ALIGNMENT: u32 = 64;

/// A layer that only moves gets a plane if at least this share of the window shows of it,
/// or a [`MIN_MOVING_SIZE`] square of pixels.
/// The window renders what a smaller one uncovers and covers at little cost,
/// less than that of a plane, and of the plane above it, where something paints over it.
const MIN_MOVING_SHARE: f32 = 0.01;

/// See [`MIN_MOVING_SHARE`].
const MIN_MOVING_SIZE: u32 = 128;

/// How long a layer keeps its buffers while no plane shows it,
/// so that the next time doesn't allocate them again, such as for the layer's next animation.
const KEEP_UNSHOWN: Duration = Duration::from_secs(2);

/// A layer's buffers for an overlay plane.
/// The layer keeps them until it no longer exists, or no plane showed it for [`KEEP_UNSHOWN`].
/// That counts from the frames rendered, so they go with the first frame after that time.
struct LayerPlane<T> {
    layer: ItemWeak,
    /// In pixels.
    size: (u32, u32),
    /// The buffer size that the layer needed in its latest frame, see [`Placement::buffer_size`].
    /// What the buffers hold only counts while it stays the same.
    needed: (u32, u32),
    /// Dropped first, waiting for the frames still on the GPU that draw into `buffers`.
    barriers: ScanoutBarriers,
    /// One for each of `buffers`, in the same order.
    targets: Vec<T>,
    /// Allocated when the layer renders while all others may still show.
    buffers: ScanoutBuffers,
    /// The number of the last frame that showed each buffer.
    shown_in: Vec<Option<u64>>,
    /// What each buffer holds, if anything.
    contents: Vec<Option<Contents>>,
    /// How many times the layer rendered.
    renders: u64,
    /// What changed in the layer's latest renderings, most recent first,
    /// in the coordinates of its children.
    /// A buffer that holds an older rendering misses those changes.
    history: [DirtyRegion; BUFFER_COUNT],
    /// The buffer that holds the layer's latest rendering.
    rendered: Option<usize>,
    /// The number of the last frame that showed the layer.
    last_shown: Option<u64>,
    /// When a frame last showed the layer, or when the layer got its plane.
    last_shown_at: Instant,
}

/// The rendering that a buffer holds.
#[derive(Clone, Copy)]
struct Contents {
    /// The value of [`LayerPlane::renders`] once it rendered.
    render: u64,
    /// Where the layer's children were in the buffer, in logical pixels.
    offset: LogicalVector,
}

impl<T> LayerPlane<T> {
    /// A buffer that frame number `frame` can render into, allocating one if none is free.
    fn free_buffer(
        &mut self,
        frame: u64,
        display: &GbmDmabufDisplay,
        device: &wgpu::Device,
        painter: &mut impl LayerPainter<Target = T>,
    ) -> Result<usize, PlatformError> {
        // As with the window's buffers, the frames before the last `BUFFER_COUNT` are off screen.
        let free = self
            .shown_in
            .iter()
            .position(|shown| shown.is_none_or(|shown| frame - shown >= BUFFER_COUNT as u64));
        if let Some(index) = free {
            return Ok(index);
        }
        let buffer = display.allocator.allocate(
            &display.drm_output,
            device,
            1,
            self.size,
            ScanoutFormat::WithAlpha,
        )?;
        self.targets.push(painter.render_target(buffer.textures().next().unwrap())?);
        self.buffers.append(buffer);
        self.shown_in.push(None);
        self.contents.push(None);
        Ok(self.shown_in.len() - 1)
    }

    /// What to repaint in `buffer` for the layer's children to show at `offset`,
    /// or `None` for everything.
    fn region_to_repaint(
        &self,
        buffer: usize,
        offset: LogicalVector,
        changes: &ChildrenChanges,
    ) -> Option<DirtyRegion> {
        let contents = self.contents[buffer].filter(|contents| contents.offset == offset)?;
        let missed = self.history.get(..(self.renders - contents.render) as usize)?;
        let missed =
            missed.iter().fold(DirtyRegion::default(), |missed, region| missed.union(region));
        Some(changes.region_to_repaint(Some(&missed)))
    }

    /// What to repaint in `buffer` for it to hold the latest rendering with `changed` on top,
    /// or `None` for everything, for a plane with what the window paints above a layer.
    fn region_to_repaint_above(&self, buffer: usize, changed: &DirtyRegion) -> Option<DirtyRegion> {
        let contents = self.contents[buffer]?;
        let missed = self.history.get(..(self.renders - contents.render) as usize)?;
        Some(missed.iter().fold(changed.clone(), |missed, region| missed.union(region)))
    }

    /// Records a rendering with `changed` into `buffer`.
    fn rendered_into(&mut self, buffer: usize, changed: DirtyRegion, offset: LogicalVector) {
        self.renders += 1;
        self.history.rotate_right(1);
        self.history[0] = changed;
        self.contents[buffer] = Some(Contents { render: self.renders, offset });
        self.rendered = Some(buffer);
    }

    /// Forgets what the buffers hold, for when the layer's changes went elsewhere.
    fn invalidate(&mut self) {
        self.contents.fill(None);
        self.rendered = None;
    }
}

/// A layer that a frame shows on a plane.
struct Shown {
    /// The index of its candidate.
    candidate: usize,
    /// The index into [`Planes::layers`].
    layer_plane: usize,
    /// The buffer that the plane shows.
    buffer: usize,
    /// What the frame renders into `buffer`, if anything.
    render: Option<Render>,
}

/// How a frame renders a layer into a buffer.
struct Render {
    /// What changed since the layer's previous rendering.
    changed: DirtyRegion,
    /// What to repaint, or `None` for everything.
    region: Option<DirtyRegion>,
    /// Where the layer's children are in the buffer, in logical pixels.
    offset: LogicalVector,
}

/// The overlay planes of the window's frames.
pub struct Planes<T> {
    layers: Vec<LayerPlane<T>>,
    /// The plane with what the window paints after a covered layer, see [`PlaneChoice::split`].
    /// Its buffers cover where something paints, from `above_anchor`,
    /// which stays while that fits, so that a change there repaints only what changed.
    above: Option<LayerPlane<T>>,
    /// Where the top-left pixel of `above`'s buffers is on the screen.
    above_anchor: (i32, i32),
    /// The buffer of `above` that the frame being rendered painted.
    painted_above: Option<usize>,
    /// Layer planes that frames still in flight may show.
    retired: Vec<LayerPlane<T>>,
    /// What the frame being rendered shows on overlay planes.
    pub overlays: Vec<OverlayFrame>,
    /// The layers that the frame being rendered painted, and into which buffer.
    painted: Vec<(usize, usize)>,
    /// Whether allocating a plane's buffers failed, which is reported once.
    allocation_failed: bool,
    chooser: PlaneChooser,
    log: Option<PlanesLog>,
}

impl<T> Planes<T> {
    pub fn new() -> Self {
        Self {
            layers: Vec::new(),
            above: None,
            above_anchor: (0, 0),
            painted_above: None,
            retired: Vec::new(),
            overlays: Vec::new(),
            painted: Vec::new(),
            allocation_failed: false,
            chooser: PlaneChooser::default(),
            log: PlanesLog::from_env(),
        }
    }

    /// Readies the planes for rendering frame number `frame` into the window's back buffer,
    /// which shows the window with `rotation`.
    pub fn begin_frame<'a>(
        &'a mut self,
        display: &'a GbmDmabufDisplay,
        device: &'a wgpu::Device,
        frame: u64,
        rotation: RenderingRotation,
    ) -> FramePlanes<'a, T> {
        self.overlays.clear();
        self.painted.clear();
        self.painted_above = None;
        self.drop_retired(frame);
        if let Some(log) = &mut self.log {
            log.begin_frame(frame);
        }
        let (width, height) = display.drm_output.size();
        let screen_size = i_slint_core::api::PhysicalSize::new(width, height);
        FramePlanes {
            planes: self,
            display,
            device,
            frame,
            now: Instant::now(),
            window_to_screen: rotation.window_to_screen(screen_size),
            window_size: rotation.screen_size_to_rotated_window_size(screen_size),
            above: None,
        }
    }

    /// Drops the retired layer planes that no frame in flight shows, before frame number `frame`.
    fn drop_retired(&mut self, frame: u64) {
        // A frame shows a buffer until the frame after it, at the latest,
        // which then flips while the next is drawn.
        self.retired.retain(|plane| {
            plane.last_shown.is_some_and(|shown| frame - shown < BUFFER_COUNT as u64)
        });
    }

    /// Whether a layer moved in one of the latest frames,
    /// so that the next frames show whether it stopped.
    pub fn settling(&self) -> bool {
        self.chooser.settling()
    }

    /// Hands the buffers that the frame painted to the display.
    /// Call it once the renderer submitted the frame's work,
    /// with whether the frame drew the window.
    pub fn release(&mut self, window_drawn: bool) -> Result<(), PlatformError> {
        for (layer, index) in self.painted.drain(..) {
            let layer = &self.layers[layer];
            let texture = layer.buffers.textures().nth(index).unwrap();
            layer.barriers.release(index, texture, false)?;
        }
        if let (Some(index), Some(above)) = (self.painted_above.take(), &self.above) {
            let texture = above.buffers.textures().nth(index).unwrap();
            above.barriers.release(index, texture, false)?;
        }
        if let Some(log) = &mut self.log {
            let bytes = self
                .layers
                .iter()
                .chain(&self.above)
                .chain(&self.retired)
                .map(|plane| {
                    u64::from(plane.size.0 * plane.size.1 * 4) * plane.shown_in.len() as u64
                })
                .sum();
            log.end_frame(window_drawn, bytes);
        }
        Ok(())
    }

    /// Waits for the GPU after a frame failed, see [`ScanoutBarriers::wait_after_failure`].
    /// The painted layers render in full afterwards.
    pub fn wait_after_failure(&mut self) -> Result<(), PlatformError> {
        self.overlays.clear();
        for (layer, _) in self.painted.drain(..) {
            let layer = &mut self.layers[layer];
            layer.invalidate();
            layer.barriers.wait_after_failure()?;
        }
        if let (Some(_), Some(above)) = (self.painted_above.take(), &mut self.above) {
            above.invalidate();
            above.barriers.wait_after_failure()?;
        }
        Ok(())
    }
}

/// [`Planes`] while a frame is rendered.
pub struct FramePlanes<'a, T> {
    planes: &'a mut Planes<T>,
    display: &'a GbmDmabufDisplay,
    device: &'a wgpu::Device,
    frame: u64,
    /// When the frame renders.
    now: Instant,
    window_to_screen: PhysicalTransform,
    window_size: i_slint_core::api::PhysicalSize,
    /// What [`Self::paint_above`] paints, once [`Self::show`] chose to split the window.
    above: Option<AboveFrame>,
}

/// The plane with what the window paints above a layer, in a frame.
struct AboveFrame {
    /// The covered candidate on the plane below.
    split: PlaneCandidate,
    /// The index of the plane among [`Planes::overlays`].
    overlay: usize,
    placement: Placement,
}

impl<T> FramePlanes<'_, T> {
    /// How this frame shows the candidate at index `candidate` at `placement`.
    fn show_candidate(
        &mut self,
        candidates: &[PlaneCandidate],
        candidate: usize,
        placement: &Placement,
        painter: &mut impl LayerPainter<Target = T>,
    ) -> Result<Shown, PlatformError> {
        let layer_plane = self.layer_plane(&candidates[candidate], placement.buffer_size)?;
        let changes = painter.changes(&candidates[candidate]);
        let plane = &mut self.planes.layers[layer_plane];
        // The window rendered the layer while no plane showed it.
        if plane.last_shown.is_none_or(|shown| shown + 1 != self.frame) {
            plane.invalidate();
        }
        let changed = changes.changed().clone();
        if let Some(buffer) = plane.rendered.filter(|_| changed.iter().next().is_none()) {
            return Ok(Shown { candidate, layer_plane, buffer, render: None });
        }
        let buffer = plane.free_buffer(self.frame, self.display, self.device, painter)?;
        let scale_factor = ScaleFactor::new(painter.scale_factor());
        let origin =
            placement.transform.transform_point(candidates[candidate].origin * scale_factor);
        let offset = (origin / scale_factor).to_vector();
        let region = plane.region_to_repaint(buffer, offset, &changes);
        Ok(Shown {
            candidate,
            layer_plane,
            buffer,
            render: Some(Render { changed, region, offset }),
        })
    }

    /// The index into `self.planes.layers` of the plane for `candidate`,
    /// with buffers of at least `needed` pixels.
    /// A layer that shrinks keeps its buffers until it gives them up, see [`KEEP_UNSHOWN`].
    fn layer_plane(
        &mut self,
        candidate: &PlaneCandidate,
        needed: (u32, u32),
    ) -> Result<usize, PlatformError> {
        let layer = candidate.layer.downgrade();
        let existing = self.planes.layers.iter().position(|plane| plane.layer == layer);
        let fits = |size: (u32, u32)| size.0 >= needed.0 && size.1 >= needed.1;
        if let Some(index) = existing.filter(|index| fits(self.planes.layers[*index].size)) {
            let plane = &mut self.planes.layers[index];
            if plane.needed != needed {
                plane.invalidate();
                plane.needed = needed;
            }
            return Ok(index);
        }
        let plane = self.new_plane(layer, needed)?;
        let layers = &mut self.planes.layers;
        Ok(match existing {
            Some(index) => {
                let old = std::mem::replace(&mut layers[index], plane);
                self.planes.retired.push(old);
                index
            }
            None => {
                layers.push(plane);
                layers.len() - 1
            }
        })
    }

    fn new_plane(
        &self,
        layer: ItemWeak,
        needed: (u32, u32),
    ) -> Result<LayerPlane<T>, PlatformError> {
        Ok(LayerPlane {
            layer,
            size: (needed.0, needed.1.next_multiple_of(HEIGHT_ALIGNMENT)),
            needed,
            barriers: ScanoutBarriers::new(self.device, BUFFER_COUNT)?,
            targets: Vec::new(),
            buffers: ScanoutBuffers::empty(),
            shown_in: Vec::new(),
            contents: Vec::new(),
            renders: 0,
            history: Default::default(),
            rendered: None,
            last_shown: None,
            last_shown_at: self.now,
        })
    }

    /// The plane for what the window paints above a layer, with buffers that fit `placement`,
    /// the buffer to show unless [`Self::paint_above`] renders into another one,
    /// and where the buffers' top-left pixel is on the screen.
    fn above_plane(
        &mut self,
        placement: &Placement,
        painter: &mut impl LayerPainter<Target = T>,
    ) -> Result<(usize, (i32, i32)), PlatformError> {
        let (x, y) = placement.position;
        let (width, height) = (placement.size.0.max(1), placement.size.1.max(1));
        let fits_at = |size: (u32, u32), (anchor_x, anchor_y): (i32, i32)| {
            anchor_x <= x
                && anchor_y <= y
                && i64::from(x) + i64::from(width) <= i64::from(anchor_x) + i64::from(size.0)
                && i64::from(y) + i64::from(height) <= i64::from(anchor_y) + i64::from(size.1)
        };
        match &mut self.planes.above {
            Some(plane) if fits_at(plane.size, self.planes.above_anchor) => {}
            Some(plane) if fits_at(plane.size, (x, y)) => {
                plane.invalidate();
                self.planes.above_anchor = (x, y);
            }
            _ => {
                let needed = (width.next_multiple_of(WIDTH_ALIGNMENT), height);
                let plane = self.new_plane(ItemWeak::default(), needed)?;
                if let Some(old) = self.planes.above.replace(plane) {
                    self.planes.retired.push(old);
                }
                self.planes.above_anchor = (x, y);
            }
        }
        let plane = self.planes.above.as_mut().unwrap();
        // The window rendered everything while no plane showed what's above the layer.
        if plane.last_shown.is_none_or(|shown| shown + 1 != self.frame) {
            plane.invalidate();
        }
        let buffer = match plane.rendered {
            Some(buffer) => buffer,
            None => plane.free_buffer(self.frame, self.display, self.device, painter)?,
        };
        Ok((buffer, self.planes.above_anchor))
    }

    /// Picks the `candidates` to show on planes.
    /// Renders the layers whose planes need it with `painter`.
    fn show<P: LayerPainter<Target = T>>(
        &mut self,
        candidates: &[PlaneCandidate],
        painter: &mut P,
    ) -> Result<PlaneChoice, PlatformError> {
        let display = self.display;
        let drm_output = &display.drm_output;
        let show_start = Instant::now();
        let overlay_planes: Vec<_> =
            drm_output.overlay_planes().into_iter().filter(|plane| plane.takes_argb8888).collect();
        let frame = self.frame;
        let now = self.now;

        let scale_factor = painter.scale_factor();
        let window_to_screen = self.window_to_screen;
        let placement = |candidate: &PlaneCandidate| {
            Placement::new(candidate.rect, candidate.clip, scale_factor, &window_to_screen)
        };

        // A faded candidate on a plane that can't fade fails the test commit below,
        // with the candidates after it.
        let fades = overlay_planes.iter().any(|plane| plane.has_alpha);
        let choose_start = Instant::now();
        // A layer much larger than the screen, such as a long list that a clip shows part of,
        // would take a lot of memory for what shows of it.
        let (screen_width, screen_height) = drm_output.size();
        let small_enough = |size: (u32, u32)| {
            u64::from(size.0) * u64::from(size.1)
                <= 2 * u64::from(screen_width) * u64::from(screen_height)
        };
        let window_rect = LogicalRect::from_size(i_slint_core::lengths::logical_size_from_api(
            self.window_size.to_logical(scale_factor),
        ));
        let min_moving_area = (window_rect.area() * MIN_MOVING_SHARE)
            .min((MIN_MOVING_SIZE as f32 / scale_factor).powi(2));
        let PlaneChoice { layers: chosen, mut split } = self.planes.chooser.choose(
            candidates,
            overlay_planes.len(),
            P::PAINTS_ABOVE,
            min_moving_area,
            |candidate| {
                (fades || candidate.opacity >= 1.) && small_enough(placement(candidate).buffer_size)
            },
        );
        let choose_time = choose_start.elapsed();
        // Layers that no longer exist need no plane,
        // and those that no frame showed for a while give up their buffers.
        let chosen_layers: Vec<_> =
            chosen.iter().map(|index| candidates[*index].layer.downgrade()).collect();
        let (gone, layers) =
            std::mem::take(&mut self.planes.layers).into_iter().partition(|plane| {
                plane.layer.upgrade().is_none()
                    || (now - plane.last_shown_at > KEEP_UNSHOWN
                        && !chosen_layers.contains(&plane.layer))
            });
        self.planes.layers = layers;
        self.planes.retired.extend(gone);
        if split.is_none()
            && let Some(above) =
                self.planes.above.take_if(|plane| now - plane.last_shown_at > KEEP_UNSHOWN)
        {
            self.planes.retired.push(above);
        }
        self.planes.drop_retired(frame);
        let mut allocated = Vec::with_capacity(chosen.len());
        for candidate in chosen {
            let placement = placement(&candidates[candidate]);
            match self.show_candidate(candidates, candidate, &placement, painter) {
                Ok(shown) => allocated.push(shown),
                Err(e) => {
                    if !std::mem::replace(&mut self.planes.allocation_failed, true) {
                        eprintln!(
                            "Error allocating buffers for a display plane, so layers render with the window instead: {e}"
                        );
                    }
                }
            }
        }
        split = split.filter(|split| allocated.iter().any(|shown| shown.candidate == *split));
        let mut shown = retain_uncovered(candidates, allocated, split);

        // The window paints what's above the split layer into a plane right above it.
        let mut above = None;
        if let Some(index) = split {
            let placement = Placement::new(
                candidates[index].painted_after,
                window_rect,
                scale_factor,
                &window_to_screen,
            );
            match self.above_plane(&placement, painter) {
                Ok((buffer, anchor)) => {
                    above = Some((buffer, placement.in_buffers_at(anchor, &window_to_screen)));
                }
                Err(e) => {
                    if !std::mem::replace(&mut self.planes.allocation_failed, true) {
                        eprintln!(
                            "Error allocating buffers for a display plane, so layers render with the window instead: {e}"
                        );
                    }
                    split = None;
                    shown.retain(|shown| shown.candidate != index);
                    shown = retain_uncovered(candidates, shown, None);
                }
            }
        }

        let primary_framebuffer = display.back_framebuffer();
        let overlays = |planes: &Planes<T>, shown: &[Shown], split: Option<usize>| {
            stack(shown, split)
                .into_iter()
                .zip(&overlay_planes)
                .map(|(shown, overlay_plane)| match shown {
                    Some(shown) => {
                        let candidate = &candidates[shown.candidate];
                        let placement = placement(candidate);
                        OverlayFrame {
                            plane: overlay_plane.handle,
                            framebuffer: planes.layers[shown.layer_plane]
                                .buffers
                                .framebuffer(shown.buffer),
                            size: placement.size,
                            position: placement.position,
                            offset: placement.offset,
                            alpha: (candidate.opacity.clamp(0., 1.) * f32::from(u16::MAX)).round()
                                as u16,
                        }
                    }
                    None => {
                        let (buffer, placement) = above.as_ref().unwrap();
                        OverlayFrame {
                            plane: overlay_plane.handle,
                            framebuffer: planes
                                .above
                                .as_ref()
                                .unwrap()
                                .buffers
                                .framebuffer(*buffer),
                            size: placement.size,
                            position: placement.position,
                            offset: placement.offset,
                            alpha: u16::MAX,
                        }
                    }
                })
                .collect::<Vec<_>>()
        };
        loop {
            let frames = overlays(self.planes, &shown, split);
            let taken = drm_output.overlays_taken(primary_framebuffer, &frames);
            let stack = stack(&shown, split);
            if taken == stack.len() {
                break;
            }
            let kept = &stack[..taken];
            // Without the plane above it, the split layer is covered.
            let covered = split.filter(|_| !kept.iter().any(Option::is_none));
            if covered.is_some() {
                split = None;
            }
            let kept: Vec<usize> = kept.iter().flatten().map(|shown| shown.candidate).collect();
            shown.retain(|shown| {
                kept.contains(&shown.candidate) && Some(shown.candidate) != covered
            });
            shown = retain_uncovered(candidates, shown, split);
        }

        let paint_start = Instant::now();
        for shown in &shown {
            self.planes.chooser.shown(&candidates[shown.candidate], shown.render.is_some());
            let plane = &mut self.planes.layers[shown.layer_plane];
            plane.shown_in[shown.buffer] = Some(frame);
            plane.last_shown = Some(frame);
            plane.last_shown_at = self.now;
            let Some(render) = &shown.render else { continue };
            let texture = plane.buffers.textures().nth(shown.buffer).unwrap();
            plane.barriers.acquire(shown.buffer, texture, false)?;
            self.planes.painted.push((shown.layer_plane, shown.buffer));
            let target = &plane.targets[shown.buffer];
            let candidate = &candidates[shown.candidate];
            let transform = placement(candidate).transform;
            painter.paint(target, candidate, &transform, render.region.as_ref())?;
            plane.rendered_into(shown.buffer, render.changed.clone(), render.offset);
        }
        self.planes.overlays = overlays(self.planes, &shown, split);
        self.above = split.zip(above).map(|(split, (_, placement))| {
            let overlay = shown.iter().position(|shown| shown.candidate == split).unwrap() + 1;
            AboveFrame { split: candidates[split].clone(), overlay, placement }
        });
        if let Some(log) = &mut self.planes.log {
            let shown: Vec<_> =
                shown.iter().map(|shown| (shown.candidate, shown.render.is_some())).collect();
            log.candidates(
                candidates,
                &self.planes.chooser,
                &shown,
                choose_time,
                show_start.elapsed(),
                paint_start.elapsed(),
            );
        }
        Ok(PlaneChoice { layers: shown.iter().map(|shown| shown.candidate).collect(), split })
    }

    /// Renders what the window paints after the split layer that [`Self::show`] chose,
    /// given what changed in the window in this frame, in window coordinates.
    fn paint_above(
        &mut self,
        changed: &DirtyRegion,
        painter: &mut impl LayerPainter<Target = T>,
    ) -> Result<(), PlatformError> {
        let Some(above) = self.above.take() else { return Ok(()) };
        let frame = self.frame;
        let plane = self.planes.above.as_mut().unwrap();
        let buffer = match plane.rendered.filter(|_| changed.iter().next().is_none()) {
            Some(buffer) => buffer,
            None => {
                let buffer = plane.free_buffer(frame, self.display, self.device, painter)?;
                let region = plane.region_to_repaint_above(buffer, changed);
                let texture = plane.buffers.textures().nth(buffer).unwrap();
                plane.barriers.acquire(buffer, texture, false)?;
                self.planes.painted_above = Some(buffer);
                let target = &plane.targets[buffer];
                painter.paint_above(
                    target,
                    &above.split,
                    &above.placement.transform,
                    region.as_ref(),
                )?;
                plane.rendered_into(buffer, changed.clone(), LogicalVector::zero());
                buffer
            }
        };
        plane.shown_in[buffer] = Some(frame);
        plane.last_shown = Some(frame);
        plane.last_shown_at = self.now;
        self.planes.overlays[above.overlay].framebuffer = plane.buffers.framebuffer(buffer);
        Ok(())
    }
}

#[cfg(skia_wgpu_31)]
impl SkiaWGPU31Planes for FramePlanes<'_, SkiaWGPU31RenderTarget> {
    fn show(
        &mut self,
        candidates: &[PlaneCandidate],
        painter: &mut SkiaWGPU31LayerPainter,
    ) -> Result<PlaneChoice, PlatformError> {
        FramePlanes::show(self, candidates, painter)
    }

    fn paint_above(
        &mut self,
        changed: &DirtyRegion,
        painter: &mut SkiaWGPU31LayerPainter,
    ) -> Result<(), PlatformError> {
        FramePlanes::paint_above(self, changed, painter)
    }
}

#[cfg(feature = "renderer-femtovg-wgpu")]
impl FemtoVGWGPUPlanes for FramePlanes<'_, wgpu::Texture> {
    fn show(
        &mut self,
        candidates: &[PlaneCandidate],
        painter: &mut FemtoVGWGPULayerPainter,
    ) -> Result<Vec<usize>, PlatformError> {
        Ok(FramePlanes::show(self, candidates, painter)?.layers)
    }
}

/// Where a plane shows a candidate, in the screen's pixels.
/// The plane covers the pixels that the candidate touches within its clip,
/// so that it shows them as the window would render them.
struct Placement {
    position: (i32, i32),
    size: (u32, u32),
    /// Where the part that the plane shows starts in the plane's buffers.
    offset: (u32, u32),
    /// The smallest size of the plane's buffers.
    /// It fits the candidate wherever a pixel boundary cuts it,
    /// so that a layer that moves keeps its buffers.
    buffer_size: (u32, u32),
    /// Maps the window's pixels to those of the plane's buffers.
    transform: PhysicalTransform,
}

impl Placement {
    /// For showing `rect`, in window coordinates, where it's inside `clip`.
    fn new(
        rect: LogicalRect,
        clip: LogicalRect,
        scale_factor: f32,
        window_to_screen: &PhysicalTransform,
    ) -> Self {
        let scale_factor = ScaleFactor::new(scale_factor);
        let rect = window_to_screen.outer_transformed_rect(&(rect * scale_factor));
        let pixels = rect.to_box2d().round_out();
        let clip = window_to_screen.outer_transformed_rect(&(clip * scale_factor));
        let shown = pixels.intersection(&clip.to_box2d().round()).unwrap_or_else(|| {
            let mut nothing = pixels;
            nothing.max = nothing.min;
            nothing
        });
        let fits = |length: f32| length.ceil() as u32 + 1;
        Self {
            position: (shown.min.x as i32, shown.min.y as i32),
            size: (shown.width() as u32, shown.height() as u32),
            offset: ((shown.min.x - pixels.min.x) as u32, (shown.min.y - pixels.min.y) as u32),
            buffer_size: (
                fits(rect.width()).next_multiple_of(WIDTH_ALIGNMENT),
                fits(rect.height()),
            ),
            transform: window_to_screen.then_translate(-pixels.min.to_vector()),
        }
    }

    /// The same placement in buffers whose top-left pixel is at `anchor` on the screen,
    /// up and left of [`Self::position`].
    fn in_buffers_at(self, anchor: (i32, i32), window_to_screen: &PhysicalTransform) -> Self {
        Self {
            offset: ((self.position.0 - anchor.0) as u32, (self.position.1 - anchor.1) as u32),
            transform: window_to_screen.then_translate(i_slint_core::graphics::euclid::vec2(
                -anchor.0 as f32,
                -anchor.1 as f32,
            )),
            ..self
        }
    }
}

/// What each overlay plane shows, from the bottom:
/// a layer of `shown`, or `None` for what the window paints above the layer of `split`.
fn stack(shown: &[Shown], split: Option<usize>) -> Vec<Option<&Shown>> {
    let mut stack = Vec::with_capacity(shown.len() + 1);
    for shown in shown {
        stack.push(Some(shown));
        if Some(shown.candidate) == split {
            stack.push(None);
        }
    }
    stack
}

/// Keeps the layers of `shown` whose candidates no candidate missing from it covers,
/// see [`remove_covered`].
fn retain_uncovered(
    candidates: &[PlaneCandidate],
    shown: Vec<Shown>,
    split: Option<usize>,
) -> Vec<Shown> {
    let mut indices: Vec<usize> = shown.iter().map(|shown| shown.candidate).collect();
    remove_covered(candidates, &mut indices, split);
    shown.into_iter().filter(|shown| indices.contains(&shown.candidate)).collect()
}
