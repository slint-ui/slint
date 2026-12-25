// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

//! `select_word_on_long_press` of `TextInput` and `StyledText`,
//! and the selection handles of a `StyledText`, driven the way the Android backend drives them.
//! Every glyph of the `FixedTestFont` is 10 pixels wide.

use i_slint_core::window::InputMethodRequest;
use slint::LogicalPosition;
use slint::platform::{PointerEventButton, WindowEvent};

slint::slint! {
    #[edition = "1.20"]
    export component TestCase inherits Window {
        width: 300phx;
        height: 200phx;
        in-out property <string> test-text <=> input.text;
        out property <int> test-cursor-pos: input.cursor-position-byte-offset;
        out property <int> test-anchor-pos: input.anchor-position-byte-offset;
        out property <bool> input-focused: input.has-focus;
        init => { input.focus(); }
        input := TextInput {
            font-family: "FixedTestFont";
            font-size: 10px;
            y: 0;
            width: 100%;
            height: 100phx;
        }
        styled := StyledText {
            default-font-family: "FixedTestFont";
            default-font-size: 10px;
            y: 100phx;
            width: 100%;
            height: 100phx;
            selectable: true;
            text: @markdown("Lorem Ipsum Dolor Sit");
        }
    }
}

fn setup(text: &str) -> TestCase {
    i_slint_backend_testing::init_no_event_loop();
    let instance = TestCase::new().unwrap();
    assert!(instance.get_input_focused());
    instance.set_test_text(text.into());
    instance
}

/// What the Android backend calls when its long-press timer fires.
fn long_press(instance: &TestCase) {
    let window = i_slint_core::window::WindowInner::from_pub(instance.window());
    let item = window.pressed_item().unwrap();
    let text_input = item.downcast::<i_slint_core::items::TextInput>().unwrap();
    text_input.as_pin_ref().select_word_on_long_press(&window.window_adapter(), &item);
}

fn press(instance: &TestCase, x: f32) {
    instance.window().dispatch_event(WindowEvent::PointerPressed {
        position: LogicalPosition::new(x, 6.0),
        button: PointerEventButton::Left,
    });
}

fn move_to(instance: &TestCase, x: f32) {
    instance
        .window()
        .dispatch_event(WindowEvent::PointerMoved { position: LogicalPosition::new(x, 6.0) });
}

fn selection(instance: &TestCase) -> (i32, i32) {
    (instance.get_test_anchor_pos(), instance.get_test_cursor_pos())
}

#[test]
fn small_move_keeps_the_word_and_dragging_extends_by_words() {
    let instance = setup("Lorem Ipsum Dolor Sit");
    press(&instance, 70.0);
    assert_eq!(selection(&instance), (7, 7));
    long_press(&instance);
    assert_eq!(selection(&instance), (6, 11));

    // The finger trembles inside the word.
    move_to(&instance, 75.0);
    assert_eq!(selection(&instance), (6, 11));

    move_to(&instance, 140.0);
    assert_eq!(selection(&instance), (6, 17));
    move_to(&instance, 75.0);
    assert_eq!(selection(&instance), (6, 11));
    move_to(&instance, 30.0);
    assert_eq!(selection(&instance), (11, 0));
}

#[test]
fn drift_into_the_next_word_before_the_timer() {
    let instance = setup("Lorem Ipsum Dolor Sit");
    press(&instance, 105.0);
    move_to(&instance, 125.0);
    assert_eq!(selection(&instance), (10, 12));
    long_press(&instance);
    // The next move after the long press shows what the user sees: the word where the press
    // started, extended to the word under the finger.
    move_to(&instance, 125.0);
    assert_eq!(selection(&instance), (6, 17));
}

#[test]
fn held_triple_press_keeps_its_paragraph() {
    let instance = setup("Hello world.\nNext");
    i_slint_backend_testing::send_mouse_click(&instance, 30.0, 6.0);
    i_slint_backend_testing::send_mouse_click(&instance, 30.0, 6.0);
    press(&instance, 30.0);
    assert_eq!(selection(&instance), (0, 12));
    long_press(&instance);
    assert_eq!(selection(&instance), (0, 12));
}

#[test]
fn nothing_is_selected_at_a_line_break() {
    let instance = setup("Hello\nWorld");
    press(&instance, 80.0);
    assert_eq!(selection(&instance), (5, 5));
    long_press(&instance);
    assert_eq!(selection(&instance), (5, 5));
}

#[test]
fn nothing_is_selected_at_the_end_of_the_text() {
    let instance = setup("Hello");
    press(&instance, 80.0);
    assert_eq!(selection(&instance), (5, 5));
    long_press(&instance);
    assert_eq!(selection(&instance), (5, 5));
}

/// The selection the handles show, from the last `ShowSelection` request, as (anchor, cursor).
fn shown_selection(instance: &TestCase) -> Option<(usize, usize)> {
    slint::platform::update_timers_and_animations();
    let requests = i_slint_backend_testing::access_testing_window(instance.window(), |w| {
        w.ime_requests.take()
    });
    requests.iter().rev().find_map(|request| match request {
        InputMethodRequest::ShowSelection(props) => {
            Some((props.anchor_position.unwrap_or(props.cursor_position), props.cursor_position))
        }
        _ => None,
    })
}

/// What the Android backend calls when its long-press timer fires over a `StyledText`.
fn long_press_styled(instance: &TestCase) {
    let window = i_slint_core::window::WindowInner::from_pub(instance.window());
    let item = window.pressed_item().unwrap();
    let text = item.downcast::<i_slint_core::items::StyledTextItem>().unwrap();
    text.as_pin_ref().select_word_on_long_press();
}

/// What the Android backend calls when a selection handle of the focused `StyledText`
/// is dragged to `x` on its first line.
fn move_styled_handle(instance: &TestCase, start: bool, x: f32) {
    let window = i_slint_core::window::WindowInner::from_pub(instance.window());
    let item = window.focus_item.borrow().upgrade().unwrap();
    let text = item.downcast::<i_slint_core::items::StyledTextItem>().unwrap();
    text.as_pin_ref().move_selection_handle(
        start,
        i_slint_core::lengths::LogicalPoint::new(x, 6.0),
        &window.window_adapter(),
        &item,
    );
}

/// A long press in a `StyledText` selects the word, and the handles then move the ends.
/// The `StyledText` doesn't use the `FixedTestFont` of the testing renderer,
/// so the handles go to the start and the end of its line.
#[test]
fn styled_text_long_press_selects_the_word_and_handles_move_its_ends() {
    let instance = setup("");
    instance.window().dispatch_event(WindowEvent::PointerPressed {
        position: LogicalPosition::new(1.0, 106.0),
        button: PointerEventButton::Left,
    });
    long_press_styled(&instance);
    assert_eq!(shown_selection(&instance), Some((0, 5)));

    move_styled_handle(&instance, false, 299.0);
    assert_eq!(shown_selection(&instance), Some((0, 21)));
    move_styled_handle(&instance, true, 299.0);
    // The start handle doesn't collapse the selection onto the end, which would hide the handles.
    assert_eq!(shown_selection(&instance), None);
    move_styled_handle(&instance, true, 1.0);
    assert_eq!(shown_selection(&instance), Some((21, 0)));
}
