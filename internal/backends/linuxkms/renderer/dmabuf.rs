// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

//! The wgpu device behind the renderers that scan out a dma-buf.
//!
//! Every such renderer needs the same thing: a Vulkan device that can import a dma-buf
//! and release it to the display controller, opened to an application's configuration
//! where one was given.
//! See [`crate::display::gbmdmabufdisplay`] for the buffers that device renders into.
//! [`DmabufScanout`] runs the frame loop of the Skia renderers on top.

// cSpell: ignore dmabuf dmabufs lavapipe

use i_slint_core::graphics::RequestedGraphicsAPI;
use i_slint_core::platform::PlatformError;
use wgpu_31 as wgpu;

#[cfg(skia_wgpu_31)]
use crate::display::{gbmdmabufdisplay::GbmDmabufDisplay, scanout_barriers::ScanoutBarriers};
#[cfg(skia_wgpu_31)]
use i_slint_core::{api::PhysicalSize as PhysicalWindowSize, renderer::DrawOutcome};

/// Whether to take the dma-buf path without trying the wgpu DRM surface target first:
/// where `SLINT_KMS_WGPU_DMABUF` asks for it, or the surface target can't work.
pub fn prefer_dmabuf() -> bool {
    std::env::var_os("SLINT_KMS_WGPU_DMABUF").is_some() || !acquire_drm_display_available()
}

/// Whether the Vulkan loader offers the instance extension the wgpu DRM surface target needs.
/// Asking the loader avoids creating a Vulkan instance just for this.
///
/// A true here doesn't guarantee the surface target works: `vkAcquireDrmDisplayEXT`
/// can still fail for the specific DRM device, which is why the callers also fall
/// back on an error from surface creation.
fn acquire_drm_display_available() -> bool {
    // Safety: the loader is only asked for its extensions, and unloaded at the end of
    // this scope.
    unsafe {
        let Ok(entry) = ash::Entry::load() else { return false };
        entry.enumerate_instance_extension_properties(None).is_ok_and(|extensions| {
            extensions
                .iter()
                .any(|e| e.extension_name_as_c_str() == Ok(c"VK_EXT_acquire_drm_display"))
        })
    }
}

fn instance_descriptor() -> wgpu::InstanceDescriptor {
    wgpu::InstanceDescriptor {
        // Scanning out a dma-buf is a Vulkan-only path: the import needs
        // VK_EXT_external_memory_dma_buf. A `WGPUSettings::backends` asking for
        // anything else can't be honored here, and the other instance-level
        // settings and the power preference don't reach this path either; only
        // the device half of the configuration applies. Validation still follows
        // the usual environment variables through `InstanceFlags`.
        backends: wgpu::Backends::VULKAN,
        ..wgpu::InstanceDescriptor::new_without_display_handle_from_env()
    }
}

/// Requests an adapter of `instance`, as `WGPU_ADAPTER_NAME` or `WGPU_POWER_PREF` picks it.
fn request_adapter(instance: &wgpu::Instance) -> Result<wgpu::Adapter, wgpu::RequestAdapterError> {
    i_slint_core::graphics::wgpu_31::poll_once(wgpu::util::initialize_adapter_from_env_or_default(
        instance, None,
    ))
    .expect("internal error: wgpu setup is not expected to be async")
}

/// Blocks until everything submitted to the device's queue has executed.
///
/// `wgpu::Device::poll` only waits for wgpu's own submissions.
/// Skia draws through the raw queue and submits last, and so do the scanout barriers,
/// so a frame could reach the display before the GPU finished it.
/// Waiting on the queue itself covers every submitter.
pub fn wait_for_gpu(device: &wgpu::Device) -> Result<(), PlatformError> {
    // Safety: the queue is only waited on. Nothing else submits to it concurrently;
    // rendering is single-threaded.
    unsafe {
        let hal_device = vulkan_device(device)?;
        hal_device.raw_device().queue_wait_idle(hal_device.raw_queue())
    }
    .map_err(|e| format!("Error waiting for the GPU to finish the frame: {e}").into())
}

