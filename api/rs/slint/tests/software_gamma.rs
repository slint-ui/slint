// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

#![cfg(feature = "software-renderer-gamma-correction")]

mod common;

#[test]
fn dark_panel_with_gamma_correction() {
    slint::slint! {
        #[edition = "1.20"]
        export { TestCase } from "software_gamma/dark-ui-panel.slint";
    }

    let _window = common::setup(320, 240);
    let panel = TestCase::new().unwrap();
    panel.show().unwrap();
    let actual = panel.window().take_snapshot().unwrap();

    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/software_gamma/dark-ui-panel.png");
    let expected = slint::Image::load_from_path(&path).unwrap().to_rgba8().unwrap();
    assert_eq!(actual.size(), expected.size());
    let differences =
        actual.as_slice().iter().zip(expected.as_slice()).filter(|(a, b)| a != b).count();
    assert_eq!(differences, 0, "pixels differ from {}", path.display());
}
