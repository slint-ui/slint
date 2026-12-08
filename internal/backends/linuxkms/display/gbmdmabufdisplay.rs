// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

//! Presentation for wgpu renderers on drivers without `VK_EXT_acquire_drm_display`.
//!
//! Vulkan never sees the display here.
//! GBM allocates a ring of scanout buffers, and wgpu imports each as a texture via dma-buf.
//! The frame reaches the screen with an atomic commit, as on the DRM dumb buffer and GBM paths,
//! with an in-fence where the display can wait for the GPU.
//! Drivers without atomic modesetting get a page flip instead.
//! The display's cursor plane shows the mouse cursor.
//!
//! See the presentation paths in `docs/development/window-backend-integration.md`
//! for how this fits the rest of the linuxkms backend.

// cSpell: ignore dmabuf etnaviv SCANOUT subresource

use std::cell::{Cell, RefCell};
#[cfg(skia_wgpu_31)]
use std::os::fd::OwnedFd;

use i_slint_core::platform::PlatformError;
use wgpu_31 as wgpu;

#[cfg(skia_wgpu_31)]
use crate::drmoutput::OverlayFrame;
use crate::drmoutput::{DrmOutput, OwnedFramebufferHandle, SharedFd};

/// The scanout formats.
/// `Xrgb8888` is the one format every DRM plane is required to support,
/// and its byte order matches wgpu's `Bgra8Unorm`, as does `Argb8888`'s.
const OPAQUE_FORMAT: gbm::Format = gbm::Format::Xrgb8888;
const ALPHA_FORMAT: gbm::Format = gbm::Format::Argb8888;
const WGPU_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Bgra8Unorm;
/// The same byte order again, for the modifier query, which goes through Vulkan directly.
/// Keep the three in step.
const VK_FORMAT: ash::vk::Format = ash::vk::Format::B8G8R8A8_UNORM;

/// The pixel format of a ring of scanout buffers.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ScanoutFormat {
    /// For the primary plane: the display ignores the alpha channel.
    Opaque,
    /// For overlay planes, which blend over the planes beneath them.
    WithAlpha,
}

impl ScanoutFormat {
    fn gbm_format(self) -> gbm::Format {
        match self {
            Self::Opaque => OPAQUE_FORMAT,
            Self::WithAlpha => ALPHA_FORMAT,
        }
    }
}

struct Buffer {
    framebuffer: OwnedFramebufferHandle,
    texture: wgpu::Texture,
    /// Dropped after the framebuffer and the texture that refer to it.
    _bo: gbm::BufferObject<()>,
}

/// A ring of scanout buffers of one size and format, each imported into wgpu.
pub struct ScanoutBuffers {
    buffers: Vec<Buffer>,
    /// Index into `buffers` of the buffer to render the next frame into.
    next: Cell<usize>,
}

impl ScanoutBuffers {
    /// The texture to render the next frame into, and its index in the ring.
    pub fn back_buffer(&self) -> (usize, &wgpu::Texture) {
        let index = self.next.get();
        (index, &self.buffers[index].texture)
    }

    /// The framebuffer of the buffer at `index`, to post on a plane.
    pub fn framebuffer(&self, index: usize) -> drm::control::framebuffer::Handle {
        self.buffers[index].framebuffer.handle
    }

    /// Makes the buffer after the back buffer the next back buffer.
    pub fn advance(&self) {
        self.next.set((self.next.get() + 1) % self.buffers.len());
    }

    pub fn len(&self) -> usize {
        self.buffers.len()
    }

    #[cfg(skia_wgpu_31)]
    pub fn textures(&self) -> impl Iterator<Item = &wgpu::Texture> {
        self.buffers.iter().map(|buffer| &buffer.texture)
    }

    /// An empty ring, to grow with [`Self::append`].
    #[cfg(skia_wgpu_31)]
    pub fn empty() -> Self {
        Self { buffers: Vec::new(), next: Cell::new(0) }
    }

    /// Adds the buffers of `other` at the end of the ring.
    #[cfg(skia_wgpu_31)]
    pub fn append(&mut self, other: Self) {
        self.buffers.extend(other.buffers);
    }
}

/// Allocates rings of scanout buffers with GBM and imports them into wgpu.
pub struct ScanoutAllocator {
    gbm_device: gbm::Device<SharedFd>,
    display_takes_modifiers: bool,
    /// Notes on slower or riskier paths taken, each printed once.
    notes: RefCell<Vec<String>>,
}

impl ScanoutAllocator {
    pub fn new(drm_output: &DrmOutput) -> Result<Self, PlatformError> {
        Ok(Self {
            gbm_device: drm_output.create_gbm_device()?,
            display_takes_modifiers: drm_output.takes_modifiers(),
            notes: Default::default(),
        })
    }

