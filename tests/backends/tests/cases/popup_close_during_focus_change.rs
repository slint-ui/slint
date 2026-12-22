// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

// Showing a child popup takes the focus from its parent popup, which closes itself.
// The child must not stay open in the closed parent, whether the backend shows the popups
// as native popup windows or inside the main window.

use i_slint_core::window::WindowInner;
use slint::LogicalPosition;
use slint::platform::{PointerEventButton, WindowEvent};
use std::rc::Rc;

slint::slint! {
    #[edition = "1.20"]
    export component App inherits Window {
        width: 300px;
        height: 300px;

        out property <bool> outer-open: outer.is-open;

        public function show-outer() { outer.show(); }

        outer := PopupWindow {
            width: 200px;
            height: 200px;
            close-policy: no-auto-close;
            forward-focus: popup-focus;

            popup-focus := FocusScope {
                focus-lost(reason) => { outer.close(); }
                TouchArea { clicked => { inner.show(); } }
            }

            inner := PopupWindow {
                x: 100px;
                width: 50px;
                height: 50px;
            }
        }
    }
}

fn click(window: &slint::Window, x: f32, y: f32) {
    let position = LogicalPosition::new(x, y);
    let button = PointerEventButton::Left;
    window.dispatch_event(WindowEvent::PointerMoved { position });
    window.dispatch_event(WindowEvent::PointerPressed { position, button });
    window.dispatch_event(WindowEvent::PointerReleased { position, button });
}

#[satchel::test]
fn parent_popup_closing_while_its_child_opens() {
    let app = App::new().unwrap();
    app.show().unwrap();
    let main = app.window();

    app.invoke_show_outer();
    assert!(app.get_outer_open());
    let outer = WindowInner::from_pub(main).sub_windows().first().and_then(|p| p.native_adapter());

    // The outer popup is at (0, 0) when it's shown inside the main window.
    click(outer.as_ref().map_or(main, |outer| outer.window()), 20., 20.);
    assert!(!app.get_outer_open(), "showing the inner popup took the focus, so the outer popup closed itself");
    assert!(WindowInner::from_pub(main).sub_windows().is_empty(), "the main window shows no popup");
    assert!(WindowInner::from_pub(main).children().is_empty(), "the main window has no child window");

    if let Some(outer) = outer {
        assert!(
            WindowInner::from_pub(outer.window()).sub_windows().is_empty(),
            "the closed outer popup shows no inner popup"
        );
        let outer_weak = Rc::downgrade(&outer);
        drop(outer);
        assert!(outer_weak.upgrade().is_none(), "the outer popup's window is gone");
    }

    app.hide().unwrap();
}
