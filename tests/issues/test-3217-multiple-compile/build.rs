// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

fn main() {
    slint_build::compile("ui/first.slint").unwrap();
    slint_build::compile("ui/second.slint").unwrap();
    slint_build::compile("ui/other/first.slint").unwrap();
}
