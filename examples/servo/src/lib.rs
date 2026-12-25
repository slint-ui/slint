// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: MIT

pub mod webview;

#[cfg(any(target_os = "linux", target_os = "android", target_os = "windows"))]
mod gl_bindings {
    #![allow(unsafe_op_in_unsafe_fn)]
    include!(concat!(env!("OUT_DIR"), "/gl_bindings.rs"));
}

use std::cell::RefCell;
use std::rc::Rc;

use slint::ComponentHandle;

use crate::webview::{SlintServoAdapter, WebView};

slint::include_modules!();

pub fn main() {
    setup_slint_with_wgpu();

    let app = MyApp::new().expect("Failed to create Slint application - check UI resources");

    // main owns the adapter that WebView::new returns; nothing else keeps it alive.
    let web_view: Rc<RefCell<Option<Rc<SlintServoAdapter>>>> = Rc::default();
    let web_view_slot = web_view.clone();
    let app_weak = app.as_weak();

    app.window()
        .set_rendering_notifier(move |state, graphics_api| {
            if !matches!(state, slint::RenderingState::RenderingSetup)
                || web_view_slot.borrow().is_some()
            {
                return;
            }
            let slint::GraphicsAPI::WGPU30 { device, queue, .. } = graphics_api else {
                panic!(
                    "Slint did not select a wgpu-30 renderer; \
                     enable a wgpu-capable renderer feature"
                );
            };
            let app = app_weak.upgrade().expect("App dropped before rendering setup");
            let adapter =
                WebView::new(app, "https://slint.dev".into(), device.clone(), queue.clone());
            *web_view_slot.borrow_mut() = Some(adapter);
        })
        .expect("Failed to install rendering notifier");

    app.run().expect("Application failed to run - check for runtime errors");

    // Shut Servo down while the window and its wgpu device still exist.
    if let Some(adapter) = web_view.take() {
        shut_down_web_view(adapter);
    }
}

/// Closes the web view, shuts Servo down and releases the adapter.
fn shut_down_web_view(adapter: Rc<SlintServoAdapter>) {
    adapter.shutdown();
    let adapter_weak = Rc::downgrade(&adapter);
    drop(adapter);
    // Nothing else may hold the adapter: the delegate, the Servo event loop task and the UI
    // callbacks only have weak references.
    debug_assert_eq!(
        adapter_weak.strong_count(),
        0,
        "SlintServoAdapter is still referenced after shutdown"
    );
}

#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
pub fn android_main(android_app: slint::android::AndroidApp) {
    slint::android::init(android_app).unwrap();
    main();
}

fn setup_slint_with_wgpu() {
    use slint::wgpu_30::{WGPUConfiguration, WGPUSettings};

    #[allow(unused_mut)]
    let mut wgpu_settings = WGPUSettings::default();

    #[cfg(target_os = "windows")]
    {
        // Must be DX12 on Windows to support texture sharing from ANGLE's D3D11 via NT handles.
        wgpu_settings.backends = slint::wgpu_30::wgpu::Backends::DX12;
    }

    slint::BackendSelector::new()
        .require_wgpu_30(WGPUConfiguration::Automatic(wgpu_settings))
        .select()
        .expect(
            "Failed to create Slint backend with WGPU based renderer - \
             ensure your system supports WGPU",
        );
}
