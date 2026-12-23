// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

//! Whether a pointer event dispatched to a window is accepted, depending on what's under the pointer.

use slint::platform::WindowEventDispatchResult::{self, *};
use slint::platform::{PointerEventButton, WindowEvent};
use slint::{ComponentHandle, LogicalPosition};

slint::slint! {
    #[edition = "1.20"]
    export global Api {
        pure callback make-data() -> data-transfer;
    }

    export component WithTouchArea inherits Window {
        width: 200px;
        height: 200px;
        TouchArea { }
    }

    export component Empty inherits Window {
        width: 200px;
        height: 200px;
        Rectangle { background: #abc; }
    }

    export component WithFlickable inherits Window {
        width: 200px;
        height: 200px;
        Flickable {
            content-width: 400px;
            content-height: 400px;
            Rectangle { background: #abc; }
        }
    }

    export component DragToDropArea inherits Window {
        width: 200px;
        height: 200px;
        VerticalLayout {
            DragArea {
                data: Api.make-data();
                allow-copy: true;
                Rectangle { background: #abc; }
            }
            DropArea {
                can-drop(_) => { DragAction.copy }
                Rectangle { background: #cba; }
            }
        }
    }

    export component DragOnly inherits Window {
        width: 200px;
        height: 200px;
        DragArea {
            data: Api.make-data();
            allow-copy: true;
            Rectangle { background: #abc; }
        }
    }
}

const LEFT: PointerEventButton = PointerEventButton::Left;

fn dispatch(window: &slint::Window, event: WindowEvent) -> WindowEventDispatchResult {
    window.dispatch_event_with_result(event).unwrap()
}

fn pressed(x: f32, y: f32) -> WindowEvent {
    WindowEvent::PointerPressed { position: LogicalPosition::new(x, y), button: LEFT }
}

fn scrolled(x: f32, y: f32) -> WindowEvent {
    WindowEvent::PointerScrolled {
        position: LogicalPosition::new(x, y),
        delta_x: 0.,
        delta_y: -30.,
    }
}

/// Drags from `start` to `end` and returns the result of the release that ends the drag.
fn drag(
    window: &slint::Window,
    start: LogicalPosition,
    end: LogicalPosition,
) -> WindowEventDispatchResult {
    window.dispatch_event(WindowEvent::PointerMoved { position: start });
    window.dispatch_event(WindowEvent::PointerPressed { position: start, button: LEFT });
    for i in 1..=10 {
        let t = i as f32 / 10.;
        let position =
            LogicalPosition::new(start.x + (end.x - start.x) * t, start.y + (end.y - start.y) * t);
        i_slint_backend_testing::mock_elapsed_time(16);
        window.dispatch_event(WindowEvent::PointerMoved { position });
    }
    dispatch(window, WindowEvent::PointerReleased { position: end, button: LEFT })
}

#[test]
fn pointer_pressed_over_touch_area_is_accepted() {
    i_slint_backend_testing::init_no_event_loop();
    let app = WithTouchArea::new().unwrap();
    assert_eq!(dispatch(app.window(), pressed(50., 50.)), Accepted);
}

#[test]
fn pointer_pressed_with_no_handler_is_rejected() {
    i_slint_backend_testing::init_no_event_loop();
    let app = Empty::new().unwrap();
    assert_eq!(dispatch(app.window(), pressed(50., 50.)), Rejected);
}

#[test]
fn pointer_scrolled_over_flickable_is_accepted() {
    i_slint_backend_testing::init_no_event_loop();
    let app = WithFlickable::new().unwrap();
    assert_eq!(dispatch(app.window(), scrolled(100., 100.)), Accepted);
}

#[test]
fn pointer_pressed_inside_flickable_is_accepted() {
    // The Flickable delays the press to tell a click from a flick,
    // and that counts as accepted before any child gets the press.
    i_slint_backend_testing::init_no_event_loop();
    let app = WithFlickable::new().unwrap();
    assert_eq!(dispatch(app.window(), pressed(100., 100.)), Accepted);
}

#[test]
fn pointer_exited_is_always_accepted() {
    i_slint_backend_testing::init_no_event_loop();
    let app = Empty::new().unwrap();
    assert_eq!(dispatch(app.window(), WindowEvent::PointerExited), Accepted);
}

#[test]
fn pointer_scrolled_over_empty_area_is_rejected() {
    i_slint_backend_testing::init_no_event_loop();
    let app = Empty::new().unwrap();
    assert_eq!(dispatch(app.window(), scrolled(100., 100.)), Rejected);
}

#[test]
fn pointer_moved_over_empty_area_is_rejected() {
    i_slint_backend_testing::init_no_event_loop();
    let app = Empty::new().unwrap();
    let event = WindowEvent::PointerMoved { position: LogicalPosition::new(50., 50.) };
    assert_eq!(dispatch(app.window(), event), Rejected);
}

#[test]
fn pointer_moved_while_touch_area_is_pressed_is_accepted() {
    // Without the grab of the press, a move over a TouchArea is hover only.
    i_slint_backend_testing::init_no_event_loop();
    let app = WithTouchArea::new().unwrap();
    app.window().dispatch_event(pressed(50., 50.));
    let event = WindowEvent::PointerMoved { position: LogicalPosition::new(60., 60.) };
    assert_eq!(dispatch(app.window(), event), Accepted);
}

#[test]
fn pointer_released_outside_grabbed_touch_area_is_accepted() {
    i_slint_backend_testing::init_no_event_loop();
    let app = WithTouchArea::new().unwrap();
    let position = LogicalPosition::new(250., 250.);
    app.window().dispatch_event(pressed(20., 20.));
    app.window().dispatch_event(WindowEvent::PointerMoved { position });
    let event = WindowEvent::PointerReleased { position, button: LEFT };
    assert_eq!(dispatch(app.window(), event), Accepted);
}

#[test]
fn pointer_released_at_end_of_drag_is_accepted_if_droparea_accepted() {
    i_slint_backend_testing::init_no_event_loop();
    let app = DragToDropArea::new().unwrap();
    app.global::<Api>().on_make_data(|| slint::SharedString::from("payload").into());
    let result =
        drag(app.window(), LogicalPosition::new(100., 50.), LogicalPosition::new(100., 150.));
    assert_eq!(result, Accepted);
}

#[test]
fn pointer_released_at_end_of_drag_is_rejected_if_no_droparea_accepted() {
    i_slint_backend_testing::init_no_event_loop();
    let app = DragOnly::new().unwrap();
    app.global::<Api>().on_make_data(|| slint::SharedString::from("payload").into());
    let result =
        drag(app.window(), LogicalPosition::new(50., 100.), LogicalPosition::new(150., 100.));
    assert_eq!(result, Rejected);
}
