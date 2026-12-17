// Copyright © 2026 Klarälvdalens Datakonsult AB, a KDAB Group company <info@kdab.com>, author Nathan Collins <nathan.collins@kdab.com>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

//! An input capture takes the pointer and key input of every window of the app.

use std::cell::RefCell;
use std::rc::{Rc, Weak};

use i_slint_backend_testing as testing;
use i_slint_core::context::set_input_capture;
use i_slint_core::input::{
    InputCapture, InternalKeyEvent, KeyEventType, MouseEvent, TouchHistory, TouchPhase,
};
use i_slint_core::lengths::LogicalPoint;
use i_slint_core::platform::{
    InternalEvent, WindowAdapter, WindowEvent, WindowEventDispatchResult,
};
use i_slint_core::window::{WindowAdapterRc, WindowInner};
use slint::platform::{Key, PointerEventButton};
use slint::{ComponentHandle, LogicalPosition, SharedString};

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
    keys: RefCell<Vec<(Weak<dyn WindowAdapter>, InternalKeyEvent)>>,
}

impl InputCapture for Recorder {
    fn pointer_event(&self, window: &WindowAdapterRc, event: &MouseEvent) {
        self.events.borrow_mut().push((Rc::downgrade(window), event.clone()));
    }

    fn key_event(&self, window: &WindowAdapterRc, event: &InternalKeyEvent) {
        self.keys.borrow_mut().push((Rc::downgrade(window), event.clone()));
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
    set_input_capture(Some(recorder.clone())).unwrap();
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

    set_input_capture(None).unwrap();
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

    set_input_capture(None).unwrap();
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

    set_input_capture(None).unwrap();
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

    set_input_capture(None).unwrap();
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

    let previous = set_input_capture(None).unwrap().expect("the capture was set");
    assert!(std::ptr::addr_eq(Rc::as_ptr(&previous), Rc::as_ptr(&recorder)));
    testing::send_mouse_click(&app, 50., 50.);
    assert_eq!(app.get_clicks(), 1);
}

/// Ends the capture on the first press it takes.
struct ClearOnPress;

impl InputCapture for ClearOnPress {
    fn pointer_event(&self, _: &WindowAdapterRc, event: &MouseEvent) {
        if matches!(event, MouseEvent::Pressed { .. }) {
            set_input_capture(None).unwrap();
        }
    }

    fn key_event(&self, _: &WindowAdapterRc, _: &InternalKeyEvent) {}
}

#[test]
fn a_capture_can_clear_itself() {
    testing::init_no_event_loop();
    let app = App::new().unwrap();
    set_input_capture(Some(Rc::new(ClearOnPress))).unwrap();

    press(app.window(), 50., 50.);
    release(app.window(), 50., 50.);
    assert_eq!(app.get_clicks(), 0);
    assert!(set_input_capture(None).unwrap().is_none());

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
fn the_app_keeps_its_hover_and_press_while_captured() {
    testing::init_no_event_loop();
    let app = frozen_app();
    move_to(app.window(), 50., 50.);
    press(app.window(), 50., 50.);
    assert!(app.get_hover() && app.get_pressed());

    let _recorder = capture();
    move_to(app.window(), 250., 50.);
    release(app.window(), 250., 50.);
    move_to(app.window(), 150., 150.);
    assert!(app.get_hover() && app.get_pressed());
    assert_eq!(
        cursor(app.window()),
        i_slint_core::cursor::MouseCursorInner::default(),
        "the capture's cursor"
    );

    set_input_capture(None).unwrap();
    assert!(!app.get_pressed(), "ending the capture cancels the held press");
    assert!(!app.get_hover());
    assert_eq!(app.get_clicks(), 0);
    move_to(app.window(), 50., 50.);
    assert!(app.get_hover(), "hover follows the next move");
    assert_eq!(cursor(app.window()), built_in(i_slint_core::items::BuiltInMouseCursor::Pointer));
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

    set_input_capture(None).unwrap();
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

    set_input_capture(None).unwrap();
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

    set_input_capture(None).unwrap();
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
    set_input_capture(None).unwrap();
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
                set_input_capture(Some(again.clone())).unwrap();
            }
        }
    });

    set_input_capture(None).unwrap();
    assert!(!first.get_pressed() && !second.get_pressed());
    assert_eq!(again.len(), 0, "the new capture takes no exit");

    first.on_pressed_changed(|_| ());
    set_input_capture(None).unwrap();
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

    set_input_capture(None).unwrap();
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

    set_input_capture(None).unwrap();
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
    set_input_capture(None).unwrap();
    assert!(!app.get_pinch_active());
    assert!(!app.get_hover(), "under the pointer, before its next move");
    assert!(!app.get_pinch_hover(), "in the middle of the handler");

    move_to(app.window(), 50., 50.);
    assert!(app.get_hover());
}

