// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

slint::include_modules!();

fn main() {
    let _ = FirstWindow::new;
    let _ = FirstData { value: 1 };
    let _ = SecondWindow::new;
    let _ = OtherWindow::new;
}
