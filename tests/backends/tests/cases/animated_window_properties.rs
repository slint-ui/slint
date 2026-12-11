// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

use std::cell::Cell;
use std::rc::Rc;

/// Runs the event loop and returns how often `count` was incremented in half a second,
/// once the window had a second to show up.
fn evaluations_in_half_a_second(count: Rc<Cell<u32>>) -> u32 {
    let reset = count.clone();
    slint::Timer::single_shot(std::time::Duration::from_millis(1000), move || {
        reset.set(0);
        slint::Timer::single_shot(std::time::Duration::from_millis(500), || {
            slint::quit_event_loop().unwrap();
        });
    });
    slint::run_event_loop().unwrap();
    count.get()
}

// A window title that depends on animation-tick() keeps updating without any input event,
// even when nothing in the window is animated. (#7286)
#[satchel::test]
fn window_title_follows_animation_tick() {
    slint::slint! {
        #[edition = "1.20"]
        export component App inherits Window {
            pure callback make-title(duration) -> string;
            title: root.make-title(animation-tick());
            width: 100px;
            height: 100px;
        }
    }

    let app = App::new().unwrap();
    let count = Rc::new(Cell::new(0));
    app.on_make_title({
        let count = count.clone();
        move |tick| {
            count.set(count.get() + 1);
            slint::format!("{tick}")
        }
    });
    app.show().unwrap();
    let evaluations = evaluations_in_half_a_second(count);
    assert!(evaluations > 5, "the title was only evaluated {evaluations} times");
}

#[satchel::test]
fn item_follows_animation_tick() {
    slint::slint! {
        #[edition = "1.20"]
        export component App inherits Window {
            pure callback make-color(duration) -> color;
            width: 100px;
            height: 100px;
            Rectangle { background: root.make-color(animation-tick()); }
        }
    }

    let app = App::new().unwrap();
    let count = Rc::new(Cell::new(0));
    app.on_make_color({
        let count = count.clone();
        move |tick| {
            count.set(count.get() + 1);
            slint::Color::from_rgb_u8((tick % 256) as u8, 0, 0)
        }
    });
    app.show().unwrap();
    let evaluations = evaluations_in_half_a_second(count);
    assert!(evaluations > 5, "the background was only evaluated {evaluations} times");
}
