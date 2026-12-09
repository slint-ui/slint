// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

// cSpell: ignore ADDFB CRTC crtcs htotal LCDIF modeset NONBLOCK virtio vrefresh vtotal
use std::cell::{Cell, RefCell};
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::rc::Rc;

use crate::DeviceOpener;
use drm::Device as DrmDevice;
use drm::buffer::Buffer;
use drm::control::Device;
use i_slint_core::platform::PlatformError;

// Wrapped needed because gbm::Device<T> wants T to be sized.
#[derive(Clone)]
pub struct SharedFd(Rc<OwnedFd>);
impl AsFd for SharedFd {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.as_fd()
    }
}

impl DrmDevice for SharedFd {}

#[cfg(any(feature = "renderer-skia-opengl", feature = "renderer-femtovg", gbm_dmabuf))]
pub struct OwnedFramebufferHandle {
    pub handle: drm::control::framebuffer::Handle,
    pub device: SharedFd,
}

#[cfg(any(feature = "renderer-skia-opengl", feature = "renderer-femtovg", gbm_dmabuf))]
impl Drop for OwnedFramebufferHandle {
    fn drop(&mut self) {
        self.device.destroy_framebuffer(self.handle).ok();
    }
}

impl drm::control::Device for SharedFd {}

#[derive(Default)]
enum PageFlipState {
    #[default]
    NoFrameBufferPosted,
    InitialBufferPosted,
    WaitingForPageFlip {
        /// `None` when the caller owns the buffers for the lifetime of the
        /// output, as [`DrmOutput::present_frame`]'s callers do.
        _buffer_to_keep_alive_until_flip: Option<Box<dyn Buffer>>,
    },
    ReadyForNextBuffer,
}

pub struct DrmOutput {
    pub drm_device: SharedFd,
    pub connector: drm::control::connector::Info,
    mode: drm::control::Mode,
    crtc: drm::control::crtc::Handle,
    last_buffer: Cell<Option<Box<dyn Buffer>>>,
    page_flip_state: Rc<RefCell<PageFlipState>>,
    atomic: RefCell<Atomic>,
    /// The overlay planes the last commit showed a framebuffer on.
    shown_overlays: RefCell<Vec<drm::control::plane::Handle>>,
    /// The frame the last commit showed, which [`Self::present_cursor`] shows again.
    last_frame: RefCell<Option<LastFrame>>,
    cursor: RefCell<Cursor>,
    /// See [`Self::present_framebuffer_after`].
    #[cfg(gbm_dmabuf)]
    fenced_flips: Cell<FencedFlips>,
}

/// Whether frames reach the display with atomic commits.
#[derive(Default)]
enum Atomic {
    /// Not looked up yet.
    #[default]
    Unknown,
    /// The driver takes no atomic commits, or failed the first one,
    /// so frames go through `set_crtc` and `page_flip`.
    Unsupported,
    Supported(Rc<AtomicOutput>),
}

/// The properties of the objects that atomic commits set.
struct AtomicOutput {
    connector_crtc: drm::control::property::Handle,
    crtc_active: drm::control::property::Handle,
    crtc_mode: drm::control::property::Handle,
    primary_plane: PlaneProperties,
    /// The overlay planes the CRTC can show and no other CRTC uses, bottom to top.
    overlay_planes: Vec<OverlayPlane>,
    /// The cursor plane the CRTC can show, where it takes ARGB8888.
    cursor_plane: Option<PlaneProperties>,
    /// The size of the cursor plane's buffers, which is also the largest cursor it shows.
    cursor_size: (u32, u32),
    /// The planes other than the primary, the overlays and the cursor that show on the CRTC,
    /// which the first commit turns off.
    other_planes: Vec<PlaneProperties>,
}

/// What the cursor plane shows.
#[derive(Default)]
struct Cursor {
    /// The image, `None` while the cursor plane shows nothing.
    buffer: Option<Rc<CursorBuffer>>,
    /// Where the image's top-left corner goes on the CRTC, `None` to hide it.
    position: Option<(i32, i32)>,
    /// Whether the last commit showed the cursor as it is now.
    committed: bool,
    /// The images that the last two commits showed.
    /// The display reads the older one until the newer commit's flip completes.
    shown: [Option<Rc<CursorBuffer>>; 2],
    rejected: bool,
}

impl Cursor {
    /// The image and where it goes, where any of it falls on a `crtc_size` CRTC.
    fn visible(&self, crtc_size: (u32, u32)) -> Option<(&Rc<CursorBuffer>, (i32, i32))> {
        let buffer = self.buffer.as_ref()?;
        let position = self.position?;
        crop(position, buffer.size, crtc_size).map(|_| (buffer, position))
    }
}

/// A dumb buffer that holds a cursor image.
struct CursorBuffer {
    device: SharedFd,
    buffer: Option<drm::control::dumbbuffer::DumbBuffer>,
    framebuffer: drm::control::framebuffer::Handle,
    size: (u32, u32),
}

impl Drop for CursorBuffer {
    fn drop(&mut self) {
        self.device.destroy_framebuffer(self.framebuffer).ok();
        if let Some(buffer) = self.buffer.take() {
            self.device.destroy_dumb_buffer(buffer).ok();
        }
    }
}

#[derive(Clone)]
struct LastFrame {
    framebuffer: drm::control::framebuffer::Handle,
    overlays: Vec<OverlayFrame>,
}

struct OverlayPlane {
    properties: PlaneProperties,
    info: OverlayPlaneInfo,
}

impl OverlayPlane {
    fn handle(&self) -> drm::control::plane::Handle {
        self.properties.plane
    }
}

/// An overlay plane that can show a framebuffer above the primary plane.
#[derive(Clone, Debug)]
#[cfg_attr(not(gbm_dmabuf), allow(dead_code))]
pub struct OverlayPlaneInfo {
    pub handle: drm::control::plane::Handle,
    /// Whether the plane takes ARGB8888, the format with alpha that overlays need.
    pub takes_argb8888: bool,
    /// Whether the plane has an `alpha` property, which fades what it shows,
    /// see [`OverlayFrame::alpha`].
    pub has_alpha: bool,
    /// The plane's stacking position, where the driver reports one.
    /// Without it, the plane's index decides, as on VKMS.
    pub zpos: Option<u64>,
}

/// The `size` part of a framebuffer at `offset` to show on an overlay plane, at `position` on the CRTC.
/// What falls outside the CRTC is cropped off.
#[derive(Clone, Copy, Debug)]
pub struct OverlayFrame {
    pub plane: drm::control::plane::Handle,
    pub framebuffer: drm::control::framebuffer::Handle,
    pub size: (u32, u32),
    pub offset: (u32, u32),
    pub position: (i32, i32),
    /// The opacity of the whole plane, up to `u16::MAX` for opaque, as the `alpha` property takes it.
    /// Only a plane with [`OverlayPlaneInfo::has_alpha`] takes less.
    pub alpha: u16,
}

