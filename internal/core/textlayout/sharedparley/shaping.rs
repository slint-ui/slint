// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

// cSpell: ignore uncacheable unrepresentable

//! From text to shaped paragraphs.
//!
//! Everything that ends up in a cache entry is produced here, and [`shape_paragraphs`] is the
//! one function it happens through: measuring and drawing must register identical cache
//! dependencies, so neither may shape through anything narrower.

use super::images::InlineImages;
use super::*;
use crate::graphics::IntSize;
use crate::styled_text::inline_image_box;
use alloc::borrow::Cow;

/// Font size of inline `code` runs, as a fraction of the surrounding body
/// text. Matches the convention used by GitHub-style markdown renderers — the
/// glyphs sit a little smaller than body text, inside a translucent capsule
/// that visually marks them as code.
const INLINE_CODE_FONT_SCALE: f32 = 0.85;

// Proportions of GitHub's Markdown style.
pub(super) const QUOTE_INDENT_EM: f32 = 1.25;
pub(super) const QUOTE_BAR_WIDTH_EM: f32 = 0.2;

std::thread_local! {
    static LAYOUT_CONTEXT: RefCell<parley::LayoutContext<Brush>> = Default::default();
}

#[derive(Debug, Default, PartialEq, Clone, Copy)]
pub(super) struct Brush {
    /// When set, this overrides the fill/stroke to use this color.
    pub(super) override_fill_color: Option<Color>,
    pub(super) stroke: Option<TextStrokeStyle>,
    pub(super) link_color: Option<Color>,
}

#[derive(Clone, PartialEq)]
pub(super) struct LayoutWithoutLineBreaksBuilder {
    font_request: Option<FontRequest>,
    /// See [`crate::item_rendering::RenderString::line_height_factor`].
    pub(super) line_height_factor: Option<f32>,
    pub(super) text_wrap: TextWrap,
    stroke: Option<TextStrokeStyle>,
    pub(super) scale_factor: ScaleFactor,
    pub(super) pixel_size: LogicalLength,
    /// When false, overlong words are not broken up. Only used to measure the
    /// min-content width (the longest word), never to lay text out for display.
    overflow_wrap_anywhere: bool,
}

impl LayoutWithoutLineBreaksBuilder {
    /// The x offset of one block quote level, in whole pixels.
    pub(super) fn quote_step(&self) -> PhysicalLength {
        PhysicalLength::new((self.pixel_size * self.scale_factor * QUOTE_INDENT_EM).get().round())
    }

    pub(super) fn new(
        font_request: Option<FontRequest>,
        line_height_factor: Option<f32>,
        text_wrap: TextWrap,
        stroke: Option<TextStrokeStyle>,
        scale_factor: ScaleFactor,
    ) -> Self {
        let pixel_size = font_request
            .as_ref()
            .and_then(|font_request| font_request.pixel_size)
            .unwrap_or(DEFAULT_FONT_SIZE);

        Self {
            font_request,
            line_height_factor,
            text_wrap,
            stroke,
            scale_factor,
            pixel_size,
            overflow_wrap_anywhere: true,
        }
    }

