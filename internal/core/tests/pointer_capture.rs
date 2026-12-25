// Copyright © 2026 Klarälvdalens Datakonsult AB, a KDAB Group company <info@kdab.com>, author Nathan Collins <nathan.collins@kdab.com>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

//! A pointer capture takes the pointer input of every window of the app.

use std::cell::RefCell;
use std::rc::{Rc, Weak};

use i_slint_backend_testing as testing;
use i_slint_core::context::set_pointer_capture;
use i_slint_core::input::{MouseEvent, PointerCapture, TouchHistory, TouchPhase};
use i_slint_core::lengths::LogicalPoint;
use i_slint_core::platform::{
    InternalEvent, WindowAdapter, WindowEvent, WindowEventDispatchResult,
};
use i_slint_core::window::{WindowAdapterRc, WindowInner};
use slint::{ComponentHandle, LogicalPosition, platform::PointerEventButton};

slint::slint! {
    #[edition = "1.20"]
    export component App inherits Window {
        width: 200px;
        height: 200px;
        in-out property <int> clicks;
        in-out property <int> popup-clicks;
        out property <bool> pressed: area.pressed;
        out property <bool> hover: area.has-hover;
        callback show-popup();
        show-popup => { popup.show(); }

        area := TouchArea {
            x: 0; y: 0; width: 100px; height: 100px;
            clicked => { root.clicks += 1; }
        }

        popup := PopupWindow {
            x: 100px; y: 100px; width: 50px; height: 50px;
            close-policy: close-on-click-outside;
            TouchArea { clicked => { root.popup-clicks += 1; } }
        }
    }
}

mod second {
    slint::slint! {
        #[edition = "1.20"]
        export component Second inherits Window {
            width: 100px;
            height: 100px;
            in-out property <int> clicks;
            TouchArea { clicked => { root.clicks += 1; } }
        }
    }
}

/// Records each event it takes, with the window it arrived in.
#[derive(Default)]
struct Recorder {
    events: RefCell<Vec<(Weak<dyn WindowAdapter>, MouseEvent)>>,
}

impl PointerCapture for Recorder {
    fn pointer_event(&self, window: &WindowAdapterRc, event: &MouseEvent) {
        self.events.borrow_mut().push((Rc::downgrade(window), event.clone()));
    }
}

impl Recorder {
    fn windows(&self) -> Vec<Weak<dyn WindowAdapter>> {
        self.events.borrow().iter().map(|(window, _)| window.clone()).collect()
    }

    fn len(&self) -> usize {
        self.events.borrow().len()
    }
}

fn adapter(window: &slint::Window) -> WindowAdapterRc {
    WindowInner::from_pub(window).window_adapter()
}

fn is_window(weak: &Weak<dyn WindowAdapter>, window: &WindowAdapterRc) -> bool {
    std::ptr::addr_eq(weak.as_ptr(), Rc::as_ptr(window))
}

fn capture() -> Rc<Recorder> {
    let recorder = Rc::new(Recorder::default());
    set_pointer_capture(Some(recorder.clone())).unwrap();
    recorder
}

fn press(window: &slint::Window, x: f32, y: f32) -> WindowEventDispatchResult {
    window
        .dispatch_event_with_result(WindowEvent::PointerPressed {
            position: LogicalPosition::new(x, y),
            button: PointerEventButton::Left,
        })
        .unwrap()
}

fn release(window: &slint::Window, x: f32, y: f32) -> WindowEventDispatchResult {
    window
        .dispatch_event_with_result(WindowEvent::PointerReleased {
            position: LogicalPosition::new(x, y),
            button: PointerEventButton::Left,
        })
        .unwrap()
}

fn touch(window: &slint::Window, x: f32, y: f32, phase: TouchPhase) {
    window.dispatch_event(WindowEvent::internal(InternalEvent::Touch {
        id: 0,
        position: LogicalPoint::new(x, y),
        phase,
        event_time: None,
        history: TouchHistory::default(),
    }));
}

#[test]
fn captured_events_reach_the_capture_and_not_the_app() {
    testing::init_no_event_loop();
    let app = App::new().unwrap();
    let recorder = capture();

    assert_eq!(press(app.window(), 50., 50.), WindowEventDispatchResult::Accepted);
    assert!(!app.get_pressed());
    assert_eq!(release(app.window(), 50., 50.), WindowEventDispatchResult::Accepted);
    touch(app.window(), 50., 50., TouchPhase::Started);
    touch(app.window(), 50., 50., TouchPhase::Ended);
    assert_eq!(app.get_clicks(), 0);

    let window = adapter(app.window());
    assert!(recorder.windows().iter().all(|w| is_window(w, &window)));
    let events = recorder.events.borrow();
    assert!(
        matches!(events[0].1, MouseEvent::Pressed { position, .. } if position == LogicalPoint::new(50., 50.))
    );
    assert!(matches!(events[1].1, MouseEvent::Released { .. }));
    assert!(events[2..].iter().any(|(_, e)| matches!(e, MouseEvent::Pressed { .. })));
    assert!(events[2..].iter().any(|(_, e)| matches!(e, MouseEvent::Released { .. })));
    drop(events);

    set_pointer_capture(None).unwrap();
}