/// A rectangle in pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Rect {
    x: u32,
    y: u32,
    width: u32,
    height: u32,
}

/// The part of a `size` buffer at `position` that falls on a `crtc_size` CRTC:
/// its rectangle in the buffer, and its rectangle on the CRTC.
/// `None` where no part of it does.
fn crop(position: (i32, i32), size: (u32, u32), crtc_size: (u32, u32)) -> Option<(Rect, Rect)> {
    let axis = |position: i32, size: u32, crtc_size: u32| -> Option<(u32, u32, u32)> {
        let start = i64::from(position).max(0);
        let end = (i64::from(position) + i64::from(size)).min(i64::from(crtc_size));
        (start < end)
            .then(|| ((start - i64::from(position)) as u32, start as u32, (end - start) as u32))
    };
    let (src_x, x, width) = axis(position.0, size.0, crtc_size.0)?;
    let (src_y, y, height) = axis(position.1, size.1, crtc_size.1)?;
    Some((Rect { x: src_x, y: src_y, width, height }, Rect { x, y, width, height }))
}

/// The properties of a plane that atomic commits set.
struct PlaneProperties {
    plane: drm::control::plane::Handle,
    framebuffer: drm::control::property::Handle,
    crtc: drm::control::property::Handle,
    src_x: drm::control::property::Handle,
    src_y: drm::control::property::Handle,
    src_w: drm::control::property::Handle,
    src_h: drm::control::property::Handle,
    crtc_x: drm::control::property::Handle,
    crtc_y: drm::control::property::Handle,
    crtc_w: drm::control::property::Handle,
    crtc_h: drm::control::property::Handle,
    in_fence: Option<drm::control::property::Handle>,
    alpha: Option<drm::control::property::Handle>,
    /// The `pixel blend mode` property and its `Pre-multiplied` value.
    /// The plane keeps the mode it got last, possibly from another client.
    premultiplied: Option<(drm::control::property::Handle, drm::control::property::EnumValue)>,
}

impl PlaneProperties {
    fn new(device: &SharedFd, plane: drm::control::plane::Handle) -> Option<Self> {
        let properties = device.get_properties(plane).ok()?.as_hashmap(device).ok()?;
        let get = |name: &str| properties.get(name).map(|property| property.handle());
        Some(Self {
            plane,
            framebuffer: get("FB_ID")?,
            crtc: get("CRTC_ID")?,
            src_x: get("SRC_X")?,
            src_y: get("SRC_Y")?,
            src_w: get("SRC_W")?,
            src_h: get("SRC_H")?,
            crtc_x: get("CRTC_X")?,
            crtc_y: get("CRTC_Y")?,
            crtc_w: get("CRTC_W")?,
            crtc_h: get("CRTC_H")?,
            in_fence: get("IN_FENCE_FD"),
            alpha: get("alpha"),
            premultiplied: properties.get("pixel blend mode").and_then(premultiplied_blend_mode),
        })
    }

    /// Shows the `source` part of `framebuffer` on `crtc`, unscaled,
    /// with its top-left corner at `position`.
    fn show(
        &self,
        request: &mut drm::control::atomic::AtomicModeReq,
        crtc: drm::control::crtc::Handle,
        framebuffer: drm::control::framebuffer::Handle,
        source: Rect,
        position: (i32, i32),
    ) {
        use drm::control::property::Value;
        let plane = self.plane;
        request.add_property(plane, self.framebuffer, Value::Framebuffer(Some(framebuffer)));
        request.add_property(plane, self.crtc, Value::CRTC(Some(crtc)));
        // The source rectangle is in 16.16 fixed point.
        let fixed = |value: u32| Value::UnsignedRange(u64::from(value) << 16);
        request.add_property(plane, self.src_x, fixed(source.x));
        request.add_property(plane, self.src_y, fixed(source.y));
        request.add_property(plane, self.src_w, fixed(source.width));
        request.add_property(plane, self.src_h, fixed(source.height));
        request.add_property(plane, self.crtc_x, Value::SignedRange(position.0.into()));
        request.add_property(plane, self.crtc_y, Value::SignedRange(position.1.into()));
        request.add_property(plane, self.crtc_w, Value::UnsignedRange(source.width.into()));
        request.add_property(plane, self.crtc_h, Value::UnsignedRange(source.height.into()));
        if let Some((property, value)) = &self.premultiplied {
            request.add_property(plane, *property, Value::Enum(Some(value)));
        }
    }

    fn hide(&self, request: &mut drm::control::atomic::AtomicModeReq) {
        use drm::control::property::Value;
        request.add_property(self.plane, self.framebuffer, Value::Framebuffer(None));
        request.add_property(self.plane, self.crtc, Value::CRTC(None));
    }
}

/// The handle of `property` and its `Pre-multiplied` value, where it has one.
fn premultiplied_blend_mode(
    property: &drm::control::property::Info,
) -> Option<(drm::control::property::Handle, drm::control::property::EnumValue)> {
    let drm::control::property::ValueType::Enum(values) = property.value_type() else {
        return None;
    };
    let value = values.values().1.iter().find(|value| value.name() == c"Pre-multiplied")?;
    Some((property.handle(), *value))
}

/// The handles of the properties of the DRM object `handle`, by name.
fn property_handles(
    device: &SharedFd,
    handle: impl drm::control::ResourceHandle,
) -> Option<std::collections::HashMap<String, drm::control::property::Handle>> {
    let properties = device.get_properties(handle).ok()?.as_hashmap(device).ok()?;
    Some(properties.into_iter().map(|(name, info)| (name, info.handle())).collect())
}

#[cfg(gbm_dmabuf)]
#[derive(Clone, Copy, Default)]
enum FencedFlips {
    /// Not looked up yet.
    #[default]
    Unknown,
    /// The display can't wait for a sync file,
    /// or failed to [`FENCED_FLIP_ATTEMPTS`] times in a row.
    Unsupported,
    Supported {
        failures_in_a_row: u8,
    },
}

#[cfg(gbm_dmabuf)]
const FENCED_FLIP_ATTEMPTS: u8 = 3;

impl DrmOutput {
    pub fn new(device_opener: &DeviceOpener) -> Result<Self, PlatformError> {
        // A lease only holds its own connector, so skip the /dev/dri scan and SLINT_DRM_OUTPUT.
        if let Some(lease_fd) = device_opener.lease_fd() {
            return Self::new_from_drm_device(SharedFd(lease_fd), false);
        }

        let mut last_err = None;
        if let Ok(drm_devices) = std::fs::read_dir("/dev/dri/") {
            for device in drm_devices {
                if let Ok(device) = device.map_err(|e| format!("Error opening DRM device: {e}")) {
                    match Self::new_with_path(device_opener, &device.path()) {
                        Ok(dsp) => return Ok(dsp),
                        Err(e) => last_err = Some(e),
                    }
                }
            }
        }
        Err(last_err.unwrap_or_else(|| "Could not create an egl display".into()))
    }

