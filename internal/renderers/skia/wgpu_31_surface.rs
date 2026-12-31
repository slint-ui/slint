// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

#[cfg(feature = "unstable-wgpu-31")]
use i_slint_core::api::GraphicsAPI;
use i_slint_core::api::{PhysicalSize as PhysicalWindowSize, Window};
use i_slint_core::graphics::RequestedGraphicsAPI;
use i_slint_core::partial_renderer::DirtyRegion;
use i_slint_core::platform::PlatformError;
use i_slint_core::renderer::DrawOutcome;

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use wgpu_31 as wgpu;

use crate::SkiaSharedContext;

#[cfg(target_family = "windows")]
mod dx12;
#[cfg(target_vendor = "apple")]
mod metal;
#[cfg(skia_wgpu_vulkan)]
mod vulkan;

/// See [`crate::attachment_color_space`].
pub(crate) fn attachment_color_space(texture: &wgpu::Texture) -> skia_safe::ColorSpace {
    crate::attachment_color_space(crate::TextureEncoding::from_format_is_srgb(
        texture.format().has_srgb_suffix(),
    ))
}

/// See [`crate::sampled_texture_color_space`].
pub(crate) fn sampled_texture_color_space(texture: &wgpu::Texture) -> skia_safe::ColorSpace {
    crate::sampled_texture_color_space(crate::TextureEncoding::from_format_is_srgb(
        texture.format().has_srgb_suffix(),
    ))
}

/// Skia rendering surface backed by WGPU. Supports both on-screen rendering (with a
/// window surface) and offscreen rendering into caller-provided textures.
pub struct WGPUSurface {
    pub(crate) gr_context: RefCell<skia_safe::gpu::DirectContext>,
    wgpu: Rc<SharedWgpuState>,
    surface_config: RefCell<Option<wgpu::SurfaceConfiguration>>,
    surface: Option<wgpu::Surface<'static>>,
    textures_to_transition_for_sampling: RefCell<Vec<wgpu::Texture>>,
    /// The commands that [`Self::flush_and_submit`] submits ahead of Skia's work.
    commands_to_submit: RefCell<Vec<wgpu::CommandBuffer>>,
    /// The textures that [`Self::flush_and_submit`] makes color targets.
    color_targets_to_transition: RefCell<Vec<wgpu::Texture>>,
    pub(crate) backend: Backend,
    alpha_modes: Vec<wgpu::CompositeAlphaMode>,
}

/// The alpha mode to composite the surface with: `PreMultiplied`, which matches what Skia
/// renders, when the window is transparent, and `Opaque` when it isn't.
/// `None` when the surface doesn't advertise that mode.
fn composite_alpha_mode(
    transparent: bool,
    advertised: &[wgpu::CompositeAlphaMode],
) -> Option<wgpu::CompositeAlphaMode> {
    let wanted = if transparent {
        wgpu::CompositeAlphaMode::PreMultiplied
    } else {
        wgpu::CompositeAlphaMode::Opaque
    };
    advertised.contains(&wanted).then_some(wanted)
}

impl WGPUSurface {
    pub fn new_with_surface(
        surface_target: impl Into<i_slint_core::graphics::wgpu_31::SurfaceTarget>,
        size: PhysicalWindowSize,
        requested_graphics_api: Option<RequestedGraphicsAPI>,
    ) -> Result<Self, PlatformError> {
        let (instance, adapter, device, queue, surface) =
            i_slint_core::graphics::wgpu_31::init_instance_adapter_device_queue_surface(
                surface_target,
                requested_graphics_api,
                i_slint_core::graphics::wgpu_31::default_backends_to_avoid(),
            )?;
        Self::init_with_parts(
            Rc::new(SharedWgpuState { instance, adapter, device, queue }),
            surface,
            size,
            false,
        )
    }

