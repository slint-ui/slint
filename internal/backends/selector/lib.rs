// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

#![doc = include_str!("README.md")]
#![doc(html_logo_url = "https://slint.dev/logo/slint-logo-square-light.svg")]
#![cfg_attr(
    not(any(
        feature = "i-slint-backend-qt",
        feature = "i-slint-backend-winit",
        feature = "i-slint-backend-linuxkms"
    )),
    no_std
)]
#![allow(unused)]

extern crate alloc;

use alloc::boxed::Box;
pub use i_slint_core::SlintContext;
/// Invoked with an error message by generated code that needs the Qt widgets.
#[cfg(not(no_qt))]
pub use i_slint_core::feature_available as required_native_style;
#[cfg(no_qt)]
pub use i_slint_core::feature_missing as required_native_style;
use i_slint_core::platform::Platform;
use i_slint_core::platform::PlatformError;

fn ensure_requested_backend_available(event_loop: &str) -> Result<(), PlatformError> {
    #[cfg(not(all(feature = "mcp", supports_headless)))]
    if event_loop == "headless" {
        return Err(
            "headless backend is not available in this build; recompile the application with Slint's \"mcp\" feature enabled"
                .into(),
        );
    }
    Ok(())
}

#[cfg(all(feature = "i-slint-backend-qt", not(no_qt), not(target_os = "android")))]
fn create_qt_backend() -> Result<Box<dyn Platform + 'static>, PlatformError> {
    Ok(Box::new(default_backend::Backend::new()))
}

#[cfg(all(feature = "i-slint-backend-winit", not(target_os = "android")))]
fn create_winit_backend() -> Result<Box<dyn Platform + 'static>, PlatformError> {
    Ok(Box::new(i_slint_backend_winit::Backend::new()?))
}

#[cfg(all(feature = "i-slint-backend-linuxkms", target_os = "linux"))]
fn create_linuxkms_backend() -> Result<Box<dyn Platform + 'static>, PlatformError> {
    Ok(Box::new(i_slint_backend_linuxkms::BackendBuilder::default().build()?))
}

#[cfg(all(feature = "mcp", supports_headless))]
fn create_headless_backend(renderer: &str) -> Result<Box<dyn Platform + 'static>, PlatformError> {
    Ok(Box::new(i_slint_backend_testing::TestingBackend::new(
        i_slint_backend_testing::TestingBackendOptions {
            mock_time: false,
            threading: true,
            renderer_name: Some(renderer.into()),
        },
    )))
}

core::cfg_select! {
    target_os = "android" => {
        const DEFAULT_BACKEND_NAME: &str = "";
    }
    all(feature = "i-slint-backend-qt", not(no_qt)) => {
        use i_slint_backend_qt as default_backend;
        const DEFAULT_BACKEND_NAME: &str = "qt";
    }
    feature = "i-slint-backend-winit" => {
        use i_slint_backend_winit as default_backend;
        const DEFAULT_BACKEND_NAME: &str = "winit";
    }
    all(feature = "i-slint-backend-linuxkms", target_os = "linux") => {
        use i_slint_backend_linuxkms as default_backend;
        const DEFAULT_BACKEND_NAME: &str = "linuxkms";
    }
    _ => {
        const DEFAULT_BACKEND_NAME: &str = "";
    }
}

