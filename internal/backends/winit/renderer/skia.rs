// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

use std::rc::Rc;
use std::sync::Arc;

use crate::winitwindowadapter::physical_size_to_slint;
use i_slint_core::graphics::RequestedGraphicsAPI;
use i_slint_core::platform::PlatformError;
use i_slint_core::renderer::DrawOutcome;
use i_slint_renderer_skia::SkiaRenderer;

pub struct WinitSkiaRenderer {
    renderer: SkiaRenderer,
    requested_graphics_api: Option<RequestedGraphicsAPI>,
    /// In the browser, sets up wgpu for Skia Graphite. The software renderer has none.
    #[cfg(target_family = "wasm")]
    wgpu: Option<super::wgpu_setup::WgpuSetup>,
}

impl WinitSkiaRenderer {
    pub fn new_suspended(
        shared_backend_data: &Rc<crate::SharedBackendData>,
    ) -> Result<Box<dyn super::WinitCompatibleRenderer>, PlatformError> {
        core::cfg_select! {
            skia_software_only => {
                Self::new_software_suspended(shared_backend_data)
            }
            _ => {
                Ok(Box::new(Self {
                    renderer: SkiaRenderer::default(&shared_backend_data.skia_context),
                    requested_graphics_api: shared_backend_data.requested_graphics_api.clone(),
                    #[cfg(target_family = "wasm")]
                    wgpu: Some(super::wgpu_setup::WgpuSetup::new(
                        shared_backend_data.requested_graphics_api.clone(),
                        // Keep WebGL2 for browsers without WebGPU.
                        i_slint_core::graphics::wgpu_31::wgpu::Backends::empty(),
                        install_graphite_surface,
                    )),
                }))
            }
        }
    }

    #[cfg(not(target_os = "android"))]
    pub fn new_software_suspended(
        shared_backend_data: &Rc<crate::SharedBackendData>,
    ) -> Result<Box<dyn super::WinitCompatibleRenderer>, PlatformError> {
        if shared_backend_data.requested_graphics_api.is_some() {
            return Err(
                "The Skia software renderer doesn't support a graphics API selection".into()
            );
        }
        Ok(Box::new(Self {
            renderer: SkiaRenderer::default_software(&shared_backend_data.skia_context),
            requested_graphics_api: None,
            #[cfg(target_family = "wasm")]
            wgpu: None,
        }))
    }

    #[cfg(skia_opengl)]
    pub fn new_opengl_suspended(
        shared_backend_data: &Rc<crate::SharedBackendData>,
    ) -> Result<Box<dyn super::WinitCompatibleRenderer>, PlatformError> {
        if let Some(api) = &shared_backend_data.requested_graphics_api {
            i_slint_core::graphics::RequestedOpenGLVersion::try_from(api)?;
        }
        Ok(Box::new(Self {
            renderer: SkiaRenderer::default_opengl(&shared_backend_data.skia_context),
            requested_graphics_api: shared_backend_data.requested_graphics_api.clone(),
        }))
    }

    #[cfg(supports_metal)]
    pub fn new_metal_suspended(
        shared_backend_data: &Rc<crate::SharedBackendData>,
    ) -> Result<Box<dyn super::WinitCompatibleRenderer>, PlatformError> {
        Ok(Box::new(Self {
            renderer: SkiaRenderer::default_metal(&shared_backend_data.skia_context),
            requested_graphics_api: shared_backend_data.requested_graphics_api.clone(),
        }))
    }

    #[cfg(supports_vulkan)]
    pub fn new_vulkan_suspended(
        shared_backend_data: &Rc<crate::SharedBackendData>,
    ) -> Result<Box<dyn super::WinitCompatibleRenderer>, PlatformError> {
        Ok(Box::new(Self {
            renderer: SkiaRenderer::default_vulkan(&shared_backend_data.skia_context),
            requested_graphics_api: shared_backend_data.requested_graphics_api.clone(),
        }))
    }