    /// A ring of `buffer_count` scanout buffers of `width` x `height` pixels in `format`.
    pub fn allocate(
        &self,
        drm_output: &DrmOutput,
        device: &wgpu::Device,
        buffer_count: usize,
        (width, height): (u32, u32),
        format: ScanoutFormat,
    ) -> Result<ScanoutBuffers, PlatformError> {
        let display_takes_modifiers = self.display_takes_modifiers;

        // Safety: the Vulkan handles are only used for queries and for loading functions,
        // neither of which has side effects, and `properties2` comes from `hal_device`'s instance.
        let (importable_modifiers, linear_import) = unsafe {
            let hal_device = crate::renderer::dmabuf::vulkan_device(device)?;
            let properties2 =
                Properties2::new(hal_device.shared_instance(), hal_device.raw_physical_device())?;
            // wgpu enables the extensions `texture_from_dmabuf_fd` needs where the driver has them.
            let enabled = hal_device.enabled_device_extensions();
            let modifier_import_available = enabled
                .contains(&ash::ext::external_memory_dma_buf::NAME)
                && enabled.contains(&ash::ext::image_drm_format_modifier::NAME);
            let (importable_modifiers, modifier_import) = if modifier_import_available {
                let importable_modifiers =
                    importable_modifiers(&hal_device, &properties2, width, height);
                let modifier_import = if importable_modifiers
                    .as_ref()
                    .is_ok_and(|m| m.contains(&gbm::Modifier::Linear))
                {
                    ModifierImport::IncludingLinear
                } else {
                    ModifierImport::ExceptLinear
                };
                (importable_modifiers, modifier_import)
            } else {
                (
                    Err(PlatformError::Other(
                        "Vulkan can't import a scanout buffer by DRM format modifier without \
                             VK_EXT_image_drm_format_modifier"
                            .into(),
                    )),
                    ModifierImport::Unavailable,
                )
            };
            let linear_import =
                LinearImport::new(&hal_device, &properties2, width, height, modifier_import);
            (importable_modifiers, linear_import)
        };

        // The modifiers to allocate from: those Vulkan can render into that the display takes.
        let mut modifiers = match &importable_modifiers {
            Ok(importable_modifiers) if display_takes_modifiers => importable_modifiers.clone(),
            _ => Vec::new(),
        };
        // Only where nothing else works, since a buffer the linear import fails for may have
        // no fallback.
        if modifiers.is_empty() && linear_import.is_possible() {
            modifiers.push(gbm::Modifier::Linear);
        }
        // Why a `LINEAR` buffer gbm allocates from `modifiers` is linear.
        let linear_reason = match &importable_modifiers {
            Err(e) => e.to_string(),
            Ok(_) => "gbm chose them for the display".into(),
        };
        if modifiers.is_empty() {
            let tiling_failure = linear_import.tiling_failure().unwrap_or_default();
            return Err(PlatformError::Other(match importable_modifiers {
                Err(e) if display_takes_modifiers => {
                    format!("{e}, and can't render into a linear one: {tiling_failure}")
                }
                importable_modifiers => {
                    let modifier_reason = match importable_modifiers {
                        Ok(importable_modifiers) => format!(
                            "By DRM format modifier, it imports the scanout format only with \
                                 {importable_modifiers:?}"
                        ),
                        Err(e) => e.to_string(),
                    };
                    format!(
                        "The display only scans out linear buffers, which Vulkan can't render \
                             into: {tiling_failure}. {modifier_reason}"
                    )
                }
            }));
        }

        let mut buffers = Vec::with_capacity(buffer_count);
        for _ in 0..buffer_count {
            let (buffer, buffer_notes) = Self::allocate_buffer(
                &self.gbm_device,
                drm_output,
                device,
                &modifiers,
                display_takes_modifiers,
                &linear_import,
                &linear_reason,
                width,
                height,
                format.gbm_format(),
            )?;
            buffers.push(buffer);
            let mut notes = self.notes.borrow_mut();
            for note in buffer_notes {
                if !notes.contains(&note) {
                    eprintln!("{note}");
                    notes.push(note);
                }
            }
        }
        Ok(ScanoutBuffers { buffers, next: Cell::new(0) })
    }

    fn allocate_buffer(
        gbm_device: &gbm::Device<SharedFd>,
        drm_output: &DrmOutput,
        device: &wgpu::Device,
        modifiers: &[gbm::Modifier],
        display_takes_modifiers: bool,
        linear_import: &LinearImport,
        linear_reason: &str,
        width: u32,
        height: u32,
        format: gbm::Format,
    ) -> Result<(Buffer, Vec<String>), PlatformError> {
        let mut notes = Vec::new();
        // Allocating from the modifiers Vulkan can render into lets gbm pick one that
        // is also scanout-capable, which is what `SCANOUT` asks of it.
        let with_modifiers = gbm_device.create_buffer_object_with_modifiers2::<()>(
            width,
            height,
            format,
            modifiers.iter().copied(),
            gbm::BufferObjectFlags::SCANOUT | gbm::BufferObjectFlags::RENDERING,
        );

        // A gbm backend without modifier support fails that, or ignores the list and
        // answers `Invalid`: a layout of the driver's choosing, which Vulkan can't name.
        // One that ignores the list may also answer a modifier outside it, which Vulkan
        // can't import. Asking for `LINEAR` instead gives a layout Vulkan can name.
        let (bo, fallback_reason) = match with_modifiers {
            Ok(bo) if modifiers.contains(&bo.modifier()) => (bo, None),
            with_modifiers if linear_import.is_possible() => {
                let reason = match with_modifiers {
                    Ok(bo) => unlisted_modifier(bo.modifier()),
                    Err(e) => format!("allocating with a DRM format modifier failed: {e}"),
                };
                let bo = gbm_device
                    .create_buffer_object::<()>(
                        width,
                        height,
                        format,
                        gbm::BufferObjectFlags::SCANOUT
                            | gbm::BufferObjectFlags::RENDERING
                            | gbm::BufferObjectFlags::LINEAR,
                    )
                    .map_err(|e| {
                        format!(
                            "Error allocating a linear gbm buffer object for scanout, after \
                             {reason}: {e}"
                        )
                    })?;
                (bo, Some(reason))
            }
            Ok(bo) => {
                return Err(PlatformError::Other(format!(
                    "For the scanout buffer, {}, and Vulkan can't render into a linear one: {}. \
                     By DRM format modifier, it imports the scanout format only with \
                     {modifiers:?}",
                    unlisted_modifier(bo.modifier()),
                    linear_import.tiling_failure().unwrap_or_default()
                )));
            }
            Err(e) => {
                return Err(PlatformError::Other(format!(
                    "Error allocating a gbm buffer object for scanout among {} DRM format \
                     modifier(s): {e}",
                    modifiers.len()
                )));
            }
        };
        let reported = bo.modifier();
        let modifier =
            if reported == gbm::Modifier::Invalid { gbm::Modifier::Linear } else { reported };
        // A display that scans out linear buffers only gets nothing slower.
        if display_takes_modifiers && modifier == gbm::Modifier::Linear {
            let reason = fallback_reason.as_deref().unwrap_or(linear_reason);
            notes.push(format!(
                "Scanning out linear buffers, which can be slower to render into: {reason}"
            ));
        }

        // A buffer whose layout is implicit goes to KMS without a modifier,
        // even where `LINEAR` made it linear for the Vulkan import above.
        let added = super::add_framebuffer(&drm_output.drm_device, &bo, display_takes_modifiers);
        let handle = added.map_err(|e| match &fallback_reason {
            Some(reason) => {
                format!("Error adding the linear gbm buffer as framebuffer, after {reason}: {e}")
            }
            None => format!("Error adding gbm buffer as framebuffer: {e}"),
        })?;
        let framebuffer = OwnedFramebufferHandle { handle, device: drm_output.drm_device.clone() };

        let (texture, import_note) = import_dmabuf_texture(device, &bo, modifier, linear_import)?;
        notes.extend(import_note);

        Ok((Buffer { framebuffer, texture, _bo: bo }, notes))
    }
}