    fn ranged_builder<'a>(
        &self,
        layout_ctx: &'a mut parley::LayoutContext<Brush>,
        font_ctx: &'a mut FontContext,
        text: &'a str,
    ) -> parley::RangedBuilder<'a, Brush> {
        // Use the requested font's natural line-height ratio for every run so fallback fonts,
        // such as the symbol font used for password characters, don't enlarge the line box.
        // `FontSizeRelative` scales the result with each styled span's font size.
        let line_height_ratio = self
            .font_request
            .as_ref()
            .and_then(|fr| line_height_ratio(font_ctx, fr, self.line_height_factor));

        let mut builder =
            layout_ctx.ranged_builder(&mut font_ctx.inner, text, self.scale_factor.get(), false);

        if let Some(ratio) = line_height_ratio {
            builder.push_default(parley::StyleProperty::LineHeight(
                parley::style::LineHeight::FontSizeRelative(ratio),
            ));
        }

        if let Some(ref font_request) = self.font_request {
            let mut fallback_family_iter = sharedfontique::FALLBACK_FAMILIES
                .into_iter()
                .map(parley::style::FontFamilyName::Generic);

            let font_families: &[parley::style::FontFamilyName] = if let Some(family) =
                &font_request.family
            {
                let mut iter =
                    core::iter::once(parley::style::FontFamilyName::named(family.as_str()))
                        .chain(fallback_family_iter);
                &core::array::from_fn::<
                    _,
                    { sharedfontique::FALLBACK_FAMILIES.as_slice().len() + 1 },
                    _,
                >(|_| iter.next().unwrap())
            } else {
                &core::array::from_fn::<_, { sharedfontique::FALLBACK_FAMILIES.as_slice().len() }, _>(
                    |_| fallback_family_iter.next().unwrap(),
                )
            };

            builder.push_default(parley::style::FontFamily::List(std::borrow::Cow::Borrowed(
                font_families,
            )));

            if let Some(weight) = font_request.weight {
                builder.push_default(parley::StyleProperty::FontWeight(
                    parley::style::FontWeight::new(weight as f32),
                ));
            }
            if let Some(letter_spacing) = font_request.letter_spacing {
                builder.push_default(parley::StyleProperty::LetterSpacing(letter_spacing.get()));
            }
            builder.push_default(parley::StyleProperty::FontStyle(if font_request.italic {
                parley::style::FontStyle::Italic
            } else {
                parley::style::FontStyle::Normal
            }));
        }
        builder.push_default(parley::StyleProperty::FontSize(self.pixel_size.get()));
        builder.push_default(parley::StyleProperty::WordBreak(match self.text_wrap {
            TextWrap::NoWrap => parley::style::WordBreak::KeepAll,
            TextWrap::WordWrap => parley::style::WordBreak::Normal,
            TextWrap::CharWrap => parley::style::WordBreak::BreakAll,
        }));
        builder.push_default(parley::StyleProperty::OverflowWrap(
            match (self.text_wrap, self.overflow_wrap_anywhere) {
                (TextWrap::NoWrap, _) | (_, false) => parley::style::OverflowWrap::Normal,
                (TextWrap::WordWrap | TextWrap::CharWrap, true) => {
                    parley::style::OverflowWrap::Anywhere
                }
            },
        ));
        if self.text_wrap == TextWrap::NoWrap {
            // Parley uses the `max_advance` passed to `break_all_lines()` as the alignment
            // container width. To allow passing `max_physical_width` to `break_all_lines` for
            // alignment purposes without triggering actual line wrapping, we must set
            // `TextWrapMode::NoWrap`.
            builder.push_default(parley::StyleProperty::TextWrapMode(
                parley::style::TextWrapMode::NoWrap,
            ));
        }

        builder.push_default(parley::StyleProperty::Brush(Brush {
            override_fill_color: None,
            stroke: self.stroke,
            link_color: None,
        }));

        builder
    }

    /// Note that the selection is deliberately absent here: it is a rendering concern, not a
    /// styling one, and baking it into the layout both makes the layout uncacheable across
    /// selection changes and makes sub-glyph selection boundaries unrepresentable. See
    /// [`SelectionSpan`].
    pub(super) fn build(
        &self,
        font_context: &mut FontContext,
        text: &str,
        formatting: impl IntoIterator<Item = i_slint_common::styled_text::FormattedSpan>,
        link_color: Option<Color>,
        boxes: impl IntoIterator<Item = parley::InlineBox>,
    ) -> parley::Layout<Brush> {
        use i_slint_common::styled_text::Style;

        LAYOUT_CONTEXT.with_borrow_mut(|layout_ctx| {
            let mut builder = self.ranged_builder(layout_ctx, font_context, text);

            // filter empty ranges otherwise parley will panic on assert
            for span in formatting.into_iter().filter(|s| !s.range.is_empty()) {
                match span.style {
                    Style::Emphasis => {
                        builder.push(
                            parley::StyleProperty::FontStyle(parley::style::FontStyle::Italic),
                            span.range,
                        );
                    }
                    Style::Strikethrough => {
                        builder.push(parley::StyleProperty::Strikethrough(true), span.range);
                    }
                    Style::Strong => {
                        builder.push(
                            parley::StyleProperty::FontWeight(parley::style::FontWeight::BOLD),
                            span.range,
                        );
                    }
                    Style::Code => {
                        builder.push(
                            parley::StyleProperty::FontFamily(parley::style::FontFamily::Single(
                                parley::style::FontFamilyName::Generic(
                                    parley::style::GenericFamily::Monospace,
                                ),
                            )),
                            span.range.clone(),
                        );
                        // Inline `code` reads as slightly smaller text on top of a
                        // translucent capsule (drawn separately in `TextParagraph::draw`),
                        // matching the convention used by common markdown renderers.
                        builder.push(
                            parley::StyleProperty::FontSize(
                                self.pixel_size.get() * INLINE_CODE_FONT_SCALE,
                            ),
                            span.range,
                        );
                    }
                    Style::Underline => {
                        builder.push(parley::StyleProperty::Underline(true), span.range);
                    }
                    Style::Link => {
                        builder.push(parley::StyleProperty::Underline(true), span.range.clone());
                        builder.push(
                            parley::StyleProperty::Brush(Brush {
                                override_fill_color: None,
                                stroke: self.stroke,
                                link_color,
                            }),
                            span.range,
                        );
                    }
                    Style::Color(color) => {
                        builder.push(
                            parley::StyleProperty::Brush(Brush {
                                override_fill_color: Some(crate::Color::from_argb_encoded(color)),
                                stroke: self.stroke,
                                link_color: None,
                            }),
                            span.range,
                        );
                    }
                }
            }

            for inline_box in boxes {
                builder.push_inline_box(inline_box);
            }

            builder.build(text)
        })
    }
}