/// Shows `cursor`, and ends the capture on a press when `clear_on_press` is set.
struct CursorCapture {
    cursor: i_slint_core::cursor::MouseCursorInner,
    clear_on_press: bool,
}

impl InputCapture for CursorCapture {
    fn pointer_event(&self, _: &WindowAdapterRc, event: &MouseEvent) {
        if self.clear_on_press && matches!(event, MouseEvent::Pressed { .. }) {
            set_input_capture(None).unwrap();
        }
    }

    fn key_event(&self, _: &WindowAdapterRc, _: &InternalKeyEvent) {}

    fn cursor(&self) -> i_slint_core::cursor::MouseCursorInner {
        self.cursor.clone()
    }
}

fn built_in(
    cursor: i_slint_core::items::BuiltInMouseCursor,
) -> i_slint_core::cursor::MouseCursorInner {
    i_slint_core::cursor::MouseCursorInner::BuiltIn(cursor)
}

#[test]
fn a_captured_window_shows_the_capture_cursor() {
    use i_slint_core::items::BuiltInMouseCursor as MouseCursor;
    testing::init_no_event_loop();
    let app = frozen_app();
    move_to(app.window(), 50., 50.);
    assert_eq!(cursor(app.window()), built_in(MouseCursor::Pointer));

    set_input_capture(Some(Rc::new(CursorCapture {
        cursor: built_in(MouseCursor::Crosshair),
        clear_on_press: false,
    })))
    .unwrap();
    move_to(app.window(), 60., 60.);
    assert_eq!(cursor(app.window()), built_in(MouseCursor::Crosshair));

    set_input_capture(None).unwrap();
    move_to(app.window(), 50., 50.);
    assert_eq!(cursor(app.window()), built_in(MouseCursor::Pointer));
}

/// On Wayland, hiding a window destroys its native window, and the one shown next has the default cursor.
#[test]
fn a_window_shown_again_shows_the_capture_cursor() {
    use i_slint_core::items::BuiltInMouseCursor as MouseCursor;
    use i_slint_core::window::WindowAdapterInternal as _;
    testing::init_no_event_loop();
    let app = frozen_app();
    app.show().unwrap();
    set_input_capture(Some(Rc::new(CursorCapture {
        cursor: built_in(MouseCursor::Crosshair),
        clear_on_press: false,
    })))
    .unwrap();
    move_to(app.window(), 60., 60.);
    assert_eq!(cursor(app.window()), built_in(MouseCursor::Crosshair));

    app.hide().unwrap();
    testing::access_testing_window(app.window(), |window| {
        window.set_mouse_cursor(built_in(MouseCursor::Default));
    });
    app.show().unwrap();
    move_to(app.window(), 60., 60.);
    assert_eq!(cursor(app.window()), built_in(MouseCursor::Crosshair));
    set_input_capture(None).unwrap();
}

#[test]
fn a_capture_that_ends_itself_leaves_the_app_cursor() {
    use i_slint_core::items::BuiltInMouseCursor as MouseCursor;
    testing::init_no_event_loop();
    let app = frozen_app();
    set_input_capture(Some(Rc::new(CursorCapture {
        cursor: built_in(MouseCursor::Crosshair),
        clear_on_press: true,
    })))
    .unwrap();
    move_to(app.window(), 60., 60.);
    assert_eq!(cursor(app.window()), built_in(MouseCursor::Crosshair));

    press(app.window(), 60., 60.);
    assert_eq!(
        cursor(app.window()),
        built_in(MouseCursor::Default),
        "the app's cursor after the exit"
    );
    move_to(app.window(), 50., 50.);
    assert_eq!(cursor(app.window()), built_in(MouseCursor::Pointer));
}

/// A window whose renderer draws the mouse cursor, as on a display without a windowing system.
struct RenderedCursorWindow {
    window: slint::Window,
    renderer: slint::platform::software_renderer::SoftwareRenderer,
    size: std::cell::Cell<slint::PhysicalSize>,
}

