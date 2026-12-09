// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

// cSpell: ignore dmabuf drmoutput fullscreenwindowadapter
#![doc = include_str!("README.md")]
#![doc(html_logo_url = "https://slint.dev/logo/slint-logo-square-light.svg")]

#[cfg(target_os = "linux")]
mod fullscreenwindowadapter;

#[cfg(target_os = "linux")]
use std::os::fd::OwnedFd;

#[cfg(target_os = "linux")]
pub(crate) struct DeviceOpener<'a> {
    opener: Box<
        dyn Fn(
                &std::path::Path,
            ) -> Result<std::rc::Rc<OwnedFd>, i_slint_core::platform::PlatformError>
            + 'a,
    >,
    lease_fd: Option<std::rc::Rc<OwnedFd>>,
}

#[cfg(target_os = "linux")]
impl<'a> DeviceOpener<'a> {
    pub(crate) fn new(
        opener: impl Fn(
            &std::path::Path,
        ) -> Result<std::rc::Rc<OwnedFd>, i_slint_core::platform::PlatformError>
        + 'a,
        lease_fd: Option<std::rc::Rc<OwnedFd>>,
    ) -> Self {
        Self { opener: Box::new(opener), lease_fd }
    }

    #[cfg_attr(not(feature = "drm"), allow(dead_code))]
    pub(crate) fn open(
        &self,
        path: &std::path::Path,
    ) -> Result<std::rc::Rc<OwnedFd>, i_slint_core::platform::PlatformError> {
        (self.opener)(path)
    }

    #[cfg_attr(not(feature = "drm"), allow(dead_code))]
    pub(crate) fn lease_fd(&self) -> Option<std::rc::Rc<OwnedFd>> {
        self.lease_fd.clone()
    }
}

#[cfg(all(target_os = "linux", feature = "drm"))]
mod drmoutput;

// A test build of this crate also links the library build through the `slint` dev-dependency,
// and two copies of the `#[no_mangle]` wrappers don't link.
#[cfg(all(
    target_os = "linux",
    feature = "dlopen",
    not(test),
    any(feature = "libinput", feature = "gbm")
))]
mod dlopen;

#[cfg(target_os = "linux")]
mod display;

#[cfg(target_os = "linux")]
mod renderer {
    use i_slint_core::platform::PlatformError;

    use crate::fullscreenwindowadapter::FullscreenRenderer;

    #[cfg(enable_skia)]
    pub mod skia;

    #[cfg(gbm_dmabuf)]
    pub mod dmabuf;
    #[cfg(feature = "renderer-femtovg")]
    pub mod femtovg;
    #[cfg(feature = "renderer-femtovg-wgpu")]
    pub mod femtovg_dmabuf;
    #[cfg(feature = "renderer-femtovg-wgpu")]
    pub mod femtovg_wgpu;
    #[cfg(gbm_dmabuf)]
    mod planes;
    #[cfg(gbm_dmabuf)]
    mod planes_log;
    #[cfg(skia_wgpu_31)]
    pub mod skia_dmabuf;

    #[cfg(feature = "renderer-software")]
    pub mod sw;
    #[cfg(feature = "renderer-vello")]
    pub mod vello;

    pub fn try_skia_then_femtovg_then_software(
        device_opener: &crate::DeviceOpener,
        requested_graphics_api: Option<&i_slint_core::graphics::RequestedGraphicsAPI>,
    ) -> Result<Box<dyn FullscreenRenderer>, PlatformError> {
        #[allow(unused)]
        type FactoryFn = fn(
            &crate::DeviceOpener,
            Option<&i_slint_core::graphics::RequestedGraphicsAPI>,
        ) -> Result<Box<(dyn FullscreenRenderer)>, PlatformError>;

        let renderers = [
            #[cfg(enable_skia)]
            (
                "Skia",
                skia::SkiaRendererAdapter::new_try_wgpu_then_opengl_then_software as FactoryFn,
            ),
            #[cfg(feature = "renderer-femtovg")]
            ("FemtoVG", femtovg::FemtoVGRendererAdapter::new as FactoryFn),
            #[cfg(feature = "renderer-femtovg-wgpu")]
            ("FemtoVG wgpu", femtovg_wgpu::FemtoVGWgpuRendererAdapter::new as FactoryFn),
            #[cfg(feature = "renderer-vello")]
            ("vello", vello::VelloRendererAdapter::new as FactoryFn),
            #[cfg(feature = "renderer-software")]
            ("Software", sw::SoftwareRendererAdapter::new as FactoryFn),
            ("", |_, _| Err(PlatformError::NoPlatform)),
        ];

        let mut renderer_errors: Vec<String> = Vec::new();
        for (name, factory) in renderers {
            match factory(device_opener, requested_graphics_api) {
                Ok(renderer) => return Ok(renderer),
                Err(err) => {
                    renderer_errors.push(if !name.is_empty() {
                        format!("Error from {} renderer: {}", name, err)
                    } else {
                        "No renderers configured.".into()
                    });
                }
            }
        }

        Err(PlatformError::Other(format!(
            "Could not initialize any renderer for LinuxKMS backend.\n{}",
            renderer_errors.join("\n")
        )))
    }
}

#[cfg(target_os = "linux")]
mod calloop_backend;

#[cfg(target_os = "linux")]
use calloop_backend::*;

#[cfg(not(target_os = "linux"))]
mod noop_backend;
use i_slint_core::api::PlatformError;
#[cfg(not(target_os = "linux"))]
use noop_backend::*;

#[derive(Default)]
pub struct BackendBuilder {
    pub(crate) renderer_name: Option<String>,
    pub(crate) requested_graphics_api: Option<i_slint_core::graphics::RequestedGraphicsAPI>,
    #[cfg(all(target_os = "linux", feature = "libinput"))]
    pub(crate) libinput_event_hook: Option<Box<dyn Fn(&input::Event) -> bool>>,
    #[cfg(target_os = "linux")]
    pub(crate) drm_lease_fd: Option<OwnedFd>,
}

impl BackendBuilder {
    pub fn with_renderer_name(mut self, name: String) -> Self {
        self.renderer_name = Some(name);
        self
    }

    pub fn request_graphics_api(
        mut self,
        graphics_api: i_slint_core::graphics::RequestedGraphicsAPI,
    ) -> Self {
        self.requested_graphics_api = Some(graphics_api);
        self
    }

    #[cfg(all(target_os = "linux", feature = "libinput"))]
    pub fn with_libinput_event_hook(
        mut self,
        event_hook: Box<dyn Fn(&input::Event) -> bool>,
    ) -> Self {
        self.libinput_event_hook = Some(event_hook);
        self
    }

    /// Render on the leased DRM device `fd` instead of opening a card from `/dev/dri`.
    /// Wins over `SLINT_DRM_LEASE_FD` and `SLINT_DRM_LEASE_NAME`.
    #[cfg(target_os = "linux")]
    pub fn with_drm_lease_fd(mut self, fd: OwnedFd) -> Self {
        self.drm_lease_fd = Some(fd);
        self
    }

    pub fn build(self) -> Result<Backend, PlatformError> {
        Backend::build(self)
    }
}

#[doc(hidden)]
pub type NativeWidgets = ();
#[doc(hidden)]
pub type NativeGlobals = ();
#[doc(hidden)]
pub const HAS_NATIVE_STYLE: bool = false;
#[doc(hidden)]
pub mod native_widgets {}