    fn init_with_parts(
        wgpu: Rc<SharedWgpuState>,
        surface: wgpu::Surface<'static>,
        size: PhysicalWindowSize,
        transparent: bool,
    ) -> Result<Self, PlatformError> {
        let SharedWgpuState { adapter, device, queue, .. } = &*wgpu;
        #[cfg(target_vendor = "apple")]
        metal::set_layer_contents_gravity(&surface);

        // On iOS a window has no size until UIKit attaches it to a scene,
        // and wgpu rejects a zero-sized configure.
        // Start at 1x1; `resize_event` applies the real size.
        let mut surface_config = surface
            .get_default_config(adapter, size.width.max(1), size.height.max(1))
            .ok_or_else(|| PlatformError::from("WGPU surface is not compatible with adapter"))?;

        let swapchain_capabilities = surface.get_capabilities(adapter);
        let swapchain_format = swapchain_capabilities
            .formats
            .iter()
            .find(|f| {
                matches!(f, wgpu::TextureFormat::Rgba8Unorm | wgpu::TextureFormat::Bgra8Unorm)
            })
            .copied()
            .unwrap_or_else(|| swapchain_capabilities.formats[0]);
        surface_config.format = swapchain_format;
        // With only `RENDER_ATTACHMENT`, wgpu makes the CAMetalLayer `framebufferOnly`,
        // which breaks Skia reading back the backdrop for backdrop-blur.
        surface_config.usage |= swapchain_capabilities.usages & wgpu::TextureUsages::COPY_SRC;
        if let Some(mode) = composite_alpha_mode(transparent, &swapchain_capabilities.alpha_modes) {
            surface_config.alpha_mode = mode;
        }

        // Prefer FIFO modes over the Mailbox that `get_default_config` picks on some backends
        // (it takes the first advertised mode, and DX12 lists Mailbox first), for frame pacing
        // and better energy efficiency. `AutoVsync` falls back to FifoRelaxed and then Fifo, so
        // it is supported everywhere.
        surface_config.present_mode = wgpu::PresentMode::AutoVsync;

        let error_scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        surface.configure(device, &surface_config);
        if let Some(e) = i_slint_core::graphics::wgpu_31::poll_once(error_scope.pop())
            .expect("internal error: wgpu error scopes are not expected to be async")
        {
            return Err(PlatformError::from(format!("Error configuring WGPU surface: {e}")));
        }

        let backend = Backend::new(adapter, device)?;

        let gr_context = backend
            .make_context(adapter, device, queue)
            .ok_or_else(|| PlatformError::from("Failed to create Skia context from WGPU"))?;

        Ok(Self {
            gr_context: gr_context.into(),
            wgpu,
            surface_config: Some(surface_config).into(),
            surface: Some(surface),
            textures_to_transition_for_sampling: RefCell::new(Vec::new()),
            commands_to_submit: Default::default(),
            color_targets_to_transition: Default::default(),
            backend,
            alpha_modes: swapchain_capabilities.alpha_modes,
        })
    }

    pub(crate) fn new_offscreen(
        instance: wgpu::Instance,
        adapter: wgpu::Adapter,
        device: wgpu::Device,
        queue: wgpu::Queue,
        backend: Backend,
        gr_context: skia_safe::gpu::DirectContext,
    ) -> Self {
        Self {
            gr_context: RefCell::new(gr_context),
            wgpu: Rc::new(SharedWgpuState { instance, adapter, device, queue }),
            surface_config: None.into(),
            surface: None,
            textures_to_transition_for_sampling: RefCell::new(Vec::new()),
            commands_to_submit: Default::default(),
            color_targets_to_transition: Default::default(),
            backend,
            alpha_modes: vec![],
        }
    }

    pub(crate) fn device_and_queue(&self) -> (wgpu::Device, wgpu::Queue) {
        (self.wgpu.device.clone(), self.wgpu.queue.clone())
    }