    fn new_with_path(
        device_opener: &DeviceOpener,
        device: &std::path::Path,
    ) -> Result<Self, PlatformError> {
        Self::new_from_drm_device(SharedFd(device_opener.open(device)?), true)
    }

    fn new_from_drm_device(
        drm_device: SharedFd,
        honor_output_env: bool,
    ) -> Result<Self, PlatformError> {
        let resources = drm_device
            .resource_handles()
            .map_err(|e| format!("Error reading DRM resource handles: {e}"))?;

        let requested_connector_name =
            honor_output_env.then(|| std::env::var("SLINT_DRM_OUTPUT").ok()).flatten();
        let connector = if let Some(requested_connector_name) = requested_connector_name {
            let mut connectors = resources.connectors().iter().filter_map(|handle| {
                let connector = drm_device.get_connector(*handle, false).ok()?;
                let name =
                    format!("{}-{}", connector.interface().as_str(), connector.interface_id());
                let connected = connector.state() == drm::control::connector::State::Connected;
                Some((name, connector, connected))
            });

            if requested_connector_name.eq_ignore_ascii_case("list") {
                let names_and_status = connectors
                    .map(|(name, _, connected)| format!("{} (connected: {})", name, connected))
                    .collect::<Vec<_>>();
                // Can't return error here because newlines are escaped.
                eprintln!(
                    "\nDRM Output List Requested:\n{}\nPlease select an output with the SLINT_DRM_OUTPUT environment variable and re-run the program.",
                    names_and_status.join("\n")
                );
                std::process::exit(1);
            } else {
                let (_, connector, connected) =
                    connectors.find(|(name, _, _)| name == &requested_connector_name).ok_or_else(
                        || format!("No output with the name '{}' found", requested_connector_name),
                    )?;

                if !connected {
                    return Err(format!(
                        "Requested output '{}' is not connected",
                        requested_connector_name
                    )
                    .into());
                };

                connector
            }
        } else {
            resources
                .connectors()
                .iter()
                .find_map(|handle| {
                    let connector = drm_device.get_connector(*handle, false).ok()?;
                    (connector.state() == drm::control::connector::State::Connected)
                        .then_some(connector)
                })
                .ok_or_else(|| "No connected display connector found".to_string())?
        };

        let encoder = connector
            .current_encoder()
            .filter(|current| connector.encoders().contains(current))
            .and_then(|current| drm_device.get_encoder(current).ok());

        let current_crtc = match encoder {
            Some(encoder) => Some(encoder.crtc().ok_or_else(|| "no crtc for encoder".to_string())?),
            None => None,
        };
        let current_mode = current_crtc.and_then(|crtc| drm_device.get_crtc(crtc).ok()?.mode());

        let mode = std::env::var("SLINT_DRM_MODE").map_or_else(
            |_| {
                select_default_mode(connector.modes(), current_mode)
                    .ok_or_else(|| "No preferred or non-zero size display mode found".to_string())
            },
            |mode_str| {
                let modes_and_index = connector.modes().iter().cloned().enumerate();

                if mode_str.to_lowercase() == "list" {
                    let mode_names: Vec<String> = modes_and_index
                        .map(|(index, mode)| {
                            let (width, height) = mode.size();
                            format!(
                                "Index: {index} Width: {width} Height: {height} Refresh Rate: {}",
                                mode.vrefresh()
                            )
                        })
                        .collect();

                    // Can't return error here because newlines are escaped.
                    eprintln!("DRM Mode List Requested:\n{}\nPlease select a mode with the SLINT_DRM_MODE environment variable and re-run the program.", mode_names.join("\n"));
                    std::process::exit(1);
                }
                select_requested_mode(connector.modes(), &mode_str)
            },
        )?;

        let crtc = if let Some(crtc) = current_crtc {
            crtc
        } else {
            // No crtc found for current encoder? Pick the first possible crtc
            // as described in https://manpages.debian.org/testing/libdrm-dev/drm-kms.7.en.html#CRTC/Encoder_Selection
            connector
                .encoders()
                .iter()
                .filter_map(|handle| drm_device.get_encoder(*handle).ok())
                .flat_map(|encoder| resources.filter_crtcs(encoder.possible_crtcs()))
                .find(|crtc_handle| drm_device.get_crtc(*crtc_handle).is_ok())
                .ok_or_else(|| {
                    format!(
                        "Could not find any crtc for any encoder connected to output {}-{}",
                        connector.interface().as_str(),
                        connector.interface_id()
                    )
                })?
        };

        //eprintln!("mode {}/{}", width, height);

        Ok(Self {
            drm_device,
            connector,
            mode,
            crtc,
            last_buffer: Cell::default(),
            page_flip_state: Default::default(),
            atomic: Default::default(),
            shown_overlays: Default::default(),
            last_frame: Default::default(),
            cursor: Default::default(),
            #[cfg(gbm_dmabuf)]
            fenced_flips: Default::default(),
        })
    }

    /// Posts `framebuffer_handle` and keeps `front_buffer` alive until the flip completes.
    /// Use this when the buffer is allocated per frame;
    /// see [`Self::present_frame`] when the caller owns a persistent buffer ring.
    pub fn present(
        &self,
        front_buffer: impl Buffer + 'static,
        framebuffer_handle: drm::control::framebuffer::Handle,
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        // The buffer this one replaces is the one still on screen until the flip
        // completes, so that is the one to keep alive.
        let last_buffer = self.last_buffer.replace(Some(Box::new(front_buffer)));
        self.post(framebuffer_handle, &[], last_buffer)
    }

    /// Posts `framebuffer_handle`, and `overlays` as [`Self::present_frame`] does,
    /// once `sync_file` signaled, without waiting for it: the display waits instead.
    /// Waits for the last flip to land first.
    /// Returns `false` where it can't, without posting.
    /// The caller then waits for the GPU and calls [`Self::present_frame`].
    ///
    /// The caller must keep the buffer alive at least until the flip completes.
    #[cfg(gbm_dmabuf)]
    pub fn present_framebuffer_after(
        &self,
        framebuffer_handle: drm::control::framebuffer::Handle,
        overlays: &[OverlayFrame],
        sync_file: &OwnedFd,
    ) -> bool {
        if matches!(*self.page_flip_state.borrow(), PageFlipState::NoFrameBufferPosted) {
            return false;
        }
        let FencedFlips::Supported { failures_in_a_row } = self.fenced_flips() else {
            return false;
        };
        let Some(atomic) = self.atomic_output() else {
            return false;
        };
        self.wait_for_page_flip();
        if let Err(e) = self.commit(&atomic, framebuffer_handle, overlays, Some(sync_file), false) {
            let failures_in_a_row = failures_in_a_row + 1;
            if failures_in_a_row < FENCED_FLIP_ATTEMPTS {
                self.fenced_flips.set(FencedFlips::Supported { failures_in_a_row });
            } else {
                eprintln!(
                    "Error presenting frames with an in-fence, so the CPU waits for the GPU: {e}"
                );
                self.fenced_flips.set(FencedFlips::Unsupported);
            }
            return false;
        }
        self.fenced_flips.set(FencedFlips::Supported { failures_in_a_row: 0 });
        *self.page_flip_state.borrow_mut() =
            PageFlipState::WaitingForPageFlip { _buffer_to_keep_alive_until_flip: None };
        true
    }