/// The Vulkan device behind `device`, for the Vulkan calls wgpu doesn't offer.
///
/// # Safety
/// The returned guard hands out raw Vulkan handles; see `wgpu::Device::as_hal`.
pub(crate) unsafe fn vulkan_device(
    device: &wgpu::Device,
) -> Result<impl std::ops::Deref<Target = wgpu::hal::vulkan::Device> + '_, PlatformError> {
    unsafe { device.as_hal::<wgpu::hal::api::Vulkan>() }
        .ok_or_else(|| PlatformError::from("The wgpu device is not a Vulkan device"))
}

/// The extension whose `VK_QUEUE_FAMILY_FOREIGN_EXT` names a consumer outside
/// Vulkan, which is what the display controller reading the dma-buf is. wgpu
/// doesn't ask for it on its own, so this path adds it to the device.
const QUEUE_FAMILY_FOREIGN: &std::ffi::CStr = c"VK_EXT_queue_family_foreign";

/// The extension that exports a semaphore as a sync file, see `ScanoutBarriers::release`.
/// KMS waits for the sync file before it flips the frame.
/// wgpu doesn't ask for it on its own either.
pub const EXTERNAL_SEMAPHORE_FD: &std::ffi::CStr = c"VK_KHR_external_semaphore_fd";

/// The extensions that import a dma-buf as a linear image, see `LinearImport`.
pub(crate) const LINEAR_DMABUF_IMPORT: [&std::ffi::CStr; 2] =
    [ash::khr::external_memory_fd::NAME, ash::ext::external_memory_dma_buf::NAME];

/// Creates the Vulkan-backed wgpu device the dma-buf renderers draw with.
pub fn init_wgpu(
    requested_graphics_api: Option<&RequestedGraphicsAPI>,
) -> Result<(wgpu::Instance, wgpu::Adapter, wgpu::Device, wgpu::Queue), PlatformError> {
    let instance = wgpu::Instance::new(instance_descriptor());

    let adapter = request_adapter(&instance)
        .map_err(|e| format!("Error finding a Vulkan adapter for dma-buf rendering: {e}"))?;
    // A software Vulkan driver such as lavapipe is installed alongside GPUs whose only
    // driver is OpenGL. Rendering through it would be slower than the OpenGL and
    // software renderers that come next.
    let info = adapter.get_info();
    if info.device_type == wgpu::DeviceType::Cpu && std::env::var_os("SLINT_WGPU_CPU").is_none() {
        return Err(PlatformError::Other(format!(
            "The Vulkan adapter for dma-buf rendering, {}, renders on the CPU. \
             Set SLINT_WGPU_CPU to use it anyway",
            info.name
        )));
    }

    // The features and limits an application asked for, or everything the adapter
    // offers when it asked for nothing. i-slint-core reads them from the WGPU
    // configuration, whose type only exists with its `unstable-wgpu-31`, which
    // `renderer-femtovg-wgpu` doesn't enable by itself.
    let mut descriptor = i_slint_core::graphics::wgpu_31::surfaceless_device_descriptor(
        requested_graphics_api,
        &adapter,
    )?;
    if descriptor.label.is_none() {
        descriptor.label = Some("Slint linuxkms dma-buf device");
    }

    if !imports_linear_dmabufs(&adapter, descriptor.required_features) {
        let display_access = if acquire_drm_display_available() {
            ""
        } else {
            ", and VK_EXT_acquire_drm_display, which direct display access needs"
        };
        return Err(PlatformError::Other(format!(
            "The Vulkan driver lacks VK_KHR_external_memory_fd or \
             VK_EXT_external_memory_dma_buf, which rendering into a scanout buffer \
             needs{display_access}"
        )));
    }

    let (device, queue) = open_device(&adapter, &descriptor)
        .map_err(|e| format!("Error creating a Vulkan device for dma-buf rendering: {e}"))?;

    Ok((instance, adapter, device, queue))
}

fn imports_linear_dmabufs(adapter: &wgpu::Adapter, features: wgpu::Features) -> bool {
    // Safety: the hal adapter is only queried, within this scope.
    unsafe { adapter.as_hal::<wgpu::hal::api::Vulkan>() }.is_some_and(|hal_adapter| {
        let enabled = hal_adapter.required_device_extensions(features);
        LINEAR_DMABUF_IMPORT.iter().all(|extension| enabled.contains(extension))
    })
}

