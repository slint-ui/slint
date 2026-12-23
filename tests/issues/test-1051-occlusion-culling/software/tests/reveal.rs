// Copyright © Klarälvdalens Datakonsult AB, a KDAB Group company , info@kdab.com, author Robin Cramer <robin.cramer@kdab.com>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

//! Partial repaints must show hidden content again when nothing hides it any more.
//! Each frame is compared with a window that repaints everything without occlusion culling.

use i_slint_core::graphics::Rgb8Pixel;
use i_slint_core::item_rendering::{rendered_item_count, reset_rendered_item_count};
use i_slint_core::items::Orientation;
use i_slint_core::lengths::{LogicalRect, LogicalSize};
use i_slint_core::model::{Model, ModelRc, VecModel};
use i_slint_core::platform::{Platform, PlatformError, WindowEvent};
use i_slint_core::window::WindowAdapter;
use i_slint_renderer_software::{MinimalSoftwareWindow, RepaintBufferType, TargetPixelBuffer};
use slint_interpreter::{Compiler, ComponentHandle, ComponentInstance, Value};
use std::cell::RefCell;
use std::rc::Rc;

const SIZE: usize = 100;

thread_local! {
    static NEXT_WINDOW: RefCell<Option<Rc<MinimalSoftwareWindow>>> = const { RefCell::new(None) };
}

struct TestPlatform;

impl Platform for TestPlatform {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        Ok(NEXT_WINDOW.take().expect("only one window per `TestWindow`"))
    }
    fn duration_since_start(&self) -> core::time::Duration {
        core::time::Duration::ZERO
    }
}

/// The lines of the window in a ring, which starts at `first_line`.
#[derive(Clone)]
struct Ring {
    pixels: Vec<Rgb8Pixel>,
    first_line: usize,
}

impl TargetPixelBuffer for Ring {
    type TargetPixel = Rgb8Pixel;

    fn line_slice(&mut self, line: usize) -> &mut [Rgb8Pixel] {
        &mut self.pixels[(self.first_line + line) % SIZE * SIZE..][..SIZE]
    }

    fn num_lines(&self) -> usize {
        SIZE
    }

    fn scroll(&mut self, _axis: Orientation, physical_px: i32) {
        let first_line = self.first_line as i32 - physical_px;
        self.first_line = first_line.rem_euclid(SIZE as i32) as usize;
    }
}

struct TestWindow {
    window: Rc<MinimalSoftwareWindow>,
    instance: ComponentInstance,
    /// The last frame comes first.
    buffers: Vec<Ring>,
    /// Whether a frame may scroll the pixels in the buffer.
    scrollable: bool,
}

impl TestWindow {
    fn new(source: &str, repaint_buffer_type: RepaintBufferType, scale_factor: f32) -> Self {
        i_slint_core::platform::set_platform(Box::new(TestPlatform)).ok();
        let window = MinimalSoftwareWindow::new(repaint_buffer_type);
        NEXT_WINDOW.set(Some(window.clone()));
        let compiled = i_slint_compiler::poll_ready(
            Compiler::default().build_from_source(source.into(), Default::default()),
        );
        assert!(!compiled.has_errors(), "{:#?}", compiled.diagnostics().collect::<Vec<_>>());
        let instance = compiled.components().last().unwrap().create().unwrap();
        instance.show().unwrap();
        instance.window().dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor });
        window.set_size(i_slint_core::api::PhysicalSize::new(SIZE as u32, SIZE as u32));
        let buffer_count =
            if repaint_buffer_type == RepaintBufferType::SwappedBuffers { 2 } else { 1 };
        Self {
            window,
            instance,
            buffers: vec![
                Ring { pixels: vec![Rgb8Pixel::default(); SIZE * SIZE], first_line: 0 };
                buffer_count
            ],
            scrollable: false,
        }
    }

    /// Draws a frame, and returns the number of items drawn, or `None` if nothing changed.
    fn draw(&mut self) -> Option<usize> {
        reset_rendered_item_count();
        let first_line = self.buffers[0].first_line;
        let buffer = self.buffers.last_mut().unwrap();
        // Swapped buffers start at the line that the previous frame ended at.
        buffer.first_line = first_line;
        let scrollable = self.scrollable;
        let drawn = self.window.draw_if_needed(|renderer| {
            renderer.render_into_buffer(buffer, scrollable);
        });
        if drawn {
            self.buffers.rotate_right(1);
        }
        drawn.then(rendered_item_count)
    }

    fn repaint_everything(&mut self) -> usize {
        let everything = LogicalRect::from_size(LogicalSize::new(SIZE as f32, SIZE as f32));
        self.window.renderer().mark_dirty_region(everything.into());
        self.window.request_redraw();
        self.draw().unwrap()
    }

    fn last_frame(&self) -> Vec<Rgb8Pixel> {
        let Ring { pixels, first_line } = &self.buffers[0];
        let (end, start) = pixels.split_at(first_line * SIZE);
        [start, end].concat()
    }
}

