// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

//! Tests of the text layout cache with the Skia renderer.

mod skia_window;

// #15205
#[test]
fn text_change_after_new_surface_updates_layout() {
    slint::slint! {
        #[edition = "1.20"]
        export component Ui inherits Window {
            in property <string> label: "All 0";
            out property <length> line-width: line.preferred-width;
            out property <length> wrapped-height: wrapped.preferred-height;
            VerticalLayout {
                alignment: start;
                HorizontalLayout {
                    alignment: start;
                    line := Text { text: root.label; }
                }
                wrapped := Text { width: 60px; text: root.label; wrap: word-wrap; }
            }
        }
    }

    skia_window::window();
    i_slint_backend_testing::configure_test_fonts();
    let (ui, window) = skia_window::show_in_skia_window(Ui::new, 200, 100);
    let line_width = ui.get_line_width();
    let wrapped_height = ui.get_wrapped_height();

    window.renderer.set_surface(Box::new(
        i_slint_renderer_skia::software_surface::SoftwareSurface::from(
            window.render_buffer.clone(),
        ),
    ));
    ui.set_label("All 1000 and then some more words".into());

    assert!(ui.get_line_width() > line_width, "the width kept the old text");
    assert!(ui.get_wrapped_height() > wrapped_height, "the height kept the old text");
}
