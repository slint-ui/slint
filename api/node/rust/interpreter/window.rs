// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

use crate::JsAnchorOwner;
use crate::types::{JsWindowEvent, JsWindowEventDispatchResult, SlintPoint, SlintSize};
use i_slint_core::{platform::WindowEvent, window::WindowAdapterRc};
use napi::Env;
use napi::bindgen_prelude::*;
use slint_interpreter::{
    CloseRequestResponse, LogicalPosition, LogicalSize, PhysicalPosition, PhysicalSize,
};

/// The value that the callback of {@link Window.onCloseRequested} returns.
#[napi(js_name = "CloseRequestResponse")]
pub enum JsCloseRequestResponse {
    /// The window is hidden.
    HideWindow,
    /// The window stays shown.
    KeepWindowShown,
}

impl From<JsCloseRequestResponse> for CloseRequestResponse {
    fn from(value: JsCloseRequestResponse) -> Self {
        match value {
            JsCloseRequestResponse::HideWindow => CloseRequestResponse::HideWindow,
            JsCloseRequestResponse::KeepWindowShown => CloseRequestResponse::KeepWindowShown,
        }
    }
}

const CLOSE_REQUESTED_KEY: &str = "__slint_close_requested";
type CloseRequestedCallback<'a> = Function<'a, (), Option<JsCloseRequestResponse>>;

fn invoke_close_requested(owner: &JsAnchorOwner, env: Env) -> Option<CloseRequestResponse> {
    let callback = owner
        .object(env)?
        .get_named_property::<CloseRequestedCallback>(CLOSE_REQUESTED_KEY)
        .ok()?;
    match callback.call(()) {
        Ok(response) => response.map(Into::into),
        Err(err) => {
            crate::console_err!(env, "Node.js: Invoking onCloseRequested failed: {err}");
            None
        }
    }
}

/// This type represents a window towards the windowing system, that's used to render the
/// scene of a component. It provides API to control windowing system specific aspects such
/// as the position on the screen.
#[napi(js_name = "Window")]
pub struct JsWindow {
    pub(crate) inner: WindowAdapterRc,
    /// The component instance that holds the callbacks set on this window.
    pub(crate) owner: JsAnchorOwner,
}

impl JsWindow {
    /// The window's component, or an error once the component no longer exists.
    fn component(&self) -> napi::Result<i_slint_core::item_tree::ItemTreeRc> {
        i_slint_core::window::WindowInner::from_pub(self.inner.window()).try_component().ok_or_else(
            || napi::Error::from_reason("The component of this window no longer exists"),
        )
    }
}

#[napi]
impl JsWindow {
    /// @hidden
    #[napi(constructor)]
    pub fn new() -> napi::Result<Self> {
        Err(napi::Error::from_reason(
            "Window can only be created by using a Component.".to_string(),
        ))
    }

    /// Shows the window on the screen. An additional strong reference on the
    /// associated component is maintained while the window is visible.
    #[napi]
    pub fn show(&self) -> napi::Result<()> {
        self.inner
            .window()
            .show()
            .map_err(|_| napi::Error::from_reason("Cannot show window.".to_string()))
    }

    /// Shows the window on the screen, like {@link Window.show}, with the given options.
    ///
    /// Throws an error if the options set a parent and the window is already shown,
    /// or if the component of either window no longer exists.
    #[napi]
    pub fn show_with_options(&self, options: Option<Object>) -> napi::Result<()> {
        let parent = match &options {
            Some(options) => options.get::<Option<ClassInstance<JsWindow>>>("parent")?.flatten(),
            None => None,
        };
        // Keep the components alive during the call.
        let _component = self.component()?;
        let _parent_component = parent.as_ref().map(|parent| parent.component()).transpose()?;
        let mut window_options = i_slint_core::api::WindowOptions::default();
        if let Some(parent) = &parent {
            window_options = window_options.with_parent(parent.inner.window());
        }
        self.inner
            .window()
            .show_with_options(window_options)
            .map_err(|err| napi::Error::from_reason(err.to_string()))
    }

    /// Hides the window, so that it is not visible anymore.
    #[napi]
    pub fn hide(&self) -> napi::Result<()> {
        self.inner
            .window()
            .hide()
            .map_err(|_| napi::Error::from_reason("Cannot hide window.".to_string()))
    }

    /// Returns the visibility state of the window. This function can return false even if you previously called show()
    /// on it, for example if the user minimized the window.
    #[napi(getter, js_name = "visible")]
    pub fn is_visible(&self) -> bool {
        self.inner.window().is_visible()
    }

