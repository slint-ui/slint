// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

// cSpell: ignore gbmdisplay gbmdmabufdisplay swdisplay
use i_slint_core::api::PhysicalSize;

#[allow(unused)]
pub trait Presenter {
    // Present updated front-buffer to the screen
    fn present(&self) -> Result<(), Box<dyn std::error::Error + Send + Sync>>;
    /// The display's cursor plane, if this presenter's frames are shown with atomic commits
    /// and the display has one.
    fn cursor_plane(&self) -> Option<&dyn crate::fullscreenwindowadapter::CursorPlane> {
        None
    }
}

#[cfg(any(feature = "renderer-skia-opengl", feature = "renderer-femtovg"))]
pub mod gbmdisplay;
#[cfg(gbm_dmabuf)]
pub mod gbmdmabufdisplay;
#[cfg(gbm_dmabuf)]
pub mod scanout_barriers;
#[cfg(any(enable_skia, feature = "renderer-software"))]
pub mod swdisplay;

/// A gbm buffer as a framebuffer without a modifier, for a display that takes none.
#[cfg(any(feature = "renderer-skia-opengl", feature = "renderer-femtovg", gbm_dmabuf))]
struct ImplicitLayout<'a, T: 'static>(&'a gbm::BufferObject<T>);

#[cfg(any(feature = "renderer-skia-opengl", feature = "renderer-femtovg", gbm_dmabuf))]
impl<T: 'static> drm::buffer::PlanarBuffer for ImplicitLayout<'_, T> {
    fn size(&self) -> (u32, u32) {
        drm::buffer::PlanarBuffer::size(self.0)
    }
    fn format(&self) -> drm::buffer::DrmFourcc {
        drm::buffer::PlanarBuffer::format(self.0)
    }
    fn modifier(&self) -> Option<drm::buffer::DrmModifier> {
        None
    }
    fn pitches(&self) -> [u32; 4] {
        drm::buffer::PlanarBuffer::pitches(self.0)
    }
    fn handles(&self) -> [Option<drm::buffer::Handle>; 4] {
        drm::buffer::PlanarBuffer::handles(self.0)
    }
    fn offsets(&self) -> [u32; 4] {
        drm::buffer::PlanarBuffer::offsets(self.0)
    }
}

/// Adds `bo` as a framebuffer, with the modifier that gbm reported for it if the display takes modifiers,
/// see [`crate::drmoutput::DrmOutput::takes_modifiers`], and in its implicit layout otherwise.
#[cfg(any(feature = "renderer-skia-opengl", feature = "renderer-femtovg", gbm_dmabuf))]
fn add_framebuffer<T: 'static>(
    device: &crate::drmoutput::SharedFd,
    bo: &gbm::BufferObject<T>,
    takes_modifiers: bool,
) -> std::io::Result<drm::control::framebuffer::Handle> {
    use drm::control::Device;
    if takes_modifiers && bo.modifier() != gbm::Modifier::Invalid {
        device.add_planar_framebuffer(bo, drm::control::FbCmd2Flags::MODIFIERS)
    } else {
        device.add_planar_framebuffer(&ImplicitLayout(bo), drm::control::FbCmd2Flags::empty())
    }
}

/// This enum describes the way the output is supposed to be rotated to simulate
/// a screen rotation. This is implemented entirely inside the actual renderer.
#[non_exhaustive]
#[derive(Default, Copy, Clone, Eq, PartialEq, Debug)]
pub enum RenderingRotation {
    /// No rotation
    #[default]
    NoRotation,
    /// Rotate 90° to the right
    Rotate90,
    /// 180° rotation (upside-down)
    Rotate180,
    /// Rotate 90° to the left
    Rotate270,
}

impl TryFrom<&str> for RenderingRotation {
    type Error = String;

    fn try_from(value: &str) -> Result<Self, Self::Error> {
        let angle: usize = value.parse().map_err(|_| {
            format!("Invalid value for rotation. Must be unsigned integral, found {value}")
        })?;
        Ok(match angle {
            0 => Self::NoRotation,
            90 => Self::Rotate90,
            180 => Self::Rotate180,
            270 => Self::Rotate270,
            _ => {
                return Err(
                    "Invalid value for rotation. Must be one of 0, 90, 180, or 270".to_string()
                );
            }
        })
    }
}

