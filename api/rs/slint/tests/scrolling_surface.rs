// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

//! Tests that scrolling a `Flickable` through a scrollable buffer renders the same pixels
//! as repainting it.

use i_slint_core::items::Orientation;
use i_slint_renderer_software::TargetPixelBuffer;
use slint::Rgb8Pixel;
use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{PlatformError, WindowAdapter};
use std::cell::RefCell;
use std::rc::Rc;

const WIDTH: usize = 64;
const HEIGHT: usize = 48;

thread_local! {
    static WINDOWS: RefCell<Vec<Rc<MinimalSoftwareWindow>>> = Default::default();
}

struct TestPlatform;
impl slint::platform::Platform for TestPlatform {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        Ok(WINDOWS.with(|windows| windows.borrow_mut().pop().expect("a window")))
    }
}

/// The lines of the window in a ring, which starts at `first_line`.
#[derive(Clone)]
struct Ring {
    pixels: Vec<Rgb8Pixel>,
    first_line: usize,
}

impl Ring {
    fn new() -> Self {
        Self { pixels: vec![Rgb8Pixel::default(); WIDTH * HEIGHT], first_line: 0 }
    }
}

impl TargetPixelBuffer for Ring {
    type TargetPixel = Rgb8Pixel;

    fn line_slice(&mut self, line: usize) -> &mut [Rgb8Pixel] {
        let line = (self.first_line + line) % HEIGHT;
        &mut self.pixels[line * WIDTH..][..WIDTH]
    }

    fn num_lines(&self) -> usize {
        HEIGHT
    }

    fn scroll(&mut self, axis: Orientation, physical_px: i32) {
        assert_eq!(axis, Orientation::Vertical);
        let first_line = self.first_line as i64 - physical_px as i64;
        self.first_line = first_line.rem_euclid(HEIGHT as i64) as usize;
    }
}

slint::slint! {
    #[edition = "1.20"]
    export component Ui inherits Window {
        in property <length> scroll;
        in property <int> active;
        background: #202020;
        // A header that doesn't scroll, and a `Flickable` below it that covers most of the window.
        Rectangle { y: 0; height: 8px; background: #a02020; }
        Flickable {
            y: 8px;
            height: 40px;
            content-y: root.scroll;
            content-height: 400px;
            for i in 40: Rectangle {
                y: i * 10px;
                x: Math.mod(i * 7, 40) * 1px;
                width: 24px;
                height: 8px;
                // One row changes with each step, in the same frame as the scroll.
                background: i == root.active ? Colors.yellow : Colors.red.mix(Colors.blue, i / 40);
            }
        }
    }
}

fn area(region: &slint::platform::software_renderer::PhysicalRegion) -> usize {
    region.iter().map(|(_, size)| size.width as usize * size.height as usize).sum()
}

fn assert_lines_match(ring: &mut Ring, reference: &[Rgb8Pixel], what: &str) {
    for y in 0..HEIGHT {
        assert!(ring.line_slice(y) == &reference[y * WIDTH..][..WIDTH], "{what}, line {y}");
    }
}

#[test]
fn scrolled_frames_match_a_full_redraw() {
    let scrolling_window = MinimalSoftwareWindow::new(RepaintBufferType::ReusedBuffer);
    let swapping_window = MinimalSoftwareWindow::new(RepaintBufferType::SwappedBuffers);
    let plain_window = MinimalSoftwareWindow::new(RepaintBufferType::ReusedBuffer);
    // Draws the whole window every frame.
    let reference_window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    let windows = [&scrolling_window, &swapping_window, &plain_window, &reference_window];
    WINDOWS.with(|w| *w.borrow_mut() = windows.iter().rev().map(|w| (*w).clone()).collect());
    slint::platform::set_platform(Box::new(TestPlatform)).unwrap();
    let uis = [(); 4].map(|_| Ui::new().unwrap());
    for window in windows {
        window.set_size(slint::PhysicalSize::new(WIDTH as u32, HEIGHT as u32));
    }

    let mut ring = Ring::new();
    // The front and back buffer of the swapping window.
    let mut rings = [Ring::new(), Ring::new()];
    let mut plain_pixels = vec![Rgb8Pixel::default(); WIDTH * HEIGHT];
    let mut reference_pixels = vec![Rgb8Pixel::default(); WIDTH * HEIGHT];

    // Each step moves the content, and scrolls the buffer, but the last one: it moves further
    // than the window has lines, so the frame is drawn again.
    for (step, scroll) in [0., -4., -8., -20., -3., -40., -5., -12., -100.].into_iter().enumerate()
    {
        for ui in &uis {
            ui.set_scroll(scroll);
            ui.set_active(step as i32 + 1);
        }

        let first_line = ring.first_line;
        let mut scrolled_area = 0;
        assert!(scrolling_window.draw_if_needed(|renderer| {
            scrolled_area = area(&renderer.render_into_buffer(&mut ring, true));
        }));
        // The back buffer starts at the line that the front buffer's frame ended at.
        rings[1].first_line = rings[0].first_line;
        let mut swapped_area = 0;
        assert!(swapping_window.draw_if_needed(|renderer| {
            swapped_area = area(&renderer.render_into_buffer(&mut rings[1], true));
        }));
        if (2..=3).contains(&step) {
            assert_ne!(rings[1].first_line, rings[0].first_line, "step {step} didn't swap-scroll");
            assert!(swapped_area < WIDTH * HEIGHT, "step {step} drew the swapped window again");
        }
        rings.swap(0, 1);
        assert!(plain_window.draw_if_needed(|renderer| {
            renderer.render(&mut plain_pixels, WIDTH);
        }));
        assert!(reference_window.draw_if_needed(|renderer| {
            renderer.render(&mut reference_pixels, WIDTH);
        }));

        assert!(plain_pixels == reference_pixels, "step {step}, scroll {scroll}, plain");
        assert_lines_match(&mut ring, &reference_pixels, &format!("step {step}, reused"));
        assert_lines_match(&mut rings[0], &reference_pixels, &format!("step {step}, swapped"));
        if (1..=3).contains(&step) {
            assert_ne!(ring.first_line, first_line, "step {step} didn't scroll");
            assert!(scrolled_area < WIDTH * HEIGHT, "step {step} drew the window again");
        } else if step == 8 {
            assert_eq!(ring.first_line, first_line, "step {step} scrolled");
        }
    }
}