/// The line-height ratio, relative to the font size, that every shaped line gets.
pub(super) fn line_height_ratio(
    font_ctx: &mut FontContext,
    font_request: &FontRequest,
    line_height_factor: Option<f32>,
) -> Option<f32> {
    let natural_ratio = font_ctx.query_font(font_request)?.natural_line_height_ratio?;
    Some(natural_ratio * line_height_factor.unwrap_or(1.0))
}

/// Splits plain text into paragraph byte ranges at `'\n'`. The `'\n'` and any preceding `'\r'`
/// are excluded from the range: parley treats a lone CR as a mandatory line break, so a CRLF
/// left in the paragraph would render an extra empty line.
pub(super) fn paragraph_ranges(text: &str) -> impl Iterator<Item = Range<usize>> + '_ {
    let mut start = 0;
    text.split('\n').map(move |paragraph| {
        let end = start + paragraph.len();
        let range = if paragraph.ends_with('\r') { start..end - 1 } else { start..end };
        start = end + 1;
        range
    })
}

/// What the paragraphs of a text were shaped from.
pub(super) struct TextSource {
    text: PlainOrStyledText,
    /// The byte ranges of the paragraphs, for styled text into what
    /// [`get_raw_text`](crate::styled_text::get_raw_text) returns.
    ranges: Vec<Range<usize>>,
    builder: LayoutWithoutLineBreaksBuilder,
    link_color: Color,
    /// The box of each image of each paragraph, or `None` for an image that shows its alt text.
    /// Empty when the text has no image.
    /// A browser image gets its box once loaded, while the text still compares equal.
    pub(super) image_boxes: Vec<Vec<Option<IntSize>>>,
}

impl TextSource {
    pub(super) fn new(
        text: PlainOrStyledText,
        builder: LayoutWithoutLineBreaksBuilder,
        link_color: Color,
    ) -> Self {
        let ranges = match &text {
            PlainOrStyledText::Plain(text) => paragraph_ranges(text).collect(),
            PlainOrStyledText::Styled(text) => crate::styled_text::raw_text_ranges(text).collect(),
        };
        // Reading the load state here makes the cache entry depend on it, also for the
        // paragraphs that are taken over.
        let image_boxes = match &text {
            PlainOrStyledText::Styled(text)
                if text.paragraphs.iter().any(|paragraph| !paragraph.images.is_empty()) =>
            {
                let size = |image| inline_image_box(image).map(|(_, size)| size);
                text.paragraphs
                    .iter()
                    .map(|paragraph| paragraph.images.iter().map(size).collect())
                    .collect()
            }
            _ => Vec::new(),
        };
        Self { text, ranges, builder, link_color, image_boxes }
    }

