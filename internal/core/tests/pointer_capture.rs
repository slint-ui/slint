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
