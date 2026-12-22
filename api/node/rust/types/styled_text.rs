// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

use i_slint_core::styled_text::StyledText;

/// Styled text parsed from markdown or plain text.
///
/// Use `StyledText.fromMarkdown()`, `StyledText.fromMarkdownWithImages()`, or
/// `StyledText.fromPlainText()` to create instances.
/// Assign the result to a `styled-text` property in a Slint component to display it.
#[napi(js_name = "StyledText")]
pub struct SlintStyledText {
    pub(crate) inner: StyledText,
}

impl From<StyledText> for SlintStyledText {
    fn from(styled_text: StyledText) -> Self {
        Self { inner: styled_text }
    }
}

#[napi]
impl SlintStyledText {
    /// Creates styled text from plain text without applying markdown parsing.
    #[napi(factory)]
    pub fn from_plain_text(text: String) -> Self {
        Self { inner: StyledText::from_plain_text(&text) }
    }

    /// Parses markdown into styled text.
    /// An image shows its alt text.
    ///
    /// @throws {Error} if the markdown contains unsupported syntax.
    #[napi(factory)]
    pub fn from_markdown(markdown: String) -> napi::Result<Self> {
        StyledText::from_markdown(&markdown)
            .map(|st| Self { inner: st })
            .map_err(|e| napi::Error::from_reason(e.to_string()))
    }

    /// Parses markdown into styled text, and loads its images from files under `baseDir`.
    ///
    /// The source of `![alt text](source)` is a path relative to `baseDir`.
    /// Markdown escapes and `<...>` apply to it, and there is no percent-decoding.
    ///
    /// An image shows its alt text instead when:
    ///
    /// * the source is empty, absolute, or has a URL scheme, `data:` included,
    /// * the source leaves `baseDir` through `..`, even if it comes back in,
    /// * the file is not inside `baseDir`, after following symbolic links,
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
    /// @throws {Error} if the markdown contains unsupported syntax, never because of an image.
    #[napi(factory)]
    pub fn from_markdown_with_images(markdown: String, base_dir: String) -> napi::Result<Self> {
        StyledText::from_markdown_with_images(&markdown, std::path::Path::new(&base_dir))
            .map(Self::from)
            .map_err(|e| napi::Error::from_reason(e.to_string()))
    }

    /// Returns `true` if this styled text is equal to `other`.
    #[napi]
    pub fn equals(&self, other: &SlintStyledText) -> bool {
        self.inner == other.inner
    }
}
