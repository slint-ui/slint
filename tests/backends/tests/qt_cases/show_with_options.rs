// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

use i_slint_backend_qt::{NativeWindowState, QtWidgetAccessor, native_window_state};
use std::time::Duration;

use slint::{ComponentHandle, PhysicalPosition, WindowOptions};

slint::slint! {
    #[edition = "1.20"]
    export component App inherits Window {
        in property <bool> on-top;
        width: 100px;
        height: 100px;
        no-frame: true;
        always-on-top: on-top;
    }
}

/// `show_with_options` with a parent keeps the widget a top-level window:
/// it keeps its window flags and positions it in screen coordinates.
#[satchel::test]
fn show_with_a_parent_keeps_the_window_top_level() {
    let parent = App::new().unwrap();
    parent.show().unwrap();

    let child = App::new().unwrap();
    child.set_on_top(true);
    child
        .window()
        .show_with_options(WindowOptions::default().with_parent(parent.window()))
        .unwrap();

    let parent_widget = parent.window().qt_widget_ptr();
    let shown = NativeWindowState {
        visible: true,
        top_level: true,
        transient_parent: parent_widget,
        frameless: true,
        stays_on_top: true,
    };
    assert_eq!(native_window_state(child.window()), Some(shown));

    // The window properties reach the widget from a zero timer, which runs before this one.
    child.set_on_top(false);
    slint::Timer::single_shot(Duration::ZERO, move || {
        let state = native_window_state(child.window()).unwrap();
        assert!(!state.stays_on_top);
        assert_eq!(state.transient_parent, parent_widget, "a flag change keeps the parent");
        assert!(state.top_level && state.visible);

        child.window().set_position(PhysicalPosition::new(20, 30));
        assert_eq!(child.window().position(), PhysicalPosition::new(20, 30));

        child.hide().unwrap();
        let state = native_window_state(child.window()).unwrap();
        assert_eq!(state.transient_parent, None, "hiding clears the transient parent");
        parent.hide().unwrap();
        slint::quit_event_loop().unwrap();
    });
    slint::run_event_loop_until_quit().unwrap();
}