/// Opens the device with [`QUEUE_FAMILY_FOREIGN`] and [`EXTERNAL_SEMAPHORE_FD`] where
/// that's possible, see [`open_device_with_extensions`], and the ordinary way elsewhere.
fn open_device(
    adapter: &wgpu::Adapter,
    descriptor: &wgpu::DeviceDescriptor<'_>,
) -> Result<(wgpu::Device, wgpu::Queue), wgpu::RequestDeviceError> {
    open_device_with_extensions(adapter, descriptor).unwrap_or_else(|| {
        i_slint_core::graphics::wgpu_31::poll_once(adapter.request_device(descriptor))
            .expect("internal error: wgpu setup is not expected to be async")
    })
}

/// Opens the device the way `request_device` would,
/// adding [`QUEUE_FAMILY_FOREIGN`] and [`EXTERNAL_SEMAPHORE_FD`] where the adapter supports them.
///
/// Returns `None` when neither can be added, or the adapter isn't a Vulkan adapter after all.
/// The caller then opens the device the ordinary way.
/// Without [`QUEUE_FAMILY_FOREIGN`], scanout buffers are released to `VK_QUEUE_FAMILY_EXTERNAL`.
/// Without [`EXTERNAL_SEMAPHORE_FD`], the backend waits for the GPU before posting a frame.
/// Also returns `None` for a descriptor the adapter can't meet,
/// since opening the device this way skips the checks `request_device` reports those with.
fn open_device_with_extensions(
    adapter: &wgpu::Adapter,
    descriptor: &wgpu::DeviceDescriptor<'_>,
) -> Option<Result<(wgpu::Device, wgpu::Queue), wgpu::RequestDeviceError>> {
    if !adapter.features().contains(descriptor.required_features)
        || descriptor.required_features.intersects(wgpu::Features::all_experimental_mask())
        || !descriptor.required_limits.check_limits(&adapter.limits())
    {
        return None;
    }
    // Safety: the hal adapter is only used to open a device, within this scope.
    let open_device = unsafe {
        let hal_adapter = adapter.as_hal::<wgpu::hal::api::Vulkan>()?;
        let capabilities = hal_adapter.physical_device_capabilities();
        let foreign =
            capabilities.supports_extension(QUEUE_FAMILY_FOREIGN).then_some(QUEUE_FAMILY_FOREIGN);
        let sync_files = (cfg!(skia_wgpu_31)
            && capabilities.supports_extension(EXTERNAL_SEMAPHORE_FD)
            && exports_sync_file_semaphores(&hal_adapter))
        .then_some(EXTERNAL_SEMAPHORE_FD);
        let open = |extensions: Vec<&'static std::ffi::CStr>| {
            hal_adapter
                .open_with_callback(
                    descriptor.required_features,
                    &descriptor.required_limits,
                    &descriptor.memory_hints,
                    Some(Box::new({
                        let extensions = extensions.clone();
                        move |args| args.extensions.extend(extensions)
                    })),
                )
                .inspect_err(|e| {
                    eprintln!("Error opening a Vulkan device with {extensions:?}: {e}")
                })
                .ok()
        };
        sync_files
            .and_then(|sync_files| open(foreign.into_iter().chain([sync_files]).collect()))
            .or_else(|| foreign.and_then(|foreign| open(vec![foreign])))
    }?;

    // Safety: `open_device` was just opened from this adapter with `descriptor`.
    Some(unsafe {
        adapter.create_device_from_hal::<wgpu::hal::api::Vulkan>(open_device, descriptor)
    })
}

/// The Vulkan version that both the instance and the physical device support.
///
/// # Safety
/// `physical_device` must belong to `instance`.
pub(crate) unsafe fn api_version(
    instance: &wgpu::hal::vulkan::InstanceShared,
    physical_device: ash::vk::PhysicalDevice,
) -> u32 {
    let device_api_version =
        unsafe { instance.raw_instance().get_physical_device_properties(physical_device) }
            .api_version;
    instance.instance_api_version().min(device_api_version)
}