    pub(super) fn line_height_factor(&self) -> Option<f32> {
        self.builder.line_height_factor
    }

    /// The number of paragraphs at the start and at the end of the text that `previous` shaped
    /// the same way.
    fn unchanged_paragraphs(&self, previous: &TextSource) -> (usize, usize) {
        if self.builder != previous.builder || self.link_color != previous.link_color {
            return (0, 0);
        }
        match (&previous.text, &self.text) {
            (PlainOrStyledText::Plain(old), PlainOrStyledText::Plain(new)) => {
                common_ends(previous.ranges.len(), self.ranges.len(), |i, j| {
                    old[previous.ranges[i].clone()] == new[self.ranges[j].clone()]
                })
            }
            (PlainOrStyledText::Styled(old), PlainOrStyledText::Styled(new)) => {
                fn boxes(source: &TextSource, index: usize) -> &[Option<IntSize>] {
                    source.image_boxes.get(index).map_or(&[], Vec::as_slice)
                }
                common_ends(old.paragraphs.len(), new.paragraphs.len(), |i, j| {
                    old.paragraphs[i] == new.paragraphs[j] && boxes(previous, i) == boxes(self, j)
                })
            }
            _ => (0, 0),
        }
    }

    /// Computes a value for each paragraph, taking over those of `previous` for the paragraphs
    /// that are unchanged at the start and the end.
    fn map_paragraphs<T>(
        &self,
        font_context: &mut FontContext,
        previous: Option<(Vec<T>, TextSource)>,
        mut f: impl FnMut(&mut FontContext, ParagraphSource<'_>) -> T,
    ) -> Vec<T> {
        let ranges = &self.ranges;
        let (mut values, prefix, suffix) = match previous {
            Some((values, source)) => {
                let (prefix, suffix) = self.unchanged_paragraphs(&source);
                (values, prefix, suffix)
            }
            None => (Vec::new(), 0, 0),
        };
        let changed = (prefix..ranges.len() - suffix).map(|index| {
            let range = ranges[index].clone();
            let paragraph = match &self.text {
                PlainOrStyledText::Plain(text) => {
                    ParagraphSource { text: &text[range.clone()], range, styled: None }
                }
                PlainOrStyledText::Styled(text) => {
                    let styled = &text.paragraphs[index];
                    ParagraphSource { text: &styled.text, range, styled: Some(styled) }
                }
            };
            f(font_context, paragraph)
        });
        let old_len = values.len();
        values.reserve(ranges.len().saturating_sub(old_len));
        values.splice(prefix..old_len - suffix, changed);
        values
    }
}

struct ParagraphSource<'a> {
    text: &'a str,
    range: Range<usize>,
    styled: Option<&'a crate::styled_text::Paragraph>,
}

impl<'a> ParagraphSource<'a> {
    fn build(
        &self,
        source: &TextSource,
        font_context: &mut FontContext,
    ) -> (parley::Layout<Brush>, Cow<'a, str>, InlineImages) {
        let images = self.styled.map_or(&[][..], |styled| &styled.images);
        let (text, images) = InlineImages::new(self.text, images, source.builder.scale_factor);
        let formatting =
            self.styled.into_iter().flat_map(|styled| &styled.formatting).map(|span| {
                let mut span = span.clone();
                span.range = images.range_to_layout(span.range);
                span
            });
        let link_color = self.styled.map(|_| source.link_color);
        let layout =
            source.builder.build(font_context, &text, formatting, link_color, images.boxes());
        (layout, text, images)
    }

    fn quote_depth(&self) -> u8 {
        self.styled.map_or(0, |styled| styled.quote_depth)
    }
}

/// The lengths of the longest prefix and then suffix that two lists have in common,
/// where `same` compares an item of the old one with one of the new one by their indices.
fn common_ends(
    old_len: usize,
    new_len: usize,
    same: impl Fn(usize, usize) -> bool,
) -> (usize, usize) {
    let len = old_len.min(new_len);
    let prefix = (0..len).take_while(|i| same(*i, *i)).count();
    let suffix = (1..=len - prefix).take_while(|back| same(old_len - back, new_len - back)).count();
    (prefix, suffix)
}