    /// Has [`Self::flush_and_submit`] clear `texture` to transparent through wgpu, which leaves
    /// it a color target that Skia can draw into with [`Backend::make_surface`].
    /// wgpu doesn't see what Skia draws, and would otherwise zero the texture on its first use.
    pub(crate) fn clear_color_target(&self, texture: &wgpu::Texture) {
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let mut encoder = self.wgpu.device.create_command_encoder(&Default::default());
        encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("Skia color target clear"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        self.submit_before_skia(encoder.finish());
    }

    /// Has [`Self::flush_and_submit`] submit `commands` ahead of Skia's work.
    pub(crate) fn submit_before_skia(&self, commands: wgpu::CommandBuffer) {
        self.commands_to_submit.borrow_mut().push(commands);
    }

    /// Has [`Self::flush_and_submit`] make `texture` ready for sampling, ahead of Skia drawing
    /// an image of it that [`Backend::import_texture`] made.
    pub(crate) fn sample_texture(&self, texture: &wgpu::Texture) {
        self.textures_to_transition_for_sampling.borrow_mut().push(texture.clone());
    }

    /// Has [`Self::flush_and_submit`] move `texture` to a color target through wgpu,
    /// ahead of what Skia draws into it as one.
    /// The application may have left it in another layout, such as by sampling it.
    /// Going through wgpu keeps wgpu's record of the layout true, see `release_vulkan_surface`.
    pub(crate) fn transition_to_color_target(&self, texture: &wgpu::Texture) {
        self.color_targets_to_transition.borrow_mut().push(texture.clone());
    }

    /// Fails if Skia can't draw into all of `texture`:
    /// if it lacks a usage that Skia needs, or has more than one mip level or array layer.
    pub(crate) fn check_color_target(&self, texture: &wgpu::Texture) -> Result<(), PlatformError> {
        if texture.mip_level_count() != 1 || texture.depth_or_array_layers() != 1 {
            return Err("The texture to render into must have one mip level and one layer".into());
        }
        let needed = match self.backend {
            #[cfg(target_vendor = "apple")]
            Backend::Metal => wgpu::TextureUsages::RENDER_ATTACHMENT,
            #[cfg(target_family = "windows")]
            Backend::Dx12 => wgpu::TextureUsages::RENDER_ATTACHMENT,
            // Skia's Vulkan backend only wraps images it can copy from and into.
            #[cfg(skia_wgpu_vulkan)]
            Backend::Vulkan { .. } => {
                wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::COPY_SRC
                    | wgpu::TextureUsages::COPY_DST
            }
        };
        let missing = needed - texture.usage();
        if !missing.is_empty() {
            return Err(format!("The texture to render into lacks {missing:?} usage").into());
        }
        Ok(())
    }

    /// Submits the commands given to [`Self::submit_before_skia`].
    /// Then transitions any imported wgpu textures to sampling state,
    /// and the textures given to [`Self::transition_to_color_target`] to color targets.
    /// Then submits Skia's GPU work, which the frame's rendering only recorded.
    pub(crate) fn flush_and_submit(
        &self,
        gr_context: &mut skia_safe::gpu::DirectContext,
    ) -> Result<(), PlatformError> {
        let mut commands = self.commands_to_submit.take();
        let textures_to_transition = self.textures_to_transition_for_sampling.take();
        let color_targets = self.color_targets_to_transition.take();
        if !textures_to_transition.is_empty() || !color_targets.is_empty() {
            let mut encoder =
                self.wgpu.device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("Skia texture transition encoder"),
                });
            encoder.transition_resources(
                std::iter::empty(),
                textures_to_transition
                    .iter()
                    .map(|texture| (texture, wgpu::TextureUses::RESOURCE))
                    .chain(
                        color_targets
                            .iter()
                            .map(|texture| (texture, wgpu::TextureUses::COLOR_TARGET)),
                    )
                    .map(|(texture, state)| wgpu::TextureTransition {
                        texture,
                        selector: None,
                        state,
                    }),
            );
            commands.push(encoder.finish());
        }
        if !commands.is_empty() {
            self.wgpu.queue.submit(commands);
        }

        if gr_context.submit(None) {
            Ok(())
        } else {
            Err("Skia renderer: submitting the rendering to the GPU failed".into())
        }
    }
}

/// The wgpu stack a surface renders with.
///
/// [`SkiaSharedContext`] caches the one the first window created, so that later windows it can
/// serve reuse it instead of creating their own.
/// That cache holds a weak reference and every surface a strong one, so the resources go away
/// with the last surface using them.
/// Were they to outlive the surfaces, they'd be destroyed whenever the last renderer happens to
/// be dropped, and tearing a wgpu device down from a thread-local destructor aborts the process
/// on macOS, where the Metal backend needs an autorelease pool that is gone by then.
/// A window that is still shown owns its surface, so that case remains.
pub(crate) struct SharedWgpuState {
    instance: wgpu::Instance,
    adapter: wgpu::Adapter,
    device: wgpu::Device,
    queue: wgpu::Queue,
}

/// Whether `device` offers everything `settings` asks of it.
///
/// The instance and adapter parts of the settings are covered by
/// [`adapter_matches_graphics_api_request`].
#[cfg(feature = "unstable-wgpu-31")]
fn device_satisfies_settings(
    device: &wgpu::Device,
    settings: &i_slint_core::graphics::wgpu_31::api::WGPUSettings,
) -> bool {
    device.features().contains(settings.device_required_features)
        && settings.device_required_limits.check_limits(&device.limits())
}

