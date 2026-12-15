// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

#[cfg(not(no_qt))]
mod cases;
#[cfg(not(no_qt))]
mod qt_cases;

#[cfg(not(no_qt))]
fn init() {
    slint::platform::set_platform(Box::new(i_slint_backend_qt::Backend::new()) as Box<_>)
        .expect("Failed to set platform");
}

#[cfg(not(no_qt))]
fn main() {
    test_driver_lib::fork_harness::test_main(satchel::get_tests!(), init);
}

#[cfg(no_qt)]
fn main() {
    println!("Skipping the Qt backend tests: Slint was built without Qt");
}