pub struct GbmDmabufDisplay {
    pub drm_output: DrmOutput,
    pub allocator: ScanoutAllocator,
    /// The buffers of the primary plane.
    buffers: ScanoutBuffers,
    /// A frame [`Self::present_after`] hasn't posted yet.
    #[cfg(skia_wgpu_31)]
    pending: Cell<Option<PendingFrame>>,
}

impl GbmDmabufDisplay {
    /// A display with a ring of `buffer_count` scanout buffers.
    /// [`Self::present`] and [`Self::present_after`] each say how many they need.
    pub fn new(
        drm_output: DrmOutput,
        device: &wgpu::Device,
        buffer_count: usize,
    ) -> Result<Self, PlatformError> {
        let allocator = ScanoutAllocator::new(&drm_output)?;
        let buffers = allocator.allocate(
            &drm_output,
            device,
            buffer_count,
            drm_output.size(),
            ScanoutFormat::Opaque,
        )?;
        Ok(Self {
            drm_output,
            allocator,
            buffers,
            #[cfg(skia_wgpu_31)]
            pending: Cell::new(None),
        })
    }

    /// The texture to render the next frame into, and its index in the ring.
    pub fn back_buffer(&self) -> (usize, &wgpu::Texture) {
        self.buffers.back_buffer()
    }

    /// Posts the back buffer and advances the ring.
    /// The caller must have waited for the GPU work writing it to complete.
    ///
    /// This needs three buffers: one being drawn into, one mid-flip, and one on screen.
    #[cfg(feature = "renderer-femtovg-wgpu")]
    pub fn present(&self) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        debug_assert!(self.buffers.len() >= 3, "see the buffers this needs");
        let (index, _) = self.buffers.back_buffer();
        // Waiting here rather than before the frame was drawn overlaps rendering
        // with the flip still in flight. A flip can only be queued once the last
        // one landed.
        self.drm_output.wait_for_page_flip();
        self.drm_output.present_frame(self.buffers.framebuffer(index), &[])?;
        self.buffers.advance();
        Ok(())
    }
}

#[cfg(skia_wgpu_31)]
struct PendingFrame {
    /// The index of its buffer.
    index: usize,
    /// The submission that finishes drawing it.
    /// `None` means the submission failed, and posting waits for the latest one.
    submission: Option<wgpu::SubmissionIndex>,
    overlays: Vec<OverlayFrame>,
}

#[cfg(skia_wgpu_31)]
impl GbmDmabufDisplay {
    /// The framebuffer of the back buffer, which the next frame is drawn into.
    pub fn back_framebuffer(&self) -> drm::control::framebuffer::Handle {
        self.buffers.framebuffer(self.buffers.back_buffer().0)
    }

    /// The textures of the ring's buffers.
    pub fn textures(&self) -> impl Iterator<Item = &wgpu::Texture> {
        self.buffers.textures()
    }

    /// Posts the back buffer, and `overlays` as [`DrmOutput::present_frame`] does,
    /// once the GPU finished them, and advances the ring.
    /// The overlays' buffers must stay alive until the next frame's flip completes.
    ///
    /// Where the display can wait for `sync_file`, the frame is posted right away.
    /// Otherwise, it stays pending until the next call or [`Self::flush`] posts it,
    /// once the submission that `submit` makes completed.
    /// Posting a frame only once the next one is drawn costs a frame of latency.
    /// In exchange, the GPU finishes the frame while the CPU draws the next one.
    /// Call [`Self::flush`] when no frame follows right away.
    /// A pending frame that fails to post stays pending, and the back buffer stays the same.
    ///
    /// This needs four buffers: one being drawn into, one waiting for the GPU, one mid-flip,
    /// and one on screen.
    pub fn present_after(
        &self,
        device: &wgpu::Device,
        submit: impl FnOnce() -> Option<wgpu::SubmissionIndex>,
        sync_file: Option<OwnedFd>,
        overlays: Vec<OverlayFrame>,
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        debug_assert!(self.buffers.len() >= 4, "see the buffers this needs");
        self.flush(device)?;
        let (index, _) = self.buffers.back_buffer();
        let framebuffer = self.buffers.framebuffer(index);
        let posted = sync_file.is_some_and(|sync_file| {
            self.drm_output.present_framebuffer_after(framebuffer, &overlays, &sync_file)
        });
        if !posted {
            self.pending.set(Some(PendingFrame { index, submission: submit(), overlays }));
        }
        self.buffers.advance();
        Ok(())
    }