fn adapter_matches_graphics_api_request(
    adapter: &wgpu::Adapter,
    requested_graphics_api: Option<&RequestedGraphicsAPI>,
) -> bool {
    let backend = adapter.get_info().backend;

    #[cfg_attr(slint_nightly_test, allow(non_exhaustive_omitted_patterns))]
    match requested_graphics_api {
        None => true,
        Some(RequestedGraphicsAPI::Metal) => backend == wgpu::Backend::Metal,
        Some(RequestedGraphicsAPI::Vulkan) => backend == wgpu::Backend::Vulkan,
        Some(RequestedGraphicsAPI::Direct3D) => backend == wgpu::Backend::Dx12,
        #[cfg(feature = "unstable-wgpu-31")]
        Some(RequestedGraphicsAPI::WGPU31(
            i_slint_core::graphics::wgpu_31::api::WGPUConfiguration::Automatic(settings),
        )) => {
            let backend_bit = match backend {
                wgpu::Backend::Vulkan => wgpu::Backends::VULKAN,
                wgpu::Backend::Metal => wgpu::Backends::METAL,
                wgpu::Backend::Dx12 => wgpu::Backends::DX12,
                wgpu::Backend::Gl => wgpu::Backends::GL,
                wgpu::Backend::BrowserWebGpu => wgpu::Backends::BROWSER_WEBGPU,
                _ => return false,
            };
            settings.backends.contains(backend_bit)
        }
        Some(_) => false,
    }
}

impl crate::Surface for WGPUSurface {
    fn new(
        shared_context: &SkiaSharedContext,
        window_handle: Arc<dyn raw_window_handle::HasWindowHandle + Send + Sync>,
        display_handle: Arc<dyn raw_window_handle::HasDisplayHandle + Send + Sync>,
        size: PhysicalWindowSize,
        requested_graphics_api: Option<RequestedGraphicsAPI>,
        transparent: bool,
    ) -> Result<Self, PlatformError> {
        let make_target = || -> Box<dyn wgpu::DisplayAndWindowHandle + 'static> {
            Box::new(WindowAndDisplayHandle(window_handle.clone(), display_handle.clone()))
        };

        #[cfg(feature = "unstable-wgpu-31")]
        let manual_configuration = matches!(
            &requested_graphics_api,
            Some(RequestedGraphicsAPI::WGPU31(
                i_slint_core::graphics::wgpu_31::api::WGPUConfiguration::Manual { .. }
            ))
        );
        #[cfg(not(feature = "unstable-wgpu-31"))]
        let manual_configuration = false;

        #[cfg(feature = "unstable-wgpu-31")]
        #[cfg_attr(slint_nightly_test, allow(non_exhaustive_omitted_patterns))]
        let requested_settings = match &requested_graphics_api {
            Some(RequestedGraphicsAPI::WGPU31(
                i_slint_core::graphics::wgpu_31::api::WGPUConfiguration::Automatic(settings),
            )) => Some(settings.clone()),
            _ => None,
        };

        // try to reuse old / shared graphics primitives from previous windows with matching
        // settings
        if !manual_configuration {
            let shared_state = shared_context.0.wgpu_31_state.borrow().upgrade();
            if let Some(shared) = shared_state {
                #[cfg(feature = "unstable-wgpu-31")]
                let settings_compatible = requested_settings
                    .as_ref()
                    .is_none_or(|settings| device_satisfies_settings(&shared.device, settings));
                #[cfg(not(feature = "unstable-wgpu-31"))]
                let settings_compatible = true;
                if settings_compatible
                    && adapter_matches_graphics_api_request(
                        &shared.adapter,
                        requested_graphics_api.as_ref(),
                    )
                    && let Ok(surface) = shared.instance.create_surface(make_target())
                    && shared.adapter.is_surface_supported(&surface)
                {
                    match Self::init_with_parts(shared, surface, size, transparent) {
                        Ok(surface) => return Ok(surface),
                        Err(err) => {
                            // The shared device may be lost. Drop it and start over.
                            i_slint_core::debug_log!(
                                "Failed to reuse the shared WGPU device: {err} . Re-initializing"
                            );
                            shared_context.0.wgpu_31_state.take();
                        }
                    }
                }
            }
        }

