// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

//! This module contains the window adapter implementation to communicate between Slint and Vulkan + libinput

use std::cell::{Cell, OnceCell, RefCell};
use std::rc::Rc;

use i_slint_core::api::LogicalPosition;
use i_slint_core::api::PhysicalSize as PhysicalWindowSize;
use i_slint_core::cursor::{MouseCursorHandling, MouseCursorInner};
use i_slint_core::graphics::Image;
use i_slint_core::graphics::euclid::Point2D;
use i_slint_core::lengths::PhysicalPx;
use i_slint_core::platform::WindowEvent;
use i_slint_core::renderer::DrawOutcome;
use i_slint_core::slice::Slice;
use i_slint_core::{platform::PlatformError, window::WindowAdapter, window::WindowAdapterInternal};

use crate::display::RenderingRotation;

mod cursor;
#[cfg(all(test, enable_skia))]
mod tests;

pub trait FullscreenRenderer {
    fn as_core_renderer(&self) -> &dyn i_slint_core::renderer::Renderer;
    fn render_and_present(&self, rotation: RenderingRotation)
    -> Result<DrawOutcome, PlatformError>;
    /// Puts a frame that [`Self::render_and_present`] left pending on the screen.
    /// The event loop calls this when no frame follows right away, and when it ends.
    fn flush_pending_frame(&self) -> Result<(), PlatformError> {
        Ok(())
    }
    fn size(&self) -> PhysicalWindowSize;
    /// The display's cursor plane, if the renderer's frames are shown with atomic commits
    /// and the display has one.
    fn cursor_plane(&self) -> Option<&dyn CursorPlane> {
        None
    }
    /// Whether the next frames may show layers differently on display planes,
    /// even if nothing else asks for them.
    fn planes_settling(&self) -> bool {
        false
    }
}

/// A display plane that shows the mouse cursor above the frames.
pub trait CursorPlane {
    /// Shows `image` from the next frame on, or nothing with `None`,
    /// and returns whether the display takes it.
    /// The image holds premultiplied ARGB8888 pixels of a size, row by row.
    fn set_image(&self, image: Option<(&[u32], (u32, u32))>) -> bool;
    /// Moves the image's top-left corner to `position` on the screen, or hides it with `None`.
    fn set_position(&self, position: Option<(i32, i32)>);
    /// Whether the display rejected a frame with the cursor, after which the plane shows none
    /// and [`Self::set_image`] returns `false`.
    fn rejected(&self) -> bool;
    /// Shows the changes since the last frame, without a new one.
    /// Does nothing where nothing changed, or where a frame that's still to reach the display
    /// shows the changes.
    fn present(&self);
}

pub struct FullscreenWindowAdapter {
    window: i_slint_core::api::Window,
    renderer: Box<dyn FullscreenRenderer>,
    redraw_requested: Cell<bool>,
    rotation: RenderingRotation,
    loop_signal: RefCell<Option<calloop::LoopSignal>>,
    mouse_cursor_image: OnceCell<Image>,
    /// The cursor that the renderer's [`CursorPlane`] shows, if any.
    plane_cursor: RefCell<Option<PlaneCursor>>,
    /// Where the pointer is, in window coordinates, once it moved.
    pointer_position: Cell<Option<LogicalPosition>>,
}

/// A cursor on a [`CursorPlane`].
struct PlaneCursor {
    image: Image,
    hotspot: (i32, i32),
    /// The hotspot in the plane's image, in screen pixels.
    screen_hotspot: Point2D<f32, PhysicalPx>,
    /// The scale factor the plane's image is rasterized at.
    scale_factor: f32,
}

impl WindowAdapter for FullscreenWindowAdapter {
    fn window(&self) -> &i_slint_core::api::Window {
        &self.window
    }

    fn size(&self) -> i_slint_core::api::PhysicalSize {
        self.rotation.screen_size_to_rotated_window_size(self.renderer.size())
    }

    fn renderer(&self) -> &dyn i_slint_core::renderer::Renderer {
        self.renderer.as_core_renderer()
    }

    fn request_redraw(&self) {
        self.redraw_requested.set(true);
        if let Some(signal) = self.loop_signal.borrow().as_ref() {
            signal.wakeup();
        }
    }

    fn set_visible(&self, visible: bool) -> Result<(), PlatformError> {
        if visible
            && let Some(scale_factor) =
                std::env::var("SLINT_SCALE_FACTOR").ok().and_then(|sf| sf.parse().ok())
        {
            self.window
                .dispatch_event_with_result(WindowEvent::ScaleFactorChanged { scale_factor })?;
        }
        Ok(())
    }

    fn internal(&self, _: i_slint_core::InternalToken) -> Option<&dyn WindowAdapterInternal> {
        Some(self)
    }
}

impl WindowAdapterInternal for FullscreenWindowAdapter {
    fn set_mouse_cursor(&self, cursor: MouseCursorInner) -> MouseCursorHandling {
        // There is no compositor to draw a cursor on top of the frame.
        let handling = MouseCursorHandling::render_with_default_image(&cursor, || {
            self.mouse_cursor_image.get_or_init(mouse_cursor_image).clone()
        });
        let Some(plane) = self.renderer.cursor_plane() else { return handling };
        let MouseCursorHandling::Render { image, hotspot_x, hotspot_y } = &handling else {
            plane.set_image(None);
            self.plane_cursor.replace(None);
            return handling;
        };
        let hotspot = (*hotspot_x, *hotspot_y);
        if self
            .plane_cursor
            .borrow()
            .as_ref()
            .is_some_and(|shown| shown.image == *image && shown.hotspot == hotspot)
        {
            return MouseCursorHandling::Platform;
        }
        let scale_factor = self.window.scale_factor();
        let cursor_image = cursor::CursorImage::new(image, hotspot, scale_factor, self.rotation);
        let shown = cursor_image.and_then(|cursor_image| {
            plane.set_image(Some((&cursor_image.pixels, cursor_image.size))).then(|| PlaneCursor {
                image: image.clone(),
                hotspot,
                screen_hotspot: cursor_image.hotspot,
                scale_factor,
            })
        });
        let on_plane = shown.is_some();
        if !on_plane {
            plane.set_image(None);
        }
        self.plane_cursor.replace(shown);
        self.place_plane_cursor();
        if on_plane { MouseCursorHandling::Platform } else { handling }
    }

