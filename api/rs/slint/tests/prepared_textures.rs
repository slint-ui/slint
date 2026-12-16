// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

//! With a `PreparedTextures`, a `TargetPixelBuffer` is offered a scaled image at its destination
//! size, and the frame has the same pixels as one without the cache.

mod common;

use i_slint_core::graphics::Bgra8Pixel;
use i_slint_renderer_software::{
    DrawTextureArgs, PhysicalRegion, PreparedTextures, TargetPixelBuffer,
};
use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::{ComponentHandle, Image, Rgb8Pixel, SharedPixelBuffer};
use std::cell::RefCell;
use std::rc::Rc;

const WIDTH: usize = 20;
const HEIGHT: usize = 12;

slint::slint! {
    #[edition = "1.20"]
    export component Scaled inherits Window {
        in property <image> source;
        background: #ffffff;
        Image { x: 3px; y: 2px; width: 12px; height: 8px; source: root.source; }
    }
}

/// Draws on the CPU, and records the size of the image that its `draw_texture` is offered.
struct RecordingBuffer<'a> {
    pixels: &'a mut [Rgb8Pixel],
    offered: Rc<RefCell<Vec<(slint::PhysicalSize, usize, usize)>>>,
}

impl TargetPixelBuffer for RecordingBuffer<'_> {
    type TargetPixel = Rgb8Pixel;

    fn line_slice(&mut self, line_number: usize) -> &mut [Rgb8Pixel] {
        &mut self.pixels[line_number * WIDTH..][..WIDTH]
    }

    fn num_lines(&self) -> usize {
        HEIGHT
    }

    fn draw_texture(&mut self, texture: &DrawTextureArgs, _: &PhysicalRegion) -> bool {
        let source = texture.source();
        self.offered.borrow_mut().push((
            slint::PhysicalSize::new(source.width, source.height),
            texture.dst_width,
            texture.dst_height,
        ));
        false
    }
}

fn render(
    window: &MinimalSoftwareWindow,
    prepared_textures: Option<&mut PreparedTextures>,
) -> (Vec<Rgb8Pixel>, Vec<(slint::PhysicalSize, usize, usize)>) {
    let mut pixels = vec![Rgb8Pixel { r: 1, g: 2, b: 3 }; WIDTH * HEIGHT];
    let offered = Rc::new(RefCell::new(Vec::new()));
    window.request_redraw();
    assert!(window.draw_if_needed(|renderer| {
        renderer.set_repaint_buffer_type(RepaintBufferType::NewBuffer);
        let mut buffer = RecordingBuffer { pixels: &mut pixels, offered: offered.clone() };
        renderer.render_into_buffer(&mut buffer, prepared_textures);
    }));
    let offered = offered.borrow().clone();
    (pixels, offered)
}

#[test]
fn scaled_image_is_offered_at_its_destination_size() {
    let window = common::setup(WIDTH as u32, HEIGHT as u32);
    let mut source = SharedPixelBuffer::<Rgb8Pixel>::new(4, 3);
    for (i, pixel) in source.make_mut_slice().iter_mut().enumerate() {
        *pixel = Rgb8Pixel { r: (i * 20) as u8, g: (255 - i * 9) as u8, b: (i * 7 + 40) as u8 };
    }
    let scene = Scaled::new().unwrap();
    scene.set_source(Image::from_rgb8(source));
    scene.show().unwrap();

    let (plain, offered) = render(&window, None);
    assert_eq!(offered.len(), 1);
    assert_eq!(offered[0].0, slint::PhysicalSize::new(4, 3), "without the cache: the source");

    let mut textures = PreparedTextures::new::<Bgra8Pixel>(1 << 20);
    let (prepared, offered) = render(&window, Some(&mut textures));
    assert_eq!(offered.len(), 1);
    assert_eq!(offered[0].0, slint::PhysicalSize::new(12, 8), "with the cache: the copy");
    assert_eq!((offered[0].1, offered[0].2), (12, 8));
    assert_eq!(prepared, plain, "the hook returned false, so the CPU draws the same frame");

    let (_, offered) = render(&window, Some(&mut textures));
    assert_eq!(offered[0].0, slint::PhysicalSize::new(12, 8), "the next frame reuses the copy");

    let mut none = PreparedTextures::new::<Bgra8Pixel>(0);
    let (_, offered) = render(&window, Some(&mut none));
    assert_eq!(offered[0].0, slint::PhysicalSize::new(4, 3), "a budget of 0 prepares nothing");
    scene.hide().unwrap();
}