#[track_caller]
fn assert_same_frame(partial: &TestWindow, reference: &TestWindow, context: &str) {
    let pixels = partial.last_frame().into_iter().zip(reference.last_frame());
    for (i, (partial, reference)) in pixels.enumerate() {
        assert_eq!(partial, reference, "{context}: pixel ({}, {})", i % SIZE, i / SIZE);
    }
}

/// Shows `elements` in a window, and checks each frame while setting the properties in `steps`.
/// The occluders in `elements` must hide something before the first step.
#[track_caller]
fn check(elements: &str, steps: &[(&str, Value)]) {
    let source =
        format!("export component AppWindow inherits Window {{ background: white; {elements} }}");
    for buffer_type in [RepaintBufferType::ReusedBuffer, RepaintBufferType::SwappedBuffers] {
        let mut partial = TestWindow::new(&source, buffer_type, 1.);
        let mut reference = TestWindow::new(&source, RepaintBufferType::NewBuffer, 1.);
        let without_culling = partial.draw().unwrap();
        assert!(partial.repaint_everything() < without_culling, "nothing is hidden");
        partial.repaint_everything();
        reference.draw().unwrap();
        assert_same_frame(&partial, &reference, "before the first step");

        for (name, value) in steps {
            let context = format!("{buffer_type:?}, {name}: {value:?}");
            for window in [&mut partial, &mut reference] {
                window.instance.set_property(name, value.clone()).unwrap();
                window.window.request_redraw();
                window.draw().unwrap();
            }
            assert_same_frame(&partial, &reference, &context);
            assert_eq!(partial.draw(), None, "{context}: the next frame repaints something");
        }
    }
}

fn number(value: f64) -> Value {
    Value::Number(value)
}

fn color(argb: u32) -> Value {
    i_slint_core::Color::from_argb_encoded(argb).into()
}

const PROBE: &str = "Rectangle { x: 20px; y: 20px; width: 10px; height: 10px; background: red; }";

#[test]
fn occluder_moves_and_shrinks() {
    check(
        &format!(
            "in property <length> cover-x; in property <length> cover-width: 60px;
             {PROBE}
             Rectangle {{
                 x: root.cover-x; y: 0px; width: root.cover-width; height: 60px; background: blue;
             }}"
        ),
        &[
            ("cover-x", number(25.)),
            ("cover-x", number(0.)),
            ("cover-width", number(25.)),
            ("cover-width", number(60.)),
            ("cover-x", number(200.)),
        ],
    );
}

#[test]
fn occluder_stops_covering() {
    check(
        &format!(
            "in property <color> cover: blue; in property <bool> shown: true;
             in property <length> radius; in property <length> border;
             in property <bool> exists: true;
             {PROBE}
             if root.exists: Rectangle {{
                 x: 19px; y: 19px; width: 12px; height: 12px;
                 background: root.cover; visible: root.shown; border-radius: root.radius;
                 border-width: root.border; border-color: #00ff0080;
             }}"
        ),
        &[
            ("cover", color(0x800000ff)),
            ("cover", color(0xff0000ff)),
            ("shown", Value::Bool(false)),
            ("shown", Value::Bool(true)),
            ("radius", number(6.)),
            ("radius", number(0.)),
            ("border", number(4.)),
            ("border", number(0.)),
            ("exists", Value::Bool(false)),
            ("exists", Value::Bool(true)),
        ],
    );
}