        let (instance, adapter, device, queue, surface) =
            i_slint_core::graphics::wgpu_31::init_instance_adapter_device_queue_surface(
                make_target(),
                requested_graphics_api,
                i_slint_core::graphics::wgpu_31::default_backends_to_avoid(),
            )?;
        let wgpu = Rc::new(SharedWgpuState { instance, adapter, device, queue });
        let new_surface = Self::init_with_parts(wgpu.clone(), surface, size, transparent)?;
        if !manual_configuration {
            *shared_context.0.wgpu_31_state.borrow_mut() = Rc::downgrade(&wgpu);
        }
        Ok(new_surface)
    }

    fn name(&self) -> &'static str {
        if self.surface.is_some() { "wgpu" } else { "wgpu-texture" }
    }

    fn resize_event(&self, size: PhysicalWindowSize) -> Result<(), PlatformError> {
        let mut surface_config_opt = self.surface_config.borrow_mut();
        let (Some(surface_config), Some(surface)) = (surface_config_opt.as_mut(), &self.surface)
        else {
            return Ok(());
        };

        // Skip reconfigure if size hasn't changed — DRM/KMS surfaces don't
        // support being reconfigured.
        if surface_config.width == size.width && surface_config.height == size.height {
            return Ok(());
        }

        {
            let gr_context = &mut self.gr_context.borrow_mut();
            // This is brute force, but for the lack of access to the fences this seems to work: Avoid any pending work so that
            // IDXGISwapChain::ResizeBuffers doesn't complain that the surface is still in use.
            gr_context
                .flush_submit_and_sync_cpu()
                .map_err(|err| format!("Skia renderer: {err}"))?;
        }

        surface_config.width = size.width;
        surface_config.height = size.height;

        surface.configure(&self.wgpu.device, surface_config);
        Ok(())
    }

    fn render(
        &self,
        _window: &Window,
        _size: PhysicalWindowSize,
        callback: &dyn Fn(
            &skia_safe::Canvas,
            Option<&mut skia_safe::gpu::DirectContext>,
            u8,
        ) -> Result<Option<DirtyRegion>, PlatformError>,
        pre_present_callback: &RefCell<Option<Box<dyn FnMut()>>>,
    ) -> Result<DrawOutcome, PlatformError> {
        let (Some(surface), Some(surface_config)) = (&self.surface, &*self.surface_config.borrow())
        else {
            return Err("WGPUSurface::render() called on offscreen surface".into());
        };

        let gr_context = &mut self.gr_context.borrow_mut();

        let frame = match surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(t) => t,
            wgpu::CurrentSurfaceTexture::Occluded => return Ok(DrawOutcome::Occluded),
            wgpu::CurrentSurfaceTexture::Timeout => return Ok(DrawOutcome::Timeout),
            wgpu::CurrentSurfaceTexture::Validation => {
                return Err("WGPU surface validation error in get_current_texture".into());
            }
            stale @ (wgpu::CurrentSurfaceTexture::Outdated
            | wgpu::CurrentSurfaceTexture::Suboptimal(_)
            | wgpu::CurrentSurfaceTexture::Lost) => {
                // Dropping the texture that `Suboptimal` carries discards whichever texture
                // the surface holds at that point, so it has to happen before acquiring the next.
                drop(stale);
                surface.configure(&self.wgpu.device, surface_config);
                match surface.get_current_texture() {
                    wgpu::CurrentSurfaceTexture::Success(t) => t,
                    _ => return Ok(DrawOutcome::Occluded),
                }
            }
        };

        // The first submission that uses the frame waits for the swapchain to hand it out,
        // which Skia's own submissions through the raw queue can't do.
        let mut encoder =
            self.wgpu.device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("Slint frame acquire"),
            });
        encoder.transition_resources(
            std::iter::empty(),
            std::iter::once(wgpu::TextureTransition {
                texture: &frame.texture,
                selector: None,
                state: wgpu::TextureUses::PRESENT,
            }),
        );
        self.wgpu.queue.submit(Some(encoder.finish()));

        let skia_surface = self.backend.make_swapchain_surface(gr_context, &frame.texture);

        let mut skia_surface = skia_surface
            .ok_or_else(|| PlatformError::from("Failed to create Skia surface from WGPU"))?;

        skia_surface.canvas().clear(skia_safe::Color::TRANSPARENT);
        callback(skia_surface.canvas(), Some(gr_context), 0)?;

        self.backend.release_swapchain_surface(gr_context, &mut skia_surface)?;

        self.flush_and_submit(gr_context)?;

        // SAFETY: Skia cleared the whole frame before drawing.
        // Otherwise `Queue::present` would clear it, since wgpu can't see Skia's writes.
        unsafe { frame.texture.mark_externally_initialized() };

        // `Queue::present` waits for wgpu's last submission that used the frame, not Skia's.
        // Without this one, that's the acquire submission above, which can complete first.
        // A submission after Skia's makes the presentation wait for Skia's work.
        let mut encoder =
            self.wgpu.device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("Skia present ordering encoder"),
            });
        encoder.transition_resources(
            std::iter::empty(),
            std::iter::once(wgpu::TextureTransition {
                texture: &frame.texture,
                selector: None,
                state: wgpu::TextureUses::PRESENT,
            }),
        );
        self.wgpu.queue.submit(Some(encoder.finish()));

        if let Some(pre_present_callback) = pre_present_callback.borrow_mut().as_mut() {
            pre_present_callback();
        }

        self.wgpu.queue.present(frame);

        Ok(DrawOutcome::Success)
    }

    fn bits_per_pixel(&self) -> Result<u8, PlatformError> {
        if let Some(surface_config) = &*self.surface_config.borrow() {
            Ok(match surface_config.format {
                wgpu_31::TextureFormat::Rgba8Unorm
                | wgpu_31::TextureFormat::Rgba8UnormSrgb
                | wgpu_31::TextureFormat::Bgra8Unorm
                | wgpu_31::TextureFormat::Bgra8UnormSrgb => 32,
                fmt => return Err(format!("Unsupported surface format {:#?}", fmt).into()),
            })
        } else {
            // All supported render-target formats (Rgba8Unorm, Bgra8Unorm, and sRGB variants) are 32bpp.
            Ok(32)
        }
    }

    #[cfg(feature = "unstable-wgpu-31")]
    fn with_graphics_api(&self, callback: &mut dyn FnMut(GraphicsAPI<'_>)) {
        let api = i_slint_core::graphics::create_graphics_api_wgpu_31(
            self.wgpu.instance.clone(),
            self.wgpu.device.clone(),
            self.wgpu.queue.clone(),
        );
        callback(api)
    }

    #[cfg(feature = "unstable-wgpu-31")]
    fn import_wgpu_texture(
        &self,
        canvas: &skia_safe::Canvas,
        any_wgpu_texture: &i_slint_core::graphics::WGPUTexture,
    ) -> Option<skia_safe::Image> {
        let texture: wgpu_31::Texture = match any_wgpu_texture {
            #[cfg(feature = "unstable-wgpu-31")]
            i_slint_core::graphics::WGPUTexture::WGPU31Texture(texture) => texture.clone(),
            // The enum's variants follow i-slint-core's `unstable-wgpu-*` features, which
            // another crate can enable without this one's — so a texture of a wgpu version
            // this surface wasn't built for can exist even when no arm above names it.
            #[allow(unreachable_patterns)]
            _ => return None,
        };

        // Skia won't submit commands right away, so remember the texture and transition before
        // submitting.
        self.sample_texture(&texture);

        self.backend.import_texture(canvas, texture, skia_safe::AlphaType::Unpremul)
    }

    fn presentation_may_use_transparency(&self) -> bool {
        self.surface_config.try_borrow().ok().is_some_and(|config| {
            config
                .as_ref()
                .is_some_and(|config| config.alpha_mode == wgpu::CompositeAlphaMode::PreMultiplied)
        })
    }

    fn render_snapshot(
        &self,
        size: PhysicalWindowSize,
        render_callback: &mut dyn FnMut(
            &skia_safe::Canvas,
            &mut skia_safe::gpu::DirectContext,
        ) -> Result<(), PlatformError>,
    ) -> Option<
        Result<
            i_slint_core::graphics::SharedPixelBuffer<i_slint_core::graphics::Rgba8Pixel>,
            PlatformError,
        >,
    > {
        // A rendering notifier taking a snapshot runs while `render()` holds the context.
        let gr_context = &mut *self.gr_context.try_borrow_mut().ok()?;
        Some(crate::render_snapshot_on_gpu(gr_context, size, &mut |canvas, gr_context| {
            render_callback(canvas, gr_context)?;
            self.flush_and_submit(gr_context)
        }))
    }

    fn set_transparent(&self, transparent: bool) -> Result<(), PlatformError> {
        // DXGI's `ResizeBuffers`, which wgpu uses to reconfigure a swap chain, can't change
        // its alpha mode.
        if self.wgpu.adapter.get_info().backend == wgpu::Backend::Dx12 {
            return Ok(());
        }
        let Some(mode) = composite_alpha_mode(transparent, &self.alpha_modes) else {
            return Ok(());
        };

        let mut surface_config_opt = self.surface_config.borrow_mut();
        let (Some(surface_config), Some(surface)) = (surface_config_opt.as_mut(), &self.surface)
        else {
            return Ok(());
        };
        if surface_config.alpha_mode != mode {
            surface_config.alpha_mode = mode;
            surface.configure(&self.wgpu.device, surface_config);
        }
        Ok(())
    }

    fn as_any(&self) -> &dyn core::any::Any {
        self
    }

    fn free_gpu_resources(&self) {
        self.gr_context.borrow_mut().free_gpu_resources();
    }
}