    /// Posts the window's buffer that [`Self::present_after`] posted last again,
    /// with `overlays` instead of its overlays, as [`Self::present_after`] does without a sync
    /// file.
    /// The ring stays the same.
    pub fn present_again_after(
        &self,
        device: &wgpu::Device,
        submit: impl FnOnce() -> Option<wgpu::SubmissionIndex>,
        overlays: Vec<OverlayFrame>,
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        self.flush(device)?;
        let (back, _) = self.buffers.back_buffer();
        let index = (back + self.buffers.len() - 1) % self.buffers.len();
        self.pending.set(Some(PendingFrame { index, submission: submit(), overlays }));
        Ok(())
    }

    /// Posts the frame [`Self::present_after`] left pending, if any.
    /// A frame that fails to post stays pending.
    pub fn flush(
        &self,
        device: &wgpu::Device,
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        let Some(pending) = self.pending.take() else { return Ok(()) };
        self.post(device, &pending).inspect_err(|_| self.pending.set(Some(pending)))
    }

    fn post(
        &self,
        device: &wgpu::Device,
        frame: &PendingFrame,
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        // Why the CPU waits rather than KMS: see "Presentation Paths" in
        // docs/development/window-backend-integration.md.
        device.poll(wgpu::PollType::Wait {
            submission_index: frame.submission.clone(),
            timeout: None,
        })?;
        // A flip can only be queued once the last one landed. That one also took
        // the frame before last off screen, whose buffer is drawn into next.
        self.drm_output.wait_for_page_flip();
        self.drm_output.present_frame(self.buffers.framebuffer(frame.index), &frame.overlays)
    }
}

impl crate::fullscreenwindowadapter::CursorPlane for GbmDmabufDisplay {
    fn set_image(&self, image: Option<(&[u32], (u32, u32))>) -> bool {
        self.drm_output.set_cursor_image(image)
    }

    fn set_position(&self, position: Option<(i32, i32)>) {
        self.drm_output.set_cursor_position(position);
    }

    fn rejected(&self) -> bool {
        self.drm_output.cursor_rejected()
    }

    fn present(&self) {
        #[cfg(skia_wgpu_31)]
        {
            let pending = self.pending.take();
            let is_pending = pending.is_some();
            self.pending.set(pending);
            if is_pending {
                return;
            }
        }
        self.drm_output.present_cursor();
    }
}

/// Why gbm's `modifier` for a buffer allocated from a list of modifiers is unusable.
fn unlisted_modifier(modifier: gbm::Modifier) -> String {
    if modifier == gbm::Modifier::Invalid {
        "gbm reported no DRM format modifier".into()
    } else {
        format!("gbm chose DRM format modifier {modifier:?}, which isn't among those offered")
    }
}

/// The DRM format modifiers this Vulkan device can import a dma-buf of
/// [`VK_FORMAT`] with, as a scanout buffer of `width` x `height`.
///
/// Handing these to gbm is what makes the two sides agree: gbm knows which
/// modifiers the display can scan out, Vulkan knows which it can import, and only
/// gbm can see both once it is given the list.
///
/// # Safety
/// `properties2` must come from `hal_device`'s instance.
unsafe fn importable_modifiers(
    hal_device: &wgpu::hal::vulkan::Device,
    properties2: &Properties2,
    width: u32,
    height: u32,
) -> Result<Vec<gbm::Modifier>, PlatformError> {
    use ash::vk;

    // Safety: `properties2` comes from `hal_device`'s instance, see `# Safety`, and the
    // queries have no side effects.
    let modifiers = unsafe {
        let physical_device = hal_device.raw_physical_device();

        // The first call reports how many entries there are, the second fills them in.
        let mut list = vk::DrmFormatModifierPropertiesListEXT::default();
        let mut properties = vk::FormatProperties2::default().push_next(&mut list);
        properties2.format(physical_device, VK_FORMAT, &mut properties);

        let mut entries = vec![
            vk::DrmFormatModifierPropertiesEXT::default();
            list.drm_format_modifier_count as usize
        ];
        list.p_drm_format_modifier_properties = entries.as_mut_ptr();
        let mut properties = vk::FormatProperties2::default().push_next(&mut list);
        properties2.format(physical_device, VK_FORMAT, &mut properties);

        let importable = |modifier: u64| {
            let mut modifier_info = vk::PhysicalDeviceImageDrmFormatModifierInfoEXT::default()
                .drm_format_modifier(modifier)
                .sharing_mode(vk::SharingMode::EXCLUSIVE);
            let mut external_info = vk::PhysicalDeviceExternalImageFormatInfo::default()
                .handle_type(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT);
            let info = vk::PhysicalDeviceImageFormatInfo2::default()
                .format(VK_FORMAT)
                .ty(vk::ImageType::TYPE_2D)
                .tiling(vk::ImageTiling::DRM_FORMAT_MODIFIER_EXT)
                .usage(VK_USAGE)
                .push_next(&mut modifier_info)
                .push_next(&mut external_info);
            let mut external_properties = vk::ExternalImageFormatProperties::default();
            let mut properties =
                vk::ImageFormatProperties2::default().push_next(&mut external_properties);
            let supported = properties2.image_format(physical_device, &info, &mut properties);
            let extent = properties.image_format_properties.max_extent;
            supported.is_ok()
                && extent.width >= width
                && extent.height >= height
                && external_properties
                    .external_memory_properties
                    .external_memory_features
                    .contains(vk::ExternalMemoryFeatureFlags::IMPORTABLE)
        };

        entries
            .into_iter()
            // The import passes the first plane only, so layouts with more, such as
            // compressed ones with a metadata plane, are out.
            .filter(|entry| {
                entry.drm_format_modifier_plane_count == 1
                    && entry.drm_format_modifier_tiling_features.contains(NEEDED_TILING_FEATURES)
                    && importable(entry.drm_format_modifier)
            })
            .map(|entry| gbm::Modifier::from(entry.drm_format_modifier))
            .collect::<Vec<_>>()
    };

    if modifiers.is_empty() {
        return Err(PlatformError::Other(format!(
            "Vulkan can import no DRM format modifier for a {width}x{height} scanout buffer"
        )));
    }

    Ok(modifiers)
}