/// The ancestors of an occluder decide whether it's painted opaquely, too.
/// The rectangle in front of the occluder must stay visible when the occluder isn't painted.
#[test]
fn ancestor_of_the_occluder_changes() {
    check(
        &format!(
            "in property <length> outer-x; in property <bool> clip-it;
             in property <float> fade: 1; in property <length> outer-width: 60px;
             in property <length> radius; in property <length> border;
             {PROBE}
             Rectangle {{
                 x: root.outer-x; y: 0px; width: root.outer-width; height: 60px;
                 clip: root.clip-it; opacity: root.fade; border-radius: root.radius;
                 border-width: root.border; border-color: #00ff0080;
                 Rectangle {{
                     x: 0px; y: 0px; width: 60px; height: 60px;
                     Rectangle {{ background: blue; }}
                 }}
             }}
             Rectangle {{ x: 24px; y: 24px; width: 3px; height: 3px; background: green; }}"
        ),
        &[
            ("outer-x", number(25.)),
            ("outer-x", number(0.)),
            ("fade", number(0.5)),
            ("fade", number(0.)),
            ("fade", number(1.)),
            ("clip-it", Value::Bool(true)),
            ("outer-width", number(25.)),
            ("outer-width", number(0.)),
            ("outer-width", number(60.)),
            ("border", number(25.)),
            ("border", number(0.)),
            ("radius", number(30.)),
            ("radius", number(0.)),
        ],
    );
}

#[test]
fn z_order_changes() {
    check(
        "in property <int> probe-z; in property <int> cover-z: 1;
         Rectangle {
             x: 20px; y: 20px; width: 10px; height: 10px; background: red; z: root.probe-z;
         }
         Rectangle { width: 60px; height: 60px; background: blue; z: root.cover-z; }",
        &[
            ("probe-z", number(2.)),
            ("probe-z", number(0.)),
            ("cover-z", number(-1.)),
            ("cover-z", number(1.)),
        ],
    );
}

/// The color changes while the probe is hidden, and has to be right when it reappears.
#[test]
fn hidden_item_changes_and_moves_out() {
    check(
        "in property <length> probe-x: 20px; in property <color> probe-color: red;
         Rectangle {
             x: root.probe-x; y: 20px; width: 10px; height: 10px; background: root.probe-color;
         }
         Rectangle { x: 0px; y: 0px; width: 60px; height: 60px; background: blue; }",
        &[
            ("probe-color", color(0xff00ff00)),
            ("probe-x", number(55.)),
            ("probe-color", color(0xff808000)),
            ("probe-x", number(20.)),
            ("probe-x", number(80.)),
        ],
    );
}

/// An item that changes while it's hidden doesn't stay dirty,
/// even if adding a row makes the frame check all items.
#[test]
fn changed_hidden_item_is_not_repainted_again() {
    let mut window = TestWindow::new(
        "export component AppWindow inherits Window {
             in property <color> probe-color: red; in property <int> rows;
             background: white;
             Rectangle {
                 x: 20px; y: 20px; width: 10px; height: 10px; background: root.probe-color;
             }
             Rectangle { x: 0px; y: 0px; width: 60px; height: 60px; background: blue; }
             for row in root.rows: Rectangle {
                 x: 70px + row * 10px; y: 70px; width: 5px; height: 5px; background: green;
             }
         }",
        RepaintBufferType::ReusedBuffer,
        1.,
    );
    window.draw().unwrap();
    window.repaint_everything();
    window.instance.set_property("probe-color", color(0xff808000)).unwrap();
    window.instance.set_property("rows", number(1.)).unwrap();
    window.draw().unwrap();
    window.instance.set_property("rows", number(2.)).unwrap();
    assert_eq!(window.draw(), Some(2), "only the background and the new row are drawn");
}

/// The large occluders of a page that isn't shown anymore make room for smaller ones.
#[test]
fn hidden_page_does_not_keep_its_occluders() {
    let mut window = TestWindow::new(
        "export component AppWindow inherits Window {
             in property <bool> first-page: true;
             background: white;
             Rectangle {
                 visible: root.first-page;
                 for i in 8: Rectangle {
                     x: i * 5px; y: 0px; width: 60px; height: 60px; background: blue;
                 }
             }
             Rectangle {
                 visible: !root.first-page;
                 Rectangle { x: 10px; y: 70px; width: 10px; height: 10px; background: red; }
                 Rectangle { x: 0px; y: 65px; width: 30px; height: 30px; background: green; }
             }
         }",
        RepaintBufferType::ReusedBuffer,
        1.,
    );
    window.draw().unwrap();
    window.repaint_everything();
    window.instance.set_property("first-page", Value::Bool(false)).unwrap();
    window.draw().unwrap();
    window.repaint_everything();
    assert_eq!(window.repaint_everything(), 3, "the red rectangle isn't hidden");
}