struct WindowAndDisplayHandle(
    Arc<dyn raw_window_handle::HasWindowHandle + Send + Sync>,
    Arc<dyn raw_window_handle::HasDisplayHandle + Send + Sync>,
);

impl raw_window_handle::HasWindowHandle for WindowAndDisplayHandle {
    fn window_handle(
        &self,
    ) -> Result<raw_window_handle::WindowHandle<'_>, raw_window_handle::HandleError> {
        self.0.window_handle()
    }
}

impl raw_window_handle::HasDisplayHandle for WindowAndDisplayHandle {
    fn display_handle(
        &self,
    ) -> Result<raw_window_handle::DisplayHandle<'_>, raw_window_handle::HandleError> {
        self.1.display_handle()
    }
}

pub(crate) enum Backend {
    #[cfg(target_vendor = "apple")]
    Metal,
    #[cfg(target_family = "windows")]
    Dx12,
    #[cfg(skia_wgpu_vulkan)]
    Vulkan {
        /// The family Skia has to hand the swapchain image back to, see
        /// [`Backend::release_swapchain_surface`].
        queue_family_index: u32,
    },
}

impl Backend {
    pub(crate) fn new(
        adapter: &wgpu::Adapter,
        _device: &wgpu::Device,
    ) -> Result<Self, PlatformError> {
        match adapter.get_info().backend {
            wgpu_31::Backend::Noop => {
                Err(PlatformError::from("Cannot use WGPU Noop backend with Skia"))
            }
            #[cfg(skia_wgpu_vulkan)]
            wgpu_31::Backend::Vulkan => Ok(Self::Vulkan {
                // SAFETY: `_device` is a Vulkan device, as the adapter's backend just said.
                queue_family_index: unsafe { vulkan::queue_family_index(_device) }.ok_or_else(
                    || {
                        PlatformError::from(
                            "Cannot query the queue family of the WGPU Vulkan device",
                        )
                    },
                )?,
            }),
            #[cfg(target_vendor = "apple")]
            wgpu_31::Backend::Metal => Ok(Self::Metal),
            #[cfg(target_family = "windows")]
            wgpu_31::Backend::Dx12 => Ok(Self::Dx12),
            other => Err(PlatformError::from(format!(
                "Unsupported WGPU backend for use with Skia: {}",
                other
            ))),
        }
    }

