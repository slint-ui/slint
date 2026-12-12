// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

// An element inside an `if` in a popup takes focus in its init callback (#15408).

use i_slint_core::window::{PopupWindowLocation, WindowInner};
use slint::platform::WindowEvent;

slint::slint! {
    #[edition = "1.20"]
    export global Properties {
        in-out property <string> text;
    }

    export component App inherits Window {
        width: 400px;
        height: 300px;

        public function show-popup() { popup.show(); }

        popup := PopupWindow {
            width: 300px;
            height: 100px;
            VerticalLayout {
                if true: TextInput {
                    text <=> Properties.text;
                    init => { self.focus(); }
                }
            }
        }
    }
}

#[satchel::test]
fn popup_focus_in_conditional_init() {
    let app = App::new().unwrap();
    app.show().unwrap();
    app.invoke_show_popup();

    let popup_adapter = match &WindowInner::from_pub(app.window()).active_popups()[0].location {
        PopupWindowLocation::TopLevel(adapter) => Some(adapter.clone()),
        PopupWindowLocation::ChildWindow(_) => None,
    };
    let window = popup_adapter.as_ref().map_or(app.window(), |adapter| adapter.window());

    window.dispatch_event(WindowEvent::KeyPressed { text: "x".into() });
    window.dispatch_event(WindowEvent::KeyReleased { text: "x".into() });
    assert_eq!(app.global::<Properties<'_>>().get_text(), "x");

    app.hide().unwrap();
}