/// The format features a scanout buffer's tiling needs.
///
/// Skia blends into its render targets and copies from and into them.
/// It copies without scaling through `vkCmdCopyImage`, which needs the transfer features only,
/// and uses a blit only to scale.
const NEEDED_TILING_FEATURES: ash::vk::FormatFeatureFlags = ash::vk::FormatFeatureFlags::from_raw(
    ash::vk::FormatFeatureFlags::COLOR_ATTACHMENT.as_raw()
        | ash::vk::FormatFeatureFlags::COLOR_ATTACHMENT_BLEND.as_raw()
        | ash::vk::FormatFeatureFlags::TRANSFER_SRC.as_raw()
        | ash::vk::FormatFeatureFlags::TRANSFER_DST.as_raw(),
);

/// The Vulkan image usages of a scanout buffer, see [`import_dmabuf_texture`].
const VK_USAGE: ash::vk::ImageUsageFlags = ash::vk::ImageUsageFlags::from_raw(
    ash::vk::ImageUsageFlags::COLOR_ATTACHMENT.as_raw()
        | ash::vk::ImageUsageFlags::TRANSFER_SRC.as_raw()
        | ash::vk::ImageUsageFlags::TRANSFER_DST.as_raw(),
);

/// The `vkGetPhysicalDevice*Properties2` queries, from `VK_KHR_get_physical_device_properties2`
/// where wgpu enabled it, as wgpu's own queries do, and otherwise from Vulkan 1.1.
enum Properties2 {
    Core(ash::Instance),
    Extension(ash::khr::get_physical_device_properties2::Instance),
}

impl Properties2 {
    /// # Safety
    /// `physical_device` must belong to `instance`.
    unsafe fn new(
        instance: &wgpu::hal::vulkan::InstanceShared,
        physical_device: ash::vk::PhysicalDevice,
    ) -> Result<Self, PlatformError> {
        use ash::khr::get_physical_device_properties2 as extension;
        // wgpu enables the extension wherever the driver offers it, whatever the version.
        if instance.extensions().contains(&extension::NAME) {
            return Ok(Self::Extension(extension::Instance::new(
                instance.entry(),
                instance.raw_instance(),
            )));
        }
        if unsafe { crate::renderer::dmabuf::api_version(instance, physical_device) }
            >= ash::vk::API_VERSION_1_1
        {
            Ok(Self::Core(instance.raw_instance().clone()))
        } else {
            Err(PlatformError::Other(
                "The Vulkan driver offers neither Vulkan 1.1 nor \
                 VK_KHR_get_physical_device_properties2, which choosing a scanout buffer's \
                 layout needs"
                    .into(),
            ))
        }
    }

    unsafe fn format(
        &self,
        physical_device: ash::vk::PhysicalDevice,
        format: ash::vk::Format,
        properties: &mut ash::vk::FormatProperties2<'_>,
    ) {
        unsafe {
            match self {
                Self::Core(instance) => instance.get_physical_device_format_properties2(
                    physical_device,
                    format,
                    properties,
                ),
                Self::Extension(instance) => instance.get_physical_device_format_properties2(
                    physical_device,
                    format,
                    properties,
                ),
            }
        }
    }

    unsafe fn image_format(
        &self,
        physical_device: ash::vk::PhysicalDevice,
        info: &ash::vk::PhysicalDeviceImageFormatInfo2<'_>,
        properties: &mut ash::vk::ImageFormatProperties2<'_>,
    ) -> ash::prelude::VkResult<()> {
        unsafe {
            match self {
                Self::Core(instance) => instance.get_physical_device_image_format_properties2(
                    physical_device,
                    info,
                    properties,
                ),
                Self::Extension(instance) => instance.get_physical_device_image_format_properties2(
                    physical_device,
                    info,
                    properties,
                ),
            }
        }
    }
}

/// Exports `bo` as a dma-buf that the importer may also map for writing.
fn export_dmabuf(bo: &gbm::BufferObject<()>) -> std::io::Result<std::os::fd::OwnedFd> {
    use std::os::fd::{AsFd, BorrowedFd};
    struct GbmDeviceFd<'a>(BorrowedFd<'a>);
    impl AsFd for GbmDeviceFd<'_> {
        fn as_fd(&self) -> BorrowedFd<'_> {
            self.0
        }
    }
    impl drm::Device for GbmDeviceFd<'_> {}
    impl drm::control::Device for GbmDeviceFd<'_> {}

    // Not gbm_bo_get_fd: Mesa's software gbm backend (kms_swrast) exports read-only dma-bufs,
    // and lavapipe maps the ones it imports for writing.
    let flags = (nix::fcntl::OFlag::O_CLOEXEC | nix::fcntl::OFlag::O_RDWR).bits() as u32;
    drm::control::Device::buffer_to_prime_fd(
        &GbmDeviceFd(bo.device_fd()),
        drm::buffer::Buffer::handle(bo),
        flags,
    )
}

