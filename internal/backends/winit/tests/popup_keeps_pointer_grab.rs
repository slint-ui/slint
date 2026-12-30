// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

//! A popup that receives a press keeps receiving the moves and the releases,
//! even when the pointer leaves the popup and another button is pressed over the parent window.
//! Moving the pointer from the popup to the parent window clears the popup's hover.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use slint::winit_031::{CustomApplicationHandler, EventResult, WinitWindowAccessor, winit};
use winit::event::ElementState::{Pressed, Released};
use winit::event::MouseButton::{Left, Right};
use winit::event::{ButtonSource, ElementState, MouseButton, PointerSource, WindowEvent};
use winit::raw_window_handle::RawWindowHandle;
use winit::window::WindowId;

slint::slint! {
    #[edition = "1.20"]
    export component App inherits Window {
        width: 300px;
        height: 200px;
        in-out property <int> parent-clicks;
        in-out property <bool> popup-pressed;
        in-out property <bool> popup-was-pressed;
        in-out property <bool> popup-hovered;

        popup := PopupWindow {
            x: 100px;
            y: 100px;
            width: 100px;
            height: 50px;
            close-policy: no-auto-close;
            TouchArea {
                changed has-hover => {
                    root.popup-hovered = self.has-hover;
                }
                changed pressed => {
                    root.popup-pressed = self.pressed;
                    if self.pressed {
                        root.popup-was-pressed = true;
                    }
                }
            }
        }

        TouchArea {
            clicked => {
                root.parent-clicks += 1;
                popup.show();
            }
        }
    }
}

fn pointer_event(
    scale_factor: f32,
    x: f32,
    y: f32,
    button: Option<(MouseButton, ElementState)>,
) -> WindowEvent {
    let position = slint::LogicalPosition::new(x, y).to_physical(scale_factor);
    let position = winit::dpi::PhysicalPosition::new(position.x as f64, position.y as f64);
    match button {
        Some((button, state)) => WindowEvent::PointerButton {
            device_id: None,
            state,
            position,
            primary: true,
            button: ButtonSource::Mouse(button),
            is_macos_activation_click: false,
        },
        None => WindowEvent::PointerMoved {
            device_id: None,
            position,
            primary: true,
            source: PointerSource::Mouse,
        },
    }
}

/// Records the windows in the order they receive their first event: the main window and the popup.
struct DragOutOfPopup {
    windows: Rc<RefCell<Vec<WindowId>>>,
    skipped: Rc<Cell<bool>>,
}

impl CustomApplicationHandler for DragOutOfPopup {
    fn window_event(
        &mut self,
        event_loop: &dyn winit::event_loop::ActiveEventLoop,
        window_id: WindowId,
        winit_window: Option<&dyn winit::window::Window>,
        slint_window: Option<&slint::Window>,
        event: &WindowEvent,
    ) -> EventResult {
        let (Some(winit_window), Some(slint_window)) = (winit_window, slint_window) else {
            return EventResult::Propagate;
        };
        let mut windows = self.windows.borrow_mut();
        if windows.contains(&window_id) {
            return EventResult::Propagate;
        }
        let scale_factor = slint_window.scale_factor();
        let events = match windows.len() {
            0 if !matches!(event, WindowEvent::RedrawRequested) => return EventResult::Propagate,
            0 => {
                // X11 shows popups inside their parent window.
                let handle = winit_window.rwh_06_window_handle().window_handle().unwrap();
                if matches!(handle.as_raw(), RawWindowHandle::Xlib(_) | RawWindowHandle::Xcb(_)) {
                    self.skipped.set(true);
                    slint::quit_event_loop().unwrap();
                    return EventResult::Propagate;
                }
                // Click the main window to open the popup.
                vec![
                    pointer_event(scale_factor, 15., 15., None),
                    pointer_event(scale_factor, 15., 15., Some((Left, Pressed))),
                    pointer_event(scale_factor, 15., 15., Some((Left, Released))),
                ]
            }
            // Wait until the platform has placed the popup.
            1 if winit_window.outer_position().is_err() => return EventResult::Propagate,
            // Press inside the popup, then drag to the parent window above,
            // and click and release there with another button.
            // Then hover the popup and move to the parent window without a button.
            1 => {
                slint::quit_event_loop().unwrap();
                vec![
                    pointer_event(scale_factor, 10., 10., None),
                    pointer_event(scale_factor, 10., 10., Some((Left, Pressed))),
                    pointer_event(scale_factor, -50., -50., None),
                    pointer_event(scale_factor, -50., -50., Some((Right, Pressed))),
                    pointer_event(scale_factor, -50., -50., Some((Right, Released))),
                    pointer_event(scale_factor, -50., -50., Some((Left, Released))),
                    pointer_event(scale_factor, 10., 10., None),
                    pointer_event(scale_factor, -50., -50., None),
                ]
            }
            _ => vec![],
        };
        windows.push(window_id);
        drop(windows);
        for event in events {
            slint_window.dispatch_winit_window_event(event_loop, &event).unwrap();
        }
        EventResult::Propagate
    }
}

fn main() {
    let windows = Rc::new(RefCell::new(Vec::new()));
    let skipped = Rc::new(Cell::new(false));
    slint::BackendSelector::new()
        .backend_name("winit".into())
        .with_winit_custom_application_handler(DragOutOfPopup {
            windows: windows.clone(),
            skipped: skipped.clone(),
        })
        .select()
        .unwrap();

    let app = App::new().unwrap();
    app.show().unwrap();
    slint::Timer::single_shot(Duration::from_secs(10), || slint::quit_event_loop().unwrap());
    slint::run_event_loop().unwrap();

    if skipped.get() {
        eprintln!("skipped: popups aren't native windows on X11");
        return;
    }
    assert_eq!(windows.borrow().len(), 2, "the popup didn't open");
    assert!(app.get_popup_was_pressed(), "the popup didn't get the press");
    assert!(!app.get_popup_pressed(), "the popup didn't get the release");
    assert!(!app.get_popup_hovered(), "the popup still shows hover after the pointer left it");
    assert_eq!(app.get_parent_clicks(), 1, "the parent window got the drag");
}