/// Shapes the paragraphs of `source`, taking over those of `previous` that are unchanged at the
/// start and the end, so that an edit only reshapes the paragraphs around it.
pub(super) fn create_text_paragraphs(
    source: &TextSource,
    font_context: &mut FontContext,
    previous: Option<(Vec<TextParagraph>, TextSource)>,
) -> Vec<TextParagraph> {
    let mut paragraphs =
        source.map_paragraphs(font_context, previous, |font_context, paragraph| {
            let (layout, layout_text, images) = paragraph.build(source, font_context);
            let (links, code_ranges) = paragraph
                .styled
                .map(|styled| {
                    let code_ranges = styled
                        .formatting
                        .iter()
                        .filter(|s| matches!(s.style, i_slint_common::styled_text::Style::Code))
                        .map(|s| images.range_to_layout(s.range.clone()))
                        .collect();
                    let links = styled
                        .links
                        .iter()
                        .enumerate()
                        .map(|(index, (range, url))| {
                            (images.link_to_layout(index, range.clone()), url.clone())
                        })
                        .collect();
                    (links, code_ranges)
                })
                .unwrap_or_default();
            let quote_depth = paragraph.quote_depth();
            let mut shaped =
                TextParagraph::new(&layout_text, paragraph.range, layout, links, code_ranges);
            shaped.images = images;
            shaped.quote_depth = quote_depth;
            shaped
        });
    for (paragraph, range) in paragraphs.iter_mut().zip(&source.ranges) {
        paragraph.range = range.clone();
    }
    paragraphs
}

/// Measures the content widths of the paragraphs of `source`, taking over those of `previous`
/// like [`create_text_paragraphs`].
pub(super) fn paragraph_content_widths(
    source: &TextSource,
    font_context: &mut FontContext,
    previous: Option<(Vec<parley::ContentWidths>, TextSource)>,
) -> Vec<parley::ContentWidths> {
    let quote_step = source.builder.quote_step();
    source.map_paragraphs(font_context, previous, |font_context, paragraph| {
        let mut widths = paragraph.build(source, font_context).0.calculate_content_widths();
        let x = (quote_step * paragraph.quote_depth() as f32).get();
        widths.min += x;
        widths.max += x;
        widths
    })
}

/// The builder the shaped paragraphs of `text` must be produced with. Measuring and drawing share
/// cache entries, so they have to agree on every input baked into the shaping -- which is why this
/// lives in one place rather than at each call site.
pub(super) fn shaping_builder(
    text: Pin<&dyn crate::item_rendering::RenderString>,
    item_rc: Option<&crate::item_tree::ItemRc>,
    text_wrap: TextWrap,
    scale_factor: ScaleFactor,
) -> LayoutWithoutLineBreaksBuilder {
    let (stroke_brush, _, stroke_style) = text.stroke();
    LayoutWithoutLineBreaksBuilder::new(
        item_rc.map(|irc| text.font_request(irc)),
        text.line_height_factor(),
        text_wrap,
        (!stroke_brush.is_transparent()).then_some(stroke_style),
        scale_factor,
    )
}

/// The builder for measuring content widths, without an item to derive one from.
///
/// `WordWrap` gives `WordBreak::Normal`, so the min-content width becomes the longest word.
/// Content widths are intrinsic to the text, so they don't depend on the item's actual wrap mode.
/// `overflow_wrap_anywhere` is off because parley may otherwise break anywhere to keep overlong
/// words from overflowing, which would make the min-content width a single character instead of
/// the longest word.
pub(super) fn content_widths_builder(
    font_request: FontRequest,
    scale_factor: ScaleFactor,
) -> LayoutWithoutLineBreaksBuilder {
    let mut builder = LayoutWithoutLineBreaksBuilder::new(
        Some(font_request),
        None,
        TextWrap::WordWrap,
        None,
        scale_factor,
    );
    builder.overflow_wrap_anywhere = false;
    builder
}