/// Imports `bo`'s dma-buf as a wgpu texture that renders directly into the
/// memory the display scans out.
fn import_dmabuf_texture(
    device: &wgpu::Device,
    bo: &gbm::BufferObject<()>,
    modifier: gbm::Modifier,
    linear_import: &LinearImport,
) -> Result<(wgpu::Texture, Option<String>), PlatformError> {
    let size = wgpu::Extent3d { width: bo.width(), height: bo.height(), depth_or_array_layers: 1 };

    let hal_descriptor = wgpu::hal::TextureDescriptor {
        label: Some("Slint linuxkms scanout buffer"),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: WGPU_FORMAT,
        // Skia only wraps render targets that allow copying from and into them.
        // Matches `VK_USAGE`.
        usage: wgpu::TextureUses::COLOR_TARGET
            | wgpu::TextureUses::COPY_SRC
            | wgpu::TextureUses::COPY_DST,
        memory_flags: wgpu::hal::MemoryFlags::empty(),
        view_formats: vec![],
        texture_binding_view_dimension: None,
    };

    // Safety: the descriptor describes `bo`, and `texture_from_dmabuf_fd` takes
    // ownership of the fd exported from it.
    let (hal_texture, note) = unsafe {
        let hal_device = crate::renderer::dmabuf::vulkan_device(device)?;
        let (linear, note) = linear_import.import(&hal_device, bo, modifier, &hal_descriptor)?;
        let texture = match linear {
            Some(texture) => texture,
            None => {
                let fd = export_dmabuf(bo)
                    .map_err(|e| format!("Error exporting gbm buffer object as dma-buf: {e}"))?;
                hal_device
                    .texture_from_dmabuf_fd(
                        fd,
                        &hal_descriptor,
                        modifier.into(),
                        bo.stride() as u64,
                        bo.offset(0) as u64,
                    )
                    .map_err(|e| format!("Error importing dma-buf as a Vulkan image: {e}"))?
            }
        };
        (texture, note)
    };

    let descriptor = wgpu::TextureDescriptor {
        label: hal_descriptor.label,
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: WGPU_FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT
            | wgpu::TextureUsages::COPY_SRC
            | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
        texture_binding_view_dimension: None,
    };

    // Safety: `hal_texture` was just created from this device and matches the
    // descriptor. Its layout is undefined until the first frame is drawn.
    // Its memory holds whatever gbm left there, and wgpu needn't clear it:
    // the renderers paint a buffer in full before the display first shows it.
    let texture = unsafe {
        device.create_texture_from_hal::<wgpu::hal::api::Vulkan>(
            hal_texture,
            &descriptor,
            wgpu::TextureUses::UNINITIALIZED,
            true,
        )
    };
    Ok((texture, note))
}

#[derive(Clone, Copy, PartialEq)]
enum ModifierImport {
    Unavailable,
    ExceptLinear,
    IncludingLinear,
}

/// Imports linear scanout buffers as `VK_IMAGE_TILING_LINEAR` images,
/// and decides which buffers the modifier import takes instead.
///
/// `VK_IMAGE_TILING_DRM_FORMAT_MODIFIER_EXT` with `DRM_FORMAT_MOD_LINEAR` describes the
/// same memory, but NXP's Vivante driver ignores that modifier and renders tiled.
///
/// Where that import fails, the modifier import takes over if Vulkan offers `LINEAR`.
struct LinearImport {
    /// Fails with the reason where the driver can't render to a linear image of the display's
    /// size, or can't import one from a dma-buf.
    tiling: Result<ash::khr::external_memory_fd::Device, String>,
    modifier_import: ModifierImport,
}

impl LinearImport {
    /// # Safety
    /// `properties2` must come from `hal_device`'s instance.
    unsafe fn new(
        hal_device: &wgpu::hal::vulkan::Device,
        properties2: &Properties2,
        width: u32,
        height: u32,
        modifier_import: ModifierImport,
    ) -> Self {
        Self {
            tiling: unsafe { Self::probe(hal_device, properties2, width, height) },
            modifier_import,
        }
    }

    /// Why the `VK_IMAGE_TILING_LINEAR` import doesn't work, where it doesn't.
    fn tiling_failure(&self) -> Option<&str> {
        self.tiling.as_ref().err().map(String::as_str)
    }

    /// Whether Vulkan can render into a linear scanout buffer at all.
    fn is_possible(&self) -> bool {
        self.tiling.is_ok() || self.modifier_import == ModifierImport::IncludingLinear
    }

    /// # Safety
    /// `properties2` must come from `hal_device`'s instance.
    unsafe fn probe(
        hal_device: &wgpu::hal::vulkan::Device,
        properties2: &Properties2,
        width: u32,
        height: u32,
    ) -> Result<ash::khr::external_memory_fd::Device, String> {
        use ash::vk;

        let enabled = hal_device.enabled_device_extensions();
        if let Some(missing) = crate::renderer::dmabuf::LINEAR_DMABUF_IMPORT
            .iter()
            .find(|extension| !enabled.contains(extension))
        {
            return Err(format!(
                "the Vulkan device doesn't have {} enabled",
                missing.to_string_lossy()
            ));
        }

        // Safety: `properties2` comes from `hal_device`'s instance, see `# Safety`, and the
        // queries and the function loading have no side effects.
        unsafe {
            let physical_device = hal_device.raw_physical_device();

            // The import uses external memory and dedicated allocations, both core in Vulkan 1.1.
            // wgpu enables neither `VK_KHR_external_memory` nor `VK_KHR_dedicated_allocation`.
            if crate::renderer::dmabuf::api_version(hal_device.shared_instance(), physical_device)
                < vk::API_VERSION_1_1
            {
                return Err("the import needs Vulkan 1.1".into());
            }

            let mut properties = vk::FormatProperties2::default();
            properties2.format(physical_device, VK_FORMAT, &mut properties);
            let features = properties.format_properties;
            // Skia takes the image for an optimally tiled one, so linear tiling also has to
            // have `BLIT_SRC` and `BLIT_DST` where optimal tiling has them.
            let needed = NEEDED_TILING_FEATURES
                | (features.optimal_tiling_features
                    & (vk::FormatFeatureFlags::BLIT_SRC | vk::FormatFeatureFlags::BLIT_DST));
            if !features.linear_tiling_features.contains(needed) {
                return Err(format!(
                    "linear tiling lacks {:?}",
                    needed & !features.linear_tiling_features
                ));
            }

            let mut external_info = vk::PhysicalDeviceExternalImageFormatInfo::default()
                .handle_type(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT);
            let info = vk::PhysicalDeviceImageFormatInfo2::default()
                .format(VK_FORMAT)
                .ty(vk::ImageType::TYPE_2D)
                .tiling(vk::ImageTiling::LINEAR)
                .usage(VK_USAGE)
                .push_next(&mut external_info);
            let mut external_properties = vk::ExternalImageFormatProperties::default();
            let mut properties =
                vk::ImageFormatProperties2::default().push_next(&mut external_properties);
            let supported = properties2.image_format(physical_device, &info, &mut properties);
            let extent = properties.image_format_properties.max_extent;
            if let Err(e) = supported {
                return Err(format!("a linear image of the scanout format isn't supported: {e}"));
            }
            if extent.width < width || extent.height < height {
                return Err(format!(
                    "linear images go up to {}x{} only",
                    extent.width, extent.height
                ));
            }
            if !external_properties
                .external_memory_properties
                .external_memory_features
                .contains(vk::ExternalMemoryFeatureFlags::IMPORTABLE)
            {
                return Err("a linear image can't be imported from a dma-buf".into());
            }

            Ok(ash::khr::external_memory_fd::Device::new(
                hal_device.shared_instance().raw_instance(),
                hal_device.raw_device(),
            ))
        }
    }

