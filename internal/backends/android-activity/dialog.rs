// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

// cSpell: ignore jfloat jint jlong

//! A window shown as an Android dialog window, which has a surface of its own.

use super::*;
use crate::androidwindowadapter::{DummyDisplayHandle, Role};
use crate::javahelper::{AndroidSurface, print_jni_error};
use i_slint_core::api::{LogicalSize, PhysicalSize};
use i_slint_core::input::TouchPhase;
use i_slint_core::platform::{InternalEvent, WindowAdapter, WindowEvent};
use jni::Env;
use jni::objects::JClass;
use jni::sys::{jfloat, jint, jlong};
use ndk::native_window::NativeWindow;
use std::cell::Cell;
use std::collections::HashMap;
use std::sync::atomic::{AtomicI64, Ordering};

thread_local! {
    /// The windows shown as dialogs, by the id the Java side uses to address them.
    static DIALOGS: RefCell<HashMap<i64, Weak<AndroidWindowAdapter>>> = RefCell::default();
}

/// The portion of the screen a dialog may cover at most.
const MAX_SCREEN_FRACTION: f32 = 0.9;

/// The state of a window that only matters while it's shown as a dialog.
pub(crate) struct DialogState {
    id: i64,
    native_window: RefCell<Option<NativeWindow>>,
    pub(crate) size: Cell<PhysicalSize>,
    pub(crate) preferred_size: Cell<LogicalSize>,
}

impl Default for DialogState {
    fn default() -> Self {
        static NEXT_ID: AtomicI64 = AtomicI64::new(1);
        Self {
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            native_window: Default::default(),
            size: Cell::new(PhysicalSize::new(1, 1)),
            preferred_size: Cell::new(LogicalSize::new(0., 0.)),
        }
    }
}

/// The windows shown as dialogs.
pub(crate) fn visible_dialogs() -> Vec<Rc<AndroidWindowAdapter>> {
    DIALOGS.with_borrow(|dialogs| dialogs.values().filter_map(Weak::upgrade).collect())
}

fn dialog_by_id(id: i64) -> Option<Rc<AndroidWindowAdapter>> {
    DIALOGS.with_borrow(|dialogs| dialogs.get(&id).and_then(Weak::upgrade))
}

impl AndroidWindowAdapter {
    pub(crate) fn show_as_dialog(&self) -> Result<(), PlatformError> {
        self.role.set(Role::Dialog);
        DIALOGS.with_borrow_mut(|dialogs| {
            dialogs.insert(self.dialog.id, self.self_weak.clone());
        });
        self.sync_scale_factor()?;
        let size = self.requested_dialog_size();
        self.resize_dialog(size)?;
        self.java_helper
            .show_dialog(self.dialog.id, size)
            .unwrap_or_else(|e| print_jni_error(&self.app, e));
        Ok(())
    }

    pub(crate) fn hide_dialog(&self) -> Result<(), PlatformError> {
        self.role.set(Role::Hidden);
        DIALOGS.with_borrow_mut(|dialogs| dialogs.remove(&self.dialog.id));
        self.java_helper
            .dismiss_dialog(self.dialog.id)
            .unwrap_or_else(|e| print_jni_error(&self.app, e));
        self.release_dialog_surface()
    }

    pub(crate) fn update_dialog_size(&self) {
        self.java_helper
            .show_dialog(self.dialog.id, self.requested_dialog_size())
            .unwrap_or_else(|e| print_jni_error(&self.app, e));
    }

    pub(crate) fn render_dialog_if_needed(&self) -> Result<(), PlatformError> {
        if self.pending_redraw.take() && self.dialog.native_window.borrow().is_some() {
            let _ = self.renderer.render()?;
        }
        Ok(())
    }

    /// The preferred size in pixels, limited to a part of the screen.
    fn requested_dialog_size(&self) -> PhysicalSize {
        let scale_factor = self.window.scale_factor();
        let preferred = self.dialog.preferred_size.get();
        let screen = self.native_size();
        let limit = |preferred: f32, screen: u32| {
            let max = (screen as f32 * MAX_SCREEN_FRACTION).max(1.);
            (preferred * scale_factor).ceil().clamp(1., max) as u32
        };
        PhysicalSize::new(
            limit(preferred.width, screen.width),
            limit(preferred.height, screen.height),
        )
    }

    fn resize_dialog(&self, size: PhysicalSize) -> Result<(), PlatformError> {
        self.dialog.size.set(size);
        self.window.dispatch_event_with_result(WindowEvent::Resized {
            size: size.to_logical(self.window.scale_factor()),
        })?;
        self.request_redraw();
        Ok(())
    }