impl WindowAdapter for RenderedCursorWindow {
    fn window(&self) -> &slint::Window {
        &self.window
    }

    fn renderer(&self) -> &dyn slint::platform::Renderer {
        &self.renderer
    }

    fn size(&self) -> slint::PhysicalSize {
        self.size.get()
    }

    fn set_size(&self, size: slint::WindowSize) {
        let scale_factor = self.window.scale_factor();
        self.size.set(size.to_physical(scale_factor));
        self.window.dispatch_event(WindowEvent::Resized { size: size.to_logical(scale_factor) });
    }

    fn internal(
        &self,
        _: i_slint_core::InternalToken,
    ) -> Option<&dyn i_slint_core::window::WindowAdapterInternal> {
        Some(self)
    }
}

impl i_slint_core::window::WindowAdapterInternal for RenderedCursorWindow {
    fn set_mouse_cursor(
        &self,
        cursor: i_slint_core::cursor::MouseCursorInner,
    ) -> i_slint_core::cursor::MouseCursorHandling {
        i_slint_core::cursor::MouseCursorHandling::render_with_default_image(&cursor, || {
            square(slint::Rgba8Pixel::new(0, 0, 255, 255))
        })
    }
}

struct RenderedCursorPlatform;

impl slint::platform::Platform for RenderedCursorPlatform {
    fn create_window_adapter(&self) -> Result<WindowAdapterRc, slint::PlatformError> {
        Ok(Rc::new_cyclic(|weak: &Weak<RenderedCursorWindow>| RenderedCursorWindow {
            window: slint::Window::new(weak.clone()),
            renderer:
                slint::platform::software_renderer::SoftwareRenderer::new_with_repaint_buffer_type(
                    slint::platform::software_renderer::RepaintBufferType::NewBuffer,
                ),
            size: Default::default(),
        }))
    }
}

fn square(color: slint::Rgba8Pixel) -> slint::Image {
    let mut buffer = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::new(4, 4);
    buffer.make_mut_slice().fill(color);
    slint::Image::from_rgba8(buffer)
}

const RED: slint::Rgb8Pixel = slint::Rgb8Pixel { r: 255, g: 0, b: 0 };

fn render(app: &frozen::Frozen) -> Vec<slint::Rgb8Pixel> {
    let mut pixels = vec![slint::Rgb8Pixel::default(); 300 * 300];
    let adapter = WindowInner::from_pub(app.window()).window_adapter();
    let internal = adapter.internal(i_slint_core::InternalToken).unwrap();
    let window = (internal as &dyn std::any::Any).downcast_ref::<RenderedCursorWindow>().unwrap();
    window.renderer.render(&mut pixels, 300);
    pixels
}

#[test]
fn a_renderer_drawn_cursor_shows_the_capture_cursor_at_the_pointer() {
    slint::platform::set_platform(Box::new(RenderedCursorPlatform)).unwrap();
    let app = frozen_app();
    app.window().set_size(slint::PhysicalSize::new(300, 300));
    app.show().unwrap();
    set_input_capture(Some(Rc::new(CursorCapture {
        cursor: i_slint_core::cursor::MouseCursorInner::CustomMouseCursor {
            image: square(slint::Rgba8Pixel::new(255, 0, 0, 255)),
            hotspot_x: 0,
            hotspot_y: 0,
        },
        clear_on_press: false,
    })))
    .unwrap();

    move_to(app.window(), 10., 10.);
    let pixels = render(&app);
    assert_eq!(pixels[10 * 300 + 10], RED);

    move_to(app.window(), 40., 40.);
    let pixels = render(&app);
    assert_eq!(pixels[40 * 300 + 40], RED);
    assert_ne!(pixels[10 * 300 + 10], RED);
    set_input_capture(None).unwrap();
}

/// Replaces itself with `next` on a press.
struct ReplaceOnPress {
    next: Rc<dyn InputCapture>,
}

impl InputCapture for ReplaceOnPress {
    fn pointer_event(&self, _: &WindowAdapterRc, event: &MouseEvent) {
        if matches!(event, MouseEvent::Pressed { .. }) {
            set_input_capture(None).unwrap();
            set_input_capture(Some(self.next.clone())).unwrap();
        }
    }

