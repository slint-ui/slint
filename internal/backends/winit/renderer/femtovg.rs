// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

// cSpell: ignore glcontext glprobe webglcontextlost webglcontextrestored
use std::rc::Rc;
#[cfg(any(supports_opengl, feature = "renderer-femtovg-wgpu"))]
use std::rc::Weak;
use std::sync::Arc;

#[cfg(feature = "renderer-femtovg-wgpu")]
use i_slint_core::graphics::RequestedGraphicsAPI;
#[cfg(supports_opengl)]
use i_slint_core::graphics::RequestedOpenGLVersion;
use i_slint_core::platform::PlatformError;
use i_slint_core::renderer::{DrawOutcome, Renderer};
#[cfg(supports_opengl)]
use i_slint_renderer_femtovg::{FemtoVGOpenGLRendererExt, opengl};
use i_slint_renderer_femtovg::{FemtoVGRenderer, FemtoVGRendererExt};

use winit::event_loop::ActiveEventLoop;
#[cfg(all(target_arch = "wasm32", supports_opengl))]
use winit::platform::web::WindowExtWeb;

use super::WinitCompatibleRenderer;

#[cfg(all(supports_opengl, not(target_arch = "wasm32")))]
mod glcontext;
#[cfg(all(supports_opengl, target_os = "windows"))]
mod glprobe;

#[cfg(all(supports_opengl, target_os = "windows"))]
const OPENGL_2_REQUIRED: &str = "The FemtoVG renderer requires an OpenGL 2.0 driver";

#[cfg(supports_opengl)]
pub struct GlutinFemtoVGRenderer {
    renderer: FemtoVGRenderer<opengl::OpenGLBackend>,
    _requested_opengl_version: Option<RequestedOpenGLVersion>,
    _shared_backend_data_weak: Weak<crate::SharedBackendData>,
}

#[cfg(supports_opengl)]
impl GlutinFemtoVGRenderer {
    pub fn new_suspended(
        shared_backend_data: &Rc<crate::SharedBackendData>,
    ) -> Result<Box<dyn WinitCompatibleRenderer>, PlatformError> {
        // Bail out before a window is created, so that the backend can still fall back to
        // another renderer (#13762).
        let requested_opengl_version = shared_backend_data
            .requested_graphics_api
            .as_ref()
            .map(RequestedOpenGLVersion::try_from)
            .transpose()?;
        #[cfg(target_os = "windows")]
        {
            let desktop_opengl_required =
                matches!(requested_opengl_version, Some(RequestedOpenGLVersion::OpenGL(_)));
            if !desktop_opengl_required && !glprobe::opengl_2_available() {
                return Err(OPENGL_2_REQUIRED.into());
            }
        }

        #[cfg(target_arch = "wasm32")]
        if !opengl::webgl2_available() {
            return Err(opengl::WEBGL2_REQUIRED.into());
        }

        Ok(Box::new(Self {
            renderer: FemtoVGRenderer::new_suspended(),
            _requested_opengl_version: requested_opengl_version,
            _shared_backend_data_weak: Rc::downgrade(shared_backend_data),
        }))
    }
}

#[cfg(supports_opengl)]
impl super::WinitCompatibleRenderer for GlutinFemtoVGRenderer {
    fn render(&self, _window: &i_slint_core::api::Window) -> Result<DrawOutcome, PlatformError> {
        self.renderer.render().map(|()| DrawOutcome::Success)
    }

    fn as_core_renderer(&self) -> &dyn Renderer {
        &self.renderer
    }

