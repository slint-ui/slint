// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: MIT

use std::rc::{Rc, Weak};

use smol::channel;
use url::Url;
use winit::dpi::PhysicalSize;

use euclid::Scale;

use slint::{ComponentHandle, SharedString, language::ColorScheme};

use servo::{Servo, ServoBuilder, Theme, WebViewBuilder};

use crate::{
    MyApp, Palette, WebviewLogic,
    webview::{AppDelegate, ServoRenderingAdapter, SlintServoAdapter, Waker, WebViewEvents},
};

/// A web browser component powered by the Servo engine.
///
/// `WebView` provides a high-level interface for embedding a full-featured web browser
/// into Slint applications. It handles the initialization and lifecycle management of
/// the Servo browser engine, rendering pipeline, and event handling.
///
/// # Architecture
///
/// The WebView orchestrates several subsystems:
/// - **Rendering**: Platform-specific GPU or software rendering
/// - **Event Loop**: Async Servo event processing
/// - **UI Integration**: Bidirectional communication with Slint
/// - **Input Handling**: Mouse, touch, and keyboard events
///
/// # Platform Differences
///
/// - **Non-Android platforms**: Uses GPU-accelerated rendering via WGPU
/// - **Android**: Falls back to software rendering
pub struct WebView {}

impl WebView {
    /// Creates and initializes a new WebView instance.
    ///
    /// This method sets up the complete web browser infrastructure including:
    /// - Servo browser engine initialization
    /// - Rendering context (GPU or software)
    /// - Event loop for async operations
    /// - UI event handlers for user interactions
    ///
    /// # Arguments
    ///
    /// * `app` - The Slint application instance to integrate with
    /// * `initial_url` - The URL to load when the browser starts
    /// * `device` - WGPU device for GPU rendering (non-Android only)
    /// * `queue` - WGPU command queue for GPU operations (non-Android only)
    ///
    /// # Returns
    ///
    /// The adapter that owns Servo and the web view. The caller owns it: nothing else holds
    /// a strong reference, so dropping it (after [`SlintServoAdapter::shutdown`]) frees the
    /// web view and ends the Servo event loop task.
    ///
    /// # Panics
    ///
    /// Panics if:
    /// - The initial URL cannot be parsed
    /// - GPU rendering context creation fails (on non-Android platforms)
    /// - Servo event loop task cannot be spawned
    #[must_use = "dropping the adapter closes the web view and shuts Servo down"]
    pub fn new(
        app: MyApp,
        initial_url: SharedString,
        device: slint::wgpu_30::wgpu::Device,
        queue: slint::wgpu_30::wgpu::Queue,
    ) -> Rc<SlintServoAdapter> {
        let (waker_sender, waker_receiver) = channel::unbounded::<()>();

        let adapter = Rc::new(SlintServoAdapter::new(waker_sender, waker_receiver));

        let state_weak = Rc::downgrade(&adapter);
        let state = super::adapter::upgrade_adapter(&state_weak);

        let rendering_adapter = Self::init_rendering_adapter(&app, &device, &queue);

        let servo = Self::init_servo_builder(state.clone());

        Self::init_webview(&app, initial_url, state.clone(), servo, rendering_adapter);

        Self::spin_servo_event_loop(adapter.clone());

        WebViewEvents::new(&app, adapter.clone());

        adapter
    }

    /// Initializes the rendering adapter based on platform capabilities.
    ///
    /// Creates either a GPU-accelerated or software rendering context depending on
    /// the platform and availability. The viewport size is extracted from the Slint UI.
    ///
    /// # Returns
    ///
    /// A rendering adapter (GPU or software)
    fn init_rendering_adapter(
        app: &MyApp,
        device: &slint::wgpu_30::wgpu::Device,
        queue: &slint::wgpu_30::wgpu::Queue,
    ) -> Rc<Box<dyn ServoRenderingAdapter>> {
        let scale_factor = app.window().scale_factor();
        let width = app.global::<WebviewLogic>().get_viewport_width() * scale_factor;
        let height = app.global::<WebviewLogic>().get_viewport_height() * scale_factor;

        let physical_size = PhysicalSize::new(width as u32, height as u32);

        let rendering_adapter = super::rendering_context::try_create_gpu_context(
            device.clone(),
            queue.clone(),
            physical_size,
        )
        .unwrap();

        let rendering_adapter_rc = Rc::new(rendering_adapter);

        rendering_adapter_rc
    }

    /// Initializes and builds the Servo browser engine instance.
    ///
    /// Configures Servo with the rendering context and event loop waker for
    /// async operation integration.
    ///
    /// # Arguments
    ///
    /// * `adapter` - The Slint-Servo adapter for state management
    ///
    /// # Returns
    ///
    /// A configured Servo instance ready for use
    fn init_servo_builder(adapter: Rc<SlintServoAdapter>) -> Servo {
        let waker = Waker::new(adapter.waker_sender());
        let event_loop_waker = Box::new(waker);
        ServoBuilder::default().event_loop_waker(event_loop_waker).build()
    }

