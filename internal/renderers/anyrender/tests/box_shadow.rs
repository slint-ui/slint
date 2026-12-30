// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

#![cfg(not(target_arch = "x86"))]

use anyrender::recording::RenderCommand;
use i_slint_renderer_anyrender::{AnyrenderSlintRenderer, RecordingWindowRenderer};
use slint::platform::{PlatformError, Renderer, WindowAdapter};
use std::rc::Rc;

type RecordingRenderer = AnyrenderSlintRenderer<RecordingWindowRenderer>;

struct RecordingWindow {
    window: slint::Window,
    renderer: Rc<RecordingRenderer>,
}

impl WindowAdapter for RecordingWindow {
    fn window(&self) -> &slint::Window {
        &self.window
    }

    fn size(&self) -> slint::PhysicalSize {
        slint::PhysicalSize::new(64, 64)
    }

    fn renderer(&self) -> &dyn Renderer {
        &*self.renderer
    }
}

struct RecordingPlatform(Rc<RecordingRenderer>);

impl slint::platform::Platform for RecordingPlatform {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        Ok(Rc::new_cyclic(|self_weak| RecordingWindow {
            window: slint::Window::new(self_weak.clone() as _),
            renderer: self.0.clone(),
        }))
    }
}

slint::slint! {
    #[edition = "1.20"]
    export component TestCase inherits Window {
        in property <brush> fill: white;
        in property <length> blur: 8px;
        Rectangle {
            x: 8px; y: 8px;
            width: 40px; height: 40px;
            background: root.fill;
            border-width: 4px;
            border-color: blue;
            drop-shadow-color: black;
            drop-shadow-blur: root.blur;
        }
    }
}

/// An opaque Rectangle casts an analytic box shadow with the blur as its standard deviation,
/// since Vello on the GPU ignores layer filters.
/// Translucent paint must keep its alpha, so its shadow is a filtered layer.
#[test]
fn opaque_shadow_keeps_blur_without_layer_filters() {
    let renderer = Rc::new(AnyrenderSlintRenderer::new_recording());
    slint::platform::set_platform(Box::new(RecordingPlatform(renderer.clone()))).unwrap();
    let component = TestCase::new().unwrap();
    component.show().unwrap();
    for alpha in [255, 128, 0, 255] {
        component.set_fill(slint::Color::from_argb_u8(alpha, 255, 255, 255).into());
        for blur in [4., 8.] {
            component.set_blur(blur);
            let scene = renderer.record().unwrap();
            let analytic = scene.commands.iter().find_map(|command| match command {
                RenderCommand::BoxShadow(shadow) => Some(shadow.std_dev),
                _ => None,
            });
            let filtered = scene.commands.iter().any(|command| {
                matches!(command, RenderCommand::PushLayer(layer) if layer.filter.is_some())
            });
            if alpha == 255 {
                assert_eq!(analytic, Some(f64::from(blur) / 2.));
                assert!(!filtered);
            } else {
                assert_eq!(analytic, None);
                assert!(filtered);
            }
        }
    }
}