#[test]
fn a_captured_click_closes_no_popup() {
    testing::init_no_event_loop();
    let app = App::new().unwrap();
    app.invoke_show_popup();
    assert_eq!(WindowInner::from_pub(app.window()).sub_windows().len(), 1);

    let recorder = capture();
    testing::send_mouse_click(&app, 10., 10.);
    assert_eq!(WindowInner::from_pub(app.window()).sub_windows().len(), 1);
    testing::send_mouse_click(&app, 120., 120.);
    assert_eq!(app.get_popup_clicks(), 0);
    assert_eq!(recorder.len(), 6);

    set_pointer_capture(None).unwrap();
}

#[test]
fn a_native_popup_hands_its_events_to_the_capture() {
    testing::init_no_event_loop();
    let app = App::new().unwrap();
    testing::access_testing_window(app.window(), |w| w.use_native_popup(true));
    app.invoke_show_popup();
    let [popup] = &testing::native_popup_windows(app.window()).unwrap()[..] else {
        panic!("one native popup")
    };

    let recorder = capture();
    press(popup.window(), 10., 10.);
    release(popup.window(), 10., 10.);
    assert_eq!(app.get_popup_clicks(), 0);
    assert!(recorder.windows().iter().all(|w| is_window(w, popup)));
    assert!(
        matches!(recorder.events.borrow()[0].1, MouseEvent::Pressed { position, .. } if position == LogicalPoint::new(10., 10.))
    );

    set_pointer_capture(None).unwrap();
}

#[test]
fn a_window_shown_while_captured_hands_its_events_to_the_capture() {
    testing::init_no_event_loop();
    let app = App::new().unwrap();
    let recorder = capture();

    let second = second::Second::new().unwrap();
    second.show().unwrap();
    press(second.window(), 10., 10.);
    release(second.window(), 10., 10.);
    assert_eq!(second.get_clicks(), 0);
    let window = adapter(second.window());
    assert_eq!(recorder.len(), 2);
    assert!(recorder.windows().iter().all(|w| is_window(w, &window)));

    set_pointer_capture(None).unwrap();
    testing::send_mouse_click(&second, 10., 10.);
    assert_eq!(second.get_clicks(), 1);
    drop(app);
}

#[test]
fn clearing_the_capture_returns_events_to_the_app() {
    testing::init_no_event_loop();
    let app = App::new().unwrap();
    let recorder = capture();
    testing::send_mouse_click(&app, 50., 50.);
    assert_eq!(app.get_clicks(), 0);

    let previous = set_pointer_capture(None).unwrap().expect("the capture was set");
    assert!(std::ptr::addr_eq(Rc::as_ptr(&previous), Rc::as_ptr(&recorder)));
    testing::send_mouse_click(&app, 50., 50.);
    assert_eq!(app.get_clicks(), 1);
}

/// Ends the capture on the first press it takes.
struct ClearOnPress;

impl PointerCapture for ClearOnPress {
    fn pointer_event(&self, _: &WindowAdapterRc, event: &MouseEvent) {
        if matches!(event, MouseEvent::Pressed { .. }) {
            set_pointer_capture(None).unwrap();
        }
    }
}

#[test]
fn a_capture_can_clear_itself() {
    testing::init_no_event_loop();
    let app = App::new().unwrap();
    set_pointer_capture(Some(Rc::new(ClearOnPress))).unwrap();

    press(app.window(), 50., 50.);
    release(app.window(), 50., 50.);
    assert_eq!(app.get_clicks(), 0);
    assert!(set_pointer_capture(None).unwrap().is_none());

    testing::send_mouse_click(&app, 50., 50.);
    assert_eq!(app.get_clicks(), 1);
}