    /// Initializes the Servo WebView with the initial URL and configuration.
    ///
    /// Sets up the WebView with:
    /// - Initial URL to load
    /// - Viewport size
    /// - Delegate for frame update callbacks
    /// - Theme (light/dark mode) based on Slint settings
    ///
    /// # Arguments
    ///
    /// * `app` - The Slint application instance
    /// * `initial_url` - URL to navigate to on startup
    /// * `adapter` - The Slint-Servo adapter
    /// * `servo` - The Servo engine instance
    /// * `rendering_adapter` - The rendering backend
    fn init_webview(
        app: &MyApp,
        initial_url: SharedString,
        adapter: Rc<SlintServoAdapter>,
        servo: Servo,
        rendering_adapter: Rc<Box<dyn ServoRenderingAdapter>>,
    ) {
        app.global::<WebviewLogic>().set_current_url(initial_url.clone());

        let url = Url::parse(&initial_url).expect("Failed to parse url");

        let delegate = Rc::new(AppDelegate::new(app.as_weak(), &adapter));

        let rendering_context = rendering_adapter.get_rendering_context();

        let webview =
            WebViewBuilder::new(&servo, rendering_context).url(url).delegate(delegate).build();

        webview.show();

        let color_scheme = app.global::<Palette>().get_color_scheme();
        let theme = if color_scheme == ColorScheme::Dark { Theme::Dark } else { Theme::Light };

        webview.notify_theme_change(theme);

        let scale_factor = app.window().scale_factor();
        webview.set_hidpi_scale_factor(Scale::new(scale_factor));

        adapter.set_inner(servo, webview, rendering_adapter);
    }

    /// Spawns the async event loop for Servo operations.
    ///
    /// Creates a background task that continuously processes Servo events.
    /// The loop runs until the adapter is dropped (weak reference becomes invalid).
    ///
    /// # Arguments
    ///
    /// * `state` - The Slint-Servo adapter containing the event channel
    ///
    /// # Panics
    ///
    /// Panics if the async task cannot be spawned
    fn spin_servo_event_loop(state: Rc<SlintServoAdapter>) {
        slint::spawn_local(Self::servo_event_loop(Rc::downgrade(&state)))
            .expect("Failed to spawn servo event loop task");
    }

    /// The task behind [`Self::spin_servo_event_loop`]: spins Servo's event loop each time
    /// the waker fires.
    ///
    /// It holds only the channel receiver while it waits, never the adapter, so an idle loop
    /// doesn't keep the adapter alive. The channel closes once the adapter and Servo (which
    /// own the senders) are dropped, and that ends the loop.
    fn servo_event_loop(state_weak: Weak<SlintServoAdapter>) -> impl Future<Output = ()> {
        async move {
            let Some(waker_receiver) = state_weak.upgrade().map(|state| state.waker_receiver())
            else {
                return;
            };

            while waker_receiver.recv().await.is_ok() {
                let Some(state) = state_weak.upgrade() else { break };
                state.spin_servo_event_loop();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::pin::pin;
    use std::rc::Rc;
    use std::task::{Context, Poll};

    use super::WebView;
    use crate::webview::adapter::test_support;

    /// While idle, the event loop task waits for a wake-up. It must not hold the adapter
    /// alive while it waits, or the adapter can never be dropped.
    #[test]
    fn idle_event_loop_does_not_keep_the_adapter_alive() {
        let adapter = test_support::adapter();
        let adapter_weak = Rc::downgrade(&adapter);

        let mut task = pin!(WebView::servo_event_loop(adapter_weak.clone()));
        let mut cx = Context::from_waker(std::task::Waker::noop());
        assert_eq!(
            task.as_mut().poll(&mut cx),
            Poll::Pending,
            "the loop should wait for a wake-up"
        );

        drop(adapter);

        assert!(
            adapter_weak.upgrade().is_none(),
            "the idle event loop keeps SlintServoAdapter alive (strong count {})",
            adapter_weak.strong_count()
        );
        assert_eq!(
            task.as_mut().poll(&mut cx),
            Poll::Ready(()),
            "the event loop should end once the adapter is gone"
        );
    }

    /// An adapter without Servo (not created yet, or already shut down) can still be woken:
    /// Servo wakes the loop while it shuts down. The loop must ignore that, not panic.
    #[test]
    fn event_loop_ignores_wake_ups_while_servo_is_absent() {
        let adapter = test_support::adapter();

        let mut task = pin!(WebView::servo_event_loop(Rc::downgrade(&adapter)));
        let mut cx = Context::from_waker(std::task::Waker::noop());
        assert_eq!(task.as_mut().poll(&mut cx), Poll::Pending);

        adapter.waker_sender().try_send(()).expect("the waker channel is open");

        assert_eq!(task.as_mut().poll(&mut cx), Poll::Pending, "the loop should keep waiting");
    }
}
