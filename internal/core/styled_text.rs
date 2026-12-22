// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

#[cfg(all(
    feature = "std",
    feature = "image-decoders",
    any(not(target_arch = "wasm32"), target_os = "emscripten")
))]
mod image_loader;

pub(crate) type Paragraph =
    i_slint_common::styled_text::StyledTextParagraph<crate::graphics::Image>;

/// Styled text that has been parsed and separated into paragraphs
///
/// Clones of a StyledText share the same underlying data, so cloning is cheap.
///
/// On the web (`wasm32` without `emscripten`), `StyledText` is not `Send` or `Sync`,
/// because an image it holds is not.
#[repr(transparent)]
#[derive(Debug, PartialEq, Clone, Default)]
pub struct StyledText {
    /// Paragraphs of styled text
    pub(crate) paragraphs: crate::SharedVector<Paragraph>,
}

/// The image and the size that `inline_image` takes in a text layout,
/// or `None` when its alt text shows instead.
#[cfg(feature = "shared-parley")]
pub(crate) fn inline_image_box(
    inline_image: &i_slint_common::styled_text::InlineImage<crate::graphics::Image>,
) -> Option<(&crate::graphics::Image, crate::graphics::IntSize)> {
    let image = inline_image.image.as_ref()?;
    // An SVG has a size before the browser loaded it, or failed to.
    #[cfg(all(target_arch = "wasm32", not(target_os = "emscripten")))]
    if let crate::graphics::ImageInner::HTMLImage(html_image) =
        <&crate::graphics::ImageInner>::from(image)
        && !html_image.is_loaded()
    {
        return None;
    }
    let size = image.size();
    (!size.is_empty()).then_some((image, size))
}

/// The alt texts, in the paragraph's text, of the images that are laid out as boxes.
#[cfg(feature = "shared-parley")]
pub(crate) fn boxed_alt_ranges(
    paragraph: &Paragraph,
) -> impl Iterator<Item = core::ops::Range<usize>> {
    paragraph
        .images
        .iter()
        .filter(|image| inline_image_box(image).is_some())
        .map(|image| image.range.clone())
}

/// `range` of the raw text, widened so that it takes each image whole or not at all.
#[cfg(feature = "shared-parley")]
pub(crate) fn widen_to_images(
    styled_text: &StyledText,
    mut range: core::ops::Range<usize>,
) -> core::ops::Range<usize> {
    let around = |offset| {
        let (paragraph, in_text) = paragraph_at(styled_text, offset)?;
        let local = offset.checked_sub(in_text.start)?;
        let alt = boxed_alt_ranges(paragraph).find(|alt| alt.start < local && local < alt.end)?;
        Some(in_text.start + alt.start..in_text.start + alt.end)
    };
    if let Some(alt) = around(range.start) {
        range.start = alt.start;
    }
    if let Some(alt) = around(range.end) {
        range.end = alt.end;
    }
    range
}

/// Error returned when [`StyledText::from_markdown`] cannot parse the provided markdown input.
#[cfg(feature = "std")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StyledTextFromMarkdownError {
    message: alloc::string::String,
}

#[cfg(feature = "std")]
impl StyledTextFromMarkdownError {
    fn new(errors: alloc::vec::Vec<i_slint_common::styled_text::StyledTextParseError>) -> Self {
        Self {
            message: errors
                .iter()
                .map(alloc::string::ToString::to_string)
                .collect::<alloc::vec::Vec<_>>()
                .join("\n"),
        }
    }
}

#[cfg(feature = "std")]
impl core::fmt::Display for StyledTextFromMarkdownError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(&self.message)
    }
}

#[cfg(feature = "std")]
impl std::error::Error for StyledTextFromMarkdownError {}

#[cfg(feature = "std")]
impl StyledText {
    /// Creates styled text from plain text without applying markdown parsing.
    pub fn from_plain_text(text: &str) -> Self {
        Self {
            paragraphs: [i_slint_common::styled_text::paragraph_from_plain_text(text.into())]
                .into(),
        }
    }

    /// Parses markdown into styled text.
    ///
    /// An image shows its alt text, and no file is read.
    /// Use [`Self::from_markdown_with_images`] to load images.
    pub fn from_markdown(markdown: &str) -> Result<Self, StyledTextFromMarkdownError> {
        Self::parse_with_images(markdown, &mut |_| None)
    }