mod frozen {
    slint::slint! {
        #[edition = "1.20"]
        export component Frozen inherits Window {
            width: 300px;
            height: 300px;
            in-out property <int> clicks;
            out property <bool> pressed: area.pressed;
            out property <bool> hover: area.has-hover;
            out property <bool> dragging: drag.dragging;
            out property <bool> drag-finished;
            out property <bool> swiping: swipe.swiping;
            out property <length> swipe-x: swipe.current-position.x;
            out property <bool> popup-hover;
            out property <bool> popup-pressed;
            pure callback to-transfer(string) -> data-transfer;
            out property <int> popup-clicks;
            callback show-popup();
            show-popup => { popup.show(); }
            callback pressed-changed(bool);

            area := TouchArea {
                x: 0; y: 0; width: 100px; height: 100px;
                mouse-cursor: pointer;
                changed pressed => { root.pressed-changed(self.pressed); }
                clicked => { root.clicks += 1; }
            }

            drag := DragArea {
                x: 100px; y: 0; width: 100px; height: 100px;
                allow-copy: true;
                data: root.to-transfer("payload");
                drag-finished(action) => { root.drag-finished = true; }
            }

            in-out property <int> flicked-clicks;
            out property <bool> flicked-pressed: flicked.pressed;
            Flickable {
                x: 0; y: 200px; width: 200px; height: 100px;
                content-height: 400px;
                flicked := TouchArea {
                    clicked => { root.flicked-clicks += 1; }
                }
            }

            out property <bool> pinch-active: pinch.active;
            out property <bool> pinch-cancelled;
            out property <Point> pinch-cancelled-center;
            out property <bool> pinch-hover: pinched.has-hover;
            pinch := ScaleRotateGestureHandler {
                x: 200px; y: 0; width: 100px; height: 100px;
                cancelled => {
                    root.pinch-cancelled = true;
                    root.pinch-cancelled-center = self.center;
                }
                pinched := TouchArea { }
            }

            swipe := SwipeGestureHandler {
                x: 0; y: 100px; width: 300px; height: 100px;
                handle-swipe-right: true;
            }

            popup := PopupWindow {
                x: 200px; y: 200px; width: 50px; height: 50px;
                close-policy: no-auto-close;
                TouchArea {
                    clicked => { root.popup-clicks += 1; }
                    changed has-hover => { root.popup-hover = self.has-hover; }
                    changed pressed => { root.popup-pressed = self.pressed; }
                }
            }
        }
    }
}

fn frozen_app() -> frozen::Frozen {
    let app = frozen::Frozen::new().unwrap();
    app.on_to_transfer(slint::DataTransfer::from);
    app
}

fn move_to(window: &slint::Window, x: f32, y: f32) {
    window.dispatch_event(WindowEvent::PointerMoved { position: LogicalPosition::new(x, y) });
}

fn cursor(window: &slint::Window) -> i_slint_core::cursor::MouseCursorInner {
    testing::access_testing_window(window, |w| w.mouse_cursor())
}

#[test]
fn the_app_keeps_its_hover_press_and_cursor_while_captured() {
    testing::init_no_event_loop();
    let app = frozen_app();
    move_to(app.window(), 50., 50.);
    press(app.window(), 50., 50.);
    assert!(app.get_hover() && app.get_pressed());
    let app_cursor = cursor(app.window());

    let _recorder = capture();
    move_to(app.window(), 250., 50.);
    release(app.window(), 250., 50.);
    move_to(app.window(), 150., 150.);
    assert!(app.get_hover() && app.get_pressed());
    assert_eq!(cursor(app.window()), app_cursor);

    set_pointer_capture(None).unwrap();
    assert!(!app.get_pressed(), "ending the capture cancels the held press");
    assert!(!app.get_hover());
    assert_eq!(app.get_clicks(), 0);
    move_to(app.window(), 50., 50.);
    assert!(app.get_hover(), "hover follows the next move");
}

#[test]
fn a_gesture_held_at_the_capture_keeps_its_state() {
    testing::init_no_event_loop();
    let app = frozen_app();
    move_to(app.window(), 50., 150.);
    press(app.window(), 50., 150.);
    for x in [60., 80., 120.] {
        testing::mock_elapsed_time(20);
        move_to(app.window(), x, 150.);
    }
    assert!(app.get_swiping());
    let swipe_x = app.get_swipe_x();

    let _recorder = capture();
    testing::mock_elapsed_time(20);
    move_to(app.window(), 200., 150.);
    release(app.window(), 200., 150.);
    assert!(app.get_swiping());
    assert_eq!(app.get_swipe_x(), swipe_x);

    set_pointer_capture(None).unwrap();
    assert!(!app.get_swiping(), "ending the capture cancels the swipe");
}

#[test]
fn ending_the_capture_ends_an_in_window_drag() {
    testing::init_no_event_loop();
    let app = frozen_app();
    move_to(app.window(), 150., 50.);
    press(app.window(), 150., 50.);
    move_to(app.window(), 150., 80.);
    assert!(app.get_dragging());

    let _recorder = capture();
    release(app.window(), 150., 80.);
    assert!(app.get_dragging() && !app.get_drag_finished());

    set_pointer_capture(None).unwrap();
    assert!(app.get_drag_finished());
    assert!(!app.get_dragging());
}

