// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: MIT

use slint::ComponentHandle;
use std::rc::{Rc, Weak};

use crate::{MyApp, WebviewLogic, webview::SlintServoAdapter};
use servo::{WebView, WebViewDelegate};

/// Servo delegate for handling browser engine callbacks.
///
/// `AppDelegate` implements Servo's `WebViewDelegate` trait to receive notifications
/// about rendering events. It acts as a bridge, forwarding Servo's frame updates to
/// the Slint UI for display.
///
/// # Responsibilities
///
/// - Receives frame-ready notifications from Servo
/// - Triggers frame painting in Servo
/// - Updates the Slint UI with the latest rendered content
///
/// # Lifecycle
///
/// The delegate holds weak references to both the Slint app and the adapter. The adapter
/// owns the `WebView`, which owns this delegate, so a strong reference back to the adapter
/// would be a cycle that is never freed. If either is gone, callbacks are silently ignored.
pub struct AppDelegate {
    /// Weak reference to the Slint application
    app: slint::Weak<MyApp>,
    /// Weak reference to the Slint-Servo adapter for state access
    adapter: Weak<SlintServoAdapter>,
}

impl AppDelegate {
    /// Creates a new delegate instance.
    ///
    /// # Arguments
    ///
    /// * `app` - Weak reference to the Slint application
    /// * `adapter` - Reference to the Slint-Servo adapter
    pub fn new(app: slint::Weak<MyApp>, adapter: &Rc<SlintServoAdapter>) -> Self {
        Self { app, adapter: Rc::downgrade(adapter) }
    }
}

impl WebViewDelegate for AppDelegate {
    /// Called by Servo when a new frame is ready to be displayed.
    /// Triggers painting and updates the Slint UI with the new frame.
    fn notify_new_frame_ready(&self, webview: WebView) {
        webview.paint();
        if let (Some(app), Some(adapter)) = (self.app.upgrade(), self.adapter.upgrade()) {
            adapter.update_web_content_with_latest_frame(&app);
        }
    }

    fn notify_url_changed(&self, _webview: WebView, url: url::Url) {
        if let Some(app) = self.app.upgrade() {
            app.global::<WebviewLogic>().set_current_url(url.to_string().into());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::AppDelegate;
    use crate::webview::adapter::test_support;

    /// The adapter owns the `WebView`, and the `WebView` owns this delegate, so a strong
    /// reference back to the adapter would be a cycle that is never freed.
    #[test]
    fn delegate_does_not_keep_the_adapter_alive() {
        let adapter = test_support::adapter();
        let adapter_weak = std::rc::Rc::downgrade(&adapter);

        let delegate = AppDelegate::new(slint::Weak::default(), &adapter);
        drop(adapter);

        assert!(
            adapter_weak.upgrade().is_none(),
            "AppDelegate keeps SlintServoAdapter alive (strong count {}), so \
             adapter -> WebView -> delegate -> adapter is a reference cycle",
            adapter_weak.strong_count()
        );
        drop(delegate);
    }
}