/// Large items below a faded parent don't take up the room for smaller occluders.
#[test]
fn faded_page_does_not_keep_its_occluders() {
    let mut window = TestWindow::new(
        "export component AppWindow inherits Window {
             in property <float> fade: 1;
             background: white;
             Rectangle {
                 opacity: root.fade;
                 for i in 8: Rectangle {
                     x: i * 5px; y: 0px; width: 60px; height: 60px; background: blue;
                 }
             }
             Rectangle { x: 10px; y: 70px; width: 10px; height: 10px; background: red; }
             Rectangle { x: 0px; y: 65px; width: 30px; height: 30px; background: green; }
         }",
        RepaintBufferType::ReusedBuffer,
        1.,
    );
    window.draw().unwrap();
    let with_probe = window.repaint_everything();
    window.instance.set_property("fade", number(0.5)).unwrap();
    window.draw().unwrap();
    window.repaint_everything();
    assert_eq!(window.repaint_everything(), with_probe - 1, "the red rectangle isn't hidden");
}

#[test]
fn scale_factor_changes() {
    let source = format!(
        "export component AppWindow inherits Window {{
             background: white;
             {PROBE}
             Rectangle {{ x: 0.4px; y: 0.4px; width: 30px; height: 30px; background: blue; }}
         }}"
    );
    let mut partial = TestWindow::new(&source, RepaintBufferType::ReusedBuffer, 1.);
    let mut reference = TestWindow::new(&source, RepaintBufferType::NewBuffer, 1.);
    partial.draw().unwrap();
    partial.repaint_everything();
    for scale_factor in [1.3, 2., 0.7, 1.] {
        for window in [&mut partial, &mut reference] {
            let event = WindowEvent::ScaleFactorChanged { scale_factor };
            window.instance.window().dispatch_event(event);
            let size = i_slint_core::api::PhysicalSize::new(SIZE as u32, SIZE as u32);
            window.window.set_size(size);
            window.window.request_redraw();
            window.draw().unwrap();
        }
        assert_same_frame(&partial, &reference, &format!("scale factor {scale_factor}"));
    }
}

/// A popup is painted after the window that it's shown in, so it can hide the content there.
#[test]
fn popup_closes() {
    let source = format!(
        "export component AppWindow inherits Window {{
             background: white;
             {PROBE}
             popup := PopupWindow {{
                 x: 10px; y: 10px; width: 50px; height: 50px; close-policy: no-auto-close;
                 Rectangle {{ background: blue; }}
             }}
             public function open() {{ popup.show(); }}
             public function close() {{ popup.close(); }}
         }}"
    );
    let mut partial = TestWindow::new(&source, RepaintBufferType::ReusedBuffer, 1.);
    let mut reference = TestWindow::new(&source, RepaintBufferType::NewBuffer, 1.);
    partial.instance.invoke("open", &[]).unwrap();
    let without_culling = partial.draw().unwrap();
    assert!(partial.repaint_everything() < without_culling, "nothing is hidden");
    partial.instance.invoke("close", &[]).unwrap();
    partial.draw().unwrap();
    reference.draw().unwrap();
    assert_same_frame(&partial, &reference, "closed");
}