    /// Imports `bo` as a linear image where its `modifier` is `LINEAR`.
    /// Returns no texture where the modifier import has to take over,
    /// with a note to print where that's because this one failed.
    /// Fails where neither import works.
    ///
    /// # Safety
    /// `hal_descriptor` must describe `bo`.
    unsafe fn import(
        &self,
        hal_device: &wgpu::hal::vulkan::Device,
        bo: &gbm::BufferObject<()>,
        modifier: gbm::Modifier,
        hal_descriptor: &wgpu::hal::TextureDescriptor,
    ) -> Result<(Option<wgpu::hal::vulkan::Texture>, Option<String>), PlatformError> {
        if modifier != gbm::Modifier::Linear {
            return if self.modifier_import != ModifierImport::Unavailable {
                Ok((None, None))
            } else {
                Err(PlatformError::Other(format!(
                    "The scanout buffer has the DRM format modifier {modifier:?}, and Vulkan \
                     imports linear buffers only"
                )))
            };
        }
        let imported = match &self.tiling {
            Ok(external_memory_fd) => unsafe {
                Self::import_linear(external_memory_fd, hal_device, bo, hal_descriptor)
            },
            Err(reason) => Err(reason.clone()),
        };
        match imported {
            Ok(texture) => Ok((Some(texture), None)),
            Err(reason) if self.modifier_import == ModifierImport::IncludingLinear => Ok((
                None,
                Some(format!(
                    "Importing linear scanout buffers by their DRM format modifier, which some \
                     drivers render tiled into: {reason}"
                )),
            )),
            Err(reason) => Err(PlatformError::Other(format!(
                "Error importing a linear scanout buffer, which Vulkan can't import by its DRM \
                 format modifier either: {reason}"
            ))),
        }
    }

