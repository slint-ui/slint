// Copyright © 2026 Klarälvdalens Datakonsult AB, a KDAB Group company <info@kdab.com>, author Nathan Collins <nathan.collins@kdab.com>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

//! A binding that tracks an item's existence re-evaluates once the item is destroyed.

use i_slint_backend_testing as testing;
use i_slint_core::items::ItemRc;
use i_slint_core::properties::PropertyTracker;
use i_slint_core::window::WindowInner;
use slint::ComponentHandle;

slint::slint! {
    #[edition = "1.20"]
    export component App inherits Window {
        width: 100px;
        height: 100px;
        popup := PopupWindow {
            width: 30px;
            height: 30px;
            close-policy: no-auto-close;
            Rectangle { }
        }
        public function open-popup() { popup.show(); }
        public function close-popup() { popup.close(); }
    }
}

/// The parent window lists a native popup, so closing it changes only that window.
#[test]
fn closing_a_native_popup_destroys_its_items() {
    testing::init_no_event_loop();
    let app = App::new().unwrap();
    testing::access_testing_window(app.window(), |window| window.use_native_popup(true));
    app.invoke_open_popup();
    assert_eq!(testing::native_popup_windows(app.window()).unwrap().len(), 1);
    let popup = WindowInner::from_pub(app.window()).sub_windows()[0].component.clone();
    let item = ItemRc::new_root(popup).first_child().unwrap().downgrade();

    let tracker = Box::pin(PropertyTracker::<false, ()>::default());
    tracker.as_ref().evaluate(|| item.track_existence());
    assert!(!tracker.is_dirty());
    app.invoke_close_popup();
    assert!(tracker.is_dirty());
    assert!(item.upgrade().is_none());
}
