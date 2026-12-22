// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

use pyo3::prelude::*;

/// Python wrapper for Slint's `styled-text` type.
#[pyclass(name = "StyledText", skip_from_py_object)]
#[derive(Clone)]
pub struct PyStyledText {
    pub styled_text: i_slint_core::styled_text::StyledText,
}

#[pymethods]
impl PyStyledText {
    /// Creates empty styled text.
    #[new]
    fn py_new() -> Self {
        Self { styled_text: Default::default() }
    }

    /// Creates styled text from plain text.
    #[staticmethod]
    fn from_plain_text(text: &str) -> Self {
        Self { styled_text: i_slint_core::styled_text::StyledText::from_plain_text(text) }
    }

    /// Parses Markdown and returns a StyledText object.
    /// An image shows its alt text.
    ///
    /// Raises a `ValueError` if the Markdown contains unsupported syntax.
    #[staticmethod]
    fn from_markdown(markdown: &str) -> PyResult<Self> {
        i_slint_core::styled_text::StyledText::from_markdown(markdown)
            .map(|styled_text| Self { styled_text })
            .map_err(|err| pyo3::exceptions::PyValueError::new_err(err.to_string()))
    }

    /// Parses Markdown, and loads its images from files under `base_dir`.
    ///
    /// The source of `![alt text](source)` is a path relative to `base_dir`.
    /// Markdown escapes and `<...>` apply to it, and there is no percent-decoding.
    ///
    /// An image shows its alt text instead when:
    ///
    /// * the source is empty, absolute, or has a URL scheme, `data:` included,
    /// * the source leaves `base_dir` through `..`, even if it comes back in,
    /// * the file is not inside `base_dir`, after following symbolic links,
    /// * the file can't be decoded as a raster image,
    /// * the file is an SVG image,
    /// * the image needs more than 512 MiB at four bytes per pixel.
    ///
    /// This function reads and decodes the files on the calling thread.
    /// It reads each file completely, and limits neither their size nor their number.
    /// Limit the size and the number of files from a source that you don't trust before you call it.
    /// A very large file can end the app.
    /// A hard link in the folder loads the file that it points to, wherever that file is.
    /// So don't use a folder where people you don't trust can create files.
    /// A file that they swap during the call can also reach outside the folder, or block the app.
    /// If files come from strangers, copy their contents into a folder that only your app can change.
    ///
    /// Raises a `ValueError` if the Markdown contains unsupported syntax, never because of an image.
    #[staticmethod]
    fn from_markdown_with_images(markdown: &str, base_dir: std::path::PathBuf) -> PyResult<Self> {
        i_slint_core::styled_text::StyledText::from_markdown_with_images(markdown, &base_dir)
            .map(|styled_text| Self { styled_text })
            .map_err(|err| pyo3::exceptions::PyValueError::new_err(err.to_string()))
    }

    fn __repr__(&self) -> String {
        format!("StyledText({:?})", self.styled_text)
    }

    fn __eq__(&self, other: &Self) -> bool {
        self.styled_text == other.styled_text
    }
}

impl From<i_slint_core::styled_text::StyledText> for PyStyledText {
    fn from(styled_text: i_slint_core::styled_text::StyledText) -> Self {
        Self { styled_text }
    }
}
