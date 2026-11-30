// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

//! `overflow: clip` leaves out the clip of text whose lines fit its item. These tests cover the
//! cases that must still be cut at the item's edges.

mod common;

use slint::platform::software_renderer::{
    MinimalSoftwareWindow, PremultipliedRgbaColor, TargetPixel,
};
use std::rc::Rc;

const WIDTH: u32 = 300;
const HEIGHT: u32 = 60;

#[derive(Clone, Copy, Default)]
struct RgbPixel {
    r: u8,
    g: u8,
    b: u8,
}

impl TargetPixel for RgbPixel {
    fn blend(&mut self, color: PremultipliedRgbaColor) {
        let inv_alpha = 255u32 - color.alpha as u32;
        self.r = (color.red as u32 + self.r as u32 * inv_alpha / 255).min(255) as u8;
        self.g = (color.green as u32 + self.g as u32 * inv_alpha / 255).min(255) as u8;
        self.b = (color.blue as u32 + self.b as u32 * inv_alpha / 255).min(255) as u8;
    }

    fn from_rgb(r: u8, g: u8, b: u8) -> Self {
        RgbPixel { r, g, b }
    }
}

fn render(window: &Rc<MinimalSoftwareWindow>) -> Vec<RgbPixel> {
    let mut buf = vec![RgbPixel::default(); (WIDTH * HEIGHT) as usize];
    window.request_redraw();
    window.draw_if_needed(|renderer| {
        renderer.render(buf.as_mut_slice(), WIDTH as usize);
    });
    buf
}

/// The columns that hold a pixel darker than the white background, as (leftmost, rightmost).
fn inked_columns(buf: &[RgbPixel]) -> Option<(u32, u32)> {
    let inked = |col: u32| {
        (0..HEIGHT).any(|row| {
            let p = buf[(row * WIDTH + col) as usize];
            p.r < 200 || p.g < 200 || p.b < 200
        })
    };
    let left = (0..WIDTH).find(|&col| inked(col))?;
    let right = (0..WIDTH).rev().find(|&col| inked(col))?;
    Some((left, right))
}

#[test]
fn text_wider_than_its_item_is_cut_at_the_item() {
    let window = common::setup(WIDTH, HEIGHT);

    slint::slint! {
        #[edition = "1.20"]
        export component TestCase inherits Window {
            background: white;
            Text {
                x: 20px;
                width: 60px;
                height: 100%;
                text: "XXXXXXXXXXXXXXXXXXXX";
                color: black;
                font-size: 20px;
                wrap: no-wrap;
            }
        }
    }

    let ui = TestCase::new().unwrap();
    ui.show().unwrap();

    let (left, right) = inked_columns(&render(&window)).expect("the text must be drawn");
    assert!(left >= 20, "the text must not reach left of its item, but reached column {left}");
    assert!(
        right < 80,
        "the text must be cut at its item's right edge, but reached column {right}"
    );
}

#[test]
fn stroked_text_is_cut_at_the_item_even_when_its_lines_fit() {
    let window = common::setup(WIDTH, HEIGHT);

    // The item takes the text's preferred size, so the lines fit, but the stroke outside the
    // glyphs reaches past the item.
    slint::slint! {
        #[edition = "1.20"]
        export component TestCase inherits Window {
            out property <length> text-width: label.width;
            background: white;
            label := Text {
                x: 100px;
                y: 10px;
                text: "XXXX";
                color: black;
                font-size: 20px;
                stroke: black;
                stroke-width: 6px;
                stroke-style: outside;
            }
        }
    }

    let ui = TestCase::new().unwrap();
    ui.show().unwrap();

    let buf = render(&window);
    let item_right = 100 + ui.get_text_width().ceil() as u32;
    let (left, right) = inked_columns(&buf).expect("the text must be drawn");
    assert!(
        left >= 100,
        "the stroke must be cut at the item's left edge, but reached column {left}"
    );
    assert!(
        right < item_right,
        "the stroke must be cut at the item's right edge ({item_right}), but reached column {right}"
    );
}