#[test]
fn ending_the_capture_reaches_a_native_popup_window() {
    testing::init_no_event_loop();
    let app = frozen_app();
    testing::access_testing_window(app.window(), |w| w.use_native_popup(true));
    app.invoke_show_popup();
    let [popup] = &testing::native_popup_windows(app.window()).unwrap()[..] else {
        panic!("one native popup")
    };
    move_to(popup.window(), 10., 10.);
    press(popup.window(), 10., 10.);
    assert!(app.get_popup_hover() && app.get_popup_pressed());

    let _recorder = capture();
    release(popup.window(), 10., 10.);
    assert!(app.get_popup_pressed());

    set_pointer_capture(None).unwrap();
    assert!(!app.get_popup_pressed() && !app.get_popup_hover());
    assert_eq!(app.get_popup_clicks(), 0);
    move_to(popup.window(), 10., 10.);
    assert!(app.get_popup_hover());
}

#[test]
fn a_native_drag_dropped_while_captured_finishes_with_no_action() {
    use slint::private_unstable_api::re_exports::DragAction;
    testing::init_no_event_loop();
    let app = frozen_app();
    testing::access_testing_window(app.window(), |w| w.set_simulate_native_drag(true));
    move_to(app.window(), 150., 50.);
    press(app.window(), 150., 50.);
    move_to(app.window(), 150., 80.);

    let _recorder = capture();
    let action = testing::access_testing_window(app.window(), |w| {
        w.simulate_native_drop(app.window(), LogicalPosition::new(150., 50.))
    });
    assert_eq!(action, DragAction::None);
    assert!(app.get_drag_finished());
    set_pointer_capture(None).unwrap();
}

#[test]
fn a_capture_set_again_while_ending_starts_with_no_window() {
    testing::init_no_event_loop();
    let first = frozen_app();
    let second = frozen_app();
    for app in [&first, &second] {
        move_to(app.window(), 50., 50.);
        press(app.window(), 50., 50.);
    }

    let _recorder = capture();
    move_to(first.window(), 60., 60.);
    move_to(second.window(), 60., 60.);
    let again = Rc::new(Recorder::default());
    first.on_pressed_changed({
        let again = again.clone();
        move |pressed| {
            if !pressed {
                set_pointer_capture(Some(again.clone())).unwrap();
            }
        }
    });

    set_pointer_capture(None).unwrap();
    assert!(!first.get_pressed() && !second.get_pressed());
    assert_eq!(again.len(), 0, "the new capture takes no exit");

    first.on_pressed_changed(|_| ());
    set_pointer_capture(None).unwrap();
}

#[test]
fn a_delayed_press_is_not_delivered_while_captured() {
    testing::init_no_event_loop();
    let app = frozen_app();
    move_to(app.window(), 50., 250.);
    press(app.window(), 50., 250.);
    assert!(!app.get_flicked_pressed(), "the Flickable delays the press");

    let _recorder = capture();
    testing::mock_elapsed_time(1000);
    assert!(!app.get_flicked_pressed());

    set_pointer_capture(None).unwrap();
    testing::mock_elapsed_time(1000);
    assert!(!app.get_flicked_pressed());
    release(app.window(), 50., 250.);
    assert!(!app.get_flicked_pressed());
    assert_eq!(app.get_flicked_clicks(), 0);
}

fn pinch(window: &slint::Window, phase: TouchPhase) {
    window.dispatch_event(WindowEvent::internal(
        i_slint_core::input::BackendMouseEvent::PinchGesture {
            position: LogicalPoint::new(230., 20.),
            delta: 0.,
            phase,
        },
    ));
}

#[test]
fn ending_the_capture_cancels_an_active_pinch() {
    testing::init_no_event_loop();
    let app = frozen_app();
    pinch(app.window(), TouchPhase::Started);
    assert!(app.get_pinch_active());

    let _recorder = capture();
    pinch(app.window(), TouchPhase::Ended);
    assert!(app.get_pinch_active());

    set_pointer_capture(None).unwrap();
    assert!(!app.get_pinch_active());
    assert!(app.get_pinch_cancelled());
    let center = app.get_pinch_cancelled_center();
    assert_eq!((center.x, center.y), (50., 50.), "the middle of the handler");
    testing::send_mouse_click(&app, 50., 50.);
    assert_eq!(app.get_clicks(), 1);
}

#[test]
fn a_cancelled_pinch_leaves_no_hover() {
    testing::init_no_event_loop();
    let app = frozen_app();
    pinch(app.window(), TouchPhase::Started);
    assert!(app.get_pinch_active());

    let _recorder = capture();
    move_to(app.window(), 50., 50.);
    set_pointer_capture(None).unwrap();
    assert!(!app.get_pinch_active());
    assert!(!app.get_hover(), "under the pointer, before its next move");
    assert!(!app.get_pinch_hover(), "in the middle of the handler");

    move_to(app.window(), 50., 50.);
    assert!(app.get_hover());
}