    fn resume(
        &self,
        active_event_loop: &dyn ActiveEventLoop,
        window_attributes: winit::window::WindowAttributes,
        _window_adapter_weak: std::rc::Weak<crate::winitwindowadapter::WinitWindowAdapter>,
    ) -> Result<Arc<dyn winit::window::Window>, PlatformError> {
        #[cfg(not(target_arch = "wasm32"))]
        let (winit_window, opengl_context) = glcontext::OpenGLContext::new_context(
            window_attributes,
            active_event_loop,
            self._requested_opengl_version.clone(),
        )?;

        #[cfg(target_arch = "wasm32")]
        let winit_window: Arc<dyn winit::window::Window> = active_event_loop
            .create_window(window_attributes)
            .map_err(|winit_os_error| {
                PlatformError::from(format!(
                    "FemtoVG Renderer: Could not create winit window wrapper for DOM canvas: {winit_os_error}"
                ))
            })?
            .into();

        #[cfg(target_family = "wasm")]
        let html_canvas: web_sys::HtmlCanvasElement = winit_window
            .canvas()
            .ok_or_else(|| "FemtoVG Renderer: winit didn't return a canvas")?
            .clone();

        self.renderer.set_opengl_context(
            #[cfg(not(target_arch = "wasm32"))]
            opengl_context,
            #[cfg(target_arch = "wasm32")]
            html_canvas.clone(),
        )?;

        #[cfg(target_family = "wasm")]
        self.setup_webgl_context_loss_handlers(winit_window.id(), html_canvas);

        Ok(winit_window)
    }

    fn suspend(&self) -> Result<(), PlatformError> {
        self.renderer.clear_graphics_context()
    }
}

#[cfg(all(supports_opengl, target_family = "wasm"))]
impl GlutinFemtoVGRenderer {
    fn setup_webgl_context_loss_handlers(
        &self,
        window_id: winit::window::WindowId,
        html_canvas: web_sys::HtmlCanvasElement,
    ) {
        use wasm_bindgen::JsCast;
        use wasm_bindgen::closure::Closure;

        let add_listener = |name, closure: Closure<dyn Fn(web_sys::WebGlContextEvent)>| {
            html_canvas
                .add_event_listener_with_callback(name, closure.as_ref().unchecked_ref())
                .unwrap();
            closure.forget();
        };

        add_listener(
            "webglcontextlost",
            Closure::wrap(Box::new({
                let shared_backend_data_weak = self._shared_backend_data_weak.clone();
                move |event: web_sys::WebGlContextEvent| {
                    let Some(window_adapter) = shared_backend_data_weak
                        .upgrade()
                        .and_then(|backend_data| backend_data.window_by_id(window_id))
                    else {
                        return;
                    };
                    i_slint_core::debug_log!(
                        "Slint: Suspending renderer due to WebGL context loss"
                    );
                    let this = (window_adapter.renderer() as &dyn std::any::Any)
                        .downcast_ref::<Self>()
                        .unwrap();
                    let _ = this.renderer.clear_graphics_context().ok();
                    // Preventing default is the way to make sure the browser sends a webglcontextrestored event
                    // when the context is back.
                    event.prevent_default();
                }
            }) as Box<dyn Fn(web_sys::WebGlContextEvent)>),
        );
        add_listener(
            "webglcontextrestored",
            Closure::wrap(Box::new({
                let shared_backend_data_weak = self._shared_backend_data_weak.clone();
                let html_canvas = html_canvas.clone();
                move |_event: web_sys::WebGlContextEvent| {
                    let Some(window_adapter) = shared_backend_data_weak
                        .upgrade()
                        .and_then(|backend_data| backend_data.window_by_id(window_id))
                    else {
                        return;
                    };
                    i_slint_core::debug_log!(
                        "Slint: Restoring renderer due to WebGL context restoration"
                    );
                    let this = (window_adapter.renderer() as &dyn std::any::Any)
                        .downcast_ref::<Self>()
                        .unwrap();
                    if this.renderer.set_opengl_context(html_canvas.clone()).is_ok() {
                        use i_slint_core::platform::WindowAdapter;
                        window_adapter.request_redraw();
                        let _ = window_adapter.draw().ok();
                    }
                }
            }) as Box<dyn Fn(web_sys::WebGlContextEvent)>),
        );
    }
}

#[cfg(feature = "renderer-femtovg-wgpu")]
fn wgpu_backends_to_avoid() -> i_slint_core::graphics::wgpu_31::wgpu::Backends {
    // On WASM keep GL so wgpu can fall through to WebGL when WebGPU is missing.
    #[cfg(not(target_arch = "wasm32"))]
    {
        i_slint_core::graphics::wgpu_31::default_backends_to_avoid()
    }
    #[cfg(target_arch = "wasm32")]
    {
        i_slint_core::graphics::wgpu_31::wgpu::Backends::empty()
    }
}