    #[cfg(gbm_dmabuf)]
    pub fn takes_sync_files(&self) -> bool {
        // The first frame sets the mode, see `post`.
        !matches!(*self.page_flip_state.borrow(), PageFlipState::NoFrameBufferPosted)
            && matches!(self.fenced_flips(), FencedFlips::Supported { .. })
    }

    #[cfg(gbm_dmabuf)]
    fn fenced_flips(&self) -> FencedFlips {
        if let FencedFlips::Unknown = self.fenced_flips.get() {
            let supported =
                self.atomic_output().is_some_and(|atomic| atomic.primary_plane.in_fence.is_some());
            if !supported {
                eprintln!(
                    "The display takes no atomic commit with an in-fence, so the CPU waits for the GPU"
                );
            }
            self.fenced_flips.set(if supported {
                FencedFlips::Supported { failures_in_a_row: 0 }
            } else {
                FencedFlips::Unsupported
            });
        }
        self.fenced_flips.get()
    }

    /// The properties for atomic commits, where the driver takes them.
    fn atomic_output(&self) -> Option<Rc<AtomicOutput>> {
        let mut atomic = self.atomic.borrow_mut();
        if let Atomic::Unknown = *atomic {
            *atomic = match self.find_atomic_output() {
                Some(output) => Atomic::Supported(Rc::new(output)),
                None => {
                    let _ =
                        self.drm_device.set_client_capability(drm::ClientCapability::Atomic, false);
                    Atomic::Unsupported
                }
            };
        }
        match &*atomic {
            Atomic::Supported(output) => Some(output.clone()),
            _ => None,
        }
    }

    fn find_atomic_output(&self) -> Option<AtomicOutput> {
        self.drm_device.set_client_capability(drm::ClientCapability::Atomic, true).ok()?;
        let primary_plane = self.primary_plane()?;
        let resources = self.drm_device.resource_handles().ok()?;
        let mut overlay_planes = Vec::new();
        let mut cursor_plane = None;
        let mut other_planes = Vec::new();
        for plane in self.drm_device.plane_handles().ok()? {
            let Ok(info) = self.drm_device.get_plane(plane) else { continue };
            if plane == primary_plane.handle() {
                continue;
            }
            let shows_here = info.crtc() == Some(self.crtc);
            let free_here = info.crtc().is_none()
                && resources.filter_crtcs(info.possible_crtcs()).contains(&self.crtc);
            if self.plane_type(plane) == Some(drm::control::PlaneType::Overlay)
                && (shows_here || free_here)
            {
                let properties = PlaneProperties::new(&self.drm_device, plane)?;
                let info = OverlayPlaneInfo {
                    handle: plane,
                    takes_argb8888: info
                        .formats()
                        .contains(&(drm::buffer::DrmFourcc::Argb8888 as u32)),
                    has_alpha: properties.alpha.is_some(),
                    zpos: self.property_value(plane, "zpos"),
                };
                overlay_planes.push(OverlayPlane { properties, info });
            } else if self.plane_type(plane) == Some(drm::control::PlaneType::Cursor)
                && (shows_here || free_here)
                && cursor_plane.is_none()
                && info.formats().contains(&(drm::buffer::DrmFourcc::Argb8888 as u32))
                && let Some(properties) = PlaneProperties::new(&self.drm_device, plane)
            {
                cursor_plane = Some(properties);
            } else if shows_here {
                other_planes.push(PlaneProperties::new(&self.drm_device, plane)?);
            }
        }
        overlay_planes.sort_by_key(|overlay| (overlay.info.zpos, u32::from(overlay.handle())));
        let crtc_properties = property_handles(&self.drm_device, self.crtc)?;
        let cursor_size = |capability| {
            // Without the capability, drivers take 64x64, as the kernel's own default.
            self.drm_device.get_driver_capability(capability).map_or(64, |size| size as u32)
        };
        Some(AtomicOutput {
            connector_crtc: *property_handles(&self.drm_device, self.connector.handle())?
                .get("CRTC_ID")?,
            crtc_active: *crtc_properties.get("ACTIVE")?,
            crtc_mode: *crtc_properties.get("MODE_ID")?,
            primary_plane: PlaneProperties::new(&self.drm_device, primary_plane.handle())?,
            overlay_planes,
            cursor_plane,
            cursor_size: (
                cursor_size(drm::DriverCapability::CursorWidth),
                cursor_size(drm::DriverCapability::CursorHeight),
            ),
            other_planes,
        })
    }

    /// Shows `framebuffer` on the primary plane and `overlays` on theirs, with an atomic commit.
    /// The `first_frame` sets the mode and blocks.
    /// Later frames return right away, and the flip sends an event.
    fn commit(
        &self,
        atomic: &AtomicOutput,
        framebuffer: drm::control::framebuffer::Handle,
        overlays: &[OverlayFrame],
        in_fence: Option<&OwnedFd>,
        first_frame: bool,
    ) -> std::io::Result<()> {
        let shown =
            self.send(atomic, framebuffer, overlays, in_fence, first_frame, false).or_else(|error| {
            // The `TEST_ONLY` commit of a new cursor image only tried one position,
            // and drivers may reject others, such as partly off the CRTC.
            // They reject a plane with EINVAL or ERANGE.
            use nix::errno::Errno;
            let plane_rejected = [Errno::EINVAL, Errno::ERANGE]
                .iter()
                .any(|errno| error.raw_os_error() == Some(*errno as i32));
            if !plane_rejected || self.cursor.borrow().visible(self.size()).is_none() {
                return Err(error);
            }
            let buffer = self.cursor.borrow_mut().buffer.take();
            match self.send(atomic, framebuffer, overlays, in_fence, first_frame, false) {
                Ok(shown) => {
                    eprintln!(
                        "The display rejected the mouse cursor on its cursor plane, so the window draws it: {error}"
                    );
                    self.cursor.borrow_mut().rejected = true;
                    Ok(shown)
                }
                Err(_) => {
                    self.cursor.borrow_mut().buffer = buffer;
                    Err(error)
                }
            }
        })?;
        *self.shown_overlays.borrow_mut() = shown;
        *self.last_frame.borrow_mut() =
            Some(LastFrame { framebuffer, overlays: overlays.to_vec() });
        let mut cursor = self.cursor.borrow_mut();
        let shown = cursor.visible(self.size()).map(|(buffer, _)| buffer.clone());
        let [newer, _] = std::mem::take(&mut cursor.shown);
        cursor.shown = [shown, newer];
        cursor.committed = true;
        Ok(())
    }