/// An item tree lives on without being painted while one of its callbacks runs,
/// so an occluder in a removed row must not hide what's in front of it.
#[test]
fn occluder_in_a_removed_row_that_is_still_alive() {
    let mut partial = TestWindow::new(
        "export component AppWindow inherits Window {
             in property <[int]> rows; in property <color> front: green; callback remove-row();
             background: white;
             for row in root.rows: Rectangle {
                 x: 0px; y: 0px; width: 60px; height: 60px; background: blue;
                 TouchArea { clicked => { root.remove-row(); } }
             }
             Rectangle { x: 24px; y: 24px; width: 3px; height: 3px; background: root.front; }
         }",
        RepaintBufferType::ReusedBuffer,
        1.,
    );
    let rows = Rc::new(VecModel::from(vec![number(0.)]));
    partial.instance.set_property("rows", Value::Model(ModelRc::from(rows.clone()))).unwrap();
    partial.draw().unwrap();
    partial.repaint_everything();

    let window = partial.window.clone();
    let instance = partial.instance.as_weak();
    let partial = Rc::new(RefCell::new(partial));
    let drawn_in_callback = Rc::new(RefCell::new(None));
    let (in_callback, result) = (partial.clone(), drawn_in_callback.clone());
    let component = partial.borrow().instance.clone_strong();
    component
        .set_callback("remove-row", move |_| {
            rows.remove(0);
            assert_eq!(rows.row_count(), 0);
            instance.unwrap().set_property("front", color(0xffff0000)).unwrap();
            let mut partial = in_callback.borrow_mut();
            partial.window.request_redraw();
            partial.draw().unwrap();
            *result.borrow_mut() = Some(partial.last_frame()[25 * SIZE + 25]);
            Value::Void
        })
        .unwrap();
    let position = i_slint_core::api::LogicalPosition::new(10., 10.);
    let button = i_slint_core::platform::PointerEventButton::Left;
    window.dispatch_event(WindowEvent::PointerPressed { position, button });
    window.dispatch_event(WindowEvent::PointerReleased { position, button });
    assert_eq!(*drawn_in_callback.borrow(), Some(Rgb8Pixel::new(255, 0, 0)));
}

/// Shows `elements` below a header, in windows that scroll their pixels when `scroll` changes.
/// Checks each frame while setting the properties in `steps`, which start with the number of
/// frames that must have scrolled the pixels so far.
#[track_caller]
fn check_scrolling(elements: &str, steps: &[(usize, &str, Value)]) {
    let source = format!(
        "export component AppWindow inherits Window {{
             in property <length> scroll; in property <color> probe-color: red;
             in property <color> cover-color: blue; in property <length> cover-y: 30px;
             background: white;
             Rectangle {{ y: 0px; height: 10px; background: yellow; }}
             {elements}
         }}"
    );
    for buffer_type in [RepaintBufferType::ReusedBuffer, RepaintBufferType::SwappedBuffers] {
        let mut partial = TestWindow::new(&source, buffer_type, 1.);
        let mut reference = TestWindow::new(&source, RepaintBufferType::NewBuffer, 1.);
        let without_culling = partial.draw().unwrap();
        assert!(partial.repaint_everything() < without_culling, "nothing is hidden");
        partial.repaint_everything();
        partial.scrollable = true;

        let mut scrolled_frames = 0;
        for (expected_scrolled_frames, name, value) in steps {
            let context = format!("{buffer_type:?}, {name}: {value:?}");
            let first_line = partial.buffers[0].first_line;
            for window in [&mut partial, &mut reference] {
                window.instance.set_property(name, value.clone()).unwrap();
                window.window.request_redraw();
                window.draw().unwrap();
            }
            assert_same_frame(&partial, &reference, &context);
            scrolled_frames += usize::from(partial.buffers[0].first_line != first_line);
            assert_eq!(scrolled_frames, *expected_scrolled_frames, "{context}: scrolled frames");
        }
    }
}

/// An item that never was painted can't be scrolled into view, because nothing reports its changes.
/// It has the color of its occluder, so the pixels are only wrong once it changes.
#[test]
fn scrolling_moves_an_item_out_from_behind_a_fixed_occluder() {
    check_scrolling(
        "Flickable {
             y: 10px; height: 90px; content-y: root.scroll; content-height: 300px;
             Rectangle { x: 20px; y: 60px; width: 10px; height: 10px; background: root.probe-color; }
         }
         Rectangle { x: 0px; y: 60px; width: 60px; height: 30px; background: root.cover-color; }",
        &[
            (0, "probe-color", color(0xff0000ff)),
            (0, "scroll", number(-40.)),
            (0, "probe-color", color(0xff00ff00)),
        ],
    );
}

