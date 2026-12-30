// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

use slint::ComponentHandle;

slint::slint! {
    #[edition = "1.20"]
    export component App inherits Window {
        width: 32px;
        height: 16px;
        background: blue;

        popup := PopupWindow {
            x: 16px;
            y: 0px;
            width: 16px;
            height: 16px;
            background: red;
            Rectangle {
                x: 8px;
                y: 0px;
                width: 8px;
                height: 16px;
                background: lime;
            }
        }

        public function show-popup() {
            popup.show();
        }
    }
}

const RED: [u8; 3] = [255, 0, 0];
const LIME: [u8; 3] = [0, 255, 0];
const BLUE: [u8; 3] = [0, 0, 255];

fn pixel_at(app: &App, x: usize, y: usize) -> [u8; 3] {
    let snapshot = app.window().take_snapshot().unwrap();
    let p = snapshot.as_slice()[y * snapshot.width() as usize + x];
    [p.r, p.g, p.b]
}

/// A popup rendered inside its parent window, as on backends without native popups,
/// paints its `background` under its children.
#[test]
fn child_window_popup_paints_background() {
    slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
        i_slint_backend_testing::TestingBackendOptions {
            mock_time: false,
            threading: false,
            renderer_name: Some("software".into()),
        },
    )))
    .unwrap();

    let app = App::new().unwrap();
    app.show().unwrap();
    app.invoke_show_popup();

    let inner = i_slint_core::window::WindowInner::from_pub(app.window());
    assert!(inner.sub_windows()[0].native_adapter().is_none(), "popup is drawn in its parent");

    // Left to right: window, popup background, child of the popup.
    assert_eq!(pixel_at(&app, 8, 8), BLUE, "window background");
    assert_eq!(pixel_at(&app, 20, 8), RED, "popup background");
    assert_eq!(pixel_at(&app, 28, 8), LIME, "child of the popup");
}