    /// Whether the driver takes a frame with `framebuffer` on the primary plane and `overlays`
    /// on theirs, checked with a `TEST_ONLY` commit.
    #[cfg(gbm_dmabuf)]
    fn takes(
        &self,
        atomic: &AtomicOutput,
        framebuffer: drm::control::framebuffer::Handle,
        overlays: &[OverlayFrame],
    ) -> bool {
        let first_frame =
            matches!(*self.page_flip_state.borrow(), PageFlipState::NoFrameBufferPosted);
        self.send(atomic, framebuffer, overlays, None, first_frame, true).is_ok()
    }

    /// Sends the atomic commit for a frame, which sets the mode for the `first_frame`,
    /// and returns the overlay planes it shows.
    fn send(
        &self,
        atomic: &AtomicOutput,
        framebuffer: drm::control::framebuffer::Handle,
        overlays: &[OverlayFrame],
        in_fence: Option<&OwnedFd>,
        first_frame: bool,
        test_only: bool,
    ) -> std::io::Result<Vec<drm::control::plane::Handle>> {
        use drm::control::AtomicCommitFlags;
        let (request, shown, mode) =
            self.request(atomic, framebuffer, overlays, in_fence, first_frame)?;
        let mut flags = if first_frame {
            AtomicCommitFlags::ALLOW_MODESET
        } else {
            AtomicCommitFlags::NONBLOCK | AtomicCommitFlags::PAGE_FLIP_EVENT
        };
        if test_only {
            flags = (flags & AtomicCommitFlags::ALLOW_MODESET) | AtomicCommitFlags::TEST_ONLY;
        }
        let result = self.drm_device.atomic_commit(flags, request);
        // The CRTC keeps its own reference to the mode.
        if let Some(mode) = mode {
            let _ = self.drm_device.destroy_property_blob(mode);
        }
        result.map(|()| shown)
    }

    /// The request for a frame, the overlay planes it shows, and on the first frame,
    /// the mode blob it refers to, which the caller destroys after the commit.
    #[allow(clippy::type_complexity)]
    fn request(
        &self,
        atomic: &AtomicOutput,
        framebuffer: drm::control::framebuffer::Handle,
        overlays: &[OverlayFrame],
        in_fence: Option<&OwnedFd>,
        first_frame: bool,
    ) -> std::io::Result<(
        drm::control::atomic::AtomicModeReq,
        Vec<drm::control::plane::Handle>,
        Option<u64>,
    )> {
        use drm::control::property::Value;
        use std::os::fd::AsRawFd;

        let size = self.size();
        let full_screen = Rect { x: 0, y: 0, width: size.0, height: size.1 };
        let mut request = drm::control::atomic::AtomicModeReq::new();
        atomic.primary_plane.show(&mut request, self.crtc, framebuffer, full_screen, (0, 0));

        let mut fenced_planes = vec![&atomic.primary_plane];
        let mut shown = Vec::new();
        for overlay in overlays {
            let plane = atomic
                .overlay_planes
                .iter()
                .find(|plane| plane.handle() == overlay.plane)
                .ok_or_else(|| std::io::Error::other("not an overlay plane of the CRTC"))?;
            if let Some((mut source, destination)) = crop(overlay.position, overlay.size, size) {
                source.x += overlay.offset.0;
                source.y += overlay.offset.1;
                plane.properties.show(
                    &mut request,
                    self.crtc,
                    overlay.framebuffer,
                    source,
                    (destination.x as i32, destination.y as i32),
                );
                match plane.properties.alpha {
                    // Also when opaque, since the plane keeps the last value it got.
                    Some(property) => request.add_property(
                        overlay.plane,
                        property,
                        Value::UnsignedRange(overlay.alpha.into()),
                    ),
                    None if overlay.alpha < u16::MAX => {
                        return Err(std::io::Error::other("the overlay plane can't fade"));
                    }
                    None => {}
                }
                fenced_planes.push(&plane.properties);
                shown.push(overlay.plane);
            }
        }
        for plane in &atomic.overlay_planes {
            let was_shown = first_frame || self.shown_overlays.borrow().contains(&plane.handle());
            if was_shown && !shown.contains(&plane.handle()) {
                plane.properties.hide(&mut request);
            }
        }

        if let Some(plane) = &atomic.cursor_plane {
            let cursor = self.cursor.borrow();
            match cursor.visible(size) {
                // The whole buffer, also past the CRTC's edges: drivers clip cursors themselves,
                // and some take no source rectangle other than the whole buffer.
                Some((buffer, position)) => {
                    let (width, height) = buffer.size;
                    let source = Rect { x: 0, y: 0, width, height };
                    plane.show(&mut request, self.crtc, buffer.framebuffer, source, position);
                }
                None if first_frame || cursor.shown[0].is_some() => plane.hide(&mut request),
                None => {}
            }
        }

        if let Some(fence) = in_fence {
            for plane in fenced_planes {
                // The kernel takes its own reference to the fence.
                if let Some(property) = plane.in_fence {
                    request.add_property(
                        plane.plane,
                        property,
                        Value::SignedRange(fence.as_raw_fd().into()),
                    );
                }
            }
        }

        if !first_frame {
            return Ok((request, shown, None));
        }
        for plane in &atomic.other_planes {
            plane.hide(&mut request);
        }
        request.add_property(
            self.connector.handle(),
            atomic.connector_crtc,
            Value::CRTC(Some(self.crtc)),
        );
        request.add_property(self.crtc, atomic.crtc_active, Value::Boolean(true));
        let mode = self.drm_device.create_property_blob(&self.mode)?;
        request.add_property(self.crtc, atomic.crtc_mode, mode);
        let Value::Blob(mode) = mode else { unreachable!("create_property_blob makes a blob") };
        Ok((request, shown, Some(mode)))
    }

    /// The largest cursor image the cursor plane shows, in pixels,
    /// or `None` where the CRTC has no cursor plane that takes ARGB8888, or no atomic commits.
    pub fn cursor_size(&self) -> Option<(u32, u32)> {
        self.atomic_output()
            .and_then(|atomic| atomic.cursor_plane.as_ref().map(|_| atomic.cursor_size))
    }

    /// Shows `image` on the cursor plane from the next commit on, or nothing with `None`.
    /// Returns `false`, and shows nothing, where the display doesn't take the image.
    /// That's where it's larger than [`Self::cursor_size`],
    /// or a `TEST_ONLY` commit with the last frame fails.
    /// Before the first frame, that frame's commit tests the image instead.
    /// Once the display rejected the cursor, it takes no image.
    pub fn set_cursor_image(&self, image: Option<(&[u32], (u32, u32))>) -> bool {
        if image.is_some() && self.cursor_rejected() {
            self.hide_cursor();
            return false;
        }
        let buffer = match image {
            Some((pixels, size)) => match self.cursor_buffer(pixels, size) {
                Some(buffer) => Some(Rc::new(buffer)),
                None => {
                    self.hide_cursor();
                    return false;
                }
            },
            None => None,
        };
        let shows = buffer.is_some();
        let position = {
            let mut cursor = self.cursor.borrow_mut();
            cursor.buffer = buffer;
            cursor.committed = false;
            // Test where any part of the image falls on the CRTC.
            cursor.position.replace((0, 0))
        };
        let takes = !shows
            || match (self.atomic_output(), self.last_frame.borrow().as_ref()) {
                (Some(atomic), Some(last)) => {
                    self.send(&atomic, last.framebuffer, &last.overlays, None, false, true).is_ok()
                }
                (Some(_), None) => true,
                (None, _) => false,
            };
        self.cursor.borrow_mut().position = position;
        if !takes {
            self.hide_cursor();
        }
        takes
    }

