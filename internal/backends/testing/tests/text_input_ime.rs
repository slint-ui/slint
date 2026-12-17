// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

#![cfg(all(feature = "renderer-software", feature = "internal"))]

use i_slint_core::window::InputMethodRequest;
use slint::ComponentHandle;

slint::slint! {
    #[edition = "1.20"]
    export component App inherits Window {
        width: 100px;
        height: 40px;
        in property <bool> read-only;
        in-out property <string> text <=> input.text;
        input := TextInput {
            read-only: root.read-only;
        }
        public function focus-input() {
            input.focus();
        }
    }
}

fn ime_requests_while_drawing(app: &App) -> Vec<InputMethodRequest> {
    i_slint_backend_testing::access_testing_window(app.window(), |w| w.clear_ime_requests());
    app.window().take_snapshot().unwrap();
    i_slint_backend_testing::access_testing_window(app.window(), |w| w.ime_requests())
}

#[test]
fn drawing_updates_the_input_method_only_for_editable_text() {
    slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
        i_slint_backend_testing::TestingBackendOptions {
            mock_time: true,
            threading: false,
            renderer_name: Some("software".into()),
        },
    )))
    .unwrap();

    let app = App::new().unwrap();
    app.show().unwrap();
    app.invoke_focus_input();

    // A text set by the program reaches the input method on the next frame.
    app.set_text("abc".into());
    let requests = ime_requests_while_drawing(&app);
    let [InputMethodRequest::Update(properties)] = requests.as_slice() else {
        panic!("{requests:?}");
    };
    assert_eq!(properties.text, "abc");

    // A read-only input has no input method to update. On Android, an update
    // shows the cursor handle.
    app.set_read_only(true);
    app.set_text("def".into());
    assert!(ime_requests_while_drawing(&app).is_empty());
}