/// A builder for tests, which have no item to derive one from. Everything else obtains its
/// builder through [`shaping_builder`] or [`content_widths_builder`], so that it cannot disagree
/// with what the item's cache entry was shaped with.
#[cfg(test)]
pub(super) fn plain_builder_for_tests() -> LayoutWithoutLineBreaksBuilder {
    LayoutWithoutLineBreaksBuilder::new(None, None, TextWrap::NoWrap, None, ScaleFactor::new(1.0))
}

#[cfg(test)]
pub(super) fn wrap_builder_for_tests() -> LayoutWithoutLineBreaksBuilder {
    LayoutWithoutLineBreaksBuilder::new(None, None, TextWrap::WordWrap, None, ScaleFactor::new(1.0))
}

/// Shapes `text` the way both the drawing and the measuring paths need it, so that they can share
/// one cache entry.
///
/// Reads the item's properties before borrowing `font_context`,
/// because their bindings may measure other text, which borrows it too.
pub(super) fn shape_paragraphs(
    text: Pin<&dyn crate::item_rendering::RenderString>,
    item_rc: Option<&crate::item_tree::ItemRc>,
    text_wrap: TextWrap,
    scale_factor: ScaleFactor,
    font_context: &RefCell<FontContext>,
    previous: Option<(Vec<TextParagraph>, TextSource)>,
) -> (Vec<TextParagraph>, TextSource) {
    let mut builder = shaping_builder(text, item_rc, text_wrap, scale_factor);
    // The line height doesn't change the width, so a width-only measurement keeps the one the
    // previous paragraphs were shaped with, to reuse them.
    if text.measures_width_only()
        && let Some((_, source)) = &previous
    {
        builder.line_height_factor = source.line_height_factor();
    }
    let content = text.text();
    let link_color = match content {
        PlainOrStyledText::Plain(_) => Color::default(),
        PlainOrStyledText::Styled(_) => text.link_color(),
    };
    let source = TextSource::new(content, builder, link_color);
    let paragraphs = create_text_paragraphs(&source, &mut font_context.borrow_mut(), previous);
    (paragraphs, source)
}

pub(super) struct TextParagraph {
    pub(super) range: Range<usize>,
    pub(super) y: PhysicalLength,
    pub(super) layout: parley::Layout<Brush>,
    pub(super) links: std::vec::Vec<(Range<usize>, std::string::String)>,
    /// Byte ranges within the paragraph's text that carry `Style::Code`. Drawn with a
    /// translucent rounded background by `draw` for visual parity with common markdown
    /// renderers.
    pub(super) code_ranges: std::vec::Vec<Range<usize>>,
    /// Ascending byte offsets of the control characters in the paragraph's text.
    pub(super) control_characters: std::vec::Vec<usize>,
    /// The maximum width and alignment that the lines of `layout` are broken for.
    pub(super) broken_for: Option<(Option<PhysicalLength>, parley::Alignment)>,
    /// The width and height of the lines when broken without a maximum width.
    pub(super) unconstrained_size: Option<PhysicalSize>,
    /// See [`i_slint_common::styled_text::StyledTextParagraph::quote_depth`].
    pub(super) quote_depth: u8,
    /// The offsets of `layout`, `links` and `code_ranges` are into the text with these images,
    /// and `range` is into the raw text.
    pub(super) images: InlineImages,
}

impl TextParagraph {
    fn new(
        text: &str,
        range: Range<usize>,
        layout: parley::Layout<Brush>,
        links: std::vec::Vec<(Range<usize>, std::string::String)>,
        code_ranges: std::vec::Vec<Range<usize>>,
    ) -> Self {
        Self {
            range,
            y: PhysicalLength::default(),
            layout,
            links,
            code_ranges,
            control_characters: text
                .char_indices()
                .filter_map(|(index, c)| c.is_control().then_some(index))
                .collect(),
            broken_for: None,
            unconstrained_size: None,
            quote_depth: 0,
            images: InlineImages::default(),
        }
    }

    /// The paragraph's x offset in the layout.
    /// Cursor and selection geometry ignore it,
    /// because only `StyledText` has quotes and it has no cursor or selection.
    pub(super) fn x(&self, quote_step: PhysicalLength) -> PhysicalLength {
        quote_step * self.quote_depth as f32
    }
}
