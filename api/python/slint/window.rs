// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

use pyo3::prelude::*;
use slint_interpreter::ComponentHandle;

use crate::errors::PyPlatformError;
use crate::image::PyImage;

/// A window that renders the scene of a component on the screen.
/// To get the window of a component, use `Component.window`.
#[pyclass(unsendable, name = "Window")]
pub struct PyWindow {
    pub instance: slint_interpreter::Weak<slint_interpreter::ComponentInstance>,
}

#[pymethods]
impl PyWindow {
    /// Shows the window on the screen, like `Component.show()`, with the given options.
    ///
    /// `parent` shows the window with `parent` as parent window.
    /// Use it for a window that belongs to another window, such as a tool palette, an inspector, or a non-modal dialog.
    /// Apple's Human Interface Guidelines call this kind of window a [panel](https://developer.apple.com/design/human-interface-guidelines/panels).
    ///
    /// The window always stays above its parent, even while the parent has focus.
    /// Unlike a window with `always-on-top`, it doesn't stay above other windows.
    /// Hiding the parent hides the window.
    /// The window doesn't block input to its parent.
    /// If the platform doesn't support parent windows, Slint shows it as a normal window.
    ///
    /// Raises `RuntimeError` if `parent` is set and the window is already shown,
    /// or if the component of either window no longer exists.
    #[pyo3(signature = (*, parent=None))]
    fn show_with_options(&self, parent: Option<&PyWindow>) -> PyResult<()> {
        let instance = self.upgrade()?;
        let parent = parent.map(PyWindow::upgrade).transpose()?;
        let mut options = i_slint_core::api::WindowOptions::default();
        if let Some(parent) = &parent {
            options = options.with_parent(parent.window());
        }
        instance.window().show_with_options(options).map_err(PyPlatformError)?;
        Ok(())
    }

    /// Takes a snapshot of the window contents and returns it as an image.
    /// To get a snapshot in the size of your component, show the window first.
    ///
    /// Raises `RuntimeError` if the backend or renderer can't take snapshots,
    /// or if the component of the window no longer exists.
    ///
    /// **Note:** This function can be slow, because it re-renders the scene when needed.
    fn take_snapshot(&self) -> PyResult<PyImage> {
        let instance = self.upgrade()?;
        let pixels = instance.window().take_snapshot().map_err(PyPlatformError)?;
        Ok(slint_interpreter::Image::from_rgba8(pixels).into())
    }
}

impl PyWindow {
    fn upgrade(&self) -> PyResult<slint_interpreter::ComponentInstance> {
        self.instance.upgrade().ok_or_else(|| {
            pyo3::exceptions::PyRuntimeError::new_err(
                "The component of this window no longer exists",
            )
        })
    }
}