core::cfg_select! {
    all(not(target_os = "android"), any(
        all(feature = "i-slint-backend-qt", not(no_qt)),
        feature = "i-slint-backend-winit",
        all(feature = "i-slint-backend-linuxkms", target_os = "linux")
    )) => {
        fn create_default_backend() -> Result<Box<dyn Platform + 'static>, PlatformError> {
            use alloc::borrow::Cow;

            let backends = [
                #[cfg(all(feature = "i-slint-backend-qt", not(no_qt)))]
                ("Qt", create_qt_backend as fn() -> Result<Box<(dyn Platform + 'static)>, PlatformError>),
                #[cfg(feature = "i-slint-backend-winit")]
                ("Winit", create_winit_backend as fn() -> Result<Box<(dyn Platform + 'static)>, PlatformError>),
                #[cfg(all(feature = "i-slint-backend-linuxkms", target_os = "linux"))]
                ("LinuxKMS", create_linuxkms_backend as fn() -> Result<Box<(dyn Platform + 'static)>, PlatformError>),
                // Last-resort headless fallback so the MCP server keeps
                // working when no display is available.
                #[cfg(all(feature = "mcp", supports_headless))]
                ("Headless", (|| create_headless_backend("")) as fn() -> Result<Box<(dyn Platform + 'static)>, PlatformError>),
                ("", || Err(PlatformError::NoPlatform)),
            ];

            let mut backend_errors: Vec<Cow<str>> = Vec::new();

            for (backend_name, backend_factory) in backends {
                match backend_factory() {
                    Ok(platform) => return Ok(platform),
                    Err(err) => {
                        backend_errors.push(if !backend_name.is_empty() {
                            format!("Error from {backend_name} backend: {err}").into()
                        } else {
                            "No backends configured.".into()
                        });
                    },
                }
            }

            Err(PlatformError::Other(format!("Could not initialize backend.\n{}", backend_errors.join("\n"))))
        }

        pub fn create_backend() -> Result<Box<dyn Platform + 'static>, PlatformError>  {

            let backend_config = std::env::var("SLINT_BACKEND").unwrap_or_default();
            let backend_config = backend_config.to_lowercase();
            let (event_loop, _renderer) = parse_backend_env_var(backend_config.as_str());
            ensure_requested_backend_available(event_loop)?;

            match event_loop {
                #[cfg(all(feature = "i-slint-backend-qt", not(no_qt)))]
                "qt" => return Ok(Box::new(i_slint_backend_qt::Backend::new())),
                #[cfg(feature = "i-slint-backend-winit")]
                "winit" => return i_slint_backend_winit::Backend::new_with_renderer_by_name((!_renderer.is_empty()).then_some(_renderer)).map(|b| Box::new(b) as Box<dyn Platform + 'static>),
                #[cfg(all(feature = "i-slint-backend-linuxkms", target_os = "linux"))]
                "linuxkms" => {
                    let mut builder = i_slint_backend_linuxkms::BackendBuilder::default();
                    if !_renderer.is_empty() {
                        builder = builder.with_renderer_name(_renderer.into());
                    }
                    return builder.build().map(|b| Box::new(b) as Box<dyn Platform + 'static>)
                },
                #[cfg(feature = "backend-testing")]
                "testing" => {
                    let options = i_slint_backend_testing::TestingBackendOptions { mock_time: false, threading: true, ..Default::default() };
                    #[cfg(supports_headless)]
                    let options = if _renderer.is_empty() {
                        options
                    } else {
                        i_slint_backend_testing::testing_backend::check_headless_renderer(_renderer)?;
                        i_slint_backend_testing::TestingBackendOptions { renderer_name: Some(_renderer.into()), ..options }
                    };
                    #[cfg(not(supports_headless))]
                    if !_renderer.is_empty() {
                        return Err(format!("The testing backend can't use the {_renderer} renderer: this build has no renderer for it").into());
                    }
                    return Ok(Box::new(i_slint_backend_testing::TestingBackend::new(options)));
                },
                #[cfg(all(feature = "mcp", supports_headless))]
                "headless" => return create_headless_backend(_renderer),
                _ => {},
            }

            if !backend_config.is_empty() {
                eprintln!("Could not load rendering backend {backend_config}, fallback to default")
            }
            create_default_backend()
        }
        pub use default_backend::{
            native_widgets, NativeGlobals, NativeWidgets, HAS_NATIVE_STYLE,
        };
    }
    _ => {
        pub fn create_backend() -> Result<Box<dyn Platform + 'static>, PlatformError> {
            Err(PlatformError::NoPlatform)
        }
        pub mod native_widgets {}
        pub type NativeWidgets = ();
        pub type NativeGlobals = ();
        pub const HAS_NATIVE_STYLE: bool = false;
    }
}

pub fn parse_backend_env_var(backend_config: &str) -> (&str, &str) {
    backend_config.split_once('-').unwrap_or(match backend_config {
        "qt" => ("qt", ""),
        "gl" | "winit" => ("winit", ""),
        "femtovg" => ("winit", "femtovg"),
        "skia" => ("winit", "skia"),
        "sw" | "software" => ("winit", "software"),
        "vello" => ("winit", "vello"),
        "linuxkms" => ("linuxkms", ""),
        x => (x, ""),
    })
}

/// Start the system-testing and MCP servers if their features are enabled.
/// Also called by the bindings that install a platform with `set_platform()`, bypassing the selector.
#[cfg(any(feature = "system-testing", feature = "mcp"))]
pub fn init_testing_backends() {
    #[cfg(feature = "system-testing")]
    if let Err(e) = i_slint_backend_testing::systest::init() {
        i_slint_core::debug_log!("System testing init failed: {e:?}");
    }

    #[cfg(feature = "mcp")]
    if let Err(e) = i_slint_backend_testing::mcp_server::init() {
        i_slint_core::debug_log!("MCP server init failed: {e:?}");
    }
}

/// Returns true if the system-testing or MCP server starts with the platform.
pub fn testing_backends_requested() -> bool {
    let requested = false;
    #[cfg(feature = "system-testing")]
    let requested = requested || i_slint_backend_testing::systest::requested();
    #[cfg(feature = "mcp")]
    let requested = requested || i_slint_backend_testing::mcp_server::requested();
    requested
}

/// Run the callback with the platform abstraction.
/// Create the backend if it does not exist yet
pub fn with_platform<R>(
    f: impl FnOnce(&dyn Platform) -> Result<R, PlatformError>,
) -> Result<R, PlatformError> {
    with_global_context(|ctx| f(ctx.platform()))?
}

/// Run the callback with the [`SlintContext`].
/// Create the backend if it does not exist yet
pub fn with_global_context<R>(f: impl FnOnce(&SlintContext) -> R) -> Result<R, PlatformError> {
    let mut platform_created = false;
    let result = i_slint_core::with_global_context(
        || {
            let backend = create_backend();
            platform_created = backend.is_ok();
            backend
        },
        f,
    );

    #[cfg(any(feature = "system-testing", feature = "mcp"))]
    if result.is_ok() && platform_created {
        init_testing_backends();
    }

    result
}

pub mod api;