impl RenderingRotation {
    pub fn screen_size_to_rotated_window_size(&self, screen_size: PhysicalSize) -> PhysicalSize {
        match self {
            RenderingRotation::NoRotation | RenderingRotation::Rotate180 => screen_size,
            RenderingRotation::Rotate90 | RenderingRotation::Rotate270 => {
                PhysicalSize::new(screen_size.height, screen_size.width)
            }
        }
    }

    pub fn degrees(&self) -> f32 {
        match self {
            RenderingRotation::NoRotation => 0.,
            RenderingRotation::Rotate90 => 90.,
            RenderingRotation::Rotate180 => 180.,
            RenderingRotation::Rotate270 => 270.,
        }
    }

    #[allow(unused)]
    pub fn translation_after_rotation(&self, screen_size: PhysicalSize) -> (f32, f32) {
        match self {
            RenderingRotation::NoRotation => (0., 0.),
            RenderingRotation::Rotate90 => (0., -(screen_size.width as f32)),
            RenderingRotation::Rotate180 => {
                (-(screen_size.width as f32), -(screen_size.height as f32))
            }
            RenderingRotation::Rotate270 => (-(screen_size.height as f32), 0.),
        }
    }

    /// Maps the window's pixels to those of a screen of `screen_size`.
    /// It's exact, unlike a rotation by [`Self::degrees`] in floats.
    pub fn window_to_screen(&self, screen_size: PhysicalSize) -> PhysicalTransform {
        let (width, height) = (screen_size.width as f32, screen_size.height as f32);
        let (m11, m12, m21, m22, m31, m32) = match self {
            RenderingRotation::NoRotation => (1., 0., 0., 1., 0., 0.),
            RenderingRotation::Rotate90 => (0., 1., -1., 0., width, 0.),
            RenderingRotation::Rotate180 => (-1., 0., 0., -1., width, height),
            RenderingRotation::Rotate270 => (0., -1., 1., 0., 0., height),
        };
        PhysicalTransform::new(m11, m12, m21, m22, m31, m32)
    }
}

pub type PhysicalTransform = i_slint_core::graphics::euclid::Transform2D<
    f32,
    i_slint_core::lengths::PhysicalPx,
    i_slint_core::lengths::PhysicalPx,
>;

#[test]
fn window_to_screen_rotates_like_the_renderers() {
    use i_slint_core::graphics::euclid::{Angle, Point2D};
    let screen_size = PhysicalSize::new(800, 600);
    for rotation in [
        RenderingRotation::NoRotation,
        RenderingRotation::Rotate90,
        RenderingRotation::Rotate180,
        RenderingRotation::Rotate270,
    ] {
        let (x, y) = rotation.translation_after_rotation(screen_size);
        let renderers =
            PhysicalTransform::translation(x, y).then_rotate(Angle::degrees(rotation.degrees()));
        let window_size = rotation.screen_size_to_rotated_window_size(screen_size);
        for point in [(0, 0), (window_size.width, 0), (10, 20), (0, window_size.height)] {
            let point = Point2D::new(point.0 as f32, point.1 as f32);
            let exact = rotation.window_to_screen(screen_size).transform_point(point);
            assert!((exact - renderers.transform_point(point)).length() < 0.01, "{rotation:?}");
            assert!((0. ..=800.).contains(&exact.x) && (0. ..=600.).contains(&exact.y));
        }
    }
}

#[cfg(any(enable_skia, feature = "renderer-software"))]
pub(crate) mod noop_presenter {
    use std::sync::Arc;

    // Used when the underlying renderer/display takes care of the presentation to the display
    // and (hopefully) implements vsync.
    pub(crate) struct NoopPresenter {}

    impl NoopPresenter {
        pub(crate) fn new() -> Arc<Self> {
            Arc::new(Self {})
        }
    }

    impl crate::display::Presenter for NoopPresenter {
        fn present(&self) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
            Ok(())
        }
    }
}