    pub(crate) fn make_context(
        &self,
        _adapter: &wgpu::Adapter,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
    ) -> Option<skia_safe::gpu::DirectContext> {
        match self {
            #[cfg(target_vendor = "apple")]
            Self::Metal => metal::make_metal_context(device, queue),
            #[cfg(target_family = "windows")]
            Self::Dx12 => unsafe { dx12::make_dx12_context(&_adapter, &device, &queue) },
            #[cfg(skia_wgpu_vulkan)]
            Self::Vulkan { .. } => unsafe { vulkan::make_vulkan_context(device, queue) },
        }
    }

    /// Wraps `texture` for Skia to draw into, as the color target
    /// [`WGPUSurface::transition_to_color_target`] made it.
    /// Pair every call with [`Self::release_surface`].
    pub(crate) fn make_surface(
        &self,
        gr_context: &mut skia_safe::gpu::DirectContext,
        texture: &wgpu::Texture,
    ) -> Option<skia_safe::Surface> {
        match self {
            #[cfg(target_vendor = "apple")]
            Self::Metal => unsafe { metal::make_metal_surface(gr_context, texture) },
            #[cfg(target_family = "windows")]
            Self::Dx12 => unsafe { dx12::make_dx12_surface(gr_context, texture) },
            #[cfg(skia_wgpu_vulkan)]
            Self::Vulkan { .. } => unsafe {
                vulkan::make_vulkan_surface(
                    gr_context,
                    texture,
                    skia_safe::gpu::vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
                )
            },
        }
    }