#[cfg(feature = "renderer-femtovg-wgpu")]
pub struct WGPUFemtoVGRenderer {
    renderer: FemtoVGRenderer<i_slint_renderer_femtovg::wgpu::WGPUBackend>,
    requested_graphics_api: Option<RequestedGraphicsAPI>,
    /// The window and adapter of the last `resume`, to set wgpu up again after a device loss.
    surface_window: std::cell::RefCell<
        Option<(
            Arc<dyn winit::window::Window>,
            Weak<crate::winitwindowadapter::WinitWindowAdapter>,
        )>,
    >,
    transparent: std::cell::Cell<bool>,
    /// Set when the current device is lost. Each device gets its own flag.
    device_lost: std::cell::RefCell<Arc<std::sync::atomic::AtomicBool>>,
}

#[cfg(feature = "renderer-femtovg-wgpu")]
impl WGPUFemtoVGRenderer {
    pub fn new_suspended(
        shared_backend_data: &Rc<crate::SharedBackendData>,
    ) -> Result<Box<dyn WinitCompatibleRenderer>, PlatformError> {
        if !i_slint_core::graphics::wgpu_31::any_wgpu31_adapters_with_gpu(
            shared_backend_data.requested_graphics_api.clone(),
            wgpu_backends_to_avoid(),
        ) {
            return Err(PlatformError::from("WGPU: No GPU adapters found"));
        }
        Ok(Box::new(Self {
            renderer: FemtoVGRenderer::<i_slint_renderer_femtovg::wgpu::WGPUBackend>::new_suspended(
            ),
            requested_graphics_api: shared_backend_data.requested_graphics_api.clone(),
            surface_window: Default::default(),
            transparent: Default::default(),
            device_lost: Default::default(),
        }))
    }

    /// Creates the wgpu instance, adapter, device, and surface for `winit_window`,
    /// asynchronously on wasm.
    fn init_wgpu(
        &self,
        winit_window: Arc<dyn winit::window::Window>,
        window_adapter_weak: Weak<crate::winitwindowadapter::WinitWindowAdapter>,
    ) -> Result<(), PlatformError> {
        let context = {
            let window_adapter = window_adapter_weak.upgrade().ok_or_else(|| {
                PlatformError::from("Cannot initialize wgpu: window adapter is destroyed")
            })?;
            use i_slint_core::platform::WindowAdapter;
            i_slint_core::window::WindowInner::from_pub(window_adapter.window()).context().clone()
        };

        let device_lost = Arc::new(std::sync::atomic::AtomicBool::new(false));
        *self.device_lost.borrow_mut() = device_lost.clone();

        let window_handle = Box::new(winit_window.clone())
            as Box<dyn i_slint_core::graphics::wgpu_31::wgpu::DisplayAndWindowHandle>;
        let transparent = self.transparent.get();

        i_slint_core::graphics::wgpu_31::init_instance_adapter_device_queue_surface_then(
            &context,
            window_handle,
            self.requested_graphics_api.clone(),
            wgpu_backends_to_avoid(),
            move |instance, adapter, device, queue, surface| {
                // The callback outlives the device on wasm, so it mustn't keep the window alive.
                let window_weak = Arc::downgrade(&winit_window);
                device.set_device_lost_callback(move |_reason, message| {
                    i_slint_core::debug_log!("Slint: WGPU device lost: {message}");
                    device_lost.store(true, std::sync::atomic::Ordering::Relaxed);
                    if let Some(window) = window_weak.upgrade() {
                        window.request_redraw();
                    }
                });
                finalize_wgpu_init(
                    &window_adapter_weak,
                    &winit_window,
                    instance,
                    adapter,
                    device,
                    queue,
                    surface,
                    transparent,
                )?;
                #[cfg(target_arch = "wasm32")]
                i_slint_core::debug_log!("Slint: Using FemtoVG WGPU renderer");
                Ok(())
            },
        )
    }
}