    fn key_event(&self, _: &WindowAdapterRc, _: &InternalKeyEvent) {}
}

#[test]
fn a_capture_set_inside_pointer_event_restores_the_app_cursor_when_it_ends() {
    use i_slint_core::items::BuiltInMouseCursor as MouseCursor;
    testing::init_no_event_loop();
    let app = frozen_app();
    let next =
        Rc::new(CursorCapture { cursor: built_in(MouseCursor::Crosshair), clear_on_press: false });
    set_input_capture(Some(Rc::new(ReplaceOnPress { next }))).unwrap();
    press(app.window(), 60., 60.);
    assert_eq!(cursor(app.window()), built_in(MouseCursor::Crosshair));

    set_input_capture(None).unwrap();
    assert_eq!(cursor(app.window()), built_in(MouseCursor::Default));
}

mod keys {
    slint::slint! {
        #[edition = "1.20"]
        export component Keys inherits Window {
            width: 200px;
            height: 200px;
            forward-focus: scope;
            in-out property <string> log;
            in-out property <bool> scope-visible: true;
            in-out property <bool> show-third;
            out property <bool> pressed: area.pressed;
            callback released();
            callback focus-second();
            focus-second => { second.focus(); }
            callback show-popup();
            show-popup => { popup.show(); }

            MenuBar {
                Menu {
                    title: "File";
                    MenuItem {
                        title: "New";
                        shortcut: @keys(Control + N);
                        activated => { root.log += "[New]"; }
                    }
                }
            }

            scope := FocusScope {
                visible: root.scope-visible;
                key-pressed(event) => {
                    root.log += (event.modifiers.shift ? "S+" : "+") + event.text;
                    accept
                }
                key-released(event) => {
                    root.log += (event.modifiers.shift ? "S" : "") + (area.pressed ? "P" : "");
                    root.log += "-" + event.text;
                    root.released();
                    accept
                }
            }

            second := FocusScope {
                key-released(event) => { root.log += "2-" + event.text; accept }
            }

            if root.show-third: FocusScope {
                init => { self.focus(); }
                key-released(event) => { root.log += "3-" + event.text; accept }
            }

            area := TouchArea { }

            popup := PopupWindow {
                x: 100px; y: 100px; width: 50px; height: 50px;
                close-policy: close-on-click-outside;
            }
        }
    }
}

fn key(window: &slint::Window, text: impl Into<SharedString>, pressed: bool) {
    let text = text.into();
    let event =
        if pressed { WindowEvent::KeyPressed { text } } else { WindowEvent::KeyReleased { text } };
    assert_eq!(
        window.dispatch_event_with_result(event).unwrap(),
        WindowEventDispatchResult::Accepted
    );
}

#[test]
fn captured_keys_reach_the_capture_and_not_the_app() {
    testing::init_no_event_loop();
    let app = keys::Keys::new().unwrap();
    key(app.window(), 'a', true);
    key(app.window(), 'a', false);
    assert_eq!(app.get_log(), "+a-a");
    app.set_log(Default::default());

    let recorder = capture();
    key(app.window(), 'a', true);
    key(app.window(), 'a', false);
    assert_eq!(app.get_log(), "");
    let window = adapter(app.window());
    let keys = recorder.keys.take();
    assert!(keys.iter().all(|(w, _)| is_window(w, &window)));
    let keys: Vec<_> =
        keys.iter().map(|(_, e)| (e.event_type, e.key_event.text.as_str())).collect();
    assert_eq!(keys, [(KeyEventType::KeyPressed, "a"), (KeyEventType::KeyReleased, "a")]);

    set_input_capture(None).unwrap();
    key(app.window(), 'a', true);
    assert_eq!(app.get_log(), "+a");
}

#[test]
fn a_captured_key_triggers_no_menu_shortcut() {
    testing::init_no_event_loop();
    let app = keys::Keys::new().unwrap();
    testing::send_key_combo(&app, [Key::Control, Key::N]);
    assert!(app.get_log().contains("[New]"));
    app.set_log(Default::default());

    let recorder = capture();
    testing::send_key_combo(&app, [Key::Control, Key::N]);
    assert_eq!(app.get_log(), "");
    assert!(recorder.keys.borrow()[1].1.key_event.modifiers.control);
    set_input_capture(None).unwrap();
}