    /// Whether the display rejected a frame with the cursor.
    pub fn cursor_rejected(&self) -> bool {
        self.cursor.borrow().rejected
    }

    fn hide_cursor(&self) {
        let mut cursor = self.cursor.borrow_mut();
        cursor.buffer = None;
        cursor.committed = false;
    }

    /// A buffer of [`Self::cursor_size`] with `pixels` of `size` in its top-left corner.
    fn cursor_buffer(&self, pixels: &[u32], size: (u32, u32)) -> Option<CursorBuffer> {
        let buffer_size = self.cursor_size()?;
        if size.0 > buffer_size.0 || size.1 > buffer_size.1 {
            return None;
        }
        let mut buffer = self
            .drm_device
            .create_dumb_buffer(buffer_size, drm::buffer::DrmFourcc::Argb8888, 32)
            .ok()?;
        let pitch = buffer.pitch() as usize;
        let written = self.drm_device.map_dumb_buffer(&mut buffer).map(|mut mapping| {
            mapping.fill(0);
            for (row, line) in pixels.chunks_exact(size.0 as usize).enumerate() {
                let start = row * pitch;
                let bytes = line.iter().flat_map(|pixel| pixel.to_le_bytes());
                for (target, byte) in mapping[start..start + line.len() * 4].iter_mut().zip(bytes) {
                    *target = byte;
                }
            }
        });
        let framebuffer = written.and_then(|()| self.drm_device.add_framebuffer(&buffer, 32, 32));
        match framebuffer {
            Ok(framebuffer) => Some(CursorBuffer {
                device: self.drm_device.clone(),
                buffer: Some(buffer),
                framebuffer,
                size: buffer_size,
            }),
            Err(_) => {
                self.drm_device.destroy_dumb_buffer(buffer).ok();
                None
            }
        }
    }

    /// Moves the top-left corner of the cursor image to `position` on the CRTC,
    /// or hides it with `None`.
    /// The next commit shows the change.
    pub fn set_cursor_position(&self, position: Option<(i32, i32)>) {
        let mut cursor = self.cursor.borrow_mut();
        if cursor.position != position {
            cursor.position = position;
            cursor.committed = false;
        }
    }

    /// Shows the last frame again where the cursor changed since it was posted.
    /// Waits for the last flip to land first.
    /// Logs a failure, and leaves the change to the next frame.
    /// The caller must keep the last frame's buffers alive, as for any other frame.
    pub fn present_cursor(&self) {
        if self.cursor.borrow().committed {
            return;
        }
        let Some(last) = self.last_frame.borrow().clone() else { return };
        self.wait_for_page_flip();
        if let Err(e) = self.post(last.framebuffer, &last.overlays, None) {
            eprintln!("Error moving the mouse cursor: {e}");
            self.cursor.borrow_mut().committed = true;
        }
    }

    /// The overlay planes that can show on the CRTC, bottom to top.
    /// Empty where the driver takes no atomic commits.
    #[cfg(gbm_dmabuf)]
    pub fn overlay_planes(&self) -> Vec<OverlayPlaneInfo> {
        self.atomic_output().map_or_else(Vec::new, |atomic| {
            atomic.overlay_planes.iter().map(|plane| plane.info.clone()).collect()
        })
    }

    /// How many of `overlays`, counted from the first, the driver takes in a frame with
    /// `framebuffer` on the primary plane.
    /// Put the overlays that matter most first.
    #[cfg(gbm_dmabuf)]
    pub fn overlays_taken(
        &self,
        framebuffer: drm::control::framebuffer::Handle,
        overlays: &[OverlayFrame],
    ) -> usize {
        let Some(atomic) = self.atomic_output() else { return 0 };
        (0..=overlays.len())
            .rev()
            .find(|&count| count == 0 || self.takes(&atomic, framebuffer, &overlays[..count]))
            .unwrap_or(0)
    }

    /// Posts `framebuffer` on the primary plane and `overlays` on theirs,
    /// without taking ownership of their buffers.
    /// The caller must keep the buffers alive at least until the flip completes.
    /// Overlays need atomic commits, see [`Self::overlay_planes`].
    #[cfg(gbm_dmabuf)]
    pub fn present_frame(
        &self,
        framebuffer: drm::control::framebuffer::Handle,
        overlays: &[OverlayFrame],
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        self.post(framebuffer, overlays, None)
    }

    /// The type of `plane`.
    fn plane_type(&self, plane: drm::control::plane::Handle) -> Option<drm::control::PlaneType> {
        use drm::control::PlaneType;
        let value = self.property_value(plane, "type")?;
        [PlaneType::Overlay, PlaneType::Primary, PlaneType::Cursor]
            .into_iter()
            .find(|plane_type| *plane_type as u32 as u64 == value)
    }

    /// The current value of the property `name` of the DRM object `handle`.
    fn property_value(&self, handle: impl drm::control::ResourceHandle, name: &str) -> Option<u64> {
        let values = self.drm_device.get_properties(handle).ok()?;
        let property = values.as_hashmap(&self.drm_device).ok()?.get(name)?.handle();
        values.iter().find(|(handle, _)| **handle == property).map(|(_, value)| *value)
    }

    fn post(
        &self,
        framebuffer_handle: drm::control::framebuffer::Handle,
        overlays: &[OverlayFrame],
        buffer_to_keep_alive: Option<Box<dyn Buffer>>,
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        let first_frame =
            matches!(*self.page_flip_state.borrow(), PageFlipState::NoFrameBufferPosted);
        if let Some(atomic) = self.atomic_output() {
            match self.commit(&atomic, framebuffer_handle, overlays, None, first_frame) {
                Ok(()) => {
                    *self.page_flip_state.borrow_mut() = if first_frame {
                        PageFlipState::InitialBufferPosted
                    } else {
                        PageFlipState::WaitingForPageFlip {
                            _buffer_to_keep_alive_until_flip: buffer_to_keep_alive,
                        }
                    };
                    return Ok(());
                }
                Err(e) if first_frame && overlays.is_empty() => {
                    eprintln!(
                        "Error setting the display mode with an atomic commit, falling back to legacy modesetting: {e}"
                    );
                    self.atomic.replace(Atomic::Unsupported);
                    let _ =
                        self.drm_device.set_client_capability(drm::ClientCapability::Atomic, false);
                }
                Err(e) => return Err(format!("Error presenting framebuffer on screen: {e}").into()),
            }
        }

        if !overlays.is_empty() {
            return Err("Overlay planes need atomic commits".into());
        }
        if !first_frame {
            self.drm_device
                .page_flip(self.crtc, framebuffer_handle, drm::control::PageFlipFlags::EVENT, None)
                .map_err(|e| format!("Error presenting framebuffer on screen: {e}"))?;

            *self.page_flip_state.borrow_mut() = PageFlipState::WaitingForPageFlip {
                _buffer_to_keep_alive_until_flip: buffer_to_keep_alive,
            };
        } else {
            self.drm_device
                .set_crtc(
                    self.crtc,
                    Some(framebuffer_handle),
                    (0, 0),
                    &[self.connector.handle()],
                    Some(self.mode),
                )
                .map_err(|e| format!("Error presenting framebuffer on screen: {e}"))?;
            *self.page_flip_state.borrow_mut() = PageFlipState::InitialBufferPosted;
        }

        Ok(())
    }