    #[cfg(supports_direct3d)]
    pub fn new_direct3d_suspended(
        shared_backend_data: &Rc<crate::SharedBackendData>,
    ) -> Result<Box<dyn super::WinitCompatibleRenderer>, PlatformError> {
        Ok(Box::new(Self {
            renderer: SkiaRenderer::default_direct3d(&shared_backend_data.skia_context),
            requested_graphics_api: shared_backend_data.requested_graphics_api.clone(),
        }))
    }

    #[cfg(skia_wgpu_30)]
    pub fn new_wgpu_30_suspended(
        shared_backend_data: &Rc<crate::SharedBackendData>,
    ) -> Result<Box<dyn super::WinitCompatibleRenderer>, PlatformError> {
        Ok(Box::new(Self {
            renderer: SkiaRenderer::default_wgpu_30(&shared_backend_data.skia_context),
            requested_graphics_api: shared_backend_data.requested_graphics_api.clone(),
        }))
    }

    #[cfg(skia_wgpu_31)]
    pub fn new_wgpu_31_suspended(
        shared_backend_data: &Rc<crate::SharedBackendData>,
    ) -> Result<Box<dyn super::WinitCompatibleRenderer>, PlatformError> {
        Ok(Box::new(Self {
            renderer: SkiaRenderer::default_wgpu_31(&shared_backend_data.skia_context),
            requested_graphics_api: shared_backend_data.requested_graphics_api.clone(),
        }))
    }

    pub fn factory_for_graphics_api(
        requested_graphics_api: Option<&RequestedGraphicsAPI>,
    ) -> Result<
        fn(
            &Rc<crate::SharedBackendData>,
        ) -> Result<Box<dyn crate::WinitCompatibleRenderer>, PlatformError>,
        PlatformError,
    > {
        match requested_graphics_api {
            Some(api) => {
                match api {
                    RequestedGraphicsAPI::OpenGL(_) => {
                        #[cfg(skia_opengl)]
                        return Ok(Self::new_opengl_suspended);
                        #[cfg(not(skia_opengl))]
                        return Err(format!(
                            "OpenGL rendering requested but Skia doesn't support it on iOS and in the browser"
                        )
                        .into());
                    }
                    RequestedGraphicsAPI::Metal => {
                        #[cfg(supports_metal)]
                        return Ok(Self::new_metal_suspended);
                        #[cfg(not(target_vendor = "apple"))]
                        return Err("Metal rendering requested but this is only supported on Apple platforms".to_string().into());
                        #[cfg(all(target_vendor = "apple", not(supports_metal)))]
                        return Err("Metal rendering requested but renderer-skia is not enabled"
                            .to_string()
                            .into());
                    }
                    RequestedGraphicsAPI::Vulkan => {
                        #[cfg(supports_vulkan)]
                        return Ok(Self::new_vulkan_suspended);
                        #[cfg(not(supports_vulkan))]
                        return Err(
                            "Vulkan rendering requested but renderer-skia-vulkan is not enabled"
                                .to_string()
                                .into(),
                        );
                    }
                    RequestedGraphicsAPI::Direct3D => {
                        #[cfg(supports_direct3d)]
                        return Ok(Self::new_direct3d_suspended);
                        #[cfg(not(target_family = "windows"))]
                        return Err(
                            "Direct3D rendering requested but this is only supported on Windows"
                                .to_string()
                                .into(),
                        );
                        #[cfg(all(target_family = "windows", not(supports_direct3d)))]
                        return Err(
                            "Direct3D rendering requested but renderer-skia is not enabled"
                                .to_string()
                                .into(),
                        );
                    }
                    #[cfg(skia_wgpu_30)]
                    RequestedGraphicsAPI::WGPU30(..) => Ok(Self::new_wgpu_30_suspended),
                    #[cfg(all(feature = "unstable-wgpu-31", skia_wgpu_31))]
                    RequestedGraphicsAPI::WGPU31(..) => Ok(Self::new_wgpu_31_suspended),
                    // The enum's variants follow i-slint-core's `unstable-wgpu-*` features, which
                    // another crate can enable without this one's.
                    #[allow(unreachable_patterns)]
                    _ => Err("The requested WGPU version is not enabled in the winit backend"
                        .to_string()
                        .into()),
                }
            }
            None => Ok(Self::new_suspended),
        }
    }
}