    /// Like [`Self::make_surface`], but for the swapchain image handed out by
    /// [`wgpu::Surface::get_current_texture`].
    ///
    /// wgpu returns surface textures to their `PRESENT` state at the end of every submission,
    /// so that is the layout Skia finds the image in, not the color-attachment one a plain
    /// render target is left in. Pair every call with [`Self::release_swapchain_surface`].
    pub(crate) fn make_swapchain_surface(
        &self,
        gr_context: &mut skia_safe::gpu::DirectContext,
        texture: &wgpu::Texture,
    ) -> Option<skia_safe::Surface> {
        match self {
            #[cfg(target_vendor = "apple")]
            Self::Metal => unsafe { metal::make_metal_surface(gr_context, texture) },
            #[cfg(target_family = "windows")]
            Self::Dx12 => unsafe { dx12::make_dx12_surface(gr_context, texture) },
            #[cfg(skia_wgpu_vulkan)]
            Self::Vulkan { .. } => unsafe {
                vulkan::make_vulkan_surface(
                    gr_context,
                    texture,
                    skia_safe::gpu::vk::ImageLayout::PRESENT_SRC_KHR,
                )
            },
        }
    }

    /// Hands a surface made by [`Self::make_swapchain_surface`] back in the state
    /// [`wgpu::Queue::present`] expects to find it in.
    pub(crate) fn release_swapchain_surface(
        &self,
        _gr_context: &mut skia_safe::gpu::DirectContext,
        _skia_surface: &mut skia_safe::Surface,
    ) -> Result<(), PlatformError> {
        match self {
            // Metal has no image layout for Skia to hand back.
            #[cfg(target_vendor = "apple")]
            Self::Metal => Ok(()),
            #[cfg(target_family = "windows")]
            Self::Dx12 => _gr_context
                .flush_surface_with_access(
                    _skia_surface,
                    skia_safe::surface::BackendSurfaceAccess::Present,
                    &Default::default(),
                )
                .map(drop)
                .map_err(|err| {
                    format!("Skia renderer: flushing for present failed: {err:?}").into()
                }),
            #[cfg(skia_wgpu_vulkan)]
            Self::Vulkan { queue_family_index } => vulkan::release_vulkan_surface(
                _gr_context,
                _skia_surface,
                skia_safe::gpu::vk::ImageLayout::PRESENT_SRC_KHR,
                *queue_family_index,
            ),
        }
    }

    /// Flushes the drawing into a surface made by [`Self::make_surface`], and hands the surface
    /// back as the color target wgpu records it as, whatever layouts Skia moved it through.
    pub(crate) fn release_surface(
        &self,
        _gr_context: &mut skia_safe::gpu::DirectContext,
        _skia_surface: &mut skia_safe::Surface,
    ) -> Result<(), PlatformError> {
        match self {
            // Metal and D3D12 have no image layout for Skia to hand back.
            #[cfg(target_vendor = "apple")]
            Self::Metal => flush_surface(_gr_context, _skia_surface),
            #[cfg(target_family = "windows")]
            Self::Dx12 => flush_surface(_gr_context, _skia_surface),
            #[cfg(skia_wgpu_vulkan)]
            Self::Vulkan { queue_family_index } => vulkan::release_vulkan_surface(
                _gr_context,
                _skia_surface,
                skia_safe::gpu::vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
                *queue_family_index,
            ),
        }
    }

    pub(crate) fn import_texture(
        &self,
        canvas: &skia_safe::Canvas,
        texture: wgpu::Texture,
        alpha_type: skia_safe::AlphaType,
    ) -> Option<skia_safe::Image> {
        match self {
            #[cfg(target_vendor = "apple")]
            Self::Metal => unsafe { metal::import_metal_texture(canvas, texture, alpha_type) },
            #[cfg(target_family = "windows")]
            Self::Dx12 => unsafe { dx12::import_dx12_texture(canvas, texture, alpha_type) },
            #[cfg(skia_wgpu_vulkan)]
            Self::Vulkan { .. } => unsafe {
                vulkan::import_vulkan_texture(canvas, texture, alpha_type)
            },
        }
    }
}

#[cfg(any(target_vendor = "apple", target_family = "windows"))]
fn flush_surface(
    gr_context: &mut skia_safe::gpu::DirectContext,
    skia_surface: &mut skia_safe::Surface,
) -> Result<(), PlatformError> {
    gr_context
        .flush_surface(skia_surface)
        .map(|_| ())
        .map_err(|err| format!("Skia renderer: {err}").into())
}