/// Drivers can offer [`EXTERNAL_SEMAPHORE_FD`] for opaque file descriptors only.
/// Needs Vulkan 1.1, where external semaphores, the extension's prerequisite, are core.
///
/// # Safety
///
/// The instance behind `hal_adapter` must be alive.
unsafe fn exports_sync_file_semaphores(hal_adapter: &wgpu::hal::vulkan::Adapter) -> bool {
    let instance = hal_adapter.shared_instance();
    // Safety: the physical device belongs to the instance, which outlives this call.
    if unsafe { api_version(instance, hal_adapter.raw_physical_device()) }
        < ash::vk::API_VERSION_1_1
    {
        return false;
    }
    let info = ash::vk::PhysicalDeviceExternalSemaphoreInfo::default()
        .handle_type(ash::vk::ExternalSemaphoreHandleTypeFlags::SYNC_FD);
    let mut properties = ash::vk::ExternalSemaphoreProperties::default();
    // Safety: as above.
    unsafe {
        instance.raw_instance().get_physical_device_external_semaphore_properties(
            hal_adapter.raw_physical_device(),
            &info,
            &mut properties,
        );
    }
    properties
        .external_semaphore_features
        .contains(ash::vk::ExternalSemaphoreFeatureFlags::EXPORTABLE)
}

/// The queue family that a scanout buffer is released to, for the display controller.
///
/// `VK_QUEUE_FAMILY_FOREIGN_EXT` names a consumer outside Vulkan, which the display
/// controller is, but it needs [`QUEUE_FAMILY_FOREIGN`] enabled on the device.
/// Without it, `VK_QUEUE_FAMILY_EXTERNAL` is the closest core Vulkan offers.
pub fn scanout_queue_family_index(hal_device: &wgpu::hal::vulkan::Device) -> u32 {
    if hal_device.enabled_device_extensions().contains(&QUEUE_FAMILY_FOREIGN) {
        ash::vk::QUEUE_FAMILY_FOREIGN_EXT
    } else {
        ash::vk::QUEUE_FAMILY_EXTERNAL
    }
}

/// The scanout buffers [`GbmDmabufDisplay::present_after`] needs.
#[cfg(skia_wgpu_31)]
const SCANOUT_BUFFER_COUNT: usize = 4;

/// The frame loop of the renderers that draw with wgpu into the buffers of a
/// [`GbmDmabufDisplay`] and post them with [`GbmDmabufDisplay::present_after`].
#[cfg(skia_wgpu_31)]
pub struct DmabufScanout {
    /// Dropped first, waiting for the frames still on the GPU,
    /// which use the renderer's resources and draw into the display's buffers.
    barriers: ScanoutBarriers,
    /// The number of the frame each buffer holds, for the age that partial rendering needs.
    /// `None` until a frame got through its release, which keeping the contents requires.
    held_frames: [std::cell::Cell<Option<u64>>; SCANOUT_BUFFER_COUNT],
    /// The number of the next frame.
    next_frame: std::cell::Cell<u64>,
    display: GbmDmabufDisplay,
    device: wgpu::Device,
    queue: wgpu::Queue,
    size: PhysicalWindowSize,
}

#[cfg(skia_wgpu_31)]
impl DmabufScanout {
    /// With `try_sampled`, see [`GbmDmabufDisplay::new`].
    pub fn new(
        drm_output: crate::drmoutput::DrmOutput,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        try_sampled: bool,
    ) -> Result<Self, PlatformError> {
        let (width, height) = drm_output.size();
        let display = GbmDmabufDisplay::new(drm_output, device, SCANOUT_BUFFER_COUNT, try_sampled)?;
        let barriers = ScanoutBarriers::new(device, SCANOUT_BUFFER_COUNT)?;
        Ok(Self {
            barriers,
            held_frames: Default::default(),
            next_frame: std::cell::Cell::new(0),
            display,
            device: device.clone(),
            queue: queue.clone(),
            size: PhysicalWindowSize::new(width, height),
        })
    }

    /// The textures of the display's buffers, in the order of the index `draw` gets.
    pub fn textures(&self) -> impl Iterator<Item = &wgpu::Texture> {
        self.display.textures()
    }