#[cfg(feature = "renderer-femtovg-wgpu")]
impl WinitCompatibleRenderer for WGPUFemtoVGRenderer {
    #[cfg(target_os = "macos")]
    fn set_transparent(&self, transparent: bool) -> Result<(), PlatformError> {
        self.transparent.set(transparent);
        self.renderer.set_transparent(transparent);
        Ok(())
    }

    fn render(&self, window: &i_slint_core::api::Window) -> Result<DrawOutcome, PlatformError> {
        self.renderer.poll_device();
        if self.device_lost.borrow().load(std::sync::atomic::Ordering::Relaxed) {
            // Every resource of the lost device is unusable, so start over like `resume`.
            self.renderer.clear_graphics_context()?;
            if matches!(
                self.requested_graphics_api,
                Some(RequestedGraphicsAPI::WGPU31(
                    i_slint_core::graphics::wgpu_31::api::WGPUConfiguration::Manual { .. }
                ))
            ) {
                return Err("The WGPU device provided by the application was lost".into());
            }
            let surface_window = self.surface_window.borrow().clone();
            if let Some((winit_window, window_adapter_weak)) = surface_window {
                self.init_wgpu(winit_window, window_adapter_weak)?;
            }
            return Ok(DrawOutcome::Skipped);
        }
        // Use the Ext entry point so we get the `DrawOutcome` back without changing
        // `FemtoVGRenderer::render`'s public `Result<(), _>` signature.
        self.renderer.render_transformed(0., (0., 0.), window.size())
    }

    fn as_core_renderer(&self) -> &dyn Renderer {
        &self.renderer
    }

    fn suspend(&self) -> Result<(), PlatformError> {
        // Also releases the winit window the callback holds on to.
        self.renderer.set_pre_present_callback(None);
        self.surface_window.borrow_mut().take();
        self.renderer.clear_graphics_context()
    }

    #[cfg(target_os = "windows")]
    fn presentation_may_use_transparency(&self) -> bool {
        self.renderer.presentation_may_use_transparency()
    }

    fn resume(
        &self,
        active_event_loop: &dyn ActiveEventLoop,
        window_attributes: winit::window::WindowAttributes,
        window_adapter_weak: std::rc::Weak<crate::winitwindowadapter::WinitWindowAdapter>,
    ) -> Result<Arc<dyn winit::window::Window>, PlatformError> {
        self.transparent.set(window_attributes.transparent);
        let winit_window = super::create_window(active_event_loop, window_attributes, "FemtoVG")?;

        *self.surface_window.borrow_mut() =
            Some((winit_window.clone(), window_adapter_weak.clone()));
        self.init_wgpu(winit_window.clone(), window_adapter_weak)?;

        self.renderer.set_pre_present_callback(Some(Box::new({
            let winit_window = winit_window.clone();
            move || winit_window.pre_present_notify()
        })));

        Ok(winit_window)
    }
}

#[cfg(feature = "renderer-femtovg-wgpu")]
fn finalize_wgpu_init(
    window_adapter_weak: &std::rc::Weak<crate::winitwindowadapter::WinitWindowAdapter>,
    winit_window: &Arc<dyn winit::window::Window>,
    instance: i_slint_core::graphics::wgpu_31::wgpu::Instance,
    adapter: i_slint_core::graphics::wgpu_31::wgpu::Adapter,
    device: i_slint_core::graphics::wgpu_31::wgpu::Device,
    queue: i_slint_core::graphics::wgpu_31::wgpu::Queue,
    surface: i_slint_core::graphics::wgpu_31::wgpu::Surface<'static>,
    transparent: bool,
) -> Result<(), PlatformError> {
    let Some(window_adapter) = window_adapter_weak.upgrade() else {
        return Ok(());
    };

    let this = (window_adapter.renderer() as &dyn std::any::Any)
        .downcast_ref::<WGPUFemtoVGRenderer>()
        .unwrap();

    let slint_size =
        crate::winitwindowadapter::physical_size_to_slint(&winit_window.surface_size());
    this.renderer.configure_surface_from_init_result(
        instance,
        adapter,
        device,
        queue,
        surface,
        slint_size,
        transparent,
    );

    use i_slint_core::platform::WindowAdapter;
    window_adapter.request_redraw();
    Ok(())
}