    pub fn wait_for_page_flip(&self) {
        if matches!(
            *self.page_flip_state.borrow(),
            PageFlipState::NoFrameBufferPosted
                | PageFlipState::InitialBufferPosted
                | PageFlipState::ReadyForNextBuffer
        ) {
            return;
        }

        loop {
            let Ok(mut event_it) = self.drm_device.receive_events() else {
                return;
            };

            if event_it.any(|event| matches!(event, drm::control::Event::PageFlip(..)))
                && let PageFlipState::WaitingForPageFlip { .. } =
                    self.page_flip_state.replace(PageFlipState::ReadyForNextBuffer)
            {
                return;
            }
        }
    }

    /// The pixel formats of the CRTC's primary plane, which shows the frames posted with `present`.
    pub fn get_supported_formats(&self) -> Result<Vec<drm::buffer::DrmFourcc>, PlatformError> {
        let formats: Vec<_> = self
            .primary_plane()
            .map(|plane| {
                plane
                    .formats()
                    .iter()
                    .filter_map(|&format| drm::buffer::DrmFourcc::try_from(format).ok())
                    .collect()
            })
            .unwrap_or_default();

        if formats.is_empty() {
            eprintln!(
                "No formats found for the primary plane of CRTC {:?}. Falling back to XRGB8888 format",
                self.crtc
            );
            Ok(vec![drm::buffer::DrmFourcc::Xrgb8888])
        } else {
            Ok(formats)
        }
    }

    /// The primary plane the CRTC shows, or else a free one it can show.
    fn primary_plane(&self) -> Option<drm::control::plane::Info> {
        let _ = self.drm_device.set_client_capability(drm::ClientCapability::UniversalPlanes, true);
        let resources = self.drm_device.resource_handles().ok()?;
        let primary_planes: Vec<_> = self
            .drm_device
            .plane_handles()
            .ok()?
            .into_iter()
            .filter_map(|handle| self.drm_device.get_plane(handle).ok())
            .filter(|plane| resources.filter_crtcs(plane.possible_crtcs()).contains(&self.crtc))
            .filter(|plane| {
                self.plane_type(plane.handle()) == Some(drm::control::PlaneType::Primary)
            })
            .collect();
        // A primary plane may list several CRTCs as possible, but each CRTC shows one.
        primary_planes
            .iter()
            .find(|plane| plane.crtc() == Some(self.crtc))
            .or_else(|| primary_planes.iter().find(|plane| plane.crtc().is_none()))
            .cloned()
    }

    /// Whether the display takes framebuffers that name a DRM format modifier.
    /// A KMS driver without `DRM_CAP_ADDFB2_MODIFIERS`, such as i.MX8M Plus's LCDIF or virtio-gpu,
    /// rejects them, and scans out buffers in their implicit layout only, which is linear on the LCDIF.
    #[cfg(any(feature = "renderer-skia-opengl", feature = "renderer-femtovg", gbm_dmabuf))]
    pub fn takes_modifiers(&self) -> bool {
        self.drm_device
            .get_driver_capability(drm::DriverCapability::AddFB2Modifiers)
            .is_ok_and(|value| value != 0)
    }

    #[cfg(feature = "gbm")]
    pub fn create_gbm_device(&self) -> Result<gbm::Device<SharedFd>, PlatformError> {
        #[cfg(all(feature = "dlopen", not(test)))]
        crate::dlopen::gbm::load()?;

        gbm::Device::new(self.drm_device.clone())
            .map_err(|e| format!("Error creating gbm device: {e}").into())
    }

    pub fn size(&self) -> (u32, u32) {
        let (width, height) = self.mode.size();
        (width as u32, height as u32)
    }

    /// Returns the refresh rate in millihertz, see [`refresh_rate_millihertz`].
    #[cfg(wgpu_surface)]
    pub fn refresh_rate_millihertz(&self) -> u32 {
        refresh_rate_millihertz(&self.mode)
    }

    #[cfg(wgpu_30_surface_target)]
    /// Creates a wgpu-30 DRM surface target from this output.
    pub fn wgpu_30_surface_target(
        &self,
    ) -> Result<
        (i_slint_core::graphics::wgpu_30::SurfaceTarget, i_slint_core::api::PhysicalSize),
        PlatformError,
    > {
        use i_slint_core::graphics::wgpu_30::wgpu;
        use std::os::fd::AsRawFd;
        let plane = self.find_compatible_plane()?;
        let (width, height) = self.size();
        let target =
            i_slint_core::graphics::wgpu_30::SurfaceTarget::Drm(wgpu::SurfaceTargetUnsafe::Drm {
                fd: self.drm_device.as_fd().as_raw_fd(),
                plane: plane.handle().into(),
                connector_id: self.connector.handle().into(),
                width,
                height,
                refresh_rate: self.refresh_rate_millihertz(),
            });
        Ok((target, i_slint_core::api::PhysicalSize::new(width, height)))
    }

    #[cfg(wgpu_31_surface_target)]
    /// Creates a wgpu-31 DRM surface target from this output.
    pub fn wgpu_31_surface_target(
        &self,
    ) -> Result<
        (i_slint_core::graphics::wgpu_31::SurfaceTarget, i_slint_core::api::PhysicalSize),
        PlatformError,
    > {
        use i_slint_core::graphics::wgpu_31::wgpu;
        use std::os::fd::AsRawFd;
        let plane = self.find_compatible_plane()?;
        let (width, height) = self.size();
        let target =
            i_slint_core::graphics::wgpu_31::SurfaceTarget::Drm(wgpu::SurfaceTargetUnsafe::Drm {
                fd: self.drm_device.as_fd().as_raw_fd(),
                plane: plane.handle().into(),
                connector_id: self.connector.handle().into(),
                width,
                height,
                refresh_rate: self.refresh_rate_millihertz(),
            });
        Ok((target, i_slint_core::api::PhysicalSize::new(width, height)))
    }

