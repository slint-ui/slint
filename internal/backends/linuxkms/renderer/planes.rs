// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

//! Shows layers on overlay planes,
//! for the renderers that present through [`GbmDmabufDisplay`].

use i_slint_core::item_tree::ItemWeak;
use i_slint_core::lengths::{LogicalVector, ScaleFactor};
use i_slint_core::partial_renderer::{ChildrenChanges, DirtyRegion};
use i_slint_core::planes::{PlaneCandidate, PlaneChooser, remove_covered};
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
}

/// The width of plane buffers is a multiple of this many pixels.
/// gbm pads the rows of linear buffers to 256 bytes on common drivers,
/// and Vulkan only imports a linear buffer without padding where it can't take a modifier.
const WIDTH_ALIGNMENT: u32 = 64;

/// The height of plane buffers is a multiple of this many rows,
/// so that a layer that grows a little keeps its buffers, as with [`WIDTH_ALIGNMENT`].
const HEIGHT_ALIGNMENT: u32 = 64;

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
        self.drop_retired(frame);
        if let Some(log) = &mut self.log {
            log.begin_frame(frame);
        }
        let (width, height) = display.drm_output.size();
        let window_to_screen =
            rotation.window_to_screen(i_slint_core::api::PhysicalSize::new(width, height));
        FramePlanes { planes: self, display, device, frame, now: Instant::now(), window_to_screen }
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
        if let Some(log) = &mut self.log {
            let bytes = self
                .layers
                .iter()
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
        let plane = LayerPlane {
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
        };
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

    /// Picks the `candidates` to show on planes, and returns their indices in ascending order.
    /// Renders the layers whose planes need it with `painter`.
    fn show(
        &mut self,
        candidates: &[PlaneCandidate],
        painter: &mut impl LayerPainter<Target = T>,
    ) -> Result<Vec<usize>, PlatformError> {
        let display = self.display;
        let drm_output = &display.drm_output;
        let show_start = Instant::now();
        let overlay_planes: Vec<_> =
            drm_output.overlay_planes().into_iter().filter(|plane| plane.takes_argb8888).collect();
        let frame = self.frame;
        let now = self.now;

        let scale_factor = painter.scale_factor();
        let window_to_screen = self.window_to_screen;
        let placement =
            |candidate: &PlaneCandidate| Placement::new(candidate, scale_factor, &window_to_screen);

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
        let chosen = self.planes.chooser.choose(candidates, overlay_planes.len(), |candidate| {
            (fades || candidate.opacity >= 1.) && small_enough(placement(candidate).buffer_size)
        });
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
        let mut shown = retain_uncovered(candidates, allocated);

        let primary_framebuffer = display.back_framebuffer();
        let overlays = |layers: &[LayerPlane<T>], shown: &[Shown]| {
            shown
                .iter()
                .zip(&overlay_planes)
                .map(|(shown, overlay_plane)| {
                    let candidate = &candidates[shown.candidate];
                    let placement = placement(candidate);
                    OverlayFrame {
                        plane: overlay_plane.handle,
                        framebuffer: layers[shown.layer_plane].buffers.framebuffer(shown.buffer),
                        size: placement.size,
                        position: placement.position,
                        offset: placement.offset,
                        alpha: (candidate.opacity.clamp(0., 1.) * f32::from(u16::MAX)).round()
                            as u16,
                    }
                })
                .collect::<Vec<_>>()
        };
        loop {
            let frames = overlays(&self.planes.layers, &shown);
            let taken = drm_output.overlays_taken(primary_framebuffer, &frames);
            if taken == shown.len() {
                break;
            }
            shown.truncate(taken);
            shown = retain_uncovered(candidates, shown);
        }

        let paint_start = Instant::now();
        for shown in &shown {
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
            plane.renders += 1;
            plane.history.rotate_right(1);
            plane.history[0] = render.changed.clone();
            plane.contents[shown.buffer] =
                Some(Contents { render: plane.renders, offset: render.offset });
            plane.rendered = Some(shown.buffer);
        }
        self.planes.overlays = overlays(&self.planes.layers, &shown);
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
        Ok(shown.iter().map(|shown| shown.candidate).collect())
    }
}

#[cfg(skia_wgpu_31)]
impl SkiaWGPU31Planes for FramePlanes<'_, SkiaWGPU31RenderTarget> {
    fn show(
        &mut self,
        candidates: &[PlaneCandidate],
        painter: &mut SkiaWGPU31LayerPainter,
    ) -> Result<Vec<usize>, PlatformError> {
        FramePlanes::show(self, candidates, painter)
    }
}

#[cfg(feature = "renderer-femtovg-wgpu")]
impl FemtoVGWGPUPlanes for FramePlanes<'_, wgpu::Texture> {
    fn show(
        &mut self,
        candidates: &[PlaneCandidate],
        painter: &mut FemtoVGWGPULayerPainter,
    ) -> Result<Vec<usize>, PlatformError> {
        FramePlanes::show(self, candidates, painter)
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
    fn new(
        candidate: &PlaneCandidate,
        scale_factor: f32,
        window_to_screen: &PhysicalTransform,
    ) -> Self {
        let scale_factor = ScaleFactor::new(scale_factor);
        let rect = window_to_screen.outer_transformed_rect(&(candidate.rect * scale_factor));
        let pixels = rect.to_box2d().round_out();
        let clip = window_to_screen.outer_transformed_rect(&(candidate.clip * scale_factor));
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
}

/// Keeps the layers of `shown` whose candidates no candidate missing from it covers.
fn retain_uncovered(candidates: &[PlaneCandidate], shown: Vec<Shown>) -> Vec<Shown> {
    let mut indices: Vec<usize> = shown.iter().map(|shown| shown.candidate).collect();
    remove_covered(candidates, &mut indices);
    shown.into_iter().filter(|shown| indices.contains(&shown.candidate)).collect()
}
