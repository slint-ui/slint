// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

//! An image that `StyledText::from_markdown_with_images` loads is drawn.

mod common;

use slint::platform::software_renderer::RepaintBufferType;
use slint::{ComponentHandle, Rgb8Pixel, StyledText};

slint::slint! {
    #[edition = "1.20"]
    export component Scene inherits Window {
        in property <styled-text> content;
        background: black;
        StyledText { x: 0; y: 0; width: 100%; text: root.content; }
    }
}

/// The loaded image reaches the pixels, while `from_markdown` draws nothing for it.
#[test]
fn draws_a_loaded_image() {
    const SIZE: usize = 64;
    let window = common::setup(SIZE as u32, SIZE as u32);
    let scene = Scene::new().unwrap();
    scene.show().unwrap();

    let testdata = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/image_source_change");
    let red = Rgb8Pixel { r: 255, g: 0, b: 0 };
    let red_pixels = |content| {
        scene.set_content(content);
        let mut pixels = vec![Rgb8Pixel::default(); SIZE * SIZE];
        window.request_redraw();
        assert!(window.draw_if_needed(|renderer| {
            renderer.set_repaint_buffer_type(RepaintBufferType::NewBuffer);
            renderer.render(&mut pixels, SIZE);
        }));
        pixels.iter().filter(|&&pixel| pixel == red).count()
    };

    // With an empty alt text, only the image can draw.
    let markdown = "![](red.png)";
    let loaded = StyledText::from_markdown_with_images(markdown, testdata.as_ref()).unwrap();
    let image_path = std::path::Path::new(testdata).join("red.png");
    let size = slint::Image::load_from_path(&image_path).unwrap().size();
    assert_eq!(red_pixels(loaded), (size.width * size.height) as usize);
    assert_eq!(red_pixels(StyledText::from_markdown(markdown).unwrap()), 0);
}
