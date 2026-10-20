// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

use pyo3::prelude::*;
use slint_interpreter::ComponentHandle;

use crate::errors::PyPlatformError;
use crate::geometry::{PyLogicalPosition, PyLogicalSize};
use crate::image::PyImage;

/// A window that renders the scene of a component on the screen.
/// To get the window of a component, use `Component.window`.
/// Use it to query and change the window's position, size, and state.
#[pyclass(unsendable, name = "Window")]
pub struct PyWindow {
    pub instance: slint_interpreter::Weak<slint_interpreter::ComponentInstance>,
}

impl PyWindow {
    fn instance(&self) -> PyResult<slint_interpreter::ComponentInstance> {
        self.instance.upgrade().ok_or_else(|| {
            pyo3::exceptions::PyRuntimeError::new_err(
                "The component of this window no longer exists",
            )
        })
    }
}

#[pymethods]
impl PyWindow {
    /// Takes a snapshot of the window contents and returns it as an image.
    /// To get a snapshot in the size of your component, show the window first.
    ///
    /// Raises `RuntimeError` if the backend or renderer can't take snapshots,
    /// or if the component of the window no longer exists.
    ///
    /// **Note:** This function can be slow, because it re-renders the scene when needed.
    fn take_snapshot(&self) -> PyResult<PyImage> {
        let pixels = self.instance()?.window().take_snapshot().map_err(PyPlatformError)?;
        Ok(slint_interpreter::Image::from_rgba8(pixels).into())
    }

    /// Shows the window on the screen.
    fn show(&self) -> PyResult<()> {
        Ok(self.instance()?.window().show().map_err(PyPlatformError)?)
    }

    /// Hides the window from the screen.
    fn hide(&self) -> PyResult<()> {
        Ok(self.instance()?.window().hide().map_err(PyPlatformError)?)
    }

    /// `True` if the window is shown on the screen.
    /// This can be `False` after `show()`, for example when the user minimized the window.
    #[getter]
    fn visible(&self) -> PyResult<bool> {
        Ok(self.instance()?.window().is_visible())
    }

    /// The ratio between physical and logical pixels of the window.
    #[getter]
    fn scale_factor(&self) -> PyResult<f32> {
        Ok(self.instance()?.window().scale_factor())
    }

    /// The position of the window on the screen, in logical pixels.
    #[getter]
    fn get_logical_position(&self) -> PyResult<PyLogicalPosition> {
        let instance = self.instance()?;
        let window = instance.window();
        let pos = window.position().to_logical(window.scale_factor());
        Ok(PyLogicalPosition { x: pos.x, y: pos.y })
    }

    #[setter]
    fn set_logical_position(&self, position: PyLogicalPosition) -> PyResult<()> {
        self.instance()?
            .window()
            .set_position(slint_interpreter::LogicalPosition::new(position.x, position.y));
        Ok(())
    }

    /// The size of the window on the screen, in logical pixels, excluding a window frame.
    #[getter]
    fn get_logical_size(&self) -> PyResult<PyLogicalSize> {
        let instance = self.instance()?;
        let window = instance.window();
        let size = window.size().to_logical(window.scale_factor());
        Ok(PyLogicalSize { width: size.width, height: size.height })
    }

    #[setter]
    fn set_logical_size(&self, size: PyLogicalSize) -> PyResult<()> {
        self.instance()?
            .window()
            .set_size(slint_interpreter::LogicalSize::new(size.width, size.height));
        Ok(())
    }

    /// Whether the window is shown fullscreen.
    #[getter]
    fn get_fullscreen(&self) -> PyResult<bool> {
        Ok(self.instance()?.window().is_fullscreen())
    }

    #[setter]
    fn set_fullscreen(&self, fullscreen: bool) -> PyResult<()> {
        self.instance()?.window().set_fullscreen(fullscreen);
        Ok(())
    }

    /// Whether the window is maximized.
    #[getter]
    fn get_maximized(&self) -> PyResult<bool> {
        Ok(self.instance()?.window().is_maximized())
    }

    #[setter]
    fn set_maximized(&self, maximized: bool) -> PyResult<()> {
        self.instance()?.window().set_maximized(maximized);
        Ok(())
    }

    /// Whether the window is minimized.
    #[getter]
    fn get_minimized(&self) -> PyResult<bool> {
        Ok(self.instance()?.window().is_minimized())
    }

    #[setter]
    fn set_minimized(&self, minimized: bool) -> PyResult<()> {
        self.instance()?.window().set_minimized(minimized);
        Ok(())
    }

    /// Requests the windowing system to redraw the contents of the window.
    fn request_redraw(&self) -> PyResult<()> {
        self.instance()?.window().request_redraw();
        Ok(())
    }
}