    /// Parses markdown into styled text, and loads its images from files under `base_dir`.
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
    /// Every image shows its alt text without the `image-decoders` feature, and on the web.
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
    /// It returns an error when [`Self::from_markdown`] does, and never because of an image.
    pub fn from_markdown_with_images(
        markdown: &str,
        base_dir: &std::path::Path,
    ) -> Result<Self, StyledTextFromMarkdownError> {
        cfg_select! {
            all(
                feature = "image-decoders",
                any(not(target_arch = "wasm32"), target_os = "emscripten")
            ) => {
                let mut loader = image_loader::ImageLoader::new(base_dir);
                Self::parse_with_images(markdown, &mut |src| loader.load(src))
            }
            _ => {
                let _ = base_dir;
                Self::from_markdown(markdown)
            }
        }
    }

    /// Parses markdown, and takes each image from `load`, which gets its source.
    fn parse_with_images(
        markdown: &str,
        load: &mut dyn FnMut(&str) -> Option<crate::graphics::Image>,
    ) -> Result<Self, StyledTextFromMarkdownError> {
        let (paragraphs, errors) = i_slint_common::styled_text::parse_interpolated::<_, &[Paragraph]>(
            markdown,
            &[],
            &mut |_, src, _| load(src),
        );

        if errors.is_empty() {
            Ok(Self { paragraphs: paragraphs.as_slice().into() })
        } else {
            Err(StyledTextFromMarkdownError::new(errors))
        }
    }
}

const QUOTE_MARKER: &str = "> ";

/// The text without its markup: the paragraphs joined by `'\n'`, an empty one included.
/// A quoted paragraph starts with one `> ` per level.
/// [`raw_text_ranges`] gives each paragraph's byte range in it.
pub fn get_raw_text(styled_text: &StyledText) -> alloc::borrow::Cow<'_, str> {
    match styled_text.paragraphs.as_slice() {
        [] => "".into(),
        [paragraph] if paragraph.quote_depth == 0 => paragraph.text.as_str().into(),
        paragraphs => {
            let mut result = alloc::string::String::new();
            for (index, paragraph) in paragraphs.iter().enumerate() {
                if index > 0 {
                    result.push('\n');
                }
                for _ in 0..paragraph.quote_depth {
                    result.push_str(QUOTE_MARKER);
                }
                result.push_str(paragraph.text.as_str());
            }
            result.into()
        }
    }
}

/// Each paragraph's byte range in [`get_raw_text`], in order.
/// A range starts after the paragraph's quote markers.
pub fn raw_text_ranges(
    styled_text: &StyledText,
) -> impl Iterator<Item = core::ops::Range<usize>> + '_ {
    let mut start = 0;
    styled_text.paragraphs.iter().map(move |paragraph| {
        let text_start = start + usize::from(paragraph.quote_depth) * QUOTE_MARKER.len();
        let range = text_start..text_start + paragraph.text.len();
        start = range.end + 1;
        range
    })
}

/// The length of [`get_raw_text`], without joining it.
pub fn raw_text_len(styled_text: &StyledText) -> usize {
    raw_text_ranges(styled_text).last().map_or(0, |range| range.end)
}

/// The paragraph that `offset` into [`get_raw_text`] falls in, with its range there.
/// The `'\n'` after a paragraph counts as its own; `None` past the end of the text.
pub(crate) fn paragraph_at(
    styled_text: &StyledText,
    offset: usize,
) -> Option<(&Paragraph, core::ops::Range<usize>)> {
    styled_text
        .paragraphs
        .iter()
        .zip(raw_text_ranges(styled_text))
        .find(|(_, range)| range.end >= offset)
}

/// `offset` clamped into [`get_raw_text`] and up to a character boundary, as
/// `str::ceil_char_boundary` does, without joining the text.
/// An offset inside quote markers moves to the start of the paragraph's text.
pub fn clamp_byte_offset(styled_text: &StyledText, offset: i32) -> usize {
    let Ok(offset) = usize::try_from(offset) else {
        return 0;
    };
    match paragraph_at(styled_text, offset) {
        Some((paragraph, range)) => {
            range.start + paragraph.text.ceil_char_boundary(offset.saturating_sub(range.start))
        }
        None => raw_text_len(styled_text),
    }
}

#[cfg(test)]
mod raw_text_tests {
    use super::*;

    fn styled(paragraphs: &[&str]) -> StyledText {
        StyledText {
            paragraphs: paragraphs
                .iter()
                .map(|text| i_slint_common::styled_text::paragraph_from_plain_text((*text).into()))
                .collect(),
        }
    }

