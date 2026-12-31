// Copyright © Klarälvdalens Datakonsult AB, a KDAB Group company, info@kdab.com, author Robin Cramer <robin.cramer@kdab.com>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

//! A drop shadow isn't drawn where its opaque element covers it,
//! so it must show, and be repainted, as soon as the element lets it through.

mod common;

use slint::platform::software_renderer::{
    LineBufferProvider, MinimalSoftwareWindow, RenderingRotation, RepaintBufferType,
};
use slint::{Color, ComponentHandle, Rgb8Pixel};

const SIZE: usize = 80;

slint::slint! {
    #[edition = "1.20"]
    export component Scene inherits Window {
        in property <color> fill: #3c78c8;
        in property <float> item-opacity: 1;
        in property <float> parent-opacity: 1;
        in property <length> radius;
        in property <color> shadow: black;
        background: white;

        Rectangle {
            opacity: root.parent-opacity;
            Rectangle {
                x: 20px; y: 20px; width: 40px; height: 40px;
                background: root.fill;
                border-radius: root.radius;
                opacity: root.item-opacity;
                drop-shadow-color: root.shadow;
                drop-shadow-blur: 12px;
            }
        }
    }
}

slint::slint! {
    #[edition = "1.20"]
    component Card inherits Rectangle {
        border-top-left-radius: 9px;
        drop-shadow-color: black;
        drop-shadow-blur: 8px;
    }

    // No Card is centered or square, so a rotation moves the area that each one covers.
    export component OffCenterScene inherits Window {
        in property <color> fill;
        background: white;

        Card { x: 8px; y: 9px; width: 50px; height: 16px; background: root.fill; }
        for i in 2: Card {
            x: 12px + i * 32px;
            y: 38px;
            width: 20px;
            height: 26px;
            background: root.fill;
        }
    }
}

struct Lines<'a>(&'a mut [Rgb8Pixel]);

impl LineBufferProvider for Lines<'_> {
    type TargetPixel = Rgb8Pixel;

    fn process_line(
        &mut self,
        line: usize,
        range: core::ops::Range<usize>,
        render_fn: impl FnOnce(&mut [Rgb8Pixel]),
    ) {
        render_fn(&mut self.0[line * SIZE..][range]);
    }
}

fn render(
    window: &MinimalSoftwareWindow,
    buffer: &mut [Rgb8Pixel],
    repaint: RepaintBufferType,
    by_line: bool,
) {
    window.request_redraw();
    window.draw_if_needed(|renderer| {
        renderer.set_repaint_buffer_type(repaint);
        if by_line {
            renderer.render_by_line(Lines(buffer));
        } else {
            renderer.render(buffer, SIZE);
        }
    });
}

fn render_full(window: &MinimalSoftwareWindow, by_line: bool) -> Vec<Rgb8Pixel> {
    let mut buffer = vec![Rgb8Pixel::default(); SIZE * SIZE];
    render(window, &mut buffer, RepaintBufferType::NewBuffer, by_line);
    buffer
}

#[test]
fn shadow_shows_once_the_element_lets_it_through() {
    let window = common::setup(SIZE as u32, SIZE as u32);
    let scene = Scene::new().unwrap();
    scene.show().unwrap();

    let center = SIZE * SIZE / 2 + SIZE / 2;
    let corner = SIZE * 23 + 23;
    let changes: [(&str, usize, fn(&Scene)); 4] = [
        ("fill", center, |scene| scene.set_fill(Color::from_argb_u8(100, 60, 120, 200))),
        ("opacity", center, |scene| scene.set_item_opacity(0.5)),
        ("parent opacity", center, |scene| scene.set_parent_opacity(0.5)),
        ("radius", corner, |scene| scene.set_radius(20.)),
    ];
    for by_line in [false, true] {
        for (name, pixel, change) in &changes {
            let case = format!("{name}, by_line: {by_line}");
            scene.set_fill(Color::from_rgb_u8(60, 120, 200));
            scene.set_item_opacity(1.);
            scene.set_parent_opacity(1.);
            scene.set_radius(0.);
            let mut buffer = vec![Rgb8Pixel::default(); SIZE * SIZE];
            render(&window, &mut buffer, RepaintBufferType::NewBuffer, by_line);
            render(&window, &mut buffer, RepaintBufferType::ReusedBuffer, by_line);

            change(&scene);
            render(&window, &mut buffer, RepaintBufferType::ReusedBuffer, by_line);
            assert!(buffer == render_full(&window, by_line), "{case}: stale pixels");

            scene.set_shadow(Color::from_argb_u8(0, 0, 0, 0));
            let without_shadow = render_full(&window, by_line);
            scene.set_shadow(Color::from_rgb_u8(0, 0, 0));
            assert!(buffer[*pixel].b < without_shadow[*pixel].b, "{case}: no shadow");
        }
    }
}

/// An almost opaque element keeps its whole shadow, so an opaque one must look the same around it.
#[test]
fn shadow_is_complete_around_rotated_and_repeated_elements() {
    let window = common::setup(SIZE as u32, SIZE as u32);
    let scene = OffCenterScene::new().unwrap();
    scene.show().unwrap();

    for rotation in [
        RenderingRotation::NoRotation,
        RenderingRotation::Rotate90,
        RenderingRotation::Rotate180,
        RenderingRotation::Rotate270,
    ] {
        window.request_redraw();
        assert!(window.draw_if_needed(|renderer| renderer.set_rendering_rotation(rotation)));
        for by_line in [false, true] {
            let [opaque, translucent] = [255, 254].map(|alpha| {
                scene.set_fill(Color::from_argb_u8(alpha, 60, 120, 200));
                render_full(&window, by_line)
            });
            for (i, (a, b)) in opaque.iter().zip(&translucent).enumerate() {
                let difference = a.r.abs_diff(b.r).max(a.g.abs_diff(b.g)).max(a.b.abs_diff(b.b));
                assert!(
                    difference <= 2,
                    "{rotation:?}, by_line: {by_line}, {},{}: {a:?} vs {b:?}",
                    i % SIZE,
                    i / SIZE
                );
            }
        }
    }
}