#[test]
fn a_captured_escape_closes_no_popup() {
    testing::init_no_event_loop();
    let app = keys::Keys::new().unwrap();
    app.invoke_show_popup();
    let popups = || WindowInner::from_pub(app.window()).sub_windows().len();
    assert_eq!(popups(), 1);

    let _recorder = capture();
    key(app.window(), Key::Escape, true);
    key(app.window(), Key::Escape, false);
    assert_eq!(popups(), 1);

    set_input_capture(None).unwrap();
    key(app.window(), Key::Escape, true);
    assert_eq!(popups(), 0);
}

#[test]
fn modifiers_are_tracked_while_captured() {
    testing::init_no_event_loop();
    let app = keys::Keys::new().unwrap();
    key(app.window(), Key::Shift, true);
    let _recorder = capture();
    key(app.window(), Key::Shift, false);
    set_input_capture(None).unwrap();
    app.set_log(Default::default());
    key(app.window(), 'a', true);
    assert_eq!(app.get_log(), "+a", "Shift was released while captured");

    let _recorder = capture();
    key(app.window(), Key::Shift, true);
    set_input_capture(None).unwrap();
    app.set_log(Default::default());
    key(app.window(), 'A', true);
    assert_eq!(app.get_log(), "S+A", "Shift was pressed while captured");
}

#[test]
fn a_release_missed_while_captured_is_sent_when_the_capture_ends() {
    testing::init_no_event_loop();
    let app = keys::Keys::new().unwrap();
    key(app.window(), 'a', true);

    let _recorder = capture();
    key(app.window(), Key::Shift, true);
    key(app.window(), 'a', false);
    key(app.window(), Key::Shift, false);
    assert_eq!(app.get_log(), "+a");

    set_input_capture(None).unwrap();
    assert_eq!(app.get_log(), "+aS-a", "with the modifiers of the moment the key was let go");

    let _recorder = capture();
    set_input_capture(None).unwrap();
    assert_eq!(app.get_log(), "+aS-a", "sent once");
}

#[test]
fn a_missed_release_goes_to_the_item_focused_when_the_capture_ends() {
    testing::init_no_event_loop();
    let app = keys::Keys::new().unwrap();
    key(app.window(), 'a', true);
    let _recorder = capture();
    key(app.window(), 'a', false);
    app.invoke_focus_second();
    set_input_capture(None).unwrap();
    assert_eq!(app.get_log(), "+a2-a");
}

#[test]
fn a_missed_release_goes_to_an_item_that_takes_the_focus_as_it_is_created() {
    testing::init_no_event_loop();
    let app = keys::Keys::new().unwrap();
    key(app.window(), 'a', true);
    let _recorder = capture();
    key(app.window(), 'a', false);
    app.set_show_third(true);
    set_input_capture(None).unwrap();
    assert_eq!(app.get_log(), "+a3-a");
}

#[test]
fn a_missed_release_of_a_menu_shortcut_reaches_no_item() {
    testing::init_no_event_loop();
    let app = keys::Keys::new().unwrap();
    key(app.window(), Key::N, true);
    let log = app.get_log();
    let _recorder = capture();
    key(app.window(), Key::Control, true);
    key(app.window(), Key::N, false);
    set_input_capture(None).unwrap();
    assert_eq!(app.get_log(), log);
}

#[test]
fn a_missed_release_reaches_no_hidden_item() {
    testing::init_no_event_loop();
    let app = keys::Keys::new().unwrap();
    key(app.window(), 'a', true);
    let _recorder = capture();
    key(app.window(), 'a', false);
    app.set_scope_visible(false);
    set_input_capture(None).unwrap();
    assert_eq!(app.get_log(), "+a");
}

#[test]
fn a_missed_release_is_sent_before_the_pointer_state_is_reset() {
    testing::init_no_event_loop();
    let app = keys::Keys::new().unwrap();
    move_to(app.window(), 100., 100.);
    press(app.window(), 100., 100.);
    assert!(app.get_pressed());
    key(app.window(), 'a', true);

    let _recorder = capture();
    release(app.window(), 100., 100.);
    key(app.window(), 'a', false);
    app.set_log(Default::default());
    set_input_capture(None).unwrap();
    assert_eq!(app.get_log(), "P-a");
    assert!(!app.get_pressed());
}