    #[test]
    fn raw_text_ranges_count_the_line_breaks() {
        let text = styled(&["café", "", "last"]);
        assert_eq!(get_raw_text(&text), "café\n\nlast");
        assert_eq!(raw_text_ranges(&text).collect::<alloc::vec::Vec<_>>(), [0..5, 6..6, 7..11]);
        assert_eq!(raw_text_len(&text), 11);
        assert_eq!(raw_text_len(&styled(&[])), 0);
    }

    #[test]
    fn clamp_byte_offset_rounds_up_within_the_paragraph() {
        let text = styled(&["café", "", "last"]);
        assert_eq!(clamp_byte_offset(&text, -3), 0);
        assert_eq!(clamp_byte_offset(&text, 4), 5); // inside the é
        assert_eq!(clamp_byte_offset(&text, 5), 5); // the line break
        assert_eq!(clamp_byte_offset(&text, 6), 6); // the empty paragraph
        assert_eq!(clamp_byte_offset(&text, 99), 11);
        assert_eq!(clamp_byte_offset(&styled(&[]), 3), 0);
    }
}

/// Bindings for cbindgen
#[cfg(feature = "ffi")]
pub mod ffi {
    #![allow(unsafe_code)]

    use super::*;
    #[cfg(feature = "std")]
    use alloc::string::String;

    #[unsafe(no_mangle)]
    /// Create a new default styled text
    pub unsafe extern "C" fn slint_styled_text_new(out: *mut StyledText) {
        unsafe {
            core::ptr::write(out, Default::default());
        }
    }

    #[unsafe(no_mangle)]
    /// Destroy the shared string
    pub unsafe extern "C" fn slint_styled_text_drop(text: *const StyledText) {
        unsafe {
            core::ptr::read(text);
        }
    }

    #[unsafe(no_mangle)]
    /// Returns true if \a a is equal to \a b; otherwise returns false.
    pub extern "C" fn slint_styled_text_eq(a: &StyledText, b: &StyledText) -> bool {
        a == b
    }

    #[unsafe(no_mangle)]
    /// Clone the styled text
    pub unsafe extern "C" fn slint_styled_text_clone(out: *mut StyledText, ss: &StyledText) {
        unsafe { core::ptr::write(out, ss.clone()) }
    }

    #[cfg(feature = "std")]
    #[unsafe(no_mangle)]
    /// Create a styled text from plain text
    pub extern "C" fn slint_styled_text_from_plain_text(
        text: crate::slice::Slice<u8>,
        out: &mut StyledText,
    ) {
        *out = StyledText::from_plain_text(&String::from_utf8_lossy(text.as_slice()));
    }

    #[cfg(feature = "std")]
    #[unsafe(no_mangle)]
    /// Parse markdown into styled text. Returns true on success.
    /// On failure, resets `out` to default.
    pub extern "C" fn slint_styled_text_from_markdown(
        markdown: crate::slice::Slice<u8>,
        out: &mut StyledText,
    ) -> bool {
        match StyledText::from_markdown(&String::from_utf8_lossy(markdown.as_slice())) {
            Ok(styled) => {
                *out = styled;
                true
            }
            Err(_) => false,
        }
    }

    #[cfg(feature = "std")]
    #[unsafe(no_mangle)]
    /// Parse markdown into styled text, and load its images from under `base_dir`.
    /// Returns true on success. On failure, `out` keeps its value.
    pub extern "C" fn slint_styled_text_from_markdown_with_images(
        markdown: crate::slice::Slice<u8>,
        base_dir: crate::slice::Slice<u8>,
        out: &mut StyledText,
    ) -> bool {
        // A lossy conversion could name another directory. An empty path names none.
        let base_dir = core::str::from_utf8(base_dir.as_slice()).unwrap_or_default();
        match StyledText::from_markdown_with_images(
            &String::from_utf8_lossy(markdown.as_slice()),
            std::path::Path::new(base_dir),
        ) {
            Ok(styled) => {
                *out = styled;
                true
            }
            Err(_) => false,
        }
    }
}

