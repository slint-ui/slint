// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

//! A layer renders into the buffer from `set_layer_buffer_factory`, through its hooks,
//! and the frame has the same pixels as one without the layer.

mod common;

use i_slint_core::graphics::{Bgra8Pixel, SharedImageBuffer, SharedPixelBuffer};
use i_slint_renderer_software::{
    DrawRectangleArgs, PhysicalRegion, SharedImageTargetPixelBuffer, TargetPixelBuffer,
};
use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::{Color, ComponentHandle, Rgb8Pixel};
use std::cell::Cell;
use std::rc::Rc;

const WIDTH: usize = 41;
const HEIGHT: usize = 27;

slint::slint! {
    #[edition = "1.20"]
    component Card inherits Rectangle {
        in property <color> fill;
        width: 20px;
        height: 14px;
        background: root.fill;
        border-radius: 4px;
        Rectangle { x: 5px; y: 3px; width: 8px; height: 6px; background: #ff0000a0; }
        Rectangle { x: -3px; y: 10px; width: 8px; height: 8px; background: #00a000; }
    }

    export component Cached inherits Window {
        in property <length> shift;
        in property <color> fill;
        background: #ffffff;
        Rectangle { y: 4px; x: root.shift; width: 20px; height: 14px; cache-rendering-hint: true;
            Card { fill: root.fill; }
        }
    }

    export component Plain inherits Window {
        in property <length> shift;
        in property <color> fill;
        background: #ffffff;
        Rectangle { y: 4px; x: root.shift; width: 20px; height: 14px;
            Card { fill: root.fill; }
        }
    }
}

#[derive(Default)]
struct Counters {
    buffers: Cell<usize>,
    rectangle_hooks: Cell<usize>,
}

/// Draws on the CPU, and counts the calls of the hooks.
struct CountingBuffer {
    pixels: SharedPixelBuffer<Bgra8Pixel>,
    counters: Rc<Counters>,
}

impl TargetPixelBuffer for CountingBuffer {
    type TargetPixel = Bgra8Pixel;

    fn line_slice(&mut self, line_number: usize) -> &mut [Bgra8Pixel] {
        let width = self.pixels.width() as usize;
        &mut self.pixels.make_mut_slice()[line_number * width..(line_number + 1) * width]
    }

    fn num_lines(&self) -> usize {
        self.pixels.height() as usize
    }

    fn draw_rectangle(&mut self, _: &DrawRectangleArgs, _: &PhysicalRegion) -> bool {
        self.counters.rectangle_hooks.set(self.counters.rectangle_hooks.get() + 1);
        false
    }
}

impl SharedImageTargetPixelBuffer for CountingBuffer {
    fn into_shared_image(self: Box<Self>) -> SharedImageBuffer {
        SharedImageBuffer::BGRA8(self.pixels)
    }
}

fn render(window: &MinimalSoftwareWindow) -> Vec<Rgb8Pixel> {
    let mut buffer = vec![Rgb8Pixel { r: 1, g: 2, b: 3 }; WIDTH * HEIGHT];
    window.request_redraw();
    assert!(window.draw_if_needed(|renderer| {
        renderer.set_repaint_buffer_type(RepaintBufferType::NewBuffer);
        renderer.render(&mut buffer, WIDTH);
    }));
    buffer
}

const STEPS: [(f32, (u8, u8, u8)); 5] = [
    (3.0, (0x3c, 0x78, 0xc8)),
    (3.0, (0xc8, 0x78, 0x3c)),
    (9.0, (0xc8, 0x78, 0x3c)),
    (-4.0, (0xc8, 0x78, 0x3c)),
    (15.0, (0x10, 0x20, 0x40)),
];

macro_rules! render_steps {
    ($component:ident, $window:expr) => {{
        let scene = $component::new().unwrap();
        scene.show().unwrap();
        let frames: Vec<_> = STEPS
            .iter()
            .map(|&(shift, (r, g, b))| {
                scene.set_shift(shift);
                scene.set_fill(Color::from_rgb_u8(r, g, b));
                render($window)
            })
            .collect();
        scene.hide().unwrap();
        frames
    }};
}

#[test]
fn layer_renders_into_the_factory_buffer() {
    let window = common::setup(WIDTH as u32, HEIGHT as u32);
    let counters = Rc::new(Counters::default());
    window.request_redraw();
    window.draw_if_needed(|renderer| {
        let counters = counters.clone();
        renderer.set_layer_buffer_factory(move |width, height| {
            counters.buffers.set(counters.buffers.get() + 1);
            Some(Box::new(CountingBuffer {
                pixels: SharedPixelBuffer::new(width, height),
                counters: counters.clone(),
            }))
        });
    });

    let cached = render_steps!(Cached, &window);
    let plain = render_steps!(Plain, &window);

    // The fill changes in three of the five steps.
    assert_eq!(
        counters.buffers.get(),
        3,
        "the layer must be cached while only its position changes"
    );
    assert!(counters.rectangle_hooks.get() > 0, "the layer's rectangles must reach the hook");
    // Straight alpha in the layer rounds differently from the direct drawing.
    for (step, (cached, plain)) in cached.iter().zip(&plain).enumerate() {
        for (i, (a, b)) in cached.iter().zip(plain).enumerate() {
            let close = |x: u8, y: u8| x.abs_diff(y) <= 3;
            assert!(
                close(a.r, b.r) && close(a.g, b.g) && close(a.b, b.b),
                "step {step}: pixel ({}, {}) is {a:?} with the layer and {b:?} without it",
                i % WIDTH,
                i / WIDTH,
            );
        }
    }
    assert_ne!(cached[0], cached[1], "changing the fill must change the pixels");
}