    /// Returns the logical position of the window on the screen.
    #[napi(getter)]
    pub fn get_logical_position(&self) -> SlintPoint {
        let pos = self.inner.window().position().to_logical(self.inner.window().scale_factor());
        SlintPoint { x: pos.x as f64, y: pos.y as f64 }
    }

    /// Sets the logical position of the window on the screen.
    #[napi(setter)]
    pub fn set_logical_position(&self, position: SlintPoint) {
        self.inner
            .window()
            .set_position(LogicalPosition { x: position.x as f32, y: position.y as f32 });
    }

    /// Returns the physical position of the window on the screen.
    #[napi(getter)]
    pub fn get_physical_position(&self) -> SlintPoint {
        let pos = self.inner.window().position();
        SlintPoint { x: pos.x as f64, y: pos.y as f64 }
    }

    /// Sets the physical position of the window on the screen.
    #[napi(setter)]
    pub fn set_physical_position(&self, position: SlintPoint) {
        self.inner.window().set_position(PhysicalPosition {
            x: position.x.floor() as i32,
            y: position.y.floor() as i32,
        });
    }

    /// Returns the logical size of the window on the screen,
    #[napi(getter)]
    pub fn get_logical_size(&self) -> SlintSize {
        let size = self.inner.window().size().to_logical(self.inner.window().scale_factor());
        SlintSize { width: size.width as f64, height: size.height as f64 }
    }

    /// Sets the logical size of the window on the screen,
    #[napi(setter)]
    pub fn set_logical_size(&self, size: SlintSize) {
        self.inner.window().set_size(LogicalSize::new(size.width as f32, size.height as f32));
    }

    /// Returns the physical size of the window on the screen,
    #[napi(getter)]
    pub fn get_physical_size(&self) -> SlintSize {
        let size = self.inner.window().size();
        SlintSize { width: size.width as f64, height: size.height as f64 }
    }

    /// Sets the logical size of the window on the screen,
    #[napi(setter)]
    pub fn set_physical_size(&self, size: SlintSize) {
        self.inner.window().set_size(PhysicalSize {
            width: size.width.floor() as u32,
            height: size.height.floor() as u32,
        });
    }

    /// Issues a request to the windowing system to re-render the contents of the window.
    #[napi(js_name = "requestRedraw")]
    pub fn request_redraw(&self) {
        self.inner.request_redraw();
    }

    /// Dispatch a window event to the scene.
    #[napi(js_name = "dispatchEvent", ts_return_type = "WindowEventDispatchResult")]
    pub fn dispatch_event(
        &self,
        #[napi(ts_arg_type = "WindowEvent")] event: JsWindowEvent,
    ) -> napi::Result<JsWindowEventDispatchResult> {
        let event = WindowEvent::from(event);

        Ok(self
            .inner
            .window()
            .dispatch_event_with_result(event)
            .map_err(|_| napi::Error::from_reason("Cannot dispatch event".to_string()))?
            .into())
    }

    /// Sets the callback that's invoked when the user tries to close the window.
    #[napi(js_name = "onCloseRequested")]
    pub fn on_close_requested(
        &self,
        env: &Env,
        #[napi(ts_arg_type = "() => CloseRequestResponse")] callback: CloseRequestedCallback,
    ) -> napi::Result<()> {
        let Some(mut owner_obj) = self.owner.object(*env) else {
            return Err(napi::Error::from_reason("The component of the window was deleted"));
        };
        crate::set_hidden_property(&mut owner_obj, CLOSE_REQUESTED_KEY, &callback)?;
        let owner = self.owner.clone();
        let env = *env;
        self.inner.window().on_close_requested(move || {
            invoke_close_requested(&owner, env).unwrap_or(CloseRequestResponse::HideWindow)
        });
        Ok(())
    }

    /// Returns if the window is currently fullscreen
    #[napi(getter)]
    pub fn get_fullscreen(&self) -> bool {
        self.inner.window().is_fullscreen()
    }

    /// Set or unset the window to display fullscreen.
    #[napi(setter)]
    pub fn set_fullscreen(&self, enable: bool) {
        self.inner.window().set_fullscreen(enable)
    }

    /// Returns if the window is currently maximized
    #[napi(getter)]
    pub fn get_maximized(&self) -> bool {
        self.inner.window().is_maximized()
    }

    /// Maximize or unmaximize the window.
    #[napi(setter)]
    pub fn set_maximized(&self, maximized: bool) {
        self.inner.window().set_maximized(maximized)
    }

    /// Returns if the window is currently minimized
    #[napi(getter)]
    pub fn get_minimized(&self) -> bool {
        self.inner.window().is_minimized()
    }

    /// Minimize or unminimize the window.
    #[napi(setter)]
    pub fn set_minimized(&self, minimized: bool) {
        self.inner.window().set_minimized(minimized)
    }
}
