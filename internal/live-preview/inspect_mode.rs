// Copyright © 2026 Klarälvdalens Datakonsult AB, a KDAB Group company <info@kdab.com>, author Nathan Collins <nathan.collins@kdab.com>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use i_slint_core::cursor::MouseCursorInner;
use i_slint_core::input::{InputCapture, InternalKeyEvent, KeyEventType, MouseEvent, key_codes};
use i_slint_core::items::{BuiltInMouseCursor, ItemRc};
use i_slint_core::lengths::LogicalPoint;
use i_slint_core::platform::PointerEventButton;
use i_slint_core::window::{WindowAdapter, WindowAdapterRc};

use crate::inspector::InspectorOverlay;
use crate::protocol::{
    PreviewToDebuggerNotification, PreviewToLsp, PreviewToLspMessage, SystemTestHandle,
};

/// The debugger's inspect mode: while enabled, it takes the app's pointer and key input,
/// highlights the element under the pointer and sends each left click as a selection.
/// Escape leaves it.
pub(crate) struct InspectMode {
    to_editor: Weak<dyn PreviewToLsp>,
    overlay: RefCell<Weak<InspectorOverlay>>,
    enabled: Cell<bool>,
    pressed_window: RefCell<Option<Weak<dyn WindowAdapter>>>,
    escape_pressed: Cell<bool>,
}

impl InspectMode {
    pub(crate) fn new(to_editor: Weak<dyn PreviewToLsp>) -> Rc<Self> {
        Rc::new(Self {
            to_editor,
            overlay: RefCell::default(),
            enabled: Cell::new(false),
            pressed_window: RefCell::default(),
            escape_pressed: Cell::new(false),
        })
    }

    pub(crate) fn set_overlay(&self, overlay: Weak<InspectorOverlay>) {
        *self.overlay.borrow_mut() = overlay;
    }

    pub(crate) fn set_enabled(self: &Rc<Self>, enabled: bool) -> bool {
        self.set_capture(enabled.then(|| self.clone() as Rc<dyn InputCapture>))
    }

    fn set_capture(&self, capture: Option<Rc<dyn InputCapture>>) -> bool {
        let enabled = capture.is_some();
        if self.enabled.get() == enabled {
            return false;
        }
        self.pressed_window.take();
        self.escape_pressed.set(false);
        if let Err(error) = i_slint_core::context::set_input_capture(capture) {
            tracing::warn!("Cannot change the input capture of inspect mode: {error}");
            return false;
        }
        self.enabled.set(enabled);
        if !enabled {
            self.set_hover(None);
        }
        true
    }

    pub(crate) fn clear_hover(&self) {
        self.set_hover(None);
    }

    fn set_hover(&self, item: Option<&ItemRc>) {
        if let Some(overlay) = self.overlay.borrow().upgrade() {
            overlay.set_hover(item.map(ItemRc::downgrade));
        }
    }

    fn element_at(
        window: &WindowAdapterRc,
        position: LogicalPoint,
    ) -> Option<(SystemTestHandle, ItemRc)> {
        let position = i_slint_core::lengths::logical_position_to_api(position);
        let element = crate::system_testing::element_at(window, position).and_then(|handle| {
            handle.map(|handle| Ok((handle, crate::system_testing::item(handle)?))).transpose()
        });
        element.unwrap_or_else(|error| {
            tracing::debug!("No element to inspect at {position:?}: {error}");
            None
        })
    }

    fn notify(&self, notification: PreviewToDebuggerNotification) {
        let Some(to_editor) = self.to_editor.upgrade() else { return };
        to_editor.send(&PreviewToLspMessage::DebuggerNotification(notification)).ok();
    }
}

impl InputCapture for InspectMode {
    fn cursor(&self) -> MouseCursorInner {
        MouseCursorInner::BuiltIn(BuiltInMouseCursor::Crosshair)
    }

    fn pointer_event(&self, window: &WindowAdapterRc, event: &MouseEvent) {
        let position = match event {
            MouseEvent::Exit => {
                if let Some(overlay) = self.overlay.borrow().upgrade() {
                    overlay.clear_hover_in(window);
                }
                return;
            }
            MouseEvent::Moved { position, .. }
            | MouseEvent::Pressed { position, .. }
            | MouseEvent::Released { position, .. } => *position,
            _ => return,
        };
        let element = Self::element_at(window, position);
        self.set_hover(element.as_ref().map(|(_, item)| item));
        match event {
            MouseEvent::Pressed { button: PointerEventButton::Left, .. } => {
                *self.pressed_window.borrow_mut() = Some(Rc::downgrade(window));
            }
            MouseEvent::Released { button: PointerEventButton::Left, .. } => {
                let pressed_here = self
                    .pressed_window
                    .take()
                    .is_some_and(|pressed| pressed.ptr_eq(&Rc::downgrade(window)));
                if let Some((handle, _)) = element.filter(|_| pressed_here) {
                    self.notify(PreviewToDebuggerNotification::InspectSelected {
                        handle,
                        source: None,
                    });
                }
            }
            _ => {}
        }
    }

    fn key_event(&self, _window: &WindowAdapterRc, event: &InternalKeyEvent) {
        if !event.key_event.text.starts_with(key_codes::Escape) {
            return;
        }
        match event.event_type {
            KeyEventType::KeyPressed if !event.key_event.repeat => self.escape_pressed.set(true),
            KeyEventType::KeyReleased if self.escape_pressed.get() => {
                self.set_capture(None);
                self.notify(PreviewToDebuggerNotification::InspectModeLeft);
            }
            _ => {}
        }
    }
}
