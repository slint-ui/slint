// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

// cSpell: ignore fffc
//! The inline images of a paragraph.
//!
//! Parley places an inline box on a U+FFFC character, so the text it lays out holds that character
//! in place of the alt text of each image that has a box.
//! A byte offset into the paragraph's raw text therefore differs from one into the layout text.

use super::*;
use crate::graphics::Image;
use alloc::borrow::Cow;
use i_slint_common::styled_text::InlineImage;

const OBJECT: char = '\u{fffc}';

/// Which end of a range an offset is.
/// It decides the side of an image that the offset goes to.
#[derive(Clone, Copy)]
pub(super) enum Edge {
    Start,
    End,
}

struct BoxedImage {
    image: Image,
    /// The alt text, as a range of the raw text.
    raw: Range<usize>,
    /// The offset of the box's U+FFFC in the layout text.
    cut: usize,
    /// See [`InlineImage::link`].
    link: Option<usize>,
    /// The natural size in physical pixels.
    width: f32,
    height: f32,
}

impl BoxedImage {
    fn box_range(&self) -> Range<usize> {
        self.cut..self.cut + OBJECT.len_utf8()
    }
}

/// The images of a paragraph that have a box, in source order.
#[derive(Default)]
pub(super) struct InlineImages {
    images: std::vec::Vec<BoxedImage>,
    raw_len: usize,
    layout_len: usize,
}

impl InlineImages {
    /// Returns the text to lay out for `text`, and the images that have a box in it.
    pub(super) fn new<'a>(
        text: &'a str,
        images: &[InlineImage<Image>],
        scale_factor: ScaleFactor,
    ) -> (Cow<'a, str>, Self) {
        let mut layout_text = std::string::String::new();
        let mut boxed = std::vec::Vec::new();
        let mut copied = 0;
        for inline_image in images {
            let Some((image, size)) = crate::styled_text::inline_image_box(inline_image) else {
                continue;
            };
            layout_text.push_str(&text[copied..inline_image.range.start]);
            boxed.push(BoxedImage {
                image: image.clone(),
                raw: inline_image.range.clone(),
                cut: layout_text.len(),
                link: inline_image.link,
                width: size.width as f32 * scale_factor.get(),
                height: size.height as f32 * scale_factor.get(),
            });
            layout_text.push(OBJECT);
            copied = inline_image.range.end;
        }
        let layout_text = if boxed.is_empty() {
            Cow::Borrowed(text)
        } else {
            layout_text.push_str(&text[copied..]);
            Cow::Owned(layout_text)
        };
        let images = Self { images: boxed, raw_len: text.len(), layout_len: layout_text.len() };
        (layout_text, images)
    }

    /// The boxes at their natural size. The id of a box is its index.
    pub(super) fn boxes(&self) -> impl Iterator<Item = parley::InlineBox> + '_ {
        self.images.iter().enumerate().map(|(index, image)| parley::InlineBox {
            id: index as u64,
            index: image.cut,
            width: image.width,
            height: image.height,
            baseline: None,
            vertical_align: parley::VerticalAlign::BASELINE,
        })
    }

    pub(super) fn has_empty_alt(&self, id: u64) -> bool {
        self.images[id as usize].raw.is_empty()
    }

    pub(super) fn is_empty(&self) -> bool {
        self.images.is_empty()
    }

    /// The image of the box with the id `id`.
    pub(super) fn image(&self, id: u64) -> &Image {
        &self.images[id as usize].image
    }

    /// Sizes the boxes of `layout` for lines of `max_width`, before they are broken.
    /// A wider image shrinks and keeps its aspect ratio.
    pub(super) fn fit(
        &self,
        layout: &mut parley::Layout<Brush>,
        max_width: Option<PhysicalLength>,
    ) {
        for (index, image) in self.images.iter().enumerate() {
            let (width, height) = match max_width {
                Some(max_width) if max_width.get() < image.width => {
                    (max_width.get(), image.height * max_width.get() / image.width)
                }
                _ => (image.width, image.height),
            };
            layout.edit_inline_box(index, |inline_box| {
                inline_box.width = width;
                inline_box.height = height;
            });
        }
    }

    /// The layout offset of the offset `raw` into the raw text.
    ///
    /// An offset inside an alt text moves out of it, towards the `edge` it is.
    /// An image with an empty alt text is at one raw offset.
    /// A start goes after it, and an end before it.
    pub(super) fn to_layout(&self, raw: usize, edge: Edge) -> usize {
        let (mut raw_end, mut layout_end) = (0, 0);
        for image in &self.images {
            let Range { start, end } = image.raw;
            let passed = if start == end {
                raw > end || (raw == end && matches!(edge, Edge::Start))
            } else {
                raw >= end
            };
            if !passed {
                if raw > start && raw < end {
                    return match edge {
                        Edge::Start => image.box_range().start,
                        Edge::End => image.box_range().end,
                    };
                }
                break;
            }
            raw_end = end;
            layout_end = image.box_range().end;
        }
        layout_end + (raw - raw_end)
    }

    /// The layout range of a range of the raw text.
    /// It takes the box of an image if it holds at least one byte of the alt text,
    /// or text on both sides of an empty one.
    pub(super) fn range_to_layout(&self, raw: Range<usize>) -> Range<usize> {
        if raw.is_empty() {
            let at = self.to_layout(raw.start, Edge::End);
            return at..at;
        }
        self.to_layout(raw.start, Edge::Start)..self.to_layout(raw.end, Edge::End)
    }

    /// Like [`Self::range_to_layout`] for a selection, which also takes an image at the edge of
    /// the paragraph when it holds all of the paragraph's text.
    pub(super) fn selection_to_layout(&self, raw: Range<usize>) -> Range<usize> {
        if raw == (0..self.raw_len) {
            return 0..self.layout_len;
        }
        self.range_to_layout(raw)
    }

    /// The layout range of the link at `link` in the paragraph's links, which has the raw range
    /// `raw`. It holds the images of the link, which the raw range misses for an empty alt text.
    pub(super) fn link_to_layout(&self, link: usize, raw: Range<usize>) -> Range<usize> {
        let text = (!raw.is_empty()).then(|| self.range_to_layout(raw.clone()));
        self.images
            .iter()
            .filter(|image| image.link == Some(link))
            .map(BoxedImage::box_range)
            .chain(text)
            .reduce(|a, b| a.start.min(b.start)..a.end.max(b.end))
            .unwrap_or_else(|| self.range_to_layout(raw))
    }

    /// The raw offset of the offset `layout` into the layout text.
    /// The two sides of a box give the two ends of its alt text.
    pub(super) fn to_raw(&self, layout: usize) -> usize {
        let (mut raw_end, mut layout_end) = (0, 0);
        for image in &self.images {
            if layout <= image.cut {
                break;
            }
            raw_end = image.raw.end;
            layout_end = image.box_range().end;
        }
        raw_end + layout.saturating_sub(layout_end)
    }
}