    fn pointer_position_changed(&self, position: Option<LogicalPosition>) {
        self.pointer_position.set(position);
        self.place_plane_cursor();
    }
}

impl FullscreenWindowAdapter {
    pub fn new(
        renderer: Box<dyn FullscreenRenderer>,
        rotation: RenderingRotation,
    ) -> Result<Rc<Self>, PlatformError> {
        let size = renderer.size();
        let rotation_degrees = rotation.degrees();
        eprintln!(
            "Rendering at {}x{}{}",
            size.width,
            size.height,
            if rotation_degrees != 0. {
                format!(" with {} rotation_degrees rotation", rotation_degrees)
            } else {
                String::new()
            }
        );
        Ok(Rc::<FullscreenWindowAdapter>::new_cyclic(|self_weak| FullscreenWindowAdapter {
            window: i_slint_core::api::Window::new(self_weak.clone()),
            renderer,
            redraw_requested: Cell::new(true),
            rotation,
            loop_signal: RefCell::new(None),
            mouse_cursor_image: OnceCell::new(),
            plane_cursor: RefCell::new(None),
            pointer_position: Cell::new(None),
        }))
    }

    pub fn set_loop_signal(&self, signal: calloop::LoopSignal) {
        *self.loop_signal.borrow_mut() = Some(signal);
    }

    fn place_plane_cursor(&self) {
        let Some(plane) = self.renderer.cursor_plane() else { return };
        let plane_cursor = self.plane_cursor.borrow();
        let (Some(plane_cursor), Some(position)) =
            (plane_cursor.as_ref(), self.pointer_position.get())
        else {
            plane.set_position(None);
            return;
        };
        let scale_factor = self.window.scale_factor();
        let window_to_screen = self.rotation.window_to_screen(self.renderer.size());
        let screen_position = window_to_screen
            .transform_point(Point2D::new(position.x * scale_factor, position.y * scale_factor));
        let top_left = (screen_position - plane_cursor.screen_hotspot.to_vector()).round();
        plane.set_position(Some((top_left.x as i32, top_left.y as i32)));
    }

    pub fn render_if_needed(self: Rc<Self>) -> Result<(), PlatformError> {
        if self.redraw_requested.replace(false) {
            let outcome = self.renderer.render_and_present(self.rotation)?;
            if !matches!(outcome, DrawOutcome::Success) {
                self.redraw_requested.set(true);
            }
            // Check once after rendering if we have running animations and
            // remember that to trigger a redraw after the frame is on the screen.
            // Timers might have been updated if the event loop is woken up
            // due to other reasons, which would also reset has_active_animations.
            if self.window.has_active_animations() || self.renderer.planes_settling() {
                let self_weak = Rc::downgrade(&self);
                i_slint_core::timers::Timer::single_shot(
                    std::time::Duration::default(),
                    move || {
                        let Some(this) = self_weak.upgrade() else {
                            return;
                        };
                        this.request_redraw();
                    },
                )
            }
        }
        // Moving or hiding the cursor doesn't need a frame, only a commit.
        if let Some(plane) = self.renderer.cursor_plane() {
            plane.present();
        }
        self.update_stale_plane_cursor();
        Ok(())
    }

    pub fn flush_unless_frame_follows(&self) -> Result<(), PlatformError> {
        if self.redraw_requested.get()
            || self.window.has_active_animations()
            || self.renderer.planes_settling()
        {
            return Ok(());
        }
        self.renderer.flush_pending_frame()?;
        self.update_stale_plane_cursor();
        Ok(())
    }

    /// Asks the window again how to show the cursor, where the plane can no longer show it
    /// as it is, so that the window draws it, or the plane shows it at the new scale factor.
    fn update_stale_plane_cursor(&self) {
        let stale = self.plane_cursor.borrow().as_ref().is_some_and(|shown| {
            self.renderer.cursor_plane().is_none_or(|plane| plane.rejected())
                || shown.scale_factor != self.window.scale_factor()
        });
        if stale {
            self.plane_cursor.replace(None);
            i_slint_core::window::WindowInner::from_pub(&self.window).update_mouse_cursor();
        }
    }

    pub fn flush_pending_frame(&self) -> Result<(), PlatformError> {
        self.renderer.flush_pending_frame()
    }
}

/// The arrow drawn for the built-in cursors, rasterized once instead of in every frame.
fn mouse_cursor_image() -> Image {
    let svg = i_slint_core::graphics::load_image_from_embedded_data(
        Slice::from_slice(include_bytes!("mouse-pointer.svg")),
        Slice::from_slice(b"svg"),
    );
    let inner: &i_slint_core::ImageInner = (&svg).into();
    match inner {
        i_slint_core::ImageInner::Svg(inner) => i_slint_core::ImageInner::EmbeddedImage {
            cache_key: inner.cache_key().clone(),
            buffer: inner.render(None).unwrap(),
        }
        .into(),
        _ => svg.clone(),
    }
}
