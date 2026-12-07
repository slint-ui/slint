// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

use slint_build::CompilerConfiguration;

fn main() {
    // Some tests use the ElementHandle API, which requires debug info
    slint_build::compile_with_config(
        ".",
        CompilerConfiguration::new().with_debug_info(true).with_bundled_translations("lang"),
    )
    .unwrap();
    // The slint! fixture in tests/inspector_input.rs imports experimental widgets.
    println!(
        "cargo:rustc-env=SLINT_ENABLE_EXPERIMENTAL_FEATURES=interfaces,shadowable,closures,named-slots,match,custom-mouse-cursor,component-container"
    );
}