    /// # Safety
    /// `hal_descriptor` must describe `bo`.
    unsafe fn import_linear(
        external_memory_fd: &ash::khr::external_memory_fd::Device,
        hal_device: &wgpu::hal::vulkan::Device,
        bo: &gbm::BufferObject<()>,
        hal_descriptor: &wgpu::hal::TextureDescriptor,
    ) -> Result<wgpu::hal::vulkan::Texture, String> {
        use ash::vk;
        use std::os::fd::{AsRawFd, IntoRawFd};

        if bo.offset(0) != 0 {
            return Err("the buffer doesn't start at offset 0".into());
        }

        let device = hal_device.raw_device();
        let mut external_memory = vk::ExternalMemoryImageCreateInfo::default()
            .handle_types(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT);
        let image_info = vk::ImageCreateInfo::default()
            .image_type(vk::ImageType::TYPE_2D)
            .format(VK_FORMAT)
            .extent(vk::Extent3D { width: bo.width(), height: bo.height(), depth: 1 })
            .mip_levels(1)
            .array_layers(1)
            .samples(vk::SampleCountFlags::TYPE_1)
            .tiling(vk::ImageTiling::LINEAR)
            .usage(VK_USAGE)
            .sharing_mode(vk::SharingMode::EXCLUSIVE)
            .initial_layout(vk::ImageLayout::UNDEFINED)
            .push_next(&mut external_memory);
        let image = unsafe { device.create_image(&image_info, None) }
            .map_err(|e| format!("creating the image failed: {e}"))?;
        let destroy_image = || unsafe { device.destroy_image(image, None) };

        let layout = unsafe {
            device.get_image_subresource_layout(
                image,
                vk::ImageSubresource::default().aspect_mask(vk::ImageAspectFlags::COLOR),
            )
        };
        if layout.offset != 0 || layout.row_pitch != u64::from(bo.stride()) {
            destroy_image();
            return Err(format!(
                "Vulkan lays out rows {} bytes apart, gbm {}",
                layout.row_pitch,
                bo.stride()
            ));
        }

        let fd = export_dmabuf(bo).map_err(|e| {
            destroy_image();
            format!("exporting the buffer as a dma-buf failed: {e}")
        })?;
        let requirements = unsafe { device.get_image_memory_requirements(image) };
        let dmabuf_size = match nix::unistd::lseek(&fd, 0, nix::unistd::Whence::SeekEnd) {
            Ok(size) => size as u64,
            Err(e) => {
                destroy_image();
                return Err(format!("querying the dma-buf's size failed: {e}"));
            }
        };
        if requirements.size > dmabuf_size {
            destroy_image();
            return Err(format!(
                "the image needs {} bytes, the dma-buf holds {dmabuf_size}",
                requirements.size
            ));
        }
        let mut fd_properties = vk::MemoryFdPropertiesKHR::default();
        if let Err(e) = unsafe {
            external_memory_fd.get_memory_fd_properties(
                vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT,
                fd.as_raw_fd(),
                &mut fd_properties,
            )
        } {
            destroy_image();
            return Err(format!("querying the buffer's memory types failed: {e}"));
        }
        let memory_types = requirements.memory_type_bits & fd_properties.memory_type_bits;
        if memory_types == 0 {
            destroy_image();
            return Err("no memory type fits both the image and the buffer".into());
        }

        let mut import_info = vk::ImportMemoryFdInfoKHR::default()
            .handle_type(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT)
            .fd(fd.as_raw_fd());
        let mut dedicated_info = vk::MemoryDedicatedAllocateInfo::default().image(image);
        let allocate_info = vk::MemoryAllocateInfo::default()
            .allocation_size(requirements.size)
            .memory_type_index(memory_types.trailing_zeros())
            .push_next(&mut import_info)
            .push_next(&mut dedicated_info);
        let memory = match unsafe { device.allocate_memory(&allocate_info, None) } {
            Ok(memory) => memory,
            Err(e) => {
                destroy_image();
                return Err(format!("importing the buffer's memory failed: {e}"));
            }
        };
        // A successful import takes ownership of the fd.
        let _ = fd.into_raw_fd();

        if let Err(e) = unsafe { device.bind_image_memory(image, memory, 0) } {
            unsafe { device.free_memory(memory, None) };
            destroy_image();
            return Err(format!("binding the buffer's memory failed: {e}"));
        }

        // Safety: `image` was created from this device with `hal_descriptor`'s size,
        // format and usage, and wgpu-hal destroys it and frees `memory` with the texture.
        Ok(unsafe {
            hal_device.texture_from_raw(
                image,
                hal_descriptor,
                None,
                wgpu::hal::vulkan::TextureMemory::Dedicated(memory),
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drmoutput::OverlayFrame;
    use crate::renderer::dmabuf::{init_wgpu, wait_for_gpu};

    fn clear(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        texture: &wgpu::Texture,
        color: wgpu::Color,
    ) {
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let mut encoder = device.create_command_encoder(&Default::default());
        encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("clear"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(color),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        queue.submit(Some(encoder.finish()));
    }

    /// Shows a blue primary plane, with a translucent red overlay cut off by the left edge
    /// and a translucent green one cut off by the bottom right corner.
    /// Run it as root with VKMS loaded and, for lavapipe, `SLINT_WGPU_CPU=1`.
    /// `SLINT_KMS_TEST_HOLD_SECS` keeps the frame on screen for that long, to capture it.
    #[test]
    #[ignore = "needs a KMS device that no display server uses, such as VKMS"]
    fn overlays_show_above_the_primary_plane() {
        let opener = crate::DeviceOpener::new(
            |path| {
                let file = std::fs::OpenOptions::new().read(true).write(true).open(path);
                Ok(std::rc::Rc::new(file.map_err(|e| format!("{}: {e}", path.display()))?.into()))
            },
            None,
        );
        let drm_output = DrmOutput::new(&opener).expect("a KMS device");
        let (_instance, _adapter, device, queue) = init_wgpu(None).expect("a Vulkan device");
        let display = GbmDmabufDisplay::new(drm_output, &device, 3).expect("the display");
        let drm_output = &display.drm_output;

        let planes: Vec<_> = drm_output
            .overlay_planes()
            .into_iter()
            .filter(|plane| plane.takes_argb8888)
            .take(2)
            .collect();
        assert_eq!(planes.len(), 2, "two overlay planes that take ARGB8888");

        let size = (256, 256);
        let red = display
            .allocator
            .allocate(drm_output, &device, 2, size, ScanoutFormat::WithAlpha)
            .expect("buffers for the red overlay");
        let green = display
            .allocator
            .allocate(drm_output, &device, 2, size, ScanoutFormat::WithAlpha)
            .expect("buffers for the green overlay");

        let (primary_index, primary) = display.back_buffer();
        clear(&device, &queue, primary, wgpu::Color::BLUE);
        // The display blends premultiplied alpha.
        clear(&device, &queue, red.back_buffer().1, wgpu::Color { r: 0.5, g: 0., b: 0., a: 0.5 });
        clear(&device, &queue, green.back_buffer().1, wgpu::Color { r: 0., g: 0.5, b: 0., a: 0.5 });
        wait_for_gpu(&device).expect("the GPU");

        let (width, height) = drm_output.size();
        let overlays = [
            OverlayFrame {
                plane: planes[0].handle,
                framebuffer: red.framebuffer(0),
                size,
                position: (-128, 64),
            },
            OverlayFrame {
                plane: planes[1].handle,
                framebuffer: green.framebuffer(0),
                size,
                position: (width as i32 - 128, height as i32 - 128),
            },
        ];
        let primary = display.buffers.framebuffer(primary_index);
        assert_eq!(drm_output.overlays_taken(primary, &overlays), 2);
        // The display rejects a source rectangle larger than the framebuffer.
        let too_large = OverlayFrame { size: (512, 512), position: (300, 100), ..overlays[1] };
        assert_eq!(drm_output.overlays_taken(primary, &[overlays[0], too_large]), 1);
        drm_output.present_frame(primary, &overlays).expect("the first frame");

        if let Ok(seconds) = std::env::var("SLINT_KMS_TEST_HOLD_SECS") {
            std::thread::sleep(std::time::Duration::from_secs(seconds.parse().unwrap()));
        }

        // Off screen, and then gone.
        let off_screen = [OverlayFrame { position: (-256, 64), ..overlays[0] }, overlays[1]];
        drm_output.present_frame(primary, &off_screen).expect("the overlay off screen");
        drm_output.wait_for_page_flip();
        drm_output.present_frame(primary, &[]).expect("no overlays");
        drm_output.wait_for_page_flip();
    }
}
