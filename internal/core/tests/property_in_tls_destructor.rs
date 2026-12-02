// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

//! Reading a property from a thread-local destructor, after the thread-local that tracks the
//! current binding is gone. A panic in a thread-local destructor aborts the process.

use i_slint_core::properties::{Property, evaluate_no_tracking, is_currently_tracking};
use std::pin::Pin;

struct ReadsProperties;

impl Drop for ReadsProperties {
    fn drop(&mut self) {
        let property = Box::pin(Property::new(42));
        assert_eq!(Pin::as_ref(&property).get(), 42);
        assert_eq!(evaluate_no_tracking(|| Pin::as_ref(&property).get()), 42);
        assert!(!is_currently_tracking());
    }
}

std::thread_local! {
    static READS_PROPERTIES: ReadsProperties = const { ReadsProperties };
}

#[test]
fn property_read_in_a_thread_local_destructor() {
    std::thread::spawn(|| {
        // Thread-locals are destroyed in the reverse order of their first use.
        // This one is used first, so it is destroyed after the one of the current binding.
        READS_PROPERTIES.with(|_| {});
        evaluate_no_tracking(|| ());
    })
    .join()
    .unwrap();
}