impl super::WinitCompatibleRenderer for WinitSkiaRenderer {
    fn render(&self, _window: &i_slint_core::api::Window) -> Result<DrawOutcome, PlatformError> {
        #[cfg(target_family = "wasm")]
        if let Some(wgpu) = &self.wgpu
            && wgpu.is_device_lost()
        {
            // Releases the Graphite surface, whose resources belong to the lost device.
            self.renderer.suspend()?;
            return wgpu.recover();
        }
        self.renderer.render()
    }

    fn as_core_renderer(&self) -> &dyn i_slint_core::renderer::Renderer {
        &self.renderer
    }

    fn suspend(&self) -> Result<(), PlatformError> {
        self.renderer.set_pre_present_callback(None);
        #[cfg(target_family = "wasm")]
        if let Some(wgpu) = &self.wgpu {
            wgpu.suspend();
        }
        self.renderer.suspend()
    }

    // GPU work that iOS rejected while the app was in the background leaves stale atlas entries.
    #[cfg(target_os = "ios")]
    fn occluded(&self, occluded: bool) {
        if !occluded {
            self.renderer.free_gpu_resources();
        }
    }

    #[cfg(target_os = "windows")]
    fn presentation_may_use_transparency(&self) -> bool {
        self.renderer.presentation_may_use_transparency()
    }

    #[cfg(target_os = "macos")]
    fn set_transparent(&self, transparent: bool) -> Result<(), PlatformError> {
        self.renderer.set_transparent(transparent)
    }

    fn resume(
        &self,
        active_event_loop: &dyn winit::event_loop::ActiveEventLoop,
        window_attributes: winit::window::WindowAttributes,
        window_adapter_weak: std::rc::Weak<crate::winitwindowadapter::WinitWindowAdapter>,
    ) -> Result<Arc<dyn winit::window::Window>, PlatformError> {
        let transparent = window_attributes.transparent;
        let winit_window = super::create_window(active_event_loop, window_attributes, "Skia")?;

        self.renderer.set_pre_present_callback(Some(Box::new({
            let winit_window = winit_window.clone();
            move || {
                winit_window.pre_present_notify();
            }
        })));

        #[cfg(target_family = "wasm")]
        if let Some(wgpu) = &self.wgpu {
            wgpu.resume(winit_window.clone(), window_adapter_weak)?;
            return Ok(winit_window);
        }
        let _ = window_adapter_weak;

        let size = winit_window.surface_size();

        // The renderer keeps a sized handle, so wrap the unsized one.
        let arc_of_arc = Arc::new(winit_window.clone());

        self.renderer.set_window_handle(
            arc_of_arc.clone(),
            arc_of_arc,
            physical_size_to_slint(&size),
            self.requested_graphics_api.clone(),
            transparent,
        )?;

        Ok(winit_window)
    }
}

/// Hands Skia a Graphite surface for the wgpu objects of the browser window.
#[cfg(target_family = "wasm")]
fn install_graphite_surface(
    window_adapter: &crate::winitwindowadapter::WinitWindowAdapter,
    parts: super::wgpu_setup::WgpuParts,
) -> Result<(), PlatformError> {
    i_slint_core::debug_log!(
        "Slint: Using Skia Graphite renderer on {:?}",
        parts.adapter.get_info().backend
    );
    let surface =
        i_slint_renderer_skia::graphite_wgpu_31_surface::GraphiteWGPUSurface::from_wgpu_surface(
            parts.instance,
            &parts.adapter,
            parts.device,
            parts.queue,
            parts.surface,
            parts.size,
        )?;
    let this = (window_adapter.renderer() as &dyn std::any::Any)
        .downcast_ref::<WinitSkiaRenderer>()
        .unwrap();
    this.renderer.set_surface(Box::new(surface));
    Ok(())
}