/// The occluder can also scroll away from an item that stays where it is.
#[test]
fn scrolling_moves_an_occluder_away_from_a_fixed_item() {
    check_scrolling(
        "Rectangle { x: 20px; y: 40px; width: 10px; height: 10px; background: root.probe-color; }
         Flickable {
             y: 10px; height: 90px; content-y: root.scroll; content-height: 300px;
             Rectangle { x: 0px; y: 20px; width: 60px; height: 30px; background: blue; }
         }",
        &[
            (0, "probe-color", color(0xff808000)),
            (0, "scroll", number(-40.)),
            (0, "probe-color", color(0xff00ff00)),
        ],
    );
}

/// An occluder that scrolls together with what it hides doesn't keep the pixels from scrolling.
/// The hidden item changes, and has to be right when it reappears.
#[test]
fn scrolling_moves_an_item_together_with_its_occluder() {
    check_scrolling(
        "Flickable {
             y: 10px; height: 90px; content-y: root.scroll; content-height: 300px;
             Rectangle { x: 20px; y: 40px; width: 10px; height: 10px; background: root.probe-color; }
             Rectangle {
                 x: 0px; y: root.cover-y; width: 60px; height: 30px; background: root.cover-color;
             }
         }",
        &[
            (0, "probe-color", color(0xff808000)),
            (1, "scroll", number(-10.)),
            (1, "probe-color", color(0xff008080)),
            (2, "scroll", number(-35.)),
            (3, "scroll", number(-5.)),
            (3, "cover-y", number(80.)),
            (3, "probe-color", color(0xff00ff00)),
            (4, "scroll", number(-20.)),
        ],
    );
}

/// A position that changes below an empty clip can be missed until the item is painted again.
/// The occluder then isn't painted where it was remembered, and must not hide anything there.
#[test]
fn occluder_that_moved_below_an_empty_clip() {
    let source = "export component AppWindow inherits Window {
        in property <length> scroll; in property <bool> clip-it;
        in property <length> row-x: 70px; in property <length> row-y: 40px;
        background: black;
        Flickable {
            y: 10px; height: 90px; content-y: root.scroll; content-height: 300px;
            for i in 2: Rectangle {
                x: 5px; y: 50px + i * 25px; width: 0px; height: 0px;
                Rectangle {
                    x: 0px; y: 30px; width: 5px; height: 100px; background: yellow;
                    Rectangle {
                        x: root.row-x; y: root.row-y; width: 20px; height: 20px;
                        Flickable { y: root.scroll; content-width: 200px; content-height: 200px; }
                        Rectangle {
                            x: 0px; y: -30px; width: 80px; height: 50px;
                            background: green; clip: root.clip-it;
                            Rectangle {
                                x: 0px; y: root.scroll; width: 80px; height: 100px;
                                background: blue;
                            }
                        }
                    }
                }
            }
        }
    }";
    let mut partial = TestWindow::new(source, RepaintBufferType::ReusedBuffer, 1.);
    let mut reference = TestWindow::new(source, RepaintBufferType::NewBuffer, 1.);
    partial.scrollable = true;
    let mut check = |properties: &[(&str, Value)]| {
        for window in [&mut partial, &mut reference] {
            for (name, value) in properties {
                window.instance.set_property(name, value.clone()).unwrap();
            }
            window.window.request_redraw();
            window.draw().unwrap();
        }
        assert_same_frame(&partial, &reference, &format!("{properties:?}"));
    };
    check(&[]);
    check(&[("clip-it", Value::Bool(true)), ("scroll", number(5.))]);
    check(&[("row-x", number(-30.)), ("row-y", number(5.))]);
    check(&[("row-x", number(10.))]);
}

/// A scroll moves an occluder without painting it, so its remembered rectangle is out of date.
#[test]
fn scrolled_occluder_does_not_hide_items_at_its_old_position() {
    check_scrolling(
        "Flickable {
             y: 10px; height: 90px; content-y: root.scroll; content-height: 300px;
             Rectangle { x: 20px; y: 30px; width: 10px; height: 10px; background: red; }
             Rectangle { x: 20px; y: 75px; width: 10px; height: 10px; background: root.probe-color; }
             Rectangle { x: 0px; y: 20px; width: 60px; height: 30px; background: blue; }
         }",
        &[
            (1, "scroll", number(-45.)),
            (1, "probe-color", color(0xff808000)),
            (2, "scroll", number(-20.)),
            (2, "probe-color", color(0xff00ff00)),
        ],
    );
}