pub fn parse_markdown(
    _format_string: &str,
    _args: &[StyledText],
    _images: &[crate::graphics::Image],
) -> StyledText {
    #[cfg(feature = "std")]
    {
        let paragraph_slices = _args
            .iter()
            .map(|styled_text| styled_text.paragraphs.as_slice())
            .collect::<alloc::vec::Vec<_>>();

        let (paragraphs, errors) = i_slint_common::styled_text::parse_interpolated(
            _format_string,
            &paragraph_slices,
            &mut |index, _, _| {
                _images
                    .get(index)
                    .filter(|image| !matches!((*image).into(), &crate::graphics::ImageInner::None))
                    .cloned()
            },
        );

        for e in &errors {
            crate::debug_log!("@markdown: {e}");
        }

        StyledText { paragraphs: paragraphs.as_slice().into() }
    }
    #[cfg(not(feature = "std"))]
    Default::default()
}

pub fn color_to_styled_text(_color: crate::Color) -> StyledText {
    #[cfg(feature = "std")]
    {
        let hex = alloc::format!(
            "#{:02x}{:02x}{:02x}{:02x}",
            _color.red(),
            _color.green(),
            _color.blue(),
            _color.alpha()
        );
        StyledText::from_plain_text(&hex)
    }
    #[cfg(not(feature = "std"))]
    Default::default()
}

pub fn string_to_styled_text(_string: alloc::string::String) -> StyledText {
    #[cfg(feature = "std")]
    {
        if _string.is_empty() {
            return Default::default();
        }
        StyledText::from_plain_text(&_string)
    }
    #[cfg(not(feature = "std"))]
    Default::default()
}

#[cfg(all(test, feature = "std"))]
mod tests {
    use super::*;

    #[test]
    fn string_to_styled_text_returns_default_for_empty_string() {
        assert_eq!(super::string_to_styled_text(Default::default()), StyledText::default());
    }

    #[test]
    fn raw_text_prefixes_quotes() {
        let text = StyledText::from_markdown("> a\n>> b\n\nc").unwrap();
        assert_eq!(get_raw_text(&text), "> a\n> > b\nc");
        assert_eq!(raw_text_ranges(&text).collect::<alloc::vec::Vec<_>>(), [2..3, 8..9, 10..11]);
        assert_eq!(raw_text_len(&text), 11);
        assert_eq!(clamp_byte_offset(&text, 0), 2);
        assert_eq!(clamp_byte_offset(&text, 5), 8);
        let text = StyledText::from_markdown("> a").unwrap();
        assert_eq!(get_raw_text(&text), "> a");
    }

    /// An image in Markdown shows its alt text, whether `from_markdown` or `parse_markdown` parses it.
    #[test]
    fn markdown_image_shows_its_alt_text() {
        let text = StyledText::from_markdown("a ![alt *text*](x.png \"title\") b").unwrap();
        assert_eq!(get_raw_text(&text), "a alt text b");
        let text = StyledText::from_markdown("![alt]()").unwrap();
        assert_eq!(get_raw_text(&text), "alt");
        let text = parse_markdown("![alt](x.png)", &[], &[]);
        assert_eq!(get_raw_text(&text), "alt");
    }

    /// `from_markdown` loads no image, so every image entry is empty.
    #[test]
    fn markdown_images_are_not_loaded() {
        // The last source is a file that exists.
        let text = StyledText::from_markdown(
            "![a](x.png) b ![](y.png)\n\n![c]() ![d](../../demos/printerdemo/ui/images/cat.jpg)",
        )
        .unwrap();
        let images =
            text.paragraphs.iter().flat_map(|p| p.images.iter()).collect::<alloc::vec::Vec<_>>();
        assert_eq!(images.len(), 4);
        assert!(images.iter().all(|image| image.image.is_none()));
        assert_eq!(text.paragraphs[0].images[0].range, 0..1);
    }

    /// Each Markdown image takes the image at its position in the array.
    /// An image without one, or with one that failed to load, is left empty.
    #[test]
    fn parse_markdown_assigns_images_in_order() {
        let image = |width| {
            crate::graphics::Image::from_rgba8(crate::graphics::SharedPixelBuffer::new(width, 1))
        };
        let text = parse_markdown(
            "![a](x) ![b](y)\n\n![c ![d](nested)](z) ![e](w)",
            &[],
            &[image(1), crate::graphics::Image::default(), image(3)],
        );
        let loaded = text
            .paragraphs
            .iter()
            .flat_map(|p| p.images.iter())
            .map(|i| i.image.as_ref().map(|image| image.size().width))
            .collect::<alloc::vec::Vec<_>>();
        assert_eq!(loaded, [Some(1), None, Some(3), None]);
    }
}