    // Iterate through all planes and collect formats from compatible ones
    #[cfg(wgpu_surface)]
    pub fn find_compatible_plane(&self) -> Result<drm::control::plane::Info, PlatformError> {
        let _ = self.drm_device.set_client_capability(drm::ClientCapability::UniversalPlanes, true);
        let plane_handles = self
            .drm_device
            .plane_handles()
            .map_err(|e| format!("Error obtaining drm plane handles: {e}"))?
            .into_iter()
            .filter(|plane_handle| {
                let Ok(plane_info) = self.drm_device.get_plane(*plane_handle) else {
                    return false;
                };
                self.drm_device
                    .resource_handles()
                    .unwrap()
                    .filter_crtcs(plane_info.possible_crtcs())
                    .contains(&self.crtc)
            });

        for plane_handle in plane_handles {
            if let Ok(plane) = self.drm_device.get_plane(plane_handle) {
                return Ok(plane);
            }
        }

        Err(PlatformError::Other("Could not find plane matching crtc".into()))
    }
}

/// Returns `mode`'s refresh rate in millihertz, computed from its pixel clock
/// and timing parameters. This matches the precision used by Vulkan's
/// VkDisplayModeParametersKHR::refreshRate.
fn refresh_rate_millihertz(mode: &drm::control::Mode) -> u32 {
    let clock = mode.clock() as u64; // in kHz
    let (_, _, htotal) = mode.hsync();
    let (_, _, vtotal) = mode.vsync();
    let htotal = htotal as u64;
    let vtotal = vtotal as u64;
    if htotal == 0 || vtotal == 0 {
        // Fallback to rounded vrefresh * 1000
        return mode.vrefresh() * 1000;
    }
    // clock is in kHz, so clock * 1_000_000 gives us millihertz * htotal * vtotal
    ((clock * 1_000_000 + (htotal * vtotal) / 2) / (htotal * vtotal)) as u32
}

/// Weston chooses in the same order.
fn select_default_mode(
    modes: &[drm::control::Mode],
    current_mode: Option<drm::control::Mode>,
) -> Option<drm::control::Mode> {
    let largest_and_fastest = |mode: &&drm::control::Mode| {
        (mode.size().0 as u32 * mode.size().1 as u32, refresh_rate_millihertz(mode))
    };
    modes
        .iter()
        .filter(|mode| mode.mode_type().contains(drm::control::ModeTypeFlags::PREFERRED))
        .max_by_key(largest_and_fastest)
        .or(current_mode.as_ref())
        // Displays often list their native size several times, down to the
        // 24 Hz of film, and don't always mark one of them as preferred.
        .or_else(|| modes.iter().max_by_key(largest_and_fastest))
        .copied()
}

fn select_requested_mode(
    modes: &[drm::control::Mode],
    mode_str: &str,
) -> Result<drm::control::Mode, String> {
    if let Ok(mode_index) = mode_str.parse::<usize>() {
        return modes
            .get(mode_index)
            .copied()
            .map_or_else(|| Err(format!("Mode index is out of bounds: {mode_index}")), Ok);
    }

    let (size, refresh_rate) = match mode_str.split_once('@') {
        Some((size, refresh_rate)) => (
            size,
            Some(refresh_rate.parse::<u32>().map_err(|_| {
                format!("Invalid refresh rate in SLINT_DRM_MODE value '{mode_str}'")
            })?),
        ),
        None => (mode_str, None),
    };
    let (width, height) = size.split_once('x').ok_or_else(|| {
        format!(
            "Invalid SLINT_DRM_MODE value '{mode_str}': expected a mode index, WIDTHxHEIGHT, WIDTHxHEIGHT@HZ, or 'list'"
        )
    })?;
    let requested_size = (
        width
            .parse::<u16>()
            .map_err(|_| format!("Invalid width in SLINT_DRM_MODE value '{mode_str}'"))?,
        height
            .parse::<u16>()
            .map_err(|_| format!("Invalid height in SLINT_DRM_MODE value '{mode_str}'"))?,
    );

    modes
        .iter()
        .filter(|mode| {
            mode.size() == requested_size
                && refresh_rate.is_none_or(|refresh_rate| mode.vrefresh() == refresh_rate)
        })
        .max_by_key(|mode| {
            (
                mode.mode_type().contains(drm::control::ModeTypeFlags::PREFERRED),
                refresh_rate_millihertz(mode),
            )
        })
        .cloned()
        .ok_or_else(|| {
            let (width, height) = requested_size;
            match refresh_rate {
                Some(refresh_rate) => {
                    format!("Requested DRM mode {width}x{height}@{refresh_rate} is not available")
                }
                None => format!("Requested DRM mode {width}x{height} is not available"),
            }
        })
}

impl crate::fullscreenwindowadapter::CursorPlane for DrmOutput {
    fn set_image(&self, image: Option<(&[u32], (u32, u32))>) -> bool {
        self.set_cursor_image(image)
    }

    fn set_position(&self, position: Option<(i32, i32)>) {
        self.set_cursor_position(position);
    }

    fn rejected(&self) -> bool {
        self.cursor_rejected()
    }

    fn present(&self) {
        self.present_cursor();
    }
}

#[cfg(test)]
mod mode_tests;

#[cfg(test)]
mod tests {
    use super::{Rect, crop};

    const CRTC: (u32, u32) = (1024, 768);

    #[test]
    fn a_buffer_inside_the_crtc_shows_whole() {
        let whole = Rect { x: 0, y: 0, width: 200, height: 100 };
        assert_eq!(
            crop((10, 20), (200, 100), CRTC),
            Some((whole, Rect { x: 10, y: 20, width: 200, height: 100 }))
        );
    }

    #[test]
    fn a_buffer_past_the_top_left_corner_loses_its_top_left() {
        assert_eq!(
            crop((-50, -30), (200, 100), CRTC),
            Some((
                Rect { x: 50, y: 30, width: 150, height: 70 },
                Rect { x: 0, y: 0, width: 150, height: 70 }
            ))
        );
    }

    #[test]
    fn a_buffer_past_the_bottom_right_corner_loses_its_bottom_right() {
        assert_eq!(
            crop((1000, 700), (200, 100), CRTC),
            Some((
                Rect { x: 0, y: 0, width: 24, height: 68 },
                Rect { x: 1000, y: 700, width: 24, height: 68 }
            ))
        );
    }

    #[test]
    fn a_buffer_larger_than_the_crtc_shows_its_middle() {
        assert_eq!(
            crop((-10, -10), (2000, 2000), CRTC),
            Some((
                Rect { x: 10, y: 10, width: 1024, height: 768 },
                Rect { x: 0, y: 0, width: 1024, height: 768 }
            ))
        );
    }

    #[test]
    fn a_buffer_off_the_crtc_shows_nothing() {
        assert_eq!(crop((-200, 0), (200, 100), CRTC), None);
        assert_eq!(crop((1024, 0), (200, 100), CRTC), None);
        assert_eq!(crop((0, 768), (200, 100), CRTC), None);
        assert_eq!(crop((i32::MIN, i32::MIN), (u32::MAX, 100), CRTC), None);
    }
}