#[test]
fn a_key_pressed_and_released_while_captured_never_reaches_the_app() {
    testing::init_no_event_loop();
    let app = keys::Keys::new().unwrap();
    let _recorder = capture();
    key(app.window(), 'a', true);
    key(app.window(), 'a', false);
    let (enter, return_key) = (Key::Return, Key::Return);
    key(app.window(), enter, true);
    key(app.window(), return_key, true);
    key(app.window(), enter, false);
    key(app.window(), return_key, false);
    set_input_capture(None).unwrap();
    assert_eq!(app.get_log(), "");
}

#[test]
fn repeats_while_captured_do_not_hide_a_missed_release() {
    testing::init_no_event_loop();
    let app = keys::Keys::new().unwrap();
    key(app.window(), 'a', true);
    let _recorder = capture();
    app.window().dispatch_event(WindowEvent::KeyPressRepeated { text: 'a'.into() });
    key(app.window(), 'a', false);
    set_input_capture(None).unwrap();
    assert_eq!(app.get_log(), "+a-a");
}

struct EndOnEscape;

impl InputCapture for EndOnEscape {
    fn pointer_event(&self, _: &WindowAdapterRc, _: &MouseEvent) {}

    fn key_event(&self, _: &WindowAdapterRc, event: &InternalKeyEvent) {
        if event.event_type == KeyEventType::KeyReleased
            && event.key_event.text == SharedString::from(Key::Escape)
        {
            set_input_capture(None).unwrap();
        }
    }
}

#[test]
fn a_capture_that_ends_on_escape_keeps_escape_from_the_app() {
    testing::init_no_event_loop();
    let app = keys::Keys::new().unwrap();
    key(app.window(), 'a', true);
    set_input_capture(Some(Rc::new(EndOnEscape))).unwrap();
    key(app.window(), 'a', false);
    key(app.window(), Key::Escape, true);
    key(app.window(), Key::Escape, false);
    assert_eq!(app.get_log(), "+a-a");
    assert!(set_input_capture(None).unwrap().is_none());

    let _recorder = capture();
    set_input_capture(None).unwrap();
    assert_eq!(app.get_log(), "+a-a", "a later capture sends nothing more");
}

#[test]
fn replacing_the_capture_keeps_track_of_the_keys() {
    testing::init_no_event_loop();
    let app = keys::Keys::new().unwrap();
    key(app.window(), 'a', true);
    let _first = capture();
    key(app.window(), 'a', false);
    key(app.window(), 'b', true);
    let _second = capture();
    key(app.window(), 'b', false);
    assert_eq!(app.get_log(), "+a");
    set_input_capture(None).unwrap();
    assert_eq!(app.get_log(), "+a-a");
}

#[test]
fn a_capture_set_by_a_missed_release_starts_with_no_keys_and_no_window() {
    testing::init_no_event_loop();
    let app = keys::Keys::new().unwrap();
    move_to(app.window(), 100., 100.);
    press(app.window(), 100., 100.);
    key(app.window(), 'a', true);
    key(app.window(), 'b', true);

    let _recorder = capture();
    release(app.window(), 100., 100.);
    key(app.window(), 'c', true);
    key(app.window(), 'a', false);
    key(app.window(), 'b', false);
    app.set_log(Default::default());
    let again = Rc::new(Recorder::default());
    app.on_released({
        let again = again.clone();
        move || {
            set_input_capture(Some(again.clone())).unwrap();
        }
    });
    set_input_capture(None).unwrap();
    assert_eq!(app.get_log(), "P-aP-b");
    assert!(!app.get_pressed());
    assert!(again.keys.borrow().is_empty());
    assert_eq!(again.len(), 0);

    app.on_released(|| ());
    press(app.window(), 100., 100.);
    key(app.window(), 'c', false);
    set_input_capture(None).unwrap();
    assert_eq!(app.get_log(), "P-aP-b-c", "the new capture didn't take the press of c");
}

#[test]
fn a_missed_release_of_a_closed_window_is_dropped() {
    testing::init_no_event_loop();
    let app = keys::Keys::new().unwrap();
    let other = keys::Keys::new().unwrap();
    key(other.window(), 'a', true);
    key(app.window(), 'b', true);
    let _recorder = capture();
    key(other.window(), 'a', false);
    key(app.window(), 'b', false);
    drop(other);
    set_input_capture(None).unwrap();
    assert_eq!(app.get_log(), "+b-b");
}