    /// Draws a frame into the back buffer with `draw` and posts it.
    ///
    /// `draw` gets the buffer's index, its texture, and the age of its contents in frames.
    /// With `keep_contents`, the contents are those of the frame drawn `age` frames ago,
    /// where `age` isn't 0.
    /// Without, or with an age of 0, they're undefined and `draw` must redraw everything.
    pub fn render_and_present(
        &self,
        keep_contents: bool,
        draw: impl FnOnce(usize, &wgpu::Texture, u8) -> Result<(), PlatformError>,
    ) -> Result<DrawOutcome, PlatformError> {
        let (index, texture) = self.display.back_buffer();
        let frame = self.next_frame.get();
        self.next_frame.set(frame + 1);
        let held_frame = self.held_frames[index].take().filter(|_| keep_contents);
        let drawn = self
            .barriers
            .acquire(index, texture, held_frame.is_some())
            .and_then(|()| {
                let age = held_frame.map_or(0, |held| u8::try_from(frame - held).unwrap_or(0));
                draw(index, texture, age)
            })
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
                if let Err(wait_err) = self.barriers.wait_after_failure() {
                    return Err(format!("{err}. {wait_err}").into());
                }
                if let Err(e) = self.display.flush(&self.device) {
                    eprintln!("Error presenting the frame before a failed one: {e}");
                }
                return Err(err);
            }
        };

        // The renderer and the release submit to the queue directly, so an empty submission
        // is the first one known to wgpu that completes after the frame.
        let submit = || self.queue.submit([]);
        self.display
            .present_after(&self.device, submit, sync_file)
            .map_err(|e| format!("Error presenting dma-buf: {e}"))?;
        Ok(DrawOutcome::Success)
    }

    pub fn flush_pending_frame(&self) -> Result<(), PlatformError> {
        // See `ScanoutBarriers::wait_after_failure`.
        if self.barriers.has_stopped() {
            return Ok(());
        }
        self.display
            .flush(&self.device)
            .map_err(|e| format!("Error presenting dma-buf: {e}").into())
    }

    pub fn size(&self) -> PhysicalWindowSize {
        self.size
    }

    pub fn cursor_plane(&self) -> Option<&dyn crate::fullscreenwindowadapter::CursorPlane> {
        self.display.drm_output.cursor_size().map(|_| &self.display as _)
    }
}

/// The device the dma-buf renderers get, with the validation layers loaded where they
/// are installed, for tests of the raw Vulkan work around the scanout buffers.
#[cfg(test)]
pub(crate) mod validation {
    use wgpu_31 as wgpu;

    /// Keeps every error wgpu logs, which is how wgpu-hal surfaces the validation
    /// layers' findings.
    struct ErrorRecorder(std::sync::Mutex<Vec<String>>);

    static RECORDER: ErrorRecorder = ErrorRecorder(std::sync::Mutex::new(Vec::new()));

    impl log::Log for ErrorRecorder {
        fn enabled(&self, metadata: &log::Metadata) -> bool {
            metadata.level() <= log::Level::Warn
        }
        fn log(&self, record: &log::Record) {
            eprintln!("[{} {}] {}", record.level(), record.target(), record.args());
            if record.level() == log::Level::Error {
                self.0.lock().unwrap().push(record.args().to_string());
            }
        }
        fn flush(&self) {}
    }

    /// Opens a device like [`super::init_wgpu`], minus the dma-buf import feature,
    /// which the tests don't need and a software driver may not have.
    /// Returns `None`, and says so, where there's no Vulkan adapter to test against.
    pub fn device() -> Option<(wgpu::Device, wgpu::Queue)> {
        let _ = log::set_logger(&RECORDER).map(|()| log::set_max_level(log::LevelFilter::Warn));

        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::VULKAN,
            flags: wgpu::InstanceFlags::VALIDATION | wgpu::InstanceFlags::DEBUG,
            backend_options: wgpu::BackendOptions::default(),
            memory_budget_thresholds: wgpu::MemoryBudgetThresholds::default(),
            display: None,
        });
        let Ok(adapter) = super::request_adapter(&instance) else {
            eprintln!("No Vulkan adapter, so nothing to test against");
            return None;
        };
        eprintln!("Testing against {}", adapter.get_info().name);

        let descriptor =
            i_slint_core::graphics::wgpu_31::surfaceless_device_descriptor(None, &adapter)
                .expect("the default device descriptor");
        Some(super::open_device(&adapter, &descriptor).expect("creating the device"))
    }

    /// The errors wgpu logged so far, in any test.
    pub fn errors() -> Vec<String> {
        RECORDER.0.lock().unwrap().clone()
    }
}