    fn set_dialog_surface(
        &self,
        native_window: NativeWindow,
        size: PhysicalSize,
    ) -> Result<(), PlatformError> {
        if self.role.get() != Role::Dialog {
            return Ok(());
        }
        let is_new = self.dialog.native_window.borrow().as_ref() != Some(&native_window);
        if is_new {
            self.renderer.set_window_handle(
                Arc::new(native_window.clone()),
                Arc::new(DummyDisplayHandle),
                size,
                None,
                false,
            )?;
            *self.dialog.native_window.borrow_mut() = Some(native_window);
        }
        self.resize_dialog(size)
    }

    fn release_dialog_surface(&self) -> Result<(), PlatformError> {
        self.dialog.native_window.take();
        self.renderer.suspend()
    }
}

pub(crate) fn callback_surface_changed<'local>(
    env: &mut Env<'local>,
    _class: JClass<'local>,
    id: jlong,
    surface: AndroidSurface<'local>,
    width: jint,
    height: jint,
) -> Result<(), jni::errors::Error> {
    // Safety: `env` and `surface` are valid for the duration of this call, and the returned
    // NativeWindow holds its own reference to the window.
    let native_window =
        unsafe { NativeWindow::from_surface(env.get_raw() as _, surface.as_raw() as _) };
    let Some(native_window) = native_window else { return Ok(()) };
    let size = PhysicalSize::new(width.max(1) as u32, height.max(1) as u32);
    let _ = i_slint_core::api::invoke_from_event_loop(move || {
        if let Some(dialog) = dialog_by_id(id)
            && let Err(e) = dialog.set_dialog_surface(native_window, size)
        {
            i_slint_core::debug_log!("Error setting up the dialog surface: {e}");
        }
    });
    Ok(())
}

pub(crate) fn callback_surface_destroyed<'local>(
    _env: &mut Env<'local>,
    _class: JClass<'local>,
    id: jlong,
) -> Result<(), jni::errors::Error> {
    // Android may reuse the surface's buffers once this returns, so wait until
    // Slint stopped rendering to it.
    let (sender, receiver) = std::sync::mpsc::channel();
    let queued = i_slint_core::api::invoke_from_event_loop(move || {
        if let Some(dialog) = dialog_by_id(id) {
            let _ = dialog.release_dialog_surface();
        }
        let _ = sender.send(());
    });
    if queued.is_ok() {
        let _ = receiver.recv_timeout(Duration::from_secs(1));
    }
    Ok(())
}

pub(crate) fn callback_touch<'local>(
    _env: &mut Env<'local>,
    _class: JClass<'local>,
    id: jlong,
    phase: jint,
    pointer_id: jint,
    x: jfloat,
    y: jfloat,
    event_time_nanos: jlong,
) -> Result<(), jni::errors::Error> {
    let phase = match phase {
        0 => TouchPhase::Started,
        1 => TouchPhase::Moved,
        2 => TouchPhase::Ended,
        _ => TouchPhase::Cancelled,
    };
    let _ = i_slint_core::api::invoke_from_event_loop(move || {
        let Some(dialog) = dialog_by_id(id) else { return };
        let scale_factor = dialog.window.scale_factor();
        let event_time = dialog.java_helper.input_timestamp(event_time_nanos, &dialog.window);
        dialog.window.dispatch_event(WindowEvent::internal(InternalEvent::Touch {
            id: pointer_id,
            position: i_slint_core::lengths::LogicalPoint::new(x / scale_factor, y / scale_factor),
            phase,
            event_time: Some(event_time),
            history: Default::default(),
        }));
    });
    Ok(())
}

pub(crate) fn callback_canceled<'local>(
    _env: &mut Env<'local>,
    _class: JClass<'local>,
    id: jlong,
) -> Result<(), jni::errors::Error> {
    // Back or a tap outside the dialog: let Slint decide whether the window closes.
    let _ = i_slint_core::api::invoke_from_event_loop(move || {
        let Some(dialog) = dialog_by_id(id) else { return };
        let _ = dialog.window.dispatch_event_with_result(WindowEvent::CloseRequested);
        if dialog.role.get() == Role::Dialog {
            // Android already dismissed the dialog window, so show it again.
            let _ = dialog.java_helper.show_dialog(dialog.dialog.id, dialog.dialog.size.get());
        }
    });
    Ok(())
}

impl Drop for AndroidWindowAdapter {
    fn drop(&mut self) {
        if self.role.get() == Role::Dialog {
            let _ = self.java_helper.dismiss_dialog(self.dialog.id);
        }
    }
}
