// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

#![cfg(all(feature = "renderer-software", feature = "internal"))]

use slint::ComponentHandle;

slint::slint! {
    #[edition = "1.20"]
    export component App inherits Window {
        width: 30px;
        height: 30px;
        background: #ff0000;

        public function open() {
            dialog.show();
        }

        dialog := Dialog {
            width: 10px;
            height: 10px;
            background: #0000ff;
            Rectangle { }
        }
    }
}

fn center_pixel(app: &App) -> [u8; 3] {
    let snapshot = app.window().take_snapshot().unwrap();
    let p = snapshot.as_slice()[15 * snapshot.width() as usize + 15];
    [p.r, p.g, p.b]
}

#[test]
fn dialog_in_window_draws_its_background() {
    slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
        i_slint_backend_testing::TestingBackendOptions {
            mock_time: true,
            threading: false,
            renderer_name: Some("software".into()),
        },
    )))
    .unwrap();

    let app = App::new().unwrap();
    i_slint_backend_testing::access_testing_window(app.window(), |w| w.use_native_dialog(false));
    app.show().unwrap();
    assert_eq!(center_pixel(&app), [255, 0, 0]);

    app.invoke_open();
    assert_eq!(center_pixel(&app), [0, 0, 255]);
}
